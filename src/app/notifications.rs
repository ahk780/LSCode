//! Only live events can start reminders. A session moving between the event stream
//! and the sidebar's snapshots must keep the same notification history.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::agent::Event;
use crate::daemon::SessionInfo;
use crate::sound::{Cue, turn_start};

#[cfg(test)]
mod tests;

#[derive(Default, Clone, Copy)]
struct Status {
    busy: bool,
    pending: Option<u64>,
}

#[derive(Default)]
pub(super) struct Foreground {
    started: Option<Instant>,
    pending: Option<u64>,
    reminder: Option<(Cue, Instant, u32)>,
}

impl Foreground {
    pub fn busy(&self) -> bool {
        self.started.is_some()
    }

    // A partial history cannot prove that it is safe to end a session. Shell
    // approvals can also be waiting before the first TurnStarted event.
    pub fn in_use(&self, replaying: bool) -> bool {
        replaying || self.busy() || self.pending.is_some()
    }

    pub fn stop_reminders(&mut self) {
        self.reminder = None;
    }

    pub fn answered(&mut self, id: u64) {
        if self.pending == Some(id) {
            // Keep the ID until the service confirms receipt. A poll while the
            // answer is in flight must not announce the same question again.
            self.stop_reminders();
        }
    }

    pub fn reminder(&mut self, now: Instant) -> Option<Cue> {
        let (cue, last, count) = self.reminder?;
        if now.duration_since(last) < Duration::from_secs(20 * u64::from(count)) {
            return None;
        }
        self.reminder = (count + 1 < 6).then_some((cue, now, count + 1));
        Some(cue)
    }

    /// Resolve a whole batch before calling the user. A prompt answered in
    /// the same delivery, or a cancelled turn, needs no notification.
    pub fn batch(&mut self, events: &mut Vec<Event>, replaying: &mut bool) -> Option<Cue> {
        // Keep the page and the sound decision on the same replay boundary.
        if *replaying && let Some(last) = events.iter().rposition(|e| matches!(e, Event::Replayed { .. })) {
            let mut index = 0;
            events.retain(|e| {
                let keep = index == last || !matches!(e, Event::Replayed { .. });
                index += 1;
                keep
            });
        }
        let mut prompt = None;
        let mut attention = false;
        let mut finished = None;
        for event in events.iter() {
            match event {
                Event::Replayed { pending, busy_since_ms, .. } => {
                    *replaying = false;
                    prompt = None;
                    attention = false;
                    finished = None;
                    self.pending = *pending;
                    self.stop_reminders();
                    if let Some(start) = busy_since_ms.and_then(turn_start) {
                        self.started = Some(start);
                    }
                }
                Event::TurnStarted | Event::TurnFinished(_) | Event::Cleared => {
                    finished = match event {
                        Event::TurnFinished(end) if !*replaying => self.started.and_then(|start| Cue::turn_end(*end, start.elapsed())),
                        _ => None,
                    };
                    self.started = matches!(event, Event::TurnStarted).then(Instant::now);
                    self.pending = None;
                    self.stop_reminders();
                    prompt = None;
                    attention = false;
                }
                _ if *replaying => {}
                Event::Question { id, .. } | Event::PermissionNeeded { id, .. } | Event::GoalReview { id, .. } => {
                    if self.pending != Some(*id) {
                        self.pending = Some(*id);
                        prompt = Some(if matches!(event, Event::Question { .. }) { Cue::Question } else { Cue::Attention });
                    }
                }
                Event::PermissionOver { id } if self.pending == Some(*id) => {
                    self.pending = None;
                    self.stop_reminders();
                    prompt = None;
                }
                Event::Attention(_) => attention = true,
                Event::AttentionOver(_) => attention = false,
                _ => {}
            }
        }
        if let Some(cue) = prompt {
            self.reminder = Some((cue, Instant::now(), 1));
        }
        prompt.or(attention.then_some(Cue::Attention)).or(finished)
    }
}

#[derive(Default)]
pub(super) struct Background(HashMap<String, Status>);

// Checking for an actual change is independent of a click or a sidebar refresh.
// The future is dropped along with the session if the user switches mid-query.
pub(super) async fn check() -> Vec<SessionInfo> {
    tokio::time::sleep(Duration::from_secs(2)).await;
    crate::daemon::list().await.unwrap_or_default()
}

impl Background {
    pub fn observe(&mut self, id: &str, live: &Foreground) {
        let status = Status { busy: live.busy(), pending: live.pending };
        if let Some(previous) = self.0.get_mut(id) {
            *previous = status;
        } else {
            self.0.insert(id.to_owned(), status);
        }
    }

    /// Discovery alone is silent. Only watch when another chat has work.
    pub fn watch(&mut self, active: Option<&str>, sessions: &[SessionInfo]) -> bool {
        let mut working = false;
        for s in sessions.iter().filter(|s| !s.robot && Some(s.id.as_str()) != active) {
            working |= s.busy || s.waiting || s.repeating;
            self.0.entry(s.id.clone()).or_insert_with(|| Status::from(s));
        }
        working
    }

    pub fn poll(&mut self, active: Option<&str>, sessions: &[SessionInfo]) -> Option<Cue> {
        // The service also returns an empty list when it cannot be reached.
        if sessions.is_empty() {
            return None;
        }
        let mut next = HashMap::with_capacity(sessions.len());
        let mut prompt = None;
        let mut finished = None;
        for session in sessions.iter().filter(|s| !s.robot) {
            let previous = self.0.get(&session.id);
            if Some(session.id.as_str()) == active {
                // Only the live stream can advance the foreground baseline.
                if let Some(status) = previous {
                    next.insert(session.id.clone(), *status);
                }
                continue;
            }
            let alert = session.alert;
            let status = Status::from(session);
            next.insert(session.id.clone(), status);
            let Some(previous) = previous else { continue };
            if alert.is_some_and(|a| a.muted) {
                continue;
            }
            if session.waiting && (previous.pending.is_none() || (alert.is_some() && status.pending != previous.pending)) {
                // Legacy services can report a new request but cannot distinguish its kind.
                prompt = Some(alert.and_then(|a| a.cue).unwrap_or(Cue::Question));
            } else if previous.busy && !session.busy && !session.waiting && !session.repeating {
                // Idle alone doesn't mean success: a stop, failure or repeat ending also looks idle.
                if let Some(cue) = alert.and_then(|a| a.cue) {
                    finished = Some(cue);
                }
            }
        }
        self.0 = next;
        prompt.or(finished)
    }
}

impl From<&SessionInfo> for Status {
    fn from(s: &SessionInfo) -> Self {
        Self { busy: s.busy, pending: s.alert.and_then(|a| a.pending).or(s.waiting.then_some(0)) }
    }
}
