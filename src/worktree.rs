//! Isolated copies of the project for workers, made with `git worktree`.
//!
//! A worker (one side of a model race, or a coding subagent) gets its own checkout of the project as
//! it is right now, including changes that are not committed yet. It works there without touching
//! the user's files. What it changed comes back as a patch, which is applied to the real project
//! only when it is wanted.

use crate::proc::Quiet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::settings::home_dir;

#[derive(Debug)]
pub struct Tree {
    /// The top of the user's repository.
    repo: PathBuf,
    /// The top of the copy.
    root: PathBuf,
    /// Where the worker starts: the same folder inside the copy that LS Code was started in.
    pub cwd: PathBuf,
    /// The commit the copy was made from.
    base: String,
}

pub struct Changes {
    pub patch: Vec<u8>,
    pub files: Vec<String>,
    pub added: usize,
    pub removed: usize,
}

async fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = tokio::process::Command::new("git").quiet()
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|_| "Git is not installed, or not on the PATH.".to_string())?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&git_bytes(dir, args).await?).trim().to_string())
}

/// True when `cwd` is inside a git repository. Cheap: it only looks for a `.git` entry going up.
pub fn in_repo(cwd: &Path) -> bool {
    cwd.ancestors().any(|d| d.join(".git").exists())
}

/// Shared repository snapshot computed once when creating multiple worker worktrees.
pub struct Base {
    repo: PathBuf,
    prefix: PathBuf,
    base: String,
}

impl Base {
    pub async fn prepare(cwd: &Path) -> Result<Base, String> {
        const NEED: &str = "This needs the project to be a git repository with at least one commit, so each worker can have its own copy. Run `git init`, commit once, and try again.";
        // One `git rev-parse` retrieves toplevel, relative prefix, and HEAD SHA together.
        let raw = git_bytes(cwd, &["rev-parse", "--show-toplevel", "--show-prefix", "--verify", "HEAD"]).await.map_err(|_| NEED.to_string())?;
        let text = String::from_utf8_lossy(&raw);
        let mut lines = text.split('\n');
        let repo_str = lines.next().unwrap_or("").trim_end_matches('\r').trim();
        let prefix_str = lines.next().unwrap_or("").trim_end_matches('\r');
        let head = lines.next().unwrap_or("").trim_end_matches('\r').trim();
        if repo_str.is_empty() || head.is_empty() {
            return Err(NEED.to_string());
        }
        let repo = PathBuf::from(repo_str);
        // A commit holding the uncommitted changes too, made without touching the working folder.
        let stash = git(&repo, &["stash", "create"]).await.unwrap_or_default();
        let base = if stash.is_empty() { head.to_string() } else { stash };
        Ok(Base { repo, prefix: PathBuf::from(prefix_str), base })
    }
}

impl Tree {
    /// Makes a copy of the project as it is now.
    #[cfg(test)]
    pub async fn create(cwd: &Path) -> Result<Tree, String> {
        let snap = Base::prepare(cwd).await?;
        Self::create_from(&snap).await
    }

