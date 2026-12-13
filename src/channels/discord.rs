//! Discord Bot two-way channel using Discord Gateway v10 WebSocket (`tokio-tungstenite`)
//! + Discord REST API v10 (`reqwest`) with native ActionRow buttons for approvals & questions.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::session_bridge::{OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DiscordConfig, DmPolicy, InboundDecision, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const DISCORD_API: &str = "https://discord.com/api/v10";
const DISCORD_GW: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
const DISCORD_CHUNK: usize = 1900;
/// Intents: GUILDS (1<<0) | GUILD_MESSAGES (1<<9) | DIRECT_MESSAGES (1<<12) | MESSAGE_CONTENT (1<<15)
const INTENTS: u64 = (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15);

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(30))
        .map_err(|e| e.to_string())
}

/// Validates a Discord Bot token via `GET /users/@me` and saves it in the OS keychain.
pub async fn connect(token: &str, folder: &Path) -> Result<(String, String), String> {
    let token = token.trim().strip_prefix("Bot ").unwrap_or(token.trim()).trim();
    if token.len() < 30 {
        return Err("Paste a valid Discord Bot token from the Discord Developer Portal → Bot → Reset Token.".to_string());
    }
    let http = client()?;
    let res = http
        .get(format!("{DISCORD_API}/users/@me"))
        .header("Authorization", format!("Bot {token}"))
        .send()
        .await
        .map_err(|_| "Could not reach discord.com".to_string())?;
    if !res.status().is_success() {
        return Err(format!("Discord rejected that bot token (HTTP {}).", res.status().as_u16()));
    }
    let me: Value = res.json().await.map_err(|_| "Could not parse Discord response.".to_string())?;
    let bot_id = me.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let bot_name = me.get("username").and_then(Value::as_str).unwrap_or("Discord Bot").to_string();
    save_secret("discord", token)?;

    let mut cfg = Config::load();
    let mut policy = cfg
        .discord
        .as_ref()
        .map(|d| d.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.discord = Some(DiscordConfig {
        enabled: true,
        bot_name: bot_name.clone(),
        bot_id: bot_id.clone(),
        thread_replies: cfg.discord.as_ref().map(|d| d.thread_replies).unwrap_or(true),
        policy,
    });
    cfg.save()?;
    Ok((bot_name, bot_id))
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.discord.take().is_some();
    delete_secret("discord");
    cfg.save()?;
    set_runtime("discord", ChannelRuntime::off());
    Ok(had)
}

async fn rest_post(http: &reqwest::Client, token: &str, path: &str, body: Value) -> Result<Value, String> {
    let res = http
        .post(format!("{DISCORD_API}{path}"))
        .header("Authorization", format!("Bot {token}"))
        .json(&body)
        .send()
        .await
        .map_err(|_| "Could not reach Discord API".to_string())?;
    if !res.status().is_success() {
        let code = res.status().as_u16();
        let err = res.text().await.unwrap_or_default();
        return Err(format!("Discord API {code}: {}", crate::tools::clip(&err, 180)));
    }
    Ok(res.json().await.unwrap_or(Value::Null))
}

/// Sends a message to either a Discord channel ID or `user:<user_id>` (auto-opens DM channel).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("discord"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Discord bot is not connected.".to_string())?;
    let http = client()?;
    let channel_id = if let Some(uid) = target.strip_prefix("user:").or_else(|| target.strip_prefix("dm:")) {
        let dm = rest_post(&http, &token, "/users/@me/channels", json!({ "recipient_id": uid.trim() })).await?;
        dm.get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Could not open Discord DM channel.".to_string())?
            .to_string()
    } else {
        target.trim().to_string()
    };
    for part in chunks(text, DISCORD_CHUNK) {
        rest_post(&http, &token, &format!("/channels/{channel_id}/messages"), json!({ "content": part })).await?;
    }
    record_log("discord", "out", target, target, text, true);
    Ok(())
}

