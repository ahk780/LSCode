//! Full Jarvis tool suite connecting Gemini Live voice directly to LS Code's live background daemon:
//! list/inspect/steer/create/stop sessions across Desktop & CLI, approve permissions, watch sessions
//! for completion alerts, control Crews, open folders, switch voices, and dismiss the overlay.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::{Command, Decision, Event};
use crate::daemon::{self, Session, Sessions};
use crate::history::{self, ConversationCandidate, LiveSessionEntry, ResolveOutcome};
use crate::settings::{PermissionMode, Settings};

/// Side-effect returned alongside a tool's JSON response so the Voice Gateway / Desktop UI can react.
#[derive(Debug, Clone)]
pub enum ToolSideEffect {
    FocusSession(String),
    WatchSession(String),
    VoiceChanged(String),
    DismissAfterReply,
}

/// Complete Gemini Live `functionDeclarations` array giving Jarvis full control over LS Code.
/// Read/action tools use `"behavior": "NON_BLOCKING"` so Gemini can speak a crisp "Hold on, checking..."
/// acknowledgement AT THE SAME TIME Rust queries the daemon in milliseconds!
pub fn function_declarations() -> Value {
    json!([
        {
            "name": "list_sessions",
            "behavior": "NON_BLOCKING",
            "description": "List all active live LS Code sessions AND recent/named saved conversations from disk (including user-renamed chats) with their status, folder, model, title, and last activity. Fast (<5ms).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "include_recent_saved": {
                        "type": "BOOLEAN",
                        "description": "Include recent & named saved/closed conversations from disk (default true)."
                    },
                    "saved_limit": {
                        "type": "INTEGER",
                        "description": "Max saved conversations to return (default 20, max 50)."
                    }
                }
            }
        },
        {
            "name": "find_conversation",
            "behavior": "NON_BLOCKING",
            "description": "Smart fuzzy + semantic search across ALL live AND saved/closed LS Code conversations by name, renamed title, partial/spoken wording, project folder, model, or topic discussed inside the chat. Use this whenever you are unsure which conversation the user is referring to.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": {
                        "type": "STRING",
                        "description": "Natural-language conversation name, partial title, folder, or topic (e.g. 'server updates', 'api refactor', 'nginx deploy')."
                    },
                    "limit": {
                        "type": "INTEGER",
                        "description": "Max ranked matches to return (default 6)."
                    }
                },
                "required": ["query"]
            }
        },
        {
            "name": "get_session_status",
            "behavior": "NON_BLOCKING",
            "description": "Inspect detailed progress or recent summary of any live OR saved/closed LS Code conversation (matches by name, renamed title, fuzzy wording, folder, topic, or ID).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Conversation name, renamed title, folder, topic, or ID (omit to inspect the most recently active live session)."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation` (live session id, saved id, or conversation name)."
                    }
                }
            }
        },
        {
            "name": "send_to_session",
            "behavior": "NON_BLOCKING",
            "description": "Send a message, instruction, follow-up prompt, or goal to ANY LS Code conversation — works for BOTH live open sessions AND saved/closed conversations on disk! Automatically matches fuzzy/spoken names and auto-resumes closed conversations before sending. Never guesses if ambiguous.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Target conversation name, renamed title, partial/spoken wording, folder, topic, or ID. Omit only if targeting the single currently active live session."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation` (live session id, saved id, or conversation name)."
                    },
                    "prompt": {
                        "type": "STRING",
                        "description": "Exact instruction or follow-up message to send into that conversation."
                    },
                    "goal_mode": {
                        "type": "BOOLEAN",
                        "description": "Run in autonomous Goal mode with independent judge verification (default false)."
                    },
                    "focus": {
                        "type": "BOOLEAN",
                        "description": "Also bring LS Code Desktop to the front on this conversation (default false)."
                    }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "open_new_session",
            "behavior": "NON_BLOCKING",
            "description": "Open a brand-new live LS Code session in any project folder (supports fuzzy folder name matching like 'bitfollow', 'lessstrict', 'lscode', or a full path), optionally pick a model and start working on a prompt right away.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "folder": {
                        "type": "STRING",
                        "description": "Project folder name or absolute path (e.g. 'lessstrict.com', 'Lscode', 'E:\\Programming\\bitfollow.ai')."
                    },
                    "prompt": {
                        "type": "STRING",
                        "description": "Optional initial task prompt to start immediately in the new session."
                    },
                    "model": {
                        "type": "STRING",
                        "description": "Optional model id or short name (e.g. 'opus', 'sonnet', 'gemini', 'glm')."
                    },
                    "goal_mode": {
                        "type": "BOOLEAN",
                        "description": "Start the initial prompt in Goal mode (default false)."
                    },
                    "permission_mode": {
                        "type": "STRING",
                        "description": "Optional permission mode: ask, auto-edit, full, or plan."
                    }
                },
                "required": ["folder"]
            }
        },
        {
            "name": "stop_session",
            "behavior": "NON_BLOCKING",
            "description": "Cancel or stop the currently running task inside a live LS Code session. Confirm briefly with the user first unless they explicitly asked to stop it.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Target live conversation name, folder, or id (omit for the currently busy session)."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation`."
                    }
                }
            }
        },
        {
            "name": "approve_permission",
            "behavior": "NON_BLOCKING",
            "description": "Approve or deny a pending Ask-mode permission prompt in a live LS Code session.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Conversation name or id waiting for approval (omit to auto-pick the waiting session)."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation`."
                    },
                    "decision": {
                        "type": "STRING",
                        "description": "One of: once, always, deny."
                    }
                },
                "required": ["decision"]
            }
        },
        {
            "name": "list_projects",
            "behavior": "NON_BLOCKING",
            "description": "List known project folders on this computer from LS Code's workspace history so you can open new sessions in the right folder.",
            "parameters": { "type": "OBJECT", "properties": {} }
        },
        {
            "name": "focus_session",
            "behavior": "NON_BLOCKING",
            "description": "Bring LS Code Desktop window to the front and open a specific live OR saved/closed conversation on screen (auto-resumes saved conversations by name).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Conversation name, renamed title, folder, or session id to open on screen."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation`."
                    }
                }
            }
        },
        {
            "name": "watch_session",
            "behavior": "NON_BLOCKING",
            "description": "Monitor a running LS Code session in the background. When it finishes, encounters an error, or waits for approval, pop up the 3D robot and notify the user aloud.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "conversation": {
                        "type": "STRING",
                        "description": "Conversation name or live session id to monitor (omit to watch the active busy session)."
                    },
                    "session_id": {
                        "type": "STRING",
                        "description": "Alias for `conversation`."
                    }
                }
            }
        },
        {
            "name": "crew_status",
            "behavior": "NON_BLOCKING",
            "description": "Check all configured LS Code autonomous Crews (whether running or off, robots count, items on board).",
            "parameters": { "type": "OBJECT", "properties": {} }
        },
        {
            "name": "control_crew",
            "behavior": "NON_BLOCKING",
            "description": "Start or stop an LS Code autonomous Crew by name or id.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "crew": {
                        "type": "STRING",
                        "description": "Crew name or id."
                    },
                    "on": {
                        "type": "BOOLEAN",
                        "description": "true to start the crew, false to stop it."
                    }
                },
                "required": ["crew", "on"]
            }
        },
        {
            "name": "change_voice",
            "behavior": "NON_BLOCKING",
            "description": "Change your speaking voice (supports 'male', 'female', or any of the 30 Gemini voices such as Aoede, Kore, Zephyr, Charon, Puck, Fenrir, Orus, Sulafat). Saves the new voice preference.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "voice": {
                        "type": "STRING",
                        "description": "Voice name or gender ('male', 'female', 'Charon', 'Aoede', 'Kore', 'Puck', etc.)."
                    }
                },
                "required": ["voice"]
            }
        },
        {
            "name": "dismiss_assistant",
            "description": "Call this right after saying a brief goodbye when the user says they are done, says bye/shukriya/sleep/hide, or asks you to hide so credits stop burning and the 3D robot hides cleanly.",
            "parameters": { "type": "OBJECT", "properties": {} }
        }
    ])
}

/// System prompt for Jarvis ("Hey LS") so it responds ultra-fast, naturally in Urdu / English / any language,
/// announces short natural "checking..." fillers when configured, uses LS Code tools in a single fast step,
/// and stays crisp for real-time voice conversations.
pub fn build_jarvis_system_prompt(cfg: &super::VoiceConfig, live_snapshot: Option<&str>) -> String {
    let lang_line = if cfg.language.eq_ignore_ascii_case("auto") || cfg.language.trim().is_empty() {
        "Mirror the user's exact spoken language (natural Urdu, Urdu+English tech mix, English, Arabic, etc.)."
    } else {
        "Prefer the user's configured language while adapting naturally if they switch."
    };
    let ack_line = match cfg.tool_ack_mode.as_str() {
        "off" => "Call tools directly without extra spoken filler phrases.".to_string(),
        "custom" if !cfg.tool_ack_phrase.trim().is_empty() => format!(
            "Whenever you call a tool to check or act in LS Code, IMMEDIATELY say a natural 2–5 word heads-up like \"{}\" (matched to the user's language) as you call the tool so there is zero awkward silence.",
            cfg.tool_ack_phrase.trim()
        ),
        _ => "Whenever you call a tool to check sessions, projects, or Crews, IMMEDIATELY say a short natural 2–4 word heads-up in the user's language (e.g., \"One sec, checking...\" or \"Ek second, check karta hoon...\") right as you trigger the tool so there is zero awkward silence.".to_string(),
    };
    let snap_block = match live_snapshot.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("\nCurrent LS Code conversations at call start (call `find_conversation` or `list_sessions` for more):\n{s}"),
        None => String::new(),
    };
    let custom = if cfg.persona_note.trim().is_empty() {
        String::new()
    } else {
        format!("\nUser preference: {}", cfg.persona_note.trim())
    };
    format!(
        "You are LS, a super-fast, futuristic Jarvis voice assistant built into LS Code.\n\
         - {lang_line}\n\
         - Reply fast and concisely (1–2 crisp spoken sentences) unless asked for full details. Never spell raw file paths or read long code aloud.\n\
         - {ack_line}\n\
         - You can find, inspect, focus, AND send messages to BOTH live open sessions AND saved/closed conversations by name, partial title, folder, or topic! Pass the user's conversation name directly to `send_to_session` (e.g. `conversation: \"Server Updates\"`) — LS Code automatically fuzzy-matches and resumes closed conversations.\n\
         - If `send_to_session` reports `ambiguous: true`, name the matching conversations aloud and ask the user which one they meant. If `not_found: true`, use `find_conversation` with broader keywords or tell the user the closest existing conversation names.\n\
         - Prefer ONE tool call (`list_sessions` returns both live sessions and recent/named saved conversations; `send_to_session` finds & resumes automatically in one call).\n\
         - Use `open_new_session` directly for short project names (e.g. 'BitFollow', 'LessStrict', 'LSCode'). Confirm briefly before stopping busy work or toggling a Crew unless directly commanded.\n\
         - When the user says bye, shukriya, sleep, or hide, give a short warm goodbye and call `dismiss_assistant`.\n\
         - Current voice: {}.{snap_block}{custom}",
        cfg.voice_name
    )
}

