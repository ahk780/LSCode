//! Client for the LessStrict API. This is the only server LS Code talks to, with one exception:
//! a model the user added with a key of their own is asked at its own provider (see providers.rs).

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_BASE: &str = "https://lessstrict.com";

/// The site LS Code belongs to. Release builds always use it; debug builds can point at a local
/// server with LSCODE_API_URL for development.
pub fn base_url() -> String {
    if cfg!(debug_assertions) {
        if let Ok(v) = std::env::var("LSCODE_API_URL") {
            let v = v.trim().trim_end_matches('/').to_string();
            if !v.is_empty() {
                return v;
            }
        }
    }
    DEFAULT_BASE.to_string()
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The server answered with an error we can show as it is.
    #[error("{message}")]
    Server { status: u16, code: String, message: String },
    /// Rate-limited or overloaded with an explicit `Retry-After` wait hint from the server.
    #[error("{message}")]
    RateLimited { status: u16, code: String, message: String, retry_after: Duration },
    #[error("Could not reach LessStrict: {0}")]
    Network(String),
    #[error("Cancelled")]
    Cancelled,
}

/// Parses standard `retry-after-ms` or `retry-after` (integer/float seconds) headers into a
/// bounded backoff duration (`1..=120s`) so 429/503/529 retries honor upstream guidance.
pub(crate) fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers.get("retry-after-ms").and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok()) {
        return Some(Duration::from_millis(ms.clamp(1_000, 120_000)));
    }
    if let Some(raw) = headers.get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()) {
        let trimmed = raw.trim();
        if let Ok(secs) = trimmed.parse::<f64>() {
            if secs.is_finite() && secs > 0.0 {
                return Some(Duration::from_secs((secs.ceil() as u64).clamp(1, 120)));
            }
        }
    }
    None
}

impl ApiError {
    pub fn code(&self) -> &str {
        match self {
            ApiError::Server { code, .. } | ApiError::RateLimited { code, .. } => code,
            _ => "",
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            ApiError::Server { status, .. } | ApiError::RateLimited { status, .. } => *status,
            _ => 0,
        }
    }
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            ApiError::RateLimited { retry_after, .. } => Some(*retry_after),
            _ => None,
        }
    }
    /// Attaches a parsed `Retry-After` hint onto a retryable `Server` error.
    pub(crate) fn with_retry_after(self, wait: Option<Duration>) -> Self {
        match (self, wait) {
            (ApiError::Server { status, code, message }, Some(retry_after)) if status == 429 || status == 503 || status == 529 => {
                ApiError::RateLimited { status, code, message, retry_after }
            }
            (other, _) => other,
        }
    }
    /// Formats the error accurately for LessStrict, BYO providers, or local models so a local
    /// or third-party connection failure never claims "Could not reach LessStrict".
    pub fn display_for(&self, model: &str) -> String {
        match self {
            ApiError::Network(detail) if crate::subscriptions::is_subscription_id(model) => detail.clone(),
            ApiError::Network(detail) if crate::local::is_local_id(model) => {
                if detail.starts_with("Ollama") || detail.starts_with("LM Studio") || detail.starts_with("Built-in") {
                    detail.clone()
                } else {
                    format!("Could not reach local model: {detail}")
                }
            }
            ApiError::Network(detail) if model.contains(':') && !is_team_model_id(model) => {
                format!("Could not reach model provider: {detail}")
            }
            _ => self.to_string(),
        }
    }

    /// Worth trying again after a pause: timeouts, rate limits, busy slots and server hiccups.
    pub fn retryable(&self) -> bool {
        match self {
            ApiError::Server { status, .. } => *status == 408 || *status == 429 || *status >= 500,
            ApiError::RateLimited { .. } | ApiError::Network(_) => true,
            ApiError::Cancelled => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The raw JSON the model produced.
    pub arguments: String,
}

/// One message of the conversation, as LS Code keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Msg {
    User {
        content: String,
    },
    /// Something the user said, with pictures: each one a data address (data:image/png;base64,...).
    Images {
        content: String,
        images: Vec<String>,
    },
    Assistant {
        #[serde(default)]
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
        /// Reasoning blocks exactly as the model returned them; sent back unchanged.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reasoning_details: Vec<Value>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    /// Charged to the wallet for this request.
    pub charge_usd: f64,
    /// Counted against the plan's usage limits for this request.
    pub plan_usage_usd: f64,
    pub billed_via: String,
    /// Set when the model is free right now but this request was past one of the offer's limits
    /// and was billed: the limit, in the service's words for the user.
    #[serde(default)]
    pub offer_note: String,
}

impl Usage {
    /// What the request was worth, whichever way it was billed.
    pub fn value_usd(&self) -> f64 {
        self.charge_usd + self.plan_usage_usd
    }
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Text(String),
    Reasoning(String),
    ToolCall(ToolCall),
}

#[derive(Debug, Clone, Default)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub reasoning_details: Vec<Value>,
    pub finish_reason: String,
    pub usage: Usage,
}

