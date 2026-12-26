//! Embeddable Developer HTTP/1.1 + Server-Sent Events (SSE) + JSON-RPC 2.0 API Server (`lscode serve`).
//!
//! Built natively on `tokio::net::TcpListener` with zero external HTTP server crates:
//! - Constant-time Bearer token auth (`~/.lscode/serve-token`, `--token`, or `--no-auth` on loopback)
//! - OpenAPI 3.1.0 discovery at `GET /v1/openapi.json`
//! - Live session lifecycle (`GET/POST/DELETE /v1/sessions`, `POST /v1/sessions/:id/messages`,
//!   `GET /v1/sessions/:id/events` SSE stream, `POST /v1/sessions/:id/permissions`, `POST /v1/sessions/:id/cancel`)
//! - BM25 Memory API (`GET/POST /v1/memory`, `POST /v1/memory/search`)
//! - Skills & Maintenance API (`GET /v1/skills`, `POST /v1/skills/audit`, `POST /v1/skills/consolidate`)
//! - Plugins Runtime API (`GET /v1/plugins`, `POST /v1/plugins/:id/toggle`, `POST /v1/plugins/:id/trust`)
//! - Webhook Workflows API (`GET/POST /v1/workflows`, `DELETE /v1/workflows/:id`, `POST /v1/webhooks/:slug`)
//! - JSON-RPC 2.0 endpoint (`POST /v1/rpc`)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::Sessions;
use crate::settings::{PermissionMode, Settings, home_dir};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub host: String,
    pub port: u16,
    pub cwd: PathBuf,
    pub token: Option<String>,
    pub no_auth: bool,
    pub print_json: bool,
}

#[derive(Clone)]
struct ServerState {
    cwd: PathBuf,
    token: Option<String>,
    sessions: Sessions,
    started: Instant,
    /// When true (tests), webhooks validate & record without spawning real external LLM sessions.
    webhook_dry_dispatch: bool,
}

pub fn token_path() -> PathBuf {
    home_dir().join("serve-token")
}

/// Loads or creates the persistent 64-hex-char API token at `~/.lscode/serve-token`.
pub fn load_or_create_token() -> Result<String, String> {
    if let Ok(env_tok) = std::env::var("LSCODE_SERVE_TOKEN") {
        let t = env_tok.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
    let p = token_path();
    if let Ok(existing) = std::fs::read_to_string(&p) {
        let t = existing.trim();
        if t.len() >= 16 {
            return Ok(t.to_string());
        }
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not prepare home dir: {e}"))?;
    }
    let tok = format!("lsc_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    std::fs::write(&p, &tok).map_err(|e| format!("Could not save serve token: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(tok)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host.trim(), "127.0.0.1" | "localhost" | "::1")
}

/// Starts the HTTP/SSE/JSON-RPC developer server and returns its bound address, task handle, and
/// shutdown cancellation token.
pub async fn start_server(
    cfg: ServeConfig,
    webhook_dry_dispatch: bool,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>, CancellationToken, Option<String>), String> {
    if cfg.no_auth && !is_loopback_host(&cfg.host) {
        return Err("Refused to bind `--no-auth` on a non-loopback address. Use Bearer auth or bind to 127.0.0.1.".to_string());
    }
    let token = if cfg.no_auth {
        None
    } else if let Some(t) = cfg.token.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(t)
    } else {
        Some(load_or_create_token()?)
    };
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| format!("Could not listen on {bind_addr}: {e}"))?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let cancel = CancellationToken::new();
    let state = Arc::new(ServerState {
        cwd: cfg.cwd,
        token: token.clone(),
        sessions: Sessions::default(),
        started: Instant::now(),
        webhook_dry_dispatch,
    });
    let stop = cancel.clone();
    let handle = tokio::spawn(async move {
        let mut tidy = tokio::time::interval(Duration::from_secs(300));
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tidy.tick() => {
                    drop_idle_sessions(&state.sessions, IDLE_SESSION);
                }
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { continue };
                    let st = Arc::clone(&state);
                    let conn_stop = stop.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, st, conn_stop).await;
                    });
                }
            }
        }
    });
    Ok((local_addr, handle, cancel, token))
}

/// CLI entry point for `lscode serve`.
pub async fn run_cli(cfg: ServeConfig) -> anyhow::Result<()> {
    let print_json = cfg.print_json;
    let (addr, handle, cancel, token) = start_server(cfg, false).await.map_err(|e| anyhow::anyhow!(e))?;
    if print_json {
        use std::io::Write as _;
        let ready = json!({
            "ok": true,
            "url": format!("http://{addr}"),
            "host": addr.ip().to_string(),
            "port": addr.port(),
            "token": token,
            "openapi": format!("http://{addr}/v1/openapi.json"),
            "rpc": format!("http://{addr}/v1/rpc"),
            "version": env!("CARGO_PKG_VERSION"),
        });
        println!("{ready}");
        let _ = std::io::stdout().flush();
    } else {
        println!("LS Code Developer API server listening on http://{addr}");
        println!("  OpenAPI 3.1:  http://{addr}/v1/openapi.json");
        println!("  JSON-RPC 2.0: http://{addr}/v1/rpc");
        println!("  Webhooks:     http://{addr}/v1/webhooks/<slug>");
        if let Some(tok) = token {
            let preview = if tok.len() > 14 { format!("{}…{}", &tok[..8], &tok[tok.len() - 4..]) } else { "****".to_string() };
            println!("  Auth:         Bearer token ({preview}) — stored in {}", token_path().display());
        } else {
            println!("  Auth:         disabled (--no-auth, loopback only)");
        }
        println!("Press Ctrl+C to stop.");
    }
    let _ = tokio::signal::ctrl_c().await;
    cancel.cancel();
    let _ = handle.await;
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Ok(h1), Ok(h2)) = (std::str::from_utf8(&bytes[i + 1..i + 2]), std::str::from_utf8(&bytes[i + 2..i + 3])) {
                if let Ok(b) = u8::from_str_radix(&format!("{h1}{h2}"), 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, (u16, String)> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if buf.len() > MAX_HEADER_BYTES {
            return Err((431, "Request headers too large.".to_string()));
        }
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut chunk))
            .await
            .map_err(|_| (408, "Request timed out.".to_string()))?
            .map_err(|e| (400, format!("Read error: {e}")))?;
        if n == 0 {
            return Err((400, "Connection closed before request completed.".to_string()));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head_str = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().ok_or_else(|| (400, "Empty HTTP request line.".to_string()))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or_else(|| (400, "Missing HTTP method.".to_string()))?.to_ascii_uppercase();
    let raw_target = parts.next().ok_or_else(|| (400, "Missing request target.".to_string()))?;
    let (raw_path, qs) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let path = percent_decode(raw_path);
    let query = parse_query(qs);

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_BYTES {
        return Err((413, format!("Request body exceeds {} MB limit.", MAX_BODY_BYTES / (1024 * 1024))));
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let remain = content_len - body.len();
        let to_read = remain.min(chunk.len());
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut chunk[..to_read]))
            .await
            .map_err(|_| (408, "Body read timed out.".to_string()))?
            .map_err(|e| (400, format!("Body read error: {e}")))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);
    Ok(HttpRequest { method, path, query, headers, body })
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

async fn write_json(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, Last-Event-ID, X-LSCode-Signature-256, X-Hub-Signature-256, Stripe-Signature, Sentry-Hook-Signature\r\nAccess-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\nConnection: close\r\n\r\n",
        status,
        status_reason(status),
        payload.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await
}

/// `host` or `host:port` (or `[::1]:port`) naming this computer itself.
fn is_this_computer(authority: &str) -> bool {
    let a = authority.trim().to_ascii_lowercase();
    let host = match a.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => match a.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
            _ => a.as_str(),
        },
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// With `--no-auth` there is no token: the only thing that says who is asking is where the request
/// comes from. This turns away the requests that do not come from a program on this computer.
///
/// Without it, any web page open in the user's browser could send requests to
/// `http://127.0.0.1:<port>`: start a session in full access and have it run commands. The
/// browser says which page a request comes from (`Origin`), and under which name the server was
/// reached (`Host`: a page can give its own name this computer's address). Both must be this
/// computer. A program that is not a browser sends no `Origin`, and is let through as before.
fn not_from_here(state: &ServerState, req: &HttpRequest) -> Option<&'static str> {
    if state.token.is_some() {
        return None;
    }
    if !req.headers.get("host").is_some_and(|h| is_this_computer(h)) {
        return Some("This server runs without a token and answers only requests addressed to 127.0.0.1 or localhost.");
    }
    if let Some(origin) = req.headers.get("origin") {
        let o = origin.trim().to_ascii_lowercase();
        let local = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(is_this_computer);
        if !local {
            return Some("This server runs without a token and does not answer requests from web pages of other sites. Start it with a token to use it from one.");
        }
    }
    None
}

fn check_auth(state: &ServerState, req: &HttpRequest) -> bool {
    let Some(ref expected) = state.token else {
        return true;
    };
    let supplied = req
        .headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .or_else(|| req.query.get("token").map(String::as_str));
    let Some(got) = supplied else {
        return false;
    };
    ct_eq(got.as_bytes(), expected.as_bytes())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_json_body(body: &[u8]) -> Result<Value, (u16, String)> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| (400, format!("Invalid JSON body: {e}")))
}

