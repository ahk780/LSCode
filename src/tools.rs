//! The tools the model can call: files, search, commands and the web.
//!
//! Every call goes through two steps. `prepare` checks the arguments and describes what would
//! happen (with a diff for file changes) without touching anything, so the user can be asked first.
//! `execute` then does it.

use crate::proc::Quiet;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use globset::{Glob, GlobSetBuilder};
use ignore::{WalkBuilder, WalkState};
use serde_json::{Value, json};
use similar::TextDiff;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::api::{Api, Features, ToolDef};

const MAX_READ_LINES: usize = 2000;
const MAX_LINE_CHARS: usize = 2000;
const MAX_READ_CHARS: usize = 60_000;
const MAX_GREP_CHARS: usize = 30_000;
const MAX_OUTPUT_CHARS: usize = 30_000;
pub(crate) const SHELL_NO_OUTPUT: &str = "(finished with no output)";
pub(crate) const SHELL_BACKGROUND_PREFIX: &str = "Started as background job ";
const MAX_SHELL_STREAM_BYTES: usize = 9 * 1024 * 1024;
const DEFAULT_SHELL_TIMEOUT_MS: u64 = 120_000;
const MAX_SHELL_TIMEOUT_MS: u64 = 600_000;

#[derive(Clone)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub api: Api,
    pub cancel: CancellationToken,
    /// The session's background jobs.
    pub jobs: crate::background::Jobs,
    /// Whether this session's commands go through the user's proxy.
    pub proxy: crate::settings::ProxyMode,
    /// Optional throttled live progress callback (e.g. streaming last stdout line of a foreground shell command).
    pub progress: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

/// What a call needs permission for.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Access {
    /// Only looks at things. Never asks.
    Read,
    /// Changes a file. `inside_project` is false for paths outside the folder LS Code was started in.
    Write { inside_project: bool },
    /// Runs a command on this machine.
    Shell,
    /// Uses the LessStrict web tools. Never asks.
    Web,
    /// Calls a tool on one of the user's MCP servers. What it does is up to that server, so it asks.
    Mcp,
    /// Runs a command on one of the user's saved servers.
    Server,
    /// Puts files on the public web.
    Publish,
    /// Changes data in one of the user's saved databases.
    Database,
    /// Sets up (or removes) work that starts by itself later. Always asks, in every mode.
    Schedule,
    /// Works in the user's browser: opens pages, clicks, types, with the sites they are signed in to.
    Browser,
    /// Sends an outbound message through one of the user's connected messaging channels or webhooks.
    Channel,
}

#[derive(Debug, Clone)]
pub struct Prepared {
    /// One line for the transcript, e.g. "Edit src/main.rs".
    pub summary: String,
    /// What to show when asking: a diff or the command.
    pub detail: Option<String>,
    pub access: Access,
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub ok: bool,
    pub content: String,
}

impl ToolOutput {
    pub(crate) fn ok(content: impl Into<String>) -> Self {
        ToolOutput { ok: true, content: content.into() }
    }
    pub fn err(content: impl Into<String>) -> Self {
        ToolOutput { ok: false, content: content.into() }
    }
}

pub fn shell_name() -> &'static str {
    if cfg!(windows) { "PowerShell" } else { "bash" }
}

pub fn definitions(features: &Features, proxy: crate::settings::ProxyMode) -> Vec<ToolDef> {
    let mut tools = vec![
        ToolDef {
            name: "read_file".into(),
            description: "Read a text file as `<line> | <text>` (everything after `| ` is exact file content). Use offset/limit for large files.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "offset": { "type": "integer", "description": "1-based start line." },
                    "limit": { "type": "integer", "description": "Line count (default 2000)." },
                    "force": { "type": "boolean", "description": "Re-read even if unchanged in context." }
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "write_file".into(),
            description: "Create or overwrite a file (creates parent dirs). Use edit_file for small changes.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" }, "content": { "type": "string" } },
                "required": ["path", "content"]
            }),
        },
        ToolDef {
            name: "edit_file".into(),
            description: "Replace exact text in a file (read first). old_string must match uniquely unless replace_all=true.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolDef {
            name: "multi_edit".into(),
            description: "Atomically apply multiple exact replacements across one or more files in one call (all-or-nothing validation).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 40,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string" },
                                "old_string": { "type": "string" },
                                "new_string": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            },
                            "required": ["path", "old_string", "new_string"]
                        }
                    }
                },
                "required": ["edits"]
            }),
        },
        ToolDef {
            name: "apply_patch".into(),
            description: "Atomically add/update/move/delete files in one transactional patch. Format:\n*** Begin Patch\n*** Add File: p\n+line\n*** Update File: p\n*** Move to: q\n@@ anchor\n ctx\n-old\n+new\n*** Delete File: p\n*** End Patch\nUnified diffs (`--- a/x`, `+++ b/x`, `@@ ... @@`) also accepted.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "patch": { "type": "string" } },
                "required": ["patch"]
            }),
        },
        ToolDef {
            name: "list_dir".into(),
            description: "List immediate entries in a folder (default: project root).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        },
        ToolDef {
            name: "repo_map".into(),
            description: "One-shot repo overview: manifests, layout, and top structural symbols per key file. Call FIRST in an unfamiliar repo.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "cursor": { "type": "string", "description": "Next-page cursor." },
                    "query": { "type": "string", "description": "Prioritize symbol/file/import." },
                    "edited": { "type": "array", "items": { "type": "string" } },
                    "max_files": { "type": "integer", "description": "Default 45, max 120." }
                }
            }),
        },
        ToolDef {
            name: "glob".into(),
            description: "Find non-ignored files matching glob (e.g. `src/**/*.{ts,tsx}`), newest first.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "pattern": { "type": "string" }, "path": { "type": "string" } },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "grep".into(),
            description: "Search non-ignored file contents by Rust regex (or fixed string when literal=true). Supports negated globs like `*.ts,!*.test.ts`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "glob": { "type": "string" },
                    "case_insensitive": { "type": "boolean" },
                    "literal": { "type": "boolean" },
                    "multiline": { "type": "boolean" },
                    "output_mode": { "type": "string", "enum": ["content", "files_with_matches", "count"] },
                    "files_only": { "type": "boolean" },
                    "context_lines": { "type": "integer", "description": "0-10." },
                    "max_results": { "type": "integer", "description": "Default 100." }
                },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "shell".into(),
            description: format!(
                "Run a {} command starting in the project folder (do not cd there). Must exit without waiting for input; default timeout 120s. Set background=true for servers/watchers/long builds.{}",
                shell_name(),
                if cfg!(windows) { " PowerShell 5.1: chain with `;` (no `&&`); use PowerShell syntax, not bash." } else { "" }
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "description": { "type": "string", "description": "3-8 plain words starting with an -ing verb shown to the user (e.g. \"Running the tests\"); no flags or paths." },
                    "timeout_ms": { "type": "integer", "description": "Max 600000." },
                    "background": { "type": "boolean" }
                },
                "required": ["command", "description"]
            }),
        },
        ToolDef {
            name: "shell_output".into(),
            description: "Read incremental output & status of a background job; wait with wait_ms/until, or inspect retained logs non-destructively via tail_lines/grep.".into(),
            parameters: json!({ "type": "object", "properties": {
                "job": { "type": "integer" },
                "wait_ms": { "type": "integer", "description": "Max 600000." },
                "until": { "type": "string", "description": "Text/regex to wait for (default 30s)." },
                "tail_lines": { "type": "integer" },
                "grep": { "type": "string" }
            }, "required": ["job"] }),
        },
        ToolDef {
            name: "shell_stop".into(),
            description: "Stop a background job and its process tree when no longer needed.".into(),
            parameters: json!({ "type": "object", "properties": { "job": { "type": "integer" } }, "required": ["job"] }),
        },
    ];
    // The user's proxy, offered per command when they chose "when needed".
    match crate::settings::proxy_with(proxy) {
        Some((_, crate::settings::ProxyMode::WhenNeeded)) => {
            if let Some(shell) = tools.iter_mut().find(|t| t.name == "shell") {
                shell.parameters["properties"]["use_proxy"] = json!({
                    "type": "boolean",
                    "description": "Run this command's network traffic through the user's proxy. Set it when the user asks for the proxy, or when a site refuses, blocks or region-locks a direct connection. Leave it out otherwise."
                });
            }
        }
        Some((_, crate::settings::ProxyMode::Always)) => {
            if let Some(shell) = tools.iter_mut().find(|t| t.name == "shell") {
                shell.description.push_str(" Network traffic of these commands goes through the user's proxy; that is intended, do not try to bypass it.");
            }
        }
        _ => {}
    }
    if features.web_search {
        tools.push(ToolDef {
            name: "web_search".into(),
            description: "Search the web. Returns titles, addresses and short snippets. Use it for current information or documentation you are not sure about.".into(),
            parameters: json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] }),
        });
    }
    if features.web_fetch {
        tools.push(ToolDef {
            name: "web_fetch".into(),
            description: "Open a public web page and return its text. Large pages save a read_evidence handle or can be sliced with offset/search/max_chars.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "offset": { "type": "integer", "description": "Character offset to start reading from (default 0)." },
                    "max_chars": { "type": "integer", "description": "Maximum characters to return (default 24000, max 60000)." },
                    "search": { "type": "string", "description": "Optional text to jump to inside the fetched page." }
                },
                "required": ["url"]
            }),
        });
    }
    if features.media_image {
        tools.push(ToolDef {
            name: "generate_image".into(),
            description: "Create a picture with an image model and save it as a file in the project. Use it when the user asks for an image, or when the work needs one: an illustration, a logo, an icon, a hero picture or a placeholder photo for a page. Each picture costs the user a little money, so make what is needed and not variations. Write a full description in English: the subject, the setting, the style, the lighting. Put words that must appear in the picture in quotes. The file is saved as PNG.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "A full description of the picture, in English." },
                    "path": { "type": "string", "description": "Where to save it, for example public/images/hero.png." },
                    "shape": { "type": "string", "enum": ["square", "portrait", "landscape", "wide", "tall"], "description": "Default square. wide is 16:9, tall is 9:16." },
                    "count": { "type": "integer", "minimum": 1, "maximum": 4, "description": "How many pictures. Default 1. More are saved as name-2.png, name-3.png." }
                },
                "required": ["prompt", "path"]
            }),
        });
    }
    if features.media_video {
        tools.push(ToolDef {
            name: "generate_video".into(),
            description: "Create a short video clip with a video model and save it as an MP4 file in the project. Use it only when the user asks for a video or the work clearly needs one. It takes a few minutes and costs more than a picture. Describe what happens, the camera movement and the look, in English.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "What happens in the clip, in English." },
                    "path": { "type": "string", "description": "Where to save it, for example public/media/intro.mp4." },
                    "seconds": { "type": "integer", "minimum": 2, "maximum": 30, "description": "Length in seconds. Default 5; longer costs more." },
                    "shape": { "type": "string", "enum": ["wide", "tall", "square"], "description": "Default wide (16:9)." }
                },
                "required": ["prompt", "path"]
            }),
        });
    }
    tools
}

/// One of LS Code's tools by the name another coding program gives it.
///
/// Models are trained on the transcripts of many such programs and reach for those names now and
/// then: in one benchmark a run asked for `run_shell`, was told there is no such tool, and spent a
/// request finding the right one. The call is carried out as the tool that was plainly meant.
pub(crate) fn by_another_name(name: &str) -> Option<&'static str> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "run_shell" | "run_shell_command" | "shell_command" | "bash" | "run_bash" | "execute_bash" | "run_command" | "execute_command" | "exec_command" | "run_terminal_cmd" | "run_terminal_command" | "terminal" | "powershell" | "run_powershell" => "shell",
        "read" | "view_file" | "open_file" | "cat" | "file_read" | "readfile" | "get_file" | "read_text_file" => "read_file",
        "write" | "create_file" | "file_write" | "writefile" | "save_file" | "write_to_file" => "write_file",
        "edit" | "str_replace" | "replace_in_file" | "search_replace" | "file_edit" | "str_replace_in_file" => "edit_file",
        "multiedit" | "multi_edit_file" => "multi_edit",
        "apply_diff" | "patch_file" | "apply_file_patch" => "apply_patch",
        "ls" | "list_files" | "list_directory" | "listdir" | "list_dir_contents" => "list_dir",
        "search_files" | "ripgrep" | "rg" | "search_file_content" | "find_in_files" | "grep_search" => "grep",
        "find_files" | "file_search" | "glob_search" | "find_file" => "glob",
        "todo_write" | "todowrite" | "update_plan" | "write_todos" => "todo",
        _ => return None,
    })
}

/// A command without the `cd` to the project folder that a model put in front of it.
///
/// A command already starts in the project folder, and the tool says so, yet "cd C:\\work\\shop;
/// pytest" is what a model writes when it was told to run something in that folder. The step
/// changes nothing when it runs, and it costs the command its name: a user who allowed `pytest`
/// is asked about, or (with nobody there to ask) refused, a command that is `pytest`. Only a step
/// to the project folder itself is taken off, written plainly, and only from the front.
pub(crate) fn without_cd_to_project(cwd: &Path, command: &str) -> Option<String> {
    let mut rest = command.trim_start();
    let mut taken = false;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(word) = ["set-location", "chdir", "cd", "sl"].into_iter().find(|w| {
            lower.strip_prefix(w).is_some_and(|after| after.starts_with([' ', '\t']))
        }) else {
            break;
        };
        let mut after = rest[word.len()..].trim_start();
        for switch in ["-literalpath ", "-path ", "/d "] {
            if after.to_ascii_lowercase().starts_with(switch) {
                after = after[switch.len()..].trim_start();
            }
        }
        // The folder: in quotes, or up to the first space or separator.
        let (folder, tail) = match after.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let Some(end) = after[1..].find(q) else { break };
                (&after[1..1 + end], &after[end + 2..])
            }
            Some(_) => {
                let end = after.find([' ', '\t', ';', '&', '|']).unwrap_or(after.len());
                (&after[..end], &after[end..])
            }
            None => break,
        };
        // A folder the shell would work out for itself is not judged here.
        // Note: on Windows, 8.3 short paths like `C:\Users\RUNNER~1\...` legitimately contain `~`
        // inside a path segment, whereas shell tilde-expansion only applies to a leading `~`.
        if folder.is_empty() || folder.starts_with('~') || folder.contains(['$', '`', '%', '*', '?', '(', ')', '<', '>']) {
            break;
        }
        let tail = tail.trim_start();
        let Some(next) = tail.strip_prefix("&&").or_else(|| tail.strip_prefix(';')) else { break };
        if next.trim().is_empty() || !same_folder(&resolve_dir(cwd, folder), &anchor_cwd(cwd)) {
            break;
        }
        rest = next.trim_start();
        taken = true;
    }
    taken.then(|| rest.trim_end().to_string())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| {
        let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| clean_lexical(p));
        let s = resolved.to_string_lossy().replace('\\', "/");
        let s = s.strip_prefix("//?/").unwrap_or(&s).trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    plain(a) == plain(b)
}

/// The arguments of a file tool by the names LS Code uses, when the model used the names of
/// another program (`file_path` for `path`, `old_str` for `old_string`). Only an argument that is
/// missing is filled in, from one that this tool does not otherwise have.
pub(crate) fn usual_argument_names(tool: &str, args: &mut Value) {
    let Some(map) = args.as_object_mut() else { return };
    let mut take = |want: &str, others: &[&str]| {
        if map.contains_key(want) {
            return;
        }
        if let Some(found) = others.iter().find(|o| map.contains_key(**o)) {
            if let Some(v) = map.remove(*found) {
                map.insert(want.to_string(), v);
            }
        }
    };
    const PATHS: [&str; 6] = ["file_path", "filepath", "filename", "file", "target_file", "absolute_path"];
    match tool {
        "read_file" => take("path", &PATHS),
        "write_file" => {
            take("path", &PATHS);
            take("content", &["contents", "text", "file_text", "data"]);
        }
        "edit_file" => {
            take("path", &PATHS);
            take("old_string", &["old_str", "old_text", "old", "search"]);
            take("new_string", &["new_str", "new_text", "new", "replace", "replacement"]);
        }
        "list_dir" => take("path", &["dir", "directory", "dir_path", "folder", "target_directory"]),
        "shell" => take("command", &["cmd", "script", "command_line", "commandline", "bash_command"]),
        "grep" => {
            take("pattern", &["query", "regex", "search", "search_term"]);
            take("path", &["dir", "directory", "dir_path", "folder"]);
        }
        "glob" => {
            take("pattern", &["glob", "glob_pattern", "query", "file_pattern"]);
            take("path", &["dir", "directory", "dir_path", "folder"]);
        }
        "multi_edit" => {
            take("path", &PATHS);
            a_list_written_as_text(map, "edits");
            if let Some(edits) = map.get_mut("edits").and_then(Value::as_array_mut) {
                for item in edits.iter_mut() {
                    let Some(obj) = item.as_object_mut() else { continue };
                    if !obj.contains_key("path") {
                        if let Some(v) = PATHS.iter().find_map(|k| obj.remove(*k)) {
                            obj.insert("path".into(), v);
                        }
                    }
                    if !obj.contains_key("old_string") {
                        if let Some(v) = ["old_str", "old_text", "old", "search"].iter().find_map(|k| obj.remove(*k)) {
                            obj.insert("old_string".into(), v);
                        }
                    }
                    if !obj.contains_key("new_string") {
                        if let Some(v) = ["new_str", "new_text", "new", "replace", "replacement"].iter().find_map(|k| obj.remove(*k)) {
                            obj.insert("new_string".into(), v);
                        }
                    }
                }
            }
        }
        "todo" => {
            take("items", &["todos", "tasks", "steps", "list", "plan"]);
            a_list_written_as_text(map, "items");
            if let Some(items) = map.get_mut("items").and_then(Value::as_array_mut) {
                for item in items.iter_mut() {
                    // A step given as bare words is a step that is yet to be done.
                    if let Some(words) = item.as_str() {
                        *item = serde_json::json!({ "text": words, "status": "pending" });
                    }
                    let Some(step) = item.as_object_mut() else { continue };
                    if !step.contains_key("text") {
                        if let Some(v) = ["content", "task", "title", "step", "description", "name"].iter().find_map(|k| step.remove(*k)) {
                            step.insert("text".into(), v);
                        }
                    }
                    let status = step.get("status").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase().replace(['-', ' '], "_"));
                    let usual = match status.as_deref() {
                        Some("in_progress" | "inprogress" | "active" | "started" | "running" | "current") => Some("doing"),
                        Some("completed" | "complete" | "finished" | "closed") => Some("done"),
                        Some("todo" | "to_do" | "not_started" | "open" | "queued" | "waiting") => Some("pending"),
                        _ => None,
                    };
                    if let Some(usual) = usual {
                        step.insert("status".into(), Value::String(usual.into()));
                    }
                }
            }
        }
        _ => {}
    }
}

/// A list that a model sent as the text of a list (`"[{...}]"` in quotes) is the list.
fn a_list_written_as_text(map: &mut serde_json::Map<String, Value>, key: &str) {
    let Some(text) = map.get(key).and_then(Value::as_str) else { return };
    if let Ok(list @ Value::Array(_)) = serde_json::from_str::<Value>(text.trim()) {
        map.insert(key.to_string(), list);
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("Missing argument: {key}"))
}

fn arg_opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

fn clean_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn anchor_cwd(cwd: &Path) -> PathBuf {
    if cwd.is_absolute() {
        clean_lexical(cwd)
    } else if let Ok(cur) = std::env::current_dir() {
        clean_lexical(&cur.join(cwd))
    } else {
        clean_lexical(cwd)
    }
}

/// Joins `path` to the project folder and removes `.` and `..` without touching the disk.
/// Relative `cwd` values (such as `--cwd .`) are anchored to the process working directory first
/// so both relative project files and `..` escapes resolve accurately.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path.trim());
    let joined = if p.is_absolute() { p.to_path_buf() } else { anchor_cwd(cwd).join(p) };
    let plain = clean_lexical(&joined);
    if !p.is_absolute() {
        if let Some(meant) = past_the_folders_own_name(cwd, p, false) {
            return meant;
        }
    }
    plain
}

/// Like [`resolve`], for a place to look in: the project folder's own name alone means the folder.
pub fn resolve_dir(cwd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path.trim());
    if !p.is_absolute() {
        if let Some(meant) = past_the_folders_own_name(cwd, p, true) {
            return meant;
        }
    }
    resolve(cwd, path)
}

/// The file a path means when it starts with the project folder's own name.
///
/// A model that is told its project is `C:\work\shop` often asks for `shop/cart.py`, and for
/// `work/shop/cart.py`: in the runs of one benchmark that was the first step of two runs in three.
/// It was told the file does not exist, asked again in the same words, and only then left the
/// name out. Such a path now means what was meant, under three conditions that keep every path
/// that could be right as it is: the words in front are the last folders of the project's own
/// path, the project has nothing by the first of those names, and what comes after them exists.
/// A file that is yet to be made is therefore never moved (`shop/shop/__init__.py` in a project
/// `shop` stays where it was put).
fn past_the_folders_own_name(cwd: &Path, path: &Path, folder_itself: bool) -> Option<PathBuf> {
    use std::path::Component;
    let base = anchor_cwd(cwd);
    let parts: Vec<&std::ffi::OsStr> = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let first = parts.first()?;
    let own: Vec<&std::ffi::OsStr> = base.components().filter_map(|c| if let Component::Normal(name) = c { Some(name) } else { None }).collect();
    let same = |a: &std::ffi::OsStr, b: &std::ffi::OsStr| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    // The longest run of leading names that ends the project's own path: `shop`, or `work/shop`.
    let most = parts.len().min(own.len()).min(4);
    let lead = (1..=most).rev().find(|&k| parts[..k].iter().zip(&own[own.len() - k..]).all(|(a, b)| same(a, b)))?;
    if base.join(first).exists() {
        return None;
    }
    let rest: PathBuf = parts[lead..].iter().collect();
    if rest.as_os_str().is_empty() {
        return folder_itself.then_some(base);
    }
    let meant = base.join(rest);
    meant.exists().then_some(meant)
}

const MAX_READ_TEXT_BYTES: u64 = 20 * 1024 * 1024;

/// Canonicalizes the deepest existing ancestor of `path` and re-attaches remaining tail components,
/// stripping Windows `\\?\` verbatim prefixes so paths stay clean and symlink escapes are resolved.
pub(crate) fn canonical_or_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let base = loop {
        if let Ok(canon) = std::fs::canonicalize(&cur) {
            break canon;
        }
        let Some(name) = cur.file_name().map(|n| n.to_os_string()) else {
            return path.to_path_buf();
        };
        tail.push(name);
        if !cur.pop() {
            return path.to_path_buf();
        }
    };
    let mut out = strip_verbatim(base);
    for seg in tail.into_iter().rev() {
        out.push(seg);
    }
    out
}

pub(crate) fn strip_verbatim(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p
}

fn path_within(root: &Path, target: &Path) -> bool {
    if target.starts_with(root) {
        return true;
    }
    #[cfg(windows)]
    {
        let r = root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
        let t = target.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
        return t == r || t.starts_with(&format!("{r}/"));
    }
    #[cfg(not(windows))]
    false
}

/// Whether `path` is in the folder `cwd`, as written and once links are followed.
pub(crate) fn inside(cwd: &Path, path: &Path) -> bool {
    let abs_cwd = anchor_cwd(cwd);
    let abs_path = if path.is_absolute() {
        clean_lexical(path)
    } else if let Ok(cur) = std::env::current_dir() {
        clean_lexical(&cur.join(path))
    } else {
        clean_lexical(path)
    };
    if !path_within(&abs_cwd, &abs_path) {
        return false;
    }
    let canon_cwd = canonical_or_ancestor(&abs_cwd);
    let canon_path = canonical_or_ancestor(&abs_path);
    path_within(&canon_cwd, &canon_path)
}

/// A path as the user would write it: relative to the project when inside it.
pub fn display_path(cwd: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(cwd) {
        let shown = rel.to_string_lossy().replace('\\', "/");
        return if shown.is_empty() { ".".to_string() } else { shown };
    }
    #[cfg(windows)]
    {
        let c = cwd.to_string_lossy().replace('\\', "/");
        let c_trim = c.trim_end_matches('/');
        let p = path.to_string_lossy().replace('\\', "/");
        let p_trim = p.trim_end_matches('/');
        if p_trim.eq_ignore_ascii_case(c_trim) {
            return ".".to_string();
        }
        if p.len() > c_trim.len()
            && p.is_char_boundary(c_trim.len())
            && p[..c_trim.len()].eq_ignore_ascii_case(c_trim)
            && p.as_bytes().get(c_trim.len()) == Some(&b'/')
        {
            let rest = &p[c_trim.len() + 1..];
            return if rest.is_empty() { ".".to_string() } else { rest.to_string() };
        }
    }
    let shown = path.to_string_lossy().replace('\\', "/");
    if shown.is_empty() { ".".to_string() } else { shown }
}

/// A text file as it was read: the text the model works on, how the file stores it, and the bytes
/// it came from. A change is written back in the same encoding, so the lines that were not touched
/// keep their bytes (see `textenc`).
struct TextFile {
    text: String,
    enc: crate::textenc::Encoding,
    bytes: Vec<u8>,
}

fn read_text_file(path: &Path) -> Result<TextFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
    if meta.len() > MAX_READ_TEXT_BYTES {
        return Err(format!(
            "{} is too large to load into memory at once ({:.1} MB; limit 20 MB). Use read_file with offset/limit or grep/shell instead.",
            path.display(),
            meta.len() as f64 / 1_048_576.0
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
    let Some((text, enc)) = crate::textenc::decode(&bytes) else {
        return Err(format!("{} is a binary file and cannot be read as text.", path.display()));
    };
    Ok(TextFile { text, enc, bytes })
}

fn read_text(path: &Path) -> Result<String, String> {
    read_text_file(path).map(|f| f.text)
}

/// What write_file leaves on disk for `content`, and the text of it. A file that is already there
/// keeps its line endings and its encoding: the model writes `\n` and UTF-8, and rewriting a Windows
/// file that way would change every line of it. Text the old encoding cannot hold is written as UTF-8.
fn rewrite_image(existing: Option<&[u8]>, content: &str) -> (Vec<u8>, Option<String>) {
    let Some((old, enc)) = existing.and_then(crate::textenc::decode) else {
        return (content.as_bytes().to_vec(), None);
    };
    let text = crate::textenc::keep_line_endings(&old, content);
    let kept_endings = matches!(text, Cow::Owned(_));
    let (bytes, kept_enc) = match crate::textenc::encode(&text, enc) {
        Ok(bytes) => (bytes, !matches!(enc, crate::textenc::Encoding::Utf8)),
        Err(_) => (text.as_bytes().to_vec(), false),
    };
    let note = match (kept_endings, kept_enc) {
        (true, true) => Some(format!("kept its Windows line endings and its encoding, {}", enc.name())),
        (true, false) => Some("kept its Windows line endings".to_string()),
        (false, true) => Some(format!("kept its encoding, {}", enc.name())),
        (false, false) => None,
    };
    (bytes, note)
}

/// The bytes of a file write_file is about to replace. None when there is no ordinary file of a size worth reading.
fn existing_bytes(path: &Path) -> Option<Vec<u8>> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX_READ_TEXT_BYTES => std::fs::read(path).ok(),
        _ => None,
    }
}

fn io_reason(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "it does not exist".to_string(),
        std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        _ => e.to_string(),
    }
}

pub(crate) fn diff_text(old: &str, new: &str, name: &str) -> String {
    // This diff is what the user is shown of a change, never what is written, so it gets a time
    // limit: past it a rougher comparison, still correct, is shown. Measured, two files of 120,000
    // lines take about a second, so this is a guard for the unusual case and not a cure for one.
    let diff = TextDiff::configure().timeout(std::time::Duration::from_millis(1500)).diff_lines(old, new);
    let mut udiff = diff.unified_diff();
    udiff.context_radius(3).header(name, name);
    let text = udiff.to_string();
    let mut count = 0usize;
    let mut cut = None;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            count += 1;
            if count == 400 && cut.is_none() {
                cut = Some(idx);
            }
        }
    }
    if !text.is_empty() && !text.ends_with('\n') {
        count += 1;
    }
    if let Some(at) = cut {
        if count > 400 {
            return format!("{}\n... ({} more lines)", &text[..at], count - 400);
        }
    }
    text
}

enum TrimmedMatch {
    None,
    Unique(usize, usize),
    Ambiguous(Vec<usize>),
}

/// Finds a unique line-trimmed match when an exact substring missed only due to trailing spaces
/// or indentation drift. Handles an optional trailing `\n` on `old` cleanly without requiring a
/// blank line in `text`, returning `Unique(byte_start, byte_end)` when strictly one match exists
/// or `Ambiguous(line_numbers)` so callers can give an actionable disambiguation error.
fn unique_trimmed_line_span(text: &str, old: &str) -> TrimmedMatch {
    let (old_body, old_has_trailing_nl) = match old.strip_suffix('\n') {
        Some(b) => (b, true),
        None => (old, false),
    };
    let old_lines: Vec<&str> = old_body.split('\n').collect();
    // Require at least one non-whitespace line so blank blocks never match fuzzily.
    if old_lines.is_empty() || !old_lines.iter().any(|l| !l.trim().is_empty()) {
        return TrimmedMatch::None;
    }
    let old_trimmed: Vec<&str> = old_lines.iter().map(|l| l.trim()).collect();
    // Record `(byte_start, byte_end_without_nl)` for every line in `text`.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    for part in text.split('\n') {
        let end = pos + part.len();
        spans.push((pos, end));
        pos = end + 1;
    }
    if spans.len() < old_trimmed.len() {
        return TrimmedMatch::None;
    }
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for i in 0..=(spans.len() - old_trimmed.len()) {
        let matched = old_trimmed.iter().enumerate().all(|(j, want)| text[spans[i + j].0..spans[i + j].1].trim() == *want);
        if matched {
            let start = spans[i].0;
            let mut end = spans[i + old_trimmed.len() - 1].1;
            if old_has_trailing_nl && text.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            hits.push((i + 1, start, end));
        }
    }
    match hits.len() {
        0 => TrimmedMatch::None,
        1 => TrimmedMatch::Unique(hits[0].1, hits[0].2),
        _ => TrimmedMatch::Ambiguous(hits.into_iter().map(|(lno, _, _)| lno).collect()),
    }
}

fn leading_ws(line: &str) -> &str {
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    &line[..n]
}

/// How one indentation is written: only spaces, only tabs, or a mix (which is left alone).
#[derive(Clone, Copy, PartialEq, Eq)]
enum IndentKind {
    Spaces,
    Tabs,
    Mixed,
}

fn indent_kind(ws: &str) -> IndentKind {
    if ws.bytes().all(|b| b == b' ') {
        IndentKind::Spaces
    } else if ws.bytes().all(|b| b == b'\t') {
        IndentKind::Tabs
    } else {
        IndentKind::Mixed
    }
}

