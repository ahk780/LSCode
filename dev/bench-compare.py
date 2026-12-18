"""Competitive baseline and post-change measurement harness for LS Code.

Subcommands:
  startup [--lscode PATH] [--runs N]
      Measure binary/install sizes and cold/warm `--version` latencies for LS Code
      and any locally installed competitor (Claude Code, OpenCode, Antigravity, Hermes).
  prompt [--lscode PATH] [--ollama-port 11434] [--model qwen3.5:35b] [--agents ls_offline,ls_cloud,oc,he]
      Capture exact first-request tool count, tool schema bytes, system prompt bytes,
      total body bytes, and (when Ollama is reachable) real tokenizer `prompt_tokens`
      on a minimal single-file edit task.
  local-rtt [--lscode PATH] [--runs N]
      Measure end-to-end headless latency against a local mock OpenAI-compatible SSE
      server when `LSCODE_API_URL` points to an unreachable loopback endpoint vs
      default environment (verifies `--bare` / local-only skips cloud startup RTT).
  coding [--lscode PATH] [--attempts 3] [--agents ls] [--label LABEL] [--bench-dir PATH] [--ollama-port 11434]
      Run the 19-task Qwen3.5 review benchmark from the local benchmark kit (if present)
      without overwriting existing attempt folders, recording JSON results to `--out`.
"""
import argparse
import hashlib
import http.client
import http.server
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_LSCODE = ROOT / "target/release" / ("lscode.exe" if os.name == "nt" else "lscode")
DEFAULT_BENCH = Path(os.environ.get("TEMP", tempfile.gettempdir())) / "lsreview-98a430b9"


def dir_size(path: Path) -> int:
    if not path.exists():
        return 0
    if path.is_file():
        return path.stat().st_size
    total = 0
    for f in path.rglob("*"):
        try:
            if f.is_file():
                total += f.stat().st_size
        except OSError:
            pass
    return total


def clean_env(home: Path) -> dict:
    keep = (
        "PATH", "COMSPEC", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR",
        "TEMP", "TMP", "OS", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
        "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMDATA", "COMMONPROGRAMFILES",
        "PROGRAMW6432", "COMPUTERNAME", "USERNAME", "PUBLIC", "HOME", "USER",
    )
    env = {k: v for k, v in os.environ.items() if k.upper() in keep}
    for k, sub in [
        ("USERPROFILE", ""),
        ("HOME", ""),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("LSCODE_HOME", ".lscode"),
        ("HERMES_HOME", ".hermes"),
    ]:
        p = home / sub if sub else home
        p.mkdir(parents=True, exist_ok=True)
        env[k] = str(p)
    env.update(
        PYTHONUTF8="1",
        PYTHONDONTWRITEBYTECODE="1",
        NO_COLOR="1",
        DO_NOT_TRACK="1",
        GIT_TERMINAL_PROMPT="0",
        CI="1",
        NO_PROXY="127.0.0.1,localhost",
        LOCAL_MODEL_KEY="ollama",
    )
    return env


def kill_hermes_leaks(home_marker: str):
    if os.name != "nt":
        return
    try:
        ps = (
            f"Get-CimInstance Win32_Process | Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -and "
            f"$_.CommandLine -like '*{home_marker}*' -and $_.Name -match 'python|hermes' }} | ForEach-Object {{ "
            f"Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
        )
        subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, timeout=10)
    except Exception:
        pass


