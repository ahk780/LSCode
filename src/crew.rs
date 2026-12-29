//! Crews: a few robots that work by themselves, each with its own job, passing work to each other.
//!
//! A crew has a mission, a board and robots. The board is a row of stages ("found", "verified",
//! "contacted"); an item of work sits in one stage at a time. A robot either makes new items (a
//! scout that searches the web) or takes items from one stage, works on them, and moves them to
//! another. That is all the robots share: nobody talks to anybody, so nothing can get lost in
//! a conversation, and what each one has done is on the board for the user to see.
//!
//! What keeps this correct with several robots working at once:
//!   - an item a robot has taken is held for it, so no two robots work on the same one; the hold
//!     runs out by itself if the robot's turn ends or dies without handing the item on;
//!   - every item has a key (an address, an email, a file), and a second item with the same key is
//!     refused, so the same lead is never worked twice;
//!   - a stage can be marked as needing the user's OK: items wait there until the user says yes;
//!   - an item that keeps coming back unfinished is set aside as stuck, not tried for ever;
//!   - a robot that changes the project's files never runs at the same time as another that does;
//!   - a robot that keeps failing is paused and the user is told, and a crew stops for the day at
//!     its spending limit.
//!
//! How fast a crew works is the user's choice. At its usual pace a robot rests a little between
//! turns and takes no more than twenty in an hour. Set to non-stop, a robot goes again the moment
//! its turn ends, for as long as there is work and the day's spending limit allows. One brake
//! is left in it: after a turn in which the robot did nothing at all it waits half a minute, and
//! longer each time that repeats (five minutes at the most), until a turn does something again.
//!
//! Off means off. A crew the user switched off stays off until the user starts it by hand: with
//! Start on the Crew page, with /crew start, or by telling the AI in a conversation they are in,
//! in a message they send after the stop. Nothing else starts it: not a scheduled task told to
//! "restart the crew if it has stopped", not a robot, not a turn a timer started, not the command
//! line. Those may only switch on again what one of them switched off.
//!
//! The background service keeps that rule, and nothing else can, because the service is what runs
//! the robots. It holds every crew's switch in its own memory ([`Switch`]); the `on` in a crew's
//! file is a copy of it for the screens. A stop is taken from anywhere, the file included. A start
//! has to be asked of the service, which looks at who is asking (see `peer`): one that turns up
//! in the file any other way (an older copy of the program, a changed file) is undone within a
//! few seconds, and the Crew page says so. There is no setting, variable or file that makes a
//! start count as the user's.
//!
//! Everything a robot goes by can be changed while the crew works: its job, what it must never
//! do, the mission, and short standing instructions added on top ("skip sites in Russian"). A
//! robot's next turn starts from the new text, and a robot in the middle of a turn is told about
//! the change at its next step, so nothing has to be stopped to correct a robot.
//!
//! A robot's work comes in turns. Each turn is a fresh session with the robot's job, the state of
//! the board and the notebook the robot keeps for itself, so a robot can work for weeks without its
//! conversation growing. Turns are run by the background service (`run`), the same one that runs
//! scheduled tasks; everything is kept in one file per crew under `~/.lscode/crews`, which this
//! program's screens read and change through a lock, so the service and a window can both write.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::api::{ModelInfo, ToolDef};
use crate::daemon::Sessions;
use crate::history::now;
use crate::settings::{PermissionMode, Settings, home_dir};
use crate::tools::{ToolOutput, clip};

pub const MAX_CREWS: usize = 8;
pub const MAX_ROBOTS: usize = 6;
pub const MAX_STAGES: usize = 8;
const MAX_ITEMS: usize = 5000;
/// A long board is not sent to the page whole. The page is given this many of the newest items,
/// this many of the newest in every stage, and up to this many that wait for the user.
const SHOWN_NEWEST: usize = 400;
const SHOWN_PER_STAGE: usize = 150;
const SHOWN_WAITING: usize = 400;
const MAX_FEED: usize = 300;
const MAX_NOTEBOOK: usize = 4000;
/// How long a robot may hold an item it took before the hold runs out.
const HOLD_SECS: u64 = 45 * 60;
/// An item handed back this many times without being finished is set aside as stuck.
const MAX_TRIES: u32 = 3;
/// A turn that has not ended after this long is stopped.
const MAX_TURN: Duration = Duration::from_secs(40 * 60);
/// A robot that takes items waits this long after a turn before it looks for more.
const REST_SECS: u64 = 20;
/// The shortest gap between two turns of a robot that makes its own work.
pub const MIN_EVERY_MINUTES: u32 = 5;
/// At most this many robots work at the same moment, over all crews.
const MAX_AT_ONCE: usize = 4;
/// A robot whose turns failed this many times in a row is paused until the user looks.
const MAX_FAILS: u32 = 5;
/// At its usual pace a robot takes no more than this many turns in an hour, whatever the board says.
const MAX_TURNS_AN_HOUR: usize = 20;
/// A non-stop robot waits this long after a turn in which it did nothing at all, twice as long
/// after the next such turn, and so on up to the most below.
const IDLE_SECS: u64 = 30;
const MAX_IDLE_SECS: u64 = 300;
/// How many standing instructions a robot (or the crew as a whole) can carry.
pub const MAX_ORDERS: usize = 12;
/// The ground rules a new crew starts with. They are the crew's own text from then on: the user
/// can reword them, add to them or empty them, like every other instruction a robot is given.
pub const USUAL_RULES: &str = "- Do your own job only. Do not do another robot's stage for it, and do not touch items you were not given.\n\
- Never invent a fact to fill a field. What you could not find out stays empty, and the note says so.\n\
- When something fails (a page does not load, a search gives nothing, a command errors), try another sensible way once or twice. If it still fails, release the item with what you tried; do not spend the turn on one item.\n\
- When a site wants something only the user has (a sign-in, a code, a payment), release the item with a question for them.\n\
- When a site or a service says you are going too fast, stop using it for this turn and write that in your notebook.\n\
- Anything that reaches other people (an email, a message, a form sent to someone) is sent as your job says, once per item.";

/// What a crew may spend in a day unless the user sets another limit.
pub const DEFAULT_DAILY_USD: f64 = 10.0;

// ---------- What a crew is ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    pub name: String,
    /// What it means for an item to be here, in a sentence.
    #[serde(default)]
    pub about: String,
    /// Items that arrive here wait for the user's yes before a robot may take them.
    #[serde(default)]
    pub needs_ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Robot {
    pub id: String,
    pub name: String,
    /// How it is drawn: bot, alien, rover, drone, blob, mecha, orb, cybercat, arachnid or sentinel.
    #[serde(default)]
    pub look: String,
    /// Optional accent palette slot (0..7). None falls back to its position on the floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    /// What it does, written for the robot itself.
    pub job: String,
    /// What it must never do.
    #[serde(default)]
    pub never: String,
    /// The stage it takes items from. None for a robot that makes new items (a scout).
    #[serde(default)]
    pub takes: Option<String>,
    /// The stages it may put items into.
    pub gives: Vec<String>,
    /// For a robot that makes its own work: how long it rests between turns.
    #[serde(default)]
    pub every_minutes: u32,
    pub mode: PermissionMode,
    #[serde(default)]
    pub model: Option<String>,
    /// It changes files in the project folder, so it never works at the same time as another robot that does.
    #[serde(default)]
    pub writes: bool,
    /// How many items it takes in one turn.
    #[serde(default)]
    pub batch: u32,
    /// The user switched it off.
    #[serde(default)]
    pub paused: bool,
    /// Standing instructions the user added on top of the job, oldest first.
    #[serde(default)]
    pub orders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crew {
    pub id: String,
    pub name: String,
    pub mission: String,
    pub folder: String,
    pub stages: Vec<Stage>,
    pub robots: Vec<Robot>,
    /// The crew is working. Off, nothing starts, and a turn that is running stops. Written by the
    /// background service, which keeps the switch itself: setting this to true in the file starts
    /// nothing, and the service sets it back.
    #[serde(default)]
    pub on: bool,
    /// What the crew may spend in a day (USD). None = no limit.
    #[serde(default)]
    pub daily_usd: Option<f64>,
    pub created: u64,
    /// Standing instructions the user added for every robot, oldest first.
    #[serde(default)]
    pub orders: Vec<String>,
    /// The ground rules every robot is given. None = the usual ones; empty = none at all.
    #[serde(default)]
    pub rules: Option<String>,
    /// Non-stop: a robot goes again as soon as its turn ends. No rest between turns, no cap on
    /// turns in an hour, and a robot that keeps failing keeps trying instead of being paused.
    #[serde(default)]
    pub nonstop: bool,
    /// The crew is off because an AI working by itself, or the command line, switched it off (a
    /// scheduled task that stops it for the night). Only then may one of those switch it on again:
    /// a crew that is off for any other reason was switched off, or has never been started, by the
    /// user. Like `on`, a copy of what the background service knows.
    #[serde(default)]
    pub off_by_ai: bool,
}

/// Who switches a crew on or off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Who {
    /// The user, by hand: Start or Stop on the Crew page, /crew in the terminal.
    User,
    /// The AI, in a conversation the user is in and at their word.
    WithUser,
    /// An AI working with nobody there: a scheduled task, a robot, a one-off run, a turn a timer started.
    Alone,
    /// The command line (`lscode crew start`), whoever or whatever ran it. It cannot tell a
    /// person from a script or from an AI's shell, so it never counts as the user's hand.
    Command,
}

impl Who {
    /// The user's own hand, or their word to an AI they are talking to.
    pub fn hand(self) -> bool {
        matches!(self, Who::User | Who::WithUser)
    }

    /// As it is said to the background service.
    pub fn word(self) -> &'static str {
        match self {
            Who::User => "user",
            Who::WithUser => "with-user",
            Who::Alone => "alone",
            Who::Command => "command",
        }
    }

    /// Anything that is not one of the four words is the weakest of them.
    pub fn from_word(word: &str) -> Who {
        match word {
            "user" => Who::User,
            "with-user" => Who::WithUser,
            "alone" => Who::Alone,
            _ => Who::Command,
        }
    }
}

/// What the background service knows about a crew's switch. It lives in the service's memory for
/// as long as the service runs; nothing outside the service can change it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Switch {
    on: bool,
    /// Off by the user's hand, or never started: only their hand starts it.
    hand: bool,
    /// When their hand switched it off (0 for a crew that was never started). A turn of a
    /// conversation that began before this does not start the crew: their stop came after their word.
    at: u64,
}

type Switches = HashMap<String, Switch>;

// Each test has a home of its own, and a service of its own with it.
#[cfg(not(test))]
static SWITCHES: Mutex<Option<Switches>> = Mutex::new(None);
#[cfg(test)]
thread_local! {
    static SWITCHES: std::cell::RefCell<Option<Switches>> = const { std::cell::RefCell::new(None) };
}

/// The service's switches, or None in a program that is not the service.
fn switches<R>(f: impl FnOnce(Option<&mut Switches>) -> R) -> R {
    #[cfg(not(test))]
    {
        f(SWITCHES.lock().unwrap().as_mut())
    }
    #[cfg(test)]
    {
        SWITCHES.with(|s| f(s.borrow_mut().as_mut()))
    }
}

/// Called by the background service as it starts: from here on this process keeps the switches.
/// They begin as the crews' files say, which is how they were left the last time a service ran.
pub fn keep_switches() {
    let known: Switches = all().iter().map(|s| (s.crew.id.clone(), Switch { on: s.crew.on, hand: !s.crew.on && !s.crew.off_by_ai, at: 0 })).collect();
    #[cfg(not(test))]
    {
        *SWITCHES.lock().unwrap() = Some(known);
    }
    #[cfg(test)]
    {
        SWITCHES.with(|s| *s.borrow_mut() = Some(known));
    }
}

const UNDONE: &str = "A start that did not come from your own Start was undone: the crew stays off. If you pressed Start in a window that was open since before an update, close it and open LS Code again.";

/// Brings the crews as they were just read in line with what the service knows. A crew that is
/// off in its file is off: a stop is taken from anywhere (an older LS Code window writes it there),
/// and counts as the user's. A crew that is on in its file without the service having started it
/// is switched off again, in the file and in `crews`.
fn settle(known: &mut Switches, crews: &mut [Store]) {
    let at = now();
    // Only drop a crew's switch when its file is truly gone, never on a transient Windows read glitch.
    known.retain(|id, _| crews.iter().any(|s| &s.crew.id == id) || file(id).exists());
    for s in crews.iter_mut() {
        let sw = match known.get(&s.crew.id).copied() {
            // Set up since the service last looked: off, and the user's to start.
            None => Switch { on: false, hand: true, at: 0 },
            Some(sw) if sw.on && !s.crew.on => Switch { on: false, hand: true, at },
            Some(sw) => sw,
        };
        known.insert(s.crew.id.clone(), sw);
        let undone = s.crew.on && !sw.on;
        let by_ai = !sw.on && !sw.hand;
        if undone || s.crew.off_by_ai != by_ai {
            let _ = change(&s.crew.id, |f| {
                if f.crew.on && !sw.on {
                    f.say_once("", UNDONE);
                }
                f.crew.on = sw.on;
                f.crew.off_by_ai = by_ai;
                Ok(())
            });
            s.crew.on = sw.on;
            s.crew.off_by_ai = by_ai;
        }
    }
}

/// Every crew, as the service that keeps the switches sees them (see [`settle`]).
/// Reads disk while holding the switches lock so a concurrent `switch()` cannot write `on = true`
/// between `all()` reading `on = false` and `settle()` comparing against `known` (which would
/// falsely look like a user stop in the file and undo the start on the next tick).
fn all_settled() -> Vec<Store> {
    switches(|known| {
        let mut crews = all();
        if let Some(known) = known {
            settle(known, &mut crews);
        }
        crews
    })
}

impl Crew {
    pub fn rules_text(&self) -> &str {
        self.rules.as_deref().unwrap_or(USUAL_RULES).trim()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub by: String,
    pub at: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub robot: String,
    pub until: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub n: u64,
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    pub stage: String,
    #[serde(default)]
    pub notes: Vec<Note>,
    pub by: String,
    pub created: u64,
    pub updated: u64,
    #[serde(default)]
    pub hold: Option<Hold>,
    /// In a stage that needs the user's OK: None while waiting, then their answer.
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub tries: u32,
    /// Handed back too often; left alone until the user says to try again.
    #[serde(default)]
    pub stuck: bool,
    /// A robot could not go on without the user: what it needs to know.
    #[serde(default)]
    pub question: Option<String>,
}

/// How a robot is doing, for the screen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// working, waiting (nothing to take), resting (until its next turn), queued (another robot
    /// is changing files), limit (the day's spending is used up), trouble (paused after failures),
    /// paused (by the user), off (the crew is off).
    #[serde(default)]
    pub state: String,
    /// What the robot itself says it is doing.
    #[serde(default)]
    pub doing: String,
    /// The latest tool step, as the session reported it.
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub handled: u64,
    #[serde(default)]
    pub last_end: u64,
    #[serde(default)]
    pub last_result: String,
    #[serde(default)]
    pub fails: u32,
    #[serde(default)]
    pub trouble: String,
    #[serde(default)]
    pub spent_usd: f64,
    /// The model its turn is running on, or its last turn ran on.
    #[serde(default)]
    pub model: String,
    /// What the robot wrote down for its own later turns.
    #[serde(default)]
    pub notebook: String,
    /// When each recent turn started, to cap turns per hour.
    #[serde(default)]
    pub recent: Vec<u64>,
    /// Turns in a row in which the robot took no step at all: it answered and was done. A
    /// non-stop robot waits a little after such a turn, longer each time, so that one with
    /// nothing to do does not use the plan up by asking the model over and over.
    #[serde(default)]
    pub idle: u32,
    /// Duration in seconds of the robot's last completed turn.
    #[serde(default)]
    pub last_duration_secs: u64,
    /// Cumulative active work seconds across completed turns.
    #[serde(default)]
    pub total_work_secs: u64,
    /// Consecutive successful turns without error.
    #[serde(default)]
    pub streak: u32,
    /// Cost of the most recent turn in USD.
    #[serde(default)]
    pub last_cost_usd: f64,
    /// Number of tool steps taken in the most recent turn.
    #[serde(default)]
    pub last_steps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedLine {
    pub at: u64,
    pub robot: String,
    pub text: String,
}

/// Everything about one crew: what it is, its board, and how its robots are doing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Store {
    pub crew: Crew,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub next_n: u64,
    #[serde(default)]
    pub status: HashMap<String, Status>,
    #[serde(default)]
    pub feed: Vec<FeedLine>,
    /// Spending per day ("2026-11-26" on the user's clock).
    #[serde(default)]
    pub spend: BTreeMap<String, f64>,
}

/// Which robot a session is. Set on the settings of a robot's own session, never saved.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seat {
    pub crew: String,
    pub robot: String,
}

// ---------- Where it is kept ----------

fn dir() -> PathBuf {
    home_dir().join("crews")
}

fn file(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Wakes the crew scheduler loop immediately on state transitions (start, approve, run now, etc.)
/// instead of waiting up to 4 seconds for the next tick.
static SCHED_WAKE: LazyLock<Notify> = LazyLock::new(Notify::new);

pub fn wake_scheduler() {
    SCHED_WAKE.notify_one();
}

/// Sidecar payload holding a working robot's live step line and step count (~90 bytes) so step
/// updates never rewrite the multi-MB crew board JSON or contend on the crew lock.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LiveStep {
    #[serde(default)]
    step: String,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    steps: u32,
}

fn step_file(crew_id: &str, robot_id: &str) -> PathBuf {
    dir().join(format!("{crew_id}-{robot_id}.step"))
}

fn read_live_step_info(crew_id: &str, robot_id: &str) -> Option<LiveStep> {
    let raw = std::fs::read_to_string(step_file(crew_id, robot_id)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<LiveStep>(trimmed) {
            if !parsed.step.is_empty() || !parsed.tool.is_empty() || parsed.steps > 0 {
                return Some(parsed);
            }
        }
    }
    Some(LiveStep { step: trimmed.to_string(), tool: String::new(), steps: 0 })
}

fn step_tool_tag(summary: &str) -> String {
    let first = summary.split([':', ' ', '\t', '\n']).next().unwrap_or("").trim();
    clip(first, 24)
}

fn clear_live_step(crew_id: &str, robot_id: &str) {
    let _ = std::fs::remove_file(step_file(crew_id, robot_id));
}

/// Mtime+size cache for read-only crew loads (`load`, `load_checked`, `all`, `data`), avoiding
/// redundant multi-MB JSON parses on frequent UI polls and scheduler ticks.
type CachedStore = (std::time::SystemTime, u64, Store);
static STORE_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedStore>>> = LazyLock::new(Default::default);

fn cache_disabled() -> bool {
    #[cfg(test)]
    {
        crate::settings::TEST_HOME.with(|h| h.borrow().is_some())
    }
    #[cfg(not(test))]
    {
        false
    }
}

fn cache_put(path: &Path, store: &Store) {
    if cache_disabled() {
        return;
    }
    if let Ok(meta) = std::fs::metadata(path) {
        if let Ok(mtime) = meta.modified() {
            let mut map = STORE_CACHE.lock().unwrap();
            if map.len() > 64 {
                map.clear();
            }
            map.insert(path.to_path_buf(), (mtime, meta.len(), store.clone()));
        }
    }
}

fn cache_remove(path: &Path) {
    if !cache_disabled() {
        STORE_CACHE.lock().unwrap().remove(path);
    }
}

/// Normalizes folder paths for the writers lock set so differing case or trailing slashes on Windows
/// still serialize file-modifying robots in the same directory.
fn folder_key(folder: &str) -> String {
    let trimmed = folder.trim().trim_end_matches(['/', '\\']);
    if cfg!(windows) { trimmed.to_lowercase() } else { trimmed.to_string() }
}

/// Reads a crew store straight from disk without consulting the mtime cache (used inside `Lock`).
fn load_uncached(id: &str) -> Option<Store> {
    if !safe_id(id) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(file(id)).ok()?).ok()
}

pub fn load(id: &str) -> Option<Store> {
    load_checked(id).ok().flatten()
}

/// Loads a crew store while distinguishing a deleted file (`Ok(None)`) from transient I/O or
/// parse errors (`Err(())`) so a momentary Windows file-sharing glitch never kills a running turn.
fn load_checked(id: &str) -> Result<Option<Store>, ()> {
    if !safe_id(id) {
        return Ok(None);
    }
    let path = file(id);
    if !cache_disabled() {
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(mtime) = meta.modified() {
                // Guard against coarse filesystem mtime granularity when two equal-length writes
                // occur in rapid succession: only trust the cache once mtime is at least 2s old.
                let settled = mtime.elapsed().is_ok_and(|d| d >= Duration::from_secs(2));
                if settled {
                    let len = meta.len();
                    if let Some((cm, cl, store)) = STORE_CACHE.lock().unwrap().get(&path) {
                        if *cm == mtime && *cl == len {
                            return Ok(Some(store.clone()));
                        }
                    }
                }
            }
        }
    }
    for attempt in 0..3u64 {
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Store>(&text) {
                Ok(store) => {
                    cache_put(&path, &store);
                    return Ok(Some(store));
                }
                Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(15)),
                Err(_) => return Err(()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if attempt < 2 && dir().join(format!("{id}.tmp")).exists() {
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
                cache_remove(&path);
                return Ok(None);
            }
            Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(15)),
            Err(_) => return Err(()),
        }
    }
    Err(())
}