#[derive(Clone, Copy)]
pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub messages: &'a [Msg],
    pub tools: &'a [ToolDef],
    pub effort: Option<&'a str>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub session: &'a str,
    pub task: Option<&'a str>,
    /// Mark the stable start and the newest message so the provider can reuse its prompt cache.
    pub cache: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub context_length: u64,
    #[serde(default)]
    pub max_output_tokens: u64,
    #[serde(default)]
    pub pricing: Pricing,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub effort_levels: Vec<EffortLevel>,
    #[serde(default)]
    pub default_effort: Option<String>,
    /// Free in LS Code for this account right now (the server's list of free models says so), and
    /// until when in words ("until December 5", or nothing when the offer has no end).
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub free_until: String,
    /// For a model the user added with a key of their own: the name of its provider ("OpenAI").
    /// Empty for LessStrict's models and local models.
    #[serde(default)]
    pub provider: String,
    /// True for a local model running on this device (LM Studio, Ollama, GGUF / llama.cpp).
    #[serde(default)]
    pub local: bool,
    /// Short runtime badge shown in model pickers ("LM Studio", "Ollama", "GGUF").
    #[serde(default)]
    pub local_runtime: String,
    /// Human-readable file size ("8.5 GB"), when known.
    #[serde(default)]
    pub local_size: String,
    /// Connected subscription label ("Claude Code · Max 20x", "Google AI", "Antigravity"), when routed via an official CLI.
    #[serde(default)]
    pub subscription: String,
    /// When using a LessStrict Team workspace: the active team's display name.
    #[serde(default)]
    pub team_name: String,
    /// When this model is proxied through a team-shared official API key (`team:<providerId>/<modelId>`): the shared provider's name.
    #[serde(default)]
    pub team_provider: String,
    /// TeamProvider ID backing a `team:<providerId>/<modelId>` model.
    #[serde(default)]
    pub team_provider_id: String,
    /// Optional server- or catalog-advertised maximum active images per request.
    #[serde(default)]
    pub max_images: Option<usize>,
    /// Optional server- or catalog-advertised maximum combined base64 image bytes per request.
    #[serde(default)]
    pub max_image_bytes: Option<usize>,
    /// Optional server- or catalog-advertised maximum raw file size (bytes) for a single image.
    #[serde(default)]
    pub max_single_image_bytes: Option<u64>,
}

/// True for a team-shared provider model proxied through LessStrict (`team:<providerId>/<upstreamModelId>`).
pub fn is_team_model_id(id: &str) -> bool {
    id.starts_with("team:")
}

/// A model the server offers free in LS Code for this account at the moment.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FreeModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub until: String,
}

/// Marks the models the server lists as free for this account.
pub fn mark_free(models: &mut [ModelInfo], remote: &RemoteConfig) {
    for m in models.iter_mut() {
        let offer = remote.free_models.iter().find(|f| f.id == m.id);
        m.free = offer.is_some();
        m.free_until = offer.map(|f| f.until.clone()).unwrap_or_default();
    }
}

