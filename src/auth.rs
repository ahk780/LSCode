//! Signing this device in and keeping its token.
//!
//! The token lives in the operating system's keychain (Windows Credential Manager, macOS Keychain,
//! the Secret Service on Linux). On machines without one (a bare server, a container) it falls back
//! to a file only the current user can read.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow, bail};

use crate::api::{Api, ApiError, base_url, into_anyhow};
use crate::settings::{ensure_home, home_dir};

#[cfg(not(test))]
const SERVICE: &str = "lscode";
/// Safety TTL for a cached signed-in token so even an out-of-band OS Credential Manager edit
/// (made outside LS Code) is picked up automatically, while normal signed-in hot paths avoid IPC.
const TOKEN_CACHE_TTL: Duration = Duration::from_secs(30);

struct CachedToken {
    home: PathBuf,
    account: String,
    rev: Option<String>,
    fallback_mtime: Option<SystemTime>,
    fetched_at: Instant,
    token: String,
}

/// Process-local cache for a *present* OS keychain token.
///
/// Keyed by `(home_dir, account, auth_rev, fallback_mtime)` with a short TTL, and **never**
/// caches `None`: when a fresh machine launches the daemon before sign-in, the daemon must see
/// the newly saved token the instant any other process (Desktop Window or CLI) finishes login.
static TOKEN_CACHE: LazyLock<RwLock<Option<CachedToken>>> = LazyLock::new(|| RwLock::new(None));

pub fn invalidate_token_cache() {
    if let Ok(mut w) = TOKEN_CACHE.write() {
        *w = None;
    }
}

fn auth_rev_path() -> PathBuf {
    home_dir().join("auth.rev")
}