    /// Creates a detached worktree from a pre-computed [`Base`] snapshot (avoids repeating `rev-parse` and `stash create` per worker).
    pub async fn create_from(snap: &Base) -> Result<Tree, String> {
        let root = home_dir().join("worktrees").join(uuid::Uuid::new_v4().simple().to_string()[..10].to_string());
        if let Some(parent) = root.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        }
        git(&snap.repo, &["worktree", "add", "--detach", &root.display().to_string(), &snap.base]).await.map_err(|e| format!("Could not make a copy of the project: {e}"))?;
        let cwd = if snap.prefix.as_os_str().is_empty() { root.clone() } else { root.join(&snap.prefix) };
        Ok(Tree { repo: snap.repo.clone(), root, cwd, base: snap.base.clone() })
    }

    /// Everything the worker changed, as a patch against the starting point.
    pub async fn changes(&self) -> Result<Changes, String> {
        git(&self.root, &["add", "-A"]).await?;
        // Run `--numstat --no-renames -z` and `--binary` concurrently; `--numstat` already yields all file paths.
        let patch_args = ["diff", "--cached", "--binary", self.base.as_str()];
        let stat_args = ["diff", "--cached", "--numstat", "--no-renames", "-z", self.base.as_str()];
        let (patch, numstat) = tokio::join!(
            git_bytes(&self.root, &patch_args),
            git_bytes(&self.root, &stat_args),
        );
        let patch = patch?;
        let numstat = numstat?;
        let mut files = Vec::new();
        let (mut added, mut removed) = (0usize, 0usize);
        for rec in numstat.split(|&b| b == 0) {
            if rec.is_empty() {
                continue;
            }
            let mut parts = rec.splitn(3, |&b| b == b'\t');
            let (Some(a), Some(r), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
            added += std::str::from_utf8(a).ok().and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
            removed += std::str::from_utf8(r).ok().and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
            if !path.is_empty() {
                files.push(String::from_utf8_lossy(path).into_owned());
            }
        }
        Ok(Changes { patch, files, added, removed })
    }

    /// The files of a set of changes, as full paths in the user's project.
    pub fn project_paths(&self, changes: &Changes) -> Vec<PathBuf> {
        changes.files.iter().map(|f| self.repo.join(f)).collect()
    }

    /// Applies a worker's patch to the user's project. Fails, changing nothing, when it does not fit
    /// (the same lines were changed in the meantime).
    pub async fn apply(&self, changes: &Changes) -> Result<(), String> {
        if changes.patch.is_empty() {
            return Ok(());
        }
        // Standard `git apply` (without `--reject`) is already atomic: it validates everything before touching disk.
        let mut cmd = tokio::process::Command::new("git");
        cmd.quiet()
            .args(["apply", "--whitespace=nowarn", "-"])
            .current_dir(&self.repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|_| "Git is not installed, or not on the PATH.".to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(&changes.patch).await;
            drop(stdin);
        }
        let out = child.wait_with_output().await.map_err(|e| format!("Could not run git apply: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("The changes do not fit the project as it is now ({}).", err.lines().next().unwrap_or("git could not apply them")))
        }
    }

    /// Throws the copy away.
    pub async fn remove(&self) {
        let ok = git(&self.repo, &["worktree", "remove", "--force", &self.root.display().to_string()]).await.is_ok();
        if !ok || self.root.exists() {
            let root = self.root.clone();
            let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(root)).await;
            let _ = git(&self.repo, &["worktree", "prune"]).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_copy_includes_uncommitted_work_and_its_changes_come_back_as_a_patch() {
        if std::process::Command::new("git").quiet().arg("--version").output().is_err() {
            return;
        }
        let home = std::env::temp_dir().join(format!("lscode-worktree-home-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        struct WtHomeGuard(std::path::PathBuf);
        impl Drop for WtHomeGuard {
            fn drop(&mut self) {
                crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _home_guard = WtHomeGuard(home);
        let repo = std::env::temp_dir().join(format!("lscode-wt-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        assert!(!in_repo(&repo));
        assert!(Tree::create(&repo).await.unwrap_err().contains("git repository"));
        for args in [vec!["init", "-q"], vec!["config", "user.email", "t@example.com"], vec!["config", "user.name", "T"], vec!["config", "core.autocrlf", "false"]] {
            git(&repo, &args).await.unwrap();
        }
        std::fs::write(repo.join("src/a.txt"), "one\ntwo\n").unwrap();
        git(&repo, &["add", "-A"]).await.unwrap();
        git(&repo, &["commit", "-q", "-m", "first"]).await.unwrap();
        assert!(in_repo(&repo.join("src")));
        // Not committed yet: the copy must still have it.
        std::fs::write(repo.join("src/a.txt"), "one\ntwo\nthree\n").unwrap();

        let tree = Tree::create(&repo.join("src")).await.unwrap();
        assert!(tree.cwd.ends_with("src"));
        assert_eq!(std::fs::read_to_string(tree.cwd.join("a.txt")).unwrap(), "one\ntwo\nthree\n");
        assert!(tree.changes().await.unwrap().files.is_empty(), "nothing changed yet");

        std::fs::write(tree.cwd.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        std::fs::write(tree.cwd.join("new.txt"), "hello\n").unwrap();
        let changes = tree.changes().await.unwrap();
        assert_eq!(changes.files, vec!["src/a.txt", "src/new.txt"]);
        assert_eq!((changes.added, changes.removed), (2, 0));
        assert_eq!(std::fs::read_to_string(repo.join("src/a.txt")).unwrap(), "one\ntwo\nthree\n", "the project is untouched until the patch is applied");

        tree.apply(&changes).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("src/a.txt")).unwrap(), "one\ntwo\nthree\nfour\n");
        assert_eq!(std::fs::read_to_string(repo.join("src/new.txt")).unwrap(), "hello\n");
        assert!(tree.apply(&changes).await.is_err(), "the same patch does not fit twice");
        tree.remove().await;
        assert!(!tree.cwd.exists());
        let _ = std::fs::remove_dir_all(&repo);
    }
}
