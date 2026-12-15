//! Microsoft Teams two-way channel.
//!
//! - **Inbound**: Receives Microsoft Teams Outgoing Webhook POST events at
//!   `POST /v1/channels/teams/events` (`lscode serve`), verifies the cryptographic
//!   `Authorization: HMAC <base64>` signature against the Teams Security Token stored in the OS
//!   keychain (`teams:hmac_secret`), strips `<at>BotName</at>` tags, enforces LS Code's
//!   `ChannelPolicy` (`check_inbound`), runs an LS Code task, and returns a Teams message reply
//!   (and/or posts follow-ups via the configured Teams Incoming/Workflow Webhook URL).
//! - **Outbound**: Sends proactive messages and Crew/Schedule alerts to a Teams Incoming Webhook
//!   or Power Automate Workflow webhook URL (`teams:webhook_url`).

use std::collections::HashMap;
use std::path::Path;

use base64::Engine as _;
use ring::hmac;
use serde_json::{Value, json};

use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, TeamsConfig, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(25))
        .map_err(|e| e.to_string())
}

pub fn connect(bot_name: &str, hmac_secret: &str, webhook_url: &str, folder: &Path) -> Result<String, String> {
    let name = if bot_name.trim().is_empty() { "LSCode".to_string() } else { bot_name.trim().to_string() };
    let sec = hmac_secret.trim();
    let url = webhook_url.trim();
    if sec.is_empty() && url.is_empty() {
        return Err("Provide a Teams Outgoing Webhook HMAC secret and/or an Incoming Webhook URL.".to_string());
    }
    if !url.is_empty() && !url.starts_with("https://") {
        return Err("Teams Webhook URL must start with https://".to_string());
    }
    if !sec.is_empty() {
        save_secret("teams:hmac_secret", sec)?;
    }
    if !url.is_empty() {
        save_secret("teams:webhook_url", url)?;
    }
    let mut cfg = Config::load();
    let mut policy = cfg
        .teams
        .as_ref()
        .map(|t| t.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.teams = Some(TeamsConfig {
        enabled: true,
        bot_name: name.clone(),
        has_hmac: !sec.is_empty() || load_secret("teams:hmac_secret").is_some(),
        has_webhook: !url.is_empty() || load_secret("teams:webhook_url").is_some(),
        policy,
    });
    cfg.save()?;
    set_runtime(
        "teams",
        ChannelRuntime {
            state: "connected".to_string(),
            detail: format!("Teams @{name} ready (/v1/channels/teams/events)"),
            linked_as: Some(name.clone()),
            ..Default::default()
        },
    );
    Ok(name)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.teams.take().is_some();
    delete_secret("teams:hmac_secret");
    delete_secret("teams:webhook_url");
    cfg.save()?;
    set_runtime("teams", ChannelRuntime::off());
    Ok(had)
}

/// Computes Microsoft Teams Outgoing Webhook `HMAC <base64>` header value.
#[cfg(test)]
pub fn compute_teams_hmac(secret: &str, body: &[u8]) -> String {
    let key_bytes = base64::engine::general_purpose::STANDARD
        .decode(secret.trim())
        .unwrap_or_else(|_| secret.trim().as_bytes().to_vec());
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key_bytes);
    let tag = hmac::sign(&key, body);
    format!("HMAC {}", base64::engine::general_purpose::STANDARD.encode(tag.as_ref()))
}

/// Verifies Microsoft Teams `Authorization: HMAC <base64>` header in constant time.
pub fn verify_teams_hmac(secret: &str, auth_header: &str, body: &[u8]) -> bool {
    let Some(b64) = auth_header
        .trim()
        .strip_prefix("HMAC ")
        .or_else(|| auth_header.trim().strip_prefix("hmac "))
    else {
        return false;
    };
    let Ok(sig_bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
        return false;
    };
    let key_bytes = base64::engine::general_purpose::STANDARD
        .decode(secret.trim())
        .unwrap_or_else(|_| secret.trim().as_bytes().to_vec());
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key_bytes);
    hmac::verify(&key, body, &sig_bytes).is_ok()
}

/// Strips Teams `<at>BotName</at>` HTML mention wrappers cleanly.
pub fn strip_teams_mentions(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<at>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("</at>") {
            rest = &after[end + 5..];
        } else {
            rest = after;
            break;
        }
    }
    out.push_str(rest);
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

