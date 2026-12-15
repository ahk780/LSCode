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
    let (addr, handle, cancel, token) = start_server(cfg, false).await.map_err(|e| anyhow::anyhow!(e))?;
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
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, X-LSCode-Signature-256, X-Hub-Signature-256, Stripe-Signature, Sentry-Hook-Signature\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nConnection: close\r\n\r\n",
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
        Event::Question { .. } => "question",
        Event::TurnFinished(_) => "turn_finished",
        Event::Usage(_) => "usage",
        Event::State(_) => "state",
        Event::Notice(_) => "notice",
        Event::Error(_) => "error",
        _ => "event",
    }
}

async fn stream_session_sse(
    stream: &mut TcpStream,
    state: &ServerState,
    session_id: &str,
    stop: CancellationToken,
) -> std::io::Result<()> {
    let session = state.sessions.lock().unwrap().get(session_id).cloned();
    let Some(sess) = session else {
        return write_json(stream, 404, &json!({ "error": format!("Session \"{session_id}\" not found.") })).await;
    };
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\nAccess-Control-Allow-Origin: *\r\n\r\n";
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await?;

    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    let snapshot: Vec<(u64, Event)> = {
        let mut sh = sess.shared.lock().unwrap();
        sh.subs.push(tx);
        sh.current.all().into_iter().enumerate().map(|(i, e)| (i as u64, e)).collect()
    };
    for (seq, ev) in snapshot {
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
        let frame = format!("id: {seq}\nevent: {}\ndata: {data}\n\n", event_kind(&ev));
        if stream.write_all(frame.as_bytes()).await.is_err() {
            return Ok(());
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
        let head = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, X-LSCode-Signature-256, X-Hub-Signature-256, Stripe-Signature, Sentry-Hook-Signature\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nConnection: close\r\n\r\n";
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

    // Live SSE event stream for a session.
    if req.method == "GET" && req.path.starts_with("/v1/sessions/") && req.path.ends_with("/events") {
        let mid = &req.path["/v1/sessions/".len()..req.path.len() - "/events".len()];
        if !mid.is_empty() && !mid.contains('/') {
            return stream_session_sse(&mut stream, &state, mid, stop).await;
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
            let mut errors: Vec<String> = Vec::new();
            let timeout_secs = body.get("timeout_secs").and_then(Value::as_u64).unwrap_or(300).clamp(5, 1800);
            let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
                while let Some((_, ev)) = rx.recv().await {
                    match ev.as_ref() {
                        Event::Text(t) => answer.push_str(t),
                        Event::ToolStarted { .. } => answer.clear(),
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
            (200, json!({ "session_id": id, "status": status, "answer": answer.trim(), "errors": errors, "usage": usage }))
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
        ("POST", p) if p.starts_with("/v1/sessions/") && p.ends_with("/cancel") => {
            let id = &p["/v1/sessions/".len()..p.len() - "/cancel".len()];
            let sess = state.sessions.lock().unwrap().get(id).cloned();
            let Some(s) = sess else {
                return (404, json!({ "error": format!("Session \"{id}\" not found.") }));
            };
            s.handle.cancel();
            (200, json!({ "ok": true, "cancelled": id }))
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

        // ---- Plugins ----
        ("GET", "/v1/plugins") => {
            let cwd = effective_cwd(state, &req.query, None);
            (200, crate::plugins::view(&cwd))
        }
        ("POST", p) if p.starts_with("/v1/plugins/") && p.ends_with("/toggle") => {
            let id = &p["/v1/plugins/".len()..p.len() - "/toggle".len()];
            let body = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err((c, m)) => return (c, json!({ "error": m })),
            };
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            match crate::plugins::set_enabled(id, enabled) {
                Ok(()) => (200, json!({ "ok": true, "id": id, "enabled": enabled })),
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
                Ok(msg) => (200, json!({ "ok": true, "message": msg })),
                Err(e) => (400, json!({ "error": e })),
            }
        }

        // ---- Webhook Workflows ----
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
            }) {
                Ok((wf, sec)) => (201, json!({ "workflow": wf, "secret": sec, "endpoint": format!("/v1/webhooks/{}", wf.slug) })),
                Err(e) => (400, json!({ "error": e })),
            }
        }
        ("DELETE", p) if p.starts_with("/v1/workflows/") && !p["/v1/workflows/".len()..].contains('/') => {
            let target = &p["/v1/workflows/".len()..];
            match crate::workflows::remove(target) {
                Ok(removed) => (200, json!({ "ok": true, "removed": removed.slug })),
                Err(e) => (404, json!({ "error": e })),
            }
        }

        // ---- JSON-RPC 2.0 ----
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
            (200, handle_jsonrpc(state, &body).await)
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
        "plugins.list" => Ok(crate::plugins::view(&cwd)),
        "workflows.list" => Ok(crate::workflows::view(&cwd)),
        "sessions.list" => {
            let live: Vec<Value> = state.sessions.lock().unwrap().values().map(|s| json!(crate::daemon::info(s))).collect();
            Ok(json!({ "live": live }))
        }
        other => Err((-32601, format!("Unknown JSON-RPC method \"{other}\"."))),
    };

    match result {
        Ok(val) => json!({ "jsonrpc": "2.0", "id": id, "result": val }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    }
}

pub fn openapi_spec() -> Value {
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
        "paths": {
            "/v1/health": { "get": { "summary": "Server health & capability counts", "security": [] } },
            "/v1/openapi.json": { "get": { "summary": "OpenAPI 3.1 schema", "security": [] } },
            "/v1/sessions": {
                "get": { "summary": "List active and saved sessions" },
                "post": { "summary": "Create a live LS Code session" }
            },
            "/v1/sessions/{id}": {
                "get": { "summary": "Inspect live session state, usage, and checkpoints" },
                "delete": { "summary": "Cancel and close a live session" }
            },
            "/v1/sessions/{id}/messages": { "post": { "summary": "Submit a prompt (async or wait=true)" } },
            "/v1/sessions/{id}/events": { "get": { "summary": "Server-Sent Events live stream of agent events" } },
            "/v1/sessions/{id}/permissions": { "post": { "summary": "Approve/deny permission or answer a question" } },
            "/v1/sessions/{id}/cancel": { "post": { "summary": "Cancel the active turn" } },
            "/v1/memory": {
                "get": { "summary": "List all 3 memory tiers and BM25 index statistics" },
                "post": { "summary": "Add, update, forget, or reindex memory facts" }
            },
            "/v1/memory/search": { "post": { "summary": "BM25 ranked full-text search across persistent memory" } },
            "/v1/skills": { "get": { "summary": "List installed skills and telemetry" } },
            "/v1/skills/audit": { "post": { "summary": "Run automatic skill maintenance audit (duplicates, stale, failures)" } },
            "/v1/skills/consolidate": { "post": { "summary": "Consolidate two overlapping custom skills" } },
            "/v1/plugins": { "get": { "summary": "List discovered plugins, hooks, tools, and commands" } },
            "/v1/plugins/{id}/toggle": { "post": { "summary": "Enable or disable a plugin" } },
            "/v1/plugins/{id}/trust": { "post": { "summary": "Trust or untrust a project-scoped plugin" } },
            "/v1/workflows": {
                "get": { "summary": "List webhook-triggered workflows and run history" },
                "post": { "summary": "Create a webhook-triggered workflow" }
            },
            "/v1/workflows/{id}": { "delete": { "summary": "Delete a webhook workflow" } },
            "/v1/webhooks/{slug}": { "post": { "summary": "Inbound HMAC-SHA256 verified webhook trigger", "security": [] } },
            "/v1/channels/teams/events": { "post": { "summary": "Inbound Microsoft Teams Outgoing Webhook (HMAC-verified)", "security": [] } },
            "/v1/channels/gchat/events": { "post": { "summary": "Inbound Google Chat App Webhook (token-verified)", "security": [] } },
            "/v1/rpc": { "post": { "summary": "JSON-RPC 2.0 endpoint" } }
        }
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
}
