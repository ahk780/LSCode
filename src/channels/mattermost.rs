//! Mattermost Bot two-way channel using Mattermost WebSocket (`/api/v4/websocket`)
//! + REST API v4 (`/api/v4/posts`) with auth confirmation, keepalive pings, bot/system
//! filtering, direct-message creation (`user:<id>`), and threaded replies.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, MultipartBody, classify_path,
    compose_prompt_with_attachments, guess_mime,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, MattermostConfig, check_inbound,
    delete_secret, is_dm_owner, load_secret, record_log, save_secret, set_runtime, strip_mention_ci,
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

async fn post_mm_id(http: &reqwest::Client, server_url: &str, token: &str, peer: &str, text: &str) -> Result<Option<String>, String> {
    let (channel_id, root_id) = match peer.split_once('|') {
        Some((c, r)) => (c, Some(r)),
        None => (peer, None),
    };
    let mut last_id = None;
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
        if let Ok(v) = res.json::<Value>().await {
            if let Some(id) = v.get("id").and_then(Value::as_str) {
                last_id = Some(id.to_string());
            }
        }
    }
    Ok(last_id)
}

async fn post_mm(http: &reqwest::Client, server_url: &str, token: &str, peer: &str, text: &str) -> Result<(), String> {
    post_mm_id(http, server_url, token, peer, text).await.map(|_| ())
}

async fn update_mm_post(http: &reqwest::Client, server_url: &str, token: &str, post_id: &str, text: &str) -> Result<(), String> {
    let res = http
        .put(format!("{server_url}/api/v4/posts/{post_id}"))
        .bearer_auth(token)
        .json(&json!({ "id": post_id, "message": crate::tools::clip(text, MM_CHUNK) }))
        .send()
        .await
        .map_err(|_| "Could not reach Mattermost server".to_string())?;
    if !res.status().is_success() {
        return Err(format!("Mattermost post update failed (HTTP {}).", res.status().as_u16()));
    }
    Ok(())
}

async fn delete_mm_post(http: &reqwest::Client, server_url: &str, token: &str, post_id: &str) {
    let _ = http
        .delete(format!("{server_url}/api/v4/posts/{post_id}"))
        .bearer_auth(token)
        .send()
        .await;
}

async fn send_typing(http: &reqwest::Client, server_url: &str, token: &str, peer: &str) {
    let (channel_id, root_id) = match peer.split_once('|') {
        Some((c, r)) => (c, Some(r)),
        None => (peer, None),
    };
    let mut body = json!({ "channel_id": channel_id });
    if let Some(r) = root_id {
        body["parent_id"] = json!(r);
    }
    let _ = http
        .post(format!("{server_url}/api/v4/users/me/typing"))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await;
}

async fn resolve_mm_channel(http: &reqwest::Client, mcfg: &MattermostConfig, token: &str, target: &str) -> Result<(String, Option<String>), String> {
    let t = target.trim();
    if let Some(uid) = t.strip_prefix("user:").or_else(|| t.strip_prefix("dm:")) {
        let dm = http
            .post(format!("{}/api/v4/channels/direct", mcfg.server_url))
            .bearer_auth(token)
            .json(&json!([mcfg.user_id, uid.trim()]))
            .send()
            .await
            .map_err(|_| "Could not reach Mattermost server".to_string())?;
        if !dm.status().is_success() {
            return Err(format!("Could not open Mattermost DM channel (HTTP {}).", dm.status().as_u16()));
        }
        let v: Value = dm.json().await.map_err(|_| "Invalid Mattermost DM response.".to_string())?;
        let cid = v
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Mattermost DM response missing channel id.".to_string())?
            .to_string();
        Ok((cid, None))
    } else if let Some((c, r)) = t.split_once('|') {
        Ok((c.to_string(), Some(r.to_string())))
    } else {
        Ok((t.to_string(), None))
    }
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
        let (channel_id, root_id) = resolve_mm_channel(&http, &mcfg, &token, target).await?;
        let peer = match root_id {
            Some(r) => format!("{channel_id}|{r}"),
            None => channel_id,
        };
        post_mm(&http, &mcfg.server_url, &token, &peer, text).await
    }
    .await;
    record_log("mattermost", "out", target, target, text, res.is_ok());
    res
}