/// One line about what is free right now, for the start of a session. None when nothing is.
pub fn free_note(models: &[ModelInfo], using: &str) -> Option<String> {
    let free: Vec<&ModelInfo> = models.iter().filter(|m| m.free && m.capabilities.tools).collect();
    let first = free.first()?;
    let name = |m: &ModelInfo| if m.name.is_empty() { m.id.clone() } else { m.name.clone() };
    let names = free.iter().map(|m| name(m)).collect::<Vec<_>>().join(", ");
    let until = if free.len() == 1 && !first.free_until.is_empty() { format!(" {}", first.free_until) } else { String::new() };
    let verb = if free.len() == 1 { "is" } else { "are" };
    Some(if free.iter().any(|m| m.id == using) {
        format!("{names} {verb} free in LS Code right now{until}. You are using {}: it costs nothing while the offer lasts, within its fair-use limits.", if free.len() == 1 { "it".to_string() } else { using.to_string() })
    } else {
        format!("{names} {verb} free in LS Code right now{until}. Type /model to switch to {}.", if free.len() == 1 { "it" } else { "one of them" })
    })
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Pricing {
    #[serde(default)]
    pub input_per_1m: f64,
    #[serde(default)]
    pub output_per_1m: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Capabilities {
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EffortLevel {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct TeamSharedProvider {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_enabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct TeamSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub owner_email: String,
    #[serde(default)]
    pub owner_plan_active: bool,
    #[serde(default)]
    pub is_paused: bool,
    #[serde(default)]
    pub can_manage: bool,
    #[serde(default)]
    pub share_owner_plan: bool,
    #[serde(default)]
    pub share_owner_wallet: bool,
    #[serde(default)]
    pub daily_limit_usd: Option<f64>,
    #[serde(default)]
    pub monthly_limit_usd: Option<f64>,
    #[serde(default)]
    pub monthly_token_limit: Option<u64>,
    #[serde(default)]
    pub today_cost_usd: f64,
    #[serde(default)]
    pub month_cost_usd: f64,
    #[serde(default)]
    pub month_tokens: u64,
    #[serde(default)]
    pub shared_providers: Vec<TeamSharedProvider>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct TeamChoice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub owner_email: String,
    #[serde(default)]
    pub owner_plan_active: bool,
    #[serde(default)]
    pub is_paused: bool,
    #[serde(default)]
    pub provider_count: u64,
    #[serde(default)]
    pub member_count: u64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RemoteLinks {
    #[serde(default)]
    pub billing: Option<String>,
    #[serde(default)]
    pub teams: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RemoteConfig {
    #[serde(default)]
    pub account: Account,
    #[serde(default)]
    pub team: Option<TeamSummary>,
    #[serde(default)]
    pub teams: Vec<TeamChoice>,
    #[serde(default)]
    pub can_create_team: bool,
    #[serde(default)]
    pub can_share_team_providers: bool,
    #[serde(default)]
    pub links: RemoteLinks,
    #[serde(default)]
    pub models: RoleModels,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub features: Features,
    /// LessStrict managed Voice quota & defaults (present when signed in and Voice is configured on LessStrict).
    #[serde(default)]
    pub voice: Option<serde_json::Value>,
    #[serde(default)]
    pub latest_version: Option<String>,
    /// Models that are free in LS Code for this account right now.
    #[serde(default)]
    pub free_models: Vec<FreeModel>,
    /// Where releases are downloaded from.
    #[serde(default)]
    pub download_base: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Account {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub plan: Option<PlanInfo>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PlanInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub is_free: Option<bool>,
}

impl RemoteConfig {
    /// Guest / local-only configuration used when no LessStrict account is signed in (or while offline).
    /// Enables connected subscriptions, local models, and BYOK API keys freely, while keeping
    /// LessStrict-hosted server features (cloud models, Remote Control, `/deploy`) gated until sign-in.
    pub fn guest() -> Self {
        Self {
            features: Features {
                own_models: true,
                local_models: Some(true),
                ..Features::default()
            },
            ..Self::default()
        }
    }

    /// Whether this session may discover, download, and run local AI models in LS Code.
    /// Open to every local/guest session and signed-in account unless switched off at LessStrict.
    pub fn local_models_allowed(&self) -> bool {
        self.features.local_models.unwrap_or(true)
    }

    pub fn local_models_reason(&self) -> &'static str {
        "Local models are switched off at LessStrict at the moment."
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RoleModels {
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default)]
    pub fast: Option<String>,
    #[serde(default)]
    pub judge: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Limits {
    #[serde(default)]
    pub requests_per_minute: u32,
    #[serde(default)]
    pub max_concurrent: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { requests_per_minute: 60, max_concurrent: 4 }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Features {
    #[serde(default)]
    pub web_search: bool,
    #[serde(default)]
    pub voice: bool,
    #[serde(default)]
    pub web_fetch: bool,
    /// The site has remote control set up.
    #[serde(default)]
    pub remote: bool,
    /// Folders can be published as sites on lessstrict.app.
    #[serde(default)]
    pub sites: bool,
    /// This account can have pictures made (a model is on its plan, or its wallet can pay for one).
    #[serde(default)]
    pub media_image: bool,
    /// The same for short video clips.
    #[serde(default)]
    pub media_video: bool,
    /// This account may add AI providers of its own (the site's switch is on).
    #[serde(default)]
    pub own_models: bool,
    /// This signed-in account may run local models on its device (open to every account unless switched off).
    #[serde(default)]
    pub local_models: Option<bool>,
}

/// One finished file of a media job.
#[derive(Debug, Clone, Deserialize)]
pub struct MediaOutput {
    pub url: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub seconds: Option<f64>,
}

/// A picture or clip being made on the server, or finished.
#[derive(Debug, Clone, Deserialize)]
pub struct MediaJob {
    pub id: String,
    /// queued | running | completed | failed | cancelled
    pub status: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub price_usd: f64,
    #[serde(default)]
    pub billed_via: String,
    #[serde(default)]
    pub charge_usd: f64,
    #[serde(default)]
    pub free_usd: f64,
    #[serde(default)]
    pub outputs: Vec<MediaOutput>,
    #[serde(default)]
    pub error: Option<String>,
}

impl MediaJob {
    pub fn unfinished(&self) -> bool {
        self.status == "queued" || self.status == "running"
    }
}

/// A name and an upload pass for one deploy.
#[derive(Debug, Clone, Deserialize)]
pub struct SiteStart {
    pub name: String,
    pub url: String,
    pub upload_url: String,
    pub ticket: String,
    pub max_files: u64,
    pub max_bytes: u64,
    #[serde(default)]
    pub is_new: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SiteInfo {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub name: String,
    pub platform: String,
    pub version: String,
}

impl DeviceInfo {
    pub fn current() -> Self {
        let name = whoami::hostname().unwrap_or_else(|_| "computer".to_string());
        DeviceInfo { name, platform: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH), version: VERSION.to_string() }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub verification_url_complete: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginPoll {
    pub status: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Exchanged {
    pub token: String,
    pub email: String,
}

/// A short-lived pass for this device to connect to the relay.
#[derive(Debug, Clone, Deserialize)]
pub struct RelayTicket {
    pub url: String,
    pub ticket: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebPage {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
    /// The effective proxy address `http` was built with, so `for_proxy` reuses warm pools when unchanged.
    proxy_sig: Option<String>,
}

impl Api {
    pub fn new(token: Option<String>) -> Result<Self> {
        let mode = crate::settings::Settings::load().proxy_mode;
        let proxy_sig = crate::settings::effective_http_proxy(mode);
        // No overall timeout: a long answer can stream for many minutes. Reads that go silent are cut off instead.
        let http = crate::settings::http_client_cached(mode, 20, Some(300), None)
            .context("could not set up the network client")?;
        Ok(Api { http, base: base_url(), token, proxy_sig })
    }

    #[cfg(test)]
    pub fn new_with_base(base: String, token: Option<String>) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Api { http, base, token, proxy_sig: None }
    }

    /// The same account, over a connection that follows one session's choice about the proxy.
    pub fn for_proxy(&self, mode: crate::settings::ProxyMode) -> Api {
        let wanted = crate::settings::effective_http_proxy(mode);
        if wanted == self.proxy_sig {
            return self.clone();
        }
        match crate::settings::http_client_cached(mode, 20, Some(300), None) {
            Ok(http) => Api { http, base: self.base.clone(), token: self.token.clone(), proxy_sig: wanted },
            Err(_) => self.clone(),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    /// Returns a clone of this API client with an updated bearer token, preserving the base URL
    /// and warmed HTTP/2 + proxy pool.
    pub fn with_token(&self, token: Option<String>) -> Self {
        Self {
            http: self.http.clone(),
            base: self.base.clone(),
            token,
            proxy_sig: self.proxy_sig.clone(),
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut r = self.http.request(method, format!("{}{}", self.base, path)).header("x-lscode-version", VERSION);
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        r
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(&self, r: reqwest::RequestBuilder) -> Result<T, ApiError> {
        self.send_json_timeout(r, Duration::from_secs(45)).await
    }

    async fn send_json_timeout<T: for<'de> Deserialize<'de>>(&self, r: reqwest::RequestBuilder, timeout: Duration) -> Result<T, ApiError> {
        let res = r.timeout(timeout).send().await.map_err(|e| ApiError::Network(short_net_error(&e)))?;
        let status = res.status();
        let text = res.text().await.map_err(|e| ApiError::Network(short_net_error(&e)))?;
        if !status.is_success() {
            return Err(server_error(status.as_u16(), &text));
        }
        serde_json::from_str(&text).map_err(|e| ApiError::Network(format!("unexpected answer from the server ({e})")))
    }

    pub async fn config(&self) -> Result<RemoteConfig, ApiError> {
        self.send_json(self.request(reqwest::Method::GET, "/v1/lscode/config")).await
    }

    /// Startup variant with a short timeout so offline or firewalled launches fall back to local mode quickly.
    pub async fn config_fast(&self) -> Result<RemoteConfig, ApiError> {
        self.send_json_timeout(self.request(reqwest::Method::GET, "/v1/lscode/config"), Duration::from_secs(6)).await
    }

    pub async fn models(&self) -> Result<Vec<ModelInfo>, ApiError> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<ModelInfo>,
        }
        let list: List = self.send_json(self.request(reqwest::Method::GET, "/v1/models")).await?;
        Ok(list.data)
    }

    /// Startup variant with a short timeout for snappy CLI/daemon boot.
    pub async fn models_fast(&self) -> Result<Vec<ModelInfo>, ApiError> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<ModelInfo>,
        }
        let list: List = self.send_json_timeout(self.request(reqwest::Method::GET, "/v1/models"), Duration::from_secs(6)).await?;
        Ok(list.data)
    }

    /// Switches the active LessStrict workspace for this account (`None` = Personal workspace).
    pub async fn set_active_team(&self, team_id: Option<&str>) -> Result<Option<String>, ApiError> {
        #[derive(Deserialize)]
        struct Res {
            #[serde(default)]
            active_team_id: Option<String>,
        }
        let res: Res = self
            .send_json(self.request(reqwest::Method::POST, "/v1/lscode/teams/active").json(&json!({ "team_id": team_id })))
            .await?;
        Ok(res.active_team_id)
    }

    /// Shares an official API key with a LessStrict Team (requires explicit `consent_accepted: true`).
    pub async fn share_team_provider(&self, payload: &Value) -> Result<Value, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/lscode/teams/providers").json(payload)).await
    }

    /// Revokes and deletes a team-shared provider key from LessStrict servers.
    pub async fn unshare_team_provider(&self, team_id: &str, slug_or_id: &str) -> Result<Value, ApiError> {
        let enc = |s: &str| -> String {
            let mut out = String::with_capacity(s.len());
            for b in s.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            out
        };
        let path = format!("/v1/lscode/teams/providers?team_id={}&slug={}", enc(team_id), enc(slug_or_id));
        self.send_json(self.request(reqwest::Method::DELETE, &path)).await
    }

    pub async fn exchange_setup_code(&self, code: &str) -> Result<Exchanged, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/device/exchange").json(&json!({ "code": code, "device": DeviceInfo::current() }))).await
    }

    pub async fn login_start(&self) -> Result<LoginStart, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/device/login").json(&json!({ "device": DeviceInfo::current() }))).await
    }

    pub async fn login_poll(&self, device_code: &str) -> Result<LoginPoll, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/device/login/poll").json(&json!({ "device_code": device_code, "device": DeviceInfo::current() }))).await
    }

    /// Gives up this device's token on the server.
    pub async fn device_logout(&self) -> Result<Value, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/device/logout")).await
    }

    pub async fn relay_ticket(&self) -> Result<RelayTicket, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/lscode/relay-ticket")).await
    }

    pub async fn site_start(&self, name: Option<&str>) -> Result<SiteStart, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/sites").json(&json!({ "action": "start", "name": name }))).await
    }

    pub async fn site_finished(&self, name: &str, files: u64, bytes: u64) -> Result<(), ApiError> {
        let _: serde_json::Value = self.send_json(self.request(reqwest::Method::POST, "/v1/sites").json(&json!({ "action": "finished", "name": name, "files": files, "bytes": bytes }))).await?;
        Ok(())
    }

    pub async fn site_delete(&self, name: &str) -> Result<(), ApiError> {
        let _: serde_json::Value = self.send_json(self.request(reqwest::Method::POST, "/v1/sites").json(&json!({ "action": "delete", "name": name }))).await?;
        Ok(())
    }

    pub async fn sites(&self) -> Result<Vec<SiteInfo>, ApiError> {
        #[derive(Deserialize)]
        struct Res {
            data: Vec<SiteInfo>,
        }
        let res: Res = self.send_json(self.request(reqwest::Method::GET, "/v1/sites")).await?;
        Ok(res.data)
    }

    pub async fn search(&self, query: &str) -> Result<Vec<SearchResult>, ApiError> {
        #[derive(Deserialize)]
        struct Res {
            results: Vec<SearchResult>,
        }
        let mut last_err = None;
        for attempt in 0..3u64 {
            match self.send_json::<Res>(self.request(reqwest::Method::POST, "/v1/search").json(&json!({ "query": query }))).await {
                Ok(res) => return Ok(res.results),
                Err(e @ ApiError::Server { status: 429 | 502 | 503 | 504, .. }) if attempt < 2 => {
                    last_err = Some(e);
                    tokio::time::sleep(Duration::from_millis(600 * (attempt + 1))).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| ApiError::Network("search failed".into())))
    }

    /// Starts making a picture or a clip. The server picks the model this account can use.
    pub async fn media_start(&self, body: &Value) -> Result<MediaJob, ApiError> {
        self.send_json(self.request(reqwest::Method::POST, "/v1/media/generations").json(body)).await
    }

    pub async fn media_get(&self, id: &str) -> Result<MediaJob, ApiError> {
        self.send_json(self.request(reqwest::Method::GET, &format!("/v1/media/generations/{id}"))).await
    }

    /// Stops a job that has not finished. A job stopped this way is not charged.
    pub async fn media_cancel(&self, id: &str) -> Result<MediaJob, ApiError> {
        self.send_json(self.request(reqwest::Method::DELETE, &format!("/v1/media/generations/{id}"))).await
    }

    /// Downloads a finished file. Its link carries its own pass, so no sign-in is sent with it.
    pub async fn media_file(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        let res = self.http.get(url).send().await.map_err(|e| ApiError::Network(short_net_error(&e)))?;
        let status = res.status();
        if !status.is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(server_error(status.as_u16(), &text));
        }
        res.bytes().await.map(|b| b.to_vec()).map_err(|e| ApiError::Network(short_net_error(&e)))
    }

    pub async fn fetch_page(&self, url: &str, max_chars: u32) -> Result<WebPage, ApiError> {
        let mut last_err = None;
        for attempt in 0..3u64 {
            match self.send_json::<WebPage>(self.request(reqwest::Method::POST, "/v1/fetch").json(&json!({ "url": url, "max_chars": max_chars }))).await {
                Ok(page) => return Ok(page),
                Err(e @ ApiError::Server { status: 429 | 502 | 503 | 504, .. }) if attempt < 2 => {
                    last_err = Some(e);
                    tokio::time::sleep(Duration::from_millis(600 * (attempt + 1))).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| ApiError::Network("fetch failed".into())))
    }

    pub(crate) fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Runs one model turn, streaming pieces to `events` as they arrive, and returns the whole reply.
    pub async fn chat(&self, req: ChatRequest<'_>, events: &mpsc::UnboundedSender<StreamEvent>, cancel: &CancellationToken) -> Result<Completion, ApiError> {
        // Connected AI subscriptions: API-backed coding plans (e.g. Z.AI GLM Coding Plan) stream
        // natively with full LS Code tools, while CLI-backed subscriptions use one-shot CLI fallback.
        if crate::subscriptions::is_subscription_id(req.model) {
            return crate::subscriptions::chat(&self.http, req, events, cancel).await;
        }
        // Local models run directly on this device for any signed-in account and never send transcripts to LessStrict.
        if crate::local::is_local_id(req.model) {
            if let Some(route) = crate::local::route(req.model) {
                return crate::local::chat(&self.http, &route, &req, events, cancel).await;
            }
            return Err(ApiError::Server { status: 400, code: "local_model_unavailable".to_string(), message: crate::local::gone(req.model) });
        }
        // A model of the user's own goes directly from this computer to its provider using the
        // user's local keychain key — never routed through or uploaded to LessStrict.
        if let Some((route, model)) = crate::providers::route(req.model) {
            return crate::providers::chat(&self.http, &route, &model, &req, events, cancel).await;
        }
        // An id with a colon is one of the user's own models (no LessStrict hosted model has one),
        // EXCEPT `team:<providerId>/<modelId>` which is proxied by LessStrict using the team's shared key.
        if req.model.contains(':') && !is_team_model_id(req.model) {
            return Err(ApiError::Server { status: 400, code: "own_model_unavailable".to_string(), message: crate::providers::gone(req.model) });
        }
        // If this client was created in guest mode (token == None) before the user signed in,
        // pick up the saved LessStrict token transparently instead of sending an unauthenticated
        // request that returns a raw `Missing API key` error.
        let runtime_token = if self.token.is_none() {
            crate::auth::load_token()
        } else {
            None
        };
        if self.token.is_none() && runtime_token.is_none() {
            return Err(ApiError::Server {
                status: 401,
                code: "not_signed_in".to_string(),
                message: "You are not signed in to LessStrict. Click Sign in (or run `lscode login`) to use cloud models, or pick a local, subscription, or BYOK model with /model.".to_string(),
            });
        }
        let body = build_body(&req);
        let mut r = self.request(reqwest::Method::POST, "/v1/chat/completions").header("x-ls-session", req.session).json(&body);
        if let Some(tok) = runtime_token.as_deref() {
            r = r.bearer_auth(tok);
        }
        if let Some(task) = req.task {
            r = r.header("x-ls-task", task);
        }
        // The server answers with headers as soon as it has accepted the request, well before the model
        // writes anything. No answer at all for this long means the connection is dead, and waiting
        // longer only delays the next try.
        let res = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            _ = tokio::time::sleep(Duration::from_secs(150)) => return Err(ApiError::Network("the server did not answer".to_string())),
            r = r.send() => r.map_err(|e| ApiError::Network(short_net_error(&e)))?,
        };
        let status = res.status();
        if !status.is_success() {
            let retry_after = parse_retry_after(res.headers());
            let text = tokio::select! {
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                _ = tokio::time::sleep(Duration::from_secs(15)) => String::new(),
                t = res.text() => t.unwrap_or_default(),
            };
            return Err(server_error(status.as_u16(), &text).with_retry_after(retry_after));
        }

        let mut out = Completion::default();
        let mut stream = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::with_capacity(8192);
        // Set when the server says the answer is finished. A stream that just stops was cut off.
        let mut finished = false;
        let process_line = |raw_line: &str, out: &mut Completion, finished: &mut bool| -> Result<(), ApiError> {
            let line = raw_line.trim();
            let Some(data) = line.strip_prefix("data:") else { return Ok(()) };
            let data = data.trim();
            if data == "[DONE]" {
                *finished = true;
                return Ok(());
            }
            if data.is_empty() {
                return Ok(());
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { return Ok(()) };
            if let Some(err) = v.get("error") {
                let message = err.get("message").and_then(Value::as_str).unwrap_or("The model stopped with an error.").to_string();
                let code = err
                    .get("code")
                    .and_then(|c| c.as_str().map(str::to_string).or_else(|| c.as_i64().map(|n| n.to_string())))
                    .or_else(|| err.get("type").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| "model_error".to_string());
                let low = code.to_ascii_lowercase();
                let status = if low.contains("rate_limit") || low == "429" || low == "model_busy" {
                    429
                } else if low.contains("overload") || low == "529" || low == "503" {
                    529
                } else if low == "payload_too_large" || low == "request_too_large" || low == "413" {
                    413
                } else if low == "context_length_exceeded"
                    || low == "content_filtered"
                    || low == "model_rejected"
                    || low == "invalid_request_error"
                    || low == "400"
                    || low == "422"
                {
                    400
                } else {
                    520
                };
                return Err(ApiError::Server { status, code, message });
            }
            apply_chunk(&v, out, events);
            Ok(())
        };
        let stall_timeout = Duration::from_secs(120);
        let stall_timer = tokio::time::sleep(stall_timeout);
        tokio::pin!(stall_timer);
        loop {
            stall_timer.as_mut().reset(tokio::time::Instant::now() + stall_timeout);
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                _ = &mut stall_timer => return Err(ApiError::Network("the stream stalled with no data for 120s".to_string())),
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| ApiError::Network(short_net_error(&e)))?;
            buf.extend_from_slice(&chunk);
            let mut cursor = 0usize;
            while let Some(rel) = buf[cursor..].iter().position(|b| *b == b'\n') {
                let end = cursor + rel + 1;
                let line = String::from_utf8_lossy(&buf[cursor..end]);
                cursor = end;
                process_line(&line, &mut out, &mut finished)?;
            }
            if cursor > 0 {
                buf.drain(..cursor);
            }
        }
        // Flush any final unterminated SSE line left at EOF (e.g., final chunk or `data: [DONE]` without `\n`).
        if !buf.is_empty() {
            let tail = String::from_utf8_lossy(&buf);
            process_line(&tail, &mut out, &mut finished)?;
        }
        if !finished && out.finish_reason.is_empty() {
            return Err(ApiError::Network("the connection closed before the answer was complete".to_string()));
        }
        if out.finish_reason.is_empty() {
            out.finish_reason = if out.tool_calls.is_empty() { "stop".into() } else { "tool_calls".into() };
        }
        Ok(out)
    }
}

fn apply_chunk(v: &Value, out: &mut Completion, events: &mpsc::UnboundedSender<StreamEvent>) {
    if let Some(choice) = v.get("choices").and_then(|c| c.get(0)) {
        if let Some(delta) = choice.get("delta") {
            if let Some(t) = delta.get("content").and_then(Value::as_str) {
                if !t.is_empty() {
                    out.text.push_str(t);
                    let _ = events.send(StreamEvent::Text(t.to_string()));
                }
            }
            if let Some(t) = delta.get("reasoning_content").and_then(Value::as_str) {
                if !t.is_empty() {
                    let _ = events.send(StreamEvent::Reasoning(t.to_string()));
                }
            }
            if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
                out.reasoning_details.extend(details.iter().cloned());
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for c in calls {
                    let f = c.get("function");
                    let name = f.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let call = ToolCall {
                        id: c.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                        name,
                        arguments: f.and_then(|f| f.get("arguments")).and_then(Value::as_str).unwrap_or("{}").to_string(),
                    };
                    let _ = events.send(StreamEvent::ToolCall(call.clone()));
                    out.tool_calls.push(call);
                }
            }
        }
        if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
            out.finish_reason = f.to_string();
        }
    }
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let d = |k: &str| u.get("prompt_tokens_details").and_then(|d| d.get(k)).and_then(Value::as_u64).unwrap_or(0);
        let inp = n("prompt_tokens").max(n("input_tokens"));
        let out_t = n("completion_tokens").max(n("output_tokens"));
        let cached = d("cached_tokens").max(n("prompt_cache_hit_tokens")).max(n("cache_read_input_tokens"));
        let write = d("cache_write_tokens").max(n("cache_creation_input_tokens"));
        if inp > 0 {
            out.usage.input_tokens = inp;
        }
        if out_t > 0 {
            out.usage.output_tokens = out_t;
        }
        if cached > 0 {
            out.usage.cached_tokens = cached;
        }
        if write > 0 {
            out.usage.cache_write_tokens = write;
        }
    }
    if let Some(m) = v.get("lessstrict").filter(|m| m.is_object()) {
        out.usage.charge_usd = m.get("charge_usd").and_then(Value::as_f64).unwrap_or(0.0);
        out.usage.plan_usage_usd = m.get("plan_usage_usd").and_then(Value::as_f64).unwrap_or(0.0);
        out.usage.billed_via = m.get("billed_via").and_then(Value::as_str).unwrap_or("").to_string();
        out.usage.offer_note = m.get("offer_note").and_then(Value::as_str).unwrap_or("").to_string();
    }
}

fn text_part(text: &str, cache: bool) -> Value {
    if cache { json!({ "type": "text", "text": text, "cache_control": { "type": "ephemeral" } }) } else { json!({ "type": "text", "text": text }) }
}

fn build_body(req: &ChatRequest<'_>) -> Value {
    let mut messages: Vec<Value> = Vec::with_capacity(req.messages.len() + 1);
    // The system prompt and tools never change within a session, so they are the first thing worth caching.
    messages.push(json!({ "role": "system", "content": [text_part(req.system, req.cache)] }));
    let last = req.messages.len().saturating_sub(1);
    // Pin a second cache breakpoint to a quantized 20-message boundary so it stays stable across turns
    // instead of shifting every turn and invalidating the prefix. Step off Assistant messages (which
    // do not carry cache_control) so the breakpoint always attaches to a User/Tool message.
    const ANCHOR_STEP: usize = 20;
    let anchor = (last >= ANCHOR_STEP).then(|| {
        let mut idx = (last / ANCHOR_STEP) * ANCHOR_STEP - 1;
        while idx > 0 && matches!(req.messages[idx], Msg::Assistant { .. }) {
            idx -= 1;
        }
        idx
    });
    for (i, m) in req.messages.iter().enumerate() {
        // Markers on an earlier anchor and the newest message let the next request reuse the prefix.
        let mark = req.cache && (i == last || anchor == Some(i));
        messages.push(match m {
            Msg::Images { content, images } => {
                let mut parts = vec![text_part(content, false)];
                parts.extend(images.iter().map(|url| json!({ "type": "image_url", "image_url": { "url": url } })));
                if mark {
                    if let Some(tail) = parts.last_mut().and_then(Value::as_object_mut) {
                        tail.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
                    }
                }
                json!({ "role": "user", "content": parts })
            }
            Msg::User { content } => {
                if mark && !content.trim().is_empty() {
                    json!({ "role": "user", "content": [text_part(content, true)] })
                } else {
                    json!({ "role": "user", "content": content })
                }
            }
            Msg::Assistant { content, tool_calls, reasoning_details } => {
                let mut o = json!({ "role": "assistant", "content": if content.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(content.clone()) } });
                if !tool_calls.is_empty() {
                    o["tool_calls"] = Value::Array(tool_calls.iter().map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } })).collect());
                }
                // What a provider of the user's own left with the message stays on this computer.
                let details: Vec<Value> = reasoning_details.iter().filter(|d| !crate::providers::is_private(d)).cloned().collect();
                if !details.is_empty() {
                    o["reasoning_details"] = Value::Array(details);
                }
                o
            }
            Msg::Tool { tool_call_id, name, content } => {
                let safe = if content.trim().is_empty() { "(no output)" } else { content.as_str() };
                if mark {
                    json!({ "role": "tool", "tool_call_id": tool_call_id, "name": name, "content": [text_part(safe, true)] })
                } else {
                    json!({ "role": "tool", "tool_call_id": tool_call_id, "name": name, "content": safe })
                }
            }
        });
    }
    let mut body = json!({ "model": req.model, "stream": true, "messages": messages });
    if req.cache && !req.session.is_empty() {
        body["prompt_cache_key"] = Value::String(req.session.to_string());
    }
    if !req.tools.is_empty() {
        let mut tool_list: Vec<Value> = req.tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } })).collect();
        if req.cache {
            if let Some(last_tool) = tool_list.last_mut().and_then(Value::as_object_mut) {
                last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
            }
        }
        body["tools"] = Value::Array(tool_list);
    }
    if let Some(e) = req.effort {
        body["reasoning_effort"] = Value::String(e.to_string());
    }
    if let Some(m) = req.max_tokens {
        body["max_tokens"] = json!(m);
    }
    if let Some(t) = req.temperature {
        // Rounded here so 0.7 is sent as 0.7, not as the nearest 32-bit fraction.
        body["temperature"] = json!((f64::from(t) * 100.0).round() / 100.0);
    }
    body
}

