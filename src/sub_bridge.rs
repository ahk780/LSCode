//! Live per-turn localhost tool bridge for subscription CLIs (`claude`, `codex`, `agy`, `kimi`,
//! `gemini`, `copilot`, `opencode`).
//!
//! Why this exists:
//! Official subscription CLIs run in their own process so user OAuth credentials and billing stay
//! 100% inside each official CLI. Without a live bridge, subscription models cannot access LS Code's
//! saved SSH servers (`server_exec`), saved databases (`db_query`), built-in browser (`browser`),
//! messaging channels (`channel_send`), 3-tier persistent memory (`remember`), BM25+ conversation
//! search (`session_search`), skills, configured MCP servers (`mcp__*`), runtime plugins
//! (`plugin__*`), live LSP, `repo_map`, schedules, workflows, crews, interactive `Ask` permission
//! prompts, checkpoints, or mandatory completion verification.
//!
//! Architecture:
//! - At the start of every subscription turn, `Engine::run_subscription_turn` starts an ephemeral
//!   loopback-only (`127.0.0.1:0`) HTTP server protected by a fresh 256-bit random Bearer token
//!   (`LSCODE_BRIDGE_URL` + `LSCODE_BRIDGE_TOKEN`).
//! - External CLIs connect to it via EITHER:
//!   1. Native per-session MCP injection (`lscode mcp-serve --bridge`) — used automatically by
//!      Claude Code (full LS Code harness with `--tools ""`), ChatGPT Codex (`-c mcp_servers.lscode`),
//!      OpenCode (`OPENCODE_CONFIG_CONTENT`), and GitHub Copilot (`--additional-mcp-config`), OR
//!   2. Direct CLI bridge (`lscode tool <name> --json <args>`) — works universally on every CLI
//!      including Antigravity (`agy`), Kimi Code (`kimi`), and Gemini CLI (`gemini`) with `lscode`
//!      prepended to the child's `PATH`.
//! - Every bridged tool call dispatches straight into the parent LS Code `Engine::run_tool`, giving
//!   subscription models 100% identical permissions, interactive `Ask` dialogs, `rules::RuleSet`,
//!   keychain-backed SSH/DB vaults (zero credential exposure), checkpoints, plugin hooks, and UI cards.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::api::ToolDef;
use crate::settings::PermissionMode;
use crate::subscriptions::SubKind;

pub const ENV_BRIDGE_URL: &str = "LSCODE_BRIDGE_URL";
pub const ENV_BRIDGE_TOKEN: &str = "LSCODE_BRIDGE_TOKEN";
pub const ENV_LSCODE_BIN: &str = "LSCODE_BIN";

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 32 * 1024;
/// The engine, stdio proxy and research sessions share the same limit on concurrent reads.
pub(crate) const MAX_CONCURRENT_READS: usize = 12;

/// Tool definition exposed over the live bridge to `lscode mcp-serve --bridge` and `lscode tool`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeToolDef {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
}

/// Base64 image attachment returned from a bridged tool call (e.g. `view_image`, `browser` screenshot)
/// so MCP clients like Claude Code receive actual pixels as MCP `image` content blocks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeImage {
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    pub data: String,
}

impl BridgeImage {
    /// Parses a `data:<mime>;base64,<payload>` URL produced by `crate::images::load`.
    pub fn from_data_url(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("data:")?;
        let (mime, data) = rest.split_once(";base64,")?;
        if mime.is_empty() || data.is_empty() {
            return None;
        }
        Some(Self { mime_type: mime.to_string(), data: data.to_string() })
    }
}

/// Reply returned by the parent `Engine` for one bridged tool call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeReply {
    pub ok: bool,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<BridgeImage>,
}

impl BridgeReply {
    pub fn text(ok: bool, content: String) -> Self {
        Self { ok, content, images: Vec::new() }
    }
}

/// Incoming tool execution request forwarded from the bridge HTTP server to the parent `Engine`.
pub struct BridgeCall {
    pub name: String,
    pub arguments: Value,
    pub reply: oneshot::Sender<BridgeReply>,
}

/// Connection details handed into `subscriptions::run_turn` for one subscription turn.
#[derive(Debug, Clone)]
pub struct BridgeEnv {
    pub url: String,
    pub token: String,
    pub lscode_bin: String,
    pub full_harness: bool,
    pub tool_names: Vec<String>,
    pub system_context: String,
}

/// Live per-turn bridge server handle. Automatically shuts down the loopback server on drop.
pub struct BridgeHandle {
    pub url: String,
    pub token: String,
    pub tools: Vec<BridgeToolDef>,
    pub calls_rx: mpsc::Receiver<BridgeCall>,
    stop: CancellationToken,
}

impl BridgeHandle {
    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.name.clone()).collect()
    }
}

impl Drop for BridgeHandle {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        let fallback = uuid::Uuid::new_v4().to_string();
        return format!("{}{}", fallback.replace('-', ""), uuid::Uuid::new_v4().simple());
    }
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Built-in LS Code tools that external CLIs (Codex, OpenCode, Antigravity, Kimi, Gemini, Copilot)
/// already provide natively for local workspace editing/shell. In augmented-harness mode we focus
/// the advertised MCP tool list on LS Code's superpowers so tool lists stay lean and unambiguous,
/// while Claude Code (`full_harness = true`, `--tools ""`) receives EVERY tool in LS Code's engine.
const NATIVE_CLI_OVERLAP: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "multi_edit",
    "list_dir",
    "glob",
    "grep",
    "shell",
    "shell_output",
    "shell_stop",
    "task",
    "delegate",
];

