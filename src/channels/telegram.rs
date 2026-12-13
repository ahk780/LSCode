//! Telegram Bot two-way channel (supports multi-sender allowlists, pairing codes, groups,
//! inline keyboard buttons for permissions/questions, and outbound AI messages).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::session_bridge::{HELP, OutMsg, PeerBridge, chunks};
use super::{
    ChannelPolicy, ChannelRuntime, Config, DmPolicy, InboundDecision, PAIR_SECS, Telegram,
    check_inbound, delete_secret, load_secret, now, record_log, save_secret, set_runtime,
    strip_mention_ci, update_runtime,
};
use crate::daemon::Sessions;
use crate::settings::Settings;

const TG_CHUNK: usize = 3900;

pub struct Tg {
    http: reqwest::Client,
    base: String,
}

impl Tg {
    pub fn new(token: &str) -> Result<Tg, String> {
        let api = std::env::var("LSCODE_TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".to_string());
        let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 20, None, Some(60))
            .map_err(|e| e.to_string())?;
        Ok(Tg { http, base: format!("{}/bot{token}", api.trim_end_matches('/')) })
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
            self.call("sendMessage", json!({ "chat_id": chat, "text": part, "disable_web_page_preview": true }))
                .await?;
        }
        Ok(())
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

async fn serve_bot(sessions: &Sessions, tg: Arc<Tg>, token: &str, bot_name: &str, wake: &Arc<tokio::sync::Notify>) {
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

    let mut bridge = PeerBridge::new();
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
                on_update(sessions, &tg, &mut bridge, bot_name, u).await;
            }
            ev = bridge.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let outs = bridge.handle_event(&peer, &sid, event);
                dispatch_tg_outs(&tg, outs).await;
            }
        }
    }
    poller.abort();
}

async fn on_update(sessions: &Sessions, tg: &Tg, bridge: &mut PeerBridge, bot_name: &str, u: Value) {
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
    let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let peer = chat_id.to_string();
    let sender_s = sender_id.to_string();

    if text.is_empty() {
        return;
    }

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
            record_log("telegram", "in", &sender_s, &sender_name, &stripped_text, true);
            let outs = bridge
                .handle_message(sessions, &peer, &stripped_text, &t.policy, Some(&t.folder), is_primary)
                .await;
            dispatch_tg_outs(tg, outs).await;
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

async fn dispatch_tg_outs(tg: &Tg, outs: Vec<OutMsg>) {
    for msg in outs {
        match msg {
            OutMsg::Typing { peer, on } if on => {
                let _ = tg.call("sendChatAction", json!({ "chat_id": peer, "action": "typing" })).await;
            }
            OutMsg::Typing { .. } => {}
            OutMsg::Text { peer, text } => {
                let ok = tg.say_str(&peer, &text).await.is_ok();
                record_log("telegram", "out", &peer, &peer, &text, ok);
            }
            OutMsg::Permission { peer, session_id, perm_id, title, summary, detail, allow_always } => {
                let det = if detail.is_empty() { String::new() } else { format!("\n\n{detail}") };
                let mut buttons = vec![("Yes", format!("{session_id}:{perm_id}:once"))];
                if allow_always {
                    buttons.push(("Yes, don't ask again", format!("{session_id}:{perm_id}:always")));
                }
                buttons.push(("No", format!("{session_id}:{perm_id}:deny")));
                tg.ask(&peer, &format!("{title}\n{summary}{det}"), buttons).await;
            }
            OutMsg::Question { peer, session_id, qid, question, options } => {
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
