use super::*;

#[tokio::test]
async fn the_slow_helper_does_not_hold_up_spend_reporting_or_recovery() {
    fn one_straggler(req: &Value) -> (Value, u64) {
        if req["model"] == "first" {
            (reply("Late result"), 60_000)
        } else {
            (reply("Early report"), 1)
        }
    }
    let mut h = harness(one_straggler, PermissionMode::Plan, false).await;
    let Event::State(state) = h.until(|e| matches!(e, Event::State(_))).await else {
        unreachable!()
    };
    let mut c = repeating(Execution::Continuous, Limit::Unlimited);
    c.budget_usd = Some(1.0);
    h.handle.send(cmd(c));
    h.until(|e| matches!(e,Event::ToolProgress {id,text} if id.ends_with("/done") && text.contains("\"spent_usd\":0.02")))
        .await;
    assert_eq!(h.progress.last().unwrap()["tokens"], 15);
    // Force the periodic checkpoint while another provider is still waiting.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let saved = crate::history::load(&state.session).unwrap();
            if saved.collab_checkpoint.as_ref().is_some_and(|cp| cp["spent"] == 0.02) {
                assert_eq!(saved.totals.task_usd, 0.02);
                assert!(!saved.collab_checkpoint.unwrap().to_string().contains("Early report"));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("partial team spend should have been saved");
    h.handle.cancel();
    h.end(TurnEnd::Cancelled).await;
    assert_eq!(h.seen.requests.lock().unwrap().len(), 3);
    assert!(crate::history::load(&state.session).unwrap().collab_checkpoint.is_none());
}

#[tokio::test]
async fn provider_throttle_or_service_outage_retries_only_the_interrupted_helper() {
    for status in [429, 503] {
        let mut h = harness(normal, PermissionMode::Plan, false).await;
        h.seen.http_error.store(status, Ordering::SeqCst);
        h.handle.send(cmd(repeating(Execution::Continuous, Limit::Number(1))));
        h.end(TurnEnd::Done).await;
        let requests = h.seen.requests.lock().unwrap();
        let first: Vec<_> = requests.iter().filter(|(_, q)| q["model"] == "first").collect();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].0, first[1].0);
        assert_eq!(requests.len(), 6);
        assert!((h.progress.last().unwrap()["spent_usd"].as_f64().unwrap() - 0.05).abs() < 1e-9);
        assert!(h.progress.iter().any(|p| p["member"] == 1 && p["stage"] == "done"));
    }
}

#[tokio::test]
async fn cancelling_during_a_rate_limit_wait_prevents_another_provider_request() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    h.seen.http_error.store(429, Ordering::SeqCst);
    let mut c = repeating(Execution::Continuous, Limit::Unlimited);
    c.concurrency = Limit::Number(1);
    h.handle.send(cmd(c));
    h.wait_working().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.seen.http_error.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(70)).await;
    h.handle.cancel();
    h.end(TurnEnd::Cancelled).await;
    let calls = h.seen.requests.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls.iter().filter(|(_, q)| q["model"] == "first").count(), 1);
}

#[tokio::test]
async fn repeated_cents_hit_the_exact_cap_before_an_eleventh_request() {
    let mut h = harness(normal, PermissionMode::Plan, false).await;
    let mut team = repeating(Execution::Continuous, Limit::Unlimited);
    team.budget_usd = Some(0.10);
    team.concurrency = Limit::Number(1);
    h.handle.send(cmd(team));
    wait_between_rounds(&mut h).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(16)).await;
    tokio::time::resume();
    h.until(|e| matches!(e, Event::TurnFinished(_)) || matches!(e, Event::ToolProgress{id,..} if id.ends_with("/waiting")))
        .await;
    let last = h.progress.last().unwrap();
    assert_eq!(last["stage"], "finished");
    assert!(last["detail"].as_str().unwrap().contains("Budget reached"));
    assert_eq!(last["round"], 2);
    assert_eq!(h.seen.requests.lock().unwrap().len(), 10);
}

#[tokio::test]
async fn the_last_paid_response_cannot_start_an_extra_edit() {
    fn capped(req: &Value) -> (Value, u64) {
        if req.to_string().contains("LS Code collaboration evidence") {
            let mut write = write_call("after-limit.txt", "never");
            write["usage"] = json!({"prompt_tokens":10,"completion_tokens":5});
            write["lessstrict"] = json!({"charge_usd":0.01});
            (write, 1)
        } else {
            (reply("Checked."), 2)
        }
    }
    let mut h = harness(capped, PermissionMode::Full, false).await;
    let mut c = repeating(Execution::Continuous, Limit::Unlimited);
    c.budget_usd = Some(0.04);
    h.handle.send(cmd(c));
    h.end(TurnEnd::BudgetReached).await;
    assert!(!h.cwd.0.join("project/after-limit.txt").exists());
    assert_eq!(h.seen.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn time_limit_cancels_active_and_queued_helpers_but_lead_integrates_once() {
    let mut h = harness(slow, PermissionMode::Plan, false).await;
    let mut c = repeating(Execution::Continuous, Limit::Unlimited);
    c.concurrency = Limit::Number(1);
    c.minutes = Limit::Number(1440);
    h.handle.send(cmd(c));
    h.wait_working().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(86401)).await;
    tokio::time::resume();
    h.end(TurnEnd::Done).await;
    assert_eq!(h.text, "Final verified response.");
    assert_eq!(h.progress.last().unwrap()["round"], 1);
    assert_eq!(h.progress.last().unwrap()["seconds_left"], 0);
    let calls = h.seen.requests.lock().unwrap();
    assert!(!calls.iter().any(|(_, r)| r["model"] == "second"));
    assert_eq!(
        calls
            .iter()
            .filter(|(_, r)| r.to_string().contains("LS Code collaboration evidence"))
            .count(),
        1
    );
}

#[test]
fn tracking_many_fractional_charges_stays_close_to_the_exact_amount() {
    let mut active = Active {
        pass_starts: VecDeque::new(),
        compacted: false,
        rounding: 0.,
        redirected: false,
        budget: Some(1.),
        effort: None,
        notes: String::new(),
        late_notes: String::new(),
        review: None,
    };
    let mut total = 0.;
    for _ in 0..999_999 {
        active.add_charge(&mut total, 0.000001);
    }
    assert!(!reached_limit(total, 1.0));
    active.add_charge(&mut total, 0.000001);
    assert!(reached_limit(total, 1.0));
    assert!(!reached_limit(0., 1e-12));
    assert!(reached_limit(0.09999999999999999, 0.1));
}
