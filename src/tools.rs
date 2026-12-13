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
const MAX_SHELL_STREAM_BYTES: usize = 1_048_576;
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
    fn ok(content: impl Into<String>) -> Self {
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
            description: "Read a text file. Each line comes back as `<line number> | <text>`. The number and the bar are not part of the file: everything after the bar and its one space is the line exactly as it is, including its indentation. Use offset and limit for large files.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path, absolute or relative to the project folder." },
                    "offset": { "type": "integer", "description": "First line to read, starting at 1." },
                    "limit": { "type": "integer", "description": "How many lines to read (default 2000)." }
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "write_file".into(),
            description: "Create a file or replace its whole content. Missing folders are created. For a small change to an existing file use edit_file instead.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" }, "content": { "type": "string", "description": "The complete new content of the file." } },
                "required": ["path", "content"]
            }),
        },
        ToolDef {
            name: "edit_file".into(),
            description: "Replace an exact piece of text in a file. old_string must match the file exactly, including indentation, and must appear only once unless replace_all is true. Read the file first.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string", "description": "The exact text to replace." },
                    "new_string": { "type": "string", "description": "The text to put in its place." },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)." }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolDef {
            name: "list_dir".into(),
            description: "List the files and folders directly inside a folder.".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string", "description": "Folder to list (default: the project folder)." } } }),
        },
        ToolDef {
            name: "glob".into(),
            description: "Find files by name pattern, e.g. \"**/*.rs\" or \"src/**/*.{ts,tsx}\". Files ignored by .gitignore are skipped. Newest files first.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "pattern": { "type": "string" }, "path": { "type": "string", "description": "Folder to search in (default: the project folder)." } },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "grep".into(),
            description: "Search file contents with a regular expression (or literal fixed string when literal=true). Returns matching lines as path:line: text. Files ignored by .gitignore are skipped.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression (Rust regex syntax), or literal text if literal is true." },
                    "path": { "type": "string", "description": "File or folder to search (default: the project folder)." },
                    "glob": { "type": "string", "description": "Only search files whose path matches, e.g. \"*.py\"." },
                    "case_insensitive": { "type": "boolean" },
                    "literal": { "type": "boolean", "description": "Treat pattern as a plain literal string instead of a regex." },
                    "files_only": { "type": "boolean", "description": "Return only the distinct matching file paths." },
                    "context_lines": { "type": "integer", "description": "Include up to N lines of context before and after each match (0-10)." },
                    "max_results": { "type": "integer", "description": "Default 100." }
                },
                "required": ["pattern"]
            }),
        },
        ToolDef {
            name: "shell".into(),
            description: format!(
                "Run a command in {} and return its output. It already starts in the project folder, so do not cd there first. A normal command must finish by itself and never wait for input; default timeout 120 seconds. For something that keeps running (a dev server, a watcher, a long build) set background to true: it starts as a numbered job and you get its first output back at once.{}",
                shell_name(),
                if cfg!(windows) { " This is Windows PowerShell 5.1: chain commands with `;` (there is no `&&`), and use PowerShell commands, not bash ones." } else { "" }
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "description": { "type": "string", "description": "What this command is for, in three to eight plain words that someone who has never used a terminal understands, starting with a verb in -ing form. Examples: \"Checking which files changed\", \"Installing what the project needs\", \"Running the tests\", \"Sending the changes to GitHub\". No command names, flags or file paths. The user sees this line instead of the command." },
                    "timeout_ms": { "type": "integer", "description": "Up to 600000." },
                    "background": { "type": "boolean", "description": "Keep it running as a background job instead of waiting for it to finish." }
                },
                "required": ["command", "description"]
            }),
        },
        ToolDef {
            name: "shell_output".into(),
            description: "Read what a background job has printed since you last looked, and whether it is still running. Use it to see that a server came up, or to check on a long build. Give it a moment between reads rather than asking again at once.".into(),
            parameters: json!({ "type": "object", "properties": { "job": { "type": "integer", "description": "The job's number." } }, "required": ["job"] }),
        },
        ToolDef {
            name: "shell_stop".into(),
            description: "Stop a background job and everything it started. Stop the jobs you started once the task no longer needs them.".into(),
            parameters: json!({ "type": "object", "properties": { "job": { "type": "integer", "description": "The job's number." } }, "required": ["job"] }),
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
            description: "Open a public web page and return its text.".into(),
            parameters: json!({ "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] }),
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

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("Missing argument: {key}"))
}

fn arg_opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

/// Joins `path` to the project folder and removes `.` and `..` without touching the disk.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path.trim());
    let joined = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
    let mut out = PathBuf::new();
    for c in joined.components() {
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

fn strip_verbatim(p: PathBuf) -> PathBuf {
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

fn inside(cwd: &Path, path: &Path) -> bool {
    if !path_within(cwd, path) {
        return false;
    }
    let canon_cwd = canonical_or_ancestor(cwd);
    let canon_path = canonical_or_ancestor(path);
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

fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
    if meta.len() > MAX_READ_TEXT_BYTES {
        return Err(format!(
            "{} is too large to load into memory at once ({:.1} MB; limit 20 MB). Use read_file with offset/limit or grep/shell instead.",
            path.display(),
            meta.len() as f64 / 1_048_576.0
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {}", path.display(), io_reason(&e)))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(format!("{} is a binary file and cannot be read as text.", path.display()));
    }
    Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn io_reason(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "it does not exist".to_string(),
        std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        _ => e.to_string(),
    }
}

fn diff_text(old: &str, new: &str, name: &str) -> String {
    let diff = TextDiff::from_lines(old, new);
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

/// Finds a unique line-trimmed match when an exact substring missed only due to trailing spaces
/// or indentation drift. Returns the exact byte span `(start, end)` in `text` ONLY when there is
/// strictly one non-empty-trimmed match, never guessing on ambiguous blocks.
fn unique_trimmed_line_span(text: &str, old: &str) -> Option<(usize, usize)> {
    let old_lines: Vec<&str> = old.split('\n').collect();
    // Require at least one non-whitespace line so blank blocks never match fuzzily.
    if old_lines.is_empty() || !old_lines.iter().any(|l| !l.trim().is_empty()) {
        return None;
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
        return None;
    }
    let mut hit: Option<(usize, usize)> = None;
    for i in 0..=(spans.len() - old_trimmed.len()) {
        let matched = old_trimmed.iter().enumerate().all(|(j, want)| text[spans[i + j].0..spans[i + j].1].trim() == *want);
        if matched {
            if hit.is_some() {
                return None; // ambiguous
            }
            let start = spans[i].0;
            let end = spans[i + old_trimmed.len() - 1].1;
            hit = Some((start, end));
        }
    }
    hit
}

/// The text an edit would produce. Files with Windows line endings keep them.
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
    let result = if let Some(first) = text.find(old_n.as_ref()) {
        if replace_all {
            text.replace(old_n.as_ref(), new_n.as_ref())
        } else {
            let rest = &text[first + old_n.len()..];
            if let Some(second) = rest.find(old_n.as_ref()) {
                let extra = rest[second + old_n.len()..].matches(old_n.as_ref()).count();
                return Err(format!("old_string appears {} times in the file. Add more surrounding lines to make it unique, or set replace_all to true.", 2 + extra));
            }
            let mut out = String::with_capacity(text.len() - old_n.len() + new_n.len());
            out.push_str(&text[..first]);
            out.push_str(&new_n);
            out.push_str(rest);
            out
        }
    } else if !replace_all {
        if let Some((start, end)) = unique_trimmed_line_span(&text, &old_n) {
            let mut out = String::with_capacity(text.len() - (end - start) + new_n.len());
            out.push_str(&text[..start]);
            out.push_str(&new_n);
            out.push_str(&text[end..]);
            out
        } else {
            return Err("old_string was not found in the file. It must match exactly, including spaces and indentation. Read the file again and copy the text from it.".to_string());
        }
    } else {
        return Err("old_string was not found in the file. It must match exactly, including spaces and indentation. Read the file again and copy the text from it.".to_string());
    };
    Ok(if crlf { result.replace('\n', "\r\n") } else { result })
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
            (old, arg_str(args, "content").ok()?.to_string())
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
    let cwd = &ctx.cwd;
    match name {
        "read_file" => {
            let p = resolve(cwd, arg_str(args, "path")?);
            Ok(Prepared { summary: format!("Read {}", display_path(cwd, &p)), detail: None, access: Access::Read })
        }
        "list_dir" => {
            let p = resolve(cwd, arg_opt_str(args, "path").unwrap_or("."));
            Ok(Prepared { summary: format!("List {}", display_path(cwd, &p)), detail: None, access: Access::Read })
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
            Ok(Prepared { summary: format!("{verb} {shown}"), detail: Some(diff_text(&old, content, &shown)), access: Access::Write { inside_project: inside(cwd, &p) } })
        }
        "edit_file" => {
            let p = resolve(cwd, arg_str(args, "path")?);
            let shown = display_path(cwd, &p);
            let original = read_text(&p)?;
            let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            let updated = apply_edit(&original, arg_str(args, "old_string")?, arg_str(args, "new_string")?, replace_all)?;
            Ok(Prepared { summary: format!("Edit {shown}"), detail: Some(diff_text(&original, &updated, &shown)), access: Access::Write { inside_project: inside(cwd, &p) } })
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
        "list_dir" => {
            let (args, ctx) = (args.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || list_dir(&args, &ctx)).await.unwrap_or_else(|e| Err(format!("Listing stopped unexpectedly: {e}")))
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
        "shell_output" => ctx.jobs.read(arg_u64(args, "job").unwrap_or(0) as u32),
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
    let file = std::fs::File::open(&p).map_err(|e| format!("Could not read {}: {}", p.display(), io_reason(&e)))?;
    let mut reader = BufReader::with_capacity(16 * 1024, file);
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
        if line.len() > MAX_LINE_CHARS && line.chars().count() > MAX_LINE_CHARS {
            let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
            let _ = writeln!(out, "{:>5} | {}... (line cut)", line_no, cut);
        } else {
            let _ = writeln!(out, "{:>5} | {}", line_no, line);
        }
        if prev_len > 0 && out.len() > MAX_READ_CHARS {
            out.truncate(prev_len);
            cut_by_size = true;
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
    if shown_to < total {
        let why = if cut_by_size { " — output cap reached" } else { "" };
        let _ = writeln!(out, "... (lines {offset}-{shown_to} of {total}{why}; read more with offset {})", shown_to + 1);
    }
    Ok(out)
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create the folder {}: {}", parent.display(), io_reason(&e)))?;
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = path.with_file_name(format!(".{}.{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), std::process::id(), stamp));
    if std::fs::write(&tmp, content).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(path, content).map_err(|e| format!("Could not write {}: {}", path.display(), io_reason(&e)))
}

fn write_file(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_str(args, "path")?);
    let content = arg_str(args, "content")?;
    let existed = p.exists();
    write_atomic(&p, content)?;
    Ok(format!("{} {} ({} lines).", if existed { "Rewrote" } else { "Created" }, display_path(&ctx.cwd, &p), content.lines().count()))
}

fn edit_file(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_str(args, "path")?);
    let original = read_text(&p)?;
    let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
    let updated = apply_edit(&original, arg_str(args, "old_string")?, arg_str(args, "new_string")?, replace_all)?;
    write_atomic(&p, &updated)?;
    Ok(format!("Edited {}.", display_path(&ctx.cwd, &p)))
}

fn list_dir(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let p = resolve(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    let rd = std::fs::read_dir(&p).map_err(|e| format!("Could not list {}: {}", display_path(&ctx.cwd, &p), io_reason(&e)))?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.file_type() {
            Ok(t) if t.is_dir() => dirs.push(format!("{name}/")),
            _ => files.push(name),
        }
    }
    dirs.sort_by_key(|s| s.to_lowercase());
    files.sort_by_key(|s| s.to_lowercase());
    let all: Vec<String> = dirs.into_iter().chain(files).collect();
    if all.is_empty() {
        return Ok("(the folder is empty)".to_string());
    }
    let extra = all.len().saturating_sub(500);
    let mut out = all.into_iter().take(500).collect::<Vec<_>>().join("\n");
    if extra > 0 {
        out.push_str(&format!("\n... and {extra} more"));
    }
    Ok(out)
}

fn walk_builder(root: &Path) -> WalkBuilder {
    let mut b = WalkBuilder::new(root);
    b.hidden(false).filter_entry(|e| e.file_name() != ".git");
    b
}

/// Known binary file extensions skipped in `grep` before paying an `fs::read` syscall.
fn is_binary_ext(path: &Path) -> bool {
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
    let pattern = arg_str(args, "pattern")?;
    let root = resolve(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    if !root.exists() {
        return Err(format!("Could not search {}: it does not exist.", display_path(&ctx.cwd, &root)));
    }
    let matcher = Arc::new(Glob::new(pattern).map_err(|e| format!("That pattern is not valid: {e}"))?.compile_matcher());
    let has_slash = pattern.contains('/');
    let hits: Arc<Mutex<Vec<(std::time::SystemTime, String)>>> = Arc::new(Mutex::new(Vec::new()));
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
    walk_builder(&root).build_parallel().run(|| {
        let matcher = matcher.clone();
        let cancelled = cancelled.clone();
        let root = root.clone();
        let cwd = cwd.clone();
        let cancel = cancel.clone();
        let mut buf = FlushHits { local: Vec::new(), shared: hits.clone() };
        Box::new(move |res| {
            if cancel.is_cancelled() {
                cancelled.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            let Ok(entry) = res else { return WalkState::Continue };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
            if matcher.is_match(&rel) || (!has_slash && matcher.is_match(entry.file_name())) {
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
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    let extra = hits.len().saturating_sub(200);
    let mut out = hits.into_iter().take(200).map(|h| h.1).collect::<Vec<_>>().join("\n");
    if extra > 0 {
        out.push_str(&format!("\n... and {extra} more. Use a narrower pattern."));
    }
    Ok(out)
}

fn grep(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let raw_pattern = arg_str(args, "pattern")?;
    let literal = args.get("literal").and_then(Value::as_bool).unwrap_or(false);
    let files_only = args.get("files_only").and_then(Value::as_bool).unwrap_or(false);
    let context_lines = (arg_u64(args, "context_lines").unwrap_or(0) as usize).min(10);
    let pattern_owned = if literal { regex::escape(raw_pattern) } else { raw_pattern.to_string() };
    let pattern = pattern_owned.as_str();
    let root = resolve(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
    if !root.exists() {
        return Err(format!("Could not search {}: it does not exist.", display_path(&ctx.cwd, &root)));
    }
    let ci = args.get("case_insensitive").and_then(Value::as_bool).unwrap_or(false);
    let re = Arc::new(
        regex::RegexBuilder::new(pattern)
            .case_insensitive(ci)
            .build()
            .map_err(|e| format!("That regular expression is not valid: {e}"))?,
    );
    // Whole-file bytes regex uses SIMD literal prefiltering so non-matching files short-circuit in microseconds.
    // Enable multi_line + crlf so line anchors (`^` / `$`) match every line on both Unix and Windows files!
    let bytes_re = Arc::new(regex::bytes::RegexBuilder::new(pattern).case_insensitive(ci).multi_line(true).crlf(true).build().ok());
    let filter = match arg_opt_str(args, "glob") {
        Some(g) => {
            let mut b = GlobSetBuilder::new();
            b.add(Glob::new(g).map_err(|e| format!("That glob is not valid: {e}"))?);
            Some(Arc::new((b.build().map_err(|e| e.to_string())?, g.contains('/'))))
        }
        None => None,
    };
    let max = (arg_u64(args, "max_results").unwrap_or(100) as usize).clamp(1, 1000);
    // (output lines, total chars, actual match count, truncated)
    let state = Arc::new(Mutex::new((Vec::<String>::new(), 0usize, 0usize, false)));
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cwd = ctx.cwd.clone();
    let cancel = ctx.cancel.clone();
    walk_builder(&root).build_parallel().run(|| {
        let re = re.clone();
        let bytes_re = bytes_re.clone();
        let filter = filter.clone();
        let state = state.clone();
        let stop = stop.clone();
        let cancelled = cancelled.clone();
        let root = root.clone();
        let cwd = cwd.clone();
        let cancel = cancel.clone();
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
                let (set, has_slash) = f.as_ref();
                let rel = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
                if !(set.is_match(&rel) || (!*has_slash && set.is_match(entry.file_name()))) {
                    return WalkState::Continue;
                }
            }
            if entry.metadata().map(|m| m.len() > 5_000_000).unwrap_or(false) {
                return WalkState::Continue;
            }
            let Ok(bytes) = std::fs::read(path) else { return WalkState::Continue };
            if bytes.iter().take(8000).any(|b| *b == 0) {
                return WalkState::Continue;
            }
            if let Some(bre) = bytes_re.as_ref() {
                if !bre.is_match(&bytes) {
                    return WalkState::Continue;
                }
            }
            let text = String::from_utf8_lossy(&bytes);
            let mut shown: Option<String> = None;
            let mut file_hits: Vec<(String, bool)> = Vec::new();
            if files_only {
                if text.lines().any(|line| re.is_match(line)) {
                    file_hits.push((display_path(&cwd, path), true));
                }
            } else if context_lines == 0 {
                for (i, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        let s = shown.get_or_insert_with(|| display_path(&cwd, path));
                        file_hits.push((format!("{s}:{}: {}", i + 1, clip(line.trim_end(), 300)), true));
                        if file_hits.len() > max {
                            break;
                        }
                    }
                }
            } else {
                let all_lines: Vec<&str> = text.lines().collect();
                let mut matched_idx = Vec::new();
                for (i, line) in all_lines.iter().enumerate() {
                    if re.is_match(line) {
                        matched_idx.push(i);
                        if matched_idx.len() > max {
                            break;
                        }
                    }
                }
                if !matched_idx.is_empty() {
                    let matched_set: std::collections::HashSet<usize> = matched_idx.iter().copied().collect();
                    let s = display_path(&cwd, path);
                    let mut emitted_until: Option<usize> = None;
                    for &mi in &matched_idx {
                        let lo = mi.saturating_sub(context_lines);
                        let hi = (mi + context_lines).min(all_lines.len().saturating_sub(1));
                        let start = match emitted_until {
                            Some(prev) if lo <= prev + 1 => prev + 1,
                            _ => {
                                if emitted_until.is_some() {
                                    file_hits.push(("--".to_string(), false));
                                }
                                lo
                            }
                        };
                        for idx in start..=hi {
                            let is_match = matched_set.contains(&idx);
                            let sep = if is_match { ':' } else { '-' };
                            file_hits.push((format!("{s}:{}{sep} {}", idx + 1, clip(all_lines[idx].trim_end(), 300)), is_match));
                        }
                        emitted_until = Some(hi);
                    }
                }
            }
            if !file_hits.is_empty() {
                let mut guard = state.lock().unwrap();
                for (hit, is_match) in file_hits {
                    if is_match && guard.2 >= max {
                        guard.3 = true;
                        stop.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    if !guard.0.is_empty() && guard.1 + hit.len() > MAX_GREP_CHARS {
                        guard.3 = true;
                        stop.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    guard.1 += hit.len() + 1;
                    if is_match {
                        guard.2 += 1;
                    }
                    guard.0.push(hit);
                }
            }
            WalkState::Continue
        })
    });
    if cancelled.load(Ordering::Relaxed) || ctx.cancel.is_cancelled() {
        return Err("Stopped.".to_string());
    }
    let (out, _, match_count, more) = Arc::try_unwrap(state).unwrap_or_else(|a| Mutex::new(a.lock().unwrap().clone())).into_inner().unwrap();
    if out.is_empty() {
        return Ok("No matches.".to_string());
    }
    let mut s = out.join("\n");
    if more {
        s.push_str(&format!("\n... stopped at {match_count} matches. Narrow the search or pass a path/glob."));
    }
    Ok(s)
}

async fn shell(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let command = arg_str(args, "command")?;
    let timeout = Duration::from_millis(arg_u64(args, "timeout_ms").unwrap_or(DEFAULT_SHELL_TIMEOUT_MS).clamp(1000, MAX_SHELL_TIMEOUT_MS));
    let proxy = crate::settings::proxy_for_command(ctx.proxy, args.get("use_proxy").and_then(Value::as_bool).unwrap_or(false));
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell.exe"); c.quiet();
        // PowerShell's own web commands ignore the proxy environment, so they are pointed at the proxy directly.
        let ps_proxy = proxy.as_deref().map(powershell_proxy).unwrap_or_default();
        // Without both encoding lines, Windows PowerShell answers or pipes in the legacy code page and UTF-8 text arrives garbled.
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; $OutputEncoding=[Text.Encoding]::UTF8; {ps_proxy}{command}")]);
        c
    } else {
        static HAS_BASH: OnceLock<bool> = OnceLock::new();
        let bash = *HAS_BASH.get_or_init(|| Path::new("/bin/bash").exists() || Path::new("/usr/bin/bash").exists());
        let mut c = tokio::process::Command::new(if bash { "bash" } else { "sh" }); c.quiet();
        c.args(["-c", command]);
        c
    };
    cmd.current_dir(&ctx.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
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
        return Ok(format!("Started as background job {id}. Read more of its output with shell_output, and stop it with shell_stop when the task no longer needs it.\n{early}"));
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", shell_name()))?;
    let pid = child.id().unwrap_or(0);
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
        mut r: R,
        progress: Option<Arc<dyn Fn(String) + Send + Sync>>,
        last_emit: Arc<Mutex<std::time::Instant>>,
        drain_stop: CancellationToken,
    ) -> Vec<u8> {
        let mut head = Vec::new();
        let mut tail = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut overflow = false;
        let head_cap = MAX_SHELL_STREAM_BYTES * 2 / 3;
        let tail_cap = MAX_SHELL_STREAM_BYTES / 3;
        loop {
            let n = tokio::select! {
                biased;
                _ = drain_stop.cancelled() => break,
                res = r.read(&mut chunk) => match res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                },
            };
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
                    if let Some(line) = text.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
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
    let last_emit = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(1)));
    let drain_stop = CancellationToken::new();
    let p_out = ctx.progress.clone();
    let p_err = ctx.progress.clone();
    let le_out = last_emit.clone();
    let le_err = last_emit.clone();
    let ds_out = drain_stop.clone();
    let ds_err = drain_stop.clone();
    let out_task = tokio::spawn(async move { read_bounded(stdout, p_out, le_out, ds_out).await });
    let err_task = tokio::spawn(async move { read_bounded(stderr, p_err, le_err, ds_err).await });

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
    if !matches!(end, End::Done(_)) {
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
    let mut text = out.trim_end().to_string();
    if !err.trim().is_empty() {
        if !text.is_empty() {
            text.push_str("\n");
        }
        text.push_str(err.trim_end());
    }
    // The proxy's address and password never reach the model, even if a command prints its environment.
    let text = match &proxy {
        Some(p) => crate::settings::proxy_secrets(p).iter().fold(text, |t, secret| t.replace(secret.as_str(), "[proxy]")),
        None => text,
    };
    let text = clip_middle(&text, MAX_OUTPUT_CHARS);
    match end {
        End::Cancelled => Err(format!("Stopped by the user.\n{text}").trim_end().to_string()),
        End::TimedOut => Err(format!("The command was stopped after {} seconds without finishing.\n{text}", timeout.as_secs()).trim_end().to_string()),
        End::Done(Err(e)) => Err(format!("The command could not be run: {e}")),
        End::Done(Ok(status)) if status.success() => Ok(if text.is_empty() { "(finished with no output)".to_string() } else { text }),
        End::Done(Ok(status)) => Err(format!("Exit code {}.\n{text}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())).trim_end().to_string()),
    }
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

async fn web_fetch(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let url = arg_str(args, "url")?;
    let page = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
        r = ctx.api.fetch_page(url, 20_000) => r.map_err(|e| e.to_string())?,
    };
    Ok(format!("{}\n{}\n\n{}{}", page.title, page.url, page.text, if page.truncated { "\n\n(the page is longer; this is the first part)" } else { "" }))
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

pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max || s.chars().count() <= max { s.to_string() } else { format!("{}...", s.chars().take(max).collect::<String>()) }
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
}
