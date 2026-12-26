//! Workspace intelligence for the desktop window: live git status & diffs, fast cached project
//! file search (for `@` mentions and the Files tab), sandboxed file preview, and full-text search
//! across saved conversations. Every file operation enforces strict containment inside the active
//! project root so a crafted path can never escape the workspace.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FILE_INDEX_TTL: Duration = Duration::from_secs(12);
const MAX_INDEX_FILES: usize = 12_000;
const MAX_PREVIEW_BYTES: usize = 160 * 1024;
const MAX_DIFF_BYTES: usize = 260 * 1024;
const MAX_UNTRACKED_SCAN_BYTES: u64 = 4 * 1024 * 1024;

struct IndexEntry {
    at: Instant,
    /// `(original_path, lowercased_path)` shared via Arc to avoid cloning 12k strings on every keystroke.
    files: Arc<Vec<(String, String)>>,
}

static FILE_INDEX: LazyLock<Mutex<HashMap<PathBuf, IndexEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static UNTRACKED_LINES_CACHE: LazyLock<Mutex<HashMap<PathBuf, (SystemTime, u64, u64)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Reads at most `max_bytes + 1` bytes from `path` so huge binaries/logs are never pulled into RAM.
fn read_bounded(path: &Path, max_bytes: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let f = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    f.take((max_bytes as u64).saturating_add(1)).read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn git_cmd(cwd: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).arg("-c").arg("core.quotepath=false").args(args).env("GIT_OPTIONAL_LOCKS", "0").stdin(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.output().ok()
}

fn git_write_cmd(cwd: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).arg("-c").arg("core.quotepath=false").args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.output().ok()
}

fn clean_rel_path(rel: &str) -> Result<String, String> {
    let clean = rel.trim().replace('\\', "/");
    if clean.is_empty() || clean.contains("..") || Path::new(&clean).is_absolute() {
        return Err("Invalid file path.".to_string());
    }
    Ok(clean)
}

fn has_head_commit(cwd: &Path) -> bool {
    git_cmd(cwd, &["rev-parse", "--verify", "HEAD"]).is_some_and(|o| o.status.success())
}

/// Resolves `rel` strictly inside `cwd`, rejecting `..` escapes, symlinks pointing outside `cwd`,
/// and absolute paths outside `cwd`.
pub fn resolve_inside(cwd: &Path, rel: &str) -> Result<(PathBuf, String), String> {
    let trimmed = rel.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err("No file path given.".to_string());
    }
    let root = std::fs::canonicalize(cwd).map_err(|_| "The project folder could not be read.".to_string())?;
    let candidate = if Path::new(&trimmed).is_absolute() { PathBuf::from(&trimmed) } else { root.join(&trimmed) };
    let canonical = std::fs::canonicalize(&candidate).map_err(|_| format!("File not found: {trimmed}"))?;
    if !canonical.starts_with(&root) {
        return Err("That path is outside the active project folder.".to_string());
    }
    let display = canonical.strip_prefix(&root).unwrap_or(&canonical).to_string_lossy().replace('\\', "/");
    Ok((canonical, display))
}

/// Folders that only ever hold build output or caches. Their untracked files are left out of the
/// Changes list (and out of "Stage all") even when the project has no .gitignore for them: running
/// the tests of a Python project otherwise fills the list with `__pycache__/*.pyc`.
const GENERATED_DIRS: [&str; 9] = ["__pycache__", "node_modules", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".next", ".nuxt", ".turbo", ".venv"];
/// Extensions of compiled files that are build output wherever they are.
const GENERATED_EXTS: [&str; 2] = ["pyc", "pyo"];

/// Whether an untracked path (relative, `/`-separated) is build output by `GENERATED_DIRS` / `GENERATED_EXTS`.
/// Changes to tracked files are always listed, wherever they are.
fn is_generated_untracked(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    // The last part counts as a folder too: git may list an untracked folder as a whole ("node_modules/").
    if path.split('/').any(|part| GENERATED_DIRS.contains(&part)) {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, ext)| GENERATED_EXTS.iter().any(|g| ext.eq_ignore_ascii_case(g)))
}