fn event_kind(ev: &Event) -> &'static str {
    match ev {
        Event::TurnStarted => "turn_started",
        Event::UserMessage(_) => "user_message",
        Event::MessageQueued(_) => "message_queued",
        Event::Replayed { .. } => "replayed",
        Event::Text(_) => "text",
        Event::Reasoning(_) => "reasoning",
        Event::ToolStarted { .. } => "tool_started",
        Event::ToolProgress { .. } => "tool_progress",
        Event::ToolFinished { .. } => "tool_finished",
        Event::PermissionNeeded { .. } => "permission_needed",
        Event::PermissionOver { .. } => "permission_over",
        Event::GoalReview { .. } => "goal_review",
        Event::Question { .. } => "question",
        Event::TurnFinished(_) => "turn_finished",
        Event::Usage(_) => "usage",
        Event::State(_) => "state",
        Event::Verification(_) => "verification",
        Event::Checkpoints(_) => "checkpoints",
        Event::Mcp(_) => "mcp",
        Event::Skills(_) => "skills",
        Event::Cleared => "cleared",
        Event::Refreshed { .. } => "refreshed",
        Event::Repeat(_) => "repeat",
        Event::Judge { .. } => "judge",
        Event::Attention(_) => "attention",
        Event::AttentionOver(_) => "attention_over",
        Event::Notice(_) => "notice",
        Event::Error(_) => "error",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SseCursor {
    FromStart,
    After(u64),
    Live,
}

/// Ends a session: its work stops, and everyone reading its events is told there are no more.
/// Only the work was stopped before. A reader's stream stayed open, and as long as it did the
/// session behind it stayed in memory.
fn close_session(s: &crate::daemon::Session) {
    s.handle.cancel();
    s.handle.leave(true);
    let mut sh = s.shared.lock().unwrap();
    sh.ended = true;
    sh.subs.clear();
}

/// How long a session nobody reads and nothing runs in is kept by `lscode serve`.
const IDLE_SESSION: Duration = Duration::from_secs(6 * 3600);

/// Lets go of the sessions that are over, or that nobody has used for hours. `lscode serve` kept
/// every session it was ever asked for until it was stopped.
fn drop_idle_sessions(sessions: &Sessions, idle: Duration) -> usize {
    let mut map = sessions.lock().unwrap();
    let gone: Vec<String> = map
        .iter()
        .filter(|(_, s)| {
            let mut sh = s.shared.lock().unwrap();
            sh.subs.retain(|tx| !tx.is_closed());
            sh.ended || (!sh.busy && sh.pending.is_none() && sh.subs.is_empty() && sh.last_active.elapsed() > idle)
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in &gone {
        if let Some(s) = map.remove(id) {
            close_session(&s);
        }
    }
    gone.len()
}

async fn stream_session_sse(
    stream: &mut TcpStream,
    state: &ServerState,
    session_id: &str,
    cursor: SseCursor,
    stop: CancellationToken,
) -> std::io::Result<()> {
    let session = state.sessions.lock().unwrap().get(session_id).cloned();
    let Some(sess) = session else {
        return write_json(stream, 404, &json!({ "error": format!("Session \"{session_id}\" not found.") })).await;
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    // Subscribe & snapshot atomically under the shared lock BEFORE writing HTTP 200 headers so a
    // client opening `?after=live` and awaiting response headers before posting a message never
    // misses the first event of the new turn and never receives replayed events from prior turns.
    let (initial_snaps, missed_log, replayed_up_to): (Vec<Event>, Vec<(u64, Arc<Event>)>, u64) = {
        let mut sh = sess.shared.lock().unwrap();
        sh.subs.push(tx);
        match cursor {
            SseCursor::FromStart => {
                let snaps = sh.current.all();
                let missed: Vec<(u64, Arc<Event>)> = sh
                    .log
                    .iter()
                    .filter(|(seq, _)| *seq > 0)
                    .map(|(seq, ev)| (*seq, Arc::clone(ev)))
                    .collect();
                let hi = missed.last().map(|(s, _)| *s).unwrap_or(0);
                (snaps, missed, hi)
            }
            SseCursor::After(after_seq) => {
                let missed = crate::daemon::unseen(&sh.log, &sh.cuts, after_seq);
                let hi = missed.last().map(|(s, _)| *s).unwrap_or(after_seq).max(sh.seq.min(after_seq));
                (Vec::new(), missed, hi)
            }
            SseCursor::Live => {
                let hi = sh.log.last().map(|(s, _)| *s).unwrap_or(0).max(sh.seq);
                (Vec::new(), Vec::new(), hi)
            }
        }
    };

    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\nAccess-Control-Allow-Origin: *\r\n\r\nretry: 2000\n\n";
    stream.write_all(head.as_bytes()).await?;
    if cursor == SseCursor::Live && replayed_up_to > 0 {
        let marker = format!("id: {replayed_up_to}\n: live\n\n");
        stream.write_all(marker.as_bytes()).await?;
    }
    stream.flush().await?;
    for ev in initial_snaps {
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
        let frame = format!("id: 0\nevent: {}\ndata: {data}\n\n", event_kind(&ev));
        if stream.write_all(frame.as_bytes()).await.is_err() {
            return Ok(());
        }
    }
    let mut last_sent = replayed_up_to;
    for (seq, ev) in missed_log {
        let data = serde_json::to_string(ev.as_ref()).unwrap_or_else(|_| "{}".to_string());
        let frame = format!("id: {seq}\nevent: {}\ndata: {data}\n\n", event_kind(ev.as_ref()));
        if stream.write_all(frame.as_bytes()).await.is_err() {
            return Ok(());
        }
        if seq > last_sent {
            last_sent = seq;
        }
    }
    let _ = stream.flush().await;

    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.tick().await;
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = heartbeat.tick() => {
                if stream.write_all(b": keepalive\n\n").await.is_err() || stream.flush().await.is_err() {
                    break;
                }
            }
            ev = rx.recv() => {
                let Some((seq, ev)) = ev else { break };
                if seq <= last_sent {
                    continue;
                }
                last_sent = seq;
                let data = serde_json::to_string(ev.as_ref()).unwrap_or_else(|_| "{}".to_string());
                let frame = format!("id: {seq}\nevent: {}\ndata: {data}\n\n", event_kind(ev.as_ref()));
                if stream.write_all(frame.as_bytes()).await.is_err() || stream.flush().await.is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

async fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>, stop: CancellationToken) -> std::io::Result<()> {
    let req = match read_http_request(&mut stream).await {
        Ok(r) => r,
        Err((code, msg)) => return write_json(&mut stream, code, &json!({ "error": msg })).await,
    };

    // The endpoints that carry their own proof (a signature) and are called by other services,
    // which may reach this computer under any name.
    let signed = req.method == "POST" && (req.path.starts_with("/v1/webhooks/") || req.path.starts_with("/v1/channels/"));
    if !signed && let Some(why) = not_from_here(&state, &req) {
        return write_json(&mut stream, 403, &json!({ "error": why })).await;
    }

    if req.method == "OPTIONS" {
        let head = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, Last-Event-ID, X-LSCode-Signature-256, X-Hub-Signature-256, Stripe-Signature, Sentry-Hook-Signature\r\nAccess-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\nConnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        return stream.flush().await;
    }

    // Public endpoints (health, OpenAPI schema, HMAC-authenticated webhooks, channel webhooks).
    if req.method == "GET" && req.path == "/v1/health" {
        // Anyone may ask whether the server is up. Where on this computer it works is told only
        // to a caller who may use it.
        let mut health = health_payload(&state);
        if !check_auth(&state, &req) {
            health.as_object_mut().map(|h| h.remove("cwd"));
        }
        return write_json(&mut stream, 200, &health).await;
    }
    if req.method == "GET" && req.path == "/v1/openapi.json" {
        return write_json(&mut stream, 200, &openapi_spec()).await;
    }
    if req.method == "POST" {
        if let Some(slug) = req.path.strip_prefix("/v1/webhooks/").filter(|s| !s.is_empty() && !s.contains('/')) {
            let sess = (!state.webhook_dry_dispatch).then(|| state.sessions.clone());
            let outcome = crate::workflows::handle_webhook_delivery(slug, &req.headers, &req.body, sess, false);
            return write_json(&mut stream, outcome.status_code, &json!(outcome)).await;
        }
        if req.path == "/v1/channels/teams/events" {
            let sess = (!state.webhook_dry_dispatch).then(|| state.sessions.clone());
            let (code, body) = crate::channels::teams::handle_inbound_webhook(&req.headers, &req.body, sess).await;
            return write_json(&mut stream, code, &body).await;
        }
        if req.path == "/v1/channels/gchat/events" {
            let sess = (!state.webhook_dry_dispatch).then(|| state.sessions.clone());
            let (code, body) = crate::channels::gchat::handle_inbound_webhook(&req.headers, &req.body, sess).await;
            return write_json(&mut stream, code, &body).await;
        }
    }

    // Authenticate all protected developer API endpoints.
    if !check_auth(&state, &req) {
        return write_json(&mut stream, 401, &json!({ "error": "Unauthorized. Pass Authorization: Bearer <token>." })).await;
    }

    // Full-duplex Voice Gateway WebSocket (`GET /v1/voice/live?voice=Aoede&model=gemini-4-live`)
    // Lets custom mobile/web apps and WhatsApp Calling / LiveKit bridges stream raw 16kHz PCM audio
    // in and receive 24kHz PCM voice audio + live transcripts + LS Code Jarvis tool execution out.
    if req.method == "GET" && req.path == "/v1/voice/live" {
        if let Some(ws_key) = req.headers.get("sec-websocket-key").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            return handle_voice_live_ws(stream, &ws_key, &req.query, stop).await;
        }
        return write_json(
            &mut stream,
            426,
            &json!({ "error": "WebSocket upgrade required. Connect via ws://.../v1/voice/live with Authorization: Bearer <token>." }),
        )
        .await;
    }

    // Live SSE event stream for a session (honors `Last-Event-ID` header or `?after=<seq>` for gapless replay).
    if req.method == "GET" && req.path.starts_with("/v1/sessions/") && req.path.ends_with("/events") {
        let mid = &req.path["/v1/sessions/".len()..req.path.len() - "/events".len()];
        if !mid.is_empty() && !mid.contains('/') {
            let cursor = match req
                .headers
                .get("last-event-id")
                .or_else(|| req.query.get("after"))
                .map(|s| s.trim())
            {
                Some(s) if s.eq_ignore_ascii_case("live") || s.eq_ignore_ascii_case("latest") || s.eq_ignore_ascii_case("now") => {
                    SseCursor::Live
                }
                Some(s) => match s.parse::<u64>() {
                    Ok(n) if n > 0 => SseCursor::After(n),
                    _ => SseCursor::FromStart,
                },
                None => SseCursor::FromStart,
            };
            return stream_session_sse(&mut stream, &state, mid, cursor, stop).await;
        }
    }

    let (status, payload) = route_api(&state, &req).await;
    write_json(&mut stream, status, &payload).await
}

/// What a question the session is waiting on looks like to a caller of `wait`.
fn pending_of(ev: &Event) -> Option<Value> {
    match ev {
        Event::PermissionNeeded { id, summary, detail, .. } => Some(json!({ "kind": "permission", "id": id, "summary": summary, "detail": detail })),
        Event::Question { id, question, options } => Some(json!({ "kind": "question", "id": id, "question": question, "options": options })),
        Event::GoalReview { id, criteria } => Some(json!({ "kind": "goal_review", "id": id, "criteria": criteria })),
        _ => None,
    }
}

/// Sends `content` (if any) and answers when its turn is over, or when the session needs something
/// from the caller.
///
/// Two things were wrong with waiting. A message sent while another turn was running came back
/// with that turn's answer, because the first "turn finished" was taken for its own. And a turn
/// that asked for permission, or asked a question, could not be answered by the caller, who was
/// still inside this request: it sat until the time ran out and came back as "timeout". Now the
/// answer is `status: "needs_input"` with the question in `pending`; answer it with
/// `POST .../permissions`, then call `POST .../wait` for the rest. `"on_question": "wait"` keeps
/// waiting instead, for when somebody else answers.
async fn wait_for_turn(s: &Arc<crate::daemon::Session>, id: &str, body: &Value, content: Option<&str>) -> (u16, Value) {
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    let return_on_question = body.get("on_question").and_then(Value::as_str) != Some("wait");
    let (busy, open) = {
        let mut sh = s.shared.lock().unwrap();
        sh.subs.push(tx);
        // A question that is open already, asked before this call.
        let open = sh.pending.and_then(|p| sh.log.iter().rev().find_map(|(_, ev)| pending_of(ev).filter(|v| v["id"] == p)));
        (sh.busy, open)
    };
    if content.is_none() {
        if !busy {
            return (200, json!({ "session_id": id, "status": "idle", "answer": "", "errors": [], "schema_version": 2 }));
        }
        if let Some(pending) = open.filter(|_| return_on_question) {
            return (200, json!({ "session_id": id, "status": "needs_input", "pending": pending, "answer": "", "errors": [], "schema_version": 2 }));
        }
    }
    // While another turn runs, this message waits its turn. What is seen until it starts is not its answer.
    let mut mine = content.is_none() || !busy;
    if let Some(content) = content {
        s.handle.send(Command::Submit(content.to_string()));
    }
    let mut answer = String::new();
    let mut clear_on_next_text = false;
    let mut checks = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut pending: Option<Value> = None;
    let timeout_secs = body.get("timeout_secs").and_then(Value::as_u64).unwrap_or(300).clamp(5, 1800);
    let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        while let Some((_, ev)) = rx.recv().await {
            if !mine {
                mine = matches!(ev.as_ref(), Event::UserMessage(t) if content.is_some_and(|c| t.trim() == c));
                continue;
            }
            match ev.as_ref() {
                Event::Text(t) => {
                    if clear_on_next_text {
                        answer.clear();
                        clear_on_next_text = false;
                    }
                    answer.push_str(t);
                }
                Event::ToolStarted { id: tool_id, .. } => {
                    if tool_id.starts_with("verify-") {
                        // Automatic post-turn verification must not wipe the model's final answer
                        // when verification passes; only replace it if a follow-up text reply arrives.
                        clear_on_next_text = true;
                    } else {
                        answer.clear();
                        clear_on_next_text = false;
                    }
                }
                Event::Verification(rows) => checks = rows.clone(),
                Event::Error(e) => errors.push(e.clone()),
                Event::TurnFinished(end) => return Some(*end),
                other => {
                    if return_on_question && let Some(asked) = pending_of(other) {
                        pending = Some(asked);
                        return None;
                    }
                }
            }
        }
        None
    })
    .await;
    let status = match (&res, &pending) {
        (_, Some(_)) => "needs_input",
        (Ok(Some(TurnEnd::Done)), _) => "done",
        (Ok(Some(TurnEnd::Cancelled)), _) => "cancelled",
        (Ok(Some(TurnEnd::BudgetReached)), _) => "budget_reached",
        (Ok(Some(TurnEnd::Failed)) | Ok(None), _) => "failed",
        (Err(_), _) => "timeout",
    };
    let usage = s.shared.lock().unwrap().current.usage().cloned();
    let measured = usage.clone().unwrap_or_default().measured();
    let mut out = json!({ "session_id": id, "status": status, "answer": answer.trim(), "errors": errors, "usage": usage, "schema_version": 2, "verification": checks, "verified": crate::agent::Proof::verified(status, &checks), "measured_usage": measured });
    if let Some(pending) = pending {
        out["pending"] = pending;
        out["next"] = json!(format!("Answer with POST /v1/sessions/{id}/permissions, then POST /v1/sessions/{id}/wait."));
    }
    (200, out)
}

/// Upgrades an authenticated `GET /v1/voice/live` request to a full-duplex RFC 6455 WebSocket
/// connected directly to LS Code's Gemini Live Jarvis bridge so custom apps, mobile clients, and
/// WhatsApp Calling / LiveKit gateways can stream 16 kHz PCM audio in and receive 24 kHz PCM + tool events out.
async fn handle_voice_live_ws(
    mut stream: TcpStream,
    ws_key: &str,
    query: &HashMap<String, String>,
    stop: CancellationToken,
) -> std::io::Result<()> {
    use base64::Engine as _;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::protocol::Role;
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    let mut accept_in = String::with_capacity(ws_key.len() + 36);
    accept_in.push_str(ws_key);
    accept_in.push_str("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, accept_in.as_bytes());
    let accept = base64::engine::general_purpose::STANDARD.encode(digest.as_ref());

    let upgrade = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(upgrade.as_bytes()).await?;
    stream.flush().await?;

    let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, None).await;
    let (mut ws_write, mut ws_read) = ws.split();

    let cfg = crate::voice::VoiceConfig::load();
    let override_model = query.get("model").cloned().filter(|s| !s.trim().is_empty());
    let override_voice = query.get("voice").cloned().filter(|s| !s.trim().is_empty());
    let initial_prompt = query.get("prompt").cloned().filter(|s| !s.trim().is_empty());

    let (in_tx, in_rx) = mpsc::channel::<crate::voice::gemini_live::LiveIn>(96);
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<crate::voice::gemini_live::LiveOut>();
    let live_cancel = stop.child_token();
    let bridge_cancel = live_cancel.clone();

    tokio::spawn(crate::voice::gemini_live::run_live_bridge(
        cfg,
        override_model,
        override_voice,
        initial_prompt,
        in_rx,
        out_tx,
        bridge_cancel,
    ));

    loop {
        tokio::select! {
            _ = live_cancel.cancelled() => break,
            Some(ev) = out_rx.recv() => {
                use crate::voice::gemini_live::LiveOut;
                let send_res = match ev {
                    LiveOut::AudioPcm24k(pcm) => ws_write.send(WsMsg::Binary(pcm.into())).await,
                    LiveOut::Ready { model, voice, provider } => {
                        ws_write.send(WsMsg::Text(json!({ "type": "ready", "model": model, "voice": voice, "provider": provider }).to_string().into())).await
                    }
                    LiveOut::State(state) => {
                        ws_write.send(WsMsg::Text(json!({ "type": "state", "state": state }).to_string().into())).await
                    }
                    LiveOut::TranscriptIn(text) => {
                        ws_write.send(WsMsg::Text(json!({ "type": "transcript_in", "text": text }).to_string().into())).await
                    }
                    LiveOut::TranscriptOut(text) => {
                        ws_write.send(WsMsg::Text(json!({ "type": "transcript_out", "text": text }).to_string().into())).await
                    }
                    LiveOut::Interrupted => {
                        ws_write.send(WsMsg::Text(json!({ "type": "interrupted" }).to_string().into())).await
                    }
                    LiveOut::ToolStart { name, label } => {
                        ws_write.send(WsMsg::Text(json!({ "type": "tool_start", "name": name, "label": label }).to_string().into())).await
                    }
                    LiveOut::ToolDone { name, ok, summary } => {
                        ws_write.send(WsMsg::Text(json!({ "type": "tool_done", "name": name, "ok": ok, "summary": summary }).to_string().into())).await
                    }
                    LiveOut::Error(message) => {
                        ws_write.send(WsMsg::Text(json!({ "type": "error", "message": message }).to_string().into())).await
                    }
                    LiveOut::Ended { reason, elapsed_secs } => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "ended", "reason": reason, "elapsed_secs": elapsed_secs }).to_string().into())).await;
                        break;
                    }
                    LiveOut::SideEffect(_) => Ok(()),
                };
                if send_res.is_err() {
                    break;
                }
            }
            maybe_in = ws_read.next() => {
                match maybe_in {
                    None | Some(Err(_)) | Some(Ok(WsMsg::Close(_))) => break,
                    Some(Ok(WsMsg::Binary(pcm))) => {
                        let _ = in_tx.try_send(crate::voice::gemini_live::LiveIn::AudioPcm16k(pcm.to_vec()));
                    }
                    Some(Ok(WsMsg::Text(txt))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                            match v["type"].as_str() {
                                Some("text") => {
                                    if let Some(t) = v["text"].as_str() {
                                        let _ = in_tx.send(crate::voice::gemini_live::LiveIn::TextTurn(t.to_string())).await;
                                    }
                                }
                                Some("stop") => {
                                    let _ = in_tx.send(crate::voice::gemini_live::LiveIn::Stop).await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    live_cancel.cancel();
    let _ = ws_write.send(WsMsg::Close(None)).await;
    Ok(())
}

fn health_payload(state: &ServerState) -> Value {
    let active_sessions = state.sessions.lock().unwrap().len();
    let plugins = crate::plugins::discover_all(&state.cwd);
    let workflows = crate::workflows::load();
    json!({
        "ok": true,
        "service": "lscode",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": state.started.elapsed().as_secs(),
        "cwd": state.cwd.display().to_string(),
        "active_sessions": active_sessions,
        "plugins_active": plugins.iter().filter(|p| p.active).count(),
        "workflows_enabled": workflows.iter().filter(|w| w.enabled).count(),
    })
}

fn effective_cwd(state: &ServerState, query: &HashMap<String, String>, body: Option<&Value>) -> PathBuf {
    body.and_then(|v| v.get("cwd").and_then(Value::as_str))
        .or_else(|| query.get("cwd").map(String::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.cwd.clone())
}

async fn route_api(state: &ServerState, req: &HttpRequest) -> (u16, Value) {
    match (req.method.as_str(), req.path.as_str()) {
        // ---- Sessions ----
        ("GET", "/v1/sessions") => {
            let live: Vec<Value> = state
                .sessions
                .lock()
                .unwrap()
                .values()
                .map(|s| json!(crate::daemon::info(s)))
                .collect();
            let saved: Vec<Value> = crate::history::list(&state.cwd)
                .into_iter()
                .take(30)
                .map(|h| json!({ "id": h.id, "title": h.title, "cwd": h.cwd, "updated": h.updated }))
                .collect();
            (200, json!({ "live": live, "saved": saved }))
        }
        ("POST", "/v1/sessions") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let folder = effective_cwd(state, &req.query, Some(&body));
            if !folder.is_dir() {
                return (400, json!({ "error": format!("Folder does not exist: {}", folder.display()) }));
            }
            let mut settings = Settings::for_new_session();
            if let Some(m) = body.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                settings.model_main = Some(m.to_string());
            }
            if let Some(eff) = body.get("effort").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                settings.effort = Some(eff.to_string());
            }
            if let Some(mode_s) = body.get("mode").and_then(Value::as_str) {
                if let Some(mode) = PermissionMode::from_arg(mode_s) {
                    settings.permission_mode = mode;
                }
            }
            match crate::daemon::new_session_with(&state.sessions, folder, settings, crate::agent::Extras::default()).await {
                Ok(sess) => (201, json!({ "session": crate::daemon::info(&sess), "events_url": format!("/v1/sessions/{}/events", sess.id) })),
                Err(e) => (500, json!({ "error": e.to_string() })),
            }
        }
        ("GET", p) if p.starts_with("/v1/sessions/") && !p["/v1/sessions/".len()..].contains('/') => {
            let id = &p["/v1/sessions/".len()..];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            let sh = s.shared.lock().unwrap();
            let last_event_id = sh.log.last().map(|(seq, _)| *seq).unwrap_or(0).max(sh.seq);
            (
                200,
                json!({
                    "id": s.id,
                    "cwd": s.cwd.display().to_string(),
                    "busy": sh.busy,
                    "pending": sh.pending,
                    "title": sh.title,
                    "last_event_id": last_event_id,
                    "state": sh.current.state(),
                    "usage": sh.current.usage(),
                    "checkpoints": sh.current.checkpoints(),
                }),
            )
        }
        ("DELETE", p) if p.starts_with("/v1/sessions/") && !p["/v1/sessions/".len()..].contains('/') => {
            let id = &p["/v1/sessions/".len()..];
            let removed = state.sessions.lock().unwrap().remove(id);
            match removed {
                Some(s) => {
                    close_session(&s);
                    (200, json!({ "ok": true, "closed": id }))
                }
                None => (404, json!({ "error": format!("Session \"{id}\" not found.") })),
            }
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/messages") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/messages".len()];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let content = body.get("content").or_else(|| body.get("prompt")).and_then(Value::as_str).unwrap_or("").trim();
            if content.is_empty() {
                return (400, json!({ "error": "Missing `content` field." }));
            }
            let wait = body.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            if !wait {
                let after_seq = {
                    let sh = s.shared.lock().unwrap();
                    sh.log.last().map(|(seq, _)| *seq).unwrap_or(0).max(sh.seq)
                };
                s.handle.send(Command::Submit(content.to_string()));
                return (202, json!({ "accepted": true, "session_id": id, "after_seq": after_seq }));
            }
            wait_for_turn(&s, id, &body, Some(content)).await
        }
        // Waits for the turn that is under way: after answering a question that `wait` returned
        // with, or after sending a message without `wait`.
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/wait") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/wait".len()];
            let body = if req.body.is_empty() { json!({}) } else { parse_json_body(&req.body).unwrap_or_else(|_| json!({})) };
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            wait_for_turn(&s, id, &body, None).await
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/permissions") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/permissions".len()];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            let perm_id = body.get("id").and_then(Value::as_u64).unwrap_or(0);
            if let Some(ans) = body.get("answer").and_then(Value::as_str) {
                s.handle.send(Command::Answer { id: perm_id, text: ans.to_string() });
                return (200, json!({ "ok": true, "answered": perm_id }));
            }
            let decision = match body.get("decision").and_then(Value::as_str).unwrap_or("deny").to_ascii_lowercase().as_str() {
                "once" | "allow" => Decision::Once,
                "always" => Decision::Always,
                _ => Decision::Deny,
            };
            s.handle.send(Command::Permission { id: perm_id, decision });
            (200, json!({ "ok": true, "id": perm_id }))
        }
        ("POST", "/v1/sessions/search") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let query = body.get("query").and_then(Value::as_str).unwrap_or("");
            let project_only = body.get("project_only").and_then(Value::as_bool).unwrap_or(false);
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let limit = body.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let max_age = body.get("max_age_days").and_then(Value::as_u64);
            let mut parsed = crate::history::parse_session_query(query, project_only.then_some(cwd.as_path()), limit, max_age);
            if parsed.role_filter.is_none() {
                parsed.role_filter = body.get("role").and_then(Value::as_str).map(str::to_string);
            }
            if parsed.file_filter.is_none() {
                parsed.file_filter = body.get("file").and_then(Value::as_str).map(str::to_string);
            }
            let sessions_root = crate::history::sessions_dir();
            let hits = tokio::task::spawn_blocking(move || crate::history::search_sessions_advanced(&sessions_root, &parsed))
                .await
                .unwrap_or_default();
            (200, json!({ "hits": hits }))
        }
        ("GET", p) if p.starts_with("/v1/sessions/") && p.ends_with("/excerpt") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/excerpt".len()];
            let around = req.query.get("query").or_else(|| req.query.get("around")).map(String::as_str);
            let max_chars = req.query.get("max_chars").and_then(|s| s.parse::<usize>().ok()).unwrap_or(10_000).clamp(500, 50_000);
            match crate::history::read_session_excerpt_around(id, around, max_chars) {
                Ok(excerpt) => (200, json!({ "session_id": id, "excerpt": excerpt })),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("GET", p) if p.starts_with("/v1/sessions/") && p.ends_with("/messages") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/messages".len()];
            let live_sess = state.sessions.lock().unwrap().get(id).cloned();
            if let Some(s) = live_sess {
                let events: Vec<Value> = {
                    let sh = s.shared.lock().unwrap();
                    sh.log.iter().map(|(seq, ev)| json!({ "seq": seq, "kind": event_kind(ev), "event": ev.as_ref() })).collect()
                };
                return (200, json!({ "session_id": id, "source": "live", "events": events }));
            }
            match crate::history::load(id) {
                Ok(saved) => (200, json!({ "session_id": id, "source": "saved", "title": saved.title, "cwd": saved.cwd, "messages": saved.messages })),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("GET", p) if p.starts_with("/v1/sessions/") && p.ends_with("/diff") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/diff".len()];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            let cwd = s.cwd.clone();
            let staged = req.query.get("staged").is_some_and(|v| v == "true" || v == "1");
            let diff_txt = tokio::task::spawn_blocking(move || {
                use crate::proc::Quiet;
                let mut cmd = std::process::Command::new("git");
                cmd.current_dir(&cwd).arg("diff");
                if staged {
                    cmd.arg("--staged");
                }
                cmd.quiet()
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            (200, json!({ "session_id": id, "staged": staged, "diff": diff_txt }))
        }
        ("GET", p) if p.starts_with("/v1/sessions/") && p.ends_with("/checkpoints") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/checkpoints".len()];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            let cps = s.shared.lock().unwrap().current.checkpoints();
            (200, json!({ "session_id": id, "checkpoints": cps }))
        }
        ("PATCH", p) if p.starts_with("/v1/sessions/") && !p["/v1/sessions/".len()..].contains('/') => {
            let id = &p["/v1/sessions/".len()..];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            if let Some(m) = body.get("model").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()) {
                s.handle.send(Command::SetModel(m.to_string()));
            }
            if let Some(e) = body.get("effort") {
                let eff = e.as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
                s.handle.send(Command::SetEffort(eff));
            }
            if let Some(mode_s) = body.get("mode").and_then(Value::as_str) {
                if let Some(mode) = PermissionMode::from_arg(mode_s) {
                    s.handle.send(Command::SetMode(mode));
                }
            }
            if let Some(b) = body.get("budget_usd") {
                s.handle.send(Command::SetBudget(b.as_f64().filter(|v| *v > 0.0)));
            }
            if let Some(title) = body.get("title").and_then(Value::as_str) {
                s.handle.send(Command::Rename(title.to_string()));
            }
            (200, json!({ "ok": true, "session_id": id }))
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/rewind") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/rewind".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let Some(cp) = body.get("checkpoint").or_else(|| body.get("id")).and_then(Value::as_u64) else {
                return (400, json!({ "error": "Missing `checkpoint` numeric ID." }));
            };
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            s.handle.send(Command::Rewind(cp));
            (200, json!({ "ok": true, "session_id": id, "checkpoint": cp }))
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/undo") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/undo".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let steps = body.get("steps").and_then(Value::as_u64).map(|n| n as usize);
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            s.handle.send(Command::Undo(steps));
            (200, json!({ "ok": true, "session_id": id }))
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/redo") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/redo".len()];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            s.handle.send(Command::Redo);
            (200, json!({ "ok": true, "session_id": id }))
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/compact") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/compact".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            match body.get("focus").and_then(Value::as_str).map(str::trim).filter(|f| !f.is_empty()) {
                Some(f) => s.handle.send(Command::CompactWith(f.to_string())),
                None => s.handle.send(Command::Compact),
            }
            (202, json!({ "accepted": true, "session_id": id }))
        }
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/cancel") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/cancel".len()];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            s.handle.cancel();
            (200, json!({ "ok": true, "cancelled": id }))
        }

        // ---- Models, Config & Permission Rules ----
        ("GET", "/v1/models") => {
            let mut models: Vec<crate::api::ModelInfo> = Vec::new();
            crate::providers::extend(&mut models, true);
            crate::local::extend(&mut models, true);
            crate::subscriptions::extend(&mut models);
            (200, json!({ "models": models }))
        }
        ("GET", "/v1/config") => {
            let s = Settings::load();
            (
                200,
                json!({
                    "permission_mode": s.permission_mode.label(),
                    "model_main": s.model_main,
                    "effort": s.effort,
                    "task_budget_usd": s.task_budget_usd,
                    "short_replies": s.short_replies,
                    "compact_off": s.compact_off,
                    "verify_on_finish_off": s.verify_on_finish_off,
                    "guard_off": s.guard_off,
                }),
            )
        }
        ("PATCH", "/v1/config") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let mut s = Settings::load();
            if let Some(m) = body.get("permission_mode").and_then(Value::as_str).and_then(PermissionMode::from_arg) {
                s.permission_mode = m;
            }
            if let Some(m) = body.get("model_main").and_then(Value::as_str) {
                s.model_main = if m.trim().is_empty() { None } else { Some(m.trim().to_string()) };
            }
            if let Some(e) = body.get("effort") {
                s.effort = e.as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
            }
            if let Some(b) = body.get("short_replies").and_then(Value::as_bool) {
                s.short_replies = b;
            }
            if let Some(b) = body.get("compact_off").and_then(Value::as_bool) {
                s.compact_off = b;
            }
            if let Some(b) = body.get("verify_on_finish_off").and_then(Value::as_bool) {
                s.verify_on_finish_off = b;
            }
            if let Err(e) = s.save() {
                return (500, json!({ "error": e.to_string() }));
            }
            (200, json!({ "ok": true }))
        }
        ("GET", "/v1/rules") => {
            let cwd = effective_cwd(state, &req.query, None);
            let rs = crate::rules::RuleSet::load(&cwd);
            (200, json!({ "user": rs.user_rules(), "project": rs.project_rules() }))
        }
        ("POST", "/v1/rules") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let effect = match body.get("effect").and_then(Value::as_str).unwrap_or("ask").to_ascii_lowercase().as_str() {
                "allow" => crate::rules::Effect::Allow,
                "deny" => crate::rules::Effect::Deny,
                _ => crate::rules::Effect::Ask,
            };
            let tool = body.get("tool").and_then(Value::as_str).unwrap_or("*");
            let pattern = body.get("pattern").and_then(Value::as_str).unwrap_or("*");
            let note = body.get("note").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            match crate::rules::add_user_rule(effect, tool, pattern, note) {
                Ok(rule) => (201, json!({ "ok": true, "rule": rule })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("DELETE", p) if p.starts_with("/v1/rules/") && !p["/v1/rules/".len()..].contains('/') => {
            let idx_str = &p["/v1/rules/".len()..];
            let Ok(idx) = idx_str.parse::<usize>() else {
                return (400, json!({ "error": "Rule index must be a 1-based integer." }));
            };
            match crate::rules::remove_user_rule(idx) {
                Ok(r) => (200, json!({ "ok": true, "removed": r })),
                Err(e) => (404, json!({ "error": e })),
            }
        }

        // ---- Schedules (Cron, Retries, Delivery & Chaining) ----
        ("GET", "/v1/schedules") => (200, crate::schedule::view_json()),
        ("POST", "/v1/schedules") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let folder = effective_cwd(state, &req.query, Some(&body));
            let task = body.get("task").or_else(|| body.get("prompt")).and_then(Value::as_str).unwrap_or("");
            let mode = body.get("mode").and_then(Value::as_str).and_then(PermissionMode::from_arg).unwrap_or(PermissionMode::Ask);
            let when = if let Some(cron_expr) = body.get("cron").and_then(Value::as_str).map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').trim()).filter(|s| !s.is_empty()) {
                let tz = body.get("timezone").and_then(Value::as_str).map(str::to_string);
                let expanded = crate::schedule::expand_cron_macro(cron_expr).to_string();
                if let Err(e) = crate::schedule::parse_cron_expr(&expanded) {
                    return (400, json!({ "error": e }));
                }
                crate::schedule::When::Cron { expr: expanded, tz }
            } else if let Some(when_str) = body.get("when").and_then(Value::as_str) {
                let words: Vec<&str> = when_str.split_whitespace().collect();
                match crate::schedule::parse_when(&words) {
                    Ok((w, _)) => w,
                    Err(e) => return (400, json!({ "error": e })),
                }
            } else {
                match serde_json::from_value::<crate::schedule::When>(body.get("when").cloned().unwrap_or(Value::Null)) {
                    Ok(w) => w,
                    Err(_) => return (400, json!({ "error": "Provide `when` (e.g. \"daily 09:00\" or \"every 30m\") or `cron` (5-field expression)." })),
                }
            };
            let opts = crate::schedule::JobOptions {
                name: body.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                timezone: body.get("timezone").and_then(Value::as_str).map(str::to_string),
                model: body.get("model").and_then(Value::as_str).map(str::to_string),
                effort: body.get("effort").and_then(Value::as_str).map(str::to_string),
                max_retries: body.get("max_retries").and_then(Value::as_u64).unwrap_or(0) as u32,
                retry_backoff_secs: body.get("retry_backoff_secs").and_then(Value::as_u64).unwrap_or(30),
                deliver_to: body.get("deliver_to").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                on_success: body.get("on_success").and_then(|v| serde_json::from_value(v.clone()).ok()),
                on_failure: body.get("on_failure").and_then(|v| serde_json::from_value(v.clone()).ok()),
                script: body.get("script").and_then(Value::as_str).map(str::to_string),
                max_runs: body.get("max_runs").and_then(Value::as_u64).map(|n| n as u32),
                // `"enabled": false` was not looked at: a task made to be switched on later was on at once.
                off: body.get("enabled").and_then(Value::as_bool) == Some(false),
            };
            match crate::schedule::add_with_options(when, &folder, task, mode, opts) {
                Ok(job) => (201, json!({ "schedule": job })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("PATCH", p) if p.starts_with("/v1/schedules/") && !p["/v1/schedules/".len()..].contains('/') => {
            let id = &p["/v1/schedules/".len()..];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let has_edit_fields = ["name", "when", "cron", "task", "prompt", "script", "timezone", "model", "effort", "mode", "max_retries", "max_runs"]
                .iter()
                .any(|k| body.get(*k).is_some());
            if !has_edit_fields {
                let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                return match crate::schedule::set_enabled(id, enabled) {
                    Ok(job) => (200, json!({ "ok": true, "schedule": job })),
                    Err(e) => (404, json!({ "error": e })),
                };
            }
            let when = if let Some(cron_expr) = body.get("cron").and_then(Value::as_str).map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').trim()).filter(|s| !s.is_empty()) {
                let tz = body.get("timezone").and_then(Value::as_str).map(str::to_string);
                let expanded = crate::schedule::expand_cron_macro(cron_expr).to_string();
                if let Err(e) = crate::schedule::parse_cron_expr(&expanded) {
                    return (400, json!({ "error": e }));
                }
                Some(crate::schedule::When::Cron { expr: expanded, tz })
            } else if let Some(when_str) = body.get("when").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                let words: Vec<&str> = when_str.split_whitespace().collect();
                match crate::schedule::parse_when(&words) {
                    Ok((w, _)) => Some(w),
                    Err(e) => return (400, json!({ "error": e })),
                }
            } else if let Some(w_val) = body.get("when").filter(|v| v.is_object()) {
                match serde_json::from_value::<crate::schedule::When>(w_val.clone()) {
                    Ok(w) => Some(w),
                    Err(e) => return (400, json!({ "error": format!("Invalid when: {e}") })),
                }
            } else {
                None
            };
            let opt_str = |k: &str| body.get(k).map(|v| v.as_str().map(str::to_string));
            let patch = crate::schedule::JobPatch {
                name: body.get("name").and_then(Value::as_str).map(str::to_string),
                when,
                task: body.get("task").or_else(|| body.get("prompt")).and_then(Value::as_str).map(str::to_string),
                script: opt_str("script"),
                mode: body.get("mode").and_then(Value::as_str).and_then(PermissionMode::from_arg),
                timezone: opt_str("timezone"),
                model: opt_str("model"),
                effort: opt_str("effort"),
                max_retries: body.get("max_retries").and_then(Value::as_u64).map(|n| n as u32),
                max_runs: body.get("max_runs").map(|v| v.as_u64().map(|n| n as u32)),
                enabled: body.get("enabled").and_then(Value::as_bool),
            };
            match crate::schedule::update_by_id(id, patch) {
                Ok(job) => (200, json!({ "ok": true, "schedule": job })),
                Err(e) if e.contains("No scheduled task") => (404, json!({ "error": e })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("DELETE", p) if p.starts_with("/v1/schedules/") && !p["/v1/schedules/".len()..].contains('/') => {
            let id = &p["/v1/schedules/".len()..];
            match crate::schedule::remove_by_id(id) {
                Ok(job) => (200, json!({ "ok": true, "removed": job.id })),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/schedules/") && p.ends_with("/run") => {
            let id = &p["/v1/schedules/".len()..p.len() - "/run".len()];
            match crate::schedule::run_now_by_id(id) {
                Ok(job) => (202, json!({ "ok": true, "queued": job.id })),
                Err(e) => (404, json!({ "error": e })),
            }
        }

        // ---- Memory (BM25 Indexed 3-Tier) ----
        ("GET", "/v1/memory") => {
            let cwd = effective_cwd(state, &req.query, None);
            let st = crate::memory::stats(&cwd);
            (
                200,
                json!({
                    "project": crate::memory::facts(crate::memory::Scope::Project, &cwd),
                    "personal": crate::memory::facts(crate::memory::Scope::Personal, &cwd),
                    "user": crate::memory::facts(crate::memory::Scope::UserProfile, &cwd),
                    "stats": st,
                }),
            )
        }
        ("POST", "/v1/memory") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let action = body.get("action").and_then(Value::as_str).unwrap_or("add").to_ascii_lowercase();
            let scope = crate::memory::Scope::from_str(body.get("scope").and_then(Value::as_str).unwrap_or("project"));
            let tags: Vec<String> = body
                .get("tags")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let importance = body.get("importance").and_then(Value::as_u64).map(|v| v.clamp(1, 5) as u8);
            match action.as_str() {
                "add" => {
                    let fact = body.get("fact").and_then(Value::as_str).unwrap_or("");
                    match crate::memory::add_with_meta(scope, &cwd, fact, &tags, importance) {
                        Ok(added) => (200, json!({ "ok": true, "added": added, "scope": scope.api_name() })),
                        Err(e) => (400, json!({ "error": e })),
                    }
                }
                "update" | "replace" => {
                    let old = body.get("old_text").or_else(|| body.get("old_fact")).and_then(Value::as_str).unwrap_or("");
                    let fact = body.get("fact").and_then(Value::as_str).unwrap_or("");
                    match crate::memory::replace_with_meta(scope, &cwd, old, fact, &tags, importance) {
                        Ok(msg) => (200, json!({ "ok": true, "message": msg })),
                        Err(e) => (400, json!({ "error": e })),
                    }
                }
                "forget" | "delete" => {
                    let needle = body.get("fact").or_else(|| body.get("old_text")).and_then(Value::as_str).unwrap_or("");
                    match crate::memory::forget_matching(scope, &cwd, needle) {
                        Ok(gone) => (200, json!({ "ok": true, "removed": gone })),
                        Err(e) => (400, json!({ "error": e })),
                    }
                }
                "reindex" => match crate::memory::reindex_all(&cwd) {
                    Ok(st) => (200, json!({ "ok": true, "stats": st })),
                    Err(e) => (500, json!({ "error": e })),
                },
                other => (400, json!({ "error": format!("Unknown memory action \"{other}\".") })),
            }
        }
        ("POST", "/v1/memory/curate") => {
            let body = if req.body.is_empty() {
                json!({})
            } else {
                match parse_json_body(&req.body) {
                    Ok(v) => v,
                    Err((c, m)) => return (c, json!({ "error": m })),
                }
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let scope = body.get("scope").and_then(Value::as_str).and_then(crate::memory::Scope::parse_opt);
            let opts = crate::memory::CurateOptions {
                dry_run: body.get("dry_run").and_then(Value::as_bool).unwrap_or(false),
                min_similarity: body.get("min_similarity").and_then(Value::as_f64),
                stale_days: body.get("stale_days").and_then(Value::as_u64),
                max_prune_importance: body.get("max_prune_importance").and_then(Value::as_u64).map(|v| v as u8),
            };
            let res = match scope {
                Some(sc) => crate::memory::curate(sc, &cwd, &opts),
                None => crate::memory::curate_all(&cwd, &opts),
            };
            match res {
                Ok(report) => (200, json!({ "ok": true, "report": report })),
                Err(e) => (500, json!({ "error": e })),
            }
        }
        ("POST", "/v1/memory/search") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let query = body.get("query").and_then(Value::as_str).unwrap_or("");
            let scope = body.get("scope").and_then(Value::as_str).and_then(crate::memory::Scope::parse_opt);
            let tag = body.get("tag").and_then(Value::as_str);
            let limit = body.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let hits = crate::memory::search_ranked(&cwd, query, scope, tag, limit);
            (200, json!({ "hits": hits }))
        }

        // ---- Skills & Self-Improvement ----
        ("GET", "/v1/skills") => {
            let cwd = effective_cwd(state, &req.query, None);
            let settings = Settings::load();
            let telemetry = crate::skills::load_telemetry();
            let list: Vec<Value> = crate::skills::discover_all(&cwd)
                .into_iter()
                .map(|s| {
                    let t = telemetry.get(&s.name.to_ascii_lowercase()).cloned().unwrap_or_default();
                    json!({
                        "name": s.name,
                        "description": s.description,
                        "origin": s.origin,
                        "enabled": crate::skills::is_on(&s, &settings),
                        "telemetry": t,
                    })
                })
                .collect();
            (200, json!({ "skills": list }))
        }
        ("POST", "/v1/skills/audit") => {
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let report = crate::skills::audit_skills(&cwd);
            (200, json!({ "report": report, "text": report.format_report() }))
        }
        ("POST", "/v1/skills/consolidate") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let keep = body.get("keep").and_then(Value::as_str).unwrap_or("");
            let merge = body.get("merge").and_then(Value::as_str).unwrap_or("");
            match crate::skills::consolidate_skills(&cwd, keep, merge) {
                Ok(msg) => (200, json!({ "ok": true, "message": msg })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("POST", "/v1/skills/prune") => {
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let cwd = effective_cwd(state, &req.query, Some(&body));
            match crate::skills::prune_orphan_stats(&cwd) {
                Ok(n) => (200, json!({ "ok": true, "pruned": n })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("GET", "/v1/skills/snapshots") => {
            let name = req.query.get("name").map(String::as_str);
            (200, json!({ "snapshots": crate::skills::list_snapshots(name) }))
        }
        ("POST", "/v1/skills/rollback") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let name = body.get("name").and_then(Value::as_str).unwrap_or("");
            let snap = body.get("snapshot_id").and_then(Value::as_str);
            match crate::skills::rollback_skill(&cwd, name, snap) {
                Ok(msg) => (200, json!({ "ok": true, "message": msg })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("GET", "/v1/skills/proposals") => {
            let all = req.query.get("all").is_some_and(|v| v == "true" || v == "1");
            (200, json!({ "proposals": crate::skills::list_proposals(all) }))
        }
        ("POST", p) if p.starts_with("/v1/skills/proposals/") && !p["/v1/skills/proposals/".len()..].contains('/') => {
            let id = &p["/v1/skills/proposals/".len()..];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let action = body.get("action").and_then(Value::as_str).unwrap_or("approve").to_ascii_lowercase();
            let res = if action == "dismiss" {
                crate::skills::dismiss_proposal(id)
            } else {
                crate::skills::approve_proposal(&cwd, id)
            };
            match res {
                Ok(msg) => (200, json!({ "ok": true, "message": msg })),
                Err(e) => (400, json!({ "error": e })),
            }
        }

        // ---- Plugins ----
        ("GET", "/v1/plugins") => {
            let cwd = effective_cwd(state, &req.query, None);
            (200, crate::plugins::view(&cwd))
        }
        ("POST", "/v1/plugins") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let scope = body.get("scope").and_then(Value::as_str).unwrap_or("personal");
            if let Some(folder) = body.get("folder").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                match crate::plugins::install_from_folder(&cwd, Path::new(folder), scope) {
                    Ok(loaded) => {
                        for sess in state.sessions.lock().unwrap().values() {
                            sess.handle.send(Command::ReloadPlugins);
                        }
                        (201, json!({ "ok": true, "id": loaded.manifest.id, "origin": loaded.origin, "active": loaded.active }))
                    }
                    Err(e) => (400, json!({ "error": e })),
                }
            } else {
                let id = body.get("id").and_then(Value::as_str).unwrap_or("");
                let desc = body.get("description").and_then(Value::as_str).unwrap_or("");
                match crate::plugins::create_scaffold(&cwd, scope, id, desc) {
                    Ok(path) => {
                        for sess in state.sessions.lock().unwrap().values() {
                            sess.handle.send(Command::ReloadPlugins);
                        }
                        (201, json!({ "ok": true, "id": id, "path": path.display().to_string() }))
                    }
                    Err(e) => (400, json!({ "error": e })),
                }
            }
        }
        ("DELETE", p) if p.starts_with("/v1/plugins/") && !p["/v1/plugins/".len()..].contains('/') => {
            let id = &p["/v1/plugins/".len()..];
            let cwd = effective_cwd(state, &req.query, None);
            match crate::plugins::remove_plugin(&cwd, id) {
                Ok(removed) => {
                    for sess in state.sessions.lock().unwrap().values() {
                        sess.handle.send(Command::ReloadPlugins);
                    }
                    (200, json!({ "ok": true, "removed": removed }))
                }
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/plugins/") && p.ends_with("/test") => {
            let id = &p["/v1/plugins/".len()..p.len() - "/test".len()];
            let cwd = effective_cwd(state, &req.query, None);
            match crate::plugins::test_plugin(&cwd, id) {
                Ok(report) => (200, report),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/plugins/") && p.ends_with("/toggle") => {
            let id = &p["/v1/plugins/".len()..p.len() - "/toggle".len()];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            match crate::plugins::set_enabled(id, enabled) {
                Ok(()) => {
                    for sess in state.sessions.lock().unwrap().values() {
                        sess.handle.send(Command::ReloadPlugins);
                    }
                    (200, json!({ "ok": true, "id": id, "enabled": enabled }))
                }
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/plugins/") && p.ends_with("/trust") => {
            let id = &p["/v1/plugins/".len()..p.len() - "/trust".len()];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let cwd = effective_cwd(state, &req.query, Some(&body));
            let trusted = body.get("trusted").and_then(Value::as_bool).unwrap_or(true);
            match crate::plugins::trust_project_plugin(&cwd, id, trusted) {
                Ok(msg) => {
                    for sess in state.sessions.lock().unwrap().values() {
                        sess.handle.send(Command::ReloadPlugins);
                    }
                    (200, json!({ "ok": true, "message": msg }))
                }
                Err(e) => (400, json!({ "error": e })),
            }
        }

        // ---- Webhook & Scheduled Workflows ----
        ("GET", "/v1/workflows") => (200, crate::workflows::view(&state.cwd)),
        ("POST", "/v1/workflows") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let slug = body.get("slug").and_then(Value::as_str).unwrap_or("").to_string();
            let name = body.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let source = crate::workflows::WebhookSource::parse(body.get("source").and_then(Value::as_str).unwrap_or("custom"));
            let events: Vec<String> = body
                .get("events")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let folder = effective_cwd(state, &req.query, Some(&body));
            let prompt_template = body.get("prompt_template").or_else(|| body.get("prompt")).and_then(Value::as_str).unwrap_or("").to_string();
            let mode = body.get("mode").and_then(Value::as_str).and_then(PermissionMode::from_arg).unwrap_or(PermissionMode::AutoEdit);
            let cooldown_secs = body.get("cooldown_secs").and_then(Value::as_u64).unwrap_or(0);
            let notify = body.get("notify").and_then(Value::as_bool).unwrap_or(true);
            let secret = body.get("secret").and_then(Value::as_str).map(str::to_string);
            let timezone = body.get("timezone").and_then(Value::as_str).map(str::to_string);
            let schedule = if let Some(cron_s) = body.get("cron").and_then(Value::as_str).map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').trim()).filter(|s| !s.is_empty()) {
                let expanded = crate::schedule::expand_cron_macro(cron_s).to_string();
                if let Err(e) = crate::schedule::parse_cron_expr(&expanded) {
                    return (400, json!({ "error": e }));
                }
                Some(crate::schedule::When::Cron { expr: expanded, tz: timezone.clone() })
            } else if let Some(sched_s) = body.get("schedule").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let words: Vec<&str> = sched_s.split_whitespace().collect();
                match crate::schedule::parse_when(&words) {
                    Ok((w, _)) => Some(w),
                    Err(e) => return (400, json!({ "error": e })),
                }
            } else {
                body.get("schedule").and_then(|v| serde_json::from_value(v.clone()).ok())
            };
            let conditions = body.get("conditions").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let output_conditions = body.get("output_conditions").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let max_retries = body.get("max_retries").and_then(Value::as_u64).unwrap_or(0) as u32;
            let retry_backoff_secs = body.get("retry_backoff_secs").and_then(Value::as_u64).unwrap_or(30);
            let model = body.get("model").and_then(Value::as_str).map(str::to_string);
            let effort = body.get("effort").and_then(Value::as_str).map(str::to_string);
            let deliver_to = body.get("deliver_to").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let on_success = body.get("on_success").and_then(|v| serde_json::from_value(v.clone()).ok());
            let on_failure = body.get("on_failure").and_then(|v| serde_json::from_value(v.clone()).ok());
            match crate::workflows::add(crate::workflows::NewWorkflow {
                slug,
                name,
                source,
                events,
                folder,
                prompt_template,
                mode,
                cooldown_secs,
                notify,
                secret,
                schedule,
                timezone,
                conditions,
                output_conditions,
                max_retries,
                retry_backoff_secs,
                model,
                effort,
                deliver_to,
                on_success,
                on_failure,
            }) {
                Ok((wf, sec)) => (201, json!({ "workflow": wf, "secret": sec, "endpoint": format!("/v1/webhooks/{}", wf.slug) })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/workflows/") && p.ends_with("/toggle") => {
            let target = &p["/v1/workflows/".len()..p.len() - "/toggle".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            match crate::workflows::set_enabled(target, enabled) {
                Ok(wf) => (200, json!({ "ok": true, "workflow": wf })),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("POST", p) if p.starts_with("/v1/workflows/") && p.ends_with("/trigger") => {
            let target = &p["/v1/workflows/".len()..p.len() - "/trigger".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let event = body.get("event").and_then(Value::as_str).unwrap_or("manual");
            let payload = body.get("payload").cloned().unwrap_or_else(|| json!({}));
            let dry_run = body.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let sess = (!state.webhook_dry_dispatch && !dry_run).then(|| state.sessions.clone());
            let out = crate::workflows::trigger_manual(target, event, &payload, dry_run, sess);
            (out.status_code, json!(out))
        }
        ("POST", p) if p.starts_with("/v1/workflows/") && p.ends_with("/rotate-secret") => {
            let target = &p["/v1/workflows/".len()..p.len() - "/rotate-secret".len()];
            let body = parse_json_body(&req.body).unwrap_or_else(|_| json!({}));
            let custom = body.get("secret").and_then(Value::as_str);
            match crate::workflows::rotate_secret(target, custom) {
                Ok((wf, next)) => (200, json!({ "ok": true, "slug": wf.slug, "secret": next })),
                Err(e) => (404, json!({ "error": e })),
            }
        }
        ("DELETE", p) if p.starts_with("/v1/workflows/") && !p["/v1/workflows/".len()..].contains('/') => {
            let target = &p["/v1/workflows/".len()..];
            match crate::workflows::remove(target) {
                Ok(removed) => (200, json!({ "ok": true, "removed": removed.slug })),
                Err(e) => (404, json!({ "error": e })),
            }
        }

        // ---- Voice & Jarvis Gateway API (Custom Apps, Mobile, WhatsApp Bridges) ----
        ("GET", "/v1/voice/status") => {
            let payload = crate::voice::ui_status_payload().await;
            (200, payload)
        }
        ("GET", "/v1/voice/voices") => {
            let gender = req.query.get("gender").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
            let voices: Vec<&crate::voice::VoiceOption> = crate::voice::VOICES
                .iter()
                .filter(|v| gender.is_empty() || gender == "all" || v.gender.eq_ignore_ascii_case(&gender))
                .collect();
            (200, json!({
                "voices": voices,
                "live_models": crate::voice::LIVE_MODELS,
                "tts_models": crate::voice::TTS_MODELS,
            }))
        }
        ("PATCH", "/v1/voice/config") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            match crate::voice::VoiceConfig::apply_patch(&body) {
                Ok(cfg) => (200, json!({ "ok": true, "config": cfg })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("POST", "/v1/voice/tts") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let text = body.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() {
                return (400, json!({ "error": "Field `text` is required." }));
            }
            let voice = body.get("voice").and_then(Value::as_str);
            let prefer_ogg = body.get("prefer_ogg").and_then(Value::as_bool).unwrap_or(false);
            match crate::voice::tts::synthesize_speech(text, voice, prefer_ogg).await {
                Ok(audio) => {
                    use base64::Engine as _;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&audio.bytes);
                    (200, json!({
                        "audio_base64": b64,
                        "mime_type": audio.mime_type,
                        "extension": audio.extension,
                        "voice": audio.voice_name,
                        "model": audio.model,
                        "duration_seconds": audio.duration_seconds,
                        "bytes": audio.bytes.len(),
                    }))
                }
                Err(e) => (502, json!({ "error": e })),
            }
        }
        ("POST", "/v1/voice/transcribe") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let b64 = body
                .get("audio_base64")
                .or_else(|| body.get("audioBase64"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if b64.is_empty() {
                return (400, json!({ "error": "Field `audio_base64` is required." }));
            }
            let mime = body
                .get("mime_type")
                .or_else(|| body.get("mimeType"))
                .and_then(Value::as_str)
                .unwrap_or("audio/ogg");
            let lang = body.get("language").and_then(Value::as_str);
            use base64::Engine as _;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
                return (400, json!({ "error": "Invalid base64 audio payload." }));
            };
            match crate::voice::tts::transcribe_audio_gemini(&bytes, mime, lang).await {
                Some(transcript) => (200, json!({ "transcript": transcript })),
                None => (502, json!({ "error": "Could not transcribe audio. Configure a Gemini key or sign in to LessStrict Voice." })),
            }
        }
        ("POST", "/v1/voice/audio-turn") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let mut prompt = body.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if prompt.is_empty() {
                if let Some(b64) = body.get("audio_base64").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    use base64::Engine as _;
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
                        return (400, json!({ "error": "Invalid base64 audio payload." }));
                    };
                    let mime = body.get("mime_type").and_then(Value::as_str).unwrap_or("audio/ogg");
                    let lang = body.get("language").and_then(Value::as_str);
                    prompt = match crate::voice::tts::transcribe_audio_gemini(&bytes, mime, lang).await {
                        Some(t) => t,
                        None => return (502, json!({ "error": "Failed to transcribe input audio." })),
                    };
                }
            }
            if prompt.is_empty() {
                return (400, json!({ "error": "Provide either `audio_base64` or `text`." }));
            }
            let session_id = body.get("session_id").and_then(Value::as_str);
            let sess = if let Some(id) = session_id {
                state.sessions.lock().unwrap().get(id).cloned()
            } else {
                let cwd = effective_cwd(state, &req.query, Some(&body));
                let mut s = Settings::load();
                if let Some(m) = body.get("model").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
                    s.model_main = Some(m.trim().to_string());
                }
                crate::daemon::new_session(&state.sessions, cwd, s).await.ok()
            };
            let Some(sess) = sess else {
                return (404, json!({ "error": "Could not resolve or create target session." }));
            };
            let (_, turn) = wait_for_turn(&sess, &sess.id, &body, Some(&prompt)).await;
            let reply_text = turn.get("answer").and_then(Value::as_str).unwrap_or("").to_string();
            let speak = body.get("reply_audio").and_then(Value::as_bool).unwrap_or(true);
            let voice = body.get("voice").and_then(Value::as_str);
            let prefer_ogg = body.get("prefer_ogg").and_then(Value::as_bool).unwrap_or(false);
            let mut resp = json!({
                "session_id": sess.id,
                "transcript": prompt,
                "reply_text": reply_text,
                "turn": turn,
            });
            if speak && !reply_text.is_empty() {
                if let Ok(audio) = crate::voice::tts::synthesize_speech(&reply_text, voice, prefer_ogg).await {
                    use base64::Engine as _;
                    resp["reply_audio_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(&audio.bytes));
                    resp["reply_audio_mime"] = json!(audio.mime_type);
                    resp["voice"] = json!(audio.voice_name);
                    resp["duration_seconds"] = json!(audio.duration_seconds);
                }
            }
            (200, resp)
        }

        // ---- JSON-RPC 2.0 (Single & Batch Array) ----
        ("POST", "/v1/rpc") => {
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((_, m)) => {
                    return (
                        400,
                        json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32700, "message": m } }),
                    );
                }
            };
            if let Some(arr) = body.as_array() {
                if arr.is_empty() {
                    return (
                        400,
                        json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32600, "message": "Empty JSON-RPC batch." } }),
                    );
                }
                let mut responses = Vec::with_capacity(arr.len());
                for item in arr.iter().take(50) {
                    responses.push(handle_jsonrpc(state, item).await);
                }
                (200, Value::Array(responses))
            } else {
                (200, handle_jsonrpc(state, &body).await)
            }
        }

        _ => (404, json!({ "error": format!("No route for {} {}", req.method, req.path) })),
    }
}

async fn handle_jsonrpc(state: &ServerState, req: &Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32600, "message": "Missing `method`." } });
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| state.cwd.clone());

    let result: Result<Value, (i32, String)> = match method {
        "health" => Ok(health_payload(state)),
        "memory.list" => Ok(json!({
            "project": crate::memory::facts(crate::memory::Scope::Project, &cwd),
            "personal": crate::memory::facts(crate::memory::Scope::Personal, &cwd),
            "user": crate::memory::facts(crate::memory::Scope::UserProfile, &cwd),
            "stats": crate::memory::stats(&cwd),
        })),
        "memory.search" => {
            let q = params.get("query").and_then(Value::as_str).unwrap_or("");
            let scope = params.get("scope").and_then(Value::as_str).and_then(crate::memory::Scope::parse_opt);
            let tag = params.get("tag").and_then(Value::as_str);
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            Ok(json!({ "hits": crate::memory::search_ranked(&cwd, q, scope, tag, limit) }))
        }
        "memory.add" => {
            let scope = crate::memory::Scope::from_str(params.get("scope").and_then(Value::as_str).unwrap_or("project"));
            let fact = params.get("fact").and_then(Value::as_str).unwrap_or("");
            let tags: Vec<String> = params
                .get("tags")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let importance = params.get("importance").and_then(Value::as_u64).map(|v| v.clamp(1, 5) as u8);
            crate::memory::add_with_meta(scope, &cwd, fact, &tags, importance)
                .map(|added| json!({ "added": added, "scope": scope.api_name() }))
                .map_err(|e| (-32602, e))
        }
        "skills.list" => {
            let counts = crate::skills::load_telemetry();
            let list: Vec<Value> = crate::skills::discover_all(&cwd)
                .into_iter()
                .map(|s| json!({ "name": s.name, "origin": s.origin, "description": s.description, "telemetry": counts.get(&s.name.to_ascii_lowercase()) }))
                .collect();
            Ok(json!({ "skills": list }))
        }
        "skills.audit" => {
            let report = crate::skills::audit_skills(&cwd);
            Ok(json!({ "report": report, "text": report.format_report() }))
        }
        "skills.consolidate" => {
            let keep = params.get("keep").and_then(Value::as_str).unwrap_or("");
            let merge = params.get("merge").and_then(Value::as_str).unwrap_or("");
            crate::skills::consolidate_skills(&cwd, keep, merge)
                .map(|m| json!({ "ok": true, "message": m }))
                .map_err(|e| (-32602, e))
        }
        "skills.prune" => crate::skills::prune_orphan_stats(&cwd)
            .map(|n| json!({ "ok": true, "pruned": n }))
            .map_err(|e| (-32602, e)),
        "skills.proposals" => Ok(json!({ "proposals": crate::skills::list_proposals(params.get("all").and_then(Value::as_bool).unwrap_or(false)) })),
        "plugins.list" => Ok(crate::plugins::view(&cwd)),
        "workflows.list" => Ok(crate::workflows::view(&cwd)),
        "workflows.trigger" => {
            let slug = params.get("slug").or_else(|| params.get("id")).and_then(Value::as_str).unwrap_or("");
            let ev = params.get("event").and_then(Value::as_str).unwrap_or("manual");
            let payload = params.get("payload").cloned().unwrap_or_else(|| json!({}));
            let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let sess = (!state.webhook_dry_dispatch && !dry_run).then(|| state.sessions.clone());
            Ok(json!(crate::workflows::trigger_manual(slug, ev, &payload, dry_run, sess)))
        }
        "schedules.list" => Ok(crate::schedule::view_json()),
        "sessions.list" => {
            let live: Vec<Value> = state.sessions.lock().unwrap().values().map(|s| json!(crate::daemon::info(s))).collect();
            Ok(json!({ "live": live }))
        }
        "sessions.search" => {
            let q = params.get("query").and_then(Value::as_str).unwrap_or("");
            let project_only = params.get("project_only").and_then(Value::as_bool).unwrap_or(false);
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let max_age = params.get("max_age_days").and_then(Value::as_u64);
            let parsed = crate::history::parse_session_query(q, project_only.then_some(cwd.as_path()), limit, max_age);
            let sessions_root = crate::history::sessions_dir();
            let hits = tokio::task::spawn_blocking(move || crate::history::search_sessions_advanced(&sessions_root, &parsed))
                .await
                .unwrap_or_default();
            Ok(json!({ "hits": hits }))
        }
        "config.get" => {
            let s = Settings::load();
            Ok(json!({
                "permission_mode": s.permission_mode.label(),
                "model_main": s.model_main,
                "effort": s.effort,
                "short_replies": s.short_replies,
                "compact_off": s.compact_off,
                "verify_on_finish_off": s.verify_on_finish_off,
            }))
        }
        other => Err((-32601, format!("Unknown JSON-RPC method \"{other}\"."))),
    };

    match result {
        Ok(val) => json!({ "jsonrpc": "2.0", "id": id, "result": val }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    }
}

