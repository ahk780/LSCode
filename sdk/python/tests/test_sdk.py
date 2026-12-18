import asyncio
import json
import os
import pathlib
import shutil
import sys
import tempfile
import unittest

SDK_DIR = pathlib.Path(__file__).resolve().parent.parent
REPO_ROOT = SDK_DIR.parent.parent
sys.path.insert(0, str(SDK_DIR))

from lscode_sdk import AsyncLSCodeClient, LSCodeApiError, LSCodeClient, LSCodeServer, connect_or_spawn


def resolve_binary() -> pathlib.Path:
    env_bin = os.environ.get("LSCODE_BIN")
    if env_bin:
        return pathlib.Path(env_bin)
    exe = "lscode.exe" if os.name == "nt" else "lscode"
    return REPO_ROOT / "target" / "release" / exe


class PythonSDKIntegrationTests(unittest.TestCase):
    def test_sync_and_async_sdk_against_real_server(self) -> None:
        binary = resolve_binary()
        if not binary.is_file():
            self.fail(f"Compiled binary not found at {binary}")

        tmp_root = pathlib.Path(tempfile.mkdtemp(prefix="lscode-py-sdk-"))
        home_dir = tmp_root / "home"
        proj_dir = tmp_root / "proj"
        home_dir.mkdir(parents=True, exist_ok=True)
        proj_dir.mkdir(parents=True, exist_ok=True)

        try:
            with LSCodeServer(
                binary=str(binary),
                cwd=str(proj_dir),
                port=0,
                token="py-sdk-secret-token-123456",
                env={"LSCODE_HOME": str(home_dir)},
            ) as srv:
                assert srv.client is not None
                assert srv.async_client is not None
                client = srv.client

                # 1. Health & connect_or_spawn reuse
                h = client.health()
                self.assertTrue(h["ok"])
                reused = connect_or_spawn(base_url=srv.url, token=srv.token)
                self.assertIsInstance(reused, LSCodeClient)

                # 2. Memory add & search
                add = client.add_memory("Use pytest for Python verification", scope="project", tags=["testing"], importance=5, cwd=str(proj_dir))
                self.assertTrue(add["added"])
                mem = client.search_memory("pytest verification", cwd=str(proj_dir))
                self.assertEqual(len(mem["hits"]), 1)

                # 3. Schedules cron + next_runs + delete
                sc = client.create_schedule({
                    "name": "Nightly audit",
                    "cron": "@daily",
                    "timezone": "UTC",
                    "task": "Audit dependencies",
                    "mode": "plan",
                })
                sched_id = sc["schedule"]["id"]
                listed = client.list_schedules()
                self.assertEqual(len(listed["schedules"]), 1)
                self.assertEqual(len(listed["schedules"][0]["next_runs"]), 3)
                client.toggle_schedule(sched_id, False)
                client.delete_schedule(sched_id)

                # 4. Plugins create + test + remove
                cp = client.create_plugin("py-demo-plug", scope="personal", description="Python SDK test")
                self.assertTrue(cp["ok"])
                tp = client.test_plugin("py-demo-plug")
                self.assertEqual(tp["id"], "py-demo-plug")
                client.remove_plugin("py-demo-plug")

                # 5. Workflows + JSON-RPC 2.0 batch
                wf = client.create_workflow({
                    "slug": "py-wf",
                    "name": "Py WF",
                    "source": "custom",
                    "prompt_template": "Handle {{payload.ticket}}",
                    "conditions": [{"path": "payload.priority", "op": "gt", "value": "5"}],
                    "mode": "plan",
                })
                self.assertTrue(wf["secret"].startswith("whsec_"))
                dry_miss = client.trigger_workflow("py-wf", payload={"ticket": "T-1", "priority": 2}, dry_run=True)
                self.assertFalse(dry_miss["accepted"])
                dry_hit = client.trigger_workflow("py-wf", payload={"ticket": "T-2", "priority": 9}, dry_run=True)
                self.assertTrue(dry_hit["accepted"])
                self.assertIn("Handle T-2", dry_hit["prompt_preview"])
                client.delete_workflow("py-wf")

                batch = client.rpc_batch([
                    {"id": 1, "method": "health"},
                    {"id": 2, "method": "skills.proposals"},
                    {"id": 3, "method": "schedules.list"},
                ])
                self.assertEqual(len(batch), 3)
                self.assertTrue(batch[0]["result"]["ok"])

                # 6. Async client parity
                async def _check_async() -> None:
                    ac: AsyncLSCodeClient = srv.async_client  # type: ignore[assignment]
                    ah = await ac.health()
                    self.assertTrue(ah["ok"])
                    ab = await ac.rpc_batch([{"id": 99, "method": "config.get"}])
                    self.assertEqual(ab[0]["id"], 99)

                asyncio.run(_check_async())

                # 7. Auth rejection
                bad = LSCodeClient(base_url=srv.url, token="bad-token")
                with self.assertRaises(LSCodeApiError) as ctx:
                    bad.list_sessions()
                self.assertEqual(ctx.exception.status, 401)
        finally:
            shutil.rmtree(tmp_root, ignore_errors=True)


