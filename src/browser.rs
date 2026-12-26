//! LS Code's hands in a real browser: the user's own Chrome, with the sites they are signed in to.
//!
//! How it reaches the browser. Chrome (144 and later) has a switch at chrome://inspect/#remote-debugging,
//! "Allow remote debugging for this browser instance". With it on, a program on the same computer
//! may ask to connect, and Chrome shows the user an Allow box each time. LS Code connects that way,
//! straight to the browser over one local connection: no extension, no helper program, nothing
//! downloaded. For a browser without that switch (or a user who would rather keep their own browser
//! out of it) LS Code starts a browser window of its own, with its own profile that keeps its logins.
//!
//! Why it is fast. The slow part of browser work is never the browser: reading a page or clicking
//! takes a few thousandths of a second. It is the model reading what comes back. So what comes back
//! is kept small:
//!
//!   - a page is read as the list of things a person can act on, each with a number, plus the
//!     headings and messages around them: about a thousand tokens for a page whose full tree is
//!     ten to twenty times that;
//!   - a number keeps meaning the same thing for as long as that thing is on the page, so the
//!     model never has to read a page again just to act on it;
//!   - after an action only what changed is sent, not the page again;
//!   - several steps travel in one call, and each waits for the page to settle by watching it,
//!     not by sleeping.
//!
//! Why it does not get in the user's way. Everything happens through the connection, never through
//! the mouse or keyboard of the computer. LS Code works in tabs it opened itself, in the
//! background, and never brings one to the front, so the user can keep using their browser and
//! every other program. A tab of the user's own is only touched when they said so.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::browser_js::{LIB, POINTER};

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a page may take to load before LS Code reads it as it is.
const LOAD_LIMIT: Duration = Duration::from_secs(15);
/// How long LS Code waits, after an action, for the page to stop changing.
const SETTLE_LIMIT: Duration = Duration::from_millis(2500);
/// A page counts as settled when nothing in it has changed for this long (in thousandths of a
/// second) and no request the action set off is still on its way.
const QUIET: u64 = 120;
const KEPT: usize = 200;
/// The page in Chrome that has the switch.
/// How many tabs of its own LS Code keeps open while it works. Past this the one it has not been
/// in for longest is closed, so a long piece of work never leaves a row of tabs behind it.
pub const MAX_OWN_TABS: usize = 8;

pub const SWITCH_PAGE: &str = "chrome://inspect/#remote-debugging";

/// What LS Code did to help the user reach that page.
#[derive(Default, Clone, Copy)]
pub struct SwitchHelp {
    /// The page's address is on the clipboard.
    pub copied: bool,
    /// Chrome was not running and has been started.
    pub started: bool,
}

impl SwitchHelp {
    /// What to tell the user, after "In Chrome, open <address>".
    pub fn words(&self) -> &'static str {
        match (self.copied, self.started) {
            (true, true) => " (LS Code has started Chrome and copied this address: click Chrome's address bar, press Ctrl+V, then Enter)",
            (true, false) => " (LS Code has copied this address: click Chrome's address bar, press Ctrl+V, then Enter)",
            (false, _) => " (type it into the address bar)",
        }
    }
}

/// A browser that has the switch on and is listening: its name and where to connect.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub browser: String,
    pub ws: String,
}

/// The folders where browsers keep their profile, and with it the file that says where they listen.
fn profile_dirs() -> Vec<(&'static str, PathBuf)> {
    // A browser whose profile lives somewhere else (a portable copy, a second profile folder) can be named.
    if let Some(dir) = std::env::var_os("LSCODE_BROWSER_PROFILE").filter(|d| !d.is_empty()) {
        return vec![("Chrome", PathBuf::from(dir))];
    }
    let mut out = Vec::new();
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            for (name, tail) in [("Chrome", "Google\\Chrome\\User Data"), ("Chrome Beta", "Google\\Chrome Beta\\User Data"), ("Edge", "Microsoft\\Edge\\User Data"), ("Brave", "BraveSoftware\\Brave-Browser\\User Data"), ("Chromium", "Chromium\\User Data")] {
                out.push((name, local.join(tail)));
            }
        }
    } else if let Some(home) = dirs::home_dir() {
        if cfg!(target_os = "macos") {
            let base = home.join("Library/Application Support");
            for (name, tail) in [("Chrome", "Google/Chrome"), ("Chrome Beta", "Google/Chrome Beta"), ("Edge", "Microsoft Edge"), ("Brave", "BraveSoftware/Brave-Browser"), ("Chromium", "Chromium")] {
                out.push((name, base.join(tail)));
            }
        } else {
            let base = home.join(".config");
            for (name, tail) in [("Chrome", "google-chrome"), ("Chrome Beta", "google-chrome-beta"), ("Edge", "microsoft-edge"), ("Brave", "BraveSoftware/Brave-Browser"), ("Chromium", "chromium")] {
                out.push((name, base.join(tail)));
            }
        }
    }
    out
}

/// Reads a browser's "DevToolsActivePort" file: the port on the first line, the path on the second.
pub fn parse_port_file(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    let path = lines.next()?;
    (path.starts_with("/devtools/") && path.len() < 200 && !path.contains(char::is_whitespace)).then(|| format!("ws://127.0.0.1:{port}{path}"))
}

/// Whether something is listening where the file says. A browser that was closed leaves its file behind.
async fn listening(ws: &str) -> bool {
    let Some(host) = ws.strip_prefix("ws://").and_then(|r| r.split('/').next()) else { return false };
    matches!(tokio::time::timeout(Duration::from_millis(600), tokio::net::TcpStream::connect(host)).await, Ok(Ok(_)))
}

/// The user's own browsers that are running with the switch on, Chrome first.
pub async fn running() -> Vec<Endpoint> {
    let mut out = Vec::new();
    for (name, dir) in profile_dirs() {
        if let Some(ws) = std::fs::read_to_string(dir.join("DevToolsActivePort")).ok().and_then(|t| parse_port_file(&t)) {
            if listening(&ws).await {
                out.push(Endpoint { browser: name.to_string(), ws });
            }
        }
    }
    out
}

/// Ties a program LS Code started to LS Code itself: when LS Code ends, however it ends, Windows
/// ends that program too. Without this a browser window of LS Code's own would be left open
/// behind it when LS Code is closed or stopped.
#[cfg(windows)]
mod tie {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    }

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;

    pub fn to_this_program(process: *mut c_void) {
        // SAFETY: plain calls into Windows with a zeroed structure of the documented layout. The
        // job's handle is never closed on purpose: Windows closes it when this program ends, and
        // that is the moment the started program is to end.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return;
            }
            let mut limits: ExtendedLimits = std::mem::zeroed();
            limits.basic.limit_flags = KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, &limits as *const ExtendedLimits as *const c_void, std::mem::size_of::<ExtendedLimits>() as u32) != 0 {
                AssignProcessToJobObject(job, process);
            }
        }
    }
}

/// On Windows: what a browser's windows are showing. A browser window's title is the title of the
/// tab it shows, then the browser's name, so the titles of a browser's windows say which tabs a
/// person can be looking at. A minimized window shows nothing and is left out.
#[cfg(windows)]
mod on_screen {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(each: unsafe extern "system" fn(*mut c_void, isize) -> i32, with: isize) -> i32;
        fn IsWindowVisible(window: *mut c_void) -> i32;
        fn IsIconic(window: *mut c_void) -> i32;
        fn GetWindowTextW(window: *mut c_void, text: *mut u16, room: i32) -> i32;
        fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
    }

    struct Found {
        process: u32,
        titles: Vec<String>,
    }

    unsafe extern "system" fn each(window: *mut c_void, with: isize) -> i32 {
        // SAFETY: `with` is the address of the `Found` in `titles` below, which outlives the call
        // that hands it here; the other calls only read about a window Windows just named.
        unsafe {
            let found = &mut *(with as *mut Found);
            let mut process = 0u32;
            GetWindowThreadProcessId(window, &mut process);
            if process == found.process && IsWindowVisible(window) != 0 && IsIconic(window) == 0 {
                let mut text = [0u16; 1024];
                let n = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32);
                if n > 0 {
                    found.titles.push(String::from_utf16_lossy(&text[..n as usize]));
                }
            }
        }
        1
    }

    /// The titles of the windows a program has on the screen.
    pub fn titles(process: u32) -> Vec<String> {
        let mut found = Found { process, titles: Vec::new() };
        // SAFETY: `each` is called only during this call, with the address given here.
        unsafe { EnumWindows(each, &mut found as *mut Found as isize) };
        found.titles
    }
}

/// Whether a browser window with this title is showing the tab with that title. The window's
/// title is the tab's, then " - " and the browser's name (in Edge the profile's name comes
/// between). Marks that only say which way text runs, and runs of spaces, are not compared.
pub fn window_shows(window: &str, tab: &str) -> bool {
    let tidy = |s: &str| s.chars().filter(|c| !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let (window, tab) = (tidy(window), tidy(tab));
    if tab.is_empty() {
        return false;
    }
    // A very long title may reach here cut short: its first part is what is compared.
    if tab.chars().count() > 400 {
        let head: String = tab.chars().take(400).collect();
        return window.starts_with(&head);
    }
    window == tab || window.strip_prefix(tab.as_str()).is_some_and(|rest| rest.starts_with(" - ") || rest.starts_with(" \u{2013} ") || rest.starts_with(" \u{2014} "))
}

/// Where LS Code's own browser keeps its profile.
pub fn own_profile() -> PathBuf {
    crate::settings::home_dir().join("browser")
}

/// Starts (or finds, if it is already open) LS Code's own browser window. Its profile is kept, so a
/// site the user signed in to there stays signed in.
pub async fn start_own() -> Result<(Endpoint, Option<tokio::process::Child>), String> {
    let dir = own_profile();
    let port_file = dir.join("DevToolsActivePort");
    if let Some(ws) = std::fs::read_to_string(&port_file).ok().and_then(|t| parse_port_file(&t)) {
        if listening(&ws).await {
            return Ok((Endpoint { browser: "LS Code's browser".to_string(), ws }, None));
        }
    }
    let exe = crate::design_render::find_browser().ok_or("No Chrome, Edge, Brave or Chromium was found on this computer. Install one of them, or set LSCODE_BROWSER to the browser's program file.")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let _ = std::fs::remove_file(&port_file);
    let mut cmd = tokio::process::Command::new(&exe);
    // LS Code ends this browser itself when its work is over, which the browser takes for a crash:
    // the next start is told not to offer to "restore pages" over the window the robots are watched in.
    cmd.arg("--remote-debugging-port=0").arg(format!("--user-data-dir={}", dir.display())).args(["--no-first-run", "--no-default-browser-check", "--hide-crash-restore-bubble", "--window-size=1280,860", "about:blank"]);
    if std::env::var_os("LSCODE_BROWSER_HEADLESS").is_some() {
        cmd.arg("--headless=new");
    }
    if crate::design_render::sandbox_off() {
        cmd.arg("--no-sandbox");
    }
    // What the browser prints is read for as long as it runs (a pipe nobody reads would stop it once
    // full), and its last part is kept, so a browser that does not start can say why.
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    #[cfg(windows)]
    if let Some(handle) = child.raw_handle() {
        tie::to_this_program(handle as *mut std::ffi::c_void);
    }
    let said = Arc::new(Mutex::new(String::new()));
    if let Some(mut out) = child.stderr.take() {
        let said = said.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 4096];
            loop {
                match out.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => keep_tail(&mut said.lock().unwrap_or_else(|e| e.into_inner()), &String::from_utf8_lossy(&buf[..n])),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
    }
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(20) {
        if let Some(ws) = std::fs::read_to_string(&port_file).ok().and_then(|t| parse_port_file(&t)) {
            if listening(&ws).await {
                return Ok((Endpoint { browser: "LS Code's browser".to_string(), ws }, Some(child)));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ended = child.try_wait().ok().flatten().map(|status| status.to_string());
    let said = said.lock().map(|s| s.clone()).unwrap_or_default();
    Err(not_ready(ended.as_deref(), &said))
}

/// How much of what the browser prints is kept: the end, which is where a browser that quits says why.
const KEEP_SAID: usize = 4000;

/// Adds what the browser printed to what is kept, and drops the oldest part past `KEEP_SAID` bytes
/// (cut where a character starts).
fn keep_tail(kept: &mut String, more: &str) {
    kept.push_str(more);
    if kept.len() > KEEP_SAID {
        let mut cut = kept.len() - KEEP_SAID;
        while !kept.is_char_boundary(cut) {
            cut += 1;
        }
        kept.drain(..cut);
    }
}

/// What the user is told when the browser did not get ready: whether it stopped, and the last lines
/// it printed, which usually say why (a user it will not run as, a missing library, a profile in use).
fn not_ready(ended: Option<&str>, said: &str) -> String {
    let mut text = "The browser was started but did not get ready in 20 seconds.".to_string();
    if let Some(status) = ended {
        text.push_str(&format!(" It stopped ({status})."));
    }
    let lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if !lines.is_empty() {
        let last = lines[lines.len().saturating_sub(4)..].join(" / ");
        let mut from = last.len().saturating_sub(800);
        while !last.is_char_boundary(from) {
            from += 1;
        }
        text.push_str(&format!(" What it printed last: {}", &last[from..]));
    }
    text
}

/// Where the extensions shop is, opened when the user sets the browser up.
pub const EXTENSIONS_SHOP: &str = "https://chromewebstore.google.com/";

/// Opens LS Code's own browser for the user, to set it up by hand: add extensions, sign in to
/// sites, change the browser's settings. All of that is kept in the browser's profile, so every
/// AI that works in this browser afterwards finds it as it was left: the same extensions, already
/// signed in. If the browser is open already, the address opens as a new tab in it.
///
/// The window is the user's: it is not closed when LS Code ends. It is started ready for the AI
/// to connect to, so a task that begins while it is open works in it instead of failing to start
/// a second browser on the same profile.
pub fn open_for_setup(url: &str) -> Result<(), String> {
    let url = url.trim();
    let url = if url.is_empty() { EXTENSIONS_SHOP } else { url };
    if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("chrome://") || url == "about:blank") {
        return Err("Give a web address that starts with https://.".to_string());
    }
    let exe = crate::design_render::find_browser().ok_or("No Chrome, Edge, Brave or Chromium was found on this computer. Install one of them, or set LSCODE_BROWSER to the browser's program file.")?;
    let dir = own_profile();
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--remote-debugging-port=0").arg(format!("--user-data-dir={}", dir.display())).args(["--no-first-run", "--no-default-browser-check", "--hide-crash-restore-bubble", "--window-size=1280,860"]);
    if std::env::var_os("LSCODE_BROWSER_HEADLESS").is_some() {
        cmd.arg("--headless=new");
    }
    if crate::design_render::sandbox_off() {
        cmd.arg("--no-sandbox");
    }
    cmd.arg(url);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| format!("could not start {}: {e}", exe.display()))
}

/// The extensions added to LS Code's own browser, by name, read from its profile.
pub fn own_extensions() -> Vec<String> {
    extensions_in(&own_profile())
}

fn extensions_in(profile: &std::path::Path) -> Vec<String> {
    // Two that some browsers put into every new profile by themselves.
    const BUILT_IN: [&str; 2] = ["nmmhkkegccagdldgiimedpiccmgmieda", "ghbmnnjooekpmoecnnnilnnbdlolhkhi"];
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok());
    let mut names = Vec::new();
    let Ok(ids) = std::fs::read_dir(profile.join("Default").join("Extensions")) else { return names };
    for id in ids.flatten() {
        let id_name = id.file_name().to_string_lossy().to_string();
        if BUILT_IN.contains(&id_name.as_str()) {
            continue;
        }
        // One folder per version; the newest is the one in use.
        let Some(version) = std::fs::read_dir(id.path()).ok().and_then(|v| v.flatten().map(|e| e.path()).filter(|p| p.join("manifest.json").is_file()).max()) else { continue };
        let Some(manifest) = read(version.join("manifest.json")) else { continue };
        let mut name = manifest["name"].as_str().unwrap_or("").trim().to_string();
        // A name may be a key into the extension's own translations.
        if let Some(key) = name.strip_prefix("__MSG_").and_then(|k| k.strip_suffix("__")).map(str::to_string) {
            let locale = manifest["default_locale"].as_str().unwrap_or("en");
            name = read(version.join("_locales").join(locale).join("messages.json"))
                .and_then(|v| v.as_object().and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(&key)).and_then(|(_, v)| v["message"].as_str().map(|m| m.trim().to_string()))))
                .unwrap_or_default();
        }
        names.push(if name.is_empty() { id_name } else { name });
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The browser the robots (and `browser_own` sessions) share. It is held by the program, not by
/// any one session, so it stays open while any robot or user session is still using it.
static SHARED: tokio::sync::Mutex<Option<tokio::process::Child>> = tokio::sync::Mutex::const_new(None);
/// Active `Browser` handles connected to LS Code's own shared browser (`own && child.is_none()`).
static OWN_USERS: AtomicUsize = AtomicUsize::new(0);

/// LS Code's own browser window for a robot or `browser_own` session: started once, found again by
/// every session after that. Each session connects for itself and works in tabs of its own, so they
/// do not get in each other's way; signed-in sites are shared, because it is one browser with one profile.
pub async fn start_shared() -> Result<Endpoint, String> {
    // One at a time: two sessions starting together must not both launch a browser on one profile.
    let mut held = SHARED.lock().await;
    let (endpoint, child) = start_own().await?;
    if child.is_some() {
        *held = child;
    }
    Ok(endpoint)
}

/// Closes the shared browser, if this program started it and no session is still using it.
pub async fn close_shared() {
    if OWN_USERS.load(Ordering::SeqCst) > 0 {
        return;
    }
    let mut held = SHARED.lock().await;
    if OWN_USERS.load(Ordering::SeqCst) > 0 {
        return;
    }
    if let Some(mut child) = held.take() {
        let _ = child.start_kill();
        // The robots' windows went with it.
        *HOMES.lock().unwrap() = None;
    }
}

/// What happened in the browser by itself while LS Code was not looking: a box the page put up, a
/// tab it opened, what it wrote to its console, requests that failed.
#[derive(Default)]
struct Seen {
    /// Per tab session: boxes that came up and how they were answered.
    dialogs: HashMap<String, Vec<String>>,
    /// Tabs opened from one of ours: (the new tab, the tab that opened it).
    opened: Vec<(String, String)>,
    closed: Vec<String>,
    console: HashMap<String, VecDeque<String>>,
    network: HashMap<String, VecDeque<String>>,
    /// Requests still on their way, so a failure can be reported with its address.
    requests: HashMap<String, String>,
    /// Requests for data or for a page that have not been answered yet: which tab, and since when.
    /// An action is not over while one it set off is still out.
    inflight: HashMap<String, (String, Instant)>,
}

struct Conn {
    out: tokio::sync::Mutex<SplitSink<Socket, Message>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    next: AtomicU64,
    seen: Mutex<Seen>,
    alive: AtomicBool,
    target_notify: Notify,
}

fn keep(list: &mut VecDeque<String>, line: String) {
    if list.len() >= KEPT {
        list.pop_front();
    }
    list.push_back(line);
}

fn clip(s: &str, n: usize) -> String {
    crate::tools::clip(s, n)
}

/// The last `n` characters of a long text, after "...": a path keeps its file name.
fn clip_start(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n { s.to_string() } else { format!("...{}", s.chars().skip(count - n).collect::<String>()) }
}

impl Conn {
    async fn send_raw(&self, id: u64, method: &str, params: Value, session: Option<&str>) -> Result<(), String> {
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.out.lock().await.send(Message::text(msg.to_string())).await.map_err(|_| "The connection to the browser was lost.".to_string())
    }

    async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value, String> {
        self.call_within(method, params, session, CALL_TIMEOUT).await
    }

    /// A call that is given up on after `limit`, for the few the browser may never answer.
    async fn call_within(&self, method: &str, params: Value, session: Option<&str>, limit: Duration) -> Result<Value, String> {
        if !self.alive.load(Ordering::Relaxed) {
            return Err("The connection to the browser was lost.".to_string());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if let Err(e) = self.send_raw(id, method, params, session).await {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(limit, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("The connection to the browser was lost.".to_string()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("The browser did not answer in {} seconds ({method}).", limit.as_secs()))
            }
        }
    }

    /// Takes in one thing the browser reported by itself.
    fn note(self: &Arc<Self>, method: &str, params: &Value, session: Option<&str>) {
        let s = session.unwrap_or("").to_string();
        let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match method {
            // A box put up by the page stops everything in it until it is answered, so it is answered
            // at once and the model is told what it said. A question to type into is cancelled.
            "Page.javascriptDialogOpening" => {
                let kind = text(params, "type");
                let accept = kind != "prompt";
                let said = clip(&text(params, "message"), 300);
                let how = match (kind.as_str(), accept) {
                    ("alert", _) => "closed",
                    ("beforeunload", _) => "answered: leave the page",
                    (_, true) => "answered OK",
                    _ => "cancelled",
                };
                self.seen.lock().unwrap().dialogs.entry(s.clone()).or_default().push(format!("The page showed {} {kind} box saying {said:?}; it was {how}.", if kind == "alert" { "an" } else { "a" }));
                let me = self.clone();
                tokio::spawn(async move {
                    let id = me.next.fetch_add(1, Ordering::Relaxed);
                    let _ = me.send_raw(id, "Page.handleJavaScriptDialog", json!({ "accept": accept }), Some(&s)).await;
                });
            }
            "Target.targetCreated" => {
                let info = &params["targetInfo"];
                if info["type"] == "page" {
                    if let Some(opener) = info.get("openerId").and_then(Value::as_str) {
                        self.seen.lock().unwrap().opened.push((text(info, "targetId"), opener.to_string()));
                        self.target_notify.notify_waiters();
                    }
                }
            }
            "Target.targetDestroyed" => {
                let mut seen = self.seen.lock().unwrap();
                // Only the latest matter: they are looked at right after a tab is asked to close.
                if seen.closed.len() >= KEPT {
                    seen.closed.drain(..KEPT / 2);
                }
                seen.closed.push(text(params, "targetId"));
                drop(seen);
                self.target_notify.notify_waiters();
            }
            // A screencast is only ever run to make a tab draw (see the screenshot step). Its
            // frames are not looked at, but each has to be answered or the browser sends no more.
            "Page.screencastFrame" => {
                if let Some(frame) = params.get("sessionId").and_then(Value::as_i64) {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let id = me.next.fetch_add(1, Ordering::Relaxed);
                        let _ = me.send_raw(id, "Page.screencastFrameAck", json!({ "sessionId": frame }), Some(&s)).await;
                    });
                }
            }
            "Runtime.consoleAPICalled" => {
                let kind = text(params, "type");
                let words: Vec<String> = params["args"].as_array().map(|a| a.iter().map(|v| v.get("value").map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).or_else(|| v.get("description").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()).collect()).unwrap_or_default();
                keep(self.seen.lock().unwrap().console.entry(s).or_default(), format!("{kind}: {}", clip(&words.join(" "), 400)));
            }
            "Runtime.exceptionThrown" => {
                let d = &params["exceptionDetails"];
                let what = d["exception"].get("description").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| text(d, "text"));
                let place = d.get("url").and_then(Value::as_str).filter(|u| !u.is_empty()).map(|u| format!(" ({}:{})", clip(u, 100), d["lineNumber"].as_u64().unwrap_or(0) + 1)).unwrap_or_default();
                keep(self.seen.lock().unwrap().console.entry(s).or_default(), format!("uncaught error: {}{place}", clip(&what, 500)));
            }
            "Log.entryAdded" => {
                let e = &params["entry"];
                let level = text(e, "level");
                if level == "error" || level == "warning" {
                    keep(self.seen.lock().unwrap().console.entry(s).or_default(), format!("{level}: {} {}", clip(&text(e, "text"), 400), clip(&text(e, "url"), 120)));
                }
            }
            "Network.requestWillBeSent" => {
                let mut seen = self.seen.lock().unwrap();
                if seen.requests.len() > 600 {
                    seen.requests.clear();
                    seen.inflight.clear();
                }
                seen.requests.insert(text(params, "requestId"), format!("{} {}", text(&params["request"], "method"), clip(&text(&params["request"], "url"), 160)));
                if matches!(params["type"].as_str(), Some("XHR" | "Fetch" | "Document")) {
                    seen.inflight.insert(text(params, "requestId"), (s, Instant::now()));
                }
            }
            "Network.responseReceived" => {
                let status = params["response"]["status"].as_u64().unwrap_or(0);
                let mut seen = self.seen.lock().unwrap();
                let what = seen.requests.remove(&text(params, "requestId"));
                seen.inflight.remove(&text(params, "requestId"));
                if status >= 400 {
                    keep(seen.network.entry(s).or_default(), format!("{status} {}", what.unwrap_or_else(|| clip(&text(&params["response"], "url"), 160))));
                }
            }
            "Network.loadingFailed" => {
                let mut seen = self.seen.lock().unwrap();
                let what = seen.requests.remove(&text(params, "requestId"));
                seen.inflight.remove(&text(params, "requestId"));
                if params["canceled"] != true {
                    if let Some(what) = what {
                        keep(seen.network.entry(s).or_default(), format!("failed ({}) {what}", text(params, "errorText")));
                    }
                }
            }
            "Network.loadingFinished" => {
                let mut seen = self.seen.lock().unwrap();
                seen.requests.remove(&text(params, "requestId"));
                seen.inflight.remove(&text(params, "requestId"));
            }
            _ => {}
        }
    }
}