pub fn openapi_spec() -> Value {
    let ref_s = |name: &str| json!({ "$ref": format!("#/components/schemas/{name}") });
    let json_ct = |schema: Value| json!({ "application/json": { "schema": schema } });
    let err_resp = |desc: &str| json!({ "description": desc, "content": json_ct(ref_s("ErrorResponse")) });
    let p_path = |name: &str, desc: &str, ty: &str| {
        json!({ "name": name, "in": "path", "required": true, "description": desc, "schema": { "type": ty } })
    };
    let p_query = |name: &str, desc: &str, ty: &str| {
        json!({ "name": name, "in": "query", "required": false, "description": desc, "schema": { "type": ty } })
    };
    let p_id = || vec![p_path("id", "Resource identifier", "string")];
    let p_cwd = || vec![p_query("cwd", "Workspace directory override", "string")];

    let op = |summary: &str,
              public: bool,
              params: Vec<Value>,
              req_schema: Option<(&str, bool)>,
              ok_code: &str,
              ok_desc: &str,
              ok_schema: Value|
     -> Value {
        let mut responses = serde_json::Map::new();
        responses.insert(ok_code.to_string(), json!({ "description": ok_desc, "content": json_ct(ok_schema) }));
        if !public {
            responses.insert("401".to_string(), err_resp("Missing or invalid Bearer token"));
        }
        if req_schema.is_some() {
            responses.insert("400".to_string(), err_resp("Invalid request payload"));
        }
        if params.iter().any(|p| p.get("in").and_then(Value::as_str) == Some("path")) {
            responses.insert("404".to_string(), err_resp("Resource not found"));
        }
        let mut m = serde_json::Map::new();
        m.insert("summary".to_string(), json!(summary));
        if public {
            m.insert("security".to_string(), json!([]));
        }
        if !params.is_empty() {
            m.insert("parameters".to_string(), Value::Array(params));
        }
        if let Some((schema_name, required)) = req_schema {
            m.insert(
                "requestBody".to_string(),
                json!({ "required": required, "content": json_ct(ref_s(schema_name)) }),
            );
        }
        m.insert("responses".to_string(), Value::Object(responses));
        Value::Object(m)
    };

    let mut post_messages = op(
        "Submit a prompt (async or wait=true)",
        false,
        p_id(),
        Some(("SendMessageRequest", true)),
        "200",
        "Completed turn result when wait=true",
        ref_s("SendMessageResult"),
    );
    post_messages["responses"]["202"] = json!({
        "description": "Prompt accepted for asynchronous execution (wait=false)",
        "content": json_ct(ref_s("SendMessageAccepted"))
    });

    let events_op = json!({
        "summary": "Server-Sent Events live stream with Last-Event-ID / ?after= gapless replay (pass after=live to skip prior events)",
        "parameters": [
            p_path("id", "Live session identifier", "string"),
            p_query("after", "Numeric event cursor or `live` to stream only new events", "string"),
            { "name": "Last-Event-ID", "in": "header", "required": false, "description": "Last seen numeric SSE event ID for replay", "schema": { "type": "string" } }
        ],
        "responses": {
            "200": { "description": "SSE event stream", "content": { "text/event-stream": { "schema": { "type": "string" } } } },
            "401": err_resp("Missing or invalid Bearer token"),
            "404": err_resp("Session not found")
        }
    });

    let mut paths = serde_json::Map::new();
    let entries: &[(&str, Value)] = &[
        ("/v1/health", json!({ "get": op("Server health & capability counts", true, vec![], None, "200", "Health status", ref_s("HealthResponse")) })),
        ("/v1/openapi.json", json!({ "get": op("OpenAPI 3.1 schema", true, vec![], None, "200", "OpenAPI 3.1 document", ref_s("JsonObject")) })),
        ("/v1/sessions", json!({
            "get": op("List active and saved sessions", false, vec![], None, "200", "Live and saved sessions", ref_s("SessionListResponse")),
            "post": op("Create a live LS Code session", false, vec![], Some(("CreateSessionRequest", false)), "201", "Created session", ref_s("CreateSessionResponse"))
        })),
        ("/v1/sessions/{id}", json!({
            "get": op("Inspect live session state, usage, and checkpoints", false, p_id(), None, "200", "Session details", ref_s("SessionDetail")),
            "patch": op("Update model, effort, permission mode, budget, or title", false, p_id(), Some(("UpdateSessionRequest", true)), "200", "Session updated", ref_s("SessionOkResponse")),
            "delete": op("Cancel and close a live session", false, p_id(), None, "200", "Session closed", ref_s("OkResponse"))
        })),
        ("/v1/sessions/search", json!({ "post": op("Indexed BM25+ full-text search across past sessions", false, vec![], Some(("SessionSearchRequest", true)), "200", "Matching session excerpts", ref_s("JsonObject")) })),
        ("/v1/sessions/{id}/excerpt", json!({ "get": op("Read match-anchored conversation excerpt", false, vec![p_path("id", "Session ID", "string"), p_query("query", "Anchor search query", "string"), p_query("max_chars", "Maximum characters to return", "integer")], None, "200", "Conversation excerpt", ref_s("JsonObject")) })),
        ("/v1/sessions/{id}/messages", json!({
            "get": op("List events or messages in a live or saved session", false, p_id(), None, "200", "Session events or saved messages", ref_s("SessionMessagesResponse")),
            "post": post_messages
        })),
        ("/v1/sessions/{id}/diff", json!({ "get": op("Inspect uncommitted or staged git diff in session workspace", false, vec![p_path("id", "Session ID", "string"), p_query("staged", "Return staged diff when true", "boolean")], None, "200", "Git diff text", ref_s("SessionDiffResponse")) })),
        ("/v1/sessions/{id}/checkpoints", json!({ "get": op("List rewindable task checkpoints", false, p_id(), None, "200", "Checkpoint list", ref_s("JsonObject")) })),
        ("/v1/sessions/{id}/rewind", json!({ "post": op("Rewind session files and context to a checkpoint", false, p_id(), Some(("RewindRequest", true)), "200", "Rewind requested", ref_s("SessionOkResponse")) })),
        ("/v1/sessions/{id}/undo", json!({ "post": op("Undo latest checkpoint(s)", false, p_id(), Some(("UndoRequest", false)), "200", "Undo requested", ref_s("SessionOkResponse")) })),
        ("/v1/sessions/{id}/redo", json!({ "post": op("Redo last undone rewind", false, p_id(), None, "200", "Redo requested", ref_s("SessionOkResponse")) })),
        ("/v1/sessions/{id}/compact", json!({ "post": op("Compact conversation context into a summary", false, p_id(), Some(("CompactRequest", false)), "200", "Compaction requested", ref_s("SessionOkResponse")) })),
        ("/v1/sessions/{id}/events", json!({ "get": events_op })),
        ("/v1/sessions/{id}/permissions", json!({ "post": op("Approve/deny permission or answer a question", false, p_id(), Some(("PermissionRequest", true)), "200", "Decision recorded", ref_s("OkResponse")) })),
        ("/v1/sessions/{id}/wait", json!({ "post": op("Wait for the turn that is under way to finish, or to need input (after answering a question, or after a message sent without `wait`)", false, p_id(), Some(("WaitRequest", false)), "200", "The turn's result, `needs_input` with the open question, or `idle`", ref_s("SendMessageResult")) })),
        ("/v1/sessions/{id}/cancel", json!({ "post": op("Cancel the active turn", false, p_id(), None, "200", "Cancellation requested", ref_s("OkResponse")) })),
        ("/v1/models", json!({ "get": op("List available local, BYOK, and subscription models", false, vec![], None, "200", "Available models", ref_s("ModelsResponse")) })),
        ("/v1/voice/status", json!({ "get": op("Inspect LS Code Voice readiness, LessStrict quota, active config, and voice catalog", false, vec![], None, "200", "Voice status", ref_s("JsonObject")) })),
        ("/v1/voice/voices", json!({ "get": op("List all 30 supported male & female Gemini voices and Live/TTS models", false, vec![p_query("gender", "Filter by gender: all, female, male", "string")], None, "200", "Voices list", ref_s("JsonObject")) })),
        ("/v1/voice/config", json!({ "patch": op("Update LS Code Voice config (voice, model, wake word, language, WhatsApp voice replies)", false, vec![], Some(("JsonObject", true)), "200", "Updated voice config", ref_s("JsonObject")) })),
        ("/v1/voice/tts", json!({ "post": op("Synthesize natural speech in any supported male or female voice", false, vec![], Some(("JsonObject", true)), "200", "Base64 audio payload", ref_s("JsonObject")) })),
        ("/v1/voice/transcribe", json!({ "post": op("Transcribe Urdu or multilingual audio using Gemini Audio", false, vec![], Some(("JsonObject", true)), "200", "Transcript result", ref_s("JsonObject")) })),
        ("/v1/voice/audio-turn", json!({ "post": op("Send an audio or text voice turn to an LS Code session and receive text + synthesized voice reply", false, vec![], Some(("JsonObject", true)), "200", "Voice turn result", ref_s("JsonObject")) })),
        ("/v1/voice/live", json!({ "get": op("Full-duplex WebSocket Voice Gateway (upgrades to 101: 16kHz PCM audio in, 24kHz PCM voice + Jarvis tool calls out)", false, vec![p_query("voice", "Voice name (e.g. Aoede, Charon)", "string"), p_query("model", "Gemini Live model id", "string")], None, "200", "WebSocket upgrade stream", ref_s("JsonObject")) })),
        ("/v1/config", json!({
            "get": op("Read LS Code settings", false, vec![], None, "200", "Current settings", ref_s("JsonObject")),
            "patch": op("Update LS Code settings", false, vec![], Some(("JsonObject", true)), "200", "Updated settings", ref_s("JsonObject"))
        })),
        ("/v1/rules", json!({
            "get": op("List declarative permission rules", false, p_cwd(), None, "200", "Permission rules", ref_s("JsonObject")),
            "post": op("Add a user permission rule", false, vec![], Some(("CreateRuleRequest", true)), "201", "Created rule", ref_s("JsonObject"))
        })),
        ("/v1/rules/{index}", json!({ "delete": op("Remove a user permission rule by 1-based index", false, vec![p_path("index", "1-based rule index", "integer")], None, "200", "Removed rule", ref_s("OkResponse")) })),
        ("/v1/schedules", json!({
            "get": op("List cron & recurring schedules with upcoming fire times", false, vec![], None, "200", "Schedules list", ref_s("ScheduleListResponse")),
            "post": op("Create a scheduled task (5-field cron, retries, delivery, chaining)", false, vec![], Some(("CreateScheduleRequest", true)), "201", "Created schedule", ref_s("ScheduleResponse"))
        })),
        ("/v1/schedules/{id}", json!({
            "patch": op("Edit a scheduled task in place or enable/pause it", false, p_id(), Some(("ToggleRequest", true)), "200", "Updated schedule", ref_s("OkResponse")),
            "delete": op("Remove a scheduled task", false, p_id(), None, "200", "Deleted schedule", ref_s("OkResponse"))
        })),
        ("/v1/schedules/{id}/run", json!({ "post": op("Trigger a scheduled task immediately", false, p_id(), None, "200", "Schedule triggered", ref_s("OkResponse")) })),
        ("/v1/memory", json!({
            "get": op("List all 3 memory tiers and BM25 index statistics", false, p_cwd(), None, "200", "Memory entries and stats", ref_s("JsonObject")),
            "post": op("Add, update, forget, or reindex memory facts", false, vec![], Some(("MemoryActionRequest", true)), "200", "Memory mutation result", ref_s("JsonObject"))
        })),
        ("/v1/memory/search", json!({ "post": op("BM25 ranked full-text search across persistent memory", false, vec![], Some(("MemorySearchRequest", true)), "200", "Search results", ref_s("JsonObject")) })),
        ("/v1/memory/curate", json!({ "post": op("Deduplicate near-duplicate memory facts and optionally prune stale entries", false, vec![], Some(("CwdRequest", false)), "200", "Curation report", ref_s("JsonObject")) })),
        ("/v1/skills", json!({ "get": op("List installed skills and telemetry", false, p_cwd(), None, "200", "Installed skills", ref_s("JsonObject")) })),
        ("/v1/skills/audit", json!({ "post": op("Run automatic skill maintenance audit (duplicates, stale, failures)", false, vec![], Some(("CwdRequest", false)), "200", "Audit report", ref_s("JsonObject")) })),
        ("/v1/skills/consolidate", json!({ "post": op("Consolidate two overlapping custom skills", false, vec![], Some(("SkillConsolidateRequest", true)), "200", "Consolidation result", ref_s("JsonObject")) })),
        ("/v1/skills/prune", json!({ "post": op("Prune orphaned skill telemetry entries", false, vec![], Some(("CwdRequest", false)), "200", "Prune summary", ref_s("JsonObject")) })),
        ("/v1/skills/snapshots", json!({ "get": op("List automatic pre-mutation skill backup snapshots", false, vec![p_query("name", "Filter by skill name", "string")], None, "200", "Snapshots list", ref_s("JsonObject")) })),
        ("/v1/skills/rollback", json!({ "post": op("Rollback a skill to a previous snapshot", false, vec![], Some(("SkillRollbackRequest", true)), "200", "Rollback result", ref_s("JsonObject")) })),
        ("/v1/skills/proposals", json!({ "get": op("List autonomous skill crystallization/refinement/consolidation proposals", false, p_cwd(), None, "200", "Proposals list", ref_s("JsonObject")) })),
        ("/v1/skills/proposals/{id}", json!({ "post": op("Approve or dismiss a skill proposal", false, p_id(), Some(("ProposalDecisionRequest", true)), "200", "Decision applied", ref_s("JsonObject")) })),
        ("/v1/plugins", json!({
            "get": op("List discovered plugins, hooks, tools, and commands", false, p_cwd(), None, "200", "Plugins list", ref_s("JsonObject")),
            "post": op("Create a scaffold plugin or install one from a local folder", false, vec![], Some(("CreatePluginRequest", true)), "201", "Plugin created or installed", ref_s("JsonObject"))
        })),
        ("/v1/plugins/{id}", json!({ "delete": op("Remove an installed plugin", false, p_id(), None, "200", "Plugin removed", ref_s("OkResponse")) })),
        ("/v1/plugins/{id}/test", json!({ "post": op("Validate a plugin manifest and executables", false, p_id(), Some(("CwdRequest", false)), "200", "Validation report", ref_s("JsonObject")) })),
        ("/v1/plugins/{id}/toggle", json!({ "post": op("Enable or disable a plugin", false, p_id(), Some(("ToggleRequest", true)), "200", "Plugin state updated", ref_s("OkResponse")) })),
        ("/v1/plugins/{id}/trust", json!({ "post": op("Trust or untrust a project-scoped plugin", false, p_id(), Some(("TrustPluginRequest", true)), "200", "Plugin trust updated", ref_s("OkResponse")) })),
        ("/v1/workflows", json!({
            "get": op("List webhook/cron workflows and run history", false, vec![], None, "200", "Workflows list", ref_s("JsonObject")),
            "post": op("Create a webhook or cron-triggered workflow", false, vec![], Some(("CreateWorkflowRequest", true)), "201", "Created workflow and webhook secret", ref_s("JsonObject"))
        })),
        ("/v1/workflows/{id}", json!({ "delete": op("Delete a workflow", false, p_id(), None, "200", "Workflow deleted", ref_s("OkResponse")) })),
        ("/v1/workflows/{id}/toggle", json!({ "post": op("Enable or disable a workflow", false, p_id(), Some(("ToggleRequest", true)), "200", "Workflow toggled", ref_s("OkResponse")) })),
        ("/v1/workflows/{id}/trigger", json!({ "post": op("Manually trigger or dry-run a workflow", false, p_id(), Some(("TriggerWorkflowRequest", false)), "200", "Trigger result", ref_s("JsonObject")) })),
        ("/v1/workflows/{id}/rotate-secret", json!({ "post": op("Rotate a workflow's HMAC signing secret", false, p_id(), None, "200", "New webhook secret", ref_s("JsonObject")) })),
        ("/v1/webhooks/{slug}", json!({ "post": op("Inbound HMAC-SHA256 verified webhook trigger", true, vec![p_path("slug", "Workflow webhook slug", "string")], Some(("JsonObject", true)), "200", "Webhook delivery result", ref_s("JsonObject")) })),
        ("/v1/channels/teams/events", json!({ "post": op("Inbound Microsoft Teams Outgoing Webhook (HMAC-verified)", true, vec![], Some(("JsonObject", true)), "200", "Adaptive Card or text reply", ref_s("JsonObject")) })),
        ("/v1/channels/gchat/events", json!({ "post": op("Inbound Google Chat App Webhook (token-verified)", true, vec![], Some(("JsonObject", true)), "200", "Chat reply payload", ref_s("JsonObject")) })),
        ("/v1/rpc", json!({ "post": op("JSON-RPC 2.0 single & batch endpoint", false, vec![], Some(("JsonRpcPayload", true)), "200", "JSON-RPC 2.0 response or batch array", ref_s("JsonRpcResult")) })),
    ];
    for (k, v) in entries {
        paths.insert((*k).to_string(), v.clone());
    }
    let mut schemas = serde_json::Map::new();
    let schema_entries: &[(&str, Value)] = &[
        ("JsonObject", json!({ "type": "object", "additionalProperties": true })),
        ("OkResponse", json!({ "type": "object", "required": ["ok"], "properties": { "ok": { "type": "boolean" } }, "additionalProperties": true })),
        ("ErrorResponse", json!({ "type": "object", "required": ["error"], "properties": { "error": { "type": "string" } } })),
        ("CwdRequest", json!({ "type": "object", "properties": { "cwd": { "type": "string" } } })),
        ("ToggleRequest", json!({ "type": "object", "required": ["enabled"], "properties": { "enabled": { "type": "boolean" }, "cwd": { "type": "string" } } })),
        ("HealthResponse", json!({
            "type": "object",
            "required": ["ok", "service", "version", "uptime_secs", "cwd", "active_sessions"],
            "properties": {
                "ok": { "type": "boolean" },
                "service": { "type": "string" },
                "version": { "type": "string" },
                "uptime_secs": { "type": "integer" },
                "cwd": { "type": "string" },
                "active_sessions": { "type": "integer" },
                "plugins_active": { "type": "integer" },
                "workflows_enabled": { "type": "integer" }
            }
        })),
        ("CreateSessionRequest", json!({
            "type": "object",
            "properties": {
                "cwd": { "type": "string" },
                "model": { "type": "string" },
                "effort": { "type": "string" },
                "mode": { "type": "string", "enum": ["plan", "ask", "auto-edit", "full"] }
            }
        })),
        ("CreateSessionResponse", json!({
            "type": "object",
            "required": ["session", "events_url"],
            "properties": { "session": ref_s("JsonObject"), "events_url": { "type": "string" } }
        })),
        ("SessionListResponse", json!({
            "type": "object",
            "required": ["live", "saved"],
            "properties": {
                "live": { "type": "array", "items": ref_s("JsonObject") },
                "saved": { "type": "array", "items": ref_s("JsonObject") }
            }
        })),
        ("SessionDetail", json!({
            "type": "object",
            "required": ["id", "cwd", "busy", "title", "last_event_id"],
            "properties": {
                "id": { "type": "string" },
                "cwd": { "type": "string" },
                "busy": { "type": "boolean" },
                "pending": { "type": ["integer", "null"] },
                "title": { "type": "string" },
                "last_event_id": { "type": "integer" },
                "state": { "type": ["object", "null"] },
                "usage": { "type": ["object", "null"] },
                "checkpoints": { "type": ["array", "null"] }
            }
        })),
        ("UpdateSessionRequest", json!({
            "type": "object",
            "properties": {
                "model": { "type": "string" },
                "effort": { "type": ["string", "null"] },
                "mode": { "type": "string", "enum": ["plan", "ask", "auto-edit", "full"] },
                "budget_usd": { "type": ["number", "null"] },
                "title": { "type": "string" }
            }
        })),
        ("SessionOkResponse", json!({
            "type": "object",
            "required": ["ok", "session_id"],
            "properties": { "ok": { "type": "boolean" }, "session_id": { "type": "string" } },
            "additionalProperties": true
        })),
        ("SessionMessagesResponse", json!({
            "type": "object",
            "required": ["session_id", "source"],
            "properties": {
                "session_id": { "type": "string" },
                "source": { "type": "string", "enum": ["live", "saved"] },
                "events": { "type": "array", "items": ref_s("JsonObject") },
                "messages": { "type": "array", "items": ref_s("JsonObject") }
            }
        })),
        ("SessionDiffResponse", json!({
            "type": "object",
            "required": ["session_id", "staged", "diff"],
            "properties": { "session_id": { "type": "string" }, "staged": { "type": "boolean" }, "diff": { "type": "string" } }
        })),
        ("SendMessageRequest", json!({
            "type": "object",
            "required": ["content"],
            "properties": {
                "content": { "type": "string" },
                "prompt": { "type": "string" },
                "wait": { "type": "boolean", "default": false },
                "timeout_secs": { "type": "integer", "minimum": 5, "maximum": 1800, "default": 300 },
                "on_question": { "type": "string", "enum": ["return", "wait"], "default": "return", "description": "With `wait`: what to do when the turn asks for permission or asks a question. `return` answers at once with status `needs_input` and the question in `pending`; `wait` keeps waiting for somebody else to answer it." }
            }
        })),
        ("WaitRequest", json!({
            "type": "object",
            "properties": {
                "timeout_secs": { "type": "integer", "minimum": 5, "maximum": 1800, "default": 300 },
                "on_question": { "type": "string", "enum": ["return", "wait"], "default": "return" }
            }
        })),
        ("SendMessageAccepted", json!({
            "type": "object",
            "required": ["accepted", "session_id"],
            "properties": { "accepted": { "type": "boolean" }, "session_id": { "type": "string" }, "after_seq": { "type": "integer" } }
        })),
        ("SendMessageResult", json!({
            "type": "object",
            "required": ["session_id", "status", "answer", "errors"],
            "properties": {
                "session_id": { "type": "string" },
                "status": { "type": "string", "enum": ["done", "cancelled", "budget_reached", "failed", "timeout", "needs_input", "idle"] },
                "pending": { "type": "object", "description": "With status `needs_input`: what the session is waiting for. `kind` is `permission`, `question` or `goal_review`; answer by its `id` with POST /v1/sessions/{id}/permissions, then POST /v1/sessions/{id}/wait.", "properties": { "kind": { "type": "string" }, "id": { "type": "integer" }, "summary": { "type": "string" }, "detail": { "type": ["string", "null"] }, "question": { "type": "string" }, "options": { "type": "array", "items": { "type": "string" } }, "criteria": { "type": "array", "items": { "type": "string" } } } },
                "next": { "type": "string" },
                "answer": { "type": "string" },
                "errors": { "type": "array", "items": { "type": "string" } },
                "usage": { "type": ["object", "null"] },
                "schema_version": { "type": "integer" },
                "verification": { "type": "array", "items": ref_s("JsonObject") },
                "verified": { "type": "boolean" },
                "measured_usage": ref_s("JsonObject")
            }
        })),
        ("PermissionRequest", json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": { "type": "integer" },
                "decision": { "type": "string", "enum": ["once", "allow", "always", "deny"] },
                "answer": { "type": "string" }
            }
        })),
        ("SessionSearchRequest", json!({
            "type": "object",
            "required": ["query"],
            "properties": { "query": { "type": "string" }, "limit": { "type": "integer" }, "cwd": { "type": "string" } }
        })),
        ("RewindRequest", json!({
            "type": "object",
            "required": ["checkpoint"],
            "properties": { "checkpoint": { "type": "integer" }, "id": { "type": "integer" } }
        })),
        ("UndoRequest", json!({ "type": "object", "properties": { "steps": { "type": "integer", "minimum": 1 } } })),
        ("CompactRequest", json!({ "type": "object", "properties": { "focus": { "type": "string" } } })),
        ("ModelsResponse", json!({
            "type": "object",
            "required": ["models"],
            "properties": { "models": { "type": "array", "items": ref_s("JsonObject") } }
        })),
        ("CreateRuleRequest", json!({
            "type": "object",
            "required": ["effect", "tool", "pattern"],
            "properties": {
                "effect": { "type": "string", "enum": ["allow", "ask", "deny"] },
                "tool": { "type": "string" },
                "pattern": { "type": "string" },
                "note": { "type": "string" }
            }
        })),
        ("CreateScheduleRequest", json!({
            "type": "object",
            "required": ["task"],
            "properties": {
                "name": { "type": "string" },
                "task": { "type": "string" },
                "cron": { "type": "string", "description": "5-field cron expression or macro (@daily, @hourly, @weekdays)" },
                "when": { "type": ["string", "object"], "description": "Natural timing string (e.g. `daily 09:00`, `cron \"0 9 * * 1-5\"`) or When object" },
                "timezone": { "type": "string" },
                "mode": { "type": "string", "enum": ["plan", "ask", "auto-edit", "full"] },
                "cwd": { "type": "string" },
                "model": { "type": "string" },
                "effort": { "type": "string" },
                "max_retries": { "type": "integer", "minimum": 0 },
                "retry_backoff_secs": { "type": "integer", "minimum": 1 }
            }
        })),
        ("ScheduleListResponse", json!({
            "type": "object",
            "required": ["schedules"],
            "properties": { "schedules": { "type": "array", "items": ref_s("JsonObject") } }
        })),
        ("ScheduleResponse", json!({
            "type": "object",
            "required": ["schedule"],
            "properties": { "schedule": ref_s("JsonObject") },
            "additionalProperties": true
        })),
        ("MemoryActionRequest", json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": { "type": "string", "enum": ["add", "replace", "forget", "reindex"] },
                "fact": { "type": "string" },
                "old_text": { "type": "string" },
                "scope": { "type": "string", "enum": ["project", "personal", "user"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "importance": { "type": "integer", "minimum": 1, "maximum": 5 },
                "cwd": { "type": "string" }
            }
        })),
        ("MemorySearchRequest", json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": { "type": "string" },
                "scope": { "type": "string" },
                "tag": { "type": "string" },
                "limit": { "type": "integer" },
                "cwd": { "type": "string" }
            }
        })),
        ("SkillConsolidateRequest", json!({
            "type": "object",
            "required": ["keep", "merge"],
            "properties": { "keep": { "type": "string" }, "merge": { "type": "string" }, "cwd": { "type": "string" } }
        })),
        ("SkillRollbackRequest", json!({
            "type": "object",
            "required": ["name"],
            "properties": { "name": { "type": "string" }, "snapshot_id": { "type": "string" }, "cwd": { "type": "string" } }
        })),
        ("ProposalDecisionRequest", json!({
            "type": "object",
            "required": ["action"],
            "properties": { "action": { "type": "string", "enum": ["approve", "dismiss"] }, "cwd": { "type": "string" } }
        })),
        ("CreatePluginRequest", json!({
            "type": "object",
            "properties": {
                "id": { "type": "string" },
                "scope": { "type": "string", "enum": ["personal", "project"] },
                "description": { "type": "string" },
                "source": { "type": "string" },
                "cwd": { "type": "string" }
            }
        })),
        ("TrustPluginRequest", json!({
            "type": "object",
            "required": ["trusted"],
            "properties": { "trusted": { "type": "boolean" }, "cwd": { "type": "string" } }
        })),
        ("CreateWorkflowRequest", json!({
            "type": "object",
            "required": ["slug", "name", "prompt_template"],
            "properties": {
                "slug": { "type": "string" },
                "name": { "type": "string" },
                "source": { "type": "string" },
                "events": { "type": "array", "items": { "type": "string" } },
                "prompt_template": { "type": "string" },
                "cron": { "type": "string" },
                "schedule": { "type": ["string", "object"] },
                "timezone": { "type": "string" },
                "mode": { "type": "string", "enum": ["plan", "ask", "auto-edit", "full"] },
                "cwd": { "type": "string" },
                "cooldown_secs": { "type": "integer" },
                "notify": { "type": "boolean" }
            },
            "additionalProperties": true
        })),
        ("TriggerWorkflowRequest", json!({
            "type": "object",
            "properties": {
                "event": { "type": "string" },
                "payload": ref_s("JsonObject"),
                "dry_run": { "type": "boolean" }
            }
        })),
        ("JsonRpcRequest", json!({
            "type": "object",
            "required": ["jsonrpc", "method"],
            "properties": {
                "jsonrpc": { "const": "2.0" },
                "id": { "type": ["integer", "string", "null"] },
                "method": { "type": "string" },
                "params": { "type": ["object", "array", "null"] }
            }
        })),
        ("JsonRpcResponse", json!({
            "type": "object",
            "required": ["jsonrpc"],
            "properties": {
                "jsonrpc": { "const": "2.0" },
                "id": { "type": ["integer", "string", "null"] },
                "result": {},
                "error": { "type": "object", "properties": { "code": { "type": "integer" }, "message": { "type": "string" } } }
            }
        })),
        ("JsonRpcPayload", json!({ "oneOf": [ref_s("JsonRpcRequest"), { "type": "array", "items": ref_s("JsonRpcRequest") }] })),
        ("JsonRpcResult", json!({ "oneOf": [ref_s("JsonRpcResponse"), { "type": "array", "items": ref_s("JsonRpcResponse") }] })),
    ];
    for (k, v) in schema_entries {
        schemas.insert((*k).to_string(), v.clone());
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "LS Code Developer API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "HTTP/SSE, JSON-RPC 2.0, and HMAC Webhook API for embedding and automating LS Code."
        },
        "components": {
            "securitySchemes": {
                "bearerAuth": { "type": "http", "scheme": "bearer" }
            },
            "schemas": Value::Object(schemas)
        },
        "security": [{ "bearerAuth": [] }],
        "paths": Value::Object(paths)
    })
}

