//! Matrix Client-Server API v3 two-way channel (supports any Matrix homeserver: matrix.org,
//! Element, Synapse, Dendrite, Conduit, self-hosted).
//!
//! Tracks room membership & `m.direct` account data across incremental `/sync` calls (fail-closed
//! to group room when unknown), checks invite authorization before auto-joining, ignores `m.notice`
//! bot echoes, and applies exponential backoff on HTTP 401/429/5xx errors.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, classify_path, compose_prompt_with_attachments,
    guess_mime,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, MatrixConfig, check_inbound,
    delete_secret, ids_match, is_dm_owner, load_secret, record_log, save_secret, set_runtime,
    strip_mention_ci,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const MATRIX_CHUNK: usize = 3500;

fn client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(timeout_secs))
        .map_err(|e| e.to_string())
}

fn clean_homeserver(raw: &str) -> Result<String, String> {
    let s = raw.trim().trim_end_matches('/');
    if !s.starts_with("https://") && !s.starts_with("http://") {
        return Err("Matrix homeserver URL must start with https:// (e.g. https://matrix.org).".to_string());
    }
    Ok(s.to_string())
}

/// Validates a Matrix access token via `/_matrix/client/v3/account/whoami` and stores it in keychain.
pub async fn connect(homeserver: &str, access_token: &str, folder: &Path) -> Result<String, String> {
    let hs = clean_homeserver(homeserver)?;
    let token = access_token.trim();
    if token.len() < 12 {
        return Err("Paste a valid Matrix access token (from Element → Settings → Help & About → Access Token).".to_string());
    }
    let http = client(20)?;
    let res = http
        .get(format!("{hs}/_matrix/client/v3/account/whoami"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| format!("Could not reach Matrix homeserver {hs}"))?;
    if !res.status().is_success() {
        return Err(format!("Matrix homeserver rejected the token (HTTP {}).", res.status().as_u16()));
    }
    let v: Value = res.json().await.map_err(|_| "Could not read Matrix whoami response.".to_string())?;
    let user_id = v.get("user_id").and_then(Value::as_str).unwrap_or("").to_string();
    if user_id.is_empty() {
        return Err("Matrix whoami response did not include a user_id.".to_string());
    }
    save_secret("matrix", token)?;

    let mut cfg = Config::load();
    let mut policy = cfg
        .matrix
        .as_ref()
        .map(|m| m.policy.clone())
        .unwrap_or_else(|| ChannelPolicy::default_with_folder(folder));
    if policy.folder.is_empty() {
        policy.folder = folder.display().to_string();
    }
    cfg.matrix = Some(MatrixConfig {
        enabled: true,
        homeserver: hs,
        user_id: user_id.clone(),
        auto_join_allowed: cfg.matrix.as_ref().map(|m| m.auto_join_allowed).unwrap_or(true),
        policy,
    });
    cfg.save()?;
    Ok(user_id)
}

pub fn disconnect() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.matrix.take().is_some();
    delete_secret("matrix");
    cfg.save()?;
    Ok(had)
}

