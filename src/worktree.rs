//! Isolated copies of the project for workers, made with `git worktree`.
//!
//! A worker (one side of a model race, or a coding subagent) gets its own checkout of the project as
//! it is right now, including changes that are not committed yet. It works there without touching
//! the user's files. What it changed comes back as a patch, which is applied to the real project
//! only when it is wanted.

use crate::proc::Quiet;
use std::collections::BTreeMap;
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
    /// The original commit, or the tree built from a scoped worker's exact input files.
    base: String,
    /// Project-relative byte snapshots, only for scoped collaborative writers.
    pub(crate) originals: Option<BTreeMap<String, Option<Vec<u8>>>>,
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

/// Git with an index of its own (so the user's is not touched) and, if wanted, something to read.
async fn git_aside(dir: &Path, index: &Path, args: &[&str], input: Option<&[u8]>) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.quiet()
        .args(args)
        .current_dir(dir)
        .env("GIT_INDEX_FILE", index)
        // The commit made here is seen by nobody; it must not fail for want of a name in the user's settings.
        .envs([("GIT_AUTHOR_NAME", "LS Code"), ("GIT_AUTHOR_EMAIL", "lscode@localhost"), ("GIT_COMMITTER_NAME", "LS Code"), ("GIT_COMMITTER_EMAIL", "lscode@localhost")])
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|_| "Git is not installed, or not on the PATH.".to_string())?;
    let stdin = child.stdin.take();
    let write = async move {
        use tokio::io::AsyncWriteExt;
        if let (Some(mut stdin), Some(bytes)) = (stdin, input) {
            let _ = stdin.write_all(bytes).await;
        }
    };
    let (_, out) = tokio::join!(write, child.wait_with_output());
    let out = out.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// New files larger than this are not copied for a worker, nor more of them than these limits: a
/// folder of recordings or data that Git was never told to ignore must not be copied into the
/// repository's store for the sake of a worker.
const NEW_FILE_MAX: u64 = 20 * 1024 * 1024;
const NEW_FILES_MAX: usize = 20_000;
const NEW_FILES_TOTAL_MAX: u64 = 300 * 1024 * 1024;

