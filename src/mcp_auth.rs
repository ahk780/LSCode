//! Signing in to an MCP server on the web.
//!
//! Some servers do not take a pasted token: they send the user to a page in the browser to say yes,
//! and hand LS Code a token of its own afterwards (OAuth 2.1, the way the MCP specification lays it
//! out). `sign_in` does that once: it finds out where the server's sign-in lives, introduces LS
//! Code there, opens the page, waits for the browser to come back to a port on this computer, and
//! keeps what it is given in `~/.lscode/mcp-auth.json`. From then on the token goes with every
//! request, and is renewed quietly when it runs out.
//!
//! What protects the user here: the page's answer is only taken on 127.0.0.1 and only with the
//! one-time `state` this run made up; the code it carries is useless without the secret half of a
//! pair made for this run (PKCE), and a server that does not say it checks that pair is not signed
//! in to; what a server says about its sign-in is only believed when it is about that server; a
//! token is only ever sent to the address it was given for, and never follows a redirect elsewhere.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::settings::{ensure_home, home_dir};

/// How long the user has to finish in the browser.
const WAIT_FOR_USER: Duration = Duration::from_secs(300);
const STEP_TIMEOUT: Duration = Duration::from_secs(20);
/// The most a browser's request to the waiting port may be before its blank line.
const MAX_CALLBACK_BYTES: usize = 32 * 1024;

/// What is kept for one server after signing in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Saved {
    /// The server's address when the user signed in. A token is never sent anywhere else.
    pub url: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub token_endpoint: String,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Seconds since 1970 after which the token is no good. None when the server did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// The name the server goes by at its sign-in (the `resource` a token is asked for). None in a
    /// file from before this was kept: the address is used then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
}

fn path() -> std::path::PathBuf {
    home_dir().join("mcp-auth.json")
}

const UNREADABLE: &str = "the file that keeps sign-ins (~/.lscode/mcp-auth.json) cannot be read, so it was left as it is. Delete that file and sign in again";

/// Every kept sign-in. No file is none; a file that cannot be read is an error, so that it is
/// never written over with less than it held.
fn load_all() -> Result<BTreeMap<String, Saved>, String> {
    match std::fs::read_to_string(path()) {
        Ok(text) if text.trim().is_empty() => Ok(BTreeMap::new()),
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| UNREADABLE.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(_) => Err(UNREADABLE.to_string()),
    }
}

