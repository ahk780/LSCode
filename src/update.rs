//! Updating LS Code in place: `lscode update` on the command line, `/update` inside the app.
//!
//! The newest build is downloaded from the same place the install scripts use, checked against the
//! published SHA-256 list, and swapped in for the running program. Whether an update exists is
//! decided by comparing checksums, so it works even when the server has not been told the version.
//!
//! The checksum list is signed when a release is built, with a key that is kept apart from where
//! the files are stored, and the signature is checked here against the public half below. So the
//! files being where they should be is not enough: someone who can write to the download storage,
//! or sit between it and this computer, still cannot hand out a program of their own.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::proc::Quiet;


/// The public half of the key releases are signed with (Ed25519, 32 bytes, as hex). The private
/// half is a secret of the release workflow; it is in no file of this project.
const RELEASE_KEY: &str = "74a0fa0553c0e139f0e1b8746993a746b1c1417c1ac5792766afb337569f6580";

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Whether `signature` is the release key's signature of exactly these bytes.
fn signed_by_us(message: &[u8], signature: &[u8]) -> bool {
    let Some(key) = unhex(RELEASE_KEY) else { return false };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(message, signature).is_ok()
}

/// Used when the server does not name a download address (for example before signing in).
const DEFAULT_BASE: &str = "https://dl.lessstrict.com/lscode";
/// Direct GitHub Releases page for non-Store installations.
pub const RELEASES_URL: &str = "https://github.com/ahk780/LSCode/releases/latest";
/// Public LS Code download page on LessStrict.
pub const DOWNLOAD_PAGE_URL: &str = "https://lessstrict.com/lscode";
/// Public GitHub API endpoint used as a fallback latest-version check (including local/guest mode).
const GITHUB_LATEST_API: &str = "https://api.github.com/repos/ahk780/LSCode/releases/latest";
const LATEST_CACHE_TTL_SECS: u64 = 1800;

/// Describes how this copy of LS Code was installed and where updates come from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstallSource {
    /// `"microsoft_store"`, `"local_install"`, or `"direct"`.
    pub kind: String,
    /// Short human-readable label (e.g. `"Microsoft Store"` or `"Direct install"`).
    pub label: String,
    /// True when running inside a Windows MSIX Microsoft Store package.
    pub store: bool,
    /// True when this copy can run in-place signed self-updates (`lscode update`).
    pub can_self_update: bool,
    /// Protocol URI for Microsoft Store (`ms-windows-store://...`), when Store-packaged.
    pub store_uri: Option<String>,
    /// Primary link for updates (Microsoft Store web link for Store, GitHub Releases otherwise).
    pub update_url: String,
    /// GitHub Releases page link.
    pub releases_url: String,
    /// LessStrict LS Code page link.
    pub download_page_url: String,
    /// Version of a staged `lscode.next` build waiting to take effect on next reopen, if any.
    pub staged_version: Option<String>,
    /// True when the binary on disk has already been replaced since this process started.
    pub replaced_on_disk: bool,
}

fn build_install_source(store: bool, managed: bool, debug: bool, staged_version: Option<String>, replaced_on_disk: bool) -> InstallSource {
    let (kind, label) = if store {
        ("microsoft_store", "Microsoft Store")
    } else if managed {
        ("local_install", "Local install")
    } else {
        ("direct", "Direct install")
    };
    InstallSource {
        kind: kind.to_string(),
        label: label.to_string(),
        store,
        can_self_update: !debug && !store,
        store_uri: store.then(|| crate::store::STORE_URI.to_string()),
        update_url: if store { crate::store::STORE_WEB_URL.to_string() } else { RELEASES_URL.to_string() },
        releases_url: RELEASES_URL.to_string(),
        download_page_url: DOWNLOAD_PAGE_URL.to_string(),
        staged_version,
        replaced_on_disk,
    }
}

/// Returns how this copy of LS Code was installed and where users should update it.
pub fn install_source() -> InstallSource {
    build_install_source(
        crate::store::packaged(),
        crate::install::managed(),
        cfg!(debug_assertions),
        crate::install::staged_version(),
        crate::copy::replaced_by().is_some(),
    )
}

