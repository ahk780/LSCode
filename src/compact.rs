//! Making room in a long conversation without losing the thread.
//!
//! A model can only be sent so much. When a conversation nears that limit, room is made in steps,
//! the cheapest first:
//!
//! 1. **Clear old output.** The results of commands and file reads from long ago are replaced by a
//!    short note of what they were. No model is asked, nothing is paraphrased, and the model can run
//!    the tool again if it needs the output. Often this is enough.
//! 2. **Summarize the older part.** Only if step 1 was not enough. The most recent stretch of the
//!    conversation is kept word for word; everything before it is folded into one running summary,
//!    which is updated each time instead of being written again from scratch.
//! 3. **Put back what the work depends on.** A summary is prose, and prose forgets particulars. So
//!    the facts LS Code can know for certain are kept by LS Code itself and attached after every
//!    summary: which files were changed, which commands were run and whether they worked, the task
//!    list, the skills that were loaded, and the current contents of the files being worked on.
//!
//! Everything that is summarized away is first written, word for word, to a file beside the saved
//! session, and the model is told where: an exact earlier detail can always be looked up.

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::Msg;

/// A rough count of tokens in some text. Good enough for deciding when to act; the server's own
/// count is used whenever there is one.
pub fn tokens_of(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

/// Zero-allocation byte-length estimate of a JSON value, avoiding `Value::to_string()` heap churn.
fn json_byte_len(v: &Value) -> u64 {
    match v {
        Value::Null => 4,
        Value::Bool(b) => if *b { 4 } else { 5 },
        Value::Number(_) => 8,
        Value::String(s) => s.len() as u64 + 2,
        Value::Array(a) => 2 + a.iter().map(|x| json_byte_len(x) + 1).sum::<u64>(),
        Value::Object(m) => 2 + m.iter().map(|(k, x)| k.len() as u64 + 4 + json_byte_len(x)).sum::<u64>(),
    }
}

pub fn tokens_of_msg(m: &Msg) -> u64 {
    8 + match m {
        Msg::User { content } => tokens_of(content),
        Msg::Images { content, images } => tokens_of(content) + 1000 * images.len() as u64,
        Msg::Assistant { content, tool_calls, reasoning_details } => {
            tokens_of(content) + tool_calls.iter().map(|c| 10 + tokens_of(&c.name) + tokens_of(&c.arguments)).sum::<u64>() + reasoning_details.iter().map(|v| json_byte_len(v).div_ceil(4)).sum::<u64>()
        }
        Msg::Tool { content, .. } => tokens_of(content),
    }
}

pub fn tokens_of_all(msgs: &[Msg]) -> u64 {
    msgs.iter().map(tokens_of_msg).sum()
}

pub fn tokens_of_tools(defs: &[crate::api::ToolDef]) -> u64 {
    defs.iter().map(|d| 16 + tokens_of(&d.name) + tokens_of(&d.description) + json_byte_len(&d.parameters).div_ceil(4)).sum()
}

/// Results that are instructions or state rather than output, and are never cleared.
/// (`todo` is handled specially: the latest `todo` call/result is always kept, while superseded older ones are collapsed.)
const KEPT_TOOLS: &[&str] = &["skill", "remember", "ask_user"];
const CLEARED_MARK: &str = "[Cleared to save space";
/// Output shorter than this is not worth clearing.
const MIN_CLEAR_CHARS: usize = 600;
/// Minimum tool-call argument payload size before inspecting for clearable long strings.
const MIN_ARGS_CLEAR_CHARS: usize = 1600;

#[derive(Debug, Default, PartialEq)]
pub struct Cleared {
    /// How many pieces of output were cleared.
    pub count: usize,
    pub freed_tokens: u64,
    /// Raw file paths of `read_file` results that were cleared, so callers can evict only those
    /// entries from `read_cache` instead of wiping unaffected files still active in context.
    pub cleared_read_paths: Vec<String>,
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    crate::tools::clip(line, max)
}

/// Extracts a concise target hint (file path, shell command, query, or url) from a tool call's JSON arguments
/// so cleared `Msg::Tool` stubs remind the model *which* file or command was cleared.
fn call_target_hint(args_str: &str) -> Option<String> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(args_str) else { return None };
    for key in ["path", "command", "pattern", "query", "url", "name"] {
        if let Some(s) = map.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let line = s.lines().next().unwrap_or(s).trim();
            return Some(crate::tools::clip(line, 72));
        }
    }
    if let Some(arr) = map.get("edits").and_then(Value::as_array) {
        let mut paths: Vec<&str> = Vec::new();
        for item in arr {
            if let Some(p) = item.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
        }
        if !paths.is_empty() {
            return Some(crate::tools::clip(&paths.join(", "), 72));
        }
    }
    if map.contains_key("patch") {
        let raw = crate::tools::apply_patch_raw_paths(&Value::Object(map));
        let mut paths: Vec<String> = Vec::new();
        for (p, _) in raw {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        if !paths.is_empty() {
            return Some(crate::tools::clip(&paths.join(", "), 72));
        }
    }
    None
}

/// Recursively replaces long string leaves (> 800 chars) inside nested JSON objects/arrays (including
/// `multi_edit`'s `edits: [{path, old_string, new_string}]` and large MCP payloads) while preserving
/// valid JSON structure and short metadata keys like `path`.
fn prune_json_strings(v: &mut Value) -> bool {
    match v {
        Value::String(s) => {
            if s.len() > 800 && !s.starts_with(CLEARED_MARK) {
                *s = format!("{CLEARED_MARK}: {} lines. It began: {}]", s.lines().count(), first_line(s, 120));
                return true;
            }
            false
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= prune_json_strings(item);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (_, val) in map.iter_mut() {
                changed |= prune_json_strings(val);
            }
            changed
        }
        _ => false,
    }
}

fn has_prunable_json_strings(v: &Value) -> bool {
    match v {
        Value::String(s) => s.len() > 800 && !s.starts_with(CLEARED_MARK),
        Value::Array(items) => items.iter().any(has_prunable_json_strings),
        Value::Object(map) => map.values().any(has_prunable_json_strings),
        _ => false,
    }
}

fn latest_todo_indices(msgs: &[Msg]) -> (Option<usize>, Option<usize>) {
    let last_call = msgs.iter().rposition(|m| {
        matches!(m, Msg::Assistant { tool_calls, .. } if tool_calls.iter().any(|c| c.name == "todo"))
    });
    let last_result = msgs.iter().rposition(|m| matches!(m, Msg::Tool { name, .. } if name == "todo"));
    (last_call, last_result)
}

fn protected_index(msgs: &[Msg], keep_recent: u64) -> usize {
    let mut seen = 0u64;
    let mut protected_from = msgs.len();
    for (i, m) in msgs.iter().enumerate().rev() {
        seen += tokens_of_msg(m);
        if seen > keep_recent {
            break;
        }
        protected_from = i;
    }
    protected_from
}

/// Extracts `(normalized_path, offset, limit)` for a `read_file` call, or modified paths for write/edit calls.
enum FileTouch {
    Read { path: String, offset: u64, limit: Option<u64> },
    Write(Vec<String>),
}

fn call_file_touch(name: &str, args_str: &str) -> Option<FileTouch> {
    let norm = |s: &str| {
        let p = s.trim().replace('\\', "/");
        let p = p.strip_prefix("./").unwrap_or(&p);
        if cfg!(windows) { p.to_ascii_lowercase() } else { p.to_string() }
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(args_str) else { return None };
    match name {
        "read_file" => {
            let path = map.get("path").and_then(Value::as_str).map(norm).filter(|s| !s.is_empty())?;
            let offset = map.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1);
            let limit = map.get("limit").and_then(Value::as_u64);
            Some(FileTouch::Read { path, offset, limit })
        }
        "write_file" | "edit_file" => {
            let path = map.get("path").and_then(Value::as_str).map(norm).filter(|s| !s.is_empty())?;
            Some(FileTouch::Write(vec![path]))
        }
        "multi_edit" => {
            let paths: Vec<String> = map
                .get("edits")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.get("path").and_then(Value::as_str).map(norm).filter(|s| !s.is_empty()))
                        .collect()
                })
                .unwrap_or_default();
            if paths.is_empty() { None } else { Some(FileTouch::Write(paths)) }
        }
        "apply_patch" => {
            let paths: Vec<String> = crate::tools::apply_patch_raw_paths(&Value::Object(map))
                .into_iter()
                .map(|(p, _)| norm(&p))
                .filter(|s| !s.is_empty())
                .collect();
            if paths.is_empty() { None } else { Some(FileTouch::Write(paths)) }
        }
        _ => None,
    }
}

