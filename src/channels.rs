//! Channels: reaching LS Code from a chat app, with the user's own bot and keys.
//!
//! Everything here runs on the user's computer, inside the background service. LessStrict is not
//! involved: the bot token and webhook addresses are the user's, kept in the system keychain.
//!
//! - **Telegram** is two-way. The user makes a bot with @BotFather, gives its token to `/channel
//!   telegram`, and pairs one chat with a code. Messages from that chat become tasks; answers come
//!   back; questions ("Run this command?") arrive with buttons. No other chat is listened to.
//! - **Notifications** are one-way: when a longer task ends, a short message is posted to a Slack or
//!   Discord incoming webhook, or as JSON to any address.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::{Session, Sessions, info};
use crate::settings::{Settings, home_dir};

const KEYRING_SERVICE: &str = "lscode";
/// A pairing code is good for this long.
const PAIR_SECS: u64 = 10 * 60;
/// Tasks shorter than this do not send a notification, unless they failed.
const NOTIFY_MIN_SECS: u64 = 30;
/// Telegram refuses messages longer than 4096 characters.
const TG_CHUNK: usize = 3900;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub telegram: Option<Telegram>,
    #[serde(default)]
    pub notify: Vec<Notify>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Telegram {
    /// The bot's username, for showing.
    pub bot: String,
    /// The one chat that may give tasks. None until it is paired.
    #[serde(default)]
    pub chat_id: Option<i64>,
    #[serde(default)]
    pub chat_name: Option<String>,
    /// Where tasks from the chat run.
    pub folder: String,
    #[serde(default)]
    pub pair_code: Option<String>,
    #[serde(default)]
    pub pair_expires: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyKind {
    Slack,
    Discord,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notify {
    pub name: String,
    pub kind: NotifyKind,
}

impl Config {
    fn path() -> PathBuf {
        home_dir().join("channels.json")
    }

    pub fn load() -> Config {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self) -> Result<(), String> {
        let _ = std::fs::create_dir_all(home_dir());
        std::fs::write(Self::path(), serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("could not save the channel settings: {e}"))
    }

    /// True when something here needs the background service to keep running.
    pub fn listening(&self) -> bool {
        self.telegram.is_some()
    }
}

/// Secrets are stored per LS Code home, so a second home (used for testing) never shares a bot.
fn secret_entry(name: &str) -> Option<keyring::Entry> {
    let home = std::env::var("LSCODE_HOME").map(|h| format!("@{h}")).unwrap_or_default();
    keyring::Entry::new(KEYRING_SERVICE, &format!("channel:{name}{home}")).ok()
}

fn load_secret(name: &str) -> Option<String> {
    secret_entry(name)?.get_password().ok().filter(|s| !s.is_empty())
}

fn save_secret(name: &str, value: &str) -> Result<(), String> {
    secret_entry(name).ok_or("the system keychain is not available")?.set_password(value).map_err(|e| format!("could not save to the system keychain: {e}"))
}

fn delete_secret(name: &str) {
    if let Some(e) = secret_entry(name) {
        let _ = e.delete_credential();
    }
}

fn now() -> u64 {
    crate::history::now()
}

// ---------- Telegram ----------

struct Tg {
    http: reqwest::Client,
    base: String,
}

impl Tg {
    fn new(token: &str) -> Result<Tg, String> {
        let api = std::env::var("LSCODE_TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".to_string());
        let http = crate::settings::http_client().connect_timeout(Duration::from_secs(20)).timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
        Ok(Tg { http, base: format!("{}/bot{token}", api.trim_end_matches('/')) })
    }

    async fn call(&self, method: &str, body: Value) -> Result<Value, String> {
        let res = self.http.post(format!("{}/{method}", self.base)).json(&body).send().await.map_err(|_| "could not reach Telegram".to_string())?;
        let v: Value = res.json().await.map_err(|_| "Telegram sent an answer that could not be read".to_string())?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(v.get("description").and_then(Value::as_str).unwrap_or("Telegram refused the request").to_string())
        }
    }

    async fn say(&self, chat: i64, text: &str) {
        for part in chunks(text, TG_CHUNK) {
            let _ = self.call("sendMessage", json!({ "chat_id": chat, "text": part, "disable_web_page_preview": true })).await;
        }
    }

    async fn ask(&self, chat: i64, text: &str, buttons: Vec<(&str, String)>) {
        let row: Vec<Value> = buttons.into_iter().map(|(label, data)| json!({ "text": label, "callback_data": data })).collect();
        let text: String = text.chars().take(TG_CHUNK).collect();
        let _ = self.call("sendMessage", json!({ "chat_id": chat, "text": text, "reply_markup": { "inline_keyboard": [row] } })).await;
    }
}

/// Splits long text into pieces, at line ends where it can.
fn chunks(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.split_inclusive('\n') {
        if cur.chars().count() + line.chars().count() > max && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if line.chars().count() > max {
            let chars: Vec<char> = line.chars().collect();
            for piece in chars.chunks(max) {
                out.push(piece.iter().collect());
            }
        } else {
            cur.push_str(line);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// `/channel telegram <token>`: checks the token, saves it, and returns (bot username, pairing code).
pub async fn telegram_connect(token: &str, folder: &Path) -> Result<(String, String), String> {
    let token = token.trim();
    if !token.contains(':') || token.len() < 20 {
        return Err("That does not look like a bot token. @BotFather gives one like 123456789:AAE... when you create a bot with /newbot.".to_string());
    }
    let me = Tg::new(token)?.call("getMe", json!({})).await.map_err(|e| format!("Telegram did not accept that token ({e})."))?;
    let bot = me.get("username").and_then(Value::as_str).unwrap_or("your_bot").to_string();
    save_secret("telegram", token)?;
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    let mut cfg = Config::load();
    cfg.telegram = Some(Telegram { bot: bot.clone(), chat_id: None, chat_name: None, folder: folder.display().to_string(), pair_code: Some(code.clone()), pair_expires: now() + PAIR_SECS });
    cfg.save()?;
    Ok((bot, code))
}

pub fn telegram_off() -> Result<bool, String> {
    let mut cfg = Config::load();
    let had = cfg.telegram.take().is_some();
    delete_secret("telegram");
    cfg.save()?;
    Ok(had)
}

/// What the chat is looking at.
struct Chat {
    id: i64,
    /// The session messages go to.
    session: Option<Arc<Session>>,
    forwarder: Option<tokio::task::JoinHandle<()>>,
    busy: bool,
    /// The model's words since the last step; what is left at the end is the answer.
    answer: String,
    /// A question from the AI that is waiting: its number and the answers offered.
    question: Option<(u64, Vec<String>)>,
    last_typing: Instant,
}

fn watch(session: &Arc<Session>, tx: mpsc::UnboundedSender<(String, Event)>) -> tokio::task::JoinHandle<()> {
    let (sub_tx, mut sub_rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
    session.shared.lock().unwrap().subs.push(sub_tx);
    let id = session.id.clone();
    tokio::spawn(async move {
        while let Some((_, ev)) = sub_rx.recv().await {
            if tx.send((id.clone(), (*ev).clone())).is_err() {
                break;
            }
        }
    })
}

const HELP: &str = "Send a message and it becomes a task on your computer. The answer comes back here, and questions arrive with buttons.\n\n/new  start a fresh conversation\n/goal <text>  work until a judge confirms it is done\n/sessions  list what is running\n/use <number>  switch to one of them\n/stop  stop the current task\n/status  what is happening now";

/// Runs for the life of the background service.
pub async fn run_telegram(sessions: Sessions) {
    let mut last_stamp: Option<(std::time::SystemTime, u64)> = None;
    let mut known_none = false;
    loop {
        let stamp = std::fs::metadata(Config::path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if known_none && stamp == last_stamp {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        last_stamp = stamp;
        let cfg = Config::load();
        // Short-circuit before hitting the OS keychain when Telegram is not configured.
        let Some(tcfg) = cfg.telegram else {
            known_none = true;
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        known_none = false;
        let token = tokio::task::spawn_blocking(|| load_secret("telegram")).await.ok().flatten();
        let Some(token) = token else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        let Ok(tg) = Tg::new(&token) else {
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        };
        serve_bot(&sessions, Arc::new(tg), &token, tcfg).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Serves one bot until its token changes or is removed.
async fn serve_bot(sessions: &Sessions, tg: Arc<Tg>, token: &str, tcfg: Telegram) {
    // Updates are fetched by their own task, so a long wait for the next message never holds up answers.
    let (up_tx, mut up_rx) = mpsc::unbounded_channel::<Value>();
    let poller = {
        let tg = tg.clone();
        tokio::spawn(async move {
            let mut offset = 0i64;
            let mut wait = 2u64;
            loop {
                match tg.call("getUpdates", json!({ "offset": offset, "timeout": 25, "allowed_updates": ["message", "callback_query"] })).await {
                    Ok(Value::Array(list)) => {
                        wait = 2;
                        for u in list {
                            offset = offset.max(u.get("update_id").and_then(Value::as_i64).unwrap_or(0) + 1);
                            if up_tx.send(u).is_err() {
                                return;
                            }
                        }
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(60);
                    }
                }
            }
        })
    };
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<(String, Event)>();
    let mut chat = Chat { id: tcfg.chat_id.unwrap_or(0), session: None, forwarder: None, busy: false, answer: String::new(), question: None, last_typing: Instant::now() };
    let mut mine: VecDeque<String> = VecDeque::new();
    let mut tick = tokio::time::interval(Duration::from_secs(4));
    let mut last_cfg_stamp = std::fs::metadata(Config::path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut beats = 0u32;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                beats = beats.wrapping_add(1);
                let stamp = std::fs::metadata(Config::path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
                let cfg_changed = stamp != last_cfg_stamp;
                if cfg_changed {
                    last_cfg_stamp = stamp;
                }
                // Re-check config/keychain only when channels.json changed or every ~32s (off-thread).
                if cfg_changed || beats % 8 == 0 {
                    let expected = token.to_string();
                    let changed = tokio::task::spawn_blocking(move || {
                        Config::load().telegram.is_none() || load_secret("telegram").as_deref() != Some(expected.as_str())
                    })
                    .await
                    .unwrap_or(false);
                    if changed {
                        break;
                    }
                }
                if chat.busy && chat.id != 0 && chat.last_typing.elapsed() > Duration::from_secs(4) {
                    chat.last_typing = Instant::now();
                    let _ = tg.call("sendChatAction", json!({ "chat_id": chat.id, "action": "typing" })).await;
                }
            }
            update = up_rx.recv() => {
                let Some(u) = update else { break };
                on_update(sessions, &tg, &mut chat, &ev_tx, &mut mine, u).await;
            }
            ev = ev_rx.recv() => {
                let Some((sid, ev)) = ev else { break };
                if chat.session.as_ref().map(|s| s.id == sid).unwrap_or(false) && chat.id != 0 {
                    on_event(&tg, &mut chat, &mut mine, &sid, ev).await;
                }
            }
        }
    }
    poller.abort();
    if let Some(f) = chat.forwarder.take() {
        f.abort();
    }
}

fn switch_to(chat: &mut Chat, session: Arc<Session>, ev_tx: &mpsc::UnboundedSender<(String, Event)>) {
    if let Some(f) = chat.forwarder.take() {
        f.abort();
    }
    chat.forwarder = Some(watch(&session, ev_tx.clone()));
    chat.busy = session.shared.lock().unwrap().busy;
    chat.answer.clear();
    chat.session = Some(session);
}

async fn on_update(sessions: &Sessions, tg: &Tg, chat: &mut Chat, ev_tx: &mpsc::UnboundedSender<(String, Event)>, mine: &mut VecDeque<String>, u: Value) {
    // A button under one of our questions.
    if let Some(cb) = u.get("callback_query") {
        let from_chat = cb.pointer("/message/chat/id").and_then(Value::as_i64).unwrap_or(0);
        let cb_id = cb.get("id").and_then(Value::as_str).unwrap_or("");
        let data = cb.get("data").and_then(Value::as_str).unwrap_or("");
        let mut note = "Done";
        if chat.id == 0 || from_chat != chat.id {
            note = "Not allowed";
        } else if let ["q", sid, id, index] = data.split(':').collect::<Vec<_>>()[..] {
            // A button under a question the AI asked.
            let session = sessions.lock().unwrap().get(sid).cloned();
            let chosen = chat.question.as_ref().filter(|(qid, _)| id.parse::<u64>().ok() == Some(*qid)).and_then(|(_, opts)| opts.get(index.parse::<usize>().unwrap_or(usize::MAX)).cloned());
            match (session, chosen, id.parse::<u64>()) {
                (Some(s), Some(text), Ok(id)) => {
                    s.shared.lock().unwrap().pending = None;
                    s.handle.send(Command::Answer { id, text });
                    chat.question = None;
                    note = "Answered";
                }
                _ => note = "Already answered",
            }
            if let Some(mid) = cb.pointer("/message/message_id").and_then(Value::as_i64) {
                let _ = tg.call("editMessageReplyMarkup", json!({ "chat_id": from_chat, "message_id": mid, "reply_markup": { "inline_keyboard": [] } })).await;
            }
        } else if let [sid, id, what] = data.split(':').collect::<Vec<_>>()[..] {
            let decision = match what {
                "always" => Decision::Always,
                "once" => Decision::Once,
                _ => Decision::Deny,
            };
            let session = sessions.lock().unwrap().get(sid).cloned();
            match (session, id.parse::<u64>()) {
                (Some(s), Ok(id)) => {
                    let still_open = {
                        let mut sh = s.shared.lock().unwrap();
                        let open = sh.pending == Some(id);
                        if open {
                            sh.pending = None;
                            sh.last_active = Instant::now();
                        }
                        open
                    };
                    if still_open {
                        s.handle.send(Command::Permission { id, decision });
                        note = match decision {
                            Decision::Deny => "Refused",
                            _ => "Allowed",
                        };
                    } else {
                        note = "Already answered";
                    }
                }
                _ => note = "That session has ended",
            }
            // The buttons go away once used, so an old question cannot be pressed twice.
            if let Some(mid) = cb.pointer("/message/message_id").and_then(Value::as_i64) {
                let _ = tg.call("editMessageReplyMarkup", json!({ "chat_id": from_chat, "message_id": mid, "reply_markup": { "inline_keyboard": [] } })).await;
            }
        }
        let _ = tg.call("answerCallbackQuery", json!({ "callback_query_id": cb_id, "text": note })).await;
        return;
    }

    let Some(msg) = u.get("message") else { return };
    let from = msg.pointer("/chat/id").and_then(Value::as_i64).unwrap_or(0);
    let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if from == 0 {
        return;
    }
    // Only private chats: in a group, everyone in it could give this computer tasks.
    let private = msg.pointer("/chat/type").and_then(Value::as_str) == Some("private");

    if chat.id == 0 || from != chat.id {
        let mut cfg = Config::load();
        let Some(t) = cfg.telegram.as_mut() else { return };
        let code = text.strip_prefix("/pair").unwrap_or(&text).trim();
        let waiting = t.chat_id.is_none() && t.pair_code.is_some() && now() < t.pair_expires;
        if waiting && private && !code.is_empty() && Some(code) == t.pair_code.as_deref() {
            t.chat_id = Some(from);
            t.chat_name = msg.pointer("/chat/first_name").and_then(Value::as_str).map(str::to_string);
            t.pair_code = None;
            let folder = t.folder.clone();
            let _ = cfg.save();
            chat.id = from;
            tg.say(from, &format!("Paired with LS Code on your computer. Tasks you send here run in {folder}.\n\n{HELP}")).await;
        } else if chat.id == 0 {
            tg.say(from, "This bot is not paired yet. In LS Code on your computer, run /channel telegram to get a pairing code, then send it here in a private chat.").await;
        } else {
            tg.say(from, "This bot is private.").await;
        }
        return;
    }
    if text.is_empty() {
        return tg.say(from, "Only text messages are understood for now.").await;
    }

    let (cmd, rest) = match text.strip_prefix('/') {
        Some(c) => {
            let (name, rest) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
            (name.split('@').next().unwrap_or("").to_lowercase(), rest.trim().to_string())
        }
        None => (String::new(), text.clone()),
    };
    match cmd.as_str() {
        "start" | "help" => return tg.say(from, HELP).await,
        "sessions" | "use" => {
            let mut all: Vec<Arc<Session>> = sessions.lock().unwrap().values().filter(|s| !s.robot).cloned().collect();
            all.sort_by_key(|s| info(s).idle_secs);
            if cmd == "use" {
                return match rest.parse::<usize>().ok().and_then(|n| all.get(n.wrapping_sub(1)).cloned()) {
                    Some(s) => {
                        let i = info(&s);
                        switch_to(chat, s, ev_tx);
                        tg.say(from, &format!("Now talking to: {}\n{}", if i.title.is_empty() { "(new session)" } else { &i.title }, i.cwd)).await
                    }
                    None => tg.say(from, "Send /sessions to see the numbers, then /use <number>.").await,
                };
            }
            if all.is_empty() {
                return tg.say(from, "Nothing is running. Send a message to start.").await;
            }
            let current = chat.session.as_ref().map(|s| s.id.clone());
            let mut s = String::new();
            for (n, sess) in all.iter().enumerate() {
                let i = info(sess);
                let state = if i.waiting { "waiting for you" } else if i.busy { "working" } else { "idle" };
                s.push_str(&format!("{}. {}{}\n   {} · {state}\n", n + 1, if i.title.is_empty() { "(new session)" } else { &i.title }, if current.as_deref() == Some(i.id.as_str()) { "  (this chat)" } else { "" }, i.cwd));
            }
            return tg.say(from, &s).await;
        }
        "stop" => {
            return match &chat.session {
                Some(s) if s.shared.lock().unwrap().busy => {
                    s.handle.cancel();
                }
                _ => tg.say(from, "Nothing is running.").await,
            };
        }
        "status" => {
            let line = match &chat.session {
                None => "No conversation yet. Send a message to start.".to_string(),
                Some(s) => {
                    let i = info(s);
                    format!("{}\n{} · {}", if i.title.is_empty() { "(new session)" } else { &i.title }, i.cwd, if i.waiting { "waiting for your answer" } else if i.busy { "working" } else { "idle" })
                }
            };
            return tg.say(from, &line).await;
        }
        "new" => {
            if let Some(f) = chat.forwarder.take() {
                f.abort();
            }
            chat.session = None;
            chat.busy = false;
            if rest.is_empty() {
                return tg.say(from, "Fresh conversation. Send the first message.").await;
            }
        }
        "goal" if rest.is_empty() => return tg.say(from, "Say what to achieve: /goal <text>\n/stop pauses a goal that is running, and /goal resume carries on with it.").await,
        "" | "goal" => {}
        _ => return tg.say(from, &format!("I do not know /{cmd}.\n\n{HELP}")).await,
    }

    // A plain message while the AI is waiting on a question is the answer to it.
    if let (Some((qid, _)), Some(session), true) = (chat.question.clone(), chat.session.clone(), cmd.is_empty()) {
        chat.question = None;
        session.shared.lock().unwrap().pending = None;
        session.handle.send(Command::Answer { id: qid, text: rest });
        return;
    }
    if chat.busy {
        return tg.say(from, "Still working on the last message. Send /stop to stop it, or wait for the answer.").await;
    }
    // A session that has ended (idle for a day, or the service restarted) is replaced by a new one.
    let gone = chat.session.as_ref().map(|s| s.shared.lock().unwrap().ended || !sessions.lock().unwrap().contains_key(&s.id)).unwrap_or(true);
    if gone {
        let folder = Config::load().telegram.map(|t| PathBuf::from(t.folder)).unwrap_or_else(home_dir);
        if !folder.is_dir() {
            return tg.say(from, &format!("The folder {} is not there any more. Run /channel telegram again in LS Code from the folder you want to work in.", folder.display())).await;
        }
        match crate::daemon::new_session(sessions, folder, Settings::for_new_session()).await {
            Ok(s) => switch_to(chat, s, ev_tx),
            Err(e) => return tg.say(from, &format!("Could not start a session: {e}")).await,
        }
    }
    let Some(session) = chat.session.clone() else { return };
    session.shared.lock().unwrap().last_active = Instant::now();
    chat.busy = true;
    chat.answer.clear();
    chat.last_typing = Instant::now();
    let _ = tg.call("sendChatAction", json!({ "chat_id": from, "action": "typing" })).await;
    if cmd == "goal" && matches!(rest.to_lowercase().as_str(), "resume" | "continue") {
        mine.push_back("/goal resume".to_string());
        session.handle.send(Command::GoalResume);
    } else if cmd == "goal" {
        mine.push_back(format!("/goal {rest}"));
        session.handle.send(Command::Goal(rest));
    } else {
        mine.push_back(rest.clone());
        session.handle.send(Command::Submit(rest));
    }
}

async fn on_event(tg: &Tg, chat: &mut Chat, mine: &mut VecDeque<String>, sid: &str, ev: Event) {
    let to = chat.id;
    match ev {
        Event::TurnStarted => {
            chat.busy = true;
            chat.answer.clear();
        }
        // A task typed at the computer or the dashboard, not here.
        Event::UserMessage(t) => {
            if mine.front() == Some(&t) {
                mine.pop_front();
            } else {
                tg.say(to, &format!("(from your computer) {}", crate::tools::clip(&t, 300))).await;
            }
        }
        Event::Text(t) => chat.answer.push_str(&t),
        // Words before a step are narration; only what follows the last step is the answer.
        Event::ToolStarted { .. } => chat.answer.clear(),
        Event::PermissionNeeded { id, summary, detail, access, .. } => {
            let title = match access {
                crate::tools::Access::Shell => "Run this command?",
                crate::tools::Access::Server => "Run this command on your server?",
                crate::tools::Access::Mcp => "Use this tool?",
                crate::tools::Access::Publish => "Publish this folder to the web?",
                crate::tools::Access::Database => "Run this on your database?",
                _ => "Make this change?",
            };
            let detail = detail.map(|d| format!("\n\n{}", crate::tools::clip(&d, 1500))).unwrap_or_default();
            // A step the guard flagged is asked about every time, so "don't ask again" is not offered for it.
            let mut buttons = vec![("Yes", format!("{sid}:{id}:once"))];
            if !summary.contains("  ·  Careful: ") {
                buttons.push(("Yes, don't ask again", format!("{sid}:{id}:always")));
            }
            buttons.push(("No", format!("{sid}:{id}:deny")));
            tg.ask(to, &format!("{title}\n{summary}{detail}"), buttons).await;
        }
        Event::Question { id, question, options } => {
            let rows: Vec<Value> = options.iter().enumerate().map(|(i, o)| json!([{ "text": crate::tools::clip(o, 60), "callback_data": format!("q:{sid}:{id}:{i}") }])).collect();
            let text: String = format!("{question}\n\n(Pick one, or type your own answer.)").chars().take(TG_CHUNK).collect();
            let _ = tg.call("sendMessage", json!({ "chat_id": to, "text": text, "reply_markup": { "inline_keyboard": rows } })).await;
            chat.question = Some((id, options));
        }
        Event::GoalReview { id, criteria } => {
            let list: String = criteria.iter().map(|c| format!("- {c}\n")).collect();
            tg.ask(to, &format!("The goal counts as finished when a judge confirms all of this:\n{list}"), vec![("Start", format!("{sid}:{id}:once")), ("Cancel", format!("{sid}:{id}:deny"))]).await;
        }
        Event::Judge { approved, round, text, from_report } => {
            let head = if approved {
                format!("Judge, round {round}: approved.")
            } else if from_report {
                format!("Judge read the report before the check of round {round}: not finished yet.")
            } else {
                format!("Judge, round {round}: not finished yet.")
            };
            tg.say(to, &format!("{head}\n{}", crate::tools::clip(&text, 600))).await;
        }
        Event::Notice(t) if chat.busy => tg.say(to, &crate::tools::clip(&t, 800)).await,
        Event::Error(e) => tg.say(to, &format!("Problem: {}", crate::tools::clip(&e, 800))).await,
        Event::TurnFinished(end) => {
            chat.busy = false;
            chat.question = None;
            let answer = std::mem::take(&mut chat.answer);
            let answer = answer.trim();
            let text = match end {
                TurnEnd::Done if answer.is_empty() => "Done.".to_string(),
                TurnEnd::Done => answer.to_string(),
                TurnEnd::Cancelled => "Stopped.".to_string(),
                TurnEnd::BudgetReached => format!("{answer}\n\nStopped: the task reached its budget.").trim().to_string(),
                TurnEnd::Failed if answer.is_empty() => "The task did not finish.".to_string(),
                TurnEnd::Failed => answer.to_string(),
            };
            tg.say(to, &text).await;
        }
        _ => {}
    }
}

/// Sends a message to the paired Telegram chat, if there is one. Used for things that happen with
/// nobody at the screen, such as scheduled tasks.
pub async fn tell(text: &str) {
    let Some(t) = Config::load().telegram else { return };
    let Some(chat) = t.chat_id else { return };
    let Some(token) = tokio::task::spawn_blocking(|| load_secret("telegram")).await.ok().flatten() else { return };
    if let Ok(tg) = Tg::new(&token) {
        tg.say(chat, text).await;
    }
}

// ---------- notifications ----------

fn kind_of(url: &str) -> NotifyKind {
    if url.contains("hooks.slack.com") {
        NotifyKind::Slack
    } else if url.contains("discord.com/api/webhooks") || url.contains("discordapp.com/api/webhooks") {
        NotifyKind::Discord
    } else {
        NotifyKind::Json
    }
}

/// `/channel notify <name> <url>`. Returns what kind of address it was taken to be.
pub fn notify_add(name: &str, url: &str) -> Result<NotifyKind, String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.len() > 30 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Give the notification a short name of letters, digits, - or _, for example: /channel notify team https://hooks.slack.com/...".to_string());
    }
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("The address has to start with https://".to_string());
    }
    save_secret(&format!("notify:{name}"), url)?;
    let kind = kind_of(url);
    let mut cfg = Config::load();
    cfg.notify.retain(|n| n.name != name);
    cfg.notify.push(Notify { name, kind });
    cfg.save()?;
    Ok(kind)
}

pub fn notify_remove(name: &str) -> Result<bool, String> {
    let mut cfg = Config::load();
    let before = cfg.notify.len();
    cfg.notify.retain(|n| n.name != name);
    delete_secret(&format!("notify:{name}"));
    cfg.save()?;
    Ok(cfg.notify.len() != before)
}

fn payload(kind: NotifyKind, status: &str, folder: &str, summary: &str) -> Value {
    let head = match status {
        "done" => "LS Code finished a task",
        "failed" => "LS Code could not finish a task",
        "budget" => "LS Code stopped at its budget",
        "test" => "LS Code test message",
        _ => "LS Code stopped",
    };
    let text = format!("{head} in {folder}\n{}", crate::tools::clip(summary, 600));
    match kind {
        NotifyKind::Slack => json!({ "text": text }),
        NotifyKind::Discord => json!({ "content": text.chars().take(1900).collect::<String>() }),
        NotifyKind::Json => json!({ "source": "lscode", "status": status, "folder": folder, "summary": crate::tools::clip(summary, 2000) }),
    }
}

/// Posts to every notification address concurrently. Returns one line per address saying how it went.
pub async fn notify_all(status: &str, folder: &str, summary: &str) -> Vec<String> {
    let cfg = Config::load();
    if cfg.notify.is_empty() {
        return Vec::new();
    }
    let Ok(http) = crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(20)) else { return Vec::new() };
    let targets = tokio::task::spawn_blocking(move || {
        cfg.notify.into_iter().map(|n| {
            let url = load_secret(&format!("notify:{}", n.name));
            (n, url)
        }).collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    futures_util::future::join_all(targets.into_iter().map(|(n, url)| {
        let http = http.clone();
        async move {
            let Some(url) = url else {
                return format!("{}: its address is missing from the keychain", n.name);
            };
            match http.post(&url).json(&payload(n.kind, status, folder, summary)).send().await {
                Ok(r) if r.status().is_success() => format!("{}: sent", n.name),
                Ok(r) => format!("{}: the address answered {}", n.name, r.status().as_u16()),
                Err(_) => format!("{}: could not be reached", n.name),
            }
        }
    }))
    .await
}

/// Called when a task ends. Short tasks that went well stay quiet.
pub fn task_finished(cwd: &Path, status: &'static str, summary: String, took: Duration) {
    if (took.as_secs() < NOTIFY_MIN_SECS && status == "done") || status == "stopped" || Config::load().notify.is_empty() {
        return;
    }
    let folder = cwd.display().to_string();
    tokio::spawn(async move {
        notify_all(status, &folder, &summary).await;
    });
}

/// What `/channel` shows.
pub fn describe() -> String {
    let cfg = Config::load();
    let mut s = String::from("Channels (they use your own bot and addresses, and run on this computer)\n");
    match &cfg.telegram {
        None => s.push_str("  Telegram        not set up\n"),
        Some(t) if t.chat_id.is_some() => s.push_str(&format!("  Telegram        @{} · paired with {} · tasks run in {}\n", t.bot, t.chat_name.as_deref().unwrap_or("your chat"), t.folder)),
        Some(t) if t.pair_code.is_some() && now() < t.pair_expires => s.push_str(&format!("  Telegram        @{} · waiting for you to send it: /pair {}\n", t.bot, t.pair_code.as_deref().unwrap_or(""))),
        Some(t) => s.push_str(&format!("  Telegram        @{} · the pairing code ran out; run /channel telegram pair for a new one\n", t.bot)),
    }
    if cfg.notify.is_empty() {
        s.push_str("  Notifications   none\n");
    }
    for n in &cfg.notify {
        let kind = match n.kind {
            NotifyKind::Slack => "Slack",
            NotifyKind::Discord => "Discord",
            NotifyKind::Json => "JSON webhook",
        };
        s.push_str(&format!("  Notification    {} ({kind})\n", n.name));
    }
    s.push_str(
        "\n  /channel telegram <bot token>     connect your Telegram bot (make one with @BotFather, /newbot)\n  /channel telegram pair            a new pairing code   ·   /channel telegram off\n  /channel notify <name> <url>      post to a Slack or Discord incoming webhook, or any address, when a longer task ends\n  /channel notify remove <name>     ·   /channel test   send a test notification\nFrom Telegram you can give tasks, answer questions with buttons, and stop work. Anyone who can use that Telegram account can then run tasks on this computer. It works while LS Code's background service is running (it starts with lscode and stays up while Telegram is connected).",
    );
    s
}

/// A fresh pairing code for the bot that is already connected.
pub fn telegram_new_code() -> Result<(String, String), String> {
    let mut cfg = Config::load();
    let t = cfg.telegram.as_mut().ok_or("Connect a bot first: /channel telegram <bot token>")?;
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    t.chat_id = None;
    t.chat_name = None;
    t.pair_code = Some(code.clone());
    t.pair_expires = now() + PAIR_SECS;
    let bot = t.bot.clone();
    cfg.save()?;
    Ok((bot, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answers_are_split_at_line_ends() {
        let text = format!("{}\n{}\n{}", "a".repeat(30), "b".repeat(30), "c".repeat(30));
        let parts = chunks(&text, 70);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].ends_with("b\n") && parts[1].starts_with('c'));
        assert_eq!(chunks(&"x".repeat(250), 100).len(), 3);
        assert!(chunks("  \n", 100).is_empty());
    }

    #[test]
    fn webhook_kinds_and_payloads() {
        assert_eq!(kind_of("https://hooks.slack.com/services/T/B/x"), NotifyKind::Slack);
        assert_eq!(kind_of("https://discord.com/api/webhooks/1/abc"), NotifyKind::Discord);
        assert_eq!(kind_of("https://example.com/hook"), NotifyKind::Json);
        assert!(payload(NotifyKind::Slack, "done", "/p", "all good")["text"].as_str().unwrap().contains("finished a task in /p"));
        assert!(payload(NotifyKind::Discord, "failed", "/p", "x")["content"].as_str().unwrap().contains("could not finish"));
        assert_eq!(payload(NotifyKind::Json, "done", "/p", "x")["status"], "done");
    }
}