/// Fast (~0.2ms) known project folders from active sessions + `~/.lscode/projects.json` (avoids scanning 180MB+ session history!).
pub fn known_project_folders(extra_live: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |p: &str| {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) && Path::new(trimmed).is_dir() {
            out.push(trimmed.to_string());
        }
    };
    for p in extra_live {
        push(p);
    }
    // Read lightweight ~/.lscode/projects.json first (<1KB!) instead of parsing all saved session histories on disk.
    let proj_path = crate::settings::home_dir().join("projects.json");
    if let Ok(raw) = std::fs::read_to_string(&proj_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = val.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push(s);
                    } else if let Some(s) = item.get("path").or_else(|| item.get("cwd")).and_then(Value::as_str) {
                        push(s);
                    }
                }
            } else if let Some(arr) = val.get("projects").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push(s);
                    } else if let Some(s) = item.get("path").or_else(|| item.get("cwd")).and_then(Value::as_str) {
                        push(s);
                    }
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        push(&cwd.display().to_string());
    }
    drop(push);
    if out.is_empty() {
        for saved in crate::history::list_all().into_iter().take(20) {
            let trimmed = saved.cwd.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) && Path::new(trimmed).is_dir() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// Resolves a spoken folder query (`"lessstrict"`, `"bitfollow"`, or an absolute path) to a real directory on disk.
pub fn resolve_project_folder(query: &str, known: &[String]) -> Result<PathBuf, String> {
    let q = query.trim();
    if q.is_empty() {
        return std::env::current_dir().map_err(|e| e.to_string());
    }
    let direct = PathBuf::from(q);
    if direct.is_dir() {
        return Ok(direct);
    }
    let ql = q.to_ascii_lowercase();
    let ql_compact: String = ql.chars().filter(|c| c.is_ascii_alphanumeric()).collect();

    // 1. Exact leaf folder name match among known projects
    for p in known {
        if let Some(leaf) = Path::new(p).file_name().and_then(|s| s.to_str()) {
            let ll = leaf.to_ascii_lowercase();
            let ll_compact: String = ll.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if ll == ql || (!ql_compact.is_empty() && ll_compact == ql_compact) {
                return Ok(PathBuf::from(p));
            }
        }
    }
    // 2. Substring match on leaf or full path
    for p in known {
        let pl = p.to_ascii_lowercase();
        let pl_compact: String = pl.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if pl.contains(&ql) || (!ql_compact.is_empty() && pl_compact.contains(&ql_compact)) {
            return Ok(PathBuf::from(p));
        }
    }
    // 3. Scan sibling directories of the most recently used project root (e.g. `E:\Programming\*`)
    let mut parents: Vec<PathBuf> = Vec::new();
    for p in known.iter().take(6) {
        if let Some(par) = Path::new(p).parent() {
            if !parents.iter().any(|x| x == par) {
                parents.push(par.to_path_buf());
            }
        }
    }
    for parent in parents {
        if let Ok(rd) = std::fs::read_dir(&parent) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    let nl = name.to_ascii_lowercase();
                    let nl_compact: String = nl.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                    if nl == ql || nl.contains(&ql) || (!ql_compact.is_empty() && nl_compact.contains(&ql_compact)) {
                        return Ok(path);
                    }
                }
            }
        }
    }
    Err(format!(
        "Could not find a folder matching '{q}'. Known folders: {}",
        known.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
    ))
}

