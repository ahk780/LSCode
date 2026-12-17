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
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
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

async fn stream_session_sse(
    stream: &mut TcpStream,
    state: &ServerState,
    session_id: &str,
    after_seq: u64,
    stop: CancellationToken,
) -> std::io::Result<()> {
    let session = state.sessions.lock().unwrap().get(session_id).cloned();
    let Some(sess) = session else {
        return write_json(stream, 404, &json!({ "error": format!("Session \"{session_id}\" not found.") })).await;
    };
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\nAccess-Control-Allow-Origin: *\r\n\r\nretry: 2000\n\n";
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await?;

    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    // Subscribe & snapshot atomically under the shared lock so reconnects using `Last-Event-ID` or `?after=`
    // replay every missed event without drops or duplicates.
    let (initial_snaps, missed_log, replayed_up_to): (Vec<Event>, Vec<(u64, Arc<Event>)>, u64) = {
        let mut sh = sess.shared.lock().unwrap();
        sh.subs.push(tx);
        let snaps = if after_seq == 0 { sh.current.all() } else { Vec::new() };
        let missed: Vec<(u64, Arc<Event>)> = sh
            .log
            .iter()
            .filter(|(seq, _)| *seq > after_seq)
            .map(|(seq, ev)| (*seq, Arc::clone(ev)))
            .collect();
        let hi = missed.last().map(|(s, _)| *s).unwrap_or(after_seq).max(sh.seq.min(after_seq));
        (snaps, missed, hi)
    };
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

    if req.method == "OPTIONS" {
        let head = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, Last-Event-ID, X-LSCode-Signature-256, X-Hub-Signature-256, Stripe-Signature, Sentry-Hook-Signature\r\nAccess-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS\r\nConnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        return stream.flush().await;
    }

    // Public endpoints (health, OpenAPI schema, HMAC-authenticated webhooks, channel webhooks).
    if req.method == "GET" && req.path == "/v1/health" {
        return write_json(&mut stream, 200, &health_payload(&state)).await;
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

    // Live SSE event stream for a session (honors `Last-Event-ID` header or `?after=<seq>` for gapless replay).
    if req.method == "GET" && req.path.starts_with("/v1/sessions/") && req.path.ends_with("/events") {
        let mid = &req.path["/v1/sessions/".len()..req.path.len() - "/events".len()];
        if !mid.is_empty() && !mid.contains('/') {
            let after_seq = req
                .headers
                .get("last-event-id")
                .or_else(|| req.query.get("after"))
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            return stream_session_sse(&mut stream, &state, mid, after_seq, stop).await;
        }
    }

    let (status, payload) = route_api(&state, &req).await;
    write_json(&mut stream, status, &payload).await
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
            (
                200,
                json!({
                    "id": s.id,
                    "cwd": s.cwd.display().to_string(),
                    "busy": sh.busy,
                    "pending": sh.pending,
                    "title": sh.title,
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
                    s.handle.cancel();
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
                s.handle.send(Command::Submit(content.to_string()));
                return (202, json!({ "accepted": true, "session_id": id }));
            }
            let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
            s.shared.lock().unwrap().subs.push(tx);
            s.handle.send(Command::Submit(content.to_string()));
            let mut answer = String::new();
            let mut clear_on_next_text = false;
            let mut checks = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            let timeout_secs = body.get("timeout_secs").and_then(Value::as_u64).unwrap_or(300).clamp(5, 1800);
            let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
                while let Some((_, ev)) = rx.recv().await {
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
                        _ => {}
                    }
                }
                None
            })
            .await;
            let status = match res {
                Ok(Some(TurnEnd::Done)) => "done",
                Ok(Some(TurnEnd::Cancelled)) => "cancelled",
                Ok(Some(TurnEnd::BudgetReached)) => "budget_reached",
                Ok(Some(TurnEnd::Failed)) | Ok(None) => "failed",
                Err(_) => "timeout",
            };
            let usage = s.shared.lock().unwrap().current.usage().cloned();
        let measured = usage.clone().unwrap_or_default().measured();
            (
                200,
                json!({ "session_id": id, "status": status, "answer": answer.trim(), "errors": errors, "usage": usage, "schema_version":2, "verification":checks,"verified":crate::agent::Proof::verified(status, &checks),"measured_usage":measured }),
            )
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
            let when = if let Some(cron_expr) = body.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let tz = body.get("timezone").and_then(Value::as_str).map(str::to_string);
                crate::schedule::When::Cron { expr: crate::schedule::expand_cron_macro(cron_expr).to_string(), tz }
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
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            match crate::schedule::set_enabled(id, enabled) {
                Ok(job) => (200, json!({ "ok": true, "schedule": job })),
                Err(e) => (404, json!({ "error": e })),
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
            let schedule = if let Some(cron_s) = body.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                Some(crate::schedule::When::Cron { expr: crate::schedule::expand_cron_macro(cron_s).to_string(), tz: timezone.clone() })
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
    let mut paths = serde_json::Map::new();
    let entries: &[(&str, Value)] = &[
        ("/v1/health", json!({ "get": { "summary": "Server health & capability counts", "security": [] } })),
        ("/v1/openapi.json", json!({ "get": { "summary": "OpenAPI 3.1 schema", "security": [] } })),
        ("/v1/sessions", json!({ "get": { "summary": "List active and saved sessions" }, "post": { "summary": "Create a live LS Code session" } })),
        ("/v1/sessions/{id}", json!({ "get": { "summary": "Inspect live session state, usage, and checkpoints" }, "patch": { "summary": "Update model, effort, permission mode, budget, or title" }, "delete": { "summary": "Cancel and close a live session" } })),
        ("/v1/sessions/search", json!({ "post": { "summary": "Indexed BM25+ full-text search across past sessions" } })),
        ("/v1/sessions/{id}/excerpt", json!({ "get": { "summary": "Read match-anchored conversation excerpt" } })),
        ("/v1/sessions/{id}/messages", json!({ "get": { "summary": "List events or messages in a live or saved session" }, "post": { "summary": "Submit a prompt (async or wait=true)" } })),
        ("/v1/sessions/{id}/diff", json!({ "get": { "summary": "Inspect uncommitted or staged git diff in session workspace" } })),
        ("/v1/sessions/{id}/checkpoints", json!({ "get": { "summary": "List rewindable task checkpoints" } })),
        ("/v1/sessions/{id}/rewind", json!({ "post": { "summary": "Rewind session files and context to a checkpoint" } })),
        ("/v1/sessions/{id}/undo", json!({ "post": { "summary": "Undo latest checkpoint(s)" } })),
        ("/v1/sessions/{id}/redo", json!({ "post": { "summary": "Redo last undone rewind" } })),
        ("/v1/sessions/{id}/compact", json!({ "post": { "summary": "Compact conversation context into a summary" } })),
        ("/v1/sessions/{id}/events", json!({ "get": { "summary": "Server-Sent Events live stream with Last-Event-ID / ?after= gapless replay" } })),
        ("/v1/sessions/{id}/permissions", json!({ "post": { "summary": "Approve/deny permission or answer a question" } })),
        ("/v1/sessions/{id}/cancel", json!({ "post": { "summary": "Cancel the active turn" } })),
        ("/v1/models", json!({ "get": { "summary": "List available local, BYOK, and subscription models" } })),
        ("/v1/config", json!({ "get": { "summary": "Read LS Code settings" }, "patch": { "summary": "Update LS Code settings" } })),
        ("/v1/rules", json!({ "get": { "summary": "List declarative permission rules" }, "post": { "summary": "Add a user permission rule" } })),
        ("/v1/rules/{index}", json!({ "delete": { "summary": "Remove a user permission rule by 1-based index" } })),
        ("/v1/schedules", json!({ "get": { "summary": "List cron & recurring schedules with upcoming fire times" }, "post": { "summary": "Create a scheduled task (5-field cron, retries, delivery, chaining)" } })),
        ("/v1/schedules/{id}", json!({ "patch": { "summary": "Enable/pause a scheduled task" }, "delete": { "summary": "Remove a scheduled task" } })),
        ("/v1/schedules/{id}/run", json!({ "post": { "summary": "Trigger a scheduled task immediately" } })),
        ("/v1/memory", json!({ "get": { "summary": "List all 3 memory tiers and BM25 index statistics" }, "post": { "summary": "Add, update, forget, or reindex memory facts" } })),
        ("/v1/memory/search", json!({ "post": { "summary": "BM25 ranked full-text search across persistent memory" } })),
        ("/v1/skills", json!({ "get": { "summary": "List installed skills and telemetry" } })),
        ("/v1/skills/audit", json!({ "post": { "summary": "Run automatic skill maintenance audit (duplicates, stale, failures)" } })),
        ("/v1/skills/consolidate", json!({ "post": { "summary": "Consolidate two overlapping custom skills" } })),
        ("/v1/skills/prune", json!({ "post": { "summary": "Prune orphaned skill telemetry entries" } })),
        ("/v1/skills/snapshots", json!({ "get": { "summary": "List automatic pre-mutation skill backup snapshots" } })),
        ("/v1/skills/rollback", json!({ "post": { "summary": "Rollback a skill to a previous snapshot" } })),
        ("/v1/skills/proposals", json!({ "get": { "summary": "List autonomous skill crystallization/refinement/consolidation proposals" } })),
        ("/v1/skills/proposals/{id}", json!({ "post": { "summary": "Approve or dismiss a skill proposal" } })),
        ("/v1/plugins", json!({ "get": { "summary": "List discovered plugins, hooks, tools, and commands" }, "post": { "summary": "Create a scaffold plugin or install one from a local folder" } })),
        ("/v1/plugins/{id}", json!({ "delete": { "summary": "Remove an installed plugin" } })),
        ("/v1/plugins/{id}/test", json!({ "post": { "summary": "Validate a plugin manifest and executables" } })),
        ("/v1/plugins/{id}/toggle", json!({ "post": { "summary": "Enable or disable a plugin" } })),
        ("/v1/plugins/{id}/trust", json!({ "post": { "summary": "Trust or untrust a project-scoped plugin" } })),
        ("/v1/workflows", json!({ "get": { "summary": "List webhook/cron workflows and run history" }, "post": { "summary": "Create a webhook or cron-triggered workflow" } })),
        ("/v1/workflows/{id}", json!({ "delete": { "summary": "Delete a workflow" } })),
        ("/v1/workflows/{id}/toggle", json!({ "post": { "summary": "Enable or disable a workflow" } })),
        ("/v1/workflows/{id}/trigger", json!({ "post": { "summary": "Manually trigger or dry-run a workflow" } })),
        ("/v1/workflows/{id}/rotate-secret", json!({ "post": { "summary": "Rotate a workflow's HMAC signing secret" } })),
        ("/v1/webhooks/{slug}", json!({ "post": { "summary": "Inbound HMAC-SHA256 verified webhook trigger", "security": [] } })),
        ("/v1/channels/teams/events", json!({ "post": { "summary": "Inbound Microsoft Teams Outgoing Webhook (HMAC-verified)", "security": [] } })),
        ("/v1/channels/gchat/events", json!({ "post": { "summary": "Inbound Google Chat App Webhook (token-verified)", "security": [] } })),
        ("/v1/rpc", json!({ "post": { "summary": "JSON-RPC 2.0 single & batch endpoint" } })),
    ];
    for (k, v) in entries {
        paths.insert((*k).to_string(), v.clone());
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
            }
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
            pending: None,
            title: String::new(),
            last_active: Instant::now(),
            ended: false,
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
            pending: None,
            title: "SSE Test".into(),
            last_active: Instant::now(),
            ended: false,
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
        let srv = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_c.cancelled() => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { continue };
                        let st = Arc::clone(&state);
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

        stop.cancel();
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
