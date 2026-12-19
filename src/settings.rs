//! Where LS Code keeps its files, and the user's saved choices.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[cfg(test)]
thread_local! {
    /// A test's own home folder. Tests run side by side in one process, each on its own thread, so
    /// each gets a folder of its own instead of sharing the one LSCODE_HOME names.
    pub static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
static TEST_FALLBACK_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// `~/.lscode` (or LSCODE_HOME). Under `#[cfg(test)]`, never falls back to the user's real `~/.lscode`
/// so neither unisolated tests nor `spawn_blocking` worker threads can pollute real sessions/settings.
pub fn home_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = TEST_HOME.with(|h| h.borrow().clone()) {
        return p;
    }
    if let Ok(v) = std::env::var("LSCODE_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    #[cfg(test)]
    {
        return TEST_FALLBACK_HOME
            .get_or_init(|| {
                let dir = std::env::temp_dir().join(format!("lscode-test-home-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&dir);
                dir
            })
            .clone();
    }
    #[cfg(not(test))]
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".lscode")
}

pub fn ensure_home() -> Result<PathBuf> {
    let dir = home_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    Ok(dir)
}

/// How much LS Code may do without asking first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Ask before every file change and every command.
    #[default]
    Ask,
    /// Change files inside the project without asking; still ask before commands.
    AutoEdit,
    /// Never ask. For containers and throwaway machines.
    Full,
    /// Read and plan only: no file changes, no commands.
    Plan,
}

impl PermissionMode {
    pub const ALL: [PermissionMode; 4] = [PermissionMode::Ask, PermissionMode::AutoEdit, PermissionMode::Full, PermissionMode::Plan];

    pub fn from_arg(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(PermissionMode::Ask),
            "auto-edit" | "autoedit" | "auto" => Some(PermissionMode::AutoEdit),
            "full" | "full-access" | "full access" => Some(PermissionMode::Full),
            "plan" => Some(PermissionMode::Plan),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Ask => "ask",
            PermissionMode::AutoEdit => "auto-edit",
            PermissionMode::Full => "full access",
            PermissionMode::Plan => "plan",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            PermissionMode::Ask => "Asks before every file change and every command",
            PermissionMode::AutoEdit => "Edits files in this project freely, asks before commands",
            PermissionMode::Full => "Never asks, about anything. Only for machines you can afford to break",
            PermissionMode::Plan => "Reads and plans only. No file changes, no commands",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    /// Model slugs per role. None = the default the server suggests.
    #[serde(default)]
    pub model_main: Option<String>,
    #[serde(default)]
    pub model_fast: Option<String>,
    #[serde(default)]
    pub model_judge: Option<String>,
    /// The model subagents run on: the research subagents of the `task` tool and the coding workers of
    /// `delegate`. None = LS Code chooses (the fast model for research, the working model for workers).
    #[serde(default)]
    pub model_subagent: Option<String>,
    /// Reasoning effort for subagents and for the judge. None = the model's default. A level the model
    /// in use does not have is left out of the request.
    #[serde(default)]
    pub effort_subagent: Option<String>,
    #[serde(default)]
    pub effort_judge: Option<String>,
    /// Reasoning effort for the main model. None = the model's default.
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// Stop a task when it has cost this much (USD). None = no budget.
    #[serde(default)]
    pub task_budget_usd: Option<f64>,
    /// Goal mode: how many times the judge may send the work back before LS Code stops and asks. None = 8.
    #[serde(default)]
    pub goal_max_rounds: Option<u32>,
    /// How freely the model picks its words, 0 to 2. None leaves it to the model's own default.
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Goal mode: how many steps (reads, searches, commands) the judge may take in one check. None = 100.
    #[serde(default)]
    pub judge_max_steps: Option<u32>,
    /// Goal mode: how many times the judge may put questions to the worker before it starts checking. None = 2.
    #[serde(default)]
    pub judge_questions: Option<u32>,
    /// How many steps a research subagent may take on one question. None = 40.
    #[serde(default)]
    pub subagent_max_steps: Option<u32>,
    /// Let the user's dashboard watch and control sessions on this computer.
    #[serde(default)]
    pub remote_enabled: bool,
    /// The user's proxy (http://, https://, socks5:// or socks5h://). How it is used is `proxy_mode`.
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub proxy_mode: ProxyMode,
    /// The secret firewall: keys and passwords found in files and output are hidden from the model.
    /// Off unless the user switches it on.
    #[serde(default)]
    pub secrets_hidden: bool,
    /// Let the fast model take the tasks it judges simple, and keep the main model for the rest.
    #[serde(default)]
    pub auto_route: bool,
    /// Keep final replies as short and scannable as possible after completing work (off by default).
    #[serde(default)]
    pub short_replies: bool,
    /// Skills the user switched off. They are not offered to the model.
    #[serde(default)]
    pub disabled_skills: Vec<String>,
    /// Skills the user switched on that are off unless asked for (see skills::DEFAULT_ON).
    #[serde(default)]
    pub enabled_skills: Vec<String>,
    /// Do not make room in a long conversation by itself; wait for /compact (or for the model's limit).
    #[serde(default)]
    pub compact_off: bool,
    /// Disable automatic executable completion checks (LSP errors + detected build/test check)
    /// when code was edited in a turn. On by default.
    #[serde(default)]
    pub verify_on_finish_off: bool,
    /// How full the model's limit may get, in percent, before room is made. None = 80.
    #[serde(default)]
    pub compact_at: Option<u32>,
    /// MCP servers that are off in this session, whatever the saved list says now.
    #[serde(default)]
    pub mcp_off: Vec<String>,
    /// MCP servers that are on in this session, whatever the saved list says now. A session notes
    /// every server one way or the other when it starts, so a later change of the saved list (made
    /// in another terminal, for the sessions still to come) does not reach into it.
    #[serde(default)]
    pub mcp_on: Vec<String>,
    /// No sounds: not when the AI asks something, needs a yes, or finishes.
    #[serde(default)]
    pub sounds_off: bool,
    /// The terminal screen's colours: "dark" or "light", for the background of the terminal it is
    /// drawn in. None = auto (what the terminal says about itself, else dark). `LSCODE_THEME`
    /// overrides it in one terminal. See tui/theme.rs.
    #[serde(default)]
    pub tui_theme: Option<String>,
    /// The guard is off: in ask and auto-edit, commands that delete outside the project, drop
    /// data, rewrite git history and the like are asked about like any other step, and "always"
    /// covers them. (With full access nothing is asked, whatever this says.)
    #[serde(default)]
    pub guard_off: bool,
    /// A newer LS Code is not installed by itself; the user is told and types /update.
    #[serde(default)]
    pub auto_update_off: bool,
    /// Browser work happens in LS Code's own browser window, not in the user's own Chrome.
    #[serde(default)]
    pub browser_own: bool,
    /// Set: browser steps that type a password, a one-time code or payment details, press a button
    /// that pays, orders or closes an account, or give a site a file from outside the project or
    /// with secrets in it, run without being held for a yes. Not set by default, so those steps
    /// wait for the user's yes (with nobody there they are not done) until "Hold sensitive browser
    /// steps" is switched off. A file of keys or passwords still waits while the guard is on. With
    /// full access nothing is held either way.
    #[serde(default)]
    pub browser_sensitive_off: bool,
    /// No pointer in the browser. Unless this is set, a pointer in the AI's colour glides to what
    /// it clicks and pages scroll smoothly, in a tab the user is looking at. A tab in the
    /// background is worked at full speed either way.
    #[serde(default)]
    pub browser_pointer_off: bool,
    /// Each AI works in a browser window of its own (the same browser, the same sign-ins), so
    /// several can be watched side by side. Off: they share one window, each in its own tabs.
    #[serde(default)]
    pub browser_windows: bool,
    /// Set for a worker's own engine (never saved): a worker does not start workers of its own.
    #[serde(skip)]
    pub worker: bool,
    /// Set for a session that runs one task and is gone (`-p`, a scheduled task; never saved). Nothing
    /// can wake it later, so it is not offered timers, and nobody is there to approve a schedule.
    #[serde(skip)]
    pub one_shot: bool,
    /// Set for a `-p` run (never saved): one task, asked for just now by a person or their script at
    /// the command line. Unlike a scheduled task or a robot's turn, it may keep what it is told to
    /// remember for later sessions.
    #[serde(skip)]
    pub cli_run: bool,
    /// Set for the session of a crew's robot (never saved): which robot it is. It gets the board
    /// tool, and shares one browser window with the other robots.
    #[serde(skip)]
    pub seat: Option<crate::crew::Seat>,
    /// Ordered fallback models tried when the main model fails with a retryable/unavailable error.
    #[serde(skip)]
    pub fallback_models: Vec<String>,
    /// Minimal/safe execution mode (never saved): skips hooks, plugins, MCP, custom agents, skills, memory and rules.
    #[serde(skip)]
    pub safe_mode: bool,
    /// When true (never saved), never writes the session transcript to disk.
    #[serde(skip)]
    pub no_persist: bool,
    /// When true (never saved), defers secondary built-in tools behind `tool_search`.
    #[serde(skip)]
    pub compact_tools: bool,
    /// Optional explicit allowlist of tool names (`--tools`; empty list disables all tools).
    #[serde(skip)]
    pub tools_only: Option<Vec<String>>,
    /// Tool names excluded from this session (`--disallowed-tools`).
    #[serde(skip)]
    pub tools_deny: Vec<String>,
    /// Tool names/patterns auto-approved for this session (`--allowed-tools`).
    #[serde(skip)]
    pub tools_auto_allow: Vec<String>,
    /// Optional full replacement system prompt (`--system-prompt`).
    #[serde(skip)]
    pub system_prompt_override: Option<String>,
    /// Optional text appended to the system prompt (`--append-system-prompt`).
    #[serde(skip)]
    pub system_prompt_append: Option<String>,
    /// Optional explicit auto-compaction trigger in tokens (`--autocompact <tokens>`).
    #[serde(skip)]
    pub compact_at_tokens: Option<u64>,
    /// Maximum nesting depth for research subagents (`task` inside `task`, default 2).
    #[serde(skip)]
    pub subagent_max_depth: Option<u8>,
}

/// When the saved proxy is used. It only ever applies inside LS Code: its own connections and the
/// commands it starts. Nothing about the computer's own network settings is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyMode {
    /// Everything goes through it: LS Code's own traffic and every command the AI runs.
    #[default]
    Always,
    /// Nothing goes through it unless the AI asks for it on a particular command.
    WhenNeeded,
    /// Saved but not used.
    Off,
}

impl ProxyMode {
    pub fn label(self) -> &'static str {
        match self {
            ProxyMode::Always => "always",
            ProxyMode::WhenNeeded => "when needed",
            ProxyMode::Off => "off",
        }
    }
}