/// The new text with the indentation the file uses, for a match that was found only after ignoring
/// indentation. `matched` is the text of the file the old text stood for, line for line.
///
/// Two things can differ between what the model wrote and what the file has. The whole block can sit
/// deeper or shallower (the model left out the outer indentation): then every line moves by the same
/// amount. And the file can use tabs where the model wrote spaces, or the other way round: then each
/// level is converted, so a nested line gets two tabs and not a tab followed by four spaces, which
/// Python and Makefiles refuse.
fn reindent_replacement(old_n: &str, new_n: &str, matched: &str) -> String {
    let pairs: Vec<(&str, &str)> = old_n
        .split('\n')
        .zip(matched.split('\n'))
        .filter(|(o, f)| !o.trim().is_empty() && !f.trim().is_empty())
        .map(|(o, f)| (leading_ws(o), leading_ws(f.trim_end_matches('\r'))))
        .collect();
    let Some(&(old_indent, file_indent)) = pairs.first() else {
        return new_n.to_string();
    };
    let new_indent = new_n.lines().find(|l| !l.trim().is_empty()).map(leading_ws).unwrap_or("");
    if pairs.iter().all(|(o, f)| o == f) {
        return new_n.to_string();
    }
    // The kind each side really uses: an empty indentation says nothing, so look at every line.
    let side_kind = |it: &mut dyn Iterator<Item = &str>| -> Option<IndentKind> {
        let mut kind = None;
        for ws in it.filter(|ws| !ws.is_empty()) {
            let k = indent_kind(ws);
            match kind {
                None => kind = Some(k),
                Some(prev) if prev != k => return Some(IndentKind::Mixed),
                _ => {}
            }
        }
        kind
    };
    let model_kind = side_kind(&mut pairs.iter().map(|(o, _)| *o).chain(new_n.split('\n').filter(|l| !l.trim().is_empty()).map(leading_ws)));
    let disk_kind = side_kind(&mut pairs.iter().map(|(_, f)| *f));
    let convert = matches!((model_kind, disk_kind), (Some(IndentKind::Spaces), Some(IndentKind::Tabs)) | (Some(IndentKind::Tabs), Some(IndentKind::Spaces)));
    if !convert {
        // Same kind of indentation on both sides: check whether nested space widths drifted
        // (e.g. model wrote 4-space nesting on a 2-space file even when the anchor line is at col 0).
        if matches!((model_kind, disk_kind), (Some(IndentKind::Spaces), Some(IndentKind::Spaces))) {
            let base_old = old_indent.len() as isize;
            let base_file = file_indent.len() as isize;
            let mut scale: Option<(isize, isize)> = None;
            for &(o, f) in &pairs {
                let do_ = o.len() as isize - base_old;
                let df = f.len() as isize - base_file;
                if do_ > 0 && df > 0 && do_ != df {
                    if (df * 100 / do_) > 0 {
                        scale = Some((df, do_));
                        break;
                    }
                }
            }
            if let Some((num, den)) = scale {
                let all_consistent = pairs.iter().all(|&(o, f)| {
                    let do_ = o.len() as isize - base_old;
                    let df = f.len() as isize - base_file;
                    do_ <= 0 || (do_ * num == df * den)
                });
                if all_consistent {
                    return map_lines(new_n, |line| {
                        let ws = leading_ws(line);
                        let delta = ws.len() as isize - base_old;
                        let scaled = if delta >= 0 {
                            (base_file + (delta * num) / den).max(0) as usize
                        } else {
                            (base_file + delta).max(0) as usize
                        };
                        format!("{}{}", " ".repeat(scaled), &line[ws.len()..])
                    });
                }
            }
        }
        // Pure block shift (same width, shifted in or out).
        if file_indent == old_indent || new_indent == file_indent {
            return new_n.to_string();
        }
        return map_lines(new_n, |line| {
            if let Some(extra) = file_indent.strip_prefix(old_indent) {
                format!("{extra}{line}")
            } else if let Some(drop_prefix) = old_indent.strip_prefix(file_indent) {
                line.strip_prefix(drop_prefix).unwrap_or(line).to_string()
            } else {
                format!("{file_indent}{}", line.strip_prefix(old_indent).unwrap_or(line))
            }
        });
    }
    // How many spaces stand for one tab. First from two matched lines of different depth, then from
    // the steps the model's own text takes, then the usual four.
    let (spaces_of, tabs_of): (fn(&(&str, &str)) -> usize, fn(&(&str, &str)) -> usize) = if model_kind == Some(IndentKind::Spaces) {
        (|p| p.0.len(), |p| p.1.len())
    } else {
        (|p| p.1.len(), |p| p.0.len())
    };
    let mut unit = 0usize;
    'found: for a in &pairs {
        for b in &pairs {
            let (sa, sb, ta, tb) = (spaces_of(a), spaces_of(b), tabs_of(a), tabs_of(b));
            if tb > ta && sb > sa && (sb - sa) % (tb - ta) == 0 {
                unit = (sb - sa) / (tb - ta);
                break 'found;
            }
        }
    }
    if unit == 0 && model_kind == Some(IndentKind::Spaces) {
        let mut widths: Vec<usize> = old_n.split('\n').chain(new_n.split('\n')).filter(|l| !l.trim().is_empty()).map(|l| leading_ws(l).len()).collect();
        widths.sort_unstable();
        widths.dedup();
        unit = widths.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(0);
    }
    if unit == 0 {
        let (s0, t0) = (spaces_of(&pairs[0]), tabs_of(&pairs[0]));
        unit = if t0 > 0 && s0 % t0 == 0 && matches!(s0 / t0, 2 | 3 | 4 | 8) { s0 / t0 } else { 4 };
    }
    if model_kind == Some(IndentKind::Spaces) {
        // Spaces in the model's text, tabs in the file.
        let base_spaces = old_indent.len() as isize;
        let base_tabs = file_indent.len() as isize;
        map_lines(new_n, |line| {
            let ws = leading_ws(line);
            let delta = ws.len() as isize - base_spaces;
            // A step that is not a whole level (a continuation line aligned with spaces) keeps its rest as spaces.
            let levels = delta.div_euclid(unit as isize);
            let rest = delta.rem_euclid(unit as isize) as usize;
            let tabs = (base_tabs + levels).max(0) as usize;
            format!("{}{}{}", "\t".repeat(tabs), " ".repeat(if base_tabs + levels < 0 { 0 } else { rest }), &line[ws.len()..])
        })
    } else {
        // Tabs in the model's text, spaces in the file.
        let base_tabs = old_indent.len() as isize;
        let base_spaces = file_indent.len() as isize;
        map_lines(new_n, |line| {
            let ws = leading_ws(line);
            let tabs = ws.bytes().take_while(|b| *b == b'\t').count();
            let spaces = (base_spaces + (tabs as isize - base_tabs) * unit as isize).max(0) as usize;
            format!("{}{}{}", " ".repeat(spaces), &ws[tabs..], &line[ws.len()..])
        })
    }
}

/// `text` with every line that is not blank passed through `f`. Line breaks and a final one are kept.
fn map_lines(text: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            out.push_str(line);
        } else {
            out.push_str(&f(line));
        }
    }
    out
}

/// When `apply_edit` fails to locate `old_n`, finds the closest matching line window in the file
/// and formats a concise 3-5 line snippet with line numbers so the model can fix the edit in one
/// turn without burning tokens re-reading the entire file.
fn closest_match_hint(text: &str, old_n: &str) -> Option<String> {
    let file_lines: Vec<&str> = text.lines().collect();
    if file_lines.is_empty() || file_lines.len() > 25_000 {
        return None;
    }
    let old_nonempty: Vec<&str> = old_n.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if old_nonempty.is_empty() {
        return None;
    }
    fn split_tokens(s: &str) -> Vec<&str> {
        s.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|t| !t.is_empty()).collect()
    }
    let anchor = old_nonempty[0];
    let prefilter_tokens: Vec<&str> = old_nonempty
        .iter()
        .take(2)
        .flat_map(|l| split_tokens(l))
        .collect();
    let window = old_n.lines().count().clamp(1, 12);

    let line_sim = |a: &str, b: &str| -> f64 {
        let a = a.trim();
        let b = b.trim();
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        if a == b {
            return 1.0;
        }
        if a.contains(b) || b.contains(a) {
            let ratio = a.len().min(b.len()) as f64 / a.len().max(b.len()) as f64;
            return 0.55 + 0.4 * ratio;
        }
        let a_toks = split_tokens(a);
        let b_toks = split_tokens(b);
        if a_toks.is_empty() || b_toks.is_empty() {
            return 0.0;
        }
        let hits = a_toks.iter().filter(|t| b_toks.contains(t)).count();
        (2.0 * hits as f64) / (a_toks.len() + b_toks.len()) as f64
    };

    let mut best_idx: Option<usize> = None;
    let mut best_score = 0.0f64;
    for i in 0..file_lines.len() {
        let fl = file_lines[i].trim();
        let fl_next = file_lines.get(i + 1).map(|l| l.trim()).unwrap_or("");
        if !prefilter_tokens.is_empty() && !prefilter_tokens.iter().any(|t| fl.contains(t) || fl_next.contains(t)) {
            continue;
        }
        let mut score = line_sim(fl, anchor);
        if old_nonempty.len() > 1 {
            let mut sum = score;
            let mut count = 1usize;
            for (k, want) in old_nonempty.iter().skip(1).take(5).enumerate() {
                if let Some(cand) = file_lines.get(i + k + 1) {
                    sum += line_sim(cand, want);
                    count += 1;
                }
            }
            score = sum / count as f64;
        }
        if score > best_score {
            best_score = score;
            best_idx = Some(i);
        }
    }
    let idx = best_idx.filter(|_| best_score >= 0.45)?;
    let lo = idx.saturating_sub(1);
    let hi = (idx + window.min(5)).min(file_lines.len());
    let mut snippet = format!("\nClosest match near line {}:\n", idx + 1);
    for (offset, line) in file_lines[lo..hi].iter().enumerate() {
        let _ = writeln!(snippet, "{} | {}", lo + offset + 1, clip(line, 180));
    }
    Some(snippet.trim_end().to_string())
}

/// The line number read_file puts before a line (`12 | `), when `line` starts with one.
fn numbered_line(line: &str) -> Option<(u64, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let rest = line[digits..].strip_prefix(" |")?;
    let rest = match rest.strip_prefix(' ') {
        Some(r) => r,
        None if rest.is_empty() => rest,
        None => return None,
    };
    Some((line[..digits].parse().ok()?, rest))
}

/// Text copied out of a read_file result with its line numbers still on it, without them. None when
/// the lines are not numbered one after the other, which is what tells a copied listing from text
/// that only happens to look like one.
fn strip_line_numbers(text: &str) -> Option<String> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<u64> = None;
    for (idx, line) in body.split('\n').enumerate() {
        let (no, rest) = numbered_line(line)?;
        if prev.is_some_and(|p| no != p + 1) {
            return None;
        }
        prev = Some(no);
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(rest);
    }
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// Where an edit applies in `text` (line breaks already `\n`), and the text that goes there.
fn locate_edit(text: &str, old_n: &str, new_n: &str, replace_all: bool) -> Result<(Vec<(usize, usize)>, String), String> {
    if let Some(first) = text.find(old_n) {
        if replace_all {
            return Ok((text.match_indices(old_n).map(|(at, m)| (at, at + m.len())).collect(), new_n.to_string()));
        }
        if text[first + old_n.len()..].contains(old_n) {
            let mut match_lines: Vec<usize> = Vec::new();
            let mut offset = 0usize;
            while let Some(pos) = text[offset..].find(old_n) {
                let abs = offset + pos;
                let line_no = text[..abs].bytes().filter(|&b| b == b'\n').count() + 1;
                match_lines.push(line_no);
                offset = abs + old_n.len().max(1);
            }
            let shown: String = match_lines.iter().take(8).map(|l| l.to_string()).collect::<Vec<_>>().join(", ");
            let suffix = if match_lines.len() > 8 { ", ..." } else { "" };
            return Err(format!(
                "old_string appears {} times in the file (lines {shown}{suffix}). Add more surrounding lines to make it unique, or set replace_all to true.",
                match_lines.len()
            ));
        }
        return Ok((vec![(first, first + old_n.len())], new_n.to_string()));
    }
    if !replace_all {
        match unique_trimmed_line_span(text, old_n) {
            TrimmedMatch::Unique(start, end) => {
                return Ok((vec![(start, end)], reindent_replacement(old_n, new_n, &text[start..end])));
            }
            TrimmedMatch::Ambiguous(lines) => {
                let shown: String = lines.iter().take(8).map(|l| l.to_string()).collect::<Vec<_>>().join(", ");
                let suffix = if lines.len() > 8 { ", ..." } else { "" };
                return Err(format!(
                    "old_string did not match exact indentation, and ignoring indentation matched {} places (lines {shown}{suffix}). Include exact indentation or more surrounding context lines to make it unique.",
                    lines.len()
                ));
            }
            TrimmedMatch::None => {}
        }
    }
    // The text was copied from a read_file result with the line numbers still on it.
    if let Some(old_plain) = strip_line_numbers(old_n) {
        if !old_plain.is_empty() && old_plain != old_n {
            let new_plain = strip_line_numbers(new_n).unwrap_or_else(|| new_n.to_string());
            if let Ok(found) = locate_edit(text, &old_plain, &new_plain, replace_all) {
                return Ok(found);
            }
        }
    }
    let hint = closest_match_hint(text, old_n).unwrap_or_default();
    Err(format!("old_string was not found in the file. It must match exactly, including spaces and indentation.{hint}"))
}

/// The text an edit would produce. Every line the edit does not touch keeps its own line ending:
/// a file with Windows line endings keeps them, and so does a file that mixes both kinds.
fn apply_edit(original: &str, old: &str, new: &str, replace_all: bool) -> Result<String, String> {
    if old.is_empty() {
        return Err("old_string is empty. To create a file use write_file.".to_string());
    }
    if old == new {
        return Err("old_string and new_string are the same, so nothing would change.".to_string());
    }
    let crlf = original.contains("\r\n");
    let text: Cow<'_, str> = if crlf { Cow::Owned(original.replace("\r\n", "\n")) } else { Cow::Borrowed(original) };
    let old_n: Cow<'_, str> = if old.contains("\r\n") { Cow::Owned(old.replace("\r\n", "\n")) } else { Cow::Borrowed(old) };
    let new_n: Cow<'_, str> = if new.contains("\r\n") { Cow::Owned(new.replace("\r\n", "\n")) } else { Cow::Borrowed(new) };
    let (spans, replacement) = locate_edit(&text, &old_n, &new_n, replace_all)?;
    if !crlf {
        return Ok(splice_spans(&text, &spans, &replacement));
    }
    // The places were found in the text with `\n` only. They are put back into the file as it is,
    // so that the lines around them keep the line endings they have.
    let mut breaks: Vec<usize> = Vec::new();
    let raw = original.as_bytes();
    for i in 0..raw.len().saturating_sub(1) {
        if raw[i] == b'\r' && raw[i + 1] == b'\n' {
            breaks.push(i - breaks.len());
        }
    }
    let all_breaks = text.bytes().filter(|b| *b == b'\n').count();
    // New lines get the line ending most of the file has.
    let replacement = if breaks.len() * 2 >= all_breaks { replacement.replace('\n', "\r\n") } else { replacement };
    let at = |n: usize| n + breaks.partition_point(|b| *b < n);
    let spans: Vec<(usize, usize)> = spans.into_iter().map(|(a, b)| (at(a), at(b))).collect();
    Ok(splice_spans(original, &spans, &replacement))
}

/// `text` with each of the given places, in order and not overlapping, replaced by `with`.
fn splice_spans(text: &str, spans: &[(usize, usize)], with: &str) -> String {
    let mut out = String::with_capacity(text.len() + spans.len() * with.len());
    let mut from = 0usize;
    for &(start, end) in spans {
        out.push_str(&text[from..start]);
        out.push_str(with);
        from = end;
    }
    out.push_str(&text[from..]);
    out
}

/// A change to one file, whole: for a screen that shows changes itself (an editor) instead of
/// reading the diff as text.
#[derive(Debug, Clone)]
pub struct FileEdit {
    pub path: PathBuf,
    /// The file as it is now. None when the file is not there yet.
    pub old: Option<String>,
    /// The file as it will be.
    pub new: String,
    /// The first line that changes, counted from 1.
    pub line: Option<u32>,
}

/// The most text of a file, before or after, that is handed over whole. A larger change is shown by its diff only.
const MAX_EDIT_TEXT: usize = 400_000;

/// The change a write_file or edit_file call would make. None for any other call, for one that
/// would not go through, and for a file too large to hand over whole.
pub fn file_edit(name: &str, args: &Value, cwd: &Path) -> Option<FileEdit> {
    let path = resolve(cwd, arg_str(args, "path").ok()?);
    let (old, new) = match name {
        "write_file" => {
            let old = match std::fs::metadata(&path) {
                Ok(m) if m.is_dir() => return None,
                Ok(_) => Some(read_text(&path).ok()?),
                Err(_) => None,
            };
            let content = arg_str(args, "content").ok()?;
            // The same text write_file will leave in the file: its line endings are kept.
            let new = match &old {
                Some(o) => crate::textenc::keep_line_endings(o, content).into_owned(),
                None => content.to_string(),
            };
            (old, new)
        }
        "edit_file" => {
            let original = read_text(&path).ok()?;
            let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            let updated = apply_edit(&original, arg_str(args, "old_string").ok()?, arg_str(args, "new_string").ok()?, replace_all).ok()?;
            (Some(original), updated)
        }
        _ => return None,
    };
    if new.len() > MAX_EDIT_TEXT || old.as_ref().is_some_and(|o| o.len() > MAX_EDIT_TEXT) {
        return None;
    }
    let line = match &old {
        None => Some(1),
        Some(o) => {
            let same = o.lines().zip(new.lines()).take_while(|(a, b)| a == b).count();
            (o != &new).then_some(same as u32 + 1)
        }
    };
    Some(FileEdit { path, old, new, line })
}

/// Checks a call and says what it would do, without doing it.
pub fn prepare(name: &str, args: &Value, ctx: &ToolContext) -> Result<Prepared, String> {
    // The stand-in for a hidden secret must never be written over the real value.
    if matches!(name, "write_file" | "edit_file") && ["content", "new_string"].iter().any(|k| args.get(*k).and_then(Value::as_str).map(|v| v.contains(crate::secrets::HIDDEN)).unwrap_or(false)) {
        return Err(format!(
            "Not done: the text contains {}, which is only a stand-in for a secret LS Code hid from you. Writing it would destroy the real value. Leave those lines as they are and change the other lines with edit_file.",
            crate::secrets::HIDDEN
        ));
    }
    if name == "multi_edit" {
        if let Some(arr) = args.get("edits").and_then(Value::as_array) {
            if arr.iter().any(|e| e.get("new_string").and_then(Value::as_str).is_some_and(|v| v.contains(crate::secrets::HIDDEN))) {
                return Err(format!(
                    "Not done: an edit contains {}, which is only a stand-in for a secret LS Code hid from you.",
                    crate::secrets::HIDDEN
                ));
            }
        }
    }
    if name == "apply_patch" {
        if let Some(patch) = args.get("patch").and_then(Value::as_str) {
            if patch.lines().any(|l| l.starts_with('+') && l.contains(crate::secrets::HIDDEN)) {
                return Err(format!(
                    "Not done: the patch writes {}, which is only a stand-in for a secret LS Code hid from you.",
                    crate::secrets::HIDDEN
                ));
            }
        }
    }
    let cwd = &ctx.cwd;
    match name {
        "read_file" => {
            let p = resolve(cwd, arg_str(args, "path")?);
            Ok(Prepared { summary: format!("Read {}", display_path(cwd, &p)), detail: None, access: Access::Read })
        }
        "list_dir" => {
            let p = resolve_dir(cwd, arg_opt_str(args, "path").unwrap_or("."));
            Ok(Prepared { summary: format!("List {}", display_path(cwd, &p)), detail: None, access: Access::Read })
        }
        "repo_map" => {
            let p = resolve_dir(cwd, arg_opt_str(args, "path").unwrap_or("."));
            Ok(Prepared { summary: format!("Map repository {}", display_path(cwd, &p)), detail: None, access: Access::Read })
        }
        "glob" => Ok(Prepared { summary: format!("Find files {}", arg_str(args, "pattern")?), detail: None, access: Access::Read }),
        "grep" => Ok(Prepared { summary: format!("Search for {}", clip(arg_str(args, "pattern")?, 60)), detail: None, access: Access::Read }),
        "write_file" => {
            let p = resolve(cwd, arg_str(args, "path")?);
            let content = arg_str(args, "content")?;
            let shown = display_path(cwd, &p);
            let (verb, old) = match std::fs::metadata(&p) {
                Ok(m) if m.is_dir() => return Err(format!("{shown} is a folder.")),
                Ok(_) => ("Rewrite", read_text(&p).unwrap_or_default()),
                Err(_) => ("Create", String::new()),
            };
            // Shown as it will be written: a Windows file keeps its line endings, so the lines that
            // did not change are not listed as changed.
            let content = crate::textenc::keep_line_endings(&old, content);
            Ok(Prepared { summary: format!("{verb} {shown}"), detail: Some(diff_text(&old, &content, &shown)), access: Access::Write { inside_project: inside(cwd, &p) } })
        }
        "edit_file" => {
            let p = resolve(cwd, arg_str(args, "path")?);
            let shown = display_path(cwd, &p);
            let original = read_text(&p)?;
            let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            let updated = apply_edit(&original, arg_str(args, "old_string")?, arg_str(args, "new_string")?, replace_all)?;
            Ok(Prepared { summary: format!("Edit {shown}"), detail: Some(diff_text(&original, &updated, &shown)), access: Access::Write { inside_project: inside(cwd, &p) } })
        }
        "multi_edit" => {
            let staged = stage_multi_edit(args, cwd)?;
            let all_inside = staged.iter().all(|e| inside(cwd, &e.path));
            let mut diffs = Vec::new();
            for e in &staged {
                let shown = display_path(cwd, &e.path);
                diffs.push(diff_text(&e.old, &e.new, &shown));
            }
            let summary = if staged.len() == 1 {
                format!("Edit {} ({} hunks)", display_path(cwd, &staged[0].path), args.get("edits").and_then(Value::as_array).map(|a| a.len()).unwrap_or(1))
            } else {
                format!("Edit {} files atomically", staged.len())
            };
            let combined = diffs.join("\n");
            let detail = clip_middle(&combined, 24_000);
            Ok(Prepared { summary, detail: Some(detail), access: Access::Write { inside_project: all_inside } })
        }
        "apply_patch" => {
            let staged = stage_apply_patch(args, cwd)?;
            let all_inside = staged.all_paths.iter().all(|p| inside(cwd, p));
            let detail = clip_middle(&staged.preview_diff, 24_000);
            Ok(Prepared { summary: staged.summary, detail: Some(detail), access: Access::Write { inside_project: all_inside } })
        }
        "shell" => {
            let cmd = arg_str(args, "command")?;
            if cmd.trim().is_empty() {
                return Err("The command is empty.".to_string());
            }
            let background = args.get("background").and_then(Value::as_bool).unwrap_or(false);
            // What the command is for, in the AI's plain words, goes first as a comment line. A screen
            // made for people who do not read commands shows that line and keeps the command behind a click.
            let about = shell_about(args);
            let detail = match &about {
                Some(a) => format!("# {a}\n{cmd}"),
                None => cmd.to_string(),
            };
            Ok(Prepared { summary: format!("{} {}", if background { "Start in the background:" } else { "Run" }, clip(cmd.lines().next().unwrap_or(cmd), 80)), detail: Some(detail), access: Access::Shell })
        }
        "shell_output" => Ok(Prepared { summary: format!("Check background job {}", arg_u64(args, "job").unwrap_or(0)), detail: None, access: Access::Read }),
        "shell_stop" => Ok(Prepared { summary: format!("Stop background job {}", arg_u64(args, "job").unwrap_or(0)), detail: None, access: Access::Read }),
        "web_search" => Ok(Prepared { summary: format!("Search the web: {}", clip(arg_str(args, "query")?, 70)), detail: None, access: Access::Web }),
        "web_fetch" => Ok(Prepared { summary: format!("Open {}", clip(arg_str(args, "url")?, 80)), detail: None, access: Access::Web }),
        "generate_image" | "generate_video" => prepare_media(name, args, cwd),
        other => Err(format!("There is no tool called {other}.")),
    }
}

/// What making a picture or a clip would do: which file it saves, and from what description.
fn prepare_media(name: &str, args: &Value, cwd: &Path) -> Result<Prepared, String> {
    let prompt = arg_str(args, "prompt")?;
    if prompt.trim().is_empty() {
        return Err("The description is empty.".to_string());
    }
    let p = media_target(cwd, arg_str(args, "path")?, if name == "generate_image" { "png" } else { "mp4" });
    let what = if name == "generate_image" { "image" } else { "video" };
    // It saves a file, so it is asked for (or not) exactly as writing a file is.
    Ok(Prepared { summary: format!("Create {what} {}", display_path(cwd, &p)), detail: Some(clip(prompt, 400)), access: Access::Write { inside_project: inside(cwd, &p) } })
}

/// Where a generated file goes: the path asked for, with the extension of what is actually made.
fn media_target(cwd: &Path, path: &str, ext: &str) -> PathBuf {
    let mut p = resolve(cwd, path);
    p.set_extension(ext);
    p
}

/// "hero.png" for the first file, then "hero-2.png", "hero-3.png".
fn numbered(path: &Path, index: usize, ext: &str) -> PathBuf {
    let mut p = path.to_path_buf();
    if index > 0 {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".to_string());
        p.set_file_name(format!("{stem}-{}", index + 1));
    }
    p.set_extension(ext);
    p
}

fn media_ext(mime: &str, fallback: &str) -> String {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        _ => fallback,
    }
    .to_string()
}

fn money(usd: f64) -> String {
    if usd < 0.01 { format!("${usd:.4}") } else { format!("${usd:.2}") }
}

/// Has a picture or a clip made on the server, waits for it, and saves the result in the project.
async fn generate_media(args: &Value, ctx: &ToolContext, want: &str) -> Result<String, String> {
    let prompt = arg_str(args, "prompt")?;
    let fallback_ext = if want == "image" { "png" } else { "mp4" };
    let target = media_target(&ctx.cwd, arg_str(args, "path")?, fallback_ext);
    let mut body = json!({ "model": format!("auto-{want}"), "prompt": prompt });
    if let Some(shape) = arg_opt_str(args, "shape") {
        body["aspect_ratio"] = json!(shape);
    }
    if want == "image" {
        body["n"] = json!(arg_u64(args, "count").unwrap_or(1).clamp(1, 4));
    } else if let Some(s) = arg_u64(args, "seconds") {
        body["duration"] = json!(s.clamp(1, 60));
    }
    let mut job = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
        r = ctx.api.media_start(&body) => r.map_err(|e| e.to_string())?,
    };
    let limit = Duration::from_secs(if want == "image" { 5 * 60 } else { 15 * 60 });
    let began = std::time::Instant::now();
    let mut misses = 0;
    while job.unfinished() {
        if began.elapsed() > limit {
            return Err(format!("It is taking too long. The job ({}) is still running on the server and can be found under Create on the dashboard.", job.id));
        }
        tokio::select! {
            _ = ctx.cancel.cancelled() => {
                let _ = ctx.api.media_cancel(&job.id).await;
                return Err("Stopped. The job was cancelled and is not charged.".to_string());
            }
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        match ctx.api.media_get(&job.id).await {
            Ok(j) => {
                job = j;
                misses = 0;
            }
            // One lost request does not lose the job: it carries on at the server.
            Err(e) => {
                misses += 1;
                if misses >= 6 {
                    return Err(format!("Lost contact with the server while waiting ({e}). The job ({}) may still finish; look under Create on the dashboard.", job.id));
                }
            }
        }
    }
    if job.status != "completed" || job.outputs.is_empty() {
        return Err(job.error.unwrap_or_else(|| "It could not be made. Nothing was charged.".to_string()));
    }
    let mut saved = Vec::new();
    for (i, out) in job.outputs.iter().enumerate() {
        let bytes = tokio::select! {
            _ = ctx.cancel.cancelled() => return Err("Stopped while downloading. The file was made and charged; it is under Create on the dashboard.".to_string()),
            r = ctx.api.media_file(&out.url) => r.map_err(|e| format!("It was made, but could not be downloaded ({e}). It is under Create on the dashboard."))?,
        };
        let path = numbered(&target, i, &media_ext(&out.mime, fallback_ext));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create the folder {}: {}", parent.display(), io_reason(&e)))?;
        }
        std::fs::write(&path, &bytes).map_err(|e| format!("Could not write {}: {}", path.display(), io_reason(&e)))?;
        let size = match (out.width, out.height, out.seconds) {
            (Some(w), Some(h), Some(s)) => format!(" ({w}x{h}, {s:.0}s)"),
            (Some(w), Some(h), None) => format!(" ({w}x{h})"),
            _ => String::new(),
        };
        saved.push(format!("{}{size}", display_path(&ctx.cwd, &path)));
    }
    let paid = match job.billed_via.as_str() {
        "wallet" => format!("{} from the wallet", money(job.charge_usd)),
        "plan" if job.free_usd >= job.price_usd && job.price_usd > 0.0 => "free with the plan".to_string(),
        "plan" => format!("{} of plan usage", money(job.price_usd)),
        _ => "no charge".to_string(),
    };
    Ok(format!("Saved {}. Made with {}; {paid}.", saved.join(", "), job.model))
}

/// A readable name for a call whose arguments did not pass `prepare`, e.g. "Edit src/main.rs".
/// The command in what is shown for a shell step: its first line may be the AI's plain note about it.
pub fn command_of(detail: &str) -> &str {
    if detail.starts_with("# ") { detail.split_once('\n').map(|(_, c)| c).unwrap_or("") } else { detail }
}

/// The plain line the AI gave for a command: one line, no markup, and short.
fn shell_about(args: &Value) -> Option<String> {
    let text = args.get("description").and_then(Value::as_str)?;
    let line: String = text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
    let line = line.trim().trim_start_matches('#').trim();
    (!line.is_empty()).then(|| clip(line, 90))
}

pub fn rough_summary(name: &str, args: &Value, cwd: &Path) -> String {
    let path = || arg_opt_str(args, "path").map(|p| display_path(cwd, &resolve(cwd, p)));
    match (name, path()) {
        ("read_file", Some(p)) => format!("Read {p}"),
        ("write_file", Some(p)) => format!("Write {p}"),
        ("edit_file", Some(p)) => format!("Edit {p}"),
        ("multi_edit", _) => "Edit multiple files".to_string(),
        ("apply_patch", _) => "Apply structured patch".to_string(),
        ("list_dir", Some(p)) => format!("List {p}"),
        ("generate_image", Some(p)) => format!("Create image {p}"),
        ("generate_video", Some(p)) => format!("Create video {p}"),
        ("shell", _) => "Run a command".to_string(),
        _ => name.replace('_', " "),
    }
}

