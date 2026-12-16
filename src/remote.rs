//! Remote control: the background service's outgoing connection to the LessStrict relay.
//!
//! When the user turns it on (`/remote on`), the service on this computer connects out to the relay
//! and announces its sessions. A page on the user's dashboard can then watch a session, send it a
//! task, answer its questions and stop it. Nothing listens for incoming connections here, and the
//! relay stores nothing: a session's history is replayed from this computer each time a page opens it.
//!
//! What a page may do is deliberately narrow: start a task or a goal, answer a question, summarize,
//! and stop. Changing the mode, the model or the budget, clearing and rewinding stay local.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::agent::{Command, Event};
use crate::api::{Api, DeviceInfo};
use crate::auth;
use crate::daemon::{Session, Sessions, info};

/// Whether the connection is wanted, and what it last managed. Shared with the service's control messages.
#[derive(Default)]
pub struct RemoteState {
    pub enabled: bool,
    /// "connected", or why not.
    pub status: String,
}

pub type SharedRemote = Arc<Mutex<RemoteState>>;

fn allowed(cmd: &Command) -> bool {
    matches!(cmd, Command::Submit(_) | Command::Goal(_) | Command::GoalStart { .. } | Command::GoalResume | Command::Permission { .. } | Command::Answer { .. } | Command::Compact)
}

/// Files sent along with a message from the dashboard. At most this many, and this much in total.
const MAX_FILES: usize = 8;
const MAX_FILE_BYTES: usize = 3 * 1024 * 1024;

/// Saves the files of a `SubmitFiles` message under ~/.lscode/uploads and returns the message with
/// their paths added. A file keeps only the last part of its name, with anything unusual replaced,
/// so a name can never point outside that folder.
fn with_files(msg: &Value) -> String {
    with_files_in(msg, &crate::settings::home_dir().join("uploads"))
}

fn with_files_in(msg: &Value, uploads: &std::path::Path) -> String {
    use base64::Engine;
    let text = msg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    let files = msg.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let dir = uploads.join(stamp);
    let mut saved: Vec<String> = Vec::new();
    let mut total = 0usize;
    for f in files.iter().take(MAX_FILES) {
        let Some(data) = f.get("data").and_then(Value::as_str).and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) else { continue };
        total += data.len();
        if total > MAX_FILE_BYTES {
            break;
        }
        let name = clean_name(f.get("name").and_then(Value::as_str).unwrap_or("file"));
        if std::fs::create_dir_all(&dir).is_err() {
            break;
        }
        let mut path = dir.join(&name);
        if path.exists() {
            path = dir.join(format!("{}-{name}", saved.len() + 1));
        }
        if std::fs::write(&path, data).is_ok() {
            saved.push(path.display().to_string());
        }
    }
    if saved.is_empty() {
        return text;
    }
    let list: String = saved.iter().map(|p| format!("\n\"{p}\"")).collect();
    format!("{text}\n\nFiles I attached (saved on this computer, read them as needed):{list}")
}

fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let cleaned = cleaned.trim_start_matches('.').to_string();
    if cleaned.is_empty() { "file".to_string() } else { cleaned.chars().take(80).collect() }
}

struct Watching {
    viewers: HashSet<String>,
    forwarder: tokio::task::JoinHandle<()>,
}

