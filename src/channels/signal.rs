//! Signal two-way channel via standard local `signal-cli-rest-api` (bbernhard/signal-cli-rest-api).
//! Supports "Note to Self" (`syncMessage.sentMessage`) with echo dedup, proper `group.<base64>`
//! Signal group IDs, `@mention` detection, and clear error reporting in runtime status.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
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
    Ok(had)
}

/// Converts a raw `groupInfo.groupId` (internal base64 ID from receive) into the `group.<base64>`
/// recipient format expected by `signal-cli-rest-api` `/v2/send`.
fn to_signal_group_id(internal_id: &str) -> String {
    if internal_id.starts_with("group.") {
        internal_id.to_string()
    } else {
        format!("group.{}", base64::engine::general_purpose::STANDARD.encode(internal_id.as_bytes()))
    }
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
    let mut beats = 0u32;
    let mut had_err = false;
    // Short-TTL sent message echo cache so Note-to-Self replies never trigger an infinite loop.
    let mut sent_echoes: VecDeque<(String, Instant)> = VecDeque::new();
    let enc_num = scfg.phone_number.replace('+', "%2B");
    let own_digits = normalize_phone(&scfg.phone_number);

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let changed = !Config::load().signal.is_some_and(|s| s.enabled && s.api_url == scfg.api_url && s.phone_number == scfg.phone_number);
                if changed {
                    break;
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                if beats % 20 == 0 {
                    bridge.prune_idle(sessions);
                }
                let cfg = Config::load();
                let Some(cur) = cfg.signal.filter(|s| s.enabled && s.api_url == scfg.api_url && s.phone_number == scfg.phone_number) else { break };
                let res = match http.get(format!("{}/v1/receive/{enc_num}", cur.api_url)).send().await {
                    Ok(r) => r,
                    Err(_) => {
                        if !had_err {
                            had_err = true;
                            set_runtime("signal", ChannelRuntime::error(format!("Cannot reach signal-cli-rest-api at {}", cur.api_url)));
                        }
                        continue;
                    }
                };
                if !res.status().is_success() {
                    let code = res.status().as_u16();
                    let detail = if code == 400 {
                        "Signal REST returned HTTP 400 — ensure signal-cli-rest-api runs in normal/native mode (not json-rpc)."
                    } else {
                        "Signal receive endpoint returned an error."
                    };
                    if !had_err {
                        had_err = true;
                        set_runtime("signal", ChannelRuntime::error(format!("{detail} (HTTP {code})")));
                    }
                    continue;
                }
                if had_err {
                    had_err = false;
                    set_runtime("signal", ChannelRuntime {
                        state: "connected".to_string(),
                        detail: format!("Polling Signal ({})", cur.phone_number),
                        linked_as: Some(cur.phone_number.clone()),
                        ..Default::default()
                    });
                }
                let Ok(Value::Array(items)) = res.json::<Value>().await else { continue };
                // Drop expired echo entries
                sent_echoes.retain(|(_, ts)| ts.elapsed() < Duration::from_secs(30));

                for item in items {
                    let Some(env) = item.get("envelope") else { continue };
                    let sender = env.get("sourceNumber").or_else(|| env.get("source")).and_then(Value::as_str).unwrap_or("").to_string();
                    let sender_name = env.get("sourceName").and_then(Value::as_str).unwrap_or(&sender).to_string();

                    // Support both normal incoming messages AND "Note to Self" (`syncMessage.sentMessage`).
                    let (msg_obj, is_self) = if let Some(dm) = env.get("dataMessage") {
                        let self_flag = normalize_phone(&sender) == own_digits;
                        (dm, self_flag)
                    } else if let Some(sm) = env.pointer("/syncMessage/sentMessage") {
                        let dest = sm.get("destinationNumber").or_else(|| sm.get("destination")).and_then(Value::as_str).unwrap_or("");
                        if normalize_phone(dest) == own_digits && sm.get("groupInfo").is_none() {
                            (sm, true)
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    };

                    let text = msg_obj.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    if text.is_empty() || sender.is_empty() {
                        continue;
                    }
                    if is_self {
                        if let Some(pos) = sent_echoes.iter().position(|(t, _)| t == &text) {
                            sent_echoes.remove(pos);
                            continue;
                        }
                    }

                    let group_id = msg_obj
                        .pointer("/groupInfo/groupId")
                        .and_then(Value::as_str)
                        .map(to_signal_group_id);
                    let is_group = group_id.is_some();
                    let mentioned = msg_obj
                        .get("mentions")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter().any(|m| {
                                m.get("number")
                                    .and_then(Value::as_str)
                                    .is_some_and(|n| normalize_phone(n) == own_digits)
                            })
                        })
                        .unwrap_or(false);
                    let peer = group_id.clone().unwrap_or_else(|| sender.clone());
                    let has_prompt = bridge.has_pending_prompt(&peer);
                    let decision = check_inbound(
                        "signal",
                        &cur.policy,
                        is_group,
                        is_self,
                        mentioned,
                        &sender,
                        &sender_name,
                        group_id.as_deref(),
                        &peer,
                        &text,
                        true,
                        has_prompt,
                    );
                    match decision {
                        InboundDecision::Allow { stripped_text } => {
                            record_log("signal", "in", &sender, &sender_name, &stripped_text, true);
                            let outs = bridge.handle_message(sessions, &peer, &stripped_text, &cur.policy, None, is_self).await;
                            dispatch_signal_outs(&http, &cur.api_url, &cur.phone_number, outs, &mut sent_echoes).await;
                        }
                        InboundDecision::PairRequired { code, send_notice, .. } => {
                            record_log("signal", "blocked", &sender, &sender_name, &format!("Pairing required ({code})"), false);
                            if send_notice {
                                let _ = post_signal(&http, &cur.api_url, &cur.phone_number, &peer, &format!("Approval required before chatting with LS Code.\nPairing code: {code}\nApprove in LS Code → Channels → Signal.")).await;
                            }
                        }
                        InboundDecision::Drop(_) => {}
                    }
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_signal_outs(&http, &scfg.api_url, &scfg.phone_number, outs, &mut sent_echoes).await;
            }
        }
    }
}

async fn dispatch_signal_outs(
    http: &reqwest::Client,
    api_url: &str,
    from: &str,
    outs: Vec<OutMsg>,
    sent_echoes: &mut VecDeque<(String, Instant)>,
) {
    let own_digits = normalize_phone(from);
    for msg in outs {
        let peer = match &msg {
            OutMsg::Text { peer, .. }
            | OutMsg::Permission { peer, .. }
            | OutMsg::Question { peer, .. }
            | OutMsg::GoalReview { peer, .. }
            | OutMsg::Typing { peer, .. } => peer.clone(),
        };
        if let Some(body) = format_text_prompt(&msg) {
            if normalize_phone(&peer) == own_digits {
                for part in chunks(&body, SIGNAL_CHUNK) {
                    sent_echoes.push_back((part.trim().to_string(), Instant::now()));
                }
                while sent_echoes.len() > 80 {
                    sent_echoes.pop_front();
                }
            }
            let ok = post_signal(http, api_url, from, &peer, &body).await.is_ok();
            record_log("signal", "out", &peer, &peer, &body, ok);
        }
    }
}
