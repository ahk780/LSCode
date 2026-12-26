use super::*;
use crate::agent::{EngineHandle, TurnEnd};
use crate::daemon::SessionAlert;
use std::time::{SystemTime, UNIX_EPOCH};

fn question(id: u64) -> Event {
    Event::Question {
        id,
        question: "Which folder?".into(),
        options: vec![],
    }
}

fn replay(pending: Option<u64>) -> Event {
    Event::Replayed {
        pending,
        queued: vec![],
        busy_since_ms: None,
    }
}

fn session(id: &str, busy: bool, pending: Option<u64>, cue: Option<Cue>) -> SessionInfo {
    SessionInfo {
        id: id.into(),
        saved: String::new(),
        title: String::new(),
        cwd: String::new(),
        busy,
        waiting: pending.is_some(),
        attached: 0,
        idle_secs: 0,
        robot: false,
        repeating: false,
        alert: Some(SessionAlert { pending, cue, muted: false }),
    }
}

#[test]
fn replay_does_not_chime_or_rearm_reminders_and_the_first_live_event_still_counts() {
    let mut fg = Foreground::default();
    let mut replaying = true;
    let mut history = vec![
        Event::TurnStarted,
        question(1),
        Event::Attention("Browser".into()),
        Event::TurnFinished(TurnEnd::Failed),
        Event::TurnStarted,
        question(2),
    ];
    assert_eq!(fg.batch(&mut history, &mut replaying), None);
    assert!(replaying && fg.busy());
    assert_eq!(fg.reminder(Instant::now() + Duration::from_secs(60)), None);
    let mut tail = vec![
        replay(None),
        Event::TurnFinished(TurnEnd::BudgetReached),
        Event::TurnStarted,
        question(3),
        replay(Some(3)),
        question(3),
    ];
    assert_eq!(fg.batch(&mut tail, &mut replaying), None);
    assert_eq!(tail.iter().filter(|e| matches!(e, Event::Replayed { .. })).count(), 1);
    assert!(!replaying);
    assert_eq!(fg.reminder(Instant::now() + Duration::from_secs(60)), None);
    assert_eq!(
        fg.batch(&mut vec![Event::PermissionOver { id: 3 }, question(4)], &mut replaying),
        Some(Cue::Question)
    );
    assert_eq!(fg.batch(&mut vec![question(4)], &mut replaying), None);

    let since = (SystemTime::now() - Duration::from_secs(10)).duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let mut boundary = vec![
        Event::TurnStarted,
        Event::Replayed {
            pending: None,
            queued: vec![],
            busy_since_ms: Some(since),
        },
        Event::TurnFinished(TurnEnd::Done),
    ];
    replaying = true;
    assert_eq!(fg.batch(&mut boundary, &mut replaying), Some(Cue::Done));
    assert_eq!(fg.batch(&mut vec![Event::TurnFinished(TurnEnd::Failed)], &mut replaying), None);
}

#[test]
fn switching_during_partial_history_or_before_turn_approval_preserves_the_chat() {
    let mut fg = Foreground::default();
    let mut replaying = true;
    let mut history = vec![Event::TurnStarted, Event::TurnFinished(TurnEnd::Failed)];
    assert_eq!(fg.batch(&mut history, &mut replaying), None);
    assert!(fg.in_use(replaying));
    assert_eq!(fg.batch(&mut vec![replay(None)], &mut replaying), None);
    assert!(!fg.in_use(replaying));

    let approval = Event::PermissionNeeded {
        id: 7,
        summary: "Run command".into(),
        detail: None,
        access: crate::tools::Access::Shell,
        call: None,
        guarded: true,
    };
    assert_eq!(fg.batch(&mut vec![approval], &mut replaying), Some(Cue::Attention));
    assert!(!fg.busy() && fg.in_use(replaying));
    let mut bg = Background::default();
    bg.observe("shell", &fg);
    let pending = session("shell", false, Some(7), Some(Cue::Attention));
    assert_eq!(bg.poll(Some("other"), &[pending]), None);
    assert_eq!(bg.poll(Some("other"), &[session("shell", false, None, None)]), None);
    assert_eq!(fg.batch(&mut vec![Event::PermissionOver { id: 7 }], &mut replaying), None);
    assert!(!fg.in_use(replaying) && fg.reminder.is_none());
}

#[test]
fn only_an_open_live_request_can_remind() {
    let mut fg = Foreground::default();
    let mut replaying = false;
    let mut settled = vec![
        question(1),
        Event::PermissionOver { id: 1 },
        Event::Attention("Connect".into()),
        Event::AttentionOver("Connected".into()),
    ];
    assert_eq!(fg.batch(&mut settled, &mut replaying), None);
    assert!(fg.reminder.is_none());
    assert_eq!(fg.batch(&mut vec![question(2), Event::TurnFinished(TurnEnd::Cancelled)], &mut replaying), None);
    assert!(fg.reminder.is_none());
    let approval = Event::GoalReview { id: 3, criteria: vec![] };
    assert_eq!(
        fg.batch(&mut vec![approval, Event::PermissionOver { id: 2 }], &mut replaying),
        Some(Cue::Attention)
    );
    let mut now = Instant::now();
    for count in 1..6 {
        now += Duration::from_secs(20 * count);
        assert_eq!(fg.reminder(now - Duration::from_secs(1)), None);
        assert_eq!(fg.reminder(now), Some(Cue::Attention));
    }
    assert!(fg.reminder.is_none());
    fg.batch(&mut vec![question(4)], &mut replaying);
    fg.answered(3);
    assert!(fg.reminder.is_some());
    fg.answered(4);
    assert!(fg.reminder.is_none());
    assert_eq!(
        fg.batch(&mut vec![Event::Attention("Allow browser access".into())], &mut replaying),
        Some(Cue::Attention)
    );
}