/// The colours AIs are told apart by, in the order the Crew page gives them to a crew's robots.
pub const COLOURS: [&str; 6] = ["#f0a63a", "#8f6cf0", "#4a8df0", "#1fb5a6", "#e3619f", "#3fbf7f"];

/// How browser work looks to a person watching it. None of it changes what a step does to a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Looks {
    /// A pointer glides to what is clicked and pages scroll smoothly, in a tab that is showing.
    /// In a tab nobody can see, nothing is drawn and nothing is waited for.
    pub pointer: bool,
    /// The name beside the pointer: a robot's own, else "LS Code".
    pub name: String,
    /// The pointer's colour, as #rrggbb.
    pub colour: String,
    /// This AI's tabs open in a browser window of its own, so several AIs can be watched side by
    /// side. It is the same browser, with the same sign-ins.
    pub window: bool,
    /// For a robot: which one of how many it is, for where its window first goes on the screen.
    pub place: Option<(usize, usize)>,
    /// For a robot: who it is ("crew/robot"). Its window stays between its turns and is found again by this.
    pub seat: Option<String>,
    /// The pointer moves whether or not the tab is showing. For tests, where no tab is.
    pub always: bool,
}

impl Default for Looks {
    fn default() -> Self {
        Looks { pointer: false, name: "LS Code".to_string(), colour: COLOURS[0].to_string(), window: false, place: None, seat: None, always: false }
    }
}

/// The tab each robot's window was left with when its last turn ended, by seat. Kept by the
/// program, like the browser the robots share: a robot's next turn is a new session and would
/// not know its window otherwise.
static HOMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn home_of(seat: &str) -> Option<String> {
    HOMES.lock().unwrap().as_ref().and_then(|m| m.get(seat).cloned())
}

fn set_home(seat: &str, target: Option<String>) {
    let mut homes = HOMES.lock().unwrap();
    let map = homes.get_or_insert_with(HashMap::new);
    match target {
        Some(t) => {
            map.insert(seat.to_string(), t);
        }
        None => {
            map.remove(seat);
        }
    }
}

/// A window's place on the screen: left, top, width, height.
pub type Bounds = [i64; 4];

/// Where an AI's own window opens when nothing says otherwise.
const FIRST_WINDOW: Bounds = [80, 60, 1180, 820];

/// Where a robot's window first goes: the screen's free area (left, top, width, height) is cut
/// into a grid with a cell for each robot, and each window fills its cell up to a size that is
/// still comfortable to read. The user can move it afterwards; it stays where they put it.
pub fn place_in_grid(index: usize, count: usize, free: Bounds) -> Bounds {
    let count = count.max(1);
    let cols = (1..=count).find(|c| c * c >= count).unwrap_or(1);
    let rows = count.div_ceil(cols);
    let (cell_w, cell_h) = (free[2] / cols as i64, free[3] / rows as i64);
    let (w, h) = (cell_w.clamp(480, 1280).min(free[2].max(480)), cell_h.clamp(360, 900).min(free[3].max(360)));
    let i = index % count;
    [free[0] + (i % cols) as i64 * cell_w, free[1] + (i / cols) as i64 * cell_h, w, h]
}

/// One tab LS Code can work in.
#[derive(Debug, Clone)]
pub struct Tab {
    /// The short number the model uses for it.
    pub id: u32,
    target: String,
    session: String,
    /// LS Code opened it. Others are the user's own tabs.
    pub mine: bool,
    /// The user asked for this page to be left open: it is not closed when the task ends.
    keep: bool,
    /// The page as it was last shown to the model: which document, and its lines.
    doc: String,
    lines: Vec<String>,
    /// Where this AI's pointer last was in the tab, so it carries on from there on the next page.
    pointer: Option<(f64, f64)>,
}

pub struct Browser {
    conn: Arc<Conn>,
    /// "Chrome 157", for messages.
    pub product: String,
    /// It is LS Code's own window, not the user's browser.
    pub own: bool,
    /// The browser LS Code started itself, closed again when the session ends.
    child: Option<tokio::process::Child>,
    /// True when connected to the process-managed shared browser (`SHARED`) rather than owning `child`.
    shared_ref: bool,
    tabs: Vec<Tab>,
    current: Option<u32>,
    next_tab: u32,
    /// A step that was not run because it needs the user's yes first: which one, and what it would do.
    pub pending: Option<(usize, String)>,
    /// The user said yes to the step that was held back; it is run when it comes round again.
    pub approved: bool,
    /// Set by a step that stopped itself to ask.
    asking: Option<String>,
    /// Set: sensitive steps (passwords, one-time codes, payment details, buttons that pay, order or
    /// close an account, a file from outside the project or with secrets in it given to a site)
    /// run without the user's yes. Not set by default, so they are held until the user switches
    /// "Hold sensitive browser steps" off in Settings (browser_sensitive_off), or with full access.
    pub sensitive_off: bool,
    /// Set: the guard is off (in Settings, or with full access). While it is on, a file where keys
    /// or passwords are kept is never given to a site without the user's yes, even with the hold
    /// on sensitive steps switched off, as a command reading such a file is asked about.
    pub guard_off: bool,
    /// Whether the thing being clicked is one that can take the page somewhere (a button, a link):
    /// only then is the click watched a moment longer for the page to start moving.
    may_leave: std::sync::atomic::AtomicBool,
    /// How the work looks to a person watching: the pointer, and a window of this AI's own.
    pub looks: Looks,
    /// Whether a tab was showing when that was last looked at: (tab, until when the answer holds,
    /// the answer). Asked again after a moment, so a tab the user switches to gets its pointer,
    /// and one they leave goes back to full speed.
    showing: Option<(u32, Instant, bool)>,
    /// Which program the browser is, for finding its windows on the screen. None until asked;
    /// Some(None) when the browser would not say.
    #[cfg_attr(not(windows), allow(dead_code))]
    process: Option<Option<u32>>,
    /// This AI's own window, when it has one.
    window: Option<i64>,
    /// Where that window was when it was last closed, so the next one opens in the same place.
    bounds: Option<Bounds>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
        if self.shared_ref {
            let prev = OWN_USERS.fetch_sub(1, Ordering::SeqCst);
            if prev == 1 && !crate::crew::any_on() {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(close_shared());
                }
            }
        }
    }
}

/// One step of browser work, as the model asked for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub act: String,
    pub args: Value,
}

impl Step {
    fn str(&self, key: &str) -> Option<&str> {
        self.args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    }
    fn num(&self, key: &str) -> Option<u64> {
        let v = self.args.get(key)?;
        v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().trim_start_matches('[').trim_end_matches(']').parse().ok()))
    }
    fn flag(&self, key: &str) -> Option<bool> {
        self.args.get(key).and_then(Value::as_bool)
    }
    /// The number of the thing on the page this step is about.
    fn target(&self) -> Result<u64, String> {
        self.num("ref").ok_or_else(|| format!("\"{}\" needs ref: the number shown in [brackets] before the thing on the page (or name: what the thing is called).", self.act))
    }

    /// Whether the step only looks: it changes nothing on any page.
    pub fn only_looks(&self) -> bool {
        matches!(self.act.as_str(), "read" | "text" | "tabs" | "info" | "console" | "network" | "screenshot" | "wait")
    }

    /// The step in a few words, for the user's screen.
    pub fn brief(&self) -> String {
        let r = |me: &Step| me.num("ref").map(|n| format!(" [{n}]")).unwrap_or_default();
        match self.act.as_str() {
            "open" => format!("open {}", clip(["url", "path", "file", "address", "href", "page"].iter().find_map(|k| self.str(k)).unwrap_or("?"), 60)),
            "type" => format!("type {:?}{}", clip(self.str("text").unwrap_or(""), 30), r(self)),
            "press" => format!("press {}", self.str("key").unwrap_or("?")),
            "select" => format!("choose {:?}{}", clip(self.str("option").unwrap_or(""), 30), r(self)),
            "wait" => "wait".to_string(),
            "js" => "run a script".to_string(),
            "use_tab" => format!("use tab {}", self.num("tab").unwrap_or(0)),
            // The file, so a yes to the step is a yes to that file. A long path keeps its end, where the name is.
            "upload" => format!("upload {}{}", clip_start(self.str("path").unwrap_or("?"), 60), r(self)),
            other => format!("{other}{}", r(self)),
        }
    }
}

/// Reads the model's arguments into steps: `steps: [...]`, or one step given directly.
pub fn parse_steps(args: &Value) -> Result<Vec<Step>, String> {
    let one = |v: &Value| -> Result<Step, String> {
        let act = v.get("do").and_then(Value::as_str).map(|s| s.trim().to_lowercase().replace('-', "_")).filter(|s| !s.is_empty()).ok_or("Every step needs \"do\": what to do (open, read, click, type, ...).")?;
        let act = match act.as_str() {
            "goto" | "navigate" | "visit" => "open".to_string(),
            "fill" | "input" => "type".to_string(),
            "key" => "press".to_string(),
            "snapshot" | "look" => "read".to_string(),
            "choose" => "select".to_string(),
            "switch_tab" | "tab" => "use_tab".to_string(),
            "close_tab" => "close".to_string(),
            "eval" | "script" | "javascript" => "js".to_string(),
            "refresh" => "reload".to_string(),
            "viewport" | "resize" | "emulate" => "device".to_string(),
            "bring_to_front" | "focus_tab" => "show".to_string(),
            _ => act,
        };
        const KNOWN: &[&str] = &["open", "read", "text", "click", "hover", "type", "press", "select", "scroll", "wait", "back", "forward", "reload", "tabs", "use_tab", "close", "screenshot", "info", "upload", "js", "console", "network", "device", "show"];
        if !KNOWN.contains(&act.as_str()) {
            return Err(format!("There is no browser step called \"{act}\". The steps are: {}.", KNOWN.join(", ")));
        }
        Ok(Step { act, args: v.clone() })
    };
    let steps = match args.get("steps") {
        Some(Value::Array(list)) => list.iter().map(one).collect::<Result<Vec<_>, _>>()?,
        // Some models send the list as text.
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(list)) => list.iter().map(one).collect::<Result<Vec<_>, _>>()?,
            _ => return Err("steps must be a list of steps, each like {\"do\": \"click\", \"ref\": 12}.".to_string()),
        },
        Some(_) => return Err("steps must be a list of steps, each like {\"do\": \"click\", \"ref\": 12}.".to_string()),
        None => vec![one(args)?],
    };
    if steps.is_empty() {
        return Err("Give at least one step.".to_string());
    }
    if steps.len() > 100 {
        return Err("At most 100 steps in one call. Send the rest in the next one.".to_string());
    }
    Ok(steps)
}

/// What one step gave back.
#[derive(Debug, Default)]
pub struct Outcome {
    pub ok: bool,
    pub text: String,
    /// A picture taken: its file, and its data for a model that can look at it.
    pub picture: Option<(PathBuf, String)>,
    /// The step already showed what there is to see; the page is not read again after it.
    pub shown: bool,
}

fn good(text: impl Into<String>) -> Outcome {
    Outcome { ok: true, text: text.into(), ..Outcome::default() }
}

fn bad(text: impl Into<String>) -> Outcome {
    Outcome { ok: false, text: text.into(), ..Outcome::default() }
}

/// What changed between two readings of the same page, as lines for the model. None when so much
/// changed that the whole page is the shorter thing to send.
pub fn changes(before: &[String], after: &[String]) -> Option<String> {
    // "[12] button "Save"" is known by its number; a heading or a message by its whole text.
    let key = |l: &str| match l.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((n, _)) if n.chars().all(|c| c.is_ascii_digit()) => format!("#{n}"),
        _ => l.to_string(),
    };
    let was: HashMap<String, &String> = before.iter().map(|l| (key(l), l)).collect();
    let now: HashMap<String, &String> = after.iter().map(|l| (key(l), l)).collect();
    let mut out = Vec::new();
    for l in after {
        match was.get(&key(l)) {
            None => out.push(format!("+ {l}")),
            Some(old) if *old != l => out.push(format!("~ {l}")),
            _ => {}
        }
    }
    for l in before {
        if !now.contains_key(&key(l)) {
            out.push(format!("- {l}"));
        }
    }
    if out.is_empty() {
        return Some(String::new());
    }
    (out.len() <= 40 && out.len() * 2 <= after.len().max(before.len()).max(8) + 8).then(|| out.join("\n"))
}