/// The proxy address saved for this computer. There is one, shared; whether it is used is each session's own choice.
pub fn proxy_address() -> Option<String> {
    Settings::load().proxy.map(|p| p.trim().to_string()).filter(|p| !p.is_empty())
}

/// The saved proxy as one session uses it. None when that session has it off or no address is saved.
/// The address is read fresh, so a new one applies from the next command on.
pub fn proxy_with(mode: ProxyMode) -> Option<(String, ProxyMode)> {
    if mode == ProxyMode::Off {
        return None;
    }
    proxy_address().map(|p| (p, mode))
}

/// The proxy a command should run behind in a session with this mode: always in "always" mode, or
/// when the AI asked for it in "when needed" mode.
pub fn proxy_for_command(mode: ProxyMode, asked: bool) -> Option<String> {
    match proxy_with(mode)? {
        (p, ProxyMode::Always) => Some(p),
        (p, ProxyMode::WhenNeeded) if asked => Some(p),
        _ => None,
    }
}

/// The environment that makes programs started by LS Code use the proxy. Most command-line tools read
/// these (curl, git, npm, pip, cargo, and many more). Addresses on this computer stay direct.
pub fn proxy_env(proxy: &str) -> Vec<(&'static str, String)> {
    let local = "localhost,127.0.0.1,::1".to_string();
    vec![
        ("HTTP_PROXY", proxy.to_string()),
        ("HTTPS_PROXY", proxy.to_string()),
        ("ALL_PROXY", proxy.to_string()),
        ("http_proxy", proxy.to_string()),
        ("https_proxy", proxy.to_string()),
        ("all_proxy", proxy.to_string()),
        ("NO_PROXY", local.clone()),
        ("no_proxy", local),
    ]
}

