//! Check data flow in coordinated work with distinct offline model responses.
use super::*;

const PLAN: &str = r#"[{"member":1,"task":"Trace why a value is skipped"},{"member":2,"task":"Construct a failing fixture"}]"#;
const INTEGRATE: &str = "LS Code collaboration evidence";
const PRIVATE: &str = "Check a special private example 926.";

#[tokio::test]
async fn disputed_draft_is_marked_provisional_when_review_exhausts_budget() {
    let mut h = harness(review, PermissionMode::Plan, false).await;
    let mut c = config("review");
    c.share_draft = true;
    c.budget_usd = Some(0.06);
    h.handle.send(cmd(c));
    h.end(TurnEnd::BudgetReached).await;
    assert!(h.notices.iter().any(|n| n.contains("provisional")));
    assert_eq!(h.seen.requests.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn paid_consultation_stops_further_tools_in_the_same_reply_at_the_exact_cap() {
    fn batch(req: &Value) -> (Value, u64) {
        let s = req["messages"].to_string();
        if s.contains(INTEGRATE) && !s.contains("ask-team-1") {
            let (mut first, _) = consult("ask-team-1", json!({"member":1,"focus":"verify"}));
            let mut second = write_call("after-budget.txt", "should not exist")["choices"][0]["delta"]["tool_calls"][0].clone();
            second["index"] = json!(1);
            first["choices"][0]["delta"]["tool_calls"].as_array_mut().unwrap().push(second);
            return (first, 1);
        }
        cooperate(req)
    }
    let mut h = harness(batch, PermissionMode::AutoEdit, false).await;
    let mut c = config("auto");
    c.budget_usd = Some(0.11); // planner, 3 x (initial, cross-check, revision), then the consultation
    h.handle.send(cmd(c));
    h.end(TurnEnd::BudgetReached).await;
    assert!(h.progress.iter().any(|p| p["stage"] == "checking"));
    assert!(!h.cwd.0.join("project/after-budget.txt").exists());
    assert_eq!(h.seen.requests.lock().unwrap().len(), 12);
}

pub(super) fn cooperate(req: &Value) -> (Value, u64) {
    let s = req["messages"].to_string();
    let model = req["model"].as_str().unwrap();
    let answer = if s.contains(INTEGRATE) {
        "Final verified response."
    } else if s.contains("Coordinate the following task") {
        PLAN
    } else if s.contains("Team peer check") {
        match model {
            "first" => "Confirmed the edge case.",
            "second" => "Proposed counterexample F2.\nASK #1: Does this change your approach?",
            _ => "Please verify the initial index.",
        }
    } else if s.contains("Team revision") {
        match model {
            "second" => "Revised proposal.",
            "first" => "Corrected the starting index.",
            _ => "The counterexample rules out the first design.",
        }
    } else if s.contains("Lead draft (unverified)") {
        "PASS"
    } else {
        match model {
            "first" => "Evidence F1.",
            "second" => "Evidence F2.",
            _ => "Lead's original design.",
        }
    };
    (reply(answer), 2)
}

#[tokio::test]
async fn peer_checks_reach_authors_and_lead_even_without_initial_questions() {
    let mut h = harness(cooperate, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.text = "أريد أن يعمل الفريق معاً".into();
    c.share_workspace = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    let requests = h.seen.requests.lock().unwrap();
    assert_eq!(requests.len(), 13);
    let messages = |model: &str, marker: &str| {
        requests
            .iter()
            .find(|(_, q)| q["model"] == model && q["messages"].to_string().contains(marker))
            .unwrap()
            .1["messages"]
            .to_string()
    };
    for m in ["leader", "first", "second"] {
        let check = messages(m, "Team peer check");
        assert!(check.contains("Evidence F1.") && check.contains("Evidence F2.") && check.contains("Lead's original design."));
    }
    let first = messages("first", "Team revision");
    assert!(first.contains("Please verify the initial index.") && first.contains("Does this change your approach?"));
    assert!(messages("second", "Team revision").contains("Confirmed the edge case."));
    for (member, marker) in [
        ("leader", INTEGRATE),
        ("first", "Lead draft (unverified)"),
        ("second", "Lead draft (unverified)"),
    ] {
        let msg = messages(member, marker);
        assert!(msg.contains("Corrected the starting index.") && msg.contains("Revised proposal."));
    }
    assert!(h.progress.iter().all(|p| p["stage"] != "done"));
    assert_eq!(h.progress.iter().filter(|p| p["stage"] == "exchange").count(), 6);
    assert_eq!(h.progress.last().unwrap()["tokens"], 75);
    assert!((h.progress.last().unwrap()["spent_usd"].as_f64().unwrap() - 0.13).abs() < 1e-9);
}

fn consult(id: &str, args: Value) -> (Value, u64) {
    (
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":"consult_team","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]}),
        1,
    )
}