/// Sends a message to the configured Microsoft Teams Incoming Webhook (or an explicit `https://` target URL).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let url = if target.trim().starts_with("https://") {
        target.trim().to_string()
    } else {
        tokio::task::spawn_blocking(|| load_secret("teams:webhook_url"))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| "Microsoft Teams outbound webhook URL is not configured.".to_string())?
    };
    let http = client()?;
    let payload = json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": [{
                    "type": "TextBlock",
                    "text": crate::tools::clip(text, 3800),
                    "wrap": true
                }]
            }
        }],
        "text": crate::tools::clip(text, 3800)
    });
    let res = http
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Could not reach Microsoft Teams webhook: {e}"))?;
    let ok = res.status().is_success();
    record_log("teams", "out", target, "Teams", text, ok);
    if !ok {
        return Err(format!("Microsoft Teams webhook returned HTTP {}.", res.status().as_u16()));
    }
    Ok(())
}

/// Handles an inbound Microsoft Teams Outgoing Webhook HTTP request from `lscode serve`.
/// Returns `(http_status, teams_json_response)`.
pub async fn handle_inbound_webhook(
    headers: &HashMap<String, String>,
    body: &[u8],
    sessions: Option<Sessions>,
) -> (u16, Value) {
    let cfg = Config::load();
    let Some(tcfg) = cfg.teams.filter(|t| t.enabled) else {
        return (404, json!({ "type": "message", "text": "Microsoft Teams channel is not enabled in LS Code." }));
    };
    let Some(secret) = load_secret("teams:hmac_secret") else {
        return (500, json!({ "type": "message", "text": "Teams HMAC signing secret is not configured." }));
    };
    let auth = headers.get("authorization").map(String::as_str).unwrap_or("");
    if !verify_teams_hmac(&secret, auth, body) {
        return (401, json!({ "type": "message", "text": "Invalid Microsoft Teams HMAC signature." }));
    }
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (400, json!({ "type": "message", "text": "Invalid Teams JSON payload." })),
    };
    let sender_id = payload
        .pointer("/from/id")
        .and_then(Value::as_str)
        .unwrap_or("teams-user")
        .to_string();
    let sender_name = payload
        .pointer("/from/name")
        .and_then(Value::as_str)
        .unwrap_or("Teams user")
        .to_string();
    let conv_id = payload
        .pointer("/conversation/id")
        .and_then(Value::as_str)
        .unwrap_or(&sender_id)
        .to_string();
    let conv_type = payload
        .pointer("/conversation/conversationType")
        .and_then(Value::as_str)
        .unwrap_or("channel");
    let is_group = conv_type != "personal";
    let raw_text = payload.get("text").and_then(Value::as_str).unwrap_or("");
    let clean = strip_teams_mentions(raw_text);
    // Outgoing webhooks in Teams are ALWAYS triggered by an explicit @mention of the bot.
    let mentioned = true;
    let decision = check_inbound(
        "teams",
        &tcfg.policy,
        is_group,
        false,
        mentioned,
        &sender_id,
        &sender_name,
        is_group.then_some(conv_id.as_str()),
        &conv_id,
        &clean,
        false,
        false,
    );
    match decision {
        InboundDecision::Allow { stripped_text } => {
            record_log("teams", "in", &sender_id, &sender_name, &stripped_text, true);
            if let Some(sess) = sessions {
                let folder = Path::new(if tcfg.policy.folder.is_empty() { "." } else { &tcfg.policy.folder }).to_path_buf();
                let mode = tcfg.policy.parsed_permission_mode();
                let slot = format!("teams_{}", conv_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(20).collect::<String>());
                let prompt = stripped_text.clone();
                let has_out = tcfg.has_webhook;
                tokio::spawn(async move {
                    let answer = crate::schedule::run_headless_task(&sess, &folder, mode, &slot, &prompt).await;
                    if has_out {
                        let _ = send_to("default", &answer).await;
                    }
                });
            }
            (
                200,
                json!({
                    "type": "message",
                    "text": format!("LS Code accepted your task: \"{}\"", crate::tools::clip(&stripped_text, 160))
                }),
            )
        }
        InboundDecision::PairRequired { code, .. } => {
            record_log("teams", "blocked", &sender_id, &sender_name, &format!("Pairing required ({code})"), false);
            (
                200,
                json!({
                    "type": "message",
                    "text": format!("Approval required before chatting with LS Code. Pairing code: `{code}` — approve in LS Code → Channels → Microsoft Teams.")
                }),
            )
        }
        InboundDecision::Drop(reason) => (
            200,
            json!({ "type": "message", "text": format!("Ignored ({reason}).") }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_hmac_verification_and_mention_stripping_work() {
        let token = base64::engine::general_purpose::STANDARD.encode(b"super-secret-teams-key-32-bytes!");
        let body = br#"{"text":"<at>LSCode</at> run cargo check","from":{"id":"u1","name":"Ali"}}"#;
        let hdr = compute_teams_hmac(&token, body);
        assert!(verify_teams_hmac(&token, &hdr, body));
        assert!(!verify_teams_hmac(&token, "HMAC invalid==", body));
        assert_eq!(strip_teams_mentions("<at>LSCode</at>  fix tests &amp; lint"), "fix tests & lint");
    }
}