/// The proxy's password and full address, to be hidden in command output before the AI reads it.
pub fn proxy_secrets(proxy: &str) -> Vec<String> {
    let mut out = vec![proxy.to_string()];
    if let Ok(u) = reqwest::Url::parse(proxy) {
        if let Some(pw) = u.password().filter(|p| p.len() >= 4) {
            out.push(pw.to_string());
        }
    }
    out
}

/// Checks a proxy address the user typed. Returns it cleaned up, or what is wrong with it.
pub fn check_proxy(input: &str) -> Result<String, String> {
    let typed = input.trim();
    // Proxy sellers hand out "host:port" or "host:port:user:password"; those mean an http proxy.
    let parts: Vec<&str> = typed.split(':').collect();
    let converted = match (typed.contains("://"), parts.as_slice()) {
        (false, [host, port]) if port.parse::<u16>().is_ok() => format!("http://{host}:{port}"),
        (false, [host, port, user, password]) if port.parse::<u16>().is_ok() => format!("http://{user}:{password}@{host}:{port}"),
        _ => typed.to_string(),
    };
    let p = converted.as_str();
    if !["http://", "https://", "socks5://", "socks5h://"].iter().any(|s| p.starts_with(s)) {
        return Err("Give the proxy as host:port, host:port:user:password, or a full address starting with http://, https://, socks5:// or socks5h://, for example socks5://user:password@127.0.0.1:1080.".to_string());
    }
    reqwest::Proxy::all(p).map_err(|_| "That proxy address is not valid.".to_string())?;
    Ok(p.to_string())
}

