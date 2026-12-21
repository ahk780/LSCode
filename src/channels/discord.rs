//! Discord Bot two-way channel using Discord Gateway v10 WebSocket (`tokio-tungstenite`)
//! + Discord REST API v10 (`reqwest`) with Heartbeat ACK monitoring, Gateway Resume (Op 6),
//! thread replies, and native ActionRow buttons for approvals & questions.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, MultipartBody, classify_path,
    compose_prompt_with_attachments, guess_mime, prepend_quoted_reply,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DiscordConfig, DmPolicy, InboundDecision, check_inbound,
    delete_secret, is_dm_owner, load_secret, record_log, save_secret, set_runtime,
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

async fn rest_get(http: &reqwest::Client, token: &str, path: &str) -> Result<Value, String> {
    let res = http
        .get(format!("{DISCORD_API}{path}"))
        .header("Authorization", format!("Bot {token}"))
        .send()
        .await
        .map_err(|_| "Could not reach Discord API".to_string())?;
    if !res.status().is_success() {
        return Err(format!("Discord API HTTP {}", res.status().as_u16()));
    }
    res.json().await.map_err(|_| "Unreadable Discord JSON".to_string())
}

async fn rest_patch(http: &reqwest::Client, token: &str, path: &str, body: Value) -> Result<Value, String> {
    let res = http
        .patch(format!("{DISCORD_API}{path}"))
        .header("Authorization", format!("Bot {token}"))
        .json(&body)
        .send()
        .await
        .map_err(|_| "Could not reach Discord API".to_string())?;
    if !res.status().is_success() {
        return Err(format!("Discord API HTTP {}", res.status().as_u16()));
    }
    Ok(res.json().await.unwrap_or(Value::Null))
}

async fn rest_delete(http: &reqwest::Client, token: &str, path: &str) {
    let _ = http
        .delete(format!("{DISCORD_API}{path}"))
        .header("Authorization", format!("Bot {token}"))
        .send()
        .await;
}

async fn resolve_channel_id(http: &reqwest::Client, token: &str, target: &str) -> Result<String, String> {
    if let Some(uid) = target.strip_prefix("user:").or_else(|| target.strip_prefix("dm:")) {
        let dm = rest_post(http, token, "/users/@me/channels", json!({ "recipient_id": uid.trim() })).await?;
        dm.get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Could not open Discord DM channel.".to_string())
            .map(str::to_string)
    } else {
        Ok(target.trim().to_string())
    }
}

/// Sends a message to either a Discord channel ID or `user:<user_id>` (auto-opens DM channel).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("discord"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Discord bot is not connected.".to_string())?;
    let http = client()?;
    let res = async {
        let channel_id = resolve_channel_id(&http, &token, target).await?;
        for part in chunks(text, DISCORD_CHUNK) {
            rest_post(&http, &token, &format!("/channels/{channel_id}/messages"), json!({ "content": part })).await?;
        }
        Ok(())
    }
    .await;
    record_log("discord", "out", target, target, text, res.is_ok());
    res
}

/// Uploads a local image, audio, video, or document (up to 15 MB) to a Discord channel or DM (`user:<id>`).
pub async fn send_file_to(target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("discord"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Discord bot is not connected.".to_string())?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("Could not read attachment {}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Err("Attachment file is empty.".to_string());
    }
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "File is too large ({}, max {}).",
            media::format_size(bytes.len() as u64),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin")
        .to_string();
    let mime = guess_mime(path);
    let http = client()?;

    let res = async {
        let channel_id = resolve_channel_id(&http, &token, target).await?;
        let cap_trimmed = caption.trim();
        let inline_cap = cap_trimmed.chars().count() <= DISCORD_CHUNK;
        let payload = if inline_cap && !cap_trimmed.is_empty() {
            json!({ "content": cap_trimmed })
        } else {
            json!({})
        };
        let mut mp = MultipartBody::new();
        mp.add_text("payload_json", &payload.to_string());
        mp.add_file("files[0]", &filename, mime, &bytes);
        let (ct, body) = mp.finish();
        let resp = http
            .post(format!("{DISCORD_API}/channels/{channel_id}/messages"))
            .header("Authorization", format!("Bot {token}"))
            .header("Content-Type", ct)
            .body(body)
            .send()
            .await
            .map_err(|_| "Could not reach Discord API".to_string())?;
        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let err = resp.text().await.unwrap_or_default();
            return Err(format!("Discord upload HTTP {code}: {}", crate::tools::clip(&err, 180)));
        }
        if !inline_cap {
            for part in chunks(cap_trimmed, DISCORD_CHUNK) {
                rest_post(&http, &token, &format!("/channels/{channel_id}/messages"), json!({ "content": part })).await?;
            }
        }
        Ok(())
    }
    .await;
    let note = format!(
        "[file: {filename}]{}",
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("discord", "out", target, target, &note, res.is_ok());
    res
}

