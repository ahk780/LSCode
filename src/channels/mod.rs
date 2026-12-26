//! Channels: connect LS Code to WhatsApp, Telegram, Discord, Slack, Matrix, Mattermost, Signal,
//! and outbound Webhooks (Microsoft Teams, Google Chat, Slack, Discord, ntfy, JSON).
//!
//! Everything runs locally inside LS Code's background service. Bot tokens, webhook URLs, and
//! WhatsApp multi-device sessions stay on this computer (tokens in the OS keychain, session keys
//! in `~/.lscode/whatsapp/auth`).
//!
//! Every two-way channel shares a strict policy engine:
//! - **Inbound Access Control**: Self-only, Pairing approval queue (with anti-spam cooldown),
//!   Allowlist, or Open DM policy; strict group allowlists with optional @mention gating;
//!   optional case-insensitive trigger prefix.
//! - **Outbound AI Contact Firewall**: Configure exact phone numbers, user IDs, channels, or
//!   webhooks that the AI is allowed to contact — with per-contact `Ask before sending` vs `Auto`,
//!   daily rate limits (`0 = unlimited`), quiet hours, and a rolling audit log.

pub mod discord;
pub mod gchat;
pub mod irc;
pub mod matrix;
pub mod mattermost;
pub mod media;
pub mod session_bridge;
pub mod signal;
pub mod slack;
pub mod teams;
pub mod telegram;
pub mod webhooks;
pub mod whatsapp;
pub mod zulip;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::Timelike;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify as TokioNotify};

use crate::daemon::Sessions;
use crate::settings::{PermissionMode, home_dir};

const KEYRING_SERVICE: &str = "lscode";
/// A pairing code is valid for 10 minutes.
pub const PAIR_SECS: u64 = 10 * 60;
/// Tasks shorter than this do not send a webhook notification unless they failed.
const NOTIFY_MIN_SECS: u64 = 30;
const MAX_LOG_ENTRIES: usize = 120;
const PAIR_NOTICE_COOLDOWN: Duration = Duration::from_secs(60);

fn default_true() -> bool {
    true
}

fn default_daily_limit() -> u32 {
    25
}

fn default_perm_mode() -> String {
    "ask".to_string()
}

