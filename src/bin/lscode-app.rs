//! Opens LS Code's window from the Start menu or a shortcut, without a terminal window appearing.
//!
//! `lscode` is a terminal program, and Windows gives every terminal program a console window when
//! it is started by a double-click. This small program is a window program instead: it starts
//! `lscode app` (the `lscode` next to it) with no console, and is gone. Everything else is in
//! `lscode` itself.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write;
use std::process::{Command, Stdio};

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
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
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let name = if cfg!(windows) { "lscode.exe" } else { "lscode" };
    let program = here.map(|d| d.join(name)).filter(|p| p.is_file()).unwrap_or_else(|| name.into());
    let mut cmd = Command::new(program);
    cmd.arg("app").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // A folder given as the first argument (a shortcut's, or "Open with") is the project folder.
    if let Some(dir) = std::env::args_os().nth(1).map(std::path::PathBuf::from).filter(|p| p.is_dir()) {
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
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(_child) = cmd.spawn() {
        #[cfg(windows)]
        unsafe {
            // Hand foreground permission to `lscode app` so its window activates cleanly when ready.
            AllowSetForegroundWindow(_child.id());
        }
    }
}

fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from).filter(|p| p.is_dir())
}

fn is_system_folder(dir: &std::path::Path) -> bool {
    let d = dir.to_string_lossy().to_lowercase().replace('/', "\\");
    d.contains("\\windows\\system32") || d.contains("\\windowsapps") || d.contains("\\program files") || d.ends_with(":\\")
}
