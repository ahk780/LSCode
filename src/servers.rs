//! The server vault: machines the model can run commands on without learning how to reach them.
//!
//! The model only ever sees a server's nickname. The address, the user name and the port live in
//! `~/.lscode/servers.json` on this computer; the password (or key passphrase) lives in the system
//! keychain. LS Code makes the connection itself with the system's `ssh`, hands it the secret
//! through a private channel, and removes the address and secret from the output before the model
//! reads it. Nothing in this file is ever sent to LessStrict.
//!
//! What this does not do: once connected, the model can read whatever that login may read on the
//! server. The vault protects the way in, not the contents.

use crate::proc::Quiet;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::settings::{ensure_home, home_dir};
use crate::tools::ToolOutput;

const KEYRING_SERVICE: &str = "lscode";
/// Set only for the `ssh` LS Code starts: tells our own binary to act as ssh's password helper.
pub const ASKPASS_ENV: &str = "LSCODE_ASKPASS_SECRET";
const MAX_OUTPUT_CHARS: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// Every command is shown and needs a yes.
    #[default]
    Ask,
    /// Commands run without asking.
    Trusted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    /// Path of a private key file. None = sign in with the password from the keychain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// Another saved server to connect through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    #[serde(default)]
    pub policy: Policy,
    /// A note the model may see, e.g. "staging web server, Ubuntu 24.04".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