/// A key the model named, as the browser wants it: (key, code, key number, the text it types).
fn key_parts(name: &str) -> Option<(String, String, u32, Option<&'static str>)> {
    let named = |key: &str, code: &str, vk: u32, text: Option<&'static str>| Some((key.to_string(), code.to_string(), vk, text));
    match name.to_lowercase().as_str() {
        "enter" | "return" => named("Enter", "Enter", 13, Some("\r")),
        "tab" => named("Tab", "Tab", 9, None),
        "escape" | "esc" => named("Escape", "Escape", 27, None),
        "backspace" => named("Backspace", "Backspace", 8, None),
        "delete" | "del" => named("Delete", "Delete", 46, None),
        "space" | " " => named(" ", "Space", 32, Some(" ")),
        "arrowup" | "up" => named("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => named("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => named("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => named("ArrowRight", "ArrowRight", 39, None),
        "home" => named("Home", "Home", 36, None),
        "end" => named("End", "End", 35, None),
        "pageup" => named("PageUp", "PageUp", 33, None),
        "pagedown" => named("PageDown", "PageDown", 34, None),
        other => {
            let mut chars = other.chars();
            let (c, rest) = (chars.next()?, chars.next());
            if rest.is_some() {
                // F1 to F12.
                let n: u32 = other.strip_prefix('f')?.parse().ok().filter(|n| (1..=12).contains(n))?;
                return Some((format!("F{n}"), format!("F{n}"), 111 + n, None));
            }
            if c.is_ascii_alphabetic() {
                let up = c.to_ascii_uppercase();
                return Some((c.to_string(), format!("Key{up}"), up as u32, None));
            }
            if c.is_ascii_digit() {
                return Some((c.to_string(), format!("Digit{c}"), c as u32, None));
            }
            None
        }
    }
}

/// "ctrl+shift+k" as (the modifier bits the browser uses, the key).
fn parse_keys(combo: &str) -> Result<(u32, String), String> {
    let parts: Vec<&str> = combo.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let Some((key, mods)) = parts.split_last() else { return Err("Name the key to press, for example Enter, Escape, ArrowDown or ctrl+a.".to_string()) };
    let mut bits = 0;
    for m in mods {
        bits |= match m.to_lowercase().as_str() {
            "alt" | "option" => 1,
            "ctrl" | "control" => 2,
            "meta" | "cmd" | "command" | "win" => 4,
            "shift" => 8,
            other => return Err(format!("\"{other}\" is not a key that can be held. Use ctrl, shift, alt or meta before the key.")),
        };
    }
    Ok((bits, key.to_string()))
}

impl Browser {
    /// Connects to a browser that is listening. With the user's own browser this is the moment
    /// Chrome shows its Allow box; the call returns once they have answered it.
    pub async fn connect(endpoint: &Endpoint, own: bool, child: Option<tokio::process::Child>) -> Result<Browser, String> {
        let (ws, _) = tokio_tungstenite::connect_async(&endpoint.ws).await.map_err(|e| format!("{} did not accept the connection ({e}).", endpoint.browser))?;
        let (sink, mut stream) = ws.split();
        let conn = Arc::new(Conn { out: tokio::sync::Mutex::new(sink), pending: Mutex::new(HashMap::new()), next: AtomicU64::new(1), seen: Mutex::new(Seen::default()), alive: AtomicBool::new(true), target_notify: Notify::new() });
        let reader = conn.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let Message::Text(t) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = reader.pending.lock().unwrap().remove(&id) {
                        let r = match v.get("error") {
                            Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("the browser refused").to_string()),
                            None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(r);
                    }
                } else if let Some(method) = v.get("method").and_then(Value::as_str) {
                    reader.note(method, &v["params"], v.get("sessionId").and_then(Value::as_str));
                }
            }
            reader.alive.store(false, Ordering::Relaxed);
            // Whoever is still waiting for an answer is told there will be none.
            reader.pending.lock().unwrap().clear();
            reader.target_notify.notify_waiters();
        });
        // New tabs are reported, so one opened by a click is noticed; run alongside version lookup.
        let (version, discover) = tokio::join!(
            conn.call("Browser.getVersion", json!({}), None),
            conn.call("Target.setDiscoverTargets", json!({ "discover": true }), None),
        );
        let version = version?;
        discover?;
        let product = version.get("product").and_then(Value::as_str).unwrap_or("").replace("HeadlessChrome", "Chrome");
        let product = match product.split_once('/') {
            Some((name, v)) => format!("{} {}", if own { "LS Code's browser" } else { name }, v.split('.').next().unwrap_or("")).trim().to_string(),
            None => endpoint.browser.clone(),
        };
        let shared_ref = own && child.is_none();
        if shared_ref {
            OWN_USERS.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Browser { conn, product, own, child, shared_ref, tabs: Vec::new(), current: None, next_tab: 1, pending: None, approved: false, asking: None, sensitive_off: false, guard_off: false, may_leave: std::sync::atomic::AtomicBool::new(true), looks: Looks::default(), showing: None, process: None, window: None, bounds: None })
    }

    pub fn alive(&self) -> bool {
        self.conn.alive.load(Ordering::Relaxed)
    }

    /// Keeps LS Code's own tabs few while it works: beyond the limit, the ones it was in longest ago
    /// are closed (never the one it is in, one that is to be kept, or a tab of the user's). What is
    /// left open is named, so the model closes what it is done with.
    async fn tidy_tabs(&mut self) -> Vec<String> {
        let mut said = Vec::new();
        let spare = |tabs: &[Tab], current: Option<u32>| tabs.iter().filter(|t| t.mine && !t.keep && Some(t.id) != current).map(|t| t.id).min();
        let mut closed = Vec::new();
        let mut targets = Vec::new();
        while self.tabs.iter().filter(|t| t.mine && !t.keep).count() > MAX_OWN_TABS {
            // Tabs are numbered in the order they were opened: the lowest number is the oldest.
            let Some(id) = spare(&self.tabs, self.current) else { break };
            if let Some(t) = self.tab(id).cloned() {
                let _ = self.conn.call_within("Target.closeTarget", json!({ "targetId": t.target }), None, Duration::from_secs(5)).await;
                targets.push(t.target);
            }
            self.tabs.retain(|t| t.id != id);
            closed.push(id.to_string());
        }
        self.gone_for_good(&targets).await;
        if !closed.is_empty() {
            said.push(format!("\nLS Code closed tab {} for you: no more than {MAX_OWN_TABS} of your tabs stay open at a time.", closed.join(" and tab ")));
        }
        let open: Vec<String> = self.tabs.iter().filter(|t| t.mine && Some(t.id) != self.current).map(|t| t.id.to_string()).collect();
        if !open.is_empty() {
            said.push(format!("{}You also still have tab {} open. Close each one you are finished with ({{\"do\": \"close\", \"tab\": N}}), in the same call as your next steps.", if closed.is_empty() { "\n" } else { "" }, open.join(", ")));
        }
        said
    }

    /// Waits until tabs that were asked to close are gone. The browser says "done" to the request
    /// at once and closes the tab a moment later; a tab listed in that moment was no longer one of
    /// LS Code's and so was shown as the user's own. A tab that asks "leave this page?" before it
    /// goes takes longer, and is not waited for beyond a second and a half.
    async fn gone_for_good(&self, targets: &[String]) {
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !targets.is_empty() && self.alive() {
            let notified = self.conn.target_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut seen = self.conn.seen.lock().unwrap();
                if targets.iter().all(|t| seen.closed.contains(t)) {
                    // Each is only ever waited for once.
                    seen.closed.retain(|t| !targets.contains(t));
                    return;
                }
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else { break };
            if tokio::time::timeout(rem, notified).await.is_err() {
                break;
            }
        }
    }

    /// Closes the tabs LS Code opened, when a task is over. The user's own tabs are never touched,
    /// and a tab opened to be kept stays. Returns how many were closed.
    pub async fn close_mine(&mut self) -> usize {
        let gone: Vec<Tab> = self.tabs.iter().filter(|t| t.mine && !t.keep).cloned().collect();
        if let Some(t) = gone.first() {
            self.note_place(&t.target).await;
        }
        futures_util::future::join_all(gone.iter().map(|t| {
            self.conn.call_within("Target.closeTarget", json!({ "targetId": t.target }), None, Duration::from_secs(5))
        }))
        .await;
        self.gone_for_good(&gone.iter().map(|t| t.target.clone()).collect::<Vec<_>>()).await;
        self.tabs.retain(|t| !(t.mine && !t.keep));
        if self.current.is_some_and(|c| !self.tabs.iter().any(|t| t.id == c)) {
            self.current = None;
        }
        gone.len()
    }

    fn tab(&self, id: u32) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn now(&self) -> Result<Tab, String> {
        self.current.and_then(|id| self.tab(id)).cloned().ok_or_else(|| "No tab is open yet. Start with {\"do\": \"open\", \"url\": \"...\"}.".to_string())
    }

    /// Runs a piece of the page library in a tab and gives back what it returned.
    /// `LIB` is registered via `Page.addScriptToEvaluateOnNewDocument` on attach so normal calls
    /// send only `expr`; if a document does not have `window.__lsc` yet, it falls back once.
    async fn eval(&self, tab: &Tab, expr: &str) -> Result<Value, String> {
        const MISS: &str = "__LSC_NEED_LIB_7f9a__";
        let fast = format!("window.__lsc?({expr}):'{MISS}'");
        let mut r = self.conn.call("Runtime.evaluate", json!({ "expression": fast, "returnByValue": true, "awaitPromise": true, "userGesture": true }), Some(&tab.session)).await?;
        if r.get("exceptionDetails").is_none() && r["result"].get("value").and_then(Value::as_str) == Some(MISS) {
            r = self.conn.call("Runtime.evaluate", json!({ "expression": format!("{LIB}\n{expr}"), "returnByValue": true, "awaitPromise": true, "userGesture": true }), Some(&tab.session)).await?;
        }
        if let Some(d) = r.get("exceptionDetails") {
            let what = d["exception"].get("description").and_then(Value::as_str).or_else(|| d.get("text").and_then(Value::as_str)).unwrap_or("the page raised an error");
            return Err(clip(what, 400));
        }
        Ok(r["result"].get("value").cloned().unwrap_or(Value::Null))
    }

    /// Makes a tab ready to be worked in: listens to what it says, installs the page helper on new
    /// documents, and tells the page it is in front and focused, so it runs at full speed although
    /// the user is looking at something else.
    async fn attach(&mut self, target: &str, mine: bool) -> Result<u32, String> {
        let r = self.conn.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await?;
        let session = r.get("sessionId").and_then(Value::as_str).ok_or("The browser did not open the tab.")?.to_string();
        let s = Some(session.as_str());
        let preload = if self.looks.pointer { format!("{LIB}\n{POINTER}") } else { LIB.to_string() };
        let (page, _, _, _, _, _, _) = tokio::join!(
            self.conn.call("Page.enable", json!({}), s),
            self.conn.call("Runtime.enable", json!({}), s),
            self.conn.call("Log.enable", json!({}), s),
            self.conn.call("Network.enable", json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0 }), s),
            self.conn.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }), s),
            self.conn.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": preload }), s),
            self.conn.call_within("Runtime.evaluate", json!({ "expression": LIB }), s, Duration::from_secs(3)),
        );
        page?;
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab { id, target: target.to_string(), session, mine, keep: false, doc: String::new(), lines: Vec::new(), pointer: None });
        Ok(id)
    }

    /// Opens a new tab in the background. The user's own tab stays in front. An AI with a window
    /// of its own gets the tab there.
    async fn new_tab(&mut self) -> Result<u32, String> {
        let (target, beside) = if self.looks.window {
            self.tab_in_own_window().await?
        } else {
            let r = self.conn.call("Target.createTarget", json!({ "url": "about:blank", "background": true }), None).await?;
            (r.get("targetId").and_then(Value::as_str).ok_or("The browser did not open a tab.")?.to_string(), false)
        };
        let id = self.attach(&target, true).await?;
        self.current = Some(id);
        if beside {
            // It was opened from the tab next to it. The two pages are not to know of each other.
            if let Some(tab) = self.tab(id).cloned() {
                let _ = self.conn.call_within("Runtime.evaluate", json!({ "expression": "try{window.opener=null}catch(e){}" }), Some(&tab.session), Duration::from_secs(3)).await;
            }
        } else if self.looks.window {
            self.settle_window(id).await;
        }
        Ok(id)
    }

    /// The window a tab is in, and where it is on the screen when it is an ordinary window (not
    /// minimized, maximized or full screen).
    async fn window_of(&self, target: &str) -> Option<(i64, Option<Bounds>, String)> {
        let w = self.conn.call_within("Browser.getWindowForTarget", json!({ "targetId": target }), None, Duration::from_secs(3)).await.ok()?;
        let id = w["windowId"].as_i64()?;
        let b = &w["bounds"];
        let state = b["windowState"].as_str().unwrap_or("normal").to_string();
        let place = match (b["left"].as_i64(), b["top"].as_i64(), b["width"].as_i64(), b["height"].as_i64()) {
            (Some(l), Some(t), Some(w), Some(h)) if state == "normal" => Some([l, t, w, h]),
            _ => None,
        };
        Some((id, place, state))
    }

    /// A new tab for an AI that has a window of its own: beside the tab it is in when that tab is in
    /// its window, else in a new window. Gives the tab, and whether it was opened beside another.
    ///
    /// The browser has no way to be told "a tab in that window": a tab it is asked for goes into
    /// whichever window was used last. A page that opens a tab itself gets it in its own window,
    /// so the AI's tab is asked to open one. The window is never brought to the front by this.
    async fn tab_in_own_window(&mut self) -> Result<(String, bool), String> {
        let from = self.current.and_then(|c| self.tab(c)).filter(|t| t.mine && !t.session.is_empty()).cloned().or_else(|| self.tabs.iter().rev().find(|t| t.mine && !t.session.is_empty()).cloned());
        if let (Some(from), Some(mine)) = (from, self.window) {
            if self.window_of(&from.target).await.is_some_and(|(id, _, _)| id == mine) {
                if let Some(target) = self.open_beside(&from).await {
                    return Ok((target, true));
                }
            }
        }
        // Where the last one was, else the usual place. It is opened behind the user's work: the
        // window they are typing in keeps the keyboard.
        let place = self.bounds.unwrap_or(FIRST_WINDOW);
        let with = |place: Option<Bounds>| {
            let mut p = json!({ "url": "about:blank", "newWindow": true, "background": true });
            if let Some([l, t, w, h]) = place {
                (p["left"], p["top"], p["width"], p["height"]) = (json!(l), json!(t), json!(w), json!(h));
            }
            p
        };
        let r = match self.conn.call("Target.createTarget", with(Some(place)), None).await {
            Ok(r) => r,
            // A browser too old to be told where: it chooses, and the window is moved afterwards.
            Err(_) if self.alive() => self.conn.call("Target.createTarget", with(None), None).await?,
            Err(e) => return Err(e),
        };
        let target = r.get("targetId").and_then(Value::as_str).ok_or("The browser did not open a window.")?.to_string();
        Ok((target, false))
    }

    /// Has one of this AI's tabs open another beside itself, and gives the new tab. None when the
    /// page would not (it has put something of its own in the place of the browser's "open").
    async fn open_beside(&mut self, from: &Tab) -> Option<String> {
        let known: Vec<String> = self.conn.seen.lock().unwrap().opened.iter().filter(|(_, opener)| *opener == from.target).map(|(t, _)| t.clone()).collect();
        let r = self.conn.call_within("Runtime.evaluate", json!({ "expression": "(()=>{try{return !!window.open('about:blank','_blank')}catch(e){return false}})()", "returnByValue": true, "userGesture": true }), Some(&from.session), Duration::from_secs(5)).await.ok()?;
        if r["result"]["value"] != true {
            return None;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.alive() {
            let notified = self.conn.target_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut seen = self.conn.seen.lock().unwrap();
                if let Some(at) = seen.opened.iter().position(|(t, opener)| *opener == from.target && !known.contains(t)) {
                    // Taken off the list: it is not a tab "the page opened", to be told to the model.
                    return Some(seen.opened.remove(at).0);
                }
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else { break };
            if tokio::time::timeout(rem, notified).await.is_err() {
                break;
            }
        }
        None
    }

    /// A window of this AI's own, just opened: it is noted as the AI's, and put in its place. A
    /// robot's first window goes to its cell of the screen, so a crew is seen side by side.
    async fn settle_window(&mut self, tab: u32) {
        let Some(tab) = self.tab(tab).cloned() else { return };
        let Some((window, now, state)) = self.window_of(&tab.target).await else { return };
        self.window = Some(window);
        let mut want = self.bounds;
        if want.is_none() {
            if let Some((index, count)) = self.looks.place {
                let free = self.conn.call_within("Runtime.evaluate", json!({ "expression": "[screen.availLeft||0,screen.availTop||0,screen.availWidth,screen.availHeight]", "returnByValue": true }), Some(&tab.session), Duration::from_secs(3)).await.ok();
                let free: Vec<i64> = free.as_ref().and_then(|r| r["result"]["value"].as_array()).map(|a| a.iter().filter_map(Value::as_f64).map(|v| v as i64).collect()).unwrap_or_default();
                if let [l, t, w, h] = free[..] {
                    if w >= 480 && h >= 360 {
                        want = Some(place_in_grid(index, count, [l, t, w, h]));
                    }
                }
            }
        }
        let [l, t, w, h] = want.unwrap_or(FIRST_WINDOW);
        if state == "normal" && now != Some([l, t, w, h]) {
            let _ = self.conn.call_within("Browser.setWindowBounds", json!({ "windowId": window, "bounds": { "left": l, "top": t, "width": w, "height": h } }), None, Duration::from_secs(3)).await;
        }
        self.bounds = Some([l, t, w, h]);
    }

    /// Before one of this AI's tabs is closed: where its window is, so the next one opens there.
    async fn note_place(&mut self, target: &str) {
        if !self.looks.window {
            return;
        }
        if let Some((id, Some(place), _)) = self.window_of(target).await {
            if self.window == Some(id) {
                self.bounds = Some(place);
            }
        }
    }

    /// Runs a call of the pointer's own library in a tab. The pointer is for whoever is watching:
    /// when it cannot be drawn (a page that will not have it, a tab that is going away) the step
    /// goes on without it, so a failure here is never a failure of the step.
    async fn pointer(&self, tab: &Tab, call: &str, limit: Duration) -> Option<Value> {
        if tab.session.is_empty() {
            return None;
        }
        const MISS: &str = "__LSC_NEED_PTR_7f9a__";
        let fast = format!("window.__lsc&&window.__lsp?window.__lsp.{call}:'{MISS}'");
        let mut r = self.conn.call_within("Runtime.evaluate", json!({ "expression": fast, "returnByValue": true, "awaitPromise": true }), Some(&tab.session), limit).await.ok()?;
        if r.get("exceptionDetails").is_none() && r["result"].get("value").and_then(Value::as_str) == Some(MISS) {
            r = self.conn.call_within("Runtime.evaluate", json!({ "expression": format!("{LIB}\n{POINTER}\nwindow.__lsp.{call}"), "returnByValue": true, "awaitPromise": true }), Some(&tab.session), limit).await.ok()?;
        }
        if r.get("exceptionDetails").is_some() {
            return None;
        }
        Some(r["result"].get("value").cloned().unwrap_or(Value::Null))
    }

    /// Whether a person can be looking at this tab: it is the one showing in its window, and the
    /// window is not minimized. Only then is the pointer drawn and anything waited for.
    ///
    /// The page cannot be asked. To run at full speed in the background it is told it is in front,
    /// so it says "visible" whatever is true, and it draws frames either way; the browser's own
    /// reports about the tab say "visible" for the same reason.
    ///
    /// On Windows the answer is read off the screen: a browser window's title names the tab it is
    /// showing, so the tab is showing when one of the browser's windows carries its title. That is
    /// exact, and costs nothing to speak of.
    ///
    /// Elsewhere (and when the browser will not say which program it is) there is nothing to read
    /// it from. Asking the browser for a small picture and timing the answer was tried: a tab in
    /// front answers at once, but so does a tab in the background whose page has just changed,
    /// which after a click is nearly always. So only what is known for certain counts there: a
    /// tab in a window this AI opened for itself is the one that window shows. A tab among the
    /// user's own tabs gets no pointer on those systems, and is worked at full speed.
    ///
    /// The answer is kept for a moment, so a tab the user switches to gets its pointer within a
    /// second, and a tab in the background is asked about now and then, not at every step.
    async fn is_showing(&mut self, tab: &Tab) -> bool {
        if !self.looks.pointer || tab.session.is_empty() {
            return false;
        }
        if self.looks.always {
            return true;
        }
        if let Some((id, until, yes)) = self.showing {
            if id == tab.id && Instant::now() < until {
                return yes;
            }
        }
        let yes = match self.named_on_screen(tab).await {
            Some(yes) => yes,
            None => match (self.window, self.window_of(&tab.target).await) {
                (Some(mine), Some((id, _, state))) => id == mine && state != "minimized",
                _ => false,
            },
        };
        self.showing = Some((tab.id, Instant::now() + Duration::from_millis(900), yes));
        yes
    }

    /// On Windows: whether one of the browser's windows on the screen is showing this tab, read
    /// from the windows' titles. None where that cannot be told (another system, or a browser
    /// that does not say which program it is).
    #[cfg(windows)]
    async fn named_on_screen(&mut self, tab: &Tab) -> Option<bool> {
        // For tests: this computer as one where the screen cannot be read.
        if std::env::var_os("LSCODE_BROWSER_NO_TITLES").is_some() {
            return None;
        }
        if self.process.is_none() {
            let info = self.conn.call_within("SystemInfo.getProcessInfo", json!({}), None, Duration::from_secs(3)).await.ok();
            let found = info.as_ref().and_then(|i| i["processInfo"].as_array()).and_then(|list| list.iter().find(|p| p["type"] == "browser")).and_then(|p| p["id"].as_u64()).map(|id| id as u32);
            // Asked once: a browser that will not say is not asked at every step.
            self.process = Some(found);
        }
        let process = self.process.flatten()?;
        let info = self.conn.call_within("Target.getTargetInfo", json!({ "targetId": tab.target }), None, Duration::from_secs(3)).await.ok()?;
        let title = info["targetInfo"]["title"].as_str()?.to_string();
        Some(on_screen::titles(process).iter().any(|window| window_shows(window, &title)))
    }

    #[cfg(not(windows))]
    async fn named_on_screen(&mut self, _tab: &Tab) -> Option<bool> {
        None
    }

    /// Takes the pointer to a place on the page, and marks a click there. In a tab nobody is
    /// looking at nothing is drawn; the place is remembered either way, so the pointer is where
    /// the AI last was when the tab is looked at.
    async fn glide(&mut self, tab: &Tab, x: f64, y: f64, press: bool, lively: bool) {
        if !self.looks.pointer {
            return;
        }
        if lively {
            let from = self.tab(tab.id).and_then(|t| t.pointer);
            let o = json!({ "x": x, "y": y, "from": from.map(|(a, b)| json!([a, b])), "name": self.looks.name, "colour": self.looks.colour, "press": press });
            self.pointer(tab, &format!("move({o})"), Duration::from_millis(1500)).await;
        }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab.id) {
            t.pointer = Some((x, y));
        }
    }

    /// For whoever is watching: brings a thing into view smoothly and takes the pointer to it,
    /// before the step acts on it. Gives whether the tab is being watched. It changes nothing the
    /// step would not change itself: the step still finds the thing and its place afresh.
    async fn approach(&mut self, tab: &Tab, n: u64, press: bool) -> bool {
        if !self.is_showing(tab).await {
            return false;
        }
        self.pointer(tab, &format!("aim({n})"), Duration::from_millis(1500)).await;
        if let Ok(p) = self.eval(tab, &format!("window.__lsc.point({n})")).await {
            if let (Some(x), Some(y)) = (p["x"].as_f64(), p["y"].as_f64()) {
                self.glide(tab, x, y, press, true).await;
            }
        }
        true
    }

    /// Takes the pointer off the pages it is on: when a task is over, and when a tab is handed to
    /// the user. Where it was is kept, so the next task carries on from there.
    pub async fn put_pointer_away(&mut self) {
        let with: Vec<Tab> = self.tabs.iter().filter(|t| t.pointer.is_some() && !t.session.is_empty()).cloned().collect();
        for tab in with {
            self.pointer(&tab, "gone()", Duration::from_millis(800)).await;
        }
        self.showing = None;
    }

    /// The end of a robot's turn. The tabs it opened are closed, so turns do not pile tabs up in
    /// the browser the robots share. A robot with a window of its own keeps the tab it was in: that
    /// is its window, which stays where the user put it, and its next turn works on in it.
    /// Returns how many tabs were closed.
    pub async fn rest(&mut self) -> usize {
        let home = if self.looks.window { self.current.and_then(|c| self.tab(c)).filter(|t| t.mine && !t.session.is_empty()).map(|t| (t.id, t.target.clone())) } else { None };
        let gone: Vec<Tab> = self.tabs.iter().filter(|t| t.mine && !t.keep && home.as_ref().is_none_or(|(id, _)| *id != t.id)).cloned().collect();
        for t in &gone {
            let _ = self.conn.call_within("Target.closeTarget", json!({ "targetId": t.target }), None, Duration::from_secs(5)).await;
        }
        self.gone_for_good(&gone.iter().map(|t| t.target.clone()).collect::<Vec<_>>()).await;
        self.tabs.retain(|t| !gone.iter().any(|g| g.id == t.id));
        if self.current.is_some_and(|c| !self.tabs.iter().any(|t| t.id == c)) {
            self.current = None;
        }
        if let Some(seat) = &self.looks.seat {
            set_home(seat, home.map(|(_, target)| target));
        }
        gone.len()
    }

    /// A robot with a window of its own goes back to it at the start of a turn: the tab its last
    /// turn left open is its tab again, so the first page it opens shows in that window.
    pub async fn come_home(&mut self) {
        let Some(seat) = self.looks.seat.clone().filter(|_| self.looks.window) else { return };
        let Some(target) = home_of(&seat) else { return };
        if self.tabs.iter().any(|t| t.target == target) {
            return;
        }
        let there = self.pages().await.is_ok_and(|pages| pages.iter().any(|(t, _, _)| *t == target));
        if !there {
            // The user closed the window. The next tab opens a new one.
            set_home(&seat, None);
            return;
        }
        if let Ok(id) = self.attach(&target, true).await {
            self.current = Some(id);
            if let Some((window, place, _)) = self.window_of(&target).await {
                self.window = Some(window);
                self.bounds = place.or(self.bounds);
            }
        }
    }

    /// Waits until the page has loaded and has stopped changing, by asking it, a few dozen times a
    /// second. `was` is the document before the action: a different one means the page was left.
    async fn settle(&self, tab: &Tab, was: &str, limit: Duration) -> (bool, String) {
        let began = Instant::now();
        // Requests that were already out before the action (a page that keeps a line open to its
        // server) are not waited for; ones that started with it are. The moment before the action
        // is taken as a little before now.
        let since = began.checked_sub(Duration::from_millis(400)).unwrap_or(began);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut last_url = String::new();
        loop {
            let state = self.eval(tab, "window.__lsc.state()").await.ok();
            let (ready, quiet, doc) = match &state {
                Some(Value::Array(a)) if a.len() >= 4 => {
                    last_url = a[2].as_str().unwrap_or("").to_string();
                    (a[0].as_str() == Some("complete"), a[1].as_u64().unwrap_or(0), a[3].as_str().unwrap_or("").to_string())
                }
                // Between two pages there is a moment with nothing to ask.
                _ => (false, 0, String::new()),
            };
            let moved = !doc.is_empty() && doc != was;
            let waiting = self.conn.seen.lock().unwrap().inflight.values().any(|(session, at)| *session == tab.session && *at >= since);
            // An action that can leave the page (a click, Enter) is watched a little longer before it is
            // called quiet: in a tab that is not in front, the click itself can take that long to land.
            let floor = if limit >= SETTLE_LIMIT && self.may_leave.load(Ordering::Relaxed) { Duration::from_millis(220) } else { Duration::ZERO };
            if ready && quiet >= QUIET && !waiting && (moved || began.elapsed() >= floor) {
                return (moved, last_url);
            }
            // A page that never stops changing (a ticker, a clock) is read as it is, once it has loaded.
            let over = if ready { began.elapsed() >= limit } else { began.elapsed() >= LOAD_LIMIT };
            if over || !self.alive() {
                return (moved, last_url);
            }
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    }

    /// What the browser did by itself in this tab since the last look: boxes, new tabs. A tab that
    /// one of LS Code's tabs opened (a link made to open in a new tab) is LS Code's too.
    async fn happened(&mut self, tab: &Tab) -> Vec<String> {
        let (dialogs, opened) = {
            let mut seen = self.conn.seen.lock().unwrap();
            (seen.dialogs.remove(&tab.session).unwrap_or_default(), std::mem::take(&mut seen.opened))
        };
        let mut out = dialogs;
        for (target, opener) in opened {
            let ours = self.tabs.iter().any(|t| t.target == opener && t.mine);
            if ours && !self.tabs.iter().any(|t| t.target == target) {
                if let Ok(id) = self.attach(&target, true).await {
                    out.push(format!("The page opened a new tab: tab {id}. You are still in tab {}. To work in the new one: {{\"do\": \"use_tab\", \"tab\": {id}}}.", tab.id));
                }
            }
        }
        out
    }

    /// Helps the user reach Chrome's page with the switch that lets LS Code connect. Chrome does not
    /// let another program open that page: handed its address, a running Chrome opens a new, empty
    /// window instead. So the address is put on the clipboard for the user to paste, and Chrome is
    /// started only when it is not running at all.
    pub fn help_with_switch_page() -> SwitchHelp {
        if std::env::var_os("LSCODE_BROWSER_PROFILE").is_some() {
            return SwitchHelp::default();
        }
        #[cfg(windows)]
        let copied = clipboard_win::set_clipboard_string(SWITCH_PAGE).is_ok();
        #[cfg(not(windows))]
        let copied = false;
        let mut started = false;
        #[cfg(windows)]
        if let (Some(exe), Some(data)) = (crate::design_render::find_browser().filter(|e| e.to_string_lossy().to_lowercase().contains("google\\chrome")), std::env::var_os("LOCALAPPDATA")) {
            // Chrome keeps this file for as long as it runs.
            let running = PathBuf::from(data).join("Google").join("Chrome").join("User Data").join("lockfile").exists();
            if !running {
                started = std::process::Command::new(exe).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok();
            }
        }
        SwitchHelp { copied, started }
    }

    /// Reads the current page for the model. After an action on the same page only what changed is
    /// given; `whole` asks for all of it.
    async fn reading(&mut self, whole: bool, all: bool) -> Result<String, String> {
        let tab = self.now()?;
        let r = self.eval(&tab, &format!("window.__lsc.read({{all:{all}}})")).await?;
        let lines: Vec<String> = r["lines"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let (title, url, doc) = (r["title"].as_str().unwrap_or(""), r["url"].as_str().unwrap_or(""), r["doc"].as_str().unwrap_or("").to_string());
        let more = r["more"].as_u64().unwrap_or(0);
        let (at, max) = (r["at"].as_u64().unwrap_or(0), r["max"].as_u64().unwrap_or(0));
        let head = format!("Tab {} · {} · {}", tab.id, if title.is_empty() { "(no title)" } else { title }, clip(url, 200));
        let scroll = if max > 0 && at > 0 { format!(" Scrolled {}% down.", at * 100 / max) } else { String::new() };
        let same = !whole && !all && tab.doc == doc && !tab.lines.is_empty();
        let body = match same.then(|| changes(&tab.lines, &lines)).flatten() {
            Some(diff) if diff.is_empty() => format!("{head}\nNothing the page shows has changed since you last read it ({} things).{scroll}", lines.len()),
            Some(diff) => format!("{head}\nChanged since you last read it (+ new, - gone, ~ different); the other {} things are as they were:\n{diff}", lines.len()),
            None => {
                let note = if more > 0 {
                    format!("\n({more} more things further up or down the page are not listed. Scroll, or read with \"all\": true.)")
                } else {
                    String::new()
                };
                let empty = if lines.is_empty() { "\n(Nothing to act on was found. The page may still be loading, or it is drawn on a canvas: take a screenshot to look at it.)" } else { "" };
                format!("{head}\n{}{note}{empty}{}", lines.join("\n"), if scroll.is_empty() { String::new() } else { format!("\n{}", scroll.trim()) })
            }
        };
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab.id) {
            t.doc = doc;
            t.lines = lines;
        }
        Ok(body)
    }

    /// A real click at a place on the page, as the mouse would make it: moved there, pressed,
    /// released. The three are sent together, in order, and answered together. Waiting for the
    /// browser's answer to the move before sending the press costs about a second in a tab that
    /// is not in front (the browser answers a move with its next drawn frame, and it draws a
    /// hidden tab rarely); sent together they land in a thousandth of that, in the same order.
    async fn mouse_click(&self, tab: &Tab, x: f64, y: f64, count: u32) -> Result<(), String> {
        let s = Some(tab.session.as_str());
        let mut events = vec![json!({ "type": "mouseMoved", "x": x, "y": y })];
        for n in 1..=count {
            events.push(json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": n }));
            events.push(json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": n }));
        }
        // The move's answer may still be a while; the press and release are what must have landed.
        let mut calls = events.into_iter().map(|e| Box::pin(self.conn.call("Input.dispatchMouseEvent", e, s))).collect::<Vec<_>>();
        let rest = calls.split_off(1);
        let (_, done) = tokio::join!(tokio::time::timeout(Duration::from_millis(40), &mut calls[0]), futures_util::future::join_all(rest));
        done.into_iter().collect::<Result<Vec<_>, _>>().map(|_| ())
    }

    /// Puts the mouse over a place without clicking. Unlike a click, a move on its own has nothing
    /// after it to carry it along: the page is handed it with its next drawn frame, which in a tab
    /// that is not in front can be most of a second away, and the browser answers only then. So
    /// the answer is waited for; without it the page was read before the mouse had arrived, and
    /// a menu that opens under the mouse was missing from what the AI saw.
    async fn mouse_over(&self, tab: &Tab, x: f64, y: f64) {
        let _ = tokio::time::timeout(Duration::from_millis(1500), self.conn.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y }), Some(&tab.session))).await;
    }

    async fn press(&self, tab: &Tab, combo: &str) -> Result<(), String> {
        let (mods, key) = parse_keys(combo)?;
        let (key, code, vk, text) = key_parts(&key).ok_or_else(|| format!("\"{key}\" is not a key LS Code knows. Use a letter or digit, or Enter, Tab, Escape, Backspace, Delete, Space, ArrowUp/Down/Left/Right, Home, End, PageUp, PageDown, F1 to F12."))?;
        let s = Some(tab.session.as_str());
        // With ctrl or meta held, the browser's own editing commands are what the user means.
        let command = if mods & 6 != 0 {
            match key.to_lowercase().as_str() {
                "a" => Some("selectAll"),
                "c" => Some("copy"),
                "v" => Some("paste"),
                "x" => Some("cut"),
                "z" => Some("undo"),
                _ => None,
            }
        } else {
            None
        };
        let mut down = json!({ "type": if text.is_some() && mods & 7 == 0 { "keyDown" } else { "rawKeyDown" }, "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": mods });
        if let (Some(t), true) = (text, mods & 7 == 0) {
            down["text"] = json!(t);
        }
        if let Some(c) = command {
            down["commands"] = json!([c]);
        }
        let up = json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": mods });
        let (r1, r2) = tokio::join!(
            self.conn.call("Input.dispatchKeyEvent", down, s),
            self.conn.call("Input.dispatchKeyEvent", up, s),
        );
        r1?;
        r2?;
        Ok(())
    }

    /// The pages open in the browser: (target, title, address), without the browser's own pages.
    async fn pages(&self) -> Result<Vec<(String, String, String)>, String> {
        let r = self.conn.call("Target.getTargets", json!({}), None).await?;
        Ok(r["targetInfos"]
            .as_array()
            .map(|a| a.iter().filter(|t| t["type"] == "page").map(|t| (t["targetId"].as_str().unwrap_or("").to_string(), t["title"].as_str().unwrap_or("").to_string(), t["url"].as_str().unwrap_or("").to_string())).filter(|(_, _, url)| !url.starts_with("devtools://") && !url.starts_with("chrome-extension://")).collect())
            .unwrap_or_default())
    }

    /// The user's tab that the model wants to work in: its title and address, to show the user
    /// before they say yes. None when the number is one of LS Code's own tabs or is not known.
    pub async fn foreign_tab(&mut self, number: u32) -> Option<(String, String)> {
        let tab = self.tab(number)?.clone();
        if tab.mine {
            return None;
        }
        let pages = self.pages().await.ok()?;
        pages.into_iter().find(|(t, _, _)| *t == tab.target).map(|(_, title, url)| (title, url))
    }

    /// Whether a tab belongs to the user (LS Code did not open it).
    #[cfg(test)]
    pub fn is_users(&self, number: u32) -> bool {
        self.tab(number).is_some_and(|t| !t.mine)
    }

    #[cfg(test)]
    pub fn current(&self) -> Option<u32> {
        self.current
    }

    /// For tests: something asked of the page the AI is in.
    #[cfg(test)]
    pub async fn ask(&self, expr: &str) -> Value {
        let Ok(tab) = self.now() else { return Value::Null };
        self.eval(&tab, expr).await.unwrap_or(Value::Null)
    }

    /// For tests: what the pointer in the current page says of itself, or null when there is none.
    #[cfg(test)]
    pub async fn pointer_state(&self) -> Value {
        self.ask("window.__lsp?window.__lsp.state():null").await
    }

    /// For tests: the window the current tab is in, and where it is.
    #[cfg(test)]
    pub async fn window_now(&self) -> Option<(i64, Option<Bounds>)> {
        let tab = self.now().ok()?;
        self.window_of(&tab.target).await.map(|(id, place, _)| (id, place))
    }

    /// For tests: the window this AI has as its own.
    #[cfg(test)]
    pub fn own_window(&self) -> Option<i64> {
        self.window
    }

    /// For tests: how many windows the browser has open.
    #[cfg(test)]
    pub async fn window_count(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        for (target, _, _) in self.pages().await.unwrap_or_default() {
            if let Some((id, _, _)) = self.window_of(&target).await {
                seen.insert(id);
            }
        }
        seen.len()
    }

    /// For tests: moves the AI's own window, as the user would by dragging it.
    #[cfg(test)]
    pub async fn move_own_window(&self, to: Bounds) {
        if let Some(window) = self.window {
            let _ = self.conn.call("Browser.setWindowBounds", json!({ "windowId": window, "bounds": { "left": to[0], "top": to[1], "width": to[2], "height": to[3] } }), None).await;
        }
    }

    /// For tests: minimizes the AI's own window, or brings it back (without bringing it to the front).
    #[cfg(test)]
    pub async fn minimize_own_window(&self, down: bool) {
        if let Some(window) = self.window {
            let _ = self.conn.call("Browser.setWindowBounds", json!({ "windowId": window, "bounds": { "windowState": if down { "minimized" } else { "normal" } } }), None).await;
        }
    }

    /// For tests: whether the current tab counts as showing, asked afresh.
    #[cfg(test)]
    pub async fn showing_now(&mut self) -> bool {
        self.showing = None;
        let Ok(tab) = self.now() else { return false };
        self.is_showing(&tab).await
    }

    /// Lists every tab, giving the user's own a number too, so the model can ask to work in one.
    async fn list_tabs(&mut self) -> Result<String, String> {
        let pages = self.pages().await?;
        // Tabs that were closed are forgotten.
        self.tabs.retain(|t| pages.iter().any(|(target, _, _)| *target == t.target));
        if self.current.is_some_and(|c| self.tab(c).is_none()) {
            self.current = self.tabs.iter().filter(|t| t.mine).map(|t| t.id).next_back();
        }
        let mut out = vec![format!("Tabs in {}:", self.product)];
        for (target, title, url) in &pages {
            let id = match self.tabs.iter().find(|t| t.target == *target) {
                Some(t) => t.id,
                None => {
                    // Known by number, but not attached to: nothing in it is touched or read.
                    let id = self.next_tab;
                    self.next_tab += 1;
                    self.tabs.push(Tab { id, target: target.clone(), session: String::new(), mine: false, keep: false, doc: String::new(), lines: Vec::new(), pointer: None });
                    id
                }
            };
            let t = self.tab(id).cloned().unwrap();
            let whose = if t.mine { "yours" } else if t.session.is_empty() { "the user's" } else { "the user's, handed to you" };
            let here = if self.current == Some(id) { "  <- you are here" } else { "" };
            out.push(format!("  tab {id} ({whose}): {} · {}{here}", clip(if title.is_empty() { "(no title)" } else { title }, 70), clip(url, 110)));
        }
        out.push("Work in the tabs that are yours. Use one of the user's ({\"do\": \"use_tab\", \"tab\": N}) only when they asked you to work in it; they are asked first.".to_string());
        Ok(out.join("\n"))
    }

    /// Runs one step.
    pub async fn step(&mut self, step: &Step, cwd: &std::path::Path) -> Outcome {
        // A thing can be named by what it says instead of by its number: it is looked up first.
        let step = match self.by_name(step).await {
            Ok(Some(found)) => found,
            Ok(None) => step.clone(),
            Err(e) => return bad(e),
        };
        // Passwords, payment details, buttons that spend money or destroy an account, and files
        // that are not the project's given to a site are held for the user's yes unless they
        // switched that off in Settings (sensitive_off, which is false until then). A file of keys
        // or passwords is also held by the guard (guard_off, false until it is switched off).
        self.may_leave.store(true, Ordering::Relaxed);
        if !self.sensitive_off || !self.guard_off {
            if let Some(what) = self.sensitive(&step, cwd).await {
                if !std::mem::take(&mut self.approved) {
                    self.asking = Some(what);
                    return bad("held for the user's yes");
                }
            }
        }
        match self.step_inner(&step, cwd).await {
            Ok(o) => o,
            Err(e) => bad(e),
        }
    }

    /// Whether a step is one the user has to say yes to: typing into a password, payment or
    /// one-time-code field, or pressing a button that pays, orders, moves money or closes an
    /// account, by any step that reaches it (see [`sensitive_reason`]), or giving a site a file
    /// that is not the project's (see [`upload_reason`]). Pages on this computer (a site being
    /// built and tried out) are left alone. Gives what the step would do.
    async fn sensitive(&self, step: &Step, cwd: &std::path::Path) -> Option<String> {
        if step.act == "upload" {
            return self.upload_held(step, cwd).await;
        }
        if self.sensitive_off || !matches!(step.act.as_str(), "type" | "click" | "select" | "press") {
            return None;
        }
        self.may_leave.store(true, Ordering::Relaxed);
        let expr = match (step.act.as_str(), step.num("ref")) {
            // A key that neither types nor presses anything (Tab, Escape, an arrow) is never held.
            ("press", _) if key_effect(step.str("key").unwrap_or("")) == KeyEffect::Other => return None,
            // A key goes to whatever has the keyboard once the step has put it on [ref], as the step
            // itself does next: that is what is asked about (also inside a shadow root or a frame).
            ("press", Some(n)) => format!("(()=>{{const f=window.__lsc.focus({n},false);return f&&f.gone?null:window.__lsc.sense(null)}})()"),
            ("press", None) => "window.__lsc.sense(null)".to_string(),
            (_, Some(n)) => format!("window.__lsc.sense({n})"),
            (_, None) => return None,
        };
        let tab = self.now().ok()?;
        let r = self.eval(&tab, &expr).await.ok()?;
        if step.act == "click" {
            self.may_leave.store(r["button"] == true, Ordering::Relaxed);
        }
        sensitive_reason(step, &r)
    }

    /// Whether giving the page the file of an "upload" step waits for the user's yes. An ordinary
    /// file of the project goes ahead; so does a step that fails by itself (no file there, no
    /// [ref], no tab). A page that cannot be asked where it is counts as a site, not as this computer.
    async fn upload_held(&self, step: &Step, cwd: &std::path::Path) -> Option<String> {
        step.num("ref")?;
        let path = crate::tools::resolve(cwd, step.str("path")?);
        if !path.is_file() {
            return None;
        }
        let worry = upload_worry(cwd, &path)?;
        let tab = self.now().ok()?;
        let r = self.eval(&tab, "({host:location.hostname,proto:location.protocol})").await.unwrap_or(Value::Null);
        upload_reason(&r, &crate::tools::display_path(cwd, &path), &worry, self.sensitive_off, self.guard_off)
    }

    /// Brings the tab LS Code is in to the front, for the user to look at or to do something in themselves.
    async fn show(&mut self) -> Result<String, String> {
        let tab = self.now()?;
        // The tab is the user's to use now: the AI's pointer is taken off it.
        if tab.pointer.is_some() {
            self.pointer(&tab, "gone()", Duration::from_millis(800)).await;
        }
        self.showing = None;
        self.conn.call("Target.activateTarget", json!({ "targetId": tab.target }), None).await?;
        let _ = self.conn.call("Page.bringToFront", json!({}), Some(&tab.session)).await;
        // The user is going to use it, so it is not closed behind their back when the task ends.
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab.id) {
            t.keep = true;
        }
        Ok(format!("Tab {} is now in front in the browser, for the user to see and use. It stays open when the task ends.", tab.id))
    }

    /// For a step that gives `name` and no `ref`: finds the one thing on the page with that name
    /// and gives the step back with its number. The model can then act on a page in the same call
    /// that opens it, when it knows what the thing is called (it wrote the page, or the user said).
    async fn by_name(&mut self, step: &Step) -> Result<Option<Step>, String> {
        let Some(name) = step.str("name").filter(|_| step.num("ref").is_none()) else { return Ok(None) };
        if !matches!(step.act.as_str(), "click" | "hover" | "type" | "select" | "press" | "info" | "upload" | "scroll" | "screenshot") {
            return Ok(None);
        }
        let tab = self.now()?;
        // What kind of thing the step is about narrows the search when several share a name.
        let kind = match step.act.as_str() {
            "type" => "textbox",
            "select" => "select",
            "upload" => "file",
            _ => "",
        };
        let look = |kind: &str| format!("window.__lsc.find({},{})", json!(name), json!(kind));
        let mut r = self.eval(&tab, &look(kind)).await?;
        if r["none"] == true && !kind.is_empty() {
            r = self.eval(&tab, &look("")).await?;
        }
        if let Some(id) = r["id"].as_u64() {
            let mut args = step.args.clone();
            args["ref"] = json!(id);
            return Ok(Some(Step { act: step.act.clone(), args }));
        }
        if let Some(many) = r["many"].as_array() {
            return Err(format!("More than one thing on the page is called {name:?}. Use the number of the one you mean as ref:\n{}", many.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")));
        }
        Err(format!("Nothing on the page is called {name:?}. The page as it is now follows; use the numbers from it."))
    }

    async fn step_inner(&mut self, step: &Step, cwd: &std::path::Path) -> Result<Outcome, String> {
        match step.act.as_str() {
            "open" => {
                // Models name the address in more than one way.
                let raw = ["url", "path", "file", "address", "href", "page"].iter().find_map(|k| step.str(k)).ok_or("\"open\" needs url: the address to go to, or an HTML file of the project.")?;
                // A file in the project can be named as it is ("index.html", "dist/about.html"), so a long
                // path never has to be typed out as an address.
                let named = crate::tools::resolve(cwd, raw);
                let url = if !raw.contains("://") && named.is_file() { crate::design_render::address(cwd, raw)? } else { full_address(raw)? };
                // A tab of the user's is never driven somewhere else by "open": a new one is made.
                let fresh = step.flag("new_tab").unwrap_or(false) || self.current.and_then(|c| self.tab(c)).is_none_or(|t| !t.mine);
                if fresh {
                    self.new_tab().await?;
                }
                if let (Some(keep), Some(now)) = (step.flag("keep"), self.current) {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == now && t.mine) {
                        t.keep = keep;
                    }
                }
                let tab = self.now()?;
                let was = self.eval(&tab, "window.__lsc.doc").await.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                let r = self.conn.call("Page.navigate", json!({ "url": url }), Some(&tab.session)).await?;
                if let Some(e) = r.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty() && *e != "net::ERR_ABORTED") {
                    return Err(format!("{url} could not be opened: {e}."));
                }
                self.settle(&tab, &was, SETTLE_LIMIT).await;
                Ok(good(format!("Opened {}.", clip(&url, 160))))
            }
            "read" => {
                let text = self.reading(true, step.flag("all").unwrap_or(false)).await?;
                Ok(Outcome { ok: true, text, shown: true, ..Outcome::default() })
            }
            "text" => {
                let tab = self.now()?;
                let mut o = json!({});
                if let Some(n) = step.num("ref") {
                    o["ref"] = json!(n);
                }
                if let Some(f) = step.str("find") {
                    o["find"] = json!(f);
                }
                if let Some(n) = step.num("from") {
                    o["from"] = json!(n);
                }
                let r = self.eval(&tab, &format!("window.__lsc.text({o})")).await?;
                if r["gone"] == true {
                    return Err(gone(step));
                }
                let (total, text) = (r["total"].as_u64().unwrap_or(0), r["text"].as_str().unwrap_or(""));
                let head = match (step.str("find"), r["hits"].as_u64()) {
                    (Some(f), Some(0)) => return Ok(Outcome { ok: true, text: format!("The page's text does not contain {f:?}."), shown: true, ..Outcome::default() }),
                    (Some(f), Some(n)) => format!("{n} line{} of the page's text contain{} {f:?}, shown with the lines around {}:", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" }, if n == 1 { "it" } else { "them" }),
                    _ => {
                        let from = r["from"].as_u64().unwrap_or(0);
                        let end = from + text.chars().count() as u64;
                        if end < total { format!("The page's text, characters {from} to {end} of {total} (for more: \"from\": {end}):") } else { "The page's text:".to_string() }
                    }
                };
                Ok(Outcome { ok: true, text: format!("{head}\n{text}"), shown: true, ..Outcome::default() })
            }
            "click" | "hover" => {
                let tab = self.now()?;
                let n = step.target()?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                // With someone watching, the thing is brought into view and the pointer goes to it
                // first. The step then looks for the thing afresh, as it always does.
                let lively = self.approach(&tab, n, false).await;
                let mut p = self.eval(&tab, &format!("window.__lsc.point({n})")).await?;
                if p["gone"] == true {
                    return Err(gone(step));
                }
                if p["hidden"] == true {
                    return Err(format!("[{n}] is on the page but not shown (it has no size), so it cannot be clicked. Something may have to be opened first."));
                }
                if p["disabled"] == true {
                    return Err(format!("[{n}] is switched off (disabled) right now, so clicking it does nothing. Something else on the page has to be filled in or chosen first."));
                }
                // Something on top of it, such as a menu still sliding away: look once more.
                if p["ok"] != true {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    p = self.eval(&tab, &format!("window.__lsc.point({n})")).await?;
                }
                let (x, y) = (p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0));
                if step.act == "hover" {
                    self.glide(&tab, x, y, false, lively).await;
                    self.mouse_over(&tab, x, y).await;
                    self.settle(&tab, &was, Duration::from_millis(800)).await;
                    return Ok(good(format!("Moved the mouse over [{n}].")));
                }
                if p["file"] == true {
                    return Err(format!("[{n}] is a field for choosing a file. Clicking it would open a window only the user can use. Give it the file with {{\"do\": \"upload\", \"ref\": {n}, \"path\": \"...\"}}."));
                }
                // The pointer ends exactly where the mouse is about to be (the page may have moved
                // while it travelled), and marks the click.
                self.glide(&tab, x, y, true, lively).await;
                let note = if p["ok"] == true {
                    self.mouse_click(&tab, x, y, if step.flag("double").unwrap_or(false) { 2 } else { 1 }).await?;
                    String::new()
                } else {
                    // Still covered: the page is told directly that it was clicked.
                    self.eval(&tab, &format!("window.__lsc.poke({n})")).await?;
                    format!(" (Something else lies on top of it: {}. It was clicked directly, without the mouse.)", p["cover"].as_str().unwrap_or("another element"))
                };
                let (moved, url) = self.settle(&tab, &was, SETTLE_LIMIT).await;
                Ok(good(format!("Clicked [{n}].{note}{}", if moved { format!(" The page went to {}.", clip(&url, 160)) } else { String::new() })))
            }
            "type" => {
                let tab = self.now()?;
                let n = step.target()?;
                let text = step.args.get("text").and_then(Value::as_str).ok_or("\"type\" needs text: what to type.")?;
                let clear = step.flag("clear").unwrap_or(true);
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                self.approach(&tab, n, true).await;
                let f = self.eval(&tab, &format!("window.__lsc.focus({n},{clear})")).await?;
                if f["gone"] == true {
                    return Err(gone(step));
                }
                if f["locked"] == true {
                    return Err(format!("[{n}] cannot be typed in right now (it is disabled or read-only)."));
                }
                if f["notfield"] == true || f["nofocus"] == true {
                    // Not a field itself: click it, and type into whatever takes the keys then.
                    let p = self.eval(&tab, &format!("window.__lsc.point({n})")).await?;
                    self.mouse_click(&tab, p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0), 1).await?;
                    tokio::time::sleep(Duration::from_millis(80)).await;
                } else if clear && f["had"] == true && text.is_empty() {
                    self.press(&tab, "Backspace").await?;
                }
                if !text.is_empty() {
                    self.conn.call("Input.insertText", json!({ "text": text }), Some(&tab.session)).await?;
                }
                let submit = step.flag("submit").unwrap_or(false);
                let before_enter = if submit { self.eval(&tab, &format!("window.__lsc.held({n})")).await.ok().and_then(|v| v.as_str().map(str::to_string)) } else { None };
                if submit {
                    self.press(&tab, "Enter").await?;
                }
                let (moved, url) = self.settle(&tab, &was, if submit { SETTLE_LIMIT } else { Duration::from_millis(900) }).await;
                let now = match before_enter {
                    Some(v) => Some(v),
                    None if moved => None,
                    None => self.eval(&tab, &format!("window.__lsc.held({n})")).await.ok().and_then(|v| v.as_str().map(str::to_string)),
                };
                // What the field holds now is the proof; a field that reformats what is typed is not a failure.
                let held = match now {
                    Some(v) if v.starts_with("(filled in") => " It is filled in.".to_string(),
                    Some(v) if !text.is_empty() && v.trim().is_empty() && !moved => " But the field is still empty: the page did not take the text. It may want to be clicked first, or it is not a normal field.".to_string(),
                    Some(v) if v != text && !v.is_empty() => format!(" The field now reads {:?}.", clip(&v, 120)),
                    _ => String::new(),
                };
                Ok(good(format!("Typed into [{n}].{held}{}{}", if submit { " Pressed Enter." } else { "" }, if moved { format!(" The page went to {}.", clip(&url, 160)) } else { String::new() })))
            }
            "press" => {
                let tab = self.now()?;
                let key = step.str("key").ok_or("\"press\" needs key, for example Enter, Escape, ArrowDown or ctrl+a.")?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                if let Some(n) = step.num("ref") {
                    if self.eval(&tab, &format!("window.__lsc.focus({n},false)")).await?["gone"] == true {
                        return Err(gone(step));
                    }
                }
                self.press(&tab, key).await?;
                let (moved, url) = self.settle(&tab, &was, SETTLE_LIMIT).await;
                Ok(good(format!("Pressed {key}.{}", if moved { format!(" The page went to {}.", clip(&url, 160)) } else { String::new() })))
            }
            "select" => {
                let tab = self.now()?;
                let n = step.target()?;
                let want = step.str("option").ok_or("\"select\" needs option: the choice to pick, as it reads in the list.")?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                self.approach(&tab, n, true).await;
                let r = self.eval(&tab, &format!("window.__lsc.pick({n},{})", json!(want))).await?;
                if r["gone"] == true {
                    return Err(gone(step));
                }
                if r["notselect"] == true {
                    return Err(format!("[{n}] is not a plain drop-down list, so \"select\" cannot set it. Click it to open it, read what appears, and click the choice."));
                }
                if r["off"] == true {
                    return Err(format!("{want:?} is in the list but cannot be chosen right now."));
                }
                if let Some(list) = r["none"].as_array() {
                    return Err(format!("[{n}] has no choice like {want:?}. Its choices are: {}.", list.iter().filter_map(Value::as_str).map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ")));
                }
                self.settle(&tab, &was, Duration::from_millis(900)).await;
                Ok(good(format!("Chose {:?} in [{n}].", r["ok"].as_str().unwrap_or(want))))
            }
            "scroll" => {
                let tab = self.now()?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                // With someone watching, the page moves smoothly; it ends where the jump would have.
                let lively = self.is_showing(&tab).await;
                let how = if let Some(n) = step.num("ref") {
                    if lively {
                        self.pointer(&tab, &format!("aim({n})"), Duration::from_millis(1500)).await;
                    }
                    if self.eval(&tab, &format!("window.__lsc.box({n})")).await?.is_null() {
                        return Err(gone(step));
                    }
                    format!("to [{n}]")
                } else {
                    let to = step.str("to").unwrap_or("down").to_lowercase();
                    let js = match to.as_str() {
                        "top" => "scrollTo({top:0,behavior:'instant'})",
                        "bottom" => "scrollTo({top:document.documentElement.scrollHeight,behavior:'instant'})",
                        "up" => "scrollBy({top:-innerHeight*0.85,behavior:'instant'})",
                        "down" => "scrollBy({top:innerHeight*0.85,behavior:'instant'})",
                        _ => return Err("\"scroll\" takes to: \"down\", \"up\", \"top\" or \"bottom\", or ref: a thing to bring into view.".to_string()),
                    };
                    let smoothly = lively && self.pointer(&tab, &format!("scroll({})", json!(to)), Duration::from_millis(2000)).await.is_some_and(|r| r["ok"] == true);
                    // Top and bottom are gone to once more at the end: a page that grew while it
                    // scrolled is still taken all the way.
                    if !smoothly || matches!(to.as_str(), "top" | "bottom") {
                        self.eval(&tab, js).await?;
                    }
                    match to.as_str() {
                        "top" => "to the top".to_string(),
                        "bottom" => "to the bottom".to_string(),
                        other => other.to_string(),
                    }
                };
                // Pages that load more as they are scrolled get a moment to do it.
                self.settle(&tab, &was, Duration::from_millis(1200)).await;
                Ok(good(format!("Scrolled {how}.")))
            }
            "wait" => {
                let tab = self.now()?;
                let (appear, vanish) = (step.str("for"), step.str("gone"));
                // Waiting for words has ten seconds unless told otherwise; a plain pause is short unless told otherwise.
                let secs = step.args.get("seconds").and_then(Value::as_f64).unwrap_or(if appear.is_some() || vanish.is_some() { 10.0 } else { 1.5 }).clamp(0.2, 60.0);
                if appear.is_none() && vanish.is_none() {
                    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
                    return Ok(good(format!("Waited {secs} seconds.")));
                }
                let began = Instant::now();
                loop {
                    let there = |t: &str| format!("window.__lsc.has({})", json!(t));
                    let ok = match (appear, vanish) {
                        (Some(t), _) => self.eval(&tab, &there(t)).await.ok() == Some(json!(true)),
                        (_, Some(t)) => self.eval(&tab, &there(t)).await.ok() == Some(json!(false)),
                        _ => true,
                    };
                    if ok {
                        return Ok(good(match (appear, vanish) {
                            (Some(t), _) => format!("{t:?} is on the page now (after {:.1} s).", began.elapsed().as_secs_f64()),
                            (_, Some(t)) => format!("{t:?} is gone from the page (after {:.1} s).", began.elapsed().as_secs_f64()),
                            _ => String::new(),
                        }));
                    }
                    if began.elapsed().as_secs_f64() >= secs {
                        return Err(match (appear, vanish) {
                            (Some(t), _) => format!("{t:?} did not appear on the page within {secs} seconds."),
                            (_, Some(t)) => format!("{t:?} was still on the page after {secs} seconds."),
                            _ => String::new(),
                        });
                    }
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
            }
            "back" | "forward" | "reload" => {
                let tab = self.now()?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                if step.act == "reload" {
                    self.conn.call("Page.reload", json!({}), Some(&tab.session)).await?;
                } else {
                    let h = self.conn.call("Page.getNavigationHistory", json!({}), Some(&tab.session)).await?;
                    let at = h["currentIndex"].as_i64().unwrap_or(0);
                    let want = if step.act == "back" { at - 1 } else { at + 1 };
                    let Some(entry) = h["entries"].as_array().and_then(|e| usize::try_from(want).ok().and_then(|i| e.get(i))) else {
                        return Err(format!("There is no page to go {} to in this tab.", step.act));
                    };
                    self.conn.call("Page.navigateToHistoryEntry", json!({ "entryId": entry["id"] }), Some(&tab.session)).await?;
                }
                let (_, url) = self.settle(&tab, &was, SETTLE_LIMIT).await;
                Ok(good(format!("{} Now at {}.", match step.act.as_str() { "back" => "Went back.", "forward" => "Went forward.", _ => "Loaded the page again." }, clip(&url, 160))))
            }
            "tabs" => {
                let text = self.list_tabs().await?;
                Ok(Outcome { ok: true, text, shown: true, ..Outcome::default() })
            }
            "show" => Ok(Outcome { ok: true, text: self.show().await?, shown: true, ..Outcome::default() }),
            "device" => {
                let tab = self.now()?;
                if !tab.mine {
                    return Err("The size of the user's own tab is not changed. Open the page in a tab of your own first.".to_string());
                }
                let want = step.str("size").or(step.str("name")).unwrap_or("").trim().to_lowercase();
                let custom = want.split_once(['x', '×']).and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)));
                let (w, h, mobile, label) = match (want.as_str(), custom) {
                    ("phone" | "mobile", _) => (390, 844, true, "a phone (390 x 844, touch)".to_string()),
                    ("tablet", _) => (820, 1180, true, "a tablet (820 x 1180, touch)".to_string()),
                    ("laptop", _) => (1366, 768, false, "a laptop (1366 x 768)".to_string()),
                    ("desktop" | "reset" | "off" | "", _) => (0, 0, false, String::new()),
                    (_, Some((w, h))) if (200..=4000).contains(&w) && (200..=4000).contains(&h) => (w, h, w < 700, format!("{w} x {h}")),
                    _ => return Err("\"device\" needs size: phone, tablet, laptop, desktop (back to normal), or a width and height like 1024x768.".to_string()),
                };
                let was = tab.doc.clone();
                let s = Some(tab.session.as_str());
                if w == 0 {
                    let (r1, _) = tokio::join!(
                        self.conn.call("Emulation.clearDeviceMetricsOverride", json!({}), s),
                        self.conn.call("Emulation.setTouchEmulationEnabled", json!({ "enabled": false }), s),
                    );
                    r1?;
                    self.settle(&tab, &was, Duration::from_millis(900)).await;
                    return Ok(good("The page is shown at its normal size again."));
                }
                let (r1, _) = tokio::join!(
                    self.conn.call("Emulation.setDeviceMetricsOverride", json!({ "width": w, "height": h, "deviceScaleFactor": if mobile { 2 } else { 1 }, "mobile": mobile }), s),
                    self.conn.call("Emulation.setTouchEmulationEnabled", json!({ "enabled": mobile }), s),
                );
                r1?;
                self.settle(&tab, &was, Duration::from_millis(1200)).await;
                Ok(good(format!("The page is now shown as on {label}. Only this tab is affected; {{\"do\": \"device\", \"size\": \"desktop\"}} puts it back.")))
            }
            "use_tab" => {
                let number = step.num("tab").ok_or("\"use_tab\" needs tab: the tab's number from {\"do\": \"tabs\"}.")? as u32;
                let Some(tab) = self.tab(number).cloned() else { return Err(format!("There is no tab {number}. List them with {{\"do\": \"tabs\"}}.")) };
                if tab.session.is_empty() {
                    // The user's tab, now handed over: it is attached to where it is, and stays in the background or front as it was.
                    let target = tab.target.clone();
                    self.tabs.retain(|t| t.id != number);
                    let fresh = self.attach(&target, false).await?;
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == fresh) {
                        t.id = number;
                    }
                }
                self.current = Some(number);
                Ok(good(format!("Now working in tab {number}.")))
            }
            "close" => {
                let number = match step.num("tab") {
                    Some(n) => n as u32,
                    None => self.current.ok_or("No tab is open.")?,
                };
                let Some(tab) = self.tab(number).cloned() else { return Err(format!("There is no tab {number}.")) };
                // Only tabs LS Code opened, or one the user handed over, are LS Code's to close.
                if !tab.mine && tab.session.is_empty() {
                    return Err(format!("Tab {number} is the user's own tab. LS Code closes only the tabs it opened itself."));
                }
                self.note_place(&tab.target).await;
                self.conn.call("Target.closeTarget", json!({ "targetId": tab.target }), None).await?;
                self.gone_for_good(std::slice::from_ref(&tab.target)).await;
                self.tabs.retain(|t| t.id != number);
                if self.current == Some(number) {
                    self.current = self.tabs.iter().filter(|t| t.mine).map(|t| t.id).next_back();
                }
                Ok(Outcome { ok: true, text: format!("Closed tab {number}.{}", match self.current { Some(c) => format!(" Now in tab {c}."), None => " No tab of yours is open now.".to_string() }), shown: self.current.is_none(), ..Outcome::default() })
            }
            "screenshot" => {
                let tab = self.now()?;
                let mut params = json!({ "format": "jpeg", "quality": 72, "optimizeForSpeed": true });
                if let Some(n) = step.num("ref") {
                    let b = self.eval(&tab, &format!("window.__lsc.box({n})")).await?;
                    let Some(b) = b.as_array().filter(|b| b.len() >= 4) else { return Err(gone(step)) };
                    let f = |i: usize| b[i].as_f64().unwrap_or(0.0);
                    // The clip is measured from the top left corner of the whole page, and so is the box.
                    // (Measured from the window's corner, it cut out whatever lay a scroll's worth above
                    // the thing, or nothing at all.) A very tall thing is cut off, as a long page is.
                    params["clip"] = json!({ "x": f(0).max(0.0), "y": f(1).max(0.0), "width": f(2).max(1.0), "height": f(3).clamp(1.0, 6000.0), "scale": 1 });
                    // A thing that is not all on the screen (taller than the window, or held off it) is
                    // drawn beyond the window for the picture, or what is off the screen comes out blank.
                    // Only then: drawing beyond the window tells the page its window was resized, and a
                    // page may answer that by closing the menu the picture was to show.
                    if b.get(4).and_then(Value::as_bool) != Some(true) {
                        params["captureBeyondViewport"] = json!(true);
                    }
                } else if step.flag("full").unwrap_or(false) {
                    params["captureBeyondViewport"] = json!(true);
                    let m = self.conn.call("Page.getLayoutMetrics", json!({}), Some(&tab.session)).await?;
                    let c = &m["cssContentSize"];
                    // A very long page is cut off, so the picture stays a size a model can take.
                    params["clip"] = json!({ "x": 0, "y": 0, "width": c["width"].as_f64().unwrap_or(1280.0), "height": c["height"].as_f64().unwrap_or(800.0).min(6000.0), "scale": 1 });
                }
                // The picture is of the page, for the AI to look at: its own pointer is not in it.
                let hidden = self.looks.pointer && tab.pointer.is_some() && self.pointer(&tab, "hide(true)", Duration::from_millis(600)).await == Some(json!(true));
                // A picture is made from what the tab last drew. A tab in front draws all the time. A
                // tab that is not in front draws rarely, and now and then not at all: the picture
                // then takes seconds, or shows the page as it was before its latest change (the
                // browser hands over the last thing it drew). So the tab is made to draw while the
                // picture is taken: a screencast does that, and nothing of it is kept. The page is
                // given two frames to put what it shows now on the screen, and then the picture
                // is asked for.
                //
                // Before, a picture that did not come in four seconds was asked for again "not
                // from the surface", which always answers. But what it answers with, in a tab
                // that is not in front, is the whole view in black, whatever part was asked for:
                // the AI was handed a black picture and told it was the page.
                let s = Some(tab.session.as_str());
                // A tab actually visible on screen is already painting frames, so skip the screencast + rAF warmup.
                let live_visible = !self.looks.always && self.is_showing(&tab).await;
                if !live_visible {
                    let _ = self.conn.call_within("Page.startScreencast", json!({ "format": "jpeg", "quality": 10, "maxWidth": 32, "maxHeight": 32, "everyNthFrame": 1 }), s, Duration::from_secs(3)).await;
                    let drawn = "new Promise(r=>{let d=0;requestAnimationFrame(()=>requestAnimationFrame(()=>{d=1;r(1)}));setTimeout(()=>{d||r(0)},1500)})";
                    let _ = self.conn.call_within("Runtime.evaluate", json!({ "expression": drawn, "awaitPromise": true, "returnByValue": true }), s, Duration::from_secs(3)).await;
                }
                let taken = self.conn.call_within("Page.captureScreenshot", params, s, Duration::from_secs(12)).await;
                if !live_visible {
                    let _ = self.conn.call_within("Page.stopScreencast", json!({}), s, Duration::from_secs(3)).await;
                }
                if hidden {
                    self.pointer(&tab, "hide(false)", Duration::from_millis(600)).await;
                }
                let r = taken?;
                let data = r["data"].as_str().ok_or("The browser gave no picture.")?;
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "The browser's picture could not be read.".to_string())?;
                let dir = crate::settings::home_dir().join("uploads");
                tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("could not create {}: {e}", dir.display()))?;
                let path = dir.join(format!("browser-{}.jpg", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")));
                tokio::fs::write(&path, &bytes).await.map_err(|e| format!("could not save the picture: {e}"))?;
                let _ = cwd;
                Ok(Outcome { ok: true, text: format!("Took a picture of {} ({} KB), saved as {}.", if step.num("ref").is_some() { "that part of the page" } else { "the page" }, bytes.len() / 1024, path.display()), picture: Some((path, format!("data:image/jpeg;base64,{data}"))), shown: false })
            }
            "info" => {
                let tab = self.now()?;
                let n = step.target()?;
                let r = self.eval(&tab, &format!("window.__lsc.info({n})")).await?;
                if r["gone"] == true {
                    return Err(gone(step));
                }
                let attrs = r["attrs"].as_object().map(|m| m.iter().map(|(k, v)| format!("  {k} = {}", v.as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                let options = r["options"].as_array().map(|o| format!("\nChoices: {}", o.iter().filter_map(Value::as_str).map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", "))).unwrap_or_default();
                let b = &r["box"];
                Ok(Outcome { ok: true, text: format!("[{n}] is a <{}> at {}, {} on screen, {} wide and {} high.\n{attrs}{options}\nText: {}\nHTML: {}", r["tag"].as_str().unwrap_or("?"), b[0], b[1], b[2], b[3], r["text"].as_str().unwrap_or(""), r["html"].as_str().unwrap_or("")), shown: true, ..Outcome::default() })
            }
            "upload" => {
                let tab = self.now()?;
                let n = step.target()?;
                let raw = step.str("path").ok_or("\"upload\" needs path: the file to give the field.")?;
                let path = crate::tools::resolve(cwd, raw);
                if !path.is_file() {
                    return Err(format!("There is no file at {}.", crate::tools::display_path(cwd, &path)));
                }
                self.approach(&tab, n, true).await;
                let r = self.conn.call("Runtime.evaluate", json!({ "expression": format!("window.__lsc&&window.__lsc.el({n})"), "returnByValue": false }), Some(&tab.session)).await?;
                let Some(object) = r["result"].get("objectId").and_then(Value::as_str) else { return Err(gone(step)) };
                self.conn.call("DOM.setFileInputFiles", json!({ "files": [path.to_string_lossy()], "objectId": object }), Some(&tab.session)).await.map_err(|e| format!("[{n}] did not take the file ({e}). \"upload\" works on a field for choosing a file; look for one with {{\"do\": \"read\"}}."))?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                self.settle(&tab, &was, Duration::from_millis(1200)).await;
                Ok(good(format!("Gave [{n}] the file {}.", crate::tools::display_path(cwd, &path))))
            }
            "js" => {
                let tab = self.now()?;
                let code = step.args.get("code").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).ok_or("\"js\" needs code: the JavaScript to run in the page.")?;
                let was = self.eval(&tab, "window.__lsc.doc").await?.as_str().unwrap_or("").to_string();
                // An expression gives its value; statements give what they return.
                let wrapped = format!("(async()=>{{const __f=async()=>{{{code}\n}};let __v;try{{__v=await (0,eval)({})}}catch(e){{if(!(e instanceof SyntaxError))throw e;__v=await __f()}}return typeof __v==='string'?__v:JSON.stringify(__v,null,1)}})()", json!(code));
                let v = self.eval(&tab, &wrapped).await.map_err(|e| format!("The script raised an error: {e}"))?;
                self.settle(&tab, &was, Duration::from_millis(900)).await;
                let text = v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { "undefined".to_string() } else { v.to_string() });
                Ok(Outcome { ok: true, text: format!("The script returned:\n{}", clip(&text, 8000)), ..Outcome::default() })
            }
            "console" | "network" => {
                let tab = self.now()?;
                let lines: Vec<String> = {
                    let seen = self.conn.seen.lock().unwrap();
                    let list = if step.act == "console" { seen.console.get(&tab.session) } else { seen.network.get(&tab.session) };
                    list.map(|l| l.iter().cloned().collect()).unwrap_or_default()
                };
                let text = if lines.is_empty() {
                    if step.act == "console" { "The page has written nothing to its console since LS Code started working in this tab.".to_string() } else { "No request in this tab has failed since LS Code started working in it.".to_string() }
                } else if step.act == "console" {
                    format!("The page's console, oldest first ({} lines):\n{}", lines.len(), lines.join("\n"))
                } else {
                    format!("Requests that failed in this tab, oldest first ({}):\n{}", lines.len(), lines.join("\n"))
                };
                Ok(Outcome { ok: true, text, shown: true, ..Outcome::default() })
            }
            other => Err(format!("There is no browser step called \"{other}\".")),
        }
    }

    /// Runs the steps in order and stops at the first that fails. What comes back is one line per
    /// step and then the page as it is now, in the shortest form that says it all.
    pub async fn run(&mut self, steps: &[Step], cwd: &std::path::Path) -> (bool, String, Vec<(PathBuf, String)>) {
        let mut out: Vec<String> = Vec::new();
        let mut pictures = Vec::new();
        let (mut ok, mut shown) = (true, false);
        let timing = std::env::var_os("LSCODE_BROWSER_TIMING").is_some();
        for (i, step) in steps.iter().enumerate() {
            let began = Instant::now();
            let mut o = self.step(step, cwd).await;
            if let Some(what) = self.asking.take() {
                self.pending = Some((i, what));
                return (false, out.join("\n"), pictures);
            }
            if timing {
                o.text.push_str(&format!(" ({} ms)", began.elapsed().as_millis()));
            }
            shown = o.shown;
            let lead = if steps.len() > 1 { format!("{}. ", i + 1) } else { String::new() };
            if let Some(p) = o.picture {
                pictures.push(p);
            }
            if !o.ok {
                ok = false;
                out.push(format!("{lead}FAILED: {}", o.text));
                if i + 1 < steps.len() {
                    out.push(format!("The {} after it {} not run.", if steps.len() - i - 1 == 1 { "step".to_string() } else { format!("{} steps", steps.len() - i - 1) }, if steps.len() - i - 1 == 1 { "was" } else { "were" }));
                }
                shown = false;
                break;
            }
            out.push(format!("{lead}{}", o.text));
            if let Ok(tab) = self.now() {
                let more = self.happened(&tab).await;
                out.extend(more);
            }
        }
        // The page as it is now, unless the last step already showed what there is to see. After a step that
        // failed it is given whole, so the model can go on from it without asking again.
        if !shown && self.current.is_some() {
            let began = Instant::now();
            match self.reading(!ok, false).await {
                Ok(page) if timing => out.push(format!("\n{page}\n(read in {} ms)", began.elapsed().as_millis())),
                Ok(page) => out.push(format!("\n{page}")),
                Err(e) if ok => out.push(format!("\n(The page could not be read: {e})")),
                Err(_) => {}
            }
        }
        out.extend(self.tidy_tabs().await);
        (ok, out.join("\n"), pictures)
    }
}