fn is_read_only_tool(name: &str, mcp_ro: &HashSet<String>, plugin_ro: &HashSet<String>) -> bool {
    // Prompts, todo updates and evidence requests (which can delete a record) must run in
    // order, not in the client's read-only group.
    if matches!(
        name,
        "read_file"
            | "list_dir"
            | "repo_map"
            | "glob"
            | "grep"
            | "web_search"
            | "web_fetch"
            | "lsp"
            | "session_search"
            | "reference_read"
            | "skill"
            | "design_check"
            | "channel_contacts"
            | "view_image"
            // A research subagent is given only tools that read. Claude Code runs calls side by side
            // only when their tool says it reads, so without this its subagents worked one at a time.
            | "task"
    ) {
        return true;
    }
    if name.starts_with("mcp__") {
        return mcp_ro.contains(name);
    }
    if name.starts_with("plugin__") {
        return plugin_ro.contains(name);
    }
    false
}

fn is_destructive_tool(name: &str) -> bool {
    matches!(
        name,
        "shell" | "server_exec" | "write_file" | "edit_file" | "multi_edit" | "apply_patch" | "deploy_site" | "channel_send"
    )
}

/// Converts `Engine::main_tools()` into the bridge tool catalog for a subscription turn.
pub fn build_bridge_tools(
    main_tools: &[ToolDef],
    full_harness: bool,
    mcp_ro: &HashSet<String>,
    plugin_ro: &HashSet<String>,
) -> Vec<BridgeToolDef> {
    let mut out = Vec::new();
    for td in main_tools {
        if !full_harness && NATIVE_CLI_OVERLAP.contains(&td.name.as_str()) {
            continue;
        }
        // `task` / `delegate` spawn inner LS Code sub-loops which are redundant inside external CLIs
        // unless running in full-harness mode where LS Code owns the whole loop.
        if !full_harness && matches!(td.name.as_str(), "task" | "delegate") {
            continue;
        }
        let ro = is_read_only_tool(&td.name, mcp_ro, plugin_ro);
        out.push(BridgeToolDef {
            name: td.name.clone(),
            description: td.description.clone(),
            input_schema: td.parameters.clone(),
            read_only: ro,
            destructive: !ro && is_destructive_tool(&td.name),
        });
    }
    out
}

/// Starts an ephemeral `127.0.0.1:0` authenticated HTTP bridge for one subscription turn.
pub async fn start_bridge(
    tools: Vec<BridgeToolDef>,
    parent_cancel: CancellationToken,
) -> std::io::Result<BridgeHandle> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://127.0.0.1:{}", addr.port());
    let token = generate_token();
    let (calls_tx, calls_rx) = mpsc::channel::<BridgeCall>(MAX_CONCURRENT_READS);
    let stop = parent_cancel.child_token();

    let tools_json = Arc::new(
        serde_json::to_vec(&json!({
            "tools": tools.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.input_schema,
                "annotations": {
                    "readOnlyHint": t.read_only,
                    "destructiveHint": t.destructive,
                    "openWorldHint": matches!(t.name.as_str(), "web_search" | "web_fetch" | "browser" | "server_exec" | "db_query" | "channel_send" | "deploy_site") || t.name.starts_with("mcp__")
                }
            })).collect::<Vec<_>>()
        }))
        .unwrap_or_else(|_| b"{\"tools\":[]}".to_vec()),
    );

    let tok_arc = Arc::new(token.clone());
    let stop_srv = stop.clone();
    tokio::spawn(async move {
        // One batch running and one waiting. Leave further connections in the socket backlog
        // instead of spawning unlimited tasks with multi-megabyte request bodies.
        let mut clients = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = stop_srv.cancelled() => break,
                Some(_) = clients.join_next(), if !clients.is_empty() => {}
                accepted = listener.accept(), if clients.len() < 2 * MAX_CONCURRENT_READS => {
                    let Ok((stream, _)) = accepted else { break };
                    let tok = Arc::clone(&tok_arc);
                    let tj = Arc::clone(&tools_json);
                    let tx = calls_tx.clone();
                    let cs = stop_srv.clone();
                    clients.spawn(async move {
                        let _ = handle_conn(stream, &tok, &tj, tx, cs).await;
                    });
                }
            }
        }
        drop(listener);
        drop(calls_tx);
        // Waiting calls get the ordinary cancellation response before their sockets close.
        while clients.join_next().await.is_some() {}
    });

    Ok(BridgeHandle {
        url,
        token,
        tools,
        calls_rx,
        stop,
    })
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn write_http(stream: &mut TcpStream, status: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
}