/// The proxy address with any password hidden, for showing on screen.
pub fn mask_proxy(p: &str) -> String {
    let p = p.trim();
    let start = p.find("://").map_or(0, |s| s + 3);
    if let Some(at) = p.rfind('@').filter(|at| *at >= start) {
        return match p[start..at].split_once(':') {
            Some((user, _)) => format!("{}{}:****{}", &p[..start], user, &p[at..]),
            None => p.to_string(),
        };
    }
    // An address written into the file by hand the way proxy sellers give it: host:port:user:password.
    let parts: Vec<&str> = p.split(':').collect();
    if start == 0 && parts.len() >= 4 {
        return format!("{}:****@{}:{}", parts[2], parts[0], parts[1]);
    }
    p.to_string()
}

#[cfg(test)]
mod mask_tests {
    use super::mask_proxy;

    #[test]
    fn a_proxy_password_is_hidden_however_the_address_is_written() {
        assert_eq!(mask_proxy("http://sam:hunter2@10.0.0.5:8080"), "http://sam:****@10.0.0.5:8080");
        assert_eq!(mask_proxy("socks5://sam:p@ss@host:1080"), "socks5://sam:****@host:1080");
        assert_eq!(mask_proxy("sam:hunter2@10.0.0.5:8080"), "sam:****@10.0.0.5:8080");
        assert_eq!(mask_proxy("10.0.0.5:8080:sam:hunter2"), "sam:****@10.0.0.5:8080");
        assert_eq!(mask_proxy("10.0.0.5:8080:sam:hun:ter2"), "sam:****@10.0.0.5:8080");
        assert_eq!(mask_proxy("http://10.0.0.5:8080"), "http://10.0.0.5:8080");
        assert_eq!(mask_proxy("10.0.0.5:8080"), "10.0.0.5:8080");
    }
}

/// The effective proxy address applied to LS Code's own HTTP clients (only used in "always" mode).
pub fn effective_http_proxy(mode: ProxyMode) -> Option<String> {
    match proxy_with(mode) {
        Some((p, ProxyMode::Always)) => Some(p),
        _ => None,
    }
}

/// A client builder for what belongs to the computer (updates, remote control, channels): it follows
/// the proxy choice that new sessions start with.
pub fn http_client() -> reqwest::ClientBuilder {
    http_client_for(Settings::load().proxy_mode)
}

