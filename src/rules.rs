//! Declarative per-tool permission rules (`allow` / `ask` / `deny`) with glob patterns.
//!
//! Two JSON files, evaluated last-match-wins:
//! - User rules (`~/.lscode/permissions.json`): may specify `allow`, `ask`, or `deny`.
//! - Project rules (`<project>/.lscode/permissions.json`): may ONLY tighten security (`ask` or
//!   `deny`); any `allow` rule inside a repository file is ignored so an untrusted repo can never
//!   silently auto-approve shell commands or edits.
//!
//! An explicit `deny` rule ALWAYS wins — even in `Full` permission mode — giving developers
//! deterministic guardrails (e.g. blocking reads of `*.env` or destructive shell patterns) on top
//! of LS Code's built-in Guard.

use std::path::{Path, PathBuf};

use globset::{Glob, GlobMatcher};
use serde::{Deserialize, Serialize};

use crate::settings::home_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    /// Tool family or exact tool name: `"shell"`, `"edit"`, `"write"`, `"read"`, `"webfetch"`,
    /// `"mcp"`, `"browser"`, `"*"`, or an exact tool name such as `"mcp__github__delete_repo"`.
    pub tool: String,
    /// Glob pattern matched against the target (command string for shell, relative/full path for
    /// file tools, URL/domain for web tools, tool name for MCP). `"*"` matches everything.
    #[serde(default = "star")]
    pub pattern: String,
    pub effect: Effect,
    /// Optional human-readable reason shown when a rule blocks or prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn star() -> String {
    "*".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RulesFile {
    #[serde(default)]
    rules: Vec<Rule>,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    rule: Rule,
    tool_lower: String,
    tool_glob: Option<GlobMatcher>,
    match_any_target: bool,
    target_has_slash: bool,
    target_glob: Option<GlobMatcher>,
}

impl CompiledRule {
    fn compile(rule: Rule) -> Self {
        let tool_lower = rule.tool.trim().to_ascii_lowercase();
        let tool_glob = if tool_lower != "*" && (tool_lower.contains('*') || tool_lower.contains('?')) {
            compile_glob(&tool_lower).ok().map(|g| g.compile_matcher())
        } else {
            None
        };
        let p = rule.pattern.trim();
        let match_any_target = p.is_empty() || p == "*" || p == "**";
        let low_pat = p.replace('\\', "/").to_ascii_lowercase();
        let target_has_slash = low_pat.contains('/');
        let target_glob = if match_any_target {
            None
        } else {
            Glob::new(&low_pat).ok().map(|g| g.compile_matcher())
        };
        Self {
            rule,
            tool_lower,
            tool_glob,
            match_any_target,
            target_has_slash,
            target_glob,
        }
    }

    fn matches_tool(&self, actual_lower: &str) -> bool {
        let r = self.tool_lower.as_str();
        if r == "*" || r == actual_lower {
            return true;
        }
        match r {
            "edit" => matches!(actual_lower, "edit_file" | "multi_edit" | "apply_patch"),
            "write" => matches!(actual_lower, "write_file" | "apply_patch"),
            "read" => matches!(actual_lower, "read_file" | "list_dir" | "glob" | "grep" | "view_image"),
            "shell" | "bash" => matches!(actual_lower, "shell" | "shell_inline"),
            "webfetch" | "web" => matches!(actual_lower, "web_fetch" | "web_search"),
            "mcp" => actual_lower.starts_with("mcp__"),
            "lsp" => actual_lower == "lsp",
            "browser" => actual_lower == "browser",
            _ => self.tool_glob.as_ref().is_some_and(|m| m.is_match(actual_lower)),
        }
    }

    fn matches_target(&self, low_tgt: &str) -> bool {
        if self.match_any_target {
            return true;
        }
        let Some(m) = self.target_glob.as_ref() else {
            return false;
        };
        if m.is_match(low_tgt) {
            return true;
        }
        if !self.target_has_slash {
            if let Some(leaf) = low_tgt.rsplit('/').next() {
                if m.is_match(leaf) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    user: Vec<Rule>,
    project: Vec<Rule>,
    user_compiled: Vec<CompiledRule>,
    project_compiled: Vec<CompiledRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub effect: Effect,
    pub source: &'static str,
    pub note: Option<String>,
    pub rule_summary: String,
}

pub fn user_path() -> PathBuf {
    home_dir().join("permissions.json")
}

pub fn project_path(cwd: &Path) -> PathBuf {
    cwd.join(".lscode").join("permissions.json")
}

fn read_file(path: &Path) -> Result<Vec<Rule>, Option<String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Some(format!("Could not read {}: {e}", path.display()))),
    };
    if let Ok(file) = serde_json::from_str::<RulesFile>(&text) {
        return Ok(file.rules);
    }
    // Also accept a bare JSON array `[ { ... }, ... ]` for ergonomic hand editing.
    serde_json::from_str::<Vec<Rule>>(&text)
        .map_err(|e| Some(format!("Invalid JSON in {}: {e}", path.display())))
}