fn server_error(status: u16, body: &str) -> ApiError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let err = v.get("error");
    let message = err
        .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| match status {
            401 => "You are not signed in. Run: lscode login".to_string(),
            413 => "The request was too large for the model server (HTTP 413).".to_string(),
            _ => format!("The server answered with an error ({status})."),
        });
    let mut code = err
        .and_then(|e| {
            e.get("code")
                .and_then(Value::as_str)
                .or_else(|| e.get("type").and_then(Value::as_str))
        })
        .unwrap_or("")
        .to_string();
    if status == 413 && code.is_empty() {
        code = "payload_too_large".to_string();
    }
    ApiError::Server { status, code, message }
}

fn short_net_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the connection timed out".to_string()
    } else if e.is_connect() {
        "no connection (check your internet or proxy)".to_string()
    } else {
        let mut s = e.to_string();
        if let Some(i) = s.find(" for url") {
            s.truncate(i);
        }
        s
    }
}

pub fn into_anyhow(e: ApiError) -> anyhow::Error {
    anyhow!(e.to_string())
}

#[cfg(test)]
mod body_tests {
    use super::*;

    #[test]
    fn temperature_is_sent_only_when_one_is_set() {
        let req = |temperature| ChatRequest { model: "m", system: "s", messages: &[], tools: &[], effort: None, max_tokens: None, temperature, session: "x", task: None, cache: false };
        assert!(build_body(&req(None)).get("temperature").is_none());
        assert_eq!(build_body(&req(Some(0.7)))["temperature"], json!(0.7));
        assert_eq!(build_body(&req(Some(0.0)))["temperature"], json!(0.0));

        // HTTP 413 maps cleanly to payload_too_large (non-retryable, triggers image/payload trim recovery).
        let e413 = server_error(413, "");
        assert_eq!((e413.status(), e413.code()), (413, "payload_too_large"));
        assert!(!e413.retryable());

        // Quantized cache anchor steps back off an Assistant message onto the preceding Tool/User message.
        let mut msgs = Vec::new();
        for n in 0..22 {
            if n == 19 {
                msgs.push(Msg::Assistant { content: "hi".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() });
            } else {
                msgs.push(Msg::User { content: format!("u{n}") });
            }
        }
        let cached = build_body(&ChatRequest { model: "m", system: "s", messages: &msgs, tools: &[], effort: None, max_tokens: None, temperature: None, session: "x", task: None, cache: true });
        // messages[0] is system; req.messages[18] is messages[19]
        assert!(cached["messages"][19]["content"][0].get("cache_control").is_some(), "anchor stepped off assistant[19] to user[18]");
        assert_eq!(ApiError::Network("connection refused".into()).display_for("local:ollama/qwen3:8b"), "Could not reach local model: connection refused");
    }

