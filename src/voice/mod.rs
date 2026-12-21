//! LS Code Voice ("Hey LS" Jarvis assistant):
//! - Full-duplex real-time Gemini Live voice (`gemini-4-live`, `gemini-3.8-live`, etc.) with all 30
//!   male & female HD prebuilt voices, native Urdu + multilingual code-switching, and barge-in.
//! - Dual auth: personal Gemini API key (stored securely in OS keychain / Credential Manager) OR
//!   LessStrict managed Voice (short-lived ephemeral tokens metered against plan minutes + credits).
//! - Offline zero-cost `"Hey LS"` wake word + global hotkey + auto-show/auto-hide 3D robot overlay.
//! - Shared Jarvis tool engine controlling all Desktop & CLI sessions, Crews, approvals, and projects.
//! - Two-way WhatsApp/Telegram voice notes (Gemini Audio STT + Gemini TTS Opus voice notes) and
//!   embeddable `lscode serve` Voice Gateway API.

pub mod gateway;
pub mod gemini_live;
pub mod tools;
pub mod tts;
pub mod wake;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::base_url;
use crate::settings::{Settings, ensure_home, home_dir, http_client_cached};

const KEYRING_SERVICE: &str = "lscode";
const KEYRING_ACCOUNT: &str = "voice-gemini-api-key";
const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com";
const GEMINI_LIVE_BYOK_WS: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceOption {
    pub id: &'static str,
    pub name: &'static str,
    pub gender: &'static str,
    pub style: &'static str,
    pub pitch: &'static str,
    pub description: &'static str,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceModelOption {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: &'static str,
    pub recommended: bool,
}

