//! Your own AI providers.
//!
//! Add models from OpenAI, Anthropic, Google and others with your own API key (or, for OpenRouter,
//! by signing in), and use them wherever a LessStrict model is used: the conversation, subagents,
//! the judge, and crews. Model requests go straight from this computer to the provider, and
//! LessStrict does not bill for them. API keys stay strictly in your local system keychain and
//! session transcripts stay on your computer — neither is ever uploaded to LessStrict.
//!
//! What is kept: the list of providers and their models in `~/.lscode/providers.json`, and each key
//! in the system keychain. A model of the user's own is known everywhere as `<provider>:<model>`
//! (`openai:gpt-5`, `anthropic:claude-opus-5-5`), which no LessStrict model id looks like.
//!
//! A provider with a handful of models has all of them in the lists, and the user hides the ones
//! they do not want. One with a great many (OpenRouter has hundreds) has none until the user adds
//! the ones they want by id, so the lists stay short. Either can be switched to the other way.
//!
//! Two ways of talking are spoken here: the OpenAI chat format, which nearly every provider
//! understands, and Anthropic's own. Each provider's known oddities are handled where the request
//! is built, and an optional field a server turns out not to know is left off from then on.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::api::{ApiError, Capabilities, ChatRequest, Completion, EffortLevel, ModelInfo, Msg, Pricing, StreamEvent, ToolCall};

/// How a provider is spoken to.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wire {
    /// The OpenAI chat format (`/chat/completions`).
    OpenAi,
    /// Anthropic's Messages API.
    Anthropic,
}

/// A provider LS Code knows how to reach without being told its address.
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub wire: Wire,
    pub base: &'static str,
    /// The page where a key is made.
    pub keys_at: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset { id: "openai", name: "OpenAI", wire: Wire::OpenAi, base: "https://api.openai.com/v1", keys_at: "https://platform.openai.com/api-keys" },
    Preset { id: "anthropic", name: "Anthropic", wire: Wire::Anthropic, base: "https://api.anthropic.com/v1", keys_at: "https://platform.claude.com/settings/keys" },
    Preset { id: "google", name: "Google Gemini", wire: Wire::OpenAi, base: "https://generativelanguage.googleapis.com/v1beta/openai", keys_at: "https://aistudio.google.com/apikey" },
    Preset { id: "xai", name: "xAI", wire: Wire::OpenAi, base: "https://api.x.ai/v1", keys_at: "https://console.x.ai" },
    Preset { id: "deepseek", name: "DeepSeek", wire: Wire::OpenAi, base: "https://api.deepseek.com/v1", keys_at: "https://platform.deepseek.com/api_keys" },
    Preset { id: "mistral", name: "Mistral", wire: Wire::OpenAi, base: "https://api.mistral.ai/v1", keys_at: "https://console.mistral.ai/api-keys" },
    Preset { id: "groq", name: "Groq", wire: Wire::OpenAi, base: "https://api.groq.com/openai/v1", keys_at: "https://console.groq.com/keys" },
    Preset { id: "openrouter", name: "OpenRouter", wire: Wire::OpenAi, base: "https://openrouter.ai/api/v1", keys_at: "https://openrouter.ai/settings/keys" },
];

/// The preset for any other server that speaks the OpenAI chat format (a local one included).
pub const CUSTOM: &str = "custom";
/// What a model is taken to hold when its provider does not say.
const USUAL_CONTEXT: u64 = 128_000;
/// A provider with more models than this fills nothing in by itself: the user adds the ones they want.
pub const CROWDED: usize = 40;
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Lets a request say what to do with thinking blocks whose conversation was edited since (see `claude_body`).
const ANTHROPIC_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

fn yes() -> bool {
    true
}

/// One model of a provider, as much as the provider told about it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OwnModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub max_output: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default = "yes")]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
    /// The effort levels the model takes, lightest first. Empty: it has no such setting.
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub input_per_1m: f64,
    #[serde(default)]
    pub output_per_1m: f64,
    /// Anthropic only: the model thinks adaptively, so thinking is asked for and its blocks are sent back.
    #[serde(default)]
    pub adaptive: bool,
    /// Added by the user by its id although the provider's own list does not name it.
    #[serde(default)]
    pub manual: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Provider {
    /// The first half of its models' ids. A preset's id, or a short name made from what the user called it.
    pub id: String,
    pub preset: String,
    pub name: String,
    pub base: String,
    pub wire: Wire,
    #[serde(default)]
    pub models: Vec<OwnModel>,
    /// Models the user chose not to have in their lists.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Set for a provider whose models are added one by one: the ids the user added. Then only
    /// these are in the lists, and `hidden` is not looked at.
    #[serde(default)]
    pub chosen: Option<Vec<String>>,
    /// When the models were last asked for (seconds since 1970).
    #[serde(default)]
    pub fetched: u64,
    /// The key came from signing in (OpenRouter), not from being pasted.
    #[serde(default)]
    pub signed_in: bool,
    /// For a server that does not say how much its models hold: what the user said, if anything.
    #[serde(default)]
    pub context: Option<u64>,
    /// Set when the provider answered the key but not its list of models. The provider stays saved,
    /// and a model can still be added by its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub providers: Vec<Provider>,
}

static SAVED_CACHE: LazyLock<std::sync::Mutex<Option<(std::path::PathBuf, Option<std::time::SystemTime>, u64, Saved)>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));

fn path() -> std::path::PathBuf {
    crate::settings::home_dir().join("providers.json")
}

pub fn load() -> Saved {
    let p = path();
    let meta = std::fs::metadata(&p).ok();
    let stamp = meta.as_ref().and_then(|m| m.modified().ok());
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    if let Ok(cache) = SAVED_CACHE.lock() {
        if let Some((ref cp, cm, cl, ref saved)) = *cache {
            if cp == &p && cm == stamp && cl == len {
                return saved.clone();
            }
        }
    }
    let saved: Saved = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if let Ok(mut cache) = SAVED_CACHE.lock() {
        *cache = Some((p, stamp, len, saved.clone()));
    }
    saved
}

fn save(saved: &Saved) -> Result<(), String> {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(saved).map_err(|e| e.to_string())?;
    // Written beside the file and moved over it, so a crash never leaves half a list.
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| format!("could not save your providers ({e})"))?;
    if let Ok(mut cache) = SAVED_CACHE.lock() {
        *cache = None;
    }
    Ok(())
}

// ---- Keys: in the system keychain, one per provider, per LS Code home (a test home never shares them) ----

/// Reads a saved provider API key from the OS keychain by preset ID (e.g. `"groq"`, `"openai"`).
/// Used for optional features such as automatic voice-note transcription on channels.
pub(crate) fn saved_key_for_preset(preset_id: &str) -> Option<String> {
    let saved = load();
    let p = saved
        .providers
        .iter()
        .find(|p| p.preset.eq_ignore_ascii_case(preset_id) || p.id.eq_ignore_ascii_case(preset_id))?;
    load_key(p).filter(|k| !k.trim().is_empty())
}

/// Fast local check (no OS keychain lookup) for whether a preset provider is configured.
pub(crate) fn has_configured_preset(preset_id: &str) -> bool {
    load()
        .providers
        .iter()
        .any(|p| p.preset.eq_ignore_ascii_case(preset_id) || p.id.eq_ignore_ascii_case(preset_id))
}

fn secret_entry(id: &str) -> Option<keyring::Entry> {
    // Tests have a home of their own, so they never read or write a real key.
    #[cfg(test)]
    let home = format!("@test:{}", crate::settings::home_dir().display());
    #[cfg(not(test))]
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new("lscode", &format!("provider:{id}{home}")).ok()
}

/// A provider's key, if one is saved for the address the provider has now. A key is kept together
/// with the address it was saved for and is given out for that address only: the list of providers
/// is an ordinary file, and whoever changes an address in it (a program, or an AI that was talked
/// into it) must not get the key sent to a server of their choosing.
/// Process-local cache of BYOK provider keys (keyed by `(home, id, base)`) so opening `/settings`,
/// extending model lists, or attaching to the daemon never repeats blocking OS keychain IPC.
static KEY_CACHE: std::sync::LazyLock<RwLock<HashMap<(std::path::PathBuf, String, String), Option<String>>>> =
    std::sync::LazyLock::new(|| RwLock::new(HashMap::new()));

fn load_key(p: &Provider) -> Option<String> {
    let cache_key = (crate::settings::home_dir(), p.id.clone(), p.base.clone());
    if let Ok(r) = KEY_CACHE.read() {
        if let Some(v) = r.get(&cache_key) {
            return v.clone();
        }
    }
    let found = (|| -> Option<String> {
        let kept: Value = serde_json::from_str(&secret_entry(&p.id)?.get_password().ok()?).ok()?;
        (kept.get("base").and_then(Value::as_str) == Some(p.base.as_str()))
            .then(|| kept.get("key").and_then(Value::as_str).unwrap_or("").to_string())
    })();
    if let Ok(mut w) = KEY_CACHE.write() {
        w.insert(cache_key, found.clone());
    }
    found
}

fn save_key(p: &Provider, key: &str) -> Result<(), String> {
    secret_entry(&p.id)
        .ok_or("the system keychain is not available")?
        .set_password(&json!({ "key": key, "base": p.base }).to_string())
        .map_err(|e| format!("could not save the key to the system keychain ({e})"))?;
    if let Ok(mut w) = KEY_CACHE.write() {
        let home = crate::settings::home_dir();
        w.retain(|(h, id, _), _| !(h == &home && id == &p.id));
        w.insert((home, p.id.clone(), p.base.clone()), Some(key.to_string()));
    }
    Ok(())
}