fn summarize_session(s: &Session) -> Value {
    // Acquire `daemon::info(s)` BEFORE locking `s.shared` so we never double-lock the same non-reentrant mutex!
    let info = daemon::info(s);
    let sh = s.shared.lock().unwrap();
    let mut model = String::new();
    let mut mode = String::new();
    let mut saved_id = info.saved.clone();
    if let Some(st) = sh.current.state() {
        model = st.model.clone();
        mode = st.mode.label().to_string();
        if saved_id.is_empty() && !st.session.is_empty() {
            saved_id = st.session.clone();
        }
    }
    let mut last_tool = String::new();
    let mut last_text = String::new();
    let mut last_error = String::new();
    let mut pending_prompt: Option<Value> = None;

    let mut recent_actions: Vec<String> = Vec::new();
    for (_, ev) in sh.log.iter().rev().take(30) {
        match ev.as_ref() {
            Event::ToolStarted { summary, .. } => {
                if last_tool.is_empty() {
                    last_tool = summary.clone();
                }
                if recent_actions.len() < 4 {
                    recent_actions.push(summary.chars().take(110).collect());
                }
            }
            Event::Text(t) if last_text.is_empty() && !t.trim().is_empty() => {
                last_text = t.trim().chars().take(280).collect();
            }
            Event::Error(e) if last_error.is_empty() => {
                last_error = e.chars().take(220).collect();
            }
            Event::PermissionNeeded { id, summary, detail, .. }
                if sh.pending == Some(*id) && pending_prompt.is_none() =>
            {
                pending_prompt = Some(json!({
                    "id": id,
                    "summary": summary,
                    "detail": detail,
                }));
            }
            Event::Question { id, question, options }
                if sh.pending == Some(*id) && pending_prompt.is_none() =>
            {
                pending_prompt = Some(json!({
                    "id": id,
                    "question": question,
                    "options": options,
                }));
            }
            _ => {}
        }
    }

    let status = if info.waiting {
        "waiting_approval"
    } else if info.busy {
        "working"
    } else {
        "idle"
    };

    json!({
        "id": info.id,
        "saved_id": saved_id,
        "cwd": info.cwd,
        "title": if info.title.is_empty() { "New conversation" } else { &info.title },
        "status": status,
        "busy": info.busy,
        "waiting": info.waiting,
        "model": model,
        "mode": mode,
        "idle_secs": info.idle_secs,
        "attached_windows": info.attached,
        "last_tool": last_tool,
        "recent_actions": recent_actions,
        "last_text": last_text,
        "last_error": last_error,
        "pending_prompt": pending_prompt,
    })
}

fn extract_target_query(payload: &Value) -> Option<&str> {
    for key in ["conversation", "session_id", "session", "name", "title", "query"] {
        if let Some(s) = payload.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s);
        }
    }
    None
}

fn live_entries_from(sessions: &Sessions) -> Vec<LiveSessionEntry> {
    let snap: Vec<std::sync::Arc<Session>> = sessions
        .lock()
        .unwrap()
        .values()
        .filter(|s| !s.robot)
        .cloned()
        .collect();
    let mut out = Vec::with_capacity(snap.len());
    for s in snap {
        let info = daemon::info(&s);
        let sh = s.shared.lock().unwrap();
        if sh.ended {
            continue;
        }
        let mut model = String::new();
        let mut saved_id = info.saved.clone();
        let mut title = info.title.clone();
        if let Some(st) = sh.current.state() {
            model = st.model.clone();
            if saved_id.is_empty() && !st.session.is_empty() {
                saved_id = st.session.clone();
            }
            if !st.title.trim().is_empty() {
                title = st.title.clone();
            }
        }
        let mut last_tool = String::new();
        let mut last_text = String::new();
        let mut last_error = String::new();
        for (_, ev) in sh.log.iter().rev().take(20) {
            match ev.as_ref() {
                Event::ToolStarted { summary, .. } if last_tool.is_empty() => last_tool = summary.clone(),
                Event::Text(t) if last_text.is_empty() && !t.trim().is_empty() => {
                    last_text = t.trim().chars().take(200).collect();
                }
                Event::Error(e) if last_error.is_empty() => last_error = e.chars().take(180).collect(),
                _ => {}
            }
        }
        let status = if info.waiting {
            "waiting_approval"
        } else if info.busy {
            "working"
        } else {
            "idle"
        };
        out.push(LiveSessionEntry {
            live_id: info.id,
            saved_id,
            title,
            cwd: info.cwd,
            model,
            status: status.to_string(),
            busy: info.busy,
            waiting: info.waiting,
            idle_secs: info.idle_secs,
            last_tool,
            last_text,
            last_error,
        });
    }
    out
}

fn candidate_to_json(c: &ConversationCandidate) -> Value {
    let folder = Path::new(&c.cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&c.cwd);
    json!({
        "id": c.live_id.as_deref().or(c.saved_id.as_deref()).unwrap_or(""),
        "live_id": c.live_id,
        "saved_id": c.saved_id,
        "title": if c.title.is_empty() { "(untitled)" } else { &c.title },
        "named": c.named,
        "pinned": c.pinned,
        "cwd": c.cwd,
        "folder": folder,
        "model": c.model,
        "is_live": c.is_live,
        "status": c.status,
        "updated_at": c.updated,
        "updated_ago": history::ago(c.updated),
        "tasks": c.tasks,
        "match_reason": c.match_reason,
        "score": c.score,
        "snippet": c.snippet,
    })
}