/// Identifies `read_file` result indices whose snapshot is strictly superseded by a later:
/// 1. `edit_file` / `write_file` / `multi_edit` of the exact same path (invalidating stale pre-edit lines), OR
/// 2. `read_file` of the same path whose `(offset, limit)` covers the earlier slice (never collapsing
///    disjoint paginated slices like lines 1-200 followed by lines 201-400!).
fn superseded_read_indices(msgs: &[Msg]) -> std::collections::HashSet<usize> {
    let mut call_reads: HashMap<String, (String, u64, Option<u64>)> = HashMap::new();
    let mut later_writes: HashMap<String, usize> = HashMap::new();
    let mut later_reads: HashMap<String, Vec<(usize, u64, Option<u64>)>> = HashMap::new();
    for (i, m) in msgs.iter().enumerate() {
        if let Msg::Assistant { tool_calls, .. } = m {
            for call in tool_calls {
                match call_file_touch(&call.name, &call.arguments) {
                    Some(FileTouch::Read { path, offset, limit }) => {
                        later_reads.entry(path.clone()).or_default().push((i, offset, limit));
                        call_reads.insert(call.id.clone(), (path, offset, limit));
                    }
                    Some(FileTouch::Write(paths)) => {
                        for p in paths {
                            later_writes.insert(p, i);
                        }
                    }
                    None => {}
                }
            }
        }
    }
    let covers = |later_off: u64, later_lim: Option<u64>, prev_off: u64, prev_lim: Option<u64>| -> bool {
        if later_off > prev_off {
            return false;
        }
        match (later_lim, prev_lim) {
            (None, _) => true,
            (Some(ll), Some(pl)) => later_off.saturating_add(ll) >= prev_off.saturating_add(pl),
            (Some(_), None) => false,
        }
    };
    let mut stale = std::collections::HashSet::new();
    for (i, m) in msgs.iter().enumerate() {
        if let Msg::Tool { tool_call_id, name, content } = m {
            if name == "read_file" && content.len() >= MIN_CLEAR_CHARS && !content.starts_with(CLEARED_MARK) {
                if let Some((path, off, lim)) = call_reads.get(tool_call_id) {
                    let written_later = later_writes.get(path).is_some_and(|&wi| wi > i);
                    let reread_later = later_reads
                        .get(path)
                        .is_some_and(|list| list.iter().any(|&(ri, roff, rlim)| ri > i && covers(roff, rlim, *off, *lim)));
                    if written_later || reread_later {
                        stale.insert(i);
                    }
                }
            }
        }
    }
    stale
}

