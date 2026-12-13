//! Shared multi-peer session bridge used across all two-way channels
//! (WhatsApp, Telegram, Discord, Slack, Matrix, Mattermost, Signal).
//!
//! Isolates one LS Code session per conversation peer (sender or room), enforces permission
//! ceilings for non-owner peers, evicts idle peers so daemon session cleanup works cleanly,
//! and supports slash commands (`/new`, `/goal`, `/sessions`, `/use`, `/stop`, `/status`, `/mode`, `/help`)
//! plus text or interactive button approvals.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::ChannelPolicy;
use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::{Session, Sessions, info};
use crate::settings::{PermissionMode, Settings, home_dir};
use crate::tools::Access;

/// Evict idle, non-busy peer watchers after 45 minutes so daemon session idle cleanup can reclaim them.
const PEER_IDLE_EVICT: Duration = Duration::from_secs(45 * 60);

pub const HELP: &str = "Send any message and it becomes a task on your computer.\n\n\
/new           start a fresh conversation\n\
/goal <text>   work until an independent judge confirms it is done\n\
/sessions      list running sessions (owner chat only)\n\
/use <number>  switch to a running session (owner chat only)\n\
/mode <name>   set ask, auto-edit, plan, or full (within channel ceiling)\n\
/stop          stop the current task\n\
/status        see what is happening now";

/// Splits long text into pieces at line boundaries where possible.
pub fn chunks(text: &str, max: usize) -> Vec<String> {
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
    /// Optional mode override chosen via `/mode` before a session starts.
    mode_override: Option<PermissionMode>,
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
            mine: VecDeque::new(),
            last_typing: Instant::now(),
            last_active: Instant::now(),
        }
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
    peers: HashMap<String, PeerState>,
    ev_tx: mpsc::UnboundedSender<(String, String, Event)>,
    pub ev_rx: mpsc::UnboundedReceiver<(String, String, Event)>,
}

impl PeerBridge {
    pub fn new() -> Self {
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        Self { peers: HashMap::new(), ev_tx, ev_rx }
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
        let handle = self.watch(peer, &session);
        let st = self.peers.entry(peer.to_string()).or_insert_with(PeerState::new);
        if let Some(old) = st.forwarder.take() {
            old.abort();
        }
        st.forwarder = Some(handle);
        st.busy = session.shared.lock().unwrap().busy;
        st.answer.clear();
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
            "stop" => {
                if let Some(s) = self.peers.get(peer).and_then(|st| st.session.as_ref()) {
                    if s.shared.lock().unwrap().busy {
                        s.handle.cancel();
                        return out;
                    }
                }
                out.push(OutMsg::Text { peer: peer_s, text: "Nothing is running.".to_string() });
                return out;
            }
            "status" => {
                let line = match self.peers.get(peer).and_then(|st| st.session.as_ref()) {
                    None => "No conversation yet. Send a message to start.".to_string(),
                    Some(s) => {
                        let i = info(s);
                        format!(
                            "{}\n{} · {}",
                            if i.title.is_empty() { "(new session)" } else { &i.title },
                            i.cwd,
                            if i.waiting { "waiting for your answer" } else if i.busy { "working" } else { "idle" }
                        )
                    }
                };
                out.push(OutMsg::Text { peer: peer_s, text: line });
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
                }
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

        if self.peers.get(peer).map(|st| st.busy).unwrap_or(false) {
            out.push(OutMsg::Text { peer: peer_s, text: "Still working on the last message. Send /stop to cancel, or wait for the answer.".to_string() });
            return out;
        }

        let gone = self
            .peers
            .get(peer)
            .and_then(|st| st.session.as_ref())
            .map(|s| s.shared.lock().unwrap().ended || !sessions.lock().unwrap().contains_key(&s.id))
            .unwrap_or(true);

        if gone {
            let folder_str = if !policy.folder.trim().is_empty() {
                policy.folder.trim()
            } else {
                fallback_folder.unwrap_or("").trim()
            };
            let folder = if folder_str.is_empty() { home_dir() } else { PathBuf::from(folder_str) };
            if !folder.is_dir() {
                out.push(OutMsg::Text {
                    peer: peer_s,
                    text: format!("The workspace folder {} does not exist. Update the folder in LS Code → Channels.", folder.display()),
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
            match crate::daemon::new_session(sessions, folder, settings).await {
                Ok(s) => self.switch_to(peer, s),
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
        match ev {
            Event::TurnStarted => {
                st.busy = true;
                st.answer.clear();
            }
            Event::UserMessage(t) => {
                if let Some(pos) = st.mine.iter().position(|m| m == &t) {
                    st.mine.remove(pos);
                } else {
                    out.push(OutMsg::Text {
                        peer: peer_s,
                        text: format!("(from your computer) {}", crate::tools::clip(&t, 300)),
                    });
                }
            }
            Event::Text(t) => st.answer.push_str(&t),
            Event::ToolStarted { .. } => st.answer.clear(),
            Event::PermissionNeeded { id, summary, detail, access, guarded, .. } => {
                let allow_always = !guarded && !summary.contains("  ·  Careful: ") && !matches!(access, Access::Channel | Access::Schedule);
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
            Event::Judge { approved, round, text, from_report } => {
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
                out.push(OutMsg::Text { peer: peer_s, text: crate::tools::clip(&t, 800) });
            }
            Event::Error(e) => {
                out.push(OutMsg::Text { peer: peer_s, text: format!("Problem: {}", crate::tools::clip(&e, 800)) });
            }
            Event::TurnFinished(end) => {
                st.busy = false;
                st.pending_perm = None;
                st.pending_question = None;
                out.push(OutMsg::Typing { peer: peer_s.clone(), on: false });
                let answer = std::mem::take(&mut st.answer);
                let answer = answer.trim();
                let text = match end {
                    TurnEnd::Done if answer.is_empty() => "Done.".to_string(),
                    TurnEnd::Done => answer.to_string(),
                    TurnEnd::Cancelled => "Stopped.".to_string(),
                    TurnEnd::BudgetReached => format!("{answer}\n\nStopped: the task reached its budget.").trim().to_string(),
                    TurnEnd::Failed if answer.is_empty() => "The task did not finish.".to_string(),
                    TurnEnd::Failed => answer.to_string(),
                };
                out.push(OutMsg::Text { peer: peer_s, text });
            }
            _ => {}
        }
        out
    }
}

/// Formats an `OutMsg::Permission` / `Question` / `GoalReview` as clean plain text for channels
/// without native buttons (WhatsApp, Matrix, Mattermost, Signal).
pub fn format_text_prompt(msg: &OutMsg) -> Option<String> {
    match msg {
        OutMsg::Text { text, .. } => Some(text.clone()),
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
        OutMsg::Typing { .. } => None,
    }
}
