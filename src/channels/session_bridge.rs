//! Shared multi-peer session bridge used across all two-way channels
//! (WhatsApp, Telegram, Discord, Slack, Matrix, Mattermost, Signal).
//!
//! Isolates one LS Code session per conversation peer (sender or room), enforces permission
//! ceilings for non-owner peers, evicts idle peers so daemon session cleanup works cleanly,
//! and supports slash commands (`/new`, `/goal`, `/sessions`, `/use`, `/stop`, `/status`, `/mode`, `/help`)
//! plus text or interactive button approvals.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::ChannelPolicy;
use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::{Session, Sessions, info};
use crate::settings::{PermissionMode, Settings, home_dir};
use crate::tools::Access;

/// Evict idle, non-busy peer watchers after 45 minutes so daemon session idle cleanup can reclaim them.
const PEER_IDLE_EVICT: Duration = Duration::from_secs(45 * 60);
const MAX_SAVED_PEERS: usize = 200;

static PEER_STORE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedPeer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short_replies: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_session: Option<String>,
    #[serde(default)]
    updated_at: u64,
}

fn peers_file_path() -> PathBuf {
    home_dir().join("channels-peers.json")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_saved_peers() -> HashMap<String, SavedPeer> {
    std::fs::read_to_string(peers_file_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_saved_peers(map: &HashMap<String, SavedPeer>) {
    let dir = home_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = peers_file_path();
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if let Ok(json) = serde_json::to_string_pretty(map) {
        if std::fs::write(&tmp, json).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::copy(&tmp, &path);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// Number of persistent channel peer states saved in `~/.lscode/channels-peers.json`.
pub fn saved_peer_count() -> usize {
    let _g = PEER_STORE_LOCK.lock().unwrap();
    load_saved_peers().len()
}

pub const HELP: &str = "Send any text, photo, voice note, or file and it becomes a task on your computer.\n\n\
/new              start a fresh conversation\n\
/model [name|#]   list or switch the AI model\n\
/effort [level]   set thinking effort (or default)\n\
/mode <name>      plan, ask, auto-edit, or full\n\
/short [on|off]   toggle short mobile-friendly replies\n\
/goal <text>      work until an independent judge confirms it is done\n\
/repeat <text|off> auto-repeat a prompt after each turn\n\
/cd <folder>      switch project folder (owner chat)\n\
/pwd              show active project folder\n\
/diff             show git status & diff summary (owner chat)\n\
/sessions         list running desktop sessions (owner chat)\n\
/use <number>     attach to a running session (owner chat)\n\
/resume [name|num] list or resume a saved conversation by name or number (owner chat)\n\
/rename <title>   rename this conversation\n\
/undo             undo file edits from the last turn (owner chat)\n\
/rewind [number]  undo edits back to an earlier checkpoint (owner chat)\n\
/compact [focus]  summarize conversation to free context window\n\
/crew [cmd]       list, start, stop, or approve autonomous crews (owner chat)\n\
/schedule [cmd]   list, run, add, or remove scheduled tasks (owner chat)\n\
/cost             show tokens and cost for this session\n\
/status           see model, folder, mode, and active step\n\
/stop             stop the current task (and clear queued follow-ups)";

/// Splits long text into pieces at line boundaries while keeping Markdown code fences (` ``` `)
/// balanced across chunks (closing ` ``` ` before a split and reopening ` ```lang ` on the next chunk).
pub fn chunks(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut fence = crate::markdown_fence::FenceTracker::default();

    let flush = |out: &mut Vec<String>, cur: &mut String, active: Option<&crate::markdown_fence::FenceOpen>| {
        if cur.trim().is_empty() {
            cur.clear();
            return;
        }
        if let Some(open) = active {
            if !cur.ends_with('\n') {
                cur.push('\n');
            }
            cur.push_str(&open.closing_line());
        }
        out.push(std::mem::take(cur));
        if let Some(open) = active {
            cur.push_str(&open.header_line());
            cur.push('\n');
        }
    };

    let raw_lines: Vec<&str> = text.split_inclusive('\n').collect();
    let stripped_lines: Vec<&str> = raw_lines.iter().map(|l| l.trim_end_matches(['\r', '\n'])).collect();

    for (idx, line) in raw_lines.iter().enumerate() {
        let mut preview = fence.clone();
        let step = preview.feed_line(stripped_lines[idx], Some(&stripped_lines[idx + 1..]));
        let active_before = fence.open_fence().cloned();
        let is_closing = matches!(step, crate::markdown_fence::FenceStep::Closed(_));
        let reserve = match &active_before {
            Some(open) if !is_closing => open.len + 1,
            _ => 0,
        };
        let limit = max.saturating_sub(reserve).max(16);

        if cur.chars().count() + line.chars().count() > limit && !cur.trim().is_empty() {
            // Avoid flushing a chunk that ONLY contains a reopened fence header with no body yet.
            let only_reopened = active_before
                .as_ref()
                .is_some_and(|open| cur.trim() == open.header_line());
            if !only_reopened {
                flush(&mut out, &mut cur, active_before.as_ref());
            }
        }

        if line.chars().count() > limit {
            let chars: Vec<char> = line.chars().collect();
            for piece in chars.chunks(limit) {
                let s: String = piece.iter().collect();
                if !cur.is_empty() && cur.chars().count() + s.chars().count() > limit {
                    flush(&mut out, &mut cur, active_before.as_ref());
                }
                cur.push_str(&s);
            }
        } else {
            cur.push_str(line);
        }

        fence = preview;
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

pub fn permission_title(access: &Access) -> &'static str {
    match access {
        Access::Shell => "Run this command?",
        Access::Server => "Run this command on your server?",
        Access::Mcp => "Use this MCP tool?",
        Access::Publish => "Publish this folder to the web?",
        Access::Database => "Run this on your database?",
        Access::Schedule => "Create this scheduled task?",
        Access::Browser => "Use LS Code's browser?",
        Access::Channel => "Send this outbound message?",
        _ => "Make this change?",
    }
}

fn mode_rank(m: PermissionMode) -> u8 {
    match m {
        PermissionMode::Plan => 0,
        PermissionMode::Ask => 1,
        PermissionMode::AutoEdit => 2,
        PermissionMode::Full => 3,
    }
}

/// Outbound actions produced by the bridge for a specific peer/conversation.
#[derive(Debug, Clone)]
pub enum OutMsg {
    Text {
        peer: String,
        text: String,
    },
    /// Completed assistant turn reply (eligible for spoken TTS voice-note delivery on voice-enabled channels).
    Answer {
        peer: String,
        text: String,
    },
    Permission {
        peer: String,
        session_id: String,
        perm_id: u64,
        title: String,
        summary: String,
        detail: String,
        allow_always: bool,
    },
    Question {
        peer: String,
        session_id: String,
        qid: u64,
        question: String,
        options: Vec<String>,
    },
    GoalReview {
        peer: String,
        session_id: String,
        perm_id: u64,
        criteria: Vec<String>,
    },
    Typing {
        peer: String,
        on: bool,
    },
    /// Live tool-step progress card (edited in place on Telegram & WhatsApp, then cleared on final answer).
    Progress {
        peer: String,
        text: String,
    },
}

impl OutMsg {
    pub fn peer(&self) -> &str {
        match self {
            OutMsg::Text { peer, .. }
            | OutMsg::Answer { peer, .. }
            | OutMsg::Permission { peer, .. }
            | OutMsg::Question { peer, .. }
            | OutMsg::GoalReview { peer, .. }
            | OutMsg::Typing { peer, .. }
            | OutMsg::Progress { peer, .. } => peer,
        }
    }
}

struct PeerState {
    session: Option<Arc<Session>>,
    forwarder: Option<tokio::task::JoinHandle<()>>,
    busy: bool,
    answer: String,
    /// Pending permission prompt `(session_id, perm_id, allow_always)`.
    pending_perm: Option<(String, u64, bool)>,
    /// Pending AI question `(session_id, qid, options)`.
    pending_question: Option<(String, u64, Vec<String>)>,
    /// Optional per-chat overrides preserved across `/new` and daemon restarts.
    mode_override: Option<PermissionMode>,
    folder_override: Option<PathBuf>,
    model_override: Option<String>,
    effort_override: Option<Option<String>>,
    short_override: Option<bool>,
    /// Last on-disk history session ID for seamless auto-resume across restarts.
    history_session: Option<String>,
    /// True while a session is replaying saved transcript events during `Command::Resume`.
    /// Suppresses all historical `UserMessage` / `Error` / `ToolStarted` / `Text` replay spam!
    replaying: bool,
    /// When this bridge itself initiated `Command::Resume(id)`, holds `Some(id)` until `Event::State` confirms it.
    /// If `Event::Cleared` arrives while `resuming_id` is `None`, another client (e.g. Desktop) switched tabs on
    /// this shared session, so the bridge detaches instead of forwarding that other chat to WhatsApp/Telegram.
    resuming_id: Option<String>,
    /// Live tool steps executed in the active turn `(summary, None=running | Some(ok))`.
    steps: Vec<(String, Option<bool>)>,
    turn_started: Instant,
    last_progress: Option<Instant>,
    /// Follow-up messages sent while a turn is running; dispatched automatically once the turn finishes cleanly.
    queued: VecDeque<String>,
    mine: VecDeque<String>,
    last_typing: Instant,
    last_active: Instant,
}

impl PeerState {
    fn new() -> Self {
        Self {
            session: None,
            forwarder: None,
            busy: false,
            answer: String::new(),
            pending_perm: None,
            pending_question: None,
            mode_override: None,
            folder_override: None,
            model_override: None,
            effort_override: None,
            short_override: None,
            history_session: None,
            replaying: false,
            resuming_id: None,
            steps: Vec::new(),
            turn_started: Instant::now(),
            last_progress: None,
            queued: VecDeque::new(),
            mine: VecDeque::new(),
            last_typing: Instant::now(),
            last_active: Instant::now(),
        }
    }

    fn format_progress(&self) -> String {
        let secs = self.turn_started.elapsed().as_secs();
        let total = self.steps.len();
        let mut lines = vec![format!(
            "Working ({secs}s · {total} step{})",
            if total == 1 { "" } else { "s" }
        )];
        let start = total.saturating_sub(5);
        for (summary, done) in &self.steps[start..] {
            let icon = match done {
                None => "▸",
                Some(true) => "✓",
                Some(false) => "✗",
            };
            lines.push(format!("{icon} {}", crate::tools::clip(summary, 76)));
        }
        lines.join("\n")
    }
}

impl Drop for PeerState {
    fn drop(&mut self) {
        if let Some(f) = self.forwarder.take() {
            f.abort();
        }
    }
}

pub struct PeerBridge {
    channel: String,
    peers: HashMap<String, PeerState>,
    ev_tx: mpsc::UnboundedSender<(String, String, Event)>,
    pub ev_rx: mpsc::UnboundedReceiver<(String, String, Event)>,
}

impl PeerBridge {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::for_channel("test")
    }

    pub fn for_channel(channel: &str) -> Self {
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        Self {
            channel: channel.to_string(),
            peers: HashMap::new(),
            ev_tx,
            ev_rx,
        }
    }

    fn peer_store_key(&self, peer: &str) -> String {
        format!("{}:{peer}", self.channel)
    }

    /// Lazily hydrates persisted preferences & last history session ID from `~/.lscode/channels-peers.json`.
    fn ensure_peer_loaded(&mut self, peer: &str) {
        if self.peers.contains_key(peer) {
            return;
        }
        let key = self.peer_store_key(peer);
        let saved = {
            let _g = PEER_STORE_LOCK.lock().unwrap();
            load_saved_peers().remove(&key)
        };
        if let Some(sp) = saved {
            let mut st = PeerState::new();
            st.folder_override = sp.folder.map(PathBuf::from).filter(|p| p.is_dir());
            st.model_override = sp.model;
            st.effort_override = sp.effort;
            st.short_override = sp.short_replies;
            st.mode_override = sp.mode;
            st.history_session = sp.history_session;
            self.peers.insert(peer.to_string(), st);
        }
    }

    fn persist_peer(&self, peer: &str) {
        let Some(st) = self.peers.get(peer) else { return };
        let key = self.peer_store_key(peer);
        let sp = SavedPeer {
            folder: st.folder_override.as_ref().map(|p| p.display().to_string()),
            model: st.model_override.clone(),
            effort: st.effort_override.clone(),
            short_replies: st.short_override,
            mode: st.mode_override,
            history_session: st.history_session.clone(),
            updated_at: now_secs(),
        };
        let _g = PEER_STORE_LOCK.lock().unwrap();
        let mut map = load_saved_peers();
        map.insert(key, sp);
        if map.len() > MAX_SAVED_PEERS {
            let mut keys: Vec<(String, u64)> = map.iter().map(|(k, v)| (k.clone(), v.updated_at)).collect();
            keys.sort_by_key(|(_, ts)| *ts);
            let drop_n = map.len() - MAX_SAVED_PEERS;
            for (k, _) in keys.into_iter().take(drop_n) {
                map.remove(&k);
            }
        }
        write_saved_peers(&map);
    }

    /// True if `peer` is currently waiting to reply to a permission prompt or AI question.
    pub fn has_pending_prompt(&self, peer: &str) -> bool {
        self.peers
            .get(peer)
            .is_some_and(|st| st.pending_perm.is_some() || st.pending_question.is_some())
    }

    /// Evicts idle or ended peers so their `sub_rx` closes and daemon idle reaping can reclaim sessions.
    pub fn prune_idle(&mut self, sessions: &Sessions) {
        let map = sessions.lock().unwrap();
        self.peers.retain(|_, st| {
            if st.busy || st.pending_perm.is_some() || st.pending_question.is_some() {
                return true;
            }
            if st.last_active.elapsed() > PEER_IDLE_EVICT {
                return false;
            }
            if let Some(s) = &st.session {
                let ended = s.shared.lock().unwrap().ended || !map.contains_key(&s.id);
                if ended && st.last_active.elapsed() > Duration::from_secs(120) {
                    return false;
                }
            }
            true
        });
    }

    fn watch(&self, peer: &str, session: &Arc<Session>) -> tokio::task::JoinHandle<()> {
        let (sub_tx, mut sub_rx) = mpsc::unbounded_channel::<(u64, Arc<Event>)>();
        session.shared.lock().unwrap().subs.push(sub_tx);
        let peer_k = peer.to_string();
        let sid = session.id.clone();
        let ev_tx = self.ev_tx.clone();
        tokio::spawn(async move {
            while let Some((_, ev)) = sub_rx.recv().await {
                if ev_tx.send((peer_k.clone(), sid.clone(), (*ev).clone())).is_err() {
                    break;
                }
            }
        })
    }

    fn switch_to(&mut self, peer: &str, session: Arc<Session>) {
        self.switch_to_inner(peer, session, None);
    }

    fn switch_to_resuming(&mut self, peer: &str, session: Arc<Session>, saved_id: String) {
        self.switch_to_inner(peer, session, Some(saved_id));
    }

    fn switch_to_inner(&mut self, peer: &str, session: Arc<Session>, resuming_id: Option<String>) {
        let handle = self.watch(peer, &session);
        let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
        if let Some(old) = st.forwarder.take() {
            old.abort();
        }
        st.forwarder = Some(handle);
        st.busy = session.shared.lock().unwrap().busy;
        st.replaying = resuming_id.is_some();
        st.resuming_id = resuming_id;
        st.answer.clear();
        st.steps.clear();
        st.pending_perm = None;
        st.pending_question = None;
        st.last_active = Instant::now();
        st.session = Some(session);
    }

    pub fn busy_peers_needing_typing(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (peer, st) in &mut self.peers {
            if st.busy && st.last_typing.elapsed().as_secs() >= 4 {
                st.last_typing = Instant::now();
                out.push(peer.clone());
            }
        }
        out
    }

    /// Resolves a native button press (Telegram callback / Discord interaction / Slack block action).
    pub fn handle_button(&mut self, sessions: &Sessions, peer: &str, action: &str) -> &'static str {
        let parts: Vec<&str> = action.split(':').collect();
        if let ["q", sid, id_s, idx_s] = parts.as_slice() {
            let session = sessions.lock().unwrap().get(*sid).cloned();
            let chosen = self
                .peers
                .get(peer)
                .and_then(|st| st.pending_question.as_ref())
                .filter(|(s, qid, _)| s == sid && id_s.parse::<u64>().ok() == Some(*qid))
                .and_then(|(_, _, opts)| opts.get(idx_s.parse::<usize>().unwrap_or(usize::MAX)).cloned());
            return match (session, chosen, id_s.parse::<u64>()) {
                (Some(s), Some(text), Ok(id)) => {
                    let still_open = {
                        let mut sh = s.shared.lock().unwrap();
                        let open = sh.pending == Some(id);
                        if open {
                            sh.pending = None;
                            sh.last_active = Instant::now();
                        }
                        open
                    };
                    if let Some(st) = self.peers.get_mut(peer) {
                        st.pending_question = None;
                        st.last_active = Instant::now();
                    }
                    if still_open {
                        s.handle.send(Command::Answer { id, text });
                        "Answered"
                    } else {
                        "Already answered"
                    }
                }
                _ => "Already answered",
            };
        }
        if let [sid, id_s, what] = parts.as_slice() {
            let decision = match *what {
                "always" => Decision::Always,
                "once" => Decision::Once,
                _ => Decision::Deny,
            };
            let session = sessions.lock().unwrap().get(*sid).cloned();
            return match (session, id_s.parse::<u64>()) {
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
                    if let Some(st) = self.peers.get_mut(peer) {
                        st.pending_perm = None;
                        st.last_active = Instant::now();
                    }
                    if still_open {
                        s.handle.send(Command::Permission { id, decision });
                        match decision {
                            Decision::Deny => "Refused",
                            _ => "Allowed",
                        }
                    } else {
                        "Already answered"
                    }
                }
                _ => "That session has ended",
            };
        }
        "Unknown action"
    }

    /// Handles an incoming authorized message from `peer`.
    /// `is_owner` is true only for self-chat or the primary paired private owner chat; non-owners
    /// cannot hijack desktop sessions (`/sessions`, `/use`) or escalate `/mode` past `policy.permission_mode`.
    pub async fn handle_message(
        &mut self,
        sessions: &Sessions,
        peer: &str,
        text: &str,
        policy: &ChannelPolicy,
        fallback_folder: Option<&str>,
        is_owner: bool,
    ) -> Vec<OutMsg> {
        let mut out = Vec::new();
        let text = text.trim();
        if text.is_empty() {
            return out;
        }
        let peer_s = peer.to_string();
        self.ensure_peer_loaded(peer);
        if let Some(st) = self.peers.get_mut(peer) {
            st.last_active = Instant::now();
        }

        // Check if peer is replying to an open text permission prompt (`yes`, `always`, `no`).
        if let Some((sid, pid, allow_always)) = self.peers.get(peer).and_then(|s| s.pending_perm.clone()) {
            let lower = text.to_lowercase();
            let parsed = match lower.as_str() {
                "yes" | "y" | "ok" | "allow" | "once" | "1" | "start" => Some(Decision::Once),
                "always" | "yes always" | "2" if allow_always => Some(Decision::Always),
                "no" | "n" | "deny" | "cancel" | "stop" | "3" => Some(Decision::Deny),
                "2" if !allow_always => Some(Decision::Deny),
                _ => None,
            };
            if let Some(decision) = parsed {
                if let Some(st) = self.peers.get_mut(peer) {
                    st.pending_perm = None;
                }
                let still_open = if let Some(s) = sessions.lock().unwrap().get(&sid).cloned() {
                    let mut sh = s.shared.lock().unwrap();
                    let open = sh.pending == Some(pid);
                    if open {
                        sh.pending = None;
                        sh.last_active = Instant::now();
                        drop(sh);
                        s.handle.send(Command::Permission { id: pid, decision });
                    }
                    open
                } else {
                    false
                };
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: if !still_open {
                        "Already answered.".to_string()
                    } else {
                        match decision {
                            Decision::Deny => "Refused.".to_string(),
                            Decision::Always => "Allowed (won't ask again this session).".to_string(),
                            Decision::Once => "Allowed.".to_string(),
                        }
                    },
                });
                return out;
            }
        }

        let (cmd, rest) = match text.strip_prefix('/') {
            Some(c) => {
                let (name, rest) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
                (name.split('@').next().unwrap_or("").to_lowercase(), rest.trim().to_string())
            }
            None => (String::new(), text.to_string()),
        };

        match cmd.as_str() {
            "start" | "help" => {
                out.push(OutMsg::Text { peer: peer_s, text: HELP.to_string() });
                return out;
            }
            "sessions" | "use" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can list or attach to desktop sessions.".to_string(),
                    });
                    return out;
                }
                let mut all: Vec<Arc<Session>> = sessions.lock().unwrap().values().filter(|s| !s.robot).cloned().collect();
                all.sort_by_key(|s| info(s).idle_secs);
                if cmd == "use" {
                    if let Some(s) = rest.parse::<usize>().ok().and_then(|n| all.get(n.wrapping_sub(1)).cloned()) {
                        let i = info(&s);
                        self.switch_to(peer, s);
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!(
                                "Now talking to: {}\n{}",
                                if i.title.is_empty() { "(new session)" } else { &i.title },
                                i.cwd
                            ),
                        });
                    } else {
                        out.push(OutMsg::Text { peer: peer_s, text: "Send /sessions to see numbers, then /use <number>.".to_string() });
                    }
                    return out;
                }
                if all.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "Nothing is running. Send a message to start.".to_string() });
                    return out;
                }
                let current = self.peers.get(peer).and_then(|st| st.session.as_ref()).map(|s| s.id.clone());
                let mut s = String::new();
                for (n, sess) in all.iter().enumerate() {
                    let i = info(sess);
                    let state = if i.waiting { "waiting for you" } else if i.busy { "working" } else { "idle" };
                    s.push_str(&format!(
                        "{}. {}{}\n   {} · {state}\n",
                        n + 1,
                        if i.title.is_empty() { "(new session)" } else { &i.title },
                        if current.as_deref() == Some(i.id.as_str()) { "  (this chat)" } else { "" },
                        i.cwd
                    ));
                }
                out.push(OutMsg::Text { peer: peer_s, text: s });
                return out;
            }
            "resume" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can resume saved conversations.".to_string(),
                    });
                    return out;
                }
                let saved = crate::history::conversations();
                if saved.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "No saved conversations found yet.".to_string() });
                    return out;
                }
                if rest.is_empty() {
                    let mut lines = vec!["Saved conversations (newest first):".to_string()];
                    for (idx, item) in saved.iter().take(12).enumerate() {
                        let title = if item.title.is_empty() { "(untitled)" } else { item.title.as_str() };
                        lines.push(format!(
                            "{}. {} ({} turn{})\n   {}",
                            idx + 1,
                            crate::tools::clip(title, 60),
                            item.tasks,
                            if item.tasks == 1 { "" } else { "s" },
                            item.cwd
                        ));
                    }
                    lines.push("\nResume with: /resume <number | id>".to_string());
                    out.push(OutMsg::Text { peer: peer_s, text: lines.join("\n") });
                    return out;
                }
                let chosen: Option<crate::history::SavedInfo> = rest
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1).and_then(|i| saved.get(i).cloned()))
                    .or_else(|| saved.iter().find(|s| s.id == rest || s.id.starts_with(&rest)).cloned())
                    .or_else(|| match crate::history::resolve_conversation(&[], &rest, None, true) {
                        crate::history::ResolveOutcome::Matched(c) => c
                            .saved_id
                            .as_deref()
                            .and_then(|sid| saved.iter().find(|s| s.id == sid).cloned()),
                        crate::history::ResolveOutcome::Ambiguous { candidates, .. } => {
                            let mut lines = vec![format!("Multiple conversations match \"{rest}\":")];
                            for (i, c) in candidates.iter().take(5).enumerate() {
                                lines.push(format!(
                                    "{}. {} ({})\n   {}",
                                    i + 1,
                                    crate::tools::clip(&c.title, 60),
                                    crate::history::ago(c.updated),
                                    c.cwd
                                ));
                            }
                            lines.push("\nSend /resume <exact title or id> to pick one.".to_string());
                            out.push(OutMsg::Text { peer: peer_s.clone(), text: lines.join("\n") });
                            None
                        }
                        crate::history::ResolveOutcome::NotFound { .. } => None,
                    });
                if !out.is_empty() {
                    return out;
                }
                let Some(item) = chosen else {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: format!("No conversation matched \"{rest}\". Send /resume to see your saved conversations, or /resume <name or number>."),
                    });
                    return out;
                };
                if self.peers.get(peer).is_some_and(|p| p.busy) {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Stop the current task first (/stop), then resume.".to_string(),
                    });
                    return out;
                }
                let folder = PathBuf::from(&item.cwd);
                let target_folder = if folder.is_dir() {
                    folder
                } else {
                    self.peers
                        .get(peer)
                        .and_then(|p| p.folder_override.clone())
                        .or_else(|| (!policy.folder.trim().is_empty()).then(|| PathBuf::from(policy.folder.trim())))
                        .unwrap_or_else(home_dir)
                };
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                st.folder_override = Some(target_folder.clone());
                st.history_session = Some(item.id.clone());
                st.pending_perm = None;
                st.pending_question = None;
                st.queued.clear();
                let mut settings = Settings::for_new_session();
                settings.permission_mode = st.mode_override.unwrap_or_else(|| policy.parsed_permission_mode());
                if let Some(m) = &st.model_override {
                    settings.model_main = Some(m.clone());
                }
                if let Some(e) = &st.effort_override {
                    settings.effort = e.clone();
                }
                if let Some(sh) = st.short_override {
                    settings.short_replies = sh;
                }
                self.persist_peer(peer);
                match crate::daemon::new_session(sessions, target_folder, settings).await {
                    Ok(s) => {
                        let sid = item.id.clone();
                        self.switch_to_resuming(peer, s.clone(), sid.clone());
                        s.handle.send(Command::Resume(sid));
                        let title = if item.title.is_empty() { "(untitled)" } else { item.title.as_str() };
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!("Resumed conversation: {title}\n{}", item.cwd),
                        });
                    }
                    Err(e) => {
                        out.push(OutMsg::Text { peer: peer_s, text: format!("Could not resume session: {e}") });
                    }
                }
                return out;
            }
            "stop" => {
                if let Some(st) = self.peers.get_mut(peer) {
                    let dropped = st.queued.len();
                    st.queued.clear();
                    if let Some(s) = st.session.as_ref() {
                        if s.shared.lock().unwrap().busy {
                            s.handle.send(Command::RepeatStop);
                            s.handle.cancel();
                            if dropped > 0 {
                                out.push(OutMsg::Text {
                                    peer: peer_s,
                                    text: format!("Stopping current task and cleared {dropped} queued follow-up{}.", if dropped == 1 { "" } else { "s" }),
                                });
                            }
                            return out;
                        }
                    }
                    if dropped > 0 {
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!("Cleared {dropped} queued follow-up{}.", if dropped == 1 { "" } else { "s" }),
                        });
                        return out;
                    }
                }
                out.push(OutMsg::Text { peer: peer_s, text: "Nothing is running.".to_string() });
                return out;
            }
            "compact" => {
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "No active session to compact yet.".to_string() });
                    return out;
                };
                if s.shared.lock().unwrap().busy {
                    out.push(OutMsg::Text { peer: peer_s, text: "Wait for the current task to finish (or /stop) before compacting.".to_string() });
                    return out;
                }
                if rest.is_empty() {
                    s.handle.send(Command::Compact);
                } else {
                    s.handle.send(Command::CompactWith(rest));
                }
                out.push(OutMsg::Text { peer: peer_s, text: "Compacting conversation context to save tokens…".to_string() });
                return out;
            }
            "crew" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can manage autonomous crews.".to_string(),
                    });
                    return out;
                }
                let folder = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.session.as_ref().map(|s| PathBuf::from(info(s).cwd)).or_else(|| p.folder_override.clone()))
                    .or_else(|| (!policy.folder.trim().is_empty()).then(|| PathBuf::from(policy.folder.trim())))
                    .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(PathBuf::from))
                    .unwrap_or_else(home_dir);
                let (verb, name) = rest
                    .split_once(char::is_whitespace)
                    .map(|(v, n)| (v.to_lowercase(), n.trim().to_string()))
                    .unwrap_or_else(|| (rest.to_lowercase(), String::new()));
                let reply = match verb.as_str() {
                    "" | "list" | "status" => crate::crew::describe(),
                    "start" | "stop" | "ok" | "approve" => {
                        if name.is_empty() {
                            format!("Usage: /crew {verb} <crew name>  (send /crew to list crews)")
                        } else if let Some(found) = crate::crew::find(&name) {
                            let what = match verb.as_str() {
                                "start" => "crew_start",
                                "stop" => "crew_stop",
                                _ => "crew_decide",
                            };
                            match crate::crew::act(&serde_json::json!({ "what": what, "crew": found.crew.id, "yes": true }), &folder, &[]) {
                                Ok(said) => said,
                                Err(e) => format!("Could not update crew: {e}"),
                            }
                        } else {
                            format!("No crew named \"{name}\". Send /crew to see your crews.")
                        }
                    }
                    _ => "Usage: /crew  ·  /crew start <name>  ·  /crew stop <name>  ·  /crew ok <name>".to_string(),
                };
                out.push(OutMsg::Text { peer: peer_s, text: reply });
                return out;
            }
            "schedule" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can manage scheduled tasks.".to_string(),
                    });
                    return out;
                }
                let folder = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.session.as_ref().map(|s| PathBuf::from(info(s).cwd)).or_else(|| p.folder_override.clone()))
                    .or_else(|| (!policy.folder.trim().is_empty()).then(|| PathBuf::from(policy.folder.trim())))
                    .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(PathBuf::from))
                    .unwrap_or_else(home_dir);
                let words: Vec<&str> = rest.split_whitespace().collect();
                let reply = match words.as_slice() {
                    [] | ["list"] => crate::schedule::describe(),
                    ["run", n] => match n.parse::<usize>().ok().map(crate::schedule::run_now) {
                        Some(Ok(j)) => format!("Triggered scheduled task #{n} ({}): {}", crate::schedule::describe_when(&j.when), j.task),
                        Some(Err(e)) => e,
                        None => "Usage: /schedule run <number>".to_string(),
                    },
                    ["remove" | "rm" | "delete", n] => match n.parse::<usize>().ok().map(crate::schedule::remove) {
                        Some(Ok(j)) => format!("Removed scheduled task #{n}: {}", j.task),
                        Some(Err(e)) => e,
                        None => "Usage: /schedule remove <number>".to_string(),
                    },
                    ["add", tail @ ..] => match crate::schedule::parse_when(tail) {
                        Ok((when, used)) => {
                            let task = tail[used..].join(" ");
                            let mode = self
                                .peers
                                .get(peer)
                                .and_then(|p| p.mode_override)
                                .unwrap_or_else(|| policy.parsed_permission_mode());
                            match crate::schedule::add(when, &folder, &task, mode) {
                                Ok(j) => format!(
                                    "Scheduled ({}) in {}:\n{}\n\n{}",
                                    crate::schedule::describe_when(&j.when),
                                    j.folder,
                                    j.task,
                                    crate::schedule::caution(j.mode)
                                ),
                                Err(e) => e,
                            }
                        }
                        Err(e) => e,
                    },
                    _ => "Usage: /schedule  ·  /schedule run <n>  ·  /schedule add <daily 09:00 | every 2h> <task>  ·  /schedule remove <n>".to_string(),
                };
                out.push(OutMsg::Text { peer: peer_s, text: reply });
                return out;
            }
            "status" => {
                let st = self.peers.get(peer);
                let line = match st.and_then(|p| p.session.as_ref()) {
                    None => {
                        let folder = st
                            .and_then(|p| p.folder_override.as_ref())
                            .map(|f| f.display().to_string())
                            .or_else(|| (!policy.folder.trim().is_empty()).then(|| policy.folder.clone()))
                            .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(str::to_string))
                            .unwrap_or_else(|| home_dir().display().to_string());
                        format!("No active session yet (send any message to start).\nFolder: {folder}")
                    }
                    Some(s) => {
                        let i = info(s);
                        let sh = s.shared.lock().unwrap();
                        let state = sh.current.state().cloned();
                        drop(sh);
                        let mut lines = vec![
                            if i.title.is_empty() { "(new session)".to_string() } else { i.title.clone() },
                            format!("Folder: {}", i.cwd),
                            format!(
                                "State:  {}",
                                if i.waiting { "waiting for your answer" } else if i.busy { "working" } else { "idle" }
                            ),
                        ];
                        if let Some(cs) = state {
                            let eff = cs.effort.as_deref().unwrap_or("default");
                            let short = cs.settings.as_ref().is_some_and(|x| x.short_replies);
                            lines.push(format!("Model:  {} (effort: {eff})", cs.model));
                            lines.push(format!(
                                "Mode:   {}  ·  short replies: {}",
                                cs.mode.label(),
                                if short { "ON" } else { "off" }
                            ));
                            if let Some(r) = &cs.repeat {
                                lines.push(format!("Repeat: round {} — {}", r.runs, crate::tools::clip(&r.prompt, 64)));
                            }
                        }
                        if let Some(last) = st.and_then(|p| p.steps.last()).filter(|_| i.busy) {
                            lines.push(format!("Step:   {}", last.0));
                        }
                        lines.join("\n")
                    }
                };
                out.push(OutMsg::Text { peer: peer_s, text: line });
                return out;
            }
            "pwd" => {
                let folder = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.session.as_ref().map(|s| info(s).cwd).or_else(|| p.folder_override.as_ref().map(|f| f.display().to_string())))
                    .or_else(|| (!policy.folder.trim().is_empty()).then(|| policy.folder.clone()))
                    .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(str::to_string))
                    .unwrap_or_else(|| home_dir().display().to_string());
                out.push(OutMsg::Text { peer: peer_s, text: format!("Active project folder:\n{folder}") });
                return out;
            }
            "diff" | "changes" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can inspect git diff.".to_string(),
                    });
                    return out;
                }
                let folder = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.session.as_ref().map(|s| PathBuf::from(info(s).cwd)).or_else(|| p.folder_override.clone()))
                    .or_else(|| (!policy.folder.trim().is_empty()).then(|| PathBuf::from(policy.folder.trim())))
                    .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(PathBuf::from))
                    .unwrap_or_else(home_dir);
                let report = git_diff_summary(folder).await;
                out.push(OutMsg::Text { peer: peer_s, text: report });
                return out;
            }
            "rename" => {
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "Start a session first before renaming it.".to_string() });
                    return out;
                };
                if rest.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "Usage: /rename <new title>".to_string() });
                    return out;
                }
                let title: String = rest.chars().take(80).collect();
                s.handle.send(Command::Rename(title.clone()));
                out.push(OutMsg::Text { peer: peer_s, text: format!("Renamed session to: {title}") });
                return out;
            }
            "cd" => {
                if !is_owner {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Only the owner's primary/self chat can change the active project folder.".to_string(),
                    });
                    return out;
                }
                if rest.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "Usage: /cd <folder path>  (or /pwd to see the current folder)".to_string() });
                    return out;
                }
                let base = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.folder_override.clone().or_else(|| p.session.as_ref().map(|s| PathBuf::from(info(s).cwd))))
                    .or_else(|| (!policy.folder.trim().is_empty()).then(|| PathBuf::from(policy.folder.trim())))
                    .or_else(|| fallback_folder.filter(|f| !f.trim().is_empty()).map(PathBuf::from))
                    .unwrap_or_else(home_dir);
                let expanded = if let Some(sub) = rest.strip_prefix("~/").or_else(|| rest.strip_prefix("~\\")) {
                    dirs::home_dir().unwrap_or_else(home_dir).join(sub)
                } else if rest == "~" {
                    dirs::home_dir().unwrap_or_else(home_dir)
                } else {
                    let p = PathBuf::from(&rest);
                    if p.is_absolute() { p } else { base.join(p) }
                };
                if !expanded.is_dir() {
                    out.push(OutMsg::Text { peer: peer_s, text: format!("Folder does not exist: {}", expanded.display()) });
                    return out;
                }
                let canonical = std::fs::canonicalize(&expanded).unwrap_or(expanded);
                let shown = canonical.display().to_string();
                let shown_clean = shown.strip_prefix(r"\\?\").unwrap_or(&shown).to_string();
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                if let Some(f) = st.forwarder.take() {
                    f.abort();
                }
                st.session = None;
                st.busy = false;
                st.pending_perm = None;
                st.pending_question = None;
                st.steps.clear();
                st.queued.clear();
                st.history_session = None;
                st.folder_override = Some(PathBuf::from(&shown_clean));
                self.persist_peer(peer);
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("Switched active folder to:\n{shown_clean}\n\nNext message starts a fresh session there."),
                });
                return out;
            }
            "model" => {
                let existing = self.peers.get(peer).and_then(|p| p.session.clone());
                let (models, current_model) = if let Some(s) = &existing {
                    let ms = s.startup.lock().unwrap().models.clone();
                    let cur = s.shared.lock().unwrap().current.state().map(|x| x.model.clone()).unwrap_or_default();
                    (ms, cur)
                } else {
                    let mut ms = Vec::new();
                    crate::providers::extend(&mut ms, true);
                    crate::local::extend(&mut ms, true);
                    crate::subscriptions::extend(&mut ms);
                    let cur = self
                        .peers
                        .get(peer)
                        .and_then(|p| p.model_override.clone())
                        .or_else(|| Settings::for_new_session().model_main)
                        .unwrap_or_else(|| "(default)".to_string());
                    (ms, cur)
                };
                if rest.is_empty() {
                    if models.is_empty() {
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!("Current model: {current_model}\nSend a message first (or `/model <id>`) to load your full model list."),
                        });
                        return out;
                    }
                    let mut lines = vec![format!("Current model: {current_model}\n")];
                    for (idx, m) in models.iter().take(25).enumerate() {
                        let mark = if m.id == current_model { "✓ " } else { "" };
                        let label = if m.name.is_empty() { &m.id } else { &m.name };
                        lines.push(format!("{}. {mark}{label}  ({})", idx + 1, m.id));
                    }
                    if models.len() > 25 {
                        lines.push(format!("...and {} more (search by ID or name).", models.len() - 25));
                    }
                    lines.push("\nSwitch with: /model <number | id | name>".to_string());
                    out.push(OutMsg::Text { peer: peer_s, text: lines.join("\n") });
                    return out;
                }
                let q_low = rest.to_lowercase();
                let picked = rest
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1).and_then(|i| models.get(i)))
                    .or_else(|| models.iter().find(|m| m.id.eq_ignore_ascii_case(&rest) || m.name.eq_ignore_ascii_case(&rest)))
                    .or_else(|| models.iter().find(|m| m.id.to_lowercase().contains(&q_low) || m.name.to_lowercase().contains(&q_low)));
                let chosen_id = match picked {
                    Some(m) => m.id.clone(),
                    None if existing.is_none() => rest.clone(),
                    None => {
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!("No model matching \"{rest}\". Send /model to see your available models."),
                        });
                        return out;
                    }
                };
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                st.model_override = Some(chosen_id.clone());
                if let Some(s) = &st.session {
                    s.handle.send(Command::SetModel(chosen_id.clone()));
                }
                self.persist_peer(peer);
                out.push(OutMsg::Text { peer: peer_s, text: format!("Model switched to: {chosen_id}") });
                return out;
            }
            "effort" => {
                let existing = self.peers.get(peer).and_then(|p| p.session.clone());
                let (levels, current_effort, cur_model) = if let Some(s) = &existing {
                    let cur_state = s.shared.lock().unwrap().current.state().cloned();
                    let cur_m = cur_state.as_ref().map(|x| x.model.clone()).unwrap_or_default();
                    let cur_e = cur_state.and_then(|x| x.effort);
                    let lvls = s
                        .startup
                        .lock()
                        .unwrap()
                        .models
                        .iter()
                        .find(|m| m.id == cur_m)
                        .map(|m| m.effort_levels.iter().map(|l| l.id.clone()).collect::<Vec<_>>())
                        .unwrap_or_default();
                    (lvls, cur_e, cur_m)
                } else {
                    (Vec::new(), self.peers.get(peer).and_then(|p| p.effort_override.clone()).flatten(), String::new())
                };
                if rest.is_empty() {
                    let avail = if levels.is_empty() {
                        "low, medium, high, max, default".to_string()
                    } else {
                        format!("{}, default", levels.join(", "))
                    };
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: format!(
                            "Thinking effort: {}{}\nAvailable: {avail}\nSet with: /effort <level>",
                            current_effort.as_deref().unwrap_or("default"),
                            if cur_model.is_empty() { String::new() } else { format!(" (on {cur_model})") }
                        ),
                    });
                    return out;
                }
                let clean = rest.to_lowercase();
                let next = if matches!(clean.as_str(), "default" | "none" | "off") {
                    None
                } else {
                    if !levels.is_empty() && !levels.iter().any(|l| l.eq_ignore_ascii_case(&clean)) {
                        out.push(OutMsg::Text {
                            peer: peer_s,
                            text: format!("Effort \"{rest}\" is not available on {cur_model}. Options: {}, default", levels.join(", ")),
                        });
                        return out;
                    }
                    Some(clean)
                };
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                st.effort_override = Some(next.clone());
                if let Some(s) = &st.session {
                    s.handle.send(Command::SetEffort(next.clone()));
                }
                self.persist_peer(peer);
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("Thinking effort set to: {}", next.as_deref().unwrap_or("default")),
                });
                return out;
            }
            "short" => {
                let current_short = self
                    .peers
                    .get(peer)
                    .and_then(|p| {
                        p.session
                            .as_ref()
                            .and_then(|s| s.shared.lock().unwrap().current.state().and_then(|st| st.settings.as_ref().map(|x| x.short_replies)))
                            .or(p.short_override)
                    })
                    .unwrap_or_else(|| Settings::for_new_session().short_replies);
                let next = match rest.to_lowercase().as_str() {
                    "" => !current_short,
                    "on" | "true" | "yes" | "1" => true,
                    "off" | "false" | "no" | "0" => false,
                    _ => {
                        out.push(OutMsg::Text { peer: peer_s, text: "Usage: /short, /short on, or /short off".to_string() });
                        return out;
                    }
                };
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                st.short_override = Some(next);
                if let Some(s) = &st.session {
                    let (mut sess_settings, next_rev) = {
                        let sh = s.shared.lock().unwrap();
                        let cur = sh.current.state();
                        let base = cur
                            .and_then(|c| c.settings.as_deref().cloned())
                            .unwrap_or_else(|| Settings::for_new_session().session_part());
                        let rev = cur.map(|c| c.settings_rev + 1).unwrap_or(1);
                        (base, rev)
                    };
                    sess_settings.short_replies = next;
                    s.handle.send(Command::Settings { rev: next_rev, settings: Box::new(sess_settings) });
                }
                self.persist_peer(peer);
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: if next {
                        "Short replies ON — final answers will stay brief and easy to scan on mobile.".to_string()
                    } else {
                        "Short replies OFF — back to full detailed responses.".to_string()
                    },
                });
                return out;
            }
            "repeat" => {
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "Start a session first by sending a task, then use /repeat <prompt> or /repeat off.".to_string() });
                    return out;
                };
                let low = rest.to_lowercase();
                if rest.is_empty() {
                    let active = s.shared.lock().unwrap().current.state().and_then(|x| x.repeat.clone());
                    let msg = match active {
                        Some(r) => format!("Repeat prompt is ON (round {}): {}\nTurn off with /repeat off", r.runs, r.prompt),
                        None => "Repeat prompt is off. Arm one with: /repeat <prompt>".to_string(),
                    };
                    out.push(OutMsg::Text { peer: peer_s, text: msg });
                    return out;
                }
                if matches!(low.as_str(), "off" | "stop" | "cancel" | "clear") {
                    s.handle.send(Command::RepeatStop);
                    out.push(OutMsg::Text { peer: peer_s, text: "Repeat prompt turned off.".to_string() });
                    return out;
                }
                let busy = s.shared.lock().unwrap().busy;
                s.handle.send(Command::RepeatSet {
                    prompt: rest.clone(),
                    max_runs: None,
                    start_now: !busy,
                });
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: if busy {
                        format!("Repeat prompt armed (will re-run after this turn finishes): {rest}\nTurn off anytime with /repeat off.")
                    } else {
                        format!("Repeat prompt started: {rest}\nTurn off anytime with /repeat off.")
                    },
                });
                return out;
            }
            "cost" => {
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "No active session yet.".to_string() });
                    return out;
                };
                let totals = s.shared.lock().unwrap().current.usage().cloned().unwrap_or_default();
                let cached = if totals.input_tokens > 0 {
                    totals.cached_tokens as f64 / totals.input_tokens as f64 * 100.0
                } else {
                    0.0
                };
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!(
                        "This session: ${:.4} across {} request{} ({} tokens in, {} out, {:.0}% cache hit).",
                        totals.value_usd,
                        totals.requests,
                        if totals.requests == 1 { "" } else { "s" },
                        totals.input_tokens,
                        totals.output_tokens,
                        cached
                    ),
                });
                return out;
            }
            "undo" => {
                if !is_owner {
                    out.push(OutMsg::Text { peer: peer_s, text: "Only the owner's primary/self chat can undo file changes.".to_string() });
                    return out;
                }
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "No active session to undo.".to_string() });
                    return out;
                };
                if s.shared.lock().unwrap().busy {
                    out.push(OutMsg::Text { peer: peer_s, text: "Stop the current task first (/stop), then run /undo.".to_string() });
                    return out;
                }
                let cps = s.shared.lock().unwrap().current.checkpoints();
                let Some(latest) = cps.last() else {
                    out.push(OutMsg::Text { peer: peer_s, text: "Nothing to undo yet.".to_string() });
                    return out;
                };
                s.handle.send(Command::Rewind(latest.id));
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("Undoing last turn ({} file{}): {}", latest.files, if latest.files == 1 { "" } else { "s" }, latest.label),
                });
                return out;
            }
            "rewind" => {
                if !is_owner {
                    out.push(OutMsg::Text { peer: peer_s, text: "Only the owner's primary/self chat can rewind files.".to_string() });
                    return out;
                }
                let Some(s) = self.peers.get(peer).and_then(|p| p.session.clone()) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "No active session to rewind.".to_string() });
                    return out;
                };
                if s.shared.lock().unwrap().busy {
                    out.push(OutMsg::Text { peer: peer_s, text: "Stop the current task first (/stop), then rewind.".to_string() });
                    return out;
                }
                let cps = s.shared.lock().unwrap().current.checkpoints();
                if cps.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "Nothing to rewind yet.".to_string() });
                    return out;
                }
                let rev: Vec<_> = cps.into_iter().rev().collect();
                if rest.is_empty() {
                    let mut lines = vec!["Rewind checkpoints (newest first):".to_string()];
                    for (idx, cp) in rev.iter().take(10).enumerate() {
                        lines.push(format!("{}. Before: {} ({} file{})", idx + 1, crate::tools::clip(&cp.label, 52), cp.files, if cp.files == 1 { "" } else { "s" }));
                    }
                    lines.push("\nRewind with: /rewind <number>".to_string());
                    out.push(OutMsg::Text { peer: peer_s, text: lines.join("\n") });
                    return out;
                }
                let Some(chosen) = rest.parse::<usize>().ok().and_then(|n| n.checked_sub(1).and_then(|i| rev.get(i))) else {
                    out.push(OutMsg::Text { peer: peer_s, text: "Send /rewind to see checkpoint numbers, then /rewind <number>.".to_string() });
                    return out;
                };
                s.handle.send(Command::Rewind(chosen.id));
                out.push(OutMsg::Text { peer: peer_s, text: format!("Rewinding to before: {}", chosen.label) });
                return out;
            }
            "mode" => {
                let requested = match rest.to_lowercase().as_str() {
                    "ask" => Some(PermissionMode::Ask),
                    "auto-edit" | "autoedit" | "edit" => Some(PermissionMode::AutoEdit),
                    "plan" => Some(PermissionMode::Plan),
                    "full" => Some(PermissionMode::Full),
                    _ => None,
                };
                let Some(m) = requested else {
                    out.push(OutMsg::Text { peer: peer_s, text: "Usage: /mode plan | ask | auto-edit | full".to_string() });
                    return out;
                };
                let ceiling = policy.parsed_permission_mode();
                if !is_owner && mode_rank(m) > mode_rank(ceiling) {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: format!(
                            "Cannot raise mode to {} here (this channel is capped at {}). Change the default permission mode in LS Code → Channels.",
                            m.label(),
                            ceiling.label()
                        ),
                    });
                    return out;
                }
                let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
                st.mode_override = Some(m);
                if let Some(s) = &st.session {
                    s.handle.send(Command::SetMode(m));
                }
                self.persist_peer(peer);
                out.push(OutMsg::Text { peer: peer_s, text: format!("Permission mode set to: {}", m.label()) });
                return out;
            }
            "new" => {
                if let Some(st) = self.peers.get_mut(peer) {
                    if let Some(f) = st.forwarder.take() {
                        f.abort();
                    }
                    st.session = None;
                    st.busy = false;
                    st.pending_perm = None;
                    st.pending_question = None;
                    st.queued.clear();
                    st.history_session = None;
                }
                self.persist_peer(peer);
                if rest.is_empty() {
                    out.push(OutMsg::Text { peer: peer_s, text: "Fresh conversation. Send your next message.".to_string() });
                    return out;
                }
            }
            "goal" if rest.is_empty() => {
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: "Say what to achieve: /goal <text>\n/stop pauses a running goal, and /goal resume carries on.".to_string(),
                });
                return out;
            }
            "" | "goal" => {}
            _ => {
                out.push(OutMsg::Text { peer: peer_s, text: format!("Unknown command /{cmd}.\n\n{HELP}") });
                return out;
            }
        }

        // Answer a pending AI question (supports either option number `1`..`5` or free-text reply).
        if cmd.is_empty() {
            if let Some((sid, qid, opts)) = self.peers.get(peer).and_then(|st| st.pending_question.clone()) {
                let answer_text = rest
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1).and_then(|i| opts.get(i)).cloned())
                    .unwrap_or_else(|| rest.clone());
                if let Some(st) = self.peers.get_mut(peer) {
                    st.pending_question = None;
                }
                if let Some(s) = sessions.lock().unwrap().get(&sid).cloned() {
                    let still_open = {
                        let mut sh = s.shared.lock().unwrap();
                        let open = sh.pending == Some(qid);
                        if open {
                            sh.pending = None;
                            sh.last_active = Instant::now();
                        }
                        open
                    };
                    if still_open {
                        s.handle.send(Command::Answer { id: qid, text: answer_text });
                        return out;
                    }
                    out.push(OutMsg::Text { peer: peer_s, text: "That question was already answered.".to_string() });
                    return out;
                }
            }
        }

        if let Some(st) = self.peers.get_mut(peer) {
            if st.busy {
                if cmd == "goal" {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "A task is already running. Send /stop first to start a new /goal.".to_string(),
                    });
                    return out;
                }
                if st.queued.len() >= 5 {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: "Queue is full (5 pending follow-ups). Send /stop to cancel, or wait for the current task.".to_string(),
                    });
                    return out;
                }
                st.queued.push_back(rest);
                let pos = st.queued.len();
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("Queued follow-up (#{pos}) — will run automatically right after this task finishes. Send /stop to cancel."),
                });
                return out;
            }
        }

        let gone = self
            .peers
            .get(peer)
            .and_then(|st| st.session.as_ref())
            .map(|s| s.shared.lock().unwrap().ended || !sessions.lock().unwrap().contains_key(&s.id))
            .unwrap_or(true);

        if gone {
            let folder = self
                .peers
                .get(peer)
                .and_then(|st| st.folder_override.clone())
                .unwrap_or_else(|| {
                    let folder_str = if !policy.folder.trim().is_empty() {
                        policy.folder.trim()
                    } else {
                        fallback_folder.unwrap_or("").trim()
                    };
                    if folder_str.is_empty() { home_dir() } else { PathBuf::from(folder_str) }
                });
            if !folder.is_dir() {
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("The workspace folder {} does not exist. Update it with /cd <folder> or in LS Code → Channels.", folder.display()),
                });
                return out;
            }
            let mut settings = Settings::for_new_session();
            let chosen_mode = self
                .peers
                .get(peer)
                .and_then(|st| st.mode_override)
                .unwrap_or_else(|| policy.parsed_permission_mode());
            let ceiling = policy.parsed_permission_mode();
            settings.permission_mode = if !is_owner && mode_rank(chosen_mode) > mode_rank(ceiling) {
                ceiling
            } else {
                chosen_mode
            };
            if let Some(st) = self.peers.get(peer) {
                if let Some(m) = &st.model_override {
                    settings.model_main = Some(m.clone());
                }
                if let Some(e) = &st.effort_override {
                    settings.effort = e.clone();
                }
                if let Some(sh) = st.short_override {
                    settings.short_replies = sh;
                }
            }
            let resume_sid = self
                .peers
                .get(peer)
                .and_then(|st| st.history_session.clone())
                .filter(|sid| crate::history::info(sid).is_some());
            match crate::daemon::new_session(sessions, folder, settings).await {
                Ok(s) => {
                    if let Some(ref sid) = resume_sid {
                        self.switch_to_resuming(peer, s.clone(), sid.clone());
                        s.handle.send(Command::Resume(sid.clone()));
                    } else {
                        self.switch_to(peer, s);
                    }
                }
                Err(e) => {
                    out.push(OutMsg::Text { peer: peer_s, text: format!("Could not start a session: {e}") });
                    return out;
                }
            }
        }

        let Some(st) = self.peers.get_mut(peer) else { return out };
        let Some(session) = st.session.clone() else { return out };
        session.shared.lock().unwrap().last_active = Instant::now();
        st.busy = true;
        st.answer.clear();
        st.last_typing = Instant::now();
        st.last_active = Instant::now();
        out.push(OutMsg::Typing { peer: peer_s, on: true });

        if cmd == "goal" && matches!(rest.to_lowercase().as_str(), "resume" | "continue") {
            st.mine.push_back("/goal resume".to_string());
            session.handle.send(Command::GoalResume);
        } else if cmd == "goal" {
            st.mine.push_back(format!("/goal {rest}"));
            session.handle.send(Command::Goal(rest));
        } else {
            st.mine.push_back(rest.clone());
            session.handle.send(Command::Submit(rest));
        }
        if st.mine.len() > 24 {
            st.mine.pop_front();
        }
        out
    }

    /// Processes a session event forwarded from the daemon and returns any messages to emit to the channel.
    pub fn handle_event(&mut self, peer: &str, sid: &str, ev: Event) -> Vec<OutMsg> {
        let mut out = Vec::new();
        let Some(st) = self.peers.get_mut(peer) else { return out };
        if st.session.as_ref().map(|s| s.id.as_str()) != Some(sid) {
            return out;
        }
        st.last_active = Instant::now();
        let peer_s = peer.to_string();
        let mut persist_sid = false;
        match ev {
            Event::Cleared => {
                if st.resuming_id.is_some() {
                    // Our own `/resume` or restart auto-resume is replaying saved transcript events — suppress them!
                    st.replaying = true;
                    st.answer.clear();
                    st.steps.clear();
                    st.pending_perm = None;
                    st.pending_question = None;
                } else {
                    // Another client (e.g. LS Code Desktop) cleared or switched this shared session to a
                    // different conversation. Detach cleanly so Desktop browsing NEVER spams or hijacks
                    // this WhatsApp/Telegram chat's saved conversation!
                    if let Some(old) = st.forwarder.take() {
                        old.abort();
                    }
                    st.session = None;
                    st.busy = false;
                    st.replaying = false;
                    st.answer.clear();
                    st.steps.clear();
                    st.pending_perm = None;
                    st.pending_question = None;
                }
                return out;
            }
            Event::State(s) => {
                if let Some(ref want) = st.resuming_id {
                    if s.session == *want {
                        st.resuming_id = None;
                        st.replaying = false;
                    }
                } else {
                    st.replaying = false;
                    if !s.session.is_empty() && st.history_session.as_deref() != Some(s.session.as_str()) {
                        st.history_session = Some(s.session);
                        persist_sid = true;
                    }
                }
            }
            Event::TurnStarted => {
                st.replaying = false;
                st.resuming_id = None;
                st.busy = true;
                st.answer.clear();
                st.steps.clear();
                st.turn_started = Instant::now();
                st.last_progress = None;
            }
            // While replaying historical transcript events during `/resume` or auto-resume, never emit to the channel!
            _ if st.replaying => {}
            Event::UserMessage(t) => {
                // Consume our own tracked prompt without ever echoing `(from your computer)` or internal
                // `[Voice note transcript]` wrappers back into WhatsApp/Telegram!
                if let Some(pos) = st.mine.iter().position(|m| m == &t) {
                    st.mine.remove(pos);
                }
            }
            Event::Text(t) if st.busy => st.answer.push_str(&t),
            Event::ToolStarted { summary, .. } if st.busy => {
                st.answer.clear();
                st.steps.push((summary, None));
                if st.steps.len() > 24 {
                    st.steps.remove(0);
                }
                let due = st
                    .last_progress
                    .map(|t| t.elapsed() >= Duration::from_millis(2200))
                    .unwrap_or(true);
                if due {
                    st.last_progress = Some(Instant::now());
                    out.push(OutMsg::Progress { peer: peer_s, text: st.format_progress() });
                }
            }
            Event::ToolFinished { ok, .. } if st.busy => {
                if let Some(last) = st.steps.iter_mut().rev().find(|(_, done)| done.is_none()) {
                    last.1 = Some(ok);
                }
                if st.last_progress.is_some_and(|t| t.elapsed() >= Duration::from_millis(2800)) {
                    st.last_progress = Some(Instant::now());
                    out.push(OutMsg::Progress { peer: peer_s, text: st.format_progress() });
                }
            }
            Event::PermissionNeeded { id, summary, detail, access, guarded, .. } => {
                let allow_always = !guarded && !summary.contains("  ·  Careful: ") && !matches!(access, Access::Schedule);
                st.pending_perm = Some((sid.to_string(), id, allow_always));
                out.push(OutMsg::Permission {
                    peer: peer_s,
                    session_id: sid.to_string(),
                    perm_id: id,
                    title: permission_title(&access).to_string(),
                    summary,
                    detail: detail.map(|d| crate::tools::clip(&d, 1400)).unwrap_or_default(),
                    allow_always,
                });
            }
            Event::PermissionOver { id } => {
                if st.pending_perm.as_ref().map(|(_, pid, _)| *pid) == Some(id) {
                    st.pending_perm = None;
                }
                if st.pending_question.as_ref().map(|(_, qid, _)| *qid) == Some(id) {
                    st.pending_question = None;
                }
            }
            Event::Question { id, question, options } => {
                st.pending_question = Some((sid.to_string(), id, options.clone()));
                out.push(OutMsg::Question {
                    peer: peer_s,
                    session_id: sid.to_string(),
                    qid: id,
                    question,
                    options,
                });
            }
            Event::GoalReview { id, criteria } => {
                st.pending_perm = Some((sid.to_string(), id, false));
                out.push(OutMsg::GoalReview {
                    peer: peer_s,
                    session_id: sid.to_string(),
                    perm_id: id,
                    criteria,
                });
            }
            Event::Judge { approved, round, text, from_report } if st.busy => {
                let head = if approved {
                    format!("Judge, round {round}: approved.")
                } else if from_report {
                    format!("Judge read the report before round {round}: not finished yet.")
                } else {
                    format!("Judge, round {round}: not finished yet.")
                };
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("{head}\n{}", crate::tools::clip(&text, 600)),
                });
            }
            Event::Notice(t) if st.busy => {
                // Skip desktop/CLI startup banners (MCP connection counts, promo banners, daemon notices)
                // so WhatsApp/Telegram chats stay clean and conversational.
                let trim = t.trim();
                let is_startup_banner = trim.starts_with("MCP servers connected:")
                    || trim.starts_with("MCP server \"")
                    || trim.starts_with("Skills loaded:")
                    || trim.starts_with("Resumed the session from ")
                    || trim.starts_with("The background service is still ")
                    || trim.contains("is free in LS Code right now");
                if !trim.is_empty() && !is_startup_banner {
                    out.push(OutMsg::Text { peer: peer_s, text: crate::tools::clip(trim, 800) });
                }
            }
            Event::Error(e) if st.busy => {
                let trim = e.trim();
                // Suppress background MCP startup/connectivity warnings so WhatsApp chats stay clean.
                let is_mcp_noise = trim.starts_with("MCP server \"")
                    || trim.contains("is not available: could not reach the server");
                if !trim.is_empty() && !is_mcp_noise {
                    out.push(OutMsg::Text { peer: peer_s, text: format!("Problem: {}", crate::tools::clip(trim, 800)) });
                }
            }
            Event::TurnFinished(end) if st.busy => {
                st.busy = false;
                st.pending_perm = None;
                st.pending_question = None;
                st.steps.clear();
                st.last_progress = None;
                let answer = std::mem::take(&mut st.answer);
                let answer = answer.trim();
                let mut text = match end {
                    TurnEnd::Done if answer.is_empty() => "Done.".to_string(),
                    TurnEnd::Done => answer.to_string(),
                    TurnEnd::Cancelled => "Stopped.".to_string(),
                    TurnEnd::BudgetReached => format!("{answer}\n\nStopped: the task reached its budget.").trim().to_string(),
                    TurnEnd::Failed if answer.is_empty() => "The task did not finish.".to_string(),
                    TurnEnd::Failed => answer.to_string(),
                };
                // Auto-dispatch next queued follow-up on clean completion; clear queue on cancel/failure/budget.
                let next_queued = if matches!(end, TurnEnd::Done) {
                    st.queued.pop_front()
                } else {
                    let dropped = st.queued.len();
                    st.queued.clear();
                    if dropped > 0 && !matches!(end, TurnEnd::Cancelled) {
                        text.push_str(&format!("\n\n({dropped} queued follow-up{} cancelled.)", if dropped == 1 { "" } else { "s" }));
                    }
                    None
                };
                if let (Some(next_prompt), Some(session)) = (next_queued, st.session.clone()) {
                    out.push(OutMsg::Answer { peer: peer_s.clone(), text });
                    st.busy = true;
                    st.answer.clear();
                    st.turn_started = Instant::now();
                    st.last_typing = Instant::now();
                    st.mine.push_back(next_prompt.clone());
                    if st.mine.len() > 24 {
                        st.mine.pop_front();
                    }
                    session.shared.lock().unwrap().last_active = Instant::now();
                    session.handle.send(Command::Submit(next_prompt.clone()));
                    out.push(OutMsg::Typing { peer: peer_s.clone(), on: true });
                    out.push(OutMsg::Progress {
                        peer: peer_s,
                        text: format!("Running queued follow-up: {}", crate::tools::clip(&next_prompt, 72)),
                    });
                } else {
                    out.push(OutMsg::Typing { peer: peer_s.clone(), on: false });
                    out.push(OutMsg::Answer { peer: peer_s, text });
                }
            }
            _ => {}
        }
        if persist_sid {
            self.persist_peer(peer);
        }
        out
    }
}

