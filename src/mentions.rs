//! Rich `@mention` context resolver and automatic secret-redacted prompt injector.
//!
//! Expands user mentions right before a turn runs so the model receives exact context immediately
//! without spending extra tool round-trips:
//! - `@path/to/file` or `@path/to/file:10-50` — injects file content (or line slice), bounded & workspace-safe
//! - `@folder/` — injects compact directory tree listing
//! - `@git` / `@diff` / `@staged` — injects current git status & diff
//! - `@diagnostics` / `@errors` — injects active LSP diagnostics
//! - `@symbol:Name` — injects matching symbol definitions + surrounding snippet

use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;

use crate::lsp::LspManager;
use crate::proc::Quiet;

const MAX_FILE_CHARS: usize = 12_000;
const MAX_TOTAL_CHARS: usize = 36_000;
const MAX_MENTIONS: usize = 10;

pub struct ExpandedMentions {
    pub prompt: String,
    pub labels: Vec<String>,
}

/// Scans `text` for `@...` mentions and returns an enriched prompt (with a compact `[Attached context]`
/// block appended) plus short labels for UI notices. Never escapes the workspace or leaks secrets.
#[allow(dead_code)]
pub async fn expand(cwd: &Path, text: &str, lsp: &LspManager, hide_secrets: bool) -> ExpandedMentions {
    expand_with_agents(cwd, text, lsp, &[], hide_secrets).await
}

/// Same as [`expand`], plus supports direct `@agent-name` invocation of custom agents defined in
/// `.lscode/agents/` or `~/.lscode/agents/`.
pub async fn expand_with_agents(
    cwd: &Path,
    text: &str,
    lsp: &LspManager,
    agents: &[crate::custom::UserAgent],
    hide_secrets: bool,
) -> ExpandedMentions {
    let tokens = extract_mention_tokens(text);
    if tokens.is_empty() {
        return ExpandedMentions { prompt: text.to_string(), labels: Vec::new() };
    }

    let mut sections: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut budget = MAX_TOTAL_CHARS;

    for raw in tokens {
        if labels.len() >= MAX_MENTIONS || budget < 200 {
            break;
        }
        let key = raw.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }

        // Direct `@agent-name` routing for custom agents (matching OpenCode's `@agent` ergonomics).
        if let Some(agent) = agents.iter().find(|a| a.name.eq_ignore_ascii_case(&raw)) {
            let role = if agent.description.is_empty() { "custom specialist agent" } else { agent.description.as_str() };
            let mode_note = if agent.read_only { " (read-only)" } else { "" };
            let snippet = format!(
                "The user explicitly invoked custom agent `@{}` ({role}{mode_note}). Delegate the requested work to this agent using the `task` tool with `agent: \"{}\"` (or follow its instructions directly when appropriate).",
                agent.name, agent.name
            );
            budget = budget.saturating_sub(snippet.len());
            sections.push(format!("### @{} (custom agent)\n{snippet}", agent.name));
            labels.push(format!("@{}", agent.name));
            continue;
        }

        if let Some(sym) = raw.strip_prefix("symbol:").or_else(|| raw.strip_prefix("sym:")) {
            let sym = sym.trim();
            if !sym.is_empty() {
                let cwd_b = cwd.to_path_buf();
                let sym_b = sym.to_string();
                let hits = tokio::task::spawn_blocking(move || crate::lsp::search_workspace_symbols_fallback(&cwd_b, &sym_b, 12))
                    .await
                    .unwrap_or_default();
                if !hits.is_empty() {
                    let body = crate::tools::clip(&hits.join("\n"), budget.min(4_000));
                    budget = budget.saturating_sub(body.len());
                    sections.push(format!("### @symbol:{sym}\n{body}"));
                    labels.push(format!("@symbol:{sym}"));
                }
            }
            continue;
        }

        match raw.to_ascii_lowercase().as_str() {
            "git" | "diff" | "staged" => {
                if let Some(snippet) = git_context(cwd, raw.eq_ignore_ascii_case("staged"), budget.min(10_000)).await {
                    budget = budget.saturating_sub(snippet.len());
                    sections.push(format!("### @{raw}\n```diff\n{snippet}\n```"));
                    labels.push(format!("@{raw}"));
                }
                continue;
            }
            "diagnostics" | "errors" => {
                let diags = lsp.all_diagnostics(cwd).await;
                let body = if diags.is_empty() {
                    "No active LSP diagnostics yet (LSP servers start automatically on edit or `lsp` tool calls).".to_string()
                } else {
                    let mut s = String::new();
                    for d in diags.iter().take(40) {
                        s.push_str(&format!("- {}:{}:{} [{}] {}\n", d.path, d.line, d.col, d.severity_label(), d.message));
                    }
                    crate::tools::clip(&s, budget.min(6_000))
                };
                budget = budget.saturating_sub(body.len());
                sections.push(format!("### @{raw}\n{body}"));
                labels.push(format!("@{raw}"));
                continue;
            }
            _ => {}
        }

        // Parse optional `:start-end` or `:line` range suffix (e.g. `@src/main.rs:10-40`).
        let (path_part, range) = split_line_range(&raw);
        let candidate = crate::tools::resolve(cwd, path_part);
        // Only auto-inject files/folders inside the workspace so arbitrary host paths aren't silently attached.
        if !crate::tools::inside(cwd, &candidate) {
            continue;
        }
        if candidate.is_dir() {
            let cand_b = candidate.clone();
            let cwd_b = cwd.to_path_buf();
            let cap = budget.min(4_000);
            if let Ok(Some(listing)) = tokio::task::spawn_blocking(move || dir_tree_summary(&cand_b, &cwd_b, cap)).await {
                budget = budget.saturating_sub(listing.len());
                let rel = crate::tools::display_path(cwd, &candidate);
                sections.push(format!("### @{rel}/\n```\n{listing}\n```"));
                labels.push(format!("@{rel}/"));
            }
            continue;
        }
        if candidate.is_file() {
            // Skip binary/media files (images/video/audio are handled by dedicated media attachers).
            if is_binary_or_media(&candidate) {
                continue;
            }
            let cand_b = candidate.clone();
            let cap = budget.min(MAX_FILE_CHARS);
            if let Ok(Some(content)) = tokio::task::spawn_blocking(move || read_file_slice(&cand_b, range, cap)).await {
                budget = budget.saturating_sub(content.len());
                let rel = crate::tools::display_path(cwd, &candidate);
                let tag = match range {
                    Some((a, b)) => format!("{rel}:{a}-{b}"),
                    None => rel,
                };
                let fence = crate::markdown_fence::fence_for(&content);
                sections.push(format!("### @{tag}\n{fence}\n{content}\n{fence}"));
                labels.push(format!("@{tag}"));
            }
        }
    }

    if sections.is_empty() {
        return ExpandedMentions { prompt: text.to_string(), labels };
    }
    let attached = format!("\n\n[Attached context from @mentions]\n\n{}", sections.join("\n\n"));
    let guarded = crate::secrets::guard(attached, !hide_secrets);
    ExpandedMentions { prompt: format!("{text}{guarded}"), labels }
}