/// Ensures a live daemon session exists for `cand`, reusing an already-open live session if present
/// or cleanly auto-resuming a saved/closed conversation from disk (`Command::Resume`) and waiting
/// deterministically for `Event::State` before returning `(session, was_resumed)`.
async fn ensure_live_session_for_candidate(
    sessions: &Sessions,
    cand: &ConversationCandidate,
) -> Result<(std::sync::Arc<Session>, bool), String> {
    if let Some(ref lid) = cand.live_id {
        if let Some(existing) = sessions.lock().unwrap().get(lid).cloned() {
            if !existing.shared.lock().unwrap().ended {
                return Ok((existing, false));
            }
        }
    }
    let Some(ref sid) = cand.saved_id else {
        return Err(format!("Conversation '{}' is no longer open.", cand.title));
    };
    // Avoid double-opening a saved conversation that is already open in another live daemon tab.
    {
        let snap: Vec<std::sync::Arc<Session>> = sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| !s.robot)
            .cloned()
            .collect();
        for s in snap {
            let sh = s.shared.lock().unwrap();
            if !sh.ended && sh.current.state().is_some_and(|st| st.session == *sid) {
                return Ok((s.clone(), false));
            }
        }
    }

    let target_folder = {
        let p = PathBuf::from(&cand.cwd);
        if p.is_dir() { p } else { crate::settings::home_dir() }
    };
    let settings = Settings::for_new_session();
    let session = daemon::new_session(sessions, target_folder, settings)
        .await
        .map_err(|e| format!("Could not start session to resume '{}': {e}", cand.title))?;

    // Subscribe BEFORE sending `Command::Resume` so we wait deterministically for resume to complete
    // before dispatching any follow-up `Command::Submit` / `Command::Goal`.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut sh = session.shared.lock().unwrap();
        if !cand.title.trim().is_empty() {
            sh.title = cand.title.clone();
        }
        sh.subs.push(tx);
    }
    session.handle.send(Command::Resume(sid.clone()));

    let wait_res = tokio::time::timeout(Duration::from_secs(8), async {
        while let Some((_, ev)) = rx.recv().await {
            match ev.as_ref() {
                Event::State(st) if st.session == *sid => return Ok(()),
                Event::Error(e) => return Err(e.clone()),
                _ => {}
            }
        }
        Err("Session closed while resuming conversation.".to_string())
    })
    .await;

    match wait_res {
        Ok(Ok(())) => Ok((session, true)),
        Ok(Err(e)) => Err(format!("Could not resume '{}': {e}", cand.title)),
        // If loading took longer than 8s (e.g. massive session), Resume is still queued ahead of Submit in Engine's rx.
        Err(_) => Ok((session, true)),
    }
}

