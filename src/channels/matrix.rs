//! Matrix Client-Server API v3 two-way channel (supports any Matrix homeserver: matrix.org,
//! Element, Synapse, Dendrite, Conduit, self-hosted).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, InboundDecision, MatrixConfig, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime,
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
    set_runtime("matrix", ChannelRuntime::off());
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

async fn send_room(http: &reqwest::Client, hs: &str, token: &str, room_id: &str, text: &str) -> Result<(), String> {
    let enc = url_encode_room(room_id.trim());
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
    }
    Ok(())
}

pub async fn send_to(room_id: &str, text: &str) -> Result<(), String> {
    let cfg = Config::load();
    let mcfg = cfg.matrix.ok_or_else(|| "Matrix is not connected.".to_string())?;
    let token = tokio::task::spawn_blocking(|| load_secret("matrix"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Matrix access token missing from keychain.".to_string())?;
    let http = client(20)?;
    let res = send_room(&http, &mcfg.homeserver, &token, room_id, text).await;
    record_log("matrix", "out", room_id, room_id, text, res.is_ok());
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
            state: "connected".to_string(),
            detail: format!("Syncing as {}", mcfg.user_id),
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

async fn serve_sync(sessions: &Sessions, mcfg: &MatrixConfig, token: &str, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client(45) else { return };
    let mut since: Option<String> = None;
    let mut bridge = PeerBridge::new();

    // Prime `since` token so we don't replay historical messages on startup.
    if let Ok(r) = http
        .get(format!("{}/_matrix/client/v3/sync?timeout=0&filter=%7B%22room%22%3A%7B%22timeline%22%3A%7B%22limit%22%3A0%7D%7D%7D", mcfg.homeserver))
        .bearer_auth(token)
        .send()
        .await
    {
        if let Ok(v) = r.json::<Value>().await {
            since = v.get("next_batch").and_then(Value::as_str).map(str::to_string);
        }
    }

    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<(String, String, String, bool)>();
    let poller = {
        let http = http.clone();
        let hs = mcfg.homeserver.clone();
        let tok = token.to_string();
        let own_uid = mcfg.user_id.clone();
        let auto_join = mcfg.auto_join_allowed;
        tokio::spawn(async move {
            let mut next = since;
            loop {
                let mut url = format!("{hs}/_matrix/client/v3/sync?timeout=25000");
                if let Some(s) = &next {
                    url.push_str("&since=");
                    url.push_str(&url_encode_room(s));
                }
                let Ok(res) = http.get(&url).bearer_auth(&tok).send().await else {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    continue;
                };
                let Ok(v) = res.json::<Value>().await else {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    continue;
                };
                if let Some(nb) = v.get("next_batch").and_then(Value::as_str) {
                    next = Some(nb.to_string());
                }
                // Auto-join invited rooms if enabled
                if auto_join {
                    if let Some(invites) = v.pointer("/rooms/invite").and_then(Value::as_object) {
                        for room_id in invites.keys() {
                            let enc = url_encode_room(room_id);
                            let _ = http.post(format!("{hs}/_matrix/client/v3/rooms/{enc}/join")).bearer_auth(&tok).json(&json!({})).send().await;
                        }
                    }
                }
                if let Some(joined) = v.pointer("/rooms/join").and_then(Value::as_object) {
                    for (room_id, room) in joined {
                        let member_count = room
                            .pointer("/summary/m.joined_member_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(2);
                        let is_group = member_count > 2;
                        let Some(events) = room.pointer("/timeline/events").and_then(Value::as_array) else { continue };
                        for ev in events {
                            if ev.get("type").and_then(Value::as_str) != Some("m.room.message") {
                                continue;
                            }
                            let sender = ev.get("sender").and_then(Value::as_str).unwrap_or("");
                            if sender.is_empty() || sender == own_uid {
                                continue;
                            }
                            let body = ev.pointer("/content/body").and_then(Value::as_str).unwrap_or("").trim();
                            if body.is_empty() {
                                continue;
                            }
                            if msg_tx.send((room_id.clone(), sender.to_string(), body.to_string(), is_group)).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        })
    };

    let mut tick = tokio::time::interval(Duration::from_secs(6));
    loop {
        tokio::select! {
            _ = wake.notified() => {
                if !Config::load().matrix.is_some_and(|m| m.enabled) {
                    break;
                }
            }
            _ = tick.tick() => {
                if !Config::load().matrix.is_some_and(|m| m.enabled) {
                    break;
                }
            }
            incoming = msg_rx.recv() => {
                let Some((room_id, sender, text, is_group)) = incoming else { break };
                let cfg = Config::load();
                let Some(cur) = cfg.matrix else { continue };
                let localpart = cur.user_id.trim_start_matches('@').split(':').next().unwrap_or("");
                let mentioned = text.contains(&cur.user_id) || (!localpart.is_empty() && text.to_lowercase().contains(&format!("@{localpart}")));
                let decision = check_inbound(
                    "matrix",
                    &cur.policy,
                    is_group,
                    false,
                    mentioned,
                    &sender,
                    &sender,
                    if is_group { Some(room_id.as_str()) } else { None },
                    &text,
                    false,
                );
                match decision {
                    InboundDecision::Allow { stripped_text } => {
                        record_log("matrix", "in", &sender, &sender, &stripped_text, true);
                        let outs = bridge.handle_message(sessions, &room_id, &stripped_text, &cur.policy, None).await;
                        dispatch_matrix_outs(&http, &cur.homeserver, token, outs).await;
                    }
                    InboundDecision::PairRequired { code, .. } => {
                        record_log("matrix", "blocked", &sender, &sender, &format!("Pairing required ({code})"), false);
                        let _ = send_room(&http, &cur.homeserver, token, &room_id, &format!("Approval required before chatting with LS Code.\nPairing code: {code}\nApprove in LS Code → Channels → Matrix.")).await;
                    }
                    InboundDecision::Drop(_) => {}
                }
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_matrix_outs(&http, &mcfg.homeserver, token, outs).await;
            }
        }
    }
    poller.abort();
}

async fn dispatch_matrix_outs(http: &reqwest::Client, hs: &str, token: &str, outs: Vec<OutMsg>) {
    for msg in outs {
        let peer = match &msg {
            OutMsg::Text { peer, .. }
            | OutMsg::Permission { peer, .. }
            | OutMsg::Question { peer, .. }
            | OutMsg::GoalReview { peer, .. }
            | OutMsg::Typing { peer, .. } => peer.clone(),
        };
        if let Some(body) = format_text_prompt(&msg) {
            let ok = send_room(http, hs, token, &peer, &body).await.is_ok();
            record_log("matrix", "out", &peer, &peer, &body, ok);
        }
    }
}