/// Current git branch, ahead/behind counts, and working-tree changed files with +/- line stats.
pub fn git_info(cwd: &Path) -> Value {
    let Some(out) = git_cmd(cwd, &["status", "--porcelain=v1", "-b", "-uall"]) else {
        return json!({ "is_repo": false, "branch": null, "ahead": 0, "behind": 0, "added": 0, "removed": 0, "files": [] });
    };
    if !out.status.success() {
        return json!({ "is_repo": false, "branch": null, "ahead": 0, "behind": 0, "added": 0, "removed": 0, "files": [] });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut branch = String::new();
    let mut ahead: u32 = 0;
    let mut behind: u32 = 0;
    let mut entries: Vec<(String, String, bool, bool)> = Vec::new();
    let mut has_unstaged = false;
    let mut has_staged = false;

    for line in text.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            // Examples: "main...origin/main [ahead 2, behind 1]", "No commits yet on main", "HEAD (no branch)"
            if let Some(rest) = head.strip_prefix("No commits yet on ") {
                branch = rest.split_whitespace().next().unwrap_or("main").to_string();
            } else {
                let b = head.split("...").next().unwrap_or(head).split(' ').next().unwrap_or(head);
                branch = b.to_string();
            }
            if let Some(bracket) = head.split('[').nth(1).and_then(|s| s.split(']').next()) {
                for part in bracket.split(',') {
                    let p = part.trim();
                    if let Some(n) = p.strip_prefix("ahead ") {
                        ahead = n.trim().parse().unwrap_or(0);
                    } else if let Some(n) = p.strip_prefix("behind ") {
                        behind = n.trim().parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        let x = line.as_bytes()[0] as char;
        let y = line.as_bytes()[1] as char;
        let raw_path = line[3..].trim();
        // Renamed entries look like "old -> new".
        let path = raw_path.rsplit(" -> ").next().unwrap_or(raw_path).trim_matches('"').replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        if x == '?' && y == '?' && is_generated_untracked(&path) {
            continue;
        }
        let status = if x == '?' && y == '?' {
            "U"
        } else if x == 'A' || y == 'A' {
            "A"
        } else if x == 'D' || y == 'D' {
            "D"
        } else if x == 'R' || y == 'R' {
            "R"
        } else {
            "M"
        };
        let staged = x != ' ' && x != '?';
        let unstaged = (y != ' ' && y != '?') || (x == '?' && y == '?');
        if staged {
            has_staged = true;
        }
        if y != ' ' && y != '?' {
            has_unstaged = true;
        }
        entries.push((path, status.to_string(), staged, unstaged));
    }

    // Collect +/- counts in parallel when both staged and unstaged changes exist (halving git spawn latency on Windows).
    let parse_numstat = |args: &[&str]| -> HashMap<String, (u64, u64)> {
        let mut map: HashMap<String, (u64, u64)> = HashMap::new();
        if let Some(o) = git_cmd(cwd, args) {
            if o.status.success() {
                for line in String::from_utf8_lossy(&o.stdout).lines() {
                    let mut parts = line.split('\t');
                    let (Some(a), Some(d), Some(p)) = (parts.next(), parts.next(), parts.next()) else { continue };
                    let added = a.parse::<u64>().unwrap_or(0);
                    let removed = d.parse::<u64>().unwrap_or(0);
                    let key = p.trim_matches('"').replace('\\', "/");
                    let entry = map.entry(key).or_insert((0, 0));
                    entry.0 += added;
                    entry.1 += removed;
                }
            }
        }
        map
    };
    let (unstaged_stats, staged_stats) = if has_unstaged && has_staged {
        std::thread::scope(|s| {
            let h1 = s.spawn(|| parse_numstat(&["diff", "--numstat"]));
            let h2 = s.spawn(|| parse_numstat(&["diff", "--cached", "--numstat"]));
            (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
        })
    } else {
        (
            if has_unstaged { parse_numstat(&["diff", "--numstat"]) } else { HashMap::new() },
            if has_staged { parse_numstat(&["diff", "--cached", "--numstat"]) } else { HashMap::new() },
        )
    };

    let root = std::fs::canonicalize(cwd).ok();
    let mut scanned_untracked_bytes = 0u64;
    let mut total_added = 0u64;
    let mut total_removed = 0u64;
    let mut staged_count = 0usize;
    let mut unstaged_count = 0usize;
    let files: Vec<Value> = entries
        .into_iter()
        .take(300)
        .map(|(path, status, staged, unstaged)| {
            if staged {
                staged_count += 1;
            }
            if unstaged {
                unstaged_count += 1;
            }
            let (sa, sr) = staged_stats.get(&path).copied().unwrap_or((0, 0));
            let (mut ua, ur) = unstaged_stats.get(&path).copied().unwrap_or((0, 0));
            // For untracked text files, count lines cheaply with mtime+len cache and a per-call byte cap.
            if status == "U" && ua == 0 {
                if let Some(ref root_dir) = root {
                    if !path.contains("..") && !Path::new(&path).is_absolute() {
                        let candidate = root_dir.join(&path);
                        if let Ok(meta) = std::fs::metadata(&candidate) {
                            let len = meta.len();
                            if meta.is_file() && len <= 256 * 1024 {
                                let mtime = meta.modified().ok();
                                let cached = mtime.and_then(|mt| {
                                    UNTRACKED_LINES_CACHE.lock().ok().and_then(|c| {
                                        c.get(&candidate).and_then(|(cmt, clen, lines)| if *cmt == mt && *clen == len { Some(*lines) } else { None })
                                    })
                                });
                                if let Some(lines) = cached {
                                    ua = lines;
                                } else if scanned_untracked_bytes.saturating_add(len) <= MAX_UNTRACKED_SCAN_BYTES {
                                    if let Ok(canon) = std::fs::canonicalize(&candidate) {
                                        if canon.starts_with(root_dir) {
                                            scanned_untracked_bytes = scanned_untracked_bytes.saturating_add(len);
                                            if let Ok(bytes) = std::fs::read(&canon) {
                                                let lines = if bytes.iter().take(4096).any(|&b| b == 0) {
                                                    0
                                                } else {
                                                    bytes.iter().filter(|&&b| b == b'\n').count() as u64 + if bytes.is_empty() || bytes.last() == Some(&b'\n') { 0 } else { 1 }
                                                };
                                                ua = lines;
                                                if let Some(mt) = mtime {
                                                    if let Ok(mut c) = UNTRACKED_LINES_CACHE.lock() {
                                                        if c.len() > 512 {
                                                            c.clear();
                                                        }
                                                        c.insert(candidate, (mt, len, lines));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let a = sa + ua;
            let r = sr + ur;
            total_added += a;
            total_removed += r;
            json!({
                "path": path,
                "status": status,
                "staged": staged,
                "unstaged": unstaged,
                "added": a,
                "removed": r,
                "staged_added": sa,
                "staged_removed": sr,
                "unstaged_added": ua,
                "unstaged_removed": ur,
            })
        })
        .collect();

    json!({
        "is_repo": true,
        "branch": if branch.is_empty() { Value::Null } else { json!(branch) },
        "ahead": ahead,
        "behind": behind,
        "added": total_added,
        "removed": total_removed,
        "staged_count": staged_count,
        "unstaged_count": unstaged_count,
        "files": files,
    })
}

/// Unified diff for one file (or the whole working tree when `path` is None/empty).
/// `scope` may be `"all"` (default, diff against HEAD), `"staged"` (`--cached`), or `"unstaged"`.
pub fn git_diff(cwd: &Path, path: Option<&str>, scope: Option<&str>) -> Value {
    let scope_norm = match scope.map(str::trim) {
        Some("staged") => "staged",
        Some("unstaged") => "unstaged",
        _ => "all",
    };
    let rel = path.map(str::trim).filter(|s| !s.is_empty()).map(|s| s.replace('\\', "/"));
    if let Some(ref p) = rel {
        if p.contains("..") || Path::new(p).is_absolute() {
            return json!({ "path": p, "scope": scope_norm, "diff": "", "error": "Invalid path." });
        }
        // Check whether file is untracked; if so synthesize a unified add diff (except when asking strictly for staged).
        if scope_norm != "staged" {
            if let Some(st) = git_cmd(cwd, &["status", "--porcelain=v1", "--", p]) {
                let line = String::from_utf8_lossy(&st.stdout);
                if line.starts_with("??") {
                    if let Ok((canon, clean)) = resolve_inside(cwd, p) {
                        return match read_bounded(&canon, MAX_PREVIEW_BYTES) {
                            Ok((bytes, truncated)) => {
                                if bytes.iter().take(4096).any(|&b| b == 0) {
                                    json!({ "path": clean, "scope": scope_norm, "diff": "", "binary": true })
                                } else {
                                    let text = String::from_utf8_lossy(&bytes);
                                    let lines: Vec<&str> = text.lines().collect();
                                    let mut out = format!("--- /dev/null\n+++ b/{clean}\n@@ -0,0 +1,{} @@\n", lines.len());
                                    for l in lines {
                                        out.push('+');
                                        out.push_str(l);
                                        out.push('\n');
                                    }
                                    json!({ "path": clean, "scope": scope_norm, "diff": out, "untracked": true, "truncated": truncated })
                                }
                            }
                            Err(e) => json!({ "path": clean, "scope": scope_norm, "diff": "", "error": e.to_string() }),
                        };
                    }
                }
            }
        }
    }

    let out = match scope_norm {
        "staged" => {
            let mut args = vec!["diff", "--cached", "--no-color", "-U3", "--"];
            if let Some(ref p) = rel {
                args.push(p.as_str());
            }
            git_cmd(cwd, &args)
        }
        "unstaged" => {
            let mut args = vec!["diff", "--no-color", "-U3", "--"];
            if let Some(ref p) = rel {
                args.push(p.as_str());
            }
            git_cmd(cwd, &args)
        }
        _ => {
            let mut args = vec!["diff", "--no-color", "-U3", "HEAD", "--"];
            if let Some(ref p) = rel {
                args.push(p.as_str());
            }
            git_cmd(cwd, &args).filter(|o| o.status.success()).or_else(|| {
                // Fallback for repos with no HEAD commit yet: show staged first if present, else unstaged.
                let mut cached = vec!["diff", "--cached", "--no-color", "-U3", "--"];
                if let Some(ref p) = rel {
                    cached.push(p.as_str());
                }
                git_cmd(cwd, &cached).filter(|o| o.status.success() && !o.stdout.is_empty()).or_else(|| {
                    let mut fallback = vec!["diff", "--no-color", "-U3", "--"];
                    if let Some(ref p) = rel {
                        fallback.push(p.as_str());
                    }
                    git_cmd(cwd, &fallback)
                })
            })
        }
    };
    let Some(o) = out else {
        return json!({ "path": rel, "scope": scope_norm, "diff": "", "error": "git is not available." });
    };
    let raw = String::from_utf8_lossy(&o.stdout);
    let truncated = raw.len() > MAX_DIFF_BYTES;
    let diff = if truncated {
        let mut end = MAX_DIFF_BYTES;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw[..end].to_string()
    } else {
        raw.into_owned()
    };
    json!({ "path": rel, "scope": scope_norm, "diff": diff, "truncated": truncated })
}

/// Stages one file (or all working-tree changes when `rel` is None/empty).
pub fn git_stage(cwd: &Path, rel: Option<&str>) -> Result<String, String> {
    let target = rel.map(str::trim).filter(|s| !s.is_empty());
    let (out, msg) = if let Some(p) = target {
        let clean = clean_rel_path(p)?;
        let out = git_write_cmd(cwd, &["add", "--", &clean]).ok_or("git is not available.")?;
        (out, format!("Staged {clean}."))
    } else {
        // Stage what the Changes list shows: every change to a tracked file, then the untracked files
        // of the whole repository except build output (`is_generated_untracked`).
        let tracked = git_write_cmd(cwd, &["add", "-u", "--", ":/"]).ok_or("git is not available.")?;
        let out = if tracked.status.success() {
            let mut args: Vec<String> = ["add", "-A", "--", ":/"].iter().map(|s| s.to_string()).collect();
            args.extend(GENERATED_DIRS.iter().map(|d| format!(":(top,exclude,glob)**/{d}/**")));
            args.extend(GENERATED_EXTS.iter().map(|e| format!(":(top,exclude,glob,icase)**/*.{e}")));
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            git_write_cmd(cwd, &refs).ok_or("git is not available.")?
        } else {
            tracked
        };
        (out, "Staged all changes.".to_string())
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "Could not stage changes.".to_string() } else { err });
    }
    invalidate_index(cwd);
    Ok(msg)
}

/// Unstages one file (or all staged changes when `rel` is None/empty), including on repos with no commits yet.
pub fn git_unstage(cwd: &Path, rel: Option<&str>) -> Result<String, String> {
    let target = rel.map(str::trim).filter(|s| !s.is_empty());
    let has_head = has_head_commit(cwd);
    let (out, msg) = if let Some(p) = target {
        let clean = clean_rel_path(p)?;
        let out = if has_head {
            git_write_cmd(cwd, &["reset", "HEAD", "--", &clean])
        } else {
            git_write_cmd(cwd, &["rm", "--cached", "--", &clean])
        }
        .ok_or("git is not available.")?;
        (out, format!("Unstaged {clean}."))
    } else {
        let out = if has_head {
            git_write_cmd(cwd, &["reset", "HEAD"])
        } else {
            git_write_cmd(cwd, &["rm", "--cached", "-r", "."])
        }
        .ok_or("git is not available.")?;
        (out, "Unstaged all changes.".to_string())
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "Could not unstage changes.".to_string() } else { err });
    }
    invalidate_index(cwd);
    Ok(msg)
}

/// Discards uncommitted changes to a single tracked file inside `cwd` (or unstages a newly added file not yet in HEAD).
pub fn git_revert_file(cwd: &Path, rel: &str) -> Result<String, String> {
    let clean = clean_rel_path(rel)?;
    let st = git_cmd(cwd, &["status", "--porcelain=v1", "--", &clean]).ok_or("git is not available.")?;
    let status_out = String::from_utf8_lossy(&st.stdout);
    if status_out.starts_with("??") {
        return Err("That file is untracked — use Discard untracked if you want to delete it.".to_string());
    }
    // Check whether this path exists in HEAD; newly staged `"A"` files cannot be checked out from HEAD.
    let in_head = has_head_commit(cwd)
        && git_cmd(cwd, &["cat-file", "-e", &format!("HEAD:{clean}")]).is_some_and(|o| o.status.success());
    if !in_head {
        let out = if has_head_commit(cwd) {
            git_write_cmd(cwd, &["reset", "HEAD", "--", &clean])
        } else {
            git_write_cmd(cwd, &["rm", "--cached", "--", &clean])
        }
        .ok_or("git is not available.")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() { format!("Could not unstage {clean}.") } else { err });
        }
        invalidate_index(cwd);
        return Ok(format!("Unstaged new file {clean} (not in HEAD yet)."));
    }
    let out = git_write_cmd(cwd, &["checkout", "HEAD", "--", &clean]).ok_or("git is not available.")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("Could not revert {clean}.") } else { err });
    }
    invalidate_index(cwd);
    Ok(format!("Reverted changes to {clean}."))
}

/// Deletes a single untracked file strictly inside `cwd` after verifying git reports it as untracked (`??`).
pub fn git_discard_untracked(cwd: &Path, rel: &str) -> Result<String, String> {
    let clean = clean_rel_path(rel)?;
    let (canon, display) = resolve_inside(cwd, &clean)?;
    let st = git_cmd(cwd, &["status", "--porcelain=v1", "--", &display]).ok_or("git is not available.")?;
    let status_out = String::from_utf8_lossy(&st.stdout);
    if !status_out.starts_with("??") {
        return Err("Only untracked files can be discarded with this action.".to_string());
    }
    let meta = std::fs::symlink_metadata(&canon).map_err(|e| format!("Could not inspect {display}: {e}"))?;
    if !meta.is_file() {
        return Err("Refused to delete a folder.".to_string());
    }
    std::fs::remove_file(&canon).map_err(|e| format!("Could not delete {display}: {e}"))?;
    invalidate_index(cwd);
    Ok(format!("Deleted untracked file {display}."))
}

/// Commits currently staged changes with `message`.
pub fn git_commit(cwd: &Path, message: &str) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("Enter a commit message first.".to_string());
    }
    // Check whether anything is staged before spawning commit.
    if let Some(check) = git_cmd(cwd, &["diff", "--cached", "--quiet"]) {
        if check.status.success() {
            return Err("Nothing is staged yet. Stage at least one file before committing.".to_string());
        }
    }
    let out = git_write_cmd(cwd, &["commit", "-m", msg]).ok_or("git is not available.")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(if !err.is_empty() { err } else if !stdout.is_empty() { stdout } else { "Commit failed.".to_string() });
    }
    invalidate_index(cwd);
    let summary = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Committed staged changes.")
        .to_string();
    Ok(summary)
}

pub fn invalidate_index(cwd: &Path) {
    if let Ok(mut map) = FILE_INDEX.lock() {
        map.remove(cwd);
    }
}

fn project_file_list(cwd: &Path) -> Arc<Vec<(String, String)>> {
    if let Ok(map) = FILE_INDEX.lock() {
        if let Some(e) = map.get(cwd) {
            if e.at.elapsed() < FILE_INDEX_TTL {
                return Arc::clone(&e.files);
            }
        }
    }
    let mut files: Vec<(String, String)> = Vec::with_capacity(512);
    let walker = ignore::WalkBuilder::new(cwd)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_some_and(|ft| ft.is_dir()) && matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".next" | "dist" | "__pycache__" | ".venv"))
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(cwd) {
            let p = rel.to_string_lossy().replace('\\', "/");
            let lower = p.to_lowercase();
            files.push((p, lower));
            if files.len() >= MAX_INDEX_FILES {
                break;
            }
        }
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let shared = Arc::new(files);
    if let Ok(mut map) = FILE_INDEX.lock() {
        if map.len() > 8 {
            map.clear();
        }
        map.insert(cwd.to_path_buf(), IndexEntry { at: Instant::now(), files: Arc::clone(&shared) });
    }
    shared
}

/// Fuzzy score for pre-lowercased `q` against pre-lowercased `p` (zero heap allocations).
fn fuzzy_score_lower(q: &str, p: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let name = p.rsplit('/').next().unwrap_or(p);
    if name == q {
        return Some(10_000);
    }
    if name.starts_with(q) {
        return Some(5_000 - (name.len() as i32));
    }
    if let Some(pos) = name.find(q) {
        return Some(3_000 - (pos as i32) * 10 - (p.len() as i32));
    }
    if let Some(pos) = p.find(q) {
        return Some(1_500 - (pos as i32) * 4 - (p.len() as i32));
    }
    // Subsequence match with boundary bonus.
    let mut qi = q.chars().peekable();
    let mut score = 0i32;
    let mut prev_match = false;
    let mut prev_sep = true;
    for ch in p.chars() {
        if qi.peek() == Some(&ch) {
            qi.next();
            score += if prev_sep { 24 } else if prev_match { 14 } else { 4 };
            prev_match = true;
        } else {
            prev_match = false;
        }
        prev_sep = matches!(ch, '/' | '\\' | '_' | '-' | '.');
    }
    if qi.peek().is_none() {
        Some(score - (p.len() as i32))
    } else {
        None
    }
}

/// Fuzzy score for `query` against `path` (higher is better, None = no match).
#[cfg(test)]
pub fn fuzzy_score(query: &str, path: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let p = path.to_lowercase();
    fuzzy_score_lower(&q, &p)
}

/// Fast fuzzy project file lookup for `@` mention autocomplete and the Files inspector tab.
pub fn files_search(cwd: &Path, query: &str, limit: usize) -> Value {
    let limit = limit.clamp(1, 200);
    let all = project_file_list(cwd);
    let total = all.len();
    let q = query.trim();
    let mut scored: Vec<(i32, &str)> = if q.is_empty() {
        all.iter().take(limit).map(|(p, _)| (0, p.as_str())).collect()
    } else {
        let q_lower = q.to_lowercase();
        let mut hits: Vec<(i32, &str)> = all
            .iter()
            .filter_map(|(p, lower)| fuzzy_score_lower(&q_lower, lower).map(|s| (s, p.as_str())))
            .collect();
        let cmp = |a: &(i32, &str), b: &(i32, &str)| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1));
        if hits.len() > limit {
            hits.select_nth_unstable_by(limit, cmp);
            hits.truncate(limit);
        }
        hits.sort_unstable_by(cmp);
        hits
    };
    let items: Vec<Value> = scored
        .drain(..)
        .map(|(_, p)| {
            let (dir, name) = match p.rsplit_once('/') {
                Some((d, n)) => (d, n),
                None => ("", p),
            };
            json!({ "path": p, "name": name, "dir": dir })
        })
        .collect();
    json!({ "query": q, "total": total, "files": items })
}