fn delete_key(id: &str) {
    if let Some(e) = secret_entry(id) {
        let _ = e.delete_credential();
    }
    if let Ok(mut w) = KEY_CACHE.write() {
        let home = crate::settings::home_dir();
        w.retain(|(h, pid, _), _| !(h == &home && pid == id));
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A provider id from a name the user typed: lower-case letters, digits and dashes, at most 48 of
/// them (long enough that "Company Gateway Staging" and "Company Gateway Production" stay two
/// ids), and never ending in a dash, also where the cut falls.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let cut: String = out.trim_matches('-').chars().take(48).collect();
    cut.trim_end_matches('-').to_string()
}

// ---- What is switched on in this process ----

/// A provider that can be used right now: its details, its key, and what its server has refused.
pub struct Route {
    pub provider: Provider,
    key: String,
    /// Optional request fields refused per model on this provider (never contaminating sibling models).
    dropped: Mutex<HashMap<String, HashSet<&'static str>>>,
    /// The largest reply this account can pay for, when the server said its credit would not
    /// cover the size asked for. Kept for the session, so every later request starts there.
    limit: Mutex<Option<u32>>,
}

static ACTIVE: RwLock<Vec<Arc<Route>>> = RwLock::new(Vec::new());

/// Cached OpenAI-compatible routes for local runtimes so adaptive `dropped` optional-field
/// learning persists across turns instead of paying a failed round-trip every turn.
static LOCAL_ROUTES: std::sync::LazyLock<Mutex<HashMap<(String, String), Arc<Route>>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Builds (or returns a cached) OpenAI-compatible route for a local runtime (LM Studio, Ollama,
/// llama.cpp, etc.) so local models share the exact same streaming, tool-calling, and adaptive retry engine.
pub fn local_route(name: &str, base: &str) -> Arc<Route> {
    let clean_base = base.trim_end_matches('/').to_string();
    let key = (name.to_string(), clean_base.clone());
    if let Ok(mut map) = LOCAL_ROUTES.lock() {
        if let Some(existing) = map.get(&key) {
            return existing.clone();
        }
        let r = Arc::new(Route {
            provider: Provider {
                id: "local".to_string(),
                preset: CUSTOM.to_string(),
                name: name.to_string(),
                base: clean_base,
                wire: Wire::OpenAi,
                context: None,
                models: Vec::new(),
                hidden: Vec::new(),
                chosen: None,
                fetched: 0,
                problem: None,
                signed_in: false,
            },
            key: String::new(),
            dropped: Mutex::new(HashMap::new()),
            limit: Mutex::new(None),
        });
        if map.len() > 32 {
            map.clear();
        }
        map.insert(key, r.clone());
        return r;
    }
    Arc::new(Route {
        provider: Provider {
            id: "local".to_string(),
            preset: CUSTOM.to_string(),
            name: name.to_string(),
            base: clean_base,
            wire: Wire::OpenAi,
            context: None,
            models: Vec::new(),
            hidden: Vec::new(),
            chosen: None,
            fetched: 0,
            problem: None,
            signed_in: false,
        },
        key: String::new(),
        dropped: Mutex::new(HashMap::new()),
        limit: Mutex::new(None),
    })
}

/// Builds (or returns a cached) route for an API-backed subscription endpoint (e.g. Z.AI GLM Coding Plan)
/// so it shares LS Code's native streaming, tool-calling, reasoning, and adaptive field fallback engine.
pub fn direct_route(id: &str, name: &str, base: &str, wire: Wire, key: &str) -> Arc<Route> {
    let clean_base = base.trim_end_matches('/').to_string();
    let cache_key = (format!("sub:{id}:{name}:{key_hash}", key_hash = key.len()), clean_base.clone());
    if let Ok(mut map) = LOCAL_ROUTES.lock() {
        if let Some(existing) = map.get(&cache_key) {
            if existing.key == key && existing.provider.wire == wire {
                return existing.clone();
            }
        }
        let r = Arc::new(Route {
            provider: Provider {
                id: id.to_string(),
                preset: CUSTOM.to_string(),
                name: name.to_string(),
                base: clean_base,
                wire,
                context: None,
                models: Vec::new(),
                hidden: Vec::new(),
                chosen: None,
                fetched: 0,
                problem: None,
                signed_in: false,
            },
            key: key.to_string(),
            dropped: Mutex::new(HashMap::new()),
            limit: Mutex::new(None),
        });
        if map.len() > 48 {
            map.clear();
        }
        map.insert(cache_key, r.clone());
        return r;
    }
    Arc::new(Route {
        provider: Provider {
            id: id.to_string(),
            preset: CUSTOM.to_string(),
            name: name.to_string(),
            base: clean_base,
            wire,
            context: None,
            models: Vec::new(),
            hidden: Vec::new(),
            chosen: None,
            fetched: 0,
            problem: None,
            signed_in: false,
        },
        key: key.to_string(),
        dropped: Mutex::new(HashMap::new()),
        limit: Mutex::new(None),
    })
}

/// The provider behind a model id, and the model's own id there. None for a LessStrict model.
pub fn route(model: &str) -> Option<(Arc<Route>, String)> {
    let (pid, mid) = model.split_once(':')?;
    let active = ACTIVE.read().ok()?;
    active.iter().find(|r| r.provider.id == pid).map(|r| (r.clone(), mid.to_string()))
}

/// Why a model of the user's own cannot be used right now, as the end of a sentence.
pub fn why_gone(model: &str) -> String {
    let id = model.split(':').next().unwrap_or("");
    match load().providers.iter().find(|p| p.id == id) {
        None => "its provider is not connected on this computer".to_string(),
        Some(p) if p.preset != CUSTOM && load_key(p).is_none_or(|k| k.is_empty()) => {
            // A key that is there, but was saved for another address than the provider has now.
            let moved = secret_entry(&p.id).and_then(|e| e.get_password().ok()).is_some();
            if moved { format!("the address of {} was changed since its key was saved, so the key is not used (replace the key under /providers)", p.name) } else { format!("the key of {} is not in the system keychain (replace it under /providers)", p.name) }
        }
        Some(p) if !p.models.iter().any(|m| format!("{}:{}", p.id, m.id) == model && shown(p, m)) => format!("it is not among the models of {} in your lists", p.name),
        Some(_) => "AI providers of your own are switched off at LessStrict at the moment".to_string(),
    }
}

/// What to say when a model of the user's own is asked for and cannot be used.
pub fn gone(model: &str) -> String {
    format!("{model} is a model of your own, and {}. Choose another model with /model, or see /providers.", why_gone(model))
}

/// Whether a model of a provider is in the user's lists.
fn shown(p: &Provider, m: &OwnModel) -> bool {
    match &p.chosen {
        Some(chosen) => chosen.contains(&m.id),
        None => !p.hidden.contains(&m.id),
    }
}

fn as_info(p: &Provider, m: &OwnModel) -> ModelInfo {
    ModelInfo {
        id: format!("{}:{}", p.id, m.id),
        name: if m.name.trim().is_empty() { m.id.clone() } else { m.name.clone() },
        description: None,
        context_length: if m.context > 0 { m.context } else { p.context.unwrap_or(USUAL_CONTEXT) },
        max_output_tokens: m.max_output,
        pricing: Pricing { input_per_1m: m.input_per_1m, output_per_1m: m.output_per_1m },
        capabilities: Capabilities { vision: m.vision, video: false, audio: false, tools: m.tools, reasoning: m.reasoning },
        effort_levels: m.efforts.iter().map(|e| EffortLevel { id: e.clone(), name: effort_name(e) }).collect(),
        default_effort: None,
        free: false,
        free_until: String::new(),
        provider: p.name.clone(),
        local: false,
        local_runtime: String::new(),
        local_size: String::new(),
        subscription: String::new(),
        team_name: String::new(),
        team_provider: String::new(),
        team_provider_id: String::new(),
        max_images: None,
        max_image_bytes: None,
        max_single_image_bytes: None,
    }
}

fn effort_name(id: &str) -> String {
    match id {
        "xhigh" => "Extra high".to_string(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Puts the user's own models after LessStrict's in a model list, and switches their providers on
/// for this process. With `allowed` false (the feature is off at LessStrict)
/// they are taken out and switched off. Safe to call again whenever the saved list changed.
pub fn extend(models: &mut Vec<ModelInfo>, allowed: bool) {
    models.retain(|m| m.provider.is_empty());
    let mut routes: Vec<Arc<Route>> = Vec::new();
    if allowed {
        for p in load().providers {
            // A local server may need no key at all; every other provider is of no use without one.
            let key = load_key(&p).unwrap_or_default();
            if key.is_empty() && p.preset != CUSTOM {
                continue;
            }
            for m in p.models.iter().filter(|m| shown(&p, m)) {
                models.push(as_info(&p, m));
            }
            // What one of its requests learned about the server is kept across a reload.
            let known = ACTIVE.read().ok().and_then(|a| a.iter().find(|r| r.provider.id == p.id && r.provider.base == p.base).map(|r| r.dropped.lock().map(|d| d.clone()).unwrap_or_default())).unwrap_or_default();
            let cap = ACTIVE.read().ok().and_then(|a| a.iter().find(|r| r.provider.id == p.id && r.provider.base == p.base).and_then(|r| r.limit.lock().ok().and_then(|l| *l)));
            routes.push(Arc::new(Route { provider: p, key, dropped: Mutex::new(known), limit: Mutex::new(cap) }));
        }
    }
    if let Ok(mut active) = ACTIVE.write() {
        *active = routes;
    }
}

// ---- Adding, refreshing, removing ----

fn http() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(crate::settings::Settings::load().proxy_mode, 20, None, Some(60))
        .map_err(|e| format!("could not set up the network client ({e})"))
}

/// What the user gave to add a provider.
#[derive(Default, Clone)]
pub struct Adding {
    /// A preset's id, or `custom`.
    pub preset: String,
    /// For `custom`: what to call it. Otherwise ignored.
    pub name: String,
    /// For `custom`: the server's address up to and including `/v1`.
    pub base: String,
    pub key: String,
    /// For `custom`: how many tokens its models hold, when the user knows.
    pub context: Option<u64>,
    pub signed_in: bool,
    /// For `custom`: the id of the saved provider this changes (its Change key form). Without it
    /// the custom provider is a new one, and a name one of the saved providers has is refused.
    pub replace_id: Option<String>,
}

/// The saved provider that already has the name typed for a custom one, if any: the same id, or a
/// name that makes the same id. The second also finds a provider whose id was cut at 24 characters
/// before ids could be 48 long. `except` is the provider being changed, which may keep its name.
pub fn name_taken<'a>(saved: &'a Saved, name: &str, except: Option<&str>) -> Option<&'a Provider> {
    let id = slug(name);
    if id.is_empty() {
        return None;
    }
    saved.providers.iter().filter(|x| Some(x.id.as_str()) != except).find(|x| x.id == id || slug(&x.name) == id)
}

/// What to say when a new custom provider would take the name of a saved one.
fn taken_note(other: &Provider) -> String {
    format!("You already have a provider called \"{}\" ({}). To change its key or address, use Change key on it; to keep both, give this one another name.", other.name, other.id)
}

/// What adding with `a` comes to, decided before any key is read or any server is asked: the
/// provider to save, and the saved one it takes the place of. A preset takes the place of its own
/// entry. A custom provider takes the place of one only when `replace_id` names it (and keeps that
/// provider's id); otherwise it is new, and may not have a name a saved provider has.
fn prepare(a: &Adding, saved: &Saved) -> Result<(Provider, Option<Provider>), String> {
    match preset(&a.preset) {
        Some(pre) => {
            let old = saved.providers.iter().find(|x| x.id == pre.id).cloned();
            Ok((Provider { id: pre.id.to_string(), preset: pre.id.to_string(), name: pre.name.to_string(), base: pre.base.to_string(), wire: pre.wire, models: vec![], hidden: vec![], chosen: None, fetched: 0, signed_in: a.signed_in, context: None, problem: None }, old))
        }
        None if a.preset == CUSTOM => {
            let name = a.name.trim().to_string();
            let made = slug(&name);
            if made.is_empty() {
                return Err("Give it a name, such as Ollama.".to_string());
            }
            if preset(&made).is_some() {
                return Err(format!("\"{name}\" is the name of a provider LS Code already knows. Choose it from the list instead, or give this one another name."));
            }
            let old = a.replace_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).and_then(|id| saved.providers.iter().find(|x| x.id == id && x.preset == CUSTOM)).cloned();
            if let Some(other) = name_taken(saved, &name, old.as_ref().map(|o| o.id.as_str())) {
                return Err(taken_note(other));
            }
            let base = a.base.trim().trim_end_matches('/').to_string();
            if !(base.starts_with("https://") || base.starts_with("http://")) {
                return Err("The address must start with https:// (or http:// for a server on this computer), for example http://localhost:11434/v1".to_string());
            }
            let id = old.as_ref().map(|o| o.id.clone()).unwrap_or(made);
            Ok((Provider { id, preset: CUSTOM.to_string(), name, base, wire: Wire::OpenAi, models: vec![], hidden: vec![], chosen: None, fetched: 0, signed_in: false, context: a.context.filter(|c| *c >= 2000), problem: None }, old))
        }
        None => Err("That is not a provider LS Code knows.".to_string()),
    }
}

/// The key to add `p` with: the one typed, or else the key saved for `old` (read by `kept`), but
/// only while `p` has the address that key was saved for. A saved key is never sent anywhere else.
/// A custom provider whose address changed is refused rather than quietly sent without its key;
/// a preset gets no key here, so the user is asked to paste it.
fn key_to_use(typed: &str, p: &Provider, old: Option<&Provider>, kept: impl FnOnce(&Provider) -> Option<String>) -> Result<String, String> {
    let typed = typed.trim();
    if !typed.is_empty() {
        return Ok(typed.to_string());
    }
    let Some(old) = old else { return Ok(String::new()) };
    let key = kept(old).unwrap_or_default();
    if key.is_empty() || old.base == p.base {
        return Ok(key);
    }
    if p.preset == CUSTOM {
        return Err(format!("The address of {} changed, and a saved key is only sent to the address it was saved for. Paste the key again for the new address (if the server there needs no key, remove {} and add it again).", old.name, old.name));
    }
    Ok(String::new())
}

/// Adds a provider, or changes a saved one (a preset's own entry, or the custom provider
/// `replace_id` names): asks it for its models with the key given, and only when that works
/// saves the key and the list.
pub async fn add(a: Adding) -> Result<Provider, String> {
    let (mut p, old) = prepare(&a, &load())?;
    // Development builds can point a known provider at a stand-in server, for tests:
    // LSCODE_PROVIDER_ANTHROPIC=http://127.0.0.1:4600/v1. Release builds always use the real address.
    if cfg!(debug_assertions) {
        if let Ok(base) = std::env::var(format!("LSCODE_PROVIDER_{}", p.id.to_uppercase().replace('-', "_"))) {
            p.base = base.trim_end_matches('/').to_string();
        }
    }
    // An empty key field keeps the saved key, for the address it was saved for only.
    let key = key_to_use(&a.key, &p, old.as_ref(), load_key)?;
    if key.is_empty() && p.preset != CUSTOM {
        return Err(format!("Paste your {} key.", p.name));
    }
    // A provider that answers the key but not /models (or lists nothing) is still saved: the user
    // can add a model by id. The key is checked by the model list call whenever there is one.
    match fetch_models(&http()?, &p, &key).await {
        Ok(models) => {
            p.models = models;
            p.problem = None;
        }
        Err(e) => {
            p.models = vec![];
            p.problem = Some(e);
        }
    }
    p.fetched = now();
    let mut saved = load();
    // Another window may have added a provider with this name while the server was being asked.
    if old.is_none() && p.preset == CUSTOM {
        if let Some(other) = name_taken(&saved, &p.name, None) {
            return Err(taken_note(other));
        }
    }
    if key.is_empty() && p.preset == CUSTOM {
        // A custom server with no key: an old key for the same name is not left behind.
        delete_key(&p.id);
    } else if !key.is_empty() {
        save_key(&p, &key)?;
    }
    match saved.providers.iter().find(|x| x.id == p.id) {
        // Choices about which models show are kept when a key is replaced.
        Some(old) => {
            keep_manual(&mut p.models, &old.models);
            p.hidden = old.hidden.iter().filter(|h| p.models.iter().any(|m| &m.id == *h)).cloned().collect();
            p.chosen = old.chosen.as_ref().map(|c| c.iter().filter(|id| p.models.iter().any(|m| &m.id == *id)).cloned().collect());
        }
        // A provider with a great many models starts with none in the lists.
        // OpenRouter has hundreds, whatever its list says today.
        None if p.preset == "openrouter" || p.models.len() > CROWDED => p.chosen = Some(vec![]),
        None => {}
    }
    saved.providers.retain(|x| x.id != p.id);
    saved.providers.push(p.clone());
    save(&saved)?;
    Ok(p)
}

/// What to say once a provider is connected.
pub fn added_note(p: &Provider) -> String {
    let usable = p.models.len();
    if let Some(problem) = &p.problem {
        return format!("{} saved, but its model list could not be read: {problem} Add a model by its id.", p.name);
    }
    match &p.chosen {
        Some(chosen) if chosen.is_empty() => format!("{} connected. It has {usable} models, so none were added automatically.", p.name),
        Some(chosen) => format!("{} connected, with the {} model{} you added before.", p.name, chosen.len(), if chosen.len() == 1 { "" } else { "s" }),
        None => format!("{} connected. {usable} model{} added.", p.name, if usable == 1 { "" } else { "s" }),
    }
}

/// Asks a saved provider for its models again. Returns how many it has now.
pub async fn refresh(id: &str) -> Result<usize, String> {
    let mut saved = load();
    let Some(p) = saved.providers.iter_mut().find(|p| p.id == id) else { return Err(format!("There is no provider called {id}.")) };
    let key = load_key(p).unwrap_or_default();
    if key.is_empty() && p.preset != CUSTOM && !p.signed_in {
        return Err(format!("The key of {} is not in the system keychain any more. Replace the key first.", p.name));
    }
    let mut models = match fetch_models(&http()?, p, &key).await {
        Ok(models) => {
            p.problem = None;
            models
        }
        Err(e) => {
            p.problem = Some(e);
            p.models.clone()
        }
    };
    keep_manual(&mut models, &p.models);
    p.models = models;
    p.hidden.retain(|h| p.models.iter().any(|m| &m.id == h));
    if let Some(chosen) = &mut p.chosen {
        chosen.retain(|id| p.models.iter().any(|m| &m.id == id));
    }
    p.fetched = now();
    let n = p.models.len();
    save(&saved)?;
    Ok(n)
}

/// Models the user added by id that the provider's list does not name stay when the list is asked for again.
fn keep_manual(fresh: &mut Vec<OwnModel>, old: &[OwnModel]) {
    for m in old.iter().filter(|m| m.manual) {
        if !fresh.iter().any(|x| x.id == m.id) {
            fresh.push(m.clone());
        }
    }
}

pub fn remove(id: &str) -> Result<bool, String> {
    let mut saved = load();
    let before = saved.providers.len();
    saved.providers.retain(|p| p.id != id);
    if saved.providers.len() == before {
        return Ok(false);
    }
    save(&saved)?;
    delete_key(id);
    Ok(true)
}

/// Which model of a provider the user means by what they typed: its id, its name, or a part of
/// either that fits one model only. `Err` lists the candidates when several fit.
fn find_model<'a>(p: &'a Provider, typed: &str) -> Result<Option<&'a OwnModel>, String> {
    let want = typed.trim().to_lowercase();
    let usable: Vec<&OwnModel> = p.models.iter().collect();
    if let Some(m) = usable.iter().find(|m| m.id.to_lowercase() == want || (!m.name.is_empty() && m.name.to_lowercase() == want)) {
        return Ok(Some(m));
    }
    let fits: Vec<&&OwnModel> = usable.iter().filter(|m| m.id.to_lowercase().contains(&want) || m.name.to_lowercase().contains(&want)).collect();
    match fits.len() {
        0 => Ok(None),
        1 => Ok(Some(fits[0])),
        n => Err(format!("{n} models of {} fit \"{}\": {}{}. Type more of the one you mean.", p.name, typed.trim(), fits.iter().take(8).map(|m| m.id.as_str()).collect::<Vec<_>>().join(", "), if n > 8 { ", and more" } else { "" })),
    }
}

/// Puts a model of a provider into the user's lists. `typed` is its id (or enough of it, or of its
/// name, to mean one model). Returns the model's id. A server LS Code knows nothing about may have
/// models its own list does not name: there, an id that is not listed is taken at the user's word.
pub fn add_model(id: &str, typed: &str) -> Result<String, String> {
    let mut saved = load();
    let Some(p) = saved.providers.iter_mut().find(|p| p.id == id) else { return Err(format!("There is no provider called {id}.")) };
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Type the model's id.".to_string());
    }
    let model = match find_model(p, typed)? {
        Some(m) => m.id.clone(),
        None if !typed.contains(char::is_whitespace) => {
            p.models.push(OwnModel { id: typed.to_string(), tools: true, manual: true, ..OwnModel::default() });
            typed.to_string()
        }
        None => return Err(format!("{} lists no model called \"{typed}\". Copy the id from its website.", p.name)),
    };
    match &mut p.chosen {
        Some(chosen) => {
            if !chosen.contains(&model) {
                chosen.push(model.clone());
            }
        }
        None => p.hidden.retain(|h| h != &model),
    }
    save(&saved)?;
    Ok(model)
}

/// Takes a model of a provider out of the user's lists.
pub fn remove_model(id: &str, model: &str) -> Result<(), String> {
    let mut saved = load();
    let Some(p) = saved.providers.iter_mut().find(|p| p.id == id) else { return Err(format!("There is no provider called {id}.")) };
    match &mut p.chosen {
        Some(chosen) => chosen.retain(|c| c != model),
        None => {
            if !p.hidden.iter().any(|h| h == model) {
                p.hidden.push(model.to_string());
            }
        }
    }
    p.models.retain(|m| !(m.manual && m.id == model));
    save(&saved)
}

/// Switches a provider between the two ways: `pick` true, only the models the user adds are in the
/// lists; false, all of them are, except the ones hidden. Going to `pick`, what is in the lists now
/// stays, unless that is the whole of a great many.
pub fn set_pick(id: &str, pick: bool) -> Result<(), String> {
    let mut saved = load();
    let Some(p) = saved.providers.iter_mut().find(|p| p.id == id) else { return Err(format!("There is no provider called {id}.")) };
    if pick && p.chosen.is_none() {
        let now: Vec<String> = p.models.iter().filter(|m| shown(p, m)).map(|m| m.id.clone()).collect();
        p.chosen = Some(if now.len() > CROWDED { vec![] } else { now });
    } else if !pick {
        p.chosen = None;
    }
    save(&saved)
}

