//! The full-screen terminal interface.
//!
//! It owns no agent logic: it sends [`Command`]s to the engine and draws the [`Event`]s that come back.

pub(crate) mod clipboard;
mod colors;
mod markdown;
mod render;
#[cfg(test)]
mod screen_tests;
mod theme;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::text::Line;

use crate::agent::{self, CheckpointInfo, Command, Decision, EngineConfig, EngineHandle, Event, GoalItemStatus, GoalPhase, State, Totals, TurnEnd, command_key};
use crate::api::{ModelInfo, VERSION};
use crate::mcp::{self, ServerInfo};
use crate::servers::{self, NewServer, Policy, Vault};
use crate::settings::{PermissionMode, Settings};
use crate::tools::Access;
use crate::auth;

pub struct SlashCommand {
    pub name: &'static str,
    pub about: &'static str,
    /// Visual group label shown in the "/" menu and `/help`.
    pub group: &'static str,
    /// True for primary daily commands shown on bare "/". False for setup/settings commands that
    /// live under `/settings` (still runnable directly and shown as soon as you filter after "/").
    pub in_root: bool,
}

/// One row of the menu that opens on "/": a built-in command, one of the user's own, or a skill.
pub struct MenuItem {
    pub name: String,
    pub about: String,
    pub group: &'static str,
}

pub const COMMANDS: &[SlashCommand] = &[
    // --- Primary root "/" commands (clean, curated, grouped) ---
    SlashCommand { name: "model", about: "Choose the model that does the work", group: "Models & mode", in_root: true },
    SlashCommand { name: "effort", about: "Set how hard the model thinks", group: "Models & mode", in_root: true },
    SlashCommand { name: "mode", about: "Choose what may happen without asking", group: "Models & mode", in_root: true },
    SlashCommand { name: "unload", about: "Unload loaded local AI models to free GPU and system memory", group: "Models & mode", in_root: true },

    SlashCommand { name: "goal", about: "Work until a judge confirms it is done; pause and resume any time", group: "Work & verify", in_root: true },
    SlashCommand { name: "repeat", about: "Automatically re-send a prompt every time the AI finishes (/repeat off to stop)", group: "Work & verify", in_root: true },
    SlashCommand { name: "review", about: "Review your uncommitted changes, a pull request (/review 12) or anything you name", group: "Work & verify", in_root: true },
    SlashCommand { name: "diff", about: "Inspect uncommitted git or session checkpoint diffs (/diff [path|--staged|--session])", group: "Work & verify", in_root: true },
    SlashCommand { name: "check", about: "Auto-detect & run project check/test/lint (/check [test|lint|build|fix])", group: "Work & verify", in_root: true },
    SlashCommand { name: "test", about: "Run auto-detected project test suite (/test [fix])", group: "Work & verify", in_root: false },
    SlashCommand { name: "race", about: "Give one task to two models and keep the better result", group: "Work & verify", in_root: false },
    SlashCommand { name: "run", about: "Run a saved task (a runbook), or save one", group: "Work & verify", in_root: true },
    SlashCommand { name: "deploy", about: "Put a folder of static files online at a lessstrict.app address", group: "Work & verify", in_root: false },

    SlashCommand { name: "resume", about: "Go back to an earlier session in this folder", group: "Session", in_root: true },
    SlashCommand { name: "fork", about: "Branch this conversation into a new independent session (/fork [name])", group: "Session", in_root: true },
    SlashCommand { name: "undo", about: "Instant undo of the latest task's file changes (/undo [n]; /redo restores)", group: "Session", in_root: true },
    SlashCommand { name: "rewind", about: "Undo file changes back to before an earlier task", group: "Session", in_root: false },
    SlashCommand { name: "redo", about: "Take the last rewind back", group: "Session", in_root: false },
    SlashCommand { name: "compact", about: "Summarize the older conversation to free up room", group: "Session", in_root: true },
    SlashCommand { name: "context", about: "Show stacked context bar & per-category token breakdown", group: "Session", in_root: true },
    SlashCommand { name: "export", about: "Save this conversation as Markdown or HTML (/export talk.html)", group: "Session", in_root: false },
    SlashCommand { name: "search", about: "BM25 search across all past saved conversations (/search <query>)", group: "Session", in_root: false },
    SlashCommand { name: "jump", about: "Jump directly to any user turn in this conversation (Ctrl+G)", group: "Session", in_root: false },
    SlashCommand { name: "stats", about: "Usage analytics: tokens, cache hit rate, cost & top models (/stats [days])", group: "Session", in_root: false },
    SlashCommand { name: "cost", about: "Show what this session has cost", group: "Session", in_root: false },
    SlashCommand { name: "clear", about: "Start a new conversation", group: "Session", in_root: true },

    SlashCommand { name: "settings", about: "Providers, subscriptions, local models, MCP, skills, limits & all options", group: "Workspace", in_root: true },
    SlashCommand { name: "lsp", about: "Show active & detected Language Servers (diagnostics, definitions, symbols)", group: "Workspace", in_root: false },
    SlashCommand { name: "rules", about: "Declarative allow/ask/deny permission rules per tool & glob pattern", group: "Workspace", in_root: false },
    SlashCommand { name: "init", about: "Analyze this codebase and generate or refine AGENTS.md / LSCODE.md", group: "Workspace", in_root: false },
    SlashCommand { name: "instructions", about: "Show loaded & pending AGENTS.md / CLAUDE.md / rules files and token cost", group: "Workspace", in_root: false },
    SlashCommand { name: "jobs", about: "Commands left running in the background (dev servers, watchers)", group: "Workspace", in_root: true },
    SlashCommand { name: "help", about: "Show all commands and keyboard shortcuts", group: "Workspace", in_root: true },
    SlashCommand { name: "quit", about: "Leave LS Code (or /detach to keep running in background)", group: "Workspace", in_root: true },

    // --- Settings, connections & advanced shortcuts (grouped under /settings; still searchable after "/") ---
    SlashCommand { name: "subscriptions", about: "Connect Claude Code, Antigravity, Kimi Code, Codex, Gemini, Z.AI, Copilot, or OpenCode", group: "Settings & setup", in_root: false },
    SlashCommand { name: "providers", about: "Add models from OpenAI, Anthropic, Google and others with your own API key", group: "Settings & setup", in_root: false },
    SlashCommand { name: "local", about: "Detect, search, download, and run local AI models on your computer", group: "Settings & setup", in_root: false },
    SlashCommand { name: "skills", about: "Manage skills, health audits, proposals, consolidation & snapshots", group: "Settings & setup", in_root: false },
    SlashCommand { name: "plugins", about: "Manage runtime plugins: hooks, custom tools, slash commands & project trust", group: "Settings & setup", in_root: false },
    SlashCommand { name: "workflows", about: "Manage HMAC webhook & cron-triggered automated workflows", group: "Settings & setup", in_root: false },
    SlashCommand { name: "mcp", about: "Add and manage MCP servers (extra tools)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "agents", about: "Your own agents: helpers with their own instructions", group: "Settings & setup", in_root: false },
    SlashCommand { name: "commands", about: "Your own commands: prompts you send by name", group: "Settings & setup", in_root: false },
    SlashCommand { name: "memory", about: "See and edit what LS Code remembers", group: "Settings & setup", in_root: false },
    SlashCommand { name: "server", about: "Save servers the AI can use without seeing their login", group: "Settings & setup", in_root: false },
    SlashCommand { name: "db", about: "Save databases the AI can query without seeing their login", group: "Settings & setup", in_root: false },
    SlashCommand { name: "schedule", about: "Tasks LS Code starts by itself, daily or every so often", group: "Settings & setup", in_root: false },
    SlashCommand { name: "crew", about: "Robots that keep working by themselves and hand work to each other", group: "Settings & setup", in_root: false },
    SlashCommand { name: "hooks", about: "Your own commands that run after edits and tasks", group: "Settings & setup", in_root: false },
    SlashCommand { name: "secrets", about: "Keep keys and passwords hidden from the AI", group: "Settings & setup", in_root: false },
    SlashCommand { name: "proxy", about: "Send LS Code's traffic through a proxy", group: "Settings & setup", in_root: false },
    SlashCommand { name: "browser", about: "Let the AI work in your Chrome, or in a browser window of its own", group: "Settings & setup", in_root: false },
    SlashCommand { name: "sound", about: "Sounds when the AI asks, needs a yes, or finishes: /sound on, off or test", group: "Settings & setup", in_root: false },
    SlashCommand { name: "theme", about: "Colours for a dark or a light terminal: /theme dark, light or auto (remembered)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "route", about: "Let a faster, cheaper model take the simple tasks", group: "Settings & setup", in_root: false },
    SlashCommand { name: "short", about: "Keep final replies short and easy to scan (/short on or off; remembered)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "budget", about: "Set a dollar limit for each task", group: "Settings & setup", in_root: false },
    SlashCommand { name: "temperature", about: "Set how freely the model picks its words (0 to 2)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "judge", about: "Choose the model that checks a goal's work (/judge effort sets how hard it thinks)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "subagent", about: "Choose the model subagents run on (/subagent effort sets how hard they think)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "remote", about: "Control sessions here from your LessStrict dashboard", group: "Settings & setup", in_root: false },
    SlashCommand { name: "channel", about: "WhatsApp QR, Telegram, Discord, Slack, Matrix, Mattermost, Signal, Webhooks & Firewall", group: "Settings & setup", in_root: false },
    SlashCommand { name: "marketplace", about: "Browse, security-inspect & manage MCP servers, Agent Skills, and Open Plugins", group: "Settings & setup", in_root: false },
    SlashCommand { name: "team", about: "View or switch your active LessStrict Team workspace (/team use <name|personal>)", group: "Settings & setup", in_root: false },
    SlashCommand { name: "edit", about: "Edit a sent message in chat and AI context", group: "Session", in_root: false },
    SlashCommand { name: "delete", about: "Delete a sent message and its reply from chat and context", group: "Session", in_root: false },
    SlashCommand { name: "rename", about: "Give this session a name, so it is easy to find under /resume", group: "Session", in_root: false },
    SlashCommand { name: "summary", about: "Show the summary so far and what LS Code has recorded", group: "Session", in_root: false },
    SlashCommand { name: "timers", about: "Timers the AI set to wake itself later in this session", group: "Workspace", in_root: false },
    SlashCommand { name: "detach", about: "Leave this session running and close the screen", group: "Workspace", in_root: false },
    SlashCommand { name: "sites", about: "List or delete your published sites", group: "Work & verify", in_root: false },
    SlashCommand { name: "refresh", about: "Pick up new models and settings without restarting", group: "Workspace", in_root: false },
    SlashCommand { name: "daemon", about: "Inspect tasks holding the background service, stop blockers, or restart & switch version", group: "Workspace", in_root: false },
    SlashCommand { name: "update", about: "Install the newest version of LS Code (or open Microsoft Store)", group: "Workspace", in_root: false },
    SlashCommand { name: "logout", about: "Sign this computer out", group: "Workspace", in_root: false },
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolStatus {
    Running,
    Ok,
    Failed,
}

pub struct ToolItem {
    pub id: String,
    pub summary: String,
    pub detail: Option<String>,
    pub access: Access,
    pub status: ToolStatus,
    pub output: String,
    /// What a subagent is doing right now, and how many steps it has taken.
    pub progress: Option<(String, usize)>,
    /// When it started, and how long it took once it has finished.
    pub started: Instant,
    pub took: Option<Duration>,
}

pub enum Kind {
    Welcome,
    User(String),
    Assistant(String),
    Tool(ToolItem),
    Notice(String),
    Error(String),
    /// Goal mode: the judge's ruling after a round.
    Judge { approved: bool, round: u32, text: String, from_report: bool },
    /// The model's thinking before it answers or acts. `secs` is None while it is still thinking.
    Thinking { text: String, started: Instant, secs: Option<u64> },
}

/// Incremental Markdown render state for an actively streaming `Kind::Assistant` item.
/// Keeps `stable_lines` and `tail_lines` separate so streaming frames never clone `stable_lines` (`O(1)`/token).
pub(super) struct StreamCache {
    pub width: u16,
    pub stable_bytes: usize,
    pub(in crate::tui) stable_fence: markdown::CodeFenceState,
    pub stable_lines: Vec<Line<'static>>,
    pub tail_lines: Vec<Line<'static>>,
    pub rendered_len: usize,
}

pub struct Item {
    pub kind: Kind,
    /// Wrapped lines for a given width, rebuilt only when the item or the width changes.
    pub cache: Option<(u16, Vec<Line<'static>>)>,
    /// Finalized prefix lines while an Assistant answer is streaming.
    pub(super) stream: Option<StreamCache>,
}

impl Item {
    fn new(kind: Kind) -> Self {
        Item { kind, cache: None, stream: None }
    }
}

/// What a typed value is for.
#[derive(Clone, PartialEq)]
pub enum PromptKind {
    Budget,
    /// A name for the session.
    Rename,
    Temperature,
    /// A proxy address.
    Proxy,
    /// The token or key a catalog MCP server needs.
    McpKey(String),
    /// The passphrase that locks remote control.
    RemoteLock,
    /// "name command-or-address" of an MCP server of your own.
    McpAdd,
    /// A Telegram bot token.
    Telegram,
    /// "name address" of a notification.
    Notify,
    /// GitHub owner/repo or HTTPS marketplace.json URL for a custom plugin source.
    MktSource,
    /// One of the limits in /settings, by its key.
    Limit(String),
}

/// Titles of the forms that ask for what a command needs. The title also says what to do on enter.
pub const FORM_GOAL: &str = "New goal";
pub const FORM_REPEAT: &str = "Repeat prompt";
pub const FORM_PROVIDER: &str = "Connect a provider";
pub const FORM_PROVIDER_OTHER: &str = "Add custom provider";
pub const FORM_PROVIDER_EDIT: &str = "Change custom provider";
pub const FORM_PROVIDER_MODEL: &str = "Add a model";

/// The second line of a model in a list to choose from: whose it is, what it costs, what it holds.
fn model_hint(m: &ModelInfo) -> String {
    if !m.team_name.is_empty() {
        let via = if m.team_provider.is_empty() {
            "shared plan".to_string()
        } else {
            format!("via {}", m.team_provider)
        };
        return format!("Team {} ({via})  ·  {}  ·  {}k context", m.team_name, m.id, m.context_length / 1000);
    }
    if !m.subscription.is_empty() {
        let mut caps = Vec::new();
        if m.capabilities.video { caps.push("video"); }
        if m.capabilities.audio { caps.push("audio"); }
        let extra = if caps.is_empty() { String::new() } else { format!("  ·  {}", caps.join("+")) };
        return format!("{} (subscription · $0){extra}  ·  {}  ·  {}k context", m.subscription, m.id, m.context_length / 1000);
    }
    if m.local {
        let rt = if m.local_runtime.is_empty() { "Local" } else { m.local_runtime.as_str() };
        let sz = if m.local_size.is_empty() { String::new() } else { format!("  ·  {}", m.local_size) };
        return format!("{rt} (local){sz}  ·  {}k context", m.context_length / 1000);
    }
    if !m.provider.is_empty() {
        // A model of the user's own: its provider bills it, so no LessStrict price is shown.
        return format!("{} (your key)  ·  {}  ·  {}k context", m.provider, m.id, m.context_length / 1000);
    }
    // A model on a free offer says so instead of showing a price that is not being charged.
    if m.free {
        format!("FREE{}  ·  {}  ·  {}k context", if m.free_until.is_empty() { " right now".to_string() } else { format!(" {}", m.free_until) }, m.id, m.context_length / 1000)
    } else {
        format!("{}  ·  ${:.2} in / ${:.2} out per 1M  ·  {}k context", m.id, m.pricing.input_per_1m, m.pricing.output_per_1m, m.context_length / 1000)
    }
}
pub const FORM_DEPLOY: &str = "Publish a site";
pub const FORM_RACE: &str = "Race two models";

/// The value of the "type your own answer" row in a question's list.
const OWN_ANSWER: &str = "\u{0}own";

/// Where the browser pointer is drawn, in words. On Windows LS Code can tell which tab a browser
/// window is showing; on other systems it cannot, so there the pointer is for an AI that has a
/// browser window of its own (see `Browser::is_showing`).
const POINTER_WHERE: &str = if cfg!(windows) { "in a tab you are looking at" } else { "when it has a browser window of its own (Browser windows)" };

pub struct PickItem {
    pub label: String,
    pub hint: String,
    pub value: String,
    pub current: bool,
    /// Optional visual section header drawn above this item when the picker filter is empty.
    pub section: &'static str,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PickKind {
    Model,
    /// The model that judges a goal.
    Judge,
    /// The model subagents run on, and the effort of subagents and of the judge.
    Subagent,
    SubagentEffort,
    JudgeEffort,
    Effort,
    Mode,
    Rewind,
    EditMessage,
    DeleteMessage,
    DeleteScope,
    Resume,
    /// The answers to a question the AI asked.
    Answer,
    /// A row of the settings screen.
    Settings,
    /// What to do with the goal: pause, carry on, drop, start another.
    Goal,
    /// What to do with an active repeat prompt: edit or turn off.
    Repeat,
    /// Quick searchable command palette (`Ctrl+K` / `Ctrl+P`).
    Palette,
    /// Inline `@mention` file & context picker.
    Mention,
    /// Turn-timeline jump picker (`Ctrl+G` / `/jump`).
    Jump,
    /// Background service status, blockers, and restart/switch menu (`/daemon`).
    Daemon,
}

enum AsyncUpdate {
    DaemonPicker(crate::daemon::ServiceStatus),
    UpdateHint { latest: Option<String>, staged: Option<String> },
    ServiceSwitched { message: String, quit: bool },
}

/// What `lscode` opens with.
#[derive(Clone, Copy, PartialEq)]
pub enum Open {
    /// A new conversation.
    Fresh,
    /// The most recent session saved for this folder (`--continue`).
    Latest,
    /// The most recent session saved for this folder, branched into a fresh fork (`--continue --fork`).
    LatestFork,
    /// A list of this folder's sessions to choose from (`--resume`).
    Pick,
}

pub enum Overlay {
    /// A yes/no question from the engine. `title` overrides the heading that `access` would give.
    Permission { id: u64, title: Option<String>, summary: String, detail: Option<String>, access: Access, always: Option<String>, scroll: usize },
    Picker { title: String, kind: PickKind, items: Vec<PickItem>, selected: usize, filter: String },
    Prompt { title: String, hint: String, value: String, kind: PromptKind },
    /// Several questions answered one after another. `secret` fields are shown as dots.
    Form { title: String, fields: Vec<FormField>, index: usize },
}

pub struct FormField {
    pub label: &'static str,
    pub hint: String,
    pub value: String,
    pub secret: bool,
}

/// A sent message being edited in the input (`/edit`): which one it is, and what was in the input
/// before, which comes back when the edit is sent or given up.
pub struct EditDraft {
    /// 0-based, as in `user_turns` and `Command::EditMessage`.
    pub index: usize,
    pub saved_input: String,
    pub saved_cursor: usize,
}

pub struct App {
    pub cwd: PathBuf,
    pub email: String,
    pub plan: String,
    pub models: Vec<ModelInfo>,
    pub settings: Settings,
    /// The session's settings as they were when the user last changed one (or the session last said
    /// what its own are). What differs from this after a change is what the user just changed.
    pub settings_seen: Settings,
    /// The sound that called for the user (a question, a yes that is needed), when it last played
    /// and how often. It is repeated a few times, further and further apart, until they answer.
    pub waiting: Option<(crate::sound::Cue, Instant, u32)>,
    /// A model named on the command line: it is used also when an earlier session is resumed.
    pub asked_model: Option<String>,
    /// Counts this screen's changes of settings; see Command::Settings.
    pub settings_rev: u64,
    pub handle: EngineHandle,
    pub items: Vec<Item>,
    pub input: String,
    /// Byte offset of the cursor inside `input`.
    pub cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    pub busy: bool,
    pub thinking: bool,
    /// Show the model's thinking in full (ctrl+o) instead of one line saying how long it took.
    pub show_thinking: bool,
    /// Expand full tool diffs & command outputs (ctrl+t) instead of compact 14/5-line previews.
    pub expand_tools: bool,
    /// Which page of the settings screen is open.
    pub settings_page: String,
    /// Pictures pasted from the clipboard, in order: "[Image #1]" in a message stands for the first.
    pub pasted: Vec<PathBuf>,
    /// A question from the AI that is waiting for an answer: its number and its words.
    pub question: Option<(u64, String)>,
    /// Text being selected with the mouse: where the drag began and where it is now (column, row).
    pub selection: Option<((u16, u16), (u16, u16))>,
    /// For a selection that began in the conversation: the lines of the conversation (counted from its
    /// first line, not from the top of the screen) it began on and reaches to. It stays on the same
    /// words when the conversation scrolls, so it can cover far more than one screen.
    pub selected_lines: Option<(usize, usize)>,
    /// The mouse button is still held down.
    pub dragging: bool,
    /// Where the conversation was last drawn: its top row, how many rows, and which of its lines is on top.
    pub pane: (u16, u16, usize),
    /// The words under the selection, filled in each time the screen is drawn.
    pub selected_text: String,
    /// The mouse button was released over a selection; copy it after the next draw.
    pub copy_wanted: bool,
    pub turn_started: Instant,
    pub frame: usize,
    pub state: State,
    pub totals: Totals,
    checkpoints: Vec<CheckpointInfo>,
    mcp: Vec<ServerInfo>,
    skills: Vec<(String, String, String)>,
    /// Cached footer badge for active/untrusted plugins (updated on startup & ReloadPlugins, zero disk I/O per draw).
    pub plugin_badge: String,
    /// Newer version available (if any) for footer indicator & notices.
    pub latest_version: Option<String>,
    /// Version of a staged `lscode.next` build waiting on disk for next reopen, if any.
    pub staged_version: Option<String>,
    /// Version of an older background service still running (shown in footer until switched).
    pub service_stale: Option<String>,
    /// Current daemon session ID (when connected to the background service).
    daemon_session_id: Option<String>,
    /// Async results for `/daemon` inspection, update checks, and service restarts.
    async_tx: tokio::sync::mpsc::UnboundedSender<AsyncUpdate>,
    /// True while the background service is replaying what happened before this screen attached.
    replaying: bool,
    /// Messages sent from this screen that the engine has not echoed back yet. An echo of one of
    /// these is already shown; any other user message came from elsewhere (the dashboard).
    own_messages: std::collections::VecDeque<String>,
    /// Visible user-sent turns (1:1 with engine `Event::UserMessage` indices) for `/edit` and `/delete`.
    user_turns: Vec<String>,
    /// Set while the input holds a sent message being edited: enter resends it in its place, esc gives up.
    pub editing: Option<EditDraft>,
    /// The site has remote control set up.
    remote_available: bool,
    /// The account may add AI providers of its own (the site's switch is on).
    own_allowed: bool,
    /// The account may run local models on this device (the site's switch is on).
    local_allowed: bool,
    /// What the provider form on screen is for: "add <which>", "edit <custom id>" or "model <provider>".
    provider_form: String,
    /// Answers from the background service to /remote, shown when they arrive.
    notes: tokio::sync::mpsc::UnboundedSender<Kind>,
    /// Results of async clipboard image pastes (offloaded to `spawn_blocking`).
    paste_tx: tokio::sync::mpsc::UnboundedSender<Result<PathBuf, String>>,
    /// Set when leaving: what to print after the screen is restored.
    farewell: Option<String>,
    /// Lines scrolled up from the bottom of the transcript. 0 follows new output.
    pub scroll: usize,
    /// How the conversation was last drawn: its lines in all, the lines that fit on screen, and the
    /// line each of the user's messages starts on. Paging and jumping between messages use these.
    pub view: (usize, usize),
    pub marks: Vec<usize>,
    /// The last turn of the mouse wheel, and how many came quickly one after another.
    wheel: (Option<Instant>, u32),
    pub overlay: Option<Overlay>,
    pub menu_selected: usize,
    streaming: bool,
    last_ctrl_c: Option<Instant>,
    /// When pasted text last arrived as a run of key presses (see `on_terminal_batch`).
    paste_at: Option<Instant>,
    /// When esc was last pressed during a task. One press alone never stops work; a second one soon after does.
    last_esc: Option<Instant>,
    pub hint: Option<(String, Instant)>,
    quit: bool,
    signed_out: bool,
    dirty: bool,
}

/// Byte offset of the character before `i`.
fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(p, _)| p).unwrap_or(0)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(s.len())
}

fn matches_filter(item: &PickItem, filter: &str) -> bool {
    filter.is_empty() || format!("{} {}", item.label, item.hint).to_lowercase().contains(&filter.to_lowercase())
}

impl App {
    /// Commands matching what is typed after "/", grouped cleanly. Empty when the menu is closed.
    /// On bare "/", only curated primary daily commands (+ user skills/custom commands) are shown,
    /// while settings/setup commands live under `/settings`. Typing any filter after "/" searches
    /// ALL built-in commands (including settings shortcuts) plus skills so power users can jump directly.
    pub fn menu(&self) -> Vec<MenuItem> {
        // A message being edited is never a command, also when it starts with "/".
        if self.overlay.is_some() || self.editing.is_some() || !self.input.starts_with('/') || self.input.contains(char::is_whitespace) {
            return Vec::new();
        }
        let typed = self.input[1..].to_lowercase();
        if typed.is_empty() {
            let mut items: Vec<MenuItem> = COMMANDS
                .iter()
                .filter(|c| c.in_root)
                .map(|c| MenuItem { name: c.name.to_string(), about: c.about.to_string(), group: c.group })
                .collect();
            for (name, about, origin) in &self.skills {
                if COMMANDS.iter().any(|c| c.name == name) {
                    continue;
                }
                let kind = if origin == "command" {
                    "Your command"
                } else if origin.starts_with("plugin:") {
                    "Plugin command"
                } else {
                    "Skill"
                };
                let about = if about.trim().is_empty() { kind.to_string() } else { format!("{kind}: {}", about.trim()) };
                items.push(MenuItem { name: name.clone(), about, group: "Skills & custom" });
            }
            return items;
        }
        let mut hits = Vec::new();
        let mut rest = Vec::new();
        for c in COMMANDS {
            if c.name.starts_with(&typed) {
                hits.push(MenuItem { name: c.name.to_string(), about: c.about.to_string(), group: c.group });
            } else if c.name.contains(&typed) || c.about.to_lowercase().contains(&typed) {
                rest.push(MenuItem { name: c.name.to_string(), about: c.about.to_string(), group: c.group });
            }
        }
        for (name, about, origin) in &self.skills {
            if COMMANDS.iter().any(|c| c.name == name) {
                continue;
            }
            let starts = name.starts_with(&typed);
            if !starts && !name.contains(&typed) {
                continue;
            }
            let kind = if origin == "command" {
                "Your command"
            } else if origin.starts_with("plugin:") {
                "Plugin command"
            } else {
                "Skill"
            };
            let about = if about.trim().is_empty() { kind.to_string() } else { format!("{kind}: {}", about.trim()) };
            let item = MenuItem { name: name.clone(), about, group: "Skills & custom" };
            if starts { hits.push(item); } else { rest.push(item); }
        }
        hits.extend(rest);
        hits
    }

    /// True while the model's answer is arriving.
    pub fn streaming(&self) -> bool {
        self.streaming
    }

    fn push(&mut self, kind: Kind) {
        self.items.push(Item::new(kind));
        self.streaming = false;
    }

    /// Marks the thinking that was in progress as finished, with how long it took.
    fn on_pasted_image(&mut self, result: Result<PathBuf, String>) {
        match result {
            Ok(path) => {
                let lead = if self.input.is_empty() || self.input[..self.cursor].ends_with(char::is_whitespace) { "" } else { " " };
                // The message shows a short tag; the file's path takes its place when the message is sent.
                self.pasted.push(path);
                self.insert(&format!("{lead}[Image #{}] ", self.pasted.len()));
                self.flash("Picture pasted. It is sent with your message");
            }
            Err(e) => self.flash(e),
        }
        self.dirty = true;
    }

    fn end_thinking(&mut self) {
        self.thinking = false;
        if let Some(Item { kind: Kind::Thinking { started, secs, .. }, cache, .. }) = self.items.last_mut() {
            if secs.is_none() {
                *secs = Some(started.elapsed().as_secs());
                *cache = None;
            }
        }
    }

    /// Called after the screen was drawn with a finished selection: copies the words under it.
    pub fn finish_copy(&mut self) {
        if !std::mem::take(&mut self.copy_wanted) {
            return;
        }
        let text = self.selected_text.trim_end().to_string();
        if text.trim().is_empty() {
            self.selection = None;
            return;
        }
        let count = text.chars().count();
        let lines = text.lines().count();
        clipboard::copy(&text);
        self.flash(format!("Copied {count} character{}{}", if count == 1 { "" } else { "s" }, if lines > 1 { format!(" ({lines} lines)") } else { String::new() }));
        self.dirty = true;
    }

    /// Moves the far end of a selection in the conversation to the line under the mouse.
    fn follow_mouse(&mut self, row: u16) {
        let (top, rows, first) = self.pane;
        if let (true, Some((_, to))) = (self.dragging, self.selected_lines.as_mut()) {
            *to = first + (row.saturating_sub(top) as usize).min((rows as usize).saturating_sub(1));
        }
    }

    /// Holding a selection against the top or the bottom of the conversation scrolls it, so a
    /// selection can run past what the screen shows. Called on every tick.
    fn drag_scroll(&mut self) {
        let (Some((_, end)), true, Some(_)) = (self.selection, self.dragging, self.selected_lines) else { return };
        let (top, rows, _) = self.pane;
        let (total, height) = self.view;
        let before = self.scroll;
        if end.1 <= top {
            self.scroll = (self.scroll + 2).min(total.saturating_sub(height));
        } else if end.1 + 1 >= top + rows {
            self.scroll = self.scroll.saturating_sub(2);
        }
        if self.scroll != before {
            self.dirty = true;
        }
    }

    /// The mouse wheel: scrolls whatever is in front (a long question, a list, or the conversation).
    fn on_wheel(&mut self, up: bool) {
        self.dirty = true;
        match self.overlay.as_mut() {
            Some(Overlay::Permission { scroll, .. }) => *scroll = if up { scroll.saturating_sub(3) } else { *scroll + 3 },
            Some(Overlay::Picker { .. }) => self.on_overlay_key(KeyEvent::new(if up { KeyCode::Up } else { KeyCode::Down }, KeyModifiers::NONE)),
            Some(_) => {}
            None => {
                // A slow turn moves three lines. Spinning the wheel picks up speed, so a long
                // conversation is crossed in a moment instead of three lines at a time.
                let quick = self.wheel.0.is_some_and(|t| t.elapsed() < Duration::from_millis(60));
                self.wheel = (Some(Instant::now()), if quick { self.wheel.1 + 1 } else { 0 });
                let step = (3 + (self.wheel.1 as usize).saturating_sub(1) * 2).min(30);
                self.scroll = if up { self.scroll.saturating_add(step) } else { self.scroll.saturating_sub(step) };
            }
        }
    }

    /// One screenful, keeping two lines in view so the place is not lost.
    fn page(&self) -> usize {
        self.view.1.saturating_sub(2).max(5)
    }

    /// Jumps to the user's message before (or after) what is at the top of the screen.
    fn jump_message(&mut self, back: bool) {
        let (total, height) = self.view;
        let top = total.saturating_sub(height + self.scroll);
        let target = if back { self.marks.iter().rev().find(|m| **m < top).copied() } else { self.marks.iter().find(|m| **m > top).copied() };
        match target {
            // Put that message on the top line (or as near as the end of the conversation allows).
            Some(line) => self.scroll = total.saturating_sub(height).saturating_sub(line),
            None if back => self.scroll = usize::MAX,
            None => self.scroll = 0,
        }
    }

    /// Plays one of LS Code's sounds, unless sounds are off or this is the replay of an earlier
    /// session. Where no sound can be played, the terminal's own bell rings instead.
    fn cue(&mut self, cue: crate::sound::Cue) {
        if self.replaying || self.settings.sounds_off {
            return;
        }
        if !crate::sound::play(cue) {
            let _ = crossterm::execute!(std::io::stdout(), crossterm::style::Print("\x07"));
        }
    }

    /// Calls for the user, and remembers to call again while they have not answered.
    fn call_user(&mut self, cue: crate::sound::Cue) {
        // Reconstructing a prompt on attach must not start a new reminder cycle.
        if self.replaying || self.settings.sounds_off {
            self.waiting = None;
            return;
        }
        self.cue(cue);
        self.waiting = Some((cue, Instant::now(), 1));
    }

    /// While a question or a request for a yes is still open, its sound is played again: after 20
    /// seconds, then 40, then 60 and so on, six times in all, so someone who stepped away hears it
    /// when they are back in the room but it never becomes a nuisance.
    pub fn remind(&mut self) {
        let Some((cue, last, times)) = self.waiting else { return };
        let open = self.question.is_some() || matches!(self.overlay, Some(Overlay::Permission { .. }));
        if !open || self.replaying || self.settings.sounds_off || times >= 6 {
            self.waiting = None;
        } else if last.elapsed() >= Duration::from_secs(20 * times as u64) {
            self.cue(cue);
            self.waiting = Some((cue, Instant::now(), times + 1));
        }
    }

    /// `/browser`, `/browser mine`, `/browser own`, `/browser pointer on|off`, `/browser windows on|off`.
    fn run_browser(&mut self, arg: &str) {
        let page = crate::browser::SWITCH_PAGE;
        let asked = arg.trim();
        // The two things about how browser work looks: named on or off, else switched to the other.
        let lower = asked.to_lowercase();
        let mut words = lower.split_whitespace();
        match (words.next(), words.next()) {
            (Some("pointer" | "cursor"), how) => {
                self.settings.browser_pointer_off = match how {
                    Some("on") => false,
                    Some("off") => true,
                    _ => !self.settings.browser_pointer_off,
                };
                self.save_settings();
                return self.push(Kind::Notice(if self.settings.browser_pointer_off {
                    "The browser pointer is off, here and in new sessions.".to_string()
                } else {
                    format!("The browser pointer is on, here and in new sessions. It shows where the AI clicks and scrolls, {}.", POINTER_WHERE)
                }));
            }
            (Some("windows" | "window"), how) => {
                self.settings.browser_windows = match how {
                    Some("on") => true,
                    Some("off") => false,
                    _ => !self.settings.browser_windows,
                };
                self.save_settings();
                return self.push(Kind::Notice(if self.settings.browser_windows {
                    "Each AI now works in a browser window of its own, here and in new sessions. It is the same browser, with the same sign-ins.".to_string()
                } else {
                    "The AIs share one browser window again, each in its own tabs, here and in new sessions.".to_string()
                }));
            }
            _ => {}
        }
        if asked.eq_ignore_ascii_case("setup") || asked.to_lowercase().starts_with("setup ") || asked.eq_ignore_ascii_case("open") {
            let url = asked.split_once(' ').map(|(_, u)| u.trim()).unwrap_or("");
            let installed = crate::browser::own_extensions();
            return match crate::browser::open_for_setup(url) {
                Ok(()) => self.push(Kind::Notice(format!(
                    "LS Code's own browser is open. Add extensions there and sign in to them and to your sites: all of it is kept, so every AI that works in this browser finds the same extensions, already signed in.\n\n{}{}",
                    if installed.is_empty() { "No extensions are added yet.".to_string() } else { format!("Extensions added so far: {}.", installed.join(", ")) },
                    if self.settings.browser_own { "" } else { "\n\nBrowser work is set to your own Chrome right now. Use /browser own to have the AI work in this browser." }
                ))),
                Err(e) => self.push(Kind::Error(e)),
            };
        }
        match arg.trim().to_lowercase().as_str() {
            "own" | "separate" | "lscode" => {
                self.settings.browser_own = true;
                self.save_settings();
                self.push(Kind::Notice("Browser work now happens in a browser window of LS Code's own, here and in new sessions. Nothing has to be set up. It keeps its own logins: sign in to a site there once and it stays signed in. Your own browser is not touched. The change applies from the next time the AI connects to a browser.".to_string()));
            }
            "mine" | "chrome" | "my" => {
                self.settings.browser_own = false;
                self.save_settings();
                self.push(Kind::Notice(format!("Browser work now happens in your own Chrome, with the sites you are signed in to, here and in new sessions. Chrome has to allow it once: open {page} in Chrome and tick \"Allow remote debugging for this browser instance\" (Chrome 144 or newer). Each time LS Code connects, Chrome shows an Allow box. The AI works in background tabs of its own and does not take over your mouse or keyboard.")));
            }
            _ => self.push(Kind::Notice(format!(
                "The AI can work in a real browser: open pages, click, type, fill in forms, read results, and try out a site you are building. Ask it in plain words, for example \"open my site and check that the sign-up form works\".\n\nIt uses {}.\n\n  /browser mine              your own Chrome, with the sites you are signed in to\n  /browser own               a browser window of LS Code's own (nothing to set up)\n  /browser pointer on|off    a pointer that shows where the AI clicks and scrolls (now {})\n  /browser windows on|off    a browser window for each AI, to watch several side by side (now {})\n\nYour own Chrome needs a switch turned on once: open {page} in Chrome and tick \"Allow remote debugging for this browser instance\". Chrome then asks you to click Allow each time LS Code connects. The AI works in background tabs it opens itself, never takes over your mouse or keyboard, and only touches a tab of yours when you said so and agreed. LS Code asks before the first browser step in a session unless the mode is full access.",
                if self.settings.browser_own { "a browser window of LS Code's own" } else { "your own Chrome" },
                if self.settings.browser_pointer_off { "off" } else { "on" },
                if self.settings.browser_windows { "on" } else { "off" }
            ))),
        }
    }

    /// `/sound`, `/sound on`, `/sound off`, `/sound test`.
    fn run_sound(&mut self, arg: &str) {
        use crate::sound::Cue;
        match arg.trim().to_lowercase().as_str() {
            "on" | "off" => {
                self.settings.sounds_off = arg.trim().eq_ignore_ascii_case("off");
                self.save_settings();
                if !self.settings.sounds_off {
                    self.cue(Cue::Done);
                }
                self.push(Kind::Notice(if self.settings.sounds_off { "Sounds are off, here and in new sessions.".to_string() } else { "Sounds are on, here and in new sessions.".to_string() }));
            }
            "test" | "play" => {
                // One after the other, each with time to ring out.
                for (i, cue) in Cue::ALL.into_iter().enumerate() {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(1300 * i as u64)).await;
                        crate::sound::play(cue);
                    });
                }
                self.push(Kind::Notice(format!("Playing the four sounds in turn:\n{}", Cue::ALL.iter().map(|c| format!("  {:<10} {}", c.name(), c.about())).collect::<Vec<_>>().join("\n"))));
            }
            _ => self.push(Kind::Notice(format!(
                "Sounds are {}.\n\n  /sound on     play them\n  /sound off    stay silent\n  /sound test   hear all four\n\nLS Code plays a short sound of its own when {}; when {}; when {}; and when {}. A question or a request that stays unanswered is repeated a few times, further and further apart.",
                if self.settings.sounds_off { "off" } else { "on" },
                Cue::Question.about(),
                Cue::Attention.about(),
                Cue::Done.about(),
                Cue::Failed.about()
            ))),
        }
    }

    /// `/theme`, `/theme dark`, `/theme light`, `/theme auto`.
    fn run_theme(&mut self, arg: &str) {
        let env = std::env::var("LSCODE_THEME").ok().filter(|v| theme::Mode::parse(v).is_some());
        let word = arg.trim().to_ascii_lowercase();
        let saved = match word.as_str() {
            "dark" | "light" => Some(word.clone()),
            "auto" => None,
            _ => {
                let (now, why) = (theme::mode(), self.theme_why());
                return self.push(Kind::Notice(format!(
                    "Colours: {} ({why}).\n\n  /theme dark    for a terminal with a dark background\n  /theme light   for a terminal with a light background\n  /theme auto    dark, unless the terminal says its background is light\n\nLS Code draws on your terminal's own background, so its colours have to match it. The choice is remembered for new sessions. LSCODE_THEME=dark or light sets it for one terminal.",
                    now.label()
                )));
            }
        };
        self.settings.tui_theme = saved.clone();
        self.save_settings();
        // What was asked is what is shown now; "auto" leaves it to this terminal again.
        let (now, why) = match saved.as_deref().and_then(theme::Mode::parse) {
            Some(m) => (m, theme::Why::Saved),
            None => theme::choose(|k| std::env::var(k).ok(), None),
        };
        self.apply_theme(now);
        let mut note = format!("Colours: {} ({}), here and in new sessions.", now.label(), why_words(why, now));
        if let (Some(e), false) = (env, why == theme::Why::Env) {
            note.push_str(&format!(" This terminal has LSCODE_THEME={e}, which decides again when LS Code starts here."));
        }
        self.push(Kind::Notice(note));
    }

    /// Why the colours in use were chosen, in words.
    fn theme_why(&self) -> String {
        let (chosen, why) = theme::choose(|k| std::env::var(k).ok(), self.settings.tui_theme.as_deref());
        if chosen == theme::mode() { why_words(why, chosen) } else { "chosen in this session".to_string() }
    }

    /// Draws everything again in the colours for a dark or a light terminal.
    fn apply_theme(&mut self, mode: theme::Mode) {
        if theme::mode() != mode {
            theme::set_mode(mode);
            for item in self.items.iter_mut() {
                item.cache = None;
                item.stream = None;
            }
        }
        self.dirty = true;
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.hint = Some((text.into(), Instant::now()));
    }

    /// Opens an earlier session. It comes back with the model it was using, unless one was named on the command line for this run.
    fn resume(&mut self, id: String) {
        self.handle.send(Command::Resume(id));
        if let Some(m) = self.asked_model.clone().filter(|m| self.models.iter().any(|x| &x.id == m)) {
            self.handle.send(Command::SetModel(m));
        }
    }

    /// Puts a change of settings into force in this session, and makes what changed the starting
    /// point of new sessions too, so a choice is made once and not again in every new terminal.
    /// Other terminals and sessions in the background keep their own, and a saved session comes
    /// back with what it had.
    fn save_settings(&mut self) {
        self.settings_rev = self.settings_rev.max(self.state.settings_rev) + 1;
        self.handle.send(Command::Settings { rev: self.settings_rev, settings: Box::new(self.settings.session_part()) });
        match Settings::remember_changes(&self.settings_seen, &self.settings) {
            // Taking a protection away is for this session only; the user is told once per change.
            Ok(held) if !held.is_empty() => self.push(Kind::Notice(format!("{} is for this session only. New sessions keep the safer setting, unless you choose \"Use these for new sessions\" in /settings.", capital(&held.join(" and "))))),
            Ok(_) => {}
            Err(e) => self.flash(format!("This session has the change, but it could not be saved for new sessions: {e}")),
        }
        self.settings_seen = self.settings.clone();
    }

    /// Changes one of the computer's own settings in the shared file: the proxy's address, remote control.
    fn save_shared(&mut self, change: impl FnOnce(&mut Settings)) {
        if let Err(e) = Settings::update_file(change) {
            self.flash(format!("Could not save settings: {e}"));
        }
    }

    fn on_engine(&mut self, ev: Event) {
        let mut mark_dirty = true;
        match ev {
            Event::TurnStarted => {
                self.waiting = None;
                self.busy = true;
                self.thinking = false;
                self.turn_started = Instant::now();
            }
            Event::Text(t) => {
                self.end_thinking();
                match self.items.last_mut() {
                    Some(Item { kind: Kind::Assistant(s), cache, .. }) if self.streaming => {
                        s.push_str(&t);
                        *cache = None;
                    }
                    _ => {
                        self.items.push(Item::new(Kind::Assistant(t)));
                        self.streaming = true;
                    }
                }
            }
            // Some models think again in the middle of a sentence. The answer is not broken in two for that.
            Event::Reasoning(_) if self.streaming && matches!(self.items.last(), Some(Item { kind: Kind::Assistant(_), .. })) => {
                mark_dirty = false;
            }
            Event::Reasoning(t) => {
                let was_thinking = self.thinking;
                self.thinking = true;
                match self.items.last_mut() {
                    Some(Item { kind: Kind::Thinking { text, secs: None, .. }, cache, .. }) => {
                        text.push_str(&t);
                        if self.show_thinking {
                            *cache = None;
                        } else if was_thinking {
                            // Hidden reasoning renders 0 lines while in progress; skip full-screen redraws per token.
                            mark_dirty = false;
                        }
                    }
                    _ => {
                        self.items.push(Item::new(Kind::Thinking { text: t, started: Instant::now(), secs: None }));
                        self.streaming = false;
                // Invalidate trailing Assistant stream cache so completed replies always re-render
                // with full multi-line markdown, table, code-language, and diff context.
                if let Some(last) = self.items.last_mut() {
                    if matches!(last.kind, Kind::Assistant(_)) {
                        last.cache = None;
                        last.stream = None;
                    }
                }
                    }
                }
            }
            Event::ToolStarted { id, summary, detail, access } => {
                self.end_thinking();
                self.push(Kind::Tool(ToolItem { id, summary, detail, access, status: ToolStatus::Running, output: String::new(), progress: None, started: Instant::now(), took: None }));
            }
            Event::ToolProgress { id, text } => {
                for item in self.items.iter_mut().rev() {
                    if let Kind::Tool(t) = &mut item.kind {
                        if t.id == id {
                            let steps = t.progress.as_ref().map(|p| p.1).unwrap_or(0) + 1;
                            t.progress = Some((text, steps));
                            item.cache = None;
                            break;
                        }
                    }
                }
            }
            Event::GoalReview { id, criteria } => {
                self.call_user(crate::sound::Cue::Attention);
                let list = criteria.iter().enumerate().map(|(i, c)| format!("{}. {c}", i + 1)).collect::<Vec<_>>().join("\n");
                self.overlay = Some(Overlay::Permission {
                    id,
                    title: Some(" Work until a judge confirms all of this? ".to_string()),
                    summary: "The task counts as finished only when every point below is verified:".to_string(),
                    detail: Some(list),
                    access: Access::Read,
                    always: None,
                    scroll: 0,
                });
            }
            Event::Judge { approved, round, text, from_report } => self.push(Kind::Judge { approved, round, text, from_report }),
            Event::ToolFinished { id, ok, output } => {
                for item in self.items.iter_mut().rev() {
                    if let Kind::Tool(t) = &mut item.kind {
                        if t.id == id && t.status == ToolStatus::Running {
                            t.status = if ok { ToolStatus::Ok } else { ToolStatus::Failed };
                            t.took = Some(t.started.elapsed());
                            t.output = output;
                            item.cache = None;
                            break;
                        }
                    }
                }
            }
            Event::PermissionNeeded { id, summary, detail, access, guarded, .. } => {
                self.call_user(crate::sound::Cue::Attention);
                let always = match &access {
                    // A step the guard holds is asked about every time.
                    _ if guarded || summary.contains("  ·  Careful: ") => None,
                    Access::Write { inside_project: true } => Some("don't ask again for edits in this project".to_string()),
                    Access::Shell => detail.as_deref().map(crate::tools::command_of).and_then(command_key).map(|k| format!("don't ask again for \"{k}\" commands")),
                    Access::Mcp => Some("don't ask again for this tool".to_string()),
                    Access::Server => Some("don't ask again for this server until I quit".to_string()),
                    Access::Channel => Some("don't ask again for this recipient".to_string()),
                    Access::Browser if summary.starts_with("Let the AI work in your browser") => Some("don't ask again for browser work in this session".to_string()),
                    Access::Browser if summary.contains("run a script") => Some("don't ask again for scripts in this session".to_string()),
                    _ => None,
                };
                self.overlay = Some(Overlay::Permission { id, title: None, summary, detail, access, always, scroll: 0 });
            }
            Event::Usage(t) => self.totals = t,
            Event::Notice(n) => {
                // The result of connecting takes the place of the "Connecting..." line.
                if n.starts_with("MCP servers") {
                    self.items.retain(|i| !matches!(&i.kind, Kind::Notice(t) if t.starts_with("Connecting to ") && t.contains(" MCP server")));
                }
                self.push(Kind::Notice(n))
            }
            Event::AttentionOver(n) => {
                if !n.is_empty() {
                    self.push(Kind::Notice(n));
                }
            }
            Event::Attention(n) => {
                self.cue(crate::sound::Cue::Attention);
                self.push(Kind::Notice(n));
            }
            Event::Error(e) => self.push(Kind::Error(e)),
            Event::TurnFinished(end) => {
                self.waiting = None;
                if self.busy {
                    if let Some(cue) = crate::sound::Cue::turn_end(end, self.turn_started.elapsed()) {
                        self.cue(cue);
                    }
                }
                self.busy = false;
                self.end_thinking();
                self.question = None;
                if matches!(self.overlay, Some(Overlay::Picker { kind: PickKind::Answer, .. })) {
                    self.overlay = None;
                }
                self.streaming = false;
                // Invalidate trailing Assistant stream cache so completed replies always re-render
                // with full multi-line markdown, table, code-language, and diff context.
                if let Some(last) = self.items.last_mut() {
                    if matches!(last.kind, Kind::Assistant(_)) {
                        last.cache = None;
                        last.stream = None;
                    }
                }
                if matches!(self.overlay, Some(Overlay::Permission { .. })) {
                    self.overlay = None;
                }
                for item in self.items.iter_mut() {
                    if let Kind::Tool(t) = &mut item.kind {
                        if t.status == ToolStatus::Running {
                            t.status = ToolStatus::Failed;
                            t.output = "Stopped.".to_string();
                            item.cache = None;
                        }
                    }
                }
                if end == TurnEnd::Cancelled {
                    // "Press esc again" has been answered.
                    self.hint = None;
                    // Messages that were still waiting were dropped with it; they will not be echoed back.
                    self.own_messages.clear();
                    let paused = self.state.goal.as_ref().is_some_and(|g| g.phase == GoalPhase::Paused);
                    self.push(Kind::Notice(if paused { "Goal paused. Nothing is lost: type /goal to carry on with it, or to drop it.".to_string() } else { "Stopped.".to_string() }));
                }
            }
            Event::State(mut s) => {
                // The session says what its settings are. A state sent before our latest change reached it is not taken.
                if let Some(theirs) = s.settings.as_deref().filter(|_| s.settings_rev >= self.settings_rev) {
                    self.settings.adopt_session(theirs);
                    self.settings_rev = s.settings_rev;
                    // What a session says about itself (a resumed one, say) is its own, not a change the user just made.
                    self.settings_seen = self.settings.clone();
                } else if s.settings.is_some() {
                    // It has not read our latest choice yet: what was just chosen here stays on screen
                    // instead of jumping back for a moment.
                    s.mode = self.state.mode;
                    s.model = self.state.model.clone();
                    s.effort = self.state.effort.clone();
                    s.budget_usd = self.state.budget_usd;
                }
                // A session opened from another folder works there, and so does this screen.
                if !s.cwd.is_empty() && !crate::history::same_folder(&s.cwd, &self.cwd) {
                    self.cwd = PathBuf::from(&s.cwd);
                    for item in self.items.iter_mut() {
                        if matches!(item.kind, Kind::Welcome) {
                            item.cache = None;
                        }
                    }
                }
                self.state = s;
            }
            Event::Repeat(r) => {
                self.state.repeat = r;
            }
            Event::Verification(rows) => {
                for r in rows {
                    self.push(Kind::Notice(crate::tools::clip(&format!("{} {} · {} {}", r.id, r.status, r.cwd, r.command), 78)));
                }
            }
            Event::Checkpoints(c) => self.checkpoints = c,
            Event::Mcp(m) => self.mcp = m,
            Event::Skills(s) => {
                self.skills = s;
                self.refresh_plugin_badge();
            }
            Event::Refreshed { models, plan, remote, latest_version, own, local } => {
                self.models = models;
                self.plan = plan;
                self.remote_available = remote;
                self.own_allowed = own;
                self.local_allowed = local;
                // The header shows the plan, so it is drawn again.
                for item in self.items.iter_mut() {
                    if matches!(item.kind, Kind::Welcome) {
                        item.cache = None;
                    }
                }
                // Notify both Store and direct installs whenever a newer release exists.
                if let Some(latest) = latest_version.filter(|l| newer(l, VERSION)) {
                    let already = self.latest_version.as_deref() == Some(latest.as_str());
                    self.latest_version = Some(latest.clone());
                    if !already {
                        if crate::store::packaged() {
                            self.push(Kind::Notice(format!(
                                "LS Code {latest} is available (you have {VERSION}). Type /update to open Microsoft Store, or visit {}.",
                                crate::store::STORE_WEB_URL
                            )));
                        } else if self.settings.auto_update_off || crate::install::managed() || cfg!(debug_assertions) {
                            self.push(Kind::Notice(format!(
                                "LS Code {latest} is available (you have {VERSION}). Type /update to install it, or download at {}.",
                                crate::update::RELEASES_URL
                            )));
                        }
                    }
                }
            }
            Event::UserMessage(t) => {
                self.user_turns.push(t.clone());
                // Our own messages are already on screen. Replayed ones were typed before we attached,
                // and anything else was typed somewhere else, such as the dashboard.
                if !self.replaying && self.own_messages.front() == Some(&t) {
                    self.own_messages.pop_front();
                } else {
                    self.push(Kind::User(t));
                }
            }
            Event::Question { id, question, options } => {
                self.end_thinking();
                self.call_user(crate::sound::Cue::Question);
                // Each answer has a number, so one key picks it whatever the arrow keys do in this terminal.
                let mut items: Vec<PickItem> = options.iter().enumerate().map(|(n, o)| PickItem { label: format!("{}. {o}", n + 1), hint: String::new(), value: o.clone(), current: false, section: "" }).collect();
                items.push(PickItem { label: "Something else".to_string(), hint: "type your own answer".to_string(), value: OWN_ANSWER.to_string(), current: false, section: "" });
                // The whole question goes into the conversation; the box above the input only has room for its start.
                self.push(Kind::Notice(format!("The AI asks: {question}")));
                self.overlay = Some(Overlay::Picker { title: crate::tools::clip(&question, 70), kind: PickKind::Answer, items, selected: 0, filter: String::new() });
                self.question = Some((id, question));
            }
            // Answered (here or on another screen) or not needed any more: whatever still shows it goes.
            Event::PermissionOver { id: over } => {
                if matches!(&self.overlay, Some(Overlay::Permission { id, .. }) if *id == over) {
                    self.waiting = None;
                    self.overlay = None;
                }
                if self.question.as_ref().is_some_and(|(id, _)| *id == over) {
                    self.waiting = None;
                    self.question = None;
                    if matches!(self.overlay, Some(Overlay::Picker { kind: PickKind::Answer, .. })) {
                        self.overlay = None;
                    }
                }
            }
            Event::MessageQueued(_) => {}
            Event::Replayed { pending, queued, busy_since_ms } => {
                self.replaying = false;
                self.waiting = None;
                if self.busy {
                    if let Some(start) = busy_since_ms.and_then(crate::sound::turn_start) {
                        self.turn_started = start;
                    }
                }
                for q in queued {
                    self.push(Kind::User(q.clone()));
                    self.own_messages.push_back(q);
                }
                // A question answered before we attached must not come back either.
                if self.question.as_ref().map(|(id, _)| Some(*id) != pending).unwrap_or(false) {
                    self.question = None;
                    if matches!(self.overlay, Some(Overlay::Picker { kind: PickKind::Answer, .. })) {
                        self.overlay = None;
                    }
                }
                // A question that was answered before we attached must not come back.
                if let Some(Overlay::Permission { id, .. }) = &self.overlay {
                    if Some(*id) != pending {
                        self.overlay = None;
                    }
                }
            }
            Event::Cleared => {
                self.waiting = None;
                self.items.clear();
                self.user_turns.clear();
                // The message being edited may be gone or have another number now, so the edit stops.
                // What was typed stays in the input, to send as a new message or to clear with esc.
                if self.editing.take().is_some() {
                    self.flash("The conversation changed, so editing stopped. Your text is kept in the input");
                }
                self.push(Kind::Welcome);
                self.scroll = 0;
                // A message typed just before the screen was wiped is shown again when the session echoes it.
                self.own_messages.clear();
            }
        }
        if mark_dirty {
            self.dirty = true;
        }
    }

    fn submit(&mut self) {
        if self.editing.is_some() {
            return self.submit_edit();
        }
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
        self.history_pos = None;
        self.scroll = 0;
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        if let Some(rest) = text.strip_prefix('/') {
            let rest = rest.trim_start();
            let (raw_name, raw_arg) = match rest.split_once(char::is_whitespace) {
                Some((n, a)) => (n, a.trim()),
                None => (rest, ""),
            };
            let name = raw_name.to_lowercase();
            self.run_slash(&name, raw_arg);
            return;
        }
        // Inline `!command` shell execution: runs immediately through Guard/Rules with zero LLM tokens
        // and injects the redacted output into conversation context.
        if let Some(cmd) = text.strip_prefix('!') {
            let cmd = cmd.trim();
            if cmd.is_empty() {
                self.push(Kind::Notice("Type a command after `!`, e.g. `!git status` or `!cargo test`.".to_string()));
                return;
            }
            if self.busy {
                self.flash("Wait for the current task to finish before running an inline !command");
                return;
            }
            self.handle.send(Command::RunShellInline(cmd.to_string()));
            return;
        }
        // While the AI waits on a question, what is typed is the answer to it.
        if let Some((id, _)) = self.question.take() {
            self.waiting = None;
            self.overlay = None;
            self.push(Kind::User(text.clone()));
            self.handle.send(Command::Answer { id, text });
            return;
        }
        // The screen keeps the short tags; the engine gets the files they stand for.
        let sent = self.with_image_paths(&text);
        self.push(Kind::User(text));
        self.own_messages.push_back(sent.clone());
        self.handle.send(Command::Submit(sent));
    }

    /// The words as the engine gets them: each "[Image #n]" tag becomes the file it stands for.
    fn with_image_paths(&self, text: &str) -> String {
        let mut sent = text.to_string();
        for (i, path) in self.pasted.iter().enumerate() {
            sent = sent.replace(&format!("[Image #{}]", i + 1), &format!("\"{}\"", path.display()));
        }
        sent
    }

    /// Puts a sent message into the input to be edited there, with all the input can do: line breaks,
    /// cursor and word keys, pasting, any length. What was being typed is kept aside until the edit ends.
    fn start_edit(&mut self, idx: usize) {
        let Some(orig) = self.user_turns.get(idx).cloned() else { return };
        let (saved_input, saved_cursor) = match self.editing.take() {
            // Switching to another message keeps the draft from before the first one.
            Some(earlier) => (earlier.saved_input, earlier.saved_cursor),
            None => (std::mem::take(&mut self.input), self.cursor),
        };
        self.editing = Some(EditDraft { index: idx, saved_input, saved_cursor });
        // Line breaks as the input has them (see `insert`).
        self.input = orig.replace("\r\n", "\n").replace('\r', "\n");
        self.cursor = self.input.len();
        self.history_pos = None;
        self.menu_selected = 0;
        // A note left from before ("Edit cancelled") would contradict the box that now says what is going on.
        self.hint = None;
    }

    /// Gives up editing a sent message: the message stays as it was, and the earlier draft comes back.
    fn cancel_edit(&mut self) {
        let Some(edit) = self.editing.take() else { return };
        self.input = edit.saved_input;
        self.cursor = edit.saved_cursor.min(self.input.len());
        self.history_pos = None;
        self.menu_selected = 0;
        self.flash("Edit cancelled. The message was not changed");
    }

    /// Enter while a sent message is being edited: the edited text takes its place and the conversation
    /// carries on from there (`Command::EditMessage` with `resend`). What was typed before comes back.
    fn submit_edit(&mut self) {
        // The session refuses an edit in the middle of a task, so the text stays here until it can go.
        if self.busy {
            return self.flash("Wait for the current task to finish (or stop it with ctrl+c), then press enter to resend");
        }
        if self.input.trim().is_empty() {
            return self.flash("Message cannot be empty; use /delete to remove it");
        }
        let Some(edit) = self.editing.take() else { return };
        let text = self.input.trim_end().to_string();
        let typed = text.trim().to_string();
        if self.history.last() != Some(&typed) {
            self.history.push(typed);
        }
        self.handle.send(Command::EditMessage { index: edit.index, text: self.with_image_paths(&text), resend: true });
        self.input = edit.saved_input;
        self.cursor = edit.saved_cursor.min(self.input.len());
        self.history_pos = None;
        self.menu_selected = 0;
        self.scroll = 0;
    }

    fn run_slash(&mut self, name: &str, arg: &str) {
        match name {
            "goal" => {
                let phase = self.state.goal.as_ref().map(|g| g.phase);
                match arg.to_lowercase().as_str() {
                    // No words after it: a short dialog, or what can be done with the goal there is.
                    "" => match phase {
                        Some(p) if p.active() || p.resumable() => self.open_goal_menu(),
                        _ if self.busy => self.flash("Wait for the current task to finish, then start a goal"),
                        _ => self.open_goal_form(),
                    },
                    "new" => {
                        if self.busy {
                            return self.flash("Pause or stop the current work first (esc esc)");
                        }
                        self.open_goal_form();
                    }
                    "pause" | "stop" => match phase {
                        Some(p) if p.active() && self.busy => self.handle.cancel(),
                        _ => self.flash("No goal is being worked on"),
                    },
                    "resume" | "continue" => self.resume_goal(),
                    "status" | "list" | "items" => {
                        if let Some(g) = self.state.goal.clone() {
                            let mut lines = vec![format!("Goal ({:?} · {}/{} met): {}", g.phase, g.met, g.total, g.text.lines().next().unwrap_or(""))];
                            if let Some(jm) = g.judge_model.as_deref() {
                                lines.push(format!("Judge: {jm}"));
                            }
                            if let Some(reason) = g.pause_reason.as_deref() {
                                lines.push(format!("Reason: {reason}"));
                            } else if let Some(detail) = g.detail.as_deref() {
                                lines.push(format!("Status: {detail}"));
                            }
                            if g.items.is_empty() {
                                lines.push("  (no acceptance criteria yet)".to_string());
                            } else {
                                for (i, item) in g.items.iter().enumerate() {
                                    let mark = match item.status {
                                        GoalItemStatus::Met => "✓",
                                        GoalItemStatus::Failed => "✗",
                                        GoalItemStatus::Blocked => "!",
                                        GoalItemStatus::InProgress => "◐",
                                        GoalItemStatus::Pending => "○",
                                    };
                                    lines.push(format!("  {mark} {}. {}", i + 1, item.text));
                                    if let Some(ev) = item.evidence.as_deref().filter(|s| !s.is_empty()) {
                                        lines.push(format!("      → {ev}"));
                                    }
                                }
                            }
                            self.push(Kind::Notice(lines.join("\n")));
                        } else {
                            self.flash("There is no active goal in this session");
                        }
                    }
                    "drop" | "cancel" | "forget" => match phase {
                        Some(p) if p.active() => self.flash("Pause the goal first (esc esc), then drop it"),
                        Some(_) => self.handle.send(Command::GoalDrop),
                        None => self.flash("There is no goal to drop"),
                    },
                    _ => {
                        self.push(Kind::User(format!("/goal {arg}")));
                        self.own_messages.push_back(format!("/goal {arg}"));
                        self.handle.send(Command::Goal(arg.to_string()));
                    }
                }
            }
            "repeat" => {
                match arg.trim().to_lowercase().as_str() {
                    "" => {
                        if self.state.repeat.is_some() {
                            self.open_repeat_menu();
                        } else {
                            self.open_repeat_form();
                        }
                    }
                    "off" | "stop" | "cancel" | "clear" => {
                        if self.state.repeat.is_some() {
                            self.handle.send(Command::RepeatStop);
                        } else {
                            self.flash("Repeat prompt is already off");
                        }
                    }
                    "edit" | "set" => self.open_repeat_form(),
                    _ => {
                        self.handle.send(Command::RepeatSet {
                            prompt: arg.trim().to_string(),
                            max_runs: None,
                            start_now: !self.busy,
                        });
                    }
                }
            }
            "short" => {
                let next = match arg.trim().to_lowercase().as_str() {
                    "" => !self.settings.short_replies,
                    "on" | "true" | "yes" | "1" => true,
                    "off" | "false" | "no" | "0" => false,
                    _ => {
                        self.flash("Use /short, /short on, or /short off");
                        return;
                    }
                };
                self.settings.short_replies = next;
                self.save_settings();
                self.push(Kind::Notice(if next {
                    "Short replies enabled — final answers will stay brief and easy to scan. Remembered across sessions until you run /short off.".to_string()
                } else {
                    "Short replies turned off — back to normal detailed replies.".to_string()
                }));
            }
            "model" => {
                if !arg.is_empty() {
                    return self.choose(PickKind::Model, arg.to_string());
                }
                let items: Vec<PickItem> = self
                    .models
                    .iter()
                    .map(|m| PickItem {
                        label: if m.name.is_empty() { m.id.clone() } else { m.name.clone() },
                        hint: model_hint(m),
                        value: m.id.clone(),
                        current: m.id == self.state.model,
                        section: "",
                    })
                    .collect();
                if items.is_empty() {
                    return self.push(Kind::Error("No models are available on your account.".to_string()));
                }
                let selected = items.iter().position(|i| i.current).unwrap_or(0);
                self.overlay = Some(Overlay::Picker { title: "Model".to_string(), kind: PickKind::Model, items, selected, filter: String::new() });
            }
            "judge-effort" => self.pick_role_effort(PickKind::JudgeEffort, arg),
            "subagent-effort" => self.pick_role_effort(PickKind::SubagentEffort, arg),
            "subagent" => {
                if let Some(rest) = arg.strip_prefix("effort") {
                    return self.pick_role_effort(PickKind::SubagentEffort, rest.trim());
                }
                if !arg.is_empty() {
                    return self.choose(PickKind::Subagent, arg.to_string());
                }
                let chosen = self.settings.model_subagent.clone().filter(|id| self.models.iter().any(|m| &m.id == id));
                let mut items = vec![PickItem { label: "Default".to_string(), hint: "LS Code chooses: the fast model for research, the model you are working with for coding workers. On a free model, both stay on it".to_string(), value: "default".to_string(), current: chosen.is_none(), section: "" }];
                items.extend(self.models.iter().filter(|m| m.capabilities.tools).map(|m| PickItem {
                    label: if m.name.is_empty() { m.id.clone() } else { m.name.clone() },
                    hint: model_hint(m),
                    value: m.id.clone(),
                    current: chosen.as_deref() == Some(m.id.as_str()),
                    section: "",
                }));
                let selected = items.iter().position(|i| i.current).unwrap_or(0);
                self.overlay = Some(Overlay::Picker { title: "Subagent model (research subagents and coding workers)".to_string(), kind: PickKind::Subagent, items, selected, filter: String::new() });
            }
            "judge" => {
                if let Some(rest) = arg.strip_prefix("effort") {
                    return self.pick_role_effort(PickKind::JudgeEffort, rest.trim());
                }
                if !arg.is_empty() {
                    return self.choose(PickKind::Judge, arg.to_string());
                }
                let chosen = self.settings.model_judge.clone().filter(|id| self.models.iter().any(|m| &m.id == id));
                let mut items = vec![PickItem { label: "Default".to_string(), hint: "LS Code chooses: the judge model set for your account, or else the model you are working with. On a free model, that one".to_string(), value: "default".to_string(), current: chosen.is_none(), section: "" }];
                items.extend(self.models.iter().filter(|m| m.capabilities.tools).map(|m| PickItem {
                    label: if m.name.is_empty() { m.id.clone() } else { m.name.clone() },
                    hint: model_hint(m),
                    value: m.id.clone(),
                    current: chosen.as_deref() == Some(m.id.as_str()),
                    section: "",
                }));
                let selected = items.iter().position(|i| i.current).unwrap_or(0);
                self.overlay = Some(Overlay::Picker { title: "Judge model (checks a goal's work before it counts as finished)".to_string(), kind: PickKind::Judge, items, selected, filter: String::new() });
            }
            "effort" => {
                let levels = self.models.iter().find(|m| m.id == self.state.model).map(|m| m.effort_levels.clone()).unwrap_or_default();
                if levels.is_empty() {
                    return self.push(Kind::Notice(format!("{} has no effort levels to choose from.", self.state.model)));
                }
                if !arg.is_empty() {
                    return self.choose(PickKind::Effort, arg.to_lowercase());
                }
                let mut items = vec![PickItem { label: "Default".to_string(), hint: "The model's own default".to_string(), value: String::new(), current: self.state.effort.is_none(), section: "" }];
                items.extend(levels.iter().map(|l| PickItem {
                    label: if l.name.is_empty() { l.id.clone() } else { l.name.clone() },
                    hint: l.id.clone(),
                    value: l.id.clone(),
                    current: self.state.effort.as_deref() == Some(l.id.as_str()),
                    section: "",
                }));
                let selected = items.iter().position(|i| i.current).unwrap_or(0);
                self.overlay = Some(Overlay::Picker { title: "Effort".to_string(), kind: PickKind::Effort, items, selected, filter: String::new() });
            }
            "mode" => {
                let items: Vec<PickItem> = PermissionMode::ALL
                    .iter()
                    .map(|m| PickItem { label: m.label().to_string(), hint: m.describe().to_string(), value: m.label().to_string(), current: *m == self.state.mode, section: "" })
                    .collect();
                let selected = items.iter().position(|i| i.current).unwrap_or(0);
                self.overlay = Some(Overlay::Picker { title: "Mode".to_string(), kind: PickKind::Mode, items, selected, filter: String::new() });
            }
            "budget" => {
                if !arg.is_empty() {
                    return self.set_budget(arg);
                }
                self.overlay = Some(Overlay::Prompt {
                    title: "Task budget".to_string(),
                    hint: "Dollars a single task may cost before LS Code stops and asks. Leave blank for no limit.".to_string(),
                    value: self.state.budget_usd.map(|b| format!("{b:.2}")).unwrap_or_default(),
                    kind: PromptKind::Budget,
                });
            }
            "temperature" => {
                if !arg.is_empty() {
                    return self.set_temperature(arg);
                }
                self.overlay = Some(Overlay::Prompt {
                    title: "Temperature".to_string(),
                    hint: "A number from 0 to 2. Low (0 to 0.3) is steady and repeatable, which suits code. High (1 and up) is more varied and more likely to wander. Leave blank for the model's own default. The judge of a goal always uses the model's default.".to_string(),
                    value: self.settings.temperature().map(|t| t.to_string()).unwrap_or_default(),
                    kind: PromptKind::Temperature,
                });
            }
            "cost" => {
                let t = &self.totals;
                let cached = if t.input_tokens > 0 { t.cached_tokens as f64 / t.input_tokens as f64 * 100.0 } else { 0.0 };
                let mut msg = format!(
                    "This session: ${:.4} across {} requests ({} tokens in, {} out, {:.0}% of input read from cache). Charged to your wallet: ${:.4}; the rest counted against your plan.",
                    t.value_usd, t.requests, t.input_tokens, t.output_tokens, cached, t.wallet_usd
                );
                if let Some(bd) = &t.breakdown {
                    msg.push_str(&format!(
                        "\nContext breakdown (est.): system {} · instructions {} · skills {} · tools {} · mcp {} · conversation {}",
                        crate::tools::thousands(bd.system),
                        crate::tools::thousands(bd.instructions),
                        crate::tools::thousands(bd.skills),
                        crate::tools::thousands(bd.builtin_tools),
                        crate::tools::thousands(bd.mcp_tools),
                        crate::tools::thousands(bd.conversation),
                    ));
                }
                self.push(Kind::Notice(msg));
            }
            "context" => {
                let t = &self.totals;
                let cached = if t.input_tokens > 0 { t.cached_tokens as f64 / t.input_tokens as f64 * 100.0 } else { 0.0 };
                let pct = if t.context_window > 0 { (t.context_tokens * 100 / t.context_window).min(100) } else { 0 };
                let filled = ((pct as usize) * 24 / 100).min(24);
                let bar = format!("[{}{}] {}%", "█".repeat(filled), "░".repeat(24 - filled), pct);
                let mut lines = vec![format!(
                    "Context window  {bar}  ({} / {} tokens · compacts at {}% · cache {:.0}%)",
                    crate::tools::thousands(t.context_tokens),
                    crate::tools::thousands(t.context_window),
                    self.settings.limit("compact"),
                    cached,
                )];
                if let Some(bd) = &t.breakdown {
                    lines.push(format!("  System & memory          ~{}", crate::tools::thousands(bd.system)));
                    lines.push(format!("  Project instructions     ~{}   (/instructions)", crate::tools::thousands(bd.instructions)));
                    lines.push(format!("  Skills index             ~{}", crate::tools::thousands(bd.skills)));
                    lines.push(format!("  Built-in tools           ~{}", crate::tools::thousands(bd.builtin_tools)));
                    lines.push(format!("  MCP tools & guidance     ~{}", crate::tools::thousands(bd.mcp_tools)));
                    lines.push(format!("  Conversation & outputs   ~{}", crate::tools::thousands(bd.conversation)));
                } else {
                    lines.push("  Run a turn (or /summary) to populate per-category breakdown.".to_string());
                }
                self.push(Kind::Notice(lines.join("\n")));
            }
            "memory" => self.run_memory(arg),
            "hooks" => {
                let path = crate::hooks::Hooks::path();
                let mut s = match crate::hooks::Hooks::load() {
                    Err(e) => format!("Your hooks are not running: {e}\n"),
                    Ok(h) if h.is_empty() => "No hooks yet. Hooks are your own commands that LS Code runs at fixed moments.\n".to_string(),
                    Ok(h) => {
                        let mut s = String::from("Hooks\n");
                        for c in &h.after_edit {
                            s.push_str(&format!("  after each file change   {c}\n"));
                        }
                        for c in &h.on_finish {
                            s.push_str(&format!("  when a task ends         {c}\n"));
                        }
                        s
                    }
                };
                s.push_str(&format!(
                    "\nThey live in {}. Example:\n  {{ \"after_edit\": [\"npx prettier --write {{path}}\"], \"on_finish\": [\"your notify command\"] }}\nafter_edit: {{path}} is the changed file; if the command fails, the AI is shown why and fixes it.\non_finish: runs in the project folder with LSCODE_STATUS and LSCODE_SUMMARY set. Changes apply to the next task.",
                    path.display()
                ));
                self.push(Kind::Notice(s));
            }
            // With nothing after it, a setup command opens its screen: pick a row, press enter,
            // answer what it asks. The typed forms (/proxy always, /mcp off name ...) still work.
            "proxy" | "server" | "db" | "mcp" | "skills" | "plugins" | "workflows" | "channel" | "marketplace" | "store" | "provider" | "providers" | "local" if arg.trim().is_empty() => {
                let page = match name {
                    "provider" | "providers" => "providers",
                    "local" => "local",
                    "server" => "servers",
                    "db" => "dbs",
                    "channel" => "channels",
                    "marketplace" | "store" => "marketplace",
                    other => other,
                };
                self.open_settings(page, "");
            }
            "plugins" => self.run_plugins_cmd(arg),
            "workflows" => self.run_workflows_cmd(arg),
            "local" => self.run_local(arg),
            "subscription" | "subscriptions" | "subs" => self.run_subscriptions(arg),
            "proxy" => self.run_proxy(arg),
            "sound" | "sounds" => self.run_sound(arg),
            "theme" | "colours" | "colors" => self.run_theme(arg),
            "browser" => self.run_browser(arg),
            "provider" | "providers" => self.run_provider(arg),
            "server" => self.run_server(arg),
            "db" => self.run_db(arg),
            "mcp" => self.run_mcp(arg),
            "skills" => self.run_skills_cmd(arg),
            "rename" => {
                if !arg.trim().is_empty() {
                    return self.handle.send(Command::Rename(arg.trim().to_string()));
                }
                self.overlay = Some(Overlay::Prompt {
                    title: "Name this session".to_string(),
                    hint: "A name or a line of your own, up to 80 characters. It is what /resume lists this session under. Leave it blank to go back to the first message.".to_string(),
                    value: self.state.title.clone(),
                    kind: PromptKind::Rename,
                });
            }
            "resume" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then resume another session");
                }
                let direct = arg.trim();
                if !direct.is_empty() {
                    return self.handle.send(Command::Resume(direct.to_string()));
                }
                // This folder's sessions come first, then the ones from other folders, each newest first.
                let all = crate::history::conversations();
                let titles: std::collections::HashMap<String, String> = all.iter().map(|s| (s.id.clone(), s.title.clone())).collect();
                let (here, elsewhere): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| crate::history::same_folder(&s.cwd, &self.cwd));
                if here.is_empty() && elsewhere.is_empty() {
                    return self.push(Kind::Notice("No earlier sessions are saved yet. Every session is saved as you work, so next time they will be listed here.".to_string()));
                }
                let row = |s: &crate::history::SavedInfo, other: bool| {
                    let fork_note = s.parent_session.as_deref().map(|pid| {
                        let pname = titles.get(pid).map(|t| crate::tools::clip(t, 28)).unwrap_or_else(|| pid.to_string());
                        format!("⎇ fork of {pname} · ")
                    }).unwrap_or_default();
                    PickItem {
                        label: if s.title.is_empty() { "(no title)".to_string() } else { s.title.clone() },
                        hint: format!("{fork_note}{}{} · {} task{}{}", if s.named { "named · " } else { "" }, crate::history::ago(s.updated), s.tasks, if s.tasks == 1 { "" } else { "s" }, if other { format!(" · in {}", crate::history::short_folder(&s.cwd, 40)) } else { String::new() }),
                        value: s.id.clone(),
                        current: false,
                        section: if other { "Other folders" } else { "This folder" },
                    }
                };
                let items: Vec<PickItem> = here.iter().take(60).map(|s| row(s, false)).chain(elsewhere.iter().take(60).map(|s| row(s, true))).collect();
                let title = if here.is_empty() { "No session is saved for this folder. These are from other folders (opening one moves LS Code there)" } else { "Resume a session (type to search; this folder's come first; /rename names the one you are in)" };
                self.overlay = Some(Overlay::Picker { title: title.to_string(), kind: PickKind::Resume, items, selected: 0, filter: String::new() });
            }
            "review" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                let text = if arg.trim().is_empty() { "/review".to_string() } else { format!("/review {}", arg.trim()) };
                self.push(Kind::User(text.clone()));
                self.own_messages.push_back(text.clone());
                self.handle.send(Command::Submit(text));
            }
            "redo" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then redo");
                }
                self.handle.send(Command::Redo);
            }
            "export" => self.handle.send(Command::Export(arg.trim().to_string())),
            "fork" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then fork");
                }
                let label = arg.trim();
                self.handle.send(Command::Fork {
                    index: None,
                    label: (!label.is_empty()).then(|| label.to_string()),
                });
            }
            "lsp" => self.handle.send(Command::LspStatus),
            "rules" => self.handle.send(Command::Rules(arg.trim().to_string())),
            "init" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish before running /init");
                }
                self.handle.send(Command::Init);
            }
            "instructions" => self.handle.send(Command::Instructions),
            "diff" => self.handle.send(Command::Diff(arg.trim().to_string())),
            "undo" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then undo");
                }
                let n = arg.trim().parse::<usize>().ok().filter(|&v| v > 0);
                self.handle.send(Command::Undo(n));
            }
            "check" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish before running /check");
                }
                self.handle.send(Command::Check(arg.trim().to_string()));
            }
            "test" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish before running /test");
                }
                let full = if arg.trim().is_empty() { "test".to_string() } else { format!("test {}", arg.trim()) };
                self.handle.send(Command::Check(full));
            }
            "search" => {
                let q = arg.trim();
                if q.is_empty() {
                    return self.push(Kind::Notice("Use `/search <keywords>` to search all past saved conversations (BM25 ranked).".to_string()));
                }
                let hits = crate::history::search_bm25(q, None, 20, None);
                if hits.is_empty() {
                    return self.push(Kind::Notice(format!("No past sessions matched \"{q}\".")));
                }
                let items: Vec<PickItem> = hits
                    .into_iter()
                    .map(|h| {
                        let snippet = h.snippets.first().map(|s| format!(" · {}", crate::tools::clip(s, 72))).unwrap_or_default();
                        PickItem {
                            label: if h.title.is_empty() { h.id.clone() } else { h.title },
                            hint: format!("{} · {}{}", crate::history::ago(h.updated), crate::history::short_folder(&h.cwd, 28), snippet),
                            value: h.id,
                            current: false,
                            section: "Matching conversations (Enter to resume)",
                        }
                    })
                    .collect();
                self.overlay = Some(Overlay::Picker {
                    title: format!("Search results for \"{q}\" (Enter to resume · Esc to close)"),
                    kind: PickKind::Resume,
                    items,
                    selected: 0,
                    filter: String::new(),
                });
            }
            "jump" | "timeline" => self.open_jump_picker(),
            "stats" => {
                let days = arg.trim().parse::<u64>().ok().filter(|&d| d > 0);
                self.handle.send(Command::Stats(days));
            }
            "rewind" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then rewind");
                }
                if self.checkpoints.is_empty() {
                    return self.push(Kind::Notice("There is nothing to rewind yet. Each task you start becomes a point you can come back to.".to_string()));
                }
                let items: Vec<PickItem> = self
                    .checkpoints
                    .iter()
                    .rev()
                    .map(|c| PickItem {
                        label: format!("Before: {}", c.label),
                        hint: match c.files {
                            0 => "no files changed".to_string(),
                            1 => "1 file changed".to_string(),
                            n => format!("{n} files changed"),
                        },
                        value: c.id.to_string(),
                        current: false,
                        section: "",
                    })
                    .collect();
                self.overlay = Some(Overlay::Picker { title: "Rewind files and conversation to".to_string(), kind: PickKind::Rewind, items, selected: 0, filter: String::new() });
            }
            "edit" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then edit");
                }
                if self.user_turns.is_empty() {
                    return self.push(Kind::Notice("There are no sent messages to edit yet.".to_string()));
                }
                let trimmed = arg.trim();
                if !trimmed.is_empty() {
                    // Optional shorthand: `/edit <n> [--only] <new text>` (1-based turn number)
                    let mut parts = trimmed.splitn(2, char::is_whitespace);
                    if let Ok(num) = parts.next().unwrap_or("").parse::<usize>() {
                        if num >= 1 && num <= self.user_turns.len() {
                            let idx = num - 1;
                            let rest = parts.next().unwrap_or("").trim();
                            if let Some(in_place) = rest.strip_prefix("--only").map(str::trim).filter(|s| !s.is_empty()) {
                                self.handle.send(Command::EditMessage { index: idx, text: in_place.to_string(), resend: false });
                                return;
                            } else if !rest.is_empty() {
                                self.handle.send(Command::EditMessage { index: idx, text: rest.to_string(), resend: true });
                                return;
                            }
                            // Edited in the input itself: enter resends it from here, esc gives up.
                            return self.start_edit(idx);
                        }
                    }
                }
                let items: Vec<PickItem> = self
                    .user_turns
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, text)| {
                        let first = text.lines().next().unwrap_or("").trim();
                        let clipped = crate::tools::clip(first, 64);
                        PickItem {
                            label: format!("#{}: {clipped}", i + 1),
                            hint: if i + 1 == self.user_turns.len() { "latest message".to_string() } else { format!("replaces {} turns on resend", self.user_turns.len() - i) },
                            value: i.to_string(),
                            current: false,
                            section: "",
                        }
                    })
                    .collect();
                self.overlay = Some(Overlay::Picker {
                    title: "Edit a sent message in chat & context".to_string(),
                    kind: PickKind::EditMessage,
                    items,
                    selected: 0,
                    filter: String::new(),
                });
            }
            "delete" => {
                if self.busy {
                    return self.flash("Stop the current task first (esc), then delete");
                }
                if self.user_turns.is_empty() {
                    return self.push(Kind::Notice("There are no sent messages to delete yet.".to_string()));
                }
                let trimmed = arg.trim();
                if !trimmed.is_empty() {
                    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
                    let target = if tokens[0].eq_ignore_ascii_case("last") {
                        Some(self.user_turns.len() - 1)
                    } else {
                        tokens[0].parse::<usize>().ok().filter(|&n| n >= 1 && n <= self.user_turns.len()).map(|n| n - 1)
                    };
                    if let Some(idx) = target {
                        let and_after = tokens.get(1).is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "all" | "from" | "after" | "--all"));
                        self.handle.send(Command::DeleteMessage { index: idx, and_after });
                        return;
                    }
                }
                let items: Vec<PickItem> = self
                    .user_turns
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, text)| {
                        let first = text.lines().next().unwrap_or("").trim();
                        let clipped = crate::tools::clip(first, 64);
                        PickItem {
                            label: format!("#{}: {clipped}", i + 1),
                            hint: "removes message & AI reply from context".to_string(),
                            value: i.to_string(),
                            current: false,
                            section: "",
                        }
                    })
                    .collect();
                self.overlay = Some(Overlay::Picker {
                    title: "Delete a sent message from chat & context".to_string(),
                    kind: PickKind::DeleteMessage,
                    items,
                    selected: 0,
                    filter: String::new(),
                });
            }
            "compact" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                self.handle.send(if arg.trim().is_empty() { Command::Compact } else { Command::CompactWith(arg.trim().to_string()) });
            }
            "summary" => self.handle.send(Command::ShowSummary),
            "unload" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish before unloading local models");
                }
                self.handle.send(Command::UnloadLocal);
            }
            "clear" => {
                if self.busy {
                    self.handle.cancel();
                }
                self.handle.send(Command::Clear);
            }
            "help" => self.push(Kind::Notice(help_text())),
            "channel" => self.run_channel(arg),
            "marketplace" | "store" => self.run_marketplace(arg),
            "team" => self.run_team(arg),
            "jobs" => self.handle.send(Command::Jobs(arg.trim().to_string())),
            "timers" => self.handle.send(Command::Timers(arg.trim().to_string())),
            "settings" | "config" => self.open_settings("main", ""),
            "refresh" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then refresh");
                }
                self.handle.send(Command::Refresh);
            }
            "race" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then start a race");
                }
                let capable: Vec<String> = self.models.iter().filter(|m| m.capabilities.tools).map(|m| m.id.clone()).collect();
                let words: Vec<&str> = arg.split_whitespace().collect();
                let named: Vec<String> = words.iter().take_while(|w| capable.iter().any(|m| m == *w)).take(3).map(|w| w.to_string()).collect();
                let task = words[named.len()..].join(" ");
                if arg.trim().is_empty() && capable.len() >= 2 {
                    // Nothing typed after it: ask for the models and the task one at a time.
                    let models = format!("Models you can race: {}.", capable.join(", "));
                    self.overlay = Some(Overlay::Form {
                        title: FORM_RACE.to_string(),
                        fields: vec![
                            FormField { label: "First model", hint: format!("Each model works in its own copy of the project, so your files are not touched while they run. {models}"), value: capable[0].clone(), secret: false },
                            FormField { label: "Second model", hint: models.clone(), value: capable[1].clone(), secret: false },
                            FormField { label: "Task", hint: "What both should do. Afterwards you see what each one changed and keep one result, or none. Each model's work is charged as usual. Needs a git repository with at least one commit.".to_string(), value: String::new(), secret: false },
                        ],
                        index: 0,
                    });
                    return;
                }
                if named.len() < 2 || task.trim().is_empty() {
                    return self.push(Kind::Notice(format!(
                        "A race gives the same task to two (or three) models at once. Each works in its own copy of the project, so your files are not touched while they run. Then you see what each one changed and keep one result, or none.\n\n  /race <model> <model> <task>\n  e.g. /race {} Add input validation to the signup form and a test for it\n\nModels you can race: {}\nIt needs a git repository with at least one commit. Each model's work is charged as usual, so a race costs about as much as doing the task once per model.",
                        capable.iter().take(2).cloned().collect::<Vec<_>>().join(" "),
                        capable.join(", ")
                    )));
                }
                let text = format!("/race {} {task}", named.join(" "));
                self.push(Kind::User(text.clone()));
                self.own_messages.push_back(text);
                self.handle.send(Command::Race { models: named, task });
            }
            "route" => {
                match arg.trim() {
                    "" => {}
                    "on" | "off" => {
                        self.settings.auto_route = arg.trim() == "on";
                        self.save_settings();
                    }
                    _ => return self.push(Kind::Error("Use /route on, /route off, or /route to see its state.".to_string())),
                }
                self.push(Kind::Notice(if self.settings.auto_route {
                    format!("Auto routing is on. Before each task the fast model decides whether it is simple; simple ones it does itself, the rest go to {} as usual. It saves money and time on small things, and you are told each time it takes one. Goals always use the main model. Turn it off with /route off.", self.state.model)
                } else {
                    "Auto routing is off: every task goes to the model you chose. /route on lets the fast model take the simple ones (cheaper and quicker).".to_string()
                }));
            }
            "run" => self.run_runbook(arg),
            "schedule" => self.run_schedule(arg),
            "crew" => self.run_crew(arg),
            "secrets" => {
                match arg.trim() {
                    "" => {}
                    "on" => {
                        self.settings.secrets_hidden = true;
                        self.save_settings();
                    }
                    "off" => {
                        self.settings.secrets_hidden = false;
                        self.save_settings();
                    }
                    _ => return self.push(Kind::Error("Use /secrets on, /secrets off, or /secrets to see its state.".to_string())),
                }
                self.push(Kind::Notice(if !self.settings.secrets_hidden {
                    "The secret firewall is off: the AI reads files and command output exactly as they are, including any keys and passwords in them. Turn it on with /secrets on.".to_string()
                } else {
                    "The secret firewall is on. Keys, tokens and passwords in files and command output (env files, private keys, passwords inside addresses) are replaced with [hidden secret] before the AI reads them, so they never leave this computer. The files themselves are not changed, and the AI is stopped from writing the placeholder over a real value. It cannot catch every possible secret. Turn it off with /secrets off.".to_string()
                }));
            }
            "deploy" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then deploy");
                }
                let mut parts = arg.split_whitespace();
                let Some(folder) = parts.next() else {
                    // No folder named: ask for it instead of printing instructions.
                    self.overlay = Some(Overlay::Form {
                        title: FORM_DEPLOY.to_string(),
                        fields: vec![
                            FormField {
                                label: "Folder",
                                hint: "The folder to publish, e.g. dist (or . for this folder). It needs index.html at its top level, so build the project first if it has a build step. Hidden files and node_modules are never uploaded.".to_string(),
                                value: String::new(),
                                secret: false,
                            },
                            FormField {
                                label: "Address",
                                hint: "Optional. A name gives you <name>.lessstrict.app. Blank lets LS Code choose, and publishing the same folder again updates the same site.".to_string(),
                                value: String::new(),
                                secret: false,
                            },
                        ],
                        index: 0,
                    });
                    return;
                };
                self.handle.send(Command::Deploy { folder: folder.to_string(), name: parts.next().map(str::to_string) });
            }
            "sites" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                self.handle.send(Command::Sites(arg.trim().to_string()));
            }
            "daemon" | "service" => {
                let sub = arg.trim();
                let mut parts = sub.split_whitespace();
                let verb = parts.next().unwrap_or("");
                let rest = parts.next().unwrap_or("");
                match verb {
                    "" => {
                        let tx = self.async_tx.clone();
                        self.flash("Checking background service…");
                        tokio::spawn(async move {
                            let status = crate::daemon::inspect().await;
                            let _ = tx.send(AsyncUpdate::DaemonPicker(status));
                        });
                    }
                    "status" => {
                        let notes = self.notes.clone();
                        tokio::spawn(async move {
                            let status = crate::daemon::inspect().await;
                            let _ = notes.send(Kind::Notice(crate::daemon::format_status_text(&status)));
                        });
                    }
                    "restart" => {
                        let force = rest == "--force" || rest == "force" || sub.contains("--force");
                        let tx = self.async_tx.clone();
                        let notes = self.notes.clone();
                        self.push(Kind::Notice(if force {
                            "Stopping blocking tasks and switching the background service…".to_string()
                        } else {
                            "Restarting the background service…".to_string()
                        }));
                        tokio::spawn(async move {
                            match crate::daemon::restart(force, None).await {
                                Ok(crate::daemon::RestartOutcome::Switched { from_version, to_version, stopped_blockers }) => {
                                    let extra = if stopped_blockers > 0 {
                                        format!(" ({stopped_blockers} active item{} stopped/paused)", if stopped_blockers == 1 { "" } else { "s" })
                                    } else {
                                        String::new()
                                    };
                                    let _ = tx.send(AsyncUpdate::ServiceSwitched {
                                        message: format!("Background service switched from LS Code {from_version} to LS Code {to_version}{extra}. Start `lscode` again to continue."),
                                        quit: true,
                                    });
                                }
                                Ok(crate::daemon::RestartOutcome::Started { version }) => {
                                    let _ = tx.send(AsyncUpdate::ServiceSwitched {
                                        message: format!("Started background service (LS Code {version})."),
                                        quit: false,
                                    });
                                }
                                Ok(crate::daemon::RestartOutcome::Blocked { status }) => {
                                    let _ = notes.send(Kind::Notice(format!(
                                        "{}\nRun `/daemon restart --force` (or open `/daemon`) to stop those tasks and switch immediately.",
                                        crate::daemon::format_status_text(&status)
                                    )));
                                }
                                Err(e) => {
                                    let _ = notes.send(Kind::Error(format!("Could not restart background service: {e}")));
                                }
                            }
                        });
                    }
                    "stop" => {
                        let tx = self.async_tx.clone();
                        let notes = self.notes.clone();
                        tokio::spawn(async move {
                            match crate::daemon::stop_and_wait(Duration::from_secs(8)).await {
                                Ok(true) => {
                                    let _ = tx.send(AsyncUpdate::ServiceSwitched {
                                        message: "Background service stopped. Start `lscode` again when ready.".to_string(),
                                        quit: true,
                                    });
                                }
                                Ok(false) => {
                                    let _ = notes.send(Kind::Notice("The background service is not running.".to_string()));
                                }
                                Err(e) => {
                                    let _ = notes.send(Kind::Error(format!("Could not stop background service: {e}")));
                                }
                            }
                        });
                    }
                    "cancel" => {
                        let target = rest.trim().to_string();
                        if target.is_empty() {
                            return self.push(Kind::Error("Usage: /daemon cancel <session-id|bg-id>  (or open /daemon to pick from the list).".to_string()));
                        }
                        let notes = self.notes.clone();
                        let end = sub.contains("--force");
                        tokio::spawn(async move {
                            match crate::daemon::stop_session(&target, end).await {
                                Ok(msg) => {
                                    let _ = notes.send(Kind::Notice(msg));
                                }
                                Err(e) => {
                                    let _ = notes.send(Kind::Error(format!("Could not stop {target}: {e}")));
                                }
                            }
                        });
                    }
                    _ => {
                        self.push(Kind::Notice(
                            "Background service commands:\n  /daemon                   inspect tasks holding handover and stop/restart interactively\n  /daemon status            show detailed service version and active blockers\n  /daemon restart --force   stop active tasks and switch immediately to this LS Code version\n  /daemon cancel <id>       stop a single blocking session or background task\n  /daemon stop              stop the background service cleanly".to_string()
                        ));
                    }
                }
            }
            "update" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then update");
                }
                if crate::store::packaged() {
                    let opened = crate::store::open_store().is_ok();
                    let msg = if opened {
                        format!("Opened Microsoft Store for LS Code ({}). {}", crate::store::STORE_WEB_URL, crate::store::UPDATE_NOTE)
                    } else {
                        crate::store::UPDATE_NOTE.to_string()
                    };
                    return self.push(Kind::Notice(msg));
                }
                self.push(Kind::Notice("Checking for a newer version...".to_string()));
                self.handle.send(Command::Update);
            }
            "logout" => {
                self.signed_out = true;
                self.quit = true;
            }
            "remote" => {
                if let Some(rest) = arg.trim().strip_prefix("lock") {
                    let passphrase = rest.trim();
                    if passphrase.is_empty() {
                        return self.push(Kind::Notice(format!(
                            "{}\n  /remote lock <passphrase>   set or change it (at least 8 characters; a few random words work well)\n  /remote unlock              remove it\nWith a lock, everything remote control sends is encrypted on this computer with a key made from your passphrase, and commands are only obeyed when they were encrypted with it. The dashboard asks for the passphrase and decrypts in your browser. LessStrict and the relay only ever see scrambled data, and someone who gets into your LessStrict account still cannot read or control anything here. The passphrase cannot be recovered: if you forget it, set a new one here.",
                            if crate::lock::load().is_some() { "Remote control is locked with a passphrase." } else { "Remote control has no lock." }
                        )));
                    }
                    return match crate::lock::set(passphrase) {
                        Ok(()) => self.push(Kind::Notice("Remote control is now locked. Open the dashboard and enter the same passphrase to see and control this computer's sessions. It applies within a few seconds; pages that are open will ask for it.".to_string())),
                        Err(e) => self.push(Kind::Error(e)),
                    };
                }
                if arg.trim() == "unlock" {
                    crate::lock::clear();
                    return self.push(Kind::Notice("The lock is removed. Remote control now sends sessions without your passphrase, protected only by the connection's own encryption and your LessStrict sign-in.".to_string()));
                }
                if arg.trim().is_empty() {
                    return self.open_settings("remote", "");
                }
                let want = match arg.trim() {
                    "status" => None,
                    "on" => Some(true),
                    "off" => Some(false),
                    _ => return self.push(Kind::Error("Use /remote on, /remote off, /remote lock, or /remote to see its state.".to_string())),
                };
                if !self.handle.is_remote() {
                    return self.push(Kind::Notice("Remote control needs the background service, which could not be started for this session.".to_string()));
                }
                if want == Some(true) && !self.remote_available {
                    return self.push(Kind::Notice("Remote control is not switched on at LessStrict yet.".to_string()));
                }
                if let Some(on) = want {
                    self.settings.remote_enabled = on;
                    self.save_shared(|f| f.remote_enabled = on);
                }
                let notes = self.notes.clone();
                let site = crate::api::base_url();
                tokio::spawn(async move {
                    // Give a fresh connection a moment, so the answer says whether it worked.
                    let first = crate::daemon::remote(want).await;
                    let state = if want == Some(true) {
                        tokio::time::sleep(Duration::from_millis(2500)).await;
                        crate::daemon::remote(None).await
                    } else {
                        first
                    };
                    let _ = notes.send(match state {
                        None => Kind::Error("The background service did not answer.".to_string()),
                        Some((true, status)) if status == "connected" => Kind::Notice(format!(
                            "Remote control is on and this computer is connected. Open {site}/dashboard/lscode to watch and control its sessions from anywhere. {} Turn it off with /remote off.",
                            if crate::lock::load().is_some() { "It is locked: the dashboard needs your passphrase, and nothing can be read or done here without it." } else { "Anyone signed in to your LessStrict account can then send tasks and approve actions here. Add a passphrase with /remote lock so that the account alone is not enough." }
                        )),
                        Some((true, status)) => Kind::Notice(format!("Remote control is on, but this computer is {status}. It keeps trying.")),
                        Some((false, _)) => Kind::Notice("Remote control is off. Nothing outside this computer can see or control its sessions. Turn it on with /remote on.".to_string()),
                    });
                });
            }
            "detach" => {
                if !self.handle.is_remote() {
                    return self.push(Kind::Notice("This session runs inside this window, so it cannot be left running. (The background service could not be started.)".to_string()));
                }
                self.handle.leave(false);
                self.farewell = Some("The session keeps running. Open it again with: lscode attach".to_string());
                self.quit = true;
            }
            "quit" | "exit" => self.quit = true,
            // A skill's name works as a command: /debug, /code-review the last commit, ...
            "agents" => {
                let found = crate::custom::agents(&self.cwd);
                let mut s = String::new();
                if found.is_empty() {
                    s.push_str("No agents yet. An agent is a helper with its own instructions that the AI hands work to.\n");
                } else {
                    s.push_str("Your agents (the AI hands work to them; ask for one by name)\n");
                    for a in &found {
                        // A model this account does not have is not used; say so instead of naming it as if it were.
                        let model = match &a.model {
                            Some(m) if self.models.iter().any(|x| x.id.eq_ignore_ascii_case(m) || x.name.eq_ignore_ascii_case(m)) => format!("  ·  {m}"),
                            Some(m) => format!("  ·  {m} is not on your account, so it uses the usual model"),
                            None => String::new(),
                        };
                        let reads = if a.read_only { "  ·  reads only" } else { "" };
                        s.push_str(&format!("  {:<20} {}  ·  {}{reads}{model}\n", a.name, crate::tools::clip(&a.description, 90), a.origin));
                    }
                }
                for skipped in crate::custom::skipped_agents(&self.cwd) {
                    s.push_str(&format!("  Not used: {}: {}\n", crate::tools::display_path(&self.cwd, &skipped.path), skipped.why));
                }
                s.push_str("\nTo make one, save a file .lscode/agents/<name>.md in the project (or ~/.lscode/agents/ for every project):\n  ---\n  description: when to use it\n  model: a model id (optional)\n  ---\n  Its instructions.\nAgents written for other tools in .claude/agents and .opencode/agents are read too. /refresh picks up new files.");
                self.push(Kind::Notice(s));
            }
            "commands" => {
                let reserved = crate::agent::reserved_commands();
                let found = crate::custom::commands_except(&self.cwd, &reserved);
                let mut s = String::new();
                if found.is_empty() {
                    s.push_str("No commands of your own yet. A command is a prompt you save once and send by typing /<name>.\n");
                } else {
                    s.push_str("Your commands\n");
                    for c in &found {
                        let name = match c.argument_hint.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
                            Some(hint) => format!("{} {hint}", c.name),
                            None => c.name.clone(),
                        };
                        s.push_str(&format!("  /{:<20} {}  ·  {}\n", name, crate::tools::clip(&c.description, 90), c.origin));
                    }
                }
                for skipped in crate::custom::skipped_commands(&self.cwd, &reserved) {
                    s.push_str(&format!("  Not used: {}: {}\n", crate::tools::display_path(&self.cwd, &skipped.path), skipped.why));
                }
                s.push_str("\nTo make one, save a file .lscode/commands/<name>.md in the project (or ~/.lscode/commands/ for every project). Its text is the prompt; $ARGUMENTS stands for what you type after the name, $1 and $2 for single words.\nCommands written for other tools in .claude/commands and .opencode/commands are read too. /refresh picks up new files.");
                self.push(Kind::Notice(s));
            }
            other if self.skills.iter().any(|(n, _, origin)| n == other && (origin == "command" || origin.starts_with("plugin:"))) => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                // The engine puts the custom/plugin command's expanded text in; the conversation shows what was typed.
                let text = if arg.trim().is_empty() { format!("/{other}") } else { format!("/{other} {}", arg.trim()) };
                self.push(Kind::User(text.clone()));
                self.own_messages.push_back(text.clone());
                self.handle.send(Command::Submit(text));
            }
            other if self.skills.iter().any(|(n, _, _)| n == other) => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                let text = if arg.trim().is_empty() { format!("Use the {other} skill.") } else { format!("Use the {other} skill: {}", arg.trim()) };
                self.push(Kind::User(text.clone()));
                self.own_messages.push_back(text.clone());
                self.handle.send(Command::Submit(text));
            }
            // A command file saved since the list was last read still works the moment it exists.
            other if crate::custom::typed_command(&self.cwd, &format!("/{other}"), &crate::agent::reserved_commands()).is_some() => {
                if self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                let text = if arg.trim().is_empty() { format!("/{other}") } else { format!("/{other} {}", arg.trim()) };
                self.push(Kind::User(text.clone()));
                self.own_messages.push_back(text.clone());
                self.handle.send(Command::Submit(text));
            }
            other => self.push(Kind::Error(format!("There is no command /{other}. Type / to see the list."))),
        }
    }

    /// `/run`, `/run <name> [more]`, `/run save [me] <name>`, `/run delete <name>`.
    fn run_runbook(&mut self, arg: &str) {
        use crate::runbooks;
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] => {
                let all = runbooks::list(&self.cwd);
                let mut s = String::new();
                if all.is_empty() {
                    s.push_str("No runbooks yet. A runbook is a task worth keeping, saved as a text file and run again by name.\n");
                } else {
                    s.push_str("Runbooks\n");
                    for r in &all {
                        s.push_str(&format!("  {:<18} {}{}\n", r.name, crate::tools::clip(&r.about, 70), if r.personal { "  (yours, all projects)" } else { "" }));
                    }
                }
                s.push_str("\n  /run <name> [anything to add]   run one\n  /run save <name>                save the last task you sent, for this project (.lscode/runbooks)\n  /run save me <name>             save it for yourself, for every project\n  /run delete <name>\nThey are plain .md files, so you can also write and edit them by hand.");
                self.push(Kind::Notice(s));
            }
            ["save", rest @ ..] => {
                let (personal, name) = match rest {
                    ["me", name] => (true, *name),
                    [name] => (false, *name),
                    _ => return self.push(Kind::Error("Use /run save <name>, or /run save me <name>.".to_string())),
                };
                let Some(last) = self.history.iter().rev().find(|h| !h.starts_with('/')).cloned() else {
                    return self.push(Kind::Error("There is no task to save yet. Send the task once, then save it.".to_string()));
                };
                match runbooks::save(&self.cwd, name, &last, personal) {
                    Ok(path) => self.push(Kind::Notice(format!("Saved your last task as the runbook \"{}\" ({}). Run it with /run {}.", name.to_lowercase(), path.display(), name.to_lowercase()))),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["delete", name] => match runbooks::delete(&self.cwd, name) {
                Ok(()) => self.push(Kind::Notice(format!("Deleted the runbook \"{}\".", name.to_lowercase()))),
                Err(e) => self.push(Kind::Error(e)),
            },
            [name, extra @ ..] => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then run it");
                }
                match runbooks::load(&self.cwd, name) {
                    Ok(mut text) => {
                        if !extra.is_empty() {
                            text.push_str(&format!("\n\n{}", extra.join(" ")));
                        }
                        self.push(Kind::User(text.clone()));
                        self.own_messages.push_back(text.clone());
                        self.handle.send(Command::Submit(text));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
        }
    }

    /// `/crew`, `/crew start <name>`, `/crew stop <name>`, `/crew ok <name>`, `/crew remove <name>`,
    /// `/crew nonstop <name> on|off`.
    fn run_crew(&mut self, arg: &str) {
        use crate::crew;
        let (verb, name) = arg.trim().split_once(char::is_whitespace).map(|(v, n)| (v, n.trim())).unwrap_or((arg.trim(), ""));
        if verb.is_empty() {
            return self.push(Kind::Notice(crew::describe()));
        }
        if verb == "nonstop" {
            // The last word is on or off; the crew's name is what stands before it.
            let (which, last) = name.rsplit_once(char::is_whitespace).map(|(w, l)| (w.trim(), l)).unwrap_or(("", name));
            let on = match last.to_ascii_lowercase().as_str() {
                "on" | "yes" => true,
                "off" | "no" => false,
                _ => return self.push(Kind::Error("Use: /crew nonstop <crew> on   or   /crew nonstop <crew> off".to_string())),
            };
            let Some(found) = crew::find(which) else {
                return self.push(Kind::Error(if which.is_empty() { "Say which crew: /crew nonstop <crew> on".to_string() } else { format!("There is no crew called \"{which}\". Type /crew to see them.") }));
            };
            return match crew::set_pace(&found.crew.id, Some(on), None) {
                Ok(said) => self.push(Kind::Notice(said)),
                Err(e) => self.push(Kind::Error(e)),
            };
        }
        if verb == "model" {
            // Names can be several words, so the three parts are set apart with a bar.
            let parts: Vec<&str> = name.split('|').map(str::trim).collect();
            let [which, robot, model] = parts.as_slice() else {
                return self.push(Kind::Error("Use: /crew model <crew> | <robot or all> | <model or default>".to_string()));
            };
            let Some(found) = crew::find(which) else {
                return self.push(Kind::Error(format!("There is no crew called \"{which}\". Type /crew to see them.")));
            };
            let robot = if robot.eq_ignore_ascii_case("all") { "" } else { robot };
            return match crew::act(&serde_json::json!({ "what": "crew_robot_model", "crew": found.crew.id, "robot": robot, "model": model }), &self.cwd, &self.models) {
                Ok(said) => self.push(Kind::Notice(said)),
                Err(e) => self.push(Kind::Error(e)),
            };
        }
        if !matches!(verb, "start" | "stop" | "ok" | "remove") {
            return self.push(Kind::Error("I did not understand that. Type /crew to see what it can do.".to_string()));
        }
        let Some(found) = crew::find(name) else {
            return self.push(Kind::Error(if name.is_empty() { format!("Say which crew: /crew {verb} <name>.") } else { format!("There is no crew called \"{name}\". Type /crew to see them.") }));
        };
        let what = match verb {
            "start" => "crew_start",
            "stop" => "crew_stop",
            "ok" => "crew_decide",
            _ => "crew_remove",
        };
        match crew::act(&serde_json::json!({ "what": what, "crew": found.crew.id, "yes": true }), &self.cwd, &self.models) {
            Ok(said) => self.push(Kind::Notice(said)),
            Err(e) => self.push(Kind::Error(e)),
        }
    }

    /// `/schedule`, `/schedule add <when> <task>`, `/schedule run <n>`, `/schedule remove <n>`.
    fn run_schedule(&mut self, arg: &str) {
        use crate::schedule;
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] => self.push(Kind::Notice(schedule::describe())),
            ["add", rest @ ..] => {
                if !self.handle.is_remote() {
                    return self.push(Kind::Notice("Scheduled tasks need the background service, which could not be started for this session.".to_string()));
                }
                let made = schedule::parse_when(rest).and_then(|(when, used)| schedule::add(when, &self.cwd, &rest[used..].join(" "), self.state.mode));
                match made {
                    Ok(job) => {
                        let caution = schedule::caution(job.mode);
                        self.push(Kind::Notice(format!("Scheduled {}: {}\n{caution} Each run uses your plan like any task. See them all with /schedule.", schedule::describe_when(&job.when), crate::tools::clip(&job.task, 120))));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["remove", n] | ["run", n] => {
                let Ok(n) = n.parse::<usize>() else { return self.push(Kind::Error("Give the number of the task, as /schedule lists it.".to_string())) };
                let res = if words[0] == "remove" { schedule::remove(n).map(|j| format!("Removed: {}", crate::tools::clip(&j.task, 100))) } else { schedule::run_now(n).map(|j| format!("Starting now in the background: {}. The result will show in /schedule (and in Telegram if it is connected).", crate::tools::clip(&j.task, 100))) };
                match res {
                    Ok(t) => self.push(Kind::Notice(t)),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["pause", n] | ["resume", n] => {
                let enable = words[0] == "resume";
                match schedule::set_enabled(n, enable) {
                    Ok(j) => self.push(Kind::Notice(format!(
                        "{} scheduled task {}: {}",
                        if enable { "Resumed" } else { "Paused" },
                        j.id,
                        crate::tools::clip(&j.task, 100)
                    ))),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            // A task's latest run, opened to be read. Carrying on in it makes it a conversation of the user's own.
            ["open", n] => match n.parse::<usize>().map_err(|_| "Give the number of the task, as /schedule lists it.".to_string()).and_then(schedule::run_of) {
                Ok(run) if self.busy => {
                    let _ = run;
                    self.flash("Stop the current task first (esc), then open the run");
                }
                Ok(run) => self.resume(run),
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => self.push(Kind::Error("I did not understand that. Type /schedule to see what it can do.".to_string())),
        }
    }

    fn refresh_plugin_badge(&mut self) {
        let all = crate::plugins::discover_all(&self.cwd);
        let active = all.iter().filter(|p| p.active).count();
        let untrusted = all.iter().filter(|p| p.origin == "project" && !p.trusted).count();
        self.plugin_badge = if active == 0 && untrusted == 0 {
            String::new()
        } else if untrusted > 0 {
            format!("{active} plugins ({untrusted} untrusted)")
        } else {
            format!("{active} plugin{}", if active == 1 { "" } else { "s" })
        };
    }

    fn run_plugins_cmd(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] | ["list"] => {
                let all = crate::plugins::discover_all(&self.cwd);
                if all.is_empty() {
                    return self.push(Kind::Notice("No runtime plugins installed. Create one with `/plugins create <id>` or open Settings → Plugins.".to_string()));
                }
                let mut lines = vec![format!("Runtime Plugins ({}):", all.len())];
                for p in &all {
                    let st = if p.active { "active" } else if !p.trusted { "untrusted" } else { "disabled" };
                    lines.push(format!("  {} v{} [{} · {}] — {} hooks, {} tools, {} cmds", p.manifest.id, p.manifest.version, p.origin, st, p.manifest.hooks.len(), p.manifest.tools.len(), p.manifest.commands.len()));
                }
                lines.push("\nUse `/plugins` (no args) for interactive controls, or `/plugins enable|disable|trust|untrust|test|create|remove <id>`.".to_string());
                self.push(Kind::Notice(lines.join("\n")));
            }
            ["enable", id] | ["disable", id] => {
                let on = words[0] == "enable";
                match crate::plugins::set_enabled(id, on) {
                    Ok(()) => {
                        self.handle.send(Command::ReloadPlugins);
                        self.refresh_plugin_badge();
                        self.push(Kind::Notice(format!("{} plugin `{id}`.", if on { "Enabled" } else { "Disabled" })));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["trust", id] | ["untrust", id] => {
                let trust = words[0] == "trust";
                match crate::plugins::trust_project_plugin(&self.cwd, id, trust) {
                    Ok(msg) => {
                        self.handle.send(Command::ReloadPlugins);
                        self.refresh_plugin_badge();
                        self.push(Kind::Notice(msg));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["test", id] => match crate::plugins::test_plugin(&self.cwd, id) {
                Ok(rep) => self.push(Kind::Notice(serde_json::to_string_pretty(&rep).unwrap_or_default())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["create", id, rest @ ..] => {
                let scope = if rest.contains(&"--project") { "project" } else { "personal" };
                match crate::plugins::create_scaffold(&self.cwd, scope, id, "") {
                    Ok(p) => {
                        self.handle.send(Command::ReloadPlugins);
                        self.refresh_plugin_badge();
                        self.push(Kind::Notice(format!("Created starter plugin `{id}` at {}.", p.display())));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["remove", id] => match crate::plugins::remove_plugin(&self.cwd, id) {
                Ok(r) => {
                    self.handle.send(Command::ReloadPlugins);
                    self.refresh_plugin_badge();
                    self.push(Kind::Notice(format!("Removed plugin `{r}`.")));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => self.push(Kind::Error("Usage: /plugins [list|enable|disable|trust|untrust|test|create|remove <id>]".to_string())),
        }
    }

    fn run_workflows_cmd(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] | ["list"] => {
                let list = crate::workflows::load();
                if list.is_empty() {
                    return self.push(Kind::Notice("No workflows configured. Create one with `lscode workflows add` or Settings → Workflows.".to_string()));
                }
                let mut lines = vec![format!("Workflows ({}):", list.len())];
                for w in &list {
                    let sched = w.schedule.as_ref().map(|s| format!(" · {}", crate::schedule::describe_when(s))).unwrap_or_default();
                    lines.push(format!("  {} [{} · {}{sched}] — {} runs", w.slug, w.source.label(), if w.enabled { "on" } else { "off" }, w.run_count));
                }
                lines.push("\nUse `/workflows` (no args) for interactive controls, or `/workflows toggle|test|remove <slug>`.".to_string());
                self.push(Kind::Notice(lines.join("\n")));
            }
            ["toggle", slug] => {
                let cur = crate::workflows::load().into_iter().find(|w| w.slug.eq_ignore_ascii_case(slug) || w.id == *slug);
                match cur {
                    Some(w) => match crate::workflows::set_enabled(&w.id, !w.enabled) {
                        Ok(nw) => self.push(Kind::Notice(format!("Workflow `{}` {}.", nw.slug, if nw.enabled { "enabled" } else { "disabled" }))),
                        Err(e) => self.push(Kind::Error(e)),
                    },
                    None => self.push(Kind::Error(format!("No workflow `{slug}` found."))),
                }
            }
            ["test", slug] => {
                let out = crate::workflows::trigger_manual(slug, "manual", &serde_json::json!({}), true, None);
                self.push(Kind::Notice(format!("{}\nPreview: {}", out.message, out.prompt_preview)));
            }
            ["remove", slug] => match crate::workflows::remove(slug) {
                Ok(w) => self.push(Kind::Notice(format!("Removed workflow `{}`.", w.slug))),
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => self.push(Kind::Error("Usage: /workflows [list|toggle|test|remove <slug>]".to_string())),
        }
    }

    fn run_skills_cmd(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            ["audit"] => {
                let rep = crate::skills::audit_skills(&self.cwd);
                self.push(Kind::Notice(rep.format_report()));
            }
            ["proposals"] => {
                let props = crate::skills::list_proposals(false);
                if props.is_empty() {
                    return self.push(Kind::Notice("No pending skill maintenance proposals.".to_string()));
                }
                let lines: Vec<String> = props
                    .iter()
                    .map(|p| format!("  [{}] {:?} `{}` — {}\n      {}", p.id, p.kind, p.skill_name, p.title, p.reason))
                    .collect();
                self.push(Kind::Notice(format!("Pending skill proposals:\n{}\n\nApprove with `/skills approve <id>` or dismiss with `/skills dismiss <id>`.", lines.join("\n"))));
            }
            ["approve", id] => match crate::skills::approve_proposal(&self.cwd, id) {
                Ok(msg) => {
                    self.handle.send(Command::ReloadSkills);
                    self.push(Kind::Notice(msg));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            ["dismiss", id] => match crate::skills::dismiss_proposal(id) {
                Ok(msg) => self.push(Kind::Notice(msg)),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["consolidate", keep, merge] => match crate::skills::consolidate_skills(&self.cwd, keep, merge) {
                Ok(msg) => {
                    self.handle.send(Command::ReloadSkills);
                    self.push(Kind::Notice(msg));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            ["prune"] => match crate::skills::prune_orphan_stats(&self.cwd) {
                Ok(n) => self.push(Kind::Notice(format!("Pruned {n} orphaned skill telemetry entr{}.", if n == 1 { "y" } else { "ies" }))),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["snapshots", rest @ ..] => {
                let filter = rest.first().copied();
                let snaps = crate::skills::list_snapshots(filter);
                if snaps.is_empty() {
                    return self.push(Kind::Notice("No skill backup snapshots found.".to_string()));
                }
                let lines: Vec<String> = snaps.iter().take(20).map(|s| format!("  [{}] `{}` ({}, {} bytes, op={})", s.id, s.skill_name, s.scope, s.bytes, s.op)).collect();
                self.push(Kind::Notice(format!("Skill backup snapshots:\n{}\n\nRestore with `/skills rollback <name> [snapshot_id]`.", lines.join("\n"))));
            }
            ["rollback", name, rest @ ..] => match crate::skills::rollback_skill(&self.cwd, name, rest.first().copied()) {
                Ok(msg) => {
                    self.handle.send(Command::ReloadSkills);
                    self.push(Kind::Notice(msg));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => {
                if self.skills.is_empty() {
                    return self.push(Kind::Notice(
                        "No skills yet. A skill is a folder with a SKILL.md file; run `/skills audit` or `/skills proposals` to inspect maintenance.".to_string(),
                    ));
                }
                let telemetry = crate::skills::load_telemetry();
                let mut s = String::from("Skills (run `/skills audit`, `/skills proposals`, `/skills snapshots`, or `/<name>`)\n");
                for (name, about, origin) in &self.skills {
                    let stat = telemetry.get(&name.to_ascii_lowercase());
                    let u = match stat {
                        Some(t) if t.uses > 0 => format!("  ·  {}× ({}/{} ok)", t.uses, t.successes, t.successes + t.failures),
                        _ => String::new(),
                    };
                    s.push_str(&format!("  /{name:<20} {origin:<9} {}{u}\n", crate::tools::clip(about, 76)));
                }
                self.push(Kind::Notice(s));
            }
        }
    }

    /// Syncs ONLY skill/MCP enable state written by marketplace helpers into the active session
    /// without clobbering session-only settings (such as permission mode, temperature, or guard).
    fn sync_marketplace_settings(&mut self, mcp_toggles: &[(&str, bool)], mcp_removed: &[&str], reload_mcp: bool, reload_skills: bool) {
        let disk = crate::settings::Settings::load();
        self.settings.disabled_skills = disk.disabled_skills;
        self.settings.enabled_skills = disk.enabled_skills;
        for (name, enabled) in mcp_toggles {
            self.settings.set_mcp(name, !*enabled);
        }
        for name in mcp_removed {
            self.settings.mcp_off.retain(|n| n != name);
            self.settings.mcp_on.retain(|n| n != name);
        }
        self.save_settings();
        if reload_mcp {
            self.handle.send(Command::ReloadMcp);
        }
        if reload_skills {
            self.handle.send(Command::ReloadSkills);
        }
    }

    /// `/marketplace`: list, search, inspect, install, test, enable/disable/remove, sources.
    fn run_marketplace(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] | ["list"] => {
                let v = crate::marketplace::view_summary(&self.cwd);
                let mut lines = vec![
                    "LSCode Marketplace — MCP Servers, Agent Skills & Open Plugins".to_string(),
                    String::new(),
                ];
                let plugins = v["installed"]["plugins"].as_array().map(|a| a.len()).unwrap_or(0);
                let mcps = v["installed"]["mcps"].as_array().map(|a| a.len()).unwrap_or(0);
                let skills_n = v["installed"]["skills"]
                    .as_array()
                    .map(|a| a.iter().filter(|s| !s["builtin"].as_bool().unwrap_or(false)).count())
                    .unwrap_or(0);
                lines.push(format!("Installed: {plugins} plugin(s), {mcps} MCP server(s), {skills_n} custom skill(s)."));
                if let Some(arr) = v["installed"]["plugins"].as_array() {
                    for p in arr {
                        lines.push(format!(
                            "  plugin  {} [{}]  ({})",
                            p["name"].as_str().unwrap_or(""),
                            if p["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                            p["id"].as_str().unwrap_or("")
                        ));
                    }
                }
                if let Some(arr) = v["installed"]["mcps"].as_array() {
                    for m in arr {
                        lines.push(format!(
                            "  mcp     {} [{}]  ({})",
                            m["name"].as_str().unwrap_or(""),
                            if m["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                            m["transport"].as_str().unwrap_or("stdio")
                        ));
                    }
                }
                if let Some(arr) = v["installed"]["skills"].as_array() {
                    for s in arr.iter().filter(|s| !s["builtin"].as_bool().unwrap_or(false)) {
                        lines.push(format!(
                            "  skill   {} [{}]  ({})",
                            s["name"].as_str().unwrap_or(""),
                            if s["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                            s["origin"].as_str().unwrap_or("personal")
                        ));
                    }
                }
                lines.push(String::new());
                lines.push("Commands here:\n  /marketplace                                     open interactive Marketplace screen\n  /marketplace search <mcp|skills|plugins> [query] search live registries\n  /marketplace inspect <mcp|skill|plugin> <target> security-inspect before installing\n  /marketplace install <mcp|skill|plugin> <target> [--project] [--yes]\n  /marketplace test <mcp-name>                     live-test an installed MCP server\n  /marketplace enable|disable|remove <plugin|mcp|skill> <id>\n  /marketplace sources [list | add <owner/repo|url> | remove <name> | enable|disable <name>]".to_string());
                self.push(Kind::Notice(lines.join("\n")));
            }
            ["search", kind, rest @ ..] => {
                let kind_s = kind.to_ascii_lowercase();
                let query = rest.join(" ");
                let (notes, cwd) = (self.notes.clone(), self.cwd.clone());
                self.push(Kind::Notice(format!("Searching {kind_s} catalog{}...", if query.is_empty() { String::new() } else { format!(" for \"{query}\"") })));
                tokio::spawn(async move {
                    let msg = match kind_s.as_str() {
                        "mcp" | "mcps" => {
                            let page = crate::marketplace::search_mcp(&query, None, "all", 18).await;
                            let mut out = Vec::new();
                            if let Some(err) = page.source_error {
                                out.push(format!("Note: {err}"));
                            }
                            out.push(format!("MCP Registry results ({}):", page.items.len()));
                            for it in page.items {
                                let tag = if it.installed { " [installed]" } else { "" };
                                let ver = if it.verified { "✓" } else { " " };
                                out.push(format!("  {ver} {:<22} ({:<6}) {}{}", it.slug, it.transport, crate::tools::clip(&it.description, 68), tag));
                            }
                            out.push("\nInspect: /marketplace inspect mcp <slug>  ·  Install: /marketplace install mcp <slug>".to_string());
                            Kind::Notice(out.join("\n"))
                        }
                        "skill" | "skills" => {
                            let (items, err) = crate::marketplace::search_skills(&query, &cwd, 18).await;
                            let mut out = Vec::new();
                            if let Some(e) = err {
                                out.push(format!("Note: {e}"));
                            }
                            out.push(format!("Agent Skills results ({}):", items.len()));
                            for it in items {
                                let tag = if it.installed { " [installed]" } else { "" };
                                out.push(format!("  {:<46} {:>7} installs{}", it.id, it.installs, tag));
                            }
                            out.push("\nInspect: /marketplace inspect skill <owner/repo/skill-id>  ·  Install: /marketplace install skill <id>".to_string());
                            Kind::Notice(out.join("\n"))
                        }
                        "plugin" | "plugins" => {
                            let (items, _, err) = crate::marketplace::search_plugins(&query, "all", "all").await;
                            let mut out = Vec::new();
                            if let Some(e) = err {
                                out.push(format!("Note: {e}"));
                            }
                            out.push(format!("Open Plugin results ({} shown of {}):", items.len().min(24), items.len()));
                            for it in items.into_iter().take(24) {
                                let tag = if it.installed { " [installed]" } else if !it.installable { " [manual]" } else { "" };
                                out.push(format!("  {:<26} ({:<12}) {}{}", it.name, it.category, crate::tools::clip(&it.description, 62), tag));
                            }
                            out.push("\nInspect: /marketplace inspect plugin <name>  ·  Install: /marketplace install plugin <name>".to_string());
                            Kind::Notice(out.join("\n"))
                        }
                        other => Kind::Error(format!("Unknown catalog \"{other}\". Use `mcp`, `skills`, or `plugins`.")),
                    };
                    let _ = notes.send(msg);
                });
            }
            ["inspect", kind, target] => {
                let (kind_s, target_s, notes) = (kind.to_ascii_lowercase(), (*target).to_string(), self.notes.clone());
                self.push(Kind::Notice(format!("Running security inspection for {kind_s} \"{target_s}\"...")));
                tokio::spawn(async move {
                    let msg = match kind_s.as_str() {
                        "skill" | "skills" => {
                            let parts: Vec<&str> = target_s.trim().split('/').collect();
                            if parts.len() < 3 {
                                Kind::Error("Pass skill as `owner/repo/skill-id`.".to_string())
                            } else {
                                let repo = format!("{}/{}", parts[0], parts[1]);
                                let sid = parts[2..].join("/");
                                match crate::marketplace::inspect_skill(&repo, &sid).await {
                                    Ok(p) => {
                                        let mut out = vec![
                                            format!("Skill: {} ({}) — {} lines, ~{} prompt tokens", p.name, p.slug, p.lines, p.approx_prompt_tokens),
                                            format!("Source: {}", p.source_url),
                                            format!("Security: [{}] {}", p.security.risk.to_uppercase(), p.security.score_label),
                                        ];
                                        for c in &p.security.checks {
                                            out.push(format!("  - [{}] {}: {}", c.severity, c.title, c.detail));
                                        }
                                        Kind::Notice(out.join("\n"))
                                    }
                                    Err(e) => Kind::Error(e),
                                }
                            }
                        }
                        "plugin" | "plugins" => {
                            let (items, _, _) = crate::marketplace::search_plugins(&target_s, "all", "all").await;
                            match items.into_iter().find(|p| p.name.eq_ignore_ascii_case(&target_s) || p.id.eq_ignore_ascii_case(&target_s)) {
                                None => Kind::Error(format!("Plugin \"{target_s}\" not found.")),
                                Some(item) => match crate::marketplace::inspect_plugin(item).await {
                                    Ok(p) => {
                                        let mut out = vec![
                                            format!("Plugin: {} ({}) by {}", p.item.title, p.item.id, p.item.author),
                                            format!("Components: {} MCP, {} skills, {} commands, {} agents", p.mcp_servers.len(), p.skills.len(), p.commands.len(), p.agents.len()),
                                            format!("Security: [{}] {}", p.security.risk.to_uppercase(), p.security.score_label),
                                        ];
                                        if !p.skipped_scripts.is_empty() {
                                            out.push(format!("Skipped for safety: {}", p.skipped_scripts.join(", ")));
                                        }
                                        for c in &p.security.checks {
                                            out.push(format!("  - [{}] {}: {}", c.severity, c.title, c.detail));
                                        }
                                        Kind::Notice(out.join("\n"))
                                    }
                                    Err(e) => Kind::Error(e),
                                },
                            }
                        }
                        "mcp" | "mcps" => {
                            let page = crate::marketplace::search_mcp(&target_s, None, "all", 20).await;
                            match page.items.into_iter().find(|m| m.slug.eq_ignore_ascii_case(&target_s) || m.id.eq_ignore_ascii_case(&target_s)) {
                                None => Kind::Error(format!("MCP server \"{target_s}\" not found.")),
                                Some(item) => {
                                    let ins = crate::marketplace::inspect_mcp_item(item);
                                    let mut out = vec![format!("MCP: {} ({}) [{}]", ins.item.title, ins.item.id, ins.item.transport)];
                                    if let Some(u) = &ins.item.url {
                                        out.push(format!("URL: {u}"));
                                    } else if let Some(cmd) = &ins.item.command {
                                        out.push(format!("Command: {cmd} {}", ins.item.args.join(" ")));
                                    }
                                    for e in &ins.item.env_vars {
                                        out.push(format!("  env: {}{} — {}", e.name, if e.required { " [required]" } else { "" }, e.description));
                                    }
                                    for h in &ins.item.headers {
                                        out.push(format!("  header: {}{} — {}", h.name, if h.required { " [required]" } else { "" }, h.description));
                                    }
                                    out.push(format!("Security: [{}] {}", ins.security.risk.to_uppercase(), ins.security.score_label));
                                    for c in &ins.security.checks {
                                        out.push(format!("  - [{}] {}: {}", c.severity, c.title, c.detail));
                                    }
                                    Kind::Notice(out.join("\n"))
                                }
                            }
                        }
                        other => Kind::Error(format!("Unknown type \"{other}\". Use `mcp`, `skill`, or `plugin`.")),
                    };
                    let _ = notes.send(msg);
                });
            }
            ["install", kind, target, flags @ ..] => {
                let project = flags.iter().any(|f| *f == "--project");
                let yes = flags.iter().any(|f| *f == "--yes");
                let scope = if project { "project" } else { "personal" };
                let (kind_s, target_s, notes, handle, cwd) = (kind.to_ascii_lowercase(), (*target).to_string(), self.notes.clone(), self.handle.clone(), self.cwd.clone());
                self.push(Kind::Notice(format!("Inspecting & installing {kind_s} \"{target_s}\"...")));
                tokio::spawn(async move {
                    let msg = match kind_s.as_str() {
                        "skill" | "skills" => {
                            let parts: Vec<&str> = target_s.trim().split('/').collect();
                            if parts.len() < 3 {
                                Kind::Error("Pass skill as `owner/repo/skill-id`.".to_string())
                            } else {
                                let repo = format!("{}/{}", parts[0], parts[1]);
                                let sid = parts[2..].join("/");
                                match crate::marketplace::inspect_skill(&repo, &sid).await {
                                    Err(e) => Kind::Error(e),
                                    Ok(preview) if preview.security.risk == "high" && !yes => {
                                        Kind::Error(format!("High-risk security findings in {target_s}. Run `/marketplace inspect skill {target_s}` first, or re-run with `--yes`."))
                                    }
                                    Ok(_) => match crate::marketplace::install_skill_from_registry(&repo, &sid, scope, &cwd).await {
                                        Ok((slug, path)) => {
                                            handle.send(Command::ReloadSkills);
                                            Kind::Notice(format!("Installed skill \"{slug}\" to {} and loaded it in this session.", path.display()))
                                        }
                                        Err(e) => Kind::Error(e),
                                    },
                                }
                            }
                        }
                        "mcp" | "mcps" => {
                            let page = crate::marketplace::search_mcp(&target_s, None, "all", 25).await;
                            match page.items.into_iter().find(|m| m.slug.eq_ignore_ascii_case(&target_s) || m.id.eq_ignore_ascii_case(&target_s)) {
                                None => Kind::Error(format!("MCP server \"{target_s}\" not found.")),
                                Some(item) => {
                                    let ins = crate::marketplace::inspect_mcp_item(item);
                                    if ins.security.risk == "high" && !yes {
                                        Kind::Error(format!("High-risk security findings in {target_s}. Run `/marketplace inspect mcp {target_s}` first, or re-run with `--yes`."))
                                    } else {
                                        match crate::marketplace::install_mcp_item(&ins.item, None, &std::collections::BTreeMap::new(), &std::collections::BTreeMap::new()) {
                                            Ok(name) => {
                                                handle.send(Command::ReloadMcp);
                                                Kind::Notice(format!("Installed MCP server \"{name}\" and reconnecting now. Run `/marketplace test {name}` to verify."))
                                            }
                                            Err(e) => Kind::Error(format!("{e} (For servers needing keys/env vars, run `lscode marketplace install mcp {target_s} -e KEY=VALUE` or use LS Code Desktop → Marketplace.)")),
                                        }
                                    }
                                }
                            }
                        }
                        "plugin" | "plugins" => {
                            let (items, _, _) = crate::marketplace::search_plugins(&target_s, "all", "all").await;
                            match items.into_iter().find(|p| p.name.eq_ignore_ascii_case(&target_s) || p.id.eq_ignore_ascii_case(&target_s)) {
                                None => Kind::Error(format!("Plugin \"{target_s}\" not found.")),
                                Some(item) => match crate::marketplace::inspect_plugin(item).await {
                                    Err(e) => Kind::Error(e),
                                    Ok(preview) if preview.security.risk == "high" && !yes => {
                                        Kind::Error(format!("High-risk security findings in {target_s}. Run `/marketplace inspect plugin {target_s}` first, or re-run with `--yes`."))
                                    }
                                    Ok(preview) => match crate::marketplace::install_plugin_from_preview(
                                        &preview,
                                        scope,
                                        &cwd,
                                        &std::collections::BTreeMap::new(),
                                        &std::collections::BTreeMap::new(),
                                    ) {
                                        Ok(rec) => {
                                            if !rec.mcp_servers.is_empty() {
                                                handle.send(Command::ReloadMcp);
                                            }
                                            handle.send(Command::ReloadSkills);
                                            Kind::Notice(format!(
                                                "Installed plugin \"{}\" ({} MCP, {} skills, {} commands, {} agents) and loaded in this session.",
                                                rec.name,
                                                rec.mcp_servers.len(),
                                                rec.skills.len(),
                                                rec.commands.len(),
                                                rec.agents.len()
                                            ))
                                        }
                                        Err(e) => Kind::Error(format!("{e} (Pass required keys with `lscode marketplace install plugin {target_s} -e KEY=VALUE`.)")),
                                    },
                                },
                            }
                        }
                        other => Kind::Error(format!("Unknown type \"{other}\". Use `mcp`, `skill`, or `plugin`.")),
                    };
                    let _ = notes.send(msg);
                });
            }
            ["test", name] => self.run_mcp(&format!("test {name}")),
            ["enable" | "on", kind, id] => {
                let kind_l = kind.to_ascii_lowercase();
                let plugin_mcps: Vec<String> = if kind_l == "plugin" {
                    crate::marketplace::load_state().plugins.get(*id).map(|p| p.mcp_servers.clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let res = match kind_l.as_str() {
                    "plugin" => crate::marketplace::toggle_plugin(id, true),
                    "mcp" => crate::marketplace::toggle_mcp(id, true),
                    "skill" => crate::marketplace::toggle_skill_enabled(&self.cwd, id, true),
                    other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                };
                match res {
                    Ok(msg) => {
                        let toggles: Vec<(&str, bool)> = if kind_l == "mcp" {
                            vec![(*id, true)]
                        } else {
                            plugin_mcps.iter().map(|m| (m.as_str(), true)).collect()
                        };
                        self.sync_marketplace_settings(&toggles, &[], matches!(kind_l.as_str(), "mcp" | "plugin"), matches!(kind_l.as_str(), "skill" | "plugin"));
                        self.push(Kind::Notice(msg));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["disable" | "off", kind, id] => {
                let kind_l = kind.to_ascii_lowercase();
                let plugin_mcps: Vec<String> = if kind_l == "plugin" {
                    crate::marketplace::load_state().plugins.get(*id).map(|p| p.mcp_servers.clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let res = match kind_l.as_str() {
                    "plugin" => crate::marketplace::toggle_plugin(id, false),
                    "mcp" => crate::marketplace::toggle_mcp(id, false),
                    "skill" => crate::marketplace::toggle_skill_enabled(&self.cwd, id, false),
                    other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                };
                match res {
                    Ok(msg) => {
                        let toggles: Vec<(&str, bool)> = if kind_l == "mcp" {
                            vec![(*id, false)]
                        } else {
                            plugin_mcps.iter().map(|m| (m.as_str(), false)).collect()
                        };
                        self.sync_marketplace_settings(&toggles, &[], matches!(kind_l.as_str(), "mcp" | "plugin"), matches!(kind_l.as_str(), "skill" | "plugin"));
                        self.push(Kind::Notice(msg));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["remove" | "rm" | "uninstall", kind, id] => {
                let kind_l = kind.to_ascii_lowercase();
                let plugin_mcps: Vec<String> = if kind_l == "plugin" {
                    crate::marketplace::load_state().plugins.get(*id).map(|p| p.mcp_servers.clone()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let res = match kind_l.as_str() {
                    "plugin" => crate::marketplace::remove_plugin(id),
                    "mcp" => crate::marketplace::remove_mcp(id),
                    "skill" => crate::marketplace::remove_skill_item(&self.cwd, id),
                    other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                };
                match res {
                    Ok(msg) => {
                        let removed: Vec<&str> = if kind_l == "mcp" {
                            vec![*id]
                        } else {
                            plugin_mcps.iter().map(String::as_str).collect()
                        };
                        self.sync_marketplace_settings(&[], &removed, matches!(kind_l.as_str(), "mcp" | "plugin"), matches!(kind_l.as_str(), "skill" | "plugin"));
                        self.push(Kind::Notice(msg));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["sources"] | ["sources", "list"] => {
                let st = crate::marketplace::load_state();
                let mut lines = vec!["Plugin marketplace sources:".to_string()];
                for s in st.sources {
                    lines.push(format!("  - {} [{}]  {}", s.name, if s.enabled { "on" } else { "off" }, s.url));
                }
                lines.push("\nManage: /marketplace sources add <owner/repo|url>  ·  remove <name>  ·  enable|disable <name>".to_string());
                self.push(Kind::Notice(lines.join("\n")));
            }
            ["sources", "add", target] => {
                let (t, notes) = ((*target).to_string(), self.notes.clone());
                self.push(Kind::Notice(format!("Validating plugin source \"{t}\"...")));
                tokio::spawn(async move {
                    let _ = notes.send(match crate::marketplace::add_custom_source(&t, None).await {
                        Ok(src) => Kind::Notice(format!("Added plugin marketplace source \"{}\" ({}).", src.label, src.url)),
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["sources", "remove" | "rm", name] => match crate::marketplace::remove_custom_source(name) {
                Ok(msg) => self.push(Kind::Notice(msg)),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["sources", "enable" | "on", name] => match crate::marketplace::toggle_source(name, true) {
                Ok(msg) => self.push(Kind::Notice(msg)),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["sources", "disable" | "off", name] => match crate::marketplace::toggle_source(name, false) {
                Ok(msg) => self.push(Kind::Notice(msg)),
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => self.push(Kind::Error("Usage: /marketplace [list | search <mcp|skills|plugins> [q] | inspect <kind> <target> | install <kind> <target> [--project] [--yes] | test <mcp> | enable|disable|remove <kind> <id> | sources]".to_string())),
        }
    }

    /// `/team` or `/team use <name|id|personal>`: view or switch your active LessStrict Team workspace.
    fn run_team(&mut self, arg: &str) {
        let Some(token) = crate::auth::load_token() else {
            return self.push(Kind::Notice("You are not signed in to LessStrict. Run `lscode login` to use Team workspaces.".to_string()));
        };
        let words: Vec<String> = arg.split_whitespace().map(str::to_string).collect();
        let (notes, handle, proxy) = (self.notes.clone(), self.handle.clone(), self.settings.proxy_mode);
        let action = words.first().map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "status".to_string());
        let target = if words.len() > 1 { words[1..].join(" ") } else { String::new() };
        self.push(Kind::Notice(if action == "use" || action == "switch" {
            format!("Switching LessStrict workspace to \"{target}\"...")
        } else {
            "Checking your LessStrict Team workspaces...".to_string()
        }));
        tokio::spawn(async move {
            let api = match crate::api::Api::new(Some(token)) {
                Ok(a) => a.for_proxy(proxy),
                Err(e) => {
                    let _ = notes.send(Kind::Error(e.to_string()));
                    return;
                }
            };
            let remote = match api.config().await {
                Ok(r) => r,
                Err(e) => {
                    let _ = notes.send(Kind::Error(e.to_string()));
                    return;
                }
            };
            match action.as_str() {
                "status" | "list" | "ls" => {
                    let mut out = Vec::new();
                    if let Some(t) = &remote.team {
                        out.push(format!("Active workspace: Team \"{}\" ({}) · role: {}", t.name, t.id, t.role));
                        if !t.shared_providers.is_empty() {
                            let names = t.shared_providers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
                            out.push(format!("  Shared API keys: {names}"));
                        }
                    } else {
                        out.push(format!("Active workspace: Personal ({})", remote.account.email));
                    }
                    if remote.teams.is_empty() {
                        out.push(format!("No teams yet. Create or join one at {}/dashboard/teams", crate::api::base_url()));
                    } else {
                        out.push("Your teams:".to_string());
                        let active_id = remote.team.as_ref().map(|t| t.id.as_str());
                        for t in &remote.teams {
                            let mark = if active_id == Some(t.id.as_str()) { "*" } else { " " };
                            out.push(format!("  {mark} {} ({}) · role={} · {} members", t.name, t.id, t.role, t.member_count));
                        }
                        out.push("Switch workspace: /team use <team-name-or-id | personal>".to_string());
                    }
                    let _ = notes.send(Kind::Notice(out.join("\n")));
                }
                "use" | "switch" => {
                    let wanted = target.trim();
                    if wanted.is_empty() {
                        let _ = notes.send(Kind::Error("Use `/team use <team-name-or-id>` or `/team use personal`.".to_string()));
                        return;
                    }
                    if matches!(wanted.to_ascii_lowercase().as_str(), "personal" | "none" | "off" | "me") {
                        match api.set_active_team(None).await {
                            Ok(_) => {
                                handle.send(Command::Refresh);
                                let _ = notes.send(Kind::Notice("Switched to your Personal workspace. Refreshing models...".to_string()));
                            }
                            Err(e) => {
                                let _ = notes.send(Kind::Error(e.to_string()));
                            }
                        }
                    } else {
                        let low = wanted.to_ascii_lowercase();
                        match remote.teams.iter().find(|t| t.id == wanted || t.name.eq_ignore_ascii_case(wanted) || t.name.to_ascii_lowercase().contains(&low)) {
                            None => {
                                let _ = notes.send(Kind::Error(format!("No team matching \"{wanted}\". Run `/team` to list your teams.")));
                            }
                            Some(picked) => match api.set_active_team(Some(&picked.id)).await {
                                Ok(_) => {
                                    handle.send(Command::Refresh);
                                    let _ = notes.send(Kind::Notice(format!("Switched active workspace to Team \"{}\" ({}). Refreshing models...", picked.name, picked.role)));
                                }
                                Err(e) => {
                                    let _ = notes.send(Kind::Error(e.to_string()));
                                }
                            },
                        }
                    }
                }
                other => {
                    let _ = notes.send(Kind::Error(format!("Unknown /team action \"{other}\". Use `/team` or `/team use <name|personal>`.")));
                }
            }
        });
    }

    /// `/channel`, `/channel telegram <token>|pair|off`, `/channel notify <name> <url>`, `/channel notify remove <name>`, `/channel test`.
    fn run_channel(&mut self, arg: &str) {
        use crate::channels;
        let words: Vec<&str> = arg.split_whitespace().collect();
        let pairing = |bot: &str, code: &str| {
            format!("Connected to @{bot}. Now pair your chat: open https://t.me/{bot} on your phone and send it\n\n    /pair {code}\n\nThe code works for 10 minutes and for one private chat only. After that, messages you send the bot become tasks on this computer, and questions arrive with buttons. Anyone who can use that Telegram account can then run tasks here.")
        };
        match words.as_slice() {
            [] => self.push(Kind::Notice(channels::describe())),
            ["telegram", "off"] => match channels::telegram_off() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Telegram is disconnected and the bot token is removed from this computer.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Telegram was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["telegram", "pair"] => match channels::telegram_new_code() {
                Ok((bot, code)) => self.push(Kind::Notice(pairing(&bot, &code))),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["status"] => self.push(Kind::Notice(channels::describe())),
            ["doctor"] => self.push(Kind::Notice(channels::doctor())),
            ["telegram"] => self.push(Kind::Notice(
                "To connect Telegram:\n  1. In Telegram, open @BotFather, send /newbot and follow it. It gives you a token like 123456789:AAE...\n  2. Here, run: /channel telegram <that token>\n  3. Send the pairing code it shows to your new bot.\nThe bot is yours, and the token stays in this computer's keychain.".to_string(),
            )),
            ["telegram", token] => {
                if !self.handle.is_remote() {
                    return self.push(Kind::Notice("Channels need the background service, which could not be started for this session.".to_string()));
                }
                let (notes, token, cwd) = (self.notes.clone(), token.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking the token with Telegram...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::telegram_connect(&token, &cwd).await {
                        Ok((bot, code)) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(pairing(&bot, &code))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["notify", "remove", name] => match channels::notify_remove(name) {
                Ok(true) => self.push(Kind::Notice(format!("Removed the notification \"{name}\"."))),
                Ok(false) => self.push(Kind::Error(format!("There is no notification called \"{name}\"."))),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["notify", name, url] => match channels::notify_add(name, url) {
                Ok(kind) => {
                    let label = channels::webhooks::kind_label(kind);
                    self.push(Kind::Notice(format!("Saved \"{name}\" ({label}). When a task that ran for half a minute or more ends, or fails, a short message is posted there. Try it with /channel test.")));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            ["whatsapp", "off"] => {
                let notes = self.notes.clone();
                tokio::spawn(async move {
                    let res = if crate::daemon::channel_rpc("wa_disconnect", serde_json::json!({}), false).await.is_ok() {
                        Ok(())
                    } else {
                        channels::whatsapp::wipe_and_disable()
                    };
                    let _ = notes.send(match res {
                        Ok(()) => Kind::Notice("WhatsApp unlinked and local auth removed.".to_string()),
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["whatsapp"] => self.push(Kind::Notice("To link WhatsApp with QR scan or phone pairing code, open LS Code Desktop → Channels → WhatsApp, or run in a terminal:\n  lscode channels whatsapp pair\n  lscode channels whatsapp pair --phone +15551234567".to_string())),
            ["discord", "off"] => match channels::discord::disconnect() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Discord disconnected and bot token removed.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Discord was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["discord", token] => {
                let (notes, token, cwd) = (self.notes.clone(), token.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking Discord bot token...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::discord::connect(&token, &cwd).await {
                        Ok((name, _)) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(format!("Connected Discord bot {name}. Configure allowed users & channels in LS Code → Channels → Discord."))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["slack", "off"] => match channels::slack::disconnect() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Slack disconnected and tokens removed.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Slack was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["slack", bot_token, app_token] => {
                let (notes, bt, at, cwd) = (self.notes.clone(), bot_token.to_string(), app_token.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking Slack Bot & App-Level tokens...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::slack::connect(&bt, &at, &cwd).await {
                        Ok((bot, team)) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(format!("Connected Slack bot {bot} in {team} via Socket Mode."))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["matrix", "off"] => match channels::matrix::disconnect() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Matrix disconnected and token removed.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Matrix was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["matrix", hs, token] => {
                let (notes, hs, token, cwd) = (self.notes.clone(), hs.to_string(), token.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking Matrix homeserver & access token...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::matrix::connect(&hs, &token, &cwd).await {
                        Ok(uid) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(format!("Connected Matrix as {uid}."))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["mattermost", "off"] => match channels::mattermost::disconnect() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Mattermost disconnected and token removed.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Mattermost was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["mattermost", url, token] => {
                let (notes, url, token, cwd) = (self.notes.clone(), url.to_string(), token.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking Mattermost server & token...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::mattermost::connect(&url, &token, &cwd).await {
                        Ok(user) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(format!("Connected Mattermost as @{user}."))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["signal", "off"] => match channels::signal::disconnect() {
                Ok(true) => {
                    tokio::spawn(async { let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), false).await; });
                    self.push(Kind::Notice("Signal disconnected.".to_string()));
                }
                Ok(false) => self.push(Kind::Notice("Signal was not connected.".to_string())),
                Err(e) => self.push(Kind::Error(e)),
            },
            ["signal", url, phone] => {
                let (notes, url, phone, cwd) = (self.notes.clone(), url.to_string(), phone.to_string(), self.cwd.clone());
                self.push(Kind::Notice("Checking signal-cli-rest-api...".to_string()));
                tokio::spawn(async move {
                    let _ = notes.send(match channels::signal::connect(&url, &phone, &cwd).await {
                        Ok(p) => {
                            let _ = crate::daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            Kind::Notice(format!("Connected Signal ({p})."))
                        }
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["pairs"] | ["pairs", "list"] => {
                let list = channels::pending_pairs();
                if list.is_empty() {
                    self.push(Kind::Notice("No pending pairing requests.".to_string()));
                } else {
                    let mut out = vec![format!("Pending pairing requests ({}):", list.len())];
                    for p in list {
                        out.push(format!("  [{}] code={}  {} ({})  \"{}\"", p.channel, p.code, p.sender_name, p.sender_id, p.preview));
                    }
                    out.push("\nApprove: /channel approve <code> [outbound]  ·  Deny: /channel deny <code>".to_string());
                    self.push(Kind::Notice(out.join("\n")));
                }
            }
            ["approve", id, rest @ ..] => {
                let also_outbound = rest.iter().any(|w| matches!(w.to_ascii_lowercase().as_str(), "outbound" | "both" | "--outbound"));
                let (id_s, notes) = ((*id).to_string(), self.notes.clone());
                tokio::spawn(async move {
                    let msg = match crate::daemon::channel_rpc("pair_approve", serde_json::json!({ "id": id_s, "also_outbound": also_outbound }), false).await {
                        Ok(v) => Kind::Notice(format!(
                            "Approved {} ({}) on {}{}.",
                            v["sender_name"].as_str().unwrap_or(""),
                            v["sender_id"].as_str().unwrap_or(""),
                            v["channel"].as_str().unwrap_or(""),
                            if also_outbound { " (inbound + outbound)" } else { " (inbound)" }
                        )),
                        Err(_) => match channels::approve_pair(&id_s, also_outbound) {
                            Ok(p) => Kind::Notice(format!("Approved {} ({}) on {}{}.", p.sender_name, p.sender_id, p.channel, if also_outbound { " (inbound + outbound)" } else { " (inbound)" })),
                            Err(e) => Kind::Error(e),
                        },
                    };
                    let _ = notes.send(msg);
                });
            }
            ["deny", id] => {
                let (id_s, notes) = ((*id).to_string(), self.notes.clone());
                tokio::spawn(async move {
                    let ok = if crate::daemon::channel_rpc("pair_deny", serde_json::json!({ "id": id_s }), false).await.is_ok() {
                        Ok(true)
                    } else {
                        channels::deny_pair(&id_s)
                    };
                    let _ = notes.send(match ok {
                        Ok(true) => Kind::Notice("Pairing request denied and removed.".to_string()),
                        Ok(false) => Kind::Error("Pairing request not found.".to_string()),
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["allow", ch, list, id, rest @ ..] => {
                let ch_l = ch.to_ascii_lowercase();
                let list_norm = match list.to_ascii_lowercase().as_str() {
                    "group" | "groups" => "groups",
                    "inbound" | "senders" | "in" => "inbound",
                    "outbound" | "out" => "outbound",
                    other => return self.push(Kind::Error(format!("Unknown list \"{other}\". Use inbound, outbound, or groups."))),
                };
                let mode = rest.first().copied().unwrap_or("ask");
                match channels::add_contact(&ch_l, list_norm, id, "", "", mode) {
                    Ok(()) => self.push(Kind::Notice(format!("Saved {id} in {ch_l} {list_norm} list."))),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["disallow", ch, list, id] => {
                let ch_l = ch.to_ascii_lowercase();
                let list_norm = match list.to_ascii_lowercase().as_str() {
                    "group" | "groups" => "groups",
                    "inbound" | "senders" | "in" => "inbound",
                    "outbound" | "out" => "outbound",
                    other => return self.push(Kind::Error(format!("Unknown list \"{other}\". Use inbound, outbound, or groups."))),
                };
                match channels::remove_contact(&ch_l, list_norm, id) {
                    Ok(true) => self.push(Kind::Notice(format!("Removed {id} from {ch_l} {list_norm} list."))),
                    Ok(false) => self.push(Kind::Error(format!("{id} was not in {ch_l} {list_norm} list."))),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            ["contacts"] => self.push(Kind::Notice(channels::describe_outbound_contacts_for_ai())),
            ["log", "clear"] => {
                let notes = self.notes.clone();
                tokio::spawn(async move {
                    if crate::daemon::channel_rpc("clear_log", serde_json::json!({}), false).await.is_err() {
                        channels::clear_log();
                    }
                    let _ = notes.send(Kind::Notice("Channels activity log cleared.".to_string()));
                });
            }
            ["log"] => {
                let entries = channels::recent_log(25);
                if entries.is_empty() {
                    self.push(Kind::Notice("No channel activity recorded yet.".to_string()));
                } else {
                    let mut out = vec!["Recent channel activity:".to_string()];
                    for e in entries {
                        let st = if e.ok { "ok" } else { "ERR" };
                        out.push(format!("  [{:<10}] {:<7} ({st}) {} — {}", e.channel, e.direction, if e.peer_name.is_empty() { &e.peer_id } else { &e.peer_name }, e.text));
                    }
                    self.push(Kind::Notice(out.join("\n")));
                }
            }
            ["send", ch, target, msg @ ..] if !msg.is_empty() => {
                let (ch_s, target_s, body, notes) = (ch.to_ascii_lowercase(), (*target).to_string(), msg.join(" "), self.notes.clone());
                self.push(Kind::Notice(format!("Sending test message via {ch_s} to {target_s}...")));
                tokio::spawn(async move {
                    let res = crate::daemon::channel_rpc(
                        "send_outbound",
                        serde_json::json!({ "channel": ch_s, "target": target_s, "message": body, "bypass_policy": true }),
                        true,
                    )
                    .await;
                    let _ = notes.send(match res {
                        Ok(_) => Kind::Notice(format!("Sent message via {ch_s} to {target_s}.")),
                        Err(e) => Kind::Error(e),
                    });
                });
            }
            ["test"] => {
                let (notes, folder) = (self.notes.clone(), self.cwd.display().to_string());
                tokio::spawn(async move {
                    let lines = channels::notify_all("test", &folder, "If you can read this, notifications work.").await;
                    let _ = notes.send(if lines.is_empty() { Kind::Notice("There are no notification addresses yet. Add one with /channel notify <name> <url>.".to_string()) } else { Kind::Notice(lines.join("\n")) });
                });
            }
            _ => self.push(Kind::Error("I did not understand that. Type /channel status or /channel to see what it can do.".to_string())),
        }
    }

    /// `/proxy`, `/proxy <address>`, `/proxy always`, `/proxy ai`, `/proxy off`, `/proxy forget`.
    fn run_proxy(&mut self, arg: &str) {
        use crate::settings::{ProxyMode, check_proxy, mask_proxy};
        const SCOPE: &str = "The proxy only applies inside LS Code. Your computer's own network settings and your other programs are not changed.";
        // The address is one for the computer; another terminal may have saved or removed it since.
        self.settings.proxy = Settings::load().proxy;
        let saved = self.settings.proxy.clone().filter(|p| !p.trim().is_empty());
        let set_mode = |me: &mut Self, mode: ProxyMode| {
            if saved.is_none() {
                return me.push(Kind::Error("Save a proxy first: /proxy host:port:user:password".to_string()));
            }
            me.settings.proxy_mode = mode;
            me.save_settings();
            // The choice is remembered: sessions started from now on begin the same way. Ones that
            // are already open keep their own.
            me.save_shared(|f| f.proxy_mode = mode);
            me.push(Kind::Notice(match mode {
                ProxyMode::Always => format!("Proxy is on in this session. Every command the AI runs here, and this session's own connections, go through it from now on. New sessions start with it on too; other terminals that are open keep their own choice. {SCOPE}"),
                ProxyMode::WhenNeeded => format!("Proxy is used when needed in this session. Nothing goes through it unless the AI asks for it on a command, which it does when you tell it to use the proxy or when a site blocks a direct connection. New sessions start the same way; other terminals that are open keep their own choice. {SCOPE}"),
                ProxyMode::Off => "Proxy is off in this session, and new sessions start with it off too. Other terminals that are open keep their own choice. The address stays saved; turn it back on with /proxy always or /proxy ai.".to_string(),
            }));
        };
        match arg.trim() {
            "" => {
                let state = match &saved {
                    None => "No proxy is saved.".to_string(),
                    Some(p) => format!("Proxy: {}   Use: {}", mask_proxy(p), if self.settings.proxy_mode == ProxyMode::Off { "off" } else { self.settings.proxy_mode.label() }),
                };
                self.push(Kind::Notice(format!(
                    "{state}\n\n  /proxy <address>    save a proxy and turn it on: host:port, host:port:user:password, or socks5://user:password@host:port\n  /proxy always       everything LS Code and the AI's commands do goes through it\n  /proxy ai           only when the AI needs it (you ask for it, or a site blocks a direct connection)\n  /proxy off          keep it saved but do not use it\n  /proxy forget       remove it\n{SCOPE}\nCommand-line tools such as curl, git, npm and pip follow it. A program that ignores proxy settings connects directly; web search and page reading run on LessStrict's side and do not use it."
                )));
            }
            "always" | "on" => set_mode(self, ProxyMode::Always),
            "ai" | "auto" | "when-needed" => set_mode(self, ProxyMode::WhenNeeded),
            "off" => set_mode(self, ProxyMode::Off),
            "forget" | "none" | "remove" => {
                self.settings.proxy = None;
                self.save_shared(|f| f.proxy = None);
                self.push(Kind::Notice("The proxy address is removed from this computer, so no session can use it any more.".to_string()));
            }
            address => match check_proxy(address) {
                Ok(p) => {
                    let shown = mask_proxy(&p);
                    self.settings.proxy = Some(p.clone());
                    self.save_shared(|f| f.proxy = Some(p));
                    if self.settings.proxy_mode == ProxyMode::Off {
                        self.settings.proxy_mode = ProxyMode::Always;
                    }
                    let mode = self.settings.proxy_mode;
                    self.save_shared(|f| f.proxy_mode = mode);
                    self.save_settings();
                    let how = if self.settings.proxy_mode == ProxyMode::Always { "It is on in this session: every command the AI runs here goes through it from the next command. Other terminals that are open keep their own choice (/proxy always turns it on there too). Use /proxy ai to have it used only when needed." } else { "In this session it is used only when the AI needs it. Use /proxy always to send everything through it." };
                    self.push(Kind::Notice(format!("Proxy saved: {shown}. {how} {SCOPE} It is stored in ~/.lscode/settings.json.")));
                }
                Err(e) => self.push(Kind::Error(e)),
            },
        }
    }

    /// `/memory`, `/memory add <fact>`, `/memory me <fact>`, `/memory user <fact>`, `/memory forget [me|user] <n>`.
    fn run_memory(&mut self, arg: &str) {
        use crate::memory::{self, Scope};
        let arg = arg.trim();
        let (verb, rest) = arg.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((arg, ""));
        match verb {
            "" => {
                let project = memory::facts(Scope::Project, &self.cwd);
                let personal = memory::facts(Scope::Personal, &self.cwd);
                let profile = memory::facts(Scope::UserProfile, &self.cwd);
                let mut s = String::new();
                if project.is_empty() && personal.is_empty() && profile.is_empty() {
                    s.push_str("Nothing remembered yet. LS Code saves short facts across 3 tiers (project, personal, and USER.md user profile) and loads them automatically.\n");
                }
                for (title, list) in [("About this project", &project), ("Personal memory (all projects)", &personal), ("User profile (USER.md)", &profile)] {
                    if !list.is_empty() {
                        s.push_str(&format!("{title}\n"));
                        for (i, f) in list.iter().enumerate() {
                            s.push_str(&format!("  {:>2}. {f}\n", i + 1));
                        }
                    }
                }
                s.push_str("\n  /memory add <fact>          remember something about this project\n  /memory me <fact>           remember a personal fact (all projects)\n  /memory user <fact>         add to your USER.md profile (role, stack, style)\n  /memory forget [me|user] <n> forget a fact by number");
                self.push(Kind::Notice(s));
            }
            "add" | "me" | "user" | "profile" => {
                let scope = match verb {
                    "me" => Scope::Personal,
                    "user" | "profile" => Scope::UserProfile,
                    _ => Scope::Project,
                };
                match memory::add(scope, &self.cwd, rest) {
                    Ok(true) => {
                        self.handle.send(Command::ReloadMemory);
                        self.push(Kind::Notice(format!("Remembered in {} memory. Active immediately.", scope.label())));
                    }
                    Ok(false) => self.push(Kind::Notice("That is already remembered.".to_string())),
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            "forget" => {
                let (scope, number) = if let Some(n) = rest.strip_prefix("user").or_else(|| rest.strip_prefix("profile")) {
                    (Scope::UserProfile, n.trim())
                } else if let Some(n) = rest.strip_prefix("me").or_else(|| rest.strip_prefix("personal")) {
                    (Scope::Personal, n.trim())
                } else {
                    (Scope::Project, rest)
                };
                match number.parse::<usize>().map_err(|_| "Give the number of the fact, as /memory lists it.".to_string()).and_then(|n| memory::forget(scope, &self.cwd, n)) {
                    Ok(gone) => {
                        self.handle.send(Command::ReloadMemory);
                        self.push(Kind::Notice(format!("Forgot: {gone}")));
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            other => self.push(Kind::Error(format!("/memory does not know \"{other}\". Type /memory to see what it can do."))),
        }
    }

    /// `/local`: detect, search, enable, and run local AI models on this computer.
    fn run_local(&mut self, arg: &str) {
        if !self.local_allowed {
            return self.push(Kind::Notice("Local models are switched off at LessStrict.".to_string()));
        }
        let (verb, rest) = arg.trim().split_once(' ').unwrap_or((arg.trim(), ""));
        let rest = rest.trim();
        match verb {
            "scan" => {
                self.push(Kind::Notice("Scanning LM Studio, Ollama, and GGUF folders…".to_string()));
                let notes = self.notes.clone();
                let handle = self.handle.clone();
                tokio::spawn(async move {
                    let res = crate::local::scan_device().await;
                    let mut lines = vec![format!("Device: {}", res.hardware.summary), format!("Found {} local model{}:", res.models.len(), if res.models.len() == 1 { "" } else { "s" })];
                    for m in res.models.iter().take(12) {
                        let fit = crate::local::fit_for_device(m.size_bytes, &res.hardware);
                        lines.push(format!("  {}  [{} · {} · {}]  ({})", m.name, m.source, crate::local::format_bytes(m.size_bytes), fit.label, m.id));
                    }
                    if res.models.len() > 12 {
                        lines.push(format!("  …and {} more. Type /local to manage them.", res.models.len() - 12));
                    }
                    let _ = notes.send(Kind::Notice(lines.join("\n")));
                    handle.send(Command::ReloadProviders);
                });
            }
            "search" if !rest.is_empty() => {
                let q = rest.to_string();
                self.push(Kind::Notice(format!("Searching Hugging Face GGUF models for \"{q}\"…")));
                let notes = self.notes.clone();
                tokio::spawn(async move {
                    let hw = crate::local::detect_hardware();
                    match crate::local::search_huggingface(&q, &hw).await {
                        Ok(list) if list.is_empty() => {
                            let _ = notes.send(Kind::Notice(format!("No GGUF models found matching \"{q}\".")));
                        }
                        Ok(list) => {
                            let mut lines = vec![format!("Top GGUF matches for \"{q}\" ({}):", hw.summary)];
                            for r in list.into_iter().take(6) {
                                if let Some(best) = r.files.first() {
                                    lines.push(format!("  {} — {} [{} · {}]", r.repo, best.file, best.size_label, best.fit.label));
                                }
                            }
                            lines.push("Open Settings > Local models in LS Code Window to download with live progress.".to_string());
                            let _ = notes.send(Kind::Notice(lines.join("\n")));
                        }
                        Err(e) => {
                            let _ = notes.send(Kind::Error(e));
                        }
                    }
                });
            }
            "enable" | "on" if !rest.is_empty() => match crate::local::set_enabled(rest, true) {
                Ok(t) => {
                    self.push(Kind::Notice(t));
                    self.handle.send(Command::ReloadProviders);
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            "disable" | "off" if !rest.is_empty() => match crate::local::set_enabled(rest, false) {
                Ok(t) => {
                    self.push(Kind::Notice(t));
                    self.handle.send(Command::ReloadProviders);
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            "folder" if !rest.is_empty() => match crate::local::add_folder(rest) {
                Ok(t) => self.push(Kind::Notice(format!("{t} Run /local scan to discover models inside it."))),
                Err(e) => self.push(Kind::Error(e)),
            },
            "remove-folder" if !rest.is_empty() => match crate::local::remove_folder(rest) {
                Ok(t) => self.push(Kind::Notice(t)),
                Err(e) => self.push(Kind::Error(e)),
            },
            "unload" => {
                if self.busy {
                    return self.flash("Wait for the current task to finish before unloading local models");
                }
                if rest.is_empty() {
                    self.handle.send(Command::UnloadLocal);
                } else {
                    let (mid, notes) = (rest.to_string(), self.notes.clone());
                    self.push(Kind::Notice(format!("Unloading {mid}...")));
                    tokio::spawn(async move {
                        let _ = notes.send(match crate::local::unload_model(&mid).await {
                            Ok(t) => Kind::Notice(t),
                            Err(e) => Kind::Error(e),
                        });
                    });
                }
            }
            "idle" => {
                if rest.is_empty() {
                    self.push(Kind::Notice(format!("Local GPU auto-unload: {}", crate::local::idle_unload_label(crate::local::idle_unload_mins()))));
                } else {
                    let mins = match rest.to_ascii_lowercase().as_str() {
                        "never" | "off" | "none" | "-1" => Ok(-1),
                        "turn" | "each" | "after-turn" | "0" => Ok(0),
                        n => n.parse::<i32>().map_err(|_| "Use /local idle never, /local idle turn, or /local idle <1..1440>.".to_string()),
                    };
                    match mins.and_then(crate::local::set_idle_unload_mins) {
                        Ok(t) => self.push(Kind::Notice(t)),
                        Err(e) => self.push(Kind::Error(e)),
                    }
                }
            }
            "switch-unload" => {
                if rest.is_empty() {
                    self.push(Kind::Notice(format!("Unload on model switch: {}", if crate::local::unload_on_switch_enabled() { "ON" } else { "off" })));
                } else {
                    let on = match rest.to_ascii_lowercase().as_str() {
                        "on" | "true" | "yes" | "1" => Ok(true),
                        "off" | "false" | "no" | "0" => Ok(false),
                        _ => Err("Use /local switch-unload on or /local switch-unload off.".to_string()),
                    };
                    match on.and_then(crate::local::set_unload_on_switch) {
                        Ok(t) => self.push(Kind::Notice(t)),
                        Err(e) => self.push(Kind::Error(e)),
                    }
                }
            }
            "context" if rest.contains(' ') => {
                let (id, tok_s) = rest.split_once(' ').unwrap();
                match tok_s.trim().parse::<u64>().map_err(|_| "Pass context window as a number of tokens (e.g. 32768).".to_string()).and_then(|n| crate::local::set_context(id.trim(), n)) {
                    Ok(t) => {
                        self.push(Kind::Notice(t));
                        self.handle.send(Command::ReloadProviders);
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            "hardware" => {
                let hw = crate::local::detect_hardware();
                self.push(Kind::Notice(format!("Device: {}", hw.summary)));
            }
            _ => self.push(Kind::Notice("Usage: /local (opens settings), /local scan, /local search <q>, /local enable|disable <id>, /local unload [id], /local idle [never|turn|<mins>], /local switch-unload [on|off], /local context <id> <tokens>, /local folder|remove-folder <path>, /local hardware".to_string())),
        }
    }

    /// `/subscriptions`: connect Claude Code, Antigravity, Kimi Code, Codex, Gemini, Z.AI, Copilot, or OpenCode.
    fn run_subscriptions(&mut self, arg: &str) {
        let (verb, rest) = arg.trim().split_once(' ').unwrap_or((arg.trim(), ""));
        let rest = rest.trim();
        match verb {
            "" | "status" | "scan" => {
                self.push(Kind::Notice("Scanning for installed AI subscriptions (Claude Code, Antigravity, Kimi Code, Codex, Gemini, Z.AI, Copilot, OpenCode)…".to_string()));
                let notes = self.notes.clone();
                let handle = self.handle.clone();
                tokio::spawn(async move {
                    let list = crate::subscriptions::refresh(true).await;
                    let mut lines = vec!["AI Subscriptions:".to_string()];
                    for s in &list {
                        let tag = match s.status.as_str() {
                            "connected" => "CONNECTED",
                            "needs_login" => "SIGN IN  ",
                            "desktop_only" => "APP ONLY ",
                            "disabled" => "OFF      ",
                            _ => "NOT FOUND",
                        };
                        let ver = if s.version.is_empty() { String::new() } else { format!(" v{}", s.version) };
                        lines.push(format!("  [{tag}] {:<24} ({}{}) — {}", s.name, s.cli_name, ver, s.note));
                    }
                    lines.push("Commands: /subscriptions login <id> · enable <id> · disable <id> · test <id> · add-model <id> <model>".to_string());
                    let _ = notes.send(Kind::Notice(lines.join("\n")));
                    handle.send(Command::ReloadProviders);
                });
            }
            "login" if !rest.is_empty() => match crate::subscriptions::launch_login(rest) {
                Ok(t) => self.push(Kind::Notice(t)),
                Err(e) => self.push(Kind::Error(e)),
            },
            "enable" | "on" if !rest.is_empty() => match crate::subscriptions::set_enabled(rest, true) {
                Ok(t) => {
                    self.push(Kind::Notice(t));
                    self.handle.send(Command::ReloadProviders);
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            "disable" | "off" if !rest.is_empty() => match crate::subscriptions::set_enabled(rest, false) {
                Ok(t) => {
                    self.push(Kind::Notice(t));
                    self.handle.send(Command::ReloadProviders);
                }
                Err(e) => self.push(Kind::Error(e)),
            },
            "add-model" if rest.contains(' ') => {
                let (id, model) = rest.split_once(' ').unwrap();
                match crate::subscriptions::add_custom_model(id, model) {
                    Ok(t) => {
                        self.push(Kind::Notice(t));
                        self.handle.send(Command::ReloadProviders);
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            "remove-model" if rest.contains(' ') => {
                let (id, model) = rest.split_once(' ').unwrap();
                match crate::subscriptions::remove_custom_model(id, model) {
                    Ok(t) => {
                        self.push(Kind::Notice(t));
                        self.handle.send(Command::ReloadProviders);
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            "path" if rest.contains(' ') => {
                let (id, path) = rest.split_once(' ').unwrap();
                match crate::subscriptions::set_custom_path(id.trim(), path.trim()) {
                    Ok(t) => {
                        self.push(Kind::Notice(t));
                        self.run_subscriptions("scan");
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
            }
            "auto" => {
                if rest.is_empty() {
                    let on = crate::subscriptions::load_config().auto_connect;
                    self.push(Kind::Notice(format!("Subscription auto-connect: {}", if on { "ON" } else { "off" })));
                } else {
                    let on = match rest.to_ascii_lowercase().as_str() {
                        "on" | "true" | "yes" | "1" => Ok(true),
                        "off" | "false" | "no" | "0" => Ok(false),
                        _ => Err("Use /subscriptions auto on or /subscriptions auto off.".to_string()),
                    };
                    match on.and_then(crate::subscriptions::set_auto_connect) {
                        Ok(t) => {
                            self.push(Kind::Notice(t));
                            self.handle.send(Command::ReloadProviders);
                        }
                        Err(e) => self.push(Kind::Error(e)),
                    }
                }
            }
            "test" if !rest.is_empty() => {
                let id = rest.to_string();
                self.push(Kind::Notice(format!("Testing {id} subscription…")));
                let notes = self.notes.clone();
                let handle = self.handle.clone();
                tokio::spawn(async move {
                    let res = crate::subscriptions::test_connection(&id).await;
                    if res.ok {
                        let _ = notes.send(Kind::Notice(format!("{} OK ({}, {} ms): {}", res.name, res.model, res.ttft_ms, res.reply)));
                        handle.send(Command::ReloadProviders);
                    } else {
                        let _ = notes.send(Kind::Error(format!("{} test failed: {}", res.name, res.error.unwrap_or_else(|| "unknown error".to_string()))));
                    }
                });
            }
            _ => self.push(Kind::Notice("Usage: /subscriptions [scan|login <id>|enable <id>|disable <id>|auto [on|off]|test <id>|path <id> <path>|add-model <id> <model>|remove-model <id> <model>] (ids: claude, agy, kimi, codex, gemini, zai, copilot, opencode)".to_string())),
        }
    }

    /// `/providers`: AI providers of the user's own. `add <which>`, `login` (OpenRouter),
    /// `model <provider> <id>`, `show|hide <provider> <model>`, `pick <provider> on|off`,
    /// `refresh <provider>`, `remove <provider>`. A key is only ever typed into the form, never
    /// after the command, so it does not end up on screen or in the conversation.
    fn run_provider(&mut self, arg: &str) {
        if !self.own_allowed {
            return self.push(Kind::Notice("Your own AI providers are switched off at LessStrict.".to_string()));
        }
        let (verb, rest) = arg.trim().split_once(' ').unwrap_or((arg.trim(), ""));
        let rest = rest.trim();
        let (first, more) = rest.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((rest, ""));
        let field = |label, hint: &str, secret, value: String| FormField { label, hint: hint.to_string(), value, secret };
        // A change to the saved list: the session's list of models follows at once.
        let changed = |me: &mut Self, r: Result<String, String>| match r {
            Ok(text) => {
                if !text.is_empty() {
                    me.push(Kind::Notice(text));
                }
                me.handle.send(Command::ReloadProviders);
            }
            Err(e) => me.push(Kind::Error(e)),
        };
        match verb {
            "list" => {
                let saved = crate::providers::load().providers;
                if saved.is_empty() {
                    return self.push(Kind::Notice("No provider of your own is connected. Type /providers to add one.".to_string()));
                }
                let mut s = String::from("Your own providers:");
                for p in &saved {
                    s.push_str(&format!("\n  {}  ({})  ·  {} models", p.name, p.id, p.models.iter().filter(|m| m.tools).count()));
                }
                self.push(Kind::Notice(s));
            }
            "add" => {
                let saved = crate::providers::load().providers.into_iter().find(|p| p.id == first);
                match (crate::providers::preset(first), first) {
                    (Some(pre), _) => {
                        self.provider_form = format!("add {}", pre.id);
                        self.overlay = Some(Overlay::Form { title: FORM_PROVIDER.to_string(), fields: vec![field("API key", &format!("From {}. Stored in your system keychain and sent only to {}.", pre.keys_at.trim_start_matches("https://"), pre.name), true, String::new())], index: 0 });
                    }
                    // Another server, or the key of one that was added that way before. A new one
                    // ("add other") never takes the place of a saved one; "edit <id>" changes that one.
                    (None, which) if matches!(which, "other" | "custom") || saved.is_some() => {
                        let editing = saved.filter(|_| !matches!(which, "other" | "custom"));
                        self.provider_form = match &editing {
                            Some(p) => format!("edit {}", p.id),
                            None => "add other".to_string(),
                        };
                        let key_hint = if editing.is_some() { "Leave blank to keep the saved key while the Base URL stays the same. Stored in your system keychain." } else { "Optional. Stored in your system keychain." };
                        self.overlay = Some(Overlay::Form {
                            title: if editing.is_some() { FORM_PROVIDER_EDIT } else { FORM_PROVIDER_OTHER }.to_string(),
                            fields: vec![
                                field("Name", "For example Ollama.", false, editing.as_ref().map(|p| p.name.clone()).unwrap_or_default()),
                                field("Base URL", "For example http://localhost:11434/v1. Must be OpenAI-compatible.", false, editing.as_ref().map(|p| p.base.clone()).unwrap_or_default()),
                                field("API key", key_hint, true, String::new()),
                                field("Context window", "Optional, in tokens. Blank = 128000.", false, editing.as_ref().and_then(|p| p.context).map(|c| c.to_string()).unwrap_or_default()),
                            ],
                            index: 0,
                        });
                    }
                    (None, "") => self.open_settings("provider-add", ""),
                    (None, other) => self.push(Kind::Error(format!("Unknown provider \"{other}\". Use one of: {}, or \"other\" for a custom OpenAI-compatible server.", crate::providers::PRESETS.iter().map(|p| p.id).collect::<Vec<_>>().join(", ")))),
                }
            }
            "login" => {
                self.push(Kind::Notice("Opening your browser to sign in to OpenRouter. Finish there; LS Code waits up to five minutes.".to_string()));
                let (notes, shown, handle) = (self.notes.clone(), self.notes.clone(), self.handle.clone());
                tokio::spawn(async move {
                    let key = crate::providers::openrouter_sign_in(|address| {
                        let _ = shown.send(Kind::Notice(format!("If no page opened, open this address yourself:\n{address}")));
                        let _ = open::that(address);
                    })
                    .await;
                    let added = match key {
                        Ok(key) => crate::providers::add(crate::providers::Adding { preset: "openrouter".to_string(), key, signed_in: true, ..Default::default() }).await,
                        Err(e) => Err(e),
                    };
                    match added {
                        Ok(p) => {
                            let _ = notes.send(Kind::Notice(format!("{} Add the ones you want under /providers.", crate::providers::added_note(&p))));
                            handle.send(Command::ReloadProviders);
                        }
                        Err(e) => {
                            let _ = notes.send(Kind::Error(e));
                        }
                    }
                });
            }
            "refresh" if !first.is_empty() => {
                self.push(Kind::Notice(format!("Refreshing {first}...")));
                let (notes, handle, id) = (self.notes.clone(), self.handle.clone(), first.to_string());
                tokio::spawn(async move {
                    match crate::providers::refresh(&id).await {
                        Ok(n) => {
                            let _ = notes.send(Kind::Notice(format!("Models refreshed: {n} available from {id}.")));
                            handle.send(Command::ReloadProviders);
                        }
                        Err(e) => {
                            let _ = notes.send(Kind::Error(e));
                        }
                    }
                });
            }
            "remove" if !first.is_empty() => {
                let r = crate::providers::remove(first).and_then(|found| if found { Ok(format!("Removed {first}. Its key was deleted from your keychain.")) } else { Err(format!("There is no provider called {first}.")) });
                changed(self, r);
            }
            "model" if !first.is_empty() && more.is_empty() => {
                self.provider_form = format!("model {first}");
                self.overlay = Some(Overlay::Form { title: FORM_PROVIDER_MODEL.to_string(), fields: vec![field("Model ID", "As the provider writes it, e.g. anthropic/claude-sonnet-5.5. Part of the ID or name works if it matches one model.", false, String::new())], index: 0 });
            }
            "model" | "show" if !first.is_empty() => {
                let r = crate::providers::add_model(first, more).map(|id| if verb == "model" { format!("Added {id}. Pick it with /model.") } else { String::new() });
                changed(self, r);
            }
            "hide" if !first.is_empty() && !more.is_empty() => {
                let r = crate::providers::remove_model(first, more).map(|()| String::new());
                changed(self, r);
            }
            "pick" if !first.is_empty() => {
                let r = crate::providers::set_pick(first, more != "off").map(|()| String::new());
                changed(self, r);
            }
            _ => self.push(Kind::Notice(
                "Your own AI providers:\n  /providers                          add and manage them\n  /providers add <provider>           openai, anthropic, google, xai, deepseek, mistral, groq, openrouter, or other\n  /providers login                    sign in to OpenRouter in your browser\n  /providers model <provider> <id>    add one of its models\n  /providers hide <provider> <id>     remove one\n  /providers refresh <provider>       get its current models\n  /providers remove <provider>        remove it and delete its key\n  /providers list                     what is connected"
                    .to_string(),
            )),
        }
    }

    /// A provider form was filled in: `provider_form` says which.
    fn save_provider_form(&mut self, values: Vec<String>) {
        let what = std::mem::take(&mut self.provider_form);
        let mut v = values.into_iter();
        let mut next = || v.next().unwrap_or_default();
        let (verb, which) = what.split_once(' ').unwrap_or((what.as_str(), ""));
        if verb == "model" {
            let id = next();
            return self.run_provider(&format!("model {which} {}", id.trim()));
        }
        let adding = if which == "other" || verb == "edit" {
            let (name, base, key, context) = (next(), next(), next(), next());
            // "edit <id>": that saved custom provider is changed. "add other": a new one.
            let replace_id = (verb == "edit").then(|| which.to_string());
            crate::providers::Adding { preset: crate::providers::CUSTOM.to_string(), name, base, key, context: context.trim().replace([',', ' ', '_'], "").parse().ok(), signed_in: false, replace_id }
        } else {
            crate::providers::Adding { preset: which.to_string(), key: next(), ..Default::default() }
        };
        self.push(Kind::Notice("Connecting...".to_string()));
        let (notes, handle) = (self.notes.clone(), self.handle.clone());
        tokio::spawn(async move {
            match crate::providers::add(adding).await {
                Ok(p) => {
                    let tail = if p.chosen.is_some() { format!(" Add one with /providers model {} <id>.", p.id) } else { " Pick one with /model.".to_string() };
                    let _ = notes.send(Kind::Notice(format!("{}{tail}", crate::providers::added_note(&p))));
                    handle.send(Command::ReloadProviders);
                }
                Err(e) => {
                    let _ = notes.send(Kind::Error(format!("{e} Nothing was saved.")));
                }
            }
        });
    }

    /// `/server`, `/server add`, `/server test|remove|trust|ask <name>`.
    fn run_server(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        let named = |me: &mut Self, verb: &str| -> Option<String> {
            match words.get(1) {
                Some(n) => Some(n.to_string()),
                None => {
                    me.push(Kind::Error(format!("Which server? /server {verb} <name>")));
                    None
                }
            }
        };
        match words.first().copied() {
            None => {
                let vault = Vault::load();
                let mut s = String::new();
                if vault.servers.is_empty() {
                    s.push_str("No servers saved yet. Save one and the AI can run commands on it by its nickname. It is never told the address, user name or password: those stay on this computer (the password in your system keychain), and LS Code removes them from command output too.\n");
                } else {
                    s.push_str("Saved servers (only the nickname and note are shown to the AI)\n");
                    for (name, sv) in &vault.servers {
                        let how = if sv.key_file.is_some() { "key file" } else { "password" };
                        let policy = if sv.policy == Policy::Trusted { "runs without asking" } else { "asks before each command" };
                        s.push_str(&format!("  {name:<16} {}@{}:{}  ·  {how}  ·  {policy}\n", sv.user, sv.host, sv.port));
                        if !sv.note.is_empty() {
                            s.push_str(&format!("  {:<16} {}\n", "", sv.note));
                        }
                    }
                }
                s.push_str("\n  /server add             save a server\n  /server test <name>     check that it connects\n  /server trust <name>    let commands run on it without asking\n  /server ask <name>      ask before each command again\n  /server remove <name>   forget it and its password\nOnce connected, the AI can read whatever that login can read on the server. Use a login with only the access the work needs.");
                self.push(Kind::Notice(s));
            }
            Some(verb @ ("add" | "edit")) => {
                // Editing starts from what is saved; the password is typed again, since it is never read back.
                let old = if verb == "edit" { words.get(1).and_then(|n| Vault::load().servers.get(*n).cloned().map(|s| (n.to_string(), s))) } else { None };
                if verb == "edit" && old.is_none() {
                    return self.push(Kind::Error("Which server? /server edit <name>".to_string()));
                }
                let had = |f: &dyn Fn(&(String, crate::servers::Server)) -> String| old.as_ref().map(f).unwrap_or_default();
                let field = |label, hint: &str, secret, value: String| FormField { label, hint: hint.to_string(), value, secret };
                self.overlay = Some(Overlay::Form {
                    title: if old.is_some() { "Change a server (enter keeps a line as it is)".to_string() } else { "Save a server".to_string() },
                    fields: vec![
                        field("Nickname", "What you and the AI will call it, e.g. prod-web. Letters, digits, - and _.", false, had(&|o| o.0.clone())),
                        field("Address", "Host name or IP address. Stays on this computer.", false, had(&|o| o.1.host.clone())),
                        field("Port", "Leave blank for 22.", false, had(&|o| o.1.port.to_string())),
                        field("User name", "The login on the server, e.g. root or deploy.", false, had(&|o| o.1.user.clone())),
                        field("Password", "Stored in your system keychain. With a key file, its passphrase (blank if none). Type it again when changing a server.", true, String::new()),
                        field("Key file", "Optional: full path of a private key, e.g. C:\\Users\\you\\.ssh\\id_ed25519. Blank = use the password.", false, had(&|o| o.1.key_file.clone().unwrap_or_default())),
                        field("Note for the AI", "Optional: what this server is, e.g. staging web server, Ubuntu 24.04.", false, had(&|o| o.1.note.clone())),
                    ],
                    index: 0,
                });
            }
            Some("test") => {
                if let Some(name) = named(self, "test") {
                    if !Vault::load().servers.contains_key(&name) {
                        return self.push(Kind::Error(format!("There is no saved server called {name}.")));
                    }
                    self.push(Kind::Notice(format!("Connecting to {name}...")));
                    self.handle.send(Command::TestServer(name));
                }
            }
            Some(verb @ ("trust" | "ask")) => {
                if let Some(name) = named(self, verb) {
                    match servers::set_policy(&name, if verb == "trust" { Policy::Trusted } else { Policy::Ask }) {
                        Ok(true) => self.push(Kind::Notice(if verb == "trust" { format!("Commands on {name} now run without asking.") } else { format!("LS Code asks before each command on {name} again.") })),
                        Ok(false) => self.push(Kind::Error(format!("There is no saved server called {name}."))),
                        Err(e) => self.push(Kind::Error(e.to_string())),
                    }
                }
            }
            Some("remove") => {
                if let Some(name) = named(self, "remove") {
                    match servers::remove(&name) {
                        Ok(true) => self.push(Kind::Notice(format!("Forgot server {name} and removed its password from the keychain."))),
                        Ok(false) => self.push(Kind::Error(format!("There is no saved server called {name}."))),
                        Err(e) => self.push(Kind::Error(e.to_string())),
                    }
                }
            }
            Some(other) => self.push(Kind::Error(format!("/server does not know \"{other}\". Type /server to see what it can do."))),
        }
    }

    /// `/db`, `/db add`, `/db test <name>`, `/db remove <name>`.
    fn run_db(&mut self, arg: &str) {
        use crate::dbs;
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words.as_slice() {
            [] => {
                let vault = dbs::Vault::load();
                let mut s = String::new();
                if vault.dbs.is_empty() {
                    s.push_str("No databases saved yet. Save one and the AI can query it by its nickname. It is never told the address, user name or password: those stay in this computer's keychain, and LS Code removes them from results and error messages too.\n");
                } else {
                    s.push_str("Saved databases (only the nickname, kind and note are shown to the AI)\n");
                    for (name, d) in &vault.dbs {
                        s.push_str(&format!("  {name:<16} {}  ·  {}\n", d.kind.label(), if d.read_only { "read-only" } else { "changes allowed, each asks first" }));
                        if !d.note.is_empty() {
                            s.push_str(&format!("  {:<16} {}\n", "", d.note));
                        }
                    }
                }
                s.push_str("\n  /db add              save a database (PostgreSQL or MySQL/MariaDB)\n  /db test <name>      check that it connects\n  /db remove <name>    forget it and its address\nThe AI can read whatever that database login can read, and the rows it reads go to the model like any other text. Use a login with only the access the work needs, and keep databases read-only unless it must change data.");
                self.push(Kind::Notice(s));
            }
            ["add"] => {
                let field = |label, hint: &str, secret| FormField { label, hint: hint.to_string(), value: String::new(), secret };
                self.overlay = Some(Overlay::Form {
                    title: "Save a database".to_string(),
                    fields: vec![
                        field("Nickname", "What you and the AI will call it, e.g. shop-prod. Letters, digits, - and _.", false),
                        field("Address", "postgres://user:password@host:5432/database or mysql://user:password@host:3306/database. Stays in this computer's keychain. Add ?sslmode=require for an encrypted connection.", true),
                        field("Allow changes", "Leave blank for read-only (recommended). Type yes to let the AI change data; each change still asks you first.", false),
                        field("Note for the AI", "Optional: what this database is, e.g. the shop's production data, be careful.", false),
                    ],
                    index: 0,
                });
            }
            ["test", name] => {
                let (notes, name) = (self.notes.clone(), name.to_lowercase());
                self.push(Kind::Notice(format!("Connecting to {name}...")));
                tokio::spawn(async move {
                    let out = dbs::query(&name, "select 1 as connected", &tokio_util::sync::CancellationToken::new()).await;
                    let _ = notes.send(if out.ok { Kind::Notice(format!("Connected to {name} and ran a test query. It is ready to use.")) } else { Kind::Error(format!("Could not use {name}: {}", out.content)) });
                });
            }
            ["remove", name] => match dbs::remove(&name.to_lowercase()) {
                Ok(true) => self.push(Kind::Notice(format!("Forgot the database {name} and removed its address from the keychain."))),
                Ok(false) => self.push(Kind::Error(format!("There is no saved database called {name}."))),
                Err(e) => self.push(Kind::Error(e)),
            },
            _ => self.push(Kind::Error("I did not understand that. Type /db to see what it can do.".to_string())),
        }
    }

    fn save_server_form(&mut self, values: Vec<String>) {
        let mut v = values.into_iter();
        let mut next = || v.next().unwrap_or_default();
        let new = NewServer { name: next(), host: next(), port: next(), user: next(), secret: next(), key_file: next(), note: next() };
        let name = new.name.trim().to_string();
        match servers::add(new) {
            Ok(()) => self.push(Kind::Notice(format!("Saved server {name}. Check it with /server test {name}. The AI can now use it by that name."))),
            Err(e) => self.push(Kind::Error(format!("The server was not saved: {e} Run /server add to try again."))),
        }
    }

    /// `/mcp`, `/mcp add <name> <command or address>`, `/mcp remove|off|on <name>`, `/mcp reload`.
    fn run_mcp(&mut self, arg: &str) {
        let words: Vec<String> = arg.split_whitespace().map(str::to_string).collect();
        let changed = |me: &mut Self, what: String| {
            me.push(Kind::Notice(what));
            me.handle.send(Command::ReloadMcp);
        };
        match words.first().map(String::as_str) {
            None => {
                let mut s = String::new();
                if self.mcp.is_empty() {
                    s.push_str("No MCP servers yet. They give the model extra tools (a database, a browser, your issue tracker...).\n");
                } else {
                    s.push_str("MCP servers\n");
                    for m in &self.mcp {
                        let state = match &m.state {
                            Ok(tools) => format!("connected, {} tool{}", tools.len(), if tools.len() == 1 { "" } else { "s" }),
                            Err(why) => why.clone(),
                        };
                        s.push_str(&format!("  {:<16} {state}\n", m.name));
                        s.push_str(&format!("  {:<16} {}\n", "", crate::tools::clip(&m.target, 80)));
                    }
                }
                s.push_str("\n  /mcp add <name> <command>        a program to start, e.g. /mcp add files npx -y @modelcontextprotocol/server-filesystem .\n  /mcp add <name> <https://...>    a server on the web\n  /mcp remove <name>   /mcp off <name>   /mcp on <name>   /mcp reload\n  /mcp login <name>    sign in to a server on the web that asks for it (opens your browser)   /mcp logout <name>\nPut KEY=value words before the command for settings the server needs.");
                self.push(Kind::Notice(s));
            }
            Some("add") => {
                // Quotes keep a path with spaces in one piece.
                let words = mcp::split_words(arg);
                let Some(name) = words.get(1) else { return self.push(Kind::Error("Give the server a name: /mcp add <name> <command or address>".to_string())) };
                match mcp::add_server(name, &words[2..]) {
                    Ok(()) => changed(self, format!("Saved MCP server \"{name}\".")),
                    Err(e) => self.push(Kind::Error(e.to_string())),
                }
            }
            // On and off apply here and to the sessions still to come. Sessions that are open, and
            // saved ones, keep the answer they started with.
            Some(verb @ ("off" | "on")) => {
                let Some(name) = words.get(1) else { return self.push(Kind::Error(format!("Which server? /mcp {verb} <name>"))) };
                match mcp::set_default(name, verb == "off") {
                    Ok(()) => {
                        self.settings.set_mcp(name, verb == "off");
                        self.save_settings();
                        self.push(Kind::Notice(format!("MCP server \"{name}\" is {verb} in this session, and new sessions start with it {verb} too. Other sessions that are open keep their own choice.")));
                    }
                    Err(e) => self.push(Kind::Error(e.to_string())),
                }
            }
            Some("remove") => {
                let Some(name) = words.get(1) else { return self.push(Kind::Error("Which server? /mcp remove <name>".to_string())) };
                match mcp::remove_server(name) {
                    Ok(true) => {
                        self.settings.mcp_off.retain(|n| n != name);
                        self.settings.mcp_on.retain(|n| n != name);
                        self.save_settings();
                        changed(self, format!("MCP server \"{name}\" removed from the saved list. Sessions that are using it keep it until they reload."));
                    }
                    Ok(false) => self.push(Kind::Error(format!("There is no MCP server called {name}."))),
                    Err(e) => self.push(Kind::Error(e.to_string())),
                }
            }
            Some("catalog") => {
                let have = mcp::McpConfig::load();
                let mut s = String::from("Well-known MCP servers you can add in one step\n");
                for e in mcp::CATALOG {
                    let state = if have.servers.contains_key(e.name) { "added" } else if e.needs.is_empty() { "nothing needed" } else { e.needs };
                    s.push_str(&format!("  {:<20} {}\n  {:<20} ({state})\n", e.name, e.about, ""));
                }
                s.push_str("\n  /mcp install <name> [token]   add one   ·   /mcp remove <name>   take it out\nThese are made and run by other parties. One that starts with npx is downloaded and run on this computer; one on the web receives what the AI sends it. Add the ones you trust.");
                self.push(Kind::Notice(s));
            }
            Some("install") => {
                let Some(name) = words.get(1) else { return self.push(Kind::Error("Which one? /mcp install <name>   (see /mcp catalog)".to_string())) };
                match mcp::install(name, words.get(2).map(String::as_str)) {
                    Ok(entry) => changed(self, format!("Added \"{}\": {}.", entry.name, entry.about.to_lowercase())),
                    Err(e) => self.push(Kind::Error(e.to_string())),
                }
            }
            Some(verb @ ("login" | "logout")) => {
                let Some(name) = words.get(1) else { return self.push(Kind::Error(format!("Which server? /mcp {verb} <name>"))) };
                if verb == "login" && self.busy {
                    return self.flash("Wait for the current task to finish first");
                }
                self.handle.send(if verb == "login" { Command::McpLogin(name.clone()) } else { Command::McpLogout(name.clone()) });
            }
            Some("test") => {
                let Some(name) = words.get(1).cloned() else { return self.push(Kind::Error("Which server? /mcp test <name>".to_string())) };
                match mcp::McpConfig::read() {
                    Err(e) => self.push(Kind::Error(e)),
                    Ok(cfg) => match cfg.servers.get(&name).cloned() {
                        None => self.push(Kind::Error(format!("There is no MCP server called {name}."))),
                        Some(srv) => {
                            let (notes, proxy, cwd) = (self.notes.clone(), self.settings.proxy_mode, self.cwd.clone());
                            self.push(Kind::Notice(format!("Testing MCP server \"{name}\"...")));
                            tokio::spawn(async move {
                                let msg = match mcp::test_server(&name, &srv, proxy, &cwd).await {
                                    Ok((tools, ms)) => {
                                        let preview: Vec<&str> = tools.iter().take(12).map(|t| t.name.as_str()).collect();
                                        let more = if tools.len() > 12 { format!(" (+{} more)", tools.len() - 12) } else { String::new() };
                                        let list = if preview.is_empty() { String::new() } else { format!("\n  Tools: {}{}", preview.join(", "), more) };
                                        Kind::Notice(format!("MCP \"{name}\" OK — connected in {ms}ms ({} tool{}).{list}", tools.len(), if tools.len() == 1 { "" } else { "s" }))
                                    }
                                    Err(e) => Kind::Error(format!("MCP \"{name}\" failed: {e}")),
                                };
                                let _ = notes.send(msg);
                            });
                        }
                    },
                }
            }
            Some("reload") => changed(self, "Reconnecting to the MCP servers.".to_string()),
            Some(other) => self.push(Kind::Error(format!("/mcp does not know \"{other}\". Type /mcp to see what it can do."))),
        }
    }

    /// The questions /goal asks, one after another.
    fn open_goal_form(&mut self) {
        let budget = self.state.budget_usd;
        let usual = self.settings.limit("rounds");
        self.overlay = Some(Overlay::Form {
            title: FORM_GOAL.to_string(),
            fields: vec![
                FormField {
                    label: "Goal",
                    hint: "What should be true when this is finished? For example: every test in tests/ passes. LS Code turns it into a checklist for you to approve, then works until a separate judge model has verified every point.".to_string(),
                    value: String::new(),
                    secret: false,
                },
                FormField {
                    label: "Spending limit",
                    hint: match budget {
                        Some(b) => format!("Dollars the goal may cost before LS Code pauses and asks. It is ${b:.2} now (the same limit /budget sets); change it or press enter to keep it. Blank = no limit."),
                        None => "Optional. Dollars the goal may cost before LS Code pauses and asks, e.g. 5. Blank = no limit. This is the same limit /budget sets.".to_string(),
                    },
                    value: budget.map(|b| format!("{b:.2}")).unwrap_or_default(),
                    secret: false,
                },
                FormField {
                    label: "Rounds",
                    hint: format!("Optional. How many times the judge may send the work back before LS Code stops and asks you (1 to 50). Blank = {usual}."),
                    value: String::new(),
                    secret: false,
                },
            ],
            index: 0,
        });
    }

    fn start_goal_form(&mut self, values: Vec<String>) {
        let text = values.first().map(|v| v.trim().to_string()).unwrap_or_default();
        if text.is_empty() {
            return self.flash("No goal was typed");
        }
        let rounds = match values.get(2).map(|v| v.trim()).unwrap_or("") {
            "" => None,
            r => match r.parse::<u32>() {
                Ok(n) if (1..=50).contains(&n) => Some(n),
                _ => return self.push(Kind::Error("Rounds is a whole number from 1 to 50. The goal was not started; type /goal to try again.".to_string())),
            },
        };
        // The limit is only touched when it was changed.
        let typed = values.get(1).map(|v| v.trim().trim_start_matches('$').to_string()).unwrap_or_default();
        let wanted = if typed.is_empty() { None } else { typed.parse::<f64>().ok().filter(|v| *v > 0.0 && v.is_finite()) };
        if !typed.is_empty() && wanted.is_none() && typed != "0" {
            return self.push(Kind::Error("The spending limit is a number of dollars, for example 5 or 0.50. The goal was not started; type /goal to try again.".to_string()));
        }
        let same = match (wanted, self.state.budget_usd) {
            (Some(a), Some(b)) => (a - b).abs() < 0.005,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.set_budget(&typed);
        }
        self.push(Kind::User(format!("/goal {text}")));
        self.own_messages.push_back(format!("/goal {text}"));
        self.handle.send(Command::GoalStart { text, rounds });
    }

    /// What can be done with the goal there is: shown by /goal while one is running, paused or stopped.
    fn open_goal_menu(&mut self) {
        let Some(g) = self.state.goal.clone() else { return };
        let item = |label: &str, hint: &str, value: &str| PickItem { label: label.to_string(), hint: hint.to_string(), value: value.to_string(), current: false, section: "" };
        let items = if g.phase.active() {
            vec![
                item("Pause the goal", "Stops the work now. Everything done so far is kept and you can carry on later.", "pause"),
                item("Keep going", "Close this and let it work.", "close"),
            ]
        } else {
            let carry = match g.phase {
                GoalPhase::NotApproved => format!("Gives it another {} rounds, starting from the judge's last findings.", g.rounds),
                GoalPhase::Blocked => "For when you have dealt with what the judge needed from you.".to_string(),
                _ => "Picks up where it stopped. The finish line stays the same.".to_string(),
            };
            vec![item("Carry on with the goal", &carry, "resume"), item("Start a different goal", "Replaces this one.", "new"), item("Drop the goal", "Forget it. Files stay as they are now.", "drop")]
        };
        self.overlay = Some(Overlay::Picker { title: format!("Goal: {}", crate::tools::clip(g.text.lines().next().unwrap_or(""), 60)), kind: PickKind::Goal, items, selected: 0, filter: String::new() });
    }

    fn open_repeat_form(&mut self) {
        let existing = self.state.repeat.clone();
        let prefill_prompt = existing
            .as_ref()
            .map(|r| r.prompt.clone())
            .or_else(|| self.history.iter().rev().find(|h| !h.trim_start().starts_with('/')).cloned())
            .unwrap_or_default();
        let prefill_max = existing.as_ref().and_then(|r| r.max_runs).map(|n| n.to_string()).unwrap_or_default();
        self.overlay = Some(Overlay::Form {
            title: FORM_REPEAT.to_string(),
            fields: vec![
                FormField {
                    label: "Prompt",
                    hint: if self.busy {
                        "Prompt to send automatically as soon as the current turn finishes, and again after every completed turn until you turn it off (/repeat off).".to_string()
                    } else {
                        "Prompt to send now and automatically re-send every time the AI finishes a turn, until you turn it off (/repeat off).".to_string()
                    },
                    value: prefill_prompt,
                    secret: false,
                },
                FormField {
                    label: "Max rounds",
                    hint: "Optional. Stop automatically after this many repeat rounds (blank = unlimited until you turn it off).".to_string(),
                    value: prefill_max,
                    secret: false,
                },
            ],
            index: 0,
        });
    }

    fn start_repeat_form(&mut self, values: Vec<String>) {
        let prompt = values.first().map(|v| v.trim().to_string()).unwrap_or_default();
        if prompt.is_empty() {
            return self.flash("No prompt was typed");
        }
        let max_runs = match values.get(1).map(|v| v.trim()).unwrap_or("") {
            "" => None,
            raw => match raw.parse::<u32>() {
                Ok(n) if (1..=1000).contains(&n) => Some(n),
                _ => return self.push(Kind::Error("Max rounds must be a whole number from 1 to 1000 (or blank for unlimited).".to_string())),
            },
        };
        let was_active = self.state.repeat.is_some();
        self.handle.send(Command::RepeatSet {
            prompt,
            max_runs,
            start_now: !self.busy && !was_active,
        });
    }

    fn open_repeat_menu(&mut self) {
        let Some(r) = self.state.repeat.clone() else { return };
        let item = |label: &str, hint: &str, value: &str| PickItem { label: label.to_string(), hint: hint.to_string(), value: value.to_string(), current: false, section: "" };
        let round_note = match (r.runs, r.max_runs) {
            (0, Some(m)) => format!("Armed · up to {m} rounds"),
            (0, None) => "Armed · runs automatically after this turn".to_string(),
            (n, Some(m)) => format!("Round {n} of {m}"),
            (n, None) => format!("Round {n} · unlimited"),
        };
        let items = vec![
            item("Turn off repeat", if self.busy { "Stops repeating after the current turn finishes." } else { "Turns off automatic repeat immediately." }, "stop"),
            item("Edit repeat prompt", &format!("{round_note}. Change the prompt or round limit live."), "edit"),
            item("Keep repeating", "Close this menu and keep running.", "close"),
        ];
        self.overlay = Some(Overlay::Picker {
            title: format!("Repeat: {}", crate::tools::clip(r.prompt.lines().next().unwrap_or(""), 58)),
            kind: PickKind::Repeat,
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    fn resume_goal(&mut self) {
        match self.state.goal.as_ref().map(|g| g.phase) {
            Some(p) if p.resumable() => {
                if self.busy {
                    return self.flash("Wait for the current task to finish, then resume the goal");
                }
                self.push(Kind::User("/goal resume".to_string()));
                self.own_messages.push_back("/goal resume".to_string());
                self.handle.send(Command::GoalResume);
            }
            Some(p) if p.active() => self.flash("The goal is already being worked on"),
            _ => self.flash("There is no goal to resume. Start one with /goal"),
        }
    }

    fn set_temperature(&mut self, raw: &str) {
        match self.settings.set_temperature(raw) {
            Ok(value) => {
                self.save_settings();
                self.push(Kind::Notice(match value {
                    Some(t) => format!("Temperature is now {t}. It applies from the next request on."),
                    None => "Temperature is back to the model's own default.".to_string(),
                }));
            }
            Err(why) => self.push(Kind::Error(why)),
        }
    }

    fn set_budget(&mut self, raw: &str) {
        let raw = raw.trim().trim_start_matches('$');
        let value = if raw.is_empty() || raw == "0" || raw == "off" || raw == "none" {
            None
        } else {
            match raw.parse::<f64>() {
                Ok(v) if v > 0.0 && v.is_finite() => Some(v),
                _ => return self.push(Kind::Error("Enter the budget as a number of dollars, for example 2 or 0.50.".to_string())),
            }
        };
        self.settings.task_budget_usd = value;
        self.state.budget_usd = value;
        self.save_settings();
        self.handle.send(Command::SetBudget(value));
        self.push(Kind::Notice(match value {
            Some(v) => format!("Each task now stops and asks once it has cost ${v:.2}."),
            None => "Task budget removed.".to_string(),
        }));
    }

    /// The settings screen: one list per page, each row showing its current state. Choosing a row
    /// flips it, or opens the page or the question that changes it, and the list comes back.
    fn open_settings(&mut self, page: &str, select: &str) {
        use crate::settings::{ProxyMode, mask_proxy};
        // The proxy's address is one for the computer; another terminal may have changed it.
        self.settings.proxy = Settings::load().proxy;
        let row = |label: &str, hint: String, value: &str, on: bool| PickItem { label: label.to_string(), hint, value: value.to_string(), current: on, section: "" };
        let sec = |section: &'static str, label: &str, hint: String, value: &str, on: bool| PickItem { label: label.to_string(), hint, value: value.to_string(), current: on, section };
        let onoff = |b: bool| if b { "on".to_string() } else { "off".to_string() };
        let mut items: Vec<PickItem> = Vec::new();
        let mut back = "main";
        let (kind_of_page, item_name) = page.split_once(':').unwrap_or((page, ""));
        let title = match kind_of_page {
            "local" => {
                let hw = crate::local::detect_hardware();
                if !self.local_allowed {
                    items.push(row("Switched off at LessStrict", "an admin has switched local models off".to_string(), "page:local", false));
                    items.push(row("Your device", hw.summary, "noop:", false));
                } else {
                    let cfg = crate::local::load_config();
                    items.push(row("Your device", hw.summary, "noop:", false));
                    items.push(row("Scan device now", "Discover LM Studio, Ollama, and GGUF models on this computer".to_string(), "local_scan:", false));
                    items.push(row("Unload local models now", "Free GPU VRAM and system RAM across Ollama, LM Studio, and built-in runner".to_string(), "local_unload_all:", false));
                    items.push(row(
                        "Auto-unload idle",
                        format!("{}  ·  Enter to change", crate::local::idle_unload_label(cfg.idle_unload_mins)),
                        "local_idle_cycle:",
                        cfg.idle_unload_mins >= 0,
                    ));
                    items.push(row(
                        "Unload on model switch",
                        if cfg.unload_on_switch { "ON  ·  frees GPU when switching models".to_string() } else { "off  ·  keeps model in memory when switching".to_string() },
                        "local_switch_unload:",
                        cfg.unload_on_switch,
                    ));
                    for m in &cfg.catalog {
                        let on = cfg.enabled.iter().any(|e| e == &m.id);
                        let sz = crate::local::format_bytes(m.size_bytes);
                        let hint = format!("{}  ·  {}  ·  {}", if on { "ON" } else { "off" }, m.source, if sz.is_empty() { m.runtime.label().to_string() } else { sz });
                        items.push(row(&m.name, hint, &format!("local_toggle:{}", m.id), on));
                    }
                    if cfg.catalog.is_empty() {
                        items.push(row("No local models found yet", "Press Enter on 'Scan device now' or open LS Code Window to search & download".to_string(), "local_scan:", false));
                    }
                }
                "Settings · Local models"
            }
            "providers" => {
                if !self.own_allowed {
                    items.push(row("Switched off at LessStrict", "an admin has switched own AI providers off".to_string(), "page:providers", false));
                } else {
                    let view = crate::providers::view();
                    for p in view["providers"].as_array().into_iter().flatten() {
                        let (shown, all) = (p["shown"].as_u64().unwrap_or(0), p["models"].as_array().map(Vec::len).unwrap_or(0));
                        let count = if shown as usize == all { format!("{all} model{}", if all == 1 { "" } else { "s" }) } else { format!("{shown} of {all} models") };
                        items.push(row(p["name"].as_str().unwrap_or(""), format!("{count}{}", if p["has_key"].as_bool() == Some(false) && p["preset"] != "custom" { "  ·  API key missing" } else { "" }), &format!("page:provider:{}", p["id"].as_str().unwrap_or("")), false));
                    }
                    items.push(row("Add provider", "OpenAI, Anthropic, Google, xAI, DeepSeek, Mistral, Groq, OpenRouter, or a custom server".to_string(), "page:provider-add", false));
                }
                "Settings · Your own models"
            }
            "provider-add" => {
                back = "providers";
                for p in crate::providers::PRESETS {
                    if p.id == "openrouter" {
                        items.push(row("OpenRouter (sign in)", "opens your browser".to_string(), "close:provider login", false));
                        items.push(row("OpenRouter (API key)", format!("key from {}", p.keys_at.trim_start_matches("https://")), "do:provider add openrouter", false));
                    } else {
                        items.push(row(p.name, format!("key from {}", p.keys_at.trim_start_matches("https://")), &format!("do:provider add {}", p.id), false));
                    }
                }
                items.push(row("Custom", "Ollama, LM Studio, or any OpenAI-compatible API".to_string(), "do:provider add other", false));
                "Settings · Add provider"
            }
            "provider" => {
                back = "providers";
                let view = crate::providers::view();
                if let Some(p) = view["providers"].as_array().into_iter().flatten().find(|p| p["id"] == item_name) {
                    let pick = p["pick"].as_bool() == Some(true);
                    let models: Vec<&serde_json::Value> = p["models"].as_array().into_iter().flatten().collect();
                    if pick {
                        items.push(row("Add a model", format!("by its ID  ·  {} available", models.len()), &format!("do:provider model {item_name}"), false));
                    }
                    for m in models.iter().filter(|m| m["shown"].as_bool() == Some(true)) {
                        items.push(row(m["name"].as_str().unwrap_or(""), format!("{}  ·  enter removes it", m["id"].as_str().unwrap_or("")), &format!("stay:provider hide {item_name} {}", m["id"].as_str().unwrap_or("")), true));
                    }
                    if !pick {
                        for m in models.iter().filter(|m| m["shown"].as_bool() != Some(true)) {
                            items.push(row(m["name"].as_str().unwrap_or(""), format!("{}  ·  hidden  ·  enter shows it", m["id"].as_str().unwrap_or("")), &format!("stay:provider show {item_name} {}", m["id"].as_str().unwrap_or("")), false));
                        }
                    }
                    items.push(row("Show all models", (if pick { "off  ·  only the models you add are listed" } else { "on  ·  every model from this provider is listed" }).to_string(), &format!("stay:provider pick {item_name} {}", if pick { "off" } else { "on" }), !pick));
                    items.push(row("Refresh models", "get the provider's current list".to_string(), &format!("close:provider refresh {item_name}"), false));
                    if p["signed_in"].as_bool() == Some(true) {
                        items.push(row("Sign in again", "replaces the key OpenRouter made for LS Code".to_string(), "close:provider login", false));
                    } else {
                        items.push(row("Change key", "stored in your system keychain".to_string(), &format!("do:provider add {item_name}"), false));
                    }
                    items.push(row("Remove provider", "also deletes its key from your keychain".to_string(), &format!("up:provider remove {item_name}"), false));
                }
                "Settings · Provider"
            }
            "servers" => {
                for (name, sv) in &Vault::load().servers {
                    let policy = if sv.policy == Policy::Trusted { "runs without asking" } else { "asks before each command" };
                    items.push(row(name, format!("{}@{}:{}  ·  {policy}", sv.user, sv.host, sv.port), &format!("page:server:{name}"), false));
                }
                items.push(row("Add a server", "the AI can then work on it by its nickname, without ever seeing the address or password".to_string(), "do:server add", false));
                "Settings · Servers"
            }
            "server" => {
                back = "servers";
                let trusted = Vault::load().servers.get(item_name).map(|s| s.policy == Policy::Trusted).unwrap_or(false);
                items.push(row("Test the connection", String::new(), &format!("close:server test {item_name}"), false));
                items.push(row("Run commands without asking", if trusted { "on  ·  choose to make it ask before each command again".to_string() } else { "off  ·  it asks before each command".to_string() }, &format!("stay:server {} {item_name}", if trusted { "ask" } else { "trust" }), trusted));
                items.push(row("Change its details", "address, port, user, password, key file, note".to_string(), &format!("do:server edit {item_name}"), false));
                items.push(row("Remove it", "forgets it and deletes its password from the keychain".to_string(), &format!("up:server remove {item_name}"), false));
                "Settings · Server"
            }
            "dbs" => {
                for (name, d) in &crate::dbs::Vault::load().dbs {
                    items.push(row(name, format!("{}  ·  {}", d.kind.label(), if d.read_only { "read-only" } else { "changes allowed, each asks first" }), &format!("page:dbx:{name}"), false));
                }
                items.push(row("Add a database", "PostgreSQL or MySQL/MariaDB; the AI queries it by its nickname and never sees the address".to_string(), "do:db add", false));
                "Settings · Databases"
            }
            "dbx" => {
                back = "dbs";
                items.push(row("Test the connection", String::new(), &format!("close:db test {item_name}"), false));
                items.push(row("Replace it", "save it again under the same nickname with a new address or setting".to_string(), "do:db add", false));
                items.push(row("Remove it", "forgets it and deletes its address from the keychain".to_string(), &format!("up:db remove {item_name}"), false));
                "Settings · Database"
            }
            "mcpx" => {
                back = "mcp";
                let off = mcp::McpConfig::load().servers.get(item_name).map(|s| self.settings.mcp_is_off(item_name, s.disabled)).unwrap_or(false);
                items.push(row("Test connection", "connects live and prints latency + tool count".to_string(), &format!("close:mcp test {item_name}"), false));
                items.push(row("Switched on", if off { "off  ·  choose to switch it on".to_string() } else { "on  ·  choose to switch it off".to_string() }, &format!("stay:mcp {} {item_name}", if off { "on" } else { "off" }), !off));
                items.push(row("Remove it", "takes it out of your list; you can add it again later".to_string(), &format!("up:mcp remove {item_name}"), false));
                "Settings · MCP server"
            }
            "marketplace" => {
                let st = crate::marketplace::load_state();
                let mcp_cfg = mcp::McpConfig::load();
                let custom_skills: Vec<_> = crate::skills::discover_all(&self.cwd)
                    .into_iter()
                    .filter(|s| s.builtin.is_none())
                    .collect();
                items.push(sec("Browse & install", "Search registries", "type /marketplace search <mcp|skills|plugins> [query] in chat".to_string(), "close:marketplace list", false));
                items.push(row("Add plugin source", "GitHub owner/repo or https://.../marketplace.json URL".to_string(), "ask:mktsource", false));
                if !st.plugins.is_empty() {
                    let mut first = true;
                    for p in st.plugins.values() {
                        let hint = format!(
                            "{}  ·  {} MCP, {} skill, {} cmd, {} agent",
                            if p.enabled { "on" } else { "off" },
                            p.mcp_servers.len(),
                            p.skills.len(),
                            p.commands.len(),
                            p.agents.len()
                        );
                        let val = format!("page:mkt_plugin:{}", p.id);
                        items.push(if first { first = false; sec("Installed plugins", &p.name, hint, &val, p.enabled) } else { row(&p.name, hint, &val, p.enabled) });
                    }
                }
                if !mcp_cfg.servers.is_empty() {
                    let mut first = true;
                    for (name, srv) in &mcp_cfg.servers {
                        let off = self.settings.mcp_is_off(name, srv.disabled);
                        let hint = format!("{}  ·  Enter to test, toggle, or remove", if off { "off" } else { "on" });
                        let val = format!("page:mcpx:{name}");
                        items.push(if first { first = false; sec("Installed MCP servers", name, hint, &val, !off) } else { row(name, hint, &val, !off) });
                    }
                }
                if !custom_skills.is_empty() {
                    let mut first = true;
                    for sk in &custom_skills {
                        let on = crate::skills::is_on(sk, &self.settings);
                        let hint = format!("{}  ·  {}  ·  Enter toggles for this session", if on { "on" } else { "off" }, sk.origin);
                        let val = format!("skill:{}", sk.name);
                        items.push(if first { first = false; sec("Custom skills", &sk.name, hint, &val, on) } else { row(&sk.name, hint, &val, on) });
                    }
                }
                if !st.sources.is_empty() {
                    let mut first = true;
                    for src in &st.sources {
                        let hint = format!("{}  ·  {}", if src.enabled { "on" } else { "off" }, crate::tools::clip(&src.url, 68));
                        let val = format!("mkt_source:{}", src.name);
                        items.push(if first { first = false; sec("Plugin sources", &src.label, hint, &val, src.enabled) } else { row(&src.label, hint, &val, src.enabled) });
                    }
                }
                "Settings · Marketplace (MCP servers, Agent Skills & Open Plugins)"
            }
            "mkt_plugin" => {
                back = "marketplace";
                if let Some(p) = crate::marketplace::load_state().plugins.get(item_name) {
                    items.push(row(
                        "Switched on",
                        if p.enabled { "on  ·  choose to disable plugin components".to_string() } else { "off  ·  choose to enable plugin components".to_string() },
                        &format!("stay:marketplace {} plugin {}", if p.enabled { "disable" } else { "enable" }, p.id),
                        p.enabled,
                    ));
                    items.push(row(
                        "Uninstall plugin",
                        format!("removes {} MCP, {} skills, {} commands, {} agents owned by this plugin", p.mcp_servers.len(), p.skills.len(), p.commands.len(), p.agents.len()),
                        &format!("up:marketplace remove plugin {}", p.id),
                        false,
                    ));
                }
                "Settings · Marketplace plugin"
            }
            "channel_pair" => {
                back = "channels";
                if let Some(p) = crate::channels::pending_pairs().into_iter().find(|x| x.id == item_name || x.code == item_name) {
                    items.push(row("Sender", format!("{} ({}) on {} · code {}", p.sender_name, p.sender_id, p.channel, p.code), "noop:", false));
                    items.push(row("Approve (inbound only)", "allows this sender to message LS Code".to_string(), &format!("up:channel approve {}", p.id), false));
                    items.push(row("Approve (inbound + outbound)", "also lets the AI message them (with confirmation)".to_string(), &format!("up:channel approve {} outbound", p.id), false));
                    items.push(row("Deny request", "removes this pairing request".to_string(), &format!("up:channel deny {}", p.id), false));
                }
                "Settings · Pending pairing request"
            }
            "channels" => {
                let cfg = crate::channels::Config::load();
                let pending = crate::channels::pending_pairs();
                if !pending.is_empty() {
                    for (i, p) in pending.iter().enumerate() {
                        let label = format!("Approve {} on {}", p.sender_name, p.channel);
                        let hint = format!("code {}  ·  \"{}\"", p.code, crate::tools::clip(&p.preview, 54));
                        let val = format!("page:channel_pair:{}", p.id);
                        items.push(if i == 0 { sec("Pending pairing approvals", &label, hint, &val, false) } else { row(&label, hint, &val, false) });
                    }
                }
                match &cfg.whatsapp {
                    Some(w) if w.enabled => {
                        let who = w.linked_phone.as_deref().map(|p| format!("+{p}")).unwrap_or_else(|| "linking".to_string());
                        items.push(sec("Two-way platforms", "WhatsApp", format!("{who}  ·  {} outbound contacts", w.policy.outbound_contacts.len()), "noop:", true));
                        items.push(row("Unlink WhatsApp", "removes local WhatsApp auth from this computer".to_string(), "stay:channel whatsapp off", false));
                    }
                    _ => items.push(sec("Two-way platforms", "WhatsApp", "run `lscode channels whatsapp pair` or open LS Code Desktop → Channels".to_string(), "close:channel whatsapp", false)),
                }
                match &cfg.telegram {
                    None => items.push(row("Connect Telegram", "talk to LS Code from your phone through your own bot; choose to paste the bot token".to_string(), "ask:telegram", false)),
                    Some(t) => {
                        items.push(row("Telegram", format!("@{}  ·  {}", t.bot, if t.chat_id.is_some() { "paired" } else { "not paired yet" }), "noop:", true));
                        items.push(row("New pairing code", "to pair a chat, or pair a different one".to_string(), "close:channel telegram pair", false));
                        items.push(row("Disconnect Telegram", "removes the bot token from this computer".to_string(), "stay:channel telegram off", false));
                    }
                }
                if let Some(d) = &cfg.discord {
                    items.push(row("Disconnect Discord", format!("connected as {}", d.bot_name), "stay:channel discord off", true));
                } else {
                    items.push(row("Discord", "connect with: /channel discord <bot-token> or `lscode channels connect discord`".to_string(), "close:channel status", false));
                }
                if let Some(s) = &cfg.slack {
                    items.push(row("Disconnect Slack", format!("{} ({})", s.bot_name, s.team_name), "stay:channel slack off", true));
                } else {
                    items.push(row("Slack", "connect with: /channel slack <xoxb-token> <xapp-token>".to_string(), "close:channel status", false));
                }
                if let Some(m) = &cfg.matrix {
                    items.push(row("Disconnect Matrix", m.user_id.clone(), "stay:channel matrix off", true));
                } else {
                    items.push(row("Matrix", "connect with: /channel matrix <homeserver-url> <token>".to_string(), "close:channel status", false));
                }
                if let Some(m) = &cfg.mattermost {
                    items.push(row("Disconnect Mattermost", format!("@{}", m.username), "stay:channel mattermost off", true));
                } else {
                    items.push(row("Mattermost", "connect with: /channel mattermost <server-url> <token>".to_string(), "close:channel status", false));
                }
                if let Some(s) = &cfg.signal {
                    items.push(row("Disconnect Signal", s.phone_number.clone(), "stay:channel signal off", true));
                } else {
                    items.push(row("Signal", "connect with: /channel signal <api-url> <+phone>".to_string(), "close:channel status", false));
                }
                items.push(sec("Firewall, webhooks & audit", "Outbound AI contacts", "view all contacts the AI is allowed to message (/channel contacts)".to_string(), "close:channel contacts", false));
                items.push(row("Activity & firewall log", "view recent inbound, outbound & blocked messages (/channel log)".to_string(), "close:channel log", false));
                for n in &cfg.notify {
                    items.push(row(&format!("Remove webhook {}", n.name), "stops sending a message there when a task finishes".to_string(), &format!("stay:channel notify remove {}", n.name), false));
                }
                items.push(row("Add a webhook", "Teams, Google Chat, Slack, Discord, ntfy, or JSON webhook".to_string(), "ask:notify", false));
                "Settings · Channels"
            }
            "proxy" => {
                let saved = self.settings.proxy.clone().filter(|p| !p.trim().is_empty());
                let mode = self.settings.proxy_mode;
                let has = saved.is_some();
                items.push(row("Address", saved.as_deref().map(mask_proxy).unwrap_or_else(|| "none saved · choose to type one (host:port:user:password or socks5://...)".to_string()), "proxy:set", false));
                items.push(row("Always", "everything LS Code and the AI's commands do goes through it".to_string(), "proxy:always", has && mode == ProxyMode::Always));
                items.push(row("When needed", "only when you ask for it or a site blocks a direct connection".to_string(), "proxy:ai", has && mode == ProxyMode::WhenNeeded));
                items.push(row("Off", "keep the address saved but do not use it".to_string(), "proxy:off", !has || mode == ProxyMode::Off));
                if has {
                    items.push(row("Forget the address", String::new(), "proxy:forget", false));
                }
                "Settings · Proxy"
            }
            "skills" => {
                let pending = crate::skills::list_proposals(false);
                items.push(sec("Maintenance", "Run health audit", "Check for duplicates, stale skills, bloated files & high failures".to_string(), "skill_audit:", false));
                items.push(row("Prune orphan stats", "Remove telemetry entries for deleted skills".to_string(), "skill_prune:", false));
                for p in pending.iter().take(6) {
                    items.push(row(&format!("Approve: {}", p.title), format!("{:?} · {}", p.kind, crate::tools::clip(&p.reason, 72)), &format!("skill_prop_ok:{}", p.id), true));
                }
                let telemetry = crate::skills::load_telemetry();
                let all_skills = crate::skills::discover_all(&self.cwd);
                for (idx, s) in all_skills.iter().enumerate() {
                    let on = crate::skills::is_on(s, &self.settings);
                    let u = match telemetry.get(&s.name.to_ascii_lowercase()) {
                        Some(t) if t.uses > 0 => format!("  ·  {}× ({}/{} ok)", t.uses, t.successes, t.successes + t.failures),
                        _ => String::new(),
                    };
                    let hint = format!("{}{u}  ·  {}", if on { "on" } else { "off" }, crate::tools::clip(&s.description, 80));
                    if idx == 0 {
                        items.push(sec("Installed skills", &s.name, hint, &format!("skill:{}", s.name), on));
                    } else {
                        items.push(row(&s.name, hint, &format!("skill:{}", s.name), on));
                    }
                }
                "Settings · Skills & Maintenance (Enter to toggle or approve)"
            }
            "plugins" => {
                let all = crate::plugins::discover_all(&self.cwd);
                if all.is_empty() {
                    items.push(row("No plugins installed", "Create one with `/plugins create <id>` or `lscode plugins create <id>`".to_string(), "noop:", false));
                } else {
                    for p in &all {
                        let st = if p.active { "active" } else if !p.trusted { "untrusted — press Enter to trust" } else { "disabled — press Enter to enable" };
                        let action = if p.origin == "project" && !p.trusted {
                            format!("plug_trust:{}", p.manifest.id)
                        } else {
                            format!("plug_toggle:{}", p.manifest.id)
                        };
                        items.push(row(
                            &format!("{} ({})", p.manifest.name, p.manifest.id),
                            format!("[{} · {st}] {} hooks, {} tools, {} cmds", p.origin, p.manifest.hooks.len(), p.manifest.tools.len(), p.manifest.commands.len()),
                            &action,
                            p.active,
                        ));
                        items.push(row(
                            &format!("  Validate {}", p.manifest.id),
                            "Check manifest & executables".to_string(),
                            &format!("plug_test:{}", p.manifest.id),
                            false,
                        ));
                    }
                }
                "Settings · Runtime Plugins (Enter to trust, toggle, or validate)"
            }
            "workflows" => {
                let list = crate::workflows::load();
                if list.is_empty() {
                    items.push(row("No workflows yet", "Create via `lscode workflows add` or Settings → Workflows in Desktop".to_string(), "noop:", false));
                } else {
                    for w in &list {
                        let sched = w.schedule.as_ref().map(|s| format!(" · {}", crate::schedule::describe_when(s))).unwrap_or_default();
                        items.push(row(
                            &format!("{} ({})", w.name, w.slug),
                            format!("[{} · {}{sched}] {} runs · Enter to toggle", w.source.label(), if w.enabled { "on" } else { "off" }, w.run_count),
                            &format!("wf_toggle:{}", w.id),
                            w.enabled,
                        ));
                        items.push(row(
                            &format!("  Dry-run {}", w.slug),
                            "Test conditions and rendered prompt preview".to_string(),
                            &format!("wf_dry:{}", w.slug),
                            false,
                        ));
                    }
                }
                "Settings · Webhook & Cron Workflows"
            }
            "schedules" => {
                let jobs = crate::schedule::load();
                if jobs.is_empty() {
                    items.push(row("No scheduled tasks yet", "Use `/schedule add daily 09:00 <task>` or `/schedule add cron \"0 9 * * 1-5\" <task>`".to_string(), "noop:", false));
                } else {
                    for (i, j) in jobs.iter().enumerate() {
                        let st = if j.running { "running" } else if j.enabled { "active" } else { "paused" };
                        let title = if j.name.is_empty() { format!("#{} {}", i + 1, crate::schedule::describe_when(&j.when)) } else { format!("#{} {} ({})", i + 1, j.name, crate::schedule::describe_when(&j.when)) };
                        items.push(row(&title, format!("[{st}] {} · Enter to pause/resume", crate::tools::clip(&j.task, 70)), &format!("sched_toggle:{}", j.id), j.enabled));
                        items.push(row(&format!("  Run #{} now", i + 1), format!("Queue immediate background run in {}", j.folder), &format!("sched_run:{}", j.id), false));
                    }
                }
                "Settings · Scheduled Tasks (Cron, Retries & Delivery)"
            }
            "mcp" => {
                let cfg = mcp::McpConfig::load();
                for (name, server) in &cfg.servers {
                    let state = self.mcp.iter().find(|m| &m.name == name).map(|m| match &m.state {
                        Ok(tools) => format!("connected, {} tool{}", tools.len(), if tools.len() == 1 { "" } else { "s" }),
                        Err(why) => why.clone(),
                    });
                    let off = self.settings.mcp_is_off(name, server.disabled);
                    items.push(row(name, format!("{}  ·  {}", if off { "off" } else { "on" }, state.unwrap_or_else(|| "not connected yet".to_string())), &format!("page:mcpx:{name}"), !off));
                }
                items.push(row("Add one of your own", "a program to start or an address, with a name you choose".to_string(), "ask:mcpadd", false));
                for e in mcp::CATALOG.iter().filter(|e| !cfg.servers.contains_key(e.name)) {
                    items.push(row(&format!("Add {}", e.name), format!("{}{}", crate::tools::clip(e.about, 80), if e.needs.is_empty() { String::new() } else { format!("  ·  needs {}", e.needs.split(':').next().unwrap_or("")) }), &format!("mcpadd:{}", e.name), false));
                }
                "Settings · MCP servers (on and off are for this session; the list is shared)"
            }
            "limits" => {
                for l in crate::settings::LIMITS {
                    let now = self.settings.limit(l.key);
                    items.push(row(l.name, format!("{now}{}  ·  {}", if now == l.default { " (the default)" } else { "" }, l.about), &format!("limit:{}", l.key), false));
                }
                items.push(row("Task budget", self.state.budget_usd.map(|b| format!("${b:.2} per task")).unwrap_or_else(|| "no limit".to_string()), "run:budget", false));
                "Settings · Limits (choose one to change it)"
            }
            "remote" => {
                let on = self.settings.remote_enabled;
                let locked = crate::lock::load().is_some();
                items.push(row("Remote control", format!("{}  ·  watch and control sessions here from your LessStrict dashboard", onoff(on)), if on { "remote:off" } else { "remote:on" }, on));
                items.push(row("Passphrase lock", if locked { "on  ·  the dashboard needs your passphrase; choose to change it".to_string() } else { "off  ·  choose to set one, so the account alone is not enough".to_string() }, "remote:lock", locked));
                if locked {
                    items.push(row("Remove the lock", String::new(), "remote:unlock", false));
                }
                "Settings · Remote control"
            }
            "subscriptions" => {
                let subs = crate::subscriptions::cached();
                items.push(row("Scan installed CLIs now", "Detect Claude Code, Antigravity, Kimi, Codex, Gemini, Z.AI, Copilot & OpenCode".to_string(), "sub_scan:", false));
                if subs.is_empty() {
                    items.push(row("No subscriptions scanned yet", "Choose Scan installed CLIs now above, or run /subscriptions".to_string(), "noop:", false));
                } else {
                    for s in &subs {
                        let status = if s.enabled && s.installed {
                            format!("connected · {} model{}", s.models.len(), if s.models.len() == 1 { "" } else { "s" })
                        } else if s.installed {
                            format!("installed ({}) · press Enter to enable", s.status)
                        } else {
                            "not detected on this computer".to_string()
                        };
                        let action = if s.installed { format!("sub_toggle:{}", s.id) } else { "noop:".to_string() };
                        items.push(row(&s.name, status, &action, s.enabled && s.installed));
                    }
                }
                "Settings · Subscriptions"
            }
            "custom" => {
                let cmds = crate::custom::commands(&self.cwd);
                let ags = crate::custom::agents(&self.cwd);
                items.push(row("Custom commands", format!("{} found (.lscode, .claude, .opencode)", cmds.len()), "run:commands", false));
                items.push(row("Custom agents", format!("{} found (specialized subagents)", ags.len()), "run:agents", false));
                "Settings · Commands & agents"
            }
            _ => {
                let s = &self.settings;
                let proxy = match (s.proxy.as_deref().filter(|p| !p.trim().is_empty()), s.proxy_mode) {
                    (None, _) | (_, ProxyMode::Off) => "off".to_string(),
                    (Some(p), ProxyMode::Always) => format!("always  ·  {}", mask_proxy(p)),
                    (Some(p), ProxyMode::WhenNeeded) => format!("when needed  ·  {}", mask_proxy(p)),
                };
                let found_skills = crate::skills::discover_all(&self.cwd);
                let (all_skills, skills_on) = (found_skills.len(), found_skills.iter().filter(|k| crate::skills::is_on(k, s)).count());
                let servers = mcp::McpConfig::load();
                let active = servers.servers.iter().filter(|(name, x)| !s.mcp_is_off(name, x.disabled)).count();
                let subs_on = crate::subscriptions::cached().iter().filter(|x| x.enabled && x.installed).count();
                let local_on = crate::local::load_config().enabled.len();
                let differs = s.differs_from_default();

                // Group 1: Models & AI (indices 0, 1, 2 remain Model, Thinking effort, Temperature)
                items.push(sec("Models & AI", "Model", self.state.model.clone(), "run:model", false));
                items.push(row("Thinking effort", self.state.effort.clone().unwrap_or_else(|| "the model's default".to_string()), "run:effort", false));
                items.push(row("Temperature", s.temperature().map(|t| t.to_string()).unwrap_or_else(|| "the model's default".to_string()), "run:temperature", false));
                items.push(row("Judge model", s.model_judge.clone().filter(|id| self.models.iter().any(|m| &m.id == id)).unwrap_or_else(|| "default".to_string()), "run:judge", false));
                items.push(row("Judge effort", s.effort_judge.clone().unwrap_or_else(|| "the model's default".to_string()), "run:judge-effort", false));
                items.push(row("Subagent model", s.model_subagent.clone().filter(|id| self.models.iter().any(|m| &m.id == id)).unwrap_or_else(|| "default (fast model for research, your model for workers)".to_string()), "run:subagent", false));
                items.push(row("Subagent effort", s.effort_subagent.clone().unwrap_or_else(|| "the model's default".to_string()), "run:subagent-effort", false));
                items.push(row("Auto routing", format!("{}  ·  a faster model takes the simple tasks", onoff(s.auto_route)), "toggle:route", s.auto_route));

                // Group 2: Connections & tools
                let mkt_plugins = crate::marketplace::load_state().plugins.len();
                items.push(sec("Connections & tools", "Subscriptions", format!("{subs_on} connected  ·  Claude Code, Antigravity, Kimi, Codex, Gemini, Z.AI, Copilot, OpenCode"), "page:subscriptions", subs_on > 0));
                items.push(row("Your own models", format!("{} connected  ·  OpenAI, Anthropic, Google and others, with your own API key", crate::providers::load().providers.len()), "page:providers", false));
                items.push(row("Local models", format!("{local_on} enabled  ·  LM Studio, Ollama & GGUF models on your device"), "page:local", false));
                items.push(row("Marketplace", format!("{mkt_plugins} plugins, {active} MCPs, {skills_on} skills on  ·  MCP Registry, skills.sh & Open Plugins"), "page:marketplace", mkt_plugins > 0));
                let rt_plugins = crate::plugins::discover_all(&self.cwd);
                let rt_active = rt_plugins.iter().filter(|p| p.active).count();
                let rt_untrusted = rt_plugins.iter().filter(|p| p.origin == "project" && !p.trusted).count();
                let plug_hint = if rt_untrusted > 0 {
                    format!("{rt_active} active, {rt_untrusted} untrusted  ·  hooks, tools & slash commands")
                } else {
                    format!("{rt_active} active  ·  hooks, custom tools & slash commands")
                };
                items.push(row("Plugins", plug_hint, "page:plugins", rt_active > 0));
                let prop_cnt = crate::skills::list_proposals(false).len();
                let skill_extra = if prop_cnt > 0 { format!(" · {prop_cnt} proposal{}", if prop_cnt == 1 { "" } else { "s" }) } else { String::new() };
                items.push(row("Skills", format!("{skills_on} on, {} off{skill_extra}", all_skills.saturating_sub(skills_on)), "page:skills", prop_cnt > 0));
                items.push(row("MCP servers", format!("{active} on  ·  extra tools such as library docs, a browser, GitHub"), "page:mcp", false));
                items.push(row("Proxy", format!("{proxy}  ·  open sessions keep their own choice"), "page:proxy", false));
                items.push(row("Remote control", format!("{}{}  ·  shared by every session", onoff(s.remote_enabled), if crate::lock::load().is_some() { "  ·  locked with a passphrase" } else { "" }), "page:remote", s.remote_enabled));

                // Group 3: Safety & browser
                let rset = crate::rules::RuleSet::load(&self.cwd);
                let rule_cnt = rset.user_rules().len() + rset.project_rules().len();
                items.push(sec("Safety & browser", "Permission mode", self.state.mode.label().to_string(), "run:mode", false));
                items.push(row("Permission rules", format!("{rule_cnt} rule{}  ·  declarative allow/ask/deny globs (/rules)", if rule_cnt == 1 { "" } else { "s" }), "run:rules", rule_cnt > 0));
                items.push(row("Task budget", self.state.budget_usd.map(|b| format!("${b:.2} per task")).unwrap_or_else(|| "no limit".to_string()), "run:budget", false));
                items.push(row("Limits", format!("judge {} steps, {} questions  ·  goal {} rounds  ·  research {} steps  ·  make room at {}%", s.limit("judge"), s.limit("questions"), s.limit("rounds"), s.limit("research"), s.limit("compact")), "page:limits", false));
                items.push(row("Guard", format!("{}  ·  in ask and auto-edit, asks before anything that can do real damage (deleting outside the project, dropping data, rewriting git history). Full access asks nothing", onoff(!s.guard_off)), "toggle:guard", !s.guard_off));
                items.push(row("Secret firewall", format!("{}  ·  hides keys and passwords from the AI", onoff(s.secrets_hidden)), "toggle:secrets", s.secrets_hidden));
                items.push(row("Browser", format!("{}  ·  where the AI does browser work", if s.browser_own { "LS Code's own window" } else { "your own Chrome" }), "toggle:browser", false));
                items.push(row("Browser pointer", format!("{}  ·  shows where the AI clicks and scrolls, {POINTER_WHERE}", onoff(!s.browser_pointer_off)), "toggle:pointer", !s.browser_pointer_off));
                items.push(row("Browser windows", format!("{}  ·  a window for each AI, to watch several side by side", if s.browser_windows { "one for each AI" } else { "one, shared" }), "toggle:windows", s.browser_windows));
                items.push(row("Sensitive browser steps", format!("{}  ·  passwords, one-time codes, card details, buttons that pay or close an account, files from outside the project given to a site. Full access asks nothing", if s.browser_sensitive_off { "run without asking" } else { "held for your yes" }), "toggle:sensitive", !s.browser_sensitive_off));

                // Group 4: Workspace & automation
                let sched_cnt = crate::schedule::load().len();
                let wf_cnt = crate::workflows::load().iter().filter(|w| w.enabled).count();
                items.push(sec("Workspace & automation", "Scheduled tasks", format!("{sched_cnt} task{}  ·  cron, retries, delivery & chaining", if sched_cnt == 1 { "" } else { "s" }), "page:schedules", sched_cnt > 0));
                items.push(row("Workflows", format!("{wf_cnt} enabled  ·  HMAC webhook & cron-triggered automations"), "page:workflows", wf_cnt > 0));
                items.push(row("Crews", "robots that keep working and hand work to each other".to_string(), "run:crew", false));
                items.push(row("Hooks", "your own commands after edits and tasks".to_string(), "run:hooks", false));
                items.push(row("Memory", "what LS Code remembers between sessions".to_string(), "run:memory", false));
                items.push(row("Commands & agents", "your own slash commands and specialized subagents".to_string(), "page:custom", false));
                items.push(row("Servers", format!("{} saved  ·  the AI can work on them by nickname", Vault::load().servers.len()), "page:servers", false));
                items.push(row("Databases", format!("{} saved  ·  the AI can query them by nickname", crate::dbs::Vault::load().dbs.len()), "page:dbs", false));
                let ch_cfg = crate::channels::Config::load();
                let ch_pending = crate::channels::pending_pairs().len();
                let ch_connected = [
                    ch_cfg.whatsapp.as_ref().is_some_and(|w| w.enabled),
                    ch_cfg.telegram.as_ref().is_some_and(|t| t.enabled),
                    ch_cfg.discord.as_ref().is_some_and(|d| d.enabled),
                    ch_cfg.slack.as_ref().is_some_and(|s| s.enabled),
                    ch_cfg.matrix.as_ref().is_some_and(|m| m.enabled),
                    ch_cfg.mattermost.as_ref().is_some_and(|m| m.enabled),
                    ch_cfg.signal.as_ref().is_some_and(|s| s.enabled),
                ]
                .into_iter()
                .filter(|b| *b)
                .count();
                let ch_hint = format!(
                    "{ch_connected} connected, {} webhooks{}  ·  WhatsApp, Telegram, Discord, Slack, Matrix, Mattermost & Signal",
                    ch_cfg.notify.len(),
                    if ch_pending > 0 { format!("  ·  {ch_pending} pending approval") } else { String::new() }
                );
                items.push(row("Channels", ch_hint, "page:channels", ch_connected > 0 || ch_pending > 0));
                items.push(row("Sounds", format!("{}  ·  when the AI asks, needs a yes, or finishes", onoff(!s.sounds_off)), "toggle:sounds", !s.sounds_off));
                let colours = match s.tui_theme.as_deref().and_then(theme::Mode::parse) {
                    Some(m) => m.label().to_string(),
                    None => format!("auto ({})", theme::mode().label()),
                };
                items.push(row("Colours", format!("{colours}  ·  match your terminal's background: auto, light or dark"), "toggle:theme", false));
                items.push(row("Short replies", format!("{}  ·  keep final replies as short and easy to scan as possible", onoff(s.short_replies)), "toggle:short", s.short_replies));
                items.push(row("Make room by itself", format!("{}  ·  at {}% of the model's limit: clears old output, then summarizes if needed", onoff(!s.compact_off), s.limit("compact")), "toggle:compact", !s.compact_off));
                items.push(row("Verify edits automatically", format!("{}  ·  runs LSP & project build/test checks before accepting code edits as done", onoff(!s.verify_on_finish_off)), "toggle:verify", !s.verify_on_finish_off));
                if !crate::store::packaged() {
                    items.push(row("Update automatically", format!("{}  ·  a newer LS Code is fetched when you start it, and used from the next start", onoff(!s.auto_update_off)), "toggle:autoupdate", !s.auto_update_off));
                }
                if differs {
                    items.push(row("Use these for new sessions", "new sessions will start with all of this session's settings; sessions already open are not changed".to_string(), "defaults:save", false));
                    items.push(row("Back to the usual settings", "put this session back to what new sessions start with".to_string(), "defaults:load", false));
                } else {
                    items.push(row("New sessions", "start with these same settings".to_string(), "noop:", false));
                }
                "Settings · for this session, and where new sessions start"
            }
        };
        if page != "main" {
            items.push(row("← Back", String::new(), &format!("page:{back}"), false));
        }
        let selected = items.iter().position(|i| i.value == select).unwrap_or(0);
        self.settings_page = page.to_string();
        self.overlay = Some(Overlay::Picker { title: title.to_string(), kind: PickKind::Settings, items, selected, filter: String::new() });
    }

    /// A row of the settings screen was chosen.
    fn settings_action(&mut self, value: String) {
        let page = self.settings_page.clone();
        let (what, arg) = value.split_once(':').unwrap_or((value.as_str(), ""));
        // A row can carry a whole command: "do" runs it and leaves what it opened (a form) on screen,
        // "close" runs it and closes the list so its answer can be read, "stay" runs it and shows this
        // page again, "up" runs it and goes back one page (the thing was removed).
        if matches!(what, "do" | "close" | "stay" | "up") {
            let (cmd, rest) = arg.split_once(' ').unwrap_or((arg, ""));
            if what != "do" {
                self.overlay = None;
            }
            match cmd {
                "provider" => self.run_provider(rest),
                "server" => self.run_server(rest),
                "db" => self.run_db(rest),
                "mcp" => self.run_mcp(rest),
                "channel" => self.run_channel(rest),
                "marketplace" => self.run_marketplace(rest),
                _ => {}
            }
            return match what {
                "stay" => self.open_settings(&page, &value),
                "up" => self.open_settings(
                    match cmd {
                        "server" => "servers",
                        "db" => "dbs",
                        "provider" => "providers",
                        "channel" => "channels",
                        "marketplace" => "marketplace",
                        _ => "mcp",
                    },
                    "",
                ),
                _ => {}
            };
        }
        if what == "ask" {
            let (title, hint, kind) = match arg {
                "mcpadd" => ("Add an MCP server", "A name, a space, then the program to start or its address. For example: files npx -y @modelcontextprotocol/server-filesystem .   or   docs https://example.com/mcp", PromptKind::McpAdd),
                "telegram" => ("Connect Telegram", "In Telegram, open @BotFather, send /newbot and follow it. Paste the token it gives you here. It stays on this computer.", PromptKind::Telegram),
                "mktsource" => ("Add a plugin marketplace source", "Enter a GitHub repository (owner/repo) or a direct https://.../marketplace.json URL.", PromptKind::MktSource),
                _ => ("Add a notification", "A name, a space, then the webhook address. For example: team https://hooks.slack.com/services/...", PromptKind::Notify),
            };
            self.overlay = Some(Overlay::Prompt { title: title.to_string(), hint: hint.to_string(), value: String::new(), kind });
            return;
        }
        if what == "limit" {
            let Some(l) = crate::settings::LIMITS.iter().find(|l| l.key == arg) else { return };
            self.overlay = Some(Overlay::Prompt {
                title: l.name.to_string(),
                hint: format!("How many {}. A whole number from {} to {}. Leave blank for the default, {}. It applies from the next goal or question on.", l.about, l.min, l.max, l.default),
                value: self.settings.limit(l.key).to_string(),
                kind: PromptKind::Limit(l.key.to_string()),
            });
            return;
        }
        match (what, arg) {
            ("noop", _) => return self.open_settings(&page, &value),
            ("mkt_source", name) => {
                let on = !crate::marketplace::load_state()
                    .sources
                    .iter()
                    .any(|s| s.name == name && s.enabled);
                match crate::marketplace::toggle_source(name, on) {
                    Ok(msg) => self.flash(&msg),
                    Err(e) => self.push(Kind::Error(e)),
                }
                return self.open_settings("marketplace", &value);
            }
            ("sub_scan", _) => {
                self.overlay = None;
                self.run_subscriptions("scan");
                return;
            }
            ("sub_toggle", id) => {
                let on = !crate::subscriptions::cached().iter().any(|s| s.id == id && s.enabled);
                match crate::subscriptions::set_enabled(id, on) {
                    Ok(msg) => {
                        self.flash(&msg);
                        self.handle.send(Command::ReloadProviders);
                    }
                    Err(e) => self.push(Kind::Error(e)),
                }
                return self.open_settings("subscriptions", &value);
            }
            ("local_scan", _) => {
                if !self.local_allowed {
                    self.push(Kind::Notice("Local models are switched off at LessStrict.".to_string()));
                    return;
                }
                self.overlay = None;
                self.run_local("scan");
                return;
            }
            ("local_unload_all", _) => {
                self.overlay = None;
                if self.busy {
                    self.flash("Wait for the current task to finish before unloading local models");
                } else {
                    self.handle.send(Command::UnloadLocal);
                }
                return;
            }
            ("local_idle_cycle", _) => {
                let cur = crate::local::idle_unload_mins();
                let next = match cur {
                    5 => 10,
                    10 => 30,
                    30 => 0,
                    0 => -1,
                    _ => 5,
                };
                match crate::local::set_idle_unload_mins(next) {
                    Ok(msg) => self.flash(&msg),
                    Err(e) => self.push(Kind::Error(e)),
                }
                return self.open_settings("local", &value);
            }
            ("local_switch_unload", _) => {
                let next = !crate::local::unload_on_switch_enabled();
                match crate::local::set_unload_on_switch(next) {
                    Ok(msg) => self.flash(&msg),
                    Err(e) => self.push(Kind::Error(e)),
                }
                return self.open_settings("local", &value);
            }
            ("local_toggle", id) => {
                if !self.local_allowed {
                    self.push(Kind::Notice("Local models are switched off at LessStrict.".to_string()));
                    return;
                }
                let cfg = crate::local::load_config();
                let on = !cfg.enabled.iter().any(|e| e == id);
                match crate::local::set_enabled(id, on) {
                    Ok(_) => self.handle.send(Command::ReloadProviders),
                    Err(e) => self.push(Kind::Error(e)),
                }
                return self.open_settings("local", &value);
            }
            ("page", p) => return self.open_settings(p, ""),
            ("run", cmd) => return self.run_slash(cmd, ""),
            ("toggle", "secrets") => {
                self.settings.secrets_hidden = !self.settings.secrets_hidden;
                self.save_settings();
            }
            ("toggle", "route") => {
                self.settings.auto_route = !self.settings.auto_route;
                self.save_settings();
            }
            ("toggle", "short") => {
                self.settings.short_replies = !self.settings.short_replies;
                self.save_settings();
            }
            ("toggle", "browser") => {
                let next = if self.settings.browser_own { "mine" } else { "own" };
                self.overlay = None;
                return self.run_browser(next);
            }
            ("toggle", "pointer") => {
                self.settings.browser_pointer_off = !self.settings.browser_pointer_off;
                self.save_settings();
            }
            ("toggle", "windows") => {
                self.settings.browser_windows = !self.settings.browser_windows;
                self.save_settings();
            }
            ("toggle", "guard") => {
                self.settings.guard_off = !self.settings.guard_off;
                self.save_settings();
                if self.settings.guard_off {
                    self.push(Kind::Notice("The guard is off in this session: a step that cannot be undone is asked about like any other, and \"always\" covers it. New sessions start with it on. (With full access nothing is asked either way.)".to_string()));
                }
            }
            ("toggle", "sensitive") => {
                self.settings.browser_sensitive_off = !self.settings.browser_sensitive_off;
                self.save_settings();
                self.push(Kind::Notice(if self.settings.browser_sensitive_off {
                    "Sensitive browser steps now run without asking: the AI signs in, solves CAPTCHAs and checks out by itself.".to_string()
                } else {
                    "Sensitive browser steps are held for your yes again: passwords, one-time codes, card details, buttons that pay, order or close an account, and files from outside the project or with secrets in them given to a site. With full access they are not held.".to_string()
                }));
            }
            ("toggle", "autoupdate") => {
                self.settings.auto_update_off = !self.settings.auto_update_off;
                self.save_settings();
            }
            ("toggle", "sounds") => {
                self.settings.sounds_off = !self.settings.sounds_off;
                self.save_settings();
                if !self.settings.sounds_off {
                    self.cue(crate::sound::Cue::Done);
                }
            }
            ("toggle", "compact") => {
                self.settings.compact_off = !self.settings.compact_off;
                self.save_settings();
            }
            ("toggle", "verify") => {
                self.settings.verify_on_finish_off = !self.settings.verify_on_finish_off;
                self.save_settings();
            }
            ("toggle", "theme") => {
                let next = match self.settings.tui_theme.as_deref().and_then(theme::Mode::parse) {
                    None => "light",
                    Some(theme::Mode::Light) => "dark",
                    Some(theme::Mode::Dark) => "auto",
                };
                self.run_theme(next);
            }
            ("proxy", "set") => {
                self.overlay = Some(Overlay::Prompt {
                    title: "Proxy address".to_string(),
                    hint: "host:port, host:port:user:password, or a full address such as socks5://user:password@host:1080. It only applies inside LS Code; your computer's own settings are not changed.".to_string(),
                    value: String::new(),
                    kind: PromptKind::Proxy,
                });
                return;
            }
            ("proxy", mode) => self.run_proxy(mode),
            ("skill", name) => {
                if let Some(skill) = crate::skills::discover_all(&self.cwd).into_iter().find(|k| k.name == name) {
                    crate::skills::toggle(&skill, &mut self.settings);
                }
                self.save_settings();
                self.handle.send(Command::ReloadSkills);
            }
            ("skill_audit", _) => {
                let rep = crate::skills::audit_skills(&self.cwd);
                self.overlay = None;
                self.push(Kind::Notice(rep.format_report()));
                return;
            }
            ("skill_prune", _) => {
                match crate::skills::prune_orphan_stats(&self.cwd) {
                    Ok(n) => self.flash(format!("Pruned {n} orphaned skill telemetry entries")),
                    Err(e) => self.flash(e),
                }
            }
            ("skill_prop_ok", id) => {
                match crate::skills::approve_proposal(&self.cwd, id) {
                    Ok(msg) => {
                        self.handle.send(Command::ReloadSkills);
                        self.flash(msg);
                    }
                    Err(e) => self.flash(e),
                }
            }
            ("plug_toggle", id) => {
                let cur = crate::plugins::discover_all(&self.cwd).into_iter().find(|p| p.manifest.id == id);
                if let Some(p) = cur {
                    let _ = crate::plugins::set_enabled(id, !p.enabled);
                    self.handle.send(Command::ReloadPlugins);
                    self.refresh_plugin_badge();
                }
            }
            ("plug_trust", id) => {
                match crate::plugins::trust_project_plugin(&self.cwd, id, true) {
                    Ok(msg) => {
                        self.handle.send(Command::ReloadPlugins);
                        self.refresh_plugin_badge();
                        self.flash(msg);
                    }
                    Err(e) => self.flash(e),
                }
            }
            ("plug_test", id) => {
                self.overlay = None;
                match crate::plugins::test_plugin(&self.cwd, id) {
                    Ok(rep) => self.push(Kind::Notice(serde_json::to_string_pretty(&rep).unwrap_or_default())),
                    Err(e) => self.push(Kind::Error(e)),
                }
                return;
            }
            ("wf_toggle", id) => {
                let cur = crate::workflows::load().into_iter().find(|w| w.id == id || w.slug == id);
                if let Some(w) = cur {
                    let _ = crate::workflows::set_enabled(&w.id, !w.enabled);
                }
            }
            ("wf_dry", slug) => {
                self.overlay = None;
                let out = crate::workflows::trigger_manual(slug, "manual", &serde_json::json!({}), true, None);
                self.push(Kind::Notice(format!("{}\nPreview: {}", out.message, out.prompt_preview)));
                return;
            }
            ("sched_toggle", id) => {
                let cur = crate::schedule::load().into_iter().find(|j| j.id == id);
                if let Some(j) = cur {
                    let _ = crate::schedule::set_enabled(&j.id, !j.enabled);
                }
            }
            ("sched_run", id) => {
                match crate::schedule::run_now_by_id(id) {
                    Ok(j) => self.flash(format!("Queued immediate run for {}", j.id)),
                    Err(e) => self.flash(e),
                }
            }
            ("mcp", name) => {
                let saved_off = mcp::McpConfig::load().servers.get(name).map(|s| s.disabled).unwrap_or(false);
                let off = self.settings.mcp_is_off(name, saved_off);
                self.run_mcp(&format!("{} {name}", if off { "on" } else { "off" }));
            }
            ("defaults", "save") => {
                match self.settings.save_as_default() {
                    Ok(()) => {
                        let mut note = "New sessions will now start with this session's settings. Sessions that are already open keep their own.".to_string();
                        if self.settings.permission_mode == PermissionMode::Full {
                            note.push_str(" That includes full access: new sessions will change files and run commands without asking.");
                        }
                        self.push(Kind::Notice(note));
                    }
                    Err(e) => self.push(Kind::Error(format!("Could not save the settings: {e}"))),
                }
            }
            ("defaults", "load") => {
                let usual = Settings::load().session_part();
                // How much may happen without asking, and whether secrets may be read, are only ever changed by hand.
                let (mode, hidden) = (self.settings.permission_mode, self.settings.secrets_hidden);
                self.settings.adopt_session(&usual);
                (self.settings.permission_mode, self.settings.secrets_hidden) = (mode, hidden);
                if let Some(m) = usual.model_main.clone().filter(|id| self.models.iter().any(|x| &x.id == id)) {
                    self.handle.send(Command::SetModel(m));
                }
                self.handle.send(Command::SetEffort(usual.effort.clone()));
                self.handle.send(Command::SetBudget(usual.task_budget_usd));
                self.save_settings();
                self.push(Kind::Notice("This session is back to the usual settings. The permission mode and the secret firewall were left as they are.".to_string()));
            }
            ("mcpadd", name) => {
                let needs_key = mcp::CATALOG.iter().find(|e| e.name == name).map(|e| e.header.is_some() || e.target.iter().any(|t| t.contains("{key}"))).unwrap_or(false);
                if needs_key {
                    self.overlay = Some(Overlay::Prompt {
                        title: format!("Add {name}"),
                        hint: format!("Paste the token or key for {name}. It is saved in ~/.lscode/mcp.json on this computer."),
                        value: String::new(),
                        kind: PromptKind::McpKey(name.to_string()),
                    });
                    return;
                }
                self.run_mcp(&format!("install {name}"));
            }
            ("remote", "lock") => {
                self.overlay = Some(Overlay::Prompt {
                    title: "Passphrase for remote control".to_string(),
                    hint: "At least 8 characters; a few random words work well. The dashboard will ask for it, and nothing can be read or done here without it. It cannot be recovered, only replaced.".to_string(),
                    value: String::new(),
                    kind: PromptKind::RemoteLock,
                });
                return;
            }
            ("remote", verb) => self.run_slash("remote", verb),
            _ => return,
        }
        // The list comes back with the new state, on the row that was just changed.
        self.open_settings(&page, &value);
    }

    fn choose(&mut self, kind: PickKind, value: String) {
        match kind {
            PickKind::Goal => match value.as_str() {
                "pause" => self.run_slash("goal", "pause"),
                "resume" => self.resume_goal(),
                "new" => self.run_slash("goal", "new"),
                "drop" => self.run_slash("goal", "drop"),
                _ => {}
            },
            PickKind::Repeat => match value.as_str() {
                "stop" => self.run_slash("repeat", "off"),
                "edit" => self.open_repeat_form(),
                _ => {}
            },
            PickKind::Palette => {
                if let Some(cmd) = value.strip_prefix("slash:") {
                    self.run_slash(cmd, "");
                } else if let Some(prefill) = value.strip_prefix("prefill:") {
                    self.input = prefill.to_string();
                    self.cursor = self.input.len();
                } else if value == "mention" {
                    self.open_mention_picker("");
                } else if value == "jump" {
                    self.open_jump_picker();
                }
            }
            PickKind::Jump => {
                if let Ok(idx) = value.parse::<usize>() {
                    let (total, height) = self.view;
                    if let Some(&line) = self.marks.get(idx) {
                        self.scroll = total.saturating_sub(height).saturating_sub(line);
                    }
                }
            }
            PickKind::Daemon => {
                if value == "restart_force" {
                    self.run_slash("daemon", "restart --force");
                } else if value == "restart" {
                    self.run_slash("daemon", "restart");
                } else if value == "stop_service" {
                    self.run_slash("daemon", "stop");
                } else if value == "refresh" {
                    self.run_slash("daemon", "");
                } else if let Some(id) = value.strip_prefix("stop:") {
                    let id = id.to_string();
                    let tx = self.async_tx.clone();
                    let notes = self.notes.clone();
                    self.flash(format!("Stopping {id}…"));
                    tokio::spawn(async move {
                        match crate::daemon::stop_session(&id, true).await {
                            Ok(msg) => {
                                let _ = notes.send(Kind::Notice(msg));
                                let status = crate::daemon::inspect().await;
                                let _ = tx.send(AsyncUpdate::DaemonPicker(status));
                            }
                            Err(e) => {
                                let _ = notes.send(Kind::Error(format!("Could not stop {id}: {e}")));
                            }
                        }
                    });
                }
            }
            PickKind::Mention => {
                // Omit trailing space on prefix tokens like `symbol:` so `@symbol:Name` stays one token.
                let token = if value.ends_with(':') { format!("@{value}") } else { format!("@{value} ") };
                if let Some((start, end)) = self.active_at_mention_span() {
                    self.input.replace_range(start..end, &token);
                    self.cursor = start + token.len();
                } else {
                    if !self.input[..self.cursor].is_empty() && !self.input[..self.cursor].ends_with(char::is_whitespace) {
                        self.insert(" ");
                    }
                    self.insert(&token);
                }
            }
            PickKind::Settings => self.settings_action(value),
            PickKind::Answer => {
                if value == OWN_ANSWER {
                    return self.flash("Type your answer below and press enter");
                }
                if let Some((id, _)) = self.question.take() {
                    self.waiting = None;
                    self.push(Kind::User(value.clone()));
                    self.handle.send(Command::Answer { id, text: value });
                }
            }
            PickKind::Model => {
                let Some(m) = self.models.iter().find(|m| m.id == value || m.name.eq_ignore_ascii_case(&value)) else {
                    return self.push(Kind::Error(format!("There is no model called {value}. Use /model to pick from the list.")));
                };
                let id = m.id.clone();
                self.settings.model_main = Some(id.clone());
                self.state.model = id.clone();
                self.save_settings();
                self.handle.send(Command::SetModel(id.clone()));
                self.flash(format!("Model: {id}"));
            }
            PickKind::Judge => {
                if matches!(value.trim().to_lowercase().as_str(), "default" | "off" | "none") {
                    self.settings.model_judge = None;
                    self.save_settings();
                    return self.push(Kind::Notice("The judge is back to the default model. It applies from the next check on.".to_string()));
                }
                let Some(m) = self.models.iter().find(|m| m.id == value || m.name.eq_ignore_ascii_case(&value)) else {
                    return self.push(Kind::Error(format!("There is no model called {value}. Use /judge to pick from the list.")));
                };
                if !m.capabilities.tools {
                    return self.push(Kind::Error(format!("{} cannot use tools, and a judge has to read files and run checks. Pick another with /judge.", m.id)));
                }
                let id = m.id.clone();
                if self.settings.effort_judge.as_ref().is_some_and(|e| !m.effort_levels.iter().any(|l| &l.id == e)) {
                    self.settings.effort_judge = None;
                }
                self.settings.model_judge = Some(id.clone());
                self.save_settings();
                self.push(Kind::Notice(format!("Goals are now judged by {id}, and only by it. It applies from the next check on. /judge default hands the choice back to LS Code.")));
            }
            PickKind::Subagent => {
                if matches!(value.trim().to_lowercase().as_str(), "default" | "off" | "none") {
                    self.settings.model_subagent = None;
                    self.save_settings();
                    return self.push(Kind::Notice("Subagents are back to the default: the fast model for research, the model you are working with for coding workers.".to_string()));
                }
                let Some(m) = self.models.iter().find(|m| m.id == value || m.name.eq_ignore_ascii_case(&value)) else {
                    return self.push(Kind::Error(format!("There is no model called {value}. Use /subagent to pick from the list.")));
                };
                if !m.capabilities.tools {
                    return self.push(Kind::Error(format!("{} cannot use tools, and a subagent has to read files and search. Pick another with /subagent.", m.id)));
                }
                let id = m.id.clone();
                // An effort level the new model does not have would only be left out of every request.
                let keeps_effort = self.settings.effort_subagent.as_ref().is_none_or(|e| m.effort_levels.iter().any(|l| &l.id == e));
                if !keeps_effort {
                    self.settings.effort_subagent = None;
                }
                self.settings.model_subagent = Some(id.clone());
                self.save_settings();
                self.push(Kind::Notice(format!("Subagents now run on {id}: the research subagents and the coding workers the AI starts. It applies from the next one on.{} /subagent default hands the choice back to LS Code.", if keeps_effort { "" } else { " Their effort is back to the model's default, because this model does not have the level that was set." })));
            }
            PickKind::SubagentEffort | PickKind::JudgeEffort => {
                let judge = kind == PickKind::JudgeEffort;
                let v = if value.is_empty() || matches!(value.as_str(), "default" | "off" | "none") { None } else { Some(value) };
                if let Some(level) = &v {
                    if !self.role_levels(judge).iter().any(|(id, _)| id == level) {
                        let known: Vec<String> = self.role_levels(judge).into_iter().map(|(id, _)| id).collect();
                        return self.push(Kind::Error(if known.is_empty() { "None of your models has effort levels to choose from.".to_string() } else { format!("There is no effort level called {level}. Choose one of: {}.", known.join(", ")) }));
                    }
                }
                if judge {
                    self.settings.effort_judge = v.clone();
                } else {
                    self.settings.effort_subagent = v.clone();
                }
                self.save_settings();
                let who = if judge { "The judge" } else { "Subagents" };
                self.push(Kind::Notice(match v {
                    Some(level) => format!("{who} now think{} at effort {level}, on models that have that level. It applies from the next {} on.", if judge { "s" } else { "" }, if judge { "check" } else { "one" }),
                    None => format!("{who} {} back to the model's own default effort.", if judge { "is" } else { "are" }),
                }));
            }
            PickKind::Effort => {
                let v = if value.is_empty() { None } else { Some(value) };
                self.settings.effort = v.clone();
                self.state.effort = v.clone();
                self.save_settings();
                self.handle.send(Command::SetEffort(v.clone()));
                self.flash(format!("Effort: {}", v.unwrap_or_else(|| "default".into())));
            }
            PickKind::Mode => {
                let Some(mode) = PermissionMode::ALL.iter().copied().find(|m| m.label() == value) else { return };
                self.set_mode(mode);
            }
            PickKind::Rewind => {
                if let Ok(id) = value.parse::<u64>() {
                    self.handle.send(Command::Rewind(id));
                }
            }
            PickKind::EditMessage => {
                if let Ok(idx) = value.parse::<usize>() {
                    self.start_edit(idx);
                }
            }
            PickKind::DeleteMessage => {
                if let Ok(idx) = value.parse::<usize>() {
                    if idx < self.user_turns.len() {
                        let remaining_after = self.user_turns.len().saturating_sub(idx + 1);
                        if remaining_after == 0 {
                            self.handle.send(Command::DeleteMessage { index: idx, and_after: false });
                        } else {
                            let count = self.user_turns.len() - idx;
                            let items = vec![
                                PickItem {
                                    label: "Delete this turn only".to_string(),
                                    hint: "Removes this message & its AI reply from context; keeps later turns".to_string(),
                                    value: format!("{idx}:single"),
                                    current: false,
                                    section: "",
                                },
                                PickItem {
                                    label: format!("Delete from here ({count} turns)"),
                                    hint: "Removes this message and everything after it from context".to_string(),
                                    value: format!("{idx}:all"),
                                    current: false,
                                    section: "",
                                },
                            ];
                            self.overlay = Some(Overlay::Picker {
                                title: format!("Delete message #{} from context", idx + 1),
                                kind: PickKind::DeleteScope,
                                items,
                                selected: 0,
                                filter: String::new(),
                            });
                        }
                    }
                }
            }
            PickKind::DeleteScope => {
                if let Some((idx_s, scope)) = value.split_once(':') {
                    if let Ok(idx) = idx_s.parse::<usize>() {
                        self.handle.send(Command::DeleteMessage { index: idx, and_after: scope == "all" });
                    }
                }
            }
            PickKind::Resume => {
                self.own_messages.clear();
                self.resume(value);
            }
        }
    }

    /// The effort levels the judge or the subagents can be set to: those of the model picked for the
    /// role, or of every model when the choice is left to LS Code (it may use more than one).
    fn role_levels(&self, judge: bool) -> Vec<(String, String)> {
        let picked = if judge { &self.settings.model_judge } else { &self.settings.model_subagent };
        let picked = picked.as_ref().filter(|id| self.models.iter().any(|m| &m.id == *id));
        let mut out: Vec<(String, String)> = Vec::new();
        for m in self.models.iter().filter(|m| picked.is_none_or(|id| &m.id == id)) {
            for l in &m.effort_levels {
                if !out.iter().any(|(id, _)| id == &l.id) {
                    out.push((l.id.clone(), if l.name.is_empty() { l.id.clone() } else { l.name.clone() }));
                }
            }
        }
        out
    }

    /// `/judge effort` and `/subagent effort`: a list of levels, or the level given.
    fn pick_role_effort(&mut self, kind: PickKind, arg: &str) {
        let judge = kind == PickKind::JudgeEffort;
        if !arg.is_empty() {
            return self.choose(kind, arg.to_lowercase());
        }
        let levels = self.role_levels(judge);
        let (who, model, current) = if judge { ("judge", &self.settings.model_judge, &self.settings.effort_judge) } else { ("subagent", &self.settings.model_subagent, &self.settings.effort_subagent) };
        if levels.is_empty() {
            return self.push(Kind::Notice(match model {
                Some(m) => format!("{m}, the {who} model, has no effort levels to choose from."),
                None => "None of your models has effort levels to choose from.".to_string(),
            }));
        }
        let mut items = vec![PickItem { label: "Default".to_string(), hint: "The model's own default".to_string(), value: String::new(), current: current.is_none(), section: "" }];
        items.extend(levels.iter().map(|(id, name)| PickItem { label: name.clone(), hint: id.clone(), value: id.clone(), current: current.as_deref() == Some(id.as_str()), section: "" }));
        let selected = items.iter().position(|i| i.current).unwrap_or(0);
        let title = match model {
            Some(m) => format!("{} effort (on {m})", if judge { "Judge" } else { "Subagent" }),
            None => format!("{} effort (used when the model has that level)", if judge { "Judge" } else { "Subagent" }),
        };
        self.overlay = Some(Overlay::Picker { title, kind, items, selected, filter: String::new() });
    }

    fn set_mode(&mut self, mode: PermissionMode) {
        self.settings.permission_mode = mode;
        // Shown at once, also while a task runs; the session takes it up at its next step.
        self.state.mode = mode;
        self.save_settings();
        self.handle.send(Command::SetMode(mode));
        self.flash(format!("Mode: {} ({})", mode.label(), mode.describe()));
    }

    fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        self.input.insert_str(self.cursor, &s);
        self.cursor += s.len();
        self.menu_selected = 0;
    }

    fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.dirty = true;
        // With text selected, ctrl+c means copy, as it does everywhere else. It does not stop the task.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') && self.selection.is_some() && !self.selected_text.trim().is_empty() {
            self.copy_wanted = true;
            self.finish_copy();
            self.selection = None;
            return;
        }
        // Typing puts the highlight away.
        self.selection = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if ctrl && key.code == KeyCode::Char('c') {
            if self.busy {
                self.handle.cancel();
            } else if self.overlay.is_some() {
                self.overlay = None;
            } else if self.editing.is_some() {
                self.cancel_edit();
            } else if !self.input.is_empty() {
                self.input.clear();
                self.cursor = 0;
            } else if self.last_ctrl_c.map(|t| t.elapsed() < Duration::from_secs(2)).unwrap_or(false) {
                self.quit = true;
            } else {
                self.last_ctrl_c = Some(Instant::now());
                self.flash("Press ctrl+c again to quit");
            }
            return;
        }

        if ctrl && key.code == KeyCode::Char('o') {
            self.show_thinking = !self.show_thinking;
            for item in self.items.iter_mut() {
                if matches!(item.kind, Kind::Thinking { .. }) {
                    item.cache = None;
                }
            }
            let any = self.items.iter().any(|i| matches!(i.kind, Kind::Thinking { .. }));
            self.flash(match (self.show_thinking, any) {
                (true, true) => "Showing the AI's thinking. ctrl+o hides it again",
                (true, false) => "The AI's thinking will be shown when there is some. ctrl+o hides it again",
                (false, _) => "Thinking is folded to one line. ctrl+o shows it",
            });
            return;
        }

        if ctrl && key.code == KeyCode::Char('t') && self.overlay.is_none() {
            self.expand_tools = !self.expand_tools;
            for item in self.items.iter_mut() {
                if matches!(item.kind, Kind::Tool(_)) {
                    item.cache = None;
                }
            }
            self.flash(if self.expand_tools {
                "Expanded full tool diffs & outputs (ctrl+t folds again)"
            } else {
                "Compact tool diffs & outputs (ctrl+t expands)"
            });
            return;
        }

        // alt+v (and ctrl+v, where the terminal passes it on) pastes a picture from the clipboard: it is
        // saved as a file and its path goes into the message, which attaches it when sent.
        if (alt || ctrl) && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')) && self.overlay.is_none() {
            let tx = self.paste_tx.clone();
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(clipboard::paste_image());
                });
            } else {
                self.on_pasted_image(clipboard::paste_image());
            }
            return;
        }

        if self.overlay.is_some() {
            return self.on_overlay_key(key);
        }

        let menu = self.menu();
        let menu_pick = menu.get(self.menu_selected.min(menu.len().saturating_sub(1))).map(|c| c.name.clone());
        let menu_len = menu.len();
        match key.code {
            KeyCode::Enter if shift || alt => self.insert("\n"),
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter => {
                // A trailing backslash continues on the next line, for terminals that cannot send shift+enter.
                if self.cursor == self.input.len() && self.input.ends_with('\\') {
                    self.input.pop();
                    self.cursor = self.input.len();
                    return self.insert("\n");
                }
                if let Some(name) = menu_pick {
                    self.input = format!("/{name}");
                }
                self.submit();
            }
            KeyCode::Tab => {
                if let Some(name) = menu_pick {
                    self.input = format!("/{name} ");
                    self.cursor = self.input.len();
                } else if menu_len == 0 && self.active_at_mention_span().is_some() {
                    let query = self.active_at_mention_span().map(|(s, e)| self.input[s + 1..e].to_string()).unwrap_or_default();
                    self.open_mention_picker(&query);
                }
            }
            KeyCode::BackTab => {
                let all = PermissionMode::ALL;
                let i = all.iter().position(|m| *m == self.state.mode).unwrap_or(0);
                self.set_mode(all[(i + 1) % all.len()]);
            }
            KeyCode::Esc => {
                // One esc closes one thing: an edit in progress goes first, as an open box would.
                if self.editing.is_some() {
                    self.last_esc = None;
                    self.cancel_edit();
                } else if self.busy {
                    // Esc is easy to hit by accident, so stopping takes two presses.
                    if self.last_esc.map(|t| t.elapsed() < Duration::from_secs(3)).unwrap_or(false) {
                        self.last_esc = None;
                        self.handle.cancel();
                    } else {
                        self.last_esc = Some(Instant::now());
                        let pausing = self.state.goal.as_ref().is_some_and(|g| matches!(g.phase, GoalPhase::Working | GoalPhase::Judging));
                        self.flash(if pausing { "Press esc again to pause the goal (or ctrl+c). /goal carries on later" } else { "Press esc again to stop the task (or ctrl+c)" });
                    }
                } else if !self.input.is_empty() {
                    self.input.clear();
                    self.cursor = 0;
                }
            }
            KeyCode::Up if menu_len > 0 => self.menu_selected = (self.menu_selected.min(menu_len - 1) + menu_len - 1) % menu_len,
            KeyCode::Down if menu_len > 0 => self.menu_selected = (self.menu_selected.min(menu_len - 1) + 1) % menu_len,
            // Jumping: to the message before or after, and straight to the top or the bottom.
            KeyCode::Up if alt || ctrl => self.jump_message(true),
            KeyCode::Down if alt || ctrl => self.jump_message(false),
            KeyCode::Home if ctrl || self.input.is_empty() => self.scroll = usize::MAX,
            KeyCode::End if ctrl || self.input.is_empty() => self.scroll = 0,
            KeyCode::Up if shift => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Down if shift => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(self.page()),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(self.page()),
            KeyCode::Up => {
                // Move cursor vertically inside multi-line drafts, but at the first line (or empty)
                // seamlessly walk prompt history — never trapping multi-line prompts!
                let on_first_line = !self.input[..self.cursor.min(self.input.len())].contains('\n');
                if self.editing.is_some() || (!on_first_line) {
                    self.move_vertical(-1);
                } else if (self.input.is_empty() || self.history_pos.is_some()) && !self.history.is_empty() {
                    let pos = match self.history_pos {
                        Some(p) => p.saturating_sub(1),
                        None => self.history.len() - 1,
                    };
                    self.history_pos = Some(pos);
                    self.input = self.history[pos].clone();
                    self.cursor = self.input.len();
                } else {
                    self.move_vertical(-1);
                }
            }
            KeyCode::Down => {
                let on_last_line = !self.input[self.cursor.min(self.input.len())..].contains('\n');
                if self.editing.is_some() || !on_last_line {
                    self.move_vertical(1);
                } else if let Some(p) = self.history_pos {
                    if p + 1 < self.history.len() {
                        self.history_pos = Some(p + 1);
                        self.input = self.history[p + 1].clone();
                    } else {
                        self.history_pos = None;
                        self.input.clear();
                    }
                    self.cursor = self.input.len();
                } else {
                    self.move_vertical(1);
                }
            }
            KeyCode::Left if ctrl => self.cursor = self.word_left(),
            KeyCode::Right if ctrl => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = prev_boundary(&self.input, self.cursor),
            KeyCode::Right => self.cursor = next_boundary(&self.input, self.cursor),
            KeyCode::Home => self.cursor = self.input[..self.cursor].rfind('\n').map(|i| i + 1).unwrap_or(0),
            KeyCode::End => self.cursor = self.input[self.cursor..].find('\n').map(|i| self.cursor + i).unwrap_or(self.input.len()),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.input.len(),
            KeyCode::Char('k') | KeyCode::Char('p') if ctrl => {
                self.open_command_palette();
            }
            KeyCode::Char('g') if ctrl => {
                self.open_jump_picker();
            }
            KeyCode::Char('u') if ctrl => {
                self.input.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let start = self.word_left();
                self.input.drain(start..self.cursor);
                self.cursor = start;
            }
            KeyCode::Char('d') if ctrl => {
                if self.input.is_empty() {
                    self.quit = true;
                }
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let start = if ctrl || alt { self.word_left() } else { prev_boundary(&self.input, self.cursor) };
                    self.input.drain(start..self.cursor);
                    self.cursor = start;
                    self.menu_selected = 0;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    let end = next_boundary(&self.input, self.cursor);
                    self.input.drain(self.cursor..end);
                }
            }
            KeyCode::Char(c) if !ctrl => {
                let mut b = [0u8; 4];
                self.insert(c.encode_utf8(&mut b));
            }
            _ => {}
        }
    }

    fn word_left(&self) -> usize {
        let s = &self.input[..self.cursor];
        let trimmed = s.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed.char_indices().rev().find(|(_, c)| !c.is_alphanumeric()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0)
    }

    /// Returns `(byte_start, byte_end)` of an active `@mention` token right before the cursor.
    fn active_at_mention_span(&self) -> Option<(usize, usize)> {
        let before = &self.input[..self.cursor];
        let at = before.rfind('@')?;
        let valid_boundary = at == 0 || before[..at].ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '{' | ',' | '"' | '\''));
        if !valid_boundary {
            return None;
        }
        let tail = &before[at + 1..];
        if tail.chars().any(char::is_whitespace) {
            return None;
        }
        Some((at, self.cursor))
    }

    /// Opens the searchable `Ctrl+K` / `Ctrl+P` TUI Command Palette over all commands, modes & skills.
    fn open_command_palette(&mut self) {
        let mut items: Vec<PickItem> = Vec::new();
        items.push(PickItem { label: "@ Mention file / git / diagnostics".into(), hint: "Insert @file, @git, @diagnostics, or @symbol context".into(), value: "mention".into(), current: false, section: "Quick actions" });
        items.push(PickItem { label: "! Run inline shell command".into(), hint: "Runs directly without burning LLM tokens (e.g. !git status)".into(), value: "prefill:!".into(), current: false, section: "Quick actions" });
        items.push(PickItem { label: "Jump to turn in timeline (Ctrl+G)".into(), hint: "Search & jump straight to any prompt in this session".into(), value: "jump".into(), current: false, section: "Quick actions" });
        for c in COMMANDS {
            let needs_arg = matches!(c.name, "search" | "rename" | "race" | "deploy" | "rules");
            let val = if needs_arg { format!("prefill:/{} ", c.name) } else { format!("slash:{}", c.name) };
            items.push(PickItem {
                label: format!("/{}", c.name),
                hint: c.about.to_string(),
                value: val,
                current: false,
                section: c.group,
            });
        }
        for s in &self.skills {
            items.push(PickItem {
                label: format!("/{}", s.0),
                hint: s.1.clone(),
                value: format!("prefill:/{} ", s.0),
                current: false,
                section: "Skills & commands",
            });
        }
        self.overlay = Some(Overlay::Picker {
            title: "Command palette (type to filter · Enter to run · Esc to close)".to_string(),
            kind: PickKind::Palette,
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    /// Opens a searchable turn-timeline picker (`Ctrl+G` / `/jump`) over every user turn in the conversation.
    fn open_jump_picker(&mut self) {
        let mut items: Vec<PickItem> = Vec::new();
        let mut turn = 0usize;
        for item in &self.items {
            if let Kind::User(text) = &item.kind {
                let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(message)");
                items.push(PickItem {
                    label: format!("#{}  {}", turn + 1, crate::tools::clip(first, 72)),
                    hint: format!("{} chars", text.chars().count()),
                    value: turn.to_string(),
                    current: false,
                    section: "Conversation turns",
                });
                turn += 1;
            }
        }
        if items.is_empty() {
            return self.flash("No user turns in this conversation yet");
        }
        let last = items.len().saturating_sub(1);
        self.overlay = Some(Overlay::Picker {
            title: "Jump to turn (type to filter · Enter to jump · Esc to close)".to_string(),
            kind: PickKind::Jump,
            items,
            selected: last,
            filter: String::new(),
        });
    }

    /// Opens a fast `.gitignore`-aware `@mention` picker for context injection (`@git`, `@diagnostics`, files & folders).
    fn open_mention_picker(&mut self, initial_query: &str) {
        let mut items: Vec<PickItem> = vec![
            PickItem { label: "@git".into(), hint: "Inject current git status + diff".into(), value: "git".into(), current: false, section: "Live context" },
            PickItem { label: "@diff".into(), hint: "Inject unstaged git diff".into(), value: "diff".into(), current: false, section: "Live context" },
            PickItem { label: "@staged".into(), hint: "Inject staged git diff".into(), value: "staged".into(), current: false, section: "Live context" },
            PickItem { label: "@diagnostics".into(), hint: "Inject active LSP compiler/type diagnostics".into(), value: "diagnostics".into(), current: false, section: "Live context" },
            PickItem { label: "@symbol:".into(), hint: "Search and inject code symbol definitions".into(), value: "symbol:".into(), current: false, section: "Live context" },
        ];
        for ag in crate::custom::agents(&self.cwd) {
            items.push(PickItem {
                label: format!("@{}", ag.name),
                hint: if ag.description.is_empty() { "Invoke custom specialist agent".into() } else { crate::tools::clip(&ag.description, 72) },
                value: ag.name,
                current: false,
                section: "Custom agents",
            });
        }
        let walker = ignore::WalkBuilder::new(&self.cwd).hidden(true).max_depth(Some(6)).build();
        let mut paths: Vec<(String, bool)> = Vec::new();
        for entry in walker.flatten().skip(1) {
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            let rel = crate::tools::display_path(&self.cwd, entry.path());
            if rel.is_empty() || rel == "." || rel.starts_with(".git") {
                continue;
            }
            paths.push((if is_dir { format!("{rel}/") } else { rel }, is_dir));
            if paths.len() >= 1500 {
                break;
            }
        }
        paths.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        for (rel, is_dir) in paths {
            items.push(PickItem {
                label: format!("@{rel}"),
                hint: if is_dir { "folder tree".into() } else { "file content".into() },
                value: rel,
                current: false,
                section: "Workspace files",
            });
        }
        let filter = initial_query.to_string();
        let selected = items.iter().position(|i| matches_filter(i, &filter)).unwrap_or(0);
        self.overlay = Some(Overlay::Picker {
            title: "Attach @context (type to filter · Enter to insert · Esc to close)".to_string(),
            kind: PickKind::Mention,
            items,
            selected,
            filter,
        });
    }

    fn word_right(&self) -> usize {
        let s = &self.input[self.cursor..];
        let skipped = s.len() - s.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &s[skipped..];
        self.cursor + skipped + rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len())
    }

    fn move_vertical(&mut self, dir: i32) {
        let line_start = self.input[..self.cursor].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let col = self.input[line_start..self.cursor].chars().count();
        let target_start = if dir < 0 {
            if line_start == 0 {
                return;
            }
            self.input[..line_start - 1].rfind('\n').map(|i| i + 1).unwrap_or(0)
        } else {
            match self.input[self.cursor..].find('\n') {
                Some(i) => self.cursor + i + 1,
                None => return,
            }
        };
        let line_end = self.input[target_start..].find('\n').map(|i| target_start + i).unwrap_or(self.input.len());
        self.cursor = self.input[target_start..line_end].char_indices().nth(col).map(|(i, _)| target_start + i).unwrap_or(line_end);
    }

    fn on_overlay_key(&mut self, key: KeyEvent) {
        // What the key means is worked out first; the overlay is only replaced once that borrow has ended.
        enum Act {
            None,
            Close,
            Decide(u64, Decision),
            Choose(PickKind, String),
            Typed(PromptKind, String),
            SaveServer(Vec<String>),
            SaveDb(Vec<String>),
            SaveProvider(Vec<String>),
            StartGoal(Vec<String>),
            StartRepeat(Vec<String>),
            /// A form that fills in a command: its name and what was typed.
            Slash(&'static str, Vec<String>),
        }
        let act = match self.overlay.as_mut() {
            None => Act::None,
            Some(Overlay::Permission { id, always, scroll, .. }) => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Act::Decide(*id, Decision::Once),
                KeyCode::Char('a') | KeyCode::Char('A') if always.is_some() => Act::Decide(*id, Decision::Always),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Act::Decide(*id, Decision::Deny),
                KeyCode::Up => {
                    *scroll = scroll.saturating_sub(1);
                    Act::None
                }
                KeyCode::Down => {
                    *scroll += 1;
                    Act::None
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(10);
                    Act::None
                }
                KeyCode::PageDown => {
                    *scroll += 10;
                    Act::None
                }
                _ => Act::None,
            },
            Some(Overlay::Picker { kind, items, selected, filter, .. }) => {
                let visible: Vec<usize> = items.iter().enumerate().filter(|(_, i)| matches_filter(i, filter)).map(|(n, _)| n).collect();
                let step = |selected: &mut usize, forward: bool| {
                    if visible.is_empty() {
                        return;
                    }
                    *selected = match visible.iter().position(|n| n == selected) {
                        Some(pos) => visible[(pos + if forward { 1 } else { visible.len() - 1 }) % visible.len()],
                        None => visible[0],
                    };
                };
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => Act::Close,
                    // A number picks that answer at once (while nothing has been typed to filter by).
                    KeyCode::Char(c @ '1'..='9') if *kind == PickKind::Answer && filter.is_empty() && !ctrl && (c as usize - '1' as usize) < items.len().saturating_sub(1) => Act::Choose(*kind, items[c as usize - '1' as usize].value.clone()),
                    KeyCode::Up | KeyCode::BackTab => {
                        step(selected, false);
                        Act::None
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        step(selected, true);
                        Act::None
                    }
                    // The same moves for a terminal or keyboard whose arrow keys do not arrive.
                    KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                        step(selected, false);
                        Act::None
                    }
                    KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                        step(selected, true);
                        Act::None
                    }
                    KeyCode::Home | KeyCode::PageUp => {
                        if let Some(first) = visible.first() {
                            *selected = *first;
                        }
                        Act::None
                    }
                    KeyCode::End | KeyCode::PageDown => {
                        if let Some(last) = visible.last() {
                            *selected = *last;
                        }
                        Act::None
                    }
                    KeyCode::Enter => {
                        let pick = if visible.contains(selected) { Some(*selected) } else { visible.first().copied() };
                        match pick {
                            Some(n) => Act::Choose(*kind, items[n].value.clone()),
                            None => Act::None,
                        }
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        Act::None
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        filter.push(c);
                        if let Some(first) = items.iter().position(|i| matches_filter(i, filter)) {
                            *selected = first;
                        }
                        Act::None
                    }
                    _ => Act::None,
                }
            }
            Some(Overlay::Form { title, fields, index }) => match key.code {
                KeyCode::Esc => Act::Close,
                KeyCode::Enter | KeyCode::Down | KeyCode::Tab => {
                    // The first question of these forms has to be answered before going on.
                    let needs_first = matches!(title.as_str(), FORM_GOAL | FORM_REPEAT | FORM_DEPLOY);
                    if needs_first && *index == 0 && fields[0].value.trim().is_empty() {
                        Act::None
                    } else if *index + 1 < fields.len() {
                        *index += 1;
                        Act::None
                    } else if key.code == KeyCode::Enter {
                        let values = fields.iter().map(|f| f.value.clone()).collect();
                        match title.as_str() {
                            "Save a database" => Act::SaveDb(values),
                            FORM_PROVIDER | FORM_PROVIDER_OTHER | FORM_PROVIDER_EDIT | FORM_PROVIDER_MODEL => Act::SaveProvider(values),
                            FORM_GOAL => Act::StartGoal(values),
                            FORM_REPEAT => Act::StartRepeat(values),
                            FORM_DEPLOY => Act::Slash("deploy", values),
                            FORM_RACE => Act::Slash("race", values),
                            _ => Act::SaveServer(values),
                        }
                    } else {
                        Act::None
                    }
                }
                KeyCode::Up | KeyCode::BackTab => {
                    *index = index.saturating_sub(1);
                    Act::None
                }
                KeyCode::Backspace => {
                    fields[*index].value.pop();
                    Act::None
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) && fields[*index].value.chars().count() < if long_field(title, fields[*index].label) { LONG_FIELD } else { 300 } => {
                    fields[*index].value.push(c);
                    Act::None
                }
                _ => Act::None,
            },
            Some(Overlay::Prompt { value, kind, .. }) => match key.code {
                KeyCode::Esc => Act::Close,
                KeyCode::Enter => Act::Typed(kind.clone(), value.clone()),
                KeyCode::Backspace => {
                    value.pop();
                    Act::None
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) && value.chars().count() < match kind { PromptKind::Budget => 12, _ => 400 } => {
                    value.push(c);
                    Act::None
                }
                _ => Act::None,
            },
        };
        match act {
            Act::None => {}
            Act::Close => self.overlay = None,
            Act::Decide(id, decision) => {
                self.waiting = None;
                self.overlay = None;
                self.handle.send(Command::Permission { id, decision });
            }
            Act::Choose(kind, value) => {
                self.overlay = None;
                self.choose(kind, value);
            }
            Act::Typed(kind, v) => {
                self.overlay = None;
                match kind {
                    PromptKind::Budget => self.set_budget(&v),
                    PromptKind::Rename => self.handle.send(Command::Rename(v.trim().to_string())),
                    PromptKind::Temperature => self.set_temperature(&v),
                    PromptKind::Limit(key) => {
                        let typed = v.trim();
                        let wanted = if typed.is_empty() { Ok(None) } else { typed.parse::<u32>().map(Some).map_err(|_| "Type a whole number, or leave it blank for the default.".to_string()) };
                        match wanted.and_then(|n| self.settings.set_limit(&key, n)) {
                            Ok(()) => {
                                self.save_settings();
                                self.flash("Saved");
                            }
                            Err(why) => self.flash(why),
                        }
                        self.open_settings("limits", &format!("limit:{key}"));
                    }
                    PromptKind::Proxy => {
                        if !v.trim().is_empty() {
                            self.run_proxy(v.trim());
                        }
                        self.open_settings("proxy", "");
                    }
                    PromptKind::McpKey(name) => {
                        if !v.trim().is_empty() {
                            self.run_mcp(&format!("install {name} {}", v.trim()));
                        }
                        self.open_settings("mcp", "");
                    }
                    PromptKind::RemoteLock => {
                        if !v.trim().is_empty() {
                            self.run_slash("remote", &format!("lock {}", v.trim()));
                        }
                        self.open_settings("remote", "");
                    }
                    PromptKind::McpAdd => {
                        if !v.trim().is_empty() {
                            self.run_mcp(&format!("add {}", v.trim()));
                        }
                        self.open_settings("mcp", "");
                    }
                    // These answer in the conversation (a pairing code, an error), so the list stays closed.
                    PromptKind::Telegram => {
                        if !v.trim().is_empty() {
                            self.run_channel(&format!("telegram {}", v.trim()));
                        }
                    }
                    PromptKind::Notify => {
                        if !v.trim().is_empty() {
                            self.run_channel(&format!("notify {}", v.trim()));
                        }
                        self.open_settings("channels", "");
                    }
                    PromptKind::MktSource => {
                        if !v.trim().is_empty() {
                            self.run_marketplace(&format!("sources add {}", v.trim()));
                        }
                    }
                }
            }
            Act::SaveServer(values) => {
                self.overlay = None;
                self.save_server_form(values);
            }
            Act::SaveProvider(values) => {
                self.overlay = None;
                self.save_provider_form(values);
            }
            Act::StartGoal(values) => {
                self.overlay = None;
                self.start_goal_form(values);
            }
            Act::StartRepeat(values) => {
                self.overlay = None;
                self.start_repeat_form(values);
            }
            Act::Slash(name, values) => {
                self.overlay = None;
                let arg = values.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" ");
                self.run_slash(name, &arg);
            }
            Act::SaveDb(values) => {
                self.overlay = None;
                let mut v = values.into_iter();
                let mut next = || v.next().unwrap_or_default();
                let (name, url, changes, note) = (next(), next(), next(), next());
                let read_only = !matches!(changes.trim().to_lowercase().as_str(), "y" | "yes" | "true");
                match crate::dbs::add(&name, &url, read_only, &note) {
                    Ok(kind) => self.push(Kind::Notice(format!(
                        "Saved the {} database \"{}\" ({}). Check it with /db test {}. The AI can now query it by that name; it is never told the address, user name or password.",
                        kind.label(),
                        name.trim().to_lowercase(),
                        if read_only { "read-only: the database itself refuses changes" } else { "changes allowed, each one asks you first" },
                        name.trim().to_lowercase()
                    ))),
                    Err(e) => self.push(Kind::Error(format!("The database was not saved: {e} Run /db add to try again."))),
                }
            }
        }
    }

    /// Everything the terminal had waiting at one moment.
    ///
    /// Some terminals (Windows ones above all) hand pasted text over as if every character had been typed,
    /// with each line break as a press of enter. Taken one by one, a pasted prompt of many lines would be
    /// sent as many messages. Nobody types three characters in the same instant, so a run like that is a
    /// paste: its line breaks become new lines in the message, and nothing is sent until enter is really pressed.
    fn on_terminal_batch(&mut self, batch: Vec<TermEvent>) {
        let texts = batch.iter().filter(|e| pasted_char(e).is_some()).count();
        let carrying_on = self.paste_at.map(|t| t.elapsed() < Duration::from_millis(200)).unwrap_or(false);
        // A question that waits for y or n is never answered by a paste.
        if matches!(self.overlay, Some(Overlay::Permission { .. })) || !(texts >= 3 || (carrying_on && texts >= 1)) {
            for ev in batch {
                self.on_terminal(ev);
            }
            return;
        }
        let mut text = String::new();
        for ev in batch {
            match pasted_char(&ev) {
                Some(c) => text.push(c),
                None if matches!(&ev, TermEvent::Key(k) if k.kind == KeyEventKind::Release) => {}
                None => {
                    if !text.is_empty() {
                        self.paste_text(&std::mem::take(&mut text));
                    }
                    self.on_terminal(ev);
                }
            }
        }
        if !text.is_empty() {
            self.paste_text(&text);
        }
        self.selection = None;
        self.dirty = true;
        self.paste_at = Some(Instant::now());
    }

    /// Pasted text goes, all of it, to the one place that is being typed in. In a form it never moves on to
    /// the next line of the form, whatever line breaks it holds: the goal keeps them, a one-line answer
    /// has them turned into spaces.
    fn paste_text(&mut self, text: &str) {
        self.dirty = true;
        let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        let one_line = |t: &str| t.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        let add = |value: &mut String, more: &str, limit: usize| {
            let room = limit.saturating_sub(value.chars().count());
            value.extend(more.chars().take(room));
        };
        match self.overlay.as_mut() {
            None => self.insert(&text),
            Some(Overlay::Prompt { value, kind, .. }) => add(value, &one_line(&text), match kind { PromptKind::Budget => 12, _ => 400 }),
            Some(Overlay::Form { title, fields, index }) => {
                let field = &mut fields[*index];
                if long_field(title, field.label) {
                    add(&mut field.value, &text, LONG_FIELD);
                } else {
                    add(&mut field.value, &one_line(&text), 300);
                }
            }
            Some(Overlay::Picker { filter, .. }) => add(filter, &one_line(&text), 200),
            Some(Overlay::Permission { .. }) => {}
        }
    }

    fn on_terminal(&mut self, ev: TermEvent) {
        match ev {
            TermEvent::Key(k) => self.on_key(k),
            TermEvent::Paste(text) => self.paste_text(&text),
            TermEvent::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => self.on_wheel(true),
                MouseEventKind::ScrollDown => self.on_wheel(false),
                // Drag to select; letting go copies it. The terminal's own selection cannot be used while
                // LS Code receives the mouse (which it must, for the wheel), so it does this itself.
                MouseEventKind::Down(MouseButton::Left) => {
                    self.selection = Some(((m.column, m.row), (m.column, m.row)));
                    self.selected_text.clear();
                    // A drag that begins in the conversation is held by the conversation's own lines.
                    let (top, rows, first) = self.pane;
                    self.selected_lines = (m.row >= top && m.row < top + rows && self.overlay.is_none()).then(|| {
                        let line = first + (m.row - top) as usize;
                        (line, line)
                    });
                    self.dragging = true;
                    self.dirty = true;
                }
                MouseEventKind::Drag(MouseButton::Left) => {
                    if let Some((_, end)) = self.selection.as_mut() {
                        *end = (m.column, m.row);
                        self.dirty = true;
                    }
                    self.follow_mouse(m.row);
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.dirty = true;
                    self.follow_mouse(m.row);
                    self.dragging = false;
                    // Scrolling with the button held selects too, even if the mouse itself never moved.
                    let lines_differ = self.selected_lines.is_some_and(|(a, b)| a != b);
                    match self.selection {
                        Some((a, b)) if a != b || lines_differ => self.copy_wanted = true,
                        _ => self.selection = None,
                    }
                }
                _ => {}
            },
            TermEvent::Resize(_, _) => self.dirty = true,
            _ => {}
        }
    }
}

/// The most a goal or a task typed into a form may hold: room for a long pasted brief.
const LONG_FIELD: usize = 60_000;

/// The lines of a form that take a whole brief, line breaks and all, rather than a short answer.
fn long_field(title: &str, label: &str) -> bool {
    (title == FORM_GOAL && label == "Goal") || (title == FORM_REPEAT && label == "Prompt") || (title == FORM_RACE && label == "Task")
}

/// The character a key press stands for when it is part of pasted text: a letter, or enter for a line break.
fn pasted_char(ev: &TermEvent) -> Option<char> {
    let TermEvent::Key(k) = ev else { return None };
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let (ctrl, alt) = (k.modifiers.contains(KeyModifiers::CONTROL), k.modifiers.contains(KeyModifiers::ALT));
    match k.code {
        // ctrl and alt together is how some keyboards type characters such as @ or {.
        KeyCode::Char(c) if ctrl == alt => Some(c),
        KeyCode::Enter if !ctrl && !alt => Some('\n'),
        KeyCode::Tab if k.modifiers.is_empty() => Some('\t'),
        _ => None,
    }
}

fn help_text() -> String {
    let mut s = String::from("Commands\n");
    let groups = ["Models & mode", "Work & verify", "Session", "Workspace", "Settings & setup"];
    for g in groups {
        let list: Vec<&SlashCommand> = COMMANDS.iter().filter(|c| c.group == g).collect();
        if list.is_empty() {
            continue;
        }
        s.push_str(&format!("\n{g}\n"));
        for c in list {
            s.push_str(&format!("  /{:<14} {}\n", c.name, c.about));
        }
    }
    s.push_str(
        "\nKeys & shortcuts\n  enter            send\n  shift+enter      new line (or end a line with \\ and press enter)\n  ctrl+k / ctrl+p  open searchable command palette\n  ctrl+g           jump directly to any user turn in this conversation\n  @ + tab          insert @file, @git, @diagnostics, @symbol:, or @agent context\n  !command         run an inline shell command directly (zero LLM tokens; injects output)\n  esc esc          stop the current task, or pause a goal (one esc alone does nothing; ctrl+c also stops it)\n  shift+tab        switch mode (ask, auto-edit, full access, plan)\n  mouse wheel      scroll the conversation; spin it faster to move faster\n  drag the mouse   select text; letting go copies it (ctrl+c copies too). Hold it at the top or bottom edge,\n                   or turn the wheel while holding, to select more than one screen\n  page up / down   one screen up or down (shift+up / down: one line)\n  end              straight back to the newest line (ctrl+end while typing)\n  home             straight to the start (ctrl+home while typing)\n  alt+up / down    jump to your previous or next message (also ctrl+up / down)\n  ctrl+o           show or hide the AI's thinking\n  alt+v            paste a picture from the clipboard (or name an image file in your message)\n  up / down        earlier messages you sent\n  ctrl+c twice     quit",
    );
    s
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture);
        ratatui::restore();
    }
}

/// `attach`: None starts a new session here; Some(id) opens a background session again (Some(None) = the latest).
pub async fn run(settings: Settings, cwd: PathBuf, attach: Option<Option<String>>, open: Open, asked_model: Option<String>) -> Result<()> {
    let attaching = attach.is_some();
    let hello = match attach {
        Some(session) => crate::daemon::Hello::Attach { session },
        None => crate::daemon::Hello::New { cwd: cwd.clone(), settings: settings.clone() },
    };
    // Sessions live in the background service so they survive this window. Open the daemon FIRST so
    // we reuse its cached startup metadata instead of running a duplicate connect() in the CLI.
    let mut start_note;
    let mut initial_service_stale: Option<String> = None;
    let mut daemon_session_id: Option<String> = None;
    let (handle, mut engine_events, cwd, signed_in, remote, models) = match crate::daemon::open(hello).await {
        Ok(link) => {
            daemon_session_id = Some(link.session.clone());
            if let Some(k) = link.kept.as_ref() {
                initial_service_stale = Some(k.daemon_version.clone());
            }
            let (signed_in, remote, models, offline_note) = match link.startup {
                Some(meta) => (meta.signed_in, meta.remote, meta.models, meta.offline_note),
                None => {
                    // Older daemon build that did not return startup metadata: load fast locally.
                    let s = crate::connect_fast().await?;
                    (s.signed_in, s.remote, s.models, s.offline_note)
                }
            };
            start_note = offline_note;
            if !link.fresh {
                start_note = Some(format!("Opened session {} again. What happened while you were away is above.", link.session));
            }
            if let Some(note) = link.kept.as_ref().map(|k| &k.note) {
                start_note = Some(match start_note.take() {
                    Some(first) => format!("{first}\n{note}"),
                    None => note.clone(),
                });
            }
            (link.handle, link.events, link.cwd, signed_in, remote, models)
        }
        Err(e) if attaching => return Err(e),
        Err(e) => {
            let startup = crate::connect_fast().await?;
            start_note = Some(format!("The background service could not be started ({e}), so this session ends when you close this window."));
            let (signed_in, remote, models) = (startup.signed_in, startup.remote.clone(), startup.models.clone());
            let (h, ev) = agent::spawn(EngineConfig { api: startup.api, cwd: cwd.clone(), settings: settings.clone(), remote: startup.remote, models: startup.models }).map_err(|e| anyhow!(e))?;
            (h, ev, cwd, signed_in, remote, models)
        }
    };
    if !signed_in && models.is_empty() && start_note.is_none() {
        start_note = Some("Running in local mode (no LessStrict account required). Open /settings for Subscriptions, Local models, or Your own models, or run `lscode login`.".to_string());
    }

    crate::sync_subscriptions_after_startup(&handle, &models);
    let handle_is_remote = handle.is_remote();
    let (notes_tx, mut notes_rx) = tokio::sync::mpsc::unbounded_channel::<Kind>();
    let (paste_tx, mut paste_rx) = tokio::sync::mpsc::unbounded_channel();
    let (async_tx, mut async_rx) = tokio::sync::mpsc::unbounded_channel::<AsyncUpdate>();
    let cached_latest = crate::update::pick_latest(
        remote.latest_version.as_deref(),
        crate::update::cached_latest_version().as_deref(),
    )
    .filter(|l| newer(l, VERSION));
    let initial_staged = crate::install::staged_version();
    let mut app = App {
        cwd,
        email: if signed_in { remote.account.email.clone() } else { "Local mode".to_string() },
        plan: if signed_in { remote.account.plan.as_ref().map(|p| p.name.clone()).unwrap_or_default() } else { String::new() },
        models,
        settings: settings.clone(),
        settings_seen: settings.clone(),
        waiting: None,
        asked_model,
        settings_rev: 0,
        handle,
        items: vec![Item::new(Kind::Welcome)],
        input: String::new(),
        cursor: 0,
        history: Vec::new(),
        history_pos: None,
        busy: false,
        thinking: false,
        show_thinking: false,
        expand_tools: false,
        settings_page: String::new(),
        pasted: Vec::new(),
        question: None,
        selection: None,
        selected_lines: None,
        dragging: false,
        pane: (0, 0, 0),
        selected_text: String::new(),
        copy_wanted: false,
        turn_started: Instant::now(),
        frame: 0,
        state: State { session: String::new(), title: String::new(), model: String::new(), effort: settings.effort.clone(), mode: settings.permission_mode, budget_usd: settings.task_budget_usd, goal: None, repeat: None, jobs: Vec::new(), timers: Vec::new(), settings: None, settings_rev: 0, cwd: String::new() },
        totals: Totals::default(),
        checkpoints: Vec::new(),
        mcp: Vec::new(),
        skills: Vec::new(),
        plugin_badge: String::new(),
        latest_version: cached_latest.clone(),
        staged_version: initial_staged,
        service_stale: initial_service_stale,
        daemon_session_id,
        async_tx: async_tx.clone(),
        replaying: handle_is_remote,
        own_messages: std::collections::VecDeque::new(),
        user_turns: Vec::new(),
        editing: None,
        remote_available: remote.features.remote,
        own_allowed: remote.features.own_models,
        local_allowed: remote.local_models_allowed(),
        provider_form: String::new(),
        notes: notes_tx,
        paste_tx,
        farewell: None,
        scroll: 0,
        overlay: None,
        menu_selected: 0,
        streaming: false,
        last_ctrl_c: None,
        paste_at: None,
        last_esc: None,
        view: (0, 0),
        marks: Vec::new(),
        wheel: (None, 0),
        hint: None,
        quit: false,
        signed_out: false,
        dirty: true,
    };
    match open {
        Open::Fresh => {}
        Open::Pick => app.run_slash("resume", ""),
        Open::Latest => match crate::history::list(&app.cwd).first() {
            Some(s) => app.resume(s.id.clone()),
            None => app.push(Kind::Notice("There is no earlier session in this folder to continue, so this is a new one.".to_string())),
        },
        Open::LatestFork => match crate::history::list(&app.cwd).first() {
            Some(s) => {
                app.resume(s.id.clone());
                app.handle.send(Command::Fork { index: None, label: None });
            }
            None => app.push(Kind::Notice("There is no earlier session in this folder to fork, so this is a new one.".to_string())),
        },
    }
    if let Some(latest) = app.latest_version.clone() {
        if crate::store::packaged() {
            app.push(Kind::Notice(format!(
                "LS Code {latest} is available (you have {VERSION}). Type /update to open Microsoft Store, or visit {}.",
                crate::store::STORE_WEB_URL
            )));
        } else if settings.auto_update_off || crate::install::managed() || cfg!(debug_assertions) {
            app.push(Kind::Notice(format!(
                "LS Code {latest} is available (you have {VERSION}). Type /update to install it, or download at {}.",
                crate::update::RELEASES_URL
            )));
        }
    }
    // Non-blocking background release check (so local/guest & Store users see updates too).
    {
        let tx = async_tx.clone();
        let remote_latest = remote.latest_version.clone();
        tokio::spawn(async move {
            let latest = crate::update::latest_version_hint(remote_latest.as_deref()).await;
            let staged = tokio::task::spawn_blocking(crate::install::staged_version).await.ok().flatten();
            let _ = tx.send(AsyncUpdate::UpdateHint { latest, staged });
        });
    }
    // A model that is free right now is worth knowing about before the first message.
    if matches!(open, Open::Fresh) && !attaching {
        let using = app.asked_model.clone().or_else(|| agent::starting_model(&settings, &remote, &app.models)).unwrap_or_default();
        if let Some(note) = crate::api::free_note(&app.models, &using) {
            app.push(Kind::Notice(note));
        }
    }

    // Colours that fit the terminal's own background (LSCODE_THEME, the saved choice, COLORFGBG, else dark).
    theme::set_mode(theme::choose(|k| std::env::var(k).ok(), settings.tui_theme.as_deref()).0);
    let mut stopped_under_us = false;
    let mut terminal = ratatui::init();
    let guard = TerminalGuard;
    // The wheel is taken over so it scrolls the conversation; without this the terminal turns it into
    // up/down keys, which walk through earlier messages instead.
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste, EnableMouseCapture);
    // Dedicated terminal input reader thread instead of crossterm::EventStream: calling
    // `.now_or_never()` on EventStream registers a dummy no-op waker on the background thread
    // and silently drops Tokio's real waker, permanently freezing the TUI on idle keypresses.
    let term_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (term_tx, mut term_rx) = tokio::sync::mpsc::unbounded_channel::<TermEvent>();
    let term_reader = {
        let stop = term_stop.clone();
        std::thread::Builder::new()
            .name("lscode-tui-input".to_string())
            .spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match crossterm::event::poll(Duration::from_millis(25)) {
                        Ok(true) => {
                            if let Ok(ev) = crossterm::event::read() {
                                if term_tx.send(ev).is_err() {
                                    break;
                                }
                                // Drain any already-buffered paste/mouse burst without waiting.
                                let mut burst = 0usize;
                                while burst < 4096 && crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
                                    match crossterm::event::read() {
                                        Ok(ev) => {
                                            if term_tx.send(ev).is_err() {
                                                return;
                                            }
                                            burst += 1;
                                        }
                                        Err(_) => break,
                                    }
                                }
                            }
                        }
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
            })
            .ok()
    };
    let mut tick = tokio::time::interval(Duration::from_millis(90));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    const FRAME_MIN: Duration = Duration::from_millis(20);
    let mut last_draw = Instant::now() - FRAME_MIN;
    let mut immediate_draw = true;

    loop {
        let mut pace_delay: Option<Duration> = None;
        if app.dirty {
            let elapsed = last_draw.elapsed();
            if immediate_draw || elapsed >= FRAME_MIN {
                terminal.draw(|f| render::draw(f, &mut app))?;
                app.dirty = false;
                immediate_draw = false;
                last_draw = Instant::now();
                // The words under a selection are known once it has been drawn.
                app.finish_copy();
            } else {
                pace_delay = Some(FRAME_MIN - elapsed);
            }
        }
        let needs_tick = app.busy || app.hint.is_some() || app.dragging || app.waiting.is_some();
        tokio::select! {
            _ = async {
                match pace_delay {
                    Some(d) => tokio::time::sleep(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                immediate_draw = true;
            }
            ev = term_rx.recv() => match ev {
                Some(ev) => {
                    // Take everything that is already waiting: pasted text is told from typing by arriving all at once.
                    let mut batch = vec![ev];
                    while batch.len() < 100_000 {
                        match term_rx.try_recv() {
                            Ok(ev) => batch.push(ev),
                            Err(_) => break,
                        }
                    }
                    app.on_terminal_batch(batch);
                    immediate_draw = true;
                }
                None => break,
            },
            ev = engine_events.recv() => match ev {
                Some(ev) => {
                    let urgent = !matches!(ev, Event::Text(_) | Event::Reasoning(_));
                    app.on_engine(ev);
                    let mut any_urgent = urgent;
                    // Take everything that is already waiting, so a fast stream costs one redraw, not hundreds.
                    while let Ok(ev) = engine_events.try_recv() {
                        if !matches!(ev, Event::Text(_) | Event::Reasoning(_)) {
                            any_urgent = true;
                        }
                        app.on_engine(ev);
                    }
                    if let (false, Some(note)) = (app.replaying, start_note.take()) {
                        app.push(Kind::Notice(note));
                        any_urgent = true;
                    }
                    if any_urgent {
                        immediate_draw = true;
                    }
                }
                None => {
                    stopped_under_us = !app.quit;
                    break;
                }
            },
            note = notes_rx.recv() => {
                if let Some(kind) = note {
                    app.push(kind);
                    app.dirty = true;
                    immediate_draw = true;
                }
            }
            pasted = paste_rx.recv() => {
                if let Some(res) = pasted {
                    app.on_pasted_image(res);
                    immediate_draw = true;
                }
            }
            upd = async_rx.recv() => {
                if let Some(ev) = upd {
                    match ev {
                        AsyncUpdate::UpdateHint { latest, staged } => {
                            if let Some(l) = latest.filter(|v| newer(v, VERSION)) {
                                if app.latest_version.as_deref() != Some(l.as_str()) {
                                    app.latest_version = Some(l.clone());
                                    if crate::store::packaged() {
                                        app.push(Kind::Notice(format!(
                                            "LS Code {l} is available (you have {VERSION}). Type /update to open Microsoft Store, or visit {}.",
                                            crate::store::STORE_WEB_URL
                                        )));
                                    } else if app.settings.auto_update_off || crate::install::managed() || cfg!(debug_assertions) {
                                        app.push(Kind::Notice(format!(
                                            "LS Code {l} is available (you have {VERSION}). Type /update to install it, or download at {}.",
                                            crate::update::RELEASES_URL
                                        )));
                                    }
                                }
                            }
                            app.staged_version = staged;
                        }
                        AsyncUpdate::ServiceSwitched { message, quit } => {
                            app.service_stale = None;
                            if quit {
                                app.farewell = Some(message);
                                app.quit = true;
                            } else {
                                app.push(Kind::Notice(message));
                            }
                        }
                        AsyncUpdate::DaemonPicker(status) => {
                            app.service_stale = if status.running && status.stale {
                                Some(status.daemon_version.clone())
                            } else {
                                None
                            };
                            let mut items = Vec::new();
                            if !status.running {
                                items.push(PickItem {
                                    label: "Start background service".to_string(),
                                    hint: format!("start LS Code {VERSION} service"),
                                    value: "restart".to_string(),
                                    current: false,
                                    section: "Actions",
                                });
                            } else if status.stale {
                                items.push(PickItem {
                                    label: if status.blockers.is_empty() {
                                        format!("Switch service to LS Code {VERSION} now")
                                    } else {
                                        format!("Stop all {} item(s) & switch to LS Code {VERSION}", status.blockers.len())
                                    },
                                    hint: format!("replaces LS Code {} (saves conversations, pauses bg tasks)", status.daemon_version),
                                    value: "restart_force".to_string(),
                                    current: false,
                                    section: "Actions",
                                });
                            } else {
                                items.push(PickItem {
                                    label: "Restart background service".to_string(),
                                    hint: format!("currently LS Code {}", status.daemon_version),
                                    value: if status.blockers.is_empty() { "restart" } else { "restart_force" }.to_string(),
                                    current: false,
                                    section: "Actions",
                                });
                            }
                            if status.running {
                                items.push(PickItem {
                                    label: "Refresh status".to_string(),
                                    hint: "re-check active sessions and tasks".to_string(),
                                    value: "refresh".to_string(),
                                    current: false,
                                    section: "Actions",
                                });
                                items.push(PickItem {
                                    label: "Stop background service".to_string(),
                                    hint: "ends service and pauses background tasks".to_string(),
                                    value: "stop_service".to_string(),
                                    current: false,
                                    section: "Actions",
                                });
                            }
                            for b in &status.blockers {
                                let is_here = app.daemon_session_id.as_deref() == Some(b.id.as_str());
                                let label = if is_here {
                                    format!("{} (this terminal)", b.label)
                                } else {
                                    b.label.clone()
                                };
                                let hint = if b.stoppable && !b.id.is_empty() {
                                    format!("Enter to stop · {}", b.detail)
                                } else {
                                    b.detail.clone()
                                };
                                items.push(PickItem {
                                    label,
                                    hint,
                                    value: if b.stoppable && !b.id.is_empty() {
                                        format!("stop:{}", b.id)
                                    } else {
                                        "refresh".to_string()
                                    },
                                    current: is_here,
                                    section: "Holding the service",
                                });
                            }
                            let title = if !status.running {
                                "Background service: not running".to_string()
                            } else if status.stale {
                                format!("Background service: {} → {} ({} holding)", status.daemon_version, status.binary_version, status.blockers.len())
                            } else {
                                format!("Background service: LS Code {} ({} active)", status.daemon_version, status.blockers.len())
                            };
                            app.overlay = Some(Overlay::Picker {
                                title,
                                kind: PickKind::Daemon,
                                items,
                                selected: 0,
                                filter: String::new(),
                            });
                        }
                    }
                    app.dirty = true;
                    immediate_draw = true;
                }
            }
            _ = async {
                if needs_tick {
                    tick.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                app.frame = app.frame.wrapping_add(1);
                let hint_expired = app.hint.as_ref().map(|(_, t)| t.elapsed() > Duration::from_secs(4)).unwrap_or(false);
                if hint_expired {
                    app.hint = None;
                }
                app.drag_scroll();
                app.remind();
                if app.busy || hint_expired {
                    app.dirty = true;
                    immediate_draw = true;
                }
            }
        }
        if app.quit {
            break;
        }
    }

    let totals = app.totals.clone();
    let signed_out = app.signed_out;
    if app.farewell.is_none() && !stopped_under_us {
        // Leaving in the middle of a task keeps it running in the background, and so does leaving while
        // the AI has a repeat prompt or timer set; leaving when idle ends the session.
        let waiting = !app.state.timers.is_empty() || app.state.repeat.is_some();
        let keep = app.handle.is_remote() && (app.busy || waiting) && !signed_out;
        app.handle.leave(!keep);
        if keep {
            app.farewell = Some(if app.busy {
                "The task is still running in the background. See it with: lscode sessions   Open it with: lscode attach".to_string()
            } else if app.state.repeat.is_some() {
                "Repeat prompt is still active in the background. Open it with: lscode attach   (Turn off anytime with /repeat off.)".to_string()
            } else {
                "The AI has a timer set, so the session stays in the background and carries on when it goes off. Open it with: lscode attach   (To end it instead: open it, /timers clear, then quit.)".to_string()
            });
        }
    }
    let farewell = app.farewell.clone();
    // Stop the terminal reader thread cleanly before restoring cooked console mode.
    term_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    drop(term_rx);
    if let Some(h) = term_reader {
        let _ = h.join();
    }
    // Give the goodbye a moment to reach the background service before this process exits.
    tokio::time::sleep(Duration::from_millis(120)).await;
    drop(guard);
    if signed_out {
        // Other background sessions hold the same sign-in; they end with it.
        let _ = crate::daemon::stop().await;
        let _ = auth::sign_out().await;
    }
    if stopped_under_us {
        println!("The background service stopped, so this session ended. Start lscode again.");
    }
    if let Some(f) = farewell {
        println!("{f}");
    }
    if signed_out {
        println!("Signed out. This computer is removed from your account.");
    }
    if totals.requests > 0 {
        println!("LS Code session: ${:.4} across {} requests.", totals.value_usd, totals.requests);
    }
    Ok(())
}

/// Why the colours for a dark or a light terminal were chosen, in words.
fn why_words(why: theme::Why, mode: theme::Mode) -> String {
    match why {
        theme::Why::Env => "set by LSCODE_THEME in this terminal".to_string(),
        theme::Why::Saved => "your choice".to_string(),
        theme::Why::Terminal => format!("your terminal says its background is {}", mode.label()),
        theme::Why::Usual => "the usual; your terminal does not say what its background is".to_string(),
    }
}

/// True when version `a` is higher than `b` ("0.3.1" style).
/// The text with its first letter as a capital.
fn capital(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

use crate::update::newer;

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn compares_versions_by_number() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }
}