/// Safe read-only preview of a text file inside the project folder.
#[allow(dead_code)]
pub fn file_read(cwd: &Path, rel: &str) -> Value {
    file_read_at(cwd, rel, None)
}

/// Safe read-only preview of a text file inside `cwd`, with streaming windowed reads around
/// `target_line` when a file exceeds `MAX_PREVIEW_BYTES` (so `src/tui/mod.rs:5124` lands on line 5124).
pub fn file_read_at(cwd: &Path, rel: &str, target_line: Option<usize>) -> Value {
    let (canon, display) = match resolve_inside(cwd, rel) {
        Ok(ok) => ok,
        Err(e) => return json!({ "path": rel, "error": e }),
    };
    let meta = match std::fs::metadata(&canon) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return json!({ "path": display, "error": "That is a folder, not a file." }),
        Err(e) => return json!({ "path": display, "error": e.to_string() }),
    };
    let size = meta.len();
    let ext = canon.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let target = target_line.filter(|&l| l > 0);

    // Fast path for normal files or reads starting at line 1.
    if size <= MAX_PREVIEW_BYTES as u64 || target.is_none() || target == Some(1) {
        let (bytes, truncated) = match read_bounded(&canon, MAX_PREVIEW_BYTES) {
            Ok(b) => b,
            Err(e) => return json!({ "path": display, "error": e.to_string() }),
        };
        if bytes.iter().take(4096).any(|&b| b == 0) {
            return json!({ "path": display, "binary": true, "size": size });
        }
        let content = String::from_utf8_lossy(&bytes).into_owned();
        let lines = content.lines().count();
        let mut out = json!({
            "path": display,
            "ext": ext,
            "content": content,
            "lines": lines,
            "start_line": 1,
            "total_lines": if truncated { Value::Null } else { json!(lines) },
            "size": size,
            "truncated": truncated,
            "windowed": false,
        });
        if let Some(l) = target {
            out["line"] = json!(l);
        }
        return out;
    }

    // Large file with explicit target line: sniff binary header first, then stream a 600-line window centered on `target`.
    let target_l = target.unwrap();
    let (head, _) = match read_bounded(&canon, 4096) {
        Ok(b) => b,
        Err(e) => return json!({ "path": display, "error": e.to_string() }),
    };
    if head.contains(&0) {
        return json!({ "path": display, "binary": true, "size": size });
    }

    let read_window = |win_start: usize, win_max_lines: usize, count_tail: bool| -> std::io::Result<(String, usize, usize, Option<usize>)> {
        let f = std::fs::File::open(&canon)?;
        let mut reader = BufReader::with_capacity(64 * 1024, f);
        let mut buf = Vec::with_capacity(256);
        let mut line_no = 0usize;
        let mut out = String::new();
        let mut collected = 0usize;
        let win_end = win_start.saturating_add(win_max_lines).saturating_sub(1);
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf)?;
            if n == 0 {
                break;
            }
            line_no += 1;
            if line_no >= win_start && line_no <= win_end {
                let s = String::from_utf8_lossy(&buf);
                if out.len() + s.len() > MAX_PREVIEW_BYTES {
                    if out.is_empty() {
                        // Single huge minified line: clip safely at char boundary.
                        let mut end = MAX_PREVIEW_BYTES.min(s.len());
                        while end > 0 && !s.is_char_boundary(end) {
                            end -= 1;
                        }
                        out.push_str(&s[..end]);
                        collected += 1;
                    }
                    if !count_tail {
                        return Ok((out, win_start, collected, None));
                    }
                } else {
                    out.push_str(&s);
                    collected += 1;
                }
            } else if line_no > win_end && !count_tail {
                return Ok((out, win_start, collected, None));
            }
        }
        Ok((out, win_start, collected, Some(line_no)))
    };

    let count_tail = size <= 24 * 1024 * 1024;
    let win_start = target_l.saturating_sub(250).max(1);
    let (mut content, mut actual_start, mut collected, total_lines) = match read_window(win_start, 600, count_tail) {
        Ok(r) => r,
        Err(e) => return json!({ "path": display, "error": e.to_string() }),
    };
    // If the requested line was past EOF, fall back cleanly to the tail of the file.
    if collected == 0 {
        if let Some(total) = total_lines {
            if total > 0 {
                let fallback_start = total.saturating_sub(240).max(1);
                if let Ok((c2, s2, n2, _)) = read_window(fallback_start, 260, false) {
                    content = c2;
                    actual_start = s2;
                    collected = n2;
                }
            }
        }
    }
    json!({
        "path": display,
        "ext": ext,
        "content": content,
        "lines": collected,
        "start_line": actual_start,
        "total_lines": total_lines,
        "size": size,
        "truncated": true,
        "windowed": actual_start > 1,
        "line": target_l,
    })
}

