//! LS Code inside an editor: `lscode acp`.
//!
//! Editors that speak the Agent Client Protocol (Zed, the JetBrains IDEs and others) start an agent
//! as a program and talk to it over its standard input and output, one JSON-RPC message per line.
//! This is that program: each editor conversation is an ordinary LS Code session (the same engine,
//! models, skills, MCP servers, guard and settings as in the terminal), and what the session does
//! is told to the editor in the protocol's words: the answer as it is written, each step as a tool
//! call, the task list as a plan, and a question whenever something needs a yes.
//!
//! Standard output belongs to the protocol. Nothing else may be printed there.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::agent::{self, Command, Decision, EngineConfig, EngineHandle, Event, TurnEnd};
use crate::settings::{PermissionMode, Settings};
use crate::tools::Access;

/// The protocol version this speaks.
const PROTOCOL: u64 = 1;

/// The line that carries messages to the editor, shared by everything that writes one.
#[derive(Clone)]
struct Out {
    tx: mpsc::UnboundedSender<String>,
    next_id: Arc<AtomicU64>,
    /// Our questions to the editor that are waiting for its answer.
    waiting: Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    /// The editor said at `initialize` that it shows `notice` updates.
    notices: Arc<AtomicBool>,
}

impl Out {
    fn send(&self, v: Value) {
        let _ = self.tx.send(v.to_string());
    }

    fn answer(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn refuse(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn update(&self, session: &str, update: Value) {
        self.notify("session/update", json!({ "sessionId": session, "update": update }));
    }

    /// Asks the editor something. Gives the request's id and where its answer arrives; the answer
    /// never arrives when the question is withdrawn (`withdraw`) or the editor went away.
    fn ask(&self, method: &str, params: Value) -> (u64, oneshot::Receiver<Value>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, tx);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        (id, rx)
    }

    /// Takes back a question that needs no answer any more. The editor is told only when it had not
    /// answered yet, and then this is true.
    fn withdraw(&self, request: u64) -> bool {
        let open = self.waiting.lock().unwrap().remove(&request).is_some();
        if open {
            self.notify("$/cancel_request", json!({ "requestId": request }));
        }
        open
    }

    /// Something for the user to read that is not part of the answer: the protocol's notice where the
    /// editor shows those, otherwise a quoted line in the conversation.
    fn remark(&self, session: &str, severity: &str, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        if self.notices.load(Ordering::Relaxed) {
            self.update(session, notice_of(severity, text));
        } else {
            self.say(session, text);
        }
    }

    /// A quoted line in the conversation.
    fn say(&self, session: &str, text: &str) {
        let quoted: Vec<String> = text.trim().lines().map(|l| format!("> {l}")).collect();
        self.update(session, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": format!("\n\n{}\n\n", quoted.join("\n")) } }));
    }
}

/// The protocol's notice: a short title, and the whole text under it when there is more.
fn notice_of(severity: &str, text: &str) -> Value {
    let text = text.trim();
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let title = crate::tools::clip(first, 120);
    let mut notice = json!({ "sessionUpdate": "notice", "severity": severity, "title": if title.is_empty() { "LS Code".to_string() } else { title.clone() } });
    if title != text {
        notice["description"] = json!(text);
    }
    notice
}

/// Where a session's `session/prompt` request stands. Shared by the reader (which takes prompts and
/// cancels) and `relay` (which sees the engine start and end tasks).
#[derive(Default)]
struct Turn {
    /// The `session/prompt` request being worked on: answered when its task ends.
    prompt: Option<Value>,
    /// That prompt was /compact, which starts a task without showing a user message.
    compact: bool,
    /// The engine has taken the prompt up: the task that ends next is the prompt's.
    owned: bool,
    /// The engine is in a task (the prompt's, or one it started by itself after a timer).
    running: bool,
    /// The editor asked to stop while the prompt was open. Asked again when the task really starts,
    /// because a stop that arrives before the engine has started the task would otherwise be lost.
    cancel_wanted: bool,
}

/// One editor conversation.
struct Session {
    handle: EngineHandle,
    models: Vec<(String, String)>,
    now: Arc<std::sync::Mutex<(PermissionMode, String)>>,
    turn: Arc<std::sync::Mutex<Turn>>,
    /// Pictures the editor pasted, kept as files while the session lasts.
    pictures: Vec<PathBuf>,
    /// Lets the session's relay know the session is closed here.
    gone: Arc<tokio::sync::Notify>,
}

impl Session {
    /// Ends the session in this program: what it was doing stops, and its engine is let go.
    fn close(self) {
        self.handle.cancel();
        self.gone.notify_one();
        for picture in &self.pictures {
            let _ = std::fs::remove_file(picture);
        }
    }
}

const MODES: [(PermissionMode, &str, &str, &str); 4] = [
    (PermissionMode::Ask, "ask", "Ask", "Asks before every file change and every command."),
    (PermissionMode::AutoEdit, "auto-edit", "Auto-edit", "Changes files in the project without asking; still asks before commands."),
    (PermissionMode::Full, "full", "Full access", "Does not ask, except before something the guard holds."),
    (PermissionMode::Plan, "plan", "Plan", "Reads and plans only: no file changes, no commands."),
];

fn mode_id(mode: PermissionMode) -> &'static str {
    MODES.iter().find(|(m, ..)| *m == mode).map(|(_, id, ..)| *id).unwrap_or("ask")
}

fn modes_value(current: PermissionMode) -> Value {
    json!({
        "currentModeId": mode_id(current),
        "availableModes": MODES.iter().map(|(_, id, name, about)| json!({ "id": id, "name": name, "description": about })).collect::<Vec<_>>()
    })
}

/// The choices an editor shows beside the conversation: how much may happen without asking, and the model.
/// (Editors that know only the older "modes" get those as well; the two are kept the same.)
fn config_options(mode: PermissionMode, model: &str, models: &[(String, String)]) -> Value {
    let mut options = vec![json!({
        "id": "mode",
        "name": "Permission",
        "description": "How much LS Code may do without asking",
        "category": "mode",
        "type": "select",
        "currentValue": mode_id(mode),
        "options": MODES.iter().map(|(_, id, name, about)| json!({ "value": id, "name": name, "description": about })).collect::<Vec<_>>()
    })];
    if !models.is_empty() {
        options.push(json!({
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": model,
            "options": models.iter().map(|(id, name)| json!({ "value": id, "name": name })).collect::<Vec<_>>()
        }));
    }
    Value::Array(options)
}

/// The file a step is about, when its name says so ("Edit src/app.ts"), as a full path for the editor to follow.
fn location_of(summary: &str, cwd: &std::path::Path) -> Option<String> {
    let (verb, rest) = summary.split_once(' ')?;
    if !matches!(verb, "Read" | "Edit" | "Create" | "Rewrite" | "Write" | "Delete") {
        return None;
    }
    let mut name = rest.split(" (").next().unwrap_or(rest).trim();
    // A file that is about to be made is not there yet ("Create notes.md", "Create image logo.png").
    let new = verb == "Create";
    if new {
        name = name.strip_prefix("image ").or_else(|| name.strip_prefix("video ")).unwrap_or(name).trim();
    }
    if name.is_empty() || name.contains(['\n', '"']) {
        return None;
    }
    let path = crate::tools::resolve(cwd, name);
    (path.is_file() || (new && !path.is_dir() && path.parent().is_some_and(|p| p.is_dir() || !name.contains(' ')))).then(|| path.display().to_string())
}

/// A `file:` address from the editor as a path: without the fragment or query an editor adds for a
/// line or a selection, and with %20 and the like read as the characters they stand for.
fn path_of(uri: &str) -> String {
    let Some(rest) = uri.strip_prefix("file://") else { return uri.to_string() };
    let rest = rest.split(['#', '?']).next().unwrap_or(rest);
    let rest = rest.strip_prefix("localhost/").map(|p| format!("/{p}")).unwrap_or_else(|| rest.to_string());
    let bytes = rest.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(a), Some(b)) => {
                plain.push((a * 16 + b) as u8);
                i += 3;
            }
            (other, ..) => {
                plain.push(other);
                i += 1;
            }
        }
    }
    let path = String::from_utf8_lossy(&plain).to_string();
    // "/C:/work" is the Windows folder C:/work; "server/share" (file://server/share) is a network folder.
    let b = path.as_bytes();
    if b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        path[1..].to_string()
    } else if path.starts_with('/') || path.is_empty() {
        path
    } else {
        format!("//{path}")
    }
}

