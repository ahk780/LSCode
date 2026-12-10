//! Waking up: how a session carries on by itself, without the user typing.
//!
//! Two things wake a session that is idle. A background job the model started ends, and the model
//! has not seen how it ended. Or a timer the model set with the `timer` tool goes off. Either way
//! the model is sent a short message saying what happened, and works on from there like on any
//! message. A session can only wake so many times in a row before the user has to say something,
//! so a model that keeps setting timers cannot run up the bill for ever.
//!
//! Timers belong to the session: they are saved with it and come back when it is resumed. They
//! fire while the session is open or left running in the background. For work at a time when no
//! session is open, the model asks for a scheduled task instead (schedule.rs).

use chrono::{Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_TIMERS: usize = 10;
/// The shortest and the longest a timer may run, in seconds.
const MIN_SECS: u64 = 5;
const MAX_SECS: u64 = 12 * 3600;
/// How many times in a row a session may wake by itself before the user has to say something.
pub const MAX_WAKES: u32 = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timer {
    pub id: u32,
    /// When it goes off, in seconds since 1970.
    pub due: u64,
    /// What the model told itself to do then.
    pub note: String,
}

/// The timers of one session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Timers {
    #[serde(default)]
    next: u32,
    #[serde(default)]
    list: Vec<Timer>,
}