/// A client builder for one session, following that session's choice about the proxy.
pub fn http_client_for(mode: ProxyMode) -> reqwest::ClientBuilder {
    let mut b = reqwest::Client::builder()
        .user_agent(format!("lscode/{}", env!("CARGO_PKG_VERSION")))
        .tcp_nodelay(true)
        .pool_idle_timeout(Some(Duration::from_secs(90)));
    // LS Code's own connections use the proxy only in "always" mode.
    if let Some(p) = effective_http_proxy(mode) {
        if let Ok(proxy) = reqwest::Proxy::all(&p) {
            // Addresses on this computer (a local MCP server, a development site) are never sent out to a proxy.
            b = b.proxy(proxy.no_proxy(reqwest::NoProxy::from_string("localhost,127.0.0.1,::1")));
        }
    }
    b
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct HttpClientKey {
    proxy: Option<String>,
    connect_secs: u64,
    read_secs: Option<u64>,
    total_secs: Option<u64>,
}

static HTTP_CLIENTS: LazyLock<Mutex<HashMap<HttpClientKey, reqwest::Client>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Returns a pooled `reqwest::Client` cached by effective proxy and timeouts so HTTP/2 and TLS
/// sessions are reused across sessions, subagents, provider fetches, and background tasks.
pub fn http_client_cached(mode: ProxyMode, connect_secs: u64, read_secs: Option<u64>, total_secs: Option<u64>) -> Result<reqwest::Client, reqwest::Error> {
    let key = HttpClientKey { proxy: effective_http_proxy(mode), connect_secs, read_secs, total_secs };
    if let Ok(map) = HTTP_CLIENTS.lock() {
        if let Some(client) = map.get(&key) {
            return Ok(client.clone());
        }
    }
    let mut b = http_client_for(mode).connect_timeout(Duration::from_secs(connect_secs));
    if let Some(r) = read_secs {
        b = b.read_timeout(Duration::from_secs(r));
    }
    if let Some(t) = total_secs {
        b = b.timeout(Duration::from_secs(t));
    }
    let client = b.build()?;
    if let Ok(mut map) = HTTP_CLIENTS.lock() {
        if map.len() >= 16 {
            map.clear();
        }
        map.insert(key, client.clone());
    }
    Ok(client)
}

/// The longest list of names (skills, MCP servers) and the longest name a session's settings may carry.
const MAX_NAMES: usize = 300;
const MAX_NAME_LEN: usize = 80;

/// Settings belong to a session. Each terminal has its own: changing the model, the temperature, a
/// limit, a skill or an MCP server in one never touches another, nor a session running in the
/// background. `settings.json` holds only what a NEW session starts with, and it changes only when
/// the user says "use these for new sessions".
///
/// Two things are facts about the computer, not about a session, and stay shared: the proxy's
/// address (with its password), and whether the dashboard may control this computer. Whether the
/// proxy is USED is a session's own choice, like everything else.
impl Settings {
    /// What belongs to one session: everything except the computer's own (the proxy's address, remote
    /// control). This is what is shown to screens and kept in a saved session, so a proxy password
    /// never travels with either. Whether the proxy is used does travel: that is the session's choice.
    pub fn session_part(&self) -> Settings {
        Settings { proxy: None, remote_enabled: false, ..self.clone() }
    }

    /// Takes over a session's settings while keeping the computer's own.
    pub fn adopt_session(&mut self, from: &Settings) {
        let kept = (self.proxy.take(), self.remote_enabled, self.worker, self.one_shot, self.cli_run);
        *self = from.clone();
        (self.proxy, self.remote_enabled, self.worker, self.one_shot, self.cli_run) = kept;
    }

    /// Changes one thing in the shared file and nothing else, reading it fresh first, so a screen
    /// with an older picture of the file cannot write that picture back over someone else's change.
    pub fn update_file(change: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut file = Settings::load();
        change(&mut file);
        file.save()
    }

    /// What a new session starts with. With no proxy address saved, the proxy is off for it, so
    /// saving an address later in one terminal does not switch the proxy on in the others.
    pub fn for_new_session() -> Settings {
        let mut s = Settings::load();
        if s.proxy.as_deref().map(str::trim).unwrap_or("").is_empty() {
            s.proxy_mode = ProxyMode::Off;
        }
        s.pin_mcp(&crate::mcp::McpConfig::load());
        s
    }

    /// Notes, for every saved server this session has no word on yet, whether it is on or off right
    /// now. From then on the session has its own answer for each, and the saved list can change for
    /// new sessions without changing this one.
    pub fn pin_mcp(&mut self, saved: &crate::mcp::McpConfig) {
        for (name, server) in &saved.servers {
            if !self.mcp_off.contains(name) && !self.mcp_on.contains(name) {
                if server.disabled { &mut self.mcp_off } else { &mut self.mcp_on }.push(name.clone());
            }
        }
        self.mcp_off.sort();
        self.mcp_on.sort();
    }

    /// Makes these settings what new sessions start with.
    pub fn save_as_default(&self) -> Result<()> {
        let mut file = self.clone();
        file.worker = false;
        file.one_shot = false;
        file.cli_run = false;
        // Which servers new sessions start with is kept in the saved list of servers itself.
        let mut servers = crate::mcp::McpConfig::read().map_err(anyhow::Error::msg)?;
        let mut changed = false;
        for (name, server) in servers.servers.iter_mut() {
            let off = self.mcp_is_off(name, server.disabled);
            changed |= off != server.disabled;
            server.disabled = off;
        }
        if changed {
            servers.save()?;
        }
        file.mcp_off.clear();
        file.mcp_on.clear();
        file.save()
    }

    /// The user changed something in a session: `before` is how the session was, `after` how it is
    /// now. Each thing that changed becomes what new sessions start with, too, so a choice made once
    /// does not have to be made again in every new terminal. Only the changed things are written,
    /// each on its own: sessions that are open keep what they have, and a saved session comes back
    /// with what it had.
    ///
    /// Two changes are never carried over by themselves, because they take a protection away:
    /// switching to full access, and switching the secret firewall off. Those stay with the session
    /// they were made in unless the user says "use these for new sessions". Switching either back
    /// to the safer side is carried over like everything else.
    pub fn remember_changes(before: &Settings, after: &Settings) -> Result<Vec<&'static str>> {
        let (was, now) = (serde_json::to_value(before.session_part())?, serde_json::to_value(after.session_part())?);
        let (Some(was), Some(now)) = (was.as_object(), now.as_object()) else { return Ok(Vec::new()) };
        let mut held_back = Vec::new();
        let mut changed: Vec<(String, serde_json::Value)> = Vec::new();
        for (key, value) in now {
            if was.get(key) == Some(value) {
                continue;
            }
            match key.as_str() {
                // Servers are remembered in the saved list of servers, where the change was made.
                "mcp_off" | "mcp_on" => {}
                "permission_mode" if after.permission_mode == PermissionMode::Full => held_back.push("full access"),
                "guard_off" if after.guard_off => held_back.push("the guard being off"),
                _ => changed.push((key.clone(), value.clone())),
            }
        }
        if changed.is_empty() {
            return Ok(held_back);
        }
        let file = Settings::load();
        let mut whole = serde_json::to_value(&file)?;
        if let Some(map) = whole.as_object_mut() {
            for (key, value) in changed {
                map.insert(key, value);
            }
        }
        let mut next: Settings = serde_json::from_value(whole)?;
        // The computer's own are never taken from a session.
        (next.proxy, next.remote_enabled) = (file.proxy, file.remote_enabled);
        next.save()?;
        Ok(held_back)
    }

    /// Settings that arrived from a screen or a saved file, with every value put inside its allowed
    /// range. Nothing here is trusted as it comes: a number out of range falls back to its default,
    /// and names are cut to a sane length and count.
    pub fn cleaned(mut self) -> Settings {
        self.temperature = self.temperature();
        for l in LIMITS {
            let now = self.limit(l.key);
            if let Some(slot) = self.limit_slot(l.key) {
                if slot.is_some() {
                    *slot = Some(now);
                }
            }
        }
        self.task_budget_usd = self.task_budget_usd.filter(|b| b.is_finite() && *b > 0.0 && *b < 1_000_000.0);
        // Only "dark" and "light" are choices; anything else is auto.
        self.tui_theme = self.tui_theme.as_deref().map(|t| t.trim().to_ascii_lowercase()).filter(|t| t == "dark" || t == "light");
        let name_ok = |n: &String| !n.is_empty() && n.len() <= MAX_NAME_LEN && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ' '));
        for list in [&mut self.disabled_skills, &mut self.enabled_skills, &mut self.mcp_off, &mut self.mcp_on] {
            list.retain(name_ok);
            list.sort();
            list.dedup();
            list.truncate(MAX_NAMES);
        }
        for model in [&mut self.model_main, &mut self.model_fast, &mut self.model_judge, &mut self.effort, &mut self.model_subagent, &mut self.effort_subagent, &mut self.effort_judge] {
            if model.as_ref().is_some_and(|m| m.is_empty() || m.len() > 160 || m.chars().any(|c| c.is_control())) {
                *model = None;
            }
        }
        self.worker = false;
        self.one_shot = false;
        self.cli_run = false;
        self
    }

    /// Whether an MCP server is off in this session. `saved_off` is what the saved list says.
    pub fn mcp_is_off(&self, name: &str, saved_off: bool) -> bool {
        if self.mcp_off.iter().any(|n| n == name) {
            return true;
        }
        if self.mcp_on.iter().any(|n| n == name) {
            return false;
        }
        if self.mcp_off.iter().any(|n| n == "*") {
            return true;
        }
        saved_off
    }

    /// Switches an MCP server on or off in this session. The session keeps its own word on it.
    pub fn set_mcp(&mut self, name: &str, off: bool) {
        self.mcp_off.retain(|n| n != name);
        self.mcp_on.retain(|n| n != name);
        if off { &mut self.mcp_off } else { &mut self.mcp_on }.push(name.to_string());
    }

    /// Whether this session's settings differ from the ones a new session would start with.
    pub fn differs_from_default(&self) -> bool {
        let saved = crate::mcp::McpConfig::load();
        let mut mine = self.session_part();
        mine.pin_mcp(&saved);
        // A server that is no longer saved is nobody's difference.
        for list in [&mut mine.mcp_off, &mut mine.mcp_on] {
            list.retain(|n| saved.servers.contains_key(n));
        }
        let mut usual = Settings::load();
        if usual.proxy.as_deref().map(str::trim).unwrap_or("").is_empty() {
            usual.proxy_mode = ProxyMode::Off;
        }
        usual.pin_mcp(&saved);
        let mut usual = usual.session_part();
        for list in [&mut usual.mcp_off, &mut usual.mcp_on] {
            list.retain(|n| saved.servers.contains_key(n));
        }
        serde_json::to_string(&mine).ok() != serde_json::to_string(&usual).ok()
    }
}

