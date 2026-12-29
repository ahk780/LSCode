//! Putting text on the clipboard, without a clipboard library.
//!
//! Two ways, both tried: the operating system's own copy command (works on a local machine), and the
//! terminal's "set clipboard" escape sequence, OSC 52 (works through SSH, where the clipboard that
//! matters is the one on the user's own computer). Terminals that do not know OSC 52 ignore it.

use crate::proc::Quiet;
use std::io::Write;
#[cfg(not(windows))]
use std::process::{Command, Stdio};

use base64::Engine;

/// Feeds `text` to a command's standard input. True when the command ran and succeeded.
#[cfg(not(windows))]
fn pipe(program: &str, args: &[&str], bytes: &[u8]) -> bool {
    let Ok(mut child) = Command::new(program).quiet().args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(bytes);
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[cfg(windows)]
fn native(text: &str) -> bool {
    // Straight to the Windows clipboard, so every character arrives as it is.
    clipboard_win::set_clipboard_string(text).is_ok()
}

#[cfg(not(windows))]
fn native(text: &str) -> bool {
    if cfg!(target_os = "macos") {
        pipe("pbcopy", &[], text.as_bytes())
    } else {
        pipe("wl-copy", &[], text.as_bytes()) || pipe("xclip", &["-selection", "clipboard"], text.as_bytes()) || pipe("xsel", &["--clipboard", "--input"], text.as_bytes())
    }
}

/// Saves the picture on the clipboard as a PNG file and returns where it is. The operating system's
/// own tools do the reading and the converting, so no image code is needed here.
pub fn paste_image() -> Result<std::path::PathBuf, String> {
    let dir = crate::settings::home_dir().join("pastes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    // Pictures pasted more than a week ago are cleared out.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() > 7 * 86_400).unwrap_or(false);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let path = dir.join(format!("paste-{}.png", crate::history::now()));
    let target = path.display().to_string();
    let run = |program: &str, args: &[&str]| std::process::Command::new(program).quiet().args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $i = [System.Windows.Forms.Clipboard]::GetImage(); if ($i) {{ $i.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png) }}",
            target.replace('\'', "''")
        );
        run("powershell.exe", &["-NoLogo", "-NoProfile", "-NonInteractive", "-STA", "-Command", &script]);
    } else if cfg!(target_os = "macos") {
        let script = format!("set f to (open for access POSIX file \"{target}\" with write permission)\ntry\nwrite (the clipboard as «class PNGf») to f\nend try\nclose access f");
        run("osascript", &["-e", &script]);
    } else {
        let quoted = target.replace('\'', "'\\''");
        let _ = run("sh", &["-c", &format!("wl-paste --type image/png > '{quoted}' 2>/dev/null")]) && std::fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) || run("sh", &["-c", &format!("xclip -selection clipboard -t image/png -o > '{quoted}' 2>/dev/null")]);
    }
    match std::fs::metadata(&path) {
        Ok(m) if m.len() > 0 => Ok(path),
        _ => {
            let _ = std::fs::remove_file(&path);
            Err("There is no picture on the clipboard. Copy an image or take a screenshot first, then press alt+v.".to_string())
        }
    }
}

/// The escape sequence that asks the terminal to set the clipboard.
fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64::engine::general_purpose::STANDARD.encode(text))
}

/// Copies text using the OS clipboard directly (without emitting terminal OSC 52 escapes).
/// Used by the Desktop Window IPC fallback on WebKitGTK / WKWebView.
#[cfg(feature = "desktop")]
pub(crate) fn copy_native(text: &str) -> bool {
    native(text)
}

pub fn copy(text: &str) {
    // Through SSH the local copy command would fill the server's clipboard, which nobody is looking at.
    let remote = std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    let done = !remote && native(text);
    if !done || remote {
        let mut out = std::io::stdout();
        let _ = out.write_all(osc52(text).as_bytes());
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_terminal_sequence_carries_the_text_in_base64() {
        assert_eq!(super::osc52("hi ✓"), "\x1b]52;c;aGkg4pyT\x07");
    }
}
