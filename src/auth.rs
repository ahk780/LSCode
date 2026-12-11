//! Signing this device in and keeping its token.
//!
//! The token lives in the operating system's keychain (Windows Credential Manager, macOS Keychain,
//! the Secret Service on Linux). On machines without one (a bare server, a container) it falls back
//! to a file only the current user can read.

use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use crate::api::{Api, ApiError, base_url, into_anyhow};
use crate::settings::{ensure_home, home_dir};

const SERVICE: &str = "lscode";

/// Process-local cache for the OS keychain token (keyed by `(home_dir, account)`) so repeated
/// daemon/session checks avoid blocking Credential Manager / Secret Service IPC round-trips.
static TOKEN_CACHE: LazyLock<RwLock<Option<((PathBuf, String), Option<String>)>>> = LazyLock::new(|| RwLock::new(None));

fn invalidate_token_cache() {
    if let Ok(mut w) = TOKEN_CACHE.write() {
        *w = None;
    }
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
    keyring::Entry::new(SERVICE, &account()).ok()
}

pub fn load_token() -> Option<String> {
    if let Ok(t) = std::env::var("LSCODE_TOKEN") {
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    let cache_key = (home_dir(), account());
    if let Ok(r) = TOKEN_CACHE.read() {
        if let Some((k, v)) = r.as_ref() {
            if *k == cache_key {
                return v.clone();
            }
        }
    }
    let found = if let Some(t) = entry().and_then(|e| e.get_password().ok()).filter(|t| !t.is_empty()) {
        Some(t)
    } else {
        std::fs::read_to_string(fallback_path()).ok().and_then(|text| {
            let want = account();
            text.lines()
                .find_map(|l| l.split_once('=').filter(|(k, _)| *k == want).map(|(_, v)| v.trim().to_string()))
                .filter(|t| !t.is_empty())
        })
    };
    if let Ok(mut w) = TOKEN_CACHE.write() {
        *w = Some((cache_key, found.clone()));
    }
    found
}

/// Returns where the token ended up, for the sign-in message.
pub fn save_token(token: &str) -> Result<&'static str> {
    invalidate_token_cache();
    if let Some(e) = entry() {
        if e.set_password(token).is_ok() && e.get_password().map(|t| t == token).unwrap_or(false) {
            let _ = remove_fallback();
            return Ok("your system keychain");
        }
    }
    ensure_home()?;
    let path = fallback_path();
    let want = account();
    let mut lines: Vec<String> = std::fs::read_to_string(&path).unwrap_or_default().lines().filter(|l| !l.starts_with(&format!("{want}="))).map(str::to_string).collect();
    lines.push(format!("{want}={token}"));
    write_private(&path, &(lines.join("\n") + "\n"))?;
    Ok("a private file in ~/.lscode")
}

pub fn clear_token() -> Result<()> {
    invalidate_token_cache();
    if let Some(e) = entry() {
        let _ = e.delete_credential();
    }
    remove_fallback()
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
