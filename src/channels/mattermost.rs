//! Mattermost Bot two-way channel using Mattermost WebSocket (`/api/v4/websocket`)
//! + REST API v4 (`/api/v4/posts`) with auth confirmation, keepalive pings, bot/system
//! filtering, direct-message creation (`user:<id>`), and threaded replies.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, MattermostConfig, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime, strip_mention_ci,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const MM_CHUNK: usize = 3800;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(25))
        .map_err(|e| e.to_string())
}

fn clean_server(raw: &str) -> Result<String, String> {
    let s = raw.trim().trim_end_matches('/');
    if !s.starts_with("https://") && !s.starts_with("http://") {
        return Err("Mattermost server URL must start with https:// or http://".to_string());
    }
    Ok(s.to_string())
}

pub async fn connect(server_url: &str, token: &str, folder: &Path) -> Result<String, String> {
    let url = clean_server(server_url)?;
    let token = token.trim();
    if token.len() < 12 {
        return Err("Paste a valid Mattermost Bot / Personal Access Token.".to_string());
    }
    let http = client()?;
    let res = http
        .get(format!("{url}/api/v4/users/me"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| format!("Could not reach Mattermost at {url}"))?;
    if !res.status().is_success() {
        return Err(format!("Mattermost rejected that token (HTTP {}).", res.status().as_u16()));
    }
    let me: Value = res.json().await.map_err(|_| "Could not read Mattermost response.".to_string())?;
    let user_id = me.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let username = me.get("username").and_then(Value::as_str).unwrap_or("bot").to_string();
    save_secret("mattermost", token)?;

    let mut cfg = Config::load();
    let mut policy = cfg
        .mattermost
        .as_ref()
        .map(|m| m.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.mattermost = Some(MattermostConfig {
        enabled: true,
        server_url: url,
        username: username.clone(),
        user_id,
        thread_replies: cfg.mattermost.as_ref().map(|m| m.thread_replies).unwrap_or(true),
        policy,
    });
    cfg.save()?;
    Ok(username)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.mattermost.take().is_some();
    delete_secret("mattermost");
    cfg.save()?;
    Ok(had)
}

async fn post_mm(http: &reqwest::Client, server_url: &str, token: &str, peer: &str, text: &str) -> Result<(), String> {
    let (channel_id, root_id) = match peer.split_once('|') {
        Some((c, r)) => (c, Some(r)),
        None => (peer, None),
    };
    for part in chunks(text, MM_CHUNK) {
        let mut body = json!({ "channel_id": channel_id, "message": part });
        if let Some(r) = root_id {
            body["root_id"] = json!(r);
        }
        let res = http
            .post(format!("{server_url}/api/v4/posts"))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|_| "Could not reach Mattermost server".to_string())?;
        if !res.status().is_success() {
            return Err(format!("Mattermost post failed (HTTP {}).", res.status().as_u16()));
        }
    }
    Ok(())
}

/// Sends a message to a Mattermost channel ID or `user:<user_id>` (auto-opens direct message channel).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let cfg = Config::load();
    let mcfg = cfg.mattermost.ok_or_else(|| "Mattermost is not connected.".to_string())?;
    let token = tokio::task::spawn_blocking(|| load_secret("mattermost"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Mattermost token missing from keychain.".to_string())?;
    let http = client()?;
    let res = async {
        let channel_id = if let Some(uid) = target.trim().strip_prefix("user:").or_else(|| target.trim().strip_prefix("dm:")) {
            let dm = http
                .post(format!("{}/api/v4/channels/direct", mcfg.server_url))
                .bearer_auth(&token)
                .json(&json!([mcfg.user_id, uid.trim()]))
                .send()
                .await
                .map_err(|_| "Could not reach Mattermost server".to_string())?;
            if !dm.status().is_success() {
                return Err(format!("Could not open Mattermost DM channel (HTTP {}).", dm.status().as_u16()));
            }
            let v: Value = dm.json().await.map_err(|_| "Invalid Mattermost DM response.".to_string())?;
            v.get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "Mattermost DM response missing channel id.".to_string())?
                .to_string()
        } else {
            target.trim().to_string()
        };
        post_mm(&http, &mcfg.server_url, &token, &channel_id, text).await
    }
    .await;
    record_log("mattermost", "out", target, target, text, res.is_ok());
    res
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(mcfg) = cfg.mattermost.filter(|m| m.enabled) else {
            set_runtime("mattermost", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        let token = tokio::task::spawn_blocking(|| load_secret("mattermost")).await.ok().flatten();
        let Some(token) = token else {
            set_runtime("mattermost", ChannelRuntime::error("Mattermost token missing from keychain."));
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        set_runtime("mattermost", ChannelRuntime {
            state: "connecting".to_string(),
            detail: format!("Connecting to {} as @{}...", mcfg.server_url, mcfg.username),
            linked_as: Some(format!("@{}", mcfg.username)),
            ..Default::default()
        });
        serve_ws(&sessions, &mcfg, &token, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

async fn serve_ws(sessions: &Sessions, mcfg: &MattermostConfig, token: &str, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client() else { return };
    let ws_url = if let Some(rest) = mcfg.server_url.strip_prefix("https://") {
        format!("wss://{rest}/api/v4/websocket")
    } else if let Some(rest) = mcfg.server_url.strip_prefix("http://") {
        format!("ws://{rest}/api/v4/websocket")
    } else {
        return;
    };
    let Ok((ws, _)) = tokio_tungstenite::connect_async(&ws_url).await else {
        set_runtime("mattermost", ChannelRuntime::error("Could not connect to Mattermost WebSocket."));
        return;
    };
    let (mut write, mut read) = ws.split();
    let auth = json!({ "seq": 1, "action": "authentication_challenge", "data": { "token": token } });
    if write.send(WsMsg::Text(auth.to_string().into())).await.is_err() {
        return;
    }

    let mut seq = 2u64;
    let mut authed = false;
    let mut last_rx = Instant::now();
    let mut bridge = PeerBridge::new();
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    let mut beats = 0u32;

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let exp_tok = token.to_string();
                let exp_url = mcfg.server_url.clone();
                let changed = tokio::task::spawn_blocking(move || {
                    !Config::load().mattermost.is_some_and(|m| m.enabled && m.server_url == exp_url)
                        || load_secret("mattermost").as_deref() != Some(exp_tok.as_str())
                })
                .await
                .unwrap_or(false);
                if changed {
                    break;
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                if !Config::load().mattermost.is_some_and(|m| m.enabled) {
                    break;
                }
                if !authed && last_rx.elapsed() > Duration::from_secs(20) {
                    set_runtime("mattermost", ChannelRuntime::error("Mattermost WebSocket authentication timed out."));
                    break;
                }
                if beats % 2 == 0 {
                    // Keepalive ping every 30s so reverse proxies (nginx, Caddy) never drop idle sockets.
                    let ping = json!({ "seq": seq, "action": "ping" });
                    seq += 1;
                    if write.send(WsMsg::Text(ping.to_string().into())).await.is_err() {
                        break;
                    }
                }
                if last_rx.elapsed() > Duration::from_secs(90) {
                    break;
                }
                if beats % 4 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            frame = read.next() => {
                let Some(Ok(msg)) = frame else { break };
                last_rx = Instant::now();
                match msg {
                    WsMsg::Ping(p) => { let _ = write.send(WsMsg::Pong(p)).await; }
                    WsMsg::Pong(_) => {}
                    WsMsg::Close(_) => break,
                    WsMsg::Text(raw) => {
                        let Ok(ev) = serde_json::from_str::<Value>(&raw) else { continue };
                        // Confirm authentication challenge result before declaring connected!
                        if ev.get("seq_reply").and_then(Value::as_u64) == Some(1) {
                            if ev.get("status").and_then(Value::as_str) == Some("OK") {
                                authed = true;
                                set_runtime("mattermost", ChannelRuntime {
                                    state: "connected".to_string(),
                                    detail: format!("Connected as @{}", mcfg.username),
                                    linked_as: Some(format!("@{}", mcfg.username)),
                                    ..Default::default()
                                });
                            } else {
                                let err = ev.pointer("/error/message").and_then(Value::as_str).unwrap_or("authentication failed");
                                set_runtime("mattermost", ChannelRuntime::error(format!("Mattermost auth failed: {err}")));
                                break;
                            }
                            continue;
                        }
                        if ev.get("event").and_then(Value::as_str) == Some("hello") && !authed {
                            authed = true;
                            set_runtime("mattermost", ChannelRuntime {
                                state: "connected".to_string(),
                                detail: format!("Connected as @{}", mcfg.username),
                                linked_as: Some(format!("@{}", mcfg.username)),
                                ..Default::default()
                            });
                            continue;
                        }
                        if ev.get("event").and_then(Value::as_str) != Some("posted") {
                            continue;
                        }
                        let Some(post_str) = ev.pointer("/data/post").and_then(Value::as_str) else { continue };
                        let Ok(post) = serde_json::from_str::<Value>(post_str) else { continue };
                        // Ignore Mattermost system events (channel joins, header updates) and other bots!
                        if !post.get("type").and_then(Value::as_str).unwrap_or("").is_empty() {
                            continue;
                        }
                        if post.pointer("/props/from_bot").and_then(Value::as_str) == Some("true")
                            || post.pointer("/props/from_webhook").and_then(Value::as_str) == Some("true")
                        {
                            continue;
                        }
                        let uid = post.get("user_id").and_then(Value::as_str).unwrap_or("").to_string();
                        if uid.is_empty() || uid == mcfg.user_id {
                            continue;
                        }
                        let channel_id = post.get("channel_id").and_then(Value::as_str).unwrap_or("").to_string();
                        let text = post.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        if text.is_empty() || channel_id.is_empty() {
                            continue;
                        }
                        let sender_name = ev.pointer("/data/sender_name").and_then(Value::as_str).unwrap_or(&uid).trim_start_matches('@').to_string();
                        let ch_type = ev.pointer("/data/channel_type").and_then(Value::as_str).unwrap_or("O");
                        let is_group = ch_type != "D";
                        let mentioned = text.to_lowercase().contains(&format!("@{}", mcfg.username.to_lowercase()));
                        let cfg = Config::load();
                        let Some(cur) = cfg.mattermost else { continue };
                        let root = post.get("root_id").and_then(Value::as_str).filter(|s| !s.is_empty()).or_else(|| post.get("id").and_then(Value::as_str));
                        let peer = if is_group && cur.thread_replies {
                            root.map(|r| format!("{channel_id}|{r}")).unwrap_or_else(|| channel_id.clone())
                        } else {
                            channel_id.clone()
                        };
                        let clean = strip_mention_ci(&text, &format!("@{}", cur.username));
                        let has_prompt = bridge.has_pending_prompt(&peer);
                        let decision = check_inbound(
                            "mattermost",
                            &cur.policy,
                            is_group,
                            false,
                            mentioned,
                            &uid,
                            &sender_name,
                            if is_group { Some(channel_id.as_str()) } else { None },
                            &channel_id,
                            &clean,
                            false,
                            has_prompt,
                        );
                        match decision {
                            InboundDecision::Allow { stripped_text } => {
                                record_log("mattermost", "in", &uid, &sender_name, &stripped_text, true);
                                let outs = bridge.handle_message(sessions, &peer, &stripped_text, &cur.policy, None, false).await;
                                dispatch_mm_outs(&http, &cur.server_url, token, outs).await;
                            }
                            InboundDecision::PairRequired { code, send_notice, .. } => {
                                record_log("mattermost", "blocked", &uid, &sender_name, &format!("Pairing required ({code})"), false);
                                if send_notice {
                                    let _ = post_mm(&http, &cur.server_url, token, &peer, &format!("Approval required before chatting with LS Code.\nPairing code: `{code}`\nApprove in LS Code → Channels → Mattermost.")).await;
                                }
                            }
                            InboundDecision::Drop(_) => {}
                        }
                    }
                    _ => {}
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_mm_outs(&http, &mcfg.server_url, token, outs).await;
            }
        }
    }
}

async fn dispatch_mm_outs(http: &reqwest::Client, server_url: &str, token: &str, outs: Vec<OutMsg>) {
    for msg in outs {
        let peer = match &msg {
            OutMsg::Text { peer, .. }
            | OutMsg::Permission { peer, .. }
            | OutMsg::Question { peer, .. }
            | OutMsg::GoalReview { peer, .. }
            | OutMsg::Typing { peer, .. } => peer.clone(),
        };
        if let Some(body) = format_text_prompt(&msg) {
            let ok = post_mm(http, server_url, token, &peer, &body).await.is_ok();
            record_log("mattermost", "out", &peer, &peer, &body, ok);
        }
    }
}
