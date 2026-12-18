//! Webhook-Triggered Automated Workflows for LS Code.
//!
//! Workflows live in `~/.lscode/workflows.json` and store their HMAC signing secrets securely in
//! the OS keychain (with isolated test-home fallback during tests).
//!
//! External services (GitHub, Stripe, Sentry, CI/CD, or custom apps) POST JSON payloads to
//! `POST /v1/webhooks/<slug>` on `lscode serve`. LS Code verifies the cryptographic HMAC-SHA256
//! signature in constant time using `ring::hmac`, deduplicates retried delivery IDs, enforces
//! per-workflow cooldowns, renders `{{payload.*}}` prompt templates with secret redaction, and
//! executes an autonomous LS Code session in the configured project folder.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::daemon::Sessions;
use crate::schedule::{ChainAction, DeliveryTarget, When};
use crate::settings::{PermissionMode, home_dir};

const MAX_WORKFLOWS: usize = 50;
const MAX_RUN_HISTORY: usize = 20;
const MAX_SEEN_DELIVERIES: usize = 512;
const MAX_CHAIN_DEPTH: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionOp {
    Eq,
    Ne,
    Contains,
    NotContains,
    Regex,
    Exists,
    Gt,
    Lt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub path: String,
    pub op: ConditionOp,
    #[serde(default)]
    pub value: Option<String>,
}

fn default_retry_backoff() -> u64 {
    30
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebhookSource {
    Github,
    Stripe,
    Sentry,
    Custom,
}

impl WebhookSource {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "github" | "gh" => Self::Github,
            "stripe" => Self::Stripe,
            "sentry" => Self::Sentry,
            _ => Self::Custom,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Stripe => "stripe",
            Self::Sentry => "sentry",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunRecord {
    pub at: u64,
    pub event: String,
    pub delivery_id: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workflow {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub source: WebhookSource,
    /// Allowed event names (e.g. `["push", "pull_request.opened"]`). Empty means all events.
    #[serde(default)]
    pub events: Vec<String>,
    pub folder: String,
    pub prompt_template: String,
    pub mode: PermissionMode,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub cooldown_secs: u64,
    #[serde(default = "default_true")]
    pub notify: bool,
    #[serde(default)]
    pub schedule: Option<When>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub output_conditions: Vec<Condition>,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default = "default_retry_backoff")]
    pub retry_backoff_secs: u64,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub deliver_to: Vec<DeliveryTarget>,
    #[serde(default)]
    pub on_success: Option<ChainAction>,
    #[serde(default)]
    pub on_failure: Option<ChainAction>,
    #[serde(default)]
    pub last_scheduled_at: Option<u64>,
    pub created: u64,
    #[serde(default)]
    pub run_count: u64,
    #[serde(default)]
    pub last_run: Option<u64>,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_result: Option<String>,
    #[serde(default)]
    pub recent_runs: Vec<WorkflowRunRecord>,
}

fn default_true() -> bool {
    true
}

static WORKFLOW_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static SEEN_DELIVERIES: LazyLock<Mutex<VecDeque<String>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

/// How many runs of one workflow may be under way or waiting their turn. More are turned away.
const MAX_OPEN_RUNS: usize = 20;
/// One at a time per workflow: the runs of a workflow share its folder and its saved conversation.
static RUN_GATES: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
static OPEN_RUNS: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);
/// When each workflow last took a delivery, for the pause between runs.
static LAST_TAKEN: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);

/// A run that has been taken on and is not over. Counted from the moment it is taken.
struct OpenRun(String);

impl OpenRun {
    fn begin(id: &str) -> Self {
        *OPEN_RUNS.lock().unwrap().entry(id.to_string()).or_insert(0) += 1;
        Self(id.to_string())
    }
}

impl Drop for OpenRun {
    fn drop(&mut self) {
        let mut open = OPEN_RUNS.lock().unwrap();
        if let Some(n) = open.get_mut(&self.0) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.0);
            }
        }
    }
}

fn open_runs(id: &str) -> usize {
    OPEN_RUNS.lock().unwrap().get(id).copied().unwrap_or(0)
}

fn run_gate(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    RUN_GATES.lock().unwrap().entry(id.to_string()).or_default().clone()
}

/// What marks a signed request as the same request sent again.
///
/// The delivery id cannot: it is a header, not part of what is signed, and whoever sends a
/// captured request a second time can give it a new one. The signature can: it is made from the
/// body, which must be the same for the signature to hold. A sender that signs with a time (Stripe,
/// or `X-LSCode-Timestamp`) is covered too. A sender that signs only the body and may rightly send
/// the same body twice (a custom one without a time) is left alone.
fn replay_mark(source: WebhookSource, headers: &HashMap<String, String>) -> Option<String> {
    let signature = match source {
        WebhookSource::Github => headers.get("x-hub-signature-256"),
        WebhookSource::Sentry => headers.get("sentry-hook-signature"),
        WebhookSource::Stripe => headers.get("stripe-signature"),
        WebhookSource::Custom => headers.get("x-lscode-timestamp").and_then(|_| headers.get("x-lscode-signature-256").or_else(|| headers.get("x-hub-signature-256"))),
    }?;
    Some(format!("sig:{}", &crate::update::sha256_hex(signature.trim().as_bytes())[..24]))
}

fn path() -> PathBuf {
    home_dir().join("workflows.json")
}

fn fallback_secrets_path() -> PathBuf {
    home_dir().join(".workflow-secrets.json")
}

pub fn load() -> Vec<Workflow> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn any_enabled() -> bool {
    load().iter().any(|w| w.enabled)
}

fn save(list: &[Workflow]) -> Result<(), String> {
    let dir = home_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not prepare home dir: {e}"))?;
    let body = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    let dest = path();
    let tmp = dest.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, &body).map_err(|e| format!("Could not write workflows: {e}"))?;
    if std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(&dest, &body).map_err(|e| format!("Could not save workflows: {e}"))?;
    }
    Ok(())
}

fn valid_slug(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.len() < 2 || s.len() > 64 || !s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_')) {
        return Err("Workflow slug must be 2-64 characters of lowercase letters, digits, hyphens, or underscores.".to_string());
    }
    Ok(s)
}

fn keyring_entry(id: &str) -> Option<keyring::Entry> {
    #[cfg(test)]
    let home = format!("@test:{}", home_dir().display());
    #[cfg(not(test))]
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new("lscode", &format!("workflow:{id}{home}")).ok()
}