/// The protocol's word for the kind of step.
fn kind_of(access: &Access, summary: &str) -> &'static str {
    let s = summary.to_lowercase();
    match access {
        Access::Write { .. } => {
            if s.starts_with("delete") { "delete" } else { "edit" }
        }
        Access::Shell | Access::Server | Access::Database => "execute",
        Access::Web => {
            if s.contains("search") { "search" } else { "fetch" }
        }
        Access::Read => {
            if s.starts_with("search") || s.starts_with("find") || s.starts_with("grep") || s.starts_with("list") { "search" } else if s.starts_with("subagent") || s.starts_with("agent ") || s.starts_with("skill") || s.starts_with("tasks ") { "think" } else { "read" }
        }
        _ => "other",
    }
}

fn text_block(text: &str) -> Value {
    json!({ "type": "content", "content": { "type": "text", "text": text } })
}

/// The task list as the protocol's plan. `detail` is the list as LS Code shows it: "[x] done", "[>] doing", "[ ] to do".
fn plan_of(detail: &str) -> Value {
    let entries: Vec<Value> = detail
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let (status, rest) = if let Some(r) = l.strip_prefix("[x]") {
                ("completed", r)
            } else if let Some(r) = l.strip_prefix("[>]") {
                ("in_progress", r)
            } else if let Some(r) = l.strip_prefix("[ ]") {
                ("pending", r)
            } else {
                return None;
            };
            Some(json!({ "content": rest.trim(), "priority": "medium", "status": status }))
        })
        .collect();
    json!({ "sessionUpdate": "plan", "entries": entries })
}