/// Writes a file that may hold secrets: under a name of its own first, readable by its owner only
/// from the moment it exists, then moved into place whole.
pub(crate) fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = file.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        how.mode(0o600);
    }
    let done = (|| {
        let mut f = how.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        let _ = f.sync_all();
        drop(f);
        let mut last = None;
        for attempt in 0..8u64 {
            match std::fs::rename(&tmp, file) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(15 + attempt * 5));
                }
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

fn save_all(all: &BTreeMap<String, Saved>) -> Result<(), String> {
    ensure_home().map_err(|_| "the settings folder could not be made".to_string())?;
    let text = serde_json::to_string_pretty(all).map_err(|_| "the sign-in could not be saved".to_string())?;
    write_private(&path(), &text).map_err(|_| "the sign-in could not be saved (is the disk full, or the settings folder read-only?)".to_string())
}

/// The sign-in kept for a server, when it was made for this address.
pub fn saved(name: &str, url: &str) -> Option<Saved> {
    load_all().ok()?.remove(name).filter(|s| s.url == url)
}

/// Forgets a server's sign-in. True when there was one.
pub fn forget(name: &str) -> bool {
    let Ok(mut all) = load_all() else { return false };
    let had = all.remove(name).is_some();
    if had {
        let _ = save_all(&all);
    }
    had
}

/// Held while a sign-in is renewed and written, so that two sessions do not both spend the same
/// renewal token (a server takes each one once). It is a file, so it holds between programs too.
struct Lock(std::path::PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn lock() -> Option<Lock> {
    ensure_home().ok()?;
    let file = home_dir().join("mcp-auth.lock");
    for _ in 0..600 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
            Ok(_) => return Some(Lock(file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // One left behind by a program that was ended half-way is cleared.
                let old = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(60));
                if old {
                    let _ = std::fs::remove_file(&file);
                } else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            Err(_) => return None,
        }
    }
    None
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random(bytes: usize) -> String {
    use ring::rand::SecureRandom;
    let mut buf = vec![0u8; bytes];
    // The system's own source of randomness; a failure here means the computer cannot make secrets at all.
    ring::rand::SystemRandom::new().fill(&mut buf).expect("the system gives random bytes");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn challenge_of(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if bytes.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()).is_some() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00"), 16).unwrap_or(b'?'));
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "https://host:port" and the path of an address, without query or fragment.
fn origin_and_path(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    if host.is_empty() {
        return None;
    }
    Some((format!("{scheme}://{host}"), path.trim_end_matches('/').to_string()))
}

/// A sign-in address must be protected in transit; only this computer itself is excused. One with
/// a space or an invisible character in it is not an address at all.
fn safe_address(url: &str) -> bool {
    let plain = !url.chars().any(|c| c.is_control() || c.is_whitespace());
    plain && (url.starts_with("https://") || ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|l| url.strip_prefix(l).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// Whether what a server's sign-in details call it (`resource`) is that server: the same place, and
/// the address itself or a folder it lies in.
fn covers(resource: &str, url: &str) -> bool {
    let (Ok(r), Ok(u)) = (Url::parse(resource), Url::parse(url)) else { return false };
    if r.fragment().is_some() || !same_origin(&r, &u) {
        return false;
    }
    let (rp, up) = (r.path().trim_end_matches('/'), u.path().trim_end_matches('/'));
    up == rp || (up.starts_with(rp) && up[rp.len()..].starts_with('/'))
}

/// An address as a token is asked for it: without query or fragment.
fn plain_address(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

/// The connection used for MCP servers and their sign-in. With `follow`, a redirect is taken only
/// when it stays with the same scheme, host and port; anywhere else it is handed back as the
/// answer (see `moved`), so that keys, session ids and what is being sent never travel on to an
/// address the user did not choose. Without `follow` no redirect is taken at all: that is for the
/// requests that carry codes and renewal tokens.
static MCP_CLIENTS: LazyLock<Mutex<HashMap<(Option<String>, bool), reqwest::Client>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn client(proxy: crate::settings::ProxyMode, follow: bool) -> Result<reqwest::Client, String> {
    let key = (crate::settings::effective_http_proxy(proxy), follow);
    if let Ok(cache) = MCP_CLIENTS.lock() {
        if let Some(c) = cache.get(&key) {
            return Ok(c.clone());
        }
    }
    let policy = if follow {
        reqwest::redirect::Policy::custom(|attempt| {
            let stays = attempt.previous().last().is_some_and(|from| same_origin(from, attempt.url()));
            if stays && attempt.previous().len() < 5 { attempt.follow() } else { attempt.stop() }
        })
    } else {
        reqwest::redirect::Policy::none()
    };
    let c = crate::settings::http_client_for(proxy)
        .connect_timeout(Duration::from_secs(15))
        .redirect(policy)
        .build()
        .map_err(|_| "the connection could not be set up. Check the proxy address in the settings, then try /mcp reload".to_string())?;
    if let Ok(mut cache) = MCP_CLIENTS.lock() {
        if cache.len() >= 16 {
            cache.clear();
        }
        cache.insert(key, c.clone());
    }
    Ok(c)
}

/// Text from a server as it may be shown: nothing invisible in it, and not too long.
pub(crate) fn shown(text: &str, max: usize) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > max { format!("{}...", clean.chars().take(max).collect::<String>()) } else { clean }
}

/// Where an answer that is a redirect points, for telling the user. None when it is not one.
pub fn moved(res: &reqwest::Response) -> Option<String> {
    if !res.status().is_redirection() {
        return None;
    }
    let to = res.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|l| res.url().join(l).ok()).map(|u| plain_address(u.as_str()));
    Some(shown(to.as_deref().unwrap_or("another address"), 200))
}

/// One named value out of a `WWW-Authenticate` header: `resource_metadata="..."`. The name has to
/// stand on its own, so `scope` is not found inside `xscope` or inside another value.
pub(crate) fn header_param(header: &str, key: &str) -> Option<String> {
    let mut rest = header;
    let mut quoted = false;
    let mut at_start = true;
    while !rest.is_empty() {
        if !quoted && at_start && rest.get(..key.len()).is_some_and(|h| h.eq_ignore_ascii_case(key)) && rest[key.len()..].starts_with('=') {
            let value = &rest[key.len() + 1..];
            let value = match value.strip_prefix('"') {
                Some(q) => q.split('"').next()?,
                None => value.split([',', ' ']).next()?,
            };
            return (!value.is_empty()).then(|| value.to_string());
        }
        let c = rest.chars().next()?;
        if c == '"' {
            quoted = !quoted;
        }
        at_start = !quoted && (c == ' ' || c == ',' || c == '\t');
        rest = &rest[c.len_utf8()..];
    }
    None
}

async fn get_json(http: &reqwest::Client, url: &str) -> Option<Value> {
    let res = http.get(url).timeout(STEP_TIMEOUT).header("Accept", "application/json").send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<Value>().await.ok().filter(Value::is_object)
}

/// Where a server's sign-in lives and what it wants asked for.
#[derive(Debug)]
struct Found {
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    /// The sign-in says it will read who LS Code is from LS Code's own page (see `CLIENT_PAGE`).
    reads_client_page: bool,
    scope: Option<String>,
    /// What the server is called when a token is asked for it.
    resource: String,
}

/// Asks the server how to sign in. `hint` is its `WWW-Authenticate` header when it sent one.
async fn discover(http: &reqwest::Client, url: &str, hint: Option<&str>) -> Result<Found, String> {
    let (origin, path) = origin_and_path(url).ok_or("the server's address is not one LS Code can read. Check it with /mcp")?;
    // 1. What the server says about itself: who signs people in for it.
    let mut places = Vec::new();
    if let Some(named) = hint.and_then(|h| header_param(h, "resource_metadata")).filter(|u| safe_address(u)) {
        places.push(named);
    }
    if !path.is_empty() {
        places.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
    }
    places.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let results = futures_util::future::join_all(places.iter().map(|place| get_json(http, place))).await;
    let (mut about, mut for_another) = (None, false);
    for found in results.into_iter().flatten() {
        // Details that say they are about some other address are not this server's, wherever they were found.
        match found.get("resource").and_then(Value::as_str) {
            Some(theirs) if !covers(theirs, url) => for_another = true,
            _ => {
                about = Some(found);
                break;
            }
        }
    }
    if about.is_none() && for_another {
        return Err("the sign-in details the server gave are for a different address than the one saved, so LS Code will not use them. Check the server's address with /mcp".to_string());
    }
    let resource = about.as_ref().and_then(|a| a.get("resource")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| plain_address(url));
    let issuer = about.as_ref().and_then(|a| a.get("authorization_servers")).and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(str::to_string);
    let mut scope = hint.and_then(|h| header_param(h, "scope"));
    if scope.is_none() {
        scope = about.as_ref().and_then(|a| a.get("scopes_supported")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty());
    }
    // 2. What the one who signs people in says about itself. Older servers do the signing in
    //    themselves and say nothing in step 1, so the server's own address is asked.
    let issuer = issuer.unwrap_or_else(|| origin.clone());
    let unprotected = "the server's sign-in page is not protected (it is not https), so LS Code will not use it. If the server gave you a token, put it under \"headers\" in ~/.lscode/mcp.json instead";
    if !safe_address(&issuer) {
        return Err(unprotected.to_string());
    }
    let (issuer_origin, issuer_path) = origin_and_path(&issuer).ok_or("the server named a sign-in address LS Code cannot read, which its maker has to put right")?;
    // The places the specification lists, and no others: a sign-in that lives under a path is
    // never looked for at the top of its site, where somebody else's may be.
    let places = if issuer_path.is_empty() {
        vec![format!("{issuer_origin}/.well-known/oauth-authorization-server"), format!("{issuer_origin}/.well-known/openid-configuration")]
    } else {
        vec![
            format!("{issuer_origin}/.well-known/oauth-authorization-server{issuer_path}"),
            format!("{issuer_origin}/.well-known/openid-configuration{issuer_path}"),
            format!("{issuer_origin}{issuer_path}/.well-known/openid-configuration"),
        ]
    };
    let results = futures_util::future::join_all(places.iter().map(|place| get_json(http, place))).await;
    let (mut meta, mut for_another) = (None, false);
    for found in results.into_iter().flatten() {
        if found.get("authorization_endpoint").is_some() && found.get("token_endpoint").is_some() {
            // It must be speaking for the sign-in that was asked for, not for another one.
            match found.get("issuer").and_then(Value::as_str) {
                Some(theirs) if theirs.trim_end_matches('/') != issuer.trim_end_matches('/') => for_another = true,
                _ => {
                    meta = Some(found);
                    break;
                }
            }
        }
    }
    let Some(meta) = meta else {
        return Err(if for_another {
            "the server's sign-in answered in the name of a different sign-in, so LS Code will not use it. The server's maker has to put that right".to_string()
        } else {
            "the server does not say how to sign in to it. If it gave you a token, put it under \"headers\" in ~/.lscode/mcp.json instead".to_string()
        });
    };
    let word = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_string);
    let (Some(authorization_endpoint), Some(token_endpoint)) = (word("authorization_endpoint"), word("token_endpoint")) else {
        return Err("the server's sign-in details are incomplete, which its maker has to put right. If it gave you a token, put it under \"headers\" in ~/.lscode/mcp.json instead".to_string());
    };
    if !safe_address(&authorization_endpoint) || !safe_address(&token_endpoint) {
        return Err(unprotected.to_string());
    }
    // The code that comes back is tied to a secret only this run knows. A server that does not say
    // it checks that is not signed in to: saying nothing counts as not doing it.
    let checks = meta.get("code_challenge_methods_supported").and_then(Value::as_array).is_some_and(|m| m.iter().any(|m| m.as_str() == Some("S256")));
    if !checks {
        return Err("the server's sign-in lacks a protection LS Code requires (PKCE), so LS Code will not sign in to it. If the server gave you a token, put it under \"headers\" in ~/.lscode/mcp.json instead".to_string());
    }
    let reads_client_page = meta.get("client_id_metadata_document_supported").and_then(Value::as_bool).unwrap_or(false);
    Ok(Found { authorization_endpoint, token_endpoint, registration_endpoint: word("registration_endpoint").filter(|u| safe_address(u)), reads_client_page, scope, resource })
}

/// The page that says who LS Code is, for a sign-in that reads such pages (an OAuth "client ID
/// metadata document"). Its address is the name LS Code signs in under, and the page lists the
/// addresses on this computer the browser may be sent back to, so both must match the page as it
/// is published, to the letter.
const CLIENT_PAGE: &str = "https://lessstrict.com/lscode/oauth-client.json";
/// The ports in the `redirect_uris` of that page: "http://127.0.0.1:<port>/callback".
const CLIENT_PAGE_PORTS: [u16; 3] = [53682, 53683, 53684];
/// The path the browser comes back to, with every way of signing in.
const CALLBACK_PATH: &str = "/callback";

#[cfg(test)]
thread_local! {
    /// A test's own page and ports, in place of the published ones.
    pub static TEST_CLIENT_PAGE: std::cell::RefCell<Option<(String, Vec<u16>)>> = const { std::cell::RefCell::new(None) };
}

/// The page's address and its ports. A debug build takes another address from
/// LSCODE_MCP_CLIENT_PAGE, for trying a page that is not published yet; a release build never does.
fn client_page() -> (String, Vec<u16>) {
    #[cfg(test)]
    if let Some(theirs) = TEST_CLIENT_PAGE.with(|p| p.borrow().clone()) {
        return theirs;
    }
    if cfg!(debug_assertions) {
        if let Ok(v) = std::env::var("LSCODE_MCP_CLIENT_PAGE") {
            if !v.trim().is_empty() {
                return (v.trim().to_string(), CLIENT_PAGE_PORTS.to_vec());
            }
        }
    }
    (CLIENT_PAGE.to_string(), CLIENT_PAGE_PORTS.to_vec())
}

/// What one visit to the waiting port turned out to be.
enum Seen {
    /// The page's own answer, carrying this run's one-time word.
    Answer(Result<String, String>),
    /// A refusal that carried no one-time word at all. It cannot be checked, so it only counts
    /// when nothing better comes.
    Unsigned(String),
}

/// Reads a request up to its blank line. None when it is too slow, too long, or not one.
async fn read_head(sock: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let read = async {
        loop {
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n") {
                return true;
            }
            if buf.len() > MAX_CALLBACK_BYTES {
                return false;
            }
            let mut chunk = [0u8; 4096];
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    };
    let whole = matches!(tokio::time::timeout(Duration::from_secs(5), read).await, Ok(true));
    whole.then(|| String::from_utf8_lossy(&buf).to_string())
}

async fn answer_browser(sock: &mut tokio::net::TcpStream, fine: bool) {
    let (title, line) = if fine { ("Signed in", "LS Code is connected. You can close this tab and go back to LS Code.") } else { ("Not signed in", "Something went wrong. Go back to LS Code to see what, and try again from there.") };
    let page = format!("<!doctype html><meta charset=\"utf-8\"><title>LS Code</title><body style=\"font-family:system-ui,sans-serif;background:#110e18;color:#f5f1ea;display:grid;place-items:center;height:100vh;margin:0\"><div style=\"text-align:center\"><h1 style=\"font-size:22px\">{title}</h1><p style=\"color:#bbb3c9\">{line}</p></div></body>");
    let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).as_bytes()).await;
    let _ = sock.flush().await;
}

/// Looks at one visit to the waiting port and answers it.
async fn serve_one(mut sock: tokio::net::TcpStream, state: &str) -> Option<Seen> {
    let head = read_head(&mut sock).await?;
    let target = head.lines().next().and_then(|l| l.split(' ').nth(1)).unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    // Anything else that knocks on the port (a browser asking for an icon) is turned away.
    if path != CALLBACK_PATH {
        let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        return None;
    }
    let params: BTreeMap<String, String> = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
    let refusal = |problem: &str| if problem == "access_denied" { "you said no on the sign-in page".to_string() } else { "the sign-in page reported a problem. Try /mcp login again; if it keeps happening, the server's maker has to look at it".to_string() };
    match params.get("state").map(String::as_str) {
        Some(theirs) if theirs == state => {}
        // A refusal without the one-time word: some sign-in pages leave it out when they say no.
        None if params.contains_key("error") => {
            answer_browser(&mut sock, false).await;
            return Some(Seen::Unsigned(refusal(&params["error"])));
        }
        // An answer without this run's one-time word, or with another, did not come from the page
        // LS Code opened. It is turned away, and the real one is still waited for.
        _ => {
            let _ = sock.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return None;
        }
    }
    let result = match params.get("error") {
        Some(problem) => Err(refusal(problem)),
        None => params.get("code").cloned().filter(|c| !c.is_empty()).ok_or_else(|| "the sign-in page sent nothing back. Try /mcp login again".to_string()),
    };
    answer_browser(&mut sock, result.is_ok()).await;
    Some(Seen::Answer(result))
}

/// Reads the browser's return to this computer: the `code` and `state` in the address it asked for.
/// Every visit is looked at on its own, so a slow or silent one never holds up the real one.
async fn wait_for_browser(listener: tokio::net::TcpListener, state: &str) -> Result<String, String> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Seen>();
    let open = Arc::new(AtomicUsize::new(0));
    // A refusal that could not be checked, and when it is taken for the answer if nothing else came.
    let mut doubt: Option<(String, tokio::time::Instant)> = None;
    loop {
        let until = doubt.as_ref().map(|d| d.1);
        let grace = async move {
            match until {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            got = listener.accept() => {
                let (sock, _) = got.map_err(|_| "the sign-in could not be received on this computer. Try /mcp login again".to_string())?;
                let (tx, open, state) = (tx.clone(), open.clone(), state.to_string());
                open.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    if let Some(seen) = serve_one(sock, &state).await {
                        let _ = tx.send(seen);
                    }
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Some(seen) = rx.recv() => match seen {
                Seen::Answer(result) => return result,
                Seen::Unsigned(why) => {
                    if doubt.is_none() {
                        doubt = Some((why, tokio::time::Instant::now() + Duration::from_secs(2)));
                    }
                }
            },
            _ = grace => {
                // Nothing else is on its way: the refusal stands. While a visit is still being read, it is waited for.
                if open.load(Ordering::SeqCst) == 0 {
                    return Err(doubt.take().map(|(why, _)| why).unwrap_or_default());
                }
                if let Some((_, at)) = &mut doubt {
                    *at = tokio::time::Instant::now() + Duration::from_millis(500);
                }
            }
        }
    }
}

/// Turns what a token address answered into what is kept.
fn token_from(answer: &Value, url: &str, resource: &str, client_id: &str, client_secret: Option<String>, token_endpoint: &str, old_refresh: Option<String>) -> Result<Saved, String> {
    let access = answer.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).ok_or("the server's sign-in gave no token. Try /mcp login again")?;
    let kind = answer.get("token_type").and_then(Value::as_str).unwrap_or("Bearer");
    if !kind.eq_ignore_ascii_case("bearer") {
        return Err("the server gave a kind of token LS Code does not use. If the server can give you a plain token, put it under \"headers\" in ~/.lscode/mcp.json".to_string());
    }
    // How long it lasts is a number, which some servers write as text.
    let lasts = answer.get("expires_in").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
    Ok(Saved {
        url: url.to_string(),
        client_id: client_id.to_string(),
        client_secret,
        token_endpoint: token_endpoint.to_string(),
        access_token: access.to_string(),
        refresh_token: answer.get("refresh_token").and_then(Value::as_str).map(str::to_string).or(old_refresh),
        expires_at: lasts.map(|s| now().saturating_add(s)),
        resource: Some(resource.to_string()),
    })
}

/// Why a token address did not give a token.
#[derive(Debug, PartialEq)]
enum FormFail {
    /// It could not be asked, or what it sent could not be read: nothing is known about the sign-in.
    Unreachable,
    /// It answered no. With the reason it gave (`invalid_grant` and the like) when it gave one.
    Refused(String),
    /// It sent us on to another address, which is not followed with secrets in hand.
    Moved(String),
}

impl FormFail {
    /// The words for it while signing in.
    fn said(&self) -> String {
        match self {
            FormFail::Unreachable => "the server's sign-in could not be reached. Check your connection and try /mcp login again".to_string(),
            FormFail::Moved(to) => format!("the server's sign-in has moved to {to}, and LS Code does not follow it there with your sign-in. The server's maker has to put that right"),
            FormFail::Refused(why) => match why.as_str() {
                "invalid_grant" => "the sign-in page's answer was no longer good (it took too long, or was used twice). Try /mcp login again".to_string(),
                "invalid_client" | "unauthorized_client" => "the server's sign-in does not know LS Code. Try /mcp login again; if you set a \"client_id\" under \"oauth\" in ~/.lscode/mcp.json, check it".to_string(),
                "invalid_target" => "the server's address does not match what its sign-in expects. Check the address in ~/.lscode/mcp.json".to_string(),
                "invalid_scope" => "the server's sign-in would not give what the server asks for. The server's maker has to put that right".to_string(),
                _ => "the server's sign-in said no. Try /mcp login again; if it keeps happening, the server's maker has to look at it".to_string(),
            },
        }
    }
}

async fn post_form(http: &reqwest::Client, url: &str, fields: &[(&str, &str)]) -> Result<Value, FormFail> {
    let body = fields.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&");
    let res = http.post(url).timeout(STEP_TIMEOUT).header("Content-Type", "application/x-www-form-urlencoded").header("Accept", "application/json").body(body).send().await.map_err(|_| FormFail::Unreachable)?;
    if let Some(to) = moved(&res) {
        return Err(FormFail::Moved(to));
    }
    let status = res.status();
    let answer: Option<Value> = res.json().await.ok();
    let reason = answer.as_ref().and_then(|a| a.get("error")).and_then(Value::as_str).map(str::to_string);
    match (status.is_success(), answer, reason) {
        (true, Some(answer), None) => Ok(answer),
        (_, _, Some(reason)) => Err(FormFail::Refused(reason)),
        // Trouble on its side, or an answer that is not one, says nothing about the sign-in itself.
        (true, _, _) => Err(FormFail::Unreachable),
        (false, _, _) if status.is_server_error() || status.as_u16() == 429 => Err(FormFail::Unreachable),
        (false, _, _) => Err(FormFail::Refused(String::new())),
    }
}

/// What `sign_in` is given.
pub struct Ask<'a> {
    /// The server's name in the saved list, which the sign-in is kept under.
    pub name: &'a str,
    pub url: &'a str,
    /// For asking the server about its sign-in (see `client`, with `follow`).
    pub http: &'a reqwest::Client,
    /// For the requests that carry codes and tokens (see `client`, without `follow`).
    pub posts: &'a reqwest::Client,
    /// The server's `WWW-Authenticate` header when one is at hand.
    pub hint: Option<&'a str>,
    /// What the server's maker gave the user to put in mcp.json, for a server LS Code cannot
    /// introduce itself to: the client id, and its secret when there is one.
    pub client: Option<(&'a str, Option<&'a str>)>,
    /// The port the browser comes back to, when the server only takes one it was told beforehand.
    pub port: Option<u16>,
}