/// The saved providers for a settings page: everything but the keys.
pub fn view() -> Value {
    let list: Vec<Value> = load()
        .providers
        .iter()
        .map(|p| {
            let usable: Vec<&OwnModel> = p.models.iter().collect();
            json!({
                "id": p.id, "name": p.name, "preset": p.preset, "base": p.base, "signed_in": p.signed_in, "problem": p.problem,
                "has_key": load_key(p).map(|k| !k.is_empty()).unwrap_or(false),
                "fetched": p.fetched,
                // True: only the models the user adds are in the lists.
                "pick": p.chosen.is_some(),
                "shown": usable.iter().filter(|m| shown(p, m)).count(),
                "models": usable.iter().map(|m| json!({ "id": m.id, "name": if m.name.is_empty() { &m.id } else { &m.name }, "shown": shown(p, m), "context": if m.context > 0 { m.context } else { p.context.unwrap_or(USUAL_CONTEXT) } })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "providers": list, "presets": PRESETS.iter().map(|p| json!({ "id": p.id, "name": p.name, "keys_at": p.keys_at, "sign_in": p.id == "openrouter" })).collect::<Vec<_>>() })
}

/// Official API provider credentials & model metadata read from the local OS keychain strictly when
/// a Team Owner/Admin explicitly accepts the server-storage consent alert to share a key with their team.
pub struct TeamSharePayload {
    pub slug: String,
    pub name: String,
    pub wire: &'static str,
    pub base_url: String,
    pub api_key: String,
    pub allowed_models: Vec<String>,
    pub models: Vec<Value>,
}

/// Builds the upload payload for an explicitly consented Team API key share from a local BYOK provider.
pub fn team_share_payload(id: &str) -> Result<TeamSharePayload, String> {
    let saved = load();
    let p = saved
        .providers
        .into_iter()
        .find(|x| x.id == id)
        .ok_or_else(|| format!("Provider \"{id}\" was not found on this computer."))?;
    let key = load_key(&p)
        .map(|k| k.trim().to_string())
        .filter(|k| k.len() >= 6)
        .ok_or_else(|| format!("No saved API key found in your keychain for {}. Save a valid key first.", p.name))?;
    let base = p.base.trim().trim_end_matches('/').to_string();
    if !base.starts_with("https://") {
        return Err(format!(
            "{} uses a non-HTTPS or local endpoint ({base}). Only public HTTPS provider APIs can be shared through LessStrict Teams.",
            p.name
        ));
    }
    let low = base.to_ascii_lowercase();
    if low.contains("://localhost") || low.contains("://127.") || low.contains("://10.") || low.contains("://192.168.") {
        return Err(format!("Local network endpoint ({base}) cannot be shared through LessStrict servers."));
    }
    let wire = match p.wire {
        Wire::Anthropic => "ANTHROPIC",
        Wire::OpenAi => "OPENAI_COMPATIBLE",
    };
    let visible: Vec<&OwnModel> = p.models.iter().filter(|m| shown(&p, m)).collect();
    let allowed_models: Vec<String> = visible.iter().map(|m| m.id.clone()).take(200).collect();
    let models: Vec<Value> = p
        .models
        .iter()
        .take(200)
        .map(|m| {
            json!({
                "id": m.id,
                "name": if m.name.is_empty() { &m.id } else { &m.name },
                "context_length": if m.context >= 4096 { m.context } else { p.context.unwrap_or(USUAL_CONTEXT) },
                "vision": m.vision,
                "video": false,
                "audio": false,
                "reasoning": m.reasoning,
                "tools": m.tools,
                "input_per_1m": m.input_per_1m,
                "output_per_1m": m.output_per_1m,
            })
        })
        .collect();
    Ok(TeamSharePayload {
        slug: p.id,
        name: p.name,
        wire,
        base_url: base,
        api_key: key,
        allowed_models,
        models,
    })
}

// ---- Asking a provider which models it has ----

/// Ids that are not for conversation: pictures, speech, search-only and the like.
const NOT_CHAT: &[&str] = &["embed", "whisper", "tts", "dall-e", "image", "audio", "realtime", "moderation", "transcribe", "babbage", "davinci", "sora", "rerank", "guard", "speech", "veo", "imagen", "aqa", "video", "lyria", "ocr", "computer-use", "native-audio", "search-preview", "deep-research", "robotics"];

fn chat_id(id: &str) -> bool {
    let l = id.to_lowercase();
    !NOT_CHAT.iter().any(|w| l.contains(w))
}

async fn get_json(p: &Provider, r: reqwest::RequestBuilder) -> Result<Value, String> {
    let res = r.send().await.map_err(|e| format!("{} could not be reached ({}). Check the address and your connection.", p.name, short(&e)))?;
    let status = res.status().as_u16();
    let text = res.text().await.unwrap_or_default();
    if status == 401 || status == 403 {
        return Err(format!("{} did not accept that key. Check that it is copied whole and still valid.", p.name));
    }
    if !(200..300).contains(&status) {
        return Err(format!("{} answered with an error ({status}): {}", p.name, said(&text)));
    }
    serde_json::from_str(&text).map_err(|_| format!("{} answered with something that is not a list of models. Is the address right? It usually ends in /v1.", p.name))
}

async fn fetch_models(http: &reqwest::Client, p: &Provider, key: &str) -> Result<Vec<OwnModel>, String> {
    if p.wire == Wire::Anthropic {
        let r = http.get(format!("{}/models?limit=1000", p.base)).header("x-api-key", key).header("anthropic-version", ANTHROPIC_VERSION);
        return Ok(claude_models(&get_json(p, r).await?));
    }
    if p.preset == "google" {
        // Google's own list says how much each model holds; the OpenAI-shaped one does not.
        let own = http.get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000").header("x-goog-api-key", key);
        if let Ok(v) = get_json(p, own).await {
            let list = google_models(&v);
            if !list.is_empty() {
                return Ok(list);
            }
        }
    }
    if p.preset == "openrouter" {
        // OpenRouter shows its list of models to anyone, so a wrong key would pass for a good one
        // until the first request. The key is checked on its own first.
        if let Ok(res) = http.get(format!("{}/key", p.base)).bearer_auth(key).send().await {
            if matches!(res.status().as_u16(), 401 | 403) {
                return Err(format!("{} did not accept that key. Check that it is copied whole and still valid.", p.name));
            }
        }
    }
    let mut r = http.get(format!("{}/models", p.base));
    if !key.is_empty() {
        r = r.bearer_auth(key);
    }
    Ok(listed_models(&p.preset, &get_json(p, r).await?))
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f as u64))).unwrap_or(0)
}

fn has(v: &Value, key: &str, word: &str) -> bool {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().any(|x| x.as_str() == Some(word))).unwrap_or(false)
}

/// The models of an OpenAI-shaped `/models` answer, read the way each known provider writes it.
fn listed_models(preset: &str, v: &Value) -> Vec<OwnModel> {
    let rows = v.get("data").and_then(Value::as_array).or_else(|| v.get("models").and_then(Value::as_array)).or_else(|| v.as_array()).cloned().unwrap_or_default();
    let mut out: Vec<OwnModel> = Vec::new();
    for row in &rows {
        let Some(id) = row.get("id").and_then(Value::as_str).or_else(|| row.get("name").and_then(Value::as_str)).map(|s| s.trim_start_matches("models/").to_string()) else { continue };
        if id.is_empty() || !chat_id(&id) {
            continue;
        }
        let l = id.to_lowercase();
        let mut m = OwnModel { id: id.clone(), tools: true, ..OwnModel::default() };
        match preset {
            "openrouter" => {
                m.name = row.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                m.context = num(row, "context_length");
                m.max_output = row.get("top_provider").map(|t| num(t, "max_completion_tokens")).unwrap_or(0);
                m.tools = has(row, "supported_parameters", "tools");
                m.reasoning = has(row, "supported_parameters", "reasoning");
                m.vision = row.get("architecture").map(|a| has(a, "input_modalities", "image")).unwrap_or(false);
                let price = |k: &str| row.get("pricing").and_then(|p| p.get(k)).and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64())).unwrap_or(0.0).max(0.0) * 1_000_000.0;
                m.input_per_1m = price("prompt");
                m.output_per_1m = price("completion");
                if m.reasoning {
                    m.efforts = levels(&["low", "medium", "high"]);
                }
            }
            "mistral" => {
                let caps = row.get("capabilities").cloned().unwrap_or(Value::Null);
                if caps.get("completion_chat").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                m.tools = caps.get("function_calling").and_then(Value::as_bool).unwrap_or(true);
                m.vision = caps.get("vision").and_then(Value::as_bool).unwrap_or(false);
                m.context = num(row, "max_context_length");
            }
            "groq" => {
                if row.get("active").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                // Speech, transcription and safety models are listed here too; only chat belongs in the lists.
                let outputs = row.get("output_modalities").and_then(Value::as_array);
                if outputs.is_some_and(|o| !o.iter().any(|x| x.as_str() == Some("text"))) {
                    continue;
                }
                if row.get("pricing").map(|p| p.get("completion").is_none()).unwrap_or(false) {
                    continue;
                }
                m.name = row.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                m.context = num(row, "context_window");
                m.max_output = num(row, "max_completion_tokens");
                m.reasoning = has(row, "supported_features", "reasoning");
                if m.reasoning {
                    m.efforts = levels(&["low", "medium", "high"]);
                }
                m.vision = row.get("input_modalities").is_some_and(|_| has(row, "input_modalities", "image"));
                let price = |k: &str| row.get("pricing").and_then(|p| p.get(k)).and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok())).unwrap_or(0.0).max(0.0) * 1_000_000.0;
                m.input_per_1m = price("prompt");
                m.output_per_1m = price("completion");
            }
            "openai" => {
                // Models that only answer on OpenAI's other endpoint cannot be used here.
                if l.contains("codex") || l.ends_with("-pro") || l.contains("-pro-") || l.starts_with("text-") {
                    continue;
                }
                let thinks = l.starts_with("gpt-5") || l.starts_with("gpt-6") || (l.starts_with('o') && l.chars().nth(1).is_some_and(|c| c.is_ascii_digit()));
                m.reasoning = thinks;
                m.vision = !l.contains("3.5");
                m.context = if l.starts_with("gpt-5") || l.starts_with("gpt-6") { 400_000 } else if thinks { 200_000 } else if l.starts_with("gpt-4.1") { 1_000_000 } else { USUAL_CONTEXT };
                if thinks {
                    m.efforts = levels(&["low", "medium", "high"]);
                }
            }
            "google" => {
                if !l.starts_with("gemini") {
                    continue;
                }
                google_traits(&mut m);
            }
            "xai" => {
                if !l.starts_with("grok") {
                    continue;
                }
                // Pictures and clips are made on another endpoint: the lists hold conversation models.
                if l.contains("imagine") {
                    continue;
                }
                m.context = num(row, "context_length");
                m.name = row.get("name").and_then(Value::as_str).filter(|n| *n != id).unwrap_or("").to_string();
                m.vision = !l.contains("mini") && !l.contains("code");
                // xAI says what each model takes for effort, and what the prices are.
                let efforts = row.get("capabilities").and_then(|c| c.get("reasoning_effort")).and_then(Value::as_array);
                if let Some(list) = efforts {
                    m.efforts = list.iter().filter_map(Value::as_str).filter(|e| *e != "none").map(str::to_string).collect();
                    m.reasoning = !m.efforts.is_empty();
                }
                // xAI states prices in ten-billionths of a dollar per token: 20000 is $2 per million.
                let tick = |k: &str| num(row, k) as f64 / 1e4;
                m.input_per_1m = tick("prompt_text_token_price");
                m.output_per_1m = tick("completion_text_token_price");
            }
            "deepseek" => {
                m.reasoning = true;
                m.efforts = levels(&["low", "high", "max"]);
            }
            _ => {
                m.context = num(row, "context_length").max(num(row, "context_window"));
                // A server that gives its models a name beside the id: the name is what the lists show.
                if row.get("id").is_some() {
                    m.name = row.get("name").and_then(Value::as_str).filter(|n| *n != id).unwrap_or("").to_string();
                }
                // Servers that say what their models can do (the same shape OpenRouter uses).
                if row.get("supported_parameters").is_some() {
                    m.tools = has(row, "supported_parameters", "tools");
                    m.reasoning = has(row, "supported_parameters", "reasoning");
                }
                if row.get("reasoning_efforts").is_some() {
                    m.reasoning = true;
                    m.efforts = row.get("reasoning_efforts").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|e| *e != "off").map(str::to_string).collect()).unwrap_or_default();
                }
                if row.get("vision").and_then(Value::as_bool) == Some(true) {
                    m.vision = true;
                }
                let price = |k: &str| row.get("pricing").and_then(|p| p.get(k)).and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0);
                if row.get("pricing").is_some() {
                    m.input_per_1m = price("input_per_m");
                    m.output_per_1m = price("output_per_m");
                }
            }
        }
        out.push(m);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    if preset != "openrouter" && preset != CUSTOM {
        drop_dated(&mut out);
    }
    out
}

/// The same model under a dated name (`gpt-4o-2024-08-06`, `mistral-large-2411`) is left out when
/// the plain name (or the plain name with `-latest`) is in the list too. Providers list both, and
/// one of them is enough in a list people choose from.
fn drop_dated(models: &mut Vec<OwnModel>) {
    let ids: HashSet<String> = models.iter().map(|m| m.id.clone()).collect();
    let plain = |id: &str| -> Option<String> {
        let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let parts: Vec<&str> = id.split('-').collect();
        let n = parts.len();
        // -2024-08-06, -20250929, -2411 or -0125 at the end.
        let cut = if n > 3 && digits(parts[n - 3], 4) && digits(parts[n - 2], 2) && digits(parts[n - 1], 2) { 3 } else if n > 1 && (digits(parts[n - 1], 8) || digits(parts[n - 1], 4)) { 1 } else { return None };
        Some(parts[..n - cut].join("-"))
    };
    models.retain(|m| match plain(&m.id) {
        Some(base) => !(ids.contains(&base) || ids.contains(&format!("{base}-latest"))),
        None => true,
    });
}

fn levels(l: &[&str]) -> Vec<String> {
    l.iter().map(|s| s.to_string()).collect()
}

fn google_traits(m: &mut OwnModel) {
    let l = m.id.to_lowercase();
    m.vision = true;
    // Everything from 2.5 on thinks, and takes an effort level through the OpenAI-shaped endpoint.
    m.reasoning = !(l.starts_with("gemini-1") || l.starts_with("gemini-2.0") || l.contains("gemma"));
    if m.reasoning {
        m.efforts = levels(&["low", "medium", "high"]);
    }
}

/// Google's own list of models (`/v1beta/models`).
fn google_models(v: &Value) -> Vec<OwnModel> {
    let mut out: Vec<OwnModel> = Vec::new();
    for row in v.get("models").and_then(Value::as_array).cloned().unwrap_or_default() {
        let id = row.get("name").and_then(Value::as_str).unwrap_or("").trim_start_matches("models/").to_string();
        if !id.to_lowercase().starts_with("gemini") || !chat_id(&id) || !has(&row, "supportedGenerationMethods", "generateContent") {
            continue;
        }
        let mut m = OwnModel { id, name: row.get("displayName").and_then(Value::as_str).unwrap_or("").to_string(), context: num(&row, "inputTokenLimit"), max_output: num(&row, "outputTokenLimit"), tools: true, ..OwnModel::default() };
        google_traits(&mut m);
        out.push(m);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Anthropic's list (`/v1/models`), which says for each model what it holds and what it can do.
fn claude_models(v: &Value) -> Vec<OwnModel> {
    let mut out: Vec<OwnModel> = Vec::new();
    for row in v.get("data").and_then(Value::as_array).cloned().unwrap_or_default() {
        let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
        let caps = row.get("capabilities").cloned().unwrap_or(Value::Null);
        let on = |path: &[&str]| path.iter().try_fold(&caps, |v, k| v.get(*k)).and_then(|v| v.get("supported")).and_then(Value::as_bool).unwrap_or(false);
        let adaptive = on(&["thinking", "types", "adaptive"]);
        out.push(OwnModel {
            id: id.to_string(),
            name: row.get("display_name").and_then(Value::as_str).unwrap_or("").to_string(),
            context: num(&row, "max_input_tokens"),
            max_output: num(&row, "max_tokens"),
            vision: on(&["image_input"]),
            tools: true,
            reasoning: adaptive,
            efforts: ["low", "medium", "high", "xhigh", "max"].iter().filter(|l| on(&["effort", **l])).map(|l| l.to_string()).collect(),
            adaptive,
            ..OwnModel::default()
        });
    }
    out
}

// ---- Signing in to OpenRouter (its own sign-in for apps: the answer is a key made for LS Code) ----

fn random(bytes: usize) -> String {
    use base64::Engine;
    use ring::rand::SecureRandom;
    let mut buf = vec![0u8; bytes];
    ring::rand::SystemRandom::new().fill(&mut buf).expect("the system gives random bytes");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn percent(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn unpercent(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        // A percent sign with two hex digits after it is one byte; any other is itself.
        let pair = if bytes[i] == b'%' && i + 2 < bytes.len() { hex(bytes[i + 1]).zip(hex(bytes[i + 2])) } else { None };
        match (bytes[i], pair) {
            (_, Some((high, low))) => {
                out.push(high * 16 + low);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Opens OpenRouter's sign-in page and waits (five minutes at most) for the user to approve.
/// Returns the key OpenRouter made. `open` is handed the address to open in a browser.
pub async fn openrouter_sign_in(open: impl FnOnce(&str)) -> Result<String, String> {
    use base64::Engine;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| format!("could not wait for the sign-in on this computer ({e})"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let verifier = random(48);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random(16);
    let callback = format!("http://localhost:{port}/callback");
    let page = format!("https://openrouter.ai/auth?callback_url={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&key_label={}", percent(&callback), percent("LS Code"));
    open(&page);
    let code = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 8192];
            let n = match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await {
                Ok(Ok(n)) => n,
                _ => continue,
            };
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let target = head.lines().next().and_then(|l| l.split(' ').nth(1)).unwrap_or("");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            if path != "/callback" {
                let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let params: BTreeMap<String, String> = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), unpercent(v))).collect();
            let code = params.get("code").cloned().filter(|c| !c.is_empty());
            // A code without this run's one-time word did not come from the page LS Code opened.
            // (OpenRouter sends the word back only with a code: an answer without either is a "no".)
            if code.is_some() && params.get("state").map(String::as_str) != Some(state.as_str()) {
                let _ = sock.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let line = if code.is_some() { "LS Code is connected to OpenRouter. You can close this tab and go back to LS Code." } else { "The sign-in did not finish. Go back to LS Code and try again." };
            let body = format!("<!doctype html><meta charset=\"utf-8\"><title>LS Code</title><body style=\"font-family:system-ui,sans-serif;background:#faf8f5;color:#1d1a24;display:grid;place-items:center;height:100vh;margin:0\"><p style=\"font-size:18px;max-width:34rem;text-align:center\">{line}</p>");
            let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            let _ = sock.flush().await;
            return code.ok_or_else(|| "The sign-in to OpenRouter was not approved, so nothing was connected.".to_string());
        }
    })
    .await
    .map_err(|_| "Nobody finished the sign-in within five minutes.".to_string())??;
    let res = http()?
        .post("https://openrouter.ai/api/v1/auth/keys")
        .json(&json!({ "code": code, "code_verifier": verifier, "code_challenge_method": "S256" }))
        .send()
        .await
        .map_err(|e| format!("OpenRouter could not be reached to finish the sign-in ({})", short(&e)))?;
    let status = res.status().as_u16();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    match v.get("key").and_then(Value::as_str) {
        Some(key) if !key.is_empty() => Ok(key.to_string()),
        _ => Err(format!("OpenRouter did not finish the sign-in ({status}). Try again.")),
    }
}

// ---- One model turn on a provider of the user's own ----

fn short(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the connection timed out".to_string()
    } else if e.is_connect() {
        "no connection".to_string()
    } else {
        let mut s = e.to_string();
        if let Some(i) = s.find(" for url") {
            s.truncate(i);
        }
        s
    }
}

/// The words of an error answer, whatever shape the provider gave it.
fn said(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let first = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
    let err = first.get("error").unwrap_or(first);
    let text = err.get("message").and_then(Value::as_str).or_else(|| err.as_str()).or_else(|| first.get("message").and_then(Value::as_str)).or_else(|| first.get("detail").and_then(Value::as_str)).map(str::to_string).unwrap_or_else(|| body.trim().to_string());
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 400 { format!("{}…", text.chars().take(400).collect::<String>()) } else { text }
}

/// An error answer from a provider, as LS Code's own kind of error. The provider is named, since
/// the account, the key and the bill for these models are the user's own with that provider.
fn provider_error(name: &str, status: u16, body: &str) -> ApiError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let first = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
    let err = first.get("error").unwrap_or(first);
    let kind = err.get("code").and_then(Value::as_str).or_else(|| err.get("type").and_then(Value::as_str)).unwrap_or("").to_string();
    let text = said(body);
    let low = format!("{kind} {text}").to_lowercase();
    if low.contains("context_length_exceeded")
        || low.contains("exceed_context_size")
        || low.contains("available context size")
        || low.contains("exceeds the context")
        || low.contains("context overflow")
        || low.contains("n_ctx")
        || low.contains("prompt is too long")
        || low.contains("maximum context length")
        || low.contains("context window")
        || low.contains("too many tokens")
        || low.contains("exceeds the maximum number of tokens")
    {
        return ApiError::Server { status: 400, code: "context_length_exceeded".to_string(), message: format!("{name}: the conversation no longer fits this model.") };
    }
    if status == 413
        || low.contains("payload too large")
        || low.contains("request entity too large")
        || low.contains("too many images")
        || low.contains("maximum number of images")
        || low.contains("image_count")
        || low.contains("body size")
    {
        return ApiError::Server {
            status: 413,
            code: "payload_too_large".to_string(),
            message: format!("{name}: the request payload or image count was too large. ({text})"),
        };
    }
    if status == 401 || status == 403 && (low.contains("key") || low.contains("auth") || low.contains("permission")) {
        return ApiError::Server { status: 401, code: "own_key_refused".to_string(), message: format!("{name} did not accept your key. Replace it under Settings > Your own models. ({text})") };
    }
    if status == 402 || low.contains("insufficient_quota") || low.contains("credit balance is too low") || low.contains("insufficient balance") || low.contains("insufficient credits") {
        // Not something that passes by waiting: the account with the provider needs credit.
        return ApiError::Server { status: 402, code: "own_no_credit".to_string(), message: format!("{name} says your account with it has no credit left for this. ({text})") };
    }
    ApiError::Server { status, code: if kind.is_empty() { "own_provider_error".to_string() } else { kind }, message: format!("{name}: {text}") }
}

type Events = mpsc::UnboundedSender<StreamEvent>;

/// Sends the request and waits for the first answer. Local models get a longer header timeout
/// (600s) to accommodate cold-loading large GGUFs and long prompt prefills.
async fn send(r: reqwest::RequestBuilder, timeout_secs: u64, cancel: &CancellationToken) -> Result<reqwest::Response, ApiError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(ApiError::Cancelled),
        _ = tokio::time::sleep(Duration::from_secs(timeout_secs)) => Err(ApiError::Network("the provider did not answer in time".to_string())),
        r = r.send() => r.map_err(|e| ApiError::Network(short(&e))),
    }
}