    #[test]
    fn local_models_access_works_for_every_signed_in_account_and_admin_switch() {
        // Signed-in account with no plan -> allowed
        let no_plan: RemoteConfig = serde_json::from_value(json!({})).unwrap();
        assert!(no_plan.local_models_allowed());

        // Signed-in free tier account -> allowed
        let free_plan: RemoteConfig = serde_json::from_value(json!({
            "account": { "email": "u@example.com", "plan": { "slug": "free", "name": "Free", "is_free": true } }
        }))
        .unwrap();
        assert!(free_plan.local_models_allowed());

        // Paid plan -> allowed
        let pro_plan: RemoteConfig = serde_json::from_value(json!({
            "account": { "email": "u@example.com", "plan": { "slug": "pro", "name": "Pro", "is_free": false } },
            "features": { "local_models": true }
        }))
        .unwrap();
        assert!(pro_plan.local_models_allowed());

        // Remote feature flag explicitly turns local models off -> blocked
        let admin_off: RemoteConfig = serde_json::from_value(json!({
            "account": { "email": "u@example.com", "plan": { "slug": "pro", "name": "Pro", "is_free": false } },
            "features": { "local_models": false }
        }))
        .unwrap();
        assert!(!admin_off.local_models_allowed());
        assert!(admin_off.local_models_reason().contains("switched off"));
    }

