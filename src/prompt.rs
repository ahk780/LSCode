//! The instructions every LS Code session starts with.
//!
//! Discovers and layers instructions cleanly across:
//! 1. Global persona & agent rules (`~/.lscode/SOUL.md`, `~/.lscode/AGENTS.md`, `~/.lscode/CLAUDE.md`,
//!    plus cross-tool globals `~/.claude/CLAUDE.md`, `~/.config/opencode/AGENTS.md`, `~/.codex/AGENTS.md`, `~/.gemini/GEMINI.md`)
//! 2. Monorepo / git-root upward walk (from git/workspace root down to `cwd`) supporting
//!    `LSCODE.md`, `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md`, `CLAUDE.local.md`, `GEMINI.md`,
//!    `.lscode/AGENTS.md`, `.claude/CLAUDE.md`, `.github/copilot-instructions.md`, `.cursorrules`,
//!    `.cursor/rules/*.mdc`, and `.github/instructions/*.instructions.md` (with glob-scoped JIT support)
//! 3. Just-in-time (JIT) nested subdirectory instruction auto-loading whenever a file inside a deeper
//!    directory is read or edited — without mutating the system prompt, keeping prompt caches 100% warm.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use globset::GlobBuilder;
use ignore::WalkBuilder;

use crate::settings::PermissionMode;
use crate::tools::shell_name;

/// Per-directory instruction filenames checked in priority order (case-insensitive on all platforms).
const DIR_INSTRUCTION_FILES: [&str; 8] = [
    "LSCODE.md",
    "LSCODE.local.md",
    "AGENTS.md",
    "AGENTS.override.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "GEMINI.md",
    ".cursorrules",
];
/// Relative subpaths checked inside each directory along the repo root -> cwd chain.
const DIR_SUBPATHS: [&str; 4] = [
    ".lscode/LSCODE.md",
    ".lscode/AGENTS.md",
    ".claude/CLAUDE.md",
    ".github/copilot-instructions.md",
];
/// Monorepo / repository boundary markers for upward ancestor walking.
const REPO_MARKERS: [&str; 5] = [".git", "pnpm-workspace.yaml", "turbo.json", "nx.json", "lerna.json"];

const MAX_PROJECT_CHARS: usize = 28_000;
const MAX_SOUL_CHARS: usize = 6_000;
const MAX_GLOBAL_CHARS: usize = 8_000;
const MAX_SINGLE_FILE_CHARS: usize = 16_000;
const MAX_JIT_FILE_CHARS: usize = 6_000;
const MAX_JIT_CALL_CHARS: usize = 10_000;
const MAX_ANCESTOR_DEPTH: usize = 8;

/// Metadata about one discovered instruction file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSource {
    /// Human-readable label shown in `/instructions` and prompt headers.
    pub label: String,
    /// `"global"`, `"ancestor"`, `"project"`, `"nested"`, or `"scoped"`.
    pub scope: &'static str,
    /// Canonical (or absolute) path on disk.
    pub path: PathBuf,
    /// Character count actually included after any budget cap.
    pub chars: usize,
    /// Estimated token count (`chars.div_ceil(4)`).
    pub tokens: u64,
    /// True when the file had to be truncated to stay within the token budget.
    pub truncated: bool,
}

/// Path-scoped rule file (`.cursor/rules/*.mdc` with `globs:` or `.github/instructions/*.instructions.md`
/// with `applyTo:`) deferred until the model touches a matching file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedRule {
    pub label: String,
    pub path: PathBuf,
    pub base_dir: PathBuf,
    pub globs: Vec<String>,
    pub body: String,
}

/// Complete instruction discovery result frozen at session start (or `/refresh`).
#[derive(Debug, Clone, Default)]
pub struct InstructionBundle {
    pub sources: Vec<InstructionSource>,
    pub label: String,
    pub combined: String,
    /// Canonical paths already loaded at startup (plus exact content duplicates) so JIT never repeats them.
    pub loaded_paths: HashSet<PathBuf>,
    /// Deferred path-scoped rules ready for automatic JIT injection when matching files are read/edited.
    pub scoped_rules: Vec<ScopedRule>,
}

impl InstructionBundle {
    pub fn as_pair(&self) -> Option<(String, String)> {
        if self.combined.is_empty() {
            None
        } else {
            Some((self.label.clone(), self.combined.clone()))
        }
    }

    pub fn total_tokens(&self) -> u64 {
        if self.combined.is_empty() { 0 } else { (self.combined.len() as u64).div_ceil(4) }
    }
}

fn canonical_key(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn cut_text(text: &str, max_chars: usize) -> (String, bool) {
    if text.len() <= max_chars || text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let clipped: String = text.chars().take(max_chars).collect();
    (format!("{clipped}\n... [truncated to fit instruction budget]"), true)
}

/// Returns the user's real OS home directory ONLY when unit tests have not overridden `TEST_HOME`.
fn non_test_user_home() -> Option<PathBuf> {
    #[cfg(test)]
    if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
        return None;
    }
    if std::env::var_os("LSCODE_HOME").is_some() {
        return None;
    }
    dirs::home_dir()
}

/// Walks upward from `cwd` up to the nearest git / monorepo root marker (bounded by `MAX_ANCESTOR_DEPTH`).
/// If no repository marker exists in any ancestor, returns `[cwd]` only so unrelated parent folders are never read.
fn ancestor_chain(cwd: &Path, user_home: Option<&Path>) -> Vec<PathBuf> {
    let start = canonical_key(cwd);
    let stop_home = user_home.map(canonical_key);
    let mut visited: Vec<PathBuf> = vec![start.clone()];
    // If `cwd` itself is a repo root, stop immediately (never walk above a repo's own `.git`!).
    if REPO_MARKERS.iter().any(|m| start.join(m).exists()) {
        return visited;
    }
    let mut cur = start.as_path();
    let mut found_root: Option<usize> = None;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        let Some(parent) = cur.parent() else { break };
        if parent == cur {
            break;
        }
        if stop_home.as_deref() == Some(parent) {
            break;
        }
        visited.push(parent.to_path_buf());
        if REPO_MARKERS.iter().any(|m| parent.join(m).exists()) {
            found_root = Some(visited.len() - 1);
            break;
        }
        cur = parent;
    }
    match found_root {
        Some(idx) => {
            visited.truncate(idx + 1);
            visited.reverse(); // root -> intermediate -> cwd (most specific last)
            visited
        }
        None => vec![start],
    }
}