/// Opens the right external update destination for this install: Microsoft Store app/page for Store
/// copies, or the latest GitHub release page for direct installs.
pub fn open_update_page(preferred_url: Option<&str>) -> Result<String> {
    if crate::store::packaged() {
        if preferred_url == Some(crate::store::STORE_WEB_URL) {
            open::that(crate::store::STORE_WEB_URL).map_err(|e| anyhow::anyhow!("Could not open browser: {e}"))?;
            return Ok(crate::store::STORE_WEB_URL.to_string());
        }
        crate::store::open_store()?;
        return Ok(crate::store::STORE_WEB_URL.to_string());
    }
    let url = match preferred_url {
        Some(u) if u == DOWNLOAD_PAGE_URL || u == RELEASES_URL || u == crate::store::STORE_WEB_URL => u,
        _ => RELEASES_URL,
    };
    open::that(url).map_err(|e| anyhow::anyhow!("Could not open browser: {e}"))?;
    Ok(url.to_string())
}

fn clean_version(v: &str) -> Option<String> {
    let s = v.trim().trim_start_matches('v').trim();
    if s.is_empty() || !s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(s.to_string())
}

/// Returns the newer of two optional version strings, normalized without a leading `v`.
pub fn pick_latest(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let a = a.and_then(clean_version);
    let b = b.and_then(clean_version);
    match (a, b) {
        (Some(x), Some(y)) => Some(if newer(&y, &x) { y } else { x }),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct LatestCache {
    version: String,
    checked_at: u64,
}

fn latest_cache_path() -> PathBuf {
    crate::settings::home_dir().join("latest-release.json")
}

/// Fast synchronous read of the cached latest published release version (if checked recently).
pub fn cached_latest_version() -> Option<String> {
    let text = std::fs::read_to_string(latest_cache_path()).ok()?;
    let cache: LatestCache = serde_json::from_str(&text).ok()?;
    if now_secs().saturating_sub(cache.checked_at) <= LATEST_CACHE_TTL_SECS * 12 {
        clean_version(&cache.version)
    } else {
        None
    }
}

async fn fetch_github_latest(force: bool) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let cache_path = latest_cache_path();
    if !force {
        if let Ok(text) = std::fs::read_to_string(&cache_path) {
            if let Ok(cache) = serde_json::from_str::<LatestCache>(&text) {
                if now_secs().saturating_sub(cache.checked_at) < LATEST_CACHE_TTL_SECS {
                    return clean_version(&cache.version);
                }
            }
        }
    }
    let http = crate::settings::http_client()
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;
    let resp = http
        .get(GITHUB_LATEST_API)
        .header("User-Agent", format!("LSCode/{}", crate::api::VERSION))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return cached_latest_version();
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let tag = body.get("tag_name").and_then(|v| v.as_str()).and_then(clean_version)?;
    let _ = crate::settings::ensure_home();
    if let Ok(json) = serde_json::to_string(&LatestCache { version: tag.clone(), checked_at: now_secs() }) {
        let tmp = cache_path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
        }
    }
    Some(tag)
}

/// Returns the latest known LS Code version, combining LessStrict's `remote_latest` with a cached
/// public GitHub Releases lookup so local/guest users and Store users also see available updates.
pub async fn latest_version_hint(remote_latest: Option<&str>) -> Option<String> {
    let gh = fetch_github_latest(false).await;
    pick_latest(remote_latest, gh.as_deref())
}

/// Forces a live check for the newest published LS Code version (bypassing the local cache).
pub async fn check_latest_fresh(remote_latest: Option<&str>) -> Option<String> {
    let gh = fetch_github_latest(true).await;
    pick_latest(remote_latest, gh.as_deref())
}

/// A version as three numbers and whether it is a finished release ("0.39.0-beta.1" is not).
/// A try-out build sorts below the finished release of the same numbers.
fn parts(v: &str) -> ([u64; 3], bool) {
    let v = v.trim().trim_start_matches('v');
    let (numbers, suffix) = match v.split_once(['-', '+']) {
        Some((n, _)) => (n, v.contains('-')),
        None => (v, false),
    };
    let mut out = [0u64; 3];
    for (slot, part) in out.iter_mut().zip(numbers.split('.')) {
        *slot = part.trim().parse().unwrap_or(0);
    }
    (out, !suffix)
}

/// Whether version `a` is newer than version `b` ("0.10.0" is newer than "0.9.9", and "0.38.0" is
/// newer than "0.38.0-rc1" but not than "0.38").
pub fn newer(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

/// Where this program is, found once when it starts. After an update on Linux the system reports
/// the running program's path as "... (deleted)", so asking again later gives a path that is not there.
pub fn exe_path() -> Option<PathBuf> {
    static EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        // A link to the program (as some installers make) must not be replaced by a file: the update
        // goes where the link points.
        Some(std::fs::canonicalize(&exe).map(plain_path).unwrap_or(exe))
    })
    .clone()
}