/// Uploads a local image, audio, video, or file (up to 15 MB) to Mattermost via `/api/v4/files`.
pub async fn send_file_to(target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let cfg = Config::load();
    let mcfg = cfg.mattermost.ok_or_else(|| "Mattermost is not connected.".to_string())?;
    let token = tokio::task::spawn_blocking(|| load_secret("mattermost"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Mattermost token missing from keychain.".to_string())?;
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
        let (channel_id, root_id) = resolve_mm_channel(&http, &mcfg, &token, target).await?;
        let mut mp = MultipartBody::new();
        mp.add_text("channel_id", &channel_id);
        mp.add_file("files", &filename, mime, &bytes);
        let (ct, body) = mp.finish();
        let up = http
            .post(format!("{}/api/v4/files", mcfg.server_url))
            .bearer_auth(&token)
            .header("Content-Type", ct)
            .body(body)
            .send()
            .await
            .map_err(|_| "Could not upload file to Mattermost.".to_string())?;
        if !up.status().is_success() {
            return Err(format!("Mattermost file upload failed (HTTP {}).", up.status().as_u16()));
        }
        let up_v: Value = up.json().await.map_err(|_| "Invalid Mattermost upload response.".to_string())?;
        let file_id = up_v
            .pointer("/file_infos/0/id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Mattermost upload response missing file id.".to_string())?;
        let cap = caption.trim();
        let inline = cap.chars().count() <= MM_CHUNK;
        let mut post_body = json!({
            "channel_id": channel_id,
            "message": if inline { cap } else { "" },
            "file_ids": [file_id],
        });
        if let Some(ref r) = root_id {
            post_body["root_id"] = json!(r);
        }
        let p = http
            .post(format!("{}/api/v4/posts", mcfg.server_url))
            .bearer_auth(&token)
            .json(&post_body)
            .send()
            .await
            .map_err(|_| "Could not create Mattermost post.".to_string())?;
        if !p.status().is_success() {
            return Err(format!("Mattermost post failed (HTTP {}).", p.status().as_u16()));
        }
        if !inline {
            let peer = match root_id {
                Some(r) => format!("{channel_id}|{r}"),
                None => channel_id,
            };
            post_mm(&http, &mcfg.server_url, &token, &peer, cap).await?;
        }
        Ok(())
    }
    .await;
    let note = format!(
        "[file: {filename}]{}",
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("mattermost", "out", target, target, &note, res.is_ok());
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
    let mut bridge = PeerBridge::for_channel("mattermost");
    let mut progress_msgs: HashMap<String, String> = HashMap::new();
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
                        let raw_text = post.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        let file_ids = extract_mm_file_ids(&post);
                        if (raw_text.is_empty() && file_ids.is_empty()) || channel_id.is_empty() {
                            continue;
                        }
                        let text = if raw_text.is_empty() { "[File]".to_string() } else { raw_text.clone() };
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
                                let mut attachments = Vec::new();
                                let mut transcript = None;
                                if !file_ids.is_empty() {
                                    send_typing(&http, &cur.server_url, token, &peer).await;
                                    for fid in file_ids.iter().take(4) {
                                        match download_mm_file(&http, &cur.server_url, token, fid).await {
                                            Ok(att) => {
                                                if att.kind == "audio" && transcript.is_none() {
                                                    transcript = media::transcribe_audio(&att.path).await;
                                                }
                                                attachments.push(att);
                                            }
                                            Err(e) => {
                                                let _ = post_mm(&http, &cur.server_url, token, &peer, &format!("Could not download attachment: {e}")).await;
                                            }
                                        }
                                    }
                                    if attachments.is_empty() && raw_text.is_empty() {
                                        continue;
                                    }
                                }
                                let final_prompt = if attachments.is_empty() {
                                    stripped_text
                                } else {
                                    let caption = if raw_text.is_empty() { "" } else { stripped_text.as_str() };
                                    compose_prompt_with_attachments(caption, &attachments, transcript.as_deref())
                                };
                                record_log("mattermost", "in", &uid, &sender_name, &final_prompt, true);
                                let is_owner = is_dm_owner("mattermost", &cur.policy, is_group, false, &uid);
                                let outs = bridge.handle_message(sessions, &peer, &final_prompt, &cur.policy, None, is_owner).await;
                                dispatch_mm_outs(&http, &cur.server_url, token, &mut progress_msgs, outs).await;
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
                dispatch_mm_outs(&http, &mcfg.server_url, token, &mut progress_msgs, outs).await;
            }
        }
    }
}

