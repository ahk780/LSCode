//! The background service that keeps sessions alive when no terminal is attached.
//!
//! `lscode` starts it on first use and talks to it over a local connection (127.0.0.1 plus a secret
//! token only this user can read). Each session's engine lives here, so closing the terminal does
//! not stop a running task; `lscode attach` shows it again, replaying what happened meanwhile.
//!
//! Lines of JSON go both ways: the first line from a client says who it is and what it wants
//! ([`First`]), then the client sends [`ToDaemon`] and receives [`ToClient`].
//!
//! The service outlives the windows that use it, so an update does not reach it by restarting
//! LS Code. It looks for itself: when another copy of the program lies where it was started from,
//! it starts nothing new, lets what is running come to its end, brings the new copy up and tells
//! the windows attached to it to carry on there ([`hand_over_when_replaced`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

use crate::agent::{self, Command, EngineConfig, EngineHandle, Event};
use crate::api::VERSION;
use crate::settings::{Settings, ensure_home, home_dir};
use crate::sound::Cue;

/// Events kept per session for replay. Streaming text is merged, so this is many screens of history.
const MAX_LOG: usize = 6000;
/// A session nobody is attached to and that is doing nothing is dropped after this long.
const IDLE_SESSION: Duration = Duration::from_secs(24 * 3600);
/// With no sessions and no clients, the service exits after this long.
const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);
/// How often the service looks whether another copy of the program has been installed.
const LOOK_FOR_COPY: Duration = Duration::from_secs(10);
/// How long a new copy is given to come up and answer before the old one carries on instead.
const NEW_COPY_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Hello {
    /// Start a session in this folder and attach to it.
    New { cwd: PathBuf, settings: Settings },
    /// Attach to a session; None = the user's own session used most recently (see `pick_attach_target`).
    Attach { session: Option<String> },
    List,
    Ping,
    Stop,
    /// Turn remote control on or off (None just asks), and report its state.
    Remote { enabled: Option<bool> },
    /// Switch a crew on or off. The service keeps every crew's switch (see `crew`); `by` is who
    /// asks, in `crew::Who`'s words. That it is the user's own hand is believed of LS Code only.
    Crew { crew: String, on: bool, by: String },
    /// Control live messaging channels (WhatsApp QR/pairing, outbound send, reload, status).
    Channel { action: String, payload: serde_json::Value },
    /// Background tasks (`lscode bg`): list, start, pause, resume, stop. See `bgtask`.
    Background { action: String, payload: serde_json::Value },
    /// Jarvis Voice Assistant RPC (inspect/steer/open/stop/approve live sessions & Crews).
    Voice { action: String, payload: serde_json::Value },
    /// Detailed status of the running service and anything holding handover (sessions, jobs, timers, clients).
    Status,
    /// Cancel active work in a specific session (and optionally end/close the session).
    CancelSession {
        id: String,
        #[serde(default)]
        end: bool,
    },
    /// Sign-in or sign-out happened in another process: drop cached auth/startup and refresh live sessions.
    AuthChanged,
}

#[derive(Debug, Serialize, Deserialize)]
struct First {
    token: String,
    version: String,
    /// Which copy of the program the client is (see `copy`). Empty from clients that do not say.
    #[serde(default)]
    build: String,
    /// The client carries on by itself when the service hands over to a new copy ([`ToClient::Moved`]).
    #[serde(default)]
    follows: bool,
    #[serde(flatten)]
    hello: Hello,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub cwd: String,
    /// The first thing the user asked in it.
    pub title: String,
    pub busy: bool,
    /// Waiting for the user to answer a question.
    pub waiting: bool,
    pub attached: usize,
    pub idle_secs: u64,
    /// A turn of a crew's robot or a run of a scheduled task, not a conversation of the user's: it is
    /// left out of every list of sessions a person sees, and counts only for whether the service is busy.
    #[serde(default)]
    pub robot: bool,
    /// Which saved conversation the session is (empty before it has one). A list of conversations
    /// uses it to know that a saved conversation is the one at work, whatever the two are titled.
    #[serde(default)]
    pub saved: String,
    /// True when the session has an active Repeat Prompt loop armed or running.
    #[serde(default)]
    pub repeating: bool,
    /// Older services only report busy/waiting flags, which cannot identify a turn's outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert: Option<SessionAlert>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SessionAlert {
    pub pending: Option<u64>,
    pub cue: Option<Cue>,
    pub muted: bool,
}

/// Per-session live details reported by [`Hello::Status`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetail {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub busy: bool,
    pub waiting: bool,
    pub attached: usize,
    pub idle_secs: u64,
    #[serde(default)]
    pub robot: bool,
    #[serde(default)]
    pub saved: String,
    #[serde(default)]
    pub repeating: bool,
    #[serde(default)]
    pub jobs: Vec<String>,
    #[serde(default)]
    pub timers: usize,
}

impl From<SessionInfo> for SessionDetail {
    fn from(s: SessionInfo) -> Self {
        Self {
            id: s.id,
            cwd: s.cwd,
            title: s.title,
            busy: s.busy,
            waiting: s.waiting,
            attached: s.attached,
            idle_secs: s.idle_secs,
            robot: s.robot,
            saved: s.saved,
            repeating: s.repeating,
            jobs: Vec::new(),
            timers: 0,
        }
    }
}

/// Wire payload returned by [`Hello::Status`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDetails {
    pub version: String,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub replaced: bool,
    #[serde(default)]
    pub at_work: usize,
    #[serde(default)]
    pub clients: usize,
    #[serde(default)]
    pub non_following_clients: usize,
    #[serde(default)]
    pub sessions: Vec<SessionDetail>,
}

/// A single active session, background task, robot, or open client holding the background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockerItem {
    /// `"session_busy"`, `"session_waiting"`, `"session_pending"`, `"session_attached"`, `"robot"`, `"bg_task"`, `"client"`, or `"work_in_progress"`.
    pub kind: String,
    /// Session ID or background task ID (empty for generic client / starting work).
    pub id: String,
    /// Short human-readable title (e.g. `Session "Dnox.io"` or `Background task bg1234abcd`).
    pub label: String,
    /// Concise status summary including working directory and why it holds the service.
    pub detail: String,
    /// Working directory of the session/task, when known.
    pub cwd: String,
    /// Whether this item can be stopped individually from CLI, TUI, or Desktop UI.
    pub stoppable: bool,
    pub busy: bool,
    pub waiting: bool,
    pub attached: usize,
    pub robot: bool,
}

/// Complete, client-ready status snapshot of the background service (works with both new and older daemons).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub daemon_version: String,
    pub binary_version: String,
    /// True when the running service is an older copy than this process.
    pub stale: bool,
    /// True when the running service is newer than this process.
    pub newer_daemon: bool,
    pub replaced_on_disk: bool,
    /// True when the running service knows how to hand over automatically once blockers clear.
    pub by_itself: bool,
    pub blockers: Vec<BlockerItem>,
    pub sessions_total: usize,
    pub attached_clients: usize,
    pub active_bg_tasks: usize,
}