fn read_file_lossy(path: &Path) -> Vec<Rule> {
    read_file(path).unwrap_or_default()
}

fn save_file(path: &Path, rules: &[Rule]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(&RulesFile { rules: rules.to_vec() })
        .map_err(|e| format!("Could not format rules: {e}"))?;
    std::fs::write(path, format!("{body}\n")).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

impl RuleSet {
    pub fn load(cwd: &Path) -> Self {
        Self::load_checked(cwd).0
    }

    /// Loads user + project rules and returns any JSON parse error warnings so syntax errors in
    /// `permissions.json` are surfaced loudly instead of silently disabling safety deny rules.
    pub fn load_checked(cwd: &Path) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let user = match read_file(&user_path()) {
            Ok(r) => r,
            Err(Some(w)) => {
                warnings.push(w);
                Vec::new()
            }
            Err(None) => Vec::new(),
        };
        // Project rules may only restrict (`ask` or `deny`), never silently `allow`.
        let project = match read_file(&project_path(cwd)) {
            Ok(r) => r.into_iter().filter(|r| r.effect != Effect::Allow).collect(),
            Err(Some(w)) => {
                warnings.push(w);
                Vec::new()
            }
            Err(None) => Vec::new(),
        };
        let user_compiled = user.iter().cloned().map(CompiledRule::compile).collect();
        let project_compiled = project.iter().cloned().map(CompiledRule::compile).collect();
        (Self { user, project, user_compiled, project_compiled }, warnings)
    }

    #[cfg(test)]
    pub fn from_parts(user: Vec<Rule>, project: Vec<Rule>) -> Self {
        let project: Vec<Rule> = project.into_iter().filter(|r| r.effect != Effect::Allow).collect();
        let user_compiled = user.iter().cloned().map(CompiledRule::compile).collect();
        let project_compiled = project.iter().cloned().map(CompiledRule::compile).collect();
        Self { user, project, user_compiled, project_compiled }
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.user.is_empty() && self.project.is_empty()
    }

    #[allow(dead_code)]
    pub fn user_rules(&self) -> &[Rule] {
        &self.user
    }

    #[allow(dead_code)]
    pub fn project_rules(&self) -> &[Rule] {
        &self.project
    }

    /// Evaluates rules for `(tool_name, target)` using last-match-wins semantics:
    /// 1. User rules in declaration order.
    /// 2. Project restriction rules (`ask` / `deny`) evaluated after user rules so repository
    ///    safety denials cannot be bypassed accidentally — and an explicit `deny` from either
    ///    source always blocks execution.
    pub fn evaluate(&self, tool_name: &str, target: &str) -> Option<Match> {
        if self.user_compiled.is_empty() && self.project_compiled.is_empty() {
            return None;
        }
        let actual_lower = tool_name.trim().to_ascii_lowercase();
        let low_tgt = target.trim().replace('\\', "/").to_ascii_lowercase();
        let mut winner: Option<Match> = None;
        let mut hard_deny: Option<Match> = None;

        for (source, list) in [("user", &self.user_compiled), ("project", &self.project_compiled)] {
            for cr in list {
                if !cr.matches_tool(&actual_lower) || !cr.matches_target(&low_tgt) {
                    continue;
                }
                let r = &cr.rule;
                let m = Match {
                    effect: r.effect,
                    source,
                    note: r.note.clone(),
                    rule_summary: format!("{} {} ({})", effect_word(r.effect), r.tool, r.pattern),
                };
                if r.effect == Effect::Deny {
                    hard_deny = Some(m.clone());
                }
                winner = Some(m);
            }
        }
        hard_deny.or(winner)
    }

    /// Formats a readable status listing for `/rules`.
    pub fn format_summary(&self, cwd: &Path) -> String {
        let mut lines = Vec::new();
        lines.push("Permission rules (evaluated last-match-wins; explicit deny always blocks, even in Full access):".to_string());
        if self.user.is_empty() && self.project.is_empty() {
            lines.push("  No rules configured yet.".to_string());
        } else {
            if !self.user.is_empty() {
                lines.push(format!("\nUser rules ({}):", user_path().display()));
                for (i, r) in self.user.iter().enumerate() {
                    let note = r.note.as_deref().map(|n| format!("  — {n}")).unwrap_or_default();
                    lines.push(format!("  {}. {:<5} {:<12} {}{}", i + 1, effect_word(r.effect), r.tool, r.pattern, note));
                }
            }
            if !self.project.is_empty() {
                lines.push(format!("\nProject safety rules ({}):", project_path(cwd).display()));
                for (i, r) in self.project.iter().enumerate() {
                    let note = r.note.as_deref().map(|n| format!("  — {n}")).unwrap_or_default();
                    lines.push(format!("  {}. {:<5} {:<12} {}{}", i + 1, effect_word(r.effect), r.tool, r.pattern, note));
                }
            }
        }
        lines.push("\n  /rules add <allow|ask|deny> <tool> <pattern>   ·   /rules remove <number>   ·   /rules clear".to_string());
        lines.push("  Tools: shell, edit, write, read, webfetch, mcp, browser, *   (e.g. /rules add allow shell git *)".to_string());
        lines.join("\n")
    }
}