fn extract_mm_file_ids(post: &Value) -> Vec<String> {
    post.get("file_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

async fn download_mm_file(http: &reqwest::Client, server_url: &str, token: &str, file_id: &str) -> Result<InboundAttachment, String> {
    let info_res = http
        .get(format!("{server_url}/api/v4/files/{file_id}/info"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "could not fetch Mattermost file info".to_string())?;
    let info: Value = if info_res.status().is_success() {
        info_res.json().await.unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let size = info.get("size").and_then(Value::as_u64).unwrap_or(0);
    if size as usize > MAX_MEDIA_BYTES {
        return Err(format!(
            "too large ({}, max {})",
            media::format_size(size),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let filename = info
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment.bin")
        .to_string();
    let mime = info
        .get("mime_type")
        .and_then(Value::as_str)
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
        .unwrap_or_else(|| guess_mime(Path::new(&filename)).to_string());
    let kind = if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("video/") {
        "video"
    } else {
        classify_path(Path::new(&filename))
    };

    let res = http
        .get(format!("{server_url}/api/v4/files/{file_id}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "could not download Mattermost file".to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| "failed reading Mattermost file".to_string())?;
    let saved = media::save_inbound("mattermost", &filename, &mime, &bytes)?;
    let saved_name = saved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&filename)
        .to_string();
    Ok(InboundAttachment {
        kind: kind.to_string(),
        path: saved,
        filename: saved_name,
        mime,
        size: bytes.len() as u64,
    })
}

async fn clear_mm_progress(http: &reqwest::Client, server_url: &str, token: &str, progress_msgs: &mut HashMap<String, String>, peer: &str) {
    if let Some(pid) = progress_msgs.remove(peer) {
        delete_mm_post(http, server_url, token, &pid).await;
    }
}

async fn dispatch_mm_outs(
    http: &reqwest::Client,
    server_url: &str,
    token: &str,
    progress_msgs: &mut HashMap<String, String>,
    outs: Vec<OutMsg>,
) {
    for msg in outs {
        match &msg {
            OutMsg::Typing { peer, on } if *on => send_typing(http, server_url, token, peer).await,
            OutMsg::Typing { peer, .. } => {
                clear_mm_progress(http, server_url, token, progress_msgs, peer).await;
            }
            OutMsg::Progress { peer, text } => {
                if let Some(pid) = progress_msgs.get(peer).cloned() {
                    if update_mm_post(http, server_url, token, &pid, text).await.is_err() {
                        progress_msgs.remove(peer);
                    }
                } else if let Ok(Some(pid)) = post_mm_id(http, server_url, token, peer, text).await {
                    progress_msgs.insert(peer.clone(), pid);
                }
            }
            _ => {
                let peer = msg.peer().to_string();
                clear_mm_progress(http, server_url, token, progress_msgs, &peer).await;
                if let Some(body) = format_text_prompt(&msg) {
                    let ok = post_mm(http, server_url, token, &peer, &body).await.is_ok();
                    record_log("mattermost", "out", &peer, &peer, &body, ok);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mattermost_file_ids() {
        let post = json!({ "message": "", "file_ids": ["f1abc", "f2def", ""] });
        assert_eq!(extract_mm_file_ids(&post), vec!["f1abc", "f2def"]);
        assert!(extract_mm_file_ids(&json!({ "message": "hi" })).is_empty());
    }
}
