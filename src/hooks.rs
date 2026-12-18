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
use tokio_util::sync::CancellationToken;

use crate::settings::home_dir;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Hooks {
    /// Commands run before executing a shell command (`{command}` / `LSCODE_COMMAND`).
    /// Exiting with code 2 blocks the command and feeds stdout/stderr to the model.
    #[serde(default)]
    pub before_shell: Vec<String>,
    /// Commands run before writing/editing a file (`{path}` / `LSCODE_PATH`).
    /// Exiting with code 2 blocks the edit and feeds stdout/stderr to the model.
    #[serde(default)]
    pub before_edit: Vec<String>,
    /// Commands run after creating or editing a file (`{path}` / `LSCODE_PATH`).
    /// Non-zero exit feeds stdout/stderr back to the model so formatters/linters get fixed automatically.
    #[serde(default)]
    pub after_edit: Vec<String>,
    /// Commands run asynchronously after conversation compaction (`LSCODE_SUMMARY`, `LSCODE_CWD`).
    #[serde(default)]
    pub on_compact: Vec<String>,
    /// Commands run asynchronously when a session starts (`LSCODE_CWD`, `LSCODE_SESSION`).
    #[serde(default)]
    pub on_start: Vec<String>,
    /// Commands run asynchronously when a subagent starts (`LSCODE_CWD`, `LSCODE_SUBAGENT`).
    #[serde(default)]
    pub on_subagent_start: Vec<String>,
    /// Commands run asynchronously when a task finishes (`LSCODE_STATUS`, `LSCODE_SUMMARY`, `LSCODE_CWD`).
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
        self.before_shell.is_empty()
            && self.before_edit.is_empty()
            && self.after_edit.is_empty()
            && self.on_compact.is_empty()
            && self.on_start.is_empty()
            && self.on_subagent_start.is_empty()
            && self.on_finish.is_empty()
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

/// Substitutes `{path}` safely without double-quoting when the user already wrote `"{path}"` or `'{path}'`.
fn substitute_path(template: &str, path: &Path) -> String {
    let raw = path.display().to_string();
    let safe_raw = if cfg!(windows) { raw.replace('"', "") } else { raw.replace('\'', "'\\''") };
    template
        .replace("\"{path}\"", &format!("\"{safe_raw}\""))
        .replace("'{path}'", &format!("'{safe_raw}'"))
        .replace("{path}", &quoted(path))
}

/// Runs one blocking/cancellable hook command and returns `(exit_code, combined_output)`.
async fn run_hook_cmd(
    command: &str,
    cwd: &Path,
    envs: &[(&str, String)],
    cancel: &CancellationToken,
) -> Result<(Option<i32>, String), String> {
    let mut cmd = shell(command);
    cmd.current_dir(cwd)
        .env("LSCODE_CWD", cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not be started: {e}"))?;
    let out_t = tokio::spawn(read_capped(child.stdout.take().expect("piped"), 32 * 1024));
    let err_t = tokio::spawn(read_capped(child.stderr.take().expect("piped"), 32 * 1024));
    let waited = tokio::select! {
        _ = cancel.cancelled() => {
            if let Some(pid) = child.id() {
                crate::background::kill_tree(pid);
            }
            let _ = child.kill().await;
            return Err("stopped by user".to_string());
        }
        res = tokio::time::timeout(Duration::from_secs(60), child.wait()) => res,
    };
    let status = match waited {
        Err(_) => {
            if let Some(pid) = child.id() {
                crate::background::kill_tree(pid);
            }
            let _ = child.kill().await;
            return Err("did not finish within 60 seconds".to_string());
        }
        Ok(Err(e)) => return Err(format!("failed: {e}")),
        Ok(Ok(s)) => s,
    };
    let (stdout, stderr) = tokio::join!(
        async { tokio::time::timeout(Duration::from_secs(2), out_t).await.ok().and_then(|r| r.ok()).unwrap_or_default() },
        async { tokio::time::timeout(Duration::from_secs(2), err_t).await.ok().and_then(|r| r.ok()).unwrap_or_default() },
    );
    let text = format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
    let text: String = text.trim().chars().take(4000).collect();
    Ok((status.code(), text))
}

/// Runs `before_shell` hooks before a shell call. Exit code `2` deterministically blocks execution.
pub async fn before_shell(hooks: &Hooks, cwd: &Path, shell_cmd: &str, cancel: &CancellationToken) -> Result<(), String> {
    let safe_cmd = if cfg!(windows) {
        shell_cmd.replace('"', "")
    } else {
        shell_cmd.replace('\'', "'\\''")
    };
    let quoted_cmd = if cfg!(windows) { format!("\"{safe_cmd}\"") } else { format!("'{safe_cmd}'") };
    for template in &hooks.before_shell {
        let command = template
            .replace("\"{command}\"", &format!("\"{safe_cmd}\""))
            .replace("'{command}'", &format!("'{safe_cmd}'"))
            .replace("{command}", &quoted_cmd);
        let envs = [("LSCODE_COMMAND", shell_cmd.chars().take(4000).collect::<String>())];
        match run_hook_cmd(&command, cwd, &envs, cancel).await {
            Ok((Some(2), out)) => {
                let detail = if out.is_empty() { String::new() } else { format!(":\n{out}") };
                return Err(format!("Blocked by `before_shell` hook `{template}`{detail}"));
            }
            Err(why) if why == "stopped by user" => return Err("Stopped.".to_string()),
            _ => {}
        }
    }
    Ok(())
}

/// Runs `before_edit` hooks before writing/editing a file. Exit code `2` deterministically blocks the edit.
pub async fn before_edit(hooks: &Hooks, cwd: &Path, file: &Path, cancel: &CancellationToken) -> Result<(), String> {
    for template in &hooks.before_edit {
        let command = substitute_path(template, file);
        let envs = [("LSCODE_PATH", file.display().to_string())];
        match run_hook_cmd(&command, cwd, &envs, cancel).await {
            Ok((Some(2), out)) => {
                let detail = if out.is_empty() { String::new() } else { format!(":\n{out}") };
                return Err(format!("Blocked by `before_edit` hook `{template}`{detail}"));
            }
            Err(why) if why == "stopped by user" => return Err("Stopped.".to_string()),
            _ => {}
        }
    }
    Ok(())
}

/// Runs the after_edit hooks for one file. Returns what failed, for the model to read; None when all went well.
pub async fn after_edit(hooks: &Hooks, cwd: &Path, file: &Path, cancel: &CancellationToken) -> Option<String> {
    let mut problems = Vec::new();
    for template in &hooks.after_edit {
        let command = substitute_path(template, file);
        let envs = [("LSCODE_PATH", file.display().to_string())];
        match run_hook_cmd(&command, cwd, &envs, cancel).await {
            Err(why) => {
                if why == "stopped by user" {
                    break;
                }
                problems.push(format!("The hook `{template}` {why}."));
            }
            Ok((Some(0), _)) => {}
            Ok((_, text)) => {
                problems.push(format!("The user's hook `{template}` reported a problem with this file:\n{text}"));
            }
        }
    }
    (!problems.is_empty()).then(|| problems.join("\n\n"))
}

fn spawn_async_hooks(commands: &[String], cwd: &Path, envs: &[(&str, String)]) {
    for command in commands {
        let mut cmd = shell(command);
        cmd.current_dir(cwd)
            .env("LSCODE_CWD", cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        if let Ok(mut child) = cmd.spawn() {
            tokio::spawn(async move {
                if tokio::time::timeout(Duration::from_secs(60), child.wait()).await.is_err() {
                    if let Some(pid) = child.id() {
                        crate::background::kill_tree(pid);
                    }
                    let _ = child.kill().await;
                }
            });
        }
    }
}

/// Starts `on_start` hooks asynchronously when a session begins.
pub fn on_start(hooks: &Hooks, cwd: &Path, session: &str) {
    spawn_async_hooks(&hooks.on_start, cwd, &[("LSCODE_SESSION", session.to_string())]);
}

/// Starts `on_subagent_start` hooks asynchronously when a subagent is launched.
pub fn on_subagent_start(hooks: &Hooks, cwd: &Path, description: &str) {
    spawn_async_hooks(&hooks.on_subagent_start, cwd, &[("LSCODE_SUBAGENT", description.chars().take(300).collect())]);
}

/// Starts `on_compact` hooks asynchronously after conversation compaction.
pub fn on_compact(hooks: &Hooks, cwd: &Path, summary: &str) {
    for command in &hooks.on_compact {
        let mut cmd = shell(command);
        cmd.current_dir(cwd)
            .env("LSCODE_SUMMARY", summary.chars().take(500).collect::<String>())
            .env("LSCODE_CWD", cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            tokio::spawn(async move {
                if tokio::time::timeout(Duration::from_secs(60), child.wait()).await.is_err() {
                    if let Some(pid) = child.id() {
                        crate::background::kill_tree(pid);
                    }
                    let _ = child.kill().await;
                }
            });
        }
    }
}

/// Starts the on_finish hooks and does not wait for them.
pub fn on_finish(hooks: &Hooks, cwd: &Path, status: &str, summary: &str) {
    for command in &hooks.on_finish {
        let mut cmd = shell(command);
        cmd.current_dir(cwd)
            .env("LSCODE_STATUS", status)
            .env("LSCODE_SUMMARY", summary.chars().take(500).collect::<String>())
            .env("LSCODE_CWD", cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            tokio::spawn(async move {
                // A hook that hangs is stopped cleanly (entire process tree) rather than left behind.
                if tokio::time::timeout(Duration::from_secs(60), child.wait()).await.is_err() {
                    if let Some(pid) = child.id() {
                        crate::background::kill_tree(pid);
                    }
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
    async fn after_edit_reports_only_failures_and_before_hooks_block_on_exit_2() {
        let cwd = std::env::temp_dir();
        let file = cwd.join("lscode hook test.txt");
        let cancel = CancellationToken::new();
        let ok = Hooks { after_edit: vec!["echo fine {path}".into()], ..Hooks::default() };
        assert!(after_edit(&ok, &cwd, &file, &cancel).await.is_none());
        let bad = Hooks { after_edit: vec!["echo lint-error-here && exit 3".into()], ..Hooks::default() };
        // Quotes and a pipe character inside them reach the command as written.
        let quoted_h = Hooks { after_edit: vec!["python -c \"import sys; sys.exit('a|b' if len(sys.argv) > 1 else 0)\" {path}".into()], ..Hooks::default() };
        if std::process::Command::new("python").quiet().arg("--version").output().is_ok() {
            assert!(after_edit(&quoted_h, &cwd, &file, &cancel).await.unwrap().contains("a|b"));
        }
        let report = after_edit(&bad, &cwd, &file, &cancel).await.unwrap();
        assert!(report.contains("lint-error-here") && report.contains("reported a problem"));

        // `before_shell` blocks deterministically on exit code 2.
        let blocker = Hooks { before_shell: vec!["echo policy-blocked && exit 2".into()], ..Hooks::default() };
        let err = before_shell(&blocker, &cwd, "rm -rf /", &cancel).await.unwrap_err();
        assert!(err.contains("policy-blocked") && err.contains("before_shell"), "{err}");

        // `before_shell` substitutes `{command}` without double-quoting and blocks on exit code 2.
        let echo_cmd = Hooks { before_shell: vec!["echo saw:{command} && exit 2".into()], ..Hooks::default() };
        let saw = before_shell(&echo_cmd, &cwd, "cargo test", &cancel).await.unwrap_err();
        assert!(saw.contains("cargo test"), "{saw}");

        // Double-quoting `{path}` never produces `""path""`.
        assert!(!substitute_path("fmt \"{path}\"", &file).contains("\"\""));
    }

    #[test]
    fn config_is_optional_and_checked() {
        let h: Hooks = serde_json::from_str(r#"{"after_edit":["fmt {path}"],"before_shell":["check"]}"#).unwrap();
        assert!(h.on_finish.is_empty() && !h.before_shell.is_empty() && !h.is_empty());
        assert!(serde_json::from_str::<Hooks>(r#"{"after_edit":"not a list"}"#).is_err());
    }
}
