//! Bidirectional MCP server mode (`lscode mcp-serve`).
//!
//! Exposes LS Code's own brain — cross-session BM25 episodic memory, 3-tier persistent memory
//! (`project`, `personal`, and `USER.md`), skills library with usage stats, structural code
//! symbol outlines, and cross-session analytics — over the standard Model Context Protocol (MCP)
//! stdio JSON-RPC 2.0 transport so external clients (Claude Desktop, Cursor, Windsurf, Zed,
//! Antigravity, Codex, OpenCode, etc.) can connect directly to LS Code.
//!
//! Standard output belongs strictly to JSON-RPC messages (one JSON object per line).

use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::settings::Settings;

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

/// Runs the MCP stdio server loop until stdin closes.
pub fn run(cwd: &Path) -> anyhow::Result<()> {
    let root = normalize_cwd(cwd);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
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
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
        };
        if let Some(resp) = handle_request(&req, &root) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
    Ok(())
}

/// Handles a single JSON-RPC 2.0 MCP message. Returns `None` for notifications (no `id`).
pub fn handle_request(req: &Value, cwd: &Path) -> Option<Value> {
    let root = normalize_cwd(cwd);
    let cwd = root.as_path();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req.get("id");

    // Notifications omit `id` and expect no reply.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap().clone();
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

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
        "tools/list" => Some(ok_reply(id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (ok, text) = call_tool(name, &args, cwd);
            Some(ok_reply(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": !ok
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
            "description": "BM25 ranked search across all past LS Code conversations (secret-redacted), or read a compact excerpt of one past session by session_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords or phrase to search for across past sessions." },
                    "session_id": { "type": "string", "description": "Optional session ID from a previous search hit to read its conversation excerpt." },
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
            "description": "List available LS Code procedural skills (built-in, personal, and project skills with usage/outcome telemetry), load one skill's instructions, or audit skills for duplicates, stale entries, and failure rates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "load", "audit"], "description": "List, load, or audit skills (default: list)." },
                    "name": { "type": "string", "description": "Skill name (or `name/part`) when action=load." }
                }
            }
        },
        {
            "name": "lscode_lsp_outline",
            "description": "Extract structural code symbols (functions, structs, classes, interfaces, methods) from a file or search symbols across the workspace.",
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
            "inputSchema": {
                "type": "object",
                "properties": {
                    "days": { "type": "integer", "description": "Optional lookback window in days (omit for all-time stats)." }
                }
            }
        }
    ])
}

fn call_tool(name: &str, args: &Value, cwd: &Path) -> (bool, String) {
    match name {
        "lscode_session_search" => {
            if let Some(sid) = args.get("session_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return match crate::history::read_session_excerpt(sid, 10_000) {
                    Ok(txt) => (true, txt),
                    Err(e) => (false, e),
                };
            }
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            if query.is_empty() {
                return (false, "Pass `query` (keywords) or `session_id`.".to_string());
            }
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(6).clamp(1, 20) as usize;
            let hits = crate::history::search_bm25(query, None, limit, None);
            let mem_hits = crate::memory::search_ranked(cwd, query, None, None, 4);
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
                other => (false, format!("Unknown skills action \"{other}\". Use list, load, or audit.")),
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
        other => (false, format!("Unknown LS Code MCP tool \"{other}\".")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // 3. tools/list exposes all 5 tools
        let list = handle_request(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }), &proj).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);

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
}
