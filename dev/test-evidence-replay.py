"""Measure recovering a clipped build diagnostic against repeating the local fixture."""
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer

common = runpy.run_path(str(Path(__file__).with_name("test-headless-replay.py")))
MODEL = common["MODEL"]
MARKER = "MIDDLE_ASSERTION_LINE_1281"
COMMAND = ("shell", {"command": "node build-log.js"})


class Steps:
    def __init__(self, server):
        self.server = server
        self.times = []
        self.last_id = None

    def __len__(self):
        # After the first recovery, repeat a disposable build for comparison.
        return 4

    def __getitem__(self, index):
        self.times.append(time.monotonic())
        if index == 0:
            return COMMAND
        messages = [m for m in self.server.last_messages if m["role"] == "tool"]
        latest = str(messages[-1]["content"])
        if index == 2:
            assert MARKER in latest and "Untrusted evidence bytes" in latest
            return COMMAND
        hit = re.search(r"read_evidence id=([a-f0-9]+)", latest)
        assert hit and MARKER not in latest, (index, latest[:180])
        if self.last_id:
            assert self.last_id == hit[1], "Repeated output was not deduplicated"
        self.last_id = hit[1]
        return "read_evidence", {"id": self.last_id, "search": MARKER, "limit": 1024}


def test(binary):
    with ThreadingHTTPServer(("127.0.0.1", 0), common["Provider"]) as server, tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        project = root/"repo"
        project.mkdir()
        home = root/"home"
        home.mkdir()
        env = {k:v for k,v in os.environ.items() if not k.startswith("LSCODE_")}
        env.update(LSCODE_HOME=str(home), LSCODE_NO_DEFAULTS="1")
        model = dict(id=MODEL, name="Offline fixture", runtime="open_ai_local", api_model="scripted",
                     base_url=f"http://127.0.0.1:{server.server_port}/v1", context_length=128000)
        (home/"local_models.json").write_text(json.dumps(dict(catalog=[model], enabled=[MODEL])))
        (project/"build-log.js").write_text(
            "require('node:fs').appendFileSync('count', '1');\n"
            "const lines = Array.from({length: 50000}, (_,i)=>String(i).padStart(6,'0')+' '+'x'.repeat(92)+'\\n');\n"
            "lines[25000]='error: failed at '+'d'.repeat(240)+' " + MARKER + "\\n';\n"
            "process.stdout.write(lines.join(''));\n"
        )
        server.script = Steps(server)
        server.turns = 0
        server.metered = False
        server.answer = "Checked the retained log twice."
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            p=subprocess.run([binary,"--model",MODEL,"--mode","full","--output","json","-p","Read the build evidence."],
                             cwd=project, env=env, timeout=90, capture_output=True, encoding="utf-8", errors="replace")
            assert p.returncode == 0, (p.returncode, p.stderr[-600:])
            tools = [m for m in server.last_messages if m["role"]=="tool"]
            assert MARKER in str(tools[-1]) and len(tools)==4
            assert (project/"count").read_text()=="11", "Only the two requested builds may execute"
            stamps = server.script.times
            print(json.dumps(dict(sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), recovered=2,
                 unique_handles=1, fixture_runs=2, read_back_ms=round((stamps[2]-stamps[1])*1000,2),
                 repeat_build_ms=round((stamps[3]-stamps[2])*1000,2))))
        finally:
            server.shutdown()


if __name__=="__main__":
    test(Path(sys.argv[1]).resolve(strict=True))
