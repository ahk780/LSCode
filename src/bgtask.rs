//! Background tasks: work handed to the background service from the command line, with nobody
//! watching it. It goes on when the window or the terminal that started it closes, how it stands is
//! kept on disk, and when the service itself ends unexpectedly the next one carries it on.
//! (Not to be confused with `background`, the shell tool's background jobs inside one session.)
//!
//! ```text
//! lscode bg start [--goal] [--cwd DIR] [--model M] [--mode MODE] [--budget USD] [--hours H] TASK
//! lscode bg list | pause ID | resume ID | stop ID
//! ```
//!
//! Each task is one file, `background/<id>.json` in the LS Code home. A task's work is an ordinary
//! session of the service: the window lists it with the user's conversations, and `lscode attach`
//! shows it live. Only the service that holds `background/runner.lock` runs tasks, so two services
//! never work on the same one; the operating system lets go of that lock when the service ends,
//! however it ends, and the next service takes every task that was running back from its saved
//! conversation (at most [`MAX_RECOVERIES`] times, so a task that keeps bringing the service down
//! is left for the user to look at).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::{Session, Sessions};
use crate::settings::{PermissionMode, Settings, home_dir};

/// How many times a task is carried on by itself after the service that ran it ended unexpectedly.
pub const MAX_RECOVERIES: u32 = 3;
/// A goal taken back from disk may have nothing left to resume (it had not been saved yet). If no
/// turn has begun this long after it was told to go on, it is started again from its own words.
const START_GRACE: Duration = Duration::from_secs(20);

/// What a task is told when it is carried on after an interruption or a pause.
pub const CONTINUE: &str = "Carry on with the task from where it stopped. It was interrupted: first check what is already done (files, test results) so that nothing is done twice, then finish what is left.";

/// This service among all that ever ran tasks: its process number and a random part, so that a new
/// service that happens to get the number of a dead one is still not taken for it.
static ME: LazyLock<String> = LazyLock::new(|| format!("{}-{}", std::process::id(), &uuid::Uuid::new_v4().simple().to_string()[..8]));
/// Set once this service holds the runner lock and has taken over the tasks of the one before.
static RUNNER: AtomicBool = AtomicBool::new(false);
/// One change to a task's file at a time in this process.
static EDIT: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    /// Told to pause; the turn that is running is being stopped.
    Pausing,
    Paused,
    /// Told to stop (by the user, or by its time limit); the turn that is running is being stopped.
    Stopping,
    Stopped,
    Done,
    Failed,
    /// The service ended unexpectedly too often while running it, or it could not be carried on:
    /// it waits for the user (`lscode bg resume ID`).
    Interrupted,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Pausing => "pausing",
            State::Paused => "paused",
            State::Stopping => "stopping",
            State::Stopped => "stopped",
            State::Done => "done",
            State::Failed => "failed",
            State::Interrupted => "interrupted",
        }
    }
}

/// What the user asked for, as given to `lscode bg start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Start {
    pub cwd: PathBuf,
    pub task: String,
    /// Work until an independent judge confirms it is finished (goal mode).
    #[serde(default)]
    pub goal: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<PermissionMode>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Stop when the task has cost this much (USD).
    #[serde(default)]
    pub budget: Option<f64>,
    /// Stop after this many hours.
    #[serde(default)]
    pub hours: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    #[serde(flatten)]
    pub start: Start,
    pub state: State,
    /// How it came to be in its state, in words for the user.
    #[serde(default)]
    pub note: String,
    pub created: u64,
    pub updated: u64,
    /// When its time is up (seconds since 1970).
    #[serde(default)]
    pub deadline: Option<u64>,
    /// The service that runs it ([`ME`] of that service).
    #[serde(default)]
    pub owner: String,
    /// Its session in that service (`lscode attach <live>`).
    #[serde(default)]
    pub live: String,
    /// Its saved conversation, from which it is carried on.
    #[serde(default)]
    pub saved: String,
    #[serde(default)]
    pub recoveries: u32,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub cost_usd: f64,
    /// A turn is running now.
    #[serde(default)]
    pub busy: bool,
    /// It waits for the user: a permission or a question (`lscode attach <live>` to answer).
    #[serde(default)]
    pub waiting: bool,
}

fn dir() -> PathBuf {
    home_dir().join("background")
}

