//! Slack Bot two-way channel via Slack Socket Mode WebSocket (`xapp-` App-Level Token)
//! + Slack Web API (`xoxb-` Bot Token) with event deduplication, Block Kit interactive buttons & threads.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, classify_path, compose_prompt_with_attachments,
    guess_mime,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, SlackConfig, check_inbound,
    delete_secret, is_dm_owner, load_secret, record_log, save_secret, set_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const SLACK_API: &str = "https://slack.com/api";
const SLACK_CHUNK: usize = 3500;

fn client() -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(30))
        .map_err(|e| e.to_string())
}

async fn api_call(http: &reqwest::Client, token: &str, method: &str, body: Value) -> Result<Value, String> {
    let res = http
        .post(format!("{SLACK_API}/{method}"))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .map_err(|_| "Could not reach slack.com".to_string())?;
    let v: Value = res.json().await.map_err(|_| "Could not read Slack response.".to_string())?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(v)
    } else {
        Err(v.get("error").and_then(Value::as_str).unwrap_or("Slack refused the request").to_string())
    }
}

/// Validates Bot (`xoxb-`) and App (`xapp-`) tokens and saves both in OS keychain.
pub async fn connect(bot_token: &str, app_token: &str, folder: &Path) -> Result<(String, String), String> {
    let bot_token = bot_token.trim();
    let app_token = app_token.trim();
    if !bot_token.starts_with("xoxb-") {
        return Err("Bot Token must start with xoxb- (from Slack App → OAuth & Permissions).".to_string());
    }
    if !app_token.starts_with("xapp-") {
        return Err("App-Level Token must start with xapp- (enable Socket Mode in Slack App settings with connections:write scope).".to_string());
    }
    let http = client()?;
    let auth = api_call(&http, bot_token, "auth.test", json!({})).await.map_err(|e| format!("Slack rejected Bot Token ({e})."))?;
    let _ = api_call(&http, app_token, "apps.connections.open", json!({})).await.map_err(|e| format!("Slack rejected App-Level Token ({e})."))?;

    let bot_user_id = auth.get("user_id").and_then(Value::as_str).unwrap_or("").to_string();
    let bot_name = auth.get("user").and_then(Value::as_str).unwrap_or("lscode").to_string();
    let team_name = auth.get("team").and_then(Value::as_str).unwrap_or("Workspace").to_string();

    save_secret("slack:bot", bot_token)?;
    save_secret("slack:app", app_token)?;

    let mut cfg = Config::load();
    let mut policy = cfg
        .slack
        .as_ref()
        .map(|s| s.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.slack = Some(SlackConfig {
        enabled: true,
        bot_name: bot_name.clone(),
        team_name: team_name.clone(),
        bot_user_id,
        thread_replies: cfg.slack.as_ref().map(|s| s.thread_replies).unwrap_or(true),
        policy,
    });
    cfg.save()?;
    Ok((bot_name, team_name))
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.slack.take().is_some();
    delete_secret("slack:bot");
    delete_secret("slack:app");
    cfg.save()?;
    Ok(had)
}

async fn resolve_slack_target(http: &reqwest::Client, bot_token: &str, target: &str) -> Result<(String, Option<String>), String> {
    let mut channel = target.trim().to_string();
    let mut thread_ts: Option<String> = None;
    if let Some((ch, ts)) = channel.split_once('|') {
        thread_ts = Some(ts.to_string());
        channel = ch.to_string();
    }
    if channel.starts_with('U') || channel.starts_with('W') {
        let open = api_call(http, bot_token, "conversations.open", json!({ "users": channel })).await?;
        if let Some(cid) = open.pointer("/channel/id").and_then(Value::as_str) {
            channel = cid.to_string();
        }
    }
    Ok((channel, thread_ts))
}

/// Sends a message to a Slack channel ID (`C...`, `D...`, `G...`) or user ID (`U...` -> opens DM).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let bot_token = tokio::task::spawn_blocking(|| load_secret("slack:bot"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Slack bot is not connected.".to_string())?;
    let http = client()?;
    let res = async {
        let (channel, thread_ts) = resolve_slack_target(&http, &bot_token, target).await?;
        for part in chunks(text, SLACK_CHUNK) {
            let mut body = json!({ "channel": channel, "text": part });
            if let Some(ts) = &thread_ts {
                body["thread_ts"] = json!(ts);
            }
            api_call(&http, &bot_token, "chat.postMessage", body).await?;
        }
        Ok(())
    }
    .await;
    record_log("slack", "out", target, target, text, res.is_ok());
    res
}