/// What the editor sent as a prompt, as the text LS Code takes: its words, files it points at by
/// path, and text it attached in full.
fn prompt_text(blocks: &Value, pictures: &mut Vec<PathBuf>) -> String {
    let mut out = String::new();
    let mut add = |piece: String| {
        if !piece.trim().is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(piece.trim_end());
        }
    };
    for block in blocks.as_array().cloned().unwrap_or_default() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => add(block.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
            Some("resource_link") => add(format!("(See the file {})", path_of(block.get("uri").and_then(Value::as_str).unwrap_or("")))),
            Some("resource") => {
                let r = block.get("resource").cloned().unwrap_or(Value::Null);
                let uri = path_of(r.get("uri").and_then(Value::as_str).unwrap_or(""));
                match r.get("text").and_then(Value::as_str) {
                    Some(text) => add(format!("From {uri}:\n```\n{}\n```", crate::tools::clip(text, 60_000))),
                    None => add(format!("(See the file {uri})")),
                }
            }
            Some("image") => {
                // LS Code takes pictures by path, so the picture is put in a file of its own.
                use base64::Engine;
                let kind = block.get("mimeType").and_then(Value::as_str).unwrap_or("image/png");
                let ext = match kind {
                    "image/jpeg" => "jpg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "png",
                };
                if let Some(bytes) = block.get("data").and_then(Value::as_str).and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
                    let file = std::env::temp_dir().join(format!("lscode-acp-{}.{ext}", uuid::Uuid::new_v4()));
                    if std::fs::write(&file, bytes).is_ok() {
                        add(format!("\"{}\"", file.display()));
                        pictures.push(file);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// What `relay` needs to know about the session it speaks for.
struct Told {
    session: String,
    cwd: PathBuf,
    /// The models the account has: id and name.
    models: Vec<(String, String)>,
    /// What the editor was last told: the mode and model in use. Read when it sets one of them.
    now: Arc<std::sync::Mutex<(PermissionMode, String)>>,
    turn: Arc<std::sync::Mutex<Turn>>,
    /// The account this session runs on, and the shared sign-in it came from: forgotten when the
    /// account says the sign-in is no longer good, so the next session signs in afresh.
    api: crate::api::Api,
    startup: Arc<Mutex<Option<crate::Startup>>>,
    /// The `session/load` or `session/resume` request this session was opened by, and whether the
    /// editor is to be shown the conversation so far (load) or not (resume). It is answered when
    /// the engine has the saved conversation back.
    open: Option<(Value, bool)>,
    /// Told when the editor opens this session's id again: this relay lets go of the engine.
    gone: Arc<tokio::sync::Notify>,
    /// Each change to a file, whole, with the id of the step that makes it (see `agent::Extras`).
    edits: mpsc::UnboundedReceiver<(String, crate::tools::FileEdit)>,
}

/// The protocol's words for a change to a file: the file before and after, for the editor to show
/// as it shows its own changes, and where the change starts.
fn diff_of(edit: &crate::tools::FileEdit) -> (Value, Value) {
    let path = edit.path.display().to_string();
    let mut at = json!({ "path": path });
    if let Some(line) = edit.line {
        at["line"] = json!(line);
    }
    (json!({ "type": "diff", "path": path, "oldText": edit.old, "newText": edit.new }), at)
}

/// Whether saying "always" to this question changes anything later. The engine remembers it for a
/// change inside the project, a plain command (by its first words), a tool of an MCP server, the
/// browser, a saved server, and an allowlisted channel recipient; everything else is asked again
/// each time, and so is anything the guard holds.
fn remembers_always(access: &Access, detail: Option<&str>, guarded: bool, mode: PermissionMode) -> bool {
    if guarded {
        return false;
    }
    match access {
        Access::Write { inside_project } => *inside_project,
        Access::Shell => detail.is_some_and(|d| agent::command_key(crate::tools::command_of(d)).is_some()),
        // In plan mode a tool is asked about each time, whatever was said before.
        Access::Mcp => mode != PermissionMode::Plan,
        Access::Browser | Access::Server | Access::Channel => true,
        _ => false,
    }
}

/// Seconds since 1970 as the protocol writes a time: 2026-11-26T09:30:00Z.
fn iso_time(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The MCP servers an editor gives a session, as LS Code's own kind of entry: the programs to start
/// (the only kind taken), by name. The second list names the ones passed over.
fn editor_servers(list: Option<&Value>) -> (std::collections::BTreeMap<String, crate::mcp::ServerConfig>, Vec<String>) {
    let mut taken = std::collections::BTreeMap::new();
    let mut passed_over = Vec::new();
    for (i, entry) in list.and_then(Value::as_array).into_iter().flatten().enumerate() {
        let name = entry.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(|n| crate::tools::clip(n, 60)).unwrap_or_else(|| format!("editor-{}", i + 1));
        let command = entry.get("command").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty());
        let (Some(command), None) = (command, entry.get("type").and_then(Value::as_str).filter(|t| *t != "stdio")) else {
            passed_over.push(name);
            continue;
        };
        let args = entry.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        // The protocol writes the environment as a list of names with their values.
        let env = match entry.get("env") {
            Some(Value::Array(list)) => list.iter().filter_map(|v| Some((v.get("name")?.as_str()?.to_string(), v.get("value")?.as_str()?.to_string()))).collect(),
            Some(Value::Object(map)) => map.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
            _ => Default::default(),
        };
        taken.insert(name, crate::mcp::ServerConfig { command: Some(command.to_string()), args, env, ..Default::default() });
    }
    (taken, passed_over)
}

/// Whether a failed start means "sign in": no sign-in on this computer, or one the account no longer accepts.
fn needs_sign_in(e: &anyhow::Error) -> bool {
    if crate::auth::load_token().is_none() || matches!(e.downcast_ref::<crate::api::ApiError>(), Some(crate::api::ApiError::Server { status: 401, .. })) {
        return true;
    }
    let said = format!("{e:#}").to_lowercase();
    said.contains("sign-in is no longer valid") || said.contains("not signed in")
}

/// Tells the editor what a session does, until the session ends.
async fn relay(mut told: Told, mut events: mpsc::UnboundedReceiver<Event>, handle: EngineHandle, out: Out) {
    let session = told.session.clone();
    // A saved conversation being opened: the request to answer, and, while the engine hands the
    // conversation back, whether the editor is shown it (`replaying`).
    let mut opening = told.open.take();
    let mut replaying: Option<bool> = None;
    let mut replayed = false;
    let mut first_asked = String::new();
    // The change each step is making to a file, whole, by the step's id.
    let mut edits: HashMap<String, crate::tools::FileEdit> = HashMap::new();
    // Steps that are the task list are shown as the plan, not as tool calls.
    let mut plans: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut mode = None;
    let mut title = String::new();
    let mut usage: Option<agent::Totals> = None;
    // What each running step is called, so that a line about its progress does not replace the name.
    let mut titles: HashMap<String, String> = HashMap::new();
    // Our open questions to the editor: (is it a question of the model's, the engine's id) to the request's id.
    // With it, the id of the tool call that stands for the question when no step of the AI's does.
    let mut asks: HashMap<(bool, u64), (u64, Option<String>)> = HashMap::new();
    // Before the first task, what the engine remarks on (which tools connected) is not worth a line
    // in an editor that would show it as the first message of the conversation.
    let mut begun = false;
    loop {
        let ev = tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => ev,
                None => break,
            },
            _ = told.gone.notified() => break,
        };
        // The engine hands a saved conversation back as the events it was made of, between
        // `Cleared` and the first `Usage` after it.
        if opening.is_some() && replaying.is_none() && !replayed {
            match &ev {
                Event::Cleared => {
                    replaying = opening.as_ref().map(|(_, show)| *show);
                    continue;
                }
                Event::Error(why) if why == "That session is no longer saved." || why == "That session's file could not be read." => {
                    if let Some((id, _)) = opening.take() {
                        out.refuse(&id, -32002, why);
                    }
                    continue;
                }
                _ => {}
            }
        }
        if let Some(show) = replaying {
            match &ev {
                Event::Usage(totals) => {
                    // The whole conversation has been told. The request is answered a moment later,
                    // when the engine says which mode and model the conversation came back with.
                    replaying = None;
                    replayed = true;
                    begun = true;
                    titles.clear();
                    if title.is_empty() && !first_asked.is_empty() {
                        title = first_asked.clone();
                        out.update(&session, json!({ "sessionUpdate": "session_info_update", "title": title }));
                    }
                    if totals.context_window > 0 {
                        out.update(&session, json!({ "sessionUpdate": "usage_update", "used": totals.context_tokens, "size": totals.context_window, "cost": { "amount": (totals.value_usd * 1e4).round() / 1e4, "currency": "USD" } }));
                    }
                    continue;
                }
                Event::UserMessage(text) => {
                    if first_asked.is_empty() {
                        first_asked = crate::tools::clip(text.lines().next().unwrap_or("").trim(), 80);
                    }
                    if show {
                        out.update(&session, json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": text } }));
                    }
                    continue;
                }
                // What was said or done, as it was told the first time. What LS Code remarked on
                // then is not part of the conversation and is not told again.
                Event::Text(_) | Event::ToolStarted { .. } | Event::ToolFinished { .. } | Event::Error(_) if show => {}
                _ => continue,
            }
        }
        // A change to a file is sent ahead of the event it belongs to, so it is here by now.
        while let Ok((call, edit)) = told.edits.try_recv() {
            edits.insert(call, edit);
        }
        match ev {
            Event::TurnStarted => {
                begun = true;
                let stop = {
                    let mut t = told.turn.lock().unwrap();
                    t.running = true;
                    if t.prompt.is_some() && t.compact {
                        t.owned = true;
                    }
                    t.prompt.is_some() && t.cancel_wanted
                };
                // The stop that came before the task had started: now there is something to stop.
                if stop {
                    handle.cancel();
                }
            }
            Event::Text(text) => out.update(&session, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })),
            Event::Reasoning(text) => out.update(&session, json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } })),
            Event::ToolStarted { id, summary, detail, access } => {
                if summary.starts_with("Tasks ") && detail.as_deref().is_some_and(|d| d.contains('[')) {
                    plans.insert(id);
                    out.update(&session, plan_of(detail.as_deref().unwrap_or("")));
                    continue;
                }
                titles.insert(id.clone(), summary.clone());
                let mut call = json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": summary, "kind": kind_of(&access, &summary), "status": "in_progress" });
                if let Some(edit) = edits.get(&id) {
                    // A change to a file is shown by the editor itself, from the file before and after.
                    let (diff, at) = diff_of(edit);
                    call["locations"] = json!([at]);
                    call["content"] = json!([diff]);
                } else {
                    if let Some(path) = location_of(&summary, &told.cwd) {
                        call["locations"] = json!([{ "path": path }]);
                    }
                    if let Some(d) = detail.filter(|d| !d.trim().is_empty()) {
                        let shown = if matches!(access, Access::Shell) { crate::tools::command_of(&d).to_string() } else { d };
                        call["content"] = json!([text_block(&crate::tools::clip_middle(&shown, 12_000))]);
                    }
                }
                out.update(&session, call);
            }
            Event::ToolProgress { id, text } => {
                if !plans.contains(&id) {
                    // The step keeps its name; what it is doing right now follows it.
                    let line = crate::tools::clip(text.lines().next().unwrap_or("").trim(), 160);
                    let shown = match titles.get(&id) {
                        Some(name) if line.is_empty() => name.clone(),
                        Some(name) => format!("{name}  ·  {line}"),
                        None => line,
                    };
                    out.update(&session, json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "in_progress", "title": shown }));
                }
            }
            Event::ToolFinished { id, ok, output } => {
                let name = titles.remove(&id);
                let changed = edits.remove(&id);
                if plans.remove(&id) {
                    continue;
                }
                let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": if ok { "completed" } else { "failed" } });
                if let Some(name) = name {
                    update["title"] = json!(name);
                }
                // A change that was made keeps its diff as what the step shows. Anything else, and a
                // change that failed, shows what came back.
                if !output.trim().is_empty() && !(ok && changed.is_some()) {
                    update["content"] = json!([text_block(&crate::tools::clip_middle(&output, 12_000))]);
                }
                out.update(&session, update);
            }
            Event::PermissionNeeded { id, summary, detail, access, call: about, guarded } => {
                // A guarded step is asked about every time, so it is offered no "always"; nor is
                // anything else the engine would ask about again whatever was answered.
                let guarded = guarded || summary.contains("  ·  Careful: ");
                let mode = told.now.lock().unwrap().0;
                let mut options = vec![json!({ "optionId": "once", "name": "Allow", "kind": "allow_once" })];
                if remembers_always(&access, detail.as_deref(), guarded, mode) {
                    options.push(json!({ "optionId": "always", "name": "Allow, and do not ask again for this kind", "kind": "allow_always" }));
                }
                options.push(json!({ "optionId": "deny", "name": "Do not allow", "kind": "reject_once" }));
                // A question that is about no step of the AI's own gets a tool call of its own to
                // stand for it, which is closed when the question is.
                let stand_in = about.is_none().then(|| format!("permission-{id}"));
                let mut call = json!({ "toolCallId": about.clone().or_else(|| stand_in.clone()), "title": summary, "kind": kind_of(&access, &summary), "status": "pending" });
                if let Some(edit) = about.as_ref().and_then(|a| edits.get(a)) {
                    let (diff, at) = diff_of(edit);
                    call["locations"] = json!([at]);
                    call["content"] = json!([diff]);
                } else {
                    if let Some(path) = location_of(summary.split("  ·  Careful: ").next().unwrap_or(&summary), &told.cwd) {
                        call["locations"] = json!([{ "path": path }]);
                    }
                    if let Some(d) = detail.filter(|d| !d.trim().is_empty()) {
                        call["content"] = json!([text_block(&crate::tools::clip_middle(&d, 12_000))]);
                    }
                }
                let (request, answer) = out.ask("session/request_permission", json!({ "sessionId": session, "toolCall": call, "options": options }));
                asks.insert((false, id), (request, stand_in.clone()));
                let (handle, out, session) = (handle.clone(), out.clone(), session.clone());
                tokio::spawn(async move {
                    // No answer at all means the question was withdrawn: the engine has moved on by itself.
                    let Ok(said) = answer.await else { return };
                    let chosen = said.get("outcome").filter(|o| o.get("outcome").and_then(Value::as_str) == Some("selected")).and_then(|o| o.get("optionId")).and_then(Value::as_str).unwrap_or("deny").to_string();
                    let decision = match chosen.as_str() {
                        "once" => Decision::Once,
                        "always" => Decision::Always,
                        _ => Decision::Deny,
                    };
                    if let Some(stand_in) = stand_in {
                        out.update(&session, json!({ "sessionUpdate": "tool_call_update", "toolCallId": stand_in, "status": if decision == Decision::Deny { "failed" } else { "completed" } }));
                    }
                    handle.send(Command::Permission { id, decision });
                });
            }
            // Answered (in the editor or elsewhere), or the user switched to full access while it was
            // open: a request the editor has not answered yet is taken back.
            Event::PermissionOver { id } => {
                for question in [false, true] {
                    if let Some((request, stand_in)) = asks.remove(&(question, id)) {
                        if let (true, Some(stand_in)) = (out.withdraw(request), stand_in) {
                            out.update(&session, json!({ "sessionUpdate": "tool_call_update", "toolCallId": stand_in, "status": "completed" }));
                        }
                    }
                }
            }
            Event::Question { id, question, options } => {
                // The protocol has a way to ask yes or no about a step, and the choices of a question fit it.
                let mut choices: Vec<Value> = options.iter().enumerate().map(|(i, o)| json!({ "optionId": format!("answer-{i}"), "name": o, "kind": "allow_once" })).collect();
                choices.push(json!({ "optionId": "self", "name": "Decide yourself", "kind": "reject_once" }));
                let call = json!({ "toolCallId": format!("question-{id}"), "title": question, "kind": "other", "status": "pending" });
                let (request, answer) = out.ask("session/request_permission", json!({ "sessionId": session, "toolCall": call, "options": choices }));
                asks.insert((true, id), (request, Some(format!("question-{id}"))));
                let (handle, out, session) = (handle.clone(), out.clone(), session.clone());
                tokio::spawn(async move {
                    let Ok(said) = answer.await else { return };
                    let picked = said.get("outcome").and_then(|o| o.get("optionId")).and_then(Value::as_str).and_then(|c| c.strip_prefix("answer-")).and_then(|n| n.parse::<usize>().ok()).and_then(|n| options.get(n).cloned());
                    out.update(&session, json!({ "sessionUpdate": "tool_call_update", "toolCallId": format!("question-{id}"), "status": "completed" }));
                    handle.send(Command::Answer { id, text: picked.unwrap_or_else(|| "The user left this to you. Decide sensibly yourself and say what you decided.".to_string()) });
                });
            }
            Event::GoalReview { id, .. } => handle.send(Command::Permission { id, decision: Decision::Once }),
            Event::Error(text) => out.update(&session, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": format!("\n\n> **Problem:** {text}\n\n") } })),
            Event::State(state) => {
                let before = told.now.lock().unwrap().clone();
                if before != (state.mode, state.model.clone()) {
                    *told.now.lock().unwrap() = (state.mode, state.model.clone());
                    if mode.is_some() {
                        if before.0 != state.mode {
                            out.update(&session, json!({ "sessionUpdate": "current_mode_update", "currentModeId": mode_id(state.mode) }));
                        }
                        out.update(&session, json!({ "sessionUpdate": "config_option_update", "configOptions": config_options(state.mode, &state.model, &told.models) }));
                    }
                }
                mode = Some(state.mode);
                // A saved conversation is open once the engine has it back with its own mode and model.
                if replayed {
                    if let Some((id, _)) = opening.take() {
                        out.answer(&id, json!({ "modes": modes_value(state.mode), "configOptions": config_options(state.mode, &state.model, &told.models) }));
                    }
                }
                if !state.title.is_empty() && state.title != title {
                    title = state.title.clone();
                    out.update(&session, json!({ "sessionUpdate": "session_info_update", "title": title }));
                }
            }
            Event::UserMessage(text) => {
                begun = true;
                // The engine has taken up what the editor sent (as a task of its own, or handed to the
                // task that is running): the task that ends next is the prompt's.
                let stop = {
                    let mut t = told.turn.lock().unwrap();
                    if t.prompt.is_some() {
                        t.owned = true;
                    }
                    t.prompt.is_some() && t.cancel_wanted && t.running
                };
                if stop {
                    handle.cancel();
                }
                // A conversation is named after the first thing asked in it, as it is in LS Code's own list.
                if title.is_empty() {
                    title = crate::tools::clip(text.lines().next().unwrap_or("").trim(), 80);
                    if !title.is_empty() {
                        out.update(&session, json!({ "sessionUpdate": "session_info_update", "title": title }));
                    }
                }
            }
            Event::Notice(text) | Event::AttentionOver(text) => {
                if begun || out.notices.load(Ordering::Relaxed) {
                    out.remark(&session, "info", &text);
                }
            }
            // Something is waiting for the user outside the editor. A notice may go unseen, and the
            // protocol keeps notices for what needs no action, so this is said in the conversation.
            Event::Attention(text) => out.say(&session, &text),
            Event::Usage(totals) => usage = Some(totals),
            Event::Skills(list) => {
                let mut commands = vec![
                    json!({ "name": "review", "description": "Review your uncommitted changes, a pull request (/review 12) or anything you name", "input": { "hint": "nothing, a pull request number, or what to review" } }),
                    json!({ "name": "compact", "description": "Shorten a long conversation into a summary", "input": { "hint": "what to keep in detail (optional)" } }),
                ];
                for (name, about, _) in list.iter().filter(|(n, ..)| n != "review" && n != "compact").take(60) {
                    commands.push(json!({ "name": name, "description": if about.is_empty() { "A skill or command of yours" } else { about.as_str() }, "input": { "hint": "anything to add (optional)" } }));
                }
                out.update(&session, json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands }));
            }
            Event::TurnFinished(end) => {
                // How full the conversation is and what it has cost, once per task.
                if let Some(u) = usage.take().filter(|u| u.context_window > 0) {
                    out.update(&session, json!({ "sessionUpdate": "usage_update", "used": u.context_tokens, "size": u.context_window, "cost": { "amount": (u.value_usd * 1e4).round() / 1e4, "currency": "USD" } }));
                }
                // Questions still open belong to a task that is over.
                for (_, (request, stand_in)) in asks.drain() {
                    if let (true, Some(stand_in)) = (out.withdraw(request), stand_in) {
                        out.update(&session, json!({ "sessionUpdate": "tool_call_update", "toolCallId": stand_in, "status": "failed" }));
                    }
                }
                titles.clear();
                edits.clear();
                // The task that ended is the prompt's when the engine had taken the prompt up. A task
                // the engine started by itself (a timer went off) ends without answering a prompt that
                // is still waiting its turn; a stop ends that wait too, because the engine drops what
                // was waiting when it is stopped.
                let asked = {
                    let mut t = told.turn.lock().unwrap();
                    t.running = false;
                    if t.prompt.is_some() && (t.owned || end == TurnEnd::Cancelled) {
                        t.owned = false;
                        t.compact = false;
                        t.cancel_wanted = false;
                        t.prompt.take()
                    } else {
                        None
                    }
                };
                if let Some(id) = asked {
                    let reason = match end {
                        TurnEnd::Cancelled => "cancelled",
                        TurnEnd::BudgetReached => "max_turn_requests",
                        TurnEnd::Done | TurnEnd::Failed => "end_turn",
                    };
                    out.answer(&id, json!({ "stopReason": reason }));
                }
                // A task that failed may have failed because the sign-in was taken away: then the next
                // session must sign in again instead of starting on the remembered one.
                if end == TurnEnd::Failed {
                    let (api, startup) = (told.api.clone(), told.startup.clone());
                    tokio::spawn(async move {
                        if let Err(crate::api::ApiError::Server { status: 401, .. }) = api.config().await {
                            *startup.lock().await = None;
                        }
                    });
                }
            }
            _ => {}
        }
    }
    // The session is over here (its engine ended, or the editor opened it afresh): nothing waits on the editor any more.
    for (_, (request, _)) in asks.drain() {
        out.withdraw(request);
    }
    if let Some((id, _)) = opening.take() {
        out.refuse(&id, -32603, "The session ended before it was open.");
    }
    if let Some(id) = told.turn.lock().unwrap().prompt.take() {
        out.answer(&id, json!({ "stopReason": "cancelled" }));
    }
}

