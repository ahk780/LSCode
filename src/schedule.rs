//! Scheduled tasks: work LS Code starts by itself, at a time of day, every so often, or once.
//!
//! Jobs live in `~/.lscode/schedules.json` and are run by the background service, each in a session
//! of its own. Nobody is there to answer questions, so anything that would need the user's OK is
//! refused; a job runs in the mode it was created in. The result is kept on the job, and so is the
//! run itself: each job has one saved run, replaced by the next, which is opened from the job
//! (`/schedule open`, or Settings in the window). A run is not one of the user's conversations and
//! is listed with none of them. Notifications go out as for any task.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use chrono::{Datelike, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::Sessions;
use crate::settings::{PermissionMode, Settings, home_dir};

pub const MAX_JOBS: usize = 20;
const MIN_EVERY_MINUTES: u32 = 5;
/// A job that has not finished after this long is stopped.
const MAX_RUN: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum When {
    Every { minutes: u32 },
    Daily { hour: u32, minute: u32, weekdays_only: bool },
    /// One time only, at this moment (seconds since 1970). The job stays listed with its result
    /// for a week afterwards.
    Once { at: u64 },
}

/// How long a one-time task that has run stays listed.
const KEEP_DONE: u64 = 7 * 24 * 3600;
/// A one-time task may be set at most this far ahead.
const MAX_AHEAD: u64 = 366 * 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub when: When,
    pub folder: String,
    pub task: String,
    pub mode: PermissionMode,
    pub created: u64,
    #[serde(default)]
    pub last_run: Option<u64>,
    /// How the last run ended, in a sentence.
    #[serde(default)]
    pub last_result: Option<String>,
    /// A run is under way right now.
    #[serde(default)]
    pub running: bool,
}

static SCHEDULE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn path() -> PathBuf {
    home_dir().join("schedules.json")
}