type FileStamp = Option<(SystemTime, u64)>;

fn file_stamp(path: &std::path::Path) -> FileStamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

static SETTINGS_CACHE: LazyLock<Mutex<HashMap<PathBuf, (FileStamp, Settings)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

impl Settings {
    fn path() -> PathBuf {
        home_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        let path = Self::path();
        #[cfg(test)]
        if TEST_HOME.with(|h| h.borrow().is_some()) {
            return std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        }
        let stamp = file_stamp(&path);
        if let Ok(cache) = SETTINGS_CACHE.lock() {
            if let Some((cached_stamp, cached)) = cache.get(&path) {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
        let loaded: Settings = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if let Ok(mut cache) = SETTINGS_CACHE.lock() {
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(path, (stamp, loaded.clone()));
        }
        loaded
    }

    pub fn save(&self) -> Result<()> {
        ensure_home()?;
        let path = Self::path();
        // Each program writes through a file of its own, so two terminals saving at the same moment do not trip over each other.
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("could not write {}", path.display()))?;
        let stamp = file_stamp(&path);
        if let Ok(mut cache) = SETTINGS_CACHE.lock() {
            cache.insert(path, (stamp, self.clone()));
        }
        Ok(())
    }
}

/// The limits a user can change in /settings: its key, name, what it means, default and allowed range.
pub struct Limit {
    pub key: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub default: u32,
    pub min: u32,
    pub max: u32,
}

pub const LIMITS: &[Limit] = &[
    Limit { key: "judge", name: "Judge steps", about: "steps (reads, searches, commands) the judge may take to check a goal once", default: 100, min: 10, max: 500 },
    Limit { key: "questions", name: "Judge questions", about: "times the judge may question the worker about its report before checking the project (0 = never ask)", default: 2, min: 0, max: 5 },
    Limit { key: "rounds", name: "Goal rounds", about: "times the judge may send the work back before LS Code stops and asks you", default: 8, min: 1, max: 50 },
    Limit { key: "compact", name: "Make room at", about: "percent of the model's limit at which old output is cleared and, if that is not enough, the older conversation is summarized", default: 80, min: 40, max: 95 },
    Limit { key: "research", name: "Research steps", about: "steps a research subagent may take on one question", default: 40, min: 10, max: 300 },
];

impl Settings {
    fn limit_slot(&mut self, key: &str) -> Option<&mut Option<u32>> {
        match key {
            "judge" => Some(&mut self.judge_max_steps),
            "questions" => Some(&mut self.judge_questions),
            "rounds" => Some(&mut self.goal_max_rounds),
            "research" => Some(&mut self.subagent_max_steps),
            "compact" => Some(&mut self.compact_at),
            _ => None,
        }
    }