/// `lscode acp`: serves the protocol on standard input and output until the editor closes them.
pub async fn serve() -> anyhow::Result<()> {
    let (tx, mut lines_out) = mpsc::unbounded_channel::<String>();
    let out = Out { tx, next_id: Arc::new(AtomicU64::new(1)), waiting: Arc::new(std::sync::Mutex::new(HashMap::new())), notices: Arc::new(AtomicBool::new(false)) };
    tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = lines_out.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.write_all(b"\n").await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let sessions: Arc<Mutex<HashMap<String, Session>>> = Arc::new(Mutex::new(HashMap::new()));
    // Signing in and the list of models are fetched once, when the first conversation starts.
    let startup: Arc<Mutex<Option<crate::Startup>>> = Arc::new(Mutex::new(None));
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut buf = Vec::new();
    let mut introduced = false;
    loop {
        match read_line(&mut reader, &mut buf, MAX_LINE).await {
            Line::End => break,
            Line::TooLong => {
                out.refuse(&Value::Null, -32600, "That message is too large for LS Code to take.");
                continue;
            }
            Line::Whole => {}
        }
        let text = String::from_utf8_lossy(&buf);
        if text.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(text.trim()) else {
            out.refuse(&Value::Null, -32700, "Parse error: that line is not JSON.");
            continue;
        };
        if !msg.is_object() {
            out.refuse(&Value::Null, -32600, "One message per line, as a JSON object.");
            continue;
        }
        let id = msg.get("id").filter(|i| !i.is_null()).cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            // An answer to something we asked.
            if let Some(n) = id.as_ref().and_then(Value::as_u64) {
                let waiter = out.waiting.lock().unwrap().remove(&n);
                if let Some(tx) = waiter {
                    let _ = tx.send(msg.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            continue;
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let session_id = params.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        // Nothing is answered before the editor has introduced itself.
        if !introduced && method != "initialize" {
            if let Some(id) = id {
                out.refuse(&id, -32600, "Send initialize first.");
            }
            continue;
        }
        match (method, id) {
            ("initialize", Some(id)) => {
                introduced = true;
                let shows_notices = params.get("clientCapabilities").and_then(|c| c.get("session")).and_then(|s| s.get("notices")).is_some_and(Value::is_object);
                out.notices.store(shows_notices, Ordering::Relaxed);
                // Signing in is done in a terminal, once. An editor that can open one is told how;
                // any editor can ask again after the user has done it themselves.
                let mut ways = vec![json!({ "id": "signed-in", "name": "I have signed in", "description": "Run `lscode login` in a terminal once, then choose this." })];
                if params.get("clientCapabilities").and_then(|c| c.get("auth")).and_then(|a| a.get("terminal")).and_then(Value::as_bool) == Some(true) {
                    ways.insert(0, json!({ "id": "terminal-login", "name": "Sign in to LessStrict", "description": "Opens a terminal that shows a code to approve in your browser.", "type": "terminal", "args": ["login"] }));
                }
                out.answer(
                    &id,
                    json!({
                        "protocolVersion": PROTOCOL,
                        "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "list": {}, "resume": {} }, "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true }, "mcpCapabilities": { "http": false, "sse": false } },
                        "agentInfo": { "name": "lscode", "title": "LS Code", "version": crate::api::VERSION },
                        "authMethods": ways
                    }),
                );
            }
            ("authenticate", Some(id)) => {
                // "I have signed in" is checked with the account, not taken on trust: a sign-in that
                // was removed on the dashboard is still a file on this computer.
                match crate::connect().await {
                    Ok(s) => {
                        *startup.lock().await = Some(s);
                        out.answer(&id, json!({}));
                    }
                    Err(e) if crate::auth::load_token().is_none() => {
                        let _ = e;
                        out.refuse(&id, -32000, "This computer is not signed in to LessStrict yet. Run `lscode login` in a terminal, then try again.");
                    }
                    Err(e) if needs_sign_in(&e) => out.refuse(&id, -32000, &format!("{e:#}")),
                    Err(e) => out.refuse(&id, -32603, &format!("{e:#}")),
                }
            }
            // The conversations saved for a folder (or all of them), newest first, for the editor's own list.
            ("session/list", Some(id)) => {
                let folder = params.get("cwd").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).map(PathBuf::from);
                let saved = tokio::task::spawn_blocking(move || match folder {
                    Some(f) => crate::history::list(&f),
                    None => crate::history::conversations(),
                })
                .await
                .unwrap_or_default();
                let list: Vec<Value> = saved.iter().map(|s| json!({ "sessionId": s.id, "cwd": s.cwd, "title": Some(&s.title).filter(|t| !t.is_empty()), "updatedAt": iso_time(s.updated) })).collect();
                out.answer(&id, json!({ "sessions": list }));
            }
            // A new conversation, or a saved one opened again: with what was said in it shown to the
            // editor (load) or without (resume).
            ("session/new" | "session/load" | "session/resume", Some(id)) => {
                let Some(mut cwd) = params.get("cwd").and_then(Value::as_str).map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir()) else {
                    out.refuse(&id, -32602, "cwd must be the full path of a folder that exists.");
                    continue;
                };
                let reopen = match method {
                    "session/load" => Some(true),
                    "session/resume" => Some(false),
                    _ => None,
                };
                if reopen.is_some() {
                    match crate::history::load(&session_id) {
                        // The engine carries a saved session on in the folder it belongs to, when that is still there.
                        Ok(saved) => {
                            if !crate::history::same_folder(&saved.cwd, &cwd) && PathBuf::from(&saved.cwd).is_dir() {
                                cwd = PathBuf::from(&saved.cwd);
                            }
                        }
                        Err(why) => {
                            out.refuse(&id, -32002, &why);
                            continue;
                        }
                    }
                }
                let mut ready = startup.lock().await;
                if ready.is_none() {
                    match crate::connect().await {
                        Ok(s) => *ready = Some(s),
                        Err(e) => {
                            // Not signed in is its own kind of no: the editor offers the ways to sign in.
                            out.refuse(&id, if needs_sign_in(&e) { -32000 } else { -32603 }, &format!("{e:#}"));
                            continue;
                        }
                    }
                }
                let Some(s) = ready.as_ref() else { continue };
                let mut settings = Settings::for_new_session();
                // An editor's helper process does not replace the program by itself, mid-session.
                settings.auto_update_off = true;
                let mode = settings.permission_mode;
                let model = agent::starting_model(&settings, &s.remote, &s.models).unwrap_or_default();
                let models: Vec<(String, String)> = s.models.iter().map(|m| (m.id.clone(), m.name.clone())).collect();
                // The id is the one the session is saved under, so the editor can open it again after a restart.
                let name = if reopen.is_some() { session_id.clone() } else { format!("s_{}", uuid::Uuid::new_v4().simple()) };
                // The servers the editor gives this session: used by it, and written nowhere.
                let (servers, passed_over) = editor_servers(params.get("mcpServers"));
                // A session that is open here already is closed before it is opened again, so that
                // two engines do not both carry the same saved conversation on.
                if let Some(old) = sessions.lock().await.remove(&name) {
                    old.close();
                }
                let (edits_tx, edits) = mpsc::unbounded_channel();
                let extras = agent::Extras { session: reopen.is_none().then(|| name.clone()), mcp: servers, edits: Some(edits_tx) };
                match agent::spawn_with(EngineConfig { api: s.api.clone(), cwd: cwd.clone(), settings, remote: s.remote.clone(), models: s.models.clone() }, extras) {
                    Ok((handle, events)) => {
                        let turn = Arc::new(std::sync::Mutex::new(Turn::default()));
                        let now = Arc::new(std::sync::Mutex::new((mode, model.clone())));
                        let gone = Arc::new(tokio::sync::Notify::new());
                        // A new session is answered at once: the editor learns its id before anything
                        // is said about it. A saved one is answered by `relay`, when the engine has it back.
                        if reopen.is_none() {
                            out.answer(&id, json!({ "sessionId": name, "modes": modes_value(mode), "configOptions": config_options(mode, &model, &models) }));
                        }
                        if !passed_over.is_empty() {
                            out.remark(&name, "warning", &format!("Not connected: {}. LS Code takes MCP servers from an editor only as programs to start (a command with its arguments), not as addresses on the web. Add those with `lscode mcp add` instead.", passed_over.join(", ")));
                        }
                        let open = reopen.map(|show| (id.clone(), show));
                        tokio::spawn(relay(Told { session: name.clone(), cwd, models: models.clone(), now: now.clone(), turn: turn.clone(), api: s.api.clone(), startup: startup.clone(), open, gone: gone.clone(), edits }, events, handle.clone(), out.clone()));
                        if reopen.is_some() {
                            handle.send(Command::Resume(name.clone()));
                        }
                        sessions.lock().await.insert(name, Session { handle, models, now, turn, pictures: Vec::new(), gone });
                    }
                    Err(why) => out.refuse(&id, -32603, &why),
                }
            }
            ("session/prompt", Some(id)) => {
                let mut all = sessions.lock().await;
                let Some(session) = all.get_mut(&session_id) else {
                    out.refuse(&id, -32002, "There is no session with that id.");
                    continue;
                };
                // One prompt at a time: its answer is what tells the editor the task has ended, so a
                // second one cannot be open beside it.
                if session.turn.lock().unwrap().prompt.is_some() {
                    out.refuse(&id, -32600, "LS Code is still working on the last prompt in this session. Stop it (session/cancel) or wait for it to end, then send this one.");
                    continue;
                }
                let mut pictures = Vec::new();
                let text = prompt_text(params.get("prompt").unwrap_or(&Value::Null), &mut pictures);
                session.pictures.append(&mut pictures);
                if text.trim().is_empty() {
                    out.answer(&id, json!({ "stopReason": "end_turn" }));
                    continue;
                }
                let typed = text.trim();
                let compact = typed.strip_prefix("/compact").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)).map(|keep| keep.trim().to_string());
                {
                    let mut t = session.turn.lock().unwrap();
                    t.prompt = Some(id);
                    t.compact = compact.is_some();
                    t.owned = false;
                    t.cancel_wanted = false;
                }
                match compact {
                    Some(keep) => session.handle.send(if keep.is_empty() { Command::Compact } else { Command::CompactWith(keep) }),
                    // An editor speaks for whoever drives it, and that need not be a person: what
                    // only the user's own hand may do is not done at an editor's word.
                    None => session.handle.send(Command::Unproven(Box::new(Command::Submit(text)))),
                }
            }
            ("session/cancel", _) => {
                if let Some(session) = sessions.lock().await.get(&session_id) {
                    session.handle.cancel();
                    // The engine may not have started the prompt's task yet (it is still connecting its
                    // tools, or busy with the step before): the stop is asked again when it does.
                    let mut t = session.turn.lock().unwrap();
                    if t.prompt.is_some() {
                        t.cancel_wanted = true;
                    }
                }
            }
            ("session/set_mode", Some(id)) => {
                let wanted = params.get("modeId").and_then(Value::as_str).unwrap_or("");
                match (MODES.iter().find(|(_, mid, ..)| *mid == wanted), sessions.lock().await.get(&session_id)) {
                    (Some((mode, ..)), Some(session)) => {
                        session.handle.send(Command::SetMode(*mode));
                        out.answer(&id, json!({}));
                    }
                    _ => out.refuse(&id, -32602, "There is no such mode or session."),
                }
            }
            ("session/set_config_option", Some(id)) => {
                let (option, value) = (params.get("configId").and_then(Value::as_str).unwrap_or(""), params.get("value").and_then(Value::as_str).unwrap_or(""));
                let all = sessions.lock().await;
                let Some(session) = all.get(&session_id) else {
                    out.refuse(&id, -32002, "There is no session with that id.");
                    continue;
                };
                let (mut mode, mut model) = session.now.lock().unwrap().clone();
                match option {
                    "mode" if MODES.iter().any(|(_, mid, ..)| *mid == value) => {
                        mode = MODES.iter().find(|(_, mid, ..)| *mid == value).map(|(m, ..)| *m).unwrap_or(mode);
                        session.handle.send(Command::SetMode(mode));
                    }
                    "model" if session.models.iter().any(|(mid, _)| mid == value) => {
                        model = value.to_string();
                        session.handle.send(Command::SetModel(model.clone()));
                    }
                    _ => {
                        out.refuse(&id, -32602, "There is no such option or value.");
                        continue;
                    }
                }
                *session.now.lock().unwrap() = (mode, model.clone());
                out.answer(&id, json!({ "configOptions": config_options(mode, &model, &session.models) }));
            }
            // Anything else that wants an answer is told this agent does not do it; notes are passed over.
            (_, Some(id)) => out.refuse(&id, -32601, "Method not found"),
            (_, None) => {}
        }
    }
    // The editor closed the line: every session is told to stop, and given a moment to save what it
    // had done (the engine saves a task as it ends) before the program goes.
    let ended: Vec<Session> = sessions.lock().await.drain().map(|(_, s)| s).collect();
    for session in &ended {
        session.handle.cancel();
    }
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < until && ended.iter().any(|s| s.turn.lock().unwrap().running) {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    for picture in ended.iter().flat_map(|s| &s.pictures) {
        let _ = std::fs::remove_file(picture);
    }
    crate::local::stop_managed_server();
    Ok(())
}