/// Startup account, feature flags, and model catalog returned alongside [`ToClient::Attached`] so
/// CLI clients skip a duplicate `connect()` handshake on launch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachedStartup {
    pub signed_in: bool,
    pub remote: crate::api::RemoteConfig,
    pub models: Vec<crate::api::ModelInfo>,
    #[serde(default)]
    pub offline_note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToClient {
    Attached {
        session: String,
        cwd: String,
        fresh: bool,
        #[serde(default)]
        collaboration: bool,
        #[serde(default)]
        collaboration_rounds: bool,
        #[serde(default)]
        collaboration_team: bool,
        #[serde(default)]
        startup: Option<AttachedStartup>,
    },
    Event(Event),
    Sessions(Vec<SessionInfo>),
    Pong {
        version: String,
        sessions: usize,
        /// Which copy of the program the service is. Empty from a service that cannot say, which is
        /// also one that cannot hand over by itself.
        #[serde(default)]
        build: String,
        /// Another copy lies where the service was started from: it is waiting to hand over.
        #[serde(default)]
        replaced: bool,
    },
    Remote { enabled: bool, status: String },
    /// The answer to [`Hello::Crew`]: done, or why not, in words for whoever asked.
    Crew { ok: bool, text: String },
    /// The answer to [`Hello::Channel`].
    Channel { ok: bool, data: serde_json::Value, error: Option<String> },
    /// The answer to [`Hello::Background`].
    Background { ok: bool, data: serde_json::Value, error: Option<String> },
    /// The answer to [`Hello::Voice`].
    Voice { ok: bool, data: serde_json::Value, error: Option<String> },
    /// The answer to [`Hello::Status`].
    Status(ServiceDetails),
    Error(String),
    Done,
    /// The service has handed over to a new copy of the program, at a moment when nothing was
    /// running in this session. The conversation is saved; the client opens it again in the new one.
    Moved,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToDaemon {
    Command(Command),
    Cancel,
    /// Leave; the session keeps running.
    Detach,
    /// Leave and end the session.
    End,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Lock {
    port: u16,
    token: String,
    pid: u32,
    version: String,
}

fn lock_path() -> PathBuf {
    home_dir().join("daemon.json")
}

fn write_lock(lock: &Lock) -> Result<()> {
    let path = lock_path();
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(lock)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// A window or terminal with a session open.
struct Client {
    build: String,
    follows: bool,
}

type Clients = Arc<Mutex<HashMap<u64, Client>>>;

/// Work the service starts by itself: a robot's turn, a run of a scheduled task. While a new copy
/// of the program waits to take over, none is started, so that what is running comes to an end.
struct Gate {
    shut: bool,
    at_work: usize,
}

static GATE: Mutex<Gate> = Mutex::new(Gate { shut: false, at_work: 0 });

/// Held for as long as a robot's turn or a scheduled run lasts.
pub struct AtWork(());

impl Drop for AtWork {
    fn drop(&mut self) {
        let mut g = GATE.lock().unwrap();
        g.at_work = g.at_work.saturating_sub(1);
    }
}

/// Asked before a robot's turn or a scheduled run is started. None means not now: the service is
/// about to hand over to a new copy of the program, which starts the work instead, a moment later.
pub fn begin_work() -> Option<AtWork> {
    let mut g = GATE.lock().unwrap();
    if g.shut {
        return None;
    }
    g.at_work += 1;
    Some(AtWork(()))
}

fn shut_gate(shut: bool) -> usize {
    let mut g = GATE.lock().unwrap();
    g.shut = shut;
    g.at_work
}

/// What a session shows of itself that would be lost by ending it now.
#[derive(Clone, Copy, Default)]
struct Held {
    robot: bool,
    busy: bool,
    waiting: bool,
    /// The AI set a timer that has not gone off, or a command of its is still running.
    pending_work: bool,
}

fn held(s: &Session) -> Held {
    let sh = s.shared.lock().unwrap();
    let pending_work = matches!(&sh.current.state, Some(Event::State(st)) if !st.timers.is_empty() || !st.jobs.is_empty() || st.repeat.is_some());
    Held { robot: s.robot, busy: sh.busy, waiting: sh.pending.is_some(), pending_work }
}

/// Whether the service may hand over to a new copy of the program right now, and if not, whether
/// it is at least time to stop starting robots' turns and scheduled runs so that it soon may.
///
/// Nothing of the user's is cut off: no task of theirs is running, nothing waits for their answer,
/// no timer or command of a conversation would be lost, and every window attached is one that
/// carries on in the new service by itself and is the new copy already (a window that is still the
/// old copy stays with the old service, the pair it was made with, until it is opened again).
#[derive(Debug, PartialEq)]
enum Readiness {
    /// The user is in the middle of something, or a window could not follow.
    NotNow,
    /// Only robots and scheduled runs are still at work: they finish, and nothing new is started.
    Winding,
    Ready,
}

fn readiness(sessions: &[Held], clients: &[(String, bool)], mine: &str, at_work: usize) -> Readiness {
    let user_busy = sessions.iter().any(|s| !s.robot && (s.busy || s.waiting || s.pending_work));
    let all_follow = clients.iter().all(|(build, follows)| *follows && !build.is_empty() && build != mine);
    if user_busy || !all_follow {
        Readiness::NotNow
    } else if at_work > 0 || sessions.iter().any(|s| s.busy || s.waiting) {
        Readiness::Winding
    } else {
        Readiness::Ready
    }
}

/// Whether a background service is up. Scheduled tasks are run by it and by nothing else.
pub fn is_up() -> bool {
    read_lock().is_some()
}

/// True when `daemon.json` currently belongs to this daemon process.
/// Used by channel supervisors and background runners so a superseded daemon immediately stops
/// mutating shared runtime files or competing for external connections (e.g. WhatsApp / Telegram).
pub fn owns_lock() -> bool {
    read_lock().is_some_and(|l| l.pid == std::process::id())
}

fn read_lock() -> Option<Lock> {
    serde_json::from_str(&std::fs::read_to_string(lock_path()).ok()?).ok()
}

pub struct Shared {
    pub log: Vec<(u64, Arc<Event>)>,
    /// Everyone watching the session live. Each event carries its number in the session's history.
    pub subs: Vec<mpsc::UnboundedSender<(u64, Arc<Event>)>>,
    /// How many events the session has produced so far.
    pub seq: u64,
    pub busy: bool,
    /// Unix epoch milliseconds when the current active turn started (for preserving elapsed UI timers across tab switches).
    pub busy_since_ms: Option<u64>,
    pub pending: Option<u64>,
    /// Plain user messages sent while `busy` that have not yet been taken in (`Event::UserMessage`).
    /// Replayed inside `Event::Replayed` so switching tabs/sessions never drops queued messages.
    pub queued: Vec<String>,
    pub title: String,
    pub last_active: Instant,
    pub ended: bool,
    /// For each piece of streamed text: how long the text it was joined onto in `log` was after it.
    /// A reader that comes back in the middle of an answer is sent the rest of it, not the answer
    /// from its start. See [`unseen`].
    pub cuts: std::collections::BTreeMap<u64, u32>,
    /// The newest of each thing a screen needs to draw the session as it is now: its state (model,
    /// mode, settings), usage, servers, skills and rewind points. The history is cut when it grows
    /// long, so these are kept apart and sent to every screen that attaches.
    pub current: Current,
}

impl Shared {
    fn settle_prompt(&mut self, id: u64) {
        if self.pending == Some(id) {
            self.pending = None;
            // An approval can be dismissed before a turn ever starts.
            self.current.cue = None;
        }
    }
}

#[derive(Default)]
pub struct Current {
    // Keep only the latest status per participant while a turn is active.
    collaborators: std::collections::BTreeMap<usize, Event>,
    turn_started: Option<Instant>,
    cue: Option<Cue>,
    collaboration_run: Option<String>,
    state: Option<Event>,
    usage: Option<Event>,
    mcp: Option<Event>,
    skills: Option<Event>,
    checkpoints: Option<Event>,
}

impl Current {
    fn note(&mut self, ev: &Event) {
        match ev {
            Event::TurnStarted | Event::TurnFinished(_) | Event::Cleared => {
                self.cue = match ev {
                    Event::TurnFinished(end) => self.turn_started.and_then(|start| Cue::turn_end(*end, start.elapsed())),
                    _ => None,
                };
                self.turn_started = matches!(ev, Event::TurnStarted).then(Instant::now);
                self.collaboration_run = None;
                self.collaborators.clear();
            }
            Event::Question { .. } => self.cue = Some(Cue::Question),
            Event::PermissionNeeded { .. } | Event::GoalReview { .. } => self.cue = Some(Cue::Attention),
            Event::ToolProgress { id, .. } if id.starts_with("collaboration/") => {
                let mut parts = id.split('/').skip(1);
                let (Some(run), Some(slot), Some(stage), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return };
                let Some(slot) = slot.parse::<usize>().ok().filter(|n| *n <= 32) else { return };
                if stage == "recovered" {
                    // This is a draft offered after opening history, never a live participant.
                    if self.turn_started.is_some() || slot != 0 { return; }
                } else {
                    // Late reports cannot revive a completed turn or join another team.
                    if self.turn_started.is_none() { return; }
                    match self.collaboration_run.as_deref() {
                        None if slot == 0 && stage == "planning" => self.collaboration_run = Some(run.to_owned()),
                        Some(active) if active == run => {}
                        _ => return,
                    }
                }
                self.collaborators.insert(slot, ev.clone());
            }
            Event::State(_) => self.state = Some(ev.clone()),
            Event::Repeat(r) => {
                if let Some(Event::State(st)) = self.state.as_mut() {
                    st.repeat = r.clone();
                }
            }
            Event::Usage(_) => self.usage = Some(ev.clone()),
            Event::Mcp(_) => self.mcp = Some(ev.clone()),
            Event::Skills(_) => self.skills = Some(ev.clone()),
            Event::Checkpoints(_) => self.checkpoints = Some(ev.clone()),
            _ => {}
        }
    }

    pub(crate) fn all(&self) -> Vec<Event> {
        [&self.skills, &self.mcp, &self.checkpoints, &self.usage, &self.state].into_iter().flatten().chain(self.collaborators.values()).cloned().collect()
    }

    pub(crate) fn state(&self) -> Option<&crate::agent::State> {
        match self.state.as_ref() {
            Some(Event::State(s)) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn usage(&self) -> Option<&crate::agent::Totals> {
        match self.usage.as_ref() {
            Some(Event::Usage(t)) => Some(t),
            _ => None,
        }
    }

    pub(crate) fn checkpoints(&self) -> Vec<crate::agent::CheckpointInfo> {
        match self.checkpoints.as_ref() {
            Some(Event::Checkpoints(c)) => c.clone(),
            _ => Vec::new(),
        }
    }
}

pub struct Session {
    pub id: String,
    /// The session is a robot's turn or a scheduled task's run (see `SessionInfo::robot`).
    pub robot: bool,
    pub cwd: PathBuf,
    pub handle: EngineHandle,
    pub shared: Arc<Mutex<Shared>>,
    pub startup: Arc<Mutex<AttachedStartup>>,
}

pub type Sessions = Arc<Mutex<HashMap<String, Arc<Session>>>>;

pub fn info(s: &Session) -> SessionInfo {
    let sh = s.shared.lock().unwrap();
    // A session that opened a conversation saved in another folder works there now.
    let cwd = match &sh.current.state {
        Some(Event::State(st)) if !st.cwd.is_empty() => st.cwd.clone(),
        _ => s.cwd.display().to_string(),
    };
    let saved = match &sh.current.state {
        Some(Event::State(st)) => st.session.clone(),
        _ => String::new(),
    };
    let repeating = matches!(&sh.current.state, Some(Event::State(st)) if st.repeat.is_some());
    let alert = SessionAlert {
        pending: sh.pending,
        cue: if sh.busy && sh.pending.is_none() { None } else { sh.current.cue },
        muted: sh.current.state().and_then(|st| st.settings.as_ref()).is_some_and(|s| s.sounds_off),
    };
    SessionInfo {
        id: s.id.clone(), cwd, title: sh.title.clone(), busy: sh.busy, waiting: sh.pending.is_some(),
        attached: sh.subs.iter().filter(|t| !t.is_closed()).count(), idle_secs: sh.last_active.elapsed().as_secs(),
        robot: s.robot, saved, repeating, alert: Some(alert),
    }
}

fn detail(s: &Session) -> SessionDetail {
    let sh = s.shared.lock().unwrap();
    let cwd = match &sh.current.state {
        Some(Event::State(st)) if !st.cwd.is_empty() => st.cwd.clone(),
        _ => s.cwd.display().to_string(),
    };
    let (saved, repeating, jobs, timers) = match &sh.current.state {
        Some(Event::State(st)) => (st.session.clone(), st.repeat.is_some(), st.jobs.clone(), st.timers.len()),
        _ => (String::new(), false, Vec::new(), 0),
    };
    SessionDetail {
        id: s.id.clone(),
        cwd,
        title: sh.title.clone(),
        busy: sh.busy,
        waiting: sh.pending.is_some(),
        attached: sh.subs.iter().filter(|t| !t.is_closed()).count(),
        idle_secs: sh.last_active.elapsed().as_secs(),
        robot: s.robot,
        saved,
        repeating,
        jobs,
        timers,
    }
}

/// Which session [`Hello::Attach`] opens. A full id opens exactly that session, whatever it is.
/// A short id, or none at all (a bare `lscode attach`), picks the most recently active of the
/// user's own sessions only: a robot's turn or a scheduled run is left out of every list a person
/// sees (`SessionInfo::robot`), and is usually the newest session while a crew works, so what the
/// user types must not land in it by default or by a prefix it happens to share.
fn pick_attach_target(map: &HashMap<String, Arc<Session>>, session: Option<&str>) -> Option<Arc<Session>> {
    if let Some(id) = session {
        if let Some(s) = map.get(id) {
            return Some(s.clone());
        }
        if id.is_empty() {
            return None;
        }
    }
    let prefix = session.unwrap_or("");
    map.values().filter(|s| !s.robot && s.id.starts_with(prefix)).min_by_key(|s| s.shared.lock().unwrap().last_active.elapsed()).cloned()
}

/// Cached by `hand_over_when_replaced` so `Hello::Ping` does zero synchronous `stat` calls.
static REPLACED_ON_DISK: AtomicBool = AtomicBool::new(false);

/// Short-lived cache of `Startup` inside the daemon so new sessions, scheduled runs, and Crew robot
/// turns reuse warm HTTP/2 pools and avoid repeating 2-4 HTTPS calls on every spawn.
struct CachedStartup {
    at: Instant,
    token: Option<String>,
    api: crate::api::Api,
    remote: crate::api::RemoteConfig,
    models: Vec<crate::api::ModelInfo>,
    signed_in: bool,
    offline_note: Option<String>,
}

static STARTUP_CACHE: LazyLock<tokio::sync::Mutex<Option<CachedStartup>>> = LazyLock::new(|| tokio::sync::Mutex::new(None));

async fn daemon_connect() -> Result<crate::Startup> {
    let token = crate::auth::load_token();
    {
        let guard = STARTUP_CACHE.lock().await;
        if let Some(c) = guard.as_ref() {
            if c.token == token
                && c.signed_in == token.is_some()
                && (!c.signed_in || !c.models.is_empty())
                && c.at.elapsed() < Duration::from_secs(120)
            {
                let mut models = c.models.clone();
                crate::providers::extend(&mut models, c.remote.features.own_models);
                crate::local::extend(&mut models, c.remote.local_models_allowed());
                crate::subscriptions::extend(&mut models);
                return Ok(crate::Startup {
                    api: c.api.clone(),
                    remote: c.remote.clone(),
                    models,
                    signed_in: c.signed_in,
                    offline_note: c.offline_note.clone(),
                });
            }
        }
    }
    // Never hold STARTUP_CACHE across network calls so concurrent sessions/crews never stall behind one another.
    let fresh = crate::connect_fast().await?;
    let mut guard = STARTUP_CACHE.lock().await;
    *guard = Some(CachedStartup {
        at: Instant::now(),
        token,
        api: fresh.api.clone(),
        remote: fresh.remote.clone(),
        models: fresh.models.clone(),
        signed_in: fresh.signed_in,
        offline_note: fresh.offline_note.clone(),
    });
    Ok(fresh)
}

/// Adds an event to a session's replay log with its monotonic sequence ID, skipping transient
/// progress/snapshot events already carried in `Current` and coalescing adjacent text deltas.
fn record(log: &mut Vec<(u64, Arc<Event>)>, seq: u64, ev: &Arc<Event>) {
    match ev.as_ref() {
        Event::Reasoning(_)
        | Event::MessageQueued(_)
        | Event::Replayed { .. }
        | Event::ToolProgress { .. }
        | Event::State(_)
        | Event::Usage(_)
        | Event::Mcp(_)
        | Event::Skills(_)
        | Event::Checkpoints(_)
        | Event::Repeat(_) => return,
        Event::Text(t) => {
            if let Some((last_seq, last_ev)) = log.last_mut() {
                if matches!(last_ev.as_ref(), Event::Text(_)) {
                    if let Event::Text(prev) = Arc::make_mut(last_ev) {
                        prev.push_str(t);
                        *last_seq = seq;
                        return;
                    }
                }
            }
            log.push((seq, Arc::clone(ev)));
        }
        _ => log.push((seq, Arc::clone(ev))),
    }
    if log.len() > MAX_LOG + 512 {
        let extra = log.len() - MAX_LOG;
        log.drain(..extra);
    }
}

/// `record`, and a note of where this piece of text ends in the entry it was joined onto.
pub fn record_cut(log: &mut Vec<(u64, Arc<Event>)>, cuts: &mut std::collections::BTreeMap<u64, u32>, seq: u64, ev: &Arc<Event>) {
    let len = log.len();
    // The number of the last entry the cut below will drop, if it cuts.
    let dropped = (len >= MAX_LOG + 512).then(|| log[len - MAX_LOG].0);
    record(log, seq, ev);
    if matches!(ev.as_ref(), Event::Text(_))
        && let Some((last, entry)) = log.last()
        && *last == seq
        && let Event::Text(all) = entry.as_ref()
    {
        cuts.insert(seq, all.len() as u32);
    }
    if log.len() < len
        && let Some(dropped) = dropped
    {
        *cuts = cuts.split_off(&(dropped + 1));
    }
}

/// What a reader who has seen everything up to event `after` has still to be sent.
///
/// Pieces of text are joined into one entry that carries the number of its last piece. A reader
/// that had the first pieces and came back used to be sent the whole entry: the start of the
/// answer a second time. It is sent the rest of it.
pub fn unseen(log: &[(u64, Arc<Event>)], cuts: &std::collections::BTreeMap<u64, u32>, after: u64) -> Vec<(u64, Arc<Event>)> {
    let mut out = Vec::new();
    let mut prev = 0u64;
    for (seq, ev) in log {
        if *seq > after {
            let had = if prev < after { cuts.range(prev + 1..=after).next_back().map(|(_, len)| *len as usize) } else { None };
            match (ev.as_ref(), had) {
                (Event::Text(all), Some(had)) if had <= all.len() && all.is_char_boundary(had) => {
                    if had < all.len() {
                        out.push((*seq, Arc::new(Event::Text(all[had..].to_string()))));
                    }
                }
                _ => out.push((*seq, Arc::clone(ev))),
            }
        }
        prev = *seq;
    }
    out
}

// A multi-day turn may outlive the bounded replay log. The Window uses
// TurnStarted to enable Stop and to avoid closing a busy service on detach.
fn replay_history(log: &[(u64, Arc<Event>)], busy: bool) -> Vec<(u64, Arc<Event>)> {
    let mut history = log.to_vec();
    if busy && !history.iter().any(|(_, ev)| matches!(ev.as_ref(), Event::TurnStarted)) {
        history.insert(0, (0, Arc::new(Event::TurnStarted)));
    }
    history
}

pub async fn new_session(sessions: &Sessions, cwd: PathBuf, settings: Settings) -> Result<Arc<Session>> {
    new_session_with(sessions, cwd, settings, agent::Extras::default()).await
}

/// Like [`new_session`], but the caller names the slot the session is saved under. A scheduled task
/// uses this: each of its runs replaces the one before, and the slot's name marks the session as the
/// task's own, so it is never listed as one of the user's.
pub async fn new_session_with(sessions: &Sessions, cwd: PathBuf, settings: Settings, extras: agent::Extras) -> Result<Arc<Session>> {
    let startup = daemon_connect().await?;
    let startup_meta = Arc::new(Mutex::new(AttachedStartup {
        signed_in: startup.signed_in,
        remote: startup.remote.clone(),
        models: startup.models.clone(),
        offline_note: startup.offline_note.clone(),
    }));
    let robot = settings.seat.is_some() || extras.session.as_deref().is_some_and(crate::history::is_scheduled);
    let (handle, events) = agent::spawn_with(EngineConfig { api: startup.api, cwd: cwd.clone(), settings, remote: startup.remote, models: startup.models }, extras).map_err(|e| anyhow!(e))?;
    Ok(register_session(sessions, cwd, robot, handle, events, startup_meta))
}

#[cfg(test)]
pub(crate) fn register_session_for_test(
    sessions: &Sessions,
    cwd: PathBuf,
    robot: bool,
    handle: EngineHandle,
    events: mpsc::UnboundedReceiver<Event>,
    startup_meta: Arc<Mutex<AttachedStartup>>,
) -> Arc<Session> {
    register_session(sessions, cwd, robot, handle, events, startup_meta)
}

fn register_session(
    sessions: &Sessions,
    cwd: PathBuf,
    robot: bool,
    handle: EngineHandle,
    mut events: mpsc::UnboundedReceiver<Event>,
    startup_meta: Arc<Mutex<AttachedStartup>>,
) -> Arc<Session> {
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let shared = Arc::new(Mutex::new(Shared { log: Vec::new(), subs: Vec::new(), seq: 0, busy: false, busy_since_ms: None, pending: None, queued: Vec::new(), title: String::new(), last_active: Instant::now(), ended: false, cuts: Default::default(), current: Current::default() }));
    let session = Arc::new(Session { id: id.clone(), robot, cwd, handle, shared: shared.clone(), startup: startup_meta.clone() });
    sessions.lock().unwrap().insert(id, session.clone());
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            if let Event::Refreshed { models, own, local, .. } = &ev {
                if let Ok(mut meta) = startup_meta.lock() {
                    meta.models = models.clone();
                    meta.remote.features.own_models = *own;
                    meta.remote.features.local_models = Some(*local);
                }
            }
            let mut sh = shared.lock().unwrap();
            match &ev {
                Event::TurnStarted => {
                    sh.busy = true;
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    sh.busy_since_ms = Some(now_ms);
                }
                Event::TurnFinished(end) => {
                    sh.busy = false;
                    sh.busy_since_ms = None;
                    sh.pending = None;
                    if matches!(end, crate::agent::TurnEnd::Cancelled) {
                        sh.queued.clear();
                    }
                }
                Event::PermissionOver { id } => sh.settle_prompt(*id),
                Event::PermissionNeeded { id, .. } | Event::GoalReview { id, .. } | Event::Question { id, .. } => sh.pending = Some(*id),
                Event::UserMessage(t) => {
                    if let Some(pos) = sh.queued.iter().position(|q| q == t) {
                        sh.queued.remove(pos);
                    }
                    if sh.title.is_empty() {
                        sh.title = t.lines().next().unwrap_or("").chars().take(80).collect();
                    }
                }
                // Keep live session title in sync after `/rename`, `/resume` of a named chat, or `/fork`.
                Event::State(st) if !st.title.trim().is_empty() => sh.title = st.title.clone(),
                // A new conversation (/clear) or another one (/resume): what was shown before is not
                // part of it, and neither is its name.
                Event::Cleared => {
                    sh.log.clear();
                    sh.cuts.clear();
                    sh.queued.clear();
                    sh.pending = None;
                    sh.busy_since_ms = None;
                    sh.title.clear();
                }
                _ => {}
            }
            sh.last_active = Instant::now();
            sh.current.note(&ev);
            let ev_arc = Arc::new(ev);
            sh.seq += 1;
            let seq = sh.seq;
            let sh = &mut *sh;
            record_cut(&mut sh.log, &mut sh.cuts, seq, &ev_arc);
            sh.subs.retain(|tx| tx.send((seq, Arc::clone(&ev_arc))).is_ok());
        }
        shared.lock().unwrap().ended = true;
    });
    session
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ToClientEventRef<'a> {
    Event(&'a Event),
}

async fn send_buffered(w: &mut (impl AsyncWriteExt + Unpin), msg: &ToClient) -> std::io::Result<()> {
    let mut line = serde_json::to_string(msg).unwrap_or_else(|_| "{\"error\":\"could not encode\"}".to_string());
    line.push('\n');
    w.write_all(line.as_bytes()).await
}

async fn send_event_buffered(w: &mut (impl AsyncWriteExt + Unpin), ev: &Event) -> std::io::Result<()> {
    let mut line = serde_json::to_string(&ToClientEventRef::Event(ev)).unwrap_or_else(|_| "{\"error\":\"could not encode\"}".to_string());
    line.push('\n');
    w.write_all(line.as_bytes()).await
}

async fn send(w: &mut (impl AsyncWriteExt + Unpin), msg: &ToClient) -> std::io::Result<()> {
    send_buffered(w, msg).await?;
    w.flush().await
}

/// A connection's two ends, and when it was taken.
type Ends = Option<(std::net::SocketAddr, std::net::SocketAddr, std::time::SystemTime)>;

/// Whether the program at the other end of a connection is LS Code itself (see `peer`).
async fn is_lscode(ends: Ends) -> bool {
    match ends {
        Some((peer, local, since)) => tokio::task::spawn_blocking(move || crate::peer::is_lscode(peer, local, since)).await.unwrap_or(false),
        None => false,
    }
}

async fn serve_client(stream: TcpStream, sessions: Sessions, token: Arc<String>, clients: Clients, remote: crate::remote::SharedRemote, mut moved: watch::Receiver<bool>) {
    let _ = stream.set_nodelay(true);
    let ends: Ends = stream.peer_addr().ok().zip(stream.local_addr().ok()).map(|(peer, local)| (peer, local, std::time::SystemTime::now()));
    let (read, write_raw) = stream.into_split();
    let mut write = BufWriter::with_capacity(64 * 1024, write_raw);
    let mut lines = BufReader::new(read).lines();
    let Ok(Ok(Some(first))) = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await else { return };
    let Ok(first) = serde_json::from_str::<First>(&first) else { return };
    // Anyone on this machine can reach the port; only someone who can read the user's lock file knows the token.
    if first.token.len() != token.len() || !first.token.bytes().zip(token.bytes()).fold(true, |ok, (a, b)| ok & (a == b)) {
        return;
    }
    let session = match first.hello {
        Hello::Ping => {
            let n = sessions.lock().unwrap().len();
            let _ = send(&mut write, &ToClient::Pong { version: VERSION.to_string(), sessions: n, build: crate::copy::id().to_string(), replaced: REPLACED_ON_DISK.load(Ordering::Relaxed) }).await;
            return;
        }
        Hello::List => {
            let snap: Vec<Arc<Session>> = sessions.lock().unwrap().values().cloned().collect();
            let mut list: Vec<SessionInfo> = snap.iter().map(|s| info(s)).collect();
            list.sort_by_key(|s| s.idle_secs);
            let _ = send(&mut write, &ToClient::Sessions(list)).await;
            return;
        }
        Hello::Remote { enabled } => {
            let (enabled, status) = {
                let mut r = remote.lock().unwrap();
                if let Some(on) = enabled {
                    r.enabled = on;
                    r.status = if on { "connecting".to_string() } else { "off".to_string() };
                }
                (r.enabled, r.status.clone())
            };
            let _ = send(&mut write, &ToClient::Remote { enabled, status }).await;
            return;
        }
        Hello::Crew { crew, on, by } => {
            let who = crate::crew::Who::from_word(&by);
            // The token is in a file that everything the user runs can read, so it does not say
            // who is asking. That a start is the user's own hand is believed of LS Code only: of
            // its window and its terminal, which ask when the user pressed Start or typed
            // /crew start. A stop is taken from anyone.
            let said = if on && who == crate::crew::Who::User && !is_lscode(ends).await {
                Err("Not started: this is not the same copy of LS Code as the one working in the background (one of the two is older). Close LS Code, open it again, and start the crew.".to_string())
            } else {
                // An AI the user is talking to works inside the service; nothing outside speaks for it.
                let who = if on && who == crate::crew::Who::WithUser { crate::crew::Who::Command } else { who };
                tokio::task::spawn_blocking(move || crate::crew::switch_for(&crew, on, who)).await.unwrap_or_else(|_| Err("The crew could not be switched.".to_string()))
            };
            let _ = send(&mut write, &ToClient::Crew { ok: said.is_ok(), text: said.err().unwrap_or_default() }).await;
            return;
        }
        Hello::Channel { action, payload } => {
            // Gate sensitive channel mutations/sends to LS Code itself (matching Hello::Crew) so
            // arbitrary local scripts/shell commands cannot bypass the outbound firewall via daemon.lock.
            let reply = if action != "status" && !is_lscode(ends).await {
                ToClient::Channel {
                    ok: false,
                    data: serde_json::Value::Null,
                    error: Some("Not permitted: channel actions can only be initiated by LS Code itself. If LS Code just updated, close and reopen it.".to_string()),
                }
            } else {
                match crate::channels::handle_rpc(&action, payload).await {
                    Ok(data) => ToClient::Channel { ok: true, data, error: None },
                    Err(e) => ToClient::Channel { ok: false, data: serde_json::Value::Null, error: Some(e) },
                }
            };
            let _ = send(&mut write, &reply).await;
            return;
        }
        Hello::Background { action, payload } => {
            // As with crews: anyone who has the token may look, pause or stop; that work is started
            // or carried on is believed of LS Code only.
            let own = matches!(action.as_str(), "start" | "resume") && is_lscode(ends).await;
            let reply = match crate::bgtask::act(&sessions, &action, payload, own).await {
                Ok(data) => ToClient::Background { ok: true, data, error: None },
                Err(e) => ToClient::Background { ok: false, data: serde_json::Value::Null, error: Some(e) },
            };
            let _ = send(&mut write, &reply).await;
            return;
        }
        Hello::Voice { action, payload } => {
            let reply = match crate::voice::tools::handle_daemon_rpc(&sessions, &action, payload).await {
                Ok(data) => ToClient::Voice { ok: true, data, error: None },
                Err(e) => ToClient::Voice { ok: false, data: serde_json::Value::Null, error: Some(e) },
            };
            let _ = send(&mut write, &reply).await;
            return;
        }
        Hello::Status => {
            let snap: Vec<Arc<Session>> = sessions.lock().unwrap().values().cloned().collect();
            let mut list: Vec<SessionDetail> = snap.iter().map(|s| detail(s)).collect();
            list.sort_by_key(|s| s.idle_secs);
            let (total_clients, non_following_clients) = {
                let c = clients.lock().unwrap();
                let mine = crate::copy::id();
                let non_follow = c.values().filter(|cl| !cl.follows || cl.build.is_empty() || cl.build == mine).count();
                (c.len(), non_follow)
            };
            let at_work = GATE.lock().unwrap().at_work;
            let details = ServiceDetails {
                version: VERSION.to_string(),
                build: crate::copy::id().to_string(),
                pid: std::process::id(),
                replaced: REPLACED_ON_DISK.load(Ordering::Relaxed),
                at_work,
                clients: total_clients,
                non_following_clients,
                sessions: list,
            };
            let _ = send(&mut write, &ToClient::Status(details)).await;
            return;
        }
        Hello::CancelSession { id, end } => {
            let target = {
                let map = sessions.lock().unwrap();
                map.get(&id).cloned().or_else(|| {
                    let mut matches = map.values().filter(|s| {
                        s.id.starts_with(&id)
                            || s.shared.lock().ok().and_then(|sh| sh.current.state().map(|st| st.session == id)).unwrap_or(false)
                    });
                    let first = matches.next().cloned();
                    if matches.next().is_some() { None } else { first }
                })
            };
            match target {
                Some(s) => {
                    s.handle.cancel();
                    if end {
                        {
                            let mut sh = s.shared.lock().unwrap();
                            sh.ended = true;
                            sh.subs.clear();
                        }
                        sessions.lock().unwrap().remove(&s.id);
                    }
                    let _ = send(&mut write, &ToClient::Done).await;
                }
                None => {
                    let _ = send(&mut write, &ToClient::Error(format!("No active session found matching \"{id}\"."))).await;
                }
            }
            return;
        }
        Hello::AuthChanged => {
            crate::auth::invalidate_token_cache();
            *STARTUP_CACHE.lock().await = None;
            let live: Vec<Arc<Session>> = sessions.lock().unwrap().values().cloned().collect();
            for s in live {
                s.handle.send(Command::Refresh);
            }
            let _ = send(&mut write, &ToClient::Done).await;
            return;
        }
        Hello::Stop => {
            // Stopped by the user: its background tasks are paused, not carried on by the next service.
            crate::bgtask::service_stopping();
            crate::channels::shutdown_all().await;
            let all: Vec<Arc<Session>> = sessions.lock().unwrap().values().cloned().collect();
            for s in &all {
                s.handle.cancel();
            }
            // A task that was running writes its conversation to disk as it stops. It gets a moment to.
            for _ in 0..40 {
                if !all.iter().any(|s| s.shared.lock().unwrap().busy) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let _ = send(&mut write, &ToClient::Done).await;
            let _ = write.shutdown().await;
            crate::local::stop_managed_server();
            let _ = std::fs::remove_file(lock_path());
            std::process::exit(0);
        }
        Hello::New { cwd, settings } => match new_session(&sessions, cwd, settings).await {
            Ok(s) => (s, true),
            Err(e) => {
                let _ = send(&mut write, &ToClient::Error(e.to_string())).await;
                return;
            }
        },
        Hello::Attach { session } => {
            let found = {
                let map = sessions.lock().unwrap();
                pick_attach_target(&map, session.as_deref())
            };
            match found {
                Some(s) => (s, false),
                None => {
                    let _ = send(&mut write, &ToClient::Error("There is no such session. See: lscode sessions".to_string())).await;
                    return;
                }
            }
        }
    };
    let (session, fresh) = session;
    // What is typed into a conversation counts as the user's own word when it comes from LS Code:
    // from its window or its terminal. Another program that speaks to the service (it only needs
    // the token) can hold a conversation too, but is not taken for the user. Verify eagerly in the
    // background on attach so the first prompt never stalls 50-200ms hashing the client binary.
    let mut own_task = Some(tokio::spawn(is_lscode(ends)));
    let mut own: Option<bool> = None;
    static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);
    let client = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
    clients.lock().unwrap().insert(client, Client { build: first.build, follows: first.follows });

    // Taking the history and subscribing happen under one lock, so no event is missed or seen twice.
    // Cloning Vec<Arc<Event>> copies only pointer refcounts rather than deep-cloning multi-MB logs under the mutex.
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    let (history, current_snaps, pending, queued, busy_since_ms) = {
        let mut sh = session.shared.lock().unwrap();
        sh.subs.push(tx);
        sh.last_active = Instant::now();
        // The session as it is now follows the history, so a screen shows this session's own model
        // and settings even when the events that set them have dropped off a long history.
        (replay_history(&sh.log, sh.busy), sh.current.all(), sh.pending, sh.queued.clone(), sh.busy_since_ms)
    };
    let attached_startup = session.startup.lock().ok().map(|s| s.clone());
    let mut ok = send_buffered(&mut write, &ToClient::Attached { session: session.id.clone(), cwd: session.cwd.display().to_string(), fresh, collaboration: true, collaboration_rounds: true, collaboration_team: true, startup: attached_startup }).await.is_ok();
    for (_, ev) in &history {
        if !ok {
            break;
        }
        ok = send_event_buffered(&mut write, ev).await.is_ok();
    }
    for ev in &current_snaps {
        if !ok {
            break;
        }
        ok = send_event_buffered(&mut write, ev).await.is_ok();
    }
    ok = ok && send(&mut write, &ToClient::Event(Event::Replayed { pending, queued, busy_since_ms })).await.is_ok();

    let mut end = false;
    while ok {
        tokio::select! {
            ev = rx.recv() => match ev {
                Some((_, ev)) => {
                    ok = send_event_buffered(&mut write, &ev).await.is_ok();
                    while ok {
                        match rx.try_recv() {
                            Ok((_, more)) => ok = send_event_buffered(&mut write, &more).await.is_ok(),
                            Err(_) => break,
                        }
                    }
                    if ok {
                        ok = write.flush().await.is_ok();
                    }
                }
                None => break,
            },
            line = lines.next_line() => match line {
                Ok(Some(line)) => match serde_json::from_str::<ToDaemon>(&line) {
                    Ok(ToDaemon::Command(c)) => {
                        {
                            let mut sh = session.shared.lock().unwrap();
                            sh.last_active = Instant::now();
                            // An answer settles what is open at once (the engine also says so, for answers that reach it another way).
                            if let Command::Permission { id, .. } | Command::Answer { id, .. } = &c {
                                sh.settle_prompt(*id);
                            }
                        }
                        if agent::starts_work(&c) && own.is_none() {
                            own = Some(match own_task.take() {
                                Some(handle) => handle.await.unwrap_or(false),
                                None => is_lscode(ends).await,
                            });
                        }
                        if matches!(c, Command::ReloadProviders | Command::Refresh) {
                            crate::auth::invalidate_token_cache();
                            *STARTUP_CACHE.lock().await = None;
                        }
                        let unproven = own == Some(false) && agent::starts_work(&c);
                        if !unproven {
                            if let Command::Submit(ref text) = c {
                                let mut sh = session.shared.lock().unwrap();
                                if sh.busy && !text.trim().is_empty() {
                                    sh.queued.push(text.clone());
                                    let seq = sh.seq;
                                    let ev_arc = Arc::new(Event::MessageQueued(text.clone()));
                                    sh.subs.retain(|tx| tx.send((seq, Arc::clone(&ev_arc))).is_ok());
                                }
                            }
                        }
                        session.handle.send(if unproven { Command::Unproven(Box::new(c)) } else { c });
                    }
                    Ok(ToDaemon::Cancel) => session.handle.cancel(),
                    Ok(ToDaemon::Detach) => break,
                    Ok(ToDaemon::End) => {
                        end = true;
                        break;
                    }
                    Err(_) => {}
                },
                // The terminal went away: the session stays.
                _ => break,
            },
            // The service is handing over to a new copy of the program: the client carries on there.
            gone = moved.changed() => {
                if gone.is_err() || *moved.borrow() {
                    let _ = send(&mut write, &ToClient::Moved).await;
                    let _ = write.shutdown().await;
                    break;
                }
            }
        }
    }
    drop(rx);
    if end {
        session.handle.cancel();
        sessions.lock().unwrap().remove(&session.id);
        let _ = send(&mut write, &ToClient::Done).await;
    }
    clients.lock().unwrap().remove(&client);
}

/// Starts the copy of the program that now lies where this service was started from, as the next
/// background service, and waits until it answers under its own name. False when it did not come up.
async fn bring_up_new_copy(mine: &Lock) -> bool {
    let Some(path) = crate::copy::path() else { return false };
    if spawn_service(path).is_err() {
        return false;
    }
    let until = Instant::now() + NEW_COPY_WAIT;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Some(lock) = read_lock().filter(|l| l.pid != mine.pid) {
            if matches!(ask(&lock, Hello::Ping).await, Ok(ToClient::Pong { .. })) {
                return true;
            }
        }
    }
    false
}

/// Runs for the life of the service: hands over to a new copy of the program once one has been
/// installed, at the first moment that cuts nothing off (see [`readiness`]).
async fn hand_over_when_replaced(sessions: Sessions, clients: Clients, lock: Lock, moved: watch::Sender<bool>) {
    let mine = crate::copy::id().to_string();
    // The file is only believed when it reads the same twice: a copy half written is not started.
    let mut seen: Option<String> = None;
    // A copy that did not come up is left alone; this one carries on until another is installed.
    let mut failed: Option<String> = None;
    let state = |at_work: usize| {
        let snap: Vec<Arc<Session>> = sessions.lock().unwrap().values().cloned().collect();
        let all: Vec<Held> = snap.iter().map(|s| held(s)).collect();
        let who: Vec<(String, bool)> = clients.lock().unwrap().values().map(|c| (c.build.clone(), c.follows)).collect();
        readiness(&all, &who, &mine, at_work)
    };
    loop {
        tokio::time::sleep(LOOK_FOR_COPY).await;
        let new = tokio::task::spawn_blocking(crate::copy::replaced_by).await.ok().flatten();
        REPLACED_ON_DISK.store(new.is_some(), Ordering::Relaxed);
        let new = new.filter(|n| failed.as_ref() != Some(n));
        let settled = new.is_some() && new == seen;
        seen = new.clone();
        let Some(new) = new.filter(|_| settled) else {
            shut_gate(false);
            continue;
        };
        let at_work = GATE.lock().unwrap().at_work;
        match state(at_work) {
            Readiness::NotNow => {
                shut_gate(false);
                continue;
            }
            Readiness::Winding => {
                shut_gate(true);
                continue;
            }
            Readiness::Ready => {}
        }
        // Shutting the gate and counting what is at work happen together, so no turn slips in between.
        if shut_gate(true) > 0 {
            continue;
        }
        // Release channel connections (WhatsApp auth / Telegram getUpdates) BEFORE starting the replacement daemon
        // so two copies never collide with 440 connectionReplaced or 409 Conflict.
        crate::channels::shutdown_all().await;
        if !bring_up_new_copy(&lock).await {
            // It did not start. The file the service is found by is put back, in case the new copy
            // got as far as writing its own.
            failed = Some(new);
            if read_lock().map(|l| l.pid != lock.pid).unwrap_or(true) {
                let _ = write_lock(&lock);
            }
            tokio::spawn(crate::channels::run_all(sessions.clone()));
            shut_gate(false);
            continue;
        }
        // The new one is up and is the service from here on. Something that began in these few
        // seconds (a message sent in a window) is let finish; then every window is told to move.
        loop {
            let at_work = GATE.lock().unwrap().at_work;
            if state(at_work) == Readiness::Ready {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let _ = moved.send(true);
        tokio::time::sleep(Duration::from_millis(500)).await;
        for s in sessions.lock().unwrap().values() {
            s.handle.cancel();
        }
        std::process::exit(0);
    }
}

/// `lscode daemon`: runs until stopped or idle.
pub async fn serve() -> Result<()> {
    ensure_home()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("could not open a local port")?;
    let port = listener.local_addr()?.port();
    let token = Arc::new(format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()));
    let lock = Lock { port, token: token.to_string(), pid: std::process::id(), version: VERSION.to_string() };
    write_lock(&lock)?;
    // Hash our own binary in the background AFTER binding the local port so CLI cold starts don't wait on a 25MB SHA-256.
    tokio::task::spawn_blocking(crate::peer::note);

    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    let clients: Clients = Arc::default();
    let (moved_tx, moved) = watch::channel(false);
    tokio::spawn(hand_over_when_replaced(sessions.clone(), clients.clone(), lock, moved_tx));
    let remote: crate::remote::SharedRemote = Arc::new(Mutex::new(crate::remote::RemoteState { enabled: Settings::load().remote_enabled, status: "off".to_string() }));
    tokio::spawn(crate::remote::run(sessions.clone(), remote.clone()));
    tokio::spawn(crate::channels::run_all(sessions.clone()));
    tokio::spawn(crate::schedule::run(sessions.clone()));
    tokio::spawn(crate::workflows::run_scheduled(sessions.clone()));
    tokio::spawn(crate::crew::run(sessions.clone()));
    tokio::spawn(crate::bgtask::run(sessions.clone()));
    {
        let (sessions, clients) = (sessions.clone(), clients.clone());
        tokio::spawn(async move {
            let mut empty_since: Option<Instant> = Some(Instant::now());
            let mut channels_surrendered = false;
            let mut ticks = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                ticks = ticks.wrapping_add(1);

                // Always check whether another live daemon has taken over `daemon.json`, even while
                // idle sessions are still cached in memory (IDLE_SESSION is 24h). A superseded daemon
                // MUST immediately surrender channels (WhatsApp/Telegram/etc.) and stop starting new
                // background turns so two daemons never collide with `440 connectionReplaced` or
                // overwrite `channels-runtime.json`.
                let superseded = tokio::task::spawn_blocking(|| {
                    read_lock().is_some_and(|l| l.pid != std::process::id() && is_daemon_pid_alive(l.pid))
                })
                .await
                .unwrap_or(false);

                if superseded {
                    if !channels_surrendered {
                        channels_surrendered = true;
                        shut_gate(true);
                        crate::channels::shutdown_all().await;
                    }
                    let active_work = {
                        let map = sessions.lock().unwrap();
                        map.values().any(|s| {
                            let sh = s.shared.lock().unwrap();
                            sh.busy
                                || sh.pending.is_some()
                                || sh.subs.iter().any(|t| !t.is_closed())
                                || matches!(&sh.current.state, Some(Event::State(st)) if st.repeat.is_some() || !st.timers.is_empty() || !st.jobs.is_empty())
                        })
                    } || !clients.lock().unwrap().is_empty()
                        || GATE.lock().unwrap().at_work > 0;
                    if !active_work {
                        for s in sessions.lock().unwrap().values() {
                            s.handle.cancel();
                        }
                        crate::local::stop_managed_server();
                        std::process::exit(0);
                    }
                    continue;
                }

                // Every 30s (6 ticks): prune stale sessions & check idle daemon exit.
                if ticks % 6 != 0 {
                    continue;
                }
                sessions.lock().unwrap().retain(|_, s| {
                    let sh = s.shared.lock().unwrap();
                    let unattended = sh.subs.iter().all(|t| t.is_closed());
                    let drop_it = sh.ended || (unattended && !sh.busy && sh.last_active.elapsed() > IDLE_SESSION);
                    if drop_it {
                        s.handle.cancel();
                    }
                    !drop_it
                });
                let idle = sessions.lock().unwrap().is_empty() && clients.lock().unwrap().is_empty();
                // Short-circuit: only touch disk to check bots/schedules/crews when the daemon is actually idle.
                let (listening, replaced) = if idle {
                    tokio::task::spawn_blocking(|| {
                        let listening = crate::channels::Config::load().listening()
                            || !crate::schedule::load().is_empty()
                            || crate::workflows::any_enabled()
                            || crate::crew::any_on();
                        let replaced = read_lock().map(|l| l.pid != std::process::id()).unwrap_or(true);
                        (listening, replaced)
                    })
                    .await
                    .unwrap_or((true, false))
                } else {
                    (true, false)
                };
                empty_since = if idle && !listening { empty_since.or(Some(Instant::now())) } else { None };
                if replaced && idle || empty_since.map(|t| t.elapsed() > IDLE_EXIT).unwrap_or(false) {
                    crate::channels::shutdown_all().await;
                    crate::local::stop_managed_server();
                    if !replaced {
                        let _ = std::fs::remove_file(lock_path());
                    }
                    std::process::exit(0);
                }
            }
        });
    }
    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(serve_client(stream, sessions.clone(), token.clone(), clients.clone(), remote.clone(), moved.clone()));
    }
}

// ---------- the client side ----------

async fn dial(lock: &Lock, hello: Hello) -> Result<(tokio::io::Lines<BufReader<tokio::net::tcp::OwnedReadHalf>>, tokio::net::tcp::OwnedWriteHalf)> {
    let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(("127.0.0.1", lock.port))).await.map_err(|_| anyhow!("timed out"))??;
    let _ = stream.set_nodelay(true);
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_string(&First { token: lock.token.clone(), version: VERSION.to_string(), build: crate::copy::id().to_string(), follows: FOLLOWS.load(Ordering::Relaxed), hello })?;
    line.push('\n');
    write.write_all(line.as_bytes()).await?;
    Ok((BufReader::new(read).lines(), write))
}