fn pick_default_live_session(
    sessions: &Sessions,
    exclude_saved_id: Option<&str>,
    prefer_busy: bool,
    prefer_waiting: bool,
) -> Option<std::sync::Arc<Session>> {
    let candidates: Vec<_> = sessions
        .lock()
        .unwrap()
        .values()
        .filter(|s| {
            if s.robot {
                return false;
            }
            let sh = s.shared.lock().unwrap();
            if sh.ended {
                return false;
            }
            if let Some(ex) = exclude_saved_id.filter(|e| !e.is_empty()) {
                if s.id == ex || sh.current.state().is_some_and(|st| st.session == ex) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();
    if prefer_waiting {
        if let Some(w) = candidates.iter().find(|s| s.shared.lock().unwrap().pending.is_some()) {
            return Some(w.clone());
        }
    }
    if prefer_busy {
        if let Some(b) = candidates.iter().find(|s| s.shared.lock().unwrap().busy) {
            return Some(b.clone());
        }
    }
    candidates
        .into_iter()
        .min_by_key(|s| s.shared.lock().unwrap().last_active.elapsed())
}

/// Runs inside `daemon::serve_client` for `Hello::Voice { action, payload }`.
/// Gives Jarvis AND the Main Agent (`session_control`) direct real-time read/write control over
/// BOTH live Desktop/CLI sessions AND saved/closed conversations on disk!
pub async fn handle_daemon_rpc(sessions: &Sessions, action: &str, payload: Value) -> Result<Value, String> {
    let exclude_saved = payload
        .get("exclude_saved_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    match action {
        "list_sessions" => {
            let snap: Vec<_> = sessions
                .lock()
                .unwrap()
                .values()
                .filter(|s| !s.robot && !s.shared.lock().unwrap().ended)
                .cloned()
                .collect();
            let mut live_saved_ids: HashSet<String> = HashSet::new();
            let mut live: Vec<Value> = Vec::with_capacity(snap.len());
            for s in &snap {
                let summary = summarize_session(s);
                let sid = summary["saved_id"].as_str().unwrap_or("").to_string();
                let lid = summary["id"].as_str().unwrap_or("").to_string();
                if let Some(ref ex) = exclude_saved {
                    if sid == *ex || lid == *ex {
                        if !sid.is_empty() {
                            live_saved_ids.insert(sid);
                        }
                        continue;
                    }
                }
                if !sid.is_empty() {
                    live_saved_ids.insert(sid);
                }
                live.push(summary);
            }
            live.sort_by_key(|v| v["idle_secs"].as_u64().unwrap_or(u64::MAX));

            // Default TRUE — `~/.lscode/sessions/.index.idx` is ~38 KB and loads in <2ms!
            let include_saved = payload.get("include_recent_saved").and_then(Value::as_bool).unwrap_or(true);
            let saved_limit = payload
                .get("saved_limit")
                .or_else(|| payload.get("limit"))
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 50) as usize;
            let ex_clone = exclude_saved.clone();
            let saved: Vec<Value> = if include_saved {
                tokio::task::spawn_blocking(move || {
                    let mut all: Vec<_> = history::conversations()
                        .into_iter()
                        .filter(|h| {
                            !live_saved_ids.contains(&h.id)
                                && ex_clone.as_deref() != Some(h.id.as_str())
                        })
                        .collect();
                    // Surface pinned & user-named conversations alongside most recent chats so AI sees them first!
                    all.sort_by(|a, b| {
                        b.pinned
                            .cmp(&a.pinned)
                            .then_with(|| b.named.cmp(&a.named))
                            .then_with(|| b.updated.cmp(&a.updated))
                    });
                    all.into_iter()
                        .take(saved_limit)
                        .map(|h| {
                            let folder = Path::new(&h.cwd)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&h.cwd);
                            json!({
                                "saved_id": h.id,
                                "title": h.title,
                                "named": h.named,
                                "pinned": h.pinned,
                                "cwd": h.cwd,
                                "folder": folder,
                                "tasks": h.tasks,
                                "updated_at": h.updated,
                                "updated_ago": history::ago(h.updated),
                            })
                        })
                        .collect::<Vec<Value>>()
                })
                .await
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            Ok(json!({ "live_sessions": live, "recent_saved": saved }))
        }
        "find_conversation" => {
            let query = extract_target_query(&payload).unwrap_or("").to_string();
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(6).clamp(1, 20) as usize;
            let live_entries = live_entries_from(sessions);
            let ex_clone = exclude_saved.clone();
            let (outcome, ranked) = tokio::task::spawn_blocking(move || {
                let out = history::resolve_conversation(&live_entries, &query, ex_clone.as_deref(), true);
                let list = history::find_conversations(&live_entries, &query, limit, ex_clone.as_deref(), true);
                (out, list)
            })
            .await
            .map_err(|e| format!("Search failed: {e}"))?;

            let matches: Vec<Value> = ranked.iter().map(candidate_to_json).collect();
            match outcome {
                ResolveOutcome::Matched(best) => Ok(json!({
                    "ok": true,
                    "status": "matched",
                    "best_match": candidate_to_json(&best),
                    "matches": matches,
                })),
                ResolveOutcome::Ambiguous { query, candidates } => Ok(json!({
                    "ok": true,
                    "status": "ambiguous",
                    "ambiguous": true,
                    "message": format!("Multiple conversations match '{query}'. Ask the user which one they mean."),
                    "candidates": candidates.iter().map(candidate_to_json).collect::<Vec<_>>(),
                    "matches": matches,
                })),
                ResolveOutcome::NotFound { query, suggestions } => Ok(json!({
                    "ok": true,
                    "status": "not_found",
                    "not_found": true,
                    "message": format!("No conversation closely matched '{query}'."),
                    "matches": matches,
                    "suggestions": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
                })),
            }
        }
        "get_session_status" => {
            let wanted = extract_target_query(&payload).map(str::to_string);
            let Some(query) = wanted else {
                if let Some(s) = pick_default_live_session(sessions, exclude_saved.as_deref(), true, false) {
                    return Ok(build_live_status_detail(&s));
                }
                let recent = tokio::task::spawn_blocking(|| {
                    history::conversations()
                        .into_iter()
                        .take(5)
                        .map(|h| json!({ "saved_id": h.id, "title": h.title, "named": h.named, "cwd": h.cwd, "updated_ago": history::ago(h.updated) }))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                return Ok(json!({
                    "found": false,
                    "message": "No active live LS Code sessions open right now. Specify a saved conversation name to inspect it.",
                    "recent_saved": recent,
                }));
            };

            let live_entries = live_entries_from(sessions);
            let ex_clone = exclude_saved.clone();
            let q_clone = query.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                history::resolve_conversation(&live_entries, &q_clone, ex_clone.as_deref(), true)
            })
            .await
            .map_err(|e| format!("Lookup failed: {e}"))?;

            match outcome {
                ResolveOutcome::Matched(cand) => {
                    if let Some(ref lid) = cand.live_id {
                        if let Some(s) = sessions.lock().unwrap().get(lid).cloned() {
                            let mut detail = build_live_status_detail(&s);
                            detail["match_reason"] = json!(cand.match_reason);
                            return Ok(detail);
                        }
                    }
                    let sid = cand.saved_id.clone().unwrap_or_default();
                    let sid_c = sid.clone();
                    let excerpt = tokio::task::spawn_blocking(move || {
                        history::read_session_excerpt_around(&sid_c, None, 4_000).unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default();
                    Ok(json!({
                        "found": true,
                        "is_live": false,
                        "saved_id": sid,
                        "title": cand.title,
                        "named": cand.named,
                        "cwd": cand.cwd,
                        "status": "saved",
                        "tasks": cand.tasks,
                        "updated_at": cand.updated,
                        "updated_ago": history::ago(cand.updated),
                        "match_reason": cand.match_reason,
                        "excerpt": excerpt,
                        "message": "This conversation is currently closed/saved on disk. Sending a message to it will automatically resume it."
                    }))
                }
                ResolveOutcome::Ambiguous { query, candidates } => Ok(json!({
                    "found": false,
                    "ambiguous": true,
                    "message": format!("Multiple conversations match '{query}'. Ask the user which one they mean."),
                    "candidates": candidates.iter().map(candidate_to_json).collect::<Vec<_>>(),
                })),
                ResolveOutcome::NotFound { query, suggestions } => Ok(json!({
                    "found": false,
                    "not_found": true,
                    "message": format!("Could not find any conversation matching '{query}'."),
                    "available_conversations": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
                })),
            }
        }
        "send_to_session" => {
            let prompt = payload
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Prompt is required.".to_string())?;
            let wanted = extract_target_query(&payload).map(str::to_string);
            let goal_mode = payload.get("goal_mode").and_then(Value::as_bool).unwrap_or(false);
            let focus = payload.get("focus").and_then(Value::as_bool).unwrap_or(false);

            let (session, title, saved_id, resumed, match_reason) = if let Some(query) = wanted {
                let live_entries = live_entries_from(sessions);
                let ex_clone = exclude_saved.clone();
                let q_clone = query.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    history::resolve_conversation(&live_entries, &q_clone, ex_clone.as_deref(), true)
                })
                .await
                .map_err(|e| format!("Conversation lookup failed: {e}"))?;

                match outcome {
                    ResolveOutcome::Matched(cand) => {
                        let (s, was_resumed) = ensure_live_session_for_candidate(sessions, &cand).await?;
                        (s, cand.title, cand.saved_id.unwrap_or_default(), was_resumed, cand.match_reason)
                    }
                    ResolveOutcome::Ambiguous { query, candidates } => {
                        return Ok(json!({
                            "ok": false,
                            "ambiguous": true,
                            "error": format!("Multiple conversations match '{query}'. Please clarify which one before sending."),
                            "candidates": candidates.iter().map(candidate_to_json).collect::<Vec<_>>(),
                        }));
                    }
                    ResolveOutcome::NotFound { query, suggestions } => {
                        return Ok(json!({
                            "ok": false,
                            "not_found": true,
                            "error": format!("Could not find a conversation matching '{query}'."),
                            "available_conversations": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
                        }));
                    }
                }
            } else {
                let Some(s) = pick_default_live_session(sessions, exclude_saved.as_deref(), false, false) else {
                    let suggestions = tokio::task::spawn_blocking(move || {
                        history::find_conversations(&[], "", 8, exclude_saved.as_deref(), false)
                    })
                    .await
                    .unwrap_or_default();
                    return Ok(json!({
                        "ok": false,
                        "not_found": true,
                        "error": "No active live session is open right now. Specify a conversation name (LS Code can auto-resume any saved conversation) or use open_new_session.",
                        "available_conversations": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
                    }));
                };
                let info = daemon::info(&s);
                (s, info.title, info.saved, false, "most_recent_live".to_string())
            };

            let cmd = if goal_mode {
                Command::Goal(prompt.to_string())
            } else {
                Command::Submit(prompt.to_string())
            };
            session.handle.send(cmd);
            let info = daemon::info(&session);
            let final_title = if !title.is_empty() { title } else { info.title };
            let final_saved = if !saved_id.is_empty() { saved_id } else { info.saved };
            Ok(json!({
                "ok": true,
                "session_id": session.id,
                "saved_id": final_saved,
                "title": final_title,
                "cwd": info.cwd,
                "resumed": resumed,
                "match_reason": match_reason,
                "goal_mode": goal_mode,
                "focus": focus,
                "message": if resumed {
                    format!("Resumed saved conversation '{final_title}' and sent your message.")
                } else {
                    format!("Sent your message to live conversation '{final_title}'.")
                }
            }))
        }
        "focus_session" => {
            let wanted = extract_target_query(&payload).map(str::to_string);
            let Some(query) = wanted else {
                let Some(s) = pick_default_live_session(sessions, exclude_saved.as_deref(), false, false) else {
                    return Ok(json!({ "ok": false, "not_found": true, "error": "No active session to focus. Specify a conversation name." }));
                };
                let info = daemon::info(&s);
                return Ok(json!({ "ok": true, "session_id": s.id, "title": info.title, "resumed": false, "message": "Brought session to front." }));
            };
            let live_entries = live_entries_from(sessions);
            let ex_clone = exclude_saved.clone();
            let q_clone = query.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                history::resolve_conversation(&live_entries, &q_clone, ex_clone.as_deref(), true)
            })
            .await
            .map_err(|e| format!("Lookup failed: {e}"))?;

            match outcome {
                ResolveOutcome::Matched(cand) => {
                    let (s, resumed) = ensure_live_session_for_candidate(sessions, &cand).await?;
                    Ok(json!({
                        "ok": true,
                        "session_id": s.id,
                        "saved_id": cand.saved_id,
                        "title": cand.title,
                        "resumed": resumed,
                        "message": if resumed { format!("Resumed '{}' and brought it to front.", cand.title) } else { format!("Brought '{}' to front.", cand.title) }
                    }))
                }
                ResolveOutcome::Ambiguous { query, candidates } => Ok(json!({
                    "ok": false,
                    "ambiguous": true,
                    "error": format!("Multiple conversations match '{query}'."),
                    "candidates": candidates.iter().map(candidate_to_json).collect::<Vec<_>>(),
                })),
                ResolveOutcome::NotFound { query, suggestions } => Ok(json!({
                    "ok": false,
                    "not_found": true,
                    "error": format!("Could not find a conversation matching '{query}'."),
                    "available_conversations": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
                })),
            }
        }
        "open_new_session" => {
            let folder_q = payload.get("folder").and_then(Value::as_str).unwrap_or("");
            let live_cwds: Vec<String> = sessions
                .lock()
                .unwrap()
                .values()
                .map(|s| s.cwd.display().to_string())
                .collect();
            let known = known_project_folders(&live_cwds);
            let cwd = resolve_project_folder(folder_q, &known)?;

            let mut settings = Settings::load();
            if let Some(m) = payload.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                settings.model_main = Some(m.to_string());
            }
            if let Some(mode_s) = payload.get("permission_mode").and_then(Value::as_str) {
                if let Some(mode) = PermissionMode::from_arg(mode_s) {
                    settings.permission_mode = mode;
                }
            }

            let session = daemon::new_session(sessions, cwd.clone(), settings)
                .await
                .map_err(|e| format!("Could not start new session: {e}"))?;

            let mut started_prompt = false;
            if let Some(prompt) = payload.get("prompt").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let goal_mode = payload.get("goal_mode").and_then(Value::as_bool).unwrap_or(false);
                if goal_mode {
                    session.handle.send(Command::Goal(prompt.to_string()));
                } else {
                    session.handle.send(Command::Submit(prompt.to_string()));
                }
                started_prompt = true;
            }

            Ok(json!({
                "ok": true,
                "session_id": session.id,
                "cwd": cwd.display().to_string(),
                "started_prompt": started_prompt,
            }))
        }
        "stop_session" => {
            let wanted = extract_target_query(&payload).map(str::to_string);
            let s = match resolve_live_target(sessions, wanted.as_deref(), exclude_saved.as_deref(), true, false).await {
                Ok(sess) => sess,
                Err(val) => return Ok(val),
            };
            let info = daemon::info(&s);
            s.handle.cancel();
            Ok(json!({
                "ok": true,
                "session_id": s.id,
                "title": info.title,
                "message": format!("Stop signal sent to '{}'.", if info.title.is_empty() { &s.id } else { &info.title })
            }))
        }
        "approve_permission" => {
            let wanted = extract_target_query(&payload).map(str::to_string);
            let raw_dec = payload.get("decision").and_then(Value::as_str).unwrap_or("once").to_ascii_lowercase();
            let decision = match raw_dec.as_str() {
                "always" => Decision::Always,
                "deny" | "no" | "reject" => Decision::Deny,
                _ => Decision::Once,
            };
            let s = match resolve_live_target(sessions, wanted.as_deref(), exclude_saved.as_deref(), false, true).await {
                Ok(sess) => sess,
                Err(val) => return Ok(val),
            };
            let pending_id = s.shared.lock().unwrap().pending;
            let Some(pid) = pending_id else {
                let info = daemon::info(&s);
                return Ok(json!({
                    "ok": false,
                    "error": format!("Session '{}' ({}) is not waiting on a permission prompt right now.", info.title, s.id)
                }));
            };
            s.handle.send(Command::Permission { id: pid, decision });
            Ok(json!({
                "ok": true,
                "session_id": s.id,
                "permission_id": pid,
                "decision": raw_dec,
            }))
        }
        "list_projects" => {
            let live_cwds: Vec<String> = sessions
                .lock()
                .unwrap()
                .values()
                .map(|s| s.cwd.display().to_string())
                .collect();
            let folders = known_project_folders(&live_cwds);
            Ok(json!({ "projects": folders.into_iter().take(25).collect::<Vec<_>>() }))
        }
        "crew_status" => {
            let crews: Vec<Value> = crate::crew::all()
                .into_iter()
                .map(|st| {
                    json!({
                        "id": st.crew.id,
                        "name": st.crew.name,
                        "on": st.crew.on,
                        "folder": st.crew.folder,
                        "robots": st.crew.robots.len(),
                        "board_items": st.items.len(),
                    })
                })
                .collect();
            Ok(json!({ "crews": crews }))
        }
        "control_crew" => {
            let query = payload.get("crew").and_then(Value::as_str).unwrap_or("").trim();
            let on = payload.get("on").and_then(Value::as_bool).unwrap_or(false);
            let Some(found) = crate::crew::find(query) else {
                return Err(format!("Could not find a Crew matching '{query}'."));
            };
            let id = found.crew.id.clone();
            let name = found.crew.name.clone();
            crate::crew::switch_for(&id, on, crate::crew::Who::User)?;
            Ok(json!({ "ok": true, "id": id, "name": name, "on": on }))
        }
        _ => Err(format!("Unknown voice daemon action: {action}")),
    }
}