pub async fn execute(name: &str, args: &Value, ctx: &ToolContext) -> ToolOutput {
    let result = match name {
        "read_file" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || read_file(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The read stopped unexpectedly: {e}")))
        }
        "write_file" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || write_file(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The write stopped unexpectedly: {e}")))
        }
        "edit_file" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || edit_file(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The edit stopped unexpectedly: {e}")))
        }
        "multi_edit" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || multi_edit(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The multi-edit stopped unexpectedly: {e}")))
        }
        "apply_patch" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || apply_patch(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The patch stopped unexpectedly: {e}")))
        }
        "list_dir" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || list_dir(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("Listing stopped unexpectedly: {e}")))
        }
        "repo_map" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || repo_map(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("Repository map stopped unexpectedly: {e}")))
        }
        "glob" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || glob(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The search stopped unexpectedly: {e}")))
        }
        "grep" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || grep(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("The search stopped unexpectedly: {e}")))
        }
        "shell" => shell(args, ctx).await,
        "shell_output" => {
            let job = arg_u64(args, "job").unwrap_or(0) as u32;
            let tail_lines = arg_u64(args, "tail_lines").map(|n| n as usize);
            let grep_re = arg_opt_str(args, "grep").filter(|g| !g.is_empty()).map(|g| {
                regex::RegexBuilder::new(g)
                    .case_insensitive(true)
                    .build()
                    .unwrap_or_else(|_| regex::RegexBuilder::new(&regex::escape(g)).case_insensitive(true).build().expect("escaped text is a valid pattern"))
            });
            if tail_lines.is_some() || grep_re.is_some() {
                ctx.jobs.read_inspect(job, tail_lines, grep_re.as_ref())
            } else {
                let wait = arg_u64(args, "wait_ms").map(Duration::from_millis);
                // Text that is not a regular expression is waited for as it is.
                let until = arg_opt_str(args, "until").filter(|u| !u.is_empty()).map(|u| regex::Regex::new(u).unwrap_or_else(|_| regex::Regex::new(&regex::escape(u)).expect("escaped text is a valid pattern")));
                ctx.jobs.read_when(job, wait, until.as_ref(), &ctx.cancel).await
            }
        }
        "shell_stop" => ctx.jobs.stop(arg_u64(args, "job").unwrap_or(0) as u32).await,
        "web_search" => web_search(args, ctx).await,
        "web_fetch" => web_fetch(args, ctx).await,
        "generate_image" => generate_media(args, ctx, "image").await,
        "generate_video" => generate_media(args, ctx, "video").await,
        other => Err(format!("There is no tool called {other}.")),
    };
    match result {
        Ok(s) => ToolOutput::ok(s),
        Err(s) => ToolOutput::err(s),
    }
}

fn read_file(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_str(args, "path")?);
    if p.is_dir() {
        return Err(format!("{} is a folder. Use list_dir.", display_path(&ctx.cwd, &p)));
    }
    let file = std::fs::File::open(&p).map_err(|e| {
        let mut msg = format!("Could not read {}: {}", p.display(), io_reason(&e));
        if e.kind() == std::io::ErrorKind::NotFound {
            let suggestions = suggest_similar_paths(&ctx.cwd, &p, 5);
            if !suggestions.is_empty() {
                msg.push_str(&format!("\nDid you mean one of:\n- {}", suggestions.join("\n- ")));
            }
        }
        msg
    })?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len > MAX_READ_TEXT_BYTES {
        return render_file_slice(args, &p, file_len, BufReader::with_capacity(16 * 1024, file));
    }
    // A file edit_file can load is read whole, so the model is shown the very text an edit will
    // match against: UTF-16 and Windows-1252 files as their characters, and no byte-order mark on line 1.
    let mut file = file;
    let mut bytes = Vec::with_capacity(file_len as usize + 1);
    file.read_to_end(&mut bytes).map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
    let marked = bytes.starts_with(&[0xEF, 0xBB, 0xBF]) || bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    if marked || std::str::from_utf8(&bytes).is_err() {
        if let Some((text, _)) = crate::textenc::decode(&bytes) {
            return render_file_slice(args, &p, text.len() as u64, text.as_bytes());
        }
    }
    render_file_slice(args, &p, file_len, bytes.as_slice())
}

fn render_file_slice(args: &Value, p: &Path, file_len: u64, mut reader: impl BufRead) -> Result<String, String> {
    let skip_tail_count = file_len > 8 * 1024 * 1024;
    {
        let peek = reader.fill_buf().map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
        if peek.is_empty() {
            return Ok("(the file is empty)".to_string());
        }
        if peek.iter().take(8000).any(|b| *b == 0) {
            return Err(format!("{} is a binary file and cannot be read as text.", p.display()));
        }
    }
    let offset = arg_u64(args, "offset").unwrap_or(1).max(1) as usize;
    let limit = (arg_u64(args, "limit").unwrap_or(MAX_READ_LINES as u64) as usize).clamp(1, MAX_READ_LINES);
    let end_line = offset.saturating_add(limit).saturating_sub(1);
    let mut out = String::with_capacity(limit.min(256) * 64);
    let mut buf = Vec::with_capacity(256);
    let mut line_no = 0usize;
    let mut shown_to = offset - 1;
    let mut cut_by_size = false;
    let mut skipped_tail = false;
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if line_no < offset {
            continue;
        }
        if line_no > end_line || cut_by_size {
            if skip_tail_count {
                skipped_tail = true;
                break;
            }
            // Count remaining lines quickly in 64 KB byte chunks without per-line UTF-8 or String allocations.
            let mut chunk = [0u8; 64 * 1024];
            let mut last_byte = *buf.last().unwrap_or(&b'\n');
            let mut saw_extra = false;
            loop {
                let r = reader.read(&mut chunk).map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
                if r == 0 {
                    break;
                }
                saw_extra = true;
                line_no += chunk[..r].iter().filter(|&&b| b == b'\n').count();
                last_byte = chunk[r - 1];
            }
            if saw_extra && last_byte != b'\n' {
                line_no += 1;
            }
            break;
        }
        if buf.ends_with(b"\n") {
            buf.pop();
            if buf.ends_with(b"\r") {
                buf.pop();
            }
        }
        let line = String::from_utf8_lossy(&buf);
        let prev_len = out.len();
        if let Some((idx, _)) = line.char_indices().nth(MAX_LINE_CHARS) {
            let _ = writeln!(out, "{} | {}... (line cut)", line_no, &line[..idx]);
        } else {
            let _ = writeln!(out, "{} | {}", line_no, line);
        }
        if prev_len > 0 && out.len() > MAX_READ_CHARS {
            out.truncate(prev_len);
            cut_by_size = true;
            if skip_tail_count {
                skipped_tail = true;
                break;
            }
            // Count remaining lines from this line onward.
            let mut chunk = [0u8; 64 * 1024];
            let mut last_byte = b'\n';
            let mut saw_extra = false;
            loop {
                let r = reader.read(&mut chunk).map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
                if r == 0 {
                    break;
                }
                saw_extra = true;
                line_no += chunk[..r].iter().filter(|&&b| b == b'\n').count();
                last_byte = chunk[r - 1];
            }
            if saw_extra && last_byte != b'\n' {
                line_no += 1;
            }
            break;
        }
        shown_to = line_no;
    }
    let total = line_no;
    if total == 0 {
        return Ok("(the file is empty)".to_string());
    }
    if offset > total {
        return Err(format!("The file has {total} lines; offset {offset} is past the end."));
    }
    if skipped_tail {
        let why = if cut_by_size { " — output cap reached" } else { "" };
        let mb = file_len as f64 / (1024.0 * 1024.0);
        let _ = writeln!(out, "... (lines {offset}-{shown_to}; file is {mb:.1} MB{why}; read more with offset {})", shown_to + 1);
    } else if shown_to < total {
        let why = if cut_by_size { " — output cap reached" } else { "" };
        let _ = writeln!(out, "... (lines {offset}-{shown_to} of {total}{why}; read more with offset {})", shown_to + 1);
    }
    Ok(out)
}

pub(crate) type Snapshot = std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>;

pub(crate) fn snapshot(paths: impl IntoIterator<Item = PathBuf>) -> Result<Snapshot, String> {
    paths
        .into_iter()
        .map(|path| {
            let bytes = match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= 20 * 1024 * 1024 => Some(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(format!("Cannot safely snapshot {} (link, oversized or unreadable file).", path.display())),
            };
            Ok((path, bytes))
        })
        .collect()
}

pub(crate) fn unchanged(base: &Snapshot) -> Result<(), String> {
    for (path, bytes) in base {
        let current = snapshot([path.clone()])?;
        if &current[path] != bytes {
            let preview = diff_text(
                &String::from_utf8_lossy(bytes.as_deref().unwrap_or_default()),
                &String::from_utf8_lossy(current[path].as_deref().unwrap_or_default()),
                &path.display().to_string(),
            );
            return Err(format!(
                "Conflict in {}. The file changed. Review the current diff before retrying.\n{}",
                path.display(),
                crate::secrets::redact(&clip(&preview, 1200)).0
            ));
        }
    }
    Ok(())
}

fn replace_image(path: &Path, bytes: &Option<Vec<u8>>) -> Result<(), String> {
    match bytes {
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
        Some(data) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let tmp = path.with_file_name(format!(".lscode-{}.tmp", uuid::Uuid::new_v4()));
            let write = || -> std::io::Result<()> {
                use std::io::Write;
                let mut out = std::fs::OpenOptions::new().create_new(true).write(true).open(&tmp)?;
                out.write_all(data)?;
                out.sync_all()?;
                drop(out);
                if let Ok(meta) = path.metadata() {
                    std::fs::set_permissions(&tmp, meta.permissions())?;
                }
                std::fs::rename(&tmp, path)
            };
            let result = write();
            if result.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            result.map_err(|e| e.to_string())
        }
    }
}

/// Apply the checked set only. Never roll back paths we did not write, or a
/// new change that appeared between our successful write and a later error.
/// Show three versions of each unresolved hunk without committing the user's side.
/// Use the first and last differing lines so large unchanged prefixes do not hide the conflict.
pub(crate) fn merge_preview(base: &Snapshot, target: &Snapshot) -> String {
    let mut out = String::new();
    for (p, original) in base {
        let Ok(current) = snapshot([p.clone()]) else {
            continue;
        };
        if current[p] == *original {
            continue;
        }
        let Some(wanted) = target.get(p) else {
            continue;
        };
        let lines = |bytes: &Option<Vec<u8>>| -> Vec<String> {
            if let Some(bytes) = bytes {
                if bytes.len() > 1_000_000 || bytes.contains(&0) {
                    return vec!["[large or binary content]".into()];
                }
                String::from_utf8_lossy(bytes).lines().map(str::to_owned).collect()
            } else {
                vec!["[absent]".into()]
            }
        };
        let a = lines(&current[p]);
        let b = lines(original);
        let c = lines(wanted);
        let n = a.len().min(b.len()).min(c.len());
        let start = (0..n).take_while(|&i| a[i] == b[i] && a[i] == c[i]).count();
        let end = (0..n - start).take_while(|&i| a[a.len() - 1 - i] == b[b.len() - 1 - i] && a[a.len() - 1 - i] == c[c.len() - 1 - i]).count();
        let excerpt = |lines: &[String]| clip_middle(&lines[start..lines.len() - end].join("\n"), 500);
        out.push_str(&format!(
            "\n{} line {} · three-way preview\n<<<<<<< current\n{}\n||||||| last applied\n{}\n=======\n{}\n>>>>>>> requested\n",
            p.display(),
            start + 1,
            excerpt(&a),
            excerpt(&b),
            excerpt(&c)
        ));
        if out.len() > 4500 {
            break;
        }
    }
    crate::secrets::redact(&out).0
}

pub(crate) fn commit(base: &Snapshot, next: &Snapshot) -> Result<(), String> {
    if base.keys().ne(next.keys()) {
        return Err("Changed file set. Review again.".into());
    }
    unchanged(base)?;
    let mut applied: Vec<&PathBuf> = vec![];
    for (p, bytes) in next {
        if &base[p] == bytes {
            continue;
        }
        let check = || unchanged(&Snapshot::from([(p.clone(), base[p].clone())]));
        if let Err(why) = check().and_then(|_| replace_image(p, bytes)) {
            let mut failed = vec![];
            for old in applied.into_iter().rev() {
                if unchanged(&Snapshot::from([(old.clone(), next[old].clone())])).and_then(|_| replace_image(old, &base[old])).is_err() {
                    failed.push(old.display().to_string());
                }
            }
            return Err(format!("Could not apply {} ({why}). Unrecovered files: {failed:?}", p.display()));
        }
        applied.push(p);
    }
    Ok(())
}

#[test]
fn conflict_and_second_write_failure_preserve_edits() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a");
    let b = dir.join("b/file");
    std::fs::write(&a, "原\r\n").unwrap();
    let before = snapshot([a.clone(), b.clone()]).unwrap();
    let next = Snapshot::from([(a.clone(), Some(b"replace".to_vec())), (b.clone(), Some(vec![1]))]);
    // The second write must fail after preflight and after the first replacement.
    let bad = a.join("nested");
    let mid_base = Snapshot::from([(a.clone(), before[&a].clone()), (bad.clone(), None)]);
    let mid_next = Snapshot::from([(a.clone(), Some(b"temporary".to_vec())), (bad.clone(), Some(vec![1]))]);
    let created = dir.join("new");
    let create = Snapshot::from([(created.clone(), None), (created.join("file"), None)]);
    let mut fail = create.clone();
    for image in fail.values_mut() {
        *image = Some(vec![1]);
    }
    assert!(commit(&create, &fail).unwrap_err().contains("Unrecovered files: []"));
    assert!(!created.exists());
    assert!(commit(&mid_base, &mid_next).is_err());
    std::fs::write(dir.join("b"), "occupied").unwrap();
    assert!(commit(&before, &next).is_err());
    std::fs::remove_file(dir.join("b")).unwrap();
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "原\r\n");
    std::fs::write(&a, "mine").unwrap();
    assert!(commit(&before, &next).unwrap_err().contains("Conflict"));
    let preview = merge_preview(&before, &next);
    assert!(preview.contains("mine") && preview.contains("原") && preview.contains("replace"));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "mine");
    std::fs::remove_dir_all(dir).unwrap();
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create the folder {}: {}", parent.display(), io_reason(&e)))?;
    }
    // Preserve symlink target if editing through a symlink, and preserve existing Unix mode bits (`+x` etc.).
    let target = if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    #[cfg(unix)]
    let existing_perms = std::fs::metadata(&target).ok().map(|m| m.permissions());
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = target.with_file_name(format!(".{}.{}.{}.tmp", target.file_name().and_then(|n| n.to_str()).unwrap_or("file"), std::process::id(), stamp));
    if std::fs::write(&tmp, content).is_ok() {
        #[cfg(unix)]
        if let Some(perms) = existing_perms {
            let _ = std::fs::set_permissions(&tmp, perms);
        }
        if std::fs::rename(&tmp, &target).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(&target, content).map_err(|e| format!("Could not write {}: {}", path.display(), io_reason(&e)))
}

fn write_file(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_str(args, "path")?);
    let content = arg_str(args, "content")?;
    let existed = p.exists();
    let existing = existing_bytes(&p);
    let (bytes, note) = rewrite_image(existing.as_deref(), content);
    // Writing what is already there changes nothing. Said plainly, so a model that writes the same
    // file again and again in the hope of a different result is told that the cause is elsewhere.
    if existed && existing.as_deref() == Some(bytes.as_slice()) {
        return Ok(format!(
            "No change: {} already has exactly this content ({} lines), so nothing was written. If something still fails, the cause is not in this file's text.",
            display_path(&ctx.cwd, &p),
            content.lines().count()
        ));
    }
    write_atomic(&p, &bytes)?;
    let note = note.map(|n| format!(", {n}")).unwrap_or_default();
    Ok(format!("{} {} ({} lines{note}).", if existed { "Rewrote" } else { "Created" }, display_path(&ctx.cwd, &p), content.lines().count()))
}

fn edit_file(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_str(args, "path")?);
    let file = read_text_file(&p)?;
    let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
    let updated = apply_edit(&file.text, arg_str(args, "old_string")?, arg_str(args, "new_string")?, replace_all)?;
    write_atomic(&p, &crate::textenc::encode(&updated, file.enc)?)?;
    // Return a compact numbered snippet around the first changed line so models immediately see
    // exact post-edit line numbers instead of burning thousands of tokens re-reading the whole file.
    let old_lines: Vec<&str> = file.text.lines().collect();
    let new_lines: Vec<&str> = updated.lines().collect();
    let mut first_diff = 0usize;
    while first_diff < old_lines.len() && first_diff < new_lines.len() && old_lines[first_diff] == new_lines[first_diff] {
        first_diff += 1;
    }
    let disp = display_path(&ctx.cwd, &p);
    if new_lines.is_empty() {
        return Ok(format!("Edited {disp} (now empty)."));
    }
    let start = first_diff.saturating_sub(2).min(new_lines.len().saturating_sub(1));
    let end = (first_diff + 4).min(new_lines.len());
    let mut out = format!("Edited {disp} (lines {}-{} of {}):", start + 1, end, new_lines.len());
    for (idx, line) in new_lines[start..end].iter().enumerate() {
        out.push_str(&format!("\n{:>4} | {}", start + idx + 1, clip(line, 200)));
    }
    Ok(out)
}

/// Validates and stages every hunk of a `multi_edit` call in memory before touching disk.
/// Returns ordered `(path, original_content, final_content)` per distinct file.
fn path_dedup_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    #[cfg(windows)]
    {
        s.replace('\\', "/").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

/// One file of a `multi_edit` call: its text before and after, and the bytes and encoding it was read with.
struct StagedEdit {
    path: PathBuf,
    old: String,
    new: String,
    enc: crate::textenc::Encoding,
    bytes: Vec<u8>,
}

fn stage_multi_edit(args: &Value, cwd: &Path) -> Result<Vec<StagedEdit>, String> {
    let arr = args
        .get("edits")
        .and_then(Value::as_array)
        .ok_or_else(|| "Missing argument: edits (array of {path, old_string, new_string}).".to_string())?;
    if arr.is_empty() {
        return Err("The edits list is empty.".to_string());
    }
    if arr.len() > 40 {
        return Err("Too many edits in one call (maximum 40). Split into smaller batches.".to_string());
    }
    let top_path = arg_opt_str(args, "path");
    let mut order: Vec<String> = Vec::new();
    let mut state: std::collections::HashMap<String, StagedEdit> = std::collections::HashMap::new();
    for (idx, item) in arr.iter().enumerate() {
        let raw_path = arg_opt_str(item, "path")
            .or(top_path)
            .ok_or_else(|| format!("Edit #{}: Missing argument: path", idx + 1))?;
        let p = resolve(cwd, raw_path);
        let old = arg_str(item, "old_string").map_err(|e| format!("Edit #{}: {e}", idx + 1))?;
        let new = arg_str(item, "new_string").map_err(|e| format!("Edit #{}: {e}", idx + 1))?;
        if new.contains(crate::secrets::HIDDEN) {
            return Err(format!(
                "Edit #{}: Not done — the text contains {}, which is only a stand-in for a secret LS Code hid from you.",
                idx + 1,
                crate::secrets::HIDDEN
            ));
        }
        let replace_all = item.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
        let key = path_dedup_key(&p);
        if !state.contains_key(&key) {
            let file = read_text_file(&p).map_err(|e| format!("Edit #{} ({}): {e}", idx + 1, display_path(cwd, &p)))?;
            order.push(key.clone());
            state.insert(key.clone(), StagedEdit { path: p.clone(), old: file.text.clone(), new: file.text, enc: file.enc, bytes: file.bytes });
        }
        let cur = &mut state.get_mut(&key).unwrap().new;
        let next = apply_edit(cur, old, new, replace_all)
            .map_err(|e| format!("Edit #{} ({}): {e}", idx + 1, display_path(cwd, &p)))?;
        *cur = next;
    }
    Ok(order.into_iter().filter_map(|k| state.remove(&k)).collect())
}

/// Returns the distinct resolved file paths targeted by a `multi_edit` call (for checkpoints, hooks, and LSP).
pub fn multi_edit_paths(args: &Value, cwd: &Path) -> Vec<PathBuf> {
    let Some(arr) = args.get("edits").and_then(Value::as_array) else {
        return Vec::new();
    };
    let top_path = arg_opt_str(args, "path");
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(p) = item.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()).or(top_path) {
            let resolved = resolve(cwd, p);
            if seen.insert(path_dedup_key(&resolved)) {
                out.push(resolved);
            }
        }
    }
    out
}

fn multi_edit(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let staged = stage_multi_edit(args, &ctx.cwd)?;
    let names = staged.iter().map(|e| display_path(&ctx.cwd, &e.path)).collect::<Vec<_>>();
    // Compared and written as bytes, in each file's own encoding: the check for a change made by
    // someone else meanwhile looks at the file exactly as it was read.
    let before = staged.iter().map(|e| (e.path.clone(), Some(e.bytes.clone()))).collect();
    let mut next = Snapshot::new();
    for e in &staged {
        let bytes = crate::textenc::encode(&e.new, e.enc).map_err(|why| format!("{}: {why}", display_path(&ctx.cwd, &e.path)))?;
        next.insert(e.path.clone(), Some(bytes));
    }
    commit(&before, &next)?;
    let hunk_count = args.get("edits").and_then(Value::as_array).map(|a| a.len()).unwrap_or(staged.len());
    Ok(format!("Applied {hunk_count} edit{} across {} file{}: {}.", if hunk_count == 1 { "" } else { "s" }, names.len(), if names.len() == 1 { "" } else { "s" }, names.join(", ")))
}

#[derive(Debug, Clone)]
enum PatchOp {
    Add { path: String, content: String },
    Delete { path: String },
    Update { path: String, move_to: Option<String>, hunks: Vec<PatchHunk> },
}

#[derive(Debug, Clone)]
struct PatchHunk {
    anchor: String,
    lines: Vec<PatchLine>,
    eof: bool,
    /// The line of the old file a standard `@@ -12,3 +12,4 @@` header names, counted from 1. It
    /// picks between several places the same lines match, and says where lines with no context go.
    line: Option<usize>,
}

/// The old-file line of a `@@ -12,3 +12,4 @@` header: what stands between the two `@@`.
fn hunk_header_line(range: &str) -> Option<usize> {
    let old = range.split_whitespace().find_map(|part| part.strip_prefix('-'))?;
    let mut it = old.split(',');
    let start: usize = it.next()?.parse().ok()?;
    // `-5,0` adds after line 5: the lines go in before line 6.
    let count: Option<usize> = it.next().and_then(|c| c.parse().ok());
    Some(if count == Some(0) { start + 1 } else { start.max(1) })
}

/// Whether a patch is in the standard format `git diff` and `diff -u` write, not in LS Code's own.
fn is_unified_diff(lines: &[&str]) -> bool {
    let mut it = lines.iter().map(|l| l.trim_end()).filter(|l| !l.is_empty());
    let Some(first) = it.next() else { return false };
    if first.starts_with("diff --git ") || first.starts_with("Index: ") {
        return true;
    }
    first.starts_with("--- ") && lines.iter().any(|l| l.starts_with("+++ "))
}

/// A file name from a `---` or `+++` line: without a date after a tab, and without quotes.
fn diff_path(raw: &str) -> String {
    let name = raw.split('\t').next().unwrap_or(raw).trim();
    name.trim_matches('"').to_string()
}

/// A patch in the standard format, as the same operations LS Code's own format gives.
fn parse_unified_diff(lines: &[&str]) -> Result<Vec<PatchOp>, String> {
    #[derive(Default)]
    struct Section {
        old: Option<String>,
        new: Option<String>,
        rename: (Option<String>, Option<String>),
        hunks: Vec<PatchHunk>,
        /// The two names of a `diff --git a/x b/y` line, for a file the patch gives no `---` line
        /// (an empty new file, a file that is only renamed).
        git: Option<(String, String)>,
        /// Opened by a `diff --git` line whose `---` line has not come yet.
        awaits_names: bool,
        created: bool,
        deleted: bool,
    }
    fn finish(sec: Section, ops: &mut Vec<PatchOp>) -> Result<(), String> {
        let (mut old, mut new) = (sec.old, sec.new);
        if old.is_none() && new.is_none() {
            if let Some((a, b)) = sec.git {
                (old, new) = (Some(a), Some(b));
            }
        }
        if sec.created {
            old = Some("/dev/null".to_string());
        }
        if sec.deleted {
            new = Some("/dev/null".to_string());
        }
        let null = |p: &Option<String>| p.as_deref() == Some("/dev/null");
        // `a/` and `b/` are what git puts before the two names. They go only when both are there
        // (or the other side is no file at all), so a real folder called `a` is not cut off.
        let git_style = (null(&old) || old.as_deref().is_some_and(|p| p.starts_with("a/"))) && (null(&new) || new.as_deref().is_some_and(|p| p.starts_with("b/")));
        let clean = |p: Option<String>, prefix: &str| -> Option<String> {
            let p = p.filter(|p| p != "/dev/null")?;
            Some(if git_style { p.strip_prefix(prefix).unwrap_or(&p).to_string() } else { p })
        };
        let (was_null, now_null) = (null(&old), null(&new));
        let old_path = sec.rename.0.or_else(|| clean(old, "a/"));
        let new_path = sec.rename.1.or_else(|| clean(new, "b/"));
        if was_null {
            let path = new_path.ok_or("A new file in the patch has no name after `+++`.")?;
            let mut body: Vec<String> = Vec::new();
            for h in &sec.hunks {
                for l in &h.lines {
                    match l {
                        PatchLine::Add(s) => body.push(s.clone()),
                        _ => return Err(format!("The patch creates {path}, so every line of it must start with `+`.")),
                    }
                }
            }
            let mut content = body.join("\n");
            if !body.is_empty() {
                content.push('\n');
            }
            ops.push(PatchOp::Add { path, content });
        } else if now_null {
            ops.push(PatchOp::Delete { path: old_path.ok_or("A deleted file in the patch has no name after `---`.")? });
        } else {
            let path = old_path.or_else(|| new_path.clone()).ok_or("A file in the patch has no name.")?;
            let move_to = new_path.filter(|n| *n != path);
            if sec.hunks.is_empty() && move_to.is_none() {
                return Err(format!("The patch names {path} but has no `@@` section for it."));
            }
            ops.push(PatchOp::Update { path, move_to, hunks: sec.hunks });
        }
        Ok(())
    }
    let mut ops: Vec<PatchOp> = Vec::new();
    let mut sec: Option<Section> = None;
    let mut cur: Option<PatchHunk> = None;
    let mut idx = 0usize;
    macro_rules! close_hunk {
        () => {
            if let (Some(h), Some(s)) = (cur.take(), sec.as_mut()) {
                if !h.lines.is_empty() {
                    s.hunks.push(h);
                }
            }
        };
    }
    while idx < lines.len() {
        let l = lines[idx];
        let next_is_plus = lines.get(idx + 1).is_some_and(|n| n.starts_with("+++ "));
        if l.starts_with("diff --git ") || l.starts_with("Index: ") || (l.starts_with("--- ") && next_is_plus) {
            // A new file starts. `diff --git` is followed by its own `---` line, which belongs to the same file.
            let continues = l.starts_with("--- ") && cur.is_none() && sec.as_ref().is_some_and(|s| s.awaits_names);
            if !continues {
                close_hunk!();
                if let Some(done) = sec.take() {
                    finish(done, &mut ops)?;
                }
                sec = Some(Section::default());
            }
            let s = sec.as_mut().unwrap();
            if let Some(rest) = l.strip_prefix("--- ") {
                s.old = Some(diff_path(rest));
                s.new = Some(diff_path(&lines[idx + 1][4..]));
                s.awaits_names = false;
                idx += 2;
                continue;
            }
            s.awaits_names = true;
            if let Some((a, b)) = l.strip_prefix("diff --git ").and_then(|names| names.split_once(" b/")) {
                s.git = Some((diff_path(a), format!("b/{}", diff_path(b))));
            }
            idx += 1;
            continue;
        }
        let Some(s) = sec.as_mut() else {
            if l.trim().is_empty() {
                idx += 1;
                continue;
            }
            return Err(format!("Unexpected line before the first file of the patch: \"{}\".", clip(l, 80)));
        };
        if cur.is_none() {
            // Between a file's header and its first section: the lines git adds about the file.
            if let Some(p) = l.strip_prefix("rename from ") {
                s.rename.0 = Some(diff_path(p));
            } else if let Some(p) = l.strip_prefix("rename to ") {
                s.rename.1 = Some(diff_path(p));
            } else if l.starts_with("new file mode") {
                s.created = true;
            } else if l.starts_with("deleted file mode") {
                s.deleted = true;
            } else if l.starts_with("Binary files ") || l.starts_with("GIT binary patch") {
                return Err("The patch changes a binary file, which apply_patch cannot do.".to_string());
            }
        }
        if let Some(after_at) = l.strip_prefix("@@") {
            close_hunk!();
            let (range, _) = after_at.split_once("@@").unwrap_or((after_at, ""));
            cur = Some(PatchHunk { anchor: String::new(), lines: Vec::new(), eof: false, line: hunk_header_line(range) });
            idx += 1;
            continue;
        }
        if let Some(h) = cur.as_mut() {
            if l.starts_with("\\ ") {
                // "\ No newline at end of file": the file's own last line break is kept as it is.
            } else if let Some(t) = l.strip_prefix(' ') {
                h.lines.push(PatchLine::Context(t.to_string()));
            } else if let Some(t) = l.strip_prefix('-') {
                h.lines.push(PatchLine::Remove(t.to_string()));
            } else if let Some(t) = l.strip_prefix('+') {
                h.lines.push(PatchLine::Add(t.to_string()));
            } else if l.is_empty() {
                h.lines.push(PatchLine::Context(String::new()));
            } else {
                return Err(format!("In the patch, lines of a section must start with ` `, `-` or `+` (got: \"{}\").", clip(l, 80)));
            }
        }
        idx += 1;
    }
    close_hunk!();
    if let Some(done) = sec.take() {
        finish(done, &mut ops)?;
    }
    if ops.is_empty() {
        return Err("The patch contains no file operations.".to_string());
    }
    if ops.len() > 60 {
        return Err("Too many file operations in one patch (maximum 60). Split into smaller patches.".to_string());
    }
    Ok(ops)
}

#[derive(Debug, Clone)]
enum PatchLine {
    Context(String),
    Remove(String),
    Add(String),
}