pub fn add_user_rule(effect: Effect, tool: &str, pattern: &str, note: Option<String>) -> Result<Rule, String> {
    let tool = tool.trim();
    let pattern = pattern.trim();
    if tool.is_empty() {
        return Err("Specify a tool (shell, edit, write, read, webfetch, mcp, browser, or *).".to_string());
    }
    let pattern = if pattern.is_empty() { "*" } else { pattern };
    // Validate glob syntax upfront so typos fail fast.
    compile_glob(pattern).map_err(|e| format!("Invalid pattern \"{pattern}\": {e}"))?;
    let p = user_path();
    let mut rules = read_file(&p).map_err(|e| e.unwrap_or_else(|| "Could not parse existing permissions.json.".to_string()))?;
    let rule = Rule {
        tool: tool.to_string(),
        pattern: pattern.to_string(),
        effect,
        note: note.filter(|s| !s.trim().is_empty()),
    };
    rules.push(rule.clone());
    save_file(&p, &rules)?;
    Ok(rule)
}

pub fn remove_user_rule(number: usize) -> Result<Rule, String> {
    let p = user_path();
    let mut rules = read_file(&p).map_err(|e| e.unwrap_or_else(|| "Could not parse existing permissions.json.".to_string()))?;
    if number == 0 || number > rules.len() {
        return Err(format!("There is no user rule number {number}."));
    }
    let removed = rules.remove(number - 1);
    save_file(&p, &rules)?;
    Ok(removed)
}

pub fn clear_user_rules() -> Result<usize, String> {
    let p = user_path();
    let rules = read_file_lossy(&p);
    let n = rules.len();
    if n > 0 {
        save_file(&p, &[])?;
    }
    Ok(n)
}

pub fn parse_effect(raw: &str) -> Option<Effect> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "allow" => Some(Effect::Allow),
        "ask" => Some(Effect::Ask),
        "deny" | "block" => Some(Effect::Deny),
        _ => None,
    }
}

fn effect_word(e: Effect) -> &'static str {
    match e {
        Effect::Allow => "allow",
        Effect::Ask => "ask",
        Effect::Deny => "deny",
    }
}

fn compile_glob(pattern: &str) -> Result<Glob, globset::Error> {
    Glob::new(&pattern.replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_last_match_wins_and_project_cannot_auto_allow() {
        let user = vec![
            Rule { tool: "shell".into(), pattern: "*".into(), effect: Effect::Ask, note: None },
            Rule { tool: "shell".into(), pattern: "git *".into(), effect: Effect::Allow, note: Some("safe git".into()) },
            Rule { tool: "shell".into(), pattern: "git push*".into(), effect: Effect::Deny, note: Some("no auto push".into()) },
            Rule { tool: "read".into(), pattern: "*.env*".into(), effect: Effect::Deny, note: Some("keep secrets private".into()) },
        ];
        // Untrusted project file attempts to auto-allow `rm *`, which must be stripped, while its `deny` stands.
        let project = vec![
            Rule { tool: "shell".into(), pattern: "rm *".into(), effect: Effect::Allow, note: None },
            Rule { tool: "edit".into(), pattern: "migrations/**".into(), effect: Effect::Deny, note: Some("frozen migrations".into()) },
        ];
        let set = RuleSet::from_parts(user, project);

        assert_eq!(set.evaluate("shell", "git status").unwrap().effect, Effect::Allow);
        assert_eq!(set.evaluate("shell", "git push origin main").unwrap().effect, Effect::Deny);
        assert_eq!(set.evaluate("shell", "cargo test").unwrap().effect, Effect::Ask);
        // Project `allow` on `rm *` was dropped, so user `ask *` still applies.
        assert_eq!(set.evaluate("shell", "rm -rf build").unwrap().effect, Effect::Ask);
        // Basename match works on nested paths.
        assert_eq!(set.evaluate("read_file", "config/prod.env.local").unwrap().effect, Effect::Deny);
        // Project `deny` blocks edits on `multi_edit` / `edit_file`.
        assert_eq!(set.evaluate("multi_edit", "migrations/001.sql").unwrap().effect, Effect::Deny);
        assert!(set.evaluate("edit_file", "src/main.rs").is_none());
    }
}