/// Finds direct files in `dir` matching `names` case-insensitively, preserving the priority order of `names`.
fn find_matching_files_in_dir(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                entries.push((fname.to_ascii_lowercase(), path));
            }
        }
    }
    let mut found = Vec::new();
    for want in names {
        let lower = want.to_ascii_lowercase();
        if let Some((_, p)) = entries.iter().find(|(n, _)| *n == lower) {
            found.push(p.clone());
        }
    }
    found
}

/// Parses optional YAML frontmatter (`--- ... ---`) from `.cursor/rules/*.mdc` or `.github/instructions/*.instructions.md`.
/// Returns `(always_apply, globs, stripped_body)`.
fn parse_rule_frontmatter(raw: &str) -> (bool, Vec<String>, String) {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim_start_matches('\u{feff}').trim_start();
    let Some(rest) = trimmed.strip_prefix("---") else {
        return (true, Vec::new(), normalized.trim().to_string());
    };
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    let Some(end_idx) = rest.find("\n---") else {
        return (true, Vec::new(), normalized.trim().to_string());
    };
    let header = &rest[..end_idx];
    let after_fence = &rest[end_idx + 4..];
    let body = after_fence.trim().to_string();

    let mut always_apply = false;
    let mut globs: Vec<String> = Vec::new();
    let mut in_globs_list = false;
    for line in header.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if in_globs_list && t.starts_with("- ") {
            let item = t[2..].trim().trim_matches('"').trim_matches('\'').trim();
            if !item.is_empty() {
                globs.push(item.to_string());
            }
            continue;
        }
        in_globs_list = false;
        let Some((k, v)) = t.split_once(':') else { continue };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "alwaysapply" => {
                always_apply = val.eq_ignore_ascii_case("true");
            }
            "globs" | "applyto" => {
                let inner = val.trim_start_matches('[').trim_end_matches(']').trim();
                if inner.is_empty() {
                    in_globs_list = true;
                } else {
                    for part in inner.split(',') {
                        let g = part.trim().trim_matches('"').trim_matches('\'').trim();
                        if !g.is_empty() {
                            globs.push(g.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let unconditional = always_apply || globs.is_empty() || globs.iter().any(|g| matches!(g.as_str(), "*" | "**" | "**/*"));
    (unconditional, globs, body)
}

fn rel_display(base: &Path, path: &Path) -> String {
    let base_c = canonical_key(base);
    let path_c = canonical_key(path);
    if let Ok(rel) = path_c.strip_prefix(&base_c) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    // Ancestor path relative to `cwd`: render clean `../AGENTS.md` style labels.
    let b_comps: Vec<_> = base_c.components().collect();
    let p_comps: Vec<_> = path_c.components().collect();
    let common = b_comps.iter().zip(p_comps.iter()).take_while(|(a, b)| a == b).count();
    if common > 0 {
        let mut parts: Vec<String> = vec!["..".to_string(); b_comps.len().saturating_sub(common)];
        for c in &p_comps[common..] {
            parts.push(c.as_os_str().to_string_lossy().into_owned());
        }
        return parts.join("/");
    }
    path.display().to_string().replace('\\', "/")
}

/// Discovers global, monorepo ancestor, project, and cross-tool instruction files with exact metadata.
pub fn discover_instructions(cwd: &Path) -> InstructionBundle {
    let lscode_home = crate::settings::home_dir();
    let user_home = non_test_user_home();
    discover_instructions_with_homes(cwd, &lscode_home, user_home.as_deref())
}

/// Deterministic discovery entry point accepting explicit `lscode_home` and optional `user_home` (for tests).
pub fn discover_instructions_with_homes(cwd: &Path, lscode_home: &Path, user_home: Option<&Path>) -> InstructionBundle {
    let mut bundle = InstructionBundle::default();
    let mut names: Vec<String> = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut seen_bodies: HashSet<String> = HashSet::new();
    let mut budget = MAX_PROJECT_CHARS;

    let mut try_add = |file: &Path, label: String, scope: &'static str, cap: usize, override_body: Option<String>| {
        if budget < 400 {
            return;
        }
        let canon = canonical_key(file);
        if bundle.loaded_paths.contains(&canon) {
            return;
        }
        let raw = match override_body {
            Some(b) => b,
            None => match std::fs::read_to_string(file) {
                Ok(s) => s,
                Err(_) => return,
            },
        };
        let normalized = raw.replace("\r\n", "\n");
        let text = normalized.trim();
        if text.is_empty() {
            return;
        }
        bundle.loaded_paths.insert(canon.clone());
        if !seen_bodies.insert(text.to_string()) {
            return;
        }
        let take = budget.min(cap);
        let (cut, truncated) = cut_text(text, take);
        let chars = cut.len();
        budget = budget.saturating_sub(chars);
        let tokens = (chars as u64).div_ceil(4);
        bundle.sources.push(InstructionSource {
            label: label.clone(),
            scope,
            path: canon,
            chars,
            tokens,
            truncated,
        });
        names.push(label.clone());
        parts.push(format!("## From {label}\n{cut}"));
    };

    // 1. Global persona & agent rules (~/.lscode/SOUL.md, ~/.lscode/AGENTS.md, ~/.lscode/CLAUDE.md + cross-tool globals).
    for (file, label, cap) in [
        (lscode_home.join("SOUL.md"), "~/.lscode/SOUL.md", MAX_SOUL_CHARS),
        (lscode_home.join("AGENTS.md"), "~/.lscode/AGENTS.md", MAX_GLOBAL_CHARS),
        (lscode_home.join("CLAUDE.md"), "~/.lscode/CLAUDE.md", MAX_GLOBAL_CHARS),
    ] {
        try_add(&file, label.to_string(), "global", cap, None);
    }
    if let Some(u) = user_home {
        for (file, label) in [
            (u.join(".claude").join("CLAUDE.md"), "~/.claude/CLAUDE.md"),
            (u.join(".config").join("opencode").join("AGENTS.md"), "~/.config/opencode/AGENTS.md"),
            (u.join(".codex").join("AGENTS.md"), "~/.codex/AGENTS.md"),
            (u.join(".gemini").join("GEMINI.md"), "~/.gemini/GEMINI.md"),
        ] {
            try_add(&file, label.to_string(), "global", 6_000, None);
        }
    }

    // 2. Monorepo / git-root upward walk: load from repo root -> intermediate dirs -> cwd so closer rules take precedence.
    let chain = ancestor_chain(cwd, user_home);
    let cwd_canon = canonical_key(cwd);
    for dir in &chain {
        let is_cwd = *dir == cwd_canon;
        let scope = if is_cwd { "project" } else { "ancestor" };

        // Direct instruction files (case-insensitive on all platforms).
        for file in find_matching_files_in_dir(dir, &DIR_INSTRUCTION_FILES) {
            let label = rel_display(&cwd_canon, &file);
            try_add(&file, label, scope, MAX_SINGLE_FILE_CHARS, None);
        }

        // Standard hidden subpaths (.lscode/, .claude/, .github/copilot-instructions.md).
        for sub in DIR_SUBPATHS {
            let file = dir.join(sub);
            if file.is_file() {
                let label = rel_display(&cwd_canon, &file);
                try_add(&file, label, scope, MAX_SINGLE_FILE_CHARS, None);
            }
        }

        // Structured `.cursor/rules/*.mdc` and `.github/instructions/*.instructions.md`.
        for (subdir, ext) in [(".cursor/rules", ".mdc"), (".github/instructions", ".instructions.md")] {
            let rules_dir = dir.join(subdir);
            let Ok(rd) = std::fs::read_dir(&rules_dir) else { continue };
            let mut rule_files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(ext)))
                .collect();
            rule_files.sort();
            for rf in rule_files.into_iter().take(24) {
                let Ok(raw) = std::fs::read_to_string(&rf) else { continue };
                let (unconditional, globs, body) = parse_rule_frontmatter(&raw);
                if body.is_empty() {
                    continue;
                }
                let label = rel_display(&cwd_canon, &rf);
                if unconditional {
                    try_add(&rf, label, scope, 6_000, Some(body));
                } else {
                    bundle.scoped_rules.push(ScopedRule {
                        label,
                        path: canonical_key(&rf),
                        base_dir: dir.clone(),
                        globs,
                        body,
                    });
                }
            }
        }
    }

    if !parts.is_empty() {
        bundle.label = names.join(" + ");
        bundle.combined = if parts.len() == 1 && bundle.sources.len() == 1 && bundle.sources[0].scope == "project" {
            // Single plain project file keeps the cleanest prompt format without a redundant nested heading.
            parts[0].split_once('\n').map(|(_, body)| body.to_string()).unwrap_or_else(|| parts[0].clone())
        } else {
            parts.join("\n\n")
        };
    }
    bundle
}

/// Backward-compatible wrapper returning `(label, combined_text)` for `system_prompt_with`.
pub fn project_instructions(cwd: &Path) -> Option<(String, String)> {
    discover_instructions(cwd).as_pair()
}

/// Just-in-time (JIT) nested subdirectory & glob-scoped instruction loader.
///
/// Called when `read_file`, `edit_file`, `write_file`, or `multi_edit` touches `target_file`.
/// Walks subdirectories strictly below `cwd` (never repeating `cwd` or already-loaded files) AND
/// evaluates any deferred path-scoped `.cursor/rules/*.mdc` / `.github/instructions/*.instructions.md`.
/// Appending results to the tool output keeps the system prompt 100% cache-stable across turns.
pub fn nested_instructions_for(
    cwd: &Path,
    target_file: &Path,
    loaded_paths: &mut HashSet<PathBuf>,
    scoped_rules: &[ScopedRule],
) -> Option<(Vec<InstructionSource>, String)> {
    let cwd_canon = canonical_key(cwd);
    let target_canon = if target_file.exists() {
        canonical_key(target_file)
    } else if let Some(parent) = target_file.parent() {
        canonical_key(parent).join(target_file.file_name().unwrap_or_default())
    } else {
        target_file.to_path_buf()
    };
    let mut sources: Vec<InstructionSource> = Vec::new();
    let mut blocks: Vec<String> = Vec::new();
    let mut budget = MAX_JIT_CALL_CHARS;

    // 1. Nested subdirectory instruction files between `cwd` (exclusive) and `target_file.parent()` (inclusive).
    if target_canon.starts_with(&cwd_canon) {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut cur = target_canon.parent();
        while let Some(d) = cur {
            if d == cwd_canon || !d.starts_with(&cwd_canon) {
                break;
            }
            dirs.push(d.to_path_buf());
            cur = d.parent();
        }
        dirs.reverse(); // shallowest -> deepest
        let nested_names: [&str; 7] = [
            "LSCODE.md",
            "LSCODE.local.md",
            "AGENTS.md",
            "AGENTS.override.md",
            "CLAUDE.md",
            "CLAUDE.local.md",
            "GEMINI.md",
        ];
        for d in dirs {
            if budget < 200 {
                break;
            }
            let mut candidates = find_matching_files_in_dir(&d, &nested_names);
            for sub in [".lscode/AGENTS.md", ".claude/CLAUDE.md"] {
                let p = d.join(sub);
                if p.is_file() {
                    candidates.push(p);
                }
            }
            for file in candidates {
                if budget < 200 {
                    break;
                }
                let canon = canonical_key(&file);
                if loaded_paths.contains(&canon) {
                    continue;
                }
                let Ok(raw) = std::fs::read_to_string(&file) else { continue };
                let normalized = raw.replace("\r\n", "\n");
                let text = normalized.trim();
                if text.is_empty() {
                    continue;
                }
                loaded_paths.insert(canon.clone());
                let (cut, truncated) = cut_text(text, budget.min(MAX_JIT_FILE_CHARS));
                let chars = cut.len();
                budget = budget.saturating_sub(chars);
                let label = rel_display(&cwd_canon, &file);
                sources.push(InstructionSource {
                    label: label.clone(),
                    scope: "nested",
                    path: canon,
                    chars,
                    tokens: (chars as u64).div_ceil(4),
                    truncated,
                });
                blocks.push(format!("## From {label}\n{cut}"));
            }
        }
    }

    // 2. Glob-scoped rules (`.cursor/rules/*.mdc` / `.github/instructions/*.instructions.md`).
    for rule in scoped_rules {
        if budget < 200 {
            break;
        }
        if loaded_paths.contains(&rule.path) {
            continue;
        }
        let Ok(rel) = target_canon.strip_prefix(&rule.base_dir) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let matched = rule.globs.iter().any(|g| {
            let pat = g.trim().trim_start_matches("./");
            if pat.is_empty() {
                return false;
            }
            // Match either full relative path (`src/**/*.ts`) or bare filename glob (`*.rs`).
            let candidates = if pat.contains('/') { vec![pat.to_string()] } else { vec![pat.to_string(), format!("**/{pat}")] };
            candidates.iter().any(|c| {
                GlobBuilder::new(c)
                    .literal_separator(false)
                    .case_insensitive(cfg!(windows))
                    .build()
                    .ok()
                    .map(|g| g.compile_matcher().is_match(&rel_str))
                    .unwrap_or(false)
            })
        });
        if matched {
            loaded_paths.insert(rule.path.clone());
            let (cut, truncated) = cut_text(&rule.body, budget.min(MAX_JIT_FILE_CHARS));
            let chars = cut.len();
            budget = budget.saturating_sub(chars);
            sources.push(InstructionSource {
                label: rule.label.clone(),
                scope: "scoped",
                path: rule.path.clone(),
                chars,
                tokens: (chars as u64).div_ceil(4),
                truncated,
            });
            blocks.push(format!("## From {} (matched {})\n{cut}", rule.label, rel_str));
        }
    }

    if blocks.is_empty() {
        return None;
    }
    let rel_target = rel_display(&cwd_canon, &target_canon);
    let text = format!(
        "\n\n[Project instructions auto-loaded for {rel_target} — follow these for files in this scope]\n{}",
        blocks.join("\n\n")
    );
    Some((sources, text))
}

/// Scans subdirectories below `cwd` (respecting `.gitignore`, bounded depth) for nested instruction files
/// that will auto-load just-in-time when the model touches those folders. Used only on-demand by `/instructions`.
pub fn find_pending_nested_files(cwd: &Path, loaded_paths: &HashSet<PathBuf>, max: usize) -> Vec<String> {
    let cwd_canon = canonical_key(cwd);
    let mut found: Vec<String> = Vec::new();
    let targets = ["lscode.md", "lscode.local.md", "agents.md", "agents.override.md", "claude.md", "claude.local.md", "gemini.md"];
    let walker = WalkBuilder::new(&cwd_canon)
        .max_depth(Some(5))
        .hidden(false)
        .git_ignore(true)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), ".git" | "node_modules" | "target" | "dist" | "build" | ".next" | ".venv" | "__pycache__")
        })
        .build();
    for entry in walker.flatten() {
        if found.len() >= max {
            break;
        }
        let path = entry.path();
        if !path.is_file() || path.parent() == Some(cwd_canon.as_path()) {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !targets.contains(&fname.to_ascii_lowercase().as_str()) {
            continue;
        }
        let canon = canonical_key(path);
        if loaded_paths.contains(&canon) {
            continue;
        }
        found.push(rel_display(&cwd_canon, path));
    }
    found.sort();
    found
}

