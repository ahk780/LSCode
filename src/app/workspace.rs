//! Workspace intelligence for the desktop window: live git status & diffs, fast cached project
//! file search (for `@` mentions and the Files tab), sandboxed file preview, and full-text search
//! across saved conversations. Every file operation enforces strict containment inside the active
//! project root so a crafted path can never escape the workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FILE_INDEX_TTL: Duration = Duration::from_secs(12);
const MAX_INDEX_FILES: usize = 12_000;
const MAX_PREVIEW_BYTES: usize = 160 * 1024;
const MAX_DIFF_BYTES: usize = 260 * 1024;

struct IndexEntry {
    at: Instant,
    files: Vec<String>,
}

static FILE_INDEX: LazyLock<Mutex<HashMap<PathBuf, IndexEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn git_cmd(cwd: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).args(args).env("GIT_OPTIONAL_LOCKS", "0").stdin(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.output().ok()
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
    let mut entries: Vec<(String, String, bool)> = Vec::new();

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
        entries.push((path, status.to_string(), staged));
    }

    // Collect +/- counts from both unstaged and staged diffs.
    let mut stats: HashMap<String, (u64, u64)> = HashMap::new();
    for args in [&["diff", "--numstat"][..], &["diff", "--cached", "--numstat"][..]] {
        if let Some(o) = git_cmd(cwd, args) {
            if o.status.success() {
                for line in String::from_utf8_lossy(&o.stdout).lines() {
                    let mut parts = line.split('\t');
                    let (Some(a), Some(d), Some(p)) = (parts.next(), parts.next(), parts.next()) else { continue };
                    let added = a.parse::<u64>().unwrap_or(0);
                    let removed = d.parse::<u64>().unwrap_or(0);
                    let key = p.trim_matches('"').replace('\\', "/");
                    let entry = stats.entry(key).or_insert((0, 0));
                    entry.0 += added;
                    entry.1 += removed;
                }
            }
        }
    }

    let mut total_added = 0u64;
    let mut total_removed = 0u64;
    let files: Vec<Value> = entries
        .into_iter()
        .take(300)
        .map(|(path, status, staged)| {
            let (mut a, r) = stats.get(&path).copied().unwrap_or((0, 0));
            // For untracked text files, count lines cheaply when small.
            if status == "U" && a == 0 {
                if let Ok((canon, _)) = resolve_inside(cwd, &path) {
                    if let Ok(meta) = std::fs::metadata(&canon) {
                        if meta.len() <= 256 * 1024 {
                            if let Ok(bytes) = std::fs::read(&canon) {
                                if !bytes.iter().take(4096).any(|&b| b == 0) {
                                    a = bytes.iter().filter(|&&b| b == b'\n').count() as u64 + if bytes.is_empty() || bytes.last() == Some(&b'\n') { 0 } else { 1 };
                                }
                            }
                        }
                    }
                }
            }
            total_added += a;
            total_removed += r;
            json!({ "path": path, "status": status, "staged": staged, "added": a, "removed": r })
        })
        .collect();

    json!({
        "is_repo": true,
        "branch": if branch.is_empty() { Value::Null } else { json!(branch) },
        "ahead": ahead,
        "behind": behind,
        "added": total_added,
        "removed": total_removed,
        "files": files,
    })
}

