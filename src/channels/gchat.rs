//! Google Chat two-way Space / App Webhook channel.
//!
//! - **Inbound**: Receives Google Chat App HTTP webhook events at
//!   `POST /v1/channels/gchat/events` (`lscode serve`), validates the configured verification token
//!   (via `Authorization: Bearer <token>` or payload `token` field in constant time), handles
//!   `ADDED_TO_SPACE` and `MESSAGE` events, enforces LS Code's `ChannelPolicy`, and dispatches
//!   tasks to LS Code while replying directly and/or via the Space's Incoming Webhook URL.
//! - **Outbound**: Sends proactive messages and Crew/Schedule alerts to a Google Chat Space
//!   Incoming Webhook URL (`gchat:webhook_url`).

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use super::{
    ChannelPolicy, ChannelRuntime, Config, GChatConfig, InboundDecision, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(25))
        .map_err(|e| e.to_string())
}

pub fn connect(space_name: &str, verify_token: &str, webhook_url: &str, folder: &Path) -> Result<String, String> {
    let label = if space_name.trim().is_empty() { "Google Chat".to_string() } else { space_name.trim().to_string() };
    let tok = verify_token.trim();
    let url = webhook_url.trim();
    if tok.is_empty() && url.is_empty() {
        return Err("Provide a Google Chat verification token and/or Space Incoming Webhook URL.".to_string());
    }
    if !url.is_empty() && !url.starts_with("https://") {
        return Err("Google Chat Webhook URL must start with https://".to_string());
    }
    if !tok.is_empty() {
        save_secret("gchat:verify_token", tok)?;
    }
    if !url.is_empty() {
        save_secret("gchat:webhook_url", url)?;
    }
    let mut cfg = Config::load();
    let mut policy = cfg
        .gchat
        .as_ref()
        .map(|g| g.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.gchat = Some(GChatConfig {
        enabled: true,
        space_name: label.clone(),
        has_token: !tok.is_empty() || load_secret("gchat:verify_token").is_some(),
        has_webhook: !url.is_empty() || load_secret("gchat:webhook_url").is_some(),
        policy,
    });
    cfg.save()?;
    set_runtime(
        "gchat",
        ChannelRuntime {
            state: "connected".to_string(),
            detail: format!("Google Chat ({label}) ready (/v1/channels/gchat/events)"),
            linked_as: Some(label.clone()),
            ..Default::default()
        },
    );
    Ok(label)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.gchat.take().is_some();
    delete_secret("gchat:verify_token");
    delete_secret("gchat:webhook_url");
    cfg.save()?;
    set_runtime("gchat", ChannelRuntime::off());
    Ok(had)
}

fn ct_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    ab.len() == bb.len() && ab.iter().zip(bb.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn verify_token(expected: &str, headers: &HashMap<String, String>, payload: &Value) -> bool {
    if expected.is_empty() {
        return false;
    }
    if let Some(bearer) = headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
    {
        if ct_eq(bearer.trim(), expected) {
            return true;
        }
    }
    if let Some(body_tok) = payload.get("token").and_then(Value::as_str) {
        if ct_eq(body_tok.trim(), expected) {
            return true;
        }
    }
    false
}

/// Sends a message to the configured Google Chat Space Incoming Webhook (or an explicit `https://` URL).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let url = if target.trim().starts_with("https://") {
        target.trim().to_string()
    } else {
        tokio::task::spawn_blocking(|| load_secret("gchat:webhook_url"))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| "Google Chat Space webhook URL is not configured.".to_string())?
    };
    let http = client()?;
    let res = http
        .post(&url)
        .json(&json!({ "text": crate::tools::clip(text, 3900) }))
        .send()
        .await
        .map_err(|e| format!("Could not reach Google Chat webhook: {e}"))?;
    let ok = res.status().is_success();
    record_log("gchat", "out", target, "Google Chat", text, ok);
    if !ok {
        return Err(format!("Google Chat webhook returned HTTP {}.", res.status().as_u16()));
    }
    Ok(())
}