/// Complete catalog of all 30 Gemini Live & TTS HD prebuilt voices (14 Female, 16 Male).
pub const VOICES: &[VoiceOption] = &[
    // Featured / Recommended
    VoiceOption { id: "Aoede", name: "Aoede", gender: "female", style: "Breezy", pitch: "middle", description: "Warm, natural, relaxed conversational voice", recommended: true },
    VoiceOption { id: "Puck", name: "Puck", gender: "male", style: "Upbeat", pitch: "middle", description: "Lively, quick, friendly assistant voice", recommended: true },
    VoiceOption { id: "Kore", name: "Kore", gender: "female", style: "Firm", pitch: "middle", description: "Clear, crisp, confident assistant voice", recommended: true },
    VoiceOption { id: "Charon", name: "Charon", gender: "male", style: "Informative", pitch: "lower", description: "Calm, deep, composed Jarvis-style voice", recommended: true },
    VoiceOption { id: "Zephyr", name: "Zephyr", gender: "female", style: "Bright", pitch: "higher", description: "Bright, expressive, energetic voice", recommended: true },
    VoiceOption { id: "Fenrir", name: "Fenrir", gender: "male", style: "Excitable", pitch: "lower-middle", description: "Dynamic, engaging, expressive male voice", recommended: true },
    // Female voices
    VoiceOption { id: "Achernar", name: "Achernar", gender: "female", style: "Soft", pitch: "higher", description: "Soft, gentle, soothing tone", recommended: false },
    VoiceOption { id: "Autonoe", name: "Autonoe", gender: "female", style: "Bright", pitch: "middle", description: "Bright, articulate, upbeat tone", recommended: false },
    VoiceOption { id: "Callirrhoe", name: "Callirrhoe", gender: "female", style: "Easy-going", pitch: "middle", description: "Easy-going, casual conversational voice", recommended: false },
    VoiceOption { id: "Despina", name: "Despina", gender: "female", style: "Smooth", pitch: "middle", description: "Smooth, polished studio narration", recommended: false },
    VoiceOption { id: "Erinome", name: "Erinome", gender: "female", style: "Clear", pitch: "middle", description: "Clean, neutral, highly intelligible", recommended: false },
    VoiceOption { id: "Gacrux", name: "Gacrux", gender: "female", style: "Mature", pitch: "middle", description: "Mature, grounded, executive voice", recommended: false },
    VoiceOption { id: "Laomedeia", name: "Laomedeia", gender: "female", style: "Upbeat", pitch: "higher", description: "Upbeat, enthusiastic, friendly", recommended: false },
    VoiceOption { id: "Leda", name: "Leda", gender: "female", style: "Youthful", pitch: "higher", description: "Youthful, light, energetic voice", recommended: false },
    VoiceOption { id: "Pulcherrima", name: "Pulcherrima", gender: "female", style: "Forward", pitch: "middle", description: "Direct, assertive, crisp delivery", recommended: false },
    VoiceOption { id: "Sulafat", name: "Sulafat", gender: "female", style: "Warm", pitch: "middle", description: "Warm, empathetic, reassuring voice", recommended: false },
    VoiceOption { id: "Vindemiatrix", name: "Vindemiatrix", gender: "female", style: "Gentle", pitch: "middle", description: "Gentle, calm, measured cadence", recommended: false },
    // Male voices
    VoiceOption { id: "Achird", name: "Achird", gender: "male", style: "Friendly", pitch: "lower-middle", description: "Friendly, approachable everyday tone", recommended: false },
    VoiceOption { id: "Algenib", name: "Algenib", gender: "male", style: "Gravelly", pitch: "lower", description: "Deep, textured, gravelly character voice", recommended: false },
    VoiceOption { id: "Algieba", name: "Algieba", gender: "male", style: "Smooth", pitch: "lower", description: "Smooth, resonant, warm baritone", recommended: false },
    VoiceOption { id: "Alnilam", name: "Alnilam", gender: "male", style: "Firm", pitch: "lower-middle", description: "Firm, decisive, structured tone", recommended: false },
    VoiceOption { id: "Enceladus", name: "Enceladus", gender: "male", style: "Breathy", pitch: "lower", description: "Soft, close-mic, calm baritone", recommended: false },
    VoiceOption { id: "Iapetus", name: "Iapetus", gender: "male", style: "Clear", pitch: "lower-middle", description: "Clear, balanced, technical voice", recommended: false },
    VoiceOption { id: "Orus", name: "Orus", gender: "male", style: "Firm", pitch: "lower-middle", description: "Confident, steady, authoritative", recommended: false },
    VoiceOption { id: "Rasalgethi", name: "Rasalgethi", gender: "male", style: "Informative", pitch: "middle", description: "Clear, explanatory, analytical tone", recommended: false },
    VoiceOption { id: "Sadachbia", name: "Sadachbia", gender: "male", style: "Lively", pitch: "lower", description: "Lively, animated lower-register voice", recommended: false },
    VoiceOption { id: "Sadaltager", name: "Sadaltager", gender: "male", style: "Knowledgeable", pitch: "middle", description: "Knowledgeable, thoughtful mentor tone", recommended: false },
    VoiceOption { id: "Schedar", name: "Schedar", gender: "male", style: "Even", pitch: "lower-middle", description: "Even, composed, distraction-free voice", recommended: false },
    VoiceOption { id: "Umbriel", name: "Umbriel", gender: "male", style: "Easy-going", pitch: "lower-middle", description: "Relaxed, conversational partner tone", recommended: false },
    VoiceOption { id: "Zubenelgenubi", name: "Zubenelgenubi", gender: "male", style: "Casual", pitch: "lower-middle", description: "Casual, natural peer-to-peer delivery", recommended: false },
];

pub const LIVE_MODELS: &[VoiceModelOption] = &[
    VoiceModelOption { id: "gemini-4-live", label: "Gemini 4 Live", description: "Best natural Urdu + multilingual real-time voice", kind: "live", recommended: true },
    VoiceModelOption { id: "gemini-3.8-live", label: "Gemini 3.8 Live", description: "Fastest ~600 ms response latency", kind: "live", recommended: true },
    VoiceModelOption { id: "gemini-3.8-live-extended-thinking", label: "Gemini 3.8 Live Thinking", description: "Deeper reasoning before speaking", kind: "live", recommended: false },
    VoiceModelOption { id: "gemini-3.1-flash-live-preview", label: "Gemini 3.1 Flash Live", description: "Lightweight low-cost live native audio", kind: "live", recommended: false },
    VoiceModelOption { id: "gemini-2.5-flash-native-audio-latest", label: "Gemini 2.5 Flash Native Audio", description: "Proven fallback live audio model", kind: "live", recommended: false },
];