/// Whether a host is this computer: a site being built and tried out, where test logins and test
/// payments are ordinary work.
pub fn local_host(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']).to_lowercase();
    h == "localhost" || h == "::1" || h.starts_with("127.") || h.ends_with(".localhost") || h.ends_with(".test")
}

/// What a pressed key does that the hold on sensitive steps has to know about.
#[derive(Debug, Clone, Copy, PartialEq)]
enum KeyEffect {
    /// Nothing the hold cares about: Tab, Escape, the arrows, Backspace, Delete, ctrl+a, a key it does not know.
    Other,
    /// Puts something into a field: a letter or a digit, or a paste (ctrl+v, cmd+v).
    Types,
    /// Space: a space typed into a field, or a press of the button that has the keyboard.
    Space,
    /// Enter: a press of the button or link that has the keyboard, or the form of the field that has it sent.
    Enter,
}

fn key_effect(combo: &str) -> KeyEffect {
    let Ok((mods, key)) = parse_keys(combo) else { return KeyEffect::Other };
    let Some((name, _, _, _)) = key_parts(&key) else { return KeyEffect::Other };
    // ctrl or meta held: the browser's own commands, of which only paste puts anything in.
    let command = mods & 6 != 0;
    match name.as_str() {
        "Enter" => KeyEffect::Enter,
        " " if !command => KeyEffect::Space,
        k if command => if k.eq_ignore_ascii_case("v") { KeyEffect::Types } else { KeyEffect::Other },
        k if mods & 1 == 0 && k.chars().count() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => KeyEffect::Types,
        _ => KeyEffect::Other,
    }
}

