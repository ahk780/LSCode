//! Slack Bot two-way channel via Slack Socket Mode WebSocket (`xapp-` App-Level Token)
//! + Slack Web API (`xoxb-` Bot Token) with Block Kit interactive approval buttons & threads.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::session_bridge::{OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, SlackConfig, check_inbound,
    delete_secret, load_secret, record_log, save_secret, set_runtime,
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
    set_runtime("slack", ChannelRuntime::off());
    Ok(had)
}

/// Sends a message to a Slack channel ID (`C...`, `D...`, `G...`) or user ID (`U...` -> opens DM).
pub async fn send_to(target: &str, text: &str) -> Result<(), String> {
    let bot_token = tokio::task::spawn_blocking(|| load_secret("slack:bot"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Slack bot is not connected.".to_string())?;
    let http = client()?;
    let mut channel = target.trim().to_string();
    let mut thread_ts: Option<String> = None;
    if let Some((ch, ts)) = channel.split_once('|') {
        thread_ts = Some(ts.to_string());
        channel = ch.to_string();
    }
    if channel.starts_with('U') || channel.starts_with('W') {
        let open = api_call(&http, &bot_token, "conversations.open", json!({ "users": channel })).await?;
        if let Some(cid) = open.pointer("/channel/id").and_then(Value::as_str) {
            channel = cid.to_string();
        }
    }
    for part in chunks(text, SLACK_CHUNK) {
        let mut body = json!({ "channel": channel, "text": part });
        if let Some(ts) = &thread_ts {
            body["thread_ts"] = json!(ts);
        }
        api_call(&http, &bot_token, "chat.postMessage", body).await?;
    }
    record_log("slack", "out", target, target, text, true);
    Ok(())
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
    let Ok(open) = api_call(&http, app_token, "apps.connections.open", json!({})).await else {
        set_runtime("slack", ChannelRuntime::error("Could not open Slack Socket Mode connection."));
        return;
    };
    let Some(ws_url) = open.get("url").and_then(Value::as_str) else { return };
    let Ok((ws, _)) = tokio_tungstenite::connect_async(ws_url).await else {
        set_runtime("slack", ChannelRuntime::error("Could not connect to Slack WebSocket."));
        return;
    };
    let (mut write, mut read) = ws.split();
    let mut bridge = PeerBridge::new();
    let mut tick = tokio::time::interval(Duration::from_secs(8));

    set_runtime("slack", ChannelRuntime {
        state: "connected".to_string(),
        detail: format!("Connected to {} via Socket Mode", scfg.team_name),
        linked_as: Some(format!("{} ({})", scfg.bot_name, scfg.team_name)),
        ..Default::default()
    });

    loop {
        tokio::select! {
            _ = wake.notified() => {
                if !Config::load().slack.is_some_and(|s| s.enabled) {
                    break;
                }
            }
            _ = tick.tick() => {
                if !Config::load().slack.is_some_and(|s| s.enabled) {
                    break;
                }
            }
            frame = read.next() => {
                let Some(Ok(msg)) = frame else { break };
                match msg {
                    WsMsg::Ping(p) => {
                        let _ = write.send(WsMsg::Pong(p)).await;
                        continue;
                    }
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
                                let thread_ts = payload.pointer("/message/thread_ts")
                                    .or_else(|| payload.pointer("/message/ts"))
                                    .and_then(Value::as_str);
                                let action_val = payload.pointer("/actions/0/value").and_then(Value::as_str).unwrap_or("");
                                let peer = match thread_ts {
                                    Some(ts) if scfg.thread_replies && !channel.starts_with('D') => format!("{channel}|{ts}"),
                                    _ => channel.to_string(),
                                };
                                let cfg = Config::load();
                                let allowed = cfg.slack.as_ref().is_some_and(|c| {
                                    c.policy.dm_policy == DmPolicy::Open || c.policy.allowed_senders.iter().any(|s| s.id == uid)
                                });
                                let note = if allowed {
                                    let r = bridge.handle_button(sessions, &peer, action_val);
                                    if r == "Unknown action" { bridge.handle_button(sessions, channel, action_val) } else { r }
                                } else {
                                    "Not allowed"
                                };
                                if let Some(resp_url) = payload.get("response_url").and_then(Value::as_str) {
                                    let _ = http.post(resp_url).json(&json!({ "replace_original": false, "text": format!("_{note}_") })).send().await;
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
                        if ev.get("bot_id").is_some() || ev.get("subtype").is_some() {
                            continue;
                        }
                        let user_id = ev.get("user").and_then(Value::as_str).unwrap_or("").to_string();
                        if user_id.is_empty() || user_id == scfg.bot_user_id {
                            continue;
                        }
                        let channel = ev.get("channel").and_then(Value::as_str).unwrap_or("").to_string();
                        let text = ev.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        if text.is_empty() || channel.is_empty() {
                            continue;
                        }
                        let is_dm = ev.get("channel_type").and_then(Value::as_str) == Some("im") || channel.starts_with('D');
                        let is_group = !is_dm;
                        let mentioned = ev_type == "app_mention" || text.contains(&format!("<@{}>", scfg.bot_user_id));
                        // Avoid double-handling when Slack sends both `message` and `app_mention` in channels.
                        if is_group && ev_type == "message" && mentioned {
                            continue;
                        }
                        let thread_ts = ev.get("thread_ts").or_else(|| ev.get("ts")).and_then(Value::as_str);
                        let cfg = Config::load();
                        let Some(cur) = cfg.slack else { continue };
                        let peer = if is_group && cur.thread_replies {
                            thread_ts.map(|ts| format!("{channel}|{ts}")).unwrap_or_else(|| channel.clone())
                        } else {
                            channel.clone()
                        };
                        let decision = check_inbound(
                            "slack",
                            &cur.policy,
                            is_group,
                            false,
                            mentioned,
                            &user_id,
                            &user_id,
                            if is_group { Some(channel.as_str()) } else { None },
                            &text,
                            false,
                        );
                        match decision {
                            InboundDecision::Allow { stripped_text } => {
                                let clean = stripped_text.replace(&format!("<@{}>", cur.bot_user_id), "").trim().to_string();
                                record_log("slack", "in", &user_id, &user_id, &clean, true);
                                let outs = bridge.handle_message(sessions, &peer, &clean, &cur.policy, None).await;
                                dispatch_slack_outs(&http, bot_token, outs).await;
                            }
                            InboundDecision::PairRequired { code, .. } => {
                                record_log("slack", "blocked", &user_id, &user_id, &format!("Pairing required ({code})"), false);
                                let _ = post_slack(&http, bot_token, &peer, &format!("Approval required before chatting with LS Code.\nPairing code: `{code}`\nApprove in LS Code → Channels → Slack."), None).await;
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
                dispatch_slack_outs(&http, bot_token, outs).await;
            }
        }
    }
}

async fn post_slack(http: &reqwest::Client, bot_token: &str, peer: &str, text: &str, blocks: Option<Value>) -> bool {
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
    api_call(http, bot_token, "chat.postMessage", body).await.is_ok()
}

async fn dispatch_slack_outs(http: &reqwest::Client, bot_token: &str, outs: Vec<OutMsg>) {
    for msg in outs {
        match msg {
            OutMsg::Typing { .. } => {}
            OutMsg::Text { peer, text } => {
                for part in chunks(&text, SLACK_CHUNK) {
                    let ok = post_slack(http, bot_token, &peer, &part, None).await;
                    record_log("slack", "out", &peer, &peer, &part, ok);
                }
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                let det = if detail.is_empty() { String::new() } else { format!("\n```{}\n```", crate::tools::clip(&detail, 1400)) };
                let mut elems = vec![json!({ "type": "button", "style": "primary", "text": { "type": "plain_text", "text": "Yes" }, "value": format!("{session_id}:{perm_id}:once") })];
                if allow_always {
                    elems.push(json!({ "type": "button", "text": { "type": "plain_text", "text": "Yes, always" }, "value": format!("{session_id}:{perm_id}:always") }));
                }
                elems.push(json!({ "type": "button", "style": "danger", "text": { "type": "plain_text", "text": "No" }, "value": format!("{session_id}:{perm_id}:deny") }));
                let blocks = json!([
                    { "type": "section", "text": { "type": "mrkdwn", "text": format!("*{title}*\n{summary}{det}") } },
                    { "type": "actions", "elements": elems }
                ]);
                let _ = post_slack(http, bot_token, &peer, &format!("{title}: {summary}"), Some(blocks)).await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
                let elems: Vec<Value> = options
                    .iter()
                    .take(5)
                    .enumerate()
                    .map(|(i, o)| json!({ "type": "button", "text": { "type": "plain_text", "text": crate::tools::clip(o, 70) }, "value": format!("q:{session_id}:{qid}:{i}") }))
                    .collect();
                let blocks = json!([
                    { "type": "section", "text": { "type": "mrkdwn", "text": format!("{question}\n_(Pick a button or reply with your own answer.)_") } },
                    { "type": "actions", "elements": elems }
                ]);
                let _ = post_slack(http, bot_token, &peer, &question, Some(blocks)).await;
            }
            OutMsg::GoalReview { peer, session_id, perm_id, criteria } => {
                let list: String = criteria.iter().map(|c| format!("• {c}\n")).collect();
                let blocks = json!([
                    { "type": "section", "text": { "type": "mrkdwn", "text": format!("*Goal Criteria*\n{list}") } },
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