/// A task's id: "bg" and eight lowercase hexadecimal digits. Anything else names no task (and no file).
pub fn valid_id(id: &str) -> bool {
    id.len() == 10 && id.starts_with("bg") && id[2..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn path(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

pub fn load(id: &str) -> Option<Task> {
    if !valid_id(id) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path(id)).ok()?).ok()
}

/// Every task, newest first.
pub fn all() -> Vec<Task> {
    let mut out: Vec<Task> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let id = name.strip_suffix(".json")?;
            load(id)
        })
        .collect();
    out.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
    out
}

fn save(t: &Task) -> std::io::Result<()> {
    std::fs::create_dir_all(dir())?;
    // Written whole and then put in place, so a reader never sees half a file.
    let tmp = dir().join(format!("{}.json.{}.tmp", t.id, std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(t).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path(&t.id))
}

/// Reads a task, changes it and writes it back.
fn change(id: &str, f: impl FnOnce(&mut Task)) -> Option<Task> {
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = load(id)?;
    f(&mut t);
    t.updated = crate::history::now();
    save(&t).ok()?;
    Some(t)
}

/// What a service that has just taken over the tasks does with one of them.
#[derive(Debug, PartialEq)]
enum Plan {
    Leave,
    /// It was on its way to this state when its service ended: it is in it now.
    Settle(State, &'static str),
    /// It was running: it is carried on from its saved conversation.
    Revive,
}

fn plan_for(t: &Task, me: &str) -> Plan {
    if t.owner == me {
        return Plan::Leave;
    }
    match t.state {
        State::Running if t.recoveries >= MAX_RECOVERIES => Plan::Settle(State::Interrupted, TOO_OFTEN),
        State::Running => Plan::Revive,
        State::Pausing => Plan::Settle(State::Paused, "Paused (the background service ended while it was pausing)."),
        State::Stopping => Plan::Settle(State::Stopped, "Stopped (the background service ended while it was stopping)."),
        _ => Plan::Leave,
    }
}

impl State {
    /// Work is under way or being brought to a stop: a service follows it.
    fn active(self) -> bool {
        matches!(self, State::Running | State::Pausing | State::Stopping)
    }
}

/// How a task stands after one of its turns ended, and what to say about it ("" keeps the note).
fn after_turn(state: State, end: TurnEnd, goal: bool, judge: Option<bool>, problem: &str, id: &str) -> (State, String) {
    match state {
        State::Pausing => (State::Paused, format!("Paused. Carry on with: lscode bg resume {id}")),
        // The note says who stopped it (the user, or its time limit).
        State::Stopping => (State::Stopped, String::new()),
        State::Running => match end {
            TurnEnd::Done if goal && judge == Some(false) => (State::Failed, format!("The judge did not approve the work. {problem}").trim().to_string()),
            TurnEnd::Done => (State::Done, "Finished.".to_string()),
            TurnEnd::Cancelled => (State::Paused, format!("Stopped from a window or a terminal. Carry on with: lscode bg resume {id}")),
            TurnEnd::BudgetReached => (State::Stopped, "Stopped at its budget.".to_string()),
            TurnEnd::Failed => (State::Failed, format!("Did not finish. {problem}").trim().to_string()),
        },
        // Settled already by something else (the service being stopped, a pause between turns):
        // it stays as it is.
        settled => (settled, String::new()),
    }
}

fn check(start: &Start) -> Result<(), String> {
    if start.task.trim().is_empty() {
        return Err("Say what the task is.".to_string());
    }
    if !start.cwd.is_dir() {
        return Err(format!("The folder {} is not there.", start.cwd.display()));
    }
    if start.budget.is_some_and(|b| !b.is_finite() || b <= 0.0) {
        return Err("The budget must be a positive number of dollars.".to_string());
    }
    if start.hours.is_some_and(|h| !h.is_finite() || h <= 0.0 || h > 24.0 * 365.0) {
        return Err("The time limit must be a positive number of hours.".to_string());
    }
    Ok(())
}

/// A new session of this service for a task, with the user's usual settings and what they gave.
async fn open(sessions: &Sessions, start: &Start) -> anyhow::Result<Arc<Session>> {
    let mut settings = Settings::for_new_session();
    if let Some(m) = start.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        settings.model_main = Some(m.to_string());
    }
    if let Some(mode) = start.mode {
        settings.permission_mode = mode;
    }
    if let Some(e) = start.effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        settings.effort = Some(e.to_string());
    }
    if let Some(b) = start.budget {
        settings.task_budget_usd = Some(b);
    }
    crate::daemon::new_session(sessions, start.cwd.clone(), settings).await
}