    /// The temperature sent with requests, if one was set and is in range.
    pub fn temperature(&self) -> Option<f32> {
        self.temperature.filter(|t| t.is_finite() && (0.0..=2.0).contains(t))
    }

    /// Sets the temperature from what was typed. Blank, "off" or "default" hands it back to the model.
    pub fn set_temperature(&mut self, raw: &str) -> Result<Option<f32>, String> {
        let raw = raw.trim().to_lowercase();
        let value = if raw.is_empty() || raw == "off" || raw == "default" || raw == "none" {
            None
        } else {
            match raw.parse::<f32>() {
                Ok(v) if v.is_finite() && (0.0..=2.0).contains(&v) => Some((v * 100.0).round() / 100.0),
                _ => return Err("Temperature is a number from 0 to 2, for example 0.2 or 1. Leave it blank for the model's default.".to_string()),
            }
        };
        self.temperature = value;
        Ok(value)
    }

    /// The value in force for a limit: what was set, kept inside its range, or its default.
    pub fn limit(&self, key: &str) -> u32 {
        let Some(l) = LIMITS.iter().find(|l| l.key == key) else { return 0 };
        let set = match key {
            "judge" => self.judge_max_steps,
            "questions" => self.judge_questions,
            "rounds" => self.goal_max_rounds,
            "research" => self.subagent_max_steps,
            "compact" => self.compact_at,
            _ => None,
        };
        set.unwrap_or(l.default).clamp(l.min, l.max)
    }