fn read_auth_rev() -> Option<String> {
    std::fs::read_to_string(auth_rev_path()).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn bump_auth_rev() {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let stamp = format!("{nanos}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    if ensure_home().is_ok() {
        let path = auth_rev_path();
        let tmp = path.with_extension(format!("rev.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &stamp).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &stamp);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn fallback_mtime() -> Option<SystemTime> {
    std::fs::metadata(fallback_path()).ok().and_then(|m| m.modified().ok())
}

/// Tokens for different servers (only possible in development builds) never mix.
fn account() -> String {
    let base = base_url();
    if base == "https://lessstrict.com" { "device-token".to_string() } else { format!("device-token@{base}") }
}

fn fallback_path() -> PathBuf {
    home_dir().join("credentials")
}

fn entry() -> Option<keyring::Entry> {
    // Tests run against isolated `TEST_HOME` directories and must never read or mutate the host's real OS keychain.
    #[cfg(test)]
    {
        return None;
    }
    #[cfg(not(test))]
    keyring::Entry::new(SERVICE, &account()).ok()
}

pub fn load_token() -> Option<String> {
    if let Ok(t) = std::env::var("LSCODE_TOKEN") {
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    let home = home_dir();
    let acct = account();
    let rev = read_auth_rev();
    let fb_mtime = fallback_mtime();
    if let Ok(r) = TOKEN_CACHE.read() {
        if let Some(c) = r.as_ref() {
            if c.home == home
                && c.account == acct
                && c.rev == rev
                && c.fallback_mtime == fb_mtime
                && c.fetched_at.elapsed() < TOKEN_CACHE_TTL
            {
                return Some(c.token.clone());
            }
        }
    }
    let found = if let Some(t) = entry().and_then(|e| e.get_password().ok()).filter(|t| !t.is_empty()) {
        Some(t)
    } else {
        std::fs::read_to_string(fallback_path()).ok().and_then(|text| {
            text.lines()
                .find_map(|l| l.split_once('=').filter(|(k, _)| *k == acct).map(|(_, v)| v.trim().to_string()))
                .filter(|t| !t.is_empty())
        })
    };
    if let Ok(mut w) = TOKEN_CACHE.write() {
        *w = found.as_ref().map(|token| CachedToken {
            home,
            account: acct,
            rev,
            fallback_mtime: fb_mtime,
            fetched_at: Instant::now(),
            token: token.clone(),
        });
    }
    found
}

/// Returns where the token ended up, for the sign-in message.
pub fn save_token(token: &str) -> Result<&'static str> {
    invalidate_token_cache();
    if let Some(e) = entry() {
        if e.set_password(token).is_ok() && e.get_password().map(|t| t == token).unwrap_or(false) {
            let _ = remove_fallback();
            bump_auth_rev();
            return Ok("your system keychain");
        }
    }
    ensure_home()?;
    let path = fallback_path();
    let want = account();
    let mut lines: Vec<String> = std::fs::read_to_string(&path).unwrap_or_default().lines().filter(|l| !l.starts_with(&format!("{want}="))).map(str::to_string).collect();
    lines.push(format!("{want}={token}"));
    write_private(&path, &(lines.join("\n") + "\n"))?;
    bump_auth_rev();
    Ok("a private file in ~/.lscode")
}

pub fn clear_token() -> Result<()> {
    invalidate_token_cache();
    if let Some(e) = entry() {
        let _ = e.delete_credential();
    }
    let res = remove_fallback();
    bump_auth_rev();
    res
}

fn remove_fallback() -> Result<()> {
    let path = fallback_path();
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(()) };
    let want = format!("{}=", account());
    let rest: Vec<&str> = text.lines().filter(|l| !l.starts_with(&want)).collect();
    if rest.is_empty() {
        let _ = std::fs::remove_file(&path);
        Ok(())
    } else {
        write_private(&path, &(rest.join("\n") + "\n"))
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, content: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, content: &str) -> Result<()> {
    // The file sits in the user's profile folder, which other accounts cannot read by default.
    std::fs::write(path, content)?;
    Ok(())
}

/// `lscode login`. With LSCODE_SETUP_CODE set (the install link does that) it signs in without
/// asking anything; otherwise it shows a code to approve in the browser.
pub async fn login() -> Result<()> {
    let api = Api::new(None)?;
    let code = std::env::var("LSCODE_SETUP_CODE").map(|c| c.trim().to_string()).unwrap_or_default();
    // A computer that is signed in stays signed in. The install link's code is only a way in: it
    // works once and runs out after a few minutes, and none of that touches a sign-in that exists.
    // So an old command run again changes nothing, and a new one does not add a second device.
    if std::env::var("LSCODE_TOKEN").is_err() {
        if let Some(saved) = load_token() {
            if let Ok(remote) = Api::new(Some(saved))?.config().await {
                println!("This computer is already signed in as {}, and it stays signed in.", remote.account.email);
                if code.is_empty() {
                    println!("To use another account, run `lscode logout` first.");
                }
                return Ok(());
            }
        }
    }
    if !code.is_empty() {
        let done = match api.exchange_setup_code(&code).await {
            Ok(d) => d,
            // The server's own sentence already says what to do next (make a new command, or `lscode login`).
            Err(e) => bail!("{e} (The code in an install command works once, for 15 minutes.)"),
        };
        let place = save_token(&done.token)?;
        crate::daemon::notify_auth_changed().await;
        println!("Signed in as {}. This computer stays signed in until you remove it on your LS Code page or run `lscode logout`. The device token is stored in {place}.", done.email);
        return Ok(());
    }

    let start = api.login_start().await.map_err(into_anyhow)?;
    println!();
    println!("  To sign in, open this page:   {}", start.verification_url);
    println!("  and confirm this code:        {}", start.user_code);
    println!();
    if open::that(&start.verification_url_complete).is_ok() {
        println!("  Your browser should open by itself. Waiting for you to approve...");
    } else {
        println!("  Waiting for you to approve...");
    }

    let deadline = Instant::now() + Duration::from_secs(start.expires_in.max(60));
    let wait = Duration::from_secs(start.interval.clamp(2, 15));
    loop {
        tokio::time::sleep(wait).await;
        if Instant::now() > deadline {
            bail!("The code ran out of time. Run `lscode login` again.");
        }
        match api.login_poll(&start.device_code).await {
            Ok(p) => match p.status.as_str() {
                "approved" => {
                    let token = p.token.ok_or_else(|| anyhow!("The server approved the sign-in but sent no token. Try again."))?;
                    let place = save_token(&token)?;
                    crate::daemon::notify_auth_changed().await;
                    println!();
                    println!("Signed in as {}. The device token is stored in {place}.", p.email.unwrap_or_default());
                    return Ok(());
                }
                "denied" => bail!("The sign-in was refused in the browser."),
                "expired" => bail!("The code ran out of time. Run `lscode login` again."),
                _ => {}
            },
            // A dropped connection while waiting is not a reason to give up.
            Err(ApiError::Network(_)) => {}
            Err(e) if e.status() == 429 => tokio::time::sleep(Duration::from_secs(5)).await,
            Err(e) => return Err(into_anyhow(e)),
        }
    }
}

/// Removes the sign-in here and on the account. Returns false when the account could not be reached,
/// in which case the device is still listed there.
pub async fn sign_out() -> Result<bool> {
    let removed = match load_token() {
        Some(t) => Api::new(Some(t))?.device_logout().await.is_ok(),
        None => true,
    };
    clear_token()?;
    crate::daemon::notify_auth_changed().await;
    Ok(removed)
}

pub async fn logout() -> Result<()> {
    if sign_out().await? {
        println!("Signed out. This computer is removed from your account.");
    } else {
        println!("Signed out on this computer. The account could not be reached, so remove the device at {}/dashboard/lscode", base_url());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_token_never_caches_missing_and_tracks_cross_process_changes() {
        let dir = std::env::temp_dir().join(format!("lscode-auth-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        invalidate_token_cache();

        // 1. Daemon boots on a brand-new machine before login: load_token returns None.
        assert_eq!(load_token(), None);

        // 2. Another process (Desktop Window) writes credentials & bumps auth.rev WITHOUT
        //    calling `invalidate_token_cache()` in this process.
        std::fs::write(dir.join("credentials"), format!("{}=lsk_fresh_1\n", account())).unwrap();
        std::fs::write(dir.join("auth.rev"), "rev-1").unwrap();
        assert_eq!(load_token().as_deref(), Some("lsk_fresh_1"));

        // 3. Another process switches accounts / updates token and bumps auth.rev.
        std::fs::write(dir.join("credentials"), format!("{}=lsk_fresh_2\n", account())).unwrap();
        std::fs::write(dir.join("auth.rev"), "rev-2").unwrap();
        assert_eq!(load_token().as_deref(), Some("lsk_fresh_2"));

        // 4. Another process signs out (deletes credentials + bumps auth.rev).
        let _ = std::fs::remove_file(dir.join("credentials"));
        std::fs::write(dir.join("auth.rev"), "rev-3").unwrap();
        assert_eq!(load_token(), None);

        // 5. Same-process save_token / clear_token round-trip works and writes auth.rev.
        save_token("lsk_local_3").unwrap();
        assert_eq!(load_token().as_deref(), Some("lsk_local_3"));
        assert!(dir.join("auth.rev").is_file());
        clear_token().unwrap();
        assert_eq!(load_token(), None);

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