/// Reads a stream of server-sent events, handing each `data:` line to `on`. Returns true when the
/// stream said it was finished (`[DONE]`, or `on` said so).
async fn read_events(res: reqwest::Response, cancel: &CancellationToken, chunk_timeout_secs: u64, mut on: impl FnMut(&Value) -> bool) -> Result<bool, ApiError> {
    let mut stream = res.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut finished = false;
    let mut handle_line = |line: &str, finished: &mut bool| {
        let Some(data) = line.trim().strip_prefix("data:") else { return };
        let data = data.trim();
        if data == "[DONE]" {
            *finished = true;
            return;
        }
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            if on(&v) {
                *finished = true;
            }
        }
    };
    let chunk_timeout = Duration::from_secs(chunk_timeout_secs);
    let stall_timer = tokio::time::sleep(chunk_timeout);
    tokio::pin!(stall_timer);
    loop {
        stall_timer.as_mut().reset(tokio::time::Instant::now() + chunk_timeout);
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            _ = &mut stall_timer => return Err(ApiError::Network(format!("the stream stalled with no data for {chunk_timeout_secs}s"))),
            c = stream.next() => c,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(|e| ApiError::Network(short(&e)))?;
        buf.extend_from_slice(&chunk);
        let mut cursor = 0usize;
        while let Some(rel) = buf[cursor..].iter().position(|b| *b == b'\n') {
            let end = cursor + rel + 1;
            let line = String::from_utf8_lossy(&buf[cursor..end]);
            cursor = end;
            handle_line(&line, &mut finished);
        }
        if cursor > 0 {
            buf.drain(..cursor);
        }
    }
    // Flush any final unterminated SSE line left at EOF.
    if !buf.is_empty() {
        let tail = String::from_utf8_lossy(&buf);
        handle_line(&tail, &mut finished);
    }
    Ok(finished)
}

/// Runs one model turn on one of the user's own providers.
pub async fn chat(http: &reqwest::Client, route: &Route, model: &str, req: &ChatRequest<'_>, events: &Events, cancel: &CancellationToken) -> Result<Completion, ApiError> {
    let own = route.provider.models.iter().find(|m| m.id == model);
    match route.provider.wire {
        Wire::Anthropic => claude_chat(http, route, model, own, req, events, cancel).await,
        Wire::OpenAi => openai_chat(http, route, model, req, events, cancel).await,
    }
}

// ---- The OpenAI chat format ----

/// Fields that are worth sending but that some servers do not know. One that a server refuses is left off afterwards.
const OPTIONAL: &[&str] = &["stream_options", "reasoning_effort", "reasoning", "temperature", "max_completion_tokens", "max_tokens", "prompt_cache_key"];

/// The optional field an error answer complains about, if it names one that was sent.
fn refused_field(body: &Value, error_text: &str) -> Option<&'static str> {
    OPTIONAL.iter().copied().find(|f| body.get(*f).is_some() && error_text.contains(f))
}

/// What this module keeps with an assistant message for itself. Never sent to LessStrict.
pub fn is_private(detail: &Value) -> bool {
    detail.get("type").and_then(Value::as_str).is_some_and(|t| t.starts_with("lscode."))
}

fn private<'a>(details: &'a [Value], kind: &str) -> impl Iterator<Item = &'a Value> {
    let kind = kind.to_string();
    details.iter().filter(move |d| d.get("type").and_then(Value::as_str) == Some(kind.as_str()))
}

/// Mistral takes tool call ids of exactly nine letters and digits; ids made elsewhere are given that shape.
fn nine(id: &str) -> String {
    if id.len() == 9 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return id.to_string();
    }
    let hash = Sha256::digest(id.as_bytes());
    const ABC: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    hash.iter().take(9).map(|b| ABC[(*b as usize) % ABC.len()] as char).collect()
}

fn openai_body(p: &Provider, model: &str, req: &ChatRequest<'_>, dropped: &HashSet<&'static str>) -> Value {
    let preset = p.preset.as_str();
    // OpenRouter passes cache marks on to the models that use them; elsewhere they are unknown fields.
    let marks = req.cache && preset == "openrouter";
    let text = |t: &str, mark: bool| if mark && !t.trim().is_empty() { json!([{ "type": "text", "text": t, "cache_control": { "type": "ephemeral" } }]) } else { Value::String(t.to_string()) };
    let call_id = |id: &str| if preset == "mistral" { nine(id) } else { id.to_string() };
    let mut messages: Vec<Value> = Vec::with_capacity(req.messages.len() + 1);
    if !req.system.trim().is_empty() {
        messages.push(json!({ "role": "system", "content": text(req.system, marks) }));
    }
    let last = req.messages.len().saturating_sub(1);
    // Pin a second cache breakpoint to a quantized 20-message boundary; step back off Msg::Assistant
    // so the breakpoint always attaches to a cacheable Msg::Tool or Msg::User turn.
    const ANCHOR_STEP: usize = 20;
    let anchor = (last >= ANCHOR_STEP).then(|| {
        let mut a = (last / ANCHOR_STEP) * ANCHOR_STEP - 1;
        while a > 0 && matches!(req.messages.get(a), Some(Msg::Assistant { .. })) {
            a -= 1;
        }
        a
    });
    let is_local = p.id == "local";
    for (i, m) in req.messages.iter().enumerate() {
        let mark = marks && (i == last || anchor == Some(i));
        match m {
            Msg::User { content } => messages.push(json!({ "role": "user", "content": text(content, mark) })),
            Msg::Images { content, images } => {
                let mut parts = vec![json!({ "type": "text", "text": content })];
                parts.extend(images.iter().map(|url| json!({ "type": "image_url", "image_url": { "url": url } })));
                if mark {
                    if let Some(tail) = parts.last_mut().and_then(Value::as_object_mut) {
                        tail.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
                    }
                }
                messages.push(json!({ "role": "user", "content": parts }));
            }
            Msg::Assistant { content, tool_calls, reasoning_details } => {
                if content.is_empty() && tool_calls.is_empty() {
                    continue;
                }
                // Many local Jinja chat templates fail on `"content": null`; send `""` for local servers.
                let content_val = if content.is_empty() {
                    if is_local { Value::String(String::new()) } else { Value::Null }
                } else {
                    Value::String(content.clone())
                };
                let mut o = json!({ "role": "assistant", "content": content_val });
                if !tool_calls.is_empty() {
                    let mut calls: Vec<Value> = Vec::new();
                    for (n, c) in tool_calls.iter().enumerate() {
                        let mut call = json!({ "id": call_id(&c.id), "type": "function", "function": { "name": c.name, "arguments": if c.arguments.trim().is_empty() { "{}" } else { c.arguments.as_str() } } });
                        if preset == "google" {
                            // Gemini wants back what it attached to a call. A call that came from another
                            // model has nothing; the first of a step then carries the word Google gives for that.
                            let kept = private(reasoning_details, "lscode.own.extra").find(|d| d.get("id").and_then(Value::as_str) == Some(c.id.as_str())).and_then(|d| d.get("extra")).cloned();
                            if let Some(extra) = kept.or_else(|| (n == 0).then(|| json!({ "google": { "thought_signature": "skip_thought_signature_validator" } }))) {
                                call["extra_content"] = extra;
                            }
                        }
                        calls.push(call);
                    }
                    o["tool_calls"] = Value::Array(calls);
                }
                if preset == "deepseek" {
                    // DeepSeek refuses a conversation with tools unless every earlier reply comes with its thinking.
                    o["reasoning_content"] = json!(private(reasoning_details, "lscode.own.reasoning").find_map(|d| d.get("text").and_then(Value::as_str)).unwrap_or(""));
                }
                if preset == "openrouter" {
                    // Reasoning blocks go back only to the model that wrote them.
                    let mine: Vec<Value> = private(reasoning_details, "lscode.own.details").filter(|d| d.get("model").and_then(Value::as_str) == Some(model)).filter_map(|d| d.get("details").and_then(Value::as_array)).flatten().cloned().collect();
                    if !mine.is_empty() {
                        o["reasoning_details"] = Value::Array(mine);
                    }
                }
                messages.push(o);
            }
            Msg::Tool { tool_call_id, name, content } => {
                let mut t = json!({ "role": "tool", "tool_call_id": call_id(tool_call_id), "content": text(if content.is_empty() { "(no output)" } else { content }, mark) });
                if is_local && !name.is_empty() {
                    t["name"] = Value::String(name.clone());
                }
                messages.push(t);
            }
        }
    }
    let mut body = json!({ "model": model, "stream": true, "messages": messages });
    if req.cache && preset == "openai" && !req.session.is_empty() && !dropped.contains("prompt_cache_key") {
        body["prompt_cache_key"] = Value::String(req.session.to_string());
    }
    if !req.tools.is_empty() {
        let mut tool_list: Vec<Value> = req.tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } })).collect();
        if marks {
            if let Some(last_tool) = tool_list.last_mut().and_then(Value::as_object_mut) {
                last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
            }
        }
        body["tools"] = Value::Array(tool_list);
    }
    // Asked for so that the token counts come with the stream. Mistral sends them anyway and knows no such field.
    if preset != "mistral" && !dropped.contains("stream_options") {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(e) = req.effort {
        if preset == "openrouter" {
            if !dropped.contains("reasoning") {
                body["reasoning"] = json!({ "effort": e });
            }
        } else if !dropped.contains("reasoning_effort") {
            body["reasoning_effort"] = json!(e);
        }
    }
    if let Some(m) = req.max_tokens {
        if preset == "openai" && !dropped.contains("max_completion_tokens") {
            body["max_completion_tokens"] = json!(m);
        } else if !dropped.contains("max_tokens") {
            body["max_tokens"] = json!(m);
        }
    }
    if let Some(t) = req.temperature {
        if !dropped.contains("temperature") {
            body["temperature"] = json!((f64::from(t) * 100.0).round() / 100.0);
        }
    }
    body
}

#[derive(Default)]
struct PartCall {
    id: String,
    name: String,
    args: String,
    extra: Option<Value>,
}

/// Splits leading inline `<think>...</think>` blocks emitted inside `delta.content` (common on
/// Qwen3, DeepSeek-R1, QwQ, and local GGUF models) into reasoning events while leaving normal
/// answers, markdown code fences, and mid-answer `<think>` mentions 100% untouched.
#[derive(Default)]
pub(crate) struct ThinkSplitter {
    state: ThinkState,
    buf: String,
}

#[derive(Default, PartialEq, Eq)]
enum ThinkState {
    #[default]
    Start,
    InThink,
    TrimAfterClose,
    PassThrough,
}

impl ThinkSplitter {
    pub(crate) fn disable(&mut self) {
        if self.state == ThinkState::Start {
            self.state = ThinkState::PassThrough;
        }
    }

    pub(crate) fn push(&mut self, chunk: &str, on_text: &mut impl FnMut(&str), on_reason: &mut impl FnMut(&str)) {
        if chunk.is_empty() {
            return;
        }
        if self.state == ThinkState::PassThrough {
            on_text(chunk);
            return;
        }
        self.buf.push_str(chunk);
        loop {
            match self.state {
                ThinkState::Start => {
                    let trimmed = self.buf.trim_start();
                    if trimmed.is_empty() {
                        return;
                    }
                    const OPEN: &str = "<think>";
                    if let Some(after) = trimmed.strip_prefix(OPEN) {
                        let rest = after.to_string();
                        self.buf = rest;
                        self.state = ThinkState::InThink;
                        continue;
                    }
                    if OPEN.starts_with(trimmed) {
                        return;
                    }
                    let flush = std::mem::take(&mut self.buf);
                    self.state = ThinkState::PassThrough;
                    on_text(&flush);
                    return;
                }
                ThinkState::InThink => {
                    const CLOSE: &str = "</think>";
                    if let Some(pos) = self.buf.find(CLOSE) {
                        if pos > 0 {
                            on_reason(&self.buf[..pos]);
                        }
                        self.buf.drain(..pos + CLOSE.len());
                        self.state = ThinkState::TrimAfterClose;
                        continue;
                    }
                    let hold = (1..CLOSE.len()).rev().find(|&n| self.buf.len() >= n && self.buf.is_char_boundary(self.buf.len() - n) && CLOSE.starts_with(&self.buf[self.buf.len() - n..])).unwrap_or(0);
                    let emit_len = self.buf.len() - hold;
                    if emit_len > 0 {
                        let piece = self.buf[..emit_len].to_string();
                        self.buf.drain(..emit_len);
                        on_reason(&piece);
                    }
                    return;
                }
                ThinkState::TrimAfterClose => {
                    let trimmed = self.buf.trim_start_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        self.buf.clear();
                        return;
                    }
                    let rest = trimmed.to_string();
                    self.buf.clear();
                    self.state = ThinkState::PassThrough;
                    on_text(&rest);
                    return;
                }
                ThinkState::PassThrough => {
                    if !self.buf.is_empty() {
                        let rest = std::mem::take(&mut self.buf);
                        on_text(&rest);
                    }
                    return;
                }
            }
        }
    }

    pub(crate) fn finish(&mut self, on_text: &mut impl FnMut(&str), on_reason: &mut impl FnMut(&str)) {
        if self.buf.is_empty() {
            return;
        }
        let rest = std::mem::take(&mut self.buf);
        match self.state {
            ThinkState::InThink => on_reason(&rest),
            ThinkState::TrimAfterClose => {
                let t = rest.trim_start_matches(['\r', '\n']);
                if !t.is_empty() {
                    on_text(t);
                }
            }
            ThinkState::Start | ThinkState::PassThrough => on_text(&rest),
        }
        self.state = ThinkState::PassThrough;
    }
}