    /// Sets a limit; None puts it back to its default. Says why when the number is out of range.
    pub fn set_limit(&mut self, key: &str, value: Option<u32>) -> Result<(), String> {
        let l = LIMITS.iter().find(|l| l.key == key).ok_or("There is no such limit.")?;
        if let Some(v) = value {
            if v < l.min || v > l.max {
                return Err(format!("{} is a whole number from {} to {}.", l.name, l.min, l.max));
            }
        }
        if let Some(slot) = self.limit_slot(key) {
            *slot = value;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_carries_everything_but_the_computers_own_settings() {
        let mine = Settings {
            temperature: Some(0.2),
            model_judge: Some("ls-ultra".into()),
            disabled_skills: vec!["plan".into()],
            proxy: Some("socks5://user:hunter2pw@10.0.0.1:1080".into()),
            proxy_mode: ProxyMode::WhenNeeded,
            remote_enabled: true,
            ..Settings::default()
        };
        let part = mine.session_part();
        assert_eq!((part.temperature, part.model_judge.as_deref(), part.disabled_skills.len()), (Some(0.2), Some("ls-ultra"), 1));
        // The address stays behind; whether the proxy is used goes with the session.
        assert!(part.proxy.is_none() && part.proxy_mode == ProxyMode::WhenNeeded && !part.remote_enabled);
        // What is saved with a session or shown to a screen has no proxy password in it.
        assert!(!serde_json::to_string(&part).unwrap().contains("hunter2pw"));

        // Taking over another session's settings leaves this computer's own alone.
        let mut screen = mine.clone();
        screen.adopt_session(&Settings { temperature: Some(1.5), auto_route: true, proxy_mode: ProxyMode::Off, ..Settings::default() });
        assert_eq!((screen.temperature, screen.auto_route, screen.model_judge.clone()), (Some(1.5), true, None));
        // It keeps the computer's address and takes the session's choice of whether to use it.
        assert!(screen.proxy.as_deref() == Some("socks5://user:hunter2pw@10.0.0.1:1080") && screen.proxy_mode == ProxyMode::Off && screen.remote_enabled);
    }

    #[test]
    fn settings_from_outside_are_put_inside_their_ranges() {
        let wild = Settings {
            temperature: Some(9.0),
            judge_max_steps: Some(1_000_000),
            judge_questions: Some(99),
            goal_max_rounds: Some(0),
            task_budget_usd: Some(f64::NAN),
            model_judge: Some("x".repeat(500)),
            model_fast: Some("ls-lite".into()),
            disabled_skills: vec!["plan".into(), "plan".into(), "bad\nname".into(), "y".repeat(200), String::new()],
            mcp_off: (0..1000).map(|i| format!("server-{i}")).collect(),
            worker: true,
            tui_theme: Some("solarized\n".into()),
            ..Settings::default()
        }
        .cleaned();
        assert_eq!(wild.tui_theme, None, "an unknown colour scheme is auto");
        assert_eq!(Settings { tui_theme: Some(" Light ".into()), ..Settings::default() }.cleaned().tui_theme.as_deref(), Some("light"));
        assert_eq!(wild.temperature, None);
        assert_eq!((wild.limit("judge"), wild.limit("questions"), wild.limit("rounds")), (500, 5, 1));
        assert_eq!((wild.judge_max_steps, wild.judge_questions, wild.goal_max_rounds), (Some(500), Some(5), Some(1)));
        assert!(wild.task_budget_usd.is_none() && wild.model_judge.is_none() && wild.model_fast.as_deref() == Some("ls-lite"));
        assert_eq!(wild.disabled_skills, vec!["plan".to_string()]);
        assert_eq!(wild.mcp_off.len(), MAX_NAMES);
        // Nobody can make a session believe it is a worker by sending it settings.
        assert!(!wild.worker);
        // A limit that was never set stays "the default", so a later change of the default reaches it.
        assert!(Settings::default().cleaned().judge_max_steps.is_none());
    }

    #[test]
    fn a_server_is_on_or_off_for_one_session_against_the_saved_list() {
        let mut s = Settings::default();
        // Saved as on: off in this session.
        assert!(!s.mcp_is_off("github", false));
        s.set_mcp("github", true);
        assert!(s.mcp_is_off("github", false) && s.mcp_off == vec!["github".to_string()]);
        // Switched back: the session keeps its own word, so a later change of the saved list does not reach it.
        s.set_mcp("github", false);
        assert!(!s.mcp_is_off("github", true) && s.mcp_off.is_empty() && s.mcp_on == vec!["github".to_string()]);
        // Saved as off: on in this session.
        s.set_mcp("browser", false);
        assert!(!s.mcp_is_off("browser", true) && s.mcp_on.contains(&"browser".to_string()));
        // A session with no word of its own on a server follows the saved list.
        let other = Settings::default();
        assert!(other.mcp_is_off("browser", true) && !other.mcp_is_off("github", false));
    }

    #[test]
    fn a_session_notes_every_server_when_it_starts_and_then_keeps_its_own_answer() {
        use crate::mcp::{McpConfig, parse_target};
        let server = |off: bool| {
            let mut s = parse_target(&["https://example.com/mcp".to_string()]).unwrap();
            s.disabled = off;
            s
        };
        let mut saved = McpConfig::default();
        saved.servers.insert("docs".into(), server(false));
        saved.servers.insert("browser".into(), server(true));
        let mut session = Settings::default();
        session.pin_mcp(&saved);
        assert_eq!((session.mcp_on.clone(), session.mcp_off.clone()), (vec!["docs".to_string()], vec!["browser".to_string()]));
        // Another terminal turns "docs" off for the sessions to come: this one still has it on.
        saved.servers.insert("docs".into(), server(true));
        assert!(!session.mcp_is_off("docs", true));
        // What the session already decided is not overwritten by noting again, and a server added later is noted as it is.
        session.set_mcp("browser", false);
        saved.servers.insert("issues".into(), server(false));
        session.pin_mcp(&saved);
        assert!(!session.mcp_is_off("browser", true) && !session.mcp_is_off("docs", true) && session.mcp_on.contains(&"issues".to_string()));
    }

    #[test]
    fn short_replies_defaults_off_and_remembers_when_enabled_or_disabled() {
        let dir = std::env::temp_dir().join(format!("lscode_short_replies_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));

        // Off by default on fresh config.
        let initial = Settings::for_new_session();
        assert!(!initial.short_replies, "short_replies must default to off");

        // Enabling it persists to disk and stays enabled for new sessions.
        let mut enabled = initial.clone();
        enabled.short_replies = true;
        let held = Settings::remember_changes(&initial, &enabled).unwrap();
        assert!(held.is_empty());
        assert!(Settings::for_new_session().short_replies, "short_replies must stay enabled across new sessions");

        // Disabling it persists to disk and stays disabled for new sessions.
        let mut disabled = enabled.clone();
        disabled.short_replies = false;
        let held = Settings::remember_changes(&enabled, &disabled).unwrap();
        assert!(held.is_empty());
        assert!(!Settings::for_new_session().short_replies, "short_replies must stay disabled once turned off");

        TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