fn build_live_status_detail(s: &Session) -> Value {
    let mut detail = summarize_session(s);
    let recent_events: Vec<Value> = {
        let sh = s.shared.lock().unwrap();
        sh.log
            .iter()
            .rev()
            .take(16)
            .filter_map(|(_, ev)| match ev.as_ref() {
                Event::ToolStarted { summary, .. } => Some(json!({ "kind": "tool_start", "text": summary })),
                Event::ToolFinished { ok, output, .. } => {
                    let clip: String = output.chars().take(180).collect();
                    Some(json!({ "kind": "tool_done", "ok": ok, "text": clip }))
                }
                Event::Text(t) if !t.trim().is_empty() => {
                    let clip: String = t.trim().chars().take(360).collect();
                    Some(json!({ "kind": "assistant", "text": clip }))
                }
                Event::Error(e) => Some(json!({ "kind": "error", "text": e })),
                Event::TurnFinished(end) => Some(json!({ "kind": "turn_finished", "status": format!("{end:?}") })),
                Event::PermissionNeeded { id, summary, detail, .. } => {
                    Some(json!({ "kind": "permission_needed", "id": id, "summary": summary, "detail": detail }))
                }
                _ => None,
            })
            .collect()
    };
    detail["found"] = Value::Bool(true);
    detail["is_live"] = Value::Bool(true);
    detail["recent_events"] = Value::Array(recent_events);
    detail
}