fn parse_structured_patch(raw: &str) -> Result<Vec<PatchOp>, String> {
    let normalized = raw.replace("\r\n", "\n");
    let mut lines: Vec<&str> = normalized.lines().collect();
    // Tolerate models wrapping the patch in a single markdown fenced code block.
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.len() >= 2
        && let Some(open) = crate::markdown_fence::parse_fence_open(lines[0])
        && crate::markdown_fence::is_fence_close(lines[lines.len() - 1], open.ch, open.len)
    {
        lines.remove(0);
        lines.pop();
    }
    // What `git diff` writes is taken as well: models trained on it produce it without being asked.
    if is_unified_diff(&lines) {
        return parse_unified_diff(&lines);
    }
    let mut idx = 0usize;
    let mut saw_begin = false;
    while idx < lines.len() {
        let t = lines[idx].trim();
        if t == "*** Begin Patch" {
            saw_begin = true;
            idx += 1;
            break;
        }
        if t.starts_with("*** Add File:") || t.starts_with("*** Delete File:") || t.starts_with("*** Update File:") {
            break;
        }
        if !t.is_empty() {
            return Err(format!("Unexpected line before patch header: \"{}\". Start with `*** Begin Patch`.", clip(t, 80)));
        }
        idx += 1;
    }
    let mut ops: Vec<PatchOp> = Vec::new();
    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim();
        if trimmed == "*** End Patch" {
            break;
        }
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("*** Add File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err("`*** Add File:` is missing a file path.".to_string());
            }
            idx += 1;
            let mut body_lines: Vec<String> = Vec::new();
            while idx < lines.len() {
                let l = lines[idx];
                let lt = l.trim();
                if lt == "*** End Patch" || lt.starts_with("*** Add File:") || lt.starts_with("*** Delete File:") || lt.starts_with("*** Update File:") {
                    break;
                }
                if let Some(added) = l.strip_prefix('+') {
                    body_lines.push(added.to_string());
                } else if l.is_empty() {
                    body_lines.push(String::new());
                } else {
                    return Err(format!("In `*** Add File: {path}`, every content line must start with `+` (got: \"{}\").", clip(l, 80)));
                }
                idx += 1;
            }
            let mut content = body_lines.join("\n");
            if !body_lines.is_empty() {
                content.push('\n');
            }
            ops.push(PatchOp::Add { path, content });
        } else if let Some(rest) = trimmed.strip_prefix("*** Delete File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err("`*** Delete File:` is missing a file path.".to_string());
            }
            idx += 1;
            ops.push(PatchOp::Delete { path });
        } else if let Some(rest) = trimmed.strip_prefix("*** Update File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err("`*** Update File:` is missing a file path.".to_string());
            }
            idx += 1;
            let mut move_to: Option<String> = None;
            if idx < lines.len() {
                if let Some(dst) = lines[idx].trim().strip_prefix("*** Move to:") {
                    let dst = dst.trim().to_string();
                    if dst.is_empty() {
                        return Err(format!("`*** Move to:` under `{path}` is missing a destination path."));
                    }
                    move_to = Some(dst);
                    idx += 1;
                }
            }
            let mut hunks: Vec<PatchHunk> = Vec::new();
            let mut cur: Option<PatchHunk> = None;
            while idx < lines.len() {
                let l = lines[idx];
                let lt = l.trim();
                if lt == "*** End Patch" || lt.starts_with("*** Add File:") || lt.starts_with("*** Delete File:") || lt.starts_with("*** Update File:") {
                    break;
                }
                if lt == "*** End of File" {
                    if let Some(ref mut h) = cur {
                        h.eof = true;
                    }
                    idx += 1;
                    continue;
                }
                if let Some(after_at) = l.strip_prefix("@@") {
                    if let Some(prev) = cur.take() {
                        if !prev.lines.is_empty() {
                            hunks.push(prev);
                        }
                    }
                    // Strip classic unified `@@ -1,3 +1,4 @@ optional anchor` range prefixes if present.
                    let (anchor, line) = if let Some(pos) = after_at.find("@@") {
                        (after_at[pos + 2..].trim().to_string(), hunk_header_line(&after_at[..pos]))
                    } else {
                        (after_at.trim().to_string(), None)
                    };
                    cur = Some(PatchHunk { anchor, lines: Vec::new(), eof: false, line });
                    idx += 1;
                    continue;
                }
                if l.starts_with("\\ ") {
                    // "\ No newline at end of file": preserve the file's own trailing newline state.
                    idx += 1;
                    continue;
                }
                let pline = if let Some(s) = l.strip_prefix(' ') {
                    PatchLine::Context(s.to_string())
                } else if let Some(s) = l.strip_prefix('-') {
                    PatchLine::Remove(s.to_string())
                } else if let Some(s) = l.strip_prefix('+') {
                    PatchLine::Add(s.to_string())
                } else if l.is_empty() {
                    PatchLine::Context(String::new())
                } else {
                    return Err(format!(
                        "In `*** Update File: {path}`, patch lines must start with ` `, `-`, `+`, or `@@` (got: \"{}\").",
                        clip(l, 80)
                    ));
                };
                if cur.is_none() {
                    cur = Some(PatchHunk { anchor: String::new(), lines: Vec::new(), eof: false, line: None });
                }
                cur.as_mut().unwrap().lines.push(pline);
                idx += 1;
            }
            if let Some(prev) = cur.take() {
                if !prev.lines.is_empty() {
                    hunks.push(prev);
                }
            }
            if hunks.is_empty() && move_to.is_none() {
                return Err(format!("`*** Update File: {path}` has no `@@` hunks and no `*** Move to:` destination."));
            }
            ops.push(PatchOp::Update { path, move_to, hunks });
        } else {
            return Err(format!("Unexpected directive in patch: \"{}\".", clip(trimmed, 80)));
        }
    }
    if ops.is_empty() {
        return Err(if saw_begin {
            "The patch contains no file operations.".to_string()
        } else {
            "Patch must start with `*** Begin Patch` and contain `*** Add File:`, `*** Update File:`, or `*** Delete File:` sections.".to_string()
        });
    }
    if ops.len() > 60 {
        return Err("Too many file operations in one patch (maximum 60). Split into smaller patches.".to_string());
    }
    Ok(ops)
}

/// Which place to take when the lines of a hunk match the file more than once.
#[derive(Clone, Copy)]
enum Pick {
    /// None: the patch has to say more.
    Unique,
    /// The first one at or after the hunk's `@@ anchor`.
    First,
    /// The one closest to the line a standard `@@ -12,3 +12,4 @@` header names (counted from 0 here).
    Near(usize),
}

fn find_hunk_position<F>(file_lines: &[String], needle: &[String], start_from: usize, eof: bool, pick: Pick, eq: F) -> Result<Option<usize>, String>
where
    F: Fn(&str, &str) -> bool,
{
    if needle.is_empty() || needle.len() > file_lines.len() {
        return Ok(None);
    }
    let last_valid = file_lines.len() - needle.len();
    // If EOF-anchored, check the exact end of file first.
    if eof && (0..needle.len()).all(|j| eq(&file_lines[last_valid + j], &needle[j])) {
        return Ok(Some(last_valid));
    }
    let choose = |hits: Vec<usize>| -> Result<Option<usize>, String> {
        match (hits.len(), pick) {
            (0, _) => Ok(None),
            (1, _) | (_, Pick::First) => Ok(Some(hits[0])),
            (_, Pick::Near(line)) => Ok(hits.iter().copied().min_by_key(|h| h.abs_diff(line))),
            (n, Pick::Unique) => Err(format!("hunk context matches {n} places in the file — include more surrounding context lines.")),
        }
    };
    let scan = |from: usize| -> Vec<usize> { (from..=last_valid).filter(|&i| (0..needle.len()).all(|j| eq(&file_lines[i + j], &needle[j]))).collect() };
    // Search forward from cursor/anchor first.
    if start_from <= last_valid {
        if let Some(pos) = choose(scan(start_from))? {
            return Ok(Some(pos));
        }
    }
    // Fallback to searching from start of file if hunks were listed out of top-to-bottom order.
    if start_from > 0 {
        return choose(scan(0));
    }
    Ok(None)
}

fn apply_patch_hunks(original: &str, hunks: &[PatchHunk], shown_path: &str) -> Result<String, String> {
    if hunks.is_empty() {
        return Ok(original.to_string());
    }
    // The file as lines, each with the line ending it has. Lines a hunk does not touch are written
    // back with their own ending, and the file ends with a line break only if it did before.
    let mut file_lines: Vec<String> = Vec::new();
    let mut file_eols: Vec<&'static str> = Vec::new();
    for piece in original.split_inclusive('\n') {
        let (line, eol) = if let Some(l) = piece.strip_suffix("\r\n") {
            (l, "\r\n")
        } else if let Some(l) = piece.strip_suffix('\n') {
            (l, "\n")
        } else {
            (piece, "")
        };
        file_lines.push(line.to_string());
        file_eols.push(eol);
    }
    let had_trailing_nl = original.is_empty() || original.ends_with('\n');
    let crlf_lines = file_eols.iter().filter(|e| **e == "\r\n").count();
    let usual_eol: &'static str = if crlf_lines > 0 && crlf_lines * 2 >= file_eols.iter().filter(|e| !e.is_empty()).count() { "\r\n" } else { "\n" };
    let mut cursor = 0usize;
    for (h_idx, hunk) in hunks.iter().enumerate() {
        let mut old_lines: Vec<String> = Vec::new();
        let mut new_lines: Vec<String> = Vec::new();
        for pl in &hunk.lines {
            match pl {
                PatchLine::Context(s) => {
                    old_lines.push(s.clone());
                    new_lines.push(s.clone());
                }
                PatchLine::Remove(s) => old_lines.push(s.clone()),
                PatchLine::Add(s) => new_lines.push(s.clone()),
            }
        }
        let mut search_from = cursor.min(file_lines.len());
        if let Some(line) = hunk.line {
            if line.saturating_sub(1) < search_from {
                search_from = 0;
            }
        }
        let mut anchor_pos: Option<usize> = None;
        if !hunk.anchor.is_empty() {
            let find_anchor_hits = |start: usize, exact: bool| -> Vec<usize> {
                file_lines
                    .iter()
                    .enumerate()
                    .skip(start)
                    .filter(|(_, l)| if exact { l.trim() == hunk.anchor } else { l.contains(&hunk.anchor) })
                    .map(|(i, _)| i)
                    .collect()
            };
            // Prefer exact trimmed matches from cursor forward, then exact anywhere, then substring matches.
            let mut hits = find_anchor_hits(search_from, true);
            if hits.is_empty() && search_from > 0 {
                hits = find_anchor_hits(0, true);
            }
            if hits.is_empty() {
                hits = find_anchor_hits(search_from, false);
            }
            if hits.is_empty() && search_from > 0 {
                hits = find_anchor_hits(0, false);
            }
            if hits.is_empty() {
                // When a standard `@@ -line,count +line,count @@ context` header also provides
                // context lines, treat an outdated trailing anchor label as a soft hint.
                if hunk.line.is_none() || old_lines.is_empty() {
                    let current_text = file_lines.join("\n");
                    let hint = closest_match_hint(&current_text, &hunk.anchor).unwrap_or_default();
                    return Err(format!(
                        "{shown_path} (hunk #{}): patch anchor `{}` was not found in the file.{hint}",
                        h_idx + 1,
                        hunk.anchor
                    ));
                }
            } else if old_lines.is_empty() && hits.len() > 1 {
                let lnos = hits.iter().take(6).map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ");
                return Err(format!(
                    "{shown_path} (hunk #{}): patch anchor `{}` matched {} places in the file (lines {lnos}) — include surrounding context lines or a more specific anchor.",
                    h_idx + 1,
                    hunk.anchor,
                    hits.len()
                ));
            } else {
                anchor_pos = Some(hits[0]);
                search_from = hits[0];
            }
        }
        if old_lines.is_empty() {
            let insert_at = if hunk.eof {
                file_lines.len()
            } else if let Some(pos) = anchor_pos {
                pos + 1
            } else if file_lines.is_empty() {
                0
            } else if let Some(line) = hunk.line {
                // A standard header with no context lines names the line itself.
                (line - 1).min(file_lines.len())
            } else {
                return Err(format!(
                    "{shown_path} (hunk #{}): pure insertion into a non-empty file requires surrounding context lines, a matching `@@ <anchor>`, or `*** End of File`.",
                    h_idx + 1
                ));
            };
            let added_len = new_lines.len();
            let eol = insert_at.checked_sub(1).map(|i| file_eols[i]).filter(|e| !e.is_empty()).unwrap_or(usual_eol);
            file_lines.splice(insert_at..insert_at, new_lines);
            file_eols.splice(insert_at..insert_at, std::iter::repeat_n(eol, added_len));
            cursor = insert_at + added_len;
            continue;
        }
        // An anchor says which of several equal places is meant: the first one after it. So does the
        // line of a standard header: the nearest one. Without either the patch has to say more.
        let pick = match (anchor_pos, hunk.line) {
            (Some(_), _) => Pick::First,
            (None, Some(line)) => Pick::Near(line - 1),
            (None, None) => Pick::Unique,
        };
        let fail = |e: String| format!("{shown_path} (hunk #{}): {e}", h_idx + 1);
        // Pass 1: exact line match. Pass 2: trailing whitespace tolerant. Pass 3: indentation
        // tolerant too (only when at least one line has text).
        let mut matched = find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, pick, |a, b| a == b).map_err(fail)?.map(|pos| (pos, false));
        if matched.is_none() {
            matched = find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, pick, |a, b| a.trim_end() == b.trim_end()).map_err(fail)?.map(|pos| (pos, false));
        }
        if matched.is_none() && old_lines.iter().any(|l| !l.trim().is_empty()) {
            matched = find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, pick, |a, b| a.trim() == b.trim()).map_err(fail)?.map(|pos| (pos, true));
        }
        let Some((pos, fuzzy_indent)) = matched else {
            let current_text = file_lines.join("\n");
            let needle_text = old_lines.join("\n");
            let hint = closest_match_hint(&current_text, &needle_text).unwrap_or_default();
            return Err(format!(
                "{shown_path} (hunk #{}): context lines did not match the file.{hint}",
                h_idx + 1
            ));
        };
        let replacement = if fuzzy_indent {
            let matched = file_lines[pos..pos + old_lines.len()].join("\n");
            let old_s = old_lines.join("\n");
            let new_s = new_lines.join("\n");
            let adjusted = reindent_replacement(&old_s, &new_s, &matched);
            if new_lines.is_empty() {
                Vec::new()
            } else {
                adjusted.split('\n').map(str::to_string).collect()
            }
        } else {
            new_lines
        };
        let new_len = replacement.len();
        // A line that stays keeps its line ending. A new line takes the one of the line it follows
        // in the hunk, or of the line it comes before.
        let mut new_eols: Vec<&'static str> = Vec::with_capacity(new_len);
        let mut at = pos;
        let mut seen: Option<&'static str> = None;
        for pl in &hunk.lines {
            match pl {
                PatchLine::Context(_) => {
                    new_eols.push(file_eols[at]);
                    seen = Some(file_eols[at]).filter(|e| !e.is_empty()).or(seen);
                    at += 1;
                }
                PatchLine::Remove(_) => {
                    seen = Some(file_eols[at]).filter(|e| !e.is_empty()).or(seen);
                    at += 1;
                }
                PatchLine::Add(_) => new_eols.push(seen.or(file_eols.get(at).copied().filter(|e| !e.is_empty())).unwrap_or(usual_eol)),
            }
        }
        file_lines.splice(pos..pos + old_lines.len(), replacement);
        file_eols.splice(pos..pos + old_lines.len(), new_eols);
        cursor = pos + new_len;
    }
    // A line that had no line break was the last one. Where it is no longer the last, it gets one;
    // and the file ends with a line break only if it did before.
    let mut out = String::with_capacity(original.len() + 256);
    let last = file_lines.len().saturating_sub(1);
    for (i, (line, eol)) in file_lines.iter().zip(&file_eols).enumerate() {
        out.push_str(line);
        if i < last || had_trailing_nl {
            out.push_str(if eol.is_empty() { usual_eol } else { eol });
        }
    }
    Ok(out)
}

struct StagedPatch {
    /// Each file to write, with the encoding its text came in (a moved file keeps its own).
    writes: Vec<(PathBuf, String, crate::textenc::Encoding)>,
    deletes: Vec<PathBuf>,
    /// Case-only renames on case-insensitive filesystems (e.g. `Foo.rs` -> `foo.rs` on Windows).
    case_renames: Vec<(PathBuf, PathBuf)>,
    all_paths: Vec<PathBuf>,
    summary: String,
    preview_diff: String,
    report_items: Vec<String>,
}

fn stage_apply_patch(args: &Value, cwd: &Path) -> Result<StagedPatch, String> {
    let raw = arg_str(args, "patch")?;
    let ops = parse_structured_patch(raw)?;
    let mut vfs: std::collections::HashMap<String, (PathBuf, Option<String>, Option<String>)> = std::collections::HashMap::new();
    // How each file's text is stored, so that what is written back is in the same encoding.
    let encs: std::cell::RefCell<std::collections::HashMap<String, crate::textenc::Encoding>> = Default::default();
    let mut order: Vec<String> = Vec::new();
    let mut preview_parts: Vec<String> = Vec::new();
    let mut report_items: Vec<String> = Vec::new();
    let mut case_renames: Vec<(PathBuf, PathBuf)> = Vec::new();
    let (mut n_add, mut n_upd, mut n_mov, mut n_del) = (0usize, 0usize, 0usize, 0usize);

    let ensure_loaded = |vfs: &mut std::collections::HashMap<String, (PathBuf, Option<String>, Option<String>)>,
                         order: &mut Vec<String>,
                         p: &Path| -> Result<String, String> {
        let key = path_dedup_key(p);
        if !vfs.contains_key(&key) {
            let initial = match std::fs::metadata(p) {
                Ok(m) if m.is_dir() => return Err(format!("{} is a folder.", display_path(cwd, p))),
                Ok(_) => {
                    let file = read_text_file(p)?;
                    encs.borrow_mut().insert(key.clone(), file.enc);
                    Some(file.text)
                }
                Err(_) => None,
            };
            order.push(key.clone());
            vfs.insert(key.clone(), (p.to_path_buf(), initial.clone(), initial));
        }
        Ok(key)
    };

    for op in ops {
        match op {
            PatchOp::Add { path, content } => {
                if content.contains(crate::secrets::HIDDEN) {
                    return Err(format!(
                        "Not done: `*** Add File: {path}` contains {}, which is only a stand-in for a secret LS Code hid from you.",
                        crate::secrets::HIDDEN
                    ));
                }
                let p = resolve(cwd, &path);
                let shown = display_path(cwd, &p);
                let key = ensure_loaded(&mut vfs, &mut order, &p)?;
                if vfs[&key].2.is_some() {
                    return Err(format!("Cannot add {shown}: file already exists (use `*** Update File:` to modify it)."));
                }
                vfs.get_mut(&key).unwrap().2 = Some(content.clone());
                preview_parts.push(diff_text("", &content, &shown));
                report_items.push(format!("created {shown}"));
                n_add += 1;
            }
            PatchOp::Delete { path } => {
                let p = resolve(cwd, &path);
                let shown = display_path(cwd, &p);
                let key = ensure_loaded(&mut vfs, &mut order, &p)?;
                let Some(prev) = vfs[&key].2.clone() else {
                    return Err(format!("Cannot delete {shown}: file does not exist."));
                };
                vfs.get_mut(&key).unwrap().2 = None;
                preview_parts.push(diff_text(&prev, "", &shown));
                report_items.push(format!("deleted {shown}"));
                n_del += 1;
            }
            PatchOp::Update { path, move_to, hunks } => {
                for h in &hunks {
                    for pl in &h.lines {
                        if let PatchLine::Add(s) = pl {
                            if s.contains(crate::secrets::HIDDEN) {
                                return Err(format!(
                                    "Not done: `*** Update File: {path}` writes {}, which is only a stand-in for a secret LS Code hid from you.",
                                    crate::secrets::HIDDEN
                                ));
                            }
                        }
                    }
                }
                let src = resolve(cwd, &path);
                let shown_src = display_path(cwd, &src);
                let src_key = ensure_loaded(&mut vfs, &mut order, &src)?;
                let Some(prev) = vfs[&src_key].2.clone() else {
                    return Err(format!("Cannot update {shown_src}: file does not exist."));
                };
                let updated = apply_patch_hunks(&prev, &hunks, &shown_src)?;
                if let Some(dst_raw) = move_to {
                    let dst = resolve(cwd, &dst_raw);
                    let shown_dst = display_path(cwd, &dst);
                    let dst_key = ensure_loaded(&mut vfs, &mut order, &dst)?;
                    if dst_key != src_key {
                        if vfs[&dst_key].2.is_some() {
                            return Err(format!("Cannot move {shown_src} to {shown_dst}: destination already exists."));
                        }
                        vfs.get_mut(&src_key).unwrap().2 = None;
                        let src_enc = encs.borrow().get(&src_key).copied();
                        if let Some(enc) = src_enc {
                            encs.borrow_mut().insert(dst_key.clone(), enc);
                        }
                    } else if src != dst {
                        // Case-only rename on Windows/case-insensitive filesystems.
                        case_renames.push((vfs[&src_key].0.clone(), dst.clone()));
                        vfs.get_mut(&src_key).unwrap().0 = dst.clone();
                    }
                    vfs.get_mut(&dst_key).unwrap().2 = Some(updated.clone());
                    let header = format!("{shown_src} -> {shown_dst}");
                    if prev == updated {
                        preview_parts.push(format!("--- {shown_src}\n+++ {shown_dst}\n@@ rename (content unchanged) @@\n"));
                    } else {
                        preview_parts.push(diff_text(&prev, &updated, &header));
                    }
                    report_items.push(format!("moved {shown_src} → {shown_dst}"));
                    n_mov += 1;
                } else {
                    vfs.get_mut(&src_key).unwrap().2 = Some(updated.clone());
                    preview_parts.push(diff_text(&prev, &updated, &shown_src));
                    report_items.push(format!("updated {shown_src}"));
                    n_upd += 1;
                }
            }
        }
    }

    let mut writes = Vec::new();
    let mut deletes = Vec::new();
    let mut all_paths = Vec::new();
    for k in order {
        let Some((p, initial, final_val)) = vfs.remove(&k) else { continue };
        all_paths.push(p.clone());
        match (initial, final_val) {
            (_, Some(content)) => writes.push((p, content, encs.borrow().get(&k).copied().unwrap_or(crate::textenc::Encoding::Utf8))),
            (Some(_), None) => deletes.push(p),
            (None, None) => {}
        }
    }
    let summary = if report_items.len() == 1 {
        let item = &report_items[0];
        let mut chars = item.chars();
        match chars.next() {
            Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
            None => "Apply patch".to_string(),
        }
    } else {
        let mut counts = Vec::new();
        if n_add > 0 { counts.push(format!("+{n_add}")); }
        if n_upd > 0 { counts.push(format!("~{n_upd}")); }
        if n_mov > 0 { counts.push(format!("→{n_mov}")); }
        if n_del > 0 { counts.push(format!("-{n_del}")); }
        format!("Apply patch ({} files: {})", report_items.len(), counts.join(" "))
    };
    Ok(StagedPatch {
        writes,
        deletes,
        case_renames,
        all_paths,
        summary,
        preview_diff: preview_parts.join("\n"),
        report_items,
    })
}

/// Returns `(all_touched_paths, surviving_written_paths)` for an `apply_patch` call.
/// `all_touched_paths` is used for permission rules, secret/file guards, checkpoints, `before_edit` hooks,
/// and read-cache invalidation; `surviving_written_paths` is used for `after_edit` hooks and LSP diagnostics.
pub fn apply_patch_paths(args: &Value, cwd: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let Some(raw) = args.get("patch").and_then(Value::as_str) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(ops) = parse_structured_patch(raw) else {
        return (Vec::new(), Vec::new());
    };
    let mut all_seen = std::collections::HashSet::new();
    let mut all_paths = Vec::new();
    let mut surviving_map: std::collections::HashMap<String, Option<PathBuf>> = std::collections::HashMap::new();
    let mut surviving_order: Vec<String> = Vec::new();
    let mut record = |p: PathBuf, alive: bool| {
        let k = path_dedup_key(&p);
        if all_seen.insert(k.clone()) {
            all_paths.push(p.clone());
            surviving_order.push(k.clone());
        }
        surviving_map.insert(k, if alive { Some(p) } else { None });
    };
    for op in ops {
        match op {
            PatchOp::Add { path, .. } => record(resolve(cwd, &path), true),
            PatchOp::Delete { path } => record(resolve(cwd, &path), false),
            PatchOp::Update { path, move_to, .. } => {
                let src = resolve(cwd, &path);
                if let Some(dst_raw) = move_to {
                    let dst = resolve(cwd, &dst_raw);
                    if path_dedup_key(&src) != path_dedup_key(&dst) {
                        record(src, false);
                    }
                    record(dst, true);
                } else {
                    record(src, true);
                }
            }
        }
    }
    let surviving = surviving_order.into_iter().filter_map(|k| surviving_map.remove(&k).flatten()).collect();
    (all_paths, surviving)
}

