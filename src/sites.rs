//! Publishing a folder of static files as a site at `<name>.lessstrict.app`.
//!
//! LessStrict decides who owns which name and hands out a short-lived upload pass; the files then
//! go straight to the hosting service. The name a folder was published under is remembered in
//! `.lscode/sites.json`, so publishing again updates the same site.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::api::Api;

/// The most one file may be. The hosting service enforces the same limit.
const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
const UPLOADS_AT_ONCE: usize = 6;

pub struct Deployed {
    pub url: String,
    pub files: usize,
    pub bytes: u64,
    pub is_new: bool,
}

#[derive(Debug, Clone)]
struct File {
    /// The path inside the site, with forward slashes.
    rel: String,
    path: PathBuf,
    size: u64,
}

/// The files that would be published from `root`. Hidden files and `node_modules` are left out, so
/// a stray `.env` or `.git` folder never goes public.
fn collect(root: &Path) -> Result<Vec<File>, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder.", root.display()));
    }
    if !root.join("index.html").is_file() {
        return Err(format!(
            "{} has no index.html at its top level, so there would be no home page. Publish the folder that holds the built site (often dist, build, out or public).",
            root.display()
        ));
    }
    let mut files = Vec::new();
    let walk = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false)
        .parents(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != "node_modules")
        .build();
    for entry in walk.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path().to_path_buf();
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let rel = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/");
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if size > MAX_FILE_BYTES {
            return Err(format!("{rel} is {:.1} MB; one file can be at most 25 MB.", size as f64 / 1_048_576.0));
        }
        files.push(File { rel, path, size });
    }
    Ok(files)
}

fn names_path(cwd: &Path) -> PathBuf {
    cwd.join(".lscode").join("sites.json")
}

/// The key a folder is remembered under: its path, as the project sees it.
fn folder_key(cwd: &Path, root: &Path) -> String {
    let rel = root.strip_prefix(cwd).unwrap_or(root).display().to_string().replace('\\', "/");
    if rel.is_empty() { ".".to_string() } else { rel }
}

fn remembered(cwd: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(names_path(cwd)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn remember(cwd: &Path, key: &str, name: &str) {
    let mut all = remembered(cwd);
    all.insert(key.to_string(), name.to_string());
    let p = names_path(cwd);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, serde_json::to_string_pretty(&all).unwrap_or_default());
}

/// Forgets a site name wherever this project remembered it (after the site was deleted).
pub fn forget(cwd: &Path, name: &str) {
    let mut all = remembered(cwd);
    let before = all.len();
    all.retain(|_, v| v != name);
    if all.len() != before {
        let _ = std::fs::write(names_path(cwd), serde_json::to_string_pretty(&all).unwrap_or_default());
    }
}

/// What a deploy of this folder would publish, for showing before asking: "12 files, 0.4 MB".
pub fn preview(root: &Path) -> Result<String, String> {
    let files = collect(root)?;
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    Ok(format!("{} file{}, {:.1} MB", files.len(), if files.len() == 1 { "" } else { "s" }, bytes as f64 / 1_048_576.0))
}

async fn put(http: reqwest::Client, upload_url: String, ticket: String, file: File) -> Result<(), String> {
    let mut url = reqwest::Url::parse(&upload_url).map_err(|_| "The upload address is not valid.".to_string())?;
    url.path_segments_mut().map_err(|_| "The upload address is not valid.".to_string())?.push("f").extend(file.rel.split('/'));
    let body = tokio::fs::read(&file.path).await.map_err(|e| format!("Could not read {}: {e}", file.rel))?;
    let mut last = String::new();
    // One retry: a single dropped connection should not fail a whole deploy.
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        }
        match http.put(url.clone()).bearer_auth(&ticket).body(body.clone()).send().await {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) => {
                let status = r.status();
                last = error_text(r).await;
                if status.is_client_error() {
                    break;
                }
            }
            Err(_) => last = "the connection failed".to_string(),
        }
    }
    Err(format!("Could not upload {}: {last}", file.rel))
}