async fn ask(lock: &Lock, hello: Hello) -> Result<ToClient> {
    let (mut lines, _write) = dial(lock, hello).await?;
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await.map_err(|_| anyhow!("timed out"))??.ok_or_else(|| anyhow!("no answer"))?;
    Ok(serde_json::from_str(&line)?)
}

/// What came of asking the service to switch a crew.
pub enum Switched {
    /// The service decided: done, or why not.
    Done(Result<(), String>),
    /// No service is running, and none could be brought up.
    NoService,
    /// The service that is running is an earlier copy of the program, from before it kept the switches.
    Earlier,
}

/// Asks the running service to switch a crew on or off; for a start, a service that is not running
/// is brought up first. `by` is who asks (`crew::Who::word`). Waits for the answer, which on this
/// machine takes a few thousandths of a second: the places that switch a crew are not async.
pub fn crew_switch(crew: &str, on: bool, by: &str) -> Switched {
    use std::io::{BufRead, Write};
    // None: nothing answers at that port.
    let ask = |lock: &Lock| -> Option<Switched> {
        let mut stream = std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], lock.port)), Duration::from_secs(2)).ok()?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let hello = Hello::Crew { crew: crew.to_string(), on, by: by.to_string() };
        let mut line = serde_json::to_string(&First { token: lock.token.clone(), version: VERSION.to_string(), build: crate::copy::id().to_string(), follows: false, hello }).ok()?;
        line.push('\n');
        stream.write_all(line.as_bytes()).ok()?;
        let mut answer = String::new();
        let _ = std::io::BufReader::new(stream).read_line(&mut answer);
        Some(match serde_json::from_str::<ToClient>(&answer) {
            Ok(ToClient::Crew { ok: true, .. }) => Switched::Done(Ok(())),
            Ok(ToClient::Crew { ok: false, text }) => Switched::Done(Err(text)),
            // A service that does not know the question hangs up without a word.
            _ => Switched::Earlier,
        })
    };
    if let Some(said) = read_lock().and_then(|lock| ask(&lock)) {
        return said;
    }
    if !on {
        return Switched::NoService;
    }
    // The robots are run by the service and by nothing else, so a start brings it up.
    let _ = std::fs::remove_file(lock_path());
    if spawn_detached().is_err() {
        return Switched::NoService;
    }
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(150));
        if let Some(said) = read_lock().and_then(|lock| ask(&lock)) {
            return said;
        }
    }
    Switched::NoService
}

