//! LS Code in a window, for people who would rather not live in a terminal.
//!
//! It is the same LS Code: the same engine, the same background service, the same saved sessions
//! and settings. A session started here can be opened in the terminal with `lscode attach`, and
//! the other way round. Only the face is different: a native desktop window drawn with the OS web
//! view (WebView2 on Windows, WKWebView on macOS, WebKitGTK on Linux X11 & Wayland), showing pages
//! that are built into this program. Nothing is loaded from the network, and the pages can only
//! talk to this program.
//!
//! Two halves. `run` owns the window and must stay on the program's first thread. `bridge` runs
//! beside it and carries messages between the pages and the session: what the session reports
//! goes to the pages as JSON, and what the user chooses comes back the same way.

mod local_media;
mod manage;
mod notifications;
mod voice_overlay;
mod workspace;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tao::dpi::LogicalSize;
use tao::event::{Event as WinEvent, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, UserAttentionType, WindowBuilder};
use tokio::sync::mpsc;
use wry::http::{Request, Response};
use wry::{WebContext, WebView, WebViewBuilder};
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
#[cfg(not(windows))]
use wry::{PermissionKind, PermissionResponse};
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
#[cfg(target_os = "macos")]
use wry::WebViewBuilderExtDarwin;

use crate::agent::{self, Command, EngineConfig, EngineHandle, Event};
use crate::api::{Api, VERSION};
use crate::settings::{PermissionMode, Settings};
use crate::sound::Cue;

const INDEX: &str = include_str!("ui/index.html");
const FIRST: &str = include_str!("ui/first.js");
const STYLE: &str = include_str!("ui/app.css");
const SCRIPT: &str = include_str!("ui/app.js");
const MORE: &str = include_str!("ui/more.js");
const PROJECTS: &str = include_str!("ui/projects.js");
const LOOK: &str = include_str!("ui/look.js");
const LOOK_STYLE: &str = include_str!("ui/look.css");
const STEPS: &str = include_str!("ui/steps.js");
const STEPS_STYLE: &str = include_str!("ui/steps.css");
const THEME: &str = include_str!("ui/theme.js");
const THEME_STYLE: &str = include_str!("ui/theme.css");
const CREW: &str = include_str!("ui/crew.js");
const CREW_STYLE: &str = include_str!("ui/crew.css");
const CHANNELS: &str = include_str!("ui/channels.js");
const CHANNELS_STYLE: &str = include_str!("ui/channels.css");
const MARKETPLACE: &str = include_str!("ui/marketplace.js");
const MARKETPLACE_STYLE: &str = include_str!("ui/marketplace.css");
const FINISH_STYLE: &str = include_str!("ui/finish.css");
const SIDE_STYLE: &str = include_str!("ui/side.css");
const STUDIO: &str = include_str!("ui/studio.js");
const STUDIO_STYLE: &str = include_str!("ui/studio.css");
const COLLABORATION: &str = include_str!("ui/collaboration.js");
const COLLABORATION_STYLE: &str = include_str!("ui/collaboration.css");
const MEDIA: &str = include_str!("ui/media.js");
const MEDIA_STYLE: &str = include_str!("ui/media.css");
const VOICE: &str = include_str!("ui/voice.js");
const VOICE_STYLE: &str = include_str!("ui/voice.css");
const VOICE_OVERLAY_HTML: &str = include_str!("ui/voice-overlay.html");
const VOICE_OVERLAY_STYLE: &str = include_str!("ui/voice-overlay.css");
const VOICE_OVERLAY_JS: &str = include_str!("ui/voice-overlay.js");

/// What the bridge asks the window to do.
enum Ui {
    /// Deliver a JSON message to the page via WebView2's native `PostWebMessageAsJson`.
    Msg(String),
    /// Flash the taskbar button: something is waiting for the user.
    Nudge,
    Title(String),
    /// The page is dark or light, and whether that follows Windows: the title bar and the
    /// colour behind the page follow, and the look is kept so the next start opens in it.
    Theme { dark: bool, system: bool },
    /// Start Windows' own voice typing in the message box.
    Dictate,
    /// The page has painted its first GPU frame and the window can be uncloaked cleanly with zero blank flash.
    Reveal,
    /// Transparent 3D LS-Line Robot overlay lifecycle, drag & messaging.
    VoiceOverlayReady,
    /// A call begins: the overlay is needed from now on, whether or not it is to be seen.
    VoiceNeeded,
    VoiceShow,
    VoiceHide,
    VoiceMsg(String),
    VoiceFocusMain,
    VoiceDragStart,
    VoiceDragMove,
    VoiceDragEnd,
    VoiceResetPos,
    VoiceSetCaptions(bool),
    /// The process that draws the page ended (the browser engine runs each page in a process of
    /// its own). `code` is what it ended with.
    #[allow(dead_code)]
    PageFailed { code: i32 },
}

/// At most this many times within [`PAGE_FAILURE_SPAN`] is a page whose process ended started
/// again by itself. One that fails faster than that is left with the engine's own error page.
const PAGE_RESTARTS: usize = 3;
const PAGE_FAILURE_SPAN: Duration = Duration::from_secs(120);

/// How long the page is left to itself, from the moment it shows, before the voice assistant's own window is made.
const VOICE_AFTER: Duration = Duration::from_secs(3);

/// Keeps what the voice assistant's window is told before it is made: the newest of each kind of message.
fn keep_for_voice(told: &mut Vec<(String, String)>, json_text: String) {
    let kind = serde_json::from_str::<Value>(&json_text).ok().and_then(|m| m["t"].as_str().map(str::to_string)).unwrap_or_default();
    told.retain(|(k, _)| *k != kind);
    told.push((kind, json_text));
}

/// Writes down that the page's process ended, in `window.log` in LS Code's folder: when, with what
/// code, and whether it was started again. The code is what tells a fault in the computer from
/// one in a program, so it is worth having later.
fn note_page_failure(code: i32, restarted: bool) {
    let path = crate::settings::home_dir().join("window.log");
    // The file stays small: what is older than its last lines is of no use.
    let mut lines: Vec<String> = std::fs::read_to_string(&path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default();
    lines.push(format!("{} the page's process ended with code 0x{:08X}; {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), code as u32, if restarted { "the window started it again" } else { "it had failed several times in a row, so it was left as it was" }));
    let from = lines.len().saturating_sub(200);
    let _ = std::fs::write(&path, lines[from..].join("\n") + "\n");
}

/// Delivers a JSON message from the Rust host to the main desktop page.
/// On Windows uses WebView2's zero-parse `PostWebMessageAsJson`; on macOS (WKWebView) and Linux
/// (WebKitGTK) invokes `window.ls.recv(...)` directly with JS-safe line-separator escaping.
fn post_json_to_main(webview: &WebView, json_text: &str) {
    #[cfg(windows)]
    {
        use wry::WebViewExtWindows;
        let h = windows_core::HSTRING::from(json_text);
        let _ = unsafe { webview.webview().PostWebMessageAsJson(&h) };
    }
    #[cfg(not(windows))]
    {
        let safe = json_text.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let _ = webview.evaluate_script(&format!("window.ls&&window.ls.recv({safe});"));
    }
}

fn current_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn keyring_label() -> &'static str {
    if cfg!(windows) {
        "Windows Credential Manager"
    } else if cfg!(target_os = "macos") {
        "macOS Keychain"
    } else {
        "system keyring"
    }
}

/// Installs the standard macOS application, Edit, and Window menu bar so native Cocoa shortcuts
/// (Cmd+C/V/X/A/Z, Cmd+Q, Cmd+M, Cmd+W, Start Dictation) work properly inside WKWebView.
#[cfg(target_os = "macos")]
mod macos_menu {
    use muda::{Menu, PredefinedMenuItem, Submenu};

    pub fn install() -> Option<Menu> {
        let app_menu = Submenu::with_items(
            "LS Code",
            true,
            &[
                &PredefinedMenuItem::about(Some("About LS Code"), None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(Some("Hide LS Code")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(Some("Quit LS Code")),
            ],
        )
        .ok()?;
        let edit_menu = Submenu::with_items(
            "Edit",
            true,
            &[
                &PredefinedMenuItem::undo(None),
                &PredefinedMenuItem::redo(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::cut(None),
                &PredefinedMenuItem::copy(None),
                &PredefinedMenuItem::paste(None),
                &PredefinedMenuItem::select_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::start_dictation(None),
            ],
        )
        .ok()?;
        let window_menu = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(None),
                &PredefinedMenuItem::fullscreen(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::close_window(None),
            ],
        )
        .ok()?;
        let menu = Menu::with_items(&[&app_menu, &edit_menu, &window_menu]).ok()?;
        menu.init_for_nsapp();
        Some(menu)
    }
}

/// Voice typing. Windows has it built in (Win+H): it listens and types what is said into whatever
/// has the cursor, in the language Windows is set to, without sending the sound anywhere LS Code
/// chose. Pressing those keys for the user is all LS Code does.
#[cfg(windows)]
mod dictate {
    #[repr(C)]
    struct Key {
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra: usize,
    }

    /// One keystroke as Windows takes it: a kind (1 = keyboard), the key, and room for the larger kinds.
    #[repr(C)]
    struct Input {
        kind: u32,
        key: Key,
        room: [u8; 8],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
        fn GetForegroundWindow() -> *mut std::ffi::c_void;
    }

    /// Whether this window is the one in front. The keys go to whichever window that is, so they
    /// are only pressed when it is this one.
    pub fn in_front(window: *mut std::ffi::c_void) -> bool {
        // SAFETY: asks Windows which window is in front; nothing is passed in.
        unsafe { GetForegroundWindow() == window }
    }

    const KEYBOARD: u32 = 1;
    const KEY_UP: u32 = 2;
    const WINDOWS_KEY: u16 = 0x5B;
    const H: u16 = 0x48;

    /// Presses Win+H. False when Windows did not take the keys.
    pub fn start() -> bool {
        let press = |vk: u16, up: bool| Input { kind: KEYBOARD, key: Key { vk, scan: 0, flags: if up { KEY_UP } else { 0 }, time: 0, extra: 0 }, room: [0; 8] };
        let keys = [press(WINDOWS_KEY, false), press(H, false), press(H, true), press(WINDOWS_KEY, true)];
        // SAFETY: four keystrokes of the documented layout, with their count and the size of one.
        let taken = unsafe { SendInput(keys.len() as u32, keys.as_ptr(), std::mem::size_of::<Input>() as i32) };
        if taken == keys.len() as u32 {
            return true;
        }
        // Windows took only some of them: both keys are let go again, so none is left held down.
        let up = [press(H, true), press(WINDOWS_KEY, true)];
        // SAFETY: as above, two keystrokes.
        unsafe { SendInput(up.len() as u32, up.as_ptr(), std::mem::size_of::<Input>() as i32) };
        false
    }
}

fn team_payload(startup: &crate::Startup) -> Value {
    let teams_url = startup
        .remote
        .links
        .teams
        .clone()
        .unwrap_or_else(|| format!("{}/dashboard/teams", crate::api::base_url()));
    json!({
        "signed_in": startup.signed_in,
        "team": startup.remote.team,
        "teams": startup.remote.teams,
        "can_create_team": startup.remote.can_create_team,
        "can_share_team_providers": startup.remote.can_share_team_providers,
        "teams_url": teams_url,
    })
}

/// The bridge's way of talking to the page.
#[derive(Clone)]
struct Page(EventLoopProxy<Ui>);

impl Page {
    fn send(&self, msg: Value) {
        let _ = self.0.send_event(Ui::Msg(msg.to_string()));
    }
    fn send_json(&self, json_text: String) {
        let _ = self.0.send_event(Ui::Msg(json_text));
    }
    fn notify(&self, cue: Cue, settings: &Settings) {
        if !settings.sounds_off {
            crate::sound::play(cue);
        }
        let _ = self.0.send_event(Ui::Nudge);
    }
    fn toast(&self, text: impl Into<String>) {
        self.send(json!({ "t": "toast", "text": text.into(), "ms": 5200 }));
    }
    fn voice_show(&self) {
        let _ = self.0.send_event(Ui::VoiceShow);
    }
    fn voice_hide(&self) {
        let _ = self.0.send_event(Ui::VoiceHide);
    }
    fn voice_msg(&self, msg: Value) {
        if msg["t"] == "voice_start" {
            let _ = self.0.send_event(Ui::VoiceNeeded);
        }
        let _ = self.0.send_event(Ui::VoiceMsg(msg.to_string()));
    }
    fn voice_focus_main(&self) {
        let _ = self.0.send_event(Ui::VoiceFocusMain);
    }
    fn voice_reset_pos(&self) {
        let _ = self.0.send_event(Ui::VoiceResetPos);
    }
    fn voice_set_captions(&self, enabled: bool) {
        let _ = self.0.send_event(Ui::VoiceSetCaptions(enabled));
    }
}

/// The window's own picture: precision geometric L-frame + signal amber cursor on a carbon tile.
fn icon() -> Option<Icon> {
    // On Windows, prefer the icon resource built into the executable (see build.rs), so the window,
    // taskbar, and shortcut all show the exact same asset.
    #[cfg(windows)]
    {
        use tao::platform::windows::IconExtWindows;
        if let Ok(own) = Icon::from_resource(1, None) {
            return Some(own);
        }
    }
    const N: i32 = 64;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = ((x - N / 2).abs() as f32 - 20.0, (y - N / 2).abs() as f32 - 20.0);
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - 11.0;
            let in_l = ((13..22).contains(&x) && (13..51).contains(&y)) || ((13..36).contains(&x) && (42..51).contains(&y));
            let in_r = ((28..51).contains(&x) && (13..22).contains(&y)) || ((42..51).contains(&x) && (13..36).contains(&y));
            let in_dot = (42..51).contains(&x) && (42..51).contains(&y);
            let (rgb, a) = if in_dot {
                ([238u8, 139, 46], 255.0)
            } else if in_l || in_r {
                ([244u8, 242, 236], 255.0)
            } else if outside <= 0.0 {
                ([16u8, 17, 21], 255.0)
            } else {
                ([16u8, 17, 21], (1.0 - outside).clamp(0.0, 1.0) * 255.0)
            };
            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a as u8]);
        }
    }
    Icon::from_rgba(px, N as u32, N as u32).ok()
}

/// One of the pages built into the program.
fn asset(path: &str) -> Response<Cow<'static, [u8]>> {
    // While the pages are being worked on, they can be read from their folder instead, so a change shows on reload.
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("LSCODE_APP_UI_DIR") {
        let name = match path.trim_start_matches('/') {
            "" => "index.html",
            n @ ("index.html" | "first.js" | "app.css" | "app.js" | "more.js" | "projects.js" | "look.js" | "look.css" | "steps.js" | "steps.css" | "theme.js" | "theme.css" | "crew.js" | "crew.css" | "channels.js" | "channels.css" | "marketplace.js" | "marketplace.css" | "finish.css" | "side.css" | "studio.js" | "studio.css" | "media.js" | "media.css" | "collaboration.js" | "collaboration.css") => n,
            _ => "",
        };
        if let Ok(bytes) = std::fs::read(std::path::Path::new(&dir).join(name)) {
            let kind = if name.ends_with(".css") { "text/css; charset=utf-8" } else if name.ends_with(".js") { "text/javascript; charset=utf-8" } else { "text/html; charset=utf-8" };
            return Response::builder().status(200).header("Content-Type", kind).header("Cache-Control", "no-store").body(Cow::Owned(bytes)).unwrap();
        }
    }
    let (body, kind): (&'static str, &str) = match path.trim_start_matches('/') {
        "" | "index.html" => (INDEX, "text/html; charset=utf-8"),
        "first.js" => (FIRST, "text/javascript; charset=utf-8"),
        "app.css" => (STYLE, "text/css; charset=utf-8"),
        "app.js" => (SCRIPT, "text/javascript; charset=utf-8"),
        "more.js" => (MORE, "text/javascript; charset=utf-8"),
        "projects.js" => (PROJECTS, "text/javascript; charset=utf-8"),
        "look.js" => (LOOK, "text/javascript; charset=utf-8"),
        "look.css" => (LOOK_STYLE, "text/css; charset=utf-8"),
        "steps.js" => (STEPS, "text/javascript; charset=utf-8"),
        "steps.css" => (STEPS_STYLE, "text/css; charset=utf-8"),
        "theme.js" => (THEME, "text/javascript; charset=utf-8"),
        "theme.css" => (THEME_STYLE, "text/css; charset=utf-8"),
        "crew.js" => (CREW, "text/javascript; charset=utf-8"),
        "crew.css" => (CREW_STYLE, "text/css; charset=utf-8"),
        "channels.js" => (CHANNELS, "text/javascript; charset=utf-8"),
        "channels.css" => (CHANNELS_STYLE, "text/css; charset=utf-8"),
        "marketplace.js" => (MARKETPLACE, "text/javascript; charset=utf-8"),
        "marketplace.css" => (MARKETPLACE_STYLE, "text/css; charset=utf-8"),
        "finish.css" => (FINISH_STYLE, "text/css; charset=utf-8"),
        "side.css" => (SIDE_STYLE, "text/css; charset=utf-8"),
        "studio.js" => (STUDIO, "text/javascript; charset=utf-8"),
        "studio.css" => (STUDIO_STYLE, "text/css; charset=utf-8"),
        "collaboration.js" => (COLLABORATION, "text/javascript; charset=utf-8"),
        "collaboration.css" => (COLLABORATION_STYLE, "text/css; charset=utf-8"),
        "media.js" => (MEDIA, "text/javascript; charset=utf-8"),
        "media.css" => (MEDIA_STYLE, "text/css; charset=utf-8"),
        "voice.js" => (VOICE, "text/javascript; charset=utf-8"),
        "voice.css" => (VOICE_STYLE, "text/css; charset=utf-8"),
        "voice-overlay.html" => (VOICE_OVERLAY_HTML, "text/html; charset=utf-8"),
        "voice-overlay.css" => (VOICE_OVERLAY_STYLE, "text/css; charset=utf-8"),
        "voice-overlay.js" => (VOICE_OVERLAY_JS, "text/javascript; charset=utf-8"),
        _ => return Response::builder().status(404).body(Cow::Borrowed(&b"not found"[..])).unwrap(),
    };
    Response::builder().status(200).header("Content-Type", kind).header("Cache-Control", "no-store").header("X-Content-Type-Options", "nosniff").body(Cow::Borrowed(body.as_bytes())).unwrap()
}

/// Files the user attached by choosing or dropping them. A picture among them may be shown, wherever it is.
static ATTACHED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The folder the session on screen works in. Pictures may be shown from it.
static PROJECT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// "%20" and the like, back into the characters they stand for.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A picture the conversation mentions (a screenshot the AI took, an image it made, one the user
/// attached), for showing in the window. Only pictures, only up to 8 MB, and only from LS Code's
/// own uploads folder or the project folder: the page cannot use this to read any other file.
fn picture(query: &str) -> Response<Cow<'static, [u8]>> {
    let refuse = |code: u16| Response::builder().status(code).body(Cow::Borrowed(&b""[..])).unwrap();
    let Some(raw) = query.split('&').find_map(|kv| kv.strip_prefix("p=")) else { return refuse(400) };
    let mut path = PathBuf::from(percent_decode(raw));
    // A path given from the project ("generated/picture.jpg") is looked for there.
    if path.is_relative() {
        match PROJECT.lock().unwrap().clone() {
            Some(project) => path = project.join(path),
            None => return refuse(404),
        }
    }
    let kind = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => return refuse(403),
    };
    let Ok(full) = path.canonicalize() else { return refuse(404) };
    let inside = |dir: Option<PathBuf>| dir.and_then(|d| d.canonicalize().ok()).is_some_and(|d| full.starts_with(d));
    if !inside(Some(crate::settings::home_dir().join("uploads"))) && !inside(PROJECT.lock().unwrap().clone()) && !ATTACHED.lock().unwrap().contains(&full) {
        return refuse(403);
    }
    match std::fs::metadata(&full) {
        Ok(m) if m.is_file() && m.len() <= 8 * 1024 * 1024 => {}
        _ => return refuse(404),
    }
    match std::fs::read(&full) {
        Ok(bytes) => Response::builder().status(200).header("Content-Type", kind).header("Cache-Control", "private, max-age=3600").header("X-Content-Type-Options", "nosniff").body(Cow::Owned(bytes)).unwrap(),
        Err(_) => refuse(404),
    }
}

/// Where the window is when it is an ordinary window (its edges, as Windows records them even while
/// it fills the screen or is minimized), and whether it filled the screen. Kept so it opens the same way next time.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
struct Place {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    max: bool,
}

impl Place {
    /// A place that makes no sense (a window squeezed to nothing, one far off any screen) is not used.
    fn sound(&self) -> bool {
        let (w, h) = (self.r - self.l, self.b - self.t);
        (400..=12_000).contains(&w) && (300..=9_000).contains(&h) && (-20_000..=20_000).contains(&self.l) && (-20_000..=20_000).contains(&self.t)
    }
}