fn use_file_secret_store() -> bool {
    #[cfg(test)]
    {
        crate::settings::TEST_HOME.with(|h| h.borrow().is_some())
    }
    #[cfg(not(test))]
    {
        false
    }
}

pub fn save_secret(id: &str, secret: &str) -> Result<(), String> {
    if !use_file_secret_store() {
        if let Some(entry) = keyring_entry(id) {
            if entry.set_password(secret).is_ok() {
                return Ok(());
            }
        }
    }
    let p = fallback_secrets_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut map: HashMap<String, String> = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    map.insert(id.to_string(), secret.to_string());
    let body = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
    std::fs::write(&p, body).map_err(|e| format!("Could not store workflow secret: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn load_secret(id: &str, slug: &str) -> Option<String> {
    let env_key = format!("LSCODE_WORKFLOW_SECRET_{}", slug.to_ascii_uppercase().replace('-', "_"));
    if let Ok(v) = std::env::var(&env_key) {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    if !use_file_secret_store() {
        if let Some(entry) = keyring_entry(id) {
            if let Ok(pw) = entry.get_password() {
                if !pw.is_empty() {
                    return Some(pw);
                }
            }
        }
    }
    let map: HashMap<String, String> = std::fs::read_to_string(fallback_secrets_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    map.get(id).cloned().filter(|s| !s.is_empty())
}

fn delete_secret(id: &str) {
    if !use_file_secret_store() {
        if let Some(entry) = keyring_entry(id) {
            let _ = entry.delete_credential();
        }
    }
    let p = fallback_secrets_path();
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(mut map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            if map.remove(id).is_some() {
                let _ = std::fs::write(&p, serde_json::to_string_pretty(&map).unwrap_or_default());
            }
        }
    }
}

pub fn generate_secret() -> String {
    format!("whsec_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

pub struct NewWorkflow {
    pub slug: String,
    pub name: String,
    pub source: WebhookSource,
    pub events: Vec<String>,
    pub folder: PathBuf,
    pub prompt_template: String,
    pub mode: PermissionMode,
    pub cooldown_secs: u64,
    pub notify: bool,
    pub secret: Option<String>,
    pub schedule: Option<When>,
    pub timezone: Option<String>,
    pub conditions: Vec<Condition>,
    pub output_conditions: Vec<Condition>,
    pub max_retries: u32,
    pub retry_backoff_secs: u64,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub deliver_to: Vec<DeliveryTarget>,
    pub on_success: Option<ChainAction>,
    pub on_failure: Option<ChainAction>,
}

impl Default for NewWorkflow {
    fn default() -> Self {
        Self {
            slug: String::new(),
            name: String::new(),
            source: WebhookSource::Custom,
            events: Vec::new(),
            folder: PathBuf::from("."),
            prompt_template: String::new(),
            mode: PermissionMode::AutoEdit,
            cooldown_secs: 0,
            notify: true,
            secret: None,
            schedule: None,
            timezone: None,
            conditions: Vec::new(),
            output_conditions: Vec::new(),
            max_retries: 0,
            retry_backoff_secs: 30,
            model: None,
            effort: None,
            deliver_to: Vec::new(),
            on_success: None,
            on_failure: None,
        }
    }
}

/// Adds a new webhook/scheduled workflow and persists its signing secret securely.
/// Returns `(workflow, signing_secret)` so the caller can show the secret once on creation.
pub fn add(input: NewWorkflow) -> Result<(Workflow, String), String> {
    let slug = valid_slug(&input.slug)?;
    let prompt_template = input.prompt_template.trim().to_string();
    if prompt_template.is_empty() {
        return Err("Prompt template must not be empty.".to_string());
    }
    if let Some(When::Cron { ref expr, .. }) = input.schedule {
        crate::schedule::parse_cron_expr(expr)?;
    }
    let name = if input.name.trim().is_empty() { slug.clone() } else { input.name.trim().to_string() };
    let secret = input
        .secret
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(generate_secret);

    let _guard = WORKFLOW_LOCK.lock().unwrap();
    let mut list = load();
    if list.len() >= MAX_WORKFLOWS {
        return Err(format!("Maximum of {MAX_WORKFLOWS} workflows reached. Remove an unused one first."));
    }
    if list.iter().any(|w| w.slug.eq_ignore_ascii_case(&slug)) {
        return Err(format!("A workflow with slug \"{slug}\" already exists."));
    }
    let wf = Workflow {
        id: format!("wf_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        slug,
        name,
        source: input.source,
        events: input.events.into_iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect(),
        folder: input.folder.display().to_string(),
        prompt_template,
        mode: input.mode,
        enabled: true,
        cooldown_secs: input.cooldown_secs,
        notify: input.notify,
        schedule: input.schedule,
        timezone: input.timezone.filter(|s| !s.trim().is_empty()),
        conditions: input.conditions,
        output_conditions: input.output_conditions,
        max_retries: input.max_retries.min(5),
        retry_backoff_secs: if input.retry_backoff_secs == 0 { default_retry_backoff() } else { input.retry_backoff_secs.clamp(5, 3600) },
        model: input.model.filter(|s| !s.trim().is_empty()),
        effort: input.effort.filter(|s| !s.trim().is_empty()),
        deliver_to: input.deliver_to,
        on_success: input.on_success,
        on_failure: input.on_failure,
        last_scheduled_at: None,
        created: crate::history::now(),
        run_count: 0,
        last_run: None,
        last_status: None,
        last_result: None,
        recent_runs: Vec::new(),
    };
    save_secret(&wf.id, &secret)?;
    list.push(wf.clone());
    save(&list)?;
    Ok((wf, secret))
}

pub fn remove(id_or_slug: &str) -> Result<Workflow, String> {
    let q = id_or_slug.trim();
    let _guard = WORKFLOW_LOCK.lock().unwrap();
    let mut list = load();
    let Some(pos) = list.iter().position(|w| w.id == q || w.slug.eq_ignore_ascii_case(q)) else {
        return Err(format!("No workflow matching \"{q}\" was found."));
    };
    let removed = list.remove(pos);
    save(&list)?;
    delete_secret(&removed.id);
    Ok(removed)
}

pub fn set_enabled(id_or_slug: &str, enabled: bool) -> Result<Workflow, String> {
    let q = id_or_slug.trim();
    let _guard = WORKFLOW_LOCK.lock().unwrap();
    let mut list = load();
    let Some(wf) = list.iter_mut().find(|w| w.id == q || w.slug.eq_ignore_ascii_case(q)) else {
        return Err(format!("No workflow matching \"{q}\" was found."));
    };
    wf.enabled = enabled;
    let out = wf.clone();
    save(&list)?;
    Ok(out)
}

pub fn rotate_secret(id_or_slug: &str, custom: Option<&str>) -> Result<(Workflow, String), String> {
    let q = id_or_slug.trim();
    let list = load();
    let Some(wf) = list.into_iter().find(|w| w.id == q || w.slug.eq_ignore_ascii_case(q)) else {
        return Err(format!("No workflow matching \"{q}\" was found."));
    };
    let next = custom.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(generate_secret);
    save_secret(&wf.id, &next)?;
    Ok((wf, next))
}

fn record_run(id: &str, rec: WorkflowRunRecord) {
    let _guard = WORKFLOW_LOCK.lock().unwrap();
    let mut list = load();
    if let Some(wf) = list.iter_mut().find(|w| w.id == id) {
        wf.run_count = wf.run_count.saturating_add(1);
        wf.last_run = Some(rec.at);
        wf.last_status = Some(rec.status.clone());
        wf.last_result = Some(rec.summary.clone());
        wf.recent_runs.insert(0, rec);
        wf.recent_runs.truncate(MAX_RUN_HISTORY);
        let _ = save(&list);
    }
}

pub fn find_by_slug(slug: &str) -> Option<Workflow> {
    let s = slug.trim();
    load().into_iter().find(|w| w.slug.eq_ignore_ascii_case(s))
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let h = hex.trim();
    if h.len() % 2 != 0 || h.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(h.len() / 2);
    for pair in h.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(s, 16).ok()?);
    }
    Some(out)
}

#[cfg(test)]
pub fn sign_hmac_sha256_hex(secret: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, body);
    let mut hex = String::with_capacity(tag.as_ref().len() * 2);
    for b in tag.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn verify_hmac_hex(secret: &str, payload: &[u8], expected_hex: &str) -> bool {
    let Some(sig_bytes) = decode_hex(expected_hex) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, payload, &sig_bytes).is_ok()
}

/// Cryptographically verifies an inbound webhook request for `source` using `ring::hmac::HMAC_SHA256`
/// (constant-time signature verification). `headers` keys must be lowercased.
pub fn verify_signature(source: WebhookSource, secret: &str, headers: &HashMap<String, String>, body: &[u8]) -> Result<(), String> {
    if secret.is_empty() {
        return Err("Workflow signing secret is missing.".to_string());
    }
    match source {
        WebhookSource::Github => {
            let sig = headers
                .get("x-hub-signature-256")
                .ok_or_else(|| "Missing X-Hub-Signature-256 header.".to_string())?;
            let hex = sig.strip_prefix("sha256=").unwrap_or(sig);
            if verify_hmac_hex(secret, body, hex) {
                Ok(())
            } else {
                Err("Invalid GitHub HMAC-SHA256 signature.".to_string())
            }
        }
        WebhookSource::Stripe => {
            let hdr = headers
                .get("stripe-signature")
                .ok_or_else(|| "Missing Stripe-Signature header.".to_string())?;
            let mut ts: Option<&str> = None;
            let mut v1s: Vec<&str> = Vec::new();
            for part in hdr.split(',') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    match k.trim() {
                        "t" => ts = Some(v.trim()),
                        "v1" => v1s.push(v.trim()),
                        _ => {}
                    }
                }
            }
            let Some(t) = ts else {
                return Err("Stripe-Signature header missing timestamp `t`.".to_string());
            };
            if let Ok(t_num) = t.parse::<u64>() {
                let now = crate::history::now();
                if now.abs_diff(t_num) > 300 {
                    return Err("Stripe webhook timestamp is outside the 5-minute replay window.".to_string());
                }
            }
            let mut signed_payload = Vec::with_capacity(t.len() + 1 + body.len());
            signed_payload.extend_from_slice(t.as_bytes());
            signed_payload.push(b'.');
            signed_payload.extend_from_slice(body);
            if v1s.iter().any(|sig| verify_hmac_hex(secret, &signed_payload, sig)) {
                Ok(())
            } else {
                Err("Invalid Stripe-Signature v1 digest.".to_string())
            }
        }
        WebhookSource::Sentry => {
            let sig = headers
                .get("sentry-hook-signature")
                .ok_or_else(|| "Missing Sentry-Hook-Signature header.".to_string())?;
            if verify_hmac_hex(secret, body, sig.trim()) {
                Ok(())
            } else {
                Err("Invalid Sentry-Hook-Signature digest.".to_string())
            }
        }
        WebhookSource::Custom => {
            if let Some(sig) = headers.get("x-lscode-signature-256").or_else(|| headers.get("x-hub-signature-256")) {
                let hex = sig.strip_prefix("sha256=").unwrap_or(sig);
                // A sender that gives the time it signed at (X-LSCode-Timestamp, seconds since
                // 1970) signs "<time>.<body>". The request is then good for five minutes and for
                // one use, so one that was overheard cannot be sent again later.
                if let Some(at) = headers.get("x-lscode-timestamp").map(|t| t.trim()) {
                    let Ok(when) = at.parse::<u64>() else {
                        return Err("X-LSCode-Timestamp must be the time in seconds since 1970.".to_string());
                    };
                    if crate::history::now().abs_diff(when) > 300 {
                        return Err("X-LSCode-Timestamp is more than five minutes from now.".to_string());
                    }
                    let mut signed = Vec::with_capacity(at.len() + 1 + body.len());
                    signed.extend_from_slice(at.as_bytes());
                    signed.push(b'.');
                    signed.extend_from_slice(body);
                    if verify_hmac_hex(secret, &signed, hex) {
                        return Ok(());
                    }
                    return Err("Invalid X-LSCode-Signature-256 signature. With X-LSCode-Timestamp, sign \"<timestamp>.<body>\".".to_string());
                }
                if verify_hmac_hex(secret, body, hex) {
                    return Ok(());
                }
                return Err("Invalid X-LSCode-Signature-256 signature.".to_string());
            }
            if let Some(raw) = headers.get("x-webhook-secret") {
                let a = raw.trim().as_bytes();
                let b = secret.as_bytes();
                if a.len() == b.len() && a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0 {
                    return Ok(());
                }
                return Err("Invalid X-Webhook-Secret value.".to_string());
            }
            Err("Missing X-LSCode-Signature-256 or X-Webhook-Secret header.".to_string())
        }
    }
}

pub fn extract_event_name(source: WebhookSource, headers: &HashMap<String, String>, payload: &Value) -> String {
    match source {
        WebhookSource::Github => {
            let base = headers.get("x-github-event").map(String::as_str).unwrap_or("event");
            if let Some(act) = payload.get("action").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                format!("{base}.{act}")
            } else {
                base.to_string()
            }
        }
        WebhookSource::Stripe => payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("event")
            .to_string(),
        WebhookSource::Sentry => {
            let base = headers.get("sentry-hook-resource").map(String::as_str).unwrap_or("event");
            if let Some(act) = payload.get("action").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                format!("{base}.{act}")
            } else {
                base.to_string()
            }
        }
        WebhookSource::Custom => headers
            .get("x-lscode-event")
            .or_else(|| headers.get("x-event"))
            .cloned()
            .or_else(|| payload.get("event").or_else(|| payload.get("type")).and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| "webhook".to_string()),
    }
}