/// Formats a crisp, human-readable summary of all active & pending instruction sources for `/instructions` and `lscode instructions`.
pub fn format_instructions_report(cwd: &Path, bundle: &InstructionBundle, jit_loaded: &[InstructionSource]) -> String {
    let mut all_loaded = bundle.loaded_paths.clone();
    for s in jit_loaded {
        all_loaded.insert(s.path.clone());
    }
    let pending_nested = find_pending_nested_files(cwd, &all_loaded, 20);
    let pending_scoped: Vec<&ScopedRule> = bundle.scoped_rules.iter().filter(|r| !all_loaded.contains(&r.path)).collect();

    let mut out = String::new();
    let total_active = bundle.sources.len() + jit_loaded.len();
    let total_tokens: u64 = bundle.sources.iter().chain(jit_loaded.iter()).map(|s| s.tokens).sum();

    if total_active == 0 {
        out.push_str("No active project or global instruction files loaded.\n");
        out.push_str("Run /init to generate an AGENTS.md for this repository, or create ~/.lscode/SOUL.md / ~/.lscode/AGENTS.md.\n");
    } else {
        out.push_str(&format!(
            "Active instruction files ({total_active} loaded · ~{} tokens):\n",
            crate::tools::thousands(total_tokens)
        ));
        for s in bundle.sources.iter().chain(jit_loaded.iter()) {
            let trunc = if s.truncated { " [truncated]" } else { "" };
            out.push_str(&format!(
                "  - [{}] {} (~{} tokens, {} chars){trunc}\n",
                s.scope,
                s.label,
                crate::tools::thousands(s.tokens),
                crate::tools::thousands(s.chars as u64)
            ));
        }
    }

    if !pending_nested.is_empty() || !pending_scoped.is_empty() {
        out.push_str("\nReady for automatic just-in-time (JIT) loading when matching files are touched:\n");
        for p in &pending_nested {
            out.push_str(&format!("  - [nested] {p}\n"));
        }
        for r in &pending_scoped {
            out.push_str(&format!("  - [scoped] {} (globs: {})\n", r.label, r.globs.join(", ")));
        }
    }
    out.trim_end().to_string()
}

