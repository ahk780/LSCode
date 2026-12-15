//! Zulip Real-Time Two-Way Channel via `/api/v1/register` + `/api/v1/events` Long-Polling + `/api/v1/messages`.
//!
//! - Authenticates using Zulip Bot Email + API Key (HTTP Basic Auth, key stored in OS keychain `zulip:api_key`)
//! - Supports both Private/Direct Messages (`email@org.com`) AND Stream/Topic threads (`stream|topic` or `stream#topic`)
//! - Enforces LS Code's `ChannelPolicy` (`check_inbound`, pairing, allowlists, mentions)
//! - Routes every conversation cleanly through the shared multi-peer `PeerBridge`

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Notify as TokioNotify;

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, ZulipConfig, check_inbound,
    delete_secret, is_dm_owner, load_secret, record_log, save_secret, set_runtime, strip_mention_ci,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const ZULIP_CHUNK: usize = 3800;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(90))
        .map_err(|e| e.to_string())
}

fn clean_site(raw: &str) -> Result<String, String> {
    let s = raw.trim().trim_end_matches('/');
    if !s.starts_with("https://") && !s.starts_with("http://") {
        return Err("Zulip site URL must start with https:// (e.g. https://org.zulipchat.com).".to_string());
    }
    Ok(s.to_string())
}

pub async fn connect(site_url: &str, bot_email: &str, api_key: &str, folder: &Path) -> Result<String, String> {
    let site = clean_site(site_url)?;
    let email = bot_email.trim().to_string();
    let key = api_key.trim().to_string();
    if !email.contains('@') || key.len() < 12 {
        return Err("Provide a valid Zulip bot email address and API key.".to_string());
    }
    let http = client()?;
    let res = http
        .get(format!("{site}/api/v1/users/me"))
        .basic_auth(&email, Some(&key))
        .send()
        .await
        .map_err(|_| format!("Could not reach Zulip at {site}"))?;
    if !res.status().is_success() {
        return Err(format!("Zulip rejected those credentials (HTTP {}).", res.status().as_u16()));
    }
    let me: Value = res.json().await.map_err(|_| "Could not read Zulip response.".to_string())?;
    let full_name = me.get("full_name").and_then(Value::as_str).unwrap_or("LS Code Bot").to_string();
    let user_id = me.get("user_id").and_then(Value::as_i64).unwrap_or(0);
    save_secret("zulip:api_key", &key)?;

    let mut cfg = Config::load();
    let mut policy = cfg
        .zulip
        .as_ref()
        .map(|z| z.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.zulip = Some(ZulipConfig {
        enabled: true,
        site_url: site,
        bot_email: email,
        bot_name: full_name.clone(),
        user_id,
        policy,
    });
    cfg.save()?;
    Ok(full_name)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.zulip.take().is_some();
    delete_secret("zulip:api_key");
    cfg.save()?;
    set_runtime("zulip", ChannelRuntime::off());
    Ok(had)
}

/// Parses a Zulip target string into `(msg_type, to, optional_topic)`:
/// - `stream|topic` or `stream#topic` -> `("stream", stream, Some(topic))`
/// - `alice@org.com` -> `("private", email, None)`
pub fn parse_zulip_target(target: &str) -> (&'static str, String, Option<String>) {
    let t = target.trim().trim_start_matches('#');
    if let Some((stream, topic)) = t.split_once('|').or_else(|| t.split_once('#')) {
        let s = stream.trim().to_string();
        let tp = topic.trim().to_string();
        return ("stream", s, Some(if tp.is_empty() { "LS Code".to_string() } else { tp }));
    }
    if t.contains('@') {
        ("private", t.to_string(), None)
    } else {
        ("stream", t.to_string(), Some("LS Code".to_string()))
    }
}

fn url_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode_component(k), url_encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_zulip(http: &reqwest::Client, zcfg: &ZulipConfig, api_key: &str, peer: &str, text: &str) -> Result<(), String> {
    let (msg_type, to, topic) = parse_zulip_target(peer);
    for part in chunks(text, ZULIP_CHUNK) {
        let mut pairs: Vec<(&str, &str)> = vec![
            ("type", msg_type),
            ("to", to.as_str()),
            ("content", part.as_str()),
        ];
        if let Some(ref tp) = topic {
            pairs.push(("topic", tp.as_str()));
        }
        let body = form_encode(&pairs);
        let res = http
            .post(format!("{}/api/v1/messages", zcfg.site_url))
            .basic_auth(&zcfg.bot_email, Some(api_key))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|_| "Could not reach Zulip server.".to_string())?;
        if !res.status().is_success() {
            return Err(format!("Zulip message post failed (HTTP {}).", res.status().as_u16()));
        }
    }
    Ok(())
}

pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let cfg = Config::load();
    let zcfg = cfg.zulip.ok_or_else(|| "Zulip is not connected.".to_string())?;
    let api_key = tokio::task::spawn_blocking(|| load_secret("zulip:api_key"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Zulip API key missing from keychain.".to_string())?;
    let http = client()?;
    let res = post_zulip(&http, &zcfg, &api_key, target, text).await;
    record_log("zulip", "out", target, target, text, res.is_ok());
    res
}

pub async fn run(sessions: Sessions, wake: Arc<TokioNotify>) {
    let mut bridge = PeerBridge::for_channel("zulip");
    let mut backoff = 3u64;
    loop {
        let cfg = Config::load();
        let Some(zcfg) = cfg.zulip.filter(|z| z.enabled) else {
            set_runtime("zulip", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        let Some(api_key) = tokio::task::spawn_blocking(|| load_secret("zulip:api_key")).await.ok().flatten() else {
            set_runtime("zulip", ChannelRuntime { state: "error".into(), detail: "Zulip API key missing from keychain.".into(), ..Default::default() });
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
            }
            continue;
        };
        let Ok(http) = client() else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };

        // 1. Register real-time event queue
        let reg_body = form_encode(&[("event_types", r#"["message"]"#), ("apply_markdown", "false")]);
        let reg = http
            .post(format!("{}/api/v1/register", zcfg.site_url))
            .basic_auth(&zcfg.bot_email, Some(&api_key))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(reg_body)
            .send()
            .await;
        let Ok(resp) = reg else {
            set_runtime("zulip", ChannelRuntime { state: "error".into(), detail: "Could not reach Zulip /api/v1/register.".into(), ..Default::default() });
            tokio::select! { _ = wake.notified() => {} _ = tokio::time::sleep(Duration::from_secs(backoff)) => {} }
            backoff = (backoff * 2).min(60);
            continue;
        };
        let Ok(reg_json) = resp.json::<Value>().await else {
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
            continue;
        };
        let Some(queue_id) = reg_json.get("queue_id").and_then(Value::as_str).map(str::to_string) else {
            let err_msg = reg_json.get("msg").and_then(Value::as_str).unwrap_or("Zulip register failed").to_string();
            set_runtime("zulip", ChannelRuntime { state: "error".into(), detail: err_msg, ..Default::default() });
            tokio::select! { _ = wake.notified() => {} _ = tokio::time::sleep(Duration::from_secs(backoff)) => {} }
            backoff = (backoff * 2).min(60);
            continue;
        };
        let mut last_event_id = reg_json.get("last_event_id").and_then(Value::as_i64).unwrap_or(-1);
        backoff = 3;
        set_runtime(
            "zulip",
            ChannelRuntime {
                state: "connected".into(),
                detail: format!("Connected as {} ({})", zcfg.bot_name, zcfg.site_url),
                linked_as: Some(zcfg.bot_email.clone()),
                ..Default::default()
            },
        );

        // 2. Long-poll `/api/v1/events`
        loop {
            let poll_url = format!(
                "{}/api/v1/events?queue_id={}&last_event_id={}",
                zcfg.site_url,
                url_encode_component(&queue_id),
                last_event_id
            );
            let poll = http
                .get(poll_url)
                .basic_auth(&zcfg.bot_email, Some(&api_key))
                .send();
            tokio::select! {
                _ = wake.notified() => break,
                ev = bridge.ev_rx.recv() => {
                    if let Some((peer, sid, event)) = ev {
                        let outs = bridge.handle_event(&peer, &sid, event);
                        dispatch_zulip_outs(&http, &zcfg, &api_key, outs).await;
                    }
                }
                res = poll => {
                    let Ok(r) = res else { break };
                    if !r.status().is_success() {
                        break;
                    }
                    let Ok(v) = r.json::<Value>().await else { break };
                    if v.get("result").and_then(Value::as_str) != Some("success") {
                        break;
                    }
                    for item in v.get("events").and_then(Value::as_array).into_iter().flatten() {
                        if let Some(eid) = item.get("id").and_then(Value::as_i64) {
                            last_event_id = last_event_id.max(eid);
                        }
                        if item.get("type").and_then(Value::as_str) != Some("message") {
                            continue;
                        }
                        let Some(msg) = item.get("message") else { continue };
                        let sender_id = msg.get("sender_id").and_then(Value::as_i64).unwrap_or(0);
                        let sender_email = msg.get("sender_email").and_then(Value::as_str).unwrap_or("").to_string();
                        if sender_id == zcfg.user_id || sender_email.eq_ignore_ascii_case(&zcfg.bot_email) {
                            continue;
                        }
                        let sender_name = msg.get("sender_full_name").and_then(Value::as_str).unwrap_or(&sender_email).to_string();
                        let raw_content = msg.get("content").and_then(Value::as_str).unwrap_or("");
                        let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("private");
                        let is_group = msg_type == "stream";
                        let (peer, group_id) = if is_group {
                            let stream = msg.get("display_recipient").and_then(Value::as_str).unwrap_or("general");
                            let topic = msg.get("subject").and_then(Value::as_str).unwrap_or("LS Code");
                            (format!("{stream}|{topic}"), Some(stream.to_string()))
                        } else {
                            (sender_email.clone(), None)
                        };
                        let mention_tag = format!("@**{}**", zcfg.bot_name);
                        let mentioned = !is_group
                            || raw_content.to_ascii_lowercase().contains(&mention_tag.to_ascii_lowercase())
                            || raw_content.to_ascii_lowercase().contains(&format!("@{}", zcfg.bot_name.to_ascii_lowercase()));
                        let clean = strip_mention_ci(&raw_content.replace(&mention_tag, ""), &zcfg.bot_name);
                        let cur = Config::load().zulip.unwrap_or_else(|| zcfg.clone());
                        let has_prompt = bridge.has_pending_prompt(&peer);
                        let decision = check_inbound(
                            "zulip",
                            &cur.policy,
                            is_group,
                            false,
                            mentioned,
                            &sender_email,
                            &sender_name,
                            group_id.as_deref(),
                            &peer,
                            &clean,
                            false,
                            has_prompt,
                        );
                        match decision {
                            InboundDecision::Allow { stripped_text } => {
                                record_log("zulip", "in", &sender_email, &sender_name, &stripped_text, true);
                                let is_owner = is_dm_owner("zulip", &cur.policy, is_group, false, &sender_email);
                                let outs = bridge.handle_message(&sessions, &peer, &stripped_text, &cur.policy, None, is_owner).await;
                                dispatch_zulip_outs(&http, &cur, &api_key, outs).await;
                            }
                            InboundDecision::PairRequired { code, send_notice, .. } => {
                                record_log("zulip", "blocked", &sender_email, &sender_name, &format!("Pairing required ({code})"), false);
                                if send_notice {
                                    let _ = post_zulip(&http, &cur, &api_key, &peer, &format!("Approval required. Pairing code: `{code}` — approve in LS Code → Channels → Zulip.")).await;
                                }
                            }
                            InboundDecision::Drop(_) => {}
                        }
                    }
                }
            }
        }
    }
}

async fn dispatch_zulip_outs(http: &reqwest::Client, zcfg: &ZulipConfig, api_key: &str, outs: Vec<OutMsg>) {
    for out in outs {
        let peer = out.peer().to_string();
        if let Some(text) = format_text_prompt(&out) {
            let _ = post_zulip(http, zcfg, api_key, &peer, &text).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zulip_target_parser_handles_streams_topics_and_dms() {
        assert_eq!(parse_zulip_target("engineering|deploy"), ("stream", "engineering".into(), Some("deploy".into())));
        assert_eq!(parse_zulip_target("#backend#ci-alerts"), ("stream", "backend".into(), Some("ci-alerts".into())));
        assert_eq!(parse_zulip_target("alice@company.com"), ("private", "alice@company.com".into(), None));
    }
}