pub fn extract_delivery_id(headers: &HashMap<String, String>) -> Option<String> {
    for k in ["x-github-delivery", "x-lscode-delivery", "x-delivery-id", "request-id", "idempotency-key"] {
        if let Some(v) = headers.get(k).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return Some(v.to_string());
        }
    }
    None
}

fn event_matches(filters: &[String], event: &str) -> bool {
    if filters.is_empty() {
        return true;
    }
    let ev = event.to_ascii_lowercase();
    filters.iter().any(|f| {
        let pat = f.trim().to_ascii_lowercase();
        if pat == "*" || pat == ev {
            return true;
        }
        if let Some(prefix) = pat.strip_suffix(".*") {
            return ev == prefix || ev.starts_with(&format!("{prefix}."));
        }
        // Also match base event (e.g. filter `"pull_request"` matches `"pull_request.opened"`).
        ev.starts_with(&format!("{pat}."))
    })
}

fn deliveries_path() -> PathBuf {
    home_dir().join("workflow-deliveries.json")
}

fn check_and_record_delivery(slug: &str, delivery_id: &str) -> bool {
    let key = format!("{slug}:{delivery_id}");
    let p = deliveries_path();
    let mut seen = SEEN_DELIVERIES.lock().unwrap();
    // Hydrate persisted ring on first check (or when home_dir switched in tests).
    let disk: Vec<String> = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if disk.iter().any(|k| k == &key) || seen.iter().any(|k| k == &key) {
        return false; // duplicate!
    }
    if seen.is_empty() && !disk.is_empty() {
        for k in disk {
            seen.push_back(k);
        }
    }
    seen.push_back(key);
    while seen.len() > MAX_SEEN_DELIVERIES {
        seen.pop_front();
    }
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let vec_out: Vec<&String> = seen.iter().collect();
    if let Ok(body) = serde_json::to_string(&vec_out) {
        let tmp = p.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp, &body).is_ok() {
            if std::fs::rename(&tmp, &p).is_err() {
                let _ = std::fs::remove_file(&tmp);
                let _ = std::fs::write(&p, &body);
            }
        }
    }
    true
}