pub const TTS_MODELS: &[VoiceModelOption] = &[
    VoiceModelOption { id: "gemini-3.8-flash-tts", label: "Gemini 3.8 Flash TTS", description: "High-realism multilingual voice notes & previews", kind: "tts", recommended: true },
    VoiceModelOption { id: "gemini-3.8-flash-lite-tts", label: "Gemini 3.8 Flash Lite TTS", description: "Fast, ultra-low-cost speech synthesis", kind: "tts", recommended: false },
    VoiceModelOption { id: "gemini-2.5-flash-preview-tts", label: "Gemini 2.5 Flash TTS", description: "Fallback Flash TTS model", kind: "tts", recommended: false },
];

pub fn resolve_voice(name: &str) -> &'static VoiceOption {
    let q = name.trim().to_ascii_lowercase();
    if q == "male" || q == "man" || q == "jarvis" {
        return VOICES.iter().find(|v| v.id == "Charon").unwrap_or(&VOICES[0]);
    }
    if q == "female" || q == "woman" {
        return VOICES.iter().find(|v| v.id == "Aoede").unwrap_or(&VOICES[0]);
    }
    VOICES
        .iter()
        .find(|v| v.id.eq_ignore_ascii_case(&q))
        .unwrap_or(&VOICES[0])
}

fn default_true() -> bool {
    true
}
fn default_live_model() -> String {
    "gemini-4-live".to_string()
}
fn default_tts_model() -> String {
    "gemini-3.8-flash-tts".to_string()
}
fn default_voice_name() -> String {
    "Aoede".to_string()
}
fn default_language() -> String {
    "auto".to_string()
}
fn default_wake_enabled() -> bool {
    cfg!(windows)
}
fn default_wake_phrase() -> String {
    "Hey LS".to_string()
}
fn default_wake_sensitivity() -> f32 {
    0.46
}
fn default_hotkey() -> String {
    "Ctrl+Shift+Space".to_string()
}
fn default_idle_hide_secs() -> u64 {
    15
}
fn default_auth_mode() -> String {
    "auto".to_string()
}
fn default_channel_voice_replies() -> String {
    "match_voice".to_string()
}
fn default_tool_ack_mode() -> String {
    "natural".to_string()
}

/// Persistent Voice Assistant ("Hey LS" Jarvis) configuration stored at `~/.lscode/voice.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_live_model")]
    pub model: String,
    #[serde(default = "default_tts_model")]
    pub tts_model: String,
    #[serde(default = "default_voice_name")]
    pub voice_name: String,
    /// `"auto"` (matches whatever language you speak, including Urdu & English), or explicit hint (`"Urdu"`, `"English"`, etc.).
    #[serde(default = "default_language")]
    pub language: String,
    /// Always-on offline Windows wake-word listener ($0 API cost). Only connects to Gemini Live after wake word fires.
    #[serde(default = "default_wake_enabled")]
    pub wake_word_enabled: bool,
    #[serde(default = "default_wake_phrase")]
    pub wake_phrase: String,
    #[serde(default = "default_wake_sensitivity")]
    pub wake_sensitivity: f32,
    /// Global Windows shortcut to wake or dismiss the floating 3D robot from anywhere.
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    /// Show the transparent 3D LS-line robot ONLY while called or actively working (auto-hides when done).
    #[serde(default = "default_true")]
    pub overlay_enabled: bool,
    /// Show live spoken captions / status text under the 3D robot. Default `false` (pure floating robot icon only).
    #[serde(default)]
    pub show_captions: bool,
    /// Remembered dragged overlay screen X coordinate (`None` = default top-center).
    #[serde(default)]
    pub overlay_x: Option<i32>,
    /// Remembered dragged overlay screen Y coordinate (`None` = default top-center).
    #[serde(default)]
    pub overlay_y: Option<i32>,
    /// Auto-close Live WebSocket and hide the 3D robot after this many seconds of silence (prevents burning credits!).
    #[serde(default = "default_idle_hide_secs")]
    pub idle_hide_secs: u64,
    /// Pop up the 3D robot briefly to announce when a watched session completes, errors, or needs permission approval.
    #[serde(default = "default_true")]
    pub proactive_alerts: bool,
    /// Spoken filler pacing when checking LS Code tools: `"natural"` (default), `"custom"`, or `"off"`.
    #[serde(default = "default_tool_ack_mode")]
    pub tool_ack_mode: String,
    /// Optional custom phrase to say before checking tools when `tool_ack_mode == "custom"`.
    #[serde(default)]
    pub tool_ack_phrase: String,
    /// `"auto"` (BYOK key if saved, else LessStrict managed Voice), `"lessstrict"`, or `"byok"`.
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    /// Voice note replies on WhatsApp/Telegram: `"off"`, `"match_voice"` (reply with voice note when user sent a voice note), or `"always"`.
    #[serde(default = "default_channel_voice_replies")]
    pub channel_voice_replies: String,
    /// Optional custom speaking style or persona instruction.
    #[serde(default)]
    pub persona_note: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model: default_live_model(),
            tts_model: default_tts_model(),
            voice_name: default_voice_name(),
            language: default_language(),
            wake_word_enabled: default_wake_enabled(),
            wake_phrase: default_wake_phrase(),
            wake_sensitivity: default_wake_sensitivity(),
            hotkey: default_hotkey(),
            overlay_enabled: true,
            show_captions: false,
            overlay_x: None,
            overlay_y: None,
            idle_hide_secs: default_idle_hide_secs(),
            proactive_alerts: true,
            tool_ack_mode: default_tool_ack_mode(),
            tool_ack_phrase: String::new(),
            auth_mode: default_auth_mode(),
            channel_voice_replies: default_channel_voice_replies(),
            persona_note: String::new(),
        }
    }
}

