//! Exercise teamwork at the real command, scheduling, and streaming boundaries.
//! Each synthetic response costs one cent. Only the selected lead sees chat history.
use super::*;

const PEER: &str = "Team peer check";
const REVISION: &str = "Team revision";
const REVIEW: &str = "Lead draft (unverified)";
const INTEGRATE: &str = "LS Code collaboration evidence";
const PRIVATE_CHAT: &str = "private-previous-message-4837";
const PRIVATE_ANSWER: &str = "Private lead conclusion 9514.";

fn contains(req: &Value, marker: &str) -> bool {
    req["messages"].to_string().contains(marker)
}

fn team_reply(req: &Value) -> (Value, u64) {
    let text = if contains(req, INTEGRATE) {
        PRIVATE_ANSWER
    } else if contains(req, "Coordinate the following task") {
        r#"[{"member":1,"task":"Check the units","files":[]},{"member":2,"task":"Verify the inputs","files":[]}]"#
    } else if contains(req, REVIEW) {
        "PASS"
    } else if contains(req, REVISION) {
        "I checked the objections and revised the calculation."
    } else if contains(req, PEER) {
        "Recheck the conversion factor against the source."
    } else if contains(req, PRIVATE_CHAT) {
        "Previous private answer 1735."
    } else {
        match req["model"].as_str().unwrap() {
            "first" => "The units are metres.",
            "second" => "The fixture value is twelve.",
            _ => "The expected scale is one.",
        }
    };
    (reply(text), 1)
}

fn stalled_peer(req: &Value) -> (Value, u64) {
    if req["model"] == "first" && contains(req, PEER) {
        (reply("Too late to include this evidence."), 60_000)
    } else {
        team_reply(req)
    }
}

/// The status event is sent before HTTP starts. Wait for the fixture to actually
/// receive the request so cancellation cannot accidentally test the queued path.
async fn start_discussion(h: &mut Harness, team: Collaboration) -> String {
    h.handle.send(cmd(team));
    let event = h
        .until(|e| matches!(e, Event::TurnFinished(_)) || matches!(e, Event::ToolProgress { id, .. } if id.ends_with("/1/discussing")))
        .await;
    assert!(
        matches!(event, Event::ToolProgress { .. }),
        "discussion never started: {:?}",
        h.errors
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if h.seen
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|(_, q)| q["model"] == "first" && contains(q, PEER))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first helper did not receive a peer check");
    h.progress.last().unwrap()["run"].as_str().unwrap().to_owned()
}

async fn next_pass(h: &mut Harness) {
    let event = h
        .until(|e| matches!(e, Event::TurnFinished(_)) || matches!(e, Event::ToolProgress { id, .. } if id.ends_with("/waiting")))
        .await;
    assert!(matches!(event, Event::ToolProgress { .. }), "unexpected stop: {:?}", h.notices);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(16)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn stopping_a_peer_mid_discussion_excludes_revision_review_and_the_next_pass() {
    let mut h = harness(stalled_peer, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.share_draft = true;
    c.execution = Execution::Continuous;
    c.rounds = Limit::Number(2);
    let run = start_discussion(&mut h, c).await;
    h.handle.send(Command::CollabControl { run, member: Some(1) });
    next_pass(&mut h).await;
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, PRIVATE_ANSWER.repeat(2));
    assert!(h.progress.iter().any(|e| e["member"] == 1 && e["stage"] == "stopped"));
    assert_eq!(h.progress.last().unwrap()["round"], 2);
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.iter().filter(|(_, q)| q["model"] == "first").count(), 2);
    assert_eq!(
        calls.iter().filter(|(_, q)| q["model"] == "second" && contains(q, REVIEW)).count(),
        2
    );
    assert!(calls.iter().all(|(_, q)| !contains(q, "Too late to include")));
}

