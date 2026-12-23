//! Bidirectional MCP server mode (`lscode mcp-serve`).
//!
//! Exposes LS Code's own brain — cross-session BM25 episodic memory, 3-tier persistent memory
//! (`project`, `personal`, and `USER.md`), skills library with usage stats, structural code
//! symbol outlines, and cross-session analytics — over the standard Model Context Protocol (MCP)
//! stdio JSON-RPC 2.0 transport so external clients (Claude Desktop, Cursor, Windsurf, Zed,
//! Antigravity, Codex, OpenCode, etc.) can connect directly to LS Code.
//!
//! Standard output belongs strictly to JSON-RPC messages (one JSON object per line).

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};

use crate::settings::Settings;
use crate::sub_bridge::MAX_CONCURRENT_READS;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

fn normalize_cwd(cwd: &Path) -> std::path::PathBuf {
    let abs = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(cwd)).unwrap_or_else(|_| cwd.to_path_buf())
    };
    crate::tools::canonical_or_ancestor(&abs)
}

/// Runs the MCP stdio server loop. When `prefer_bridge` is true (or `LSCODE_BRIDGE_URL` +
/// `LSCODE_BRIDGE_TOKEN` are set in the environment), `tools/list` and `tools/call` dynamically
/// proxy to the active parent LS Code session's live `SubscriptionBridge` (exposing saved SSH
/// servers, databases, browser, channels, MCP servers, plugins, interactive Ask prompts, etc.),
/// falling back cleanly to standalone LS Code tools when no parent bridge is active.
pub async fn run_with_bridge(cwd: &Path, _prefer_bridge: bool) -> anyhow::Result<()> {
    // Even an explicit --bridge falls back to the standalone tools without a live session.
    serve(cwd, crate::sub_bridge::has_live_bridge(), BufReader::new(tokio::io::stdin()), std::io::stdout()).await
}

/// The names of the tools in a `tools/list` answer that say they only read.
fn reading_tools(answer: &Value) -> HashSet<String> {
    let tools = answer["result"]["tools"].as_array().map(Vec::as_slice).unwrap_or_default();
    tools.iter().filter(|t| t["annotations"]["readOnlyHint"] == true).filter_map(|t| t["name"].as_str().map(str::to_string)).collect()
}

/// Answers requests from `input` on `output`, one JSON object per line.
///
/// A client such as Claude Code sends the calls of one reply that only read all together, and waits
/// for the answers. With a live session behind it, each of those is handed on as it comes and
/// answered when it is done, so they run side by side there. (They used to be handed on one after
/// the other: five lookups of a second each took five seconds, and four research subagents worked
/// one at a time.) A call that may change something is still handed on alone, in the order it came.
async fn serve(cwd: &Path, live_bridge: bool, input: impl AsyncBufRead + Unpin, output: impl Write + Send + 'static) -> anyhow::Result<()> {
    let root = Arc::new(normalize_cwd(cwd));
    let out = Arc::new(Mutex::new(std::io::BufWriter::new(output)));
    let say = |out: &Mutex<std::io::BufWriter<_>>, msg: &Value| {
        let mut w = out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(w, "{msg}");
        let _ = w.flush();
    };
    // Known once the client has asked for the list, which it does before it calls anything.
    let mut reading = HashSet::new();
    let mut under_way = tokio::task::JoinSet::new();

    let mut lines = input.lines();
    while let Ok(Some(raw)) = lines.next_line().await {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                say(&out, &err);
                continue;
            }
        };
        if live_bridge && req["method"] == "tools/call" && req.get("id").is_some() {
            if req["params"]["name"].as_str().is_some_and(|n| reading.contains(n)) {
                // Reuse blocking workers. If full, wait for whichever call finishes first.
                if under_way.len() >= MAX_CONCURRENT_READS {
                    under_way.join_next().await.transpose()?;
                }
                let (out, root) = (out.clone(), root.clone());
                under_way.spawn_blocking(move || {
                    if let Some(resp) = handle_request_inner(&req, &root, true) {
                        say(&out, &resp);
                    }
                });
                continue;
            }
            // Starting a worker doesn't imply its HTTP request has arrived. Keep changes
            // and prompts behind *all* prior reads, even when the client pipelines them.
            while let Some(done) = under_way.join_next().await {
                done?;
            }
        }
        let list = req["method"] == "tools/list";
        let response = if live_bridge && (list || req["method"] == "tools/call") {
            let root = root.clone();
            tokio::task::spawn_blocking(move || handle_request_inner(&req, &root, true)).await?
        } else {
            handle_request_inner(&req, &root, live_bridge)
        };
        if let Some(resp) = response {
            if list {
                reading = reading_tools(&resp);
            }
            say(&out, &resp);
        }
    }
    // The client has nothing more to ask; what it did ask is still answered.
    while let Some(done) = under_way.join_next().await {
        done?;
    }
    Ok(())
}