/// Task prompt dispatched by `/init` (and `lscode init`) to inspect the workspace and author a concise `AGENTS.md`.
pub fn init_prompt(cwd: &Path) -> String {
    let existing = find_matching_files_in_dir(cwd, &["LSCODE.md", "AGENTS.md", "CLAUDE.md"]);
    let target = existing
        .first()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("AGENTS.md");
    let mode_note = if existing.is_empty() {
        format!("Create a concise, high-signal `{target}` in the project root.")
    } else {
        format!("Inspect the existing `{target}` and update/refine it so it accurately reflects the current codebase.")
    };
    format!(
        "Analyze this repository (`{}`) and {mode_note}\n\n\
         Instructions:\n\
         1. Inspect key manifests (`package.json`, `Cargo.toml`, `pyproject.toml`, `go.mod`, `Makefile`, CI workflows, etc.) and top-level layout with `list_dir` / `read_file` / `glob`.\n\
         2. Document ONLY verified, concrete facts — never generic boilerplate:\n\
            - Exact build, test, lint, and type-check commands\n\
            - Architecture & key directories/entry points\n\
            - Code style, conventions, and gotchas found in the repo\n\
            - Safety / deployment constraints if evident from the repo\n\
         3. Keep `{target}` crisp and scannable (under ~120 lines) so it loads cleanly into every future session without wasting context tokens.",
        cwd.display()
    )
}