/// Opens a file strictly inside `cwd` using the OS default application / editor.
pub fn open_in_os(cwd: &Path, rel: &str) -> Result<String, String> {
    let (canon, display) = resolve_inside(cwd, rel)?;
    open::that(&canon).map_err(|e| format!("Could not open {display}: {e}"))?;
    Ok(format!("Opened {display}"))
}

/// Instant indexed BM25+ full-text search across saved conversations (titles, folders, files,
/// summaries, and archived message history), with cancellation token so superseded sidebar
/// keystrokes abort immediately.
pub fn search_sessions_cancellable(query: &str, limit: usize, cancel: Option<(&AtomicU64, u64)>) -> Value {
    let q = query.trim();
    if q.is_empty() {
        return json!({ "query": "", "hits": [] });
    }
    if let Some((counter, seq)) = cancel {
        if counter.load(Ordering::Relaxed) != seq {
            return json!({ "query": q, "hits": [], "cancelled": true });
        }
    }
    let limit = limit.clamp(1, 40);
    let parsed = crate::history::parse_session_query(q, None, limit, None);
    let sessions_root = crate::history::sessions_dir();
    let bm25_hits = crate::history::search_until_cancelled(&sessions_root, &parsed, || {
        cancel.is_some_and(|(counter, seq)| counter.load(Ordering::Relaxed) != seq)
    });
    if let Some((counter, seq)) = cancel {
        if counter.load(Ordering::Relaxed) != seq {
            return json!({ "query": q, "hits": [], "cancelled": true });
        }
    }
    let hits: Vec<Value> = bm25_hits
        .into_iter()
        .map(|h| {
            json!({
                "id": h.id,
                "title": h.title,
                "cwd": h.cwd,
                "updated": h.updated,
                "score": h.score,
                "snippet": h.snippets.first().cloned(),
                "snippets": h.snippets,
            })
        })
        .collect();
    json!({ "query": q, "hits": hits })
}