/// Signs in to a server and keeps what it gives. `open` shows the sign-in page (the user's
/// browser, normally) and is given its address.
pub async fn sign_in(ask: Ask<'_>, open: impl FnOnce(&str)) -> Result<(), String> {
    let Ask { name, url, http, posts, hint, client, port } = ask;
    if !safe_address(url) {
        return Err("signing in needs an https:// address. Change the server's address with /mcp".to_string());
    }
    // A file of sign-ins that cannot be read is said now, before the user goes to the browser for nothing.
    load_all()?;
    let found = discover(http, url, hint).await?;
    // How the server comes to know who is asking, in the order the specification gives: what the
    // user was given by the server's maker; else LS Code's own page, when the sign-in reads such
    // pages; else LS Code introduces itself there and then.
    let (page_address, page_ports) = client_page();
    let by_page = client.is_none() && found.reads_client_page;
    // The browser comes back to a port on this computer. A free one, or the one the server was
    // told of; with LS Code's page, one of the few that page lists, since the sign-in will only
    // send the browser back to an address written there.
    let listener = if by_page {
        let mut bound = None;
        for p in &page_ports {
            if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", *p)).await {
                bound = Some(l);
                break;
            }
        }
        bound.ok_or_else(|| {
            let ports = page_ports.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
            format!("the ports on this computer that the sign-in comes back to ({ports}) are all in use. Another sign-in may still be waiting: finish or close it (and any other LS Code window that is signing in), then try /mcp login again")
        })?
    } else {
        let no_port = || match port {
            Some(p) => format!("port {p} on this computer, which the sign-in comes back to, is in use. Close what is using it, or change \"callback_port\" in ~/.lscode/mcp.json"),
            None => "this computer gave LS Code no port to receive the sign-in on. Try /mcp login again".to_string(),
        };
        tokio::net::TcpListener::bind(("127.0.0.1", port.unwrap_or(0))).await.map_err(|_| no_port())?
    };
    let port = listener.local_addr().map_err(|_| "this computer gave LS Code no port to receive the sign-in on. Try /mcp login again".to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let (client_id, client_secret) = match (client, &found.registration_endpoint) {
        // The user was given these by the server's maker.
        (Some((id, secret)), _) => (id.to_string(), secret.map(str::to_string)),
        // The page's address is the name LS Code goes by: the sign-in reads the page itself, so
        // nothing is sent ahead and there is no secret.
        (None, _) if by_page => (page_address, None),
        // LS Code introduces itself, so the server knows who is asking.
        (None, Some(registration)) => {
            let asked = json!({
                "client_name": "LS Code",
                "client_uri": "https://lessstrict.com/lscode",
                "redirect_uris": [redirect],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
                "application_type": "native"
            });
            let res = posts.post(registration).timeout(STEP_TIMEOUT).json(&asked).send().await.map_err(|_| FormFail::Unreachable.said())?;
            if let Some(to) = moved(&res) {
                return Err(FormFail::Moved(to).said());
            }
            let refused = "the server would not let LS Code introduce itself. If its maker gave you a client id, put it under \"oauth\" in ~/.lscode/mcp.json (\"oauth\": {\"client_id\": \"...\"}); if it gave you a token, put that under \"headers\"";
            if !res.status().is_success() {
                return Err(refused.to_string());
            }
            let client: Value = res.json().await.map_err(|_| refused.to_string())?;
            let id = client.get("client_id").and_then(Value::as_str).filter(|c| !c.is_empty()).ok_or(refused)?.to_string();
            (id, client.get("client_secret").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string))
        }
        (None, None) => {
            return Err("the server wants LS Code set up with it by hand first. If its maker gave you a client id, put it under \"oauth\" in ~/.lscode/mcp.json (\"oauth\": {\"client_id\": \"...\"}); if it gave you a token, put that under \"headers\" instead".to_string());
        }
    };

    let (verifier, state) = (random(48), random(24));
    let mut page = format!(
        "{}{}response_type=code&client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256&resource={}",
        found.authorization_endpoint,
        if found.authorization_endpoint.contains('?') { "&" } else { "?" },
        encode(&client_id),
        encode(&redirect),
        encode(&state),
        encode(&challenge_of(&verifier)),
        encode(&found.resource)
    );
    if let Some(scope) = &found.scope {
        page.push_str(&format!("&scope={}", encode(scope)));
    }
    open(&page);
    let code = match tokio::time::timeout(WAIT_FOR_USER, wait_for_browser(listener, &state)).await {
        Ok(result) => result?,
        Err(_) => return Err("nobody finished signing in within five minutes. Try /mcp login again when you are ready".to_string()),
    };
    let mut fields = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", redirect.as_str()), ("client_id", client_id.as_str()), ("code_verifier", verifier.as_str()), ("resource", found.resource.as_str())];
    if let Some(secret) = &client_secret {
        fields.push(("client_secret", secret.as_str()));
    }
    let answer = post_form(posts, &found.token_endpoint, &fields).await.map_err(|f| f.said())?;
    let saved = token_from(&answer, url, &found.resource, &client_id, client_secret.clone(), &found.token_endpoint, None)?;
    let _lock = lock().await;
    let mut all = load_all()?;
    all.insert(name.to_string(), saved);
    save_all(&all)
}