/// The longest message taken from the editor. A prompt with pictures in it is large; this is far above one.
const MAX_LINE: usize = 64 * 1024 * 1024;

enum Line {
    /// The editor closed the line.
    End,
    /// A whole message is in the buffer.
    Whole,
    /// A message longer than is taken: it was read past and thrown away.
    TooLong,
}

/// Reads one line into `buf`, keeping at most `max` bytes of it in memory.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> Line {
    buf.clear();
    let mut over = false;
    loop {
        let chunk = match reader.fill_buf().await {
            Ok(c) => c,
            Err(_) => return Line::End,
        };
        if chunk.is_empty() {
            return if over { Line::TooLong } else if buf.is_empty() { Line::End } else { Line::Whole };
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        if !over {
            if buf.len() + take > max {
                over = true;
                buf.clear();
                buf.shrink_to_fit();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        reader.consume(take);
        if done {
            return if over { Line::TooLong } else { Line::Whole };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_from_the_editor_becomes_the_text_ls_code_takes() {
        let mut pictures = Vec::new();
        let text = prompt_text(
            &json!([
                { "type": "text", "text": "Fix the bug in this file" },
                { "type": "resource_link", "uri": "file:///C:/work/site/src/app.ts", "name": "app.ts" },
                { "type": "resource", "resource": { "uri": "file:///home/me/notes.md", "text": "remember the edge case", "mimeType": "text/markdown" } },
                { "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" },
                { "type": "audio", "data": "AAAA" }
            ]),
            &mut pictures,
        );
        assert!(text.starts_with("Fix the bug in this file\n\n(See the file C:/work/site/src/app.ts)\n\nFrom /home/me/notes.md:\n```\nremember the edge case\n```\n\n\""), "{text}");
        assert!(pictures.len() == 1 && pictures[0].extension().unwrap() == "png" && pictures[0].is_file());
        let _ = std::fs::remove_file(&pictures[0]);
        assert_eq!(prompt_text(&json!([]), &mut pictures), "");
    }

    #[test]
    fn the_task_list_is_the_plan_and_steps_have_a_kind() {
        let plan = plan_of("[x] Look at the page\n[>] Add the form\n[ ] Test it\nnot a task");
        assert_eq!(plan["entries"], json!([
            { "content": "Look at the page", "priority": "medium", "status": "completed" },
            { "content": "Add the form", "priority": "medium", "status": "in_progress" },
            { "content": "Test it", "priority": "medium", "status": "pending" }
        ]));
        assert_eq!(kind_of(&Access::Read, "Read src/app.ts"), "read");
        assert_eq!(kind_of(&Access::Read, "Search for \"login\""), "search");
        assert_eq!(kind_of(&Access::Write { inside_project: true }, "Edit src/app.ts"), "edit");
        assert_eq!(kind_of(&Access::Shell, "Run npm test"), "execute");
        assert_eq!(kind_of(&Access::Web, "Web search: rust"), "search");
        assert_eq!(kind_of(&Access::Web, "Fetch https://example.com"), "fetch");
        assert_eq!(kind_of(&Access::Mcp, "MCP docs: query"), "other");
        assert_eq!(mode_id(PermissionMode::AutoEdit), "auto-edit");
        assert_eq!(modes_value(PermissionMode::Plan)["currentModeId"], "plan");
        let options = config_options(PermissionMode::Full, "m2", &[("m1".into(), "Model One".into()), ("m2".into(), "Model Two".into())]);
        assert_eq!((options[0]["id"].as_str(), options[0]["currentValue"].as_str(), options[0]["options"].as_array().map(Vec::len)), (Some("mode"), Some("full"), Some(4)));
        assert_eq!((options[1]["category"].as_str(), options[1]["currentValue"].as_str(), options[1]["options"][1]["name"].as_str()), (Some("model"), Some("m2"), Some("Model Two")));
        assert_eq!(config_options(PermissionMode::Ask, "", &[]).as_array().map(Vec::len), Some(1), "with no models there is no model choice");
        let here = std::env::current_dir().unwrap();
        assert_eq!(location_of("Read Cargo.toml", &here), Some(here.join("Cargo.toml").display().to_string()));
        assert_eq!(location_of("Edit Cargo.toml (3 lines)", &here), Some(here.join("Cargo.toml").display().to_string()));
        assert!(location_of("Run cargo test", &here).is_none() && location_of("Read no-such-file.txt", &here).is_none());
        // A file about to be made has a place too, and so has one that is written over.
        assert_eq!(location_of("Create no-such-file.txt", &here), Some(here.join("no-such-file.txt").display().to_string()));
        assert_eq!(location_of("Create image no-such-logo.png", &here), Some(here.join("no-such-logo.png").display().to_string()));
        assert_eq!(location_of("Rewrite Cargo.toml", &here), Some(here.join("Cargo.toml").display().to_string()));
        assert!(location_of("Create src", &here).is_none(), "a folder is not a file to open");
    }

    #[test]
    fn a_file_address_from_the_editor_is_read_as_a_path() {
        assert_eq!(path_of("file:///C:/work/site/src/app.ts"), "C:/work/site/src/app.ts");
        assert_eq!(path_of("file:///C:/My%20Project/a%23b.ts"), "C:/My Project/a#b.ts");
        assert_eq!(path_of("file:///c%3A/work/app.ts#L10"), "c:/work/app.ts");
        assert_eq!(path_of("file:///home/me/notes.md?line=3#L3"), "/home/me/notes.md");
        assert_eq!(path_of("file://localhost/home/me/a.txt"), "/home/me/a.txt");
        assert_eq!(path_of("file://server/share/a.txt"), "//server/share/a.txt");
        assert_eq!(path_of("file:///home/me/caf%C3%A9%2"), "/home/me/café%2", "a stray percent sign stays as it is");
        assert_eq!(path_of("https://example.com/a%20b"), "https://example.com/a%20b", "only file addresses are paths");
        let mut pictures = Vec::new();
        assert_eq!(prompt_text(&json!([{ "type": "resource_link", "uri": "file:///C:/My%20Project/app.ts#L4", "name": "app.ts" }]), &mut pictures), "(See the file C:/My Project/app.ts)");
    }

    #[test]
    fn servers_from_the_editor_are_programs_to_start_and_others_are_passed_over() {
        let (taken, passed_over) = editor_servers(Some(&json!([
            { "name": "docs", "command": "node", "args": ["server.mjs", "--stdio"], "env": [{ "name": "KEY", "value": "v" }, { "name": "bad" }] },
            { "type": "http", "name": "web", "url": "https://example.com/mcp", "headers": [] },
            { "type": "sse", "name": "old-web", "url": "https://example.com/sse", "headers": [] },
            { "name": "empty", "command": "  ", "args": [], "env": [] },
            { "command": "npx", "args": [], "env": [] }
        ])));
        assert_eq!(taken.keys().map(String::as_str).collect::<Vec<_>>(), ["docs", "editor-5"]);
        let docs = &taken["docs"];
        assert_eq!((docs.command.as_deref(), docs.args.as_slice(), docs.env.get("KEY").map(String::as_str), docs.env.len(), docs.url.as_deref()), (Some("node"), ["server.mjs".to_string(), "--stdio".to_string()].as_slice(), Some("v"), 1, None));
        assert_eq!(passed_over, ["web", "old-web", "empty"]);
        assert!(editor_servers(None).0.is_empty() && editor_servers(Some(&json!("nonsense"))).0.is_empty());
    }

    #[test]
    fn a_change_to_a_file_is_told_whole_with_where_it_starts() {
        let dir = std::env::temp_dir().join(format!("lscode-acp-edit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let edit = crate::tools::file_edit("edit_file", &json!({ "path": "a.txt", "old_string": "three", "new_string": "3" }), &dir).unwrap();
        assert_eq!((edit.old.as_deref(), edit.new.as_str(), edit.line), (Some("one\ntwo\nthree\n"), "one\ntwo\n3\n", Some(3)));
        let (diff, at) = diff_of(&edit);
        assert_eq!((diff["type"].as_str(), diff["oldText"].as_str(), diff["newText"].as_str(), at["line"].as_u64()), (Some("diff"), Some("one\ntwo\nthree\n"), Some("one\ntwo\n3\n"), Some(3)));
        assert_eq!(diff["path"], at["path"]);
        assert!(std::path::Path::new(at["path"].as_str().unwrap()).is_absolute());
        // A file that is not there yet has no text before.
        let new = crate::tools::file_edit("write_file", &json!({ "path": "b.txt", "content": "hello\n" }), &dir).unwrap();
        assert_eq!((new.old.as_deref(), new.new.as_str(), new.line), (None, "hello\n", Some(1)));
        assert!(diff_of(&new).0["oldText"].is_null());
        // One that is written over has; and a step that changes no file has no change to tell.
        let over = crate::tools::file_edit("write_file", &json!({ "path": "a.txt", "content": "one\n2\n" }), &dir).unwrap();
        assert_eq!((over.old.as_deref(), over.line), (Some("one\ntwo\nthree\n"), Some(2)));
        assert!(crate::tools::file_edit("read_file", &json!({ "path": "a.txt" }), &dir).is_none());
        assert!(crate::tools::file_edit("edit_file", &json!({ "path": "a.txt", "old_string": "not there", "new_string": "x" }), &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn always_is_offered_only_where_it_is_remembered() {
        let ask = PermissionMode::Ask;
        assert!(remembers_always(&Access::Write { inside_project: true }, None, false, ask));
        assert!(!remembers_always(&Access::Write { inside_project: false }, None, false, ask), "a change outside the project is asked about each time");
        assert!(!remembers_always(&Access::Write { inside_project: true }, None, true, ask), "what the guard holds is asked about each time");
        assert!(remembers_always(&Access::Shell, Some("cargo test"), false, ask));
        assert!(!remembers_always(&Access::Shell, Some("rm -rf build"), false, ask) && !remembers_always(&Access::Shell, Some("cargo test | tee log"), false, ask) && !remembers_always(&Access::Shell, None, false, ask));
        assert!(remembers_always(&Access::Mcp, None, false, ask) && !remembers_always(&Access::Mcp, None, false, PermissionMode::Plan));
        assert!(remembers_always(&Access::Browser, None, false, ask) && remembers_always(&Access::Server, None, false, ask));
        assert!(!remembers_always(&Access::Database, None, false, ask) && !remembers_always(&Access::Schedule, None, false, ask) && !remembers_always(&Access::Publish, None, false, ask));
    }

    #[test]
    fn a_saved_time_is_written_as_the_protocol_writes_times() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_time(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso_time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_time(1_735_689_599), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn a_remark_is_a_notice_with_a_short_title() {
        let one = notice_of("info", "There is nothing to summarize yet.");
        assert_eq!((one["sessionUpdate"].as_str(), one["severity"].as_str(), one["title"].as_str()), (Some("notice"), Some("info"), Some("There is nothing to summarize yet.")));
        assert!(one.get("description").is_none(), "one short line needs no more under it");
        let two = notice_of("warning", "\nThe race was stopped.\nNothing was changed.");
        assert_eq!((two["title"].as_str(), two["description"].as_str()), (Some("The race was stopped."), Some("The race was stopped.\nNothing was changed.")));
    }

    #[tokio::test]
    async fn a_line_from_the_editor_is_read_whole_or_passed_over_when_too_long() {
        let mut input: &[u8] = b"{\"a\":1}\n0123456789012345678901234567890123456789\n{\"b\":2}\nlast";
        let mut buf = Vec::new();
        assert!(matches!(read_line(&mut input, &mut buf, 16).await, Line::Whole) && buf == b"{\"a\":1}\n");
        assert!(matches!(read_line(&mut input, &mut buf, 16).await, Line::TooLong) && buf.is_empty());
        assert!(matches!(read_line(&mut input, &mut buf, 16).await, Line::Whole) && buf == b"{\"b\":2}\n", "the line after a long one is read from its start");
        assert!(matches!(read_line(&mut input, &mut buf, 16).await, Line::Whole) && buf == b"last");
        assert!(matches!(read_line(&mut input, &mut buf, 16).await, Line::End));
    }
}