/// Extracts raw path strings and `created` flags from an `apply_patch` JSON payload (for compaction & ledger).
pub fn apply_patch_raw_paths(args: &Value) -> Vec<(String, bool)> {
    let Some(raw) = args.get("patch").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Ok(ops) = parse_structured_patch(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for op in ops {
        match op {
            PatchOp::Add { path, .. } => out.push((path, true)),
            PatchOp::Delete { path } => out.push((path, false)),
            PatchOp::Update { path, move_to, .. } => {
                out.push((path, false));
                if let Some(dst) = move_to {
                    out.push((dst, true));
                }
            }
        }
    }
    out
}

fn apply_patch(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let staged = stage_apply_patch(args, &ctx.cwd)?;
    let mut snap_paths = apply_patch_paths(args, &ctx.cwd).0;
    for (src, dst) in &staged.case_renames {
        snap_paths.push(src.clone());
        snap_paths.push(dst.clone());
    }
    let before = snapshot(snap_paths)?;
    let mut next = before.clone();
    for (p, content, enc) in &staged.writes {
        let bytes = crate::textenc::encode(content, *enc).map_err(|why| format!("{}: {why}", display_path(&ctx.cwd, p)))?;
        next.insert(p.clone(), Some(bytes));
    }
    for p in &staged.deletes {
        next.insert(p.clone(), None);
    }
    // Perform two-step temp renames for case-only moves so Windows/macOS filesystems update casing.
    for (src, dst) in &staged.case_renames {
        if src.exists() && src != dst {
            let tmp = src.with_file_name(format!(".lscode-rename-{}.tmp", uuid::Uuid::new_v4().simple()));
            std::fs::rename(src, &tmp).map_err(|e| format!("Could not rename {}: {}", display_path(&ctx.cwd, src), io_reason(&e)))?;
            if let Err(e) = std::fs::rename(&tmp, dst) {
                let _ = std::fs::rename(&tmp, src);
                return Err(format!("Could not rename to {}: {}", display_path(&ctx.cwd, dst), io_reason(&e)));
            }
        }
    }
    commit(&before, &next)?;
    Ok(format!("Applied patch ({} operation{}): {}.", staged.report_items.len(), if staged.report_items.len() == 1 { "" } else { "s" }, staged.report_items.join(", ")))
}

/// Apply participant restrictions to each result before reading or disclosing it.
/// Checking just the directory passed to grep would miss rules on files beneath it.
type ReadFilter = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

pub(crate) async fn filtered_read(name: &str, args: &Value, ctx: &ToolContext, allowed: ReadFilter) -> ToolOutput {
    let (name, args, ctx) = (name.to_owned(), args.clone(), ctx.clone());
    let result = tokio::task::spawn_blocking(move || {
        let root = resolve_dir(&ctx.cwd, arg_opt_str(&args, "path").unwrap_or("."));
        if !allowed(&root) {
            return Err("This path is unavailable to this participant.".to_string());
        }
        match name.as_str() {
            "read_file" => {
                // Redact the entire document first. Slicing before redaction can
                // expose the middle of a multi-line key without its delimiters.
                if !root.is_file() || is_binary_ext(&root) {
                    return Err("Choose an ordinary project text file.".into());
                }
                const LIMIT: u64 = 5_000_000;
                let mut raw = Vec::new();
                std::fs::File::open(&root).and_then(|f| f.take(LIMIT + 1).read_to_end(&mut raw))
                    .map_err(|_| "Could not read this file as text.")?;
                let text = match crate::textenc::decode(&raw) {
                    Some((text, _)) if raw.len() as u64 <= LIMIT && !text.contains('\0') => text,
                    _ => return Err("This file is too large or contains binary data.".into()),
                };
                let redacted = crate::secrets::guard(text, false);
                render_file_slice(&args, &root, redacted.len() as u64, redacted.as_bytes())
            }
            "list_dir" => list_dir_filtered(&args, &ctx, Some(allowed)),
            "glob" => glob_filtered(&args, &ctx, Some(allowed)),
            "grep" => grep_filtered(&args, &ctx, Some(allowed)),
            "repo_map" => repo_map_in(&ctx.cwd, &args, &ctx.cancel, Some(allowed)),
            _ => Err("Only project reads are available.".into()),
        }
    }).await;
    match result {
        Ok(Ok(text)) => ToolOutput::ok(text),
        Ok(Err(e)) => ToolOutput::err(e),
        Err(e) => ToolOutput::err(format!("Project read stopped: {e}")),
    }
}

fn list_dir(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    list_dir_filtered(args, ctx, None)
}

fn list_dir_filtered(args: &Value, ctx: &ToolContext, allowed: Option<ReadFilter>) -> Result<String, String> {
    let p = resolve_dir(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Some(accept) = allowed {
        if !p.is_dir() {
            return Err("Choose a project folder to list.".into());
        }
        for entry in WalkBuilder::new(&p).require_git(false).max_depth(Some(1)).build().flatten().skip(1) {
            if !accept(entry.path()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().is_some_and(|t| t.is_dir()) {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
    } else {
        let rd = std::fs::read_dir(&p).map_err(|e| format!("Could not list {}: {}", display_path(&ctx.cwd, &p), io_reason(&e)))?;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = match e.file_type() {
                Ok(t) if t.is_dir() => true,
                Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false),
                _ => false,
            };
            if is_dir {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
    }
    dirs.sort_by_key(|s| s.to_lowercase());
    files.sort_by_key(|s| s.to_lowercase());
    let all: Vec<String> = dirs.into_iter().chain(files).collect();
    if all.is_empty() {
        return Ok("(the folder is empty)".to_string());
    }
    let total = all.len();
    let mut out = String::new();
    let mut shown = 0usize;
    for item in all.into_iter().take(250) {
        if !out.is_empty() && out.len() + item.len() + 1 > 16_000 {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&item);
        shown += 1;
    }
    if shown < total {
        out.push_str(&format!("\n... and {} more", total - shown));
    }
    Ok(out)
}

fn walk_builder(root: &Path, allowed: Option<ReadFilter>) -> WalkBuilder {
    let mut b = WalkBuilder::new(root);
    b.require_git(false).hidden(false).filter_entry(move |e| {
        if allowed.as_ref().is_some_and(|accept| !accept(e.path())) {
            return false;
        }
        if e.depth() == 0 {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        !matches!(
            name.as_ref(),
            ".git" | "node_modules" | "target" | ".venv" | "venv" | "__pycache__" | ".next" | ".nuxt" | ".turbo" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | "dist" | "build" | "coverage" | ".cache"
        )
    });
    b
}

/// Known binary file extensions skipped in `grep` before paying an `fs::read` syscall.
pub(crate) fn is_binary_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tiff" | "tif" | "avif"
            | "pdf" | "zip" | "gz" | "tar" | "tgz" | "7z" | "rar" | "xz" | "zst" | "bz2"
            | "wasm" | "exe" | "dll" | "so" | "dylib" | "pdb" | "obj" | "o" | "a" | "lib"
            | "class" | "jar" | "pyc" | "pyo" | "rlib" | "rmeta"
            | "mp3" | "mp4" | "mov" | "avi" | "mkv" | "wav" | "flac" | "ogg" | "webm"
            | "ttf" | "otf" | "woff" | "woff2" | "eot"
            | "sqlite" | "sqlite3" | "db" | "parquet" | "bin" | "dat"
    )
}

fn glob(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    glob_filtered(args, ctx, None)
}

fn glob_filtered(args: &Value, ctx: &ToolContext, allowed: Option<ReadFilter>) -> Result<String, String> {
    let pattern = arg_str(args, "pattern")?;
    let root = resolve_dir(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    if !root.exists() {
        return Err(format!("Could not search {}: it does not exist.", display_path(&ctx.cwd, &root)));
    }
    let matcher = Arc::new(Glob::new(pattern).map_err(|e| format!("That pattern is not valid: {e}"))?.compile_matcher());
    let has_slash = pattern.contains('/');
    let hits: Arc<Mutex<Vec<(std::time::SystemTime, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let hit_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let capped = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cwd = ctx.cwd.clone();
    let cancel = ctx.cancel.clone();
    struct FlushHits {
        local: Vec<(std::time::SystemTime, String)>,
        shared: Arc<Mutex<Vec<(std::time::SystemTime, String)>>>,
    }
    impl Drop for FlushHits {
        fn drop(&mut self) {
            if !self.local.is_empty() {
                self.shared.lock().unwrap().append(&mut self.local);
            }
        }
    }
    const MAX_GLOB_SCAN_HITS: usize = 4_000;
    walk_builder(&root, allowed).build_parallel().run(|| {
        let matcher = matcher.clone();
        let cancelled = cancelled.clone();
        let hit_count = hit_count.clone();
        let capped = capped.clone();
        let root = root.clone();
        let cwd = cwd.clone();
        let cancel = cancel.clone();
        let mut buf = FlushHits { local: Vec::new(), shared: hits.clone() };
        Box::new(move |res| {
            if cancel.is_cancelled() {
                cancelled.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            if capped.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = res else { return WalkState::Continue };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
            if matcher.is_match(&rel) || (!has_slash && matcher.is_match(entry.file_name())) {
                let prev = hit_count.fetch_add(1, Ordering::Relaxed);
                if prev >= MAX_GLOB_SCAN_HITS {
                    capped.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
                buf.local.push((modified, display_path(&cwd, entry.path())));
                if buf.local.len() >= 64 {
                    buf.shared.lock().unwrap().append(&mut buf.local);
                }
            }
            WalkState::Continue
        })
    });
    if cancelled.load(Ordering::Relaxed) || ctx.cancel.is_cancelled() {
        return Err("Stopped.".to_string());
    }
    let mut hits = Arc::try_unwrap(hits).unwrap_or_else(|a| Mutex::new(a.lock().unwrap().clone())).into_inner().unwrap();
    if hits.is_empty() {
        return Ok("No files match.".to_string());
    }
    hits.sort_by(|a, b| {
        path_priority(&a.1)
            .cmp(&path_priority(&b.1))
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| a.1.cmp(&b.1))
    });
    let extra = hits.len().saturating_sub(200);
    let mut out = hits.into_iter().take(200).map(|h| h.1).collect::<Vec<_>>().join("\n");
    if capped.load(Ordering::Relaxed) {
        out.push_str("\n... (scan capped at 4,000 matches — use a narrower pattern or path)");
    } else if extra > 0 {
        out.push_str(&format!("\n... and {extra} more. Use a narrower pattern."));
    }
    Ok(out)
}

fn grep(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    grep_filtered(args, ctx, None)
}

/// Splits comma-separated glob specs while preserving `{a,b}` brace groups, supporting `!negated` patterns.
struct GrepGlobFilter {
    include: Option<(globset::GlobSet, bool)>,
    exclude: Option<(globset::GlobSet, bool)>,
}

impl GrepGlobFilter {
    fn parse(raw: &str) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut brace_depth = 0usize;
        for ch in raw.chars() {
            match ch {
                '{' => { brace_depth += 1; cur.push(ch); }
                '}' => { brace_depth = brace_depth.saturating_sub(1); cur.push(ch); }
                ',' if brace_depth == 0 => {
                    let t = cur.trim();
                    if !t.is_empty() { parts.push(t.to_string()); }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
        let t = cur.trim();
        if !t.is_empty() { parts.push(t.to_string()); }
        let mut inc_b = GlobSetBuilder::new();
        let mut exc_b = GlobSetBuilder::new();
        let (mut has_inc, mut inc_slash, mut has_exc, mut exc_slash) = (false, false, false, false);
        for p in parts {
            if let Some(neg) = p.strip_prefix('!') {
                let neg = neg.trim();
                if neg.is_empty() { continue; }
                exc_b.add(Glob::new(neg).map_err(|e| format!("That glob is not valid: {e}"))?);
                has_exc = true;
                exc_slash |= neg.contains('/');
            } else {
                inc_b.add(Glob::new(&p).map_err(|e| format!("That glob is not valid: {e}"))?);
                has_inc = true;
                inc_slash |= p.contains('/');
            }
        }
        Ok(Self {
            include: if has_inc { Some((inc_b.build().map_err(|e| e.to_string())?, inc_slash)) } else { None },
            exclude: if has_exc { Some((exc_b.build().map_err(|e| e.to_string())?, exc_slash)) } else { None },
        })
    }

    fn matches(&self, rel: &str, fname: &std::ffi::OsStr) -> bool {
        if let Some((ref exc, has_slash)) = self.exclude {
            if exc.is_match(rel) || (!has_slash && exc.is_match(fname)) {
                return false;
            }
        }
        if let Some((ref inc, has_slash)) = self.include {
            return inc.is_match(rel) || (!has_slash && inc.is_match(fname));
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GrepMode {
    Content,
    FilesWithMatches,
    Count,
}

fn grep_filtered(args: &Value, ctx: &ToolContext, allowed: Option<ReadFilter>) -> Result<String, String> {
    // Redact before adding "path:line:" prefixes, which would obscure assignment
    // patterns such as API_KEY=... from the usual tool-output guard.
    let scoped = allowed.is_some();
    let raw_pattern = arg_str(args, "pattern")?;
    let literal = args.get("literal").and_then(Value::as_bool).unwrap_or(false);
    let multiline = args.get("multiline").and_then(Value::as_bool).unwrap_or(false);
    let files_only = args.get("files_only").and_then(Value::as_bool).unwrap_or(false);
    let mode = match arg_opt_str(args, "output_mode").map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("files_with_matches" | "files") => GrepMode::FilesWithMatches,
        Some("count") => GrepMode::Count,
        _ if files_only => GrepMode::FilesWithMatches,
        _ => GrepMode::Content,
    };
    let context_lines = (arg_u64(args, "context_lines").unwrap_or(0) as usize).min(10);
    let mut pattern_owned = if literal { regex::escape(raw_pattern) } else { raw_pattern.to_string() };
    let root = resolve_dir(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    if !root.exists() {
        return Err(format!("Could not search {}: it does not exist.", display_path(&ctx.cwd, &root)));
    }
    let ci = args.get("case_insensitive").and_then(Value::as_bool).unwrap_or(false);
    let build_re = |pat: &str| {
        let mut b = regex::RegexBuilder::new(pat);
        b.case_insensitive(ci);
        if multiline {
            b.multi_line(true).dot_matches_new_line(true);
        }
        b.build()
    };
    // A pattern that is not a regular expression is nearly always a piece of code looked for as it
    // is (`foo(`, `a[0]`, `x++`). It is searched for as plain text, and the answer says so, instead
    // of costing a round trip to learn about escaping.
    let mut note = String::new();
    let re = match build_re(&pattern_owned) {
        Ok(re) => re,
        Err(e) => {
            if literal {
                return Err(format!("That regular expression is not valid: {e}"));
            }
            pattern_owned = regex::escape(raw_pattern);
            note = "(The pattern is not a valid regular expression, so it was searched for as plain text.)\n".to_string();
            build_re(&pattern_owned).map_err(|e| format!("That regular expression is not valid: {e}"))?
        }
    };
    let re = Arc::new(re);
    let pattern = pattern_owned.as_str();
    let pattern_ascii = pattern.is_ascii();
    // Whole-file bytes regex uses SIMD literal prefiltering so non-matching files short-circuit in microseconds.
    let mut bytes_rb = regex::bytes::RegexBuilder::new(pattern);
    bytes_rb.case_insensitive(ci).multi_line(true).crlf(true);
    if multiline {
        bytes_rb.dot_matches_new_line(true);
    }
    let bytes_re = Arc::new(bytes_rb.build().ok());
    let filter = match arg_opt_str(args, "glob") {
        Some(g) => Some(Arc::new(GrepGlobFilter::parse(g)?)),
        None => None,
    };
    let max = (arg_u64(args, "max_results").unwrap_or(100) as usize).clamp(1, 1000);

    // Helper: extract matches for one file into `(matched_count, rendered_lines)`.
    let match_in_text = |shown: &str, text: &str, per_file_cap: usize| -> (usize, Vec<(String, bool)>) {
        if multiline {
            let mut matched_lines: Vec<usize> = Vec::new();
            let mut count = 0usize;
            for m in re.find_iter(text) {
                count += 1;
                let line_idx = text[..m.start()].bytes().filter(|&b| b == b'\n').count();
                if matched_lines.last().copied() != Some(line_idx) && matched_lines.len() <= per_file_cap {
                    matched_lines.push(line_idx);
                }
                if mode == GrepMode::FilesWithMatches {
                    return (1, vec![(shown.to_string(), true)]);
                }
                if mode == GrepMode::Content && matched_lines.len() > per_file_cap {
                    break;
                }
            }
            if count == 0 {
                return (0, Vec::new());
            }
            if mode == GrepMode::Count {
                return (1, vec![(format!("{shown}:{count}"), true)]);
            }
            matched_lines.truncate(per_file_cap);
            let all_lines: Vec<&str> = text.lines().collect();
            let matched_set: std::collections::HashSet<usize> = matched_lines.iter().copied().collect();
            let mut out = Vec::new();
            let mut emitted_until: Option<usize> = None;
            for &mi in &matched_lines {
                let lo = mi.saturating_sub(context_lines);
                let hi = (mi + context_lines).min(all_lines.len().saturating_sub(1));
                let start = match emitted_until {
                    Some(prev) if lo <= prev + 1 => prev + 1,
                    _ => {
                        if emitted_until.is_some() && context_lines > 0 {
                            out.push(("--".to_string(), false));
                        }
                        lo
                    }
                };
                for idx in start..=hi {
                    let is_m = matched_set.contains(&idx);
                    let sep = if is_m { ':' } else { '-' };
                    out.push((format!("{shown}:{}{sep} {}", idx + 1, clip(all_lines[idx].trim_end(), 300)), is_m));
                }
                emitted_until = Some(hi);
            }
            return (matched_lines.len(), out);
        }
        match mode {
            GrepMode::FilesWithMatches => {
                if text.lines().any(|line| re.is_match(line)) {
                    (1, vec![(shown.to_string(), true)])
                } else {
                    (0, Vec::new())
                }
            }
            GrepMode::Count => {
                let c = text.lines().filter(|line| re.is_match(line)).count();
                if c > 0 { (1, vec![(format!("{shown}:{c}"), true)]) } else { (0, Vec::new()) }
            }
            GrepMode::Content if context_lines == 0 => {
                let mut hits = Vec::new();
                for (i, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        hits.push((format!("{shown}:{}: {}", i + 1, clip(line.trim_end(), 300)), true));
                        if hits.len() >= per_file_cap {
                            break;
                        }
                    }
                }
                let n = hits.len();
                (n, hits)
            }
            GrepMode::Content => {
                let all_lines: Vec<&str> = text.lines().collect();
                let mut matched_idx = Vec::new();
                for (i, line) in all_lines.iter().enumerate() {
                    if re.is_match(line) {
                        matched_idx.push(i);
                        if matched_idx.len() >= per_file_cap {
                            break;
                        }
                    }
                }
                if matched_idx.is_empty() {
                    return (0, Vec::new());
                }
                let matched_set: std::collections::HashSet<usize> = matched_idx.iter().copied().collect();
                let mut hits = Vec::new();
                let mut emitted_until: Option<usize> = None;
                for &mi in &matched_idx {
                    let lo = mi.saturating_sub(context_lines);
                    let hi = (mi + context_lines).min(all_lines.len().saturating_sub(1));
                    let start = match emitted_until {
                        Some(prev) if lo <= prev + 1 => prev + 1,
                        _ => {
                            if emitted_until.is_some() {
                                hits.push(("--".to_string(), false));
                            }
                            lo
                        }
                    };
                    for idx in start..=hi {
                        let is_m = matched_set.contains(&idx);
                        let sep = if is_m { ':' } else { '-' };
                        hits.push((format!("{shown}:{}{sep} {}", idx + 1, clip(all_lines[idx].trim_end(), 300)), is_m));
                    }
                    emitted_until = Some(hi);
                }
                (matched_idx.len(), hits)
            }
        }
    };

    // Fast-path single-file grep without spinning up a WalkBuilder threadpool.
    if root.is_file() {
        if is_binary_ext(&root) {
            return Ok("No matches.".to_string());
        }
        let shown = display_path(&ctx.cwd, &root);
        if let Some(f) = &filter {
            let fname = root.file_name().unwrap_or_default();
            if !f.matches(&shown, fname) {
                return Ok("No matches.".to_string());
            }
        }
        if !multiline && std::fs::metadata(&root).map(|m| m.len() > MAX_GREP_WHOLE_FILE).unwrap_or(false) {
            return grep_large_file(&root, &shown, &re, max, mode, context_lines, scoped, &ctx.cancel).map(|out| format!("{note}{out}"));
        }
        let Ok(bytes) = std::fs::read(&root) else { return Ok("No matches.".to_string()) };
        let Some(text) = search_text(&bytes, bytes_re.as_ref().as_ref(), pattern_ascii) else {
            return Ok("No matches.".to_string());
        };
        let text = if scoped { std::borrow::Cow::Owned(crate::secrets::redact(&text).0) } else { text };
        let (_, hits) = match_in_text(&shown, &text, max + 1);
        if hits.is_empty() {
            return Ok("No matches.".to_string());
        }
        let mut out_lines = Vec::new();
        let mut total_chars = 0usize;
        let mut match_seen = 0usize;
        let mut truncated = false;
        for (row, is_m) in hits {
            if (is_m && match_seen >= max) || (!out_lines.is_empty() && total_chars + row.len() > MAX_GREP_CHARS) {
                truncated = true;
                break;
            }
            if is_m { match_seen += 1; }
            total_chars += row.len() + 1;
            out_lines.push(row);
        }
        let mut text_out = out_lines.join("\n");
        if truncated {
            text_out.push_str(&format!("\n... (showing first {match_seen} matches; narrow the pattern or path)"));
        }
        return Ok(format!("{note}{text_out}"));
    }

    // Collect a bounded pre-sort candidate pool across threads with a per-file hit cap so one
    // noisy file or tests/ worker never starves higher-priority `src/` files before sorting!
    let pool_cap = (max.saturating_mul(8)).clamp(800, 4000);
    let per_file_cap = if mode == GrepMode::Content { (max / 4).clamp(15, 100) } else { 1 };
    let state = Arc::new(Mutex::new((Vec::<(String, Vec<(String, bool)>)>::new(), 0usize, false)));
    let skipped_large = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cwd = ctx.cwd.clone();
    let cancel = ctx.cancel.clone();
    walk_builder(&root, allowed).build_parallel().run(|| {
        let bytes_re = bytes_re.clone();
        let filter = filter.clone();
        let state = state.clone();
        let stop = stop.clone();
        let cancelled = cancelled.clone();
        let root = root.clone();
        let cwd = cwd.clone();
        let cancel = cancel.clone();
        let skipped_large = skipped_large.clone();
        Box::new(move |res| {
            if cancel.is_cancelled() {
                cancelled.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            if stop.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = res else { return WalkState::Continue };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            let path = entry.path();
            if is_binary_ext(path) {
                return WalkState::Continue;
            }
            if let Some(f) = &filter {
                let rel = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
                if !f.matches(&rel, entry.file_name()) {
                    return WalkState::Continue;
                }
            }
            if entry.metadata().map(|m| m.len() > MAX_GREP_WALK_FILE).unwrap_or(false) {
                skipped_large.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            }
            let Ok(bytes) = std::fs::read(path) else { return WalkState::Continue };
            let Some(text) = search_text(&bytes, bytes_re.as_ref().as_ref(), pattern_ascii) else {
                return WalkState::Continue;
            };
            let text = if scoped { std::borrow::Cow::Owned(crate::secrets::redact(&text).0) } else { text };
            let shown = display_path(&cwd, path);
            let (mcount, file_hits) = match_in_text(&shown, &text, per_file_cap);
            if !file_hits.is_empty() {
                let mut guard = state.lock().unwrap();
                if guard.1 >= pool_cap {
                    guard.2 = true;
                    stop.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                guard.1 += mcount.max(1);
                guard.0.push((shown, file_hits));
                if guard.1 >= pool_cap {
                    guard.2 = true;
                    stop.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
            }
            WalkState::Continue
        })
    });
    if cancelled.load(Ordering::Relaxed) || ctx.cancel.is_cancelled() {
        return Err("Stopped.".to_string());
    }
    let (mut groups, _, pool_capped) = Arc::try_unwrap(state).unwrap_or_else(|a| Mutex::new(a.lock().unwrap().clone())).into_inner().unwrap();
    let skipped = skipped_large.load(Ordering::Relaxed);
    if groups.is_empty() {
        let skipped_note = match skipped {
            0 => String::new(),
            1 => "\n(1 file over 5 MB was not searched. Name it in `path` to search it.)".to_string(),
            n => format!("\n({n} files over 5 MB were not searched. Name one in `path` to search it.)"),
        };
        return Ok(format!("{note}No matches.{skipped_note}"));
    }
    // Sort deterministically by `(path_priority, path)` BEFORE applying `max` and `MAX_GREP_CHARS`,
    // so `src/` files always win over `tests/` / generated files regardless of thread scheduling.
    groups.sort_by(|a, b| path_priority(&a.0).cmp(&path_priority(&b.0)).then_with(|| a.0.cmp(&b.0)));
    let mut final_lines: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    let mut match_count = 0usize;
    let mut more = pool_capped;
    'outer: for (_, file_hits) in groups {
        for (hit, is_match) in file_hits {
            if (is_match && match_count >= max) || (total_chars > 0 && total_chars + hit.len() > MAX_GREP_CHARS) {
                more = true;
                break 'outer;
            }
            total_chars += hit.len() + 1;
            if is_match {
                match_count += 1;
            }
            final_lines.push(hit);
        }
    }
    let mut s = final_lines.join("\n");
    if more {
        s.push_str(&format!("\n... stopped at {match_count} matches. Narrow the search or pass a path/glob."));
    }
    Ok(format!("{note}{s}"))
}

/// The largest file a search of a folder looks into: larger ones are data or bundles, and are searched when named.
const MAX_GREP_WALK_FILE: u64 = 5_000_000;
/// The largest file a search reads whole when it is named. A larger one is searched line by line.
const MAX_GREP_WHOLE_FILE: u64 = 20 * 1024 * 1024;

/// A file's bytes as the text a search runs over. None for a binary file, and for a file the quick
/// check on its bytes already shows has no match. UTF-16 and Windows-1252 files are searched as
/// their characters, and a byte-order mark is not part of line 1.
fn search_text<'a>(bytes: &'a [u8], bytes_re: Option<&regex::bytes::Regex>, pattern_ascii: bool) -> Option<Cow<'a, str>> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return crate::textenc::decode(bytes).map(|(text, _)| Cow::Owned(text));
    }
    if crate::textenc::is_binary(bytes) {
        return None;
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let miss = bytes_re.is_some_and(|bre| !bre.is_match(body));
    // A pattern of plain ASCII matches the same bytes whatever the file's encoding.
    if miss && pattern_ascii {
        return None;
    }
    match std::str::from_utf8(body) {
        Ok(_) if miss => None,
        Ok(text) => Some(Cow::Borrowed(text)),
        Err(_) => crate::textenc::decode(body).map(|(text, _)| Cow::Owned(text)),
    }
}

/// Searches one large file line by line, without loading it, supporting context lines and count mode.
fn grep_large_file(
    path: &Path,
    shown: &str,
    re: &regex::Regex,
    max: usize,
    mode: GrepMode,
    context_lines: usize,
    scoped: bool,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut out: Vec<String> = Vec::new();
    let mut before_buf: std::collections::VecDeque<(usize, String)> = std::collections::VecDeque::with_capacity(context_lines + 1);
    let (mut line_no, mut chars, mut matches, mut more) = (0usize, 0usize, 0usize, false);
    let mut after_rem = 0usize;
    let mut last_emitted = 0usize;
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if line_no == 1 && crate::textenc::is_binary(&buf) {
            return Ok("No matches.".to_string());
        }
        if line_no % 4096 == 0 && cancel.is_cancelled() {
            return Err("Stopped.".to_string());
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        let is_match = re.is_match(line);
        if is_match {
            matches += 1;
            if mode == GrepMode::FilesWithMatches {
                return Ok(shown.to_string());
            }
            if mode == GrepMode::Count {
                continue;
            }
            if matches > max {
                more = true;
                break;
            }
            if context_lines > 0 && last_emitted > 0 {
                let first_ctx = before_buf.front().map(|(ln, _)| *ln).unwrap_or(line_no);
                if first_ctx > last_emitted + 1 {
                    out.push("--".to_string());
                }
            }
            while let Some((bln, bline)) = before_buf.pop_front() {
                if bln > last_emitted {
                    let row = format!("{shown}:{bln}- {}", clip(&bline, 300));
                    if !out.is_empty() && chars + row.len() > MAX_GREP_CHARS {
                        more = true;
                        break;
                    }
                    chars += row.len() + 1;
                    out.push(row);
                    last_emitted = bln;
                }
            }
            if more {
                break;
            }
            let safe_line = if scoped { Cow::Owned(crate::secrets::redact(line).0) } else { Cow::Borrowed(line) };
            let row = format!("{shown}:{line_no}: {}", clip(safe_line.trim_end(), 300));
            if !out.is_empty() && chars + row.len() > MAX_GREP_CHARS {
                more = true;
                break;
            }
            chars += row.len() + 1;
            out.push(row);
            last_emitted = line_no;
            after_rem = context_lines;
        } else if mode == GrepMode::Content {
            if after_rem > 0 {
                let safe_line = if scoped { Cow::Owned(crate::secrets::redact(line).0) } else { Cow::Borrowed(line) };
                let row = format!("{shown}:{line_no}- {}", clip(safe_line.trim_end(), 300));
                if !out.is_empty() && chars + row.len() > MAX_GREP_CHARS {
                    more = true;
                    break;
                }
                chars += row.len() + 1;
                out.push(row);
                last_emitted = line_no;
                after_rem -= 1;
            } else if context_lines > 0 {
                if before_buf.len() >= context_lines {
                    before_buf.pop_front();
                }
                let safe_line = if scoped { crate::secrets::redact(line).0 } else { line.to_string() };
                before_buf.push_back((line_no, safe_line));
            }
        }
    }
    if mode == GrepMode::Count {
        return Ok(if matches == 0 { "No matches.".to_string() } else { format!("{shown}:{matches}") });
    }
    if out.is_empty() {
        return Ok("No matches.".to_string());
    }
    let mut text = out.join("\n");
    if more {
        text.push_str(&format!("\n... (showing first {} matches; narrow the pattern)", matches.min(max)));
    }
    Ok(text)
}

async fn shell(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let command = arg_str(args, "command")?;
    let timeout = Duration::from_millis(arg_u64(args, "timeout_ms").unwrap_or(DEFAULT_SHELL_TIMEOUT_MS).clamp(1000, MAX_SHELL_TIMEOUT_MS));
    let proxy = crate::settings::proxy_for_command(ctx.proxy, args.get("use_proxy").and_then(Value::as_bool).unwrap_or(false));
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell.exe"); c.quiet();
        // PowerShell's own web commands ignore the proxy environment, so they are pointed at the proxy directly.
        let ps_proxy = proxy.as_deref().map(powershell_proxy).unwrap_or_default();
        // Preserve exact native `$LASTEXITCODE` across `;`-chained commands and prevent cmdlets from
        // mangling exit codes (e.g. cargo 101 -> 1) or swallowing a failed native exit code.
        // The leading newline before `$__ls_ok` guarantees trailing `# comments` in `command` never eat the trailer.
        let script = format!(
            "$global:LASTEXITCODE = 0; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $OutputEncoding=[Text.Encoding]::UTF8; {ps_proxy}{command}\n$__ls_ok = $?; if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} elseif (-not $__ls_ok) {{ exit 1 }}"
        );
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script]);
        c
    } else {
        static HAS_BASH: OnceLock<bool> = OnceLock::new();
        let bash = *HAS_BASH.get_or_init(|| Path::new("/bin/bash").exists() || Path::new("/usr/bin/bash").exists());
        let mut c = tokio::process::Command::new(if bash { "bash" } else { "sh" }); c.quiet();
        c.args(["-c", command]);
        c
    };
    cmd.current_dir(&ctx.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // Safe non-interactive defaults (only when not already set in the user's environment) so git/pip/pagers
    // never hang waiting for stdin in headless tool execution.
    for (k, v) in [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_PAGER", "cat"),
        ("PAGER", "cat"),
        ("PIP_NO_INPUT", "1"),
        ("DEBIAN_FRONTEND", "noninteractive"),
    ] {
        if std::env::var_os(k).is_none() {
            cmd.env(k, v);
        }
    }
    // LS Code's own sign-in (as an automated run is given it) is not handed to the commands the AI
    // runs: text in a file or a pull request must not be able to talk it into printing or sending it.
    for name in ["LSCODE_TOKEN", "LSCODE_SETUP_CODE", crate::servers::ASKPASS_ENV] {
        cmd.env_remove(name);
    }
    if let Some(p) = &proxy {
        // Set for this one process only; the computer's own settings are not touched.
        cmd.envs(crate::settings::proxy_env(p));
    }
    if args.get("background").and_then(Value::as_bool).unwrap_or(false) {
        let (id, early) = ctx.jobs.start(cmd, command).await?;
        let early = match &proxy {
            Some(p) => crate::settings::proxy_secrets(p).iter().fold(early, |t, secret| t.replace(secret.as_str(), "[proxy]")),
            None => early,
        };
        if let Some(code) = ctx.jobs.nonzero_exit(id) {
            return Err(format!("Background job {id} exited immediately with exit code {code}.\n{early}").trim_end().to_string());
        }
        return Ok(format!("{SHELL_BACKGROUND_PREFIX}{id}. Read more of its output with shell_output, and stop it with shell_stop when the task no longer needs it.\n{early}"));
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", shell_name()))?;
    let pid = child.id().unwrap_or(0);
    // On Windows the command and everything it starts are held together, so that a time limit or
    // a stop ends all of it, and so does LS Code itself being ended in the middle of the command.
    #[cfg(windows)]
    let tree = crate::proc::Tree::of(&child);
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
        mut r: R,
        progress: Option<Arc<dyn Fn(String) + Send + Sync>>,
        last_emit: Arc<Mutex<std::time::Instant>>,
        last_output_at: Arc<Mutex<std::time::Instant>>,
        drain_stop: CancellationToken,
    ) -> Vec<u8> {
        let mut head = Vec::new();
        let mut tail = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut overflow = false;
        // Tail-heavy retention (1/3 head, 2/3 tail) keeps compiler errors, stack traces, and test summaries intact.
        let head_cap = MAX_SHELL_STREAM_BYTES / 3;
        let tail_cap = MAX_SHELL_STREAM_BYTES * 2 / 3;
        loop {
            let n = tokio::select! {
                biased;
                _ = drain_stop.cancelled() => break,
                res = r.read(&mut chunk) => match res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                },
            };
            if let Ok(mut t) = last_output_at.lock() {
                *t = std::time::Instant::now();
            }
            if let Some(cb) = &progress {
                let should_emit = last_emit
                    .lock()
                    .map(|mut t| {
                        if t.elapsed() >= Duration::from_millis(300) {
                            *t = std::time::Instant::now();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if should_emit {
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    let cleaned = strip_ansi_and_cr(&text);
                    if let Some(line) = cleaned.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
                        cb(clip(line, 120));
                    }
                }
            }
            if !overflow && head.len() + n <= head_cap {
                head.extend_from_slice(&chunk[..n]);
            } else {
                overflow = true;
                tail.extend_from_slice(&chunk[..n]);
                if tail.len() > tail_cap * 2 {
                    let drop_n = tail.len() - tail_cap;
                    tail.drain(..drop_n);
                }
            }
        }
        if overflow {
            if tail.len() > tail_cap {
                let drop_n = tail.len() - tail_cap;
                tail.drain(..drop_n);
            }
            head.extend_from_slice(b"\n... (output stream capped) ...\n");
            head.extend_from_slice(&tail);
        }
        head
    }
    let started_at = std::time::Instant::now();
    let last_emit = Arc::new(Mutex::new(started_at - Duration::from_secs(1)));
    let last_output_at = Arc::new(Mutex::new(started_at));
    let drain_stop = CancellationToken::new();
    let p_out = ctx.progress.clone();
    let p_err = ctx.progress.clone();
    let le_out = last_emit.clone();
    let le_err = last_emit.clone();
    let lo_out = last_output_at.clone();
    let lo_err = last_output_at.clone();
    let ds_out = drain_stop.clone();
    let ds_err = drain_stop.clone();
    let out_task = tokio::spawn(async move { read_bounded(stdout, p_out, le_out, lo_out, ds_out).await });
    let err_task = tokio::spawn(async move { read_bounded(stderr, p_err, le_err, lo_err, ds_err).await });

    enum End {
        Done(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }
    let end = tokio::select! {
        s = child.wait() => End::Done(s),
        _ = tokio::time::sleep(timeout) => End::TimedOut,
        _ = ctx.cancel.cancelled() => End::Cancelled,
    };
    if matches!(end, End::Done(_)) {
        // It finished by itself: what it left running on purpose (a build daemon, a window) stays.
        #[cfg(windows)]
        tree.release();
    } else {
        #[cfg(windows)]
        tree.end();
        crate::background::kill_tree(pid);
        let _ = child.kill().await;
    }
    // After a kill the pipes may stay open in a grandchild; signal drain_stop after 2s so
    // read_bounded returns every byte already captured instead of discarding partial output.
    let drain_timer = {
        let stop = drain_stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            stop.cancel();
        })
    };
    let (out_res, err_res) = tokio::join!(out_task, err_task);
    drain_timer.abort();
    let out_bytes = out_res.unwrap_or_default();
    let err_bytes = err_res.unwrap_or_default();
    let out = String::from_utf8(out_bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let err = String::from_utf8(err_bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let mut text = clean_shell_output(out.trim_end());
    let err_clean = clean_shell_output(err.trim_end());
    if !err_clean.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err_clean);
    }
    // The proxy's address and password never reach the model, even if a command prints its environment.
    let text = match &proxy {
        Some(p) => crate::settings::proxy_secrets(p).iter().fold(text, |t, secret| t.replace(secret.as_str(), "[proxy]")),
        None => text,
    };
    let text = ctx.jobs.output_preview(&text, MAX_OUTPUT_CHARS);
    match end {
        End::Cancelled => Err(format!("Stopped by the user.\n{text}").trim_end().to_string()),
        End::TimedOut => {
            let silent_secs = last_output_at.lock().map(|t| t.elapsed().as_secs()).unwrap_or(0);
            let hint = if silent_secs >= 15 {
                format!(" (no output for {silent_secs}s — process may be waiting for interactive input or hung; check non-interactive flags or use background: true)")
            } else {
                String::new()
            };
            Err(format!("The command was stopped after {} seconds without finishing.{hint}\n{text}", timeout.as_secs()).trim_end().to_string())
        }
        End::Done(Err(e)) => Err(format!("The command could not be run: {e}")),
        End::Done(Ok(status)) if status.success() => Ok(if text.is_empty() { SHELL_NO_OUTPUT.to_string() } else { text }),
        End::Done(Ok(status)) => {
            #[cfg(unix)]
            let reason = {
                use std::os::unix::process::ExitStatusExt;
                if let Some(code) = status.code() {
                    format!("Exit code {code}.")
                } else if let Some(sig) = status.signal() {
                    let name = match sig {
                        6 => "SIGABRT",
                        9 => "SIGKILL — possible OOM",
                        11 => "SIGSEGV",
                        13 => "SIGPIPE",
                        15 => "SIGTERM",
                        _ => "signal",
                    };
                    format!("Killed by signal {sig} ({name}).")
                } else {
                    "Exit code unknown.".to_string()
                }
            };
            #[cfg(not(unix))]
            let reason = format!("Exit code {}.", status.code().map(|c| c.to_string()).unwrap_or_else(|| "unknown".into()));
            Err(format!("{reason}\n{text}").trim_end().to_string())
        }
    }
}

/// Strips ANSI CSI/OSC escape sequences and resolves `\r` progress-bar overwrites (keeping only
/// the final overwritten frame of each line) while preserving all UTF-8 text cleanly.
fn strip_ansi_and_cr(raw: &str) -> String {
    // 1. Strip ANSI escape sequences without regex overhead.
    let mut no_ansi = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // An escape sequence is skipped byte by byte, and what follows the escape character can be
        // the first byte of a longer character (binary output, a picture printed to the terminal).
        // The rest of that character is skipped too: cutting the text in the middle of it stops the program.
        if !raw.is_char_boundary(i) {
            i += 1;
            continue;
        }
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    // CSI: ESC [ <params 0x30..=0x3f>* <interm 0x20..=0x2f>* <final 0x40..=0x7e>
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    // OSC: ESC ] ... (BEL 0x07 or ST ESC \)
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' | b'*' | b'+' => {
                    // Charset selection: ESC ( X
                    i = (i + 2).min(bytes.len());
                }
                _ => {
                    i += 1;
                }
            }
        } else {
            // Advance safely over full UTF-8 character from `raw`.
            let ch = raw[i..].chars().next().unwrap();
            no_ansi.push(ch);
            i += ch.len_utf8();
        }
    }

    // 2. Normalize CRLF -> LF, then resolve bare `\r` progress overwrite lines.
    let normalized = no_ansi.replace("\r\n", "\n");
    if !normalized.contains('\r') {
        return normalized;
    }
    let mut resolved = String::with_capacity(normalized.len());
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            resolved.push('\n');
        }
        if line.contains('\r') {
            if let Some(last) = line.split('\r').rev().find(|seg| !seg.is_empty()) {
                resolved.push_str(last);
            }
        } else {
            resolved.push_str(line);
        }
    }
    resolved
}

/// Sanitizes shell command output for token efficiency & clarity:
/// 1. Strips ANSI color/cursor/OSC escape sequences
/// 2. Collapses `\r` progress-bar/spinner overwrite frames to their final state
/// 3. Collapses runs of >= 4 identical consecutive lines (and >= 3 consecutive blank lines)
pub fn clean_shell_output(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let cleaned = strip_ansi_and_cr(raw);
    let mut out: Vec<String> = Vec::new();
    let mut prev: Option<String> = None;
    let mut run = 0usize;

    let flush_run = |out: &mut Vec<String>, prev: &Option<String>, run: usize| {
        if run > 2 {
            if let Some(p) = prev {
                if p.is_empty() {
                    // Keep at most 2 consecutive blank lines.
                } else if run == 3 {
                    out.push(p.clone());
                } else {
                    out.push(format!("... (previous line repeated {} more times)", run - 2));
                }
            }
        }
    };

    for line in cleaned.split('\n') {
        let trimmed_end = line.trim_end_matches([' ', '\t']);
        if prev.as_deref() == Some(trimmed_end) {
            run += 1;
            if run == 2 {
                out.push(trimmed_end.to_string());
            }
        } else {
            flush_run(&mut out, &prev, run);
            prev = Some(trimmed_end.to_string());
            run = 1;
            out.push(trimmed_end.to_string());
        }
    }
    flush_run(&mut out, &prev, run);
    out.join("\n").trim_end().to_string()
}

/// PowerShell lines that make its built-in web commands (Invoke-WebRequest and friends) use an http proxy.
fn powershell_proxy(proxy: &str) -> String {
    let Ok(u) = reqwest::Url::parse(proxy) else { return String::new() };
    if !matches!(u.scheme(), "http" | "https") {
        return String::new();
    }
    let quote = |s: &str| s.replace('\'', "''");
    let (Some(host), Some(port)) = (u.host_str(), u.port_or_known_default()) else { return String::new() };
    let mut s = format!("$lsp = New-Object System.Net.WebProxy('{}://{}:{}'); ", u.scheme(), quote(host), port);
    if !u.username().is_empty() {
        s.push_str(&format!("$lsp.Credentials = New-Object System.Net.NetworkCredential('{}','{}'); ", quote(u.username()), quote(u.password().unwrap_or(""))));
    }
    s.push_str("[System.Net.WebRequest]::DefaultWebProxy = $lsp; ");
    s
}

async fn web_search(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let query = arg_str(args, "query")?;
    let results = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
        r = ctx.api.search(query) => r.map_err(|e| e.to_string())?,
    };
    if results.is_empty() {
        return Ok("No results.".to_string());
    }
    Ok(results.iter().enumerate().map(|(i, r)| format!("[{}] {}\n{}\n{}", i + 1, r.title, r.url, r.snippet)).collect::<Vec<_>>().join("\n\n"))
}

/// Blocks loopback, RFC1918 private, link-local, metadata, and non-HTTP(S) URLs for safe direct HTTP fallback.
fn is_public_http_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http:// and https:// URLs are allowed.".to_string());
    }
    let host = url.host_str().ok_or("URL is missing a host.")?.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".internal") || host == "metadata.google.internal" {
        return Err("Direct fetch blocked for local/private host.".to_string());
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        let private = match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast() || v4.is_multicast()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
        if private {
            return Err("Direct fetch blocked for private/loopback IP.".to_string());
        }
    }
    Ok(url)
}