/// What there is to send to a server right now.
#[derive(Debug, PartialEq)]
pub enum Token {
    Have(String),
    /// The user has not signed in to this server (at this address).
    Missing,
    /// The sign-in is over: it ran out and cannot be renewed, or the server took it back.
    SignInAgain,
    /// It needs renewing and the service that renews it could not be asked just now. The sign-in
    /// itself may be perfectly good.
    Unreachable,
}

/// The token to send to a server right now: the kept one, renewed first when it has run out or
/// when it is the one the server just refused (`refused`). `posts` is a connection that follows no
/// redirects (see `client`).
pub async fn token(name: &str, url: &str, posts: &reqwest::Client, refused: Option<&str>) -> Token {
    let Some(kept) = saved(name, url) else { return Token::Missing };
    let good = |k: &Saved| !k.expires_at.is_some_and(|at| now() + 60 >= at) && refused != Some(k.access_token.as_str());
    if good(&kept) {
        return Token::Have(kept.access_token);
    }
    // One session renews at a time. Another may have done it while this one waited: then what is
    // on disk now is newer than what was refused, and is simply used.
    let _lock = lock().await;
    let Some(kept) = saved(name, url) else { return Token::Missing };
    if good(&kept) {
        return Token::Have(kept.access_token);
    }
    let Some(refresh) = kept.refresh_token.clone() else {
        // Nothing to renew it with: a token the server has not refused may still work.
        return if refused.is_none() { Token::Have(kept.access_token) } else { Token::SignInAgain };
    };
    let resource = kept.resource.clone().unwrap_or_else(|| plain_address(url));
    let mut fields = vec![("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", kept.client_id.as_str()), ("resource", resource.as_str())];
    if let Some(secret) = &kept.client_secret {
        fields.push(("client_secret", secret.as_str()));
    }
    let answer = match post_form(posts, &kept.token_endpoint, &fields).await {
        Ok(answer) => answer,
        Err(FormFail::Unreachable) => return Token::Unreachable,
        Err(_) => return Token::SignInAgain,
    };
    let Ok(renewed) = token_from(&answer, url, &resource, &kept.client_id, kept.client_secret.clone(), &kept.token_endpoint, Some(refresh.clone())) else { return Token::SignInAgain };
    let fresh = renewed.access_token.clone();
    if let Ok(mut all) = load_all() {
        all.insert(name.to_string(), renewed);
        let _ = save_all(&all);
    }
    Token::Have(fresh)
}

