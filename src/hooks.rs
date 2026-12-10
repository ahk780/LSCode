//! Hooks: the user's own commands, run at fixed moments.
//!
//! `~/.lscode/hooks.json`:
//!
//! ```json
//! {
//!   "after_edit": ["npx prettier --write {path}"],
//!   "on_finish": ["powershell -c \"[console]::beep(880,200)\""]
//! }
//! ```
//!
//! - `after_edit` runs after LS Code creates or changes a file, with `{path}` replaced by the file.
//!   If a command fails, its output is given to the model, so a formatter or linter that complains
//!   gets its complaint fixed.
//! - `on_finish` runs when a task ends. The task's folder is the working folder, and
//!   `LSCODE_STATUS` (done, stopped, failed, budget) and `LSCODE_SUMMARY` (the start of the final
//!   answer) are set, which is enough to send yourself a notification.
//!
//! Hooks are read only from the user's own folder, never from a project, so opening someone else's
//! repository cannot run their commands.

use crate::proc::Quiet;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use tokio::io::AsyncReadExt;

use crate::settings::home_dir;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Hooks {
    #[serde(default)]
    pub after_edit: Vec<String>,
    #[serde(default)]
    pub on_finish: Vec<String>,
}

static HOOKS_CACHE: LazyLock<Mutex<HashMap<PathBuf, (Option<(SystemTime, u64)>, Result<Hooks, String>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

impl Hooks {
    pub fn path() -> std::path::PathBuf {
        home_dir().join("hooks.json")
    }

    /// The saved hooks, or the reason the file could not be used. Cached by file mtime+size.
    pub fn load() -> Result<Hooks, String> {
        let path = Self::path();
        #[cfg(test)]
        if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
            return match std::fs::read_to_string(&path) {
                Err(_) => Ok(Hooks::default()),
                Ok(text) => serde_json::from_str(&text).map_err(|e| format!("hooks.json is not valid ({e})")),
            };
        }
        let stamp = std::fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if let Ok(cache) = HOOKS_CACHE.lock() {
            if let Some((cached_stamp, cached)) = cache.get(&path) {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
        let loaded = match std::fs::read_to_string(&path) {
            Err(_) => Ok(Hooks::default()),
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("hooks.json is not valid ({e})")),
        };
        if let Ok(mut cache) = HOOKS_CACHE.lock() {
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(path, (stamp, loaded.clone()));
        }
        loaded
    }

    pub fn is_empty(&self) -> bool {
        self.after_edit.is_empty() && self.on_finish.is_empty()
    }
}

fn shell(command: &str) -> tokio::process::Command {
    #[cfg(windows)]
    {
        // Handed to cmd exactly as written. The usual argument quoting would put backslashes before the
        // user's own quotes, which cmd does not understand, and a `|` or `&` inside them would then split the command.
        let mut c = tokio::process::Command::new("cmd"); c.quiet();
        c.raw_arg(format!("/S /C \"{command}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = tokio::process::Command::new("sh"); c.quiet();
        c.arg("-c").arg(command);
        c
    }
}

/// A path wrapped so the shell takes it as one word.
fn quoted(path: &Path) -> String {
    let p = path.display().to_string();
    if cfg!(windows) { format!("\"{}\"", p.replace('"', "")) } else { format!("'{}'", p.replace('\'', "'\\''")) }
}

/// Reads up to `cap` bytes from a hook pipe while draining excess so the child never stalls on a full pipe.
async fn read_capped<R: tokio::io::AsyncRead + Unpin>(mut r: R, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        if out.len() < cap {
            let take = (cap - out.len()).min(n);
            out.extend_from_slice(&buf[..take]);
        }
    }
    out
}

/// Runs the after_edit hooks for one file. Returns what failed, for the model to read; None when all went well.
pub async fn after_edit(hooks: &Hooks, cwd: &Path, file: &Path) -> Option<String> {
    let mut problems = Vec::new();
    for template in &hooks.after_edit {
        let command = template.replace("{path}", &quoted(file));
        let mut cmd = shell(&command);
        cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Err(e) => {
                problems.push(format!("The hook `{template}` could not be started: {e}"));
                continue;
            }
            Ok(c) => c,
        };
        let out_t = tokio::spawn(read_capped(child.stdout.take().expect("piped"), 32 * 1024));
        let err_t = tokio::spawn(read_capped(child.stderr.take().expect("piped"), 32 * 1024));
        let status = match tokio::time::timeout(Duration::from_secs(60), child.wait()).await {
            Err(_) => {
                if let Some(pid) = child.id() {
                    crate::background::kill_tree(pid);
                }
                let _ = child.kill().await;
                problems.push(format!("The hook `{template}` did not finish within 60 seconds."));
                continue;
            }
            Ok(Err(e)) => {
                problems.push(format!("The hook `{template}` failed: {e}"));
                continue;
            }
            Ok(Ok(s)) => s,
        };
        if !status.success() {
            let (stdout, stderr) = tokio::join!(
                async { tokio::time::timeout(Duration::from_secs(2), out_t).await.ok().and_then(|r| r.ok()).unwrap_or_default() },
                async { tokio::time::timeout(Duration::from_secs(2), err_t).await.ok().and_then(|r| r.ok()).unwrap_or_default() },
            );
            let text = format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
            let text: String = text.trim().chars().take(4000).collect();
            problems.push(format!("The user's hook `{template}` reported a problem with this file:\n{text}"));
        }
    }
    (!problems.is_empty()).then(|| problems.join("\n\n"))
}

/// Starts the on_finish hooks and does not wait for them.
pub fn on_finish(hooks: &Hooks, cwd: &Path, status: &str, summary: &str) {
    for command in &hooks.on_finish {
        let mut cmd = shell(command);
        cmd.current_dir(cwd).env("LSCODE_STATUS", status).env("LSCODE_SUMMARY", summary.chars().take(500).collect::<String>()).env("LSCODE_CWD", cwd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            tokio::spawn(async move {
                // A hook that hangs is stopped rather than left behind.
                if tokio::time::timeout(Duration::from_secs(60), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn after_edit_reports_only_failures() {
        let cwd = std::env::temp_dir();
        let file = cwd.join("lscode hook test.txt");
        let ok = Hooks { after_edit: vec!["echo fine {path}".into()], on_finish: vec![] };
        assert!(after_edit(&ok, &cwd, &file).await.is_none());
        let bad = Hooks { after_edit: vec!["echo lint-error-here && exit 3".into()], on_finish: vec![] };
        // Quotes and a pipe character inside them reach the command as written.
        let quoted = Hooks { after_edit: vec!["python -c \"import sys; sys.exit('a|b' if len(sys.argv) > 1 else 0)\" {path}".into()], on_finish: vec![] };
        if std::process::Command::new("python").quiet().arg("--version").output().is_ok() {
            assert!(after_edit(&quoted, &cwd, &file).await.unwrap().contains("a|b"));
        }
        let report = after_edit(&bad, &cwd, &file).await.unwrap();
        assert!(report.contains("lint-error-here") && report.contains("reported a problem"));
    }

    #[test]
    fn config_is_optional_and_checked() {
        let h: Hooks = serde_json::from_str(r#"{"after_edit":["fmt {path}"]}"#).unwrap();
        assert!(h.on_finish.is_empty() && !h.is_empty());
        assert!(serde_json::from_str::<Hooks>(r#"{"after_edit":"not a list"}"#).is_err());
    }
}