/// Handles an inbound Google Chat App event POST at `/v1/channels/gchat/events`.
pub async fn handle_inbound_webhook(
    headers: &HashMap<String, String>,
    body: &[u8],
    sessions: Option<Sessions>,
) -> (u16, Value) {
    let cfg = Config::load();
    let Some(gcfg) = cfg.gchat.filter(|g| g.enabled) else {
        return (404, json!({ "text": "Google Chat channel is not enabled in LS Code." }));
    };
    let payload: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (400, json!({ "text": "Invalid Google Chat JSON payload." })),
    };
    let Some(expected) = load_secret("gchat:verify_token") else {
        return (500, json!({ "text": "Google Chat verification token is not configured." }));
    };
    if !verify_token(&expected, headers, &payload) {
        return (401, json!({ "text": "Invalid Google Chat verification token." }));
    }

    let ev_type = payload.get("type").and_then(Value::as_str).unwrap_or("MESSAGE");
    if ev_type == "ADDED_TO_SPACE" {
        return (200, json!({ "text": "LS Code connected to this Google Chat space. Mention me with a coding task!" }));
    }
    if ev_type != "MESSAGE" {
        return (200, json!({}));
    }

    let sender_id = payload
        .pointer("/message/sender/name")
        .or_else(|| payload.pointer("/user/name"))
        .and_then(Value::as_str)
        .unwrap_or("gchat-user")
        .to_string();
    let sender_name = payload
        .pointer("/message/sender/displayName")
        .or_else(|| payload.pointer("/user/displayName"))
        .and_then(Value::as_str)
        .unwrap_or("Google Chat user")
        .to_string();
    let space_id = payload
        .pointer("/space/name")
        .and_then(Value::as_str)
        .unwrap_or(&sender_id)
        .to_string();
    let is_group = payload.pointer("/space/type").and_then(Value::as_str).unwrap_or("DM") != "DM";
    let text = payload
        .pointer("/message/argumentText")
        .or_else(|| payload.pointer("/message/text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let decision = check_inbound(
        "gchat",
        &gcfg.policy,
        is_group,
        false,
        true,
        &sender_id,
        &sender_name,
        is_group.then_some(space_id.as_str()),
        &space_id,
        &text,
        false,
        false,
    );
    match decision {
        InboundDecision::Allow { stripped_text } => {
            record_log("gchat", "in", &sender_id, &sender_name, &stripped_text, true);
            if let Some(sess) = sessions {
                let folder = Path::new(if gcfg.policy.folder.is_empty() { "." } else { &gcfg.policy.folder }).to_path_buf();
                let mode = gcfg.policy.parsed_permission_mode();
                let slot = format!("gchat_{}", space_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(20).collect::<String>());
                let prompt = stripped_text.clone();
                let has_out = gcfg.has_webhook;
                tokio::spawn(async move {
                    let answer = crate::schedule::run_headless_task(&sess, &folder, mode, &slot, &prompt).await;
                    if has_out {
                        let _ = send_to("default", &answer).await;
                    }
                });
            }
            (200, json!({ "text": format!("LS Code accepted: \"{}\"", crate::tools::clip(&stripped_text, 160)) }))
        }
        InboundDecision::PairRequired { code, .. } => {
            record_log("gchat", "blocked", &sender_id, &sender_name, &format!("Pairing required ({code})"), false);
            (200, json!({ "text": format!("Approval required. Pairing code: `{code}` — approve in LS Code → Channels → Google Chat.") }))
        }
        InboundDecision::Drop(reason) => (200, json!({ "text": format!("Ignored ({reason}).") })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gchat_token_verification_handles_bearer_and_body_token() {
        let mut hdrs = HashMap::new();
        hdrs.insert("authorization".into(), "Bearer secret-gchat-tok".into());
        assert!(verify_token("secret-gchat-tok", &hdrs, &json!({})));
        assert!(!verify_token("secret-gchat-tok", &HashMap::new(), &json!({ "token": "wrong" })));
        assert!(verify_token("secret-gchat-tok", &HashMap::new(), &json!({ "token": "secret-gchat-tok" })));
    }
}