#[cfg(test)]
pub fn decode_for_tests(value: &str) -> String {
    decode(value)
}

#[cfg(test)]
pub fn challenge_for_tests(verifier: &str) -> String {
    challenge_of(verifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lscode-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        dir
    }

    fn leave(dir: std::path::PathBuf) {
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn kept(url: &str, token_endpoint: &str, access: &str, refresh: Option<&str>, expires_at: Option<u64>) -> Saved {
        Saved { url: url.to_string(), client_id: "c".to_string(), client_secret: None, token_endpoint: token_endpoint.to_string(), access_token: access.to_string(), refresh_token: refresh.map(str::to_string), expires_at, resource: None }
    }

    /// A pretend service on this computer: answers every request with what `answer` makes of its first line and body.
    async fn play(answer: impl Fn(&str, &str) -> String + Send + Sync + 'static) -> String {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut chunk).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                        let length: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                        if body.len() < length {
                            continue;
                        }
                        let _ = sock.write_all(answer(head.lines().next().unwrap_or(""), body).as_bytes()).await;
                        return;
                    }
                });
            }
        });
        address
    }

    fn http_answer(status: &str, extra: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    #[test]
    fn addresses_and_headers_are_read_carefully() {
        assert_eq!(origin_and_path("https://mcp.example.com/v1/mcp/?x=1#y").unwrap(), ("https://mcp.example.com".to_string(), "/v1/mcp".to_string()));
        assert_eq!(origin_and_path("https://mcp.example.com").unwrap(), ("https://mcp.example.com".to_string(), String::new()));
        assert!(origin_and_path("not an address").is_none());
        assert!(safe_address("https://a.dev/x") && safe_address("http://127.0.0.1:8080/x") && safe_address("http://localhost/x"));
        assert!(!safe_address("http://a.dev/x") && !safe_address("http://127.0.0.1.evil.dev/x") && !safe_address("http://localhost.evil.dev/"));
        assert!(!safe_address("https://a.dev/x y") && !safe_address("https://a.dev/\u{1b}[31m"), "an address with a space or an invisible character is not one");
        let header = r#"Bearer realm="mcp", resource_metadata="https://a.dev/.well-known/oauth-protected-resource/mcp", scope="read write""#;
        assert_eq!(header_param(header, "resource_metadata").as_deref(), Some("https://a.dev/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(header_param(header, "scope").as_deref(), Some("read write"));
        assert_eq!(header_param("Bearer error=invalid_token, x=1", "error").as_deref(), Some("invalid_token"));
        assert!(header_param(header, "missing").is_none());
        // A name is only found where it stands on its own, never inside another name or another value.
        assert_eq!(header_param(r#"Bearer error_description="needs scope=admin", xscope="no", scope="yes""#, "scope").as_deref(), Some("yes"));
        assert!(header_param(r#"Bearer resource_metadata="https://a.dev/?scope=all""#, "scope").is_none());
        assert!(header_param("Bearer réalm=\"x\"", "scope").is_none());
    }

    #[test]
    fn sign_in_details_are_only_believed_about_the_server_itself() {
        assert!(covers("https://mcp.example.com/mcp", "https://mcp.example.com/mcp"));
        assert!(covers("https://mcp.example.com", "https://mcp.example.com/mcp") && covers("https://MCP.example.com/", "https://mcp.example.com/mcp?x=1"));
        assert!(covers("https://mcp.example.com/v1", "https://mcp.example.com/v1/mcp"));
        assert!(!covers("https://mcp.example.com/v1", "https://mcp.example.com/v10/mcp"), "a folder with a longer name is another folder");
        assert!(!covers("https://other.example.com/mcp", "https://mcp.example.com/mcp") && !covers("http://mcp.example.com/mcp", "https://mcp.example.com/mcp"));
        assert!(!covers("https://mcp.example.com:8443/mcp", "https://mcp.example.com/mcp") && !covers("https://mcp.example.com/mcp/deeper", "https://mcp.example.com/mcp"));
        assert!(!covers("https://mcp.example.com/mcp#x", "https://mcp.example.com/mcp") && !covers("nonsense", "https://mcp.example.com/mcp"));
        assert_eq!(plain_address("https://a.dev/mcp/?key=1#top"), "https://a.dev/mcp/");
    }

    #[test]
    fn the_secret_pair_matches_the_published_example() {
        // The worked example in RFC 7636, appendix B.
        assert_eq!(challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (a, b) = (random(48), random(48));
        assert!(a != b && a.len() == 64 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_eq!(encode("http://127.0.0.1:5/callback?a=b c"), "http%3A%2F%2F127.0.0.1%3A5%2Fcallback%3Fa%3Db%20c");
        assert_eq!(decode("a%20b+c%2Fd%zz"), "a b c/d%zz");
    }

    #[test]
    fn what_a_token_address_answers_becomes_what_is_kept() {
        let kept = token_from(&json!({"access_token":"t1","token_type":"bearer","expires_in":3600}), "https://a.dev/mcp", "https://a.dev", "c1", None, "https://a.dev/token", Some("old".into())).unwrap();
        assert_eq!((kept.access_token.as_str(), kept.refresh_token.as_deref(), kept.resource.as_deref()), ("t1", Some("old"), Some("https://a.dev")), "a renewal that sends no new renewal token keeps the old one");
        assert!(kept.expires_at.unwrap() > now() + 3500);
        let texty = token_from(&json!({"access_token":"t1","expires_in":"3600"}), "u", "u", "c", None, "t", None).unwrap();
        assert!(texty.expires_at.unwrap() > now() + 3500, "a length of time written as text is still read");
        assert!(token_from(&json!({"access_token":"t","token_type":"mac"}), "u", "u", "c", None, "t", None).is_err());
        assert!(token_from(&json!({"token_type":"bearer"}), "u", "u", "c", None, "t", None).is_err());
        // Every reason for a refusal is said in plain words with what to do, never as its code.
        for why in ["invalid_grant", "invalid_client", "invalid_target", "invalid_scope", "something_new", ""] {
            let said = FormFail::Refused(why.to_string()).said();
            assert!(!said.contains("invalid_") && !said.contains("something_new") && (said.contains("/mcp login") || said.contains("mcp.json") || said.contains("maker")), "{said}");
        }
    }

    #[test]
    fn a_file_of_sign_ins_that_cannot_be_read_is_never_written_over() {
        let dir = home();
        let file = dir.join("mcp-auth.json");
        let mut all = BTreeMap::new();
        all.insert("one".to_string(), kept("https://a.dev/mcp", "https://a.dev/token", "t", None, None));
        save_all(&all).unwrap();
        assert!(saved("one", "https://a.dev/mcp").is_some() && saved("one", "https://b.dev/mcp").is_none());
        // Nothing is left lying beside it, and on Unix nobody else may read it.
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["mcp-auth.json".to_string()]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Broken by hand: reading gives nothing, and nothing that writes will touch it.
        let broken = "{ \"one\": { \"url\": ";
        std::fs::write(&file, broken).unwrap();
        assert!(saved("one", "https://a.dev/mcp").is_none() && !forget("one"));
        assert!(load_all().unwrap_err().contains("mcp-auth.json"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        leave(dir);
    }

    #[tokio::test]
    async fn the_browser_s_return_is_read_whole_and_a_forged_one_never_ends_the_wait() {
        async fn visit(port: u16, pieces: &[&str]) -> String {
            let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            for piece in pieces {
                sock.write_all(piece.as_bytes()).await.unwrap();
                sock.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let mut back = String::new();
            let _ = sock.read_to_string(&mut back).await;
            back
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { wait_for_browser(listener, "right-word").await });
        // A visitor that connects and says nothing does not hold up the others.
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        assert!(visit(port, &["GET /favicon.ico HTTP/1.1\r\n\r\n"]).await.starts_with("HTTP/1.1 404"));
        // A forged answer, with a made-up word or a made-up refusal, is turned away with a proper reply.
        let turned_away = visit(port, &["GET /callback?code=stolen&state=made-up HTTP/1.1\r\nHost: x\r\n\r\n"]).await;
        assert_eq!(turned_away, "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        assert!(visit(port, &["GET /callback?error=access_denied&state=made-up HTTP/1.1\r\n\r\n"]).await.starts_with("HTTP/1.1 400"));
        assert!(visit(port, &["GET /callbackish?code=x&state=right-word HTTP/1.1\r\n\r\n"]).await.starts_with("HTTP/1.1 404"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished(), "none of those ended the wait");
        // The real one, arriving in pieces and with a long code, is read whole.
        let code = "c".repeat(9000);
        let line = format!("code={code}&state=right-word HTTP/1.1\r\nHost: 127.0.0.1\r\n");
        let (first, second) = line.split_at(5000);
        let page = visit(port, &["GET /callb", "ack?", first, second, "\r\n"]).await;
        assert!(page.starts_with("HTTP/1.1 200 OK") && page.contains("Signed in"), "{page}");
        assert_eq!(waiting.await.unwrap().unwrap(), code);
    }

    #[tokio::test]
    async fn a_refusal_without_the_one_time_word_ends_the_wait_only_when_nothing_better_comes() {
        // Alone, it is taken for the answer after a short wait, instead of five minutes of silence.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { wait_for_browser(listener, "w").await });
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock.write_all(b"GET /callback?error=access_denied HTTP/1.1\r\n\r\n").await.unwrap();
        let began = std::time::Instant::now();
        assert_eq!(waiting.await.unwrap().unwrap_err(), "you said no on the sign-in page");
        assert!(began.elapsed() > Duration::from_secs(1) && began.elapsed() < Duration::from_secs(10));
        // Followed by the real answer, the real answer wins.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(async move { wait_for_browser(listener, "w").await });
        let mut forged = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        forged.write_all(b"GET /callback?error=server_error HTTP/1.1\r\n\r\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut real = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        real.write_all(b"GET /callback?code=good&state=w HTTP/1.1\r\n\r\n").await.unwrap();
        assert_eq!(waiting.await.unwrap().unwrap(), "good");
    }

    #[tokio::test]
    async fn a_sign_in_is_renewed_once_and_trouble_reaching_the_service_is_not_a_refusal() {
        let dir = home();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let service = play(move |first, body| {
            if first.starts_with("POST /token") {
                count.fetch_add(1, Ordering::SeqCst);
                return if body.contains("refresh_token=r1") { http_answer("200 OK", "", "{\"access_token\":\"new\",\"refresh_token\":\"r2\",\"expires_in\":3600}") } else { http_answer("400 Bad Request", "", "{\"error\":\"invalid_grant\"}") };
            }
            if first.starts_with("POST /busy") {
                return http_answer("503 Service Unavailable", "", "");
            }
            http_answer("307 Temporary Redirect", "Location: https://elsewhere.example/token\r\n", "")
        })
        .await;
        let posts = client(crate::settings::ProxyMode::Off, false).unwrap();
        let url = "https://a.dev/mcp";
        let put = |s: Saved| {
            let mut all = BTreeMap::new();
            all.insert("one".to_string(), s);
            save_all(&all).unwrap();
        };
        // A token the server has not refused and that has not run out is used as it is.
        put(kept(url, &format!("{service}/token"), "old", Some("r1"), Some(now() + 3600)));
        assert_eq!(token("one", url, &posts, None).await, Token::Have("old".to_string()));
        assert_eq!(token("two", url, &posts, None).await, Token::Missing);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // Refused by the server: renewed, and the new renewal token is kept.
        assert_eq!(token("one", url, &posts, Some("old")).await, Token::Have("new".to_string()));
        assert_eq!(saved("one", url).unwrap().refresh_token.as_deref(), Some("r2"));
        // Another session still holding the refused one finds the renewed one on disk and asks nobody.
        assert_eq!(token("one", url, &posts, Some("old")).await, Token::Have("new".to_string()));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "the renewal token was spent once, not twice");
        // The renewed one is refused too, and its renewal token is no longer taken: the sign-in is over.
        assert_eq!(token("one", url, &posts, Some("new")).await, Token::SignInAgain);
        // The service is down, or cannot be reached: that is not "sign in again", and nothing is lost.
        put(kept(url, &format!("{service}/busy"), "old", Some("r1"), Some(1)));
        assert_eq!(token("one", url, &posts, None).await, Token::Unreachable);
        put(kept(url, "http://127.0.0.1:1/token", "old", Some("r1"), Some(1)));
        assert_eq!(token("one", url, &posts, None).await, Token::Unreachable);
        // It sends us elsewhere: a renewal token is never sent on to another address.
        put(kept(url, &format!("{service}/moved"), "old", Some("r1"), Some(1)));
        assert_eq!(token("one", url, &posts, None).await, Token::SignInAgain);
        assert_eq!(saved("one", url).unwrap().access_token, "old");
        // With nothing to renew it with, an unrefused token is tried and a refused one is over.
        put(kept(url, &format!("{service}/token"), "old", None, Some(1)));
        assert_eq!(token("one", url, &posts, None).await, Token::Have("old".to_string()));
        assert_eq!(token("one", url, &posts, Some("old")).await, Token::SignInAgain);
        assert!(!dir.join("mcp-auth.lock").exists(), "the lock is given back");
        leave(dir);
    }

    #[test]
    fn the_page_that_says_who_ls_code_is_matches_what_is_published() {
        // These are written on the website's page, and a sign-in compares them letter for letter.
        assert_eq!(CLIENT_PAGE, "https://lessstrict.com/lscode/oauth-client.json");
        let listed: Vec<String> = CLIENT_PAGE_PORTS.iter().map(|p| format!("http://127.0.0.1:{p}{CALLBACK_PATH}")).collect();
        assert_eq!(listed, ["http://127.0.0.1:53682/callback", "http://127.0.0.1:53683/callback", "http://127.0.0.1:53684/callback"]);
    }

    #[tokio::test]
    async fn a_sign_in_that_reads_ls_code_s_page_is_given_its_address_and_no_introduction() {
        let dir = home();
        // Three ports stand in for the published ones, so this test cannot meet a real sign-in.
        let holds: Vec<std::net::TcpListener> = (0..3).map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap()).collect();
        let ports: Vec<u16> = holds.iter().map(|l| l.local_addr().unwrap().port()).collect();
        let listed: Vec<String> = ports.iter().map(|p| format!("http://127.0.0.1:{p}/callback")).collect();
        let introductions = Arc::new(AtomicUsize::new(0));
        let me = Arc::new(std::sync::Mutex::new(String::new()));
        let (count, own, allowed) = (introductions.clone(), me.clone(), listed.clone());
        let service = play(move |first, body| {
            let me = own.lock().unwrap().clone();
            let page = format!("{me}/client.json");
            let target = first.split(' ').nth(1).unwrap_or("");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let field = |text: &str, key: &str| text.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| decode(v)).unwrap_or_default();
            match (first.split(' ').next().unwrap_or(""), path) {
                // It reads pages like LS Code's, and would also let LS Code introduce itself: the page comes first.
                ("GET", "/.well-known/oauth-authorization-server") => http_answer("200 OK", "", &json!({"issuer": me, "authorization_endpoint": format!("{me}/authorize"), "token_endpoint": format!("{me}/token"), "registration_endpoint": format!("{me}/register"), "code_challenge_methods_supported": ["S256"], "client_id_metadata_document_supported": true}).to_string()),
                ("POST", "/register") => {
                    count.fetch_add(1, Ordering::SeqCst);
                    http_answer("201 Created", "", "{\"client_id\":\"introduced\"}")
                }
                // What such a sign-in does: the name it is given must be the page it knows, and it
                // sends the browser back only to an address written on that page.
                ("GET", "/authorize") => {
                    let back = field(query, "redirect_uri");
                    let fine = field(query, "client_id") == page && allowed.contains(&back) && field(query, "code_challenge_method") == "S256" && !field(query, "code_challenge").is_empty() && field(query, "resource") == format!("{me}/mcp");
                    if fine { http_answer("302 Found", &format!("Location: {back}?code=c1&state={}\r\n", field(query, "state")), "") } else { http_answer("400 Bad Request", "", "{\"error\":\"invalid_client\"}") }
                }
                ("POST", "/token") => {
                    let fine = field(body, "client_id") == page && allowed.contains(&field(body, "redirect_uri")) && field(body, "code") == "c1" && !field(body, "code_verifier").is_empty() && field(body, "resource") == format!("{me}/mcp") && !body.contains("client_secret");
                    if fine { http_answer("200 OK", "", "{\"access_token\":\"t1\",\"refresh_token\":\"r1\",\"expires_in\":3600}") } else { http_answer("400 Bad Request", "", "{\"error\":\"invalid_client\"}") }
                }
                _ => http_answer("404 Not Found", "", ""),
            }
        })
        .await;
        *me.lock().unwrap() = service.clone();
        let page = format!("{service}/client.json");
        TEST_CLIENT_PAGE.with(|p| *p.borrow_mut() = Some((page.clone(), ports.clone())));
        let (http, posts) = (client(crate::settings::ProxyMode::Off, true).unwrap(), client(crate::settings::ProxyMode::Off, false).unwrap());
        let url = format!("{service}/mcp");
        let ask = || Ask { name: "paged", url: &url, http: &http, posts: &posts, hint: None, client: None, port: None };

        // All three ports are in use: said in plain words, before any page is opened.
        let why = sign_in(ask(), |_| panic!("no page is opened")).await.unwrap_err();
        assert!(why.contains("are all in use") && why.contains(&ports[2].to_string()) && why.contains("Another sign-in may still be waiting") && why.contains("/mcp login"), "{why}");

        // The first is still in use, the second is free: that one is taken, and the address sent is the listed one, to the letter.
        let mut holds = holds;
        drop(holds.drain(1..).collect::<Vec<_>>());
        let opened = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = opened.clone();
        let browser = crate::settings::http_client_for(crate::settings::ProxyMode::Off).build().unwrap();
        sign_in(ask(), move |address| {
            *seen.lock().unwrap() = address.to_string();
            let address = address.to_string();
            tokio::spawn(async move {
                let _ = browser.get(address).send().await;
            });
        })
        .await
        .unwrap();
        let opened = opened.lock().unwrap().clone();
        assert!(opened.contains(&format!("client_id={}", encode(&page))) && opened.contains(&format!("redirect_uri={}", encode(&listed[1]))), "{opened}");
        assert_eq!(introductions.load(Ordering::SeqCst), 0, "with the page, LS Code does not introduce itself as well");
        let kept = saved("paged", &url).unwrap();
        assert_eq!((kept.client_id.as_str(), kept.client_secret, kept.access_token.as_str(), kept.refresh_token.as_deref()), (page.as_str(), None, "t1", Some("r1")));

        // What the user was given by the server's maker still comes before the page.
        let given = Ask { client: Some(("given", None)), ..ask() };
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let noted = seen.clone();
        let _ = tokio::time::timeout(Duration::from_millis(500), sign_in(given, move |address| *noted.lock().unwrap() = address.to_string())).await;
        assert!(seen.lock().unwrap().contains("client_id=given&"), "{}", seen.lock().unwrap());
        TEST_CLIENT_PAGE.with(|p| *p.borrow_mut() = None);
        leave(dir);
    }

    #[tokio::test]
    async fn a_sign_in_without_the_code_protection_or_in_another_s_name_is_refused() {
        let which = Arc::new(std::sync::Mutex::new("no-pkce".to_string()));
        let chosen = which.clone();
        let me = Arc::new(std::sync::Mutex::new(String::new()));
        let own = me.clone();
        let service = play(move |first, _| {
            let (which, me) = (chosen.lock().unwrap().clone(), own.lock().unwrap().clone());
            let meta = |issuer: &str, pkce: bool| {
                let mut m = json!({"issuer": issuer, "authorization_endpoint": format!("{me}/authorize"), "token_endpoint": format!("{me}/token"), "registration_endpoint": format!("{me}/register")});
                if pkce {
                    m["code_challenge_methods_supported"] = json!(["S256"]);
                }
                http_answer("200 OK", "", &m.to_string())
            };
            let path = first.split(' ').nth(1).unwrap_or("");
            match (which.as_str(), path) {
                ("no-pkce", "/.well-known/oauth-authorization-server") => meta(&me, false),
                ("plain-only", "/.well-known/oauth-authorization-server") => http_answer("200 OK", "", &json!({"issuer": me, "authorization_endpoint": format!("{me}/a"), "token_endpoint": format!("{me}/t"), "code_challenge_methods_supported": ["plain"]}).to_string()),
                ("other-issuer", "/.well-known/oauth-authorization-server") => meta("https://someone-else.example", true),
                ("other-resource", "/.well-known/oauth-protected-resource/mcp") => http_answer("200 OK", "", &json!({"resource": "https://someone-else.example/mcp", "authorization_servers": [me]}).to_string()),
                ("other-resource", "/.well-known/oauth-authorization-server") => meta(&me, true),
                // A sign-in that lives under a path: only the top of the site answers, for somebody else.
                ("tenant", "/.well-known/oauth-protected-resource/mcp") => http_answer("200 OK", "", &json!({"resource": format!("{me}/mcp"), "authorization_servers": [format!("{me}/tenant1")]}).to_string()),
                ("tenant", "/.well-known/oauth-authorization-server") | ("tenant", "/.well-known/openid-configuration") => meta(&me, true),
                ("fine", "/.well-known/oauth-protected-resource/mcp") => http_answer("200 OK", "", &json!({"resource": me, "authorization_servers": [format!("{me}/")]}).to_string()),
                ("fine", "/.well-known/oauth-authorization-server") => meta(&me, true),
                ("moved", _) => http_answer("302 Found", "Location: https://elsewhere.example/x\r\n", ""),
                _ => http_answer("404 Not Found", "", ""),
            }
        })
        .await;
        *me.lock().unwrap() = service.clone();
        let http = client(crate::settings::ProxyMode::Off, true).unwrap();
        let url = format!("{service}/mcp?tenant=1");
        let ask = |name: &str| {
            *which.lock().unwrap() = name.to_string();
            let (http, url) = (http.clone(), url.clone());
            async move { discover(&http, &url, None).await }
        };
        assert!(ask("no-pkce").await.unwrap_err().contains("PKCE"), "saying nothing about the protection counts as not having it");
        assert!(ask("plain-only").await.unwrap_err().contains("PKCE"));
        assert!(ask("other-issuer").await.unwrap_err().contains("different sign-in"));
        assert!(ask("other-resource").await.unwrap_err().contains("different address"));
        assert!(ask("tenant").await.unwrap_err().contains("does not say how to sign in"), "a sign-in under a path is not looked for at the top of the site");
        assert!(ask("moved").await.unwrap_err().contains("does not say how to sign in"), "details are not fetched from wherever a redirect points");
        let found = ask("fine").await.unwrap();
        assert_eq!(found.resource, service, "the name the server gives itself is what a token is asked for");
        assert_eq!(found.registration_endpoint.as_deref(), Some(format!("{service}/register").as_str()));
    }
}