/// Helper used by tests and external callers to check a folder path safely.
#[allow(dead_code)]
pub fn default_config(cwd: &Path) -> ServeConfig {
    ServeConfig {
        host: "127.0.0.1".to_string(),
        port: 4096,
        cwd: cwd.to_path_buf(),
        token: None,
        no_auth: false,
        print_json: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HomeGuard;
    impl Drop for HomeGuard {
        fn drop(&mut self) {
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        }
    }

    #[tokio::test]
    async fn serve_http_auth_openapi_memory_plugins_workflows_hmac_and_jsonrpc_end_to_end() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-serve-test-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        let cfg = ServeConfig {
            host: "127.0.0.1".into(),
            port: 0,
            cwd: proj.clone(),
            token: Some("test-api-token-123456".into()),
            no_auth: false,
            print_json: false,
        };
        let (addr, handle, stop, _) = start_server(cfg, true).await.unwrap();
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // 1. Public health + OpenAPI 3.1
        let health: Value = client.get(format!("{base}/v1/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(health["ok"], true);
        let openapi: Value = client.get(format!("{base}/v1/openapi.json")).send().await.unwrap().json().await.unwrap();
        assert_eq!(openapi["openapi"], "3.1.0");
        assert!(openapi["paths"]["/v1/webhooks/{slug}"].is_object());

        // 2. Protected route rejects missing/wrong Bearer token with 401
        let unauth = client.get(format!("{base}/v1/memory")).send().await.unwrap();
        assert_eq!(unauth.status().as_u16(), 401);

        // 3. Authenticated BM25 memory add + search
        let add_res: Value = client
            .post(format!("{base}/v1/memory"))
            .bearer_auth("test-api-token-123456")
            .json(&json!({ "action": "add", "scope": "project", "fact": "Deploy pipeline uses flyctl deploy", "tags": ["deploy"], "importance": 5 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(add_res["added"], true);

        let search_res: Value = client
            .post(format!("{base}/v1/memory/search"))
            .bearer_auth("test-api-token-123456")
            .json(&json!({ "query": "flyctl deploy" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(search_res["hits"].as_array().unwrap().len(), 1);

        // 4. Create webhook workflow & test live HMAC verification over HTTP
        let wf_res: Value = client
            .post(format!("{base}/v1/workflows"))
            .bearer_auth("test-api-token-123456")
            .json(&json!({
                "slug": "ci-fail",
                "name": "CI Failure Triage",
                "source": "custom",
                "events": ["build.failed"],
                "prompt_template": "Investigate failing build {{payload.build_id}} on {{event}}",
                "mode": "plan"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let secret = wf_res["secret"].as_str().unwrap().to_string();
        assert!(!secret.is_empty());

        let hook_body = br#"{"event":"build.failed","build_id":"b-991"}"#;
        // Bad signature -> 401
        let bad_hook = client
            .post(format!("{base}/v1/webhooks/ci-fail"))
            .header("X-LSCode-Signature-256", "sha256=0000")
            .body(hook_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(bad_hook.status().as_u16(), 401);

        // Valid HMAC signature -> 202 Accepted + rendered prompt preview
        let sig = format!("sha256={}", crate::workflows::sign_hmac_sha256_hex(&secret, hook_body));
        let ok_hook = client
            .post(format!("{base}/v1/webhooks/ci-fail"))
            .header("X-LSCode-Signature-256", sig)
            .header("X-LSCode-Delivery", "evt-991")
            .body(hook_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(ok_hook.status().as_u16(), 202);
        let ok_json: Value = ok_hook.json().await.unwrap();
        assert_eq!(ok_json["accepted"], true);
        assert!(ok_json["prompt_preview"].as_str().unwrap().contains("b-991"));

        // 5. JSON-RPC 2.0 endpoint
        let rpc: Value = client
            .post(format!("{base}/v1/rpc"))
            .bearer_auth("test-api-token-123456")
            .json(&json!({ "jsonrpc": "2.0", "id": 7, "method": "memory.search", "params": { "query": "flyctl" } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rpc["id"], 7);
        assert_eq!(rpc["result"]["hits"].as_array().unwrap().len(), 1);

        // 6. Skills maintenance audit over HTTP
        let audit: Value = client
            .post(format!("{base}/v1/skills/audit"))
            .bearer_auth("test-api-token-123456")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(audit["text"].as_str().unwrap().contains("Skill maintenance audit"));

        // 7. Live Teams (HMAC-SHA256) & Google Chat (Bearer token) inbound webhooks over HTTP
        let teams_sec = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"teams-live-secret-key-32-bytes!!");
        crate::channels::teams::connect("LSCode", &teams_sec, "", &proj).unwrap();
        let teams_body = br#"{"text":"<at>LSCode</at> check status","from":{"id":"u1","name":"Ali"},"conversation":{"id":"c1","conversationType":"personal"}}"#;
        let bad_teams = client
            .post(format!("{base}/v1/channels/teams/events"))
            .header("Authorization", "HMAC invalid")
            .body(teams_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(bad_teams.status().as_u16(), 401);
        let ok_teams = client
            .post(format!("{base}/v1/channels/teams/events"))
            .header("Authorization", crate::channels::teams::compute_teams_hmac(&teams_sec, teams_body))
            .body(teams_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(ok_teams.status().as_u16(), 200);

        crate::channels::gchat::connect("Dev Space", "gchat-live-secret-tok", "", &proj).unwrap();
        let gchat_body = br#"{"type":"ADDED_TO_SPACE","space":{"name":"spaces/1","type":"ROOM"}}"#;
        let bad_gc = client
            .post(format!("{base}/v1/channels/gchat/events"))
            .header("Authorization", "Bearer wrong")
            .body(gchat_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(bad_gc.status().as_u16(), 401);
        let ok_gc = client
            .post(format!("{base}/v1/channels/gchat/events"))
            .header("Authorization", "Bearer gchat-live-secret-tok")
            .body(gchat_body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(ok_gc.status().as_u16(), 200);
        let gc_json: Value = ok_gc.json().await.unwrap();
        assert!(gc_json["text"].as_str().unwrap().contains("LS Code connected"));

        stop.cancel();
        let _ = handle.await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn serve_preserves_sdk_final_answer_when_auto_verification_passes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-serve-verify-ans-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::write(
            proj.join("Cargo.toml"),
            "[package]\nname = \"verify_ans_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(proj.join("src/lib.rs"), "pub fn answer() -> i32 { 1 }\n").unwrap();
        // This fixture promises behavioral verification, so run a real assertion.
        std::fs::create_dir_all(proj.join("tests")).unwrap();
        std::fs::write(proj.join("tests/answer.rs"), "#[test] fn answer(){ assert_eq!(verify_ans_demo::answer(),42); }").unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        // Scripted OpenAI-compatible mock LLM:
        // Call 1: write valid Rust file (`src/lib.rs`)
        // Call 2: return final answer text (engine then auto-runs `cargo check --all-targets` which succeeds!)
        let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm_addr = llm_listener.local_addr().unwrap();
        let turn_num = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let turn_c = Arc::clone(&turn_num);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = llm_listener.accept().await {
                let tn = Arc::clone(&turn_c);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let mut raw = Vec::new();
                    loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 { break; }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(he) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdr = String::from_utf8_lossy(&raw[..he]);
                            let cl: usize = hdr.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse().ok())).unwrap_or(0);
                            if raw.len() >= he + 4 + cl { break; }
                        }
                    }
                    let step = tn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let sse = if step == 0 {
                        let args = serde_json::to_string(&json!({ "path": "src/lib.rs", "content": "pub fn answer() -> i32 { 42 }\n" })).unwrap();
                        let chunk = json!({
                            "choices": [{
                                "delta": {
                                    "tool_calls": [{
                                        "index": 0,
                                        "id": "call_write_1",
                                        "type": "function",
                                        "function": { "name": "write_file", "arguments": args }
                                    }]
                                },
                                "finish_reason": "tool_calls"
                            }],
                            "usage": { "prompt_tokens": 20, "completion_tokens": 10 }
                        });
                        format!("data: {chunk}\n\ndata: [DONE]\n\n")
                    } else {
                        let chunk = json!({
                            "choices": [{
                                "delta": { "content": "Updated answer() to return 42." },
                                "finish_reason": "stop"
                            }],
                            "usage": { "prompt_tokens": 30, "completion_tokens": 8 }
                        });
                        format!("data: {chunk}\n\ndata: [DONE]\n\n")
                    };
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", sse.len(), sse);
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mut remote = crate::api::RemoteConfig::guest();
        remote.models.main = Some("mock-coder".into());
        let (eng_handle, mut eng_events) = crate::agent::spawn(crate::agent::EngineConfig {
            api: crate::api::Api::new_with_base(format!("http://127.0.0.1:{}", llm_addr.port()), Some("tok".into())),
            cwd: proj.clone(),
            settings: Settings {
                permission_mode: PermissionMode::Full,
                proxy_mode: crate::settings::ProxyMode::Off,
                sounds_off: true,
                mcp_off: vec!["*".into()],
                verify_on_finish_off: false,
                ..Settings::default()
            },
            remote,
            models: vec![serde_json::from_value(json!({
                "id": "mock-coder",
                "name": "Mock Coder",
                "context_length": 128_000,
                "capabilities": { "tools": true }
            }))
            .unwrap()],
        })
        .unwrap();

        let shared = Arc::new(std::sync::Mutex::new(crate::daemon::Shared {
            log: Vec::new(),
            subs: Vec::new(),
            seq: 0,
            busy: false,
            busy_since_ms: None,
            pending: None,
            queued: Vec::new(),
            title: String::new(),
            last_active: Instant::now(),
            ended: false,
            cuts: Default::default(),
            current: crate::daemon::Current::default(),
        }));
        let sh_pump = Arc::clone(&shared);
        tokio::spawn(async move {
            while let Some(ev) = eng_events.recv().await {
                let mut g = sh_pump.lock().unwrap();
                let seq = g.seq;
                g.seq += 1;
                let arc = Arc::new(ev);
                g.subs.retain(|tx| tx.send((seq, Arc::clone(&arc))).is_ok());
            }
        });

        let sess = Arc::new(crate::daemon::Session {
            id: "sess-verify-1".into(),
            robot: false,
            cwd: proj.clone(),
            handle: eng_handle,
            shared,
            startup: Arc::new(std::sync::Mutex::new(crate::daemon::AttachedStartup {
                signed_in: false,
                remote: Default::default(),
                models: Vec::new(),
                offline_note: None,
            })),
        });
        let sessions = Sessions::default();
        sessions.lock().unwrap().insert("sess-verify-1".into(), sess);

        let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_addr = api_listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let state = Arc::new(ServerState {
            cwd: proj.clone(),
            token: Some("sdk-tok-123".into()),
            sessions,
            started: Instant::now(),
            webhook_dry_dispatch: true,
        });
        let stop_c = stop.clone();
        let srv_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_c.cancelled() => break,
                    acc = api_listener.accept() => {
                        let Ok((stream, _)) = acc else { continue };
                        let st = Arc::clone(&state);
                        let cs = stop_c.clone();
                        tokio::spawn(async move { let _ = handle_connection(stream, st, cs).await; });
                    }
                }
            }
        });

        let client = reqwest::Client::new();
        let res: Value = client
            .post(format!("http://{api_addr}/v1/sessions/sess-verify-1/messages"))
            .bearer_auth("sdk-tok-123")
            .json(&json!({ "content": "Update answer to 42", "wait": true, "timeout_secs": 90 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(res["status"], "done", "auto-verification should succeed: {res}");
        assert_eq!(res["verified"], true, "{res}");
        assert!(res["measured_usage"]["usage_known"].is_boolean());
        assert_eq!(res["answer"], "Updated answer() to return 42.", "successful auto-verification must NOT erase the SDK final answer: {res}");
        assert_eq!(res["errors"].as_array().map(|a| a.len()), Some(0), "{res}");

        stop.cancel();
        let _ = srv_handle.await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A server over hand-made sessions, as the tests below need it.
    async fn serve_state(state: Arc<ServerState>) -> (SocketAddr, CancellationToken) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let stop_c = stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_c.cancelled() => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { continue };
                        let (st, cs) = (Arc::clone(&state), stop_c.clone());
                        tokio::spawn(async move { let _ = handle_connection(stream, st, cs).await; });
                    }
                }
            }
        });
        (addr, stop)
    }

    fn made_session(id: &str, cwd: &std::path::Path) -> (Arc<crate::daemon::Session>, mpsc::UnboundedReceiver<Command>) {
        let (handle, commands) = crate::agent::EngineHandle::detached();
        let shared = Arc::new(std::sync::Mutex::new(crate::daemon::Shared { log: Vec::new(), subs: Vec::new(), seq: 0, busy: false, busy_since_ms: None, pending: None, queued: Vec::new(), title: String::new(), last_active: Instant::now(), ended: false, cuts: Default::default(), current: Default::default() }));
        let startup = Arc::new(std::sync::Mutex::new(crate::daemon::AttachedStartup { signed_in: false, remote: crate::api::RemoteConfig::guest(), models: Vec::new(), offline_note: None }));
        (Arc::new(crate::daemon::Session { id: id.into(), robot: false, cwd: cwd.to_path_buf(), handle, shared, startup }), commands)
    }

    /// What the session's engine would do: an event goes into the history and to everyone reading.
    fn happen(s: &crate::daemon::Session, ev: Event) {
        let mut sh = s.shared.lock().unwrap();
        match &ev {
            Event::TurnStarted => sh.busy = true,
            Event::TurnFinished(_) => {
                sh.busy = false;
                sh.pending = None;
            }
            Event::PermissionNeeded { id, .. } | Event::Question { id, .. } => sh.pending = Some(*id),
            _ => {}
        }
        sh.seq += 1;
        let (seq, ev) = (sh.seq, Arc::new(ev));
        let sh = &mut *sh;
        crate::daemon::record_cut(&mut sh.log, &mut sh.cuts, seq, &ev);
        sh.subs.retain(|tx| tx.send((seq, Arc::clone(&ev))).is_ok());
    }

    #[tokio::test]
    async fn without_a_token_only_this_computer_is_answered_and_health_does_not_say_where_it_works() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-serve-local-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("home")).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
        let _guard = HomeGuard;
        let open = Arc::new(ServerState { cwd: root.clone(), token: None, sessions: Sessions::default(), started: Instant::now(), webhook_dry_dispatch: true });
        let (addr, stop) = serve_state(open).await;
        let client = reqwest::Client::new();
        let get = |path: &str| client.get(format!("http://{addr}{path}"));

        // A program on this computer: as before.
        assert_eq!(get("/v1/sessions").send().await.unwrap().status(), 200);
        assert_eq!(get("/v1/sessions").header("Origin", "http://localhost:5173").send().await.unwrap().status(), 200);
        // A page of another site, open in the user's browser. It could start a session and run commands.
        let page = client.post(format!("http://{addr}/v1/sessions")).header("Origin", "https://evil.example").header("Content-Type", "text/plain").body(r#"{"mode":"full"}"#).send().await.unwrap();
        assert_eq!(page.status(), 403);
        assert!(page.text().await.unwrap().contains("web pages of other sites"));
        assert_eq!(client.request(reqwest::Method::OPTIONS, format!("http://{addr}/v1/sessions")).header("Origin", "https://evil.example").send().await.unwrap().status(), 403, "the browser's question beforehand is refused too");
        // A page that gave its own name this computer's address.
        assert_eq!(get("/v1/sessions").header("Host", format!("evil.example:{}", addr.port())).send().await.unwrap().status(), 403);
        assert_eq!(get("/v1/health").header("Host", "evil.example").send().await.unwrap().status(), 403);
        // A signed webhook is another matter: it proves itself, and comes under whatever name the tunnel has.
        let hook = client.post(format!("http://{addr}/v1/webhooks/none")).header("Host", "my-tunnel.example").body("{}").send().await.unwrap();
        assert_eq!(hook.status(), 404, "an unknown workflow, not a refused caller");
        for (name, local) in [("127.0.0.1:8080", true), ("localhost", true), ("[::1]:9000", true), ("LOCALHOST:1", true), ("127.0.0.1.evil.example", false), ("evil.example:127", false), ("localhost.evil.example:80", false), ("", false)] {
            assert_eq!(is_this_computer(name), local, "{name}");
        }
        stop.cancel();

        // With a token: anyone may ask whether it is up, and only who has the token is told the folder.
        let closed = Arc::new(ServerState { cwd: root.clone(), token: Some("tok-1".into()), sessions: Sessions::default(), started: Instant::now(), webhook_dry_dispatch: true });
        let (addr, stop) = serve_state(closed).await;
        let health: Value = client.get(format!("http://{addr}/v1/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(health["ok"], true);
        assert!(health.get("cwd").is_none(), "{health}");
        let health: Value = client.get(format!("http://{addr}/v1/health")).bearer_auth("tok-1").send().await.unwrap().json().await.unwrap();
        assert!(health["cwd"].is_string(), "{health}");
        // A token is its own proof: a page of another site that has it is answered, under any name.
        assert_eq!(client.get(format!("http://{addr}/v1/sessions")).bearer_auth("tok-1").header("Origin", "https://app.example").header("Host", "api.example").send().await.unwrap().status(), 200);
        stop.cancel();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn waiting_returns_the_right_turn_and_hands_a_question_to_the_caller() {
        let root = std::env::temp_dir().join(format!("lscode-serve-wait-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let (s, mut commands) = made_session("w-1", &root);

        // A turn is running when the message comes. Its end is not the answer to this message.
        happen(&s, Event::TurnStarted);
        happen(&s, Event::Text("the answer to an earlier message".into()));
        let waiting = {
            let s = Arc::clone(&s);
            tokio::spawn(async move { wait_for_turn(&s, "w-1", &json!({ "timeout_secs": 20 }), Some("what is 6 times 7?")).await })
        };
        assert!(matches!(commands.recv().await, Some(Command::Submit(t)) if t == "what is 6 times 7?"));
        happen(&s, Event::Text(" ...and its last words".into()));
        happen(&s, Event::TurnFinished(TurnEnd::Done));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "the earlier turn's end was taken for this message's");
        happen(&s, Event::UserMessage("what is 6 times 7?".into()));
        happen(&s, Event::TurnStarted);
        happen(&s, Event::Text("42".into()));
        happen(&s, Event::TurnFinished(TurnEnd::Done));
        let (code, out) = waiting.await.unwrap();
        assert_eq!((code, out["status"].as_str(), out["answer"].as_str()), (200, Some("done"), Some("42")), "{out}");

        // A turn that asks for a yes. The caller is told, instead of sitting out the time.
        let waiting = {
            let s = Arc::clone(&s);
            tokio::spawn(async move { wait_for_turn(&s, "w-1", &json!({ "timeout_secs": 20 }), Some("delete the build folder")).await })
        };
        assert!(matches!(commands.recv().await, Some(Command::Submit(_))));
        happen(&s, Event::UserMessage("delete the build folder".into()));
        happen(&s, Event::TurnStarted);
        happen(&s, Event::PermissionNeeded { id: 7, summary: "Run rm -rf build".into(), detail: Some("rm -rf build".into()), access: crate::tools::Access::Shell, call: None, guarded: false });
        let (_, out) = tokio::time::timeout(Duration::from_secs(5), waiting).await.expect("answers at once").unwrap();
        assert_eq!(out["status"], "needs_input", "{out}");
        assert_eq!((out["pending"]["kind"].as_str(), out["pending"]["id"].as_u64(), out["pending"]["summary"].as_str()), (Some("permission"), Some(7), Some("Run rm -rf build")));
        assert!(out["next"].as_str().unwrap().contains("/v1/sessions/w-1/wait"));
        // Asked again before answering: the same question, at once.
        let (_, again) = wait_for_turn(&s, "w-1", &json!({}), None).await;
        assert_eq!((again["status"].as_str(), again["pending"]["id"].as_u64()), (Some("needs_input"), Some(7)), "{again}");
        // Answered (as POST /permissions does), then the rest is waited for.
        s.shared.lock().unwrap().pending = None;
        let rest = {
            let s = Arc::clone(&s);
            tokio::spawn(async move { wait_for_turn(&s, "w-1", &json!({ "timeout_secs": 20 }), None).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        happen(&s, Event::Text("Deleted build.".into()));
        happen(&s, Event::TurnFinished(TurnEnd::Done));
        let (_, out) = rest.await.unwrap();
        assert_eq!((out["status"].as_str(), out["answer"].as_str()), (Some("done"), Some("Deleted build.")), "{out}");
        // Nothing under way: said so at once.
        assert_eq!(wait_for_turn(&s, "w-1", &json!({}), None).await.1["status"], "idle");
        // "on_question": "wait" keeps waiting through a question, for whoever else answers it.
        let patient = {
            let s = Arc::clone(&s);
            tokio::spawn(async move { wait_for_turn(&s, "w-1", &json!({ "timeout_secs": 20, "on_question": "wait" }), Some("ask me")).await })
        };
        assert!(matches!(commands.recv().await, Some(Command::Submit(_))));
        happen(&s, Event::TurnStarted);
        happen(&s, Event::Question { id: 8, question: "Which one?".into(), options: vec!["a".into(), "b".into()] });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!patient.is_finished());
        happen(&s, Event::Text("Took a.".into()));
        happen(&s, Event::TurnFinished(TurnEnd::Done));
        assert_eq!(patient.await.unwrap().1["answer"], "Took a.");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn closing_a_session_ends_its_streams_and_idle_sessions_are_let_go() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-serve-close-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let sessions = Sessions::default();
        let (s, _commands) = made_session("c-1", &root);
        sessions.lock().unwrap().insert("c-1".into(), Arc::clone(&s));
        let state = Arc::new(ServerState { cwd: root.clone(), token: Some("tok".into()), sessions: sessions.clone(), started: Instant::now(), webhook_dry_dispatch: true });
        let (addr, stop) = serve_state(state).await;

        // A reader in the middle of an answer comes back: it is sent the rest, not the start again.
        happen(&s, Event::Text("Hello".into()));
        happen(&s, Event::Text(", wor".into()));
        happen(&s, Event::Text("ld.".into()));
        let mut raw = TcpStream::connect(addr).await.unwrap();
        raw.write_all(b"GET /v1/sessions/c-1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok\r\nLast-Event-ID: 2\r\n\r\n").await.unwrap();
        let mut seen = String::new();
        let mut buf = vec![0u8; 4096];
        for _ in 0..10 {
            if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(300), raw.read(&mut buf)).await {
                if n == 0 { break; }
                seen.push_str(&String::from_utf8_lossy(&buf[..n]));
                if seen.contains("ld.") { break; }
            }
        }
        assert!(seen.contains(r#"data: {"text":"ld."}"#) || seen.contains(r#""ld.""#), "{seen}");
        assert!(!seen.contains("Hello"), "what the reader had is not sent again: {seen}");

        // The session is closed. The reader's stream ends; it used to stay open, holding the session.
        let closed = reqwest::Client::new().delete(format!("http://{addr}/v1/sessions/c-1")).bearer_auth("tok").send().await.unwrap();
        assert_eq!(closed.status(), 200);
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match raw.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
        assert!(ended.is_ok(), "the stream of a closed session ends");
        assert!(s.shared.lock().unwrap().ended);

        // Sessions nobody uses are let go; one that is at work, or waits for an answer, or is read, is kept.
        let add = |id: &str, f: &dyn Fn(&mut crate::daemon::Shared)| {
            let (s, commands) = made_session(id, &root);
            std::mem::forget(commands);
            {
                let mut sh = s.shared.lock().unwrap();
                sh.last_active = Instant::now().checked_sub(Duration::from_secs(3600)).unwrap();
                f(&mut sh);
            }
            sessions.lock().unwrap().insert(id.into(), s);
        };
        add("unused", &|_| {});
        add("working", &|sh| sh.busy = true);
        add("asking", &|sh| sh.pending = Some(1));
        add("over", &|sh| { sh.ended = true; sh.last_active = Instant::now(); });
        add("fresh", &|sh| sh.last_active = Instant::now());
        let (reader, _keep) = mpsc::unbounded_channel();
        add("read", &move |sh| sh.subs.push(reader.clone()));
        assert_eq!(drop_idle_sessions(&sessions, Duration::from_secs(600)), 2);
        let mut left: Vec<String> = sessions.lock().unwrap().keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["asking", "fresh", "read", "working"]);
        stop.cancel();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn wave6_sse_last_event_id_replay_and_jsonrpc_batch_endpoints() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-serve-w6-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        // Create a live session with pre-recorded seq-tagged events 1, 2, 3.
        let sessions: Sessions = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (handle, _cmds) = crate::agent::EngineHandle::detached();
        let shared = Arc::new(std::sync::Mutex::new(crate::daemon::Shared {
            log: vec![
                (1, Arc::new(Event::Notice("ev-one".into()))),
                (2, Arc::new(Event::Notice("ev-two".into()))),
                (3, Arc::new(Event::Notice("ev-three".into()))),
            ],
            subs: Vec::new(),
            seq: 3,
            busy: false,
            busy_since_ms: None,
            pending: None,
            queued: Vec::new(),
            title: "SSE Test".into(),
            last_active: Instant::now(),
            ended: false,
            cuts: Default::default(),
            current: Default::default(),
        }));
        let startup_meta = Arc::new(std::sync::Mutex::new(crate::daemon::AttachedStartup {
            signed_in: false,
            remote: crate::api::RemoteConfig::guest(),
            models: Vec::new(),
            offline_note: None,
        }));
        sessions.lock().unwrap().insert(
            "sse-1".into(),
            Arc::new(crate::daemon::Session {
                id: "sse-1".into(),
                robot: false,
                cwd: proj.clone(),
                handle,
                shared,
                startup: startup_meta,
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let state = Arc::new(ServerState {
            cwd: proj.clone(),
            token: Some("w6-tok-999".into()),
            sessions,
            started: Instant::now(),
            webhook_dry_dispatch: true,
        });
        let stop_c = stop.clone();
        let state_srv = Arc::clone(&state);
        let srv = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_c.cancelled() => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { continue };
                        let st = Arc::clone(&state_srv);
                        let cs = stop_c.clone();
                        tokio::spawn(async move { let _ = handle_connection(stream, st, cs).await; });
                    }
                }
            }
        });

        // 1. SSE with `Last-Event-ID: 1` MUST replay ONLY seq 2 and 3 (never replaying seq 1 or id: 0 snapshots!).
        let mut raw = TcpStream::connect(addr).await.unwrap();
        let req = "GET /v1/sessions/sse-1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer w6-tok-999\r\nLast-Event-ID: 1\r\n\r\n";
        raw.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 4096];
        let mut collected = String::new();
        for _ in 0..8 {
            if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(300), raw.read(&mut buf)).await {
                if n == 0 { break; }
                collected.push_str(&String::from_utf8_lossy(&buf[..n]));
                if collected.contains("ev-three") { break; }
            }
        }
        assert!(collected.contains("retry: 2000"), "{collected}");
        assert!(!collected.contains("ev-one"), "must skip events <= Last-Event-ID: {collected}");
        assert!(collected.contains("id: 2") && collected.contains("ev-two"), "{collected}");
        assert!(collected.contains("id: 3") && collected.contains("ev-three"), "{collected}");

        // 2. JSON-RPC 2.0 batch array executes multiple methods in one roundtrip.
        let client = reqwest::Client::new();
        let batch: Value = client
            .post(format!("http://{addr}/v1/rpc"))
            .bearer_auth("w6-tok-999")
            .json(&json!([
                { "jsonrpc": "2.0", "id": 1, "method": "health" },
                { "jsonrpc": "2.0", "id": 2, "method": "schedules.list" },
                { "jsonrpc": "2.0", "id": 3, "method": "skills.proposals" }
            ]))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = batch.as_array().expect("JSON-RPC batch must return JSON array");
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["result"]["ok"], true);
        assert!(arr[1]["result"]["schedules"].is_array());
        assert!(arr[2]["result"]["proposals"].is_array());

        // 3. SSE with `?after=live` skips prior events (ev-one..ev-three) and streams only new ones.
        let mut live_raw = TcpStream::connect(addr).await.unwrap();
        let live_req = "GET /v1/sessions/sse-1/events?after=live HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer w6-tok-999\r\n\r\n";
        live_raw.write_all(live_req.as_bytes()).await.unwrap();
        let mut live_buf = vec![0u8; 4096];
        let mut live_out = String::new();
        for _ in 0..5 {
            if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), live_raw.read(&mut live_buf)).await {
                if n == 0 { break; }
                live_out.push_str(&String::from_utf8_lossy(&live_buf[..n]));
                if live_out.contains(": live") { break; }
            }
        }
        assert!(live_out.contains("retry: 2000"), "{live_out}");
        assert!(!live_out.contains("ev-one") && !live_out.contains("ev-two") && !live_out.contains("ev-three"), "live stream must skip history: {live_out}");
        {
            let sess = state.sessions.lock().unwrap().get("sse-1").cloned().unwrap();
            let mut sh = sess.shared.lock().unwrap();
            sh.seq = 4;
            let ev4 = Arc::new(Event::Notice("ev-four".into()));
            sh.log.push((4, Arc::clone(&ev4)));
            sh.subs.retain(|tx| tx.send((4, Arc::clone(&ev4))).is_ok());
        }
        for _ in 0..5 {
            if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(300), live_raw.read(&mut live_buf)).await {
                if n == 0 { break; }
                live_out.push_str(&String::from_utf8_lossy(&live_buf[..n]));
                if live_out.contains("ev-four") { break; }
            }
        }
        assert!(live_out.contains("id: 4") && live_out.contains("ev-four"), "{live_out}");

        // 4. Quoted cron example from help succeeds (not HTTP 400).
        let sched_res = client
            .post(format!("http://{addr}/v1/schedules"))
            .bearer_auth("w6-tok-999")
            .json(&json!({ "when": "cron \"0 9 * * 1-5\"", "task": "weekday digest" }))
            .send()
            .await
            .unwrap();
        assert_eq!(sched_res.status().as_u16(), 201, "quoted cron from help must return 201");

        // 5. OpenAPI 3.1 spec defines components.schemas and responses/requestBody schemas on every operation.
        let spec = openapi_spec();
        assert!(spec["components"]["schemas"].as_object().is_some_and(|s| s.len() >= 20));
        for (path, item) in spec["paths"].as_object().unwrap() {
            for (method, op) in item.as_object().unwrap() {
                let responses = op["responses"].as_object().unwrap_or_else(|| panic!("{method} {path} missing responses"));
                assert!(!responses.is_empty(), "{method} {path} has empty responses");
                let has_2xx = responses.keys().any(|k| k.starts_with('2'));
                assert!(has_2xx, "{method} {path} missing 2xx response");
                for (code, resp) in responses {
                    let content = resp["content"].as_object().unwrap_or_else(|| panic!("{method} {path} {code} missing content"));
                    assert!(content.values().all(|c| c.get("schema").is_some()), "{method} {path} {code} missing schema");
                }
                if let Some(rb) = op.get("requestBody") {
                    assert!(rb["content"]["application/json"].get("schema").is_some(), "{method} {path} requestBody missing schema");
                }
            }
        }

        stop.cancel();
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn voice_gateway_endpoints_and_gender_filter() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = std::env::temp_dir().join(format!("lscode-voice-srv-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let (addr, srv, stop, _tok) = start_server(
            ServeConfig {
                host: "127.0.0.1".to_string(),
                port: 0,
                cwd: root.clone(),
                token: Some("voice-tok-12345678".to_string()),
                no_auth: false,
                print_json: false,
            },
            true,
        )
        .await
        .unwrap();

        let client = reqwest::Client::new();
        // 1. List all 30 voices
        let r_all: Value = client
            .get(format!("http://{addr}/v1/voice/voices"))
            .bearer_auth("voice-tok-12345678")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r_all["voices"].as_array().unwrap().len(), 30);

        // 2. Filter male and female voices
        let r_male: Value = client
            .get(format!("http://{addr}/v1/voice/voices?gender=male"))
            .bearer_auth("voice-tok-12345678")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let males = r_male["voices"].as_array().unwrap();
        assert!(males.len() >= 12);
        assert!(males.iter().all(|v| v["gender"] == "male"));

        let r_female: Value = client
            .get(format!("http://{addr}/v1/voice/voices?gender=female"))
            .bearer_auth("voice-tok-12345678")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let females = r_female["voices"].as_array().unwrap();
        assert!(females.len() >= 12);
        assert!(females.iter().all(|v| v["gender"] == "female"));

        // 3. Plain HTTP to /v1/voice/live without WS upgrade returns 426
        let r_ws = client
            .get(format!("http://{addr}/v1/voice/live"))
            .bearer_auth("voice-tok-12345678")
            .send()
            .await
            .unwrap();
        assert_eq!(r_ws.status().as_u16(), 426);

        stop.cancel();
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
