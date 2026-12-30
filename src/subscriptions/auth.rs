//! Profile-aware sign-in hints for CLIs with optional or missing status commands.
//! Leave credential files and keychain access to the CLIs.

use super::{ClaudeAuthInfo, claude_config_dir, parse_claude_auth_status};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn env_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.trim().is_empty())
}

pub(super) fn file_present(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

// Only for account metadata / settings, never for OAuth credentials.
fn metadata_json(path: &Path) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(super) fn claude(status: Option<&str>) -> ClaudeAuthInfo {
    // An explicit logout takes precedence over stale account metadata.
    if let Some(info) = status.and_then(parse_claude_auth_status) {
        return info;
    }
    let (method, plan) = if env_set("CLAUDE_CODE_OAUTH_TOKEN") {
        ("Claude OAuth", "Claude Code")
    } else if env_set("ANTHROPIC_API_KEY") {
        ("ANTHROPIC_API_KEY", "API Key")
    } else if env_set("ANTHROPIC_AUTH_TOKEN") {
        ("ANTHROPIC_AUTH_TOKEN", "API Token")
    } else {
        let Some(dir) = claude_config_dir() else { return ClaudeAuthInfo::default() };
        let has_account = |dir: &Path| {
            metadata_json(&dir.join(".claude.json")).is_some_and(|v| v["oauthAccount"].is_object())
        };
        // ~/.claude.json is specific to the default profile.
        if !file_present(&dir.join(".credentials.json"))
            && !has_account(&dir)
            && !dirs::home_dir().is_some_and(|home| dir == home.join(".claude") && has_account(&home))
        {
            return ClaudeAuthInfo::default();
        }
        ("Claude Account", "Claude Code")
    };
    ClaudeAuthInfo {
        logged_in: true,
        auth_method: method.into(),
        plan_label: plan.into(),
        ..Default::default()
    }
}

fn gemini_has_account(dir: &Path) -> bool {
    if let Some(settings) = metadata_json(&dir.join("settings.json")) {
        let method = settings.pointer("/security/auth/selectedType").or_else(|| settings.get("selectedAuthType"));
        if method.and_then(Value::as_str).is_some_and(|s| s != "oauth-personal") {
            return false;
        }
    }
    // Gemini retains the account history after logout, setting active to null.
    if let Some(accounts) = metadata_json(&dir.join("google_accounts.json")) {
        if let Some(active) = accounts.get("active") {
            return active.as_str().is_some_and(|s| !s.trim().is_empty());
        }
    }
    file_present(&dir.join("oauth_creds.json"))
}

pub(super) fn gemini() -> Option<(&'static str, &'static str)> {
    // GEMINI_CLI_HOME replaces the home directory, not the .gemini directory itself.
    let home = env_dir("GEMINI_CLI_HOME").or_else(dirs::home_dir);
    if home.is_some_and(|h| gemini_has_account(&h.join(".gemini"))) {
        Some(("Google Account", "Google AI"))
    } else if env_set("GEMINI_API_KEY") || env_set("GOOGLE_API_KEY") {
        Some(("API key env", "Gemini API"))
    } else {
        None
    }
}

pub(super) fn copilot() -> Option<&'static str> {
    if ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"].into_iter().any(env_set) {
        return Some("GitHub Token");
    }
    let home = dirs::home_dir();
    let copilot_dir = env_dir("COPILOT_HOME").or_else(|| home.as_ref().map(|h| h.join(".copilot")));
    if copilot_dir.is_some_and(|dir| file_present(&dir.join("config.json"))) {
        return Some("GitHub Account");
    }
    // Copilot CLI supports the GitHub CLI's signed-in account as a fallback.
    let gh_dir = env_dir("GH_CONFIG_DIR")
        .or_else(|| env_dir("XDG_CONFIG_HOME").map(|p| p.join("gh")))
        .or_else(|| {
            #[cfg(windows)]
            if let Some(appdata) = env_dir("APPDATA") {
                return Some(appdata.join("GitHub CLI"));
            }
            home.map(|h| h.join(".config").join("gh"))
        });
    gh_dir.filter(|dir| file_present(&dir.join("hosts.yml"))).map(|_| "GitHub CLI")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscriptions::{CliCaps, discover_claude_models};

    #[test]
    fn claude_distinguishes_explicit_logout_from_unknown_status() {
        for raw in [
            r#"{"loggedIn":false,"authMethod":"none"}"#,
            "Not authenticated",
            "Unauthenticated",
            "Not logged in",
            "Logged in: false",
        ] {
            assert!(!claude(Some(raw)).logged_in, "{raw}");
        }
        assert!(claude(Some("Logged in with Claude")).logged_in);
        assert!(parse_claude_auth_status(r#"{"error":"unknown command"}"#).is_none());
    }

    // Run in a child so profile and token overrides cannot affect concurrent tests.
    #[test]
    fn cli_profile_overrides() {
        const FIXTURE: &str = "LSCODE_TEST_CLI_PROFILES";
        if let Some(root) = env_dir(FIXTURE) {
            if env_set("COPILOT_GITHUB_TOKEN") {
                assert_eq!(copilot(), Some("GitHub Token"));
                assert_eq!(claude(None).auth_method, "Claude OAuth");
                assert_eq!(gemini(), Some(("API key env", "Gemini API")));
                return;
            }
            std::fs::create_dir(&root).unwrap();
            let claude_dir = root.join("claude-work");
            let catalog = claude_dir.join("cache/model-catalog");
            std::fs::create_dir_all(&catalog).unwrap();
            std::fs::write(catalog.join("work-cc.json"), r#"{"models":[{"id":"claude-work"}]}"#).unwrap();
            assert!(discover_claude_models(&CliCaps::default()).iter().any(|m| m.cli_model == "claude-work"));
            std::fs::write(claude_dir.join(".credentials.json"), "fixture").unwrap();
            assert!(claude(None).logged_in);
            assert!(!claude(Some(r#"{"loggedIn":false}"#)).logged_in);

            let gemini_dir = root.join(".gemini");
            std::fs::create_dir_all(&gemini_dir).unwrap();
            let accounts = gemini_dir.join("google_accounts.json");
            let settings = gemini_dir.join("settings.json");
            std::fs::write(&settings, r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#).unwrap();
            std::fs::write(&accounts, r#"{"active":"work@example.com","old":[]}"#).unwrap();
            assert_eq!(gemini(), Some(("Google Account", "Google AI")));
            std::fs::write(&accounts, r#"{"active":null,"old":["work@example.com"]}"#).unwrap();
            assert_eq!(gemini(), None);
            std::fs::remove_file(accounts).unwrap();
            std::fs::write(gemini_dir.join("oauth_creds.json"), "fixture").unwrap();
            assert!(gemini().is_some());
            std::fs::write(settings, r#"{"selectedAuthType":"gemini-api-key"}"#).unwrap();
            assert_eq!(gemini(), None);

            assert_eq!(copilot(), None);
            std::fs::write(root.join("hosts.yml"), "github.com: {}").unwrap();
            assert_eq!(copilot(), Some("GitHub CLI"));
            std::fs::write(root.join("config.json"), "fixture").unwrap();
            assert_eq!(copilot(), Some("GitHub Account"));
            return;
        }

        let root = std::env::temp_dir().join(format!("lscode-profiles-{}", uuid::Uuid::new_v4()));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "subscriptions::auth::tests::cli_profile_overrides"])
            .env(FIXTURE, &root)
            .env("CLAUDE_CONFIG_DIR", root.join("claude-work"))
            .env("GEMINI_CLI_HOME", &root)
            .env("GH_CONFIG_DIR", &root)
            .env("COPILOT_HOME", &root);
        for var in [
            "CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN",
            "GEMINI_API_KEY", "GOOGLE_API_KEY", "COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN",
        ] {
            child.env_remove(var);
        }
        let output = child.output().unwrap();
        let _ = std::fs::remove_dir_all(root);
        assert!(output.status.success(), "{output:?}");

        let output = child.env("CLAUDE_CODE_OAUTH_TOKEN", "fixture")
            .env("GEMINI_API_KEY", "fixture")
            .env("COPILOT_GITHUB_TOKEN", "fixture")
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}
