"""Fail CI on missing fixtures or zero cases, even when a runner exits 0."""
import ast
import os
from pathlib import Path
import re
import subprocess
import sys

root = Path(__file__).resolve().parents[1]

ENGINE = {
    "test_auto_team_composer_engine_round_trip",
    "test_composer_engine_round_trip",
    "test_multi_round_composer_engine_round_trip",
}
BROWSER = {"test_eight_cli_helpers_and_mixed_reader_scope", "test_check_handoff_narrow_and_wide", "test_cli_disclosure_and_permission_preview",
           "test_keyboard_scope_scale_and_contrast", "test_accepted_team_survives_restart_without_replaying_work_or_files"}
PYTHON = {"test_sync_and_async_sdk_against_real_server", "test_typed_inputs_without_provider"}
NODE = {"TypeScript SDK end-to-end against real lscode binary", "typed runbook inputs are checked before inference"}


def speed_cases():
    tree = ast.parse((root / "dev/test-window-speed.py").read_text(encoding="utf-8"))
    names = [n.name for n in ast.walk(tree) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name.startswith("test_")]
    if not names or len(names) != len(set(names)):
        raise ValueError("Window performance test names must be present and unique")
    return set(names)


def check_results(surface, output):
    """Reject duplicated, missing and unexpectedly skipped cases even with exit code zero."""
    if surface == "typescript":
        passed = re.findall(r"^ok \d+ - (.+?)\s*$", output, re.M)
        total = re.search(r"^# tests (\d+)\s*$", output, re.M)
        if (not total or int(total[1]) != len(passed) or len(set(passed)) != len(passed)
                or not NODE.issubset(passed) or f"# pass {len(passed)}\n" not in output
                or not all(f"# {k} 0\n" in output for k in ["fail","skipped","cancelled","todo"])):
            raise ValueError("TypeScript test identities or TAP counts differ")
        return set(passed)
    counts = re.search(r"^Ran (\d+) tests? in ", output, re.M)
    records = re.findall(r"^(test_\w+) \([^\n]+\)(?:\n(?!test_)[^\n]+)? \.\.\. (ok|skipped)\b", output, re.M)
    skipped = {name for name, state in records if state == "skipped"}
    passed = {name for name, state in records if state == "ok"}
    if (not counts or int(counts[1]) != len(records) or len(dict(records)) != len(records)
            or not re.search(r"^OK(?: \(skipped=\d+\))?\s*$", output, re.M)):
        raise ValueError(f"{surface} missing, duplicate or incomplete cases")
    if surface == "window-speed":
        if skipped or "skipped=" in output or passed != speed_cases():
            raise ValueError("Window performance tests are missing or skipped")
    elif surface == "browser":
        tree = ast.parse((root/"dev/test-collaboration-window.py").read_text(encoding="utf-8"))
        methods = {n.name for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name.startswith("test_")}
        if (len(methods) < 65 or skipped != ENGINE or passed != methods - ENGINE or not BROWSER <= passed
                or "OK (skipped=3)" not in output):
            raise ValueError("Browser cases or reserved engine tests differ")
    elif skipped or ("skipped=" in output) or (surface == "windows-engine" and passed != ENGINE) or (
            surface == "python" and not PYTHON <= passed):
        raise ValueError(f"{surface} missing or skipped cases")
    return passed


def self_test():
    lines = [f"{case} (Fixture.{case}) ... ok" for case in sorted(ENGINE)]
    good = "\n".join(lines + ["Ran 3 tests in 1.0s", "OK", ""])
    assert check_results("windows-engine", good) == ENGINE
    tap = "\n".join([f"ok {n} - {case}" for n, case in enumerate(sorted(NODE), 1)] +
                    ["# tests 2", "# pass 2", "# fail 0", "# skipped 0", "# cancelled 0", "# todo 0", ""])
    assert check_results("typescript", tap) == NODE
    cases = sorted(speed_cases())
    speed = "\n".join([f"{case} (WindowSpeed.{case}) ... ok" for case in cases] + [f"Ran {len(cases)} tests in 1.0s", "OK", ""])
    assert check_results("window-speed", speed) == set(cases)
    for name, text in [("window-speed", speed.replace(cases[0] + " ", "test_wrong_case ")),
                       ("window-speed", speed.replace("... ok", "... skipped", 1)),
                       ("window-speed", speed.replace("\nOK\n", "\nOK (skipped=1)\n")),
                       ("window-speed", "Ran 0 tests in 0.0s\nOK\n"),
                       ("windows-engine", good.replace(lines[0],lines[1])),
                       ("windows-engine", good.replace(lines[0],"")),
                       ("windows-engine", good.replace("... ok","... skipped",1)),
                       ("windows-engine", good.replace(lines[0],"test_unrelated (F.test_unrelated) ... ok")),
                       ("typescript", tap.replace("ok 2", "not ok 2")),
                       ("typescript", tap.replace("# skipped 0","# skipped 1"))]:
        try:
            check_results(name, text)
        except ValueError:
            continue
        raise AssertionError("Accepted incomplete " + name + " output")
    print("Rejected duplicate, missing, skipped, unrelated and failing cases.")


def main(surface):
    if surface == "self-test":
        self_test()
        return
    binary = root / "target/debug" / ("lscode.exe" if os.name == "nt" else "lscode")
    binary = Path(os.getenv("LSCODE_TEST_BIN", str(binary))).resolve()
    if not binary.is_file():
        sys.exit(f"Missing binary {binary}")
    os.environ.update(LSCODE_BIN=str(binary), PYTHONUTF8="1", LSCODE_NO_DEFAULTS="1")
    cmd = [sys.executable]
    cwd = root
    if surface == "python":
        cmd += ["-m", "unittest", "discover", "-s", "sdk/python/tests", "-v"]
    elif surface == "typescript":
        cmd = ["node", "--test", "--test-reporter=tap", "test/sdk.test.mjs"]
        cwd = root / "sdk/typescript"
    elif surface == "window-speed":
        cmd += ["dev/test-window-speed.py", "-v"]
    elif surface in ("browser", "windows-engine"):
        cmd += ["dev/test-collaboration-window.py", "-v"]
        os.environ["LSCODE_TEST_ENGINE"] = "1" if surface == "windows-engine" else "0"
        if surface == "windows-engine":
            cmd += ["-k", "engine_round_trip"]
    else:
        sys.exit("Unknown surface")
    run = subprocess.run(cmd, cwd=cwd, stderr=subprocess.STDOUT, stdout=subprocess.PIPE,
                         encoding="utf-8", errors="replace")
    print(run.stdout)
    if run.returncode:
        sys.exit(run.returncode)
    try:
        check_results(surface, run.stdout)
    except ValueError as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main(sys.argv[1])