/// Formats an `OutMsg::Permission` / `Question` / `GoalReview` as clean plain text for channels
/// without native buttons (WhatsApp, Matrix, Mattermost, Signal).
pub fn format_text_prompt(msg: &OutMsg) -> Option<String> {
    match msg {
        OutMsg::Text { text, .. } | OutMsg::Answer { text, .. } => Some(text.clone()),
        OutMsg::Permission { title, summary, detail, allow_always, .. } => {
            let det = if detail.is_empty() { String::new() } else { format!("\n\n{detail}") };
            let reply_hint = if *allow_always {
                "\n\nReply: yes · always · no"
            } else {
                "\n\nReply: yes · no"
            };
            Some(format!("{title}\n{summary}{det}{reply_hint}"))
        }
        OutMsg::Question { question, options, .. } => {
            let mut s = format!("{question}\n");
            for (i, o) in options.iter().enumerate() {
                s.push_str(&format!("\n{}. {o}", i + 1));
            }
            s.push_str("\n\nReply with a number or type your own answer.");
            Some(s)
        }
        OutMsg::GoalReview { criteria, .. } => {
            let list: String = criteria.iter().map(|c| format!("- {c}\n")).collect();
            Some(format!("The goal counts as finished when a judge confirms all of this:\n{list}\nReply: yes (to start) · no (to cancel)"))
        }
        OutMsg::Typing { .. } | OutMsg::Progress { .. } => None,
    }
}