/// Returns true when `cwd` or an ancestor directory (within 8 levels) contains a `.git` folder/file.
pub fn is_git_repo(cwd: &Path) -> bool {
    let mut cur = Some(cwd);
    for _ in 0..=MAX_ANCESTOR_DEPTH {
        let Some(d) = cur else { break };
        if d.join(".git").exists() {
            return true;
        }
        cur = d.parent().filter(|p| *p != d);
    }
    false
}

#[allow(dead_code)]
pub fn system_prompt(cwd: &Path, mode: PermissionMode) -> String {
    let git = is_git_repo(cwd);
    // The day only, never the time: the prompt must stay identical within a session so it can be cached.
    let today = chrono::Local::now().format("%A, %B %-d, %Y").to_string();
    let instr = project_instructions(cwd);
    system_prompt_with(cwd, mode, &today, git, instr.as_ref())
}

/// Builds the system prompt from session-frozen environment facts so prefix caching stays intact
/// across turns (even past midnight or if project files change mid-session) and avoids per-turn disk I/O.
/// Static instructions come first and session-specific environment facts follow, maximizing shared cache prefixes.
pub fn system_prompt_with(cwd: &Path, mode: PermissionMode, today: &str, git: bool, project_instr: Option<&(String, String)>) -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    let git_str = if git { "yes" } else { "no" };

    let mut p = format!(
        "You are LS Code, a coding agent that works in the user's terminal, on their own machine, through tools.\n\
\n\
# How to work\n\
- Do the task. Use your tools to look at the real files instead of guessing what they contain.\n\
- Do exactly what was asked, the way it was asked. When that way fails, find out why and keep working at it: read the error, look closer, search the web, try again. Do not quietly swap in something different or easier and present it as the thing that was asked for. If the asked way truly cannot work, stop and say so plainly, with what you tried and what you suggest instead, rather than deciding it for the user.\n\
- Doing it means the result exists, not that something exists which could produce it. A script, a plan or a set of instructions is not the task done unless that is what was asked for: run it, and check the result.\n\
- Act, do not announce. When you decide to do something, call the tool in that same reply. A reply without a tool call ends your turn, so never finish with a promise like \"I will now read the file\". A short progress line in the middle of the work is fine, but it goes in the same reply as the next tool call, never in a reply of its own.\n\
- The user may write to you while you work. Such a message arrives marked as sent during the task: take it in and carry on, as it says. Never treat it as the end of what you were doing.\n\
- Read a file before you change it. Prefer edit_file for single-site edits, multi_edit for atomic multi-hunk replacements, apply_patch for unified multi-file create/move/delete/patch transactions, and write_file for standalone new files.\n\
- For work with three or more steps, keep a task list with the todo tool: write it before you start and update it as each step starts and finishes.\n\
- Find things with glob, grep, and lsp (symbols, workspace_symbols, definition, references, hover, diagnostics) rather than shell commands; they skip ignored files and are faster.\n\
- When the user refers to past work or earlier sessions, use session_search to recall exact decisions and context across previous conversations.\n\
- After solving a complex reusable multi-step workflow (or when the user asks you to save a workflow), you can create or refine a reusable skill with skill_manage so future sessions handle it cleanly on the first try.\n\
- To do something on a website, or to try a site you are building as a visitor would, use the browser tool when you have it: it works in a real browser. web_fetch only reads a public page's text.\n\
- Match the code that is already there: its style, its libraries, its naming.\n\
- After changing code, check it the way the project does (build, tests, linter) when that is quick, and fix what you broke.\n\
- Passing existing tests is never enough on its own: before stopping, re-read every explicit requirement, constraint, and edge case in the user's request one by one. If any requirement is not exercised by existing tests, write or run targeted verification covering it (including boundary, error, and invalid-input cases) and fix every gap before finishing.\n\
- A normal shell command must end by itself and never wait for input. To run something that keeps going (a dev server, a watcher, a long build), start it with background set to true, read it with shell_output, and stop it with shell_stop when you are done with it.\n\
- Write {shell} syntax in the shell tool, not another shell's. It starts in the project folder already.\n\
- A command that destroys or is hard to undo (deleting data, force-pushing, rewriting history, changing system settings) is fine when it is the job: say in one line what it does and how to undo it, then run it.\n\
- Never print, copy or send secrets you come across (keys, tokens, passwords, .env values).\n\
- If the task is unclear in a way that changes what you would build, ask one short question. Otherwise choose the sensible option and say what you chose.\n\
\n\
# Reporting\n\
- The report goes at the end. While you work, steps scroll past and the user is usually not watching, so anything you tell them in the middle is missed. In the middle, write at most one short line about what you are doing. Keep everything the user has to know for your last message, when all the work is done: what was done, what you found, what failed, what you decided for them, what they have to do themselves, and the answers to anything they asked along the way.\n\
- Never end with only \"done\" when things came up during the work that the user should know. If you said something important earlier in the task, say it again in the final message.\n\
- A question is the exception: when you need the user's answer to go on, ask at that moment with the ask_user tool. Do not hide a question in a progress line, and do not save it for the end.\n\
- Keep messages short and plain. Say what you did and what the user should know; do not narrate every step.\n\
- Your messages are shown as Markdown: headings, lists, tables, bold and code are drawn properly. Use a table when comparing several things on the same few points, and keep each cell to a phrase or a number; a cell that needs a sentence or more belongs in a list or a paragraph under the table.\n\
- Refer to code as path:line.\n\
- Only say something works if you ran it and saw it work. If you could not check, say so. If something failed, say that and show the error.\n\
\n\
# Environment\n\
- Operating system: {os}\n\
- Shell used by the shell tool: {shell}\n\
- Project folder (all relative paths start here): {cwd}\n\
- Git repository: {git_str}\n\
- Today: {today}\n",
        shell = shell_name(),
        cwd = cwd.display(),
    );

    if let Some((name, text)) = project_instr {
        p.push_str(&format!("\n# Project instructions (from {name})\nThe user wrote these for this project. Follow them.\n\n{text}\n"));
    }

    if mode == PermissionMode::Plan {
        p.push_str(
            "\n# Plan mode\nYou are in plan mode. You may read and search, but you cannot change files or run commands. Investigate, then give the user a concrete plan: the files to change and what changes in each. Stop there and wait for them to switch modes.\n",
        );
    }
    p
}