pub fn load() -> Vec<Job> {
    std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(jobs: &[Job]) -> Result<(), String> {
    let dir = home_dir();
    let _ = std::fs::create_dir_all(&dir);
    let data = serde_json::to_string_pretty(jobs).map_err(|e| e.to_string())?;
    let dest = path();
    let tmp = dest.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &data).map_err(|e| format!("could not save the schedule: {e}"))?;
    if std::fs::rename(&tmp, &dest).is_err() {
        std::fs::copy(&tmp, &dest).map_err(|e| format!("could not save the schedule: {e}"))?;
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Reads "every 2h", "every 30m", "daily 09:00", "weekdays 9:30", "once 18:30" or
/// "once 2026-12-01 18:30" from the start of `words`. Returns the timing and how many words it took.
pub fn parse_when(words: &[&str]) -> Result<(When, usize), String> {
    parse_when_at(words, crate::history::now())
}

const HELP: &str = "Say when: every 30m, every 2h, daily 09:00, weekdays 09:00, once 18:30, or once 2026-12-01 18:30 (24-hour time).";

fn clock(value: &str) -> Result<(u32, u32), String> {
    let (h, m) = value.split_once(':').ok_or(HELP.to_string())?;
    let (hour, minute): (u32, u32) = (h.parse().map_err(|_| HELP.to_string())?, m.parse().map_err(|_| HELP.to_string())?);
    if hour > 23 || minute > 59 {
        return Err(HELP.to_string());
    }
    Ok((hour, minute))
}

pub fn parse_when_at(words: &[&str], now: u64) -> Result<(When, usize), String> {
    let (Some(kind), Some(value)) = (words.first(), words.get(1)) else { return Err(HELP.to_string()) };
    match kind.to_lowercase().as_str() {
        "once" => {
            // A date first means that day; a time alone means the next time the clock shows it.
            if let Ok(day) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                let (hour, minute) = clock(words.get(2).ok_or(HELP.to_string())?)?;
                let at = day.and_hms_opt(hour, minute, 0).and_then(|t| Local.from_local_datetime(&t).earliest()).ok_or(HELP.to_string())?.timestamp();
                if at <= now as i64 {
                    return Err("That time has already passed.".to_string());
                }
                if at as u64 > now + MAX_AHEAD {
                    return Err("That is more than a year away.".to_string());
                }
                return Ok((When::Once { at: at as u64 }, 3));
            }
            let (hour, minute) = clock(value)?;
            let local = Local.timestamp_opt(now as i64, 0).single().ok_or(HELP.to_string())?;
            let slot = local.with_hour(hour).and_then(|t| t.with_minute(minute)).and_then(|t| t.with_second(0)).ok_or(HELP.to_string())?.timestamp() as u64;
            Ok((When::Once { at: if slot > now { slot } else { slot + 24 * 3600 } }, 2))
        }
        "every" => {
            let Some((split_idx, unit_char)) = value.char_indices().next_back() else {
                return Err(HELP.to_string());
            };
            let num = &value[..split_idx];
            let n: u32 = num.parse().map_err(|_| HELP.to_string())?;
            let minutes = match unit_char {
                'm' | 'M' => n,
                'h' | 'H' => n.saturating_mul(60),
                'd' | 'D' => n.saturating_mul(1440),
                _ => return Err(HELP.to_string()),
            };
            if minutes < MIN_EVERY_MINUTES {
                return Err(format!("The shortest gap is {MIN_EVERY_MINUTES} minutes."));
            }
            Ok((When::Every { minutes }, 2))
        }
        k @ ("daily" | "weekdays") => {
            let (hour, minute) = clock(value)?;
            Ok((When::Daily { hour, minute, weekdays_only: k == "weekdays" }, 2))
        }
        _ => Err(HELP.to_string()),
    }
}

pub fn describe_when(w: &When) -> String {
    match w {
        When::Every { minutes } if minutes % 1440 == 0 => format!("every {}d", minutes / 1440),
        When::Every { minutes } if minutes % 60 == 0 => format!("every {}h", minutes / 60),
        When::Every { minutes } => format!("every {minutes}m"),
        When::Daily { hour, minute, weekdays_only: false } => format!("daily {hour:02}:{minute:02}"),
        When::Daily { hour, minute, weekdays_only: true } => format!("weekdays {hour:02}:{minute:02}"),
        When::Once { at } => format!("once {}", Local.timestamp_opt(*at as i64, 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()),
    }
}

/// A one-time task whose moment passed more than an hour ago without it running: the computer was
/// off or LS Code was not running. It is not run late.
fn missed(job: &Job, now: u64) -> bool {
    matches!(job.when, When::Once { at } if job.last_run.is_none() && now >= at + 3600)
}

/// A one-time task that has had its run (or missed it) long enough ago to be taken off the list.
fn stale(job: &Job, now: u64) -> bool {
    matches!(job.when, When::Once { .. }) && job.last_run.is_some_and(|t| now >= t + KEEP_DONE)
}

/// Whether the job should start now. `now` is seconds since 1970.
pub fn due(job: &Job, now: u64) -> bool {
    match &job.when {
        When::Every { minutes } => now >= job.last_run.unwrap_or(job.created) + *minutes as u64 * 60,
        When::Daily { hour, minute, weekdays_only } => {
            let Some(local) = Local.timestamp_opt(now as i64, 0).single() else { return false };
            if *weekdays_only && local.weekday().number_from_monday() > 5 {
                return false;
            }
            let Some(slot) = local.with_hour(*hour).and_then(|t| t.with_minute(*minute)).and_then(|t| t.with_second(0)) else { return false };
            let slot = slot.timestamp() as u64;
            // Today's time has come, it has not run for it yet, and the job existed before it (so a job
            // made at 10:00 for 09:00 waits for tomorrow). A slot missed by more than an hour (the
            // computer was off) is skipped rather than run late.
            now >= slot && now < slot + 3600 && job.last_run.unwrap_or(0) < slot && job.created <= slot
        }
        When::Once { at } => job.last_run.is_none() && now >= *at && now < *at + 3600,
    }
}

pub fn add(when: When, folder: &std::path::Path, task: &str, mode: PermissionMode) -> Result<Job, String> {
    let task = task.trim();
    if task.is_empty() {
        return Err("Say what to do after the time, for example: /schedule add daily 09:00 Check for outdated dependencies and list them".to_string());
    }
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = load();
    let now = crate::history::now();
    jobs.iter().filter(|j| stale(j, now)).for_each(forget_run);
    jobs.retain(|j| !stale(j, now));
    if jobs.len() >= MAX_JOBS {
        return Err(format!("There are already {MAX_JOBS} scheduled tasks. Remove one first."));
    }
    let job = Job { id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(), when, folder: folder.display().to_string(), task: task.to_string(), mode, created: crate::history::now(), last_run: None, last_result: None, running: false };
    jobs.push(job.clone());
    save(&jobs)?;
    Ok(job)
}

/// Removes job number `n` (starting at 1) and returns it.
pub fn remove(n: usize) -> Result<Job, String> {
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = load();
    if n == 0 || n > jobs.len() {
        return Err(format!("There is no scheduled task number {n}."));
    }
    let job = jobs.remove(n - 1);
    save(&jobs)?;
    forget_run(&job);
    Ok(job)
}

/// The saved run of a job, if it has one.
pub fn saved_run(job: &Job) -> Option<String> {
    let slot = crate::history::scheduled_slot(&job.id);
    crate::history::stamp(&slot).is_some().then_some(slot)
}

/// Where the latest run of job number `n` (starting at 1) is saved, for opening it.
pub fn run_of(n: usize) -> Result<String, String> {
    let jobs = load();
    let job = jobs.get(n.wrapping_sub(1)).ok_or(format!("There is no scheduled task number {n}."))?;
    saved_run(job).ok_or("That task has no saved run yet. It gets one the next time it runs.".to_string())
}

/// The saved run of a job that is gone goes with it.
fn forget_run(job: &Job) {
    let _ = crate::history::delete(&crate::history::scheduled_slot(&job.id));
}

/// Makes job number `n` due right away.
pub fn run_now(n: usize) -> Result<Job, String> {
    let mut jobs = load();
    let out = jobs.get_mut(n.wrapping_sub(1)).ok_or(format!("There is no scheduled task number {n}."))?.clone();
    ask_for_run(&out.id)?;
    Ok(out)
}

/// Leaves word for the service to run this job at its next look.
fn ask_for_run(id: &str) -> Result<(), String> {
    // One id per line, so several can be asked for before the service looks.
    use std::io::Write;
    let _ = std::fs::create_dir_all(home_dir());
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(home_dir().join("schedule-run-now")).map_err(|e| e.to_string())?;
    writeln!(f, "{id}").map_err(|e| e.to_string())
}

fn update(id: &str, f: impl FnOnce(&mut Job)) {
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = load();
    if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
        f(j);
        let _ = save(&jobs);
    }
}

/// Runs for the life of the background service.
pub async fn run(sessions: Sessions) {
    let running: Arc<std::sync::Mutex<std::collections::HashSet<String>>> = Arc::default();
    // A run that was under way when the service last stopped is not under way now.
    let mut left = load();
    if left.iter().any(|j| j.running) {
        left.iter_mut().for_each(|j| j.running = false);
        let _ = save(&left);
    }
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let now = crate::history::now();
        let forced: Vec<String> = std::fs::read_to_string(home_dir().join("schedule-run-now")).map(|s| s.lines().map(|l| l.trim().to_string()).collect()).unwrap_or_default();
        if !forced.is_empty() {
            let _ = std::fs::remove_file(home_dir().join("schedule-run-now"));
        }
        let all = load();
        if all.iter().any(|j| stale(j, now)) {
            all.iter().filter(|j| stale(j, now)).for_each(forget_run);
            let kept: Vec<Job> = all.iter().filter(|j| !stale(j, now)).cloned().collect();
            let _ = save(&kept);
        }
        for job in all.into_iter().filter(|j| !stale(j, now)) {
            if missed(&job, now) && !forced.contains(&job.id) {
                update(&job.id, |j| {
                    j.last_run = Some(now);
                    j.last_result = Some("Not run: LS Code was not running at that time.".to_string());
                });
                continue;
            }
            let wanted = due(&job, now) || forced.contains(&job.id);
            if !wanted || running.lock().unwrap().contains(&job.id) {
                continue;
            }
            // Not while the service is about to hand over to a new copy of the program: that one
            // runs it, a moment later. A run asked for by hand is asked for again, for that one.
            let Some(at_work) = crate::daemon::begin_work() else {
                if forced.contains(&job.id) {
                    let _ = ask_for_run(&job.id);
                }
                continue;
            };
            running.lock().unwrap().insert(job.id.clone());
            update(&job.id, |j| {
                j.last_run = Some(now);
                j.running = true;
            });
            let (sessions, running) = (sessions.clone(), running.clone());
            tokio::spawn(async move {
                let _at_work = at_work;
                let result = run_job(&sessions, &job).await;
                update(&job.id, |j| {
                    j.last_result = Some(result.clone());
                    j.running = false;
                });
                crate::channels::tell(&format!("Scheduled task ({}) in {}:\n{}\n\n{result}", describe_when(&job.when), job.folder, crate::tools::clip(&job.task, 200))).await;
                running.lock().unwrap().remove(&job.id);
            });
        }
    }
}