async fn error_text(r: reqwest::Response) -> String {
    let status = r.status().as_u16();
    let body: serde_json::Value = r.json().await.unwrap_or_default();
    body.get("error").and_then(|e| e.as_str()).map(str::to_string).unwrap_or_else(|| format!("the hosting service answered {status}"))
}

/// Publishes `root`. `name` is the site to publish to; without one, the name this folder was
/// published under before is used, or a new one is given out.
pub async fn deploy(api: &Api, cwd: &Path, root: &Path, name: Option<&str>, progress: &(dyn Fn(String) + Sync), cancel: &CancellationToken) -> Result<Deployed, String> {
    let files = collect(root)?;
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    let key = folder_key(cwd, root);
    let name = name.map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).or_else(|| remembered(cwd).get(&key).cloned());
    let start = api.site_start(name.as_deref()).await.map_err(|e| e.to_string())?;
    if files.len() as u64 > start.max_files {
        return Err(format!("The folder has {} files; a site can have at most {}.", files.len(), start.max_files));
    }
    if bytes > start.max_bytes {
        return Err(format!("The folder is {:.1} MB; a site can be at most {:.0} MB.", bytes as f64 / 1_048_576.0, start.max_bytes as f64 / 1_048_576.0));
    }
    // The name is kept as soon as it is given out, so a deploy that fails halfway is retried under the same one.
    remember(cwd, &key, &start.name);
    progress(format!("Uploading {} files to {}...", files.len(), start.url.trim_start_matches("https://")));
    let http = crate::settings::http_client().connect_timeout(std::time::Duration::from_secs(20)).timeout(std::time::Duration::from_secs(300)).build().map_err(|e| e.to_string())?;
    // Each upload owns what it needs, so the whole deploy can run on any thread.
    let jobs: Vec<_> = files.iter().cloned().map(|f| put(http.clone(), start.upload_url.clone(), start.ticket.clone(), f)).collect();
    let uploads = futures_util::stream::iter(jobs).buffer_unordered(UPLOADS_AT_ONCE);
    tokio::pin!(uploads);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Err("Stopped. Nothing was published.".to_string()),
            next = uploads.next() => match next {
                Some(Ok(())) => {}
                Some(Err(e)) => return Err(format!("{e}. Nothing was published.")),
                None => break,
            },
        }
    }
    let finish = http.post(format!("{}/finish", start.upload_url)).bearer_auth(&start.ticket).send().await.map_err(|_| "The upload finished but the site could not be switched on. Try again.".to_string())?;
    if !finish.status().is_success() {
        return Err(error_text(finish).await);
    }
    // Only bookkeeping for the dashboard; the site is already live.
    let _ = api.site_finished(&start.name, files.len() as u64, bytes).await;
    Ok(Deployed { url: start.url, files: files.len(), bytes, is_new: start.is_new })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_files_and_dependencies_are_never_published() {
        let dir = std::env::temp_dir().join(format!("lscode-sites-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["assets", ".git", "node_modules/x"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        assert!(collect(&dir).unwrap_err().contains("index.html"));
        for f in ["index.html", "assets/app.js", ".env", ".git/config", "node_modules/x/index.js"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let mut names: Vec<String> = collect(&dir).unwrap().into_iter().map(|f| f.rel).collect();
        names.sort();
        assert_eq!(names, vec!["assets/app.js", "index.html"]);
        assert_eq!(preview(&dir).unwrap(), "2 files, 0.0 MB");
        assert_eq!(folder_key(&dir, &dir), ".");
        assert_eq!(folder_key(&dir, &dir.join("assets")), "assets");
        remember(&dir, "dist", "my-site");
        assert_eq!(remembered(&dir).get("dist").map(String::as_str), Some("my-site"));
        forget(&dir, "my-site");
        assert!(remembered(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