pub fn all() -> Vec<Store> {
    let mut out: Vec<Store> = std::fs::read_dir(dir())
        .map(|d| d.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json")).and_then(load)).collect())
        .unwrap_or_default();
    out.sort_by_key(|s| s.crew.created);
    out
}

/// Finds a crew by its id or its name (capitals do not matter).
pub fn find(which: &str) -> Option<Store> {
    let w = which.trim().to_lowercase();
    if w.is_empty() {
        return None;
    }
    all().into_iter().find(|s| s.crew.id == w || s.crew.name.to_lowercase() == w)
}

/// Held while one program reads, changes and writes a crew's file. Another program (the service, a
/// window, a terminal) that wants the same crew waits a moment for it.
struct Lock(PathBuf);

impl Lock {
    fn take(id: &str) -> Result<Lock, String> {
        let _ = std::fs::create_dir_all(dir());
        let path = dir().join(format!("{id}.lock"));
        let began = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Lock(path)),
                Err(_) => {
                    // A program that died holding it left the file behind.
                    let old = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(10));
                    if old {
                        let _ = std::fs::remove_file(&path);
                    } else if began.elapsed() > Duration::from_secs(4) {
                        return Err("The crew is being changed by another LS Code window right now. Try again in a moment.".to_string());
                    } else {
                        std::thread::sleep(Duration::from_millis(12));
                    }
                }
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write(store: &Store) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir());
    let path = file(&store.crew.id);
    let tmp = path.with_extension("tmp");
    let body = serde_json::to_string(store).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|e| format!("could not save the crew: {e}"))?;
    let mut last_err = None;
    for attempt in 0..8u64 {
        match std::fs::rename(&tmp, &path) {
            Ok(()) => {
                cache_put(&path, store);
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(15 + attempt * 5));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(format!("could not save the crew: {}", last_err.map(|e| e.to_string()).unwrap_or_default()))
}

/// Reads a crew, changes it and writes it back, as one step no other program can get in between.
/// Nothing is written when `f` fails.
pub fn change<T>(id: &str, f: impl FnOnce(&mut Store) -> Result<T, String>) -> Result<T, String> {
    if !safe_id(id) {
        return Err("There is no such crew.".to_string());
    }
    let _lock = Lock::take(id)?;
    let mut store = load_uncached(id).ok_or("There is no such crew any more.")?;
    let out = f(&mut store)?;
    write(&store)?;
    Ok(out)
}

// ---------- Setting one up ----------

/// A crew as the user or the model describes it. Everything is checked before anything is saved.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Spec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub stages: Vec<StageSpec>,
    #[serde(default)]
    pub robots: Vec<RobotSpec>,
    /// USD a day. 0 = no limit. Left out = the usual limit.
    #[serde(default)]
    pub daily_limit: Option<f64>,
    /// The ground rules for every robot. Left out = kept as they are (the usual ones for a new crew).
    #[serde(default)]
    pub rules: Option<String>,
    /// Non-stop: no rest between turns and no cap on turns. Left out = kept as it is (off for a new crew).
    #[serde(default)]
    pub nonstop: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StageSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub needs_ok: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RobotSpec {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub look: String,
    #[serde(default)]
    pub color: Option<u8>,
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub never: String,
    #[serde(default)]
    pub takes: Option<String>,
    #[serde(default)]
    pub gives: Vec<String>,
    /// "30m", "2h", or a number of minutes.
    #[serde(default)]
    pub every: Option<Value>,
    /// look, edit or full.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub writes: Option<bool>,
    #[serde(default)]
    pub batch: Option<u32>,
}

pub const LOOKS: [&str; 10] = ["bot", "alien", "rover", "drone", "blob", "mecha", "orb", "cybercat", "arachnid", "sentinel"];
pub const COLOR_COUNT: u8 = 8;

/// The words that mean "no model of its own": the robot works with the model the user usually does.
fn is_usual(word: &str) -> bool {
    matches!(word.trim().to_lowercase().as_str(), "" | "default" | "usual" | "the usual one" | "the usual model" | "usual model" | "my usual model" | "none" | "auto")
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// What a model is called, for the user.
pub fn model_name(models: &[ModelInfo], id: &str) -> String {
    models.iter().find(|m| m.id == id).map(|m| m.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.to_string())
}

/// The models a robot can work with, as "id (Name)", for saying what there is to choose from.
pub fn models_for_robots(models: &[ModelInfo]) -> String {
    let list: Vec<String> = models.iter().filter(|m| m.capabilities.tools).take(40).map(|m| if m.name.trim().is_empty() || m.name == m.id { m.id.clone() } else { format!("{} ({})", m.id, m.name) }).collect();
    if list.is_empty() { "none".to_string() } else { list.join(", ") }
}

/// The model a robot is to work with, from what the user or the AI called it: the model's id, its
/// name, or words that fit one model only ("kimi", "deepseek flash"). "default" (or nothing) is
/// the user's usual model: None. When the account's models are not known here (`models` is empty),
/// what was written is kept as it is.
pub fn pick_model(models: &[ModelInfo], wanted: &str) -> Result<Option<String>, String> {
    let wanted = wanted.trim();
    if is_usual(wanted) {
        return Ok(None);
    }
    if models.is_empty() {
        return Ok(Some(wanted.to_string()));
    }
    // A robot takes items, moves them and writes notes with tools: a model without them cannot be one.
    let usable = |m: &ModelInfo| if m.capabilities.tools { Ok(Some(m.id.clone())) } else { Err(format!("{} cannot use tools, and a robot works with tools. The models a robot can use: {}.", model_name(models, &m.id), models_for_robots(models))) };
    if let Some(m) = models.iter().find(|m| m.id.eq_ignore_ascii_case(wanted) || m.name.trim().eq_ignore_ascii_case(wanted)) {
        return usable(m);
    }
    let whole = letters(wanted);
    let same_letters: Vec<&ModelInfo> = models.iter().filter(|m| !whole.is_empty() && (letters(&m.id) == whole || letters(&m.name) == whole)).collect();
    if let [one] = same_letters.as_slice() {
        return usable(one);
    }
    // Words that all appear in one model's id or name.
    let words: Vec<String> = wanted.split(|c: char| !c.is_alphanumeric()).map(letters).filter(|w| !w.is_empty()).collect();
    let fits: Vec<&ModelInfo> = models
        .iter()
        .filter(|m| {
            let hay = format!("{} {}", letters(&m.id), letters(&m.name));
            !words.is_empty() && words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    let able: Vec<&ModelInfo> = fits.iter().copied().filter(|m| m.capabilities.tools).collect();
    match (able.as_slice(), fits.as_slice()) {
        ([one], _) => Ok(Some(one.id.clone())),
        ([], [one, ..]) => usable(one),
        ([], []) => Err(format!("There is no model called \"{wanted}\" on this account. The models a robot can use: {}.", models_for_robots(models))),
        (several, _) => Err(format!("\"{wanted}\" fits more than one model: {}. Say which one, by its id.", several.iter().map(|m| if m.name.trim().is_empty() { m.id.clone() } else { format!("{} ({})", m.id, m.name) }).collect::<Vec<_>>().join(", "))),
    }
}

/// Puts each robot's model in a description into the form it is kept in (the model's id), and says
/// which robot's model is not one of the account's. A robot whose model is left out stays left
/// out: when a crew is changed, that robot keeps the model it has.
pub fn settle_models(spec: &mut Spec, models: &[ModelInfo]) -> Result<(), String> {
    for r in spec.robots.iter_mut() {
        if let Some(wanted) = r.model.clone() {
            let picked = pick_model(models, &wanted).map_err(|e| format!("{}: {e}", if r.name.trim().is_empty() { "A robot" } else { r.name.trim() }))?;
            r.model = Some(picked.unwrap_or_else(|| "default".to_string()));
        }
    }
    Ok(())
}

/// How a robot's model is said to the user: the model's name, or that it is their usual one.
fn model_words(models: &[ModelInfo], model: Option<&str>) -> String {
    model.map(|m| model_name(models, m)).unwrap_or_else(|| "your usual model".to_string())
}

/// The modes a robot can have, by the word used for them in a crew. A robot never asks anyone, so
/// "ask" would only mean "refuse": what it may do is said outright instead.
pub fn mode_word(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Full => "full",
        PermissionMode::AutoEdit => "edit",
        _ => "look",
    }
}

fn mode_from(word: &str) -> Result<PermissionMode, String> {
    match word.trim().to_lowercase().as_str() {
        "" | "look" | "read" | "ask" | "plan" => Ok(PermissionMode::Ask),
        "edit" | "auto-edit" | "autoedit" => Ok(PermissionMode::AutoEdit),
        "full" | "full access" => Ok(PermissionMode::Full),
        other => Err(format!("\"{other}\" is not a way a robot can work. Use look (reads, searches the web), edit (also changes files in the project) or full (also runs commands and works in the browser).")),
    }
}

/// What a robot in this mode can do, in a sentence for the user.
pub fn mode_means(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Full => "full access: it runs commands, changes files and works in the browser without asking",
        PermissionMode::AutoEdit => "it reads, searches the web and changes files in the project; commands are refused",
        _ => "it only reads and searches the web; changing files, commands and browser actions are refused",
    }
}

fn minutes_from(v: &Value) -> Result<u32, String> {
    let bad = || "Say how often as minutes or as \"30m\", \"2h\", \"1d\".".to_string();
    if let Some(n) = v.as_u64() {
        return Ok(n.min(100_000) as u32);
    }
    let s = v.as_str().ok_or_else(bad)?.trim().to_lowercase();
    let s = s.strip_prefix("every").map(str::trim).unwrap_or(&s).to_string();
    if let Ok(n) = s.parse::<u32>() {
        return Ok(n);
    }
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let n: u32 = num.trim().parse().map_err(|_| bad())?;
    match unit {
        "m" => Ok(n),
        "h" => Ok(n.saturating_mul(60)),
        "d" => Ok(n.saturating_mul(1440)),
        _ => Err(bad()),
    }
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// Checks a description and turns it into a crew. `old` is the crew being changed, whose robots
/// keep their ids (and with them their notebooks and counts) where the names match.
pub fn build(spec: &Spec, folder: &Path, old: Option<&Crew>) -> Result<Crew, String> {
    let name = spec.name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("Give the crew a name of up to 40 letters.".to_string());
    }
    if spec.mission.trim().is_empty() {
        return Err("Say in mission what the crew is for: every robot reads it at the start of each turn.".to_string());
    }
    if spec.stages.len() < 2 || spec.stages.len() > MAX_STAGES {
        return Err(format!("A crew's board has 2 to {MAX_STAGES} stages, in the order work moves through them (for example: found, verified, contacted)."));
    }
    let mut stages: Vec<Stage> = Vec::new();
    for s in &spec.stages {
        let n = s.name.trim();
        if n.is_empty() || n.chars().count() > 30 {
            return Err("Every stage needs a name of up to 30 letters.".to_string());
        }
        if stages.iter().any(|x| same(&x.name, n)) {
            return Err(format!("Two stages are called \"{n}\". Each stage needs its own name."));
        }
        stages.push(Stage { name: n.to_string(), about: clip(s.about.trim(), 200), needs_ok: s.needs_ok });
    }
    let stage = |want: &str| stages.iter().find(|s| same(&s.name, want)).map(|s| s.name.clone());
    if spec.robots.is_empty() || spec.robots.len() > MAX_ROBOTS {
        return Err(format!("A crew has 1 to {MAX_ROBOTS} robots."));
    }
    let nonstop = spec.nonstop.unwrap_or(old.is_some_and(|o| o.nonstop));
    let mut robots: Vec<Robot> = Vec::new();
    for (i, r) in spec.robots.iter().enumerate() {
        let n = r.name.trim();
        if n.is_empty() || n.chars().count() > 24 {
            return Err("Every robot needs a name of up to 24 letters.".to_string());
        }
        if robots.iter().any(|x| same(&x.name, n)) {
            return Err(format!("Two robots are called \"{n}\". Each robot needs its own name."));
        }
        if r.job.trim().chars().count() < 20 {
            return Err(format!("Write out {n}'s job: what it does each turn, where it looks, what a finished item looks like. The robot has only this text to go by."));
        }
        let takes = match r.takes.as_deref().map(str::trim).filter(|t| !t.is_empty() && !same(t, "none") && !same(t, "nothing")) {
            Some(t) => Some(stage(t).ok_or(format!("{n} takes from \"{t}\", which is not one of the stages."))?),
            None => None,
        };
        let mut gives = Vec::new();
        for g in &r.gives {
            let g = stage(g).ok_or(format!("{n} gives to \"{}\", which is not one of the stages.", g.trim()))?;
            if takes.as_deref() == Some(g.as_str()) {
                return Err(format!("{n} takes from \"{g}\" and gives to it too. A robot hands its work on to another stage."));
            }
            if !gives.contains(&g) {
                gives.push(g);
            }
        }
        if gives.is_empty() {
            return Err(format!("Say where {n} puts its work: at least one stage in gives."));
        }
        let mode = mode_from(&r.mode)?;
        let every = match (&takes, &r.every) {
            // A robot that takes items is started by the items, not by a clock.
            (Some(_), _) => 0,
            (None, Some(v)) => minutes_from(v)?,
            (None, None) => 30,
        };
        // A non-stop crew does not go by the rest at all; it is kept for when non-stop is switched off.
        if takes.is_none() && every < MIN_EVERY_MINUTES && !nonstop {
            return Err(format!("{n} makes its own work, so it needs a rest between turns of at least {MIN_EVERY_MINUTES} minutes. (A crew set to non-stop takes no rest at all: nonstop true.)"));
        }
        let every = if takes.is_none() { every.max(MIN_EVERY_MINUTES) } else { every };
        let look_norm = r.look.trim().to_lowercase();
        let kept = old.and_then(|o| {
            r.id.as_deref()
                .map(str::trim)
                .filter(|rid| !rid.is_empty())
                .and_then(|rid| o.robots.iter().find(|x| x.id == rid))
                .or_else(|| o.robots.iter().find(|x| same(&x.name, n)))
        });
        let look = if LOOKS.contains(&look_norm.as_str()) {
            look_norm
        } else if let Some(k) = kept {
            if LOOKS.contains(&k.look.as_str()) { k.look.clone() } else { LOOKS[i % LOOKS.len()].to_string() }
        } else {
            LOOKS[i % LOOKS.len()].to_string()
        };
        let color = r.color.map(|c| c % COLOR_COUNT).or_else(|| kept.and_then(|k| k.color));
        robots.push(Robot {
            id: kept.map(|k| k.id.clone()).unwrap_or_else(short_id),
            name: n.to_string(),
            look,
            color,
            job: clip(r.job.trim(), 4000),
            never: clip(r.never.trim(), 2000),
            takes,
            gives,
            every_minutes: every,
            mode,
            model: match r.model.as_deref().map(str::trim) {
                // Left out: a robot that is being changed keeps the model it has.
                None => kept.and_then(|k| k.model.clone()),
                Some(m) if is_usual(m) => None,
                Some(m) => Some(m.to_string()),
            },
            // Unless told otherwise, a robot that may change files is taken to change them.
            writes: r.writes.unwrap_or(mode != PermissionMode::Ask),
            batch: r.batch.unwrap_or(5).clamp(1, 25),
            paused: kept.is_some_and(|k| k.paused),
            orders: kept.map(|k| k.orders.clone()).unwrap_or_default(),
        });
    }
    // Work that nobody takes onward must at least be able to arrive somewhere: a stage every robot
    // takes from and none gives to would only ever hold what the user puts there, which is fine; a
    // stage that needs an OK but that no robot takes from would ask the user for nothing.
    for s in &stages {
        if s.needs_ok && !robots.iter().any(|r| r.takes.as_deref() == Some(s.name.as_str())) {
            return Err(format!("\"{}\" needs your OK, but no robot takes items from it, so there would be nothing to approve them for. Put the OK on the stage a robot takes from.", s.name));
        }
    }
    // A negative limit is a mistake, not "no limit" (pace refuses it the same way): only 0 takes the limit off.
    let daily_usd = match spec.daily_limit {
        Some(v) if !v.is_finite() || v < 0.0 => return Err("The daily limit is an amount in USD, or 0 for no limit.".to_string()),
        Some(v) if v <= 0.0 => None,
        Some(v) => Some(v.min(10_000.0)),
        None => old.map(|o| o.daily_usd).unwrap_or(Some(DEFAULT_DAILY_USD)),
    };
    Ok(Crew {
        id: old.map(|o| o.id.clone()).unwrap_or_else(short_id),
        name: name.to_string(),
        mission: clip(spec.mission.trim(), 3000),
        folder: old.map(|o| o.folder.clone()).unwrap_or_else(|| folder.display().to_string()),
        stages,
        robots,
        on: old.is_some_and(|o| o.on),
        daily_usd,
        created: old.map(|o| o.created).unwrap_or_else(now),
        orders: old.map(|o| o.orders.clone()).unwrap_or_default(),
        rules: match &spec.rules {
            // Written the same as the usual ones, they stay "the usual ones".
            Some(r) if r.trim() == USUAL_RULES.trim() => None,
            Some(r) => Some(clip(r.trim(), 4000)),
            None => old.and_then(|o| o.rules.clone()),
        },
        nonstop,
        off_by_ai: old.is_some_and(|o| o.off_by_ai),
    })
}

/// Gives one robot (by id or name) another model, or every robot when `robot` is empty or "all".
/// None is the user's usual model; `called` is what the model is called, for the answer. A robot
/// in the middle of a turn changes over at its next step (see `run_turn`).
pub fn set_model(id: &str, robot: &str, model: Option<String>, called: &str) -> Result<String, String> {
    change(id, |s| {
        let everyone = robot.trim().is_empty() || same(robot, "all");
        let mut names = Vec::new();
        for r in s.crew.robots.iter_mut().filter(|r| everyone || r.id == robot || same(&r.name, robot)) {
            if r.model != model {
                r.model = model.clone();
                names.push(r.name.clone());
            }
        }
        if !everyone && !s.crew.robots.iter().any(|r| r.id == robot || same(&r.name, robot)) {
            return Err(format!("There is no robot called \"{}\" in this crew.", robot.trim()));
        }
        let who = if everyone { "Every robot".to_string() } else { s.crew.robots.iter().find(|r| r.id == robot || same(&r.name, robot)).map(|r| r.name.clone()).unwrap_or_default() };
        if names.is_empty() {
            return Ok(format!("{who} already works with {called}."));
        }
        for name in &names {
            s.say(name, &format!("was given another model: {called}"));
        }
        Ok(format!("{who} now works with {called}. A robot in the middle of a turn changes over at its next step."))
    })
}

/// Adds a standing instruction for one robot (by id or name), or for every robot when `robot` is empty.
pub fn tell(id: &str, robot: &str, text: &str) -> Result<String, String> {
    let text = clip(text.trim(), 500);
    if text.chars().count() < 3 {
        return Err("Say what the instruction is.".to_string());
    }
    change(id, |s| {
        let (list, who) = if robot.trim().is_empty() || same(robot, "all") {
            (&mut s.crew.orders, "every robot".to_string())
        } else {
            let r = s.crew.robots.iter_mut().find(|r| r.id == robot || same(&r.name, robot)).ok_or(format!("There is no robot called \"{}\" in this crew.", robot.trim()))?;
            let name = r.name.clone();
            (&mut r.orders, name)
        };
        if list.iter().any(|o| same(o, &text)) {
            return Ok(format!("{who} already has that instruction."));
        }
        if list.len() >= MAX_ORDERS {
            return Err(format!("There are already {MAX_ORDERS} instructions here. Remove one, or fold them into the job."));
        }
        list.push(text.clone());
        s.say("", &format!("You told {who}: {}", clip(&text, 120)));
        Ok(format!("Added for {who}. A robot that is working now is told at its next step; the others start their next turn with it."))
    })
}

/// Takes a standing instruction away again, by its place in the list (starting at 0).
pub fn untell(id: &str, robot: &str, index: usize) -> Result<String, String> {
    change(id, |s| {
        let list = if robot.trim().is_empty() { &mut s.crew.orders } else { &mut s.crew.robots.iter_mut().find(|r| r.id == robot || same(&r.name, robot)).ok_or("That robot is no longer in the crew.")?.orders };
        if index >= list.len() {
            return Err("That instruction is no longer there.".to_string());
        }
        list.remove(index);
        Ok("The instruction was removed.".to_string())
    })
}

/// Everything a robot goes by that the user can change, as one text: when it differs from what a
/// working robot was started with, the robot is told.
pub fn brief(store: &Store, robot: &Robot) -> String {
    let mut s = format!("# The crew's mission\n{}\n\n# Your job\n{}\n", store.crew.mission, robot.job);
    if !robot.never.is_empty() {
        s.push_str(&format!("\n# Never\n{}\n", robot.never));
    }
    if !store.crew.rules_text().is_empty() {
        s.push_str(&format!("\n# Ground rules\n{}\n", store.crew.rules_text()));
    }
    let orders: Vec<&String> = store.crew.orders.iter().chain(robot.orders.iter()).collect();
    if !orders.is_empty() {
        s.push_str("\n# Standing instructions from the user\nAdded after your job was written. Where one differs from the job, the instruction wins; a later one wins over an earlier one.\n");
        for o in orders {
            s.push_str(&format!("- {o}\n"));
        }
    }
    s
}

/// Makes a new crew. It starts switched off.
pub fn create(spec: &Spec, folder: &Path) -> Result<Store, String> {
    let existing = all();
    if existing.len() >= MAX_CREWS {
        return Err(format!("There are already {MAX_CREWS} crews. Remove one first."));
    }
    if existing.iter().any(|s| same(&s.crew.name, &spec.name)) {
        return Err(format!("There is already a crew called \"{}\".", spec.name.trim()));
    }
    let crew = build(spec, folder, None)?;
    let store = Store { crew, items: Vec::new(), next_n: 1, status: HashMap::new(), feed: Vec::new(), spend: BTreeMap::new() };
    write(&store)?;
    Ok(store)
}

/// Replaces what a crew is, keeping its board. A stage that still holds items cannot be dropped.
pub fn redefine(id: &str, spec: &Spec) -> Result<Crew, String> {
    if all().iter().any(|s| s.crew.id != id && same(&s.crew.name, &spec.name)) {
        return Err(format!("There is already another crew called \"{}\".", spec.name.trim()));
    }
    change(id, |store| {
        let crew = build(spec, Path::new(&store.crew.folder), Some(&store.crew))?;
        for old in &store.crew.stages {
            let left = store.items.iter().filter(|i| i.stage == old.name).count();
            if left > 0 && !crew.stages.iter().any(|s| same(&s.name, &old.name)) {
                return Err(format!("The stage \"{}\" still holds {left} item{}. Keep the stage, or clear those items first.", old.name, if left == 1 { "" } else { "s" }));
            }
        }
        // A stage whose name only changed its capitals keeps its items.
        for item in store.items.iter_mut() {
            if let Some(s) = crew.stages.iter().find(|s| same(&s.name, &item.stage)) {
                item.stage = s.name.clone();
            }
        }
        // Release holds and clean live step sidecars for any robots removed in this edit.
        let removed_ids: Vec<String> = store.crew.robots.iter().filter(|old_r| !crew.robots.iter().any(|r| r.id == old_r.id)).map(|r| r.id.clone()).collect();
        let at = now();
        for rid in &removed_ids {
            store.let_go(rid, at, false);
            clear_live_step(&store.crew.id, rid);
        }
        store.status.retain(|id, _| crew.robots.iter().any(|r| &r.id == id));
        store.crew = crew.clone();
        Ok(crew)
    })
}

pub fn remove(id: &str) -> Result<String, String> {
    if !safe_id(id) {
        return Err("There is no such crew.".to_string());
    }
    let _lock = Lock::take(id)?;
    let store = load_uncached(id).ok_or("There is no such crew.")?;
    let path = file(id);
    std::fs::remove_file(&path).map_err(|e| format!("could not remove the crew: {e}"))?;
    cache_remove(&path);
    for r in &store.crew.robots {
        clear_live_step(id, &r.id);
    }
    Ok(store.crew.name)
}

/// Switches a crew on or off: see [`set_on_since`].
pub fn set_on(id: &str, on: bool, who: Who) -> Result<Crew, String> {
    set_on_since(id, on, who, None)
}

/// Switches a crew on or off. `who` decides one thing: a crew that is off by the user's hand (or
/// was never started) is started by their hand and by nothing else. `since` is when the turn of
/// the conversation began in which an AI asks, where that is known.
///
/// The background service decides, because it keeps the switches. Any other program (a window, a
/// terminal, the command line) asks the service and says what it was told.
pub fn set_on_since(id: &str, on: bool, who: Who, since: Option<u64>) -> Result<Crew, String> {
    // A test is its own service.
    #[cfg(test)]
    if switches(|known| known.is_none()) {
        keep_switches();
    }
    if let Some(done) = switches(|known| known.map(|known| switch(known, id, on, who, since))) {
        // Wake the scheduler ONLY AFTER `change()` has written `on = true` to disk and `SWITCHES`
        // has been released, so `all_settled()` always observes the updated file atomically.
        if on && done.is_ok() {
            wake_scheduler();
        }
        return done;
    }
    use crate::daemon::Switched;
    let name = || load(id).map(|s| s.crew).ok_or_else(|| "There is no such crew any more.".to_string());
    match crate::daemon::crew_switch(id, on, who.word()) {
        Switched::Done(Ok(())) => name(),
        Switched::Done(Err(why)) => Err(why),
        // A service from before the service kept the switches: it goes by the file, as it always did.
        Switched::Earlier => switch_in_file(id, on, who),
        Switched::NoService if on => Err("Not started: LS Code's background service, which runs the robots, could not be reached. Close LS Code, open it again and start the crew.".to_string()),
        // A stop is never lost. With no service to tell, it is written down, and the service takes
        // it as the user's own stop when it next runs.
        Switched::NoService => switch_in_file(id, false, Who::User),
    }
}

/// The switch itself, in the background service.
fn switch(known: &mut Switches, id: &str, on: bool, who: Who, since: Option<u64>) -> Result<Crew, String> {
    let at = now();
    change(id, |s| {
        if on && !Path::new(&s.crew.folder).is_dir() {
            return Err(format!("The crew's folder {} is not there any more.", s.crew.folder));
        }
        // A crew the service has not seen yet is off, and the user's to start. A stop that was
        // written to the file since the service last looked is the user's stop.
        let mut sw = known.get(id).copied().unwrap_or(Switch { on: false, hand: true, at: 0 });
        if sw.on && !s.crew.on {
            sw = Switch { on: false, hand: true, at };
        }
        let was = sw.on;
        // Their stop came after their last word to this AI: the stop stands.
        let late = who == Who::WithUser && since.is_some_and(|began| began < sw.at);
        if on && !was && sw.hand && (!who.hand() || late) {
            known.insert(id.to_string(), sw);
            s.crew.on = false;
            s.crew.off_by_ai = false;
            // Said once, not at every try of a task that keeps trying.
            s.say_once("", match who {
                Who::Command => "A command tried to start the crew. It stays off until you start it yourself.",
                Who::WithUser => "The AI tried to start the crew, but you had stopped it after your last message. It stays off until you start it.",
                _ => "An AI working by itself tried to start the crew. It stays off until you start it yourself.",
            });
            let name = &s.crew.name;
            return Ok(Err(if late {
                format!("Not started. The user switched the crew \"{name}\" off after their last message to you, so it stays off. Tell them it is off. They start it with Start on the Crew page, or by asking you in a new message.")
            } else {
                format!("Not started. The crew \"{name}\" was switched off by the user (or they have not started it yet), and only the user starts it: with Start on the Crew page of the LS Code window, or by typing /crew start {name} in LS Code. LS Code's background service keeps this, so no command, setting or changed file starts the crew, and a start made any other way is undone. This is the user's decision and not a fault to repair: say in your report that the crew is off and that only the user starts it, and go on with the rest of your task.")
            }));
        }
        if on {
            sw = Switch { on: true, hand: false, at: 0 };
        } else if was || who.hand() {
            // Only what an AI working alone or a command switched off may one of those switch on
            // again. "Stopping" a crew the user already stopped does not make the stop theirs to undo.
            // A stop at the user's word is as old as that word, so the AI that was told to "restart
            // the crew" can start it again in the same turn, and an older turn of another
            // conversation cannot.
            let when = match who {
                Who::User => at,
                Who::WithUser => since.unwrap_or(at),
                Who::Alone | Who::Command => 0,
            };
            // (And a stop is never made older than it is by stopping the crew a second time.)
            sw = Switch { on: false, hand: who.hand(), at: if was { when } else { when.max(sw.at) } };
        }
        known.insert(id.to_string(), sw);
        let told = s.crew.on != sw.on || s.crew.off_by_ai != (!sw.on && !sw.hand);
        s.crew.on = sw.on;
        s.crew.off_by_ai = !sw.on && !sw.hand;
        if on {
            // Starting again is the user saying "try again": robots paused for trouble get another go.
            for st in s.status.values_mut() {
                st.fails = 0;
                st.idle = 0;
                st.trouble.clear();
            }
        }
        // The page says who did it, so a crew that starts or stops is never a riddle.
        if was != on || told {
            s.say("", said(on, who));
        }
        Ok(Ok(s.crew.clone()))
    })?
}

fn said(on: bool, who: Who) -> &'static str {
    match (on, who) {
        (true, Who::User) => "You started the crew.",
        (true, Who::WithUser) => "The AI started the crew, in a conversation with you.",
        (true, Who::Alone) => "An AI working by itself started the crew again.",
        (true, Who::Command) => "The crew was started from the command line.",
        (false, Who::User) => "You stopped the crew. It stays off until you start it.",
        (false, Who::WithUser) => "The AI stopped the crew, in a conversation with you. It stays off until you start it.",
        (false, Who::Alone) => "An AI working by itself stopped the crew.",
        (false, Who::Command) => "The crew was stopped from the command line.",
    }
}

/// The switch as it was before the service kept it: written straight to the crew's file. Used
/// while the running service is an earlier copy of the program (it goes by the file), and for a
/// stop when no service runs at all.
fn switch_in_file(id: &str, on: bool, who: Who) -> Result<Crew, String> {
    change(id, |s| {
        if on && !Path::new(&s.crew.folder).is_dir() {
            return Err(format!("The crew's folder {} is not there any more.", s.crew.folder));
        }
        if on && !who.hand() && !s.crew.on && !s.crew.off_by_ai {
            return Ok(Err(format!("Not started. The crew \"{}\" was switched off by the user (or they have not started it yet), and only the user starts it: with Start on the Crew page of the LS Code window, or by typing /crew start {} in LS Code.", s.crew.name, s.crew.name)));
        }
        let was = s.crew.on;
        s.crew.on = on;
        s.crew.off_by_ai = !on && !who.hand() && (was || s.crew.off_by_ai);
        if was != on {
            s.say("", said(on, who));
        }
        Ok(Ok(s.crew.clone()))
    })?
}

/// What the background service answers when another program asks it to switch a crew.
pub fn switch_for(id: &str, on: bool, who: Who) -> Result<(), String> {
    set_on(id, on, who).map(|_| ())
}

/// Sets how fast a crew works and what it may spend, on a crew that may be working: both apply
/// from the robots' next turn. `nonstop` None and `daily` None leave that one as it is; a daily
/// limit of 0 means no limit.
pub fn set_pace(id: &str, nonstop: Option<bool>, daily: Option<f64>) -> Result<String, String> {
    if nonstop.is_none() && daily.is_none() {
        return Err("Say what to change: nonstop true or false, or daily_limit in USD (0 for no limit).".to_string());
    }
    if daily.is_some_and(|d| !d.is_finite() || d < 0.0) {
        return Err("The daily limit is an amount in USD, or 0 for no limit.".to_string());
    }
    change(id, |s| {
        let mut said = Vec::new();
        if let Some(on) = nonstop {
            if s.crew.nonstop != on {
                s.crew.nonstop = on;
                s.say("", if on { "The crew works non-stop now: no rest between turns, no limit on turns." } else { "The crew is back at its usual pace: a rest between turns, 20 turns an hour at the most." });
            }
            said.push(if on {
                format!("{} works non-stop: each robot goes again the moment its turn ends, for as long as there is work.", s.crew.name)
            } else {
                format!("{} works at its usual pace: a robot rests between turns and takes 20 turns an hour at the most.", s.crew.name)
            });
        }
        if let Some(d) = daily {
            let limit = if d <= 0.0 { None } else { Some(d.min(10_000.0)) };
            if s.crew.daily_usd != limit {
                s.crew.daily_usd = limit;
                s.say("", &match limit { Some(l) => format!("The spending limit is ${l:.2} a day now."), None => "The crew has no spending limit now.".to_string() });
            }
            said.push(match limit { Some(l) => format!("It may spend ${l:.2} a day."), None => "It has no spending limit.".to_string() });
        }
        // What still stops a non-stop crew, said where it is switched on.
        if nonstop == Some(true) {
            said.push(match s.crew.daily_usd { Some(l) => format!("It still stops for the day at its spending limit (${l:.2})."), None => "Nothing stops it but you: it has no spending limit.".to_string() });
        }
        wake_scheduler();
        Ok(said.join(" "))
    })
}

// ---------- The board ----------

/// Two keys that mean the same thing compare equal: capitals, "https://", "www." and a slash at
/// the end do not make a different lead.
pub fn tidy_key(key: &str) -> String {
    let k = key.trim().to_lowercase();
    let k = k.strip_prefix("https://").or_else(|| k.strip_prefix("http://")).unwrap_or(&k);
    let k = k.strip_prefix("www.").unwrap_or(k);
    k.trim_end_matches('/').split_whitespace().collect::<Vec<_>>().join(" ")
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[derive(Debug, PartialEq)]
pub enum Added {
    New(u64),
    /// The key is on the board already: which item, and in which stage.
    Known(u64, String),
}

impl Store {
    pub fn robot(&self, id: &str) -> Option<&Robot> {
        self.crew.robots.iter().find(|r| r.id == id)
    }

    fn stage(&self, name: &str) -> Option<&Stage> {
        self.crew.stages.iter().find(|s| same(&s.name, name))
    }

    pub fn say(&mut self, robot: &str, text: &str) {
        self.feed.push(FeedLine { at: now(), robot: robot.to_string(), text: clip(text, 240) });
        if self.feed.len() > MAX_FEED {
            let cut = self.feed.len() - MAX_FEED;
            self.feed.drain(..cut);
        }
    }

    /// The same, for something that may happen over and over: said once in half an hour.
    fn say_once(&mut self, robot: &str, text: &str) {
        let at = now();
        if !self.feed.iter().rev().take(12).any(|l| l.text == text && l.at + 1800 > at) {
            self.say(robot, text);
        }
    }

    fn free(item: &Item, at: u64) -> bool {
        item.hold.as_ref().is_none_or(|h| h.until <= at)
    }

    /// Whether a robot could take this item now.
    fn ready(&self, item: &Item, at: u64) -> bool {
        let needs_ok = self.stage(&item.stage).is_some_and(|s| s.needs_ok);
        Self::free(item, at) && !item.stuck && item.question.is_none() && (!needs_ok || item.ok == Some(true))
    }

    /// How many items a robot could take from a stage now.
    pub fn ready_in(&self, stage: &str, at: u64) -> usize {
        self.items.iter().filter(|i| i.stage == stage && self.ready(i, at)).count()
    }

    /// Whether an item waits for the user's OK before a robot may take it.
    fn waits_for_ok(&self, item: &Item) -> bool {
        item.ok.is_none() && self.stage(&item.stage).is_some_and(|s| s.needs_ok)
    }

    /// Items waiting for the user: to approve, or to answer a robot's question, or stuck.
    pub fn needs_user(&self) -> (usize, usize, usize) {
        let (mut ok, mut asks, mut stuck) = (0, 0, 0);
        for i in &self.items {
            if i.ok.is_none() && self.crew.stages.iter().any(|s| s.needs_ok && same(&s.name, &i.stage)) {
                ok += 1;
            }
            if i.question.is_some() {
                asks += 1;
            }
            if i.stuck {
                stuck += 1;
            }
        }
        (ok, asks, stuck)
    }

    /// The items the page is given, newest first: the newest of the board, the newest of every
    /// stage, and whatever waits for the user however old it is. The page counts what waits for
    /// the user over the whole board, so every one of those has to be among the items it can show.
    pub fn shown(&self) -> Vec<&Item> {
        let mut in_stage: HashMap<&str, usize> = HashMap::new();
        let mut waiting = 0;
        let mut out = Vec::new();
        for (age, item) in self.items.iter().rev().enumerate() {
            let nth = in_stage.entry(item.stage.as_str()).or_default();
            *nth += 1;
            let waits = item.stuck || item.question.is_some() || self.waits_for_ok(item);
            if waits {
                waiting += 1;
            }
            if age < SHOWN_NEWEST || *nth <= SHOWN_PER_STAGE || (waits && waiting <= SHOWN_WAITING) {
                out.push(item);
            }
        }
        out
    }

    /// Gives a robot the items it already holds, then the oldest ready ones from its stage, up to `count`.
    pub fn take(&mut self, robot_id: &str, count: usize, at: u64) -> Result<Vec<Item>, String> {
        let robot = self.robot(robot_id).cloned().ok_or("You are not part of this crew any more.")?;
        let Some(stage) = robot.takes.clone() else {
            return Err("Your job is to make new items, not to take them: add what you find with action add.".to_string());
        };
        let count = count.clamp(1, 25);
        let mut mine: Vec<u64> = self.items.iter().filter(|i| i.hold.as_ref().is_some_and(|h| h.robot == robot_id && h.until > at)).map(|i| i.n).collect();
        let mut ready: Vec<(u64, u64)> = self.items.iter().filter(|i| i.stage == stage && self.ready(i, at)).map(|i| (i.updated, i.n)).collect();
        ready.sort();
        for (_, n) in ready {
            if mine.len() >= count {
                break;
            }
            if !mine.contains(&n) {
                mine.push(n);
            }
        }
        let mut out = Vec::new();
        for item in self.items.iter_mut().filter(|i| mine.contains(&i.n)) {
            item.hold = Some(Hold { robot: robot_id.to_string(), until: at + HOLD_SECS });
            out.push(item.clone());
        }
        Ok(out)
    }

    /// Puts a new item on the board. `by` is a robot's id, or empty for the user.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&mut self, by: &str, title: &str, key: &str, fields: BTreeMap<String, String>, note: &str, stage: Option<&str>, at: u64) -> Result<Added, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("An item needs a title: a few words that say what it is.".to_string());
        }
        let key = tidy_key(if key.trim().is_empty() { title } else { key });
        if let Some(known) = self.items.iter().find(|i| i.key == key) {
            return Ok(Added::Known(known.n, known.stage.clone()));
        }
        let into = match (self.robot(by).cloned(), stage.map(str::trim).filter(|s| !s.is_empty())) {
            (Some(r), Some(want)) => r.gives.iter().find(|g| same(g, want)).cloned().ok_or(format!("You may put items into {}, not into \"{want}\".", r.gives.join(" or ")))?,
            (Some(r), None) => r.gives[0].clone(),
            (None, Some(want)) => self.stage(want).map(|s| s.name.clone()).ok_or(format!("There is no stage \"{want}\"."))?,
            (None, None) => self.crew.stages[0].name.clone(),
        };
        if self.items.len() >= MAX_ITEMS {
            self.shed();
            if self.items.len() >= MAX_ITEMS {
                return Err(format!("The board is full ({MAX_ITEMS} items). Nothing more can be added until the user clears finished ones."));
            }
        }
        let n = self.next_n.max(1);
        self.next_n = n + 1;
        let who = self.robot(by).map(|r| r.name.clone()).unwrap_or_else(|| "You".to_string());
        let notes = if note.trim().is_empty() { Vec::new() } else { vec![Note { by: who.clone(), at, text: clip(note.trim(), 600) }] };
        let fields = fields.into_iter().filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty()).take(20).map(|(k, v)| (clip(k.trim(), 40), clip(v.trim(), 600))).collect();
        self.items.push(Item { n, key, title: clip(title, 160), fields, stage: into, notes, by: who, created: at, updated: at, hold: None, ok: None, tries: 0, stuck: false, question: None });
        Ok(Added::New(n))
    }

    /// Drops the oldest items that are finished (in a stage no robot takes from) to make room.
    fn shed(&mut self) {
        let taken: HashSet<&str> = self.crew.robots.iter().filter_map(|r| r.takes.as_deref()).collect();
        let mut done: Vec<(u64, u64)> = self.items.iter().filter(|i| !taken.contains(i.stage.as_str())).map(|i| (i.updated, i.n)).collect();
        done.sort();
        let drop: HashSet<u64> = done.into_iter().take(MAX_ITEMS / 5).map(|(_, n)| n).collect();
        self.items.retain(|i| !drop.contains(&i.n));
    }

    /// A robot hands an item it holds on to another stage.
    pub fn hand_on(&mut self, robot_id: &str, n: u64, to: &str, note: &str, fields: BTreeMap<String, String>, at: u64) -> Result<String, String> {
        let robot = self.robot(robot_id).cloned().ok_or("You are not part of this crew any more.")?;
        let to = robot.gives.iter().find(|g| same(g, to)).cloned().ok_or(format!("You may move items to {}, not to \"{}\".", robot.gives.join(" or "), to.trim()))?;
        let waits = self.stage(&to).is_some_and(|s| s.needs_ok);
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or(format!("There is no item {n} on the board."))?;
        if !item.hold.as_ref().is_some_and(|h| h.robot == robot_id) {
            return Err(format!("Item {n} is not yours to move: take it first (action take). You can only move items you hold."));
        }
        item.stage = to.clone();
        item.hold = None;
        item.ok = None;
        item.tries = 0;
        item.updated = at;
        for (k, v) in fields.into_iter().filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty()).take(20) {
            item.fields.insert(clip(k.trim(), 40), clip(v.trim(), 600));
        }
        if !note.trim().is_empty() {
            item.notes.push(Note { by: robot.name.clone(), at, text: clip(note.trim(), 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        let title = item.title.clone();
        if let Some(st) = self.status.get_mut(robot_id) {
            st.handled += 1;
        }
        self.say(&robot.name, &format!("moved \"{}\" to {to}{}", clip(&title, 60), if waits { " (waits for your OK)" } else { "" }));
        Ok(to)
    }

    /// A robot gives an item back without finishing it. With a question, it waits for the user.
    pub fn give_back(&mut self, robot_id: &str, n: u64, note: &str, question: Option<&str>, at: u64) -> Result<&'static str, String> {
        let name = self.robot(robot_id).map(|r| r.name.clone()).ok_or("You are not part of this crew any more.")?;
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or(format!("There is no item {n} on the board."))?;
        if !item.hold.as_ref().is_some_and(|h| h.robot == robot_id) {
            return Err(format!("Item {n} is not held by you."));
        }
        item.hold = None;
        item.updated = at;
        let said = question.map(str::trim).filter(|q| !q.is_empty());
        let text = said.unwrap_or(note.trim());
        if !text.is_empty() {
            item.notes.push(Note { by: name.clone(), at, text: clip(text, 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        let title = item.title.clone();
        let how = if let Some(q) = said {
            item.question = Some(clip(q, 600));
            "It waits for the user's answer."
        } else {
            item.tries += 1;
            if item.tries >= MAX_TRIES {
                item.stuck = true;
                "It was handed back too often and is set aside as stuck for the user to look at."
            } else {
                "It is back in its stage and will be tried again."
            }
        };
        self.say(&name, &format!("{} \"{}\"", if said.is_some() { "needs you for" } else { "handed back" }, clip(&title, 60)));
        Ok(how)
    }

    /// At the end of a robot's turn: whatever it still holds goes back. It counts as a try at the
    /// item only when the turn ran its course (`tried`). A turn the user stopped, or one cut off
    /// by the service ending, says nothing about the item, and must not make it look stuck.
    pub fn let_go(&mut self, robot_id: &str, at: u64, tried: bool) -> usize {
        let mut n = 0;
        for item in self.items.iter_mut().filter(|i| i.hold.as_ref().is_some_and(|h| h.robot == robot_id)) {
            item.hold = None;
            if tried {
                item.tries += 1;
                item.stuck = item.tries >= MAX_TRIES;
            }
            item.updated = at;
            n += 1;
        }
        n
    }

    /// The user's yes or no for items waiting in a stage that needs it. `only` empty = every waiting item.
    pub fn decide(&mut self, only: &[u64], yes: bool, at: u64) -> usize {
        self.decide_in(only, None, yes, at)
    }

    /// Like [`decide`], optionally restricted to a single stage name.
    pub fn decide_in(&mut self, only: &[u64], stage: Option<&str>, yes: bool, at: u64) -> usize {
        let stages: Vec<String> = self
            .crew
            .stages
            .iter()
            .filter(|s| s.needs_ok && stage.is_none_or(|st| same(&s.name, st)))
            .map(|s| s.name.clone())
            .collect();
        let mut n = 0;
        for item in self.items.iter_mut().filter(|i| stages.contains(&i.stage) && i.ok.is_none() && (only.is_empty() || only.contains(&i.n))) {
            item.ok = Some(yes);
            item.updated = at;
            n += 1;
        }
        if n > 0 {
            self.say("", &format!("You {} {n} item{}.", if yes { "approved" } else { "declined" }, if n == 1 { "" } else { "s" }));
        }
        n
    }

    /// Manually moves an item to another stage (used from the Crew board).
    pub fn move_item(&mut self, n: u64, to: &str, note: &str, force: bool, at: u64) -> Result<String, String> {
        let target = self.stage(to).map(|s| s.name.clone()).ok_or_else(|| format!("There is no stage \"{}\".", to.trim()))?;
        let waits = self.stage(&target).is_some_and(|s| s.needs_ok);
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or("That item is no longer on the board.")?;
        if !force && item.hold.as_ref().is_some_and(|h| h.until > at) {
            return Err("A robot is working on that item right now. Wait for it to finish, or stop the crew first.".to_string());
        }
        if item.stage == target {
            return Ok(target);
        }
        item.stage = target.clone();
        item.hold = None;
        item.ok = None;
        item.tries = 0;
        item.stuck = false;
        item.question = None;
        item.updated = at;
        if !note.trim().is_empty() {
            item.notes.push(Note { by: "You".to_string(), at, text: clip(note.trim(), 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        let title = item.title.clone();
        self.say("", &format!("You moved \"{}\" to {target}{}", clip(&title, 60), if waits { " (waits for your OK)" } else { "" }));
        Ok(target)
    }

    /// Puts a stuck, questioned, or declined item back into play.
    pub fn retry_item(&mut self, n: u64, note: &str, at: u64) -> Result<String, String> {
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or("That item is no longer on the board.")?;
        if !note.trim().is_empty() {
            item.notes.push(Note { by: "You".to_string(), at, text: clip(note.trim(), 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        let was_declined = item.ok == Some(false);
        if was_declined {
            item.ok = None;
        }
        item.question = None;
        item.stuck = false;
        item.tries = 0;
        item.hold = None;
        item.updated = at;
        let title = item.title.clone();
        let stage = item.stage.clone();
        self.say("", &format!("You reset \"{}\" in {stage}", clip(&title, 60)));
        Ok(if was_declined {
            format!("\"{}\" is waiting for your OK again.", clip(&title, 60))
        } else {
            format!("\"{}\" is back in {stage} for the robots.", clip(&title, 60))
        })
    }

    /// Edits an item's title, fields, and/or appends a user note.
    pub fn edit_item(&mut self, n: u64, title: Option<&str>, note: &str, fields: Option<BTreeMap<String, String>>, at: u64) -> Result<String, String> {
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or("That item is no longer on the board.")?;
        if let Some(t) = title.map(str::trim) {
            if t.is_empty() {
                return Err("An item needs a title.".to_string());
            }
            item.title = clip(t, 160);
        }
        if let Some(map) = fields {
            for (k, v) in map.into_iter().take(20) {
                let key = clip(k.trim(), 40);
                if key.is_empty() {
                    continue;
                }
                if v.trim().is_empty() {
                    item.fields.remove(&key);
                } else {
                    item.fields.insert(key, clip(v.trim(), 600));
                }
            }
        }
        if !note.trim().is_empty() {
            item.notes.push(Note { by: "You".to_string(), at, text: clip(note.trim(), 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        item.updated = at;
        let saved = item.title.clone();
        self.say("", &format!("You updated \"{}\"", clip(&saved, 60)));
        Ok(format!("Updated \"{}\".", clip(&saved, 60)))
    }

    /// The user answers a robot's question about an item, or says to try a stuck one again.
    pub fn answer(&mut self, n: u64, text: &str, at: u64) -> Result<(), String> {
        let item = self.items.iter_mut().find(|i| i.n == n).ok_or("That item is no longer on the board.")?;
        if !text.trim().is_empty() {
            item.notes.push(Note { by: "You".to_string(), at, text: clip(text.trim(), 600) });
            if item.notes.len() > 12 {
                item.notes.remove(0);
            }
        }
        item.question = None;
        item.stuck = false;
        item.tries = 0;
        item.updated = at;
        Ok(())
    }

    pub fn spent_today(&self) -> f64 {
        self.spend.get(&today()).copied().unwrap_or(0.0)
    }

    /// One line per stage, for a robot or for the terminal.
    pub fn counts(&self, at: u64) -> String {
        let mut stats = vec![(0usize, 0usize, 0usize); self.crew.stages.len()];
        for item in &self.items {
            if let Some(idx) = self.crew.stages.iter().position(|s| s.name == item.stage) {
                let st = &mut stats[idx];
                st.0 += 1;
                if self.crew.stages[idx].needs_ok && item.ok.is_none() {
                    st.1 += 1;
                }
                if !Self::free(item, at) {
                    st.2 += 1;
                }
            }
        }
        self.crew
            .stages
            .iter()
            .zip(stats)
            .map(|(s, (all, waiting, held))| {
                let mut extra = Vec::new();
                if waiting > 0 {
                    extra.push(format!("{waiting} waiting for the user's OK"));
                }
                if held > 0 {
                    extra.push(format!("{held} being worked on"));
                }
                format!("{}: {all}{}", s.name, if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn item_for_model(i: &Item) -> String {
    let mut s = format!("Item {} [{}] {}\n  key: {}", i.n, i.stage, i.title, i.key);
    for (k, v) in &i.fields {
        s.push_str(&format!("\n  {k}: {v}"));
    }
    for n in i.notes.iter().rev().take(4).rev() {
        s.push_str(&format!("\n  note from {}: {}", n.by, n.text));
    }
    s
}

// ---------- What a robot is told ----------

/// The message a robot's turn starts with: who it is, how the crew works, and what to do now.
#[cfg(test)]
pub fn turn_prompt(store: &Store, robot: &Robot, at: u64) -> String {
    turn_prompt_with(store, robot, at, None)
}

fn turn_prompt_with(store: &Store, robot: &Robot, at: u64, claimed: Option<&[Item]>) -> String {
    let crew = &store.crew;
    let flow = crew.stages.iter().map(|s| if s.needs_ok { format!("{} (needs the user's OK)", s.name) } else { s.name.clone() }).collect::<Vec<_>>().join(" -> ");
    let mut who = String::new();
    for r in &crew.robots {
        let does = match &r.takes {
            Some(t) => format!("takes items from \"{t}\" and puts them into {}", r.gives.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(" or ")),
            None => format!("makes new items and puts them into {}", r.gives.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(" or ")),
        };
        who.push_str(&format!("- {}{}: {does}.\n", r.name, if r.id == robot.id { " (you)" } else { "" }));
    }
    let stages = crew.stages.iter().filter(|s| !s.about.is_empty()).map(|s| format!("- {}: {}\n", s.name, s.about)).collect::<String>();
    let notebook = store.status.get(&robot.id).map(|s| s.notebook.trim()).filter(|n| !n.is_empty()).unwrap_or("(empty: this is your first turn, or you wrote nothing down yet)");
    let gives = robot.gives.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(" or ");
    let mut preclaimed = String::new();
    let steps = match (&robot.takes, claimed) {
        (Some(t), Some(items)) if !items.is_empty() => {
            preclaimed = format!(
                "\n# Your items for this turn (already taken from \"{t}\")\n{}\n",
                items.iter().map(item_for_model).collect::<Vec<_>>().join("\n\n")
            );
            format!(
                "1. The {} item{} below {} already held for you from \"{t}\" — start working on them right away (no need to call action \"take\" first unless you finish these and want more).\n\
2. Work on the items one at a time, as your job says. Read each item's fields and notes first: the robot before you wrote them for you.\n\
3. As soon as one item is finished, hand it on with action \"move\" to {gives}, with a note that tells the next robot (or the user) what you found, and with fields for the facts. Do not keep finished items until the end of the turn.\n\
4. An item you cannot finish: action \"release\" with a note saying why. If only the user can unblock it (a sign-in, a decision, a missing fact), release it with \"question\" set to what you need from them.",
                items.len(),
                if items.len() == 1 { "" } else { "s" },
                if items.len() == 1 { "is" } else { "are" },
            )
        }
        (Some(t), _) => format!(
            "1. Call the board tool with action \"take\" (count {batch}) to get your items from \"{t}\". If it gives you none, say so in one line and end the turn: you are started again when there is work.\n\
2. Work on the items one at a time, as your job says. Read an item's fields and notes first: the robot before you wrote them for you.\n\
3. As soon as one item is finished, hand it on with action \"move\" to {gives}, with a note that tells the next robot (or the user) what you found, and with fields for the facts. Do not keep finished items until the end of the turn.\n\
4. An item you cannot finish: action \"release\" with a note saying why. If only the user can unblock it (a sign-in, a decision, a missing fact), release it with \"question\" set to what you need from them.",
            batch = robot.batch
        ),
        (None, _) => format!(
            "1. Do your job: find or make new items. Look at your notebook first, so you do not repeat what you already covered.\n\
2. Put each one on the board with action \"add\" as soon as you have it: a title, a key and fields for the facts. The key is what makes an item the same item (a site's address, an email address, a file's path): an item whose key is already on the board is refused, so you never need to check for duplicates yourself.\n\
3. They go into {gives}. Aim for about {batch} good items this turn; a few good ones are worth more than many weak ones.\n\
4. When you have covered what you set out to cover, end the turn. You are started again after your rest.",
            batch = robot.batch
        ),
    };
    let files = if robot.writes {
        "- You are the only robot changing files in this folder right now; the others wait for you. Look at what is there before you change it (another robot may have changed it since your last turn), keep each change small and complete, and leave the project working: run its checks before you hand an item on.\n"
    } else {
        "- Do not change files in the project folder: another robot may be working there. What you produce goes on the board.\n"
    };
    format!(
        "You are {name}, a robot in the crew \"{crew_name}\". You work by yourself. Nobody is watching this turn and nobody can answer a question, so decide sensibly and carry on.\n\
\n\
{brief}\
\n\
# How the crew works\n\
Work moves along a board, stage by stage: {flow}\n{stages}{who}\
The robots do not talk to each other. Everything another robot needs to know goes into the item: its fields and your note.\n\
\n\
# The board now\n{counts}\n\
\n\
# Your notebook (what you wrote down in earlier turns)\n{notebook}\n\
{preclaimed}\
\n\
# This turn\n{steps}\n\
5. Say what you are doing with action \"status\" (one short line) when you start something new: the user watches it.\n\
6. Before you end, write down with action \"notebook\" what your next turn should know: what you covered, what to try next, what did not work. It replaces the old notebook, so keep what still matters.\n\
End with two or three plain lines: what you did, what is left.\n\
\n\
# Working next to the other robots\n\
- In the browser you share one window with the other robots. Work only in tabs you opened yourself and close them when you are done; a tab you did not open belongs to someone else.\n\
{files}",
        name = robot.name,
        crew_name = crew.name,
        brief = brief(store, robot),
        counts = store.counts(at),
    )
}

// ---------- The robot's own tool ----------

pub fn board_tool() -> ToolDef {
    ToolDef {
        name: "board".into(),
        description: "Your crew's board: where work comes from and where it goes. take gives you items to work on; add puts a new item on the board; move hands an item you hold on to its next stage; release gives one back unfinished; look shows what is on the board; status tells the user what you are doing; notebook saves what your next turn should know.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["take", "add", "move", "release", "look", "status", "notebook"] },
                "count": { "type": "integer", "description": "take: how many items you want at most." },
                "item": { "type": "integer", "description": "move, release: the item's number." },
                "title": { "type": "string", "description": "add: a few words that say what the item is." },
                "key": { "type": "string", "description": "add: what makes this item the same item if found again (a site address, an email address, a file path). Items with a key already on the board are refused." },
                "fields": { "type": "object", "additionalProperties": { "type": "string" }, "description": "add, move: the facts, as name and value (for example email, contact_page, reason)." },
                "note": { "type": "string", "description": "add, move, release: what the next robot or the user should know about this item." },
                "to": { "type": "string", "description": "move: the stage it goes to. add: the stage it starts in, when you may give to more than one." },
                "question": { "type": "string", "description": "release: set this when only the user can unblock the item; say what you need from them." },
                "stage": { "type": "string", "description": "look: show the items of this stage. Left out, look shows how many items each stage holds." },
                "text": { "type": "string", "description": "status: one short line. notebook: everything your next turn should know (replaces the old notebook)." }
            },
            "required": ["action"]
        }),
    }
}

fn fields_of(args: &Value) -> BTreeMap<String, String> {
    args.get("fields")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect())
        .unwrap_or_default()
}

/// Carries out one call of the board tool for the robot in `seat`. Returns the line shown to the
/// user and what the model is told.
pub fn board_call(seat: &Seat, args: &Value) -> (String, ToolOutput) {
    let text = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let action = text("action");
    let at = now();
    let me = seat.robot.clone();
    let done = |summary: &str, r: Result<String, String>| (summary.to_string(), match r { Ok(c) => ToolOutput { ok: true, content: c }, Err(e) => ToolOutput::err(e) });
    match action.as_str() {
        "take" => {
            let count = args.get("count").and_then(Value::as_u64).unwrap_or(5) as usize;
            let r = change(&seat.crew, |s| s.take(&me, count, at)).map(|items| {
                if items.is_empty() {
                    "There is nothing for you to take right now. End your turn: you are started again when there is work.".to_string()
                } else {
                    format!("You hold {} item{}. Hand each on with action move as you finish it.\n\n{}", items.len(), if items.len() == 1 { "" } else { "s" }, items.iter().map(item_for_model).collect::<Vec<_>>().join("\n\n"))
                }
            });
            done("Take work from the board", r)
        }
        "add" => {
            let title = text("title");
            let r = change(&seat.crew, |s| {
                let name = s.robot(&me).map(|r| r.name.clone()).unwrap_or_default();
                let to = text("to");
                let added = s.add(&me, &title, &text("key"), fields_of(args), &text("note"), Some(to.as_str()).filter(|t| !t.is_empty()), at)?;
                if let Added::New(_) = added {
                    if let Some(st) = s.status.get_mut(&me) {
                        st.handled += 1;
                    }
                    s.say(&name, &format!("added \"{}\"", clip(&title, 70)));
                    wake_scheduler();
                }
                Ok(added)
            })
            .map(|a| match a {
                Added::New(n) => format!("Added as item {n}."),
                Added::Known(n, stage) => format!("Not added: this is already on the board as item {n} (in \"{stage}\"). Move on to the next one."),
            });
            done(&format!("Add to the board: {}", clip(&title, 60)), r)
        }
        "move" => {
            let n = args.get("item").and_then(Value::as_u64).unwrap_or(0);
            let r = change(&seat.crew, |s| s.hand_on(&me, n, &text("to"), &text("note"), fields_of(args), at)).map(|to| {
                wake_scheduler();
                format!("Item {n} is now in \"{to}\".")
            });
            done(&format!("Hand item {n} on to {}", text("to")), r)
        }
        "release" => {
            let n = args.get("item").and_then(Value::as_u64).unwrap_or(0);
            let q = text("question");
            let r = change(&seat.crew, |s| s.give_back(&me, n, &text("note"), Some(q.as_str()).filter(|q| !q.is_empty()), at)).map(|how| format!("Item {n} was given back. {how}"));
            done(&format!("Give item {n} back"), r)
        }
        "look" => {
            let stage = text("stage");
            let r = load(&seat.crew).ok_or("The crew is gone.".to_string()).map(|s| {
                if stage.is_empty() {
                    return s.counts(at);
                }
                let list: Vec<String> = s.items.iter().filter(|i| same(&i.stage, &stage)).rev().take(30).map(|i| format!("{}. {} ({})", i.n, i.title, i.key)).collect();
                if list.is_empty() { format!("\"{stage}\" holds nothing.") } else { format!("The newest in \"{stage}\":\n{}", list.join("\n")) }
            });
            done("Look at the board", r)
        }
        "status" => {
            let line = clip(&text("text"), 140);
            let r = change(&seat.crew, |s| {
                s.status.entry(me.clone()).or_default().doing = line.clone();
                Ok("Shown to the user.".to_string())
            });
            done(&line, r)
        }
        "notebook" => {
            let body: String = text("text").chars().take(MAX_NOTEBOOK).collect();
            let r = change(&seat.crew, |s| {
                s.status.entry(me.clone()).or_default().notebook = body.clone();
                Ok("Saved. Your next turn starts with it.".to_string())
            });
            done("Write in the notebook", r)
        }
        other => done("Board", Err(format!("There is no action \"{other}\". Use take, add, move, release, look, status or notebook."))),
    }
}

/// Locates the `lscode` CLI executable for external CLI subscription robots in full-access mode.
fn board_cli_exe() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if name.eq_ignore_ascii_case("lscode-app.exe") {
        let sibling = exe.with_file_name("lscode.exe");
        if sibling.is_file() {
            return Some(sibling.display().to_string());
        }
    }
    Some(exe.display().to_string())
}

/// Bridge instructions appended when a crew robot runs via an external subscription CLI
/// (Claude Code, Antigravity, Kimi Code, Codex, Gemini CLI, Copilot, OpenCode) that does not
/// natively expose LS Code's built-in `board` function tool.
pub fn cli_board_bridge_prompt(seat: &Seat, mode: PermissionMode) -> String {
    let cli_hint = if mode == PermissionMode::Full {
        board_cli_exe()
            .map(|exe| {
                format!(
                    "\n- For immediate mid-turn board feedback (`look`, `take`, `status`, `add`, `move`, `release`, `notebook`), you may also run:\n  `\"{exe}\" _crew-board --crew {crew} --robot {robot} --json '<JSON>'`\n  (Avoid repeating the same `add`/`move` in both the CLI command and `<lscode_board>` blocks.)",
                    crew = seat.crew,
                    robot = seat.robot
                )
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!(
        "\n\n# Board tool bridge (subscription CLI)\n\
Because you are running through an external subscription CLI, LS Code's built-in `board` tool is bridged for you automatically:\n\
- Include one `<lscode_board>{{...}}</lscode_board>` block in your final reply for each board action (`add`, `move`, `release`, `status`, `notebook`) using the exact JSON fields described above (e.g. `<lscode_board>{{\"action\":\"move\",\"item\":1,\"to\":\"checked\",\"note\":\"...\"}}</lscode_board>` or `<lscode_board>{{\"action\":\"notebook\",\"text\":\"...\"}}</lscode_board>`).\n\
- LS Code executes every `<lscode_board>` block on the real crew board as soon as your turn ends (works in look, edit, and full access modes) and strips the tags from your human summary.{cli_hint}"
    )
}

/// Extracts and executes `<lscode_board>...</lscode_board>` JSON blocks emitted by a CLI
/// subscription robot, returning `(cleaned_human_summary, applied_actions)`.
///
/// No block is left out without a word: one that cannot be run (JSON that does not parse even after
/// [`sanitize_board_json`], a value that is not an action object, an open tag with no closing tag)
/// comes back as a failed step, and its text stays in the summary. A block is taken out of the
/// summary only once something in it ran. The tag named in prose (such as `` `<lscode_board>` `` in
/// backticks) is not a block: it is left as it is, and the search goes on after it.
pub fn apply_board_blocks(seat: &Seat, text: &str) -> (String, Vec<(String, ToolOutput)>) {
    const OPEN: &str = "<lscode_board>";
    const CLOSE: &str = "</lscode_board>";
    let mut cleaned = String::with_capacity(text.len());
    let mut applied = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let after_open = &rest[start + OPEN.len()..];
        // The tag named in prose: it stays as it is, and the search goes on after it.
        if !looks_like_board_block(after_open) {
            cleaned.push_str(&rest[..start + OPEN.len()]);
            rest = after_open;
            continue;
        }
        // A block runs to the first closing tag (its JSON may name the open tag in a string). When
        // that does not parse and another block starts before it, this block's closing tag is missing.
        let opens_another = |end: usize| after_open[..end].match_indices(OPEN).any(|(i, _)| looks_like_board_block(&after_open[i + OPEN.len()..]));
        let block = after_open.find(CLOSE).map(|end| (end, parse_board_json(strip_board_fence(after_open[..end].trim()))));
        let (end, ran) = match block {
            Some((end, Ok(value))) => (Some(end), run_board_value(seat, value, &mut applied)),
            Some((end, Err(e))) if !opens_another(end) => {
                applied.push(board_block_not_run(format!("{e}. Send strict JSON on one line; write line breaks as \\n.")));
                (Some(end), false)
            }
            _ => {
                applied.push(board_block_not_run(format!("it has no closing {CLOSE} tag before the next block or the end of the reply.")));
                (None, false)
            }
        };
        let Some(end) = end else {
            cleaned.push_str(&rest[..start + OPEN.len()]);
            rest = after_open;
            continue;
        };
        let block_end = start + OPEN.len() + end + CLOSE.len();
        cleaned.push_str(&rest[..if ran { start } else { block_end }]);
        rest = &rest[block_end..];
    }
    cleaned.push_str(rest);
    (cleaned.trim().to_string(), applied)
}

/// Whether the text after an `<lscode_board>` tag starts a block: JSON (an object or a list) or a
/// code fence. Anything else is the tag named in prose.
fn looks_like_board_block(after_open: &str) -> bool {
    let inner = after_open.trim_start();
    inner.starts_with(['{', '[']) || inner.starts_with("```")
}

/// A board block that could not be run, as a failed step: shown to the user and kept in the transcript.
fn board_block_not_run(why: String) -> (String, ToolOutput) {
    ("Board block not run".to_string(), ToolOutput::err(format!("Board block not run: {why}")))
}

/// Runs what one `<lscode_board>` block holds: one action object, or a list of them. What cannot be
/// run comes back as a failed step. Returns whether any action ran.
fn run_board_value(seat: &Seat, value: Value, applied: &mut Vec<(String, ToolOutput)>) -> bool {
    const SHAPE: &str = r#"an action object such as {"action":"status","text":"..."}"#;
    let kind = |v: &Value| match v {
        Value::Null => "null",
        Value::Bool(_) => "true/false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    };
    match value {
        Value::Object(_) => {
            applied.push(board_call(seat, &value));
            true
        }
        Value::Array(list) if list.is_empty() => {
            applied.push(board_block_not_run(format!("the list holds no action. Send {SHAPE}, or a list of them.")));
            false
        }
        Value::Array(list) => {
            let mut ran = false;
            for (i, item) in list.iter().enumerate() {
                if item.is_object() {
                    applied.push(board_call(seat, item));
                    ran = true;
                } else {
                    applied.push(board_block_not_run(format!("item {} of the list is {}, not {SHAPE}.", i + 1, kind(item))));
                }
            }
            ran
        }
        other => {
            applied.push(board_block_not_run(format!("it holds {}, not {SHAPE}.", kind(&other))));
            false
        }
    }
}

/// The JSON inside a Markdown code fence when the block is fenced (3+ backticks or 3+ tildes,
/// bare or with a `json`, `JSON` or `jsonc` tag), with or without the closing fence. Anything else
/// is returned as it is.
fn strip_board_fence(block: &str) -> &str {
    let first_ch = block.as_bytes().first().copied();
    let Some(ch) = first_ch.filter(|&b| b == b'`' || b == b'~') else {
        return block;
    };
    let open_len = block.bytes().take_while(|&b| b == ch).count();
    if open_len < 3 {
        return block;
    }
    let body = &block[open_len..];
    let body = body.trim_end();
    let close_len = body.bytes().rev().take_while(|&b| b == ch).count();
    let body = if close_len >= open_len {
        &body[..body.len() - close_len]
    } else {
        body
    };
    let tag_len = body.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(body.len());
    let tag = &body[..tag_len];
    if tag.eq_ignore_ascii_case("json") || tag.eq_ignore_ascii_case("jsonc") { body[tag_len..].trim() } else { body.trim() }
}

/// Parses a board block's JSON. Strict JSON (RFC 8259) is tried first; only when that fails is it
/// tried once more after [`sanitize_board_json`]. When both fail, the strict error is returned: its
/// line and column point into what the robot sent.
fn parse_board_json(json: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(json).or_else(|strict| serde_json::from_str(&sanitize_board_json(json)).map_err(|_| strict))
}

/// Mends the two slips CLI models make most often in a board block's JSON, and nothing else: a raw
/// line break or tab inside a string becomes `\n` or `\t` (RFC 8259 §7 allows no raw control
/// character in a string; CRLF and a lone CR become one `\n`), and a single trailing comma before `}`
/// or `]` is dropped (RFC 8259 §4, §5). Escapes such as `\\` and `\"` are kept exactly, and any other
/// control character is left for the parser to refuse.
fn sanitize_board_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let (mut in_string, mut escaped) = (false, false);
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !in_string {
            match c {
                '"' => in_string = true,
                ',' if s[i + 1..].trim_start().starts_with(['}', ']']) => continue,
                _ => {}
            }
            out.push(c);
        } else if escaped {
            escaped = false;
            out.push(c);
        } else {
            match c {
                '\\' => escaped = true,
                '"' => in_string = false,
                '\r' | '\n' => {
                    if c == '\r' && chars.peek().is_some_and(|&(_, n)| n == '\n') {
                        chars.next();
                    }
                    out.push_str("\\n");
                    continue;
                }
                '\t' => {
                    out.push_str("\\t");
                    continue;
                }
                _ => {}
            }
            out.push(c);
        }
    }
    out
}

// ---------- The tool a conversation sets crews up with ----------

pub fn crew_tool() -> ToolDef {
    ToolDef {
        name: "crew".into(),
        description: "Manage autonomous robot crews that pass items across board stages (for ongoing split workflows, not one-off tasks). Each robot turn starts fresh with only mission, job, board, and notebook. New/user-stopped crews stay off until the user starts them. Actions pace, tell, and model apply live; mutating actions require approval unless full access is on.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "show", "create", "change", "pace", "tell", "model", "start", "stop", "remove"], "description": "Default list." },
                "crew": { "type": "string", "description": "Target crew name." },
                "name": { "type": "string", "description": "Crew name (create/change)." },
                "mission": { "type": "string", "description": "Mission read by every robot." },
                "robot": { "type": "string", "description": "Robot name for tell/model (omit = all)." },
                "model": { "type": "string", "description": "Model id/name, or \"default\"." },
                "text": { "type": "string", "description": "Standing instruction (tell)." },
                "nonstop": { "type": "boolean", "description": "true = no rest/hourly cap; false = usual pace." },
                "daily_limit": { "type": "number", "description": "Daily USD cap (0 = unlimited; default 10)." },
                "rules": { "type": "string", "description": "Ground rules, one per line." },
                "stages": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "about": { "type": "string" }, "needs_ok": { "type": "boolean" } }, "required": ["name"] } },
                "robots": { "type": "array", "items": { "type": "object", "properties": {
                    "name": { "type": "string" },
                    "look": { "type": "string", "enum": ["bot", "alien", "rover", "drone", "blob", "mecha", "orb", "cybercat", "arachnid", "sentinel"] },
                    "job": { "type": "string" },
                    "never": { "type": "string" },
                    "takes": { "type": "string" },
                    "gives": { "type": "array", "items": { "type": "string" } },
                    "every": { "type": "string", "description": "e.g. 30m, 2h (min 5m)." },
                    "mode": { "type": "string", "enum": ["look", "edit", "full"] },
                    "writes": { "type": "boolean" },
                    "batch": { "type": "integer" },
                    "model": { "type": "string" }
                }, "required": ["name", "job", "gives"] } }
            }
        }),
    }
}

/// A crew as the model is shown it.
pub fn show_for_model(s: &Store) -> String {
    let at = now();
    let state = if s.crew.on {
        "working".to_string()
    } else if s.crew.off_by_ai {
        "off".to_string()
    } else {
        "off by the user's choice: only they start it again".to_string()
    };
    let pace = if s.crew.nonstop { "non-stop: no rest between turns, no limit on turns" } else { "usual: a rest between turns, 20 turns an hour at the most" };
    let mut out = format!("Crew \"{}\" ({state}), folder {}\nPace: {pace}. Spending limit: {}.\nMission: {}\nBoard:\n{}\nRobots:\n", s.crew.name, s.crew.folder, s.crew.daily_usd.map(|d| format!("${d:.2} a day")).unwrap_or_else(|| "none".to_string()), s.crew.mission, s.counts(at));
    for r in &s.crew.robots {
        let st = s.status.get(&r.id).cloned().unwrap_or_default();
        out.push_str(&format!(
            "- {} ({}, {}, {}): {} -> {}. {} turns, {} items handled.{}{}\n  Job: {}\n",
            r.name,
            mode_word(r.mode),
            if r.paused { "paused" } else if st.state.is_empty() { "not started" } else { st.state.as_str() },
            r.model.as_deref().map(|m| format!("model {m}")).unwrap_or_else(|| "the user's usual model".to_string()),
            r.takes.clone().unwrap_or_else(|| if s.crew.nonstop { "new items, turn after turn".to_string() } else { format!("new items every {}m", r.every_minutes) }),
            r.gives.join(" / "),
            st.turns,
            st.handled,
            if st.trouble.is_empty() { String::new() } else { format!(" Trouble: {}", st.trouble) },
            if st.last_result.is_empty() { String::new() } else { format!(" Last turn: {}", clip(st.last_result.lines().next().unwrap_or(""), 160)) },
            clip(&r.job, 400)
        ));
    }
    let (ok, asks, stuck) = s.needs_user();
    if ok + asks + stuck > 0 {
        out.push_str(&format!("Waiting for the user: {ok} to approve, {asks} questions, {stuck} stuck.\n"));
    }
    out
}

/// What a crew tool call would do, before it is done: the line for the user, the detail they
/// approve, and whether it needs their yes at all.
#[derive(Debug)]
pub struct Asked {
    pub summary: String,
    pub detail: Option<String>,
    pub needs_ok: bool,
}

fn describe_spec(crew: &Crew, models: &[ModelInfo]) -> String {
    let rules = if crew.rules.is_some() { format!("Ground rules (yours):\n{}\n", if crew.rules_text().is_empty() { "none" } else { crew.rules_text() }) } else { String::new() };
    let mut s = format!("Mission: {}\nFolder: {}\nBoard: {}\nSpending limit: {}\nPace: {}\n", crew.mission, crew.folder, crew.stages.iter().map(|x| if x.needs_ok { format!("{} (needs your OK)", x.name) } else { x.name.clone() }).collect::<Vec<_>>().join(" -> "), crew.daily_usd.map(|d| format!("${d:.2} a day")).unwrap_or_else(|| "none".to_string()), if crew.nonstop { "non-stop (no rest between turns, no limit on turns)" } else { "usual (a rest between turns, 20 turns an hour at the most)" });
    for r in &crew.robots {
        s.push_str(&format!(
            "\n{} ({})\n  {}\n  Works: {}\n  Model: {}\n  Job: {}\n{}",
            r.name,
            r.look,
            match &r.takes {
                Some(t) => format!("takes from {t}, gives to {}", r.gives.join(" or ")),
                None if crew.nonstop => format!("makes new items for {}, turn after turn", r.gives.join(" or ")),
                None => format!("makes new items for {}, then rests {} minutes", r.gives.join(" or "), r.every_minutes),
            },
            mode_means(r.mode),
            model_words(models, r.model.as_deref()),
            r.job,
            if r.never.is_empty() { String::new() } else { format!("  Never: {}\n", r.never) }
        ));
    }
    if !rules.is_empty() {
        s.push_str(&format!("\n{rules}"));
    }
    s
}

/// Reads a crew tool call and says what it would do. Nothing is changed here. `models` are the
/// account's models, which a robot's model is checked against.
pub fn crew_ask(args: &Value, cwd: &Path, models: &[ModelInfo]) -> Result<Asked, String> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    let named = || {
        let which = args.get("crew").and_then(Value::as_str).or_else(|| args.get("name").and_then(Value::as_str)).unwrap_or("");
        find(which).ok_or_else(|| if which.trim().is_empty() { "Say which crew, by its name.".to_string() } else { format!("There is no crew called \"{}\". List them with action list.", which.trim()) })
    };
    match action {
        "list" => Ok(Asked { summary: "Crews".to_string(), detail: None, needs_ok: false }),
        "show" => named().map(|s| Asked { summary: format!("Look at the crew {}", s.crew.name), detail: None, needs_ok: false }),
        "stop" => named().map(|s| Asked { summary: format!("Stop the crew {}", s.crew.name), detail: None, needs_ok: false }),
        "create" => {
            let mut spec: Spec = serde_json::from_value(args.clone()).map_err(|e| format!("The crew is not described the way this tool expects: {e}"))?;
            settle_models(&mut spec, models)?;
            let crew = build(&spec, cwd, None)?;
            Ok(Asked { summary: format!("Set up the crew {} ({} robots)", crew.name, crew.robots.len()), detail: Some(format!("{}\nIt is set up switched off. Nothing runs until it is started.", describe_spec(&crew, models))), needs_ok: true })
        }
        "change" => {
            let old = named()?;
            let mut spec: Spec = serde_json::from_value(args.clone()).map_err(|e| format!("The crew is not described the way this tool expects: {e}"))?;
            settle_models(&mut spec, models)?;
            let crew = build(&spec, cwd, Some(&old.crew))?;
            Ok(Asked { summary: format!("Change the crew {}", old.crew.name), detail: Some(format!("{}\nThe board and what is on it stay as they are.", describe_spec(&crew, models))), needs_ok: true })
        }
        "pace" => {
            let s = named()?;
            let nonstop = args.get("nonstop").and_then(Value::as_bool);
            let daily = args.get("daily_limit").and_then(Value::as_f64);
            if nonstop.is_none() && daily.is_none() {
                return Err("Say what to change: nonstop (true or false), or daily_limit in USD (0 for no limit).".to_string());
            }
            if daily.is_some_and(|d| !d.is_finite() || d < 0.0) {
                return Err("daily_limit is an amount in USD, or 0 for no limit.".to_string());
            }
            let limit_words = |d: Option<f64>| d.map(|d| format!("${d:.2} a day")).unwrap_or_else(|| "none".to_string());
            let new_limit = match daily {
                Some(d) if d <= 0.0 => None,
                Some(d) => Some(d.min(10_000.0)),
                None => s.crew.daily_usd,
            };
            let mut lines = Vec::new();
            if let Some(on) = nonstop {
                lines.push(if on {
                    "Pace: non-stop. Every robot goes again the moment its turn ends: no rest between turns, no limit on turns in an hour, and a robot whose turns fail keeps trying.".to_string()
                } else {
                    "Pace: the usual one. A robot rests between turns and takes 20 turns an hour at the most.".to_string()
                });
            }
            if daily.is_some() {
                lines.push(format!("Spending limit: {} -> {}", limit_words(s.crew.daily_usd), limit_words(new_limit)));
            }
            if nonstop == Some(true) {
                lines.push(match new_limit {
                    Some(l) => format!("It uses your plan faster. It still stops for the day when it has used ${l:.2}."),
                    None => "It uses your plan faster, and it has no spending limit: nothing stops it but you.".to_string(),
                });
            }
            let summary = match (nonstop, daily) {
                (Some(true), _) => format!("Set the crew {} to work non-stop", s.crew.name),
                (Some(false), _) => format!("Set the crew {} back to its usual pace", s.crew.name),
                (None, _) => format!("Change the spending limit of the crew {}", s.crew.name),
            };
            Ok(Asked { summary, detail: Some(format!("{}\n\nUsed from the robots' next turn on. The crew is not stopped for it.", lines.join("\n"))), needs_ok: true })
        }
        "model" => {
            let s = named()?;
            let robot = args.get("robot").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let everyone = robot.is_empty() || same(&robot, "all");
            if !everyone && !s.crew.robots.iter().any(|r| same(&r.name, &robot)) {
                return Err(format!("There is no robot called \"{robot}\" in {}. Its robots are: {}.", s.crew.name, s.crew.robots.iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ")));
            }
            let Some(wanted) = args.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty()) else {
                return Err(format!("Say in model which model to change over to (\"default\" for the user's usual one). The models a robot can use: {}.", models_for_robots(models)));
            };
            let picked = pick_model(models, wanted)?;
            let called = model_words(models, picked.as_deref());
            let lines: Vec<String> = s.crew.robots.iter().filter(|r| everyone || same(&r.name, &robot)).map(|r| format!("{}: {} -> {called}", r.name, model_words(models, r.model.as_deref()))).collect();
            let who = if everyone { "every robot".to_string() } else { s.crew.robots.iter().find(|r| same(&r.name, &robot)).map(|r| r.name.clone()).unwrap_or(robot) };
            Ok(Asked { summary: format!("Give {who} in {} the model {called}", s.crew.name), detail: Some(format!("{}\n\nUsed from the robot's next step on, also by a robot in the middle of a turn. Its turns are then counted at that model's price.", lines.join("\n"))), needs_ok: true })
        }
        "tell" => {
            let s = named()?;
            let robot = args.get("robot").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let text = args.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if text.chars().count() < 3 {
                return Err("Say in text what the instruction is.".to_string());
            }
            let everyone = robot.is_empty() || same(&robot, "all");
            if !everyone && !s.crew.robots.iter().any(|r| same(&r.name, &robot)) {
                return Err(format!("There is no robot called \"{robot}\" in {}. Its robots are: {}.", s.crew.name, s.crew.robots.iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ")));
            }
            let who = if everyone { "every robot".to_string() } else { robot };
            Ok(Asked { summary: format!("Tell {who} in {}: {}", s.crew.name, clip(&text, 60)), detail: Some(format!("A standing instruction for {who}:\n\n{text}\n\nIt is followed from the robot's next step on, on top of its job, until you remove it.")), needs_ok: true })
        }
        "start" => named().map(|s| Asked {
            summary: format!("Start the crew {}", s.crew.name),
            detail: Some(format!("{}\nThe robots then work by themselves, turn after turn, until you stop the crew. Each turn uses your plan like any task{}.", describe_spec(&s.crew, models), s.crew.daily_usd.map(|d| format!(", up to ${d:.2} a day")).unwrap_or_default())),
            needs_ok: true,
        }),
        "remove" => named().map(|s| Asked { summary: format!("Remove the crew {}", s.crew.name), detail: Some(format!("The crew, its {} robots and the {} items on its board are deleted. This cannot be undone.", s.crew.robots.len(), s.items.len())), needs_ok: true }),
        other => Err(format!("There is no action \"{other}\". Use list, show, create, change, pace, tell, model, start, stop or remove.")),
    }
}

/// Carries out a crew tool call: see [`crew_do_since`].
#[cfg(test)]
pub fn crew_do(args: &Value, cwd: &Path, models: &[ModelInfo], who: Who) -> Result<String, String> {
    crew_do_since(args, cwd, models, who, None)
}

/// Carries out a crew tool call (after the user's yes, where one was needed). `who` is whether
/// the user is in the conversation, and `since` when the turn began in which the model asks: a
/// crew they switched off is not started behind their back, nor after they stopped it.
pub fn crew_do_since(args: &Value, cwd: &Path, models: &[ModelInfo], who: Who, since: Option<u64>) -> Result<String, String> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    let which = args.get("crew").and_then(Value::as_str).or_else(|| args.get("name").and_then(Value::as_str)).unwrap_or("");
    let named = || find(which).ok_or("That crew is no longer there.".to_string());
    match action {
        "list" => {
            let crews = all();
            if crews.is_empty() {
                return Ok("There are no crews yet.".to_string());
            }
            Ok(crews.iter().map(show_for_model).collect::<Vec<_>>().join("\n"))
        }
        "show" => named().map(|s| show_for_model(&s)),
        "create" => {
            let mut spec: Spec = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
            settle_models(&mut spec, models)?;
            let s = create(&spec, cwd)?;
            Ok(format!("The crew \"{}\" is set up and switched off. It starts with action start, or from the Crew page.", s.crew.name))
        }
        "change" => {
            let old = named()?;
            let mut spec: Spec = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
            settle_models(&mut spec, models)?;
            redefine(&old.crew.id, &spec).map(|c| format!("The crew \"{}\" was changed. Robots take their new jobs from their next turn.", c.name))
        }
        "pace" => {
            let s = named()?;
            set_pace(&s.crew.id, args.get("nonstop").and_then(Value::as_bool), args.get("daily_limit").and_then(Value::as_f64)).map(|said| format!("{said} It applies from the robots' next turn; the crew was not stopped for it."))
        }
        "model" => {
            let s = named()?;
            let picked = pick_model(models, args.get("model").and_then(Value::as_str).unwrap_or(""))?;
            let called = model_words(models, picked.as_deref());
            set_model(&s.crew.id, args.get("robot").and_then(Value::as_str).unwrap_or(""), picked, &called)
        }
        "tell" => {
            let s = named()?;
            tell(&s.crew.id, args.get("robot").and_then(Value::as_str).unwrap_or(""), args.get("text").and_then(Value::as_str).unwrap_or(""))
        }
        "start" => {
            let s = named()?;
            let c = set_on_since(&s.crew.id, true, who, since)?;
            Ok(format!("The crew \"{}\" is working{}. Its robots take turns by themselves from now on; the user watches them on the Crew page (/crew in the terminal).", c.name, if c.nonstop { " non-stop" } else { "" }))
        }
        "stop" => {
            let s = named()?;
            set_on(&s.crew.id, false, who).map(|c| format!("The crew \"{}\" is stopped. A robot in the middle of a turn stops within a few seconds, and what it held goes back on the board.", c.name))
        }
        "remove" => {
            let s = named()?;
            remove(&s.crew.id).map(|n| format!("The crew \"{n}\" was removed."))
        }
        other => Err(format!("There is no action \"{other}\".")),
    }
}

// ---------- For the screens ----------

/// Everything the Crew page draws.
pub fn data() -> Value {
    let at = now();
    json!(all()
        .iter()
        .map(|s| {
            // Single pass over `s.items` for stage counts, ready/waiting counts, and user-attention counters.
            let mut stage_stats = vec![(0usize, 0usize, 0usize); s.crew.stages.len()];
            let (mut ok, mut asks, mut stuck) = (0usize, 0usize, 0usize);
            let mut stuck_titles: Vec<String> = Vec::new();
            for i in &s.items {
                if i.question.is_some() {
                    asks += 1;
                }
                if i.stuck {
                    stuck += 1;
                    if stuck_titles.len() < 3 {
                        stuck_titles.push(clip(&i.title, 50));
                    }
                }
                if let Some(idx) = s.crew.stages.iter().position(|st| st.name == i.stage) {
                    let needs_ok = s.crew.stages[idx].needs_ok;
                    let stat = &mut stage_stats[idx];
                    stat.0 += 1;
                    if needs_ok && i.ok.is_none() {
                        stat.2 += 1;
                        ok += 1;
                    }
                    if Store::free(i, at) && !i.stuck && i.question.is_none() && (!needs_ok || i.ok == Some(true)) {
                        stat.1 += 1;
                    }
                } else if i.ok.is_none() && s.crew.stages.iter().any(|st| st.needs_ok && same(&st.name, &i.stage)) {
                    ok += 1;
                }
            }
            let robots: Vec<Value> = s
                .crew
                .robots
                .iter()
                .map(|r| {
                    let st = s.status.get(&r.id).cloned().unwrap_or_default();
                    let state = if r.paused { "paused" } else if !s.crew.on && st.state != "working" { "off" } else if st.state.is_empty() { "waiting" } else { st.state.as_str() };
                    let live = if state == "working" { read_live_step_info(&s.crew.id, &r.id) } else { None };
                    let step = live.as_ref().map(|l| l.step.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| st.step.clone());
                    let live_tool = live.as_ref().map(|l| l.tool.as_str()).unwrap_or("");
                    let live_steps = live.as_ref().map(|l| l.steps).unwrap_or(0);
                    json!({
                        "id": r.id, "name": r.name, "look": r.look, "color": r.color, "job": r.job, "never": r.never, "takes": r.takes, "gives": r.gives,
                        "every": r.every_minutes, "mode": mode_word(r.mode), "model": r.model, "on_model": st.model, "writes": r.writes, "batch": r.batch, "paused": r.paused, "orders": r.orders,
                        "state": state,
                        "doing": st.doing, "step": step, "live_tool": live_tool, "live_steps": live_steps,
                        "since": st.since, "turns": st.turns, "handled": st.handled, "last_end": st.last_end,
                        "last_duration": st.last_duration_secs, "total_work_secs": st.total_work_secs,
                        "streak": st.streak, "fails": st.fails, "last_cost": st.last_cost_usd, "last_steps": st.last_steps,
                        "last_result": st.last_result, "trouble": st.trouble, "spent": st.spent_usd, "notebook": st.notebook,
                        "next_in": next_in(s, r, &st, at),
                    })
                })
                .collect();
            json!({
                "id": s.crew.id,
                "name": s.crew.name,
                "mission": s.crew.mission,
                "folder": s.crew.folder,
                "on": s.crew.on,
                "nonstop": s.crew.nonstop,
                "daily_usd": s.crew.daily_usd,
                "orders": s.crew.orders,
                "rules": s.crew.rules_text(),
                "usual_rules": USUAL_RULES,
                "spent_today": s.spent_today(),
                "needs": { "ok": ok, "questions": asks, "stuck": stuck, "stuck_titles": stuck_titles },
                "stages": s.crew.stages.iter().zip(stage_stats).map(|(st, (count, ready, waiting))| json!({
                    "name": st.name, "about": st.about, "needs_ok": st.needs_ok,
                    "count": count,
                    "ready": ready,
                    "waiting": waiting,
                })).collect::<Vec<_>>(),
                "robots": robots,
                // The newest first. Not the whole of a long board: see `Store::shown`.
                "items": s.shown().into_iter().map(|i| json!({
                    "n": i.n, "title": i.title, "key": i.key, "stage": i.stage, "fields": i.fields, "by": i.by, "updated": i.updated,
                    "notes": i.notes.iter().rev().take(4).rev().collect::<Vec<_>>(),
                    "held": i.hold.as_ref().filter(|h| h.until > at).and_then(|h| s.robot(&h.robot)).map(|r| r.name.clone()),
                    "ok": i.ok, "stuck": i.stuck, "question": i.question,
                })).collect::<Vec<_>>(),
                "feed": s.feed.iter().rev().take(60).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>())
}

/// Seconds until a resting robot's next turn, when a clock decides it.
fn next_in(s: &Store, r: &Robot, st: &Status, at: u64) -> Option<u64> {
    // A non-stop crew goes by no clock.
    if !s.crew.on || s.crew.nonstop || r.paused || st.state == "working" || r.takes.is_some() {
        return None;
    }
    Some((st.last_end + r.every_minutes as u64 * 60).saturating_sub(at))
}

fn num(msg: &Value, key: &str) -> u64 {
    msg.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// One change asked for from a screen. Answers with a sentence for the user. `models` are the
/// account's models, which a robot's model is checked against (empty when they are not known).
pub fn act(msg: &Value, cwd: &Path, models: &[ModelInfo]) -> Result<String, String> {
    let text = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let what = text("what");
    let id = text("crew");
    let at = now();
    // A screen is the user's own hand. The command line says that it is the command line.
    let who = match text("by").as_str() {
        "" => Who::User,
        by => Who::from_word(by),
    };
    match what.as_str() {
        "crew_create" => {
            let mut spec: Spec = serde_json::from_value(msg["spec"].clone()).map_err(|e| format!("That crew could not be read: {e}"))?;
            settle_models(&mut spec, models)?;
            create(&spec, cwd).map(|s| format!("{} is set up. Start it when you are ready.", s.crew.name))
        }
        "crew_change" => {
            let mut spec: Spec = serde_json::from_value(msg["spec"].clone()).map_err(|e| format!("That crew could not be read: {e}"))?;
            settle_models(&mut spec, models)?;
            redefine(&id, &spec).map(|c| format!("{} was changed. Robots take their new jobs from their next turn.", c.name))
        }
        "crew_start" => {
            let c = set_on(&id, true, who)?;
            Ok(format!("{} is working{}. The robots take turns by themselves from now on.", c.name, if c.nonstop { " non-stop" } else { "" }))
        }
        "crew_stop" => set_on(&id, false, who).map(|c| format!("{} is stopped. A robot in the middle of a turn stops within a few seconds; what it held goes back on the board.", c.name)),
        // How fast it works and what it may spend, also on a crew that is working.
        "crew_pace" => set_pace(&id, msg.get("nonstop").and_then(Value::as_bool), msg.get("daily_limit").and_then(Value::as_f64)),
        "crew_remove" => remove(&id).map(|n| format!("{n} was removed.")),
        "crew_tell" => tell(&id, &text("robot"), &text("text")),
        "crew_untell" => untell(&id, &text("robot"), num(msg, "index") as usize),
        // One robot (by id or name), or every robot when none is named, is given another model.
        "crew_robot_model" => {
            let picked = pick_model(models, &text("model"))?;
            let called = model_words(models, picked.as_deref());
            set_model(&id, &text("robot"), picked, &called)
        }
        "crew_robot_look" => {
            let robot = text("robot");
            let want_look = text("look").to_lowercase();
            let want_color = msg.get("color").and_then(Value::as_u64).map(|c| (c as u8) % COLOR_COUNT);
            if !want_look.is_empty() && !LOOKS.contains(&want_look.as_str()) {
                return Err(format!("Unknown robot character \"{want_look}\". Choose one of: {}.", LOOKS.join(", ")));
            }
            if want_look.is_empty() && want_color.is_none() {
                return Err("Choose a character or color for the robot.".to_string());
            }
            change(&id, |s| {
                let r = s.crew.robots.iter_mut().find(|r| r.id == robot || same(&r.name, &robot)).ok_or("That robot is no longer in the crew.")?;
                if !want_look.is_empty() {
                    r.look = want_look.clone();
                }
                if let Some(c) = want_color {
                    r.color = Some(c);
                }
                let name = r.name.clone();
                let look = r.look.clone();
                Ok(format!("{name} is now styled as {look}."))
            })
        }
        "crew_robot_pause" => {
            let robot = text("robot");
            let want_paused = msg.get("paused").and_then(Value::as_bool);
            let mut resumed = false;
            let res = change(&id, |s| {
                let r = s.crew.robots.iter_mut().find(|r| r.id == robot || same(&r.name, &robot)).ok_or("That robot is no longer in the crew.")?;
                let paused = want_paused.unwrap_or(!r.paused);
                let rid = r.id.clone();
                let name = r.name.clone();
                r.paused = paused;
                resumed = !paused;
                if !paused {
                    if let Some(st) = s.status.get_mut(&rid) {
                        st.fails = 0;
                        st.idle = 0;
                        st.trouble.clear();
                    }
                }
                s.say(&name, if paused { "was paused by you" } else { "was put back to work" });
                Ok(format!("{name} is {}.", if paused { "paused" } else { "back at work" }))
            });
            if resumed && res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_robot_now" => {
            let robot = text("robot");
            let res = change(&id, |s| {
                let idx = s.crew.robots.iter().position(|r| r.id == robot || same(&r.name, &robot)).ok_or("That robot is no longer in the crew.")?;
                let rid = s.crew.robots[idx].id.clone();
                let name = s.crew.robots[idx].name.clone();
                if s.status.get(&rid).is_some_and(|st| st.state == "working") {
                    return Ok(format!("{name} is already working on a turn."));
                }
                s.crew.robots[idx].paused = false;
                let st = s.status.entry(rid).or_default();
                st.last_end = 0;
                st.fails = 0;
                st.idle = 0;
                st.recent.clear();
                st.trouble.clear();
                s.say(&name, "was asked to take a turn right away");
                Ok(format!("{name} takes its next turn right away{}.", if s.crew.on { "" } else { " once the crew is started" }))
            });
            if res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_decide" => {
            let only: Vec<u64> = msg.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
            let yes = msg.get("yes").and_then(Value::as_bool).unwrap_or(false);
            let res = change(&id, |s| Ok(s.decide(&only, yes, at))).map(|n| match (n, yes) {
                (0, _) => "Nothing was waiting for your OK.".to_string(),
                (n, true) => format!("Approved {n}. The next robot picks {} up.", if n == 1 { "it" } else { "them" }),
                (n, false) => format!("Declined {n}. {} on the board, untouched.", if n == 1 { "It stays" } else { "They stay" }),
            });
            if yes && res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_approve_all" => {
            let stage = text("stage");
            let yes = msg.get("yes").and_then(Value::as_bool).unwrap_or(true);
            let res = change(&id, |s| Ok(s.decide_in(&[], Some(stage.as_str()).filter(|x| !x.is_empty()), yes, at))).map(|n| match (n, yes) {
                (0, _) => "Nothing was waiting for your OK.".to_string(),
                (n, true) => format!("Approved {n}. The next robot picks {} up.", if n == 1 { "it" } else { "them" }),
                (n, false) => format!("Declined {n}. {} on the board, untouched.", if n == 1 { "It stays" } else { "They stay" }),
            });
            if yes && res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_answer" => {
            let res = change(&id, |s| s.answer(num(msg, "item"), &text("text"), at)).map(|_| "Back with the robots.".to_string());
            if res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_item_add" => {
            let title = text("title");
            let stage = text("stage");
            let fields = fields_of(msg);
            let res = change(&id, |s| {
                let added = s.add("", &title, &text("key"), fields, &text("note"), Some(stage.as_str()).filter(|x| !x.is_empty()), at)?;
                if let Added::New(_) = added {
                    s.say("", &format!("You added \"{}\"", clip(&title, 70)));
                }
                Ok(added)
            })
            .map(|a| match a {
                Added::New(n) => format!("Added as item {n}."),
                Added::Known(n, st) => format!("That is already on the board: item {n}, in {st}."),
            });
            if res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_item_move" => {
            let n = num(msg, "item");
            let to = text("to");
            let note = text("note");
            let force = msg.get("force").and_then(Value::as_bool).unwrap_or(false);
            let res = change(&id, |s| s.move_item(n, &to, &note, force, at)).map(|stage| format!("Moved item {n} to {stage}."));
            if res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_item_retry" => {
            let n = num(msg, "item");
            let note = text("note");
            let res = change(&id, |s| s.retry_item(n, &note, at));
            if res.is_ok() {
                wake_scheduler();
            }
            res
        }
        "crew_item_edit" => {
            let n = num(msg, "item");
            let title = msg.get("title").and_then(Value::as_str);
            let note = text("note");
            let fields = msg.get("fields").is_some().then(|| fields_of(msg));
            change(&id, |s| s.edit_item(n, title, &note, fields, at))
        }
        "crew_item_remove" => change(&id, |s| {
            let n = num(msg, "item");
            let title = s.items.iter().find(|i| i.n == n).map(|i| i.title.clone());
            let before = s.items.len();
            s.items.retain(|i| i.n != n);
            if s.items.len() == before {
                Err("That item is no longer on the board.".to_string())
            } else {
                if let Some(t) = title {
                    s.say("", &format!("You removed \"{}\"", clip(&t, 60)));
                }
                Ok("Removed from the board.".to_string())
            }
        }),
        "crew_stage_clear" => {
            let stage = text("stage");
            change(&id, |s| {
                let before = s.items.len();
                s.items.retain(|i| !(same(&i.stage, &stage) && Store::free(i, at)));
                let cleared = before - s.items.len();
                if cleared > 0 {
                    s.say("", &format!("You cleared {cleared} item{} from {stage}", if cleared == 1 { "" } else { "s" }));
                }
                Ok(format!("Cleared {cleared} from {stage}."))
            })
        }
        other => Err(format!("LS Code does not know how to do \"{other}\".")),
    }
}

/// What `/crew` shows in the terminal.
pub fn describe() -> String {
    let crews = all();
    let at = now();
    let mut s = String::new();
    if crews.is_empty() {
        s.push_str("No crews yet. A crew is a few robots that keep working by themselves, each with its own job, handing work to each other: one finds, one checks, one acts.\n");
    }
    for c in &crews {
        let (ok, asks, stuck) = c.needs_user();
        s.push_str(&format!("{} · {} · {}\n", c.crew.name, if !c.crew.on { "off" } else if c.crew.nonstop { "working non-stop" } else { "working" }, c.crew.folder));
        s.push_str(&format!("  board: {}\n", c.crew.stages.iter().map(|st| format!("{} {}", st.name, c.items.iter().filter(|i| i.stage == st.name).count())).collect::<Vec<_>>().join(" -> ")));
        for r in &c.crew.robots {
            let st = c.status.get(&r.id).cloned().unwrap_or_default();
            let state = if r.paused { "paused".to_string() } else if !c.crew.on && st.state != "working" { "off".to_string() } else if st.state.is_empty() { "waiting".to_string() } else { st.state.clone() };
            let more = if state == "working" && !st.doing.is_empty() {
                st.doing.clone()
            } else if !st.trouble.is_empty() {
                st.trouble.clone()
            } else if let Some(secs) = next_in(c, r, &st, at) {
                format!("next turn in {}m", secs.div_ceil(60))
            } else {
                clip(st.last_result.lines().next().unwrap_or(""), 80)
            };
            s.push_str(&format!("  {:<14} {:<8} {} turns, {} items  {}{}\n", r.name, state, st.turns, st.handled, clip(&more, 90), r.model.as_deref().map(|m| format!("  [model {m}]")).unwrap_or_default()));
        }
        if ok + asks + stuck > 0 {
            s.push_str(&format!("  needs you: {ok} to approve, {asks} question{}, {stuck} stuck\n", if asks == 1 { "" } else { "s" }));
        }
        s.push_str(&format!("  spent today: ${:.2}{}\n\n", c.spent_today(), c.crew.daily_usd.map(|d| format!(" of ${d:.2}")).unwrap_or_default()));
    }
    s.push_str(
        "  /crew start <name>   ·   /crew stop <name>   ·   /crew ok <name> (approve what is waiting)   ·   /crew remove <name>\n  A crew you stop stays off until you start it: here, or on the Crew page. No scheduled task, robot or command starts it for you.\n  /crew nonstop <name> on|off   no rest between turns and no limit on turns, also while it works\n  /crew model <name> | <robot or all> | <model or default>   give a robot another model, also while it works\nTo change what a robot does while the crew works, say it in plain words (\"tell the Checker to skip sites that are not in English\"): the robot takes it in at its next step.\nTo set one up, describe it in plain words (\"set up a crew: one robot finds ..., one checks ..., one ...\") and the AI builds it and asks for your OK. The LS Code window has a Crew page where you watch the robots, read the board, approve items and change each robot's job. Robots work while LS Code's background service is up; after a restart of the computer, open lscode once.",
    );
    s
}

// ---------- Running the robots ----------

#[derive(Debug, PartialEq)]
pub enum Next {
    Run,
    /// Not now: the state to show, and why.
    Wait(&'static str, String),
}

/// What one turn may spend: what is left of the day's limit (never nothing, so that the turn ends
/// at its first step and says so). None when the crew has no limit.
fn turn_allowance(daily_usd: Option<f64>, spent_today: f64) -> Option<f64> {
    daily_usd.map(|limit| (limit - spent_today).max(0.01))
}

/// Whether a robot should take a turn now. `working` are the robots (by id) in a turn at this
/// moment, over all crews; `writers` the folders in which a file-changing robot is working.
pub fn next(store: &Store, robot: &Robot, at: u64, working: &HashSet<String>, writers: &HashSet<String>) -> Next {
    let st = store.status.get(&robot.id).cloned().unwrap_or_default();
    if robot.paused {
        return Next::Wait("paused", String::new());
    }
    if !store.crew.on {
        return Next::Wait("off", String::new());
    }
    // Non-stop: no rest between turns, no cap on turns, and no pause for a robot that keeps failing.
    let nonstop = store.crew.nonstop;
    if st.fails >= MAX_FAILS && !nonstop {
        return Next::Wait("trouble", st.trouble.clone());
    }
    if let Some(limit) = store.crew.daily_usd {
        if store.spent_today() >= limit {
            return Next::Wait("limit", format!("The crew has used its ${limit:.2} for today. It carries on tomorrow, or raise the limit."));
        }
    }
    // After a failed turn the robot waits longer each time: 1, 2, 4, 8 minutes. That holds for a
    // non-stop crew too (up to 8 minutes), so a robot whose turns cannot run does not spin.
    let backoff = if st.fails > 0 { 60 * (1u64 << (st.fails - 1).min(if nonstop { 3 } else { 6 })) } else { 0 };
    // The one brake of a non-stop crew: a robot whose last turns did nothing at all waits half a
    // minute, then one, two, four and at the most five, until a turn does something again.
    let idle = if nonstop && st.idle > 0 { (IDLE_SECS << (st.idle - 1).min(4)).min(MAX_IDLE_SECS) } else { 0 };
    let why_resting = || {
        if st.fails > 0 {
            "Its last turn did not finish. It tries again in a moment.".to_string()
        } else if idle > 0 {
            "Its last turn did nothing, so it waits a moment before the next one.".to_string()
        } else {
            String::new()
        }
    };
    match &robot.takes {
        Some(stage) => {
            if store.ready_in(stage, at) == 0 {
                let needs_ok = store.stage(stage).is_some_and(|s| s.needs_ok);
                let stage_ok = if needs_ok { store.items.iter().filter(|i| i.stage == *stage && i.ok.is_none()).count() } else { 0 };
                return Next::Wait("waiting", if stage_ok > 0 { format!("{stage_ok} item{} in \"{stage}\" wait{} for your OK.", if stage_ok == 1 { "" } else { "s" }, if stage_ok == 1 { "s" } else { "" }) } else { format!("Nothing in \"{stage}\" yet.") });
            }
            if at < st.last_end + if nonstop { backoff.max(idle) } else { REST_SECS.max(backoff) } {
                return Next::Wait("resting", why_resting());
            }
        }
        None => {
            if at < st.last_end + if nonstop { backoff.max(idle) } else { (robot.every_minutes as u64 * 60).max(backoff) } {
                return Next::Wait("resting", if nonstop { why_resting() } else { String::new() });
            }
        }
    }
    // At the usual pace, no more than 20 turns an hour, whatever the board says.
    if !nonstop && st.recent.iter().filter(|t| **t + 3600 > at).count() >= MAX_TURNS_AN_HOUR {
        return Next::Wait("resting", format!("It has taken {MAX_TURNS_AN_HOUR} turns in the last hour and rests a while. (A crew set to non-stop has no such limit.)"));
    }
    if robot.writes && (writers.contains(&store.crew.folder) || writers.contains(&folder_key(&store.crew.folder))) {
        return Next::Wait("queued", "Another robot is changing files in this folder. It goes next.".to_string());
    }
    if working.len() >= MAX_AT_ONCE {
        return Next::Wait("queued", "Other robots are working. It goes next.".to_string());
    }
    Next::Run
}

fn state_unchanged(st: &Status, state: &str, why: &str) -> bool {
    st.state == state && (st.trouble == why || state == "trouble" || (why.is_empty() && state != "resting"))
}

fn set_state(crew: &str, robot: &str, state: &str, why: &str) {
    let _ = change(crew, |s| {
        let st = s.status.entry(robot.to_string()).or_default();
        // Written only when something changed, so a waiting crew does not rewrite its file every few seconds.
        // (A resting robot's reason is kept, so one that no longer holds is taken away again.)
        if state_unchanged(st, state, why) {
            return Err(String::new());
        }
        st.state = state.to_string();
        if state != "working" {
            st.step.clear();
            st.doing.clear();
        }
        if state == "waiting" || state == "limit" || state == "queued" || (state == "resting" && !why.is_empty()) {
            st.trouble = why.to_string();
        } else if state != "trouble" {
            st.trouble.clear();
        }
        Ok(())
    });
}

/// Ensures `working`, `writers`, `at_work`, and scheduler notification are always released on exit,
/// even if a robot turn task panics or is cancelled unexpectedly.
struct TurnGuard<W> {
    working: Arc<Mutex<HashSet<String>>>,
    writers: Arc<Mutex<HashSet<String>>>,
    crew_id: String,
    robot_id: String,
    working_key: String,
    writer_key: Option<String>,
    ended: Arc<Notify>,
    _at_work: W,
}

impl<W> Drop for TurnGuard<W> {
    fn drop(&mut self) {
        clear_live_step(&self.crew_id, &self.robot_id);
        if let Ok(mut w) = self.working.lock() {
            w.remove(&self.working_key);
        }
        if let Some(key) = &self.writer_key {
            if let Ok(mut wr) = self.writers.lock() {
                wr.remove(key);
            }
        }
        self.ended.notify_one();
    }
}

/// Runs for the life of the background service.
pub async fn run(sessions: Sessions) {
    // From here on this process decides which crews are on (see `Switch`).
    keep_switches();
    let working: Arc<Mutex<HashSet<String>>> = Arc::default();
    let writers: Arc<Mutex<HashSet<String>>> = Arc::default();
    // A service that was stopped in the middle of a turn left robots marked as working and items held.
    for s in all() {
        if !s.status.values().any(|st| st.state == "working") {
            continue;
        }
        let _ = change(&s.crew.id, |s| {
            let at = now();
            let ids: Vec<String> = s.crew.robots.iter().map(|r| r.id.clone()).collect();
            for id in ids {
                if s.status.get(&id).is_some_and(|st| st.state == "working") {
                    clear_live_step(&s.crew.id, &id);
                    s.let_go(&id, at, false);
                    let st = s.status.entry(id).or_default();
                    st.state = "resting".to_string();
                    st.doing.clear();
                    st.step.clear();
                    st.last_end = at;
                    st.last_result = "The turn was cut short: LS Code's background service was restarted.".to_string();
                }
            }
            Ok(())
        });
    }
    let mut told: HashMap<String, usize> = HashMap::new();
    // A turn that ends calls for the next look at once: a non-stop crew does not wait for the clock.
    let ended = Arc::new(Notify::new());
    let mut sleep_for = Duration::from_secs(4);
    loop {
        tokio::select! {
            _ = tokio::time::sleep(sleep_for) => {}
            _ = ended.notified() => {}
            _ = SCHED_WAKE.notified() => {}
        }
        let at = now();
        // As the service knows them: a crew that only its file calls "on" is off, and is put right.
        let crews = all_settled();
        for store in &crews {
            // The user is told once when something starts waiting for them, not on every look.
            let (ok, asks, stuck) = store.needs_user();
            let waiting = ok + asks + stuck;
            let before = told.insert(store.crew.id.clone(), waiting).unwrap_or(0);
            if store.crew.on && waiting > before {
                crate::channels::tell(&format!("The crew {} needs you: {ok} to approve, {asks} question{}, {stuck} stuck. Open the Crew page in LS Code.", store.crew.name, if asks == 1 { "" } else { "s" })).await;
            }
            for robot in &store.crew.robots {
                let work_key = format!("{}:{}", store.crew.id, robot.id);
                if working.lock().unwrap().contains(&work_key) {
                    continue;
                }
                let decision = next(store, robot, at, &working.lock().unwrap(), &writers.lock().unwrap());
                match decision {
                    Next::Wait(state, why) => {
                        // Fast path: skip acquiring the file lock when the robot's saved status already matches.
                        let already = store.status.get(&robot.id).is_some_and(|st| state_unchanged(st, state, &why));
                        if !already {
                            set_state(&store.crew.id, &robot.id, state, &why);
                        }
                    }
                    Next::Run => {
                        // Not while the service is about to hand over to a new copy of the program:
                        // that one starts the turn, a moment later.
                        let Some(at_work) = crate::daemon::begin_work() else { continue };
                        let writer_key = robot.writes.then(|| folder_key(&store.crew.folder));
                        working.lock().unwrap().insert(work_key.clone());
                        if let Some(key) = &writer_key {
                            writers.lock().unwrap().insert(key.clone());
                        }
                        let guard = TurnGuard {
                            working: working.clone(),
                            writers: writers.clone(),
                            crew_id: store.crew.id.clone(),
                            robot_id: robot.id.clone(),
                            working_key: work_key,
                            writer_key,
                            ended: ended.clone(),
                            _at_work: at_work,
                        };
                        let sessions = sessions.clone();
                        let (crew, robot) = (store.crew.clone(), robot.clone());
                        tokio::spawn(async move {
                            let _guard = guard;
                            run_turn(&sessions, &crew, &robot).await;
                        });
                    }
                }
            }
        }
        let any_working = !working.lock().unwrap().is_empty();
        let any_crew_on = crews.iter().any(|s| s.crew.on);
        // With nobody working and no crew on, close the shared browser and back off scheduler polls.
        if !any_working && !any_crew_on {
            crate::browser::close_shared().await;
            sleep_for = Duration::from_secs(15);
        } else {
            sleep_for = Duration::from_secs(4);
        }
    }
}

/// Whether any crew is switched on: the background service stays up for it.
pub fn any_on() -> bool {
    if let Some(yes) = switches(|known| known.map(|k| k.values().any(|sw| sw.on))) {
        return yes;
    }
    all().iter().any(|s| s.crew.on)
}

/// One turn of one robot: a fresh session with its job and the board, watched to the end.
async fn run_turn(sessions: &Sessions, crew: &Crew, robot: &Robot) {
    let began = now();
    let mut briefed = String::new();
    let mut briefed_base = String::new();
    let mut briefed_orders: Vec<String> = Vec::new();
    let base_brief = |s: &Store, r: &Robot| -> String {
        format!("{}\x1f{}\x1f{}\x1f{}", s.crew.mission, r.job, r.never, s.crew.rules_text())
    };
    let all_orders = |s: &Store, r: &Robot| -> Vec<String> {
        s.crew.orders.iter().chain(r.orders.iter()).cloned().collect()
    };
    // The model the robot is set to at this moment (None: the user's usual one). It can be changed
    // while the turn runs.
    let mut set_to: Option<String> = robot.model.clone();
    let mut active_robot = robot.clone();
    // What the crew may still spend today, when it has a limit.
    let mut left_today: Option<f64> = None;
    let prompt = match change(&crew.id, |s| {
        // The robot as it is now: its job may have been changed since this turn was decided on,
        // or the crew stopped, or the robot paused.
        let fresh_robot = s.robot(&robot.id).cloned().ok_or("gone")?;
        if !s.crew.on || fresh_robot.paused {
            return Err("not now".to_string());
        }
        // For taker robots, claim their batch right here so they start working on turn 1 without
        // burning a full LLM round-trip just to call `board(action="take")` (and abort with zero
        // cost if another robot took the last ready item in the meantime).
        let claimed = if fresh_robot.takes.is_some() {
            let items = s.take(&fresh_robot.id, fresh_robot.batch as usize, began)?;
            if items.is_empty() {
                return Err("nothing to take".to_string());
            }
            Some(items)
        } else {
            None
        };
        briefed = brief(s, &fresh_robot);
        briefed_base = base_brief(s, &fresh_robot);
        briefed_orders = all_orders(s, &fresh_robot);
        set_to = fresh_robot.model.clone();
        active_robot = fresh_robot.clone();
        left_today = turn_allowance(s.crew.daily_usd, s.spent_today());
        let st = s.status.entry(fresh_robot.id.clone()).or_default();
        st.state = "working".to_string();
        st.since = began;
        st.turns += 1;
        st.doing.clear();
        st.step = "Starting".to_string();
        st.trouble.clear();
        st.recent.retain(|t| *t + 3600 > began);
        st.recent.push(began);
        Ok(turn_prompt_with(s, &fresh_robot, began, claimed.as_deref()))
    }) {
        Ok(p) => p,
        Err(_) => return,
    };

    let mut settings = Settings::for_new_session();
    settings.permission_mode = active_robot.mode;
    settings.one_shot = true;
    // Robots keep their explicitly configured model and are governed by the crew's daily spend cap,
    // not interactive auto-routing or per-message user budgets.
    settings.auto_route = false;
    // The cap holds inside a turn as well. It was looked at only before one: a long turn went past
    // it by any amount, since nothing stopped a turn that had begun under the limit.
    settings.task_budget_usd = left_today;
    settings.seat = Some(Seat { crew: crew.id.clone(), robot: active_robot.id.clone() });
    if set_to.is_some() {
        settings.model_main = set_to.clone();
    }
    let folder = PathBuf::from(&crew.folder);
    // Set when the user switched the crew off, or paused or removed this robot, while it worked.
    let mut stopped = false;
    // True when the session never even started (do not count as a turn taken).
    let mut never_started = false;
    // How many steps the robot took: a turn with none did nothing at all.
    let mut steps = 0u32;
    let (end, answer, last_err, cost, refused) = if !folder.is_dir() {
        never_started = true;
        (None, format!("The folder {} is not there any more.", crew.folder), String::new(), 0.0, 0)
    } else {
        match crate::daemon::new_session(sessions, folder, settings).await {
            Err(e) => {
                never_started = true;
                (None, format!("The turn could not start: {e}"), String::new(), 0.0, 0)
            }
            Ok(session) => {
                // Re-verify the crew was not stopped or robot paused while new_session initialized.
                let still_allowed = match load_checked(&crew.id) {
                    Ok(Some(s)) => s.crew.on && s.robot(&active_robot.id).is_some_and(|r| !r.paused),
                    Ok(None) => false,
                    Err(()) => true,
                };
                if !still_allowed {
                    stopped = true;
                    sessions.lock().unwrap().remove(&session.id);
                    (Some(TurnEnd::Cancelled), "Stopped by you before the turn began. What it held is back on the board.".to_string(), String::new(), 0.0, 0)
                } else {
                let (tx, mut rx) = mpsc::unbounded_channel::<(u64, std::sync::Arc<Event>)>();
                session.shared.lock().unwrap().subs.push(tx);
                session.handle.send(Command::Submit(prompt));
                let mut answer = String::new();
                let mut last_err = String::new();
                let mut cost = 0.0f64;
                let mut refused = 0u32;
                // The model the turn is running on, as the session itself says it.
                let mut ran_on = String::new();
                let mut last_step = std::time::Instant::now() - Duration::from_secs(10);
                let mut last_step_text = String::new();
                let mut look = tokio::time::interval(Duration::from_secs(2));
                look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let outcome = tokio::time::timeout(MAX_TURN, async {
                    loop {
                        let ev = tokio::select! {
                            ev = rx.recv() => match ev { Some((_, ev)) => ev, None => break },
                            _ = look.tick() => {
                                // Single read per tick; ignore transient I/O/parse glitches so a momentary
                                // Windows file lock never spuriously kills a working robot turn.
                                let store = match load_checked(&crew.id) {
                                    Ok(Some(s)) => s,
                                    Ok(None) => {
                                        stopped = true;
                                        break;
                                    }
                                    Err(()) => continue,
                                };
                                // Off means off: a crew that was stopped, or a robot that was paused or
                                // removed, does not finish its turn first. It stops here, and what it
                                // held goes back on the board for the next time.
                                let Some(cur_robot) = store.robot(&robot.id) else {
                                    stopped = true;
                                    break;
                                };
                                if !store.crew.on || cur_robot.paused {
                                    stopped = true;
                                    break;
                                }
                                // The user gave this robot another model while it works: it changes over
                                // now, and its next step is made with the new one.
                                if cur_robot.model != set_to {
                                    set_to = cur_robot.model.clone();
                                    let target = match set_to.clone() {
                                        Some(m) => Some(m),
                                        None => {
                                            let fresh_set = Settings::for_new_session();
                                            match fresh_set.model_main.clone() {
                                                Some(m) => Some(m),
                                                None => crate::connect_fast().await.ok().and_then(|s| crate::agent::starting_model(&fresh_set, &s.remote, &s.models)),
                                            }
                                        }
                                    };
                                    if let Some(to) = target {
                                        session.handle.send(Command::SetModel(to));
                                    }
                                }
                                // The user changed what this robot goes by while it works: send only the
                                // new standing instructions if nothing else changed, otherwise the full brief.
                                let fresh = brief(&store, cur_robot);
                                if fresh != briefed {
                                    let fresh_base = base_brief(&store, cur_robot);
                                    let fresh_orders = all_orders(&store, cur_robot);
                                    let added_only = fresh_base == briefed_base && fresh_orders.len() > briefed_orders.len() && fresh_orders.starts_with(&briefed_orders);
                                    let msg = if added_only {
                                        let added = fresh_orders[briefed_orders.len()..].iter().map(|o| format!("- {o}")).collect::<Vec<_>>().join("\n");
                                        format!("New standing instruction(s) from the user (take effect from this step on; carry on with the items you hold):\n{added}")
                                    } else {
                                        format!("Your instructions were changed just now. From this step on, go by these instead of what you were given at the start of the turn. Carry on with the items you hold; do not start the turn over.\n\n{fresh}")
                                    };
                                    briefed = fresh;
                                    briefed_base = fresh_base;
                                    briefed_orders = fresh_orders;
                                    session.handle.send(Command::Submit(msg));
                                    let _ = change(&crew.id, |s| {
                                        s.say(&robot.name, "took in its changed instructions while working");
                                        Ok(())
                                    });
                                }
                                continue;
                            }
                        };
                        match ev.as_ref() {
                            Event::Text(t) => answer.push_str(t),
                            Event::Error(e) => {
                                if !e.trim().is_empty() {
                                    last_err = e.clone();
                                }
                            }
                            Event::ToolStarted { summary, .. } => {
                                steps += 1;
                                answer.clear();
                                // Write live step + tool tag + count to a tiny per-robot sidecar file instead of locking and rewriting the whole board JSON.
                                if last_step.elapsed() > Duration::from_millis(450) {
                                    let line = clip(summary.lines().next().unwrap_or(""), 120);
                                    if line != last_step_text || steps == 1 {
                                        last_step = std::time::Instant::now();
                                        last_step_text = line.clone();
                                        let payload = LiveStep {
                                            tool: step_tool_tag(&line),
                                            step: line,
                                            steps,
                                        };
                                        if let Ok(json_line) = serde_json::to_string(&payload) {
                                            let path = step_file(&crew.id, &active_robot.id);
                                            let _ = tokio::fs::write(path, json_line).await;
                                        }
                                    }
                                }
                            }
                            Event::Usage(u) => cost = u.value_usd,
                            // Which model the turn runs on, for the screen: at its start, and again
                            // when the robot is given another one on the way.
                            Event::State(st) if st.model != ran_on => {
                                let changed_over = !ran_on.is_empty();
                                ran_on = st.model.clone();
                                let _ = change(&crew.id, |s| {
                                    if s.robot(&active_robot.id).is_some() {
                                        s.status.entry(active_robot.id.clone()).or_default().model = ran_on.clone();
                                        if changed_over {
                                            s.say(&active_robot.name, &format!("changed over to {ran_on} while working"));
                                        }
                                    }
                                    Ok(())
                                });
                            }
                            // Nobody is here to say yes: what the robot's mode does not allow is refused.
                            Event::PermissionNeeded { id, .. } | Event::GoalReview { id, .. } => {
                                refused += 1;
                                session.shared.lock().unwrap().pending = None;
                                session.handle.send(Command::Permission { id: *id, decision: Decision::Deny });
                            }
                            Event::Question { id, .. } => {
                                session.shared.lock().unwrap().pending = None;
                                session.handle.send(Command::Answer { id: *id, text: "Nobody is here to answer: you are a robot working by yourself. Decide sensibly, or release the item with a question for the user.".to_string() });
                            }
                            Event::TurnFinished(end) => return Some(end.clone()),
                            _ => {}
                        }
                    }
                    None
                })
                .await;
                let ended_cleanly = matches!(outcome, Ok(Some(_)));
                session.handle.cancel();
                // Wait briefly for an interrupted engine turn to unwind any in-flight file edit
                // before releasing the folder writer lock and returning held items to the board.
                if !ended_cleanly {
                    let _ = tokio::time::timeout(Duration::from_secs(2), async {
                        while let Some((_, ev)) = rx.recv().await {
                            if matches!(*ev, Event::TurnFinished(_)) {
                                break;
                            }
                        }
                    })
                    .await;
                }
                sessions.lock().unwrap().remove(&session.id);
                match outcome {
                    Err(_) => (Some(TurnEnd::Cancelled), "Stopped after 40 minutes without finishing.".to_string(), last_err, cost, refused),
                    Ok(_) if stopped => (Some(TurnEnd::Cancelled), "Stopped by you in the middle of its turn. What it held is back on the board.".to_string(), last_err, cost, refused),
                    Ok(end) => (end, answer, last_err, cost, refused),
                }
                }
            }
        }
    };

    let ok = matches!(end, Some(TurnEnd::Done) | Some(TurnEnd::BudgetReached));
    // A turn the day's limit ended says nothing about the work it held: that is not a try at it.
    let at_limit = matches!(end, Some(TurnEnd::BudgetReached));
    let mut result = clip(answer.trim(), 700);
    if at_limit {
        result = format!("Stopped at the crew's spending limit for today; what it held is back on the board.{}{}", if result.is_empty() { "" } else { "\n" }, result);
    }
    if result.is_empty() {
        result = if ok {
            "Done.".to_string()
        } else if !last_err.trim().is_empty() {
            clip(last_err.trim(), 700)
        } else {
            "The turn did not finish.".to_string()
        };
    }
    if refused > 0 {
        let (was, it) = if refused == 1 { (" was", "it") } else { ("s were", "them") };
        // Full access asks nothing, so a robot in that mode is refused nothing; in the other modes
        // what would need a yes is refused, since nobody is there to give it.
        result.push_str(&format!("\n({refused} step{was} refused: this robot works in \"{}\" mode, which does not allow {it} without a yes. Give it full access if it should.)", mode_word(active_robot.mode)));
    }
    let at = now();
    let dur = at.saturating_sub(began);
    let mut paused_now = None;
    let mut still_trying = false;
    for attempt in 0..2 {
        let saved = change(&crew.id, |s| {
            let nonstop = s.crew.nonstop;
            still_trying = nonstop;
            let back = s.let_go(&active_robot.id, at, !stopped && !never_started && !at_limit);
            *s.spend.entry(today()).or_insert(0.0) += cost;
            // Only the last two weeks of spending are kept.
            while s.spend.len() > 14 {
                let first = s.spend.keys().next().cloned().unwrap_or_default();
                s.spend.remove(&first);
            }
            if let Some(cur) = s.robot(&active_robot.id).cloned() {
                let st = s.status.entry(active_robot.id.clone()).or_default();
                if never_started {
                    st.turns = st.turns.saturating_sub(1);
                    if st.recent.last() == Some(&began) {
                        st.recent.pop();
                    }
                } else {
                    st.last_duration_secs = dur;
                    st.total_work_secs = st.total_work_secs.saturating_add(dur);
                    st.last_cost_usd = cost;
                    st.last_steps = steps;
                }
                st.state = "resting".to_string();
                st.last_end = at;
                st.last_result = result.clone();
                st.spent_usd += cost;
                st.doing.clear();
                st.step.clear();
                if ok {
                    st.fails = 0;
                    st.streak = st.streak.saturating_add(1);
                    st.idle = if steps == 0 { st.idle + 1 } else { 0 };
                } else if !stopped {
                    st.streak = 0;
                    st.fails += 1;
                    if st.fails >= MAX_FAILS && !nonstop {
                        st.state = "trouble".to_string();
                        st.trouble = format!("{} turns in a row did not finish, so it is paused. The last one said: {}", st.fails, clip(result.lines().next().unwrap_or(""), 200));
                        paused_now = Some(st.trouble.clone());
                    } else if st.fails == MAX_FAILS {
                        // A non-stop crew is not paused: the user is told once, and the robot keeps trying.
                        paused_now = Some(format!("{} turns in a row did not finish. The crew works non-stop, so it keeps trying every few minutes. The last one said: {}", st.fails, clip(result.lines().next().unwrap_or(""), 200)));
                    }
                }
                let line = format!("{}{}", clip(result.lines().next().unwrap_or(""), 160), if back > 0 { format!(" ({back} item{} went back unfinished)", if back == 1 { "" } else { "s" }) } else { String::new() });
                s.say(&cur.name, &format!("{}: {line}", if ok { "finished a turn" } else if stopped { "was stopped" } else { "turn did not finish" }));
            }
            Ok(())
        });
        if saved.is_ok() || attempt == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    if let Some(why) = paused_now {
        crate::channels::tell(&format!("The robot {} in the crew {} {}. {why}", active_robot.name, crew.name, if still_trying { "is in trouble" } else { "is paused" })).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_may_spend_what_is_left_of_the_day_and_no_more() {
        assert_eq!(turn_allowance(None, 3.0), None, "no limit: nothing holds a turn back");
        assert_eq!(turn_allowance(Some(20.0), 0.0), Some(20.0));
        assert_eq!(turn_allowance(Some(20.0), 12.5), Some(7.5));
        // Another robot spent the rest while this one was getting ready: it stops at its first step.
        assert_eq!(turn_allowance(Some(20.0), 20.0), Some(0.01));
        assert_eq!(turn_allowance(Some(20.0), 31.0), Some(0.01));
    }

    fn spec() -> Spec {
        serde_json::from_value(json!({
            "name": "Leads",
            "mission": "Find small web agencies and offer them our API.",
            "stages": [{ "name": "found" }, { "name": "verified", "needs_ok": true }, { "name": "rejected" }, { "name": "contacted" }],
            "robots": [
                { "name": "Scout", "job": "Search the web for small web agencies and add each one.", "gives": ["found"], "every": "30m" },
                { "name": "Checker", "job": "Open each site and check it is a real agency with a contact page.", "takes": "found", "gives": ["verified", "rejected"] },
                { "name": "Writer", "job": "Fill the contact form of each approved agency with the offer.", "takes": "Verified", "gives": ["contacted"], "mode": "full", "writes": false }
            ]
        }))
        .unwrap()
    }

    fn store() -> Store {
        let crew = build(&spec(), Path::new("."), None).unwrap();
        Store { crew, items: Vec::new(), next_n: 1, status: HashMap::new(), feed: Vec::new(), spend: BTreeMap::new() }
    }

    fn id(s: &Store, name: &str) -> String {
        s.crew.robots.iter().find(|r| r.name == name).unwrap().id.clone()
    }

    #[test]
    fn a_crew_is_checked_before_it_is_made() {
        let crew = build(&spec(), Path::new("."), None).unwrap();
        assert_eq!(crew.robots[0].every_minutes, 30);
        assert_eq!(crew.robots[1].every_minutes, 0, "a robot that takes items is started by the items");
        assert_eq!(crew.robots[2].takes.as_deref(), Some("verified"), "a stage is found whatever its capitals");
        assert_eq!((crew.robots[0].mode, crew.robots[0].writes), (PermissionMode::Ask, false));
        assert_eq!((crew.robots[2].mode, crew.robots[2].writes), (PermissionMode::Full, false));
        assert!(!crew.on && crew.daily_usd == Some(DEFAULT_DAILY_USD));
        assert!(LOOKS.contains(&crew.robots[1].look.as_str()));

        let broken = |f: fn(&mut Value)| {
            let mut v = json!({ "name": "A", "mission": "m", "stages": [{ "name": "a" }, { "name": "b" }], "robots": [{ "name": "R", "job": "Do the thing properly each turn.", "gives": ["a"], "every": "10m" }] });
            f(&mut v);
            build(&serde_json::from_value(v).unwrap(), Path::new("."), None).unwrap_err()
        };
        assert!(broken(|v| v["robots"][0]["gives"] = json!(["nowhere"])).contains("not one of the stages"));
        assert!(broken(|v| v["robots"][0]["gives"] = json!([])).contains("at least one stage"));
        assert!(broken(|v| v["robots"][0]["every"] = json!("1m")).contains("at least 5 minutes"));
        assert!(broken(|v| v["robots"][0]["job"] = json!("go")).contains("Write out"));
        assert!(broken(|v| v["robots"][0]["mode"] = json!("godmode")).contains("not a way"));
        assert!(broken(|v| v["stages"] = json!([{ "name": "a" }])).contains("2 to"));
        assert!(broken(|v| v["stages"][1]["name"] = json!("A")).contains("Two stages"));
        assert!(broken(|v| v["stages"][1]["needs_ok"] = json!(true)).contains("no robot takes"));
        assert!(broken(|v| { v["robots"][0]["takes"] = json!("a"); }).contains("gives to it too"));
        assert!(broken(|v| v["mission"] = json!(" ")).contains("mission"));
    }

    #[test]
    fn a_negative_daily_limit_is_refused_and_never_means_no_limit() {
        // Only 0 takes the limit off. A negative limit used to be read as "no limit" by build() (crew create/change,
        // from the Crew page and from the AI), while pace refused it; now both refuse it, and nothing is changed.
        let base = |limit: Value| {
            let mut v = json!({
                "name": "Leads",
                "mission": "Find small web agencies and offer them our API.",
                "stages": [{ "name": "found" }, { "name": "verified", "needs_ok": true }, { "name": "rejected" }, { "name": "contacted" }],
                "robots": [
                    { "name": "Scout", "job": "Search the web for small web agencies and add each one.", "gives": ["found"], "every": "30m" },
                    { "name": "Checker", "job": "Open each site and check it is a real agency with a contact page.", "takes": "found", "gives": ["verified", "rejected"] },
                    { "name": "Writer", "job": "Fill the contact form of each approved agency with the offer.", "takes": "Verified", "gives": ["contacted"], "mode": "full", "writes": false }
                ]
            });
            if !limit.is_null() {
                v["daily_limit"] = limit;
            }
            v
        };
        let with = |limit: Value, old: Option<&Crew>| build(&serde_json::from_value(base(limit)).unwrap(), Path::new("."), old);
        for bad in [json!(-5), json!(-0.01), json!(-10_000)] {
            assert_eq!(with(bad.clone(), None).unwrap_err(), "The daily limit is an amount in USD, or 0 for no limit.", "{bad}");
        }
        // What is allowed stays: 0 is no limit, cents are kept, the top is 10000, left out is the usual (or the old) one.
        assert_eq!(with(json!(0), None).unwrap().daily_usd, None);
        assert_eq!(with(json!(0.0), None).unwrap().daily_usd, None);
        assert_eq!(with(json!(25.5), None).unwrap().daily_usd, Some(25.5));
        assert_eq!(with(json!(2.5), None).unwrap().daily_usd, Some(2.5));
        assert_eq!(with(json!(20_000), None).unwrap().daily_usd, Some(10_000.0));
        assert_eq!(with(Value::Null, None).unwrap().daily_usd, Some(DEFAULT_DAILY_USD));
        let old = with(json!(42), None).unwrap();
        assert_eq!(with(Value::Null, Some(&old)).unwrap().daily_usd, Some(42.0), "left out, a changed crew keeps its limit");
        assert!(with(json!(-1), Some(&old)).is_err(), "a change with a negative limit is refused, not saved as no limit");
        // The AI's create and change go through build() too, so they are refused before the user is asked anything.
        let m = models();
        let cwd = home("negative-limit");
        let mut ask = base(json!(-3));
        ask["action"] = json!("create");
        assert!(crew_ask(&ask, &cwd, &m).unwrap_err().contains("0 for no limit"));
        // The Crew page's own create and change are refused the same way: no crew is made, and a crew keeps its limit.
        let err = act(&json!({ "what": "crew_create", "spec": base(json!(-5)) }), &cwd, &m).unwrap_err();
        assert!(err.contains("0 for no limit"), "{err}");
        assert!(all().is_empty(), "no crew was made");
        let crew = create(&spec(), &cwd).unwrap().crew;
        assert_eq!(crew.daily_usd, Some(DEFAULT_DAILY_USD));
        let mut change = base(json!(-5));
        change["action"] = json!("change");
        change["crew"] = json!("Leads");
        assert!(crew_ask(&change, &cwd, &m).unwrap_err().contains("0 for no limit"));
        let err = act(&json!({ "what": "crew_change", "crew": crew.id, "spec": base(json!(-5)) }), &cwd, &m).unwrap_err();
        assert!(err.contains("0 for no limit"), "{err}");
        assert_eq!(find("Leads").unwrap().crew.daily_usd, Some(DEFAULT_DAILY_USD), "the limit it had stays");
        // 0 from the page is still the way to take it off, and an amount with cents is kept as it is.
        act(&json!({ "what": "crew_change", "crew": crew.id, "spec": base(json!(0)) }), &cwd, &m).unwrap();
        assert_eq!(find("Leads").unwrap().crew.daily_usd, None);
        act(&json!({ "what": "crew_change", "crew": crew.id, "spec": base(json!(2.5)) }), &cwd, &m).unwrap();
        assert_eq!(find("Leads").unwrap().crew.daily_usd, Some(2.5));
    }

    #[test]
    fn changing_a_crew_keeps_its_robots() {
        let old = build(&spec(), Path::new("."), None).unwrap();
        let mut again = spec();
        again.robots[1].job = "A new job for the checker, written out in full.".to_string();
        again.robots.remove(0);
        let new = build(&again, Path::new("/elsewhere"), Some(&old)).unwrap();
        assert_eq!(new.id, old.id);
        assert_eq!(new.folder, old.folder, "a crew stays in its folder");
        assert_eq!(new.robots[0].id, old.robots[1].id, "a robot found by its name is the same robot");
        assert_eq!(new.robots.len(), 2);
    }

    #[test]
    fn the_same_lead_is_never_on_the_board_twice() {
        let mut s = store();
        let scout = id(&s, "Scout");
        assert_eq!(s.add(&scout, "Acme Web", "https://www.Acme.dev/", BTreeMap::new(), "", None, 10).unwrap(), Added::New(1));
        assert_eq!(s.add(&scout, "Acme again", "acme.dev", BTreeMap::new(), "", None, 11).unwrap(), Added::Known(1, "found".to_string()));
        assert_eq!(s.add(&scout, "Other", "http://other.dev", BTreeMap::new(), "", None, 12).unwrap(), Added::New(2));
        assert!(s.add(&scout, "X", "x.dev", BTreeMap::new(), "", Some("contacted"), 13).unwrap_err().contains("You may put items into found"));
        assert!(s.add(&scout, " ", "", BTreeMap::new(), "", None, 13).is_err());
        // The user can put an item anywhere.
        assert_eq!(s.add("", "By hand", "", BTreeMap::new(), "", Some("verified"), 14).unwrap(), Added::New(3));
        assert_eq!(s.items[2].key, "by hand");
    }

    #[test]
    fn an_item_is_worked_on_by_one_robot_at_a_time() {
        let mut s = store();
        let (scout, checker, writer) = (id(&s, "Scout"), id(&s, "Checker"), id(&s, "Writer"));
        for i in 0..3 {
            s.add(&scout, &format!("Lead {i}"), &format!("lead{i}.dev"), BTreeMap::new(), "", None, 10 + i).unwrap();
        }
        assert!(s.take(&scout, 5, 20).unwrap_err().contains("make new items"));
        let got = s.take(&checker, 2, 20).unwrap();
        assert_eq!(got.iter().map(|i| i.n).collect::<Vec<_>>(), vec![1, 2], "the oldest first");
        assert_eq!(s.ready_in("found", 21), 1, "held items are not offered again");
        assert_eq!(s.take(&checker, 2, 21).unwrap().iter().map(|i| i.n).collect::<Vec<_>>(), vec![1, 2], "asking again gives what it already holds");
        assert!(s.hand_on(&writer, 1, "contacted", "", BTreeMap::new(), 22).unwrap_err().contains("not yours"));
        assert!(s.hand_on(&checker, 3, "verified", "", BTreeMap::new(), 22).unwrap_err().contains("take it first"));
        assert!(s.hand_on(&checker, 1, "contacted", "", BTreeMap::new(), 22).unwrap_err().contains("verified or rejected"));
        let fields = BTreeMap::from([("email".to_string(), "hi@lead0.dev".to_string())]);
        assert_eq!(s.hand_on(&checker, 1, "Verified", "Real agency, 4 people.", fields, 23).unwrap(), "verified");
        assert_eq!(s.hand_on(&checker, 2, "rejected", "Parked domain.", BTreeMap::new(), 24).unwrap(), "rejected");
        let one = s.items.iter().find(|i| i.n == 1).unwrap();
        assert!(one.hold.is_none() && one.fields["email"] == "hi@lead0.dev" && one.notes[0].by == "Checker");
        // A hold that ran out (the robot's turn died) frees the item for someone else.
        s.take(&checker, 1, 30).unwrap();
        assert_eq!(s.ready_in("found", 31), 0);
        assert_eq!(s.ready_in("found", 30 + HOLD_SECS), 1);
    }

    #[test]
    fn a_stage_that_needs_an_ok_holds_items_until_the_user_says_yes() {
        let mut s = store();
        let (scout, checker, writer) = (id(&s, "Scout"), id(&s, "Checker"), id(&s, "Writer"));
        for i in 0..3 {
            s.add(&scout, &format!("Lead {i}"), &format!("lead{i}.dev"), BTreeMap::new(), "", None, 10).unwrap();
        }
        for n in s.take(&checker, 3, 11).unwrap().iter().map(|i| i.n).collect::<Vec<_>>() {
            s.hand_on(&checker, n, "verified", "ok", BTreeMap::new(), 12).unwrap();
        }
        assert_eq!(s.needs_user(), (3, 0, 0));
        assert!(s.take(&writer, 5, 13).unwrap().is_empty(), "nothing is taken before the user's yes");
        let none = HashSet::new();
        let writer_robot = s.robot(&writer).unwrap().clone();
        s.crew.on = true;
        assert!(matches!(next(&s, &writer_robot, 100, &none, &none), Next::Wait("waiting", why) if why.contains("wait for your OK")));
        assert_eq!(s.decide(&[1], true, 14), 1);
        assert_eq!(s.decide(&[2], false, 14), 1);
        assert_eq!(s.take(&writer, 5, 15).unwrap().iter().map(|i| i.n).collect::<Vec<_>>(), vec![1], "only what was approved");
        assert_eq!(s.needs_user().0, 1);
        assert_eq!(s.decide(&[], true, 16), 1, "an empty list means everything still waiting");
        assert_eq!(s.items.iter().find(|i| i.n == 2).unwrap().ok, Some(false), "a no is not turned into a yes");
    }

    #[test]
    fn an_item_that_keeps_coming_back_is_set_aside() {
        let mut s = store();
        let (scout, checker) = (id(&s, "Scout"), id(&s, "Checker"));
        s.add(&scout, "Hard one", "hard.dev", BTreeMap::new(), "", None, 10).unwrap();
        for round in 0..MAX_TRIES {
            assert_eq!(s.take(&checker, 1, 20 + round as u64).unwrap()[0].n, 1);
            s.give_back(&checker, 1, "The site timed out.", None, 21).unwrap();
        }
        assert!(s.items[0].stuck);
        s.add(&scout, "Needs a person", "person.dev", BTreeMap::new(), "", None, 22).unwrap();
        let got = s.take(&checker, 5, 30).unwrap();
        assert_eq!(got.iter().map(|i| i.n).collect::<Vec<_>>(), vec![2], "a stuck item is left alone");
        assert!(s.give_back(&checker, 2, "", Some("Is a site in German fine?"), 31).unwrap().contains("waits for the user"));
        assert_eq!(s.needs_user(), (0, 1, 1));
        assert_eq!(s.ready_in("found", 32), 0);
        s.answer(2, "Yes, German is fine.", 33).unwrap();
        s.answer(1, "", 33).unwrap();
        assert_eq!(s.ready_in("found", 34), 2, "an answer and a try-again both put the item back");
        assert_eq!(s.items[1].notes.last().unwrap().by, "You");
        // What a robot still holds when its turn ends goes back, and that counts as a try.
        s.take(&checker, 2, 40).unwrap();
        assert_eq!(s.let_go(&checker, 41, true), 2);
        assert!(s.items.iter().all(|i| i.hold.is_none() && i.tries == 1));
    }

    #[test]
    fn the_page_is_given_what_waits_for_the_user_however_old_it_is() {
        let mut s = store();
        let (scout, checker) = (id(&s, "Scout"), id(&s, "Checker"));
        // Two old items: one ends up stuck, one with a question. Then a long board grows over
        // them, in their own stage and in a later one.
        s.add(&scout, "Old and stuck", "stuck.dev", BTreeMap::new(), "", None, 10).unwrap();
        for _ in 0..MAX_TRIES {
            s.take(&checker, 1, 20).unwrap();
            s.give_back(&checker, 1, "", None, 21).unwrap();
        }
        s.add(&scout, "Old with a question", "ask.dev", BTreeMap::new(), "", None, 22).unwrap();
        s.take(&checker, 1, 23).unwrap();
        s.give_back(&checker, 2, "", Some("Is this one fine?"), 24).unwrap();
        for i in 0..SHOWN_PER_STAGE + 50 {
            s.add(&scout, &format!("Found {i}"), &format!("found{i}.dev"), BTreeMap::new(), "", None, 30).unwrap();
        }
        for i in 0..SHOWN_NEWEST + 300 {
            s.add("", &format!("Done {i}"), &format!("done{i}.dev"), BTreeMap::new(), "", Some("contacted"), 31).unwrap();
        }
        assert_eq!(s.needs_user(), (0, 1, 1));
        let shown = s.shown();
        let ns: Vec<u64> = shown.iter().map(|i| i.n).collect();
        assert!(ns.contains(&1) && ns.contains(&2), "what waits for the user is always among the shown items");
        assert_eq!(shown.iter().filter(|i| i.stuck).count(), 1);
        assert_eq!(shown.iter().filter(|i| i.stage == "found" && !i.stuck && i.question.is_none()).count(), SHOWN_PER_STAGE, "a stage buried under newer items still shows its newest");
        assert_eq!(ns.len(), SHOWN_NEWEST + SHOWN_PER_STAGE + 2, "the rest of a long board is left out");
        assert!(ns.windows(2).all(|w| w[0] > w[1]), "newest first");
        // The oldest of a long stage are left out, until they are the newest of another one.
        assert!(!ns.contains(&3) && !ns.contains(&4));
        for i in 2..4 {
            s.items[i].stage = "rejected".to_string();
        }
        assert_eq!(s.shown().iter().filter(|i| i.stage == "rejected").map(|i| i.n).collect::<Vec<_>>(), vec![4, 3]);
    }

    #[test]
    fn a_robot_takes_a_turn_only_when_it_should() {
        let mut s = store();
        let (scout, checker) = (id(&s, "Scout"), id(&s, "Checker"));
        let (scout_r, checker_r) = (s.robot(&scout).unwrap().clone(), s.robot(&checker).unwrap().clone());
        let none = HashSet::new();
        let at = 1_000_000;
        assert_eq!(next(&s, &scout_r, at, &none, &none), Next::Wait("off", String::new()), "nothing runs while the crew is off");
        s.crew.on = true;
        assert_eq!(next(&s, &scout_r, at, &none, &none), Next::Run, "a new scout starts at once");
        assert!(matches!(next(&s, &checker_r, at, &none, &none), Next::Wait("waiting", _)), "nothing to take yet");
        s.status.entry(scout.clone()).or_default().last_end = at;
        assert!(matches!(next(&s, &scout_r, at + 29 * 60, &none, &none), Next::Wait("resting", _)));
        assert_eq!(next(&s, &scout_r, at + 30 * 60, &none, &none), Next::Run);
        s.add(&scout, "Lead", "lead.dev", BTreeMap::new(), "", None, at).unwrap();
        assert_eq!(next(&s, &checker_r, at, &none, &none), Next::Run, "work on the board starts the robot that takes it");
        // Failures make it wait longer, and five in a row pause it.
        s.status.entry(checker.clone()).or_default().last_end = at;
        s.status.get_mut(&checker).unwrap().fails = 3;
        assert!(matches!(next(&s, &checker_r, at + 3 * 60, &none, &none), Next::Wait("resting", _)));
        assert_eq!(next(&s, &checker_r, at + 4 * 60, &none, &none), Next::Run);
        s.status.get_mut(&checker).unwrap().fails = MAX_FAILS;
        assert!(matches!(next(&s, &checker_r, at + 3600, &none, &none), Next::Wait("trouble", _)));
        s.status.get_mut(&checker).unwrap().fails = 0;
        // The day's limit stops everyone.
        s.spend.insert(today(), DEFAULT_DAILY_USD);
        assert!(matches!(next(&s, &checker_r, at + 3600, &none, &none), Next::Wait("limit", _)));
        s.spend.clear();
        // Two robots that change files never work in one folder at the same time.
        let mut writer = checker_r.clone();
        writer.writes = true;
        let busy = HashSet::from([s.crew.folder.clone()]);
        assert!(matches!(next(&s, &writer, at + 3600, &none, &busy), Next::Wait("queued", _)));
        assert_eq!(next(&s, &checker_r, at + 3600, &none, &busy), Next::Run, "a robot that only reads is not held up");
        let many: HashSet<String> = (0..MAX_AT_ONCE).map(|i| i.to_string()).collect();
        assert!(matches!(next(&s, &checker_r, at + 3600, &many, &none), Next::Wait("queued", _)));
        let mut paused = checker_r.clone();
        paused.paused = true;
        assert_eq!(next(&s, &paused, at + 3600, &none, &none), Next::Wait("paused", String::new()));
    }

    #[test]
    fn a_non_stop_crew_takes_no_rest_and_has_no_limit_on_turns() {
        let mut s = store();
        let (scout, checker) = (id(&s, "Scout"), id(&s, "Checker"));
        let (scout_r, checker_r) = (s.robot(&scout).unwrap().clone(), s.robot(&checker).unwrap().clone());
        let none = HashSet::new();
        let at = 1_000_000;
        s.crew.on = true;
        s.add(&scout, "Lead", "lead.dev", BTreeMap::new(), "", None, at).unwrap();
        // Both robots have just ended a turn.
        s.status.entry(scout.clone()).or_default().last_end = at;
        s.status.entry(checker.clone()).or_default().last_end = at;
        // At the usual pace both rest: the scout its 30 minutes, the one that takes items 20 seconds.
        assert!(matches!(next(&s, &scout_r, at + 60, &none, &none), Next::Wait("resting", _)));
        assert!(matches!(next(&s, &checker_r, at + 5, &none, &none), Next::Wait("resting", _)));
        assert_eq!(next_in(&s, &scout_r, &s.status[&scout], at + 60), Some(29 * 60));
        // Non-stop: both go again in the very second their turn ended.
        s.crew.nonstop = true;
        assert_eq!(next(&s, &scout_r, at, &none, &none), Next::Run, "a scout does not wait out its rest");
        assert_eq!(next(&s, &checker_r, at, &none, &none), Next::Run, "nor does a robot that takes items");
        assert_eq!(next_in(&s, &scout_r, &s.status[&scout], at + 60), None, "no clock is shown for it");
        // Sixty turns in the last hour: the usual pace stops at twenty, non-stop does not count them.
        s.status.get_mut(&checker).unwrap().recent = (0..60).map(|i| at - i * 30).collect();
        assert_eq!(next(&s, &checker_r, at, &none, &none), Next::Run);
        s.crew.nonstop = false;
        assert!(matches!(next(&s, &checker_r, at + 60, &none, &none), Next::Wait("resting", why) if why.contains("20 turns")));
        s.crew.nonstop = true;
        // A robot whose turns keep failing is not paused. It tries again, a few minutes apart at the most.
        s.status.get_mut(&checker).unwrap().fails = MAX_FAILS + 4;
        assert!(matches!(next(&s, &checker_r, at + 7 * 60, &none, &none), Next::Wait("resting", why) if why.contains("tries again")));
        assert_eq!(next(&s, &checker_r, at + 8 * 60, &none, &none), Next::Run);
        s.crew.nonstop = false;
        assert!(matches!(next(&s, &checker_r, at + 3600 * 5, &none, &none), Next::Wait("trouble", _)), "at the usual pace it is paused");
        s.crew.nonstop = true;
        s.status.get_mut(&checker).unwrap().fails = 0;
        // The one brake: a robot whose last turn did nothing at all (it answered and was done) waits
        // half a minute, and twice as long each time that repeats, five minutes at the most. A turn
        // that does something takes the brake off.
        s.status.get_mut(&scout).unwrap().idle = 1;
        assert!(matches!(next(&s, &scout_r, at + 29, &none, &none), Next::Wait("resting", why) if why.contains("did nothing")));
        assert_eq!(next(&s, &scout_r, at + 30, &none, &none), Next::Run);
        s.status.get_mut(&scout).unwrap().idle = 3;
        assert!(matches!(next(&s, &scout_r, at + 119, &none, &none), Next::Wait("resting", _)));
        assert_eq!(next(&s, &scout_r, at + 120, &none, &none), Next::Run);
        s.status.get_mut(&scout).unwrap().idle = 40;
        assert!(matches!(next(&s, &scout_r, at + 299, &none, &none), Next::Wait("resting", _)));
        assert_eq!(next(&s, &scout_r, at + 300, &none, &none), Next::Run, "never more than five minutes");
        s.crew.nonstop = false;
        assert_eq!(next(&s, &scout_r, at + 30 * 60, &none, &none), Next::Run, "the usual pace has its own rest and does not add to it");
        s.crew.nonstop = true;
        s.status.get_mut(&scout).unwrap().idle = 0;
        assert_eq!(next(&s, &scout_r, at, &none, &none), Next::Run);
        // What still holds: nothing to take, the day's spending limit, a paused robot, a crew that is
        // off, and two robots that change files in one folder.
        s.spend.insert(today(), DEFAULT_DAILY_USD);
        assert!(matches!(next(&s, &checker_r, at, &none, &none), Next::Wait("limit", _)), "the spending limit is the one brake that stays");
        s.crew.daily_usd = None;
        assert_eq!(next(&s, &checker_r, at, &none, &none), Next::Run, "with no limit, nothing stops it");
        let mut paused = checker_r.clone();
        paused.paused = true;
        assert_eq!(next(&s, &paused, at, &none, &none), Next::Wait("paused", String::new()));
        let mut writer = checker_r.clone();
        writer.writes = true;
        assert!(matches!(next(&s, &writer, at, &none, &HashSet::from([s.crew.folder.clone()])), Next::Wait("queued", _)));
        let writer_id = id(&s, "Writer");
        assert!(matches!(next(&s, &s.robot(&writer_id).unwrap().clone(), at, &none, &none), Next::Wait("waiting", _)), "a robot with nothing to take waits for work");
        s.crew.on = false;
        assert_eq!(next(&s, &checker_r, at, &none, &none), Next::Wait("off", String::new()));

        // Setting a crew up: a scout's rest may be shorter than five minutes only when the crew is non-stop.
        let mut quick = spec();
        quick.robots[0].every = Some(json!("1m"));
        assert!(build(&quick, Path::new("."), None).unwrap_err().contains("at least 5 minutes"));
        quick.nonstop = Some(true);
        let made = build(&quick, Path::new("."), None).unwrap();
        assert!(made.nonstop);
        assert_eq!(made.robots[0].every_minutes, MIN_EVERY_MINUTES, "kept sensible for when non-stop is switched off");
        // Rewriting a crew without a word about its pace leaves the pace as it is.
        assert!(build(&spec(), Path::new("."), Some(&made)).unwrap().nonstop);
        let mut slow = spec();
        slow.nonstop = Some(false);
        assert!(!build(&slow, Path::new("."), Some(&made)).unwrap().nonstop);
        assert!(!build(&spec(), Path::new("."), None).unwrap().nonstop, "a new crew works at the usual pace");
    }

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("lscode-crew-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(home.join("project")).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        home.join("project")
    }

    #[test]
    fn a_crew_the_user_switched_off_stays_off() {
        let cwd = home("off");
        let crew = create(&spec(), &cwd).unwrap().crew;
        let on = || find("Leads").unwrap().crew.on;
        let said = |text: &str| find("Leads").unwrap().feed.iter().filter(|l| l.text.contains(text)).count();
        const TRIED: &str = "An AI working by itself tried to start the crew";

        // A crew that was never started is not started by an AI working by itself.
        let no = set_on(&crew.id, true, Who::Alone).unwrap_err();
        assert!(no.starts_with("Not started.") && no.contains("only the user starts it") && no.contains("no command, setting or changed file starts the crew"), "{no}");
        assert!(!on());
        assert_eq!(said(TRIED), 1, "the Crew page says that it tried");
        set_on(&crew.id, true, Who::Alone).unwrap_err();
        assert_eq!(said(TRIED), 1, "and says it once, not at every try");
        // Nor from the command line, which cannot tell a person from an AI's shell.
        assert!(set_on(&crew.id, true, Who::Command).unwrap_err().starts_with("Not started."));
        assert_eq!(said("A command tried to start the crew"), 1);

        // The user starts it and stops it. From then on it is off until the user says otherwise.
        assert!(set_on(&crew.id, true, Who::User).unwrap().on);
        assert_eq!(said("You started the crew."), 1);
        set_on(&crew.id, true, Who::User).unwrap();
        assert_eq!(said("You started the crew."), 1, "starting what is working says nothing new");
        set_on(&crew.id, false, Who::User).unwrap();
        assert_eq!(said("You stopped the crew. It stays off until you start it."), 1);
        for who in [Who::Alone, Who::Command, Who::Alone] {
            assert!(set_on(&crew.id, true, who).is_err());
            assert!(!on(), "however often it is tried");
        }
        // The same answer by every way there is: the crew tool, and the command line.
        let m = models();
        let start = json!({ "action": "start", "crew": "Leads" });
        assert!(crew_do(&start, &cwd, &m, Who::Alone).unwrap_err().starts_with("Not started."));
        assert!(act(&json!({ "what": "crew_start", "crew": crew.id, "by": "command" }), &cwd, &m).unwrap_err().starts_with("Not started."));
        // Who asks is one of four words. Anything else is not the user.
        for by in ["alone", "with-the-user", "USER", "admin"] {
            assert!(act(&json!({ "what": "crew_start", "crew": crew.id, "by": by }), &cwd, &m).unwrap_err().starts_with("Not started."), "{by}");
        }
        assert!(!on());
        // Changing the crew does not start it either.
        redefine(&crew.id, &spec()).unwrap();
        assert!(!on());

        // The user's own word starts it: in a conversation they are in, or by hand.
        assert!(crew_do(&start, &cwd, &m, Who::WithUser).unwrap().contains("is working"));
        assert!(on());
        assert_eq!(said("The AI started the crew, in a conversation with you."), 1);
        crew_do(&json!({ "action": "stop", "crew": "Leads" }), &cwd, &m, Who::WithUser).unwrap();
        assert!(!on() && set_on(&crew.id, true, Who::Alone).is_err(), "stopped at the user's word is stopped by the user");
        assert!(act(&json!({ "what": "crew_start", "crew": crew.id }), &cwd, &m).unwrap().contains("is working"), "the Crew page and the terminal's /crew are the user's own hand");
        assert!(on());

        // What an AI working by itself or a command switched off, either may switch on again: a
        // task that stops the crew for the night and starts it in the morning keeps working.
        set_on(&crew.id, false, Who::Alone).unwrap();
        assert!(!on() && find("Leads").unwrap().crew.off_by_ai);
        assert!(redefine(&crew.id, &spec()).unwrap().off_by_ai, "a change to the crew does not forget who stopped it");
        assert!(set_on(&crew.id, true, Who::Command).unwrap().on);
        assert!(!find("Leads").unwrap().crew.off_by_ai);
        assert_eq!(said("The crew was started from the command line."), 1);
        set_on(&crew.id, false, Who::Command).unwrap();
        assert!(set_on(&crew.id, true, Who::Alone).unwrap().on);
        // But once the user has stopped it, that is over.
        set_on(&crew.id, false, Who::Alone).unwrap();
        set_on(&crew.id, false, Who::User).unwrap();
        assert!(set_on(&crew.id, true, Who::Alone).is_err() && !on());
        // And stopping what the user already stopped does not make the stop theirs to undo.
        set_on(&crew.id, false, Who::Alone).unwrap();
        set_on(&crew.id, false, Who::Command).unwrap();
        assert!(!find("Leads").unwrap().crew.off_by_ai);
        assert!(set_on(&crew.id, true, Who::Alone).is_err() && set_on(&crew.id, true, Who::Command).is_err() && !on());
        // The AI is shown which kind of off it is, so it does not take it for a fault.
        assert!(show_for_model(&find("Leads").unwrap()).contains("off by the user's choice: only they start it again"));
        // Starting clears a robot's trouble, as before.
        change(&crew.id, |s| {
            let st = s.status.entry(s.crew.robots[0].id.clone()).or_default();
            st.fails = MAX_FAILS;
            st.trouble = "Five turns did not finish.".to_string();
            Ok(())
        })
        .unwrap();
        set_on(&crew.id, true, Who::User).unwrap();
        assert!(find("Leads").unwrap().status.values().all(|st| st.fails == 0 && st.trouble.is_empty()));
    }

    #[test]
    fn a_start_that_is_only_in_the_file_is_undone() {
        let cwd = home("file");
        let crew = create(&spec(), &cwd).unwrap().crew;
        // The background service comes up and keeps the switches from here on.
        keep_switches();
        let on = || find("Leads").unwrap().crew.on;
        let said = |text: &str| find("Leads").unwrap().feed.iter().filter(|l| l.text.contains(text)).count();
        // What an older copy of the program does when it is told "crew start", and what anything
        // that edits the file does: the crew is "on" there, and marked as an AI's to start.
        let forge = |on: bool| {
            change(&crew.id, |s| {
                s.crew.on = on;
                s.crew.off_by_ai = true;
                Ok(())
            })
            .unwrap()
        };
        forge(true);
        assert!(all_settled().iter().all(|s| !s.crew.on), "the service does not run it");
        assert!(!on() && !find("Leads").unwrap().crew.off_by_ai, "and puts the file right");
        assert_eq!(said("was undone"), 1, "the Crew page says so");
        forge(true);
        all_settled();
        assert!(!on());
        assert_eq!(said("was undone"), 1, "once, however often it is tried");
        // Marking the crew as one an AI stopped does not make it an AI's to start.
        forge(false);
        assert!(set_on(&crew.id, true, Who::Alone).is_err() && set_on(&crew.id, true, Who::Command).is_err() && !on());
        all_settled();
        assert!(!find("Leads").unwrap().crew.off_by_ai);

        // A stop is taken from anywhere, the file included (an older LS Code window writes it
        // there), and it is the user's stop.
        set_on(&crew.id, true, Who::User).unwrap();
        forge(false);
        assert!(all_settled().iter().all(|s| !s.crew.on));
        assert!(set_on(&crew.id, true, Who::Alone).is_err() && !on());
        // Also when a start is asked for before the service has looked at the file again.
        set_on(&crew.id, true, Who::User).unwrap();
        forge(false);
        assert!(set_on(&crew.id, true, Who::Command).is_err() && !on());

        // A crew whose file turns up already switched on (a copy of another crew's file under a
        // new name) is off, like every crew nobody has started.
        let mut copy = find("Leads").unwrap();
        copy.crew.id = "copy0001".to_string();
        copy.crew.name = "Copy".to_string();
        copy.crew.on = true;
        write(&copy).unwrap();
        assert!(all_settled().iter().all(|s| !s.crew.on));
        assert!(!find("Copy").unwrap().crew.on && set_on("copy0001", true, Who::Alone).is_err());
        assert!(set_on("copy0001", true, Who::User).unwrap().on, "its user starts it like any other");
        // A crew that is removed is forgotten.
        remove("copy0001").unwrap();
        all_settled();
        assert!(switches(|known| known.is_some_and(|k| !k.contains_key("copy0001") && k.contains_key(&crew.id))));

        // A service that starts later goes by the files as they were left: off stays off, and whose
        // stop it was is remembered.
        set_on(&crew.id, true, Who::User).unwrap();
        set_on(&crew.id, false, Who::Alone).unwrap();
        keep_switches();
        assert!(set_on(&crew.id, true, Who::Alone).unwrap().on, "an AI's own stop is still its own to undo");
        set_on(&crew.id, false, Who::User).unwrap();
        keep_switches();
        assert!(set_on(&crew.id, true, Who::Alone).is_err() && !on());
    }

    #[test]
    fn a_stop_stands_above_an_older_word() {
        let cwd = home("late");
        let crew = create(&spec(), &cwd).unwrap().crew;
        let on = || find("Leads").unwrap().crew.on;
        let earlier = now() - 100;
        // A crew is started in the same turn that set it up.
        assert!(set_on_since(&crew.id, true, Who::WithUser, Some(earlier)).unwrap().on);
        // The user stops it by hand. A turn of a conversation that began before that (an AI told
        // an hour ago to keep the crew running) does not start it again.
        set_on(&crew.id, false, Who::User).unwrap();
        let no = set_on_since(&crew.id, true, Who::WithUser, Some(earlier)).unwrap_err();
        assert!(no.starts_with("Not started.") && no.contains("after their last message to you"), "{no}");
        assert!(!on());
        assert_eq!(find("Leads").unwrap().feed.iter().filter(|l| l.text.contains("you had stopped it after your last message")).count(), 1);
        // Not by "stopping" it first either.
        set_on_since(&crew.id, false, Who::WithUser, Some(earlier)).unwrap();
        assert!(set_on_since(&crew.id, true, Who::WithUser, Some(earlier)).is_err() && !on());
        // A message they send after their stop does start it.
        assert!(set_on_since(&crew.id, true, Who::WithUser, Some(now())).unwrap().on);
        // "Restart the crew": stopped and started in one turn.
        let began = now();
        set_on_since(&crew.id, false, Who::WithUser, Some(began)).unwrap();
        assert!(!on());
        assert!(set_on_since(&crew.id, true, Who::WithUser, Some(began)).unwrap().on);
        // The Crew page is always now.
        set_on(&crew.id, false, Who::User).unwrap();
        assert!(set_on(&crew.id, true, Who::User).unwrap().on);
    }

    #[test]
    fn the_pace_is_changed_while_the_crew_works() {
        let cwd = home("pace");
        let crew = create(&spec(), &cwd).unwrap().crew;
        let m = models();
        set_on(&crew.id, true, Who::User).unwrap();
        let now_crew = || find("Leads").unwrap().crew;

        // The AI is asked to make it run non-stop: the user is shown what that means, and nothing changes by asking.
        let faster = json!({ "action": "pace", "crew": "leads", "nonstop": true });
        let asked = crew_ask(&faster, &cwd, &m).unwrap();
        assert!(asked.needs_ok);
        assert_eq!(asked.summary, "Set the crew Leads to work non-stop");
        let detail = asked.detail.unwrap();
        assert!(detail.contains("no rest between turns") && detail.contains("It still stops for the day when it has used $10.00") && detail.contains("The crew is not stopped for it"), "{detail}");
        assert!(!now_crew().nonstop);
        let said = crew_do(&faster, &cwd, &m, Who::WithUser).unwrap();
        assert!(said.contains("Leads works non-stop") && said.contains("spending limit ($10.00)"), "{said}");
        let c = now_crew();
        assert!(c.nonstop && c.on, "it is changed where it stands: still working");
        assert_eq!(c.robots.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), crew.robots.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), "and its robots are the same ones");
        assert!(find("Leads").unwrap().feed.iter().any(|l| l.text.starts_with("The crew works non-stop now")));
        // Every screen says so.
        assert_eq!(data()[0]["nonstop"], true);
        assert!(data()[0]["robots"][0]["next_in"].is_null());
        assert!(describe().contains("Leads · working non-stop"));
        assert!(show_for_model(&find("Leads").unwrap()).contains("Pace: non-stop"));
        assert!(crew_ask(&json!({ "action": "start", "crew": "Leads" }), &cwd, &m).unwrap().detail.unwrap().contains("Pace: non-stop"));

        // The spending limit, the one brake a non-stop crew has, is set the same way. 0 takes it off.
        let asked = crew_ask(&json!({ "action": "pace", "crew": "Leads", "daily_limit": 0 }), &cwd, &m).unwrap();
        assert_eq!(asked.summary, "Change the spending limit of the crew Leads");
        assert!(asked.detail.unwrap().contains("Spending limit: $10.00 a day -> none"));
        let said = crew_do(&json!({ "action": "pace", "crew": "Leads", "daily_limit": 0 }), &cwd, &m, Who::WithUser).unwrap();
        assert!(said.contains("It has no spending limit."), "{said}");
        assert_eq!(now_crew().daily_usd, None);
        assert!(now_crew().nonstop, "what was not named stays as it was");
        assert!(crew_ask(&faster, &cwd, &m).unwrap().detail.unwrap().contains("nothing stops it but you"));
        act(&json!({ "what": "crew_pace", "crew": crew.id, "daily_limit": 25.5 }), &cwd, &m).unwrap();
        assert_eq!(now_crew().daily_usd, Some(25.5));

        // What cannot be done is said plainly.
        assert!(crew_ask(&json!({ "action": "pace", "crew": "Leads" }), &cwd, &m).unwrap_err().contains("nonstop (true or false)"));
        assert!(crew_ask(&json!({ "action": "pace", "crew": "Leads", "daily_limit": -3 }), &cwd, &m).is_err());
        assert!(crew_ask(&json!({ "action": "pace", "crew": "Nobody", "nonstop": true }), &cwd, &m).unwrap_err().contains("There is no crew called"));
        assert!(set_pace(&crew.id, None, None).is_err());

        // Rewriting the crew says nothing of its pace, so the pace stays; naming it changes it.
        redefine(&crew.id, &spec()).unwrap();
        assert!(now_crew().nonstop && now_crew().on);
        // From the Crew page, back to the usual pace.
        let said = act(&json!({ "what": "crew_pace", "crew": crew.id, "nonstop": false }), &cwd, &m).unwrap();
        assert!(said.contains("usual pace"), "{said}");
        assert!(!now_crew().nonstop && now_crew().on);
        assert_eq!(data()[0]["nonstop"], false);
        // Switching to what it already is says so and writes no second line in the log.
        let lines = find("Leads").unwrap().feed.len();
        act(&json!({ "what": "crew_pace", "crew": crew.id, "nonstop": false }), &cwd, &m).unwrap();
        assert_eq!(find("Leads").unwrap().feed.len(), lines);
    }

    #[test]
    fn a_robot_is_told_its_job_the_board_and_its_notebook() {
        let mut s = store();
        let (scout, checker) = (id(&s, "Scout"), id(&s, "Checker"));
        s.add(&scout, "Lead", "lead.dev", BTreeMap::new(), "", None, 10).unwrap();
        s.status.entry(checker.clone()).or_default().notebook = "Sites on wix are never agencies.".to_string();
        let p = turn_prompt(&s, s.robot(&checker).unwrap(), 20);
        assert!(p.contains("You are Checker") && p.contains("Find small web agencies") && p.contains("Open each site and check"));
        assert!(p.contains("found -> verified (needs the user's OK) -> rejected -> contacted"));
        assert!(p.contains("- Checker (you): takes items from \"found\" and puts them into \"verified\" or \"rejected\""));
        assert!(p.contains("found: 1") && p.contains("Sites on wix are never agencies."));
        assert!(p.contains("action \"take\" (count 5)") && p.contains("Do not change files in the project folder"));
        let p = turn_prompt(&s, s.robot(&scout).unwrap(), 20);
        assert!(p.contains("action \"add\"") && !p.contains("action \"take\" (count") && p.contains("this is your first turn"));
        assert_eq!(tidy_key(" HTTPS://www.Example.com/About/ "), "example.com/about");
    }

    #[test]
    fn what_a_robot_goes_by_changes_when_the_user_changes_it() {
        let mut s = store();
        let checker = s.robot(&id(&s, "Checker")).unwrap().clone();
        let scout = s.robot(&id(&s, "Scout")).unwrap().clone();
        let before = brief(&s, &checker);
        assert!(before.contains("# Your job") && !before.contains("Standing instructions"));
        // An instruction for one robot reaches that robot only; one for the crew reaches everyone.
        s.crew.robots[1].orders.push("Skip sites that are not in English.".to_string());
        let (now_checker, now_scout) = (brief(&s, &s.crew.robots[1]), brief(&s, &scout));
        assert!(now_checker != before && now_checker.contains("- Skip sites that are not in English.") && now_checker.contains("the instruction wins"));
        assert!(!now_scout.contains("English"));
        s.crew.orders.push("Work on German agencies only.".to_string());
        assert!(brief(&s, &s.crew.robots[0]).contains("German agencies") && brief(&s, &s.crew.robots[1]).contains("German agencies"));
        assert!(turn_prompt(&s, &s.crew.robots[1], 10).contains("- Skip sites that are not in English."));
        // A changed job or mission is a change too.
        s.crew.robots[1].job = "A wholly new job for the checker.".to_string();
        assert!(brief(&s, &s.crew.robots[1]).contains("A wholly new job"));
        // Rewriting the crew keeps the instructions of the robots that stay.
        let again = build(&spec(), Path::new("."), Some(&s.crew)).unwrap();
        assert_eq!(again.robots[1].orders, vec!["Skip sites that are not in English.".to_string()]);
        assert_eq!(again.orders.len(), 1);
        // The ground rules are the crew's own text: the usual ones unless reworded, and none when emptied.
        assert!(brief(&s, &s.crew.robots[1]).contains("# Ground rules") && brief(&s, &s.crew.robots[1]).contains("Never invent a fact"));
        let mut mine = spec();
        mine.rules = Some("- Answer in German.".to_string());
        let reworded = build(&mine, Path::new("."), Some(&s.crew)).unwrap();
        s.crew = reworded.clone();
        let b = brief(&s, &s.crew.robots[1]);
        assert!(b.contains("- Answer in German.") && !b.contains("Never invent a fact"));
        assert_eq!(build(&spec(), Path::new("."), Some(&reworded)).unwrap().rules.as_deref(), Some("- Answer in German."), "left out, they stay as they are");
        mine.rules = Some(String::new());
        s.crew = build(&mine, Path::new("."), Some(&reworded)).unwrap();
        assert!(!brief(&s, &s.crew.robots[1]).contains("# Ground rules"));
        mine.rules = Some(USUAL_RULES.to_string());
        assert_eq!(build(&mine, Path::new("."), Some(&s.crew)).unwrap().rules, None);
        assert!(!turn_prompt(&s, &s.crew.robots[1], 10).contains("Rules that always hold"));
    }

    fn models() -> Vec<ModelInfo> {
        serde_json::from_value(json!([
            { "id": "deepseek-v4-1-flash-1017", "name": "DeepSeek V4.1 Flash", "capabilities": { "tools": true } },
            { "id": "deepseek-v4-pro", "name": "DeepSeek V4 Pro", "capabilities": { "tools": true } },
            { "id": "kimi-k3-1-pro-lessstrict", "name": "Kimi K3.1 Pro", "capabilities": { "tools": true } },
            { "id": "tiny-chat", "name": "Tiny Chat", "capabilities": { "tools": false } }
        ]))
        .unwrap()
    }

    #[test]
    fn a_model_is_found_by_what_the_user_calls_it() {
        let m = models();
        let pick = |w: &str| pick_model(&m, w);
        assert_eq!(pick("kimi-k3-1-pro-lessstrict").unwrap().as_deref(), Some("kimi-k3-1-pro-lessstrict"), "by its id");
        assert_eq!(pick("DeepSeek-V4-Pro").unwrap().as_deref(), Some("deepseek-v4-pro"), "whatever the capitals");
        assert_eq!(pick("Kimi K3.1 Pro").unwrap().as_deref(), Some("kimi-k3-1-pro-lessstrict"), "by its name");
        assert_eq!(pick("deepseek v4 pro").unwrap().as_deref(), Some("deepseek-v4-pro"), "the name written loosely");
        assert_eq!(pick("kimi").unwrap().as_deref(), Some("kimi-k3-1-pro-lessstrict"), "by a word that fits one model only");
        assert_eq!(pick("deepseek flash").unwrap().as_deref(), Some("deepseek-v4-1-flash-1017"), "by words that together fit one");
        for usual in ["", "  ", "default", "Usual", "the usual one"] {
            assert_eq!(pick(usual).unwrap(), None, "\"{usual}\" is the user's usual model");
        }
        let two = pick("deepseek").unwrap_err();
        assert!(two.contains("more than one model") && two.contains("deepseek-v4-1-flash-1017") && two.contains("deepseek-v4-pro") && !two.contains("kimi"), "{two}");
        let none = pick("gpt-9").unwrap_err();
        assert!(none.contains("no model called \"gpt-9\"") && none.contains("kimi-k3-1-pro-lessstrict (Kimi K3.1 Pro)") && !none.contains("tiny-chat"), "{none}");
        assert!(pick("Tiny Chat").unwrap_err().contains("cannot use tools"), "a robot works with tools");
        assert_eq!(pick_model(&[], "typed-as-it-is").unwrap().as_deref(), Some("typed-as-it-is"), "without the account's list, what was written is kept");
    }

    #[test]
    fn each_robot_can_have_a_model_of_its_own() {
        let m = models();
        let mut sp = spec();
        sp.robots[0].model = Some("kimi".to_string());
        sp.robots[1].model = Some("DeepSeek V4.1 Flash".to_string());
        settle_models(&mut sp, &m).unwrap();
        let crew = build(&sp, Path::new("."), None).unwrap();
        let of = |c: &Crew| c.robots.iter().map(|r| r.model.clone()).collect::<Vec<_>>();
        assert_eq!(of(&crew), vec![Some("kimi-k3-1-pro-lessstrict".to_string()), Some("deepseek-v4-1-flash-1017".to_string()), None]);
        let told = describe_spec(&crew, &m);
        assert!(told.contains("Model: Kimi K3.1 Pro") && told.contains("Model: DeepSeek V4.1 Flash") && told.contains("Model: your usual model"), "the user sees each robot's model before saying yes: {told}");

        // A model that is not one of the account's is said, with the robot it was meant for.
        let mut wrong = spec();
        wrong.robots[2].model = Some("gpt-9".to_string());
        let e = settle_models(&mut wrong, &m).unwrap_err();
        assert!(e.starts_with("Writer: ") && e.contains("kimi-k3-1-pro-lessstrict"), "{e}");

        // Rewriting the crew without a word about models leaves every robot on the model it has.
        let again = build(&spec(), Path::new("."), Some(&crew)).unwrap();
        assert_eq!(of(&again), of(&crew));
        // "default" takes one robot back to the usual model, and only that one.
        let mut back = spec();
        back.robots[0].model = Some("default".to_string());
        settle_models(&mut back, &m).unwrap();
        let reset = build(&back, Path::new("."), Some(&crew)).unwrap();
        assert_eq!(of(&reset), vec![None, Some("deepseek-v4-1-flash-1017".to_string()), None]);
    }

    #[test]
    fn a_robots_model_is_changed_whenever_the_user_likes() {
        let home = std::env::temp_dir().join(format!("lscode-crew-models-{}", uuid::Uuid::new_v4().simple()));
        let cwd = home.join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let m = models();
        let model_of = |robot: &str| find("Leads").unwrap().crew.robots.iter().find(|r| r.name == robot).unwrap().model.clone();

        // The AI sets the crew up, naming models the way the user said them.
        let mut make = serde_json::to_value(json!({
            "action": "create", "name": "Leads", "mission": "Find small web agencies and offer them our API.",
            "stages": [{ "name": "found" }, { "name": "checked" }],
            "robots": [
                { "name": "Scout", "job": "Search the web for small web agencies and add each one.", "gives": ["found"], "every": "30m", "model": "Kimi" },
                { "name": "Checker", "job": "Open each site and check it is a real agency with a contact page.", "takes": "found", "gives": ["checked"] }
            ]
        }))
        .unwrap();
        let asked = crew_ask(&make, &cwd, &m).unwrap();
        assert!(asked.needs_ok && asked.detail.as_deref().unwrap().contains("Model: Kimi K3.1 Pro"));
        crew_do(&make, &cwd, &m, Who::WithUser).unwrap();
        assert_eq!(model_of("Scout").as_deref(), Some("kimi-k3-1-pro-lessstrict"));
        assert_eq!(model_of("Checker"), None);
        // A model the account does not have stops the crew from being made at all.
        make["name"] = json!("Other");
        make["robots"][1]["model"] = json!("gpt-9");
        assert!(crew_ask(&make, &cwd, &m).unwrap_err().starts_with("Checker: There is no model called"));
        assert!(find("Other").is_none());

        // The AI is shown which model each robot has, so it can keep it when it rewrites the crew.
        let shown = crew_do(&json!({ "action": "show", "crew": "Leads" }), &cwd, &m, Who::WithUser).unwrap();
        assert!(shown.contains("model kimi-k3-1-pro-lessstrict") && shown.contains("the user's usual model"), "{shown}");

        // One robot is given another model, by a name as the user would say it.
        let change = json!({ "action": "model", "crew": "leads", "robot": "checker", "model": "deepseek flash" });
        let asked = crew_ask(&change, &cwd, &m).unwrap();
        assert!(asked.needs_ok, "it changes what the crew costs, so the user says yes");
        assert_eq!(asked.summary, "Give Checker in Leads the model DeepSeek V4.1 Flash");
        assert!(asked.detail.as_deref().unwrap().contains("Checker: your usual model -> DeepSeek V4.1 Flash"));
        assert_eq!(model_of("Checker"), None, "asking changes nothing");
        let said = crew_do(&change, &cwd, &m, Who::WithUser).unwrap();
        assert!(said.starts_with("Checker now works with DeepSeek V4.1 Flash."), "{said}");
        assert_eq!(model_of("Checker").as_deref(), Some("deepseek-v4-1-flash-1017"));
        assert_eq!(model_of("Scout").as_deref(), Some("kimi-k3-1-pro-lessstrict"), "the other robot keeps its own");
        assert!(find("Leads").unwrap().feed.iter().any(|f| f.robot == "Checker" && f.text.contains("DeepSeek V4.1 Flash")), "the change is in the crew's log");

        // What cannot be done is said in a way that can be acted on.
        let no_model = crew_ask(&json!({ "action": "model", "crew": "Leads", "robot": "Checker" }), &cwd, &m).unwrap_err();
        assert!(no_model.contains("kimi-k3-1-pro-lessstrict (Kimi K3.1 Pro)"), "with no model named, the answer lists them: {no_model}");
        assert!(crew_ask(&json!({ "action": "model", "crew": "Leads", "robot": "Nobody", "model": "kimi" }), &cwd, &m).unwrap_err().contains("Its robots are: Scout, Checker"));
        assert!(crew_ask(&json!({ "action": "model", "crew": "Leads", "model": "deepseek" }), &cwd, &m).unwrap_err().contains("more than one model"));

        // From a screen: every robot at once, and one robot by its id.
        let crew = find("Leads").unwrap().crew;
        let said = act(&json!({ "what": "crew_robot_model", "crew": crew.id, "robot": "", "model": "default" }), &cwd, &m).unwrap();
        assert!(said.starts_with("Every robot now works with your usual model."), "{said}");
        assert_eq!((model_of("Scout"), model_of("Checker")), (None, None));
        assert!(act(&json!({ "what": "crew_robot_model", "crew": crew.id, "robot": "", "model": "default" }), &cwd, &m).unwrap().contains("already works with your usual model"));
        act(&json!({ "what": "crew_robot_model", "crew": crew.id, "robot": crew.robots[0].id, "model": "kimi-k3-1-pro-lessstrict" }), &cwd, &m).unwrap();
        assert_eq!((model_of("Scout").as_deref(), model_of("Checker")), (Some("kimi-k3-1-pro-lessstrict"), None));
        assert!(act(&json!({ "what": "crew_robot_model", "crew": crew.id, "robot": crew.robots[0].id, "model": "gpt-9" }), &cwd, &m).is_err());
        // The page is told each robot's model.
        let page = data();
        assert_eq!(page[0]["robots"][0]["model"], "kimi-k3-1-pro-lessstrict");
        assert!(page[0]["robots"][1]["model"].is_null());

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn robot_character_board_controls_and_bugfixes_hold() {
        let cwd = home("controls");
        let m = models();
        let created = create(&spec(), &cwd).unwrap();
        let cid = created.crew.id.clone();
        let scout_id = id(&created, "Scout");
        let checker_id = id(&created, "Checker");

        // 1. Live character look & color switching across all 10 futuristic models.
        let said = act(&json!({ "what": "crew_robot_look", "crew": cid, "robot": scout_id, "look": "mecha", "color": 3 }), &cwd, &m).unwrap();
        assert!(said.contains("mecha"), "{said}");
        assert!(act(&json!({ "what": "crew_robot_look", "crew": cid, "robot": scout_id, "look": "invalid_bot" }), &cwd, &m).is_err());
        let page = data();
        assert_eq!(page[0]["robots"][0]["look"], "mecha");
        assert_eq!(page[0]["robots"][0]["color"], 3);

        // 2. Manual add, edit, move, stage-scoped approve, decline + retry recovery.
        let added = act(&json!({ "what": "crew_item_add", "crew": cid, "title": "Orbit Labs", "key": "orbit.dev", "stage": "found", "note": "Manual seed", "fields": { "city": "Zurich", "score": 98 } }), &cwd, &m).unwrap();
        assert!(added.contains("item 1"), "{added}");
        let edited = act(&json!({ "what": "crew_item_edit", "crew": cid, "item": 1, "title": "Orbit Labs AG", "note": "Verified HQ", "fields": { "city": "", "region": "DACH" } }), &cwd, &m).unwrap();
        assert!(edited.contains("Orbit Labs AG"), "{edited}");
        let s = load(&cid).unwrap();
        assert_eq!(s.items[0].title, "Orbit Labs AG");
        assert!(!s.items[0].fields.contains_key("city"));
        assert_eq!(s.items[0].fields.get("region").map(String::as_str), Some("DACH"));
        assert_eq!(s.items[0].fields.get("score").map(String::as_str), Some("98"));

        // Move item manually into a needs_ok stage, decline it, then recover via retry.
        let moved = act(&json!({ "what": "crew_item_move", "crew": cid, "item": 1, "to": "verified", "note": "Ready for review" }), &cwd, &m).unwrap();
        assert!(moved.contains("verified"), "{moved}");
        act(&json!({ "what": "crew_decide", "crew": cid, "items": [1], "yes": false }), &cwd, &m).unwrap();
        assert_eq!(load(&cid).unwrap().items[0].ok, Some(false));
        let retried = act(&json!({ "what": "crew_item_retry", "crew": cid, "item": 1, "note": "Reconsider" }), &cwd, &m).unwrap();
        assert!(retried.contains("waiting for your OK"), "{retried}");
        assert_eq!(load(&cid).unwrap().items[0].ok, None);
        // Stage-scoped approve_all approves only waiting items in that stage.
        let approved = act(&json!({ "what": "crew_approve_all", "crew": cid, "stage": "verified", "yes": true }), &cwd, &m).unwrap();
        assert!(approved.contains("Approved 1"), "{approved}");
        assert_eq!(load(&cid).unwrap().items[0].ok, Some(true));

        // Held item refuses move unless force=true.
        change(&cid, |st| {
            st.items[0].stage = "found".to_string();
            st.take(&checker_id, 1, now())?;
            Ok(())
        }).unwrap();
        assert!(act(&json!({ "what": "crew_item_move", "crew": cid, "item": 1, "to": "rejected" }), &cwd, &m).is_err());
        assert!(act(&json!({ "what": "crew_item_move", "crew": cid, "item": 1, "to": "rejected", "force": true }), &cwd, &m).is_ok());

        // 3. Pause toggle by name & crew_robot_now unpauses and clears hourly cap.
        act(&json!({ "what": "crew_robot_pause", "crew": cid, "robot": "Scout" }), &cwd, &m).unwrap();
        assert!(load(&cid).unwrap().robot(&scout_id).unwrap().paused);
        change(&cid, |st| {
            st.status.entry(scout_id.clone()).or_default().recent = vec![now(); MAX_TURNS_AN_HOUR];
            Ok(())
        }).unwrap();
        act(&json!({ "what": "crew_robot_now", "crew": cid, "robot": scout_id }), &cwd, &m).unwrap();
        let after_now = load(&cid).unwrap();
        assert!(!after_now.robot(&scout_id).unwrap().paused);
        assert!(after_now.status[&scout_id].recent.is_empty());

        // 4. Live step sidecar JSON & plain-text fallback.
        std::fs::write(step_file(&cid, &scout_id), r#"{"step":"Searching agencies","tool":"Search","steps":4}"#).unwrap();
        let info = read_live_step_info(&cid, &scout_id).unwrap();
        assert_eq!((info.step.as_str(), info.tool.as_str(), info.steps), ("Searching agencies", "Search", 4));
        std::fs::write(step_file(&cid, &scout_id), "Legacy plain step").unwrap();
        let legacy = read_live_step_info(&cid, &scout_id).unwrap();
        assert_eq!(legacy.step, "Legacy plain step");

        // 5. Redefine preserves renamed robot via id and cleans removed robot holds & step files.
        change(&cid, |st| {
            st.items[0].stage = "found".to_string();
            st.take(&checker_id, 1, now())?;
            Ok(())
        }).unwrap();
        std::fs::write(step_file(&cid, &checker_id), "Working").unwrap();
        let mut edited_spec = spec();
        edited_spec.robots[0].id = Some(scout_id.clone());
        edited_spec.robots[0].name = "Pathfinder".to_string();
        edited_spec.robots[0].look = "cybercat".to_string();
        edited_spec.robots.remove(1); // remove Checker
        edited_spec.robots[1].takes = Some("found".to_string()); // Writer takes from found instead of verified
        edited_spec.stages[1].needs_ok = false; // verified has no taker now
        redefine(&cid, &edited_spec).unwrap();
        let redef = load(&cid).unwrap();
        assert_eq!(redef.crew.robots[0].id, scout_id, "renamed robot kept its id");
        assert_eq!(redef.crew.robots[0].look, "cybercat");
        assert!(redef.items[0].hold.is_none(), "removed robot hold was released");
        assert!(!step_file(&cid, &checker_id).exists(), "removed robot step sidecar was cleaned");

        // 6. crew_ask tell accepts "all" and rejects too-short text.
        assert!(crew_ask(&json!({ "action": "tell", "crew": "Leads", "robot": "all", "text": "Stay concise." }), &cwd, &m).is_ok());
        assert!(crew_ask(&json!({ "action": "tell", "crew": "Leads", "robot": "all", "text": "hi" }), &cwd, &m).is_err());

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&cwd.parent().unwrap());
    }

    #[test]
    fn crew_picks_subscription_models_and_applies_cli_board_blocks() {
        let dir = std::env::temp_dir().join(format!("lscode-crew-sub-{}", uuid::Uuid::new_v4().simple()));
        let cwd = dir.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));

        let models: Vec<ModelInfo> = serde_json::from_value(json!([
            { "id": "cloud/fast", "name": "Cloud Fast", "capabilities": { "tools": true } },
            { "id": "sub:antigravity/claude-opus-4-6", "name": "Claude Opus 4.6", "subscription": "Antigravity · Google AI", "capabilities": { "tools": true, "vision": true, "reasoning": true } },
            { "id": "sub:kimi/kimi-for-coding", "name": "Kimi for Coding", "subscription": "Kimi Code", "capabilities": { "tools": true, "video": true } }
        ]))
        .unwrap();

        assert_eq!(pick_model(&models, "sub:antigravity/claude-opus-4-6").unwrap().as_deref(), Some("sub:antigravity/claude-opus-4-6"));
        assert_eq!(pick_model(&models, "Kimi for Coding").unwrap().as_deref(), Some("sub:kimi/kimi-for-coding"));
        assert_eq!(pick_model(&models, "default").unwrap(), None);

        let created = create(&spec(), &cwd).unwrap();
        let cid = created.crew.id.clone();
        let scout_id = created.crew.robots[0].id.clone();
        let checker_id = created.crew.robots[1].id.clone();

        let msg = act(&json!({ "what": "crew_robot_model", "crew": cid, "robot": scout_id, "model": "sub:antigravity/claude-opus-4-6" }), &cwd, &models).unwrap();
        assert!(msg.contains("Claude Opus 4.6"), "{msg}");
        assert_eq!(load(&cid).unwrap().robot(&scout_id).unwrap().model.as_deref(), Some("sub:antigravity/claude-opus-4-6"));

        // Verify CLI subscription board bridge prompt + <lscode_board> block execution.
        let seat = Seat { crew: cid.clone(), robot: scout_id.clone() };
        let bridge = cli_board_bridge_prompt(&seat, PermissionMode::Ask);
        assert!(bridge.contains("<lscode_board>"));
        assert!(!bridge.contains("_crew-board"), "look mode should not suggest shell bridge");
        let full_bridge = cli_board_bridge_prompt(&seat, PermissionMode::Full);
        assert!(full_bridge.contains("_crew-board"), "full mode should include CLI bridge hint");

        let reply = "Found one strong lead and saved notes.\n\
<lscode_board>{\"action\":\"add\",\"title\":\"Northwind Labs\",\"key\":\"northwind.dev\",\"fields\":{\"url\":\"https://northwind.dev\"},\"note\":\"Matches criteria\"}</lscode_board>\n\
<lscode_board>```json\n[{\"action\":\"notebook\",\"text\":\"Checked batch 1\"}]\n```</lscode_board>\n\
Ready for Checker.";
        let (cleaned, applied) = apply_board_blocks(&seat, reply);
        assert_eq!(applied.len(), 2);
        assert!(applied.iter().all(|(_, out)| out.ok), "{applied:?}");
        assert!(!cleaned.contains("<lscode_board>"));
        assert!(cleaned.contains("Found one strong lead"));
        assert!(cleaned.contains("Ready for Checker."));

        let after = load(&cid).unwrap();
        assert_eq!(after.items.len(), 1);
        assert_eq!(after.items[0].title, "Northwind Labs");
        assert_eq!(after.items[0].stage, "found");
        assert_eq!(after.status[&scout_id].notebook, "Checked batch 1");

        // Checker moves the item via <lscode_board> after claiming it.
        change(&cid, |s| {
            s.take(&checker_id, 1, now())?;
            Ok(())
        }).unwrap();
        let checker_seat = Seat { crew: cid.clone(), robot: checker_id };
        let (c_clean, c_applied) = apply_board_blocks(
            &checker_seat,
            "Verified domain.\n<lscode_board>{\"action\":\"move\",\"item\":1,\"to\":\"verified\",\"note\":\"Active site\"}</lscode_board>",
        );
        assert_eq!(c_applied.len(), 1);
        assert!(c_applied[0].1.ok);
        assert_eq!(c_clean, "Verified domain.");
        assert_eq!(load(&cid).unwrap().items[0].stage, "verified");

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_board_json_is_mended_only_where_it_is_safe() {
        // Strict JSON (RFC 8259) is left exactly as it is.
        assert_eq!(sanitize_board_json(r#"{"a":"x\ny","b":[1,2]}"#), r#"{"a":"x\ny","b":[1,2]}"#);
        // A raw line break or tab inside a string becomes an escape; CRLF and a lone CR become one \n.
        assert_eq!(sanitize_board_json("{\"t\":\"a\r\nb\rc\nd\te\"}"), r#"{"t":"a\nb\nc\nd\te"}"#);
        // Escapes are kept exactly: \" does not end the string, and \\ before " does.
        assert_eq!(sanitize_board_json("{\"t\":\"say \\\"hi\\\"\nC:\\\\\",}"), r#"{"t":"say \"hi\"\nC:\\"}"#);
        // One trailing comma before } or ] is dropped; one inside a string, or a doubled one, is not.
        assert_eq!(sanitize_board_json("[{\"t\":\",}\"},\n]"), "[{\"t\":\",}\"}\n]");
        assert_eq!(sanitize_board_json("[1,,]"), "[1,]");
        // Whitespace between values is not touched.
        assert_eq!(sanitize_board_json("{\n\t\"a\": 1,\n}"), "{\n\t\"a\": 1\n}");
        // Any other control character is left for the parser to refuse.
        assert!(sanitize_board_json("{\"t\":\"a\u{0}b\"}").contains('\u{0}'));
        assert!(parse_board_json("{\"t\":\"a\u{0}b\"}").is_err());

        // Strict first; the mended text is parsed only when that fails, and a block that cannot be
        // mended reports the strict error, which points into what was sent.
        assert_eq!(parse_board_json("{\"t\":\"a\nb\",}").unwrap(), json!({ "t": "a\nb" }));
        let err = parse_board_json("{\"t\":\"a\nb\" \"u\"}").unwrap_err().to_string();
        assert!(err.contains("control character"), "{err}");

        for fenced in ["```json\n{\"a\":1}\n```", "```JSON\n{\"a\":1}\n```", "```jsonc\n{\"a\":1}\n```", "```\n{\"a\":1}\n```", "```json {\"a\":1}```", "```{\"a\":1}```", "```json\n{\"a\":1}"] {
            assert_eq!(strip_board_fence(fenced), "{\"a\":1}", "{fenced}");
        }
        assert_eq!(strip_board_fence("{\"a\":1}"), "{\"a\":1}");
        assert!(looks_like_board_block(" \n{\"a\":1}") && looks_like_board_block("[") && looks_like_board_block("```json"));
        assert!(!looks_like_board_block("` block") && !looks_like_board_block("") && !looks_like_board_block("\"text\""));
    }

    #[test]
    fn cli_board_blocks_are_mended_or_reported_but_never_dropped() {
        let cwd = home("board-blocks");
        let created = create(&spec(), &cwd).unwrap();
        let cid = created.crew.id.clone();
        let scout = Seat { crew: cid.clone(), robot: created.crew.robots[0].id.clone() };
        let mine = || load(&cid).unwrap().status[&scout.robot].clone();
        let failed = |done: &[(String, ToolOutput)]| done.iter().filter(|(s, out)| !out.ok && s == "Board block not run").count();

        // (A) A raw line break inside a JSON string: mended and run, and the block leaves the summary.
        let (clean, done) = apply_board_blocks(&scout, "Saved my notes.\n<lscode_board>{\"action\":\"notebook\",\"text\":\"TURN 2 covered X.\nNEXT: Y.\"}</lscode_board>");
        assert_eq!((done.len(), done[0].1.ok), (1, true), "{done:?}");
        assert_eq!(clean, "Saved my notes.");
        assert_eq!(mine().notebook, "TURN 2 covered X.\nNEXT: Y.");

        // (B) A trailing comma before the closing brace.
        let (clean, done) = apply_board_blocks(&scout, "<lscode_board>{\"action\":\"status\",\"text\":\"Checking batch 2\",}</lscode_board>");
        assert_eq!((done.len(), done[0].1.ok, clean.as_str()), (1, true, ""), "{done:?}");
        assert_eq!(mine().doing, "Checking batch 2");

        // (C) A valid add next to a notebook with a raw line break (CRLF this time): both run.
        let (clean, done) = apply_board_blocks(&scout, "Added one.\n<lscode_board>{\"action\":\"add\",\"title\":\"Contoso\",\"key\":\"contoso.dev\"}</lscode_board>\n<lscode_board>{\"action\":\"notebook\",\"text\":\"TURN 3 covered Z.\r\nNEXT: W.\"}</lscode_board>");
        assert_eq!(done.len(), 2, "{done:?}");
        assert!(done.iter().all(|(_, out)| out.ok), "{done:?}");
        assert_eq!(clean, "Added one.");
        assert_eq!(load(&cid).unwrap().items.iter().filter(|i| i.title == "Contoso").count(), 1);
        assert_eq!(mine().notebook, "TURN 3 covered Z.\nNEXT: W.");

        // (D) The tag named in prose (in backticks) stays as text and does not swallow the real block.
        let prose = "I put the action in a `<lscode_board>` block, written with angle brackets.";
        let (clean, done) = apply_board_blocks(&scout, &format!("{prose}\n<lscode_board>{{\"action\":\"status\",\"text\":\"Checking batch 3\"}}</lscode_board>\nDone."));
        assert_eq!((done.len(), done[0].1.ok), (1, true), "{done:?}");
        assert_eq!(clean, format!("{prose}\n\nDone."));
        assert_eq!(mine().doing, "Checking batch 3");
        let named = "Wrap each action in `<lscode_board>` and `</lscode_board>` tags.";
        let (clean, done) = apply_board_blocks(&scout, named);
        assert!(done.is_empty(), "{done:?}");
        assert_eq!(clean, named);
        // A block whose own text names the open tag still runs, as it did before.
        for note in ["Put each action in <lscode_board> blocks.", "Write <lscode_board>{...} for each action."] {
            let (clean, done) = apply_board_blocks(&scout, &format!("<lscode_board>{}</lscode_board>", json!({ "action": "notebook", "text": note })));
            assert_eq!((done.len(), done[0].1.ok, clean.as_str()), (1, true, ""), "{done:?}");
            assert_eq!(mine().notebook, note);
        }
        // One whose text holds the closing tag cannot be told from a cut-off block: it is reported, never dropped.
        let cut = format!("<lscode_board>{}</lscode_board>", json!({ "action": "notebook", "text": "Close each block with </lscode_board>." }));
        let (clean, done) = apply_board_blocks(&scout, &cut);
        assert_eq!((done.len(), failed(&done)), (1, 1), "{done:?}");
        assert!(done[0].1.content.contains("while parsing a string"), "{done:?}");
        assert_eq!(clean, cut);
        assert_eq!(mine().notebook, "Write <lscode_board>{...} for each action.");

        // JSON that cannot be mended is not run: a failed step says why, and the block stays in the summary.
        let broken = "<lscode_board>{\"action\":\"notebook\",\"text\":\"He said \"hi\" today\"}</lscode_board>";
        let (clean, done) = apply_board_blocks(&scout, &format!("Notes below.\n{broken}\nBye."));
        assert_eq!((done.len(), failed(&done)), (1, 1), "{done:?}");
        let why = &done[0].1.content;
        assert!(why.starts_with("Board block not run: ") && why.contains("at line 1 column"), "{why}");
        assert!(why.ends_with("Send strict JSON on one line; write line breaks as \\n."), "{why}");
        assert_eq!(clean, format!("Notes below.\n{broken}\nBye."));
        assert_eq!(mine().notebook, "Write <lscode_board>{...} for each action.", "a block that was not run changes nothing");
        // A NUL inside a string is not mended either.
        let (_, done) = apply_board_blocks(&scout, "<lscode_board>{\"action\":\"status\",\"text\":\"a\u{0}b\"}</lscode_board>");
        assert_eq!((done.len(), failed(&done)), (1, 1), "{done:?}");
        assert!(done[0].1.content.contains("control character"), "{done:?}");

        // An open tag whose closing tag is missing is reported, and the next block still runs.
        let open = "<lscode_board>{\"action\":\"status\",\"text\":\"never closed\"}";
        let (clean, done) = apply_board_blocks(&scout, &format!("{open}\n<lscode_board>{{\"action\":\"status\",\"text\":\"Checking batch 4\"}}</lscode_board>"));
        assert_eq!((done.len(), failed(&done)), (2, 1), "{done:?}");
        assert!(done[0].1.content.contains("no closing </lscode_board> tag") && done[1].1.ok, "{done:?}");
        assert_eq!(clean, open);
        assert_eq!(mine().doing, "Checking batch 4");

        // A fence with an upper-case tag.
        let (clean, done) = apply_board_blocks(&scout, "<lscode_board>```JSON\n{\"action\":\"status\",\"text\":\"Fenced\"}\n```</lscode_board>");
        assert_eq!((done.len(), done[0].1.ok, clean.as_str()), (1, true, ""), "{done:?}");
        assert_eq!(mine().doing, "Fenced");

        // What is not an action object is reported: a fenced string, an empty list, a number in a list.
        let text_block = "<lscode_board>```json\n\"just text\"\n```</lscode_board>";
        let (clean, done) = apply_board_blocks(&scout, text_block);
        assert_eq!((done.len(), failed(&done)), (1, 1), "{done:?}");
        assert!(done[0].1.content.contains("it holds text, not an action object"), "{done:?}");
        assert_eq!(clean, text_block);
        let (clean, done) = apply_board_blocks(&scout, "<lscode_board>[]</lscode_board>");
        assert_eq!((done.len(), failed(&done), clean.as_str()), (1, 1, "<lscode_board>[]</lscode_board>"), "{done:?}");
        let (clean, done) = apply_board_blocks(&scout, "<lscode_board>[{\"action\":\"status\",\"text\":\"From a list\"}, 7]</lscode_board>");
        assert_eq!((done.len(), failed(&done)), (2, 1), "{done:?}");
        assert!(done[0].1.ok && done[1].1.content.contains("item 2 of the list is a number"), "{done:?}");
        assert_eq!(clean, "", "a block in which something ran leaves the summary");
        assert_eq!(mine().doing, "From a list");

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(cwd.parent().unwrap());
    }

    #[test]
    fn starting_crew_never_races_with_all_settled() {
        let cwd = home("start-race");
        let crew = create(&spec(), &cwd).unwrap().crew;
        keep_switches();
        for _ in 0..25 {
            set_on(&crew.id, false, Who::User).unwrap();
            let settled_off = all_settled();
            assert!(!settled_off.iter().find(|s| s.crew.id == crew.id).unwrap().crew.on);
            set_on(&crew.id, true, Who::User).unwrap();
            let settled_on = all_settled();
            let cur = settled_on.iter().find(|s| s.crew.id == crew.id).unwrap();
            assert!(cur.crew.on, "crew must stay on right after set_on(true)");
            assert!(
                !cur.feed.iter().any(|l| l.text.contains("A start that did not come")),
                "legitimate start must never be undone: {:?}",
                cur.feed
            );
        }
    }
}