async fn run_job(sessions: &Sessions, job: &Job) -> String {
    let folder = PathBuf::from(&job.folder);
    run_headless_task(sessions, &folder, job.mode, &crate::history::scheduled_slot(&job.id), &job.task).await
}

/// Runs one headless autonomous LS Code turn (reused by both cron schedules and webhook workflows).
pub async fn run_headless_task(sessions: &Sessions, folder: &std::path::Path, mode: PermissionMode, session_slot: &str, prompt: &str) -> String {
    if !folder.is_dir() {
        return format!("Not run: the folder {} is not there any more.", folder.display());
    }
    let mut settings = Settings::for_new_session();
    settings.permission_mode = mode;
    settings.one_shot = true;
    // Saved under the job's own slot: each run replaces the one before. The slot also marks the
    // session as the task's and not the user's, which keeps it out of every list of conversations,
    // while it runs and afterwards.
    let extras = crate::agent::Extras { session: Some(session_slot.to_string()), ..Default::default() };
    let session = match crate::daemon::new_session_with(sessions, folder.to_path_buf(), settings, extras).await {
        Ok(s) => s,
        Err(e) => return format!("Not run: {e}"),
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, std::sync::Arc<Event>)>();
    session.shared.lock().unwrap().subs.push(tx);
    session.handle.send(Command::Submit(prompt.to_string()));
    let mut answer = String::new();
    let mut refused = 0u32;
    let outcome = tokio::time::timeout(MAX_RUN, async {
        while let Some((_, ev)) = rx.recv().await {
            match ev.as_ref() {
                Event::Text(t) => answer.push_str(t),
                Event::ToolStarted { .. } => answer.clear(),
                // Nobody is here to say yes.
                Event::PermissionNeeded { id, .. } | Event::GoalReview { id, .. } => {
                    refused += 1;
                    session.shared.lock().unwrap().pending = None;
                    session.handle.send(Command::Permission { id: *id, decision: Decision::Deny });
                }
                Event::Question { id, .. } => {
                    session.shared.lock().unwrap().pending = None;
                    session.handle.send(Command::Answer { id: *id, text: "Nobody is here to answer: this is a scheduled task. Decide sensibly yourself and say what you decided.".to_string() });
                }
                Event::TurnFinished(end) => return Some(end.clone()),
                _ => {}
            }
        }
        None
    })
    .await;
    session.handle.cancel();
    sessions.lock().unwrap().remove(&session.id);
    let answer = crate::tools::clip(answer.trim(), 1500);
    let note = if refused > 0 { format!("\n({refused} step{} needed your OK and {} refused, because nobody was there to answer. Create the task in a mode that allows them.)", if refused == 1 { "" } else { "s" }, if refused == 1 { "was" } else { "were" }) } else { String::new() };
    match outcome {
        Err(_) => format!("Stopped after an hour without finishing.{note}"),
        Ok(Some(TurnEnd::Done)) => format!("{}{note}", if answer.is_empty() { "Done.".to_string() } else { answer }),
        Ok(Some(TurnEnd::BudgetReached)) => format!("Stopped at its budget. {answer}{note}"),
        Ok(Some(TurnEnd::Cancelled)) => format!("Stopped. {answer}{note}"),
        Ok(Some(TurnEnd::Failed)) | Ok(None) => format!("Did not finish. {answer}{note}"),
    }
}