/// Why a step has to wait for the user's yes, from what the page said of the thing it acts on
/// (`window.__lsc.sense`; for a key, of what has the keyboard once the step has put it there), or
/// None when it can go ahead. Every way a step reaches the same control is held alike: a button
/// pressed by a click, by Enter or Space, or by "type" (which clicks what is not a field); a form
/// sent by Enter in one of its fields, which presses the form's default button (HTML, implicit
/// submission); a password, payment detail or one-time code typed, keyed in or pasted.
fn sensitive_reason(step: &Step, r: &Value) -> Option<String> {
    let (host, proto) = (r["host"].as_str().unwrap_or(""), r["proto"].as_str().unwrap_or(""));
    if proto == "file:" || local_host(host) {
        return None;
    }
    let place = if host.is_empty() { "this page".to_string() } else { host.to_string() };
    let secret = || {
        if r["pw"] == true {
            Some(format!("type into a password field on {place}"))
        } else if r["card"] == true {
            Some(format!("type payment or bank details on {place}"))
        } else if r["otp"] == true {
            Some(format!("type a one-time code on {place}"))
        } else {
            None
        }
    };
    let label = r["label"].as_str().unwrap_or("");
    let press = || (r["button"] == true && commits(label)).then(|| format!("press \"{}\" on {place}", clip(label, 60)));
    let sub = r["sub"].as_str().unwrap_or("");
    let send = || commits(sub).then(|| format!("press \"{}\" on {place} (Enter in a field of its form presses it)", clip(sub, 60)));
    match step.act.as_str() {
        "click" => press(),
        "type" => secret().or_else(press).or_else(|| if step.flag("submit").unwrap_or(false) { send() } else { None }),
        "press" => {
            let key = step.str("key").unwrap_or("");
            let typed = || if r["field"] == true { secret() } else { None };
            match key_effect(key) {
                KeyEffect::Other => None,
                // Inside a frame from another site nothing can be seen of what the key goes into: a card
                // field of a payment provider is just such a frame.
                _ if r["frame"] == true => Some(format!("press {key} inside a frame from another site on {place}, where LS Code cannot see what it goes into")),
                KeyEffect::Types => typed(),
                KeyEffect::Space => typed().or_else(press),
                KeyEffect::Enter => press().or_else(send),
            }
        }
        _ => None,
    }
}