def cmd_startup(args):
    lscode = Path(args.lscode).resolve()
    bench = Path(args.bench_dir)
    claude = shutil.which("claude")
    agy = shutil.which("agy")
    opencode_263 = bench / "bench/oc/opencode.exe"
    opencode_bin = str(opencode_263) if opencode_263.is_file() else shutil.which("opencode")
    hermes_py = bench / "h106/Scripts/python.exe"
    hermes_src = bench / "hermes-src/hermes-agent-1.0.6"
    agy_desktop = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs/antigravity"

    entries = []
    if lscode.is_file():
        entries.append(("lscode", [str(lscode), "--version"], lscode.stat().st_size, lscode.stat().st_size, None))
    if claude:
        cp = Path(claude)
        entries.append(("claude", [claude, "--version"], cp.stat().st_size, cp.stat().st_size, None))
    if opencode_bin and Path(opencode_bin).is_file():
        op = Path(opencode_bin)
        entries.append(("opencode", [opencode_bin, "--version"], op.stat().st_size, op.stat().st_size, None))
    if agy:
        ap = Path(agy)
        desk = dir_size(agy_desktop) if agy_desktop.is_dir() else 0
        entries.append(("antigravity", [agy, "--version"], ap.stat().st_size, ap.stat().st_size + desk, None))
    if hermes_py.is_file() and hermes_src.is_dir():
        env_h = dict(os.environ, PYTHONPATH=str(hermes_src))
        entries.append((
            "hermes",
            [str(hermes_py), "-m", "hermes_cli.main", "--version"],
            hermes_py.stat().st_size,
            dir_size(bench / "h106") + dir_size(hermes_src),
            env_h,
        ))

    out = {"runs": args.runs, "lscode_sha256": hashlib.sha256(lscode.read_bytes()).hexdigest() if lscode.is_file() else None, "tools": {}}
    for name, cmd, bin_bytes, total_bytes, env in entries:
        times = []
        ver = ""
        for _ in range(args.runs):
            t = time.perf_counter()
            p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=30)
            times.append(round((time.perf_counter() - t) * 1000.0, 2))
            text = (p.stdout or p.stderr or "").strip()
            if text and not ver:
                ver = text.splitlines()[0]
        out["tools"][name] = {
            "version": ver,
            "binary_bytes": bin_bytes,
            "install_bytes": total_bytes,
            "times_ms": times,
            "median_ms": round(statistics.median(times), 2),
            "min_ms": min(times),
        }
    emit(out, args.out)


