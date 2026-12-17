"""Replay local model responses through the CLI and both SDKs, with no account."""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
MODEL = "local:offline-evaluation"


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert request["model"] == "scripted"
        self.server.last_messages = request["messages"]
        idx = self.server.turns
        self.server.turns += 1
        if idx < len(self.server.script):
            name, args = self.server.script[idx]
            delta = {"tool_calls":[dict(index=0,id=f"sample{idx}",type="function",
                function={"name":name,"arguments":json.dumps(args)})]}
            reason = "tool_calls"
        else:
            delta = {"content":self.server.answer}
            reason = "stop"
        item = dict(id="scripted", model="scripted", choices=[dict(delta=delta, index=0, finish_reason=reason)])
        if self.server.metered and not (getattr(self.server,"omit_last_usage",False) and idx == len(self.server.script)):
            item["usage"] = dict(prompt_tokens=100, completion_tokens=8, total_tokens=108,
                                 prompt_tokens_details={"cached_tokens":20})
        body = f"data: {json.dumps(item)}\n\ndata: [DONE]\n\n".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def test(server, binary, root):
    work = root/"repo"
    private = root/"home"
    work.mkdir()
    private.mkdir()
    env = {k:v for k,v in os.environ.items() if not k.startswith("LSCODE_")}
    env.update(LSCODE_HOME=str(private),LSCODE_NO_DEFAULTS="1",PYTHONUTF8="1")
    model = dict(id=MODEL,name="Offline fixture",runtime="open_ai_local",api_model="scripted",
                 base_url=f"http://127.0.0.1:{server.server_port}/v1",context_length=128000)
    (private/"local_models.json").write_text(json.dumps(dict(catalog=[model],enabled=[MODEL])))
    checks = work/".lscode"
    book = checks/"runbooks"
    book.mkdir(parents=True)
    (book/"check.md").write_text("Check the selected package.")
    (book/"check.inputs.json").write_text(json.dumps({"type":"object","required":["package"]}))
    contract = root/"output.json"
    contract.write_text(json.dumps({"type":"object","properties":{"checked":{"type":"boolean"}},"required":["checked"]}))
    schema = ["--output-schema",contract]
    recipe = ["/run check","--input-json",'{"package":"example"}',*schema]
    sentinel = "PRIVATE_PROMPT_MUST_NOT_ENTER_METRICS"
    metrics = root/"events.jsonl"
    server.script = []
    server.metered = True
    server.answer = '{"checked":true}'
    cases = []

    def run(name, task=None, mode="full", code=0, trace=True):
        server.turns = 0
        command = [binary,"--model",MODEL,"--mode",mode,"--output","stream-json","-p",*(task or [sentinel])]
        if trace:
            command += ["--metrics",metrics]
        p = subprocess.run(command,env=env,cwd=work,timeout=40,encoding="utf-8",errors="replace",capture_output=True)
        events=[json.loads(line) for line in p.stdout.splitlines() if line]
        assert p.returncode == code and events, (name,p.returncode,p.stderr[-500:],p.stdout[-500:])
        last = events[-1]
        assert last["type"]=="result" and last["schema_version"]==2 and server.turns, (name,last)
        if trace:
            data = metrics.read_text(encoding="utf-8")
            assert sentinel not in data and "value.js" not in data and "checked" not in data
            rec = json.loads(data.splitlines()[-1])
            assert rec["status"]==last["status"] and rec["verified"]==last["verified"]
            assert rec["elapsed_ms"]>=0 and rec["role"]=="lead"
            measured = last["measured_usage"]
            for field, value in measured.items():
                assert rec[field] == value, (name, field, rec, measured)
            assert last["wallet_debit_usd"] == rec["wallet_debit_usd"]
            assert last["provider_value_usd"] == rec["cost_usd"]
            if server.metered and not getattr(server, "omit_last_usage", False):
                assert rec["input_tokens"]==last["input_tokens"]==100*server.turns, (name,rec,last)
                assert rec["output_tokens"]==last["output_tokens"]==8*server.turns
            else:
                assert rec["cost_usd"] is None and rec["input_tokens"] is None, rec
            if last["verification"]:
                history = [e for e in events if e["type"]=="verification"]
                assert history[-1]["checks"]==last["verification"]
        cases.append(name)
        return last

    assert run("valid",recipe)["structured"] == {"checked":True}
    # Both SDK calls use this fixture's default model, isolated from the user's settings.
    (private/"settings.json").write_text(json.dumps({"model_main": MODEL}), encoding="utf-8")
    py = """import sys, json
sys.path.insert(0,sys.argv[1])
from lscode_sdk import run_recipe
print(json.dumps(run_recipe("check",{"package":"example"},binary=sys.argv[2],output_schema=sys.argv[3],repair_output=sys.argv[4]=="repair")))"""
    js = """import {pathToFileURL} from 'node:url';
const {runRecipe} = await import(pathToFileURL(process.argv[1]).href);
console.log(JSON.stringify(await runRecipe("check", {package:"example"},
    {binary:process.argv[2],outputSchema:process.argv[3],repairOutput:process.argv[4]==="repair"})));"""
    for name, command in [
        ("Python", [sys.executable, "-c", py, ROOT/"sdk/python"]),
        ("TypeScript", ["node","--input-type=module","-e",js,ROOT/"sdk/typescript/server.mjs"])
    ]:
        for operation, answer in [
            ("valid", '{"checked":true}'),
            ("invalid", '{"checked":3}'),
            ("repair", "\x60\x60\x60json\n{\"checked\":true}\n\x60\x60\x60")
        ]:
            server.turns = 0
            server.answer = answer
            process=subprocess.run([*command,binary,contract,operation],env=env,cwd=work,capture_output=True,
                                      encoding="utf-8", errors="replace", timeout=30)
            assert server.turns == 1, (name, operation, server.turns, process.stderr[-500:])
            if operation == "invalid":
                assert process.returncode != 0 and "invalid_output" in process.stderr, (name, process.stderr[-500:])
            else:
                assert process.returncode == 0, (name, process.stdout[-250:],process.stderr[-500:])
                response=json.loads(process.stdout)
                assert response["structured"]=={"checked":True} and response["status"]=="done" and response["ok"]
                assert response["measured_usage"]["usage_known"] and not response["verified"]
            cases.append(name + " " + operation)
    server.answer = "invalid"
    assert run("malformed",recipe,code=1)["status"]=="invalid_output"
    server.answer = "\x60\x60\x60json\n{\"checked\":true}\n\x60\x60\x60"
    assert run("bounded repair",[*recipe,"--repair-output"])["structured"]=={"checked":True}
    server.answer = "Finished."
    server.metered = False
    assert not run("unknown usage")["usage_known"]
    server.metered = True
    server.script = [("write_file",dict(path="value.js",content="module.exports=2;\n"))]
    # npm prints "> example@1.0.0 test" even for assertion scripts with no numerical summary.
    (work/"package.json").write_text(json.dumps({"name":"example","version":"1.0.0","scripts":{"typecheck":"node check.js","test":"node unit.js"}}))
    (work/"check.js").write_text("console.log('STATIC_FAILED'); process.exit(1);\n")
    (work/"unit.js").write_text("require('node:assert').strictEqual(require('./value'),2); console.log('all passed');")
    bad=run("failed static check",code=1)
    assert not bad["verified"] and any(r["status"]=="failed" for r in bad["verification"]), bad
    assert any(r["status"]=="passed" and r["command"]=="npm run test" for r in bad["verification"])
    (work/"value.js").unlink()
    (work/"check.js").write_text("console.log('types ok')")
    good=run("all pass")
    assert good["verified"] and len(good["verification"])==2,good
    (work/"value.js").unlink()
    skipped=run("execution disabled",[sentinel+" Do not run commands."])
    assert not skipped["verified"] and {r["status"] for r in skipped["verification"]}=={"skipped"}, skipped
    (work/"value.js").unlink()
    denied=run("permission refused",mode="ask",code=2)
    assert not denied["verified"] and not (work/"value.js").exists(), denied
    # A successful process is insufficient proof when a test adapter ran no cases.
    settings = checks/"checks.json"
    for name, cmd, script in [
        ("npm banner without results", "npm run test", ""),
        ("silent assertion", "npm run test", "require('node:assert').strictEqual(require('./value'),2)"),
        ("whitespace only", "node unit.js", "console.log('   ')"),
    ]:
        (work/"unit.js").write_text(script)
        settings.write_text(json.dumps({"static": None, "test": cmd}))
        quiet = run(name)
        row, = quiet["verification"]
        assert quiet["status"] == "done" and not quiet["verified"], quiet
        assert row["command"] == cmd and row["status"] == "uncovered", row
        assert "without reporting results" in row["detail"], row
        (work/"value.js").unlink()
    # A wrapper can mask the process exit while forwarding the runner summary.
    (work/"unit.js").write_text("console.log('# tests 2\\n# pass 1\\n# fail 1')")
    settings.write_text(json.dumps({"static": None, "test": "npm run test"}))
    failed = run("reported failure with successful exit", code=1)
    assert not failed["verified"] and [p["status"] for p in failed["verification"]] == ["failed"], failed
    (work/"value.js").unlink()
    for name, cmd, line in [
        ("custom zero tests", "node run.js", "Ran 0 tests in 0.000s"),
        ("all Node tests skipped", "node --test empty.test.js", ""),
        ("suite count without cases", "node run.js", "1 test suite, 0 tests"),
    ]:
        (work/"run.js").write_text("console.log("+json.dumps(line)+")")
        (work/"empty.test.js").write_text("require('node:test').skip('ignored',()=>{})")
        settings.write_text(json.dumps({"static": None, "test": cmd}))
        zero = run(name, code=1)
        assert not zero["verified"] and [p["status"] for p in zero["verification"]] == ["empty"], zero
        (work/"value.js").unlink()
    for name, filename, cfg in [
        ("blank SQL check", "migration.sql", {"sql": "  "}),
        ("missing dependent", "value.js", {"dependents":["unavailable/dep"]})
    ]:
        (work/"run.js").write_text("console.log('1 passed')")
        settings.write_text(json.dumps(dict(static=None, test="node run.js", **cfg)))
        server.script=[("write_file",dict(path=filename,content="select 1;\n"))]
        partial = run(name)
        assert not partial["verified"] and {p["status"] for p in partial["verification"]} == {"passed","uncovered"}, partial
        (work/filename).unlink()
    settings.unlink()
    server.omit_last_usage = True
    server.script=[("read_file", dict(path="unit.js"))]
    mixed=run("mixed usage")
    assert mixed["input_tokens"]==100 and mixed["measured_usage"]["unknown_requests"]==1, mixed
    assert mixed["wallet_debit_usd"] is None and not mixed["usage_known"]
    server.omit_last_usage = False
    server.script=[]
    other = root/"reference"
    other.mkdir()
    subprocess.run(["git","init","-q"],check=True,cwd=other,env=env)
    for n in range(10):
        (other/f"example{n}.rs").write_text(f"pub fn reference_only_{n}() {{}}\n")
    def attach(*params):
        subprocess.run([binary,"reference",*params],env=env,cwd=work,capture_output=True,check=True)
    attach("library",other)
    server.script=[("reference_read",dict(alias="library",action="read_file",path=f"example{n}.rs")) for n in range(10)]
    run("ten read-only reference lookups")
    responses=json.dumps([m for m in server.last_messages if m.get("role")=="tool"])
    for n in range(10):
        assert f"reference_only_{n}" in responses, responses[-800:]
    server.script=[("reference_read",dict(alias="library",action="repo_map",query="reference_only_5")),
                   ("reference_read",dict(alias="library",action="grep",pattern="reference_only_5")),
                   ("reference_read",dict(alias="library",action="write_file",path="new.txt")),
                   ("reference_read",dict(alias="library",action="read_file",path="../output.json"))]
    run("reference map, search and boundaries")
    responses=[str(m) for m in server.last_messages if m.get("role")=="tool"]
    assert "reference_only_5" in responses[0] and "reference_only_5" in responses[1], str(responses)[:400]
    assert "reads only" in responses[2] and "unavailable" in responses[3],responses[2:]
    assert not (work/"new.txt").exists() and not (other/"new.txt").exists()
    attach("--remove","library")
    server.script=[]
    cases.extend(handoff(server,binary,private,root))
    confirmed=list(cases)
    elapsed = {True:[],False:[]}
    for i in range(8):
        for trace in (i%2==0, i%2!=0):
            before=time.monotonic()
            run("timing",trace=trace)
            elapsed[trace].append(1000*(time.monotonic()-before))
    plain = median(elapsed[False])
    traced = median(elapsed[True])
    print(json.dumps(dict(cases=confirmed, timing_pairs=8, median_ms=round(plain,2), traced_ms=round(traced,2),
                          overhead_pct=round((traced/plain-1)*100,2))))