fn go_command(start: &Start, fresh: bool) -> Command {
    match (start.goal, fresh) {
        (true, true) => Command::GoalStart { text: start.task.clone(), rounds: None },
        (true, false) => Command::GoalResume,
        (false, true) => Command::Submit(start.task.clone()),
        (false, false) => Command::Submit(CONTINUE.to_string()),
    }
}

/// Follows a task's session and writes down how the task stands, until it is finished or paused.
/// When the session's engine ends without finishing its turn, the task is carried on in a new one.
fn watch(sessions: Sessions, s: Arc<Session>, id: String, goal: bool) {
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    s.shared.lock().unwrap().subs.push(tx);
    tokio::spawn(async move {
        let mut judge: Option<bool> = None;
        let mut problem = String::new();
        let mut saved = String::new();
        let mut cost = -1.0f64;
        let mut look = tokio::time::interval(Duration::from_secs(5));
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let ev = tokio::select! {
                ev = rx.recv() => match ev {
                    Some((_, ev)) => ev,
                    None => break,
                },
                _ = look.tick() => {
                    let Some(t) = load(&id) else { break };
                    // Settled another way (paused or stopped between turns), or carried on elsewhere.
                    if !t.state.active() || t.live != s.id || t.owner != *ME {
                        break;
                    }
                    // Its engine is gone and the turn never finished.
                    if s.shared.lock().unwrap().ended {
                        if t.state == State::Running {
                            recover(&sessions, &t, &format!("Carried on by itself after its session ended unexpectedly ({} of {MAX_RECOVERIES}).", t.recoveries + 1)).await;
                        } else {
                            settle(&t.id, if t.state == State::Pausing { State::Paused } else { State::Stopped }, "");
                        }
                        break;
                    }
                    continue;
                }
            };
            match ev.as_ref() {
                Event::TurnStarted => {
                    judge = None;
                    problem.clear();
                    change(&id, |t| {
                        t.turns += 1;
                        t.busy = true;
                        t.waiting = false;
                    });
                }
                // The user asked for this goal and nobody is here to agree to its finish line, so it
                // is agreed to; it is shown in the conversation like every other step.
                Event::GoalReview { id: ask, .. } => {
                    s.shared.lock().unwrap().pending = None;
                    s.handle.send(Command::Permission { id: *ask, decision: Decision::Once });
                }
                // What its mode does not allow waits for the user, who can answer from the window or
                // from `lscode attach`.
                Event::PermissionNeeded { .. } | Event::Question { .. } => {
                    change(&id, |t| t.waiting = true);
                }
                Event::PermissionOver { .. } => {
                    change(&id, |t| t.waiting = false);
                }
                Event::Judge { approved, text, .. } => {
                    judge = Some(*approved);
                    if !approved {
                        problem = crate::tools::clip(text, 300);
                    }
                }
                Event::Error(e) => problem = crate::tools::clip(e, 300),
                Event::State(st) if !st.session.is_empty() && st.session != saved => {
                    saved = st.session.clone();
                    let v = saved.clone();
                    change(&id, |t| t.saved = v);
                }
                Event::Usage(u) if (u.value_usd - cost).abs() > 1e-6 => {
                    cost = u.value_usd;
                    change(&id, |t| t.cost_usd = cost);
                }
                Event::TurnFinished(end) => {
                    let Some(t) = change(&id, |t| {
                        let (state, note) = after_turn(t.state, *end, goal, judge, &problem, &t.id);
                        t.state = state;
                        if !note.is_empty() {
                            t.note = note;
                        }
                        t.busy = false;
                        t.waiting = false;
                    }) else {
                        break;
                    };
                    if t.state != State::Running {
                        break;
                    }
                }
                _ => {}
            }
        }
        // Nobody follows the session any more: the service lets it go in time, like any other.
    });
}

/// Tells a task to go on in a session (a new one, or the one it paused in) and follows it.
fn go(sessions: &Sessions, s: &Arc<Session>, t: &Task, fresh: bool) {
    watch(sessions.clone(), s.clone(), t.id.clone(), t.start.goal);
    s.handle.send(go_command(&t.start, fresh));
    if t.start.goal && !fresh {
        let (s, id, turns, text) = (s.clone(), t.id.clone(), t.turns, t.start.task.clone());
        tokio::spawn(async move {
            tokio::time::sleep(START_GRACE).await;
            let idle = {
                let sh = s.shared.lock().unwrap();
                !sh.busy && sh.pending.is_none() && !sh.ended
            };
            if idle && load(&id).is_some_and(|t| t.state == State::Running && t.live == s.id && t.turns == turns) {
                s.handle.send(Command::GoalStart { text, rounds: None });
            }
        });
    }
}