/// What `/schedule` shows.
pub fn describe() -> String {
    let jobs = load();
    let mut s = String::new();
    if jobs.is_empty() {
        s.push_str("No scheduled tasks. A scheduled task is something LS Code starts by itself, at a time of day or every so often.\n");
    } else {
        s.push_str("Scheduled tasks\n");
        for (i, j) in jobs.iter().enumerate() {
            s.push_str(&format!("  {:>2}. {:<15} {}\n      {} · {}\n", i + 1, describe_when(&j.when), crate::tools::clip(&j.task, 90), j.folder, j.mode.label()));
            if j.running {
                s.push_str("      running now\n");
            } else if let (Some(at), Some(r)) = (j.last_run, &j.last_result) {
                s.push_str(&format!("      last run {}: {}\n", crate::history::ago(at), crate::tools::clip(r.lines().next().unwrap_or(""), 110)));
            }
        }
    }
    s.push_str(
        "\n  /schedule add daily 09:00 <task>      also: weekdays 09:00, every 2h, every 30m, once 18:30, once 2026-12-01 18:30\n  /schedule run <number>                start one now   ·   /schedule remove <number>\n  /schedule open <number>               see a task's latest run, step by step\nA task runs in this folder, in the mode that is on when you add it. Nobody is there to answer questions, so steps that would need your OK are refused: switch mode first (shift+tab) if it has to change files or run commands. Each run uses your plan like any task. A run is kept with its task, not among your conversations. They run while LS Code's background service is up, which it stays while there are scheduled tasks; after a restart of the computer, open lscode once.",
    );
    s
}