/// Set by a program whose screen opens its conversation again by itself when the service hands
/// over to a new copy (the window does). One that does not keeps the service it is attached to
/// from handing over until it has let go.
static FOLLOWS: AtomicBool = AtomicBool::new(false);

pub fn follows_a_move() {
    FOLLOWS.store(true, Ordering::Relaxed);
}

/// What a running service says of itself.
struct Answer {
    version: String,
    sessions: usize,
    build: String,
    replaced: bool,
}

/// The running service, if there is one that answers.
async fn running() -> Option<(Lock, Answer)> {
    let lock = read_lock()?;
    match ask(&lock, Hello::Ping).await {
        Ok(ToClient::Pong { version, sessions, build, replaced }) => Some((lock, Answer { version, sessions, build, replaced })),
        _ => None,
    }
}

fn spawn_detached() -> Result<()> {
    spawn_service(&std::env::current_exe()?)
}

fn spawn_service(exe: &std::path::Path) -> Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console of its own, and not in the terminal's process group, so closing the terminal leaves it running.
        // Do NOT combine DETACHED_PROCESS (0x08) with CREATE_NO_WINDOW (0x0800_0000): per Win32 docs,
        // Windows ignores CREATE_NO_WINDOW when DETACHED_PROCESS is set, allowing child console tools to flash a window.
        cmd.creation_flags(0x0000_0200 | 0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().context("could not start the background service")?;
    Ok(())
}

/// Whether a service left over from another version still has something that would be lost by
/// stopping it: a task running, a question waiting for an answer, or a window looking at a session.
/// Sessions that are only sitting there are saved on disk and can be resumed, so they do not count.
fn in_use(sessions: &[SessionInfo]) -> bool {
    sessions.iter().any(|s| s.busy || s.waiting || s.attached > 0 || s.repeating)
}

fn short_folder(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        trimmed.to_string()
    } else {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    }
}

