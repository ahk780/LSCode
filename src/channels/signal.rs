//! Signal two-way channel via standard local `signal-cli-rest-api` (bbernhard/signal-cli-rest-api).
//! Supports "Note to Self" (`syncMessage.sentMessage`) with echo dedup, proper `group.<base64>`
//! Signal group IDs, `@mention` detection, and clear error reporting in runtime status.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, classify_path, compose_prompt_with_attachments,
    ext_for_mime, guess_mime, prepend_quoted_reply, safe_filename,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, SignalConfig, check_inbound,
    is_dm_owner, normalize_phone, record_log, set_runtime,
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

/// Sends a local file (image, voice/audio, video, PDF, code, up to 15 MB) via Signal REST `base64_attachments`.
pub async fn send_file_to(target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let cfg = Config::load();
    let scfg = cfg.signal.ok_or_else(|| "Signal is not connected.".to_string())?;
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
    let orig_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin")
        .to_string();
    let mime = guess_mime(path);
    let clean_name = safe_filename(&orig_name, ext_for_mime(mime));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let data_uri = format!("data:{mime};filename={clean_name};base64,{b64}");
    let recipient = if target.starts_with("group.") {
        target.to_string()
    } else {
        format!("+{}", normalize_phone(target))
    };
    let http = client()?;

    let res = async {
        let cap = caption.trim();
        let inline = cap.chars().count() <= SIGNAL_CHUNK;
        let resp = http
            .post(format!("{}/v2/send", scfg.api_url))
            .json(&json!({
                "message": if inline { cap } else { "" },
                "number": scfg.phone_number,
                "recipients": [recipient],
                "base64_attachments": [data_uri]
            }))
            .send()
            .await
            .map_err(|_| "Could not reach signal-cli-rest-api".to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Signal attachment send failed (HTTP {}).", resp.status().as_u16()));
        }
        if !inline {
            post_signal(&http, &scfg.api_url, &scfg.phone_number, target, cap).await?;
        }
        Ok(())
    }
    .await;
    let note = format!(
        "[file: {orig_name}]{}",
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("signal", "out", target, target, &note, res.is_ok());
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
    let mut bridge = PeerBridge::for_channel("signal");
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
                    let mut sender = env.get("sourceNumber").or_else(|| env.get("source")).and_then(Value::as_str).unwrap_or("").to_string();
                    let sender_name = env.get("sourceName").and_then(Value::as_str).unwrap_or(&sender).to_string();

                    // Support both normal incoming messages AND "Note to Self" (`syncMessage.sentMessage`).
                    let (msg_obj, is_self) = if let Some(dm) = env.get("dataMessage") {
                        let self_flag = !sender.is_empty() && normalize_phone(&sender) == own_digits;
                        (dm, self_flag)
                    } else if let Some(sm) = env.pointer("/syncMessage/sentMessage") {
                        let dest = sm.get("destinationNumber").or_else(|| sm.get("destination")).and_then(Value::as_str).unwrap_or("");
                        if normalize_phone(dest) == own_digits && sm.get("groupInfo").is_none() {
                            if sender.is_empty() {
                                sender = cur.phone_number.clone();
                            }
                            (sm, true)
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    };

                    let raw_text = msg_obj.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    let att_refs = extract_signal_attachments(msg_obj);
                    let reply_to = extract_signal_quote(msg_obj);
                    if (raw_text.is_empty() && att_refs.is_empty()) || sender.is_empty() {
                        continue;
                    }
                    let text = if raw_text.is_empty() {
                        match att_refs.first().map(|a| a.kind) {
                            Some("image") => "[Photo]".to_string(),
                            Some("audio") => "[Voice note]".to_string(),
                            Some("video") => "[Video]".to_string(),
                            _ => "[File]".to_string(),
                        }
                    } else {
                        raw_text.clone()
                    };
                    if is_self && !raw_text.is_empty() {
                        if let Some(pos) = sent_echoes.iter().position(|(t, _)| t == &raw_text) {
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
                            let mut attachments = Vec::new();
                            let mut transcript = None;
                            if !att_refs.is_empty() {
                                for aref in att_refs.iter().take(4) {
                                    match download_signal_attachment(&http, &cur.api_url, aref).await {
                                        Ok(att) => {
                                            if att.kind == "audio" && transcript.is_none() {
                                                transcript = media::transcribe_audio(&att.path).await;
                                            }
                                            attachments.push(att);
                                        }
                                        Err(e) => {
                                            let _ = post_signal(&http, &cur.api_url, &cur.phone_number, &peer, &format!("Could not download attachment `{}`: {e}", aref.filename)).await;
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
                            record_log("signal", "in", &sender, &sender_name, &final_prompt, true);
                            let is_owner = is_dm_owner("signal", &cur.policy, is_group, is_self, &sender);
                            let outs = bridge.handle_message(sessions, &peer, &final_prompt, &cur.policy, None, is_owner).await;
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
        let peer = msg.peer().to_string();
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

struct SignalAttachmentRef {
    id: String,
    filename: String,
    mime: String,
    size: u64,
    kind: &'static str,
}

fn extract_signal_attachments(msg_obj: &Value) -> Vec<SignalAttachmentRef> {
    let Some(arr) = msg_obj.get("attachments").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|a| {
            let id = a.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() || id.contains("..") || id.contains('/') || id.contains('\\') {
                return None;
            }
            let mime = a
                .get("contentType")
                .and_then(Value::as_str)
                .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let filename = a
                .get("filename")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("attachment.{}", ext_for_mime(&mime)));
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
            Some(SignalAttachmentRef { id, filename, mime, size, kind })
        })
        .collect()
}

fn extract_signal_quote(msg_obj: &Value) -> Option<(Option<String>, String)> {
    let q = msg_obj.get("quote")?;
    let text = q.get("text").and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    let author = q
        .get("authorNumber")
        .or_else(|| q.get("author"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((author, text.to_string()))
}

async fn download_signal_attachment(http: &reqwest::Client, api_url: &str, aref: &SignalAttachmentRef) -> Result<InboundAttachment, String> {
    if aref.size as usize > MAX_MEDIA_BYTES {
        return Err(format!(
            "too large ({}, max {})",
            media::format_size(aref.size),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let res = http
        .get(format!("{api_url}/v1/attachments/{}", aref.id))
        .send()
        .await
        .map_err(|_| "could not download Signal attachment".to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| "failed reading Signal attachment".to_string())?;
    let saved = media::save_inbound("signal", &aref.filename, &aref.mime, &bytes)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_signal_attachments_safely_and_parses_quotes() {
        let dm = json!({
            "message": "Look at this",
            "attachments": [
                { "id": "att_123.jpg", "contentType": "image/jpeg", "filename": "bug.jpg", "size": 1024 },
                { "id": "../escape", "contentType": "text/plain" },
                { "id": "voice_456", "contentType": "audio/aac", "size": 4096 }
            ],
            "quote": { "authorNumber": "+15551234567", "text": "Can you reproduce the crash?" }
        });
        let atts = extract_signal_attachments(&dm);
        assert_eq!(atts.len(), 2);
        assert_eq!((atts[0].id.as_str(), atts[0].kind), ("att_123.jpg", "image"));
        assert_eq!((atts[1].id.as_str(), atts[1].kind, atts[1].filename.as_str()), ("voice_456", "audio", "attachment.m4a"));

        let (who, q) = extract_signal_quote(&dm).unwrap();
        assert_eq!(who.as_deref(), Some("+15551234567"));
        assert_eq!(q, "Can you reproduce the crash?");
    }
}
