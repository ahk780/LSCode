//! Opt-in experiments. References are private to a canonical working root.
//! Neither project contents nor a saved helper brief may attach a new root.
use crate::proc::Quiet;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Reference {
    pub root: PathBuf,
    pub revision: Option<String>,
}

fn revision(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git").quiet().current_dir(dir).args(["rev-parse", "--verify", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn storage(cwd: &Path) -> Result<PathBuf> {
    let hash = crate::update::sha256_hex(cwd.canonicalize()?.to_string_lossy().as_bytes());
    Ok(crate::settings::home_dir().join("references").join(hash))
}

pub fn refs(cwd: &Path) -> Result<BTreeMap<String, Reference>> {
    let path = storage(cwd)?;
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

impl Reference {
    pub fn label(&self) -> String {
        let current = revision(&self.root);
        let state = if !self.root.is_dir() {
            "unavailable"
        } else if current != self.revision {
            "stale"
        } else if current.is_some() {
            "same HEAD"
        } else {
            "revision unknown"
        };
        format!("{} · {} · {state}", self.root.display(), self.revision.as_deref().unwrap_or("unversioned"))
    }
}

pub fn reference(cwd: &Path, name: Option<String>, root: Option<PathBuf>, remove: bool) -> Result<()> {
    let mut all = refs(cwd)?;
    if let Some(name) = name {
        let name = crate::runbooks::check_name(&name).map_err(anyhow::Error::msg)?;
        if remove {
            all.remove(&name).context("No such reference")?;
        } else {
            let dir = root.context("Specify a local folder")?.canonicalize()?;
            if !dir.is_dir() || dir.parent().is_none() || dir == cwd.canonicalize()? {
                bail!("Choose a separate project directory.");
            }
            if all.get(&name).is_some_and(|r| r.root != dir) {
                bail!("Detach that alias before changing its root.");
            }
            all.insert(name, Reference { revision: revision(&dir), root: dir });
        }
        let path = storage(cwd)?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        crate::mcp_auth::write_private(&path, &serde_json::to_string(&all)?)?;
    }
    for (alias, item) in all {
        println!("{alias} · read only · {}", item.label());
    }
    Ok(())
}

#[derive(clap::Args)]
pub struct Runner {
    /// An installed Linux image. No pulls or network access.
    #[arg(long)]
    image: String,
    /// Shell command inside the container.
    #[arg(long)]
    check: String,
    /// Include only these tracked paths, relative to the current project.
    #[arg(long = "file", required = true)]
    files: Vec<String>,
    /// Without this flag only show the input manifest.
    #[arg(long)]
    run: bool,
    /// Save the patch and check result after matching the reviewed patch hash.
    #[arg(long, requires = "reviewed")]
    export: Option<PathBuf>,
    #[arg(long, requires = "run")]
    reviewed: Option<String>,
}

pub async fn isolated(cwd: &Path, args: Runner) -> Result<()> {
    use crate::worktree::Tree;
    if args.image.starts_with('-') || args.image.is_empty() {
        bail!("Specify an installed image.");
    }
    let mut inputs = BTreeMap::new();
    let mut total = 0;
    let root = cwd.canonicalize()?;
    for path in &args.files {
        let rel = Path::new(path);
        if !rel.components().all(|x| matches!(x, std::path::Component::Normal(_))) || path.split(['\\', '/']).any(|s| s.eq_ignore_ascii_case(".git")) {
            bail!("Invalid path {path}");
        }
        let full = cwd.join(path);
        if full.canonicalize()? != root.join(rel) || !full.is_file() || full.metadata()?.len() > 5_000_000 {
            bail!("Choose a regular project file under 5 MB.");
        }
        let tracked = tokio::process::Command::new("git")
            .quiet()
            .current_dir(cwd)
            .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--", path])
            .output()
            .await?;
        if !tracked.status.success() {
            bail!("Only tracked files can be included: {path}");
        }
        total += full.metadata()?.len();
        if total > 64 * 1024 * 1024 || inputs.len() >= 256 {
            bail!("Select at most 256 files and 64 MiB.");
        }
        inputs.insert(path.to_owned(), Some(std::fs::read(&full)?));
    }
    let available = tokio::process::Command::new("docker").quiet().args(["image", "inspect", &args.image]).output().await.is_ok_and(|o| o.status.success());
    println!("{}", serde_json::json!({"image":args.image,"available":available,"files":args.files,"network":false,"command":args.check,"mode":"disposable"}));
    if !args.run {
        return Ok(());
    }
    if !available {
        bail!("Docker or local image unavailable. No command ran.");
    }
    let tree = Tree::scoped(cwd, inputs).await.map_err(anyhow::Error::msg)?;
    let name = format!("ls-{}", uuid::Uuid::new_v4().simple());
    let result = async {
        let began = std::time::Instant::now();
        let mut cmd = tokio::process::Command::new("docker");
        cmd.quiet().args([
            "run",
            "--rm",
            "--pull=never",
            "--network=none",
            "--read-only",
            "--tmpfs",
            "/tmp",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--name",
            &name,
            "--workdir",
            "/work",
        ]);
        // Mount individual disposable files only. Git metadata never enters the runtime.
        for path in &args.files {
            let from = tree.cwd.join(path);
            if from.to_string_lossy().contains(',') {
                bail!("Docker mount paths cannot contain commas.");
            }
            cmd.arg("--mount").arg(format!("type=bind,source={},target=/work/{}", from.display(), path.replace('\\', "/")));
        }
        cmd.args([&args.image, "sh", "-c", &args.check]).stdin(Stdio::null()).kill_on_drop(true);
        let status = tokio::select! {
            res=cmd.status()=>res?,
            _=tokio::signal::ctrl_c()=>{
                let _=tokio::process::Command::new("docker").quiet().args(["rm","-f",&name]).output().await;
                bail!("Cancelled.");
            }
        };
        let changes = tree.changes().await.map_err(anyhow::Error::msg)?;
        let hash = crate::update::sha256_hex(&changes.patch);
        let proof =
            serde_json::json!({"command":args.check,"ok":status.success(),"elapsed_ms":began.elapsed().as_millis(),"sha256":hash,"files":changes.files});
        println!("{}\n{proof}", String::from_utf8_lossy(&changes.patch));
        if let Some(dest) = args.export {
            if args.reviewed.as_ref() != Some(&hash) {
                bail!("Patch differs from the reviewed hash.");
            }
            std::fs::create_dir(&dest)?;
            std::fs::write(dest.join("reviewed.patch"), changes.patch)?;
            std::fs::write(dest.join("check.json"), proof.to_string())?;
        }
        if !status.success() {
            bail!("Container check failed.");
        }
        Ok(())
    }
    .await;
    tree.remove_scoped().await.map_err(anyhow::Error::msg)?;
    result
}

#[test]
fn references_do_not_cross_projects() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let other = dir.join("sibling");
    std::fs::create_dir_all(&other).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.join("home")));
    reference(&dir, Some("sdk".into()), Some(other.clone()), false).unwrap();
    assert!(refs(&other).unwrap().is_empty());
    assert_eq!(refs(&dir).unwrap()["sdk"].root, other.canonicalize().unwrap());
    reference(&dir, Some("sdk".into()), None, true).unwrap();
    assert!(refs(&dir).unwrap().is_empty());
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    std::fs::remove_dir_all(dir).unwrap();
}