/// An OpenAI-format answer as it is put together from the pieces of its stream.
#[derive(Default)]
struct OpenAiStream {
    out: Completion,
    reasoning: String,
    details: Vec<Value>,
    calls: Vec<PartCall>,
    slot_by_index: HashMap<usize, usize>,
    think: ThinkSplitter,
    error: Option<(String, String)>,
}

impl OpenAiStream {
    fn feed(&mut self, v: &Value, events: &Events) {
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            let message = err.get("message").and_then(Value::as_str).or_else(|| err.as_str()).unwrap_or("The model stopped with an error.").to_string();
            let code = err
                .get("code")
                .and_then(|c| c.as_str().map(str::to_string).or_else(|| c.as_i64().map(|n| n.to_string())))
                .or_else(|| err.get("type").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| "model_error".to_string());
            self.error = Some((code, message));
            return;
        }
        if let Some(choice) = v.get("choices").and_then(|c| c.get(0)) {
            if let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) {
                // Check structured reasoning fields first (filtering empty strings on EACH branch).
                let structured_reason = delta
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .or_else(|| delta.get("reasoning").and_then(Value::as_str).filter(|t| !t.is_empty()))
                    .or_else(|| delta.get("thinking").and_then(Value::as_str).filter(|t| !t.is_empty()));
                if let Some(t) = structured_reason {
                    self.think.disable();
                    self.reasoning.push_str(t);
                    let _ = events.send(StreamEvent::Reasoning(t.to_string()));
                }
                if let Some(t) = delta.get("content").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                    let out_text = &mut self.out.text;
                    let reasoning = &mut self.reasoning;
                    self.think.push(
                        t,
                        &mut |txt| {
                            out_text.push_str(txt);
                            let _ = events.send(StreamEvent::Text(txt.to_string()));
                        },
                        &mut |rsn| {
                            reasoning.push_str(rsn);
                            let _ = events.send(StreamEvent::Reasoning(rsn.to_string()));
                        },
                    );
                }
                if let Some(d) = delta.get("reasoning_details").and_then(Value::as_array) {
                    self.details.extend(d.iter().cloned());
                }
                for c in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                    let f = c.get("function");
                    let id = c.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = f.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("");
                    let at = match c.get("index").and_then(Value::as_u64).map(|i| (i as usize).min(127)) {
                        Some(wire_idx) => {
                            let existing = self.slot_by_index.get(&wire_idx).copied();
                            let starts_new = match existing {
                                Some(slot) => {
                                    let prev = &self.calls[slot];
                                    let new_id = !id.is_empty() && !prev.id.is_empty() && prev.id != id;
                                    let new_name_after_done = !name.is_empty() && !prev.name.is_empty() && !prev.args.trim().is_empty();
                                    new_id || new_name_after_done
                                }
                                None => true,
                            };
                            if starts_new {
                                let slot = self.calls.len();
                                self.calls.push(PartCall::default());
                                self.slot_by_index.insert(wire_idx, slot);
                                slot
                            } else {
                                existing.unwrap()
                            }
                        }
                        None if name.is_empty() && !self.calls.is_empty() => self.calls.len() - 1,
                        _ => {
                            self.calls.push(PartCall::default());
                            self.calls.len() - 1
                        }
                    };
                    let call = &mut self.calls[at];
                    if !id.is_empty() {
                        call.id = id.to_string();
                    }
                    if !name.is_empty() {
                        call.name = name.to_string();
                    }
                    match f.and_then(|f| f.get("arguments")) {
                        Some(Value::String(s)) => call.args.push_str(s),
                        Some(other) if other.is_object() => call.args = other.to_string(),
                        _ => {}
                    }
                    if let Some(extra) = c.get("extra_content").filter(|e| !e.is_null()) {
                        call.extra = Some(extra.clone());
                    }
                }
            }
            if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
                self.out.finish_reason = f.to_string();
            }
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            let details = u.get("prompt_tokens_details");
            let read = details.map(|d| num(d, "cached_tokens")).unwrap_or(0).max(num(u, "prompt_cache_hit_tokens")).max(num(u, "cache_read_input_tokens"));
            let inp = num(u, "prompt_tokens");
            let outp = num(u, "completion_tokens");
            let wr = details.map(|d| num(d, "cache_write_tokens")).unwrap_or(0).max(num(u, "cache_creation_input_tokens"));
            if inp > 0 {
                self.out.usage.input_tokens = inp;
            }
            if outp > 0 {
                self.out.usage.output_tokens = outp;
            }
            if read > 0 {
                self.out.usage.cached_tokens = read;
            }
            if wr > 0 {
                self.out.usage.cache_write_tokens = wr;
            }
        }
        // llama-server emits token counts in top-level `timings` when `usage` is absent.
        if let Some(tm) = v.get("timings").filter(|t| t.is_object()) {
            if self.out.usage.input_tokens == 0 {
                let p = num(tm, "prompt_n") + num(tm, "cache_n");
                if p > 0 {
                    self.out.usage.input_tokens = p;
                }
            }
            if self.out.usage.cached_tokens == 0 {
                let c = num(tm, "cache_n");
                if c > 0 {
                    self.out.usage.cached_tokens = c;
                }
            }
            if self.out.usage.output_tokens == 0 {
                let o = num(tm, "predicted_n");
                if o > 0 {
                    self.out.usage.output_tokens = o;
                }
            }
        }
    }

    fn finish(mut self, preset: &str, model: &str, events: &Events) -> Completion {
        {
            let out_text = &mut self.out.text;
            let reasoning = &mut self.reasoning;
            self.think.finish(
                &mut |txt| {
                    out_text.push_str(txt);
                    let _ = events.send(StreamEvent::Text(txt.to_string()));
                },
                &mut |rsn| {
                    reasoning.push_str(rsn);
                    let _ = events.send(StreamEvent::Reasoning(rsn.to_string()));
                },
            );
        }
        let mut kept: Vec<Value> = Vec::new();
        for (n, c) in self.calls.into_iter().enumerate() {
            if c.name.is_empty() {
                continue;
            }
            let call = ToolCall { id: if c.id.is_empty() { format!("call_{}_{n}", random(6)) } else { c.id }, name: c.name, arguments: if c.args.trim().is_empty() { "{}".to_string() } else { c.args } };
            if let Some(extra) = c.extra {
                kept.push(json!({ "type": "lscode.own.extra", "id": call.id, "extra": extra }));
            }
            let _ = events.send(StreamEvent::ToolCall(call.clone()));
            self.out.tool_calls.push(call);
        }
        if preset == "deepseek" {
            kept.push(json!({ "type": "lscode.own.reasoning", "text": self.reasoning }));
        }
        if preset == "openrouter" && !self.details.is_empty() {
            kept.push(json!({ "type": "lscode.own.details", "model": model, "details": self.details }));
        }
        self.out.reasoning_details = kept;
        if self.out.finish_reason.is_empty() || (self.out.finish_reason == "stop" && !self.out.tool_calls.is_empty()) {
            self.out.finish_reason = if self.out.tool_calls.is_empty() { "stop".into() } else { "tool_calls".into() };
        }
        self.out.usage.billed_via = "own".to_string();
        self.out
    }
}

/// The size a request asked for may be more than the account's credit covers (OpenRouter reserves
/// the whole limit before it runs anything). When the error says so, the same reply is asked for
/// again with a smaller size instead of failing the task; each retry is a quarter of the last.
fn smaller_reply(field: &str, text: &str) -> Option<u32> {
    let short = field == "max_completion_tokens" || field == "max_tokens";
    if !short {
        return None;
    }
    let low = text.to_lowercase();
    if !(low.contains("fewer max_tokens") || low.contains("max_tokens") && low.contains("afford")) {
        return None;
    }
    // The number after "afford" is the one the account can pay for, not the size it asked for.
    let after = low.split("afford").nth(1)?;
    after.split(|c: char| !c.is_ascii_digit()).filter(|w| !w.is_empty()).filter_map(|w| w.parse::<u32>().ok()).max()
}

async fn openai_chat(http: &reqwest::Client, route: &Route, model: &str, req: &ChatRequest<'_>, events: &Events, cancel: &CancellationToken) -> Result<Completion, ApiError> {
    let p = &route.provider;
    // A reply size this account cannot pay for is brought down to what it can, and kept for the
    // rest of the session: every request would otherwise be refused the same way.
    let mut limit = match route.limit.lock().ok().and_then(|l| *l) {
        Some(cap) => Some(req.max_tokens.map_or(cap, |asked| asked.min(cap))),
        None => req.max_tokens,
    };
    let res = loop {
        let dropped = route.dropped.lock().ok().and_then(|d| d.get(model).cloned()).unwrap_or_default();
        let mut asked = *req;
        asked.max_tokens = limit;
        let body = openai_body(p, model, &asked, &dropped);
        let mut r = http.post(format!("{}/chat/completions", p.base)).json(&body);
        if !route.key.is_empty() {
            r = r.bearer_auth(&route.key);
        }
        if req.cache && p.preset == "xai" && !req.session.is_empty() {
            r = r.header("x-grok-conv-id", req.session);
        }
        let header_timeout = if p.id == "local" { 600 } else { 150 };
        let res = send(r, header_timeout, cancel).await?;
        let status = res.status().as_u16();
        if (200..300).contains(&status) {
            break res;
        }
        let retry_after = crate::api::parse_retry_after(res.headers());
        let text = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            _ = tokio::time::sleep(Duration::from_secs(15)) => String::new(),
            t = res.text() => t.unwrap_or_default(),
        };
        // Check context-overflow FIRST so an overflow error mentioning `max_tokens` never permanently drops it.
        let perr = provider_error(&p.name, status, &text).with_retry_after(retry_after);
        if matches!(&perr, ApiError::Server { code, .. } if code == "context_length_exceeded") {
            return Err(perr);
        }
        // A server that does not know one of the optional fields says so. It is asked again without it (per model).
        if matches!(status, 400 | 404 | 422) {
            if let Some(field) = refused_field(&body, &said(&text)) {
                let fresh = route.dropped.lock().map(|mut m| m.entry(model.to_string()).or_default().insert(field)).unwrap_or(false);
                if fresh {
                    continue;
                }
            }
        }
        // Too large for the account's credit (OpenRouter answers 402): ask for a reply it can pay for.
        let field = if body.get("max_completion_tokens").is_some() { "max_completion_tokens" } else { "max_tokens" };
        if let (Some(can), Some(now)) = (smaller_reply(field, &text), limit) {
            let next = (can.min(now.saturating_sub(1)) / 4).max(256);
            if next < now {
                if let Ok(mut kept) = route.limit.lock() {
                    *kept = Some(next);
                }
                limit = Some(next);
                continue;
            }
        }
        return Err(perr);
    };
    let mut stream = OpenAiStream::default();
    let chunk_timeout = if p.id == "local" { 600 } else { 120 };
    let finished = read_events(res, cancel, chunk_timeout, |v| {
        stream.feed(v, events);
        false
    })
    .await?;
    if let Some((code, message)) = stream.error.take() {
        let low = code.to_ascii_lowercase();
        let msg_low = message.to_ascii_lowercase();
        let status = if low.contains("rate_limit") || low == "429" {
            429
        } else if low.contains("overload") || low == "529" || low == "503" {
            529
        } else if low == "payload_too_large"
            || low == "request_too_large"
            || low == "413"
            || msg_low.contains("too many images")
            || msg_low.contains("payload too large")
        {
            413
        } else if low == "context_length_exceeded"
            || low == "model_rejected"
            || low == "invalid_request_error"
            || low == "content_filtered"
            || low == "400"
            || low == "422"
        {
            400
        } else {
            520
        };
        return Err(ApiError::Server { status, code, message: format!("{}: {message}", p.name) });
    }
    if !finished && stream.out.finish_reason.is_empty() {
        return Err(ApiError::Network("the connection closed before the answer was complete".to_string()));
    }
    Ok(stream.finish(&p.preset, model, events))
}

// ---- Anthropic's Messages API ----

/// An id Anthropic accepts for a tool call: letters, digits, `_` and `-`.
fn claude_id(id: &str) -> String {
    let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if s.is_empty() { "call".to_string() } else { s }
}

/// The blocks of a reply exactly as Claude sent them, when the message is still what it was then
/// and is going back to the model that wrote it. They carry the model's thinking, which must go
/// back unchanged or not at all: another model, or one that is not asked to think, gets the reply
/// rebuilt from its words and its tool calls.
fn kept_blocks(model: &str, content: &str, calls: &[ToolCall], details: &[Value]) -> Option<Vec<Value>> {
    let blocks = private(details, "lscode.own.claude").filter(|d| d.get("model").and_then(Value::as_str) == Some(model)).find_map(|d| d.get("blocks").and_then(Value::as_array))?;
    let text: String = blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
    let uses: Vec<&Value> = blocks.iter().filter(|b| b["type"] == "tool_use").collect();
    let same_calls = uses.len() == calls.len() && uses.iter().zip(calls).all(|(b, c)| b["id"].as_str() == Some(c.id.as_str()) && b["name"].as_str() == Some(c.name.as_str()) && serde_json::from_str::<Value>(&c.arguments).map(|a| a == b["input"]).unwrap_or(false));
    (text == content && same_calls).then(|| blocks.iter().filter(|b| !(b["type"] == "text" && b["text"].as_str().is_none_or(|t| t.trim().is_empty()))).cloned().collect())
}

fn claude_body(model: &str, own: Option<&OwnModel>, req: &ChatRequest<'_>) -> Value {
    let thinks = own.is_some_and(|m| m.adaptive);
    let mut messages: Vec<Value> = Vec::new();
    // Tool results that follow one another belong in one message.
    let mut results: Vec<Value> = Vec::new();
    let flush = |results: &mut Vec<Value>, messages: &mut Vec<Value>| {
        if !results.is_empty() {
            messages.push(json!({ "role": "user", "content": std::mem::take(results) }));
        }
    };
    for m in req.messages {
        if !matches!(m, Msg::Tool { .. }) {
            flush(&mut results, &mut messages);
        }
        match m {
            Msg::User { content } => {
                if !content.trim().is_empty() {
                    messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": content }] }));
                }
            }
            Msg::Images { content, images } => {
                let mut parts: Vec<Value> = Vec::new();
                for url in images {
                    // A picture is kept as a data address: "data:image/png;base64,....".
                    match url.strip_prefix("data:").and_then(|d| d.split_once(";base64,")) {
                        Some((kind, data)) => parts.push(json!({ "type": "image", "source": { "type": "base64", "media_type": kind, "data": data } })),
                        None => parts.push(json!({ "type": "image", "source": { "type": "url", "url": url } })),
                    }
                }
                if !content.trim().is_empty() {
                    parts.push(json!({ "type": "text", "text": content }));
                }
                if !parts.is_empty() {
                    messages.push(json!({ "role": "user", "content": parts }));
                }
            }
            Msg::Assistant { content, tool_calls, reasoning_details } => {
                let blocks = Some(()).filter(|()| thinks).and_then(|()| kept_blocks(model, content, tool_calls, reasoning_details)).unwrap_or_else(|| {
                    let mut b: Vec<Value> = Vec::new();
                    if !content.trim().is_empty() {
                        b.push(json!({ "type": "text", "text": content }));
                    }
                    for c in tool_calls {
                        let input = serde_json::from_str::<Value>(&c.arguments).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
                        b.push(json!({ "type": "tool_use", "id": claude_id(&c.id), "name": c.name, "input": input }));
                    }
                    b
                });
                if !blocks.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            Msg::Tool { tool_call_id, content, .. } => results.push(json!({ "type": "tool_result", "tool_use_id": claude_id(tool_call_id), "content": if content.trim().is_empty() { "(no output)" } else { content.as_str() } })),
        }
    }
    flush(&mut results, &mut messages);
    let max = req.max_tokens.map(u64::from).or_else(|| own.map(|m| m.max_output).filter(|n| *n > 0)).unwrap_or(16_000);
    let mut body = json!({ "model": model, "max_tokens": max, "stream": true, "messages": messages });
    if !req.system.trim().is_empty() {
        // Split static/session-stable prefix from trailing `# Environment` / mode block so changes to
        // cwd (delegate worktrees), date rollover, or Plan/short_replies keep the prefix cached.
        let mut sys_blocks: Vec<Value> = Vec::with_capacity(2);
        if let Some(split_at) = req.system.find("\n# Environment\n") {
            let head = req.system[..split_at].trim_end();
            let tail = req.system[split_at..].trim_start_matches('\n');
            if !head.is_empty() {
                let mut b0 = json!({ "type": "text", "text": head });
                if req.cache {
                    b0["cache_control"] = json!({ "type": "ephemeral" });
                }
                sys_blocks.push(b0);
            }
            if !tail.is_empty() {
                let mut b1 = json!({ "type": "text", "text": tail });
                if req.cache {
                    b1["cache_control"] = json!({ "type": "ephemeral" });
                }
                sys_blocks.push(b1);
            }
        } else {
            let mut block = json!({ "type": "text", "text": req.system });
            if req.cache {
                block["cache_control"] = json!({ "type": "ephemeral" });
            }
            sys_blocks.push(block);
        }
        body["system"] = Value::Array(sys_blocks);
    }
    if req.cache {
        // The newest part of the conversation is marked too, so the next request reuses all of this one.
        // Total explicit breakpoints stay <= 4 (tools.last + up to 2 system blocks + top-level cache_control).
        body["cache_control"] = json!({ "type": "ephemeral" });
    }
    if !req.tools.is_empty() {
        let mut tool_list: Vec<Value> = req.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.parameters })).collect();
        if req.cache {
            if let Some(last_tool) = tool_list.last_mut().and_then(Value::as_object_mut) {
                last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
            }
        }
        body["tools"] = Value::Array(tool_list);
    }
    if thinks {
        // The model thinks when it judges it worth it, and a summary of the thinking is shown. LS
        // Code tidies long conversations (old output is cleared, long ones are summarized), which
        // makes thinking written before the tidying no longer fit the conversation: Anthropic is
        // told to leave such blocks out instead of refusing the request.
        body["thinking"] = json!({ "type": "adaptive", "display": "summarized", "block_binding": { "prefix_mismatch_behavior": "drop_block" } });
    }
    if let Some(e) = req.effort.filter(|e| own.is_some_and(|m| m.efforts.iter().any(|x| x == e))) {
        body["output_config"] = json!({ "effort": e });
    }
    // No temperature: current Claude models refuse a request that sets one.
    body
}