/// Handles a single JSON-RPC 2.0 MCP message (standalone mode). Returns `None` for notifications.
#[cfg(test)]
pub fn handle_request(req: &Value, cwd: &Path) -> Option<Value> {
    handle_request_inner(req, &normalize_cwd(cwd), false)
}

fn handle_request_inner(req: &Value, cwd: &Path, live_bridge: bool) -> Option<Value> {
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req.get("id");

    // Notifications omit `id` and expect no reply.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap().clone();
    let params = &req["params"];

    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
            let chosen = SUPPORTED_VERSIONS.iter().copied().find(|v| *v == asked).unwrap_or(PROTOCOL_VERSION);
            Some(ok_reply(
                id,
                json!({
                    "protocolVersion": chosen,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "lscode",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => Some(ok_reply(id, json!({}))),
        "tools/list" => {
            if live_bridge {
                for attempt in 0..2 {
                    match crate::sub_bridge::client_list_tools() {
                        Ok(tools) => return Some(ok_reply(id, json!({ "tools": tools }))),
                        Err(e) if attempt == 1 => {
                            return Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32000, "message": format!("LS Code live bridge tools/list failed: {e}") }
                            }));
                        }
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
                    }
                }
            }
            Some(ok_reply(id, json!({ "tools": tool_definitions() })))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            let reply = if live_bridge {
                match crate::sub_bridge::client_call_tool_rich(name, args) {
                    Ok(r) => r,
                    Err(e) => crate::sub_bridge::BridgeReply::text(false, e),
                }
            } else {
                let (ok, text) = call_tool(name, args, cwd);
                crate::sub_bridge::BridgeReply::text(ok, text)
            };
            let mut content = vec![json!({ "type": "text", "text": reply.content })];
            for img in reply.images {
                content.push(json!({
                    "type": "image",
                    "data": img.data,
                    "mimeType": img.mime_type
                }));
            }
            Some(ok_reply(
                id,
                json!({
                    "content": content,
                    "isError": !reply.ok
                }),
            ))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        })),
    }
}

