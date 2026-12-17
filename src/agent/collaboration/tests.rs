//! End-to-end tests through the real command queue, provider SSE parser, lead loop and worktrees.
//! No paid calls, accounts, existing repositories, API keys or third-party CLIs.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
mod endurance;
mod restart;
mod limits;
mod team_limits;
mod teamwork;

fn model(id: &str) -> ModelInfo {
    serde_json::from_value(json!({
        "id":id,"name":id,"context_length":if id=="short" {4096} else {64000},"capabilities":{"tools":true},
        "effort_levels":[{"id":"high","name":"High"},{"id":"low","name":"Low"}]
    }))
    .unwrap()
}
fn config(strategy: &str) -> Collaboration {
    serde_json::from_value(json!({
        "text":"Solve the example exactly",
        "lead":{"model":"leader","effort":"high"},
        "members":[{"model":"first","effort":"low","assignment":""},{"model":"second","effort":null,"assignment":""}],
        "strategy":strategy,"parallel_edits":false,"concurrency":3,"budget_usd":null,"minutes":2,
        "share_history":false,"share_workspace":false
    }))
    .unwrap()
}
fn cmd(c: Collaboration) -> Command {
    serde_json::from_value(json!({"Collaborate":c})).unwrap()
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Observations {
    requests: Mutex<Vec<(String, Value)>>,
    // A one-off provider response for the first helper in this fixture only.
    http_error: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
}
struct Harness {
    cwd: Temp,
    handle: EngineHandle,
    events: mpsc::UnboundedReceiver<Event>,
    seen: Arc<Observations>,
    progress: Vec<Value>,
    text: String,
    errors: Vec<String>,
    notices: Vec<String>,
}

fn reply(text: &str) -> Value {
    json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5},"lessstrict":{"charge_usd":0.01}})
}

fn write_call(path: &str, content: &str) -> Value {
    let args = json!({"path":path,"content":content});
    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"write_1","type":"function","function":{"name":"write_file","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})
}
fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    use crate::proc::Quiet;
    let res = std::process::Command::new("git")
        .quiet()
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(res.status.success(), "{:?} {}", args, String::from_utf8_lossy(&res.stderr));
    String::from_utf8_lossy(&res.stdout).into_owned()
}

async fn receive(socket: &mut tokio::net::TcpStream) -> Option<(String, Value)> {
    let mut request = Vec::new();
    loop {
        let mut buf = [0u8; 4096];
        let n = socket.read(&mut buf).await.ok()?;
        if n == 0 || request.len() > 1_000_000 {
            return None;
        }
        request.extend_from_slice(&buf[..n]);
        let Some(end) = request.windows(4).position(|b| b == b"\r\n\r\n") else {
            continue;
        };
        let header = String::from_utf8_lossy(&request[..end]).to_lowercase();
        let value = |key: &str| header.lines().find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_string()));
        let size = value("content-length:")?.parse::<usize>().ok()?;
        if request.len() < end + 4 + size {
            continue;
        }
        return Some((
            value("x-ls-session:")?,
            serde_json::from_slice(&request[end + 4..end + 4 + size]).ok()?,
        ));
    }
}
type ReplyFn = fn(&Value) -> (Value, u64);
async fn harness(answer: ReplyFn, mode: PermissionMode, git_repo: bool) -> Harness {
    harness_with_lead(answer, mode, git_repo, "leader").await
}