async fn handle_conn(
    mut stream: TcpStream,
    expected_token: &str,
    tools_json: &[u8],
    calls_tx: mpsc::Sender<BridgeCall>,
    stop: CancellationToken,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            r = stream.read(&mut chunk) => r?,
        };
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            write_http(&mut stream, "431 Request Header Fields Too Large", br#"{"ok":false,"error":"headers too large"}"#).await;
            return Ok(());
        }
    };

    let (method, path, content_len, auth_header) = {
        let header_str = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_str.lines();
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").split('?').next().unwrap_or("").to_string();

        let mut content_len: usize = 0;
        let mut auth_header = String::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("authorization") {
                    auth_header = v.trim().to_string();
                }
            }
        }
        (method, path, content_len, auth_header)
    };

    let provided = auth_header.strip_prefix("Bearer ").or_else(|| auth_header.strip_prefix("bearer ")).unwrap_or("");
    if !ct_eq(provided.as_bytes(), expected_token.as_bytes()) {
        write_http(&mut stream, "401 Unauthorized", br#"{"ok":false,"error":"unauthorized"}"#).await;
        return Ok(());
    }

    if content_len > MAX_BODY_BYTES {
        write_http(&mut stream, "413 Payload Too Large", br#"{"ok":false,"error":"body too large"}"#).await;
        return Ok(());
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_len {
        let n = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            r = stream.read(&mut chunk) => r?,
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = &buf[body_start..(body_start + content_len).min(buf.len())];

    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => {
            write_http(&mut stream, "200 OK", br#"{"ok":true}"#).await;
        }
        ("GET", "/tools") => {
            write_http(&mut stream, "200 OK", tools_json).await;
        }
        ("POST", "/call") => {
            let parsed: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => {
                    let msg = serde_json::to_vec(&json!({ "ok": false, "content": format!("Invalid JSON body: {e}") })).unwrap_or_default();
                    write_http(&mut stream, "400 Bad Request", &msg).await;
                    return Ok(());
                }
            };
            let name = parsed.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let arguments = parsed.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if name.is_empty() {
                write_http(&mut stream, "400 Bad Request", br#"{"ok":false,"content":"Missing tool `name`."}"#).await;
                return Ok(());
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            let call = BridgeCall { name, arguments, reply: reply_tx };
            let queued = tokio::select! {
                _ = stop.cancelled() => false,
                r = calls_tx.send(call) => r.is_ok(),
            };
            if !queued {
                write_http(&mut stream, "503 Service Unavailable", br#"{"ok":false,"content":"LS Code turn ended."}"#).await;
                return Ok(());
            }
            let reply = tokio::select! {
                _ = stop.cancelled() => BridgeReply::text(false, "Cancelled: the user stopped the task.".to_string()),
                r = reply_rx => r.unwrap_or_else(|_| BridgeReply::text(false, "LS Code bridge closed before replying.".to_string())),
            };
            let out = serde_json::to_vec(&reply).unwrap_or_default();
            write_http(&mut stream, "200 OK", &out).await;
        }
        _ => {
            write_http(&mut stream, "404 Not Found", br#"{"ok":false,"error":"not found"}"#).await;
        }
    }
    Ok(())
}

/// Resolves the current running `lscode` binary path so spawned CLIs can invoke `mcp-serve` or `tool`.
pub fn current_lscode_binary() -> String {
    if let Ok(exe) = std::env::current_exe() {
        let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        // If invoked via `lscode-app.exe`, sibling `lscode.exe` is the CLI binary.
        if name.starts_with("lscode-app") {
            let sibling = exe.with_file_name(if cfg!(windows) { "lscode.exe" } else { "lscode" });
            if sibling.is_file() {
                return sibling.display().to_string();
            }
        }
        return exe.display().to_string();
    }
    if cfg!(windows) { "lscode.exe".to_string() } else { "lscode".to_string() }
}

/// True when `kind` accepts ephemeral per-invocation MCP server injection without mutating global config.
pub fn supports_native_mcp(kind: SubKind, caps: &crate::subscriptions::CliCaps) -> bool {
    match kind {
        SubKind::Claude | SubKind::Codex | SubKind::OpenCode => true,
        SubKind::Copilot => caps.supports_additional_mcp_config,
        SubKind::Antigravity | SubKind::Kimi | SubKind::Gemini | SubKind::Zai => false,
    }
}

/// True when we run the subscription CLI in full LS Code harness mode (disabling its built-in tools
/// so EVERY tool call — files, shell, servers, DBs, browser, channels, memory, skills, MCP, plugins —
/// executes directly through LS Code's live engine).
pub fn uses_full_harness(kind: SubKind) -> bool {
    matches!(kind, SubKind::Claude)
}

/// Parameters for building the live LS Code context briefing injected into subscription CLIs.
pub struct SubscriptionContextInput<'a> {
    pub kind: SubKind,
    pub cwd: &'a Path,
    pub mode: PermissionMode,
    pub full_harness: bool,
    pub native_mcp: bool,
    pub short_replies: bool,
    pub tool_names: &'a [String],
    pub mcp_summary: &'a [String],
    pub plugin_summary: &'a [String],
    pub skills_summary: &'a [(String, String)],
    pub project_instructions: Option<&'a str>,
    pub memory_text: Option<&'a str>,
    pub has_outbound_channels: bool,
    pub is_robot: bool,
}

/// Builds a concise, high-signal LS Code harness briefing so every subscription model knows:
/// - It is running INSIDE LS Code with full access to LS Code's live capabilities
/// - Exact saved SSH servers, saved databases, connected MCP servers, plugins, channels, memory, skills, and project instructions
/// - Exact invocation path (MCP tools or `lscode tool <name> --json '<args>'`)
/// Never includes any secret, password, hostname, or credential.
pub fn build_subscription_context(inp: &SubscriptionContextInput<'_>) -> String {
    let mut out = String::with_capacity(4096);
    // Keep the harness header free of mutable session mode so toggling Ask/AutoEdit/Full never
    // busts resumed Claude Code prompt caches (LS Code enforces the live mode on every tool call).
    let _ = inp.mode;
    out.push_str("# LS Code Harness Context\n");
    out.push_str(&format!(
        "You are running INSIDE **LS Code** (workspace: `{}`). Do NOT claim you lack access to saved SSH servers, saved databases, LS Code memory, past LS Code conversations, connected messaging channels, LS Code browser, or LS Code MCP/plugin tools — you have live access to ALL of them through LS Code's active session bridge.\n",
        inp.cwd.display()
    ));

    if inp.full_harness {
        out.push_str("\n## Tool Execution (Full LS Code Harness)\n");
        out.push_str("All built-in CLI tools are disabled on purpose: use the `lscode` MCP server tools (`mcp__lscode__*`) for ALL operations — files (`read_file`, `write_file`, `edit_file`, `multi_edit`, `apply_patch`), shell & background jobs (`shell`, `shell_output`, `shell_stop`), search & navigation (`grep`, `glob`, `list_dir`, `repo_map`, `lsp`, `session_search`, `session_control`, `read_evidence`), subagents & parallel workers (`task`, `delegate`), timers & schedules (`timer`, `schedule`), images (`view_image`), saved servers & databases (`server_exec`, `db_query`), browser, channels, memory, skills, MCP servers, and plugins. Use `session_control` to list, fuzzy-find, inspect, auto-resume, or send messages to OTHER LS Code conversations by name, title, folder, or topic. LS Code enforces permissions (Plan, Ask with live approval prompts, Auto-edit, Full access), checkpoints, diffs, and hooks automatically.\n");
    } else if inp.native_mcp {
        out.push_str("\n## LS Code Live Tools (MCP Server `lscode`)\n");
        out.push_str("The `lscode` MCP server is connected live to this LS Code session. Call its MCP tools directly for ANY LS Code feature (`ask_user` interactive popup chooser, saved servers `server_exec`, saved databases `db_query`, LS Code `browser`, messaging channels `channel_contacts`/`channel_send`, 3-tier memory `remember`, past session search `session_search`/`session_control`, `skill`, `repo_map`, `lsp`, schedules, workflows, crews, LS Code MCP servers, and runtime plugins).\n");
        if !inp.tool_names.is_empty() && (inp.tool_names.len() <= 40 || std::env::var_os("LSCODE_FULL_TOOLS").is_some()) {
            out.push_str("Available `lscode` MCP tools: ");
            out.push_str(&inp.tool_names.join(", "));
            out.push('\n');
        }
        out.push_str("Fallback (if an MCP call is unavailable): run `lscode tool <name> --arg key=value ...` (or pipe JSON to `lscode tool <name> --json -`) in your shell.\n");
    } else {
        out.push_str("\n## LS Code Live Tools (`lscode tool` Bridge)\n");
        out.push_str("`lscode` is pre-authenticated and already on `PATH` for this turn (`LSCODE_BRIDGE_URL` + `LSCODE_BRIDGE_TOKEN` are set in your environment). To use ANY LS Code capability, run:\n");
        out.push_str("  `lscode tool <name> --arg key=value ...`  (recommended — no JSON quoting issues on Windows/PowerShell!)\n");
        out.push_str("  or pipe JSON via stdin: `'{\"key\":\"value\"}' | lscode tool <name> --json -`\n");
        out.push_str("  (Run `lscode tool list` to inspect all available tools in this session.)\n");
        if !inp.tool_names.is_empty() {
            out.push_str("Available live LS Code tools: ");
            out.push_str(&inp.tool_names.join(", "));
            out.push('\n');
        }
        out.push_str("Examples:\n");
        out.push_str("  - Saved SSH server: `lscode tool server_exec --arg server=<nickname> --arg command=\"uptime\"`\n");
        out.push_str("  - Saved database:   `lscode tool db_query --arg database=<nickname> --arg sql=\"SELECT 1\"`\n");
        out.push_str("  - Past sessions:    `lscode tool session_search --arg query=\"auth\"`\n");
        out.push_str("  - Other chats:      `lscode tool session_control --arg action=send --arg conversation=\"Server Updates\" --arg prompt=\"...\"`\n");
        out.push_str("  - Persistent memory:`lscode tool remember --arg action=add --arg scope=project --arg fact=\"...\"`\n");
    }

    // Saved SSH Servers & Databases: when `native_mcp` is enabled, `server_exec` and `db_query`
    // tool schemas already embed the exact nickname lists — avoid duplicating them in system_context.
    if !inp.native_mcp {
        let vault = crate::servers::Vault::load();
        if !vault.servers.is_empty() {
            out.push_str("\n## Saved SSH Servers (use `server_exec`)\n");
            out.push_str("Connect by nickname ONLY via LS Code's `server_exec` tool (never run raw `ssh` or look for credentials on disk):\n");
            out.push_str(&crate::servers::list_for_model(&vault));
            out.push('\n');
        }

        let dbs = crate::dbs::Vault::load();
        if !dbs.dbs.is_empty() {
            out.push_str("\n## Saved Databases (use `db_query`)\n");
            out.push_str("Query by nickname ONLY via LS Code's `db_query` tool:\n");
            out.push_str(&crate::dbs::list_for_model(&dbs));
            out.push('\n');
        }
    }

    // Connected Outbound Messaging Channels
    if inp.has_outbound_channels {
        out.push_str("\n## Connected Messaging Channels\n");
        out.push_str("The user has configured outbound messaging channels in LS Code. Call `channel_contacts` to list allowed recipients and `channel_send` to message them (enforces LS Code's allowlist firewall; when asked to send to saved contact(s)/number(s), target the saved outbound contacts rather than only `self`).\n");
    }

    // Connected LS Code MCP Servers
    if !inp.mcp_summary.is_empty() {
        out.push_str("\n## Connected LS Code MCP Servers\n");
        out.push_str("LS Code's live MCP server tools (`mcp__<server>__<tool>`) are bridged directly through LS Code: ");
        out.push_str(&inp.mcp_summary.join(", "));
        out.push('\n');
    }

    // Active LS Code Runtime Plugins
    if !inp.plugin_summary.is_empty() {
        out.push_str("\n## Active LS Code Runtime Plugins\n");
        out.push_str("Active plugin tools (`plugin__<id>__<tool>`): ");
        out.push_str(&inp.plugin_summary.join(", "));
        out.push('\n');
    }

    // 3-Tier Persistent Memory (use session-frozen memory when provided so saving a memory fact
    // mid-session does not mutate Claude Code's system prompt and bust its prompt cache).
    let mem_owned;
    let mem = match inp.memory_text {
        Some(frozen) => frozen,
        None => {
            mem_owned = crate::memory::prompt_section(inp.cwd);
            mem_owned.as_str()
        }
    };
    if !mem.trim().is_empty() {
        out.push('\n');
        out.push_str(&crate::tools::clip(mem.trim(), 4_000));
        out.push('\n');
    }

    // Active LS Code Skills Index
    if !inp.skills_summary.is_empty() {
        out.push_str("\n## Active LS Code Skills (call `skill` tool with `{\"name\":\"...\"}` to load full instructions)\n");
        for (name, about) in inp.skills_summary.iter().take(24) {
            if about.is_empty() {
                out.push_str(&format!("- `{name}`\n"));
            } else {
                out.push_str(&format!("- `{name}`: {}\n", crate::tools::clip(about, 140)));
            }
        }
    }

    // Project Instructions (skip for CLIs that natively read AGENTS.md / CLAUDE.md from `cwd` to avoid double-billing)
    let cli_reads_instructions_natively = matches!(
        inp.kind,
        SubKind::Codex | SubKind::OpenCode | SubKind::Copilot | SubKind::Gemini
    );
    if !cli_reads_instructions_natively {
        if let Some(inst) = inp.project_instructions.map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str("\n## Workspace Instructions (AGENTS.md / CLAUDE.md / Rules)\n");
            out.push_str(&crate::tools::clip(inst, 6_000));
            out.push('\n');
        }
    }

    // Coding Task Protocol + Asking the User + Short Replies
    if !inp.is_robot {
        out.push_str("\n## Asking the User (`ask_user`) & Full Access\n");
        out.push_str("- NEVER write a question or bulleted list of options in plain chat text and keep running commands — users cannot click plain chat text, and continuing work before they answer wastes effort.\n");
        out.push_str("- When Full access mode is active, routine file edits, commands, installations, and creating voices/assets/resources needed to fulfill the user's request are pre-authorized: proceed directly without asking routine confirmation, even if a generic skill suggests asking first.\n");
        out.push_str("- ONLY pause to ask when a truly blocking ambiguity, missing credential, or high-impact irreversible decision cannot be decided from the request. Whenever you DO need user input, call LS Code's `ask_user` tool (via `lscode` MCP `ask_user` or `lscode tool ask_user`) with `question` and 2-5 short `options` (recommended first) so LS Code displays the interactive popup chooser and waits for their selection.\n");
        out.push_str("\n## Coding Task Protocol\n");
        out.push_str("1. Orient first: inspect layout/symbols (use `repo_map` or `lsp` when unfamiliar) and read relevant files before editing.\n");
        out.push_str("2. Extract every explicit requirement and edge case before implementing.\n");
        out.push_str("3. Make minimal, idiomatic edits matching existing conventions.\n");
        out.push_str("4. Verify with real build and executable tests after editing — never claim done while checks fail.\n");
        out.push_str("5. When wrapping copyable Markdown or text that contains triple-backtick code blocks inside a fenced block, always use a longer outer fence (such as four backticks ```` ````markdown ```` or tildes `~~~~markdown`) than any inner fence so the outer code block never breaks.\n");
        if inp.short_replies {
            out.push_str("\n## Reply Style\nShort replies mode is ON: complete the work thoroughly, then keep your final response as brief and scannable as possible (1-4 short lines or tight bullets).\n");
        }
    }

    // Note backend identity for clarity in logs/debugging without altering instructions.
    let _ = inp.kind;
    out
}

// ---- Synchronous HTTP Client for `lscode mcp-serve --bridge` and `lscode tool` ----

fn active_bridge_env() -> Option<(String, String)> {
    let url = std::env::var(ENV_BRIDGE_URL).ok()?.trim().to_string();
    let tok = std::env::var(ENV_BRIDGE_TOKEN).ok()?.trim().to_string();
    if url.is_empty() || tok.is_empty() {
        None
    } else {
        Some((url, tok))
    }
}

pub fn has_live_bridge() -> bool {
    active_bridge_env().is_some()
}

/// Pure stdlib synchronous HTTP/1.1 loopback request to `LSCODE_BRIDGE_URL`.
/// Zero Tokio runtime creation and zero TLS/proxy overhead — safe to call from `#[tokio::main]`,
/// `spawn_blocking`, or any plain thread without ever risking nested-runtime panics.
fn bridge_http_request(method: &str, path: &str, body: Option<&[u8]>, wait: Option<Duration>) -> Result<(u16, Vec<u8>), String> {
    let (url, token) = active_bridge_env()
        .ok_or_else(|| "No active LS Code session bridge found (LSCODE_BRIDGE_URL / LSCODE_BRIDGE_TOKEN not set).".to_string())?;
    http_request(&url, &token, method, path, body, wait)
}

/// `wait` is how long the session may be silent; without it, for as long as it is there.
fn http_request(url: &str, token: &str, method: &str, path: &str, body: Option<&[u8]>, wait: Option<Duration>) -> Result<(u16, Vec<u8>), String> {
    use std::io::{Read, Write};
    let host_port = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url)
        .trim_end_matches('/');
    let mut stream = std::net::TcpStream::connect(host_port)
        .map_err(|e| format!("Could not reach LS Code session bridge ({host_port}): {e}"))?;
    let _ = stream.set_read_timeout(wait);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let payload = body.unwrap_or(&[]);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n"
    );
    if !payload.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).map_err(|e| format!("Bridge write failed: {e}"))?;
    if !payload.is_empty() {
        stream.write_all(payload).map_err(|e| format!("Bridge body write failed: {e}"))?;
    }
    let _ = stream.flush();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| format!("Bridge read failed: {e}"))?;
    let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("Invalid HTTP response from LS Code session bridge.".to_string());
    };
    let hdr_str = String::from_utf8_lossy(&raw[..hdr_end]);
    let status: u16 = hdr_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(500);
    Ok((status, raw[hdr_end + 4..].to_vec()))
}