/// Full-text search across saved conversations (titles, folders, and message contents).
#[allow(dead_code)]
pub fn search_sessions(query: &str, limit: usize) -> Value {
    search_sessions_cancellable(query, limit, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_read_and_resolve_block_path_traversal() {
        let root = std::env::temp_dir().join(format!("lscode-ws-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        let outside = root.join("secret.txt");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::write(&outside, "top-secret").unwrap();
        std::fs::write(proj.join("src/hello.rs"), "fn main() {}\n").unwrap();

        assert!(resolve_inside(&proj, "../secret.txt").is_err());
        assert!(resolve_inside(&proj, outside.to_str().unwrap()).is_err());
        let ok = file_read(&proj, "src/hello.rs");
        assert_eq!(ok["path"], "src/hello.rs");
        assert_eq!(ok["content"], "fn main() {}\n");
        assert_eq!(ok["lines"], 1);

        let search = files_search(&proj, "hel", 10);
        assert_eq!(search["files"][0]["path"], "src/hello.rs");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fuzzy_scoring_prefers_exact_and_prefix_names() {
        let a = fuzzy_score("mod", "src/app/mod.rs").unwrap();
        let b = fuzzy_score("mod", "src/models/very_long_something.rs").unwrap();
        let c = fuzzy_score("mod", "src/memory/old_data.rs").unwrap();
        assert!(a > b && b > c, "{a} > {b} > {c}");
        assert!(fuzzy_score("zzz", "src/app/mod.rs").is_none());
    }

    #[test]
    fn read_bounded_caps_large_files_and_search_respects_cancellation() {
        let root = std::env::temp_dir().join(format!("lscode-ws-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let big = root.join("big.txt");
        std::fs::write(&big, "x".repeat(MAX_PREVIEW_BYTES + 1024)).unwrap();

        let (bytes, truncated) = read_bounded(&big, MAX_PREVIEW_BYTES).unwrap();
        assert!(truncated);
        assert_eq!(bytes.len(), MAX_PREVIEW_BYTES);

        let preview = file_read(&root, "big.txt");
        assert_eq!(preview["truncated"], true);
        assert_eq!(preview["content"].as_str().unwrap().len(), MAX_PREVIEW_BYTES);

        let cancel = AtomicU64::new(2);
        let res = search_sessions_cancellable("anything", 10, Some((&cancel, 1)));
        assert_eq!(res["hits"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave4_windowed_large_file_read_and_git_workbench_stage_commit_unicode_revert() {
        let root = std::env::temp_dir().join(format!("lscode-ws-wave4-{}", uuid::Uuid::new_v4().simple()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 1. Large (>200 KB, 5,500 lines) file windowed read around line 4200.
        let mut huge = String::with_capacity(240_000);
        for i in 1..=5_500 {
            huge.push_str(&format!("pub fn generated_line_{i:04}() -> usize {{ {i} }}\n"));
        }
        assert!(huge.len() > MAX_PREVIEW_BYTES);
        std::fs::write(root.join("huge.rs"), &huge).unwrap();

        let win = file_read_at(&root, "huge.rs", Some(4200));
        assert_eq!(win["windowed"], true, "{win}");
        assert_eq!(win["truncated"], true);
        let start_line = win["start_line"].as_u64().unwrap() as usize;
        let line_cnt = win["lines"].as_u64().unwrap() as usize;
        assert!(start_line <= 4200 && start_line + line_cnt > 4200, "window {start_line}..+{} missed 4200", line_cnt);
        assert_eq!(win["total_lines"], 5500);
        assert!(win["content"].as_str().unwrap().contains("generated_line_4200()"));

        // Out-of-bounds target line falls back cleanly to tail instead of returning empty!
        let oob = file_read_at(&root, "huge.rs", Some(99_999));
        assert!(oob["content"].as_str().unwrap().contains("generated_line_5500()"), "{oob}");

        // 2. Real git workbench workflow (init, Unicode filename, stage/unstage pre-HEAD, commit, scoped diffs, revert "A", discard untracked).
        let run_git = |args: &[&str]| {
            git_write_cmd(&root, args).expect("git installed").status.success()
        };
        if run_git(&["init"]) {
            assert!(run_git(&["config", "user.email", "test@lscode.dev"]));
            assert!(run_git(&["config", "user.name", "LSCode Test"]));
            let uni_name = "café_notes.txt";
            std::fs::write(root.join(uni_name), "hello café\n").unwrap();
            let info0 = git_info(&root);
            assert_eq!(info0["is_repo"], true);
            assert!(
                info0["files"].as_array().unwrap().iter().any(|f| f["path"] == uni_name && f["status"] == "U"),
                "core.quotepath=false must keep Unicode filename unescaped: {info0}"
            );

            // Stage & unstage before initial commit (no HEAD yet!).
            assert!(git_stage(&root, Some(uni_name)).is_ok());
            let staged_diff = git_diff(&root, Some(uni_name), Some("staged"));
            assert!(staged_diff["diff"].as_str().unwrap().contains("+hello café"), "{staged_diff}");
            assert!(git_unstage(&root, Some(uni_name)).is_ok());

            // Stage & commit initial file.
            assert!(git_commit(&root, "empty should fail").is_err(), "cannot commit with nothing staged");
            assert!(git_stage(&root, Some(uni_name)).is_ok());
            let cmsg = git_commit(&root, "Initial café commit").unwrap();
            assert!(!cmsg.is_empty());

            // Create a newly added staged file (`A`) not in HEAD: `git_revert_file` must unstage cleanly instead of failing!
            std::fs::write(root.join("brand_new.rs"), "pub const X: i32 = 1;\n").unwrap();
            assert!(git_stage(&root, Some("brand_new.rs")).is_ok());
            let rev_a = git_revert_file(&root, "brand_new.rs").unwrap();
            assert!(rev_a.contains("Unstaged new file"), "{rev_a}");

            // Now brand_new.rs is untracked: `git_discard_untracked` deletes it, while refusing tracked café_notes.txt!
            assert!(git_discard_untracked(&root, uni_name).is_err(), "must refuse deleting tracked file");
            assert!(git_discard_untracked(&root, "brand_new.rs").is_ok());
            assert!(!root.join("brand_new.rs").exists());

            // Modify tracked file with both staged AND unstaged edits: verify staged vs unstaged scopes!
            std::fs::write(root.join(uni_name), "hello café\nstaged line\n").unwrap();
            assert!(git_stage(&root, Some(uni_name)).is_ok());
            std::fs::write(root.join(uni_name), "hello café\nstaged line\nunstaged line\n").unwrap();
            let d_staged = git_diff(&root, Some(uni_name), Some("staged"));
            let d_unstaged = git_diff(&root, Some(uni_name), Some("unstaged"));
            assert!(d_staged["diff"].as_str().unwrap().contains("+staged line") && !d_staged["diff"].as_str().unwrap().contains("+unstaged line"), "{d_staged}");
            assert!(d_unstaged["diff"].as_str().unwrap().contains("+unstaged line"), "{d_unstaged}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn changes_leave_out_build_output_that_gitignore_does_not_cover() {
        let root = std::env::temp_dir().join(format!("lscode-ws-generated-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("pkg/__pycache__")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/left-pad")).unwrap();
        let run_git = |args: &[&str]| git_write_cmd(&root, args).is_some_and(|o| o.status.success());
        if !run_git(&["init"]) {
            let _ = std::fs::remove_dir_all(&root);
            return; // no git on this machine
        }
        assert!(run_git(&["config", "user.email", "test@lscode.dev"]));
        assert!(run_git(&["config", "user.name", "LSCode Test"]));
        // A package tracked on purpose: its changes must still show, inside node_modules or not.
        std::fs::write(root.join("node_modules/left-pad/index.js"), "module.exports = 1;\n").unwrap();
        assert!(git_stage(&root, Some("node_modules/left-pad/index.js")).is_ok());
        git_commit(&root, "vendored").unwrap();

        std::fs::write(root.join("app.py"), "print(1)\n").unwrap();
        std::fs::write(root.join("pkg/mod.py"), "X = 1\n").unwrap();
        std::fs::write(root.join("pkg/__pycache__/mod.cpython-312.pyc"), [0x55u8, 0x0d, 0x0d, 0x0a, 0, 0]).unwrap();
        std::fs::write(root.join("stray.PYC"), [0u8, 1]).unwrap();
        std::fs::write(root.join("node_modules/left-pad/index.js"), "module.exports = 2;\n").unwrap();
        std::fs::write(root.join("node_modules/left-pad/package.json"), "{}\n").unwrap();

        let info = git_info(&root);
        let mut listed: Vec<String> = info["files"].as_array().unwrap().iter().map(|f| format!("{} {}", f["status"].as_str().unwrap(), f["path"].as_str().unwrap())).collect();
        listed.sort();
        assert_eq!(listed, ["M node_modules/left-pad/index.js", "U app.py", "U pkg/mod.py"], "{info}");

        // "Stage all" stages exactly what the list shows.
        git_stage(&root, None).unwrap();
        let out = git_cmd(&root, &["diff", "--cached", "--name-only"]).unwrap();
        let mut staged: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
        staged.sort();
        assert_eq!(staged, ["app.py", "node_modules/left-pad/index.js", "pkg/mod.py"]);

        assert!(is_generated_untracked("node_modules/"));
        assert!(is_generated_untracked("a/b/__pycache__/x.cpython-312.pyc"));
        assert!(!is_generated_untracked("src/pycache_helpers.py"));
        assert!(!is_generated_untracked("target/notes.md"), "folder names that are also ordinary words stay listed");
        let _ = std::fs::remove_dir_all(&root);
    }
}
