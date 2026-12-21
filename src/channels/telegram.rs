//! Telegram Bot two-way channel (supports multi-sender allowlists, pairing codes, groups,
//! inline keyboard buttons for permissions/questions, and outbound AI messages).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, MultipartBody, classify_path,
    compose_prompt_with_attachments, guess_mime, markdown_to_tg_html,
};
use super::session_bridge::{HELP, OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, PAIR_SECS, Telegram,
    check_inbound, delete_secret, is_dm_owner, load_secret, now, record_log, save_secret,
    set_runtime, strip_mention_ci, update_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const TG_CHUNK: usize = 3900;

pub struct Tg {
    http: reqwest::Client,
    base: String,
    file_base: String,
}

impl Tg {
    pub fn new(token: &str) -> Result<Tg, String> {
        let api = std::env::var("LSCODE_TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".to_string());
        let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 20, None, Some(60))
            .map_err(|e| e.to_string())?;
        let root = api.trim_end_matches('/');
        Ok(Tg {
            http,
            base: format!("{root}/bot{token}"),
            file_base: format!("{root}/file/bot{token}"),
        })
    }

    async fn call(&self, method: &str, body: Value) -> Result<Value, String> {
        let res = self
            .http
            .post(format!("{}/{method}", self.base))
            .json(&body)
            .send()
            .await
            .map_err(|_| "could not reach Telegram".to_string())?;
        let status = res.status().as_u16();
        let v: Value = res
            .json()
            .await
            .map_err(|_| format!("Telegram returned unreadable HTTP {status}"))?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let desc = v
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Telegram refused the request");
            Err(format!("HTTP {status}: {desc}"))
        }
    }

    pub async fn say_str(&self, chat: &str, text: &str) -> Result<(), String> {
        for part in chunks(text, TG_CHUNK) {
            let html = markdown_to_tg_html(&part);
            let html_res = self
                .call(
                    "sendMessage",
                    json!({ "chat_id": chat, "text": html, "parse_mode": "HTML", "disable_web_page_preview": true }),
                )
                .await;
            if html_res.is_err() {
                self.call("sendMessage", json!({ "chat_id": chat, "text": part, "disable_web_page_preview": true }))
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn send_file(&self, chat: &str, path: &Path, caption: &str) -> Result<(), String> {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("Could not read file {}: {e}", path.display()))?;
        if bytes.is_empty() {
            return Err("File is empty.".to_string());
        }
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "File is too large ({}, max {}).",
                media::format_size(bytes.len() as u64),
                media::format_size(MAX_MEDIA_BYTES as u64)
            ));
        }
        let kind = classify_path(path);
        let (method, field) = match kind {
            "image" => ("sendPhoto", "photo"),
            "audio" => ("sendAudio", "audio"),
            "video" => ("sendVideo", "video"),
            _ => ("sendDocument", "document"),
        };
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin")
            .to_string();
        let mime = guess_mime(path);
        let cap_trimmed = caption.trim();
        let cap_short: String = cap_trimmed.chars().take(1000).collect();

        let mut mp = MultipartBody::new();
        mp.add_text("chat_id", chat);
        if !cap_short.is_empty() {
            mp.add_text("caption", &cap_short);
        }
        mp.add_file(field, &filename, mime, &bytes);
        let (content_type, body) = mp.finish();

        let res = self
            .http
            .post(format!("{}/{method}", self.base))
            .header("Content-Type", content_type)
            .body(body)
            .send()
            .await
            .map_err(|_| "could not reach Telegram".to_string())?;
        let status = res.status().as_u16();
        let v: Value = res
            .json()
            .await
            .map_err(|_| format!("Telegram returned unreadable HTTP {status}"))?;
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            let desc = v
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Telegram refused the file upload");
            return Err(format!("HTTP {status}: {desc}"));
        }
        if cap_trimmed.chars().count() > 1000 {
            let _ = self.say_str(chat, cap_trimmed).await;
        }
        Ok(())
    }

    /// Sends an audio reply as a native Telegram voice-note bubble (`sendVoice` for OGG Opus, `sendAudio` fallback).
    pub async fn send_voice(&self, chat: &str, path: &Path, mime: &str, is_ogg: bool) -> Result<(), String> {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("Could not read voice file {}: {e}", path.display()))?;
        if bytes.is_empty() || bytes.len() > MAX_MEDIA_BYTES {
            return Err("Voice note size is out of bounds.".to_string());
        }
        let (method, field) = if is_ogg { ("sendVoice", "voice") } else { ("sendAudio", "audio") };
        let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("voice.ogg");
        let mut mp = MultipartBody::new();
        mp.add_text("chat_id", chat);
        mp.add_file(field, filename, mime, &bytes);
        let (content_type, body) = mp.finish();
        let res = self
            .http
            .post(format!("{}/{method}", self.base))
            .header("Content-Type", content_type)
            .body(body)
            .send()
            .await
            .map_err(|_| "could not reach Telegram".to_string())?;
        let status = res.status().as_u16();
        let v: Value = res.json().await.map_err(|_| format!("Telegram returned HTTP {status}"))?;
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(v.get("description").and_then(Value::as_str).unwrap_or("Telegram voice send failed").to_string());
        }
        Ok(())
    }

    async fn download_file(&self, file_id: &str, orig_name: &str, mime: &str, kind: &str) -> Result<InboundAttachment, String> {
        let info = self.call("getFile", json!({ "file_id": file_id })).await?;
        let fsize = info.get("file_size").and_then(Value::as_u64).unwrap_or(0);
        if fsize as usize > MAX_MEDIA_BYTES {
            return Err(format!(
                "Telegram file is too large ({}, max {}).",
                media::format_size(fsize),
                media::format_size(MAX_MEDIA_BYTES as u64)
            ));
        }
        let file_path = info
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Telegram did not provide a download path for this file.".to_string())?;
        let res = self
            .http
            .get(format!("{}/{file_path}", self.file_base))
            .send()
            .await
            .map_err(|_| "could not download Telegram attachment".to_string())?;
        if !res.status().is_success() {
            return Err(format!("Telegram file download returned HTTP {}", res.status().as_u16()));
        }
        let bytes = res
            .bytes()
            .await
            .map_err(|_| "failed reading Telegram attachment bytes".to_string())?;
        let saved = media::save_inbound("telegram", orig_name, mime, &bytes)?;
        let saved_name = saved
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(orig_name)
            .to_string();
        Ok(InboundAttachment {
            kind: kind.to_string(),
            path: saved,
            filename: saved_name,
            mime: mime.to_string(),
            size: bytes.len() as u64,
        })
    }

    async fn ask(&self, chat: &str, text: &str, buttons: Vec<(&str, String)>) {
        let row: Vec<Value> = buttons
            .into_iter()
            .map(|(label, data)| json!({ "text": label, "callback_data": data }))
            .collect();
        let text: String = text.chars().take(TG_CHUNK).collect();
        let _ = self
            .call(
                "sendMessage",
                json!({ "chat_id": chat, "text": text, "reply_markup": { "inline_keyboard": [row] } }),
            )
            .await;
    }
}