/// Carries a task on in a new session of this service, from its saved conversation when there is one.
async fn revive(sessions: &Sessions, t: &Task, why: &str, counted: bool) -> Result<Task, String> {
    check(&t.start)?;
    let s = open(sessions, &t.start).await.map_err(|e| e.to_string())?;
    let saved_ok = !t.saved.is_empty() && {
        let (d, id) = (crate::history::sessions_dir(), t.saved.clone());
        tokio::task::spawn_blocking(move || crate::history::load_in(&d, &id).is_ok()).await.unwrap_or(false)
    };
    let t = change(&t.id, |t| {
        t.state = State::Running;
        t.note = why.to_string();
        t.owner = ME.clone();
        t.live = s.id.clone();
        t.busy = false;
        t.waiting = false;
        if counted {
            t.recoveries += 1;
        }
    })
    .ok_or("its record could not be written")?;
    if saved_ok {
        s.handle.send(Command::Resume(t.saved.clone()));
    }
    go(sessions, &s, &t, !saved_ok);
    Ok(t)
}

/// Puts a task in a state that needs no service ("" keeps the note).
fn settle(id: &str, state: State, note: &str) {
    change(id, |t| {
        t.state = state;
        if !note.is_empty() {
            t.note = note.replace("<id>", &t.id);
        }
        t.busy = false;
        t.waiting = false;
    });
}

/// Carries on a task whose work ended unexpectedly, unless that happened too often already.
async fn recover(sessions: &Sessions, t: &Task, why: &str) {
    if t.recoveries >= MAX_RECOVERIES {
        return settle(&t.id, State::Interrupted, TOO_OFTEN);
    }
    if let Err(e) = revive(sessions, t, why, true).await {
        settle(&t.id, State::Interrupted, &format!("Could not be carried on: {e}. Try: lscode bg resume <id>"));
    }
}

const TOO_OFTEN: &str = "Its work ended unexpectedly more often than it is carried on by itself. Look at it, then: lscode bg resume <id>";

/// The user stopped the background service (`lscode daemon stop`): what it was working on is
/// paused, to be carried on when they say so, not by the next service by itself.
pub fn service_stopping() {
    for t in all() {
        if t.owner != *ME {
            continue;
        }
        match t.state {
            State::Running | State::Pausing => settle(&t.id, State::Paused, "Paused: the background service was stopped. Carry on with: lscode bg resume <id>"),
            State::Stopping => settle(&t.id, State::Stopped, ""),
            _ => {}
        }
    }
}

fn live(sessions: &Sessions, t: &Task) -> Option<Arc<Session>> {
    if t.owner != *ME || t.live.is_empty() {
        return None;
    }
    sessions.lock().unwrap().get(&t.live).cloned()
}

async fn start(sessions: &Sessions, start: Start) -> Result<Task, String> {
    check(&start)?;
    let s = open(sessions, &start).await.map_err(|e| format!("The background service could not open a session: {e}"))?;
    let now = crate::history::now();
    let id = format!("bg{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let t = Task {
        id,
        deadline: start.hours.map(|h| now + (h * 3600.0).round() as u64),
        start,
        state: State::Running,
        note: "Started.".to_string(),
        created: now,
        updated: now,
        owner: ME.clone(),
        live: s.id.clone(),
        saved: String::new(),
        recoveries: 0,
        turns: 0,
        cost_usd: 0.0,
        busy: false,
        waiting: false,
    };
    {
        let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
        save(&t).map_err(|e| format!("The task could not be written down: {e}"))?;
    }
    go(sessions, &s, &t, true);
    Ok(t)
}

fn pause(sessions: &Sessions, id: &str) -> Result<Task, String> {
    let t = load(id).ok_or_else(|| format!("There is no background task {id}. See: lscode bg list"))?;
    if t.state != State::Running {
        return Err(format!("Task {id} is {}, not running.", t.state.word()));
    }
    match live(sessions, &t) {
        Some(s) if s.shared.lock().unwrap().busy => {
            let t = change(id, |t| {
                t.state = State::Pausing;
                t.note = "Pausing: the step under way is being stopped.".to_string();
            })
            .ok_or("its record could not be written")?;
            s.handle.cancel();
            Ok(t)
        }
        _ => change(id, |t| {
            t.state = State::Paused;
            t.note = format!("Paused. Carry on with: lscode bg resume {id}");
        })
        .ok_or_else(|| "its record could not be written".to_string()),
    }
}