/// Evaluates declarative JSON-path conditions against `root` (payload or output JSON).
/// Returns `Ok(())` when every condition passes, or `Err(reason)` naming the first failed condition.
pub fn eval_conditions(conditions: &[Condition], root: &Value) -> Result<(), String> {
    for c in conditions {
        let clean_path = c.path.trim().strip_prefix("payload.").unwrap_or(c.path.trim());
        let actual = json_path_value(root, clean_path);
        let expected = c.value.as_deref().unwrap_or("");
        let passed = match c.op {
            ConditionOp::Exists => actual.as_deref().is_some_and(|s| !s.is_empty()),
            ConditionOp::Eq => actual.as_deref() == Some(expected),
            ConditionOp::Ne => actual.as_deref() != Some(expected),
            ConditionOp::Contains => actual.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains(&expected.to_ascii_lowercase())),
            ConditionOp::NotContains => actual.as_deref().map(|s| !s.to_ascii_lowercase().contains(&expected.to_ascii_lowercase())).unwrap_or(true),
            ConditionOp::Regex => {
                actual.as_deref().is_some_and(|s| regex::Regex::new(expected).map(|re| re.is_match(s)).unwrap_or(false))
            }
            ConditionOp::Gt => {
                let a = actual.as_deref().and_then(|s| s.parse::<f64>().ok());
                let b = expected.parse::<f64>().ok();
                matches!((a, b), (Some(av), Some(bv)) if av > bv)
            }
            ConditionOp::Lt => {
                let a = actual.as_deref().and_then(|s| s.parse::<f64>().ok());
                let b = expected.parse::<f64>().ok();
                matches!((a, b), (Some(av), Some(bv)) if av < bv)
            }
        };
        if !passed {
            return Err(format!(
                "Condition `{}` {:?} {:?} did not match (got {:?}).",
                c.path,
                c.op,
                c.value.as_deref().unwrap_or(""),
                actual.as_deref().unwrap_or("<missing>")
            ));
        }
    }
    Ok(())
}