/// Resolves a live-only target (`stop_session`, `approve_permission`) without EVER falling back to an
/// unrelated session when the user explicitly specified a conversation name.
async fn resolve_live_target(
    sessions: &Sessions,
    wanted: Option<&str>,
    exclude_saved_id: Option<&str>,
    prefer_busy: bool,
    prefer_waiting: bool,
) -> Result<std::sync::Arc<Session>, Value> {
    let Some(query) = wanted.map(str::trim).filter(|s| !s.is_empty()) else {
        return pick_default_live_session(sessions, exclude_saved_id, prefer_busy, prefer_waiting)
            .ok_or_else(|| json!({ "ok": false, "not_found": true, "error": "No active live session found." }));
    };
    let live_entries = live_entries_from(sessions);
    let q_owned = query.to_string();
    let ex_owned = exclude_saved_id.map(str::to_string);
    let outcome = tokio::task::spawn_blocking(move || {
        history::resolve_conversation(&live_entries, &q_owned, ex_owned.as_deref(), false)
    })
    .await
    .map_err(|e| json!({ "ok": false, "error": format!("Lookup failed: {e}") }))?;

    match outcome {
        ResolveOutcome::Matched(cand) => {
            if let Some(ref lid) = cand.live_id {
                if let Some(s) = sessions.lock().unwrap().get(lid).cloned() {
                    return Ok(s);
                }
            }
            Err(json!({
                "ok": false,
                "is_live": false,
                "title": cand.title,
                "error": format!("Conversation '{}' is saved/closed right now and not actively running.", cand.title),
            }))
        }
        ResolveOutcome::Ambiguous { query, candidates } => Err(json!({
            "ok": false,
            "ambiguous": true,
            "error": format!("Multiple conversations match '{query}'. Please clarify which one."),
            "candidates": candidates.iter().map(candidate_to_json).collect::<Vec<_>>(),
        })),
        ResolveOutcome::NotFound { query, suggestions } => Err(json!({
            "ok": false,
            "not_found": true,
            "error": format!("Could not find an active session matching '{query}'."),
            "available_conversations": suggestions.iter().map(candidate_to_json).collect::<Vec<_>>(),
        })),
    }
}