class RecipeTests(unittest.TestCase):
    def test_typed_inputs_without_provider(self):
        from lscode_sdk import run_recipe
        with tempfile.TemporaryDirectory() as root:
            folder = pathlib.Path(root, ".lscode", "runbooks")
            folder.mkdir(parents=True)
            (folder / "check.md").write_text("Check the given package.")
            (folder / "check.inputs.json").write_text(json.dumps({"type": "object", "required": ["package"]}))
            kwargs = dict(binary=str(resolve_binary()), cwd=root, validate_only=True)
            with self.assertRaisesRegex(ValueError, "package"):
                run_recipe("check", {}, **kwargs)
            result = run_recipe("check", {"package": "sdk"}, **kwargs)
            self.assertTrue(result["ok"])
            self.assertFalse(result["invoked"])


if __name__ == "__main__":
    unittest.main()


class _FakeServer:
    """A small stand-in for `lscode serve`, scripted by each test."""

    def __init__(self, handler):
        import http.server
        import threading

        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args):
                pass

            def do_GET(self):
                handler(outer, self)

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or 0)
                self.body = self.rfile.read(length).decode("utf-8") if length else ""
                handler(outer, self)

        self.hits = []
        self.open_streams = 0
        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def _sse(req, frames, hold=0.0):
    import time

    req.send_response(200)
    req.send_header("Content-Type", "text/event-stream")
    req.send_header("Connection", "close")
    req.end_headers()
    for frame in frames:
        req.wfile.write(frame.encode("utf-8"))
        req.wfile.flush()
    end = time.time() + hold
    try:
        while time.time() < end:
            time.sleep(0.05)
            req.wfile.write(b": keepalive\n\n")
            req.wfile.flush()
    except OSError:
        pass


def _json(req, status, body):
    raw = json.dumps(body).encode("utf-8")
    req.send_response(status)
    req.send_header("Content-Type", "application/json")
    req.send_header("Content-Length", str(len(raw)))
    req.end_headers()
    req.wfile.write(raw)