/// The list as the model is shown it.
pub fn list_for_model() -> String {
    let jobs = load();
    if jobs.is_empty() {
        return "No scheduled tasks.".to_string();
    }
    jobs.iter()
        .enumerate()
        .map(|(i, j)| {
            let last = match (&j.last_run, &j.last_result) {
                (Some(at), Some(r)) => format!(" | last run {}: {}", crate::history::ago(*at), crate::tools::clip(r.lines().next().unwrap_or(""), 160)),
                _ => String::new(),
            };
            format!("{}. {} | folder {} | mode {} | {}{last}", i + 1, describe_when(&j.when), j.folder, j.mode.label(), crate::tools::clip(&j.task, 300))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a task created in this mode can do when it runs, in a sentence for the user.
pub fn caution(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Full => "It runs with full access: it can change files and run commands without asking.",
        PermissionMode::AutoEdit => "It can change files in this project; commands it would have to ask about are refused.",
        PermissionMode::Plan => "It runs in plan mode: it only reads and reports.",
        PermissionMode::Ask => "It runs in ask mode, so file changes and commands are refused (nobody is there to say yes). It can still read, search and report. Switch mode with shift+tab and add it again if it should do more.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(when: When, created: u64, last_run: Option<u64>) -> Job {
        Job { id: "a".into(), when, folder: ".".into(), task: "t".into(), mode: PermissionMode::Ask, created, last_run, last_result: None, running: false }
    }

    #[test]
    fn timings_are_read_and_written_back() {
        assert_eq!(parse_when(&["every", "2h", "check"]).unwrap(), (When::Every { minutes: 120 }, 2));
        assert_eq!(parse_when(&["every", "30m"]).unwrap().0, When::Every { minutes: 30 });
        assert_eq!(parse_when(&["weekdays", "9:05"]).unwrap().0, When::Daily { hour: 9, minute: 5, weekdays_only: true });
        assert!(parse_when(&["every", "1m"]).is_err() && parse_when(&["daily", "25:00"]).is_err() && parse_when(&["sometimes", "x"]).is_err() && parse_when(&["daily"]).is_err());
        // Multi-byte UTF-8 units must return an error cleanly instead of panicking on byte boundary.
        assert!(parse_when(&["every", "5分"]).is_err());
        assert!(parse_when(&["every", "5é"]).is_err());
        assert!(parse_when(&["every", ""]).is_err());
        assert_eq!(describe_when(&When::Every { minutes: 120 }), "every 2h");
        assert_eq!(describe_when(&When::Daily { hour: 9, minute: 5, weekdays_only: false }), "daily 09:05");
        // "once" with a time alone is the next time the clock shows it; with a date it is that day.
        let noon = Local.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).single().unwrap().timestamp() as u64;
        assert_eq!(parse_when_at(&["once", "12:30", "do", "it"], noon).unwrap(), (When::Once { at: noon + 1800 }, 2));
        assert_eq!(parse_when_at(&["once", "11:00"], noon).unwrap().0, When::Once { at: noon + 23 * 3600 });
        assert_eq!(parse_when_at(&["once", "2026-11-19", "12:00", "x"], noon).unwrap(), (When::Once { at: noon + 24 * 3600 }, 3));
        assert!(parse_when_at(&["once", "2026-11-17", "12:00"], noon).unwrap_err().contains("passed"));
        assert!(parse_when_at(&["once", "2029-01-01", "12:00"], noon).is_err() && parse_when_at(&["once", "2026-11-19"], noon).is_err() && parse_when_at(&["once", "soon"], noon).is_err());
        assert_eq!(describe_when(&When::Once { at: noon }), "once 2026-11-18 12:00");
    }

    #[test]
    fn jobs_come_due_once_per_slot() {
        let every = When::Every { minutes: 10 };
        assert!(!due(&job(every.clone(), 1000, None), 1000 + 599));
        assert!(due(&job(every.clone(), 1000, None), 1000 + 600));
        assert!(!due(&job(every, 1000, Some(5000)), 5000 + 30));

        // 12:00 local time on a fixed day, built from the local clock so the test holds in any timezone.
        let noon = Local.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).single().unwrap().timestamp() as u64;
        let daily = When::Daily { hour: 12, minute: 0, weekdays_only: false };
        assert!(!due(&job(daily.clone(), noon - 7200, None), noon - 60), "not before its time");
        assert!(due(&job(daily.clone(), noon - 7200, None), noon + 30), "at its time");
        assert!(!due(&job(daily.clone(), noon - 7200, Some(noon + 30)), noon + 90), "only once");
        assert!(!due(&job(daily.clone(), noon + 600, None), noon + 900), "a job made after today's time waits for tomorrow");
        assert!(!due(&job(daily, noon - 7200, None), noon + 2 * 3600), "a slot missed by hours is skipped");
        // A one-time task runs once at its moment, and is not run late.
        let once = When::Once { at: noon };
        assert!(!due(&job(once.clone(), noon - 7200, None), noon - 1) && due(&job(once.clone(), noon - 7200, None), noon + 20));
        assert!(!due(&job(once.clone(), noon - 7200, Some(noon + 20)), noon + 40), "only once");
        assert!(!due(&job(once.clone(), noon - 7200, None), noon + 2 * 3600) && missed(&job(once.clone(), noon - 7200, None), noon + 2 * 3600));
        assert!(!missed(&job(once.clone(), noon - 7200, None), noon + 60) && !missed(&job(once.clone(), noon - 7200, Some(noon)), noon + 2 * 3600));
        assert!(stale(&job(once.clone(), 0, Some(noon)), noon + KEEP_DONE) && !stale(&job(once, 0, Some(noon)), noon + 3600));
        assert!(!stale(&job(When::Every { minutes: 10 }, 0, Some(noon)), noon + 10 * KEEP_DONE), "only one-time tasks are taken off");
        // 2026-11-21 is a Saturday.
        let saturday = Local.with_ymd_and_hms(2026, 11, 21, 12, 0, 30).single().unwrap().timestamp() as u64;
        assert!(!due(&job(When::Daily { hour: 12, minute: 0, weekdays_only: true }, 0, None), saturday));
    }
}
