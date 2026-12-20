"""Run a two-round offline collaboration in an invisible Windows WebView2 host.

Uses the Window's embedded asset handler, real WebView2 IPC in both directions,
and the Rust test that runs the actual session service and a simulated provider.
No LS Code account, installed app, production service or paid model is used.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
WINDOW = ROOT / "src/app"
CASE = "agent::collaboration::tests::window_to_engine_team_round_trip"

# Run only the fixed input asserted by the Rust test. All browser interactions
# occur inside this test's private WebView, with the production page scripts.
DRIVER = r"""
window.addEventListener("error", e => window.ipc.postMessage(JSON.stringify({t:"test_error",message:e.message})));
window.addEventListener("load", async () => {
    const sleep = ms => new Promise(r => setTimeout(r, ms));
    const find = s => document.querySelector(s);
    const until = async (f, label) => {
        for (let n=0; n<800; ++n) {  // Includes the real 15-second pause between rounds.
            if (f()) return;
            await sleep(50);
        }
        throw new Error("Timed out on "+label);
    };
    try {
        await until(() => find("#model-name")?.textContent.includes("Alpha"), "model catalog");
        const input = find("#input");
        const fill = v => {
            input.focus();
            input.value = v;
            input.setSelectionRange(v.length, v.length);
            input.dispatchEvent(new Event("input", {bubbles:true}));
        };
        // Star in the chat picker, then mix a direct mention with a pinned helper.
        const toggle = find("#model-select .select-btn");
        toggle.click();
        find('#model-select .m-row[data-model="second"] .m-pin').click();
        toggle.click();
        fill("@first");
        const first = '#mention-pop .mention-model[data-model="first"]';
        await until(() => find(first), "mention");
        find(first).click();
        await until(() => find('#collab-bar .collab-chip[data-model="first"]'), "first chip");
        find("#collab-bar .collab-more").click();
        const pinnedTab = '#collab-model .menu-tab[data-source="pinned"]';
        await until(() => find(pinnedTab), "shared pinned tab");
        find(pinnedTab).click();
        const favorite = '#collab-model .m-row.pinned[data-model="second"]';
        if (document.querySelectorAll("#collab-model .m-row").length !== 1) throw Error("Pinned filter mismatch");
        find(favorite+" .m-pick").click();
        await until(() => find('.collab-member[data-model="second"]'), "selected favorite");
        find(favorite+" .m-pin").click();
        const set = (node, value) => {node.value=value; node.dispatchEvent(new Event("change", {bubbles:true}));};
        if (find("#collab-strategy").value !== "auto") throw Error("Teamwork should be the default");
        find("#collab-workspace").click();
        set(find('.collab-member[data-model="first"] .collab-effort'), "low");
        set(find("#collab-execution"), "continuous");
        set(find("#collab-minutes-mode"), "unlimited");
        set(find("#collab-concurrency-mode"), "auto");
        set(find("#collab-rounds-mode"), "custom");
        const rounds = find("#collab-rounds");
        rounds.value = "2";
        rounds.dispatchEvent(new Event("input", {bubbles:true}));
        rounds.dispatchEvent(new Event("change", {bubbles:true}));
        find("#modal-actions .primary").click();
        toggle.click();
        const sharedPins = !find('#model-select .menu-tab[data-source="pinned"]')
            && !!find('#model-select .m-row.on[data-model="leader"]');
        toggle.click();
        fill("Solve the example exactly");
        input.dispatchEvent(new KeyboardEvent("keydown", {key:"Enter",code:"Enter",bubbles:true,cancelable:true}));
        await until(() => find("#collab-view-team") && find(".collab-response"), "first round");
        const view = find("#collab-view-team"), panel = find(".collab-panel");
        const positions = () => {
            const left = selector => find(selector).getBoundingClientRect().left;
            const label = document.createRange();
            label.selectNodeContents(view);
            const scroll = find("#scroll");
            return { button:left("#collab-view-team"), label:label.getBoundingClientRect().left,
                feed:left("#feed"), composer:left("#composer .input-box"), gutter:scroll.offsetWidth-scroll.clientWidth };
        };
        const before = positions();
        panel.open = false;
        view.click();
        const focused = panel.open && document.activeElement === find(".collab-summary");
        const after = positions();
        const aligned = [before, after].every(p => Math.abs(p.label - p.feed) < 1 && Math.abs(p.label - p.composer) < 1);
        const available = document.querySelectorAll('.collab-participant[data-stage="ready"]').length >= 2;
        window.ipc.postMessage(JSON.stringify({t:"next_round"}));
        await until(() => find(".collab-again"), "final answer");
        const answers = [...document.querySelectorAll("#feed .msg-ai")];
        const report = {
            t:"test_result",
            sharedPins,
            aligned, focused, available, before, after,
            turns:document.querySelectorAll("#feed .msg-user").length,
            runs:document.querySelectorAll("#feed .collab-run").length,
            participants:document.querySelectorAll(".collab-participant").length,
            answers:answers.length,
            twoRounds:find(".collab-summary")?.textContent.includes("Round 2 of 2"),
            question:find(".collab-exchanges")?.textContent.includes("Evidence F1."),
            response:find(".collab-exchanges")?.textContent.includes("Confirmed the edge case."),
            revision:find(".collab-exchanges")?.textContent.includes("Revised proposal."),
            final:answers.every(answer => answer.textContent.includes("Final verified response."))
        };
        find(".collab-again").click();
        report.reuse = find("#collab-execution")?.value === "continuous"
            && find("#collab-rounds")?.value === "2"
            && find("#collab-concurrency-mode")?.value === "auto"
            && find("#collab-minutes-mode")?.value === "unlimited";
        window.ipc.postMessage(JSON.stringify(report));
    } catch (e) {
        window.ipc.postMessage(JSON.stringify({t:"test_error",message:e.message}));
    }
});
"""

HOST = r'''
use std::{borrow::Cow, path::PathBuf, process::Command, os::windows::process::CommandExt};
use tao::{event::Event, event_loop::{ControlFlow, EventLoopBuilder}, window::WindowBuilder, dpi::LogicalSize};
use wry::{WebContext, WebViewBuilder, WebViewExtWindows, http::{Request,Response}};
use serde_json::{json,Value};

__ASSETS__
fn main() {
    let profile = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let test = PathBuf::from(std::env::args_os().nth(2).unwrap());
    let event_loop = EventLoopBuilder::<Value>::with_user_event().build();
    let window = WindowBuilder::new().with_title("LS Code Window offline check").with_visible(false)
        .with_inner_size(LogicalSize::new(1180.0,800.0)).build(&event_loop).unwrap();
    let mut context=WebContext::new(Some(profile));
    let proxy=event_loop.create_proxy();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_asynchronous_custom_protocol("lscode".into(), move |_id, req:Request<Vec<u8>>, res| res.respond(asset(req.uri().path())))
        .with_url("lscode://localhost/index.html")
        .with_initialization_script(r###"__DRIVER__"###)
        .with_ipc_handler(move |req:Request<String>| {
            if is_own_page(&req.uri().to_string()) {
                if let Ok(data) = serde_json::from_str::<Value>(req.body()) { let _=proxy.send_event(data); }
            }
        }).build(&window).unwrap();
    let mut sent=false;
    let mut remaining=None::<Vec<Value>>;
    event_loop.run(move |event,_,flow|{
        *flow=ControlFlow::Wait;
        let _keep=(&window,&context);
        let Event::UserEvent(msg)=event else{return;};
        let post=|payload:Value| {
            let text=windows_core::HSTRING::from(payload.to_string());
            unsafe {view.webview().PostWebMessageAsJson(&text)}.unwrap();
        };
        match msg["t"].as_str().unwrap_or("") {
            "ready" => {
                let models: Vec<_> = [("leader","Alpha"),("first","First"),("second","Second")].into_iter()
                  .map(|(id,name)|json!({"id":id,"name":name,"capabilities":{"tools":true},"context_length":64000,
                      "effort_levels":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]})).collect();
                post(json!({"t":"boot","ready":true,"signedIn":true,"email":"dev@example.test",
                    "version":"test","settings":{},"models":models,"cwd":"/project"}));
                post(json!({"t":"events","session":"s-test","list":[{"State":{"session":"s-test",
                    "model":"leader","effort":"high","cwd":"/project","mode":"plan",
                    "collaboration":true,"collaboration_rounds":true,"collaboration_team":true}}]}));
            },
            "cmd" => {
                assert!(!sent && msg["cmd"]["Collaborate"].is_object());
                sent=true;
                let result=Command::new(&test).args(["__CASE__","--exact","--nocapture"])
                  .env("LSCODE_TEST_WINDOW_TURN",msg["cmd"].to_string()).creation_flags(0x08000000).output().unwrap();
                let stdout=String::from_utf8_lossy(&result.stdout);
                assert!(result.status.success(),"{stdout} {}",String::from_utf8_lossy(&result.stderr));
                let events=stdout.lines().find_map(|line|line.split_once("WINDOW_EVENTS=")).unwrap().1;
                let mut list:Vec<Value>=serde_json::from_str(events).unwrap();
                let split=list.iter().position(|e|e["Collaboration"]["stage"]=="waiting").unwrap()+1;
                remaining=Some(list.split_off(split));
                post(json!({"t":"events","session":"s-test","list":list}));
            },
            "next_round" => post(json!({"t":"events","session":"s-test","list":remaining.take().unwrap()})),
            "test_result" => {
                println!("NATIVE_RESULT={msg}");
                assert!(sent && msg["participants"]==3 && msg["runs"]==1 && msg["turns"]==1 && msg["answers"]==2);
                for key in ["sharedPins","aligned","focused","available","twoRounds","question","response","revision","final","reuse"] {assert_eq!(msg[key],true,"{key}");}
                *flow=ControlFlow::Exit;
            },
            "test_error" => panic!("WebView2 reported {}",msg["message"]),
            _=>{}
        }
    });
}
'''


def main():
    if sys.platform != "win32":
        raise SystemExit("This check requires Windows and the WebView2 runtime.")
    build = subprocess.run(
        ["cargo", "test", "--offline", "--locked", "--no-run", "--bin", "lscode", "--message-format=json"],
        cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace",
    )
    if build.returncode:
        raise RuntimeError(build.stderr + build.stdout[-4000:])
    libs = {}
    dep_dirs = set()
    linked_paths = set()
    test = None
    for raw in build.stdout.splitlines():
        artifact = json.loads(raw)
        if artifact.get("reason") == "build-script-executed":
            for lp in artifact.get("linked_paths") or []:
                linked_paths.add(lp)
            continue
        if artifact.get("reason") != "compiler-artifact":
            continue
        for filename in artifact.get("filenames") or []:
            if filename.endswith((".rlib", ".dll", ".lib", ".so", ".dylib")):
                dep_dirs.add(str(Path(filename).parent))
        name = artifact["target"]["name"]
        if name in {"wry", "tao", "serde_json", "windows_core"}:
            for filename in artifact["filenames"]:
                if filename.endswith(".rlib"):
                    libs[name] = filename
        if name == "lscode" and artifact["executable"] and artifact["profile"]["test"]:
            test = Path(artifact["executable"])
    assert test and len(libs) == 4, (test, libs)
    app = (WINDOW / "mod.rs").read_text(encoding="utf-8")
    assets = "\n".join(re.findall(r'^const \w+: &str = include_str!\("ui/.*?;', app, re.M))
    assets = assets.replace('include_str!("ui/', 'include_str!("' + WINDOW.as_posix() + "/ui/")
    for function in ["asset", "is_own_page"]:
        start = app.index("fn " + function + "(")
        assets += "\n" + app[start:app.index("\n}", start)+2]
    host = HOST.replace("__ASSETS__", assets).replace("__DRIVER__", DRIVER).replace("__CASE__", CASE)
    with tempfile.TemporaryDirectory(prefix="lscode-webview-", ignore_cleanup_errors=True) as temp:
        folder = Path(temp)
        source = folder / "host.rs"
        source.write_text(host, encoding="utf-8")
        exe = folder / "host.exe"
        dep_dirs.add(str(test.parent))
        command = ["rustc", "--edition", "2024", "-C", "debug-assertions=no"]
        for d in sorted(dep_dirs):
            command += ["-L", f"dependency={d}"]
        for lp in sorted(linked_paths):
            command += ["-L", lp]
        command += [str(source), "-o", str(exe)]
        for name, lib in libs.items():
            command += ["--extern", f"{name}={lib}"]
        subprocess.run(command, check=True, cwd=folder)
        env = dict(os.environ, LSCODE_HOME=str(folder / "lscode"), WEBVIEW2_USER_DATA_FOLDER=str(folder / "profile"))
        env.pop("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", None)
        run = subprocess.run([str(exe), str(folder / "profile"), str(test)],
                             capture_output=True, encoding="utf-8", errors="replace", timeout=60, env=env, cwd=folder)
        if run.returncode:
            raise RuntimeError(run.stderr + run.stdout[-4000:])
        print(run.stdout.strip())
        assert "NATIVE_RESULT=" in run.stdout


if __name__ == "__main__":
    main()