/// Read-only estimate of how many tokens `clear_old_output` would free, without cloning `msgs`.
pub fn estimate_clearable(msgs: &[Msg], keep_recent: u64) -> u64 {
    let protected_from = protected_index(msgs, keep_recent);
    let (last_todo_call, last_todo_res) = latest_todo_indices(msgs);
    let stale_reads = superseded_read_indices(msgs);
    let mut freed = 0u64;
    for (i, m) in msgs.iter().enumerate() {
        let in_old = i < protected_from;
        match m {
            Msg::Tool { name, content, .. } => {
                if stale_reads.contains(&i) {
                    freed += tokens_of(content).saturating_sub(28);
                } else if in_old && name == "todo" {
                    if Some(i) != last_todo_res && content.len() > 140 && !content.starts_with(CLEARED_MARK) {
                        freed += tokens_of(content).saturating_sub(20);
                    }
                } else if in_old && !KEPT_TOOLS.contains(&name.as_str()) && content.len() >= MIN_CLEAR_CHARS && !content.starts_with(CLEARED_MARK) {
                    freed += tokens_of(content).saturating_sub(32);
                }
            }
            Msg::Images { images, .. } if in_old => {
                freed += 1000 * images.len() as u64;
            }
            Msg::Assistant { tool_calls, reasoning_details, .. } if in_old => {
                if !reasoning_details.is_empty() {
                    freed += reasoning_details.iter().map(|v| json_byte_len(v).div_ceil(4)).sum::<u64>();
                }
                for call in tool_calls {
                    if call.name == "todo" && Some(i) != last_todo_call && call.arguments.len() > 200 && !call.arguments.contains(CLEARED_MARK) {
                        freed += tokens_of(&call.arguments).saturating_sub(20);
                    } else if call.arguments.len() > MIN_ARGS_CLEAR_CHARS && !call.arguments.contains(CLEARED_MARK) {
                        if let Ok(v) = serde_json::from_str::<Value>(&call.arguments) {
                            if has_prunable_json_strings(&v) {
                                freed += tokens_of(&call.arguments).saturating_sub(65);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    freed
}

/// Step 1. Replaces old tool output, superseded `todo` snapshots, superseded pre-edit/re-read
/// `read_file` outputs, old pictures, old `reasoning_details`, and long bodies in old tool calls
/// (including nested `multi_edit` hunks) with short target-aware notes, leaving the newest
/// `keep_recent` tokens of the conversation word for word (except strictly superseded stale reads).
/// What the model said and what the user said is never touched.
pub fn clear_old_output(msgs: &mut [Msg], keep_recent: u64) -> Cleared {
    let mut out = Cleared::default();
    let protected_from = protected_index(msgs, keep_recent);
    let (last_todo_call, last_todo_res) = latest_todo_indices(msgs);
    let stale_reads = superseded_read_indices(msgs);
    // Collect call_id -> target hint (and raw read_file path) before mutating tool call arguments.
    let mut hints: HashMap<String, String> = HashMap::new();
    let mut read_paths: HashMap<String, String> = HashMap::new();
    for m in msgs.iter() {
        if let Msg::Assistant { tool_calls, .. } = m {
            for call in tool_calls {
                if let Some(h) = call_target_hint(&call.arguments) {
                    hints.insert(call.id.clone(), h);
                }
                if call.name == "read_file" {
                    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&call.arguments) {
                        if let Some(p) = map.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                            read_paths.insert(call.id.clone(), p.to_string());
                        }
                    }
                }
            }
        }
    }
    for (i, m) in msgs.iter_mut().enumerate() {
        let in_old = i < protected_from;
        let is_stale_read = stale_reads.contains(&i);
        if !in_old && !is_stale_read {
            continue;
        }
        let mut touched = false;
        let before = match m {
            Msg::User { .. } => continue,
            Msg::Tool { name, content, .. } => {
                if is_stale_read {
                    // Always collapse superseded reads so the model never acts on stale line numbers.
                } else if name == "todo" {
                    if Some(i) == last_todo_res || content.len() <= 140 || content.starts_with(CLEARED_MARK) {
                        continue;
                    }
                } else if KEPT_TOOLS.contains(&name.as_str()) || content.len() < MIN_CLEAR_CHARS || content.starts_with(CLEARED_MARK) {
                    continue;
                }
                tokens_of_msg(m)
            }
            Msg::Assistant { tool_calls, reasoning_details, .. } => {
                let any_todo = Some(i) != last_todo_call && tool_calls.iter().any(|c| c.name == "todo" && c.arguments.len() > 200 && !c.arguments.contains(CLEARED_MARK));
                let any_big = tool_calls.iter().any(|c| c.arguments.len() > MIN_ARGS_CLEAR_CHARS);
                if !any_todo && !any_big && reasoning_details.is_empty() {
                    continue;
                }
                tokens_of_msg(m)
            }
            Msg::Images { .. } => tokens_of_msg(m),
        };
        match m {
            Msg::Tool { tool_call_id, name, content } => {
                if name == "read_file" {
                    if let Some(rp) = read_paths.get(tool_call_id) {
                        if !out.cleared_read_paths.contains(rp) {
                            out.cleared_read_paths.push(rp.clone());
                        }
                    }
                }
                if is_stale_read {
                    let target = hints.get(tool_call_id).map(|h| format!(" ({h})")).unwrap_or_default();
                    let lines = content.lines().count();
                    *content = format!("{CLEARED_MARK}: superseded read_file{target}, {lines} lines — newer read/edit later in session.]");
                } else if name == "todo" {
                    *content = format!("{CLEARED_MARK}: superseded todo snapshot — see latest todo state.]");
                } else {
                    let lines = content.lines().count();
                    let target = hints.get(tool_call_id).map(|h| format!(" ({h})")).unwrap_or_default();
                    *content = format!(
                        "{CLEARED_MARK}: {name}{target}, {lines} line{} ({}).]",
                        if lines == 1 { "" } else { "s" },
                        first_line(content, 80)
                    );
                }
                touched = true;
            }
            Msg::Images { content, images } => {
                let n = images.len();
                *m = Msg::User { content: format!("{content}\n{CLEARED_MARK}: {n} picture{} shown here.]", if n == 1 { "" } else { "s" }) };
                touched = true;
            }
            Msg::Assistant { tool_calls, reasoning_details, .. } => {
                if !reasoning_details.is_empty() {
                    reasoning_details.clear();
                    touched = true;
                }
                for call in tool_calls.iter_mut() {
                    if call.name == "todo" && Some(i) != last_todo_call && call.arguments.len() > 200 && !call.arguments.contains(CLEARED_MARK) {
                        call.arguments = serde_json::json!({ "note": format!("{CLEARED_MARK}: superseded todo update]") }).to_string();
                        touched = true;
                        continue;
                    }
                    if call.arguments.len() > MIN_ARGS_CLEAR_CHARS {
                        let Ok(mut val) = serde_json::from_str::<Value>(&call.arguments) else { continue };
                        if prune_json_strings(&mut val) {
                            call.arguments = val.to_string();
                            touched = true;
                        }
                    }
                }
            }
            Msg::User { .. } => {}
        }
        if touched {
            let after = tokens_of_msg(m);
            if after < before {
                out.count += 1;
                out.freed_tokens += before - after;
            }
        }
    }
    out
}

/// Fallback gateway image limits when no provider/model metadata is available.
/// Prefer `ImageBudget::for_model(model_id, model_info)` so each provider and model gets its
/// researched capacity instead of a one-size-fits-all constant.
pub const DEFAULT_MAX_ACTIVE_IMAGES: usize = 12;
pub const DEFAULT_MAX_ACTIVE_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const DEFAULT_MAX_SINGLE_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// Research-backed per-provider and per-model image payload budget.
///
/// - `max_images`: active images kept in conversation history at once.
/// - `max_total_bytes`: combined base64 data-URL byte length (~1.33x raw image bytes, matching
///   the JSON request body).
/// - `max_single_raw_bytes`: maximum raw file size on disk accepted for one image.
///
/// Always overridden by explicit server-advertised limits on `ModelInfo` (`max_images`,
/// `max_image_bytes`, `max_single_image_bytes`) when present, and intersected with any tighter
/// per-model ceiling learned adaptively from runtime `model_rejected` / `413` responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageBudget {
    pub max_images: usize,
    pub max_total_bytes: usize,
    pub max_single_raw_bytes: u64,
    pub profile: &'static str,
}

impl Default for ImageBudget {
    fn default() -> Self {
        Self {
            max_images: DEFAULT_MAX_ACTIVE_IMAGES,
            max_total_bytes: DEFAULT_MAX_ACTIVE_IMAGE_BYTES,
            max_single_raw_bytes: DEFAULT_MAX_SINGLE_IMAGE_BYTES,
            profile: "gateway",
        }
    }
}

impl ImageBudget {
    /// Returns the researched vision payload budget for `model_id` (and optional `ModelInfo`).
    pub fn for_model(model_id: &str, info: Option<&crate::api::ModelInfo>) -> Self {
        const MB: usize = 1024 * 1024;
        const MB_U64: u64 = 1024 * 1024;
        const GATEWAY_MAX_IMAGES: usize = 16;
        const GATEWAY_MAX_BYTES: usize = 20 * MB;
        const GATEWAY_MAX_SINGLE: u64 = 10 * MB_U64;

        let id_lc = model_id.trim().to_ascii_lowercase();
        let provider_lc = info.map(|m| m.provider.trim().to_ascii_lowercase()).unwrap_or_default();
        let team_provider_lc = info.map(|m| m.team_provider.trim().to_ascii_lowercase()).unwrap_or_default();
        let sub_lc = info.map(|m| m.subscription.trim().to_ascii_lowercase()).unwrap_or_default();
        let ctx = info.map(|m| m.context_length).unwrap_or(0);
        let is_local = info.is_some_and(|m| m.local) || id_lc.starts_with("local:");

        // Direct provider profiles based on official vision API count & inline payload caps
        // (with headroom reserved for conversation text, tool schemas, and JSON framing):
        // - Groq: max 5 images, strict 4 MB total base64 payload
        // - Fireworks: up to 120 images, strict <10 MB total base64 payload
        // - Together: max 10 images, 10 MB per image
        // - Anthropic: up to 100 images (>20 clamps resolution to 2000px), 32-128 MB direct, 5 MB/image
        // - OpenAI: ~50 images practical, 50 MB request body, 20 MB/image
        // - Google Gemini: high count, strict 20 MB inline JSON request body
        // - DeepSeek: high count, 48-64 MiB inline payload, 32 MiB/image
        // - xAI Grok: context-bounded count, 25 MiB/image
        // - Mistral: Pixtral-12B max 8 images, newer models higher, 10-20 MB/image
        let direct_budget = |hint: &str, slug: &str| -> Option<Self> {
            if hint.contains("groq") {
                Some(Self { max_images: 5, max_total_bytes: 3_600_000, max_single_raw_bytes: 2_600_000, profile: "Groq" })
            } else if hint.contains("fireworks") {
                Some(Self { max_images: 16, max_total_bytes: 8_500_000, max_single_raw_bytes: 6 * MB_U64, profile: "Fireworks" })
            } else if hint.contains("together") {
                Some(Self { max_images: 10, max_total_bytes: 18 * MB, max_single_raw_bytes: 10 * MB_U64, profile: "Together" })
            } else if hint.contains("anthropic") || hint.contains("claude") {
                Some(Self { max_images: 20, max_total_bytes: 28 * MB, max_single_raw_bytes: 5 * MB_U64, profile: "Anthropic" })
            } else if hint.contains("openai") || hint.contains("codex") || hint.contains("copilot") {
                Some(Self { max_images: 24, max_total_bytes: 36 * MB, max_single_raw_bytes: 15 * MB_U64, profile: "OpenAI" })
            } else if hint.contains("google") || hint.contains("gemini") || hint.contains("agy") || hint.contains("antigravity") {
                Some(Self { max_images: 20, max_total_bytes: 16 * MB, max_single_raw_bytes: 12 * MB_U64, profile: "Google Gemini" })
            } else if hint.contains("deepseek") {
                Some(Self { max_images: 20, max_total_bytes: 32 * MB, max_single_raw_bytes: 15 * MB_U64, profile: "DeepSeek" })
            } else if hint.contains("xai") || hint.contains("grok") {
                Some(Self { max_images: 16, max_total_bytes: 24 * MB, max_single_raw_bytes: 15 * MB_U64, profile: "xAI" })
            } else if hint.contains("mistral") || slug.contains("pixtral") {
                let max_images = if slug.contains("pixtral-12b") { 8 } else { 12 };
                Some(Self { max_images, max_total_bytes: 18 * MB, max_single_raw_bytes: 10 * MB_U64, profile: "Mistral" })
            } else {
                None
            }
        };

        let clamp_to_gateway = |mut b: Self, profile: &'static str| -> Self {
            b.max_images = b.max_images.min(GATEWAY_MAX_IMAGES);
            b.max_total_bytes = b.max_total_bytes.min(GATEWAY_MAX_BYTES);
            b.max_single_raw_bytes = b.max_single_raw_bytes.min(GATEWAY_MAX_SINGLE);
            b.profile = profile;
            b
        };

        let mut budget = if is_local {
            if ctx >= 64_000 {
                Self { max_images: 6, max_total_bytes: 12 * MB, max_single_raw_bytes: 5 * MB_U64, profile: "local" }
            } else {
                Self { max_images: 4, max_total_bytes: 8 * MB, max_single_raw_bytes: 5 * MB_U64, profile: "local" }
            }
        } else if let Some(rest) = id_lc.strip_prefix("team:") {
            let upstream = rest.split_once('/').map(|(_, m)| m).unwrap_or(rest);
            let base = direct_budget(&team_provider_lc, upstream)
                .or_else(|| direct_budget(upstream, upstream))
                .unwrap_or_default();
            clamp_to_gateway(base, "team gateway")
        } else if let Some(rest) = id_lc.strip_prefix("openrouter:") {
            let base = direct_budget(rest, rest).unwrap_or(Self {
                max_images: 12,
                max_total_bytes: 18 * MB,
                max_single_raw_bytes: 10 * MB_U64,
                profile: "OpenRouter",
            });
            let mut b = clamp_to_gateway(base, "OpenRouter");
            b.max_total_bytes = b.max_total_bytes.min(18 * MB);
            b
        } else if let Some((prefix, rest)) = id_lc.split_once(':') {
            direct_budget(prefix, rest)
                .or_else(|| direct_budget(&provider_lc, rest))
                .or_else(|| direct_budget(&sub_lc, rest))
                .or_else(|| direct_budget(rest, rest))
                .unwrap_or_default()
        } else {
            // Unprefixed LessStrict cloud slug routed through LessStrict's gateway:
            // honor tighter model-family constraints (Gemini 20 MB inline, Claude 5 MB/img, Groq,
            // Fireworks, Together, Pixtral-12B) while staying inside safe proxy body limits.
            if id_lc.contains("groq") {
                Self { max_images: 5, max_total_bytes: 3_600_000, max_single_raw_bytes: 2_600_000, profile: "Groq (routed)" }
            } else if id_lc.contains("fireworks") {
                Self { max_images: 12, max_total_bytes: 8_500_000, max_single_raw_bytes: 6 * MB_U64, profile: "Fireworks (routed)" }
            } else if id_lc.contains("together") {
                Self { max_images: 10, max_total_bytes: 18 * MB, max_single_raw_bytes: 10 * MB_U64, profile: "Together (routed)" }
            } else if id_lc.contains("pixtral-12b") {
                Self { max_images: 8, max_total_bytes: 16 * MB, max_single_raw_bytes: 10 * MB_U64, profile: "Mistral (routed)" }
            } else if id_lc.contains("gemini") || id_lc.contains("neon") {
                Self { max_images: 16, max_total_bytes: 16 * MB, max_single_raw_bytes: 10 * MB_U64, profile: "Gemini (routed)" }
            } else if id_lc.contains("claude") || id_lc.contains("opus") || id_lc.contains("sonnet") || id_lc.contains("haiku") {
                Self { max_images: 16, max_total_bytes: 20 * MB, max_single_raw_bytes: 5 * MB_U64, profile: "Claude (routed)" }
            } else if !provider_lc.is_empty() {
                direct_budget(&provider_lc, &id_lc).map(|b| clamp_to_gateway(b, "gateway")).unwrap_or_default()
            } else {
                Self::default()
            }
        };

        // Small context windows (< 32k) cannot spare tens of thousands of vision tokens.
        if ctx > 0 && ctx < 32_000 {
            budget.max_images = budget.max_images.min(4);
            budget.max_total_bytes = budget.max_total_bytes.min(8 * MB);
        }

        // Explicit server-advertised overrides on ModelInfo always win when provided.
        let mut explicit_single = false;
        if let Some(m) = info {
            if let Some(n) = m.max_images.filter(|&n| n > 0) {
                budget.max_images = n;
                budget.profile = "model-advertised";
            }
            if let Some(b) = m.max_image_bytes.filter(|&b| b > 0) {
                budget.max_total_bytes = b;
                budget.profile = "model-advertised";
            }
            if let Some(s) = m.max_single_image_bytes.filter(|&s| s > 0) {
                budget.max_single_raw_bytes = s;
                budget.profile = "model-advertised";
                explicit_single = true;
            }
        }

        // Base64 expands raw bytes by ~4/3; ensure one accepted raw image fits inside total budget.
        if !explicit_single {
            let max_raw_from_total = ((budget.max_total_bytes as u64).saturating_mul(3) / 4).max(256 * 1024);
            budget.max_single_raw_bytes = budget.max_single_raw_bytes.min(max_raw_from_total);
        }
        budget
    }
}

/// What `trim_old_images` removed to keep the active request within vision & payload size limits.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimmedImages {
    pub images_dropped: usize,
    pub bytes_freed: usize,
    pub freed_tokens: u64,
}

/// Counts total active `Msg::Images` entries and their combined base64 payload bytes.
pub fn image_payload_stats(msgs: &[Msg]) -> (usize, usize) {
    let mut count = 0usize;
    let mut bytes = 0usize;
    for m in msgs {
        if let Msg::Images { images, .. } = m {
            count += images.len();
            bytes += images.iter().map(String::len).sum::<usize>();
        }
    }
    (count, bytes)
}

/// Drops older raw base64 images from `msgs` while preserving their filenames/captions and keeping
/// the newest images up to `max_images` and `max_bytes`. Passing `0` strips every image cleanly
/// (used for text-only summarizers and final fallback after a model rejects attached images).
pub fn trim_old_images(msgs: &mut [Msg], max_images: usize, max_bytes: usize) -> TrimmedImages {
    let mut out = TrimmedImages::default();
    let mut kept_images = 0usize;
    let mut kept_bytes = 0usize;
    let mut exhausted = false;

    for m in msgs.iter_mut().rev() {
        let Msg::Images { content, images } = m else { continue };
        let orig_count = images.len();
        if orig_count == 0 {
            continue;
        }
        let msg_bytes: usize = images.iter().map(String::len).sum();

        if max_images == 0 || max_bytes == 0 {
            let note = format!(
                "{content}\n{CLEARED_MARK}: {orig_count} image{} omitted to fit model limits — call view_image again if needed.]",
                if orig_count == 1 { "" } else { "s" }
            );
            *m = Msg::User { content: note };
            out.images_dropped += orig_count;
            out.bytes_freed += msg_bytes;
            out.freed_tokens += 1000 * orig_count as u64;
            continue;
        }

        if !exhausted && kept_images + orig_count <= max_images && kept_bytes + msg_bytes <= max_bytes {
            kept_images += orig_count;
            kept_bytes += msg_bytes;
            continue;
        }

        // If this is the very newest image turn and it alone exceeds the cap, keep as many newest
        // images from this batch as fit (always keeping at least the single newest image unless
        // `max_images == 0`), so the model can still see what it just requested.
        if kept_images == 0 {
            let mut keep_rev: Vec<String> = Vec::new();
            let mut batch_bytes = 0usize;
            for img in images.iter().rev() {
                let sz = img.len();
                let fits = keep_rev.len() < max_images && batch_bytes + sz <= max_bytes;
                if fits || keep_rev.is_empty() {
                    batch_bytes += sz;
                    keep_rev.push(img.clone());
                }
            }
            keep_rev.reverse();
            let dropped = orig_count.saturating_sub(keep_rev.len());
            if dropped > 0 {
                let freed = msg_bytes.saturating_sub(batch_bytes);
                let note = format!(
                    "{content}\n{CLEARED_MARK}: {dropped} earlier image{} in this batch omitted to stay within request size limits — call view_image on one image at a time if needed.]",
                    if dropped == 1 { "" } else { "s" }
                );
                *content = note;
                *images = keep_rev;
                out.images_dropped += dropped;
                out.bytes_freed += freed;
                out.freed_tokens += 1000 * dropped as u64;
            }
            kept_images += images.len();
            kept_bytes += batch_bytes;
            exhausted = true;
            continue;
        }

        // Older turn that pushes active images over count or byte limits: mark budget exhausted
        // so we strictly preserve a contiguous newest window (never keeping stale turns out of order).
        exhausted = true;
        let note = format!(
            "{content}\n{CLEARED_MARK}: {orig_count} earlier image{} omitted to stay within request size limits — call view_image again if you need to re-inspect.]",
            if orig_count == 1 { "" } else { "s" }
        );
        *m = Msg::User { content: note };
        out.images_dropped += orig_count;
        out.bytes_freed += msg_bytes;
        out.freed_tokens += 1000 * orig_count as u64;
    }

    out
}

/// Step 2. Where the part that is kept word for word begins: the newest `tail_tokens` of the
/// conversation, starting on a message that can open a conversation (never in the middle of a tool
/// call and its result). `msgs.len()` means nothing is kept apart.
pub fn tail_start(msgs: &[Msg], tail_tokens: u64) -> usize {
    let mut seen = 0u64;
    let mut cut = msgs.len();
    for (i, m) in msgs.iter().enumerate().rev() {
        seen += tokens_of_msg(m);
        if seen > tail_tokens {
            break;
        }
        cut = i;
    }
    // A result needs the call it answers; move forward to a message that stands by itself.
    while cut < msgs.len() && matches!(msgs[cut], Msg::Tool { .. }) {
        cut += 1;
    }
    // At least the opening must be summarized; if it would not be, nothing is kept apart.
    if cut <= 1 { msgs.len() } else { cut }
}

/// What the model is asked to write. `previous` is the running summary, when there is one: it is
/// brought up to date instead of being written again, so that old details are not worn away.
pub fn summary_request(previous: bool, focus: &str) -> String {
    let mut s = String::new();
    if previous {
        s.push_str("The conversation above begins with the summary so far and continues with what happened since. Bring the summary up to date. Keep everything in it that is still true, word for word where it is exact (paths, names, numbers, error messages, the user's instructions); change only what the later conversation changed, and add what happened since. Do not drop something because it is old.\n\n");
    } else {
        s.push_str("The conversation above is getting too long to continue as it is. Write a summary that another engineer could pick the work up from, with nothing important lost.\n\n");
    }
    s.push_str(
        "Use these headings, in this order:\n\
## What the user wants\nThe task in the user's own words where they matter, and every standing instruction, constraint and preference they gave (how to work, what not to touch, style, tools to use or avoid). These must survive exactly.\n\
## Done so far\nWhat was built, changed or decided, with the reason for each decision that someone might otherwise undo. Give paths.\n\
## What was learned\nFacts about the project that will be needed again: where things are, how it is built, run and tested, what does not work and why.\n\
## State right now\nWhat is half-finished or broken at this moment. Quote error messages and failing output exactly, not in your own words.\n\
## Next\nThe remaining steps, in order. Mark anything that is a guess or has not been checked as such; do not make an open question sound settled.\n\n\
Be specific and complete: exact file paths, function names, commands, numbers. Do not address the user, do not add commentary, and do not call any tool.",
    );
    if !focus.trim().is_empty() {
        s.push_str(&format!("\n\nThe user asked for this in particular to be kept in full: {}", focus.trim()));
    }
    s
}

/// What LS Code knows for certain about the session, kept by LS Code and not by any summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ledger {
    /// Files written or edited: path as the model gave it, what was done, how many times. Oldest first.
    #[serde(default)]
    pub files: Vec<FileNote>,
    /// The most recent commands and whether each worked.
    #[serde(default)]
    pub commands: VecDeque<CommandNote>,
    /// Skills loaded in this session, in the order they were first loaded.
    #[serde(default)]
    pub skills: Vec<String>,
    /// The task list as the model last set it: (text, status).
    #[serde(default)]
    pub tasks: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileNote {
    pub path: String,
    pub created: bool,
    pub times: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommandNote {
    pub command: String,
    pub ok: bool,
}

const MAX_FILES: usize = 200;
const MAX_COMMANDS: usize = 25;

impl Ledger {
    /// Notes what a tool call did. Only calls that went through count.
    pub fn note(&mut self, tool: &str, args: &Value, ok: bool) {
        let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let record_file = |files: &mut Vec<FileNote>, raw_path: &str, created: bool| {
            let path = raw_path.trim().replace('\\', "/");
            if path.is_empty() {
                return;
            }
            let existing = files.iter().position(|f| f.path == path);
            let mut note = match existing {
                Some(i) => files.remove(i),
                None => FileNote { path, created, times: 0 },
            };
            note.times += 1;
            files.push(note);
            if files.len() > MAX_FILES {
                files.remove(0);
            }
        };
        match tool {
            "write_file" | "edit_file" if ok => {
                let Some(path) = text("path") else { return };
                record_file(&mut self.files, path, tool == "write_file");
            }
            "multi_edit" if ok => {
                if let Some(arr) = args.get("edits").and_then(Value::as_array) {
                    let mut seen = Vec::new();
                    for item in arr {
                        if let Some(p) = item.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                            let norm = p.replace('\\', "/");
                            if !seen.contains(&norm) {
                                seen.push(norm.clone());
                                record_file(&mut self.files, &norm, false);
                            }
                        }
                    }
                }
            }
            "apply_patch" if ok => {
                let mut seen = Vec::new();
                for (p, created) in crate::tools::apply_patch_raw_paths(args) {
                    let norm = p.replace('\\', "/");
                    if !seen.contains(&norm) {
                        seen.push(norm.clone());
                        record_file(&mut self.files, &norm, created);
                    }
                }
            }
            "shell" => {
                let Some(command) = text("command") else { return };
                self.commands.push_back(CommandNote { command: crate::tools::clip(command.lines().next().unwrap_or(""), 160), ok });
                while self.commands.len() > MAX_COMMANDS {
                    self.commands.pop_front();
                }
            }
            _ => {}
        }
    }

    pub fn loaded_skill(&mut self, name: &str) {
        let name = name.trim().to_string();
        if !name.is_empty() && !self.skills.contains(&name) && self.skills.len() < 40 {
            self.skills.push(name);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.commands.is_empty() && self.skills.is_empty() && self.tasks.is_empty()
    }

    /// The files worked on most recently, newest first.
    pub fn recent_files(&self, n: usize) -> Vec<&str> {
        self.files.iter().rev().take(n).map(|f| f.path.as_str()).collect()
    }

    /// The record as the model reads it.
    pub fn text(&self) -> String {
        let mut s = String::new();
        if !self.files.is_empty() {
            s.push_str("Files changed in this session (recorded by LS Code as it happened, most recent last):\n");
            for f in &self.files {
                s.push_str(&format!("- {}  ({}{})\n", f.path, if f.created { "written" } else { "edited" }, if f.times > 1 { format!(", {} times", f.times) } else { String::new() }));
            }
        }
        if !self.commands.is_empty() {
            s.push_str("\nMost recent commands (recorded by LS Code, oldest first):\n");
            for c in &self.commands {
                s.push_str(&format!("- [{}] {}\n", if c.ok { "worked" } else { "failed" }, c.command));
            }
        }
        if !self.tasks.is_empty() {
            s.push_str("\nThe task list as you last set it:\n");
            for (t, status) in &self.tasks {
                s.push_str(&format!("{} {t}\n", match status.as_str() { "done" => "[x]", "doing" => "[>]", _ => "[ ]" }));
            }
        }
        s.trim_end().to_string()
    }
}

/// Something put back after a summary: a skill's instructions, or a file as it is now.
pub struct Attachment {
    pub title: String,
    pub body: String,
}

const SKILL_BUDGET: usize = 24_000;
const FILE_BUDGET: usize = 40_000;
const PER_FILE: usize = 10_000;
const FILES_ATTACHED: usize = 5;

/// The current contents of the files worked on most recently, so the model does not have to find
/// and read them again. Only files inside the project are read, and each is cut to a sane size.
#[allow(dead_code)]
pub fn file_attachments(ledger: &Ledger, cwd: &Path, guard: impl Fn(String) -> String) -> Vec<Attachment> {
    file_attachments_with_budget(ledger, cwd, FILE_BUDGET, guard)
}

pub fn file_attachments_with_budget(ledger: &Ledger, cwd: &Path, budget: usize, guard: impl Fn(String) -> String) -> Vec<Attachment> {
    file_attachments_excluding(ledger, cwd, budget, &std::collections::HashSet::new(), guard)
}

pub fn file_attachments_excluding(
    ledger: &Ledger,
    cwd: &Path,
    budget: usize,
    skip_canonical: &std::collections::HashSet<std::path::PathBuf>,
    guard: impl Fn(String) -> String,
) -> Vec<Attachment> {
    let mut out = Vec::new();
    let mut left = budget.min(FILE_BUDGET);
    let per_file = PER_FILE.min(left.max(500));
    let root = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    for path in ledger.recent_files(FILES_ATTACHED * 2) {
        if out.len() >= FILES_ATTACHED || left < 500 {
            break;
        }
        let full = crate::tools::resolve(cwd, path);
        let Ok(real) = full.canonicalize() else { continue };
        if skip_canonical.contains(&real) {
            continue;
        }
        if !real.starts_with(&root) || !real.is_file() || std::fs::metadata(&real).map(|m| m.len() > 400_000).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&real) else { continue };
        let lines = text.lines().count();
        let body = guard(crate::tools::clip_middle(&text, per_file.min(left)));
        left = left.saturating_sub(body.len());
        out.push(Attachment { title: format!("{path} as it is on disk now ({lines} line{})", if lines == 1 { "" } else { "s" }), body });
    }
    out
}

/// The instructions of the skills that were loaded, so they are still followed after a summary.
#[allow(dead_code)]
pub fn skill_attachments(ledger: &Ledger, load: impl Fn(&str) -> Option<String>) -> (Vec<Attachment>, Vec<String>) {
    skill_attachments_with_budget(ledger, SKILL_BUDGET, load)
}

pub fn skill_attachments_with_budget(ledger: &Ledger, budget: usize, load: impl Fn(&str) -> Option<String>) -> (Vec<Attachment>, Vec<String>) {
    skill_attachments_excluding(ledger, budget, &std::collections::HashSet::new(), load)
}

pub fn skill_attachments_excluding(
    ledger: &Ledger,
    budget: usize,
    skip_skills: &std::collections::HashSet<String>,
    load: impl Fn(&str) -> Option<String>,
) -> (Vec<Attachment>, Vec<String>) {
    let (mut out, mut left_out, mut left) = (Vec::new(), Vec::new(), budget.min(SKILL_BUDGET));
    for name in &ledger.skills {
        if skip_skills.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        match load(name) {
            Some(body) if body.len() <= left => {
                left -= body.len();
                out.push(Attachment { title: format!("The {name} skill you loaded earlier. Its instructions still apply"), body });
            }
            Some(_) => left_out.push(name.clone()),
            None => {}
        }
    }
    (out, left_out)
}

/// The message that takes the place of everything that was summarized.
pub fn rebuilt(summary: &str, ledger: &Ledger, attachments: &[Attachment], skills_left_out: &[String], archive: Option<&Path>, goal: Option<&[String]>, kept_tail: bool) -> String {
    let mut s = String::from("The earlier part of this session was summarized to save space. The summary:\n\n");
    s.push_str(summary.trim());
    if let Some(criteria) = goal.filter(|c| !c.is_empty()) {
        s.push_str("\n\n---\nThe goal's finish line, which a judge will hold the work to:\n");
        for c in criteria {
            s.push_str(&format!("- {c}\n"));
        }
    }
    if !ledger.is_empty() {
        s.push_str("\n\n---\n");
        s.push_str(&ledger.text());
    }
    for a in attachments {
        s.push_str(&format!("\n\n---\n{}:\n\n{}", a.title, a.body));
    }
    if !skills_left_out.is_empty() {
        s.push_str(&format!("\n\n---\nYou had also loaded these skills: {}. Load them again with the skill tool before doing the kind of work they cover.", skills_left_out.join(", ")));
    }
    if let Some(p) = archive {
        s.push_str(&format!(
            "\n\n---\nAvailable earlier text records are in {} (one message per line, as JSON). If you need an exact earlier detail, search that file with grep instead of guessing.",
            p.display()
        ));
    }
    s.push_str(if kept_tail { "\n\nThe most recent part of the conversation follows, exactly as it was. Continue from there." } else { "\n\nContinue from here." });
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ToolCall;
    use serde_json::json;

    fn user(t: &str) -> Msg {
        Msg::User { content: t.to_string() }
    }
    fn said(t: &str) -> Msg {
        Msg::Assistant { content: t.to_string(), tool_calls: vec![], reasoning_details: vec![] }
    }
    fn called(id: &str, name: &str, args: Value) -> Msg {
        Msg::Assistant { content: String::new(), tool_calls: vec![ToolCall { id: id.into(), name: name.into(), arguments: args.to_string() }], reasoning_details: vec![] }
    }
    fn result(id: &str, name: &str, text: &str) -> Msg {
        Msg::Tool { tool_call_id: id.into(), name: name.into(), content: text.to_string() }
    }

    fn long(word: &str, lines: usize) -> String {
        (0..lines).map(|i| format!("{word} line {i} of the output, long enough to matter")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn old_output_is_cleared_and_what_people_said_is_not() {
        let mut msgs = vec![
            user("Find why the build fails. Never touch the vendor folder."),
            called("1", "shell", json!({ "command": "cargo build" })),
            result("1", "shell", &long("error[E0308]", 200)),
            called("2", "skill", json!({ "name": "debug" })),
            result("2", "skill", &long("Skill instruction", 200)),
            called("3", "write_file", json!({ "path": "src/a.rs", "content": long("fn a()", 300) })),
            result("3", "write_file", "Wrote src/a.rs."),
            said("The build fails because of a type mismatch in src/a.rs, which I rewrote."),
            user("Good. Now run the tests."),
            called("4", "shell", json!({ "command": "cargo test" })),
            result("4", "shell", &long("test result", 120)),
        ];
        let before = tokens_of_all(&msgs);
        // The newest part (the test run) is protected.
        let cleared = clear_old_output(&mut msgs, 2_500);
        assert_eq!(cleared.count, 2, "the build output and the written file's text");
        assert!(cleared.freed_tokens > 3_000 && tokens_of_all(&msgs) + cleared.freed_tokens == before);
        let text = |m: &Msg| match m {
            Msg::Tool { content, .. } | Msg::User { content } => content.clone(),
            Msg::Assistant { content, tool_calls, .. } => format!("{content}{}", tool_calls.iter().map(|c| c.arguments.clone()).collect::<String>()),
            Msg::Images { content, .. } => content.clone(),
        };
        // The old build output is a note that says what it was and how it began.
        assert!(text(&msgs[2]).starts_with(CLEARED_MARK) && text(&msgs[2]).contains("200 lines") && text(&msgs[2]).contains("error[E0308] line 0"));
        // A skill's instructions are never cleared, however old.
        assert!(text(&msgs[4]).contains("Skill instruction line 199"));
        // The file's text is gone from the call, which is still valid JSON with its path.
        let args: Value = serde_json::from_str(&match &msgs[5] { Msg::Assistant { tool_calls, .. } => tool_calls[0].arguments.clone(), _ => String::new() }).unwrap();
        assert!(args["path"] == "src/a.rs" && args["content"].as_str().unwrap().starts_with(CLEARED_MARK));
        // What the user and the model said is word for word, and the newest output is whole.
        assert_eq!(text(&msgs[0]), "Find why the build fails. Never touch the vendor folder.");
        assert!(text(&msgs[7]).contains("type mismatch") && text(&msgs[10]).contains("test result line 119"));
        // Doing it again clears nothing more.
        assert_eq!(clear_old_output(&mut msgs, 2_500), Cleared::default());
    }

    #[test]
    fn the_kept_part_never_starts_in_the_middle_of_a_tool_call() {
        let msgs = vec![
            user("first"),
            said("answer one"),
            user("second"),
            called("1", "shell", json!({ "command": "ls" })),
            result("1", "shell", &long("file", 40)),
            said("done"),
            user("third"),
        ];
        // A budget that would cut right at the tool result moves forward to the next whole message.
        let at_result = tokens_of_all(&msgs[4..]);
        assert_eq!(tail_start(&msgs, at_result), 5);
        assert_eq!(tail_start(&msgs, at_result + tokens_of_msg(&msgs[3])), 3);
        assert_eq!(tail_start(&msgs, 12), 6);
        // Nothing fits: nothing is kept apart, everything is summarized.
        assert_eq!(tail_start(&msgs, 0), msgs.len());
        // The kept part always begins with something that can stand at the start.
        for budget in [0, 5, 50, 500, 5_000, 50_000] {
            let cut = tail_start(&msgs, budget);
            assert!(cut == msgs.len() || !matches!(msgs[cut], Msg::Tool { .. }), "budget {budget}");
            assert!(cut == msgs.len() || cut > 1, "at least the opening is summarized (budget {budget})");
        }
    }

    #[test]
    fn the_record_is_kept_by_the_program_not_by_the_summary() {
        let mut l = Ledger::default();
        l.note("write_file", &json!({ "path": "src\\new.rs", "content": "x" }), true);
        l.note("edit_file", &json!({ "path": "src/lib.rs" }), true);
        l.note("edit_file", &json!({ "path": "src/new.rs" }), true);
        l.note("edit_file", &json!({ "path": "src/failed.rs" }), false);
        l.note("shell", &json!({ "command": "cargo test\n--all" }), false);
        l.note("shell", &json!({ "command": "cargo build" }), true);
        l.note("read_file", &json!({ "path": "README.md" }), true);
        l.loaded_skill("debug");
        l.loaded_skill("debug");
        l.tasks = vec![("Fix the parser".into(), "done".into()), ("Add tests".into(), "doing".into())];
        // A change that did not go through is not recorded; a file touched again moves to the end.
        assert_eq!(l.files.iter().map(|f| (f.path.as_str(), f.created, f.times)).collect::<Vec<_>>(), vec![("src/lib.rs", false, 1), ("src/new.rs", true, 2)]);
        assert_eq!(l.recent_files(1), vec!["src/new.rs"]);
        assert_eq!(l.skills, vec!["debug".to_string()]);
        let t = l.text();
        assert!(t.contains("- src/new.rs  (written, 2 times)") && t.contains("- [failed] cargo test") && t.contains("- [worked] cargo build") && t.contains("[>] Add tests"), "{t}");
        // It survives being saved with the session.
        let back: Ledger = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back, l);
        // The list of commands stays short.
        for i in 0..100 {
            l.note("shell", &json!({ "command": format!("echo {i}") }), true);
        }
        assert!(l.commands.len() == MAX_COMMANDS && l.commands.back().unwrap().command == "echo 99");
    }

    #[test]
    fn what_takes_the_place_of_the_old_conversation_carries_everything_needed() {
        let dir = std::env::temp_dir().join(format!("lscode-compact-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn answer() -> u32 {\n    42\n}\n").unwrap();
        std::fs::write(dir.join("secret.env"), "API_KEY=abc").unwrap();
        let outside = std::env::temp_dir().join(format!("lscode-compact-outside-{}.txt", std::process::id()));
        std::fs::write(&outside, "not part of the project").unwrap();
        let mut l = Ledger::default();
        l.note("edit_file", &json!({ "path": "src/lib.rs" }), true);
        l.note("write_file", &json!({ "path": outside.display().to_string() }), true);
        l.note("write_file", &json!({ "path": "src/gone.rs" }), true);
        l.loaded_skill("debug");
        l.loaded_skill("huge");
        let files = file_attachments(&l, &dir, |t| t.replace("42", "[hidden]"));
        // Only the file inside the project that still exists is read back, and it goes through the secret firewall.
        assert_eq!(files.len(), 1);
        assert!(files[0].title.starts_with("src/lib.rs as it is on disk now (3 lines)") && files[0].body.contains("[hidden]") && !files[0].body.contains("42"));
        let (skills, left_out) = skill_attachments(&l, |n| Some(if n == "huge" { "x".repeat(SKILL_BUDGET + 1) } else { "No fix until you can say why.".to_string() }));
        assert!(skills.len() == 1 && left_out == vec!["huge".to_string()]);
        let all: Vec<Attachment> = skills.into_iter().chain(files).collect();
        let text = rebuilt("## What the user wants\nFix the build.", &l, &all, &left_out, Some(Path::new("/home/sam/.lscode/sessions/s_1.history.jsonl")), Some(&["cargo test passes".to_string()]), true);
        for want in ["## What the user wants", "cargo test passes", "- src/lib.rs  (edited)", "The debug skill you loaded earlier", "No fix until you can say why.", "pub fn answer()", "these skills: huge", "s_1.history.jsonl", "exactly as it was"] {
            assert!(text.contains(want), "missing {want:?} in\n{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn the_request_for_a_summary_asks_for_an_update_when_there_is_one_already() {
        let first = summary_request(false, "");
        let again = summary_request(true, "the database schema");
        assert!(first.contains("## What the user wants") && first.contains("Quote error messages") && !first.contains("Bring the summary up to date"));
        assert!(again.contains("Bring the summary up to date") && again.contains("Do not drop something because it is old") && again.contains("kept in full: the database schema"));
    }

    #[test]
    fn clears_nested_multi_edit_args_superseded_todos_stale_reads_and_reasoning() {
        let big_old = long("fn old_impl()", 60);
        let big_new = long("fn new_impl()", 60);
        let mut msgs = vec![
            user("Refactor auth and paginate data"),
            // 1. Old multi_edit with huge nested strings + reasoning_details
            Msg::Assistant {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "me1".into(),
                    name: "multi_edit".into(),
                    arguments: json!({ "edits": [{ "path": "src/auth.rs", "old_string": big_old, "new_string": big_new }] }).to_string(),
                }],
                reasoning_details: vec![json!({ "type": "thinking", "text": "x".repeat(2000) })],
            },
            result("me1", "multi_edit", "Applied 1 edit."),
            // 2. Superseded todo #1 vs latest todo #2
            called("td1", "todo", json!({ "items": (0..10).map(|i| json!({ "text": format!("Long step description number {i}"), "status": "pending" })).collect::<Vec<_>>() })),
            result("td1", "todo", &"Task list updated:\n".repeat(12)),
            // 3. Stale read of src/a.rs BEFORE an edit_file of src/a.rs (even if inside keep_recent!)
            called("r_a1", "read_file", json!({ "path": "src/a.rs", "offset": 1, "limit": 200 })),
            result("r_a1", "read_file", &long("stale_a_line", 40)),
            called("e_a", "edit_file", json!({ "path": "src/a.rs", "old_string": "x", "new_string": "y" })),
            result("e_a", "edit_file", "Edited src/a.rs."),
            // 4. Disjoint paginated reads of src/b.rs (lines 1-100 then 101-200) -> MUST NOT collapse slice 1!
            called("r_b1", "read_file", json!({ "path": "src/b.rs", "offset": 1, "limit": 100 })),
            result("r_b1", "read_file", &long("page1_b_line", 30)),
            called("r_b2", "read_file", json!({ "path": "src/b.rs", "offset": 101, "limit": 100 })),
            result("r_b2", "read_file", &long("page2_b_line", 30)),
            // 5. Latest todo stays untouched
            called("td2", "todo", json!({ "items": [{ "text": "Final step", "status": "done" }] })),
            result("td2", "todo", "Updated todo list (1 done)."),
        ];

        let keep_recent = tokens_of_all(&msgs[5..]); // Protect msgs[5..] except strictly superseded reads!
        let est = estimate_clearable(&msgs, keep_recent);
        assert!(est > 1_000, "estimate_clearable should reflect multi_edit + reasoning + stale read + old todo, got {est}");

        let cleared = clear_old_output(&mut msgs, keep_recent);
        assert!(cleared.count >= 4 && cleared.freed_tokens > 1_500, "{cleared:?}");

        // Nested multi_edit payload is pruned while preserving valid JSON and `path`.
        if let Msg::Assistant { tool_calls, reasoning_details, .. } = &msgs[1] {
            assert!(reasoning_details.is_empty(), "old reasoning_details must be cleared");
            let parsed: Value = serde_json::from_str(&tool_calls[0].arguments).expect("still valid JSON");
            assert_eq!(parsed["edits"][0]["path"], "src/auth.rs");
            assert!(parsed["edits"][0]["old_string"].as_str().unwrap().starts_with(CLEARED_MARK));
            assert!(parsed["edits"][0]["new_string"].as_str().unwrap().starts_with(CLEARED_MARK));
        } else {
            panic!("expected assistant msg");
        }
        // Old todo collapsed, latest todo kept intact.
        assert!(matches!(&msgs[4], Msg::Tool { content, .. } if content.starts_with(CLEARED_MARK)));
        assert!(matches!(&msgs[14], Msg::Tool { content, .. } if content.contains("Updated todo list")));
        // Stale pre-edit read of src/a.rs collapsed even inside keep_recent!
        assert!(matches!(&msgs[6], Msg::Tool { content, .. } if content.contains("superseded read_file (src/a.rs)")));
        // Disjoint paginated reads of src/b.rs BOTH preserved verbatim!
        assert!(matches!(&msgs[10], Msg::Tool { content, .. } if content.contains("page1_b_line")));
        assert!(matches!(&msgs[12], Msg::Tool { content, .. } if content.contains("page2_b_line")));
        // Idempotent on second run.
        assert_eq!(clear_old_output(&mut msgs, keep_recent), Cleared::default());
    }

    #[test]
    fn trim_old_images_enforces_count_and_byte_budgets_and_keeps_newest_batch() {
        let fake_img = |bytes: usize| format!("data:image/png;base64,{}", "A".repeat(bytes));
        // Mirror the exact 12-image / ~35 MB multi-turn PDF audit session that hit provider limits.
        let mut msgs = vec![
            user("Read this recovered data"),
            Msg::Images {
                content: "(Here are the images you asked to look at: p1.png, p2.png.)".into(),
                images: vec![fake_img(3_800_000), fake_img(3_900_000)],
            },
            Msg::Assistant { content: "Read CNIC".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() },
            Msg::Images {
                content: "(Here are the images you asked to look at: p3.png, p4.png.)".into(),
                images: vec![fake_img(2_100_000), fake_img(2_100_000)],
            },
            Msg::Assistant { content: "Read nikah p1".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() },
            Msg::Images {
                content: "(Here are the images you asked to look at: s0.png, s1.png.)".into(),
                images: vec![fake_img(3_100_000), fake_img(3_100_000)],
            },
            Msg::Assistant { content: "Zooming".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() },
            Msg::Images {
                content: "(Here are the images you asked to look at: s2.png, s3.png.)".into(),
                images: vec![fake_img(3_600_000), fake_img(3_600_000)],
            },
            Msg::Assistant { content: "Zooming p2".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() },
            Msg::Images {
                content: "(Here are the images you asked to look at: p2_s0.png, p2_s1.png.)".into(),
                images: vec![fake_img(2_500_000), fake_img(2_500_000)],
            },
        ];

        let (before_cnt, before_bytes) = image_payload_stats(&msgs);
        assert_eq!(before_cnt, 10);
        assert!(before_bytes > 30_000_000);

        let trimmed = trim_old_images(&mut msgs, 6, 10 * 1024 * 1024);
        assert_eq!(trimmed.images_dropped, 8, "all 4 older turns (8 images) dropped to fit 10 MB cap");
        assert!(trimmed.bytes_freed > 25_000_000);

        let (after_cnt, after_bytes) = image_payload_stats(&msgs);
        assert_eq!(after_cnt, 2, "newest turn's 2 images (5 MB) remain intact");
        assert!(after_bytes <= 10 * 1024 * 1024);
        assert!(matches!(&msgs[9], Msg::Images { images, .. } if images.len() == 2));
        // Older turns preserve filenames and note they can be re-opened via view_image.
        assert!(matches!(&msgs[1], Msg::User { content } if content.contains("p1.png, p2.png") && content.contains(CLEARED_MARK)));
        assert!(matches!(&msgs[7], Msg::User { content } if content.contains("s2.png, s3.png") && content.contains(CLEARED_MARK)));

        // Step-down recovery to 1 newest image (<= 4 MB) drops 1 from the newest batch cleanly.
        let step1 = trim_old_images(&mut msgs, 1, 4 * 1024 * 1024);
        assert_eq!(step1.images_dropped, 1);
        assert_eq!(image_payload_stats(&msgs).0, 1);

        // Full strip (0, 0) for summarizer / final fallback leaves zero raw images.
        let stripped = trim_old_images(&mut msgs, 0, 0);
        assert_eq!(stripped.images_dropped, 1);
        assert_eq!(image_payload_stats(&msgs), (0, 0));
    }

    #[test]
    fn image_budget_adapts_to_provider_model_context_and_server_overrides() {
        let mk = |v: Value| -> crate::api::ModelInfo { serde_json::from_value(v).unwrap() };

        // Direct Groq: strict 4 MB base64 cap & max 5 images (never 10 MB!).
        let groq = ImageBudget::for_model("groq:meta-llama/llama-4-scout-17b-16e-instruct", None);
        assert_eq!(groq.max_images, 5);
        assert!(groq.max_total_bytes <= 3_800_000);
        assert!(groq.max_single_raw_bytes <= 2_700_000);

        // Direct Fireworks: strict <10 MB base64 cap.
        let fw = ImageBudget::for_model("fireworks:accounts/fireworks/models/qwen2p5-vl", None);
        assert!(fw.max_images >= 12);
        assert!(fw.max_total_bytes < 10 * 1024 * 1024);

        // Direct Anthropic: 20 images, 28 MB total, 5 MB per-image API cap.
        let claude = ImageBudget::for_model("anthropic:claude-opus-5-5", None);
        assert_eq!(claude.max_images, 20);
        assert_eq!(claude.max_total_bytes, 28 * 1024 * 1024);
        assert_eq!(claude.max_single_raw_bytes, 5 * 1024 * 1024);

        // Direct OpenAI: generous 24 images / 36 MB / 15 MB per image.
        let openai = ImageBudget::for_model("openai:gpt-5", None);
        assert_eq!(openai.max_images, 24);
        assert_eq!(openai.max_total_bytes, 36 * 1024 * 1024);
        assert_eq!(openai.max_single_raw_bytes, 15 * 1024 * 1024);

        // Direct Gemini: stays under Google's 20 MB inline JSON cap.
        let gemini = ImageBudget::for_model("google:gemini-2.5-pro", None);
        assert_eq!(gemini.max_images, 20);
        assert_eq!(gemini.max_total_bytes, 16 * 1024 * 1024);

        // Direct Mistral: Pixtral-12B caps at 8 images, newer Mistral allows 12.
        assert_eq!(ImageBudget::for_model("mistral:pixtral-12b-2409", None).max_images, 8);
        assert_eq!(ImageBudget::for_model("mistral:mistral-large-latest", None).max_images, 12);

        // Routed LessStrict cloud slugs: DeepSeek Flash gets 12 images / 20 MB (fixes noisy 6-image trims
        // on tiny crops AND prevents 35 MB failures); Gemini Neon respects 16 MB; Claude respects 5 MB/img.
        let ds_routed = ImageBudget::for_model("deepseek-flash-latest", None);
        assert_eq!(ds_routed.max_images, 12);
        assert_eq!(ds_routed.max_total_bytes, 20 * 1024 * 1024);
        let neon = ImageBudget::for_model("gemini-4-neon", None);
        assert_eq!(neon.max_total_bytes, 16 * 1024 * 1024);
        let claude_routed = ImageBudget::for_model("claude-sonnet-4-5", None);
        assert_eq!(claude_routed.max_single_raw_bytes, 5 * 1024 * 1024);

        // Local models scale by context length to protect local VRAM.
        let local_small = ImageBudget::for_model("local:ollama/llava:7b", Some(&mk(json!({ "id": "local:ollama/llava:7b", "local": true, "context_length": 16384 }))));
        let local_big = ImageBudget::for_model("local:ollama/qwen2.5vl:32b", Some(&mk(json!({ "id": "local:ollama/qwen2.5vl:32b", "local": true, "context_length": 131072 }))));
        assert_eq!(local_small.max_images, 4);
        assert_eq!(local_big.max_images, 6);

        // OpenRouter & team-proxied models inherit tight upstream rules AND stay under gateway ceiling.
        let or_claude = ImageBudget::for_model("openrouter:anthropic/claude-sonnet-4", None);
        assert_eq!(or_claude.max_single_raw_bytes, 5 * 1024 * 1024);
        assert!(or_claude.max_total_bytes <= 18 * 1024 * 1024);
        let team_openai = ImageBudget::for_model("team:p1/gpt-5", Some(&mk(json!({ "id": "team:p1/gpt-5", "team_provider": "OpenAI" }))));
        assert!(team_openai.max_total_bytes <= 20 * 1024 * 1024);

        // Small-context cloud model (< 32k) automatically tightens image count.
        let small_ctx = ImageBudget::for_model("openai:gpt-4-vision-preview", Some(&mk(json!({ "id": "openai:gpt-4-vision-preview", "context_length": 16384 }))));
        assert_eq!(small_ctx.max_images, 4);

        // Explicit server-advertised overrides on ModelInfo always take priority.
        let custom = ImageBudget::for_model(
            "deepseek-flash-latest",
            Some(&mk(json!({
                "id": "deepseek-flash-latest",
                "context_length": 1000000,
                "max_images": 40,
                "max_image_bytes": 45000000,
                "max_single_image_bytes": 18000000
            }))),
        );
        assert_eq!(custom.max_images, 40);
        assert_eq!(custom.max_total_bytes, 45_000_000);
        assert_eq!(custom.max_single_raw_bytes, 18_000_000);
        assert_eq!(custom.profile, "model-advertised");
    }
}
