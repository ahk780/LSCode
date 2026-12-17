"""Offline integration probes against a chosen LS Code executable and private fixture."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ls-release-") as tmp:
        base = Path(tmp)
        cwd = base / "project"
        cwd.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith("LSCODE_")}
        env.update(LSCODE_HOME=str(base/"private-home"), LSCODE_NO_DEFAULTS="1")

        def run(*args, ok=True, folder=cwd):
            p = subprocess.run([binary, *args], cwd=folder, env=env, capture_output=True,
                               timeout=20, encoding="utf-8", errors="replace")
            assert (p.returncode == 0) == ok, (p.returncode, p.stdout, p.stderr)
            return p.stdout if ok else p.stderr + p.stdout

        result = {"version": run("--version").strip(), "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
        assert result["version"] == "lscode " + re.search(r'^version = "([^"]+)"',
            (ROOT/"Cargo.toml").read_text(encoding="utf-8"), re.M).group(1)
        folder = cwd/".lscode"/"runbooks"
        folder.mkdir(parents=True)
        (folder/"check.md").write_text("Verify one package", encoding="utf-8")
        (folder/"check.inputs.json").write_text(json.dumps(dict(type="object", required=["package"],
            properties=dict(package=dict(type="string", minLength=1)))), encoding="utf-8")
        contract = base/"output.json"
        contract.write_text(json.dumps(dict(type="object", required=["passed"])), encoding="utf-8")
        argv = ["-p", "/run check", "--validate-only", "--output", "json", "--output-schema", contract]
        for invalid in ["{}", '{"package":1}', "invalid JSON"]:
            reason = run(*argv, "--input-json", invalid, ok=False)
            assert "package" in reason or "Invalid runbook input" in reason, reason
        valid = json.loads(run(*argv, "--input-json", '{"package":"sdk"}'))
        assert valid["ok"] and not valid["invoked"]
        result["recipe_preflight"] = 4

        source = base/"reference"
        source.mkdir()
        marker = source/"read-only.txt"
        marker.write_bytes(b"unchanged\r\n")
        for i in range(10):
            name = f"sdk{i}"
            assert name in run("reference", name, source)
            assert name not in run("reference", folder=source)
            run("reference", "--remove", name)
            assert name not in run("reference")
        assert marker.read_bytes() == b"unchanged\r\n"
        result["reference_scopes"] = 10

        # Known absent project-local image. Even if Docker is installed this cannot pull it.
        subprocess.run(["git", "init", "-q"], check=True, cwd=cwd, env=env)
        path = cwd/"sample.txt"
        path.write_bytes(b"unchanged\n")
        subprocess.run(["git", "add", "sample.txt"], check=True, cwd=cwd, env=env)
        flags = ["isolate", "--image", "lscode-audit-missing:offline", "--file", "sample.txt",
                 "--check", "test -f sample.txt"]
        preview = json.loads(run(*flags))
        assert preview["network"] is False and preview["available"] is False
        assert "No command ran" in run(*flags, "--run", ok=False)
        assert path.read_bytes() == b"unchanged\n"
        run("isolate","--image","local","--file","../output.json","--check","true",ok=False)
        result["runner"] = "preview, unavailable image and outside path checked"

        src = cwd/"src"
        src.mkdir()
        for i in range(125):
            (src/f"a{i:03}.rs").write_text(f"pub fn filler_{i}() {{}}\n")
        shutil.copyfile(ROOT/"src/agent.rs", src/"agent.rs")
        (cwd/".gitignore").write_text("ignored.rs\n")
        (src/"ignored.rs").write_text("pub fn hidden_entry() {}\n")
        labels = {"detect_verification_plan_single": "agent.rs"}
        for i in range(9):
            name = f"identify_{i}"
            labels[name] = f"z{i}.rs"
            (src/labels[name]).write_text(f"pub fn {name}() {{}}\n")
        result["navigation"] = probe_map(binary, cwd, env, labels)
        print(json.dumps(result, indent=2))


def probe_map(binary, cwd, env, labels):
    p = subprocess.Popen([binary, "mcp-serve"], cwd=cwd, env=env, text=True,
                        encoding="utf-8", stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    seq = 0

    def request(method, **params):
        nonlocal seq
        seq += 1
        p.stdin.write(json.dumps(dict(jsonrpc="2.0", id=seq, method=method, params=params))+"\n")
        p.stdin.flush()
        reply = json.loads(p.stdout.readline())
        assert reply["id"] == seq and "result" in reply, reply
        return reply["result"]

    def lookup(**values):
        start = time.monotonic_ns()
        got = request("tools/call", name="lscode_repo_map", arguments=values)
        ms = (time.monotonic_ns() - start) / 1_000_000
        text = got["content"][0]["text"]
        assert not got.get("isError") and "ignored.rs" not in text, text[:300]
        return text, ms

    try:
        assert request("initialize")["serverInfo"]["name"] == "lscode"
        tools = request("tools/list")["tools"]
        assert any(t["name"] == "lscode_repo_map" for t in tools)
        data = {}
        for kind in ("baseline","query","warm"):
            found = 0
            latencies = []
            sizes = []
            ranks = []
            for query, required in labels.items():
                text, ms = lookup(max_files=10, query=query if kind != "baseline" else "")
                rows = re.findall(r"^- src[\\/]([^:]+):", text, re.M)
                if required in rows:
                    found += 1
                    ranks.append(rows.index(required)+1)
                latencies.append(ms)
                sizes.append(len(text.encode()))
            data[kind] = dict(found=found, tasks=len(labels), median_ms=round(statistics.median(latencies),2),
                              first_ms=round(latencies[0],2), median_bytes=statistics.median(sizes),
                              first_useful_rank=statistics.median(ranks) if ranks else None)
        assert data["query"]["found"] == data["warm"]["found"] == len(labels), data
        assert data["baseline"]["found"] < data["query"]["found"], data
        for count in (5,45,120):
            seen = set()
            args = {"max_files": count}
            while True:
                text, _ = lookup(**args)
                rows = re.findall(r"^- src[\\/]([^:]+):", text, re.M)
                previous, emitted, remaining = map(int, re.search(
                    r"(\d+) previous, (\d+) emitted, (\d+) more source files",text).groups())
                assert previous == len(seen) and len(rows) == emitted and previous+emitted+remaining == 135
                assert not seen.intersection(rows)
                seen.update(rows)
                if not remaining:
                    break
                args["cursor"] = re.search(r"cursor=([0-9a-f:]+)",text)[1]
            assert len(seen) == 135
        (cwd/"src/z0.rs").rename(cwd/"src/renamed.rs")
        (cwd/"src/renamed.rs").write_text("pub fn renamed_entry() {}\n")
        text, _ = lookup(max_files=5, query="renamed_entry")
        assert "renamed.rs" in text and "renamed_entry" in text
        # These declarations used to disappear from both the outline and the map.
        exports = cwd/"src/z-exports.ts"
        exports.write_text(
            "export const routes: Map<string, string> = new Map();\n"
            "export const isRoute = (x: unknown): x is string => typeof x === 'string';\n"
            "export const routePattern: RegExp = /route/;\n"
            "const localValue = 1;\n"
        )
        for name, kind, line in [("routes", "const", 1), ("isRoute", "fn", 2), ("routePattern", "const", 3)]:
            text, _ = lookup(max_files=5, query=name)
            first = text.split("Source files & key symbols:\n", 1)[1].splitlines()[0]
            assert first.startswith(f"- src/z-exports.ts: {kind} {name}:{line}"), first
            assert "localValue" not in first
        exports.write_text("export const renamedRoutes: string[] = [];\n")
        text, _ = lookup(max_files=5, query="renamedRoutes")
        assert "z-exports.ts: const renamedRoutes:1" in text and "const routes:" not in text
        data["exported_bindings"] = {"ranked_first": 3, "renamed": True}
        return data
    finally:
        p.stdin.close()
        p.wait(timeout=10)
        p.stdout.close()


if __name__ == "__main__":
    main()
