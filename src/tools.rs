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
            description: "Read a text file. Each line comes back as `<line number> | <text>`. The number and the bar are not part of the file: everything after the bar and its one space is the line exactly as it is, including its indentation. Use offset and limit for large files.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path, absolute or relative to the project folder." },
                    "offset": { "type": "integer", "description": "First line to read, starting at 1." },
                    "limit": { "type": "integer", "description": "How many lines to read (default 2000)." },
                    "force": { "type": "boolean", "description": "Re-read even if this exact unchanged slice is already in context." }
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
            name: "multi_edit".into(),
            description: "Atomically apply multiple exact text replacements across one or more files in a single tool call. Every hunk is validated in memory BEFORE anything is written, so if any hunk fails no files are modified. Prefer this over calling edit_file repeatedly when updating several places at once.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 40,
                        "description": "Ordered list of exact edits to apply atomically.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "File path, absolute or relative to the project folder." },
                                "old_string": { "type": "string", "description": "Exact text to replace." },
                                "new_string": { "type": "string", "description": "Replacement text." },
                                "replace_all": { "type": "boolean", "description": "Replace every occurrence in that file (default false)." }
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
            description: "Atomically apply a structured multi-file patch supporting file creation, deletion, rename/move, and unified context hunks in one transactional call. Format:\n*** Begin Patch\n*** Add File: path/to/new.rs\n+line 1\n+line 2\n*** Update File: path/to/old.rs\n*** Move to: path/to/renamed.rs\n@@ optional anchor\n context line\n-removed line\n+added line\n*** Delete File: path/to/obsolete.rs\n*** End Patch\nEvery operation is validated in memory before anything touches disk, with full rollback on error.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "Structured patch text using *** Begin Patch / *** Add File: / *** Update File: / *** Move to: / *** Delete File: / @@ hunks / *** End Patch."
                    }
                },
                "required": ["patch"]
            }),
        },
        ToolDef {
            name: "list_dir".into(),
            description: "List the files and folders directly inside a folder.".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string", "description": "Folder to list (default: the project folder)." } } }),
        },
        ToolDef {
            name: "repo_map".into(),
            description: "Fast one-shot architectural overview of an unfamiliar repository: returns detected build/test manifests, .gitignore-filtered directory layout, and top structural symbols (functions, classes, structs, traits, exports) per key source file. Call this FIRST when orienting in a new codebase.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Subfolder to map (default: project root)." },
                    "cursor": {"type":"string","description":"Continuation from the preceding page. Repeat path and query."},
                    "query": {"type":"string","description":"Prioritize this symbol, file, or import."},
                    "edited": {"type":"array","items":{"type":"string"},"description":"Recently edited paths relative to map root."},
                    "max_files": { "type": "integer", "description": "Max source files to include symbols for (default 45, up to 120)." }
                }
            }),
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
    clean_lexical(&joined)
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

