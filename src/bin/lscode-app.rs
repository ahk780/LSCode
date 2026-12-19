//! Opens LS Code's window from the Start menu or a shortcut, without a terminal window appearing.
//!
//! `lscode` is a terminal program, and Windows gives every terminal program a console window when
//! it is started by a double-click. This small program is a window program instead: it starts
//! `lscode app` (the `lscode` next to it) with no console. Everything else is in `lscode` itself.
//!
//! It is also where a build that `lscode install` left waiting is put in place: before starting the
//! program it switches to the waiting build, keeping the copy before it, and then waits for the new
//! copy's window to say that it came up. When the new copy ends with a failure first, the launcher
//! goes back to the earlier copy and starts that one, so the user still gets a window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[path = "../install_core.rs"]
#[allow(dead_code)]
mod install_core;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use install_core::{Folder, Launch, Watched};

/// How long a new copy is watched for coming up. When it takes longer it is counted at the next start.
const WATCH: Duration = Duration::from_secs(120);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
    fn PeekMessageW(msg: *mut u64, window: *mut core::ffi::c_void, first: u32, last: u32, remove: u32) -> i32;
}

/// When `ssh` (started by LS Code's server vault) invokes `lscode-app.exe` as `SSH_ASKPASS`,
/// deliver the secret on the inherited stdout pipe and exit immediately. Because this binary uses
/// `windows_subsystem = "windows"`, Windows never allocates a console window for it.
fn answer_ssh_prompt() -> bool {
    let Ok(secret) = std::env::var("LSCODE_ASKPASS_SECRET") else { return false };
    let prompt = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    if prompt.contains("yes/no") || prompt.contains("fingerprint") {
        std::process::exit(1);
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{secret}");
    let _ = out.flush();
    true
}

fn main() {
    if answer_ssh_prompt() {
        return;
    }
    // `lscode install` asks a new launcher this before it puts it in place.
    if std::env::args().nth(1).as_deref() == Some("--check") {
        println!("{} {}", install_core::LAUNCHER_CHECK, env!("CARGO_PKG_VERSION"));
        return;
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let Some(dir) = here.filter(|d| d.join(install_core::PROGRAM).is_file()) else {
        // No program next to this one: the one found on the PATH.
        let _ = start(Path::new(install_core::PROGRAM));
        return;
    };
    let folder = Folder::new(dir);
    // Whatever goes wrong in looking after a new build, LS Code itself is still started.
    let launch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install_core::at_launch(&folder, &version_of))).unwrap_or(Launch::Plain);
    match launch {
        Launch::Plain => {
            let _ = start(&folder.live());
        }
        Launch::Watch => {
            let Some(mut child) = start(&folder.live()) else {
                go_back(&folder, "it could not be started");
                return;
            };
            settle_cursor();
            if let Watched::Ended { failed: true, how } = install_core::watch(&folder, &mut child, WATCH) {
                go_back(&folder, &format!("it ended before its window came up ({how})"));
            }
        }
    }
}

/// The new copy did not come up: back to the copy before it, which is started instead.
fn go_back(folder: &Folder, why: &str) {
    let back = install_core::lock(folder, Duration::from_secs(10)).is_some_and(|_held| install_core::rollback(folder, why).is_ok());
    if back {
        let _ = start(&folder.live());
    }
}

/// Starts `lscode app`, with the project folder a shortcut gave, and lets its window come to the front.
fn start(program: &Path) -> Option<Child> {
    let mut cmd = Command::new(program);
    cmd.arg("app").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // A folder given as the first argument (a shortcut's, or "Open with") is the project folder.
    if let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_dir()) {
        cmd.current_dir(dir);
    } else if let Some(home) = home_dir() {
        // Started from the Start menu the current folder is a system one; the user's own is a better place to begin.
        if std::env::current_dir().map(|d| is_system_folder(&d)).unwrap_or(true) {
            cmd.current_dir(home);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().ok()?;
    #[cfg(windows)]
    unsafe {
        // Hand foreground permission to `lscode app` so its window activates cleanly when ready.
        AllowSetForegroundWindow(child.id());
    }
    Some(child)
}

/// Windows shows the "starting" cursor until a program started from the Start menu takes input or
/// ends. This one has no window and may wait a while, so it says once that it is idle.
fn settle_cursor() {
    #[cfg(windows)]
    unsafe {
        let mut msg = [0u64; 8];
        PeekMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0, 0);
    }
}

/// The version a program says it is, started with no console window; None when it does not start.
fn version_of(path: &Path) -> Option<String> {
    for _ in 0..30 {
        let mut cmd = Command::new(path);
        cmd.arg("--version").stdin(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        match cmd.output() {
            Ok(out) if out.status.success() => return String::from_utf8(out.stdout).ok()?.split_whitespace().last().map(str::to_string),
            Ok(_) => return None,
            // A virus scanner can hold a file that was just put in place, for a moment.
            Err(e) if e.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return None,
        }
    }
    None
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|p| p.is_dir())
}

fn is_system_folder(dir: &Path) -> bool {
    let d = dir.to_string_lossy().to_lowercase().replace('/', "\\");
    d.contains("\\windows\\system32") || d.contains("\\windowsapps") || d.contains("\\program files") || d.ends_with(":\\")
}