fn clock(at: u64) -> String {
    Local.timestamp_opt(at as i64, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

/// "in 12 minutes (14:05)".
pub fn describe(due: u64, now: u64) -> String {
    let left = due.saturating_sub(now);
    let span = match left {
        0 => "now".to_string(),
        s if s < 90 => format!("in {s} seconds"),
        s if s < 90 * 60 => format!("in {} minutes", (s + 30) / 60),
        s => format!("in {}h {:02}m", s / 3600, (s % 3600) / 60),
    };
    format!("{span} ({})", clock(due))
}

/// Reads when a timer should go off from the tool's arguments: `minutes` from now, or `at` a time
/// of day ("18:30", the next time the clock shows it).
pub fn due_from(args: &Value, now: u64) -> Result<u64, String> {
    const HELP: &str = "Say when: minutes (a number, from now) or at (a time of day such as \"18:30\", 24-hour).";
    let minutes = args.get("minutes").and_then(Value::as_f64);
    let at = args.get("at").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let secs = match (minutes, at) {
        (Some(m), None) if m.is_finite() && m > 0.0 => (m * 60.0).round() as u64,
        (None, Some(at)) => {
            let (h, m) = at.split_once(':').ok_or(HELP.to_string())?;
            let (hour, minute): (u32, u32) = (h.trim().parse().map_err(|_| HELP.to_string())?, m.trim().parse().map_err(|_| HELP.to_string())?);
            if hour > 23 || minute > 59 {
                return Err(HELP.to_string());
            }
            let local = Local.timestamp_opt(now as i64, 0).single().ok_or(HELP.to_string())?;
            let slot = local.with_hour(hour).and_then(|t| t.with_minute(minute)).and_then(|t| t.with_second(0)).ok_or(HELP.to_string())?.timestamp() as u64;
            // A time that has passed today means tomorrow.
            (if slot > now { slot } else { slot + 24 * 3600 }) - now
        }
        (Some(_), Some(_)) => return Err("Give either minutes or at, not both.".to_string()),
        _ => return Err(HELP.to_string()),
    };
    if secs < MIN_SECS {
        return Err(format!("The shortest timer is {MIN_SECS} seconds."));
    }
    if secs > MAX_SECS {
        return Err(format!("A timer runs for at most {} hours, because it lives in this session. For something later than that, or something that should happen when no session is open, use the schedule tool.", MAX_SECS / 3600));
    }
    Ok(now + secs)
}

impl Timers {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// The timers that are set, earliest first.
    pub fn all(&self) -> &[Timer] {
        &self.list
    }

    pub fn set(&mut self, due: u64, note: &str) -> Result<Timer, String> {
        let note = note.trim();
        if note.is_empty() {
            return Err("Say in note what you will do when the timer goes off. It is all you are told then.".to_string());
        }
        if self.list.len() >= MAX_TIMERS {
            return Err(format!("{MAX_TIMERS} timers are already set. Cancel one first."));
        }
        self.next += 1;
        let t = Timer { id: self.next, due, note: crate::tools::clip(note, 600) };
        self.list.push(t.clone());
        self.list.sort_by_key(|t| t.due);
        Ok(t)
    }

    pub fn cancel(&mut self, id: u32) -> Result<Timer, String> {
        match self.list.iter().position(|t| t.id == id) {
            Some(i) => Ok(self.list.remove(i)),
            None => Err(if self.list.is_empty() { "No timers are set.".to_string() } else { format!("There is no timer {id}. Timers: {}.", self.list.iter().map(|t| t.id.to_string()).collect::<Vec<_>>().join(", ")) }),
        }
    }

    /// Removes every timer and says how many there were.
    pub fn clear(&mut self) -> usize {
        let n = self.list.len();
        self.list.clear();
        n
    }

    /// Takes out the timers that have gone off, earliest first.
    pub fn take_due(&mut self, now: u64) -> Vec<Timer> {
        let (due, later): (Vec<Timer>, Vec<Timer>) = std::mem::take(&mut self.list).into_iter().partition(|t| t.due <= now);
        self.list = later;
        due
    }

    /// One line per timer, for the screen and for the model.
    pub fn lines(&self, now: u64) -> Vec<String> {
        self.list.iter().map(|t| format!("{}. {}: {}", t.id, describe(t.due, now), crate::tools::clip(t.note.lines().next().unwrap_or(""), 90))).collect()
    }

    pub fn text(&self, now: u64) -> String {
        if self.list.is_empty() {
            "No timers are set.".to_string()
        } else {
            format!("Timers\n{}", self.lines(now).iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"))
        }
    }
}

/// What the model is told when timers go off.
pub fn timer_message(fired: &[Timer], now: u64) -> String {
    let mut s = String::from("(This message is from LS Code, not from the user. ");
    if fired.len() == 1 {
        s.push_str("The timer you set has gone off.");
    } else {
        s.push_str(&format!("{} timers you set have gone off.", fired.len()));
    }
    s.push_str(&format!(" It is {} now.)\n", clock(now)));
    for t in fired {
        let late = now.saturating_sub(t.due);
        let late = if late > 120 { format!(" (it was due at {}; the session was busy or closed until now)", clock(t.due)) } else { String::new() };
        s.push_str(&format!("\nYour note{late}: {}\n", t.note));
    }
    s.push_str("\nDo what the note says now. If there is nothing left to do, say so in a line and stop.");
    s
}

/// What the model is told when background jobs it started have ended. `ended` holds each job's
/// number, its command, and its last output with how it ended.
pub fn jobs_message(ended: &[(u32, String, String)]) -> String {
    let mut s = String::from("(This message is from LS Code, not from the user. ");
    s.push_str(if ended.len() == 1 { "A background job you started has ended." } else { "Background jobs you started have ended." });
    s.push_str(")\n");
    for (id, command, output) in ended {
        s.push_str(&format!("\nJob {id}: {}\n{output}\n", crate::tools::clip(command, 200)));
    }
    s.push_str("\nCarry on with what you were waiting for. If the job was not meant to end (a server that stopped), find out why. If there is nothing left to do, say so in a line and stop.");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_timer_is_read_from_minutes_or_a_time_of_day() {
        let now = Local.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).single().unwrap().timestamp() as u64;
        assert_eq!(due_from(&json!({ "minutes": 5 }), now).unwrap(), now + 300);
        assert_eq!(due_from(&json!({ "minutes": 0.5 }), now).unwrap(), now + 30);
        assert_eq!(due_from(&json!({ "at": "12:30" }), now).unwrap(), now + 1800);
        // A time that has passed today is tomorrow's, which is further off than a timer may run.
        assert!(due_from(&json!({ "at": "11:00" }), now).unwrap_err().contains("schedule"));
        assert_eq!(due_from(&json!({ "at": "23:59" }), now).unwrap(), now + 12 * 3600 - 60);
        assert!(due_from(&json!({ "minutes": 0.01 }), now).is_err());
        assert!(due_from(&json!({ "minutes": 100000 }), now).unwrap_err().contains("schedule"));
        assert!(due_from(&json!({ "minutes": 5, "at": "12:30" }), now).is_err());
        assert!(due_from(&json!({}), now).is_err() && due_from(&json!({ "at": "25:00" }), now).is_err() && due_from(&json!({ "minutes": -3 }), now).is_err());
    }

    #[test]
    fn timers_go_off_in_order_and_only_once() {
        let mut t = Timers::default();
        assert!(t.set(100, "  ").is_err(), "a timer needs a note");
        let b = t.set(300, "second").unwrap();
        let a = t.set(200, "first").unwrap();
        assert!(t.take_due(199).is_empty());
        assert_eq!(t.take_due(250), vec![a]);
        assert_eq!(t.len(), 1);
        assert!(t.cancel(99).unwrap_err().contains("no timer 99"));
        assert_eq!(t.cancel(b.id).unwrap().note, "second");
        assert!(t.is_empty() && t.take_due(1000).is_empty());
        for i in 0..MAX_TIMERS {
            t.set(500 + i as u64, "x").unwrap();
        }
        assert!(t.set(900, "one too many").is_err());
        assert_eq!(t.clear(), MAX_TIMERS);
        // Numbers are not used again within a session, and timers survive being saved.
        let c = t.set(50, "later").unwrap();
        assert!(c.id > b.id);
        let back: Timers = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn the_wake_messages_say_what_happened() {
        let m = timer_message(&[Timer { id: 1, due: 1000, note: "check the deploy".into() }], 1010);
        assert!(m.contains("from LS Code, not from the user") && m.contains("check the deploy") && !m.contains("was due at"));
        assert!(timer_message(&[Timer { id: 1, due: 1000, note: "n".into() }], 5000).contains("was due at"));
        let j = jobs_message(&[(2, "npm run build".into(), "built\n(job 2 has finished)".into())]);
        assert!(j.contains("Job 2: npm run build") && j.contains("has finished"));
    }
}