/// Extracts `@token` items from user text while ignoring emails (`user@domain.com`), code fences,
/// and inline backticks (`` `@git` ``). Also supports quoted paths with spaces like `@"src/my file.rs"`.
pub fn extract_mention_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence = crate::markdown_fence::FenceTracker::default();
    let lines: Vec<&str> = text.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if !matches!(fence.feed_line(line, Some(&lines[idx + 1..])), crate::markdown_fence::FenceStep::Outside) {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut in_backtick = false;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                in_backtick = !in_backtick;
                i += 1;
                continue;
            }
            if !in_backtick && bytes[i] == b'@' {
                // Must start at line start or after whitespace / opening punctuation (never inside emails).
                let boundary = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'(' | b'[' | b'{' | b',' | b'"' | b'\'');
                if boundary {
                    let start = i + 1;
                    // Support `@"path with spaces.rs"` syntax cleanly.
                    if start < bytes.len() && bytes[start] == b'"' {
                        if let Some(rel_end) = line[start + 1..].find('"') {
                            let tok = line[start + 1..start + 1 + rel_end].trim();
                            if !tok.is_empty() && !tok.contains('@') {
                                out.push(tok.to_string());
                            }
                            i = start + 1 + rel_end + 1;
                            continue;
                        }
                    }
                    let mut end = start;
                    while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b')' | b']' | b'}' | b'"' | b'\'' | b'`') {
                        end += 1;
                    }
                    let tok = line[start..end].trim_end_matches(['.', '!', '?']);
                    if !tok.is_empty() && !tok.contains('@') {
                        out.push(tok.to_string());
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

pub(crate) fn split_line_range(raw: &str) -> (&str, Option<(usize, usize)>) {
    // Only split a trailing `:digits` or `:digits-digits` so Windows paths like `C:\foo` aren't split.
    if let Some((left, right)) = raw.rsplit_once(':') {
        if !left.is_empty() {
            if let Some((a, b)) = right.split_once('-') {
                if let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    if s >= 1 && e >= s {
                        return (left, Some((s, e)));
                    }
                }
            } else if let Ok(s) = right.parse::<usize>() {
                if s >= 1 {
                    return (left, Some((s, s.saturating_add(30))));
                }
            }
        }
    }
    (raw.trim_end_matches(['/', '\\']), None)
}

