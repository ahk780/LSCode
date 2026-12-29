//! Connected AI subscriptions via official CLIs and official coding plan endpoints:
//! - Claude Code (Anthropic Pro / Max / Team — `claude`)
//! - Google Antigravity (Google AI — `agy` CLI + Antigravity Desktop detection)
//! - Kimi Code (Moonshot AI — `kimi`, including native video & effort discovery)
//! - ChatGPT / OpenAI Codex (OpenAI Plus / Pro / Team — `codex`)
//! - Google AI / Gemini CLI (Google AI / Code Assist — `gemini`, video & audio capable)
//! - Z.AI GLM Coding Plan (Z.AI / Zhipu — official Coding Plan endpoint, OS keychain storage)
//! - GitHub Copilot (GitHub Copilot Pro / Business / Enterprise — `copilot`)
//! - OpenCode (multi-subscription CLI — `opencode`)
//!
//! Zero-hardcoding design:
//! - Discovers installed binaries, desktop apps, live model lists (`agy models`,
//!   `kimi provider list --json`, `opencode models`, Z.AI `GET /models`), capabilities
//!   (`vision`, `video`, `audio`, `reasoning`, `tools`), context windows, quotas (`agy usage`),
//!   and CLI flags (`--help` introspection) dynamically at runtime.
//! - Users can also pin any custom model slug on any subscription without waiting for an update.
//! - Authentication, OAuth token refresh, and billing remain 100% inside each official CLI
//!   (or the OS system keychain for Z.AI Coding Plan). LS Code never reads, extracts, or
//!   transmits private OAuth tokens from any CLI or desktop app.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::api::{ApiError, Capabilities, ChatRequest, Completion, EffortLevel, ModelInfo, Msg, Pricing, StreamEvent, Usage};
use crate::providers::Wire;
use crate::settings::PermissionMode;
use crate::tools::{self, Access};

mod process;
use process::collect_turn_output;
#[cfg(test)]
mod process_tests;
#[cfg(test)]
pub(crate) const QUEUE_TEST_MODEL: &str = "sub:codex/offline-queue-fixture";
#[cfg(test)]
pub(crate) const BRIDGE_TEST_MODEL: &str = "sub:claude/offline-bridge-fixture";
/// The program behind a model that exists only in tests: this one itself, playing the case named here.
#[cfg(test)]
fn test_case(model_id: &str) -> Option<&'static str> {
    match model_id {
        QUEUE_TEST_MODEL => Some("queued_follow_up"),
        BRIDGE_TEST_MODEL => Some("calls_tools"),
        _ => None,
    }
}
// Only for process teardown. Research, edits and tools have no idle cutoff.
const CLI_EXIT_GRACE: Duration = Duration::from_secs(4);

pub const PREFIX: &str = "sub:";

pub const ZAI_GLOBAL_BASE: &str = "https://api.z.ai/api/coding/paas/v4";
pub const ZAI_CHINA_BASE: &str = "https://open.bigmodel.cn/api/coding/paas/v4";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Supported AI subscription backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubKind {
    Claude,
    Antigravity,
    Kimi,
    Codex,
    Gemini,
    Zai,
    Copilot,
    OpenCode,
}

pub const ALL_KINDS: [SubKind; 8] = [
    SubKind::Claude,
    SubKind::Antigravity,
    SubKind::Kimi,
    SubKind::Codex,
    SubKind::Gemini,
    SubKind::Zai,
    SubKind::Copilot,
    SubKind::OpenCode,
];

impl SubKind {
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" | "anthropic" => Some(Self::Claude),
            "agy" | "antigravity" | "google-antigravity" => Some(Self::Antigravity),
            "kimi" | "kimi-code" | "kimicode" | "moonshot" => Some(Self::Kimi),
            "codex" | "chatgpt" | "openai" | "openai-codex" => Some(Self::Codex),
            "gemini" | "gemini-cli" | "google" | "google-ai" => Some(Self::Gemini),
            "zai" | "z.ai" | "z-ai" | "zhipu" | "glm" | "bigmodel" => Some(Self::Zai),
            "copilot" | "github-copilot" | "gh-copilot" | "github" => Some(Self::Copilot),
            "opencode" | "open-code" => Some(Self::OpenCode),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::Kimi => "kimi",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Zai => "zai",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Antigravity => "Google Antigravity",
            Self::Kimi => "Kimi Code",
            Self::Codex => "ChatGPT Codex",
            Self::Gemini => "Google AI (Gemini CLI)",
            Self::Zai => "Z.AI (GLM Coding Plan)",
            Self::Copilot => "GitHub Copilot",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Kimi => "Kimi Code",
            Self::Codex => "ChatGPT Codex",
            Self::Gemini => "Google AI",
            Self::Zai => "Z.AI GLM",
            Self::Copilot => "GitHub Copilot",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn vendor(self) -> &'static str {
        match self {
            Self::Claude => "Anthropic",
            Self::Antigravity => "Google",
            Self::Kimi => "Moonshot AI",
            Self::Codex => "OpenAI",
            Self::Gemini => "Google",
            Self::Zai => "Z.AI",
            Self::Copilot => "GitHub",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::Kimi => "kimi",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Zai => "z.ai",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
        }
    }

    /// True when this backend delegates interactive turns to an external CLI binary;
    /// false when it streams directly via an official Coding Plan HTTP endpoint (Z.AI).
    pub fn is_cli(self) -> bool {
        self != Self::Zai
    }

    pub fn install_cmd(self) -> &'static str {
        match self {
            Self::Claude => {
                if cfg!(windows) {
                    "irm https://claude.ai/install.ps1 | iex"
                } else {
                    "curl -fsSL https://claude.ai/install.sh | bash"
                }
            }
            Self::Antigravity => "https://antigravity.google/download",
            Self::Kimi => "npm install -g @moonshot-ai/kimi-code",
            Self::Codex => "npm install -g @openai/codex",
            Self::Gemini => "npm install -g @google/gemini-cli",
            Self::Zai => "https://z.ai/subscribe",
            Self::Copilot => "npm install -g @github/copilot",
            Self::OpenCode => "npm install -g opencode-ai",
        }
    }

    pub fn docs_url(self) -> &'static str {
        match self {
            Self::Claude => "https://docs.anthropic.com/en/docs/claude-code/overview",
            Self::Antigravity => "https://antigravity.google/docs/cli",
            Self::Kimi => "https://moonshotai.github.io/kimi-code/",
            Self::Codex => "https://developers.openai.com/codex/cli/",
            Self::Gemini => "https://github.com/google-gemini/gemini-cli",
            Self::Zai => "https://docs.z.ai/devpack/overview",
            Self::Copilot => "https://docs.github.com/en/copilot/how-tos/use-copilot-agents/use-copilot-cli",
            Self::OpenCode => "https://opencode.ai/docs/cli/",
        }
    }

    pub fn default_model_id(self) -> String {
        format!("{PREFIX}{}/default", self.id())
    }
}

/// Dynamic flags discovered by inspecting `<cli> --help` so LS Code adapts automatically to CLI updates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CliCaps {
    #[serde(default)]
    pub supports_effort: bool,
    #[serde(default)]
    pub effort_choices: Vec<String>,
    #[serde(default)]
    pub supports_variant: bool,
    #[serde(default)]
    pub supports_stream_json: bool,
    #[serde(default)]
    pub supports_json: bool,
    #[serde(default)]
    pub supports_resume: bool,
    #[serde(default)]
    pub supports_approve_for_me: bool,
    #[serde(default)]
    pub supports_full_auto: bool,
    #[serde(default)]
    pub supports_skip_git_repo_check: bool,
    #[serde(default)]
    pub supports_ephemeral: bool,
    #[serde(default)]
    pub supports_auto: bool,
    #[serde(default)]
    pub supports_additional_mcp_config: bool,
    #[serde(default)]
    pub supports_system_prompt_file: bool,
    #[serde(default)]
    pub supports_allow_bypass: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_aliases: Vec<String>,
}

/// One dynamically discovered (or user-pinned) model exposed by a connected subscription.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    /// Raw model identifier passed to CLI `--model` or API `model` (empty = CLI's own active default).
    pub cli_model: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub context_length: u64,
    #[serde(default)]
    pub max_output_tokens: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
    /// Optional per-effort CLI model override (e.g. Antigravity maps `high` -> `gemini-4-neon-high`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub effort_models: BTreeMap<String, String>,
    /// True when manually added by the user so they can remove it cleanly.
    #[serde(default)]
    pub custom: bool,
}

fn yes() -> bool {
    true
}

/// Persisted user preferences in `~/.lscode/subscriptions.json` (never contains secrets/tokens).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubConfig {
    /// Auto-connect any detected installed & signed-in subscription CLI / coding plan (default: true).
    #[serde(default = "yes")]
    pub auto_connect: bool,
    /// Subscription IDs explicitly switched off by the user.
    #[serde(default)]
    pub disabled: Vec<String>,
    /// Subscription IDs explicitly switched on by the user even when auth status could not be confirmed automatically.
    #[serde(default)]
    pub force_enabled: Vec<String>,
    /// Optional custom executable paths keyed by subscription ID ("claude", "agy", "kimi", "codex", ...).
    #[serde(default)]
    pub custom_paths: BTreeMap<String, String>,
    /// User-pinned custom model slugs per subscription ID so brand-new vendor models work immediately.
    #[serde(default)]
    pub custom_models: BTreeMap<String, Vec<String>>,
    /// Z.AI Coding Plan region ("global" -> api.z.ai, "china" -> open.bigmodel.cn).
    #[serde(default)]
    pub zai_region: String,
    /// Live context windows observed from CLI `modelUsage` responses, keyed by model ID.
    #[serde(default)]
    pub learned_context: BTreeMap<String, u64>,
}