/// Unified diff for one file (or the whole working tree when `path` is None/empty).
pub fn git_diff(cwd: &Path, path: Option<&str>) -> Value {
    let rel = path.map(str::trim).filter(|s| !s.is_empty()).map(|s| s.replace('\\', "/"));
    if let Some(ref p) = rel {
        if p.contains("..") || Path::new(p).is_absolute() {
            return json!({ "path": p, "diff": "", "error": "Invalid path." });
        }
        // Check whether file is untracked; if so synthesize a unified add diff.
        if let Some(st) = git_cmd(cwd, &["status", "--porcelain=v1", "--", p]) {
            let line = String::from_utf8_lossy(&st.stdout);
            if line.starts_with("??") {
                if let Ok((canon, clean)) = resolve_inside(cwd, p) {
                    return match std::fs::read(&canon) {
                        Ok(bytes) => {
                            if bytes.iter().take(4096).any(|&b| b == 0) {
                                json!({ "path": clean, "diff": "", "binary": true })
                            } else {
                                let truncated = bytes.len() > MAX_PREVIEW_BYTES;
                                let slice = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
                                let text = String::from_utf8_lossy(slice);
                                let lines: Vec<&str> = text.lines().collect();
                                let mut out = format!("--- /dev/null\n+++ b/{clean}\n@@ -0,0 +1,{} @@\n", lines.len());
                                for l in lines {
                                    out.push('+');
                                    out.push_str(l);
                                    out.push('\n');
                                }
                                json!({ "path": clean, "diff": out, "untracked": true, "truncated": truncated })
                            }
                        }
                        Err(e) => json!({ "path": clean, "diff": "", "error": e.to_string() }),
                    };
                }
            }
        }
    }

    let mut args = vec!["diff", "--no-color", "-U3", "HEAD", "--"];
    if let Some(ref p) = rel {
        args.push(p.as_str());
    }
    let out = git_cmd(cwd, &args).filter(|o| o.status.success()).or_else(|| {
        // Fallback for repos with no HEAD commit yet.
        let mut fallback = vec!["diff", "--no-color", "-U3", "--"];
        if let Some(ref p) = rel {
            fallback.push(p.as_str());
        }
        git_cmd(cwd, &fallback)
    });
    let Some(o) = out else {
        return json!({ "path": rel, "diff": "", "error": "git is not available." });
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
    json!({ "path": rel, "diff": diff, "truncated": truncated })
}

/// Discards uncommitted changes to a single tracked file inside `cwd`.
pub fn git_revert_file(cwd: &Path, rel: &str) -> Result<String, String> {
    let clean = rel.trim().replace('\\', "/");
    if clean.is_empty() || clean.contains("..") || Path::new(&clean).is_absolute() {
        return Err("Invalid file path.".to_string());
    }
    let st = git_cmd(cwd, &["status", "--porcelain=v1", "--", &clean]).ok_or("git is not available.")?;
    let status_out = String::from_utf8_lossy(&st.stdout);
    if status_out.starts_with("??") {
        return Err("That file is untracked — delete it manually if you want to remove it.".to_string());
    }
    let out = git_cmd(cwd, &["checkout", "HEAD", "--", &clean]).ok_or("git is not available.")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("Could not revert {clean}.") } else { err });
    }
    invalidate_index(cwd);
    Ok(format!("Reverted changes to {clean}."))
}

pub fn invalidate_index(cwd: &Path) {
    if let Ok(mut map) = FILE_INDEX.lock() {
        map.remove(cwd);
    }
}

fn project_file_list(cwd: &Path) -> Vec<String> {
    if let Ok(map) = FILE_INDEX.lock() {
        if let Some(e) = map.get(cwd) {
            if e.at.elapsed() < FILE_INDEX_TTL {
                return e.files.clone();
            }
        }
    }
    let mut files = Vec::with_capacity(512);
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
            files.push(rel.to_string_lossy().replace('\\', "/"));
            if files.len() >= MAX_INDEX_FILES {
                break;
            }
        }
    }
    files.sort_unstable();
    if let Ok(mut map) = FILE_INDEX.lock() {
        if map.len() > 8 {
            map.clear();
        }
        map.insert(cwd.to_path_buf(), IndexEntry { at: Instant::now(), files: files.clone() });
    }
    files
}