fn stop(sessions: &Sessions, id: &str, why: &str) -> Result<Task, String> {
    let t = load(id).ok_or_else(|| format!("There is no background task {id}. See: lscode bg list"))?;
    if matches!(t.state, State::Stopped | State::Done) {
        return Err(format!("Task {id} is {} already.", t.state.word()));
    }
    match live(sessions, &t) {
        Some(s) if s.shared.lock().unwrap().busy => {
            let t = change(id, |t| {
                t.state = State::Stopping;
                t.note = why.to_string();
            })
            .ok_or("its record could not be written")?;
            s.handle.cancel();
            Ok(t)
        }
        _ => change(id, |t| {
            t.state = State::Stopped;
            t.note = why.to_string();
            t.busy = false;
            t.waiting = false;
        })
        .ok_or_else(|| "its record could not be written".to_string()),
    }
}

async fn resume(sessions: &Sessions, id: &str) -> Result<Task, String> {
    let t = load(id).ok_or_else(|| format!("There is no background task {id}. See: lscode bg list"))?;
    match t.state {
        State::Running | State::Pausing | State::Stopping => return Err(format!("Task {id} is {}.", t.state.word())),
        State::Done => return Err(format!("Task {id} is done. Start a new one for more work.")),
        State::Paused | State::Stopped | State::Failed | State::Interrupted => {}
    }
    // Its time limit counts again from now.
    let deadline = t.start.hours.map(|h| crate::history::now() + (h * 3600.0).round() as u64);
    let t = change(id, |t| t.deadline = deadline).unwrap_or(t);
    let idle = |s: &Arc<Session>| {
        let sh = s.shared.lock().unwrap();
        !sh.busy && !sh.ended
    };
    if let Some(s) = live(sessions, &t).filter(idle) {
        let t = change(id, |t| {
            t.state = State::Running;
            t.note = "Carried on.".to_string();
        })
        .ok_or("its record could not be written")?;
        go(sessions, &s, &t, false);
        return Ok(t);
    }
    revive(sessions, &t, "Carried on.", false).await
}

/// Stops the tasks of this service whose time is up.
fn enforce_deadlines(sessions: &Sessions) {
    let now = crate::history::now();
    for t in all() {
        if t.owner == *ME && t.state == State::Running && t.deadline.is_some_and(|d| now >= d) {
            let hours = t.start.hours.unwrap_or(0.0);
            let _ = stop(sessions, &t.id, &format!("Stopped: its time limit of {hours} h was reached."));
        }
    }
}

fn take_runner_lock() -> Option<std::fs::File> {
    std::fs::create_dir_all(dir()).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir().join("runner.lock")).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// Runs for the life of the service: waits until it is the one that runs background tasks, takes