/// Builds a human-readable, deduplicated list of every session, robot, background task, or client
/// currently keeping the background service busy or attached.
pub fn build_blockers(
    sessions: &[SessionDetail],
    bg_tasks: &[crate::bgtask::Task],
    at_work: usize,
    non_following_clients: usize,
    total_clients: usize,
) -> Vec<BlockerItem> {
    use crate::bgtask::State as BgState;
    let mut out = Vec::new();
    let active_bg: Vec<&crate::bgtask::Task> = bg_tasks
        .iter()
        .filter(|t| matches!(t.state, BgState::Running | BgState::Pausing | BgState::Stopping))
        .collect();
    let mut matched_bg = std::collections::HashSet::new();
    let mut saw_robot = false;
    let mut accounted_clients = 0usize;

    for s in sessions {
        accounted_clients = accounted_clients.saturating_add(s.attached);
        let bg = active_bg.iter().copied().find(|t| !t.live.is_empty() && t.live == s.id);
        let pending = s.repeating || !s.jobs.is_empty() || s.timers > 0;
        // Robots block the handover on the same conditions as other sessions.
        let holds = bg.is_some() || s.busy || s.waiting || pending || s.attached > 0;
        if !holds {
            continue;
        }
        let mut reasons: Vec<String> = Vec::new();
        if s.busy {
            reasons.push("working".to_string());
        }
        if s.waiting {
            reasons.push("waiting for your answer".to_string());
        }
        if s.repeating {
            reasons.push("repeat loop armed".to_string());
        }
        if !s.jobs.is_empty() {
            reasons.push(if s.jobs.len() == 1 {
                "1 background command".to_string()
            } else {
                format!("{} background commands", s.jobs.len())
            });
        }
        if s.timers > 0 {
            reasons.push(if s.timers == 1 {
                "1 active timer".to_string()
            } else {
                format!("{} active timers", s.timers)
            });
        }
        if s.attached > 0 {
            reasons.push(if s.attached == 1 {
                "1 open terminal/window".to_string()
            } else {
                format!("{} open terminals/windows", s.attached)
            });
        }
        let folder = short_folder(&s.cwd);
        if !folder.is_empty() {
            reasons.push(folder);
        }
        if let Some(task) = bg {
            matched_bg.insert(task.id.clone());
            let snippet = crate::tools::clip(task.start.task.lines().next().unwrap_or("").trim(), 48);
            let label = if snippet.is_empty() {
                format!("Background task {}", task.id)
            } else {
                format!("Background task {}: \"{}\"", task.id, snippet)
            };
            if reasons.is_empty() {
                reasons.push(task.state.word().to_string());
            }
            out.push(BlockerItem {
                kind: "bg_task".to_string(),
                id: task.id.clone(),
                label,
                detail: reasons.join(" · "),
                cwd: s.cwd.clone(),
                stoppable: true,
                busy: s.busy || task.busy,
                waiting: s.waiting || task.waiting,
                attached: s.attached,
                robot: false,
            });
            continue;
        }
        if s.robot {
            saw_robot = true;
            let name = crate::tools::clip(s.title.trim(), 48);
            let label = if name.is_empty() {
                format!("Crew robot / scheduled run ({})", s.id)
            } else {
                format!("Crew robot / scheduled run: \"{name}\"")
            };
            out.push(BlockerItem {
                kind: "robot".to_string(),
                id: s.id.clone(),
                label,
                detail: reasons.join(" · "),
                cwd: s.cwd.clone(),
                stoppable: true,
                busy: s.busy,
                waiting: s.waiting,
                attached: s.attached,
                robot: true,
            });
            continue;
        }
        let kind = if s.busy {
            "session_busy"
        } else if s.waiting {
            "session_waiting"
        } else if pending {
            "session_pending"
        } else {
            "session_attached"
        };
        let title = crate::tools::clip(s.title.trim(), 48);
        let label = if title.is_empty() {
            format!("Session {}", s.id)
        } else {
            format!("Session \"{title}\" ({})", s.id)
        };
        out.push(BlockerItem {
            kind: kind.to_string(),
            id: s.id.clone(),
            label,
            detail: reasons.join(" · "),
            cwd: s.cwd.clone(),
            stoppable: true,
            busy: s.busy,
            waiting: s.waiting,
            attached: s.attached,
            robot: false,
        });
    }

    for task in active_bg {
        if matched_bg.contains(&task.id) {
            continue;
        }
        let snippet = crate::tools::clip(task.start.task.lines().next().unwrap_or("").trim(), 48);
        let label = if snippet.is_empty() {
            format!("Background task {}", task.id)
        } else {
            format!("Background task {}: \"{}\"", task.id, snippet)
        };
        let mut parts = vec![task.state.word().to_string()];
        let folder = short_folder(&task.start.cwd.display().to_string());
        if !folder.is_empty() {
            parts.push(folder);
        }
        out.push(BlockerItem {
            kind: "bg_task".to_string(),
            id: task.id.clone(),
            label,
            detail: parts.join(" · "),
            cwd: task.start.cwd.display().to_string(),
            stoppable: true,
            busy: task.busy,
            waiting: task.waiting,
            attached: 0,
            robot: false,
        });
    }

    if at_work > 0 && !saw_robot {
        out.push(BlockerItem {
            kind: "work_in_progress".to_string(),
            id: String::new(),
            label: if at_work == 1 {
                "Crew robot or scheduled run starting".to_string()
            } else {
                format!("{at_work} crew robots or scheduled runs active")
            },
            detail: "in progress".to_string(),
            cwd: String::new(),
            stoppable: false,
            busy: true,
            waiting: false,
            attached: 0,
            robot: true,
        });
    }

    let extra = total_clients.saturating_sub(accounted_clients).max(if accounted_clients == 0 { non_following_clients } else { 0 });
    if extra > 0 {
        out.push(BlockerItem {
            kind: "client".to_string(),
            id: String::new(),
            label: if extra == 1 {
                "1 open terminal or window".to_string()
            } else {
                format!("{extra} open terminals or windows")
            },
            detail: "attached to the background service".to_string(),
            cwd: String::new(),
            stoppable: false,
            busy: false,
            waiting: false,
            attached: extra,
            robot: false,
        });
    }

    out
}

/// Compact one-line summary of what is currently holding the background service.
pub fn format_blockers_inline(blockers: &[BlockerItem], max_items: usize) -> String {
    if blockers.is_empty() {
        return String::new();
    }
    let cap = max_items.max(1);
    let mut parts: Vec<String> = blockers
        .iter()
        .take(cap)
        .map(|b| if b.detail.is_empty() { b.label.clone() } else { format!("{} ({})", b.label, b.detail) })
        .collect();
    if blockers.len() > cap {
        parts.push(format!("+{} more", blockers.len() - cap));
    }
    parts.join("; ")
}

/// Multi-line plain-text report of the background service and any active blockers.
pub fn format_status_text(status: &ServiceStatus) -> String {
    if !status.running {
        return format!("Background service: not running (this LS Code is {VERSION}).");
    }
    let pid_part = status.pid.map(|p| format!(" (PID {p})")).unwrap_or_default();
    let mut out = String::new();
    if status.stale {
        out.push_str(&format!(
            "Background service: LS Code {}{pid_part} — older than this LS Code ({}).\n",
            status.daemon_version, status.binary_version
        ));
    } else if status.newer_daemon {
        out.push_str(&format!(
            "Background service: LS Code {}{pid_part} — newer than this LS Code ({}).\n",
            status.daemon_version, status.binary_version
        ));
    } else {
        out.push_str(&format!("Background service: LS Code {}{pid_part} — up to date.\n", status.daemon_version));
    }
    if status.blockers.is_empty() {
        out.push_str(&format!(
            "Active blockers: none ({} saved/idle session{} in memory).\n",
            status.sessions_total,
            if status.sessions_total == 1 { "" } else { "s" }
        ));
        if status.stale {
            out.push_str("Switch now: run `lscode daemon restart` (or `/daemon restart`).");
        }
    } else {
        out.push_str(&format!(
            "Holding the service ({} item{}):\n",
            status.blockers.len(),
            if status.blockers.len() == 1 { "" } else { "s" }
        ));
        for b in &status.blockers {
            let detail = if b.detail.is_empty() { String::new() } else { format!(" — {}", b.detail) };
            out.push_str(&format!("  • {}{}\n", b.label, detail));
        }
        if status.stale {
            out.push_str("Stop a single item: `lscode daemon cancel <id>`  ·  Stop all & switch now: `lscode daemon restart --force`");
        } else {
            out.push_str("Stop a single item: `lscode daemon cancel <id>`  ·  Stop service: `lscode daemon stop`");
        }
    }
    out.trim_end().to_string()
}

/// A service that is an earlier copy of the program, kept because it is in the middle of something.
#[derive(Debug, Clone)]
pub struct Kept {
    /// It hands over to the new copy by itself when its work is done. A service from before they
    /// could has to be restarted by the user.
    pub by_itself: bool,
    /// Version reported by the older running service.
    pub daemon_version: String,
    /// What to tell the user, in a terminal's words.
    pub note: String,
}

/// Whether a running service is an earlier copy of the program than this process, to be replaced.
/// `outdated` is this process's own state: when it is itself the old copy (the program was updated
/// while it ran), the service is the newer of the two, or soon will be, and is left alone.
fn is_stale(service: &Answer, mine: &str, outdated: bool) -> bool {
    if outdated {
        false
    } else if service.version != VERSION {
        // Never let an older copy (e.g. a second install) stop and downgrade a newer running service.
        !crate::update::newer(&service.version, VERSION)
    } else if service.build.is_empty() {
        // From before services said which copy they are: older than a program that knows its own.
        !mine.is_empty()
    } else {
        // Another copy of the same version is only stale once its own file has been replaced; a
        // second installation in another folder is somebody else's and stays.
        service.build != mine && service.replaced
    }
}

fn kept_note(service: &Answer, busy: bool, blockers: &[BlockerItem]) -> Kept {
    let which = if service.version == VERSION { "the copy of LS Code from before the update".to_string() } else { format!("LS Code {} (this is {VERSION})", service.version) };
    let why = if !blockers.is_empty() {
        format!("of: {}", format_blockers_inline(blockers, 3))
    } else if busy {
        "it has work in progress".to_string()
    } else {
        "the session you opened lives in it".to_string()
    };
    // Only a service that has seen another copy in its own place hands over. One from before
    // services could, and one that was installed somewhere else (its file is still there), do not.
    let by_itself = service.replaced;
    let note = if by_itself {
        if !blockers.is_empty() {
            format!("The background service is still {which}, kept running because {why}. It hands over to the new one by itself once that finishes, or run /daemon (or `lscode daemon restart --force`) to stop them and switch now.")
        } else {
            format!("The background service is still {which}, kept running because {why}. It hands over to the new one by itself, as soon as nothing is running in it and no terminal has a session open in it. Run /daemon or `lscode daemon restart --force` to inspect or switch now.")
        }
    } else if !blockers.is_empty() {
        format!("The background service is still {which}, kept running because {why}. Crews, scheduled tasks and anything added since work the old way until it is restarted: run /daemon, `lscode daemon restart --force`, or `lscode daemon stop` to switch now.")
    } else {
        format!("The background service is still {which}, kept running because {why}. Crews, scheduled tasks and anything added since work the old way until it is restarted: when that work is done, close LS Code and run  lscode daemon stop  (or  lscode daemon restart --force  ), then open it again.")
    };
    Kept { by_itself, daemon_version: service.version.clone(), note }
}

/// Fetches detailed session/blocker info from a running service, falling back seamlessly to
/// `Hello::List` when talking to an older daemon (such as 0.56.5) that predates `Hello::Status`.
async fn query_blockers(lock: &Lock, service: &Answer) -> (Vec<BlockerItem>, usize, usize, bool) {
    let bg_tasks = tokio::task::spawn_blocking(crate::bgtask::all).await.unwrap_or_default();
    if let Ok(ToClient::Status(details)) = ask(lock, Hello::Status).await {
        let blockers = build_blockers(&details.sessions, &bg_tasks, details.at_work, details.non_following_clients, details.clients);
        let busy = !blockers.is_empty();
        return (blockers, details.sessions.len(), details.clients, busy);
    }
    match ask(lock, Hello::List).await {
        Ok(ToClient::Sessions(list)) => {
            let details: Vec<SessionDetail> = list.iter().cloned().map(SessionDetail::from).collect();
            let attached_total: usize = list.iter().map(|s| s.attached).sum();
            let blockers = build_blockers(&details, &bg_tasks, 0, 0, attached_total);
            let busy = in_use(&list) || !blockers.is_empty();
            (blockers, list.len(), attached_total, busy)
        }
        _ => {
            // Could not query sessions: assume active work rather than silently cutting off an older service.
            let blockers = build_blockers(&[], &bg_tasks, 0, 0, 0);
            (blockers, service.sessions, 0, service.sessions > 0 || !bg_tasks.is_empty())
        }
    }
}

struct StartGuard(PathBuf);

impl Drop for StartGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn try_acquire_start_guard() -> Option<StartGuard> {
    let path = home_dir().join("daemon.start.lock");
    let _ = std::fs::create_dir_all(home_dir());
    // Clear abandoned lock older than 15 seconds.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(15)) {
            let _ = std::fs::remove_file(&path);
        }
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()
        .map(|_| StartGuard(path))
}

/// Makes sure a service of this copy of the program is running and returns how to reach it, with a
/// note for the user when it could not be. A service that is an earlier copy is replaced, unless it
/// is in the middle of something (or `keep` says a session inside it is about to be opened): then
/// it is kept, and the note says what that means.
async fn ensure(keep: bool) -> Result<(Lock, Option<Kept>)> {
    if let Some((lock, service)) = running().await {
        if !is_stale(&service, crate::copy::id(), crate::copy::replaced_by().is_some()) {
            return Ok((lock, None));
        }
        let (blockers, _, _, busy) = if service.sessions > 0 {
            query_blockers(&lock, &service).await
        } else {
            let bg_tasks = tokio::task::spawn_blocking(crate::bgtask::all).await.unwrap_or_default();
            let blockers = build_blockers(&[], &bg_tasks, 0, 0, 0);
            let has_bg = !blockers.is_empty();
            (blockers, 0, 0, has_bg)
        };
        if keep || busy {
            return Ok((lock, Some(kept_note(&service, busy, &blockers))));
        }
        let _ = ask(&lock, Hello::Stop).await;
        // Give it a moment to let go of its port and files.
        for _ in 0..35 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if running().await.is_none() {
                break;
            }
        }
    }
    // Serialize cold daemon spawns across concurrent clients (app + channels + voice + CLI)
    // so two daemons never spawn simultaneously and overwrite each other's lock file.
    let _guard = match try_acquire_start_guard() {
        Some(g) => Some(g),
        None => {
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if let Some((lock, _)) = running().await {
                    return Ok((lock, None));
                }
            }
            try_acquire_start_guard()
        }
    };
    if let Some((lock, service)) = running().await {
        if !is_stale(&service, crate::copy::id(), crate::copy::replaced_by().is_some()) {
            return Ok((lock, None));
        }
    }
    let _ = std::fs::remove_file(lock_path());
    spawn_detached()?;
    // Fast ramp-up polling avoids a fixed 150ms dead wait on cold daemon start.
    for attempt in 0..64 {
        let wait_ms = match attempt {
            0 => 20,
            1 => 30,
            2 => 50,
            3 => 80,
            _ => 150,
        };
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        if let Some((lock, _)) = running().await {
            return Ok((lock, None));
        }
    }
    bail!("the background service did not start")
}

/// Fast synchronous check whether the daemon owning `pid` is currently reachable on loopback.
pub fn is_daemon_pid_alive(pid: u32) -> bool {
    let Some(lock) = read_lock() else { return false };
    if lock.pid != pid {
        return false;
    }
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], lock.port)),
        Duration::from_millis(120),
    )
    .is_ok()
}

/// Fast synchronous check whether any LS Code daemon is currently reachable on loopback.
pub fn is_running_sync() -> bool {
    let Some(lock) = read_lock() else { return false };
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], lock.port)),
        Duration::from_millis(120),
    )
    .is_ok()
}

/// Brings the background service up if it is not running. Crews and scheduled tasks are run by it.
pub async fn up() -> Result<()> {
    ensure(false).await.map(|_| ())
}

/// Best-effort notification to any running background service that this device signed in or signed
/// out, so it immediately drops cached auth/startup state and refreshes live sessions.
pub async fn notify_auth_changed() {
    let Some((lock, _)) = running().await else { return };
    let _ = ask(&lock, Hello::AuthChanged).await;
}

/// Sends a channel control or outbound delivery command to the running background service.
/// Starts the service automatically when `start_if_needed` is true.
pub async fn channel_rpc(action: &str, payload: serde_json::Value, start_if_needed: bool) -> Result<serde_json::Value, String> {
    let lock = if start_if_needed {
        ensure(false).await.map_err(|e| format!("Could not start LS Code background service: {e}"))?.0
    } else {
        match running().await {
            Some((l, _)) => l,
            None => return Err("LS Code background service is not running.".to_string()),
        }
    };
    let (mut lines, _write) = dial(&lock, Hello::Channel { action: action.to_string(), payload })
        .await
        .map_err(|e| format!("Could not talk to background service: {e}"))?;
    let line = tokio::time::timeout(Duration::from_secs(35), lines.next_line())
        .await
        .map_err(|_| "Timed out waiting for background service.".to_string())?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Background service closed the connection.".to_string())?;
    match serde_json::from_str::<ToClient>(&line).map_err(|e| e.to_string())? {
        ToClient::Channel { ok: true, data, .. } => Ok(data),
        ToClient::Channel { ok: false, error, .. } => Err(error.unwrap_or_else(|| "Channel action failed.".to_string())),
        ToClient::Error(e) => Err(e),
        _ => Err("Unexpected response from background service (it may be an older version; restart LS Code).".to_string()),
    }
}