async fn send_typing(http: &reqwest::Client, token: &str, channel_id: &str) {
    let _ = http
        .post(format!("{DISCORD_API}/channels/{channel_id}/typing"))
        .header("Authorization", format!("Bot {token}"))
        .send()
        .await;
}

struct ResumeState {
    gateway_url: String,
    session_id: Option<String>,
    seq: Option<u64>,
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    let mut resume = ResumeState {
        gateway_url: DISCORD_GW.to_string(),
        session_id: None,
        seq: None,
    };
    let mut last_token = String::new();
    loop {
        let cfg = Config::load();
        let Some(dcfg) = cfg.discord.filter(|d| d.enabled) else {
            set_runtime("discord", ChannelRuntime::off());
            resume.session_id = None;
            resume.seq = None;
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
        if token != last_token {
            last_token = token.clone();
            resume.session_id = None;
            resume.seq = None;
            resume.gateway_url = DISCORD_GW.to_string();
        }
        set_runtime("discord", ChannelRuntime {
            state: "connecting".to_string(),
            detail: format!("Connecting Gateway for {}...", dcfg.bot_name),
            linked_as: Some(dcfg.bot_name.clone()),
            ..Default::default()
        });
        let fatal = serve_gateway(&sessions, &token, &dcfg, &wake, &mut resume).await;
        let backoff = if fatal { 30 } else { 4 };
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
        }
    }
}