#[cfg(windows)]
mod placement {
    use super::Place;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Placement {
        length: u32,
        flags: u32,
        show: u32,
        min: Point,
        max: Point,
        normal: Rect,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowPlacement(window: *mut c_void, placement: *mut Placement) -> i32;
        fn SetWindowPlacement(window: *mut c_void, placement: *const Placement) -> i32;
        fn SetWindowPos(window: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn MonitorFromRect(rect: *const Rect, flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
        fn SetClassLongPtrW(window: *mut c_void, index: i32, new_long: isize) -> usize;
        fn SetForegroundWindow(window: *mut c_void) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateSolidBrush(color: u32) -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(window: *mut c_void, attr: u32, value: *const c_void, size: u32) -> i32;
    }

    const SHOW_NORMAL: u32 = 1;
    const SHOW_MAXIMIZED: u32 = 3;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const GCLP_HBRBACKGROUND: i32 = -10;
    const DWMWA_CLOAK: u32 = 13;

    pub fn read(window: *mut c_void) -> Option<Place> {
        let mut p = Placement { length: std::mem::size_of::<Placement>() as u32, ..Default::default() };
        // SAFETY: a structure of the documented layout with its length set, for a window that exists.
        if unsafe { GetWindowPlacement(window, &mut p) } == 0 {
            return None;
        }
        let place = Place { l: p.normal.l, t: p.normal.t, r: p.normal.r, b: p.normal.b, max: p.show == SHOW_MAXIMIZED };
        place.sound().then_some(place)
    }

    /// Sizes and positions the hidden window before WebView2 attaches so the page lays out at its
    /// final dimensions with zero reflow or white flash when revealed.
    pub fn pre_size_hidden(window: *mut c_void, place: Place) {
        let mut target = Rect { l: place.l, t: place.t, r: place.r, b: place.b };
        if place.max {
            // SAFETY: MonitorFromRect and GetMonitorInfoW receive initialized Win32 structs.
            unsafe {
                let mon = MonitorFromRect(&target, MONITOR_DEFAULTTONEAREST);
                if !mon.is_null() {
                    let mut info = MonitorInfo { size: std::mem::size_of::<MonitorInfo>() as u32, ..Default::default() };
                    if GetMonitorInfoW(mon, &mut info) != 0 && (info.work.r - info.work.l) >= 400 && (info.work.b - info.work.t) >= 300 {
                        target = info.work;
                    }
                }
            }
        }
        let (w, h) = (target.r - target.l, target.b - target.t);
        if w >= 400 && h >= 300 {
            // SAFETY: SWP_NOZORDER | SWP_NOACTIVATE resizes the hidden window without showing it.
            unsafe {
                SetWindowPos(window, std::ptr::null_mut(), target.l, target.t, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// Cloaks or uncloaks the window in DWM. While cloaked, WebView2 composites its first GPU frame
    /// normally at full frame rate while remaining completely invisible on screen.
    pub fn set_cloak(window: *mut c_void, cloak: bool) {
        let val: u32 = u32::from(cloak);
        // SAFETY: DWMWA_CLOAK expects a 4-byte BOOL/u32.
        unsafe {
            DwmSetWindowAttribute(window, DWMWA_CLOAK, (&val as *const u32).cast(), std::mem::size_of::<u32>() as u32);
        }
    }

    /// Sets the native Win32 class background brush to match the active theme backdrop so the
    /// window never flashes pure white during creation or fast resize.
    pub fn set_backdrop_brush(window: *mut c_void, (r, g, b, _): (u8, u8, u8, u8), owned: &mut Option<*mut c_void>) {
        let colorref: u32 = u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16);
        // SAFETY: CreateSolidBrush returns an HBRUSH owned by us; old owned brush is freed after swap.
        unsafe {
            let brush = CreateSolidBrush(colorref);
            if !brush.is_null() {
                SetClassLongPtrW(window, GCLP_HBRBACKGROUND, brush as isize);
                if let Some(prev) = owned.replace(brush) {
                    DeleteObject(prev);
                }
            }
        }
    }

    /// Brings the newly uncloaked window to the foreground.
    pub fn bring_to_front(window: *mut c_void) {
        // SAFETY: valid HWND belonging to this thread.
        unsafe {
            SetForegroundWindow(window);
        }
    }

    /// Puts the window where it was and shows it. Windows itself brings a place on a screen that is gone back into view.
    pub fn apply(window: *mut c_void, place: Place) -> bool {
        let p = Placement { length: std::mem::size_of::<Placement>() as u32, flags: 0, show: if place.max { SHOW_MAXIMIZED } else { SHOW_NORMAL }, min: Point { x: -1, y: -1 }, max: Point { x: -1, y: -1 }, normal: Rect { l: place.l, t: place.t, r: place.r, b: place.b } };
        // SAFETY: as above.
        unsafe { SetWindowPlacement(window, &p) != 0 }
    }
}

#[cfg(not(windows))]
mod placement {
    use super::Place;
    use tao::dpi::{PhysicalPosition, PhysicalSize};
    use tao::window::Window;

    pub fn read(window: &Window) -> Option<Place> {
        let pos = window.outer_position().ok()?;
        let size = window.inner_size();
        let place = Place {
            l: pos.x,
            t: pos.y,
            r: pos.x + size.width as i32,
            b: pos.y + size.height as i32,
            max: window.is_maximized(),
        };
        place.sound().then_some(place)
    }

    pub fn apply(window: &Window, place: Place) {
        let w = (place.r - place.l).max(560) as u32;
        let h = (place.b - place.t).max(480) as u32;
        window.set_inner_size(PhysicalSize::new(w, h));
        window.set_outer_position(PhysicalPosition::new(place.l, place.t));
        if place.max {
            window.set_maximized(true);
        }
    }
}

fn place_file() -> PathBuf {
    crate::settings::home_dir().join("window.json")
}

fn saved_place() -> Option<Place> {
    let p: Place = serde_json::from_str(&std::fs::read_to_string(place_file()).ok()?).ok()?;
    p.sound().then_some(p)
}

fn save_place(p: Place) {
    if let Ok(text) = serde_json::to_string(&p) {
        let _ = std::fs::write(place_file(), text);
    }
}

/// How the window looked last: dark or light, and whether that was Windows' own choice. Kept so
/// the window opens in it, instead of dark first and then right.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
struct Look {
    dark: bool,
    #[serde(default)]
    system: bool,
}

fn look_file() -> PathBuf {
    crate::settings::home_dir().join("look.json")
}

fn saved_look() -> Option<Look> {
    serde_json::from_str(&std::fs::read_to_string(look_file()).ok()?).ok()
}

fn save_look(look: Look) {
    if let Ok(text) = serde_json::to_string(&look) {
        let _ = std::fs::write(look_file(), text);
    }
}

/// The colour behind the page, which shows while it loads and at the edges while the window is resized.
fn backdrop(dark: bool) -> (u8, u8, u8, u8) {
    if dark { (18, 20, 24, 255) } else { (247, 246, 242, 255) }
}

/// Whether an address is one of the built-in pages. The window never goes anywhere else.
fn is_own_page(url: &str) -> bool {
    ["lscode://localhost", "http://lscode.localhost", "https://lscode.localhost"].iter().any(|own| url == *own || url.starts_with(&format!("{own}/")))
}

/// What the page's engine is started with in the build made for testing, so that the on-screen tests
/// can look at the pages. Each of the program's own windows has to give it the same: the engine
/// refuses a second one that asks for something else, and that window is then missing.
fn testing_args() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let port: u16 = std::env::var("LSCODE_APP_DEBUG_PORT").ok()?.parse().ok()?;
    Some(format!("--remote-debugging-port={port} --remote-allow-origins=*"))
}

/// Chromium/WebView2 arguments for the main opaque desktop window.
///
/// `--disable-direct-composition` keeps full GPU hardware compositing (ANGLE D3D11) while
/// preventing Windows DWM from promoting a maximized WebView2 window to DirectFlip / Independent
/// Flip / MPO overlays. On G-Sync, FreeSync, and high-refresh VRR monitors, Independent Flip on an
/// unknown non-browser executable causes the panel to drop to low VRR refresh rates (~20–48 Hz) on
/// static UI frames—making the mouse cursor feel sluggish and causing visible VRR/MPO blinking on
/// open, hover, and scroll. The transparent floating Voice overlay uses its own separate WebContext
/// with DirectComposition enabled so per-pixel window transparency stays intact.
#[allow(dead_code)]
fn main_browser_args() -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let keep_dcomp = cfg!(debug_assertions) && std::env::var_os("LSCODE_DIRECT_COMPOSITION").is_some();
    if !keep_dcomp {
        parts.push("--disable-direct-composition".to_string());
    }
    if let Some(t) = testing_args() {
        parts.push(t);
    }
    if parts.is_empty() { None } else { Some(parts.join(" ")) }
}

/// Opens the window and stays in it until it is closed. Must be called on the program's first thread.
pub fn run(settings: Settings, cwd: PathBuf) -> Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err(anyhow!("No desktop display found (neither DISPLAY nor WAYLAND_DISPLAY is set). Run `lscode` for the terminal interface, or launch `lscode app` from a desktop session."));
    }
    // On Linux, avoid passing a non-dotted app_id (GLib rejects any id without '.', making
    // `gtk_application_new` return NULL so the window can never show). Leaving `app_id` unset
    // creates a valid non-unique `GtkApplication` whose `WM_CLASS` / Wayland `app_id` matches
    // `lscode.desktop` (`StartupWMClass=lscode`) and lets users open multiple windows cleanly.
    // Also default `WEBKIT_DISABLE_DMABUF_RENDERER=1` on Linux when unset so Nvidia, VM, and
    // older Wayland/X11 drivers (e.g. Zorin OS 17/18, Ubuntu 22.04/24.04) never crash or render
    // a blank WebKitGTK surface.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // SAFETY: called on the main thread before GTK/WebKitGTK spawns any helper threads.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
    let cwd = if cfg!(unix) && cwd == Path::new("/") {
        dirs::home_dir().unwrap_or(cwd)
    } else {
        cwd
    };
    let event_loop = EventLoopBuilder::<Ui>::with_user_event().build();
    #[cfg(target_os = "macos")]
    let _macos_menu = macos_menu::install();
    let page = Page(event_loop.create_proxy());
    let (to_bridge, from_page) = mpsc::unbounded_channel::<Value>();
    let (closing, closed) = std::sync::mpsc::channel::<()>();

    // The look of last time. LS Code is light until the user chooses dark, or the same as the OS
    // (then the window follows the OS preference).
    let mut look = saved_look();
    let fixed = match look {
        Some(l) if l.system => None,
        Some(l) if l.dark => Some(tao::window::Theme::Dark),
        _ => Some(tao::window::Theme::Light),
    };
    #[allow(unused_mut)]
    let mut wb = WindowBuilder::new()
        .with_title("LS Code")
        .with_min_inner_size(LogicalSize::new(560.0, 480.0))
        .with_window_icon(icon())
        .with_theme(fixed)
        .with_inner_size(LogicalSize::new(1180.0, 800.0))
        .with_visible(false);
    #[cfg(windows)]
    {
        // The same icon on the taskbar and in the window's corner.
        use tao::platform::windows::WindowBuilderExtWindows;
        wb = wb.with_taskbar_icon(icon());
    }
    let before = saved_place();
    let window = wb.build(&event_loop).map_err(|e| anyhow!("The window could not be opened: {e}"))?;
    let dark_now = match look {
        Some(l) if l.system => window.theme() == tao::window::Theme::Dark,
        Some(l) => l.dark,
        None => false,
    };
    #[cfg(windows)]
    let (hwnd, mut bg_brush) = {
        use tao::platform::windows::WindowExtWindows;
        let hwnd = window.hwnd() as *mut std::ffi::c_void;
        let mut bg_brush: Option<*mut std::ffi::c_void> = None;
        placement::set_backdrop_brush(hwnd, backdrop(dark_now), &mut bg_brush);
        if let Some(p) = before {
            placement::pre_size_hidden(hwnd, p);
        }
        (hwnd, bg_brush)
    };
    #[cfg(not(windows))]
    if let Some(p) = before {
        placement::apply(&window, p);
    }
    // What was last written, and when the window last moved or changed size without it being written yet.
    let mut written: Option<Place> = before;
    let mut changed: Option<Instant> = None;

    // The browser engine keeps its own cache/storage beside LS Code's home folder so Store /
    // system-installed copies always have a writable data directory.
    let data = crate::settings::ensure_home()?.join("window");
    let mut context = WebContext::new(Some(data));
    let ipc = to_bridge.clone();
    let ui = event_loop.create_proxy();
    // The on-screen tests hand files over as a drop does; nothing else may. They run the build
    // made for testing: the one people use cannot be driven from outside, so that a press on one
    // of its buttons is always a person's (see below).
    let testing = cfg!(debug_assertions) && std::env::var_os("LSCODE_APP_DEBUG_PORT").is_some();
    let initial_theme_name = match look {
        Some(l) if l.system => "system",
        Some(l) if l.dark => "dark",
        _ => "light",
    };
    let initial_theme_script = format!(
        "window.__LS_INITIAL_THEME={:?};window.__LS_INITIAL_DARK={};window.__LS_PLATFORM={:?};",
        initial_theme_name,
        if dark_now { "true" } else { "false" },
        current_platform(),
    );
    let rt = tokio::runtime::Handle::current();
    let mut builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_initialization_script(&initial_theme_script)
        .with_clipboard(true)
        .with_autoplay(true)
        .with_asynchronous_custom_protocol("lscode".into(), move |_id, request: Request<Vec<u8>>, responder| {
            let req_path = request.uri().path();
            if req_path == "/picture" {
                let query = request.uri().query().unwrap_or("").to_string();
                rt.spawn_blocking(move || responder.respond(picture(&query)));
            } else if req_path == "/localfile" {
                let query = request.uri().query().unwrap_or("").to_string();
                let method = request.method().as_str().to_string();
                let range = request.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_string);
                rt.spawn_blocking(move || responder.respond(local_media::serve_local_file(&query, &method, range.as_deref())));
            } else {
                responder.respond(asset(req_path));
            }
        })
        .with_url("lscode://localhost/index.html")
        .with_background_color(backdrop(dark_now))
        .with_ipc_handler(move |request: Request<String>| {
            // Only the built-in pages are listened to.
            if !is_own_page(&request.uri().to_string()) {
                return;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(request.body()) {
                match msg["t"].as_str() {
                    // These are the window's own business, and must not wait for the bridge
                    // (which may be signing in, or busy with something else).
                    Some("theme") => {
                        let _ = ui.send_event(Ui::Theme { dark: msg["dark"].as_bool().unwrap_or(true), system: msg["system"].as_bool().unwrap_or(false) });
                    }
                    Some("dictate") => {
                        let _ = ui.send_event(Ui::Dictate);
                    }
                    Some("reveal") => {
                        let _ = ui.send_event(Ui::Reveal);
                    }
                    Some("copy") => {
                        if let Some(text) = msg["text"].as_str() {
                            let _ = crate::tui::clipboard::copy_native(text);
                        }
                    }
                    // What the window itself tells the bridge is never taken from a page.
                    Some("closing") | Some("display_restarted") => {}
                    Some("dropped") if !testing => {}
                    _ => {
                        let _ = ipc.send(msg);
                    }
                }
            }
        })
        .with_navigation_handler(|url| is_own_page(&url))
        .with_drag_drop_handler({
            // Files dropped on the window are attached to the message being written; Enter/Leave drive the drop overlay.
            let dropped = to_bridge.clone();
            let drag_page = page.clone();
            move |event| {
                match event {
                    wry::DragDropEvent::Enter { .. } => drag_page.send(json!({ "t": "drag", "on": true })),
                    wry::DragDropEvent::Leave => drag_page.send(json!({ "t": "drag", "on": false })),
                    wry::DragDropEvent::Drop { paths, .. } => {
                        drag_page.send(json!({ "t": "drag", "on": false }));
                        let _ = dropped.send(json!({ "t": "dropped", "paths": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>() }));
                    }
                    _ => {}
                }
                true
            }
        })
        .with_devtools(cfg!(debug_assertions));

    #[cfg(windows)]
    {
        // The browser's own keys (reload, find, print, zoom) are off: this is an app, and a reload would only empty it.
        builder = builder.with_browser_accelerator_keys(cfg!(debug_assertions));
        // For looking at the pages from outside while testing. Only the build made for testing opens
        // a debugging port. In the one people use, what the page asks for (Start on the Crew page) has
        // to be the user's own hand, so external `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` is stripped
        // before passing our own compositor-stability args (`--disable-direct-composition`).
        if !cfg!(debug_assertions) {
            // SAFETY: on Windows a variable is taken away by a call to the system, which other
            // threads may make at the same moment; the danger this is marked for is on other systems.
            unsafe { std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS") };
        }
        if let Some(args) = main_browser_args() {
            builder = builder.with_additional_browser_args(args);
        }
    }

    #[cfg(not(windows))]
    {
        builder = builder.with_permission_handler(|kind| match kind {
            PermissionKind::Microphone | PermissionKind::ClipboardRead | PermissionKind::Autoplay => {
                PermissionResponse::Allow
            }
            _ => PermissionResponse::Default,
        });
    }

    #[cfg(target_os = "macos")]
    {
        let failed = event_loop.create_proxy();
        builder = builder.with_on_web_content_process_terminate_handler(move || {
            let _ = failed.send_event(Ui::PageFailed { code: -1 });
        });
    }

    #[cfg(target_os = "linux")]
    let webview = {
        let vbox = window
            .default_vbox()
            .ok_or_else(|| anyhow!("The Linux desktop window container could not be initialized. Ensure GTK3 is available, or run `lscode` in a terminal."))?;
        builder.build_gtk(vbox).map_err(|e| {
            anyhow!(
                "The window's page could not be shown ({e}). LS Code's Linux desktop window needs WebKitGTK 4.1 and GTK 3 (e.g. `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0`). The terminal works without it: run lscode."
            )
        })?
    };

    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window).map_err(|e| {
        if cfg!(windows) {
            anyhow!("The window's page could not be shown ({e}). LS Code's window needs Microsoft Edge WebView2, which comes with Windows 10 and 11; installing it from Microsoft fixes this. The terminal works without it: run lscode.")
        } else {
            anyhow!("The window's page could not be shown ({e}). The terminal works without it: run lscode.")
        }
    })?;

    // Secondary frameless transparent always-on-top overlay for the 3D LS-Line Robot.
    // Uses its own dedicated WebContext (`window-voice`) so per-pixel alpha transparency stays
    // cleanly isolated. Created on-demand when the user summons Voice (or pre-warmed only when
    // hands-free wake word is enabled).
    let voice_data_dir = crate::settings::ensure_home()?.join("window-voice");
    let mut voice_context: Option<WebContext> = None;
    let mut voice_overlay: Option<voice_overlay::VoiceOverlay> = None;
    let mut voice_told: Vec<(String, String)> = Vec::new();
    let mut voice_due: Option<Instant> = None;
    let mut voice_planned = false;
    let voice_proxy = event_loop.create_proxy();

    #[cfg(windows)]
    let (mut revealed, reveal_deadline) = {
        // Cloak the window in DWM before showing it so WebView2's GPU compositor runs unthrottled and
        // paints the first real frame completely out of sight, then uncloak cleanly in one frame.
        placement::set_cloak(hwnd, true);
        if let Some(p) = before {
            if !placement::apply(hwnd, p) {
                window.set_visible(true);
            }
        } else {
            window.set_visible(true);
        }
        (false, Instant::now() + Duration::from_millis(900))
    };
    #[cfg(not(windows))]
    let (mut revealed, reveal_deadline) = {
        // WebKitGTK (X11/Wayland) and macOS WKWebView paint `with_background_color` natively with
        // no Win32 white flash, and Wayland pauses rAF on hidden surfaces, so show immediately.
        window.set_visible(true);
        window.set_focus();
        (true, Instant::now())
    };

    // The engine tells the window when one of its processes ends. When it is the page's own, the
    // engine shows an error page of its own and everything on screen is gone; the window is told
    // here and starts the page again (see `Ui::PageFailed` below).
    #[cfg(windows)]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED, ICoreWebView2ProcessFailedEventArgs2};
        use windows_core::Interface;
        use wry::WebViewExtWindows;
        let failed = event_loop.create_proxy();
        let handler = webview2_com::ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
            unsafe { args.ProcessFailedKind(&mut kind)? };
            // Only the page's own process is the window's to start again. The engine restarts its
            // helpers (graphics, network) by itself, and a page that is merely slow may come back.
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                let mut code = 0i32;
                if let Ok(more) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                    let _ = unsafe { more.ExitCode(&mut code) };
                }
                let _ = failed.send_event(Ui::PageFailed { code });
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = unsafe { webview.webview().add_ProcessFailed(&handler, &mut token) };
    }
    // When the page's process last ended, to tell one failure from a page that cannot be shown at all.
    let mut page_failures: Vec<Instant> = Vec::new();
    let mut last_title = String::from("LS Code");

    tokio::spawn(async move {
        bridge(settings, cwd, from_page, page).await;
        let _ = closing.send(());
    });

    event_loop.run(move |event, target, flow| {
        #[cfg(target_os = "macos")]
        let _keep_menu = &_macos_menu;
        if !revealed && Instant::now() >= reveal_deadline {
            revealed = true;
            #[cfg(windows)]
            {
                placement::set_cloak(hwnd, false);
                placement::bring_to_front(hwnd);
            }
            #[cfg(not(windows))]
            window.set_visible(true);
            window.set_focus();
        }
        if revealed && !voice_planned {
            voice_planned = true;
            voice_due = Some(Instant::now() + VOICE_AFTER);
        }
        if voice_overlay.is_none() {
            let due = voice_due.take_if(|at| Instant::now() >= *at).is_some();
            let called = matches!(event, WinEvent::UserEvent(Ui::VoiceNeeded | Ui::VoiceShow));
            // Only pre-warm the transparent overlay in the background when offline wake word is active;
            // otherwise create it lazily on first explicit call/preview so startup spawns no second renderer.
            let prewarm = due && {
                let vc = crate::voice::VoiceConfig::load();
                vc.enabled && vc.wake_word_enabled
            };
            if called || prewarm {
                let vc = voice_context.get_or_insert_with(|| WebContext::new(Some(voice_data_dir.clone())));
                voice_overlay = voice_overlay::VoiceOverlay::create(target, vc, voice_proxy.clone());
                if let Some(ov) = voice_overlay.as_mut() {
                    for (_, msg) in voice_told.drain(..) {
                        ov.post(msg);
                    }
                }
            }
        }
        // The place is written a moment after the window stops moving, so it is kept even when
        // LS Code is ended some other way than by closing its window.
        if revealed && changed.is_some_and(|at| at.elapsed() >= Duration::from_millis(400)) {
            changed = None;
            #[cfg(windows)]
            let cur_place = placement::read(hwnd);
            #[cfg(not(windows))]
            let cur_place = placement::read(&window);
            if let Some(p) = cur_place.filter(|p| Some(*p) != written) {
                save_place(p);
                written = Some(p);
            }
        }
        *flow = if !revealed {
            ControlFlow::WaitUntil(reveal_deadline)
        } else {
            let voice = voice_due.filter(|_| voice_overlay.is_none());
            match changed.map(|at| at + Duration::from_millis(400)).into_iter().chain(voice).min() {
                Some(at) => ControlFlow::WaitUntil(at),
                None => ControlFlow::Wait,
            }
        };
        match event {
            WinEvent::UserEvent(Ui::Reveal) => {
                if !revealed {
                    revealed = true;
                    #[cfg(windows)]
                    {
                        placement::set_cloak(hwnd, false);
                        placement::bring_to_front(hwnd);
                    }
                    #[cfg(not(windows))]
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            WinEvent::UserEvent(Ui::Msg(json_text)) => {
                post_json_to_main(&webview, &json_text);
            }
            WinEvent::UserEvent(Ui::VoiceOverlayReady) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.mark_ready();
                }
            }
            WinEvent::UserEvent(Ui::VoiceShow) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.show();
                }
            }
            WinEvent::UserEvent(Ui::VoiceHide) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.hide();
                }
                let _ = to_bridge.send(json!({ "t": "voice_overlay_closed" }));
                post_json_to_main(&webview, r#"{"t":"voice_state","active":false}"#);
            }
            WinEvent::UserEvent(Ui::VoiceMsg(json_text)) => match voice_overlay.as_mut() {
                Some(ov) => ov.post(json_text),
                None => keep_for_voice(&mut voice_told, json_text),
            },
            // Its window was made above, before the message that begins the call.
            WinEvent::UserEvent(Ui::VoiceNeeded) => {}
            WinEvent::UserEvent(Ui::VoiceDragStart) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.begin_drag();
                }
            }
            WinEvent::UserEvent(Ui::VoiceDragMove) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.move_drag();
                }
            }
            WinEvent::UserEvent(Ui::VoiceDragEnd) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.end_drag();
                }
            }
            WinEvent::UserEvent(Ui::VoiceResetPos) => match voice_overlay.as_mut() {
                Some(ov) => ov.reset_position(),
                None => voice_overlay::VoiceOverlay::forget_position(),
            },
            WinEvent::UserEvent(Ui::VoiceSetCaptions(enabled)) => {
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.set_captions(enabled);
                }
            }
            WinEvent::UserEvent(Ui::VoiceFocusMain) => {
                window.set_visible(true);
                window.set_minimized(false);
                #[cfg(windows)]
                placement::bring_to_front(hwnd);
                window.set_focus();
            }
            WinEvent::UserEvent(Ui::PageFailed { code }) => {
                // Loading the page again starts a new process for it. The conversation lives in the
                // background service and is shown again from there, so nothing is lost; the bridge is
                // told, so the fresh page can be given back what only the old one knew.
                let now = Instant::now();
                page_failures.retain(|at| now.duration_since(*at) < PAGE_FAILURE_SPAN);
                page_failures.push(now);
                let again = page_failures.len() <= PAGE_RESTARTS;
                note_page_failure(code, again);
                if again {
                    let _ = to_bridge.send(json!({ "t": "display_restarted", "code": code }));
                    let _ = webview.reload();
                }
            }
            WinEvent::UserEvent(Ui::Nudge) => window.request_user_attention(Some(UserAttentionType::Informational)),
            WinEvent::UserEvent(Ui::Title(title)) => {
                if title != last_title {
                    window.set_title(&title);
                    last_title = title;
                }
            }
            WinEvent::UserEvent(Ui::Dictate) => {
                #[cfg(windows)]
                {
                    // The keys go to whichever window is in front. When that is no longer this one (the
                    // user has moved on), they are not pressed at all.
                    if !dictate::in_front(hwnd) {
                        post_json_to_main(&webview, r#"{"t":"toast","text":"Click in LS Code's window first, then choose Dictate again."}"#);
                    } else if !dictate::start() {
                        post_json_to_main(&webview, r#"{"t":"toast","text":"Windows did not start voice typing. Press the Windows key and H together to start it yourself."}"#);
                    }
                }
                #[cfg(target_os = "macos")]
                {
                    post_json_to_main(&webview, r#"{"t":"toast","text":"Use Edit → Start Dictation or press the Dictation (Fn) key twice — or click Voice in the top bar."}"#);
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                {
                    post_json_to_main(&webview, r#"{"t":"toast","text":"Click Voice in the top bar for live voice interaction on Linux."}"#);
                }
            }
            WinEvent::UserEvent(Ui::Theme { dark, system }) => {
                let now = Look { dark, system };
                if look != Some(now) {
                    window.set_theme(if system { None } else { Some(if dark { tao::window::Theme::Dark } else { tao::window::Theme::Light }) });
                    let bg = backdrop(dark);
                    #[cfg(windows)]
                    placement::set_backdrop_brush(hwnd, bg, &mut bg_brush);
                    let _ = webview.set_background_color(bg);
                    save_look(now);
                    look = Some(now);
                }
            }
            WinEvent::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                if voice_overlay.as_ref().is_some_and(|ov| ov.window_id() == window_id) {
                    if let Some(ov) = voice_overlay.as_mut() {
                        ov.hide();
                    }
                    let _ = to_bridge.send(json!({ "t": "voice_overlay_closed" }));
                    return;
                }
                if let Some(ov) = voice_overlay.as_mut() {
                    ov.hide();
                }
                // The session is told the window is going, and given a moment to let go properly:
                // a task that is running carries on in the background service.
                if revealed {
                    #[cfg(windows)]
                    let cur_place = placement::read(hwnd);
                    #[cfg(not(windows))]
                    let cur_place = placement::read(&window);
                    if let Some(p) = cur_place {
                        save_place(p);
                    }
                }
                let _ = to_bridge.send(json!({ "t": "closing" }));
                let _ = closed.recv_timeout(Duration::from_millis(1500));
                *flow = ControlFlow::Exit;
            }
            WinEvent::WindowEvent { window_id, event: WindowEvent::Resized(_) | WindowEvent::Moved(_), .. }
                if window_id == window.id() =>
            {
                if revealed {
                    changed = Some(Instant::now());
                    *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(400));
                }
            }
            _ => {}
        }
    })
}

/// A session and its stream of events.
struct Live {
    collaboration: bool,
    collaboration_rounds: bool,
    collaboration_team: bool,
    handle: EngineHandle,
    events: mpsc::UnboundedReceiver<Event>,
    cwd: PathBuf,
    /// Its name in the background service, when it lives there.
    session: Option<String>,
    /// The session lives in the background service, so what it did before this window opened is replayed first.
    replaying: bool,
    /// Set when the background service handed over to a new copy of the program: the stream of
    /// events ends, and the conversation is opened again in the new service.
    moved: Arc<AtomicBool>,
    /// The service is an earlier copy of the program that could not be replaced yet.
    kept: Option<crate::daemon::Kept>,
}

/// Starts a session in `cwd`, or (with `attach`) opens one that is running in the background service.
async fn open_session(startup: &crate::Startup, settings: &Settings, cwd: &std::path::Path, attach: Option<String>) -> Result<Live> {
    let attaching = attach.is_some();
    let hello = match attach {
        Some(id) => crate::daemon::Hello::Attach { session: Some(id) },
        None => crate::daemon::Hello::New { cwd: cwd.to_path_buf(), settings: settings.clone() },
    };
    match crate::daemon::open(hello).await {
        Ok(link) => {
            // If an older background service booted this session with stale auth state compared
            // to the window's fresh login/logout, immediately refresh the session's auth & models.
            if link.startup.as_ref().is_some_and(|s| s.signed_in != startup.signed_in) {
                link.handle.send(Command::Refresh);
            }
            Ok(Live { handle: link.handle, events: link.events, cwd: link.cwd, session: Some(link.session), replaying: true, moved: link.moved, kept: link.kept, collaboration: link.collaboration, collaboration_rounds: link.collaboration_rounds, collaboration_team: link.collaboration_team })
        }
        Err(e) if attaching => Err(e),
        // Without the background service a session still works, inside this window.
        Err(_) => {
            let (handle, events) = agent::spawn(EngineConfig { api: startup.api.clone(), cwd: cwd.to_path_buf(), settings: settings.clone(), remote: startup.remote.clone(), models: startup.models.clone() }).map_err(|e| anyhow!(e))?;
            Ok(Live { handle, events, cwd: cwd.to_path_buf(), session: None, replaying: false, moved: Arc::default(), kept: None, collaboration: true, collaboration_rounds: true, collaboration_team: true })
        }
    }
}

/// The model a crew's robot works with when it has none of its own: the one new conversations
/// start with, as it is at this moment.
fn usual_model(startup: &crate::Startup) -> Option<String> {
    agent::starting_model(&Settings::for_new_session(), &startup.remote, &startup.models)
}

/// Signs this computer in from the window: shows the code, opens the page, waits for the yes.
async fn sign_in(page: &Page) -> Result<()> {
    let api = Api::new(None)?;
    let start = api.login_start().await.map_err(|e| anyhow!(e.to_string()))?;
    page.send(json!({ "t": "signin", "code": start.user_code, "url": start.verification_url }));
    let _ = open::that(&start.verification_url_complete);
    let deadline = Instant::now() + Duration::from_secs(start.expires_in.max(60));
    let wait = Duration::from_secs(start.interval.clamp(2, 15));
    loop {
        tokio::time::sleep(wait).await;
        if Instant::now() > deadline {
            return Err(anyhow!("The code ran out of time. Choose Sign in to get a new one."));
        }
        match api.login_poll(&start.device_code).await {
            Ok(p) => match p.status.as_str() {
                "approved" => {
                    let token = p.token.ok_or_else(|| anyhow!("The server approved the sign-in but sent no token. Try again."))?;
                    crate::auth::save_token(&token)?;
                    return Ok(());
                }
                "denied" => return Err(anyhow!("The sign-in was refused in the browser.")),
                "expired" => return Err(anyhow!("The code ran out of time. Choose Sign in to get a new one.")),
                _ => {}
            },
            Err(crate::api::ApiError::Network(_)) => {}
            Err(e) if e.status() == 429 => tokio::time::sleep(Duration::from_secs(5)).await,
            Err(e) => return Err(anyhow!(e.to_string())),
        }
    }
}

/// What came from the page while the bridge waited for one kind of message.
enum Waited {
    Got,
    /// The page was loaded afresh (its process had ended and the window started it again). It
    /// knows nothing now, and has to be told again where things stand.
    Reloaded,
    Closed,
}

async fn wait_or_reload(from_page: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Waited {
    loop {
        let Some(msg) = from_page.recv().await else { return Waited::Closed };
        match msg["t"].as_str() {
            Some(t) if t == kind => return Waited::Got,
            Some("closing") => return Waited::Closed,
            Some("ready") => return Waited::Reloaded,
            _ => {}
        }
    }
}

/// Waits for one kind of message from the page. None when the window was closed instead.
async fn wait_for(from_page: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Option<Value> {
    loop {
        let msg = from_page.recv().await?;
        match msg["t"].as_str() {
            Some(t) if t == kind => return Some(msg),
            Some("closing") => return None,
            _ => {}
        }
    }
}

/// The project folders the user added to the list by hand, and the ones they took off it. Every
/// folder a conversation was had in is a project too; this file only adds to and hides from that.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Projects {
    #[serde(default)]
    pinned: Vec<String>,
    #[serde(default)]
    hidden: Vec<String>,
}

impl Projects {
    fn path() -> PathBuf {
        crate::settings::home_dir().join("projects.json")
    }
    fn load() -> Projects {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), text);
        }
    }
    fn same(a: &str, b: &str) -> bool {
        let tidy = |p: &str| p.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
        tidy(a) == tidy(b)
    }
    /// Remembers the folder being left and pins the folder being opened in a single read-write pass.
    fn switch(from: &str, to: &str) {
        let mut p = Self::load();
        if !p.hidden.iter().any(|h| Self::same(h, from)) && !p.pinned.iter().any(|x| Self::same(x, from)) {
            p.pinned.push(from.to_string());
        }
        p.hidden.retain(|h| !Self::same(h, to));
        if !p.pinned.iter().any(|x| Self::same(x, to)) {
            p.pinned.push(to.to_string());
        }
        p.save();
    }
    /// Takes a folder off the list. Its conversations stay saved.
    fn hide(folder: &str) {
        let mut p = Self::load();
        p.pinned.retain(|x| !Self::same(x, folder));
        if !p.hidden.iter().any(|h| Self::same(h, folder)) {
            p.hidden.push(folder.to_string());
        }
        p.save();
    }
}

/// The settings a page may change directly. Everything else has its own message, or is not for a page to set.
const PAGE_SETTINGS: [&str; 23] = [
    "browser_own", "browser_sensitive_off", "browser_pointer_off", "browser_windows", "sounds_off", "auto_update_off", "guard_off", "secrets_hidden", "auto_route", "short_replies", "compact_off", "verify_on_finish_off", "temperature", "proxy_mode", "model_judge", "model_subagent", "effort_judge", "effort_subagent", "judge_max_steps", "judge_questions", "goal_max_rounds", "subagent_max_steps",
    "compact_at",
];

/// The files and folders the user chose or dropped, as the page lists them: each with its path and its name.
fn files_for_page(paths: Vec<PathBuf>, cwd: &Path) -> Value {
    let files: Vec<PathBuf> = paths.iter().filter(|p| p.is_file()).take(50).cloned().collect();
    {
        let mut attached = ATTACHED.lock().unwrap();
        attached.extend(files.iter().filter_map(|p| p.canonicalize().ok()));
        // Only the latest are kept; an older one that is still on screen simply shows its name.
        let extra = attached.len().saturating_sub(200);
        attached.drain(..extra);
    }
    let root = std::fs::canonicalize(cwd).ok();
    let dirs: Vec<Value> = paths
        .into_iter()
        .filter(|p| p.is_dir())
        .take(20)
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let rel = root.as_ref().and_then(|r| {
                let canon = std::fs::canonicalize(&p).ok()?;
                let strip = canon.strip_prefix(r).ok()?;
                let s = strip.to_string_lossy().replace('\\', "/");
                if s.is_empty() { None } else { Some(s) }
            });
            json!({ "path": p.display().to_string(), "name": name, "rel": rel })
        })
        .collect();
    json!({
        "t": "files",
        "list": files.into_iter().map(|p| json!({ "path": p.display().to_string(), "name": p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() })).collect::<Vec<_>>(),
        "dirs": dirs,
    })
}