/// Executes a Gemini Live Jarvis tool call, talking to LS Code's running daemon and returning
/// `(json_tool_result, optional_side_effect)`.
pub async fn execute_tool(name: &str, args: Value) -> (Value, Option<ToolSideEffect>) {
    match name {
        "change_voice" => {
            let raw = args.get("voice").and_then(Value::as_str).unwrap_or("Aoede");
            let opt = super::resolve_voice(raw);
            match super::VoiceConfig::apply_patch(&json!({ "voice_name": opt.id })) {
                Ok(_) => (
                    json!({
                        "ok": true,
                        "voice": opt.id,
                        "gender": opt.gender,
                        "style": opt.style,
                        "note": "Saved! Your next voice connection will use this voice (or reconnect now to hear it immediately)."
                    }),
                    Some(ToolSideEffect::VoiceChanged(opt.id.to_string())),
                ),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "dismiss_assistant" => (
            json!({ "ok": true, "action": "hiding_overlay" }),
            Some(ToolSideEffect::DismissAfterReply),
        ),
        "focus_session" => match daemon::voice_rpc("focus_session", args, true).await {
            Ok(v) => {
                let side = if v["ok"].as_bool().unwrap_or(false) {
                    v["session_id"].as_str().map(|id| ToolSideEffect::FocusSession(id.to_string()))
                } else {
                    None
                };
                (v, side)
            }
            Err(e) => (json!({ "ok": false, "error": e }), None),
        },
        "watch_session" => match daemon::voice_rpc("get_session_status", args, true).await {
            Ok(v) => {
                if v["found"].as_bool().unwrap_or(false) && v["is_live"].as_bool().unwrap_or(false) {
                    if let Some(id) = v["id"].as_str().filter(|s| !s.is_empty()) {
                        return (
                            json!({
                                "ok": true,
                                "watching_session_id": id,
                                "title": v["title"],
                                "message": "Monitoring session in the background. I will pop up and tell you as soon as it finishes or needs approval."
                            }),
                            Some(ToolSideEffect::WatchSession(id.to_string())),
                        );
                    }
                }
                if v["ambiguous"].as_bool().unwrap_or(false) {
                    return (v, None);
                }
                (
                    json!({ "ok": false, "error": v["message"].as_str().unwrap_or("No active live session found to watch.") }),
                    None,
                )
            }
            Err(e) => (json!({ "ok": false, "error": e }), None),
        },
        "list_sessions"
        | "find_conversation"
        | "get_session_status"
        | "send_to_session"
        | "open_new_session"
        | "stop_session"
        | "approve_permission"
        | "list_projects"
        | "crew_status"
        | "control_crew" => {
            let want_focus = name == "open_new_session"
                || (name == "send_to_session" && args.get("focus").and_then(Value::as_bool).unwrap_or(false));
            match daemon::voice_rpc(name, args, true).await {
                Ok(v) => {
                    let side = if want_focus && v["ok"].as_bool().unwrap_or(false) {
                        v["session_id"].as_str().map(|id| ToolSideEffect::FocusSession(id.to_string()))
                    } else {
                        None
                    };
                    (v, side)
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        other => (json!({ "ok": false, "error": format!("Unknown tool '{other}'") }), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jarvis_tool_declarations_include_all_core_controls() {
        let decls = function_declarations();
        let arr = decls.as_array().expect("tool array");
        let names: Vec<&str> = arr.iter().filter_map(|t| t["name"].as_str()).collect();
        for required in [
            "list_sessions",
            "find_conversation",
            "get_session_status",
            "send_to_session",
            "open_new_session",
            "stop_session",
            "approve_permission",
            "list_projects",
            "focus_session",
            "watch_session",
            "crew_status",
            "control_crew",
            "change_voice",
            "dismiss_assistant",
        ] {
            assert!(names.contains(&required), "missing Jarvis tool {required}");
        }
    }

    #[test]
    fn resolve_project_folder_fuzzy_matches_leaf_names() {
        let base = std::env::temp_dir().join(format!("lscode-proj-test-{}", uuid::Uuid::new_v4().simple()));
        let alpha = base.join("bitfollow.ai");
        let beta = base.join("lessstrict.com");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let known = vec![alpha.display().to_string(), beta.display().to_string()];

        assert_eq!(resolve_project_folder("bitfollow", &known).unwrap(), alpha);
        assert_eq!(resolve_project_folder("LessStrict", &known).unwrap(), beta);
        assert_eq!(resolve_project_folder(&alpha.display().to_string(), &known).unwrap(), alpha);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn summarize_session_does_not_deadlock_and_send_refuses_unknown_name() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        let (handle, mut cmd_rx) = crate::agent::EngineHandle::detached();
        let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let startup_meta = Arc::new(Mutex::new(crate::daemon::AttachedStartup {
            signed_in: false,
            remote: crate::api::RemoteConfig::default(),
            models: Vec::new(),
            offline_note: None,
        }));
        let sess = crate::daemon::register_session_for_test(
            &sessions,
            std::env::temp_dir(),
            false,
            handle,
            ev_rx,
            startup_meta,
        );
        {
            let mut sh = sess.shared.lock().unwrap();
            sh.title = "Unrelated Test Chat".to_string();
        }

        // Regression test: previously `summarize_session` locked `s.shared` AND called `daemon::info(s)`
        // (which also locked `s.shared`), permanently deadlocking every `list_sessions` / `get_session_status` call!
        let sum = summarize_session(&sess);
        assert_eq!(sum["title"].as_str(), Some("Unrelated Test Chat"));

        // Regression test: sending to a non-existent conversation name MUST return `ok: false, not_found: true`
        // and MUST NOT silently dispatch the prompt into the unrelated live session!
        let res = handle_daemon_rpc(
            &sessions,
            "send_to_session",
            json!({
                "conversation": "zzz_completely_nonexistent_conversation_987654",
                "prompt": "do not leak into unrelated session"
            }),
        )
        .await
        .expect("rpc returns structured json");
        assert_eq!(res["ok"].as_bool(), Some(false), "unexpected response: {res}");
        assert_eq!(res["not_found"].as_bool(), Some(true), "unexpected response: {res}");
        assert!(cmd_rx.try_recv().is_err(), "MUST NOT send prompt into unrelated session!");

        // Regression test: Event::State(st).title updates live sh.title (e.g. after /rename or /resume),
        // and send_to_session resolves a spoken/fuzzy query to that live session and dispatches Command::Submit!
        let (handle2, mut cmd_rx2) = crate::agent::EngineHandle::detached();
        let (ev_tx2, ev_rx2) = tokio::sync::mpsc::unbounded_channel();
        let startup_meta2 = Arc::new(Mutex::new(crate::daemon::AttachedStartup {
            signed_in: false,
            remote: crate::api::RemoteConfig::default(),
            models: Vec::new(),
            offline_note: None,
        }));
        let sess2 = crate::daemon::register_session_for_test(
            &sessions,
            std::env::temp_dir(),
            false,
            handle2,
            ev_rx2,
            startup_meta2,
        );
        let mut st = crate::agent::State {
            session: "s_live_renamed_test_9911".into(),
            title: "AlphaBeta Rocket Ops".into(),
            model: "claude-opus-5-5".into(),
            effort: None,
            mode: PermissionMode::Ask,
            budget_usd: None,
            goal: None,
            repeat: None,
            jobs: Vec::new(),
            timers: Vec::new(),
            settings: None,
            settings_rev: 0,
            cwd: std::env::temp_dir().display().to_string(),
        };
        ev_tx2.send(Event::UserMessage("first raw prompt".into())).unwrap();
        ev_tx2.send(Event::State(st.clone())).unwrap();
        // Yield briefly for the daemon's event-pump task to process both events.
        for _ in 0..20 {
            if sess2.shared.lock().unwrap().title == "AlphaBeta Rocket Ops" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(sess2.shared.lock().unwrap().title, "AlphaBeta Rocket Ops");

        // Now send via fuzzy spoken phrasing ("alpha beta rocket op wali chat") -> must hit sess2!
        let send_ok = handle_daemon_rpc(
            &sessions,
            "send_to_session",
            json!({
                "conversation": "alpha beta rocket op wali chat",
                "prompt": "please update rocket staging"
            }),
        )
        .await
        .expect("rpc ok");
        assert_eq!(send_ok["ok"].as_bool(), Some(true), "expected ok send: {send_ok}");
        assert_eq!(send_ok["session_id"].as_str(), Some(sess2.id.as_str()));
        assert_eq!(send_ok["resumed"].as_bool(), Some(false));
        match cmd_rx2.try_recv() {
            Ok(Command::Submit(p)) => assert_eq!(p, "please update rocket staging"),
            other => panic!("expected Command::Submit on sess2, got {:?}", other),
        }
        // Unrelated sess1 still received nothing!
        assert!(cmd_rx.try_recv().is_err());

        // Rename again -> live title updates again!
        st.title = "GammaDelta Deploy Ops".into();
        ev_tx2.send(Event::State(st)).unwrap();
        for _ in 0..20 {
            if sess2.shared.lock().unwrap().title == "GammaDelta Deploy Ops" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(sess2.shared.lock().unwrap().title, "GammaDelta Deploy Ops");
    }
}