def cmd_prompt(args):
    lscode = Path(args.lscode).resolve()
    bench = Path(args.bench_dir)
    model = args.model
    captured = {}
    state = {"cur": None}

    class Proxy(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.0"

        def log_message(self, *a):
            pass

        def do_GET(self):
            data = json.dumps({"object": "list", "data": [{"id": model, "object": "model", "owned_by": "local"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            body = json.loads(raw)
            cur = state["cur"]
            tools = body.get("tools", [])
            msgs = body.get("messages", [])
            entry = captured.setdefault(cur, {"requests": 0})
            entry["requests"] += 1
            if "tools" not in entry or (entry["tools"] == 0 and len(tools) > 0):
                entry["tools"] = len(tools)
                entry["tool_names"] = [t.get("function", {}).get("name") for t in tools]
                entry["tool_bytes"] = len(json.dumps(tools))
                entry["sys_bytes"] = sum(len(json.dumps(m)) for m in msgs if m.get("role") == "system")
                entry["body_bytes"] = len(raw)
            if args.mock:
                sse = (
                    f'data: {json.dumps({"id":"1","object":"chat.completion.chunk","model":model,"choices":[{"index":0,"delta":{"role":"assistant","content":"Done."},"finish_reason":"stop"}]})}\n\n'
                    f'data: {json.dumps({"id":"1","object":"chat.completion.chunk","model":model,"choices":[],"usage":{"prompt_tokens":len(raw)//4,"completion_tokens":2}})}\n\n'
                    "data: [DONE]\n\n"
                ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(sse)))
                self.end_headers()
                self.wfile.write(sse)
                return
            body.update(model=model, temperature=0, reasoning_effort="none", max_tokens=256)
            for k in ("top_p", "max_completion_tokens", "reasoning", "seed"):
                body.pop(k, None)
            if body.get("stream"):
                body["stream_options"] = {"include_usage": True}
            conn = http.client.HTTPConnection("127.0.0.1", args.ollama_port, timeout=90)
            conn.request("POST", self.path, json.dumps(body).encode(), {"Content-Type": "application/json"})
            r = conn.getresponse()
            self.send_response(r.status)
            self.send_header("Content-Type", r.getheader("Content-Type", "application/json"))
            self.end_headers()
            buf = b""
            while True:
                line = r.readline()
                if not line:
                    break
                buf += line
                try:
                    self.wfile.write(line)
                    self.wfile.flush()
                except OSError:
                    break
            for s in buf.splitlines():
                try:
                    d = json.loads(s.removeprefix(b"data: "))
                except Exception:
                    continue
                if d.get("usage") and (len(tools) > 0 or "prompt_tokens" not in captured[cur]):
                    if len(tools) > 0 and "tool_prompt_tokens" not in captured[cur]:
                        captured[cur]["tool_prompt_tokens"] = d["usage"].get("prompt_tokens")
                    if "prompt_tokens" not in captured[cur]:
                        captured[cur]["prompt_tokens"] = d["usage"].get("prompt_tokens")
                        captured[cur]["completion_tokens"] = d["usage"].get("completion_tokens")
            conn.close()

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    port = srv.server_address[1]
    ep = f"http://127.0.0.1:{port}/v1"
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    prompt = "Change the single line of status.txt from pending to ready and save it. Use only file tools. Keep the final answer to one sentence."
    td = Path(tempfile.mkdtemp(prefix="ls-prompt-"))
    try:
        for ag in args.agents.split(","):
            ag = ag.strip()
            if not ag:
                continue
            state["cur"] = ag
            cur = td / ag
            ws = cur / "repo"
            home = cur / "home"
            ws.mkdir(parents=True)
            home.mkdir()
            (ws / "status.txt").write_text("pending\n", encoding="utf-8")
            subprocess.run(["git", "init", "-q"], cwd=ws, check=True)
            env = clean_env(home)
            env["OLLAMA_HOST"] = f"127.0.0.1:{args.ollama_port}"
            if ag in ("ls_offline", "ls_cloud", "ls_bare", "ls_compact"):
                if ag != "ls_cloud":
                    env["LSCODE_API_URL"] = "http://127.0.0.1:18449"
                mid = "local:server/qwen35"
                (home / ".lscode/local_models.json").write_text(
                    json.dumps({
                        "enabled": [mid],
                        "catalog": [{
                            "id": mid,
                            "name": "Qwen3.5 35B",
                            "api_model": model,
                            "source": "Local",
                            "runtime": "open_ai_local",
                            "base_url": ep,
                            "context_length": 32768,
                        }],
                    }),
                    encoding="utf-8",
                )
                cmd = [str(lscode), "-p", prompt, "--output", "stream-json", "--model", mid, "--mode", "auto-edit"]
                if ag == "ls_bare":
                    cmd.append("--bare")
                if ag == "ls_compact":
                    cmd.extend(["--tools", "read_file,write_file,edit_file,multi_edit,apply_patch,list_dir,repo_map,glob,grep,shell,shell_output,shell_stop"])
            elif ag == "oc":
                oc_bin = bench / "bench/oc/opencode.exe"
                if not oc_bin.is_file():
                    continue
                cfg = home / "opencode.json"
                oc = {
                    "providers": {
                        "bench": {
                            "env": ["LOCAL_MODEL_KEY"],
                            "package": "@opencode/ai/providers/openai-compatible",
                            "settings": {"baseURL": ep},
                            "models": {model: {"name": "Q", "limit": {"context": 32768, "output": 4096}}},
                        }
                    },
                    "model": f"bench/{model}",
                }
                cfg.write_text(json.dumps(oc), encoding="utf-8")
                env.update(
                    OPENCODE_CONFIG=str(cfg),
                    OPENCODE_CONFIG_CONTENT=json.dumps(oc),
                    OPENCODE_DISABLE_AUTOUPDATE="1",
                    OPENCODE_DISABLE_MODELS_FETCH="1",
                    OPENCODE_DISABLE_DEFAULT_PLUGINS="1",
                )
                cmd = [str(oc_bin), "run", "--standalone", "--format", "json", "--model", f"bench/{model}", prompt]
            elif ag == "he":
                he_py = bench / "h106/Scripts/python.exe"
                he_src = bench / "hermes-src/hermes-agent-1.0.6"
                if not (he_py.is_file() and he_src.is_dir()):
                    continue
                env.update(
                    PYTHONPATH=str(he_src),
                    HERMES_DISABLE_TELEMETRY="1",
                    HERMES_SKIP_UPDATE_CHECK="1",
                    HERMES_NO_UPDATE_CHECK="1",
                    TERMINAL_CWD=str(ws),
                )
                cmd = [
                    str(he_py), "-m", "hermes_cli.main", "chat", "--cli", "--oneshot",
                    "--provider", "custom", "--base-url", ep, "--api-key", "ollama",
                    "--model", model, "--reasoning", "none", "--format", "stream-json", "-q", prompt,
                ]
            else:
                continue
            t = time.perf_counter()
            try:
                p = subprocess.run(cmd, cwd=ws, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)
                code = p.returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
            elapsed = round(time.perf_counter() - t, 2)
            row = captured.setdefault(ag, {})
            row["elapsed_s"] = elapsed
            row["exit"] = code
            row["edited"] = (ws / "status.txt").read_text(encoding="utf-8").strip() == "ready"
            if ag == "he":
                kill_hermes_leaks(td.name)
        emit({"model": model, "mock": args.mock, "results": captured}, args.out)
    finally:
        srv.shutdown()
        kill_hermes_leaks(td.name)
        shutil.rmtree(td, ignore_errors=True)


def cmd_coding(args):
    bench_dir = Path(args.bench_dir) / "bench"
    if not (bench_dir / "compare.py").is_file():
        sys.exit(f"Benchmark kit not found at {bench_dir}")
    lscode = Path(args.lscode).resolve(strict=True)
    work_exe = bench_dir / "latest.exe"
    shutil.copyfile(lscode, work_exe)

    # Start a tiny TCP forwarder 127.0.0.1:18441 -> 127.0.0.1:<ollama_port> so compare.py runs unmodified.
    import socket
    stop_evt = threading.Event()
    fwd = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    fwd.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        fwd.bind(("127.0.0.1", 18441))
        fwd.listen(64)
        fwd.settimeout(0.5)
        owns_fwd = True
    except OSError:
        fwd.close()
        owns_fwd = False

    def pipe(src, dst):
        try:
            while chunk := src.recv(65536):
                dst.sendall(chunk)
        except OSError:
            pass
        finally:
            try:
                dst.shutdown(socket.SHUT_WR)
            except OSError:
                pass

    def serve_fwd():
        while not stop_evt.is_set():
            try:
                cli, _ = fwd.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                up = socket.create_connection(("127.0.0.1", args.ollama_port), timeout=30)
            except OSError:
                cli.close()
                continue
            threading.Thread(target=pipe, args=(cli, up), daemon=True).start()
            threading.Thread(target=pipe, args=(up, cli), daemon=True).start()

    if owns_fwd:
        threading.Thread(target=serve_fwd, daemon=True).start()

    labels = [f"{args.label}_{i}" for i in range(1, args.attempts + 1)]
    try:
        for lbl in labels:
            print(f"=== Running {lbl} ({args.agents}) ===", flush=True)
            subprocess.run(
                [sys.executable, "-B", "-u", "runall.py", lbl, args.agents],
                cwd=bench_dir,
                check=True,
            )
        # Score using score_new internals (supporting agent 'new') without clobbering scores.json.
        sys.path.insert(0, str(bench_dir))
        import compare as c, score_new as sn, runall as ra  # type: ignore
        sn.NAMES["new"] = f"LSCode ({args.label})"
        rows = []
        for lbl in labels:
            for tid in ra.ALL:
                for a in args.agents.split(","):
                    wd = c.root / lbl / f"{tid}-{a}"
                    if not (wd / "result.json").exists():
                        continue
                    x = json.loads((wd / "result.json").read_text(encoding="utf-8"))
                    repo = wd / "repo"
                    try:
                        checks = sn.checks_for(tid, repo)
                    except Exception:
                        checks = [[f"check {i+1}", False] for i in range(5)]
                    pts = sum(1 for _, v in checks if v)
                    complete = int(pts == 5 if tid in sn.js.tests else bool(x["pass"]))
                    meta = [json.loads(l) for l in (wd / "meta.jsonl").read_text(encoding="utf-8").splitlines()] if (wd / "meta.jsonl").exists() else []
                    first = next((m for m in meta if m.get("tools")), {})
                    row = {
                        "label": lbl, "agent": a, "task": tid, "family": sn.family(tid),
                        "points": pts, "complete": complete, "missed": [n for n, v in checks if not v],
                        "exit": x["exit"], "elapsed": x["elapsed"], "requests": len(meta),
                        "tokens": x["tokens"], "first_prompt_tokens": first.get("prompt_tokens"),
                        "tools": first.get("tools"),
                    }
                    if a in ("ls", "new", "prev"):
                        row.update(sn.ls_summary(wd / "out"))
                    rows.append(row)
        total_pts = sum(r["points"] for r in rows)
        max_pts = 5 * len(rows)
        solved = sum(r["complete"] for r in rows)
        done_cnt = sum(1 for r in rows if r.get("status") == "done")
        verified_cnt = sum(1 for r in rows if r.get("verified") is True)
        per_att = {}
        for lbl in labels:
            d = [r for r in rows if r["label"] == lbl]
            per_att[lbl] = {"points": sum(r["points"] for r in d), "max": 5 * len(d), "solved": sum(r["complete"] for r in d)}
        summary = {
            "label": args.label,
            "sha256": hashlib.sha256(lscode.read_bytes()).hexdigest(),
            "runs": len(rows),
            "points": total_pts,
            "max_points": max_pts,
            "pct": round(100.0 * total_pts / max_pts, 1) if max_pts else 0.0,
            "solved": solved,
            "done": done_cnt,
            "verified": verified_cnt,
            "exits_nonzero": sum(1 for r in rows if r["exit"] not in (0, None)),
            "median_elapsed_s": round(statistics.median(r["elapsed"] for r in rows), 2) if rows else None,
            "median_requests": statistics.median(r["requests"] for r in rows) if rows else None,
            "total_requests": sum(r["requests"] for r in rows),
            "median_first_prompt_tokens": round(statistics.median(r["first_prompt_tokens"] for r in rows if r.get("first_prompt_tokens")), 1) if any(r.get("first_prompt_tokens") for r in rows) else None,
            "median_tools": statistics.median(r["tools"] for r in rows if r.get("tools") is not None) if any(r.get("tools") is not None for r in rows) else None,
            "per_attempt": per_att,
            "rows": rows,
        }
        emit(summary, args.out)
    finally:
        stop_evt.set()
        if owns_fwd:
            fwd.close()


def emit(data, out_path):
    text = json.dumps(data, indent=2)
    if out_path:
        p = Path(out_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text + "\n", encoding="utf-8")
    print(text)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p1 = sub.add_parser("startup")
    p1.add_argument("--lscode", default=str(DEFAULT_LSCODE))
    p1.add_argument("--bench-dir", default=str(DEFAULT_BENCH))
    p1.add_argument("--runs", type=int, default=7)
    p1.add_argument("--out")

    p2 = sub.add_parser("prompt")
    p2.add_argument("--lscode", default=str(DEFAULT_LSCODE))
    p2.add_argument("--bench-dir", default=str(DEFAULT_BENCH))
    p2.add_argument("--ollama-port", type=int, default=11434)
    p2.add_argument("--model", default="qwen3.5:35b")
    p2.add_argument("--agents", default="ls_offline,ls_cloud,oc,he")
    p2.add_argument("--mock", action="store_true")
    p2.add_argument("--out")

    p3 = sub.add_parser("coding")
    p3.add_argument("--lscode", default=str(DEFAULT_LSCODE))
    p3.add_argument("--bench-dir", default=str(DEFAULT_BENCH))
    p3.add_argument("--ollama-port", type=int, default=11434)
    p3.add_argument("--attempts", type=int, default=3)
    p3.add_argument("--agents", default="new")
    p3.add_argument("--label", default="b057")
    p3.add_argument("--out")

    args = parser.parse_args()
    if args.cmd == "startup":
        cmd_startup(args)
    elif args.cmd == "prompt":
        cmd_prompt(args)
    elif args.cmd == "coding":
        cmd_coding(args)


if __name__ == "__main__":
    main()