fn json_path_value<'a>(root: &'a Value, dot_path: &str) -> Option<String> {
    let mut cur = root;
    for seg in dot_path.split('.') {
        if seg.is_empty() {
            continue;
        }
        if let Ok(idx) = seg.parse::<usize>() {
            cur = cur.get(idx)?;
        } else {
            cur = cur.get(seg)?;
        }
    }
    Some(match cur {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

/// Renders `{{event}}`, `{{source}}`, `{{delivery_id}}`, `{{workflow}}`, `{{payload_json}}`, and
/// arbitrary `{{payload.a.b.c}}` placeholders safely (redacting any accidental secrets in payload).
pub fn render_template(template: &str, workflow_name: &str, source: WebhookSource, event: &str, delivery_id: &str, payload: &Value) -> String {
    let mut out = String::with_capacity(template.len() + 256);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let token = after[..close].trim();
        let replacement = match token {
            "event" => event.to_string(),
            "source" => source.label().to_string(),
            "delivery_id" => delivery_id.to_string(),
            "workflow" => workflow_name.to_string(),
            "payload_json" => {
                let raw = serde_json::to_string_pretty(payload).unwrap_or_else(|_| "{}".to_string());
                crate::tools::clip(&raw, 6_000)
            }
            p if p.starts_with("payload.") => json_path_value(payload, &p["payload.".len()..]).unwrap_or_default(),
            _ => format!("{{{{{token}}}}}"),
        };
        out.push_str(&crate::secrets::redact(&replacement).0);
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct DispatchOutcome {
    pub accepted: bool,
    pub status_code: u16,
    pub message: String,
    pub event: String,
    pub delivery_id: String,
    pub prompt_preview: String,
}

/// Verifies and dispatches an inbound webhook delivery for `slug`.
/// When `sessions` is `Some`, spawns an asynchronous headless LS Code workflow run immediately.
/// When `dry_run` is true (or `sessions` is `None`), validates auth/filter/template without launching a session.
pub fn handle_webhook_delivery(
    slug: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
    sessions: Option<Sessions>,
    dry_run: bool,
) -> DispatchOutcome {
    let Some(wf) = find_by_slug(slug) else {
        return DispatchOutcome {
            accepted: false,
            status_code: 404,
            message: format!("Unknown workflow \"{slug}\"."),
            event: String::new(),
            delivery_id: String::new(),
            prompt_preview: String::new(),
        };
    };
    if !wf.enabled {
        return DispatchOutcome {
            accepted: false,
            status_code: 403,
            message: format!("Workflow \"{}\" is disabled.", wf.slug),
            event: String::new(),
            delivery_id: String::new(),
            prompt_preview: String::new(),
        };
    }
    let Some(secret) = load_secret(&wf.id, &wf.slug) else {
        return DispatchOutcome {
            accepted: false,
            status_code: 500,
            message: "Workflow signing secret is not configured.".to_string(),
            event: String::new(),
            delivery_id: String::new(),
            prompt_preview: String::new(),
        };
    };
    if let Err(why) = verify_signature(wf.source, &secret, headers, body) {
        return DispatchOutcome {
            accepted: false,
            status_code: 401,
            message: why,
            event: String::new(),
            delivery_id: String::new(),
            prompt_preview: String::new(),
        };
    }
    let payload: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(body) }));
    let event = extract_event_name(wf.source, headers, &payload);
    let delivery_id = extract_delivery_id(headers).unwrap_or_else(|| format!("dlv_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));

    if !event_matches(&wf.events, &event) {
        return DispatchOutcome {
            accepted: false,
            status_code: 202,
            message: format!("Ignored event \"{event}\" (not in workflow event filter)."),
            event,
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    if let Err(why) = eval_conditions(&wf.conditions, &payload) {
        return DispatchOutcome {
            accepted: false,
            status_code: 202,
            message: format!("Skipped by condition: {why}"),
            event,
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    if !dry_run && !check_and_record_delivery(&wf.slug, &delivery_id) {
        return DispatchOutcome {
            accepted: false,
            status_code: 202,
            message: format!("Duplicate delivery \"{delivery_id}\" ignored."),
            event,
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    if !dry_run
        && let Some(mark) = replay_mark(wf.source, headers)
        && !check_and_record_delivery(&wf.slug, &mark)
    {
        return DispatchOutcome {
            accepted: false,
            status_code: 202,
            message: format!("Delivery \"{delivery_id}\" ignored: the same signed request was received before."),
            event,
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    let now = crate::history::now();
    // The pause counts from when a delivery was last taken, not from when a run last ended:
    // `last_run` is written at the end of a run, so ten deliveries in one second all found no
    // run yet and all started.
    let taken = LAST_TAKEN.lock().unwrap().get(&wf.id).copied();
    if !dry_run && wf.cooldown_secs > 0 {
        if let Some(last) = wf.last_run.max(taken) {
            if now.saturating_sub(last) < wf.cooldown_secs {
                let left = wf.cooldown_secs - now.saturating_sub(last);
                return DispatchOutcome {
                    accepted: false,
                    status_code: 202,
                    message: format!("Skipped due to cooldown ({left}s remaining)."),
                    event,
                    delivery_id,
                    prompt_preview: String::new(),
                };
            }
        }
    }

    if !dry_run && sessions.is_some() && open_runs(&wf.id) >= MAX_OPEN_RUNS {
        return DispatchOutcome {
            accepted: false,
            status_code: 429,
            message: format!("Workflow \"{}\" is busy: {MAX_OPEN_RUNS} runs of it are under way or waiting. Send this again later.", wf.name),
            event,
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    let prompt = render_template(&wf.prompt_template, &wf.name, wf.source, &event, &delivery_id, &payload);
    let preview = crate::tools::clip(&prompt, 300);
    if !dry_run {
        LAST_TAKEN.lock().unwrap().insert(wf.id.clone(), now);
        spawn_workflow_execution(wf.clone(), event.clone(), delivery_id.clone(), prompt, sessions, 0);
    }
    DispatchOutcome {
        accepted: true,
        status_code: 202,
        message: format!("Workflow \"{}\" triggered for event \"{event}\".", wf.name),
        event,
        delivery_id,
        prompt_preview: preview,
    }
}

fn spawn_workflow_execution(
    wf: Workflow,
    event: String,
    delivery_id: String,
    prompt: String,
    sessions: Option<Sessions>,
    depth: u8,
) {
    let preview = crate::tools::clip(&prompt, 300);
    let Some(sess) = sessions else {
        record_run(
            &wf.id,
            WorkflowRunRecord {
                at: crate::history::now(),
                event,
                delivery_id,
                status: "queued".to_string(),
                summary: preview,
            },
        );
        return;
    };
    let open = OpenRun::begin(&wf.id);
    tokio::spawn(async move {
        // One run of a workflow at a time, in the order they came. Two deliveries a moment apart
        // used to start two runs at once in the same folder, both writing the same saved
        // conversation and each other's files.
        let _open = open;
        let gate = run_gate(&wf.id);
        let _turn = gate.lock().await;
        let folder = PathBuf::from(&wf.folder);
        let slot = format!("wf_{}", wf.id);
        let max_attempts = wf.max_retries.min(5) + 1;
        let mut final_out = crate::schedule::HeadlessRunOutcome {
            ok: false,
            status: "failed".to_string(),
            answer: String::new(),
            errors: Vec::new(),
            duration_ms: 0,
        };
        for attempt in 1..=max_attempts {
            final_out = crate::schedule::run_headless_task_detailed(
                &sess,
                &folder,
                wf.mode,
                wf.model.as_deref(),
                wf.effort.as_deref(),
                &slot,
                &prompt,
            )
            .await;
            if final_out.ok || attempt >= max_attempts || !crate::schedule::worth_another_try(&final_out.status) {
                break;
            }
            let wait = wf.retry_backoff_secs.max(5).saturating_mul(1u64 << (attempt - 1).min(4)).min(900);
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        let mut ok = final_out.ok;
        if ok && !wf.output_conditions.is_empty() {
            let out_doc = json!({
                "answer": final_out.answer,
                "status": final_out.status,
                "ok": final_out.ok,
                "errors": final_out.errors,
            });
            if eval_conditions(&wf.output_conditions, &out_doc).is_err() {
                ok = false;
            }
        }
        record_run(
            &wf.id,
            WorkflowRunRecord {
                at: crate::history::now(),
                event: event.clone(),
                delivery_id,
                status: if ok { "ok".to_string() } else { "error".to_string() },
                summary: crate::tools::clip(&final_out.answer, 400),
            },
        );
        if wf.notify || !wf.deliver_to.is_empty() {
            let text = format!(
                "Workflow \"{}\" ({} · {}):\n{}",
                wf.name,
                wf.source.label(),
                event,
                crate::tools::clip(&final_out.answer, 800)
            );
            crate::channels::deliver_targets(&wf.deliver_to, ok, "workflow", &text).await;
        }
        let chain = if ok { wf.on_success.as_ref() } else { wf.on_failure.as_ref() };
        if let Some(act) = chain {
            execute_chain_action(act, &wf.name, ok, &final_out.answer, Some(sess), depth + 1).await;
        }
    });
}

/// Manually triggers a workflow by ID or slug (optionally in `dry_run` mode) — used by the
/// Developer API, CLI, Desktop GUI, TUI, and workflow chaining.
pub fn trigger_manual(
    id_or_slug: &str,
    event: &str,
    payload: &Value,
    dry_run: bool,
    sessions: Option<Sessions>,
) -> DispatchOutcome {
    trigger_manual_depth(id_or_slug, event, payload, dry_run, sessions, 0)
}

fn trigger_manual_depth(
    id_or_slug: &str,
    event: &str,
    payload: &Value,
    dry_run: bool,
    sessions: Option<Sessions>,
    depth: u8,
) -> DispatchOutcome {
    let q = id_or_slug.trim();
    let list = load();
    let Some(wf) = list.into_iter().find(|w| w.id == q || w.slug.eq_ignore_ascii_case(q)) else {
        return DispatchOutcome {
            accepted: false,
            status_code: 404,
            message: format!("Unknown workflow \"{q}\"."),
            event: event.to_string(),
            delivery_id: String::new(),
            prompt_preview: String::new(),
        };
    };
    let ev = if event.trim().is_empty() { "manual" } else { event.trim() };
    let delivery_id = format!("man_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    if let Err(why) = eval_conditions(&wf.conditions, payload) {
        return DispatchOutcome {
            accepted: false,
            status_code: 202,
            message: format!("Skipped by condition: {why}"),
            event: ev.to_string(),
            delivery_id,
            prompt_preview: String::new(),
        };
    }
    let prompt = render_template(&wf.prompt_template, &wf.name, wf.source, ev, &delivery_id, payload);
    let preview = crate::tools::clip(&prompt, 300);
    if !dry_run {
        spawn_workflow_execution(wf.clone(), ev.to_string(), delivery_id.clone(), prompt, sessions, depth);
    }
    DispatchOutcome {
        accepted: true,
        status_code: 202,
        message: if dry_run {
            format!("Dry-run passed for workflow \"{}\" (event \"{ev}\").", wf.name)
        } else {
            format!("Workflow \"{}\" triggered manually (event \"{ev}\").", wf.name)
        },
        event: ev.to_string(),
        delivery_id,
        prompt_preview: preview,
    }
}

/// Executes an `on_success` / `on_failure` chain action: triggers another workflow (with cycle
/// depth limit) and/or files a new work item directly onto a Crew's board and wakes the scheduler.
pub async fn execute_chain_action(
    action: &ChainAction,
    origin_label: &str,
    ok: bool,
    summary: &str,
    sessions: Option<Sessions>,
    depth: u8,
) {
    if depth >= MAX_CHAIN_DEPTH {
        return;
    }
    if let Some(ref target_wf) = action.trigger_workflow.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let payload = json!({
            "origin": origin_label,
            "ok": ok,
            "status": if ok { "ok" } else { "error" },
            "summary": crate::tools::clip(summary, 2_000),
        });
        let _ = trigger_manual_depth(target_wf, if ok { "chain.success" } else { "chain.failure" }, &payload, false, sessions, depth);
    }
    if let Some(ref crew_ref) = action.crew_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(store) = crate::crew::find(crew_ref) {
            let cid = store.crew.id.clone();
            let now = crate::history::now();
            let raw_title = action
                .title_template
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Automation handoff");
            let title = raw_title
                .replace("{{origin}}", origin_label)
                .replace("{{status}}", if ok { "ok" } else { "error" });
            let key = format!("auto-{}-{now}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
            let mut fields = BTreeMap::new();
            fields.insert("origin".to_string(), origin_label.to_string());
            fields.insert("status".to_string(), if ok { "ok".to_string() } else { "error".to_string() });
            let stage = action.crew_stage.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let note = crate::tools::clip(summary.trim(), 580);
            if crate::crew::change(&cid, |st| st.add("", &title, &key, fields, &note, stage, now)).is_ok() {
                crate::crew::wake_scheduler();
            }
        }
    }
}

/// Polls enabled workflows that have a cron/periodic `schedule` inside the background daemon.
pub async fn run_scheduled(sessions: Sessions) {
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let now = crate::history::now();
        let list = load();
        for wf in list {
            if !wf.enabled {
                continue;
            }
            let Some(ref sched) = wf.schedule else { continue };
            if !crate::schedule::when_due(sched, wf.created, wf.last_scheduled_at, wf.timezone.as_deref(), now) {
                continue;
            }
            let Some(_at_work) = crate::daemon::begin_work() else { continue };
            // Mark scheduled firing immediately to prevent duplicate triggers on the next tick.
            {
                let _g = WORKFLOW_LOCK.lock().unwrap();
                let mut cur = load();
                if let Some(w) = cur.iter_mut().find(|x| x.id == wf.id) {
                    w.last_scheduled_at = Some(now);
                    let _ = save(&cur);
                }
            }
            let payload = json!({ "scheduled_at": now, "workflow": wf.slug });
            let delivery_id = format!("cron_{now}");
            let prompt = render_template(&wf.prompt_template, &wf.name, wf.source, "schedule", &delivery_id, &payload);
            spawn_workflow_execution(wf, "schedule".to_string(), delivery_id, prompt, Some(sessions.clone()), 0);
        }
    }
}

pub fn view(_cwd: &Path) -> Value {
    let now = crate::history::now();
    let list = load();
    json!({
        "workflows": list.iter().map(|w| {
            let next_runs: Vec<String> = w.schedule.as_ref().map(|s| {
                let off = crate::schedule::resolve_tz_offset(w.timezone.as_deref());
                crate::schedule::next_fire_times(s, now, w.timezone.as_deref(), 3)
                    .into_iter()
                    .filter_map(|ts| {
                        use chrono::TimeZone;
                        off.timestamp_opt(ts as i64, 0).single().map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                    })
                    .collect()
            }).unwrap_or_default();
            json!({
                "id": w.id,
                "slug": w.slug,
                "name": w.name,
                "source": w.source.label(),
                "events": w.events,
                "folder": w.folder,
                "prompt_template": w.prompt_template,
                "mode": w.mode.label(),
                "enabled": w.enabled,
                "cooldown_secs": w.cooldown_secs,
                "notify": w.notify,
                "schedule": w.schedule,
                "schedule_label": w.schedule.as_ref().map(crate::schedule::describe_when),
                "timezone": w.timezone,
                "next_runs": next_runs,
                "conditions": w.conditions,
                "output_conditions": w.output_conditions,
                "max_retries": w.max_retries,
                "retry_backoff_secs": w.retry_backoff_secs,
                "model": w.model,
                "effort": w.effort,
                "deliver_to": w.deliver_to,
                "on_success": w.on_success,
                "on_failure": w.on_failure,
                "run_count": w.run_count,
                "last_run": w.last_run,
                "last_status": w.last_status,
                "last_result": w.last_result,
                "recent_runs": w.recent_runs,
                "endpoint": format!("/v1/webhooks/{}", w.slug),
            })
        }).collect::<Vec<_>>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HomeGuard;
    impl Drop for HomeGuard {
        fn drop(&mut self) {
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        }
    }

    #[test]
    fn a_signed_request_sent_again_is_ignored_and_a_busy_workflow_turns_more_away() {
        let root = std::env::temp_dir().join(format!("lscode-wf-replay-{}", uuid::Uuid::new_v4().simple()));
        let (home, proj) = (root.join("home"), root.join("proj"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;
        let make = |slug: &str, source| add(NewWorkflow { slug: slug.into(), name: slug.into(), source, folder: proj.clone(), prompt_template: "Do {{event}}".into(), mode: PermissionMode::Plan, ..Default::default() }).unwrap();

        // GitHub signs the body, not the delivery id. A captured request sent again under a new id
        // used to run the workflow again.
        let (_, secret) = make("gh", WebhookSource::Github);
        let body = br#"{"action":"opened","number":7}"#;
        let headers = |delivery: &str, body: &[u8]| HashMap::from([("x-hub-signature-256".to_string(), format!("sha256={}", sign_hmac_sha256_hex(&secret, body))), ("x-github-event".to_string(), "pull_request".to_string()), ("x-github-delivery".to_string(), delivery.to_string())]);
        assert!(handle_webhook_delivery("gh", &headers("d-1", body), body, None, false).accepted);
        let again = handle_webhook_delivery("gh", &headers("d-2-made-up", body), body, None, false);
        assert!(!again.accepted && again.message.contains("same signed request"), "{again:?}");
        // Another event is another body and goes through.
        let other = br#"{"action":"opened","number":8}"#;
        assert!(handle_webhook_delivery("gh", &headers("d-3", other), other, None, false).accepted);

        // A custom sender may give the time it signed at. The request is then good once, for five minutes.
        let (_, secret) = make("mine", WebhookSource::Custom);
        let body = br#"{"event":"deploy"}"#;
        let now = crate::history::now();
        let timed = |at: u64, signed: &str| HashMap::from([("x-lscode-timestamp".to_string(), at.to_string()), ("x-lscode-signature-256".to_string(), sign_hmac_sha256_hex(&secret, signed.as_bytes()))]);
        let text = std::str::from_utf8(body).unwrap();
        let good = timed(now, &format!("{now}.{text}"));
        assert!(handle_webhook_delivery("mine", &good, body, None, false).accepted);
        let again = handle_webhook_delivery("mine", &good, body, None, false);
        assert!(!again.accepted && again.message.contains("same signed request"), "{again:?}");
        let old = now - 3600;
        assert_eq!(handle_webhook_delivery("mine", &timed(old, &format!("{old}.{text}")), body, None, false).status_code, 401, "an old request is refused");
        assert_eq!(handle_webhook_delivery("mine", &timed(now, text), body, None, false).status_code, 401, "the time must be part of what is signed");
        // Without a time it is as it was: the same body may come as often as its sender sends it.
        let plain = HashMap::from([("x-lscode-signature-256".to_string(), sign_hmac_sha256_hex(&secret, body))]);
        assert!(handle_webhook_delivery("mine", &plain, body, None, false).accepted);
        assert!(handle_webhook_delivery("mine", &plain, body, None, false).accepted);

        // Runs of one workflow are counted from the moment they are taken, and past the limit a
        // delivery is turned away with "busy" instead of piling up.
        let (wf, secret) = make("busy", WebhookSource::Custom);
        let held: Vec<OpenRun> = (0..MAX_OPEN_RUNS).map(|_| OpenRun::begin(&wf.id)).collect();
        assert_eq!(open_runs(&wf.id), MAX_OPEN_RUNS);
        let signed = HashMap::from([("x-lscode-signature-256".to_string(), sign_hmac_sha256_hex(&secret, body))]);
        let full = handle_webhook_delivery("busy", &signed, body, Some(Default::default()), false);
        assert_eq!(full.status_code, 429, "{full:?}");
        drop(held);
        assert_eq!(open_runs(&wf.id), 0);
        // The gate of a workflow is one gate: a second run waits for the first.
        let gate = run_gate(&wf.id);
        let first = gate.try_lock().unwrap();
        assert!(run_gate(&wf.id).try_lock().is_err());
        drop(first);
        assert!(run_gate(&wf.id).try_lock().is_ok());
        assert!(run_gate("another").try_lock().is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn webhook_hmac_verification_dedup_event_filter_and_template_rendering() {
        let root = std::env::temp_dir().join(format!("lscode-wf-test-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        let (wf, secret) = add(NewWorkflow {
            slug: "pr-review".into(),
            name: "PR Auto Reviewer".into(),
            source: WebhookSource::Github,
            events: vec!["pull_request.opened".into()],
            folder: proj.clone(),
            prompt_template: "Review PR #{{payload.number}} ({{payload.pull_request.title}}) on {{event}} [{{delivery_id}}]".into(),
            mode: PermissionMode::Plan,
            cooldown_secs: 0,
            notify: false,
            secret: None,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(wf.slug, "pr-review");

        let body = br#"{"action":"opened","number":42,"pull_request":{"title":"Fix race condition"}}"#;
        let good_sig = format!("sha256={}", sign_hmac_sha256_hex(&secret, body));

        // 1. Tampered signature is rejected with 401.
        let mut bad_hdrs = HashMap::new();
        bad_hdrs.insert("x-hub-signature-256".into(), "sha256=deadbeef".into());
        bad_hdrs.insert("x-github-event".into(), "pull_request".into());
        let r_bad = handle_webhook_delivery("pr-review", &bad_hdrs, body, None, false);
        assert_eq!(r_bad.status_code, 401);
        assert!(!r_bad.accepted);

        // 2. Valid signature + matching event triggers and renders template cleanly.
        let mut ok_hdrs = HashMap::new();
        ok_hdrs.insert("x-hub-signature-256".into(), good_sig.clone());
        ok_hdrs.insert("x-github-event".into(), "pull_request".into());
        ok_hdrs.insert("x-github-delivery".into(), "deliv-100".into());
        let r_ok = handle_webhook_delivery("pr-review", &ok_hdrs, body, None, false);
        assert_eq!(r_ok.status_code, 202);
        assert!(r_ok.accepted);
        assert!(r_ok.prompt_preview.contains("Review PR #42 (Fix race condition) on pull_request.opened [deliv-100]"), "{}", r_ok.prompt_preview);

        // 3. Duplicate delivery ID is ignored cleanly.
        let r_dup = handle_webhook_delivery("pr-review", &ok_hdrs, body, None, false);
        assert!(!r_dup.accepted && r_dup.message.contains("Duplicate"), "{:?}", r_dup);

        // 4. Unmatched event is ignored cleanly.
        let mut other_hdrs = HashMap::new();
        other_hdrs.insert("x-hub-signature-256".into(), good_sig);
        other_hdrs.insert("x-github-event".into(), "issues".into());
        other_hdrs.insert("x-github-delivery".into(), "deliv-101".into());
        let r_ign = handle_webhook_delivery("pr-review", &other_hdrs, body, None, false);
        assert!(!r_ign.accepted && r_ign.message.contains("Ignored event"), "{:?}", r_ign);

        // 5. Stripe timestamped HMAC verification works cleanly too.
        let now = crate::history::now();
        let stripe_body = br#"{"type":"invoice.payment_failed","id":"evt_1"}"#;
        let signed_payload = format!("{now}.{}", std::str::from_utf8(stripe_body).unwrap());
        let stripe_sig = sign_hmac_sha256_hex("whsec_stripe_demo", signed_payload.as_bytes());
        let mut sh = HashMap::new();
        sh.insert("stripe-signature".into(), format!("t={now},v1={stripe_sig}"));
        assert!(verify_signature(WebhookSource::Stripe, "whsec_stripe_demo", &sh, stripe_body).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn wave6_conditions_persistent_dedup_and_crew_board_handoff() {
        let root = std::env::temp_dir().join(format!("lscode-wf-w6-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let proj = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let _guard = HomeGuard;

        // 1. Declarative payload conditions (`eq`, `contains`, `regex`, `gt`, `exists`).
        let payload = json!({ "branch": "main", "severity": 9, "title": "Auth regression #404" });
        assert!(eval_conditions(&[
            Condition { path: "payload.branch".into(), op: ConditionOp::Eq, value: Some("main".into()) },
            Condition { path: "severity".into(), op: ConditionOp::Gt, value: Some("5".into()) },
            Condition { path: "title".into(), op: ConditionOp::Regex, value: Some("#\\d+".into()) },
            Condition { path: "title".into(), op: ConditionOp::Exists, value: None },
        ], &payload).is_ok());
        assert!(eval_conditions(&[
            Condition { path: "branch".into(), op: ConditionOp::Eq, value: Some("staging".into()) },
        ], &payload).is_err());

        // 2. Persistent delivery dedup writes `workflow-deliveries.json` to disk.
        assert!(check_and_record_delivery("demo-wf", "persisted-id-1"));
        assert!(home.join("workflow-deliveries.json").is_file());
        assert!(!check_and_record_delivery("demo-wf", "persisted-id-1"));

        // 3. ChainAction Crew board handoff files a real item directly onto a Crew's board.
        let spec: crate::crew::Spec = serde_json::from_value(json!({
            "name": "Triage Crew",
            "mission": "Triage alerts",
            "stages": [{ "name": "inbox", "about": "New alerts" }, { "name": "done", "about": "Resolved" }],
            "robots": [{ "name": "Triager", "takes": "inbox", "gives": ["done"], "job": "Triage incoming CI alerts and summarize root cause.", "writes": false }]
        })).unwrap();
        let store = crate::crew::create(&spec, &proj).unwrap();
        let chain = ChainAction {
            trigger_workflow: None,
            crew_id: Some(store.crew.id.clone()),
            crew_stage: Some("inbox".into()),
            title_template: Some("Alert from {{origin}} ({{status}})".into()),
        };
        execute_chain_action(&chain, "CI Monitor", false, "Build #77 failed on main", None, 0).await;
        let reloaded = crate::crew::load(&store.crew.id).unwrap();
        assert_eq!(reloaded.items.len(), 1);
        assert_eq!(reloaded.items[0].title, "Alert from CI Monitor (error)");
        assert_eq!(reloaded.items[0].stage, "inbox");

        let _ = std::fs::remove_dir_all(&root);
    }
}