def handoff(provider, binary, private, root):
    """Exercise actual session permission, interruption and rewind over loopback."""
    sys.path.insert(0,str(ROOT/"sdk/python"))
    from lscode_sdk import LSCodeServer
    repo = root/"handoff"
    repo.mkdir()
    marker = repo/"notes.txt"
    before = "original naïve 中文\r\n".encode()
    after = "candidate α\r\n".encode()
    mine = "new user edit λ\r\n".encode()
    script = [("write_file",dict(path="notes.txt",content=after.decode()))]
    def wait_until(read):
        end=time.monotonic()+10
        while time.monotonic()<end:
            item=read()
            if item:
                return item
            time.sleep(.05)
        raise AssertionError("Expected handoff event absent")
    with LSCodeServer(binary=str(binary),cwd=str(repo),port=0,
                      env={"LSCODE_HOME":str(private),"LSCODE_NO_DEFAULTS":"1","LSCODE_REWIND_JOURNAL":"1"}) as api:
        client=api.client
        def new(mode):
            provider.turns=0
            provider.script=script
            return client.create_session(cwd=str(repo),model=MODEL,mode=mode)["session"]["id"]
        def events():
            return client.get_session_messages(sid)["events"]
        def permission():
            return next((e["event"]["PermissionNeeded"] for e in events() if e["kind"]=="permission_needed"),None)
        marker.write_bytes(before)
        sid=new("ask")
        client.send_message(sid, "Update notes.")
        prompt=wait_until(permission)
        marker.write_bytes(mine)
        client.respond_permission(sid,prompt["id"],"once")
        wait_until(lambda:any("Conflict" in str(e) for e in events()))
        assert marker.read_bytes()==mine
        client.cancel_session(sid)
        sid=new("ask")
        client.send_message(sid,"Cancel during approval.")
        wait_until(permission)
        client.cancel_session(sid)
        wait_until(lambda:any("Cancelled" in str(e) for e in events()))
        assert marker.read_bytes()==mine
        marker.write_bytes(before)
        sid=new("full")
        response=client.send_and_wait(sid,"Apply a small change.",timeout_secs=15)
        assert response["status"]=="done" and marker.read_bytes()==after,(response,marker.read_bytes())
        assert response["measured_usage"]["usage_known"] and response["verified"] is False, response
        journal=wait_until(lambda:next((p for p in private.rglob("*.rewind") if b"notes.txt" in p.read_bytes()),None))
        _, snapshots, hashes=json.loads(journal.read_text(encoding="utf-8"))
        assert next(iter(hashes[-1].values()))==[hashlib.sha256(v).hexdigest() for v in (before,after)]
        cp=snapshots[-1]
        assert bytes(next(iter(cp["files"].values())))==before and bytes(next(iter(cp["after"].values())))==after
        marker.write_bytes(mine)
        client.undo_session(sid)
        wait_until(lambda:any("Chat preserved" in str(e) and "three-way preview" in str(e) for e in events()))
        assert marker.read_bytes()==mine
        marker.write_bytes(after)
        client.undo_session(sid)
        wait_until(lambda:marker.read_bytes()==before)
        client.redo_session(sid)
        wait_until(lambda:marker.read_bytes()==after)
        provider.script=[]
    return ["approval conflict","cancellation","journal","undo conflict","undo","redo"]


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary",type=Path)
    args=parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1",0),Provider) as server, tempfile.TemporaryDirectory() as tmp:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            test(server,args.binary.resolve(strict=True),Path(tmp))
        finally:
            server.shutdown()