/// Why a file given to a page by "upload" may be one the user would not hand over. The page
/// gets every byte of it, while the model itself is never shown a secret (the secret firewall).
#[derive(Debug, Clone, PartialEq)]
enum UploadWorry {
    /// It is where keys, passwords or sign-ins are kept (`guard::credential_file`), in words.
    Keys(String),
    /// Its name says it holds secrets: an environment file, a private key, a store of keys.
    Secret,
    /// It is not in the project folder (nor among the pictures in LS Code's uploads folder).
    Outside,
}

/// What, if anything, is worrying about giving a page this file. None for an ordinary file of
/// the project, or a picture the user pasted or the browser took (LS Code's uploads folder).
fn upload_worry(cwd: &std::path::Path, path: &std::path::Path) -> Option<UploadWorry> {
    if let Some(why) = crate::guard::credential_file(path) {
        return Some(UploadWorry::Keys(why));
    }
    if secret_file_name(path) {
        return Some(UploadWorry::Secret);
    }
    let uploads = crate::settings::home_dir().join("uploads");
    (!crate::tools::inside(cwd, path) && !crate::tools::inside(&uploads, path)).then_some(UploadWorry::Outside)
}

/// Whether a file's name says it holds secrets: `.env` and its kinds (not the example kept to be
/// shared), private keys and stores of keys and certificates, and the files tools keep their
/// passwords in. The name is read as written and as the file that is really opened is called,
/// so a link, a short (8.3) name, or a Windows name with dots or spaces at its end
/// (`server.pem.` opens `server.pem`) is taken for the file it stands for.
fn secret_file_name(path: &std::path::Path) -> bool {
    let resolved = crate::tools::canonical_or_ancestor(path);
    [path, resolved.as_path()].iter().any(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        secret_name(&name) || (cfg!(windows) && secret_name(windows_name(&name)))
    })
}

