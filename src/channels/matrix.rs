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

use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, MatrixConfig, check_inbound,
    delete_secret, ids_match, load_secret, record_log, save_secret, set_runtime, strip_mention_ci,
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
        let room_id = if target.trim().starts_with('@') {
            let create = http
                .post(format!("{}/_matrix/client/v3/createRoom", mcfg.homeserver))
                .bearer_auth(&token)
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
                .ok_or_else(|| "Matrix createRoom response missing room_id.".to_string())?
                .to_string()
        } else {
            target.trim().to_string()
        };
        send_room(&http, &mcfg.homeserver, &token, &room_id, text).await
    }
    .await;
    record_log("matrix", "out", target, target, text, res.is_ok());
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

async fn serve_sync(sessions: &Sessions, mcfg: &MatrixConfig, token: &str, wake: &Arc<tokio::sync::Notify>) {
    let Ok(http) = client(45) else { return };
    let mut bridge = PeerBridge::new();

    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<(String, String, String, bool)>();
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
                if beats % 10 == 0 {
                    bridge.prune_idle(sessions);
                }
            }
            incoming = msg_rx.recv() => {
                let Some((room_id, sender, text, is_group)) = incoming else { break };
                let cfg = Config::load();
                let Some(cur) = cfg.matrix else { continue };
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
                        record_log("matrix", "in", &sender, &sender, &stripped_text, true);
                        let outs = bridge.handle_message(sessions, &room_id, &stripped_text, &cur.policy, None, false).await;
                        dispatch_matrix_outs(&http, &cur.homeserver, token, outs).await;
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