/// Fuzzy score for `query` against `path` (higher is better, None = no match).
pub fn fuzzy_score(query: &str, path: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let p = path.to_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    if name == q {
        return Some(10_000);
    }
    if name.starts_with(&q) {
        return Some(5_000 - (name.len() as i32));
    }
    if let Some(pos) = name.find(&q) {
        return Some(3_000 - (pos as i32) * 10 - (p.len() as i32));
    }
    if let Some(pos) = p.find(&q) {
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

/// Fast fuzzy project file lookup for `@` mention autocomplete and the Files inspector tab.
pub fn files_search(cwd: &Path, query: &str, limit: usize) -> Value {
    let limit = limit.clamp(1, 200);
    let all = project_file_list(cwd);
    let total = all.len();
    let q = query.trim();
    let mut scored: Vec<(i32, &String)> = if q.is_empty() {
        all.iter().take(limit).map(|p| (0, p)).collect()
    } else {
        let mut hits: Vec<(i32, &String)> = all.iter().filter_map(|p| fuzzy_score(q, p).map(|s| (s, p))).collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)));
        hits.truncate(limit);
        hits
    };
    let items: Vec<Value> = scored
        .drain(..)
        .map(|(_, p)| {
            let (dir, name) = match p.rsplit_once('/') {
                Some((d, n)) => (d, n),
                None => ("", p.as_str()),
            };
            json!({ "path": p, "name": name, "dir": dir })
        })
        .collect();
    json!({ "query": q, "total": total, "files": items })
}

/// Safe read-only preview of a text file inside the project folder.
pub fn file_read(cwd: &Path, rel: &str) -> Value {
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
    let bytes = match std::fs::read(&canon) {
        Ok(b) => b,
        Err(e) => return json!({ "path": display, "error": e.to_string() }),
    };
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return json!({ "path": display, "binary": true, "size": size });
    }
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    let slice = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
    let content = String::from_utf8_lossy(slice).into_owned();
    let lines = content.lines().count();
    let ext = canon.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    json!({ "path": display, "ext": ext, "content": content, "lines": lines, "size": size, "truncated": truncated })
}

/// Opens a file strictly inside `cwd` using the OS default application / editor.
pub fn open_in_os(cwd: &Path, rel: &str) -> Result<String, String> {
    let (canon, display) = resolve_inside(cwd, rel)?;
    open::that(&canon).map_err(|e| format!("Could not open {display}: {e}"))?;
    Ok(format!("Opened {display}"))
}

/// Full-text search across saved conversations (titles, folders, and message contents).
pub fn search_sessions(query: &str, limit: usize) -> Value {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return json!({ "query": "", "hits": [] });
    }
    let limit = limit.clamp(1, 40);
    let sessions = crate::history::conversations();
    let mut hits = Vec::new();
    for info in sessions.iter().take(200) {
        let title_match = info.title.to_lowercase().contains(&q);
        let cwd_match = info.cwd.to_lowercase().contains(&q);
        let mut snippet: Option<String> = None;
        if !title_match && !cwd_match {
            if let Ok(saved) = crate::history::load(&info.id) {
                for ev in &saved.transcript {
                    let text = match ev {
                        crate::agent::Event::UserMessage(t) | crate::agent::Event::Text(t) => t.as_str(),
                        _ => continue,
                    };
                    let lower = text.to_lowercase();
                    if let Some(idx) = lower.find(&q) {
                        let start = lower[..idx].char_indices().rev().nth(40).map(|(i, _)| i).unwrap_or(0);
                        let end = text[idx..].char_indices().nth(110).map(|(i, _)| idx + i).unwrap_or(text.len());
                        let s = text.get(start..end).unwrap_or("").replace(['\r', '\n'], " ");
                        snippet = Some(format!("{}{}{}", if start > 0 { "…" } else { "" }, s.trim(), if end < text.len() { "…" } else { "" }));
                        break;
                    }
                }
            }
        }
        if title_match || cwd_match || snippet.is_some() {
            hits.push(json!({
                "id": info.id,
                "title": info.title,
                "cwd": info.cwd,
                "updated": info.updated,
                "snippet": snippet,
            }));
            if hits.len() >= limit {
                break;
            }
        }
    }
    json!({ "query": query.trim(), "hits": hits })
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
}