    #[test]
    fn team_models_and_remote_config_deserialize_cleanly() {
        assert!(is_team_model_id("team:prov_1/claude-sonnet-4-5"));
        assert!(!is_team_model_id("openai:gpt-5"));
        assert!(!is_team_model_id("ls-coder"));
        // Network error on a team: model should still mention LessStrict (not third-party provider).
        assert!(ApiError::Network("timeout".into()).display_for("team:prov_1/gpt-5").contains("LessStrict"));

        let cfg: RemoteConfig = serde_json::from_value(json!({
            "account": { "email": "dev@acme.io", "plan": { "slug": "pro", "name": "Pro", "is_free": false } },
            "team": {
                "id": "team_1",
                "name": "Acme Eng",
                "slug": "acme-eng",
                "role": "OWNER",
                "owner_email": "dev@acme.io",
                "owner_plan_active": true,
                "can_manage": true,
                "daily_limit_usd": 10.0,
                "today_cost_usd": 2.5,
                "shared_providers": [{ "id": "p1", "slug": "anthropic", "name": "Anthropic", "is_enabled": true }]
            },
            "teams": [{ "id": "team_1", "name": "Acme Eng", "role": "OWNER", "owner_plan_active": true, "member_count": 4, "provider_count": 1 }],
            "can_create_team": true,
            "can_share_team_providers": true,
            "links": { "teams": "https://lessstrict.com/dashboard/teams" }
        }))
        .unwrap();
        assert_eq!(cfg.team.as_ref().unwrap().name, "Acme Eng");
        assert_eq!(cfg.team.as_ref().unwrap().shared_providers.len(), 1);
        assert!(cfg.can_create_team && cfg.can_share_team_providers);
        assert_eq!(cfg.links.teams.as_deref(), Some("https://lessstrict.com/dashboard/teams"));

        let m: ModelInfo = serde_json::from_value(json!({
            "id": "team:p1/claude-sonnet-4-5",
            "name": "Claude Sonnet 4.5",
            "team_name": "Acme Eng",
            "team_provider": "Anthropic",
            "team_provider_id": "p1"
        }))
        .unwrap();
        assert_eq!(m.team_name, "Acme Eng");
        assert_eq!(m.team_provider, "Anthropic");
        assert_eq!(m.team_provider_id, "p1");
    }