/// Removes the copies that a stopped LS Code left behind: its workers' checkouts stayed on disk and
/// stayed listed in the user's repository (`git worktree list`) for good. A copy older than a day
/// belongs to no running worker.
pub fn sweep_left_behind() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = home_dir().join("worktrees");
        std::thread::spawn(move || {
            let Ok(entries) = std::fs::read_dir(&dir) else { return };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let old = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > std::time::Duration::from_secs(24 * 3600));
                if !old {
                    continue;
                }
                // An index left by a stopped run.
                if name.starts_with("index-") && path.is_file() {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if !(path.is_dir() && name.len() == 10 && name.bytes().all(|b| b.is_ascii_hexdigit())) {
                    continue;
                }
                // The copy says which repository it belongs to: "gitdir: <repo>/.git/worktrees/<name>".
                let repo_git = std::fs::read_to_string(path.join(".git")).ok().and_then(|t| t.trim().strip_prefix("gitdir:").map(|g| PathBuf::from(g.trim()))).and_then(|g| g.parent().and_then(Path::parent).map(Path::to_path_buf));
                if let Some(git_dir) = repo_git.filter(|g| g.is_dir()) {
                    let _ = std::process::Command::new("git").quiet().arg("--git-dir").arg(&git_dir).args(["worktree", "remove", "--force"]).arg(&path).stdin(Stdio::null()).output();
                    if path.exists() {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                    let _ = std::process::Command::new("git").quiet().arg("--git-dir").arg(&git_dir).args(["worktree", "prune"]).stdin(Stdio::null()).output();
                } else {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        });
    });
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
    async fn head(cwd: &Path) -> Result<Base, String> {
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
        Ok(Base { repo: PathBuf::from(repo_str), prefix: PathBuf::from(prefix_str), base: head.to_owned() })
    }

    pub async fn prepare(cwd: &Path) -> Result<Base, String> {
        sweep_left_behind();
        let mut snap = Self::head(cwd).await?;
        // A commit holding the project as it is on disk, made without touching the working folder.
        match snap.as_it_is().await {
            Ok(Some(commit)) => snap.base = commit,
            // No new files, or they could not be taken along: the changes to known files at least.
            _ => {
                if let Ok(stash) = git(&snap.repo, &["stash", "create"]).await {
                    if !stash.is_empty() {
                        snap.base = stash;
                    }
                }
            }
        }
        Ok(snap)
    }

    /// A commit of the project as it stands, with the files Git has not been told about yet (and
    /// does not ignore). `None` when there are no such files.
    ///
    /// `git stash create` leaves them out. A file the main agent had just written, or the user had
    /// not yet added, was then missing from every worker's copy: the worker could not read it or
    /// build with it, and one that wrote a file of the same name made a change that did not fit
    /// the project when it came back.
    async fn as_it_is(&self) -> Result<Option<String>, String> {
        let listed = git_bytes(&self.repo, &["ls-files", "--others", "--exclude-standard", "-z"]).await?;
        let mut new_files: Vec<&[u8]> = Vec::new();
        let mut total = 0u64;
        for entry in listed.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            // A folder that is a repository of its own is listed with a slash. It is not ours to copy.
            if entry.ends_with(b"/") {
                continue;
            }
            let Ok(rel) = std::str::from_utf8(entry) else { continue };
            let Ok(meta) = std::fs::metadata(self.repo.join(rel)) else { continue };
            if !meta.is_file() || meta.len() > NEW_FILE_MAX || total + meta.len() > NEW_FILES_TOTAL_MAX || new_files.len() >= NEW_FILES_MAX {
                continue;
            }
            total += meta.len();
            new_files.push(entry);
        }
        if new_files.is_empty() {
            return Ok(None);
        }
        let dir = home_dir().join("worktrees");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let index = dir.join(format!("index-{}", uuid::Uuid::new_v4().simple()));
        // The user's index is copied, not read afresh, so Git still knows which files it need not read again.
        let theirs = git(&self.repo, &["rev-parse", "--git-path", "index"]).await.map(|p| self.repo.join(p));
        let made = async {
            if !theirs.as_ref().is_ok_and(|p| std::fs::copy(p, &index).is_ok()) {
                git_aside(&self.repo, &index, &["read-tree", &self.base], None).await?;
            }
            git_aside(&self.repo, &index, &["add", "-u"], None).await?;
            let names: Vec<u8> = new_files.iter().flat_map(|f| f.iter().copied().chain(std::iter::once(0))).collect();
            git_aside(&self.repo, &index, &["--literal-pathspecs", "add", "--pathspec-from-file=-", "--pathspec-file-nul"], Some(&names)).await?;
            let tree = git_aside(&self.repo, &index, &["write-tree"], None).await?;
            git_aside(&self.repo, &index, &["commit-tree", &tree, "-p", &self.base, "-m", "LS Code: the project as it was for a worker"], None).await
        }
        .await;
        let _ = std::fs::remove_file(&index);
        let _ = std::fs::remove_file(index.with_extension("lock"));
        made.map(|commit| Some(commit).filter(|c| !c.is_empty()))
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
        Self::checkout(snap, false).await
    }

    async fn checkout(snap: &Base, sparse: bool) -> Result<Tree, String> {
        let root = home_dir().join("worktrees").join(uuid::Uuid::new_v4().simple().to_string()[..10].to_string());
        if let Some(parent) = root.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        }
        let dest = root.display().to_string();
        let mut args = vec!["worktree", "add", "--detach"];
        if sparse {
            args.push("--no-checkout");
        }
        args.extend([dest.as_str(), snap.base.as_str()]);
        git(&snap.repo, &args).await.map_err(|e| format!("Could not make a copy of the project: {e}"))?;
        let cwd = if snap.prefix.as_os_str().is_empty() { root.clone() } else { root.join(&snap.prefix) };
        Ok(Tree { repo: snap.repo.clone(), root, cwd, base: snap.base.clone(), originals: None })
    }

    /// An empty, detached checkout with its own index. Only the caller's vetted input files
    /// are materialized. Never stash, stage or reset anything in the user's checkout.
    pub(crate) async fn scoped(cwd: &Path, originals: BTreeMap<String, Option<Vec<u8>>>) -> Result<Self, String> {
        let snap = Base::head(cwd).await?;
        let mut tree = Self::checkout(&snap, true).await?;
        let setup = async {
            git(&tree.root, &["read-tree", "--empty"]).await?;
            tokio::fs::create_dir_all(&tree.cwd).await.map_err(|e| e.to_string())?;
            let mut add = vec!["--literal-pathspecs", "add", "-f", "--"];
            for (file, bytes) in &originals {
                let Some(bytes) = bytes else { continue };
                let dest = tree.cwd.join(file);
                if !crate::tools::inside(&tree.cwd, &dest) {
                    return Err(format!("Outside the checkout: {file}"));
                }
                if let Some(dir) = dest.parent() {
                    tokio::fs::create_dir_all(dir).await.map_err(|e| e.to_string())?;
                }
                tokio::fs::write(&dest, bytes).await.map_err(|e| e.to_string())?;
                add.push(file);
            }
            if add.len() > 4 {
                git(&tree.cwd, &add).await?;
            }
            git(&tree.root, &["write-tree"]).await
        }.await;
        match setup {
            Ok(base) => {
                tree.base = base;
                tree.originals = Some(originals);
                Ok(tree)
            }
            Err(err) => {
                match tree.remove_scoped().await {
                    Ok(()) => Err(err),
                    Err(why) => Err(format!("{err} {why}")),
                }
            }
        }
    }

    /// Explicitly named files do not go through a directory walk. Check Git's actual
    /// ignore rules (including nested and global excludes) before exposing them.
    pub(crate) async fn check_visible(cwd: &Path, files: &[String]) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        if !in_repo(cwd) {
            // A project can have a .gitignore before its first git init.
            for file in files {
                let path = cwd.join(file);
                for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(cwd)) {
                    let config = dir.join(".gitignore");
                    if !config.is_file() {
                        continue;
                    }
                    let (ignore, err) = ignore::gitignore::Gitignore::new(&config);
                    if err.is_some() || ignore.matched_path_or_any_parents(&path, path.is_dir()).is_ignore() {
                        return Err("This path is ignored or its visibility could not be confirmed.".into());
                    }
                }
            }
            return Ok(());
        }
        let ignored = tokio::process::Command::new("git").quiet()
            .args(["check-ignore", "--no-index", "--"]).args(files)
            .current_dir(cwd).stdin(Stdio::null()).output().await.map_err(|e| e.to_string())?;
        if ignored.status.code() != Some(1) {
            return Err("The assignment includes an ignored path or Git could not check it.".into());
        }
        Ok(())
    }

    /// Check the real repository, including ignored paths that do not exist yet. Errors
    /// (e.g. an assignment inside a submodule) also disqualify an isolated write.
    pub(crate) async fn check_assignment(cwd: &Path, files: &[String]) -> Result<(), String> {
        Self::check_visible(cwd, files).await?;
        let mut args = vec!["--literal-pathspecs", "ls-files", "--deleted", "--unmerged", "--"];
        args.extend(files.iter().map(String::as_str));
        if !git_bytes(cwd, &args).await?.is_empty() {
            return Err("The assignment contains deleted or unmerged files.".into());
        }
        let mut deleted = vec!["--literal-pathspecs", "diff", "--cached", "--name-only", "--diff-filter=D", "--no-renames", "HEAD", "--"];
        deleted.extend(files.iter().map(String::as_str));
        if !git_bytes(cwd, &deleted).await?.is_empty() {
            return Err("The assignment contains a staged deletion.".into());
        }
        Ok(())
    }

    /// Everything the worker changed, as a patch against the starting point.
    pub async fn changes(&self) -> Result<Changes, String> {
        if let Some(originals) = &self.originals {
            // Before staging, make sure an unexpected file is never added to the
            // repository's shared object store, even in a private worktree.
            let paths = git_bytes(&self.root, &["ls-files", "--cached", "--others", "-z"]).await?;
            for entry in paths.split(|&b| b == 0).filter(|p| !p.is_empty()) {
                let path = std::str::from_utf8(entry).map_err(|_| "Unexpected file in the worktree.")?;
                let full = self.root.join(path);
                if !originals.keys().any(|f| self.cwd.join(f) == full) {
                    return Err(format!("The worker created an unassigned file: {path}."));
                }
            }
            let mut args = vec!["--literal-pathspecs", "add", "-f", "--"];
            args.extend(originals.keys().filter(|f| self.cwd.join(f).is_file()).map(String::as_str));
            if args.len() > 4 {
                git(&self.cwd, &args).await?;
            }
        } else {
            git(&self.root, &["add", "-A"]).await?;
        }
        // Run `--numstat --no-renames -z` and `--binary` concurrently; `--numstat` already yields all file paths.
        let mut patch_args = vec!["diff", "--cached", "--binary"];
        if self.originals.is_some() {
            patch_args.extend(["--no-ext-diff", "--no-textconv", "--no-renames", "--src-prefix=a/", "--dst-prefix=b/"]);
        }
        patch_args.push(self.base.as_str());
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
        let mut stdin = child.stdin.take().ok_or("Could not open the git apply input stream.")?;
        let write = async move {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(&changes.patch).await
        };
        // Drain diagnostics while sending the patch so a large failure cannot fill
        // the stderr pipe and deadlock a writer.
        let (sent, result) = tokio::join!(write, child.wait_with_output());
        let out = result.map_err(|e| format!("Could not run git apply: {e}"))?;
        if out.status.success() {
            sent.map_err(|e| format!("Could not send the complete patch to git apply: {e}"))
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("The changes do not fit the project as it is now ({}).", err.lines().next().unwrap_or("git could not apply them")))
        }
    }

    /// A collaborative turn must never prune other worktrees. Check the destination
    /// again after the worker has run, and let Git remove just this checkout.
    pub(crate) async fn remove_scoped(&self) -> Result<(), String> {
        let parent = home_dir().join("worktrees");
        let root = self.root.display().to_string();
        let mut why = String::new();
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            }
            let safe = self.root.parent() == Some(parent.as_path())
                && self.root.file_name().and_then(|n| n.to_str()).is_some_and(|s| s.len() == 10 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && match (std::fs::canonicalize(&parent), std::fs::canonicalize(&self.root)) {
                    (Ok(dir), Ok(actual)) => actual == dir.join(self.root.file_name().unwrap()),
                    _ => false,
                };
            if !safe {
                return Err(format!("Could not confirm the worker checkout location at {root}. No manual cleanup was attempted."));
            }
            match git(&self.repo, &["worktree", "remove", "--force", &root]).await {
                Ok(_) if !self.root.exists() => return Ok(()),
                Ok(_) => why = "Some files are still in use.".into(),
                Err(e) => why = e,
            }
        }
        Err(format!("Could not remove worker checkout {root}: {why}"))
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

        // Files Git has not been told about are in the copy too; ignored ones are not. Nothing of
        // the user's is touched to get them there: not their index, not their files.
        std::fs::write(repo.join(".gitignore"), "secret.env\n").unwrap();
        std::fs::write(repo.join("secret.env"), "KEY=1\n").unwrap();
        std::fs::create_dir_all(repo.join("src/fresh")).unwrap();
        std::fs::write(repo.join("src/fresh/helper.txt"), "written a moment ago\n").unwrap();
        std::fs::write(repo.join("src/a.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
        let status = git(&repo, &["status", "--porcelain"]).await.unwrap();
        let tree = Tree::create(&repo.join("src")).await.unwrap();
        assert_eq!(std::fs::read_to_string(tree.cwd.join("fresh/helper.txt")).unwrap(), "written a moment ago\n", "a new file is in the worker's copy");
        assert_eq!(std::fs::read_to_string(tree.cwd.join("a.txt")).unwrap(), "one\ntwo\nthree\nfour\nfive\n");
        assert!(!tree.root.join("secret.env").exists(), "an ignored file is not copied");
        assert_eq!(git(&repo, &["status", "--porcelain"]).await.unwrap(), status, "the user's own state is as it was");
        assert!(tree.changes().await.unwrap().files.is_empty(), "the new file is where the worker starts from, not a change of its own");
        // The worker changes the new file. That change fits the project when it comes back.
        std::fs::write(tree.cwd.join("fresh/helper.txt"), "written a moment ago\nand carried on by the worker\n").unwrap();
        let changes = tree.changes().await.unwrap();
        assert_eq!(changes.files, vec!["src/fresh/helper.txt"]);
        tree.apply(&changes).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("src/fresh/helper.txt")).unwrap(), "written a moment ago\nand carried on by the worker\n");
        tree.remove().await;
        assert!(std::fs::read_dir(crate::settings::home_dir().join("worktrees")).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with("index-")), "no index is left behind");
        let _ = std::fs::remove_dir_all(&repo);
    }
}