async fn harness_with_lead(answer: ReplyFn, mode: PermissionMode, git_repo: bool, lead: &str) -> Harness {
    let root = Temp(std::env::temp_dir().join(format!("ls-collab-test-{}", uuid::Uuid::new_v4().simple())));
    std::fs::create_dir(&root.0).unwrap();
    let cwd = root.0.join("project");
    std::fs::create_dir(&cwd).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.0.join("home")));
    if git_repo {
        git(&cwd, &["init", "-q"]);
        std::fs::write(cwd.join("a.txt"), "base\n").unwrap();
        git(&cwd, &["add", "a.txt"]);
        git(
            &cwd,
            &[
                "-c",
                "user.name=LS Code tests",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-qm",
                "base",
            ],
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Observations::default());
    let saved = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let data = saved.clone();
            tokio::spawn(async move {
                let Some((id, input)) = receive(&mut socket).await else { return };
                let n = data.active.fetch_add(1, Ordering::SeqCst) + 1;
                data.peak.fetch_max(n, Ordering::SeqCst);
                if input["model"] == "first" {
                    let status = data.http_error.swap(0, Ordering::SeqCst);
                    if status != 0 {
                        data.requests.lock().unwrap().push((id, input));
                        let body = json!({"error":{"message":"Synthetic provider interruption","code":"temporary"}}).to_string();
                        let response = format!(
                            "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nRetry-After: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        data.active.fetch_sub(1, Ordering::SeqCst);
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.shutdown().await;
                        return;
                    }
                }
                let (result, delay) = answer(&input);
                data.requests.lock().unwrap().push((id, input));
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let body = format!("data: {result}\n\ndata: [DONE]\n\n");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                data.active.fetch_sub(1, Ordering::SeqCst);
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    let mut remote = RemoteConfig::guest();
    remote.models.main = Some(lead.into());
    let (handle, events) = spawn(EngineConfig {
        api: Api::new_with_base(format!("http://{addr}"), Some("test".into())),
        cwd,
        settings: Settings {
            permission_mode: mode,
            proxy_mode: crate::settings::ProxyMode::Off,
            // Never contact default external servers in the loopback fixture.
            // Their startup notices and timeouts are unrelated to team runs.
            mcp_off: vec!["*".into()],
            auto_update_off: true,
            sounds_off: true,
            ..Settings::default()
        },
        remote,
        models: vec![model(lead), model("first"), model("second"), model("short")],
    })
    .unwrap();
    Harness {
        cwd: root,
        handle,
        events,
        seen,
        progress: vec![],
        errors: vec![],
        notices: vec![],
        text: String::new(),
    }
}

impl Harness {
    async fn until(&mut self, mut test: impl FnMut(&Event) -> bool) -> Event {
        tokio::time::timeout(Duration::from_secs(80), async {
            loop {
                let e = self.events.recv().await.expect("engine closed");
                match &e {
                    Event::Text(t) => self.text.push_str(t),
                    Event::Notice(t) => self.notices.push(t.clone()),
                    Event::Error(t) => self.errors.push(t.clone()),
                    Event::ToolProgress { id, text } if id.starts_with("collaboration/") => {
                        self.progress.push(serde_json::from_str(text).unwrap())
                    }
                    _ => {}
                }
                if test(&e) {
                    return e;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Timed out. Errors: {:?} Progress: {:?}", self.errors, self.progress))
    }
    async fn end(&mut self, expected: TurnEnd) {
        let e = self.until(|e| matches!(e, Event::TurnFinished(_))).await;
        assert!(
            matches!(e,Event::TurnFinished(end) if end==expected),
            "{e:?} errors {:?} notices {:?}",
            self.errors,
            self.notices
        );
    }
    async fn wait_working(&mut self) -> String {
        self.until(|e| matches!(e,Event::ToolProgress{text,..} if text.contains("\"stage\":\"working\"")&&text.contains("\"member\":1")))
            .await;
        self.progress.last().unwrap()["run"].as_str().unwrap().into()
    }
}

#[test]
fn validation_is_explicit_and_preserves_choices() {
    let models = vec![model("leader"), model("first"), model("second")];
    let mut c = config("auto");
    assert!(c.check(&models, "leader").is_ok());
    assert!(starts_work(&cmd(c.clone())));
    assert!(!starts_work(&Command::CollabControl {
        run: "old".into(),
        member: None
    }));
    assert_eq!(c.resolve(), Strategy::Auto);
    assert!(c.resolve().coordinated());
    assert!(!config("independent").resolve().coordinated());
    assert!(c.check(&models, "first").is_err());
    c.members[1].effort = Some("unavailable".into());
    assert!(c.check(&models, "leader").is_err());
    c.members.clear();
    assert!(c.check(&models, "leader").is_err());
    assert!(question("ASK #2: verify", 2, 3).is_none());
    assert!(question("ASK #4: who", 2, 3).is_none());
    assert_eq!(question("ASK #1: verify", 2, 3), Some((1, "verify".into())));
    assert_eq!(without_attachments("Hello\n\nAttached: \"local.pdf\""), "Hello");
}

#[test]
fn planner_rejects_unsafe_or_ambiguous_scopes() {
    let invalid = [
        "nonsense",
        r#"[{"member":1,"task":"a","files":["../x"]},{"member":2,"task":"b"}]"#,
        r#"[{"member":1,"task":"a","files":["x"]},{"member":2,"task":"b","files":["X"]}]"#,
        r#"[{"member":1,"task":"a","depends_on":[2]},{"member":2,"task":"b","depends_on":[1]}]"#,
        r#"[{"member":1,"task":"a"},{"member":1,"task":"b"}]"#,
    ];
    for s in invalid {
        assert!(allocations(s, 2).is_err(), "{s}");
    }
    let good = r#"[{"member":2,"task":"b","depends_on":[1]},{"member":1,"task":"a"}]"#;
    assert_eq!(allocations(good, 2).unwrap()[0].task, "a");
}

fn normal(req: &Value) -> (Value, u64) {
    let s = req.to_string();
    if s.contains("LS Code collaboration evidence") {
        (reply("Final verified response."), 5)
    } else if s.contains("Questions from collaborators") {
        (reply("Confirmed the edge case."), 5)
    } else if req["model"] == "first" {
        (reply("Evidence F1.\nASK #2: Check edge case"), 90)
    } else if req["model"] == "second" {
        (reply("Evidence F2."), 80)
    } else {
        (reply("Independent assessment."), 60)
    }
}

// The Windows browser suite can feed the actual composer payload through this test.
// Accept only this fixed offline scenario, including its exact prompt and model IDs.
#[cfg(windows)]
#[tokio::test]
async fn window_to_engine_round_trip() {
    window_round_trip(false, false).await;
}

#[cfg(windows)]
#[tokio::test]
async fn window_to_engine_multi_round_trip() {
    window_round_trip(true, false).await;
}

#[cfg(windows)]
#[tokio::test]
async fn window_to_engine_team_round_trip() {
    window_round_trip(true, true).await;
}

#[cfg(windows)]
async fn window_round_trip(multi: bool, teamwork: bool) {
    let mut team = config(if teamwork { "auto" } else { "independent" });
    team.minutes = Limit::Number(15);
    if multi {
        team.execution = Execution::Continuous;
        team.minutes = Limit::Unlimited;
        team.rounds = Limit::Number(2);
        team.concurrency = Limit::Auto;
    }
    let expected = serde_json::to_value(cmd(team)).unwrap();
    let input = std::env::var("LSCODE_TEST_WINDOW_TURN").unwrap_or_else(|_| expected.to_string());
    let submitted: Command = serde_json::from_str(&input).unwrap();
    assert_eq!(serde_json::to_value(&submitted).unwrap(), expected);
    assert!(crate::app::desktop_cmd_allowed(&submitted));
    let mut h = harness(if teamwork { teamwork::cooperate } else { normal }, PermissionMode::Plan, false).await;
    let link = crate::daemon::test_window_link(h.handle, h.events, h.cwd.0.join("project")).await;
    h.handle = link.handle;
    h.events = link.events;
    h.handle.send(submitted);
    let mut events = Vec::new();
    let end = h
        .until(|e| {
            if matches!(
                e,
                Event::UserMessage(_)
                    | Event::TurnStarted
                    | Event::ToolProgress { .. }
                    | Event::Notice(_)
                    | Event::Text(_)
                    | Event::TurnFinished(_)
            ) {
                crate::app::push_merged(&mut events, e.clone());
            }
            matches!(e, Event::TurnFinished(_))
        })
        .await;
    assert!(matches!(end, Event::TurnFinished(TurnEnd::Done)));
    let rounds = if multi { 2 } else { 1 };
    assert_eq!(h.text, "Final verified response.".repeat(rounds));
    let events: Vec<_> = events.iter().map(|e| crate::app::desktop_event(e, true, true, true)).collect();
    assert_eq!(h.progress.last().unwrap()["round"], rounds);
    assert_eq!(h.progress.iter().filter(|p| p["stage"] == "finished").count(), 1);
    let exchange = if teamwork { "exchange" } else { "question" };
    let question = events.iter().position(|e| e["Collaboration"]["stage"] == exchange).unwrap();
    assert!(events[..question].iter().any(|e| e["Collaboration"]["detail"] == "Evidence F2."));
    assert!(
        events[question + 1..]
            .iter()
            .any(|e| e["Collaboration"]["detail"] == "Confirmed the edge case.")
    );
    assert!(h.notices.iter().any(|n| n.contains("Lead leader (high)")
        && n.contains("#1 first (low)")
        && n.contains("#2 second (default)")
        && !n.contains("Evidence F1.")));
    assert_eq!(h.seen.requests.lock().unwrap().len(), if teamwork { 11 } else { 5 } * rounds);
    println!("WINDOW_EVENTS={}", serde_json::to_string(&events).unwrap());
}

#[tokio::test]
async fn parallel_jobs_exchange_evidence_and_leave_no_hidden_context() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.text.push_str("\n\nAttached: \"private.pdf\"");
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    assert!(h.seen.peak.load(Ordering::SeqCst) >= 2);
    let first = h.seen.requests.lock().unwrap().clone();
    assert_eq!(first.len(), 5);
    let ids = first.iter().map(|r| &r.0).collect::<HashSet<_>>();
    assert_eq!(ids.len(), 5);
    let lead = &first[4].1;
    assert_eq!(lead["model"], "leader");
    assert_eq!(lead["reasoning_effort"], "high");
    assert!(lead.to_string().contains("Confirmed the edge case."));
    for (_, req) in &first[..4] {
        assert!(req.get("tools").is_none());
        assert!(!req.to_string().contains("private.pdf"));
        if req["model"] == "first" {
            assert_eq!(req["reasoning_effort"], "low");
        }
        if req["model"] == "second" {
            assert!(req.get("reasoning_effort").is_none());
        }
    }
    assert!(h.progress.iter().any(|p| p["stage"] == "question" && p["member"] == 2));
    assert_eq!(h.progress.last().unwrap()["stage"], "finished");
    h.handle.send(Command::Submit("Ordinary question".into()));
    h.end(TurnEnd::Done).await;
    let requests = h.seen.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    let follow = &requests.last().unwrap().1;
    assert!(!follow.to_string().contains("Evidence F1."));
    assert!(follow.get("reasoning_effort").is_none());
}

fn slow(req: &Value) -> (Value, u64) {
    if req["model"] == "first" {
        (reply("Too late"), 15_000)
    } else {
        normal(req)
    }
}

#[tokio::test]
async fn maximum_team_queues_all_members_with_independent_sessions_and_respects_limits() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.members = vec![c.members[1].clone(); 32];
    c.concurrency = Limit::Number(8);
    for (i, member) in c.members.iter_mut().enumerate() {
        member.assignment = format!("Inspect the case numbered {}.", i + 1);
        member.effort = Some(if i % 2 == 0 { "low" } else { "high" }.into());
    }
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let peak = h.seen.peak.load(Ordering::SeqCst);
    assert!((2..=RemoteConfig::guest().limits.max_concurrent as usize).contains(&peak));
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.len(), 34);
    assert_eq!(calls.iter().map(|(session, _)| session).collect::<HashSet<_>>().len(), 34);
    for (i, level) in ["low", "high"].iter().enumerate() {
        assert_eq!(
            calls
                .iter()
                .filter(|(_, r)| r["model"] == "second" && r["reasoning_effort"] == *level)
                .count(),
            16,
            "{i}"
        );
    }
    let final_request = calls.last().unwrap().1.to_string();
    for slot in 1..=32 {
        assert!(final_request.contains(&format!("#{slot} (second)")));
        assert!(
            h.progress
                .iter()
                .any(|p| p["stage"] == "done" && p["member"] == slot && p["tokens"] == 15)
        );
    }
}

#[tokio::test]
async fn short_context_keeps_task_and_role_and_clips_long_multilingual_brief() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.members.truncate(1);
    c.members[0].model = "short".into();
    c.members[0].assignment = "Verify the acceptance test.".into();
    c.text = format!("Inspect the parsing bug.\n{}", "日本語 and Urdu اردو ".repeat(600));
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let calls = h.seen.requests.lock().unwrap();
    let req = calls.iter().find(|(_, req)| req["model"] == "short").unwrap();
    let content = &req.1["messages"].as_array().unwrap().last().unwrap()["content"];
    let message = content.as_str().or_else(|| content[0]["text"].as_str()).unwrap();
    assert!(message.contains("Inspect the parsing bug."));
    assert!(message.contains("Your role is #1. Verify the acceptance test."));
    assert!(message.chars().count() < 4200);
}

#[tokio::test]
async fn late_controls_do_not_cross_turns() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    h.handle.send(cmd(config("independent")));
    let old = h.wait_working().await;
    h.end(TurnEnd::Done).await;
    h.progress.clear();
    h.handle.send(cmd(config("independent")));
    let new = h.wait_working().await;
    assert_ne!(old, new);
    h.handle.send(Command::CollabControl {
        run: old.clone(),
        member: Some(1),
    });
    h.handle.send(Command::CollabControl { run: old, member: None });
    h.end(TurnEnd::Done).await;
    assert!(h.progress.iter().all(|p| p["run"] == new && p["stage"] != "stopped"));
    assert!(h.progress.iter().any(|p| p["member"] == 1 && p["stage"] == "done"));
    assert!(h.progress.iter().any(|p| p["member"] == 2 && p["stage"] == "done"));
}

#[tokio::test]
async fn finish_now_skips_remaining_helpers_and_preserves_lead() {
    let mut h = harness(slow, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.concurrency = Limit::Number(1);
    h.handle.send(cmd(c));
    let id = h.wait_working().await;
    h.handle.send(Command::CollabControl { run: id, member: None });
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    assert!(h.progress.iter().any(|p| p["stage"] == "stopped" && p["member"] == 2));
    assert!(!h.seen.requests.lock().unwrap().iter().any(|(_, q)| q["model"] == "second"));
}

#[tokio::test]
async fn stop_one_does_not_cancel_other_helpers_or_lead() {
    let mut h = harness(slow, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.concurrency = Limit::Number(1);
    h.handle.send(cmd(c));
    let id = h.wait_working().await;
    h.handle.send(Command::CollabControl {
        run: "old".into(),
        member: None,
    });
    h.handle.send(Command::CollabControl { run: id, member: Some(1) });
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    assert!(h.progress.iter().any(|p| p["stage"] == "done" && p["member"] == 2));
    assert!(h.progress.iter().any(|p| p["stage"] == "stopped" && p["member"] == 1));
}

#[tokio::test]
async fn stop_all_prevents_final_request() {
    let mut h = harness(slow, PermissionMode::Plan, false).await;
    h.handle.send(cmd(config("independent")));
    let _ = h.wait_working().await;
    h.handle.cancel();
    h.end(TurnEnd::Cancelled).await;
    assert!(h.text.is_empty());
    assert!(
        h.seen
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|(_, q)| !q.to_string().contains("LS Code collaboration evidence"))
    );
}

#[tokio::test]
async fn unsupported_member_rejected_before_billing() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.members[0].model = "gone".into();
    h.handle.send(cmd(c));
    h.end(TurnEnd::Failed).await;
    assert!(h.errors.iter().any(|s| s.contains("gone")));
    assert!(h.seen.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn lead_uses_remaining_budget_and_halts_on_limit() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = config("independent");
    c.budget_usd = Some(0.015);
    c.concurrency = Limit::Number(1);
    h.handle.send(cmd(c));
    h.end(TurnEnd::BudgetReached).await;
    assert!(h.text.is_empty());
    assert_eq!(
        h.seen.requests.lock().unwrap().len(),
        2,
        "do not start the third queued job when spend exhausted the cap"
    );
}

fn review(req: &Value) -> (Value, u64) {
    let s = req.to_string();
    if s.contains("Lead draft (unverified)") {
        if req["model"] == "first" {
            (reply("Fix an omitted criterion. Evidence R1."), 1)
        } else {
            (reply("PASS"), 1)
        }
    } else if s.contains("LS Code collaboration evidence") {
        if s.contains("Evidence R1.") {
            (reply("Checked, corrected."), 1)
        } else {
            (reply("Provisional answer only."), 1)
        }
    } else {
        (reply("Independent report."), 1)
    }
}
#[tokio::test]
async fn review_is_bounded_draft_hidden_and_usage_counted_once() {
    let mut h = harness(review, PermissionMode::Plan, false).await;
    let mut c = config("review");
    c.share_workspace = true;
    c.share_history = true;
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Checked, corrected.");
    assert_eq!(h.seen.requests.lock().unwrap().len(), 7);
    assert_eq!(h.progress.last().unwrap()["tokens"], 45);
    assert!(h.progress.last().unwrap()["detail"].as_str().unwrap().contains("105 tokens"));
}

fn coding(req: &Value) -> (Value, u64) {
    let s = req.to_string();
    if s.contains("Coordinate the following task") {
        return (
            reply(r#"[{"member":1,"task":"edit a","files":["a.txt"]},{"member":2,"task":"create b","files":["b.txt"]}]"#),
            1,
        );
    }
    if s.contains("Lead draft (unverified)") {
        return (reply("PASS"), 1);
    }
    if s.contains("LS Code collaboration evidence") {
        return (reply("Integrated."), 1);
    }
    if s.contains("write_1") {
        return (reply("Patch prepared."), 1);
    }
    match req["model"].as_str().unwrap() {
        "first" => (write_call("a.txt", "changed\n"), 5),
        "second" => (write_call("b.txt", "added\n"), 5),
        _ => (reply("Initial work."), 1),
    }
}

#[tokio::test]
async fn isolated_assigned_patches_integrate_and_rewind_together() {
    let mut h = harness(coding, PermissionMode::AutoEdit, true).await;
    let mut c = config("divide");
    c.parallel_edits = true;
    c.share_workspace = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let project = h.cwd.0.join("project");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap().trim(),
        "changed",
        "{:?}",
        h.progress
    );
    assert_eq!(std::fs::read_to_string(project.join("b.txt")).unwrap().trim(), "added");
    assert_eq!(
        git(&project, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count(),
        1
    );
    h.handle.send(Command::Undo(Some(1)));
    h.until(|e| matches!(e,Event::Checkpoints(c) if c.is_empty())).await;
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap().trim(), "base");
    assert!(!project.join("b.txt").exists());
}

#[tokio::test]
async fn declining_both_patches_keeps_the_workspace_and_index_intact() {
    let mut h = harness(coding, PermissionMode::Ask, true).await;
    let mut c = config("divide");
    c.parallel_edits = true;
    c.share_workspace = true;
    h.handle.send(cmd(c));
    for _ in 0..2 {
        let e = h
            .until(|e| matches!(e, Event::PermissionNeeded { .. } | Event::TurnFinished(_)))
            .await;
        let Event::PermissionNeeded { id, .. } = e else {
            panic!("No permission request {e:?}");
        };
        h.handle.send(Command::Permission {
            id,
            decision: Decision::Deny,
        });
    }
    h.end(TurnEnd::Done).await;
    let project = h.cwd.0.join("project");
    assert!(git(&project, &["status", "--porcelain"]).is_empty());
    assert!(
        h.progress
            .iter()
            .any(|p| p["detail"].as_str().is_some_and(|s| s.contains("declined")))
    );
}

#[tokio::test]
async fn plan_mode_rejects_unsolicited_helper_writes() {
    let mut h = harness(coding, PermissionMode::Plan, true).await;
    let mut c = config("divide");
    c.parallel_edits = true;
    c.share_workspace = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert!(git(&h.cwd.0.join("project"), &["status", "--porcelain"]).is_empty());
    let requests = h.seen.requests.lock().unwrap();
    for (_, r) in requests.iter().filter(|(_, r)| r["model"] != "leader") {
        assert!(!r["tools"].to_string().contains("write_file"));
    }
}

fn delegated(req: &Value) -> (Value, u64) {
    let text = req.to_string();
    if text.contains("LS Code collaboration evidence") && !text.contains("team-call-id") {
        return (
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"team-call-id","type":"function","function":{"name":"task","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}),
            1,
        );
    }
    if text.contains("team-call-id") {
        return (reply("Solo integration."), 1);
    }
    (reply("Evidence."), 1)
}

#[tokio::test]
async fn lead_cannot_create_extra_workers_even_if_a_provider_requests_a_hidden_tool() {
    let mut h = harness(delegated, PermissionMode::AutoEdit, false).await;
    h.handle.send(cmd(config("independent")));
    h.end(TurnEnd::Done).await;
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.len(), 5);
    assert!(
        calls.last().unwrap().1["messages"]
            .to_string()
            .contains("without launching any more agents")
    );
}

#[tokio::test]
async fn previous_turn_and_selected_files_share_only_as_requested() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let project = h.cwd.0.join("project");
    std::fs::write(project.join("source.txt"), "KEEP_PRIVATE\nSHARE_SELECTED_LINE\n").unwrap();
    std::fs::write(project.join(".private"), "HIDDEN_FILE_MATERIAL\n").unwrap();
    h.handle.send(Command::Submit("PAST_TURN_930".into()));
    h.end(TurnEnd::Done).await;
    for (history, project_context) in [(false, true), (true, false)] {
        let mut c = config("independent");
        c.text = "Review @source.txt:2-2 and @.private".into();
        c.share_history = history;
        c.share_workspace = project_context;
        let offset = h.seen.requests.lock().unwrap().len();
        h.handle.send(cmd(c));
        h.end(TurnEnd::Done).await;
        let calls = h.seen.requests.lock().unwrap();
        let req = &calls[offset..].iter().find(|(_, v)| v["model"] == "first").unwrap().1;
        let messages = req["messages"].to_string();
        assert_eq!(messages.contains("PAST_TURN_930"), history);
        assert_eq!(messages.contains("SHARE_SELECTED_LINE"), project_context);
        assert!(!messages.contains("KEEP_PRIVATE"));
        assert!(!messages.contains("HIDDEN_FILE_MATERIAL"));
    }
}

fn dependency(req: &Value) -> (Value, u64) {
    if req.to_string().contains("Coordinate the following task") {
        return (
            reply(r#"[{"member":1,"task":"identify interfaces","files":[]},{"member":2,"task":"verify integration","depends_on":[1]}]"#),
            1,
        );
    }
    if req["model"] == "first" {
        return (reply("Dependency result D38."), 20);
    }
    if req["model"] == "second" {
        return (reply("Checked interfaces."), 1);
    }
    normal(req)
}

#[tokio::test]
async fn dependency_result_is_provided_before_the_next_stage() {
    let mut h = harness(dependency, PermissionMode::Plan, false).await;
    h.handle.send(cmd(config("divide")));
    h.end(TurnEnd::Done).await;
    let calls = h.seen.requests.lock().unwrap();
    let dependent = &calls.iter().find(|(_, r)| r["model"] == "second").unwrap().1;
    assert!(dependent["messages"].to_string().contains("Dependency result D38."));
}

#[tokio::test]
async fn helper_failure_is_reported_and_remaining_work_is_usable() {
    let mut h = harness(
        |r| {
            if r["model"] == "first" {
                (write_call("x.txt", "blocked"), 1)
            } else {
                normal(r)
            }
        },
        PermissionMode::Plan,
        false,
    )
    .await;
    h.handle.send(cmd(config("independent")));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    assert!(h.progress.iter().any(|p| p["member"] == 1 && p["stage"] == "failed"));
    assert!(!h.cwd.0.join("project/x.txt").exists());
    let calls = h.seen.requests.lock().unwrap();
    let combined = calls.last().unwrap().1["messages"].to_string();
    assert!(combined.contains("Incomplete:") && combined.contains("Evidence F2."));
}

#[test]
fn prompt_filters_replace_the_request_without_leaking_private_additions() {
    use crate::plugins::BeforePromptDecision as D;
    let mut shared = Some("SECRET_INITIAL".to_owned());
    let lead = filtered_prompt(
        "SECRET_INITIAL".into(),
        D::Replace {
            prompt: "Sanitized request".into(),
            appended: "Lead private only".into(),
        },
        &mut shared,
    )
    .unwrap();
    assert_eq!(lead, "Sanitized request\n\nLead private only");
    assert_eq!(shared.as_deref(), Some("Sanitized request"));
    assert!(filtered_prompt(lead.clone(), D::Block("blocked".into()), &mut shared).is_err());
    assert!(
        filtered_prompt(
            lead,
            D::Replace {
                prompt: String::new(),
                appended: "note".into()
            },
            &mut shared
        )
        .is_err()
    );
    let mut original = Some("original".into());
    let full = filtered_prompt("original".into(), D::Append("private".into()), &mut original).unwrap();
    assert_eq!(full, "original\n\nprivate");
    assert_eq!(original.as_deref(), Some("original"));
}

#[test]
fn native_briefs_never_spill_to_a_file_and_preserve_unicode_task_and_assignment() {
    let prompt = format!("Start of task\n{}\nYour assignment is seven.", "پاکستان🚀日本".repeat(2700));
    let shorter = cli_prompt("sub:kimi/test", prompt.clone());
    assert!(shorter.len() <= 14_000 && shorter.starts_with("Start of task") && shorter.ends_with("assignment is seven."));
    assert!(shorter.contains("shortened"));
    assert_eq!(cli_prompt("sub:codex/test", prompt.clone()), prompt);
}

#[tokio::test]
async fn share_draft_is_distinct_from_history_and_workspace() {
    for (project, history, draft) in [(false, false, true), (true, true, false), (false, true, false)] {
        let mut h = harness(review, PermissionMode::Plan, false).await;
        h.handle.send(Command::Submit("HISTORY_MARKER_541".into()));
        h.end(TurnEnd::Done).await;
        let mut c = config("review");
        c.share_workspace = project;
        c.share_history = history;
        c.share_draft = draft;
        h.handle.send(cmd(c));
        h.end(TurnEnd::Done).await;
        let calls = h.seen.requests.lock().unwrap();
        let reviewer: Vec<_> = calls
            .iter()
            .filter(|(_, q)| q["model"] == "first" && q.to_string().contains("Lead draft (unverified)"))
            .collect();
        assert_eq!(reviewer.len(), usize::from(project || draft));
        if let Some((_, req)) = reviewer.first() {
            assert_eq!(req.to_string().contains("Provisional answer only."), draft);
            assert_eq!(req.to_string().contains("HISTORY_MARKER_541"), history);
            assert_eq!(req.get("tools").is_some(), project);
        }
    }
}

#[tokio::test]
async fn failed_helper_is_not_automatically_retried_as_reviewer() {
    let mut h = harness(
        |r| {
            if r["model"] == "first" {
                (write_call("blocked.txt", "no"), 1)
            } else {
                review(r)
            }
        },
        PermissionMode::Plan,
        false,
    )
    .await;
    let mut c = config("review");
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.iter().filter(|(_, req)| req["model"] == "first").count(), 1);
    assert_eq!(calls.iter().filter(|(_, req)| req["model"] == "second").count(), 2);
}

#[tokio::test]
async fn draft_review_waits_for_a_finished_answer_and_works_without_project_access() {
    let mut h = harness(
        |r| {
            let payload = r.to_string();
            if payload.contains("Lead draft (unverified)") {
                return (reply("PASS"), 1);
            }
            if payload.contains("LS Code collaboration evidence") {
                if payload.contains("your reply ended without a tool call") {
                    return (reply("The completed answer."), 1);
                }
                return (reply("I'll check the files."), 1);
            }
            (reply("Independent check."), 1)
        },
        PermissionMode::Ask,
        false,
    )
    .await;
    let mut c = config("independent");
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "The completed answer.");
    let calls = h.seen.requests.lock().unwrap();
    let reviews: Vec<_> = calls
        .iter()
        .filter(|(_, q)| q.to_string().contains("Lead draft (unverified)"))
        .collect();
    assert_eq!(reviews.len(), 1);
    let request = reviews[0].1.to_string();
    assert!(request.contains("The completed answer."));
    assert!(!request.contains("I'll check the files."));
}

#[test]
fn oversized_tool_output_is_trimmed_before_sending_the_next_request() {
    let mut messages = vec![
        Msg::User {
            content: "Exact task and role".into(),
        },
        Msg::Tool {
            tool_call_id: "read-1".into(),
            name: "read_file".into(),
            content: format!("top {} bottom", "測試".repeat(30000)),
        },
    ];
    let max = fit_context(4096, Some(4096), "System", &[], &mut messages).unwrap().unwrap();
    assert!((128..4096).contains(&max));
    assert!(compact::tokens_of_all(&messages) + u64::from(max) < 4096);
    let Msg::Tool { content, tool_call_id, .. } = &messages[1] else {
        panic!()
    };
    assert_eq!(tool_call_id, "read-1");
    assert!(content.starts_with("top") && content.ends_with("bottom"));
    assert!(matches!(&messages[0],Msg::User{content} if content=="Exact task and role"));
    assert!(fit_context(100, None, "Oversized", &[], &mut messages).is_err());
    assert_eq!(fit_context(0, Some(5000), "", &[], &mut messages), Ok(Some(5000)));
}

// The command queue, cancellation path, read-only checks, recorded usage and
// permission boundary are real. Responses come from the loopback SSE fixture.
fn repeating(execution: Execution, rounds: Limit) -> Collaboration {
    let mut c = config("independent");
    c.execution = execution;
    c.rounds = rounds;
    c.minutes = Limit::Unlimited;
    c.concurrency = Limit::Auto;
    c
}

#[test]
fn run_options_are_strict_and_backwards_compatible() {
    let legacy = config("auto");
    let mut wire = serde_json::to_value(&legacy).unwrap();
    assert!(wire.get("execution").is_none() && wire.get("rounds").is_none());
    assert_eq!(legacy.round_limit(), Some(1));
    assert!(!legacy.needs_rounds_service());
    let models = vec![model("leader"), model("first"), model("second")];
    wire["execution"] = json!("until_complete");
    wire["concurrency"] = json!("auto");
    wire["minutes"] = json!("unlimited");
    let parse = |w: &Value| {
        serde_json::from_value::<Collaboration>(w.clone())
            .ok()
            .filter(|c| c.check(&models, "leader").is_ok())
    };
    let c = parse(&wire).unwrap();
    assert!(c.needs_rounds_service());
    assert_eq!(c.round_limit(), Some(8));
    assert_eq!(c.slots(20), 3);
    assert_eq!(c.slots(2), 2);
    assert_eq!(c.slots(0), 1);
    wire["execution"] = json!("continuous");
    assert_eq!(parse(&wire).unwrap().round_limit(), None);
    for minutes in [15, 30, 60, 120, 360, 720, 1440, 7777, 5256000] {
        wire["minutes"] = json!(minutes);
        assert!(parse(&wire).is_some());
    }
    for (field, values) in [
        ("minutes", json!([null, 0, -1, 0.5, 5256001, "auto", "1440"])),
        ("concurrency", json!([null, 0, -1, 33, "unlimited", "3"])),
        ("rounds", json!([null, 0, -1, 2.5, 1000001, "forever"])),
        ("execution", json!(["", null, "other"])),
        ("budget_usd", json!([-1, 0, "unlimited", "9"])),
    ] {
        for value in values.as_array().unwrap() {
            let mut invalid = wire.clone();
            invalid[field] = value.clone();
            assert!(parse(&invalid).is_none(), "{field} {value:?}");
        }
    }
    wire["concurrency"] = json!(32);
    wire["rounds"] = json!(1000000);
    assert_eq!(parse(&wire).unwrap().round_limit(), Some(1000000));
    wire["execution"] = json!("single");
    assert!(parse(&wire).is_none());
}

fn assessed(req: &Value) -> (Value, u64) {
    let s = req.to_string();
    if s.contains("Check whether the original task is complete") {
        assert_eq!(req["model"], "leader");
        assert!(req.get("tools").is_none());
        if s.contains("Second private answer") {
            (reply(r#"{"status":"complete","reason":"Verified both requirements"}"#), 2)
        } else {
            (reply(r#"{"status":"continue","reason":"Check the missing private case"}"#), 2)
        }
    } else if s.contains("LS Code collaboration evidence") {
        if s.contains("Team round 2") {
            (reply("Second private answer"), 2)
        } else {
            (reply("First private answer"), 2)
        }
    } else {
        normal(req)
    }
}

#[tokio::test]
async fn completion_check_uses_lead_without_sharing_draft_and_stops_early() {
    let mut h = harness(assessed, PermissionMode::Plan, false).await;
    h.handle.send(cmd(repeating(Execution::UntilComplete, Limit::Auto)));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "First private answerSecond private answer");
    let last = h.progress.last().unwrap();
    assert_eq!(last["round"], 2);
    assert_eq!(last["round_limit"], 8);
    assert_eq!(last["seconds_left"], Value::Null);
    assert!(last["detail"].as_str().unwrap().contains("Completion check passed"));
    assert!((last["spent_usd"].as_f64().unwrap() - 0.12).abs() < 1e-7);
    assert!(h.progress.iter().all(|e| e["run"] == last["run"]));
    let requests = h.seen.requests.lock().unwrap();
    assert_eq!(requests.len(), 12);
    let helpers = requests
        .iter()
        .filter(|(_, q)| q["model"] != "leader")
        .map(|(_, q)| q.to_string())
        .collect::<Vec<_>>();
    assert!(
        helpers
            .iter()
            .all(|s| !s.contains("private answer") && !s.contains("missing private case"))
    );
    assert!(
        helpers
            .iter()
            .any(|s| s.contains("Team round 2") && s.contains("Confirmed the edge case."))
    );
    assert!(
        requests
            .iter()
            .any(|(_, q)| q["model"] == "leader" && q.to_string().contains("missing private case"))
    );
}

#[tokio::test]
async fn incomplete_malformed_or_blocked_result_never_means_success() {
    fn blocked(req: &Value) -> (Value, u64) {
        if req.to_string().contains("Check whether the original task is complete") {
            (reply(r#"{"status":"blocked","reason":"User decision needed"}"#), 2)
        } else {
            normal(req)
        }
    }
    for (handler, stop) in [(normal as ReplyFn, "could not be verified"), (blocked, "Blocked")] {
        let mut h = harness(handler, PermissionMode::Plan, false).await;
        h.handle.send(cmd(repeating(Execution::UntilComplete, Limit::Unlimited)));
        h.end(TurnEnd::Done).await;
        assert!(h.progress.last().unwrap()["detail"].as_str().unwrap().contains(stop));
        assert_eq!(h.progress.last().unwrap()["round"], 1);
    }
}

#[tokio::test]
async fn until_complete_stops_on_repeated_evidence_or_custom_cap() {
    fn stalled(req: &Value) -> (Value, u64) {
        if req.to_string().contains("Check whether the original task is complete") {
            (reply(r#"{"status":"continue","reason":"Unfinished check"}"#), 2)
        } else {
            normal(req)
        }
    }
    for (cap, count, stop) in [(Limit::Number(2), 2, "Round limit"), (Limit::Unlimited, 3, "unchanged results")] {
        let mut h = harness(stalled, PermissionMode::Plan, false).await;
        h.handle.send(cmd(repeating(Execution::UntilComplete, cap)));
        h.end(TurnEnd::Done).await;
        let last = h.progress.last().unwrap();
        assert!(last["detail"].as_str().unwrap().contains(stop));
        assert_eq!(last["round"], count);
    }
}

#[tokio::test]
async fn team_budget_is_cumulative_and_lower_session_budget_survives_unlimited() {
    for (requested, session) in [(None, Some(0.055)), (Some(0.055), Some(1.0)), (Some(1.0), Some(0.055))] {
        let mut h = harness(normal, PermissionMode::Plan, false).await;
        let mut c = repeating(Execution::Continuous, Limit::Unlimited);
        c.concurrency = Limit::Number(1);
        c.budget_usd = requested;
        h.handle.send(Command::SetBudget(session));
        h.handle.send(cmd(c));
        h.end(TurnEnd::BudgetReached).await;
        let last = h.progress.last().unwrap();
        assert_eq!(last["round"], 2);
        assert_eq!(last["budget_usd"], 0.055);
        assert!((last["spent_usd"].as_f64().unwrap() - 0.06).abs() < 1e-7);
        assert_eq!(h.seen.requests.lock().unwrap().len(), 6);
        assert_eq!(h.text, "Final verified response.");
    }
}

async fn wait_between_rounds(h: &mut Harness) -> String {
    h.until(|e| matches!(e,Event::ToolProgress {id,..} if id.ends_with("/waiting")))
        .await;
    h.progress.last().unwrap()["run"].as_str().unwrap().into()
}

#[tokio::test]
async fn waiting_can_be_cancelled_or_finished_without_an_extra_request() {
    for stop_all in [false, true] {
        let mut h = harness(normal, PermissionMode::Plan, false).await;
        h.handle.send(cmd(repeating(Execution::Continuous, Limit::Unlimited)));
        let run = wait_between_rounds(&mut h).await;
        if stop_all {
            h.handle.cancel();
            h.end(TurnEnd::Cancelled).await;
        } else {
            h.handle.send(Command::CollabControl { run, member: None });
            h.end(TurnEnd::Done).await;
        }
        assert_eq!(h.seen.requests.lock().unwrap().len(), 5);
        assert_eq!(h.progress.last().unwrap()["round"], 1);
    }
}

#[tokio::test]
async fn stopped_helper_stays_stopped_and_late_controls_do_not_restart_rounds() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    h.handle.send(cmd(repeating(Execution::Continuous, Limit::Number(3))));
    let run = wait_between_rounds(&mut h).await;
    h.handle.send(Command::CollabControl { run, member: Some(1) });
    h.end(TurnEnd::Done).await;
    let requests = h.seen.requests.lock().unwrap();
    assert_eq!(requests.iter().filter(|(_, r)| r["model"] == "first").count(), 1);
    assert_eq!(h.progress.last().unwrap()["round"], 3);
    assert_eq!(h.text, "Final verified response.".repeat(3));
}

#[tokio::test]
async fn review_consumption_does_not_cancel_future_rounds() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut c = repeating(Execution::Continuous, Limit::Number(2));
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    for number in [1, 2] {
        assert!(
            h.progress
                .iter()
                .any(|p| p["member"] == 1 && p["stage"] == "reviewing" && p["round"] == number)
        );
    }
    assert_eq!(h.progress.last().unwrap()["round"], 2);
}

#[tokio::test]
async fn another_repeat_loop_cannot_compete_with_an_unlimited_team() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    h.handle.send(Command::RepeatSet {
        prompt: "Repeat this".into(),
        max_runs: None,
        start_now: false,
    });
    h.until(|e| matches!(e, Event::Repeat(Some(_)))).await;
    h.handle.send(cmd(repeating(Execution::Continuous, Limit::Unlimited)));
    h.end(TurnEnd::Failed).await;
    assert!(h.errors.iter().any(|e| e.contains("Repeat prompt")));
    assert!(h.seen.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn real_time_deadline_does_not_reset_between_continuous_rounds() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut team = repeating(Execution::Continuous, Limit::Unlimited);
    team.minutes = Limit::Number(1);
    let started = tokio::time::Instant::now();
    h.handle.send(cmd(team));
    h.end(TurnEnd::Done).await;
    let last = h.progress.last().unwrap();
    assert!(started.elapsed() >= Duration::from_secs(60));
    assert!(last["detail"].as_str().unwrap().contains("Collaboration time reached"));
    assert_eq!(last["seconds_left"], 0);
    assert_eq!(last["round"], 3);
    assert_eq!(h.seen.requests.lock().unwrap().len(), 15);
}

#[tokio::test]
async fn queued_work_is_not_starved_by_continuous_mode() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    h.handle.send(cmd(repeating(Execution::Continuous, Limit::Auto)));
    wait_between_rounds(&mut h).await;
    h.handle.send(Command::Submit("Next private request".into()));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.progress.last().unwrap()["round"], 1);
    h.end(TurnEnd::Done).await;
    let seen = h.seen.requests.lock().unwrap();
    assert_eq!(seen.len(), 6);
    assert!(seen[5].1.to_string().contains("Next private request"));
    assert!(!seen[5].1.to_string().contains("Evidence F1."));
}

#[tokio::test]
async fn queued_collaboration_starts_a_fresh_team_after_the_current_round() {
    fn respond(req: &Value) -> (Value, u64) {
        let prompt = req.to_string();
        if !prompt.contains("Queued team follow-up") {
            return normal(req);
        }
        if prompt.contains("Check whether the original task is complete") {
            (reply(r#"{"status":"complete","reason":"Follow-up verified"}"#), 2)
        } else if prompt.contains("LS Code collaboration evidence") {
            (reply("Follow-up answer."), 2)
        } else {
            (reply(&format!("Fresh report from {}", req["model"].as_str().unwrap())), 2)
        }
    }

    let mut h = harness(respond, PermissionMode::Plan, false).await;
    let mut team = repeating(Execution::UntilComplete, Limit::Auto);
    h.handle.send(cmd(team.clone()));
    let first = h.wait_working().await;
    team.text = "Queued team follow-up".into();
    h.handle.send(cmd(team));
    h.end(TurnEnd::Done).await;
    let last = h.progress.last().unwrap();
    assert_eq!(last["run"], first);
    assert_eq!(last["round"], 1);
    assert!(last["detail"].as_str().unwrap().contains("new message"));
    h.end(TurnEnd::Done).await;
    // Flush the queue with a settings acknowledgement. A third turn must not
    // have started or finished before that acknowledgement.
    h.handle.send(Command::SetBudget(Some(42.0)));
    let event = h.until(|e| matches!(e, Event::TurnStarted | Event::TurnFinished(_))
        || matches!(e, Event::State(s) if s.budget_usd == Some(42.0))).await;
    let Event::State(state) = event else { panic!("Unexpected extra turn: {event:?}") };
    assert!(h.errors.is_empty(), "{:?}", h.errors);
    assert_eq!(h.text, "Final verified response.Follow-up answer.");
    let finishes: Vec<_> = h.progress.iter().filter(|e| e["stage"] == "finished").collect();
    assert_eq!(finishes.len(), 2);
    assert_ne!(finishes[1]["run"], first);
    assert!(finishes[1]["detail"].as_str().unwrap().contains("Completion check passed"));

    let calls = h.seen.requests.lock().unwrap();
    let follow: Vec<_> = calls.iter().map(|(_, req)| req).filter(|q| q.to_string().contains("Queued team follow-up")).collect();
    assert!(follow.iter().all(|q| !q.to_string().contains("Evidence F1.")));
    for model in ["first", "second"] {
        let helpers: Vec<_> = follow.iter().filter(|q| q["model"] == model).collect();
        assert_eq!(helpers.len(), 1);
        let prompt = helpers[0].to_string();
        assert!(!prompt.contains("Solve the example exactly") && !prompt.contains("Final verified response."));
    }
    assert!(follow.iter().any(|q| q["model"] == "leader"
        && q.to_string().contains("Fresh report from first") && q.to_string().contains("Fresh report from second")));
    let saved = crate::history::load(&state.session).unwrap();
    assert!(saved.collab_checkpoint.is_none());
    let context = serde_json::to_string(&saved.messages).unwrap();
    assert!(!context.contains("Evidence F1.") && !context.contains("Fresh report from"));
}

#[tokio::test]
async fn completed_codex_lead_releases_queued_follow_up_while_cli_stays_open() {
    use crate::subscriptions::QUEUE_TEST_MODEL;
    let mut h = harness_with_lead(normal, PermissionMode::Plan, false, QUEUE_TEST_MODEL).await;
    let Event::State(state) = h.until(|e| matches!(e, Event::State(_))).await else {
        unreachable!()
    };
    let mut team = repeating(Execution::UntilComplete, Limit::Number(8));
    team.lead.model = QUEUE_TEST_MODEL.into();
    h.handle.send(cmd(team));
    tokio::time::timeout(Duration::from_secs(20), async {
        // Queue the next request after the answer appears but before the CLI exits.
        let first = h.until(|e| matches!(e, Event::Text(_) | Event::TurnFinished(_))).await;
        assert!(matches!(first, Event::Text(ref t) if t == "Verified."), "{first:?} {:?}", h.errors);
        h.handle.send(Command::Submit("Is it better now?".into()));
        h.end(TurnEnd::Done).await;
        let last = h.progress.last().unwrap();
        assert_eq!(last["stage"], "finished");
        assert_eq!(last["round"], 1);
        assert!(last["detail"].as_str().unwrap().contains("new message"));
        h.end(TurnEnd::Done).await;
    })
    .await
    .expect("the completed CLI blocked a queued message");

    assert!(h.errors.is_empty(), "{:?}", h.errors);
    assert_eq!(h.text, "Verified.Follow-up answered.");
    let saved = crate::history::load(&state.session).unwrap();
    assert!(saved.collab_checkpoint.is_none());
    assert_eq!(saved.external_sessions.get("codex").map(String::as_str), Some("ordinary-thread"));
    let answers: Vec<_> = saved.messages.iter().filter_map(|m| match m {
        Msg::Assistant { content, .. } => Some(content.as_str()),
        _ => None,
    }).collect();
    assert_eq!(answers, ["Verified.", "Follow-up answered."]);
    assert!(!serde_json::to_string(&saved.messages).unwrap().contains("Evidence F1."));
}