/// over the tasks of the service before it, and stops tasks whose time is up.
pub async fn run(sessions: Sessions) {
    let _held = loop {
        if let Some(f) = tokio::task::spawn_blocking(take_runner_lock).await.ok().flatten() {
            break f;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    for t in all() {
        match plan_for(&t, &ME) {
            Plan::Leave => {}
            Plan::Settle(state, note) => settle(&t.id, state, note),
            Plan::Revive => recover(&sessions, &t, &format!("Carried on by itself after the background service ended unexpectedly ({} of {MAX_RECOVERIES}).", t.recoveries + 1)).await,
        }
    }
    RUNNER.store(true, Ordering::SeqCst);
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        enforce_deadlines(&sessions);
    }
}

/// Whether this service runs background tasks (it holds the runner lock and took over).
pub fn is_runner() -> bool {
    RUNNER.load(Ordering::SeqCst)
}

/// An action asked of the service by `lscode bg`. `own` says the asker is LS Code itself: only it may
/// start work or carry it on; anyone who can reach the service may look, pause or stop.
pub async fn act(sessions: &Sessions, action: &str, payload: Value, own: bool) -> Result<Value, String> {
    // A service that has just started takes over the tasks of the one before first, so that what it
    // says (also in the list: which session a task carried on in, and why) is how things stand now.
    for _ in 0..50 {
        if is_runner() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let given = payload.get("id").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
    let id = || -> Result<String, String> {
        if valid_id(&given) { Ok(given.clone()) } else { Err("Give the id of a background task (it starts with bg). See: lscode bg list".to_string()) }
    };
    if action != "list" && !is_runner() {
        return Err("Another copy of the background service runs the background tasks right now. Try again in a moment.".to_string());
    }
    let t = match action {
        "list" => {
            let mut list = all();
            for t in &mut list {
                if let Some(s) = live(sessions, t) {
                    let sh = s.shared.lock().unwrap();
                    t.busy = sh.busy;
                    t.waiting = sh.pending.is_some();
                }
            }
            return Ok(json!(list));
        }
        "start" | "resume" if !own => return Err("Not done: only LS Code itself may start background work or carry it on.".to_string()),
        "start" => start(sessions, serde_json::from_value(payload).map_err(|e| format!("The task could not be read: {e}"))?).await?,
        "resume" => resume(sessions, &id()?).await?,
        "pause" => pause(sessions, &id()?)?,
        "stop" => stop(sessions, &id()?, "Stopped by you.")?,
        other => return Err(format!("The background service does not know \"{other}\".")),
    };
    Ok(json!(t))
}

/// One entry per task, for a terminal.
pub fn describe(list: &[Task]) -> String {
    if list.is_empty() {
        return "No background tasks. Start one with: lscode bg start \"what to do\"".to_string();
    }
    let mut out = String::new();
    for t in list {
        let state = if t.state == State::Running && t.waiting { "waiting for you" } else { t.state.word() };
        out.push_str(&format!(
            "{}  {:<15} {}  {}\n    {}{}{}\n",
            t.id,
            state,
            crate::history::ago(t.updated),
            crate::tools::clip(t.start.task.lines().next().unwrap_or(""), 70),
            t.start.cwd.display(),
            if t.cost_usd > 0.0 { format!(" · ${:.2}", t.cost_usd) } else { String::new() },
            if t.live.is_empty() || matches!(t.state, State::Done | State::Stopped | State::Failed) { String::new() } else { format!(" · watch: lscode attach {}", t.live) },
        ));
        if !t.note.is_empty() {
            out.push_str(&format!("    {}\n", crate::tools::clip(&t.note, 200)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(state: State, owner: &str, recoveries: u32) -> Task {
        Task {
            id: "bg0123abcd".into(),
            start: Start { cwd: std::env::temp_dir(), task: "make the tests pass".into(), ..Default::default() },
            state,
            note: String::new(),
            created: 1,
            updated: 1,
            deadline: None,
            owner: owner.into(),
            live: "abcd1234".into(),
            saved: String::new(),
            recoveries,
            turns: 0,
            cost_usd: 0.0,
            busy: false,
            waiting: false,
        }
    }

    #[test]
    fn a_new_service_carries_on_only_what_was_running_under_another_and_not_forever() {
        assert_eq!(plan_for(&task(State::Running, "1-aaaa", 0), "2-bbbb"), Plan::Revive);
        assert_eq!(plan_for(&task(State::Running, "1-aaaa", MAX_RECOVERIES - 1), "2-bbbb"), Plan::Revive);
        assert!(matches!(plan_for(&task(State::Running, "1-aaaa", MAX_RECOVERIES), "2-bbbb"), Plan::Settle(State::Interrupted, _)));
        // Its own tasks, and tasks that were not running, are left as they are.
        assert_eq!(plan_for(&task(State::Running, "2-bbbb", 0), "2-bbbb"), Plan::Leave);
        for s in [State::Paused, State::Stopped, State::Done, State::Failed, State::Interrupted] {
            assert_eq!(plan_for(&task(s, "1-aaaa", 0), "2-bbbb"), Plan::Leave, "{s:?}");
        }
        // What was on its way to a pause or a stop gets there.
        assert!(matches!(plan_for(&task(State::Pausing, "1-aaaa", 0), "2-bbbb"), Plan::Settle(State::Paused, _)));
        assert!(matches!(plan_for(&task(State::Stopping, "1-aaaa", 0), "2-bbbb"), Plan::Settle(State::Stopped, _)));
        // The same process number with another random part is another service.
        assert_eq!(plan_for(&task(State::Running, "7-aaaa", 0), "7-bbbb"), Plan::Revive);
    }

    #[test]
    fn how_a_task_stands_after_a_turn() {
        let id = "bg0123abcd";
        assert_eq!(after_turn(State::Running, TurnEnd::Done, false, None, "", id).0, State::Done);
        assert_eq!(after_turn(State::Running, TurnEnd::Failed, false, None, "boom", id), (State::Failed, "Did not finish. boom".to_string()));
        assert_eq!(after_turn(State::Running, TurnEnd::BudgetReached, false, None, "", id).0, State::Stopped);
        // Stopped from a window: paused, to be carried on.
        assert_eq!(after_turn(State::Running, TurnEnd::Cancelled, false, None, "", id).0, State::Paused);
        // A goal is done only when the judge did not refuse it.
        assert_eq!(after_turn(State::Running, TurnEnd::Done, true, Some(true), "", id).0, State::Done);
        assert_eq!(after_turn(State::Running, TurnEnd::Done, true, Some(false), "tests fail", id).0, State::Failed);
        // A pause or a stop that was asked for wins over how the turn ended.
        assert_eq!(after_turn(State::Pausing, TurnEnd::Cancelled, false, None, "", id).0, State::Paused);
        assert_eq!(after_turn(State::Stopping, TurnEnd::Cancelled, false, None, "", id), (State::Stopped, String::new()));
        assert_eq!(after_turn(State::Stopping, TurnEnd::Done, false, None, "", id).0, State::Stopped);
        // Settled already by something else (the service being stopped): a late end of a turn changes nothing.
        assert_eq!(after_turn(State::Paused, TurnEnd::Cancelled, false, None, "", id), (State::Paused, String::new()));
        assert_eq!(after_turn(State::Stopped, TurnEnd::Done, false, None, "", id), (State::Stopped, String::new()));
    }

    #[test]
    fn only_a_task_id_names_a_file() {
        assert!(valid_id("bg0123abcd"));
        for bad in ["", "bg", "bg0123abc", "bg0123abcde", "bg0123ABCD", "xx0123abcd", "bg../../x", "bg0123abc/", "bg0123abcg"] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(load("bg../../settings").is_none());
    }

    #[test]
    fn a_task_is_kept_on_disk_and_read_back_whole() {
        let home = std::env::temp_dir().join(format!("lscode-bg-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        struct Back(PathBuf);
        impl Drop for Back {
            fn drop(&mut self) {
                crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _back = Back(home.clone());
        let mut t = task(State::Running, "1-aaaa", 1);
        t.start.goal = true;
        t.start.mode = Some(PermissionMode::AutoEdit);
        t.start.budget = Some(2.5);
        t.deadline = Some(99);
        save(&t).unwrap();
        let back = load(&t.id).unwrap();
        assert_eq!(
            (back.state, back.start.goal, back.start.mode, back.start.budget, back.deadline, back.recoveries),
            (State::Running, true, Some(PermissionMode::AutoEdit), Some(2.5), Some(99), 1)
        );
        let changed = change(&t.id, |t| t.state = State::Paused).unwrap();
        assert_eq!(changed.state, State::Paused);
        assert!(changed.updated > 1);
        assert_eq!(all().len(), 1);
        // No temporary file is left behind.
        let names: Vec<String> = std::fs::read_dir(home.join("background")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["bg0123abcd.json".to_string()]);
        // A second service cannot take the runner lock while the first holds it.
        let first = take_runner_lock().expect("the first service takes the lock");
        assert!(take_runner_lock().is_none(), "a second service must not run the same tasks");
        drop(first);
        assert!(take_runner_lock().is_some(), "the lock is free again once its holder let go");
    }

    #[test]
    fn a_task_that_cannot_run_is_refused_before_anything_starts() {
        let dir = std::env::temp_dir();
        assert!(check(&Start { cwd: dir.clone(), task: "  ".into(), ..Default::default() }).is_err());
        assert!(check(&Start { cwd: dir.join("no-such-folder-xyz-123"), task: "x".into(), ..Default::default() }).is_err());
        assert!(check(&Start { cwd: dir.clone(), task: "x".into(), budget: Some(0.0), ..Default::default() }).is_err());
        assert!(check(&Start { cwd: dir.clone(), task: "x".into(), hours: Some(f64::NAN), ..Default::default() }).is_err());
        assert!(check(&Start { cwd: dir, task: "x".into(), budget: Some(1.0), hours: Some(0.5), ..Default::default() }).is_ok());
    }
}