class PythonSDKBehaviourTests(unittest.TestCase):
    def test_a_stream_carries_on_after_a_break_and_gives_up_on_a_server_that_is_gone(self) -> None:
        def handler(srv, req):
            srv.hits.append(req.headers.get("Last-Event-ID"))
            n = len(srv.hits)
            if "/nope/" in req.path:
                return _json(req, 404, {"error": "Session not found."})
            if n == 1:
                # One event, then the connection breaks in the middle of the answer.
                return _sse(req, ['id: 1\nevent: text\ndata: {"Text": "one"}\n\n'])
            if n == 2:
                return _json(req, 503, {"error": "restarting"})
            _sse(req, ['id: 2\nevent: text\ndata: {"Text": "two"}\n\n', 'id: 3\nevent: turn_finished\ndata: {"TurnFinished": "Done"}\n\n'])

        srv = _FakeServer(handler)
        try:
            client = LSCodeClient(base_url=srv.url)
            got = []
            for ev in client.stream_events("s1", reconnect=True, retry_secs=0.01):
                got.append(ev.data.get("Text", ev.event))
                if ev.event == "turn_finished":
                    break
            self.assertEqual(got, ["one", "two", "turn_finished"])
            self.assertEqual(srv.hits, [None, "1", "1"], "it carries on after the last event it had")

            # A session that is gone is an API error, said once.
            before = len(srv.hits)
            with self.assertRaises(LSCodeApiError) as raised:
                list(client.stream_events("nope", reconnect=True, retry_secs=0.01))
            self.assertEqual(raised.exception.status, 404)
            self.assertEqual(len(srv.hits), before + 1)
        finally:
            srv.close()

        # A server that never comes back is given up on after the tries allowed.
        dead = LSCodeClient(base_url="http://127.0.0.1:9")
        with self.assertRaises(OSError):
            list(dead.stream_events("s1", reconnect=True, retry_secs=0.01, max_reconnects=2))

    def test_a_question_is_handed_back_and_answered_and_the_async_client_lets_go_of_its_stream(self) -> None:
        import threading

        answers = {"wait": 0}

        def handler(srv, req):
            srv.hits.append(f"{req.command} {req.path.split('/')[-1].split('?')[0]} {getattr(req, 'body', '')}")
            if req.path.endswith("/events"):
                srv.open_streams += 1
                try:
                    _sse(req, ['id: 1\nevent: text\ndata: {"Text": "hello"}\n\n'], hold=30.0)
                finally:
                    srv.open_streams -= 1
                return
            if req.path.endswith("/messages"):
                return _json(req, 200, {"session_id": "s1", "status": "needs_input", "answer": "", "errors": [], "pending": {"kind": "permission", "id": 7, "summary": "Run rm -rf build"}})
            if req.path.endswith("/wait"):
                answers["wait"] += 1
                if answers["wait"] == 1:
                    return _json(req, 200, {"session_id": "s1", "status": "needs_input", "answer": "", "errors": [], "pending": {"kind": "question", "id": 8, "question": "Which?", "options": ["a", "b"]}})
                return _json(req, 200, {"session_id": "s1", "status": "done", "answer": "Deleted build, took a.", "errors": []})
            _json(req, 200, {"ok": True})

        srv = _FakeServer(handler)
        try:
            client = LSCodeClient(base_url=srv.url)
            # No handler: the question comes back to the caller instead of the call sitting out its time.
            asked = client.send_and_wait("s1", "clean up")
            self.assertEqual((asked["status"], asked["pending"]["id"]), ("needs_input", 7))

            # With handlers, the turn is seen through to its end.
            done = client.collect_turn("s1", "clean up", on_permission=lambda p: "once", on_question=lambda q: q["options"][0])
            self.assertEqual((done["status"], done["answer"]), ("done", "Deleted build, took a."))
            sent = " | ".join(srv.hits)
            self.assertIn('"decision": "once"', sent)
            self.assertIn('"answer": "a"', sent)

            async def run() -> None:
                ac = AsyncLSCodeClient(base_url=srv.url)
                # Methods that were never written out for asyncio exist now.
                self.assertTrue((await ac.respond_permission("s1", 7, "deny"))["ok"])
                self.assertTrue((await ac.cancel_session("s1"))["ok"])
                self.assertEqual((await ac.wait_turn("s1", 30))["status"], "done")
                async for ev in ac.stream_events("s1"):
                    self.assertEqual(ev.data["Text"], "hello")
                    break

            asyncio.run(run())
            # The reader stopped after one event. Its thread and its connection are gone soon after,
            # not held for as long as the session lives.
            deadline = __import__("time").time() + 5
            while __import__("time").time() < deadline and (srv.open_streams or any(t.name == "lscode-sse" for t in threading.enumerate())):
                __import__("time").sleep(0.05)
            self.assertEqual(srv.open_streams, 0, "the stream's connection is closed")
            self.assertFalse(any(t.name == "lscode-sse" for t in threading.enumerate()), "the stream's thread has ended")
        finally:
            srv.close()