fn url_encode_room(room: &str) -> String {
    let mut out = String::with_capacity(room.len() + 8);
    for b in room.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

async fn send_room_event(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, text: &str) -> Result<Option<String>, String> {
    let enc = url_encode_room(room_id.trim());
    let mut last_id = None;
    for part in chunks(text, MATRIX_CHUNK) {
        let txn = uuid::Uuid::new_v4().simple().to_string();
        let res = http
            .put(format!("{hs}/_matrix/client/v3/rooms/{enc}/send/m.room.message/{txn}"))
            .bearer_auth(token)
            .json(&json!({ "msgtype": "m.text", "body": part }))
            .send()
            .await
            .map_err(|_| "Could not reach Matrix homeserver".to_string())?;
        if !res.status().is_success() {
            return Err(format!("Matrix send failed (HTTP {}).", res.status().as_u16()));
        }
        if let Ok(v) = res.json::<Value>().await {
            if let Some(eid) = v.get("event_id").and_then(Value::as_str) {
                last_id = Some(eid.to_string());
            }
        }
    }
    Ok(last_id)
}

async fn send_room(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, text: &str) -> Result<(), String> {
    send_room_event(http, hs, token, room_id, text).await.map(|_| ())
}

async fn edit_room_event(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, orig_event_id: &str, text: &str) -> Result<(), String> {
    let enc = url_encode_room(room_id.trim());
    let txn = uuid::Uuid::new_v4().simple().to_string();
    let clipped = crate::tools::clip(text, MATRIX_CHUNK);
    let res = http
        .put(format!("{hs}/_matrix/client/v3/rooms/{enc}/send/m.room.message/{txn}"))
        .bearer_auth(token)
        .json(&json!({
            "msgtype": "m.text",
            "body": format!("* {clipped}"),
            "m.new_content": { "msgtype": "m.text", "body": clipped },
            "m.relates_to": { "rel_type": "m.replace", "event_id": orig_event_id }
        }))
        .send()
        .await
        .map_err(|_| "Could not reach Matrix homeserver".to_string())?;
    if !res.status().is_success() {
        return Err(format!("Matrix edit failed (HTTP {}).", res.status().as_u16()));
    }
    Ok(())
}

async fn redact_room_event(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, event_id: &str) {
    let enc = url_encode_room(room_id.trim());
    let ev_enc = url_encode_room(event_id.trim());
    let txn = uuid::Uuid::new_v4().simple().to_string();
    let _ = http
        .put(format!("{hs}/_matrix/client/v3/rooms/{enc}/redact/{ev_enc}/{txn}"))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .await;
}

async fn send_typing(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, user_id: &str, on: bool) {
    let enc = url_encode_room(room_id.trim());
    let uid = url_encode_room(user_id.trim());
    let body = if on { json!({ "typing": true, "timeout": 15000 }) } else { json!({ "typing": false }) };
    let _ = http
        .put(format!("{hs}/_matrix/client/v3/rooms/{enc}/typing/{uid}"))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await;
}

async fn resolve_matrix_room(http: &reqwest::Client, hs: &str, token: &str, target: &str) -> Result<String, String> {
    if target.trim().starts_with('@') {
        let create = http
            .post(format!("{hs}/_matrix/client/v3/createRoom"))
            .bearer_auth(token)
            .json(&json!({ "is_direct": true, "invite": [target.trim()] }))
            .send()
            .await
            .map_err(|_| "Could not reach Matrix homeserver".to_string())?;
        if !create.status().is_success() {
            return Err(format!("Could not create Matrix DM room for {} (HTTP {}).", target.trim(), create.status().as_u16()));
        }
        let v: Value = create.json().await.map_err(|_| "Invalid Matrix createRoom response.".to_string())?;
        v.get("room_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Matrix createRoom response missing room_id.".to_string())
            .map(str::to_string)
    } else {
        Ok(target.trim().to_string())
    }
}

/// Sends a message to a Matrix Room ID (`!room:server`) or opens/creates a DM if given `@user:server`.
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let cfg = Config::load();
    let mcfg = cfg.matrix.ok_or_else(|| "Matrix is not connected.".to_string())?;
    let token = tokio::task::spawn_blocking(|| load_secret("matrix"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Matrix access token missing from keychain.".to_string())?;
    let http = client(20)?;
    let res = async {
        let room_id = resolve_matrix_room(&http, &mcfg.homeserver, &token, target).await?;
        send_room(&http, &mcfg.homeserver, &token, &room_id, text).await
    }
    .await;
    record_log("matrix", "out", target, target, text, res.is_ok());
    res
}

/// Uploads a local image, audio, video, or file (up to 15 MB) to Matrix via `/_matrix/media/v3/upload`.
pub async fn send_file_to(target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let cfg = Config::load();
    let mcfg = cfg.matrix.ok_or_else(|| "Matrix is not connected.".to_string())?;
    let token = tokio::task::spawn_blocking(|| load_secret("matrix"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Matrix access token missing from keychain.".to_string())?;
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
    let kind = classify_path(path);
    let size = bytes.len() as u64;
    let http = client(30)?;

    let res = async {
        let room_id = resolve_matrix_room(&http, &mcfg.homeserver, &token, target).await?;
        let up = http
            .post(format!("{}/_matrix/media/v3/upload?filename={}", mcfg.homeserver, url_encode_room(&filename)))
            .bearer_auth(&token)
            .header("Content-Type", mime)
            .body(bytes)
            .send()
            .await
            .map_err(|_| "Could not upload media to Matrix homeserver.".to_string())?;
        if !up.status().is_success() {
            return Err(format!("Matrix media upload failed (HTTP {}).", up.status().as_u16()));
        }
        let up_v: Value = up.json().await.map_err(|_| "Invalid Matrix upload response.".to_string())?;
        let mxc = up_v
            .get("content_uri")
            .and_then(Value::as_str)
            .ok_or_else(|| "Matrix media upload response missing content_uri.".to_string())?;
        let msgtype = match kind {
            "image" => "m.image",
            "audio" => "m.audio",
            "video" => "m.video",
            _ => "m.file",
        };
        let enc = url_encode_room(&room_id);
        let txn = uuid::Uuid::new_v4().simple().to_string();
        let ev_res = http
            .put(format!("{}/_matrix/client/v3/rooms/{enc}/send/m.room.message/{txn}", mcfg.homeserver))
            .bearer_auth(&token)
            .json(&json!({
                "msgtype": msgtype,
                "body": filename,
                "filename": filename,
                "url": mxc,
                "info": { "mimetype": mime, "size": size }
            }))
            .send()
            .await
            .map_err(|_| "Could not send Matrix media event.".to_string())?;
        if !ev_res.status().is_success() {
            return Err(format!("Matrix media message failed (HTTP {}).", ev_res.status().as_u16()));
        }
        let cap = caption.trim();
        if !cap.is_empty() {
            send_room(&http, &mcfg.homeserver, &token, &room_id, cap).await?;
        }
        Ok(())
    }
    .await;
    let note = format!(
        "[file: {filename}]{}",
        if caption.trim().is_empty() { String::new() } else { format!(" {}", caption.trim()) }
    );
    record_log("matrix", "out", target, target, &note, res.is_ok());
    res
}

pub async fn run(sessions: Sessions, wake: Arc<tokio::sync::Notify>) {
    loop {
        let cfg = Config::load();
        let Some(mcfg) = cfg.matrix.filter(|m| m.enabled) else {
            set_runtime("matrix", ChannelRuntime::off());
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        };
        let token = tokio::task::spawn_blocking(|| load_secret("matrix")).await.ok().flatten();
        let Some(token) = token else {
            set_runtime("matrix", ChannelRuntime::error("Matrix access token missing from keychain."));
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            continue;
        };
        set_runtime("matrix", ChannelRuntime {
            state: "connecting".to_string(),
            detail: format!("Connecting to {} as {}...", mcfg.homeserver, mcfg.user_id),
            linked_as: Some(mcfg.user_id.clone()),
            ..Default::default()
        });
        serve_sync(&sessions, &mcfg, &token, &wake).await;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

fn update_direct_rooms(v: &Value, direct_rooms: &mut HashSet<String>) {
    let Some(events) = v.pointer("/account_data/events").and_then(Value::as_array) else { return };
    for ev in events {
        if ev.get("type").and_then(Value::as_str) != Some("m.direct") {
            continue;
        }
        if let Some(map) = ev.get("content").and_then(Value::as_object) {
            direct_rooms.clear();
            for rooms in map.values() {
                if let Some(arr) = rooms.as_array() {
                    for r in arr {
                        if let Some(rid) = r.as_str() {
                            direct_rooms.insert(rid.to_string());
                        }
                    }
                }
            }
        }
    }
}

struct MatrixMediaRef {
    mxc_url: String,
    filename: String,
    mime: String,
    size: u64,
    kind: &'static str,
}

fn parse_mxc(mxc: &str) -> Option<(&str, &str)> {
    let rest = mxc.trim().strip_prefix("mxc://")?;
    let (server, media_id) = rest.split_once('/')?;
    if server.is_empty()
        || media_id.is_empty()
        || server.contains("..")
        || media_id.contains("..")
        || media_id.contains('/')
        || server.contains('?')
        || media_id.contains('?')
    {
        return None;
    }
    Some((server, media_id))
}

fn extract_matrix_media(ev: &Value) -> Option<MatrixMediaRef> {
    let msgtype = ev.pointer("/content/msgtype").and_then(Value::as_str)?;
    let kind = match msgtype {
        "m.image" => "image",
        "m.audio" => "audio",
        "m.video" => "video",
        "m.file" => "document",
        _ => return None,
    };
    let mxc_url = ev.pointer("/content/url").and_then(Value::as_str)?.trim().to_string();
    parse_mxc(&mxc_url)?;
    let filename = ev
        .pointer("/content/filename")
        .or_else(|| ev.pointer("/content/body"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment.bin")
        .to_string();
    let mime = ev
        .pointer("/content/info/mimetype")
        .and_then(Value::as_str)
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
        .unwrap_or_else(|| guess_mime(Path::new(&filename)).to_string());
    let size = ev.pointer("/content/info/size").and_then(Value::as_u64).unwrap_or(0);
    Some(MatrixMediaRef { mxc_url, filename, mime, size, kind })
}

async fn download_matrix_media(http: &reqwest::Client, hs: &str, token: &str, mref: &MatrixMediaRef) -> Result<InboundAttachment, String> {
    if mref.size as usize > MAX_MEDIA_BYTES {
        return Err(format!(
            "too large ({}, max {})",
            media::format_size(mref.size),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let Some((server, media_id)) = parse_mxc(&mref.mxc_url) else {
        return Err("invalid Matrix mxc:// URL".to_string());
    };
    let srv_enc = url_encode_room(server);
    let id_enc = url_encode_room(media_id);
    // Prefer Matrix v1.11 authenticated media endpoint, falling back to legacy /_matrix/media/v3 on 404.
    let auth_url = format!("{hs}/_matrix/client/v1/media/download/{srv_enc}/{id_enc}");
    let mut res = http
        .get(&auth_url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "could not download Matrix attachment".to_string())?;
    if res.status().as_u16() == 404 {
        let legacy_url = format!("{hs}/_matrix/media/v3/download/{srv_enc}/{id_enc}");
        res = http
            .get(&legacy_url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| "could not download Matrix attachment".to_string())?;
    }
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| "failed reading Matrix attachment".to_string())?;
    let saved = media::save_inbound("matrix", &mref.filename, &mref.mime, &bytes)?;
    let saved_name = saved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&mref.filename)
        .to_string();
    Ok(InboundAttachment {
        kind: mref.kind.to_string(),
        path: saved,
        filename: saved_name,
        mime: mref.mime.clone(),
        size: bytes.len() as u64,
    })
}

async fn serve_sync(sessions: &Sessions, mcfg: &MatrixConfig, token: &str, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client(45) else { return };
    let mut bridge = PeerBridge::for_channel("matrix");
    let mut progress_msgs: HashMap<String, String> = HashMap::new();

    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<(String, String, String, bool, Option<MatrixMediaRef>)>();
    let poller = {
        let http = http.clone();
        let hs = mcfg.homeserver.clone();
        let tok = token.to_string();
        let own_uid = mcfg.user_id.clone();
        tokio::spawn(async move {
            let mut room_members: HashMap<String, u64> = HashMap::new();
            let mut direct_rooms: HashSet<String> = HashSet::new();
            let mut next: Option<String> = None;
            let mut wait = 2u64;

            // Prime `since`, room member counts, and `m.direct` BEFORE processing timelines (prevents history replay!).
            while next.is_none() {
                let prime_url = format!("{hs}/_matrix/client/v3/sync?timeout=0&filter=%7B%22room%22%3A%7B%22timeline%22%3A%7B%22limit%22%3A0%7D%7D%7D");
                match http.get(&prime_url).bearer_auth(&tok).send().await {
                    Ok(r) if r.status().is_success() => {
                        if let Ok(v) = r.json::<Value>().await {
                            update_direct_rooms(&v, &mut direct_rooms);
                            if let Some(joined) = v.pointer("/rooms/join").and_then(Value::as_object) {
                                for (rid, room) in joined {
                                    if let Some(cnt) = room.pointer("/summary/m.joined_member_count").and_then(Value::as_u64) {
                                        room_members.insert(rid.clone(), cnt);
                                    }
                                }
                            }
                            if let Some(nb) = v.get("next_batch").and_then(Value::as_str) {
                                next = Some(nb.to_string());
                                set_runtime("matrix", ChannelRuntime {
                                    state: "connected".to_string(),
                                    detail: format!("Syncing as {own_uid}"),
                                    linked_as: Some(own_uid.clone()),
                                    ..Default::default()
                                });
                                break;
                            }
                        }
                    }
                    Ok(r) => {
                        let code = r.status().as_u16();
                        set_runtime("matrix", ChannelRuntime::error(format!("Matrix sync failed (HTTP {code}). Check access token or homeserver.")));
                        if code == 401 || code == 403 {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        } else {
                            tokio::time::sleep(Duration::from_secs(wait)).await;
                            wait = (wait * 2).min(60);
                        }
                    }
                    Err(_) => {
                        set_runtime("matrix", ChannelRuntime::error(format!("Could not reach Matrix homeserver {hs}")));
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(60);
                    }
                }
            }

            wait = 2;
            loop {
                let mut url = format!("{hs}/_matrix/client/v3/sync?timeout=25000");
                if let Some(s) = &next {
                    url.push_str("&since=");
                    url.push_str(&url_encode_room(s));
                }
                let res = match http.get(&url).bearer_auth(&tok).send().await {
                    Ok(r) => r,
                    Err(_) => {
                        set_runtime("matrix", ChannelRuntime::error("Lost connection to Matrix homeserver; retrying…"));
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(60);
                        continue;
                    }
                };
                let status = res.status();
                let Ok(v) = res.json::<Value>().await else {
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    wait = (wait * 2).min(60);
                    continue;
                };
                if !status.is_success() || v.get("errcode").is_some() {
                    let err_msg = v.get("error").and_then(Value::as_str).unwrap_or("sync error");
                    let retry_ms = v.get("retry_after_ms").and_then(Value::as_u64).unwrap_or(wait * 1000).clamp(2000, 60_000);
                    set_runtime("matrix", ChannelRuntime::error(format!("Matrix ({}): {err_msg}", status.as_u16())));
                    tokio::time::sleep(Duration::from_millis(retry_ms)).await;
                    wait = (wait * 2).min(60);
                    continue;
                }
                if wait > 2 {
                    wait = 2;
                    set_runtime("matrix", ChannelRuntime {
                        state: "connected".to_string(),
                        detail: format!("Syncing as {own_uid}"),
                        linked_as: Some(own_uid.clone()),
                        ..Default::default()
                    });
                }
                if let Some(nb) = v.get("next_batch").and_then(Value::as_str) {
                    next = Some(nb.to_string());
                }
                update_direct_rooms(&v, &mut direct_rooms);

                // Authorized auto-join only: verify inviter or room against current policy!
                if let Some(invites) = v.pointer("/rooms/invite").and_then(Value::as_object) {
                    let cur = Config::load().matrix;
                    if let Some(cur) = cur.filter(|m| m.enabled && m.auto_join_allowed) {
                        for (room_id, invite_room) in invites {
                            let invite_events = invite_room
                                .pointer("/invite_state/events")
                                .and_then(Value::as_array);
                            let mut inviter = "";
                            let mut is_direct_invite = false;
                            if let Some(evs) = invite_events {
                                for ev in evs {
                                    if ev.get("type").and_then(Value::as_str) == Some("m.room.member")
                                        && ev.get("state_key").and_then(Value::as_str) == Some(own_uid.as_str())
                                    {
                                        inviter = ev.get("sender").and_then(Value::as_str).unwrap_or("");
                                        is_direct_invite = ev.pointer("/content/is_direct").and_then(Value::as_bool).unwrap_or(false);
                                    }
                                }
                            }
                            let inviter_allowed = !inviter.is_empty()
                                && cur.policy.allowed_senders.iter().any(|s| ids_match("matrix", &s.id, inviter));
                            let room_allowed = cur.policy.allowed_groups.iter().any(|g| ids_match("matrix", &g.id, room_id));
                            let dm_open = is_direct_invite && cur.policy.dm_policy == DmPolicy::Open;
                            if inviter_allowed || room_allowed || dm_open {
                                let enc = url_encode_room(room_id);
                                if http
                                    .post(format!("{hs}/_matrix/client/v3/rooms/{enc}/join"))
                                    .bearer_auth(&tok)
                                    .json(&json!({}))
                                    .send()
                                    .await
                                    .is_ok_and(|r| r.status().is_success())
                                {
                                    if is_direct_invite {
                                        direct_rooms.insert(room_id.clone());
                                    }
                                    record_log("matrix", "system", room_id, inviter, "Auto-joined authorized Matrix room", true);
                                }
                            } else {
                                record_log("matrix", "blocked", room_id, inviter, "Ignored Matrix invite from unlisted sender/room", false);
                            }
                        }
                    }
                }

                if let Some(joined) = v.pointer("/rooms/join").and_then(Value::as_object) {
                    for (room_id, room) in joined {
                        if let Some(cnt) = room.pointer("/summary/m.joined_member_count").and_then(Value::as_u64) {
                            room_members.insert(room_id.clone(), cnt);
                        }
                        // Fail-closed: only treat as DM if marked in `m.direct` OR known member count <= 2!
                        let is_group = if direct_rooms.contains(room_id) {
                            false
                        } else {
                            room_members.get(room_id).copied().map(|c| c > 2).unwrap_or(true)
                        };
                        let Some(events) = room.pointer("/timeline/events").and_then(Value::as_array) else { continue };
                        for ev in events {
                            if ev.get("type").and_then(Value::as_str) != Some("m.room.message") {
                                continue;
                            }
                            // Matrix bot spec: ignore m.notice to prevent bot-to-bot loops!
                            if ev.pointer("/content/msgtype").and_then(Value::as_str) == Some("m.notice") {
                                continue;
                            }
                            let sender = ev.get("sender").and_then(Value::as_str).unwrap_or("");
                            if sender.is_empty() || sender == own_uid {
                                continue;
                            }
                            let media_ref = extract_matrix_media(ev);
                            let raw_body = ev.pointer("/content/body").and_then(Value::as_str).unwrap_or("").trim();
                            // For media events without a separate caption, `body` equals the filename; avoid duplicating it as caption.
                            let caption = match &media_ref {
                                Some(mr) if raw_body == mr.filename => "",
                                _ => raw_body,
                            };
                            if caption.is_empty() && media_ref.is_none() {
                                continue;
                            }
                            if msg_tx.send((room_id.clone(), sender.to_string(), caption.to_string(), is_group, media_ref)).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        })
    };

    let mut tick = tokio::time::interval(Duration::from_secs(6));
    let mut beats = 0u32;
    loop {
        tokio::select! {
            _ = wake.notified() => {
                let exp_tok = token.to_string();
                let exp_hs = mcfg.homeserver.clone();
                let changed = tokio::task::spawn_blocking(move || {
                    !Config::load().matrix.is_some_and(|m| m.enabled && m.homeserver == exp_hs)
                        || load_secret("matrix").as_deref() != Some(exp_tok.as_str())
                })
                .await
                .unwrap_or(false);
                if changed {
                    break;
                }
            }
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                if !Config::load().matrix.is_some_and(|m| m.enabled) {
                    break;
                }
                for peer in bridge.busy_peers_needing_typing() {
                    send_typing(&http, &mcfg.homeserver, token, &peer, &mcfg.user_id, true).await;
                }
                if beats % 10 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            incoming = msg_rx.recv() => {
                let Some((room_id, sender, raw_text, is_group, media_ref)) = incoming else { break };
                let cfg = Config::load();
                let Some(cur) = cfg.matrix else { continue };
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
                let localpart = cur.user_id.trim_start_matches('@').split(':').next().unwrap_or("");
                let mentioned = text.to_lowercase().contains(&cur.user_id.to_lowercase())
                    || (!localpart.is_empty() && text.to_lowercase().contains(&format!("@{localpart}")));
                let mut clean = strip_mention_ci(&text, &cur.user_id);
                if !localpart.is_empty() {
                    clean = strip_mention_ci(&clean, &format!("@{localpart}"));
                }
                let has_prompt = bridge.has_pending_prompt(&room_id);
                let decision = check_inbound(
                    "matrix",
                    &cur.policy,
                    is_group,
                    false,
                    mentioned,
                    &sender,
                    &sender,
                    if is_group { Some(room_id.as_str()) } else { None },
                    &room_id,
                    &clean,
                    false,
                    has_prompt,
                );
                match decision {
                    InboundDecision::Allow { stripped_text } => {
                        let mut attachments = Vec::new();
                        let mut transcript = None;
                        if let Some(mref) = media_ref {
                            send_typing(&http, &cur.homeserver, token, &room_id, &cur.user_id, true).await;
                            match download_matrix_media(&http, &cur.homeserver, token, &mref).await {
                                Ok(att) => {
                                    if att.kind == "audio" {
                                        transcript = media::transcribe_audio(&att.path).await;
                                    }
                                    attachments.push(att);
                                }
                                Err(e) => {
                                    let _ = send_room(&http, &cur.homeserver, token, &room_id, &format!("Could not download attachment `{}`: {e}", mref.filename)).await;
                                    if raw_text.is_empty() {
                                        continue;
                                    }
                                }
                            }
                        }
                        let final_prompt = if attachments.is_empty() {
                            stripped_text
                        } else {
                            let caption = if raw_text.is_empty() { "" } else { stripped_text.as_str() };
                            compose_prompt_with_attachments(caption, &attachments, transcript.as_deref())
                        };
                        record_log("matrix", "in", &sender, &sender, &final_prompt, true);
                        let is_owner = is_dm_owner("matrix", &cur.policy, is_group, false, &sender);
                        let outs = bridge.handle_message(sessions, &room_id, &final_prompt, &cur.policy, None, is_owner).await;
                        dispatch_matrix_outs(&http, &cur.homeserver, token, &cur.user_id, &mut progress_msgs, outs).await;
                    }
                    InboundDecision::PairRequired { code, send_notice, .. } => {
                        record_log("matrix", "blocked", &sender, &sender, &format!("Pairing required ({code})"), false);
                        if send_notice {
                            let _ = send_room(&http, &cur.homeserver, token, &room_id, &format!("Approval required before chatting with LS Code.\nPairing code: {code}\nApprove in LS Code → Channels → Matrix.")).await;
                        }
                    }
                    InboundDecision::Drop(_) => {}
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_matrix_outs(&http, &mcfg.homeserver, token, &mcfg.user_id, &mut progress_msgs, outs).await;
            }
        }
    }
    poller.abort();
}

async fn clear_matrix_progress(http: &reqwest::Client, hs: &str, token: &str, progress_msgs: &mut HashMap<String, String>, peer: &str) {
    if let Some(eid) = progress_msgs.remove(peer) {
        redact_room_event(http, hs, token, peer, &eid).await;
    }
}

async fn dispatch_matrix_outs(
    http: &reqwest::Client,
    hs: &str,
    token: &str,
    user_id: &str,
    progress_msgs: &mut HashMap<String, String>,
    outs: Vec<OutMsg>,
) {
    for msg in outs {
        match &msg {
            OutMsg::Typing { peer, on } => {
                if !*on {
                    clear_matrix_progress(http, hs, token, progress_msgs, peer).await;
                }
                send_typing(http, hs, token, peer, user_id, *on).await;
            }
            OutMsg::Progress { peer, text } => {
                if let Some(eid) = progress_msgs.get(peer).cloned() {
                    if edit_room_event(http, hs, token, peer, &eid, text).await.is_err() {
                        progress_msgs.remove(peer);
                    }
                } else if let Ok(Some(eid)) = send_room_event(http, hs, token, peer, text).await {
                    progress_msgs.insert(peer.clone(), eid);
                }
            }
            _ => {
                let peer = msg.peer().to_string();
                clear_matrix_progress(http, hs, token, progress_msgs, &peer).await;
                if let Some(body) = format_text_prompt(&msg) {
                    let ok = send_room(http, hs, token, &peer, &body).await.is_ok();
                    record_log("matrix", "out", &peer, &peer, &body, ok);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mxc_urls_safely_and_extracts_matrix_media_events() {
        assert_eq!(parse_mxc("mxc://matrix.org/abc123XYZ"), Some(("matrix.org", "abc123XYZ")));
        assert_eq!(parse_mxc("mxc://matrix.org/../secret"), None);
        assert_eq!(parse_mxc("https://matrix.org/abc"), None);

        let ev = json!({
            "content": {
                "msgtype": "m.image",
                "body": "screen.png",
                "url": "mxc://matrix.org/img99",
                "info": { "mimetype": "image/png", "size": 2048 }
            }
        });
        let m = extract_matrix_media(&ev).unwrap();
        assert_eq!((m.kind, m.filename.as_str(), m.mime.as_str()), ("image", "screen.png", "image/png"));

        let audio = json!({
            "content": {
                "msgtype": "m.audio",
                "body": "voice.ogg",
                "url": "mxc://matrix.org/aud1",
                "info": { "mimetype": "audio/ogg" }
            }
        });
        assert_eq!(extract_matrix_media(&audio).unwrap().kind, "audio");
    }
}
