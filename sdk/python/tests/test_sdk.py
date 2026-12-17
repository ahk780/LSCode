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
