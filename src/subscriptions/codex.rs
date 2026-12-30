//! ChatGPT and Codex Desktop ship the CLI separately from the graphical launcher.
//! Look inside the bundle even when the desktop session has no CLI on PATH.

use super::{CliCaps, DiscoveredModel, SubKind, default_models_for, fallback_discovered_model};
use std::path::{Path, PathBuf};

#[cfg(windows)]
fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for package in super::windows_codex_package_roots() {
        roots.push(package.join("app"));
        roots.push(package);
    }
    for base in ["LOCALAPPDATA", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        let base = PathBuf::from(base);
        if base.is_absolute() {
            for name in ["ChatGPT", "OpenAI ChatGPT", "Codex", "OpenAI Codex"] {
                roots.push(base.join("Programs").join(name));
                roots.push(base.join(name));
            }
        }
    }
    roots
}

#[cfg(target_os = "macos")]
fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for apps in std::iter::once(PathBuf::from("/Applications"))
        .chain(dirs::home_dir().map(|home| home.join("Applications")))
    {
        roots.push(apps.join("ChatGPT.app"));
        roots.push(apps.join("Codex.app"));
    }
    roots
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for prefix in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/share",
        "/usr/local/lib",
        "/opt",
    ] {
        for app in ["chatgpt", "codex", "ChatGPT", "Codex"] {
            roots.push(Path::new(prefix).join(app));
        }
    }
    // Debian's /usr/bin/chatgpt is a symlink to <install>/codex-launcher.
    // Follow it for relocated installations, without running the desktop app.
    if let Some(launcher) = super::find_in_path("chatgpt").and_then(|p| p.canonicalize().ok()) {
        if let Some(dir) = launcher.parent().filter(|d| d.join("resources").is_dir()) {
            roots.push(dir.to_path_buf());
        }
    }
    if let Some(home) = dirs::home_dir() {
        for app in ["chatgpt", "codex"] {
            roots.push(home.join(".local/lib").join(app));
            roots.push(home.join(".local/share").join(app));
        }
    }
    roots
}

pub(super) fn desktop_app() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return desktop_roots().into_iter().find(|p| p.is_dir());

    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(windows)]
        let launchers = ["ChatGPT.exe", "Codex.exe"];
        #[cfg(unix)]
        let launchers = ["ChatGPT", "Codex", "codex-desktop", "codex-launcher"];
        desktop_roots()
            .into_iter()
            .flat_map(|root| launchers.map(|name| root.join(name)))
            .find(|p| p.is_file())
    }
}

fn bundled_cli(root: &Path) -> PathBuf {
    #[cfg(windows)]
    return root.join("resources").join("codex.exe");
    #[cfg(target_os = "macos")]
    return root.join("Contents/Resources/codex");
    #[cfg(all(unix, not(target_os = "macos")))]
    return root.join("resources/codex");
}

pub(super) fn cli_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let executable = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Some(runtime) = std::env::var_os("CODEX_APP_RUNTIME_CLI_PATH").map(PathBuf::from) {
        if runtime.is_absolute()
            && runtime
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(executable))
        {
            out.push(runtime);
        }
    }
    if let Some(home) = super::codex_home_dir().filter(|p| p.is_absolute()) {
        out.push(home.join("bin").join(executable));
    }
    out.extend(desktop_roots().into_iter().map(|root| bundled_cli(&root)));
    out
}

/// Only retain labels. The CLI may include a masked API key in its status output.
pub(super) fn login_labels(
    status: Option<&str>,
    has_auth_file: bool,
) -> Option<(&'static str, &'static str)> {
    let status = status.unwrap_or_default().to_ascii_lowercase();
    if [
        "not logged in",
        "not signed in",
        "logged out",
        "signed out",
        "not authenticated",
    ]
    .iter()
    .any(|s| status.contains(s))
    {
        return None;
    }
    if let Some(line) = status
        .lines()
        .find(|l| l.contains("logged in") || l.contains("signed in"))
    {
        return Some(if line.contains("chatgpt") {
            ("ChatGPT Account", "ChatGPT")
        } else if line.contains("api key") {
            ("OpenAI API key", "API Key")
        } else {
            ("OpenAI", "Codex")
        });
    }
    // Compatibility for older CLIs without login status. Never inspect auth.json.
    has_auth_file.then_some(("Codex Auth", "Codex"))
}

/// Keep the stable default alias used by "Use in chat" even with a live catalog.
/// Leaving its CLI model empty lets Codex pick the user's current default.
pub(super) fn models(
    caps: &CliCaps,
    mut cached: Vec<DiscoveredModel>,
    configured: Option<&str>,
) -> Vec<DiscoveredModel> {
    let mut models = default_models_for(SubKind::Codex, caps);
    cached.retain(|m| !m.cli_model.eq_ignore_ascii_case("default"));
    if let Some(slug) = configured.filter(|s| !s.eq_ignore_ascii_case("default")) {
        if !cached
            .iter()
            .any(|m| m.cli_model.eq_ignore_ascii_case(slug))
        {
            let mut model = fallback_discovered_model(SubKind::Codex, slug, caps);
            model.description = "Configured model from Codex config.toml.".to_string();
            models.push(model);
        }
    }
    models.extend(cached);
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_install_includes_cli_in_resources() {
        #[cfg(windows)]
        let (root, cli) = (
            r"C:\Program Files\ChatGPT",
            r"C:\Program Files\ChatGPT\resources\codex.exe",
        );
        #[cfg(target_os = "macos")]
        let (root, cli) = (
            "/Applications/ChatGPT.app",
            "/Applications/ChatGPT.app/Contents/Resources/codex",
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        let (root, cli) = ("/usr/lib/chatgpt", "/usr/lib/chatgpt/resources/codex");
        assert_eq!(bundled_cli(Path::new(root)), Path::new(cli));
        #[cfg(unix)]
        assert!(
            super::super::common_install_candidates(SubKind::Codex).contains(&PathBuf::from(cli))
        );
    }

    #[test]
    fn explicit_login_status_beats_stale_auth_file() {
        assert_eq!(
            login_labels(Some("warning\nLogged in using ChatGPT"), false),
            Some(("ChatGPT Account", "ChatGPT"))
        );
        assert_eq!(
            login_labels(Some("Logged in using an API key - masked"), true),
            Some(("OpenAI API key", "API Key"))
        );
        let output = super::super::probe_output(&["login", "status"], b"wrapper", b"Not logged in");
        assert_eq!(login_labels(output.as_deref(), true), None);
        assert_eq!(login_labels(Some("Signed out"), true), None);
        assert_eq!(login_labels(None, false), None);
        assert_eq!(login_labels(None, true), Some(("Codex Auth", "Codex")));
    }

    #[test]
    fn live_catalog_preserves_the_cli_default_and_configured_model() {
        let cache = r#"{"models":[{"slug":"latest"},{"slug":"default"}]}"#;
        for configured in ["latest", "custom", "default"] {
            let entries = models(
                &CliCaps::default(),
                super::super::parse_codex_models_cache(cache, None),
                Some(configured),
            );
            assert_eq!(entries[0].id, "sub:codex/default");
            assert!(entries[0].cli_model.is_empty());
            for slug in [configured, "default", "latest"] {
                assert_eq!(
                    entries
                        .iter()
                        .filter(|m| m.id == format!("sub:codex/{slug}"))
                        .count(),
                    1
                );
            }
        }
    }
}