fn ok_reply(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "lscode_session_search",
            "description": "Indexed BM25+ search across all past LS Code conversations (supports \"exact phrase\", -exclude, file:, role:, project:, model:, days:, secret-redacted), or read a match-anchored excerpt of one past session by session_id.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords, phrases, or filter tokens to search for across past sessions." },
                    "session_id": { "type": "string", "description": "Optional session ID from a previous search hit to read its conversation excerpt." },
                    "around_query": { "type": "string", "description": "Optional keywords to center the session_id excerpt around matching turns." },
                    "role": { "type": "string", "enum": ["user", "assistant", "tool"] },
                    "file": { "type": "string", "description": "Filter sessions that touched a file path substring." },
                    "project_only": { "type": "boolean" },
                    "max_age_days": { "type": "integer" },
                    "limit": { "type": "integer", "description": "Maximum search results (default 6, max 20)." }
                }
            }
        },
        {
            "name": "lscode_memory",
            "description": "Read, BM25-search, add, update, reindex, or forget persistent facts across LS Code's 3-tier memory: `project` (current repo), `personal` (global facts), and `user` (USER.md user profile: role, stack, preferences).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "search", "add", "update", "forget", "stats", "reindex"], "description": "Action to perform (default: list)." },
                    "scope": { "type": "string", "enum": ["project", "personal", "user"], "description": "Memory tier (default: project; omit on search to query all 3 tiers)." },
                    "fact": { "type": "string", "description": "Fact text to add, update to, or match when forgetting." },
                    "old_fact": { "type": "string", "description": "Existing fact snippet to replace when action=update." },
                    "query": { "type": "string", "description": "BM25 search query when action=search." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional tags when adding/updating." },
                    "tag": { "type": "string", "description": "Optional tag filter when action=search." },
                    "importance": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Optional priority 1..5 (default 3)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Max results for action=search." }
                }
            }
        },
        {
            "name": "lscode_skills",
            "description": "List, load, audit, consolidate, prune, inspect proposals/snapshots, or rollback LS Code procedural skills.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "load", "audit", "consolidate", "prune_stale", "proposals", "approve_proposal", "dismiss_proposal", "snapshots", "rollback"], "description": "Action (default: list)." },
                    "name": { "type": "string", "description": "Skill name (for load, consolidate keep, snapshots filter, or rollback)." },
                    "merge": { "type": "string", "description": "Duplicate skill slug to merge when action=consolidate." },
                    "proposal_id": { "type": "string", "description": "Proposal ID for approve_proposal or dismiss_proposal." },
                    "snapshot_id": { "type": "string", "description": "Optional snapshot ID for rollback (defaults to latest)." }
                }
            }
        },
        {
            "name": "lscode_lsp_outline",
            "description": "Extract structural code symbols (functions, structs, classes, interfaces, methods) from a file or search symbols across the workspace.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative or absolute path to outline symbols for." },
                    "query": { "type": "string", "description": "Symbol name substring to search across workspace files." }
                }
            }
        },
        {
            "name": "lscode_usage_stats",
            "description": "Return cross-session LS Code usage analytics: sessions, turns, input/output/cached tokens, cache hit rate, estimated cost, and top models.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "days": { "type": "integer", "description": "Optional lookback window in days (omit for all-time stats)." }
                }
            }
        },
        {
            "name": "lscode_repo_map",
            "description": "Fast architectural overview of the workspace: build/test manifests, directory layout, and top structural symbols per key source file.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional relative subfolder." },
                    "max_files": { "type": "integer", "minimum": 5, "maximum": 120, "default": 45 },
                    "cursor": { "type":"string", "description":"Continue the same query at the returned cursor." },
                    "query": { "type":"string", "description":"Prioritize this symbol, path or import." },
                    "edited": { "type":"array", "items":{"type":"string"}, "description":"Relative paths to prioritize with their importers." }
                }
            }
        },
        {
            "name": "lscode_server_list",
            "description": "List the user's saved SSH server nicknames and notes from LS Code's server vault (never exposes hostnames, usernames, passwords, or keys).",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "lscode_db_list",
            "description": "List the user's saved database nicknames, engines, read-only status, and notes from LS Code's database vault (never exposes credentials).",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "lscode_workflows",
            "description": "List configured LS Code webhook and cron workflows along with their status and next scheduled run times.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn call_tool(name: &str, args: &Value, cwd: &Path) -> (bool, String) {
    match name {
        "lscode_session_search" => {
            if let Some(sid) = args.get("session_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let around = args.get("around_query").or_else(|| args.get("query")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                return match crate::history::read_session_excerpt_around(sid, around, 10_000) {
                    Ok(txt) => (true, txt),
                    Err(e) => (false, e),
                };
            }
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            let role = args.get("role").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let file = args.get("file").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            if query.is_empty() && role.is_none() && file.is_none() {
                return (false, "Pass `query` (keywords) or `session_id`.".to_string());
            }
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(6).clamp(1, 20) as usize;
            let project_only = args.get("project_only").and_then(Value::as_bool).unwrap_or(false);
            let max_age = args.get("max_age_days").and_then(Value::as_u64);
            let mut parsed = crate::history::parse_session_query(query, project_only.then_some(cwd), limit, max_age);
            if parsed.role_filter.is_none() { parsed.role_filter = role; }
            if parsed.file_filter.is_none() { parsed.file_filter = file; }
            let hits = crate::history::search_sessions_advanced(&crate::history::sessions_dir(), &parsed);
            let mem_hits = if query.is_empty() { Vec::new() } else { crate::memory::search_ranked(cwd, query, None, None, 4) };
            if hits.is_empty() && mem_hits.is_empty() {
                return (true, format!("No saved LS Code sessions or memories matched \"{query}\"."));
            }
            let mut out = if hits.is_empty() {
                format!("No saved LS Code sessions matched \"{query}\".\n")
            } else {
                let mut s = format!("Found {} matching LS Code session{}:\n", hits.len(), if hits.len() == 1 { "" } else { "s" });
                for (i, h) in hits.iter().enumerate() {
                    s.push_str(&format!("\n{}. {} [id: {}] (score {:.2}, {})\n   Folder: {}\n", i + 1, h.title, h.id, h.score, crate::history::ago(h.updated), h.cwd));
                    for sn in &h.snippets {
                        s.push_str(&format!("   › {sn}\n"));
                    }
                }
                s
            };
            if !mem_hits.is_empty() {
                out.push_str("\nRelevant persistent memories (BM25):\n");
                out.push_str(&crate::memory::format_hits(&mem_hits));
                out.push('\n');
            }
            let (clean, _) = crate::secrets::redact(&out);
            (true, clean)
        }
        "lscode_memory" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("list").trim().to_ascii_lowercase();
            let explicit_scope = args.get("scope").and_then(Value::as_str).and_then(crate::memory::Scope::parse_opt);
            let scope = explicit_scope.unwrap_or(crate::memory::Scope::Project);
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let importance = args.get("importance").and_then(Value::as_u64).map(|v| v.clamp(1, 5) as u8);
            match action.as_str() {
                "list" => (true, crate::secrets::redact(&crate::memory::format_all(cwd)).0),
                "stats" | "reindex" => {
                    let st = if action == "reindex" {
                        crate::memory::reindex_all(cwd).unwrap_or_else(|_| crate::memory::stats(cwd))
                    } else {
                        crate::memory::stats(cwd)
                    };
                    let top = if st.top_tags.is_empty() {
                        "none".to_string()
                    } else {
                        st.top_tags.iter().map(|(t, c)| format!("#{t} ({c})")).collect::<Vec<_>>().join(", ")
                    };
                    (
                        true,
                        format!(
                            "Memory index: {} total facts ({} project, {} personal, {} user) · {} indexed terms · {} tagged · top tags: {}",
                            st.total_facts, st.project_count, st.personal_count, st.user_count, st.indexed_terms, st.tagged_facts, top
                        ),
                    )
                }
                "search" => {
                    let q = args.get("query").or_else(|| args.get("fact")).and_then(Value::as_str).unwrap_or("").trim();
                    let tag_filter = args.get("tag").and_then(Value::as_str);
                    if q.is_empty() && tag_filter.is_none() {
                        return (false, "Pass `query` or `tag` to search memory.".to_string());
                    }
                    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10).clamp(1, 50) as usize;
                    let hits = crate::memory::search_ranked(cwd, q, explicit_scope, tag_filter, limit);
                    if hits.is_empty() {
                        (true, format!("No remembered facts matched \"{q}\"."))
                    } else {
                        (true, crate::secrets::redact(&crate::memory::format_hits(&hits)).0)
                    }
                }
                "add" => {
                    let fact = args.get("fact").and_then(Value::as_str).unwrap_or("").trim();
                    match crate::memory::add_with_meta(scope, cwd, fact, &tags, importance) {
                        Ok(true) => (true, format!("Saved to {} memory: {fact}", scope.label())),
                        Ok(false) => (true, "That fact is already remembered.".to_string()),
                        Err(e) => (false, e),
                    }
                }
                "update" | "replace" => {
                    let old_f = args.get("old_fact").and_then(Value::as_str).unwrap_or("").trim();
                    let new_f = args.get("fact").and_then(Value::as_str).unwrap_or("").trim();
                    match crate::memory::replace_with_meta(scope, cwd, old_f, new_f, &tags, importance) {
                        Ok(msg) => (true, msg),
                        Err(e) => (false, e),
                    }
                }
                "forget" | "delete" | "remove" => {
                    let needle = args.get("fact").or_else(|| args.get("query")).and_then(Value::as_str).unwrap_or("").trim();
                    match crate::memory::forget_matching(scope, cwd, needle) {
                        Ok(gone) => (true, format!("Forgotten from {} memory: {gone}", scope.label())),
                        Err(e) => (false, e),
                    }
                }
                other => (false, format!("Unknown memory action \"{other}\". Use list, search, add, update, forget, stats, or reindex.")),
            }
        }
        "lscode_skills" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("list").trim().to_ascii_lowercase();
            let settings = Settings::load();
            let list = crate::skills::discover(cwd, &settings);
            match action.as_str() {
                "list" => {
                    let counts = crate::skills::usage_counts();
                    let mut lines = vec![format!("LS Code skills ({}):", list.len())];
                    for k in &list {
                        let used = counts.get(&k.name.to_ascii_lowercase()).copied().unwrap_or(0);
                        let u = if used > 0 { format!(" · used {used}x") } else { String::new() };
                        lines.push(format!("- {} ({}{u}): {}", k.name, k.origin, k.description));
                    }
                    (true, lines.join("\n"))
                }
                "load" => {
                    let name = args.get("name").and_then(Value::as_str).unwrap_or("").trim();
                    if name.is_empty() {
                        return (false, "Pass `name` of the skill to load.".to_string());
                    }
                    match crate::skills::load(&list, name) {
                        Ok(body) => {
                            crate::skills::record_use(name);
                            (true, body)
                        }
                        Err(e) => (false, e),
                    }
                }
                "audit" => {
                    let rep = crate::skills::audit_skills(cwd);
                    (true, rep.format_report())
                }
                "consolidate" => {
                    let keep = args.get("name").and_then(Value::as_str).unwrap_or("");
                    let merge = args.get("merge").and_then(Value::as_str).unwrap_or("");
                    match crate::skills::consolidate_skills(cwd, keep, merge) {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    }
                }
                "prune_stale" => match crate::skills::prune_orphan_stats(cwd) {
                    Ok(n) => (true, format!("Pruned {n} orphaned skill telemetry entries.")),
                    Err(e) => (false, e),
                },
                "proposals" => {
                    let props = crate::skills::list_proposals(false);
                    if props.is_empty() {
                        (true, "No pending skill proposals.".to_string())
                    } else {
                        let out = props.iter().map(|p| format!("- [{}] {:?} `{}`: {} — {}", p.id, p.kind, p.skill_name, p.title, p.reason)).collect::<Vec<_>>().join("\n");
                        (true, out)
                    }
                }
                "approve_proposal" => {
                    let pid = args.get("proposal_id").and_then(Value::as_str).unwrap_or("");
                    match crate::skills::approve_proposal(cwd, pid) {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    }
                }
                "dismiss_proposal" => {
                    let pid = args.get("proposal_id").and_then(Value::as_str).unwrap_or("");
                    match crate::skills::dismiss_proposal(pid) {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    }
                }
                "snapshots" => {
                    let filter = args.get("name").and_then(Value::as_str);
                    let snaps = crate::skills::list_snapshots(filter);
                    if snaps.is_empty() {
                        (true, "No skill snapshots found.".to_string())
                    } else {
                        let out = snaps.iter().take(25).map(|s| format!("- [{}] `{}` ({}, {} bytes, op={})", s.id, s.skill_name, s.scope, s.bytes, s.op)).collect::<Vec<_>>().join("\n");
                        (true, out)
                    }
                }
                "rollback" => {
                    let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                    let snap = args.get("snapshot_id").and_then(Value::as_str);
                    match crate::skills::rollback_skill(cwd, name, snap) {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    }
                }
                other => (false, format!("Unknown skills action \"{other}\". Use list, load, audit, consolidate, prune_stale, proposals, approve_proposal, dismiss_proposal, snapshots, or rollback.")),
            }
        }
        "lscode_lsp_outline" => {
            if let Some(ps) = args.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let file = crate::tools::resolve(cwd, ps);
                if !crate::tools::inside(cwd, &file) {
                    return (false, format!("Path \"{ps}\" is outside the workspace root."));
                }
                return match crate::lsp::extract_structural_symbols(&file) {
                    Ok(syms) if !syms.is_empty() => {
                        let mut out = format!("Symbols in {} ({}):\n", crate::tools::display_path(cwd, &file), syms.len());
                        for s in syms.iter().take(120) {
                            out.push_str(&format!("- L{} [{}] {}\n", s.line, s.kind, s.name));
                        }
                        (true, out)
                    }
                    Ok(_) => (true, format!("No symbols found in {}.", crate::tools::display_path(cwd, &file))),
                    Err(e) => (false, e),
                };
            }
            if let Some(q) = args.get("query").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let hits = crate::lsp::search_workspace_symbols_fallback(cwd, q, 40);
                if hits.is_empty() {
                    return (true, format!("No workspace symbols matched \"{q}\"."));
                }
                let mut out = format!("Workspace symbols matching \"{q}\" ({}):\n", hits.len());
                for line in hits {
                    out.push_str(&format!("- {line}\n"));
                }
                return (true, out);
            }
            (false, "Pass `path` to outline a file or `query` to search workspace symbols.".to_string())
        }
        "lscode_usage_stats" => {
            let days = args.get("days").and_then(Value::as_u64).filter(|&d| d > 0);
            let stats = crate::history::compute_stats(days);
            (true, stats.format_report(days))
        }
        "lscode_repo_map" => {
            let out = crate::tools::repo_map_standalone(cwd, args);
            (out.ok, out.content)
        }
        "lscode_server_list" => {
            let vault = crate::servers::Vault::load();
            if vault.servers.is_empty() {
                (true, "No saved SSH servers in LS Code yet.".to_string())
            } else {
                (true, format!("Saved SSH servers (connect via `server_exec` inside LS Code):\n{}", crate::servers::list_for_model(&vault)))
            }
        }
        "lscode_db_list" => {
            let vault = crate::dbs::Vault::load();
            if vault.dbs.is_empty() {
                (true, "No saved databases in LS Code yet.".to_string())
            } else {
                (true, format!("Saved databases (query via `db_query` inside LS Code):\n{}", crate::dbs::list_for_model(&vault)))
            }
        }
        "lscode_workflows" => {
            let v = crate::workflows::view(cwd);
            let list = v.get("workflows").and_then(Value::as_array).cloned().unwrap_or_default();
            if list.is_empty() {
                (true, "No LS Code workflows configured yet.".to_string())
            } else {
                let mut out = format!("Configured LS Code workflows ({}):\n", list.len());
                for w in list {
                    let slug = w.get("slug").and_then(Value::as_str).unwrap_or("");
                    let name = w.get("name").and_then(Value::as_str).unwrap_or(slug);
                    let enabled = w.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                    let src = w.get("source").and_then(Value::as_str).unwrap_or("custom");
                    let sched = w.get("schedule_label").and_then(Value::as_str).unwrap_or("webhook-only");
                    out.push_str(&format!("- `{slug}` ({name}) — {} · {src} · {sched}\n", if enabled { "enabled" } else { "disabled" }));
                }
                (true, out)
            }
        }
        other => (false, format!("Unknown LS Code MCP tool \"{other}\".")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live session is named in the program's environment, which all tests share: one at a time.
    static LIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// What `serve` wrote.
    #[derive(Clone, Default)]
    struct Said(Arc<Mutex<Vec<u8>>>);
    impl Write for Said {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Said {
        /// Every line has to be one whole answer, however many were written at once: its id and its words.
        fn answers(&self) -> Vec<(Value, String)> {
            let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
            text.lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap_or_else(|e| panic!("{e}: {l}")))
                .map(|v| (v["id"].clone(), v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()))
                .collect()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn calls_that_only_read_are_handed_on_together_and_the_others_one_by_one() {
        use crate::sub_bridge::{BridgeCall, BridgeReply};
        use std::time::Duration;
        let _alone = LIVE.lock().await;
        let tools = ["web_search", "web_fetch", "task", "read_file", "server_exec", "db_query"].map(|name| crate::api::ToolDef { name: name.into(), description: name.into(), parameters: json!({ "type": "object" }) });
        let tools = crate::sub_bridge::build_bridge_tools(&tools, true, &Default::default(), &Default::default());
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut bridge = crate::sub_bridge::start_bridge(tools, cancel.clone()).await.unwrap();
        let (url, token) = (bridge.url.clone(), bridge.token.clone());

        // The session behind it. It answers a call that only reads when all three have come, the last one
        // first; if they do not come, it says so. One that may change something it answers after a moment,
        // in which the next one must not come.
        let session = tokio::spawn(async move {
            let (mut held, mut changing, mut too_early) = (Vec::<BridgeCall>::new(), Vec::new(), Vec::new());
            loop {
                let next = match tokio::time::timeout(Duration::from_secs(if held.is_empty() { 60 } else { 5 }), bridge.calls_rx.recv()).await {
                    Ok(next) => next,
                    Err(_) => {
                        held.drain(..).for_each(|c| drop(c.reply.send(BridgeReply::text(false, "alone".into()))));
                        continue;
                    }
                };
                let Some(call) = next else { break };
                let n = call.arguments["n"].as_u64().unwrap();
                if call.name == "read_file" {
                    // A whole window of unanswered reads must hold up both the next window
                    // and the write behind it. Neither batch waits for the client to read stdout.
                    held.push(call);
                    if held.len() == MAX_CONCURRENT_READS {
                        if let Ok(Some(next)) = tokio::time::timeout(Duration::from_millis(150), bridge.calls_rx.recv()).await {
                            too_early.push(next.arguments["n"].clone());
                        }
                        for call in held.drain(..) {
                            let _ = call.reply.send(BridgeReply::text(true, format!("read {}", call.arguments["n"])));
                        }
                    }
                } else if matches!(call.name.as_str(), "web_search" | "web_fetch" | "task") {
                    held.push(call);
                    if held.len() == 3 {
                        held.sort_by_key(|c| std::cmp::Reverse(c.arguments["n"].as_u64()));
                        for call in held.drain(..) {
                            let words = format!("read {}", call.arguments["n"]);
                            let _ = call.reply.send(BridgeReply::text(true, words));
                            tokio::time::sleep(Duration::from_millis(40)).await;
                        }
                    }
                } else {
                    changing.push(n);
                    if let Ok(Some(next)) = tokio::time::timeout(Duration::from_millis(150), bridge.calls_rx.recv()).await {
                        too_early.push(next.arguments["n"].clone());
                    }
                    let _ = call.reply.send(BridgeReply::text(true, format!("changed {n}")));
                }
            }
            (changing, too_early)
        });

        use tokio::io::AsyncWriteExt;
        let (mut ask, asked) = tokio::io::duplex(8192);
        let said = Said::default();
        let served = tokio::spawn({
            let said = said.clone();
            async move {
                unsafe {
                    std::env::set_var(crate::sub_bridge::ENV_BRIDGE_URL, &url);
                    std::env::set_var(crate::sub_bridge::ENV_BRIDGE_TOKEN, &token);
                }
                let done = serve(&std::env::temp_dir(), true, BufReader::new(asked), said).await;
                unsafe {
                    std::env::remove_var(crate::sub_bridge::ENV_BRIDGE_URL);
                    std::env::remove_var(crate::sub_bridge::ENV_BRIDGE_TOKEN);
                }
                done
            }
        });
        let call = |n: u64, name: &str| format!("{}\n", json!({ "jsonrpc": "2.0", "id": n, "method": "tools/call", "params": { "name": name, "arguments": { "n": n } } }));
        let list = format!("{}\n", json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" }));
        ask.write_all([list, call(1, "web_search"), call(2, "web_fetch"), call(3, "task"), "not json\n".into()].concat().as_bytes()).await.unwrap();
        // The rest is asked for when these are answered, as Claude Code does.
        for _ in 0..2000 {
            if said.answers().len() == 5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let first = said.answers();
        let burst = 2 * MAX_CONCURRENT_READS;
        let mut pipelined: String = (0..burst).map(|n| call(7 + n as u64, "read_file")).collect();
        pipelined.push_str(&[call(4, "server_exec"), call(5, "db_query"), call(6, "server_exec")].concat());
        ask.write_all(pipelined.as_bytes()).await.unwrap();
        drop(ask);
        served.await.unwrap().unwrap();
        cancel.cancel();
        let (changing, too_early) = session.await.unwrap();

        let words: Vec<&str> = first.iter().map(|(_, words)| words.as_str()).filter(|w| !w.is_empty()).collect();
        assert_eq!(words, ["read 3", "read 2", "read 1"], "all three were under way at once, and each was answered when it was done: {first:?}");
        for (id, words) in first.iter().filter(|(_, w)| !w.is_empty()) {
            assert_eq!(words, &format!("read {id}"), "the answer to another call");
        }
        assert!(first.iter().any(|(id, _)| *id == json!(0)) && first.iter().any(|(id, _)| id.is_null()), "the list, and the line that was not JSON: {first:?}");

        let all = said.answers();
        let (reads, then) = all[5..].split_at(burst);
        let mut ids: Vec<_> = reads.iter().map(|(id, words)| {
            assert_eq!(words, &format!("read {id}"));
            id.as_u64().unwrap()
        }).collect();
        ids.sort_unstable();
        assert_eq!(ids, (7..7 + burst as u64).collect::<Vec<_>>());
        assert_eq!(then, [(json!(4), "changed 4".into()), (json!(5), "changed 5".into()), (json!(6), "changed 6".into())]);
        assert_eq!(changing, [4, 5, 6]);
        assert!(too_early.is_empty(), "handed on before the one before it was done: {too_early:?}");
    }
    #[test]
    fn mcp_serve_handles_initialize_list_memory_outline_and_stats() {
        let tmp = std::env::temp_dir().join(format!("lscode-mcp-serve-{}", uuid::Uuid::new_v4().simple()));
        let home = tmp.join("home");
        let proj = tmp.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("lib.rs"), "pub struct Engine {}\npub fn run_server() {}\n").unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        // 1. initialize
        let init = handle_request(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }), &proj).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "lscode");
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);

        // 2. notification yields None
        assert!(handle_request(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), &proj).is_none());

        // 3. tools/list exposes all 9 standalone tools with MCP annotations
        let list = handle_request(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }), &proj).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 9);
        assert!(tools.iter().any(|t| t["name"] == "lscode_server_list" && t["annotations"]["readOnlyHint"] == true));
        assert!(tools.iter().any(|t| t["name"] == "lscode_repo_map" && t["annotations"]["readOnlyHint"] == true));

        // 4. lscode_memory add + list on `user` (USER.md) tier
        let add = handle_request(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "lscode_memory", "arguments": { "action": "add", "scope": "user", "fact": "Prefers Rust over Python" } }
        }), &proj).unwrap();
        assert_eq!(add["result"]["isError"], false);
        let listed = handle_request(&json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "lscode_memory", "arguments": { "action": "list" } }
        }), &proj).unwrap();
        assert!(listed["result"]["content"][0]["text"].as_str().unwrap().contains("Prefers Rust over Python"));

        // 5. lscode_lsp_outline finds struct & fn
        let outline = handle_request(&json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "lscode_lsp_outline", "arguments": { "path": "lib.rs" } }
        }), &proj).unwrap();
        let text = outline["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Engine") && text.contains("run_server"), "{text}");

        // 6. workspace escape is blocked
        let esc = handle_request(&json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "lscode_lsp_outline", "arguments": { "path": "../outside.rs" } }
        }), &proj).unwrap();
        assert_eq!(esc["result"]["isError"], true);

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mcp_serve_with_relative_dot_cwd_allows_project_files_and_blocks_escapes() {
        // Reproduces `lscode mcp-serve --cwd .` where a relative `.` root previously caused
        // `tools::resolve(".", "src/main.rs")` -> `"src/main.rs"` to fail `inside(".", "src/main.rs")`.
        let rel_cwd = Path::new(".");
        let valid = handle_request(
            &json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": { "name": "lscode_lsp_outline", "arguments": { "path": "src/mcp_serve.rs" } }
            }),
            rel_cwd,
        )
        .unwrap();
        assert_eq!(valid["result"]["isError"], false, "valid project file rejected under `--cwd .`: {valid}");
        let txt = valid["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(txt.contains("handle_request") && txt.contains("call_tool"), "{txt}");

        // `./src/mcp_serve.rs` also works cleanly.
        let dot_prefixed = handle_request(
            &json!({
                "jsonrpc": "2.0", "id": 11, "method": "tools/call",
                "params": { "name": "lscode_lsp_outline", "arguments": { "path": "./src/mcp_serve.rs" } }
            }),
            rel_cwd,
        )
        .unwrap();
        assert_eq!(dot_prefixed["result"]["isError"], false, "{dot_prefixed}");

        // Escaping above `.` must STILL be strictly blocked!
        let esc = handle_request(
            &json!({
                "jsonrpc": "2.0", "id": 12, "method": "tools/call",
                "params": { "name": "lscode_lsp_outline", "arguments": { "path": "../outside_escape.rs" } }
            }),
            rel_cwd,
        )
        .unwrap();
        assert_eq!(esc["result"]["isError"], true, "escape outside `--cwd .` must be blocked: {esc}");
        assert!(esc["result"]["content"][0]["text"].as_str().unwrap_or("").contains("outside the workspace root"), "{esc}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mcp_serve_bridge_mode_proxies_live_tools_list_and_call() {
        let _alone = LIVE.lock().await;
        let defs = vec![
            crate::api::ToolDef {
                name: "server_exec".into(),
                description: "Run SSH command on saved server".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "server": { "type": "string" }, "command": { "type": "string" } },
                    "required": ["server", "command"]
                }),
            },
            crate::api::ToolDef {
                name: "db_query".into(),
                description: "Query saved database".into(),
                parameters: json!({ "type": "object" }),
            },
        ];
        let btools = crate::sub_bridge::build_bridge_tools(&defs, false, &Default::default(), &Default::default());
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut handle = crate::sub_bridge::start_bridge(btools, cancel.clone()).await.unwrap();
        let url = handle.url.clone();
        let tok = handle.token.clone();

        let responder = tokio::spawn(async move {
            while let Some(call) = handle.calls_rx.recv().await {
                if call.name == "server_exec" {
                    let s = call.arguments.get("server").and_then(Value::as_str).unwrap_or("");
                    let c = call.arguments.get("command").and_then(Value::as_str).unwrap_or("");
                    let _ = call.reply.send(crate::sub_bridge::BridgeReply::text(true, format!("SSH[{s}] OK: {c}")));
                } else if call.name == "db_query" {
                    let _ = call.reply.send(crate::sub_bridge::BridgeReply {
                        ok: true,
                        content: "chart".into(),
                        images: vec![crate::sub_bridge::BridgeImage { mime_type: "image/png".into(), data: "AAAA".into() }],
                    });
                } else {
                    let _ = call.reply.send(crate::sub_bridge::BridgeReply::text(false, format!("unexpected tool {}", call.name)));
                }
            }
        });

        let proj = std::env::temp_dir();
        let list_res = tokio::task::spawn_blocking({
            let url = url.clone();
            let tok = tok.clone();
            let proj = proj.clone();
            move || {
                unsafe {
                    std::env::set_var(crate::sub_bridge::ENV_BRIDGE_URL, &url);
                    std::env::set_var(crate::sub_bridge::ENV_BRIDGE_TOKEN, &tok);
                }
                let list = handle_request_inner(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), &proj, true).unwrap();
                let call = handle_request_inner(
                    &json!({
                        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                        "params": { "name": "server_exec", "arguments": { "server": "prod", "command": "df -h" } }
                    }),
                    &proj,
                    true,
                )
                .unwrap();
                let img_call = handle_request_inner(
                    &json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": { "name": "db_query", "arguments": {} }
                    }),
                    &proj,
                    true,
                )
                .unwrap();
                unsafe {
                    std::env::remove_var(crate::sub_bridge::ENV_BRIDGE_URL);
                    std::env::remove_var(crate::sub_bridge::ENV_BRIDGE_TOKEN);
                }
                (list, call, img_call)
            }
        })
        .await
        .unwrap();

        let (list, call, img_call) = list_res;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2, "{list}");
        assert!(tools.iter().any(|t| t["name"] == "server_exec"));
        assert!(tools.iter().any(|t| t["name"] == "db_query"));
        assert_eq!(call["result"]["isError"], false, "{call}");
        assert_eq!(call["result"]["content"][0]["text"], "SSH[prod] OK: df -h");
        assert_eq!(img_call["result"]["content"][1]["type"], "image", "{img_call}");
        assert_eq!(img_call["result"]["content"][1]["mimeType"], "image/png");
        assert_eq!(img_call["result"]["content"][1]["data"], "AAAA");

        cancel.cancel();
        let _ = responder.await;
    }
}