/// Checks the bot token, saves it in OS keychain, and returns `(bot_username, pairing_code)`.
pub async fn connect(token: &str, folder: &Path) -> Result<(String, String), String> {
    let token = token.trim();
    if !token.contains(':') || token.len() < 20 {
        return Err("That does not look like a Telegram bot token. @BotFather gives one like 123456789:AAE... when you run /newbot.".to_string());
    }
    let me = Tg::new(token)?
        .call("getMe", json!({}))
        .await
        .map_err(|e| format!("Telegram did not accept that token ({e})."))?;
    let bot = me.get("username").and_then(Value::as_str).unwrap_or("your_bot").to_string();
    save_secret("telegram", token)?;
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    let mut cfg = Config::load();
    let mut policy = cfg
        .telegram
        .as_ref()
        .map(|t| t.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.telegram = Some(Telegram {
        bot: bot.clone(),
        chat_id: None,
        chat_name: None,
        folder: folder.display().to_string(),
        pair_code: Some(code.clone()),
        pair_expires: now() + PAIR_SECS,
        enabled: true,
        policy,
    });
    cfg.save()?;
    Ok((bot, code))
}

pub fn new_code() -> Result<(String, String), String> {
    let mut cfg = Config::load();
    let t = cfg.telegram.as_mut().ok_or("Connect a Telegram bot first.")?;
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    t.pair_code = Some(code.clone());
    t.pair_expires = now() + PAIR_SECS;
    let bot = t.bot.clone();
    cfg.save()?;
    Ok((bot, code))
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.telegram.take().is_some();
    delete_secret("telegram");
    cfg.save()?;
    Ok(had)
}

pub async fn send_to(chat_id: &str, text: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("telegram"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Telegram is not connected.".to_string())?;
    let tg = Tg::new(&token)?;
    let res = tg.say_str(chat_id, text).await;
    record_log("telegram", "out", chat_id, chat_id, text, res.is_ok());
    res
}

pub async fn send_file_to(chat_id: &str, path: &Path, caption: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("telegram"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Telegram is not connected.".to_string())?;
    let tg = Tg::new(&token)?;
    let res = tg.send_file(chat_id, path, caption).await;
    let label = format!(
        "[file: {}]{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("telegram", "out", chat_id, chat_id, &label, res.is_ok());
    res
}

pub async fn send_voice_to(chat_id: &str, path: &Path, mime: &str, is_ogg: bool) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("telegram"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Telegram is not connected.".to_string())?;
    let tg = Tg::new(&token)?;
    let _ = tg.call("sendChatAction", json!({ "chat_id": chat_id, "action": "record_voice" })).await;
    tg.send_voice(chat_id, path, mime, is_ogg).await
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(tcfg) = cfg.telegram.filter(|t| t.enabled) else {
            set_runtime("telegram", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        let token = tokio::task::spawn_blocking(|| load_secret("telegram")).await.ok().flatten();
        let Some(token) = token else {
            set_runtime("telegram", ChannelRuntime::error("Telegram bot token missing from keychain."));
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        let Ok(tg) = Tg::new(&token) else {
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        };
        set_runtime("telegram", ChannelRuntime {
            state: "connected".to_string(),
            detail: format!("Listening as @{}", tcfg.bot),
            linked_as: Some(format!("@{}", tcfg.bot)),
            ..Default::default()
        });
        serve_bot(&sessions, Arc::new(tg), &token, &tcfg.bot, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

fn tg_bot_commands_payload() -> Value {
    json!({
        "commands": [
            { "command": "new", "description": "Start a fresh coding session" },
            { "command": "model", "description": "Switch AI model or list models" },
            { "command": "effort", "description": "Set reasoning effort (low/medium/high/max)" },
            { "command": "mode", "description": "Set permission mode (ask/auto-edit/plan/full)" },
            { "command": "short", "description": "Toggle short concise replies" },
            { "command": "goal", "description": "Start a verified multi-step goal" },
            { "command": "repeat", "description": "Auto-repeat a prompt after each turn" },
            { "command": "cd", "description": "Change project working folder" },
            { "command": "pwd", "description": "Show current working folder" },
            { "command": "diff", "description": "Show git status and diff stat" },
            { "command": "sessions", "description": "List recent sessions" },
            { "command": "use", "description": "Switch to a session by number or id" },
            { "command": "resume", "description": "Resume a saved conversation" },
            { "command": "rename", "description": "Rename the active conversation" },
            { "command": "undo", "description": "Undo file edits from last turn" },
            { "command": "rewind", "description": "Rewind to any earlier checkpoint" },
            { "command": "compact", "description": "Summarize context to free tokens" },
            { "command": "crew", "description": "List, start, stop, or approve crews" },
            { "command": "schedule", "description": "List, run, or manage scheduled tasks" },
            { "command": "cost", "description": "Show active session tokens and cost" },
            { "command": "status", "description": "Show active session status" },
            { "command": "stop", "description": "Stop the current task" },
            { "command": "help", "description": "Show all mobile cockpit commands" }
        ]
    })
}

async fn serve_bot(sessions: &Sessions, tg: Arc<Tg>, token: &str, bot_name: &str, wake: &Arc<tokio::sync::Notify>) {
    // Register native `/` slash command menu in Telegram (non-blocking).
    {
        let tg_cmd = tg.clone();
        tokio::spawn(async move {
            let _ = tg_cmd.call("setMyCommands", tg_bot_commands_payload()).await;
        });
    }
    let (up_tx, mut up_rx) = mpsc::unbounded_channel::<Value>();
    let poller = {
        let tg = tg.clone();
        let bot = bot_name.to_string();
        tokio::spawn(async move {
            let mut offset = 0i64;
            let mut wait = 2u64;
            let mut had_err = false;
            loop {
                match tg
                    .call("getUpdates", json!({ "offset": offset, "timeout": 25, "allowed_updates": ["message", "callback_query"] }))
                    .await
                {
                    Ok(Value::Array(list)) => {
                        wait = 2;
                        if had_err {
                            had_err = false;
                            set_runtime("telegram", ChannelRuntime {
                                state: "connected".to_string(),
                                detail: format!("Listening as @{bot}"),
                                linked_as: Some(format!("@{bot}")),
                                ..Default::default()
                            });
                        }
                        for u in list {
                            offset = offset.max(u.get("update_id").and_then(Value::as_i64).unwrap_or(0) + 1);
                            if up_tx.send(u).is_err() {
                                return;
                            }
                        }
                    }
                    Ok(_) => {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    Err(e) => {
                        had_err = true;
                        let msg = if e.contains("401") {
                            "Telegram bot token was revoked or invalid (401). Reconnect your bot.".to_string()
                        } else if e.contains("409") {
                            "Conflict (409): another bot instance or webhook is using this token.".to_string()
                        } else {
                            format!("Telegram polling error: {e}")
                        };
                        set_runtime("telegram", ChannelRuntime::error(msg));
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(60);
                    }
                }
            }
        })
    };

    let mut bridge = PeerBridge::for_channel("telegram");
    let mut progress_msgs: HashMap<String, i64> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(4));
    let mut last_cfg_stamp = std::fs::metadata(Config::path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut beats = 0u32;

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let expected = token.to_string();
                let changed = tokio::task::spawn_blocking(move || {
                    !Config::load().telegram.is_some_and(|t| t.enabled) || load_secret("telegram").as_deref() != Some(expected.as_str())
                })
                .await
                .unwrap_or(false);
                if changed {
                    break;
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                let stamp = std::fs::metadata(Config::path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
                let cfg_changed = stamp != last_cfg_stamp;
                if cfg_changed {
                    last_cfg_stamp = stamp;
                }
                if cfg_changed || beats % 8 == 0 {
                    let expected = token.to_string();
                    let changed = tokio::task::spawn_blocking(move || {
                        !Config::load().telegram.is_some_and(|t| t.enabled) || load_secret("telegram").as_deref() != Some(expected.as_str())
                    })
                    .await
                    .unwrap_or(false);
                    if changed {
                        break;
                    }
                }
                for peer in bridge.busy_peers_needing_typing() {
                    let _ = tg.call("sendChatAction", json!({ "chat_id": peer, "action": "typing" })).await;
                }
                if beats % 15 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            update = up_rx.recv() => {
                let Some(u) = update else { break };
                on_update(sessions, &tg, &mut bridge, &mut progress_msgs, bot_name, u).await;
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_tg_outs(&tg, &mut progress_msgs, outs).await;
            }
        }
    }
    poller.abort();
}

struct TgMediaRef {
    file_id: String,
    filename: String,
    mime: String,
    kind: &'static str,
}

fn extract_tg_media(msg: &Value) -> Option<TgMediaRef> {
    if let Some(photos) = msg.get("photo").and_then(Value::as_array) {
        if let Some(best) = photos.last() {
            if let Some(fid) = best.get("file_id").and_then(Value::as_str) {
                return Some(TgMediaRef {
                    file_id: fid.to_string(),
                    filename: "photo.jpg".to_string(),
                    mime: "image/jpeg".to_string(),
                    kind: "image",
                });
            }
        }
    }
    if let Some(doc) = msg.get("document") {
        if let Some(fid) = doc.get("file_id").and_then(Value::as_str) {
            let mime = doc.get("mime_type").and_then(Value::as_str).unwrap_or("application/octet-stream").to_string();
            let filename = doc.get("file_name").and_then(Value::as_str).unwrap_or("document.bin").to_string();
            let kind = if mime.starts_with("image/") {
                "image"
            } else if mime.starts_with("audio/") {
                "audio"
            } else if mime.starts_with("video/") {
                "video"
            } else {
                "document"
            };
            return Some(TgMediaRef { file_id: fid.to_string(), filename, mime, kind });
        }
    }
    if let Some(voice) = msg.get("voice") {
        if let Some(fid) = voice.get("file_id").and_then(Value::as_str) {
            let mime = voice.get("mime_type").and_then(Value::as_str).unwrap_or("audio/ogg").to_string();
            return Some(TgMediaRef {
                file_id: fid.to_string(),
                filename: "voice.ogg".to_string(),
                mime,
                kind: "audio",
            });
        }
    }
    if let Some(audio) = msg.get("audio") {
        if let Some(fid) = audio.get("file_id").and_then(Value::as_str) {
            let mime = audio.get("mime_type").and_then(Value::as_str).unwrap_or("audio/mpeg").to_string();
            let filename = audio.get("file_name").and_then(Value::as_str).unwrap_or("audio.mp3").to_string();
            return Some(TgMediaRef { file_id: fid.to_string(), filename, mime, kind: "audio" });
        }
    }
    if let Some(video) = msg.get("video") {
        if let Some(fid) = video.get("file_id").and_then(Value::as_str) {
            let mime = video.get("mime_type").and_then(Value::as_str).unwrap_or("video/mp4").to_string();
            let filename = video.get("file_name").and_then(Value::as_str).unwrap_or("video.mp4").to_string();
            return Some(TgMediaRef { file_id: fid.to_string(), filename, mime, kind: "video" });
        }
    }
    None
}

fn extract_tg_reply(msg: &Value) -> Option<(Option<String>, String)> {
    let r = msg.get("reply_to_message")?;
    let mut quoted = r
        .get("text")
        .or_else(|| r.get("caption"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if quoted.is_empty() {
        quoted = match extract_tg_media(r).map(|m| m.kind) {
            Some("image") => "[Photo]".to_string(),
            Some("audio") => "[Voice note]".to_string(),
            Some("video") => "[Video]".to_string(),
            Some(_) => "[File]".to_string(),
            None => String::new(),
        };
    }
    if quoted.is_empty() {
        return None;
    }
    let who = r
        .pointer("/from/first_name")
        .and_then(Value::as_str)
        .or_else(|| r.pointer("/from/username").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((who, quoted))
}

async fn on_update(
    sessions: &Sessions,
    tg: &Tg,
    bridge: &mut PeerBridge,
    progress_msgs: &mut HashMap<String, i64>,
    bot_name: &str,
    u: Value,
) {
    if let Some(cb) = u.get("callback_query") {
        let from_chat = cb.pointer("/message/chat/id").and_then(Value::as_i64).unwrap_or(0);
        let chat_type = cb.pointer("/message/chat/type").and_then(Value::as_str).unwrap_or("private");
        let is_group = chat_type != "private";
        let sender_id = cb.pointer("/from/id").and_then(Value::as_i64).unwrap_or(from_chat);
        let cb_id = cb.get("id").and_then(Value::as_str).unwrap_or("");
        let data = cb.get("data").and_then(Value::as_str).unwrap_or("");
        let peer = from_chat.to_string();
        let sender_s = sender_id.to_string();
        let cfg = Config::load();
        let allowed = cfg.telegram.as_ref().is_some_and(|t| {
            if is_group {
                t.policy.allowed_groups.iter().any(|g| g.id == peer)
                    || t.policy.allowed_senders.iter().any(|c| c.id == sender_s)
            } else {
                t.chat_id == Some(from_chat)
                    || t.policy.allowed_senders.iter().any(|c| c.id == sender_s || c.id == peer)
                    || t.policy.dm_policy == DmPolicy::Open
            }
        });
        let note = if !allowed {
            "Not allowed"
        } else {
            let n = bridge.handle_button(sessions, &peer, data);
            if let Some(mid) = cb.pointer("/message/message_id").and_then(Value::as_i64) {
                let _ = tg
                    .call(
                        "editMessageReplyMarkup",
                        json!({ "chat_id": from_chat, "message_id": mid, "reply_markup": { "inline_keyboard": [] } }),
                    )
                    .await;
            }
            n
        };
        let _ = tg.call("answerCallbackQuery", json!({ "callback_query_id": cb_id, "text": note })).await;
        return;
    }

    let Some(msg) = u.get("message") else { return };
    let chat_id = msg.pointer("/chat/id").and_then(Value::as_i64).unwrap_or(0);
    if chat_id == 0 {
        return;
    }
    let sender_id = msg.pointer("/from/id").and_then(Value::as_i64).unwrap_or(chat_id);
    let sender_name = msg
        .pointer("/from/first_name")
        .and_then(Value::as_str)
        .or_else(|| msg.pointer("/chat/first_name").and_then(Value::as_str))
        .unwrap_or("Telegram user")
        .to_string();
    let chat_type = msg.pointer("/chat/type").and_then(Value::as_str).unwrap_or("private");
    let is_group = chat_type != "private";
    let raw_text = msg
        .get("text")
        .or_else(|| msg.get("caption"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let media_ref = extract_tg_media(msg);
    let peer = chat_id.to_string();
    let sender_s = sender_id.to_string();

    if raw_text.is_empty() && media_ref.is_none() {
        return;
    }
    let text = if raw_text.is_empty() {
        match media_ref.as_ref().map(|m| m.kind) {
            Some("image") => "[Photo]".to_string(),
            Some("audio") => "[Voice note]".to_string(),
            Some("video") => "[Video]".to_string(),
            _ => "[File]".to_string(),
        }
    } else {
        raw_text.clone()
    };

    let mut cfg = Config::load();
    let Some(t) = cfg.telegram.as_mut() else { return };

    // Classic `/pair <code>` flow for primary chat pairing.
    let code_try = text.strip_prefix("/pair").unwrap_or(&text).trim();
    if !is_group && t.pair_code.is_some() && now() < t.pair_expires && !code_try.is_empty() && Some(code_try) == t.pair_code.as_deref() {
        t.chat_id = Some(chat_id);
        t.chat_name = Some(sender_name.clone());
        t.pair_code = None;
        if !t.policy.allowed_senders.iter().any(|c| c.id == sender_s) {
            t.policy.allowed_senders.push(super::AllowedContact {
                id: sender_s.clone(),
                label: sender_name.clone(),
                note: "Primary paired chat".to_string(),
                owner: true,
            });
        }
        let folder = if !t.policy.folder.is_empty() { t.policy.folder.clone() } else { t.folder.clone() };
        let bot_u = t.bot.clone();
        let _ = cfg.save();
        update_runtime("telegram", |rt| {
            rt.detail = format!("Paired with {sender_name} (@{bot_u})");
        });
        record_log("telegram", "system", &sender_s, &sender_name, "Paired Telegram chat", true);
        let _ = tg
            .say_str(&peer, &format!("Paired with LS Code on your computer. Tasks run in {folder}.\n\n{HELP}"))
            .await;
        return;
    }

    let is_primary = !is_group && t.chat_id == Some(chat_id);
    let mention_tag = format!("@{}", bot_name.to_lowercase());
    let reply_is_our_bot = msg
        .pointer("/reply_to_message/from/username")
        .and_then(Value::as_str)
        .is_some_and(|u| u.eq_ignore_ascii_case(bot_name));
    let mentioned = text.to_lowercase().contains(&mention_tag) || reply_is_our_bot;

    let text_for_policy = if is_group {
        strip_mention_ci(&text, &format!("@{bot_name}"))
    } else {
        text.clone()
    };

    let has_prompt = bridge.has_pending_prompt(&peer);
    let decision = check_inbound(
        "telegram",
        &t.policy,
        is_group,
        is_primary,
        mentioned,
        &sender_s,
        &sender_name,
        if is_group { Some(peer.as_str()) } else { None },
        &peer,
        &text_for_policy,
        true,
        has_prompt,
    );

    match decision {
        InboundDecision::Allow { stripped_text } => {
            if let Some(mid) = msg.get("message_id").and_then(Value::as_i64) {
                let _ = tg
                    .call(
                        "setMessageReaction",
                        json!({ "chat_id": &peer, "message_id": mid, "reaction": [{ "type": "emoji", "emoji": "👀" }] }),
                    )
                    .await;
            }
            // Only download inbound attachments AFTER sender passed inbound policy checks.
            let mut attachments = Vec::new();
            let mut transcript = None;
            if let Some(mref) = media_ref {
                let _ = tg.call("sendChatAction", json!({ "chat_id": &peer, "action": "typing" })).await;
                match tg.download_file(&mref.file_id, &mref.filename, &mref.mime, mref.kind).await {
                    Ok(att) => {
                        if att.kind == "audio" {
                            media::mark_peer_sent_voice("telegram", &peer);
                            let (tr, err) = media::transcribe_audio_detailed(&att.path).await;
                            if tr.is_none() {
                                if let Some(why) = err {
                                    record_log("telegram", "in", &sender_s, &sender_name, &format!("Voice transcription failed: {why}"), false);
                                }
                            }
                            transcript = tr;
                        }
                        attachments.push(att);
                    }
                    Err(e) => {
                        let _ = tg.say_str(&peer, &format!("Could not download attachment: {e}")).await;
                        if raw_text.is_empty() {
                            return;
                        }
                    }
                }
            }
            let base_prompt = if attachments.is_empty() {
                stripped_text
            } else {
                let caption = if raw_text.is_empty() { "" } else { stripped_text.as_str() };
                compose_prompt_with_attachments(caption, &attachments, transcript.as_deref())
            };
            let final_prompt = match extract_tg_reply(msg) {
                Some((ref who, ref quoted)) => media::prepend_quoted_reply(&base_prompt, who.as_deref(), quoted),
                None => base_prompt,
            };
            if media::prompt_explicitly_requests_voice(&final_prompt) {
                media::mark_peer_sent_voice("telegram", &peer);
            }
            record_log("telegram", "in", &sender_s, &sender_name, &final_prompt, true);
            let is_owner = is_dm_owner("telegram", &t.policy, is_group, is_primary, &sender_s);
            let outs = bridge
                .handle_message(sessions, &peer, &final_prompt, &t.policy, Some(&t.folder), is_owner)
                .await;
            dispatch_tg_outs(tg, progress_msgs, outs).await;
        }
        InboundDecision::PairRequired { code, send_notice, .. } => {
            record_log("telegram", "blocked", &sender_s, &sender_name, &format!("Pairing required ({code}): {text}"), false);
            if send_notice {
                let _ = tg
                    .say_str(
                        &peer,
                        &format!("Access requires approval.\nYour pairing code: {code}\n\nApprove this chat in LS Code → Channels → Telegram (or send the /pair code shown in LS Code)."),
                    )
                    .await;
            }
        }
        InboundDecision::Drop(why) => {
            if !is_group {
                record_log("telegram", "blocked", &sender_s, &sender_name, &format!("{why}: {text}"), false);
                // Respect Allowlist "silent drop" and never scold allowed senders who just omitted a trigger prefix.
                if t.policy.dm_policy == DmPolicy::SelfOnly && why != "Missing required trigger prefix" {
                    let _ = tg.say_str(&peer, "This LS Code bot is private.").await;
                }
            }
        }
    }
}

async fn clear_tg_progress(tg: &Tg, progress_msgs: &mut HashMap<String, i64>, peer: &str) {
    if let Some(mid) = progress_msgs.remove(peer) {
        let _ = tg
            .call("deleteMessage", json!({ "chat_id": peer, "message_id": mid }))
            .await;
    }
}

async fn send_tg_voice_reply(tg: &Tg, peer: &str, spoken: &str) -> bool {
    let _ = tg.call("sendChatAction", json!({ "chat_id": peer, "action": "record_voice" })).await;
    match crate::voice::tts::synthesize_voice_note_file(spoken, None).await {
        Ok((vpath, audio)) => {
            let ok = match tg.send_voice(peer, &vpath, &audio.mime_type, audio.is_opus_ogg).await {
                Ok(()) => {
                    record_log(
                        "telegram",
                        "out",
                        peer,
                        peer,
                        &format!("[Voice note ({}, {}s)]", audio.voice_name, audio.duration_seconds),
                        true,
                    );
                    true
                }
                Err(e) => {
                    record_log("telegram", "out", peer, peer, &format!("Voice note send failed: {e}"), false);
                    false
                }
            };
            let _ = tokio::fs::remove_file(&vpath).await;
            ok
        }
        Err(e) => {
            record_log("telegram", "out", peer, peer, &format!("Voice note synthesis failed: {e}"), false);
            false
        }
    }
}

async fn dispatch_tg_outs(tg: &Tg, progress_msgs: &mut HashMap<String, i64>, outs: Vec<OutMsg>) {
    for msg in outs {
        match msg {
            OutMsg::Typing { peer, on } if on => {
                let _ = tg.call("sendChatAction", json!({ "chat_id": peer, "action": "typing" })).await;
            }
            OutMsg::Typing { peer, .. } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
            }
            OutMsg::Progress { peer, text } => {
                if let Some(&mid) = progress_msgs.get(&peer) {
                    let _ = tg
                        .call(
                            "editMessageText",
                            json!({ "chat_id": &peer, "message_id": mid, "text": text, "disable_web_page_preview": true }),
                        )
                        .await;
                } else if let Ok(res) = tg
                    .call(
                        "sendMessage",
                        json!({ "chat_id": &peer, "text": text, "disable_web_page_preview": true, "disable_notification": true }),
                    )
                    .await
                {
                    if let Some(mid) = res.get("message_id").and_then(Value::as_i64) {
                        progress_msgs.insert(peer, mid);
                    }
                }
            }
            OutMsg::Text { peer, text } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
                let ok = tg.say_str(&peer, &text).await.is_ok();
                record_log("telegram", "out", &peer, &peer, &text, ok);
            }
            OutMsg::Answer { peer, text } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
                let mut allowed_roots = Vec::new();
                if let Some(t) = Config::load().telegram {
                    let f = if !t.policy.folder.trim().is_empty() { t.policy.folder } else { t.folder };
                    if !f.trim().is_empty() {
                        allowed_roots.push(PathBuf::from(f.trim()));
                    }
                }
                allowed_roots.push(crate::settings::home_dir().join("uploads"));
                allowed_roots.push(crate::settings::home_dir().join("sessions"));
                allowed_roots.push(std::env::temp_dir());

                let media_files = media::extract_reply_media_files(&text, &allowed_roots);
                let cleaned = media::strip_sent_media_links(&text, &media_files);
                let bubbles = media::split_reply_bubbles(&cleaned);
                let want_voice = media::consume_voice_reply_trigger("telegram", &peer);

                if !media_files.is_empty() {
                    let single_short_caption = !want_voice
                        && media_files.len() == 1
                        && bubbles.len() == 1
                        && bubbles[0].chars().count() <= 900;
                    if single_short_caption {
                        let f = &media_files[0];
                        let ok = tg.send_file(&peer, f, &bubbles[0]).await.is_ok();
                        let fname = f.file_name().and_then(|s| s.to_str()).unwrap_or("file");
                        record_log("telegram", "out", &peer, &peer, &format!("[file: {fname}] {}", bubbles[0]), ok);
                        if !ok {
                            let ok2 = tg.say_str(&peer, &bubbles[0]).await.is_ok();
                            record_log("telegram", "out", &peer, &peer, &bubbles[0], ok2);
                        }
                    } else {
                        for f in &media_files {
                            let ok = tg.send_file(&peer, f, "").await.is_ok();
                            let fname = f.file_name().and_then(|s| s.to_str()).unwrap_or("file");
                            record_log("telegram", "out", &peer, &peer, &format!("[file: {fname}]"), ok);
                        }
                        if want_voice && !cleaned.trim().is_empty() {
                            let v_ok = send_tg_voice_reply(tg, &peer, &cleaned).await;
                            if !v_ok || media::answer_needs_text_companion(&cleaned) {
                                for b in &bubbles {
                                    let ok = tg.say_str(&peer, b).await.is_ok();
                                    record_log("telegram", "out", &peer, &peer, b, ok);
                                }
                            }
                        } else {
                            for b in &bubbles {
                                let ok = tg.say_str(&peer, b).await.is_ok();
                                record_log("telegram", "out", &peer, &peer, b, ok);
                            }
                        }
                    }
                } else if want_voice {
                    let v_ok = send_tg_voice_reply(tg, &peer, &cleaned).await;
                    if !v_ok || media::answer_needs_text_companion(&cleaned) {
                        for b in &bubbles {
                            let ok = tg.say_str(&peer, b).await.is_ok();
                            record_log("telegram", "out", &peer, &peer, b, ok);
                        }
                    }
                } else {
                    for b in &bubbles {
                        let ok = tg.say_str(&peer, b).await.is_ok();
                        record_log("telegram", "out", &peer, &peer, b, ok);
                    }
                }
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
                let det = if detail.is_empty() { String::new() } else { format!("\n\n{detail}") };
                let mut buttons = vec![("Yes", format!("{session_id}:{perm_id}:once"))];
                if allow_always {
                    buttons.push(("Yes, don't ask again", format!("{session_id}:{perm_id}:always")));
                }
                buttons.push(("No", format!("{session_id}:{perm_id}:deny")));
                tg.ask(&peer, &format!("{title}\n{summary}{det}"), buttons).await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
                if options.is_empty() {
                    let _ = tg.say_str(&peer, &format!("{question}\n\n(Type your answer.)")).await;
                } else {
                    let rows: Vec<Value> = options
                        .iter()
                        .enumerate()
                        .map(|(i, o)| json!([{ "text": crate::tools::clip(o, 60), "callback_data": format!("q:{session_id}:{qid}:{i}") }]))
                        .collect();
                    let text: String = format!("{question}\n\n(Pick one, or type your own answer.)").chars().take(TG_CHUNK).collect();
                    let _ = tg
                        .call("sendMessage", json!({ "chat_id": peer, "text": text, "reply_markup": { "inline_keyboard": rows } }))
                        .await;
                }
            }
            OutMsg::GoalReview { peer, session_id, perm_id, criteria } => {
                clear_tg_progress(tg, progress_msgs, &peer).await;
                let list: String = criteria.iter().map(|c| format!("- {c}\n")).collect();
                tg.ask(
                    &peer,
                    &format!("The goal counts as finished when a judge confirms all of this:\n{list}"),
                    vec![("Start", format!("{session_id}:{perm_id}:once")), ("Cancel", format!("{session_id}:{perm_id}:deny"))],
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
    fn extracts_telegram_photo_document_voice_and_video_refs() {
        let photo_msg = json!({ "photo": [{ "file_id": "small" }, { "file_id": "large_hd" }] });
        let p = extract_tg_media(&photo_msg).unwrap();
        assert_eq!((p.file_id.as_str(), p.kind, p.mime.as_str()), ("large_hd", "image", "image/jpeg"));

        let voice_msg = json!({ "voice": { "file_id": "v1", "mime_type": "audio/ogg" } });
        let v = extract_tg_media(&voice_msg).unwrap();
        assert_eq!((v.file_id.as_str(), v.kind, v.filename.as_str()), ("v1", "audio", "voice.ogg"));

        let doc_msg = json!({ "document": { "file_id": "d1", "file_name": "error.log", "mime_type": "text/plain" } });
        let d = extract_tg_media(&doc_msg).unwrap();
        assert_eq!((d.file_id.as_str(), d.kind, d.filename.as_str()), ("d1", "document", "error.log"));

        let img_doc = json!({ "document": { "file_id": "d2", "file_name": "ui.png", "mime_type": "image/png" } });
        let id = extract_tg_media(&img_doc).unwrap();
        assert_eq!(id.kind, "image");
    }

    #[test]
    fn extracts_telegram_quoted_reply_and_registers_command_menu() {
        let msg = json!({
            "text": "Explain this error",
            "reply_to_message": {
                "from": { "first_name": "LS Code" },
                "text": "cargo test failed with exit code 101"
            }
        });
        let (who, quoted) = extract_tg_reply(&msg).unwrap();
        assert_eq!(who.as_deref(), Some("LS Code"));
        assert_eq!(quoted, "cargo test failed with exit code 101");

        let photo_reply = json!({
            "reply_to_message": { "from": { "username": "dev" }, "photo": [{ "file_id": "p1" }] }
        });
        let (who2, quoted2) = extract_tg_reply(&photo_reply).unwrap();
        assert_eq!(who2.as_deref(), Some("dev"));
        assert_eq!(quoted2, "[Photo]");

        let cmds = tg_bot_commands_payload();
        let arr = cmds["commands"].as_array().unwrap();
        assert!(arr.len() >= 15);
        assert!(arr.iter().any(|c| c["command"] == "model"));
        assert!(arr.iter().any(|c| c["command"] == "rewind"));
    }
}