/// Converts HTML to readable text while preserving `<pre><code>` blocks and headings and stripping scripts/styles/nav.
fn html_to_readable_text(html: &str) -> (String, String) {
    static TITLE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap()
    });
    static STRIP_BLK_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<script[^>]*>.*?</script>|<style[^>]*>.*?</style>|<noscript[^>]*>.*?</noscript>|<svg[^>]*>.*?</svg>|<nav[^>]*>.*?</nav>|<footer[^>]*>.*?</footer>").unwrap()
    });
    static PRE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<pre[^>]*>(.*?)</pre>").unwrap()
    });
    static TAG_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<(/?)(h[1-6]|p|div|li|tr|br|hr|section|article|blockquote)[^>]*>|<[^>]+>").unwrap()
    });
    let decode_entities = |s: &str| {
        s.replace("&nbsp;", " ")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
    };
    let title = TITLE_RE
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| decode_entities(m.as_str()).split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let stripped = STRIP_BLK_RE.replace_all(html, "\n");
    let with_fences = PRE_RE.replace_all(&stripped, |caps: &regex::Captures| {
        let inner = TAG_RE.replace_all(&caps[1], "");
        format!("\n```\n{}\n```\n", decode_entities(inner.trim()))
    });
    let plain = TAG_RE.replace_all(&with_fences, |caps: &regex::Captures| {
        if caps.get(2).is_some() { "\n" } else { "" }
    });
    (title, decode_entities(&plain))
}

async fn direct_web_fetch(url: &str, client: &reqwest::Client) -> Result<crate::api::WebPage, String> {
    let parsed = is_public_http_url(url)?;
    // Verify resolved DNS addresses before connecting to prevent DNS-rebinding SSRF.
    if let (Some(host), Some(port)) = (parsed.host_str(), parsed.port_or_known_default()) {
        if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
            for addr in addrs {
                let ip = addr.ip();
                let private = match ip {
                    std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified(),
                    std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
                };
                if private {
                    return Err("Direct fetch blocked: host resolved to a private IP address.".to_string());
                }
            }
        }
    }
    let res = client
        .get(parsed.as_str())
        .header("User-Agent", format!("LSCode/{}", env!("CARGO_PKG_VERSION")))
        .header("Accept", "text/markdown, text/plain, application/json, text/html;q=0.9, */*;q=0.5")
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| format!("Direct fetch failed: {e}"))?;
    let final_url = res.url().to_string();
    let status = res.status();
    if !status.is_success() {
        return Err(format!("HTTP {} fetching {final_url}.", status.as_u16()));
    }
    let ctype = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ctype.contains("application/pdf") {
        return Ok(crate::api::WebPage {
            url: final_url,
            title: "PDF document".to_string(),
            text: "[PDF binary content returned. Download the file locally or use a PDF reader tool to inspect its pages.]".to_string(),
            truncated: false,
        });
    }
    let bytes = res.bytes().await.map_err(|e| format!("Could not read response body: {e}"))?;
    let cap = bytes.len().min(2 * 1024 * 1024);
    let raw = String::from_utf8_lossy(&bytes[..cap]).into_owned();
    let (title, text) = if ctype.contains("json") || ctype.contains("text/plain") || ctype.contains("markdown") || ctype.contains("xml") {
        (final_url.clone(), raw)
    } else {
        html_to_readable_text(&raw)
    };
    Ok(crate::api::WebPage { url: final_url, title, text, truncated: bytes.len() > cap })
}

async fn web_fetch(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let url = arg_str(args, "url")?;
    let max_chars = (arg_u64(args, "max_chars").unwrap_or(24_000) as usize).clamp(500, 60_000);
    let offset = arg_u64(args, "offset").unwrap_or(0) as usize;
    let search = arg_opt_str(args, "search");
    let fetch_cap = (max_chars.max(60_000)).min(120_000) as u32;
    let page = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
        r = ctx.api.fetch_page(url, fetch_cap) => match r {
            Ok(p) => p,
            Err(crate::api::ApiError::Server { status: 400 | 403, message, .. }) => return Err(message),
            Err(cloud_err) => {
                // Fall back to SSRF-safe direct HTTP fetch when cloud `/v1/fetch` is unavailable or unauthenticated.
                tokio::select! {
                    _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
                    d = direct_web_fetch(url, ctx.api.http_client()) => d.map_err(|de| format!("{cloud_err} (direct fallback: {de})"))?,
                }
            }
        },
    };
    // Collapse excess blank lines cleanly while preserving code block indentation.
    let mut compact = String::with_capacity(page.text.len().min(120_000));
    let mut blanks = 0usize;
    for line in page.text.lines() {
        let t = line.trim_end();
        if t.is_empty() {
            blanks += 1;
            if blanks <= 2 {
                compact.push('\n');
            }
        } else {
            blanks = 0;
            if !compact.is_empty() {
                compact.push('\n');
            }
            compact.push_str(t);
        }
    }
    let full = compact.trim();
    let header = if page.title.is_empty() || page.title == page.url {
        format!("{}\n\n", page.url)
    } else {
        format!("{}\n{}\n\n", page.title, page.url)
    };
    if offset > 0 || search.is_some() {
        let total_chars = full.chars().count();
        let mut start_byte = if offset > 0 {
            full.char_indices().nth(offset).map(|(i, _)| i).unwrap_or(full.len())
        } else {
            0
        };
        if let Some(q) = search {
            let low_slice = full[start_byte..].to_ascii_lowercase();
            let q_low = q.to_ascii_lowercase();
            if let Some(hit) = low_slice.find(&q_low) {
                start_byte = full.floor_char_boundary((start_byte + hit).saturating_sub(200).max(start_byte));
            } else {
                return Err(format!("Text \"{q}\" not found in fetched page ({total_chars} chars)."));
            }
        }
        let slice: String = full[start_byte..].chars().take(max_chars).collect();
        let shown_end = full[..start_byte].chars().count() + slice.chars().count();
        return Ok(format!(
            "{header}[Showing chars {}-{} of {total_chars}]\n{slice}",
            full[..start_byte].chars().count(),
            shown_end
        ));
    }
    let body = if full.chars().count() > max_chars {
        ctx.jobs.output_preview(full, max_chars)
    } else {
        full.to_string()
    };
    Ok(format!(
        "{header}{body}{}",
        if page.truncated { "\n\n(the source page was truncated at fetch cap)" } else { "" }
    ))
}

/// A count with thin gaps between the thousands: 12 345.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// O(`max`) UTF-8 safe clipping (never scans the full string on multi-MB minified lines).
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    match s.char_indices().nth(max) {
        Some((idx, _)) => format!("{}...", &s[..idx]),
        None => s.to_string(),
    }
}

/// A tool call's arguments on one short line, for the screen: `libraryName: "next.js", topic: "routing"`.
pub fn brief_args(args: &Value) -> Option<String> {
    let map = args.as_object()?;
    let mut parts = Vec::new();
    for (k, v) in map {
        let shown = match v {
            Value::String(s) => format!("\"{}\"", clip(&s.replace(['\n', '\r', '\t'], " "), 60)),
            Value::Null => continue,
            Value::Array(a) => format!("[{} item{}]", a.len(), if a.len() == 1 { "" } else { "s" }),
            Value::Object(_) => "{...}".to_string(),
            other => other.to_string(),
        };
        parts.push(format!("{k}: {shown}"));
    }
    if parts.is_empty() { None } else { Some(clip(&parts.join(", "), 200)) }
}

/// The first lines of what a tool returned, and how much there was, for the screen.
pub fn brief_result(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return "Done (nothing returned)".to_string();
    }
    let mut out: Vec<String> = lines.iter().take(2).map(|l| clip(l, 160)).collect();
    let size = text.len();
    if lines.len() > 2 || size > 400 {
        let amount = if size >= 1024 { format!("{:.1} KB", size as f64 / 1024.0) } else { format!("{size} characters") };
        out.push(format!("({} lines, {amount} in all)", lines.len()));
    }
    out.join("\n")
}

/// Keeps the start and the end of long output, where the useful parts usually are.
pub fn clip_middle(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    if s.is_ascii() {
        let n = s.len();
        let head_len = max * 2 / 3;
        let tail_len = max / 3;
        return format!("{}\n... ({} characters left out) ...\n{}", &s[..head_len], n - max, &s[n - tail_len..]);
    }
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head_end = s.char_indices().nth(max * 2 / 3).map(|(i, _)| i).unwrap_or(s.len());
    let tail_start = s.char_indices().rev().nth((max / 3).saturating_sub(1)).map(|(i, _)| i).unwrap_or(s.len());
    format!("{}\n... ({} characters left out) ...\n{}", &s[..head_end], n - max, &s[tail_start..])
}

/// Tail-biased clipping (`1/3` head + `2/3` tail) for test suites & compiler outputs whose failing
/// assertions and summary appear at the end of stdout/stderr.
pub fn clip_tail_heavy(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    if s.is_ascii() {
        let n = s.len();
        let head_len = max / 3;
        let tail_len = max.saturating_sub(head_len);
        return format!("{}\n... ({} characters left out) ...\n{}", &s[..head_len], n - max, &s[n - tail_len..]);
    }
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head_chars = max / 3;
    let tail_chars = max.saturating_sub(head_chars);
    let head_end = s.char_indices().nth(head_chars).map(|(i, _)| i).unwrap_or(s.len());
    let tail_start = s.char_indices().rev().nth(tail_chars.saturating_sub(1)).map(|(i, _)| i).unwrap_or(s.len());
    format!("{}\n... ({} characters left out) ...\n{}", &s[..head_end], n - max, &s[tail_start..])
}

pub(crate) fn path_priority(rel: &str) -> u8 {
    let low = rel.replace('\\', "/").to_ascii_lowercase();
    if low.starts_with("src/") || low.starts_with("lib/") || low.starts_with("app/") || low.starts_with("pkg/") || low.starts_with("cmd/") || low.starts_with("internal/") {
        0
    } else if low.starts_with("test") || low.contains("/test") || low.ends_with("_test.go") || low.ends_with("_test.rs") || low.contains(".test.") || low.contains(".spec.") {
        1
    } else if low.contains("fixture") || low.contains("snapshot") || low.contains("generated") || low.ends_with(".lock") || low.ends_with("-lock.json") {
        3
    } else {
        2
    }
}

fn suggest_similar_paths(cwd: &Path, missing: &Path, limit: usize) -> Vec<String> {
    let want_name = missing.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let want_stem = missing.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    if want_name.is_empty() && want_stem.is_empty() {
        return Vec::new();
    }
    let walker = ignore::WalkBuilder::new(cwd)
        .hidden(false)
        .max_depth(Some(8))
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !matches!(n.as_ref(), ".git" | "node_modules" | "target" | ".next" | "dist" | "build" | "__pycache__" | ".venv")
        })
        .build();
    let mut scored: Vec<(u32, String)> = Vec::new();
    let mut scanned = 0usize;
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        scanned += 1;
        if scanned > 3_000 {
            break;
        }
        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let fstem = entry.path().file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        let score = if fname == want_name {
            100
        } else if !want_stem.is_empty() && fstem == want_stem {
            85
        } else if !want_name.is_empty() && (fname.contains(&want_name) || want_name.contains(&fname)) {
            65
        } else if !want_stem.is_empty() && want_stem.len() >= 3 && (fstem.contains(&want_stem) || want_stem.contains(&fstem)) {
            45
        } else {
            0
        };
        if score > 0 {
            scored.push((score, display_path(cwd, entry.path())));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, p)| p).collect()
}

pub fn repo_map_standalone(cwd: &Path, args: &Value) -> ToolOutput {
    let cancel = CancellationToken::new();
    match repo_map_in(cwd, args, &cancel, None) {
        Ok(s) => ToolOutput::ok(s),
        Err(e) => ToolOutput::err(e),
    }
}

fn repo_map(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    repo_map_in(&ctx.cwd, args, &ctx.cancel, None)
}

#[derive(Clone, Default)]
struct Outline {
    symbols: Vec<crate::lsp::CodeSymbol>,
    names_lower: Vec<String>,
    imports: String,
    error: Option<&'static str>,
}

// Cache syntax only, keyed by extension and bytes, with a fast-path stat table
// `(path, len, mtime)` pointing to the content digest so warm calls avoid re-reading
// and re-hashing unchanged files. Callers must enforce path access filters BEFORE calling.
#[allow(dead_code)]
fn outline(path: &Path) -> Arc<Outline> {
    let stamp = path.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    outline_with_stamp(path, stamp)
}

fn outline_with_stamp(path: &Path, stamp: Option<(u64, std::time::SystemTime)>) -> Arc<Outline> {
    use sha2::{Digest, Sha256};
    type Cache = std::collections::HashMap<[u8; 32], Arc<Outline>>;
    type StatCache = std::collections::HashMap<PathBuf, (u64, std::time::SystemTime, [u8; 32])>;
    static INDEX: OnceLock<Mutex<Cache>> = OnceLock::new();
    static STATS: OnceLock<Mutex<StatCache>> = OnceLock::new();
    let missing = |why| Arc::new(Outline { error: Some(why), ..Default::default() });
    if stamp.is_some_and(|(len, _)| len > 2 * 1024 * 1024) {
        return missing("over 2 MiB outline limit");
    }
    let cache = INDEX.get_or_init(Default::default);
    let stats = STATS.get_or_init(Default::default);
    if let Some((len, mtime)) = stamp {
        if let Some(hit_key) = stats.lock().unwrap().get(path).and_then(|(l, m, k)| (*l == len && *m == mtime).then_some(*k)) {
            if let Some(v) = cache.lock().unwrap().get(&hit_key) {
                return v.clone();
            }
        }
    }
    let Ok(bytes) = std::fs::read(path) else {
        return missing("unreadable text");
    };
    let Some((text, _)) = crate::textenc::decode(&bytes) else {
        return missing("unreadable text");
    };
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
    let key: [u8; 32] = Sha256::new().chain_update(&ext).chain_update([0]).chain_update(&text).finalize().into();
    if let Some(v) = cache.lock().unwrap().get(&key).cloned() {
        if let Some((len, mtime)) = stamp {
            let mut st = stats.lock().unwrap();
            if st.len() >= 16_384 {
                let keep: Vec<_> = st.drain().take(8_192).collect();
                st.extend(keep);
            }
            st.insert(path.to_path_buf(), (len, mtime, key));
        }
        return v;
    }
    let symbols = crate::lsp::extract_symbols_from_text(&ext, &text);
    let names_lower = symbols.iter().map(|s| s.name.to_ascii_lowercase()).collect();
    let result = Arc::new(Outline {
        symbols,
        names_lower,
        imports: text
            .lines()
            .map(str::trim)
            .filter(|l| ["import ", "use ", "from ", "mod ", "pub mod ", "#include "].iter().any(|p| l.starts_with(p)))
            .take(100)
            .map(|l| clip(l, 200))
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase(),
        error: None,
    });
    {
        let mut cache = cache.lock().unwrap();
        if cache.len() >= 8_192 {
            let keep: Vec<_> = cache.drain().take(4_096).collect();
            cache.extend(keep);
        }
        cache.insert(key, result.clone());
    }
    if let Some((len, mtime)) = stamp {
        let mut st = stats.lock().unwrap();
        if st.len() >= 16_384 {
            let keep: Vec<_> = st.drain().take(8_192).collect();
            st.extend(keep);
        }
        st.insert(path.to_path_buf(), (len, mtime, key));
    }
    result
}