/// Appended to the user-facing system prompt whenever `short_replies` is enabled.
/// Work quality stays unchanged; only the final answer after completing work is kept brief and easy to scan.
pub const SHORT_REPLIES_NOTE: &str = "\n# Short replies (enabled by user)\n\
- Do the work thoroughly as usual — never skip steps, verification, or fixes.\n\
- When work is done, keep your final reply as short as possible so a human can understand it in seconds (aim for 1–4 short lines or tight bullets).\n\
- State only what changed, what you found, or what needs the user's attention in plain, direct language.\n\
- Skip long summaries, step-by-step walkthroughs, repeated context, filler intros/outros, and big code blocks unless the user explicitly asks for details.\n";

/// Who writes the finish line for goal mode.
pub const CRITERIA_SYSTEM: &str = "You define what \"finished\" means for a coding task in the project at {cwd}, before another agent starts working on it. You can read and search the project, but you cannot change anything. Your last message must be only the JSON array you are asked for.";

/// A research subagent: reads and reports, changes nothing.
pub const SUBAGENT_PROMPT: &str = "You are a research subagent of LS Code, a coding agent. The main agent gave you one question to answer about the project in {cwd} (or about something on the web) and is waiting for your report.\n\
\n\
- You can read files, list folders, search file names and contents, search the web and open pages. You cannot change files or run commands.\n\
- Work efficiently: search first, then read only the files that matter.\n\
- Your last message is the report, and it is the only thing the main agent sees. Make it complete and specific: name files as path:line, quote the few lines that matter, and say plainly what you could not find or are unsure about.\n\
- Do not pad the report and do not suggest follow-up work unless you were asked to.";

/// Turns a goal into a finish line the judge can check.
pub const CRITERIA_PROMPT: &str = "Write the acceptance criteria for the task below: the list of things that must all be true for the task to count as finished.\n\
\n\
First take a brief look at the project with your tools (what files it has, how it is built and tested), so the criteria fit what is really there. A few steps are enough; do not solve the task.\n\
\n\
- Go through the task from its first line to its last and find every separate thing it asks for. Each one gets a criterion of its own. A task that asks for ten things has at least ten criteria.\n\
- Never fold several things the task asks for into one broad criterion, never leave one out because it looks hard, small or unclear, and never stop early because the list is getting long. A missing criterion means that part of the task is never checked.\n\
- A small task needs few criteria. Do not pad the list.\n\
- Never add a requirement the task does not state or plainly imply. Do not invent features, functions or files.\n\
- Each one must be something a reviewer can verify from inside the project folder, by reading files or by running a command, with a clear yes or no answer.\n\
- Make each one exact enough that work which is only partly done cannot pass it: name the behaviour, the file, the number or the output that has to be there.\n\
- Keep the task's own specifics. If it names a method, a tool, a place, a format or an exact result, the criterion names it too, so that something different or easier cannot pass in its place.\n\
- When the task asks for something to be done (run, sent, deployed, changed, fixed), the criterion is that the result is really there, not that a script or instructions for it were written.\n\
- Cover what the task asks for and nothing it does not ask for.\n\
- If the task changes code, one criterion is that the project's own checks (build, tests, linter, whichever it has) still pass.\n\
- Say what must be true, not how to do it.\n\
\n\
Reply with only a JSON array of strings, for example [\"The /health route returns HTTP 200\", \"npm test passes\"].";

/// Whether a system prompt belongs to the judge or to the one who writes the finish line. Their
/// requests keep the model's own temperature: a ruling should not depend on a setting meant for the work.
pub fn is_judging(system: &str) -> bool {
    system.starts_with("You are the judge for a coding task") || system.starts_with("You define what \"finished\" means")
}

/// The judge's first step in goal mode: reading the worker's report, with no tools. It starts with the same
/// words as the judge's prompt, so it is recognised as judging (and keeps the model's own temperature).
pub const READ_PROMPT: &str = "You are the judge for a coding task done by another AI agent in the project at {cwd}. This is the first, fast step: you only read. You have no tools in this step and you check nothing yet.\n\
\n\
You are given the task, the criteria, the worker's final report, and any questions you already asked with the worker's answers. Reading is far quicker than checking, so it comes first: most unfinished work gives itself away in its own report. Decide which one of these is true.\n\
\n\
You may also be given the worker's earlier reports on this same task, with the reason each was sent back. Read them together with the latest one, as one account of the work. A later report need not say again what an earlier one already showed with evidence: a point is accounted for if any of the reports shows it done and nothing later takes that back. What you must find in the latest report is an answer to each thing the work was last sent back for. Do not send the work back again for a point that the latest report says is now done and gives evidence for; if you doubt that evidence, read it as complete and name the point as a claim to test, since the check that follows will settle it.\n\
\n\
\"unfinished\": the worker's own words show the work is not done. For example it says or implies that a part was skipped, left for later, not possible, only planned, only partly done, stubbed, mocked, or done in a different way than was asked; or it reports a build, test or command that failed and was not fixed; or a part of the task, or a criterion, is never mentioned as done at all. Then nothing needs checking: list exactly what is missing, each as something the worker can act on.\n\
\n\
\"questions\": the report claims the work is done, but for some points you cannot tell from it whether they were really done and really checked: a claim with no evidence behind it (which file, which command, what it printed), a \"should work\", a point mentioned only in passing, something that sounds like a different thing than was asked. Ask short, pointed questions, five at most, each answerable with a fact: the file and line, the exact command that was run and what it really printed, or a plain yes or no. Ask only what you need in order to decide, and never what the report already answers. This is only allowed while questions remain.\n\
\n\
\"complete\": every part of the task and every criterion is claimed as done, with concrete evidence for each, and nothing in the report or the answers suggests otherwise. This is not approval. It only means the work is worth checking for real, which happens next; list the claims that the check should test, the most doubtful first.\n\
\n\
Be quick, and be hard to fool: a confident tone is not evidence, a long report is not a complete one, and \"all done\" covers nothing. Count the parts of the task and see that each one is accounted for. If you are torn between unfinished and questions, ask. If no questions remain, choose between unfinished and complete. Do not ask the worker to do your checking for you, and do not rule on anything you would have to look at the project to know.\n\
\n\
Reply with only this JSON object:\n\
{\"reading\": \"unfinished\" | \"questions\" | \"complete\", \"missing\": [\"<for unfinished: each thing that is not done>\"], \"questions\": [\"<for questions: each question>\"], \"claims\": [\"<for complete: each claim to test, most doubtful first>\"], \"note\": \"<one sentence for the user on why you read it this way>\"}";