/// Uploads a local file (image, audio, video, PDF, code, up to 15 MB) to Slack using
/// Slack's external upload API (`files.getUploadURLExternal` -> POST bytes -> `files.completeUploadExternal`).
pub async fn send_file_to(target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let bot_token = tokio::task::spawn_blocking(|| load_secret("slack:bot"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Slack bot is not connected.".to_string())?;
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
    let http = client()?;

    let res = async {
        let (channel, thread_ts) = resolve_slack_target(&http, &bot_token, target).await?;

        // Step 1: Request pre-signed upload URL (Slack requires form-urlencoded fields here).
        let encoded_name = percent_encode_form(&filename);
        let form_body = format!("filename={encoded_name}&length={}", bytes.len());
        let url_res = http
            .post(format!("{SLACK_API}/files.getUploadURLExternal"))
            .bearer_auth(&bot_token)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|_| "Could not reach slack.com".to_string())?;
        let url_v: Value = url_res
            .json()
            .await
            .map_err(|_| "Could not parse Slack upload URL response.".to_string())?;
        if url_v.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = url_v.get("error").and_then(Value::as_str).unwrap_or("files.getUploadURLExternal failed");
            return Err(if err == "missing_scope" {
                "Slack bot needs the `files:write` OAuth scope to upload files.".to_string()
            } else {
                format!("Slack file upload error: {err}")
            });
        }
        let upload_url = url_v
            .get("upload_url")
            .and_then(Value::as_str)
            .ok_or_else(|| "Slack did not return an upload_url.".to_string())?;
        let file_id = url_v
            .get("file_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Slack did not return a file_id.".to_string())?;

        // Step 2: Upload raw bytes directly to the external URL.
        let put = http
            .post(upload_url)
            .header("Content-Type", guess_mime(path))
            .body(bytes)
            .send()
            .await
            .map_err(|_| "Could not upload file bytes to Slack.".to_string())?;
        if !put.status().is_success() {
            return Err(format!("Slack upload endpoint returned HTTP {}", put.status().as_u16()));
        }

        // Step 3: Complete & share into channel (or thread).
        let cap_trimmed = caption.trim();
        let inline_cap = cap_trimmed.chars().count() <= SLACK_CHUNK;
        let mut complete = json!({
            "files": [{ "id": file_id, "title": filename }],
            "channel_id": channel,
        });
        if let Some(ts) = &thread_ts {
            complete["thread_ts"] = json!(ts);
        }
        if inline_cap && !cap_trimmed.is_empty() {
            complete["initial_comment"] = json!(cap_trimmed);
        }
        api_call(&http, &bot_token, "files.completeUploadExternal", complete).await?;

        if !inline_cap {
            for part in chunks(cap_trimmed, SLACK_CHUNK) {
                let mut body = json!({ "channel": channel, "text": part });
                if let Some(ts) = &thread_ts {
                    body["thread_ts"] = json!(ts);
                }
                api_call(&http, &bot_token, "chat.postMessage", body).await?;
            }
        }
        Ok(())
    }
    .await;
    let note = format!(
        "[file: {filename}]{}",
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("slack", "out", target, target, &note, res.is_ok());
    res
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(scfg) = cfg.slack.filter(|s| s.enabled) else {
            set_runtime("slack", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        let tokens = tokio::task::spawn_blocking(|| (load_secret("slack:bot"), load_secret("slack:app")))
            .await
            .ok();
        let Some((Some(bot_token), Some(app_token))) = tokens else {
            set_runtime("slack", ChannelRuntime::error("Slack tokens missing from keychain."));
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };

        set_runtime("slack", ChannelRuntime {
            state: "connecting".to_string(),
            detail: format!("Opening Socket Mode for {}...", scfg.team_name),
            linked_as: Some(format!("{} ({})", scfg.bot_name, scfg.team_name)),
            ..Default::default()
        });
        serve_socket(&sessions, &bot_token, &app_token, &scfg, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

async fn serve_socket(
    sessions: &Sessions,
    bot_token: &str,
    app_token: &str,
    scfg: &SlackConfig,
    wake: &Arc<tokio::sync::Notify>,
) {
    let Ok(http) = client() else { return };
    let open = match api_call(&http, app_token, "apps.connections.open", json!({})).await {
        Ok(v) => v,
        Err(e) => {
            set_runtime("slack", ChannelRuntime::error(format!("Slack Socket Mode error: {e}")));
            return;
        }
    };
    let Some(ws_url) = open.get("url").and_then(Value::as_str) else { return };
    let Ok((ws, _)) = tokio_tungstenite::connect_async(ws_url).await else {
        set_runtime("slack", ChannelRuntime::error("Could not connect to Slack WebSocket."));
        return;
    };
    let (mut write, mut read) = ws.split();
    let mut bridge = PeerBridge::for_channel("slack");
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    let mut beats = 0u32;
    let mut last_rx = Instant::now();
    let mut seen_events: VecDeque<String> = VecDeque::new();
    let mut progress_msgs: HashMap<String, (String, String)> = HashMap::new();

    set_runtime("slack", ChannelRuntime {
        state: "connected".to_string(),
        detail: format!("Connected to {} via Socket Mode", scfg.team_name),
        linked_as: Some(format!("{} ({})", scfg.bot_name, scfg.team_name)),
        ..Default::default()
    });

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let exp_bot = bot_token.to_string();
                let exp_app = app_token.to_string();
                let changed = tokio::task::spawn_blocking(move || {
                    !Config::load().slack.is_some_and(|s| s.enabled)
                        || load_secret("slack:bot").as_deref() != Some(exp_bot.as_str())
                        || load_secret("slack:app").as_deref() != Some(exp_app.as_str())
                })
                .await
                .unwrap_or(false);
                if changed {
                    break;
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                if !Config::load().slack.is_some_and(|s| s.enabled) {
                    break;
                }
                if last_rx.elapsed() > Duration::from_secs(90) {
                    // Send a WebSocket ping to detect silent socket drops.
                    if write.send(WsMsg::Ping(vec![1].into())).await.is_err() {
                        break;
                    }
                    if last_rx.elapsed() > Duration::from_secs(150) {
                        break;
                    }
                }
                if beats % 4 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            frame = read.next() => {
                let Some(Ok(msg)) = frame else { break };
                last_rx = Instant::now();
                match msg {
                    WsMsg::Ping(p) => {
                        let _ = write.send(WsMsg::Pong(p)).await;
                        continue;
                    }
                    WsMsg::Pong(_) => continue,
                    WsMsg::Close(_) => break,
                    WsMsg::Text(raw) => {
                        let Ok(env) = serde_json::from_str::<Value>(&raw) else { continue };
                        if let Some(eid) = env.get("envelope_id").and_then(Value::as_str) {
                            let _ = write.send(WsMsg::Text(json!({ "envelope_id": eid }).to_string().into())).await;
                        }
                        let kind = env.get("type").and_then(Value::as_str).unwrap_or("");
                        if kind == "disconnect" {
                            break;
                        }
                        if kind == "interactive" {
                            if let Some(payload) = env.get("payload") {
                                let uid = payload.pointer("/user/id").and_then(Value::as_str).unwrap_or("");
                                let channel = payload.pointer("/channel/id").and_then(Value::as_str).unwrap_or("");
                                let is_group = !channel.starts_with('D');
                                let thread_ts = payload.pointer("/message/thread_ts")
                                    .or_else(|| payload.pointer("/message/ts"))
                                    .and_then(Value::as_str);
                                let action_val = payload.pointer("/actions/0/value").and_then(Value::as_str).unwrap_or("");
                                let cfg = Config::load();
                                let thread_on = cfg.slack.as_ref().map(|c| c.thread_replies).unwrap_or(true);
                                let peer = match thread_ts {
                                    Some(ts) if thread_on && is_group => format!("{channel}|{ts}"),
                                    _ => channel.to_string(),
                                };
                                let allowed = cfg.slack.as_ref().is_some_and(|c| {
                                    c.policy.dm_policy == DmPolicy::Open
                                        || c.policy.allowed_senders.iter().any(|s| s.id == uid)
                                        || (is_group && c.policy.allowed_groups.iter().any(|g| g.id == channel))
                                });
                                if let Some(resp_url) = payload.get("response_url").and_then(Value::as_str) {
                                    if !allowed {
                                        let _ = http
                                            .post(resp_url)
                                            .json(&json!({ "response_type": "ephemeral", "replace_original": false, "text": "You are not authorized to answer this prompt." }))
                                            .send()
                                            .await;
                                    } else {
                                        let mut note = bridge.handle_button(sessions, &peer, action_val);
                                        if matches!(note, "Already answered" | "Unknown action") && peer != channel {
                                            note = bridge.handle_button(sessions, channel, action_val);
                                        }
                                        let orig_text = payload
                                            .pointer("/message/blocks/0/text/text")
                                            .or_else(|| payload.pointer("/message/text"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Prompt");
                                        let updated = crate::tools::clip(&format!("{orig_text}\n\n_→ {note}_"), 2900);
                                        let _ = http
                                            .post(resp_url)
                                            .json(&json!({
                                                "replace_original": true,
                                                "text": updated,
                                                "blocks": [{ "type": "section", "text": { "type": "mrkdwn", "text": updated } }]
                                            }))
                                            .send()
                                            .await;
                                    }
                                }
                            }
                            continue;
                        }
                        if kind != "events_api" {
                            continue;
                        }
                        let Some(ev) = env.pointer("/payload/event") else { continue };
                        let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
                        if ev_type != "message" && ev_type != "app_mention" {
                            continue;
                        }
                        if ev.get("bot_id").is_some() || !is_allowed_slack_subtype(ev) {
                            continue;
                        }
                        let user_id = ev.get("user").and_then(Value::as_str).unwrap_or("").to_string();
                        if user_id.is_empty() || user_id == scfg.bot_user_id {
                            continue;
                        }
                        let channel = ev.get("channel").and_then(Value::as_str).unwrap_or("").to_string();
                        let ts = ev.get("ts").and_then(Value::as_str).unwrap_or("");
                        let raw_text = ev.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        let file_refs = extract_slack_files(ev);
                        if (raw_text.is_empty() && file_refs.is_empty()) || channel.is_empty() {
                            continue;
                        }
                        let text = if raw_text.is_empty() {
                            match file_refs.first().map(|f| f.kind) {
                                Some("image") => "[Photo]".to_string(),
                                Some("audio") => "[Voice note]".to_string(),
                                Some("video") => "[Video]".to_string(),
                                _ => "[File]".to_string(),
                            }
                        } else {
                            raw_text.clone()
                        };
                        // Deduplicate both Socket Mode retries AND paired `message` + `app_mention` deliveries cleanly!
                        let dedup_key = format!("{channel}:{ts}");
                        if !ts.is_empty() {
                            if seen_events.iter().any(|k| k == &dedup_key) {
                                continue;
                            }
                            seen_events.push_back(dedup_key);
                            if seen_events.len() > 200 {
                                seen_events.pop_front();
                            }
                        }

                        let is_dm = ev.get("channel_type").and_then(Value::as_str) == Some("im") || channel.starts_with('D');
                        let is_group = !is_dm;
                        let mentioned = ev_type == "app_mention" || text.contains(&format!("<@{}>", scfg.bot_user_id));
                        let thread_ts = ev.get("thread_ts").or_else(|| ev.get("ts")).and_then(Value::as_str);
                        let cfg = Config::load();
                        let Some(cur) = cfg.slack else { continue };
                        let peer = if is_group && cur.thread_replies {
                            thread_ts.map(|t| format!("{channel}|{t}")).unwrap_or_else(|| channel.clone())
                        } else {
                            channel.clone()
                        };
                        let cleaned_for_policy = text.replace(&format!("<@{}>", cur.bot_user_id), "").trim().to_string();
                        let has_prompt = bridge.has_pending_prompt(&peer);
                        let reply_target = if is_group { channel.clone() } else { user_id.clone() };
                        let decision = check_inbound(
                            "slack",
                            &cur.policy,
                            is_group,
                            false,
                            mentioned,
                            &user_id,
                            &user_id,
                            if is_group { Some(channel.as_str()) } else { None },
                            &reply_target,
                            &cleaned_for_policy,
                            false,
                            has_prompt,
                        );
                        match decision {
                            InboundDecision::Allow { stripped_text } => {
                                // Best-effort instant :eyes: reaction so the user sees immediate receipt in Slack.
                                if !ts.is_empty() {
                                    let _ = api_call(
                                        &http,
                                        bot_token,
                                        "reactions.add",
                                        json!({ "channel": &channel, "timestamp": ts, "name": "eyes" }),
                                    )
                                    .await;
                                }
                                // Only download Slack files AFTER sender passed inbound policy checks!
                                let mut attachments = Vec::new();
                                let mut transcript = None;
                                if !file_refs.is_empty() {
                                    for fref in file_refs.iter().take(4) {
                                        match download_slack_file(&http, bot_token, fref).await {
                                            Ok(att) => {
                                                if att.kind == "audio" && transcript.is_none() {
                                                    transcript = media::transcribe_audio(&att.path).await;
                                                }
                                                attachments.push(att);
                                            }
                                            Err(e) => {
                                                let _ = post_slack(
                                                    &http,
                                                    bot_token,
                                                    &peer,
                                                    &format!("Could not download attachment `{}`: {e}", fref.filename),
                                                    None,
                                                )
                                                .await;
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
                                record_log("slack", "in", &user_id, &user_id, &final_prompt, true);
                                let is_owner = is_dm_owner("slack", &cur.policy, is_group, false, &user_id);
                                let outs = bridge.handle_message(sessions, &peer, &final_prompt, &cur.policy, None, is_owner).await;
                                dispatch_slack_outs(&http, bot_token, &mut progress_msgs, outs).await;
                            }
                            InboundDecision::PairRequired { code, send_notice, .. } => {
                                record_log("slack", "blocked", &user_id, &user_id, &format!("Pairing required ({code})"), false);
                                if send_notice {
                                    let _ = post_slack(&http, bot_token, &peer, &format!("Approval required before chatting with LS Code.\nPairing code: `{code}`\nApprove in LS Code → Channels → Slack."), None).await;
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
                dispatch_slack_outs(&http, bot_token, &mut progress_msgs, outs).await;
            }
        }
    }
}

fn percent_encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn is_allowed_slack_subtype(ev: &Value) -> bool {
    matches!(ev.get("subtype").and_then(Value::as_str), None | Some("file_share"))
}

struct SlackFileRef {
    url: String,
    filename: String,
    mime: String,
    size: u64,
    kind: &'static str,
}

fn extract_slack_files(ev: &Value) -> Vec<SlackFileRef> {
    let Some(arr) = ev.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|f| {
            let url = f
                .get("url_private_download")
                .or_else(|| f.get("url_private"))
                .and_then(Value::as_str)?
                .trim()
                .to_string();
            if url.is_empty() {
                return None;
            }
            let filename = f
                .get("name")
                .or_else(|| f.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("attachment.bin")
                .to_string();
            let mime = f
                .get("mimetype")
                .and_then(Value::as_str)
                .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
                .unwrap_or_else(|| guess_mime(Path::new(&filename)).to_string());
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            let kind = if mime.starts_with("image/") {
                "image"
            } else if mime.starts_with("audio/") {
                "audio"
            } else if mime.starts_with("video/") {
                "video"
            } else {
                classify_path(Path::new(&filename))
            };
            Some(SlackFileRef { url, filename, mime, size, kind })
        })
        .collect()
}

async fn download_slack_file(http: &reqwest::Client, bot_token: &str, fref: &SlackFileRef) -> Result<InboundAttachment, String> {
    if fref.size as usize > MAX_MEDIA_BYTES {
        return Err(format!(
            "too large ({}, max {})",
            media::format_size(fref.size),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let res = http
        .get(&fref.url)
        .bearer_auth(bot_token)
        .send()
        .await
        .map_err(|_| "could not download Slack file".to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    // Slack redirects to an HTML login page when the bot is missing the `files:read` OAuth scope.
    let resp_ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if resp_ct.starts_with("text/html") && !fref.mime.eq_ignore_ascii_case("text/html") {
        return Err("Slack bot needs the `files:read` OAuth scope to download attachments.".to_string());
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| "failed reading Slack attachment".to_string())?;
    let saved = media::save_inbound("slack", &fref.filename, &fref.mime, &bytes)?;
    let saved_name = saved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&fref.filename)
        .to_string();
    Ok(InboundAttachment {
        kind: fref.kind.to_string(),
        path: saved,
        filename: saved_name,
        mime: fref.mime.clone(),
        size: bytes.len() as u64,
    })
}

async fn post_slack(http: &reqwest::Client, bot_token: &str, peer: &str, text: &str, blocks: Option<Value>) -> Option<(String, String)> {
    let (channel, thread_ts) = match peer.split_once('|') {
        Some((c, ts)) => (c, Some(ts)),
        None => (peer, None),
    };
    let mut body = json!({ "channel": channel, "text": text });
    if let Some(ts) = thread_ts {
        body["thread_ts"] = json!(ts);
    }
    if let Some(b) = blocks {
        body["blocks"] = b;
    }
    let v = api_call(http, bot_token, "chat.postMessage", body).await.ok()?;
    let ch = v.get("channel").and_then(Value::as_str).unwrap_or(channel).to_string();
    let ts = v.get("ts").and_then(Value::as_str).unwrap_or("").to_string();
    Some((ch, ts))
}

async fn clear_slack_progress(http: &reqwest::Client, bot_token: &str, progress_msgs: &mut HashMap<String, (String, String)>, peer: &str) {
    if let Some((ch, ts)) = progress_msgs.remove(peer) {
        if !ts.is_empty() {
            let _ = api_call(http, bot_token, "chat.delete", json!({ "channel": ch, "ts": ts })).await;
        }
    }
}

async fn dispatch_slack_outs(
    http: &reqwest::Client,
    bot_token: &str,
    progress_msgs: &mut HashMap<String, (String, String)>,
    outs: Vec<OutMsg>,
) {
    for msg in outs {
        match msg {
            OutMsg::Typing { peer, on } if !on => {
                clear_slack_progress(http, bot_token, progress_msgs, &peer).await;
            }
            OutMsg::Typing { .. } => {}
            OutMsg::Progress { peer, text } => {
                let clipped = crate::tools::clip(&text, SLACK_CHUNK);
                if let Some((ch, ts)) = progress_msgs.get(&peer).cloned() {
                    if !ts.is_empty()
                        && api_call(http, bot_token, "chat.update", json!({ "channel": ch, "ts": ts, "text": clipped }))
                            .await
                            .is_err()
                    {
                        progress_msgs.remove(&peer);
                    }
                } else if let Some((ch, ts)) = post_slack(http, bot_token, &peer, &clipped, None).await {
                    if !ts.is_empty() {
                        progress_msgs.insert(peer, (ch, ts));
                    }
                }
            }
            OutMsg::Text { peer, text } | OutMsg::Answer { peer, text } => {
                clear_slack_progress(http, bot_token, progress_msgs, &peer).await;
                for part in chunks(&text, SLACK_CHUNK) {
                    let ok = post_slack(http, bot_token, &peer, &part, None).await.is_some();
                    record_log("slack", "out", &peer, &peer, &part, ok);
                }
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                clear_slack_progress(http, bot_token, progress_msgs, &peer).await;
                let det = if detail.is_empty() { String::new() } else { format!("\n```\n{}\n```", crate::tools::clip(&detail, 1400)) };
                let section_txt = crate::tools::clip(&format!("*{title}*\n{summary}{det}"), 2850);
                let mut elems = vec![json!({ "type": "button", "style": "primary", "text": { "type": "plain_text", "text": "Yes" }, "value": format!("{session_id}:{perm_id}:once") })];
                if allow_always {
                    elems.push(json!({ "type": "button", "text": { "type": "plain_text", "text": "Yes, always" }, "value": format!("{session_id}:{perm_id}:always") }));
                }
                elems.push(json!({ "type": "button", "style": "danger", "text": { "type": "plain_text", "text": "No" }, "value": format!("{session_id}:{perm_id}:deny") }));
                let blocks = json!([
                    { "type": "section", "text": { "type": "mrkdwn", "text": section_txt } },
                    { "type": "actions", "elements": elems }
                ]);
                let _ = post_slack(http, bot_token, &peer, &format!("{title}: {summary}"), Some(blocks)).await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
                clear_slack_progress(http, bot_token, progress_msgs, &peer).await;
                let qtxt = crate::tools::clip(&format!("{question}\n_(Pick a button or reply with your own answer.)_"), 2850);
                let blocks = if options.is_empty() {
                    None
                } else {
                    let elems: Vec<Value> = options
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(i, o)| json!({ "type": "button", "text": { "type": "plain_text", "text": crate::tools::clip(o, 70) }, "value": format!("q:{session_id}:{qid}:{i}") }))
                        .collect();
                    Some(json!([
                        { "type": "section", "text": { "type": "mrkdwn", "text": qtxt } },
                        { "type": "actions", "elements": elems }
                    ]))
                };
                let _ = post_slack(http, bot_token, &peer, &qtxt, blocks).await;
            }
            OutMsg::GoalReview { peer, session_id, perm_id, criteria } => {
                clear_slack_progress(http, bot_token, progress_msgs, &peer).await;
                let list: String = criteria.iter().map(|c| format!("• {c}\n")).collect();
                let txt = crate::tools::clip(&format!("*Goal Criteria*\n{list}"), 2850);
                let blocks = json!([
                    { "type": "section", "text": { "type": "mrkdwn", "text": txt } },
                    { "type": "actions", "elements": [
                        { "type": "button", "style": "primary", "text": { "type": "plain_text", "text": "Start Goal" }, "value": format!("{session_id}:{perm_id}:once") },
                        { "type": "button", "style": "danger", "text": { "type": "plain_text", "text": "Cancel" }, "value": format!("{session_id}:{perm_id}:deny") }
                    ]}
                ]);
                let _ = post_slack(http, bot_token, &peer, "Goal Review", Some(blocks)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_slack_file_share_subtype_while_ignoring_edits_and_joins() {
        assert!(is_allowed_slack_subtype(&json!({ "type": "message", "text": "hi" })));
        assert!(is_allowed_slack_subtype(&json!({ "type": "message", "subtype": "file_share", "files": [] })));
        assert!(!is_allowed_slack_subtype(&json!({ "type": "message", "subtype": "message_changed" })));
        assert!(!is_allowed_slack_subtype(&json!({ "type": "message", "subtype": "bot_message" })));
        assert!(!is_allowed_slack_subtype(&json!({ "type": "message", "subtype": "channel_join" })));
    }

    #[test]
    fn extracts_slack_file_attachments() {
        let ev = json!({
            "files": [
                { "url_private_download": "https://files.slack.com/files-pri/T1-F1/download/ui.png", "name": "ui.png", "mimetype": "image/png", "size": 4096 },
                { "url_private": "https://files.slack.com/files-pri/T1-F2/clip.mp3", "title": "clip.mp3", "mimetype": "audio/mpeg", "size": 12000 }
            ]
        });
        let files = extract_slack_files(&ev);
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].kind, files[0].filename.as_str()), ("image", "ui.png"));
        assert_eq!((files[1].kind, files[1].filename.as_str()), ("audio", "clip.mp3"));
        assert_eq!(percent_encode_form("bug report #1.png"), "bug+report+%231.png");
    }
}