/// Runs for the life of the service. Connects while remote control is on, and reconnects when the line drops.
pub async fn run(sessions: Sessions, state: SharedRemote) {
    let mut wait = 3u64;
    loop {
        if !state.lock().unwrap().enabled {
            state.lock().unwrap().status = "off".to_string();
            tokio::time::sleep(Duration::from_secs(2)).await;
            wait = 3;
            continue;
        }
        let started = Instant::now();
        let outcome = connect_once(&sessions, &state).await;
        let reason = match outcome {
            Ok(()) => "the connection closed".to_string(),
            Err(e) => e,
        };
        if !state.lock().unwrap().enabled {
            continue;
        }
        state.lock().unwrap().status = format!("not connected: {reason}");
        // A connection that held for a while earns a quick retry; repeated failures back off.
        wait = if started.elapsed() > Duration::from_secs(60) { 3 } else { (wait * 2).min(60) };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

async fn connect_once(sessions: &Sessions, state: &SharedRemote) -> Result<(), String> {
    let token = auth::load_token().ok_or("this computer is not signed in")?;
    let api = Api::new(Some(token)).map_err(|e| e.to_string())?;
    let ticket = api.relay_ticket().await.map_err(|e| e.to_string())?;
    let url = format!("{}?ticket={}", ticket.url, ticket.ticket);
    let (ws, _) = tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(&url)).await.map_err(|_| "the relay did not answer".to_string())?.map_err(|_| "could not reach the relay".to_string())?;
    let (mut sink, mut stream) = ws.split();
    state.lock().unwrap().status = "connected".to_string();

    // Everything that goes out passes through one queue, so messages never interleave.
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    // With a lock, everything that describes or belongs to a session is sealed before it leaves.
    let lock = crate::lock::load();
    let lock_mark = lock.as_ref().map(|l| l.salt.clone());
    let mut seen = crate::lock::Seen::default();
    let list = |sessions: &Sessions| -> (Value, Vec<(String, String, String, bool, bool, usize)>) {
        let mut all: Vec<_> = sessions.lock().unwrap().values().filter(|s| !s.robot).map(|s| info(s)).collect();
        all.sort_by_key(|s| s.idle_secs);
        // The relay keeps this list per connection in a small space; the most recent sessions are enough.
        all.truncate(8);
        for s in all.iter_mut() {
            s.title = s.title.chars().take(70).collect();
        }
        // Exclude drifting `idle_secs` from change detection so idle sessions don't spam the relay every 2s.
        let sig = all.iter().map(|s| (s.id.clone(), s.cwd.clone(), s.title.clone(), s.busy, s.waiting, s.attached)).collect();
        (json!(all), sig)
    };
    // The list as it is sent: in the clear, or as an empty list plus the sealed one.
    let listing = |list: &Value| -> Value {
        match &lock {
            None => json!({ "sessions": list }),
            Some(l) => json!({ "sessions": [], "locked": true, "salt": l.salt, "sealed": l.seal(&list.to_string()) }),
        }
    };
    let wrap = |ev: &Event| -> Value {
        match &lock {
            None => json!(ev),
            Some(l) => json!(l.seal(&serde_json::to_string(ev).unwrap_or_default())),
        }
    };
    let (init_list, mut last_sig) = list(sessions);
    let mut hello = listing(&init_list);
    hello["t"] = json!("hello");
    hello["device"] = json!(DeviceInfo::current());
    let _ = out_tx.send(hello.to_string());

    let mut watching: HashMap<String, Watching> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut last_pong = Instant::now();
    let mut beats = 0u32;
    let result = loop {
        tokio::select! {
            out = out_rx.recv() => {
                let Some(text) = out else { break Ok(()) };
                if sink.send(Message::text(text)).await.is_err() {
                    break Err("the connection dropped".to_string());
                }
            }
            _ = tick.tick() => {
                if !state.lock().unwrap().enabled {
                    break Ok(());
                }
                let (now, sig) = list(sessions);
                if sig != last_sig {
                    last_sig = sig;
                    let mut msg = listing(&now);
                    msg["t"] = json!("sessions");
                    let _ = out_tx.send(msg.to_string());
                }
                beats += 1;
                // The lock was set, changed or removed: connect again with the new one (checked off-thread every 30s).
                if beats % 15 == 0 {
                    let cur_salt = tokio::task::spawn_blocking(|| crate::lock::load().map(|l| l.salt)).await.ok().flatten();
                    if cur_salt != lock_mark {
                        break Ok(());
                    }
                }
                if beats % 12 == 0 {
                    let _ = out_tx.send("ping".to_string());
                    if last_pong.elapsed() > Duration::from_secs(75) {
                        break Err("the relay stopped answering".to_string());
                    }
                }
            }
            msg = stream.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Close(_))) | None => break Ok(()),
                    Some(Ok(_)) => continue,
                    Some(Err(_)) => break Err("the connection dropped".to_string()),
                };
                if text == "pong" {
                    last_pong = Instant::now();
                    continue;
                }
                let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
                let session_id = m.get("session").and_then(Value::as_str).unwrap_or("").to_string();
                let find = || -> Option<Arc<Session>> { sessions.lock().unwrap().get(&session_id).cloned() };
                match m.get("t").and_then(Value::as_str) {
                    Some("sub") => {
                        let viewer = m.get("viewer").and_then(Value::as_str).unwrap_or("").to_string();
                        let Some(session) = find() else { continue };
                        // History, the point it reaches and the live feed are taken under one lock, so the page
                        // can tell exactly which live events it has already seen in the replay.
                        let (history, current_snaps, upto, pending, fresh_rx) = {
                            let mut sh = session.shared.lock().unwrap();
                            let rx = if watching.contains_key(&session_id) {
                                None
                            } else {
                                let (tx, rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
                                sh.subs.push(tx);
                                Some(rx)
                            };
                            (sh.log.clone(), sh.current.all(), sh.seq, sh.pending, rx)
                        };
                        if let Some(mut rx) = fresh_rx {
                            let (out, sid, lock) = (out_tx.clone(), session_id.clone(), lock.clone());
                            let forwarder = tokio::spawn(async move {
                                while let Some((seq, ev)) = rx.recv().await {
                                    let ev = match &lock {
                                        None => json!(ev.as_ref()),
                                        Some(l) => json!(l.seal(&serde_json::to_string(ev.as_ref()).unwrap_or_default())),
                                    };
                                    if out.send(json!({ "t": "event", "session": sid, "seq": seq, "ev": ev }).to_string()).is_err() {
                                        break;
                                    }
                                }
                            });
                            watching.insert(session_id.clone(), Watching { viewers: HashSet::new(), forwarder });
                        }
                        if let Some(w) = watching.get_mut(&session_id) {
                            w.viewers.insert(viewer.clone());
                        }
                        for (_, ev) in &history {
                            let _ = out_tx.send(json!({ "t": "event", "session": session_id, "viewer": viewer, "seq": 0, "ev": wrap(ev) }).to_string());
                        }
                        for ev in &current_snaps {
                            let _ = out_tx.send(json!({ "t": "event", "session": session_id, "viewer": viewer, "seq": 0, "ev": wrap(ev) }).to_string());
                        }
                        let _ = out_tx.send(json!({ "t": "replayed", "session": session_id, "viewer": viewer, "upto": upto, "pending": pending }).to_string());
                    }
                    Some("unsub") => {
                        let viewer = m.get("viewer").and_then(Value::as_str).unwrap_or("");
                        watching.retain(|_, w| {
                            w.viewers.remove(viewer);
                            if w.viewers.is_empty() {
                                w.forwarder.abort();
                            }
                            !w.viewers.is_empty()
                        });
                    }
                    Some("cmd") => {
                        let Some(session) = find() else { continue };
                        let raw = m.get("cmd").cloned().unwrap_or(Value::Null);
                        let raw = match &lock {
                            None => raw,
                            // Locked: only a command sealed with the passphrase's key, made just now and not seen before, counts.
                            Some(l) => {
                                let Some(sealed) = raw.as_str() else { continue };
                                let Some(inner) = l.open(sealed).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
                                let made = inner.get("ts").and_then(Value::as_u64).unwrap_or(0);
                                let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                                if !seen.accept(sealed, made, now_ms) {
                                    continue;
                                }
                                if inner.get("k").and_then(Value::as_str) == Some("cancel") {
                                    session.handle.cancel();
                                    continue;
                                }
                                inner.get("cmd").cloned().unwrap_or(Value::Null)
                            }
                        };
                        // A message with files from the dashboard: the files are saved here first, and the
                        // message then names them, exactly as if they had been typed as paths.
                        let raw = match raw.get("SubmitFiles") {
                            Some(with) => json!({ "Submit": with_files(with) }),
                            None => raw,
                        };
                        let Ok(cmd) = serde_json::from_value::<Command>(raw) else { continue };
                        if !allowed(&cmd) {
                            continue;
                        }
                        {
                            let mut sh = session.shared.lock().unwrap();
                            sh.last_active = Instant::now();
                            if let Command::Permission { id, .. } | Command::Answer { id, .. } = &cmd {
                                if sh.pending == Some(*id) {
                                    sh.pending = None;
                                }
                            }
                        }
                        session.handle.send(cmd);
                    }
                    // With a lock, stopping is a sealed command like any other; a bare one is ignored.
                    Some("cancel") if lock.is_none() => {
                        if let Some(session) = find() {
                            session.handle.cancel();
                        }
                    }
                    _ => {}
                }
            }
        }
    };
    for w in watching.values() {
        w.forwarder.abort();
    }
    let _ = sink.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Decision;
    use crate::settings::PermissionMode;

    #[test]
    fn files_from_the_dashboard_are_saved_and_named_in_the_message() {
        use base64::Engine;
        let home = std::env::temp_dir().join(format!("lscode-upl-{}", std::process::id()));
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let out = with_files_in(&json!({ "text": "look at these", "files": [
            { "name": "notes.txt", "data": b64("hello") },
            { "name": "../../evil name.sh", "data": b64("x") },
            { "name": "bad", "data": "not base64 !!" },
        ] }), &home.join("uploads"));
        assert!(out.starts_with("look at these\n\nFiles I attached"));
        let paths: Vec<&str> = out.lines().filter(|l| l.starts_with('"')).map(|l| l.trim_matches('"')).collect();
        assert_eq!(paths.len(), 2, "{out}");
        assert_eq!(std::fs::read_to_string(paths[0]).unwrap(), "hello");
        assert!(paths[1].ends_with("evil_name.sh") && std::path::Path::new(paths[1]).starts_with(home.join("uploads")), "{}", paths[1]);
        assert_eq!(with_files_in(&json!({ "text": "just text", "files": [] }), &home.join("uploads")), "just text");
        assert_eq!(clean_name("..\\..\\.ssh"), "ssh");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_page_can_only_do_the_narrow_set_of_things() {
        assert!(allowed(&Command::Submit("x".into())) && allowed(&Command::Goal("x".into())) && allowed(&Command::Compact));
        assert!(allowed(&Command::Permission { id: 1, decision: Decision::Once }));
        for c in [Command::SetMode(PermissionMode::Full), Command::SetModel("m".into()), Command::SetBudget(None), Command::Clear, Command::Rewind(1), Command::Redo, Command::Export(String::new()), Command::Update, Command::ReloadMcp, Command::McpLogin("s".into()), Command::McpLogout("s".into()), Command::TestServer("s".into()), Command::Deploy { folder: ".".into(), name: None }, Command::Sites(String::new()), Command::Jobs(String::new()), Command::Refresh, Command::ReloadSkills] {
            assert!(!allowed(&c), "{c:?}");
        }
    }
}