/// Windows writes a canonical path as \\?\C:\..., which some programs handed the path do not take.
fn plain_path(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

/// Whether this copy of LS Code may fetch `latest` by itself, right now. Yes once per run of the
/// program, and only for a copy that updates itself at all: not a development build (it would
/// replace itself with a release that talks to the real site) and not the Store's copy (the Store
/// updates that one).
pub fn may_update_itself(latest: &str, running: &str) -> bool {
    static TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !allowed(cfg!(debug_assertions), crate::store::packaged(), latest, running) || tried_lately(latest) {
        return false;
    }
    // A build made and checked on this computer and put in place with `lscode install` is not
    // swapped for a release behind the user's back; asking for it (/update) still does.
    if crate::install::managed() {
        return false;
    }
    !TRIED.swap(true, std::sync::atomic::Ordering::SeqCst)
}

fn allowed(development: bool, store: bool, latest: &str, running: &str) -> bool {
    !development && !store && newer(latest, running)
}

/// Where the last try at updating by itself is noted, so a copy that cannot be updated (a folder
/// that needs administrator rights, say) does not download the program again on every start.
fn tried_file() -> Option<PathBuf> {
    Some(crate::settings::home_dir().join("update-tried"))
}

/// Whether updating to `latest` by itself was tried, and did not work, within the last day.
fn tried_lately(latest: &str) -> bool {
    let Some(text) = tried_file().and_then(|f| std::fs::read_to_string(f).ok()) else { return false };
    let mut words = text.split_whitespace();
    let (Some(version), Some(when)) = (words.next(), words.next().and_then(|w| w.parse::<u64>().ok())) else { return false };
    version == latest && now_secs().saturating_sub(when) < 24 * 3600
}

/// Notes that updating to `latest` by itself did not work just now. Returns whether this is the first
/// time for this version, which is when it is worth telling the user.
pub fn note_failed(latest: &str) -> bool {
    let Some(file) = tried_file() else { return true };
    let first = std::fs::read_to_string(&file).map(|t| t.split_whitespace().next() != Some(latest)).unwrap_or(true);
    let _ = std::fs::write(&file, format!("{latest} {}", now_secs()));
    first
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub enum Outcome {
    /// The running program already is the newest build.
    Current,
    /// A newer build was installed; it takes effect the next time LS Code starts.
    Updated { path: PathBuf },
}

/// The file name of this platform's build, as releases are published.
pub fn asset_name() -> Result<String> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        other => bail!("There are no LS Code builds for {other}."),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => bail!("There are no LS Code builds for {other} processors."),
    };
    let suffix = if os == "windows" {
        ".exe"
    } else if os == "linux" && cfg!(feature = "desktop") {
        "-desktop"
    } else {
        ""
    };
    Ok(format!("lscode-{os}-{arch}{suffix}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// The checksum listed for `file` in a SHA256SUMS text ("<hash>  <name>" or "<hash> *<name>").
fn listed_hash(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == file && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    })
}

fn clean_base(base: Option<&str>) -> String {
    let b = base.map(str::trim).filter(|b| b.starts_with("https://")).unwrap_or(DEFAULT_BASE);
    b.trim_end_matches('/').to_string()
}

/// Left behind on Windows, where a running program can be renamed but not deleted.
fn old_copy(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// A name to move the running program aside to. `name.old` if it is free, else `name.old1`, `name.old2`...
/// A held-open file (a process still running LS Code) counts as "not free" because on Windows it
/// cannot be removed, which would leave the name in the way of the rename.
fn free_old_name(exe: &Path) -> PathBuf {
    let plain = old_copy(exe);
    if !plain.exists() {
        return plain;
    }
    let base = exe.file_name().unwrap_or_default().to_string_lossy().to_string();
    for n in 1..100 {
        let candidate = exe.with_file_name(format!("{base}.old{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    // Every name is taken (100 old copies still around): the plain one is the best we have, and the
    // caller reports the failure plainly instead of looping.
    plain
}

/// Removes the previous version and stale half-finished downloads left by earlier updates.
/// Single directory pass, checking filename prefixes before issuing any metadata syscalls.
pub fn cleanup() {
    let Some(exe) = exe_path() else { return };
    let _ = std::fs::remove_file(old_copy(&exe));
    let Some(dir) = exe.parent() else { return };
    let base = exe.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let stem = exe.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let old_prefix = format!("{base}.old");
    let new_prefix = format!("{stem}.new");
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !base.is_empty() && name.starts_with(&old_prefix) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let ours = !stem.is_empty() && name.strip_prefix(&new_prefix).is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()));
        if ours {
            let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 3600);
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// The name a download is kept under until it is checked and swapped in: next to the program, so the
/// swap is a rename on the same disk, and with this process's number in it, so two copies of LS Code
/// updating at once do not write the same file. It keeps the .exe ending so that it can be run.
fn staged_name(exe: &Path) -> PathBuf {
    let stem = exe.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let ext = exe.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    exe.with_file_name(format!("{stem}.new{}{ext}", std::process::id()))
}

/// Removes downloads an earlier update left half done. Only ones over an hour old, so that an
/// update another copy of LS Code is in the middle of is left alone.
fn clean_staged(exe: &Path) {
    let (Some(dir), Some(stem)) = (exe.parent(), exe.file_stem().map(|s| s.to_string_lossy().to_string())) else { return };
    let new_prefix = format!("{stem}.new");
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let ours = name.strip_prefix(&new_prefix).is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()));
        if !ours {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 3600);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Ends the writing of a download: all of it on disk (a power cut must not leave half a file), the
/// file closed, and marked as a program. It has to be closed before it is tried out: Linux and
/// Windows both refuse to start a program while anything still has its file open for writing
/// ("text file busy" on Linux, "used by another process" on Windows). The update tried it out with
/// the file still open from 0.38.1 to 0.41.0, so in those versions no update worked on either.
fn finish_staged(out: std::fs::File, staged: &Path, exe: &Path) -> std::io::Result<()> {
    out.sync_all()?;
    drop(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(exe).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o755) | 0o100;
        std::fs::set_permissions(staged, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (staged, exe);
    Ok(())
}

/// Whether a program could not be started because something else holds its file for a moment. On
/// Linux a command LS Code started while the download was being written keeps a copy of the open
/// file for an instant ("text file busy"); on Windows a virus scanner reading the new file can
/// shut everyone else out while it does (error 32).
fn held_for_a_moment(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::ExecutableFileBusy || (cfg!(windows) && e.raw_os_error() == Some(32))
}

/// What the program at `path` prints when it is started with `arg`, or none when it does not start
/// or ends with a failure.
pub(crate) fn printed_by(path: &Path, arg: &str) -> Option<String> {
    let mut tries = 0;
    let out = loop {
        match std::process::Command::new(path).arg(arg).stdin(std::process::Stdio::null()).quiet().output() {
            Ok(out) => break out,
            // Worth three seconds of patience before it counts as a program that does not start.
            Err(e) if held_for_a_moment(&e) && tries < 30 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    };
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// The version the program at `path` says it is ("0.38.0"), or none when it does not start.
pub(crate) fn version_of(path: &Path) -> Option<String> {
    printed_by(path, "--version")?.split_whitespace().last().map(str::to_string)
}

/// The one line that installs LS Code afresh on this system, for when an update cannot do it.
fn install_command() -> &'static str {
    if cfg!(windows) { "irm https://lessstrict.com/install | iex" } else { "curl -fsSL https://lessstrict.com/install | sh" }
}

/// The version of the program at `path`, asked from the program itself (" 0.3.0", or empty).
pub fn version_label(path: &Path) -> String {
    std::process::Command::new(path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .quiet()
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().last().map(|v| format!(" {v}")))
        .unwrap_or_default()
}

/// What the file operation failed on, in words a user can act on. A file that exists already or is
/// not writable is a different problem from a missing folder, and a name that exists is a different
/// one again (an earlier update left it, or a running copy of LS Code still has it open).
fn write_error(e: &std::io::Error, dir: &Path) -> String {
    let why = match e.kind() {
        std::io::ErrorKind::PermissionDenied => {
            if cfg!(windows) {
                "the folder or the program is not writable. If LS Code was installed for all users, run the update with administrator rights".to_string()
            } else {
                "the folder or the program is not writable. If LS Code was installed for all users, run the update with sudo; if a package manager installed it, update it there".to_string()
            }
        }
        std::io::ErrorKind::AlreadyExists => {
            "a file from an earlier update is still in the way. Close every LS Code window and run the update again".to_string()
        }
        std::io::ErrorKind::NotFound => "the folder is gone. Install LS Code again".to_string(),
        // Windows: the file is open in another program (32), most often a virus scanner looking at it.
        _ if e.raw_os_error() == Some(32) => "another program has the file open (a virus scanner, often). Wait a moment and run the update again".to_string(),
        std::io::ErrorKind::StorageFull => "the disk is full. Free some space and run the update again".to_string(),
        _ => "the file could not be written. Close every LS Code window and run the update again".to_string(),
    };
    format!("Could not update LS Code in {}: {why}.", dir.display())
}

/// The largest download taken for a build. Real ones are a small fraction of this.
const MAX_BYTES: u64 = 300 * 1024 * 1024;

/// What went wrong reaching the download server, in plain words.
fn net_error(e: &reqwest::Error, doing: &str) -> anyhow::Error {
    if e.is_timeout() {
        anyhow::anyhow!("The download server took too long while {doing}. Check your connection and try again.")
    } else if e.is_connect() {
        anyhow::anyhow!("Could not reach the download server. Check your internet connection (and your proxy, if you use one) and try again.")
    } else {
        anyhow::anyhow!("Something went wrong while {doing}. Try again in a moment.")
    }
}

/// Updates this program. `latest` is the newest version the server has named, when it has: the
/// build is then taken from that version's own folder, and nothing is done when it is not newer
/// than this one. Without it, the newest published build is compared by checksum.
pub async fn run(base: Option<&str>, latest: Option<&str>) -> Result<Outcome> {
    // A development build must never replace itself with a release: the release talks to the real
    // site, and whatever was being tried out locally would then run against real accounts.
    if cfg!(debug_assertions) {
        bail!("This is a development build, which does not update itself.");
    }
    // The Store copy lives in a folder only the Store may change.
    if crate::store::packaged() {
        bail!("{}", crate::store::UPDATE_NOTE);
    }
    let running = crate::api::VERSION;
    let latest = latest.map(|v| v.trim().trim_start_matches('v')).filter(|v| !v.is_empty());
    if latest.is_some_and(|v| !newer(v, running)) {
        return Ok(Outcome::Current);
    }
    let base = clean_base(base);
    let file = asset_name()?;
    let exe = exe_path().context("Could not find where LS Code is installed.")?;
    let dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    let denied = |e: std::io::Error| anyhow::anyhow!(write_error(&e, &dir));

    // Before anything is downloaded: can a file be made next to the program at all? A copy in a folder
    // that needs more rights fails here, in a moment, instead of after the whole download.
    clean_staged(&exe);
    let staged = staged_name(&exe);
    let _ = std::fs::remove_file(&staged);
    let out = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged).map_err(denied)?;
    // The open file is handed over for good: it is closed in there, before the download is tried out.
    let result = fetch_and_swap(&base, latest, &file, &exe, &staged, out, running).await;
    if !matches!(result, Ok(Outcome::Updated { .. })) {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

async fn fetch_and_swap(base: &str, latest: Option<&str>, file: &str, exe: &Path, staged: &Path, mut out: std::fs::File, running: &str) -> Result<Outcome> {
    use std::io::Write;
    let dir = exe.parent().unwrap_or(Path::new("."));
    let denied = |e: std::io::Error| anyhow::anyhow!(write_error(&e, dir));
    let http = crate::settings::http_client()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(45))
        .timeout(std::time::Duration::from_secs(15 * 60))
        .build()?;
    // A named version comes from its own folder, which never changes once published.
    let folder = match latest {
        Some(v) => format!("v{v}"),
        None => "latest".to_string(),
    };

    let sums = http.get(format!("{base}/{folder}/SHA256SUMS")).send().await.map_err(|e| net_error(&e, "checking for a newer version"))?;
    if !sums.status().is_success() {
        bail!("The download server is not answering properly right now. Try again later.");
    }
    let sums = sums.bytes().await.map_err(|e| net_error(&e, "checking for a newer version"))?;
    // Nothing in the list is believed until the list itself is shown to be ours.
    let signature = http.get(format!("{base}/{folder}/SHA256SUMS.sig")).send().await.map_err(|e| net_error(&e, "checking for a newer version"))?;
    if !signature.status().is_success() {
        bail!("This release is not signed, so it was not installed. Nothing was changed. If this keeps happening, install LS Code again from lessstrict.com.");
    }
    let signature = signature.bytes().await.map_err(|e| net_error(&e, "checking for a newer version"))?;
    if !signed_by_us(&sums, &signature) {
        bail!("The download did not carry LS Code's signature, so it was not installed. Nothing was changed. If this keeps happening, install LS Code again from lessstrict.com.");
    }
    let sums = String::from_utf8_lossy(&sums).to_string();
    let Some(want) = listed_hash(&sums, file) else { bail!("The newest release has no build for this system ({file}) yet.") };

    let current = std::fs::read(exe).map_err(|_| anyhow::anyhow!("Could not read the installed program at {}.", exe.display()))?;
    if sha256_hex(&current) == want {
        return Ok(Outcome::Current);
    }

    let mut res = http.get(format!("{base}/{folder}/{file}")).send().await.map_err(|e| net_error(&e, "downloading the new version"))?;
    if !res.status().is_success() {
        bail!("The new version could not be downloaded right now. Try again later.");
    }
    if res.content_length().is_some_and(|n| n > MAX_BYTES) {
        bail!("The download is far larger than LS Code should be, so nothing was changed.");
    }
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    while let Some(chunk) = res.chunk().await.map_err(|e| net_error(&e, "downloading the new version"))? {
        size += chunk.len() as u64;
        if size > MAX_BYTES {
            bail!("The download is far larger than LS Code should be, so nothing was changed.");
        }
        hasher.update(&chunk);
        out.write_all(&chunk).map_err(denied)?;
    }
    if hex(&hasher.finalize()) != want {
        bail!("The download did not match its checksum, so nothing was changed. Try again.");
    }
    // On disk for real, and closed, before it is tried out and takes the program's place.
    finish_staged(out, staged, exe).map_err(denied)?;
    // Try it before it goes in: it has to start, and it must not be older than what is running (a
    // server that hands out an old build must not be able to take a fix away again).
    let staged_owned = staged.to_path_buf();
    let got = tokio::task::spawn_blocking(move || version_of(&staged_owned)).await.ok().flatten();
    let version = match got {
        None => bail!("The new version did not start on this computer, so nothing was changed. Your current version keeps working. To install the new version another way, run: {}", install_command()),
        Some(v) if newer(running, &v) => bail!("The download server offered an older version ({v}) than the one you have ({running}), so nothing was changed."),
        Some(v) => v,
    };
    // Never at the same moment as `lscode install` or the launcher changing this folder.
    let at = dir.to_path_buf();
    let held = tokio::task::spawn_blocking(move || crate::install::hold_for_update(&at)).await.unwrap_or(Ok(None));
    let Ok(held) = held else {
        bail!("LS Code's folder is being changed by an install right now, so nothing was changed. Try again in a moment.");
    };

    if cfg!(windows) {
        // A file that is held open by a running copy of LS Code can be renamed but not deleted, and
        // the fixed .old name may exist already from a previous update (a process still using it can
        // keep it there indefinitely). Use the plain name if it is free, else a unique one.
        let old = free_old_name(exe);
        std::fs::rename(exe, &old).map_err(denied)?;
        if let Err(e) = std::fs::rename(staged, exe) {
            // Put the working program back rather than leave nothing in its place.
            let _ = std::fs::rename(&old, exe);
            return Err(denied(e));
        }
    } else {
        std::fs::rename(staged, exe).map_err(denied)?;
    }
    if held.is_some() {
        let at = dir.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || crate::install::updated(&at, &version)).await;
    }
    drop(held);
    Ok(Outcome::Updated { path: exe.to_path_buf() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_checksum_list_styles() {
        let h = "a".repeat(64);
        let sums = format!("{h} *lscode-windows-x64.exe\n{}  lscode-linux-x64\nnot-a-hash  lscode-macos-arm64\n", "B".repeat(64));
        assert_eq!(listed_hash(&sums, "lscode-windows-x64.exe"), Some(h));
        assert_eq!(listed_hash(&sums, "lscode-linux-x64"), Some("b".repeat(64)));
        assert_eq!(listed_hash(&sums, "lscode-macos-arm64"), None);
        assert_eq!(listed_hash(&sums, "lscode-linux-arm64"), None);
    }

    #[test]
    fn asset_name_distinguishes_linux_desktop_from_headless_cli() {
        let name = asset_name().expect("supported platform");
        if cfg!(windows) {
            assert!(name.starts_with("lscode-windows-") && name.ends_with(".exe"), "got {name}");
        } else if cfg!(target_os = "macos") {
            assert!(name.starts_with("lscode-macos-") && !name.ends_with("-desktop"), "got {name}");
        } else if cfg!(target_os = "linux") {
            if cfg!(feature = "desktop") {
                assert!(name.starts_with("lscode-linux-") && name.ends_with("-desktop"), "got {name}");
            } else {
                assert!(name.starts_with("lscode-linux-") && !name.ends_with("-desktop"), "got {name}");
            }
        }
    }

    #[test]
    fn a_leftover_old_file_does_not_stop_the_update() {
        let dir = std::env::temp_dir().join(format!("lscode-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("lscode.exe");
        std::fs::write(&exe, b"old program").unwrap();
        // The previous update's copy is still there, as it is while an older LS Code has it open.
        let existing = old_copy(&exe);
        std::fs::write(&existing, b"older program").unwrap();
        let chosen = free_old_name(&exe);
        assert_ne!(chosen, existing, "it must not rename onto an existing file (the Windows 'Access is denied' bug)");
        assert_eq!(chosen, exe.with_file_name("lscode.exe.old1"));
        // The slot is free, so the move actually happens.
        std::fs::rename(&exe, &chosen).unwrap();
        assert!(chosen.exists() && !exe.exists());
        // With the plain .old file still there (an older process still holds it), the next update takes
        // the next free slot rather than failing on the same file again.
        let second = free_old_name(&exe);
        assert_eq!(second, exe.with_file_name("lscode.exe.old2"));
        // Once the older process has gone and its file is deleted, the plain name comes back into use.
        std::fs::remove_file(&existing).unwrap();
        assert_eq!(free_old_name(&exe), old_copy(&exe));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_errors_say_what_to_do() {
        let dir = Path::new("C:\\Users\\me\\bin");
        // Each system is told the way that works on it.
        let rights = if cfg!(windows) { "administrator rights" } else { "sudo" };
        assert!(write_error(&std::io::Error::from(std::io::ErrorKind::PermissionDenied), dir).contains(rights));
        assert!(write_error(&std::io::Error::from(std::io::ErrorKind::AlreadyExists), dir).contains("Close every LS Code window"));
        assert!(write_error(&std::io::Error::from(std::io::ErrorKind::NotFound), dir).contains("Install LS Code again"));
        let other = write_error(&std::io::Error::other("os error 1392: gibberish"), dir);
        assert!(!other.contains("gibberish") && other.contains("run the update again"), "raw system text is not shown: {other}");
    }

    #[test]
    fn versions_compare_as_numbers_and_try_out_builds_sort_below_the_release() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("v0.38.1", "0.38.0"));
        assert!(!newer("0.38.0", "0.38.0"));
        assert!(!newer("0.38.0", "0.38"), "the same version written shorter is not older");
        assert!(newer("0.39.0", "0.39.0-beta.1"), "a finished release is newer than its try-out builds");
        assert!(!newer("0.39.0-beta.1", "0.39.0"));
        assert!(newer("0.39.0-beta.1", "0.38.9"));
        assert!(!newer("0.38.0-rc1", "0.38.0"));
        assert!(!newer("nonsense", "0.1.0"));
    }

    #[test]
    fn only_a_released_copy_that_is_behind_updates_itself() {
        assert!(allowed(false, false, "0.39.0", "0.38.0"));
        assert!(!allowed(true, false, "0.39.0", "0.38.0"), "a development build never replaces itself");
        assert!(!allowed(false, true, "0.39.0", "0.38.0"), "the Store updates its own copy");
        assert!(!allowed(false, false, "0.38.0", "0.38.0"));
        assert!(!allowed(false, false, "0.37.3", "0.38.0"), "never back to an older version");
    }

    #[test]
    fn a_half_done_download_is_cleaned_up_once_it_is_old() {
        let dir = std::env::temp_dir().join(format!("lscode-staged-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("lscode.exe");
        let staged = staged_name(&exe);
        let name = staged.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("lscode.new") && name.ends_with(".exe"), "{name}");
        std::fs::write(&staged, b"half").unwrap();
        std::fs::write(dir.join("lscode.newer-notes.txt"), b"mine").unwrap();
        clean_staged(&exe);
        assert!(staged.exists(), "one that is being written right now is left alone");
        assert!(dir.join("lscode.newer-notes.txt").exists(), "and so is a file that only looks similar");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_download_can_be_started_once_it_is_written() {
        // The way a download goes, with this test program standing in for the new LS Code: made next
        // to the program, written through an open file, finished, then started. Linux and Windows
        // refuse the start unless the file was closed first, which is how every update on both
        // failed from 0.38.1 to 0.41.0.
        let dir = std::env::temp_dir().join(format!("lscode-start-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let me = std::env::current_exe().unwrap();
        let exe = dir.join(if cfg!(windows) { "lscode.exe" } else { "lscode" });
        std::fs::copy(&me, &exe).unwrap();
        let staged = staged_name(&exe);
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged).unwrap();
        std::io::Write::write_all(&mut out, &std::fs::read(&me).unwrap()).unwrap();
        finish_staged(out, &staged, &exe).unwrap();
        let said = printed_by(&staged, "--list");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(said.is_some_and(|s| s.contains("a_download_can_be_started_once_it_is_written")), "the written download could not be started");
    }

    #[test]
    fn a_program_that_is_not_there_or_fails_counts_as_not_starting() {
        let dir = std::env::temp_dir().join(format!("lscode-nostart-test-{}", std::process::id()));
        assert_eq!(version_of(&dir.join("nothing-here")), None);
        // A program that starts and then says it failed (an argument the test program does not know).
        assert_eq!(printed_by(&std::env::current_exe().unwrap(), "--no-such-switch-at-all"), None);
        assert!(install_command().contains("https://lessstrict.com/install"));
        // Only "someone else has the file for a moment" is waited for, never a real failure.
        assert!(held_for_a_moment(&std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy)));
        assert_eq!(held_for_a_moment(&std::io::Error::from_raw_os_error(32)), cfg!(windows));
        assert!(!held_for_a_moment(&std::io::Error::from(std::io::ErrorKind::NotFound)));
        assert!(!held_for_a_moment(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)));
    }

    #[test]
    fn a_checksum_list_with_windows_line_ends_is_read() {
        let h = "c".repeat(64);
        assert_eq!(listed_hash(&format!("{h}  lscode-linux-x64\r\n"), "lscode-linux-x64"), Some(h));
    }

    #[test]
    fn only_a_list_signed_with_the_release_key_is_believed() {
        // Signed once with the real key, with the same command the release workflow uses.
        let signature = unhex("b599e268464de8be634dd7a1532df60eeede9cb779b58fa3bc0bae2f1bc95d5b4cc569911a207c03bc9ca25d36c517f0f6614edd99d561a3c3714986141cf006").unwrap();
        assert!(signed_by_us(b"lscode signing self-test\n", &signature));
        assert!(!signed_by_us(b"lscode signing self-test!\n", &signature), "one changed byte and it no longer counts");
        let mut other = signature.clone();
        other[10] ^= 1;
        assert!(!signed_by_us(b"lscode signing self-test\n", &other));
        assert!(!signed_by_us(b"lscode signing self-test\n", b""));
        assert_eq!(unhex(RELEASE_KEY).map(|k| k.len()), Some(32));
    }

    #[test]
    fn only_https_download_addresses_are_used() {
        assert_eq!(clean_base(Some("https://dl.example.com/lscode/")), "https://dl.example.com/lscode");
        assert_eq!(clean_base(Some("http://evil.example.com")), DEFAULT_BASE);
        assert_eq!(clean_base(None), DEFAULT_BASE);
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn install_source_routes_store_and_direct_installs_properly() {
        let store = build_install_source(true, false, false, None, false);
        assert!(store.store);
        assert!(!store.can_self_update);
        assert_eq!(store.kind, "microsoft_store");
        assert_eq!(store.store_uri.as_deref(), Some(crate::store::STORE_URI));
        assert_eq!(store.update_url, crate::store::STORE_WEB_URL);

        let direct = build_install_source(false, false, false, None, false);
        assert!(!direct.store);
        assert!(direct.can_self_update);
        assert_eq!(direct.kind, "direct");
        assert_eq!(direct.store_uri, None);
        assert_eq!(direct.update_url, RELEASES_URL);

        let local = build_install_source(false, true, false, Some("0.59.0".to_string()), true);
        assert_eq!(local.kind, "local_install");
        assert!(local.can_self_update);
        assert_eq!(local.staged_version.as_deref(), Some("0.59.0"));
        assert!(local.replaced_on_disk);
    }

    #[test]
    fn pick_latest_chooses_higher_normalized_version() {
        assert_eq!(pick_latest(Some("0.58.0"), Some("v0.59.0")), Some("0.59.0".to_string()));
        assert_eq!(pick_latest(Some("v0.60.0"), Some("0.59.0")), Some("0.60.0".to_string()));
        assert_eq!(pick_latest(None, Some("v0.58.1")), Some("0.58.1".to_string()));
        assert_eq!(pick_latest(Some("bad"), Some("v0.58.0")), Some("0.58.0".to_string()));
        assert_eq!(pick_latest(None, None), None);
    }
}
