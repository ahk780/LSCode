//! Drive the real queue and loopback SSE provider. Advance only while the run
//! is waiting between passes, keeping sockets, saves and the harness timeout on
//! a live clock. Each test has its own current-thread Tokio runtime.
use super::*;

async fn advance_wait(seconds: u64) {
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

/// Inspect events as they arrive, including task boundaries which aren't
/// represented by the collaboration progress payload itself.
#[derive(Default)]
struct Timeline {
    starts: usize,
    users: Vec<String>,
    checkpoints: Vec<u64>,
    usage: Totals,
}

impl Timeline {
    async fn next(&mut self, h: &mut Harness) -> Option<TurnEnd> {
        let event = h
            .until(|e| {
                match e {
                    Event::TurnStarted => self.starts += 1,
                    Event::UserMessage(text) => self.users.push(text.clone()),
                    Event::Checkpoints(c) => self.checkpoints = c.iter().map(|p| p.id).collect(),
                    Event::Usage(t) => self.usage = t.clone(),
                    Event::ToolProgress { id, .. } => return id.ends_with("/waiting"),
                    Event::TurnFinished(_) => return true,
                    _ => {}
                }
                false
            })
            .await;
        match event {
            Event::TurnFinished(end) => Some(end),
            _ => None,
        }
    }
}

const OBJECTIVE: &str = "Track the orchid greenhouse every round.";
const ASSIGNMENT: &str = "Check the western beds.";

#[tokio::test]
async fn teamwork_keeps_exchanging_and_revising_for_a_simulated_day() {
    // Exercise the default strategy across the context archive boundary.
    // Only advance during backoff. All coordination requests use real SSE.
    const PASSES: u64 = 97;
    let mut h = harness(teamwork::cooperate, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.execution = Execution::Continuous;
    c.minutes = Limit::Unlimited;
    c.rounds = Limit::Number(PASSES as u32);
    c.share_workspace = true;
    c.concurrency = Limit::Number(2);
    let start = tokio::time::Instant::now();
    let mut timeline = Timeline::default();
    h.handle.send(cmd(c));
    for n in 1..=PASSES {
        let end = timeline.next(&mut h).await;
        assert_eq!(end, (n == PASSES).then_some(TurnEnd::Done));
        assert_eq!(timeline.usage.requests, n * 13);
        assert!((timeline.usage.task_usd - n as f64 * 0.13).abs() < 1e-7);
        for i in 0..3 {
            for stage in ["discussing", "revising", "ready"] {
                assert!(h.progress.iter().any(|p| p["round"] == n && p["member"] == i && p["stage"] == stage));
            }
        }
        h.progress.clear();
        if n < PASSES {
            advance_wait(901).await;
        }
    }
    assert!(start.elapsed() >= Duration::from_secs(24 * 3600));
    assert_eq!(timeline.starts, 1);
    assert!(h.seen.peak.load(Ordering::SeqCst) <= 2);
    assert!(h.errors.is_empty());
    let calls = h.seen.requests.lock().unwrap();
    for (_, q) in calls.iter().filter(|(_, q)| q["model"] != "leader") {
        let prompt = q["messages"].to_string();
        assert!(!prompt.contains("Final verified response."));
        assert!(prompt.len() < 16000, "helper context grew to {} bytes", prompt.len());
    }
}

fn number_after(text: &str, key: &str) -> Option<u64> {
    text.rsplit_once(key)?.1.split_once('.')?.0.parse().ok()
}

/// Every response includes the observed round. Missing handoffs, a stale
/// request or a reset to round one are visible independently of UI events.
fn observations(req: &Value) -> (Value, u64) {
    let prompt = req["messages"].to_string();
    let n = number_after(&prompt, "Team round ").unwrap_or(1);
    let report = if prompt.contains("Check whether the original task is complete") {
        let pass = number_after(&prompt, "Private lead finding ").unwrap_or(0);
        let status = if pass == 13 { "complete" } else { "continue" };
        json!({"status":status,"reason":format!("Private verification {pass}.")}).to_string()
    } else if prompt.contains("LS Code collaboration evidence") {
        format!("Private lead finding {n}.")
    } else if req["model"] == "first" && n % 13 == 0 {
        // A successful transport with an unusable answer. The next pass must
        // try this helper again without recycling its prior successful finding.
        "  ".into()
    } else if req["model"] == "second" {
        format!("West bed observation {n}.")
    } else {
        format!("Independent observation {n}.")
    };
    (reply(&report), 0)
}

#[tokio::test]
async fn two_days_preserve_one_task_and_private_context_across_failures_and_stops() {
    const ROUNDS: u64 = 193;
    const STOP_FIRST: u64 = 100;
    let mut h = harness(observations, PermissionMode::Plan, false).await;
    let mut team = repeating(Execution::Continuous, Limit::Unlimited);
    team.text = OBJECTIVE.into();
    team.members[1].assignment = ASSIGNMENT.into();
    team.budget_usd = Some(10.0);
    let start = tokio::time::Instant::now();
    let mut timeline = Timeline::default();
    h.handle.send(cmd(team));
    let mut run = String::new();
    for n in 1..=ROUNDS {
        assert_eq!(timeline.next(&mut h).await, None, "ended before wait {n}: {:?}", h.errors);
        let event = h.progress.last().unwrap();
        if n == 1 {
            run = event["run"].as_str().unwrap().to_owned();
        }
        assert_eq!(event["run"], run);
        assert_eq!(event["round"], n);
        assert!(event["seconds_left"].is_null() && event["round_limit"].is_null());
        let calls = 3 * n + n.min(STOP_FIRST);
        let cost = calls as f64 * 0.01;
        assert_eq!(timeline.usage.requests, calls, "unexpected request count in round {n}");
        assert!((timeline.usage.task_usd - cost).abs() < 1e-7);
        assert!((event["spent_usd"].as_f64().unwrap() - cost).abs() < 1e-7);
        assert_eq!(event["budget_usd"], 10.0);
        if n == STOP_FIRST {
            h.handle.send(Command::CollabControl {
                run: run.clone(),
                member: Some(1),
            });
        }
        if n < ROUNDS {
            advance_wait(901).await;
        }
    }
    assert!(start.elapsed() >= Duration::from_secs(48 * 3600));
    h.handle.send(Command::CollabControl {
        run: run.clone(),
        member: None,
    });
    assert_eq!(timeline.next(&mut h).await, Some(TurnEnd::Done));
    assert_eq!(timeline.starts, 1);
    assert_eq!(timeline.users, [OBJECTIVE]);
    assert_eq!(timeline.checkpoints, [1]);
    assert!(h.errors.is_empty(), "{:?}", h.errors);
    let sessions_dir = crate::history::sessions_dir();
    assert!(sessions_dir.starts_with(&h.cwd.0));
    let archives: Vec<_> = std::fs::read_dir(sessions_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".history.jsonl"))
        .collect();
    assert_eq!(archives.len(), 1);
    let archive = std::fs::read_to_string(&archives[0]).unwrap();
    assert_eq!(archive.matches("Private lead finding 1.").count(), 1);
    assert!(archive.contains("Private lead finding 100."));
    assert!(!archive.contains("West bed observation") && !archive.contains("LS Code collaboration evidence"));
    assert_eq!(h.progress.iter().filter(|p| p["stage"] == "finished").count(), 1);
    assert!(h.progress.last().unwrap()["detail"].as_str().unwrap().contains("available results"));
    for n in (13..=STOP_FIRST).step_by(13) {
        assert!(
            h.progress
                .iter()
                .any(|p| p["member"] == 1 && p["stage"] == "failed" && p["round"] == n)
        );
        assert!(
            h.progress
                .iter()
                .any(|p| p["member"] == 1 && p["stage"] == "done" && p["round"] == n + 1)
        );
    }

    // A stale cancellation must not affect the next ordinary request, whose
    // spend starts over even though the session's overall spend is preserved.
    let prior_calls = timeline.usage.requests;
    h.handle.send(Command::CollabControl { run, member: None });
    h.handle.send(Command::Submit("Ordinary follow-up".into()));
    assert_eq!(timeline.next(&mut h).await, Some(TurnEnd::Done));
    assert_eq!(timeline.starts, 2);
    assert_eq!(timeline.users, [OBJECTIVE, "Ordinary follow-up"]);
    assert_eq!(timeline.checkpoints, [1, 2]);
    assert_eq!(timeline.usage.requests, prior_calls + 1);
    assert!((timeline.usage.task_usd - 0.01).abs() < 1e-7);
    assert!((timeline.usage.value_usd - (prior_calls + 1) as f64 * 0.01).abs() < 1e-7);
    let requests = h.seen.requests.lock().unwrap();
    let ((_, ordinary), rounds) = requests.split_last().unwrap();
    let follow = ordinary["messages"].to_string();
    assert!(follow.contains("Ordinary follow-up"));
    assert!(!follow.contains("West bed observation") && !follow.contains("LS Code collaboration evidence"));
    assert!(ordinary.get("reasoning_effort").is_none());
    let mut leads = 0u64;
    let mut west = 0u64;
    let mut sessions = HashSet::new();
    for (session, req) in rounds {
        let prompt = req["messages"].to_string();
        assert!(prompt.contains(OBJECTIVE), "original task missing from {}", req["model"]);
        if prompt.contains("LS Code collaboration evidence") {
            leads += 1;
            assert_eq!(number_after(&prompt, "Team round "), Some(leads));
            assert!(
                prompt.matches("Private lead finding ").count() <= 8,
                "unbounded lead history in pass {leads}"
            );
            if leads == ROUNDS {
                assert!(!prompt.contains("Private lead finding 1."));
            }
            assert!(prompt.contains(&format!("West bed observation {leads}.")));
            if leads > 1 {
                assert!(
                    prompt.contains(&format!("Private lead finding {}.", leads - 1)),
                    "lost lead context in pass {leads}"
                );
            }
            if leads <= STOP_FIRST && leads % 13 == 0 {
                assert!(prompt.contains("Incomplete:"));
            }
        } else {
            assert!(sessions.insert(session), "participant session reused");
            assert!(req.get("tools").is_none());
            assert!(!prompt.contains("Private lead finding"));
            if req["model"] == "second" {
                west += 1;
                assert!(prompt.contains(ASSIGNMENT));
                if west > 1 {
                    assert!(prompt.contains(&format!("West bed observation {}.", west - 1)));
                }
                assert!(!prompt.contains(&format!("West bed observation {}.", west.saturating_sub(2))));
            }
        }
    }
    assert_eq!((leads, west), (ROUNDS, ROUNDS));
}

#[tokio::test]
async fn one_day_deadline_counts_each_pause_and_stops_without_an_extra_request() {
    let mut h = harness(observations, PermissionMode::Plan, false).await;
    let mut team = repeating(Execution::Continuous, Limit::Auto);
    team.minutes = Limit::Number(1440);
    let mut timeline = Timeline::default();
    h.handle.send(cmd(team));
    for hour in 0..24 {
        assert_eq!(timeline.next(&mut h).await, None);
        let event = h.progress.last().unwrap();
        assert_eq!(event["round"], hour + 1);
        let left = event["seconds_left"].as_u64().unwrap();
        assert!(
            left <= (24 - hour) * 3600 && left > (23 - hour) * 3600,
            "hour {hour}: {left} s left"
        );
        advance_wait(3600).await;
    }
    assert_eq!(timeline.next(&mut h).await, Some(TurnEnd::Done));
    let last = h.progress.last().unwrap();
    assert_eq!(last["seconds_left"], 0);
    assert_eq!(last["round"], 24);
    assert!(last["detail"].as_str().unwrap().contains("time reached"));
    assert_eq!(h.seen.requests.lock().unwrap().len(), 24 * 4);
}

#[tokio::test]
async fn unlimited_completion_checks_continue_past_auto_cap_and_keep_feedback_private() {
    let mut h = harness(observations, PermissionMode::Plan, false).await;
    let mut timeline = Timeline::default();
    h.handle.send(cmd(repeating(Execution::UntilComplete, Limit::Unlimited)));
    for n in 1..13 {
        assert_eq!(timeline.next(&mut h).await, None);
        assert_eq!(h.progress.last().unwrap()["round"], n);
        advance_wait(3).await;
    }
    assert_eq!(timeline.next(&mut h).await, Some(TurnEnd::Done));
    let last = h.progress.last().unwrap();
    assert_eq!(last["round"], 13);
    assert!(last["detail"].as_str().unwrap().contains("Completion check passed"));
    assert_eq!(timeline.usage.requests, 13 * 5);
    let requests = h.seen.requests.lock().unwrap();
    let mut checks = 0;
    for (_, req) in requests.iter() {
        let prompt = req["messages"].to_string();
        if prompt.contains("Check whether the original task is complete") {
            checks += 1;
            assert!(prompt.contains(&format!("Private lead finding {checks}.")));
        } else if prompt.contains("LS Code collaboration evidence") {
            if checks > 0 {
                assert!(prompt.contains(&format!("Private verification {checks}.")));
            }
        } else {
            assert!(!prompt.contains("Private lead finding") && !prompt.contains("Private verification"));
        }
    }
    assert_eq!(checks, 13);
}

#[tokio::test]
async fn quiet_monitor_obeys_backoff_resets_on_change_and_honors_stop_at_wake() {
    fn monitor(req: &Value) -> (Value, u64) {
        let prompt = req["messages"].to_string();
        let pass = number_after(&prompt, "Team round ").unwrap_or(1);
        (reply(if pass < 9 { "Dry soil." } else { "Rain detected." }), 0)
    }

    let mut h = harness(monitor, PermissionMode::Plan, false).await;
    let mut timeline = Timeline::default();
    h.handle.send(cmd(repeating(Execution::Continuous, Limit::Auto)));
    // The quiet interval reaches the ceiling, stays capped, then drops
    // immediately after a changed answer and climbs again.
    let waits = [15, 30, 60, 120, 240, 480, 900, 900, 15, 30, 60, 120, 240, 480, 900];
    for (index, delay) in waits.into_iter().enumerate() {
        let n = index + 1;
        let next = tokio::time::timeout(Duration::from_secs(10), timeline.next(&mut h)).await;
        assert_eq!(next.expect("the scheduled pass did not start"), None);
        let event = h.progress.last().unwrap();
        assert_eq!(event["round"], n);
        assert!(event["detail"].as_str().unwrap().contains(&format!("next round in {delay} s")));
        let run = event["run"].as_str().unwrap().to_owned();
        let calls = 3 * n + n.min(7);
        assert_eq!(h.seen.requests.lock().unwrap().len(), calls);
        if n == 7 {
            // Removing one helper must not restart or shorten the idle timer.
            h.handle.send(Command::CollabControl {
                run: run.clone(),
                member: Some(1),
            });
        }
        advance_wait(delay - 2).await;
        tokio::task::yield_now().await;
        while let Ok(e) = h.events.try_recv() {
            assert!(!matches!(e, Event::TurnFinished(_) | Event::UserMessage(_)));
            if let Event::ToolProgress { id, .. } = e {
                assert!(!id.ends_with("/planning"), "pass {n} woke early");
            }
        }
        assert_eq!(h.seen.requests.lock().unwrap().len(), calls);
        if n < waits.len() {
            advance_wait(3).await;
        } else {
            // Make the wake deadline, Finish and Stop all ready before yielding.
            // The parent cancellation must win even if Finish is handled first.
            tokio::time::pause();
            h.handle.send(Command::CollabControl { run, member: None });
            h.handle.cancel();
            tokio::time::advance(Duration::from_secs(3)).await;
            tokio::time::resume();
        }
    }
    assert_eq!(timeline.next(&mut h).await, Some(TurnEnd::Cancelled));
    assert_eq!(h.progress.last().unwrap()["round"], waits.len());
    assert_eq!(h.seen.requests.lock().unwrap().len(), 3 * waits.len() + 7);
    assert_eq!(h.text, "Dry soil.".repeat(8) + &"Rain detected.".repeat(7));
}