fn mid_work(req: &Value) -> (Value, u64) {
    let s = req["messages"].to_string();
    if s.contains(INTEGRATE) {
        if !s.contains("ask-bad") {
            return consult("ask-bad", json!({"member":99,"focus":"challenge"}));
        }
        if !s.contains("ask-private") {
            return consult("ask-private", json!({"member":1,"focus":"verify","question":PRIVATE}));
        }
        if !s.contains("ask-verify") {
            return consult("ask-verify", json!({"member":1,"focus":"verify"}));
        }
        if !s.contains("ask-again") {
            return consult("ask-again", json!({"member":1,"focus":"reconcile"}));
        }
    } else if s.contains("Lead's follow-up check") {
        return (reply("Specific transient correction 801."), 1);
    }
    cooperate(req)
}

#[tokio::test]
async fn lead_can_recall_only_selected_members_once_and_within_sharing_scope() {
    for share in [false, true] {
        let mut h = harness(mid_work, PermissionMode::Plan, false).await;
        let mut c = config("auto");
        c.share_draft = share;
        h.handle.send(cmd(c));
        h.end(TurnEnd::Done).await;
        assert_eq!(h.text, "Final verified response.");
        h.handle.send(Command::Submit("Follow-up ordinary task".into()));
        h.end(TurnEnd::Done).await;
        let requests = h.seen.requests.lock().unwrap();
        let ((_, ordinary), team) = requests.split_last().unwrap();
        assert!(!ordinary.to_string().contains("Specific transient correction 801."));
        assert!(!ordinary["tools"].to_string().contains("consult_team"));
        let checks: Vec<_> = team
            .iter()
            .filter(|(_, q)| q["messages"].to_string().contains("Lead's follow-up check"))
            .collect();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].1["model"], "first");
        assert_eq!(checks[0].1["messages"].to_string().contains(PRIVATE), share);
        assert!(checks[0].1.get("tools").is_none());
        let leads: Vec<_> = team.iter().filter(|(_, q)| q["messages"].to_string().contains(INTEGRATE)).collect();
        assert!(leads[0].1["tools"].to_string().contains("consult_team"));
        assert!(
            leads.last().unwrap().1["messages"]
                .to_string()
                .contains("Specific transient correction 801.")
        );
        assert_eq!(h.progress.iter().filter(|p| p["stage"] == "checking").count(), 1);
    }
}

fn revise_edit(req: &Value) -> (Value, u64) {
    let s = req["messages"].to_string();
    if s.contains("Team peer check") {
        return (reply("The first file must also handle a blank record."), 1);
    }
    if s.contains("Team revision") {
        if req["model"] == "first" && s.contains("handle a blank record") && !s.contains("write_1") {
            return (write_call("a.txt", "corrected after review\n"), 1);
        }
        return (reply("Cross-checked changes."), 1);
    }
    coding(req)
}

#[tokio::test]
async fn peer_feedback_can_produce_a_real_second_patch_without_reapplying_other_work() {
    let mut h = harness(revise_edit, PermissionMode::AutoEdit, true).await;
    let mut c = config("divide");
    c.parallel_edits = true;
    c.share_workspace = true;
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let project = h.cwd.0.join("project");
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap().trim(), "corrected after review");
    assert_eq!(std::fs::read_to_string(project.join("b.txt")).unwrap().trim(), "added");
    assert!(h.progress.iter().all(|p| p["stage"] != "failed"));
    let calls = h.seen.requests.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .filter(|(_, q)| q["messages"].to_string().contains("Team peer check"))
            .all(|(_, q)| !q["tools"].to_string().contains("write_file"))
    );
    assert_eq!(
        calls
            .iter()
            .filter(|(_, q)| q["messages"].to_string().contains("Lead draft (unverified)"))
            .count(),
        2
    );
    h.handle.send(Command::Undo(Some(1)));
    h.until(|e| matches!(e,Event::Checkpoints(c) if c.is_empty())).await;
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap().trim(), "base");
    assert!(!project.join("b.txt").exists());
}

