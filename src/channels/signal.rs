//! Signal two-way channel via standard local `signal-cli-rest-api` (bbernhard/signal-cli-rest-api).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, SignalConfig, check_inbound,
    normalize_phone, record_log, set_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const SIGNAL_CHUNK: usize = 3000;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 10, None, Some(25))
        .map_err(|e| e.to_string())
}

pub async fn connect(api_url: &str, phone_number: &str, folder: &Path) -> Result<String, String> {
    let url = api_url.trim().trim_end_matches('/');
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("Enter your signal-cli-rest-api URL (e.g. http://127.0.0.1:8080).".to_string());
    }
    let digits = normalize_phone(phone_number);
    if digits.len() < 7 {
        return Err("Enter your registered Signal phone number with country code (e.g. +15551234567).".to_string());
    }
    let phone = format!("+{digits}");
    let http = client()?;
    let res = http
        .get(format!("{url}/v1/about"))
        .send()
        .await
        .map_err(|_| format!("Could not reach signal-cli-rest-api at {url}. Make sure the Signal REST container/service is running."))?;
    if !res.status().is_success() {
        return Err(format!("signal-cli-rest-api returned HTTP {}.", res.status().as_u16()));
    }
    let mut cfg = Config::load();
    let mut policy = cfg
        .signal
        .as_ref()
        .map(|s| s.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.signal = Some(SignalConfig {
        enabled: true,
        api_url: url.to_string(),
        phone_number: phone.clone(),
        policy,
    });
    cfg.save()?;
    Ok(phone)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.signal.take().is_some();
    cfg.save()?;
    set_runtime("signal", ChannelRuntime::off());
    Ok(had)
}

async fn post_signal(http: &reqwest::Client, api_url: &str, from: &str, to: &str, text: &str) -> Result<(), String> {
    let recipient = if to.starts_with("group.") {
        to.to_string()
    } else {
        format!("+{}", normalize_phone(to))
    };
    for part in chunks(text, SIGNAL_CHUNK) {
        let res = http
            .post(format!("{api_url}/v2/send"))
            .json(&json!({
                "message": part,
                "number": from,
                "recipients": [recipient]
            }))
            .send()
            .await
            .map_err(|_| "Could not reach signal-cli-rest-api".to_string())?;
        if !res.status().is_success() {
            return Err(format!("Signal send failed (HTTP {}).", res.status().as_u16()));
        }
    }
    Ok(())
}

pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let cfg = Config::load();
    let scfg = cfg.signal.ok_or_else(|| "Signal is not connected.".to_string())?;
    let http = client()?;
    let res = post_signal(&http, &scfg.api_url, &scfg.phone_number, target, text).await;
    record_log("signal", "out", target, target, text, res.is_ok());
    res
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(scfg) = cfg.signal.filter(|s| s.enabled) else {
            set_runtime("signal", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        set_runtime("signal", ChannelRuntime {
            state: "connected".to_string(),
            detail: format!("Polling Signal ({})", scfg.phone_number),
            linked_as: Some(scfg.phone_number.clone()),
            ..Default::default()
        });
        serve_poll(&sessions, &scfg, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

async fn serve_poll(sessions: &Sessions, scfg: &SignalConfig, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client() else { return };
    let mut bridge = PeerBridge::new();
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let enc_num = scfg.phone_number.replace('+', "%2B");

    loop {
        tokio::select! {
            _ = wake.notified() => {
                if !Config::load().signal.is_some_and(|s| s.enabled) {
                    break;
                }
            }
            _ = tick.tick() => {
                let cfg = Config::load();
                let Some(cur) = cfg.signal.filter(|s| s.enabled) else { break };
                let Ok(res) = http.get(format!("{}/v1/receive/{enc_num}", cur.api_url)).send().await else { continue };
                let Ok(Value::Array(items)) = res.json::<Value>().await else { continue };
                for item in items {
                    let Some(env) = item.get("envelope") else { continue };
                    let sender = env.get("sourceNumber").or_else(|| env.get("source")).and_then(Value::as_str).unwrap_or("").to_string();
                    let sender_name = env.get("sourceName").and_then(Value::as_str).unwrap_or(&sender).to_string();
                    let Some(dm) = env.get("dataMessage") else { continue };
                    let text = dm.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    if text.is_empty() || sender.is_empty() {
                        continue;
                    }
                    let group_id = dm.pointer("/groupInfo/groupId").and_then(Value::as_str).map(|g| format!("group.{g}"));
                    let is_group = group_id.is_some();
                    let is_self = normalize_phone(&sender) == normalize_phone(&cur.phone_number);
                    let peer = group_id.clone().unwrap_or_else(|| sender.clone());
                    let decision = check_inbound(
                        "signal",
                        &cur.policy,
                        is_group,
                        is_self,
                        false,
                        &sender,
                        &sender_name,
                        group_id.as_deref(),
                        &text,
                        true,
                    );
                    match decision {
                        InboundDecision::Allow { stripped_text } => {
                            record_log("signal", "in", &sender, &sender_name, &stripped_text, true);
                            let outs = bridge.handle_message(sessions, &peer, &stripped_text, &cur.policy, None).await;
                            dispatch_signal_outs(&http, &cur.api_url, &cur.phone_number, outs).await;
                        }
                        InboundDecision::PairRequired { code, .. } => {
                            record_log("signal", "blocked", &sender, &sender_name, &format!("Pairing required ({code})"), false);
                            let _ = post_signal(&http, &cur.api_url, &cur.phone_number, &peer, &format!("Approval required before chatting with LS Code.\nPairing code: {code}\nApprove in LS Code → Channels → Signal.")).await;
                        }
                        InboundDecision::Drop(_) => {}
                    }
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_signal_outs(&http, &scfg.api_url, &scfg.phone_number, outs).await;
            }
        }
    }
}

async fn dispatch_signal_outs(http: &reqwest::Client, api_url: &str, from: &str, outs: Vec<OutMsg>) {
    for msg in outs {
        let peer = match &msg {
            OutMsg::Text { peer, .. }
            | OutMsg::Permission { peer, .. }
            | OutMsg::Question { peer, .. }
            | OutMsg::GoalReview { peer, .. }
            | OutMsg::Typing { peer, .. } => peer.clone(),
        };
        if let Some(body) = format_text_prompt(&msg) {
            let ok = post_signal(http, api_url, from, &peer, &body).await.is_ok();
            record_log("signal", "out", &peer, &peer, &body, ok);
        }
    }
}