#[test]
fn a_switch_cannot_announce_a_foreground_event_a_second_time() {
    let mut bg = Background::default();
    let mut fg = Foreground::default();
    let mut replaying = false;
    let a = Some("a");
    let b = Some("b");
    let stale = session("a", true, None, None);
    let asking = session("a", true, Some(7), Some(Cue::Question));
    let failed = session("a", false, None, Some(Cue::Failed));

    assert_eq!(fg.batch(&mut vec![Event::TurnStarted, question(7)], &mut replaying), Some(Cue::Question));
    bg.observe("a", &fg);
    assert_eq!(bg.poll(a, std::slice::from_ref(&stale)), None);
    assert_eq!(bg.poll(b, std::slice::from_ref(&asking)), None);
    assert_eq!(bg.poll(b, &[]), None);
    assert_eq!(bg.poll(b, std::slice::from_ref(&asking)), None);
    assert_eq!(fg.batch(&mut vec![Event::TurnFinished(TurnEnd::Failed)], &mut replaying), Some(Cue::Failed));
    bg.observe("a", &fg);
    assert_eq!(bg.poll(a, &[stale]), None);
    assert_eq!(bg.poll(b, &[failed]), None);
}

#[test]
fn repeated_switches_between_running_chats_do_not_replay_pending_requests() {
    let mut bg = Background::default();
    let rows = [session("a", true, Some(3), Some(Cue::Question)), session("b", true, None, None)];
    for row in rows.iter().cycle().take(100) {
        let active = Some(row.id.as_str());
        let pending = row.alert.unwrap().pending;
        let mut replaying = true;
        let mut fg = Foreground::default();
        assert!(bg.watch(active, &rows));
        for event in [Event::TurnStarted, question(3), replay(pending)] {
            assert_eq!(fg.batch(&mut vec![event], &mut replaying), None);
        }
        assert!(!replaying && fg.busy());
        assert_eq!(fg.reminder(Instant::now() + Duration::from_secs(120)), None);
        bg.observe(&row.id, &fg);
        assert_eq!(bg.poll(active, &rows), None);
    }
    let result = session("a", false, None, Some(Cue::Done));
    assert_eq!(bg.poll(Some("b"), std::slice::from_ref(&result)), Some(Cue::Done));
    assert_eq!(bg.poll(Some("b"), &[result]), None);
}

#[test]
fn background_requires_a_new_request_or_a_confirmed_result() {
    let mut bg = Background::default();
    let mut row = session("run", true, Some(1), Some(Cue::Question));
    let active = Some("other");
    let poll = |bg: &mut Background, row: &SessionInfo| bg.poll(active, std::slice::from_ref(row));
    assert!(bg.watch(active, std::slice::from_ref(&row)));
    assert_eq!(poll(&mut bg, &row), None);
    row.alert = Some(SessionAlert {
        pending: Some(2),
        cue: Some(Cue::Attention),
        muted: false,
    });
    assert_eq!(poll(&mut bg, &row), Some(Cue::Attention));
    assert_eq!(poll(&mut bg, &row), None);
    for outcome in [None, Some(Cue::Done), Some(Cue::Failed), Some(Cue::Attention)] {
        assert_eq!(poll(&mut bg, &session("run", true, None, None)), None);
        let result = session("run", false, None, outcome);
        assert_eq!(poll(&mut bg, &result), outcome);
        assert_eq!(poll(&mut bg, &result), None);
    }
    let mut repeat = session("run", false, None, Some(Cue::Done));
    repeat.repeating = true;
    assert_eq!(poll(&mut bg, &repeat), None);
    repeat.repeating = false;
    assert_eq!(poll(&mut bg, &repeat), None);
    row.alert.as_mut().unwrap().muted = true;
    assert_eq!(poll(&mut bg, &row), None);
    row.alert.as_mut().unwrap().muted = false;
    assert_eq!(poll(&mut bg, &row), None);
    let mut legacy = session("run", false, None, None);
    legacy.alert = None;
    assert_eq!(poll(&mut bg, &legacy), None);
    legacy.waiting = true;
    assert_eq!(poll(&mut bg, &legacy), Some(Cue::Question));
    assert_eq!(poll(&mut bg, &legacy), None);
}

#[tokio::test]
async fn attaching_to_a_running_daemon_chat_is_silent_until_a_new_live_event() {
    let (handle, _commands) = EngineHandle::detached();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for event in [
        Event::TurnStarted,
        question(1),
        Event::TurnFinished(TurnEnd::Failed),
        Event::TurnStarted,
        question(2),
    ] {
        tx.send(event).unwrap();
    }
    let mut link = crate::daemon::test_window_link(handle, rx, ".".into()).await;
    let mut fg = Foreground::default();
    let mut replaying = true;
    tokio::time::timeout(Duration::from_secs(5), async {
        while replaying {
            let event = link.events.recv().await.unwrap();
            assert_eq!(fg.batch(&mut vec![event], &mut replaying), None);
        }
        assert!(fg.busy() && fg.reminder.is_none());
        tx.send(Event::PermissionOver { id: 2 }).unwrap();
        tx.send(question(3)).unwrap();
        let settled = link.events.recv().await.unwrap();
        let next = link.events.recv().await.unwrap();
        assert_eq!(fg.batch(&mut vec![settled, next], &mut replaying), Some(Cue::Question));
        link.handle.leave(false);
    })
    .await
    .unwrap();
}