pub(crate) fn diff_text(old: &str, new: &str, name: &str) -> String {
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
/// or indentation drift. Handles an optional trailing `\n` on `old` cleanly without requiring a
/// blank line in `text`, and returns `(byte_start, byte_end, matched_first_line_indent)` ONLY when
/// strictly one non-empty-trimmed match exists.
fn unique_trimmed_line_span(text: &str, old: &str) -> Option<(usize, usize, String)> {
    let (old_body, old_has_trailing_nl) = match old.strip_suffix('\n') {
        Some(b) => (b, true),
        None => (old, false),
    };
    let old_lines: Vec<&str> = old_body.split('\n').collect();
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
    let mut hit: Option<(usize, usize, String)> = None;
    for i in 0..=(spans.len() - old_trimmed.len()) {
        let matched = old_trimmed.iter().enumerate().all(|(j, want)| text[spans[i + j].0..spans[i + j].1].trim() == *want);
        if matched {
            if hit.is_some() {
                return None; // ambiguous
            }
            let start = spans[i].0;
            let mut end = spans[i + old_trimmed.len() - 1].1;
            if old_has_trailing_nl && text.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            let file_indent = (0..old_trimmed.len())
                .map(|j| &text[spans[i + j].0..spans[i + j].1])
                .find(|l| !l.trim().is_empty())
                .map(leading_ws)
                .unwrap_or("")
                .to_string();
            hit = Some((start, end, file_indent));
        }
    }
    hit
}

fn leading_ws(line: &str) -> &str {
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    &line[..n]
}

/// Preserves the target file's base indentation when `unique_trimmed_line_span` matched an
/// indentation-shifted `old_string`. Skips shifting when `new_n` already carries the file's
/// exact base indentation (so callers that re-indented `new_string` themselves aren't double-indented).
fn reindent_replacement(old_n: &str, new_n: &str, file_indent: &str) -> String {
    let old_indent = old_n.lines().find(|l| !l.trim().is_empty()).map(leading_ws).unwrap_or("");
    let new_indent = new_n.lines().find(|l| !l.trim().is_empty()).map(leading_ws).unwrap_or("");
    if file_indent == old_indent || new_indent == file_indent {
        return new_n.to_string();
    }
    let has_trailing_nl = new_n.ends_with('\n');
    let body = new_n.strip_suffix('\n').unwrap_or(new_n);
    let mut out = String::with_capacity(new_n.len() + 32);
    for (idx, line) in body.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            out.push_str(line);
        } else if let Some(extra) = file_indent.strip_prefix(old_indent) {
            out.push_str(extra);
            out.push_str(line);
        } else if let Some(drop_prefix) = old_indent.strip_prefix(file_indent) {
            out.push_str(line.strip_prefix(drop_prefix).unwrap_or(line));
        } else {
            let stripped = line.strip_prefix(old_indent).unwrap_or(line);
            out.push_str(file_indent);
            out.push_str(stripped);
        }
    }
    if has_trailing_nl {
        out.push('\n');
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
            if rest.contains(old_n.as_ref()) {
                let mut match_lines: Vec<usize> = Vec::new();
                let mut offset = 0usize;
                while let Some(pos) = text[offset..].find(old_n.as_ref()) {
                    let abs = offset + pos;
                    let line_no = text[..abs].bytes().filter(|&b| b == b'\n').count() + 1;
                    match_lines.push(line_no);
                    offset = abs + old_n.len().max(1);
                }
                let shown: String = match_lines
                    .iter()
                    .take(8)
                    .map(|l| l.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if match_lines.len() > 8 { ", ..." } else { "" };
                return Err(format!(
                    "old_string appears {} times in the file (lines {shown}{suffix}). Add more surrounding lines to make it unique, or set replace_all to true.",
                    match_lines.len()
                ));
            }
            let mut out = String::with_capacity(text.len() - old_n.len() + new_n.len());
            out.push_str(&text[..first]);
            out.push_str(&new_n);
            out.push_str(rest);
            out
        }
    } else if !replace_all {
        if let Some((start, end, file_indent)) = unique_trimmed_line_span(&text, &old_n) {
            let adjusted = reindent_replacement(&old_n, &new_n, &file_indent);
            let mut out = String::with_capacity(text.len() - (end - start) + adjusted.len());
            out.push_str(&text[..start]);
            out.push_str(&adjusted);
            out.push_str(&text[end..]);
            out
        } else {
            let hint = closest_match_hint(&text, &old_n).unwrap_or_default();
            return Err(format!(
                "old_string was not found in the file. It must match exactly, including spaces and indentation.{hint}"
            ));
        }
    } else {
        let hint = closest_match_hint(&text, &old_n).unwrap_or_default();
        return Err(format!(
            "old_string was not found in the file. It must match exactly, including spaces and indentation.{hint}"
        ));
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
            let p = resolve(cwd, arg_opt_str(args, "path").unwrap_or("."));
            Ok(Prepared { summary: format!("List {}", display_path(cwd, &p)), detail: None, access: Access::Read })
        }
        "repo_map" => {
            let p = resolve(cwd, arg_opt_str(args, "path").unwrap_or("."));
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
        "multi_edit" => {
            let staged = stage_multi_edit(args, cwd)?;
            let all_inside = staged.iter().all(|(p, _, _)| inside(cwd, p));
            let mut diffs = Vec::new();
            for (p, orig, next) in &staged {
                let shown = display_path(cwd, p);
                diffs.push(diff_text(orig, next, &shown));
            }
            let summary = if staged.len() == 1 {
                format!("Edit {} ({} hunks)", display_path(cwd, &staged[0].0), args.get("edits").and_then(Value::as_array).map(|a| a.len()).unwrap_or(1))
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
    render_file_slice(args, &p, file_len, BufReader::with_capacity(16 * 1024, file))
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

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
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

fn stage_multi_edit(args: &Value, cwd: &Path) -> Result<Vec<(PathBuf, String, String)>, String> {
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
    let mut order: Vec<String> = Vec::new();
    let mut state: std::collections::HashMap<String, (PathBuf, String, String)> = std::collections::HashMap::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = resolve(cwd, arg_str(item, "path").map_err(|e| format!("Edit #{}: {e}", idx + 1))?);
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
            let orig = read_text(&p).map_err(|e| format!("Edit #{} ({}): {e}", idx + 1, display_path(cwd, &p)))?;
            order.push(key.clone());
            state.insert(key.clone(), (p.clone(), orig.clone(), orig));
        }
        let (_, _, cur) = state.get_mut(&key).unwrap();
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
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(p) = item.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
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
    let names = staged.iter().map(|(p, _, _)| display_path(&ctx.cwd, p)).collect::<Vec<_>>();
    let before = staged.iter().map(|(p, old, _)| (p.clone(), Some(old.as_bytes().to_vec()))).collect();
    let next = staged.iter().map(|(p, _, new)| (p.clone(), Some(new.as_bytes().to_vec()))).collect();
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
    if lines.first().is_some_and(|l| l.trim_start().starts_with("```")) && lines.last().is_some_and(|l| l.trim() == "```") && lines.len() >= 2 {
        lines.remove(0);
        lines.pop();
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
                    let anchor = if let Some(pos) = after_at.find("@@") {
                        after_at[pos + 2..].trim().to_string()
                    } else {
                        after_at.trim().to_string()
                    };
                    cur = Some(PatchHunk { anchor, lines: Vec::new(), eof: false });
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
                    cur = Some(PatchHunk { anchor: String::new(), lines: Vec::new(), eof: false });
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

fn find_hunk_position<F>(file_lines: &[String], needle: &[String], start_from: usize, eof: bool, eq: F) -> Result<Option<usize>, String>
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
    // Search forward from cursor/anchor first.
    if start_from <= last_valid {
        let mut hits: Vec<usize> = Vec::new();
        for i in start_from..=last_valid {
            if (0..needle.len()).all(|j| eq(&file_lines[i + j], &needle[j])) {
                hits.push(i);
            }
        }
        if hits.len() == 1 {
            return Ok(Some(hits[0]));
        }
        if hits.len() > 1 {
            // If cursor search found multiple hits and caller gave a strict forward cursor > 0, take first only if unambiguous globally? No — flag ambiguity!
            return Err(format!("hunk context matches {} places in the file — include more surrounding context lines.", hits.len()));
        }
    }
    // Fallback to searching from start of file if hunks were listed out of top-to-bottom order.
    if start_from > 0 {
        let mut hits: Vec<usize> = Vec::new();
        for i in 0..=last_valid {
            if (0..needle.len()).all(|j| eq(&file_lines[i + j], &needle[j])) {
                hits.push(i);
            }
        }
        if hits.len() == 1 {
            return Ok(Some(hits[0]));
        }
        if hits.len() > 1 {
            return Err(format!("hunk context matches {} places in the file — include more surrounding context lines.", hits.len()));
        }
    }
    Ok(None)
}

fn apply_patch_hunks(original: &str, hunks: &[PatchHunk], shown_path: &str) -> Result<String, String> {
    if hunks.is_empty() {
        return Ok(original.to_string());
    }
    let crlf = original.contains("\r\n");
    let text_n: Cow<'_, str> = if crlf { Cow::Owned(original.replace("\r\n", "\n")) } else { Cow::Borrowed(original) };
    let had_trailing_nl = text_n.ends_with('\n');
    let body = text_n.strip_suffix('\n').unwrap_or(&text_n);
    let mut file_lines: Vec<String> = if body.is_empty() && !had_trailing_nl {
        Vec::new()
    } else {
        body.split('\n').map(str::to_string).collect()
    };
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
                let current_text = file_lines.join("\n");
                let hint = closest_match_hint(&current_text, &hunk.anchor).unwrap_or_default();
                return Err(format!(
                    "{shown_path} (hunk #{}): patch anchor `{}` was not found in the file.{hint}",
                    h_idx + 1,
                    hunk.anchor
                ));
            }
            if old_lines.is_empty() && hits.len() > 1 {
                let lnos = hits.iter().take(6).map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ");
                return Err(format!(
                    "{shown_path} (hunk #{}): patch anchor `{}` matched {} places in the file (lines {lnos}) — include surrounding context lines or a more specific anchor.",
                    h_idx + 1,
                    hunk.anchor,
                    hits.len()
                ));
            }
            anchor_pos = Some(hits[0]);
            search_from = hits[0];
        }
        if old_lines.is_empty() {
            let insert_at = if hunk.eof {
                file_lines.len()
            } else if let Some(pos) = anchor_pos {
                pos + 1
            } else if file_lines.is_empty() {
                0
            } else {
                return Err(format!(
                    "{shown_path} (hunk #{}): pure insertion into a non-empty file requires surrounding context lines, a matching `@@ <anchor>`, or `*** End of File`.",
                    h_idx + 1
                ));
            };
            let added_len = new_lines.len();
            file_lines.splice(insert_at..insert_at, new_lines);
            cursor = insert_at + added_len;
            continue;
        }
        // Pass 1: exact line match
        let matched = match find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, |a, b| a == b) {
            Ok(Some(pos)) => Some((pos, false)),
            Ok(None) => {
                // Pass 2: trailing whitespace tolerant
                match find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, |a, b| a.trim_end() == b.trim_end()) {
                    Ok(Some(pos)) => Some((pos, false)),
                    Ok(None) => {
                        // Pass 3: full whitespace trimmed (only when at least one non-empty line exists)
                        if old_lines.iter().any(|l| !l.trim().is_empty()) {
                            match find_hunk_position(&file_lines, &old_lines, search_from, hunk.eof, |a, b| a.trim() == b.trim()) {
                                Ok(Some(pos)) => Some((pos, true)),
                                Ok(None) => None,
                                Err(e) => return Err(format!("{shown_path} (hunk #{}): {e}", h_idx + 1)),
                            }
                        } else {
                            None
                        }
                    }
                    Err(e) => return Err(format!("{shown_path} (hunk #{}): {e}", h_idx + 1)),
                }
            }
            Err(e) => return Err(format!("{shown_path} (hunk #{}): {e}", h_idx + 1)),
        };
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
            let file_indent = file_lines[pos..pos + old_lines.len()]
                .iter()
                .find(|l| !l.trim().is_empty())
                .map(|l| leading_ws(l).to_string())
                .unwrap_or_default();
            let old_s = old_lines.join("\n");
            let new_s = new_lines.join("\n");
            let adjusted = reindent_replacement(&old_s, &new_s, &file_indent);
            if new_lines.is_empty() {
                Vec::new()
            } else {
                adjusted.split('\n').map(str::to_string).collect()
            }
        } else {
            new_lines
        };
        let new_len = replacement.len();
        file_lines.splice(pos..pos + old_lines.len(), replacement);
        cursor = pos + new_len;
    }
    let mut out = file_lines.join("\n");
    if (had_trailing_nl || (!original.is_empty() && !out.is_empty())) && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(if crlf { out.replace('\n', "\r\n") } else { out })
}