fn default_port() -> u16 {
    22
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vault {
    #[serde(default)]
    pub servers: BTreeMap<String, Server>,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Host names, addresses and user names end up on a command line, so only plain ones are accepted.
fn plain(value: &str) -> bool {
    !value.is_empty() && value.len() <= 255 && !value.starts_with('-') && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%'))
}

static SERVERS_CACHE: LazyLock<Mutex<HashMap<PathBuf, (Option<(SystemTime, u64)>, Vault)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn file_stamp(path: &std::path::Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl Vault {
    fn path() -> std::path::PathBuf {
        home_dir().join("servers.json")
    }

    pub fn load() -> Vault {
        let path = Self::path();
        #[cfg(test)]
        if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
            return std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        }
        let stamp = file_stamp(&path);
        if let Ok(cache) = SERVERS_CACHE.lock() {
            if let Some((cached_stamp, cached)) = cache.get(&path) {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
        let loaded: Vault = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if let Ok(mut cache) = SERVERS_CACHE.lock() {
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(path, (stamp, loaded.clone()));
        }
        loaded
    }

    pub fn save(&self) -> Result<()> {
        ensure_home()?;
        let path = Self::path();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?).with_context(|| format!("could not write {}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path).with_context(|| format!("could not write {}", path.display()))?;
        let stamp = file_stamp(&path);
        if let Ok(mut cache) = SERVERS_CACHE.lock() {
            cache.insert(path, (stamp, self.clone()));
        }
        Ok(())
    }
}

static SERVER_SECRETS: LazyLock<std::sync::RwLock<std::collections::HashMap<String, Option<String>>>> = LazyLock::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

fn secret_entry(name: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, &format!("server:{name}")).context("the system keychain is not available")
}

pub fn load_secret(name: &str) -> Option<String> {
    if let Ok(cache) = SERVER_SECRETS.read() {
        if let Some(cached) = cache.get(name) {
            return cached.clone();
        }
    }
    let loaded = secret_entry(name).ok().and_then(|e| e.get_password().ok()).filter(|s| !s.is_empty());
    if let Ok(mut cache) = SERVER_SECRETS.write() {
        cache.insert(name.to_string(), loaded.clone());
    }
    loaded
}

/// What the "add a server" form collects.
pub struct NewServer {
    pub name: String,
    pub host: String,
    pub port: String,
    pub user: String,
    /// Password, or the passphrase of the key file. May be empty for a key without one.
    pub secret: String,
    pub key_file: String,
    pub note: String,
}

pub fn add(new: NewServer) -> Result<()> {
    let name = new.name.trim().to_string();
    if !valid_name(&name) {
        bail!("A server name uses letters, digits, - and _ (up to 32 characters).");
    }
    let host = new.host.trim().to_string();
    let user = new.user.trim().to_string();
    if !plain(&host) {
        bail!("That address does not look right. Use a host name or an IP address.");
    }
    if !plain(&user) || user.contains(':') {
        bail!("That user name does not look right.");
    }
    let port: u16 = if new.port.trim().is_empty() { 22 } else { new.port.trim().parse().ok().filter(|p| *p > 0).context("The port must be a number between 1 and 65535.")? };
    let key_file = Some(new.key_file.trim().to_string()).filter(|k| !k.is_empty());
    if let Some(k) = &key_file {
        if !std::path::Path::new(k).is_file() {
            bail!("There is no key file at {k}.");
        }
    } else if new.secret.is_empty() {
        bail!("Enter a password, or the path of a key file.");
    }
    // The secret goes to the keychain first: without a keychain nothing is saved at all, never a password in a file.
    if !new.secret.is_empty() {
        secret_entry(&name)?.set_password(&new.secret).context("could not store the password in the system keychain")?;
        if let Ok(mut cache) = SERVER_SECRETS.write() {
            cache.insert(name.clone(), Some(new.secret.clone()));
        }
    } else if let Ok(e) = secret_entry(&name) {
        let _ = e.delete_credential();
        if let Ok(mut cache) = SERVER_SECRETS.write() {
            cache.insert(name.clone(), None);
        }
    }
    let mut vault = Vault::load();
    vault.servers.insert(name, Server { host, port, user, key_file, jump: None, policy: Policy::Ask, note: new.note.trim().chars().take(200).collect() });
    vault.save()
}

pub fn remove(name: &str) -> Result<bool> {
    let mut vault = Vault::load();
    let had = vault.servers.remove(name).is_some();
    if had {
        vault.save()?;
        if let Ok(e) = secret_entry(name) {
            let _ = e.delete_credential();
        }
        if let Ok(mut cache) = SERVER_SECRETS.write() {
            cache.remove(name);
        }
    }
    Ok(had)
}

pub fn set_policy(name: &str, policy: Policy) -> Result<bool> {
    let mut vault = Vault::load();
    let Some(s) = vault.servers.get_mut(name) else { return Ok(false) };
    s.policy = policy;
    vault.save()?;
    Ok(true)
}

/// What the model is told about the saved servers: nicknames and notes, nothing that locates them.
pub fn list_for_model(vault: &Vault) -> String {
    if vault.servers.is_empty() {
        return "No servers are saved.".to_string();
    }
    vault.servers.iter().map(|(name, s)| if s.note.is_empty() { name.clone() } else { format!("{name}: {}", s.note) }).collect::<Vec<_>>().join("\n")
}

/// Removes anything that would reveal how to reach the server from text the model is about to read.
pub fn redact(text: &str, server: &Server, secret: Option<&str>) -> String {
    let mut out = text.to_string();
    if let Some(s) = secret.filter(|s| s.len() >= 4) {
        out = out.replace(s, "[hidden]");
    }
    // Longest first, so "user@host" goes before its parts.
    let mut hide = vec![format!("{}@{}", server.user, server.host), server.host.clone()];
    hide.retain(|h| h.len() >= 4);
    for h in hide {
        out = out.replace(&h, "[server]");
    }
    out
}

fn clip_middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max * 2 / 3).collect();
    let tail: String = s.chars().skip(n - max / 3).collect();
    format!("{head}\n... ({} characters left out) ...\n{tail}", n - max)
}

/// Picks the `SSH_ASKPASS` helper binary for `ssh`.
/// In Microsoft Store (MSIX) builds, `lscode-app.exe` is packaged atomically beside `lscode.exe`
/// and uses the GUI subsystem (`windows_subsystem = "windows"`), so Windows can never allocate a
/// console window for it even if OpenSSH spawns `SSH_ASKPASS` without `CREATE_NO_WINDOW`.
fn askpass_program(exe: PathBuf, packaged: bool) -> PathBuf {
    #[cfg(windows)]
    if packaged {
        if let Some(gui) = exe.parent().map(|d| d.join("lscode-app.exe")).filter(|p| p.is_file()) {
            return gui;
        }
    }
    #[cfg(not(windows))]
    let _ = packaged;
    exe
}

/// Runs one command on a saved server and returns its output with the server's identity removed.
pub async fn exec(vault: &Vault, name: &str, command: &str, timeout: Duration, cancel: &CancellationToken) -> ToolOutput {
    let Some(server) = vault.servers.get(name) else {
        return ToolOutput::err(format!("There is no saved server called {name}. Saved servers:\n{}", list_for_model(vault)));
    };
    let name_owned = name.to_string();
    let secret = tokio::task::spawn_blocking(move || load_secret(&name_owned)).await.ok().flatten();
    let mut cmd = tokio::process::Command::new("ssh"); cmd.quiet();
    cmd.args(["-T", "-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=15", "-o", "NumberOfPasswordPrompts=1", "-o", "ServerAliveInterval=20", "-o", "GSSAPIAuthentication=no", "-o", "LogLevel=ERROR"]);
    cmd.args(["-p", &server.port.to_string()]);
    match &server.key_file {
        Some(k) => {
            cmd.args(["-i", k, "-o", "IdentitiesOnly=yes", "-o", "PreferredAuthentications=publickey"]);
        }
        None => {
            cmd.args(["-o", "PreferredAuthentications=password,keyboard-interactive", "-o", "PubkeyAuthentication=no"]);
        }
    }
    if let Some(j) = server.jump.as_ref().and_then(|j| vault.servers.get(j)) {
        cmd.args(["-J", &format!("{}@{}:{}", j.user, j.host, j.port)]);
    }
    match &secret {
        Some(s) => {
            // ssh asks our own program for the password instead of a terminal; it never appears on a command line.
            if let Some(me) = crate::update::exe_path().map(|p| askpass_program(p, crate::store::packaged())) {
                cmd.env("SSH_ASKPASS", me).env("SSH_ASKPASS_REQUIRE", "force").env(ASKPASS_ENV, s).env("DISPLAY", std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string()));
            }
        }
        None => {
            cmd.args(["-o", "BatchMode=yes"]);
        }
    }
    cmd.arg(format!("{}@{}", server.user, server.host)).arg("--").arg(command);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ToolOutput::err(format!("Could not start ssh on this computer ({e}). Is OpenSSH installed?")),
    };
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    // Bounded head+tail reader so huge remote outputs never OOM or force multi-MB redact clones.
    async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(mut r: R) -> Vec<u8> {
        const HEAD_CAP: usize = 64 * 1024;
        const TAIL_CAP: usize = 48 * 1024;
        let mut head = Vec::new();
        let mut tail = std::collections::VecDeque::new();
        let mut omitted = 0usize;
        let mut buf = [0u8; 8192];
        while let Ok(n) = r.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let slice = &buf[..n];
            if head.len() < HEAD_CAP {
                let take = (HEAD_CAP - head.len()).min(slice.len());
                head.extend_from_slice(&slice[..take]);
                if take < slice.len() {
                    for &b in &slice[take..] {
                        if tail.len() == TAIL_CAP {
                            tail.pop_front();
                            omitted += 1;
                        }
                        tail.push_back(b);
                    }
                }
            } else {
                for &b in slice {
                    if tail.len() == TAIL_CAP {
                        tail.pop_front();
                        omitted += 1;
                    }
                    tail.push_back(b);
                }
            }
        }
        if omitted > 0 {
            head.extend_from_slice(format!("\n... ({omitted} bytes omitted) ...\n").as_bytes());
        }
        head.extend(tail);
        head
    }
    let out_task = tokio::spawn(read_bounded(stdout));
    let err_task = tokio::spawn(read_bounded(stderr));
    enum End {
        Done(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }
    let end = tokio::select! {
        s = child.wait() => End::Done(s),
        _ = tokio::time::sleep(timeout) => End::TimedOut,
        _ = cancel.cancelled() => End::Cancelled,
    };
    if !matches!(end, End::Done(_)) {
        if let Some(pid) = child.id() {
            crate::background::kill_tree(pid);
        }
        let _ = child.kill().await;
    }
    let grab = |t: tokio::task::JoinHandle<Vec<u8>>| async move { tokio::time::timeout(Duration::from_secs(2), t).await.ok().and_then(|r| r.ok()).unwrap_or_default() };
    let (out_bytes, err_bytes) = tokio::join!(grab(out_task), grab(err_task));
    let out = String::from_utf8(out_bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let err = String::from_utf8(err_bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let mut text = out.trim_end().to_string();
    if !err.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(err.trim_end());
    }
    let text = clip_middle(&redact(&text, server, secret.as_deref()), MAX_OUTPUT_CHARS);
    match end {
        End::Cancelled => ToolOutput::err(format!("Stopped by the user.\n{text}").trim_end().to_string()),
        End::TimedOut => ToolOutput::err(format!("The command was stopped after {} seconds without finishing.\n{text}", timeout.as_secs()).trim_end().to_string()),
        End::Done(Err(e)) => ToolOutput::err(format!("The command could not be run: {e}")),
        End::Done(Ok(s)) if s.success() => ToolOutput { ok: true, content: if text.is_empty() { "(finished with no output)".to_string() } else { text } },
        // ssh itself uses 255 for "could not connect or sign in".
        End::Done(Ok(s)) if s.code() == Some(255) => ToolOutput::err(format!("Could not connect or sign in to {name}. The user can check it with /server test {name}.\n{text}").trim_end().to_string()),
        End::Done(Ok(s)) => ToolOutput::err(format!("Exit code {}.\n{text}", s.code().map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())).trim_end().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server { host: "203.0.113.77".into(), port: 2222, user: "deploy".into(), key_file: None, jump: None, policy: Policy::Ask, note: "staging".into() }
    }

    #[test]
    fn output_never_shows_where_the_server_is() {
        let s = server();
        let raw = "Connection to 203.0.113.77 closed.\ndeploy@203.0.113.77: Permission denied\npassword was hunter2-long\n";
        let clean = redact(raw, &s, Some("hunter2-long"));
        assert!(!clean.contains("203.0.113.77") && !clean.contains("hunter2-long"));
        assert!(clean.contains("[server]: Permission denied") && clean.contains("password was [hidden]"));
    }

    #[test]
    fn the_model_sees_only_names_and_notes() {
        let mut v = Vault::default();
        v.servers.insert("web".into(), server());
        let listed = list_for_model(&v);
        assert_eq!(listed, "web: staging");
        assert!(!listed.contains("203.0.113.77") && !listed.contains("deploy") && !listed.contains("2222"));
    }

    #[test]
    fn rejects_values_that_could_become_ssh_options() {
        assert!(plain("example.com") && plain("10.0.0.5") && plain("[2001:db8::1]"));
        assert!(!plain("-oProxyCommand=evil") && !plain("host name") && !plain("a;b") && !plain(""));
        assert!(valid_name("prod-web_1") && !valid_name("prod web"));
    }

    #[test]
    fn askpass_helper_prefers_gui_binary_only_when_packaged() {
        let dir = std::env::temp_dir().join(format!("lscode-askpass-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let cli = dir.join("lscode.exe");
        let gui = dir.join("lscode-app.exe");
        let _ = std::fs::write(&cli, b"cli");
        let _ = std::fs::write(&gui, b"gui");
        assert_eq!(askpass_program(cli.clone(), false), cli);
        #[cfg(windows)]
        assert_eq!(askpass_program(cli.clone(), true), gui);
        #[cfg(not(windows))]
        assert_eq!(askpass_program(cli.clone(), true), cli);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