/// A file's name as Windows opens it: without the dots and spaces at its end, and without a
/// `:stream` after it, so `id_rsa.`, `.env ` and `server.pem::$DATA` are the files themselves.
fn windows_name(name: &str) -> &str {
    name.split(':').next().unwrap_or("").trim_end_matches(['.', ' '])
}

/// Whether a file name, in small letters, is one of the names `secret_file_name` looks for.
fn secret_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let env = name == ".env" || (name.starts_with(".env.") && !matches!(ext, "example" | "sample" | "template" | "dist"));
    env || matches!(ext, "pem" | "key" | "p12" | "pfx" | "jks" | "keystore" | "ppk")
        || matches!(name, "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519" | "id_ecdsa_sk" | "id_ed25519_sk" | ".npmrc" | ".pypirc" | ".netrc" | "_netrc" | ".git-credentials")
}

/// Why giving a page a file waits for the user's yes, or None when it can go ahead. `r` says
/// where the page is (host, proto), `shown` is the file as the user reads it. Pages on this
/// computer, and files, are the user's own work, as for every sensitive step. A file of keys is
/// held while the guard is on or the hold on sensitive steps is (`guard_off`, `hold_off` say they
/// are off); a file of secrets, or one from outside the project, while the hold is on.
fn upload_reason(r: &Value, shown: &str, worry: &UploadWorry, hold_off: bool, guard_off: bool) -> Option<String> {
    let (host, proto) = (r["host"].as_str().unwrap_or(""), r["proto"].as_str().unwrap_or(""));
    if proto == "file:" || local_host(host) {
        return None;
    }
    let (held, why) = match worry {
        UploadWorry::Keys(why) => (!hold_off || !guard_off, why.as_str()),
        UploadWorry::Secret => (!hold_off, "its name says it holds secrets, such as passwords or keys"),
        UploadWorry::Outside => (!hold_off, "it is not in the project folder"),
    };
    let place = if host.is_empty() { "this page" } else { host };
    held.then(|| format!("give the file {shown} to {place} ({why})"))
}

/// Whether a button's words say that pressing it pays, orders, moves money or closes an account.
/// An icon's name or a mark before the words ("lock Pay $49.00", "🔒 Pay") and a yes before them
/// ("Yes, delete my account", "Confirm & pay") do not hide what it does; words that say not to
/// ("Don't pay now", "Cancel payment", "No, keep my account") are not taken for it.
pub fn commits(label: &str) -> bool {
    const WORDS: &[&str] = &[
        "pay", "pay now", "buy", "buy now", "purchase", "order now", "place order", "place your order", "submit order", "complete order", "complete purchase", "confirm order", "confirm purchase", "confirm payment", "confirm and pay",
        "checkout", "check out", "proceed to checkout", "subscribe", "start subscription", "upgrade", "donate", "send money", "send payment", "transfer", "withdraw", "delete account", "delete my account", "close account", "close my account", "deactivate account",
        "complete payment", "submit payment", "make payment", "make a payment", "authorize payment", "authorise payment", "deactivate my account",
    ];
    // Unmistakable wherever they stand on a short label, as whole words.
    const ANYWHERE: &[&str] = &[
        "pay now", "buy now", "order now", "place order", "place your order", "submit order", "complete order", "complete purchase", "complete payment", "submit payment", "make payment", "make a payment", "authorize payment", "authorise payment",
        "confirm order", "confirm purchase", "confirm payment", "confirm and pay", "send money", "send payment", "start subscription", "delete account", "delete my account", "close account", "close my account", "deactivate account", "deactivate my account",
    ];
    // A yes said before what the button does.
    const YES: &[&str] = &["yes", "ok", "okay", "sure", "confirm", "and", "permanently", "i understand", "i agree", "agree", "accept"];
    // Words that say the button does not do it.
    const NO: &[&str] = &["don't", "don’t", "dont", "do not", "never", "cancel", "no", "not", "skip", "keep"];
    let alnum = |c: char| c.is_alphanumeric();
    let word_at_start = |s: &str, w: &str| s.strip_prefix(w).is_some_and(|rest| !rest.starts_with(alnum));
    let whole = |l: &str, w: &str| l.match_indices(w).any(|(i, _)| !l[..i].ends_with(alnum) && !l[i + w.len()..].starts_with(alnum));
    let joined = label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    // An icon or a mark before the words.
    let l = joined.trim_start_matches(|c: char| !c.is_alphanumeric());
    let mut s = l;
    for _ in 0..4 {
        if NO.iter().any(|w| word_at_start(s, w)) {
            return false;
        }
        if WORDS.iter().any(|w| s == *w || s.strip_prefix(w).is_some_and(|rest| rest.starts_with([' ', ':', '(', '$', '€', '£', '¥', '₹', '!', '.', ',']))) {
            return true;
        }
        match YES.iter().find_map(|w| s.strip_prefix(w).filter(|rest| !rest.starts_with(alnum))) {
            Some(rest) => s = rest.trim_start_matches(|c: char| !c.is_alphanumeric()),
            None => break,
        }
    }
    // An icon's name before the words ("lock Pay $49.00", "shopping_cart Buy now"): a short label
    // that says it outright, with nothing in it that says not to.
    if l.split(' ').count() > 6 || l.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’').any(|w| NO.contains(&w)) {
        return false;
    }
    let pays_an_amount = l.match_indices("pay").any(|(i, _)| !l[..i].ends_with(alnum) && l[i + 3..].trim_start().starts_with(|c: char| c.is_ascii_digit() || "$€£¥₹".contains(c)));
    pays_an_amount || ANYWHERE.iter().any(|w| whole(l, w))
}

/// The address the model gave, as one a browser opens. A bare name gets https (http for this
/// computer's own addresses). Anything that is not a web page or a file is refused: a
/// "javascript:" address would run code, and other kinds start other programs.
pub fn full_address(raw: &str) -> Result<String, String> {
    const REFUSED: &str = "Only http, https and file addresses can be opened.";
    let raw = raw.trim();
    let lower = raw.to_lowercase();
    if lower == "about:blank" || lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://") {
        return Ok(raw.to_string());
    }
    if lower.contains("://") {
        return Err(REFUSED.to_string());
    }
    // "name:rest" is a kind of address unless the rest is a port number ("localhost:3000").
    if let Some((scheme, rest)) = lower.split_once(':') {
        let is_port = rest.split('/').next().is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if !is_port && !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-') {
            return Err(REFUSED.to_string());
        }
    }
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return Err("That is not an address. Give one like example.com/page or http://localhost:3000.".to_string());
    }
    let local = lower.starts_with("localhost") || lower.starts_with("127.") || lower.starts_with("[::1]") || lower.starts_with("192.168.") || lower.starts_with("10.");
    Ok(format!("{}://{raw}", if local { "http" } else { "https" }))
}