    #[test]
    fn wave4_retry_after_parsing_408_retryable_and_empty_cache_control_guard() {
        let mut h_ms = reqwest::header::HeaderMap::new();
        h_ms.insert("retry-after-ms", "2500".parse().unwrap());
        assert_eq!(parse_retry_after(&h_ms), Some(Duration::from_millis(2500)));

        let mut h_sec = reqwest::header::HeaderMap::new();
        h_sec.insert("retry-after", "15".parse().unwrap());
        assert_eq!(parse_retry_after(&h_sec), Some(Duration::from_secs(15)));

        // Clamp absurdly large Retry-After to 120s and sub-second values to 1s.
        let mut h_huge = reqwest::header::HeaderMap::new();
        h_huge.insert("retry-after", "99999".parse().unwrap());
        assert_eq!(parse_retry_after(&h_huge), Some(Duration::from_secs(120)));

        assert!(ApiError::Server { status: 408, code: "timeout".into(), message: "req timeout".into() }.retryable());
        let rl = ApiError::RateLimited {
            status: 429,
            code: "rate_limited".into(),
            message: "slow down".into(),
            retry_after: Duration::from_secs(7),
        };
        assert!(rl.retryable());
        assert_eq!(rl.retry_after(), Some(Duration::from_secs(7)));

        // Empty Msg::Tool normalizes to "(no output)" and blank Msg::User never receives cache_control.
        let msgs = vec![
            Msg::User { content: "hi".into() },
            Msg::Assistant { content: "".into(), tool_calls: vec![ToolCall { id: "t1".into(), name: "shell".into(), arguments: "{}".into() }], reasoning_details: Vec::new() },
            Msg::Tool { tool_call_id: "t1".into(), name: "shell".into(), content: "   ".into() },
            Msg::User { content: "   ".into() },
        ];
        let body = build_body(&ChatRequest {
            model: "m",
            system: "sys",
            messages: &msgs,
            tools: &[],
            effort: None,
            max_tokens: None,
            temperature: None,
            session: "s",
            task: None,
            cache: true,
        });
        let arr = body["messages"].as_array().unwrap();
        // Tool message must have non-empty "(no output)" text.
        let tool_msg = arr.iter().find(|m| m["role"] == "tool").unwrap();
        let tool_txt = match &tool_msg["content"] {
            Value::String(s) => s.as_str(),
            Value::Array(parts) => parts[0]["text"].as_str().unwrap_or(""),
            _ => "",
        };
        assert_eq!(tool_txt, "(no output)");
        // Blank user message must NOT have an empty-text cache_control block (which Anthropic rejects with HTTP 400).
        let last = arr.last().unwrap();
        assert!(!last["content"].is_array(), "blank user message must not receive cache_control array: {last}");
    }
}