/// Fetches live tool definitions from the parent LS Code session bridge (blocking, for stdio MCP / CLI).
pub fn client_list_tools() -> Result<Vec<Value>, String> {
    let (status, bytes) = bridge_http_request("GET", "/tools", None, Some(Duration::from_secs(15)))?;
    if !(200..300).contains(&status) {
        return Err(format!("LS Code bridge returned HTTP {status}"));
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid bridge tools JSON: {e}"))?;
    Ok(body.get("tools").and_then(Value::as_array).cloned().unwrap_or_default())
}

/// How long the answer to a call is waited for: as long as it takes. Every tool has its own limit
/// (a command may run for ten minutes, a coding worker or a question to the user takes longer), the
/// user can stop the task, and when the session ends the connection ends with it. The ten minutes
/// there used to be here only threw away the results of work that was done.
const CALL_WAIT: Option<Duration> = None;

/// Executes one tool call against the parent LS Code session bridge, returning text and any
/// attached images (e.g. `view_image`, browser screenshots).
pub fn client_call_tool_rich(name: &str, arguments: &Value) -> Result<BridgeReply, String> {
    let payload = serde_json::to_vec(&json!({ "name": name, "arguments": arguments }))
        .map_err(|e| format!("Could not encode tool call JSON: {e}"))?;
    let (status, bytes) = bridge_http_request("POST", "/call", Some(&payload), CALL_WAIT)?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid bridge response JSON: {e}"))?;
    if !(200..300).contains(&status) {
        let err = body.get("content").or_else(|| body.get("error")).and_then(Value::as_str).unwrap_or("Bridge call failed");
        return Ok(BridgeReply::text(false, err.to_string()));
    }
    let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let content = body.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let images: Vec<BridgeImage> = body
        .get("images")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    Ok(BridgeReply { ok, content, images })
}

/// Executes one tool call against the parent LS Code session bridge (text-only convenience wrapper).
pub fn client_call_tool(name: &str, arguments: &Value) -> Result<(bool, String), String> {
    let r = client_call_tool_rich(name, arguments)?;
    Ok((r.ok, r.content))
}

fn parse_kv_value(raw: &str) -> Value {
    let t = raw.trim();
    if t == "true" {
        return Value::Bool(true);
    }
    if t == "false" {
        return Value::Bool(false);
    }
    if t == "null" {
        return Value::Null;
    }
    if (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']')) {
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            return v;
        }
    }
    if let Ok(n) = t.parse::<i64>() {
        return json!(n);
    }
    Value::String(raw.to_string())
}