fn default_contact_mode() -> String {
    "ask".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmPolicy {
    SelfOnly,
    #[default]
    Pairing,
    Allowlist,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupPolicy {
    #[default]
    Disabled,
    AllowlistMention,
    AllowlistAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundPolicy {
    Disabled,
    #[default]
    AskFirst,
    AllowlistAuto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedContact {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub note: String,
    /// Grants owner cockpit privileges (`/cd`, `/sessions`, `/use`, `/resume`, `/rewind`) in private DMs.
    #[serde(default)]
    pub owner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundContact {
    pub target: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub note: String,
    /// `"ask"` (confirm before sending) or `"auto"` (send automatically when `outbound_policy == AllowlistAuto`).
    #[serde(default = "default_contact_mode")]
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPolicy {
    #[serde(default)]
    pub folder: String,
    #[serde(default = "default_perm_mode")]
    pub permission_mode: String,
    #[serde(default)]
    pub dm_policy: DmPolicy,
    #[serde(default)]
    pub group_policy: GroupPolicy,
    #[serde(default)]
    pub trigger_prefix: String,
    #[serde(default)]
    pub allowed_senders: Vec<AllowedContact>,
    #[serde(default)]
    pub allowed_groups: Vec<AllowedContact>,
    #[serde(default)]
    pub outbound_policy: OutboundPolicy,
    #[serde(default)]
    pub outbound_contacts: Vec<OutboundContact>,
    /// Daily cap on AI outbound messages (`0` = unlimited).
    #[serde(default = "default_daily_limit")]
    pub daily_outbound_limit: u32,
    #[serde(default)]
    pub quiet_start: String,
    #[serde(default)]
    pub quiet_end: String,
    #[serde(default = "default_true")]
    pub send_alerts: bool,
}

impl Default for ChannelPolicy {
    fn default() -> Self {
        Self {
            folder: String::new(),
            permission_mode: default_perm_mode(),
            dm_policy: DmPolicy::Pairing,
            group_policy: GroupPolicy::Disabled,
            trigger_prefix: String::new(),
            allowed_senders: Vec::new(),
            allowed_groups: Vec::new(),
            outbound_policy: OutboundPolicy::AskFirst,
            outbound_contacts: Vec::new(),
            daily_outbound_limit: default_daily_limit(),
            quiet_start: String::new(),
            quiet_end: String::new(),
            send_alerts: true,
        }
    }
}

impl ChannelPolicy {
    pub fn default_with_folder(folder: &Path) -> Self {
        Self { folder: folder.display().to_string(), ..Default::default() }
    }

    pub fn parsed_permission_mode(&self) -> PermissionMode {
        match self.permission_mode.trim().to_lowercase().as_str() {
            "auto-edit" | "autoedit" => PermissionMode::AutoEdit,
            "plan" => PermissionMode::Plan,
            "full" => PermissionMode::Full,
            _ => PermissionMode::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhatsAppMode {
    #[default]
    Qr,
    CloudApi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatsAppConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mode: WhatsAppMode,
    #[serde(default)]
    pub linked_phone: Option<String>,
    #[serde(default)]
    pub linked_name: Option<String>,
    #[serde(default = "default_true")]
    pub self_chat: bool,
    #[serde(default = "default_true")]
    pub read_receipts: bool,
    #[serde(default = "default_true")]
    pub typing_indicator: bool,
    #[serde(default)]
    pub cloud_phone_id: String,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

impl WhatsAppConfig {
    pub fn default_with_folder(folder: &Path) -> Self {
        let mut policy = ChannelPolicy::default_with_folder(folder);
        // Safe by default after QR scan: only your own "Message Yourself" chat can talk to LS Code
        // until you explicitly switch to Pairing or add contacts to Allowed Senders!
        policy.dm_policy = DmPolicy::SelfOnly;
        Self {
            enabled: false,
            mode: WhatsAppMode::Qr,
            linked_phone: None,
            linked_name: None,
            self_chat: true,
            read_receipts: true,
            typing_indicator: true,
            cloud_phone_id: String::new(),
            policy,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Telegram {
    pub bot: String,
    #[serde(default)]
    pub chat_id: Option<i64>,
    #[serde(default)]
    pub chat_name: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub pair_code: Option<String>,
    #[serde(default)]
    pub pair_expires: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub bot_name: String,
    #[serde(default)]
    pub bot_id: String,
    #[serde(default = "default_true")]
    pub thread_replies: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlackConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub bot_name: String,
    #[serde(default)]
    pub team_name: String,
    #[serde(default)]
    pub bot_user_id: String,
    #[serde(default = "default_true")]
    pub thread_replies: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatrixConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub homeserver: String,
    pub user_id: String,
    #[serde(default = "default_true")]
    pub auto_join_allowed: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MattermostConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub server_url: String,
    pub username: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_true")]
    pub thread_replies: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub api_url: String,
    pub phone_number: String,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub bot_name: String,
    #[serde(default)]
    pub has_hmac: bool,
    #[serde(default)]
    pub has_webhook: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GChatConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub space_name: String,
    #[serde(default)]
    pub has_token: bool,
    #[serde(default)]
    pub has_webhook: bool,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrcConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub server: String,
    pub port: u16,
    #[serde(default = "default_true")]
    pub use_tls: bool,
    pub nick: String,
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZulipConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub site_url: String,
    pub bot_email: String,
    pub bot_name: String,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub policy: ChannelPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyKind {
    Slack,
    Discord,
    Teams,
    GoogleChat,
    Ntfy,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notify {
    pub name: String,
    pub kind: NotifyKind,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub allow_ai_send: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub whatsapp: Option<WhatsAppConfig>,
    #[serde(default)]
    pub telegram: Option<Telegram>,
    #[serde(default)]
    pub discord: Option<DiscordConfig>,
    #[serde(default)]
    pub slack: Option<SlackConfig>,
    #[serde(default)]
    pub matrix: Option<MatrixConfig>,
    #[serde(default)]
    pub mattermost: Option<MattermostConfig>,
    #[serde(default)]
    pub signal: Option<SignalConfig>,
    #[serde(default)]
    pub teams: Option<TeamsConfig>,
    #[serde(default)]
    pub gchat: Option<GChatConfig>,
    #[serde(default)]
    pub irc: Option<IrcConfig>,
    #[serde(default)]
    pub zulip: Option<ZulipConfig>,
    #[serde(default)]
    pub notify: Vec<Notify>,
}

impl Config {
    pub fn path() -> PathBuf {
        home_dir().join("channels.json")
    }

    pub fn load() -> Config {
        let path = Self::path();
        for attempt in 0..3 {
            match std::fs::read_to_string(&path) {
                Ok(t) => match serde_json::from_str::<Config>(&t) {
                    Ok(c) => return c,
                    Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(15)),
                    Err(_) => return Config::default(),
                },
                Err(_) => return Config::default(),
            }
        }
        Config::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let _ = std::fs::create_dir_all(home_dir());
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        atomic_write(&Self::path(), &text).map_err(|e| format!("could not save the channel settings: {e}"))
    }

    /// True when any two-way channel needs the background service to stay running.
    pub fn listening(&self) -> bool {
        self.whatsapp.as_ref().is_some_and(|w| w.enabled && w.mode == WhatsAppMode::Qr)
            || self.telegram.as_ref().is_some_and(|t| t.enabled)
            || self.discord.as_ref().is_some_and(|d| d.enabled)
            || self.slack.as_ref().is_some_and(|s| s.enabled)
            || self.matrix.as_ref().is_some_and(|m| m.enabled)
            || self.mattermost.as_ref().is_some_and(|m| m.enabled)
            || self.signal.as_ref().is_some_and(|s| s.enabled)
            || self.irc.as_ref().is_some_and(|i| i.enabled)
            || self.zulip.as_ref().is_some_and(|z| z.enabled)
    }

    pub fn policy_mut(&mut self, channel: &str) -> Option<&mut ChannelPolicy> {
        match channel {
            "whatsapp" => self.whatsapp.as_mut().map(|c| &mut c.policy),
            "telegram" => self.telegram.as_mut().map(|c| &mut c.policy),
            "discord" => self.discord.as_mut().map(|c| &mut c.policy),
            "slack" => self.slack.as_mut().map(|c| &mut c.policy),
            "matrix" => self.matrix.as_mut().map(|c| &mut c.policy),
            "mattermost" => self.mattermost.as_mut().map(|c| &mut c.policy),
            "signal" => self.signal.as_mut().map(|c| &mut c.policy),
            "teams" => self.teams.as_mut().map(|c| &mut c.policy),
            "gchat" => self.gchat.as_mut().map(|c| &mut c.policy),
            "irc" => self.irc.as_mut().map(|c| &mut c.policy),
            "zulip" => self.zulip.as_mut().map(|c| &mut c.policy),
            _ => None,
        }
    }
}

/// Truly atomic file replacement (uses unique temp file + `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on Windows).
fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    let uniq = uuid::Uuid::new_v4().simple();
    let tmp = path.with_extension(format!("tmp.{uniq}"));
    std::fs::write(&tmp, content)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let dst_w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        for _ in 0..4 {
            // SAFETY: both pointers are valid NUL-terminated UTF-16 paths.
            if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } != 0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, content)
    }
    #[cfg(not(windows))]
    {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(path, content)?;
        }
        Ok(())
    }
}

// ---------- Keychain secrets ----------

#[cfg(test)]
static TEST_SECRET_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[cfg(test)]
fn test_secrets_file() -> Option<PathBuf> {
    crate::settings::TEST_HOME.with(|h| h.borrow().as_ref().map(|d| d.join(".channel-secrets.json")))
}

fn secret_entry(name: &str) -> Option<keyring::Entry> {
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new(KEYRING_SERVICE, &format!("channel:{name}{home}")).ok()
}

pub(crate) fn load_secret(name: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(p) = test_secrets_file() {
        let _g = TEST_SECRET_LOCK.lock().unwrap();
        let map: HashMap<String, String> = std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        return map.get(name).cloned().filter(|s| !s.is_empty());
    }
    secret_entry(name)?.get_password().ok().filter(|s| !s.is_empty())
}

pub(crate) fn save_secret(name: &str, value: &str) -> Result<(), String> {
    #[cfg(test)]
    if let Some(p) = test_secrets_file() {
        let _g = TEST_SECRET_LOCK.lock().unwrap();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut map: HashMap<String, String> = std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        map.insert(name.to_string(), value.to_string());
        let body = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
        return std::fs::write(&p, body).map_err(|e| format!("could not save test secret: {e}"));
    }
    secret_entry(name)
        .ok_or("the system keychain is not available")?
        .set_password(value)
        .map_err(|e| format!("could not save to the system keychain: {e}"))
}

pub(crate) fn delete_secret(name: &str) {
    #[cfg(test)]
    if let Some(p) = test_secrets_file() {
        let _g = TEST_SECRET_LOCK.lock().unwrap();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                if map.remove(name).is_some() {
                    let _ = std::fs::write(&p, serde_json::to_string_pretty(&map).unwrap_or_default());
                }
            }
        }
        return;
    }
    if let Some(e) = secret_entry(name) {
        let _ = e.delete_credential();
    }
}

pub(crate) fn now() -> u64 {
    crate::history::now()
}

// ---------- Live Runtime Status, Pending Pairing Queue & Audit Log ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelRuntime {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub linked_as: Option<String>,
    #[serde(default)]
    pub qr_svg: Option<String>,
    #[serde(default)]
    pub qr_raw: Option<String>,
    #[serde(default)]
    pub qr_expires_at: u64,
    #[serde(default)]
    pub pair_code: Option<String>,
    #[serde(default)]
    pub recent_groups: Vec<(String, String)>,
    #[serde(default)]
    pub updated_at: u64,
}

impl ChannelRuntime {
    pub fn off() -> Self {
        Self { state: "off".to_string(), updated_at: now(), ..Default::default() }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self { state: "error".to_string(), detail: msg.into(), updated_at: now(), ..Default::default() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RuntimeFile {
    #[serde(default)]
    daemon_pid: u32,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    channels: HashMap<String, ChannelRuntime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPair {
    pub id: String,
    pub channel: String,
    pub sender_id: String,
    pub sender_name: String,
    /// Platform-native target for replying / outbound contact (e.g. `user:<discord_id>`, `!room`, DM channel_id).
    #[serde(default)]
    pub reply_target: String,
    pub code: String,
    pub preview: String,
    pub at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: u64,
    pub channel: String,
    /// `"in"`, `"out"`, `"blocked"`, or `"system"`
    pub direction: String,
    pub peer_id: String,
    pub peer_name: String,
    pub text: String,
    pub ok: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SideState {
    #[serde(default)]
    pending_pairs: Vec<PendingPair>,
    #[serde(default)]
    daily_sent: HashMap<String, (String, u32)>,
    #[serde(default)]
    log: Vec<LogEntry>,
}

static STATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static RUNTIME_MEM: LazyLock<Mutex<HashMap<String, ChannelRuntime>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static PAIR_COOLDOWN: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn state_path() -> PathBuf {
    home_dir().join("channels-state.json")
}

fn runtime_path() -> PathBuf {
    home_dir().join("channels-runtime.json")
}

fn load_side_state() -> SideState {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_side_state(st: &SideState) {
    let _ = std::fs::create_dir_all(home_dir());
    if let Ok(s) = serde_json::to_string_pretty(st) {
        let _ = atomic_write(&state_path(), &s);
    }
}

fn flush_runtime(map: &HashMap<String, ChannelRuntime>) {
    // Only the active lock-owning daemon process may write `channels-runtime.json` so Desktop UI /
    // TUI / CLI / superseded daemons can NEVER clobber live channel status or QR codes!
    if HUB.lock().unwrap().is_none() || !crate::daemon::owns_lock() {
        return;
    }
    let _ = std::fs::create_dir_all(home_dir());
    let file = RuntimeFile {
        daemon_pid: std::process::id(),
        updated_at: now(),
        channels: map.clone(),
    };
    if let Ok(s) = serde_json::to_string(&file) {
        let _ = atomic_write(&runtime_path(), &s);
    }
}

/// Removes `channels-runtime.json` when this daemon exits cleanly — ONLY if it still belongs
/// to this daemon PID so a superseded daemon exiting can never wipe the new daemon's state.
pub fn clear_runtime_file() {
    let path = runtime_path();
    let owned_by_me = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<RuntimeFile>(&raw).ok())
        .is_some_and(|f| f.daemon_pid == std::process::id());
    if owned_by_me {
        let _ = std::fs::remove_file(path);
    }
}

/// Loads live runtime status written by the daemon. If the daemon is no longer alive, returns an empty map
/// so stale `"connected"` badges or expired QR codes never mislead the user.
pub fn load_runtime_map() -> HashMap<String, ChannelRuntime> {
    let Ok(raw) = std::fs::read_to_string(runtime_path()) else {
        return HashMap::new();
    };
    let Ok(file) = serde_json::from_str::<RuntimeFile>(&raw) else {
        return HashMap::new();
    };
    // Verify the owning daemon lock matches and is still alive (skip check if we ARE that daemon).
    if file.daemon_pid != std::process::id() && !crate::daemon::is_daemon_pid_alive(file.daemon_pid) {
        return HashMap::new();
    }
    file.channels
}

pub(crate) fn set_runtime(channel: &str, mut rt: ChannelRuntime) {
    rt.updated_at = now();
    let mut map = RUNTIME_MEM.lock().unwrap();
    map.insert(channel.to_string(), rt);
    flush_runtime(&map);
}

pub(crate) fn update_runtime(channel: &str, f: impl FnOnce(&mut ChannelRuntime)) {
    let mut map = RUNTIME_MEM.lock().unwrap();
    let entry = map.entry(channel.to_string()).or_insert_with(ChannelRuntime::off);
    f(entry);
    entry.updated_at = now();
    flush_runtime(&map);
}

pub(crate) fn record_log(channel: &str, direction: &str, peer_id: &str, peer_name: &str, text: &str, ok: bool) {
    let _g = STATE_LOCK.lock().unwrap();
    let mut st = load_side_state();
    st.log.push(LogEntry {
        at: now(),
        channel: channel.to_string(),
        direction: direction.to_string(),
        peer_id: peer_id.to_string(),
        peer_name: peer_name.to_string(),
        text: crate::tools::clip(text, 240),
        ok,
    });
    if st.log.len() > MAX_LOG_ENTRIES {
        let drop_n = st.log.len() - MAX_LOG_ENTRIES;
        st.log.drain(0..drop_n);
    }
    save_side_state(&st);
}

pub fn clear_log() {
    let _g = STATE_LOCK.lock().unwrap();
    let mut st = load_side_state();
    st.log.clear();
    save_side_state(&st);
}

/// Returns all currently pending DM pairing requests (newest first).
pub fn pending_pairs() -> Vec<PendingPair> {
    let _g = STATE_LOCK.lock().unwrap();
    let mut list = load_side_state().pending_pairs;
    list.reverse();
    list
}

/// Returns up to `limit` most recent activity & firewall audit log entries (newest first).
pub fn recent_log(limit: usize) -> Vec<LogEntry> {
    let _g = STATE_LOCK.lock().unwrap();
    load_side_state().log.into_iter().rev().take(limit.max(1)).collect()
}

fn today_key() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn daily_outbound_count(channel: &str) -> u32 {
    let _g = STATE_LOCK.lock().unwrap();
    let st = load_side_state();
    let today = today_key();
    st.daily_sent
        .get(channel)
        .filter(|(d, _)| *d == today)
        .map(|(_, n)| *n)
        .unwrap_or(0)
}

fn bump_daily_outbound(channel: &str) {
    let _g = STATE_LOCK.lock().unwrap();
    let mut st = load_side_state();
    let today = today_key();
    let entry = st.daily_sent.entry(channel.to_string()).or_insert_with(|| (today.clone(), 0));
    if entry.0 != today {
        *entry = (today, 1);
    } else {
        entry.1 = entry.1.saturating_add(1);
    }
    save_side_state(&st);
}

fn queue_pending_pair(channel: &str, sender_id: &str, sender_name: &str, reply_target: &str, preview: &str) -> (String, bool) {
    let send_notice = {
        let mut cd = PAIR_COOLDOWN.lock().unwrap();
        let key = format!("{channel}:{sender_id}");
        let due = cd.get(&key).map(|t| t.elapsed() >= PAIR_NOTICE_COOLDOWN).unwrap_or(true);
        if due {
            cd.insert(key, Instant::now());
            if cd.len() > 256 {
                cd.retain(|_, t| t.elapsed() < PAIR_NOTICE_COOLDOWN);
            }
        }
        due
    };
    let _g = STATE_LOCK.lock().unwrap();
    let mut st = load_side_state();
    let cutoff = now().saturating_sub(24 * 3600);
    st.pending_pairs.retain(|p| p.at >= cutoff);
    if let Some(existing) = st
        .pending_pairs
        .iter_mut()
        .find(|p| p.channel == channel && ids_match(channel, &p.sender_id, sender_id))
    {
        existing.preview = crate::tools::clip(preview, 120);
        if !reply_target.is_empty() {
            existing.reply_target = reply_target.to_string();
        }
        existing.at = now();
        let code = existing.code.clone();
        save_side_state(&st);
        return (code, send_notice);
    }
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    st.pending_pairs.push(PendingPair {
        id: uuid::Uuid::new_v4().simple().to_string(),
        channel: channel.to_string(),
        sender_id: sender_id.to_string(),
        sender_name: sender_name.to_string(),
        reply_target: reply_target.to_string(),
        code: code.clone(),
        preview: crate::tools::clip(preview, 120),
        at: now(),
    });
    if st.pending_pairs.len() > 50 {
        st.pending_pairs.remove(0);
    }
    save_side_state(&st);
    (code, send_notice)
}

// ---------- Phone, Mention & ID Helpers + Policy Engine ----------

/// Case-insensitive removal of a `@bot` mention token.
pub(crate) fn strip_mention_ci(text: &str, mention: &str) -> String {
    if mention.is_empty() {
        return text.trim().to_string();
    }
    let lower = text.to_lowercase();
    let needle = mention.to_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0usize;
    while let Some(pos) = lower[idx..].find(&needle) {
        let abs = idx + pos;
        out.push_str(&text[idx..abs]);
        idx = abs + needle.len();
    }
    out.push_str(&text[idx..]);
    out.trim().to_string()
}

fn is_opaque_id(s: &str) -> bool {
    let t = s.trim();
    if t.starts_with("group.") {
        return true;
    }
    if let Some((local, domain)) = t.split_once('@') {
        // Only WhatsApp phone-number JIDs (`@s.whatsapp.net`, `@c.us`) represent phones;
        // `@g.us`, `@lid`, `@newsletter`, and `@broadcast` are opaque identifiers.
        if !domain.eq_ignore_ascii_case("s.whatsapp.net") && !domain.eq_ignore_ascii_case("c.us") {
            return true;
        }
        return local.split(':').next().unwrap_or("").chars().any(|c| c.is_ascii_alphabetic());
    }
    t.chars().any(|c| c.is_ascii_alphabetic())
}

/// Normalizes a phone number or WhatsApp PN JID to pure E.164 digits (`+1 (555) 123-4567` -> `15551234567`).
pub fn normalize_phone(raw: &str) -> String {
    let base = raw.trim().split('@').next().unwrap_or("").split(':').next().unwrap_or("");
    let digits: String = base.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.starts_with("00") && digits.len() > 10 {
        digits[2..].to_string()
    } else {
        digits
    }
}

pub fn ids_match(channel: &str, a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if matches!(channel, "whatsapp" | "signal") && !is_opaque_id(a) && !is_opaque_id(b) {
        let na = normalize_phone(a);
        let nb = normalize_phone(b);
        !na.is_empty() && na == nb
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

pub fn in_quiet_hours_at(start: &str, end: &str, now_mins: u32) -> bool {
    let (Some(s), Some(e)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    if s == e {
        return false;
    }
    if s < e {
        now_mins >= s && now_mins < e
    } else {
        now_mins >= s || now_mins < e
    }
}

fn in_quiet_hours(start: &str, end: &str) -> bool {
    let t = chrono::Local::now();
    in_quiet_hours_at(start, end, t.hour() * 60 + t.minute())
}

/// Case-insensitive trigger-prefix stripping with boundary check so `"ai"` never eats `"airline"`.
fn strip_trigger_prefix(text: &str, prefix: &str) -> Option<String> {
    let trimmed = text.trim();
    let p = prefix.trim();
    if p.is_empty() {
        return Some(trimmed.to_string());
    }
    let tl = trimmed.to_lowercase();
    let pl = p.to_lowercase();
    if !tl.starts_with(&pl) {
        return None;
    }
    let rest = &trimmed[p.len()..];
    // If prefix ends with an alphanumeric character, require whitespace or punctuation after it.
    let ends_alnum = p.chars().last().is_some_and(|c| c.is_alphanumeric());
    if ends_alnum && !rest.is_empty() && !rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '!')) {
        return None;
    }
    Some(rest.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == ',').trim().to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundDecision {
    Allow { stripped_text: String },
    PairRequired { code: String, sender_id: String, send_notice: bool },
    Drop(&'static str),
}

#[allow(clippy::too_many_arguments)]
pub fn check_inbound(
    channel: &str,
    policy: &ChannelPolicy,
    is_group: bool,
    is_self: bool,
    mentioned: bool,
    sender_id: &str,
    sender_name: &str,
    group_id: Option<&str>,
    reply_target: &str,
    text: &str,
    self_chat_allowed: bool,
    has_pending_prompt: bool,
) -> InboundDecision {
    let sender_allowed = policy.allowed_senders.iter().any(|c| ids_match(channel, &c.id, sender_id));
    let is_stop_cmd = text.trim().eq_ignore_ascii_case("/stop");

    if is_group {
        let gid = group_id.unwrap_or("");
        let group_allowed = policy.allowed_groups.iter().any(|g| ids_match(channel, &g.id, gid));
        match policy.group_policy {
            GroupPolicy::Disabled => return InboundDecision::Drop("Groups disabled"),
            GroupPolicy::AllowlistMention => {
                // Strictly require the group to be in `allowed_groups` (never leak into unlisted groups!).
                if !group_allowed {
                    return InboundDecision::Drop("Group not in allowlist");
                }
                if !mentioned && !has_pending_prompt && !is_stop_cmd && policy.trigger_prefix.trim().is_empty() {
                    return InboundDecision::Drop("Group message did not mention bot");
                }
            }
            GroupPolicy::AllowlistAll => {
                if !group_allowed {
                    return InboundDecision::Drop("Group not in allowlist");
                }
            }
        }
    } else if is_self {
        if !self_chat_allowed {
            return InboundDecision::Drop("Self-chat disabled");
        }
    } else {
        match policy.dm_policy {
            DmPolicy::SelfOnly => {
                // Strictly self-chat only! Use `DmPolicy::Allowlist` to accept additional senders.
                return InboundDecision::Drop("Self-chat only mode");
            }
            DmPolicy::Allowlist => {
                if !sender_allowed {
                    return InboundDecision::Drop("Sender not in allowlist");
                }
            }
            DmPolicy::Pairing => {
                if !sender_allowed {
                    let (code, send_notice) = queue_pending_pair(channel, sender_id, sender_name, reply_target, text);
                    return InboundDecision::PairRequired { code, sender_id: sender_id.to_string(), send_notice };
                }
            }
            DmPolicy::Open => {}
        }
    }

    let prefix = policy.trigger_prefix.trim();
    let stripped = if !prefix.is_empty() && !is_self && !has_pending_prompt && !is_stop_cmd {
        let Some(rest) = strip_trigger_prefix(text, prefix) else {
            return InboundDecision::Drop("Missing required trigger prefix");
        };
        rest
    } else {
        text.trim().to_string()
    };

    if stripped.is_empty() {
        return InboundDecision::Drop("Empty message");
    }

    InboundDecision::Allow { stripped_text: stripped }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboundDecision {
    AllowAuto { channel: String, resolved_target: String, label: String },
    AskUser { channel: String, resolved_target: String, label: String },
    Denied(String),
}

/// Checks whether the AI is permitted to send an outbound message to `target` on `channel`.
pub fn check_outbound(channel: &str, target: &str) -> OutboundDecision {
    let ch = channel.trim().to_lowercase();
    let target_trim = target.trim();
    if target_trim.is_empty() {
        return OutboundDecision::Denied("Target recipient cannot be empty.".to_string());
    }
    let cfg = Config::load();

    if ch == "webhook" || ch == "notify" {
        let Some(n) = cfg.notify.iter().find(|n| n.name.eq_ignore_ascii_case(target_trim)) else {
            return OutboundDecision::Denied(format!("No webhook named \"{target_trim}\" is configured in Channels."));
        };
        if !n.allow_ai_send {
            return OutboundDecision::Denied(format!("Webhook \"{}\" is not enabled for AI sending. Enable \"Allow AI\" in LS Code → Channels → Webhooks.", n.name));
        }
        if daily_outbound_count("webhook") >= 50 {
            return OutboundDecision::Denied("Daily outbound limit (50/day) reached for AI webhook sends.".to_string());
        }
        return OutboundDecision::AskUser {
            channel: "webhook".to_string(),
            resolved_target: n.name.clone(),
            label: format!("Webhook: {}", n.name),
        };
    }

    let (policy, self_target) = match ch.as_str() {
        "whatsapp" => match &cfg.whatsapp {
            Some(w) if w.enabled => (
                &w.policy,
                w.linked_phone.as_ref().filter(|_| w.self_chat && w.mode == WhatsAppMode::Qr).cloned(),
            ),
            _ => return OutboundDecision::Denied("WhatsApp is not connected.".to_string()),
        },
        "telegram" => match &cfg.telegram {
            Some(t) if t.enabled => (&t.policy, t.chat_id.map(|id| id.to_string())),
            _ => return OutboundDecision::Denied("Telegram is not connected.".to_string()),
        },
        "discord" => match &cfg.discord {
            Some(d) if d.enabled => (&d.policy, None),
            _ => return OutboundDecision::Denied("Discord is not connected.".to_string()),
        },
        "slack" => match &cfg.slack {
            Some(s) if s.enabled => (&s.policy, None),
            _ => return OutboundDecision::Denied("Slack is not connected.".to_string()),
        },
        "matrix" => match &cfg.matrix {
            Some(m) if m.enabled => (&m.policy, None),
            _ => return OutboundDecision::Denied("Matrix is not connected.".to_string()),
        },
        "mattermost" => match &cfg.mattermost {
            Some(m) if m.enabled => (&m.policy, None),
            _ => return OutboundDecision::Denied("Mattermost is not connected.".to_string()),
        },
        "signal" => match &cfg.signal {
            Some(s) if s.enabled => (&s.policy, (!s.phone_number.trim().is_empty()).then(|| s.phone_number.clone())),
            _ => return OutboundDecision::Denied("Signal is not connected.".to_string()),
        },
        "teams" => match &cfg.teams {
            Some(t) if t.enabled => (&t.policy, t.has_webhook.then(|| "default".to_string())),
            _ => return OutboundDecision::Denied("Microsoft Teams is not connected.".to_string()),
        },
        "gchat" => match &cfg.gchat {
            Some(g) if g.enabled => (&g.policy, g.has_webhook.then(|| "default".to_string())),
            _ => return OutboundDecision::Denied("Google Chat is not connected.".to_string()),
        },
        "irc" => match &cfg.irc {
            Some(i) if i.enabled => (&i.policy, i.channels.first().map(|c| c.trim().to_string()).filter(|c| !c.is_empty())),
            _ => return OutboundDecision::Denied("IRC is not connected.".to_string()),
        },
        "zulip" => match &cfg.zulip {
            Some(z) if z.enabled => (&z.policy, None),
            _ => return OutboundDecision::Denied("Zulip is not connected.".to_string()),
        },
        _ => return OutboundDecision::Denied(format!("Unknown channel \"{channel}\". Use whatsapp, telegram, discord, slack, matrix, mattermost, signal, teams, gchat, irc, zulip, or webhook.")),
    };

    if policy.outbound_policy == OutboundPolicy::Disabled {
        return OutboundDecision::Denied(format!("Outbound AI messaging is disabled for {ch}. Change Outbound Policy in LS Code → Channels → {ch}."));
    }

    if in_quiet_hours(&policy.quiet_start, &policy.quiet_end) {
        return OutboundDecision::Denied(format!(
            "Blocked by quiet hours ({}–{}) on {ch}. Try again outside quiet hours or update Channels settings.",
            policy.quiet_start, policy.quiet_end
        ));
    }

    if policy.daily_outbound_limit > 0 && daily_outbound_count(&ch) >= policy.daily_outbound_limit {
        return OutboundDecision::Denied(format!(
            "Daily outbound limit ({}/day) reached for {ch}.",
            policy.daily_outbound_limit
        ));
    }

    let is_self_alias = target_trim.eq_ignore_ascii_case("self") || target_trim.eq_ignore_ascii_case("me");
    let effective_query = if is_self_alias {
        self_target.as_deref().unwrap_or(target_trim)
    } else {
        target_trim
    };

    // Match by explicit Outbound Contact (exact ID, normalized phone, case-insensitive label, or "Label (target)").
    let matches_display_pair = |c: &OutboundContact, raw: &str| -> bool {
        if c.label.is_empty() {
            return false;
        }
        let Some(open) = raw.rfind('(') else { return false };
        let Some(inner) = raw[open + 1..].strip_suffix(')') else { return false };
        raw[..open].trim().eq_ignore_ascii_case(&c.label) && ids_match(&ch, &c.target, inner.trim())
    };
    if let Some(c) = policy.outbound_contacts.iter().find(|c| {
        ids_match(&ch, &c.target, effective_query)
            || (!c.label.is_empty() && c.label.eq_ignore_ascii_case(target_trim))
            || matches_display_pair(c, target_trim)
    }) {
        let label = if c.label.is_empty() { c.target.clone() } else { format!("{} ({})", c.label, c.target) };
        if policy.outbound_policy == OutboundPolicy::AllowlistAuto && c.mode.eq_ignore_ascii_case("auto") {
            return OutboundDecision::AllowAuto { channel: ch, resolved_target: c.target.clone(), label };
        }
        return OutboundDecision::AskUser { channel: ch, resolved_target: c.target.clone(), label };
    }

    // Convenience: allow messaging "self" / own paired chat if configured.
    // Follows the channel's OutboundPolicy (Auto-send under AllowlistAuto, AskUser under AskFirst);
    // an explicit entry in `outbound_contacts` for the own target above can still override to "ask".
    if let Some(own) = self_target {
        let self_display_match = target_trim
            .rfind('(')
            .and_then(|open| {
                let prefix = target_trim[..open].trim();
                let inner = target_trim[open + 1..].strip_suffix(')')?.split(',').next()?.trim();
                let ok_prefix = prefix.eq_ignore_ascii_case("self")
                    || prefix.eq_ignore_ascii_case("me")
                    || prefix.eq_ignore_ascii_case("yourself");
                Some(ok_prefix && ids_match(&ch, &own, inner))
            })
            .unwrap_or(false);
        if is_self_alias || ids_match(&ch, &own, target_trim) || self_display_match {
            let label = format!("Yourself ({own})");
            if policy.outbound_policy == OutboundPolicy::AllowlistAuto {
                return OutboundDecision::AllowAuto {
                    channel: ch,
                    resolved_target: own,
                    label,
                };
            }
            return OutboundDecision::AskUser {
                channel: ch,
                resolved_target: own,
                label,
            };
        }
    }

    OutboundDecision::Denied(format!(
        "\"{target_trim}\" is not in your Allowed Outbound Contacts for {ch}. Add this contact in LS Code → Channels → {ch} → Where AI Can Contact before sending."
    ))
}

/// True when at least one channel or webhook allows AI outbound contact (0 token overhead otherwise).
pub fn has_ai_outbound_configured() -> bool {
    let cfg = Config::load();
    let check_pol = |enabled: bool, p: &ChannelPolicy, has_self: bool| {
        enabled && p.outbound_policy != OutboundPolicy::Disabled && (!p.outbound_contacts.is_empty() || has_self)
    };
    cfg.whatsapp.as_ref().is_some_and(|w| check_pol(w.enabled, &w.policy, w.self_chat && w.linked_phone.is_some() && w.mode == WhatsAppMode::Qr))
        || cfg.telegram.as_ref().is_some_and(|t| check_pol(t.enabled, &t.policy, t.chat_id.is_some()))
        || cfg.discord.as_ref().is_some_and(|d| check_pol(d.enabled, &d.policy, false))
        || cfg.slack.as_ref().is_some_and(|s| check_pol(s.enabled, &s.policy, false))
        || cfg.matrix.as_ref().is_some_and(|m| check_pol(m.enabled, &m.policy, false))
        || cfg.mattermost.as_ref().is_some_and(|m| check_pol(m.enabled, &m.policy, false))
        || cfg.signal.as_ref().is_some_and(|s| check_pol(s.enabled, &s.policy, !s.phone_number.trim().is_empty()))
        || cfg.teams.as_ref().is_some_and(|t| check_pol(t.enabled, &t.policy, t.has_webhook))
        || cfg.gchat.as_ref().is_some_and(|g| check_pol(g.enabled, &g.policy, g.has_webhook))
        || cfg.irc.as_ref().is_some_and(|i| check_pol(i.enabled, &i.policy, i.channels.first().is_some_and(|c| !c.trim().is_empty())))
        || cfg.zulip.as_ref().is_some_and(|z| check_pol(z.enabled, &z.policy, false))
        || cfg.notify.iter().any(|n| n.allow_ai_send)
}

/// Human-readable summary of all contacts/channels the AI is permitted to message (returned by `channel_contacts` tool).
pub fn describe_outbound_contacts_for_ai() -> String {
    let cfg = Config::load();
    let mut lines = Vec::new();
    let mut push_ch = |name: &str, enabled: bool, p: &ChannelPolicy, self_id: Option<&str>| {
        if !enabled || p.outbound_policy == OutboundPolicy::Disabled {
            return;
        }
        let mut items = Vec::new();
        // Saved outbound contacts come first so requests like "send to my saved numbers/contacts"
        // target them directly instead of defaulting to self-chat.
        for c in &p.outbound_contacts {
            let lbl = if c.label.is_empty() { c.target.as_str() } else { c.label.as_str() };
            let mode = if p.outbound_policy == OutboundPolicy::AllowlistAuto && c.mode.eq_ignore_ascii_case("auto") { "auto" } else { "ask" };
            let note = if c.note.is_empty() { String::new() } else { format!(" — {}", c.note) };
            items.push(format!("  - {lbl} ({}) [{mode}]{note}", c.target));
        }
        if let Some(sid) = self_id.map(str::trim).filter(|s| !s.is_empty()) {
            let already_listed = p.outbound_contacts.iter().any(|c| ids_match(name, &c.target, sid));
            if !already_listed {
                let self_mode = if p.outbound_policy == OutboundPolicy::AllowlistAuto { "auto" } else { "ask" };
                items.push(format!("  - self ({sid}, linked self-chat) [{self_mode}]"));
            }
        }
        if !items.is_empty() {
            let sent = daily_outbound_count(name);
            let lim_str = if p.daily_outbound_limit == 0 {
                format!("{sent} sent today · unlimited")
            } else {
                format!("{sent}/{} sent today", p.daily_outbound_limit)
            };
            let quiet = if !p.quiet_start.is_empty() && !p.quiet_end.is_empty() {
                format!(" · quiet {}–{}", p.quiet_start, p.quiet_end)
            } else {
                String::new()
            };
            lines.push(format!("{name} ({lim_str}{quiet}):\n{}", items.join("\n")));
        }
    };
    if let Some(w) = &cfg.whatsapp {
        push_ch("whatsapp", w.enabled, &w.policy, if w.self_chat && w.mode == WhatsAppMode::Qr { w.linked_phone.as_deref() } else { None });
    }
    if let Some(t) = &cfg.telegram {
        let self_s = t.chat_id.map(|id| id.to_string());
        push_ch("telegram", t.enabled, &t.policy, self_s.as_deref());
    }
    if let Some(d) = &cfg.discord {
        push_ch("discord", d.enabled, &d.policy, None);
    }
    if let Some(s) = &cfg.slack {
        push_ch("slack", s.enabled, &s.policy, None);
    }
    if let Some(m) = &cfg.matrix {
        push_ch("matrix", m.enabled, &m.policy, None);
    }
    if let Some(m) = &cfg.mattermost {
        push_ch("mattermost", m.enabled, &m.policy, None);
    }
    if let Some(s) = &cfg.signal {
        push_ch("signal", s.enabled, &s.policy, Some(&s.phone_number));
    }
    if let Some(t) = &cfg.teams {
        push_ch("teams", t.enabled, &t.policy, t.has_webhook.then_some("default"));
    }
    if let Some(g) = &cfg.gchat {
        push_ch("gchat", g.enabled, &g.policy, g.has_webhook.then_some("default"));
    }
    if let Some(i) = &cfg.irc {
        push_ch("irc", i.enabled, &i.policy, i.channels.first().map(String::as_str));
    }
    if let Some(z) = &cfg.zulip {
        push_ch("zulip", z.enabled, &z.policy, None);
    }
    let ai_hooks: Vec<String> = cfg
        .notify
        .iter()
        .filter(|n| n.allow_ai_send)
        .map(|n| format!("  - {} ({}){}", n.name, webhooks::kind_label(n.kind), if n.note.is_empty() { String::new() } else { format!(" — {}", n.note) }))
        .collect();
    if !ai_hooks.is_empty() {
        lines.push(format!("webhook:\n{}", ai_hooks.join("\n")));
    }
    if lines.is_empty() {
        "No outbound contacts are currently allowed. The user can add allowed numbers or channels in LS Code → Channels.".to_string()
    } else {
        format!("Allowed outbound contacts:\n\n{}", lines.join("\n\n"))
    }
}

// ---------- Policy & Contact Mutations (for UI & CLI) ----------

pub fn wa_enable_qr(folder: &Path) -> Result<(), String> {
    let mut cfg = Config::load();
    let mut wa = cfg.whatsapp.unwrap_or_else(|| WhatsAppConfig::default_with_folder(folder));
    wa.enabled = true;
    wa.mode = WhatsAppMode::Qr;
    if wa.policy.folder.is_empty() {
        wa.policy.folder = folder.display().to_string();
    }
    cfg.whatsapp = Some(wa);
    cfg.save()
}

pub fn save_policy(channel: &str, patch: &Value) -> Result<(), String> {
    let mut cfg = Config::load();
    if channel == "whatsapp" {
        if let Some(wa) = cfg.whatsapp.as_mut() {
            if let Some(v) = patch.get("self_chat").and_then(Value::as_bool) {
                wa.self_chat = v;
            }
            if let Some(v) = patch.get("read_receipts").and_then(Value::as_bool) {
                wa.read_receipts = v;
            }
            if let Some(v) = patch.get("typing_indicator").and_then(Value::as_bool) {
                wa.typing_indicator = v;
            }
            if let Some(v) = patch.get("enabled").and_then(Value::as_bool) {
                wa.enabled = v;
            }
        }
    } else if channel == "discord" {
        if let Some(d) = cfg.discord.as_mut() {
            if let Some(v) = patch.get("thread_replies").and_then(Value::as_bool) {
                d.thread_replies = v;
            }
        }
    } else if channel == "slack" {
        if let Some(s) = cfg.slack.as_mut() {
            if let Some(v) = patch.get("thread_replies").and_then(Value::as_bool) {
                s.thread_replies = v;
            }
        }
    } else if channel == "matrix" {
        if let Some(m) = cfg.matrix.as_mut() {
            if let Some(v) = patch.get("auto_join_allowed").and_then(Value::as_bool) {
                m.auto_join_allowed = v;
            }
        }
    } else if channel == "mattermost" {
        if let Some(m) = cfg.mattermost.as_mut() {
            if let Some(v) = patch.get("thread_replies").and_then(Value::as_bool) {
                m.thread_replies = v;
            }
        }
    }

    let policy = cfg
        .policy_mut(channel)
        .ok_or_else(|| format!("Connect {channel} before editing its settings."))?;

    if let Some(f) = patch.get("folder").and_then(Value::as_str) {
        let trimmed = f.trim();
        if !trimmed.is_empty() && !Path::new(trimmed).is_dir() {
            return Err(format!("Folder does not exist: {trimmed}"));
        }
        policy.folder = trimmed.to_string();
    }
    if let Some(m) = patch.get("permission_mode").and_then(Value::as_str) {
        if matches!(m, "ask" | "auto-edit" | "plan" | "full") {
            policy.permission_mode = m.to_string();
        }
    }
    if let Some(dm) = patch.get("dm_policy").and_then(Value::as_str) {
        policy.dm_policy = match dm {
            "self_only" => DmPolicy::SelfOnly,
            "pairing" => DmPolicy::Pairing,
            "allowlist" => DmPolicy::Allowlist,
            "open" => DmPolicy::Open,
            _ => policy.dm_policy,
        };
    }
    if let Some(gp) = patch.get("group_policy").and_then(Value::as_str) {
        policy.group_policy = match gp {
            "disabled" => GroupPolicy::Disabled,
            "allowlist_mention" => GroupPolicy::AllowlistMention,
            "allowlist_all" => GroupPolicy::AllowlistAll,
            _ => policy.group_policy,
        };
    }
    if let Some(tp) = patch.get("trigger_prefix").and_then(Value::as_str) {
        policy.trigger_prefix = tp.trim().chars().take(16).collect();
    }
    if let Some(op) = patch.get("outbound_policy").and_then(Value::as_str) {
        policy.outbound_policy = match op {
            "disabled" => OutboundPolicy::Disabled,
            "ask_first" => OutboundPolicy::AskFirst,
            "allowlist_auto" => OutboundPolicy::AllowlistAuto,
            _ => policy.outbound_policy,
        };
    }
    if let Some(lim) = patch.get("daily_outbound_limit").and_then(Value::as_u64) {
        policy.daily_outbound_limit = lim.min(500) as u32;
    }
    if let Some(qs) = patch.get("quiet_start").and_then(Value::as_str) {
        let qs = qs.trim();
        if !qs.is_empty() && parse_hhmm(qs).is_none() {
            return Err("Quiet start time must be HH:MM (e.g. 22:00).".to_string());
        }
        policy.quiet_start = qs.to_string();
    }
    if let Some(qe) = patch.get("quiet_end").and_then(Value::as_str) {
        let qe = qe.trim();
        if !qe.is_empty() && parse_hhmm(qe).is_none() {
            return Err("Quiet end time must be HH:MM (e.g. 07:00).".to_string());
        }
        policy.quiet_end = qe.to_string();
    }
    if let Some(sa) = patch.get("send_alerts").and_then(Value::as_bool) {
        policy.send_alerts = sa;
    }
    if channel == "telegram" {
        if let Some(t) = cfg.telegram.as_mut() {
            if !t.policy.folder.is_empty() {
                t.folder = t.policy.folder.clone();
            }
        }
    }
    cfg.save()
}

/// Determines whether a private-DM sender has owner cockpit privileges (`/cd`, `/sessions`, `/use`, `/resume`, `/rewind`).
///
/// - WhatsApp self-chat, Telegram primary paired chat, and Signal Note-to-Self are always owners.
/// - On bot platforms without self-chat (Discord, Slack, Matrix, Mattermost) or multi-device DMs,
///   a private-DM sender is treated as owner if explicitly marked `owner: true` on `allowed_senders`,
///   OR if `dm_policy != Open` and they are the sole configured allowed sender (single-owner personal bot).
pub(crate) fn is_dm_owner(
    channel: &str,
    policy: &ChannelPolicy,
    is_group: bool,
    is_primary_or_self: bool,
    sender_id: &str,
) -> bool {
    if is_primary_or_self {
        return true;
    }
    if is_group || policy.dm_policy == DmPolicy::Open {
        return false;
    }
    if policy
        .allowed_senders
        .iter()
        .any(|c| c.owner && ids_match(channel, &c.id, sender_id))
    {
        return true;
    }
    policy.allowed_senders.len() == 1 && ids_match(channel, &policy.allowed_senders[0].id, sender_id)
}

pub fn set_sender_owner(channel: &str, sender_id: &str, owner: bool) -> Result<bool, String> {
    let mut cfg = Config::load();
    let policy = cfg
        .policy_mut(channel)
        .ok_or_else(|| format!("Channel {channel} is not configured."))?;
    let mut found = false;
    for c in &mut policy.allowed_senders {
        if ids_match(channel, &c.id, sender_id) {
            c.owner = owner;
            found = true;
        }
    }
    if found {
        cfg.save()?;
    }
    Ok(found)
}

pub fn add_contact(channel: &str, list: &str, raw_id: &str, label: &str, note: &str, mode: &str) -> Result<(), String> {
    let mut id = raw_id.trim().to_string();
    if id.is_empty() {
        return Err("Enter a phone number, user ID, or channel/group ID.".to_string());
    }
    if matches!(channel, "whatsapp" | "signal") && list != "groups" && !is_opaque_id(&id) {
        let digits = normalize_phone(&id);
        if digits.len() < 7 {
            return Err("Enter a full phone number with country code (e.g. +15551234567).".to_string());
        }
        id = if channel == "signal" { format!("+{digits}") } else { digits };
    }

    let mut cfg = Config::load();
    let policy = cfg
        .policy_mut(channel)
        .ok_or_else(|| format!("Connect {channel} first."))?;
    let label = label.trim().chars().take(60).collect::<String>();
    let note = note.trim().chars().take(120).collect::<String>();
    match list {
        "inbound" | "senders" => {
            let was_owner = policy
                .allowed_senders
                .iter()
                .find(|c| ids_match(channel, &c.id, &id))
                .map(|c| c.owner)
                .unwrap_or(false);
            policy.allowed_senders.retain(|c| !ids_match(channel, &c.id, &id));
            policy.allowed_senders.push(AllowedContact { id, label, note, owner: was_owner });
            // Adding an explicit inbound sender while in strict SelfOnly mode would silently drop
            // every message from them; upgrade to Allowlist (which keeps self-chat + allowed senders).
            if policy.dm_policy == DmPolicy::SelfOnly {
                policy.dm_policy = DmPolicy::Allowlist;
            }
        }
        "groups" => {
            policy.allowed_groups.retain(|c| !ids_match(channel, &c.id, &id));
            policy.allowed_groups.push(AllowedContact { id, label, note, owner: false });
        }
        "outbound" => {
            let clean_mode = if mode.eq_ignore_ascii_case("auto") { "auto" } else { "ask" }.to_string();
            policy.outbound_contacts.retain(|c| !ids_match(channel, &c.target, &id));
            policy.outbound_contacts.push(OutboundContact { target: id, label, note, mode: clean_mode });
        }
        _ => return Err("Unknown contact list.".to_string()),
    }
    cfg.save()
}

pub fn remove_contact(channel: &str, list: &str, target_id: &str) -> Result<bool, String> {
    let mut cfg = Config::load();
    let policy = cfg
        .policy_mut(channel)
        .ok_or_else(|| format!("Channel {channel} is not configured."))?;
    let removed = match list {
        "inbound" | "senders" => {
            let before = policy.allowed_senders.len();
            policy.allowed_senders.retain(|c| !ids_match(channel, &c.id, target_id));
            policy.allowed_senders.len() != before
        }
        "groups" => {
            let before = policy.allowed_groups.len();
            policy.allowed_groups.retain(|c| !ids_match(channel, &c.id, target_id));
            policy.allowed_groups.len() != before
        }
        "outbound" => {
            let before = policy.outbound_contacts.len();
            policy.outbound_contacts.retain(|c| !ids_match(channel, &c.target, target_id));
            policy.outbound_contacts.len() != before
        }
        _ => false,
    };
    cfg.save()?;
    Ok(removed)
}

pub fn approve_pair(pair_id: &str, also_outbound: bool) -> Result<PendingPair, String> {
    let pair = {
        let _g = STATE_LOCK.lock().unwrap();
        let mut st = load_side_state();
        let pos = st
            .pending_pairs
            .iter()
            .position(|p| p.id == pair_id || p.code == pair_id)
            .ok_or_else(|| "Pairing request not found or already handled.".to_string())?;
        let p = st.pending_pairs.remove(pos);
        save_side_state(&st);
        p
    };
    add_contact(&pair.channel, "inbound", &pair.sender_id, &pair.sender_name, "Approved via pairing", "ask")?;
    if also_outbound {
        let out_target = if !pair.reply_target.is_empty() {
            pair.reply_target.as_str()
        } else if pair.channel == "discord" {
            // Fallback for older PendingPair entries without reply_target
            return add_contact(&pair.channel, "outbound", &format!("user:{}", pair.sender_id), &pair.sender_name, "Approved via pairing", "ask").map(|()| pair);
        } else {
            pair.sender_id.as_str()
        };
        let _ = add_contact(&pair.channel, "outbound", out_target, &pair.sender_name, "Approved via pairing", "ask");
    }
    record_log(&pair.channel, "system", &pair.sender_id, &pair.sender_name, "Approved pairing request", true);
    Ok(pair)
}

pub fn deny_pair(pair_id: &str) -> Result<bool, String> {
    let _g = STATE_LOCK.lock().unwrap();
    let mut st = load_side_state();
    let before = st.pending_pairs.len();
    st.pending_pairs.retain(|p| p.id != pair_id && p.code != pair_id);
    save_side_state(&st);
    Ok(st.pending_pairs.len() != before)
}

// ---------- Daemon Hub, RPC & Supervisor ----------

struct ChannelHub {
    wa_live: Arc<AsyncMutex<Option<whatsapp::WaLive>>>,
    /// Dedicated WhatsApp notify using `notify_one()` (stored permit so wakeups are never dropped).
    wa_wake: Arc<TokioNotify>,
    wake: Arc<TokioNotify>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

static HUB: LazyLock<Mutex<Option<Arc<ChannelHub>>>> = LazyLock::new(|| Mutex::new(None));

fn hub() -> Option<Arc<ChannelHub>> {
    HUB.lock().unwrap().clone()
}

/// Stops all running channel listeners cleanly before daemon handover or shutdown so two daemons
/// never run WhatsApp (`440 connectionReplaced`) or Telegram (`409 Conflict`) concurrently.
pub async fn shutdown_all() {
    let old = HUB.lock().unwrap().take();
    if let Some(h) = old {
        if let Some(live) = h.wa_live.lock().await.as_ref() {
            live.stop();
        }
        h.wa_wake.notify_one();
        let handles: Vec<_> = std::mem::take(&mut *h.tasks.lock().unwrap());
        for t in handles {
            t.abort();
        }
        // Wait briefly for WhatsApp child process to exit cleanly before another daemon starts.
        for _ in 0..8 {
            if h.wa_live.lock().await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    // Only kill the bridge recorded by OUR daemon PID (never kill a newer daemon's bridge!).
    whatsapp::kill_bridge_for_daemon(std::process::id());
    clear_runtime_file();
}

/// Runs inside the background daemon for the lifetime of the service, supervising all channels.
pub async fn run_all(sessions: Sessions) {
    let h = Arc::new(ChannelHub {
        wa_live: Arc::new(AsyncMutex::new(None)),
        wa_wake: Arc::new(TokioNotify::new()),
        wake: Arc::new(TokioNotify::new()),
        tasks: Mutex::new(Vec::new()),
    });
    *HUB.lock().unwrap() = Some(h.clone());

    let spawned = vec![
        tokio::spawn(whatsapp::run(sessions.clone(), h.wa_live.clone(), h.wa_wake.clone())),
        tokio::spawn(telegram::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(discord::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(slack::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(matrix::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(mattermost::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(signal::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(irc::run(sessions.clone(), h.wake.clone())),
        tokio::spawn(zulip::run(sessions, h.wake.clone())),
    ];
    *h.tasks.lock().unwrap() = spawned;

    std::future::pending::<()>().await;
}

/// Handles a `Hello::Channel { action, payload }` RPC inside the daemon.
pub async fn handle_rpc(action: &str, payload: Value) -> Result<Value, String> {
    let h = hub();
    match action {
        "status" => Ok(json!(load_runtime_map())),
        "reload" => {
            if let Some(h) = h {
                h.wa_wake.notify_one();
                h.wake.notify_waiters();
            }
            Ok(json!({ "reloaded": true }))
        }
        "wa_start_link" => {
            let folder = payload
                .get("folder")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(home_dir);
            let fresh = payload.get("fresh").and_then(Value::as_bool).unwrap_or(false);
            if fresh {
                // Temporarily disable, stop any running bridge (ours AND any orphaned bridge.mjs),
                // reliably wipe auth, THEN re-enable and wake WhatsApp immediately!
                if let Some(h) = &h {
                    let mut cfg = Config::load();
                    if let Some(wa) = cfg.whatsapp.as_mut() {
                        wa.enabled = false;
                        wa.linked_phone = None;
                        wa.linked_name = None;
                        let _ = cfg.save();
                    }
                    if let Some(live) = h.wa_live.lock().await.as_ref() {
                        live.stop();
                    }
                    h.wa_wake.notify_one();
                    for _ in 0..40 {
                        if h.wa_live.lock().await.is_none() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                whatsapp::kill_stale_bridge_processes();
                whatsapp::wipe_auth_dir_reliably()?;
                set_runtime("whatsapp", ChannelRuntime {
                    state: "starting".to_string(),
                    detail: "Starting fresh WhatsApp QR session…".to_string(),
                    ..Default::default()
                });
            } else {
                // Reconnect saved session: ensure no orphaned bridge holds the session before starting.
                if let Some(h) = &h {
                    if h.wa_live.lock().await.is_none() {
                        whatsapp::kill_stale_bridge_processes();
                    }
                }
                update_runtime("whatsapp", |rt| {
                    if rt.state == "off" || rt.state == "error" {
                        rt.state = "starting".to_string();
                        rt.detail = "Connecting to WhatsApp…".to_string();
                    }
                });
            }
            wa_enable_qr(&folder)?;
            if let Some(h) = h {
                h.wa_wake.notify_one();
            }
            Ok(json!({ "started": true }))
        }
        "wa_request_pair_code" => {
            let phone = payload.get("phone").and_then(Value::as_str).unwrap_or("");
            let folder = payload
                .get("folder")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(home_dir);
            // If old unconnected auth exists, wipe it cleanly first so requestPairingCode succeeds.
            let already_linked = Config::load().whatsapp.as_ref().is_some_and(|w| w.linked_phone.is_some());
            if !already_linked && (whatsapp::has_saved_auth() || whatsapp::wa_auth_dir().join("creds.json").is_file()) {
                if let Some(h) = &h {
                    if let Some(live) = h.wa_live.lock().await.as_ref() {
                        live.stop();
                    }
                    h.wa_wake.notify_one();
                    for _ in 0..30 {
                        if h.wa_live.lock().await.is_none() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                whatsapp::kill_stale_bridge_processes();
                let _ = whatsapp::wipe_auth_dir_reliably();
            }
            wa_enable_qr(&folder)?;
            let h = h.ok_or_else(|| "Background service is not ready.".to_string())?;
            h.wa_wake.notify_one();
            for _ in 0..50 {
                if let Some(live) = h.wa_live.lock().await.clone() {
                    live.request_pair_code(phone)?;
                    return Ok(json!({ "requested": true }));
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err("WhatsApp bridge is still starting or installing. Wait a moment and try again.".to_string())
        }
        "wa_list_groups" => {
            if let Some(h) = h {
                if let Some(live) = h.wa_live.lock().await.clone() {
                    live.list_groups();
                }
            }
            Ok(json!({ "ok": true }))
        }
        "wa_disconnect" => {
            if let Some(h) = &h {
                if let Some(live) = h.wa_live.lock().await.clone() {
                    live.logout();
                    for _ in 0..30 {
                        if h.wa_live.lock().await.is_none() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
            whatsapp::kill_stale_bridge_processes();
            whatsapp::wipe_and_disable()?;
            set_runtime("whatsapp", ChannelRuntime::off());
            if let Some(h) = h {
                h.wa_wake.notify_one();
            }
            Ok(json!({ "disconnected": true }))
        }
        "pair_approve" => {
            let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
            let also_outbound = payload.get("also_outbound").and_then(Value::as_bool).unwrap_or(false);
            let pair = approve_pair(id, also_outbound)?;
            let target = if !pair.reply_target.is_empty() {
                pair.reply_target.clone()
            } else if pair.channel == "discord" {
                format!("user:{}", pair.sender_id)
            } else {
                pair.sender_id.clone()
            };
            let _ = deliver_raw(
                &pair.channel,
                &target,
                "Approved! You can now send tasks to LS Code. Send /help to see commands.",
            )
            .await;
            Ok(json!({ "sender_name": pair.sender_name, "sender_id": pair.sender_id, "channel": pair.channel }))
        }
        "pair_deny" => {
            let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
            let removed = deny_pair(id)?;
            Ok(json!({ "removed": removed }))
        }
        "clear_log" => {
            clear_log();
            Ok(json!({ "cleared": true }))
        }
        "send_outbound" => {
            let raw_ch = payload.get("channel").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
            let channel = if raw_ch == "notify" { "webhook".to_string() } else { raw_ch };
            let target = payload.get("target").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let message = payload.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let mut messages: Vec<String> = payload
                .get("messages")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mut files: Vec<PathBuf> = payload
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(single_file) = payload
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
            {
                if !files.contains(&single_file) {
                    files.insert(0, single_file);
                }
            }
            let voice_text = payload
                .get("voice_text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let voice_name = payload
                .get("voice_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let bypass_check = payload.get("bypass_policy").and_then(Value::as_bool).unwrap_or(false);
            let count_daily = payload.get("count_daily").and_then(Value::as_bool).unwrap_or(!bypass_check);
            if message.is_empty() && messages.is_empty() && files.is_empty() && voice_text.is_none() {
                return Err("Message text, file attachment, or voice_text is required.".to_string());
            }
            let resolved_target = if bypass_check {
                target
            } else {
                match check_outbound(&channel, &target) {
                    OutboundDecision::AllowAuto { resolved_target, .. } => resolved_target,
                    OutboundDecision::AskUser { label, .. } => {
                        return Err(format!("Sending to {label} requires explicit user confirmation."));
                    }
                    OutboundDecision::Denied(reason) => return Err(reason),
                }
            };
            // Attach `message` as caption on the first file when there are files and no separate `messages` array;
            // otherwise prepend `message` to `messages` so every piece arrives cleanly in natural order.
            let mut first_file_caption = String::new();
            if !message.is_empty() {
                if !files.is_empty() && messages.is_empty() && message.chars().count() <= 900 {
                    first_file_caption = message.clone();
                } else {
                    messages.insert(0, message.clone());
                }
            }
            let mut items_sent = 0usize;
            for (idx, m) in messages.iter().enumerate() {
                if idx > 0 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                deliver_raw(&channel, &resolved_target, m).await?;
                items_sent += 1;
            }
            for (idx, fpath) in files.iter().enumerate() {
                if items_sent > 0 {
                    tokio::time::sleep(Duration::from_millis(220)).await;
                }
                let cap = if idx == 0 { first_file_caption.as_str() } else { "" };
                deliver_file_raw(&channel, &resolved_target, fpath, cap).await?;
                items_sent += 1;
            }
            if let Some(ref vtext) = voice_text {
                if items_sent > 0 {
                    tokio::time::sleep(Duration::from_millis(220)).await;
                }
                deliver_voice_raw(&channel, &resolved_target, vtext, voice_name.as_deref()).await?;
                items_sent += 1;
            }
            if count_daily {
                bump_daily_outbound(&channel);
            }
            Ok(json!({
                "sent": true,
                "items_sent": items_sent,
                "channel": channel,
                "target": resolved_target,
                "files": files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "voice": voice_text.is_some(),
            }))
        }
        other => Err(format!("Unknown channel action \"{other}\".")),
    }
}

/// Sends an already-authorized multimodal payload (text/multiple messages, images/files, and/or
/// spoken PTT voice note) from an agent tool call.
pub async fn send_from_tool_rich(
    channel: &str,
    resolved_target: &str,
    message: &str,
    messages: &[String],
    files: &[PathBuf],
    voice_text: Option<&str>,
    voice_name: Option<&str>,
) -> Result<String, String> {
    let ch = if channel.eq_ignore_ascii_case("notify") { "webhook" } else { channel };
    let payload = json!({
        "channel": ch,
        "target": resolved_target,
        "message": message,
        "messages": messages,
        "files": files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "voice_text": voice_text,
        "voice_name": voice_name,
        "bypass_policy": true,
        "count_daily": true,
    });
    let mut parts_desc: Vec<String> = Vec::new();
    let msg_count = messages.len() + usize::from(!message.trim().is_empty() && (files.is_empty() || !messages.is_empty()));
    if msg_count > 1 {
        parts_desc.push(format!("{msg_count} messages"));
    } else if !message.trim().is_empty() || !messages.is_empty() {
        parts_desc.push("text".to_string());
    }
    if files.len() == 1 {
        let name = files[0].file_name().and_then(|n| n.to_str()).unwrap_or("file");
        parts_desc.push(format!("attachment \"{name}\""));
    } else if files.len() > 1 {
        parts_desc.push(format!("{} attachments", files.len()));
    }
    if voice_text.is_some() {
        parts_desc.push("voice note".to_string());
    }
    let summary = if parts_desc.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts_desc.join(" + "))
    };
    if hub().is_some() {
        handle_rpc("send_outbound", payload).await?;
        return Ok(format!("Sent via {ch} to {resolved_target}{summary}."));
    }
    if crate::daemon::is_running_sync() {
        crate::daemon::channel_rpc("send_outbound", payload, false).await?;
        return Ok(format!("Sent via {ch} to {resolved_target}{summary}."));
    }
    if ch == "whatsapp" && Config::load().whatsapp.is_some_and(|w| w.mode == WhatsAppMode::Qr) {
        return Err("WhatsApp QR mode requires LS Code's background service to be running.".to_string());
    }
    let mut msgs = messages.to_vec();
    let mut first_cap = String::new();
    if !message.trim().is_empty() {
        if !files.is_empty() && msgs.is_empty() && message.chars().count() <= 900 {
            first_cap = message.trim().to_string();
        } else {
            msgs.insert(0, message.trim().to_string());
        }
    }
    for m in &msgs {
        deliver_raw(ch, resolved_target, m).await?;
    }
    for (idx, fpath) in files.iter().enumerate() {
        let cap = if idx == 0 { first_cap.as_str() } else { "" };
        deliver_file_raw(ch, resolved_target, fpath, cap).await?;
    }
    if let Some(vt) = voice_text {
        deliver_voice_raw(ch, resolved_target, vt, voice_name).await?;
    }
    bump_daily_outbound(ch);
    Ok(format!("Sent via {ch} to {resolved_target}{summary}."))
}

/// Synthesizes a natural spoken TTS voice note and delivers it as a native PTT voice note
/// over WhatsApp or Telegram (or as an audio attachment on other file-capable channels).
pub async fn deliver_voice_raw(
    channel: &str,
    target: &str,
    text: &str,
    voice_override: Option<&str>,
) -> Result<(), String> {
    let spoken = text.trim();
    if spoken.is_empty() {
        return Err("Voice note text cannot be empty.".to_string());
    }
    if channel == "whatsapp" {
        if let Some(h) = hub() {
            if let Some(live) = h.wa_live.lock().await.clone() {
                live.recording(target, true);
            }
        }
    }
    let synthesized = crate::voice::tts::synthesize_voice_note_file(spoken, voice_override).await;
    let res = match synthesized {
        Ok((vpath, audio)) => {
            let send_res = match channel {
                "whatsapp" => {
                    let cfg = Config::load();
                    let wa = cfg.whatsapp.ok_or_else(|| "WhatsApp is not configured.".to_string())?;
                    match wa.mode {
                        WhatsAppMode::Qr => {
                            let h = hub().ok_or_else(|| "WhatsApp requires LS Code's background service.".to_string())?;
                            let live = h
                                .wa_live
                                .lock()
                                .await
                                .clone()
                                .ok_or_else(|| "WhatsApp is not currently connected. Open Channels → WhatsApp.".to_string())?;
                            let r = live.send_voice(target, &vpath, &audio.mime_type, audio.is_opus_ogg).await;
                            live.recording(target, false);
                            r
                        }
                        WhatsAppMode::CloudApi => whatsapp::cloud_send_file(&wa.cloud_phone_id, target, &vpath, "").await,
                    }
                }
                "telegram" => telegram::send_voice_to(target, &vpath, &audio.mime_type, audio.is_opus_ogg).await,
                other => deliver_file_raw(other, target, &vpath, "").await,
            };
            let note = format!("[Voice note ({}, {}s)]", audio.voice_name, audio.duration_seconds);
            record_log(channel, "out", target, target, &note, send_res.is_ok());
            let _ = tokio::fs::remove_file(&vpath).await;
            if send_res.is_ok() {
                // Prevent the end-of-turn handler from double-sending a second voice note to this peer!
                media::clear_voice_reply_trigger(channel, target);
            }
            send_res
        }
        Err(e) => {
            if channel == "whatsapp" {
                if let Some(h) = hub() {
                    if let Some(live) = h.wa_live.lock().await.clone() {
                        live.recording(target, false);
                    }
                }
            }
            record_log(channel, "out", target, target, &format!("Voice note synthesis failed: {e}"), false);
            Err(e)
        }
    };
    res
}

/// Delivers a local file attachment (image, PDF, code file, audio, video) over a connected channel.
pub async fn deliver_file_raw(channel: &str, target: &str, path: &Path, caption: &str) -> Result<(), String> {
    match channel {
        "whatsapp" => {
            let cfg = Config::load();
            let wa = cfg.whatsapp.ok_or_else(|| "WhatsApp is not configured.".to_string())?;
            match wa.mode {
                WhatsAppMode::Qr => {
                    let h = hub().ok_or_else(|| "WhatsApp requires LS Code's background service.".to_string())?;
                    let live = h
                        .wa_live
                        .lock()
                        .await
                        .clone()
                        .ok_or_else(|| "WhatsApp is not currently connected. Open Channels → WhatsApp.".to_string())?;
                    let res = live.send_file(target, path, caption).await;
                    let note = format!(
                        "[file: {}]{}",
                        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
                        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
                    );
                    record_log("whatsapp", "out", target, target, &note, res.is_ok());
                    res
                }
                WhatsAppMode::CloudApi => {
                    let res = whatsapp::cloud_send_file(&wa.cloud_phone_id, target, path, caption).await;
                    let note = format!(
                        "[file: {}]{}",
                        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
                        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
                    );
                    record_log("whatsapp", "out", target, target, &note, res.is_ok());
                    res
                }
            }
        }
        "telegram" => telegram::send_file_to(target, path, caption).await,
        "discord" => discord::send_file_to(target, path, caption).await,
        "slack" => slack::send_file_to(target, path, caption).await,
        "matrix" => matrix::send_file_to(target, path, caption).await,
        "mattermost" => mattermost::send_file_to(target, path, caption).await,
        "signal" => signal::send_file_to(target, path, caption).await,
        other => Err(format!(
            "File attachments are supported on WhatsApp (QR), Telegram, Discord, Slack, Matrix, Mattermost, and Signal (not {other})."
        )),
    }
}

/// Delivers a message directly over the live channel transport (used inside daemon AND fallback standalone).
pub async fn deliver_raw(channel: &str, target: &str, message: &str) -> Result<(), String> {
    match channel {
        "whatsapp" => {
            let cfg = Config::load();
            let wa = cfg.whatsapp.ok_or_else(|| "WhatsApp is not configured.".to_string())?;
            match wa.mode {
                WhatsAppMode::CloudApi => {
                    let res = whatsapp::cloud_send(&wa.cloud_phone_id, target, message).await;
                    record_log("whatsapp", "out", target, target, message, res.is_ok());
                    res
                }
                WhatsAppMode::Qr => {
                    let h = hub().ok_or_else(|| "WhatsApp requires LS Code's background service.".to_string())?;
                    let live = h
                        .wa_live
                        .lock()
                        .await
                        .clone()
                        .ok_or_else(|| "WhatsApp is not currently connected. Open Channels → WhatsApp.".to_string())?;
                    let res = live.send_text(target, message).await;
                    record_log("whatsapp", "out", target, target, message, res.is_ok());
                    res
                }
            }
        }
        "telegram" => telegram::send_to(target, message).await,
        "discord" => discord::send_to(target, message).await,
        "slack" => slack::send_to(target, message).await,
        "matrix" => matrix::send_to(target, message).await,
        "mattermost" => mattermost::send_to(target, message).await,
        "signal" => signal::send_to(target, message).await,
        "teams" => teams::send_to(target, message).await,
        "gchat" => gchat::send_to(target, message).await,
        "irc" => irc::send_to(target, message).await,
        "zulip" => zulip::send_to(target, message).await,
        "webhook" | "notify" => webhooks::send_named(target, "message", "", message).await.map(|_| ()),
        _ => Err(format!("Unsupported channel \"{channel}\".")),
    }
}

// ---------- Backward-Compatible Wrappers & Public Helpers ----------

pub async fn telegram_connect(token: &str, folder: &Path) -> Result<(String, String), String> {
    telegram::connect(token, folder).await
}

pub fn telegram_new_code() -> Result<(String, String), String> {
    telegram::new_code()
}

pub fn telegram_off() -> Result<bool, String> {
    telegram::disconnect()
}

pub fn notify_add(name: &str, url: &str) -> Result<NotifyKind, String> {
    webhooks::notify_add(name, url)
}

pub fn notify_remove(name: &str) -> Result<bool, String> {
    webhooks::notify_remove(name)
}

pub async fn notify_all(status: &str, folder: &str, summary: &str) -> Vec<String> {
    webhooks::notify_all(status, folder, summary).await
}

/// Sends a system alert (from Crew, Schedules, or Workflows) to alert-enabled connected channels & subscribed webhooks.
pub async fn tell(text: &str) {
    let kind = if text.starts_with("Scheduled task") {
        "schedule"
    } else if text.starts_with("Workflow ") {
        "workflow"
    } else {
        "crew"
    };
    tell_kind(kind, text).await;
}

/// Routes a schedule/workflow run result to explicit per-job/workflow channel targets (filtered by
/// `Always`/`Success`/`Failure`), falling back to broadcast `tell_kind` when no explicit targets are configured.
pub async fn deliver_targets(
    targets: &[crate::schedule::DeliveryTarget],
    ok: bool,
    fallback_kind: &str,
    text: &str,
) {
    if targets.is_empty() {
        tell_kind(fallback_kind, text).await;
        return;
    }
    for t in targets {
        let should_send = match t.on {
            crate::schedule::DeliveryOn::Always => true,
            crate::schedule::DeliveryOn::Success => ok,
            crate::schedule::DeliveryOn::Failure => !ok,
        };
        if !should_send {
            continue;
        }
        let ch = t.channel.trim().to_ascii_lowercase();
        let dest = t.target.trim();
        if ch.is_empty() {
            continue;
        }
        if ch == "all" || ch == "alerts" {
            tell_kind(fallback_kind, text).await;
        } else {
            let resolved = if dest.is_empty() { "default" } else { dest };
            let _ = deliver_raw(&ch, resolved, text).await;
        }
    }
}

/// Picks the best recipient target for Crew & Schedule alerts (`send_alerts`) on a channel.
pub(crate) fn resolve_alert_target(channel: &str, policy: &ChannelPolicy, primary: Option<&str>) -> Option<String> {
    if let Some(p) = primary.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    if let Some(out) = policy.outbound_contacts.first().map(|c| c.target.trim()).filter(|s| !s.is_empty()) {
        return Some(out.to_string());
    }
    if let Some(grp) = policy.allowed_groups.first().map(|g| g.id.trim()).filter(|s| !s.is_empty()) {
        return Some(grp.to_string());
    }
    policy.allowed_senders.first().map(|s| s.id.trim()).filter(|s| !s.is_empty()).map(|id| {
        if matches!(channel, "discord" | "mattermost") && !id.starts_with("user:") && !id.starts_with("dm:") {
            format!("user:{id}")
        } else {
            id.to_string()
        }
    })
}

pub async fn tell_kind(event_kind: &str, text: &str) {
    let cfg = Config::load();
    if let Some(t) = &cfg.telegram {
        if t.enabled && t.policy.send_alerts && !in_quiet_hours(&t.policy.quiet_start, &t.policy.quiet_end) {
            let primary = t.chat_id.map(|c| c.to_string());
            if let Some(chat) = resolve_alert_target("telegram", &t.policy, primary.as_deref()) {
                let _ = telegram::send_to(&chat, text).await;
            }
        }
    }
    if let Some(w) = &cfg.whatsapp {
        if w.enabled && w.policy.send_alerts && !in_quiet_hours(&w.policy.quiet_start, &w.policy.quiet_end) {
            let primary = if w.self_chat && w.mode == WhatsAppMode::Qr {
                w.linked_phone.as_deref()
            } else {
                None
            };
            if let Some(target) = resolve_alert_target("whatsapp", &w.policy, primary) {
                let _ = deliver_raw("whatsapp", &target, text).await;
            }
        }
    }
    if let Some(d) = &cfg.discord {
        if d.enabled && d.policy.send_alerts && !in_quiet_hours(&d.policy.quiet_start, &d.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("discord", &d.policy, None) {
                let _ = discord::send_to(&target, text).await;
            }
        }
    }
    if let Some(s) = &cfg.slack {
        if s.enabled && s.policy.send_alerts && !in_quiet_hours(&s.policy.quiet_start, &s.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("slack", &s.policy, None) {
                let _ = slack::send_to(&target, text).await;
            }
        }
    }
    if let Some(m) = &cfg.matrix {
        if m.enabled && m.policy.send_alerts && !in_quiet_hours(&m.policy.quiet_start, &m.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("matrix", &m.policy, None) {
                let _ = matrix::send_to(&target, text).await;
            }
        }
    }
    if let Some(m) = &cfg.mattermost {
        if m.enabled && m.policy.send_alerts && !in_quiet_hours(&m.policy.quiet_start, &m.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("mattermost", &m.policy, None) {
                let _ = mattermost::send_to(&target, text).await;
            }
        }
    }
    if let Some(s) = &cfg.signal {
        if s.enabled && s.policy.send_alerts && !in_quiet_hours(&s.policy.quiet_start, &s.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("signal", &s.policy, Some(&s.phone_number)) {
                let _ = signal::send_to(&target, text).await;
            }
        }
    }
    if let Some(t) = &cfg.teams {
        if t.enabled && t.has_webhook && t.policy.send_alerts && !in_quiet_hours(&t.policy.quiet_start, &t.policy.quiet_end) {
            let _ = teams::send_to("default", text).await;
        }
    }
    if let Some(g) = &cfg.gchat {
        if g.enabled && g.has_webhook && g.policy.send_alerts && !in_quiet_hours(&g.policy.quiet_start, &g.policy.quiet_end) {
            let _ = gchat::send_to("default", text).await;
        }
    }
    if let Some(i) = &cfg.irc {
        if i.enabled && i.policy.send_alerts && !in_quiet_hours(&i.policy.quiet_start, &i.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("irc", &i.policy, i.channels.first().map(String::as_str)) {
                let _ = irc::send_to(&target, text).await;
            }
        }
    }
    if let Some(z) = &cfg.zulip {
        if z.enabled && z.policy.send_alerts && !in_quiet_hours(&z.policy.quiet_start, &z.policy.quiet_end) {
            if let Some(target) = resolve_alert_target("zulip", &z.policy, None) {
                let _ = zulip::send_to(&target, text).await;
            }
        }
    }
    if cfg.notify.iter().any(|n| webhooks::matches_event(n, event_kind)) {
        let _ = webhooks::notify_all(event_kind, "", text).await;
    }
}

/// Called when a task finishes. Short successful tasks stay quiet.
pub fn task_finished(cwd: &Path, status: &'static str, summary: String, took: Duration) {
    if (took.as_secs() < NOTIFY_MIN_SECS && status == "done") || status == "stopped" || Config::load().notify.is_empty() {
        return;
    }
    let folder = cwd.display().to_string();
    tokio::spawn(async move {
        webhooks::notify_all(status, &folder, &summary).await;
    });
}

/// Rich sanitized view for LS Code's desktop Channels hub (`manage::data("channels", ...)`).
/// Never includes bot tokens, access tokens, or webhook URLs.
pub fn view(cwd: &Path) -> Value {
    let cfg = Config::load();
    let rt = load_runtime_map();
    let side = {
        let _g = STATE_LOCK.lock().unwrap();
        load_side_state()
    };
    let node_ver = whatsapp::node_version();
    let (stt_backend, stt_label) = media::stt_backend_status();
    let today = today_key();
    let sent_today = |ch: &str| -> u32 {
        side.daily_sent.get(ch).filter(|(d, _)| *d == today).map(|(_, n)| *n).unwrap_or(0)
    };
    let policy_json = |ch: &str, p: &ChannelPolicy| -> Value {
        json!({
            "folder": p.folder,
            "permission_mode": p.permission_mode,
            "dm_policy": p.dm_policy,
            "group_policy": p.group_policy,
            "trigger_prefix": p.trigger_prefix,
            "allowed_senders": p.allowed_senders,
            "allowed_groups": p.allowed_groups,
            "outbound_policy": p.outbound_policy,
            "outbound_contacts": p.outbound_contacts,
            "daily_outbound_limit": p.daily_outbound_limit,
            "sent_today": sent_today(ch),
            "quiet_start": p.quiet_start,
            "quiet_end": p.quiet_end,
            "send_alerts": p.send_alerts,
        })
    };

    let wa_rt = match &cfg.whatsapp {
        Some(w) if w.enabled && w.mode == WhatsAppMode::CloudApi => ChannelRuntime {
            state: "connected".to_string(),
            detail: format!("WhatsApp Business Cloud API (Phone ID {})", w.cloud_phone_id),
            linked_as: Some(format!("Cloud API #{}", w.cloud_phone_id)),
            ..Default::default()
        },
        _ => rt.get("whatsapp").cloned().unwrap_or_else(ChannelRuntime::off),
    };
    let tg_rt = rt.get("telegram").cloned().unwrap_or_else(ChannelRuntime::off);
    let dc_rt = rt.get("discord").cloned().unwrap_or_else(ChannelRuntime::off);
    let sl_rt = rt.get("slack").cloned().unwrap_or_else(ChannelRuntime::off);
    let mx_rt = rt.get("matrix").cloned().unwrap_or_else(ChannelRuntime::off);
    let mm_rt = rt.get("mattermost").cloned().unwrap_or_else(ChannelRuntime::off);
    let sg_rt = rt.get("signal").cloned().unwrap_or_else(ChannelRuntime::off);
    let tm_rt = rt.get("teams").cloned().unwrap_or_else(|| {
        if cfg.teams.as_ref().is_some_and(|t| t.enabled) {
            ChannelRuntime { state: "connected".into(), detail: "Webhook ready (/v1/channels/teams/events)".into(), ..Default::default() }
        } else {
            ChannelRuntime::off()
        }
    });
    let gc_rt = rt.get("gchat").cloned().unwrap_or_else(|| {
        if cfg.gchat.as_ref().is_some_and(|g| g.enabled) {
            ChannelRuntime { state: "connected".into(), detail: "Webhook ready (/v1/channels/gchat/events)".into(), ..Default::default() }
        } else {
            ChannelRuntime::off()
        }
    });
    let ir_rt = rt.get("irc").cloned().unwrap_or_else(ChannelRuntime::off);
    let zl_rt = rt.get("zulip").cloned().unwrap_or_else(ChannelRuntime::off);

    let live_count = [&wa_rt, &tg_rt, &dc_rt, &sl_rt, &mx_rt, &mm_rt, &sg_rt, &tm_rt, &gc_rt, &ir_rt, &zl_rt]
        .iter()
        .filter(|r| r.state == "connected")
        .count();

    let (media_files, media_bytes) = media::media_cache_stats();
    let saved_peers = session_bridge::saved_peer_count();
    let daemon_running = crate::daemon::is_running_sync();
    let node_ok = node_ver
        .as_deref()
        .and_then(|v| v.trim_start_matches('v').split('.').next()?.parse::<u32>().ok())
        .is_some_and(|m| m >= 20);
    let mut health_issues: Vec<String> = Vec::new();
    let mut check_view_ch = |name: &str, enabled: bool, p: &ChannelPolicy, r: &ChannelRuntime, primary: Option<&str>| {
        if !enabled {
            return;
        }
        if !p.folder.trim().is_empty() && !Path::new(p.folder.trim()).is_dir() {
            health_issues.push(format!("{name}: workspace folder not found ({})", p.folder));
        }
        if p.send_alerts && resolve_alert_target(name, p, primary).is_none() {
            health_issues.push(format!("{name}: Crew & Schedule alerts enabled, but no recipient target is set"));
        }
        if r.state == "error" && !r.detail.is_empty() {
            health_issues.push(format!("{name}: {}", r.detail));
        }
    };
    if let Some(w) = &cfg.whatsapp {
        let pri = if w.self_chat && w.mode == WhatsAppMode::Qr { w.linked_phone.as_deref() } else { None };
        check_view_ch("WhatsApp", w.enabled, &w.policy, &wa_rt, pri);
    }
    if let Some(t) = &cfg.telegram {
        let pri = t.chat_id.map(|id| id.to_string());
        check_view_ch("Telegram", t.enabled, &t.policy, &tg_rt, pri.as_deref());
    }
    if let Some(d) = &cfg.discord {
        check_view_ch("Discord", d.enabled, &d.policy, &dc_rt, None);
    }
    if let Some(s) = &cfg.slack {
        check_view_ch("Slack", s.enabled, &s.policy, &sl_rt, None);
    }
    if let Some(m) = &cfg.matrix {
        check_view_ch("Matrix", m.enabled, &m.policy, &mx_rt, None);
    }
    if let Some(m) = &cfg.mattermost {
        check_view_ch("Mattermost", m.enabled, &m.policy, &mm_rt, None);
    }
    if let Some(s) = &cfg.signal {
        check_view_ch("Signal", s.enabled, &s.policy, &sg_rt, Some(&s.phone_number));
    }

    json!({
        "cwd": cwd.display().to_string(),
        "node_version": node_ver,
        "stt": {
            "ready": stt_backend != "none",
            "backend": stt_backend,
            "label": stt_label,
        },
        "health": {
            "daemon_running": daemon_running,
            "node_ok": node_ok,
            "node_version": node_ver,
            "saved_peers": saved_peers,
            "media_files": media_files,
            "media_bytes": media_bytes,
            "media_size": media::format_size(media_bytes),
            "issues": health_issues,
        },
        "live_count": live_count,
        "pending_count": side.pending_pairs.len(),
        "whatsapp": {
            "configured": cfg.whatsapp.as_ref().is_some_and(|w| w.enabled || w.linked_phone.is_some()),
            "enabled": cfg.whatsapp.as_ref().is_some_and(|w| w.enabled),
            "mode": cfg.whatsapp.as_ref().map(|w| w.mode).unwrap_or(WhatsAppMode::Qr),
            "linked_phone": cfg.whatsapp.as_ref().and_then(|w| w.linked_phone.clone()),
            "linked_name": cfg.whatsapp.as_ref().and_then(|w| w.linked_name.clone()),
            "self_chat": cfg.whatsapp.as_ref().map(|w| w.self_chat).unwrap_or(true),
            "read_receipts": cfg.whatsapp.as_ref().map(|w| w.read_receipts).unwrap_or(true),
            "typing_indicator": cfg.whatsapp.as_ref().map(|w| w.typing_indicator).unwrap_or(true),
            "cloud_phone_id": cfg.whatsapp.as_ref().map(|w| w.cloud_phone_id.clone()).unwrap_or_default(),
            "has_auth": whatsapp::has_saved_auth(),
            "policy": policy_json("whatsapp", &cfg.whatsapp.as_ref().map(|w| w.policy.clone()).unwrap_or_else(|| WhatsAppConfig::default_with_folder(cwd).policy)),
            "runtime": wa_rt,
        },
        "telegram": cfg.telegram.as_ref().map(|t| json!({
            "bot": t.bot,
            "chat": t.chat_name,
            "chat_id": t.chat_id,
            "paired": t.chat_id.is_some(),
            "folder": if t.policy.folder.is_empty() { &t.folder } else { &t.policy.folder },
            "code": t.pair_code.clone().filter(|_| t.pair_expires > now()),
            "pair_expires": t.pair_expires,
            "enabled": t.enabled,
            "policy": policy_json("telegram", &t.policy),
            "runtime": tg_rt,
        })),
        "discord": cfg.discord.as_ref().map(|d| json!({
            "enabled": d.enabled,
            "bot_name": d.bot_name,
            "bot_id": d.bot_id,
            "thread_replies": d.thread_replies,
            "policy": policy_json("discord", &d.policy),
            "runtime": dc_rt,
        })),
        "slack": cfg.slack.as_ref().map(|s| json!({
            "enabled": s.enabled,
            "bot_name": s.bot_name,
            "team_name": s.team_name,
            "thread_replies": s.thread_replies,
            "policy": policy_json("slack", &s.policy),
            "runtime": sl_rt,
        })),
        "matrix": cfg.matrix.as_ref().map(|m| json!({
            "enabled": m.enabled,
            "homeserver": m.homeserver,
            "user_id": m.user_id,
            "auto_join_allowed": m.auto_join_allowed,
            "policy": policy_json("matrix", &m.policy),
            "runtime": mx_rt,
        })),
        "mattermost": cfg.mattermost.as_ref().map(|m| json!({
            "enabled": m.enabled,
            "server_url": m.server_url,
            "username": m.username,
            "thread_replies": m.thread_replies,
            "policy": policy_json("mattermost", &m.policy),
            "runtime": mm_rt,
        })),
        "signal": cfg.signal.as_ref().map(|s| json!({
            "enabled": s.enabled,
            "api_url": s.api_url,
            "phone_number": s.phone_number,
            "policy": policy_json("signal", &s.policy),
            "runtime": sg_rt,
        })),
        "teams": cfg.teams.as_ref().map(|t| json!({
            "enabled": t.enabled,
            "bot_name": t.bot_name,
            "has_hmac": t.has_hmac,
            "has_webhook": t.has_webhook,
            "policy": policy_json("teams", &t.policy),
            "runtime": tm_rt,
        })),
        "gchat": cfg.gchat.as_ref().map(|g| json!({
            "enabled": g.enabled,
            "space_name": g.space_name,
            "has_token": g.has_token,
            "has_webhook": g.has_webhook,
            "policy": policy_json("gchat", &g.policy),
            "runtime": gc_rt,
        })),
        "irc": cfg.irc.as_ref().map(|i| json!({
            "enabled": i.enabled,
            "server": i.server,
            "port": i.port,
            "use_tls": i.use_tls,
            "nick": i.nick,
            "channels": i.channels,
            "policy": policy_json("irc", &i.policy),
            "runtime": ir_rt,
        })),
        "zulip": cfg.zulip.as_ref().map(|z| json!({
            "enabled": z.enabled,
            "site_url": z.site_url,
            "bot_email": z.bot_email,
            "bot_name": z.bot_name,
            "policy": policy_json("zulip", &z.policy),
            "runtime": zl_rt,
        })),
        "notify": cfg.notify.iter().map(|n| json!({
            "name": n.name,
            "kind": format!("{:?}", n.kind),
            "kind_label": webhooks::kind_label(n.kind),
            "events": n.events,
            "allow_ai_send": n.allow_ai_send,
            "note": n.note,
        })).collect::<Vec<_>>(),
        "pending_pairs": side.pending_pairs,
        "log": side.log.into_iter().rev().take(60).collect::<Vec<_>>(),
    })
}

/// Summary printed by `/channel` in TUI and `lscode channels status` in CLI.
pub fn describe() -> String {
    let cfg = Config::load();
    let rt = load_runtime_map();
    let mut s = String::from("Channels (all run locally on this computer; credentials stay in your OS keychain)\n");

    match &cfg.whatsapp {
        Some(w) if w.enabled => {
            let st = if w.mode == WhatsAppMode::CloudApi {
                "connected"
            } else {
                rt.get("whatsapp").map(|r| r.state.as_str()).unwrap_or("configured")
            };
            let who = w.linked_phone.as_deref().map(|p| format!("+{p}")).unwrap_or_else(|| {
                if w.mode == WhatsAppMode::CloudApi { format!("Cloud API #{}", w.cloud_phone_id) } else { "linking...".to_string() }
            });
            s.push_str(&format!("  WhatsApp        {who} · {st} · {} outbound contacts\n", w.policy.outbound_contacts.len()));
        }
        _ => s.push_str("  WhatsApp        not linked  (run: lscode channels whatsapp pair)\n"),
    }
    match &cfg.telegram {
        None => s.push_str("  Telegram        not set up\n"),
        Some(t) if t.chat_id.is_some() => s.push_str(&format!(
            "  Telegram        @{} · paired with {} · tasks run in {}\n",
            t.bot,
            t.chat_name.as_deref().unwrap_or("your chat"),
            if t.policy.folder.is_empty() { &t.folder } else { &t.policy.folder }
        )),
        Some(t) if t.pair_code.is_some() && now() < t.pair_expires => s.push_str(&format!(
            "  Telegram        @{} · waiting for /pair {}\n",
            t.bot,
            t.pair_code.as_deref().unwrap_or("")
        )),
        Some(t) => s.push_str(&format!("  Telegram        @{} · pairing code expired; run /channel telegram pair\n", t.bot)),
    }
    match &cfg.discord {
        Some(d) if d.enabled => s.push_str(&format!("  Discord         {} · {}\n", d.bot_name, rt.get("discord").map(|r| r.state.as_str()).unwrap_or("configured"))),
        _ => s.push_str("  Discord         not set up\n"),
    }
    match &cfg.slack {
        Some(sl) if sl.enabled => s.push_str(&format!("  Slack           {} ({}) · {}\n", sl.bot_name, sl.team_name, rt.get("slack").map(|r| r.state.as_str()).unwrap_or("configured"))),
        _ => s.push_str("  Slack           not set up\n"),
    }
    match &cfg.matrix {
        Some(m) if m.enabled => s.push_str(&format!("  Matrix          {} ({})\n", m.user_id, m.homeserver)),
        _ => s.push_str("  Matrix          not set up\n"),
    }
    match &cfg.mattermost {
        Some(m) if m.enabled => s.push_str(&format!("  Mattermost      @{} ({})\n", m.username, m.server_url)),
        _ => s.push_str("  Mattermost      not set up\n"),
    }
    match &cfg.signal {
        Some(sg) if sg.enabled => s.push_str(&format!("  Signal          {} ({})\n", sg.phone_number, sg.api_url)),
        _ => s.push_str("  Signal          not set up\n"),
    }
    match &cfg.teams {
        Some(tm) if tm.enabled => s.push_str(&format!("  MS Teams        @{} (/v1/channels/teams/events)\n", tm.bot_name)),
        _ => s.push_str("  MS Teams        not set up\n"),
    }
    match &cfg.gchat {
        Some(gc) if gc.enabled => s.push_str(&format!("  Google Chat     {} (/v1/channels/gchat/events)\n", gc.space_name)),
        _ => s.push_str("  Google Chat     not set up\n"),
    }
    match &cfg.irc {
        Some(ir) if ir.enabled => s.push_str(&format!("  IRC             {}@{}:{} ({})\n", ir.nick, ir.server, ir.port, ir.channels.join(", "))),
        _ => s.push_str("  IRC             not set up\n"),
    }
    match &cfg.zulip {
        Some(zl) if zl.enabled => s.push_str(&format!("  Zulip           {} ({})\n", zl.bot_email, zl.site_url)),
        _ => s.push_str("  Zulip           not set up\n"),
    }
    if cfg.notify.is_empty() {
        s.push_str("  Webhooks        none\n");
    } else {
        for n in &cfg.notify {
            s.push_str(&format!(
                "  Webhook         {} ({}){}\n",
                n.name,
                webhooks::kind_label(n.kind),
                if n.allow_ai_send { " · AI send enabled" } else { "" }
            ));
        }
    }
    let pending = pending_pairs();
    if !pending.is_empty() {
        s.push_str(&format!("  Pending pairs   {} waiting for approval (run: lscode channels pairs)\n", pending.len()));
    }
    let (_, stt_label) = media::stt_backend_status();
    let node_str = whatsapp::node_version().unwrap_or_else(|| "not found".to_string());
    s.push_str(&format!("  Voice STT       {stt_label}  ·  Node.js: {node_str}\n"));
    s.push_str(
        "\nManage channels via CLI (`lscode channels --help`), TUI (`/channel`), or LS Code Desktop → Channels:\n\
         lscode channels doctor  ·  lscode channels whatsapp pair [--phone +15551234567]\n\
         lscode channels connect <platform>  ·  lscode channels pairs [approve <id> [--outbound] | deny <id>]\n\
         lscode channels allow <channel> <inbound|outbound|groups> <id> [--mode ask|auto]\n\
         lscode channels policy <channel> [--dm ...] [--outbound ...] [--limit N]\n\
         lscode channels webhooks [list | add <name> <url> [--ai] | remove <name> | test]\n\
         /channel telegram <token> · discord <token> · slack <bot> <app> · matrix <hs> <token>\n\
         /channel pairs · approve <id> · deny <id> · allow <ch> <list> <id> · contacts · log · test",
    );
    s
}

/// Runs a full local health & configuration check across all channels, secrets, Node.js, Voice STT, and media cache.
pub fn doctor() -> String {
    let cfg = Config::load();
    let rt = load_runtime_map();
    let mut lines = vec!["LS Code Channels Doctor".to_string(), "=".repeat(42)];

    let daemon_ok = crate::daemon::is_running_sync();
    lines.push(format!(
        "[{}] Background daemon: {}",
        if daemon_ok { "OK" } else { "WARN" },
        if daemon_ok { "running" } else { "stopped (start LS Code or run `lscode serve` to listen for inbound messages)" }
    ));

    match whatsapp::node_version() {
        Some(v) => {
            let major: u32 = v.trim_start_matches('v').split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if major >= 20 {
                lines.push(format!("[OK] Node.js: {v} (ready for WhatsApp QR Scan)"));
            } else {
                lines.push(format!("[WARN] Node.js: {v} (WhatsApp QR Scan needs Node.js 20+)"));
            }
        }
        None => lines.push("[INFO] Node.js: not found (only needed for WhatsApp QR Scan; Cloud API & other channels work without it)".to_string()),
    }

    let (stt_id, stt_label) = media::stt_backend_status();
    if stt_id != "none" {
        lines.push(format!("[OK] Voice note STT: {stt_label}"));
    } else {
        lines.push("[INFO] Voice note STT: off (add a Groq or OpenAI key in Settings → Providers, or install `whisper` CLI)".to_string());
    }

    let (media_files, media_bytes) = media::media_cache_stats();
    let peer_cnt = session_bridge::saved_peer_count();
    lines.push(format!(
        "[OK] Local state: {peer_cnt} saved peer context{}, {media_files} cached media file{} ({})",
        if peer_cnt == 1 { "" } else { "s" },
        if media_files == 1 { "" } else { "s" },
        media::format_size(media_bytes)
    ));

    let check_ch = |lines: &mut Vec<String>, name: &str, enabled: bool, secret_keys: &[&str], policy: &ChannelPolicy, primary: Option<&str>| {
        if !enabled {
            return;
        }
        let state = rt.get(name).map(|r| r.state.as_str()).unwrap_or("off");
        let detail = rt.get(name).map(|r| r.detail.as_str()).unwrap_or("");
        let mut issues = Vec::new();
        for k in secret_keys {
            if load_secret(k).is_none() {
                issues.push(format!("missing keychain secret `{k}`"));
            }
        }
        if !policy.folder.trim().is_empty() && !Path::new(policy.folder.trim()).is_dir() {
            issues.push(format!("workspace folder missing: {}", policy.folder));
        }
        if policy.send_alerts && resolve_alert_target(name, policy, primary).is_none() {
            issues.push("alerts enabled, but no recipient target is configured".to_string());
        }
        if state == "error" && !detail.is_empty() {
            issues.push(detail.to_string());
        }
        let badge = if !issues.is_empty() {
            "WARN"
        } else if state == "connected" || (name == "whatsapp" && cfg.whatsapp.as_ref().is_some_and(|w| w.mode == WhatsAppMode::CloudApi)) {
            "OK"
        } else {
            "INFO"
        };
        let extra = if issues.is_empty() {
            format!("state={state}, dm={:?}, outbound={} contacts", policy.dm_policy, policy.outbound_contacts.len())
        } else {
            issues.join("; ")
        };
        lines.push(format!("[{badge}] {name}: {extra}"));
    };

    if let Some(w) = &cfg.whatsapp {
        let keys: &[&str] = if w.mode == WhatsAppMode::CloudApi { &["whatsapp:cloud_token"] } else { &[] };
        let pri = if w.self_chat && w.mode == WhatsAppMode::Qr { w.linked_phone.as_deref() } else { None };
        check_ch(&mut lines, "whatsapp", w.enabled, keys, &w.policy, pri);
    }
    if let Some(t) = &cfg.telegram {
        let pri = t.chat_id.map(|id| id.to_string());
        check_ch(&mut lines, "telegram", t.enabled, &["telegram"], &t.policy, pri.as_deref());
    }
    if let Some(d) = &cfg.discord {
        check_ch(&mut lines, "discord", d.enabled, &["discord"], &d.policy, None);
    }
    if let Some(s) = &cfg.slack {
        check_ch(&mut lines, "slack", s.enabled, &["slack:bot", "slack:app"], &s.policy, None);
    }
    if let Some(m) = &cfg.matrix {
        check_ch(&mut lines, "matrix", m.enabled, &["matrix"], &m.policy, None);
    }
    if let Some(m) = &cfg.mattermost {
        check_ch(&mut lines, "mattermost", m.enabled, &["mattermost"], &m.policy, None);
    }
    if let Some(s) = &cfg.signal {
        check_ch(&mut lines, "signal", s.enabled, &[], &s.policy, Some(&s.phone_number));
    }
    if let Some(t) = &cfg.teams {
        check_ch(&mut lines, "teams", t.enabled, &[], &t.policy, t.has_webhook.then_some("default"));
    }
    if let Some(g) = &cfg.gchat {
        check_ch(&mut lines, "gchat", g.enabled, &[], &g.policy, g.has_webhook.then_some("default"));
    }
    if let Some(i) = &cfg.irc {
        check_ch(&mut lines, "irc", i.enabled, &[], &i.policy, i.channels.first().map(String::as_str));
    }
    if let Some(z) = &cfg.zulip {
        check_ch(&mut lines, "zulip", z.enabled, &["zulip:api_key"], &z.policy, None);
    }

    let pending = pending_pairs().len();
    if pending > 0 {
        lines.push(format!("[INFO] Pending pairings: {pending} waiting (run `lscode channels pairs`)"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answers_are_split_at_line_ends() {
        let text = format!("{}\n{}\n{}", "a".repeat(30), "b".repeat(30), "c".repeat(30));
        let parts = session_bridge::chunks(&text, 70);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].ends_with("b\n") && parts[1].starts_with('c'));
        assert_eq!(session_bridge::chunks(&"x".repeat(250), 100).len(), 3);
        assert!(session_bridge::chunks("  \n", 100).is_empty());
    }

    #[test]
    fn phone_normalization_and_matching_handle_all_formats_and_preserve_lids() {
        assert_eq!(normalize_phone("+1 (555) 234-5678"), "15552345678");
        assert_eq!(normalize_phone("0015552345678"), "15552345678");
        assert_eq!(normalize_phone("15552345678:12@s.whatsapp.net"), "15552345678");
        assert!(ids_match("whatsapp", "+1-555-234-5678", "15552345678@s.whatsapp.net"));
        assert!(!ids_match("whatsapp", "+15552345678", "+15552345679"));
        // Opaque @lid JIDs must NEVER be treated as phone numbers!
        assert!(!ids_match("whatsapp", "15552345678@lid", "15552345678"));
        assert!(ids_match("whatsapp", "15552345678@lid", "15552345678@lid"));
        assert!(ids_match("matrix", "@Alice:matrix.org", "@alice:matrix.org"));
    }

    #[test]
    fn quiet_hours_handles_overnight_and_daytime_spans() {
        assert!(in_quiet_hours_at("22:00", "07:00", 23 * 60 + 30));
        assert!(in_quiet_hours_at("22:00", "07:00", 6 * 60 + 59));
        assert!(!in_quiet_hours_at("22:00", "07:00", 12 * 60));
        assert!(in_quiet_hours_at("13:00", "14:00", 13 * 60 + 15));
        assert!(!in_quiet_hours_at("13:00", "14:00", 14 * 60));
        assert!(!in_quiet_hours_at("", "", 12 * 60));
    }

    #[test]
    fn inbound_policies_enforce_self_only_groups_case_insensitive_prefix_and_prompt_bypass() {
        let mut pol = ChannelPolicy::default();
        pol.dm_policy = DmPolicy::SelfOnly;
        pol.allowed_senders.push(AllowedContact { id: "15551234567".into(), label: "Boss".into(), note: String::new(), owner: false });

        // SelfOnly strictly rejects non-self DMs even if in allowed_senders
        assert!(matches!(
            check_inbound("whatsapp", &pol, false, false, false, "15551234567", "Boss", None, "15551234567", "hi", true, false),
            InboundDecision::Drop(_)
        ));
        // SelfOnly allows self-chat
        assert_eq!(
            check_inbound("whatsapp", &pol, false, true, false, "15550000000", "Me", None, "15550000000", "check build", true, false),
            InboundDecision::Allow { stripped_text: "check build".to_string() }
        );

        // Allowlist + case-insensitive word-boundary prefix
        pol.dm_policy = DmPolicy::Allowlist;
        pol.trigger_prefix = "!AI".to_string();
        assert!(matches!(
            check_inbound("whatsapp", &pol, false, false, false, "+1 (555) 123-4567", "Boss", None, "15551234567", "!airline", true, false),
            InboundDecision::Drop(_)
        ));
        assert_eq!(
            check_inbound("whatsapp", &pol, false, false, false, "+1 (555) 123-4567", "Boss", None, "15551234567", "!ai run tests", true, false),
            InboundDecision::Allow { stripped_text: "run tests".to_string() }
        );
        // Active pending prompt bypasses prefix so user can reply "yes" cleanly!
        assert_eq!(
            check_inbound("whatsapp", &pol, false, false, false, "+1 (555) 123-4567", "Boss", None, "15551234567", "yes", true, true),
            InboundDecision::Allow { stripped_text: "yes".to_string() }
        );

        // GroupPolicy::AllowlistMention MUST NOT allow unlisted groups even when sender is in allowed_senders!
        pol.group_policy = GroupPolicy::AllowlistMention;
        pol.trigger_prefix.clear();
        assert!(matches!(
            check_inbound("whatsapp", &pol, true, false, true, "15551234567", "Boss", Some("999@g.us"), "999@g.us", "hello", true, false),
            InboundDecision::Drop("Group not in allowlist")
        ));
    }

    #[test]
    fn legacy_channels_json_deserializes_cleanly() {
        let legacy = r#"{
            "telegram": {
                "bot": "my_old_bot",
                "chat_id": 12345,
                "chat_name": "Ali",
                "folder": "/tmp/proj",
                "pair_code": null,
                "pair_expires": 0
            },
            "notify": [
                { "name": "ops", "kind": "slack" }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(legacy).unwrap();
        assert!(cfg.listening());
        let tg = cfg.telegram.unwrap();
        assert_eq!(tg.bot, "my_old_bot");
        assert!(tg.enabled);
        assert_eq!(cfg.notify.len(), 1);
        assert_eq!(cfg.notify[0].kind, NotifyKind::Slack);
        assert!(!cfg.notify[0].allow_ai_send);
        // Legacy empty events receives done/failed/budget, not crew/schedule
        assert!(webhooks::matches_event(&cfg.notify[0], "done"));
        assert!(!webhooks::matches_event(&cfg.notify[0], "crew"));
    }

    #[test]
    fn webhook_kinds_events_and_payloads_cover_all_platforms() {
        assert_eq!(webhooks::kind_of("https://hooks.slack.com/services/T/B/x"), NotifyKind::Slack);
        assert_eq!(webhooks::kind_of("https://discord.com/api/webhooks/1/abc"), NotifyKind::Discord);
        assert_eq!(webhooks::kind_of("https://contoso.webhook.office.com/webhookb2/abc"), NotifyKind::Teams);
        assert_eq!(webhooks::kind_of("https://chat.googleapis.com/v1/spaces/AAA/messages?key=1"), NotifyKind::GoogleChat);
        assert_eq!(webhooks::kind_of("https://ntfy.sh/lscode-alerts"), NotifyKind::Ntfy);
        assert_eq!(webhooks::kind_of("https://example.com/hook"), NotifyKind::Json);

        assert!(webhooks::payload(NotifyKind::Slack, "done", "/p", "all good")["text"].as_str().unwrap().contains("finished a task in /p"));
        assert!(webhooks::payload(NotifyKind::Discord, "failed", "/p", "x")["content"].as_str().unwrap().contains("could not finish"));
        assert_eq!(webhooks::payload(NotifyKind::Teams, "done", "/p", "ok")["attachments"][0]["content"]["type"], "AdaptiveCard");
        assert!(webhooks::payload(NotifyKind::GoogleChat, "done", "/p", "ok")["text"].as_str().unwrap().contains("/p"));
        // Direct AI messages are not prefixed with "LS Code message"
        assert_eq!(webhooks::payload(NotifyKind::Slack, "message", "", "Deploy complete")["text"], "Deploy complete");

        // Explicitly disabled alert events (`["none"]`) never match task/crew alerts
        let ai_only = Notify { name: "ai".into(), kind: NotifyKind::Slack, events: vec!["none".into()], allow_ai_send: true, note: String::new() };
        assert!(!webhooks::matches_event(&ai_only, "done"));
        assert!(!webhooks::matches_event(&ai_only, "crew"));
        assert!(webhooks::matches_event(&ai_only, "test"));
    }

    #[test]
    fn outbound_firewall_blocks_unlisted_contacts_and_resolves_labels() {
        let home = std::env::temp_dir().join(format!("lscode-chan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let mut wa = WhatsAppConfig::default_with_folder(&home);
        wa.enabled = true;
        wa.linked_phone = Some("15550001111".to_string());
        wa.policy.outbound_policy = OutboundPolicy::AllowlistAuto;
        wa.policy.outbound_contacts.push(OutboundContact {
            target: "15559876543".to_string(),
            label: "Client Support".to_string(),
            note: "Deploy alerts".to_string(),
            mode: "auto".to_string(),
        });
        wa.policy.outbound_contacts.push(OutboundContact {
            target: "15551112222".to_string(),
            label: "CTO".to_string(),
            note: String::new(),
            mode: "ask".to_string(),
        });
        let cfg = Config { whatsapp: Some(wa), ..Default::default() };
        cfg.save().unwrap();

        assert!(matches!(check_outbound("whatsapp", "+15550009999"), OutboundDecision::Denied(_)));
        assert_eq!(
            check_outbound("whatsapp", "client support"),
            OutboundDecision::AllowAuto {
                channel: "whatsapp".into(),
                resolved_target: "15559876543".into(),
                label: "Client Support (15559876543)".into(),
            }
        );
        assert!(matches!(check_outbound("whatsapp", "+1 (555) 111-2222"), OutboundDecision::AskUser { .. }));
        // Exact "Label (target)" format copied from channel_contacts also resolves cleanly.
        assert_eq!(
            check_outbound("whatsapp", "Client Support (15559876543)"),
            OutboundDecision::AllowAuto {
                channel: "whatsapp".into(),
                resolved_target: "15559876543".into(),
                label: "Client Support (15559876543)".into(),
            }
        );
        // Under AllowlistAuto, "self" / own linked phone auto-sends instead of forcing a confirmation prompt.
        assert_eq!(
            check_outbound("whatsapp", "self"),
            OutboundDecision::AllowAuto {
                channel: "whatsapp".into(),
                resolved_target: "15550001111".into(),
                label: "Yourself (15550001111)".into(),
            }
        );
        // Saved contacts are listed BEFORE linked self-chat, and self reflects its true [auto] mode.
        let desc = describe_outbound_contacts_for_ai();
        let idx_saved = desc.find("Client Support (15559876543) [auto]").expect("saved contact missing");
        let idx_self = desc.find("self (15550001111, linked self-chat) [auto]").expect("self-chat missing");
        assert!(idx_saved < idx_self, "saved outbound contacts must be listed before self:\n{desc}");

        // Explicit "ask" entry for own number overrides implicit self auto-send and avoids duplicate rows.
        let mut cfg2 = Config::load();
        cfg2.whatsapp.as_mut().unwrap().policy.outbound_contacts.push(OutboundContact {
            target: "15550001111".into(),
            label: "My Phone".into(),
            note: String::new(),
            mode: "ask".into(),
        });
        cfg2.save().unwrap();
        assert!(matches!(check_outbound("whatsapp", "self"), OutboundDecision::AskUser { .. }));
        let desc2 = describe_outbound_contacts_for_ai();
        assert!(desc2.contains("My Phone (15550001111) [ask]"));
        assert!(!desc2.contains("linked self-chat"), "duplicate self row should be suppressed:\n{desc2}");

        // AskFirst vs AllowlistAuto across platforms (Telegram, Signal, Teams, GChat, IRC, Slack, Webhooks).
        let mut tg_pol = ChannelPolicy::default();
        tg_pol.outbound_policy = OutboundPolicy::AllowlistAuto;
        let tg = Telegram {
            bot: "mybot".into(),
            chat_id: Some(424242),
            chat_name: Some("Me".into()),
            folder: String::new(),
            pair_code: None,
            pair_expires: 0,
            enabled: true,
            policy: tg_pol,
        };
        let mut sg_pol = ChannelPolicy::default();
        sg_pol.outbound_policy = OutboundPolicy::AskFirst;
        let sg = SignalConfig {
            enabled: true,
            api_url: "http://127.0.0.1:8080".into(),
            phone_number: "+15553334444".into(),
            policy: sg_pol,
        };
        let mut tm_pol = ChannelPolicy::default();
        tm_pol.outbound_policy = OutboundPolicy::AllowlistAuto;
        let tm = TeamsConfig {
            enabled: true,
            bot_name: "LSCode".into(),
            has_hmac: false,
            has_webhook: true,
            policy: tm_pol,
        };
        let mut gc_pol = ChannelPolicy::default();
        gc_pol.outbound_policy = OutboundPolicy::AllowlistAuto;
        let gc = GChatConfig {
            enabled: true,
            space_name: "Ops".into(),
            has_token: false,
            has_webhook: true,
            policy: gc_pol,
        };
        let mut irc_pol = ChannelPolicy::default();
        irc_pol.outbound_policy = OutboundPolicy::AllowlistAuto;
        let irc = IrcConfig {
            enabled: true,
            server: "irc.libera.chat".into(),
            port: 6697,
            use_tls: true,
            nick: "lscode".into(),
            channels: vec!["#ops".into()],
            policy: irc_pol,
        };
        let mut sl_pol = ChannelPolicy::default();
        sl_pol.outbound_policy = OutboundPolicy::AllowlistAuto;
        sl_pol.outbound_contacts.push(OutboundContact {
            target: "C12345".into(),
            label: "Ops".into(),
            note: String::new(),
            mode: "auto".into(),
        });
        let sl = SlackConfig {
            enabled: true,
            bot_name: "lscode".into(),
            team_name: "Acme".into(),
            bot_user_id: "U1".into(),
            thread_replies: true,
            policy: sl_pol,
        };
        let cfg3 = Config {
            telegram: Some(tg),
            signal: Some(sg),
            teams: Some(tm),
            gchat: Some(gc),
            irc: Some(irc),
            slack: Some(sl),
            notify: vec![
                Notify { name: "alerts".into(), kind: NotifyKind::Slack, events: vec!["done".into()], allow_ai_send: true, note: String::new() },
                Notify { name: "locked".into(), kind: NotifyKind::Slack, events: vec!["done".into()], allow_ai_send: false, note: String::new() },
            ],
            ..Default::default()
        };
        cfg3.save().unwrap();
        assert!(matches!(check_outbound("telegram", "self"), OutboundDecision::AllowAuto { .. }));
        assert!(matches!(check_outbound("signal", "self"), OutboundDecision::AskUser { .. }));
        assert!(matches!(check_outbound("teams", "default"), OutboundDecision::AllowAuto { .. }));
        assert!(matches!(check_outbound("gchat", "self"), OutboundDecision::AllowAuto { .. }));
        assert!(matches!(check_outbound("irc", "self"), OutboundDecision::AllowAuto { .. }));
        assert!(matches!(check_outbound("slack", "Ops (C12345)"), OutboundDecision::AllowAuto { .. }));
        assert!(matches!(check_outbound("slack", "C99999"), OutboundDecision::Denied(_)));
        assert!(matches!(check_outbound("webhook", "alerts"), OutboundDecision::AskUser { .. }));
        assert!(matches!(check_outbound("webhook", "locked"), OutboundDecision::Denied(_)));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn alert_target_resolves_across_all_channel_types() {
        let mut p = ChannelPolicy::default();
        assert_eq!(resolve_alert_target("discord", &p, None), None);
        p.allowed_senders.push(AllowedContact { id: "987654321".into(), label: "Owner".into(), note: String::new(), owner: false });
        assert_eq!(resolve_alert_target("discord", &p, None).as_deref(), Some("user:987654321"));
        assert_eq!(resolve_alert_target("mattermost", &p, None).as_deref(), Some("user:987654321"));
        assert_eq!(resolve_alert_target("slack", &p, None).as_deref(), Some("987654321"));
        p.allowed_groups.push(AllowedContact { id: "C12345".into(), label: "Alerts".into(), note: String::new(), owner: false });
        assert_eq!(resolve_alert_target("slack", &p, None).as_deref(), Some("C12345"));
        p.outbound_contacts.push(OutboundContact { target: "C99999".into(), label: "Ops".into(), note: String::new(), mode: "auto".into() });
        assert_eq!(resolve_alert_target("slack", &p, None).as_deref(), Some("C99999"));
        assert_eq!(resolve_alert_target("signal", &p, Some("+15551234567")).as_deref(), Some("+15551234567"));
    }

    #[test]
    fn dm_owner_grants_solo_private_bots_and_explicit_owners_while_blocking_groups_and_open_dms() {
        let mut p = ChannelPolicy::default();
        p.dm_policy = DmPolicy::Pairing;
        p.allowed_senders.push(AllowedContact { id: "u1".into(), label: "Me".into(), note: String::new(), owner: false });
        // Sole allowed sender in private DM gets owner cockpit automatically.
        assert!(is_dm_owner("discord", &p, false, false, "u1"));
        // Never in a group!
        assert!(!is_dm_owner("discord", &p, true, false, "u1"));
        // Adding a second sender revokes implicit solo-owner until explicitly marked.
        p.allowed_senders.push(AllowedContact { id: "u2".into(), label: "Teammate".into(), note: String::new(), owner: false });
        assert!(!is_dm_owner("discord", &p, false, false, "u1"));
        assert!(!is_dm_owner("discord", &p, false, false, "u2"));
        p.allowed_senders[0].owner = true;
        assert!(is_dm_owner("discord", &p, false, false, "u1"));
        assert!(!is_dm_owner("discord", &p, false, false, "u2"));
        // Open DM policy never grants owner unless primary/self.
        p.dm_policy = DmPolicy::Open;
        assert!(!is_dm_owner("discord", &p, false, false, "u1"));
        assert!(is_dm_owner("whatsapp", &p, false, true, "u1"));
    }

    #[test]
    fn adding_inbound_sender_upgrades_self_only_to_allowlist() {
        let home = std::env::temp_dir().join(format!("lscode-ch-add-in-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let mut cfg = Config::default();
        let mut wa = WhatsAppConfig::default_with_folder(&home);
        wa.enabled = true;
        wa.policy.dm_policy = DmPolicy::SelfOnly;
        cfg.whatsapp = Some(wa);
        cfg.save().unwrap();

        add_contact("whatsapp", "inbound", "+923000576666", "Hurera", "", "ask").unwrap();
        let updated = Config::load().whatsapp.unwrap();
        assert_eq!(updated.policy.dm_policy, DmPolicy::Allowlist);
        // Both self-chat and newly added sender are now allowed, while unlisted senders stay blocked.
        assert_eq!(
            check_inbound("whatsapp", &updated.policy, false, true, false, "447411201803", "Me", None, "447411201803", "hi", true, false),
            InboundDecision::Allow { stripped_text: "hi".to_string() }
        );
        assert_eq!(
            check_inbound("whatsapp", &updated.policy, false, false, false, "923000576666", "Hurera", None, "923000576666", "[Voice note]", true, false),
            InboundDecision::Allow { stripped_text: "[Voice note]".to_string() }
        );
        assert!(matches!(
            check_inbound("whatsapp", &updated.policy, false, false, false, "15559998888", "Stranger", None, "15559998888", "hi", true, false),
            InboundDecision::Drop("Sender not in allowlist")
        ));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