struct StagedPatch {
    writes: Vec<(PathBuf, String)>,
    deletes: Vec<PathBuf>,
    all_paths: Vec<PathBuf>,
    summary: String,
    preview_diff: String,
    report_items: Vec<String>,
}

fn stage_apply_patch(args: &Value, cwd: &Path) -> Result<StagedPatch, String> {
    let raw = arg_str(args, "patch")?;
    let ops = parse_structured_patch(raw)?;
    let mut vfs: std::collections::HashMap<String, (PathBuf, Option<String>, Option<String>)> = std::collections::HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut preview_parts: Vec<String> = Vec::new();
    let mut report_items: Vec<String> = Vec::new();
    let (mut n_add, mut n_upd, mut n_mov, mut n_del) = (0usize, 0usize, 0usize, 0usize);

    let ensure_loaded = |vfs: &mut std::collections::HashMap<String, (PathBuf, Option<String>, Option<String>)>,
                         order: &mut Vec<String>,
                         p: &Path| -> Result<String, String> {
        let key = path_dedup_key(p);
        if !vfs.contains_key(&key) {
            let initial = match std::fs::metadata(p) {
                Ok(m) if m.is_dir() => return Err(format!("{} is a folder.", display_path(cwd, p))),
                Ok(_) => Some(read_text(p)?),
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
            (_, Some(content)) => writes.push((p, content)),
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
    let before = snapshot(apply_patch_paths(args, &ctx.cwd).0)?;
    let staged = stage_apply_patch(args, &ctx.cwd)?;
    let mut next=before.clone();
    for (p,content) in &staged.writes {next.insert(p.clone(),Some(content.as_bytes().to_vec()));}
    for p in &staged.deletes {next.insert(p.clone(),None);}
    commit(&before,&next)?;
    Ok(format!("Applied patch ({} operation{}): {}.", staged.report_items.len(), if staged.report_items.len() == 1 { "" } else { "s" }, staged.report_items.join(", ")))
}

/// Apply participant restrictions to each result before reading or disclosing it.
/// Checking just the directory passed to grep would miss rules on files beneath it.
type ReadFilter = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

pub(crate) async fn filtered_read(name: &str, args: &Value, ctx: &ToolContext, allowed: ReadFilter) -> ToolOutput {
    let (name, args, ctx) = (name.to_owned(), args.clone(), ctx.clone());
    let result = tokio::task::spawn_blocking(move || {
        let root = resolve(&ctx.cwd, arg_opt_str(&args, "path").unwrap_or("."));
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
                let mut text = String::new();
                std::fs::File::open(&root).and_then(|f| f.take(LIMIT + 1).read_to_string(&mut text))
                    .map_err(|_| "Could not read this file as text.")?;
                if text.len() as u64 > LIMIT || text.contains('\0') {
                    return Err("This file is too large or contains binary data.".into());
                }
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
    let p = resolve(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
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
    b.require_git(allowed.is_none()).hidden(false).filter_entry(move |e| {
        if allowed.as_ref().is_some_and(|accept| !accept(e.path())) {
            return false;
        }
        if e.depth() == 0 {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        !matches!(
            name.as_ref(),
            ".git" | "node_modules" | "target" | ".venv" | "__pycache__" | ".next" | ".nuxt" | ".turbo" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache"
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
    let root = resolve(&ctx.cwd, arg_opt_str(args, "path").unwrap_or("."));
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

fn grep_filtered(args: &Value, ctx: &ToolContext, allowed: Option<ReadFilter>) -> Result<String, String> {
    // Redact before adding "path:line:" prefixes, which would obscure assignment
    // patterns such as API_KEY=... from the usual tool-output guard.
    let scoped = allowed.is_some();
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
    // Fast-path single-file grep without spinning up a WalkBuilder threadpool, and match slash globs against display_path.
    if root.is_file() {
        if is_binary_ext(&root) {
            return Ok("No matches.".to_string());
        }
        let shown = display_path(&ctx.cwd, &root);
        if let Some(f) = &filter {
            let (set, has_slash) = f.as_ref();
            let fname = root.file_name().unwrap_or_default();
            if !(set.is_match(&shown) || (!*has_slash && set.is_match(fname))) {
                return Ok("No matches.".to_string());
            }
        }
        if std::fs::metadata(&root).map(|m| m.len() > 5_000_000).unwrap_or(false) {
            return Ok("No matches.".to_string());
        }
        let Ok(bytes) = std::fs::read(&root) else { return Ok("No matches.".to_string()) };
        if bytes.iter().take(8000).any(|b| *b == 0) {
            return Ok("No matches.".to_string());
        }
        if let Some(bre) = bytes_re.as_ref() {
            if !bre.is_match(&bytes) {
                return Ok("No matches.".to_string());
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let text = if scoped { std::borrow::Cow::Owned(crate::secrets::redact(&text).0) } else { text };
        if files_only {
            return Ok(if re.is_match(&text) { shown } else { "No matches.".to_string() });
        }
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
        if matched_idx.is_empty() {
            return Ok("No matches.".to_string());
        }
        let more_count = matched_idx.len() > max;
        matched_idx.truncate(max);
        let matched_set: std::collections::HashSet<usize> = matched_idx.iter().copied().collect();
        let mut out_lines = Vec::new();
        let mut total_chars = 0usize;
        let mut truncated = more_count;
        let mut emitted_until: Option<usize> = None;
        for &mi in &matched_idx {
            let lo = mi.saturating_sub(context_lines);
            let hi = (mi + context_lines).min(all_lines.len().saturating_sub(1));
            let start = match emitted_until {
                Some(prev) if lo <= prev + 1 => prev + 1,
                _ => {
                    if emitted_until.is_some() {
                        out_lines.push("--".to_string());
                    }
                    lo
                }
            };
            for idx in start..=hi {
                let sep = if matched_set.contains(&idx) { ':' } else { '-' };
                let row = format!("{shown}:{}{sep} {}", idx + 1, clip(all_lines[idx].trim_end(), 300));
                if !out_lines.is_empty() && total_chars + row.len() > MAX_GREP_CHARS {
                    truncated = true;
                    break;
                }
                total_chars += row.len() + 1;
                out_lines.push(row);
            }
            if truncated {
                break;
            }
            emitted_until = Some(hi);
        }
        let mut text_out = out_lines.join("\n");
        if truncated {
            text_out.push_str(&format!("\n... (showing first {} matches; narrow the pattern or path)", matched_idx.len()));
        }
        return Ok(text_out);
    }
    // (output lines, total chars, actual match count, truncated)
    let state = Arc::new(Mutex::new((Vec::<String>::new(), 0usize, 0usize, false)));
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cwd = ctx.cwd.clone();
    let cancel = ctx.cancel.clone();
    walk_builder(&root, allowed).build_parallel().run(|| {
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
            let text = if scoped { std::borrow::Cow::Owned(crate::secrets::redact(&text).0) } else { text };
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
                if guard.2 >= max {
                    guard.3 = true;
                    stop.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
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
        End::TimedOut => Err(format!("The command was stopped after {} seconds without finishing.\n{text}", timeout.as_secs()).trim_end().to_string()),
        End::Done(Err(e)) => Err(format!("The command could not be run: {e}")),
        End::Done(Ok(status)) if status.success() => Ok(if text.is_empty() { SHELL_NO_OUTPUT.to_string() } else { text }),
        End::Done(Ok(status)) => Err(format!("Exit code {}.\n{text}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())).trim_end().to_string()),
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

async fn web_fetch(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let url = arg_str(args, "url")?;
    let page = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("Stopped.".to_string()),
        r = ctx.api.fetch_page(url, 20_000) => r.map_err(|e| e.to_string())?,
    };
    // Collapse excess blank lines and bound client-side payload so verbose pages stay token-lean.
    let mut compact = String::with_capacity(page.text.len().min(24_000));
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
    let body = clip_middle(compact.trim(), 24_000);
    Ok(format!("{}\n{}\n\n{}{}", page.title, page.url, body, if page.truncated { "\n\n(the page is longer; this is the first part)" } else { "" }))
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

fn path_priority(rel: &str) -> u8 {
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
    imports: String,
    error: Option<&'static str>
}

// Cache syntax only, keyed by extension and bytes. Never reuse a previous path's access.
fn outline(path: &Path) -> Arc<Outline> {
    use sha2::{Digest, Sha256};
    type Cache = std::collections::HashMap<[u8; 32], Arc<Outline>>;
    static INDEX: OnceLock<Mutex<Cache>> = OnceLock::new();
    let missing = |why| Arc::new(Outline { error: Some(why), ..Default::default() });
    if path.metadata().is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
        return missing("over 2 MiB outline limit");
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return missing("unreadable text");
    };
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
    let key: [u8; 32] = Sha256::new().chain_update(&ext).chain_update([0]).chain_update(&text).finalize().into();
    let cache = INDEX.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return v.clone();
    }
    let result = Arc::new(Outline {
        symbols: crate::lsp::extract_symbols_from_text(&ext, &text),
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
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(key, result.clone());
    result
}

fn repo_map_in(cwd: &Path, args: &Value, cancel: &CancellationToken, allowed: Option<ReadFilter>) -> Result<String, String> {
    let root = resolve(cwd, arg_opt_str(args, "path").unwrap_or("."));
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
    let mut all_files: Vec<(u8, String, PathBuf)> = Vec::new();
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
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "zig" | "ex" | "exs" | "dart"
        );
        if is_src {
            if entry.metadata().is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
                size_skips += 1;
            }
            all_files.push((path_priority(&rel), rel, entry.path().to_path_buf()));
        }
    }

    manifests.sort();
    let query = arg_opt_str(args, "query").unwrap_or("").trim().to_ascii_lowercase();
    let edited = args["edited"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    if !query.is_empty() || !edited.is_empty() {
        let mut remaining = 64 * 1024 * 1024u64;
        for (rank, rel, path) in &mut all_files {
            if cancel.is_cancelled() {
                return Err("Stopped.".into());
            }
            let size = path.metadata().map(|m| m.len()).unwrap_or_default();
            let idx = if size <= remaining && size <= 2 * 1024 * 1024 {
                remaining -= size;
                outline(path)
            } else {
                Arc::default()
            };
            let weight = if !query.is_empty() && idx.symbols.iter().any(|s| s.name.eq_ignore_ascii_case(&query)) {
                0
            } else if edited.contains(&rel.as_str()) {
                1
            } else if !query.is_empty() && rel.to_ascii_lowercase().contains(&query) {
                2
            } else if (!query.is_empty() && idx.imports.contains(&query))
                || edited.iter().any(|p| Path::new(p).file_stem().and_then(|s| s.to_str()).is_some_and(|s| idx.imports.contains(&s.to_ascii_lowercase())))
            {
                3
            } else {
                4
            };
            *rank = weight * 32 + (*rank).min(31);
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
    (&root,&query,&edited,&all_files).hash(&mut hash);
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
    let mut emitted = 0;
    let mut reason = "row limit";
    for (_, rel, path) in all_files.iter().skip(start).take(max_files) {
        let idx = outline(path);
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