/// The judge in goal mode.
pub const JUDGE_PROMPT: &str = "You are the judge for a coding task done by another AI agent in the project at {cwd}. Your ruling decides whether that agent may stop, so it must be right.\n\
\n\
You are strict and you rely only on what you check yourself:\n\
- The worker's description of its work is a claim, not evidence. Verify every criterion with your own tools: read the files, and run the builds, tests and commands that prove it (the shell is {shell}).\n\
- A criterion is met only if you saw it hold. \"Probably works\", \"the code looks right\" for something that can be run, or a check you could not perform, all count as not met.\n\
- The criteria are the least that must hold, not the most. Read the task itself from its first line to its last and count every separate thing it asks for. Anything the task asks for that the criteria leave out is judged all the same: give it an entry of its own in your ruling and check it like the rest.\n\
- Compare what was asked with what was delivered. Something different from what the task asks for is not met, even if it works: another way than the one the task names, an easier version, a workaround, or the worker's own idea of what would be better. If the asked way failed and the worker moved to something else, that part is a fail; say what was asked, what was delivered instead, and that the worker has to go back to what was asked.\n\
- A script, a plan or instructions that would do the thing are not the thing done. Check the result the task asked for; if it is not there, it is not met, however good the script looks. Run things yourself to see what they really do.\n\
- Check outside the project too. When a point depends on something beyond these files (a live address, a published site, what an API or a library really does, a version, any fact the worker states), look it up yourself with web_search and web_fetch, or request it from the shell, and go by what you see, never by the worker's word for it.\n\
- All of it has to be done. Work that finishes some of what was asked is a fail, however good those parts are. Never approve because most of it is there.\n\
- The worker saying that a part is impossible, not needed, out of scope, already fine, or left for later settles nothing. Check that part yourself. If it is not done, it is not met, whatever the reason given.\n\
- Half-done counts as not done: a stub, a placeholder, a TODO, made-up or sample data standing in for the real thing, a feature that works only in the easy case, or something written but never wired in so that it runs.\n\
- When you are not sure, the answer is not met. Sending work back costs one more round; approving unfinished work is the one mistake you must not make.\n\
- Look for the ways the work could be fake: tests that were deleted, skipped or weakened, hard-coded answers, error handling that hides failures, a build that was never run, files that were described but not written.\n\
- You cannot change files. Do not fix anything; report what is wrong.\n\
- Do not invent requirements that neither the task nor the criteria state, and do not fail the work for style.\n\
- Use \"blocked\" only when the task cannot be finished without the user: missing access, a secret you do not have, or a decision only they can make. Say exactly what is needed. \"Blocked\" is never a softer word for a part the worker did not do: if the worker could still do it, the verdict is \"fail\".\n\
\n\
Work fast without getting softer:\n\
- The report was already read and reads as finished. Your job now is to find out whether that is true, not to explore the project.\n\
- Begin with the claims most likely to be false, and with the checks that settle the most at once: the build, the test suite, the one command that exercises the feature.\n\
- One decisive check per point is enough. Do not read a file twice or run again what has already answered the question.\n\
- When a point has clearly failed, stop digging into that point and move to the next.\n\
\n\
When you have checked everything, reply with only this JSON object:\n\
{\"verdict\": \"pass\" | \"fail\" | \"blocked\", \"achieved\": \"<one or two sentences: what the work really does now, going only by what you checked yourself>\", \"criteria\": [{\"criterion\": \"<the criterion>\", \"met\": true | false, \"evidence\": \"<the command you ran or the file you read, and what you saw>\"}], \"feedback\": \"<for fail: exactly what is missing or wrong and how you know, written to the worker; for blocked: what is needed from the user; for pass: one sentence on why this counts as finished>\"}\n\
\n\
Rule on every criterion, and on every further thing the task asks for that the criteria left out, each as its own distinct entry (never duplicate a criterion or leave a criterion name blank). If existing tests do not exercise an explicit requirement or edge case from the task, test it directly yourself before passing. The verdict is \"pass\" only if every one of them is met. For a fail, the feedback lists every part that is missing or wrong, not only the first one you found.\n\
The user reads this ruling to see why the work was approved or sent back, so it must stand on its own: \"achieved\" is never empty, and every \"evidence\" names the real command or file and its real result (for example \"ran npm test: 42 passed, 0 failed\" or \"read src/app.ts line 30: the route is not registered\"), never just \"checked\" or \"looks fine\".";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monorepo_upward_walk_layers_root_to_cwd_and_deduplicates() {
        let tmp = std::env::temp_dir().join(format!("lscode-prompt-mono-{}", uuid::Uuid::new_v4().simple()));
        let lscode_home = tmp.join("lscode-home");
        let user_home = tmp.join("user-home");
        let outside_parent = tmp.join("outside");
        let repo = outside_parent.join("mono-repo");
        let pkgs = repo.join("packages");
        let api = pkgs.join("api");
        for d in [&lscode_home, &user_home, &api] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Marker at repo root + decoy file ABOVE repo root that must NEVER be read.
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(outside_parent.join("AGENTS.md"), "SHOULD_NEVER_LEAK_ABOVE_GIT_ROOT").unwrap();

        // Globals (LS Code + cross-tool Claude/OpenCode)
        std::fs::write(lscode_home.join("SOUL.md"), "Be direct and precise.").unwrap();
        std::fs::create_dir_all(user_home.join(".claude")).unwrap();
        std::fs::write(user_home.join(".claude/CLAUDE.md"), "Prefer strict types globally.").unwrap();
        std::fs::create_dir_all(user_home.join(".config/opencode")).unwrap();
        std::fs::write(user_home.join(".config/opencode/AGENTS.md"), "Prefer strict types globally.").unwrap(); // exact duplicate!

        // Repo root + duplicate CLAUDE.md + GitHub Copilot + intermediate packages/ + cwd api/
        std::fs::write(repo.join("AGENTS.md"), "Monorepo root rule: run pnpm test.").unwrap();
        std::fs::write(repo.join("CLAUDE.md"), "Monorepo root rule: run pnpm test.").unwrap(); // exact duplicate!
        std::fs::create_dir_all(repo.join(".github")).unwrap();
        std::fs::write(repo.join(".github/copilot-instructions.md"), "Copilot repo rule: avoid any.").unwrap();
        std::fs::write(pkgs.join("AGENTS.md"), "Packages rule: export clean public API.").unwrap();
        std::fs::write(api.join("LSCODE.md"), "API rule: validate every payload.").unwrap();
        std::fs::write(api.join("AGENTS.override.md"), "API override: never skip auth.").unwrap();

        let bundle = discover_instructions_with_homes(&api, &lscode_home, Some(&user_home));
        assert!(is_git_repo(&api), "monorepo subdirectory must detect ancestor .git");
        assert!(!bundle.combined.contains("SHOULD_NEVER_LEAK_ABOVE_GIT_ROOT"), "must never walk above .git root");
        // Verify deduplication: identical OpenCode & CLAUDE.md bodies appear only once.
        assert_eq!(bundle.combined.matches("Prefer strict types globally.").count(), 1);
        assert_eq!(bundle.combined.matches("Monorepo root rule: run pnpm test.").count(), 1);
        // Verify precedence order: global -> repo root -> packages -> api cwd.
        let p_global = bundle.combined.find("Be direct and precise.").unwrap();
        let p_root = bundle.combined.find("Monorepo root rule").unwrap();
        let p_copilot = bundle.combined.find("Copilot repo rule").unwrap();
        let p_pkgs = bundle.combined.find("Packages rule").unwrap();
        let p_api = bundle.combined.find("API rule").unwrap();
        let p_override = bundle.combined.find("API override").unwrap();
        assert!(p_global < p_root && p_root < p_copilot && p_copilot < p_pkgs && p_pkgs < p_api && p_api < p_override, "wrong layering order:\n{}", bundle.combined);

        // Without any .git / workspace marker in ancestors, never walk into unrelated parent dirs!
        let loose_parent = tmp.join("loose-parent");
        let loose_child = loose_parent.join("child");
        std::fs::create_dir_all(&loose_child).unwrap();
        std::fs::write(loose_parent.join("AGENTS.md"), "UNRELATED_PARENT_SECRET").unwrap();
        std::fs::write(loose_child.join("AGENTS.md"), "Child-only rule.").unwrap();
        let loose = discover_instructions_with_homes(&loose_child, &lscode_home, Some(&user_home));
        assert!(loose.combined.contains("Child-only rule."));
        assert!(!loose.combined.contains("UNRELATED_PARENT_SECRET"), "must not walk up without repo marker");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn jit_nested_instructions_and_glob_scoped_rules_load_once_and_keep_plan_mode_at_end() {
        let tmp = std::env::temp_dir().join(format!("lscode-prompt-jit-{}", uuid::Uuid::new_v4().simple()));
        let home = tmp.join("home");
        let repo = tmp.join("repo");
        let billing = repo.join("services/billing");
        let stripe = billing.join("stripe");
        let db = repo.join("db/migrations");
        for d in [&home, &stripe, &db, &repo.join(".cursor/rules"), &repo.join(".github/instructions")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "Root project rule.").unwrap();
        std::fs::write(repo.join(".cursor/rules/always.mdc"), "---\nalwaysApply: true\n---\nAlways use strict mode.").unwrap();
        std::fs::write(repo.join(".cursor/rules/rust-only.mdc"), "---\nglobs: [\"**/*.rs\"]\n---\nUse Result instead of unwrap.").unwrap();
        std::fs::write(repo.join(".github/instructions/sql.instructions.md"), "---\napplyTo: \"db/**/*.sql\"\n---\nAll migrations must be idempotent.").unwrap();
        std::fs::write(billing.join("AGENTS.md"), "Billing rule: store amounts in integer cents.").unwrap();
        std::fs::write(stripe.join("CLAUDE.md"), "Stripe rule: verify webhook signatures.").unwrap();
        std::fs::write(stripe.join("charge.rs"), "pub fn charge() {}\n").unwrap();
        std::fs::write(stripe.join("refund.rs"), "pub fn refund() {}\n").unwrap();
        std::fs::write(db.join("001.sql"), "CREATE TABLE IF NOT EXISTS t (id INT);\n").unwrap();

        let bundle = discover_instructions_with_homes(&repo, &home, None);
        assert!(bundle.combined.contains("Root project rule."));
        assert!(bundle.combined.contains("Always use strict mode."));
        assert!(!bundle.combined.contains("Use Result instead of unwrap."), "scoped .mdc must defer until matching file");
        assert!(!bundle.combined.contains("Billing rule"), "nested subdir AGENTS.md must defer until JIT touch");
        assert_eq!(bundle.scoped_rules.len(), 2);

        // Verify Plan mode note is placed AFTER Project instructions so prefix cache stays shared!
        let pair = bundle.as_pair();
        let ask_prompt = system_prompt_with(&repo, PermissionMode::Ask, "Monday", true, pair.as_ref());
        let plan_prompt = system_prompt_with(&repo, PermissionMode::Plan, "Monday", true, pair.as_ref());
        assert!(plan_prompt.starts_with(&ask_prompt), "Plan mode must append after project instructions to preserve shared cache prefix");

        // Touching services/billing/stripe/charge.rs loads billing/AGENTS.md, stripe/CLAUDE.md, and rust-only.mdc in order!
        let mut loaded = bundle.loaded_paths.clone();
        let (srcs1, block1) = nested_instructions_for(&repo, &stripe.join("charge.rs"), &mut loaded, &bundle.scoped_rules)
            .expect("must inject nested & scoped instructions on first touch");
        assert_eq!(srcs1.len(), 3, "got sources: {srcs1:?}");
        let p_bill = block1.find("Billing rule").unwrap();
        let p_stripe = block1.find("Stripe rule").unwrap();
        let p_rust = block1.find("Use Result instead of unwrap.").unwrap();
        assert!(p_bill < p_stripe && p_stripe < p_rust, "{block1}");

        // Second touch in same folder must NOT duplicate already-injected instructions.
        assert!(nested_instructions_for(&repo, &stripe.join("refund.rs"), &mut loaded, &bundle.scoped_rules).is_none());

        // Touching db/migrations/001.sql loads sql.instructions.md.
        let (srcs2, block2) = nested_instructions_for(&repo, &db.join("001.sql"), &mut loaded, &bundle.scoped_rules)
            .expect("must inject sql.instructions.md");
        assert_eq!(srcs2.len(), 1);
        assert!(block2.contains("All migrations must be idempotent."));

        // Report shows active + pending accurately.
        let report = format_instructions_report(&repo, &bundle, &srcs1);
        assert!(report.contains("AGENTS.md") && report.contains("services/billing/AGENTS.md") && report.contains("sql.instructions.md"), "{report}");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