/// Compare both routing choices with the same offline script. The sampled
/// responses contain one planted discrepancy and one directed question.
#[tokio::test]
async fn dispute_focus_keeps_initial_sources_and_reduces_calls() {
    const ARM: &str = "LSCODE_TEST_TEAM_VARIANT";
    if std::env::var_os(ARM).is_none() {
        let mut measured = Vec::new();
        for arm in ["focused", "rotation"] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            let case = format!("{}::dispute_focus_keeps_initial_sources_and_reduces_calls", module_path!().split_once("::").unwrap().1);
            command.args(["--exact", &case, "--nocapture"]).env(ARM, arm).env_remove("LSCODE_FULL_ROTATION");
            if arm == "rotation" {
                command.env("LSCODE_FULL_ROTATION", "1");
            }
            let child = command.output().unwrap();
            let text = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success(), "{text} {}", String::from_utf8_lossy(&child.stderr));
            let line = text.lines().find_map(|line| line.strip_prefix("MEASURE ")).unwrap();
            println!("{arm} {line}");
            measured.push(line.split_whitespace().next().unwrap().parse::<usize>().unwrap());
        }
        assert!(measured[0] < measured[1], "{measured:?}");
        return;
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    fn study(req: &Value) -> (Value, u64) {
        let s = req["messages"].to_string();
        if s.contains(INTEGRATE) {
            return (reply("Checked."), 1);
        }
        if s.contains("Coordinate the following task") {
            let jobs: Vec<_> = (1..=8).map(|n| json!({"member":n,"task":format!("Inspect unit {n}.")})).collect();
            return (reply(&json!(jobs).to_string()), 1);
        }
        if s.contains("Team peer check") || s.contains("Team revision") || s.contains("Lead draft (unverified)") {
            return (reply("Evidence consistent."), 3);
        }
        let i = (0..=8).find(|n| s.contains(&format!("Your role is #{n}."))).unwrap_or(0);
        let report = format!(
            "{}\nSource: unit{i}.rs:17\n{}\n{}",
            "測".repeat(2500),
            "ب".repeat(2500),
            if i == 1 { "Conflict in the expected limit.\nASK #2: Verify the limit?" } else { "Confirmed." }
        );
        (reply(&report), 5)
    }
    let mut h = harness(study, PermissionMode::Plan, false).await;
    let mut c = config("auto");
    c.members = vec![c.members[1].clone(); 8];
    for (i, m) in c.members.iter_mut().enumerate() {
        m.assignment = format!("Inspect unit {}.", i + 1);
    }
    c.concurrency = Limit::Number(4);
    let start = std::time::Instant::now();
    h.handle.send(cmd(c));
    h.end(TurnEnd::Done).await;
    let requests = h.seen.requests.lock().unwrap();
    let handoff = requests.iter().map(|(_,req)|req["messages"].to_string()).find(|text|text.contains(INTEGRATE))
        .expect("Integration handoff");
    let evidence = handoff.split_once(INTEGRATE).unwrap().1.split_once("[End collaboration evidence]").unwrap().0;
    for i in 0..=8 {
        assert!(evidence.contains(&format!("unit{i}.rs:17")), "missing unit {i}: {:?}", evidence.split("id=").skip(1).map(|v|v.chars().take(110).collect::<String>()).collect::<Vec<_>>());
    }
    assert!(evidence.contains("Verify the limit?"));
    assert!(evidence.chars().count() < 36000);
    println!("MEASURE {} calls, {} ms, 9 source locators, 1 discrepancy", requests.len(), start.elapsed().as_millis());
}