/// Runs a fast, silent `git status --short` + `git diff --stat` in `folder` for mobile `/diff` (zero LLM tokens).
async fn git_diff_summary(folder: PathBuf) -> String {
    use crate::proc::Quiet;
    use std::process::Stdio;
    if !folder.is_dir() {
        return format!("Folder does not exist: {}", folder.display());
    }
    let dir_for_status = folder.clone();
    let status_out = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("git")
            .args(["status", "--short", "--branch"])
            .current_dir(&dir_for_status)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .quiet()
            .output(),
    )
    .await;
    let Ok(Ok(st)) = status_out else {
        return format!("Could not run git in {}.", folder.display());
    };
    if !st.status.success() {
        return format!("Not a git repository: {}", folder.display());
    }
    let st_txt = String::from_utf8_lossy(&st.stdout).trim().to_string();
    let diff_out = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("git")
            .args(["diff", "--stat"])
            .current_dir(&folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .quiet()
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .unwrap_or_default();

    let mut lines = vec![format!("Git status ({}):", folder.display())];
    if st_txt.lines().count() <= 1 {
        lines.push(format!("{st_txt}\nWorking tree clean."));
    } else {
        lines.push(format!("```\n{}\n```", crate::tools::clip(&st_txt, 1400)));
        if !diff_out.is_empty() {
            lines.push(format!("Diff stat:\n```\n{}\n```", crate::tools::clip(&diff_out, 1400)));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn chat_commands_enforce_owner_boundaries_and_track_overrides() {
        let home = std::env::temp_dir().join(format!("lscode-chat-cmd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let mut bridge = PeerBridge::new();
        let policy = ChannelPolicy::default();
        let tmp = std::env::temp_dir();

        // Non-owner cannot /cd, /rewind, /crew, or /schedule
        let outs = rt.block_on(bridge.handle_message(&sessions, "guest", &format!("/cd {}", tmp.display()), &policy, None, false));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Only the owner")));

        let outs = rt.block_on(bridge.handle_message(&sessions, "guest", "/rewind", &policy, None, false));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Only the owner")));

        let outs = rt.block_on(bridge.handle_message(&sessions, "guest", "/crew", &policy, None, false));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Only the owner")));

        let outs = rt.block_on(bridge.handle_message(&sessions, "guest", "/schedule", &policy, None, false));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Only the owner")));

        // Owner can /cd to a real folder and /pwd reports it
        let outs = rt.block_on(bridge.handle_message(&sessions, "owner", &format!("/cd {}", tmp.display()), &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Switched active folder")));

        let outs = rt.block_on(bridge.handle_message(&sessions, "owner", "/pwd", &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Active project folder")));

        // /short on/off, /effort high, /model <id> store per-peer overrides cleanly
        let outs = rt.block_on(bridge.handle_message(&sessions, "owner", "/short on", &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Short replies ON")));
        assert_eq!(bridge.peers["owner"].short_override, Some(true));

        let outs = rt.block_on(bridge.handle_message(&sessions, "owner", "/effort high", &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("high")));
        assert_eq!(bridge.peers["owner"].effort_override, Some(Some("high".to_string())));

        let outs = rt.block_on(bridge.handle_message(&sessions, "owner", "/model ls-coder", &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("ls-coder")));
        assert_eq!(bridge.peers["owner"].model_override.as_deref(), Some("ls-coder"));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn live_progress_card_tracks_running_and_completed_steps() {
        let mut st = PeerState::new();
        st.steps.push(("Read src/main.rs".into(), Some(true)));
        st.steps.push(("Run cargo test".into(), None));
        let card = st.format_progress();
        assert!(card.contains("2 steps") && card.contains("✓ Read src/main.rs") && card.contains("▸ Run cargo test"), "{card}");
    }

    #[test]
    fn busy_peer_queues_followups_and_stop_clears_queue() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let mut bridge = PeerBridge::new();
        let policy = ChannelPolicy::default();

        let st = bridge.peers.entry("p1".to_string()).or_insert_with(PeerState::new);
        st.busy = true;

        let outs = rt.block_on(bridge.handle_message(&sessions, "p1", "Also push to github", &policy, None, true));
        assert!(matches!(outs.first(), Some(OutMsg::Text { text, .. }) if text.contains("Queued follow-up (#1)")));
        let outs2 = rt.block_on(bridge.handle_message(&sessions, "p1", "And run clippy", &policy, None, true));
        assert!(matches!(outs2.first(), Some(OutMsg::Text { text, .. }) if text.contains("Queued follow-up (#2)")));
        assert_eq!(bridge.peers["p1"].queued.len(), 2);

        let stopped = rt.block_on(bridge.handle_message(&sessions, "p1", "/stop", &policy, None, true));
        assert!(matches!(stopped.first(), Some(OutMsg::Text { text, .. }) if text.contains("Cleared 2 queued")));
        assert!(bridge.peers["p1"].queued.is_empty());
    }

    #[test]
    fn peer_preferences_and_history_id_persist_across_bridge_restarts() {
        let home = std::env::temp_dir().join(format!("lscode-peer-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let policy = ChannelPolicy::default();

        let mut b1 = PeerBridge::for_channel("whatsapp");
        let _ = rt.block_on(b1.handle_message(&sessions, "15551234", &format!("/cd {}", home.display()), &policy, None, true));
        let _ = rt.block_on(b1.handle_message(&sessions, "15551234", "/model claude-sonnet", &policy, None, true));
        let _ = rt.block_on(b1.handle_message(&sessions, "15551234", "/effort high", &policy, None, true));
        let _ = rt.block_on(b1.handle_message(&sessions, "15551234", "/short on", &policy, None, true));
        b1.peers.get_mut("15551234").unwrap().history_session = Some("s_prev_99".into());
        b1.persist_peer("15551234");
        drop(b1);

        // Brand-new PeerBridge (simulating daemon restart) restores all overrides + history_session!
        let mut b2 = PeerBridge::for_channel("whatsapp");
        b2.ensure_peer_loaded("15551234");
        let st = b2.peers.get("15551234").expect("saved peer should hydrate");
        assert_eq!(st.model_override.as_deref(), Some("claude-sonnet"));
        assert_eq!(st.effort_override, Some(Some("high".to_string())));
        assert_eq!(st.short_override, Some(true));
        assert_eq!(st.history_session.as_deref(), Some("s_prev_99"));
        assert!(st.folder_override.is_some());

        // `/new` clears history_session while preserving model/short/folder overrides!
        let _ = rt.block_on(b2.handle_message(&sessions, "15551234", "/new", &policy, None, true));
        let mut b3 = PeerBridge::for_channel("whatsapp");
        b3.ensure_peer_loaded("15551234");
        let st3 = b3.peers.get("15551234").unwrap();
        assert_eq!(st3.history_session, None);
        assert_eq!(st3.model_override.as_deref(), Some("claude-sonnet"));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn chunks_keeps_markdown_code_fences_balanced_across_splits() {
        let mut big = String::from("Intro line\n```rust\n");
        for i in 0..12 {
            big.push_str(&format!("let value_{i} = compute_something({i});\n"));
        }
        big.push_str("```\nAfter code.");

        let parts = chunks(&big, 120);
        assert!(parts.len() >= 3, "expected multiple chunks, got {}", parts.len());
        for (idx, p) in parts.iter().enumerate() {
            let fences = p.lines().filter(|l| l.trim_start().starts_with("```")).count();
            assert_eq!(fences % 2, 0, "chunk {idx} has unbalanced code fences:\n{p}");
        }
        assert!(parts[0].contains("```rust") && parts[0].trim_end().ends_with("```"));
        assert!(parts[1].starts_with("```rust\n"));
        assert!(parts.last().unwrap().contains("After code."));

        // 4-backtick fence containing 3-backtick inner code must close/reopen with 4 backticks!
        let mut big4 = String::from("Intro\n````markdown\n```bash\necho 1\n```\n");
        for i in 0..8 {
            big4.push_str(&format!("Paragraph line {i} with enough words to force chunking.\n"));
        }
        big4.push_str("````\nTail prose.");
        let parts4 = chunks(&big4, 140);
        assert!(parts4.len() >= 2, "{parts4:#?}");
        assert!(parts4[0].trim_end().ends_with("````"), "must close with matching 4-backtick fence:\n{}", parts4[0]);
        assert!(parts4[1].starts_with("````markdown\n"), "must reopen with exact outer fence:\n{}", parts4[1]);
        assert!(parts4.last().unwrap().contains("Tail prose."));
    }

    #[test]
    fn resume_replay_and_desktop_switch_never_spam_channel() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _guard = rt.enter();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let (handle, _cmd_rx) = crate::agent::EngineHandle::detached();
        let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let meta = Arc::new(Mutex::new(crate::daemon::AttachedStartup {
            signed_in: false,
            remote: crate::api::RemoteConfig::default(),
            models: Vec::new(),
            offline_note: None,
        }));
        let sess = crate::daemon::register_session_for_test(&sessions, std::env::temp_dir(), false, handle, ev_rx, meta);
        let sid = sess.id.clone();

        let mut bridge = PeerBridge::for_channel("whatsapp");
        bridge.switch_to_resuming("923000", sess.clone(), "s_wa_chat".into());
        bridge.peers.get_mut("923000").unwrap().history_session = Some("s_wa_chat".into());

        // 1. Initial boot State (empty session) must NOT end replay early!
        let mut boot_st = crate::agent::State {
            session: String::new(),
            title: String::new(),
            model: "claude".into(),
            effort: None,
            mode: PermissionMode::Ask,
            budget_usd: None,
            goal: None,
            repeat: None,
            jobs: Vec::new(),
            timers: Vec::new(),
            settings: None,
            settings_rev: 0,
            cwd: String::new(),
        };
        assert!(bridge.handle_event("923000", &sid, Event::State(boot_st.clone())).is_empty());
        assert!(bridge.peers["923000"].replaying);

        // 2. Resume emits Cleared + historical UserMessage / Error / Judge / Text -> MUST produce ZERO outbound messages!
        assert!(bridge.handle_event("923000", &sid, Event::Cleared).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::UserMessage("Check again and update".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::UserMessage("[Voice note transcript]: old voice".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Error("MCP server \"github\" is not available".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Text("Old historical answer".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Judge { approved: true, round: 1, text: "ok".into(), from_report: false }).is_empty());

        // 3. Final State(session = "s_wa_chat") completes replay cleanly.
        boot_st.session = "s_wa_chat".into();
        assert!(bridge.handle_event("923000", &sid, Event::State(boot_st.clone())).is_empty());
        assert!(!bridge.peers["923000"].replaying);

        // 4. Non-busy MCP error or unrequested desktop UserMessage NEVER spams WhatsApp!
        assert!(bridge.handle_event("923000", &sid, Event::UserMessage("typed on desktop".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Error("MCP server \"github\" is not available: could not reach the server.".into())).is_empty());

        // 5. Real live turn works cleanly and suppresses MCP noise during turn too.
        assert!(bridge.handle_event("923000", &sid, Event::TurnStarted).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Error("MCP server \"context7\" is not available: could not reach the server.".into())).is_empty());
        assert!(bridge.handle_event("923000", &sid, Event::Text("Clean fresh reply!".into())).is_empty());
        let done = bridge.handle_event("923000", &sid, Event::TurnFinished(TurnEnd::Done));
        assert!(done.iter().any(|m| matches!(m, OutMsg::Answer { text, .. } if text == "Clean fresh reply!")));

        // 6. External Event::Cleared (Desktop switched conversation on this session) detaches cleanly
        // without hijacking WhatsApp's `history_session` or leaking that other conversation!
        assert!(bridge.handle_event("923000", &sid, Event::Cleared).is_empty());
        assert!(bridge.peers["923000"].session.is_none());
        assert_eq!(bridge.peers["923000"].history_session.as_deref(), Some("s_wa_chat"));
        // Subsequent events from that detached session are completely ignored!
        assert!(bridge.handle_event("923000", &sid, Event::UserMessage("Desktop switched chat!".into())).is_empty());
    }
}