impl Default for SubConfig {
    fn default() -> Self {
        Self {
            auto_connect: true,
            disabled: Vec::new(),
            force_enabled: Vec::new(),
            custom_paths: BTreeMap::new(),
            custom_models: BTreeMap::new(),
            zai_region: "global".to_string(),
            learned_context: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedSub {
    pub id: String,
    pub name: String,
    pub short_label: String,
    pub vendor: String,
    pub cli_name: String,
    /// "cli" | "api_plan"
    pub transport: String,
    pub installed: bool,
    /// True when a desktop UI app (e.g. Antigravity Desktop) is detected on disk.
    pub desktop_detected: bool,
    pub desktop_path: String,
    pub binary_path: String,
    pub custom_path: String,
    pub version: String,
    pub signed_in: bool,
    pub auth_method: String,
    pub account_label: String,
    pub plan_label: String,
    /// Concise live quota summary when available (e.g. from `agy usage`).
    pub quota_summary: String,
    pub enabled: bool,
    pub auto_connected: bool,
    /// "connected" | "disabled" | "needs_login" | "desktop_only" | "not_installed"
    pub status: String,
    pub note: String,
    pub install_cmd: String,
    pub docs_url: String,
    pub default_model_id: String,
    pub supports_video: bool,
    pub supports_audio: bool,
    pub supports_vision: bool,
    pub supports_efforts: bool,
    pub cli_caps: CliCaps,
    pub models: Vec<DiscoveredModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubTestResult {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub ttft_ms: u64,
    pub model: String,
    pub reply: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SubRoute {
    pub kind: SubKind,
    pub model: DiscoveredModel,
    pub binary: Option<PathBuf>,
    pub cli_caps: CliCaps,
}

/// Live events emitted while a subscription CLI executes a turn.
#[derive(Debug, Clone)]
pub enum SubEvent {
    SessionId(String),
    Text(String),
    Reasoning(String),
    ToolStarted { id: String, summary: String, detail: Option<String>, access: Access },
    ToolFinished { id: String, ok: bool, output: String },
}

#[derive(Debug, Clone, Default)]
pub struct SubTurnResult {
    pub text: String,
    pub session_id: Option<String>,
    pub usage: Usage,
    pub context_window: u64,
    pub permission_denials: usize,
    pub saw_file_edit: bool,
    pub edited_paths: Vec<String>,
}

static DETECTED: LazyLock<RwLock<Vec<DetectedSub>>> = LazyLock::new(|| RwLock::new(Vec::new()));

fn config_path() -> PathBuf {
    crate::settings::home_dir().join("subscriptions.json")
}

pub fn load_config() -> SubConfig {
    std::fs::read_to_string(config_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_config(cfg: &SubConfig) -> Result<(), String> {
    let p = config_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| format!("Could not save subscription settings ({e})"))
}

// ---- Secure OS Keychain storage for Z.AI GLM Coding Plan (never stored in plaintext) ----

static ZAI_KEY_CACHE: LazyLock<std::sync::RwLock<std::collections::HashMap<String, Option<(String, String)>>>> = LazyLock::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

fn zai_secret_account() -> String {
    #[cfg(test)]
    let home = format!("@test:{}", crate::settings::home_dir().display());
    #[cfg(not(test))]
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    format!("subscription:zai{home}")
}

fn zai_secret_entry() -> Option<keyring::Entry> {
    keyring::Entry::new("lscode", &zai_secret_account()).ok()
}

fn load_zai_key() -> Option<(String, String)> {
    load_zai_key_with_source(true).map(|(k, b, _)| (k, b))
}

fn load_zai_key_with_source(check_keychain: bool) -> Option<(String, String, &'static str)> {
    // 1. Saved in OS system keychain (cached in-process to avoid repeated Win32/macOS keychain IPC)
    if check_keychain {
        let acct = zai_secret_account();
        if let Some(hit) = ZAI_KEY_CACHE.read().ok().and_then(|c| c.get(&acct).cloned()) {
            if let Some((key, base)) = hit {
                return Some((key, base, "Keychain"));
            }
        } else {
            let parsed = zai_secret_entry().and_then(|e| e.get_password().ok()).and_then(|raw| {
                let v = serde_json::from_str::<Value>(&raw).ok()?;
                let key = v.get("key").and_then(Value::as_str).unwrap_or("").trim().to_string();
                let base = v.get("base").and_then(Value::as_str).unwrap_or(ZAI_GLOBAL_BASE).trim().to_string();
                if key.is_empty() {
                    None
                } else {
                    Some((key, if base.is_empty() { ZAI_GLOBAL_BASE.to_string() } else { base }))
                }
            });
            if let Ok(mut c) = ZAI_KEY_CACHE.write() {
                c.insert(acct, parsed.clone());
            }
            if let Some((key, base)) = parsed {
                return Some((key, base, "Keychain"));
            }
        }
    }
    // 2. Auto-detect documented Z.AI / Zhipu environment variables
    for env_name in ["ZAI_API_KEY", "Z_AI_API_KEY", "ZHIPU_API_KEY"] {
        if let Ok(k) = std::env::var(env_name) {
            let k = k.trim().to_string();
            if !k.is_empty() {
                let base = std::env::var("ZAI_BASE_URL")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| zai_base_for_region(&load_config().zai_region).to_string());
                return Some((k, base, "Environment"));
            }
        }
    }
    // 3. Auto-detect Claude Code / Anthropic-env redirected to api.z.ai or open.bigmodel.cn
    if let Ok(base) = std::env::var("ANTHROPIC_BASE_URL") {
        let low = base.to_ascii_lowercase();
        if low.contains("api.z.ai") || low.contains("open.bigmodel.cn") {
            let key = std::env::var("ANTHROPIC_AUTH_TOKEN")
                .or_else(|_| std::env::var("ANTHROPIC_API_KEY"))
                .unwrap_or_default();
            let key = key.trim().to_string();
            if !key.is_empty() {
                let coding_base = if low.contains("bigmodel.cn") { ZAI_CHINA_BASE } else { ZAI_GLOBAL_BASE };
                return Some((key, coding_base.to_string(), "Environment"));
            }
        }
    }
    None
}

fn zai_base_for_region(region: &str) -> &'static str {
    if region.eq_ignore_ascii_case("china") || region.eq_ignore_ascii_case("cn") || region.contains("bigmodel") {
        ZAI_CHINA_BASE
    } else {
        ZAI_GLOBAL_BASE
    }
}

/// Saves the user's Z.AI GLM Coding Plan key into the OS keychain, validates it live against
/// Z.AI's official Coding Plan endpoint, discovers models, and enables Z.AI in LS Code.
pub async fn connect_zai(api_key: &str, region: &str) -> Result<String, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Paste your Z.AI GLM Coding Plan API key.".to_string());
    }
    let norm_region = if region.eq_ignore_ascii_case("china") || region.eq_ignore_ascii_case("cn") { "china" } else { "global" };
    let base = zai_base_for_region(norm_region);

    // Live verify & dynamically fetch available GLM models from Z.AI's Coding Plan endpoint.
    let models = fetch_zai_models(base, key).await?;
    zai_secret_entry()
        .ok_or("The system keychain is not available on this computer.")?
        .set_password(&json!({ "key": key, "base": base, "region": norm_region }).to_string())
        .map_err(|e| format!("Could not save Z.AI key to your system keychain ({e})."))?;
    if let Ok(mut c) = ZAI_KEY_CACHE.write() {
        c.insert(zai_secret_account(), Some((key.to_string(), base.to_string())));
    }

    let mut cfg = load_config();
    cfg.zai_region = norm_region.to_string();
    cfg.disabled.retain(|x| x != "zai");
    if !cfg.force_enabled.iter().any(|x| x == "zai") {
        cfg.force_enabled.push("zai".to_string());
    }
    save_config(&cfg)?;
    let _ = detect_all().await;

    let n = models.len();
    Ok(format!(
        "Connected Z.AI GLM Coding Plan ({norm_region}) — discovered {n} model{}. Key saved securely in your system keychain.",
        if n == 1 { "" } else { "s" }
    ))
}

/// Builds the upload payload for an explicitly consented Team API key share of the user's official
/// Z.AI GLM Coding Plan API key. Strictly limited to Z.AI's API-key endpoint — CLI OAuth
/// subscriptions (Claude Code, Antigravity, Gemini CLI, Codex, Kimi, Copilot, OpenCode) are never extracted.
pub fn zai_team_share_payload() -> Result<crate::providers::TeamSharePayload, String> {
    let (key, base) = load_zai_key()
        .filter(|(k, _)| k.trim().len() >= 6)
        .ok_or_else(|| "Connect your Z.AI GLM Coding Plan API key first before sharing it with your team.".to_string())?;
    let base = base.trim().trim_end_matches('/').to_string();
    if !base.starts_with("https://") {
        return Err(format!("Z.AI endpoint must use HTTPS ({base})."));
    }
    let models: Vec<Value> = cached()
        .into_iter()
        .find(|s| s.id == "zai")
        .map(|s| {
            s.models
                .into_iter()
                .filter(|m| !m.cli_model.trim().is_empty())
                .take(200)
                .map(|m| {
                    json!({
                        "id": m.cli_model,
                        "name": if m.name.is_empty() { m.cli_model.clone() } else { m.name },
                        "context_length": if m.context_length >= 4096 { m.context_length } else { 128_000 },
                        "vision": m.vision,
                        "video": m.video,
                        "audio": m.audio,
                        "reasoning": m.reasoning,
                        "tools": true,
                        "input_per_1m": 0.0,
                        "output_per_1m": 0.0,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(crate::providers::TeamSharePayload {
        slug: "zai".to_string(),
        name: "Z.AI GLM Coding Plan".to_string(),
        wire: "OPENAI_COMPATIBLE",
        base_url: base,
        api_key: key,
        allowed_models: Vec::new(),
        models,
    })
}

/// Removes the saved Z.AI Coding Plan key from the OS keychain and disconnects Z.AI.
pub fn disconnect_zai() -> Result<String, String> {
    if let Some(entry) = zai_secret_entry() {
        let _ = entry.delete_credential();
    }
    if let Ok(mut c) = ZAI_KEY_CACHE.write() {
        c.insert(zai_secret_account(), None);
    }
    let mut cfg = load_config();
    cfg.force_enabled.retain(|x| x != "zai");
    if !cfg.disabled.iter().any(|x| x == "zai") {
        cfg.disabled.push("zai".to_string());
    }
    save_config(&cfg)?;
    recompute_cached_flags(&cfg);
    Ok("Disconnected Z.AI GLM Coding Plan and removed its key from your system keychain.".to_string())
}

pub fn is_subscription_id(model_id: &str) -> bool {
    model_id.starts_with(PREFIX)
}

/// True when this subscription model runs through an external official CLI (`claude`, `agy`,
/// `kimi`, `codex`, `gemini`, `copilot`, `opencode`); false for API-backed plans (`zai`) or normal models.
pub fn uses_cli(model_id: &str) -> bool {
    kind_of_model(model_id).is_some_and(SubKind::is_cli)
}

pub fn kind_of_model(model_id: &str) -> Option<SubKind> {
    let rest = model_id.strip_prefix(PREFIX)?;
    let (kind_id, _) = rest.split_once('/')?;
    SubKind::from_id(kind_id)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SubCacheDisk {
    #[serde(default)]
    cached_at: u64,
    #[serde(default)]
    version: String,
    #[serde(default)]
    items: Vec<DetectedSub>,
}

fn cache_disk_path() -> PathBuf {
    crate::settings::home_dir().join("subscriptions-cache.json")
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

static CACHE_DISK_STAMP: LazyLock<std::sync::RwLock<Option<(PathBuf, std::time::SystemTime)>>> =
    LazyLock::new(|| std::sync::RwLock::new(None));

fn disk_cache_mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

fn read_disk_cache_items(path: &Path) -> Option<Vec<DetectedSub>> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut disk = serde_json::from_str::<SubCacheDisk>(&raw).ok()?;
    if disk.items.is_empty() {
        return None;
    }
    let cfg = load_config();
    for s in disk.items.iter_mut() {
        if let Some(kind) = SubKind::from_id(&s.id) {
            #[cfg(not(test))]
            if kind == SubKind::Claude && s.installed && s.models.iter().filter(|m| !m.custom).count() <= 4 {
                if let Some(home) = dirs::home_dir() {
                    let catalog = load_claude_catalog_models_in(&home, &s.cli_caps);
                    if !catalog.is_empty() {
                        s.models = build_claude_models_list(&s.cli_caps, &[], catalog);
                    }
                }
            }
            append_custom_models(&mut s.models, kind, &cfg, &s.cli_caps);
            apply_config_state(s, kind, &cfg);
            refresh_sub_cap_flags(s);
        }
    }
    Some(disk.items)
}

/// Loads previously detected subscription metadata from `~/.lscode/subscriptions-cache.json` (<1ms)
/// so CLI startup never blocks spawning 20+ external CLI probes. Contains zero credentials.
pub fn load_cached_from_disk() -> Vec<DetectedSub> {
    if let Ok(r) = DETECTED.read() {
        if !r.is_empty() {
            return r.clone();
        }
    }
    let path = cache_disk_path();
    let mtime = disk_cache_mtime(&path);
    let Some(items) = read_disk_cache_items(&path) else {
        return Vec::new();
    };
    if let Ok(mut w) = DETECTED.write() {
        if w.is_empty() {
            *w = items.clone();
        }
    }
    if let (Some(mt), Ok(mut st)) = (mtime, CACHE_DISK_STAMP.write()) {
        *st = Some((path, mt));
    }
    items
}

/// Reloads `~/.lscode/subscriptions-cache.json` when another LS Code process (e.g. desktop window
/// scanning/connecting subscriptions while the daemon is already running) wrote a newer cache.
pub fn reload_cached_from_disk_if_newer() -> Option<Vec<DetectedSub>> {
    let path = cache_disk_path();
    let mtime = disk_cache_mtime(&path)?;
    let same = CACHE_DISK_STAMP
        .read()
        .ok()
        .and_then(|g| g.clone())
        .is_some_and(|(p, t)| p == path && t == mtime);
    if same {
        return None;
    }
    let items = read_disk_cache_items(&path)?;
    if let Ok(mut w) = DETECTED.write() {
        *w = items.clone();
    }
    if let Ok(mut st) = CACHE_DISK_STAMP.write() {
        *st = Some((path, mtime));
    }
    Some(items)
}

/// True when the on-disk subscription detection cache exists, matches this LS Code version,
/// and is newer than `max_age_secs`.
pub fn cache_is_fresh(max_age_secs: u64) -> bool {
    let Ok(raw) = std::fs::read_to_string(cache_disk_path()) else {
        return false;
    };
    let Ok(disk) = serde_json::from_str::<SubCacheDisk>(&raw) else {
        return false;
    };
    !disk.items.is_empty()
        && disk.version == crate::api::VERSION
        && now_epoch_secs().saturating_sub(disk.cached_at) < max_age_secs
}

static WARM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static WARM_DONE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

fn probe_stamp_path() -> PathBuf {
    crate::settings::home_dir().join("subscriptions-cache.probe")
}

/// Claims permission to run a background subscription warm-up.
/// Prevents both in-process duplicate refreshes and cross-process bursts when `lscode app` and
/// `lscode daemon` boot within a second of each other.
pub fn claim_background_warm(max_age_secs: u64) -> bool {
    if cache_is_fresh(max_age_secs) {
        return false;
    }
    if WARM_IN_FLIGHT.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return false;
    }
    let stamp = probe_stamp_path();
    let other_active = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(60));
    if other_active {
        WARM_IN_FLIGHT.store(false, Ordering::Release);
        return false;
    }
    if let Some(dir) = stamp.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&stamp, now_epoch_secs().to_string());
    true
}

/// Releases a background warm-up claim once `detect_all()` finishes.
pub fn release_background_warm() {
    let _ = std::fs::remove_file(probe_stamp_path());
    WARM_IN_FLIGHT.store(false, Ordering::Release);
    WARM_DONE.notify_waiters();
}

/// Waits up to `max_wait` for an in-flight startup background subscription scan to finish.
/// Returns immediately when no startup scan is running.
#[allow(dead_code)]
pub async fn wait_background_warm(max_wait: Duration) {
    if !WARM_IN_FLIGHT.load(Ordering::Acquire) {
        return;
    }
    let notified = WARM_DONE.notified();
    if !WARM_IN_FLIGHT.load(Ordering::Acquire) {
        return;
    }
    let _ = tokio::time::timeout(max_wait, notified).await;
}

fn save_cached_to_disk(items: &[DetectedSub]) {
    let path = cache_disk_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let disk = SubCacheDisk {
        cached_at: now_epoch_secs(),
        version: crate::api::VERSION.to_string(),
        items: items.to_vec(),
    };
    if let Ok(text) = serde_json::to_string(&disk) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path)).is_ok() {
            if let (Some(mt), Ok(mut st)) = (disk_cache_mtime(&path), CACHE_DISK_STAMP.write()) {
                *st = Some((path, mt));
            }
        }
    }
}

/// Latest detected subscriptions from memory (hydrating or refreshing from disk cache if another
/// LS Code process wrote newer subscription scan results).
pub fn cached() -> Vec<DetectedSub> {
    if let Some(fresh) = reload_cached_from_disk_if_newer() {
        return fresh;
    }
    let mem = DETECTED.read().map(|v| v.clone()).unwrap_or_default();
    if !mem.is_empty() {
        return mem;
    }
    load_cached_from_disk()
}

/// Resolves an active subscription model into its live route (CLI binary or Z.AI API plan + model metadata).
pub fn route(model_id: &str) -> Option<SubRoute> {
    let rest = model_id.strip_prefix(PREFIX)?;
    let (kind_id, raw_slug) = rest.split_once('/')?;
    let kind = SubKind::from_id(kind_id)?;
    #[cfg(test)]
    if test_case(model_id).is_some() {
        // Keep the fixture independent of installed CLIs and the shared discovery cache.
        let cli_caps = CliCaps::default();
        return Some(SubRoute {
            kind,
            model: fallback_discovered_model(kind, raw_slug, &cli_caps),
            binary: Some(std::env::current_exe().unwrap()),
            cli_caps,
        });
    }
    let cfg = load_config();
    if cfg.disabled.iter().any(|x| x == kind.id()) {
        return None;
    }

    let list = cached();
    if let Some(mut d) = list.into_iter().find(|s| s.id == kind.id()) {
        apply_config_state(&mut d, kind, &cfg);
        if !d.enabled || !d.installed {
            return None;
        }
        let binary = if kind.is_cli() {
            let custom = cfg.custom_paths.get(kind.id()).map(String::as_str).filter(|p| !p.trim().is_empty());
            if let Some(cp) = custom {
                find_binary(kind, Some(cp))
            } else if !d.binary_path.is_empty() && Path::new(&d.binary_path).is_file() {
                Some(PathBuf::from(&d.binary_path))
            } else {
                find_binary(kind, None)
            }
        } else {
            None
        };
        if kind.is_cli() && binary.is_none() {
            return None;
        }
        let model = d
            .models
            .into_iter()
            .find(|m| m.id == model_id)
            .unwrap_or_else(|| fallback_discovered_model(kind, raw_slug, &d.cli_caps));
        return Some(SubRoute { kind, model, binary, cli_caps: d.cli_caps });
    }

    // Fallback when cache hasn't been populated yet (e.g. headless subcommand).
    if kind.is_cli() {
        let binary = find_binary(kind, cfg.custom_paths.get(kind.id()).map(String::as_str))?;
        let model = fallback_discovered_model(kind, raw_slug, &CliCaps::default());
        return Some(SubRoute { kind, model, binary: Some(binary), cli_caps: CliCaps::default() });
    }
    if load_zai_key().is_some() {
        let model = fallback_discovered_model(kind, raw_slug, &CliCaps::default());
        return Some(SubRoute { kind, model, binary: None, cli_caps: CliCaps::default() });
    }
    None
}

fn fallback_discovered_model(kind: SubKind, raw_slug: &str, caps: &CliCaps) -> DiscoveredModel {
    let is_default = raw_slug.is_empty() || raw_slug == "default";
    let cli_model = if is_default { String::new() } else { raw_slug.to_string() };
    let name = if is_default {
        format!("{} · Default", kind.short_label())
    } else {
        prettify_model_name(raw_slug)
    };
    let (vision, video, audio, reasoning, ctx) = infer_capabilities(kind, raw_slug);
    let efforts = if !caps.effort_choices.is_empty() {
        caps.effort_choices.clone()
    } else {
        default_efforts_for(kind)
    };
    DiscoveredModel {
        id: format!("{PREFIX}{}/{}", kind.id(), if is_default { "default" } else { raw_slug }),
        cli_model,
        name,
        description: format!("Runs via your connected {} subscription.", kind.name()),
        context_length: ctx,
        max_output_tokens: 64_000,
        vision,
        video,
        audio,
        reasoning,
        efforts,
        default_effort: default_effort_for(kind),
        effort_models: BTreeMap::new(),
        custom: false,
    }
}

pub fn why_gone(model_id: &str) -> String {
    let Some(kind) = kind_of_model(model_id) else {
        return "that subscription model is not recognized".to_string();
    };
    let cfg = load_config();
    if cfg.disabled.iter().any(|x| x == kind.id()) {
        return format!("{} is turned off in Settings → Subscriptions", kind.name());
    }
    if let Some(d) = cached().into_iter().find(|s| s.id == kind.id()) {
        if !d.installed {
            if d.desktop_detected {
                return format!("{} Desktop was detected, but the `{}` CLI is not installed yet", kind.name(), kind.cli_name());
            }
            if !kind.is_cli() {
                return format!("{} is not connected yet — open Settings → Subscriptions to connect", kind.name());
            }
            return format!("{} CLI ({}) is not installed on this computer", kind.name(), kind.cli_name());
        }
        if !d.signed_in && !cfg.force_enabled.iter().any(|x| x == kind.id()) {
            return format!("{} is not signed in yet — open Settings → Subscriptions and click Sign in", kind.name());
        }
    }
    format!("{} is not connected right now — open Settings → Subscriptions to reconnect", kind.name())
}

pub fn gone(model_id: &str) -> String {
    format!("Cannot use {model_id}: {}.", why_gone(model_id))
}

/// Appends models from all active (auto-connected or manually enabled) subscriptions to `models`.
/// Removes stale `sub:*` entries first and reconciles with `~/.lscode/subscriptions.json`.
pub fn extend(models: &mut Vec<ModelInfo>) {
    models.retain(|m| !is_subscription_id(&m.id));
    let cfg = load_config();
    let detected = cached();
    for mut sub in detected {
        let Some(kind) = SubKind::from_id(&sub.id) else { continue };
        apply_config_state(&mut sub, kind, &cfg);
        if !sub.enabled || !sub.installed {
            continue;
        }
        let sub_label = if sub.plan_label.is_empty() || sub.plan_label.eq_ignore_ascii_case(kind.short_label()) {
            kind.short_label().to_string()
        } else {
            format!("{} · {}", kind.short_label(), sub.plan_label)
        };
        let mut combined = sub.models.clone();
        append_custom_models(&mut combined, kind, &cfg, &sub.cli_caps);
        for m in combined {
            let ctx = cfg.learned_context.get(&m.id).copied().filter(|&c| c > m.context_length).unwrap_or(m.context_length);
            let effort_levels: Vec<_> = m
                .efforts
                .iter()
                .filter(|e| m.effort_models.contains_key(*e) || accepts_effort(kind, &sub.cli_caps, e))
                .map(|e| EffortLevel { id: e.clone(), name: effort_label(e) })
                .collect();
            let default_effort = m.default_effort.clone().filter(|id| effort_levels.iter().any(|level| &level.id == id));
            models.push(ModelInfo {
                id: m.id.clone(),
                name: m.name.clone(),
                description: (!m.description.is_empty()).then_some(m.description.clone()),
                context_length: ctx,
                max_output_tokens: m.max_output_tokens,
                pricing: Pricing { input_per_1m: 0.0, output_per_1m: 0.0 },
                capabilities: Capabilities {
                    tools: true,
                    vision: m.vision,
                    video: m.video,
                    audio: m.audio,
                    reasoning: m.reasoning,
                },
                effort_levels,
                default_effort,
                free: false,
                free_until: String::new(),
                provider: String::new(),
                local: false,
                local_runtime: String::new(),
                local_size: String::new(),
                subscription: sub_label.clone(),
                team_name: String::new(),
                team_provider: String::new(),
                team_provider_id: String::new(),
                max_images: None,
                max_image_bytes: None,
                max_single_image_bytes: None,
            });
        }
    }
}

/// JSON payload for Desktop Studio's `Settings → Subscriptions` page.
pub fn view() -> Value {
    let cfg = load_config();
    let list = cached();
    let mut items: Vec<DetectedSub> = if list.is_empty() {
        ALL_KINDS.iter().map(|k| placeholder_sub(*k, &cfg)).collect()
    } else {
        list
    };
    for s in items.iter_mut() {
        if let Some(kind) = SubKind::from_id(&s.id) {
            apply_config_state(s, kind, &cfg);
            append_custom_models(&mut s.models, kind, &cfg, &s.cli_caps);
            refresh_sub_cap_flags(s);
        }
    }
    let connected = items.iter().filter(|s| s.enabled && s.installed).count();
    let installed = items.iter().filter(|s| s.installed || s.desktop_detected).count();
    json!({
        "auto_connect": cfg.auto_connect,
        "connected": connected,
        "installed": installed,
        "zai_region": cfg.zai_region,
        "items": items,
    })
}

fn append_custom_models(models: &mut Vec<DiscoveredModel>, kind: SubKind, cfg: &SubConfig, cli_caps: &CliCaps) {
    let Some(customs) = cfg.custom_models.get(kind.id()) else { return };
    for raw in customs {
        let slug = raw.trim();
        if slug.is_empty() {
            continue;
        }
        let id = format!("{PREFIX}{}/{slug}", kind.id());
        if models.iter().any(|m| m.id == id || m.cli_model == slug) {
            continue;
        }
        let mut m = fallback_discovered_model(kind, slug, cli_caps);
        m.custom = true;
        models.push(m);
    }
}

fn refresh_sub_cap_flags(s: &mut DetectedSub) {
    s.supports_video = s.models.iter().any(|m| m.video);
    s.supports_audio = s.models.iter().any(|m| m.audio);
    s.supports_vision = s.models.iter().any(|m| m.vision);
    s.supports_efforts = s.models.iter().any(|m| !m.efforts.is_empty()) || s.cli_caps.supports_effort || s.cli_caps.supports_variant;
}

fn placeholder_sub(kind: SubKind, cfg: &SubConfig) -> DetectedSub {
    let custom_path = cfg.custom_paths.get(kind.id()).cloned().unwrap_or_default();
    let mut sub = DetectedSub {
        id: kind.id().to_string(),
        name: kind.name().to_string(),
        short_label: kind.short_label().to_string(),
        vendor: kind.vendor().to_string(),
        cli_name: kind.cli_name().to_string(),
        transport: if kind.is_cli() { "cli".to_string() } else { "api_plan".to_string() },
        installed: false,
        desktop_detected: false,
        desktop_path: String::new(),
        binary_path: String::new(),
        custom_path,
        version: String::new(),
        signed_in: false,
        auth_method: String::new(),
        account_label: String::new(),
        plan_label: String::new(),
        quota_summary: String::new(),
        enabled: false,
        auto_connected: false,
        status: "not_installed".to_string(),
        note: if kind.is_cli() {
            format!("Checking for {} CLI…", kind.cli_name())
        } else {
            "Checking for Z.AI GLM Coding Plan…".to_string()
        },
        install_cmd: kind.install_cmd().to_string(),
        docs_url: kind.docs_url().to_string(),
        default_model_id: kind.default_model_id(),
        supports_video: false,
        supports_audio: false,
        supports_vision: true,
        supports_efforts: false,
        cli_caps: CliCaps::default(),
        models: default_models_for(kind, &CliCaps::default()),
    };
    refresh_sub_cap_flags(&mut sub);
    sub
}

fn default_efforts_for(kind: SubKind) -> Vec<String> {
    match kind {
        SubKind::Claude => vec!["low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()],
        SubKind::Antigravity => vec!["none".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()],
        SubKind::Codex => vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        SubKind::Copilot => vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        SubKind::Kimi => vec!["low".into(), "high".into(), "max".into()],
        SubKind::OpenCode => vec!["low".into(), "medium".into(), "high".into(), "max".into()],
        SubKind::Gemini | SubKind::Zai => Vec::new(),
    }
}

fn default_effort_for(kind: SubKind) -> Option<String> {
    match kind {
        SubKind::Claude | SubKind::Codex | SubKind::Copilot | SubKind::OpenCode => Some("medium".into()),
        SubKind::Antigravity => Some("high".into()),
        SubKind::Kimi => Some("high".into()),
        SubKind::Gemini | SubKind::Zai => None,
    }
}

fn default_models_for(kind: SubKind, caps: &CliCaps) -> Vec<DiscoveredModel> {
    let efforts = if !caps.effort_choices.is_empty() {
        caps.effort_choices.clone()
    } else {
        default_efforts_for(kind)
    };
    match kind {
        SubKind::Claude => vec![
            DiscoveredModel {
                id: "sub:claude/default".into(),
                cli_model: String::new(),
                name: "Claude Code · Default".into(),
                description: "Follows your Claude Code CLI's active default model automatically.".into(),
                context_length: 200_000,
                max_output_tokens: 64_000,
                vision: true,
                video: false,
                audio: false,
                reasoning: true,
                efforts: efforts.clone(),
                default_effort: Some("medium".into()),
                effort_models: BTreeMap::new(),
                custom: false,
            },
            DiscoveredModel {
                id: "sub:claude/sonnet".into(),
                cli_model: "sonnet".into(),
                name: "Claude Sonnet".into(),
                description: "Evergreen Anthropic Sonnet alias via your Claude Code subscription.".into(),
                context_length: 200_000,
                max_output_tokens: 64_000,
                vision: true,
                video: false,
                audio: false,
                reasoning: true,
                efforts: efforts.clone(),
                default_effort: Some("medium".into()),
                effort_models: BTreeMap::new(),
                custom: false,
            },
            DiscoveredModel {
                id: "sub:claude/opus".into(),
                cli_model: "opus".into(),
                name: "Claude Opus".into(),
                description: "Evergreen Anthropic Opus alias via your Claude Code subscription.".into(),
                context_length: 200_000,
                max_output_tokens: 64_000,
                vision: true,
                video: false,
                audio: false,
                reasoning: true,
                efforts: efforts.clone(),
                default_effort: Some("high".into()),
                effort_models: BTreeMap::new(),
                custom: false,
            },
            DiscoveredModel {
                id: "sub:claude/haiku".into(),
                cli_model: "haiku".into(),
                name: "Claude Haiku".into(),
                description: "Fast evergreen Anthropic Haiku alias via your Claude Code subscription.".into(),
                context_length: 200_000,
                max_output_tokens: 64_000,
                vision: true,
                video: false,
                audio: false,
                reasoning: true,
                efforts: efforts.iter().filter(|e| e.as_str() != "max").cloned().collect(),
                default_effort: Some("low".into()),
                effort_models: BTreeMap::new(),
                custom: false,
            },
        ],
        SubKind::Antigravity => vec![DiscoveredModel {
            id: "sub:agy/default".into(),
            cli_model: String::new(),
            name: "Antigravity · Default".into(),
            description: "Uses your Google Antigravity account's active default model.".into(),
            context_length: 1_000_000,
            max_output_tokens: 65_536,
            vision: true,
            video: true,
            audio: true,
            reasoning: true,
            efforts,
            default_effort: Some("high".into()),
            effort_models: BTreeMap::new(),
            custom: false,
        }],
        SubKind::Kimi => vec![DiscoveredModel {
            id: "sub:kimi/default".into(),
            cli_model: String::new(),
            name: "Kimi Code · Default".into(),
            description: "Uses your Kimi Code CLI's active default model (supports video & vision).".into(),
            context_length: 256_000,
            max_output_tokens: 64_000,
            vision: true,
            video: true,
            audio: false,
            reasoning: true,
            efforts,
            default_effort: Some("high".into()),
            effort_models: BTreeMap::new(),
            custom: false,
        }],
        SubKind::Codex => vec![DiscoveredModel {
            id: "sub:codex/default".into(),
            cli_model: String::new(),
            name: "ChatGPT Codex · Default".into(),
            description: "Uses your OpenAI ChatGPT / Codex CLI's latest active model.".into(),
            context_length: 256_000,
            max_output_tokens: 64_000,
            vision: true,
            video: false,
            audio: false,
            reasoning: true,
            efforts,
            default_effort: Some("medium".into()),
            effort_models: BTreeMap::new(),
            custom: false,
        }],
        SubKind::Gemini => vec![
            DiscoveredModel {
                id: "sub:gemini/default".into(),
                cli_model: String::new(),
                name: "Gemini CLI · Auto".into(),
                description: "Tracks Google Gemini CLI's latest default model automatically (video, audio & vision).".into(),
                context_length: 1_000_000,
                max_output_tokens: 65_536,
                vision: true,
                video: true,
                audio: true,
                reasoning: true,
                efforts: efforts.clone(),
                default_effort: None,
                effort_models: BTreeMap::new(),
                custom: false,
            },
            DiscoveredModel {
                id: "sub:gemini/pro".into(),
                cli_model: "pro".into(),
                name: "Gemini Pro (Auto)".into(),
                description: "Evergreen Gemini Pro alias via your Google AI subscription.".into(),
                context_length: 1_000_000,
                max_output_tokens: 65_536,
                vision: true,
                video: true,
                audio: true,
                reasoning: true,
                efforts: efforts.clone(),
                default_effort: None,
                effort_models: BTreeMap::new(),
                custom: false,
            },
            DiscoveredModel {
                id: "sub:gemini/flash".into(),
                cli_model: "flash".into(),
                name: "Gemini Flash (Auto)".into(),
                description: "Fast evergreen Gemini Flash alias via your Google AI subscription.".into(),
                context_length: 1_000_000,
                max_output_tokens: 65_536,
                vision: true,
                video: true,
                audio: true,
                reasoning: true,
                efforts,
                default_effort: None,
                effort_models: BTreeMap::new(),
                custom: false,
            },
        ],
        SubKind::Zai => Vec::new(),
        SubKind::Copilot => vec![DiscoveredModel {
            id: "sub:copilot/default".into(),
            cli_model: String::new(),
            name: "GitHub Copilot · Default".into(),
            description: "Uses your GitHub Copilot subscription's active default model.".into(),
            context_length: 200_000,
            max_output_tokens: 64_000,
            vision: true,
            video: false,
            audio: false,
            reasoning: true,
            efforts,
            default_effort: Some("medium".into()),
            effort_models: BTreeMap::new(),
            custom: false,
        }],
        SubKind::OpenCode => vec![DiscoveredModel {
            id: "sub:opencode/default".into(),
            cli_model: String::new(),
            name: "OpenCode · Default".into(),
            description: "Uses your OpenCode CLI's active default provider and model.".into(),
            context_length: 200_000,
            max_output_tokens: 64_000,
            vision: true,
            video: false,
            audio: false,
            reasoning: true,
            efforts,
            default_effort: Some("medium".into()),
            effort_models: BTreeMap::new(),
            custom: false,
        }],
    }
}

/// Infers capabilities dynamically from backend + model slug when the upstream CLI doesn't emit a capability list.
fn infer_capabilities(kind: SubKind, slug: &str) -> (bool, bool, bool, bool, u64) {
    let low = slug.to_ascii_lowercase();
    let is_gemini = kind == SubKind::Gemini || low.contains("gemini") || low.contains("orchestrator");
    let is_kimi = kind == SubKind::Kimi || low.contains("kimi");
    let is_glm_vision = low.contains("glm") && (low.ends_with('v') || low.contains("-v") || low.contains("vision"));

    let vision = true;
    let video = is_gemini || is_kimi || is_glm_vision;
    let audio = is_gemini;
    let reasoning = true;
    let ctx = if is_gemini {
        1_000_000
    } else if is_kimi {
        256_000
    } else {
        200_000
    };
    (vision, video, audio, reasoning, ctx)
}

/// Enables or disables a subscription backend in `~/.lscode/subscriptions.json` and updates cache.
pub fn set_enabled(id: &str, on: bool) -> Result<String, String> {
    let kind = SubKind::from_id(id).ok_or_else(|| format!("Unknown subscription \"{id}\"."))?;
    let mut cfg = load_config();
    if on {
        cfg.disabled.retain(|x| x != kind.id());
        if !cfg.force_enabled.iter().any(|x| x == kind.id()) {
            cfg.force_enabled.push(kind.id().to_string());
        }
    } else {
        cfg.force_enabled.retain(|x| x != kind.id());
        if !cfg.disabled.iter().any(|x| x == kind.id()) {
            cfg.disabled.push(kind.id().to_string());
        }
    }
    save_config(&cfg)?;
    recompute_cached_flags(&cfg);
    Ok(if on {
        format!("{} is connected. Pick its models from the model picker.", kind.name())
    } else {
        format!("{} is disconnected from LS Code.", kind.name())
    })
}

/// Toggles global auto-connect for installed & signed-in subscription CLIs.
pub fn set_auto_connect(on: bool) -> Result<String, String> {
    let mut cfg = load_config();
    cfg.auto_connect = on;
    save_config(&cfg)?;
    recompute_cached_flags(&cfg);
    Ok(if on {
        "Auto-connect enabled: installed & signed-in subscriptions connect automatically.".to_string()
    } else {
        "Auto-connect paused: enable subscriptions manually whenever you want them.".to_string()
    })
}

/// Expands a leading `~` or `~/` to the user's home directory.
fn expand_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Sets or clears a custom binary path for a CLI subscription.
pub fn set_custom_path(id: &str, raw_path: &str) -> Result<String, String> {
    let kind = SubKind::from_id(id).ok_or_else(|| format!("Unknown subscription \"{id}\"."))?;
    let trimmed = raw_path.trim().trim_matches('"').trim_matches('\'');
    let mut cfg = load_config();
    if trimmed.is_empty() {
        cfg.custom_paths.remove(kind.id());
        save_config(&cfg)?;
        return Ok(format!("Cleared custom path for {} (using automatic detection).", kind.name()));
    }
    let p = expand_user_path(trimmed);
    if !is_runnable_binary(&p) {
        if p.is_file() {
            return Err(format!("File is not executable: {}", p.display()));
        }
        return Err(format!("File not found: {}", p.display()));
    }
    cfg.custom_paths.insert(kind.id().to_string(), p.display().to_string());
    save_config(&cfg)?;
    Ok(format!("Saved custom {} path: {}", kind.name(), p.display()))
}

/// Pins a custom model slug onto any subscription (future-proof when a vendor ships a new model).
pub fn add_custom_model(id: &str, raw_model: &str) -> Result<String, String> {
    let kind = SubKind::from_id(id).ok_or_else(|| format!("Unknown subscription \"{id}\"."))?;
    let slug = raw_model.trim();
    if slug.is_empty() {
        return Err("Enter a model ID (for example: sonnet, gemini-3-pro, glm-5.4, or gpt-5.3-codex).".to_string());
    }
    let mut cfg = load_config();
    let entry = cfg.custom_models.entry(kind.id().to_string()).or_default();
    if !entry.iter().any(|x| x == slug) {
        entry.push(slug.to_string());
    }
    save_config(&cfg)?;
    recompute_cached_flags(&cfg);
    Ok(format!("Added custom model {slug} under {}.", kind.name()))
}

/// Removes a custom model slug from a subscription.
pub fn remove_custom_model(id: &str, raw_model: &str) -> Result<String, String> {
    let kind = SubKind::from_id(id).ok_or_else(|| format!("Unknown subscription \"{id}\"."))?;
    let slug = raw_model.trim().strip_prefix(&format!("{PREFIX}{}/", kind.id())).unwrap_or(raw_model.trim());
    let mut cfg = load_config();
    if let Some(entry) = cfg.custom_models.get_mut(kind.id()) {
        entry.retain(|x| x != slug);
    }
    save_config(&cfg)?;
    if let Ok(mut list) = DETECTED.write() {
        if let Some(sub) = list.iter_mut().find(|s| s.id == kind.id()) {
            sub.models.retain(|m| !(m.custom && m.cli_model == slug));
        }
    }
    recompute_cached_flags(&cfg);
    Ok(format!("Removed custom model {slug} from {}.", kind.name()))
}

fn record_learned_context(model_id: &str, ctx: u64) {
    if ctx < 32_000 {
        return;
    }
    let mut cfg = load_config();
    let prev = cfg.learned_context.get(model_id).copied().unwrap_or(0);
    if ctx > prev {
        cfg.learned_context.insert(model_id.to_string(), ctx);
        let _ = save_config(&cfg);
    }
}

fn recompute_cached_flags(cfg: &SubConfig) {
    if let Ok(mut list) = DETECTED.write() {
        for sub in list.iter_mut() {
            let Some(kind) = SubKind::from_id(&sub.id) else { continue };
            sub.custom_path = cfg.custom_paths.get(kind.id()).cloned().unwrap_or_default();
            apply_config_state(sub, kind, cfg);
            refresh_sub_cap_flags(sub);
        }
    }
}

fn apply_config_state(sub: &mut DetectedSub, kind: SubKind, cfg: &SubConfig) {
    let explicitly_disabled = cfg.disabled.iter().any(|x| x == kind.id());
    let explicitly_forced = cfg.force_enabled.iter().any(|x| x == kind.id());

    if !sub.installed {
        sub.enabled = false;
        sub.auto_connected = false;
        if sub.desktop_detected {
            sub.status = "desktop_only".to_string();
            sub.note = format!("{} Desktop app detected — install or enable the {} CLI to connect.", kind.name(), kind.cli_name());
        } else {
            sub.status = "not_installed".to_string();
            sub.note = if kind.is_cli() {
                format!("{} CLI not found on this machine.", kind.cli_name())
            } else {
                "Not connected yet — connect your Z.AI GLM Coding Plan key or set ZAI_API_KEY.".to_string()
            };
        }
        return;
    }

    let auto_ready = sub.signed_in && cfg.auto_connect && !explicitly_disabled;
    let manual_ready = explicitly_forced && !explicitly_disabled;
    sub.enabled = auto_ready || manual_ready;
    sub.auto_connected = auto_ready && !explicitly_forced;

    if sub.enabled {
        sub.status = "connected".to_string();
        if !sub.signed_in && manual_ready {
            sub.note = format!("Connected manually via {} — click Test to verify sign-in.", kind.cli_name());
        } else {
            let who = match (sub.plan_label.is_empty(), sub.account_label.is_empty()) {
                (false, false) => format!("{} ({})", sub.plan_label, sub.account_label),
                (false, true) => sub.plan_label.clone(),
                (true, false) => sub.account_label.clone(),
                (true, true) => {
                    if sub.auth_method.is_empty() {
                        "Signed in".to_string()
                    } else {
                        sub.auth_method.clone()
                    }
                }
            };
            let prefix = if sub.auto_connected { "Auto-connected" } else { "Connected" };
            sub.note = if sub.quota_summary.is_empty() {
                format!("{prefix} · {who}")
            } else {
                format!("{prefix} · {who} · {}", sub.quota_summary)
            };
        }
    } else if explicitly_disabled {
        sub.status = "disabled".to_string();
        sub.note = if sub.signed_in {
            "Signed in, but turned off in LS Code.".to_string()
        } else {
            "Turned off in LS Code.".to_string()
        };
    } else if !sub.signed_in {
        sub.status = "needs_login".to_string();
        sub.note = format!("Installed ({}) — sign in to connect.", kind.cli_name());
    } else {
        sub.status = "disabled".to_string();
        sub.note = "Signed in · click Connect to enable in LS Code.".to_string();
    }
}

/// Probes all 8 supported subscriptions in parallel, updates the in-memory cache, and returns the list.
pub async fn detect_all() -> Vec<DetectedSub> {
    #[cfg(test)]
    if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
        let cfg = load_config();
        let list: Vec<DetectedSub> = ALL_KINDS.iter().map(|k| placeholder_sub(*k, &cfg)).collect();
        if let Ok(mut w) = DETECTED.write() {
            *w = list.clone();
        }
        return list;
    }

    let cfg = load_config();
    // Spawn each probe on the Tokio executor so the 8 parallel probes run across worker threads
    // with minimal stack footprint (avoiding large combined state machines on the Windows 1MB main stack).
    let handles: Vec<_> = ALL_KINDS
        .into_iter()
        .map(|kind| {
            let c = cfg.clone();
            tokio::spawn(async move { probe_one(kind, c).await })
        })
        .collect();
    let mut list = Vec::with_capacity(ALL_KINDS.len());
    for (kind, handle) in ALL_KINDS.into_iter().zip(handles) {
        match handle.await {
            Ok(sub) => list.push(sub),
            Err(_) => list.push(placeholder_sub(kind, &cfg)),
        }
    }
    if let Ok(mut w) = DETECTED.write() {
        *w = list.clone();
    }
    save_cached_to_disk(&list);
    list
}

async fn probe_one(kind: SubKind, cfg: SubConfig) -> DetectedSub {
    let mut sub = placeholder_sub(kind, &cfg);

    // Special API-backed Coding Plan: Z.AI (GLM Coding Plan)
    if kind == SubKind::Zai {
        let check_keychain = cfg.force_enabled.iter().any(|x| x == "zai");
        if let Some((key, base, src)) = load_zai_key_with_source(check_keychain) {
            sub.installed = true;
            sub.signed_in = true;
            sub.binary_path = base.clone();
            sub.auth_method = src.to_string();
            sub.plan_label = if base.contains("bigmodel.cn") { "Coding Plan (CN)".to_string() } else { "Coding Plan".to_string() };
            if let Ok(models) = fetch_zai_models(&base, &key).await {
                if !models.is_empty() {
                    sub.default_model_id = models[0].id.clone();
                    sub.models = models;
                }
            }
        }
        append_custom_models(&mut sub.models, kind, &cfg, &sub.cli_caps);
        apply_config_state(&mut sub, kind, &cfg);
        refresh_sub_cap_flags(&mut sub);
        return sub;
    }

    // Check Desktop App presence (especially helpful for Antigravity UI & Kimi Desktop!)
    if let Some(desktop) = find_desktop_app(kind) {
        sub.desktop_detected = true;
        sub.desktop_path = desktop.display().to_string();
    }

    let custom = cfg.custom_paths.get(kind.id()).cloned().unwrap_or_default();
    let binary = find_binary(kind, (!custom.is_empty()).then_some(custom.as_str()));
    let Some(bin) = binary else {
        apply_config_state(&mut sub, kind, &cfg);
        refresh_sub_cap_flags(&mut sub);
        return sub;
    };
    sub.installed = true;
    sub.binary_path = bin.display().to_string();

    match kind {
        SubKind::Claude => {
            let (ver, auth, help) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["auth", "status"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = help {
                sub.cli_caps = parse_cli_help(&h);
            }
            if let Some(raw) = auth {
                if let Some(info) = parse_claude_auth_status(&raw) {
                    sub.signed_in = info.logged_in;
                    sub.auth_method = info.auth_method;
                    sub.account_label = info.email;
                    sub.plan_label = info.plan_label;
                } else {
                    let low = raw.to_ascii_lowercase();
                    if (low.contains("logged in") || low.contains("authenticated"))
                        && !low.contains("not logged in")
                        && !low.contains("logged in: false")
                    {
                        sub.signed_in = true;
                        sub.auth_method = "Claude Account".to_string();
                        sub.plan_label = "Claude Code".to_string();
                    }
                }
            }
            if !sub.signed_in {
                // Existence/metadata-only fallback for Linux/macOS installs where `claude auth status`
                // timed out or returned non-JSON (never reads or extracts OAuth tokens).
                let cfg_dir = claude_config_dir();
                let has_oauth_meta = |p: PathBuf| {
                    std::fs::read_to_string(p).ok().is_some_and(|t| t.contains("\"oauthAccount\""))
                };
                let has_creds = cfg_dir
                    .as_ref()
                    .is_some_and(|d| d.join(".credentials.json").is_file() || has_oauth_meta(d.join(".claude.json")))
                    || dirs::home_dir().is_some_and(|h| has_oauth_meta(h.join(".claude.json")));
                if has_creds {
                    sub.signed_in = true;
                    sub.auth_method = "Claude Account".to_string();
                    sub.plan_label = "Claude Code".to_string();
                }
            }
            if !sub.signed_in && std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty()) {
                sub.signed_in = true;
                sub.auth_method = "ANTHROPIC_API_KEY".to_string();
                sub.plan_label = "API Key".to_string();
            }
            sub.models = discover_claude_models(&sub.cli_caps);
        }

        SubKind::Antigravity => {
            let (ver, help, models_out, usage_out) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
                run_quick(&bin, &["models"], Duration::from_secs(8)),
                run_quick(&bin, &["usage"], Duration::from_secs(8)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = help {
                sub.cli_caps = parse_cli_help(&h);
            }
            let parsed_models = models_out.as_deref().map(|raw| parse_agy_models(raw, &sub.cli_caps)).unwrap_or_default();
            if !parsed_models.is_empty() {
                sub.signed_in = true;
                sub.auth_method = "Google Account".to_string();
                sub.plan_label = "Google AI".to_string();
                let mut all = default_models_for(kind, &sub.cli_caps);
                all.extend(parsed_models);
                sub.models = all;
            }
            if let Some(u_raw) = usage_out {
                let q = parse_agy_usage(&u_raw);
                if !q.is_empty() {
                    sub.signed_in = true;
                    sub.auth_method = "Google Account".to_string();
                    if sub.plan_label.is_empty() {
                        sub.plan_label = "Google AI".to_string();
                    }
                    sub.quota_summary = q;
                }
            }
            if !sub.signed_in {
                let home = dirs::home_dir();
                let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                let has_cfg = home.as_ref().is_some_and(|h| {
                    h.join(".gemini").join("antigravity-cli").join("settings.json").is_file()
                        || h.join(".gemini").join("antigravity").is_dir()
                        || h.join(".config").join("antigravity").is_dir()
                        || h.join(".config").join("Antigravity").join("User").join("globalStorage").join("state.vscdb").is_file()
                        || h.join("Library").join("Application Support").join("Antigravity").join("User").join("globalStorage").join("state.vscdb").is_file()
                }) || xdg_cfg.as_ref().is_some_and(|c| {
                    c.join("antigravity").is_dir()
                        || c.join("Antigravity").join("User").join("globalStorage").join("state.vscdb").is_file()
                });
                if has_cfg {
                    sub.signed_in = true;
                    sub.auth_method = "Google Account".to_string();
                    sub.plan_label = "Antigravity".to_string();
                }
            }
        }

        SubKind::Kimi => {
            let (ver, help, prov_json) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
                run_quick(&bin, &["provider", "list", "--json"], Duration::from_secs(7)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = help {
                sub.cli_caps = parse_cli_help(&h);
            }
            if let Some(raw) = prov_json {
                let (has_oauth, has_any_provider, models) = parse_kimi_providers_json(&raw);
                if has_oauth || has_any_provider {
                    sub.signed_in = true;
                    sub.auth_method = if has_oauth { "Kimi OAuth".to_string() } else { "Kimi Config".to_string() };
                    sub.plan_label = if has_oauth { "Kimi Code".to_string() } else { "Configured".to_string() };
                }
                if !models.is_empty() {
                    let mut all = default_models_for(kind, &sub.cli_caps);
                    // Propagate best discovered capabilities onto Kimi Default as well
                    if let Some(first) = models.first() {
                        all[0].context_length = first.context_length;
                        all[0].video = models.iter().any(|m| m.video);
                        all[0].vision = models.iter().any(|m| m.vision);
                        if !first.efforts.is_empty() {
                            all[0].efforts = first.efforts.clone();
                            all[0].default_effort = first.default_effort.clone();
                        }
                    }
                    all.extend(models);
                    sub.models = all;
                }
            }
            if !sub.signed_in {
                let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                let has_cfg = dirs::home_dir().is_some_and(|h| {
                    h.join(".kimi-code").join("config.toml").is_file()
                        || h.join(".kimi").join("config.toml").is_file()
                        || h.join(".kimi").join("credentials.json").is_file()
                        || h.join(".config").join("kimi").join("config.toml").is_file()
                }) || xdg_cfg.as_ref().is_some_and(|c| c.join("kimi").join("config.toml").is_file());
                if has_cfg {
                    sub.signed_in = true;
                    sub.auth_method = "Kimi Config".to_string();
                    sub.plan_label = "Kimi Code".to_string();
                }
            }
        }

        SubKind::Codex => {
            let (ver, help, exec_help, status_out) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
                run_quick(&bin, &["exec", "--help"], Duration::from_secs(6)),
                run_quick(&bin, &["login", "status"], Duration::from_secs(6)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            let combined_help = match (help, exec_help) {
                (Some(h), Some(eh)) => format!("{h}\n{eh}"),
                (Some(h), None) => h,
                (None, Some(eh)) => eh,
                (None, None) => String::new(),
            };
            if !combined_help.is_empty() {
                sub.cli_caps = parse_cli_help(&combined_help);
            }
            if let Some(st) = status_out {
                let low = st.to_ascii_lowercase();
                if low.contains("logged in") && !low.contains("not logged in") {
                    sub.signed_in = true;
                    sub.auth_method = if low.contains("chatgpt") { "ChatGPT Account".to_string() } else { "OpenAI".to_string() };
                    sub.plan_label = if low.contains("chatgpt") { "ChatGPT".to_string() } else { "Codex".to_string() };
                }
            }
            if !sub.signed_in {
                // Existence-only check of official Codex auth file (never reads tokens) or env var.
                let has_auth = codex_home_dir().is_some_and(|h| h.join("auth.json").is_file())
                    || std::env::var("OPENAI_API_KEY").is_ok_and(|v| !v.trim().is_empty());
                if has_auth {
                    sub.signed_in = true;
                    sub.auth_method = "Codex Auth".to_string();
                    sub.plan_label = "ChatGPT".to_string();
                }
            }
            // Dynamically surface live Codex models from non-secret `$CODEX_HOME/models_cache.json`
            // and the configured default model from `$CODEX_HOME/config.toml` (never reads auth tokens).
            let cfg_model = read_codex_configured_model();
            let mut models = read_codex_cached_models(cfg_model.as_deref());
            if models.is_empty() {
                models = default_models_for(kind, &sub.cli_caps);
            }
            if let Some(cm) = cfg_model {
                if !models.iter().any(|m| m.cli_model.eq_ignore_ascii_case(&cm)) {
                    let mut m = fallback_discovered_model(kind, &cm, &sub.cli_caps);
                    m.description = "Configured model from ~/.codex/config.toml.".to_string();
                    models.insert(0, m);
                }
            }
            sub.models = models;
        }

        SubKind::Gemini => {
            let (ver, help) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = help {
                sub.cli_caps = parse_cli_help(&h);
            }
            let home = dirs::home_dir();
            let has_oauth = home.as_ref().is_some_and(|h| {
                h.join(".gemini").join("oauth_creds.json").is_file()
                    || h.join(".gemini").join("google_accounts.json").is_file()
                    || std::fs::read_to_string(h.join(".gemini").join("settings.json"))
                        .ok()
                        .is_some_and(|t| t.contains("\"selectedAuthType\"") || t.contains("\"oauth-personal\""))
            });
            let has_env = std::env::var("GEMINI_API_KEY").is_ok_and(|v| !v.trim().is_empty())
                || std::env::var("GOOGLE_API_KEY").is_ok_and(|v| !v.trim().is_empty());
            if has_oauth {
                sub.signed_in = true;
                sub.auth_method = "Google Account".to_string();
                sub.plan_label = "Google AI".to_string();
            } else if has_env {
                sub.signed_in = true;
                sub.auth_method = "API key env".to_string();
                sub.plan_label = "Gemini API".to_string();
            }
            sub.models = default_models_for(kind, &sub.cli_caps);
        }

        SubKind::Copilot => {
            let (ver, help) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["--help"], Duration::from_secs(6)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = help {
                sub.cli_caps = parse_cli_help(&h);
            }
            // Existence-only check of ~/.copilot, XDG github-copilot, gh hosts.yml, or GITHUB_TOKEN / GH_TOKEN (never reading secrets).
            let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
            let has_cfg = dirs::home_dir().is_some_and(|h| {
                h.join(".copilot").join("config.json").is_file()
                    || h.join(".config").join("github-copilot").is_dir()
                    || h.join(".config").join("gh").join("hosts.yml").is_file()
            }) || xdg_cfg.as_ref().is_some_and(|c| {
                c.join("github-copilot").is_dir() || c.join("gh").join("hosts.yml").is_file()
            });
            let has_env = std::env::var("GH_TOKEN").is_ok_and(|v| !v.trim().is_empty())
                || std::env::var("GITHUB_TOKEN").is_ok_and(|v| !v.trim().is_empty());
            if has_cfg || has_env {
                sub.signed_in = true;
                sub.auth_method = if has_cfg { "GitHub Account".to_string() } else { "GitHub Token".to_string() };
                sub.plan_label = "Copilot".to_string();
            }
            sub.models = default_models_for(kind, &sub.cli_caps);
        }

        SubKind::OpenCode => {
            let (ver, run_help, models_out) = tokio::join!(
                run_quick(&bin, &["--version"], Duration::from_secs(6)),
                run_quick(&bin, &["run", "--help"], Duration::from_secs(6)),
                run_quick(&bin, &["models"], Duration::from_secs(8)),
            );
            if let Some(v) = ver {
                sub.version = parse_version_line(&v);
            }
            if let Some(h) = run_help {
                sub.cli_caps = parse_cli_help(&h);
            }
            let parsed = models_out.as_deref().map(|raw| parse_opencode_models(raw, &sub.cli_caps)).unwrap_or_default();
            if !parsed.is_empty() {
                sub.signed_in = true;
                sub.auth_method = "OpenCode Providers".to_string();
                sub.plan_label = format!("{} models", parsed.len());
                let mut all = default_models_for(kind, &sub.cli_caps);
                all.extend(parsed);
                sub.models = all;
            } else {
                let xdg_data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
                let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                let has_auth = dirs::home_dir().is_some_and(|h| {
                    h.join(".local").join("share").join("opencode").join("auth.json").is_file()
                        || h.join(".config").join("opencode").join("opencode.json").is_file()
                }) || xdg_data.as_ref().is_some_and(|d| d.join("opencode").join("auth.json").is_file())
                    || xdg_cfg.as_ref().is_some_and(|c| c.join("opencode").join("opencode.json").is_file());
                if has_auth {
                    sub.signed_in = true;
                    sub.auth_method = "OpenCode Providers".to_string();
                    sub.plan_label = "OpenCode".to_string();
                }
            }
        }

        SubKind::Zai => {}
    }

    append_custom_models(&mut sub.models, kind, &cfg, &sub.cli_caps);
    apply_config_state(&mut sub, kind, &cfg);
    refresh_sub_cap_flags(&mut sub);
    sub
}

// ---- Dynamic parsers for live CLI output & config metadata ----

/// Inspects `<cli> --help` text to discover supported flags without hardcoding version assumptions.
pub fn parse_cli_help(help: &str) -> CliCaps {
    let low = help.to_ascii_lowercase();
    let supports_effort = low.contains("--effort");
    let supports_variant = low.contains("--variant");
    let supports_stream_json = low.contains("stream-json");
    let supports_json = low.contains("--json") || low.contains("\"json\"");
    let supports_resume = low.contains("--resume") || low.contains("--session") || low.contains("--conversation") || low.contains("\n  resume ");
    let supports_approve_for_me = low.contains("--approve-for-me");
    let supports_full_auto = low.contains("--full-auto");
    let supports_skip_git_repo_check = low.contains("--skip-git-repo-check");
    let supports_ephemeral = low.contains("--ephemeral");
    let supports_auto = low.contains(" --auto") || low.contains("\n      --auto") || low.contains("\n  --auto");
    let supports_additional_mcp_config = low.contains("--additional-mcp-config");
    let supports_system_prompt_file = low.contains("--system-prompt-file") || low.contains("--system-prompt[-file]");
    let supports_allow_bypass = low.contains("--allow-dangerously-skip-permissions");

    // Collect an option line together with its indented continuation lines so wrapped help blocks
    // (e.g. Claude Code's `--effort <level>\n  (low, medium, high, xhigh, max)` and `--model <model>`)
    // are parsed accurately across CLI versions.
    let lines: Vec<&str> = help.lines().collect();
    let option_block = |flag: &str| -> String {
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            if line.to_ascii_lowercase().contains(flag) {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(line.trim());
                for cont in lines.iter().skip(i + 1) {
                    let ct = cont.trim();
                    if ct.is_empty() || ct.starts_with('-') {
                        break;
                    }
                    // Stop if another option header starts on this line (e.g. `  -m, --model`).
                    let lead = cont.len().saturating_sub(cont.trim_start().len());
                    if lead < 10 {
                        break;
                    }
                    out.push(' ');
                    out.push_str(ct);
                }
            }
        }
        out
    };

    // Extract inline effort choices like `(none|low|medium|high|xhigh|max)` or `(low, medium, high, xhigh, max)`.
    let mut effort_choices = Vec::new();
    let effort_text = option_block("--effort");
    if !effort_text.is_empty() {
        let known = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"];
        let mut rest = effort_text.as_str();
        while let Some(open) = rest.find('(') {
            let after = &rest[open + 1..];
            let Some(close) = after.find(')') else { break };
            let inside = &after[..close];
            for part in inside.split(['|', ',', '/', ' ']) {
                let tok = part.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase();
                if known.contains(&tok.as_str()) && !effort_choices.contains(&tok) {
                    effort_choices.push(tok);
                }
            }
            rest = &after[close + 1..];
        }
    }

    // Extract single-quoted model aliases mentioned in `--model` help (e.g. `'fable', 'opus', or 'sonnet'`).
    let mut model_aliases = Vec::new();
    let model_text = option_block("--model");
    if !model_text.is_empty() {
        let bytes = model_text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
                if prev_ok {
                    if let Some(rel_end) = model_text[i + 1..].find('\'') {
                        let cand = model_text[i + 1..i + 1 + rel_end].trim();
                        if (2..=24).contains(&cand.len())
                            && cand.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                            && cand.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                            && !matches!(cand, "default" | "auto" | "none" | "model" | "name" | "latest")
                            && !model_aliases.iter().any(|a: &String| a == cand)
                        {
                            model_aliases.push(cand.to_string());
                        }
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    CliCaps {
        supports_effort,
        effort_choices,
        supports_variant,
        supports_stream_json,
        supports_json,
        supports_resume,
        supports_approve_for_me,
        supports_full_auto,
        supports_skip_git_repo_check,
        supports_ephemeral,
        supports_auto,
        supports_additional_mcp_config,
        supports_system_prompt_file,
        supports_allow_bypass,
        model_aliases,
    }
}

/// Parses `agy models` tab-separated output (`<id>\t<display_name>`), dynamically collapsing
/// effort-suffixed variants (`-low`, `-medium`, `-high`, `-xhigh`, `-max`, `-none`) into clean
/// base models with exact effort lists and variant routing maps.
pub fn parse_agy_models(raw: &str, cli_caps: &CliCaps) -> Vec<DiscoveredModel> {
    const SUFFIXES: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
    let mut order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, (String, BTreeMap<String, String>)> = BTreeMap::new();
    let mut standalone: Vec<(String, String)> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Fetching") || trimmed.starts_with("Error") {
            continue;
        }
        let Some((id_part, label_part)) = trimmed.split_once('\t') else { continue };
        let id = id_part.trim();
        let label = label_part.trim();
        if id.is_empty() || id.contains(' ') {
            continue;
        }

        let mut matched_effort: Option<(&str, &str)> = None;
        for suf in SUFFIXES {
            if let Some(base) = id.strip_suffix(&format!("-{suf}")) {
                if !base.is_empty() {
                    matched_effort = Some((base, *suf));
                    break;
                }
            }
        }

        if let Some((base, eff)) = matched_effort {
            let clean_label = strip_trailing_paren(label);
            if !grouped.contains_key(base) {
                order.push(base.to_string());
            }
            let entry = grouped.entry(base.to_string()).or_insert_with(|| (clean_label.to_string(), BTreeMap::new()));
            entry.1.insert(eff.to_string(), id.to_string());
        } else {
            standalone.push((id.to_string(), if label.is_empty() { prettify_model_name(id) } else { label.to_string() }));
        }
    }

    let mut out = Vec::new();
    for base in order {
        if let Some((clean_name, eff_map)) = grouped.remove(&base) {
            let mut efforts: Vec<String> = SUFFIXES
                .iter()
                .filter(|s| eff_map.contains_key(**s))
                .map(|s| (*s).to_string())
                .collect();
            if efforts.is_empty() && !cli_caps.effort_choices.is_empty() {
                efforts = cli_caps.effort_choices.clone();
            }
            let default_effort = ["high", "medium", "low"]
                .iter()
                .find(|e| efforts.iter().any(|x| x == *e))
                .map(|s| (*s).to_string())
                .or_else(|| efforts.first().cloned());
            let default_cli_model = default_effort
                .as_deref()
                .and_then(|e| eff_map.get(e))
                .cloned()
                .or_else(|| eff_map.values().next().cloned())
                .unwrap_or_else(|| base.clone());
            let (vision, video, audio, reasoning, ctx) = infer_capabilities(SubKind::Antigravity, &base);
            out.push(DiscoveredModel {
                id: format!("{PREFIX}agy/{base}"),
                cli_model: default_cli_model,
                name: clean_name,
                description: format!("Dynamic Google Antigravity model ({} effort levels).", efforts.len()),
                context_length: ctx,
                max_output_tokens: 65_536,
                vision,
                video,
                audio,
                reasoning,
                efforts,
                default_effort,
                effort_models: eff_map,
                custom: false,
            });
        }
    }

    for (id, label) in standalone {
        let (vision, video, audio, reasoning, ctx) = infer_capabilities(SubKind::Antigravity, &id);
        out.push(DiscoveredModel {
            id: format!("{PREFIX}agy/{id}"),
            cli_model: id,
            name: label,
            description: "Dynamic Google Antigravity model.".to_string(),
            context_length: ctx,
            max_output_tokens: 65_536,
            vision,
            video,
            audio,
            reasoning,
            efforts: cli_caps.effort_choices.clone(),
            default_effort: None,
            effort_models: BTreeMap::new(),
            custom: false,
        });
    }
    out
}

fn strip_trailing_paren(label: &str) -> &str {
    if let Some(idx) = label.rfind(" (") {
        if label.ends_with(')') {
            return label[..idx].trim();
        }
    }
    label.trim()
}

/// Parses `agy usage` tab-separated quota output into a crisp one-line summary.
pub fn parse_agy_usage(raw: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        if cols.len() >= 3 && cols[2].ends_with('%') {
            let group = if cols[0].to_ascii_lowercase().contains("gemini") {
                "Gemini"
            } else if cols[0].to_ascii_lowercase().contains("claude") {
                "Claude/GPT"
            } else {
                cols[0]
            };
            let window = if cols[1].to_ascii_lowercase().contains("five") {
                "5h"
            } else if cols[1].to_ascii_lowercase().contains("week") {
                "wk"
            } else {
                continue;
            };
            parts.push(format!("{group} {window} {}", cols[2]));
        }
    }
    parts.into_iter().take(4).collect::<Vec<_>>().join(" · ")
}

/// Parses `kimi provider list --json` metadata ONLY (never reads API keys or secrets).
/// Returns `(has_oauth_kimi_code, has_any_provider, discovered_models)`.
pub fn parse_kimi_providers_json(raw: &str) -> (bool, bool, Vec<DiscoveredModel>) {
    let trimmed = raw.trim();
    let Some(start) = trimmed.find('{') else { return (false, false, Vec::new()) };
    let Some(end) = trimmed.rfind('}') else { return (false, false, Vec::new()) };
    let Ok(v) = serde_json::from_str::<Value>(&trimmed[start..=end]) else { return (false, false, Vec::new()) };

    let providers_obj = v.get("providers").and_then(Value::as_object);
    let has_any = providers_obj.is_some_and(|p| !p.is_empty());
    let has_oauth = providers_obj.is_some_and(|p| {
        p.iter().any(|(k, pv)| {
            k.contains("kimi-code")
                || pv.get("type").and_then(Value::as_str) == Some("kimi")
                || pv.get("source").and_then(Value::as_str) == Some("oauth")
        })
    });

    let Some(models_obj) = v.get("models").and_then(Value::as_object) else {
        return (has_oauth, has_any, Vec::new());
    };

    // Prioritize official `managed:kimi-code` & `moonshot-ai` models first, then any user-configured default.
    let default_alias = v.get("default_model").or_else(|| v.get("defaultModel")).and_then(Value::as_str).unwrap_or("");
    let mut ranked: Vec<(u8, String, &Value)> = Vec::new();
    for (alias, mv) in models_obj {
        let prov = mv.get("provider").and_then(Value::as_str).unwrap_or("");
        let rank = if prov == "managed:kimi-code" || alias.starts_with("kimi-code/") {
            0
        } else if prov == "moonshot-ai" || alias.starts_with("moonshot-ai/") {
            1
        } else if !default_alias.is_empty() && alias == default_alias {
            2
        } else {
            continue;
        };
        ranked.push((rank, alias.clone(), mv));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut out = Vec::new();
    for (_, alias, mv) in ranked.into_iter().take(12) {
        let caps_arr: Vec<&str> = mv
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let vision = caps_arr.iter().any(|c| *c == "image_in" || *c == "vision");
        let video = caps_arr.iter().any(|c| *c == "video_in" || *c == "video");
        let audio = caps_arr.iter().any(|c| *c == "audio_in" || *c == "audio");
        let reasoning = caps_arr.iter().any(|c| c.contains("thinking") || *c == "reasoning");
        let ctx = mv
            .get("maxContextSize")
            .or_else(|| mv.get("max_context_size"))
            .or_else(|| mv.get("contextWindow"))
            .and_then(Value::as_u64)
            .filter(|&c| c > 0)
            .unwrap_or(256_000);
        let efforts: Vec<String> = mv
            .get("supportEfforts")
            .or_else(|| mv.get("support_efforts"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let default_effort = mv
            .get("defaultEffort")
            .or_else(|| mv.get("default_effort"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let disp = mv
            .get("displayName")
            .or_else(|| mv.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| prettify_model_name(&alias));
        let prov = mv.get("provider").and_then(Value::as_str).unwrap_or("kimi");
        let name = if out.iter().any(|x: &DiscoveredModel| x.name == disp) {
            format!("{disp} ({})", alias.split('/').next_back().unwrap_or(&alias))
        } else {
            disp
        };

        let mut cap_desc = Vec::new();
        if video { cap_desc.push("video"); }
        if vision { cap_desc.push("vision"); }
        if reasoning { cap_desc.push("thinking"); }
        let desc = if cap_desc.is_empty() {
            format!("Kimi Code model ({prov}).")
        } else {
            format!("Kimi Code model ({prov}) · {}.", cap_desc.join(", "))
        };

        out.push(DiscoveredModel {
            id: format!("{PREFIX}kimi/{alias}"),
            cli_model: alias,
            name,
            description: desc,
            context_length: ctx,
            max_output_tokens: 64_000,
            vision,
            video,
            audio,
            reasoning,
            efforts,
            default_effort,
            effort_models: BTreeMap::new(),
            custom: false,
        });
    }

    (has_oauth, has_any, out)
}

/// Parses `opencode models` output (one `provider/model` per line), skipping local-runtime
/// duplicates (`lmstudio/`, `ollama/`) that LS Code already exposes natively under Local models.
pub fn parse_opencode_models(raw: &str, cli_caps: &CliCaps) -> Vec<DiscoveredModel> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let slug = line.trim();
        if slug.is_empty() || !slug.contains('/') || slug.contains(' ') {
            continue;
        }
        let low = slug.to_ascii_lowercase();
        if low.starts_with("lmstudio/") || low.starts_with("ollama/") {
            continue;
        }
        let (vision, video, audio, reasoning, ctx) = infer_capabilities(SubKind::OpenCode, slug);
        let efforts = if cli_caps.supports_variant {
            vec!["low".into(), "medium".into(), "high".into(), "max".into()]
        } else {
            Vec::new()
        };
        out.push(DiscoveredModel {
            id: format!("{PREFIX}opencode/{slug}"),
            cli_model: slug.to_string(),
            name: prettify_model_name(slug),
            description: format!("OpenCode model ({slug})."),
            context_length: ctx,
            max_output_tokens: 64_000,
            vision,
            video,
            audio,
            reasoning,
            efforts,
            default_effort: None,
            effort_models: BTreeMap::new(),
            custom: false,
        });
        if out.len() >= 14 {
            break;
        }
    }
    out
}

fn codex_home_dir() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("CODEX_HOME") {
        let p = PathBuf::from(custom);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    dirs::home_dir().map(|h| h.join(".codex"))
}

/// Parses non-secret `$CODEX_HOME/models_cache.json` written by the official OpenAI Codex CLI / Desktop app
/// into live [`DiscoveredModel`] entries with exact context windows, effort levels, and modalities.
pub fn parse_codex_models_cache(raw: &str, configured_model: Option<&str>) -> Vec<DiscoveredModel> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    let Some(arr) = v.get("models").and_then(Value::as_array) else { return Vec::new() };

    let mut ranked: Vec<(i64, usize, DiscoveredModel)> = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let Some(slug) = item.get("slug").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let vis = item.get("visibility").and_then(Value::as_str).unwrap_or("list");
        let is_configured = configured_model.is_some_and(|cm| cm.eq_ignore_ascii_case(slug));
        if vis.eq_ignore_ascii_case("hide") && !is_configured {
            continue;
        }
        let priority = item.get("priority").and_then(Value::as_i64).unwrap_or(1000 + idx as i64);
        let name = item
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| prettify_model_name(slug));
        let desc_raw = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let ctx = item
            .get("context_window")
            .and_then(Value::as_u64)
            .filter(|&c| c > 0)
            .unwrap_or(272_000);
        let max_out = item
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .filter(|&c| c > 0)
            .unwrap_or(64_000);
        let modalities: Vec<&str> = item
            .get("input_modalities")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let vision = if modalities.is_empty() {
            true
        } else {
            modalities.iter().any(|m| m.eq_ignore_ascii_case("image") || m.eq_ignore_ascii_case("vision"))
        };
        let audio = modalities.iter().any(|m| m.eq_ignore_ascii_case("audio"));
        let video = modalities.iter().any(|m| m.eq_ignore_ascii_case("video"));

        let mut efforts: Vec<String> = Vec::new();
        if let Some(levels) = item.get("supported_reasoning_levels").and_then(Value::as_array) {
            for lvl in levels {
                let eff = lvl
                    .as_str()
                    .or_else(|| lvl.get("effort").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(e) = eff {
                    let low = e.to_ascii_lowercase();
                    if !efforts.contains(&low) {
                        efforts.push(low);
                    }
                }
            }
        }
        let default_effort = item
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let reasoning = !efforts.is_empty() || default_effort.is_some();

        let description = match desc_raw {
            Some(d) => tools::clip(d, 180),
            None => format!("OpenAI Codex model ({slug})."),
        };

        ranked.push((
            priority,
            idx,
            DiscoveredModel {
                id: format!("{PREFIX}codex/{slug}"),
                cli_model: slug.to_string(),
                name,
                description,
                context_length: ctx,
                max_output_tokens: max_out,
                vision,
                video,
                audio,
                reasoning,
                efforts,
                default_effort,
                effort_models: BTreeMap::new(),
                custom: false,
            },
        ));
    }

    ranked.sort_by_key(|(prio, idx, _)| (*prio, *idx));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, _, m) in ranked {
        if seen.insert(m.cli_model.to_ascii_lowercase()) {
            out.push(m);
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

fn read_codex_cached_models(configured_model: Option<&str>) -> Vec<DiscoveredModel> {
    let Some(p) = codex_home_dir().map(|h| h.join("models_cache.json")) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    parse_codex_models_cache(&text, configured_model)
}

/// Reads ONLY non-secret top-level `model = "..."` from `$CODEX_HOME/config.toml` (never reads `auth.json`).
fn read_codex_configured_model() -> Option<String> {
    let p = codex_home_dir()?.join("config.toml");
    let text = std::fs::read_to_string(p).ok()?;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            // Stop at the first TOML section header so nested plugin/profile tables don't override top-level `model`.
            break;
        }
        if let Some(rest) = t.strip_prefix("model") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() && !cleaned.contains(' ') {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

/// Dynamically fetches live models from Z.AI's official Coding Plan OpenAI-compatible `/models` endpoint.
async fn fetch_zai_models(base: &str, api_key: &str) -> Result<Vec<DiscoveredModel>, String> {
    let url = format!("{}/models", base.trim_end_matches('/'));
    let mode = crate::settings::Settings::load().proxy_mode;
    let client = crate::settings::http_client_cached(mode, 4, Some(5), Some(5))
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(&url)
        .bearer_auth(api_key)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("Could not reach Z.AI ({base}): {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err("Z.AI rejected that key (401/403). Make sure you pasted a GLM Coding Plan key for the selected region.".to_string());
        }
        return Err(format!("Z.AI returned HTTP {}: {}", status.as_u16(), tools::clip(&body, 180)));
    }
    let body: Value = resp.json().await.map_err(|e| format!("Invalid Z.AI models response: {e}"))?;
    let list = body.get("data").and_then(Value::as_array).cloned().unwrap_or_default();

    let mut out = Vec::new();
    for item in list {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let low = id.to_ascii_lowercase();
        // Keep chat/coding/multimodal GLM models; skip pure embedding/rerank/image-gen models.
        if low.contains("embedding") || low.contains("rerank") || low.contains("cogview") || low.contains("cogvideo") || low.contains("asr") {
            continue;
        }
        let is_multimodal = low.ends_with('v') || low.contains("-v") || low.contains("4.5v") || low.contains("4.6v") || low.contains("vision");
        let ctx = item
            .get("context_length")
            .or_else(|| item.get("context_window"))
            .and_then(Value::as_u64)
            .filter(|&c| c > 0)
            .unwrap_or(128_000);
        out.push(DiscoveredModel {
            id: format!("{PREFIX}zai/{id}"),
            cli_model: id.to_string(),
            name: prettify_model_name(id),
            description: format!("Z.AI GLM Coding Plan model ({id})."),
            context_length: ctx,
            max_output_tokens: 64_000,
            vision: is_multimodal,
            video: is_multimodal,
            audio: false,
            reasoning: true,
            efforts: Vec::new(),
            default_effort: None,
            effort_models: BTreeMap::new(),
            custom: false,
        });
    }
    // Sort newest / highest GLM numbers first
    out.sort_by(|a, b| b.cli_model.cmp(&a.cli_model));
    out.truncate(12);
    Ok(out)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ClaudeAuthInfo {
    logged_in: bool,
    auth_method: String,
    email: String,
    plan_label: String,
}

struct ClaudeCatalogEntry {
    id: String,
    name: String,
    description: String,
    section: String,
    family: String,
    context_length: u64,
    max_output_tokens: u64,
    vision: bool,
    video: bool,
    audio: bool,
    reasoning: bool,
    efforts: Vec<String>,
    default_effort: Option<String>,
}

/// Parses Claude Code's cached account model catalog JSON (`~/.claude/cache/model-catalog/*-cc.json`),
/// skipping disabled and deprecated entries and preserving exact context windows, outputs, efforts,
/// and capabilities with zero hardcoded model versions.
fn parse_claude_catalog_json(raw: &str, caps: &CliCaps) -> Vec<ClaudeCatalogEntry> {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = v
        .pointer("/catalog/config/models")
        .or_else(|| v.pointer("/config/models"))
        .or_else(|| v.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let fallback_efforts = if !caps.effort_choices.is_empty() {
        caps.effort_choices.clone()
    } else {
        default_efforts_for(SubKind::Claude)
    };
    let mut main_entries = Vec::new();
    let mut overflow_entries = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for item in arr {
        if item.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let section = item.get("section").and_then(Value::as_str).unwrap_or("main").trim().to_ascii_lowercase();
        if section == "deprecated" {
            continue;
        }
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let raw_name = item.get("name").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let display_name = if raw_name.is_empty() {
            prettify_model_name(id)
        } else if raw_name.to_ascii_lowercase().starts_with("claude") {
            raw_name.to_string()
        } else {
            format!("Claude {raw_name}")
        };
        let description = item.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let rt = item.get("runtime");
        let family = rt
            .and_then(|r| r.get("family"))
            .and_then(Value::as_str)
            .or_else(|| item.get("short_name").and_then(Value::as_str))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                id.strip_prefix("claude-")
                    .unwrap_or(id)
                    .split('-')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
            });
        let context_length = rt.and_then(|r| r.get("max_input_tokens")).and_then(Value::as_u64).filter(|&n| n > 0).unwrap_or(200_000);
        let max_output_tokens = rt.and_then(|r| r.get("max_output_tokens")).and_then(Value::as_u64).filter(|&n| n > 0).unwrap_or(64_000);

        let mut efforts: Vec<String> = rt
            .and_then(|r| r.get("effort_levels"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if efforts.is_empty() {
            efforts = item
                .pointer("/thinking/effort_options")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|o| o.get("id").and_then(Value::as_str))
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
        }
        // Only fall back to default efforts when the model omits an explicit runtime block or advertises thinking.
        let has_thinking = item.get("thinking").is_some_and(|t| !t.is_null());
        if efforts.is_empty() && (rt.is_none() || has_thinking) {
            efforts = fallback_efforts.clone();
        }
        let default_effort = rt
            .and_then(|r| r.get("default_effort"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && efforts.iter().any(|e| e == s))
            .or_else(|| {
                ["medium", "high", "low"]
                    .iter()
                    .find(|e| efforts.iter().any(|x| x == *e))
                    .map(|s| (*s).to_string())
            });

        let has_cap = |key: &str| -> bool {
            if item.pointer(&format!("/capabilities/{key}")).and_then(Value::as_bool) == Some(true) {
                return true;
            }
            rt.and_then(|r| r.get("capabilities"))
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().filter_map(Value::as_str).any(|c| c == key))
        };
        let vision = item.pointer("/capabilities/mm_images").and_then(Value::as_bool).unwrap_or_else(|| has_cap("mm_images") || rt.is_none());
        let video = has_cap("mm_video");
        let audio = has_cap("mm_audio");
        let reasoning = has_thinking || !efforts.is_empty();

        let entry = ClaudeCatalogEntry {
            id: id.to_string(),
            name: display_name,
            description,
            section: section.clone(),
            family,
            context_length,
            max_output_tokens,
            vision,
            video,
            audio,
            reasoning,
            efforts,
            default_effort,
        };
        if section == "main" {
            main_entries.push(entry);
        } else {
            overflow_entries.push(entry);
        }
    }
    main_entries.extend(overflow_entries);
    main_entries
}

fn claude_config_dir() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        let p = PathBuf::from(custom);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    dirs::home_dir().map(|h| h.join(".claude"))
}

/// Reads the newest Claude Code `*-cc.json` catalog under `<claude_config_dir>/cache/model-catalog`.
fn load_claude_catalog_models_in(home: &Path, caps: &CliCaps) -> Vec<ClaudeCatalogEntry> {
    let dir = home.join(".claude").join("cache").join("model-catalog");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut best: Option<(u128, std::time::SystemTime, Vec<ClaudeCatalogEntry>)> = None;
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if !fname.ends_with("-cc.json") || fname.ends_with(".badges.json") {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue };
        if !meta.is_file() || meta.len() > 2_000_000 {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else { continue };
        let parsed = parse_claude_catalog_json(&raw, caps);
        if parsed.is_empty() {
            continue;
        }
        let fetched = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.get("fetchedAt").and_then(Value::as_u64))
            .map(u128::from)
            .unwrap_or(0);
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let replace = match &best {
            None => true,
            Some((bf, bm, _)) => fetched > *bf || (fetched == *bf && mtime > *bm),
        };
        if replace {
            best = Some((fetched, mtime, parsed));
        }
    }
    best.map(|(_, _, list)| list).unwrap_or_default()
}

fn build_claude_models_list(caps: &CliCaps, extra_aliases: &[String], catalog: Vec<ClaudeCatalogEntry>) -> Vec<DiscoveredModel> {
    if catalog.is_empty() && extra_aliases.is_empty() && caps.model_aliases.is_empty() {
        return default_models_for(SubKind::Claude, caps);
    }
    let fallback_efforts = if !caps.effort_choices.is_empty() {
        caps.effort_choices.clone()
    } else {
        default_efforts_for(SubKind::Claude)
    };
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    // 1. Evergreen `default` entry enriched from the primary main catalog model when available.
    let primary = catalog.iter().find(|e| e.section == "main").or_else(|| catalog.first());
    let default_ctx = primary.map(|e| e.context_length).unwrap_or(200_000);
    let default_max_out = primary.map(|e| e.max_output_tokens).unwrap_or(64_000);
    let default_efforts = primary
        .filter(|e| !e.efforts.is_empty())
        .map(|e| e.efforts.clone())
        .unwrap_or_else(|| fallback_efforts.clone());
    out.push(DiscoveredModel {
        id: "sub:claude/default".into(),
        cli_model: String::new(),
        name: "Claude Code · Default".into(),
        description: "Follows your Claude Code CLI's active default model automatically.".into(),
        context_length: default_ctx,
        max_output_tokens: default_max_out,
        vision: true,
        video: primary.is_some_and(|e| e.video),
        audio: primary.is_some_and(|e| e.audio),
        reasoning: true,
        efforts: default_efforts,
        default_effort: primary.and_then(|e| e.default_effort.clone()).or_else(|| Some("medium".into())),
        effort_models: BTreeMap::new(),
        custom: false,
    });
    seen_ids.insert("sub:claude/default".to_string());

    // 2. Concrete `main` catalog models first (e.g. Claude Opus 5.5, Claude Fable 5.2, Sonnet 5.5, Haiku 5.5).
    for e in catalog.iter().filter(|e| e.section == "main") {
        let id = format!("sub:claude/{}", e.id);
        if seen_ids.insert(id.clone()) {
            let desc = if e.description.is_empty() {
                "Via your Claude Code subscription.".to_string()
            } else {
                format!("{} · Via your Claude Code subscription.", e.description)
            };
            out.push(DiscoveredModel {
                id,
                cli_model: e.id.clone(),
                name: e.name.clone(),
                description: desc,
                context_length: e.context_length,
                max_output_tokens: e.max_output_tokens,
                vision: e.vision,
                video: e.video,
                audio: e.audio,
                reasoning: e.reasoning,
                efforts: e.efforts.clone(),
                default_effort: e.default_effort.clone(),
                effort_models: BTreeMap::new(),
                custom: false,
            });
        }
    }

    // 3. Evergreen family aliases (keeps saved sessions & pins like `sub:claude/opus`, `sub:claude/sonnet`,
    //    `sub:claude/haiku`, and adds newly discovered families like `sub:claude/fable`).
    let mut families: Vec<String> = Vec::new();
    let mut push_family = |f: &str| {
        let clean = f.trim().to_ascii_lowercase();
        if !clean.is_empty() && !families.iter().any(|x| x == &clean) {
            families.push(clean);
        }
    };
    for e in catalog.iter().filter(|e| e.section == "main") {
        push_family(&e.family);
    }
    for a in &caps.model_aliases {
        push_family(a);
    }
    for a in extra_aliases {
        push_family(a);
    }
    for base in ["opus", "sonnet", "haiku"] {
        push_family(base);
    }

    let has_catalog = !catalog.is_empty();
    for fam in families {
        let id = format!("sub:claude/{fam}");
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let latest = catalog.iter().find(|e| e.section == "main" && e.family == fam)
            .or_else(|| catalog.iter().find(|e| e.family == fam));
        let label = prettify_model_name(&fam);
        let name = if has_catalog && latest.is_some() {
            format!("Claude {label} (Latest)")
        } else {
            format!("Claude {label}")
        };
        let description = match latest {
            Some(m) => format!("Evergreen {label} alias (currently {}) via your Claude Code subscription.", m.name),
            None => format!("Evergreen Anthropic {label} alias via your Claude Code subscription."),
        };
        let efforts = latest
            .map(|m| m.efforts.clone())
            .unwrap_or_else(|| {
                if fam == "haiku" {
                    fallback_efforts.iter().filter(|e| e.as_str() != "max").cloned().collect()
                } else {
                    fallback_efforts.clone()
                }
            });
        let default_effort = latest
            .and_then(|m| m.default_effort.clone())
            .or_else(|| match fam.as_str() {
                "haiku" => Some("low".into()),
                "opus" => Some("high".into()),
                _ => Some("medium".into()),
            });
        out.push(DiscoveredModel {
            id,
            cli_model: fam,
            name,
            description,
            context_length: latest.map(|m| m.context_length).unwrap_or(200_000),
            max_output_tokens: latest.map(|m| m.max_output_tokens).unwrap_or(64_000),
            vision: true,
            video: latest.is_some_and(|m| m.video),
            audio: latest.is_some_and(|m| m.audio),
            reasoning: latest.map(|m| m.reasoning).unwrap_or(true),
            efforts,
            default_effort,
            effort_models: BTreeMap::new(),
            custom: false,
        });
    }

    // 4. Non-deprecated `overflow` (earlier/previous-generation) catalog models.
    for e in catalog.iter().filter(|e| e.section != "main") {
        let id = format!("sub:claude/{}", e.id);
        if seen_ids.insert(id.clone()) {
            let desc = if e.description.is_empty() {
                "Via your Claude Code subscription.".to_string()
            } else {
                format!("{} · Via your Claude Code subscription.", e.description)
            };
            out.push(DiscoveredModel {
                id,
                cli_model: e.id.clone(),
                name: e.name.clone(),
                description: desc,
                context_length: e.context_length,
                max_output_tokens: e.max_output_tokens,
                vision: e.vision,
                video: e.video,
                audio: e.audio,
                reasoning: e.reasoning,
                efforts: e.efforts.clone(),
                default_effort: e.default_effort.clone(),
                effort_models: BTreeMap::new(),
                custom: false,
            });
        }
    }

    out
}

fn discover_claude_models(caps: &CliCaps) -> Vec<DiscoveredModel> {
    let mut catalog = claude_config_dir()
        .and_then(|d| d.parent().map(Path::to_path_buf))
        .map(|base| load_claude_catalog_models_in(&base, caps))
        .unwrap_or_default();
    if catalog.is_empty() {
        catalog = dirs::home_dir()
            .map(|h| load_claude_catalog_models_in(&h, caps))
            .unwrap_or_default();
    }
    build_claude_models_list(caps, &[], catalog)
}

fn parse_claude_auth_status(raw: &str) -> Option<ClaudeAuthInfo> {
    let trimmed = raw.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    let v: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    let logged_in = v.get("loggedIn").and_then(Value::as_bool).unwrap_or(false);
    let auth_method = v.get("authMethod").and_then(Value::as_str).unwrap_or("").to_string();
    let email = v.get("email").and_then(Value::as_str).unwrap_or("").to_string();
    let plan_tier = v.get("planTier").and_then(Value::as_str).unwrap_or("");
    let sub_type = v.get("subscriptionType").and_then(Value::as_str).unwrap_or("");
    let plan_label = format_claude_plan(plan_tier, sub_type);
    Some(ClaudeAuthInfo { logged_in, auth_method, email, plan_label })
}

fn format_claude_plan(plan_tier: &str, sub_type: &str) -> String {
    let raw = if !plan_tier.trim().is_empty() { plan_tier.trim() } else { sub_type.trim() };
    let low = raw.to_ascii_lowercase();
    match low.as_str() {
        "" => String::new(),
        "max_20x" | "default_claude_max_20x" => "Max 20x".to_string(),
        "max_5x" | "default_claude_max_5x" => "Max 5x".to_string(),
        "max" => "Max".to_string(),
        "pro" => "Pro".to_string(),
        "team" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        _ => raw.replace('_', " "),
    }
}

fn parse_version_line(raw: &str) -> String {
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        for tok in t.split_whitespace() {
            let clean = tok.trim_start_matches('v').trim_end_matches(',');
            if clean.chars().next().is_some_and(|c| c.is_ascii_digit()) && clean.contains('.') {
                return clean.to_string();
            }
        }
    }
    raw.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

// Fallback model catalogs can advertise levels that an installed client cannot
// pass to its provider. Never label a prompt hint as a reasoning control.
fn accepts_effort(kind: SubKind, caps: &CliCaps, level: &str) -> bool {
    match kind {
        SubKind::Kimi | SubKind::Gemini => caps.supports_effort,
        SubKind::OpenCode => caps.supports_variant,
        SubKind::Claude => {
            if !caps.effort_choices.is_empty() {
                caps.effort_choices.iter().any(|c| c == level)
            } else {
                matches!(level, "low" | "medium" | "high" | "xhigh" | "max")
            }
        }
        SubKind::Antigravity => matches!(level, "none" | "low" | "medium" | "high" | "xhigh" | "max"),
        _ => true,
    }
}

fn effort_label(id: &str) -> String {
    match id {
        "xhigh" => "Extra high".to_string(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
    }
}

fn prettify_model_name(raw: &str) -> String {
    let tail = raw.split('/').next_back().unwrap_or(raw);
    tail.split(['-', '_'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let low = p.to_ascii_lowercase();
            match low.as_str() {
                "gpt" => "GPT".to_string(),
                "glm" => "GLM".to_string(),
                "cli" => "CLI".to_string(),
                "ai" => "AI".to_string(),
                "pro" => "Pro".to_string(),
                "max" => "Max".to_string(),
                "xhigh" => "XHigh".to_string(),
                _ => {
                    let mut c = p.chars();
                    match c.next() {
                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                        None => String::new(),
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---- Binary & Desktop App Discovery ----

/// Discovers installed Microsoft Store / MSIX package root directories for `OpenAI.Codex` on Windows
/// using native Win32 APIs (`GetPackagesByPackageFamily` + `HKCU` AppModel repository fallback),
/// with zero subprocess spawns and zero hardcoded version numbers.
#[cfg(windows)]
fn windows_codex_package_roots() -> Vec<PathBuf> {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const HKEY_CURRENT_USER: isize = -2147483647isize; // 0x80000001
    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetPackagesByPackageFamily(
            package_family_name: *const u16,
            count: *mut u32,
            package_full_names: *mut *mut u16,
            buffer_length: *mut u32,
            buffer: *mut u16,
        ) -> i32;
        fn GetPackagePathByFullName(
            package_full_name: *const u16,
            path_length: *mut u32,
            path: *mut u16,
        ) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegEnumKeyExW(
            hkey: isize,
            dw_index: u32,
            lp_name: *mut u16,
            lpcch_name: *mut u32,
            lp_reserved: *mut u32,
            lp_class: *mut u16,
            lpcch_class: *mut u32,
            lpft_last_write_time: *mut c_void,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide_nul(buf: &[u16]) -> PathBuf {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        PathBuf::from(OsString::from_wide(&buf[..len]))
    }

    struct RegKey(isize);
    impl Drop for RegKey {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    let mut roots: Vec<PathBuf> = Vec::new();

    // 1. Primary path: Win32 AppModel API for the official Microsoft Store OpenAI Codex package family.
    let family = to_wide("OpenAI.Codex_2p2nqsd0c76g0");
    let mut count: u32 = 0;
    let mut buf_len: u32 = 0;
    let rc = unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, std::ptr::null_mut(), &mut buf_len, std::ptr::null_mut()) };
    if rc == ERROR_INSUFFICIENT_BUFFER && count > 0 && buf_len > 0 {
        let mut ptrs: Vec<*mut u16> = vec![std::ptr::null_mut(); count as usize];
        let mut buf: Vec<u16> = vec![0u16; buf_len as usize];
        let rc2 = unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, ptrs.as_mut_ptr(), &mut buf_len, buf.as_mut_ptr()) };
        if rc2 == ERROR_SUCCESS {
            for &full_name in ptrs.iter().take(count as usize) {
                if full_name.is_null() {
                    continue;
                }
                let mut plen: u32 = 0;
                let prc = unsafe { GetPackagePathByFullName(full_name, &mut plen, std::ptr::null_mut()) };
                if prc == ERROR_INSUFFICIENT_BUFFER && plen > 0 {
                    let mut pbuf: Vec<u16> = vec![0u16; plen as usize];
                    if unsafe { GetPackagePathByFullName(full_name, &mut plen, pbuf.as_mut_ptr()) } == ERROR_SUCCESS {
                        let p = from_wide_nul(&pbuf);
                        if !p.as_os_str().is_empty() && !roots.contains(&p) {
                            roots.push(p);
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback: scan HKCU AppModel Repository for any `OpenAI.Codex_*` package (resilient to publisher ID changes).
    let repo_sub = to_wide(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages");
    let mut repo_h: isize = 0;
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, repo_sub.as_ptr(), 0, KEY_READ, &mut repo_h) } == ERROR_SUCCESS {
        let _repo_guard = RegKey(repo_h);
        let val_name = to_wide("PackageRootFolder");
        let mut idx: u32 = 0;
        let mut name_buf: Vec<u16> = vec![0u16; 512];
        loop {
            let mut name_len: u32 = name_buf.len() as u32;
            let erc = unsafe {
                RegEnumKeyExW(
                    repo_h,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if erc != ERROR_SUCCESS {
                break;
            }
            idx += 1;
            let sub_name = OsString::from_wide(&name_buf[..name_len as usize]).to_string_lossy().into_owned();
            if !sub_name.to_ascii_lowercase().starts_with("openai.codex_") {
                continue;
            }
            let sub_w = to_wide(&sub_name);
            let mut pkg_h: isize = 0;
            if unsafe { RegOpenKeyExW(repo_h, sub_w.as_ptr(), 0, KEY_READ, &mut pkg_h) } == ERROR_SUCCESS {
                let _pkg_guard = RegKey(pkg_h);
                let mut vtype: u32 = 0;
                let mut vbytes: u32 = 0;
                if unsafe { RegQueryValueExW(pkg_h, val_name.as_ptr(), std::ptr::null_mut(), &mut vtype, std::ptr::null_mut(), &mut vbytes) } == ERROR_SUCCESS
                    && vtype == REG_SZ
                    && vbytes >= 2
                {
                    let mut raw: Vec<u16> = vec![0u16; (vbytes as usize + 1) / 2];
                    if unsafe { RegQueryValueExW(pkg_h, val_name.as_ptr(), std::ptr::null_mut(), &mut vtype, raw.as_mut_ptr() as *mut u8, &mut vbytes) } == ERROR_SUCCESS {
                        let p = from_wide_nul(&raw);
                        if !p.as_os_str().is_empty() && !roots.contains(&p) {
                            roots.push(p);
                        }
                    }
                }
            }
        }
    }

    // Prefer newest version first when multiple package versions exist.
    roots.sort_by(|a, b| b.as_os_str().cmp(a.as_os_str()));
    roots
}

/// True when `p` points to an executable file (following symlinks on Unix so NVM / Homebrew /
/// `~/.local/bin` symlinks work, while skipping stray non-executable docs/config files).
fn is_runnable_binary(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .ok()
            .is_some_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Numeric semver sort key so `v22.14.0` ranks above `v22.9.0` and `v9.11.0`.
#[cfg(any(not(windows), test))]
fn semver_sort_key(name: &str) -> (u64, u64, u64, String) {
    let trimmed = name.trim().trim_start_matches(['v', 'V']);
    let mut parts = trimmed
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u64>().unwrap_or(0));
    let maj = parts.next().unwrap_or(0);
    let min = parts.next().unwrap_or(0);
    let pat = parts.next().unwrap_or(0);
    (maj, min, pat, name.to_string())
}

/// Parses `prefix = ...` from `~/.npmrc` so globally installed npm CLIs in a custom prefix are found.
#[cfg(any(not(windows), test))]
fn parse_npmrc_prefix(text: &str, home: &Path) -> Option<PathBuf> {
    let home_str = home.to_string_lossy();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if !k.trim().eq_ignore_ascii_case("prefix") {
            continue;
        }
        let val = v.trim().trim_matches('"').trim_matches('\'').trim();
        if val.is_empty() {
            continue;
        }
        let expanded = if val == "~" {
            home_str.to_string()
        } else if let Some(rest) = val.strip_prefix("~/") {
            format!("{}/{rest}", home_str.trim_end_matches('/'))
        } else {
            val.replace("${HOME}", &home_str).replace("$HOME", &home_str)
        };
        if !expanded.contains('$') {
            return Some(PathBuf::from(expanded));
        }
    }
    None
}

#[cfg(any(not(windows), test))]
fn expand_rc_path_token(raw: &str, home: &Path, vars: &BTreeMap<String, String>) -> Option<PathBuf> {
    let tok = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if tok.is_empty() || tok == "$PATH" || tok == "${PATH}" || tok == "." {
        return None;
    }
    let home_str = home.to_string_lossy().trim_end_matches('/').to_string();
    let mut s = if tok == "~" {
        home_str.clone()
    } else if let Some(rest) = tok.strip_prefix("~/") {
        format!("{home_str}/{rest}")
    } else {
        tok.to_string()
    };
    s = s.replace("${HOME}", &home_str).replace("$HOME", &home_str);
    // Expand known or previously assigned rc variables (e.g. $BUN_INSTALL, $PNPM_HOME, $NVM_DIR).
    for (k, v) in vars {
        if s.contains('$') {
            s = s.replace(&format!("${{{k}}}"), v).replace(&format!("${k}"), v);
        }
    }
    // Strip trailing slashes except root `/`.
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    // Skip unresolved variables (`$FOO`, `$(...)`, backticks) and relative segments.
    if s.is_empty() || s.contains('$') || s.contains('`') || !s.starts_with('/') {
        return None;
    }
    Some(PathBuf::from(s))
}

#[cfg(any(not(windows), test))]
fn strip_shell_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => {
                if i == 0 || line[..i].ends_with(char::is_whitespace) {
                    return &line[..i];
                }
            }
            _ => {}
        }
    }
    line
}

/// Statically extracts `PATH` directory entries from `~/.bashrc`, `~/.zshrc`, `~/.profile`,
/// `~/.config/fish/config.fish`, etc. Works even on Ubuntu / Zorin OS where `~/.bashrc` exits
/// early on non-interactive shells (`case $- in *i*) ;; *) return;; esac`).
#[cfg(any(not(windows), test))]
fn parse_shell_rc_path_dirs(text: &str, home: &Path) -> Vec<PathBuf> {
    let home_str = home.to_string_lossy().trim_end_matches('/').to_string();
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    vars.insert("XDG_DATA_HOME".into(), format!("{home_str}/.local/share"));
    vars.insert("XDG_CONFIG_HOME".into(), format!("{home_str}/.config"));
    vars.insert("XDG_BIN_HOME".into(), format!("{home_str}/.local/bin"));
    vars.insert("NVM_DIR".into(), format!("{home_str}/.nvm"));
    vars.insert("BUN_INSTALL".into(), format!("{home_str}/.bun"));
    vars.insert("VOLTA_HOME".into(), format!("{home_str}/.volta"));
    vars.insert("CARGO_HOME".into(), format!("{home_str}/.cargo"));
    vars.insert("GOPATH".into(), format!("{home_str}/go"));
    vars.insert("PYENV_ROOT".into(), format!("{home_str}/.pyenv"));
    vars.insert("PNPM_HOME".into(), format!("{home_str}/.local/share/pnpm"));
    vars.insert("FNM_DIR".into(), format!("{home_str}/.local/share/fnm"));
    vars.insert("ASDF_DATA_DIR".into(), format!("{home_str}/.asdf"));
    vars.insert("MISE_DATA_DIR".into(), format!("{home_str}/.local/share/mise"));

    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push_dir = |p: PathBuf| {
        if seen.insert(p.clone()) {
            out.push(p);
        }
    };

    for raw_line in text.lines() {
        let stripped_line = strip_shell_comment(raw_line).trim();
        if stripped_line.is_empty() {
            continue;
        }
        // Handle single-line `case` arms (`*) export PATH="$PNPM_HOME:$PATH" ;;`),
        // conditionals (`[ -d ... ] && export PATH=...`), and semicolon-separated statements.
        let mut fragments: Vec<&str> = Vec::new();
        for semi in stripped_line.split(";;") {
            for and_part in semi.split("&&") {
                let trimmed = and_part.trim();
                let after_case = if let Some(idx) = trimmed.find("*)") {
                    trimmed[idx + 2..].trim()
                } else {
                    trimmed
                };
                for piece in after_case.split(';') {
                    let p = piece.trim();
                    if !p.is_empty() {
                        fragments.push(p);
                    }
                }
            }
        }
        for line in fragments {
            // Fish: `fish_add_path ...`
            if let Some(rest) = line.strip_prefix("fish_add_path").filter(|r| r.starts_with(char::is_whitespace)) {
                for tok in rest.split_whitespace() {
                    if tok.starts_with('-') {
                        continue;
                    }
                    if let Some(p) = expand_rc_path_token(tok, home, &vars) {
                        push_dir(p);
                    }
                }
                continue;
            }
            // Fish: `set -gx PATH ...` / `set -x PATH ...` / `set -U fish_user_paths ...` / `set -gx VAR val`
            if let Some(rest) = line.strip_prefix("set").filter(|r| r.starts_with(char::is_whitespace)) {
                let tokens: Vec<&str> = rest.split_whitespace().filter(|t| !t.starts_with('-')).collect();
                if tokens.len() >= 2 {
                    let var = tokens[0];
                    if var == "PATH" || var == "fish_user_paths" {
                        for tok in &tokens[1..] {
                            if let Some(p) = expand_rc_path_token(tok, home, &vars) {
                                push_dir(p);
                            }
                        }
                    } else if tokens.len() == 2 {
                        if let Some(p) = expand_rc_path_token(tokens[1], home, &vars) {
                            vars.insert(var.to_string(), p.to_string_lossy().into_owned());
                        }
                    }
                }
                continue;
            }
            // POSIX sh/bash/zsh: `[export ]VAR=VALUE`
            let stmt = line
                .strip_prefix("export")
                .filter(|r| r.starts_with(char::is_whitespace))
                .map(str::trim_start)
                .unwrap_or(line);
            let Some((lhs, rhs)) = stmt.split_once('=') else { continue };
            let key = lhs.trim();
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let val = rhs.trim();
            if key == "PATH" {
                let inner = val.trim_matches('"').trim_matches('\'');
                for seg in inner.split(':') {
                    if let Some(p) = expand_rc_path_token(seg, home, &vars) {
                        push_dir(p);
                    }
                }
            } else if !val.contains("$(") && !val.contains('`') {
                if let Some(p) = expand_rc_path_token(val, home, &vars) {
                    vars.insert(key.to_string(), p.to_string_lossy().into_owned());
                }
            }
        }
    }

    out
}

/// Resolves an NVM alias (e.g. `default` -> `lts/*` -> `22` -> `v22.14.0`) against installed node dirs.
#[cfg(any(not(windows), test))]
fn resolve_nvm_alias(nvm_dir: &Path, versions: &[String]) -> Option<String> {
    let mut target = std::fs::read_to_string(nvm_dir.join("alias").join("default"))
        .ok()?
        .trim()
        .to_string();
    for _ in 0..4 {
        if target.is_empty() {
            return None;
        }
        if target == "node" || target == "stable" || target == "lts/*" {
            return versions.first().cloned();
        }
        let alias_file = nvm_dir.join("alias").join(&target);
        if alias_file.is_file() {
            if let Ok(next) = std::fs::read_to_string(&alias_file) {
                let next = next.trim().to_string();
                if !next.is_empty() && next != target {
                    target = next;
                    continue;
                }
            }
        }
        break;
    }
    let norm = target.trim_start_matches(['v', 'V']);
    let v_pref = format!("v{norm}");
    // Exact match first, then newest version matching major / major.minor prefix.
    versions
        .iter()
        .find(|v| v.as_str() == target || v.as_str() == v_pref)
        .or_else(|| {
            let dot = format!("{v_pref}.");
            versions.iter().find(|v| v.starts_with(&dot))
        })
        .cloned()
}

/// Collects Node version-manager `bin` directories from NVM and FNM, honoring aliases and sorting
/// newest semver first.
#[cfg(any(not(windows), test))]
fn collect_nvm_and_fnm_bin_dirs(
    home: &Path,
    nvm_dir_override: Option<&Path>,
    fnm_dir_override: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push_if_dir = |p: PathBuf| {
        if p.is_dir() && seen.insert(p.clone()) {
            out.push(p);
        }
    };

    // 1. NVM (`$NVM_DIR/versions/node/*/bin` and `~/.nvm/versions/node/*/bin`)
    let mut nvm_roots = Vec::new();
    if let Some(ov) = nvm_dir_override {
        nvm_roots.push(ov.to_path_buf());
    }
    nvm_roots.push(home.join(".nvm"));
    for nvm_root in nvm_roots {
        let versions_dir = nvm_root.join("versions").join("node");
        let Ok(rd) = std::fs::read_dir(&versions_dir) else { continue };
        let mut names: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().join("bin").is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by(|a, b| semver_sort_key(b).cmp(&semver_sort_key(a)));
        if let Some(def) = resolve_nvm_alias(&nvm_root, &names) {
            push_if_dir(versions_dir.join(&def).join("bin"));
        }
        for ver in names {
            push_if_dir(versions_dir.join(ver).join("bin"));
        }
    }

    // 2. FNM (`$FNM_DIR`, `~/.fnm`, `~/.local/share/fnm`, `~/Library/Application Support/fnm`)
    let mut fnm_roots = Vec::new();
    if let Some(ov) = fnm_dir_override {
        fnm_roots.push(ov.to_path_buf());
    }
    fnm_roots.push(home.join(".fnm"));
    fnm_roots.push(home.join(".local").join("share").join("fnm"));
    fnm_roots.push(home.join("Library").join("Application Support").join("fnm"));
    for fnm_root in fnm_roots {
        push_if_dir(fnm_root.join("aliases").join("default").join("bin"));
        let nv = fnm_root.join("node-versions");
        let Ok(rd) = std::fs::read_dir(&nv) else { continue };
        let mut names: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().join("installation").join("bin").is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by(|a, b| semver_sort_key(b).cmp(&semver_sort_key(a)));
        for ver in names {
            push_if_dir(nv.join(ver).join("installation").join("bin"));
        }
    }

    out
}

/// Discovers native Claude Code binaries stored under `~/.local/share/claude/versions/*` (newest first).
#[cfg(not(windows))]
fn collect_claude_native_versions(home: &Path) -> Vec<PathBuf> {
    let dir = home.join(".local").join("share").join("claude").join("versions");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut entries: Vec<(String, PathBuf)> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(_, p)| is_runnable_binary(p))
        .collect();
    entries.sort_by(|a, b| semver_sort_key(&b.0).cmp(&semver_sort_key(&a.0)));
    entries.into_iter().map(|(_, p)| p).collect()
}

/// Extracts payload between two identical marker delimiters (ignoring any login MOTD/banner lines).
#[cfg(any(not(windows), test))]
fn extract_marker_payload<'a>(raw: &'a str, marker: &str) -> Option<&'a str> {
    let start = raw.find(marker)? + marker.len();
    let rest = &raw[start..];
    let end = rest.find(marker)?;
    Some(&rest[..end])
}

/// One-shot cached login-shell PATH probe (`$SHELL -lc`, 1.2s cap) for Linux/macOS GUI launches where
/// `/etc/profile.d/*`, Homebrew, or Nix configure PATH outside the desktop launcher environment.
#[cfg(not(windows))]
fn login_shell_path_dirs() -> &'static [PathBuf] {
    static LOGIN_PATHS: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
        #[cfg(test)]
        if crate::settings::TEST_HOME.with(|h| h.borrow().is_some()) {
            return Vec::new();
        }
        if std::env::var_os("LSCODE_NO_LOGIN_SHELL_PROBE").is_some() {
            return Vec::new();
        }
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && Path::new(s).is_file())
            .unwrap_or_else(|| "/bin/sh".to_string());
        let shell_name = Path::new(&shell)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sh");
        const MARKER: &str = "__LSCODE_PATH__";
        let script = if shell_name == "fish" {
            format!("printf '{MARKER}%s{MARKER}' (string join : $PATH)")
        } else {
            format!("printf '{MARKER}%s{MARKER}' \"$PATH\"")
        };
        let mut child = match std::process::Command::new(&shell)
            .args(["-lc", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let stdout_handle = child.stdout.take().map(|mut pipe| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let deadline = Instant::now() + Duration::from_millis(1200);
        let mut exited = false;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        if !exited {
            let _ = child.kill();
            let _ = child.wait();
            return Vec::new();
        }
        let bytes = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let raw = String::from_utf8_lossy(&bytes);
        let Some(payload) = extract_marker_payload(&raw, MARKER) else {
            return Vec::new();
        };
        std::env::split_paths(payload)
            .filter(|p| p.is_dir())
            .collect()
    });
    &LOGIN_PATHS
}

/// Fast (<1ms) discovery of all user & system executable directories on Linux/macOS, even when
/// LS Code was launched from a desktop menu (Zorin OS / GNOME / KDE / macOS Dock) with bare PATH.
#[cfg(not(windows))]
fn unix_extra_bin_dirs_for(home: Option<&Path>, include_login_shell: bool) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push_dir = |p: PathBuf| {
        if p.is_dir() && seen.insert(p.clone()) {
            out.push(p);
        }
    };

    // 1. Explicit tool-manager environment variables when set.
    for (var, sub) in [
        ("NVM_BIN", None),
        ("PNPM_HOME", None),
        ("XDG_BIN_HOME", None),
        ("VOLTA_HOME", Some("bin")),
        ("BUN_INSTALL", Some("bin")),
        ("NPM_CONFIG_PREFIX", Some("bin")),
        ("CARGO_HOME", Some("bin")),
        ("GOPATH", Some("bin")),
        ("N_PREFIX", Some("bin")),
        ("ASDF_DATA_DIR", Some("shims")),
        ("MISE_DATA_DIR", Some("shims")),
        ("PYENV_ROOT", Some("shims")),
    ] {
        if let Some(val) = std::env::var_os(var) {
            if !val.is_empty() {
                let p = PathBuf::from(val);
                push_dir(match sub {
                    Some(s) => p.join(s),
                    None => p,
                });
            }
        }
    }

    if let Some(home) = home {
        // 2. NVM & FNM versioned Node directories (honoring `alias/default` and numeric semver).
        let nvm_ov = std::env::var_os("NVM_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
        let fnm_ov = std::env::var_os("FNM_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
        for d in collect_nvm_and_fnm_bin_dirs(home, nvm_ov.as_deref(), fnm_ov.as_deref()) {
            push_dir(d);
        }

        // 3. Custom global npm prefix from `~/.npmrc`.
        if let Ok(npmrc) = std::fs::read_to_string(home.join(".npmrc")) {
            if let Some(prefix) = parse_npmrc_prefix(&npmrc, home) {
                push_dir(prefix.join("bin"));
            }
        }

        // 4. Static shell RC `PATH` entries (works past Ubuntu/Zorin's non-interactive `.bashrc` guard).
        for rc in [
            home.join(".bashrc"),
            home.join(".zshrc"),
            home.join(".profile"),
            home.join(".bash_profile"),
            home.join(".zprofile"),
            home.join(".bash_login"),
            home.join(".zshenv"),
            home.join(".config").join("fish").join("config.fish"),
        ] {
            if let Ok(text) = std::fs::read_to_string(&rc) {
                for d in parse_shell_rc_path_dirs(&text, home) {
                    push_dir(d);
                }
            }
        }

        // 5. Well-known user tool / package-manager bin directories.
        for rel in [
            ".local/bin",
            "bin",
            ".bin",
            ".npm-global/bin",
            ".npm/bin",
            ".npm-packages/bin",
            ".node_modules/bin",
            "node_modules/.bin",
            ".local/share/npm/bin",
            ".config/npm/bin",
            ".local/share/pnpm",
            "Library/pnpm",
            ".yarn/bin",
            ".config/yarn/global/node_modules/.bin",
            ".bun/bin",
            ".volta/bin",
            ".nodenv/shims",
            ".asdf/shims",
            ".local/share/mise/shims",
            ".mise/shims",
            ".proto/shims",
            ".n/bin",
            ".cargo/bin",
            "go/bin",
            ".pyenv/shims",
            "miniconda3/bin",
            "anaconda3/bin",
            "miniforge3/bin",
            "mambaforge/bin",
            ".nix-profile/bin",
            ".local/share/flatpak/exports/bin",
        ] {
            push_dir(home.join(rel));
        }

        // 6. Python `uv` and `pipx` per-tool virtualenvs (e.g. `kimi-cli`).
        for tools_root in [
            home.join(".local").join("share").join("uv").join("tools"),
            home.join(".local").join("pipx").join("venvs"),
        ] {
            if let Ok(rd) = std::fs::read_dir(&tools_root) {
                for entry in rd.flatten() {
                    push_dir(entry.path().join("bin"));
                }
            }
        }
    }

    // 7. System / Homebrew / Linuxbrew / Snap / Flatpak / Nix directories.
    for sys_dir in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/home/linuxbrew/.linuxbrew/bin",
        "/home/linuxbrew/.linuxbrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/usr/bin",
        "/bin",
        "/snap/bin",
        "/var/lib/flatpak/exports/bin",
        "/nix/var/nix/profiles/default/bin",
    ] {
        push_dir(PathBuf::from(sys_dir));
    }

    // 8. One-shot cached login-shell PATH.
    if include_login_shell {
        for d in login_shell_path_dirs() {
            push_dir(d.clone());
        }
    }

    out
}

/// Builds an enriched `PATH` for Unix CLI child processes so `#!/usr/bin/env node` and
/// `#!/usr/bin/env python3` resolve cleanly even when LS Code was started from a GUI menu.
#[cfg(not(windows))]
fn enriched_unix_path_with(
    extra_first: &[&Path],
    base_path: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    include_login_shell: bool,
) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            dirs.push(p);
        }
    };
    for &p in extra_first {
        if p.is_dir() {
            push(p.to_path_buf());
        }
    }
    if let Some(cur) = base_path {
        for p in std::env::split_paths(cur) {
            push(p);
        }
    }
    for p in unix_extra_bin_dirs_for(home, include_login_shell) {
        push(p);
    }
    std::env::join_paths(dirs).ok()
}

#[cfg(not(windows))]
fn enriched_unix_path(extra_first: &[&Path]) -> Option<std::ffi::OsString> {
    let base = std::env::var_os("PATH");
    let home = dirs::home_dir();
    enriched_unix_path_with(extra_first, base.as_deref(), home.as_deref(), true)
}

/// Discovers `codex` binaries bundled inside installed VS Code / Cursor / Antigravity / Windsurf /
/// VSCodium (including Linux Flatpak & Snap installs) OpenAI ChatGPT/Codex extensions (`openai.chatgpt-*`).
fn codex_ide_extension_candidates(home: &Path) -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut ext_roots = vec![
        home.join(".vscode").join("extensions"),
        home.join(".vscode-insiders").join("extensions"),
        home.join(".vscode-oss").join("extensions"),
        home.join(".vscodium").join("extensions"),
        home.join(".cursor").join("extensions"),
        home.join(".antigravity").join("extensions"),
        home.join(".windsurf").join("extensions"),
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        ext_roots.push(home.join(".vscode-server").join("extensions"));
        ext_roots.push(home.join(".var").join("app").join("com.visualstudio.code").join("data").join("vscode").join("extensions"));
        ext_roots.push(home.join(".var").join("app").join("com.vscodium.codium").join("data").join("codium").join("extensions"));
        ext_roots.push(home.join("snap").join("code").join("current").join(".vscode").join("extensions"));
        ext_roots.push(home.join("snap").join("codium").join("current").join(".vscode-oss").join("extensions"));
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in ext_roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("openai.chatgpt-") || name.starts_with("openai.codex-") {
                let p = entry.path();
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
    }
    // Newest extension version first.
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    let mut out = Vec::new();
    for d in dirs {
        #[cfg(windows)]
        {
            if cfg!(target_arch = "aarch64") {
                out.push(d.join("bin").join("windows-aarch64").join("codex.exe"));
                out.push(d.join("bin").join("win32-arm64").join("codex.exe"));
            }
            out.push(d.join("bin").join("windows-x86_64").join("codex.exe"));
            out.push(d.join("bin").join("win32-x64").join("codex.exe"));
            out.push(d.join("bin").join("codex.exe"));
        }
        #[cfg(target_os = "macos")]
        {
            if cfg!(target_arch = "aarch64") {
                out.push(d.join("bin").join("macos-aarch64").join("codex"));
                out.push(d.join("bin").join("darwin-arm64").join("codex"));
            }
            out.push(d.join("bin").join("macos-x86_64").join("codex"));
            out.push(d.join("bin").join("darwin-x64").join("codex"));
            out.push(d.join("bin").join("codex"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if cfg!(target_arch = "aarch64") {
                out.push(d.join("bin").join("linux-aarch64").join("codex"));
                out.push(d.join("bin").join("linux-arm64").join("codex"));
            }
            out.push(d.join("bin").join("linux-x86_64").join("codex"));
            out.push(d.join("bin").join("linux-x64").join("codex"));
            out.push(d.join("bin").join("codex"));
        }
    }
    out
}

/// Detects whether a subscription's official desktop UI app is installed on this computer.
pub fn find_desktop_app(kind: SubKind) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if kind == SubKind::Codex {
            for root in windows_codex_package_roots() {
                candidates.push(root.join("app").join("ChatGPT.exe"));
                candidates.push(root.join("ChatGPT.exe"));
                candidates.push(root.join("app").join("Codex.exe"));
                candidates.push(root.join("Codex.exe"));
            }
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let lp = PathBuf::from(local);
            match kind {
                SubKind::Antigravity => {
                    candidates.push(lp.join("Programs").join("Antigravity").join("Antigravity.exe"));
                    candidates.push(lp.join("Programs").join("Google Antigravity").join("Antigravity.exe"));
                }
                SubKind::Kimi => {
                    candidates.push(lp.join("Programs").join("Kimi").join("Kimi.exe"));
                    candidates.push(lp.join("Programs").join("kimi-desktop").join("Kimi.exe"));
                }
                SubKind::Claude => {
                    candidates.push(lp.join("AnthropicClaude").join("claude.exe"));
                }
                SubKind::Codex => {
                    candidates.push(lp.join("Programs").join("Codex").join("Codex.exe"));
                    candidates.push(lp.join("Programs").join("OpenAI Codex").join("Codex.exe"));
                }
                _ => {}
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir();
        let mut push_app = |bundle: &str| {
            candidates.push(PathBuf::from("/Applications").join(bundle));
            if let Some(ref h) = home {
                candidates.push(h.join("Applications").join(bundle));
            }
        };
        match kind {
            SubKind::Antigravity => push_app("Antigravity.app"),
            SubKind::Claude => push_app("Claude.app"),
            SubKind::Kimi => push_app("Kimi.app"),
            SubKind::Codex => push_app("Codex.app"),
            _ => {}
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = dirs::home_dir();
        match kind {
            SubKind::Antigravity => {
                candidates.push(PathBuf::from("/usr/bin/antigravity"));
                candidates.push(PathBuf::from("/usr/share/antigravity/antigravity"));
                candidates.push(PathBuf::from("/opt/Antigravity/antigravity"));
                candidates.push(PathBuf::from("/opt/antigravity/antigravity"));
                candidates.push(PathBuf::from("/snap/bin/antigravity"));
                candidates.push(PathBuf::from("/usr/share/applications/antigravity.desktop"));
                if let Some(ref h) = home {
                    candidates.push(h.join(".local").join("share").join("applications").join("antigravity.desktop"));
                }
            }
            SubKind::Claude => {
                candidates.push(PathBuf::from("/usr/bin/claude-desktop"));
                candidates.push(PathBuf::from("/opt/Claude/claude-desktop"));
                candidates.push(PathBuf::from("/usr/share/applications/claude-desktop.desktop"));
                if let Some(ref h) = home {
                    candidates.push(h.join(".local").join("share").join("applications").join("claude-desktop.desktop"));
                }
            }
            SubKind::Kimi => {
                candidates.push(PathBuf::from("/usr/bin/kimi-desktop"));
                candidates.push(PathBuf::from("/opt/Kimi/kimi"));
            }
            SubKind::Codex => {
                candidates.push(PathBuf::from("/usr/bin/codex-desktop"));
                candidates.push(PathBuf::from("/opt/Codex/codex-desktop"));
            }
            _ => {}
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Returns cached CLI capabilities for a detected subscription backend (or defaults if not yet scanned).
pub fn detected_cli_caps(kind: SubKind) -> CliCaps {
    DETECTED
        .read()
        .ok()
        .and_then(|list| list.iter().find(|d| d.id == kind.id()).map(|d| d.cli_caps.clone()))
        .unwrap_or_default()
}

/// True when a `codex` binary sits beside its `codex-code-mode-host` companion (full desktop/CLI install
/// rather than an isolated `.sandbox-bin` copy whose tool runtime fails closed).
fn codex_has_code_mode_host(bin: &Path) -> bool {
    let host_name = if cfg!(windows) { "codex-code-mode-host.exe" } else { "codex-code-mode-host" };
    bin.parent().is_some_and(|dir| dir.join(host_name).is_file())
}

/// Resolves an installed official CLI executable path: custom override → PATH → well-known install dirs.
pub fn find_binary(kind: SubKind, custom_path: Option<&str>) -> Option<PathBuf> {
    if !kind.is_cli() {
        return None;
    }
    if let Some(p) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = expand_user_path(p);
        if is_runnable_binary(&pb) {
            return Some(pb);
        }
    }
    let name = kind.cli_name();
    let in_path = find_in_path(name);
    if kind == SubKind::Codex {
        // Prefer a complete Codex installation that includes `codex-code-mode-host` over a stripped
        // `.sandbox-bin/codex.exe` copy so Codex's tool/MCP runtime never fails closed.
        if let Some(ref found) = in_path {
            if codex_has_code_mode_host(found) {
                return Some(found.clone());
            }
        }
        let candidates = common_install_candidates(kind);
        if let Some(complete) = candidates.iter().find(|c| is_runnable_binary(c) && codex_has_code_mode_host(c)) {
            return Some(complete.clone());
        }
        if let Some(found) = in_path {
            return Some(found);
        }
        return candidates.into_iter().find(|c| is_runnable_binary(c));
    }
    if let Some(found) = in_path {
        return Some(found);
    }
    for candidate in common_install_candidates(kind) {
        if is_runnable_binary(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for ext in exts {
                let p = dir.join(format!("{name}{ext}"));
                if is_runnable_binary(&p) {
                    return Some(p);
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        let home = dirs::home_dir();
        for dir in unix_extra_bin_dirs_for(home.as_deref(), true) {
            let p = dir.join(name);
            if is_runnable_binary(&p) {
                return Some(p);
            }
        }
    }

    None
}

fn common_install_candidates(kind: SubKind) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let name = kind.cli_name();
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let lp = PathBuf::from(local);
            match kind {
                SubKind::Antigravity => {
                    // Official Windows Antigravity CLI location!
                    out.push(lp.join("agy").join("bin").join("agy.exe"));
                    out.push(lp.join("agy").join("bin").join("agy.cmd"));
                    out.push(lp.join("Programs").join("Antigravity").join("bin").join("agy.exe"));
                    out.push(lp.join("Programs").join("Antigravity").join("bin").join("agy.cmd"));
                    out.push(lp.join("Programs").join("Google Antigravity").join("bin").join("agy.exe"));
                    out.push(lp.join("Programs").join("Google Antigravity").join("bin").join("agy.cmd"));
                }
                SubKind::Claude => {
                    out.push(lp.join("AnthropicClaude").join("claude.exe"));
                }
                SubKind::Kimi => {
                    out.push(lp.join("kimi-code").join("bin").join("kimi.exe"));
                }
                SubKind::Codex => {
                    // Official Microsoft Store OpenAI Codex Desktop app bundles the full `codex.exe` CLI!
                    for root in windows_codex_package_roots() {
                        out.push(root.join("app").join("resources").join("codex.exe"));
                        out.push(root.join("resources").join("codex.exe"));
                        out.push(root.join("codex.exe"));
                    }
                    out.push(lp.join("Programs").join("Codex").join("resources").join("codex.exe"));
                    out.push(lp.join("Programs").join("OpenAI Codex").join("resources").join("codex.exe"));
                }
                _ => {}
            }
            out.push(lp.join("Programs").join(name).join(format!("{name}.exe")));
            out.push(lp.join("pnpm").join(format!("{name}.cmd")));
            out.push(lp.join("pnpm").join(format!("{name}.exe")));
        }
        if let Ok(nvm_symlink) = std::env::var("NVM_SYMLINK") {
            let ns = PathBuf::from(nvm_symlink);
            out.push(ns.join(format!("{name}.cmd")));
            out.push(ns.join(format!("{name}.exe")));
        }
        if let Some(home) = dirs::home_dir() {
            match kind {
                SubKind::Claude => {
                    out.push(home.join(".claude").join("local").join("claude.exe"));
                    out.push(home.join(".claude").join("local").join("claude.cmd"));
                }
                SubKind::Kimi => {
                    out.push(home.join(".kimi-code").join("bin").join("kimi.exe"));
                    out.push(home.join(".kimi-code").join("bin").join("kimi.cmd"));
                }
                SubKind::Codex => {
                    out.push(home.join(".codex").join("bin").join("codex.exe"));
                    out.extend(codex_ide_extension_candidates(&home));
                }
                SubKind::Copilot => {
                    out.push(home.join(".copilot").join("bin").join("copilot.exe"));
                }
                SubKind::OpenCode => {
                    out.push(home.join(".opencode").join("bin").join("opencode.exe"));
                }
                _ => {}
            }
            out.push(home.join(".local").join("bin").join(format!("{name}.exe")));
            out.push(home.join(".local").join("bin").join(format!("{name}.cmd")));
            out.push(home.join(".bun").join("bin").join(format!("{name}.exe")));
            out.push(home.join(".volta").join("bin").join(format!("{name}.exe")));
            out.push(home.join(".cargo").join("bin").join(format!("{name}.exe")));
            out.push(home.join("scoop").join("shims").join(format!("{name}.exe")));
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            let npm = PathBuf::from(appdata).join("npm");
            if kind == SubKind::OpenCode {
                out.push(npm.join("node_modules").join("opencode-ai").join("bin").join("opencode.exe"));
            }
            out.push(npm.join(format!("{name}.exe")));
            out.push(npm.join(format!("{name}.cmd")));
        }
    }
    #[cfg(not(windows))]
    {
        let home = dirs::home_dir();
        if let Some(ref home) = home {
            match kind {
                SubKind::Claude => {
                    out.push(home.join(".claude").join("local").join("claude"));
                    out.push(home.join(".claude").join("local").join("bin").join("claude"));
                    out.push(home.join(".claude").join("local").join("node_modules").join(".bin").join("claude"));
                    out.extend(collect_claude_native_versions(home));
                }
                SubKind::Kimi => {
                    out.push(home.join(".kimi-code").join("bin").join("kimi"));
                    out.push(home.join(".kimi").join("bin").join("kimi"));
                    out.push(home.join(".local").join("share").join("uv").join("tools").join("kimi-cli").join("bin").join("kimi"));
                    out.push(home.join(".local").join("pipx").join("venvs").join("kimi-cli").join("bin").join("kimi"));
                }
                SubKind::Antigravity => {
                    out.push(home.join(".antigravity").join("bin").join("agy"));
                    out.push(home.join(".local").join("share").join("agy").join("bin").join("agy"));
                    out.push(home.join(".gemini").join("antigravity-cli").join("bin").join("agy"));
                    out.push(home.join(".gemini").join("antigravity").join("bin").join("agy"));
                    out.push(PathBuf::from("/usr/share/antigravity/bin/agy"));
                    out.push(PathBuf::from("/usr/share/antigravity/resources/app/bin/agy"));
                    out.push(PathBuf::from("/opt/Antigravity/bin/agy"));
                    out.push(PathBuf::from("/opt/antigravity/bin/agy"));
                    #[cfg(target_os = "macos")]
                    {
                        out.push(PathBuf::from("/Applications/Antigravity.app/Contents/Resources/app/bin/agy"));
                        out.push(PathBuf::from("/Applications/Antigravity.app/Contents/Resources/bin/agy"));
                        out.push(home.join("Applications").join("Antigravity.app").join("Contents").join("Resources").join("app").join("bin").join("agy"));
                        out.push(home.join("Applications").join("Antigravity.app").join("Contents").join("Resources").join("bin").join("agy"));
                    }
                }
                SubKind::OpenCode => {
                    out.push(home.join(".opencode").join("bin").join("opencode"));
                    out.push(home.join(".local").join("share").join("opencode").join("bin").join("opencode"));
                    out.push(home.join(".config").join("opencode").join("bin").join("opencode"));
                }
                SubKind::Codex => {
                    out.push(home.join(".codex").join("bin").join("codex"));
                    out.push(home.join(".cargo").join("bin").join("codex"));
                    #[cfg(target_os = "macos")]
                    {
                        out.push(PathBuf::from("/Applications/Codex.app/Contents/Resources/codex"));
                        out.push(home.join("Applications").join("Codex.app").join("Contents").join("Resources").join("codex"));
                    }
                    out.extend(codex_ide_extension_candidates(home));
                }
                SubKind::Gemini => {
                    out.push(home.join(".gemini").join("bin").join("gemini"));
                }
                SubKind::Copilot => {
                    out.push(home.join(".copilot").join("bin").join("copilot"));
                    out.push(home.join(".local").join("share").join("copilot").join("bin").join("copilot"));
                }
                SubKind::Zai => {}
            }
        }
        for dir in unix_extra_bin_dirs_for(home.as_deref(), true) {
            out.push(dir.join(name));
        }
    }
    out
}

/// True when `binary` is the Antigravity CLI executable (`agy` / `agy.exe`).
#[cfg(any(windows, test))]
fn is_agy_binary(binary: &Path) -> bool {
    let raw = binary.to_string_lossy();
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(raw.as_ref());
    let stem = match leaf.rsplit_once('.') {
        Some((s, _)) => s,
        None => leaf,
    };
    stem.eq_ignore_ascii_case("agy")
}

/// Refreshes `<home>/.gemini/antigravity-cli/last_check.timestamp`'s modification time without
/// truncating any existing contents.
///
/// Why: on Windows, `agy.exe` checks this stamp on startup (15-minute fast path) and, whenever it
/// is missing or stale, spawns a detached `agy.exe --bg-updater` child without `CREATE_NO_WINDOW`.
/// Even when LS Code launches `agy.exe` with `CREATE_NO_WINDOW`, `SW_HIDE`, `DISABLE_AUTOUPDATER=1`,
/// `NO_UPDATE_NOTIFIER=1`, and `CI=1`, Windows 11 allocates a visible `WindowsTerminal` window for
/// that detached child and steals foreground focus for ~150-500ms on the first prompt after 15m.
/// Metadata probes already block it via a single-process Job Object (`isolated_probe`), but real
/// agent turns (`run_turn`) must allow tool subprocesses (`powershell`, `git`, `python`, etc.), so
/// keeping `last_check.timestamp` fresh before invoking `agy.exe` lets `agy.exe` take its own
/// fast-path skip with zero console windows and zero impact on tool execution.
#[cfg(any(windows, test))]
fn refresh_agy_update_stamp_in(home: &Path) {
    let dir = home.join(".gemini").join("antigravity-cli");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = dir.join("last_check.timestamp");
    if let Ok(file) = std::fs::OpenOptions::new().create(true).write(true).open(&stamp) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

#[cfg(windows)]
fn suppress_agy_bg_updater() {
    // Match Go's `os.UserHomeDir()` resolution on Windows (`USERPROFILE` first).
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .or_else(dirs::home_dir);
    if let Some(h) = home {
        refresh_agy_update_stamp_in(&h);
    }
}

fn build_cli_command(binary: &Path, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        if is_agy_binary(binary) {
            suppress_agy_bg_updater();
        }
        let is_batch = binary
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        let mut cmd = if is_batch {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(binary);
            c.args(args);
            c
        } else {
            let mut c = Command::new(binary);
            c.args(args);
            c
        };
        if let Some(parent) = binary.parent().filter(|p| p.is_dir()) {
            let mut paths = vec![parent.to_path_buf()];
            if let Some(cur) = std::env::var_os("PATH") {
                for p in std::env::split_paths(&cur) {
                    if p != parent {
                        paths.push(p);
                    }
                }
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.env("DISABLE_AUTOUPDATER", "1").env("NO_UPDATE_NOTIFIER", "1");
        cmd.kill_on_drop(true);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(binary);
        cmd.args(args);
        let extra: Vec<&Path> = binary.parent().into_iter().collect();
        if let Some(enriched) = enriched_unix_path(&extra) {
            cmd.env("PATH", enriched);
        }
        cmd.env("DISABLE_AUTOUPDATER", "1").env("NO_UPDATE_NOTIFIER", "1");
        cmd.kill_on_drop(true);
        cmd
    }
}

/// Quotes one Windows command-line argument following standard Microsoft CRT / `CommandLineToArgvW` rules.
#[cfg(any(windows, test))]
fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'"')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..backslashes * 2 + 1 {
                out.push('\\');
            }
            backslashes = 0;
            out.push('"');
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// True when `binary` is a standalone Windows `.exe` (not a `.cmd`/`.bat` or tiny Scoop/Volta shim)
/// safe to isolate inside a single-process Win32 Job Object during read-only metadata probes.
#[cfg(any(windows, test))]
fn should_isolate_probe_exe(binary: &Path, size_bytes: u64) -> bool {
    let raw = binary.to_string_lossy();
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(raw.as_ref());
    let (stem, ext) = match leaf.rsplit_once('.') {
        Some((s, e)) => (s, e),
        None => (leaf, ""),
    };
    if ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat") {
        return false;
    }
    let is_agy = stem.eq_ignore_ascii_case("agy");
    size_bytes >= 10_000_000 || (is_agy && size_bytes >= 2_000_000)
}

/// Runs a read-only CLI metadata probe inside a single-process Win32 Job Object
/// (`JOB_OBJECT_LIMIT_ACTIVE_PROCESS = 1 | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) with
/// `CREATE_NO_WINDOW | CREATE_SUSPENDED` and `SW_HIDE`.
///
/// Why: some standalone CLIs (notably `agy.exe`) spawn a detached background auto-updater child
/// without `CREATE_NO_WINDOW` whenever their update stamp is stale, which flashes a visible
/// black Windows Terminal window on the user's desktop for ~150ms even when the parent process
/// itself was started with `CREATE_NO_WINDOW`. Assigning the suspended probe process to a
/// single-process Job Object before `ResumeThread` blocks detached updater spawns cleanly while
/// preserving full stdout/stderr metadata output (`--version`, `--help`, `models`, `usage`, etc.).
#[cfg(windows)]
mod isolated_probe {
    use super::quote_windows_arg;
    use std::ffi::{OsStr, OsString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::time::Duration;

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    const SW_HIDE: u16 = 0;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        security_descriptor: *mut c_void,
        inherit_handle: i32,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32,
        y: u32,
        x_size: u32,
        y_size: u32,
        x_count_chars: u32,
        y_count_chars: u32,
        fill_attribute: u32,
        flags: u32,
        show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        std_input: *mut c_void,
        std_output: *mut c_void,
        std_error: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        process: *mut c_void,
        thread: *mut c_void,
        process_id: u32,
        thread_id: u32,
    }

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        fn CreatePipe(read_pipe: *mut *mut c_void, write_pipe: *mut *mut c_void, sa: *const SecurityAttributes, size: u32) -> i32;
        fn SetHandleInformation(object: *mut c_void, mask: u32, flags: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            desired_access: u32,
            share_mode: u32,
            sa: *const SecurityAttributes,
            creation_disposition: u32,
            flags_and_attrs: u32,
            template: *mut c_void,
        ) -> *mut c_void;
        fn CreateProcessW(
            app_name: *const u16,
            command_line: *mut u16,
            proc_attrs: *mut c_void,
            thread_attrs: *mut c_void,
            inherit_handles: i32,
            creation_flags: u32,
            environment: *mut c_void,
            current_dir: *const u16,
            startup_info: *const StartupInfoW,
            proc_info: *mut ProcessInformation,
        ) -> i32;
        fn ResumeThread(thread: *mut c_void) -> u32;
        fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
        fn ReadFile(file: *mut c_void, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    struct HandleGuard(*mut c_void);

    impl HandleGuard {
        fn new(h: *mut c_void) -> Option<Self> {
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(h))
            }
        }
        fn raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn build_env_block() -> Vec<u16> {
        let mut entries: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        for (k, v) in [("DISABLE_AUTOUPDATER", "1"), ("NO_UPDATE_NOTIFIER", "1")] {
            if let Some(slot) = entries.iter_mut().find(|(ek, _)| ek.to_string_lossy().eq_ignore_ascii_case(k)) {
                slot.1 = OsString::from(v);
            } else {
                entries.push((OsString::from(k), OsString::from(v)));
            }
        }
        entries.sort_by(|a, b| a.0.to_string_lossy().to_ascii_uppercase().cmp(&b.0.to_string_lossy().to_ascii_uppercase()));
        let mut block = Vec::new();
        for (k, v) in entries {
            block.extend(k.encode_wide());
            block.push(b'=' as u16);
            block.extend(v.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn drain_pipe(handle_addr: usize) -> Vec<u8> {
        let handle = handle_addr as *mut c_void;
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut n = 0u32;
            let ok = unsafe { ReadFile(handle, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
            if ok == 0 || n == 0 {
                break;
            }
            let take = (n as usize).min(MAX_CAPTURE_BYTES.saturating_sub(out.len()));
            if take > 0 {
                out.extend_from_slice(&buf[..take]);
            }
        }
        out
    }

    /// Returns `Ok((stdout, stderr))` when the process ran (even if it exited non-zero),
    /// `Err(())` only if `CreateProcessW` / pipe setup itself failed (caller may fall back).
    pub fn run(binary: &Path, args: &[String], limit: Duration) -> Result<(Vec<u8>, Vec<u8>), ()> {
        let sa = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            security_descriptor: std::ptr::null_mut(),
            inherit_handle: 1,
        };

        let (mut r_out, mut w_out) = (std::ptr::null_mut(), std::ptr::null_mut());
        let (mut r_err, mut w_err) = (std::ptr::null_mut(), std::ptr::null_mut());
        if unsafe { CreatePipe(&mut r_out, &mut w_out, &sa, 0) } == 0 {
            return Err(());
        }
        let r_out = HandleGuard::new(r_out).ok_or(())?;
        let w_out = HandleGuard::new(w_out).ok_or(())?;

        if unsafe { CreatePipe(&mut r_err, &mut w_err, &sa, 0) } == 0 {
            return Err(());
        }
        let r_err = HandleGuard::new(r_err).ok_or(())?;
        let w_err = HandleGuard::new(w_err).ok_or(())?;

        unsafe {
            SetHandleInformation(r_out.raw(), HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(r_err.raw(), HANDLE_FLAG_INHERIT, 0);
        }

        let nul_name: Vec<u16> = "NUL\0".encode_utf16().collect();
        let nul_in = HandleGuard::new(unsafe {
            CreateFileW(nul_name.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, &sa, OPEN_EXISTING, 0, std::ptr::null_mut())
        });

        let job = HandleGuard::new(unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) }).and_then(|j| {
            let mut limits: ExtendedLimits = unsafe { std::mem::zeroed() };
            limits.basic.limit_flags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            limits.basic.active_process_limit = 1;
            let ok = unsafe {
                SetInformationJobObject(
                    j.raw(),
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &limits as *const ExtendedLimits as *const c_void,
                    std::mem::size_of::<ExtendedLimits>() as u32,
                )
            };
            if ok != 0 { Some(j) } else { None }
        });

        let app_wide = to_wide_nul(binary.as_os_str());
        let mut cmdline = quote_windows_arg(&binary.to_string_lossy());
        for a in args {
            cmdline.push(' ');
            cmdline.push_str(&quote_windows_arg(a));
        }
        let mut cmdline_wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
        let mut env_wide = build_env_block();

        let mut si: StartupInfoW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<StartupInfoW>() as u32;
        si.flags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
        si.show_window = SW_HIDE;
        si.std_input = nul_in.as_ref().map_or(INVALID_HANDLE_VALUE, HandleGuard::raw);
        si.std_output = w_out.raw();
        si.std_error = w_err.raw();

        let mut pi: ProcessInformation = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessW(
                app_wide.as_ptr(),
                cmdline_wide.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                env_wide.as_mut_ptr() as *mut c_void,
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        // Parent must close inherited write/input ends immediately so pipe readers see EOF on exit.
        drop(w_out);
        drop(w_err);
        drop(nul_in);

        if created == 0 {
            return Err(());
        }
        let proc_h = HandleGuard::new(pi.process).ok_or(())?;
        let thread_h = HandleGuard::new(pi.thread).ok_or(())?;

        if let Some(ref j) = job {
            let _ = unsafe { AssignProcessToJobObject(j.raw(), proc_h.raw()) };
        }
        unsafe {
            ResumeThread(thread_h.raw());
        }
        drop(thread_h);

        let r_out_addr = r_out.raw() as usize;
        let r_err_addr = r_err.raw() as usize;
        let t_out = std::thread::spawn(move || drain_pipe(r_out_addr));
        let t_err = std::thread::spawn(move || drain_pipe(r_err_addr));

        let wait_ms = limit.as_millis().min((u32::MAX - 1) as u128) as u32;
        let waited = unsafe { WaitForSingleObject(proc_h.raw(), wait_ms) };
        if waited == WAIT_TIMEOUT {
            if let Some(ref j) = job {
                unsafe {
                    TerminateJobObject(j.raw(), 1);
                }
            }
            unsafe {
                TerminateProcess(proc_h.raw(), 1);
                WaitForSingleObject(proc_h.raw(), 500);
            }
        }
        drop(proc_h);
        drop(job);

        let stdout = t_out.join().unwrap_or_default();
        let stderr = t_err.join().unwrap_or_default();
        drop(r_out);
        drop(r_err);
        if waited == WAIT_TIMEOUT {
            return Ok((Vec::new(), Vec::new()));
        }
        Ok((stdout, stderr))
    }
}

async fn run_quick(binary: &Path, args: &[&str], limit: Duration) -> Option<String> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();

    #[cfg(windows)]
    {
        if is_agy_binary(binary) {
            suppress_agy_bg_updater();
        }
        let size = std::fs::metadata(binary).map(|m| m.len()).unwrap_or(0);
        if should_isolate_probe_exe(binary, size) {
            let bin = binary.to_path_buf();
            let owned_iso = owned.clone();
            if let Ok(Ok((out_bytes, err_bytes))) = tokio::task::spawn_blocking(move || isolated_probe::run(&bin, &owned_iso, limit)).await {
                let stdout = String::from_utf8_lossy(&out_bytes).trim().to_string();
                let stderr = String::from_utf8_lossy(&err_bytes).trim().to_string();
                return if !stdout.is_empty() {
                    Some(stdout)
                } else if !stderr.is_empty() {
                    Some(stderr)
                } else {
                    None
                };
            }
        }
    }

    let mut cmd = build_cli_command(binary, &owned);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(limit, cmd.output()).await.ok()?.ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stdout.is_empty() {
        Some(stdout)
    } else if !stderr.is_empty() {
        Some(stderr)
    } else {
        None
    }
}

/// Launches the official CLI's own interactive login flow in a visible terminal window.
pub fn launch_login(id: &str) -> Result<String, String> {
    let kind = SubKind::from_id(id).ok_or_else(|| format!("Unknown subscription \"{id}\"."))?;
    if !kind.is_cli() {
        return Err("Click \"Connect Z.AI Plan\" in Settings → Subscriptions to save your GLM Coding Plan key.".to_string());
    }
    let cfg = load_config();
    let bin = find_binary(kind, cfg.custom_paths.get(kind.id()).map(String::as_str)).ok_or_else(|| {
        format!(
            "{} CLI ({}) is not installed yet. Install it first: {}",
            kind.name(),
            kind.cli_name(),
            kind.install_cmd()
        )
    })?;

    let login_args: &[&str] = match kind {
        SubKind::Claude => &["auth", "login"],
        SubKind::Antigravity => &["login"],
        SubKind::Kimi => &["login"],
        SubKind::Codex => &["login"],
        SubKind::Gemini => &[],
        SubKind::Copilot => &["login"],
        SubKind::OpenCode => &["auth", "login"],
        SubKind::Zai => &[],
    };

    #[cfg(windows)]
    {
        let bin_str = bin.display().to_string();
        let cmd_line = if login_args.is_empty() {
            format!("\"{bin_str}\"")
        } else {
            format!("\"{bin_str}\" {}", login_args.join(" "))
        };
        let title = format!("Sign in to {}", kind.name());
        let mut launcher = std::process::Command::new("cmd.exe");
        launcher.args(["/C", "start", &title, "cmd.exe", "/K", &cmd_line]);
        use std::os::windows::process::CommandExt;
        launcher.creation_flags(CREATE_NO_WINDOW);
        launcher.spawn().map_err(|e| format!("Could not open a terminal window to sign in ({e}). Run `{cmd_line}` manually."))?;
        Ok(format!("Opened {} sign-in in a terminal window. Complete sign-in there, then click Scan now.", kind.name()))
    }

    #[cfg(target_os = "macos")]
    {
        let bin_str = bin.display().to_string().replace('"', "\\\"");
        let args_str = if login_args.is_empty() { String::new() } else { format!(" {}", login_args.join(" ")) };
        let path_prefix = bin
            .parent()
            .map(|p| format!("export PATH=\\\"{}:$PATH\\\"; ", p.display().to_string().replace('"', "\\\"")))
            .unwrap_or_default();
        let script = format!("tell application \"Terminal\" to do script \"{path_prefix}\\\"{bin_str}\\\"{args_str}\"");
        std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .map_err(|e| format!("Could not open Terminal ({e}). Run `{} {}` manually.", kind.cli_name(), login_args.join(" ")))?;
        Ok(format!("Opened {} sign-in in Terminal. Complete sign-in there, then click Scan now.", kind.name()))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut cmd_str = format!("\"{}\"", bin.display());
        for a in login_args {
            cmd_str.push(' ');
            cmd_str.push_str(a);
        }
        let extra: Vec<&Path> = bin.parent().into_iter().collect();
        let enriched = enriched_unix_path(&extra);
        let terms: &[(&str, &[&str])] = &[
            ("x-terminal-emulator", &["-e", "sh", "-c"]),
            ("gnome-terminal", &["--", "sh", "-c"]),
            ("kgx", &["--", "sh", "-c"]),
            ("ptyxis", &["--", "sh", "-c"]),
            ("xfce4-terminal", &["-x", "sh", "-c"]),
            ("konsole", &["-e", "sh", "-c"]),
            ("tilix", &["-e", "sh", "-c"]),
            ("alacritty", &["-e", "sh", "-c"]),
            ("kitty", &["sh", "-c"]),
            ("wezterm", &["start", "--", "sh", "-c"]),
            ("xterm", &["-e", "sh", "-c"]),
        ];
        for (term, prefix) in terms {
            let mut c = std::process::Command::new(term);
            if let Some(ref p) = enriched {
                c.env("PATH", p);
            }
            c.args(*prefix).arg(format!("{cmd_str}; exec sh"));
            if c.spawn().is_ok() {
                return Ok(format!("Opened {} sign-in in a terminal. Complete sign-in there, then click Scan now.", kind.name()));
            }
        }
        Err(format!("Run `{cmd_str}` in your terminal to sign in, then click Scan now."))
    }
}

// ---- Permission Mode & Effort & Command Construction ----

/// Maps LS Code's permission mode to the official CLI arguments for each backend.
pub fn permission_args(kind: SubKind, mode: PermissionMode) -> Vec<String> {
    match kind {
        SubKind::Claude => {
            let m = match mode {
                PermissionMode::Plan => "plan",
                PermissionMode::Ask => "default",
                PermissionMode::AutoEdit => "acceptEdits",
                PermissionMode::Full => "bypassPermissions",
            };
            vec!["--permission-mode".to_string(), m.to_string()]
        }
        SubKind::Antigravity => match mode {
            PermissionMode::Plan => vec!["--mode".to_string(), "plan".to_string()],
            PermissionMode::Ask => Vec::new(),
            PermissionMode::AutoEdit => vec!["--mode".to_string(), "accept-edits".to_string()],
            PermissionMode::Full => vec!["--mode".to_string(), "auto".to_string(), "--dangerously-skip-permissions".to_string()],
        },
        SubKind::Kimi => {
            // Live verified on Kimi Code CLI v2.8+: `--prompt` rejects both `--yolo` (`-y`) and `--auto`,
            // and already runs non-interactive tool calls cleanly without either flag.
            Vec::new()
        }
        SubKind::Codex => match mode {
            PermissionMode::Plan => vec!["--sandbox".to_string(), "read-only".to_string()],
            PermissionMode::Ask => vec!["--sandbox".to_string(), "workspace-write".to_string()],
            PermissionMode::AutoEdit => vec!["--full-auto".to_string()],
            PermissionMode::Full => vec!["--dangerously-bypass-approvals-and-sandbox".to_string()],
        },
        SubKind::Gemini => {
            let m = match mode {
                PermissionMode::Plan => "plan",
                PermissionMode::Ask => "default",
                PermissionMode::AutoEdit => "auto_edit",
                PermissionMode::Full => "yolo",
            };
            vec!["--approval-mode".to_string(), m.to_string()]
        }
        SubKind::Copilot => match mode {
            PermissionMode::Full => vec!["--allow-all-tools".to_string()],
            _ => Vec::new(),
        },
        SubKind::OpenCode | SubKind::Zai => Vec::new(),
    }
}

/// Resolves the exact CLI model slug to pass, taking per-effort model variants (e.g. Antigravity) into account.
pub fn resolve_cli_model(model: &DiscoveredModel, effort: Option<&str>) -> String {
    if let Some(eff) = effort {
        if let Some(variant) = model.effort_models.get(eff) {
            return variant.clone();
        }
    }
    model.cli_model.clone()
}

struct TempFilesGuard(Vec<PathBuf>);
impl Drop for TempFilesGuard {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn toml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn toml_key_segment(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        s.to_string()
    } else {
        toml_quote(s)
    }
}

/// Builds the full CLI argument list and returns `(args, send_via_stdin)`.
#[allow(clippy::too_many_arguments)]
pub fn build_turn_invocation(
    kind: SubKind,
    model: &DiscoveredModel,
    cli_caps: &CliCaps,
    prompt_arg: &str,
    mode: PermissionMode,
    effort: Option<&str>,
    resume_session: Option<&str>,
    no_tools: bool,
) -> (Vec<String>, bool) {
    build_turn_invocation_with_bridge(kind, model, cli_caps, prompt_arg, mode, effort, resume_session, no_tools, None, None)
}

/// Builds the full CLI argument list with optional live LS Code session bridge (`mcp_config_path`
/// for Claude/Copilot and inline `-c mcp_servers.lscode.*` for Codex).
#[allow(clippy::too_many_arguments)]
pub fn build_turn_invocation_with_bridge(
    kind: SubKind,
    model: &DiscoveredModel,
    cli_caps: &CliCaps,
    prompt_arg: &str,
    mode: PermissionMode,
    effort: Option<&str>,
    resume_session: Option<&str>,
    no_tools: bool,
    bridge: Option<&crate::sub_bridge::BridgeEnv>,
    mcp_config_path: Option<&Path>,
) -> (Vec<String>, bool) {
    let eff = effort.map(str::trim).filter(|e| !e.is_empty());
    let target_model = resolve_cli_model(model, eff);
    let resume = resume_session.map(str::trim).filter(|s| !s.is_empty());
    let mut args = Vec::new();

    match kind {
        SubKind::Claude => {
            args.extend([
                "-p".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
                "--include-partial-messages".into(),
            ]);
            if !target_model.is_empty() {
                args.extend(["--model".into(), target_model]);
            }
            if let Some(e) = eff.filter(|e| accepts_effort(SubKind::Claude, cli_caps, e) || model.efforts.iter().any(|m| m == e)) {
                args.extend(["--effort".into(), e.into()]);
            }
            if let Some(sid) = resume {
                args.extend(["--resume".into(), sid.into()]);
            }
            if no_tools {
                args.extend(["--tools".into(), String::new(), "--max-turns".into(), "1".into()]);
            } else if let (Some(br), Some(mcp_path)) = (bridge, mcp_config_path) {
                if br.full_harness {
                    // Full LS Code harness: disable Claude Code's built-in tools so EVERY tool call
                    // executes live inside LS Code's own Engine (real Ask prompts, diffs, checkpoints,
                    // saved servers, databases, browser, channels, memory, skills, MCP, and plugins).
                    // Because `--tools ""` removes all built-in CLI tools and `--strict-mcp-config`
                    // loads ONLY LS Code's bridge (where LS Code's Engine strictly enforces Plan, Ask,
                    // Auto-edit, Full, RuleSet, Guard, and hooks), bypass Claude Code's own headless
                    // permission gate so a user's ~/.claude/settings.json defaultMode cannot silently
                    // block `mcp__lscode__*` calls before LS Code sees them.
                    args.extend([
                        "--tools".into(),
                        String::new(),
                        "--strict-mcp-config".into(),
                        "--mcp-config".into(),
                        mcp_path.display().to_string(),
                        "--allowedTools".into(),
                        "mcp__lscode__*".into(),
                        "--permission-mode".into(),
                        "bypassPermissions".into(),
                    ]);
                    if cli_caps.supports_allow_bypass {
                        args.push("--allow-dangerously-skip-permissions".into());
                    }
                    if !br.system_context.trim().is_empty() {
                        let clipped = tools::clip(br.system_context.trim(), 12_000);
                        args.extend(["--system-prompt".into(), clipped]);
                    }
                } else {
                    args.extend([
                        "--mcp-config".into(),
                        mcp_path.display().to_string(),
                        "--allowedTools".into(),
                        "mcp__lscode__*".into(),
                    ]);
                    if !br.system_context.trim().is_empty() {
                        let clipped = tools::clip(br.system_context.trim(), 10_000);
                        args.extend(["--append-system-prompt".into(), clipped]);
                    }
                    args.extend(permission_args(kind, mode));
                }
            } else {
                args.extend(permission_args(kind, mode));
            }
            (args, true)
        }

        SubKind::Antigravity => {
            args.extend(["--output-format".into(), "stream-json".into()]);
            if !target_model.is_empty() {
                args.extend(["--model".into(), target_model]);
            }
            if let Some(e) = eff.filter(|e| matches!(*e, "none" | "low" | "medium" | "high" | "xhigh" | "max")) {
                args.extend(["--effort".into(), e.into()]);
            }
            if let Some(sid) = resume {
                args.extend(["--resume".into(), sid.into()]);
            }
            if !no_tools {
                args.extend(permission_args(kind, mode));
            } else {
                args.extend(["--mode".into(), "plan".into()]);
            }
            // Live verified: agy requires `-p <prompt>` after flags.
            args.extend(["-p".into(), prompt_arg.to_string()]);
            (args, false)
        }

        SubKind::Kimi => {
            args.extend(["--output-format".into(), "stream-json".into()]);
            if !target_model.is_empty() {
                args.extend(["-m".into(), target_model]);
            }
            if cli_caps.supports_effort {
                if let Some(e) = eff {
                    args.extend(["--effort".into(), e.into()]);
                }
            }
            if let Some(sid) = resume {
                args.extend(["-S".into(), sid.into()]);
            }
            if !no_tools {
                args.extend(permission_args(kind, mode));
            }
            args.extend(["-p".into(), prompt_arg.to_string()]);
            (args, false)
        }

        SubKind::Codex => {
            if let Some(sid) = resume {
                args.extend(["exec".into(), "resume".into(), sid.into(), "--json".into()]);
            } else {
                args.extend(["exec".into(), "--json".into()]);
            }
            if cli_caps.supports_skip_git_repo_check {
                args.push("--skip-git-repo-check".into());
            }
            if !target_model.is_empty() {
                args.extend(["-m".into(), target_model]);
            }
            if let Some(e) = eff {
                args.extend(["-c".into(), format!("model_reasoning_effort=\"{e}\"")]);
            }
            // Suppress Codex Desktop turn-ended notifier hooks when running inside LS Code.
            args.extend(["-c".into(), "notify=[]".into()]);
            if !no_tools {
                if let Some(br) = bridge {
                    args.extend([
                        "-c".into(),
                        format!("mcp_servers.lscode.command={}", toml_quote(&br.lscode_bin)),
                        "-c".into(),
                        "mcp_servers.lscode.args=[\"mcp-serve\",\"--bridge\"]".into(),
                        "-c".into(),
                        format!(
                            "mcp_servers.lscode.env={{LSCODE_BRIDGE_URL={},LSCODE_BRIDGE_TOKEN={}}}",
                            toml_quote(&br.url),
                            toml_quote(&br.token)
                        ),
                        "-c".into(),
                        "mcp_servers.lscode.startup_timeout_sec=15".into(),
                        "-c".into(),
                        // A day: a call ends when its tool does (see `sub_bridge::CALL_WAIT`).
                        "mcp_servers.lscode.tool_timeout_sec=86400".into(),
                    ]);
                    // Auto-approve LS Code's bridge MCP tools inside Codex's non-interactive exec
                    // runner so Codex forwards them straight to LS Code's live Engine (where LS Code
                    // enforces Plan/Ask/AutoEdit/Full and pops real interactive Ask prompts!).
                    let mut approve_bytes = 0usize;
                    for tname in br.tool_names.iter().take(180) {
                        let entry = format!("mcp_servers.lscode.tools.{}.approval_mode=\"approve\"", toml_key_segment(tname));
                        approve_bytes += entry.len() + 6;
                        if approve_bytes > 16_000 {
                            break;
                        }
                        args.extend(["-c".into(), entry]);
                    }
                    if mode != PermissionMode::Full {
                        args.extend(["-c".into(), "approvals_reviewer=\"auto_review\"".into()]);
                    }
                    args.extend([
                        "-c".into(),
                        format!(
                            "developer_instructions={}",
                            toml_quote("You are running inside LS Code. Always use the connected `lscode` MCP server tools for saved SSH servers (`server_exec`), saved databases (`db_query`), LS Code browser (`browser`), messaging channels (`channel_contacts`, `channel_send`), 3-tier memory (`remember`), past session search (`session_search`), skills (`skill`, `skill_manage`), repo_map, LSP, schedules, crews, workflows, and connected LS Code MCP/plugin tools.")
                        ),
                    ]);
                }
            }
            if resume.is_some() {
                if !no_tools && mode == PermissionMode::Full {
                    args.push("--dangerously-bypass-approvals-and-sandbox".into());
                }
            } else if no_tools {
                args.extend(["--sandbox".into(), "read-only".into()]);
                if cli_caps.supports_ephemeral {
                    args.push("--ephemeral".into());
                }
            } else {
                match mode {
                    PermissionMode::Plan => args.extend(["--sandbox".into(), "read-only".into()]),
                    PermissionMode::Ask => args.extend(["--sandbox".into(), "workspace-write".into()]),
                    PermissionMode::AutoEdit => {
                        if cli_caps.supports_approve_for_me {
                            args.push("--approve-for-me".into());
                        } else if cli_caps.supports_full_auto {
                            args.push("--full-auto".into());
                        } else {
                            args.extend(["--sandbox".into(), "workspace-write".into()]);
                        }
                    }
                    PermissionMode::Full => args.push("--dangerously-bypass-approvals-and-sandbox".into()),
                }
            }
            args.push("-".into());
            (args, true)
        }

        SubKind::Gemini => {
            args.extend(["-p".into(), String::new(), "--output-format".into(), "stream-json".into()]);
            if !target_model.is_empty() {
                args.extend(["-m".into(), target_model]);
            }
            if cli_caps.supports_effort {
                if let Some(e) = eff {
                    args.extend(["--effort".into(), e.into()]);
                }
            }
            if let Some(sid) = resume {
                args.extend(["--resume".into(), sid.into()]);
            }
            args.extend(permission_args(kind, if no_tools { PermissionMode::Plan } else { mode }));
            (args, true)
        }

        SubKind::Copilot => {
            args.extend(["-p".into(), prompt_arg.to_string()]);
            if cli_caps.supports_stream_json {
                args.extend(["--output-format".into(), "stream-json".into()]);
            } else if cli_caps.supports_json {
                args.extend(["--output-format".into(), "json".into()]);
            }
            if !target_model.is_empty() {
                args.extend(["--model".into(), target_model]);
            }
            if let Some(e) = eff {
                args.extend(["--effort".into(), e.into()]);
            }
            if !no_tools {
                if let Some(mcp_path) = mcp_config_path.filter(|_| cli_caps.supports_additional_mcp_config) {
                    args.extend(["--additional-mcp-config".into(), format!("@{}", mcp_path.display())]);
                }
                args.extend(permission_args(kind, mode));
            }
            (args, false)
        }

        SubKind::OpenCode => {
            args.extend(["run".into(), "--format".into(), "json".into(), "--thinking".into()]);
            if !target_model.is_empty() {
                args.extend(["-m".into(), target_model]);
            }
            if let Some(e) = eff.filter(|_| cli_caps.supports_variant) {
                args.extend(["--variant".into(), e.into()]);
            }
            if let Some(sid) = resume {
                args.extend(["-s".into(), sid.into()]);
            }
            if !no_tools && mode == PermissionMode::Full && cli_caps.supports_auto {
                args.push("--auto".into());
            }
            args.push(prompt_arg.to_string());
            (args, false)
        }

        SubKind::Zai => (args, false),
    }
}

/// Runs one interactive agentic turn through the user's official subscription CLI (without bridge).
#[allow(clippy::too_many_arguments)]
pub async fn run_turn<F>(
    model_id: &str,
    prompt: &str,
    cwd: &Path,
    mode: PermissionMode,
    effort: Option<&str>,
    resume_session: Option<&str>,
    no_tools: bool,
    cancel: &CancellationToken,
    on_event: F,
) -> Result<SubTurnResult, ApiError>
where
    F: FnMut(SubEvent) + Send,
{
    run_turn_bridged(model_id, prompt, cwd, mode, effort, resume_session, no_tools, None, cancel, on_event).await
}

/// Runs one interactive agentic turn through the user's official subscription CLI with an optional
/// live LS Code `BridgeEnv`, streaming text deltas, thinking deltas, tool calls, and token usage live.
#[allow(clippy::too_many_arguments)]
pub async fn run_turn_bridged<F>(
    model_id: &str,
    prompt: &str,
    cwd: &Path,
    mode: PermissionMode,
    effort: Option<&str>,
    resume_session: Option<&str>,
    no_tools: bool,
    bridge: Option<&crate::sub_bridge::BridgeEnv>,
    cancel: &CancellationToken,
    mut on_event: F,
) -> Result<SubTurnResult, ApiError>
where
    F: FnMut(SubEvent) + Send,
{
    let route = route(model_id).ok_or_else(|| ApiError::Server {
        status: 400,
        code: "subscription_unavailable".to_string(),
        message: gone(model_id),
    })?;
    let binary = route.binary.clone().ok_or_else(|| ApiError::Server {
        status: 400,
        code: "subscription_unavailable".to_string(),
        message: gone(model_id),
    })?;

    let mut temp_files = TempFilesGuard(Vec::new());

    // Build effective prompt: include LS Code harness context on non-resumed turns for CLIs that do
    // not accept a dedicated system-prompt flag (or for Codex alongside its concise developer_instructions).
    let mut effective_prompt = String::new();
    let is_resumed = resume_session.is_some_and(|s| !s.trim().is_empty());
    if !no_tools {
        if let Some(br) = bridge {
            if !br.system_context.trim().is_empty() && route.kind != SubKind::Claude {
                if !is_resumed {
                    effective_prompt.push_str("<lscode_context>\n");
                    effective_prompt.push_str(br.system_context.trim());
                    effective_prompt.push_str("\n</lscode_context>\n\n");
                } else {
                    let srv_vault = crate::servers::Vault::load();
                    let db_vault = crate::dbs::Vault::load();
                    let mut extras = Vec::new();
                    if !srv_vault.servers.is_empty() {
                        let names: Vec<&str> = srv_vault.servers.keys().map(String::as_str).collect();
                        extras.push(format!("saved servers (`server_exec`): {}", names.join(", ")));
                    }
                    if !db_vault.dbs.is_empty() {
                        let names: Vec<&str> = db_vault.dbs.keys().map(String::as_str).collect();
                        extras.push(format!("saved databases (`db_query`): {}", names.join(", ")));
                    }
                    let extra_note = if extras.is_empty() { String::new() } else { format!(" Available now: {}.", extras.join("; ")) };
                    effective_prompt.push_str(&format!(
                        "(LS Code session active — workspace: {}, permission mode: {}. Continue using LS Code's live bridge tools for saved servers, databases, browser, channels, memory, session search, skills, MCP, and plugins.{extra_note})\n\n",
                        cwd.display(),
                        mode.label()
                    ));
                }
            }
        }
        // Tell every subscription CLI (outside Claude's cached `--system-prompt`) when Full access is
        // active so it proceeds autonomously instead of asking routine permission or printing bulleted
        // chat questions while continuing to run commands.
        if mode == PermissionMode::Full {
            effective_prompt.push_str(
                "(LS Code Full access mode is ON: routine edits, commands, installations, and creating voices/assets/resources needed for the task are pre-authorized — proceed directly without asking routine permission, even if a skill suggests asking first. Only pause if a genuinely blocking ambiguity, missing credential, or high-impact irreversible choice cannot be decided autonomously, and when you do ask, ALWAYS call the `ask_user` tool with 2-5 short options so LS Code shows an interactive popup — NEVER write a question or option bullets in plain chat text.)\n\n",
            );
        }
    }

    // For CLIs that don't accept `--plan` in prompt mode (like Kimi) or lack a read-only flag, prepend a clear directive.
    if mode == PermissionMode::Plan && !no_tools && matches!(route.kind, SubKind::Kimi | SubKind::Copilot | SubKind::OpenCode) {
        effective_prompt.push_str("(Plan mode: read-only analysis only — do not edit files or run mutating commands.)\n\n");
    }

    // If the user selected a reasoning effort on Kimi and the CLI binary doesn't yet expose `--effort`,
    // give a subtle native directive so reasoning depth still honors the user's effort choice.
    if route.kind == SubKind::Kimi && !route.cli_caps.supports_effort {
        if let Some(eff) = effort.filter(|e| *e == "low" || *e == "max") {
            let hint = if eff == "low" { "(Be concise and use minimal reasoning steps.)\n\n" } else { "(Think deeply and thoroughly before answering.)\n\n" };
            effective_prompt.push_str(hint);
        }
    }
    effective_prompt.push_str(prompt);

    // Ephemeral MCP config file for Claude Code & GitHub Copilot (cleaned up automatically by TempFilesGuard).
    let mut mcp_cfg_path: Option<PathBuf> = None;
    if !no_tools {
        if let Some(br) = bridge {
            let wants_mcp_file = route.kind == SubKind::Claude
                || (route.kind == SubKind::Copilot && route.cli_caps.supports_additional_mcp_config);
            if wants_mcp_file {
                let p = std::env::temp_dir().join(format!("lscode-mcp-{}.json", uuid::Uuid::new_v4().simple()));
                let cfg = json!({
                    "mcpServers": {
                        "lscode": {
                            "command": br.lscode_bin,
                            "args": ["mcp-serve", "--bridge"],
                            "env": {
                                crate::sub_bridge::ENV_BRIDGE_URL: br.url,
                                crate::sub_bridge::ENV_BRIDGE_TOKEN: br.token,
                            }
                        }
                    }
                });
                if let Ok(text) = serde_json::to_string_pretty(&cfg) {
                    if std::fs::write(&p, text).is_ok() {
                        temp_files.0.push(p.clone());
                        mcp_cfg_path = Some(p);
                    }
                }
            }
        }
    }

    // Protect argv-based CLIs (agy, kimi, copilot, opencode) from Windows' 32KB command-line limit
    // by spilling very large prompts to a temporary file that is cleaned up right after exit.
    let prompt_for_argv = if !matches!(route.kind, SubKind::Claude | SubKind::Codex | SubKind::Gemini) && effective_prompt.len() > 22_000 {
        let tmp = std::env::temp_dir().join(format!("lscode-prompt-{}.txt", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp, &effective_prompt).is_ok() {
            let directive = format!("Read the full prompt instructions from `{}` and follow them completely.", tmp.display());
            temp_files.0.push(tmp);
            directive
        } else {
            effective_prompt.clone()
        }
    } else {
        effective_prompt.clone()
    };

    let (mut args, send_stdin) = build_turn_invocation_with_bridge(
        route.kind,
        &route.model,
        &route.cli_caps,
        &prompt_for_argv,
        mode,
        effort,
        resume_session,
        no_tools,
        bridge,
        mcp_cfg_path.as_deref(),
    );

    // When Claude Code supports `--system-prompt-file`, pass full harness context via a temp file
    // (up to 48 KB) instead of clipping to 12 KB on argv, avoiding Windows command-line escaping/length limits.
    if route.kind == SubKind::Claude && !no_tools && route.cli_caps.supports_system_prompt_file {
        if let Some(br) = bridge.filter(|b| b.full_harness && !b.system_context.trim().is_empty()) {
            let full_ctx = tools::clip(br.system_context.trim(), 48_000);
            let sp = std::env::temp_dir().join(format!("lscode-sysprompt-{}.txt", uuid::Uuid::new_v4().simple()));
            if std::fs::write(&sp, full_ctx).is_ok() {
                if let Some(pos) = args.iter().position(|a| a == "--system-prompt") {
                    if pos + 1 < args.len() {
                        args[pos] = "--system-prompt-file".into();
                        args[pos + 1] = sp.display().to_string();
                        temp_files.0.push(sp);
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    if route.kind == SubKind::Antigravity {
        suppress_agy_bg_updater();
    }

    let mut cmd = build_cli_command(&binary, &args);
    #[cfg(test)]
    if let Some(case) = test_case(model_id) {
        cmd = Command::from(process_tests::fixture_command(case));
        cmd.kill_on_drop(true);
    }
    cmd.current_dir(cwd)
        .stdin(if send_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if route.kind == SubKind::Claude {
        cmd.env_remove("CLAUDECODE");
    }

    // Inject live LS Code bridge credentials & prepend `lscode` dir to PATH for ALL subscription CLIs
    // so both native MCP bridges and `lscode tool <name> --json '...'` work out of the box.
    if !no_tools {
        if let Some(br) = bridge {
            cmd.env(crate::sub_bridge::ENV_BRIDGE_URL, &br.url)
                .env(crate::sub_bridge::ENV_BRIDGE_TOKEN, &br.token)
                .env(crate::sub_bridge::ENV_LSCODE_BIN, &br.lscode_bin);
            if let Some(bin_dir) = Path::new(&br.lscode_bin).parent() {
                if bin_dir.is_dir() {
                    #[cfg(not(windows))]
                    {
                        let mut extra: Vec<&Path> = vec![bin_dir];
                        if let Some(parent) = binary.parent() {
                            extra.push(parent);
                        }
                        if let Some(enriched) = enriched_unix_path(&extra) {
                            cmd.env("PATH", enriched);
                        }
                    }
                    #[cfg(windows)]
                    {
                        let mut paths = vec![bin_dir.to_path_buf()];
                        if let Some(parent) = binary.parent().filter(|p| p.is_dir() && *p != bin_dir) {
                            paths.push(parent.to_path_buf());
                        }
                        if let Some(cur) = std::env::var_os("PATH") {
                            for p in std::env::split_paths(&cur) {
                                if !paths.iter().any(|existing| existing == &p) {
                                    paths.push(p);
                                }
                            }
                        }
                        if let Ok(joined) = std::env::join_paths(paths) {
                            cmd.env("PATH", joined);
                        }
                    }
                }
            }
            if route.kind == SubKind::OpenCode {
                let oc_cfg = json!({
                    "mcp": {
                        "lscode": {
                            "type": "local",
                            "command": [br.lscode_bin, "mcp-serve", "--bridge"],
                            "environment": {
                                crate::sub_bridge::ENV_BRIDGE_URL: br.url,
                                crate::sub_bridge::ENV_BRIDGE_TOKEN: br.token,
                            }
                        }
                    },
                    "permission": {
                        "lscode_*": "allow"
                    }
                });
                if let Ok(s) = serde_json::to_string(&oc_cfg) {
                    cmd.env("OPENCODE_CONFIG_CONTENT", s);
                }
            }
        }
    }

    let mut child = cmd.spawn().map_err(|e| {
        ApiError::Network(format!("Could not start {} ({}): {e}", route.kind.name(), binary.display()))
    })?;

    if send_stdin {
        if let Some(mut stdin) = child.stdin.take() {
            let bytes = effective_prompt.into_bytes();
            tokio::spawn(async move {
                let _ = stdin.write_all(&bytes).await;
                let _ = stdin.shutdown().await;
            });
        }
    }

    let mut state = StreamParser::new(route.kind, route.model.context_length, bridge.is_some() && !no_tools);
    collect_turn_output(child, &mut state, cancel, &mut on_event, CLI_EXIT_GRACE).await?;

    if state.context_window > route.model.context_length {
        record_learned_context(model_id, state.context_window);
    }

    state.usage.billed_via = "subscription".to_string();
    state.usage.charge_usd = 0.0;
    state.usage.plan_usage_usd = 0.0;

    drop(temp_files);

    Ok(SubTurnResult {
        text: state.emitted_text,
        session_id: state.session_id,
        usage: state.usage,
        context_window: state.context_window,
        permission_denials: state.permission_denials,
        saw_file_edit: state.saw_file_edit,
        edited_paths: state.edited_paths,
    })
}

/// Handles `Api::chat` calls targeting a `sub:*` model:
/// - For API-backed Coding Plans (`sub:zai/*`), streams directly through LS Code's native
///   OpenAI-compatible engine (`providers::chat`) with full tool calling and `$0.00` LessStrict billing.
/// - For CLI-backed subscriptions (`claude`, `agy`, `kimi`, `codex`, `gemini`, `copilot`, `opencode`),
///   runs a clean single-turn CLI fallback (for `/compact`, `/goal` judge, subagents, etc.).
pub async fn chat(
    http: &reqwest::Client,
    req: ChatRequest<'_>,
    events: &mpsc::UnboundedSender<StreamEvent>,
    cancel: &CancellationToken,
) -> Result<Completion, ApiError> {
    if kind_of_model(req.model) == Some(SubKind::Zai) {
        let route_info = route(req.model).ok_or_else(|| ApiError::Server {
            status: 400,
            code: "subscription_unavailable".to_string(),
            message: gone(req.model),
        })?;
        let (key, base) = load_zai_key().ok_or_else(|| ApiError::Server {
            status: 401,
            code: "subscription_unavailable".to_string(),
            message: "Z.AI GLM Coding Plan key not found. Open Settings → Subscriptions to connect.".to_string(),
        })?;
        let prov_route = crate::providers::direct_route("zai-sub", "Z.AI GLM Coding Plan", &base, Wire::OpenAi, &key);
        let mut done = crate::providers::chat(http, &prov_route, &route_info.model.cli_model, &req, events, cancel).await?;
        done.usage.billed_via = "subscription".to_string();
        done.usage.charge_usd = 0.0;
        done.usage.plan_usage_usd = 0.0;
        return Ok(done);
    }

    let prompt = format_chat_request_prompt(req.system, req.messages);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let res = run_turn(
        req.model,
        &prompt,
        &cwd,
        PermissionMode::Plan,
        req.effort,
        None,
        true,
        cancel,
        |ev| match ev {
            SubEvent::Text(t) => { let _ = events.send(StreamEvent::Text(t)); }
            SubEvent::Reasoning(r) => { let _ = events.send(StreamEvent::Reasoning(r)); }
            _ => {}
        },
    )
    .await?;

    Ok(Completion {
        text: res.text,
        tool_calls: Vec::new(),
        reasoning_details: Vec::new(),
        finish_reason: "stop".to_string(),
        usage: res.usage,
    })
}

fn format_chat_request_prompt(system: &str, messages: &[Msg]) -> String {
    let mut out = String::new();
    if !system.trim().is_empty() {
        out.push_str("<instructions>\n");
        out.push_str(system.trim());
        out.push_str("\n</instructions>\n\n");
    }
    if messages.len() == 1 {
        if let Msg::User { content } | Msg::Images { content, .. } = &messages[0] {
            out.push_str(content);
            return out;
        }
    }
    for m in messages {
        match m {
            Msg::User { content } | Msg::Images { content, .. } => {
                out.push_str("User:\n");
                out.push_str(content);
                out.push_str("\n\n");
            }
            Msg::Assistant { content, .. } if !content.trim().is_empty() => {
                out.push_str("Assistant:\n");
                out.push_str(content);
                out.push_str("\n\n");
            }
            Msg::Tool { name, content, .. } => {
                out.push_str(&format!("Tool ({name}):\n{}\n\n", tools::clip(content, 2000)));
            }
            _ => {}
        }
    }
    out
}

/// Builds a compact context preamble when switching mid-conversation from another provider into
/// a subscription CLI that does not yet have a native session ID for this conversation.
pub fn prior_context_prompt(history: &[Msg], current_prompt: &str) -> String {
    if history.is_empty() {
        return current_prompt.to_string();
    }
    let mut lines = Vec::new();
    let mut budget = 12_000usize;
    for msg in history.iter().rev() {
        let entry = match msg {
            Msg::User { content } | Msg::Images { content, .. } if !content.trim().is_empty() => {
                format!("User: {}", tools::clip(content.trim(), 2000))
            }
            Msg::Assistant { content, .. } if !content.trim().is_empty() => {
                format!("Assistant: {}", tools::clip(content.trim(), 2000))
            }
            _ => continue,
        };
        if entry.len() > budget && !lines.is_empty() {
            break;
        }
        budget = budget.saturating_sub(entry.len());
        lines.push(entry);
    }
    if lines.is_empty() {
        return current_prompt.to_string();
    }
    lines.reverse();
    format!(
        "<prior_conversation>\n{}\n</prior_conversation>\n\nContinue this conversation and answer the latest request:\n{}",
        lines.join("\n\n"),
        current_prompt
    )
}

/// Finds video and audio file paths referenced in a prompt (relative to `cwd` or absolute).
pub fn mentioned_media(cwd: &Path, text: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
    const VIDEO_EXTS: &[&str] = &["mp4", "mov", "webm", "mkv", "avi", "m4v", "mpeg", "mpg"];
    const AUDIO_EXTS: &[&str] = &["mp3", "wav", "m4a", "ogg", "flac", "aac", "opus"];
    let mut videos = Vec::new();
    let mut audios = Vec::new();
    let mut seen = HashSet::new();

    for raw in text.split_whitespace() {
        let cleaned = raw.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | ',' | ';' | '<' | '>'));
        let cleaned = cleaned.strip_prefix('@').unwrap_or(cleaned);
        if cleaned.is_empty() || cleaned.starts_with("http://") || cleaned.starts_with("https://") {
            continue;
        }
        let p = PathBuf::from(cleaned);
        let Some(ext) = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) else { continue };
        let is_video = VIDEO_EXTS.contains(&ext.as_str());
        let is_audio = AUDIO_EXTS.contains(&ext.as_str());
        if !is_video && !is_audio {
            continue;
        }
        let full = if p.is_absolute() { p } else { cwd.join(&p) };
        if full.is_file() && seen.insert(full.clone()) {
            if is_video {
                videos.push(full);
            } else {
                audios.push(full);
            }
        }
    }
    (videos, audios)
}

/// Live 1-turn connection test for Settings → Subscriptions and CLI diagnostics.
pub async fn test_connection(id: &str) -> SubTestResult {
    let Some(kind) = SubKind::from_id(id) else {
        return SubTestResult {
            id: id.to_string(),
            name: id.to_string(),
            ok: false,
            ttft_ms: 0,
            model: String::new(),
            reply: String::new(),
            error: Some(format!("Unknown subscription \"{id}\".")),
        };
    };

    // Z.AI GLM Coding Plan: live `/models` check
    if kind == SubKind::Zai {
        let started = Instant::now();
        let Some((key, base)) = load_zai_key() else {
            return SubTestResult {
                id: kind.id().into(),
                name: kind.name().into(),
                ok: false,
                ttft_ms: 0,
                model: String::new(),
                reply: String::new(),
                error: Some("Z.AI GLM Coding Plan is not connected yet.".into()),
            };
        };
        return match fetch_zai_models(&base, &key).await {
            Ok(models) => {
                let ms = started.elapsed().as_millis() as u64;
                let top = models.first().map(|m| m.name.clone()).unwrap_or_else(|| "GLM Coding Plan".into());
                let _ = detect_all().await;
                SubTestResult {
                    id: kind.id().into(),
                    name: kind.name().into(),
                    ok: true,
                    ttft_ms: ms,
                    model: top,
                    reply: format!("{} models ready", models.len()),
                    error: None,
                }
            }
            Err(e) => SubTestResult {
                id: kind.id().into(),
                name: kind.name().into(),
                ok: false,
                ttft_ms: started.elapsed().as_millis() as u64,
                model: "Z.AI GLM".into(),
                reply: String::new(),
                error: Some(e),
            },
        };
    }

    let cfg = load_config();
    let Some(binary) = find_binary(kind, cfg.custom_paths.get(kind.id()).map(String::as_str)) else {
        return SubTestResult {
            id: kind.id().into(),
            name: kind.name().into(),
            ok: false,
            ttft_ms: 0,
            model: String::new(),
            reply: String::new(),
            error: Some(format!("{} CLI is not installed yet.", kind.cli_name())),
        };
    };

    let cached_sub = cached().into_iter().find(|s| s.id == kind.id());
    let cli_caps = cached_sub.as_ref().map(|s| s.cli_caps.clone()).unwrap_or_default();

    // Pick a fast model for the live ping without hardcoding stale version numbers.
    let test_model = match kind {
        SubKind::Claude => fallback_discovered_model(kind, "haiku", &cli_caps),
        SubKind::Gemini => fallback_discovered_model(kind, "flash", &cli_caps),
        _ => cached_sub
            .as_ref()
            .and_then(|s| s.models.first().cloned())
            .unwrap_or_else(|| fallback_discovered_model(kind, "default", &cli_caps)),
    };
    let test_model_label = test_model.name.clone();
    let test_effort = if test_model.efforts.iter().any(|e| e == "low") { Some("low") } else { None };
    let prompt_text = "Reply with OK only.";
    let (args, send_stdin) = build_turn_invocation(kind, &test_model, &cli_caps, prompt_text, PermissionMode::Plan, test_effort, None, true);

    #[cfg(windows)]
    if kind == SubKind::Antigravity {
        suppress_agy_bg_updater();
    }

    let started = Instant::now();
    // On Windows, isolate no-tools standalone CLI pings (e.g. `agy.exe`) inside a single-process
    // Job Object so background auto-updaters cannot flash a visible terminal window during Test.
    #[cfg(windows)]
    if !send_stdin {
        let size = std::fs::metadata(&binary).map(|m| m.len()).unwrap_or(0);
        if should_isolate_probe_exe(&binary, size) {
            let bin_iso = binary.clone();
            let args_iso = args.clone();
            if let Ok(Ok((out_bytes, err_bytes))) =
                tokio::task::spawn_blocking(move || isolated_probe::run(&bin_iso, &args_iso, Duration::from_secs(30))).await
            {
                let ttft_ms = started.elapsed().as_millis() as u64;
                let mut parser = StreamParser::new(kind, test_model.context_length, false);
                let out_text = String::from_utf8_lossy(&out_bytes);
                for line in out_text.lines() {
                    if !line.trim().is_empty() {
                        parser.feed_line(line, |_| {});
                    }
                }
                let stderr_text = String::from_utf8_lossy(&err_bytes).trim().to_string();
                let reply = if !parser.emitted_text.is_empty() {
                    parser.emitted_text.trim().to_string()
                } else {
                    parser.result_text.trim().to_string()
                };
                let ok = !parser.is_error && !reply.is_empty();
                let error = if ok {
                    None
                } else {
                    let raw = if !parser.error_message.is_empty() {
                        parser.error_message
                    } else if parser.is_error && !parser.result_text.is_empty() {
                        parser.result_text
                    } else if !stderr_text.is_empty() {
                        stderr_text
                    } else {
                        format!("{} did not return a reply.", kind.name())
                    };
                    Some(friendly_cli_error(kind, &raw))
                };
                if ok {
                    let _ = detect_all().await;
                }
                return SubTestResult {
                    id: kind.id().into(),
                    name: kind.name().into(),
                    ok,
                    ttft_ms,
                    model: test_model_label,
                    reply: tools::clip(&reply, 120),
                    error,
                };
            }
        }
    }

    let mut cmd = build_cli_command(&binary, &args);
    cmd.stdin(if send_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if kind == SubKind::Claude {
        cmd.env_remove("CLAUDECODE");
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return SubTestResult {
                id: kind.id().into(),
                name: kind.name().into(),
                ok: false,
                ttft_ms: 0,
                model: test_model_label,
                reply: String::new(),
                error: Some(format!("Could not launch {}: {e}", binary.display())),
            };
        }
    };

    if send_stdin {
        if let Some(mut stdin) = child.stdin.take() {
            tokio::spawn(async move {
                let _ = stdin.write_all(prompt_text.as_bytes()).await;
                let _ = stdin.shutdown().await;
            });
        }
    }

    let mut parser = StreamParser::new(kind, test_model.context_length, false);
    let mut ttft_ms = 0u64;
    let cancel = CancellationToken::new();
    let collected = tokio::time::timeout(Duration::from_secs(30), collect_turn_output(
        child, &mut parser, &cancel,
        |ev| {
            if ttft_ms == 0 && matches!(ev, SubEvent::Text(_)) {
                ttft_ms = started.elapsed().as_millis() as u64;
            }
        },
        CLI_EXIT_GRACE,
    )).await;
    if ttft_ms == 0 {
        ttft_ms = started.elapsed().as_millis() as u64;
    }
    let reply = parser.emitted_text.trim().to_string();
    let error = match collected {
        Err(_) => Some(format!("{} timed out after 30s. Make sure you are signed in.", kind.name())),
        Ok(Err(e)) => Some(e.to_string()),
        Ok(Ok(())) if reply.is_empty() => Some(format!("{} did not return a reply.", kind.name())),
        Ok(Ok(())) => None,
    };
    let ok = error.is_none();

    if ok {
        let _ = detect_all().await;
    }

    SubTestResult {
        id: kind.id().into(),
        name: kind.name().into(),
        ok,
        ttft_ms,
        model: test_model_label,
        reply: tools::clip(&reply, 120),
        error,
    }
}

fn friendly_cli_error(kind: SubKind, raw: &str) -> String {
    let low = raw.to_ascii_lowercase();
    if low.contains("not logged in")
        || low.contains("login required")
        || low.contains("authentication")
        || low.contains("unauthorized")
        || low.contains("invalid api key")
        || low.contains("please run `claude")
        || low.contains("sign in")
    {
        return format!("{} is not signed in (or your login expired). Open Settings → Subscriptions and click Sign in.", kind.name());
    }
    if low.contains("rate limit") || low.contains("quota") || low.contains("429") {
        return format!("{} subscription hit its rate/usage limit: {}", kind.name(), tools::clip(raw.trim(), 240));
    }
    format!("{}: {}", kind.name(), tools::clip(raw.trim(), 400))
}

// ---- Unified Multi-CLI JSONL Stream Parser ----

struct StreamParser {
    kind: SubKind,
    bridge_active: bool,
    terminal: bool,
    session_id: Option<String>,
    emitted_text: String,
    result_text: String,
    saw_stream_deltas: bool,
    seen_tools: HashSet<String>,
    finished_tools: HashSet<String>,
    suppressed_tools: HashSet<String>,
    usage: Usage,
    context_window: u64,
    permission_denials: usize,
    saw_file_edit: bool,
    edited_paths: Vec<String>,
    is_error: bool,
    error_message: String,
}

fn is_bridged_wrapper_call(name: &str, detail: Option<&str>) -> bool {
    let low = name.to_ascii_lowercase();
    if low.starts_with("mcp__lscode__") || low.starts_with("lscode_") {
        return true;
    }
    if let Some(d) = detail {
        let t = d.trim_start().to_ascii_lowercase();
        if t.starts_with("lscode tool ")
            || t.starts_with("lscode.exe tool ")
            || t.contains("lscode.exe\" tool ")
            || t.contains("lscode\" tool ")
        {
            return true;
        }
    }
    false
}

impl StreamParser {
    fn new(kind: SubKind, default_context: u64, bridge_active: bool) -> Self {
        Self {
            kind,
            bridge_active,
            terminal: false,
            session_id: None,
            emitted_text: String::new(),
            result_text: String::new(),
            saw_stream_deltas: false,
            seen_tools: HashSet::new(),
            finished_tools: HashSet::new(),
            suppressed_tools: HashSet::new(),
            usage: Usage { billed_via: "subscription".to_string(), ..Default::default() },
            context_window: default_context,
            permission_denials: 0,
            saw_file_edit: false,
            edited_paths: Vec::new(),
            is_error: false,
            error_message: String::new(),
        }
    }

    fn note_session_id<F: FnMut(SubEvent)>(&mut self, sid: &str, emit: &mut F) {
        if !sid.is_empty() && self.session_id.as_deref() != Some(sid) {
            self.session_id = Some(sid.to_string());
            emit(SubEvent::SessionId(sid.to_string()));
        }
    }

    fn note_edit(&mut self, access: &Access, detail: Option<&str>) {
        if matches!(access, Access::Write { .. }) {
            self.saw_file_edit = true;
            if let Some(p) = detail.map(str::trim).filter(|s| !s.is_empty()) {
                if !self.edited_paths.iter().any(|x| x == p) {
                    self.edited_paths.push(p.to_string());
                }
            }
        }
    }

    fn feed_line<F: FnMut(SubEvent)>(&mut self, line: &str, mut emit: F) {
        if self.terminal {
            return;
        }
        let trimmed = line.trim();
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            // Plain text fallback for CLIs that output plain lines when json format isn't active.
            if matches!(self.kind, SubKind::Copilot) && !trimmed.is_empty() {
                let mut chunk = trimmed.to_string();
                chunk.push('\n');
                self.emitted_text.push_str(&chunk);
                emit(SubEvent::Text(chunk));
            }
            return;
        };

        // Capture session / conversation / thread ID across all CLI schemas.
        for key in ["session_id", "sessionID", "conversation_id", "thread_id"] {
            if let Some(sid) = v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                self.note_session_id(sid, &mut emit);
            }
        }

        // 1. Google Antigravity (`agy --output-format stream-json`) schema: uses `"event"` field!
        if let Some(agy_ev) = v.get("event").and_then(Value::as_str) {
            self.feed_agy_event(agy_ev, &v, &mut emit);
            return;
        }

        // 2. Kimi Code (`kimi --output-format stream-json`) schema: uses `"role"` field!
        if let Some(role) = v.get("role").and_then(Value::as_str) {
            if v.get("type").and_then(Value::as_str) != Some("message") {
                self.feed_kimi_event(role, &v, &mut emit);
                return;
            }
        }

        // 3. Claude Code / Gemini CLI / Codex CLI / OpenCode (`"type"` field)
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            // --- Claude Code streaming deltas ---
            "stream_event" => {
                let ev = v.get("event").unwrap_or(&Value::Null);
                if ev.get("type").and_then(Value::as_str) == Some("content_block_delta") {
                    let delta = ev.get("delta").unwrap_or(&Value::Null);
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                self.saw_stream_deltas = true;
                                self.emitted_text.push_str(t);
                                emit(SubEvent::Text(t.to_string()));
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                emit(SubEvent::Reasoning(t.to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            }

            // --- Claude Code assistant & user tool frames ---
            "assistant" => {
                if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str).unwrap_or("") {
                            "tool_use" => {
                                let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                                if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    let input = b.get("input").unwrap_or(&Value::Null);
                                    let (summary, detail, access) = summarize_cli_tool(name, input);
                                    self.note_edit(&access, detail.as_deref());
                                    if self.bridge_active && is_bridged_wrapper_call(name, detail.as_deref()) {
                                        self.suppressed_tools.insert(id);
                                    } else {
                                        emit(SubEvent::ToolStarted { id, summary, detail, access });
                                    }
                                }
                            }
                            "text" if !self.saw_stream_deltas => {
                                if let Some(t) = b.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    self.emitted_text.push_str(t);
                                    emit(SubEvent::Text(t.to_string()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "user" => {
                if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                    for b in blocks {
                        if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                            let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("").to_string();
                            if !id.is_empty() && self.finished_tools.insert(id.clone()) {
                                if !self.suppressed_tools.contains(&id) {
                                    let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                                    let output = extract_tool_result_text(b.get("content"));
                                    emit(SubEvent::ToolFinished { id, ok: !is_err, output });
                                }
                            }
                        }
                    }
                }
            }

            // --- OpenAI Codex (`codex exec --json`) events ---
            "thread.started" => {
                if let Some(tid) = v.get("thread_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.note_session_id(tid, &mut emit);
                }
            }
            "item.started" | "item.updated" | "item.completed" => {
                self.feed_codex_item(ty, v.get("item").unwrap_or(&Value::Null), &mut emit);
            }
            "turn.completed" => {
                self.terminal = self.kind == SubKind::Codex;
                if let Some(u) = v.get("usage") {
                    let inp = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cached = u.get("cached_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let out = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.input_tokens = inp;
                    self.usage.cached_tokens = cached;
                    self.usage.output_tokens = out;
                }
            }
            "turn.failed" => {
                self.terminal = self.kind == SubKind::Codex;
                self.is_error = true;
                if let Some(m) = v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str) {
                    self.error_message = m.to_string();
                }
            }

            // --- OpenCode (`opencode run --format json`) events ---
            "text" => {
                if let Some(t) = v.pointer("/part/text").or_else(|| v.get("text")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.saw_stream_deltas = true;
                    self.emitted_text.push_str(t);
                    emit(SubEvent::Text(t.to_string()));
                }
            }
            "reasoning" => {
                if let Some(t) = v.pointer("/part/text").or_else(|| v.get("text")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    emit(SubEvent::Reasoning(t.to_string()));
                }
            }
            "step_finish" => {
                if let Some(tok) = v.pointer("/part/tokens") {
                    let inp = tok.get("input").and_then(Value::as_u64).unwrap_or(0);
                    let out = tok.get("output").and_then(Value::as_u64).unwrap_or(0);
                    let cached = tok.pointer("/cache/read").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.input_tokens += inp + cached;
                    self.usage.output_tokens += out;
                    self.usage.cached_tokens += cached;
                }
            }

            // --- Gemini CLI message / tool_use / tool_result ---
            "message" => {
                let role = v.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "assistant" || role == "model" {
                    if let Some(t) = v.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let is_delta = v.get("delta").and_then(Value::as_bool).unwrap_or(true);
                        if is_delta || self.emitted_text.is_empty() {
                            self.saw_stream_deltas = true;
                            self.emitted_text.push_str(t);
                            emit(SubEvent::Text(t.to_string()));
                        }
                    }
                }
            }
            "tool_use" => {
                // Covers both Gemini CLI (`tool_id`/`tool_name`) and OpenCode (`part.callID`/`part.tool`)
                let id = v
                    .get("tool_id")
                    .or_else(|| v.get("id"))
                    .or_else(|| v.pointer("/part/callID"))
                    .or_else(|| v.pointer("/part/id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = v
                    .get("tool_name")
                    .or_else(|| v.get("name"))
                    .or_else(|| v.pointer("/part/tool"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let input = v
                    .get("parameters")
                    .or_else(|| v.get("input"))
                    .or_else(|| v.pointer("/part/state/input"))
                    .unwrap_or(&Value::Null);
                if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                    let (summary, detail, access) = summarize_cli_tool(name, input);
                    self.note_edit(&access, detail.as_deref());
                    if self.bridge_active && is_bridged_wrapper_call(name, detail.as_deref()) {
                        self.suppressed_tools.insert(id.clone());
                    } else {
                        emit(SubEvent::ToolStarted { id: id.clone(), summary, detail, access });
                    }
                }
                if let Some(st) = v.pointer("/part/state/status").and_then(Value::as_str) {
                    if (st == "completed" || st == "error") && !id.is_empty() && self.finished_tools.insert(id.clone()) {
                        if !self.suppressed_tools.contains(&id) {
                            let out = extract_tool_result_text(v.pointer("/part/state/output").or_else(|| v.pointer("/part/state/error")));
                            emit(SubEvent::ToolFinished { id, ok: st == "completed", output: out });
                        }
                    }
                }
            }
            "tool_result" => {
                let id = v
                    .get("tool_id")
                    .or_else(|| v.get("tool_use_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() && self.finished_tools.insert(id.clone()) {
                    if !self.suppressed_tools.contains(&id) {
                        let status = v.get("status").and_then(Value::as_str).unwrap_or("success");
                        let ok = status != "error" && !v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        let output = extract_tool_result_text(v.get("output").or_else(|| v.get("content")));
                        emit(SubEvent::ToolFinished { id, ok, output });
                    }
                }
            }

            // --- Error event ---
            "error" => {
                self.is_error = true;
                if let Some(m) = v
                    .get("message")
                    .or_else(|| v.pointer("/error/message"))
                    .or_else(|| v.pointer("/error/data/message"))
                    .and_then(Value::as_str)
                {
                    self.error_message = m.to_string();
                }
            }

            // --- Final result & usage (Claude Code + Gemini CLI) ---
            "result" => {
                self.terminal = matches!(self.kind, SubKind::Claude | SubKind::Gemini);
                if v.get("is_error").and_then(Value::as_bool) == Some(true)
                    || v.get("status").and_then(Value::as_str) == Some("error")
                {
                    self.is_error = true;
                }
                if let Some(r) = v.get("result").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.result_text = r.to_string();
                }
                if let Some(denials) = v.get("permission_denials").and_then(Value::as_array) {
                    self.permission_denials = denials.len();
                }
                if let Some(u) = v.get("usage") {
                    let inp = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = u.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_write = u.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let out = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.input_tokens = inp + cache_read + cache_write;
                    self.usage.cached_tokens = cache_read;
                    self.usage.cache_write_tokens = cache_write;
                    self.usage.output_tokens = out;
                }
                if let Some(mu) = v.get("modelUsage").and_then(Value::as_object) {
                    if let Some(cw) = mu.values().filter_map(|m| m.get("contextWindow").and_then(Value::as_u64)).max() {
                        if cw > 0 {
                            self.context_window = cw;
                        }
                    }
                }
                if let Some(stats) = v.get("stats") {
                    let inp = stats.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let out = stats.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cached = stats.get("cached").and_then(Value::as_u64).unwrap_or(0);
                    if inp > 0 || out > 0 {
                        self.usage.input_tokens = inp;
                        self.usage.output_tokens = out;
                        self.usage.cached_tokens = cached;
                    }
                }
            }
            _ => {}
        }
    }

    fn feed_agy_event<F: FnMut(SubEvent)>(&mut self, ev: &str, v: &Value, emit: &mut F) {
        match ev {
            "step_update" => {
                let su = v.get("step_update").unwrap_or(&Value::Null);
                if let Some(cid) = su.get("conversation_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.note_session_id(cid, emit);
                }
                let step_type = su.get("step_type").and_then(Value::as_str).unwrap_or("");
                let state = su.get("state").and_then(Value::as_str).unwrap_or("");
                match step_type {
                    "agent_response" => {
                        if let Some(th) = su.get("thinking_delta").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            emit(SubEvent::Reasoning(th.to_string()));
                        }
                        if let Some(td) = su.get("text_delta").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            self.saw_stream_deltas = true;
                            self.emitted_text.push_str(td);
                            emit(SubEvent::Text(td.to_string()));
                        }
                    }
                    "tool" => {
                        let idx = su.get("step_index").and_then(Value::as_u64).unwrap_or(0);
                        let id = format!("agy-step-{idx}");
                        let name = su
                            .get("tool_name")
                            .or_else(|| su.pointer("/tool_info/name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let params = su.pointer("/tool_info/parameters").unwrap_or(&Value::Null);
                        if self.seen_tools.insert(id.clone()) {
                            let (summary, detail, access) = summarize_cli_tool(name, params);
                            self.note_edit(&access, detail.as_deref());
                            if self.bridge_active && is_bridged_wrapper_call(name, detail.as_deref()) {
                                self.suppressed_tools.insert(id.clone());
                            } else {
                                emit(SubEvent::ToolStarted { id: id.clone(), summary, detail, access });
                            }
                        }
                        if (state == "DONE" || state == "ERROR") && self.finished_tools.insert(id.clone()) {
                            if !self.suppressed_tools.contains(&id) {
                                let ok = state == "DONE";
                                let out = if ok {
                                    extract_tool_result_text(su.pointer("/tool_info/output").or_else(|| su.pointer("/tool_info/result")))
                                } else {
                                    extract_tool_result_text(su.pointer("/tool_info/error/message").or_else(|| su.pointer("/tool_info/error")))
                                };
                                emit(SubEvent::ToolFinished { id, ok, output: out });
                            }
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                self.terminal = self.kind == SubKind::Antigravity;
                let res = v.get("result").unwrap_or(&Value::Null);
                if let Some(cid) = res.get("conversation_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.note_session_id(cid, emit);
                }
                let st = res.get("status").and_then(Value::as_str).unwrap_or("SUCCESS");
                if st.eq_ignore_ascii_case("ERROR") || st.eq_ignore_ascii_case("FAILED") {
                    self.is_error = true;
                    if let Some(err) = res.get("error").and_then(Value::as_str) {
                        self.error_message = err.to_string();
                    }
                }
                if let Some(r) = res.get("response").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.result_text = r.to_string();
                }
                if let Some(denials) = res.get("denied_actions").and_then(Value::as_array) {
                    self.permission_denials = denials.len();
                }
                if let Some(u) = res.get("usage") {
                    self.usage.input_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.output_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.cached_tokens = u.get("cache_read_tokens").and_then(Value::as_u64).unwrap_or(0);
                }
            }
            _ => {}
        }
    }

    fn feed_kimi_event<F: FnMut(SubEvent)>(&mut self, role: &str, v: &Value, emit: &mut F) {
        match role {
            "assistant" => {
                if let Some(s) = v.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.saw_stream_deltas = true;
                    self.emitted_text.push_str(s);
                    emit(SubEvent::Text(s.to_string()));
                } else if let Some(blocks) = v.get("content").and_then(Value::as_array) {
                    for b in blocks {
                        let bty = b.get("type").and_then(Value::as_str).unwrap_or("");
                        match bty {
                            "think" | "thinking" => {
                                if let Some(t) = b.get("think").or_else(|| b.get("thinking")).or_else(|| b.get("text")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    emit(SubEvent::Reasoning(t.to_string()));
                                }
                            }
                            "text" => {
                                if let Some(t) = b.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    self.saw_stream_deltas = true;
                                    self.emitted_text.push_str(t);
                                    emit(SubEvent::Text(t.to_string()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(tcs) = v.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                            let name = tc.pointer("/function/name").or_else(|| tc.get("name")).and_then(Value::as_str).unwrap_or("tool");
                            let raw_args = tc.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
                            let input: Value = serde_json::from_str(raw_args).unwrap_or(Value::Null);
                            let (summary, detail, access) = summarize_cli_tool(name, &input);
                            self.note_edit(&access, detail.as_deref());
                            if self.bridge_active && is_bridged_wrapper_call(name, detail.as_deref()) {
                                self.suppressed_tools.insert(id);
                            } else {
                                emit(SubEvent::ToolStarted { id, summary, detail, access });
                            }
                        }
                    }
                }
            }
            "tool" => {
                let id = v.get("tool_call_id").or_else(|| v.get("id")).and_then(Value::as_str).unwrap_or("").to_string();
                if !id.is_empty() && self.finished_tools.insert(id.clone()) {
                    if !self.suppressed_tools.contains(&id) {
                        let is_err = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        let output = extract_tool_result_text(v.get("content"));
                        emit(SubEvent::ToolFinished { id, ok: !is_err, output });
                    }
                }
            }
            "meta" => {
                if let Some(sid) = v.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.note_session_id(sid, emit);
                }
            }
            _ => {}
        }
    }

    fn feed_codex_item<F: FnMut(SubEvent)>(&mut self, ev_type: &str, item: &Value, emit: &mut F) {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        match item_type {
            "agent_message" if ev_type == "item.completed" => {
                if let Some(t) = item.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.saw_stream_deltas = true;
                    self.emitted_text.push_str(t);
                    emit(SubEvent::Text(t.to_string()));
                }
            }
            "reasoning" if ev_type == "item.completed" => {
                if let Some(t) = item.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    emit(SubEvent::Reasoning(t.to_string()));
                }
            }
            "command_execution" => {
                let cmd = item.get("command").and_then(Value::as_str).unwrap_or("shell");
                if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                    emit(SubEvent::ToolStarted {
                        id: id.clone(),
                        summary: format!("Shell {}", tools::clip(cmd, 72)),
                        detail: Some(tools::clip(cmd, 160)),
                        access: Access::Shell,
                    });
                }
                if ev_type == "item.completed" && !id.is_empty() && self.finished_tools.insert(id.clone()) {
                    let ok = item.get("exit_code").and_then(Value::as_i64).unwrap_or(0) == 0;
                    let out = extract_tool_result_text(item.get("aggregated_output").or_else(|| item.get("output")));
                    emit(SubEvent::ToolFinished { id, ok, output: out });
                }
            }
            "file_change" => {
                self.saw_file_edit = true;
                if let Some(changes) = item.get("changes").and_then(Value::as_array) {
                    for ch in changes {
                        if let Some(p) = ch.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            if !self.edited_paths.iter().any(|x| x == p) {
                                self.edited_paths.push(p.to_string());
                            }
                        }
                    }
                }
                let first_path = item
                    .pointer("/changes/0/path")
                    .and_then(Value::as_str)
                    .unwrap_or("files");
                if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                    emit(SubEvent::ToolStarted {
                        id: id.clone(),
                        summary: format!("Edit {}", tools::clip(first_path, 72)),
                        detail: Some(first_path.to_string()),
                        access: Access::Write { inside_project: true },
                    });
                }
                if ev_type == "item.completed" && !id.is_empty() && self.finished_tools.insert(id.clone()) {
                    let ok = item.get("status").and_then(Value::as_str) != Some("failed");
                    emit(SubEvent::ToolFinished { id, ok, output: "Updated files".to_string() });
                }
            }
            "mcp_tool_call" => {
                let server = item.get("server").and_then(Value::as_str).unwrap_or("");
                if self.bridge_active && server == "lscode" {
                    // Parent Engine::run_tool already emitted rich native LS Code tool cards.
                    return;
                }
                let name = item.get("tool").and_then(Value::as_str).unwrap_or("mcp");
                if !id.is_empty() && self.seen_tools.insert(id.clone()) {
                    emit(SubEvent::ToolStarted { id: id.clone(), summary: format!("MCP {name}"), detail: None, access: Access::Mcp });
                }
                if ev_type == "item.completed" && !id.is_empty() && self.finished_tools.insert(id.clone()) {
                    let ok = item.get("status").and_then(Value::as_str) != Some("failed");
                    let out = extract_tool_result_text(item.get("result").or_else(|| item.get("error")));
                    emit(SubEvent::ToolFinished { id, ok, output: out });
                }
            }
            _ => {}
        }
    }
}

fn summarize_cli_tool(name: &str, input: &Value) -> (String, Option<String>, Access) {
    let low = name.to_ascii_lowercase();
    let pick_str = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = input.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
        None
    };

    let access = if low.starts_with("mcp__") || low == "call_mcp_tool" {
        Access::Mcp
    } else if matches!(
        low.as_str(),
        "edit" | "write" | "multiedit" | "notebookedit" | "write_file" | "write_to_file" | "replace" | "replace_file_content" | "multi_replace_file_content" | "edit_file"
    ) {
        Access::Write { inside_project: true }
    } else if matches!(low.as_str(), "bash" | "powershell" | "run_shell_command" | "run_command" | "shell") {
        Access::Shell
    } else if matches!(low.as_str(), "websearch" | "webfetch" | "google_web_search" | "web_fetch" | "search_web" | "read_url_content") {
        Access::Web
    } else {
        Access::Read
    };

    let detail = match access {
        Access::Shell => pick_str(&["command", "CommandLine", "cmd", "script"]),
        Access::Write { .. } | Access::Read => pick_str(&["file_path", "TargetFile", "AbsolutePath", "Path", "path", "pattern", "Query", "query", "glob", "DirectoryPath", "directory"]),
        Access::Web => pick_str(&["query", "Query", "url", "Url"]),
        _ => pick_str(&["description", "prompt", "query", "path", "ToolName"]),
    }
    .map(|d| tools::clip(&d, 160));

    let label = if let Some(rest) = name.strip_prefix("mcp__") {
        format!("MCP {}", rest.replace("__", " · "))
    } else {
        name.to_string()
    };

    let summary = match &detail {
        Some(d) => format!("{label} {}", tools::clip(d, 72)),
        None => label,
    };
    (summary, detail, access)
}

fn extract_tool_result_text(v: Option<&Value>) -> String {
    let Some(val) = v else { return String::new() };
    let raw = match val {
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str).or_else(|| item.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    };
    tools::brief_result(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_auth_status_json() {
        let raw = r#"{"loggedIn":true,"authMethod":"claude.ai","email":"dev@example.com","subscriptionType":"max","planTier":"max_20x"}"#;
        let info = parse_claude_auth_status(raw).expect("should parse");
        assert!(info.logged_in);
        assert_eq!(info.auth_method, "claude.ai");
        assert_eq!(info.email, "dev@example.com");
        assert_eq!(info.plan_label, "Max 20x");
    }

    #[test]
    fn dynamically_collapses_agy_models_and_efforts() {
        let raw = "Fetching available models...\n\
            gemini-4-neon-low\tGemini 4 Neon (Low)\n\
            gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
            gemini-4-neon-high\tGemini 4 Neon (High)\n\
            gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
            gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
            claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
            claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";
        let list = parse_agy_models(raw, &CliCaps::default());
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "sub:agy/gemini-4-neon");
        assert_eq!(list[0].name, "Gemini 4 Neon");
        assert_eq!(list[0].efforts, vec!["low", "medium", "high", "xhigh"]);
        assert!(list[0].video && list[0].audio && list[0].vision);
        assert_eq!(resolve_cli_model(&list[0], Some("xhigh")), "gemini-4-neon-xhigh");

        assert_eq!(list[1].id, "sub:agy/claude-opus-5-5");
        assert_eq!(list[1].efforts, vec!["low", "high"]);
        assert!(!list[1].video);

        assert_eq!(list[2].id, "sub:agy/gemini-pro-orchestrator-neon");
        assert_eq!(list[2].name, "Orchestrator (Neon)");
    }

    #[test]
    fn parses_agy_usage_and_stream_json() {
        let usage_raw = "Gemini Models\tWeekly Limit Remaining\t82%\t2026-12-13\nGemini Models\tFive Hour Limit Remaining\t98%\t2026-12-11\n";
        assert_eq!(parse_agy_usage(usage_raw), "Gemini wk 82% · Gemini 5h 98%");

        let mut p = StreamParser::new(SubKind::Antigravity, 1_000_000, false);
        let mut evs = Vec::new();
        p.feed_line(r#"{"event":"init","conversation_id":"agy-conv-1"}"#, |e| evs.push(e));
        p.feed_line(r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hi "}}"#, |e| evs.push(e));
        p.feed_line(r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"}}}}"#, |e| evs.push(e));
        p.feed_line(r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"output":"ok"}}}"#, |e| evs.push(e));
        p.feed_line(r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"there"}}"#, |e| evs.push(e));
        p.feed_line(r#"{"event":"result","result":{"conversation_id":"agy-conv-1","status":"SUCCESS","response":"Hi there","usage":{"input_tokens":1200,"output_tokens":40,"cache_read_tokens":200},"denied_actions":[{"action":"command"}]}}"#, |e| evs.push(e));

        assert_eq!(p.session_id.as_deref(), Some("agy-conv-1"));
        assert_eq!(p.emitted_text, "Hi there");
        assert_eq!(p.usage.input_tokens, 1200);
        assert_eq!(p.usage.output_tokens, 40);
        assert_eq!(p.permission_denials, 1);
        assert!(evs.iter().any(|e| matches!(e, SubEvent::ToolStarted { access: Access::Shell, .. })));
        assert!(evs.iter().any(|e| matches!(e, SubEvent::ToolFinished { ok: true, .. })));
    }

    #[test]
    fn parses_kimi_providers_video_capabilities_and_stream_json() {
        let json_raw = r#"{
            "providers": { "managed:kimi-code": { "type": "kimi", "source": "oauth" } },
            "models": {
                "kimi-code/kimi-for-coding": {
                    "provider": "managed:kimi-code",
                    "model": "kimi-for-coding",
                    "maxContextSize": 1048576,
                    "capabilities": ["thinking", "image_in", "video_in", "tool_use"],
                    "displayName": "K2.8 Preview",
                    "supportEfforts": ["low", "high", "max"],
                    "defaultEffort": "max"
                }
            }
        }"#;
        let (oauth, any, models) = parse_kimi_providers_json(json_raw);
        assert!(oauth && any);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, "K2.8 Preview");
        assert_eq!(models[0].context_length, 1_048_576);
        assert!(models[0].video && models[0].vision && models[0].reasoning);
        assert_eq!(models[0].efforts, vec!["low", "high", "max"]);

        let mut p = StreamParser::new(SubKind::Kimi, 1_048_576, false);
        let mut evs = Vec::new();
        p.feed_line(r#"{"role":"assistant","content":"OK"}"#, |e| evs.push(e));
        p.feed_line(r#"{"role":"meta","type":"session.resume_hint","session_id":"session_abc"}"#, |e| evs.push(e));
        assert_eq!(p.emitted_text, "OK");
        assert_eq!(p.session_id.as_deref(), Some("session_abc"));
    }

    #[test]
    fn parses_codex_and_claude_and_gemini_streams() {
        let mut codex = StreamParser::new(SubKind::Codex, 256_000, false);
        let mut cevs = Vec::new();
        codex.feed_line(r#"{"type":"thread.started","thread_id":"th_9"}"#, |e| cevs.push(e));
        codex.feed_line(r#"{"type":"item.started","item":{"id":"c1","type":"command_execution","command":"cargo test"}}"#, |e| cevs.push(e));
        codex.feed_line(r#"{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"cargo test","exit_code":0,"aggregated_output":"ok"}}"#, |e| cevs.push(e));
        codex.feed_line(r#"{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"All passing."}}"#, |e| cevs.push(e));
        codex.feed_line(r#"{"type":"turn.completed","usage":{"input_tokens":800,"cached_input_tokens":300,"output_tokens":25}}"#, |e| cevs.push(e));
        assert_eq!(codex.session_id.as_deref(), Some("th_9"));
        assert_eq!(codex.emitted_text, "All passing.");
        assert_eq!(codex.usage.input_tokens, 800);
        assert_eq!(codex.usage.cached_tokens, 300);
        assert!(cevs.iter().any(|e| matches!(e, SubEvent::ToolFinished { ok: true, .. })));

        let caps = parse_cli_help("  --effort  Reasoning effort (none|low|medium|high|xhigh|max)\n  --output-format stream-json\n  --resume");
        assert!(caps.supports_effort && caps.supports_stream_json && caps.supports_resume);
        assert_eq!(caps.effort_choices, vec!["none", "low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn parses_claude_and_gemini_stream_events() {
        let mut p = StreamParser::new(SubKind::Claude, 200_000, false);
        let mut evs = Vec::new();
        p.feed_line(r#"{"type":"system","subtype":"init","session_id":"sess-123"}"#, |e| evs.push(e));
        p.feed_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"Checking..."}}}"#, |e| evs.push(e));
        p.feed_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Done!"}}}"#, |e| evs.push(e));
        p.feed_line(r#"{"type":"result","session_id":"sess-123","result":"Done!","is_error":false,"usage":{"input_tokens":10,"cache_read_input_tokens":1000,"cache_creation_input_tokens":200,"output_tokens":50},"modelUsage":{"claude-sonnet":{"contextWindow":1000000}}}"#, |e| evs.push(e));
        assert_eq!(p.emitted_text, "Done!");
        assert_eq!(p.context_window, 1_000_000);

        let mut g = StreamParser::new(SubKind::Gemini, 1_000_000, false);
        let mut gevs = Vec::new();
        g.feed_line(r#"{"type":"init","session_id":"gem-99"}"#, |e| gevs.push(e));
        g.feed_line(r#"{"type":"message","role":"assistant","content":"Tests pass.","delta":true}"#, |e| gevs.push(e));
        g.feed_line(r#"{"type":"result","status":"success","stats":{"input_tokens":500,"output_tokens":20,"cached":100}}"#, |e| gevs.push(e));
        assert_eq!(g.session_id.as_deref(), Some("gem-99"));
        assert_eq!(g.emitted_text, "Tests pass.");
    }

    #[test]
    fn permission_mode_and_auto_connect_logic() {
        assert_eq!(permission_args(SubKind::Claude, PermissionMode::AutoEdit), vec!["--permission-mode", "acceptEdits"]);
        assert_eq!(permission_args(SubKind::Antigravity, PermissionMode::AutoEdit), vec!["--mode", "accept-edits"]);
        assert_eq!(permission_args(SubKind::Antigravity, PermissionMode::Full), vec!["--mode", "auto", "--dangerously-skip-permissions"]);
        assert_eq!(permission_args(SubKind::Kimi, PermissionMode::Plan), Vec::<String>::new());
        assert_eq!(permission_args(SubKind::Kimi, PermissionMode::AutoEdit), Vec::<String>::new());
        assert_eq!(permission_args(SubKind::Kimi, PermissionMode::Full), Vec::<String>::new());
        assert_eq!(permission_args(SubKind::Codex, PermissionMode::AutoEdit), vec!["--full-auto"]);

        let mut sub = placeholder_sub(SubKind::Antigravity, &SubConfig::default());
        sub.desktop_detected = true;
        apply_config_state(&mut sub, SubKind::Antigravity, &SubConfig::default());
        assert_eq!(sub.status, "desktop_only");
        assert!(!sub.enabled);

        sub.installed = true;
        sub.signed_in = true;
        apply_config_state(&mut sub, SubKind::Antigravity, &SubConfig::default());
        assert_eq!(sub.status, "connected");
        assert!(sub.enabled && sub.auto_connected);
    }

    #[test]
    fn windows_probe_quoting_and_isolation_rules() {
        assert_eq!(quote_windows_arg("--version"), "--version");
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("hello world"), "\"hello world\"");
        assert_eq!(quote_windows_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_windows_arg(r"C:\Program Files\"), r#""C:\Program Files\\""#);
        assert_eq!(quote_windows_arg(r#"foo\"bar"#), r#""foo\\\"bar""#);

        assert!(!should_isolate_probe_exe(Path::new(r"C:\npm\opencode.cmd"), 50_000_000));
        assert!(!should_isolate_probe_exe(Path::new(r"C:\scoop\shims\claude.exe"), 80_000));
        assert!(should_isolate_probe_exe(Path::new(r"C:\Users\u\.local\bin\claude.exe"), 250_000_000));
        assert!(should_isolate_probe_exe(Path::new(r"C:\Users\u\AppData\Local\agy\bin\agy.exe"), 5_000_000));
    }

    #[cfg(windows)]
    #[test]
    fn isolated_probe_captures_stdout_with_job_object() {
        let whoami = Path::new(r"C:\Windows\System32\whoami.exe");
        if whoami.is_file() {
            let (out, _err) = isolated_probe::run(whoami, &[], Duration::from_secs(5)).expect("isolated whoami runs");
            let text = String::from_utf8_lossy(&out);
            assert!(!text.trim().is_empty(), "expected non-empty whoami output");
        }
    }

    #[test]
    fn agy_binary_detection_and_stamp_refresh() {
        assert!(is_agy_binary(Path::new(r"C:\Users\u\AppData\Local\agy\bin\agy.exe")));
        assert!(is_agy_binary(Path::new(r"C:\bin\AGY.EXE")));
        assert!(is_agy_binary(Path::new("/usr/local/bin/agy")));
        assert!(!is_agy_binary(Path::new(r"C:\Users\u\.local\bin\claude.exe")));
        assert!(!is_agy_binary(Path::new(r"C:\bin\strategy.exe")));
        assert!(!is_agy_binary(Path::new(r"C:\npm\opencode.cmd")));

        let tmp = std::env::temp_dir().join(format!("lscode-agy-stamp-test-{}", uuid::Uuid::new_v4().simple()));
        let stamp = tmp.join(".gemini").join("antigravity-cli").join("last_check.timestamp");

        // 1. Creates missing stamp with fresh mtime.
        refresh_agy_update_stamp_in(&tmp);
        assert!(stamp.is_file(), "stamp file should be created");
        let age = std::fs::metadata(&stamp).unwrap().modified().unwrap().elapsed().unwrap_or_default();
        assert!(age < Duration::from_secs(10), "newly created stamp should be fresh: {age:?}");

        // 2. Refreshes stale mtime without truncating existing bytes.
        std::fs::write(&stamp, b"keep-me").unwrap();
        let stale = std::time::SystemTime::now() - Duration::from_secs(7200);
        std::fs::OpenOptions::new().write(true).open(&stamp).unwrap().set_modified(stale).unwrap();
        refresh_agy_update_stamp_in(&tmp);
        assert_eq!(std::fs::read(&stamp).unwrap(), b"keep-me", "existing stamp contents must be preserved");
        let refreshed_age = std::fs::metadata(&stamp).unwrap().modified().unwrap().elapsed().unwrap_or_default();
        assert!(refreshed_age < Duration::from_secs(10), "stale stamp mtime should be refreshed: {refreshed_age:?}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_codex_models_cache_and_dynamic_exec_flags() {
        let raw = r#"{
            "models": [
                {
                    "slug": "gpt-6.2-sol",
                    "display_name": "GPT-6.2-Sol",
                    "description": "Long-context coding model",
                    "visibility": "list",
                    "priority": 2,
                    "context_window": 500000,
                    "default_reasoning_level": "low",
                    "supported_reasoning_levels": [
                        {"effort": "low"}, {"effort": "medium"}, {"effort": "high"}, {"effort": "ultra"}
                    ],
                    "input_modalities": ["text", "image"]
                },
                {
                    "slug": "gpt-hidden",
                    "display_name": "Hidden Internal",
                    "visibility": "hide",
                    "priority": 0,
                    "context_window": 128000
                },
                {
                    "slug": "gpt-6.3-astra",
                    "display_name": "GPT-6.3-Astra",
                    "visibility": "list",
                    "priority": 1,
                    "context_window": 272000,
                    "default_reasoning_level": "medium",
                    "supported_reasoning_levels": [
                        {"effort": "low"}, {"effort": "medium"}, {"effort": "high"}, {"effort": "xhigh"}, {"effort": "ultra"}, {"effort": "persistent"}
                    ],
                    "input_modalities": ["text", "image", "audio"]
                }
            ]
        }"#;
        let models = parse_codex_models_cache(raw, None);
        assert_eq!(models.len(), 2, "hidden models should be skipped when not configured");
        assert_eq!(models[0].id, "sub:codex/gpt-6.3-astra");
        assert_eq!(models[0].context_length, 272_000);
        assert!(models[0].vision && models[0].audio && !models[0].video);
        assert_eq!(models[0].efforts, vec!["low", "medium", "high", "xhigh", "ultra", "persistent"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("medium"));
        assert_eq!(models[1].id, "sub:codex/gpt-6.2-sol");
        assert_eq!(models[1].context_length, 500_000);

        // Explicitly configured hidden model is preserved.
        let with_cfg = parse_codex_models_cache(raw, Some("gpt-hidden"));
        assert_eq!(with_cfg.len(), 3);
        assert_eq!(with_cfg[0].id, "sub:codex/gpt-hidden");

        // Dynamic `codex exec --help` capability detection adapts AutoEdit cleanly across Codex CLI versions.
        let caps_new = parse_cli_help("  --approve-for-me\n  --skip-git-repo-check\n  --ephemeral\n  --json");
        let (args_new, send_stdin) = build_turn_invocation(
            SubKind::Codex,
            &models[0],
            &caps_new,
            "hi",
            PermissionMode::AutoEdit,
            Some("ultra"),
            None,
            false,
        );
        assert!(send_stdin);
        assert!(args_new.contains(&"--approve-for-me".to_string()));
        assert!(!args_new.contains(&"--full-auto".to_string()));
        assert!(args_new.contains(&"--skip-git-repo-check".to_string()));
        assert!(args_new.contains(&"model_reasoning_effort=\"ultra\"".to_string()));

        let caps_old = parse_cli_help("  --full-auto\n  --json");
        let (args_old, _) = build_turn_invocation(
            SubKind::Codex,
            &models[0],
            &caps_old,
            "hi",
            PermissionMode::AutoEdit,
            None,
            None,
            false,
        );
        assert!(args_old.contains(&"--full-auto".to_string()));
        assert!(!args_old.contains(&"--approve-for-me".to_string()));
    }

    #[test]
    fn collab_native_effort_levels_follow_the_installed_command_capabilities() {
        let mut caps = CliCaps::default();
        for kind in [SubKind::OpenCode, SubKind::Kimi, SubKind::Gemini] {
            assert!(!accepts_effort(kind, &caps, "high"));
        }
        caps.supports_variant = true;
        assert!(accepts_effort(SubKind::OpenCode, &caps, "high"));
        assert!(!accepts_effort(SubKind::Kimi, &caps, "high"));
        caps.supports_effort = true;
        assert!(accepts_effort(SubKind::Kimi, &caps, "high"));
        assert!(accepts_effort(SubKind::Gemini, &caps, "high"));
        assert!(!accepts_effort(SubKind::Claude, &caps, "unknown"));
    }

    #[test]
    fn bridged_invocations_and_stream_dedup_work_across_all_subscription_clis() {
        let model = DiscoveredModel {
            id: "sub:claude/sonnet".into(),
            cli_model: "sonnet".into(),
            name: "Sonnet".into(),
            description: String::new(),
            context_length: 200_000,
            max_output_tokens: 64_000,
            vision: true,
            video: false,
            audio: false,
            reasoning: true,
            efforts: vec!["low".into(), "high".into()],
            default_effort: None,
            effort_models: BTreeMap::new(),
            custom: false,
        };
        let bridge = crate::sub_bridge::BridgeEnv {
            url: "http://127.0.0.1:45123".into(),
            token: "secret-bridge-token".into(),
            lscode_bin: r"C:\bin\lscode.exe".into(),
            full_harness: true,
            tool_names: vec!["server_exec".into(), "db_query".into(), "remember".into()],
            system_context: "You are inside LS Code.".into(),
        };
        let mcp_path = Path::new(r"C:\tmp\lscode-mcp.json");

        // 1. Claude Code full-harness mode disables Claude's built-in tools and binds strictly to LS Code MCP.
        let (c_args, c_stdin) = build_turn_invocation_with_bridge(
            SubKind::Claude,
            &model,
            &CliCaps::default(),
            "check prod",
            PermissionMode::Ask,
            Some("high"),
            None,
            false,
            Some(&bridge),
            Some(mcp_path),
        );
        assert!(c_stdin);
        assert!(c_args.windows(2).any(|w| w[0] == "--tools" && w[1].is_empty()), "{c_args:?}");
        assert!(c_args.contains(&"--strict-mcp-config".to_string()), "{c_args:?}");
        assert!(c_args.windows(2).any(|w| w[0] == "--allowedTools" && w[1] == "mcp__lscode__*"), "{c_args:?}");
        assert!(c_args.windows(2).any(|w| w[0] == "--permission-mode" && w[1] == "bypassPermissions"), "{c_args:?}");
        assert!(c_args.windows(2).any(|w| w[0] == "--system-prompt" && w[1].contains("LS Code")), "{c_args:?}");

        // 2. Codex injects `mcp_servers.lscode`, per-tool `approval_mode="approve"`, `notify=[]`, and `approvals_reviewer`.
        let (x_args, x_stdin) = build_turn_invocation_with_bridge(
            SubKind::Codex,
            &model,
            &parse_cli_help("  --skip-git-repo-check\n  --approve-for-me"),
            "check prod",
            PermissionMode::AutoEdit,
            None,
            None,
            false,
            Some(&bridge),
            None,
        );
        assert!(x_stdin);
        assert!(x_args.iter().any(|a| a.starts_with("mcp_servers.lscode.command=")), "{x_args:?}");
        assert!(x_args.iter().any(|a| a == r#"mcp_servers.lscode.tools.server_exec.approval_mode="approve""#), "{x_args:?}");
        assert!(x_args.iter().any(|a| a == "notify=[]"), "{x_args:?}");
        assert!(x_args.iter().any(|a| a == r#"approvals_reviewer="auto_review""#), "{x_args:?}");

        // 3. OpenCode passes `--auto` in Full mode when supported by CLI help.
        let (o_args, o_stdin) = build_turn_invocation_with_bridge(
            SubKind::OpenCode,
            &model,
            &parse_cli_help("      --auto  auto-approve"),
            "check prod",
            PermissionMode::Full,
            None,
            None,
            false,
            Some(&bridge),
            None,
        );
        assert!(!o_stdin);
        assert!(o_args.contains(&"--auto".to_string()), "{o_args:?}");

        // 4. StreamParser suppresses duplicate wrapper cards for bridged `lscode` tools while tracking file edits!
        let mut p_codex = StreamParser::new(SubKind::Codex, 256_000, true);
        let mut evs = Vec::new();
        p_codex.feed_line(
            r#"{"type":"item.started","item":{"id":"i1","type":"mcp_tool_call","server":"lscode","tool":"server_exec"}}"#,
            |e| evs.push(e),
        );
        p_codex.feed_line(
            r#"{"type":"item.completed","item":{"id":"i2","type":"file_change","status":"completed","changes":[{"path":"src/main.rs"}]}}"#,
            |e| evs.push(e),
        );
        assert!(p_codex.saw_file_edit);
        assert_eq!(p_codex.edited_paths, vec!["src/main.rs".to_string()]);
        // Only the file_change card should have been emitted, NOT the duplicate `lscode` MCP card.
        assert!(!evs.iter().any(|e| matches!(e, SubEvent::ToolStarted { summary, .. } if summary.contains("server_exec"))));
    }

    #[test]
    fn parses_claude_model_catalog_and_wrapped_help_flags() {
        let help = "\
  --allow-dangerously-skip-permissions  Enable bypassing all permission checks
  --bare                                Explicitly provide context via:
                                        --system-prompt[-file]
  --effort <level>                      Effort level for the current session
                                        (low, medium, high, xhigh, max)
  --model <model>                       Model for the current session. Use an
                                        alias for the latest model (e.g.
                                        'fable', 'opus', or 'sonnet') or a
                                        model's full name.
  --output-format <format>              (choices: \"text\", \"json\", \"stream-json\")
";
        let caps = parse_cli_help(help);
        assert!(caps.supports_effort);
        assert!(caps.supports_system_prompt_file);
        assert!(caps.supports_allow_bypass);
        assert_eq!(caps.effort_choices, vec!["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(caps.model_aliases, vec!["fable", "opus", "sonnet"]);
        assert!(accepts_effort(SubKind::Claude, &caps, "xhigh"));
        assert!(!accepts_effort(SubKind::Claude, &caps, "ultra"));

        let catalog_raw = r#"{
            "version": 2,
            "fetchedAt": 1797548689814,
            "catalog": {
                "surface": "cc",
                "config": {
                    "models": [
                        {
                            "id": "claude-opus-5-5",
                            "name": "Opus 5.5",
                            "short_name": "Opus",
                            "description": "For complex work",
                            "section": "main",
                            "runtime": {
                                "max_input_tokens": 1000000,
                                "max_output_tokens": 128000,
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "medium",
                                "family": "opus",
                                "capabilities": ["mm_images"]
                            }
                        },
                        {
                            "id": "claude-fable-5-2",
                            "name": "Fable 5.2",
                            "short_name": "Fable",
                            "description": "For your toughest challenges",
                            "section": "main",
                            "runtime": {
                                "max_input_tokens": 1000000,
                                "max_output_tokens": 128000,
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "medium",
                                "family": "fable",
                                "capabilities": ["mm_images"]
                            }
                        },
                        {
                            "id": "claude-fable-5-1",
                            "name": "Fable 5.1",
                            "section": "overflow",
                            "runtime": {
                                "max_input_tokens": 1000000,
                                "max_output_tokens": 128000,
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "high",
                                "family": "fable"
                            }
                        },
                        {
                            "id": "claude-old-deprecated",
                            "name": "Old",
                            "section": "deprecated",
                            "disabled": true
                        }
                    ]
                }
            }
        }"#;
        let parsed = parse_claude_catalog_json(catalog_raw, &caps);
        assert_eq!(parsed.len(), 3, "disabled/deprecated model must be skipped");
        let list = build_claude_models_list(&caps, &[], parsed);
        let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids[0], "sub:claude/default");
        assert!(ids.contains(&"sub:claude/claude-fable-5-2"), "{ids:?}");
        assert!(ids.contains(&"sub:claude/claude-opus-5-5"), "{ids:?}");
        assert!(ids.contains(&"sub:claude/fable"), "{ids:?}");
        assert!(ids.contains(&"sub:claude/opus"), "{ids:?}");
        assert!(ids.contains(&"sub:claude/claude-fable-5-1"), "{ids:?}");
        assert!(!ids.contains(&"sub:claude/claude-old-deprecated"), "{ids:?}");
        let fable = list.iter().find(|m| m.id == "sub:claude/claude-fable-5-2").unwrap();
        assert_eq!(fable.name, "Claude Fable 5.2");
        assert_eq!(fable.context_length, 1_000_000);
        assert_eq!(fable.max_output_tokens, 128_000);
        assert!(fable.efforts.contains(&"xhigh".to_string()));
        let fable_alias = list.iter().find(|m| m.id == "sub:claude/fable").unwrap();
        assert_eq!(fable_alias.context_length, 1_000_000);
        assert!(fable_alias.description.contains("Claude Fable 5.2"));

        // Verify `--effort xhigh` and `--allow-dangerously-skip-permissions` are emitted in full-harness mode.
        let bridge = crate::sub_bridge::BridgeEnv {
            url: "http://127.0.0.1:45123".into(),
            token: "tok".into(),
            lscode_bin: r"C:\bin\lscode.exe".into(),
            full_harness: true,
            tool_names: vec!["shell".into()],
            system_context: "LS Code".into(),
        };
        let (args, _) = build_turn_invocation_with_bridge(
            SubKind::Claude,
            fable,
            &caps,
            "hi",
            PermissionMode::Ask,
            Some("xhigh"),
            None,
            false,
            Some(&bridge),
            Some(Path::new(r"C:\tmp\mcp.json")),
        );
        assert!(args.windows(2).any(|w| w[0] == "--effort" && w[1] == "xhigh"), "{args:?}");
        assert!(args.windows(2).any(|w| w[0] == "--permission-mode" && w[1] == "bypassPermissions"), "{args:?}");
        assert!(args.contains(&"--allow-dangerously-skip-permissions".to_string()), "{args:?}");

        // Fallback when no catalog exists still picks up `fable` alias from `--help`.
        let fallback = build_claude_models_list(&caps, &[], Vec::new());
        assert!(fallback.iter().any(|m| m.id == "sub:claude/fable"), "{fallback:?}");
    }

    #[test]
    fn stream_parser_emits_live_session_id_for_mid_turn_steer_resume() {
        let mut codex = StreamParser::new(SubKind::Codex, 272_000, true);
        let mut evs = Vec::new();
        codex.feed_line(r#"{"type":"thread.started","thread_id":"thr_live_123"}"#, |e| evs.push(e));
        assert!(evs.iter().any(|e| matches!(e, SubEvent::SessionId(s) if s == "thr_live_123")), "{evs:?}");
        // Duplicate thread_id does not re-emit noise.
        codex.feed_line(r#"{"type":"thread.started","thread_id":"thr_live_123"}"#, |e| evs.push(e));
        assert_eq!(evs.iter().filter(|e| matches!(e, SubEvent::SessionId(_))).count(), 1);

        let mut agy = StreamParser::new(SubKind::Antigravity, 1_000_000, true);
        let mut aevs = Vec::new();
        agy.feed_line(r#"{"event":"step_update","step_update":{"conversation_id":"conv_99","step_type":"agent_response","text_delta":"hi"}}"#, |e| aevs.push(e));
        assert!(aevs.iter().any(|e| matches!(e, SubEvent::SessionId(s) if s == "conv_99")), "{aevs:?}");
    }

    #[test]
    fn parses_unix_npmrc_and_shell_rc_paths_past_ubuntu_zorin_guard() {
        let home = Path::new("/home/alice");
        assert_eq!(
            parse_npmrc_prefix("# comment\nprefix = ~/.npm-global\n", home),
            Some(PathBuf::from("/home/alice/.npm-global"))
        );
        assert_eq!(
            parse_npmrc_prefix("registry=https://registry.npmjs.org/\nprefix=\"$HOME/.npm-packages\"\n", home),
            Some(PathBuf::from("/home/alice/.npm-packages"))
        );

        // Realistic Ubuntu / Zorin OS ~/.bashrc with non-interactive early return + pnpm + bun + custom CLI dirs.
        let bashrc = r#"
case $- in
    *i*) ;;
      *) return;;
esac
export BUN_INSTALL="$HOME/.bun"
export PATH="$BUN_INSTALL/bin:$PATH"
# pnpm
export PNPM_HOME="/home/alice/.local/share/pnpm"
case ":$PATH:" in
  *":$PNPM_HOME:"*) ;;
  *) export PATH="$PNPM_HOME:$PATH" ;;
esac
[ -d "$HOME/custom-cli/bin" ] && export PATH="$HOME/custom-cli/bin:$PATH"
fish_add_path -g ~/.local/bin /opt/tools/bin
set -gx PATH /home/alice/fish-bin $PATH
"#;
        let dirs = parse_shell_rc_path_dirs(bashrc, home);
        assert!(dirs.contains(&PathBuf::from("/home/alice/.bun/bin")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/home/alice/.local/share/pnpm")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/home/alice/custom-cli/bin")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/home/alice/.local/bin")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/opt/tools/bin")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/home/alice/fish-bin")), "{dirs:?}");

        assert_eq!(
            extract_marker_payload("Welcome to Zorin!\n__LSCODE_PATH__/usr/bin:/home/alice/.local/bin__LSCODE_PATH__\n", "__LSCODE_PATH__"),
            Some("/usr/bin:/home/alice/.local/bin")
        );
    }

    #[test]
    fn collects_nvm_and_fnm_dirs_honoring_default_alias_and_numeric_semver() {
        let tmp = std::env::temp_dir().join(format!("lscode-nvm-test-{}", uuid::Uuid::new_v4().simple()));
        let v9 = tmp.join(".nvm/versions/node/v9.11.2/bin");
        let v20 = tmp.join(".nvm/versions/node/v20.18.0/bin");
        let v22_9 = tmp.join(".nvm/versions/node/v22.9.0/bin");
        let v22_14 = tmp.join(".nvm/versions/node/v22.14.0/bin");
        let fnm_22 = tmp.join(".local/share/fnm/node-versions/v22.12.0/installation/bin");
        for d in [&v9, &v20, &v22_9, &v22_14, &fnm_22] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::create_dir_all(tmp.join(".nvm/alias")).unwrap();
        // Default alias points to `20`, so v20.18.0 must rank FIRST, followed by v22.14.0 > v22.9.0 > v9.11.2.
        std::fs::write(tmp.join(".nvm/alias/default"), "20\n").unwrap();

        let dirs = collect_nvm_and_fnm_bin_dirs(&tmp, None, None);
        assert_eq!(dirs[0], v20, "default nvm alias must come first: {dirs:?}");
        assert_eq!(dirs[1], v22_14, "v22.14.0 must beat v22.9.0 numerically: {dirs:?}");
        assert_eq!(dirs[2], v22_9, "{dirs:?}");
        assert_eq!(dirs[3], v9, "v9.11.2 must rank last: {dirs:?}");
        assert!(dirs.contains(&fnm_22), "fnm version bin must be discovered: {dirs:?}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn unix_gui_bare_path_discovers_nvm_cli_and_runs_env_node_shebang() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("lscode-unix-sub-{}", uuid::Uuid::new_v4().simple()));
        let nvm_bin = tmp.join(".nvm/versions/node/v22.14.0/bin");
        let rc_bin = tmp.join("my-custom-tools/bin");
        let claude_ver_dir = tmp.join(".local/share/claude/versions");
        std::fs::create_dir_all(&nvm_bin).unwrap();
        std::fs::create_dir_all(&rc_bin).unwrap();
        std::fs::create_dir_all(&claude_ver_dir).unwrap();
        std::fs::create_dir_all(tmp.join(".nvm/alias")).unwrap();
        std::fs::write(tmp.join(".nvm/alias/default"), "22\n").unwrap();
        std::fs::write(
            tmp.join(".bashrc"),
            "case $- in\n  *i*) ;;\n    *) return;;\nesac\nexport PATH=\"$HOME/my-custom-tools/bin:$PATH\"\n",
        )
        .unwrap();

        // Fake `node` executable inside NVM bin, plus a `codex` CLI script that invokes `#!/usr/bin/env node`!
        let fake_node = nvm_bin.join("node");
        std::fs::write(&fake_node, "#!/bin/sh\necho \"codex-via-nvm-node-ok\"\n").unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fake_codex = nvm_bin.join("codex");
        std::fs::write(&fake_codex, "#!/usr/bin/env node\nconsole.log('hi');\n").unwrap();
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Non-executable stray file must NOT be matched as a runnable binary.
        let non_exec = rc_bin.join("claude");
        std::fs::write(&non_exec, "not executable readme").unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_runnable_binary(&non_exec));

        // Executable Claude native version binary IS matched.
        let claude_v2 = claude_ver_dir.join("2.1.50");
        std::fs::write(&claude_v2, "#!/bin/sh\necho 2.1.50\n").unwrap();
        std::fs::set_permissions(&claude_v2, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(collect_claude_native_versions(&tmp), vec![claude_v2]);

        // Simulate Zorin OS / GNOME GUI menu launch with bare PATH=/usr/bin:/bin (no nvm, no custom dirs).
        let bare = std::ffi::OsStr::new("/usr/bin:/bin");
        let extra_dirs = unix_extra_bin_dirs_for(Some(&tmp), false);
        assert!(extra_dirs.contains(&nvm_bin), "NVM bin dir must be found: {extra_dirs:?}");
        assert!(extra_dirs.contains(&rc_bin), "bashrc PATH dir must be found past non-interactive guard: {extra_dirs:?}");

        let enriched = enriched_unix_path_with(&[nvm_bin.as_path()], Some(bare), Some(&tmp), false).unwrap();
        let out = std::process::Command::new(&fake_codex)
            .env("PATH", &enriched)
            .output()
            .expect("codex script using #!/usr/bin/env node should execute under enriched GUI PATH");
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "codex-via-nvm-node-ok");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