#[tokio::test]
async fn finish_during_discussion_integrates_once_but_stop_all_never_calls_the_lead_again() {
    for cancel in [false, true] {
        let mut h = harness(stalled_peer, PermissionMode::Plan, false).await;
        let mut c = config("divide");
        c.execution = Execution::Continuous;
        c.rounds = Limit::Unlimited;
        c.share_draft = true;
        let run = start_discussion(&mut h, c).await;
        if cancel {
            h.handle.cancel();
            h.end(TurnEnd::Cancelled).await;
            assert!(h.text.is_empty());
        } else {
            h.handle.send(Command::CollabControl { run, member: None });
            h.end(TurnEnd::Done).await;
            assert_eq!(h.text, PRIVATE_ANSWER);
        }
        let calls = h.seen.requests.lock().unwrap();
        assert_eq!(calls.iter().filter(|(_, q)| contains(q, INTEGRATE)).count(), usize::from(!cancel));
        assert!(calls.iter().all(|(_, q)| !contains(q, REVISION) && !contains(q, REVIEW)));
        assert_eq!(h.progress.last().unwrap()["round"], 1);
    }
}

#[tokio::test]
async fn failed_worker_is_excluded_from_peer_checks_revisions_and_draft_review() {
    let mut h = harness(team_reply, PermissionMode::Plan, false).await;
    h.seen.http_error.store(400, Ordering::SeqCst);
    let mut c = config("auto");
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, PRIVATE_ANSWER);
    assert!(h.progress.iter().any(|e| e["member"] == 1 && e["stage"] == "failed"));
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.iter().filter(|(_, q)| q["model"] == "first").count(), 1);
    assert!(calls.iter().any(|(_, q)| q["model"] == "second" && contains(q, REVIEW)));
}

#[tokio::test]
async fn exact_budget_during_discussion_prevents_any_queued_or_final_provider_request() {
    let mut h = harness(team_reply, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.concurrency = Limit::Number(1);
    c.budget_usd = Some(0.05);
    c.share_draft = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::BudgetReached).await;
    assert!(h.text.is_empty());
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.len(), 5, "one plan, three reports and one peer check");
    assert!(contains(&calls[0].1, "Coordinate the following task"));
    assert!(contains(&calls[4].1, PEER));
    assert!(
        calls
            .iter()
            .all(|(_, q)| !contains(q, REVISION) && !contains(q, REVIEW) && !contains(q, INTEGRATE))
    );
    let last = h.progress.last().unwrap();
    assert_eq!(last["stage"], "finished");
    assert!((last["spent_usd"].as_f64().unwrap() - 0.05).abs() < 1e-9);
}

#[tokio::test]
async fn discussion_and_workspace_review_do_not_leak_history_or_lead_answers_between_rounds() {
    let mut h = harness(team_reply, PermissionMode::Plan, false).await;
    h.handle.send(Command::Submit(PRIVATE_CHAT.into()));
    h.end(TurnEnd::Done).await;
    let offset = h.seen.requests.lock().unwrap().len();
    h.text.clear();
    let mut c = config("auto");
    c.share_workspace = true;
    c.share_history = false;
    c.share_draft = false;
    c.execution = Execution::Continuous;
    c.rounds = Limit::Number(2);
    h.handle.send(cmd(c));
    next_pass(&mut h).await;
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, PRIVATE_ANSWER.repeat(2));
    let requests = h.seen.requests.lock().unwrap();
    let calls = &requests[offset..];
    for round in 1..=2 {
        for stage in ["ready", "discussing", "revising"] {
            assert!(
                h.progress.iter().any(|e| e["round"] == round && e["stage"] == stage),
                "missing {stage} in pass {round}"
            );
        }
    }
    for model in ["first", "second"] {
        let helper: Vec<_> = calls.iter().filter(|(_, q)| q["model"] == model).collect();
        for marker in [PEER, REVISION, REVIEW] {
            assert_eq!(helper.iter().filter(|(_, q)| contains(q, marker)).count(), 2, "{model}: {marker}");
        }
        for (_, q) in helper {
            assert!(!contains(q, PRIVATE_CHAT) && !contains(q, "Previous private answer") && !contains(q, PRIVATE_ANSWER));
        }
    }
}