/// Reads stdin JSON only when stdin is a disk file (`< args.json`) or a pipe with bytes already
/// available (e.g. `'{"a":1}' | lscode tool foo`). NEVER blocks waiting for EOF on an inherited
/// idle stdin pipe from a parent shell/CLI (such as `agy` -> `powershell` -> `lscode tool foo`),
/// which otherwise deadlocks zero-argument tool calls forever.
fn read_available_stdin() -> Option<String> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
        const FILE_TYPE_DISK: u32 = 0x0001;
        const FILE_TYPE_PIPE: u32 = 0x0003;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
            fn GetFileType(h_file: *mut c_void) -> u32;
            fn PeekNamedPipe(
                h_named_pipe: *mut c_void,
                lp_buffer: *mut c_void,
                n_buffer_size: u32,
                lp_bytes_read: *mut u32,
                lp_total_bytes_avail: *mut u32,
                lp_bytes_left_this_message: *mut u32,
            ) -> i32;
        }
        let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if h.is_null() || h == (-1isize) as *mut c_void {
            return None;
        }
        let kind = unsafe { GetFileType(h) };
        if kind == FILE_TYPE_DISK {
            let mut buf = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
            return Some(buf);
        }
        if kind == FILE_TYPE_PIPE {
            // Brief 15ms check lets an upstream pipe writer flush small JSON while guaranteeing an
            // open idle pipe (e.g. from `agy` / `powershell`) never blocks zero-arg tool calls.
            for attempt in 0..4 {
                let mut avail: u32 = 0;
                let ok = unsafe {
                    PeekNamedPipe(
                        h,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        &mut avail,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    // Pipe closed/broken (EOF with no bytes).
                    return None;
                }
                if avail > 0 {
                    let mut buf = String::new();
                    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
                    return Some(buf);
                }
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            return None;
        }
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = std::io::stdin().as_raw_fd();
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } == 0 && (st.st_mode & libc::S_IFMT) == libc::S_IFREG {
            let mut buf = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
            return Some(buf);
        }
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut pfd, 1, 15) };
        if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
            let mut buf = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
            return Some(buf);
        }
        None
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// CLI entrypoint for `lscode tool [list | <name> --arg k=v ... | --json <args>]`.
pub fn run_cli_tool(name: Option<&str>, json_arg: Option<&str>, json_file: Option<&Path>, kv_args: &[String]) -> i32 {
    let target = name.map(str::trim).unwrap_or("");
    if target.is_empty() || target.eq_ignore_ascii_case("list") {
        match client_list_tools() {
            Ok(tools) => {
                for t in &tools {
                    let n = t.get("name").and_then(Value::as_str).unwrap_or("");
                    let d = t.get("description").and_then(Value::as_str).unwrap_or("");
                    let first_line = d.lines().next().unwrap_or("");
                    println!("{n} — {}", crate::tools::clip(first_line, 140));
                }
                if tools.is_empty() {
                    println!("No tools advertised by the active LS Code session.");
                }
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
    } else {
        let mut args: Value = if let Some(path) = json_file {
            match std::fs::read_to_string(path).and_then(|s| serde_json::from_str(&s).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("Could not read JSON from {}: {e}", path.display());
                    return 1;
                }
            }
        } else if let Some(s) = json_arg {
            let raw = if s.trim() == "-" {
                let mut buf = String::new();
                if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf) {
                    eprintln!("Could not read JSON from stdin: {e}");
                    return 1;
                }
                buf
            } else {
                s.to_string()
            };
            match serde_json::from_str(if raw.trim().is_empty() { "{}" } else { &raw }) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("Invalid JSON arguments for `{target}`: {e} (tip: on Windows PowerShell use `--arg key=value` or pipe JSON to `--json -`)");
                    return 1;
                }
            }
        } else if !kv_args.is_empty() {
            json!({})
        } else if let Some(buf) = read_available_stdin() {
            if buf.trim().is_empty() {
                json!({})
            } else {
                match serde_json::from_str(buf.trim()) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("Invalid JSON from stdin for `{target}`: {e}");
                        return 1;
                    }
                }
            }
        } else {
            json!({})
        };

        if !kv_args.is_empty() {
            if !args.is_object() {
                args = json!({});
            }
            if let Some(map) = args.as_object_mut() {
                for pair in kv_args {
                    if let Some((k, v)) = pair.split_once('=') {
                        let key = k.trim();
                        if !key.is_empty() {
                            map.insert(key.to_string(), parse_kv_value(v));
                        }
                    } else {
                        eprintln!("Invalid --arg \"{pair}\": expected key=value.");
                        return 1;
                    }
                }
            }
        }

        match client_call_tool(target, &args) {
            Ok((ok, content)) => {
                if !content.is_empty() {
                    println!("{content}");
                }
                if ok { 0 } else { 1 }
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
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
    async fn bridge_enforces_bearer_auth_serves_tools_and_dispatches_calls() {
        for name in ["ask_user", "todo", "read_evidence", "delegate", "write_file"] {
            assert!(!is_read_only_tool(name, &Default::default(), &Default::default()), "{name} must wait for earlier calls");
        }
        let defs = vec![
            ToolDef {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({ "type": "object" }),
            },
            ToolDef {
                name: "server_exec".into(),
                description: "Run SSH command on saved server".into(),
                parameters: json!({ "type": "object", "properties": { "server": { "type": "string" }, "command": { "type": "string" } } }),
            },
            ToolDef {
                name: "mcp__github__list_issues".into(),
                description: "List GitHub issues".into(),
                parameters: json!({ "type": "object" }),
            },
        ];
        let mut mcp_ro = HashSet::new();
        mcp_ro.insert("mcp__github__list_issues".to_string());

        // Augmented mode filters out native read_file but keeps LS Code superpowers (server_exec + mcp__*).
        let aug = build_bridge_tools(&defs, false, &mcp_ro, &HashSet::new());
        assert_eq!(aug.len(), 2);
        assert!(aug.iter().any(|t| t.name == "server_exec" && !t.read_only && t.destructive));
        assert!(aug.iter().any(|t| t.name == "mcp__github__list_issues" && t.read_only && !t.destructive));

        // Full harness mode (Claude Code) keeps ALL tools including read_file.
        let full = build_bridge_tools(&defs, true, &mcp_ro, &HashSet::new());
        assert_eq!(full.len(), 3);

        let cancel = CancellationToken::new();
        let mut handle = start_bridge(aug, cancel.clone()).await.unwrap();
        let url = handle.url.clone();
        let tok = handle.token.clone();

        // Spawn mock engine responder.
        let responder = tokio::spawn(async move {
            if let Some(call) = handle.calls_rx.recv().await {
                let srv = call.arguments.get("server").and_then(Value::as_str).unwrap_or("");
                let cmd = call.arguments.get("command").and_then(Value::as_str).unwrap_or("");
                let _ = call.reply.send(BridgeReply::text(true, format!("[{srv}] ran `{cmd}` -> up 42 days")));
            }
            handle
        });

        let img = BridgeImage::from_data_url("data:image/png;base64,iVBORw0KGgo=").expect("valid data url");
        assert_eq!(img.mime_type, "image/png");
        assert_eq!(img.data, "iVBORw0KGgo=");
        assert!(BridgeImage::from_data_url("https://example.com/a.png").is_none());

        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        // 1. Missing/wrong token is strictly 401.
        let unauth = client.get(format!("{url}/tools")).send().await.unwrap();
        assert_eq!(unauth.status().as_u16(), 401);
        let wrong = client.get(format!("{url}/tools")).bearer_auth("wrong-token").send().await.unwrap();
        assert_eq!(wrong.status().as_u16(), 401);

        // 2. Valid token returns tool catalog with MCP annotations.
        let tools_res: Value = client.get(format!("{url}/tools")).bearer_auth(&tok).send().await.unwrap().json().await.unwrap();
        let arr = tools_res["tools"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[1]["annotations"]["readOnlyHint"], true);

        // 3. Valid /call executes against parent engine and returns live result.
        let call_res: Value = client
            .post(format!("{url}/call"))
            .bearer_auth(&tok)
            .json(&json!({ "name": "server_exec", "arguments": { "server": "prod", "command": "uptime" } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(call_res["ok"], true);
        assert_eq!(call_res["content"], "[prod] ran `uptime` -> up 42 days");

        cancel.cancel();
        let _ = responder.await;
    }

    #[test]
    fn a_call_is_waited_for_for_as_long_as_its_session_is_there() {
        use std::io::{Read, Write};
        // A session that is silent for a while before it answers, twice, and then ends in the middle of a call.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let session = std::thread::spawn(move || {
            for answers in [true, true, false] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0u8; 4096]);
                std::thread::sleep(Duration::from_millis(600));
                if answers {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone");
                }
            }
        });
        let ask = |wait| http_request(&url, "token", "POST", "/call", Some(b"{}"), wait);
        assert!(ask(Some(Duration::from_millis(200))).is_err(), "a limit is kept where there is one");
        assert_eq!(CALL_WAIT, None);
        assert_eq!(ask(CALL_WAIT), Ok((200, b"done".to_vec())));
        let began = std::time::Instant::now();
        assert!(ask(CALL_WAIT).is_err());
        assert!(began.elapsed() < Duration::from_secs(5), "a session that is gone is not waited for: {:?}", began.elapsed());
        session.join().unwrap();
    }

    #[test]
    fn subscription_context_exposes_saved_servers_dbs_memory_without_leaking_secrets() {
        let root = std::env::temp_dir().join(format!("lscode-subctx-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let _guard = HomeGuard;

        // Write a saved SSH server with private host/user and a saved DB.
        std::fs::write(
            home.join("servers.json"),
            serde_json::to_string_pretty(&json!({
                "servers": {
                    "prod-api": {
                        "host": "10.99.88.77",
                        "port": 2222,
                        "user": "secretadmin",
                        "policy": "ask",
                        "note": "Production API box"
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.join("databases.json"),
            serde_json::to_string_pretty(&json!({
                "dbs": {
                    "billing-pg": {
                        "kind": "postgres",
                        "note": "Billing ledger",
                        "read_only": true
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let _ = crate::memory::add(crate::memory::Scope::Project, &proj, "Always run cargo test --locked before tagging.");

        let ctx = build_subscription_context(&SubscriptionContextInput {
            kind: SubKind::Antigravity,
            cwd: &proj,
            mode: PermissionMode::AutoEdit,
            full_harness: false,
            native_mcp: false,
            short_replies: true,
            tool_names: &["server_exec".into(), "db_query".into(), "remember".into()],
            mcp_summary: &["firecrawl (39 tools)".into()],
            plugin_summary: &["sec-guard (1 tool)".into()],
            skills_summary: &[("release-flow".into(), "Ship releases safely".into())],
            project_instructions: Some("Never modify migrations in place."),
            memory_text: None,
            has_outbound_channels: true,
            is_robot: false,
        });

        assert!(ctx.contains("prod-api"), "must list saved server nickname: {ctx}");
        assert!(ctx.contains("Production API box"), "{ctx}");
        assert!(!ctx.contains("10.99.88.77"), "must NEVER leak server host IP: {ctx}");
        assert!(!ctx.contains("secretadmin"), "must NEVER leak server SSH username: {ctx}");
        assert!(ctx.contains("billing-pg"), "must list saved database nickname: {ctx}");
        assert!(ctx.contains("firecrawl (39 tools)"), "{ctx}");
        assert!(ctx.contains("sec-guard (1 tool)"), "{ctx}");
        assert!(ctx.contains("Always run cargo test --locked"), "{ctx}");
        assert!(ctx.contains("Never modify migrations in place."), "{ctx}");
        assert!(ctx.contains("lscode tool <name> --arg key=value"), "{ctx}");
        assert!(ctx.contains("Short replies mode is ON"), "{ctx}");
        assert!(ctx.contains("ask_user") && ctx.contains("Full access"), "must document Full access autonomy and ask_user popup: {ctx}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stdin_helper_child_probe() {
        if std::env::var_os("LSCODE_TEST_STDIN_PROBE").is_none() {
            return;
        }
        match read_available_stdin() {
            Some(s) => print!("SOME:{s}"),
            None => print!("NONE"),
        }
    }

    #[test]
    fn zero_arg_cli_tool_never_hangs_on_inherited_open_stdin_pipe() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let exe = std::env::current_exe().expect("test binary path");
        // 1. Open idle stdin pipe (kept alive by parent, never written/closed — exact replica of agy -> powershell -> lscode tool):
        let started = std::time::Instant::now();
        let mut child = Command::new(&exe)
            .args(["--exact", "sub_bridge::tests::stdin_helper_child_probe", "--nocapture"])
            .env("LSCODE_TEST_STDIN_PROBE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn probe");
        let _keep_stdin_open = child.stdin.take().unwrap();
        let status = loop {
            if let Some(st) = child.try_wait().unwrap() {
                break st;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "read_available_stdin deadlocked on open idle pipe!"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success());
        let mut out = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut out).unwrap();
        assert!(out.contains("NONE"), "expected NONE on idle pipe, got: {out:?}");
        drop(_keep_stdin_open);

        // 2. Piped JSON payload still reads cleanly without `--json -`:
        let mut child2 = Command::new(&exe)
            .args(["--exact", "sub_bridge::tests::stdin_helper_child_probe", "--nocapture"])
            .env("LSCODE_TEST_STDIN_PROBE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn piped probe");
        {
            let mut stdin = child2.stdin.take().unwrap();
            stdin.write_all(br#"{"ping":1}"#).unwrap();
        }
        let out2 = child2.wait_with_output().unwrap();
        assert!(out2.status.success());
        let stdout2 = String::from_utf8_lossy(&out2.stdout);
        assert!(stdout2.contains(r#"SOME:{"ping":1}"#), "expected piped JSON, got: {stdout2:?}");
    }
}
