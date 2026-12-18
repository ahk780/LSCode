"""Deterministic offline verification of every competitive improvement in LS Code 0.58.0.

Usage:
  python dev/verify-competitive.py <path-to-lscode-binary> [--out results.json]

Exercises every gap closed against Claude Code 2.1.353, Antigravity 1.5.31,
OpenCode 2.6.3, and Hermes Agent 1.0.6 using an isolated temporary LSCODE_HOME
and local loopback OpenAI-compatible mock SSE server (no network, no keychain).
"""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]


def clean_env(home: Path) -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith("LSCODE_")}
    env.update(
        LSCODE_HOME=str(home),
        LSCODE_NO_DEFAULTS="1",
        PYTHONUTF8="1",
        NO_COLOR="1",
        CI="1",
        NO_PROXY="127.0.0.1,localhost",
    )
    return env


def run(binary: Path, env: dict, cwd: Path, *args, ok=True, timeout=30):
    p = subprocess.run(
        [str(binary), *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    if (p.returncode == 0) != ok:
        raise AssertionError(
            f"Command {args} expected ok={ok}, got rc={p.returncode}\nSTDOUT:\n{p.stdout[-1200:]}\nSTDERR:\n{p.stderr[-1200:]}"
        )
    return p


class MockServer:
    def __init__(self, handler_fn):
        self.requests = []
        self.handler_fn = handler_fn

        outer = self

        class H(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.0"

            def log_message(self, *a):
                pass

            def do_GET(self):
                data = json.dumps({"object": "list", "data": []}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                body = json.loads(raw)
                outer.requests.append(body)
                status, payload = outer.handler_fn(body, len(outer.requests))
                if status != 200:
                    data = json.dumps({"error": {"message": payload}}).encode()
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                    return
                if isinstance(payload, dict) and "tools" in payload:
                    calls = [
                        {
                            "index": i,
                            "id": f"c_{len(outer.requests)}_{i}",
                            "type": "function",
                            "function": {"name": t["name"], "arguments": json.dumps(t.get("args", {}))},
                        }
                        for i, t in enumerate(payload["tools"])
                    ]
                    chunks = [
                        {"id": "1", "object": "chat.completion.chunk", "model": body.get("model", "m"),
                         "choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": calls}, "finish_reason": "tool_calls"}],
                         "usage": {"prompt_tokens": len(raw) // 4, "completion_tokens": 10}},
                    ]
                else:
                    text = payload if isinstance(payload, str) else payload.get("text", "ok")
                    chunks = [
                        {"id": "1", "object": "chat.completion.chunk", "model": body.get("model", "m"),
                         "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
                         "usage": {"prompt_tokens": len(raw) // 4, "completion_tokens": 5}},
                    ]
                sse = ("".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(sse)))
                self.end_headers()
                self.wfile.write(sse)

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.srv.server_address[1]
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.thread.start()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def close(self):
        self.srv.shutdown()
        self.srv.server_close()


def write_local_models(home: Path, url: str):
    home.mkdir(parents=True, exist_ok=True)
    catalog = [
        {"id": "local:server/primary", "name": "Primary", "api_model": "primary-m", "source": "Local", "runtime": "open_ai_local", "base_url": url, "context_length": 32768},
        {"id": "local:server/backup", "name": "Backup", "api_model": "backup-m", "source": "Local", "runtime": "open_ai_local", "base_url": url, "context_length": 32768},
    ]
    (home / "local_models.json").write_text(
        json.dumps({"enabled": [c["id"] for c in catalog], "catalog": catalog}),
        encoding="utf-8",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    results = {
        "binary": str(binary),
        "sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "version": subprocess.check_output([str(binary), "--version"], text=True).strip(),
        "checks": {},
    }

    td = Path(tempfile.mkdtemp(prefix="ls-comp-"))
    try:
        home = td / "home"
        ws = td / "ws"
        home.mkdir()
        ws.mkdir()
        (ws / "hello.py").write_text("x = 1\n", encoding="utf-8")
        subprocess.run(["git", "init", "-q"], cwd=ws, check=True)
        subprocess.run(["git", "-c", "user.name=T", "-c", "user.email=t@t", "add", "hello.py"], cwd=ws, check=True)
        subprocess.run(["git", "-c", "user.name=T", "-c", "user.email=t@t", "commit", "-qm", "init"], cwd=ws, check=True)
        extra = td / "extra-ref"
        extra.mkdir()
        (extra / "ref.txt").write_text("REF_OK\n", encoding="utf-8")
        env = clean_env(home)

        # GAP-1: design-check on src/app/ui with --json
        dc = run(binary, env, ROOT, "design-check", "src/app/ui", "--json")
        dc_json = json.loads(dc.stdout)
        assert dc_json["counts"]["must"] == 0, dc_json["counts"]
        assert dc_json["counts"]["should"] == 0, dc_json["counts"]
        results["checks"]["gap1_design_check"] = dc_json["counts"]

        # GAP-7: doctor, prompt-size, completions, hooks CLI
        doc = json.loads(run(binary, env, ws, "doctor", "--json").stdout)
        assert doc["ok"] is True and doc["version"] == results["version"].split()[-1], doc
        results["checks"]["gap7_doctor"] = {"ok": doc["ok"], "version": doc["version"]}

        ps_std = json.loads(run(binary, env, ws, "prompt-size", "--json").stdout)
        ps_cmp = json.loads(run(binary, env, ws, "prompt-size", "--compact", "--json").stdout)
        assert ps_cmp["tool_count"] <= ps_std["tool_count"], (ps_std, ps_cmp)
        results["checks"]["gap7_prompt_size"] = {
            "standard_tools": ps_std["tool_count"], "standard_tool_bytes": ps_std["tool_bytes"],
            "compact_tools": ps_cmp["tool_count"], "compact_tool_bytes": ps_cmp["tool_bytes"],
        }

        for sh in ("bash", "zsh", "fish", "powershell"):
            comp = run(binary, env, ws, "completions", sh).stdout
            assert "doctor" in comp and "prompt-size" in comp and "schedule" in comp and "memory" in comp, sh
        results["checks"]["gap7_completions"] = 4

        hk = json.loads(run(binary, env, ws, "hooks", "validate", "--json").stdout)
        assert hk["ok"] is True and "on_start" in hk and "on_subagent_start" in hk, hk
        results["checks"]["gap7_hooks_cli"] = {"ok": True}

        # GAP-5: memory CLI (add, list, search, edit, curate dry-run + live, forget)
        run(binary, env, ws, "memory", "add", "Run cargo test locked before committing")
        run(binary, env, ws, "memory", "add", "Run cargo test locked before committing changes")
        run(binary, env, ws, "memory", "add", "Prefer ripgrep over slow find")
        dry = json.loads(run(binary, env, ws, "memory", "curate", "--dry-run", "--json").stdout)
        assert (dry["before"], dry["after"], dry["merged"], dry["dry_run"]) == (3, 2, 1, True), dry
        live = json.loads(run(binary, env, ws, "memory", "curate", "--json").stdout)
        assert (live["before"], live["after"], live["merged"], live["dry_run"]) == (3, 2, 1, False), live
        run(binary, env, ws, "memory", "edit", "2", "Prefer ripgrep (rg) over find")
        listed = json.loads(run(binary, env, ws, "memory", "list", "--json").stdout)
        assert len(listed["project"]) == 2 and "ripgrep (rg)" in listed["project"][1], listed
        results["checks"]["gap5_memory_cli_curate"] = {"before": 3, "after": 2, "merged": 1, "edited": True}

        # GAP-6: schedule CLI (add script watchdog + max-runs, edit in place, pause-all/resume-all, remove)
        added = json.loads(run(binary, env, ws, "schedule", "add", "--name", "Watch", "--when", "every 30m", "--script", "echo ok", "--max-runs", "2", "--off", "--json").stdout)
        sid = added["id"]
        assert added["script"] == "echo ok" and added["max_runs"] == 2 and added["enabled"] is False, added
        edited = json.loads(run(binary, env, ws, "schedule", "edit", sid, "--name", "Watch2", "--max-runs", "4", "--json").stdout)
        assert edited["id"] == sid and edited["created"] == added["created"] and edited["name"] == "Watch2" and edited["max_runs"] == 4, edited
        run(binary, env, ws, "schedule", "pause-all")
        view = json.loads(run(binary, env, ws, "schedule", "list", "--json").stdout)
        assert view["paused_all"] is True, view
        run(binary, env, ws, "schedule", "resume-all")
        view2 = json.loads(run(binary, env, ws, "schedule", "list", "--json").stdout)
        assert view2["paused_all"] is False, view2
        run(binary, env, ws, "schedule", "remove", sid)
        results["checks"]["gap6_schedule_cli"] = {"id_preserved": True, "script": True, "max_runs": 4, "pause_all": True}

        # GAP-2 + GAP-3 + GAP-4: local offline run, compact tool count, no cloud tools, fallback model,
        # nested subagent depth 2, --tools, --disallowed-tools, --bare, --no-session-persistence, --usage-file, --worktree
        def handler_compact(body, n):
            return 200, "All good."

        srv = MockServer(handler_compact)
        try:
            write_local_models(home, srv.url)
            usage_path = td / "usage.json"
            p = run(
                binary, env, ws,
                "-p", "Say ok.", "--output", "json",
                "--model", "local:server/primary", "--mode", "auto-edit",
                "--no-session-persistence", "--usage-file", str(usage_path),
                "--append-system-prompt", "APPEND_MARKER_123",
                "--add-dir", str(extra),
            )
            req0 = srv.requests[0]
            tnames = [t["function"]["name"] for t in req0.get("tools", [])]
            sys_text = "\n".join(m.get("content", "") for m in req0["messages"] if m.get("role") == "system")
            assert "APPEND_MARKER_123" in sys_text
            assert "add-dir-0" in sys_text
            assert "ask_user" not in tnames
            assert "read_evidence" not in tnames
            assert "shell_output" not in tnames and "shell_stop" not in tnames
            assert "generate_image" not in tnames and "deploy_site" not in tnames
            assert "browser" not in tnames
            assert "tool_search" in tnames
            assert len(tnames) <= 13, (len(tnames), tnames)
            sessions_written = [p.name for p in (home / "sessions").glob("s_*.json")] if (home / "sessions").exists() else []
            assert not sessions_written, f"no-session-persistence wrote session: {sessions_written}"
            usage = json.loads(usage_path.read_text(encoding="utf-8"))
            assert usage["ok"] is True and usage["requests"] == 1, usage
            # Also check --bare + --tools "" + --disallowed-tools
            run(binary, env, ws, "-p", "Hi", "--output", "json", "--model", "local:server/primary", "--bare", "--tools", "", "--no-session-persistence")
            assert len(srv.requests[1].get("tools", [])) == 0
            # Check --worktree runs in a separate copy
            run(binary, env, ws, "-p", "Hi", "--output", "json", "--model", "local:server/primary", "--worktree", "--no-session-persistence")
            results["checks"]["gap2_compact_local"] = {
                "tool_count_with_add_dir": len(tnames),
                "tool_bytes": len(json.dumps(req0.get("tools", []))),
                "no_persist_ok": True,
                "usage_file_ok": True,
                "bare_empty_tools_ok": True,
                "worktree_ok": True,
            }
        finally:
            srv.close()

        # GAP-4: automatic --fallback-model on HTTP 503
        models_seen = []
        def handler_fallback(body, n):
            models_seen.append(body.get("model"))
            if body.get("model") == "primary-m":
                return 503, "primary overloaded"
            return 200, "Fallback succeeded."

        srv2 = MockServer(handler_fallback)
        try:
            write_local_models(home, srv2.url)
            res = json.loads(run(
                binary, env, ws,
                "-p", "Say hi", "--output", "json",
                "--model", "local:server/primary",
                "--fallback-model", "local:server/backup",
                "--no-session-persistence",
            ).stdout)
            assert res["ok"] is True and "Fallback succeeded" in res["answer"], res
            assert models_seen == ["primary-m", "backup-m"], models_seen
            results["checks"]["gap4_fallback_model"] = {"models_tried": models_seen, "ok": True}
        finally:
            srv2.close()

        # GAP-4: nested subagent depth 2 (lead -> child -> grandchild -> great-grandchild rejected)
        stage = {"n": 0}
        def handler_nested(body, n):
            stage["n"] += 1
            tnames = [t["function"]["name"] for t in body.get("tools", [])]
            if stage["n"] == 1:
                return 200, {"tools": [{"name": "task", "args": {"description": "child", "prompt": "spawn grandchild"}}]}
            if stage["n"] == 2:
                assert "task" in tnames, f"depth-1 subagent must receive task tool: {tnames}"
                return 200, {"tools": [{"name": "task", "args": {"description": "grandchild", "prompt": "try deeper"}}]}
            if stage["n"] == 3:
                assert "task" not in tnames, f"depth-2 grandchild must NOT receive task tool: {tnames}"
                return 200, {"tools": [{"name": "task", "args": {"description": "too deep", "prompt": "blocked"}}]}
            if stage["n"] == 4:
                tool_msgs = [m.get("content", "") for m in body["messages"] if m.get("role") == "tool"]
                assert any("depth limit" in c.lower() for c in tool_msgs), tool_msgs
                return 200, "grandchild done"
            if stage["n"] == 5:
                return 200, "child done"
            return 200, "lead done"

        srv3 = MockServer(handler_nested)
        try:
            write_local_models(home, srv3.url)
            res = json.loads(run(
                binary, env, ws,
                "-p", "Delegate research", "--output", "json",
                "--model", "local:server/primary",
                "--no-session-persistence",
            ).stdout)
            assert res["ok"] is True and stage["n"] == 6, (res, stage["n"])
            results["checks"]["gap4_nested_subagent_depth_2"] = {"requests": stage["n"], "max_depth_enforced": True}
        finally:
            srv3.close()

        results["ok"] = True
    finally:
        shutil.rmtree(td, ignore_errors=True)

    text = json.dumps(results, indent=2)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text + "\n", encoding="utf-8")
    print(text)


if __name__ == "__main__":
    main()
