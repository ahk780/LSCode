//! Runbooks: tasks worth keeping, saved as plain text and run again by name.
//!
//! One file per runbook: `<project>/.lscode/runbooks/<name>.md` (shared with the project) or
//! `~/.lscode/runbooks/<name>.md` (the user's own, everywhere). `/run <name>` sends its text as a task.

use std::path::{Path, PathBuf};

use crate::settings::home_dir;

pub struct Runbook {
    pub name: String,
    /// The first line, for listing.
    pub about: String,
    pub personal: bool,
}

fn dirs(cwd: &Path) -> [(PathBuf, bool); 2] {
    [(cwd.join(".lscode").join("runbooks"), false), (home_dir().join("runbooks"), true)]
}

pub fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || ["save", "delete", "me"].contains(&name.as_str()) {
        return Err("A runbook name is up to 40 letters, digits, - or _ (and not save, delete or me).".to_string());
    }
    Ok(name)
}

/// Every runbook, the project's first. A project runbook hides a personal one with the same name.
pub fn list(cwd: &Path) -> Vec<Runbook> {
    let mut out: Vec<Runbook> = Vec::new();
    for (dir, personal) in dirs(cwd) {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut found: Vec<Runbook> = entries
            .flatten()
            .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false))
            .filter_map(|e| {
                let name = e.path().file_stem()?.to_string_lossy().to_string();
                let text = std::fs::read_to_string(e.path()).ok()?;
                let about = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().trim_start_matches('#').trim().to_string();
                Some(Runbook { name, about, personal })
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        for r in found {
            if !out.iter().any(|o| o.name == r.name) {
                out.push(r);
            }
        }
    }
    out
}

pub fn load(cwd: &Path, name: &str) -> Result<String, String> {
    let name = check_name(name)?;
    for (dir, _) in dirs(cwd) {
        if let Ok(text) = std::fs::read_to_string(dir.join(format!("{name}.md"))) {
            if !text.trim().is_empty() {
                return Ok(text.trim().to_string());
            }
        }
    }
    Err(format!("There is no runbook called \"{name}\". Type /run to see them."))
}

pub fn save(cwd: &Path, name: &str, text: &str, personal: bool) -> Result<PathBuf, String> {
    let name = check_name(name)?;
    if text.trim().is_empty() {
        return Err("There is nothing to save.".to_string());
    }
    let dir = &dirs(cwd)[personal as usize].0;
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = dir.join(format!("{name}.md"));
    std::fs::write(&path, format!("{}\n", text.trim())).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn delete(cwd: &Path, name: &str) -> Result<(), String> {
    let name = check_name(name)?;
    for (dir, _) in dirs(cwd) {
        let path = dir.join(format!("{name}.md"));
        if path.is_file() {
            return std::fs::remove_file(&path).map_err(|e| format!("Could not delete {}: {e}", path.display()));
        }
    }
    Err(format!("There is no runbook called \"{name}\"."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runbooks_are_saved_listed_loaded_and_deleted() {
        let dir = std::env::temp_dir().join(format!("lscode-runbook-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(save(&dir, "Bad Name", "x", false).is_err() && save(&dir, "save", "x", false).is_err());
        save(&dir, "Release", "# Cut a release\nBump the version, run the tests, tag.", false).unwrap();
        let all: Vec<_> = list(&dir).into_iter().filter(|r| !r.personal).collect();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].name.as_str(), all[0].about.as_str()), ("release", "Cut a release"));
        assert!(load(&dir, "release").unwrap().contains("run the tests"));
        delete(&dir, "release").unwrap();
        assert!(load(&dir, "release").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