impl VoiceConfig {
    pub fn path() -> PathBuf {
        home_dir().join("voice.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = ensure_home().map_err(|e| e.to_string())?;
        let path = dir.join("voice.json");
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("Could not write voice settings: {e}"))?;
        if std::fs::rename(&tmp, &path).is_err() {
            std::fs::copy(&tmp, &path).map_err(|e| format!("Could not save voice settings: {e}"))?;
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(())
    }

    /// Merges a partial JSON patch safely and saves to disk.
    pub fn apply_patch(patch: &Value) -> Result<Self, String> {
        let mut cfg = Self::load();
        if let Some(v) = patch.get("enabled").and_then(Value::as_bool) {
            cfg.enabled = v;
        }
        if let Some(v) = patch.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.model = v.to_string();
        }
        if let Some(v) = patch.get("tts_model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.tts_model = v.to_string();
        }
        if let Some(v) = patch.get("voice_name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.voice_name = resolve_voice(v).id.to_string();
        }
        if let Some(v) = patch.get("language").and_then(Value::as_str) {
            let trimmed = v.trim();
            cfg.language = if trimmed.is_empty() { "auto".to_string() } else { trimmed.to_string() };
        }
        if let Some(v) = patch.get("wake_word_enabled").and_then(Value::as_bool) {
            cfg.wake_word_enabled = v;
        }
        if let Some(v) = patch.get("wake_phrase").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.wake_phrase = v.chars().take(48).collect();
        }
        if let Some(v) = patch.get("wake_sensitivity").and_then(Value::as_f64) {
            cfg.wake_sensitivity = (v as f32).clamp(0.38, 0.85);
        }
        if let Some(v) = patch.get("hotkey").and_then(Value::as_str) {
            cfg.hotkey = v.trim().chars().take(40).collect();
        }
        if let Some(v) = patch.get("overlay_enabled").and_then(Value::as_bool) {
            cfg.overlay_enabled = v;
        }
        if let Some(v) = patch.get("show_captions").and_then(Value::as_bool) {
            cfg.show_captions = v;
        }
        if let Some(v) = patch.get("overlay_x") {
            cfg.overlay_x = v.as_i64().map(|n| n.clamp(-16000, 16000) as i32);
        }
        if let Some(v) = patch.get("overlay_y") {
            cfg.overlay_y = v.as_i64().map(|n| n.clamp(-16000, 16000) as i32);
        }
        if let Some(v) = patch.get("idle_hide_secs").and_then(Value::as_u64) {
            cfg.idle_hide_secs = v.clamp(5, 180);
        }
        if let Some(v) = patch.get("proactive_alerts").and_then(Value::as_bool) {
            cfg.proactive_alerts = v;
        }
        if let Some(v) = patch.get("tool_ack_mode").and_then(Value::as_str) {
            if matches!(v, "natural" | "custom" | "off") {
                cfg.tool_ack_mode = v.to_string();
            }
        }
        if let Some(v) = patch.get("tool_ack_phrase").and_then(Value::as_str) {
            cfg.tool_ack_phrase = v.trim().chars().take(160).collect();
        }
        if let Some(v) = patch.get("auth_mode").and_then(Value::as_str) {
            if matches!(v, "auto" | "lessstrict" | "byok") {
                cfg.auth_mode = v.to_string();
            }
        }
        if let Some(v) = patch.get("channel_voice_replies").and_then(Value::as_str) {
            if matches!(v, "off" | "match_voice" | "always") {
                cfg.channel_voice_replies = v.to_string();
            }
        }
        if let Some(v) = patch.get("persona_note").and_then(Value::as_str) {
            cfg.persona_note = v.trim().chars().take(500).collect();
        }
        cfg.save()?;
        Ok(cfg)
    }
}