/// Asks the background service to do something with background tasks (see `bgtask::act`). Starts the
/// service when `start_if_needed` is true.
pub async fn background_rpc(action: &str, payload: serde_json::Value, start_if_needed: bool) -> Result<serde_json::Value, String> {
    let lock = if start_if_needed {
        ensure(false).await.map_err(|e| format!("Could not start the LS Code background service: {e}"))?.0
    } else {
        match running().await {
            Some((l, _)) => l,
            None => return Err("The LS Code background service is not running.".to_string()),
        }
    };
    let (mut lines, _write) = dial(&lock, Hello::Background { action: action.to_string(), payload })
        .await
        .map_err(|e| format!("Could not talk to the background service: {e}"))?;
    // Starting a task opens a session, which can take a while on a cold service.
    let line = tokio::time::timeout(Duration::from_secs(90), lines.next_line())
        .await
        .map_err(|_| "Timed out waiting for the background service.".to_string())?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The background service closed the connection. It may be an older copy of LS Code: close LS Code and open it again.".to_string())?;
    match serde_json::from_str::<ToClient>(&line).map_err(|e| e.to_string())? {
        ToClient::Background { ok: true, data, .. } => Ok(data),
        ToClient::Background { ok: false, error, .. } => Err(error.unwrap_or_else(|| "The background task action failed.".to_string())),
        ToClient::Error(e) => Err(e),
        _ => Err("Unexpected answer from the background service (it may be an older copy; close LS Code and open it again).".to_string()),
    }
}

/// Executes a Jarvis Voice tool RPC directly against the running background service.
pub async fn voice_rpc(action: &str, payload: serde_json::Value, start_if_needed: bool) -> Result<serde_json::Value, String> {
    let lock = if start_if_needed {
        ensure(false).await.map_err(|e| format!("Could not start the LS Code background service: {e}"))?.0
    } else {
        match running().await {
            Some((l, _)) => l,
            None => return Err("The LS Code background service is not running.".to_string()),
        }
    };
    let (mut lines, _write) = dial(&lock, Hello::Voice { action: action.to_string(), payload })
        .await
        .map_err(|e| format!("Could not talk to the background service: {e}"))?;
    let line = tokio::time::timeout(Duration::from_secs(60), lines.next_line())
        .await
        .map_err(|_| "Timed out waiting for the background service.".to_string())?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The background service closed the connection. Restart LS Code to enable Voice tools.".to_string())?;
    match serde_json::from_str::<ToClient>(&line).map_err(|e| e.to_string())? {
        ToClient::Voice { ok: true, data, .. } => Ok(data),
        ToClient::Voice { ok: false, error, .. } => Err(error.unwrap_or_else(|| "The voice action failed.".to_string())),
        ToClient::Error(e) => Err(e),
        _ => Err("Unexpected response from background service (it may be an older copy; restart LS Code).".to_string()),
    }
}

pub struct Link {
    pub collaboration: bool,
    pub collaboration_rounds: bool,
    pub collaboration_team: bool,
    pub handle: EngineHandle,
    pub events: mpsc::UnboundedReceiver<Event>,
    pub session: String,
    pub cwd: PathBuf,
    /// False when this is an earlier session being shown again.
    pub fresh: bool,
    /// The service is an earlier copy of the program that was kept; see [`Kept`].
    pub kept: Option<Kept>,
    /// Set when the stream of events ended because the service handed over to a new copy of the
    /// program: the conversation is saved, and is opened again in the new service.
    pub moved: Arc<AtomicBool>,
    /// Account, feature flags, and model list supplied by the daemon (avoids duplicate `connect()`).
    pub startup: Option<AttachedStartup>,
}

/// Starts or attaches to a session in the background service.
pub async fn open(hello: Hello) -> Result<Link> {
    // Opening a session that is already inside the service must not replace the service under it.
    let (lock, kept) = ensure(matches!(hello, Hello::Attach { .. })).await?;
    open_link(&lock, hello, kept).await
}

// Older daemons recorded the Replayed marker from editing a message in the
// middle of the log. That marker follows Cleared, but the actual attach marker
// follows the current state snapshot. The two can be many reads apart.
#[derive(Default)]
struct AttachReplay {
    after_clear: bool,
    live: bool,
}

impl AttachReplay {
    fn accept(&mut self, event: &Event) -> bool {
        if !self.live {
            match event {
                Event::Cleared => self.after_clear = true,
                Event::State(_) => self.after_clear = false,
                Event::Replayed { pending: None, busy_since_ms: None, .. } if self.after_clear => return false,
                Event::Replayed { .. } => self.live = true,
                _ => {}
            }
        }
        true
    }
}

async fn open_link(lock: &Lock, hello: Hello, kept: Option<Kept>) -> Result<Link> {
    let (mut lines, mut write) = dial(lock, hello).await?;
    // Creating a session connects quickly from cache or LessStrict without waiting on MCP servers.
    let first = tokio::time::timeout(Duration::from_secs(30), lines.next_line()).await.map_err(|_| anyhow!("the background service did not answer"))??.ok_or_else(|| anyhow!("the background service closed the connection"))?;
    let (session, cwd, fresh, collaboration, collaboration_rounds, collaboration_team, startup) = match serde_json::from_str::<ToClient>(&first)? {
        ToClient::Attached { session, cwd, fresh, collaboration, collaboration_rounds, collaboration_team, startup } => (session, PathBuf::from(cwd), fresh, collaboration, collaboration_rounds, collaboration_team, startup),
        ToClient::Error(e) => bail!(e),
        _ => bail!("unexpected answer from the background service"),
    };
    let (evt_tx, evt_rx) = mpsc::unbounded_channel::<Event>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ToDaemon>();
    let moved = Arc::new(AtomicBool::new(false));
    let saw_move = moved.clone();
    tokio::spawn(async move {
        let mut replay = AttachReplay::default();
        while let Ok(Some(line)) = lines.next_line().await {
            match serde_json::from_str::<ToClient>(&line) {
                Ok(ToClient::Event(ev)) => {
                    if replay.accept(&ev) && evt_tx.send(ev).is_err() {
                        break;
                    }
                }
                Ok(ToClient::Done) => break,
                // Noted before the stream ends, so whoever reads its end knows why.
                Ok(ToClient::Moved) => {
                    saw_move.store(true, Ordering::Relaxed);
                    break;
                }
                _ => {}
            }
        }
    });
    tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let leaving = matches!(msg, ToDaemon::Detach | ToDaemon::End);
            let Ok(mut line) = serde_json::to_string(&msg) else { continue };
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() || leaving {
                let _ = write.shutdown().await;
                break;
            }
        }
    });
    Ok(Link { handle: EngineHandle::remote(out_tx), events: evt_rx, session, cwd, fresh, kept, moved, startup, collaboration, collaboration_rounds, collaboration_team })
}

/// Exercise the Window protocol with an already-running synthetic engine. Only
/// discovery and service startup are omitted. Both endpoints use the standard
/// session, authentication, peer identity, command and event paths.
#[cfg(test)]
pub(crate) async fn test_window_link(handle: EngineHandle, events: mpsc::UnboundedReceiver<Event>, cwd: PathBuf) -> Link {
    crate::copy::note();
    tokio::task::spawn_blocking(crate::peer::note).await.unwrap();
    let sessions = Sessions::default();
    let startup = AttachedStartup { signed_in: false, remote: crate::api::RemoteConfig::guest(), models: Vec::new(), offline_note: None };
    let preloaded = events.len() as u64;
    let session = register_session(&sessions, cwd, false, handle, events, Arc::new(Mutex::new(startup)));
    // Preloaded tests exercise replay, never a race with the live subscription.
    tokio::time::timeout(Duration::from_secs(5), async {
        while session.shared.lock().unwrap().seq < preloaded {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let token = Arc::new(format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()));
    let lock = Lock {
        port: listener.local_addr().unwrap().port(),
        token: token.to_string(),
        pid: std::process::id(),
        version: VERSION.to_string(),
    };
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        drop(listener);
        let (moved_tx, moved) = watch::channel(false);
        serve_client(stream, sessions, token, Clients::default(), crate::remote::SharedRemote::default(), moved).await;
        drop(moved_tx);
    });
    let hello = Hello::Attach { session: Some(session.id.clone()) };
    let link = open_link(&lock, hello, None).await.unwrap();
    assert_eq!(link.session, session.id);
    assert!(link.handle.is_remote() && link.collaboration && link.collaboration_rounds && link.collaboration_team && !link.fresh);
    link
}

pub async fn list() -> Result<Vec<SessionInfo>> {
    // Query Hello::List directly over one connection instead of Ping + List (cuts local TCP RTTs in half).
    let Some(lock) = read_lock() else { return Ok(Vec::new()) };
    match ask(&lock, Hello::List).await {
        // The user's own sessions: a robot's turn is not something to open or carry on with.
        Ok(ToClient::Sessions(s)) => Ok(s.into_iter().filter(|s| !s.robot).collect()),
        _ => Ok(Vec::new()),
    }
}

/// Turns remote control on or off in the running service (None only asks). Returns (on, status),
/// or None when the service is not running.
pub async fn remote(enabled: Option<bool>) -> Option<(bool, String)> {
    let (lock, _) = running().await?;
    match ask(&lock, Hello::Remote { enabled }).await {
        Ok(ToClient::Remote { enabled, status }) => Some((enabled, status)),
        _ => None,
    }
}

/// Stops the service. Returns false when none was running.
pub async fn stop() -> Result<bool> {
    let Some((lock, _)) = running().await else { return Ok(false) };
    let _ = ask(&lock, Hello::Stop).await;
    Ok(true)
}

/// Stops the service and waits up to `timeout` for it to finish flushing and exit cleanly.
pub async fn stop_and_wait(timeout: Duration) -> Result<bool> {
    let Some((lock, _)) = running().await else { return Ok(false) };
    let _ = ask(&lock, Hello::Stop).await;
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if running().await.is_none() {
            break;
        }
    }
    Ok(true)
}

/// Inspects the running background service and lists every exact session, background task, robot,
/// or attached terminal/window currently holding it. Works seamlessly against older daemons too.
pub async fn inspect() -> ServiceStatus {
    let replaced_local = crate::copy::replaced_by().is_some();
    let Some((lock, service)) = running().await else {
        return ServiceStatus {
            running: false,
            pid: None,
            daemon_version: String::new(),
            binary_version: VERSION.to_string(),
            stale: false,
            newer_daemon: false,
            replaced_on_disk: replaced_local,
            by_itself: false,
            blockers: Vec::new(),
            sessions_total: 0,
            attached_clients: 0,
            active_bg_tasks: 0,
        };
    };
    let (blockers, sessions_total, attached_clients, _) = query_blockers(&lock, &service).await;
    let active_bg_tasks = blockers.iter().filter(|b| b.kind == "bg_task").count();
    let stale = is_stale(&service, crate::copy::id(), replaced_local);
    let newer_daemon = crate::update::newer(&service.version, VERSION);
    ServiceStatus {
        running: true,
        pid: Some(lock.pid),
        daemon_version: service.version,
        binary_version: VERSION.to_string(),
        stale,
        newer_daemon,
        replaced_on_disk: service.replaced || replaced_local,
        by_itself: service.replaced,
        blockers,
        sessions_total,
        attached_clients,
        active_bg_tasks,
    }
}

/// Cancels active work in a specific session (or pauses/stops a background task by ID).
/// Falls back cleanly to `Hello::Attach` + `ToDaemon::Cancel`/`End` on older daemons without `CancelSession`.
pub async fn stop_session(id: &str, end: bool) -> Result<String> {
    let id = id.trim();
    if id.is_empty() {
        bail!("Specify a session or background task ID to stop.");
    }
    if crate::bgtask::valid_id(id) {
        let action = if end { "stop" } else { "pause" };
        match background_rpc(action, serde_json::json!({ "id": id }), false).await {
            Ok(_) => return Ok(format!("{} background task {id}.", if end { "Stopped" } else { "Paused" })),
            Err(e) => bail!("{e}"),
        }
    }
    let Some((lock, _)) = running().await else {
        bail!("The background service is not running.");
    };
    match ask(&lock, Hello::CancelSession { id: id.to_string(), end }).await {
        Ok(ToClient::Done) => Ok(format!("{} session {id}.", if end { "Stopped" } else { "Cancelled active work in" })),
        Ok(ToClient::Error(e)) => bail!("{e}"),
        _ => {
            // Backwards compatibility with older daemons (e.g. 0.56.5) that predate Hello::CancelSession:
            // attach briefly and send Cancel / End directly.
            let (mut lines, mut write) = dial(&lock, Hello::Attach { session: Some(id.to_string()) }).await?;
            let first = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
                .await
                .map_err(|_| anyhow!("The background service did not answer."))??
                .ok_or_else(|| anyhow!("The background service closed the connection."))?;
            match serde_json::from_str::<ToClient>(&first)? {
                ToClient::Attached { .. } => {
                    let msg = if end { ToDaemon::End } else { ToDaemon::Cancel };
                    let mut line = serde_json::to_string(&msg)?;
                    line.push('\n');
                    write.write_all(line.as_bytes()).await?;
                    if !end {
                        let mut detach = serde_json::to_string(&ToDaemon::Detach)?;
                        detach.push('\n');
                        let _ = write.write_all(detach.as_bytes()).await;
                    }
                    let _ = write.shutdown().await;
                    Ok(format!("{} session {id}.", if end { "Stopped" } else { "Cancelled active work in" }))
                }
                ToClient::Error(e) => bail!("{e}"),
                _ => bail!("Unexpected response from background service."),
            }
        }
    }
}

/// Outcome of [`restart`].
#[derive(Debug)]
pub enum RestartOutcome {
    Started { version: String },
    Switched { from_version: String, to_version: String, stopped_blockers: usize },
    Blocked { status: ServiceStatus },
}