/// A Claude answer as it is put together from the events of its stream.
#[derive(Default)]
struct ClaudeStream {
    out: Completion,
    blocks: Vec<Value>,
    partial: BTreeMap<usize, String>,
    input: u64,
    stop: String,
    thought: bool,
    error: Option<(String, String)>,
}

impl ClaudeStream {
    /// Takes one event in. Returns true at the event that ends the message.
    fn feed(&mut self, v: &Value, events: &Events) -> bool {
        let at = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_start" => self.usage(v.get("message").and_then(|m| m.get("usage"))),
            "content_block_start" => {
                while self.blocks.len() <= at {
                    self.blocks.push(Value::Null);
                }
                let block = v.get("content_block").cloned().unwrap_or(Value::Null);
                match block["type"].as_str() {
                    Some("tool_use") => {
                        self.partial.insert(at, String::new());
                    }
                    Some("thinking" | "redacted_thinking") => self.thought = true,
                    _ => {}
                }
                self.blocks[at] = block;
            }
            "content_block_delta" => {
                let Some(block) = self.blocks.get_mut(at) else { return false };
                let delta = &v["delta"];
                let add = |block: &mut Value, key: &str, more: &str| {
                    if more.is_empty() {
                        return;
                    }
                    if let Some(obj) = block.as_object_mut() {
                        if let Some(Value::String(s)) = obj.get_mut(key) {
                            s.push_str(more);
                            return;
                        }
                        obj.insert(key.to_string(), Value::String(more.to_string()));
                    }
                };
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        let t = delta["text"].as_str().unwrap_or("");
                        if self.thought {
                            add(block, "text", t);
                        }
                        if !t.is_empty() {
                            self.out.text.push_str(t);
                            let _ = events.send(StreamEvent::Text(t.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        let t = delta["thinking"].as_str().unwrap_or("");
                        add(block, "thinking", t);
                        if !t.is_empty() {
                            let _ = events.send(StreamEvent::Reasoning(t.to_string()));
                        }
                    }
                    Some("signature_delta") => add(block, "signature", delta["signature"].as_str().unwrap_or("")),
                    Some("input_json_delta") => {
                        if let Some(p) = self.partial.get_mut(&at) {
                            p.push_str(delta["partial_json"].as_str().unwrap_or(""));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(raw) = self.partial.remove(&at) {
                    if let Some(block) = self.blocks.get_mut(at) {
                        if self.thought {
                            block["input"] = serde_json::from_str::<Value>(&raw).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
                        }
                        let call = ToolCall { id: block["id"].as_str().unwrap_or("").to_string(), name: block["name"].as_str().unwrap_or("").to_string(), arguments: if raw.trim().is_empty() { "{}".to_string() } else { raw } };
                        if !call.name.is_empty() {
                            let _ = events.send(StreamEvent::ToolCall(call.clone()));
                            self.out.tool_calls.push(call);
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = v["delta"]["stop_reason"].as_str() {
                    self.stop = s.to_string();
                }
                self.usage(v.get("usage"));
            }
            "message_stop" => return true,
            "error" => {
                let e = &v["error"];
                self.error = Some((e["type"].as_str().unwrap_or("model_error").to_string(), e["message"].as_str().unwrap_or("The model stopped with an error.").to_string()));
            }
            _ => {}
        }
        false
    }

    fn usage(&mut self, u: Option<&Value>) {
        let Some(u) = u.filter(|u| u.is_object()) else { return };
        // Anthropic counts what was read from and written to its cache apart from the rest of the input.
        if u.get("input_tokens").is_some() {
            self.input = num(u, "input_tokens");
            self.out.usage.cached_tokens = num(u, "cache_read_input_tokens");
            self.out.usage.cache_write_tokens = num(u, "cache_creation_input_tokens");
        }
        if u.get("output_tokens").is_some() {
            self.out.usage.output_tokens = num(u, "output_tokens");
        }
    }

    fn finish(mut self, model: &str) -> Completion {
        self.out.usage.input_tokens = self.input + self.out.usage.cached_tokens + self.out.usage.cache_write_tokens;
        self.out.usage.billed_via = "own".to_string();
        self.out.finish_reason = match self.stop.as_str() {
            "tool_use" => "tool_calls",
            "max_tokens" => "length",
            _ if !self.out.tool_calls.is_empty() => "tool_calls",
            _ => "stop",
        }
        .to_string();
        if self.stop == "refusal" && self.out.text.trim().is_empty() {
            self.out.text = "The model declined this request: its provider's safety system stopped it. Try another model, or put the request another way.".to_string();
        }
        // Kept only when the reply has thinking in it: that is what must go back as it came.
        if self.thought {
            self.out.reasoning_details = vec![json!({ "type": "lscode.own.claude", "model": model, "blocks": self.blocks.into_iter().filter(|b| !b.is_null()).collect::<Vec<_>>() })];
        }
        self.out
    }
}

async fn claude_chat(http: &reqwest::Client, route: &Route, model: &str, own: Option<&OwnModel>, req: &ChatRequest<'_>, events: &Events, cancel: &CancellationToken) -> Result<Completion, ApiError> {
    let p = &route.provider;
    let body = claude_body(model, own, req);
    let mut r = http.post(format!("{}/messages", p.base)).header("x-api-key", &route.key).header("anthropic-version", ANTHROPIC_VERSION).json(&body);
    if body.get("thinking").is_some() {
        r = r.header("anthropic-beta", ANTHROPIC_BINDING_BETA);
    }
    let res = send(r, 150, cancel).await?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let retry_after = crate::api::parse_retry_after(res.headers());
        let text = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            _ = tokio::time::sleep(Duration::from_secs(15)) => String::new(),
            t = res.text() => t.unwrap_or_default(),
        };
        return Err(provider_error(&p.name, status, &text).with_retry_after(retry_after));
    }
    let mut stream = ClaudeStream::default();
    let finished = read_events(res, cancel, 120, |v| stream.feed(v, events)).await?;
    if let Some((kind, message)) = stream.error.take() {
        // Overloaded is worth waiting out; anything else the model itself gave up on.
        return Err(ApiError::Server { status: if kind == "overloaded_error" || kind == "rate_limit_error" { 529 } else { 520 }, code: kind, message: format!("{}: {message}", p.name) });
    }
    if !finished && stream.stop.is_empty() {
        return Err(ApiError::Network("the connection closed before the answer was complete".to_string()));
    }
    Ok(stream.finish(model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ToolDef;

    fn events() -> (Events, mpsc::UnboundedReceiver<StreamEvent>) {
        mpsc::unbounded_channel()
    }

    fn provider(preset: &str) -> Provider {
        let pre = super::preset(preset);
        Provider { id: preset.to_string(), preset: preset.to_string(), name: pre.map(|p| p.name).unwrap_or("Mine").to_string(), base: pre.map(|p| p.base).unwrap_or("http://localhost:1/v1").to_string(), wire: pre.map(|p| p.wire).unwrap_or(Wire::OpenAi), models: vec![], hidden: vec![], chosen: None, fetched: 0, signed_in: false, context: None, problem: None }
    }

    fn request<'a>(messages: &'a [Msg], tools: &'a [ToolDef]) -> ChatRequest<'a> {
        ChatRequest { model: "x", system: "Be brief.", messages, tools, effort: None, max_tokens: None, temperature: None, session: "s", task: None, cache: true }
    }

    fn talk() -> Vec<Msg> {
        vec![
            Msg::User { content: "List the files.".into() },
            Msg::Assistant { content: "Looking.".into(), tool_calls: vec![ToolCall { id: "call_1".into(), name: "glob".into(), arguments: "{\"pattern\":\"*\"}".into() }, ToolCall { id: "call_2".into(), name: "read".into(), arguments: "{\"path\":\"a.txt\"}".into() }], reasoning_details: vec![] },
            Msg::Tool { tool_call_id: "call_1".into(), name: "glob".into(), content: "a.txt".into() },
            Msg::Tool { tool_call_id: "call_2".into(), name: "read".into(), content: String::new() },
            Msg::User { content: "And now?".into() },
        ]
    }

    #[test]
    fn model_ids_lead_to_their_provider() {
        assert!(route("ls-coder").is_none(), "a LessStrict model has no provider of the user's");
        assert!(gone("nobody-here:model").contains("nobody-here:model is a model of your own, and its provider is not connected on this computer"));
        assert!(route("nobody:model").is_none());
        assert_eq!(slug("  My Ollama box! "), "my-ollama-box");
        assert_eq!(slug("***"), "");
        assert!(preset("anthropic").is_some_and(|p| p.wire == Wire::Anthropic) && preset("nope").is_none());
    }

    #[test]
    fn the_openai_format_is_built_for_each_provider() {
        let tools = [ToolDef { name: "glob".into(), description: "Find files".into(), parameters: json!({ "type": "object", "properties": {} }) }];
        let msgs = talk();
        let mut req = request(&msgs, &tools);
        req.effort = Some("high");
        req.max_tokens = Some(900);
        req.temperature = Some(0.3);
        let none = HashSet::new();
        // OpenAI: plain strings, no cache marks, its own name for the answer's size.
        let b = openai_body(&provider("openai"), "gpt-5", &req, &none);
        assert_eq!(b["messages"][0], json!({ "role": "system", "content": "Be brief." }));
        assert_eq!(b["messages"][2]["tool_calls"][1]["function"]["name"], "read");
        assert_eq!(b["messages"][4], json!({ "role": "tool", "tool_call_id": "call_2", "content": "(no output)" }), "an empty result still says something, and carries no name");
        assert!(b["messages"][2].get("reasoning_details").is_none() && b["messages"][2].get("reasoning_content").is_none());
        assert_eq!((b["max_completion_tokens"].clone(), b.get("max_tokens").is_none(), b["reasoning_effort"].clone(), b["stream_options"]["include_usage"].clone()), (json!(900), true, json!("high"), json!(true)));
        assert_eq!(b["temperature"], json!(0.3));
        // A field the server refused is left off; the answer's size falls back to the common name.
        let dropped: HashSet<&'static str> = ["max_completion_tokens", "temperature", "stream_options"].into_iter().collect();
        let b = openai_body(&provider("openai"), "gpt-5", &req, &dropped);
        assert_eq!((b.get("max_completion_tokens").is_none(), b["max_tokens"].clone(), b.get("temperature").is_none(), b.get("stream_options").is_none()), (true, json!(900), true, true));
        // OpenRouter: cache marks at the start and on the newest message, effort in its own shape.
        let b = openai_body(&provider("openrouter"), "anthropic/claude", &req, &none);
        assert_eq!(b["messages"][0]["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(b["messages"][5]["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!((b["reasoning"]["effort"].clone(), b.get("reasoning_effort").is_none()), (json!("high"), true));
        // Mistral: no stream options, and call ids of nine letters and digits, the same on both sides.
        let b = openai_body(&provider("mistral"), "mistral-large", &req, &none);
        let id = b["messages"][2]["tool_calls"][0]["id"].as_str().unwrap().to_string();
        assert!(b.get("stream_options").is_none() && id.len() == 9 && id.bytes().all(|c| c.is_ascii_alphanumeric()), "{id}");
        assert_eq!(b["messages"][3]["tool_call_id"], json!(id));
        // DeepSeek: every earlier reply goes back with its thinking, empty when there was none.
        let b = openai_body(&provider("deepseek"), "deepseek-flash", &req, &none);
        assert_eq!(b["messages"][2]["reasoning_content"], json!(""));
        // Gemini: a call that came from elsewhere carries the word that skips its signature check.
        let b = openai_body(&provider("google"), "gemini-3", &req, &none);
        assert_eq!(b["messages"][2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"], "skip_thought_signature_validator");
        assert!(b["messages"][2]["tool_calls"][1].get("extra_content").is_none());
    }

    #[test]
    fn an_openai_stream_is_put_together_from_its_pieces() {
        let (tx, mut rx) = events();
        let mut s = OpenAiStream::default();
        for chunk in [
            json!({ "choices": [{ "delta": { "role": "assistant", "content": "" } }] }),
            json!({ "choices": [{ "delta": { "reasoning_content": "Let me think. " } }] }),
            json!({ "choices": [{ "delta": { "content": "Looking" } }] }),
            json!({ "choices": [{ "delta": { "content": " now." } }] }),
            json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "type": "function", "function": { "name": "glob", "arguments": "" } }] } }] }),
            json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "{\"pat" } }] } }] }),
            json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "tern\":\"*\"}" } }] } }] }),
            json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 1, "id": "c2", "function": { "name": "read", "arguments": "{}" }, "extra_content": { "google": { "thought_signature": "SIG" } } }] } }] }),
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
            json!({ "choices": [], "usage": { "prompt_tokens": 120, "completion_tokens": 30, "prompt_tokens_details": { "cached_tokens": 100 } } }),
        ] {
            s.feed(&chunk, &tx);
        }
        let out = s.finish("google", "gemini-3", &tx);
        assert_eq!(out.text, "Looking now.");
        assert_eq!(out.tool_calls, vec![ToolCall { id: "c1".into(), name: "glob".into(), arguments: "{\"pattern\":\"*\"}".into() }, ToolCall { id: "c2".into(), name: "read".into(), arguments: "{}".into() }]);
        assert_eq!((out.finish_reason.as_str(), out.usage.input_tokens, out.usage.output_tokens, out.usage.cached_tokens, out.usage.billed_via.as_str()), ("tool_calls", 120, 30, 100, "own"));
        assert_eq!(out.reasoning_details, vec![json!({ "type": "lscode.own.extra", "id": "c2", "extra": { "google": { "thought_signature": "SIG" } } })], "what Gemini attached to a call is kept for the way back");
        assert!(out.reasoning_details.iter().all(is_private));
        let mut seen = Vec::new();
        while let Ok(e) = rx.try_recv() {
            seen.push(match e { StreamEvent::Text(t) => format!("T:{t}"), StreamEvent::Reasoning(t) => format!("R:{t}"), StreamEvent::ToolCall(c) => format!("C:{}", c.name) });
        }
        assert_eq!(seen, vec!["R:Let me think. ", "T:Looking", "T: now.", "C:glob", "C:read"]);
        // And it goes back to Gemini with the call it belongs to.
        let msgs = vec![Msg::User { content: "go".into() }, Msg::Assistant { content: out.text.clone(), tool_calls: out.tool_calls.clone(), reasoning_details: out.reasoning_details.clone() }];
        let b = openai_body(&provider("google"), "gemini-3", &request(&msgs, &[]), &HashSet::new());
        assert_eq!(b["messages"][2]["tool_calls"][1]["extra_content"]["google"]["thought_signature"], "SIG");

        // Servers that number every call 0, and ones that send a call whole with no number.
        let mut s = OpenAiStream::default();
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "one", "arguments": "{}" } }] } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "b", "function": { "name": "two", "arguments": { "x": 1 } } }] } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "function": { "name": "three", "arguments": "{}" } }] }, "finish_reason": "stop" }] }), &tx);
        let out = s.finish("custom", "m", &tx);
        assert_eq!(out.tool_calls.iter().map(|c| (c.name.as_str(), c.arguments.as_str())).collect::<Vec<_>>(), vec![("one", "{}"), ("two", "{\"x\":1}"), ("three", "{}")]);
        assert!(out.tool_calls[2].id.starts_with("call_") && out.finish_reason == "tool_calls", "a call without an id is given one, and a turn with calls says so");

        // DeepSeek's thinking is kept with the reply and sent back with it.
        let mut s = OpenAiStream::default();
        s.feed(&json!({ "choices": [{ "delta": { "reasoning_content": "Hmm." } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "content": "Done." }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 9, "completion_tokens": 2, "prompt_cache_hit_tokens": 4 } }), &tx);
        let out = s.finish("deepseek", "deepseek-flash", &tx);
        assert_eq!(out.usage.cached_tokens, 4);
        let msgs = vec![Msg::User { content: "go".into() }, Msg::Assistant { content: out.text, tool_calls: vec![], reasoning_details: out.reasoning_details }];
        assert_eq!(openai_body(&provider("deepseek"), "deepseek-flash", &request(&msgs, &[]), &HashSet::new())["messages"][2]["reasoning_content"], "Hmm.");
    }

    #[test]
    fn a_refused_optional_field_is_found_in_the_error() {
        let body = json!({ "model": "m", "stream_options": {}, "temperature": 0.2 });
        assert_eq!(refused_field(&body, "Unsupported parameter: 'temperature' is not supported with this model."), Some("temperature"));
        assert_eq!(refused_field(&body, "Extra inputs are not permitted: stream_options"), Some("stream_options"));
        assert_eq!(refused_field(&body, "max_tokens is too large"), None, "a field that was not sent is not the one to drop");
        assert_eq!(refused_field(&body, "The model does not exist"), None);
    }

    #[test]
    fn provider_errors_say_who_and_what() {
        let e = provider_error("OpenAI", 400, r#"{"error":{"message":"This model's maximum context length is 400000 tokens.","type":"invalid_request_error","code":"context_length_exceeded"}}"#);
        assert_eq!((e.status(), e.code()), (400, "context_length_exceeded"));
        let e = provider_error("Anthropic", 400, r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#);
        assert_eq!(e.code(), "context_length_exceeded");
        let e = provider_error("Anthropic", 401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#);
        assert!(e.status() == 401 && e.to_string().contains("Anthropic did not accept your key") && !e.retryable(), "{e}");
        let e = provider_error("OpenAI", 429, r#"{"error":{"message":"You exceeded your current quota.","code":"insufficient_quota"}}"#);
        assert!(e.status() == 402 && !e.retryable(), "an empty account is not waited out: {e}");
        let e = provider_error("Groq", 429, r#"{"error":{"message":"Rate limit reached","code":"rate_limit_exceeded"}}"#);
        assert!(e.retryable() && e.to_string().contains("Groq: Rate limit reached"), "{e}");
        let e = provider_error("Mine", 500, "<html>bad gateway</html>");
        assert!(e.retryable() && e.to_string().contains("Mine:"));
    }

    #[test]
    fn claude_is_spoken_to_in_its_own_format() {
        let tools = [ToolDef { name: "glob".into(), description: "Find files".into(), parameters: json!({ "type": "object", "properties": {} }) }];
        let mut msgs = talk();
        msgs.insert(0, Msg::Images { content: "See this.".into(), images: vec!["data:image/png;base64,AAAA".into()] });
        let mut req = request(&msgs, &tools);
        req.effort = Some("high");
        req.temperature = Some(0.4);
        let thinker = OwnModel { id: "claude-opus-5-5".into(), max_output: 128_000, adaptive: true, efforts: levels(&["low", "medium", "high"]), tools: true, ..OwnModel::default() };
        let b = claude_body("claude-opus-5-5", Some(&thinker), &req);
        assert_eq!(b["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(b["cache_control"]["type"], "ephemeral");
        assert_eq!(b["max_tokens"], 128_000);
        assert_eq!(b["messages"][0]["content"][0]["source"], json!({ "type": "base64", "media_type": "image/png", "data": "AAAA" }));
        assert_eq!(b["messages"][2]["content"][1], json!({ "type": "tool_use", "id": "call_1", "name": "glob", "input": { "pattern": "*" } }));
        // Both results in one message, and the user's next words in a message of their own.
        assert_eq!(b["messages"][3]["content"].as_array().unwrap().len(), 2);
        assert_eq!(b["messages"][3]["content"][1], json!({ "type": "tool_result", "tool_use_id": "call_2", "content": "(no output)" }));
        assert_eq!(b["messages"][4]["role"], "user");
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(b["thinking"], json!({ "type": "adaptive", "display": "summarized", "block_binding": { "prefix_mismatch_behavior": "drop_block" } }));
        assert_eq!(b["output_config"]["effort"], "high");
        assert!(b.get("temperature").is_none(), "no temperature is sent to Claude");
        // An older model: no thinking asked for, no effort it does not have, a modest answer size.
        let old = OwnModel { id: "claude-haiku-4-5".into(), tools: true, ..OwnModel::default() };
        let b = claude_body("claude-haiku-4-5", Some(&old), &req);
        assert!(b.get("thinking").is_none() && b.get("output_config").is_none());
        assert_eq!(b["max_tokens"], 16_000);
    }

    #[test]
    fn a_claude_stream_keeps_the_thinking_to_send_back_unchanged() {
        let (tx, mut rx) = events();
        let mut s = ClaudeStream::default();
        let mut ended = false;
        for ev in [
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 20, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 300, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "The user wants a list." } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG==" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Looking." } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "glob", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"pattern\"" } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": ":\"*\"}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "ping" }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 55 } }),
            json!({ "type": "message_stop" }),
        ] {
            ended = s.feed(&ev, &tx);
        }
        assert!(ended);
        let out = s.finish("claude-opus-5-5");
        assert_eq!((out.text.as_str(), out.finish_reason.as_str()), ("Looking.", "tool_calls"));
        assert_eq!(out.tool_calls, vec![ToolCall { id: "toolu_1".into(), name: "glob".into(), arguments: "{\"pattern\":\"*\"}".into() }]);
        assert_eq!((out.usage.input_tokens, out.usage.cached_tokens, out.usage.cache_write_tokens, out.usage.output_tokens), (1320, 1000, 300, 55), "what was read from the cache counts as input, as it does everywhere else in LS Code");
        let mut seen = Vec::new();
        while let Ok(e) = rx.try_recv() {
            seen.push(match e { StreamEvent::Text(t) => format!("T:{t}"), StreamEvent::Reasoning(t) => format!("R:{t}"), StreamEvent::ToolCall(c) => format!("C:{}", c.name) });
        }
        assert_eq!(seen, vec!["R:The user wants a list.", "T:Looking.", "C:glob"]);

        // Sent back: the three blocks exactly as they came, the thinking first with its signature.
        let reply = Msg::Assistant { content: out.text.clone(), tool_calls: out.tool_calls.clone(), reasoning_details: out.reasoning_details.clone() };
        let msgs = vec![Msg::User { content: "go".into() }, reply, Msg::Tool { tool_call_id: "toolu_1".into(), name: "glob".into(), content: "a.txt".into() }];
        let thinker = OwnModel { id: "claude-opus-5-5".into(), adaptive: true, tools: true, ..OwnModel::default() };
        let b = claude_body("claude-opus-5-5", Some(&thinker), &request(&msgs, &[]));
        assert_eq!(b["messages"][1]["content"], json!([
            { "type": "thinking", "thinking": "The user wants a list.", "signature": "SIG==" },
            { "type": "text", "text": "Looking." },
            { "type": "tool_use", "id": "toolu_1", "name": "glob", "input": { "pattern": "*" } },
        ]));
        // To another model, or to one that is not asked to think, it goes rebuilt: no thinking block.
        let rebuilt = json!([{ "type": "text", "text": "Looking." }, { "type": "tool_use", "id": "toolu_1", "name": "glob", "input": { "pattern": "*" } }]);
        let other = OwnModel { id: "claude-sonnet-5-5".into(), adaptive: true, tools: true, ..OwnModel::default() };
        assert_eq!(claude_body("claude-sonnet-5-5", Some(&other), &request(&msgs, &[]))["messages"][1]["content"], rebuilt);
        let plain = OwnModel { id: "claude-opus-5-5".into(), adaptive: false, tools: true, ..OwnModel::default() };
        assert_eq!(claude_body("claude-opus-5-5", Some(&plain), &request(&msgs, &[]))["messages"][1]["content"], rebuilt);
        // A reply LS Code changed since (its words were cut) goes back rebuilt, without the thinking.
        let cut = Msg::Assistant { content: "Look".into(), tool_calls: out.tool_calls.clone(), reasoning_details: out.reasoning_details.clone() };
        let msgs = vec![Msg::User { content: "go".into() }, cut];
        let b = claude_body("claude-opus-5-5", Some(&thinker), &request(&msgs, &[]));
        assert_eq!(b["messages"][1]["content"][0], json!({ "type": "text", "text": "Look" }));
        assert_eq!(b["messages"][1]["content"].as_array().unwrap().len(), 2);

        // A refusal says so in words; an error in the stream is kept as one.
        let mut s = ClaudeStream::default();
        s.feed(&json!({ "type": "message_delta", "delta": { "stop_reason": "refusal" }, "usage": { "output_tokens": 0 } }), &tx);
        assert!(s.finish("m").text.contains("declined this request"));
        let mut s = ClaudeStream::default();
        s.feed(&json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } }), &tx);
        assert_eq!(s.error, Some(("overloaded_error".to_string(), "Overloaded".to_string())));
    }

    #[test]
    fn each_provider_s_list_of_models_is_read_its_own_way() {
        let claude = claude_models(&json!({ "data": [
            { "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "max_input_tokens": 1_000_000, "max_tokens": 128_000, "capabilities": { "image_input": { "supported": true }, "thinking": { "supported": true, "types": { "enabled": { "supported": false }, "adaptive": { "supported": true } } }, "effort": { "supported": true, "low": { "supported": true }, "medium": { "supported": true }, "high": { "supported": true }, "xhigh": { "supported": true }, "max": { "supported": true } } } },
            { "id": "claude-haiku-4-5", "display_name": "Claude Haiku 4.5", "max_input_tokens": 200_000, "max_tokens": 64_000, "capabilities": { "image_input": { "supported": true }, "thinking": { "supported": true, "types": { "enabled": { "supported": true }, "adaptive": { "supported": false } } }, "effort": { "supported": false } } },
        ] }));
        assert_eq!((claude[0].context, claude[0].max_output, claude[0].adaptive, claude[0].vision, claude[0].efforts.len()), (1_000_000, 128_000, true, true, 5));
        assert_eq!((claude[1].adaptive, claude[1].efforts.len(), claude[1].name.as_str()), (false, 0, "Claude Haiku 4.5"));

        let openai = listed_models("openai", &json!({ "data": [{ "id": "gpt-5.2" }, { "id": "gpt-4.1" }, { "id": "text-embedding-3-large" }, { "id": "gpt-image-1" }, { "id": "whisper-1" }, { "id": "o3" }, { "id": "gpt-5-codex" }, { "id": "gpt-5-pro" }, { "id": "tts-1" }] }));
        assert_eq!(openai.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["gpt-4.1", "gpt-5.2", "o3"], "only models that hold a conversation on this endpoint");
        assert!(openai[1].reasoning && openai[1].efforts == levels(&["low", "medium", "high"]) && openai[0].efforts.is_empty());

        let router = listed_models("openrouter", &json!({ "data": [
            { "id": "anthropic/claude-sonnet", "name": "Claude Sonnet", "context_length": 1_000_000, "top_provider": { "max_completion_tokens": 64_000 }, "pricing": { "prompt": "0.000003", "completion": "0.000015" }, "architecture": { "input_modalities": ["text", "image"] }, "supported_parameters": ["tools", "reasoning", "temperature"] },
            { "id": "some/chat-only", "name": "Chat only", "context_length": 8000, "pricing": { "prompt": "0", "completion": "0" }, "supported_parameters": ["temperature"] },
        ] }));
        let sonnet = router.iter().find(|m| m.id == "anthropic/claude-sonnet").unwrap();
        assert!((sonnet.input_per_1m - 3.0).abs() < 1e-9 && (sonnet.output_per_1m - 15.0).abs() < 1e-9 && sonnet.vision && sonnet.tools && sonnet.reasoning);
        assert!(!router.iter().find(|m| m.id == "some/chat-only").unwrap().tools, "a model that cannot call tools is known, and can still be added by id");

        let google = google_models(&json!({ "models": [
            { "name": "models/gemini-2.5-pro", "displayName": "Gemini 2.5 Pro", "inputTokenLimit": 1_048_576, "outputTokenLimit": 65_536, "supportedGenerationMethods": ["generateContent", "countTokens"] },
            { "name": "models/gemini-embedding-2", "supportedGenerationMethods": ["embedContent"] },
            { "name": "models/gemini-2.5-flash-image", "supportedGenerationMethods": ["generateContent"] },
        ] }));
        assert_eq!(google.len(), 1);
        assert_eq!((google[0].id.as_str(), google[0].context, google[0].max_output, google[0].reasoning), ("gemini-2.5-pro", 1_048_576, 65_536, true));

        let mistral = listed_models("mistral", &json!({ "data": [{ "id": "mistral-large-latest", "max_context_length": 131_072, "capabilities": { "completion_chat": true, "function_calling": true, "vision": false } }, { "id": "mistral-embed", "capabilities": { "completion_chat": false } }] }));
        assert_eq!((mistral.len(), mistral[0].context), (1, 131_072));
        let groq = listed_models("groq", &json!({ "data": [{ "id": "llama-4-70b", "context_window": 131_072, "active": true }, { "id": "old-model", "active": false }, { "id": "whisper-large-v3", "active": true }] }));
        assert_eq!(groq.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["llama-4-70b"]);
        // A server LS Code knows nothing about: every model it lists, whatever shape the list has.
        let mine = listed_models(CUSTOM, &json!({ "models": [{ "name": "qwen3:32b" }, { "id": "llama3.3" }] }));
        assert_eq!(mine.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["llama3.3", "qwen3:32b"]);

        // In LS Code's lists a model carries its provider's name and an id that leads back to it.
        let mut p = provider("anthropic");
        p.models = claude.clone();
        let info = as_info(&p, &claude[0]);
        assert_eq!((info.id.as_str(), info.name.as_str(), info.provider.as_str(), info.context_length, info.effort_levels[3].name.as_str()), ("anthropic:claude-opus-5-5", "Claude Opus 5.5", "Anthropic", 1_000_000, "Extra high"));
        let mut local = provider(CUSTOM);
        local.context = Some(32_000);
        assert_eq!(as_info(&local, &mine[0]).context_length, 32_000, "what the user said a local model holds");
    }

    #[test]
    fn a_crowded_provider_shows_only_what_the_user_adds() {
        let named = |id: &str| OwnModel { id: id.to_string(), tools: true, ..OwnModel::default() };
        let mut p = provider("openrouter");
        p.models = vec![named("anthropic/claude-sonnet-5.5"), named("anthropic/claude-opus-5.5"), named("openai/gpt-5.2"), OwnModel { id: "some/chat-only".into(), tools: false, ..OwnModel::default() }];
        // Filled in by itself: every model the user has not hidden, tools or not.
        p.hidden = vec!["openai/gpt-5.2".into()];
        assert_eq!(p.models.iter().filter(|m| shown(&p, m)).map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["anthropic/claude-sonnet-5.5", "anthropic/claude-opus-5.5", "some/chat-only"]);
        // Added one by one: only those, and what was hidden before does not matter.
        p.chosen = Some(vec!["openai/gpt-5.2".into()]);
        assert_eq!(p.models.iter().filter(|m| shown(&p, m)).map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["openai/gpt-5.2"]);
        p.chosen = Some(vec![]);
        assert_eq!(p.models.iter().filter(|m| shown(&p, m)).count(), 0);
        // What the user types finds a model by id, by a part that fits one only, or not at all.
        assert_eq!(find_model(&p, "openai/gpt-5.2").unwrap().map(|m| m.id.as_str()), Some("openai/gpt-5.2"));
        assert_eq!(find_model(&p, " GPT ").unwrap().map(|m| m.id.as_str()), Some("openai/gpt-5.2"));
        let several = find_model(&p, "claude").unwrap_err();
        assert!(several.contains("2 models of OpenRouter fit") && several.contains("anthropic/claude-opus-5.5"), "{several}");
        assert!(find_model(&p, "llama").unwrap().is_none());
        assert_eq!(find_model(&p, "chat-only").unwrap().map(|m| m.id.as_str()), Some("some/chat-only"), "a model that cannot call tools is offered too");
    }

    #[test]
    fn groq_lists_chat_models_and_leaves_out_speech() {
        // The shape Groq answers today (trimmed to what matters here).
        let list = listed_models(
            "groq",
            &json!({ "data": [
                { "id": "openai/gpt-oss-120b", "active": true, "context_window": 131072, "max_completion_tokens": 65536,
                  "name": "GPT OSS 120B", "input_modalities": ["text"], "output_modalities": ["text"],
                  "pricing": { "prompt": "0.00000015", "completion": "0.0000006" }, "supported_features": ["tools", "reasoning"] },
                { "id": "qwen/qwen3.8-27b", "active": true, "context_window": 131072, "max_completion_tokens": 16384,
                  "input_modalities": ["text", "image"], "output_modalities": ["text"],
                  "pricing": { "prompt": "0.0000008", "completion": "0.000004" }, "supported_features": ["tools", "json_mode", "reasoning"] },
                { "id": "whisper-large-v3", "active": true, "input_modalities": ["audio"], "output_modalities": ["transcription"] },
                { "id": "canopylabs/orpheus-v1-english", "active": true, "input_modalities": ["text"], "output_modalities": ["speech"] },
                { "id": "meta-llama/llama-prompt-guard-2-86m", "active": true, "input_modalities": ["text"], "output_modalities": ["text"],
                  "pricing": { "prompt": "0.00000004" }, "supported_features": ["json_mode"] }
            ] }),
        );
        assert_eq!(list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["openai/gpt-oss-120b", "qwen/qwen3.8-27b"], "speech and guard models stay out");
        let oss = &list[0];
        assert_eq!((oss.context, oss.max_output, oss.reasoning, oss.vision, oss.name.as_str()), (131072, 65536, true, false, "GPT OSS 120B"));
        assert!((oss.input_per_1m - 0.15).abs() < 1e-9 && (oss.output_per_1m - 0.6).abs() < 1e-9);
        assert!(list[1].vision, "Qwen takes pictures");
    }

    #[test]
    fn a_server_that_describes_its_models_is_read_from_its_own_words() {
        // xAI: prices in ticks of 1/100,000,000 of a dollar, effort levels per model.
        let xai = listed_models(
            "xai",
            &json!({ "data": [
                { "id": "grok-4.7", "context_length": 500000, "prompt_text_token_price": 20000, "completion_text_token_price": 60000,
                  "capabilities": { "reasoning_effort": ["low", "medium", "high", "xhigh"], "default_reasoning_effort": "high" } },
                { "id": "grok-imagine-image", "context_length": 16000, "image_price": 200000000 }
            ] }),
        );
        assert_eq!(xai.len(), 1, "the picture model stays out of the chat lists");
        assert_eq!((xai[0].context, xai[0].reasoning, xai[0].efforts.len()), (500000, true, 4));
        assert!((xai[0].input_per_1m - 2.0).abs() < 1e-9 && (xai[0].output_per_1m - 6.0).abs() < 1e-9);

        // A custom server (Refuseless) that says what each model can do, and what it costs.
        let mine = listed_models(
            CUSTOM,
            &json!({ "data": [
                { "id": "deepseek-v4.1-flash-abliterated", "vision": true, "context_length": 1048576,
                  "reasoning_efforts": ["off", "low", "high", "max"],
                  "pricing": { "input_per_m": 0.12, "output_per_m": 0.45 } },
                { "id": "minimax-m3.1-flash", "context_length": 1048576, "reasoning_efforts": ["low", "high", "max"], "pricing": { "input_per_m": 0.02, "output_per_m": 0.08 } }
            ] }),
        );
        assert_eq!((mine[0].vision, mine[0].context, mine[0].efforts.len()), (true, 1_048_576, 3), "\"off\" is not a level to pick");
        assert!((mine[1].input_per_1m - 0.02).abs() < 1e-9 && (mine[1].output_per_1m - 0.08).abs() < 1e-9);
    }

    #[test]
    fn a_reply_too_large_for_the_credit_is_made_smaller() {
        // OpenRouter's wording, and what it says can be afforded.
        let text = "This request requires more credits, or fewer max_tokens. You requested up to 128000 tokens, but can only afford 121164. To increase, visit https://openrouter.ai/settings/credits";
        assert_eq!(smaller_reply("max_tokens", text), Some(121164));
        assert_eq!(smaller_reply("max_completion_tokens", text), Some(121164));
        // A different complaint about the same field is not a credit one.
        assert_eq!(smaller_reply("max_tokens", "max_tokens must be at least 16"), None);
        assert_eq!(smaller_reply("temperature", "This request requires more credits, or fewer max_tokens"), None);
        // Nothing named to fit into: the retry would only fail again.
        assert_eq!(smaller_reply("max_tokens", "This request requires more credits, or fewer max_tokens."), None);
    }

    #[test]
    fn a_dated_copy_is_left_out_when_the_plain_name_is_listed() {
        let named = |id: &str| OwnModel { id: id.to_string(), tools: true, ..OwnModel::default() };
        let mut list = vec![named("gpt-4o"), named("gpt-4o-2024-08-06"), named("gpt-4-0125-preview"), named("gpt-4.1-2025-04-14"), named("mistral-large-latest"), named("mistral-large-2411"), named("claude-sonnet-4-5-20250929"), named("o3")];
        drop_dated(&mut list);
        assert_eq!(list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["gpt-4o", "gpt-4-0125-preview", "gpt-4.1-2025-04-14", "mistral-large-latest", "claude-sonnet-4-5-20250929", "o3"], "a dated name with no plain one beside it stays");
    }

    #[test]
    fn addresses_are_written_and_read_for_the_sign_in() {
        assert_eq!(percent("http://localhost:5123/callback"), "http%3A%2F%2Flocalhost%3A5123%2Fcallback");
        assert_eq!(unpercent("a%20b+c%2Fd"), "a b c/d");
        assert_eq!(unpercent("100%"), "100%");
        assert!(nine("call_abc").len() == 9 && nine("abcdefgh1") == "abcdefgh1" && nine("x") == nine("x"));
        assert_eq!(claude_id("call:1/2"), "call_1_2");
    }

    #[test]
    fn removing_a_provider_deletes_it_locally() {
        let home = std::env::temp_dir().join(format!("lscode-removed-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&home);
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        // An id no real provider has, so the keychain entry this test asks to delete is nobody's.
        let id = "zz-removed-in-a-test";
        let mut p = provider("other");
        p.id = id.to_string();
        p.base = "http://127.0.0.1:9/v1".to_string();
        save(&Saved { providers: vec![p] }).unwrap();

        assert_eq!(remove(id), Ok(true));
        let after = load();
        assert!(after.providers.is_empty(), "it is gone from this computer");
        assert_eq!(remove(id), Ok(false));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    fn custom(id: &str, name: &str, base: &str) -> Provider {
        let mut p = provider("other");
        p.id = id.to_string();
        p.preset = CUSTOM.to_string();
        p.name = name.to_string();
        p.base = base.to_string();
        p
    }

    fn adding(name: &str, base: &str, replace_id: Option<&str>) -> Adding {
        Adding { preset: CUSTOM.to_string(), name: name.to_string(), base: base.to_string(), replace_id: replace_id.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn a_provider_id_is_cut_at_48_and_never_ends_in_a_dash() {
        assert_eq!(slug("Company Internal Gateway Staging"), "company-internal-gateway-staging");
        assert_ne!(slug("Company Internal Gateway Staging"), slug("Company Internal Gateway Production"), "two long names stay two ids");
        let long = slug(&"long word ".repeat(20));
        assert!(long.len() <= 48 && !long.ends_with('-'), "{long}");
        // The cut falls right after a dash: the dash goes too.
        assert_eq!(slug(&format!("{} tail", "a".repeat(47))), "a".repeat(47));
        assert_eq!(slug("  My Ollama box! "), "my-ollama-box");
        assert_eq!(slug("***"), "");
    }

    #[test]
    fn a_new_custom_provider_never_takes_the_place_of_a_saved_one() {
        let saved = Saved {
            providers: vec![
                custom("work-gateway", "Work Gateway", "http://127.0.0.1:49405/v1"),
                // Saved when ids were cut at 24 characters.
                custom("company-internal-gateway", "Company Internal Gateway Staging", "http://127.0.0.1:49407/v1"),
                provider("openai"),
            ],
        };
        // The same name in other letters, or a name that makes the same id: refused, naming the saved one.
        for name in ["work gateway", "WORK-GATEWAY!", "  Work  Gateway "] {
            let e = prepare(&adding(name, "http://127.0.0.1:49406/v1", None), &saved).unwrap_err();
            assert!(e.contains("You already have a provider called \"Work Gateway\" (work-gateway)") && e.contains("Change key"), "{name}: {e}");
        }
        let e = prepare(&adding("Company Internal Gateway Staging", "http://127.0.0.1:49406/v1", None), &saved).unwrap_err();
        assert!(e.contains("(company-internal-gateway)"), "the 24-character id of the same name is found: {e}");
        // A name that only used to be cut to the same id is a provider of its own now.
        let (p, old) = prepare(&adding("Company Internal Gateway Production", "http://127.0.0.1:49406/v1", None), &saved).unwrap();
        assert_eq!((p.id.as_str(), old.is_none()), ("company-internal-gateway-production", true));
        // A name nobody has: a new provider.
        let (p, old) = prepare(&adding("Lab Box", "http://127.0.0.1:49406/v1/", None), &saved).unwrap();
        assert_eq!((p.id.as_str(), p.base.as_str(), old.is_none()), ("lab-box", "http://127.0.0.1:49406/v1", true));
        // The Change key form names the provider it changes: that one is replaced, and keeps its id,
        // also when it is renamed or its id was made by the old 24-character cut.
        let (p, old) = prepare(&adding("Work Gateway", "http://127.0.0.1:49405/v1", Some("work-gateway")), &saved).unwrap();
        assert_eq!((p.id.as_str(), old.map(|o| o.id)), ("work-gateway", Some("work-gateway".to_string())));
        let (p, old) = prepare(&adding("Company Internal Gateway Staging", "http://127.0.0.1:49407/v1", Some("company-internal-gateway")), &saved).unwrap();
        assert_eq!((p.id.as_str(), old.is_some()), ("company-internal-gateway", true));
        let (p, _) = prepare(&adding("Work Gateway EU", "http://127.0.0.1:49405/v1", Some("work-gateway")), &saved).unwrap();
        assert_eq!((p.id.as_str(), p.name.as_str()), ("work-gateway", "Work Gateway EU"));
        // ...but it may not be renamed to another saved provider's name.
        assert!(prepare(&adding("work gateway", "http://127.0.0.1:49407/v1", Some("company-internal-gateway")), &saved).unwrap_err().contains("(work-gateway)"));
        // A replace_id that names no saved custom provider changes nothing: the add is a new one.
        assert!(prepare(&adding("work gateway", "http://127.0.0.1:49406/v1", Some("openai")), &saved).is_err());
        assert!(prepare(&adding("work gateway", "http://127.0.0.1:49406/v1", Some("gone")), &saved).is_err());
        // What was refused before still is.
        assert!(prepare(&adding("***", "http://x/v1", None), &saved).unwrap_err().contains("Give it a name"));
        assert!(prepare(&adding("OpenAI", "http://x/v1", None), &saved).unwrap_err().contains("already knows"));
        assert!(prepare(&adding("New", "ftp://x/v1", None), &saved).unwrap_err().contains("must start with https://"));
        // A preset always takes the place of its own entry.
        let (p, old) = prepare(&Adding { preset: "openai".to_string(), key: "sk".to_string(), ..Default::default() }, &saved).unwrap();
        assert_eq!((p.id.as_str(), old.map(|o| o.id)), ("openai", Some("openai".to_string())));
        let (p, old) = prepare(&Adding { preset: "groq".to_string(), ..Default::default() }, &saved).unwrap();
        assert_eq!((p.id.as_str(), old.is_none()), ("groq", true));
    }

    #[test]
    fn a_saved_key_is_only_used_again_for_the_address_it_was_saved_for() {
        let a = "http://127.0.0.1:49405/v1";
        let b = "http://127.0.0.1:49406/v1";
        let old = custom("work-gateway", "Work Gateway", a);
        let saved_key = |_: &Provider| Some("sk-SECRET-A".to_string());
        let never = |_: &Provider| -> Option<String> { panic!("the keychain is not read") };
        // A typed key is used as it is, and the keychain is not read for it.
        assert_eq!(key_to_use("  sk-new ", &custom("work-gateway", "Work Gateway", b), Some(&old), never), Ok("sk-new".to_string()));
        // A new provider has no saved key to fall back on.
        assert_eq!(key_to_use("", &custom("lab", "Lab", a), None, never), Ok(String::new()));
        // Same address: the empty field keeps the saved key (the Change key form's promise).
        assert_eq!(key_to_use("", &custom("work-gateway", "Work Gateway", a), Some(&old), saved_key), Ok("sk-SECRET-A".to_string()));
        // Another address: refused before any server is asked, and the key is not in what is said.
        let e = key_to_use(" ", &custom("work-gateway", "Work Gateway", b), Some(&old), saved_key).unwrap_err();
        assert!(e.contains("only sent to the address it was saved for") && !e.contains("sk-SECRET-A"), "{e}");
        // Another address and no key saved (a local server): nothing to keep, so it goes on without one.
        assert_eq!(key_to_use("", &custom("work-gateway", "Work Gateway", b), Some(&old), |_| None), Ok(String::new()));
        // A preset whose address is not the one its key was saved for gets no key, so it is asked for.
        let mut openai = provider("openai");
        let mut moved = openai.clone();
        moved.base = "http://127.0.0.1:4600/v1".to_string();
        assert_eq!(key_to_use("", &moved, Some(&openai), saved_key), Ok(String::new()));
        openai.base = moved.base.clone();
        assert_eq!(key_to_use("", &moved, Some(&openai), saved_key), Ok("sk-SECRET-A".to_string()));
    }

    #[tokio::test]
    async fn adding_a_name_that_is_taken_asks_no_server_and_changes_nothing() {
        let home = std::env::temp_dir().join(format!("lscode-name-taken-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&home);
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        // Server B: whoever connects to it would get a key it was never given.
        let b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        b.set_nonblocking(true).unwrap();
        let b_base = format!("http://{}/v1", b.local_addr().unwrap());
        save(&Saved { providers: vec![custom("work-gateway", "Work Gateway", "http://127.0.0.1:9/v1")] }).unwrap();
        let before = std::fs::read_to_string(path()).unwrap();

        let e = add(Adding { preset: CUSTOM.to_string(), name: "work gateway".to_string(), base: b_base.clone(), ..Default::default() }).await.unwrap_err();
        assert!(e.contains("You already have a provider called \"Work Gateway\""), "{e}");
        assert!(matches!(b.accept(), Err(ref x) if x.kind() == std::io::ErrorKind::WouldBlock), "server B was never contacted");
        assert_eq!(std::fs::read_to_string(path()).unwrap(), before, "the saved provider is untouched");

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn think_splitter_handles_split_tags_preserves_code_fences_and_fixes_parallel_index_zero_calls() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut s = OpenAiStream::default();
        for chunk in ["  <th", "ink>Step 1", " done</th", "ink>\n\nAnswer with `<think>` literal."] {
            s.feed(&json!({ "choices": [{ "delta": { "content": chunk } }] }), &tx);
        }
        // Parallel tool calls both numbered index: 0 with continuation chunks!
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "read_file", "arguments": "{\"path\":" } }] } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "\"a.rs\"}" } }] } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c2", "function": { "name": "glob", "arguments": "{\"pattern\":" } }] } }] }), &tx);
        s.feed(&json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "\"*.rs\"}" } }] } }] }), &tx);
        // Empty reasoning_content must not shadow reasoning, and empty usage chunk must not wipe counts.
        s.feed(&json!({ "choices": [{ "delta": { "reasoning_content": "", "reasoning": "extra" } }], "usage": { "prompt_tokens": 500, "completion_tokens": 42 } }), &tx);
        s.feed(&json!({ "usage": {} }), &tx);

        let out = s.finish("custom", "qwen3", &tx);
        assert_eq!(out.text, "Answer with `<think>` literal.");
        assert_eq!(out.tool_calls.len(), 2);
        assert_eq!(out.tool_calls[0].name, "read_file");
        assert_eq!(out.tool_calls[0].arguments, "{\"path\":\"a.rs\"}");
        assert_eq!(out.tool_calls[1].name, "glob");
        assert_eq!(out.tool_calls[1].arguments, "{\"pattern\":\"*.rs\"}");
        assert_eq!(out.usage.input_tokens, 500);
        assert_eq!(out.usage.output_tokens, 42);

        let mut reasoned = String::new();
        while let Ok(ev) = rx.try_recv() {
            if let StreamEvent::Reasoning(r) = ev {
                reasoned.push_str(&r);
            }
        }
        assert_eq!(reasoned, "Step 1 doneextra");

        // llama-server context overflow error maps to context_length_exceeded!
        let err = provider_error("Built-in GGUF runner", 400, r#"{"error":{"type":"exceed_context_size_error","message":"request (34120 tokens) exceeds the available context size (32768 tokens)"}}"#);
        assert!(matches!(err, ApiError::Server { code, .. } if code == "context_length_exceeded"));
    }

    #[test]
    fn wave4_per_model_dropped_isolation_and_prompt_cache_key() {
        let route = Route {
            provider: Provider {
                id: "openai".into(),
                preset: "openai".into(),
                name: "OpenAI".into(),
                base: "https://api.openai.com/v1".into(),
                wire: Wire::OpenAi,
                context: None,
                models: Vec::new(),
                hidden: Vec::new(),
                chosen: None,
                fetched: 0,
                problem: None,
                signed_in: false,
            },
            key: "sk-test".into(),
            dropped: Mutex::new(HashMap::new()),
            limit: Mutex::new(None),
        };
        // Dropping an optional field on model-a must NOT contaminate model-b on the same Route.
        route.dropped.lock().unwrap().entry("model-a".into()).or_default().insert("reasoning_effort");
        let da = route.dropped.lock().unwrap().get("model-a").cloned().unwrap_or_default();
        let db = route.dropped.lock().unwrap().get("model-b").cloned().unwrap_or_default();
        assert!(da.contains("reasoning_effort"));
        assert!(!db.contains("reasoning_effort"));

        let msgs = vec![Msg::User { content: "hello".into() }];
        let req = ChatRequest {
            model: "gpt-5",
            system: "sys",
            messages: &msgs,
            tools: &[],
            effort: None,
            max_tokens: None,
            temperature: None,
            session: "sess_abc123",
            task: None,
            cache: true,
        };
        let body = openai_body(&route.provider, "gpt-5", &req, &db);
        assert_eq!(body["prompt_cache_key"], "sess_abc123", "OpenAI direct must send prompt_cache_key");

        let mut drop_key = HashSet::new();
        drop_key.insert("prompt_cache_key");
        let body_no_key = openai_body(&route.provider, "gpt-5", &req, &drop_key);
        assert!(body_no_key.get("prompt_cache_key").is_none(), "dropped prompt_cache_key must be omitted");
    }
}