/// Returns `true` if Discord closed with a non-recoverable configuration error (e.g., 4014 Disallowed Intent).
async fn serve_gateway(
    sessions: &Sessions,
    token: &str,
    dcfg: &DiscordConfig,
    wake: &Arc<tokio::sync::Notify>,
    resume: &mut ResumeState,
) -> bool {
    let Ok(http) = client() else { return false };
    let url = if resume.session_id.is_some() && !resume.gateway_url.is_empty() {
        resume.gateway_url.as_str()
    } else {
        DISCORD_GW
    };
    let Ok((ws, _)) = tokio_tungstenite::connect_async(url).await else {
        set_runtime("discord", ChannelRuntime::error("Could not connect to Discord Gateway."));
        resume.session_id = None;
        return false;
    };
    let (mut write, mut read) = ws.split();
    let mut hb_ms = 41_250u64;
    let mut hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
    hb_interval.reset();
    let mut identified = false;
    let mut waiting_ack = false;
    let mut bridge = PeerBridge::for_channel("discord");
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut beats = 0u32;
    // Cache thread_id -> parent_channel_id so threads inherit parent channel allowlist rules.
    let mut thread_parents: HashMap<String, Option<String>> = HashMap::new();
    let mut progress_msgs: HashMap<String, String> = HashMap::new();

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let expected = token.to_string();
                let changed = tokio::task::spawn_blocking(move || {
                    !Config::load().discord.is_some_and(|d| d.enabled) || load_secret("discord").as_deref() != Some(expected.as_str())
                })
                .await
                .unwrap_or(false);
                if changed {
                    return false;
                }
            }
            _ = hb_interval.tick() => {
                if identified {
                    if waiting_ack {
                        // Missed previous Heartbeat ACK -> zombie socket; reconnect & resume.
                        return false;
                    }
                    waiting_ack = true;
                    let hb = json!({ "op": 1, "d": resume.seq });
                    if write.send(WsMsg::Text(hb.to_string().into())).await.is_err() {
                        return false;
                    }
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                if !Config::load().discord.is_some_and(|d| d.enabled) {
                    return false;
                }
                for peer in bridge.busy_peers_needing_typing() {
                    send_typing(&http, token, &peer).await;
                }
                if beats % 12 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            frame = read.next() => {
                let Some(Ok(msg)) = frame else { return false };
                let text = match msg {
                    WsMsg::Text(t) => t.to_string(),
                    WsMsg::Ping(p) => {
                        let _ = write.send(WsMsg::Pong(p)).await;
                        continue;
                    }
                    WsMsg::Close(cf) => {
                        if let Some(code) = cf.map(|f| u16::from(f.code)) {
                            match code {
                                4004 => {
                                    resume.session_id = None;
                                    set_runtime("discord", ChannelRuntime::error("Discord authentication failed (4004): bot token is invalid or revoked."));
                                    return true;
                                }
                                4014 => {
                                    resume.session_id = None;
                                    set_runtime("discord", ChannelRuntime::error("Discord Disallowed Intent (4014): enable Message Content Intent in Discord Developer Portal → Bot → Privileged Gateway Intents."));
                                    return true;
                                }
                                4010 | 4011 | 4012 | 4013 => {
                                    resume.session_id = None;
                                    set_runtime("discord", ChannelRuntime::error(format!("Discord Gateway rejected connection (close code {code}).")));
                                    return true;
                                }
                                _ => {}
                            }
                        }
                        return false;
                    }
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(s) = v.get("s").and_then(Value::as_u64) {
                    resume.seq = Some(s);
                }
                let op = v.get("op").and_then(Value::as_u64).unwrap_or(99);
                match op {
                    10 => {
                        hb_ms = v.pointer("/d/heartbeat_interval").and_then(Value::as_u64).unwrap_or(41_250).max(5_000);
                        hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
                        hb_interval.reset();
                        waiting_ack = false;
                        let auth_frame = if let Some(sid) = &resume.session_id {
                            json!({
                                "op": 6,
                                "d": { "token": token, "session_id": sid, "seq": resume.seq }
                            })
                        } else {
                            json!({
                                "op": 2,
                                "d": {
                                    "token": token,
                                    "intents": INTENTS,
                                    "properties": { "os": std::env::consts::OS, "browser": "lscode", "device": "lscode" }
                                }
                            })
                        };
                        if write.send(WsMsg::Text(auth_frame.to_string().into())).await.is_err() {
                            return false;
                        }
                        identified = true;
                    }
                    11 => {
                        waiting_ack = false;
                    }
                    1 => {
                        let _ = write.send(WsMsg::Text(json!({ "op": 1, "d": resume.seq }).to_string().into())).await;
                    }
                    7 => return false, // Reconnect & resume
                    9 => {
                        // Invalid Session: clear session_id if not resumable
                        if v.get("d").and_then(Value::as_bool) != Some(true) {
                            resume.session_id = None;
                            resume.seq = None;
                        }
                        return false;
                    }
                    0 => {
                        let ev_type = v.get("t").and_then(Value::as_str).unwrap_or("");
                        let d = v.get("d").cloned().unwrap_or(Value::Null);
                        match ev_type {
                            "READY" => {
                                if let Some(sid) = d.get("session_id").and_then(Value::as_str) {
                                    resume.session_id = Some(sid.to_string());
                                }
                                if let Some(rurl) = d.get("resume_gateway_url").and_then(Value::as_str) {
                                    resume.gateway_url = format!("{}/?v=10&encoding=json", rurl.trim_end_matches('/'));
                                }
                                let uname = d.pointer("/user/username").and_then(Value::as_str).unwrap_or(&dcfg.bot_name);
                                set_runtime("discord", ChannelRuntime {
                                    state: "connected".to_string(),
                                    detail: format!("Connected to Discord as {uname}"),
                                    linked_as: Some(uname.to_string()),
                                    ..Default::default()
                                });
                            }
                            "RESUMED" => {
                                set_runtime("discord", ChannelRuntime {
                                    state: "connected".to_string(),
                                    detail: format!("Connected to Discord as {} (resumed)", dcfg.bot_name),
                                    linked_as: Some(dcfg.bot_name.clone()),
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
                                let message_id = d.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                                let is_group = d.get("guild_id").and_then(Value::as_str).is_some();
                                let raw_text = d.get("content").and_then(Value::as_str).unwrap_or("").trim().to_string();
                                let att_refs = extract_discord_attachments(&d);
                                let reply_to = extract_discord_reply(&d);
                                if (raw_text.is_empty() && att_refs.is_empty()) || channel_id.is_empty() {
                                    continue;
                                }
                                let policy_text_raw = if raw_text.is_empty() {
                                    match att_refs.first().map(|a| a.kind) {
                                        Some("image") => "[Photo]".to_string(),
                                        Some("audio") => "[Voice note]".to_string(),
                                        Some("video") => "[Video]".to_string(),
                                        _ => "[File]".to_string(),
                                    }
                                } else {
                                    raw_text.clone()
                                };
                                let mentioned = d.get("mentions")
                                    .and_then(Value::as_array)
                                    .map(|arr| arr.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(dcfg.bot_id.as_str())))
                                    .unwrap_or(false);

                                let cfg = Config::load();
                                let Some(cur) = cfg.discord else { continue };

                                // If message is inside a Discord thread, check parent channel ID against `allowed_groups` too!
                                let mut effective_group_id = channel_id.clone();
                                let mut is_existing_thread = false;
                                if is_group {
                                    let directly_allowed = cur.policy.allowed_groups.iter().any(|g| g.id == channel_id);
                                    if !directly_allowed {
                                        let parent = if let Some(cached) = thread_parents.get(&channel_id) {
                                            cached.clone()
                                        } else {
                                            let p = rest_get(&http, token, &format!("/channels/{channel_id}")).await.ok().and_then(|ch| {
                                                let ch_type = ch.get("type").and_then(Value::as_u64).unwrap_or(0);
                                                if matches!(ch_type, 10 | 11 | 12) {
                                                    ch.get("parent_id").and_then(Value::as_str).map(str::to_string)
                                                } else {
                                                    None
                                                }
                                            });
                                            if thread_parents.len() > 256 {
                                                thread_parents.clear();
                                            }
                                            thread_parents.insert(channel_id.clone(), p.clone());
                                            p
                                        };
                                        if let Some(pid) = parent {
                                            is_existing_thread = true;
                                            if cur.policy.allowed_groups.iter().any(|g| g.id == pid) {
                                                effective_group_id = pid;
                                            }
                                        }
                                    }
                                }

                                let cleaned_for_policy = policy_text_raw
                                    .replace(&format!("<@{}>", cur.bot_id), "")
                                    .replace(&format!("<@!{}>", cur.bot_id), "")
                                    .trim()
                                    .to_string();

                                let has_prompt = bridge.has_pending_prompt(&channel_id);
                                let reply_target = if is_group { channel_id.clone() } else { format!("user:{author_id}") };
                                let decision = check_inbound(
                                    "discord",
                                    &cur.policy,
                                    is_group,
                                    false,
                                    mentioned,
                                    &author_id,
                                    &author_name,
                                    if is_group { Some(effective_group_id.as_str()) } else { None },
                                    &reply_target,
                                    &cleaned_for_policy,
                                    false,
                                    has_prompt,
                                );
                                match decision {
                                    InboundDecision::Allow { stripped_text } => {
                                        // Best-effort instant 👀 reaction so the user immediately sees LS Code received the message.
                                        if !message_id.is_empty() {
                                            let _ = http
                                                .put(format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}/reactions/%F0%9F%91%80/@me"))
                                                .header("Authorization", format!("Bot {token}"))
                                                .header("Content-Length", "0")
                                                .send()
                                                .await;
                                        }
                                        // Optionally spin up a clean Discord thread in guild channels when `thread_replies` is enabled.
                                        let target_channel = if is_group && cur.thread_replies && !is_existing_thread && !message_id.is_empty() && !has_prompt {
                                            let thread_title = crate::tools::clip(&stripped_text, 80);
                                            match rest_post(
                                                &http,
                                                token,
                                                &format!("/channels/{channel_id}/messages/{message_id}/threads"),
                                                json!({ "name": if thread_title.is_empty() { "LS Code Task".to_string() } else { thread_title }, "auto_archive_duration": 1440 }),
                                            )
                                            .await
                                            {
                                                Ok(th) => {
                                                    if let Some(tid) = th.get("id").and_then(Value::as_str) {
                                                        thread_parents.insert(tid.to_string(), Some(channel_id.clone()));
                                                        tid.to_string()
                                                    } else {
                                                        channel_id.clone()
                                                    }
                                                }
                                                Err(_) => channel_id.clone(),
                                            }
                                        } else {
                                            channel_id.clone()
                                        };
                                        // Only download attachments AFTER sender passed inbound policy checks!
                                        let mut attachments = Vec::new();
                                        let mut transcript = None;
                                        if !att_refs.is_empty() {
                                            send_typing(&http, token, &target_channel).await;
                                            for aref in att_refs.iter().take(4) {
                                                match download_discord_attachment(&http, aref).await {
                                                    Ok(att) => {
                                                        if att.kind == "audio" && transcript.is_none() {
                                                            transcript = media::transcribe_audio(&att.path).await;
                                                        }
                                                        attachments.push(att);
                                                    }
                                                    Err(e) => {
                                                        let _ = rest_post(
                                                            &http,
                                                            token,
                                                            &format!("/channels/{target_channel}/messages"),
                                                            json!({ "content": format!("Could not download attachment `{}`: {e}", aref.filename) }),
                                                        )
                                                        .await;
                                                    }
                                                }
                                            }
                                            if attachments.is_empty() && raw_text.is_empty() {
                                                continue;
                                            }
                                        }
                                        let base_prompt = if attachments.is_empty() {
                                            stripped_text
                                        } else {
                                            let caption = if raw_text.is_empty() { "" } else { stripped_text.as_str() };
                                            compose_prompt_with_attachments(caption, &attachments, transcript.as_deref())
                                        };
                                        let final_prompt = match reply_to {
                                            Some((ref who, ref quoted)) => prepend_quoted_reply(&base_prompt, who.as_deref(), quoted),
                                            None => base_prompt,
                                        };
                                        record_log("discord", "in", &author_id, &author_name, &final_prompt, true);
                                        let is_owner = is_dm_owner("discord", &cur.policy, is_group, false, &author_id);
                                        let outs = bridge
                                            .handle_message(sessions, &target_channel, &final_prompt, &cur.policy, None, is_owner)
                                            .await;
                                        dispatch_discord_outs(&http, token, &mut progress_msgs, outs).await;
                                    }
                                    InboundDecision::PairRequired { code, send_notice, .. } => {
                                        record_log("discord", "blocked", &author_id, &author_name, &format!("Pairing required ({code})"), false);
                                        if send_notice {
                                            let _ = rest_post(
                                                &http,
                                                token,
                                                &format!("/channels/{channel_id}/messages"),
                                                json!({ "content": format!("Approval required before chatting with LS Code.\nPairing code: `{code}`\nApprove in LS Code → Channels → Discord.") }),
                                            )
                                            .await;
                                        }
                                    }
                                    InboundDecision::Drop(_) => {}
                                }
                            }
                            "INTERACTION_CREATE" => {
                                // Only handle Message Component (Button) interactions (type == 3).
                                if d.get("type").and_then(Value::as_u64) != Some(3) {
                                    continue;
                                }
                                let iid = d.get("id").and_then(Value::as_str).unwrap_or("");
                                let itoken = d.get("token").and_then(Value::as_str).unwrap_or("");
                                let custom_id = d.pointer("/data/custom_id").and_then(Value::as_str).unwrap_or("");
                                let channel_id = d.get("channel_id").and_then(Value::as_str).unwrap_or("");
                                let is_group = d.get("guild_id").and_then(Value::as_str).is_some();
                                let uid = d.pointer("/member/user/id")
                                    .or_else(|| d.pointer("/user/id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let cfg = Config::load();
                                let parent_id = thread_parents.get(channel_id).and_then(|p| p.as_deref());
                                let allowed = cfg.discord.as_ref().is_some_and(|c| {
                                    c.policy.dm_policy == DmPolicy::Open
                                        || c.policy.allowed_senders.iter().any(|s| s.id == uid)
                                        || (is_group
                                            && c.policy.allowed_groups.iter().any(|g| {
                                                g.id == channel_id || parent_id == Some(g.id.as_str())
                                            }))
                                });
                                if !allowed {
                                    // Ephemeral refusal: NEVER wipe original prompt/buttons for unauthorized clickers!
                                    let _ = http
                                        .post(format!("{DISCORD_API}/interactions/{iid}/{itoken}/callback"))
                                        .json(&json!({
                                            "type": 4,
                                            "data": { "content": "You are not authorized to answer this prompt.", "flags": 64 }
                                        }))
                                        .send()
                                        .await;
                                } else {
                                    let note = bridge.handle_button(sessions, channel_id, custom_id);
                                    let orig = d.pointer("/message/content").and_then(Value::as_str).unwrap_or("");
                                    let updated = crate::tools::clip(&format!("{orig}\n\n*→ {note}*"), 1950);
                                    let _ = http
                                        .post(format!("{DISCORD_API}/interactions/{iid}/{itoken}/callback"))
                                        .json(&json!({
                                            "type": 7,
                                            "data": { "content": updated, "components": [] }
                                        }))
                                        .send()
                                        .await;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { return false };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_discord_outs(&http, token, &mut progress_msgs, outs).await;
            }
        }
    }
}

struct DiscordAttachmentRef {
    url: String,
    filename: String,
    mime: String,
    size: u64,
    kind: &'static str,
}

fn extract_discord_attachments(d: &Value) -> Vec<DiscordAttachmentRef> {
    let Some(arr) = d.get("attachments").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|a| {
            let url = a.get("url").and_then(Value::as_str)?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            let filename = a
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or("attachment.bin")
                .to_string();
            let mime = a
                .get("content_type")
                .and_then(Value::as_str)
                .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
                .unwrap_or_else(|| guess_mime(Path::new(&filename)).to_string());
            let size = a.get("size").and_then(Value::as_u64).unwrap_or(0);
            let kind = if mime.starts_with("image/") {
                "image"
            } else if mime.starts_with("audio/") {
                "audio"
            } else if mime.starts_with("video/") {
                "video"
            } else {
                classify_path(Path::new(&filename))
            };
            Some(DiscordAttachmentRef { url, filename, mime, size, kind })
        })
        .collect()
}

fn extract_discord_reply(d: &Value) -> Option<(Option<String>, String)> {
    let r = d.get("referenced_message")?;
    if r.is_null() {
        return None;
    }
    let mut quoted = r.get("content").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if quoted.is_empty() {
        let atts = extract_discord_attachments(r);
        if let Some(first) = atts.first() {
            quoted = match first.kind {
                "image" => "[Photo]".to_string(),
                "audio" => "[Voice note]".to_string(),
                "video" => "[Video]".to_string(),
                _ => format!("[File: {}]", first.filename),
            };
        }
    }
    if quoted.is_empty() {
        return None;
    }
    let who = r
        .pointer("/author/global_name")
        .and_then(Value::as_str)
        .or_else(|| r.pointer("/author/username").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((who, quoted))
}

async fn download_discord_attachment(http: &reqwest::Client, aref: &DiscordAttachmentRef) -> Result<InboundAttachment, String> {
    if aref.size as usize > MAX_MEDIA_BYTES {
        return Err(format!(
            "too large ({}, max {})",
            media::format_size(aref.size),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let res = http
        .get(&aref.url)
        .send()
        .await
        .map_err(|_| "could not download Discord attachment".to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| "failed reading Discord attachment".to_string())?;
    let saved = media::save_inbound("discord", &aref.filename, &aref.mime, &bytes)?;
    let saved_name = saved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&aref.filename)
        .to_string();
    Ok(InboundAttachment {
        kind: aref.kind.to_string(),
        path: saved,
        filename: saved_name,
        mime: aref.mime.clone(),
        size: bytes.len() as u64,
    })
}

async fn clear_discord_progress(http: &reqwest::Client, token: &str, progress_msgs: &mut HashMap<String, String>, peer: &str) {
    if let Some(mid) = progress_msgs.remove(peer) {
        rest_delete(http, token, &format!("/channels/{peer}/messages/{mid}")).await;
    }
}

async fn dispatch_discord_outs(
    http: &reqwest::Client,
    token: &str,
    progress_msgs: &mut HashMap<String, String>,
    outs: Vec<OutMsg>,
) {
    for msg in outs {
        match msg {
            OutMsg::Typing { peer, on } if on => send_typing(http, token, &peer).await,
            OutMsg::Typing { peer, .. } => {
                clear_discord_progress(http, token, progress_msgs, &peer).await;
            }
            OutMsg::Progress { peer, text } => {
                let clipped = crate::tools::clip(&text, DISCORD_CHUNK);
                if let Some(mid) = progress_msgs.get(&peer).cloned() {
                    if rest_patch(http, token, &format!("/channels/{peer}/messages/{mid}"), json!({ "content": clipped })).await.is_err() {
                        progress_msgs.remove(&peer);
                    }
                } else if let Ok(res) = rest_post(http, token, &format!("/channels/{peer}/messages"), json!({ "content": clipped })).await {
                    if let Some(mid) = res.get("id").and_then(Value::as_str) {
                        progress_msgs.insert(peer, mid.to_string());
                    }
                }
            }
            OutMsg::Text { peer, text } | OutMsg::Answer { peer, text } => {
                clear_discord_progress(http, token, progress_msgs, &peer).await;
                for part in chunks(&text, DISCORD_CHUNK) {
                    let ok = rest_post(http, token, &format!("/channels/{peer}/messages"), json!({ "content": part })).await.is_ok();
                    record_log("discord", "out", &peer, &peer, &part, ok);
                }
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                clear_discord_progress(http, token, progress_msgs, &peer).await;
                let det = if detail.is_empty() { String::new() } else { format!("\n```\n{}\n```", crate::tools::clip(&detail, 1200)) };
                let content = crate::tools::clip(&format!("**{title}**\n{summary}{det}"), 1950);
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
                        "content": content,
                        "components": [{ "type": 1, "components": btns }]
                    }),
                )
                .await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
                clear_discord_progress(http, token, progress_msgs, &peer).await;
                let content = crate::tools::clip(
                    &format!("{question}\n*(Pick a button or type your own reply.)*"),
                    1950,
                );
                let body = if options.is_empty() {
                    json!({ "content": content })
                } else {
                    let btns: Vec<Value> = options
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(i, o)| json!({ "type": 2, "style": 2, "label": crate::tools::clip(o, 75), "custom_id": format!("q:{session_id}:{qid}:{i}") }))
                        .collect();
                    json!({ "content": content, "components": [{ "type": 1, "components": btns }] })
                };
                let _ = rest_post(http, token, &format!("/channels/{peer}/messages"), body).await;
            }
            OutMsg::GoalReview { peer, session_id, perm_id, criteria } => {
                clear_discord_progress(http, token, progress_msgs, &peer).await;
                let list: String = criteria.iter().map(|c| format!("- {c}\n")).collect();
                let content = crate::tools::clip(&format!("**Goal Criteria**\n{list}"), 1950);
                let btns = vec![
                    json!({ "type": 2, "style": 3, "label": "Start Goal", "custom_id": format!("{session_id}:{perm_id}:once") }),
                    json!({ "type": 2, "style": 4, "label": "Cancel", "custom_id": format!("{session_id}:{perm_id}:deny") }),
                ];
                let _ = rest_post(
                    http,
                    token,
                    &format!("/channels/{peer}/messages"),
                    json!({ "content": content, "components": [{ "type": 1, "components": btns }] }),
                )
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_discord_attachments_and_quoted_reply() {
        let d = json!({
            "content": "Fix this crash",
            "attachments": [
                { "url": "https://cdn.discordapp.com/attachments/1/2/bug.png", "filename": "bug.png", "content_type": "image/png; charset=utf-8", "size": 2048 },
                { "url": "https://cdn.discordapp.com/attachments/1/3/voice-message.ogg", "filename": "voice-message.ogg", "content_type": "audio/ogg", "size": 8192 },
                { "url": "https://cdn.discordapp.com/attachments/1/4/trace.log", "filename": "trace.log", "size": 512 }
            ],
            "referenced_message": {
                "content": "Build failed in parser.rs:14",
                "author": { "global_name": "Sam", "username": "samdev" }
            }
        });
        let atts = extract_discord_attachments(&d);
        assert_eq!(atts.len(), 3);
        assert_eq!((atts[0].kind, atts[0].mime.as_str()), ("image", "image/png"));
        assert_eq!(atts[1].kind, "audio");
        assert_eq!(atts[2].kind, "document");

        let (who, q) = extract_discord_reply(&d).unwrap();
        assert_eq!(who.as_deref(), Some("Sam"));
        assert_eq!(q, "Build failed in parser.rs:14");
    }
}
