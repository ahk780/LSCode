//! Memory: short facts LS Code keeps between sessions.
//!
//! Two plain text files, one line per fact: `<project>/.lscode/memory.md` for things about this
//! project and `~/.lscode/memory.md` for things about the user. Both are added to the model's
//! instructions at the start of every session. The model adds facts with the `remember` tool; the
//! user sees and edits them with `/memory`, or by opening the files.

use std::path::{Path, PathBuf};

use crate::settings::home_dir;

const MAX_FACT_CHARS: usize = 300;
const MAX_FACTS: usize = 200;
const MAX_PROMPT_CHARS: usize = 6000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scope {
    Project,
    Personal,
}

pub fn path(scope: Scope, cwd: &Path) -> PathBuf {
    match scope {
        Scope::Project => cwd.join(".lscode").join("memory.md"),
        Scope::Personal => home_dir().join("memory.md"),
    }
}

pub fn facts(scope: Scope, cwd: &Path) -> Vec<String> {
    std::fs::read_to_string(path(scope, cwd))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().trim_start_matches(['-', '*']).trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

fn save(scope: Scope, cwd: &Path, facts: &[String]) -> Result<(), String> {
    let p = path(scope, cwd);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    let body: String = facts.iter().map(|f| format!("- {f}\n")).collect();
    std::fs::write(&p, body).map_err(|e| format!("Could not write {}: {e}", p.display()))
}

/// Adds a fact. Returns false when the same fact is already there.
pub fn add(scope: Scope, cwd: &Path, fact: &str) -> Result<bool, String> {
    // One line, no list marker of its own, and short enough to stay a fact rather than a document.
    let fact: String = fact.split_whitespace().collect::<Vec<_>>().join(" ");
    let fact = fact.trim_start_matches(['-', '*']).trim();
    if fact.is_empty() {
        return Err("There is nothing to remember.".to_string());
    }
    let fact: String = fact.chars().take(MAX_FACT_CHARS).collect();
    let mut all = facts(scope, cwd);
    if all.iter().any(|f| f.eq_ignore_ascii_case(&fact)) {
        return Ok(false);
    }
    all.push(fact);
    // The oldest facts make room when the list is full.
    if all.len() > MAX_FACTS {
        all.drain(..all.len() - MAX_FACTS);
    }
    save(scope, cwd, &all)?;
    Ok(true)
}

/// Removes the fact at `number` (starting at 1) and returns it.
pub fn forget(scope: Scope, cwd: &Path, number: usize) -> Result<String, String> {
    let mut all = facts(scope, cwd);
    if number == 0 || number > all.len() {
        return Err(format!("There is no fact number {number}."));
    }
    let gone = all.remove(number - 1);
    save(scope, cwd, &all)?;
    Ok(gone)
}

/// The part of the instructions that carries what is remembered, and says when to add to it.
#[allow(dead_code)]
pub fn prompt_section(cwd: &Path) -> String {
    prompt_section_for(cwd, true)
}

/// Same as [`prompt_section`], omitting the remember-tool header when the session cannot save memories
/// (workers, one-shot runs, and crew robots) and returning empty when no facts exist.
pub fn prompt_section_for(cwd: &Path, allow_remember: bool) -> String {
    let project = facts(Scope::Project, cwd);
    let personal = facts(Scope::Personal, cwd);
    if !allow_remember && project.is_empty() && personal.is_empty() {
        return String::new();
    }
    let mut s = if allow_remember {
        String::from(
            "\n# Memory\nYou keep a few facts between sessions. When the user states a lasting preference, or you learn something about this project that will matter in later sessions (how it is built or tested, a convention, a decision and its reason), save it with the remember tool in one short sentence. Do not save secrets, things that are obvious from the code, or details that only matter for the current task.\n",
        )
    } else {
        String::from("\n# Memory\nFacts remembered from earlier sessions:\n")
    };
    let mut used = 0usize;
    for (title, list) in [("About this project", &project), ("About the user", &personal)] {
        if list.is_empty() {
            continue;
        }
        s.push_str(&format!("\n{title}:\n"));
        // The newest facts are kept when there are too many to fit.
        let mut kept: Vec<&String> = Vec::new();
        for f in list.iter().rev() {
            if used + f.len() > MAX_PROMPT_CHARS {
                break;
            }
            used += f.len();
            kept.push(f);
        }
        for f in kept.iter().rev() {
            s.push_str(&format!("- {f}\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_are_added_once_listed_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("lscode-memory-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(add(Scope::Project, &dir, "  Tests run with\n  `cargo test`  ").unwrap());
        assert!(!add(Scope::Project, &dir, "tests run with `cargo test`").unwrap(), "the same fact is not stored twice");
        assert!(add(Scope::Project, &dir, "- Use tabs").unwrap());
        assert_eq!(facts(Scope::Project, &dir), vec!["Tests run with `cargo test`", "Use tabs"]);
        assert!(prompt_section(&dir).contains("About this project:\n- Tests run with `cargo test`\n- Use tabs"));
        assert_eq!(forget(Scope::Project, &dir, 1).unwrap(), "Tests run with `cargo test`");
        assert!(forget(Scope::Project, &dir, 5).is_err());
        assert_eq!(facts(Scope::Project, &dir), vec!["Use tabs"]);
        assert!(add(Scope::Project, &dir, "   ").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