fn repo_map_in(cwd: &Path, args: &Value, cancel: &CancellationToken, allowed: Option<ReadFilter>) -> Result<String, String> {
    let root = resolve_dir(cwd, arg_opt_str(args, "path").unwrap_or("."));
    if !root.is_dir() {
        return Err(format!("{} is not a folder.", display_path(cwd, &root)));
    }
    let max_files = (arg_u64(args, "max_files").unwrap_or(45) as usize).clamp(5, 120);
    let walker = ignore::WalkBuilder::new(&root)
        .require_git(allowed.is_none())
        .hidden(false)
        .max_depth(Some(7))
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(move |e| {
            if allowed.as_ref().is_some_and(|accept| !accept(e.path())) {
                return false;
            }
            let n = e.file_name().to_string_lossy();
            !matches!(
                n.as_ref(),
                ".git" | "node_modules" | "target" | ".next" | ".nuxt" | "dist" | "build" | "__pycache__" | ".venv" | "venv" | ".mypy_cache" | ".pytest_cache" | "coverage" | ".turbo" | ".cache"
            )
        })
        .build();

    let mut manifests: Vec<String> = Vec::new();
    let mut all_files: Vec<(u8, String, PathBuf, Option<(u64, std::time::SystemTime)>)> = Vec::new();
    let mut dirs_seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut total_files = 0usize;

    let mut incomplete = false;
    let mut size_skips = 0;
    for item in walker {
        let Ok(entry) = item else {
            incomplete = true;
            continue;
        };
        if entry.depth() == 7 && entry.path().is_dir() {
            incomplete = true;
        }
        if cancel.is_cancelled() {
            return Err("Stopped.".to_string());
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if total_files == 4_000 {
            incomplete = true;
            break;
        }
        total_files += 1;
        let rel = display_path(&root, entry.path()).replace('\\', "/");
        if let Some(parent) = rel.rsplit_once('/').map(|(d, _)| d) {
            if dirs_seen.len() < 40 {
                dirs_seen.insert(parent.to_string());
            }
        }
        let fname = entry.file_name().to_string_lossy();
        if matches!(
            fname.as_ref(),
            "Cargo.toml" | "package.json" | "tsconfig.json" | "pyproject.toml" | "pytest.ini" | "setup.py" | "go.mod"
                | "pom.xml" | "build.gradle" | "build.gradle.kts" | "Makefile" | "CMakeLists.txt" | "AGENTS.md" | "CLAUDE.md" | "LSCODE.md"
        ) && manifests.len() < 20
        {
            manifests.push(rel.clone());
        }
        let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let is_src = matches!(
            ext.as_str(),
            "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi" | "go" | "java" | "kt" | "kts" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hh" | "cs" | "rb" | "php" | "swift" | "zig" | "ex" | "exs" | "dart" | "lua" | "scala" | "sql" | "vue" | "svelte" | "astro"
        );
        if is_src {
            let meta = entry.metadata().ok();
            let stamp = meta.and_then(|m| Some((m.len(), m.modified().ok()?)));
            if stamp.is_some_and(|(len, _)| len > 2 * 1024 * 1024) {
                size_skips += 1;
            }
            all_files.push((path_priority(&rel), rel, entry.path().to_path_buf(), stamp));
        }
    }

    manifests.sort();
    let query = arg_opt_str(args, "query").unwrap_or("").trim().to_ascii_lowercase();
    let edited = args["edited"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let edited_stems: Vec<String> = edited.iter().filter_map(|p| Path::new(p).file_stem().and_then(|s| s.to_str()).map(str::to_ascii_lowercase)).collect();
    if !query.is_empty() || !edited.is_empty() {
        let mut remaining = 64 * 1024 * 1024u64;
        let to_outline: Vec<bool> = all_files
            .iter()
            .map(|(_, _, _, stamp)| {
                let size = stamp.map(|(l, _)| l).unwrap_or_default();
                if size <= remaining && size <= 2 * 1024 * 1024 {
                    remaining -= size;
                    true
                } else {
                    false
                }
            })
            .collect();
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8).min(all_files.len().max(1));
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let new_ranks: Vec<std::sync::atomic::AtomicU8> = all_files.iter().map(|(r, _, _, _)| std::sync::atomic::AtomicU8::new(*r)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= all_files.len() {
                        break;
                    }
                    let (rank, ref rel, ref path, stamp) = all_files[i];
                    let idx = if to_outline[i] { outline_with_stamp(path, stamp) } else { Arc::default() };
                    let weight = if !query.is_empty() && idx.names_lower.iter().any(|s| s == &query) {
                        0
                    } else if edited.contains(&rel.as_str()) {
                        1
                    } else if !query.is_empty() && rel.to_ascii_lowercase().contains(&query) {
                        2
                    } else if (!query.is_empty() && idx.imports.contains(&query))
                        || edited_stems.iter().any(|s| idx.imports.contains(s.as_str()))
                    {
                        3
                    } else {
                        4
                    };
                    new_ranks[i].store(weight * 32 + rank.min(31), std::sync::atomic::Ordering::Relaxed);
                });
            }
        });
        if cancel.is_cancelled() {
            return Err("Stopped.".into());
        }
        for (i, (rank, _, _, _)) in all_files.iter_mut().enumerate() {
            *rank = new_ranks[i].load(std::sync::atomic::Ordering::Relaxed);
        }
    }
    all_files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = format!(
        "Repository map for {} ({total_files}{} files, {} source files)\n",
        display_path(cwd, &root),
        if incomplete { "+ partial" } else { "" },
        all_files.len()
    );
    if !manifests.is_empty() {
        out.push_str(&format!("\nManifests & instructions:\n- {}\n", manifests.join("\n- ")));
    }
    if !dirs_seen.is_empty() {
        let top_dirs: Vec<&String> = dirs_seen.iter().take(25).collect();
        out.push_str(&format!("\nKey directories:\n  {}\n", top_dirs.into_iter().cloned().collect::<Vec<_>>().join(", ")));
    }
    out.push_str("\nSource files & key symbols:\n");
    use std::hash::{Hash,Hasher};
    let mut hash=std::collections::hash_map::DefaultHasher::new();
    (&root, &query, &edited).hash(&mut hash);
    for (rank, rel, path, _) in &all_files {
        (rank, rel, path).hash(&mut hash);
    }
    let snapshot=format!("{:016x}",hash.finish());
    let start=match arg_opt_str(args,"cursor") {
        Some(token)=>token.split_once(':').filter(|(id,_)|*id==snapshot).and_then(|(_,n)|n.parse::<usize>().ok())
            .filter(|n|*n<all_files.len()).ok_or("Invalid or stale map cursor. Restart from the first page.")?,
        None=>0
    };
    if out.len() > 6000 {
        out = clip(&out, 1400);
        out.push_str("\n[headers shortened]\n");
    }
    let page_slice: Vec<_> = all_files.iter().skip(start).take(max_files).collect();
    let page_outlines: Vec<Arc<Outline>> = if page_slice.len() >= 4 {
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8).min(page_slice.len());
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Arc<Outline>>>> = (0..page_slice.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= page_slice.len() {
                        break;
                    }
                    let (_, _, ref path, stamp) = *page_slice[i];
                    *slots[i].lock().unwrap() = Some(outline_with_stamp(path, stamp));
                });
            }
        });
        if cancel.is_cancelled() {
            return Err("Stopped.".into());
        }
        slots.into_iter().map(|m| m.into_inner().unwrap().unwrap_or_default()).collect()
    } else {
        page_slice.iter().map(|(_, _, path, stamp)| outline_with_stamp(path, *stamp)).collect()
    };
    let mut emitted = 0;
    let mut reason = "row limit";
    for ((_, rel, _, _), idx) in page_slice.into_iter().zip(page_outlines) {
        let mut syms: Vec<_> = idx.symbols.iter().collect();
        if !query.is_empty() {
            syms.sort_by_key(|s| !s.name.eq_ignore_ascii_case(&query));
        }
        let mut preview = syms.iter().take(10).map(|s| format!("{} {}:{}", s.kind, s.name, s.line)).collect::<Vec<_>>().join(", ");
        if syms.len() > 10 {
            preview.push_str(&format!(" (+{})", syms.len() - 10));
        }
        if preview.is_empty() {
            preview = idx.error.unwrap_or("no lexical symbols").into();
        }
        let line = format!("- {}: {}\n", clip(rel, 700), clip(&preview, 600));
        if emitted > 0 && out.len() + line.len() > 14_000 {
            reason = "byte limit";
            break;
        }
        out.push_str(&line);
        emitted += 1;
    }
    let next = start + emitted;
    let remaining = all_files.len() - next;
    let more = if remaining > 0 { format!("{reason}, cursor={snapshot}:{next}") } else { "end".to_string() };
    out.push_str(&format!("Depth 7, size skips {size_skips}, {start} previous, {emitted} emitted, {remaining} more source files ({more}).\n"));
    if incomplete {
        out.push_str("Partial scan (4,000 file cap, depth limit or unreadable entries). Narrow path for coverage.\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_requires_unique_match() {
        assert!(apply_edit("a\nb\na\n", "a", "c", false).unwrap_err().contains("2 times"));
        assert_eq!(apply_edit("a\nb\na\n", "a", "c", true).unwrap(), "c\nb\nc\n");
        assert_eq!(apply_edit("a\nb\n", "b", "c", false).unwrap(), "a\nc\n");
        assert!(apply_edit("a\n", "zzz", "c", false).unwrap_err().contains("not found"));
    }

    #[test]
    fn edit_keeps_windows_line_endings() {
        assert_eq!(apply_edit("one\r\ntwo\r\nthree\r\n", "one\ntwo", "1\n2", false).unwrap(), "1\r\n2\r\nthree\r\n");
    }

    #[test]
    fn resolve_stays_lexical() {
        let cwd = if cfg!(windows) { PathBuf::from("C:\\proj") } else { PathBuf::from("/proj") };
        assert!(inside(&cwd, &resolve(&cwd, "src/../a.txt")));
        assert!(!inside(&cwd, &resolve(&cwd, "../outside.txt")));
        assert_eq!(display_path(&cwd, &resolve(&cwd, "./src/./main.rs")), "src/main.rs");
    }

    #[test]
    fn media_tools_follow_the_account_and_save_where_asked() {
        let names = |f: &Features| definitions(f, crate::settings::ProxyMode::Off).into_iter().map(|t| t.name).collect::<Vec<_>>();
        let none = Features::default();
        assert!(!names(&none).iter().any(|n| n.starts_with("generate_")));
        let image = Features { media_image: true, ..Features::default() };
        assert!(names(&image).contains(&"generate_image".to_string()) && !names(&image).contains(&"generate_video".to_string()));
        let both = Features { media_image: true, media_video: true, ..Features::default() };
        assert!(names(&both).contains(&"generate_video".to_string()));

        let cwd = if cfg!(windows) { PathBuf::from("C:\\proj") } else { PathBuf::from("/proj") };
        // Asked for .jpg, but a PNG is what gets made: the name says what the file is.
        let p = prepare_media("generate_image", &json!({ "prompt": "a red fox", "path": "public/img/fox.jpg" }), &cwd).unwrap();
        assert_eq!(p.summary, "Create image public/img/fox.png");
        assert_eq!(p.access, Access::Write { inside_project: true });
        let outside = prepare_media("generate_video", &json!({ "prompt": "waves", "path": "../clip" }), &cwd).unwrap();
        assert_eq!(outside.access, Access::Write { inside_project: false });
        assert!(prepare_media("generate_image", &json!({ "prompt": " ", "path": "a.png" }), &cwd).is_err());
        assert!(prepare_media("generate_image", &json!({ "prompt": "x" }), &cwd).is_err());

        let base = cwd.join("public").join("fox.png");
        assert_eq!(numbered(&base, 0, "png").file_name().unwrap(), "fox.png");
        assert_eq!(numbered(&base, 2, "webp").file_name().unwrap(), "fox-3.webp");
        assert_eq!(media_ext("video/mp4", "png"), "mp4");
        assert_eq!(media_ext("application/unknown", "png"), "png");
        assert_eq!(money(0.016), "$0.02");
        assert_eq!(money(0.004), "$0.0040");
    }

    #[test]
    fn tool_calls_are_summed_up_for_the_screen() {
        let args = json!({ "libraryName": "next.js", "tokens": 5000, "topics": ["a", "b"], "filter": { "x": 1 }, "skip": null, "note": "line one\nline two" });
        let shown = brief_args(&args).unwrap();
        assert!(shown.contains("libraryName: \"next.js\"") && shown.contains("tokens: 5000") && shown.contains("topics: [2 items]") && shown.contains("filter: {...}"), "{shown}");
        assert!(shown.contains("note: \"line one line two\"") && !shown.contains("skip") && !shown.contains('\n'), "{shown}");
        assert_eq!(brief_args(&json!({})), None);
        assert_eq!(brief_result("  \n"), "Done (nothing returned)");
        assert_eq!(brief_result("42 issues"), "42 issues");
        let long = brief_result(&format!("first\nsecond\nthird\n{}", "x".repeat(2000)));
        assert!(long.starts_with("first\nsecond\n(4 lines, 2.0 KB in all)"), "{long}");
    }

    #[test]
    fn long_output_keeps_both_ends() {
        let s = format!("START{}END", "x".repeat(50_000));
        let c = clip_middle(&s, 3000);
        assert!(c.starts_with("START") && c.ends_with("END") && c.len() < 3200);
    }

    #[test]
    fn edit_trimmed_fallback_handles_unique_whitespace_drift_and_rejects_ambiguity() {
        let src = "fn main() {\n    let x = 1;  \n    println!(\"{x}\");\n}\n";
        let edited = apply_edit(src, "  let x = 1;\n  println!(\"{x}\");", "    let x = 2;\n    println!(\"{x}\");", false).unwrap();
        assert!(edited.contains("let x = 2;"), "{edited}");
        // Ambiguous trimmed match must still fail cleanly rather than guess.
        let dup = "    foo();\n    bar();\n    foo();\n";
        assert!(apply_edit(dup, "foo();", "baz();", false).is_err());
    }

    #[test]
    fn grep_supports_multiline_anchors_overlapping_context_and_missing_root_errors() {
        let dir = std::env::temp_dir().join(format!("lscode-grep-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sample.rs"), "line1\r\nfn alpha() {}\r\nfn beta() {}\r\nfooter\r\n").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            api: crate::api::Api::new(None).unwrap(),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };

        // 1. Anchored `^fn ` on line 2/3 of CRLF file must match (not be dropped by bytes_re prefilter).
        let res = grep(&json!({ "pattern": "^fn " }), &ctx).unwrap();
        assert!(res.contains("sample.rs:2: fn alpha() {}"), "{res}");
        assert!(res.contains("sample.rs:3: fn beta() {}"), "{res}");

        // 2. Overlapping context lines mark BOTH match lines with ':' and do not count context lines against max_results.
        let res_ctx = grep(&json!({ "pattern": "^fn ", "context_lines": 1, "max_results": 2 }), &ctx).unwrap();
        assert!(res_ctx.contains("sample.rs:1- line1"), "{res_ctx}");
        assert!(res_ctx.contains("sample.rs:2: fn alpha() {}"), "{res_ctx}");
        assert!(res_ctx.contains("sample.rs:3: fn beta() {}"), "{res_ctx}");
        assert!(res_ctx.contains("sample.rs:4- footer"), "{res_ctx}");
        assert!(!res_ctx.contains("stopped at"), "2 actual matches with max_results=2 must not truncate: {res_ctx}");

        // 3. Missing path returns a clear error instead of silent empty output.
        assert!(grep(&json!({ "pattern": "fn", "path": "nope_missing_dir" }), &ctx).unwrap_err().contains("does not exist"));
        assert!(glob(&json!({ "pattern": "*.rs", "path": "nope_missing_dir" }), &ctx).unwrap_err().contains("does not exist"));

        #[cfg(windows)]
        {
            assert!(inside(Path::new(r"C:\Proj"), Path::new(r"c:\proj\src\a.rs")));
            assert_eq!(display_path(Path::new(r"C:\Proj"), Path::new(r"c:\proj\src\a.rs")), "src/a.rs");
            assert!(!inside(Path::new(r"C:\Proj"), Path::new(r"C:\Proj2\a.rs")));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn multi_edit_is_atomic_across_multiple_files() {
        let dir = std::env::temp_dir().join(format!("lscode-multiedit-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(dir.join("b.rs"), "pub fn beta() -> i32 { alpha() + 1 }\n").unwrap();

        let ctx = ToolContext {
            cwd: dir.clone(),
            api: crate::api::Api::new(None).unwrap(),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };

        // 1. Atomic failure: hunk 1 matches a.rs, hunk 2 fails in b.rs -> NEITHER file is modified!
        let bad_args = json!({
            "edits": [
                { "path": "a.rs", "old_string": "alpha", "new_string": "omega" },
                { "path": "b.rs", "old_string": "NON_EXISTENT_SYMBOL", "new_string": "omega" }
            ]
        });
        let err = execute("multi_edit", &bad_args, &ctx).await;
        assert!(!err.ok, "expected failure on bad hunk: {}", err.content);
        assert_eq!(std::fs::read_to_string(dir.join("a.rs")).unwrap(), "pub fn alpha() -> i32 { 1 }\n", "a.rs must remain untouched on rollback");

        // 2. Atomic success: multi-file rename succeeds cleanly across both files.
        let good_args = json!({
            "edits": [
                { "path": "a.rs", "old_string": "alpha", "new_string": "omega" },
                { "path": "b.rs", "old_string": "alpha()", "new_string": "omega()" }
            ]
        });
        let ok = execute("multi_edit", &good_args, &ctx).await;
        assert!(ok.ok, "expected multi_edit success: {}", ok.content);
        assert!(std::fs::read_to_string(dir.join("a.rs")).unwrap().contains("pub fn omega()"));
        assert!(std::fs::read_to_string(dir.join("b.rs")).unwrap().contains("omega() + 1"));

        // 3. Secret-standin guard rejects writing placeholder tokens back to disk.
        let secret_args = json!({
            "edits": [
                { "path": "a.rs", "old_string": "omega", "new_string": crate::secrets::HIDDEN }
            ]
        });
        let blocked = execute("multi_edit", &secret_args, &ctx).await;
        assert!(!blocked.ok, "secret stand-in must be rejected");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_shell_output_strips_ansi_collapses_cr_spinners_and_repeated_lines() {
        let mut raw = String::new();
        // Colored ANSI CSI + OSC hyperlink + UTF-8 checkmarks
        raw.push_str("\x1b[1;32m✓\x1b[0m \x1b]8;;https://example.com\x07Build\x1b]8;;\x07 \x1b[38;5;208mstarted\x1b[0m\r\n");
        // 50-frame carriage-return progress bar
        for pct in 1..=50 {
            raw.push_str(&format!("Downloading crate [{}%]\r", pct * 2));
        }
        raw.push_str("Downloading crate [100%] done!\n");
        // 100 identical noisy log lines + 6 consecutive blank lines
        for _ in 0..100 {
            raw.push_str("WARN retrying connection...\n");
        }
        raw.push_str("\n\n\n\n\n\n");
        raw.push_str("\x1b[31merror[E0425]\x1b[0m: cannot find value `x`\n");

        let cleaned = clean_shell_output(&raw);
        assert!(!cleaned.contains('\x1b'), "no ANSI escapes may remain: {cleaned:?}");
        assert!(!cleaned.contains('\r'), "no bare CR may remain: {cleaned:?}");
        assert!(cleaned.contains("✓ Build started"), "{cleaned}");
        assert!(cleaned.contains("Downloading crate [100%] done!"), "{cleaned}");
        assert!(!cleaned.contains("[50%]"), "intermediate CR frames must be collapsed: {cleaned}");
        assert!(cleaned.contains("previous line repeated 98 more times"), "{cleaned}");
        assert!(cleaned.contains("error[E0425]: cannot find value `x`"), "{cleaned}");
        // Verify massive token/byte compression (>= 75% smaller on noisy output).
        assert!(cleaned.len() * 4 < raw.len(), "expected >=75% reduction: raw={} cleaned={}", raw.len(), cleaned.len());
    }

    #[test]
    fn apply_edit_handles_trailing_nl_reindents_nested_blocks_and_gives_miss_hints() {
        // 1. Trailing `\n` on `old_string` with whitespace drift when next line is non-empty!
        let py = "def run():\n    if ready:\n        x = 1  \n        y = 2\n        return x + y\n";
        let e1 = apply_edit(py, "x = 1\n", "x = 42\n", false).expect("trailing newline fuzzy match must succeed");
        assert_eq!(e1, "def run():\n    if ready:\n        x = 42\n        y = 2\n        return x + y\n");

        // 2. Multi-line nested block with 0-space drift preserves 8-space & 12-space Python indentation!
        let nested = "def f():\n    if ok:\n        if deep:  \n            return 1\n        return 2\n";
        let e2 = apply_edit(nested, "if deep:\n    return 1\nreturn 2", "if deeper:\n    return 10\nreturn 20", false).unwrap();
        assert_eq!(e2, "def f():\n    if ok:\n        if deeper:\n            return 10\n        return 20\n");

        // 3. Tab-indented file matched with space-indented old/new preserves tabs!
        let tabs = "func f() {\n\t\tx := 1  \n\t\treturn x\n}\n";
        let e3 = apply_edit(tabs, "  x := 1\n  return x", "  x := 9\n  return x", false).unwrap();
        assert_eq!(e3, "func f() {\n\t\tx := 9\n\t\treturn x\n}\n");

        // 4. Edit miss returns closest-line snippet with line numbers to avoid re-reading entire file!
        let err = apply_edit(py, "        x = 999\n        y = 2", "        x = 0", false).unwrap_err();
        assert!(err.contains("Closest match near line 3:") && err.contains("3 |         x = 1"), "{err}");
    }

    #[tokio::test]
    async fn read_file_uses_compact_prefix_and_paginates_cleanly() {
        let dir = std::env::temp_dir().join(format!("lscode-read-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let body: String = (1..=30).map(|i| format!("line number {i}\n")).collect();
        std::fs::write(dir.join("sample.txt"), &body).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            api: Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };
        let r = execute("read_file", &json!({ "path": "sample.txt", "offset": 1, "limit": 5 }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert!(r.content.starts_with("1 | line number 1\n2 | line number 2\n"), "compact prefix expected:\n{}", r.content);
        assert!(r.content.contains("lines 1-5 of 30"), "{}", r.content);
        let oob = execute("read_file", &json!({ "path": "sample.txt", "offset": 99 }), &ctx).await;
        assert!(!oob.ok && oob.content.contains("30 lines"), "{}", oob.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wave4_clip_perf_grep_single_file_and_walk_builder_ignores_heavy_dirs() {
        // 1. O(max) clip on large multibyte UTF-8 string never panics or exceeds max chars.
        let big_utf8 = "é✓🔥abc".repeat(40_000);
        let clipped = clip(&big_utf8, 25);
        assert!(clipped.ends_with("...") && clipped.chars().count() == 28, "{clipped}");

        // 2. Temp workspace with heavy dirs (node_modules, target) + single-file grep with slash glob + >250 dir entries.
        let dir = std::env::temp_dir().join(format!("lscode-wave4-tools-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.join("many")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "pub fn needle_here() -> i32 { 42 }\n").unwrap();
        std::fs::write(dir.join("node_modules/pkg/index.js"), "needle_here\n").unwrap();
        std::fs::write(dir.join("target/debug/out.rs"), "needle_here\n").unwrap();
        for i in 0..270 {
            std::fs::write(dir.join("many").join(format!("f_{i:03}.txt")), "x").unwrap();
        }
        let ctx = ToolContext {
            cwd: dir.clone(),
            api: Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };

        // Default grep skips node_modules and target!
        let g = execute("grep", &json!({ "pattern": "needle_here" }), &ctx).await;
        assert!(g.ok && g.content.contains("src/main.rs"), "{}", g.content);
        assert!(!g.content.contains("node_modules") && !g.content.contains("target"), "heavy dirs must be skipped:\n{}", g.content);

        // Single-file grep with slash glob (`src/*.rs`) matches cleanly!
        let sf = execute("grep", &json!({ "pattern": "needle_here", "path": "src/main.rs", "glob": "src/*.rs" }), &ctx).await;
        assert!(sf.ok && sf.content.contains("pub fn needle_here"), "single-file slash glob failed:\n{}", sf.content);

        // list_dir caps at 250 entries and reports remaining count!
        let ls = execute("list_dir", &json!({ "path": "many" }), &ctx).await;
        assert!(ls.ok && ls.content.contains("... and 20 more"), "list_dir must cap >250 entries:\n{}", ls.content);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apply_patch_supports_atomic_create_move_delete_edit_fuzzy_crlf_secret_guard_and_rollback() {
        let dir = std::env::temp_dir().join(format!("lscode-apply-patch-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/old_name.rs"), "pub fn greet() -> &'static str {\r\n    \"hello\"\r\n}\r\n").unwrap();
        std::fs::write(dir.join("src/obsolete.rs"), "// delete me\n").unwrap();
        std::fs::write(dir.join("src/multi.rs"), "fn a() -> i32 {\n    1\n}\n\nfn b() -> i32 {\n    2\n}\n").unwrap();

        let ctx = ToolContext {
            cwd: dir.clone(),
            api: Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };

        // 1. Secret guard rejects writing HIDDEN placeholder before touching any file.
        let bad_secret = format!("*** Begin Patch\n*** Add File: src/leak.txt\n+token={}\n*** End Patch", crate::secrets::HIDDEN);
        assert!(prepare("apply_patch", &json!({ "patch": bad_secret }), &ctx).is_err());
        assert!(!dir.join("src/leak.txt").exists());

        // 2. Atomicity: if hunk #2 fails, earlier Add File in the same patch is NOT written to disk!
        let failing_patch = "*** Begin Patch\n*** Add File: src/should_not_exist.rs\n+pub fn x() {}\n*** Update File: src/multi.rs\n@@\n fn missing_anchor() {\n-    999\n+    1000\n }\n*** End Patch";
        let fail_out = execute("apply_patch", &json!({ "patch": failing_patch }), &ctx).await;
        assert!(!fail_out.ok, "broken patch must fail");
        assert!(!dir.join("src/should_not_exist.rs").exists(), "failed patch must never leave partial files");

        // 3. Unified atomic patch: Create + Move+Edit (preserving CRLF) + Multi-hunk Edit + Delete!
        let unified = "\
*** Begin Patch
*** Add File: src/created.rs
+pub const CREATED: bool = true;
*** Update File: src/old_name.rs
*** Move to: src/renamed.rs
@@ pub fn greet
 pub fn greet() -> &'static str {
-    \"hello\"
+    \"hello world\"
 }
*** Update File: src/multi.rs
@@ fn a
 fn a() -> i32 {
-    1
+    10
 }
@@ fn b
 fn b() -> i32 {
-    2
+    20
 }
*** Delete File: src/obsolete.rs
*** End Patch";

        let args = json!({ "patch": unified });
        let prep = prepare("apply_patch", &args, &ctx).unwrap();
        assert_eq!(prep.access, Access::Write { inside_project: true });
        assert!(prep.summary.contains("4 files"), "{}", prep.summary);
        let (all_touched, surviving) = apply_patch_paths(&args, &dir);
        assert_eq!(all_touched.len(), 5, "all touched includes old_name + renamed + created + multi + obsolete");
        assert_eq!(surviving.len(), 3, "surviving excludes old_name & obsolete: {surviving:?}");

        let res = execute("apply_patch", &args, &ctx).await;
        assert!(res.ok, "{}", res.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/created.rs")).unwrap(), "pub const CREATED: bool = true;\n");
        assert!(!dir.join("src/old_name.rs").exists(), "move source must be deleted");
        let renamed_body = std::fs::read_to_string(dir.join("src/renamed.rs")).unwrap();
        assert!(renamed_body.contains("\"hello world\"") && renamed_body.contains("\r\n"), "CRLF must be preserved: {renamed_body:?}");
        let multi_body = std::fs::read_to_string(dir.join("src/multi.rs")).unwrap();
        assert!(multi_body.contains("10") && multi_body.contains("20"), "{multi_body}");
        assert!(!dir.join("src/obsolete.rs").exists(), "deleted file must be gone");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apply_patch_rejects_missing_ambiguous_and_unanchored_insertions() {
        let dir = std::env::temp_dir().join(format!("lscode-patch-anchor-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let original = "fn alpha() -> i32 {\n    1\n}\n\nfn beta() -> i32 {\n    2\n}\n";
        std::fs::write(dir.join("src/lib.rs"), original).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            api: crate::api::Api::new(None).unwrap(),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };

        // 1. Missing anchor on pure insertion must FAIL and leave file untouched (never insert at line 1!).
        let missing_pure = "*** Begin Patch\n*** Update File: src/lib.rs\n@@ fn does_not_exist()\n+    let bad = 99;\n*** End Patch";
        let out1 = execute("apply_patch", &json!({ "patch": missing_pure }), &ctx).await;
        assert!(!out1.ok && out1.content.contains("not found"), "missing anchor must fail: {}", out1.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(), original);

        // 2. Missing anchor on context edit must ALSO fail (never silently edit another function!).
        let missing_ctx = "*** Begin Patch\n*** Update File: src/lib.rs\n@@ fn nonexistent()\n-    1\n+    99\n*** End Patch";
        let out2 = execute("apply_patch", &json!({ "patch": missing_ctx }), &ctx).await;
        assert!(!out2.ok && out2.content.contains("not found"), "missing anchor with context must fail: {}", out2.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(), original);

        // 3. Pure insertion into non-empty file with NO anchor, NO context, NO EOF must fail!
        let unanchored = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n+// orphan line\n*** End Patch";
        let out3 = execute("apply_patch", &json!({ "patch": unanchored }), &ctx).await;
        assert!(!out3.ok && out3.content.contains("pure insertion"), "unanchored insertion must fail: {}", out3.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(), original);

        // 4. Ambiguous anchor matching 2 lines (`-> i32 {`) for pure insertion must fail!
        let ambiguous = "*** Begin Patch\n*** Update File: src/lib.rs\n@@ -> i32 {\n+    let dup = 0;\n*** End Patch";
        let out4 = execute("apply_patch", &json!({ "patch": ambiguous }), &ctx).await;
        assert!(!out4.ok && out4.content.contains("matched 2 places"), "ambiguous anchor must fail: {}", out4.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(), original);

        // 5. Valid unique anchor pure insertion places the line right after the anchor!
        let valid = "*** Begin Patch\n*** Update File: src/lib.rs\n@@ fn beta() -> i32 {\n+    // right inside beta\n*** End Patch";
        let out5 = execute("apply_patch", &json!({ "patch": valid }), &ctx).await;
        assert!(out5.ok, "valid unique anchor must succeed: {}", out5.content);
        let updated = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(updated.contains("fn beta() -> i32 {\n    // right inside beta\n    2\n"), "{updated}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wave3_and_4_reindent_ambiguous_multiedit_patch_grep_shell_and_ssrf() {
        // 1. Space width scaling with col-0 anchor (`fn foo() {` + 4-space model on 2-space file).
        let src_file = "fn foo() {\n  let x = 1;\n  if x > 0 {\n    bar();\n  }\n}\n";
        let edited = apply_edit(
            src_file,
            "fn foo() {\n    let x = 1;\n    if x > 0 {\n        bar();\n    }\n}",
            "fn foo() {\n    let x = 2;\n    if x > 0 {\n        baz();\n    }\n}",
            false,
        )
        .unwrap();
        assert_eq!(edited, "fn foo() {\n  let x = 2;\n  if x > 0 {\n    baz();\n  }\n}\n");

        // 2. Ambiguous trimmed match lists exact line numbers instead of generic "not found".
        let dup = "fn a() {\n    call();\n}\nfn b() {\n    call();\n}\n";
        let amb = apply_edit(dup, "\tcall();", "\tother();", false).unwrap_err();
        assert!(amb.contains("matched 2 places") && amb.contains("lines 2, 5"), "{amb}");

        // 3. multi_edit inherits top-level `path` when omitted inside `edits[]`.
        let dir = std::env::temp_dir().join(format!("lscode-wave34-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/app.ts"), "const a = 1;\nconst b = 2;\n").unwrap();
        std::fs::write(dir.join("src/app.test.ts"), "const a = 1;\n").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            api: crate::api::Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        };
        let me = execute(
            "multi_edit",
            &json!({
                "path": "src/app.ts",
                "edits": [
                    { "old_string": "const a = 1;", "new_string": "const a = 10;" },
                    { "old_string": "const b = 2;", "new_string": "const b = 20;" }
                ]
            }),
            &ctx,
        )
        .await;
        assert!(me.ok, "{}", me.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/app.ts")).unwrap(), "const a = 10;\nconst b = 20;\n");

        // 4. apply_patch soft anchor + `\ No newline at end of file` + out-of-order hunks.
        std::fs::write(dir.join("notes.txt"), "alpha\nbeta\ngamma\ndelta").unwrap();
        let patch = "*** Begin Patch\n*** Update File: notes.txt\n@@ -3,2 +3,2 @@ outdated_anchor\n gamma\n-delta\n+DELTA\n\\ No newline at end of file\n@@ -1,2 +1,2 @@\n-alpha\n+ALPHA\n beta\n*** End Patch";
        let pr = execute("apply_patch", &json!({ "patch": patch }), &ctx).await;
        assert!(pr.ok, "{}", pr.content);
        assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "ALPHA\nbeta\ngamma\nDELTA");

        // 5. grep negated glob (`*.ts,!*.test.ts`), count mode, and multiline regex.
        let g_neg = execute("grep", &json!({ "pattern": "const a", "glob": "*.ts,!*.test.ts", "output_mode": "count" }), &ctx).await;
        assert!(g_neg.ok && g_neg.content.contains("src/app.ts:1") && !g_neg.content.contains("app.test.ts"), "{}", g_neg.content);
        let g_ml = execute("grep", &json!({ "pattern": "const a = 10;\\s+const b = 20;", "multiline": true, "path": "src/app.ts" }), &ctx).await;
        assert!(g_ml.ok && g_ml.content.contains("src/app.ts:1:"), "{}", g_ml.content);

        // 6. shell exit-code preservation (including trailing `# comment` safety on Windows PowerShell).
        let sh = execute("shell", &json!({ "command": if cfg!(windows) { "exit 42 # keep exact code" } else { "exit 42 # keep exact code" } }), &ctx).await;
        assert!(!sh.ok && sh.content.contains("Exit code 42"), "{}", sh.content);

        // 7. SSRF guard and HTML `<pre><code>` preservation.
        for bad in ["http://127.0.0.1:8080/a", "http://localhost/x", "http://169.254.169.254/latest", "http://10.0.0.1/", "http://[::1]/", "file:///etc/passwd"] {
            assert!(is_public_http_url(bad).is_err(), "must block {bad}");
        }
        assert!(is_public_http_url("https://example.com/docs").is_ok());
        let (title, txt) = html_to_readable_text("<html><head><title>Doc</title><script>evil()</script></head><body><h1>Hi</h1><pre><code>fn main() {}</code></pre></body></html>");
        assert_eq!(title, "Doc");
        assert!(txt.contains("```") && txt.contains("fn main() {}") && !txt.contains("evil()"), "{txt}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn map_pages_are_disjoint_and_ranked() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    let big = root.join("z.rs");
    std::fs::write(&big, format!("{}fn midpoint() {{}}", "\n".repeat(300000))).unwrap();
    for i in 0..150 {
        std::fs::write(root.join(format!("file{i}.rs")), "fn example_function_with_long_name() {}\n".repeat(11)).unwrap();
    }
    for limit in [5, 45, 120] {
        let mut args = json!({"query":"midpoint","max_files":limit});
        let mut paths = std::collections::HashSet::new();
        loop {
            let text = repo_map_standalone(&root, &args).content;
            if paths.is_empty() {
                assert!(text.contains("z.rs: fn midpoint"));
            }
            for line in text.lines().filter(|s| s.starts_with("- ")) {
                assert!(paths.insert(line.to_string()));
            }
            assert!(text.contains(&format!("{} more source files", 151 - paths.len())));
            let Some((_, token)) = text.split_once("cursor=") else { break };
            args["cursor"] = json!(token.split(')').next().unwrap());
        }
        assert_eq!(paths.len(), 151);
    }
    std::fs::write(&big, "fn renamed(){}").unwrap();
    assert_eq!(outline(&big).symbols[0].name, "renamed");
    for i in 151..4001 {
        std::fs::File::create(root.join(format!("{i}.txt"))).unwrap();
    }
    assert!(repo_map_standalone(&root, &json!({})).content.contains("Partial scan"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn apply_patch_preserves_trailing_blank_lines() {
    let hunk_ax = vec![PatchHunk {
        anchor: String::new(),
        eof: false,
        line: None,
        lines: vec![
            PatchLine::Remove("a".into()),
            PatchLine::Add("x".into()),
            PatchLine::Context("b".into()),
        ],
    }];
    assert_eq!(apply_patch_hunks("a\nb\n\n", &hunk_ax, "f.txt").unwrap(), "x\nb\n\n");
    assert_eq!(apply_patch_hunks("a\nb\n\n\n", &hunk_ax, "f.txt").unwrap(), "x\nb\n\n\n");
    assert_eq!(apply_patch_hunks("a\r\nb\r\n\r\n", &hunk_ax, "f.txt").unwrap(), "x\r\nb\r\n\r\n");

    let add_blank = vec![PatchHunk {
        anchor: String::new(),
        eof: true,
        line: None,
        lines: vec![PatchLine::Context("a".into()), PatchLine::Add(String::new())],
    }];
    assert_eq!(apply_patch_hunks("a\n", &add_blank, "f.txt").unwrap(), "a\n\n");

    let remove_all = vec![PatchHunk {
        anchor: String::new(),
        eof: false,
        line: None,
        lines: vec![PatchLine::Remove("a".into())],
    }];
    assert_eq!(apply_patch_hunks("a\n", &remove_all, "f.txt").unwrap(), "");
}

#[cfg(test)]
mod file_fidelity_tests {
    #[test]
    fn a_step_to_the_project_folder_in_front_of_a_command_is_taken_off() {
        let top = std::env::temp_dir().join(format!("lscode-cd-{}", uuid::Uuid::new_v4().simple()));
        let root = top.join("work").join("shop");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let here = root.to_string_lossy().to_string();
        let plain = |c: &str| super::without_cd_to_project(&root, c);
        assert_eq!(plain(&format!("cd {here}; python -B -m unittest -q")).as_deref(), Some("python -B -m unittest -q"));
        assert_eq!(plain(&format!("cd \"{here}\" && pytest")).as_deref(), Some("pytest"));
        assert_eq!(plain(&format!("Set-Location -Path '{here}'; npm test")).as_deref(), Some("npm test"));
        assert_eq!(plain("cd .; cargo test").as_deref(), Some("cargo test"));
        // The folder by the end of its own path, which is no folder inside it.
        assert_eq!(plain("cd shop; pytest").as_deref(), Some("pytest"));
        assert_eq!(plain("cd work/shop; pytest").as_deref(), Some("pytest"));
        // Any other folder, a folder the shell works out, and a command that is only the step, stay.
        for kept in ["cd src; pytest", "cd ..; pytest", "cd $HOME; pytest", &format!("cd {here}"), &format!("cd {here};"), "pytest", "cdk deploy; pytest", &format!("cd {here} | pytest"), &format!("echo hi; cd {here}; pytest")] {
            assert_eq!(plain(kept), None, "{kept}");
        }
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_tool_asked_for_by_another_programs_name_and_arguments_is_understood() {
        use serde_json::json;
        assert_eq!(super::by_another_name("run_shell"), Some("shell"));
        assert_eq!(super::by_another_name("Bash"), Some("shell"));
        assert_eq!(super::by_another_name("str_replace"), Some("edit_file"));
        assert_eq!(super::by_another_name("Read"), Some("read_file"));
        // A name of our own, and a name that could mean more than one thing (a search of the web
        // or of the files?), are left alone.
        for own in ["shell", "read_file", "edit_file", "grep", "glob", "task", "browser", "lsp", "remember", "delete_everything", "mcp__x__search", "search", "replace", "exec", "fetch"] {
            assert_eq!(super::by_another_name(own), None, "{own}");
        }
        let mut a = json!({ "file_path": "a.py", "old_str": "x", "new_str": "y" });
        super::usual_argument_names("edit_file", &mut a);
        assert_eq!(a, json!({ "path": "a.py", "old_string": "x", "new_string": "y" }));
        let mut a = json!({ "cmd": "ls" });
        super::usual_argument_names("shell", &mut a);
        assert_eq!(a, json!({ "command": "ls" }));
        // What is already there is never written over, and other tools are not touched.
        let mut a = json!({ "path": "a.py", "file_path": "b.py" });
        super::usual_argument_names("read_file", &mut a);
        assert_eq!(a, json!({ "path": "a.py", "file_path": "b.py" }));
        let mut a = json!({ "query": "x" });
        super::usual_argument_names("session_search", &mut a);
        assert_eq!(a, json!({ "query": "x" }));
        // A task list the way other programs write it, and a list sent as text.
        let mut a = json!({ "todos": [{ "content": "Read the code", "status": "completed" }, { "content": "Fix it", "status": "in_progress" }, "Run the tests"] });
        super::usual_argument_names("todo", &mut a);
        assert_eq!(a, json!({ "items": [{ "text": "Read the code", "status": "done" }, { "text": "Fix it", "status": "doing" }, { "text": "Run the tests", "status": "pending" }] }));
        let mut a = json!({ "items": "[{\"text\": \"One\", \"status\": \"doing\"}]" });
        super::usual_argument_names("todo", &mut a);
        assert_eq!(a, json!({ "items": [{ "text": "One", "status": "doing" }] }));
        let mut a = json!({ "file_path": "a.py", "edits": "[{\"old_string\": \"x\", \"new_string\": \"y\"}]" });
        super::usual_argument_names("multi_edit", &mut a);
        assert_eq!(a, json!({ "path": "a.py", "edits": [{ "old_string": "x", "new_string": "y" }] }));
    }
    #[test]
    fn a_path_that_starts_with_the_projects_own_name_means_the_file_inside_it() {
        let top = std::env::temp_dir().join(format!("lscode-own-name-{}", uuid::Uuid::new_v4().simple()));
        let cwd = top.join("work").join("shop");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("cart.py"), "x = 1\n").unwrap();
        std::fs::write(cwd.join("src").join("pay.py"), "y = 2\n").unwrap();
        let at = |p: &str| super::resolve(&cwd, p);
        // The folder's own name in front, alone or with its parent's.
        assert_eq!(at("shop/cart.py"), cwd.join("cart.py"));
        assert_eq!(at("shop/src/pay.py"), cwd.join("src").join("pay.py"));
        assert_eq!(at("work/shop/cart.py"), cwd.join("cart.py"));
        assert_eq!(at("./shop/cart.py"), cwd.join("cart.py"));
        assert_eq!(at("shop/src"), cwd.join("src"), "a folder too");
        // The folder's name alone is the folder, for the tools that look into one.
        assert_eq!(super::resolve_dir(&cwd, "shop"), cwd);
        assert_eq!(super::resolve_dir(&cwd, "work/shop"), cwd);
        assert_eq!(super::resolve_dir(&cwd, "src"), cwd.join("src"));
        assert_eq!(at("shop"), cwd.join("shop"), "but not for a file that may be made by that name");
        // Everything that could be right stays as it is.
        assert_eq!(at("cart.py"), cwd.join("cart.py"));
        assert_eq!(at("shop/new.py"), cwd.join("shop").join("new.py"), "a file yet to be made is not moved");
        assert_eq!(at("shop/missing/cart.py"), cwd.join("shop").join("missing").join("cart.py"));
        assert_eq!(at("other/cart.py"), cwd.join("other").join("cart.py"));
        assert_eq!(at("work/cart.py"), cwd.join("work").join("cart.py"), "the parent's name alone is not the project's");
        // A real folder of that name inside the project wins, whatever is in it.
        std::fs::create_dir_all(cwd.join("shop")).unwrap();
        assert_eq!(at("shop/cart.py"), cwd.join("shop").join("cart.py"));
        assert_eq!(super::resolve_dir(&cwd, "shop"), cwd.join("shop"));
        let _ = std::fs::remove_dir_all(&top);
    }
    #[test]
    fn showing_a_change_to_a_large_file_does_not_hold_the_edit_up() {
        // Two files of 150,000 lines with nearly nothing in common: a generated file written anew.
        // The time allowed is generous: this guards against a comparison that never ends, not a slow one.
        let old: String = (0..150_000).map(|i| format!("row {i} alpha {}\n", i * 7)).collect();
        let new: String = (0..150_000).map(|i| format!("line {} beta {i}\n", i * 13)).collect();
        let started = std::time::Instant::now();
        let shown = super::diff_text(&old, &new, "data.txt");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
        assert!(shown.contains("-row 0 alpha 0") && shown.contains("more lines)"), "{}", &shown[..shown.len().min(300)]);
        // A small change is still shown exactly.
        let small = super::diff_text("a\nb\nc\n", "a\nB\nc\n", "f.txt");
        assert!(small.contains("-b\n+B\n"), "{small}");
    }

    use super::*;

    fn ctx_in(dir: &Path) -> ToolContext {
        ToolContext {
            cwd: dir.to_path_buf(),
            api: Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lscode-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn output_with_an_escape_before_a_long_character_does_not_stop_the_program() {
        // Each of these stopped the whole session before: the text was cut inside a character.
        assert_eq!(strip_ansi_and_cr("a\u{1b}\u{e9}b"), "ab");
        assert_eq!(strip_ansi_and_cr("a\u{1b}(\u{e9}b"), "ab");
        assert_eq!(strip_ansi_and_cr("a\u{1b})\u{1F600}b"), "ab");
        assert_eq!(strip_ansi_and_cr("\u{1b}"), "");
        assert_eq!(strip_ansi_and_cr("x\u{1b}[31m\u{e9}t\u{e9}\u{1b}[0m \u{2713}"), "x\u{e9}t\u{e9} \u{2713}");
        assert_eq!(strip_ansi_and_cr("\u{1b}]0;title \u{2713}\u{7}after"), "after");
        // Every pair of an escape with any character, and any three bytes of noise, comes through.
        for c in ['\u{e9}', '\u{20AC}', '\u{1F600}', 'a', '[', ']', '('] {
            for d in ['\u{e9}', '\u{1F600}', 'z', '\u{1b}'] {
                let _ = strip_ansi_and_cr(&format!("\u{1b}{c}{d}\u{1b}{d}{c}"));
                let _ = clean_shell_output(&format!("\u{1b}{c}{d}"));
            }
        }
    }

    #[test]
    fn a_fuzzy_match_writes_the_indentation_the_file_uses() {
        // Tabs in the file, four spaces from the model, two levels deep: the nested line gets two
        // tabs. Before, it got a tab followed by four spaces, which Python refuses to run.
        let py = "class A:\n\tdef f(self):\n\t\tif self.ok:\n\t\t\treturn 1\n\t\treturn 2\n";
        let out = apply_edit(py, "    def f(self):\n        if self.ok:\n            return 1\n        return 2", "    def f(self):\n        if self.ok:\n            return 10\n        else:\n            return 11\n        return 2", false).unwrap();
        assert_eq!(out, "class A:\n\tdef f(self):\n\t\tif self.ok:\n\t\t\treturn 10\n\t\telse:\n\t\t\treturn 11\n\t\treturn 2\n");
        assert!(!out.contains("\t ") && !out.contains(" \t"), "no line mixes tabs and spaces: {out:?}");

        // The model left the outer indentation out altogether, and adds a deeper line.
        let go = "func f() {\n\t\tx := 1\n\t\treturn x\n}\n";
        let out = apply_edit(go, "x := 1  \nreturn x", "x := 1\nif x > 0 {\n    x++\n}\nreturn x", false).unwrap();
        assert_eq!(out, "func f() {\n\t\tx := 1\n\t\tif x > 0 {\n\t\t\tx++\n\t\t}\n\t\treturn x\n}\n");

        // Two-space steps from the model against tabs: one step is one tab.
        let mk = "a:\n\tif x; then \\\n\t\techo y; \\\n\tfi\n";
        let out = apply_edit(mk, "  if x; then \\\n    echo y; \\\n  fi", "  if x; then \\\n    echo z; \\\n    echo w; \\\n  fi", false).unwrap();
        assert_eq!(out, "a:\n\tif x; then \\\n\t\techo z; \\\n\t\techo w; \\\n\tfi\n");

        // The other way round: tabs from the model, four spaces in the file.
        let js = "function f() {\n    if (a) {\n        return 1;\n    }\n}\n";
        let out = apply_edit(js, "\tif (a) {\n\t\treturn 1;\n\t}", "\tif (a) {\n\t\tlog();\n\t\treturn 2;\n\t}", false).unwrap();
        assert_eq!(out, "function f() {\n    if (a) {\n        log();\n        return 2;\n    }\n}\n");

        // A line aligned with spaces past a whole level keeps the rest as spaces.
        let c = "\tx = f(a,\n\t\tb)\n";
        let out = apply_edit(c, "    x = f(a,\n        b)", "    x = f(a,\n          c)", false).unwrap();
        assert_eq!(out, "\tx = f(a,\n\t\t  c)\n");
        // A file that itself aligns with spaces after a tab is only moved, as before.
        let c = "\tfoo(a,\n\t    b);\n";
        let out = apply_edit(c, "    foo(a,\n        b);", "    foo(a,\n         c);", false).unwrap();
        assert_eq!(out, "\tfoo(a,\n\t     c);\n");

        // The same through apply_patch.
        let patched = apply_patch_hunks(py, &parse_structured_patch("*** Begin Patch\n*** Update File: a.py\n@@\n     def f(self):\n         if self.ok:\n-            return 1\n+            return 5\n+        elif self.maybe:\n+            return 6\n*** End Patch").map(|ops| match ops.into_iter().next().unwrap() {
            PatchOp::Update { hunks, .. } => hunks,
            _ => unreachable!(),
        }).unwrap(), "a.py").unwrap();
        assert_eq!(patched, "class A:\n\tdef f(self):\n\t\tif self.ok:\n\t\t\treturn 5\n\t\telif self.maybe:\n\t\t\treturn 6\n\t\treturn 2\n");
    }

    #[test]
    fn an_edit_leaves_the_line_endings_of_other_lines_alone() {
        // A file with both kinds: one Windows line among Unix lines. Before, one edit turned every
        // line of the file into a Windows line.
        let mixed = "one\ntwo\r\nthree\nfour\n";
        assert_eq!(apply_edit(mixed, "three", "THREE", false).unwrap(), "one\ntwo\r\nTHREE\nfour\n");
        assert_eq!(apply_edit(mixed, "two\nthree", "2\n3", false).unwrap(), "one\n2\n3\nfour\n");
        // A Windows file: new lines are Windows lines, and the old ones are byte for byte the same.
        let win = "a\r\nb\r\nc\r\n";
        assert_eq!(apply_edit(win, "b", "b1\nb2", false).unwrap(), "a\r\nb1\r\nb2\r\nc\r\n");
        assert_eq!(apply_edit(win, "a\nb\n", "", false).unwrap(), "c\r\n");
        assert_eq!(apply_edit(win, "b\r\n", "x\r\n", false).unwrap(), "a\r\nx\r\nc\r\n");
        // Every place, with replace_all.
        assert_eq!(apply_edit("x\r\ny\nx\r\n", "x", "z\nw", true).unwrap(), "z\r\nw\r\ny\nz\r\nw\r\n");
        // A lone carriage return in the text is not a line break and stays where it is.
        assert_eq!(apply_edit("a\rb\nc\n", "c", "d", false).unwrap(), "a\rb\nd\n");
    }

    #[test]
    fn text_copied_with_its_line_numbers_still_matches() {
        let src = "fn a() {\n    let x = 1;\n    x + 1\n}\n";
        // As read_file shows it.
        let out = apply_edit(src, "2 |     let x = 1;\n3 |     x + 1", "2 |     let x = 2;\n3 |     x + 2", false).unwrap();
        assert_eq!(out, "fn a() {\n    let x = 2;\n    x + 2\n}\n");
        // Only the old text carries the numbers.
        let out = apply_edit(src, "2 |     let x = 1;", "    let x = 7;", false).unwrap();
        assert_eq!(out, "fn a() {\n    let x = 7;\n    x + 1\n}\n");
        // Numbers that do not follow one another are not a listing: the edit misses as before.
        assert!(apply_edit(src, "2 |     let x = 1;\n9 |     x + 1", "y", false).is_err());
        // Text that really looks like this in the file is matched as it is, first.
        let table = "1 | one\n2 | two\n";
        assert_eq!(apply_edit(table, "2 | two", "2 | zwei", false).unwrap(), "1 | one\n2 | zwei\n");
        assert_eq!(strip_line_numbers("12 | a\n13 |\n14 | b\n").as_deref(), Some("a\n\nb\n"));
        assert_eq!(strip_line_numbers("plain"), None);
    }

    #[tokio::test]
    async fn files_that_are_not_utf8_are_edited_without_touching_their_other_bytes() {
        let dir = scratch("enc");
        let ctx = ctx_in(&dir);
        // Windows-1252: before, every accented letter of the file became three bytes of U+FFFD.
        std::fs::write(dir.join("latin.txt"), b"nom = caf\xE9\r\nville = Gen\xE8ve\r\nprix = 5\x80\r\n").unwrap();
        let r = execute("read_file", &json!({ "path": "latin.txt" }), &ctx).await;
        assert!(r.ok && r.content.contains("caf\u{e9}") && r.content.contains("Gen\u{e8}ve") && r.content.contains("5\u{20AC}"), "{}", r.content);
        let r = execute("edit_file", &json!({ "path": "latin.txt", "old_string": "ville = Gen\u{e8}ve", "new_string": "ville = Z\u{fc}rich" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("latin.txt")).unwrap(), b"nom = caf\xE9\r\nville = Z\xFCrich\r\nprix = 5\x80\r\n");
        // A character the file's encoding does not have is refused, and the file stays as it was.
        let r = execute("edit_file", &json!({ "path": "latin.txt", "old_string": "prix = 5", "new_string": "prix \u{2713} 5" }), &ctx).await;
        assert!(!r.ok && r.content.contains("Windows-1252"), "{}", r.content);
        assert_eq!(std::fs::read(dir.join("latin.txt")).unwrap(), b"nom = caf\xE9\r\nville = Z\xFCrich\r\nprix = 5\x80\r\n");

        // UTF-16, as Windows PowerShell's `>` writes it: it was "a binary file" before.
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "Name=Old\r\nPath=C:\\Temp\r\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(dir.join("wide.ini"), &utf16).unwrap();
        let r = execute("read_file", &json!({ "path": "wide.ini" }), &ctx).await;
        assert!(r.ok && r.content.starts_with("1 | Name=Old\n2 | Path=C:\\Temp"), "{}", r.content);
        let r = execute("edit_file", &json!({ "path": "wide.ini", "old_string": "Name=Old", "new_string": "Name=New \u{1F600}" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        let mut want = vec![0xFF, 0xFE];
        for unit in "Name=New \u{1F600}\r\nPath=C:\\Temp\r\n".encode_utf16() {
            want.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(std::fs::read(dir.join("wide.ini")).unwrap(), want);
        let g = execute("grep", &json!({ "pattern": "Path=" }), &ctx).await;
        assert!(g.ok && g.content.contains("wide.ini:2: Path=C:\\Temp"), "a UTF-16 file is searched: {}", g.content);

        // A byte-order mark is not shown on line 1, is kept on disk, and line 1 can be patched.
        std::fs::write(dir.join("bom.cs"), b"\xEF\xBB\xBFusing System;\r\nclass A {}\r\n").unwrap();
        let r = execute("read_file", &json!({ "path": "bom.cs" }), &ctx).await;
        assert!(r.ok && r.content.starts_with("1 | using System;\n"), "{:?}", r.content);
        let r = execute("apply_patch", &json!({ "patch": "*** Begin Patch\n*** Update File: bom.cs\n@@\n-using System;\n+using System.IO;\n class A {}\n*** End Patch" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("bom.cs")).unwrap(), b"\xEF\xBB\xBFusing System.IO;\r\nclass A {}\r\n");
        let g = execute("grep", &json!({ "pattern": "^using" }), &ctx).await;
        assert!(g.ok && g.content.contains("bom.cs:1: using System.IO;"), "{}", g.content);

        // multi_edit on such files: before, a false "Conflict" because the bytes were compared with the lossy text.
        let r = execute("multi_edit", &json!({ "edits": [
            { "path": "latin.txt", "old_string": "caf\u{e9}", "new_string": "th\u{e9}" },
            { "path": "wide.ini", "old_string": "C:\\Temp", "new_string": "D:\\Tmp" },
        ] }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("latin.txt")).unwrap(), b"nom = th\xE9\r\nville = Z\xFCrich\r\nprix = 5\x80\r\n");
        assert!(execute("read_file", &json!({ "path": "wide.ini" }), &ctx).await.content.contains("Path=D:\\Tmp"));

        // A stray byte in a UTF-8 file survives an edit elsewhere in the file.
        std::fs::write(dir.join("mixed.txt"), b"ok \xE2\x9C\x93\nbad \xE9\nlast\n").unwrap();
        let r = execute("edit_file", &json!({ "path": "mixed.txt", "old_string": "last", "new_string": "end \u{2713}" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("mixed.txt")).unwrap(), b"ok \xE2\x9C\x93\nbad \xE9\nend \xE2\x9C\x93\n");

        // Binary files are still refused.
        std::fs::write(dir.join("blob.bin2"), b"\x00\x01\x02text").unwrap();
        assert!(!execute("read_file", &json!({ "path": "blob.bin2" }), &ctx).await.ok);
        assert!(!execute("edit_file", &json!({ "path": "blob.bin2", "old_string": "text", "new_string": "x" }), &ctx).await.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn writing_what_a_file_already_holds_writes_nothing_and_says_so() {
        let dir = scratch("same");
        let ctx = ctx_in(&dir);
        let args = json!({ "path": "a.py", "content": "x = 1\n" });
        let first = execute("write_file", &args, &ctx).await;
        assert!(first.ok && first.content.starts_with("Created"), "{}", first.content);
        let before = std::fs::metadata(dir.join("a.py")).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let again = execute("write_file", &args, &ctx).await;
        assert!(again.ok && again.content.starts_with("No change: a.py already has exactly this content"), "{}", again.content);
        assert_eq!(std::fs::metadata(dir.join("a.py")).unwrap().modified().unwrap(), before, "the file was not touched");
        // A Windows file the model writes with \n holds the same text: that is no change either.
        std::fs::write(dir.join("win.txt"), "a\r\nb\r\n").unwrap();
        let same = execute("write_file", &json!({ "path": "win.txt", "content": "a\nb\n" }), &ctx).await;
        assert!(same.content.starts_with("No change"), "{}", same.content);
        // Anything else is written as before.
        let other = execute("write_file", &json!({ "path": "a.py", "content": "x = 2\n" }), &ctx).await;
        assert!(other.ok && other.content.starts_with("Rewrote"), "{}", other.content);
        assert_eq!(std::fs::read_to_string(dir.join("a.py")).unwrap(), "x = 2\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_file_keeps_the_line_endings_and_encoding_of_the_file_it_replaces() {
        let dir = scratch("rewrite");
        let ctx = ctx_in(&dir);
        std::fs::write(dir.join("win.txt"), "a\r\nb\r\n").unwrap();
        let args = json!({ "path": "win.txt", "content": "a\nb\nc\n" });
        // The question shown before the write lists one new line, not three changed ones.
        let prepared = prepare("write_file", &args, &ctx).unwrap();
        let detail = prepared.detail.unwrap();
        assert!(detail.contains("+c") && !detail.contains("-a") && !detail.contains("-b"), "{detail}");
        assert_eq!(file_edit("write_file", &args, &dir).unwrap().new, "a\r\nb\r\nc\r\n");
        let r = execute("write_file", &args, &ctx).await;
        assert!(r.ok && r.content.contains("kept its Windows line endings"), "{}", r.content);
        assert_eq!(std::fs::read(dir.join("win.txt")).unwrap(), b"a\r\nb\r\nc\r\n");
        // A Unix file, a new file, and content that brings its own line endings are written as given.
        std::fs::write(dir.join("unix.txt"), "a\nb\n").unwrap();
        let r = execute("write_file", &json!({ "path": "unix.txt", "content": "x\ny\n" }), &ctx).await;
        assert!(r.ok && !r.content.contains("kept"), "{}", r.content);
        assert_eq!(std::fs::read(dir.join("unix.txt")).unwrap(), b"x\ny\n");
        execute("write_file", &json!({ "path": "new.txt", "content": "x\ny\n" }), &ctx).await;
        assert_eq!(std::fs::read(dir.join("new.txt")).unwrap(), b"x\ny\n");
        execute("write_file", &json!({ "path": "win.txt", "content": "p\r\nq\n" }), &ctx).await;
        assert_eq!(std::fs::read(dir.join("win.txt")).unwrap(), b"p\r\nq\n");
        // The byte-order mark and UTF-16 survive a rewrite; text the old encoding cannot hold is written as UTF-8.
        std::fs::write(dir.join("bom.txt"), b"\xEF\xBB\xBFold\n").unwrap();
        execute("write_file", &json!({ "path": "bom.txt", "content": "new\n" }), &ctx).await;
        assert_eq!(std::fs::read(dir.join("bom.txt")).unwrap(), b"\xEF\xBB\xBFnew\n");
        std::fs::write(dir.join("latin.txt"), b"caf\xE9\n").unwrap();
        execute("write_file", &json!({ "path": "latin.txt", "content": "th\u{e9}\n" }), &ctx).await;
        assert_eq!(std::fs::read(dir.join("latin.txt")).unwrap(), b"th\xE9\n");
        execute("write_file", &json!({ "path": "latin.txt", "content": "th\u{e9} \u{2713}\n" }), &ctx).await;
        assert_eq!(std::fs::read(dir.join("latin.txt")).unwrap(), "th\u{e9} \u{2713}\n".as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apply_patch_takes_a_standard_diff_and_keeps_line_endings() {
        let dir = scratch("udiff");
        let ctx = ctx_in(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn one() -> i32 {\n    1\n}\n\nfn two() -> i32 {\n    1\n}\n").unwrap();
        std::fs::write(dir.join("src/gone.rs"), "// old\n").unwrap();
        std::fs::write(dir.join("src/moved.rs"), "pub const A: u8 = 1;\n").unwrap();
        // What `git diff` writes: changed, created, deleted and renamed files in one patch. The
        // second hunk's lines match two places; the header's line number says which.
        let diff = "diff --git a/src/a.rs b/src/a.rs\nindex 111..222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -5,3 +5,3 @@ fn one() -> i32 {\n fn two() -> i32 {\n-    1\n+    2\n }\ndiff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,2 @@\n+pub fn fresh() {}\n+// done\ndiff --git a/src/gone.rs b/src/gone.rs\ndeleted file mode 100644\n--- a/src/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-// old\ndiff --git a/src/moved.rs b/src/here.rs\nsimilarity index 80%\nrename from src/moved.rs\nrename to src/here.rs\n--- a/src/moved.rs\n+++ b/src/here.rs\n@@ -1 +1 @@\n-pub const A: u8 = 1;\n+pub const A: u8 = 2;\n\\ No newline at end of file\n";
        let r = execute("apply_patch", &json!({ "patch": diff }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/a.rs")).unwrap(), "fn one() -> i32 {\n    1\n}\n\nfn two() -> i32 {\n    2\n}\n");
        assert_eq!(std::fs::read_to_string(dir.join("src/new.rs")).unwrap(), "pub fn fresh() {}\n// done\n");
        assert!(!dir.join("src/gone.rs").exists() && !dir.join("src/moved.rs").exists());
        assert_eq!(std::fs::read_to_string(dir.join("src/here.rs")).unwrap(), "pub const A: u8 = 2;\n");
        assert_eq!(apply_patch_paths(&json!({ "patch": diff }), &dir).0.len(), 5, "the files a standard diff touches are known before it runs");

        // A file that is only renamed, and an empty new file: git gives no `---` line for either.
        let r = execute("apply_patch", &json!({ "patch": "diff --git a/src/here.rs b/src/there.rs\nsimilarity index 100%\nrename from src/here.rs\nrename to src/there.rs\ndiff --git a/src/empty.rs b/src/empty.rs\nnew file mode 100644\nindex 0000000..e69de29\n" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert!(!dir.join("src/here.rs").exists() && dir.join("src/empty.rs").exists());
        assert_eq!(std::fs::read_to_string(dir.join("src/there.rs")).unwrap(), "pub const A: u8 = 2;\n");
        // The short form without `diff --git`, with wrong counts in the header as models write them.
        let r = execute("apply_patch", &json!({ "patch": "--- src/a.rs\n+++ src/a.rs\n@@ -1,9 +1,9 @@\n fn one() -> i32 {\n-    1\n+    11\n }\n" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert!(std::fs::read_to_string(dir.join("src/a.rs")).unwrap().starts_with("fn one() -> i32 {\n    11\n}\n"));
        // Lines with no context go where the header says.
        let r = execute("apply_patch", &json!({ "patch": "--- a/src/new.rs\n+++ b/src/new.rs\n@@ -1,0 +2,1 @@\n+// between\n" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read_to_string(dir.join("src/new.rs")).unwrap(), "pub fn fresh() {}\n// between\n// done\n");

        // An anchor picks the first place after it, where the same lines stand in three functions.
        std::fs::write(dir.join("same.rs"), "fn a() {\n    return 1;\n}\nfn b() {\n    return 1;\n}\nfn c() {\n    return 1;\n}\n").unwrap();
        let r = execute("apply_patch", &json!({ "patch": "*** Begin Patch\n*** Update File: same.rs\n@@ fn b() {\n-    return 1;\n+    return 2;\n*** End Patch" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read_to_string(dir.join("same.rs")).unwrap(), "fn a() {\n    return 1;\n}\nfn b() {\n    return 2;\n}\nfn c() {\n    return 1;\n}\n");
        // Without an anchor the same lines in two places are still refused, and nothing is written.
        let r = execute("apply_patch", &json!({ "patch": "*** Begin Patch\n*** Update File: same.rs\n@@\n-    return 1;\n+    return 3;\n*** End Patch" }), &ctx).await;
        assert!(!r.ok && r.content.contains("matches 2 places"), "{}", r.content);

        // Line endings: a file with both kinds keeps each, and a file without a final line break gets none.
        std::fs::write(dir.join("mixed.txt"), "one\ntwo\r\nthree\nfour").unwrap();
        let r = execute("apply_patch", &json!({ "patch": "*** Begin Patch\n*** Update File: mixed.txt\n@@\n two\n-three\n+THREE\n+3b\n four\n*** End Patch" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("mixed.txt")).unwrap(), b"one\ntwo\r\nTHREE\n3b\nfour");
        std::fs::write(dir.join("win.txt"), "a\r\nb\r\n").unwrap();
        let r = execute("apply_patch", &json!({ "patch": "*** Begin Patch\n*** Update File: win.txt\n@@\n a\n-b\n+B\n+c\n*** End Patch" }), &ctx).await;
        assert!(r.ok, "{}", r.content);
        assert_eq!(std::fs::read(dir.join("win.txt")).unwrap(), b"a\r\nB\r\nc\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn grep_is_ordered_falls_back_to_plain_text_and_searches_a_large_named_file() {
        let dir = scratch("grep2");
        let ctx = ctx_in(&dir);
        for d in ["src", "tests", "docs"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for i in 0..40 {
            std::fs::write(dir.join(format!("src/m{i:02}.rs")), format!("fn item_{i}() {{ find_user(id); }}\n")).unwrap();
        }
        std::fs::write(dir.join("tests/t.rs"), "find_user(1);\n").unwrap();
        std::fs::write(dir.join("docs/z.md"), "find_user(2)\n").unwrap();
        // The same search gives the same lines in the same order: source first, then the rest, by name.
        let first = execute("grep", &json!({ "pattern": "find_user" }), &ctx).await;
        assert!(first.ok, "{}", first.content);
        let lines: Vec<&str> = first.content.lines().collect();
        assert_eq!(lines.len(), 42);
        assert!(lines[0].starts_with("src/m00.rs:1:") && lines[39].starts_with("src/m39.rs:1:"), "{}", first.content);
        assert!(lines[40].starts_with("tests/t.rs") && lines[41].starts_with("docs/z.md"), "{}", first.content);
        for _ in 0..5 {
            assert_eq!(execute("grep", &json!({ "pattern": "find_user" }), &ctx).await.content, first.content);
        }
        // A piece of code that is not a regular expression is looked for as it is.
        let r = execute("grep", &json!({ "pattern": "find_user(id", "path": "src/m07.rs" }), &ctx).await;
        assert!(r.ok && r.content.contains("searched for as plain text") && r.content.contains("src/m07.rs:1:"), "{}", r.content);
        let r = execute("grep", &json!({ "pattern": "find_user(", "files_only": true }), &ctx).await;
        assert!(r.ok && r.content.contains("searched for as plain text") && r.content.lines().count() == 43, "{}", r.content);
        // A file over the limit is said to be left out when nothing else matches, and is searched when named.
        let mut big = "filler line of text\n".repeat(300_000);
        big.push_str("the needle_in_big is here\n");
        std::fs::write(dir.join("big.log"), &big).unwrap();
        let r = execute("grep", &json!({ "pattern": "needle_in_big" }), &ctx).await;
        assert!(r.ok && r.content.starts_with("No matches.") && r.content.contains("1 file over 5 MB was not searched"), "{}", r.content);
        let r = execute("grep", &json!({ "pattern": "needle_in_big", "path": "big.log" }), &ctx).await;
        assert!(r.ok && r.content.contains("big.log:300001: the needle_in_big is here"), "{}", r.content);
        let mut huge = "filler line of text\n".repeat(1_100_000);
        huge.push_str("the needle_in_huge is here\n");
        std::fs::write(dir.join("huge.log"), &huge).unwrap();
        let r = execute("grep", &json!({ "pattern": "needle_in_huge is here$", "path": "huge.log" }), &ctx).await;
        assert!(r.ok && r.content == "huge.log:1100001: the needle_in_huge is here", "{}", clip(&r.content, 300));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