/// Carries messages between the pages and the session, for as long as the window is open.
async fn bridge(mut settings: Settings, mut cwd: PathBuf, mut from_page: mpsc::UnboundedReceiver<Value>, page: Page) {
    // Always preconnect in parallel with WebView2 loading using the fast startup cache (<5ms)
    // while refreshing cloud config/models in the background, so the window opens straight into the UI.
    let mut preconnect = Some(tokio::spawn(crate::connect_fast()));
    if wait_for(&mut from_page, "ready").await.is_none() {
        return;
    }
    // Preserved across an in-app sign-in so the user's open conversation stays right where they left it.
    let mut resume_across_account: Option<String> = None;

    // Start the local loopback Voice Gateway, offline "Hey LS" wake word controller, and global hotkey.
    let wake_ctrl = crate::voice::wake::WakeController::new();
    let hotkey_ctrl = crate::voice::wake::HotkeyController::new();
    let (wake_tx, mut wake_rx) = mpsc::unbounded_channel::<crate::voice::wake::WakeSignal>();
    let (ov_tx, mut ov_rx) = mpsc::unbounded_channel::<crate::voice::gateway::OverlayEvent>();
    let voice_gateway = crate::voice::gateway::LocalVoiceGateway::start(wake_ctrl.clone(), ov_tx).await.ok();
    let mut voice_call_active = false;
    {
        let vcfg = crate::voice::VoiceConfig::load();
        if let Some(gw) = &voice_gateway {
            page.voice_msg(json!({
                "t": "voice_init",
                "ws_url": gw.ws_url,
                "voice": vcfg.voice_name,
                "model": vcfg.model,
                "show_captions": vcfg.show_captions,
            }));
        }
        if vcfg.enabled && vcfg.wake_word_enabled {
            wake_ctrl.configure(true, &vcfg.wake_phrase, vcfg.wake_sensitivity, wake_tx.clone());
        }
        hotkey_ctrl.configure(vcfg.enabled, &vcfg.hotkey, wake_tx.clone());
        let page_v = page.clone();
        let wake_on = vcfg.enabled && vcfg.wake_word_enabled;
        tokio::spawn(async move {
            let payload = crate::voice::ui_status_payload().await;
            page_v.send(json!({ "t": "data", "what": "voice", "data": payload }));
            if wake_on {
                tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
                let payload2 = crate::voice::ui_status_payload().await;
                page_v.send(json!({ "t": "data", "what": "voice", "data": payload2 }));
            }
        });
    }
    'account: loop {
        let mut startup = match preconnect.take() {
            Some(handle) => match handle.await {
                Ok(Ok(s)) => s,
                _ => match crate::connect().await {
                    Ok(s) => s,
                    Err(_) => crate::Startup {
                        api: Api::new(None).unwrap_or_else(|_| panic!("TLS init failed")),
                        remote: crate::api::RemoteConfig::guest(),
                        models: Vec::new(),
                        signed_in: false,
                        offline_note: Some("Working in local mode.".to_string()),
                    },
                },
            },
            None => match crate::connect().await {
                Ok(s) => s,
                Err(_) => crate::Startup {
                    api: Api::new(None).unwrap_or_else(|_| panic!("TLS init failed")),
                    remote: crate::api::RemoteConfig::guest(),
                    models: Vec::new(),
                    signed_in: false,
                    offline_note: Some("Working in local mode.".to_string()),
                },
            },
        };

        // A session running in the background that the user chose to open, instead of starting a new one.
        let mut attach: Option<String> = None;
        // A saved conversation to open in the session that is started next.
        let mut resume_next: Option<String> = resume_across_account.take();
        // The window opens its conversation again by itself when the background service hands over
        // to a new copy of the program, so the service need not wait for the window to be closed.
        crate::daemon::follows_a_move();
        // Said once per window: the service is an earlier copy that has to be restarted by hand.
        let mut told_old_service = false;
        // The page's process ended and the window started the page again (the code it ended with).
        // The fresh page is told once it has been given the conversation back.
        let mut restarted: Option<i64> = None;
        // The launcher that started a newly installed copy waits to hear that it came up (see `install`).
        let mut told_installer = false;
        let mut background = notifications::Background::default();
        'session: loop {
            let wanted = attach.take();
            let mut live = match open_session(&startup, &settings, &cwd, wanted.clone()).await {
                Ok(l) => l,
                Err(e) if wanted.is_some() => {
                    page.toast(format!("That session could not be opened: {e:#}"));
                    continue 'session;
                }
                Err(e) => {
                    page.toast(format!("A session could not be started: {e:#}"));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue 'session;
                }
            };
            cwd = live.cwd.clone();
            *PROJECT.lock().unwrap() = Some(cwd.clone());
            page.send(json!({ "t": "reset" }));
            let tp = team_payload(&startup);
            let boot_latest = crate::update::pick_latest(
                startup.remote.latest_version.as_deref(),
                crate::update::cached_latest_version().as_deref(),
            );
            let boot_source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
            page.send(json!({
                "t": "boot", "ready": true, "signedIn": startup.signed_in, "version": VERSION,
                "email": startup.remote.account.email, "plan": startup.remote.account.plan.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
                "team": tp["team"], "teams": tp["teams"], "can_create_team": tp["can_create_team"],
                "can_share_team_providers": tp["can_share_team_providers"], "teams_url": tp["teams_url"],
                "models": desktop_models(&startup.models), "settings": settings.session_part(), "cwd": cwd.display().to_string(),
                "proxy": crate::settings::proxy_address().is_some(), "replaying": live.replaying, "store": crate::store::packaged(),
                "platform": current_platform(), "keyring_label": keyring_label(),
                "latest_version": boot_latest, "install_source": boot_source,
            }));
            if !told_installer {
                told_installer = true;
                tokio::task::spawn_blocking(crate::install::confirm_running);
            }
            if let Some(note) = startup.offline_note.take() {
                page.send(json!({ "t": "toast", "ms": 7000, "text": note }));
            }

            if let Some(id) = resume_next.take() {
                live.handle.send(Command::Resume(id));
            }
            if let Some(code) = restarted.take() {
                page.send(json!({ "t": "recovered", "code": code }));
            }
            // Background release, daemon status & startup subscription refresh (non-blocking):
            // informs Store/direct installs of newer releases AND pushes newly detected subscriptions
            // into the model picker right after first boot or upgrade without needing a restart.
            {
                let page_bg = page.clone();
                let handle_bg = live.handle.clone();
                let boot_sub_ids: Vec<String> = startup
                    .models
                    .iter()
                    .filter(|m| crate::subscriptions::is_subscription_id(&m.id))
                    .map(|m| m.id.clone())
                    .collect();
                let remote_latest = startup.remote.latest_version.clone();
                let cur_sess = live.session.clone();
                let should_prompt_old = live.kept.as_ref().is_some_and(|k| !k.by_itself) && !told_old_service;
                if should_prompt_old {
                    told_old_service = true;
                }
                tokio::spawn(async move {
                    let (latest, status) = tokio::join!(
                        crate::update::latest_version_hint(remote_latest.as_deref()),
                        crate::daemon::inspect()
                    );
                    let source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
                    page_bg.send(json!({
                        "t": "update_info",
                        "latest_version": latest,
                        "install_source": source,
                        "checked": false,
                    }));
                    page_bg.send(json!({
                        "t": "service_status",
                        "data": status,
                        "current_session": cur_sess,
                        "open_modal": should_prompt_old,
                    }));
                    crate::subscriptions::wait_background_warm(Duration::from_secs(12)).await;
                    let mut now_subs = Vec::new();
                    crate::subscriptions::extend(&mut now_subs);
                    let now_sub_ids: Vec<String> = now_subs.into_iter().map(|m| m.id).collect();
                    if now_sub_ids != boot_sub_ids {
                        handle_bg.send(Command::ReloadProviders);
                    }
                });
            }
            // Which saved conversation is on screen, for opening it again after the service moved.
            let mut saved = String::new();

            // The session's settings as the user last changed them here; see Settings::remember_changes.
            let mut seen = settings.clone();
            let mut rev = 0u64;
            let mut foreground = notifications::Foreground::default();
            let mut watching = true;
            let mut check = Box::pin(notifications::check());
            let mut timers = false;
            let mut jobs = false;
            let mut repeating = false;
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            // Deduplicate periodic poll payloads so unchanged sessions/crews/git skip WebView2 IPC + JS redraws.
            let last_sessions: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
            let last_crews: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
            let last_git_info: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
            // Dropping this receiver on a switch also discards the old chat's in-flight polls.
            let (sessions_tx, mut sessions_rx) = mpsc::unbounded_channel::<(u64, Vec<crate::daemon::SessionInfo>, String)>();
            let mut sessions_seq = 0;
            let git_seq = Arc::new(AtomicU64::new(0));
            let search_sessions_seq = Arc::new(AtomicU64::new(0));
            let search_bm25_seq = Arc::new(AtomicU64::new(0));
            let lsp_snapshot_seq = Arc::new(AtomicU64::new(0));
            let mut last_title = String::new();
            let (folder_tx, mut folder_rx) = mpsc::unbounded_channel::<PathBuf>();
            // Optional in-app LessStrict sign-in state (cancellable without leaving the workspace).
            let mut signin_cancel: Option<tokio_util::sync::CancellationToken> = None;
            let (signin_tx, mut signin_rx) = mpsc::unbounded_channel::<Result<(), String>>();
            // Team config updates (active workspace switch / shared provider updates) pushed back into the loop.
            let (team_tx, mut team_rx) = mpsc::unbounded_channel::<(crate::api::RemoteConfig, bool)>();

            loop {
                let busy = foreground.in_use(live.replaying);
                if settings.sounds_off {
                    foreground.stop_reminders();
                }
                tokio::select! {
                    Some(sig) = wake_rx.recv() => {
                        let vcfg = crate::voice::VoiceConfig::load();
                        if !vcfg.enabled {
                            continue;
                        }
                        match sig {
                            crate::voice::wake::WakeSignal::Hotkey if voice_call_active => {
                                voice_call_active = false;
                                page.voice_msg(json!({ "t": "voice_stop" }));
                                page.voice_hide();
                                page.send(json!({ "t": "voice_state", "active": false }));
                            }
                            crate::voice::wake::WakeSignal::WakeWord { .. } if voice_call_active || !vcfg.wake_word_enabled => {}
                            other => {
                                let (reason, trig_label) = match other {
                                    crate::voice::wake::WakeSignal::WakeWord { phrase, confidence } => (
                                        "wake_word",
                                        format!("Wake word: \"{phrase}\" ({confidence:.2})"),
                                    ),
                                    crate::voice::wake::WakeSignal::Hotkey => (
                                        "hotkey",
                                        format!("Global shortcut ({})", vcfg.hotkey),
                                    ),
                                };
                                crate::voice::wake::record_trigger(trig_label);
                                // Pause offline wake immediately before starting WebView2 audio so no second wake fires.
                                wake_ctrl.set_paused(true);
                                voice_call_active = true;
                                if vcfg.overlay_enabled {
                                    page.voice_show();
                                }
                                page.voice_msg(json!({
                                    "t": "voice_start",
                                    "reason": reason,
                                    "voice": vcfg.voice_name,
                                    "model": vcfg.model,
                                    "show_captions": vcfg.show_captions,
                                }));
                                page.send(json!({ "t": "voice_state", "active": true }));
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let payload = crate::voice::ui_status_payload().await;
                                    page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                });
                            }
                        }
                    }
                    Some(oev) = ov_rx.recv() => {
                        match oev {
                            crate::voice::gateway::OverlayEvent::Show { .. } => {
                                // Only honour gateway Show while an explicit call is already active;
                                // prevents a stale in-flight WS start frame from resurrecting a closed overlay.
                                if voice_call_active {
                                    if crate::voice::VoiceConfig::load().overlay_enabled {
                                        page.voice_show();
                                    }
                                    page.send(json!({ "t": "voice_state", "active": true }));
                                }
                            }
                            crate::voice::gateway::OverlayEvent::Hide => {
                                voice_call_active = false;
                                page.voice_hide();
                                page.send(json!({ "t": "voice_state", "active": false }));
                            }
                            crate::voice::gateway::OverlayEvent::FocusSession(id) => {
                                page.voice_focus_main();
                                if live.session.as_deref() != Some(id.as_str()) {
                                    live.handle.leave(!busy && !timers && !jobs && !repeating);
                                    attach = Some(id);
                                    continue 'session;
                                }
                            }
                            crate::voice::gateway::OverlayEvent::VoiceChanged(_) => {
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let payload = crate::voice::ui_status_payload().await;
                                    page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                });
                            }
                            crate::voice::gateway::OverlayEvent::ProactiveWake { prompt } => {
                                let vcfg = crate::voice::VoiceConfig::load();
                                if vcfg.enabled && vcfg.proactive_alerts && !voice_call_active {
                                    crate::voice::wake::record_trigger("Watched session alert");
                                    wake_ctrl.set_paused(true);
                                    voice_call_active = true;
                                    if vcfg.overlay_enabled {
                                        page.voice_show();
                                    }
                                    page.voice_msg(json!({
                                        "t": "voice_start",
                                        "reason": "alert",
                                        "voice": vcfg.voice_name,
                                        "model": vcfg.model,
                                        "show_captions": vcfg.show_captions,
                                        "prompt": prompt,
                                    }));
                                    page.send(json!({ "t": "voice_state", "active": true }));
                                }
                            }
                        }
                    }
                    Some((remote_cfg, refresh_models)) = team_rx.recv() => {
                        startup.remote = remote_cfg;
                        let tp = team_payload(&startup);
                        page.send(json!({ "t": "team_state", "data": tp.clone() }));
                        page.send(json!({ "t": "data", "what": "team", "data": tp }));
                        if refresh_models {
                            live.handle.send(Command::Refresh);
                        }
                    }
                    Some(res) = signin_rx.recv() => {
                        signin_cancel = None;
                        match res {
                            Ok(()) => {
                                crate::daemon::notify_auth_changed().await;
                                resume_across_account = Some(saved.clone()).filter(|id| !id.is_empty() && crate::history::stamp(id).is_some());
                                live.handle.leave(!busy && !timers && !jobs && !repeating);
                                page.send(json!({ "t": "signin_done", "ok": true }));
                                page.send(json!({ "t": "toast", "ms": 6000, "text": "Signed in to LessStrict — cloud models and free offers are now available." }));
                                continue 'account;
                            }
                            Err(e) if e == "cancelled" => {
                                page.send(json!({ "t": "signin_done", "ok": false }));
                            }
                            Err(e) => {
                                let unreachable = e.contains("Could not reach LessStrict");
                                let proxy = crate::settings::proxy_with(Settings::load().proxy_mode).filter(|_| unreachable).map(|(address, _)| crate::settings::mask_proxy(&address));
                                page.send(json!({ "t": "signin_error", "text": e, "signedIn": crate::auth::load_token().is_some(), "unreachable": unreachable, "proxy": proxy }));
                            }
                        }
                    }
                    Some(dir) = folder_rx.recv() => {
                        if dir.is_dir() {
                            let (from_s, to_s) = (cwd.display().to_string(), dir.display().to_string());
                            let _ = tokio::task::spawn_blocking(move || Projects::switch(&from_s, &to_s)).await;
                            live.handle.leave(!busy && !timers && !jobs && !repeating);
                            cwd = dir;
                            settings = Settings::for_new_session();
                            continue 'session;
                        } else {
                            page.toast(format!("{} is not there any more.", dir.display()));
                        }
                    }
                    ev = live.events.recv() => {
                        let Some(first) = ev else {
                            if live.moved.load(Ordering::Relaxed) {
                                // Nothing was running: the service waited for that. What is on screen
                                // is saved, and is opened again in the new service.
                                resume_next = Some(saved.clone()).filter(|id| !id.is_empty() && crate::history::stamp(id).is_some());
                                page.send(json!({ "t": "toast", "ms": 6000, "text": "LS Code's background service moved to the updated program. Your conversation carries on." }));
                                continue 'session;
                            }
                            page.send(json!({ "t": "events", "list": [{ "Error": "The session ended. Start a new conversation to carry on." }, { "TurnFinished": "Failed" }] }));
                            // The user's next message starts a new session; so does a page loaded afresh.
                            if let Waited::Closed = wait_or_reload(&mut from_page, "cmd").await {
                                return;
                            }
                            continue 'session;
                        };
                        // Everything that is already waiting goes to the page in one piece, coalescing
                        // consecutive text/reasoning deltas. During fast streaming bursts, wait up to
                        // 12ms to bundle rapid token chunks into a single WebView2 evaluate_script call.
                        let streaming_chunk = matches!(first, Event::Text(_) | Event::Reasoning(_));
                        let mut batch = vec![first];
                        while batch.len() < 400 {
                            match live.events.try_recv() {
                                Ok(e) => push_merged(&mut batch, e),
                                Err(_) => break,
                            }
                        }
                        if streaming_chunk && !live.replaying && batch.len() < 64 && matches!(batch.last(), Some(Event::Text(_) | Event::Reasoning(_))) {
                            let deadline = tokio::time::Instant::now() + Duration::from_millis(12);
                            while batch.len() < 64 {
                                match tokio::time::timeout_at(deadline, live.events.recv()).await {
                                    Ok(Some(e)) => {
                                        let keep = matches!(e, Event::Text(_) | Event::Reasoning(_));
                                        push_merged(&mut batch, e);
                                        if !keep {
                                            break;
                                        }
                                    }
                                    _ => break,
                                }
                            }
                        }
                        let cue = foreground.batch(&mut batch, &mut live.replaying);
                        for e in &batch {
                            match e {
                                // The session's list of models changed (a provider of the user's own was added or removed).
                                // Or the account was asked about again: its plan may now include, or no longer include, providers of its own.
                                Event::Refreshed { models, own, local, .. } => {
                                    startup.models = models.clone();
                                    startup.remote.features.own_models = *own;
                                    startup.remote.features.local_models = Some(*local);
                                    let reason = startup.remote.local_models_reason().to_string();
                                    let local_ok = *local;
                                    let page_c = page.clone();
                                    tokio::spawn(async move {
                                        if let Ok(payload) = tokio::task::spawn_blocking(move || manage::local(local_ok, &reason)).await {
                                            page_c.send(json!({ "t": "data", "what": "local", "data": payload }));
                                        }
                                    });
                                }
                                Event::State(s) => {
                                    if let Some(theirs) = s.settings.as_deref().filter(|_| s.settings_rev >= rev) {
                                        // What a session says about itself (a resumed one, say) is its own, not a change made here.
                                        settings.adopt_session(theirs);
                                        rev = s.settings_rev;
                                        seen = settings.clone();
                                    }
                                    timers = !s.timers.is_empty();
                                    jobs = !s.jobs.is_empty();
                                    repeating = s.repeat.is_some();
                                    saved = s.session.clone();
                                    if !s.cwd.is_empty() {
                                        let next_cwd = PathBuf::from(&s.cwd);
                                        if next_cwd != cwd {
                                            *last_git_info.lock().unwrap() = None;
                                        }
                                        cwd = next_cwd;
                                        *PROJECT.lock().unwrap() = Some(cwd.clone());
                                    }
                                    let next_title = if s.title.is_empty() { "LS Code".to_string() } else { format!("{} · LS Code", crate::tools::clip(&s.title, 60)) };
                                    if next_title != last_title {
                                        last_title = next_title.clone();
                                        let _ = page.0.send_event(Ui::Title(next_title));
                                    }
                                }
                                Event::Repeat(r) => {
                                    repeating = r.is_some();
                                }
                                _ => {}
                            }
                        }
                        // What "don't ask again" would cover for a command, in the terminal's words; null when nothing can be remembered for it.
                        for e in &batch {
                            if let Event::PermissionNeeded { id, detail, access: crate::tools::Access::Shell, .. } = e {
                                let key = detail.as_deref().map(crate::tools::command_of).and_then(agent::command_key);
                                page.send(json!({ "t": "scope", "id": id, "key": key }));
                            }
                        }
                        if !live.replaying {
                            if let Some(id) = &live.session {
                                background.observe(id, &foreground);
                            }
                            if let Some(cue) = cue {
                                page.notify(cue, &settings);
                            }
                        }
                        let list: Vec<_> = batch.iter().map(|event| desktop_event(event, live.collaboration, live.collaboration_rounds, live.collaboration_team)).collect();
                        page.send(json!({ "t": "events", "session": live.session, "list": list }));
                    }
                    _ = tick.tick() => {
                        if let Some(cue) = foreground.reminder(Instant::now()) {
                            page.notify(cue, &settings);
                        }
                    }
                    sessions = &mut check, if watching && !live.replaying && live.session.is_some() => {
                        if let Some(cue) = background.poll(live.session.as_deref(), &sessions) {
                            page.notify(cue, &settings);
                        }
                        watching = sessions.is_empty() || background.watch(live.session.as_deref(), &sessions);
                        check.set(notifications::check());
                    }
                    Some((seq, sessions, serialized)) = sessions_rx.recv() => {
                        if seq != sessions_seq {
                            continue;
                        }
                        watching |= background.watch(live.session.as_deref(), &sessions);
                        let mut prev = last_sessions.lock().unwrap();
                        if prev.as_deref() != Some(&serialized) {
                            *prev = Some(serialized.clone());
                            drop(prev);
                            page.send_json(serialized);
                        }
                    }
                    msg = from_page.recv() => {
                        let Some(msg) = msg else { return };
                        // Persists changed defaults off the bridge loop so settings toggles never stall UI events.
                        let persist_defaults = |settings: &Settings, seen: &mut Settings| {
                            let seen_snap = seen.clone();
                            let next_snap = settings.clone();
                            let page_c = page.clone();
                            *seen = settings.clone();
                            tokio::spawn(async move {
                                let res = tokio::task::spawn_blocking(move || Settings::remember_changes(&seen_snap, &next_snap)).await;
                                match res {
                                    Ok(Ok(held)) if !held.is_empty() => {
                                        let what = held.join(" and ");
                                        let mut c = what.chars();
                                        let what = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
                                        page_c.toast(format!("{what} is for this conversation only. New ones keep the safer setting."));
                                    }
                                    Ok(Ok(_)) => {}
                                    Ok(Err(e)) => page_c.toast(format!("The change is in force here, but could not be saved for new conversations: {e}")),
                                    Err(_) => {}
                                }
                            });
                        };
                        // A change of settings made here: into force in this session, and remembered for new ones.
                        let apply = |settings: &mut Settings, seen: &mut Settings, rev: &mut u64, live: &Live| {
                            persist_defaults(settings, seen);
                            *rev += 1;
                            live.handle.send(Command::Settings { rev: *rev, settings: Box::new(settings.session_part()) });
                        };
                        match msg["t"].as_str().unwrap_or("") {
                            "closing" => {
                                // A running task, repeat loop, timer or background job carries on in the background service; an idle session ends.
                                let ending = !busy && !timers && !jobs && !repeating;
                                live.handle.leave(ending);
                                if ending {
                                    crate::local::stop_managed_server();
                                }
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                return;
                            }
                            "cmd" => match serde_json::from_value::<Command>(msg["cmd"].clone()) {
                                // The page may give work, answer, inspect workspace state, and tidy the conversation.
                                Ok(Command::Collaborate(_) | Command::CollabControl { .. }) if !live.collaboration => {
                                    page.toast("Model collaboration needs the updated background service. Let active tasks finish and reopen LS Code Window.");
                                }
                                Ok(Command::Collaborate(team)) if team.needs_rounds_service() && !live.collaboration_rounds => {
                                    page.toast("Long-running collaboration needs the updated service. Let active tasks finish and reopen LS Code Window.");
                                }
                                Ok(c) if desktop_cmd_allowed(&c) => live.handle.send(c),
                                Ok(c @ (Command::Permission { id, .. } | Command::Answer { id, .. })) => {
                                    foreground.answered(id);
                                    live.handle.send(c);
                                }
                                _ => {}
                            },
                            "stop" => {
                                foreground.stop_reminders();
                                live.handle.cancel();
                            }
                            // The window says the page's process ended and it has started the page again.
                            // The fresh page announces itself next ("ready") and is told then.
                            "display_restarted" => restarted = Some(msg["code"].as_i64().unwrap_or(0)),
                            // Inspect exact tasks/sessions holding the background service.
                            "service_status" => {
                                let page_c = page.clone();
                                let cur_sess = live.session.clone();
                                let open_modal = msg["open_modal"].as_bool().unwrap_or(false);
                                tokio::spawn(async move {
                                    let status = crate::daemon::inspect().await;
                                    page_c.send(json!({
                                        "t": "service_status",
                                        "data": status,
                                        "current_session": cur_sess,
                                        "open_modal": open_modal,
                                    }));
                                });
                            }
                            // Stop or cancel a single blocking session or background task by ID.
                            "service_stop_blocker" => {
                                let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                let end = msg["end"].as_bool().unwrap_or(true);
                                let cur_sess = live.session.clone();
                                if !id.is_empty() && cur_sess.as_deref() == Some(id.as_str()) {
                                    live.handle.cancel();
                                    let page_c = page.clone();
                                    tokio::spawn(async move {
                                        tokio::time::sleep(Duration::from_millis(350)).await;
                                        let status = crate::daemon::inspect().await;
                                        page_c.send(json!({
                                            "t": "service_status",
                                            "data": status,
                                            "current_session": cur_sess,
                                        }));
                                        page_c.toast("Stopped the active task in this window.");
                                    });
                                } else if !id.is_empty() {
                                    let page_c = page.clone();
                                    tokio::spawn(async move {
                                        match crate::daemon::stop_session(&id, end).await {
                                            Ok(said) => page_c.toast(said),
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": format!("Could not stop {id}: {e}"), "ms": 6000, "bad": true })),
                                        }
                                        tokio::time::sleep(Duration::from_millis(250)).await;
                                        let status = crate::daemon::inspect().await;
                                        page_c.send(json!({
                                            "t": "service_status",
                                            "data": status,
                                            "current_session": cur_sess,
                                        }));
                                    });
                                }
                            }
                            // Check live for a newer published release + current install source + daemon status.
                            "check_update" => {
                                let page_c = page.clone();
                                let remote_latest = startup.remote.latest_version.clone();
                                let cur_sess = live.session.clone();
                                tokio::spawn(async move {
                                    let (latest, status) = tokio::join!(
                                        crate::update::check_latest_fresh(remote_latest.as_deref()),
                                        crate::daemon::inspect()
                                    );
                                    let source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
                                    page_c.send(json!({
                                        "t": "update_info",
                                        "latest_version": latest,
                                        "install_source": source,
                                        "checked": true,
                                    }));
                                    page_c.send(json!({
                                        "t": "service_status",
                                        "data": status,
                                        "current_session": cur_sess,
                                    }));
                                });
                            }
                            // Open Microsoft Store (for Store installs) or the release download page (for direct installs).
                            "open_update_url" => {
                                let preferred = msg["url"].as_str().map(str::to_string);
                                let page_c = page.clone();
                                let is_store = crate::store::packaged();
                                tokio::spawn(async move {
                                    match tokio::task::spawn_blocking(move || crate::update::open_update_page(preferred.as_deref())).await {
                                        Ok(Ok(url)) => {
                                            let note = if is_store {
                                                "Opened Microsoft Store for LS Code.".to_string()
                                            } else {
                                                format!("Opened {url}")
                                            };
                                            page_c.toast(note);
                                        }
                                        Ok(Err(e)) => page_c.send(json!({ "t": "toast", "text": format!("{e}"), "ms": 6000, "bad": true })),
                                        Err(_) => {}
                                    }
                                });
                            }
                            // Run LS Code's signed in-place update from the UI and automatically hand over the daemon when idle.
                            "install_update" => {
                                let page_c = page.clone();
                                let download_base = startup.remote.download_base.clone();
                                let force_switch = msg["force"].as_bool().unwrap_or(false);
                                let cur_sess = live.session.clone();
                                tokio::spawn(async move {
                                    if crate::store::packaged() {
                                        let _ = tokio::task::spawn_blocking(crate::store::open_store).await;
                                        page_c.send(json!({
                                            "t": "update_install_result",
                                            "ok": true,
                                            "status": "store",
                                            "message": crate::store::UPDATE_NOTE,
                                        }));
                                        return;
                                    }
                                    match crate::update::run(download_base.as_deref(), None).await {
                                        Ok(crate::update::Outcome::Current) => {
                                            let status = crate::daemon::inspect().await;
                                            let source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
                                            page_c.send(json!({
                                                "t": "update_install_result",
                                                "ok": true,
                                                "status": "current",
                                                "message": format!("You already have the newest LS Code ({VERSION})."),
                                                "service": status,
                                                "install_source": source,
                                                "current_session": cur_sess,
                                            }));
                                        }
                                        Ok(crate::update::Outcome::Updated { path }) => {
                                            let version = crate::update::version_label(&path).trim().to_string();
                                            let switched = match crate::daemon::restart(force_switch, Some(&path)).await {
                                                Ok(crate::daemon::RestartOutcome::Switched { .. } | crate::daemon::RestartOutcome::Started { .. }) => true,
                                                _ => false,
                                            };
                                            let status = crate::daemon::inspect().await;
                                            let source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
                                            let msg_text = if switched {
                                                format!("LS Code {version} is installed and the background service switched automatically. Reopen LS Code Window to use the updated interface.")
                                            } else if !status.blockers.is_empty() {
                                                format!("LS Code {version} is installed. {} active item(s) are holding the background service — stop them below or reopen LS Code when ready.", status.blockers.len())
                                            } else {
                                                format!("LS Code {version} is installed. Reopen LS Code Window to use it.")
                                            };
                                            page_c.send(json!({
                                                "t": "update_install_result",
                                                "ok": true,
                                                "status": "updated",
                                                "version": version,
                                                "switched": switched,
                                                "message": msg_text,
                                                "service": status,
                                                "install_source": source,
                                                "current_session": cur_sess,
                                            }));
                                        }
                                        Err(e) => {
                                            page_c.send(json!({
                                                "t": "update_install_result",
                                                "ok": false,
                                                "status": "error",
                                                "message": format!("{e}"),
                                                "releases_url": crate::update::RELEASES_URL,
                                            }));
                                        }
                                    }
                                });
                            }
                            // The user chose to restart a background service left from before an update.
                            // Everything in it stops cleanly; what is on screen is saved and opened again.
                            "service_restart" => {
                                let force = msg["force"].as_bool().unwrap_or(false);
                                if busy && !force {
                                    // Not now, then: it is offered again with the next conversation.
                                    told_old_service = false;
                                    page.toast("Stop the running task first, or click \"Stop all & switch now\".");
                                } else {
                                    if busy {
                                        live.handle.cancel();
                                    }
                                    resume_next = Some(saved.clone()).filter(|id| !id.is_empty() && crate::history::stamp(id).is_some());
                                    if crate::copy::replaced_by().is_some() {
                                        let exe = crate::update::exe_path();
                                        let _ = crate::daemon::restart(true, exe.as_deref()).await;
                                        page.send(json!({ "t": "toast", "ms": 7000, "text": "The background service switched to the updated copy. Reopen LS Code Window to use the updated interface." }));
                                        let status = crate::daemon::inspect().await;
                                        page.send(json!({ "t": "service_status", "data": status, "current_session": live.session }));
                                    } else {
                                        let _ = crate::daemon::stop_and_wait(Duration::from_secs(8)).await;
                                        told_old_service = false;
                                        page.send(json!({ "t": "toast", "ms": 6000, "text": format!("The background service was restarted and is now LS Code {VERSION}.") }));
                                        continue 'session;
                                    }
                                }
                            }
                            // The page was loaded afresh and has forgotten everything. A session in the background
                            // service is opened again, which replays it; one inside this window carries on unseen.
                            "ready" => match live.session.clone() {
                                Some(id) => {
                                    live.handle.leave(false);
                                    attach = Some(id);
                                    continue 'session;
                                }
                                None => {
                                    *last_sessions.lock().unwrap() = None;
                                    *last_crews.lock().unwrap() = None;
                                    let tp = team_payload(&startup);
                                    let boot_latest = crate::update::pick_latest(
                                        startup.remote.latest_version.as_deref(),
                                        crate::update::cached_latest_version().as_deref(),
                                    );
                                    let boot_source = serde_json::to_value(crate::update::install_source()).unwrap_or(Value::Null);
                                    page.send(json!({ "t": "boot", "ready": true, "signedIn": startup.signed_in, "version": VERSION, "email": startup.remote.account.email, "plan": startup.remote.account.plan.as_ref().map(|p| p.name.clone()).unwrap_or_default(), "team": tp["team"], "teams": tp["teams"], "can_create_team": tp["can_create_team"], "can_share_team_providers": tp["can_share_team_providers"], "teams_url": tp["teams_url"], "models": desktop_models(&startup.models), "settings": settings.session_part(), "cwd": cwd.display().to_string(), "proxy": crate::settings::proxy_address().is_some(), "replaying": false, "store": crate::store::packaged(), "latest_version": boot_latest, "install_source": boot_source }));
                                    if let Some(code) = restarted.take() {
                                        page.send(json!({ "t": "recovered", "code": code }));
                                    }
                                }
                            },
                            "defaults_save" => match settings.save_as_default() {
                                Ok(()) => {
                                    seen = settings.clone();
                                    page.toast(format!("New conversations will start with all of this one's settings.{}", if settings.permission_mode == PermissionMode::Full { " That includes full access: they will change files and run commands without asking." } else { "" }));
                                }
                                Err(e) => page.toast(format!("The settings could not be saved: {e}")),
                            },
                            "defaults_load" => {
                                let usual = Settings::for_new_session().session_part();
                                // How much may happen without asking, and whether secrets may be read, are only ever changed by hand.
                                let (mode, hidden) = (settings.permission_mode, settings.secrets_hidden);
                                settings.adopt_session(&usual);
                                (settings.permission_mode, settings.secrets_hidden) = (mode, hidden);
                                seen = settings.clone();
                                rev += 1;
                                live.handle.send(Command::Settings { rev, settings: Box::new(settings.session_part()) });
                                if let Some(m) = usual.model_main.clone().filter(|id| startup.models.iter().any(|x| x.id == *id)) {
                                    live.handle.send(Command::SetModel(m));
                                }
                                live.handle.send(Command::SetEffort(usual.effort.clone()));
                                live.handle.send(Command::SetBudget(usual.task_budget_usd));
                                page.toast("This conversation is back to the usual settings. The permission mode and the secret firewall were left as they are.");
                            }
                            "set" => {
                                let mut whole = serde_json::to_value(&settings).unwrap_or(Value::Null);
                                if let (Some(map), Some(patch)) = (whole.as_object_mut(), msg["patch"].as_object()) {
                                    for (k, v) in patch {
                                        if PAGE_SETTINGS.contains(&k.as_str()) {
                                            map.insert(k.clone(), v.clone());
                                        }
                                    }
                                }
                                if let Ok(next) = serde_json::from_value::<Settings>(whole) {
                                    let kept = (settings.proxy.clone(), settings.remote_enabled, settings.worker, settings.one_shot, settings.cli_run);
                                    let guarded = !settings.guard_off;
                                    settings = next.cleaned();
                                    (settings.proxy, settings.remote_enabled, settings.worker, settings.one_shot, settings.cli_run) = kept;
                                    apply(&mut settings, &mut seen, &mut rev, &live);
                                    if guarded && settings.guard_off {
                                        page.send(json!({ "t": "toast", "ms": 9000, "bad": true, "text": "The guard is off in this conversation: with full access, nothing is asked about any more, not even deleting outside the project or rewriting git history. New conversations start with it on." }));
                                    }
                                }
                            }
                            "model" => {
                                if let Some(id) = msg["id"].as_str().filter(|id| startup.models.iter().any(|m| m.id == *id)) {
                                    settings.model_main = Some(id.to_string());
                                    persist_defaults(&settings, &mut seen);
                                    live.handle.send(Command::SetModel(id.to_string()));
                                }
                            }
                            "effort" => {
                                settings.effort = msg["id"].as_str().map(str::to_string);
                                persist_defaults(&settings, &mut seen);
                                live.handle.send(Command::SetEffort(settings.effort.clone()));
                            }
                            "mode" => {
                                if let Ok(mode) = serde_json::from_value::<PermissionMode>(msg["mode"].clone()) {
                                    settings.permission_mode = mode;
                                    persist_defaults(&settings, &mut seen);
                                    live.handle.send(Command::SetMode(mode));
                                }
                            }
                            "budget" => {
                                settings.task_budget_usd = msg["usd"].as_f64().filter(|b| b.is_finite() && *b > 0.0);
                                persist_defaults(&settings, &mut seen);
                                live.handle.send(Command::SetBudget(settings.task_budget_usd));
                            }
                            "sessions" => {
                                let live_session = live.session.clone();
                                let cwd_s = cwd.display().to_string();
                                let tx = sessions_tx.clone();
                                sessions_seq += 1;
                                let my_seq = sessions_seq;
                                tokio::spawn(async move {
                                    let disk = tokio::task::spawn_blocking(|| {
                                        let list: Vec<Value> = crate::history::conversations().into_iter().take(160).map(|s| json!({ "id": s.id, "cwd": s.cwd, "title": s.title, "updated": s.updated, "tasks": s.tasks, "parent_session": s.parent_session, "pinned": s.pinned })).collect();
                                        let projects = Projects::load();
                                        (list, projects)
                                    });
                                    let (disk_res, daemon_list) = tokio::join!(disk, crate::daemon::list());
                                    let (list, projects) = disk_res.unwrap_or_else(|_| (Vec::new(), Projects::default()));
                                    let all_daemon = daemon_list.unwrap_or_default();
                                    // Sessions still at work in the background service, other than the one on screen.
                                    let running: Vec<Value> = all_daemon.iter().filter(|s| Some(&s.id) != live_session.as_ref() && (s.busy || s.waiting || s.repeating)).map(|s| json!({ "id": s.id, "saved": s.saved, "cwd": s.cwd, "title": s.title, "busy": s.busy || s.repeating, "waiting": s.waiting, "repeating": s.repeating })).collect();
                                    let serialized = json!({ "t": "sessions", "list": list, "running": running, "pinned": projects.pinned, "hidden": projects.hidden, "cwd": cwd_s }).to_string();
                                    let _ = tx.send((my_seq, all_daemon, serialized));
                                });
                            }
                            "attach" => {
                                if let Some(id) = msg["id"].as_str() {
                                    // What is on screen carries on in the background if it is busy or repeating, and ends if it is idle.
                                    live.handle.leave(!busy && !timers && !jobs && !repeating);
                                    attach = Some(id.to_string());
                                    continue 'session;
                                }
                            }
                            "resume" => {
                                if let Some(id) = msg["id"].as_str().filter(|id| !id.is_empty()) {
                                    // The conversation asked for may be at work in the background right now. Then
                                    // it is that session which is opened, not a second copy of it beside it.
                                    let at_work = crate::daemon::list().await.unwrap_or_default().into_iter().find(|s| s.saved == id && Some(&s.id) != live.session.as_ref());
                                    if let Some(running) = at_work {
                                        live.handle.leave(!busy && !timers && !jobs && !repeating);
                                        attach = Some(running.id);
                                        continue 'session;
                                    }
                                    if busy || timers || jobs || repeating {
                                        // What is at work carries on in the background; the other conversation opens beside it.
                                        live.handle.leave(false);
                                        let id_owned = id.to_string();
                                        if let Ok(Some(folder)) = tokio::task::spawn_blocking(move || crate::history::info(&id_owned).map(|s| PathBuf::from(s.cwd)).filter(|p| p.is_dir())).await {
                                            cwd = folder;
                                        }
                                        settings = Settings::for_new_session();
                                        resume_next = Some(id.to_string());
                                        continue 'session;
                                    }
                                    live.handle.send(Command::Resume(id.to_string()));
                                }
                            }
                            // A new conversation in a project folder: the one given, or one chosen now.
                            "reference_folder" => {
                                let project=cwd.clone();
                                let page=page.clone();
                                tokio::task::spawn_blocking(move || {
                                    let Some(dir)=rfd::FileDialog::new().set_title("Attach a read-only reference for this project").set_directory(&project).pick_folder() else {return;};
                                    let alias:String=dir.file_name().unwrap_or_default().to_string_lossy().chars().map(|c|if c.is_ascii_alphanumeric(){c}else{'-'}).take(40).collect();
                                    match crate::pilots::reference(&project,Some(alias.clone()),Some(dir),false) {
                                        Ok(())=>page.toast(format!("Attached {alias} as a read-only reference. Detach with lscode reference --remove {alias}.")),
                                        Err(e)=>page.toast(e.to_string()),
                                    }
                                });
                            }
                            "new_in" | "folder" => {
                                match msg["cwd"].as_str() {
                                    Some(given) => {
                                        let dir = PathBuf::from(given);
                                        if dir.is_dir() {
                                            let (from_s, to_s) = (cwd.display().to_string(), dir.display().to_string());
                                            let _ = tokio::task::spawn_blocking(move || Projects::switch(&from_s, &to_s)).await;
                                            live.handle.leave(!busy && !timers && !jobs && !repeating);
                                            cwd = dir;
                                            settings = Settings::for_new_session();
                                            continue 'session;
                                        } else {
                                            page.toast(format!("{} is not there any more.", dir.display()));
                                        }
                                    }
                                    None => {
                                        // Run the native folder picker off the bridge loop so streaming stays live while choosing.
                                        let start = cwd.clone();
                                        let tx = folder_tx.clone();
                                        tokio::spawn(async move {
                                            if let Ok(Some(dir)) = tokio::task::spawn_blocking(move || rfd::FileDialog::new().set_title("Choose a project folder").set_directory(start).pick_folder()).await {
                                                let _ = tx.send(dir);
                                            }
                                        });
                                    }
                                }
                            }
                            "hide_project" => {
                                if let Some(folder) = msg["cwd"].as_str() {
                                    let f = folder.to_string();
                                    *last_sessions.lock().unwrap() = None;
                                    tokio::task::spawn_blocking(move || Projects::hide(&f));
                                }
                            }
                            "pin_session" => {
                                if let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty()) {
                                    let pinned = msg["pinned"].as_bool().unwrap_or(true);
                                    let id_owned = id.to_string();
                                    let page_c = page.clone();
                                    let cache = last_sessions.clone();
                                    tokio::spawn(async move {
                                        let id_task = id_owned.clone();
                                        match tokio::task::spawn_blocking(move || crate::history::set_pinned(&id_task, pinned)).await.unwrap_or_else(|e| Err(e.to_string())) {
                                            Ok(now_pinned) => {
                                                *cache.lock().unwrap() = None;
                                                page_c.send(json!({ "t": "session_pinned", "id": id_owned, "pinned": now_pinned }));
                                            }
                                            Err(e) => page_c.toast(e),
                                        }
                                    });
                                }
                            }
                            "delete_session" => {
                                if let Some(id) = msg["id"].as_str() {
                                    let id_owned = id.to_string();
                                    let page_c = page.clone();
                                    let cache = last_sessions.clone();
                                    tokio::spawn(async move {
                                        let at_work = crate::daemon::list().await.unwrap_or_default().into_iter().any(|s| s.id == id_owned || s.saved == id_owned);
                                        if at_work {
                                            page_c.toast("That conversation is open or at work. Stop it first.");
                                        } else {
                                            match tokio::task::spawn_blocking(move || crate::history::delete(&id_owned)).await.unwrap_or_else(|e| Err(e.to_string())) {
                                                Ok(true) => {
                                                    *cache.lock().unwrap() = None;
                                                    page_c.toast("The conversation is deleted.");
                                                }
                                                Ok(false) => {}
                                                Err(e) => page_c.toast(e),
                                            }
                                        }
                                    });
                                }
                            }
                            "mcp" => {
                                let list: Vec<Value> = crate::mcp::McpConfig::load().servers.iter().map(|(name, s)| json!({ "name": name, "target": s.url.clone().or_else(|| s.command.clone()).unwrap_or_default(), "off": settings.mcp_is_off(name, s.disabled) })).collect();
                                page.send(json!({ "t": "mcp", "list": list }));
                            }
                            "mcp_set" => {
                                if let (Some(name), Some(off)) = (msg["name"].as_str(), msg["off"].as_bool()) {
                                    match crate::mcp::set_default(name, off) {
                                        Ok(()) => {
                                            settings.set_mcp(name, off);
                                            apply(&mut settings, &mut seen, &mut rev, &live);
                                        }
                                        Err(e) => page.toast(e.to_string()),
                                    }
                                }
                            }
                            "sound" => {
                                if let Some(c) = Cue::ALL.into_iter().find(|c| Some(c.name()) == msg["cue"].as_str()) {
                                    crate::sound::play(c);
                                }
                            }
                            "voice_start" => {
                                let vcfg = crate::voice::VoiceConfig::load();
                                let reason = msg["reason"].as_str().unwrap_or("button");
                                crate::voice::wake::record_trigger(if reason == "settings" {
                                    "Settings button"
                                } else {
                                    "Voice button"
                                });
                                wake_ctrl.set_paused(true);
                                voice_call_active = true;
                                if vcfg.overlay_enabled {
                                    page.voice_show();
                                }
                                page.voice_msg(json!({
                                    "t": "voice_start",
                                    "reason": reason,
                                    "voice": msg["voice"].as_str().unwrap_or(&vcfg.voice_name),
                                    "model": msg["model"].as_str().unwrap_or(&vcfg.model),
                                    "show_captions": vcfg.show_captions,
                                    "prompt": msg["prompt"].as_str(),
                                }));
                                page.send(json!({ "t": "voice_state", "active": true }));
                            }
                            "voice_stop" => {
                                voice_call_active = false;
                                page.voice_msg(json!({ "t": "voice_stop" }));
                                page.voice_hide();
                                page.send(json!({ "t": "voice_state", "active": false }));
                            }
                            "voice_overlay_closed" => {
                                voice_call_active = false;
                                wake_ctrl.set_paused(false);
                            }
                            "voice_demo" => {
                                let vcfg = crate::voice::VoiceConfig::load();
                                crate::voice::wake::record_trigger("Preview 3D Robot");
                                page.voice_show();
                                page.voice_msg(json!({
                                    "t": "voice_demo",
                                    "voice": msg["voice"].as_str().unwrap_or(&vcfg.voice_name),
                                    "state": msg["state"].as_str().unwrap_or("speaking"),
                                    "show_captions": vcfg.show_captions,
                                    "caption": msg["caption"].as_str(),
                                    "tool": msg["tool"].as_str(),
                                }));
                            }
                            "voice_reset_pos" => {
                                page.voice_reset_pos();
                                page.toast("3D robot position reset to top-center.");
                            }
                            "voice_set" => {
                                if let Some(patch) = msg.get("patch") {
                                    match crate::voice::VoiceConfig::apply_patch(patch) {
                                        Ok(updated) => {
                                            page.voice_set_captions(updated.show_captions);
                                            page.voice_msg(json!({
                                                "t": "voice_config",
                                                "show_captions": updated.show_captions,
                                                "voice": updated.voice_name,
                                                "model": updated.model,
                                            }));
                                            let want_wake = updated.enabled && updated.wake_word_enabled;
                                            wake_ctrl.configure(
                                                want_wake,
                                                &updated.wake_phrase,
                                                updated.wake_sensitivity,
                                                wake_tx.clone(),
                                            );
                                            hotkey_ctrl.configure(updated.enabled, &updated.hotkey, wake_tx.clone());
                                            if !updated.enabled || !updated.overlay_enabled {
                                                if voice_call_active {
                                                    voice_call_active = false;
                                                    page.voice_msg(json!({ "t": "voice_stop" }));
                                                    page.send(json!({ "t": "voice_state", "active": false }));
                                                }
                                                page.voice_hide();
                                            }
                                            let page_c = page.clone();
                                            tokio::spawn(async move {
                                                let payload = crate::voice::ui_status_payload().await;
                                                page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                                if want_wake {
                                                    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
                                                    let payload2 = crate::voice::ui_status_payload().await;
                                                    page_c.send(json!({ "t": "data", "what": "voice", "data": payload2 }));
                                                }
                                            });
                                        }
                                        Err(e) => page.toast(e),
                                    }
                                }
                            }
                            "voice_save_key" => {
                                if let Some(k) = msg["key"].as_str() {
                                    match crate::voice::save_gemini_key(k) {
                                        Ok(()) => {
                                            page.toast(format!("Gemini Voice API key saved securely in {}.", keyring_label()));
                                            let page_c = page.clone();
                                            tokio::spawn(async move {
                                                let payload = crate::voice::ui_status_payload().await;
                                                page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                            });
                                        }
                                        Err(e) => page.toast(e),
                                    }
                                }
                            }
                            "voice_delete_key" => {
                                let _ = crate::voice::delete_gemini_key();
                                page.toast("Removed personal Gemini Voice API key.");
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let payload = crate::voice::ui_status_payload().await;
                                    page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                });
                            }
                            "voice_test" => {
                                let key = msg["key"].as_str().map(str::to_string);
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    match crate::voice::test_voice_connection(key.as_deref()).await {
                                        Ok(res) => page_c.send(json!({
                                            "t": "voice_test_result",
                                            "ok": res["ok"].as_bool().unwrap_or(true),
                                            "message": res["message"].as_str().unwrap_or("Connected!"),
                                        })),
                                        Err(e) => page_c.send(json!({
                                            "t": "voice_test_result",
                                            "ok": false,
                                            "message": e,
                                        })),
                                    }
                                });
                            }
                            "voice_preview_tts" => {
                                let voice_name = msg["voice"].as_str().unwrap_or("Aoede").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let opt = crate::voice::resolve_voice(&voice_name);
                                    let sample = format!("Assalam o alaikum! Hi, I'm {}, your LS Code voice assistant. Ready whenever you call.", opt.name);
                                    match crate::voice::tts::synthesize_speech(&sample, Some(opt.id), false).await {
                                        Ok(audio) => {
                                            use base64::Engine as _;
                                            let b64 = base64::engine::general_purpose::STANDARD.encode(&audio.bytes);
                                            page_c.send(json!({
                                                "t": "voice_preview_audio",
                                                "ok": true,
                                                "voice": opt.id,
                                                "mime_type": audio.mime_type,
                                                "audio_base64": b64,
                                            }));
                                        }
                                        Err(e) => page_c.send(json!({
                                            "t": "voice_preview_audio",
                                            "ok": false,
                                            "voice": opt.id,
                                            "error": e,
                                        })),
                                    }
                                });
                            }
                            "switch_page" => {
                                let help = crate::browser::Browser::help_with_switch_page();
                                page.send(json!({ "t": "toast", "ms": 9000, "text": if help.copied { format!("The address is copied{}. In Chrome, click the address bar, press Ctrl+V, then Enter. (Chrome does not let another program open this page for you.)", if help.started { ", and Chrome is starting" } else { "" }) } else { format!("In Chrome, type {} into the address bar.", crate::browser::SWITCH_PAGE) } }));
                            }
                            "open" => {
                                // Links in the conversation open in the user's browser or default OS app, never in this window.
                                if let Some(url) = msg["url"].as_str() {
                                    if url.starts_with("https://") || url.starts_with("http://") {
                                        let _ = open::that(url);
                                    } else if url.to_ascii_lowercase().starts_with("file://") {
                                        let cwd_c = cwd.clone();
                                        let raw = url.to_string();
                                        let page_c = page.clone();
                                        tokio::spawn(async move {
                                            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || local_media::open_local_file(&cwd_c, &raw)).await {
                                                page_c.send(json!({ "t": "toast", "text": e, "ms": 6000, "bad": true }));
                                            }
                                        });
                                    }
                                }
                            }
                            "stat_files" => {
                                let cwd_c = cwd.clone();
                                let seq = msg["seq"].as_u64().unwrap_or(0);
                                let paths: Vec<String> = msg["paths"]
                                    .as_array()
                                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                                    .unwrap_or_default();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(data) = tokio::task::spawn_blocking(move || local_media::stat_files(&cwd_c, &paths)).await {
                                        page_c.send(json!({ "t": "file_stats", "seq": seq, "items": data["items"] }));
                                    }
                                });
                            }
                            "local_file_preview" => {
                                let cwd_c = cwd.clone();
                                let seq = msg["seq"].as_u64().unwrap_or(0);
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(data) = tokio::task::spawn_blocking(move || local_media::preview_text_file(&cwd_c, &path)).await {
                                        page_c.send(json!({ "t": "local_file_preview", "seq": seq, "data": data }));
                                    }
                                });
                            }
                            "open_file" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(Err(e)) = tokio::task::spawn_blocking(move || local_media::open_local_file(&cwd_c, &path)).await {
                                        page_c.send(json!({ "t": "toast", "text": e, "ms": 6000, "bad": true }));
                                    }
                                });
                            }
                            "reveal_file" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(res) = tokio::task::spawn_blocking(move || local_media::reveal_local_file(&cwd_c, &path)).await {
                                        match res {
                                            Ok(m) if m.contains("moved or removed") => page_c.send(json!({ "t": "toast", "text": m, "ms": 5000 })),
                                            Ok(_) => {}
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 6000, "bad": true })),
                                        }
                                    }
                                });
                            }
                            "git_info" => {
                                let cwd_c = cwd.clone();
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                let seq_slot = git_seq.clone();
                                let my_seq = seq_slot.fetch_add(1, Ordering::Relaxed) + 1;
                                tokio::spawn(async move {
                                    if let Ok(data) = tokio::task::spawn_blocking(move || workspace::git_info(&cwd_c)).await {
                                        if seq_slot.load(Ordering::Relaxed) != my_seq {
                                            return;
                                        }
                                        let serialized = json!({ "t": "git_info", "data": data }).to_string();
                                        let mut prev = cache.lock().unwrap();
                                        if prev.as_deref() == Some(serialized.as_str()) {
                                            return;
                                        }
                                        *prev = Some(serialized.clone());
                                        drop(prev);
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "git_diff" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().map(str::to_string);
                                let scope = msg["scope"].as_str().map(str::to_string);
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(data) = tokio::task::spawn_blocking(move || workspace::git_diff(&cwd_c, path.as_deref(), scope.as_deref())).await {
                                        page_c.send(json!({ "t": "git_diff", "data": data }));
                                    }
                                });
                            }
                            "git_stage" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().map(str::to_string);
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let out = workspace::git_stage(&cwd_c, path.as_deref());
                                        let info = workspace::git_info(&cwd_c);
                                        (out, info)
                                    })
                                    .await;
                                    if let Ok((out, info)) = res {
                                        match out {
                                            Ok(m) => page_c.send(json!({ "t": "toast", "text": m, "ms": 3500 })),
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                        }
                                        let serialized = json!({ "t": "git_info", "data": info }).to_string();
                                        *cache.lock().unwrap() = Some(serialized.clone());
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "git_unstage" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().map(str::to_string);
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let out = workspace::git_unstage(&cwd_c, path.as_deref());
                                        let info = workspace::git_info(&cwd_c);
                                        (out, info)
                                    })
                                    .await;
                                    if let Ok((out, info)) = res {
                                        match out {
                                            Ok(m) => page_c.send(json!({ "t": "toast", "text": m, "ms": 3500 })),
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                        }
                                        let serialized = json!({ "t": "git_info", "data": info }).to_string();
                                        *cache.lock().unwrap() = Some(serialized.clone());
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "git_discard_untracked" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let out = workspace::git_discard_untracked(&cwd_c, &path);
                                        let info = workspace::git_info(&cwd_c);
                                        (out, info)
                                    })
                                    .await;
                                    if let Ok((out, info)) = res {
                                        match out {
                                            Ok(m) => page_c.send(json!({ "t": "toast", "text": m, "ms": 4500 })),
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                        }
                                        let serialized = json!({ "t": "git_info", "data": info }).to_string();
                                        *cache.lock().unwrap() = Some(serialized.clone());
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "git_commit" => {
                                let cwd_c = cwd.clone();
                                let message = msg["message"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let out = workspace::git_commit(&cwd_c, &message);
                                        let info = workspace::git_info(&cwd_c);
                                        (out, info)
                                    })
                                    .await;
                                    if let Ok((out, info)) = res {
                                        match out {
                                            Ok(m) => {
                                                page_c.send(json!({ "t": "git_committed", "summary": m }));
                                                page_c.send(json!({ "t": "toast", "text": m, "ms": 5000 }));
                                            }
                                            Err(e) => {
                                                page_c.send(json!({ "t": "git_committed", "error": e }));
                                                page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true }));
                                            }
                                        }
                                        let serialized = json!({ "t": "git_info", "data": info }).to_string();
                                        *cache.lock().unwrap() = Some(serialized.clone());
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "git_revert" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                let cache = last_git_info.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let out = workspace::git_revert_file(&cwd_c, &path);
                                        let info = workspace::git_info(&cwd_c);
                                        (out, info)
                                    })
                                    .await;
                                    if let Ok((out, info)) = res {
                                        match out {
                                            Ok(m) => page_c.send(json!({ "t": "toast", "text": m, "ms": 5000 })),
                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                        }
                                        let serialized = json!({ "t": "git_info", "data": info }).to_string();
                                        *cache.lock().unwrap() = Some(serialized.clone());
                                        page_c.send_json(serialized);
                                    }
                                });
                            }
                            "files_search" => {
                                let cwd_c = cwd.clone();
                                let q = msg["q"].as_str().unwrap_or("").to_string();
                                let seq = msg["seq"].as_u64().unwrap_or(0);
                                let limit = msg["limit"].as_u64().unwrap_or(20) as usize;
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(data) = tokio::task::spawn_blocking(move || workspace::files_search(&cwd_c, &q, limit)).await {
                                        page_c.send(json!({ "t": "files_search", "seq": seq, "data": data }));
                                    }
                                });
                            }
                            "file_read" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let line = msg["line"].as_u64();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(mut data) = tokio::task::spawn_blocking(move || workspace::file_read_at(&cwd_c, &path, line.map(|l| l as usize))).await {
                                        if let Some(l) = line {
                                            data["line"] = json!(l);
                                        }
                                        page_c.send(json!({ "t": "file_read", "data": data }));
                                    }
                                });
                            }
                            "open_path" => {
                                let cwd_c = cwd.clone();
                                let path = msg["path"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    if let Ok(Err(e)) = tokio::task::spawn_blocking(move || workspace::open_in_os(&cwd_c, &path)).await {
                                        page_c.send(json!({ "t": "toast", "text": e, "ms": 6000, "bad": true }));
                                    }
                                });
                            }
                            "search_sessions" => {
                                let q = msg["q"].as_str().unwrap_or("").to_string();
                                let seq = msg["seq"].as_u64().unwrap_or(0);
                                let page_c = page.clone();
                                let cancel_slot = search_sessions_seq.clone();
                                let my_seq = cancel_slot.fetch_add(1, Ordering::Relaxed) + 1;
                                tokio::spawn(async move {
                                    let cancel_bg = cancel_slot.clone();
                                    if let Ok(data) = tokio::task::spawn_blocking(move || workspace::search_sessions_cancellable(&q, 30, Some((&cancel_bg, my_seq)))).await {
                                        if cancel_slot.load(Ordering::Relaxed) == my_seq && !data["cancelled"].as_bool().unwrap_or(false) {
                                            page_c.send(json!({ "t": "search_sessions", "seq": seq, "data": data }));
                                        }
                                    }
                                });
                            }
                            "search_bm25" => {
                                let q = msg["q"].as_str().unwrap_or("").to_string();
                                let seq = msg["seq"].as_u64().unwrap_or(0);
                                let project_only = msg["project_only"].as_bool().unwrap_or(false);
                                let days = msg["days"].as_u64().filter(|&d| d > 0);
                                let role = msg["role"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                let file = msg["file"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                let cwd_filter = project_only.then_some(cwd.clone());
                                let page_c = page.clone();
                                let cancel_slot = search_bm25_seq.clone();
                                let my_seq = cancel_slot.fetch_add(1, Ordering::Relaxed) + 1;
                                tokio::spawn(async move {
                                    let cancel_bg = cancel_slot.clone();
                                    let hits = tokio::task::spawn_blocking(move || {
                                        if cancel_bg.load(Ordering::Relaxed) != my_seq {
                                            return Vec::new();
                                        }
                                        let mut parsed = crate::history::parse_session_query(&q, cwd_filter.as_deref(), 20, days);
                                        if parsed.role_filter.is_none() { parsed.role_filter = role; }
                                        if parsed.file_filter.is_none() { parsed.file_filter = file; }
                                        crate::history::search_sessions_advanced(&crate::history::sessions_dir(), &parsed)
                                    })
                                    .await
                                    .unwrap_or_default();
                                    if cancel_slot.load(Ordering::Relaxed) == my_seq {
                                        page_c.send(json!({ "t": "search_bm25", "seq": seq, "hits": hits }));
                                    }
                                });
                            }
                            "session_excerpt" => {
                                let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                let around = msg["q"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let id_c = id.clone();
                                    let res = tokio::task::spawn_blocking(move || crate::history::read_session_excerpt_around(&id_c, around.as_deref(), 6_000))
                                        .await
                                        .unwrap_or_else(|e| Err(format!("Could not read session: {e}")));
                                    match res {
                                        Ok(text) => page_c.send(json!({ "t": "session_excerpt", "id": id, "ok": true, "text": text })),
                                        Err(err) => page_c.send(json!({ "t": "session_excerpt", "id": id, "ok": false, "error": err })),
                                    }
                                });
                            }
                            "lsp_snapshot" => {
                                let query = msg["q"].as_str().unwrap_or("").to_string();
                                let cwd_c = cwd.clone();
                                let page_c = page.clone();
                                let cancel_slot = lsp_snapshot_seq.clone();
                                let my_seq = cancel_slot.fetch_add(1, Ordering::Relaxed) + 1;
                                tokio::spawn(async move {
                                    let cancel_bg = cancel_slot.clone();
                                    let data = tokio::task::spawn_blocking(move || {
                                        if cancel_bg.load(Ordering::Relaxed) != my_seq {
                                            return None;
                                        }
                                        let servers = crate::lsp::LspManager::detected_servers_json();
                                        if cancel_bg.load(Ordering::Relaxed) != my_seq {
                                            return None;
                                        }
                                        let symbols = crate::lsp::search_workspace_symbols_structured(&cwd_c, &query, 60);
                                        Some(json!({ "servers": servers, "symbols": symbols, "query": query }))
                                    })
                                    .await
                                    .ok()
                                    .flatten();
                                    if let Some(data) = data {
                                        if cancel_slot.load(Ordering::Relaxed) == my_seq {
                                            page_c.send(json!({ "t": "lsp_snapshot", "data": data }));
                                        }
                                    }
                                });
                            }
                            "file_outline" => {
                                let rel = msg["path"].as_str().unwrap_or("").trim().to_string();
                                let cwd_c = cwd.clone();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let rel_c = rel.clone();
                                    let syms = tokio::task::spawn_blocking(move || {
                                        let full = crate::tools::resolve(&cwd_c, &rel_c);
                                        if !crate::tools::inside(&cwd_c, &full) {
                                            return Vec::new();
                                        }
                                        crate::lsp::extract_structural_symbols(&full).unwrap_or_default()
                                    })
                                    .await
                                    .unwrap_or_default();
                                    page_c.send(json!({ "t": "file_outline", "path": rel, "symbols": syms }));
                                });
                            }
                            "image" => {
                                let raw = msg["data"].as_str().unwrap_or("").to_string();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    match tokio::task::spawn_blocking(move || save_picture(&raw)).await.unwrap_or_else(|e| Err(format!("The picture could not be saved: {e}"))) {
                                        Ok(path) => page_c.send(json!({ "t": "image", "path": path.display().to_string(), "name": path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() })),
                                        Err(e) => page_c.toast(e),
                                    }
                                });
                            }
                            "pick_files" => {
                                let start = cwd.clone();
                                let cwd_c = cwd.clone();
                                let page_c = page.clone();
                                tokio::spawn(async move {
                                    let picked = tokio::task::spawn_blocking(move || rfd::FileDialog::new().set_title("Attach files").set_directory(start).pick_files()).await.ok().flatten().unwrap_or_default();
                                    if !picked.is_empty() {
                                        page_c.send(files_for_page(picked, &cwd_c));
                                    }
                                });
                            }
                            "dropped" => {
                                let paths: Vec<PathBuf> = msg["paths"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).collect()).unwrap_or_default();
                                page.send(files_for_page(paths, &cwd));
                            }
                            "q" => {
                                let what = msg["what"].as_str().unwrap_or("").to_string();
                                let msg_c = msg.clone();
                                let cwd_c = cwd.clone();
                                let settings_c = settings.clone();
                                let can_remote = startup.remote.features.remote;
                                let own_models = startup.remote.features.own_models;
                                let local_ok = startup.remote.local_models_allowed();
                                let local_reason = startup.remote.local_models_reason().to_string();
                                let is_remote = live.handle.is_remote();
                                let usual = if what == "crews" { Some(usual_model(&startup)) } else { None };
                                let page_c = page.clone();
                                let handle_c = live.handle.clone();
                                let crews_cache = (what == "crews").then(|| last_crews.clone());
                                if what == "voice" {
                                    tokio::spawn(async move {
                                        let payload = crate::voice::ui_status_payload().await;
                                        page_c.send(json!({ "t": "data", "what": "voice", "data": payload }));
                                    });
                                    continue;
                                }
                                if what == "mkt_search" {
                                    let tab = msg_c["tab"].as_str().unwrap_or("mcp").to_string();
                                    let query = msg_c["query"].as_str().unwrap_or("").to_string();
                                    let cursor = msg_c["cursor"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                                    let filter = msg_c["filter"].as_str().unwrap_or("all").to_string();
                                    let category = msg_c["category"].as_str().unwrap_or("all").to_string();
                                    let source = msg_c["source"].as_str().unwrap_or("all").to_string();
                                    let req_id = msg_c["req_id"].as_u64().unwrap_or(0);
                                    tokio::spawn(async move {
                                        match tab.as_str() {
                                            "mcp" => {
                                                let page = crate::marketplace::search_mcp(&query, cursor.as_deref(), &filter, 30).await;
                                                page_c.send(json!({
                                                    "t": "mkt_search_result",
                                                    "tab": "mcp",
                                                    "req_id": req_id,
                                                    "query": query,
                                                    "append": cursor.is_some(),
                                                    "items": page.items,
                                                    "next_cursor": page.next_cursor,
                                                    "error": page.source_error,
                                                }));
                                            }
                                            "skills" => {
                                                let (items, err) = crate::marketplace::search_skills(&query, &cwd_c, 36).await;
                                                page_c.send(json!({
                                                    "t": "mkt_search_result",
                                                    "tab": "skills",
                                                    "req_id": req_id,
                                                    "query": query,
                                                    "items": items,
                                                    "error": err,
                                                }));
                                            }
                                            "plugins" => {
                                                let (items, categories, err) = crate::marketplace::search_plugins(&query, &category, &source).await;
                                                page_c.send(json!({
                                                    "t": "mkt_search_result",
                                                    "tab": "plugins",
                                                    "req_id": req_id,
                                                    "query": query,
                                                    "items": items,
                                                    "categories": categories,
                                                    "error": err,
                                                }));
                                            }
                                            _ => {}
                                        }
                                    });
                                    continue;
                                }
                                if what == "mkt_inspect" {
                                    let kind = msg_c["kind"].as_str().unwrap_or("").to_string();
                                    let req_id = msg_c["req_id"].as_u64().unwrap_or(0);
                                    tokio::spawn(async move {
                                        match kind.as_str() {
                                            "mcp" => {
                                                match serde_json::from_value::<crate::marketplace::McpRegistryItem>(msg_c["item"].clone()) {
                                                    Ok(item) => {
                                                        let res = tokio::task::spawn_blocking(move || crate::marketplace::inspect_mcp_item(item)).await;
                                                        match res {
                                                            Ok(ins) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "mcp", "req_id": req_id, "ok": true, "preview": ins })),
                                                            Err(e) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "mcp", "req_id": req_id, "ok": false, "error": format!("Inspection failed: {e}") })),
                                                        }
                                                    }
                                                    Err(e) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "mcp", "req_id": req_id, "ok": false, "error": format!("Invalid MCP item: {e}") })),
                                                }
                                            }
                                            "skill" => {
                                                let source = msg_c["source"].as_str().unwrap_or("").to_string();
                                                let skill_id = msg_c["skill_id"].as_str().unwrap_or("").to_string();
                                                match crate::marketplace::inspect_skill(&source, &skill_id).await {
                                                    Ok(prev) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "skill", "req_id": req_id, "ok": true, "preview": prev })),
                                                    Err(e) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "skill", "req_id": req_id, "ok": false, "error": e })),
                                                }
                                            }
                                            "plugin" => {
                                                match serde_json::from_value::<crate::marketplace::PluginItem>(msg_c["item"].clone()) {
                                                    Ok(item) => match crate::marketplace::inspect_plugin(item).await {
                                                        Ok(prev) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "plugin", "req_id": req_id, "ok": true, "preview": prev })),
                                                        Err(e) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "plugin", "req_id": req_id, "ok": false, "error": e })),
                                                    },
                                                    Err(e) => page_c.send(json!({ "t": "mkt_inspect_result", "kind": "plugin", "req_id": req_id, "ok": false, "error": format!("Invalid plugin item: {e}") })),
                                                }
                                            }
                                            _ => {}
                                        }
                                    });
                                    continue;
                                }
                                if what == "local_search" {
                                    let query = msg_c["query"].as_str().unwrap_or("").trim().to_string();
                                    tokio::spawn(async move {
                                        if !local_ok {
                                            page_c.send(json!({ "t": "local_search_result", "query": query, "ok": false, "error": local_reason, "results": [] }));
                                            return;
                                        }
                                        let hw = crate::local::detect_hardware();
                                        match crate::local::search_huggingface(&query, &hw).await {
                                            Ok(results) => page_c.send(json!({ "t": "local_search_result", "query": query, "ok": true, "results": results })),
                                            Err(e) => page_c.send(json!({ "t": "local_search_result", "query": query, "ok": false, "error": e, "results": [] })),
                                        }
                                    });
                                    continue;
                                }
                                if what == "team" {
                                    let cached = team_payload(&startup);
                                    page.send(json!({ "t": "data", "what": "team", "data": cached }));
                                    if startup.signed_in {
                                        let api_c = startup.api.for_proxy(settings.proxy_mode);
                                        let team_tx_c = team_tx.clone();
                                        tokio::spawn(async move {
                                            if let Ok(cfg) = api_c.config().await {
                                                let _ = team_tx_c.send((cfg, false));
                                            }
                                        });
                                    }
                                    continue;
                                }
                                tokio::spawn(async move {
                                    let is_local = what == "local";
                                    let is_subs = what == "subscriptions";
                                    let res = tokio::task::spawn_blocking({
                                        let what = what.clone();
                                        let local_reason = local_reason.clone();
                                        move || {
                                            let payload = if what == "providers" {
                                                manage::providers(own_models)
                                            } else if what == "local" {
                                                manage::local(local_ok, &local_reason)
                                            } else if what == "subscriptions" {
                                                manage::subscriptions()
                                            } else if what == "usage_stats" {
                                                let days = msg_c["days"].as_u64().filter(|&d| d > 0);
                                                let st = crate::history::compute_stats(days);
                                                json!({ "days": days, "stats": st })
                                            } else if what == "skill_detail" {
                                                let sname = msg_c["name"].as_str().unwrap_or("");
                                                let part = msg_c["part"].as_str().filter(|p| !p.trim().is_empty());
                                                match crate::skills::read_detail(&cwd_c, sname, part) {
                                                    Ok(d) => json!({ "ok": true, "detail": d }),
                                                    Err(e) => json!({ "ok": false, "error": e }),
                                                }
                                            } else {
                                                manage::data(&what, &cwd_c, &settings_c, can_remote, is_remote)
                                            };
                                            let mut data = json!({ "t": "data", "what": what, "data": payload });
                                            if let Some(u) = usual {
                                                data["usual_model"] = json!(u);
                                                data["usual_rules"] = json!(crate::crew::USUAL_RULES);
                                            }
                                            data.to_string()
                                        }
                                    })
                                    .await;
                                    if let Ok(serialized) = res {
                                        if let Some(cache) = crews_cache {
                                            let mut prev = cache.lock().unwrap();
                                            if prev.as_deref() == Some(serialized.as_str()) {
                                                return;
                                            }
                                            *prev = Some(serialized.clone());
                                        }
                                        page_c.send_json(serialized);
                                    }
                                    // Follow up immediately with a fresh async scan (LM Studio / Ollama / GGUFs) for signed-in users.
                                    if is_local && local_ok {
                                        let scan = crate::local::scan_device().await;
                                        let fresh = crate::local::view_with_scan(true, "", scan);
                                        page_c.send(json!({ "t": "data", "what": "local", "data": fresh }));
                                    }
                                    // Follow up immediately with a fresh CLI probe so newly installed or signed-in CLIs auto-connect live.
                                    if is_subs {
                                        let before: Vec<(String, bool, usize)> = crate::subscriptions::cached()
                                            .into_iter()
                                            .map(|s| (s.id, s.enabled, s.models.len()))
                                            .collect();
                                        let after_list = crate::subscriptions::detect_all().await;
                                        let after: Vec<(String, bool, usize)> = after_list
                                            .into_iter()
                                            .map(|s| (s.id, s.enabled, s.models.len()))
                                            .collect();
                                        page_c.send(json!({ "t": "data", "what": "subscriptions", "data": crate::subscriptions::view() }));
                                        if before != after {
                                            handle_c.send(Command::ReloadProviders);
                                        }
                                    }
                                });
                            }
                            "do" => {
                                let what = msg["what"].as_str().unwrap_or("").to_string();
                                let name = msg["name"].as_str().unwrap_or("").trim().to_string();
                                let str_map = |key: &str| -> std::collections::BTreeMap<String, String> {
                                    msg.get(key)
                                        .and_then(Value::as_object)
                                        .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
                                        .unwrap_or_default()
                                };
                                let str_vec = |key: &str| -> Vec<String> {
                                    msg.get(key)
                                        .and_then(Value::as_array)
                                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                                        .unwrap_or_default()
                                };
                                // Track whether MCP settings changed in `apply()` so we never reload MCP twice.
                                let mut settings_reloaded_mcp = false;
                                // Changes that reach into the session are made here; the rest are the saved lists' own business.
                                let said: Result<String, String> = match what.as_str() {
                                    "skill" => match crate::skills::discover_all(&cwd).into_iter().find(|k| k.name == name) {
                                        Some(skill) => {
                                            crate::skills::toggle(&skill, &mut settings);
                                            apply(&mut settings, &mut seen, &mut rev, &live);
                                            Ok(String::new())
                                        }
                                        None => Err(format!("There is no skill called {name}.")),
                                    },
                                    "skill_save" => {
                                        let scope = msg["scope"].as_str().unwrap_or("personal");
                                        let desc = msg["description"].as_str().unwrap_or("");
                                        let body = msg["body"].as_str().unwrap_or("");
                                        match crate::skills::save_skill(&cwd, scope, &name, desc, body) {
                                            Ok(_) => {
                                                live.handle.send(Command::ReloadSkills);
                                                Ok(format!("Skill \"{name}\" saved and loaded."))
                                            }
                                            Err(e) => Err(e),
                                        }
                                    }
                                    "skill_delete" => match crate::skills::delete_skill(&cwd, &name) {
                                        Ok(removed) => {
                                            live.handle.send(Command::ReloadSkills);
                                            Ok(format!("Skill \"{removed}\" deleted."))
                                        }
                                        Err(e) => Err(e),
                                    },
                                    "skill_reload" => {
                                        live.handle.send(Command::ReloadSkills);
                                        Ok("Skills reloaded from disk.".to_string())
                                    }
                                    "skill_open_dir" => {
                                        let scope = msg["scope"].as_str().unwrap_or("personal");
                                        let target_dir = if !name.is_empty() {
                                            crate::skills::discover_all(&cwd)
                                                .into_iter()
                                                .find(|k| k.name.eq_ignore_ascii_case(&name) && !k.dir.as_os_str().is_empty())
                                                .map(|k| k.dir)
                                        } else {
                                            None
                                        }
                                        .unwrap_or_else(|| if scope == "project" { cwd.join(".lscode").join("skills") } else { crate::settings::home_dir().join("skills") });
                                        let _ = std::fs::create_dir_all(&target_dir);
                                        open::that(&target_dir).map(|()| String::new()).map_err(|e| format!("Could not open folder: {e}"))
                                    }
                                    "mcp_add" => {
                                        let words = crate::mcp::split_words(msg["target"].as_str().unwrap_or(""));
                                        match crate::mcp::add_server(&name, &words) {
                                            Ok(()) => {
                                                let env = str_map("env");
                                                let headers = str_map("headers");
                                                let cwd_opt = msg.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                                                if !env.is_empty() || !headers.is_empty() || cwd_opt.is_some() {
                                                    if let Err(e) = crate::mcp::edit_server(&name, None, &env, &[], &headers, &[], cwd_opt.map(Some)) {
                                                        let _ = crate::mcp::remove_server(&name);
                                                        Err(e.to_string())
                                                    } else {
                                                        let warn = crate::mcp::McpConfig::load().servers.get(&name).and_then(crate::mcp::warning).map(|w| format!(" {w}")).unwrap_or_default();
                                                        Ok(format!("MCP server \"{name}\" is saved. Connecting now.{warn}"))
                                                    }
                                                } else {
                                                    let warn = crate::mcp::McpConfig::load().servers.get(&name).and_then(crate::mcp::warning).map(|w| format!(" {w}")).unwrap_or_default();
                                                    Ok(format!("MCP server \"{name}\" is saved. Connecting now.{warn}"))
                                                }
                                            }
                                            Err(e) => Err(e.to_string()),
                                        }
                                    }
                                    "mcp_edit" => {
                                        let target_str = msg.get("target").and_then(Value::as_str).map(str::trim).unwrap_or("");
                                        let words = if target_str.is_empty() { None } else { Some(crate::mcp::split_words(target_str)) };
                                        let set_env = str_map("set_env");
                                        let rm_env = str_vec("remove_env");
                                        let set_headers = str_map("set_headers");
                                        let rm_headers = str_vec("remove_headers");
                                        let cwd_arg = msg.get("cwd").and_then(Value::as_str).map(|s| {
                                            let t = s.trim();
                                            if t.is_empty() { None } else { Some(t) }
                                        });
                                        crate::mcp::edit_server(&name, words.as_deref(), &set_env, &rm_env, &set_headers, &rm_headers, cwd_arg)
                                            .map(|()| format!("Updated \"{name}\". Reconnecting now."))
                                            .map_err(|e| e.to_string())
                                    }
                                    "mcp_tool_toggle" => {
                                        let tool = msg["tool"].as_str().unwrap_or("").trim();
                                        let disabled = msg["disabled"].as_bool().unwrap_or(false);
                                        crate::mcp::set_tool_disabled(&name, tool, disabled)
                                            .map(|_| if disabled { format!("Muted {name}:{tool}.") } else { format!("Enabled {name}:{tool}.") })
                                            .map_err(|e| e.to_string())
                                    }
                                    "mcp_reload" => Ok("Reconnecting MCP servers…".to_string()),
                                    "mcp_test" => {
                                        let (page_c, proxy, cwd_c, srv_name) = (page.clone(), settings.proxy_mode, cwd.clone(), name.clone());
                                        match crate::mcp::McpConfig::read() {
                                            Err(e) => Err(e),
                                            Ok(cfg) => match cfg.servers.get(&srv_name).cloned() {
                                                None => Err(format!("There is no MCP server called {srv_name}.")),
                                                Some(srv) => {
                                                    tokio::spawn(async move {
                                                        let res = crate::mcp::test_server(&srv_name, &srv, proxy, &cwd_c).await;
                                                        match res {
                                                            Ok((tools, ms)) => {
                                                                let n = tools.len();
                                                                page_c.send(json!({ "t": "toast", "text": format!("{srv_name}: connected in {ms}ms ({n} tool{}).", if n == 1 { "" } else { "s" }), "ms": 7000 }));
                                                                page_c.send(json!({ "t": "mcp_test_result", "name": srv_name, "ok": true, "latency_ms": ms, "tools": tools }));
                                                            }
                                                            Err(err) => {
                                                                page_c.send(json!({ "t": "toast", "text": format!("{srv_name}: {err}"), "ms": 11000, "bad": true }));
                                                                page_c.send(json!({ "t": "mcp_test_result", "name": srv_name, "ok": false, "error": err }));
                                                            }
                                                        }
                                                    });
                                                    Ok(String::new())
                                                }
                                            },
                                        }
                                    }
                                    "mcp_import" => {
                                        let overwrite = msg["overwrite"].as_bool().unwrap_or(false);
                                        let picks: Vec<(String, String)> = msg["picks"]
                                            .as_array()
                                            .map(|a| {
                                                a.iter()
                                                    .filter_map(|p| Some((p.get("path")?.as_str()?.to_string(), p.get("name")?.as_str()?.to_string())))
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        if picks.is_empty() {
                                            Err("Select at least one MCP server to import.".to_string())
                                        } else {
                                            crate::mcp::import_external_servers(&cwd, &picks, overwrite)
                                                .map(|n| format!("Imported {n} MCP server{}. Connecting now.", if n == 1 { "" } else { "s" }))
                                                .map_err(|e| e.to_string())
                                        }
                                    }
                                    "mcp_install" => crate::mcp::install(&name, msg["key"].as_str().map(str::trim).filter(|k| !k.is_empty())).map(|e| format!("{} is added. Connecting to it now.", e.name)).map_err(|e| e.to_string()),
                                    "mcp_login" => {
                                        live.handle.send(Command::McpLogin(name.clone()));
                                        Ok(String::new())
                                    }
                                    "mcp_logout" => {
                                        live.handle.send(Command::McpLogout(name.clone()));
                                        Ok(String::new())
                                    }
                                    "mcp_remove" => match crate::mcp::remove_server(&name) {
                                        Ok(true) => {
                                            let had_override = settings.mcp_off.iter().chain(&settings.mcp_on).any(|n| *n == name);
                                            settings.mcp_off.retain(|n| *n != name);
                                            settings.mcp_on.retain(|n| *n != name);
                                            if had_override {
                                                apply(&mut settings, &mut seen, &mut rev, &live);
                                                settings_reloaded_mcp = true;
                                            }
                                            Ok(format!("MCP server \"{name}\" is removed."))
                                        }
                                        Ok(false) => Err(format!("There is no MCP server called {name}.")),
                                        Err(e) => Err(e.to_string()),
                                    },
                                    "server_test" => {
                                        live.handle.send(Command::TestServer(name.clone()));
                                        Ok(format!("Trying \"{name}\"; the result appears in the conversation."))
                                    }
                                    "local_refresh_plan" => {
                                        live.handle.send(Command::Refresh);
                                        Ok("Refreshing LessStrict settings…".to_string())
                                    }
                                    w if w.starts_with("local_") && !startup.remote.local_models_allowed() => Err(startup.remote.local_models_reason().to_string()),
                                    "local_scan" => {
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            let scan = crate::local::scan_device().await;
                                            let n = scan.models.len();
                                            let fresh = crate::local::view_with_scan(true, "", scan);
                                            page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                            page.send(json!({ "t": "toast", "text": format!("Scan complete: found {n} local model{}.", if n == 1 { "" } else { "s" }), "ms": 4500 }));
                                            handle.send(Command::ReloadProviders);
                                        });
                                        Ok(String::new())
                                    }
                                    "local_toggle" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let on = msg["on"].as_bool().unwrap_or(true);
                                        let r = crate::local::set_enabled(id, on);
                                        if r.is_ok() {
                                            crate::local::extend(&mut startup.models, true);
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "local_use" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let r = crate::local::set_enabled(&id, true);
                                        if r.is_ok() {
                                            crate::local::extend(&mut startup.models, true);
                                            live.handle.send(Command::ReloadProviders);
                                            live.handle.send(Command::SetModel(id.clone()));
                                            settings.model_main = Some(id);
                                            let _ = Settings::update_file(|f| f.model_main = settings.model_main.clone());
                                        }
                                        r.map(|_| "Switched to local model.".to_string())
                                    }
                                    "local_set_context" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let ctx = msg["context"].as_u64().unwrap_or(32_768);
                                        let r = crate::local::set_context(id, ctx);
                                        if r.is_ok() {
                                            crate::local::extend(&mut startup.models, true);
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "local_add_folder" => {
                                        let folder = msg["folder"].as_str().unwrap_or("");
                                        let r = crate::local::add_folder(folder);
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let scan = crate::local::scan_device().await;
                                                let fresh = crate::local::view_with_scan(true, "", scan);
                                                page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    "local_remove_folder" => {
                                        let folder = msg["folder"].as_str().unwrap_or("");
                                        let r = crate::local::remove_folder(folder);
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let scan = crate::local::scan_device().await;
                                                let fresh = crate::local::view_with_scan(true, "", scan);
                                                page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    "local_add_endpoint" => {
                                        let url = msg["url"].as_str().unwrap_or("");
                                        let r = crate::local::add_custom_endpoint(url);
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let scan = crate::local::scan_device().await;
                                                let fresh = crate::local::view_with_scan(true, "", scan);
                                                page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    "local_remove_endpoint" => {
                                        let url = msg["url"].as_str().unwrap_or("");
                                        let r = crate::local::remove_custom_endpoint(url);
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let scan = crate::local::scan_device().await;
                                                let fresh = crate::local::view_with_scan(true, "", scan);
                                                page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    "channel_pick_folder" => {
                                        let ch = msg["channel"].as_str().unwrap_or("").trim().to_string();
                                        let page_c = page.clone();
                                        let cwd_c = cwd.clone();
                                        let start = cwd.clone();
                                        tokio::spawn(async move {
                                            if let Ok(Some(dir)) = tokio::task::spawn_blocking(move || {
                                                rfd::FileDialog::new()
                                                    .set_title("Choose default project folder for this channel")
                                                    .set_directory(start)
                                                    .pick_folder()
                                            })
                                            .await
                                            {
                                                let path = dir.display().to_string();
                                                match crate::channels::save_policy(&ch, &json!({ "folder": path })) {
                                                    Ok(()) => {
                                                        page_c.send(json!({ "t": "toast", "text": format!("Updated {ch} folder to {path}"), "ms": 4500 }));
                                                        page_c.send(json!({ "t": "data", "what": "channels", "ok": true, "data": crate::channels::view(&cwd_c) }));
                                                    }
                                                    Err(e) => page_c.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                                }
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "local_pick_folder" => {
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        let start = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                                        tokio::spawn(async move {
                                            if let Ok(Some(dir)) = tokio::task::spawn_blocking(move || {
                                                rfd::FileDialog::new()
                                                    .set_title("Choose a folder containing GGUF models")
                                                    .set_directory(start)
                                                    .pick_folder()
                                            })
                                            .await
                                            {
                                                let path = dir.display().to_string();
                                                match crate::local::add_folder(&path) {
                                                    Ok(msg) => {
                                                        page.send(json!({ "t": "toast", "text": msg, "ms": 4500 }));
                                                        let scan = crate::local::scan_device().await;
                                                        let fresh = crate::local::view_with_scan(true, "", scan);
                                                        page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                        handle.send(Command::ReloadProviders);
                                                    }
                                                    Err(e) => page.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                                }
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "local_test" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let page = page.clone();
                                        tokio::spawn(async move {
                                            let cancel = tokio_util::sync::CancellationToken::new();
                                            let res = crate::local::benchmark_model(&id, &cancel).await;
                                            let toast_txt = if res.ok {
                                                format!("{}: {:.1} tok/s ({} ms TTFT)", res.model_name, res.tok_per_sec, res.ttft_ms)
                                            } else {
                                                format!("{} test failed: {}", res.model_name, res.error.as_deref().unwrap_or("unknown error"))
                                            };
                                            let bad = !res.ok;
                                            page.send(json!({ "t": "local_test_result", "result": res }));
                                            page.send(json!({ "t": "toast", "text": toast_txt, "ms": if bad { 9000 } else { 5500 }, "bad": bad }));
                                        });
                                        Ok(String::new())
                                    }
                                    "local_unload" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let rt = msg["runtime"].as_str().unwrap_or("").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            let res = if !id.is_empty() {
                                                crate::local::unload_model(&id).await
                                            } else if !rt.is_empty() {
                                                crate::local::unload_runtime(&rt).await
                                            } else {
                                                crate::local::unload_all().await
                                            };
                                            match res {
                                                Ok(text) => {
                                                    page.send(json!({ "t": "toast", "text": text, "ms": 5000 }));
                                                    let scan = crate::local::scan_device().await;
                                                    let fresh = crate::local::view_with_scan(true, "", scan);
                                                    page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                    handle.send(Command::ReloadProviders);
                                                }
                                                Err(e) => page.send(json!({ "t": "toast", "text": e, "ms": 8000, "bad": true })),
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "local_set_idle_unload" => {
                                        let mins = msg["mins"].as_i64().unwrap_or(5) as i32;
                                        let r = crate::local::set_idle_unload_mins(mins);
                                        if r.is_ok() {
                                            let fresh = crate::local::view(true, "");
                                            page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                        }
                                        r
                                    }
                                    "local_set_unload_on_switch" => {
                                        let on = msg["on"].as_bool().unwrap_or(true);
                                        let r = crate::local::set_unload_on_switch(on);
                                        if r.is_ok() {
                                            let fresh = crate::local::view(true, "");
                                            page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                        }
                                        r
                                    }
                                    "local_delete_model" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            match crate::local::delete_model(&id).await {
                                                Ok(text) => {
                                                    page.send(json!({ "t": "toast", "text": text, "ms": 5000 }));
                                                    let scan = crate::local::scan_device().await;
                                                    let fresh = crate::local::view_with_scan(true, "", scan);
                                                    page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                    handle.send(Command::ReloadProviders);
                                                }
                                                Err(e) => page.send(json!({ "t": "toast", "text": e, "ms": 8000, "bad": true })),
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "local_start_server" => {
                                        let runtime = msg["runtime"].as_str().unwrap_or("").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            let res = match runtime.as_str() {
                                                "ollama" => crate::local::ensure_ollama_running().await.map(|()| "Ollama server is running on port 11434.".to_string()),
                                                "lmstudio" => crate::local::ensure_lmstudio_running().await.map(|()| "LM Studio server is running on port 1234.".to_string()),
                                                _ => Err("Unknown local runtime.".to_string()),
                                            };
                                            match res {
                                                Ok(text) => {
                                                    page.send(json!({ "t": "toast", "text": text, "ms": 5000 }));
                                                    let scan = crate::local::scan_device().await;
                                                    let fresh = crate::local::view_with_scan(true, "", scan);
                                                    page.send(json!({ "t": "data", "what": "local", "ok": true, "data": fresh }));
                                                    handle.send(Command::ReloadProviders);
                                                }
                                                Err(e) => page.send(json!({ "t": "toast", "text": e, "ms": 9000, "bad": true })),
                                            }
                                        });
                                        Ok("Starting local runtime…".to_string())
                                    }
                                    "local_download" => {
                                        let spec = crate::local::DownloadSpec {
                                            id: msg["id"].as_str().unwrap_or("").trim().to_string(),
                                            name: msg["name"].as_str().unwrap_or("Local model").trim().to_string(),
                                            method: msg["method"].as_str().unwrap_or("hf").trim().to_string(),
                                            ollama_tag: msg["ollama_tag"].as_str().unwrap_or("").trim().to_string(),
                                            hf_repo: msg["hf_repo"].as_str().unwrap_or("").trim().to_string(),
                                            hf_file: msg["hf_file"].as_str().unwrap_or("").trim().to_string(),
                                            target_dir: msg["target_dir"].as_str().unwrap_or("lscode").trim().to_string(),
                                        };
                                        let (page_cb, handle_cb) = (page.clone(), live.handle.clone());
                                        let cb: std::sync::Arc<dyn Fn(crate::local::DownloadProgress) + Send + Sync> = std::sync::Arc::new(move |prog| {
                                            page_cb.send(json!({ "t": "local_download_progress", "progress": prog }));
                                            if prog.done {
                                                if prog.ok {
                                                    page_cb.send(json!({ "t": "toast", "text": format!("{} downloaded and ready in your model picker!", prog.name), "ms": 7000 }));
                                                    handle_cb.send(Command::ReloadProviders);
                                                } else if let Some(ref err) = prog.error {
                                                    page_cb.send(json!({ "t": "toast", "text": format!("{}: {err}", prog.name), "ms": 9000, "bad": true }));
                                                }
                                                let p2 = page_cb.clone();
                                                tokio::spawn(async move {
                                                    let scan = crate::local::scan_device().await;
                                                    let fresh = crate::local::view_with_scan(true, "", scan);
                                                    p2.send(json!({ "t": "data", "what": "local", "data": fresh }));
                                                });
                                            }
                                        });
                                        crate::local::start_download(spec, cb).map(|()| String::new())
                                    }
                                    "local_cancel_download" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        if crate::local::cancel_download(id) { Ok("Cancelling download…".to_string()) } else { Ok(String::new()) }
                                    }
                                    "local_install_runtime" => {
                                        let (page_cb, handle_cb) = (page.clone(), live.handle.clone());
                                        let cb: std::sync::Arc<dyn Fn(crate::local::DownloadProgress) + Send + Sync> = std::sync::Arc::new(move |prog| {
                                            page_cb.send(json!({ "t": "local_download_progress", "progress": prog }));
                                            if prog.done {
                                                if prog.ok {
                                                    page_cb.send(json!({ "t": "toast", "text": "Built-in GGUF runner (llama.cpp) installed and ready!", "ms": 7000 }));
                                                    handle_cb.send(Command::ReloadProviders);
                                                } else if let Some(ref err) = prog.error {
                                                    page_cb.send(json!({ "t": "toast", "text": format!("Runner install failed: {err}"), "ms": 9000, "bad": true }));
                                                }
                                                let p2 = page_cb.clone();
                                                tokio::spawn(async move {
                                                    let scan = crate::local::scan_device().await;
                                                    let fresh = crate::local::view_with_scan(true, "", scan);
                                                    p2.send(json!({ "t": "data", "what": "local", "data": fresh }));
                                                });
                                            }
                                        });
                                        crate::local::start_install_llama_runtime(cb).map(|()| String::new())
                                    }
                                    "local_open_dir" => {
                                        let dir = crate::local::models_dir();
                                        let _ = std::fs::create_dir_all(&dir);
                                        open::that(&dir).map(|()| format!("Opened {}", dir.display())).map_err(|e| format!("Could not open folder: {e}"))
                                    }
                                    // Connected AI subscriptions (Claude Code, Google AI / Gemini CLI, Antigravity CLI).
                                    "sub_scan" => {
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            let list = crate::subscriptions::detect_all().await;
                                            let connected = list.iter().filter(|s| s.enabled && s.installed).count();
                                            let installed = list.iter().filter(|s| s.installed).count();
                                            let msg = if connected > 0 {
                                                format!("Scan complete: {connected} subscription{} connected.", if connected == 1 { "" } else { "s" })
                                            } else if installed > 0 {
                                                format!("Found {installed} installed CLI{} — click Sign in to connect.", if installed == 1 { "" } else { "s" })
                                            } else {
                                                "No supported subscription CLIs detected yet.".to_string()
                                            };
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                            page.send(json!({ "t": "toast", "text": msg, "ms": 4500 }));
                                            handle.send(Command::ReloadProviders);
                                        });
                                        Ok(String::new())
                                    }
                                    "sub_toggle" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let on = msg["on"].as_bool().unwrap_or(true);
                                        let r = crate::subscriptions::set_enabled(id, on);
                                        if r.is_ok() {
                                            crate::subscriptions::extend(&mut startup.models);
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "sub_auto_connect" => {
                                        let on = msg["on"].as_bool().unwrap_or(true);
                                        let r = crate::subscriptions::set_auto_connect(on);
                                        if r.is_ok() {
                                            crate::subscriptions::extend(&mut startup.models);
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "sub_login" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        crate::subscriptions::launch_login(id)
                                    }
                                    "sub_test" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            let res = crate::subscriptions::test_connection(&id).await;
                                            let toast_txt = if res.ok {
                                                format!("{} connected ({}, {} ms).", res.name, res.model, res.ttft_ms)
                                            } else {
                                                format!("{} test failed: {}", res.name, res.error.as_deref().unwrap_or("unknown error"))
                                            };
                                            let bad = !res.ok;
                                            page.send(json!({ "t": "sub_test_result", "result": res }));
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": !bad, "data": crate::subscriptions::view() }));
                                            page.send(json!({ "t": "toast", "text": toast_txt, "ms": if bad { 9000 } else { 5500 }, "bad": bad }));
                                            if !bad {
                                                handle.send(Command::ReloadProviders);
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "sub_set_path" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let path = msg["path"].as_str().unwrap_or("").trim().to_string();
                                        let r = crate::subscriptions::set_custom_path(&id, &path);
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let _ = crate::subscriptions::detect_all().await;
                                                page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    "sub_pick_path" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        let start = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                                        tokio::spawn(async move {
                                            if let Ok(Some(file)) = tokio::task::spawn_blocking(move || {
                                                rfd::FileDialog::new()
                                                    .set_title("Locate subscription CLI executable")
                                                    .set_directory(start)
                                                    .pick_file()
                                            })
                                            .await
                                            {
                                                let path = file.display().to_string();
                                                match crate::subscriptions::set_custom_path(&id, &path) {
                                                    Ok(text) => {
                                                        page.send(json!({ "t": "toast", "text": text, "ms": 4500 }));
                                                        let _ = crate::subscriptions::detect_all().await;
                                                        page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                                        handle.send(Command::ReloadProviders);
                                                    }
                                                    Err(e) => page.send(json!({ "t": "toast", "text": e, "ms": 7000, "bad": true })),
                                                }
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "sub_use" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim().to_string();
                                        let model_id = msg["model"].as_str().unwrap_or("").trim().to_string();
                                        let kind = crate::subscriptions::SubKind::from_id(&id)
                                            .or_else(|| crate::subscriptions::kind_of_model(&model_id));
                                        if let Some(kind) = kind {
                                            let target_model = if crate::subscriptions::is_subscription_id(&model_id) {
                                                model_id
                                            } else {
                                                crate::subscriptions::cached()
                                                    .into_iter()
                                                    .find(|s| s.id == kind.id())
                                                    .map(|s| s.default_model_id)
                                                    .unwrap_or_else(|| kind.default_model_id())
                                            };
                                            let r = crate::subscriptions::set_enabled(kind.id(), true);
                                            if r.is_ok() {
                                                crate::subscriptions::extend(&mut startup.models);
                                                page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                                live.handle.send(Command::ReloadProviders);
                                                live.handle.send(Command::SetModel(target_model.clone()));
                                                settings.model_main = Some(target_model);
                                                let _ = Settings::update_file(|f| f.model_main = settings.model_main.clone());
                                            }
                                            r.map(|_| format!("Switched to {}.", kind.name()))
                                        } else {
                                            Err(format!("Unknown subscription \"{id}\"."))
                                        }
                                    }
                                    "sub_model_add" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let model = msg["model"].as_str().unwrap_or("").trim();
                                        let r = crate::subscriptions::add_custom_model(id, model);
                                        if r.is_ok() {
                                            crate::subscriptions::extend(&mut startup.models);
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "sub_model_remove" => {
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let model = msg["model"].as_str().unwrap_or("").trim();
                                        let r = crate::subscriptions::remove_custom_model(id, model);
                                        if r.is_ok() {
                                            crate::subscriptions::extend(&mut startup.models);
                                            page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                            live.handle.send(Command::ReloadProviders);
                                        }
                                        r
                                    }
                                    "sub_zai_connect" => {
                                        let key = msg["key"].as_str().unwrap_or("").trim().to_string();
                                        let region = msg["region"].as_str().unwrap_or("global").trim().to_string();
                                        let (page, handle) = (page.clone(), live.handle.clone());
                                        tokio::spawn(async move {
                                            match crate::subscriptions::connect_zai(&key, &region).await {
                                                Ok(text) => {
                                                    page.send(json!({ "t": "toast", "text": text, "ms": 6500 }));
                                                    page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                                    handle.send(Command::ReloadProviders);
                                                }
                                                Err(err) => {
                                                    page.send(json!({ "t": "toast", "text": err, "ms": 10000, "bad": true }));
                                                }
                                            }
                                        });
                                        Ok("Connecting Z.AI GLM Coding Plan…".to_string())
                                    }
                                    "sub_zai_disconnect" => {
                                        let r = crate::subscriptions::disconnect_zai();
                                        if r.is_ok() {
                                            let (page, handle) = (page.clone(), live.handle.clone());
                                            tokio::spawn(async move {
                                                let _ = crate::subscriptions::detect_all().await;
                                                page.send(json!({ "t": "data", "what": "subscriptions", "ok": true, "data": crate::subscriptions::view() }));
                                                handle.send(Command::ReloadProviders);
                                            });
                                        }
                                        r
                                    }
                                    // The user's own providers. These three reach out to the provider (or wait for a
                                    // sign-in in the browser), so they run beside the window and report when done.
                                    "provider_add" | "provider_refresh" | "provider_login" if !startup.remote.features.own_models => Err("Your own AI providers are switched off at LessStrict.".to_string()),
                                    "provider_add" | "provider_refresh" | "provider_login" => {
                                        let (page, handle, msg, doing, name) = (page.clone(), live.handle.clone(), msg.clone(), what.clone(), name.clone());
                                        tokio::spawn(async move {
                                            let said: Result<String, String> = match doing.as_str() {
                                                "provider_add" => manage::provider_add(&msg).await,
                                                "provider_refresh" => crate::providers::refresh(&name).await.map(|n| format!("Models refreshed: {n} available.")),
                                                _ => {
                                                    let shown = page.clone();
                                                    match crate::providers::openrouter_sign_in(|address| {
                                                        if open::that(address).is_err() {
                                                            shown.send(json!({ "t": "toast", "text": format!("Open this address in your browser to sign in: {address}"), "ms": 60000 }));
                                                        }
                                                    })
                                                    .await
                                                    {
                                                        Ok(key) => crate::providers::add(crate::providers::Adding { preset: "openrouter".to_string(), key, signed_in: true, ..Default::default() }).await.map(|p| crate::providers::added_note(&p)),
                                                        Err(e) => Err(e),
                                                    }
                                                }
                                            };
                                            match &said {
                                                Ok(text) => page.send(json!({ "t": "toast", "text": text, "ms": 9000 })),
                                                Err(text) => page.send(json!({ "t": "toast", "text": text, "ms": 12000, "bad": true })),
                                            }
                                            page.send(json!({ "t": "data", "what": "providers", "ok": said.is_ok(), "data": manage::providers(true) }));
                                            if said.is_ok() {
                                                handle.send(Command::ReloadProviders);
                                            }
                                        });
                                        Ok(match what.as_str() {
                                            "provider_login" => "Finish signing in to OpenRouter in your browser.".to_string(),
                                            "provider_refresh" => String::new(),
                                            _ => String::new(),
                                        })
                                    }
                                    "team_open_dashboard" => {
                                        let url = startup
                                            .remote
                                            .links
                                            .teams
                                            .clone()
                                            .unwrap_or_else(|| format!("{}/dashboard/teams", crate::api::base_url()));
                                        if open::that(&url).is_ok() {
                                            Ok(String::new())
                                        } else {
                                            Ok(format!("Open this page in your browser: {url}"))
                                        }
                                    }
                                    "team_switch" => {
                                        if !startup.signed_in {
                                            Err("Sign in to LessStrict first to switch between Personal and Team workspaces.".to_string())
                                        } else {
                                            let target = msg["team_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                            let api_c = startup.api.for_proxy(settings.proxy_mode);
                                            let page_c = page.clone();
                                            let team_tx_c = team_tx.clone();
                                            tokio::spawn(async move {
                                                match api_c.set_active_team(target.as_deref()).await {
                                                    Ok(_) => match api_c.config().await {
                                                        Ok(cfg) => {
                                                            let label = cfg
                                                                .team
                                                                .as_ref()
                                                                .map(|t| format!("Switched workspace to Team: {}", t.name))
                                                                .unwrap_or_else(|| "Switched back to your Personal workspace.".to_string());
                                                            let _ = team_tx_c.send((cfg, true));
                                                            page_c.send(json!({ "t": "toast", "text": label, "ms": 5000 }));
                                                        }
                                                        Err(e) => page_c.send(json!({ "t": "toast", "text": e.to_string(), "ms": 9000, "bad": true })),
                                                    },
                                                    Err(e) => page_c.send(json!({ "t": "toast", "text": e.to_string(), "ms": 9000, "bad": true })),
                                                }
                                            });
                                            Ok(String::new())
                                        }
                                    }
                                    "team_provider_share" => {
                                        if !startup.signed_in {
                                            Err("Sign in to LessStrict with a paid plan to share an API key with your team.".to_string())
                                        } else if msg["consent_accepted"].as_bool() != Some(true) {
                                            Err("You must confirm the server-storage consent notice before sending an API key to LessStrict.".to_string())
                                        } else {
                                            let source = msg["source"].as_str().unwrap_or("provider").to_string();
                                            let provider_id = msg["provider_id"].as_str().unwrap_or("").trim().to_string();
                                            let team_id = msg["team_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                            let payload_res = if source == "zai" {
                                                crate::subscriptions::zai_team_share_payload()
                                            } else {
                                                crate::providers::team_share_payload(&provider_id)
                                            };
                                            match payload_res {
                                                Err(e) => Err(e),
                                                Ok(p) => {
                                                    let display_name = p.name.clone();
                                                    let body = json!({
                                                        "team_id": team_id,
                                                        "slug": p.slug,
                                                        "name": p.name,
                                                        "wire": p.wire,
                                                        "base_url": p.base_url,
                                                        "api_key": p.api_key,
                                                        "allowed_models": p.allowed_models,
                                                        "models": p.models,
                                                        "consent_accepted": true,
                                                    });
                                                    let api_c = startup.api.for_proxy(settings.proxy_mode);
                                                    let page_c = page.clone();
                                                    let team_tx_c = team_tx.clone();
                                                    let display_name_c = display_name.clone();
                                                    tokio::spawn(async move {
                                                        match api_c.share_team_provider(&body).await {
                                                            Ok(_) => {
                                                                if let Ok(cfg) = api_c.config().await {
                                                                    let _ = team_tx_c.send((cfg, true));
                                                                }
                                                                page_c.send(json!({
                                                                    "t": "toast",
                                                                    "text": format!("Shared {display_name_c} with your team (encrypted on LessStrict). Members can now use approved models without seeing your key."),
                                                                    "ms": 8000,
                                                                }));
                                                            }
                                                            Err(e) => page_c.send(json!({ "t": "toast", "text": e.to_string(), "ms": 10000, "bad": true })),
                                                        }
                                                    });
                                                    Ok(format!("Encrypting and sharing {display_name} with your team…"))
                                                }
                                            }
                                        }
                                    }
                                    "team_provider_unshare" => {
                                        if !startup.signed_in {
                                            Err("Sign in to LessStrict first.".to_string())
                                        } else {
                                            let team_id = msg["team_id"]
                                                .as_str()
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                                .map(str::to_string)
                                                .or_else(|| startup.remote.team.as_ref().map(|t| t.id.clone()))
                                                .unwrap_or_default();
                                            let slug_or_id = msg["slug"]
                                                .as_str()
                                                .or_else(|| msg["provider_id"].as_str())
                                                .unwrap_or("")
                                                .trim()
                                                .to_string();
                                            let display_name = msg["label"].as_str().unwrap_or(&slug_or_id).to_string();
                                            if team_id.is_empty() || slug_or_id.is_empty() {
                                                Err("Select a team and shared provider to remove.".to_string())
                                            } else {
                                                let api_c = startup.api.for_proxy(settings.proxy_mode);
                                                let page_c = page.clone();
                                                let team_tx_c = team_tx.clone();
                                                tokio::spawn(async move {
                                                    match api_c.unshare_team_provider(&team_id, &slug_or_id).await {
                                                        Ok(_) => {
                                                            if let Ok(cfg) = api_c.config().await {
                                                                let _ = team_tx_c.send((cfg, true));
                                                            }
                                                            page_c.send(json!({
                                                                "t": "toast",
                                                                "text": format!("Stopped sharing {display_name} and deleted its encrypted key from LessStrict."),
                                                                "ms": 7000,
                                                            }));
                                                        }
                                                        Err(e) => page_c.send(json!({ "t": "toast", "text": e.to_string(), "ms": 9000, "bad": true })),
                                                    }
                                                });
                                                Ok(String::new())
                                            }
                                        }
                                    }
                                    "runbook_run" => match crate::runbooks::load(&cwd, &name) {
                                        Ok(task) => {
                                            live.handle.send(Command::Submit(task));
                                            Ok(String::new())
                                        }
                                        Err(e) => Err(e),
                                    },
                                    "remote_set" => {
                                        let on = msg["on"].as_bool().unwrap_or(false);
                                        if !live.handle.is_remote() {
                                            Err("Remote control needs the background service, which could not be started for this session.".to_string())
                                        } else if on && !startup.signed_in {
                                            Err("Remote control requires a LessStrict account. Click Sign in to LessStrict in the bottom-left sidebar.".to_string())
                                        } else if on && !startup.remote.features.remote {
                                            Err("Remote control is not switched on at LessStrict yet.".to_string())
                                        } else {
                                            settings.remote_enabled = on;
                                            let _ = Settings::update_file(|f| f.remote_enabled = on);
                                            match crate::daemon::remote(Some(on)).await {
                                                Some((true, status)) => Ok(format!("Remote control is on ({status}). Open Sessions on your LessStrict dashboard to see this computer.")),
                                                Some((false, _)) => Ok("Remote control is off.".to_string()),
                                                None => Err("The background service did not answer.".to_string()),
                                            }
                                        }
                                    }
                                    "mkt_install_mcp" => {
                                        let item_res = serde_json::from_value::<crate::marketplace::McpRegistryItem>(msg["item"].clone());
                                        let custom_name = msg["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                        let env_vals = str_map("env");
                                        let header_vals = str_map("headers");
                                        match item_res {
                                            Err(e) => Err(format!("Invalid MCP item: {e}")),
                                            Ok(item) => match crate::marketplace::install_mcp_item(&item, custom_name.as_deref(), &env_vals, &header_vals) {
                                                Ok(sname) => {
                                                    live.handle.send(Command::ReloadMcp);
                                                    Ok(format!("Installed MCP server \"{sname}\". Connecting now."))
                                                }
                                                Err(e) => Err(e),
                                            },
                                        }
                                    }
                                    "mkt_install_skill" => {
                                        let source = msg["source"].as_str().unwrap_or("").trim().to_string();
                                        let skill_id = msg["skill_id"].as_str().unwrap_or("").trim().to_string();
                                        let scope = msg["scope"].as_str().unwrap_or("personal").trim().to_string();
                                        let (page_c, handle_c, cwd_c) = (page.clone(), live.handle.clone(), cwd.clone());
                                        tokio::spawn(async move {
                                            match crate::marketplace::install_skill_from_registry(&source, &skill_id, &scope, &cwd_c).await {
                                                Ok((slug, _)) => {
                                                    handle_c.send(Command::ReloadSkills);
                                                    page_c.send(json!({ "t": "toast", "text": format!("Installed skill \"{slug}\". Ready to use now."), "ms": 6000 }));
                                                    page_c.send(json!({ "t": "data", "what": "marketplace", "ok": true, "data": crate::marketplace::view_summary(&cwd_c) }));
                                                }
                                                Err(e) => {
                                                    page_c.send(json!({ "t": "toast", "text": e, "ms": 9000, "bad": true }));
                                                    page_c.send(json!({ "t": "data", "what": "marketplace", "ok": false, "data": crate::marketplace::view_summary(&cwd_c) }));
                                                }
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "mkt_install_plugin" => {
                                        let preview_res = serde_json::from_value::<crate::marketplace::PluginPreview>(msg["preview"].clone());
                                        let scope = msg["scope"].as_str().unwrap_or("personal");
                                        let env_vals = str_map("env");
                                        let header_vals = str_map("headers");
                                        match preview_res {
                                            Err(e) => Err(format!("Invalid plugin preview: {e}")),
                                            Ok(prev) => match crate::marketplace::install_plugin_from_preview(&prev, scope, &cwd, &env_vals, &header_vals) {
                                                Ok(rec) => {
                                                    if !rec.mcp_servers.is_empty() {
                                                        live.handle.send(Command::ReloadMcp);
                                                    }
                                                    live.handle.send(Command::ReloadSkills);
                                                    Ok(format!("Installed plugin \"{}\" ({} MCP, {} skills, {} commands, {} agents).", rec.name, rec.mcp_servers.len(), rec.skills.len(), rec.commands.len(), rec.agents.len()))
                                                }
                                                Err(e) => Err(e),
                                            },
                                        }
                                    }
                                    "mkt_toggle" => {
                                        let kind = msg["kind"].as_str().unwrap_or("");
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let enabled = msg["enabled"].as_bool().unwrap_or(true);
                                        let plugin_mcps: Vec<String> = if kind == "plugin" {
                                            crate::marketplace::load_state()
                                                .plugins
                                                .get(id)
                                                .map(|p| p.mcp_servers.clone())
                                                .unwrap_or_default()
                                        } else {
                                            Vec::new()
                                        };
                                        let res = match kind {
                                            "plugin" => crate::marketplace::toggle_plugin(id, enabled),
                                            "mcp" => crate::marketplace::toggle_mcp(id, enabled),
                                            "skill" => crate::marketplace::toggle_skill_enabled(&cwd, id, enabled),
                                            _ => Err("Unknown marketplace item type.".to_string()),
                                        };
                                        if res.is_ok() {
                                            // Sync ONLY skill/MCP enable lists without clobbering session-only settings!
                                            let disk = Settings::load();
                                            settings.disabled_skills = disk.disabled_skills;
                                            settings.enabled_skills = disk.enabled_skills;
                                            if kind == "mcp" {
                                                settings.set_mcp(id, !enabled);
                                            } else if kind == "plugin" {
                                                for m in &plugin_mcps {
                                                    settings.set_mcp(m, !enabled);
                                                }
                                            }
                                            apply(&mut settings, &mut seen, &mut rev, &live);
                                            if matches!(kind, "mcp" | "plugin") {
                                                live.handle.send(Command::ReloadMcp);
                                            }
                                            if matches!(kind, "skill" | "plugin") {
                                                live.handle.send(Command::ReloadSkills);
                                            }
                                        }
                                        res
                                    }
                                    "mkt_remove" => {
                                        let kind = msg["kind"].as_str().unwrap_or("");
                                        let id = msg["id"].as_str().unwrap_or("").trim();
                                        let plugin_mcps: Vec<String> = if kind == "plugin" {
                                            crate::marketplace::load_state()
                                                .plugins
                                                .get(id)
                                                .map(|p| p.mcp_servers.clone())
                                                .unwrap_or_default()
                                        } else {
                                            Vec::new()
                                        };
                                        let res = match kind {
                                            "plugin" => crate::marketplace::remove_plugin(id),
                                            "mcp" => crate::marketplace::remove_mcp(id),
                                            "skill" => crate::marketplace::remove_skill_item(&cwd, id),
                                            _ => Err("Unknown marketplace item type.".to_string()),
                                        };
                                        if res.is_ok() {
                                            // Sync ONLY skill/MCP enable lists without clobbering session-only settings!
                                            let disk = Settings::load();
                                            settings.disabled_skills = disk.disabled_skills;
                                            settings.enabled_skills = disk.enabled_skills;
                                            if kind == "mcp" {
                                                settings.mcp_off.retain(|n| n != id);
                                                settings.mcp_on.retain(|n| n != id);
                                            } else if kind == "plugin" {
                                                for m in &plugin_mcps {
                                                    settings.mcp_off.retain(|n| n != m);
                                                    settings.mcp_on.retain(|n| n != m);
                                                }
                                            }
                                            apply(&mut settings, &mut seen, &mut rev, &live);
                                            if matches!(kind, "mcp" | "plugin") {
                                                live.handle.send(Command::ReloadMcp);
                                            }
                                            if matches!(kind, "skill" | "plugin") {
                                                live.handle.send(Command::ReloadSkills);
                                            }
                                        }
                                        res
                                    }
                                    "mkt_source_add" => {
                                        let url = msg["url"].as_str().unwrap_or("").trim().to_string();
                                        let label = msg["label"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                                        let (page_c, cwd_c) = (page.clone(), cwd.clone());
                                        tokio::spawn(async move {
                                            match crate::marketplace::add_custom_source(&url, label.as_deref()).await {
                                                Ok(src) => {
                                                    page_c.send(json!({ "t": "toast", "text": format!("Added plugin source \"{}\".", src.label), "ms": 6000 }));
                                                    page_c.send(json!({ "t": "data", "what": "marketplace", "ok": true, "data": crate::marketplace::view_summary(&cwd_c) }));
                                                }
                                                Err(e) => {
                                                    page_c.send(json!({ "t": "toast", "text": e, "ms": 9000, "bad": true }));
                                                    page_c.send(json!({ "t": "data", "what": "marketplace", "ok": false, "data": crate::marketplace::view_summary(&cwd_c) }));
                                                }
                                            }
                                        });
                                        Ok(String::new())
                                    }
                                    "mkt_source_remove" => crate::marketplace::remove_custom_source(msg["name"].as_str().unwrap_or("")),
                                    "mkt_source_toggle" => crate::marketplace::toggle_source(msg["name"].as_str().unwrap_or(""), msg["enabled"].as_bool().unwrap_or(true)),
                                    "mkt_refresh" => {
                                        crate::marketplace::clear_caches();
                                        Ok("Marketplace caches cleared — reloading live catalogs.".to_string())
                                    }
                                    _ => manage::act(&msg, &cwd, settings.permission_mode, &startup.models).await,
                                };
                                if what.starts_with("mcp_") && !matches!(what.as_str(), "mcp_login" | "mcp_logout" | "mcp_test") && said.is_ok() {
                                    if !settings_reloaded_mcp {
                                        apply(&mut settings, &mut seen, &mut rev, &live);
                                        live.handle.send(Command::ReloadMcp);
                                    }
                                }
                                // A provider was removed, or a model added to or taken out of the lists: the session's list follows.
                                if matches!(what.as_str(), "provider_remove" | "provider_model_add" | "provider_model_remove" | "provider_pick") && said.is_ok() {
                                    live.handle.send(Command::ReloadProviders);
                                }
                                if what.starts_with("rule_") && said.is_ok() {
                                    live.handle.send(Command::ReloadRules);
                                }
                                if what.starts_with("plugin_") && what != "plugin_test" && said.is_ok() {
                                    live.handle.send(Command::ReloadPlugins);
                                }
                                if matches!(what.as_str(), "skill_proposal_approve" | "skill_consolidate" | "skill_rollback") && said.is_ok() {
                                    live.handle.send(Command::ReloadSkills);
                                }
                                if what.starts_with("memory_") && said.is_ok() {
                                    live.handle.send(Command::ReloadMemory);
                                }
                                if what.starts_with("proxy_") && said.is_ok() {
                                    // The address is the computer's; this session takes it up at once.
                                    settings.proxy = Settings::load().proxy;
                                    if settings.proxy.is_some() && settings.proxy_mode == crate::settings::ProxyMode::Off {
                                        settings.proxy_mode = crate::settings::ProxyMode::Always;
                                    }
                                    apply(&mut settings, &mut seen, &mut rev, &live);
                                }
                                match &said {
                                    Ok(text) if text.is_empty() => {}
                                    Ok(text) => page.send(json!({ "t": "toast", "text": text, "ms": 7000 })),
                                    Err(text) => page.send(json!({ "t": "toast", "text": text, "ms": 7000, "bad": true })),
                                }
                                let part = manage::part_of(&what);
                                // Actions that already emit their own async/sync `{ t: "data" }` refresh skip the redundant second push.
                                let self_refreshed = matches!(
                                    what.as_str(),
                                    "local_scan"
                                        | "local_add_folder"
                                        | "local_remove_folder"
                                        | "local_add_endpoint"
                                        | "local_remove_endpoint"
                                        | "local_pick_folder"
                                        | "local_test"
                                        | "local_unload"
                                        | "local_set_idle_unload"
                                        | "local_set_unload_on_switch"
                                        | "local_delete_model"
                                        | "local_start_server"
                                        | "local_download"
                                        | "local_install_runtime"
                                        | "local_open_dir"
                                        | "local_cancel_download"
                                        | "sub_scan"
                                        | "sub_toggle"
                                        | "sub_auto_connect"
                                        | "sub_login"
                                        | "sub_test"
                                        | "sub_set_path"
                                        | "sub_pick_path"
                                        | "sub_use"
                                        | "sub_model_add"
                                        | "sub_model_remove"
                                        | "sub_zai_connect"
                                        | "sub_zai_disconnect"
                                        | "provider_add"
                                        | "provider_refresh"
                                        | "provider_login"
                                        | "channel_pick_folder"
                                        | "mkt_install_skill"
                                        | "mkt_source_add"
                                );
                                if !part.is_empty() && part != "team" && !(self_refreshed && said.is_ok()) {
                                    let part_s = part.to_string();
                                    let cwd_c = cwd.clone();
                                    let settings_c = settings.clone();
                                    let can_remote = startup.remote.features.remote;
                                    let own_models = startup.remote.features.own_models;
                                    let local_ok = startup.remote.local_models_allowed();
                                    let local_reason = startup.remote.local_models_reason().to_string();
                                    let is_remote = live.handle.is_remote();
                                    let ok = said.is_ok();
                                    let usual = if part == "crews" { Some(usual_model(&startup)) } else { None };
                                    let page_c = page.clone();
                                    let crews_cache = (part == "crews").then(|| last_crews.clone());
                                    tokio::spawn(async move {
                                        if let Ok(data) = tokio::task::spawn_blocking(move || {
                                            let payload = if part_s == "providers" {
                                                manage::providers(own_models)
                                            } else if part_s == "local" {
                                                manage::local(local_ok, &local_reason)
                                            } else {
                                                manage::data(&part_s, &cwd_c, &settings_c, can_remote, is_remote)
                                            };
                                            let mut data = json!({ "t": "data", "what": part_s, "ok": ok, "data": payload });
                                            if let Some(u) = usual {
                                                data["usual_model"] = json!(u);
                                                data["usual_rules"] = json!(crate::crew::USUAL_RULES);
                                            }
                                            data
                                        })
                                        .await
                                        {
                                            if let Some(cache) = crews_cache {
                                                *cache.lock().unwrap() = None;
                                            }
                                            page_c.send(data);
                                        }
                                    });
                                }
                            }
                            "signin" => {
                                if let Some(prev) = signin_cancel.take() {
                                    prev.cancel();
                                }
                                let cancel = tokio_util::sync::CancellationToken::new();
                                signin_cancel = Some(cancel.clone());
                                let page_c = page.clone();
                                let tx = signin_tx.clone();
                                tokio::spawn(async move {
                                    // If a token already exists (e.g. came back online after offline fallback), verify it first.
                                    if let Some(tok) = crate::auth::load_token() {
                                        if let Ok(api) = Api::new(Some(tok)) {
                                            if api.config().await.is_ok() {
                                                let _ = tx.send(Ok(()));
                                                return;
                                            }
                                        }
                                    }
                                    let res = tokio::select! {
                                        _ = cancel.cancelled() => Err("cancelled".to_string()),
                                        r = sign_in(&page_c) => r.map_err(|e| e.to_string()),
                                    };
                                    let _ = tx.send(res);
                                });
                            }
                            "signin_cancel" => {
                                if let Some(c) = signin_cancel.take() {
                                    c.cancel();
                                }
                                page.send(json!({ "t": "signin_done", "ok": false }));
                            }
                            "proxy_off" => {
                                let _ = Settings::update_file(|f| f.proxy_mode = crate::settings::ProxyMode::Off);
                                settings.proxy_mode = crate::settings::ProxyMode::Off;
                                apply(&mut settings, &mut seen, &mut rev, &live);
                                page.toast("Proxy turned off for this session. Try signing in again.");
                            }
                            "signout" => {
                                if let Some(c) = signin_cancel.take() {
                                    c.cancel();
                                }
                                live.handle.leave(true);
                                let _ = crate::auth::sign_out().await;
                                crate::daemon::notify_auth_changed().await;
                                page.send(json!({ "t": "toast", "ms": 5000, "text": "Signed out of LessStrict. Continuing in local mode." }));
                                continue 'account;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

/// Saves a picture pasted into the window, so the session can be shown it by its path.
fn save_picture(data_url: &str) -> Result<PathBuf, String> {
    use base64::Engine;
    let (head, body) = data_url.split_once(',').ok_or("That picture could not be read.")?;
    let ext = match head {
        h if h.starts_with("data:image/png") => "png",
        h if h.starts_with("data:image/jpeg") => "jpg",
        h if h.starts_with("data:image/webp") => "webp",
        h if h.starts_with("data:image/gif") => "gif",
        _ => return Err("Only png, jpg, gif and webp pictures can be attached.".to_string()),
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| "That picture could not be read.".to_string())?;
    // Allow up to 20 MB on disk (the highest provider per-image cap); the engine enforces the
    // active model's exact per-image limit when attaching it to a request.
    if bytes.len() > 20 * 1024 * 1024 {
        return Err("Pictures can be at most 20 MB.".to_string());
    }
    let dir = crate::settings::home_dir().join("uploads");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    static PIC_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = PIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("pasted-{}-{seq}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")));
    std::fs::write(&path, bytes).map_err(|e| format!("The picture could not be saved: {e}"))?;
    Ok(path)
}

// Coalesce consecutive Text/Reasoning deltas, latest-wins snapshot events,
// and same-id ToolProgress updates within each batch (never across Cleared).
pub(crate) fn push_merged(batch: &mut Vec<Event>, e: Event) {
    match (batch.last_mut(), &e) {
        (Some(Event::Text(prev)), Event::Text(more)) => {
            prev.push_str(more);
            return;
        }
        (Some(Event::Reasoning(prev)), Event::Reasoning(more)) => {
            prev.push_str(more);
            return;
        }
        _ => {}
    }
    let floor = batch.iter().rposition(|x| matches!(x, Event::Cleared)).map(|i| i + 1).unwrap_or(0);
    let replace_idx = match &e {
        Event::Usage(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::Usage(_))).map(|i| i + floor),
        Event::State(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::State(_))).map(|i| i + floor),
        Event::Checkpoints(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::Checkpoints(_))).map(|i| i + floor),
        Event::Mcp(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::Mcp(_))).map(|i| i + floor),
        Event::Skills(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::Skills(_))).map(|i| i + floor),
        Event::Repeat(_) => batch[floor..].iter().rposition(|x| matches!(x, Event::Repeat(_))).map(|i| i + floor),
        // A helper can finish a report and then answer a question in the same batch.
        // Replacing the first "done" would move the answer before the question.
        Event::ToolProgress { id, .. } if !id.starts_with("collaboration/") => batch[floor..]
            .iter()
            .rposition(|x| matches!(x, Event::ToolProgress { id: pid, .. } if pid == id))
            .map(|i| i + floor),
        _ => None,
    };
    if let Some(idx) = replace_idx {
        batch[idx] = e;
    } else {
        batch.push(e);
    }
}

fn desktop_models(models: &[crate::api::ModelInfo]) -> Vec<Value> {
    models
        .iter()
        .map(|m| {
            let mut model = json!(m);
            model["helper_reader"] = json!(agent::helper_reader(m));
            model["helper_cli"] = json!(crate::subscriptions::uses_cli(&m.id));
            model
        })
        .collect()
}

pub(crate) fn desktop_event(event: &Event, collaboration: bool, collaboration_rounds: bool, collaboration_team: bool) -> Value {
    if let Event::Refreshed { models, .. } = event {
        let mut value = json!(event);
        value["Refreshed"]["models"] = json!(desktop_models(models));
        return value;
    }
    if let Event::State(_) = event {
        let mut state = json!(event);
        state["State"]["collaboration"] = json!(collaboration);
        state["State"]["collaboration_rounds"] = json!(collaboration_rounds);
        state["State"]["collaboration_team"] = json!(collaboration_team);
        return state;
    }
    if let Event::ToolProgress { id, text } = event
        && id.starts_with("collaboration/")
        && let Ok(payload) = serde_json::from_str::<Value>(text)
        && payload["run"].as_str().is_some_and(|run| id.starts_with(&format!("collaboration/{run}/")))
    {
        return json!({"Collaboration": payload});
    }
    json!(event)
}

/// Commands that the Desktop WebView page is permitted to send directly via `{ t: "cmd", cmd: ... }`.
/// Internal / privileged commands (`Settings`, `Wake`, `Unproven`, `Reload*`, `McpLogin/Logout`) are
/// handled only through dedicated validated IPC messages.
pub(crate) fn desktop_cmd_allowed(c: &Command) -> bool {
    matches!(
        c,
        Command::Submit(_)
            | Command::Goal(_)
            | Command::GoalStart { .. }
            | Command::GoalResume
            | Command::GoalDrop
            | Command::RepeatSet { .. }
            | Command::RepeatStop
            | Command::Clear
            | Command::Compact
            | Command::CompactWith(_)
            | Command::ShowSummary
            | Command::UnloadLocal
            | Command::Rename(_)
            | Command::Rewind(_)
            | Command::Redo
            | Command::DeleteMessage { .. }
            | Command::EditMessage { .. }
            | Command::Export(_)
            | Command::Fork { .. }
            | Command::RunShellInline(_)
            | Command::LspStatus
            | Command::Rules(_)
            | Command::SearchSessions(_)
            | Command::Stats(_)
            | Command::Init
            | Command::Instructions
            | Command::Diff(_)
            | Command::Undo(_)
            | Command::Check(_)
            | Command::Jobs(_)
            | Command::Timers(_)
            | Command::Deploy { .. }
            | Command::Sites(_)
            | Command::Race { .. }
            | Command::Collaborate(_)
            | Command::CollabControl { .. }
            | Command::Update
            | Command::Refresh
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn collaboration_window_accepts_typed_commands_and_translates_progress() {
        let command: Command = serde_json::from_value(json!({"Collaborate":{
            "text":"Check the example", "lead":{"model":"lead","effort":"high"},
            "members":[{"model":"review","effort":null,"assignment":"Reviewer."}],
            "strategy":"review","parallel_edits":false,"concurrency":3,"minutes":15,"budget_usd":null,
            "share_workspace":true,"share_history":false
        }})).unwrap();
        assert!(desktop_cmd_allowed(&command) && agent::starts_work(&command));
        assert!(desktop_cmd_allowed(&Command::CollabControl{run:"r".into(),member:Some(1)}));
        let ev = Event::ToolProgress {id:"collaboration/r/1/working".into(),text:json!({"run":"r","member":1,"stage":"working"}).to_string()};
        assert_eq!(desktop_event(&ev,true,true,true)["Collaboration"]["stage"],"working");
        let ordinary=Event::ToolProgress{id:"t1".into(),text:"Working".into()};
        assert_eq!(desktop_event(&ordinary,true,true,true), json!(ordinary));
    }

    #[test]
    fn collaboration_team_capability_is_independent_of_round_support() {
        let state = Event::State(serde_json::from_value(json!({"model":"lead","mode":"ask"})).unwrap());
        for supported in [false, true] {
            let event = desktop_event(&state, true, true, supported);
            assert_eq!(event["State"]["collaboration_rounds"], true);
            assert_eq!(event["State"]["collaboration_team"], supported);
        }
    }

    #[test]
    fn the_window_serves_only_its_own_pages_and_listens_only_to_them() {
        assert_eq!(asset("/index.html").status(), 200);
        assert_eq!(asset("/").status(), 200);
        assert_eq!(asset("/app.css").headers()["Content-Type"], "text/css; charset=utf-8");
        assert_eq!(asset("/app.js").status(), 200);
        assert_eq!(asset("/first.js").status(), 200);
        assert_eq!(asset("/../settings.json").status(), 404);
        assert_eq!(asset("/anything-else").status(), 404);
        assert!(is_own_page("http://lscode.localhost/index.html") && is_own_page("lscode://localhost/index.html") && is_own_page("http://lscode.localhost"));
        for other in ["https://example.com/", "http://lscode.localhost.evil.com/", "http://evil.com/lscode.localhost/", "file:///C:/x.html", "http://lscode.localhostx/"] {
            assert!(!is_own_page(other), "{other}");
        }
    }

    #[test]
    fn the_pages_load_nothing_from_outside_and_run_no_inline_script() {
        assert!(INDEX.contains("default-src 'none'") && INDEX.contains("script-src 'self'"));
        // No script written into the page itself, no handlers in attributes, nothing fetched from the web.
        assert!(!INDEX.contains("<script>") && !INDEX.contains(" onclick=") && !INDEX.contains("http://") && !INDEX.contains("https://"));
        assert!(!STYLE.contains("url(") && !STYLE.contains("@import"));
        for script in [FIRST, SCRIPT, MORE, PROJECTS, LOOK, STEPS, THEME, CREW, CHANNELS, MARKETPLACE, STUDIO, COLLABORATION, MEDIA] {
            assert!(!script.contains("fetch(") && !script.contains("XMLHttpRequest") && !script.contains("eval(") && !script.contains("innerHTML = m."));
        }
        assert_eq!(asset("/more.js").status(), 200);
        assert_eq!(asset("/channels.js").status(), 200);
        assert_eq!(asset("/channels.css").status(), 200);
        assert_eq!(asset("/marketplace.js").status(), 200);
        assert_eq!(asset("/marketplace.css").status(), 200);
        assert_eq!(asset("/studio.js").status(), 200);
        assert_eq!(asset("/studio.css").status(), 200);
        assert_eq!(asset("/collaboration.js").status(), 200);
        assert_eq!(asset("/collaboration.css").status(), 200);
        assert_eq!(asset("/media.js").status(), 200);
        assert_eq!(asset("/media.css").status(), 200);
    }

    /// The elements the conversation is inside of, each by every name a style sheet can use for it: `main`, `#main`, `.loading`.
    fn around_the_conversation() -> HashSet<String> {
        let (before, _) = INDEX.split_once("<div id=\"feed\"").expect("the conversation's own element");
        let mut open: Vec<&str> = Vec::new();
        for tag in before.split('<').skip(1).filter_map(|t| t.split('>').next()) {
            let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or_default();
            if tag.starts_with('/') {
                while open.pop().is_some_and(|t| t.split_whitespace().next() != Some(name)) {}
            } else if !(tag.starts_with('!') || tag.ends_with('/') || matches!(name, "meta" | "link" | "input" | "img" | "br" | "hr")) {
                open.push(tag);
            }
        }
        let mut names: HashSet<String> = [":root", "*"].map(String::from).into();
        for tag in open {
            names.insert(tag.split_whitespace().next().unwrap().to_string());
            let value = |attr: &str| tag.split_once(&format!(" {attr}=\"")).and_then(|(_, rest)| rest.split('"').next()).unwrap_or_default();
            names.extend(value("id").split_whitespace().map(|id| format!("#{id}")));
            names.extend(value("class").split_whitespace().map(|c| format!(".{c}")));
        }
        names
    }

    #[test]
    fn no_style_rule_asks_what_the_whole_conversation_holds() {
        // `#main:has(...)` is a question about everything inside #main. The page's engine asks it again, and works out
        // the style of all of it again, each time something is put anywhere inside: in a long conversation that was
        // two thousand elements for every few words of an answer. A class that the script sets says the same for free.
        let around = around_the_conversation();
        for name in ["html", "body", "#app", "#shell", "main", "#main", "#scroll"] {
            assert!(around.contains(name), "{name} is around the conversation: {around:?}");
        }
        assert!(!around.contains("#side") && !around.contains("#composer") && !around.contains("aside"), "{around:?}");
        let mut looked_at = 0;
        for (file, sheet) in [("app", STYLE), ("look", LOOK_STYLE), ("steps", STEPS_STYLE), ("theme", THEME_STYLE), ("crew", CREW_STYLE), ("channels", CHANNELS_STYLE), ("marketplace", MARKETPLACE_STYLE), ("finish", FINISH_STYLE), ("side", SIDE_STYLE), ("studio", STUDIO_STYLE), ("collaboration", COLLABORATION_STYLE), ("media", MEDIA_STYLE), ("voice", VOICE_STYLE)] {
            // Without what is written for people.
            let rules: String = sheet.split("/*").enumerate().map(|(i, part)| if i == 0 { part } else { part.split_once("*/").map_or("", |(_, rest)| rest) }).collect();
            for (at, _) in rules.match_indices(":has(") {
                looked_at += 1;
                // The element it is asked of: what stands before it, back to a space or another sign between elements.
                let mut depth = 0;
                let from = rules[..at].char_indices().rev().find(|(_, c)| {
                    match c {
                        ')' => depth += 1,
                        '(' if depth > 0 => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && matches!(c, ' ' | '\n' | '\r' | '\t' | ',' | '{' | '}' | '>' | '+' | '~' | '(')
                });
                let asked_of = &rules[from.map_or(0, |(i, c)| i + c.len_utf8())..at];
                let mut names: Vec<String> = Vec::new();
                for c in asked_of.chars() {
                    if matches!(c, '#' | '.' | ':' | '[') || names.is_empty() {
                        names.push(String::new());
                    }
                    names.last_mut().unwrap().push(c);
                }
                assert!(!names.is_empty() && !names.iter().any(|n| around.contains(n)), "{file}.css: {asked_of}:has(...) goes through the whole conversation again whenever a line is added to it. Set a class on it from the script instead");
            }
        }
        assert!(looked_at > 5, "the rules are not found any more");
    }

    #[test]
    fn what_the_voice_window_is_told_before_it_is_made_is_kept_for_it() {
        let mut told = Vec::new();
        for msg in [json!({ "t": "voice_init", "ws_url": "first" }), json!({ "t": "voice_changed", "voice": "Puck" }), json!({ "t": "voice_init", "ws_url": "second" }), json!({ "t": "voice_start" })] {
            keep_for_voice(&mut told, msg.to_string());
        }
        // The newest of each kind, in the order they were said: how to reach the voice comes before the call.
        let kept: Vec<Value> = told.iter().map(|(_, text)| serde_json::from_str(text).unwrap()).collect();
        assert_eq!(kept, [json!({ "t": "voice_changed", "voice": "Puck" }), json!({ "t": "voice_init", "ws_url": "second" }), json!({ "t": "voice_start" })]);
        // Said over and over while no window is made, it does not pile up.
        for n in 0..100 {
            keep_for_voice(&mut told, json!({ "t": "voice_changed", "voice": n }).to_string());
        }
        assert_eq!(told.len(), 3);
    }

    #[test]
    fn a_crew_robot_card_holds_no_button_inside_a_button() {
        // WAI-ARIA 1.2: a button's children are presentational, so the floor card must not be a button that holds the
        // quick controls. It is a group named after the robot, its open action is the real button on the name, and
        // the quick controls are a named group that comes after it in the Tab order.
        let card = CREW
            .split("const b = el(\"div\", `robot c${cIdx}`);")
            .nth(1)
            .and_then(|rest| rest.split("robots.append(b);").next())
            .expect("the floor card is built in crew.js");
        assert!(!card.contains("\"role\", \"button\"") && !card.contains("tabIndex"), "the card itself is not a button");
        assert!(card.contains("b.setAttribute(\"role\", \"group\");") && card.contains("b.setAttribute(\"aria-label\", r.name);"));
        let open = card.find("<button type=\"button\" class=\"name\"></button>").expect("the card opens from a real button");
        let quick = card.find("<div class=\"r-quick\" role=\"group\" aria-label=\"Quick controls\">").expect("the quick controls are a named group");
        assert!(open < quick, "Tab reaches the robot's own button before its quick controls");
        assert!(CREW_STYLE.contains(".robot > .name::after"), "the button is stretched over the whole card");
        assert!(CREW_STYLE.contains(".robot:has(> .name:focus-visible)"), "the keyboard ring still frames the whole card");
    }

    #[test]
    fn an_open_kanban_card_keeps_its_height_and_its_column_scrolls() {
        // CSS Grid 1 §6.6: a grid item whose overflow is not visible has an automatic minimum size of 0, so as grid
        // rows the open card (overflow: hidden, for its rounded corners) was squashed into the 460px column and its
        // Approve, Decline, Move, Edit and Remove were cut off. The cards are a flex column now and never shrink, and
        // the column scrolls them.
        let rule = |selector: &str| {
            CREW_STYLE
                .lines()
                .find(|l| l.starts_with(&format!("{selector} {{")))
                .unwrap_or_else(|| panic!("crew.css has a {selector} rule"))
        };
        let cards = rule(".k-cards");
        assert!(cards.contains("display: flex;") && cards.contains("flex-direction: column;") && !cards.contains("display: grid"), "the cards are a flex column, not grid rows");
        assert!(cards.contains("min-height: 0;") && cards.contains("overflow-y: auto;"), "the column scrolls its cards");
        let card = rule(".k-card");
        assert!(card.contains("flex: none;"), "a card is never squashed below its own height");
        assert!(card.contains("overflow: hidden;") && card.contains("border-radius: 8px;"), "the rounded corners still clip");
        assert!(rule(".k-head").contains("flex: none;") && rule(".k-col").contains("max-height: 460px;"), "the header keeps its height and the column its limit");
        // Nothing in an open card grows sideways past its narrow column, where the card would clip it.
        assert!(CREW_STYLE.contains(".k-card .more, .k-card .item-edit-box { grid-template-columns: minmax(0, 1fr);"));
        assert!(CREW_STYLE.contains(".k-card .row-acts .field { flex: 1 1 100%; min-width: 0; }"));
        assert!(CREW_STYLE.contains(".k-card .move-wrap { max-width: 100%; }"));
        // A redraw keeps each column where the user scrolled it, and a card just opened is brought into view inside
        // its own column.
        assert!(CREW.contains("body.dataset.stage = st.name;") && CREW.contains("k.scrollTop = colTops.get(k.dataset.stage) || 0;"));
        assert!(CREW.contains("const opened = justOpened != null ? items.querySelector(\".k-card.open\") : null;"));
    }

    #[test]
    fn a_working_conversation_row_keeps_its_height_when_the_list_scrolls() {
        // CSS Grid 1 §6.6: the list of conversations is a scrolling grid, and a row that is a scroll container
        // (overflow: hidden, to hold the running light) has an automatic minimum height of 0, so once the list scrolled
        // every Working and Needs you row was squashed to 2px and its button cut away. `overflow: clip` holds the light
        // in without making the row a scroll container.
        let rule = |selector: &str| {
            SIDE_STYLE
                .lines()
                .find(|l| l.starts_with(&format!("{selector} {{")))
                .unwrap_or_else(|| panic!("side.css has a {selector} rule"))
        };
        let live = rule("#sessions .session.row.live");
        assert!(live.contains("overflow: clip;") && !live.contains("hidden"), "a live row clips without becoming a scroll container");
        // WCAG 2.4.7: while the keyboard ring is on the row's button the clip gives way, so the whole ring shows.
        assert!(rule("#sessions .session.row.live:has(> .open:focus-visible)").contains("overflow-clip-margin: 4px;"));
        // A live row being deleted still folds away to nothing: projects.js animates its height down to 0.
        assert!(rule("#sessions .session.row.live.going").contains("overflow: hidden;"));
        assert!(rule("#sessions .session.row.going").contains("overflow: hidden;") && PROJECTS.contains("n.classList.add(\"going\");"));
        // The running light is still there, and the list is still the one that scrolls.
        assert!(SIDE_STYLE.contains("#sessions .session.row.live::after {") && SIDE_STYLE.contains("@keyframes side-run"));
        assert!(STYLE.lines().any(|l| l.starts_with(".sessions {") && l.contains("display: grid;") && l.contains("overflow-y: auto;")));
    }

    #[test]
    fn the_crew_board_keeps_focus_when_its_items_are_drawn_again() {
        // WCAG 2.1 SC 2.4.3 and 3.2.2, WAI-ARIA APG Disclosure: opening an item, or any robot's update to the board,
        // emptied the list (`items.textContent = ""`) and made every item again, so the button under the user's focus
        // was taken away and focus fell to <body>. The items are keyed by their number and patched in place now: the
        // button stays, aria-expanded changes on it, and only another view or another crew starts the list over.
        let draw = CREW
            .split("function drawItems(c, force, want) {")
            .nth(1)
            .and_then(|rest| rest.split("// Feed robot filter pills").next())
            .expect("crew.js draws the board's items in drawItems");
        assert_eq!(draw.matches("items.textContent = \"\";").count(), 1, "the list is emptied in one place only");
        assert!(draw.contains("if (items.dataset.mode !== mode || items.dataset.crew !== c.id) {\n      items.textContent = \"\";"), "and only for another view or crew");
        assert!(!draw.contains("tools.textContent = \"\""), "the List and Kanban buttons are patched, not made again");
        assert!(draw.contains("const was = itemsFocus(items);") && draw.contains("itemsRefocus(items, was)"), "focus is found again if its control went away");
        let row = CREW
            .split("function itemRow(have, c, i, waits, kanban, justOpened) {")
            .nth(1)
            .and_then(|rest| rest.split("function kanbanCol(st) {").next())
            .expect("crew.js draws one item in itemRow");
        assert!(row.contains("let row = have.get(String(i.n));") && row.contains("row.dataset.n = String(i.n);"), "an item is made once, keyed by its number");
        assert!(row.contains("b.setAttribute(\"aria-expanded\", String(open));"), "aria-expanded changes on the live button");
        let lay = CREW
            .split("function syncChildren(parent, wanted) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("crew.js lays the items out in syncChildren");
        assert!(lay.contains("if (wanted[k] === ref) ref = ref.nextElementSibling;"), "an item already in its place is not moved");
        assert!(lay.contains("n.contains(focus)"), "the item that holds focus is never moved; the others move around it");
        // A change that comes while the user types waits for them and is drawn when focus leaves the field; their own
        // Save, Cancel or Esc in the editor closes it at once, with focus back on Edit.
        assert!(draw.contains("Crew.itemsLate = itemsSig !== Crew.lastItems && typingInItems && !force;"));
        assert!(CREW.contains("addEventListener(\"focusout\", () => {\n      if (Crew.itemsLate)"));
        assert!(CREW.contains("drawItems(current(), true, { n, sel: '[data-act=\"edit\"]' });"));
        assert!(CREW.contains("closeItemEdit(Crew.editingItem);"), "Esc in the editor closes the editor, not the page");
    }

    #[test]
    fn every_settings_field_is_named_by_the_words_shown_with_it() {
        // WCAG 2.1 SC 4.1.2 and 1.3.1: a placeholder ("no limit", "100") is not a name and a <select> has none, so the
        // Settings rows name their fields by the title shown beside them and describe them by the words under it.
        let helper = SCRIPT
            .split("function nameRowFields(title, about, ...controls) {")
            .nth(1)
            .and_then(|rest| rest.split("function settingsSig()").next())
            .expect("app.js names Settings fields in one place");
        assert!(helper.contains("\"input, select, textarea\""), "inputs, selects and text boxes are all named");
        assert!(helper.contains("f.setAttribute(\"aria-labelledby\", title.id);") && helper.contains("f.setAttribute(\"aria-describedby\", about.id);"));
        assert!(helper.contains("f.hasAttribute(\"aria-label\")") && helper.contains("f.hasAttribute(\"aria-labelledby\")"), "a field that already has a name keeps it");
        let row = SCRIPT
            .split("const row = (g, name, about, control) => {")
            .nth(1)
            .and_then(|rest| rest.split('\n').next())
            .expect("the General rows are built by row() in app.js");
        assert!(row.contains("nameRowFields(n, a, control);") && row.contains("control.setAttribute(\"aria-label\", name)"), "row() names its fields and still names its switch");
        let line = MORE
            .split("const line = (box, name, about, ...controls) => {")
            .nth(1)
            .and_then(|rest| rest.split('\n').next())
            .expect("the other Settings rows are built by line() in more.js");
        assert!(line.contains("nameRowFields(n, a, ...controls);") && line.contains("k.setAttribute(\"aria-label\", name)"), "line() names its fields and still names its switches");
        // Fields outside a row: the two hook boxes by the headings above them, the recommended-model filter by what it does.
        assert!(MORE.contains("nameRowFields(aTitle, null, a); nameRowFields(fTitle, null, f);"));
        assert!(MORE.contains("find.setAttribute(\"aria-label\", \"Filter recommended models\");"));
    }

    #[test]
    fn the_own_provider_key_forms_say_where_the_key_really_goes() {
        // NN/g heuristics #2 and #4: providers::add() saves a key in the system keychain only (save_key) and sends
        // it to that provider's address. The forms said "and on your LessStrict account", shown to guests too, which
        // the intro of the same page, the TUI forms and the Share with Team consent dialog all contradict.
        let form = MORE
            .split("function providerForm(p, had) {")
            .nth(1)
            .and_then(|rest| rest.split("\nfunction ").next())
            .expect("more.js builds the provider key forms in providerForm()");
        assert!(!MORE.contains("on your LessStrict account"), "no key form claims the key is kept on the account");
        assert!(form.contains("\"Leave blank to keep the saved key while the Base URL stays the same. Stored in your system keychain and sent only to this server.\""), "changing a custom provider's key");
        assert!(form.contains("\"Stored in your system keychain and sent only to this server.\""), "adding a custom provider");
        assert!(form.contains("`Leave blank to keep the saved key. Stored in your system keychain and sent only to ${p.name}.`"), "changing a known provider's key");
        assert!(form.contains("`Stored in your system keychain and sent only to ${p.name}.`"), "connecting a known provider");
        // The consent dialog stays the one place that says a key goes to LessStrict, and only once the user shares it.
        assert!(MORE.contains("function openTeamShareConsentDialog("), "the Share with Team consent dialog is kept");
    }

    #[test]
    fn the_file_viewer_holds_the_keyboard_like_the_other_dialogs() {
        // WAI-ARIA APG Dialog (Modal); WCAG 2.1 SC 2.1.1, 2.4.3; WCAG 2.2 SC 2.4.11: the file viewer is an aria-modal
        // dialog, but media.js makes it after theme.js had listed the layers that hold the keyboard. Focus stayed on the
        // covered button that opened it, Tab went through the controls behind it, and Esc dropped focus on <body>.
        let layers = THEME
            .split("// ---------- Settings, a dialog, the command list and the file viewer hold the keyboard")
            .nth(1)
            .expect("theme.js keeps the layers that hold the keyboard");
        assert!(layers.contains("window.registerFocusLayer = (node, pick) => {") && layers.contains("window.syncFocusLayers = sync;"), "a layer made later joins them and can move the keyboard at once");
        assert!(layers.contains("for (const id of [\"side\", \"main\", \"inspector\"]) if ($(id)) $(id).inert = any;"), "the inspector beside the conversation is shut out too");
        assert!(layers.contains("l.el.inert = open.indexOf(true, i + 1) > -1;"), "every layer under the top one is inert");
        let sync = layers
            .split("const sync = () => {")
            .nth(1)
            .and_then(|rest| rest.split("const watch = new MutationObserver(sync);").next())
            .expect("theme.js moves the keyboard in sync()");
        assert!(sync.contains("back = now && now !== document.body && !inLayer(now) ? now : outside;"), "it remembers what opened the top layer");
        let inert = sync.find("$(id).inert = any;").expect("sync() sets inert");
        let restore = sync.find("if (lost && to.offsetParent !== null) to.focus({ preventScroll: true });").expect("sync() gives focus back");
        assert!(inert < restore, "inert comes off before focus goes back: nothing inside an inert part can take focus");
        assert!(THEME.contains("|| ($(\"media-lightbox\") && !$(\"media-lightbox\").hidden)) return;"), "voice typing never starts behind the viewer");
        // The viewer joins on top, with Close as the control the keyboard starts on, and moves the keyboard as it opens
        // and as it closes.
        assert!(MEDIA.contains("window.registerFocusLayer(overlay, () => closeBtn);"));
        assert_eq!(MEDIA.matches("if (window.syncFocusLayers) window.syncFocusLayers();").count(), 2, "once on open, once on close");
        // Tab and Shift+Tab go round inside it through two stops at its edges, which leave the controls of a video, an
        // audio player or a PDF their own Tab order; the stops are out of sight but still focusable.
        assert!(MEDIA.contains("overlay.append(edge(-1), sheet, edge(1));") && MEDIA.contains("stop.tabIndex = 0;") && MEDIA.contains("stop.setAttribute(\"aria-hidden\", \"true\");"));
        let stop = MEDIA_STYLE.lines().find(|l| l.starts_with(".mlb-trap {")).expect("media.css hides the two stops");
        assert!(stop.contains("position: absolute;") && stop.contains("opacity: 0;") && !stop.contains("display: none") && !stop.contains("visibility: hidden"));
        assert!(MEDIA_STYLE.contains(".mlb-stage > :focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }"), "focus on the video or a scrolled stage is drawn where the stage does not clip it");
        // A click on the backdrop still closes it, without the click taking focus off what the viewer hands it back to.
        let backdrop = MEDIA
            .split("overlay.addEventListener(\"mousedown\", (e) => {")
            .nth(1)
            .and_then(|rest| rest.split("});").next())
            .expect("a click on the backdrop closes the viewer");
        assert!(backdrop.find("e.preventDefault();").zip(backdrop.find("closeLightbox();")).is_some_and(|(kept, closed)| kept < closed));
        // It has the keys before anything under it: Esc closes the viewer (and never reaches the double Esc that stops a
        // task), and Ctrl+K does not open the command list underneath it.
        let keys = MEDIA
            .split("window.addEventListener(\"keydown\", (e) => {\n    if (!lightbox || lightbox.overlay.hidden) return;")
            .nth(1)
            .and_then(|rest| rest.split("}, true);").next())
            .expect("media.js takes the keys first while the viewer is open");
        assert!(keys.contains("if (e.key === \"Escape\") {") && keys.contains("e.stopPropagation();\n      closeLightbox();"));
        assert!(keys.contains("e.key.toLowerCase() === \"k\""));
    }

    #[test]
    fn the_sign_in_card_holds_the_keyboard_like_the_other_dialogs() {
        // WAI-ARIA APG Dialog (Modal); WCAG 2.1 SC 2.1.1, 2.4.3, 4.1.2, 4.1.3; WCAG 2.2 SC 2.4.11. Opened from inside LS Code
        // (the Welcome "LessStrict Cloud" card, Ctrl+K, Settings, the account menu, the model menu) the sign-in card covered
        // the window but was no dialog: focus stayed on the covered card that opened it, Tab went through 11 controls behind
        // it before reaching its only button, and a prompt could be typed and sent behind it (or a waiting "Make this
        // change?" answered with Y).
        let card = INDEX
            .split("<section id=\"signin\"")
            .nth(1)
            .and_then(|rest| rest.split("</section>").next())
            .expect("index.html has the sign-in card");
        assert!(card.starts_with(" class=\"center-screen signin-overlay\" role=\"dialog\" aria-modal=\"true\" aria-labelledby=\"signin-title\" aria-describedby=\"signin-about\" hidden>"), "a named modal dialog");
        assert!(card.contains("<div id=\"signin-code\" class=\"code-box\" role=\"status\" aria-live=\"polite\" aria-atomic=\"true\" hidden>"), "the code to confirm is announced");
        assert!(card.contains("<i class=\"dot\" aria-hidden=\"true\"></i>"));
        assert!(card.contains("<p id=\"signin-error\" class=\"error-text\" role=\"alert\" hidden></p>"), "so is what went wrong");
        for id in ["signin-go", "signin-noproxy", "signin-skip"] {
            let button = card.split(&format!("<button id=\"{id}\"")).nth(1).and_then(|rest| rest.split('>').next()).expect("the card keeps its three buttons");
            assert!(button.contains("type=\"button\""), "{id} is a plain button");
        }
        // theme.js: it is one of the layers that hold the keyboard, above the command list as it is drawn (z-index 90 > 80),
        // and the keyboard starts on a control that can be seen ("Sign in with browser" is hidden while the code is awaited).
        let layers = THEME
            .split("const layers = [")
            .nth(1)
            .and_then(|rest| rest.split("];").next())
            .expect("theme.js lists the layers");
        let order = layers.find("{ el: palette, pick: field },").zip(layers.find("{ el: $(\"signin\"), pick: field },"));
        assert!(order.is_some_and(|(list, card)| list < card), "the card is listed above the command list");
        assert!(THEME.contains("const shown = (n) => !n.disabled && n.getClientRects().length > 0;"));
        assert!(THEME.contains("const field = (t) => [...t.querySelectorAll(\"input:not([type=checkbox]), textarea, select\")].find(shown) || [...t.querySelectorAll(\"button\")].find(shown);"), "a hidden button is never picked");
        assert!(THEME.contains("if (!at || !top.el.contains(at) || at.getClientRects().length === 0) {"), "focus on a button the top layer just hid moves on");
        assert!(THEME.contains("|| !palette.hidden || !$(\"signin\").hidden ||"), "voice typing never starts behind the card");
        // app.js: after every change to the card the layers follow at once, so focus is never left on a hidden button or
        // on <body>, and #main is no longer inert when the message box takes focus after boot.
        assert!(SCRIPT.contains("function holdSignIn() { if (window.syncFocusLayers) window.syncFocusLayers(); }"));
        let open = SCRIPT
            .split("function openSignIn(startNow) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("app.js opens the card in openSignIn");
        assert!(open.trim_end().ends_with("holdSignIn();"), "focus goes into the card as it opens");
        for case in ["case \"signin\":", "case \"signin_done\":"] {
            let line = SCRIPT.split(case).nth(1).and_then(|rest| rest.split('\n').next()).expect("app.js takes the card's messages");
            assert!(line.ends_with("holdSignIn(); break;"), "{case}");
        }
        let failed = SCRIPT.split("case \"signin_error\": {").nth(1).and_then(|rest| rest.split("break;").next()).expect("app.js shows what went wrong");
        assert!(failed.trim_end().ends_with("holdSignIn();"));
        let boot = SCRIPT.split("case \"boot\": {").nth(1).and_then(|rest| rest.split("scheduleReveal();").next()).expect("app.js boots");
        assert!(boot.find("holdSignIn();").zip(boot.find("$(\"input\").focus();")).is_some_and(|(held, focus)| held < focus), "inert comes off #main before the message box takes focus");
        assert!(SCRIPT.contains("post({ t: \"signin\" }); holdSignIn(); });") && SCRIPT.matches("holdSignIn(); });").count() == 2, "pressing Sign in or Connect without the proxy hides the pressed button: focus moves on");
        assert!(SCRIPT.contains("$(\"signin-skip\").addEventListener(\"click\", closeSignIn);"));
        // It has the keys before anything else: app.js is the first script after first.js, which listens to no key, and this
        // is app.js's first listener on the window, capturing.
        let scripts: Vec<&str> = INDEX.split("<script src=\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
        assert_eq!(scripts.first().copied(), Some("first.js"));
        assert_eq!(scripts.get(1).copied(), Some("app.js"), "app.js is the first script after first.js");
        assert!(!FIRST.contains("keydown"));
        let guard = "window.addEventListener(\"keydown\", (e) => {\n  if ($(\"signin\").hidden || ($(\"media-lightbox\") && !$(\"media-lightbox\").hidden)) return;";
        assert_eq!(SCRIPT.find("window.addEventListener(\"keydown\""), SCRIPT.find(guard), "the card's listener is app.js's first on the window");
        let keys = SCRIPT
            .split(guard)
            .nth(1)
            .and_then(|rest| rest.split("}, true);").next())
            .expect("app.js gives the card the keys first");
        assert!(keys.trim_start().starts_with("e.stopImmediatePropagation();"), "nothing behind the card gets a key");
        assert!(keys.contains("if (e.key === \"Tab\") {\n    e.preventDefault();\n    const all = signinControls();"), "Tab goes round the card's buttons");
        assert!(keys.contains("% all.length];"));
        // Esc closes it once LS Code is running, and does nothing on the first screen, where the card is the way in.
        assert!(keys.contains("} else if (e.key === \"Escape\") {\n    e.preventDefault();\n    if (S.boot && (S.boot.ready || S.boot.signedIn)) closeSignIn();"));
        assert!(SCRIPT.contains("function closeSignIn() { $(\"signin\").hidden = true; post({ t: \"signin_cancel\" }); holdSignIn(); }"));
        assert!(!SCRIPT.contains("if (!$(\"signin\").hidden && S.boot"), "Esc for the card is taken in one place");
        // The wording of the optional sign-in stays (INTENTIONAL-FEATURES, "No Account Required / Guest & Local Mode").
        for words in ["Continue without an account", "Cancel — stay in local mode", "Try again", "Connect without the proxy", "Continue in local mode"] {
            assert!(INDEX.contains(words) || SCRIPT.contains(words), "{words}");
        }
    }

    #[test]
    fn a_mistyped_max_rounds_never_starts_an_unlimited_repeat() {
        // HTML Living Standard, <input type="number">: a value that does not parse ("5-", "1e", "--5") is reported as ""
        // with validity.badInput, so the Repeat prompt dialog read a typo as blank and posted RepeatSet { max_runs: null,
        // start_now: true }: an unlimited auto-resend loop that started at once. Max rounds is a text field now, and
        // readRepeatMax accepts exactly what the TUI accepts (src/tui/mod.rs start_repeat_form: u32 from_str, 1..=1000).
        let dialog = MORE
            .split("window.openRepeatDialog = function () {")
            .nth(1)
            .and_then(|rest| rest.split("\n};\n").next())
            .expect("more.js builds the Repeat prompt dialog");
        let pattern = MORE
            .split("const REPEAT_MAX_DIGITS = /")
            .nth(1)
            .and_then(|rest| rest.split("/;\n").next())
            .expect("more.js checks the digits of Max rounds with one pattern");
        let digits = regex::Regex::new(pattern).expect("the pattern reads the same in JS and in Rust");
        let read = MORE
            .split("function readRepeatMax(raw) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("more.js reads Max rounds in readRepeatMax");
        assert!(read.contains("if (!s) return { ok: true, value: null };"), "blank is unlimited");
        assert!(read.contains("if (!REPEAT_MAX_DIGITS.test(s)) return { ok: false, value: null };"));
        assert!(read.contains("const n = Number(s);\n  return n >= 1 && n <= 1000 ? { ok: true, value: n } : { ok: false, value: null };"));
        // readRepeatMax step by step (Number() of a string of digits is its decimal value) against the TUI's rule.
        let window = |raw: &str| -> Result<Option<u32>, ()> {
            let s = raw.trim();
            if s.is_empty() {
                return Ok(None);
            }
            if !digits.is_match(s) {
                return Err(());
            }
            let n: f64 = s.parse().map_err(|_| ())?;
            if (1.0..=1000.0).contains(&n) { Ok(Some(n as u32)) } else { Err(()) }
        };
        let tui = |raw: &str| -> Result<Option<u32>, ()> {
            match raw.trim() {
                "" => Ok(None),
                s => match s.parse::<u32>() {
                    Ok(n) if (1..=1000).contains(&n) => Ok(Some(n)),
                    _ => Err(()),
                },
            }
        };
        for raw in [
            "", "   ", "5", " 7 ", "+5", "05", "1", "1000", "1001", "0", "-0", "-5", "+", "5-", "1e", "--5", "1e2", "1.5", "1.0", "0x10", "1_000", "1,000",
            "Infinity", "NaN", "\u{663}", "\u{ff15}", "99999999999999999999",
        ] {
            assert_eq!(window(raw), tui(raw), "{raw:?}");
        }
        for typo in ["5-", "1e", "--5", "1e2", "1.5", "0", "1001"] {
            assert_eq!(window(typo), Err(()), "{typo:?} is an error, never unlimited");
        }
        // The field is plain text with the number keypad, and nothing is posted while a field is wrong.
        assert!(!dialog.contains("maxInput.type = \"number\""));
        assert!(dialog.contains("maxInput.type = \"text\";") && dialog.contains("maxInput.inputMode = \"numeric\";"));
        let submit = dialog
            .split("const submitRepeat = () => {")
            .nth(1)
            .and_then(|rest| rest.split("\n  };\n").next())
            .expect("the dialog sends the repeat in submitRepeat");
        let refused = submit.find("if (!prompt || !max.ok) {").expect("a wrong field stops the dialog");
        let posted = submit.find("post({ t: \"cmd\", cmd: { RepeatSet: { prompt, max_runs: maxRuns, start_now: startNow } } });").expect("RepeatSet");
        assert!(refused < posted, "it is refused before anything is posted");
        assert!(submit.contains("const max = readRepeatMax(maxInput.value);") && submit.contains("const maxRuns = max.value;"));
        // WCAG 2.1 SC 3.3.1, 4.1.3: the error is written under the field, announced, marked on it and read with it.
        assert!(dialog.contains("field.setAttribute(\"aria-invalid\", \"true\");"));
        assert!(dialog.contains("field.setAttribute(\"aria-describedby\", hint ? `${err.id} ${hint}` : err.id);"));
        assert_eq!(dialog.matches(".setAttribute(\"role\", \"alert\");").count(), 2, "one for each field");
        // One Cancel: dialog() adds it to every dialog that has actions.
        assert!(!dialog.contains("[\"Cancel\""), "the dialog does not add a second Cancel");
        let helper = MORE
            .split("function dialog(title, build, actions) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("more.js has dialog()");
        assert!(helper.contains("el(\"button\", \"btn\", actions && actions.length ? \"Cancel\" : \"Close\")"));
        // WCAG 2.1 SC 1.3.1, 4.1.2: each field is named by the words shown above it; the hint is read with Max rounds.
        assert!(dialog.contains("promptLabel.htmlFor = \"repeat-prompt-input\";") && dialog.contains("ta.id = \"repeat-prompt-input\";"));
        assert!(dialog.contains("maxLabel.htmlFor = \"repeat-max-input\";") && dialog.contains("maxInput.id = \"repeat-max-input\";"));
        assert!(dialog.contains("maxInput.setAttribute(\"aria-describedby\", MAX_HINT);") && dialog.contains("maxHint.id = MAX_HINT;"));
        assert!(STUDIO_STYLE.contains(".repeat-max-wrap input[aria-invalid=\"true\"]") && STUDIO_STYLE.contains(".repeat-ta[aria-invalid=\"true\"]"));
        // What Repeat prompt can do stays (INTENTIONAL-FEATURES, "Unified Composer").
        for kept in [
            "\"Use last message\"",
            "\"Start round 1 immediately\"",
            "\"Turn off repeat\"",
            "\"Arm repeat\"",
            "\"Save changes\"",
            "\"Start repeating\"",
            "if ((e.ctrlKey || e.metaKey) && e.key === \"Enter\") { e.preventDefault(); submitRepeat(); }",
            "Kept.set(\"draft\", \"\");",
            "if (!rep && !busy) {",
        ] {
            assert!(dialog.contains(kept), "{kept}");
        }
    }

    #[test]
    fn a_mistyped_daily_limit_never_saves_a_crew_without_a_limit() {
        // HTML Living Standard, <input type="number">: "5-", "1e" and "--5" are reported as "" (badInput), and Chromium
        // drops the comma of "2,5" (giving 25). The Daily limit dialog sent Math.max(0, Number(value) || 0) and the crew
        // form Number(v) || 0, so a typo, "-5" or an emptied field was saved as 0, which is no limit at all. Both fields
        // are text with the decimal keypad now and parseDailyLimit refuses what is not an amount (WCAG 2.1 SC 3.3.1,
        // 3.3.3, 3.3.4): only 0, typed or from the Unlimited preset, takes the limit off.
        let pattern = CREW
            .split("const DAILY_LIMIT_FORMAT = /")
            .nth(1)
            .and_then(|rest| rest.split("/;\n").next())
            .expect("crew.js checks a daily limit with one pattern");
        let format = regex::Regex::new(pattern).expect("the pattern reads the same in JS and in Rust");
        let parse = CREW
            .split("function parseDailyLimit(raw) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("crew.js reads a daily limit in parseDailyLimit");
        let steps = [
            "const s = String(raw == null ? \"\" : raw).trim();",
            "if (!s) return { ok: false,",
            "if (s.includes(\",\")) return { ok: false,",
            "if (s.startsWith(\"-\")) return { ok: false,",
            "if (!DAILY_LIMIT_FORMAT.test(s)) return { ok: false,",
            "const v = Number(s);",
            "if (v > DAILY_LIMIT_MAX) return { ok: false,",
            "return { ok: true, value: v };",
        ];
        let at: Vec<usize> = steps.iter().map(|s| parse.find(s).unwrap_or_else(|| panic!("parseDailyLimit: {s}"))).collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "parseDailyLimit takes its steps in this order");
        assert!(CREW.contains("const DAILY_LIMIT_MAX = 10000;"), "the most the backend keeps (crew.rs: d.min(10_000.0))");
        // parseDailyLimit step by step (Number() of such a string is its decimal value).
        let window = |raw: &str| -> Result<f64, ()> {
            let s = raw.trim();
            if s.is_empty() || s.contains(',') || s.starts_with('-') || !format.is_match(s) {
                return Err(());
            }
            let v: f64 = s.parse().map_err(|_| ())?;
            if v.is_finite() && (0.0..=10_000.0).contains(&v) { Ok(v) } else { Err(()) }
        };
        for (raw, usd) in [("25", 25.0), ("2.50", 2.5), ("2.5", 2.5), ("25.5", 25.5), (" 10 ", 10.0), (".5", 0.5), ("0", 0.0), ("0.00", 0.0), ("007", 7.0), ("10000", 10_000.0)] {
            assert_eq!(window(raw), Ok(usd), "{raw:?}");
            // What is accepted is kept by the backend exactly as it is: finite, not negative, not over its top.
            assert!(usd.is_finite() && (0.0..=10_000.0).contains(&usd));
        }
        for typo in [
            "", "   ", "5-", "1e", "--5", "-5", "-0", "-0.5", "2,5", "1,000", "10001", "10000.01", "$25", "abc", "1.234", "1e2", "+5", "5.", "0x10", "1_000",
            "Infinity", "NaN", "\u{663}", "\u{ff15}", "99999999999999999999",
        ] {
            assert_eq!(window(typo), Err(()), "{typo:?} is an error, never no limit");
        }
        // The Daily limit dialog: a text field with the decimal keypad; a wrong amount keeps it open, says what is wrong
        // and sends nothing. The six presets stay.
        let editor = CREW
            .split("function openBudgetEditor(c) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("crew.js builds the Daily limit dialog in openBudgetEditor");
        assert!(editor.contains("input.type = \"text\";") && editor.contains("input.inputMode = \"decimal\";") && !editor.contains("input.type = \"number\""));
        assert!(!CREW.contains("Math.max(0, Number(input.value) || 0)") && !CREW.contains("(sp.daily_limit = Number(v) || 0)"), "nothing reads a wrong amount as 0");
        assert!(editor.contains("err.setAttribute(\"role\", \"alert\");") && editor.contains("flagCrewField(input, err, got.error, p.id);"));
        assert!(editor.contains("if (got.ok) sendDo(\"crew_pace\", { crew: c.id, daily_limit: got.value });"));
        assert!(editor.contains("\"primary\",\n      check,\n"), "Save limit is checked before the dialog closes");
        assert!(editor.contains("for (const v of [0, 5, 10, 25, 50, 100]) {") && editor.contains("v === 0 ? \"Unlimited\" : `$${v}/day`"));
        let actions = CREW
            .split("function renderModalActions(actions) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("crew.js draws a dialog's buttons in renderModalActions");
        let kept_open = actions.find("if (check && check() === false) return;").expect("a check can keep the dialog open");
        assert!(kept_open < actions.find("hideCrewModal();").unwrap(), "the check runs before the dialog is hidden");
        // WCAG 2.1 SC 3.3.1, 4.1.3: the error is marked on the field and read with it.
        let flag = CREW.split("function flagCrewField(field, err, text, hint) {").nth(1).and_then(|r| r.split("\n}\n").next()).expect("flagCrewField");
        assert!(flag.contains("field.setAttribute(\"aria-invalid\", \"true\");") && flag.contains("field.setAttribute(\"aria-describedby\", hint ? `${err.id} ${hint}` : err.id);"));
        // The crew form: the same field and the same check, before anything is sent.
        let form = CREW
            .split("function drawForm(box) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("crew.js draws the crew form in drawForm");
        assert!(form.contains("limitInput.type = \"text\";") && form.contains("limitInput.inputMode = \"decimal\";") && form.contains("limitLab.htmlFor = \"crew-limit-input\";"));
        assert!(form.contains("limitErr.setAttribute(\"role\", \"alert\");") && form.contains("\"0 = no limit\""));
        let refused = form.find("if (!limit.ok) {").expect("a wrong limit stops the form");
        let sent = form.find("sendDo(f.id ? \"crew_change\" : \"crew_create\", { crew: f.id, spec });").expect("the form sends the crew");
        assert!(form.find("const limit = parseDailyLimit(f.limitText);").unwrap() < refused && refused < sent, "it is refused before anything is sent");
        assert!(form.contains("sp.daily_limit = limit.value;"));
        // A crew without a limit says so on the floor, and the wrong field looks wrong in both themes.
        assert!(CREW.contains("const spendWords = c.daily_usd ? \"used today\" : \"used today · no limit\";"));
        assert!(CREW_STYLE.contains(".budget-err { color: var(--bad); }") && CREW_STYLE.contains(".budget-edit .field[aria-invalid=\"true\"], .crew-form .field[aria-invalid=\"true\"] { border-color: var(--bad); }"));
    }

    #[test]
    fn every_view_of_a_change_reads_the_diff_by_its_hunks() {
        // GNU diffutils, "Detailed Description of Unified Format": "--- name" and "+++ name" head a file only before its
        // first "@@" hunk, and inside a hunk the first character alone says what a line is. The views of a change left
        // out every line that began with "---" or "+++", so a removed "-- note" (written "--- note"), a removed "---"
        // fence or an added "++i;" vanished from "Make this change?", the step's card, its +/− count, the inspector's
        // diffs and a ```diff block. They all read the diff with readDiff now.
        let read = SCRIPT
            .split("function readDiff(text) {")
            .nth(1)
            .and_then(|rest| rest.split("\nfunction colourDiff(").next())
            .expect("app.js reads a diff in readDiff");
        assert!(read.contains("left = m ? [m[1] === undefined ? 1 : +m[1], m[2] === undefined ? 1 : +m[2]] : [Infinity, Infinity];"), "a hunk lasts as many lines as its heading counts");
        assert!(read.contains("} else if (left) {") && read.contains(r#"} else if (/^(---|\+\+\+)[ \t]/.test(line)) {"#), "a heading is read only outside a hunk");
        assert!(read.contains("if (left && left[0] <= 0 && left[1] <= 0) left = null;"), "a hunk ends when its lines have come");
        let colour = SCRIPT
            .split("function colourDiff(pre, text) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("app.js colours a diff in colourDiff");
        assert!(colour.contains("of readDiff(text)") && colour.contains("if (kind === \"file\") continue;"), "only the headings are left out");
        assert!(STEPS.contains("const kinds = readDiff(e.detail).map((d) => d.kind);"), "the +/− count of a step");
        assert!(LOOK.contains("return readDiff(raw).map("), "a ```diff block");
        assert_eq!(STUDIO.matches("of readDiff(diffText)) {").count(), 2, "the inspector's unified and side-by-side diffs");
        for (name, script) in [("app.js", SCRIPT), ("steps.js", STEPS), ("look.js", LOOK), ("studio.js", STUDIO)] {
            for stateless in ["startsWith(\"---\")", "startsWith(\"+++\")", "startsWith(\"--- \")", "startsWith(\"+++ \")"] {
                assert!(!script.contains(stateless), "{name} still tells a heading by its first characters alone: {stateless}");
            }
        }
    }

    #[test]
    fn the_floating_inspector_paints_above_the_composer_and_under_the_overlays() {
        // WCAG 2.2 SC 2.4.11, CSS Positioned Layout 3 (stacking contexts): media.css gives #composer z-index 20 so a PDF
        // or video in the feed never paints over the input bar, and #main makes no stacking context of its own. At 980px
        // and below, where the inspector floats over the conversation, its z-index 15 put it under the composer, which
        // hid the last 138px of the drawer: the end of a diff, the last files and the oldest checkpoint, at full scroll.
        fn rules<'a>(css: &'a str, selector: &str) -> Vec<&'a str> {
            let open = format!("{selector} {{");
            css.match_indices(&open)
                .map(|(at, _)| at)
                .filter(|&at| css[..at].rsplit('\n').next().is_some_and(|indent| indent.trim().is_empty()))
                .map(|at| {
                    let body = &css[at..];
                    &body[..=body.find('}').expect("the rule is closed")]
                })
                .collect()
        }
        fn z(css: &str, selector: &str) -> i32 {
            let rule = rules(css, selector).into_iter().find(|r| r.contains("z-index:")).unwrap_or_else(|| panic!("no {selector} rule sets a z-index"));
            let value = rule.split("z-index:").nth(1).unwrap().trim_start();
            value.chars().take_while(char::is_ascii_digit).collect::<String>().parse().expect("a whole number")
        }
        let narrow = STUDIO_STYLE
            .split("@media (max-width: 980px) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("studio.css floats the inspector at 980px and below");
        let floating = rules(narrow, ".inspector").into_iter().next().expect("the floating drawer has its own rule");
        assert!(floating.contains("position: fixed;") && floating.contains("width: min(440px, 92vw);"), "it still floats, as wide as before");
        assert!(floating.contains("max-width: 92vw;"), "the docked 56vw limit does not squeeze the floating drawer");
        let (scroll, composer, docked, drawer) = (z(MEDIA_STYLE, "#scroll"), z(MEDIA_STYLE, "#composer"), z(STUDIO_STYLE, ".inspector"), z(narrow, ".inspector"));
        assert!(scroll < composer, "a PDF or video in the feed still never paints over the input bar");
        assert!(docked < composer, "beside the conversation the drawer keeps its old place in the stack");
        assert!(drawer > composer, "the floating drawer paints above the composer");
        // Everything that is meant to cover it still does.
        for (css, selector) in [
            (LOOK_STYLE, ".settings"),
            (STUDIO_STYLE, ".find-bar"),
            (STYLE, "#side-veil"),
            (STYLE, "#side"),
            (STYLE, ".modal"),
            (LOOK_STYLE, ".palette"),
            (STUDIO_STYLE, ".acct-pop"),
            (STUDIO_STYLE, ".signin-overlay:not([hidden])"),
            (MEDIA_STYLE, ".media-lightbox"),
            (STUDIO_STYLE, ".drop-veil"),
            (STUDIO_STYLE, ".toast"),
        ] {
            assert!(z(css, selector) > drawer, "{selector} still covers the floating drawer");
        }
        // The composer's own lists are painted inside its layer: while one is open the composer comes back above the
        // drawer (under every overlay), and opening the drawer puts them away first, giving focus back to their button.
        let lifted = z(narrow, "#composer:has(.menu:not([hidden]), #slash:not([hidden]), #mention-pop:not([hidden]), #usage-pop:not([hidden]))");
        assert!(lifted > drawer && lifted < z(LOOK_STYLE, ".settings"), "an open list is never cut by the drawer");
        assert!(STUDIO.contains("if (window.matchMedia(\"(max-width: 980px)\").matches) closeCoveredPops();"), "the same width as the CSS");
        let close = STUDIO
            .split("function closeCoveredPops() {")
            .nth(1)
            .and_then(|rest| rest.split("\n  }\n").next())
            .expect("studio.js puts the composer's lists away in closeCoveredPops");
        for call in ["closeMenus();", "closeSlash();", "closeMention();", "$(\"usage-pop\").hidden = true;", "opener.focus({ preventScroll: true });"] {
            assert!(close.contains(call), "closeCoveredPops: {call}");
        }
    }

    #[test]
    fn an_esc_that_closes_a_popup_never_denies_a_permission_or_stops_the_task() {
        // WAI-ARIA APG Menu Button and Dialog (Esc closes the popup on top and nothing under it, focus back to its button);
        // WCAG 2.1 SC 3.2.2, 2.4.3. Esc = No on a waiting "Make this change?" and the two-press stop are kept (b78cbd6,
        // INTENTIONAL-FEATURES), but an Esc that only closed the More, +, folder, model or mode menu, the find box, the usage
        // popover, the account menu or the title editor also said No to the waiting permission, and two such presses
        // stopped the running task. Only an Esc that closed nothing reaches them now.
        let esc = SCRIPT
            .split("  if (e.key === \"Escape\") {\n    // One Esc closes the one thing on top")
            .nth(1)
            .and_then(|rest| rest.split("\n    return;\n  }").next())
            .expect("app.js keeps one Esc listener for what nothing else took");
        let at = |code: &str| esc.find(code).unwrap_or_else(|| panic!("app.js Esc: {code}"));
        let taken = at("if (e.defaultPrevented || e.isComposing) return;");
        let settings = at("if (!$(\"settings\").hidden) { e.preventDefault(); $(\"settings\").hidden = true; return; }");
        let popups = at("if (closeMenus(true) || (window.closeStudioPopups && window.closeStudioPopups())) { e.preventDefault(); return; }");
        let deny = at("if (S.permission) { e.preventDefault(); return decide(\"Deny\"); }");
        let stop = at("if (S.escArmed && Date.now() - S.escArmed < 1500) { S.escArmed = 0; stop(); } else { S.lastEsc = Date.now(); toast(\"Press Esc again to stop the task\", 1500); }");
        assert!(taken < settings && settings < popups && popups < deny && deny < stop, "what closed something ends the Esc before No and the stop");
        // The menus say whether one was showing, and with Esc focus inside one goes back to its button; a click still
        // closes them without moving focus.
        let menus = SCRIPT
            .split("function closeMenus(restoreFocus = false) {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("app.js closes the menus in closeMenus");
        assert!(menus.contains("if (m.getClientRects().length) closed = true;") && menus.trim_end().ends_with("return closed;"));
        assert!(menus.contains("if (restoreFocus && m.contains(document.activeElement)) opener = m.parentElement && m.parentElement.querySelector(\".select-btn\");"));
        assert!(menus.contains("if (opener && opener.offsetParent !== null) opener.focus({ preventScroll: true });"));
        assert!(SCRIPT.contains("document.addEventListener(\"click\", (e) => {\n  closeMenus();"), "a click closes them as before");
        // Two presses in a row: every Esc hands the first press on before anything can take it (app.js's second listener
        // on the window, right after the sign-in card's, which clears it itself), so a press taken in between starts again.
        let window: Vec<usize> = SCRIPT.match_indices("window.addEventListener(\"keydown\"").map(|(i, _)| i).collect();
        assert!(window.get(1).is_some_and(|&i| SCRIPT[i..].starts_with("window.addEventListener(\"keydown\", (e) => { if (e.key === \"Escape\") { S.escArmed = S.lastEsc; S.lastEsc = 0; } }, true);")));
        assert!(SCRIPT.contains("if (S.boot && (S.boot.ready || S.boot.signedIn)) closeSignIn();\n    S.lastEsc = 0;"));
        // The title editor and the find box keep their Esc (and Enter) to themselves.
        assert!(SCRIPT.contains("if ((e.key !== \"Enter\" && e.key !== \"Escape\") || e.isComposing) return;\n    e.preventDefault();\n    e.stopPropagation();\n    finish(e.key === \"Enter\");\n    b.focus({ preventScroll: true });"));
        assert!(STUDIO.contains("else if (e.key === \"Escape\" && !e.isComposing) { e.preventDefault(); e.stopPropagation(); closeFind(); }"));
        // studio.js's popups are closed from app.js's listener, which runs first (index.html order), one per press.
        let scripts: Vec<&str> = INDEX.split("<script src=\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
        let place = |name: &str| scripts.iter().position(|s| *s == name);
        assert!(place("app.js") < place("studio.js"));
        let studio = STUDIO
            .split("window.closeStudioPopups = function () {")
            .nth(1)
            .and_then(|rest| rest.split("\n  };\n").next())
            .expect("studio.js closes its popups in closeStudioPopups");
        assert!(studio.contains("[acctPop, $(\"find-bar\"), $(\"usage-pop\")]") && studio.contains("open.find((p) => p.contains(at)) || open[0]"));
        assert!(studio.contains("if (!open.length) return false;") && studio.trim_end().ends_with("return true;"));
        assert!(STUDIO.contains("if (e.key === \"Escape\") return;"), "studio.js's own key listener leaves Esc to app.js");
        // A layer drawn on top has its Esc before the one under it: the command list over a dialog, the account menu over
        // the drawer, the file viewer (media.js, the last script) over the Crew, Channels and Marketplace pages.
        assert!(MORE.contains("if (e.key === \"Escape\" && !$(\"modal\").hidden && !document.querySelector(\".palette:not([hidden])\")) {"));
        assert!(LOOK.contains("if (e.key === \"Escape\" && $(\"shell\").classList.contains(\"side-open\") && !document.querySelector(\".acct-pop:not([hidden])\")) {"));
        for page in [CREW, CHANNELS, MARKETPLACE] {
            assert!(page.contains("document.querySelector(\".palette:not([hidden]), .acct-pop:not([hidden]), #media-lightbox:not([hidden])\")"));
        }
        assert_eq!(scripts.last().copied(), Some("media.js"));
    }

    #[test]
    fn a_pasted_picture_is_saved_and_anything_else_is_refused() {
        use base64::Engine;
        let home = std::env::temp_dir().join(format!("lscode-app-test-{}", std::process::id()));
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let png = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode([0x89, b'P', b'N', b'G', 1, 2, 3]));
        let path = save_picture(&png).unwrap();
        assert!(path.is_file() && path.extension().unwrap() == "png" && path.starts_with(home.join("uploads")));
        assert!(save_picture("data:text/html;base64,PGI+").is_err());
        assert!(save_picture("not a picture").is_err());
        assert!(save_picture("data:image/png;base64,***").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn only_pictures_from_the_project_or_the_uploads_folder_are_shown() {
        let home = std::env::temp_dir().join(format!("lscode-picture-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (uploads, project, elsewhere) = (home.join("uploads"), home.join("project"), home.join("elsewhere"));
        for d in [&uploads, &project, &elsewhere] {
            std::fs::create_dir_all(d).unwrap();
        }
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        *PROJECT.lock().unwrap() = Some(project.clone());
        std::fs::write(uploads.join("shot one.jpg"), b"jpg").unwrap();
        std::fs::write(project.join("logo.png"), b"png").unwrap();
        std::fs::write(project.join("secrets.env"), b"KEY=1").unwrap();
        std::fs::write(elsewhere.join("private.png"), b"png").unwrap();
        let ask = |p: &std::path::Path| picture(&format!("p={}", p.display().to_string().replace(' ', "%20").replace('\\', "%5C"))).status().as_u16();
        assert_eq!(ask(&uploads.join("shot one.jpg")), 200, "a picture in the uploads folder, with a space in its name");
        assert_eq!(ask(&project.join("logo.png")), 200, "a picture in the project");
        assert_eq!(ask(&project.join("secrets.env")), 403, "not a picture");
        assert_eq!(ask(&elsewhere.join("private.png")), 403, "a picture somewhere else");
        assert_eq!(ask(&project.join("..").join("elsewhere").join("private.png")), 403, "reached by climbing out of the project");
        assert_eq!(ask(&project.join("missing.png")), 404);
        assert_eq!(picture("").status(), 400);
        assert_eq!(percent_decode("a%20b%5Cc%zz"), "a b\\c%zz");
        *PROJECT.lock().unwrap() = None;
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_saved_place_that_makes_no_sense_is_not_used() {
        assert!(Place { l: 200, t: 120, r: 1100, b: 770, max: false }.sound());
        assert!(Place { l: -1900, t: 40, r: -700, b: 800, max: true }.sound(), "a screen to the left of the main one");
        assert!(!Place { l: 0, t: 0, r: 100, b: 80, max: false }.sound(), "squeezed to nothing");
        assert!(!Place { l: -32000, t: -32000, r: -31000, b: -31300, max: false }.sound(), "where Windows parks a minimized window");
        // A file from before, in the older form, is simply not used.
        assert!(serde_json::from_str::<Place>(r#"{"w":1920,"h":1009,"x":-8,"y":-8,"max":true}"#).is_err());
    }

    #[test]
    fn the_window_has_an_icon() {
        assert!(icon().is_some());
    }

    #[test]
    fn desktop_cmd_allowlist_covers_every_ui_slash_command_and_blocks_internal() {
        let allowed = [
            Command::Submit("hi".into()),
            Command::Fork { index: Some(0), label: Some("branch".into()) },
            Command::RunShellInline("echo hi".into()),
            Command::LspStatus,
            Command::Rules("list".into()),
            Command::SearchSessions("query".into()),
            Command::Stats(Some(7)),
            Command::Init,
            Command::Instructions,
            Command::Diff("--staged".into()),
            Command::Undo(Some(1)),
            Command::Check("test".into()),
            Command::ShowSummary,
            Command::Export("chat.html".into()),
            Command::EditMessage { index: 0, text: "x".into(), resend: true },
            Command::DeleteMessage { index: 0, and_after: false },
            Command::RepeatSet { prompt: "go".into(), max_runs: Some(2), start_now: true },
            Command::RepeatStop,
        ];
        for c in &allowed {
            assert!(desktop_cmd_allowed(c), "Desktop UI command must be allowed: {c:?}");
        }
        let blocked = [
            Command::ReloadMcp,
            Command::ReloadSkills,
            Command::ReloadRules,
            Command::ReloadPlugins,
            Command::ReloadMemory,
            Command::McpLogin("s".into()),
            Command::McpLogout("s".into()),
            Command::Settings { rev: 1, settings: Box::new(Settings::default()) },
            Command::Wake { message: "x".into(), shown: "x".into() },
            Command::Unproven(Box::new(Command::Submit("x".into()))),
        ];
        for c in &blocked {
            assert!(!desktop_cmd_allowed(c), "Internal/privileged command must NOT be allowed via raw cmd IPC: {c:?}");
        }
    }

    #[test]
    fn every_settings_page_in_page_order_is_grouped_in_studio_nav() {
        let look_re = regex::Regex::new(r#"const PAGE_ORDER = \[([^\]]+)\]"#).unwrap();
        let cap = look_re.captures(LOOK).expect("PAGE_ORDER in look.js");
        let str_re = regex::Regex::new(r#""([^"]+)""#).unwrap();
        let keys: Vec<String> = str_re
            .captures_iter(&cap[1])
            .map(|m| m[1].to_string())
            .collect();
        assert!(keys.iter().any(|k| k == "voice"), "voice must be in look.js PAGE_ORDER");
        let groups_start = STUDIO.find("const SET_GROUPS = [").expect("SET_GROUPS in studio.js");
        let groups_end = STUDIO[groups_start..].find("];").expect("end of SET_GROUPS") + groups_start;
        let groups_slice = &STUDIO[groups_start..groups_end];
        for key in &keys {
            let quoted = format!("\"{key}\"");
            assert!(
                groups_slice.contains(&quoted),
                "Settings page `{key}` from look.js PAGE_ORDER is missing from studio.js SET_GROUPS!"
            );
        }
    }

    #[test]
    fn desktop_window_prevents_vrr_hijack_startup_flash_and_240hz_paint_storms() {
        // Main opaque window opts out of DirectComposition Independent Flip / MPO to stop VRR/G-Sync flicker & slow cursor.
        let args = main_browser_args().unwrap_or_default();
        assert!(args.contains("--disable-direct-composition"), "main window browser args: {args}");
        // Byte-0 theme sync avoids dark-mode white startup flash when localStorage is empty.
        assert!(FIRST.contains("__LS_INITIAL_THEME"), "first.js must fall back to __LS_INITIAL_THEME");
        assert!(THEME.contains("__LS_INITIAL_THEME"), "theme.js must respect __LS_INITIAL_THEME");
        // Cold boot reset must not trigger opacity 0 -> 1 fade flash right after window reveal.
        assert!(SCRIPT.contains("if (S.boot) beginLoad(null, true);"), "app.js must skip beginLoad on cold boot reset");
        assert!(STUDIO.contains("window.onStudioBoot = runStudioBoot;"), "studio.js must sync immediately on boot");
        // Rotating spinners must use zero-mask border rings (no 240Hz Skia conic-gradient + radial-mask render passes).
        let live_sign = SIDE_STYLE
            .split("#sessions .session.row.live .sign {")
            .nth(1)
            .and_then(|r| r.split('}').next())
            .expect("side.css .live .sign");
        assert!(!live_sign.contains("conic-gradient") && !live_sign.contains("mask:"), "live .sign must not use masked conic-gradient");
        let gp_spin = STUDIO_STYLE
            .split(".gp-ring.spin {")
            .nth(1)
            .and_then(|r| r.split('}').next())
            .expect("studio.css .gp-ring.spin");
        assert!(!gp_spin.contains("conic-gradient"), ".gp-ring.spin must not use masked conic-gradient");
        // Hovering AI messages must not toggle content-visibility containment.
        assert!(!STUDIO_STYLE.contains("#feed > .msg-ai:hover, #feed > .msg-ai:focus-within { content-visibility: visible; }"));
        // Crew SVG animations must never animate stroke-dashoffset on the main thread at 240Hz.
        assert!(!CREW_STYLE.contains("stroke-dashoffset: -"), "crew.css must not animate stroke-dashoffset");
        assert!(!CREW_STYLE.contains("stroke-dashoffset: 12"), "crew.css must not animate stroke-dashoffset");
        assert!(!CREW_STYLE.contains("stroke-dashoffset: 22"), "crew.css must not animate stroke-dashoffset");
        // Working Crew robots keep their tested animation names and use stepped frame-rate pacing.
        assert!(CREW_STYLE.contains(".s-working .fig .r-all { animation: r-bob 0.8s steps("));
        assert!(CREW_STYLE.contains(".s-working .fig .r-arm.l { animation: r-swing 0.4s steps("));
        // Primary working spinners/indicators use stepped cadence so 240Hz displays skip unchanged frames.
        assert!(STYLE.contains("animation: spin 0.8s steps(24, end) infinite"));
        assert!(SIDE_STYLE.contains("animation: spin 0.8s steps(24, end) infinite"));
        assert!(SIDE_STYLE.contains("animation: side-run 1.6s steps(48, end) infinite"));
        // Queued mid-turn user messages survive tab switches via Replayed.queued & MessageQueued, and Show less never overlaps .when.
        assert!(SCRIPT.contains("case \"MessageQueued\":"));
        assert!(SCRIPT.contains("Array.isArray(v.queued)"));
        assert!(SCRIPT.contains("v.busy_since_ms") && SCRIPT.contains("startedBySession"));
        assert!(STUDIO_STYLE.contains(".msg-user.long {\n  padding-bottom: 36px !important;\n}"));
        assert!(STUDIO_STYLE.contains(".msg-user.queued {\n  border-style: dashed !important;"));
    }

    #[test]
    fn cross_platform_desktop_hooks_and_platform_labels_are_wired() {
        let plat = current_platform();
        assert!(matches!(plat, "windows" | "macos" | "linux"), "unexpected platform: {plat}");
        assert!(!keyring_label().is_empty());
        // Cross-platform JS bridges (WKWebView & WebKitGTK use evaluate_script -> window.ls.recv & window.__lsVoiceRecv).
        assert!(FIRST.contains("t: \"copy\""), "first.js must expose native OS clipboard IPC fallback");
        assert!(VOICE_OVERLAY_JS.contains("window.__lsVoiceRecv = function"), "voice-overlay.js must expose cross-platform host message bridge");
        assert!(THEME.contains("Match macOS") && THEME.contains("Match System") && THEME.contains("Match Windows"));
        assert!(VOICE.contains("macOS Keychain") && VOICE.contains("system keyring"));
        assert!(is_own_page("lscode://localhost/index.html"));
        assert!(is_own_page("http://lscode.localhost/index.html"));
        assert!(!is_own_page("https://example.com/"));
        // Regression guard: GTK3 rejects dotless app_id (makes gtk_application_new return NULL).
        assert!(!include_str!("mod.rs").contains("with_app_id(\"lscode\")"));
    }
}