// ---------- Secure BYOK Gemini Voice Key Storage ----------

fn secret_fallback_path() -> PathBuf {
    home_dir().join("voice-secrets")
}

pub fn load_gemini_key() -> Option<String> {
    if let Ok(v) = std::env::var("LSCODE_GEMINI_VOICE_KEY").or_else(|_| std::env::var("GEMINI_API_KEY")) {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
        if let Ok(secret) = entry.get_password() {
            let t = secret.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    std::fs::read_to_string(secret_fallback_path())
        .ok()
        .and_then(|txt| {
            txt.lines()
                .find_map(|l| l.split_once('=').filter(|(k, _)| *k == KEYRING_ACCOUNT).map(|(_, v)| v.trim().to_string()))
                .filter(|s| !s.is_empty())
        })
}

pub fn save_gemini_key(raw: &str) -> Result<(), String> {
    let key = raw.trim();
    if key.is_empty() {
        return delete_gemini_key();
    }
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
        if entry.set_password(key).is_ok() && entry.get_password().map(|v| v == key).unwrap_or(false) {
            let _ = std::fs::remove_file(secret_fallback_path());
            return Ok(());
        }
    }
    let dir = ensure_home().map_err(|e| e.to_string())?;
    let path = dir.join("voice-secrets");
    std::fs::write(&path, format!("{KEYRING_ACCOUNT}={key}\n"))
        .map_err(|e| format!("Could not store voice API key: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn delete_gemini_key() -> Result<(), String> {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
        let _ = entry.delete_credential();
    }
    let p = secret_fallback_path();
    if p.exists() {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

pub fn mask_key(raw: &str) -> String {
    let chars: Vec<char> = raw.trim().chars().collect();
    if chars.len() <= 10 {
        return "••••".to_string();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

/// Active Live WebSocket credentials resolved for one session.
#[derive(Debug, Clone)]
pub struct ResolvedLiveAuth {
    pub ws_url: String,
    pub model: String,
    pub voice_name: String,
    /// Present when running through LessStrict managed Voice (requires heartbeat + end metering).
    pub lessstrict_session_id: Option<String>,
    pub max_session_seconds: u64,
    pub provider_label: String,
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    http_client_cached(Settings::load().proxy_mode, 15, None, Some(timeout_secs)).map_err(|e| e.to_string())
}

/// Resolves whether to use personal BYOK Gemini API key or LessStrict Managed Voice ephemeral token.
pub async fn resolve_live_auth(
    cfg: &VoiceConfig,
    override_model: Option<&str>,
    override_voice: Option<&str>,
) -> Result<ResolvedLiveAuth, String> {
    let want_model = override_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.model)
        .trim_start_matches("models/");
    let want_voice = resolve_voice(override_voice.unwrap_or(&cfg.voice_name)).id.to_string();

    let byok = load_gemini_key();
    let ls_token = crate::auth::load_token();

    let use_byok = match cfg.auth_mode.as_str() {
        "byok" => true,
        "lessstrict" => false,
        _ => byok.is_some(),
    };

    if use_byok {
        let key = byok.ok_or_else(|| {
            "No personal Gemini API key saved. Add one in Settings → Voice or switch Auth Source to LessStrict."
                .to_string()
        })?;
        return Ok(ResolvedLiveAuth {
            ws_url: format!("{GEMINI_LIVE_BYOK_WS}?key={}", percent_encode(&key)),
            model: format!("models/{want_model}"),
            voice_name: want_voice,
            lessstrict_session_id: None,
            max_session_seconds: 3600,
            provider_label: "Personal Gemini API key".to_string(),
        });
    }

    let token = ls_token.ok_or_else(|| {
        "Voice needs either a LessStrict sign-in (with Voice enabled on your plan) or a personal Gemini API key in Settings → Voice."
            .to_string()
    })?;

    let client = http_client(20)?;
    let url = format!("{}/v1/voice/session", base_url());
    let res = client
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({
            "model": want_model,
            "voice": want_voice,
            "clientMeta": { "platform": std::env::consts::OS, "app": "lscode", "version": crate::api::VERSION }
        }))
        .send()
        .await
        .map_err(|e| format!("Could not reach LessStrict Voice service: {e}"))?;

    let status = res.status().as_u16();
    let body: Value = res
        .json()
        .await
        .map_err(|_| format!("LessStrict Voice returned unreadable HTTP {status}"))?;
    if status >= 400 {
        let msg = body
            .pointer("/error/message")
            .or_else(|| body.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("LessStrict Voice session was refused.");
        return Err(msg.to_string());
    }

    let ws_url = body["ws_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "LessStrict Voice did not return a Live WebSocket URL.".to_string())?
        .to_string();
    let session_id = body["session_id"].as_str().map(str::to_string);
    let model = body["model"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("models/{want_model}"));
    let voice_name = body["voice"].as_str().unwrap_or(&want_voice).to_string();
    let max_session_seconds = body["max_session_seconds"].as_u64().unwrap_or(900);

    Ok(ResolvedLiveAuth {
        ws_url,
        model,
        voice_name,
        lessstrict_session_id: session_id,
        max_session_seconds,
        provider_label: "LessStrict Voice".to_string(),
    })
}

pub async fn heartbeat_lessstrict_session(session_id: &str, elapsed_seconds: u64) -> Option<Value> {
    let token = crate::auth::load_token()?;
    let client = http_client(12).ok()?;
    let url = format!("{}/v1/voice/session/{}/heartbeat", base_url(), percent_encode(session_id));
    let res = client
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({ "elapsed_seconds": elapsed_seconds }))
        .send()
        .await
        .ok()?;
    res.json::<Value>().await.ok()
}

pub async fn end_lessstrict_session(session_id: &str, elapsed_seconds: u64, error: Option<&str>) {
    let Some(token) = crate::auth::load_token() else { return };
    let Ok(client) = http_client(12) else { return };
    let url = format!("{}/v1/voice/session/{}/end", base_url(), percent_encode(session_id));
    let _ = client
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({
            "elapsed_seconds": elapsed_seconds,
            "error": error,
        }))
        .send()
        .await;
}

/// Fetches current LessStrict Voice quota & availability (if signed in).
pub async fn fetch_lessstrict_voice_status() -> Option<Value> {
    let token = crate::auth::load_token()?;
    let client = http_client(10).ok()?;
    let url = format!("{}/v1/voice/status", base_url());
    let res = client.get(&url).bearer_auth(&token).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<Value>().await.ok()
}

/// Tests either a supplied/saved Gemini BYOK key or LessStrict managed Voice readiness.
pub async fn test_voice_connection(test_key: Option<&str>) -> Result<Value, String> {
    let candidate = test_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(load_gemini_key);

    if let Some(key) = candidate {
        let client = http_client(15)?;
        let res = client
            .get(format!("{GEMINI_API_BASE}/v1beta/models?pageSize=200"))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .map_err(|e| format!("Could not reach Gemini API: {e}"))?;
        let status = res.status().as_u16();
        let body: Value = res.json().await.map_err(|_| format!("Unreadable response (HTTP {status})"))?;
        if status >= 400 {
            let msg = body
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini API rejected the key.");
            return Err(msg.to_string());
        }
        let models = body["models"].as_array().cloned().unwrap_or_default();
        let live: Vec<String> = models
            .iter()
            .filter(|m| {
                m["supportedGenerationMethods"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("bidiGenerateContent")))
            })
            .filter_map(|m| m["name"].as_str().map(|s| s.trim_start_matches("models/").to_string()))
            .collect();
        return Ok(json!({
            "ok": !live.is_empty(),
            "source": "byok",
            "total_models": models.len(),
            "live_models": live,
            "message": format!("Connected! {} Gemini Live models unlocked on your key.", live.len()),
        }));
    }

    if let Some(status) = fetch_lessstrict_voice_status().await {
        let avail = status.pointer("/quota/available").and_then(Value::as_bool).unwrap_or(false);
        let msg = if avail {
            let rem = status.pointer("/quota/remainingPlanMinutes").and_then(Value::as_f64).unwrap_or(0.0);
            format!("LessStrict Voice is ready ({rem:.1} plan minutes remaining this month).")
        } else {
            status
                .pointer("/quota/reason")
                .and_then(Value::as_str)
                .unwrap_or("LessStrict Voice is not enabled for this account.")
                .to_string()
        };
        return Ok(json!({
            "ok": avail,
            "source": "lessstrict",
            "quota": status["quota"],
            "message": msg,
        }));
    }

    Err("No Gemini API key saved and not signed in to LessStrict.".to_string())
}

/// Complete settings + catalog payload returned to Desktop UI & `lscode serve` API.
pub async fn ui_status_payload() -> Value {
    let cfg = VoiceConfig::load();
    let byok = load_gemini_key();
    let ls_status = fetch_lessstrict_voice_status().await;
    let wake_supported = wake::is_supported();
    json!({
        "config": cfg,
        "has_byok_key": byok.is_some(),
        "byok_key_preview": byok.as_deref().map(mask_key).unwrap_or_default(),
        "lessstrict": ls_status.as_ref().and_then(|s| s.get("quota")).cloned().unwrap_or(Value::Null),
        "wake_supported": wake_supported,
        "wake_status": wake::global_status(),
        "voices": VOICES,
        "live_models": LIVE_MODELS,
        "tts_models": TTS_MODELS,
        "ready": byok.is_some() || ls_status.as_ref().and_then(|s| s.pointer("/quota/available")).and_then(Value::as_bool).unwrap_or(false),
    })
}

pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_catalog_has_all_30_male_and_female_voices() {
        assert_eq!(VOICES.len(), 30);
        let females = VOICES.iter().filter(|v| v.gender == "female").count();
        let males = VOICES.iter().filter(|v| v.gender == "male").count();
        assert!(females >= 12);
        assert!(males >= 12);
        assert_eq!(resolve_voice("charon").id, "Charon");
        assert_eq!(resolve_voice("male").gender, "male");
        assert_eq!(resolve_voice("female").gender, "female");
        assert_eq!(resolve_voice("unknown").id, "Aoede");
    }

    #[test]
    fn voice_config_roundtrip_and_patch() {
        let dir = std::env::temp_dir().join(format!("lscode-voice-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));

        let patched = VoiceConfig::apply_patch(&json!({
            "voice_name": "Charon",
            "model": "gemini-3.8-live",
            "wake_word_enabled": true,
            "wake_phrase": "Hey LS",
            "idle_hide_secs": 12,
            "show_captions": true,
            "overlay_x": 640,
            "overlay_y": 360,
            "tool_ack_mode": "custom",
            "tool_ack_phrase": "Ek second, check karta hoon",
            "channel_voice_replies": "always"
        }))
        .unwrap();
        assert_eq!(patched.voice_name, "Charon");
        assert_eq!(patched.model, "gemini-3.8-live");
        assert!(patched.wake_word_enabled);
        assert_eq!(patched.idle_hide_secs, 12);
        assert!(patched.show_captions);
        assert_eq!(patched.overlay_x, Some(640));
        assert_eq!(patched.overlay_y, Some(360));
        assert_eq!(patched.tool_ack_mode, "custom");
        assert_eq!(patched.tool_ack_phrase, "Ek second, check karta hoon");
        assert_eq!(patched.channel_voice_replies, "always");

        let reloaded = VoiceConfig::load();
        assert_eq!(reloaded.voice_name, "Charon");
        assert_eq!(reloaded.wake_phrase, "Hey LS");
        assert_eq!(reloaded.overlay_x, Some(640));

        // Resetting position via null clears overlay coordinates cleanly
        let reset = VoiceConfig::apply_patch(&json!({
            "overlay_x": Value::Null,
            "overlay_y": Value::Null,
            "show_captions": false
        }))
        .unwrap();
        assert_eq!(reset.overlay_x, None);
        assert_eq!(reset.overlay_y, None);
        assert!(!reset.show_captions);

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