/// Restarts the background service cleanly onto `target_exe` (or the current executable).
/// When `force` is false and active work/terminals are holding the service, returns
/// [`RestartOutcome::Blocked`] with the exact blocker list instead of interrupting work.
pub async fn restart(force: bool, target_exe: Option<&std::path::Path>) -> Result<RestartOutcome> {
    let status = inspect().await;
    if status.running && !force && !status.blockers.is_empty() {
        return Ok(RestartOutcome::Blocked { status });
    }
    let was_running = status.running;
    let from_version = status.daemon_version.clone();
    let stopped_blockers = status.blockers.len();
    if was_running {
        let _ = stop_and_wait(Duration::from_secs(8)).await?;
    }
    let _ = std::fs::remove_file(lock_path());
    let exe = match target_exe {
        Some(p) => p.to_path_buf(),
        None => crate::update::exe_path().unwrap_or(std::env::current_exe()?),
    };
    spawn_service(&exe)?;
    for attempt in 0..64 {
        let wait_ms = match attempt {
            0 => 40,
            1 => 60,
            2 => 100,
            _ => 150,
        };
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        if let Some((_, ans)) = running().await {
            return Ok(if was_running {
                RestartOutcome::Switched { from_version, to_version: ans.version, stopped_blockers }
            } else {
                RestartOutcome::Started { version: ans.version }
            });
        }
    }
    bail!("The background service did not start after restart.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Totals;

    #[test]
    fn a_reader_that_comes_back_in_the_middle_of_an_answer_gets_only_the_rest() {
        let mut log = Vec::new();
        let mut cuts = std::collections::BTreeMap::new();
        let mut put = |seq: u64, ev: Event| record_cut(&mut log, &mut cuts, seq, &Arc::new(ev));
        put(1, Event::Notice("start".into()));
        put(2, Event::Text("Hel".into()));
        put(3, Event::Text("lo, ".into()));
        put(4, Event::Reasoning("thinking".into())); // numbered, not kept
        put(5, Event::Text("wörld".into()));
        put(6, Event::Notice("end".into()));
        put(7, Event::Text("Next.".into()));
        let texts = |after: u64| -> Vec<(u64, String)> {
            unseen(&log, &cuts, after)
                .into_iter()
                .map(|(seq, ev)| match ev.as_ref() {
                    Event::Text(t) => (seq, t.clone()),
                    Event::Notice(t) => (seq, format!("[{t}]")),
                    _ => (seq, "?".to_string()),
                })
                .collect()
        };
        let all = |rest: &str| vec![(5, rest.to_string()), (6, "[end]".to_string()), (7, "Next.".to_string())];
        assert_eq!(texts(1), all("Hello, wörld"), "nothing of the answer was seen");
        assert_eq!(texts(2), all("lo, wörld"), "the first piece is not sent again");
        assert_eq!(texts(3), all("wörld"));
        assert_eq!(texts(4), all("wörld"), "a number that belongs to nothing kept changes nothing");
        assert_eq!(texts(5), vec![(6, "[end]".to_string()), (7, "Next.".to_string())]);
        assert_eq!(texts(6), vec![(7, "Next.".to_string())], "the next answer is whole");
        assert!(texts(7).is_empty());
        assert_eq!(texts(0).len(), 4, "from the start: everything");
    }

    #[test]
    fn an_older_service_is_only_kept_while_it_is_in_the_middle_of_something() {
        let s = |busy, waiting, attached| SessionInfo { id: "s".into(), cwd: ".".into(), title: String::new(), busy, waiting, attached, idle_secs: 60, robot: false, saved: String::new(), repeating: false, alert: None };
        assert!(!in_use(&[]), "nothing in it");
        assert!(!in_use(&[s(false, false, 0), s(false, false, 0)]), "sessions that only sit there are saved on disk");
        assert!(in_use(&[s(false, false, 0), s(true, false, 0)]), "a task is running");
        assert!(in_use(&[s(false, true, 0)]), "a question is waiting");
        assert!(in_use(&[s(false, false, 1)]), "a window is looking at it");
    }

    #[test]
    fn a_replaced_service_hands_over_only_when_nothing_of_the_users_is_cut_off() {
        let s = |robot, busy, waiting, pending_work| Held { robot, busy, waiting, pending_work };
        let quiet = s(false, false, false, false);
        let new_window = ("new".to_string(), true);
        assert_eq!(readiness(&[], &[], "old", 0), Readiness::Ready, "nothing in it, nobody attached");
        assert_eq!(readiness(&[quiet], &[new_window.clone()], "old", 0), Readiness::Ready, "a window that is the new copy carries on in the new service");

        assert_eq!(readiness(&[s(false, true, false, false)], &[new_window.clone()], "old", 0), Readiness::NotNow, "the user's task is running");
        assert_eq!(readiness(&[s(false, false, true, false)], &[], "old", 0), Readiness::NotNow, "a question waits for the user");
        assert_eq!(readiness(&[s(false, false, false, true)], &[], "old", 0), Readiness::NotNow, "a timer or a command of a conversation would be lost");
        assert_eq!(readiness(&[quiet], &[("old".to_string(), true)], "old", 0), Readiness::NotNow, "a window that is still the old copy stays with the old service");
        assert_eq!(readiness(&[quiet], &[("new".to_string(), false)], "old", 0), Readiness::NotNow, "a terminal does not follow");
        assert_eq!(readiness(&[quiet], &[(String::new(), false)], "old", 0), Readiness::NotNow, "a client from before any of this");
        assert_eq!(readiness(&[quiet], &[new_window.clone(), ("old".to_string(), true)], "old", 0), Readiness::NotNow, "one window that cannot follow is enough");

        // Robots and scheduled runs finish what they are at, and nothing new is started meanwhile.
        assert_eq!(readiness(&[s(true, true, false, false)], &[], "old", 1), Readiness::Winding);
        assert_eq!(readiness(&[], &[new_window.clone()], "old", 1), Readiness::Winding, "a turn that is starting and has no session yet");
        assert_eq!(readiness(&[s(true, false, true, false)], &[], "old", 0), Readiness::Winding, "a robot's question is not the user's");
        // While the user works, robots are not kept waiting for a hand-over that cannot happen yet.
        assert_eq!(readiness(&[s(true, true, false, false), s(false, true, false, false)], &[new_window], "old", 1), Readiness::NotNow);
    }

    #[test]
    fn an_earlier_copy_of_the_service_is_told_from_this_one() {
        let a = |version: &str, build: &str, replaced| Answer { version: version.into(), sessions: 1, build: build.into(), replaced };
        assert!(!is_stale(&a(VERSION, "me", false), "me", false), "the same copy");
        assert!(is_stale(&a("0.0.1", "x", false), "me", false), "another version");
        assert!(is_stale(&a(VERSION, "", false), "me", false), "from before a service said which copy it is");
        assert!(!is_stale(&a(VERSION, "", false), "", false), "this program could not read its own file either");
        assert!(is_stale(&a(VERSION, "old", true), "me", false), "the same version, and its file has been replaced");
        assert!(!is_stale(&a(VERSION, "other", false), "me", false), "a second installation in another folder");
        assert!(!is_stale(&a("9.9.9", "new", false), "me", true), "this process is the old copy: the service is left alone");
        assert!(!is_stale(&a("9.9.9", "new", false), "me", false), "never downgrade a newer running service from an older copy");

        // A service that can hand over by itself is not something the user has to do anything about.
        let by_itself = kept_note(&a(VERSION, "old", true), true, &[]);
        assert!(by_itself.by_itself && by_itself.note.contains("by itself") && !by_itself.note.contains("daemon stop"));
        let by_hand = kept_note(&a("0.1.2", "", false), true, &[]);
        assert!(!by_hand.by_itself && by_hand.note.contains("lscode daemon stop") && by_hand.note.contains("LS Code 0.1.2"));
        let elsewhere = kept_note(&a("0.1.2", "its-own", false), true, &[]);
        assert!(!elsewhere.by_itself, "a service whose own file was not replaced will not hand over, whatever version it is");
        let same_number = kept_note(&a(VERSION, "", false), false, &[]);
        assert!(!same_number.by_itself && same_number.note.contains("from before the update") && same_number.note.contains("the session you opened lives in it"));

        // When exact blockers are known, kept_note names them explicitly so users see what is holding handover.
        let s = SessionDetail {
            id: "s1234567".into(),
            cwd: "/home/ubuntu/myproj".into(),
            title: "Dnox.io".into(),
            busy: true,
            waiting: false,
            attached: 1,
            idle_secs: 4,
            robot: false,
            saved: String::new(),
            repeating: true,
            jobs: vec!["npm run dev".into()],
            timers: 1,
        };
        let blockers = build_blockers(&[s], &[], 0, 1, 1);
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].kind, "session_busy");
        assert!(blockers[0].label.contains("Dnox.io") && blockers[0].detail.contains("working") && blockers[0].detail.contains("repeat loop") && blockers[0].detail.contains("1 background command"));
        let detailed = kept_note(&a("0.56.5", "old", true), true, &blockers);
        assert!(detailed.note.contains("Dnox.io") && detailed.note.contains("lscode daemon restart --force") && detailed.note.contains("by itself"));
    }

    #[test]
    fn nothing_is_started_while_the_gate_is_shut() {
        // The gate is one for the whole program, so this test is the only one that touches it.
        let turn = begin_work().expect("open at the start");
        assert_eq!(shut_gate(true), 1, "one turn is still at work when the gate shuts");
        assert!(begin_work().is_none(), "no second turn is started");
        drop(turn);
        assert_eq!(shut_gate(true), 0, "the turn that was running has ended");
        shut_gate(false);
        assert!(begin_work().is_some(), "and after the gate opens again, work starts as before");
    }

    #[test]
    fn a_service_from_before_these_fields_is_still_understood() {
        let old: ToClient = serde_json::from_str(r#"{"pong":{"version":"0.39.0","sessions":2}}"#).unwrap();
        assert!(matches!(old, ToClient::Pong { build, replaced: false, sessions: 2, .. } if build.is_empty()));
        let first: First = serde_json::from_str(r#"{"token":"t","version":"0.39.0","op":"ping"}"#).unwrap();
        assert!(first.build.is_empty() && !first.follows && matches!(first.hello, Hello::Ping));
        assert_eq!(serde_json::to_string(&ToClient::Moved).unwrap(), r#""moved""#);
    }

    #[test]
    fn collaboration_reconnects_only_active_participants_and_detects_old_servers() {
        let old: ToClient = serde_json::from_str(r#"{"attached":{"session":"x","cwd":".","fresh":true}}"#).unwrap();
        assert!(matches!(old, ToClient::Attached { collaboration:false, collaboration_rounds:false, collaboration_team:false,.. }));
        let single: ToClient = serde_json::from_str(r#"{"attached":{"session":"s","cwd":".","fresh":false,"collaboration":true}}"#).unwrap();
        assert!(matches!(single, ToClient::Attached { collaboration:true, collaboration_rounds:false, collaboration_team:false,.. }));
        let rounds: ToClient = serde_json::from_str(r#"{"attached":{"session":"s","cwd":".","fresh":false,"collaboration":true,"collaboration_rounds":true}}"#).unwrap();
        assert!(matches!(rounds, ToClient::Attached { collaboration:true, collaboration_rounds:true, collaboration_team:false,.. }));
        let mut state = Current::default();
        state.note(&Event::TurnStarted);
        state.note(&Event::ToolProgress {id:"collaboration/run/0/planning".into(),text:"planning".into()});
        for (slot, stage) in [(1,"queued"), (0,"working"), (1,"done"), (100,"working")] {
            state.note(&Event::ToolProgress {id:format!("collaboration/run/{slot}/{stage}"),text:stage.to_string()});
        }
        state.note(&Event::ToolProgress {id:"collaboration/old/1/working".into(),text:"late".into()});
        assert_eq!(state.all().len(),2);
        assert!(matches!(&state.all()[1],Event::ToolProgress{text,..} if text=="done"));
        state.note(&Event::TurnFinished(crate::agent::TurnEnd::Done));
        state.note(&Event::ToolProgress {id:"collaboration/run/1/working".into(),text:"late".into()});
        assert!(state.all().is_empty());
        state.note(&Event::ToolProgress {id:"collaboration/run/0/recovered".into(),text:"draft".into()});
        assert_eq!(state.all().len(), 1);
        state.note(&Event::TurnStarted);
        state.note(&Event::ToolProgress {id:"collaboration/run/0/recovered".into(),text:"draft".into()});
        assert!(state.all().is_empty());
    }

    #[test]
    fn long_collaboration_replay_keeps_stop_available_after_turn_start_scrolls_off() {
        let mut log = Vec::new();
        record(&mut log, 1, &Arc::new(Event::TurnStarted));
        let notice = Arc::new(Event::Notice("Round finished".into()));
        for n in 2..(MAX_LOG as u64 + 600) {
            record(&mut log, n, &notice);
        }
        assert!(matches!(log[0].1.as_ref(), Event::Notice(_)));
        let active = replay_history(&log, true);
        assert!(matches!(active[0].1.as_ref(), Event::TurnStarted));
        assert_eq!(active.len(), log.len() + 1);
        assert_eq!(replay_history(&log, false).len(), log.len());
        assert_eq!(replay_history(&active, true).len(), active.len());
    }

    #[tokio::test]
    async fn collaboration_recovery_precedes_first_window_attach_without_starting_a_turn() {
        let (handle, _commands) = EngineHandle::detached();
        let (tx, events) = mpsc::unbounded_channel();
        let state = serde_json::from_value(serde_json::json!({"session":"saved","model":"lead","mode":"ask"})).unwrap();
        tx.send(Event::Cleared).unwrap();
        tx.send(Event::UserMessage("Earlier request".into())).unwrap();
        tx.send(Event::State(state)).unwrap();
        let progress = Event::ToolProgress {
            id: "collaboration/run/0/recovered".into(),
            text: serde_json::json!({"session":"saved","run":"run","member":0,"stage":"recovered","config":{"budget_usd":3.25}}).to_string(),
        };
        tx.send(progress.clone()).unwrap();
        tx.send(progress).unwrap();
        let mut link = test_window_link(handle, events, PathBuf::from(".")).await;
        let mut restored = false;
        let mut offers = 0;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match link.events.recv().await.unwrap() {
                    Event::State(st) => restored = st.session == "saved",
                    Event::TurnStarted => panic!("an interrupted draft must remain idle"),
                    Event::ToolProgress { id, text } => {
                        assert!(restored, "the Window must know which chat owns the draft");
                        assert_eq!(id, "collaboration/run/0/recovered");
                        assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap()["config"]["budget_usd"], 3.25);
                        offers += 1;
                    }
                    Event::Replayed { .. } => break,
                    _ => {}
                }
            }
        }).await.unwrap();
        assert_eq!(offers, 1);
        link.handle.leave(false);
        drop(tx);
    }

    #[test]
    fn history_merges_streamed_text_and_keeps_the_latest_usage() {
        let mut log = Vec::new();
        let mut cur = Current::default();
        let mut seq = 0u64;
        for ev in [
            Event::Text("Hel".into()),
            Event::Text("lo".into()),
            Event::Reasoning("hmm".into()),
            Event::ToolProgress { id: "t1".into(), text: "working".into() },
            Event::Usage(Totals { requests: 1, ..Default::default() }),
            Event::Usage(Totals { requests: 2, ..Default::default() }),
            Event::Notice("n".into()),
            Event::Text("again".into()),
        ] {
            cur.note(&ev);
            let arc = Arc::new(ev);
            seq += 1;
            record(&mut log, seq, &arc);
        }
        // Snapshot events (Usage/State/etc.) live in `Current` and transient ToolProgress/Reasoning are excluded from `log`.
        assert_eq!(log.len(), 3);
        assert!(matches!(log[0].1.as_ref(), Event::Text(t) if t == "Hello"));
        assert!(matches!(log[1].1.as_ref(), Event::Notice(n) if n == "n"));
        assert!(matches!(log[2].1.as_ref(), Event::Text(t) if t == "again"));
        assert!(matches!(cur.usage, Some(Event::Usage(ref u)) if u.requests == 2));
    }

    /// A session in the service as `pick_attach_target` sees it, last active `idle_secs` ago.
    fn parked(id: &str, robot: bool, idle_secs: u64) -> Arc<Session> {
        let (handle, _commands) = EngineHandle::detached();
        let last_active = Instant::now().checked_sub(Duration::from_secs(idle_secs)).expect("the clock reaches back this far");
        let shared = Arc::new(Mutex::new(Shared { log: Vec::new(), subs: Vec::new(), seq: 0, busy: false, busy_since_ms: None, pending: None, queued: Vec::new(), title: String::new(), last_active, ended: false, cuts: Default::default(), current: Current::default() }));
        let startup = Arc::new(Mutex::new(AttachedStartup { signed_in: false, remote: Default::default(), models: Vec::new(), offline_note: None }));
        Arc::new(Session { id: id.into(), robot, cwd: PathBuf::from("."), handle, shared, startup })
    }

    #[test]
    fn only_the_attach_boundary_ends_replay_after_a_message_edit() {
        let marker = Event::Replayed { pending: None, queued: vec![], busy_since_ms: None };
        let mut replay = AttachReplay::default();
        assert!(replay.accept(&Event::Cleared));
        assert!(!replay.accept(&marker));
        for _ in 0..500 {
            assert!(replay.accept(&Event::TurnFinished(agent::TurnEnd::Failed)));
        }
        let state = serde_json::from_value(serde_json::json!({"session":"saved","model":"lead","mode":"ask"})).unwrap();
        assert!(replay.accept(&Event::State(state)));
        assert!(replay.accept(&marker));
        assert!(replay.accept(&Event::Cleared));
        assert!(replay.accept(&marker), "a live edit still reaches the screen");
        assert!(AttachReplay::default().accept(&marker), "empty session");
    }

    #[test]
    fn session_info_reports_the_actual_notification_for_background_work() {
        use agent::TurnEnd;
        let session = parked("chat", false, 0);
        let finished = |end, seconds| {
            let mut sh = session.shared.lock().unwrap();
            sh.current.note(&Event::TurnStarted);
            sh.current.turn_started = Some(Instant::now() - Duration::from_secs(seconds));
            sh.current.note(&Event::TurnFinished(end));
            drop(sh);
            info(&session).alert.unwrap().cue
        };
        assert_eq!(finished(TurnEnd::Done, 1), None);
        assert_eq!(finished(TurnEnd::Done, 5), Some(Cue::Done));
        assert_eq!(finished(TurnEnd::Failed, 1), Some(Cue::Failed));
        assert_eq!(finished(TurnEnd::Cancelled, 60), None);
        assert_eq!(finished(TurnEnd::BudgetReached, 1), Some(Cue::Attention));
        {
            let mut sh = session.shared.lock().unwrap();
            sh.busy = true;
            sh.pending = Some(42);
            sh.current.note(&Event::GoalReview { id: 42, criteria: vec![] });
        }
        let encoded = serde_json::to_value(info(&session)).unwrap();
        let alert = serde_json::from_value::<SessionInfo>(encoded.clone()).unwrap().alert.unwrap();
        assert_eq!((alert.pending, alert.cue), (Some(42), Some(Cue::Attention)));
        {
            let mut sh = session.shared.lock().unwrap();
            sh.busy = false;
            sh.settle_prompt(41);
            assert_eq!(sh.pending, Some(42));
            sh.settle_prompt(42);
        }
        let settled = info(&session).alert.unwrap();
        assert_eq!((settled.pending, settled.cue), (None, None));
        let mut legacy = encoded;
        legacy.as_object_mut().unwrap().remove("alert");
        assert!(serde_json::from_value::<SessionInfo>(legacy).unwrap().alert.is_none());
    }

    fn service(sessions: Vec<Arc<Session>>) -> HashMap<String, Arc<Session>> {
        sessions.into_iter().map(|s| (s.id.clone(), s)).collect()
    }

    fn picked(map: &HashMap<String, Arc<Session>>, session: Option<&str>) -> Option<String> {
        pick_attach_target(map, session).map(|s| s.id.clone())
    }

    #[test]
    fn a_bare_attach_opens_the_users_own_latest_session_never_a_robots_turn() {
        // A crew robot streams every second and a scheduled run was busy a moment ago: both are newer
        // than anything of the user's, and neither is what `lscode attach` means.
        let map = service(vec![parked("a1b2c3d4", false, 20), parked("0f0f0f0f", false, 40), parked("9f8e7d6c", true, 1), parked("5c5c5c5c", true, 10)]);
        assert_eq!(picked(&map, None).as_deref(), Some("a1b2c3d4"), "the user's most recently active session");

        let only_robots = service(vec![parked("9f8e7d6c", true, 1), parked("5c5c5c5c", true, 10)]);
        assert_eq!(picked(&only_robots, None), None, "nothing of the user's to open: 'There is no such session'");
        assert_eq!(picked(&service(Vec::new()), None), None, "an empty service");
    }

    #[test]
    fn an_attach_by_id_opens_that_session_and_a_short_id_only_the_users_own() {
        let map = service(vec![parked("abcd1111", false, 30), parked("abcd2222", true, 1), parked("abce3333", false, 5), parked("ffff0000", true, 2)]);
        // A full id is a session named on purpose, whatever it is.
        assert_eq!(picked(&map, Some("abcd2222")).as_deref(), Some("abcd2222"), "a robot's turn by its full id");
        assert_eq!(picked(&map, Some("abcd1111")).as_deref(), Some("abcd1111"));
        // A prefix shared with a newer robot turn still lands on the user's own session.
        assert_eq!(picked(&map, Some("abcd")).as_deref(), Some("abcd1111"));
        // Among the user's own sessions sharing a prefix, the most recently active, not HashMap order.
        assert_eq!(picked(&map, Some("abc")).as_deref(), Some("abce3333"));
        // A prefix that only a robot's turn has is no session of the user's.
        assert_eq!(picked(&map, Some("ffff")), None);
        assert_eq!(picked(&map, Some("")), None, "an empty id names nothing");
        assert_eq!(picked(&map, Some("12345678")), None, "an unknown id");
    }

    #[test]
    fn messages_survive_the_wire() {
        let first = First { token: "t".into(), version: "1".into(), build: "b".into(), follows: true, hello: Hello::Attach { session: Some("abc".into()) } };
        let back: First = serde_json::from_str(&serde_json::to_string(&first).unwrap()).unwrap();
        assert!(matches!(back.hello, Hello::Attach { session: Some(s) } if s == "abc"));
        let msg = ToDaemon::Command(Command::Permission { id: 7, decision: crate::agent::Decision::Always });
        let back: ToDaemon = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
        assert!(matches!(back, ToDaemon::Command(Command::Permission { id: 7, decision: crate::agent::Decision::Always })));
        let ev = ToClient::Event(Event::PermissionNeeded { id: 3, summary: "Run x".into(), detail: Some("x".into()), access: crate::tools::Access::Shell, call: None, guarded: false });
        let back: ToClient = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert!(matches!(back, ToClient::Event(Event::PermissionNeeded { id: 3, .. })));
        // Background tasks: what `lscode bg` sends, and the answer, in the words a program outside would use.
        let first: First = serde_json::from_str(r#"{"token":"t","version":"1","op":"background","action":"pause","payload":{"id":"bg0123abcd"}}"#).unwrap();
        assert!(matches!(&first.hello, Hello::Background { action, payload } if action == "pause" && payload["id"] == "bg0123abcd"));
        let said = serde_json::to_value(ToClient::Background { ok: false, data: serde_json::Value::Null, error: Some("no".into()) }).unwrap();
        assert_eq!(said, serde_json::json!({ "background": { "ok": false, "data": null, "error": "no" } }));
        // Status & CancelSession survive the wire too.
        let st: First = serde_json::from_str(r#"{"token":"t","version":"1","op":"status"}"#).unwrap();
        assert!(matches!(st.hello, Hello::Status));
        let cn: First = serde_json::from_str(r#"{"token":"t","version":"1","op":"cancel_session","id":"s1","end":true}"#).unwrap();
        assert!(matches!(cn.hello, Hello::CancelSession { id, end: true } if id == "s1"));
        let ac: First = serde_json::from_str(r#"{"token":"t","version":"1","op":"auth_changed"}"#).unwrap();
        assert!(matches!(ac.hello, Hello::AuthChanged));
    }

    #[test]
    fn build_blockers_separates_idle_sessions_from_active_work_bg_tasks_and_robots() {
        let idle = SessionDetail {
            id: "idle0001".into(),
            cwd: "/home/ubuntu/old".into(),
            title: "Finished chat".into(),
            busy: false,
            waiting: false,
            attached: 0,
            idle_secs: 300,
            robot: false,
            saved: "hist1".into(),
            repeating: false,
            jobs: Vec::new(),
            timers: 0,
        };
        let bg_sess = SessionDetail {
            id: "livebg01".into(),
            cwd: "/home/ubuntu/app".into(),
            title: "Build release".into(),
            busy: true,
            waiting: false,
            attached: 0,
            idle_secs: 2,
            robot: false,
            saved: "hist2".into(),
            repeating: false,
            jobs: Vec::new(),
            timers: 0,
        };
        let robot = SessionDetail {
            id: "rob00001".into(),
            cwd: "/home/ubuntu/lab".into(),
            title: "QA Verifier".into(),
            busy: true,
            waiting: false,
            attached: 0,
            idle_secs: 1,
            robot: true,
            saved: String::new(),
            repeating: false,
            jobs: Vec::new(),
            timers: 0,
        };
        let bg_task = crate::bgtask::Task {
            id: "bg1234abcd".into(),
            start: crate::bgtask::Start {
                cwd: PathBuf::from("/home/ubuntu/app"),
                task: "Run nightly checks".into(),
                ..Default::default()
            },
            state: crate::bgtask::State::Running,
            note: String::new(),
            created: 1,
            updated: 2,
            deadline: None,
            owner: "1-abc".into(),
            live: "livebg01".into(),
            saved: "hist2".into(),
            recoveries: 0,
            turns: 1,
            cost_usd: 0.0,
            busy: true,
            waiting: false,
        };
        let mut idle_robot = SessionDetail { robot: true, ..idle.clone() };
        assert!(build_blockers(std::slice::from_ref(&idle_robot), &[], 0, 0, 0).is_empty());
        idle_robot.waiting = true;
        let waiting = build_blockers(&[idle_robot], &[], 0, 0, 0);
        assert_eq!(waiting.len(), 1);
        assert!(waiting[0].robot && waiting[0].waiting);
        let blockers = build_blockers(&[idle, bg_sess, robot], &[bg_task], 1, 0, 0);
        assert_eq!(blockers.len(), 2, "idle unattached session is excluded; bg_task + robot are listed");
        assert_eq!(blockers[0].kind, "bg_task");
        assert_eq!(blockers[0].id, "bg1234abcd");
        assert!(blockers[0].label.contains("Run nightly checks"));
        assert_eq!(blockers[1].kind, "robot");
        assert_eq!(blockers[1].id, "rob00001");
        assert!(blockers[1].label.contains("QA Verifier"));
    }

    #[tokio::test]
    async fn queued_mid_turn_messages_survive_tab_switch_and_clear_when_taken_or_cancelled() {
        crate::copy::note();
        tokio::task::spawn_blocking(crate::peer::note).await.unwrap();
        let (handle, mut commands) = EngineHandle::detached();
        let (tx, events) = mpsc::unbounded_channel();
        tx.send(Event::TurnStarted).unwrap();

        let sessions = Sessions::default();
        let startup = AttachedStartup { signed_in: false, remote: crate::api::RemoteConfig::guest(), models: Vec::new(), offline_note: None };
        let session = register_session(&sessions, PathBuf::from("."), false, handle, events, Arc::new(Mutex::new(startup)));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !session.shared.lock().unwrap().busy {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let token = Arc::new(format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()));
        let lock = Lock {
            port: listener.local_addr().unwrap().port(),
            token: token.to_string(),
            pid: std::process::id(),
            version: VERSION.to_string(),
        };
        let sessions_srv = sessions.clone();
        let token_srv = token.clone();
        let (moved_tx, moved) = watch::channel(false);
        let clients = Clients::default();
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let s = sessions_srv.clone();
                let t = token_srv.clone();
                let c = clients.clone();
                let m = moved.clone();
                tokio::spawn(async move {
                    serve_client(stream, s, t, c, crate::remote::SharedRemote::default(), m).await;
                });
            }
        });

        let attach = |sid: String| {
            let lock = lock.clone();
            async move { open_link(&lock, Hello::Attach { session: Some(sid) }, None).await.unwrap() }
        };

        // 1. Client 1 sends a mid-turn message while the AI is busy.
        let mut c1 = attach(session.id.clone()).await;
        while !matches!(c1.events.recv().await, Some(Event::Replayed { .. })) {}
        let msg = "For this question the answer is the first one".to_string();
        c1.handle.send(Command::Submit(msg.clone()));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), commands.recv()).await.unwrap(),
            Some(Command::Submit(ref s)) if s == &msg
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), c1.events.recv()).await.unwrap(),
            Some(Event::MessageQueued(ref s)) if s == &msg
        ));
        c1.handle.leave(false);

        // 2. Switching tabs & coming back (Client 2 re-attaches): queued message AND busy_since_ms MUST be replayed,
        // and any engine-emitted Event::Replayed must NEVER pollute sh.log and prematurely end replay!
        tx.send(Event::Replayed { pending: None, queued: Vec::new(), busy_since_ms: None }).unwrap();
        let mut c2 = attach(session.id.clone()).await;
        let mut replayed_queued = None;
        let mut replayed_since = None;
        let mut replayed_count = 0usize;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = c2.events.recv().await {
                if let Event::Replayed { queued, busy_since_ms, .. } = ev {
                    replayed_count += 1;
                    replayed_queued = Some(queued);
                    replayed_since = busy_since_ms;
                    break;
                }
            }
        }).await.unwrap();
        assert_eq!(replayed_count, 1);
        assert_eq!(replayed_queued, Some(vec![msg.clone()]), "queued message vanished on tab switch!");
        assert!(replayed_since.is_some_and(|ms| ms > 0), "busy_since_ms must preserve thinking timer across tab switch!");
        assert!(
            !session.shared.lock().unwrap().log.iter().any(|(_, e)| matches!(e.as_ref(), Event::Replayed { .. })),
            "daemon::record must never store Event::Replayed in sh.log"
        );
        c2.handle.leave(false);

        // 3. Once the engine takes it in (`Event::UserMessage`), re-attaching shows it as accepted with empty `queued`.
        tx.send(Event::UserMessage(msg.clone())).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !session.shared.lock().unwrap().queued.is_empty() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let mut c3 = attach(session.id.clone()).await;
        let (mut saw_user, mut replayed_queued3) = (false, None);
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = c3.events.recv().await {
                match ev {
                    Event::UserMessage(ref s) if s == &msg => saw_user = true,
                    Event::Replayed { queued, .. } => { replayed_queued3 = Some(queued); break; }
                    _ => {}
                }
            }
        }).await.unwrap();
        assert!(saw_user && replayed_queued3 == Some(Vec::new()));

        // 4. Another queued message is cleared cleanly when the turn is Cancelled.
        c3.handle.send(Command::Submit("drop me on stop".into()));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), c3.events.recv()).await.unwrap(),
            Some(Event::MessageQueued(ref s)) if s == "drop me on stop"
        ));
        tx.send(Event::TurnFinished(crate::agent::TurnEnd::Cancelled)).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !session.shared.lock().unwrap().queued.is_empty() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        c3.handle.leave(false);
        drop(moved_tx);
        accept_task.abort();
        drop(tx);
    }
}