fn gone(step: &Step) -> String {
    format!("There is no [{}] on the page now: either the page changed since you read it, or you have not read this page yet. The page as it is now follows; use the numbers from it.", step.num("ref").unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_that_does_not_start_says_why() {
        // What Chrome prints when it is started as root on Linux with its sandbox on, then quits.
        let said = "[419:419:1220/031925.166437:ERROR:content/browser/zygote_host/zygote_host_impl_linux.cc:101] Running as root without --no-sandbox is not supported. See https://crbug.com/638180.\n";
        let text = not_ready(Some("exit status: 1"), said);
        assert!(text.starts_with("The browser was started but did not get ready in 20 seconds."), "{text}");
        assert!(text.contains("It stopped (exit status: 1)."), "{text}");
        assert!(text.contains("Running as root without --no-sandbox is not supported"), "{text}");
        // A browser that printed nothing and is still running: the message is as it always was.
        assert_eq!(not_ready(None, " \n\n"), "The browser was started but did not get ready in 20 seconds.");
        // Only the last lines are told, and never more than a short paragraph of them.
        let many: String = (1..=50).map(|i| format!("line {i}\n")).collect();
        let text = not_ready(None, &many);
        assert!(text.ends_with("line 47 / line 48 / line 49 / line 50"), "{text}");
        let long = format!("{}\n", "é".repeat(3000));
        assert!(not_ready(None, &long).chars().count() < 900);
    }

    #[test]
    fn only_the_end_of_what_the_browser_prints_is_kept() {
        let mut kept = String::new();
        for i in 0..2000 {
            keep_tail(&mut kept, &format!("line {i} éé\n"));
        }
        assert!(kept.len() <= KEEP_SAID, "{}", kept.len());
        assert!(kept.ends_with("line 1999 éé\n"));
        assert!(!kept.contains("line 0 "));
        // A cut that would fall inside a character moves to the next one (two-byte characters, then
        // one byte, so the plain cut lands in the middle of a character).
        let mut kept = String::new();
        keep_tail(&mut kept, &format!("{}a", "é".repeat(KEEP_SAID)));
        assert!(kept.len() <= KEEP_SAID, "{}", kept.len());
        assert!(kept.ends_with('a') && kept.trim_end_matches('a').chars().all(|c| c == 'é'));
    }

    #[test]
    fn a_crew_is_laid_out_side_by_side_on_the_screen() {
        let screen: Bounds = [0, 0, 1920, 1032];
        // One robot: one window, no larger than is comfortable to read.
        assert_eq!(place_in_grid(0, 1, screen), [0, 0, 1280, 900]);
        // Two: left and right halves.
        assert_eq!(place_in_grid(0, 2, screen), [0, 0, 960, 900]);
        assert_eq!(place_in_grid(1, 2, screen), [960, 0, 960, 900]);
        // Four: a square of four, each its quarter.
        assert_eq!(place_in_grid(0, 4, screen), [0, 0, 960, 516]);
        assert_eq!(place_in_grid(1, 4, screen), [960, 0, 960, 516]);
        assert_eq!(place_in_grid(2, 4, screen), [0, 516, 960, 516]);
        assert_eq!(place_in_grid(3, 4, screen), [960, 516, 960, 516]);
        // Five and six: three across, two down.
        assert_eq!(place_in_grid(4, 5, screen), [640, 516, 640, 516]);
        assert_eq!(place_in_grid(5, 6, screen), [1280, 516, 640, 516]);
        // A screen that does not start at the corner (a second monitor, a bar on the left).
        assert_eq!(place_in_grid(1, 2, [1920, 40, 1600, 860]), [2720, 40, 800, 860]);
        // No window is ever outside the free area, however many robots there are.
        for count in 1..=12 {
            for index in 0..count {
                let [l, t, w, h] = place_in_grid(index, count, screen);
                assert!(l >= 0 && t >= 0 && w >= 480 && h >= 360, "{index} of {count}: {l},{t} {w}x{h}");
                assert!(l < 1920 && t < 1032, "{index} of {count} starts on the screen: {l},{t}");
            }
        }
        // Every robot of a crew has a cell of its own.
        for count in 1..=9 {
            let mut cells: Vec<(i64, i64)> = (0..count).map(|i| place_in_grid(i, count, screen)).map(|b| (b[0], b[1])).collect();
            cells.sort();
            cells.dedup();
            assert_eq!(cells.len(), count, "{count} robots");
        }
        // A number that does not fit (a robot removed since) still lands in a cell.
        assert_eq!(place_in_grid(7, 2, screen), place_in_grid(1, 2, screen));
        assert_eq!(place_in_grid(0, 0, screen), place_in_grid(0, 1, screen));
    }

    #[test]
    fn a_window_names_the_tab_it_is_showing() {
        // Chrome, Edge (with the profile's name between), Brave, and a window whose title is the tab's alone.
        assert!(window_shows("Pricing | LessStrict - Google Chrome", "Pricing | LessStrict"));
        assert!(window_shows("Inbox (3) - Personal - Microsoft\u{200b} Edge", "Inbox (3)"));
        assert!(window_shows("Docs - Brave", "Docs"));
        assert!(window_shows("about:blank - Google Chrome", "about:blank"));
        assert!(window_shows("Plain title", "Plain title"));
        // Another tab is showing: not this one, however alike the two names start.
        assert!(!window_shows("Pricing | LessStrict - Google Chrome", "Pricing"));
        assert!(!window_shows("Docs for robots - Google Chrome", "Docs"));
        assert!(!window_shows("Inbox (3) - Google Chrome", "Inbox (4)"));
        assert!(!window_shows("Google Chrome", "Docs"));
        // A tab with no title is never taken for the one showing.
        assert!(!window_shows("Untitled - Google Chrome", ""));
        assert!(!window_shows(" - Google Chrome", "  "));
        // Spaces and the marks that only say which way text runs are not compared.
        assert!(window_shows("Two  words\u{200e} - Google Chrome", " Two words "));
        assert!(window_shows("\u{202b}\u{05e9}\u{05dc}\u{05d5}\u{05dd}\u{202c} - Google Chrome", "\u{05e9}\u{05dc}\u{05d5}\u{05dd}"));
        // A title with a dash in it is still one title.
        assert!(window_shows("A - B - Google Chrome", "A - B"));
        assert!(window_shows("A - B - Google Chrome", "A"), "a tab called A cannot be told from one called A - B: taken as showing, which only costs a moment");
        // A very long title is compared by its beginning.
        let long = "x".repeat(900);
        assert!(window_shows(&format!("{long} - Google Chrome"), &long));
        assert!(window_shows(&long[..700], &long));
        assert!(!window_shows(&format!("y{long}"), &long));
    }

    #[test]
    fn the_looks_are_off_unless_asked_for() {
        let looks = Looks::default();
        assert!(!looks.pointer && !looks.window && !looks.always && looks.place.is_none() && looks.seat.is_none());
        assert_eq!((looks.name.as_str(), looks.colour.as_str()), ("LS Code", "#f0a63a"));
        assert!(COLOURS.iter().all(|c| c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|d| d.is_ascii_hexdigit())));
    }

    #[test]
    fn extensions_are_read_from_the_profile_by_name() {
        let dir = std::env::temp_dir().join(format!("lscode-ext-{}", std::process::id()));
        let ext = dir.join("Default").join("Extensions");
        let plain = ext.join("aaaa").join("1.0_0");
        let older = ext.join("bbbb").join("1.0_0");
        let newer = ext.join("bbbb").join("2.0_0");
        let built_in = ext.join("nmmhkkegccagdldgiimedpiccmgmieda").join("1.0_0");
        for d in [&plain, &older, &newer, &built_in] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(plain.join("manifest.json"), r#"{"name":"Plain Blocker","version":"1.0"}"#).unwrap();
        std::fs::write(older.join("manifest.json"), r#"{"name":"Old name","version":"1.0"}"#).unwrap();
        std::fs::write(newer.join("manifest.json"), r#"{"name":"__MSG_appName__","default_locale":"en","version":"2.0"}"#).unwrap();
        std::fs::create_dir_all(newer.join("_locales").join("en")).unwrap();
        std::fs::write(newer.join("_locales").join("en").join("messages.json"), r#"{"appname":{"message":"Wallet Helper"}}"#).unwrap();
        std::fs::write(built_in.join("manifest.json"), r#"{"name":"Payments","version":"1.0"}"#).unwrap();
        assert_eq!(extensions_in(&dir), vec!["Plain Blocker".to_string(), "Wallet Helper".to_string()]);
        assert!(extensions_in(&dir.join("nothing-here")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        // Only web addresses are opened.
        assert!(open_for_setup("file:///C:/x").is_err() && open_for_setup("javascript:1").is_err());
    }

    #[test]
    fn the_port_file_gives_the_address_and_nothing_else_does() {
        assert_eq!(parse_port_file("9222\n/devtools/browser/0a1b-22\n").as_deref(), Some("ws://127.0.0.1:9222/devtools/browser/0a1b-22"));
        assert_eq!(parse_port_file("51234\r\n/devtools/browser/x\r\n").as_deref(), Some("ws://127.0.0.1:51234/devtools/browser/x"));
        // Anything that is not a port and a devtools path is refused, so a tampered file cannot point LS Code elsewhere.
        for bad in ["", "9222", "notaport\n/devtools/browser/x", "9222\n/other/path", "9222\n/devtools/x y", "99999999\n/devtools/browser/x", "9222\n@evil.example/devtools/"] {
            assert!(parse_port_file(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn only_web_pages_and_files_can_be_opened() {
        assert_eq!(full_address("example.com/a?b=1").unwrap(), "https://example.com/a?b=1");
        assert_eq!(full_address("localhost:3000/pricing").unwrap(), "http://localhost:3000/pricing");
        assert_eq!(full_address("127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(full_address("example.com:8443/x").unwrap(), "https://example.com:8443/x");
        assert_eq!(full_address(" https://lessstrict.com ").unwrap(), "https://lessstrict.com");
        assert_eq!(full_address("file:///C:/site/index.html").unwrap(), "file:///C:/site/index.html");
        assert_eq!(full_address("about:blank").unwrap(), "about:blank");
        for bad in ["javascript:alert(1)", "JavaScript:void(0)", "data:text/html,<script>1</script>", "chrome://settings", "mailto:a@b.c", "ms-settings:privacy", "vbscript:x", "view-source:https://a.b", "ftp://host/file", "", "two words"] {
            assert!(full_address(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn steps_are_read_from_a_list_or_given_alone() {
        let many = parse_steps(&json!({ "steps": [{ "do": "open", "url": "example.com" }, { "do": "Click", "ref": "[12]" }, { "do": "fill", "ref": 3, "text": "hi" }] })).unwrap();
        assert_eq!(many.iter().map(|s| s.act.as_str()).collect::<Vec<_>>(), ["open", "click", "type"]);
        assert_eq!(many[1].target().unwrap(), 12, "a number copied with its brackets still works");
        assert_eq!(parse_steps(&json!({ "do": "read" })).unwrap().len(), 1);
        // A list sent as text, as some models do.
        assert_eq!(parse_steps(&json!({ "steps": "[{\"do\":\"back\"}]" })).unwrap()[0].act, "back");
        assert!(parse_steps(&json!({ "steps": [] })).is_err());
        assert!(parse_steps(&json!({ "steps": [{ "do": "explode" }] })).unwrap_err().contains("no browser step called"));
        assert!(parse_steps(&json!({ "steps": [{ "url": "x" }] })).is_err());
        let many: Vec<Value> = (0..101).map(|_| json!({ "do": "read" })).collect();
        assert!(parse_steps(&json!({ "steps": many })).is_err());
        // Looking is told from acting.
        assert!(parse_steps(&json!({ "do": "text" })).unwrap()[0].only_looks());
        assert!(!parse_steps(&json!({ "do": "click", "ref": 1 })).unwrap()[0].only_looks());
    }

    #[test]
    fn only_what_changed_on_a_page_is_reported() {
        let l = |s: &str| s.to_string();
        let before = vec![l("h1 \"Cart\""), l("[1] link \"Home\""), l("[2] button \"Add\""), l("[3] textbox \"Qty\" = \"1\""), l("[4] link \"Help\""), l("[5] link \"About\""), l("[6] link \"Terms\"")];
        assert_eq!(changes(&before, &before).as_deref(), Some(""), "nothing changed");
        let mut after = before.clone();
        after[3] = l("[3] textbox \"Qty\" = \"2\"");
        after.remove(2);
        after.push(l("[9] button \"Checkout\""));
        after.push(l("message \"Added to cart\""));
        let d = changes(&before, &after).unwrap();
        assert!(d.contains("~ [3] textbox \"Qty\" = \"2\"") && d.contains("+ [9] button \"Checkout\"") && d.contains("+ message \"Added to cart\"") && d.contains("- [2] button \"Add\""), "{d}");
        assert_eq!(d.lines().count(), 4, "the lines that stayed are not repeated: {d}");
        // A different page altogether is sent whole.
        let other: Vec<String> = (20..40).map(|i| format!("[{i}] link \"Item {i}\"")).collect();
        assert!(changes(&before, &other).is_none());
    }

    #[test]
    fn keys_are_understood_by_name() {
        assert_eq!(key_parts("Enter").unwrap().3, Some("\r"));
        assert_eq!(key_parts("arrowdown").unwrap().0, "ArrowDown");
        assert_eq!(key_parts("F5").unwrap(), ("F5".to_string(), "F5".to_string(), 116, None));
        assert_eq!(key_parts("a").unwrap().1, "KeyA");
        assert!(key_parts("nosuchkey").is_none());
        assert_eq!(parse_keys("ctrl+shift+k").unwrap(), (10, "k".to_string()));
        assert_eq!(parse_keys("Escape").unwrap(), (0, "Escape".to_string()));
        assert!(parse_keys("hyper+k").is_err());
    }

    #[test]
    fn a_key_is_told_apart_by_what_it_can_do_to_a_page() {
        for k in ["Enter", "return", "shift+Enter", "ctrl+Enter"] {
            assert_eq!(key_effect(k), KeyEffect::Enter, "{k}");
        }
        assert_eq!(key_effect("Space"), KeyEffect::Space);
        for k in ["a", "Z", "7", "shift+a", "ctrl+v", "meta+V", "cmd+v"] {
            assert_eq!(key_effect(k), KeyEffect::Types, "{k}");
        }
        for k in ["Tab", "shift+Tab", "Escape", "ArrowDown", "ArrowLeft", "Backspace", "Delete", "Home", "End", "PageDown", "F5", "ctrl+a", "ctrl+c", "ctrl+x", "ctrl+z", "ctrl+Space", "alt+f", "nosuchkey", "hyper+k", ""] {
            assert_eq!(key_effect(k), KeyEffect::Other, "{k}");
        }
    }

    #[test]
    fn every_step_that_reaches_a_paying_button_or_a_secret_field_is_held() {
        let step = |v: Value| parse_steps(&v).unwrap().remove(0);
        let shop = |extra: Value| {
            let mut r = json!({ "pw": false, "card": false, "otp": false, "button": false, "field": false, "frame": false, "label": "", "sub": "", "host": "shop.example", "proto": "https:" });
            for (k, v) in extra.as_object().unwrap() {
                r[k] = v.clone();
            }
            r
        };
        let held = |s: Value, r: Value| sensitive_reason(&step(s), &r);
        let pay = shop(json!({ "button": true, "label": "Pay now" }));
        let email = shop(json!({ "field": true, "label": "Email", "sub": "Pay now" }));
        // A paying button, however it is pressed: a click, Enter or Space on it, or "type" (which clicks it).
        for s in [json!({ "do": "click", "ref": 2 }), json!({ "do": "press", "ref": 2, "key": "Enter" }), json!({ "do": "press", "ref": 2, "key": "Space" }), json!({ "do": "press", "key": "Return" }), json!({ "do": "type", "ref": 2, "text": "x" })] {
            assert_eq!(held(s.clone(), pay.clone()).as_deref(), Some("press \"Pay now\" on shop.example"), "{s}");
        }
        // Keys that only move about are never held, on a button or in a secret field.
        for k in ["Tab", "Escape", "ArrowDown", "Backspace", "Delete"] {
            assert_eq!(held(json!({ "do": "press", "ref": 2, "key": k }), pay.clone()), None, "{k}");
            assert_eq!(held(json!({ "do": "press", "ref": 3, "key": k }), shop(json!({ "field": true, "pw": true }))), None, "{k}");
        }
        // A form sent by Enter in one of its fields presses its default button: held when that button pays.
        let sent = Some("press \"Pay now\" on shop.example (Enter in a field of its form presses it)".to_string());
        assert_eq!(held(json!({ "do": "type", "ref": 1, "text": "a@b.c", "submit": true }), email.clone()), sent);
        assert_eq!(held(json!({ "do": "press", "ref": 1, "key": "Enter" }), email.clone()), sent);
        // Typing alone, or Enter in a form whose button does not pay, goes ahead.
        assert_eq!(held(json!({ "do": "type", "ref": 1, "text": "a@b.c" }), email.clone()), None);
        assert_eq!(held(json!({ "do": "type", "ref": 1, "text": "shoes", "submit": true }), shop(json!({ "field": true, "sub": "Search" }))), None);
        assert_eq!(held(json!({ "do": "press", "ref": 1, "key": "Space" }), email.clone()), None);
        // Enter in a text area is a new line, not a form sent (it has no default button to press).
        assert_eq!(held(json!({ "do": "press", "ref": 9, "key": "Enter" }), shop(json!({ "field": true, "label": "Note" }))), None);
        // A plain div that a click presses counts as a button.
        assert!(held(json!({ "do": "click", "ref": 3 }), shop(json!({ "button": true, "label": "Place order" }))).is_some());
        assert_eq!(held(json!({ "do": "click", "ref": 3 }), shop(json!({ "button": false, "label": "Place order" }))), None, "words alone are not a button");
        // Secret fields: typed, keyed in, pasted, or a space typed into them.
        let otp = shop(json!({ "field": true, "otp": true }));
        assert_eq!(held(json!({ "do": "type", "ref": 4, "text": "123456" }), otp.clone()).as_deref(), Some("type a one-time code on shop.example"));
        for k in ["1", "ctrl+v", "meta+v", "Space"] {
            assert!(held(json!({ "do": "press", "ref": 4, "key": k }), otp.clone()).is_some(), "{k}");
            assert!(held(json!({ "do": "press", "key": k }), shop(json!({ "field": true, "card": true }))).is_some_and(|w| w.contains("payment")), "{k}");
            assert!(held(json!({ "do": "press", "key": k }), shop(json!({ "field": true, "pw": true }))).is_some_and(|w| w.contains("password")), "{k}");
        }
        assert_eq!(held(json!({ "do": "type", "ref": 5, "text": "hunter2" }), shop(json!({ "pw": true }))).as_deref(), Some("type into a password field on shop.example"));
        assert_eq!(held(json!({ "do": "press", "key": "1" }), shop(json!({ "pw": true }))), None, "a key typed into what is not a field types nothing");
        // A key into a frame from another site, where nothing can be seen, is held; moving out of it is not.
        assert!(held(json!({ "do": "press", "key": "ctrl+v" }), shop(json!({ "frame": true }))).is_some_and(|w| w.contains("frame from another site")));
        assert_eq!(held(json!({ "do": "press", "key": "Tab" }), shop(json!({ "frame": true }))), None);
        // Pages on this computer, and files, are the user's own work: nothing is held there.
        for (host, proto) in [("localhost", "http:"), ("127.0.0.1", "http:"), ("shop.test", "http:"), ("", "file:")] {
            let mut r = pay.clone();
            r["host"] = json!(host);
            r["proto"] = json!(proto);
            for s in [json!({ "do": "click", "ref": 2 }), json!({ "do": "press", "ref": 2, "key": "Enter" })] {
                assert_eq!(held(s, r.clone()), None, "{host} {proto}");
            }
        }
        // A page with no address of its own is named as this page.
        let mut blank = pay.clone();
        blank["host"] = json!("");
        blank["proto"] = json!("about:");
        assert_eq!(held(json!({ "do": "click", "ref": 2 }), blank).as_deref(), Some("press \"Pay now\" on this page"));
        // Steps that do not act on anything, and a thing the page no longer has, are not held.
        assert_eq!(held(json!({ "do": "hover", "ref": 2 }), pay.clone()), None);
        assert_eq!(held(json!({ "do": "click", "ref": 2 }), Value::Null), None);
    }

    #[test]
    fn a_paying_button_is_known_through_icons_a_yes_before_it_and_not_through_a_no() {
        for yes in ["Pay", "Pay $20.00", "Buy now", "Buy now!", "Place your order", "Submit order", "Subscribe", "Delete my account", "Checkout (3 items)", "Complete payment", "Submit payment", "Yes, delete my account", "lock Pay $49.00", "\u{1f512} Pay $49", "shopping_cart Buy now", "Confirm & pay", "Agree and pay", "OK, place order", "Permanently delete account", "  Make a   payment "] {
            assert!(commits(yes), "{yes}");
        }
        for no in ["Payment methods", "Search", "Save", "Next", "Delete draft", "Order history", "Buyer guide", "Sign in", "Transferred files", "Payment history", "Don't pay now", "Don’t pay now", "Do not delete my account", "No, keep my account", "Cancel payment", "Not now", "Confirm", "Repay $50 later", "Delete my draft", "How to delete my account and what happens to your data", ""] {
            assert!(!commits(no), "{no}");
        }
    }

    #[test]
    fn a_step_reads_in_a_few_words_for_the_screen() {
        let s = |v: Value| parse_steps(&v).unwrap()[0].brief();
        assert_eq!(s(json!({ "do": "open", "url": "example.com" })), "open example.com");
        assert_eq!(s(json!({ "do": "click", "ref": 12 })), "click [12]");
        assert_eq!(s(json!({ "do": "type", "ref": 3, "text": "hello" })), "type \"hello\" [3]");
        assert_eq!(s(json!({ "do": "press", "key": "Enter" })), "press Enter");
        // An upload names its file, so a yes to the step is a yes to that file; a long path keeps its name.
        assert_eq!(s(json!({ "do": "upload", "ref": 5, "path": "C:/Users/me/.ssh/id_ed25519" })), "upload C:/Users/me/.ssh/id_ed25519 [5]");
        let long = format!("C:/Users/me/{}/secrets/.env.production", "deep/".repeat(20));
        let shown = s(json!({ "do": "upload", "ref": 2, "path": long }));
        assert!(shown.starts_with("upload ...") && shown.ends_with("/secrets/.env.production [2]") && shown.chars().count() <= "upload ... [2]".len() + 60, "{shown}");
    }

    #[test]
    fn a_file_given_to_a_site_waits_for_a_yes_unless_it_is_the_project_s() {
        let base = std::env::temp_dir().join(format!("lscode-upload-worry-{}", std::process::id()));
        let proj = base.join("proj");
        std::fs::create_dir_all(proj.join("certs")).unwrap();
        let home = if cfg!(windows) { std::path::PathBuf::from(r"C:\Users\me") } else { std::path::PathBuf::from("/home/me") };
        let own = crate::settings::home_dir();
        // What is worrying about a file, by where it is and what it is called.
        for fine in [proj.join("photo.png"), proj.join("dist").join("app.zip"), proj.join(".env.example"), own.join("uploads").join("paste-1.png")] {
            assert_eq!(upload_worry(&proj, &fine), None, "{}", fine.display());
        }
        for secret in [proj.join(".env"), proj.join(".env.local"), proj.join("certs").join("server.pem"), proj.join("certs").join("site.KEY"), proj.join("release.jks"), proj.join("id_rsa"), proj.join(".npmrc")] {
            assert_eq!(upload_worry(&proj, &secret), Some(UploadWorry::Secret), "{}", secret.display());
        }
        for outside in [base.join("other").join("report.pdf"), proj.join("..").join("notes.txt"), home.join("Documents").join("tax-return.pdf")] {
            assert_eq!(upload_worry(&proj, &crate::tools::resolve(&proj, &outside.to_string_lossy())), Some(UploadWorry::Outside), "{}", outside.display());
        }
        for keys in [home.join(".ssh").join("id_ed25519"), home.join(".aws").join("credentials"), own.join("auth.json"), proj.join(".ssh").join("id_ed25519")] {
            assert!(matches!(upload_worry(&proj, &keys), Some(UploadWorry::Keys(_))), "{}", keys.display());
        }
        // Windows opens a name with dots or spaces at its end, or with `::$DATA` after it, as the
        // file itself, and so does the browser: `server.pem.` gives the page `server.pem`.
        std::fs::write(proj.join("certs").join("server.pem"), "-----BEGIN PRIVATE KEY----- fake").unwrap();
        std::fs::write(proj.join("id_rsa"), "fake").unwrap();
        std::fs::write(proj.join(".env"), "API_KEY=fake").unwrap();
        if cfg!(windows) {
            for secret in [proj.join("certs").join("server.pem."), proj.join("certs").join("server.pem "), proj.join("certs").join("server.pem::$DATA"), proj.join("id_rsa."), proj.join("id_rsa. ."), proj.join(".env::$DATA")] {
                assert!(secret.is_file(), "Windows opens {} as the file itself", secret.display());
                assert_eq!(upload_worry(&proj, &secret), Some(UploadWorry::Secret), "{}", secret.display());
            }
        }
        // A link is the file it leads to (a computer that may not make links skips this).
        let link = proj.join("notes.txt");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(".env", &link);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(".env", &link);
        match linked {
            Ok(()) => assert_eq!(upload_worry(&proj, &link), Some(UploadWorry::Secret), "{} leads to .env", link.display()),
            Err(e) => eprintln!("skipped the link to .env: {e}"),
        }
        // Names that only end like one are ordinary files of the project.
        for fine in [proj.join("server.pem.txt"), proj.join("id_rsa.pub"), proj.join("notes.env.md")] {
            std::fs::write(&fine, "x").unwrap();
            assert_eq!(upload_worry(&proj, &fine), None, "{}", fine.display());
        }
        let _ = std::fs::remove_dir_all(&base);

        // Whether it is held: by where the page is, what the file is, and which switch is on.
        let site = json!({ "host": "files.example", "proto": "https:" });
        let keys = UploadWorry::Keys("it is where keys for signing in are kept".to_string());
        let held = |r: &Value, w: &UploadWorry, hold_off: bool, guard_off: bool| upload_reason(r, "C:/Users/me/.ssh/id_ed25519", w, hold_off, guard_off);
        assert_eq!(held(&site, &keys, false, false).as_deref(), Some("give the file C:/Users/me/.ssh/id_ed25519 to files.example (it is where keys for signing in are kept)"));
        // A file of keys: the guard holds it also with the hold on sensitive steps switched off.
        assert!(held(&site, &keys, true, false).is_some());
        assert!(held(&site, &keys, false, true).is_some());
        assert_eq!(held(&site, &keys, true, true), None, "both switched off (or full access): it goes");
        for (w, why) in [(UploadWorry::Secret, "its name says it holds secrets"), (UploadWorry::Outside, "it is not in the project folder")] {
            assert!(held(&site, &w, false, false).is_some_and(|s| s.contains(why)), "{w:?}");
            assert!(held(&site, &w, false, true).is_some(), "{w:?}: the hold alone holds it");
            assert_eq!(held(&site, &w, true, false), None, "{w:?}: with the hold off it goes, guard or not");
        }
        // Pages on this computer, and files, are the user's own work.
        for (host, proto) in [("localhost", "http:"), ("127.0.0.1", "http:"), ("shop.test", "http:"), ("", "file:")] {
            assert_eq!(held(&json!({ "host": host, "proto": proto }), &keys, false, false), None, "{host} {proto}");
        }
        // A page with no address of its own, or one that could not be asked, is not taken for this computer.
        assert!(held(&json!({ "host": "", "proto": "about:" }), &keys, false, false).is_some_and(|s| s.contains(" to this page ")));
        assert!(held(&Value::Null, &UploadWorry::Outside, false, false).is_some_and(|s| s.contains(" to this page ")));
    }
}