async fn send_typing(http: &reqwest::Client, token: &str, channel_id: &str) {
    let _ = http
        .post(format!("{DISCORD_API}/channels/{channel_id}/typing"))
        .header("Authorization", format!("Bot {token}"))
        .send()
        .await;
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(dcfg) = cfg.discord.filter(|d| d.enabled) else {
            set_runtime("discord", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        let token = tokio::task::spawn_blocking(|| load_secret("discord")).await.ok().flatten();
        let Some(token) = token else {
            set_runtime("discord", ChannelRuntime::error("Discord bot token missing from keychain."));
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        set_runtime("discord", ChannelRuntime {
            state: "connecting".to_string(),
            detail: format!("Connecting Gateway for {}...", dcfg.bot_name),
            linked_as: Some(dcfg.bot_name.clone()),
            ..Default::default()
        });
        serve_gateway(&sessions, &token, &dcfg, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

async fn serve_gateway(sessions: &Sessions, token: &str, dcfg: &DiscordConfig, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client() else { return };
    let Ok((ws, _)) = tokio_tungstenite::connect_async(DISCORD_GW).await else {
        set_runtime("discord", ChannelRuntime::error("Could not connect to Discord Gateway."));
        return;
    };
    let (mut write, mut read) = ws.split();
    let mut seq: Option<u64> = None;
    let mut hb_ms = 41_250u64;
    let mut hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
    hb_interval.reset();
    let mut identified = false;
    let mut bridge = PeerBridge::new();
    let mut tick = tokio::time::interval(Duration::from_secs(5));

    loop {
        tokio::select! {
            _ = wake.notified() => {
                if !Config::load().discord.is_some_and(|d| d.enabled) {
                    break;
                }
            }
            _ = hb_interval.tick() => {
                if identified {
                    let hb = json!({ "op": 1, "d": seq });
                    if write.send(WsMsg::Text(hb.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
            _ = tick.tick() => {
                if !Config::load().discord.is_some_and(|d| d.enabled) {
                    break;
                }
                for peer in bridge.busy_peers_needing_typing() {
                    send_typing(&http, token, &peer).await;
                }
            }
            frame = read.next() => {
                let Some(Ok(msg)) = frame else { break };
                let text = match msg {
                    WsMsg::Text(t) => t.to_string(),
                    WsMsg::Close(_) => break,
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(s) = v.get("s").and_then(Value::as_u64) {
                    seq = Some(s);
                }
                let op = v.get("op").and_then(Value::as_u64).unwrap_or(99);
                match op {
                    10 => {
                        // Hello -> start heartbeat & IDENTIFY
                        hb_ms = v.pointer("/d/heartbeat_interval").and_then(Value::as_u64).unwrap_or(41_250).max(5_000);
                        hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
                        hb_interval.reset();
                        let ident = json!({
                            "op": 2,
                            "d": {
                                "token": token,
                                "intents": INTENTS,
                                "properties": { "os": std::env::consts::OS, "browser": "lscode", "device": "lscode" }
                            }
                        });
                        if write.send(WsMsg::Text(ident.to_string().into())).await.is_err() {
                            break;
                        }
                        identified = true;
                    }
                    1 => {
                        let _ = write.send(WsMsg::Text(json!({ "op": 1, "d": seq }).to_string().into())).await;
                    }
                    7 | 9 => break, // Reconnect / Invalid Session
                    0 => {
                        let ev_type = v.get("t").and_then(Value::as_str).unwrap_or("");
                        let d = v.get("d").cloned().unwrap_or(Value::Null);
                        match ev_type {
                            "READY" => {
                                let uname = d.pointer("/user/username").and_then(Value::as_str).unwrap_or(&dcfg.bot_name);
                                set_runtime("discord", ChannelRuntime {
                                    state: "connected".to_string(),
                                    detail: format!("Connected to Discord as {uname}"),
                                    linked_as: Some(uname.to_string()),
                                    ..Default::default()
                                });
                            }
                            "MESSAGE_CREATE" => {
                                if d.pointer("/author/bot").and_then(Value::as_bool) == Some(true) {
                                    continue;
                                }
                                let author_id = d.pointer("/author/id").and_then(Value::as_str).unwrap_or("").to_string();
                                if author_id == dcfg.bot_id || author_id.is_empty() {
                                    continue;
                                }
                                let author_name = d.pointer("/author/global_name")
                                    .and_then(Value::as_str)
                                    .or_else(|| d.pointer("/author/username").and_then(Value::as_str))
                                    .unwrap_or(&author_id)
                                    .to_string();
                                let channel_id = d.get("channel_id").and_then(Value::as_str).unwrap_or("").to_string();
                                let is_group = d.get("guild_id").and_then(Value::as_str).is_some();
                                let raw_text = d.get("content").and_then(Value::as_str).unwrap_or("").trim().to_string();
                                if raw_text.is_empty() || channel_id.is_empty() {
                                    continue;
                                }
                                let mentioned = d.get("mentions")
                                    .and_then(Value::as_array)
                                    .map(|arr| arr.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(dcfg.bot_id.as_str())))
                                    .unwrap_or(false);

                                let cfg = Config::load();
                                let Some(cur) = cfg.discord else { continue };
                                let decision = check_inbound(
                                    "discord",
                                    &cur.policy,
                                    is_group,
                                    false,
                                    mentioned,
                                    &author_id,
                                    &author_name,
                                    if is_group { Some(channel_id.as_str()) } else { None },
                                    &raw_text,
                                    false,
                                );
                                match decision {
                                    InboundDecision::Allow { stripped_text } => {
                                        let cleaned = stripped_text
                                            .replace(&format!("<@{}>", cur.bot_id), "")
                                            .replace(&format!("<@!{}>", cur.bot_id), "")
                                            .trim()
                                            .to_string();
                                        record_log("discord", "in", &author_id, &author_name, &cleaned, true);
                                        let outs = bridge
                                            .handle_message(sessions, &channel_id, &cleaned, &cur.policy, None)
                                            .await;
                                        dispatch_discord_outs(&http, token, outs).await;
                                    }
                                    InboundDecision::PairRequired { code, .. } => {
                                        record_log("discord", "blocked", &author_id, &author_name, &format!("Pairing required ({code})"), false);
                                        let _ = rest_post(
                                            &http,
                                            token,
                                            &format!("/channels/{channel_id}/messages"),
                                            json!({ "content": format!("Approval required before chatting with LS Code.\nPairing code: `{code}`\nApprove in LS Code → Channels → Discord.") }),
                                        )
                                        .await;
                                    }
                                    InboundDecision::Drop(_) => {}
                                }
                            }
                            "INTERACTION_CREATE" => {
                                let iid = d.get("id").and_then(Value::as_str).unwrap_or("");
                                let itoken = d.get("token").and_then(Value::as_str).unwrap_or("");
                                let custom_id = d.pointer("/data/custom_id").and_then(Value::as_str).unwrap_or("");
                                let channel_id = d.get("channel_id").and_then(Value::as_str).unwrap_or("");
                                let uid = d.pointer("/member/user/id")
                                    .or_else(|| d.pointer("/user/id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let cfg = Config::load();
                                let allowed = cfg.discord.as_ref().is_some_and(|c| {
                                    c.policy.dm_policy == DmPolicy::Open
                                        || c.policy.allowed_senders.iter().any(|s| s.id == uid)
                                });
                                let note = if allowed {
                                    bridge.handle_button(sessions, channel_id, custom_id)
                                } else {
                                    "Not allowed"
                                };
                                let _ = http
                                    .post(format!("{DISCORD_API}/interactions/{iid}/{itoken}/callback"))
                                    .json(&json!({
                                        "type": 7,
                                        "data": { "content": format!("*{note}*"), "components": [] }
                                    }))
                                    .send()
                                    .await;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_discord_outs(&http, token, outs).await;
            }
        }
    }
}

async fn dispatch_discord_outs(http: &reqwest::Client, token: &str, outs: Vec<OutMsg>) {
    for msg in outs {
        match msg {
            OutMsg::Typing { peer, on } if on => send_typing(http, token, &peer).await,
            OutMsg::Typing { .. } => {}
            OutMsg::Text { peer, text } => {
                for part in chunks(&text, DISCORD_CHUNK) {
                    let ok = rest_post(http, token, &format!("/channels/{peer}/messages"), json!({ "content": part })).await.is_ok();
                    record_log("discord", "out", &peer, &peer, &part, ok);
                }
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                let det = if detail.is_empty() { String::new() } else { format!("\n```\n{}\n```", crate::tools::clip(&detail, 1200)) };
                let mut btns = vec![json!({ "type": 2, "style": 3, "label": "Yes", "custom_id": format!("{session_id}:{perm_id}:once") })];
                if allow_always {
                    btns.push(json!({ "type": 2, "style": 1, "label": "Yes, always", "custom_id": format!("{session_id}:{perm_id}:always") }));
                }
                btns.push(json!({ "type": 2, "style": 4, "label": "No", "custom_id": format!("{session_id}:{perm_id}:deny") }));
                let _ = rest_post(
                    http,
                    token,
                    &format!("/channels/{peer}/messages"),
                    json!({
                        "content": format!("**{title}**\n{summary}{det}"),
                        "components": [{ "type": 1, "components": btns }]
                    }),
                )
                .await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
                let btns: Vec<Value> = options
                    .iter()
                    .take(5)
                    .enumerate()
                    .map(|(i, o)| json!({ "type": 2, "style": 2, "label": crate::tools::clip(o, 75), "custom_id": format!("q:{session_id}:{qid}:{i}") }))
                    .collect();
                let _ = rest_post(
                    http,
                    token,
                    &format!("/channels/{peer}/messages"),
                    json!({
                        "content": format!("{question}\n*(Pick a button or type your own reply.)*"),
                        "components": [{ "type": 1, "components": btns }]
                    }),
                )
                .await;
            }
            OutMsg::GoalReview { peer, session_id, perm_id, criteria } => {
                let list: String = criteria.iter().map(|c| format!("- {c}\n")).collect();
                let btns = vec![
                    json!({ "type": 2, "style": 3, "label": "Start Goal", "custom_id": format!("{session_id}:{perm_id}:once") }),
                    json!({ "type": 2, "style": 4, "label": "Cancel", "custom_id": format!("{session_id}:{perm_id}:deny") }),
                ];
                let _ = rest_post(
                    http,
                    token,
                    &format!("/channels/{peer}/messages"),
                    json!({
                        "content": format!("**Goal Criteria**\n{list}"),
                        "components": [{ "type": 1, "components": btns }]
                    }),
                )
                .await;
            }
        }
    }
}