fn is_binary_or_media(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "mp4" | "mov" | "webm" | "mkv" | "mp3" | "wav" | "ogg" | "m4a" | "pdf" | "zip" | "gz" | "tar" | "exe" | "dll" | "so" | "dylib" | "wasm" | "sqlite" | "db" | "bin"
    )
}

fn read_file_slice(path: &Path, range: Option<(usize, usize)>, max_chars: usize) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let sliced = match range {
        Some((start, end)) => raw
            .lines()
            .enumerate()
            .skip(start.saturating_sub(1))
            .take(end.saturating_sub(start).saturating_add(1))
            .map(|(i, l)| format!("{:>4} | {l}", i + 1))
            .collect::<Vec<_>>()
            .join("\n"),
        None => raw,
    };
    Some(crate::tools::clip(&sliced, max_chars))
}

fn dir_tree_summary(dir: &Path, root: &Path, max_chars: usize) -> Option<String> {
    let mut entries = Vec::new();
    let walker = ignore::WalkBuilder::new(dir).max_depth(Some(3)).hidden(true).build();
    for entry in walker.flatten().skip(1) {
        let rel = crate::tools::display_path(root, entry.path());
        let suffix = if entry.file_type().is_some_and(|t| t.is_dir()) { "/" } else { "" };
        entries.push(format!("{rel}{suffix}"));
        if entries.len() >= 80 {
            entries.push("... (truncated)".to_string());
            break;
        }
    }
    if entries.is_empty() {
        return None;
    }
    Some(crate::tools::clip(&entries.join("\n"), max_chars))
}

async fn git_context(cwd: &Path, staged_only: bool, max_chars: usize) -> Option<String> {
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("git")
            .quiet()
            .args(["status", "--short", "--branch"])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !status.status.success() {
        return None;
    }
    let mut diff_args = vec!["diff"];
    if staged_only {
        diff_args.push("--cached");
    }
    let diff = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("git")
            .quiet()
            .args(&diff_args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let st_txt = String::from_utf8_lossy(&status.stdout).trim().to_string();
    let df_txt = diff.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let combined = if df_txt.is_empty() { st_txt } else { format!("{st_txt}\n\n{df_txt}") };
    Some(crate::tools::clip(&combined, max_chars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mentions_without_matching_emails_or_fences() {
        let text = "Check @src/main.rs:10-20, @\"src/my file.rs\", and `@errors` plus @git, contact dev@example.com.\n```\n@ignored.rs\n```\n````markdown\n```bash\n@also_ignored.sh\n```\n@still_inside.md\n````\n~~~yaml\n@tilde_ignored.yml\n~~~\nAlso @symbol:Engine!";
        let got = extract_mention_tokens(text);
        assert_eq!(got, vec!["src/main.rs:10-20", "src/my file.rs", "git", "symbol:Engine"]);
    }

    #[tokio::test]
    async fn expands_file_range_and_folder_mentions_inside_workspace() {
        let dir = std::env::temp_dir().join(format!("lscode-mentions-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("a.rs"), "line1\nline2\nline3\nline4\n").unwrap();
        std::fs::write(dir.join("sub").join("doc.md"), "# Doc\n```bash\necho hi\n```\n").unwrap();
        let lsp = LspManager::new();
        let res = expand(&dir, "Please inspect @sub/a.rs:2-3 and @sub/ and @sub/doc.md", &lsp, true).await;
        assert_eq!(res.labels, vec!["@sub/a.rs:2-3", "@sub/", "@sub/doc.md"]);
        assert!(res.prompt.contains("   2 | line2"));
        assert!(res.prompt.contains("   3 | line3"));
        assert!(!res.prompt.contains("line1"));
        assert!(res.prompt.contains("sub/a.rs"));
        assert!(res.prompt.contains("````\n# Doc\n```bash\necho hi\n```"), "markdown file with triple backticks must use 4+ backtick outer fence: {}", res.prompt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
