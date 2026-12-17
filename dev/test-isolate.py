"""Exercise LS Code's runner protocol without a Docker daemon or a network.

A private test executable checks the arguments, simulates editing the one
mounted file and reports cancellation. This cannot measure container isolation.
"""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time


DOCKER_FIXTURE = r"""
use std::{env, fs, path::PathBuf, thread, time::Duration};
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let temp = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let image = "ls-verify-fixture:local";
    match args[0].as_str() {
        "image" => assert_eq!(args, ["image", "inspect", image]),
        "run" => {
            for arg in ["--rm","--pull=never","--read-only","--network=none","--cap-drop=ALL",
                         "--security-opt=no-new-privileges","--workdir","/work"] {
                assert!(args.iter().any(|value| value==arg));
            }
            assert_eq!(&args[args.len()-4..], [image, "sh", "-c", "fixture"]);
            assert_eq!(args.iter().filter(|s| *s=="--mount").count(), 1);
            let value = |flag| &args[args.iter().position(|x| x==flag).unwrap()+1];
            let path = PathBuf::from(value("--mount").strip_prefix("type=bind,source=").unwrap()
                .strip_suffix(",target=/work/input.txt").unwrap());
            assert!(path.canonicalize().unwrap().starts_with(temp.join("home/worktrees").canonicalize().unwrap()));
            assert!(!path.with_file_name("other.txt").exists());
            assert_eq!(fs::read(&path).unwrap(), b"current\n");
            match env::var("FIXTURE_MODE").unwrap().as_str() {
                "fail" => std::process::exit(9),
                "change" => fs::write(path,b"changed again\n").unwrap(),
                "cancel" => {
                    fs::write(temp.join("started"), value("--name")).unwrap();
                    for _ in 0..240 {
                        if temp.join("stop-fixture").exists() { break; }
                        thread::sleep(Duration::from_millis(50));
                    }
                },
                "edit" => fs::write(path,b"review me\n").unwrap(),
                _ => panic!("Unexpected mode")
            }
        },
        "rm" => {
            assert_eq!(args, ["rm".into(), "-f".into(), fs::read_to_string(temp.join("started")).unwrap()]);
            fs::write(temp.join("removed"),b"removed").unwrap();
        },
        _ => panic!("Unexpected Docker action"),
    }
}
"""


def cancel_child(command):
    # On Windows this process always runs in its own new, hidden console.
    root = Path(os.environ["FIXTURE_ROOT"])
    if os.name == "nt":
        import ctypes
        # This process owns a newly allocated console. Reset any inherited
        # ignore-Ctrl+C state before launching our one child in that console.
        ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
    proc = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        deadline = time.monotonic()+12
        while not (root/"started").exists():
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("Fixture never reached the cancellable command")
            time.sleep(.05)
        if os.name == "nt":
            console = ctypes.windll.kernel32
            ids = (ctypes.c_ulong * 8)()
            count = console.GetConsoleProcessList(ids, len(ids))
            if count != 2 or set(ids[:count]) != {proc.pid, os.getpid()}:
                raise RuntimeError(f"Refusing to signal a shared or unknown console ({count}, {list(ids)})")
            signal.signal(signal.SIGINT, signal.SIG_IGN)
            if not console.GenerateConsoleCtrlEvent(0, 0):
                raise RuntimeError("Could not simulate Ctrl+C")
        else:
            proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=10)
        assert proc.returncode != 0 and b"Cancelled." in err+out, (out, err)
        assert (root/"removed").read_bytes() == b"removed"
    finally:
        if proc.poll() is None:
            (root/"stop-fixture").touch()
            proc.wait(timeout=5)


def check(binary):
    with tempfile.TemporaryDirectory(prefix="ls-test-container-") as folder:
        root = Path(folder)
        project = root/"repo"
        project.mkdir()
        fixture = root / ("docker.exe" if os.name == "nt" else "docker")
        source = root/"fixture.rs"
        source.write_text(DOCKER_FIXTURE, encoding="utf-8")
        subprocess.run(["rustc", "--edition", "2024", source, "-o", fixture], cwd=root, check=True)
        env = {k:v for k,v in os.environ.items() if not k.startswith("LSCODE_")}
        env.update(PATH=str(root)+os.pathsep+env["PATH"], FIXTURE_ROOT=str(root),
                   LSCODE_HOME=str(root/"home"), LSCODE_NO_DEFAULTS="1")

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=project, env=env)
        git("init", "-q")
        git("config", "core.autocrlf", "false")
        original = project/"input.txt"
        original.write_bytes(b"initial\n")
        (project/"other.txt").write_bytes(b"excluded\n")
        git("add", "input.txt", "other.txt")
        git("-c","user.name=Test","-c","user.email=test@example.invalid","commit","-qm","initial")
        original.write_bytes(b"current\n")
        command = [str(binary), "isolate", "--image", "ls-verify-fixture:local", "--check",
                   "fixture", "--file", "input.txt", "--run"]

        def clean():
            assert original.read_bytes() == b"current\n"
            assert (project/"other.txt").read_bytes() == b"excluded\n"
            assert git("worktree","list","--porcelain").count(b"worktree ") == 1
            assert not list((root/"home/worktrees").glob("*"))

        def run(mode, *args, ok=True):
            out = subprocess.run([*command,*args], cwd=project, env=dict(env, FIXTURE_MODE=mode),
                                 timeout=25, capture_output=True, text=True, encoding="utf-8")
            assert (out.returncode == 0) == ok, (out.stdout, out.stderr)
            clean()
            return out.stdout if ok else out.stdout + out.stderr

        review = run("edit")
        assert "-current" in review and "+review me" in review
        proof = json.loads(review.splitlines()[-1])
        assert proof["files"] == ["input.txt"] and proof["ok"]
        assert "Container check failed" in run("fail", ok=False)
        export = root/"out"
        options = ["--reviewed", proof["sha256"], "--export", str(export)]
        assert "differs from the reviewed" in run("change", *options, ok=False)
        assert not export.exists()
        run("edit", *options)
        assert {p.name for p in export.iterdir()} == {"reviewed.patch","check.json"}
        assert hashlib.sha256((export/"reviewed.patch").read_bytes()).hexdigest() == proof["sha256"]
        record = json.loads((export/"check.json").read_text())
        assert record["sha256"] == proof["sha256"] and record["ok"]
        params = {}
        if os.name == "nt":
            startup = subprocess.STARTUPINFO()
            startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
            startup.wShowWindow = subprocess.SW_HIDE
            params = dict(startupinfo=startup, creationflags=subprocess.CREATE_NEW_CONSOLE)
        run_cancel = subprocess.run([sys.executable, str(Path(__file__).resolve()), "--cancel-child", *command],
                       cwd=project, env=dict(env, FIXTURE_MODE="cancel"), capture_output=True, timeout=30, **params)
        if run_cancel.returncode:
            raise RuntimeError(run_cancel.stderr.decode(errors="replace"))
        clean()
        print("Runner fixture passed: edit, failure, changed digest, reviewed export, cancellation and cleanup.")


if __name__ == "__main__":
    if sys.argv[1] == "--cancel-child":
        cancel_child(sys.argv[2:])
    else:
        check(Path(sys.argv[1]).resolve(strict=True))
