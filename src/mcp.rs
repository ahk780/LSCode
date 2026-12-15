//! MCP servers: extra tools the user plugs in.
//!
//! A server is either a program LS Code starts and talks to over its standard input and output, or
//! an address it posts to. Both speak JSON-RPC. Servers are listed in `~/.lscode/mcp.json` and
//! managed with `/mcp` inside the app or `lscode mcp` on the command line.

use crate::proc::Quiet;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::api::{ToolDef, VERSION};
use crate::mcp_auth::{Token, shown};
use crate::settings::{ensure_home, home_dir};
use crate::tools::ToolOutput;

/// The newest version of the protocol that works by introduction ("initialize"); a server answers
/// with the version it will speak, which may be an older one.
const PROTOCOL: &str = "2025-11-25";
/// The versions a server may choose when it is introduced to. One that answers with anything else
/// is speaking something this LS Code was not written for.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The version that works without an introduction: every request says who is asking. A server
/// that refuses "initialize" is spoken to this way.
const MODERN: &str = "2026-07-28";
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// A program gets longer: the first start of an `npx` or `uvx` server downloads it.
const STDIO_START_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_RESULT_CHARS: usize = 40_000;
const MAX_SSE_RECONNECTS: usize = 16;
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// A picture a tool sends back, as base64 text: about 5 MB of picture.
const MAX_IMAGE_CHARS: usize = 7_000_000;
const MAX_TOOLS: usize = 300;
/// The longest name a tool may have, by the specification.
const MAX_TOOL_NAME: usize = 128;

/// Values that are written as text, a number or yes/no in the file (`"PORT": 3000`), all taken as text.
fn plain_values<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    use serde::de::Error;
    let given: Option<BTreeMap<String, Value>> = Deserialize::deserialize(d)?;
    given
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| match v {
            Value::String(s) => Ok((k, s)),
            Value::Number(n) => Ok((k, n.to_string())),
            Value::Bool(b) => Ok((k, b.to_string())),
            _ => Err(D::Error::custom(format!("\"{k}\" must be text, a number, or true/false"))),
        })
        .collect()
}

/// What the maker of a server gave the user for signing in, when LS Code cannot introduce itself there.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OAuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// The port on this computer the sign-in comes back to, when the server only takes one it was told of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// Whatever else is written there, kept as it is.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    /// A program to start, with its arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, deserialize_with = "plain_values", skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Or an address to post to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, deserialize_with = "plain_values", skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Specific tool names on this server to exclude from LLM requests (saves context tokens).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// The folder a program is started in. The project's folder when not given; a relative one is
    /// taken from the project's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// For a server on the web that needs LS Code set up with it by hand before signing in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthConfig>,
    /// What other tools write about a server and LS Code does not use ("type", "timeout", ...). It
    /// is kept, so a file shared with another tool is not made poorer by LS Code saving it.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpConfig {
    /// `mcpServers` is accepted too (see `parse`), so a file written for another tool can be copied in as it is.
    #[serde(default)]
    pub servers: BTreeMap<String, ServerConfig>,
    /// Default servers already offered to this user, so one they removed is not added again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
    /// Anything else in the file, kept as it is.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A well-known server that can be added by name.
pub struct CatalogEntry {
    pub name: &'static str,
    pub category: &'static str,
    pub about: &'static str,
    /// What the user needs to have, in a few words. Empty when nothing.
    pub needs: &'static str,
    /// The command line or address. `{key}` is replaced by what the user gives after the name.
    pub target: &'static [&'static str],
    /// A header for servers on the web that want a token, as (name, value with `{key}`).
    pub header: Option<(&'static str, &'static str)>,
    /// Added for every new user.
    pub default: bool,
}

pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        name: "context7",
        category: "Docs & Search",
        about: "Current documentation and code examples for libraries and frameworks, so the AI does not rely on what it remembers",
        needs: "",
        target: &["https://mcp.context7.com/mcp"],
        header: None,
        default: true,
    },
    CatalogEntry {
        name: "github",
        category: "Code & Security",
        about: "GitHub itself: issues, pull requests, reviews, workflow runs, code search across repositories",
        needs: "a GitHub personal access token",
        target: &["https://api.githubcopilot.com/mcp/"],
        header: Some(("Authorization", "Bearer {key}")),
        default: false,
    },
    CatalogEntry {
        name: "semgrep",
        category: "Code & Security",
        about: "Scan the project's code for security issues with Semgrep: scan a file or a folder, read the findings, run a custom rule",
        needs: "Semgrep 1.137 or newer on this computer: pipx install semgrep, or uv tool install semgrep (https://semgrep.dev/docs/getting-started)",
        // The server is part of Semgrep itself since 1.137 (the separate semgrep-mcp package was
        // retired in 2025). It scans inside the project folder, which is where LS Code starts it.
        // To pass a Semgrep AppSec token, the user adds SEMGREP_APP_TOKEN to "env" in mcp.json.
        target: &["semgrep", "mcp"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "playwright",
        category: "Browser & Testing",
        about: "A separate, empty browser driven through Playwright. LS Code already has a browser of its own built in, with your extensions and sign-ins; add this only if you want Playwright itself",
        needs: "Node.js 20 or newer",
        target: &["npx", "-y", "@playwright/mcp@latest"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "chrome-devtools",
        category: "Browser & Testing",
        about: "Chrome's developer tools for the AI: console messages, network requests, performance traces of a live page",
        needs: "Node.js 22 or newer, and Chrome",
        target: &["npx", "-y", "chrome-devtools-mcp@latest"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "firecrawl",
        category: "Docs & Search",
        about: "Crawl and scrape whole sites into clean text, beyond reading one page at a time",
        needs: "Node.js 22 or newer, and a Firecrawl API key",
        target: &["FIRECRAWL_API_KEY={key}", "npx", "-y", "firecrawl-mcp"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "fetch",
        category: "Docs & Search",
        about: "Fetch web pages and convert HTML into clean Markdown for reading docs and API specs",
        needs: "uv (uvx)",
        target: &["uvx", "mcp-server-fetch"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "sequential-thinking",
        category: "Productivity & Data",
        about: "A scratchpad for working through a hard problem step by step, revising as it goes",
        needs: "Node.js 24 or newer",
        target: &["npx", "-y", "@modelcontextprotocol/server-sequential-thinking"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "memory",
        category: "Productivity & Data",
        about: "Persistent local knowledge-graph memory for entities, decisions, and architecture relations",
        needs: "Node.js 20 or newer",
        target: &["npx", "-y", "@modelcontextprotocol/server-memory"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "filesystem",
        category: "Code & Security",
        about: "Official MCP filesystem server scoped to the current project folder",
        needs: "Node.js 20 or newer",
        target: &["npx", "-y", "@modelcontextprotocol/server-filesystem", "."],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "supabase",
        category: "Productivity & Data",
        about: "Manage Supabase projects, Postgres schemas, Edge Functions, logs, and migrations (signs in via browser)",
        needs: "",
        target: &["https://mcp.supabase.com/mcp"],
        header: None,
        default: false,
    },
    CatalogEntry {
        name: "linear",
        category: "Productivity & Data",
        about: "Read and update Linear issues, cycles, teams, and project roadmaps (signs in via browser)",
        needs: "",
        target: &["https://mcp.linear.app/mcp"],
        header: None,
        default: false,
    },
];

/// Builds the server a catalog entry describes, checking that what it needs is there. `key` is the
/// token or key some of them take.
pub fn from_catalog(entry: &CatalogEntry, key: Option<&str>) -> Result<ServerConfig> {
    let wants_key = entry.target.iter().any(|t| t.contains("{key}")) || entry.header.is_some();
    let key = key.unwrap_or("").trim();
    if wants_key && key.is_empty() {
        bail!("{} needs {}.", entry.name, entry.needs);
    }
    let words: Vec<String> = entry.target.iter().map(|t| t.replace("{key}", key)).collect();
    let mut server = parse_target(&words)?;
    if let Some((header, value)) = entry.header {
        server.headers.insert(header.to_string(), value.replace("{key}", key));
    }
    Ok(server)
}

/// Adds a catalog server by name. `key` is the token or key some of them need.
pub fn install(name: &str, key: Option<&str>) -> Result<&'static CatalogEntry> {
    let Some(entry) = CATALOG.iter().find(|e| e.name == name) else { bail!("There is no \"{name}\" in the catalog. Type /mcp catalog to see it.") };
    let server = from_catalog(entry, key)?;
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    cfg.servers.insert(entry.name.to_string(), server);
    if !cfg.offered.iter().any(|o| o == entry.name) {
        cfg.offered.push(entry.name.to_string());
    }
    cfg.save()?;
    Ok(entry)
}

/// Gives a new user the default servers, once. Returns the ones just added.
pub fn add_defaults() -> Vec<&'static CatalogEntry> {
    if std::env::var_os("LSCODE_NO_DEFAULTS").is_some() {
        return Vec::new();
    }
    // A list that cannot be read is left alone until the user has mended it.
    let Ok(mut cfg) = McpConfig::read() else { return Vec::new() };
    let before = cfg.offered.len();
    let mut added = Vec::new();
    for entry in CATALOG.iter().filter(|e| e.default) {
        if cfg.offered.iter().any(|o| o == entry.name) {
            continue;
        }
        cfg.offered.push(entry.name.to_string());
        if !cfg.servers.contains_key(entry.name) {
            let words: Vec<String> = entry.target.iter().map(|t| t.to_string()).collect();
            if let Ok(server) = parse_target(&words) {
                cfg.servers.insert(entry.name.to_string(), server);
                added.push(entry);
            }
        }
    }
    if !added.is_empty() || cfg.offered.len() != before {
        let _ = cfg.save();
    }
    added
}

impl McpConfig {
    fn path() -> std::path::PathBuf {
        home_dir().join("mcp.json")
    }

    /// The saved list for showing and connecting. A file that cannot be read gives an empty list;
    /// anything that is about to write the file uses `read`, so a mistake in it is never written over.
    pub fn load() -> McpConfig {
        Self::read().unwrap_or_default()
    }

    /// The saved list, or what is wrong with the file. No file is an empty list.
    pub fn read() -> Result<McpConfig, String> {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(McpConfig::default()),
            Err(_) => Err("~/.lscode/mcp.json could not be opened. Nothing was changed.".to_string()),
        }
    }

    /// Reads the file's text. Notepad's invisible first character is passed over, and both names
    /// other tools use for the list ("servers" and "mcpServers") are taken.
    pub fn parse(text: &str) -> Result<McpConfig, String> {
        let text = text.trim_start_matches('\u{feff}').trim();
        if text.is_empty() {
            return Ok(McpConfig::default());
        }
        let mut whole: Value = serde_json::from_str(text).map_err(|e| format!("~/.lscode/mcp.json has a mistake on line {} (a missing or extra comma, quote or bracket). Fix it and try again; nothing was changed.", e.line()))?;
        let Some(map) = whole.as_object_mut() else { return Err("~/.lscode/mcp.json should hold a list of servers inside { }. Nothing was changed.".to_string()) };
        if let Some(Value::Object(theirs)) = map.remove("mcpServers") {
            let ours = map.entry("servers").or_insert_with(|| json!({}));
            if let Some(ours) = ours.as_object_mut() {
                for (name, server) in theirs {
                    ours.entry(name).or_insert(server);
                }
            }
        }
        serde_json::from_value(whole).map_err(|_| "~/.lscode/mcp.json is not in the shape LS Code reads: each server needs a \"command\" (with \"args\" as a list of words, and \"env\" as names with their values) or a \"url\" (with \"headers\" as names with their values). Fix it and try again; nothing was changed.".to_string())
    }

    pub fn save(&self) -> Result<()> {
        ensure_home()?;
        let path = Self::path();
        // The file can hold tokens for the servers, so only its owner may read it, from the moment it exists.
        crate::mcp_auth::write_private(&path, &serde_json::to_string_pretty(self)?).with_context(|| format!("could not write {} (is the disk full, or the folder read-only?)", path.display()))?;
        Ok(())
    }
}

impl McpConfig {
    /// The saved servers as one session uses them: each is on or off as that session chose.
    pub fn for_session(mut self, settings: &crate::settings::Settings) -> McpConfig {
        for (name, cfg) in self.servers.iter_mut() {
            cfg.disabled = settings.mcp_is_off(name, cfg.disabled);
        }
        self
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Splits what the user typed into words. Quotes keep words with spaces together ("C:\My Files"),
/// and a backslash is an ordinary character, as it is in a Windows path.
pub fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut open: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match open {
            Some(q) if c == q => open = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                open = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            None => word.push(c),
        }
    }
    if started || !word.is_empty() {
        words.push(word);
    }
    words
}

/// Builds a server entry from what the user typed after the name: an address, or a command line.
/// `KEY=value` words before the command become its environment.
pub fn parse_target(words: &[String]) -> Result<ServerConfig> {
    let Some(first) = words.first() else { bail!("Give a command to start the server, or its https:// address.") };
    if first.starts_with("http://") || first.starts_with("https://") {
        if words.len() > 1 {
            bail!("An address takes no extra words. Put headers in ~/.lscode/mcp.json if the server needs them.");
        }
        return Ok(ServerConfig { url: Some(first.clone()), ..Default::default() });
    }
    let mut env = BTreeMap::new();
    let mut rest = words;
    while let Some(w) = rest.first() {
        match w.split_once('=') {
            Some((k, v)) if !k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') => {
                env.insert(k.to_string(), v.to_string());
                rest = &rest[1..];
            }
            _ => break,
        }
    }
    let Some(command) = rest.first() else { bail!("After the settings, give the command that starts the server.") };
    Ok(ServerConfig { command: Some(command.clone()), args: rest[1..].to_vec(), env, ..Default::default() })
}

/// Adds (or replaces) a server in the saved list.
pub fn add_server(name: &str, words: &[String]) -> Result<()> {
    if !valid_name(name) {
        bail!("A server name uses letters, digits, - and _ (up to 32 characters).");
    }
    let server = parse_target(words)?;
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    cfg.servers.insert(name.to_string(), server);
    cfg.save()
}

/// Makes a server on or off for the sessions still to come. Sessions that are open, and saved ones,
/// each noted their own answer when they started and keep it.
pub fn set_default(name: &str, off: bool) -> Result<()> {
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    let Some(server) = cfg.servers.get_mut(name) else { bail!("There is no MCP server called {name}.") };
    if server.disabled != off {
        server.disabled = off;
        cfg.save()?;
    }
    // An older settings file may still carry its own word on this server; the saved list decides now.
    let file = crate::settings::Settings::load();
    if file.mcp_off.iter().chain(&file.mcp_on).any(|n| n == name) {
        crate::settings::Settings::update_file(|f| {
            f.mcp_off.retain(|n| n != name);
            f.mcp_on.retain(|n| n != name);
        })?;
    }
    Ok(())
}

/// Removes a server, and the sign-in kept for it: a server that is gone leaves no token behind,
/// and one added later under the same name starts without one. False when there was none with that name.
pub fn remove_server(name: &str) -> Result<bool> {
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    let had = cfg.servers.remove(name).is_some();
    if had {
        cfg.save()?;
        crate::mcp_auth::forget(name);
    }
    Ok(had)
}

/// Edits an existing MCP server in place without wiping its OAuth sign-in or unedited secrets.
pub fn edit_server(
    name: &str,
    target_words: Option<&[String]>,
    set_env: &BTreeMap<String, String>,
    remove_env: &[String],
    set_headers: &BTreeMap<String, String>,
    remove_headers: &[String],
    cwd: Option<Option<&str>>,
) -> Result<()> {
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    let Some(existing) = cfg.servers.get_mut(name) else {
        bail!("There is no MCP server called {name}.");
    };
    if let Some(words) = target_words.filter(|w| !w.is_empty()) {
        let parsed = parse_target(words)?;
        let old_url = existing.url.clone();
        existing.url = parsed.url;
        existing.command = parsed.command;
        existing.args = parsed.args;
        for (k, v) in parsed.env {
            existing.env.insert(k, v);
        }
        // Only forget saved OAuth sign-in if the remote URL actually changed.
        if old_url != existing.url && old_url.is_some() {
            crate::mcp_auth::forget(name);
        }
    }
    for k in remove_env {
        existing.env.remove(k);
    }
    for (k, v) in set_env {
        let key = k.trim();
        if !key.is_empty() {
            existing.env.insert(key.to_string(), v.clone());
        }
    }
    for k in remove_headers {
        existing.headers.remove(k);
    }
    for (k, v) in set_headers {
        let key = k.trim();
        if !key.is_empty() {
            existing.headers.insert(key.to_string(), v.clone());
        }
    }
    if let Some(next_cwd) = cwd {
        existing.cwd = next_cwd.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    }
    if existing.url.is_some() {
        check_headers(&existing.headers).map_err(anyhow::Error::msg)?;
    }
    cfg.save()
}

/// Enables or disables a specific tool on a saved MCP server to save prompt tokens.
pub fn set_tool_disabled(server_name: &str, tool_name: &str, disabled: bool) -> Result<bool> {
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    let Some(server) = cfg.servers.get_mut(server_name) else {
        bail!("There is no MCP server called {server_name}.");
    };
    let tool = tool_name.trim();
    if tool.is_empty() {
        bail!("Say which tool to update.");
    }
    let had = server.disabled_tools.iter().any(|t| t == tool);
    if disabled && !had {
        server.disabled_tools.push(tool.to_string());
        server.disabled_tools.sort();
        cfg.save()?;
        Ok(true)
    } else if !disabled && had {
        server.disabled_tools.retain(|t| t != tool);
        cfg.save()?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Safe metadata for a server found in another tool's MCP config file (never exposes secrets).
#[derive(Debug, Clone, Serialize)]
pub struct ExternalServer {
    pub source: String,
    pub path: String,
    pub name: String,
    pub target: String,
    pub web: bool,
    pub env_count: usize,
    pub header_count: usize,
    pub already_added: bool,
}

fn external_config_candidates(cwd: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if !cwd.as_os_str().is_empty() {
        out.push(("Project .mcp.json", cwd.join(".mcp.json")));
        out.push(("VS Code .vscode/mcp.json", cwd.join(".vscode").join("mcp.json")));
    }
    // Under unit tests with TEST_HOME set, keep external scan hermetic to TEST_HOME.
    #[cfg(test)]
    let user_home: Option<PathBuf> = crate::settings::TEST_HOME.with(|h| h.borrow().clone());
    #[cfg(not(test))]
    let user_home: Option<PathBuf> = dirs::home_dir();
    if let Some(home) = user_home {
        out.push(("Claude Code", home.join(".claude.json")));
        out.push(("Cursor", home.join(".cursor").join("mcp.json")));
        #[cfg(windows)]
        if let Some(app_data) = std::env::var_os("APPDATA").filter(|_| !cfg!(test)) {
            out.push(("Claude Desktop", PathBuf::from(app_data).join("Claude").join("claude_desktop_config.json")));
        }
        #[cfg(target_os = "macos")]
        out.push(("Claude Desktop", home.join("Library").join("Application Support").join("Claude").join("claude_desktop_config.json")));
        #[cfg(all(unix, not(target_os = "macos")))]
        out.push(("Claude Desktop", home.join(".config").join("Claude").join("claude_desktop_config.json")));
    }
    out
}

fn parse_external_servers(text: &str) -> BTreeMap<String, ServerConfig> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return BTreeMap::new();
    }
    let Ok(Value::Object(mut root)) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    let mut raw = BTreeMap::new();
    for key in ["mcpServers", "servers"] {
        if let Some(Value::Object(map)) = root.remove(key) {
            for (name, val) in map {
                if valid_name(&name) {
                    if let Ok(srv) = serde_json::from_value::<ServerConfig>(val) {
                        if srv.command.is_some() || srv.url.is_some() {
                            raw.entry(name).or_insert(srv);
                        }
                    }
                }
            }
        }
    }
    raw
}

/// Scans common external MCP config files (project `.mcp.json`, Claude Desktop, Claude Code, Cursor, VS Code).
pub fn scan_external_configs(cwd: &Path) -> Vec<ExternalServer> {
    let existing = McpConfig::load();
    let mut out = Vec::new();
    for (source, path) in external_config_candidates(cwd) {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for (name, srv) in parse_external_servers(&text) {
            out.push(ExternalServer {
                source: source.to_string(),
                path: path.display().to_string(),
                already_added: existing.servers.contains_key(&name),
                target: describe_target(&srv),
                web: srv.url.is_some(),
                env_count: srv.env.len(),
                header_count: srv.headers.len(),
                name,
            });
        }
    }
    out
}

/// Imports selected servers from discovered external MCP config files into `~/.lscode/mcp.json`.
/// `picks` is a list of `(source_path, server_name)` pairs. Existing servers are skipped unless `overwrite` is true.
pub fn import_external_servers(cwd: &Path, picks: &[(String, String)], overwrite: bool) -> Result<usize> {
    let mut cfg = McpConfig::read().map_err(anyhow::Error::msg)?;
    let allowed: HashMap<String, PathBuf> = external_config_candidates(cwd).into_iter().map(|(_, p)| (p.display().to_string(), p)).collect();
    let mut imported = 0usize;
    for (src_path, name) in picks {
        let Some(path) = allowed.get(src_path) else { continue };
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let parsed = parse_external_servers(&text);
        if let Some(srv) = parsed.get(name) {
            if !overwrite && cfg.servers.contains_key(name) {
                continue;
            }
            cfg.servers.insert(name.clone(), srv.clone());
            imported += 1;
        }
    }
    if imported > 0 {
        cfg.save()?;
    }
    Ok(imported)
}

/// Summary of one discovered tool on an MCP server, for UI inspection and token management.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSummary {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub disabled: bool,
}

/// One server as the interface shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub target: String,
    /// Tool names when connected, the reason when not.
    pub state: Result<Vec<String>, String>,
    /// Rich tool details (description, read-only hint, per-tool disabled flag).
    #[serde(default)]
    pub tools: Vec<ToolSummary>,
    /// Connection + tools/list latency in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// "http" or "stdio".
    #[serde(default)]
    pub transport: String,
}

type Waiters = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

const STOPPED: &str = "the program that runs it has stopped. /mcp reload starts it again";

fn rpc_result(v: &Value) -> Result<Value, String> {
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        match e.get("code").and_then(Value::as_i64) {
            Some(-32022) => return Err(UNKNOWN_VERSION.to_string()),
            Some(-32021) => return Err(WANTS_TO_ASK.to_string()),
            _ => {}
        }
        return Err(e.get("message").and_then(Value::as_str).filter(|m| !m.trim().is_empty()).map(|m| crate::tools::clip(m, 300)).unwrap_or_else(|| GENERIC_ERROR.to_string()));
    }
    let result = v.get("result").cloned().unwrap_or(Value::Null);
    // A result is complete unless it says otherwise; one that asks for more input is not an answer.
    match result.get("resultType").and_then(Value::as_str) {
        None | Some("complete") => Ok(result),
        Some("input_required") => Err(WANTS_TO_ASK.to_string()),
        Some(_) => Err("it sent a kind of answer this LS Code does not know. Updating LS Code may help".to_string()),
    }
}

/// The request's own parameters plus who is asking, which the 2026 way of talking wants on every request.
fn with_meta(mut params: Value, version: &str) -> Value {
    if !params.is_object() {
        params = json!({});
    }
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientInfo": { "name": "lscode", "title": "LS Code", "version": VERSION },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    params
}

/// A value as an HTTP header may carry it: as it is when it is plain, wrapped in base64 when not.
fn header_value(value: &str) -> String {
    use base64::Engine;
    let plain = value.bytes().all(|b| (0x21..=0x7e).contains(&b) || b == b' ' || b == b'\t');
    let edges = value.starts_with([' ', '\t']) || value.ends_with([' ', '\t']);
    let looks_wrapped = value.starts_with("=?base64?") && value.ends_with("?=");
    if plain && !edges && !looks_wrapped {
        value.to_string()
    } else {
        format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(value.as_bytes()))
    }
}

/// The arguments a tool wants repeated as HTTP headers (marked "x-mcp-header" in its schema): where
/// each sits in the arguments, and the header's name. Err when a mark is somewhere it may not be,
/// which makes the whole tool one to leave out.
fn header_params(schema: &Value) -> Result<Vec<(Vec<String>, String)>, ()> {
    fn walk(node: &Value, path: &mut Vec<String>, reachable: bool, out: &mut Vec<(Vec<String>, String)>) -> Result<(), ()> {
        let map = match node {
            Value::Object(map) => map,
            Value::Array(items) => {
                for item in items {
                    walk(item, path, false, out)?;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        if let Some(mark) = map.get("x-mcp-header") {
            let name = mark.as_str().ok_or(())?;
            let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
            let simple = matches!(map.get("type").and_then(Value::as_str), Some("string" | "integer" | "boolean"));
            if !reachable || path.is_empty() || !token || !simple {
                return Err(());
            }
            out.push((path.clone(), name.to_string()));
        }
        for (key, value) in map {
            match key.as_str() {
                "properties" => {
                    for (name, inner) in value.as_object().into_iter().flatten() {
                        path.push(name.clone());
                        walk(inner, path, reachable, out)?;
                        path.pop();
                    }
                }
                // Example values are data, not schema.
                "enum" | "const" | "default" | "examples" => {}
                _ => walk(value, path, false, out)?,
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(schema, &mut Vec::new(), true, &mut out)?;
    let mut names: Vec<String> = out.iter().map(|(_, n)| n.to_ascii_lowercase()).collect();
    names.sort();
    let count = names.len();
    names.dedup();
    if names.len() != count {
        return Err(());
    }
    Ok(out)
}

/// The headers that repeat a call's arguments, for a tool that asked for them.
#[cfg_attr(not(test), allow(dead_code))]
fn param_headers(schema: &Value, args: &Value) -> Vec<(String, String)> {
    param_headers_from(&header_params(schema).unwrap_or_default(), args)
}

fn param_headers_from(fields: &[(Vec<String>, String)], args: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (path, name) in fields {
        let value = path.iter().try_fold(args, |at, key| at.get(key));
        let text = match value {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Bool(b)) => b.to_string(),
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.to_string(),
            _ => continue,
        };
        out.push((format!("Mcp-Param-{name}"), header_value(&text)));
    }
    out
}

/// What a message from a server asks of us.
#[derive(Debug, PartialEq)]
enum Incoming {
    /// The answer to one of our requests.
    Answer(u64, Result<Value, String>),
    /// The server asked us something; this is what to send back.
    Reply(Value),
    /// Its list of tools is no longer the one we read.
    ToolsChanged,
    Nothing,
}

/// Sorts one message. `root` is the project folder as an address, for servers that ask where they may work.
fn incoming(v: &Value, root: Option<&str>) -> Incoming {
    let id = v.get("id").filter(|i| !i.is_null());
    match v.get("method").and_then(Value::as_str) {
        Some(method) => match id {
            // A request must always be answered, or the server waits for ever. The ones we do not offer are refused.
            Some(id) => Incoming::Reply(match (method, root) {
                ("ping", _) => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                ("roots/list", Some(uri)) => json!({ "jsonrpc": "2.0", "id": id, "result": { "roots": [{ "uri": uri, "name": "The project" }] } }),
                _ => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }),
            }),
            None if method == "notifications/tools/list_changed" => Incoming::ToolsChanged,
            None => Incoming::Nothing,
        },
        None => match id.and_then(Value::as_u64) {
            Some(id) => Incoming::Answer(id, rpc_result(v)),
            None => Incoming::Nothing,
        },
    }
}

/// A folder as a file:// address.
fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let mut out = String::from(if text.starts_with('/') { "file://" } else { "file:///" });
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn hello_params(roots: bool) -> Value {
    json!({
        "protocolVersion": PROTOCOL,
        "capabilities": if roots { json!({ "roots": {} }) } else { json!({}) },
        "clientInfo": { "name": "lscode", "title": "LS Code", "version": VERSION }
    })
}

fn cancelled_note(id: u64, reason: &str) -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id, "reason": reason } })
}

async fn stopped_by(cancel: Option<&CancellationToken>) {
    match cancel {
        Some(c) => c.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Fills in `${NAME}` and `${NAME:-default}` in a value from the saved list. Err with the name
/// when it is not set and no default is given. Anything else in `${...}` (another tool's own
/// placeholders) is left as it is written.
fn expand(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[at..]);
            return Ok(out);
        };
        let inner = &after[..end];
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        let is_name = !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if is_name {
            match (lookup(name), default) {
                (Some(value), None) => out.push_str(&value),
                (Some(value), Some(_)) if !value.is_empty() => out.push_str(&value),
                (_, Some(default)) => out.push_str(default),
                (None, None) => return Err(name.to_string()),
            }
        } else {
            out.push_str(&rest[at..at + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// A saved server as it is connected to: every `${NAME}` in it filled in from this computer's
/// settings (`${workspaceFolder}` is the project's folder). The saved list itself keeps the
/// placeholders, so a secret named this way never lands in the file.
fn expanded_with(cfg: &ServerConfig, lookup: &dyn Fn(&str) -> Option<String>) -> Result<ServerConfig, String> {
    let fill = |text: &str| {
        expand(text, lookup).map_err(|name| format!("it uses ${{{name}}} in ~/.lscode/mcp.json, but {name} is not set on this computer. Set it and open LS Code again, or write the value into the file"))
    };
    let mut out = cfg.clone();
    if let Some(command) = &cfg.command {
        out.command = Some(fill(command)?);
    }
    if let Some(url) = &cfg.url {
        out.url = Some(fill(url)?);
    }
    if let Some(cwd) = &cfg.cwd {
        out.cwd = Some(fill(cwd)?);
    }
    for arg in out.args.iter_mut() {
        *arg = fill(arg)?;
    }
    for value in out.env.values_mut().chain(out.headers.values_mut()) {
        *value = fill(value)?;
    }
    Ok(out)
}

fn expanded(cfg: &ServerConfig, project: &Path) -> Result<ServerConfig, String> {
    expanded_with(cfg, &|name| if name == "workspaceFolder" { Some(project.display().to_string()) } else { std::env::var(name).ok() })
}

/// Something the user should know about a server they are adding. None when there is nothing to say.
pub fn warning(cfg: &ServerConfig) -> Option<String> {
    let url = cfg.url.as_deref()?;
    let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|l| url.strip_prefix(l).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/'])));
    (url.starts_with("http://") && !local).then(|| "This address starts with http://, so what LS Code sends to it (your tokens included) travels unprotected. Use the https:// address if the server has one.".to_string())
}

/// What is said when the program that starts a server is not on this computer.
fn not_found(command: &str) -> String {
    // The program's own name, whichever way its path is written (a Windows path in a file read on
    // another system included) and without the ending Windows adds.
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command).to_ascii_lowercase();
    let base = [".exe", ".cmd", ".bat"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(&name).to_string();
    let install = match base.as_str() {
        "npx" | "npm" | "node" | "pnpm" | "yarn" => "Install Node.js (https://nodejs.org), then open LS Code again",
        "uvx" | "uv" => "Install uv (https://docs.astral.sh/uv), then open LS Code again",
        "python" | "python3" | "py" | "pipx" | "pip" => "Install Python (https://www.python.org), then open LS Code again",
        "docker" => "Install Docker (https://www.docker.com) and start it, then open LS Code again",
        "bunx" | "bun" => "Install Bun (https://bun.sh), then open LS Code again",
        "deno" => "Install Deno (https://deno.com), then open LS Code again",
        _ => "Install it and open LS Code again, or save the server with the program's full path (/mcp add)",
    };
    format!("\"{}\" was not found on this computer. {install}", shown(command, 80))
}

/// The file Windows would start for a command name: `npx` is really `npx.cmd` somewhere on the PATH.
/// Starting that file directly lets every argument arrive as it was written, which handing the whole
/// line to the command shell does not (an `&` in an address would cut the line in two). A bare
/// name is looked for on the PATH only, never in the project's folder: a project must not be able
/// to stand in for a program just by holding a file of the same name.
#[cfg(all(windows, test))]
fn find_program(command: &str, cwd: &Path) -> Option<PathBuf> {
    find_program_with_env(command, cwd, None)
}

#[cfg(windows)]
fn find_program_with_env(command: &str, cwd: &Path, custom_path: Option<&str>) -> Option<PathBuf> {
    let known = |p: &Path| p.extension().and_then(|e| e.to_str()).map(|e| ["exe", "com", "cmd", "bat"].contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false);
    let pick = |base: PathBuf| -> Option<PathBuf> {
        if known(&base) && base.is_file() {
            return Some(base);
        }
        for ext in [".exe", ".com", ".cmd", ".bat"] {
            let mut s = base.clone().into_os_string();
            s.push(ext);
            let p = PathBuf::from(s);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    };
    if command.contains(['\\', '/']) {
        let p = PathBuf::from(command);
        return pick(if p.is_absolute() { p } else { cwd.join(p) });
    }
    if let Some(extra) = custom_path {
        if let Some(found) = std::env::split_paths(extra).filter(|dir| dir.is_absolute()).find_map(|dir| pick(dir.join(command))) {
            return Some(found);
        }
    }
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|dir| dir.is_absolute()).find_map(|dir| pick(dir.join(command)))
}

/// A started program together with everything it starts in turn (`npx` starts `node`, which may
/// start a browser). Ending it ends them all, and so does letting go of it, which is what happens
/// when LS Code itself ends, however it ends.
struct Tree {
    #[cfg(windows)]
    job: usize,
    #[cfg(unix)]
    group: i32,
}

#[cfg(windows)]
mod tie {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;

    /// A job that holds `process` and whatever it starts. 0 when Windows would not make one.
    pub fn make(process: *mut c_void) -> usize {
        // SAFETY: plain calls into Windows with a zeroed structure of the documented layout, and
        // a process handle that is alive because its owner is borrowed by the caller.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut limits: ExtendedLimits = std::mem::zeroed();
            limits.basic.limit_flags = KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, &limits as *const ExtendedLimits as *const c_void, std::mem::size_of::<ExtendedLimits>() as u32) != 0;
            if !set || AssignProcessToJobObject(job, process) == 0 {
                CloseHandle(job);
                return 0;
            }
            job as usize
        }
    }

    pub fn end(job: usize) {
        if job != 0 {
            // SAFETY: the handle came from `make` and is closed only by `close`, once.
            unsafe {
                TerminateJobObject(job as *mut c_void, 1);
            }
        }
    }

    pub fn close(job: usize) {
        if job != 0 {
            // SAFETY: as above. Closing the last handle to the job ends what is still in it.
            unsafe {
                CloseHandle(job as *mut c_void);
            }
        }
    }
}

#[cfg(unix)]
unsafe extern "C" {
    fn killpg(group: i32, signal: i32) -> i32;
}

impl Tree {
    fn of(child: &tokio::process::Child) -> Tree {
        #[cfg(windows)]
        {
            Tree { job: child.raw_handle().map(|h| tie::make(h as *mut std::ffi::c_void)).unwrap_or(0) }
        }
        #[cfg(unix)]
        {
            // The program was started as the head of a group of its own, which has its number.
            Tree { group: child.id().map(|id| id as i32).unwrap_or(0) }
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = child;
            Tree {}
        }
    }

    /// Whether ending the tree is in this one's hands. When not, the caller falls back on asking the system.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn held(&self) -> bool {
        #[cfg(windows)]
        {
            self.job != 0
        }
        #[cfg(unix)]
        {
            self.group > 1
        }
        #[cfg(not(any(windows, unix)))]
        {
            false
        }
    }

    fn end(&self) {
        #[cfg(windows)]
        tie::end(self.job);
        #[cfg(unix)]
        if self.group > 1 {
            // SAFETY: a plain system call; 9 is "end now". A group that is already gone is a harmless error.
            unsafe {
                killpg(self.group, 9);
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.end();
        #[cfg(windows)]
        tie::close(self.job);
    }
}

enum ReadLine {
    Line,
    TooLong,
    Eof,
}

/// Reads one line into `buf`. `Eof` at the end of the stream. A line longer than `max` is drained
/// without filling memory and returns `TooLong` so pending calls can fail at once instead of hanging.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> ReadLine {
    buf.clear();
    let mut over = false;
    loop {
        let Ok(chunk) = reader.fill_buf().await else { return ReadLine::Eof };
        if chunk.is_empty() {
            return if buf.is_empty() && !over {
                ReadLine::Eof
            } else if over {
                ReadLine::TooLong
            } else {
                ReadLine::Line
            };
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(p) => (p + 1, true),
            None => (chunk.len(), false),
        };
        if !over {
            if buf.len() + take > max {
                over = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        reader.consume(take);
        if done {
            return if over { ReadLine::TooLong } else { ReadLine::Line };
        }
    }
}

struct StdioClient {
    /// Lines for the program's input. One task writes them, in order, so nobody who has something
    /// to say ever waits on a program that is not listening.
    out: mpsc::UnboundedSender<String>,
    /// Closes the program's input, which a server takes as "finish up".
    hang_up: CancellationToken,
    pending: Waiters,
    next_id: AtomicU64,
    changed: Arc<AtomicBool>,
    /// Set when the server speaks the 2026 way: requests carry who is asking, and it is never answered back.
    modern: Arc<AtomicBool>,
    /// The last few lines the program wrote to its error output, for startup/crash diagnosis.
    said: Arc<std::sync::Mutex<Vec<String>>>,
    /// False once the program's output has ended: it is gone.
    alive: Arc<AtomicBool>,
    child: std::sync::Mutex<Option<(tokio::process::Child, Tree)>>,
}

fn as_line(v: &Value) -> Result<String, String> {
    let mut line = serde_json::to_string(v).map_err(|_| "the request could not be written down to send".to_string())?;
    line.push('\n');
    Ok(line)
}

impl StdioClient {
    async fn start(cfg: &ServerConfig, proxy: crate::settings::ProxyMode, cwd: &Path) -> Result<StdioClient, String> {
        let command = cfg.command.clone().unwrap_or_default();
        // A server works in the project's folder, so "." in its arguments means the project,
        // unless the saved list names another folder for it.
        let folder = match &cfg.cwd {
            Some(named) => {
                let p = PathBuf::from(named);
                let p = if p.is_absolute() { p } else { cwd.join(p) };
                if !p.is_dir() {
                    return Err(format!("the folder it is to start in (\"cwd\" in ~/.lscode/mcp.json) is not there: {}", shown(&p.display().to_string(), 120)));
                }
                p
            }
            None => cwd.to_path_buf(),
        };
        #[cfg(windows)]
        let mut cmd = {
            // Not found as a file: it is not started some other way. (Handing the name to the
            // command shell would run a file of that name lying in the project's folder.)
            let env_path = cfg.env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.as_str());
            let Some(program) = find_program_with_env(&command, &folder, env_path) else { return Err(not_found(&command)) };
            let mut c = tokio::process::Command::new(program);
            c.args(&cfg.args);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = tokio::process::Command::new(&command);
            c.args(&cfg.args);
            c
        };
        cmd.quiet();
        if folder.is_dir() {
            cmd.current_dir(&folder);
        }
        // In "always" mode the user's proxy covers MCP servers that LS Code starts as well.
        if let Some(p) = crate::settings::proxy_for_command(proxy, false) {
            cmd.envs(crate::settings::proxy_env(&p));
        }
        // A group of its own, so that it and what it starts can be ended together.
        #[cfg(unix)]
        cmd.process_group(0);
        cmd.envs(&cfg.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let cannot = || format!("could not start \"{}\". Check the command with /mcp", shown(&command, 80));
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => not_found(&command),
            std::io::ErrorKind::InvalidInput => format!("\"{}\" could not be started with those arguments (one of them has a character Windows cannot pass on). Check them with /mcp", shown(&command, 80)),
            _ => cannot(),
        })?;
        let tree = Tree::of(&child);
        let mut stdin = child.stdin.take().ok_or_else(cannot)?;
        let stdout = child.stdout.take().ok_or_else(cannot)?;
        let pending: Waiters = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let changed = Arc::new(AtomicBool::new(false));
        let modern = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let said: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hang_up = CancellationToken::new();
        if let Some(stderr) = child.stderr.take() {
            let said = said.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::new();
                while !matches!(read_line(&mut reader, &mut buf, 64 * 1024).await, ReadLine::Eof) {
                    let line = String::from_utf8_lossy(&buf).trim().to_string();
                    if !line.is_empty() {
                        let mut ring = said.lock().unwrap();
                        if ring.len() >= 4 {
                            ring.remove(0);
                        }
                        ring.push(line);
                    }
                }
            });
        }
        // The one writer. It stops when the client hangs up or the program stops listening; the
        // program's input closes with it.
        let (out, mut lines) = mpsc::unbounded_channel::<String>();
        let hung_up = hang_up.clone();
        tokio::spawn(async move {
            loop {
                let line = tokio::select! {
                    _ = hung_up.cancelled() => break,
                    line = lines.recv() => line,
                };
                let Some(line) = line else { break };
                let write = async {
                    stdin.write_all(line.as_bytes()).await?;
                    stdin.flush().await
                };
                let wrote = tokio::select! {
                    _ = hung_up.cancelled() => break,
                    wrote = write => wrote,
                };
                if wrote.is_err() {
                    break;
                }
            }
        });
        let (reader_pending, reader_out, reader_changed, reader_modern, reader_alive) = (pending.clone(), out.clone(), changed.clone(), modern.clone(), alive.clone());
        let root = file_uri(cwd);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                match read_line(&mut reader, &mut buf, MAX_BODY_BYTES).await {
                    ReadLine::Eof => break,
                    ReadLine::TooLong => {
                        let waiting: Vec<_> = reader_pending.lock().unwrap().drain().collect();
                        for (_, tx) in waiting {
                            let _ = tx.send(Err("the answer was too large to take in. Ask the tool for less at a time".to_string()));
                        }
                        continue;
                    }
                    ReadLine::Line => {}
                }
                // Anything that is not a message (a log line a careless server prints) is passed over.
                let Ok(v) = serde_json::from_str::<Value>(String::from_utf8_lossy(&buf).trim()) else { continue };
                match incoming(&v, Some(&root)) {
                    Incoming::Answer(id, result) => {
                        let waiter = reader_pending.lock().unwrap().remove(&id);
                        if let Some(tx) = waiter {
                            let _ = tx.send(result);
                        }
                    }
                    // The 2026 way has no questions from the server, and forbids answering one.
                    Incoming::Reply(_) if reader_modern.load(Ordering::Relaxed) => {}
                    // Handed to the writer, so reading goes on whatever the program does with its input.
                    Incoming::Reply(reply) => {
                        if let Ok(line) = as_line(&reply) {
                            let _ = reader_out.send(line);
                        }
                    }
                    Incoming::ToolsChanged => reader_changed.store(true, Ordering::Relaxed),
                    Incoming::Nothing => {}
                }
            }
            // The program ended: nobody waiting will get an answer, and nobody new should wait.
            reader_alive.store(false, Ordering::SeqCst);
            let waiting: Vec<_> = reader_pending.lock().unwrap().drain().collect();
            for (_, tx) in waiting {
                let _ = tx.send(Err(STOPPED.to_string()));
            }
        });
        Ok(StdioClient { out, hang_up, pending, next_id: AtomicU64::new(1), changed, modern, said, alive, child: std::sync::Mutex::new(Some((child, tree))) })
    }

    /// Puts a message in line for the program. It never waits.
    fn send(&self, v: &Value) -> Result<(), String> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err(STOPPED.to_string());
        }
        self.out.send(as_line(v)?).map_err(|_| STOPPED.to_string())
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration, cancel: Option<&CancellationToken>) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let params = if self.modern.load(Ordering::Relaxed) { with_meta(params, MODERN) } else { params };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        // Sending is only putting the message in line, so a program that has stopped reading
        // cannot hold this up: the clock and the user's "stop" below cover the whole of it.
        if let Err(e) = self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })) {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        // Given up on, whether by the user or by the clock: the server is told, so it can stop the work.
        let give_up = |why: &'static str| {
            self.pending.lock().unwrap().remove(&id);
            let _ = self.send(&cancelled_note(id, why));
        };
        tokio::select! {
            _ = stopped_by(cancel) => {
                give_up("The user stopped it");
                Err("stopped".to_string())
            }
            r = tokio::time::timeout(timeout, rx) => match r {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => Err(STOPPED.to_string()),
                Err(_) => {
                    give_up("It took too long");
                    Err(no_answer(timeout))
                }
            },
        }
    }

    /// Ends a program that was told to finish and has not: it and everything it started.
    async fn end(mut child: tokio::process::Child, tree: Tree) {
        if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
            tree.end();
            #[cfg(windows)]
            if !tree.held() {
                if let Some(pid) = child.id() {
                    let mut kill = tokio::process::Command::new("taskkill");
                    kill.quiet();
                    let _ = kill.args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
                }
            }
            let _ = child.kill().await;
        }
        // Letting go of the tree ends whatever the program left running behind it.
        drop(tree);
    }

    /// Tells the program to finish and waits until it and what it started are gone.
    async fn stop(&self) {
        self.hang_up.cancel();
        let taken = self.child.lock().unwrap().take();
        if let Some((child, tree)) = taken {
            Self::end(child, tree).await;
        }
    }
}

impl Drop for StdioClient {
    fn drop(&mut self) {
        self.hang_up.cancel();
        let Some((child, tree)) = self.child.get_mut().ok().and_then(Option::take) else { return };
        // With no runtime left the child and its tree are dropped here, which ends them. The same
        // happens to the task below when the program ends before it has run.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(Self::end(child, tree));
    }
}

fn no_answer(timeout: Duration) -> String {
    format!("no answer after {} seconds. Try again; if it keeps happening, /mcp reload starts the server afresh", timeout.as_secs())
}

/// Why a request to a server on the web failed.
enum Fail {
    /// The server no longer knows our session: say hello again.
    Gone,
    /// The token from the user's sign-in was refused: renew it and ask again.
    Expired,
    /// A network, auth, rate-limit, redirect, or 5xx error where falling back to 2026 discovery is pointless.
    Fatal(String),
    Other(String),
}

/// What is said when a server wants the user to sign in.
fn sign_in_needed(name: &str) -> String {
    format!("it wants you to sign in first: /mcp login {name} (in the window: Settings, MCP servers, Sign in)")
}

const NOT_A_SERVER: &str = "that address did not answer as an MCP server. Check the address with /mcp. A server of the older \"SSE\" kind is added as a program instead: npx -y mcp-remote <address>";
const NO_ANSWER_IN_STREAM: &str = "the server closed the connection without answering. Try again; if it keeps happening, the server's maker has to look at it";

struct HttpClient {
    /// The server's name in the saved list, which its sign-in is kept under.
    name: String,
    /// Follows a redirect only within the server's own address (see `mcp_auth::client`).
    http: reqwest::Client,
    /// Follows none: for renewing the sign-in.
    posts: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    /// The token from the user's sign-in (/mcp login), when there is one.
    bearer: std::sync::Mutex<Option<String>>,
    session: std::sync::Mutex<Option<String>>,
    /// The protocol version agreed on, sent with every request after the first.
    version: std::sync::Mutex<Option<String>>,
    /// Set when the server speaks the 2026 way: no introduction, no session, every request says who asks.
    modern: AtomicBool,
    next_id: AtomicU64,
    changed: Arc<AtomicBool>,
}

/// What has arrived of an event stream, given out one whole event at a time. Where it has already
/// looked for the end of an event is remembered, so a long event arriving in many small pieces is
/// read through once, not once per piece.
#[derive(Default)]
struct Events {
    buf: Vec<u8>,
    scanned: usize,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The first whole event, taken out. None until its blank line has arrived.
    fn next(&mut self) -> Option<String> {
        let mut i = self.scanned.saturating_sub(3);
        while i + 1 < self.buf.len() {
            let at = &self.buf[i..];
            let len = if at.starts_with(b"\n\n") || at.starts_with(b"\r\r") {
                2
            } else if at.starts_with(b"\r\n\r\n") {
                4
            } else if at.starts_with(b"\n\r\n") {
                3
            } else {
                0
            };
            if len > 0 {
                let event = String::from_utf8_lossy(&self.buf[..i]).to_string();
                self.buf.drain(..i + len);
                self.scanned = 0;
                return Some(event);
            }
            i += 1;
        }
        self.scanned = self.buf.len();
        None
    }

    /// What is left when the stream has ended: an event whose blank line never came.
    fn rest(&mut self) -> String {
        self.scanned = 0;
        String::from_utf8_lossy(&std::mem::take(&mut self.buf)).to_string()
    }
}

/// One event of a stream: its `data:` lines joined, and the `id:` and `retry:` it carries. Lines
/// may end in a line feed, a carriage return, or both.
#[derive(Debug, Default, PartialEq)]
struct SseEvent {
    data: Option<String>,
    id: Option<String>,
    retry: Option<u64>,
}

fn sse_event(event: &str) -> SseEvent {
    let mut out = SseEvent::default();
    let mut data: Vec<&str> = Vec::new();
    let text = event.replace("\r\n", "\n").replace('\r', "\n");
    for line in text.split('\n') {
        // A line that starts with a colon is a comment.
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => data.push(value),
            "id" if !value.is_empty() && !value.contains('\0') => out.id = Some(value.to_string()),
            "retry" => out.retry = value.parse().ok().or(out.retry),
            _ => {}
        }
    }
    if !data.is_empty() {
        out.data = Some(data.join("\n"));
    }
    out
}

/// The data of one event: its `data:` lines, joined.
#[cfg(test)]
fn sse_data(event: &str) -> Option<String> {
    sse_event(event).data
}

/// Whether what a server said about itself includes the 2026 version we speak.
fn speaks_modern(found: &Value) -> bool {
    found.get("supportedVersions").and_then(Value::as_array).is_some_and(|v| v.iter().any(|x| x.as_str() == Some(MODERN)))
}

/// Headers from the saved list must be ones that can be sent; a mistake is said with the header's name.
fn check_headers(headers: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, value) in headers {
        let fine = reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_ok() && reqwest::header::HeaderValue::from_str(value).is_ok();
        if !fine {
            return Err(format!("the header \"{}\" under \"headers\" in ~/.lscode/mcp.json cannot be sent as it is written (a header's name has no spaces, and its value no line breaks). Fix it, then /mcp reload", shown(name, 40)));
        }
    }
    Ok(())
}

/// Where a stream stands, for coming back to it when the server hangs up before answering.
struct Place {
    last_id: Option<String>,
    retry: Duration,
}

impl HttpClient {
    /// Puts on a request what goes with every request to this server: the agreed version, the
    /// user's own headers, the sign-in token and the session. Says whether a sign-in token and a
    /// session went with it.
    fn dress(&self, mut r: reqwest::RequestBuilder) -> (reqwest::RequestBuilder, bool, bool) {
        if let Some(v) = self.version.lock().unwrap().clone() {
            r = r.header("MCP-Protocol-Version", v);
        }
        for (k, v) in &self.headers {
            r = r.header(k, v);
        }
        // A token the user put in the file themselves comes first; else the one from signing in.
        let own_token = self.headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"));
        let signed_in = if own_token { None } else { self.bearer.lock().unwrap().clone() };
        if let Some(token) = &signed_in {
            r = r.header("Authorization", format!("Bearer {token}"));
        }
        let session = self.session.lock().unwrap().clone();
        if let Some(s) = &session {
            r = r.header("Mcp-Session-Id", s);
        }
        (r, signed_in.is_some(), session.is_some())
    }

    /// Why a request never got its answer.
    fn unsent(e: reqwest::Error, timeout: Duration) -> Fail {
        Fail::Fatal(if e.is_timeout() {
            no_answer(timeout)
        } else if e.is_builder() {
            "a header for it under \"headers\" in ~/.lscode/mcp.json cannot be sent as it is written. Fix it, then /mcp reload".to_string()
        } else {
            "could not reach the server. Check your connection and the server's address (/mcp)".to_string()
        })
    }

    /// Passes on an answer that is a success, and says in plain words what any other one means.
    async fn accepted(&self, res: reqwest::Response, signed_in: bool, had_session: bool) -> Result<reqwest::Response, Fail> {
        let status = res.status();
        if status.is_success() {
            return Ok(res);
        }
        // Sent on to another address: not followed, so nothing of the user's travels there.
        if let Some(to) = crate::mcp_auth::moved(&res) {
            return Err(Fail::Fatal(format!("the server has moved to {to}; update it with /mcp")));
        }
        if status == reqwest::StatusCode::NOT_FOUND && had_session {
            return Err(Fail::Gone);
        }
        let name = &self.name;
        let own_token = self.headers.keys().any(|k| {
            let k = k.to_ascii_lowercase();
            k == "authorization" || k.contains("key") || k.contains("token")
        });
        let refused_own = "the server refused the token it was given. Check that the one under \"headers\" in ~/.lscode/mcp.json is still valid and may do this";
        if status == reqwest::StatusCode::UNAUTHORIZED {
            // A sign-in that ran out is renewed; with none, the user is told how to sign in.
            return Err(if signed_in {
                Fail::Expired
            } else if own_token {
                Fail::Fatal(refused_own.to_string())
            } else {
                Fail::Fatal(sign_in_needed(name))
            });
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            let challenge = res.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("");
            let wants_more = crate::mcp_auth::header_param(challenge, "error").as_deref() == Some("insufficient_scope");
            return Err(Fail::Fatal(if signed_in && wants_more {
                format!("your sign-in does not cover this. Sign in again to allow more: /mcp login {name}")
            } else if signed_in {
                format!("the server says your sign-in may not do this. If it should, sign in again with /mcp login {name}, or ask whoever runs the server")
            } else if own_token {
                refused_own.to_string()
            } else {
                format!("the server refused the request. If it gave you a token, add it under \"headers\" in ~/.lscode/mcp.json; if it has a sign-in, try /mcp login {name}")
            }));
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(Fail::Fatal("the server says it has had too many requests; try again in a little while".to_string()));
        }
        // A server may say why in the body.
        let said = res.text().await.ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| rpc_result(&v).err()).filter(|m| m != GENERIC_ERROR);
        match (said, status.as_u16()) {
            (Some(why), 500..=599 | 408) => Err(Fail::Fatal(why)),
            (Some(why), _) => Err(Fail::Other(why)),
            (None, 404 | 405) => Err(Fail::Other(NOT_A_SERVER.to_string())),
            (None, 400) => Err(Fail::Other("the server did not accept the request. Check its address with /mcp; if that is right, updating LS Code may help".to_string())),
            (None, 408 | 504) => Err(Fail::Fatal("the server took too long to answer; try again".to_string())),
            (None, 500..=599) => Err(Fail::Fatal("the server is having trouble right now; try again in a little while".to_string())),
            (None, _) => Err(Fail::Other("the server answered in a way LS Code does not understand. Check its address with /mcp".to_string())),
        }
    }

    /// Answers a question the server asked in the middle of a stream: yes to a ping, no to the
    /// rest. Boxed because answering is itself a post.
    fn answer_server<'a>(&'a self, reply: Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let _ = tokio::time::timeout(Duration::from_secs(10), self.post(&reply, Duration::from_secs(10), &[])).await;
        })
    }

    /// Looks at one event of a stream: Some when it is the answer to the request with id `want`.
    async fn event(&self, event: &str, want: Option<&Value>, place: &mut Place) -> Option<Value> {
        let event = sse_event(event);
        if let Some(id) = event.id {
            place.last_id = Some(id);
        }
        if let Some(ms) = event.retry {
            place.retry = Duration::from_millis(ms.min(60_000));
        }
        let v: Value = serde_json::from_str(event.data?.trim()).ok()?;
        let method = v.get("method").and_then(Value::as_str);
        if method == Some("notifications/tools/list_changed") {
            self.changed.store(true, Ordering::Relaxed);
        }
        // A question from the server must be answered, or it may wait for ever. The 2026 way has none.
        if method.is_some() && !self.modern.load(Ordering::Relaxed) {
            if let Incoming::Reply(reply) = incoming(&v, None) {
                self.answer_server(reply).await;
            }
        }
        (want.is_some() && v.get("id") == want && method.is_none()).then_some(v)
    }

    async fn post(&self, body: &Value, timeout: Duration, extra: &[(String, String)]) -> Result<Option<Value>, Fail> {
        let deadline = Instant::now() + timeout;
        let mut r = self.http.post(&self.url).timeout(timeout).header("Accept", "application/json, text/event-stream");
        if self.modern.load(Ordering::Relaxed) {
            // The 2026 way repeats in headers what the request is, so it can be routed without being opened.
            if let Some(method) = body.get("method").and_then(Value::as_str) {
                r = r.header("Mcp-Method", method);
                if method == "tools/call" {
                    r = r.header("Mcp-Name", header_value(body.get("params").and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or("")));
                }
            }
            for (k, v) in extra {
                r = r.header(k, v);
            }
        }
        let (r, signed_in, had_session) = self.dress(r);
        let res = r.json(body).send().await.map_err(|e| Self::unsent(e, timeout))?;
        let res = self.accepted(res, signed_in, had_session).await?;
        if let Some(s) = res.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).filter(|s| !s.is_empty()) {
            *self.session.lock().unwrap() = Some(s.to_string());
        }
        // Only a request is answered: a note, or our own answer to the server, gets a bare "accepted".
        let want = if body.get("method").is_some() { body.get("id").filter(|i| !i.is_null()) } else { None };
        if want.is_none() && res.status() == reqwest::StatusCode::ACCEPTED {
            return Ok(None);
        }
        let is_stream = res.headers().get("content-type").and_then(|v| v.to_str().ok()).map(|c| c.to_ascii_lowercase().contains("text/event-stream")).unwrap_or(false);
        if is_stream {
            return self.read_stream(res, want, deadline, timeout).await;
        }
        let hint = res.content_length().map(|n| (n as usize).min(MAX_BODY_BYTES)).unwrap_or(0);
        let mut stream = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::with_capacity(hint);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| if e.is_timeout() { Fail::Fatal(no_answer(timeout)) } else { Fail::Fatal("the answer was cut off on its way. Check your connection and try again".to_string()) })?;
            if buf.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(Fail::Other("the answer was too large to take in. Ask the tool for less at a time".to_string()));
            }
            buf.extend_from_slice(&chunk);
        }
        let trimmed = buf.as_slice();
        let start = trimmed.iter().position(|b| !b.is_ascii_whitespace());
        let Some(start) = start else {
            return Ok(None);
        };
        let end = trimmed.iter().rposition(|b| !b.is_ascii_whitespace()).map(|i| i + 1).unwrap_or(start);
        serde_json::from_slice(&trimmed[start..end]).map(Some).map_err(|_| Fail::Other(NOT_A_SERVER.to_string()))
    }

    /// Reads an event stream until the answer to `want` arrives. The answer is taken as it
    /// arrives: a server may leave the stream open after answering. A server may also hang up
    /// before answering and expect us back for the rest, which it shows by numbering its events;
    /// then the stream is picked up again from the last number seen, after the wait the server
    /// asked for, until the request's time is up.
    async fn read_stream(&self, first: reqwest::Response, want: Option<&Value>, deadline: Instant, timeout: Duration) -> Result<Option<Value>, Fail> {
        let mut res = first;
        let mut place = Place { last_id: None, retry: Duration::from_secs(1) };
        let mut total = 0usize;
        let mut reconnects = 0usize;
        loop {
            let mut stream = res.bytes_stream();
            let mut events = Events::default();
            let mut cut = false;
            loop {
                let chunk = match stream.next().await {
                    None => break,
                    Some(Ok(chunk)) => chunk,
                    Some(Err(e)) if e.is_timeout() => return Err(Fail::Fatal(no_answer(timeout))),
                    Some(Err(_)) => {
                        cut = true;
                        break;
                    }
                };
                total += chunk.len();
                if total > MAX_BODY_BYTES {
                    return Err(Fail::Fatal("the answer was too large to take in. Ask the tool for less at a time".to_string()));
                }
                events.push(&chunk);
                while let Some(event) = events.next() {
                    if let Some(v) = self.event(&event, want, &mut place).await {
                        return Ok(Some(v));
                    }
                }
            }
            drop(stream);
            let rest = events.rest();
            if let Some(v) = self.event(&rest, want, &mut place).await {
                return Ok(Some(v));
            }
            if want.is_none() {
                return Ok(None);
            }
            // Ended with no answer. Only a server that numbered its events can be gone back to.
            let Some(from) = place.last_id.clone() else {
                return Err(Fail::Other(if cut { "the answer was cut off on its way. Check your connection and try again".to_string() } else { NO_ANSWER_IN_STREAM.to_string() }));
            };
            reconnects += 1;
            if reconnects > MAX_SSE_RECONNECTS {
                return Err(Fail::Other(NO_ANSWER_IN_STREAM.to_string()));
            }
            let backoff = Duration::from_millis(150u64.saturating_mul(1u64 << (reconnects.min(5) - 1)));
            let wait = place.retry.max(backoff).min(Duration::from_secs(10));
            if Instant::now() + wait >= deadline {
                return Err(Fail::Other(no_answer(timeout)));
            }
            tokio::time::sleep(wait).await;
            let r = self.http.get(&self.url).timeout(deadline.saturating_duration_since(Instant::now())).header("Accept", "text/event-stream").header("Last-Event-ID", from);
            let (r, signed_in, had_session) = self.dress(r);
            let back = r.send().await.map_err(|e| Self::unsent(e, timeout))?;
            // A server that will not be gone back to has, in effect, not answered.
            if back.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
                return Err(Fail::Other(NO_ANSWER_IN_STREAM.to_string()));
            }
            let back = self.accepted(back, signed_in, had_session).await?;
            if !back.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.to_ascii_lowercase().contains("text/event-stream")) {
                return Err(Fail::Other(NO_ANSWER_IN_STREAM.to_string()));
            }
            res = back;
        }
    }

    async fn send(&self, id: u64, method: &str, params: &Value, timeout: Duration, extra: &[(String, String)]) -> Result<Value, Fail> {
        let params = if self.modern.load(Ordering::Relaxed) { with_meta(params.clone(), MODERN) } else { params.clone() };
        match self.post(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), timeout, extra).await? {
            Some(v) => rpc_result(&v).map_err(Fail::Other),
            None => Err(Fail::Other(NOT_A_SERVER.to_string())),
        }
    }

    fn ran_out(&self) -> String {
        format!("your sign-in to it has run out. Sign in again: /mcp login {}", self.name)
    }

    /// Renews the sign-in after the server refused its token. Err with what to tell the user.
    async fn renew(&self) -> Result<(), String> {
        let refused = self.bearer.lock().unwrap().clone();
        match crate::mcp_auth::token(&self.name, &self.url, &self.posts, refused.as_deref()).await {
            Token::Have(token) => {
                *self.bearer.lock().unwrap() = Some(token);
                Ok(())
            }
            Token::Unreachable => Err(RENEW_UNREACHABLE.to_string()),
            Token::Missing | Token::SignInAgain => Err(self.ran_out()),
        }
    }

    /// Back to knowing nothing about how the server speaks.
    fn forget_how(&self) {
        *self.session.lock().unwrap() = None;
        *self.version.lock().unwrap() = None;
        self.modern.store(false, Ordering::Relaxed);
    }

    /// Introduces us to the server and notes the protocol version it chose. A server that will not
    /// be introduced to is asked the 2026 way what it is.
    async fn hello(&self) -> Result<Value, String> {
        self.forget_how();
        let said = |f: Fail| match f {
            Fail::Gone => NOT_A_SERVER.to_string(),
            Fail::Expired => self.ran_out(),
            Fail::Fatal(e) | Fail::Other(e) => e,
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut first = self.send(id, "initialize", &hello_params(false), START_TIMEOUT, &[]).await;
        // The kept token was refused: it is renewed once, and the introduction made again.
        if matches!(first, Err(Fail::Expired)) {
            self.renew().await?;
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            first = self.send(id, "initialize", &hello_params(false), START_TIMEOUT, &[]).await;
        }
        let (first, try_modern) = match first {
            Ok(result) => {
                let version = result.get("protocolVersion").and_then(Value::as_str).ok_or(NOT_A_SERVER)?;
                if !VERSIONS.contains(&version) {
                    self.forget_how();
                    return Err(UNKNOWN_VERSION.to_string());
                }
                *self.version.lock().unwrap() = Some(version.to_string());
                self.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), Duration::from_secs(20), &[]).await.map_err(said)?;
                return Ok(result);
            }
            Err(Fail::Expired) => (self.ran_out(), false),
            Err(Fail::Fatal(msg)) => (msg, false),
            Err(f) => (said(f), true),
        };
        if !try_modern {
            return Err(first);
        }
        *self.session.lock().unwrap() = None;
        *self.version.lock().unwrap() = Some(MODERN.to_string());
        self.modern.store(true, Ordering::Relaxed);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self.send(id, "server/discover", &json!({}), START_TIMEOUT, &[]).await {
            Ok(found) if speaks_modern(&found) => Ok(found),
            // What went wrong with the introduction is the more useful thing to say, and the
            // client is left as one that has not been introduced, not as one that speaks the 2026 way.
            _ => {
                self.forget_how();
                Err(first)
            }
        }
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration, cancel: Option<&CancellationToken>, extra: &[(String, String)]) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // The request as it stands now: it gets a new number when it is asked a second time.
        let live = AtomicU64::new(id);
        let work = async {
            match self.send(id, method, &params, timeout, extra).await {
                Ok(v) => Ok(v),
                Err(Fail::Fatal(e) | Fail::Other(e)) => Err(e),
                // The server forgot the session (it restarted, or the session ran out): start a new one and ask again.
                Err(Fail::Gone) => {
                    self.hello().await?;
                    let again = self.next_id.fetch_add(1, Ordering::Relaxed);
                    live.store(again, Ordering::Relaxed);
                    self.send(again, method, &params, timeout, extra).await.map_err(|f| match f {
                        Fail::Gone => "the server keeps forgetting who LS Code is. Try /mcp reload; if it keeps happening, the server's maker has to look at it".to_string(),
                        Fail::Expired => self.ran_out(),
                        Fail::Fatal(e) | Fail::Other(e) => e,
                    })
                }
                // The token ran out while we were working: renew it and ask again.
                // If the session also expired while the token was stale, re-introduce once cleanly.
                Err(Fail::Expired) => {
                    self.renew().await?;
                    let again = self.next_id.fetch_add(1, Ordering::Relaxed);
                    live.store(again, Ordering::Relaxed);
                    match self.send(again, method, &params, timeout, extra).await {
                        Ok(v) => Ok(v),
                        Err(Fail::Gone) => {
                            self.hello().await?;
                            let third = self.next_id.fetch_add(1, Ordering::Relaxed);
                            live.store(third, Ordering::Relaxed);
                            self.send(third, method, &params, timeout, extra).await.map_err(|f| match f {
                                Fail::Fatal(e) | Fail::Other(e) => e,
                                Fail::Gone => "the server lost track of LS Code just now; try again".to_string(),
                                Fail::Expired => self.ran_out(),
                            })
                        }
                        Err(Fail::Fatal(e) | Fail::Other(e)) => Err(e),
                        Err(Fail::Expired) => Err(self.ran_out()),
                    }
                }
            }
        };
        tokio::select! {
            r = work => r,
            _ = stopped_by(cancel) => {
                // To a server that was introduced to, hanging up is not a "stop"; it has to be told.
                // The 2026 way is the other way round: hanging up is the stop.
                if !self.modern.load(Ordering::Relaxed) {
                    let _ = tokio::time::timeout(Duration::from_secs(5), self.post(&cancelled_note(live.load(Ordering::Relaxed), "The user stopped it"), Duration::from_secs(5), &[])).await;
                }
                Err("stopped".to_string())
            }
        }
    }

    /// The request that hands the session back, when there is one. It carries what every request does.
    fn farewell(&self) -> Option<reqwest::RequestBuilder> {
        self.session.lock().unwrap().as_ref()?;
        let (r, _, _) = self.dress(self.http.delete(&self.url).timeout(Duration::from_secs(5)));
        *self.session.lock().unwrap() = None;
        Some(r)
    }

    /// Hands the session back and waits for that to be done.
    async fn stop(&self) {
        if let Some(r) = self.farewell() {
            let _ = r.send().await;
        }
    }
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        // A session is handed back when we are done with it.
        let Some(r) = self.farewell() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            let _ = r.send().await;
        });
    }
}

const GENERIC_ERROR: &str = "the server reported an error without saying what. Try again; if it keeps happening, the server's maker has to look at it";
const UNKNOWN_VERSION: &str = "it speaks a version of MCP this LS Code does not know. Update LS Code and try again";
const WANTS_TO_ASK: &str = "it needs to ask the user something through LS Code, which LS Code does not do for MCP servers. Give it what it needs in the call itself, or use the server's own app for this";
const RENEW_UNREACHABLE: &str = "the service that renews your sign-in could not be reached. Check your connection and try again";

enum Client {
    Stdio(StdioClient),
    Http(HttpClient),
}

impl Client {
    /// `extra` is headers for a server on the web that asked for some of a call's arguments there.
    async fn request(&self, method: &str, params: Value, timeout: Duration, cancel: Option<&CancellationToken>, extra: &[(String, String)]) -> Result<Value, String> {
        match self {
            Client::Stdio(c) => c.request(method, params, timeout, cancel).await,
            Client::Http(c) => c.request(method, params, timeout, cancel, extra).await,
        }
    }

    fn modern(&self) -> bool {
        match self {
            Client::Stdio(c) => c.modern.load(Ordering::Relaxed),
            Client::Http(c) => c.modern.load(Ordering::Relaxed),
        }
    }

    fn changed(&self) -> &AtomicBool {
        match self {
            Client::Stdio(c) => &c.changed,
            Client::Http(c) => &c.changed,
        }
    }

    /// True once after the server said its tools changed.
    fn take_changed(&self) -> bool {
        self.changed().swap(false, Ordering::Relaxed)
    }

    /// False for a program that has ended. A server on the web is asked afresh each time, so it is never "ended".
    fn alive(&self) -> bool {
        match self {
            Client::Stdio(c) => c.alive.load(Ordering::SeqCst),
            Client::Http(_) => true,
        }
    }

    /// Ends the connection properly and waits for that: a program and all it started are gone, a
    /// session on the web is handed back.
    async fn stop(&self) {
        match self {
            Client::Stdio(c) => c.stop().await,
            Client::Http(c) => c.stop().await,
        }
    }
}

struct Tool {
    /// The name the model sees: `mcp__<server>__<tool>`.
    exposed: String,
    /// The server's own name for it.
    name: String,
    description: String,
    /// Compact, provider-safe parameter schema sent to the LLM.
    schema: Value,
    /// Header mappings extracted from raw `inputSchema` (`x-mcp-header`) before schema cleanup.
    header_fields: Vec<(Vec<String>, String)>,
    /// The server says this tool only looks and changes nothing. A hint, not a promise.
    read_only: bool,
    /// Excluded from LLM requests by the user to save context tokens.
    disabled: bool,
}

struct Server {
    name: String,
    target: String,
    transport: &'static str,
    client: Option<Client>,
    tools: Vec<Tool>,
    /// How the server says its tools are best used.
    instructions: String,
    error: Option<String>,
    /// Connection + tools/list duration in milliseconds.
    latency_ms: Option<u64>,
    /// Consecutive refresh failures, capped so a broken server never stalls every turn forever.
    refresh_fails: u8,
    /// Tool names disabled by the user in `mcp.json`.
    disabled_tools: Vec<String>,
}

fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Compacts verbose MCP tool and parameter descriptions by collapsing whitespace,
/// trimming trailing `Example:` / `Examples:` essays when over budget, and clipping cleanly
/// at a sentence or word boundary so multi-tool MCP servers don't burn thousands of tokens per turn.
fn compact_mcp_desc(s: &str, max: usize) -> String {
    let mut collapsed = String::with_capacity(s.len().min(max + 64));
    let mut prev_ws = true;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            collapsed.push(c);
            prev_ws = false;
        }
    }
    let text = collapsed.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    // Strip verbose trailing "Example:" / "Examples:" prose if the core description already fits.
    let lower = text.to_ascii_lowercase();
    for marker in [" examples:", " example:", " e.g.,", " usage:"] {
        if let Some(pos) = lower.find(marker) {
            let prefix = text[..pos].trim_end();
            let count = prefix.chars().count();
            if count >= 40 && count <= max {
                return prefix.to_string();
            }
        }
    }
    let taken: String = text.chars().take(max).collect();
    // Prefer ending cleanly at a sentence boundary in the second half of the budget.
    let min_keep = taken.len() / 2;
    if let Some(dot) = taken.rfind(". ").filter(|&i| i >= min_keep) {
        return taken[..=dot].to_string();
    }
    if let Some(sp) = taken.rfind(' ').filter(|&i| i >= min_keep) {
        return format!("{}...", taken[..sp].trim_end_matches([',', ';', ':']));
    }
    format!("{taken}...")
}

fn trivial_prop_desc(prop_name: &str, desc: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let dn = norm(desc);
    let pn = norm(prop_name);
    !pn.is_empty() && (dn == pn || dn == format!("the{pn}"))
}

/// Recursively compacts & sanitizes a JSON schema node so strict LLM providers (OpenAI, Anthropic,
/// Gemini) accept it without 400 errors and without burning tokens on redundant metadata or bloated prose.
fn clean_node(node: &mut Value, prop_name: Option<&str>) {
    match node {
        Value::Object(map) => {
            map.remove("$schema");
            map.remove("$id");
            map.remove("$comment");
            map.remove("examples");
            map.remove("x-mcp-header");
            map.remove("contentEncoding");
            map.remove("contentMediaType");
            map.remove("readOnly");
            map.remove("writeOnly");
            map.remove("title");
            if map.get("default") == Some(&Value::Null) {
                map.remove("default");
            }
            if map.get("required").and_then(Value::as_array).is_some_and(|a| a.is_empty()) {
                map.remove("required");
            }
            if let Some(desc) = map.get("description").and_then(Value::as_str).map(str::to_string) {
                let compacted = compact_mcp_desc(&desc, 160);
                if compacted.is_empty() || prop_name.is_some_and(|pn| trivial_prop_desc(pn, &compacted)) {
                    map.remove("description");
                } else {
                    map.insert("description".to_string(), Value::String(compacted));
                }
            }
            // Gemini rejects `"type": "array"` without `"items"`.
            if map.get("type").and_then(Value::as_str) == Some("array") && !map.contains_key("items") {
                map.insert("items".to_string(), json!({}));
            }
            for (k, v) in map.iter_mut() {
                if matches!(k.as_str(), "enum" | "const" | "default") {
                    continue;
                }
                if k == "properties" {
                    if let Value::Object(props) = v {
                        for (pk, pv) in props.iter_mut() {
                            clean_node(pv, Some(pk.as_str()));
                        }
                    }
                    continue;
                }
                clean_node(v, None);
            }
        }
        Value::Array(items) => {
            for item in items {
                clean_node(item, None);
            }
        }
        _ => {}
    }
}

/// A tool's description of its arguments, in the shape every model accepts: an object with properties.
fn clean_schema(given: Option<&Value>) -> Value {
    let mut schema = given.filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
    clean_node(&mut schema, None);
    if let Some(map) = schema.as_object_mut() {
        map.insert("type".to_string(), json!("object"));
        if !map.get("properties").is_some_and(Value::is_object) {
            map.insert("properties".to_string(), json!({}));
        }
    }
    schema
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() > max { s.chars().take(max).collect() } else { s.to_string() }
}

/// Whether a server's name for a tool is one to take: not empty, no longer than the specification
/// allows, and with nothing invisible in it (a line break or an escape character in a name has no
/// honest use, and would let a tool dress up the question the user is asked about it).
fn usable_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= MAX_TOOL_NAME && !name.chars().any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
}

/// Reads a server's whole list of tools. The names the model sees are given afterwards, by `name_tools`.
async fn list_tools(client: &Client) -> Result<Vec<Tool>, String> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let page = client.request("tools/list", params, START_TIMEOUT, None, &[]).await?;
        if let Some(arr) = page.get("tools").and_then(Value::as_array) {
            for t in arr {
                let Some(tool_name) = t.get("name").and_then(Value::as_str).filter(|n| usable_name(n)) else { continue };
                if tools.iter().any(|known: &Tool| known.name == tool_name) || tools.len() >= MAX_TOOLS {
                    continue;
                }
                // A tool whose schema asks for headers in a way the rules do not allow is left out.
                let header_fields = if matches!(client, Client::Http(_)) && client.modern() {
                    match t.get("inputSchema").map(header_params).transpose() {
                        Ok(Some(h)) => h,
                        Ok(None) => Vec::new(),
                        Err(()) => continue,
                    }
                } else {
                    Vec::new()
                };
                tools.push(Tool {
                    exposed: String::new(),
                    name: tool_name.to_string(),
                    description: compact_mcp_desc(t.get("description").and_then(Value::as_str).unwrap_or(""), 320),
                    schema: clean_schema(t.get("inputSchema")),
                    header_fields,
                    read_only: t.get("annotations").and_then(|a| a.get("readOnlyHint")).and_then(Value::as_bool).unwrap_or(false),
                    disabled: false,
                });
            }
        }
        // Older servers send an empty cursor to mean "no more"; the 2026 way allows an empty one as a real cursor.
        cursor = page.get("nextCursor").and_then(Value::as_str).filter(|c| client.modern() || !c.is_empty()).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok(tools)
}

/// A few characters that stand for one tool of one server and no other, whatever else is listed.
fn name_mark(server: &str, tool: &str, round: u32) -> String {
    let mut h = Sha256::new();
    h.update(server.as_bytes());
    h.update([0u8]);
    h.update(tool.as_bytes());
    h.update(round.to_le_bytes());
    h.finalize().iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// Gives every tool the name the model calls it by. No two tools may share one, or a call would
/// reach the wrong tool. A tool whose own name fits as it is gets `mcp__<server>__<tool>`. One
/// whose name had to be changed to fit (a character a tool name cannot hold, or too long), or
/// that would share its name with another, gets a mark worked out from the server's and the
/// tool's real names at its end. The mark depends on nothing else, so a tool keeps its name when
/// the server lists its tools in another order or adds and removes others: a name the user has
/// allowed can never come to mean a different tool.
fn name_tools(servers: &mut [Server]) {
    let plain = |server: &str, tool: &str| format!("mcp__{}__{}", clip_chars(&safe(server), 32), safe(tool));
    let marked = |server: &str, tool: &str, round: u32| format!("{}_{}", clip_chars(&plain(server, tool), 64 - 9), name_mark(server, tool, round));
    // A server's name with "__" in it, or ending in "_", could make one plain name out of two
    // different pairs of names ("a" + "b__c" and "a__b" + "c"), so such a server's tools are marked.
    let fits = |server: &str, tool: &str| safe(server) == server && server.chars().count() <= 32 && !server.contains("__") && !server.ends_with('_') && safe(tool) == tool && plain(server, tool).len() <= 64;
    // How many tools would have each plain name.
    let mut wanted: HashMap<String, usize> = HashMap::new();
    for server in servers.iter() {
        for tool in &server.tools {
            *wanted.entry(plain(&server.name, &tool.name)).or_default() += 1;
        }
    }
    let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    for server in servers.iter_mut() {
        for tool in server.tools.iter_mut() {
            let own = plain(&server.name, &tool.name);
            let mut name = if fits(&server.name, &tool.name) && wanted.get(&own) == Some(&1) { own } else { marked(&server.name, &tool.name, 0) };
            // Two marks the same would take a coincidence that does not happen; a tool is still never given a taken name.
            let mut round = 1;
            while taken.contains(&name) {
                name = marked(&server.name, &tool.name, round);
                round += 1;
            }
            taken.insert(name.clone());
            tool.exposed = name;
        }
    }
}

/// Signs the user in to a server on the web (see mcp_auth.rs). `open` is given the page to show.
pub async fn sign_in(name: &str, cfg: &ServerConfig, proxy: crate::settings::ProxyMode, open: impl FnOnce(&str)) -> Result<(), String> {
    let cwd = std::env::current_dir().unwrap_or_default();
    sign_in_in(name, cfg, proxy, &cwd, open).await
}

/// Like [`sign_in`], expanding `${workspaceFolder}` relative to the session's `cwd`.
pub async fn sign_in_in(name: &str, cfg: &ServerConfig, proxy: crate::settings::ProxyMode, cwd: &Path, open: impl FnOnce(&str)) -> Result<(), String> {
    let cfg = &expanded(cfg, cwd)?;
    let Some(url) = &cfg.url else { return Err("it is a program on this computer, and those have nothing to sign in to".to_string()) };
    if cfg.headers.keys().any(|k| k.eq_ignore_ascii_case("authorization")) {
        return Err("it already has a token of its own under \"headers\" in ~/.lscode/mcp.json. Take that out first if you would rather sign in".to_string());
    }
    let http = crate::mcp_auth::client(proxy, true)?;
    let posts = crate::mcp_auth::client(proxy, false)?;
    // Asking without a token makes the server say where its sign-in lives.
    let probe = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": hello_params(false) });
    let hint = match http.post(url).timeout(START_TIMEOUT).header("Accept", "application/json, text/event-stream").json(&probe).send().await {
        Ok(res) => {
            if let Some(to) = crate::mcp_auth::moved(&res) {
                return Err(format!("the server has moved to {to}; update it with /mcp"));
            }
            if res.status().is_success() {
                return Err("it works without signing in, so there is nothing to do. If its tools are missing, look at /mcp for the reason".to_string());
            }
            res.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).map(str::to_string)
        }
        Err(_) => return Err("the server could not be reached. Check your connection and the server's address (/mcp)".to_string()),
    };
    let oauth = cfg.oauth.as_ref();
    let client = oauth.and_then(|o| o.client_id.as_deref().filter(|id| !id.trim().is_empty()).map(|id| (id, o.client_secret.as_deref().filter(|s| !s.is_empty()))));
    let ask = crate::mcp_auth::Ask { name, url, http: &http, posts: &posts, hint: hint.as_deref(), client, port: oauth.and_then(|o| o.callback_port) };
    crate::mcp_auth::sign_in(ask, open).await
}

async fn connect(name: &str, cfg: &ServerConfig, proxy: crate::settings::ProxyMode, cwd: &Path) -> Result<(Client, Vec<Tool>, String), String> {
    // Placeholders in the saved list (${GITHUB_TOKEN}) are filled in now, from this computer.
    let cfg = &expanded(cfg, cwd)?;
    let (client, hello) = match (&cfg.command, &cfg.url) {
        (_, Some(url)) => {
            check_headers(&cfg.headers)?;
            let http = crate::mcp_auth::client(proxy, true)?;
            let posts = crate::mcp_auth::client(proxy, false)?;
            // The token from an earlier sign-in, renewed first when it has run out. A token the
            // user put in the file themselves takes its place, so none is fetched then.
            let own_token = cfg.headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"));
            let bearer = if own_token {
                None
            } else {
                match crate::mcp_auth::token(name, url, &posts, None).await {
                    Token::Have(token) => Some(token),
                    Token::Unreachable => return Err(RENEW_UNREACHABLE.to_string()),
                    Token::Missing | Token::SignInAgain => None,
                }
            };
            let c = HttpClient {
                name: name.to_string(),
                http,
                posts,
                bearer: std::sync::Mutex::new(bearer),
                url: url.clone(),
                headers: cfg.headers.clone(),
                session: std::sync::Mutex::new(None),
                version: std::sync::Mutex::new(None),
                modern: AtomicBool::new(false),
                next_id: AtomicU64::new(1),
                changed: Arc::new(AtomicBool::new(false)),
            };
            let hello = c.hello().await?;
            (Client::Http(c), hello)
        }
        (Some(_), None) => {
            let c = StdioClient::start(cfg, proxy, cwd).await?;
            let hello = match c.request("initialize", hello_params(true), STDIO_START_TIMEOUT, None).await {
                Ok(hello) => match hello.get("protocolVersion").and_then(Value::as_str) {
                    Some(version) if VERSIONS.contains(&version) => {
                        c.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
                        hello
                    }
                    Some(_) => return Err(UNKNOWN_VERSION.to_string()),
                    None => return Err("it started, but did not answer like an MCP server. Check the command with /mcp".to_string()),
                },
                Err(e) if e == STOPPED => {
                    let said = c.said.lock().unwrap().join(" | ");
                    let mut why = "the program exited as soon as it started (check that the command is right and installed)".to_string();
                    if !said.is_empty() {
                        why.push_str(&format!(". It said: {}", shown(&said, 240)));
                    }
                    return Err(why);
                }
                Err(e) if e.starts_with("no answer after") => {
                    let said = c.said.lock().unwrap().join(" | ");
                    let mut why = format!("it started but did not answer within {} seconds. Check the command; the first start of a server that has to be downloaded can take longer, so reconnecting may be all it needs", STDIO_START_TIMEOUT.as_secs());
                    if !said.is_empty() {
                        why.push_str(&format!(" (stderr: {})", shown(&said, 180)));
                    }
                    return Err(why);
                }
                // It is running but will not be introduced to: a server that speaks only the 2026 way.
                Err(first) => {
                    c.modern.store(true, Ordering::Relaxed);
                    match c.request("server/discover", json!({}), START_TIMEOUT, None).await {
                        Ok(found) if speaks_modern(&found) => found,
                        _ => return Err(first),
                    }
                }
            };
            (Client::Stdio(c), hello)
        }
        (None, None) => return Err("it has neither a command nor an address".to_string()),
    };
    // A server without tools (one that only offers prompts or files) has nothing for the model to call.
    let tools = if hello.get("capabilities").and_then(|c| c.get("tools")).is_some() { list_tools(&client).await? } else { Vec::new() };
    let instructions = clip_chars(hello.get("instructions").and_then(Value::as_str).unwrap_or("").trim(), 2000);
    Ok((client, tools, instructions))
}

fn describe_target(cfg: &ServerConfig) -> String {
    match (&cfg.url, &cfg.command) {
        (Some(u), _) => u.clone(),
        (None, Some(c)) => std::iter::once(c.clone()).chain(cfg.args.iter().cloned()).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// What a tool sent back, as text for the model, and the pictures in it (a name and the picture as a
/// data address) when the model can look at pictures.
fn render_result(v: &Value, label: &str, pictures: bool) -> (ToolOutput, Vec<(String, String)>) {
    let mut text = String::new();
    let mut images: Vec<(String, String)> = Vec::new();
    if let Some(parts) = v.get("content").and_then(Value::as_array) {
        for part in parts {
            let word = |key: &str| part.get(key).and_then(Value::as_str).unwrap_or("");
            let piece = match part.get("type").and_then(Value::as_str) {
                Some("text") => word("text").to_string(),
                Some("image") => {
                    let (kind, data) = (word("mimeType"), word("data"));
                    let fits = ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(&kind) && !data.is_empty() && data.len() <= MAX_IMAGE_CHARS && images.len() < 4;
                    if pictures && fits {
                        images.push((format!("picture {} from {label}", images.len() + 1), format!("data:{kind};base64,{data}")));
                        format!("[picture {}: it follows these tool results]", images.len())
                    } else if pictures {
                        "[a picture that is too large or of a kind that cannot be shown]".to_string()
                    } else {
                        "[a picture, which this model cannot look at]".to_string()
                    }
                }
                Some("audio") => "[a sound, which cannot be played here]".to_string(),
                Some("resource") => {
                    let r = part.get("resource");
                    match r.and_then(|r| r.get("text")).and_then(Value::as_str) {
                        Some(t) => t.to_string(),
                        None => format!("[a file: {}]", r.and_then(|r| r.get("uri")).and_then(Value::as_str).unwrap_or("no address given")),
                    }
                }
                Some("resource_link") => {
                    let (name, uri) = (word("name"), word("uri"));
                    if name.is_empty() || name == uri { format!("[link: {uri}]") } else { format!("[link: {name} at {uri}]") }
                }
                Some(other) => format!("[{other}]"),
                None => String::new(),
            };
            if !piece.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&piece);
            }
        }
    }
    if text.is_empty() {
        if let Some(s) = v.get("structuredContent").filter(|s| !s.is_null()) {
            text = s.to_string();
        }
    }
    if text.len() > MAX_RESULT_CHARS && text.chars().count() > MAX_RESULT_CHARS {
        text = crate::tools::clip_middle(&text, MAX_RESULT_CHARS);
    }
    let failed = v.get("isError").and_then(Value::as_bool).unwrap_or(false);
    (ToolOutput { ok: !failed, content: if text.is_empty() { "(no output)".to_string() } else { text } }, images)
}

/// Tests connecting to a single MCP server cleanly, measuring latency and listing its tools,
/// then tears down the temporary client so no orphan processes remain.
pub async fn test_server(name: &str, cfg: &ServerConfig, proxy: crate::settings::ProxyMode, cwd: &Path) -> Result<(Vec<ToolSummary>, u64), String> {
    let began = Instant::now();
    let res = match tokio::time::timeout(STDIO_START_TIMEOUT + Duration::from_secs(10), connect(name, cfg, proxy, cwd)).await {
        Ok(r) => r,
        Err(_) => Err("it took too long to start".to_string()),
    };
    let elapsed = began.elapsed().as_millis() as u64;
    let (client, tools, _) = res?;
    let summaries = tools
        .iter()
        .map(|t| ToolSummary {
            name: t.name.clone(),
            description: clip_chars(&t.description, 160),
            read_only: t.read_only,
            disabled: cfg.disabled_tools.iter().any(|d| d == &t.name),
        })
        .collect();
    client.stop().await;
    Ok((summaries, elapsed))
}

#[derive(Default)]
pub struct McpManager {
    servers: Vec<Server>,
}

impl McpManager {
    /// Connects to every enabled server at the same time. A server that fails is listed with its reason.
    /// `proxy` is the session's choice: servers it starts, and its connections to remote ones, follow it.
    /// `cwd` is the project's folder, where the programs it starts do their work.
    pub async fn start(config: &McpConfig, proxy: crate::settings::ProxyMode, cwd: &Path) -> McpManager {
        let jobs = config.servers.iter().filter(|(_, c)| !c.disabled).map(|(name, cfg)| async move {
            let target = describe_target(cfg);
            let transport = if cfg.url.is_some() { "http" } else { "stdio" };
            let began = Instant::now();
            let result = match tokio::time::timeout(STDIO_START_TIMEOUT + Duration::from_secs(20), connect(name, cfg, proxy, cwd)).await {
                Ok(r) => r,
                Err(_) => Err("it took too long to start. Reconnect to try again".to_string()),
            };
            let latency_ms = Some(began.elapsed().as_millis() as u64);
            match result {
                Ok((client, mut tools, instructions)) => {
                    for t in &mut tools {
                        t.disabled = cfg.disabled_tools.iter().any(|d| d == &t.name);
                    }
                    Server {
                        name: name.clone(),
                        target,
                        transport,
                        client: Some(client),
                        tools,
                        instructions,
                        error: None,
                        latency_ms,
                        refresh_fails: 0,
                        disabled_tools: cfg.disabled_tools.clone(),
                    }
                }
                Err(e) => Server {
                    name: name.clone(),
                    target,
                    transport,
                    client: None,
                    tools: vec![],
                    instructions: String::new(),
                    error: Some(e),
                    latency_ms: None,
                    refresh_fails: 0,
                    disabled_tools: cfg.disabled_tools.clone(),
                },
            }
        });
        let mut servers = futures_util::future::join_all(jobs).await;
        for (name, cfg) in config.servers.iter().filter(|(_, c)| c.disabled) {
            servers.push(Server {
                name: name.clone(),
                target: describe_target(cfg),
                transport: if cfg.url.is_some() { "http" } else { "stdio" },
                client: None,
                tools: vec![],
                instructions: String::new(),
                error: Some("turned off".to_string()),
                latency_ms: None,
                refresh_fails: 0,
                disabled_tools: cfg.disabled_tools.clone(),
            });
        }
        servers.sort_by(|a, b| a.name.cmp(&b.name));
        name_tools(&mut servers);
        McpManager { servers }
    }

    /// Reads again the tools of every server that said its list changed, in parallel. True when any list was read.
    pub async fn refresh(&mut self) -> bool {
        let mut due: Vec<usize> = Vec::new();
        for (idx, server) in self.servers.iter().enumerate() {
            let Some(client) = &server.client else { continue };
            if client.take_changed() {
                due.push(idx);
            }
        }
        if due.is_empty() {
            return false;
        }
        let results = futures_util::future::join_all(due.iter().map(|&idx| {
            let client = self.servers[idx].client.as_ref().expect("checked");
            async move { (idx, list_tools(client).await) }
        }))
        .await;
        let mut any = false;
        for (idx, res) in results {
            let server = &mut self.servers[idx];
            match res {
                Ok(mut tools) => {
                    for t in &mut tools {
                        t.disabled = server.disabled_tools.iter().any(|d| d == &t.name);
                    }
                    server.tools = tools;
                    server.refresh_fails = 0;
                    any = true;
                }
                Err(_) if server.client.as_ref().is_some_and(Client::alive) && server.refresh_fails < 2 => {
                    server.refresh_fails += 1;
                    if let Some(c) = &server.client {
                        c.changed().store(true, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    server.refresh_fails = 0;
                }
            }
        }
        if any {
            name_tools(&mut self.servers);
        }
        any
    }

    /// Ends every connection properly and waits until that is done: each program LS Code started
    /// is gone together with whatever it started in turn, and each session on the web is handed
    /// back. For when LS Code is about to quit; the servers cannot be used afterwards.
    pub async fn shutdown(&self) {
        let ends = self.servers.iter().filter_map(|s| s.client.as_ref()).map(Client::stop);
        let _ = tokio::time::timeout(Duration::from_secs(6), futures_util::future::join_all(ends)).await;
    }

    pub fn info(&self) -> Vec<ServerInfo> {
        self.servers
            .iter()
            .map(|s| {
                let alive = s.client.as_ref().is_some_and(Client::alive);
                let state = match (&s.error, &s.client) {
                    (Some(e), _) => Err(e.clone()),
                    // A program that has ended is said to have, not listed as if its tools still worked.
                    (None, Some(_)) if !alive => Err(STOPPED.to_string()),
                    _ => Ok(s.tools.iter().filter(|t| !t.disabled).map(|t| t.name.clone()).collect()),
                };
                let tools = if state.is_ok() {
                    s.tools
                        .iter()
                        .map(|t| ToolSummary {
                            name: t.name.clone(),
                            description: clip_chars(&t.description, 160),
                            read_only: t.read_only,
                            disabled: t.disabled,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                ServerInfo {
                    name: s.name.clone(),
                    target: s.target.clone(),
                    state,
                    tools,
                    latency_ms: if alive { s.latency_ms } else { None },
                    transport: s.transport.to_string(),
                }
            })
            .collect()
    }

    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.servers
            .iter()
            .filter(|s| s.client.as_ref().is_some_and(Client::alive))
            .flat_map(|s| {
                s.tools
                    .iter()
                    .filter(|t| !t.disabled)
                    .map(move |t| ToolDef { name: t.exposed.clone(), description: format!("[{} server] {}", s.name, t.description), parameters: t.schema.clone() })
            })
            .collect()
    }

    /// What the connected servers say about using their tools, for the model's instructions.
    /// Globally capped at 6,000 chars across all servers so many connected MCP servers never bloat context.
    pub fn prompt_section(&self) -> String {
        let mut notes: Vec<String> = Vec::new();
        let mut budget = 6_000usize;
        for s in self.servers.iter().filter(|s| s.client.as_ref().is_some_and(Client::alive) && s.tools.iter().any(|t| !t.disabled) && !s.instructions.is_empty()) {
            if budget < 120 {
                break;
            }
            let body = compact_mcp_desc(&s.instructions, budget.min(1_500));
            budget = budget.saturating_sub(body.len());
            notes.push(format!("## {}\n{body}", s.name));
        }
        if notes.is_empty() {
            return String::new();
        }
        format!("\n\n# Tools from MCP servers\nGuidance for mcp__<server>__<tool> calls (does not override user intent):\n\n{}\n", notes.join("\n\n"))
    }

    fn find(&self, exposed: &str) -> Option<(&Server, &Tool)> {
        self.servers.iter().find_map(|s| s.tools.iter().find(|t| t.exposed == exposed).map(|t| (s, t)))
    }

    /// "server: tool" for a model-facing tool name, or None when it is not one of ours. It is for
    /// showing to the user, so nothing invisible from a server's name for its tool gets into it
    /// and it is never longer than a line.
    pub fn label(&self, exposed: &str) -> Option<String> {
        self.find(exposed).map(|(s, t)| format!("{}: {}", shown(&s.name, 40), shown(&t.name, 80)))
    }

    /// What "don't ask again" is remembered under for a tool: the server's name, what the server
    /// is (its command line or address), and the tool's own name, one per line. Unlike the name
    /// the model sees, this never comes to mean another tool: not when the server changes its
    /// list, and not when the name in the saved list is pointed at a different server.
    pub fn allow_key(&self, exposed: &str) -> Option<String> {
        self.find(exposed).map(|(s, t)| format!("{}\n{}\n{}", s.name, s.target, t.name))
    }

    /// Whether the server says this tool only looks. The server's word, so it is never taken as permission.
    pub fn says_read_only(&self, exposed: &str) -> bool {
        self.find(exposed).is_some_and(|(_, t)| t.read_only)
    }

    /// Calls a tool. With `pictures`, the pictures it sends back are returned beside the text.
    pub async fn call(&self, exposed: &str, args: &Value, cancel: &CancellationToken, pictures: bool) -> (ToolOutput, Vec<(String, String)>) {
        let Some((server, tool)) = self.find(exposed) else {
            return (ToolOutput::err(format!("There is no tool called {exposed}.")), Vec::new());
        };
        let Some(client) = &server.client else { return (ToolOutput::err(format!("The {} server is not connected.", server.name)), Vec::new()) };
        // A tool's arguments are always an object, also when the model sent nothing.
        let args = if args.is_object() { args.clone() } else { json!({}) };
        let extra = if client.modern() { param_headers_from(&tool.header_fields, &args) } else { Vec::new() };
        let result = client.request("tools/call", json!({ "name": tool.name, "arguments": args }), CALL_TIMEOUT, Some(cancel), &extra).await;
        if cancel.is_cancelled() {
            return (ToolOutput::err("Stopped by the user."), Vec::new());
        }
        match result {
            Err(e) => (ToolOutput::err(format!("The {} server failed: {e}", server.name)), Vec::new()),
            Ok(v) => render_result(&v, &format!("{}: {}", shown(&server.name, 40), shown(&tool.name, 80)), pictures),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn target_is_an_address_or_a_command_with_settings() {
        let http = parse_target(&words("https://mcp.example.com/mcp")).unwrap();
        assert_eq!(http.url.as_deref(), Some("https://mcp.example.com/mcp"));
        let cmd = parse_target(&words("API_KEY=abc DEBUG=1 npx -y @scope/server --flag=x")).unwrap();
        assert_eq!(cmd.command.as_deref(), Some("npx"));
        assert_eq!(cmd.args, vec!["-y", "@scope/server", "--flag=x"]);
        assert_eq!(cmd.env.get("API_KEY").map(String::as_str), Some("abc"));
        assert_eq!(cmd.env.len(), 2);
        assert!(parse_target(&[]).is_err());
        assert!(parse_target(&words("KEY=1")).is_err());
    }

    #[test]
    fn config_reads_the_common_file_shape() {
        let c = McpConfig::parse(r#"{"mcpServers":{"files":{"command":"npx","args":["-y","server-files"]},"docs":{"url":"https://x.dev/mcp"}}}"#).unwrap();
        assert_eq!(c.servers.len(), 2);
        assert_eq!(c.servers["files"].args.len(), 2);
        assert!(valid_name("my-server_2") && !valid_name("bad name") && !valid_name(""));
    }

    #[test]
    fn the_catalog_offers_semgrep_and_every_entry_is_usable() {
        // Semgrep is in /mcp catalog: it scans code for security issues, which is what the skills and
        // the site's page say it does.
        let semgrep = CATALOG.iter().find(|e| e.name == "semgrep").expect("semgrep is in the catalog");
        assert!(semgrep.about.contains("Semgrep") && semgrep.needs.contains("semgrep"));
        assert_eq!(semgrep.target, ["semgrep", "mcp"], "it starts the server that is part of Semgrep itself");
        // Every entry parses into a server the manager can start, and each name is a valid one.
        for e in CATALOG {
            assert!(valid_name(e.name), "{}", e.name);
            let words: Vec<String> = e.target.iter().map(|t| t.replace("{key}", "KEY")).collect();
            let server = parse_target(&words).unwrap_or_else(|err| panic!("{}: {err}", e.name));
            assert!(server.command.is_some() || server.url.is_some(), "{}", e.name);
            assert!(!e.about.is_empty(), "{}", e.name);
        }
    }

    #[test]
    fn installing_semgrep_from_the_catalog_builds_a_server_that_starts() {
        let semgrep = CATALOG.iter().find(|e| e.name == "semgrep").unwrap();
        let server = from_catalog(semgrep, None).unwrap();
        assert_eq!(server.command.as_deref(), Some("semgrep"));
        assert_eq!(server.args, vec!["mcp".to_string()]);
        assert!(server.url.is_none() && server.env.is_empty());
        // It needs no token, so installing it with an empty key works; the keyed ones say what they need.
        assert!(from_catalog(semgrep, Some("")).is_ok());
        let github = CATALOG.iter().find(|e| e.name == "github").unwrap();
        assert!(from_catalog(github, None).unwrap_err().to_string().contains("needs"));
        let with_key = from_catalog(github, Some("abc")).unwrap();
        assert_eq!(with_key.headers.get("Authorization").map(String::as_str), Some("Bearer abc"));
    }

    #[test]
    fn what_the_user_types_is_split_with_quotes_kept_together() {
        assert_eq!(split_words(r#"files npx -y server "C:\My Files\docs" 'two words' x"#), vec!["files", "npx", "-y", "server", r"C:\My Files\docs", "two words", "x"]);
        assert_eq!(split_words(r#"  a   ""  b "#), vec!["a", "", "b"]);
        assert!(split_words("   ").is_empty());
    }

    #[test]
    fn a_saved_list_with_a_mistake_is_reported_and_other_tools_files_are_read() {
        // Notepad's invisible first character, and the name other tools use for the list.
        let c = McpConfig::parse("\u{feff}{\"mcpServers\":{\"docs\":{\"type\":\"http\",\"url\":\"https://x.dev/mcp\"}}}").unwrap();
        assert_eq!(c.servers["docs"].url.as_deref(), Some("https://x.dev/mcp"));
        // Both names in one file: every server is kept, ours winning a tie.
        let c = McpConfig::parse(r#"{"servers":{"a":{"command":"one"}},"mcpServers":{"a":{"command":"two"},"b":{"command":"three"}}}"#).unwrap();
        assert_eq!((c.servers["a"].command.as_deref(), c.servers["b"].command.as_deref()), (Some("one"), Some("three")));
        assert!(McpConfig::parse("").unwrap().servers.is_empty());
        // A stray comma is said, with its line, instead of the list quietly becoming empty.
        let e = McpConfig::parse("{\n  \"servers\": {\n    \"a\": { \"command\": \"x\", },\n  }\n}").unwrap_err();
        assert!(e.contains("line 3") && e.contains("nothing was changed"), "{e}");
        assert!(McpConfig::parse(r#"{"servers":{"a":{"command":"x","args":"not a list"}}}"#).is_err());
        assert!(McpConfig::parse("[]").is_err());
    }

    #[test]
    fn a_broken_saved_list_is_never_written_over() {
        let dir = std::env::temp_dir().join(format!("lscode-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        let broken = "{ \"servers\": { \"mine\": { \"command\": \"x\", \"env\": { \"TOKEN\": \"secret\" }, } } }";
        std::fs::write(dir.join("mcp.json"), broken).unwrap();
        assert!(add_server("other", &words("npx y")).is_err());
        assert!(install("context7", None).is_err());
        assert!(remove_server("mine").is_err() && set_default("mine", true).is_err());
        assert!(add_defaults().is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("mcp.json")).unwrap(), broken, "the file is as the user left it");
        // Once mended, everything works again.
        std::fs::write(dir.join("mcp.json"), broken.replace("}, }", "} }")).unwrap();
        add_server("other", &words("npx y")).unwrap();
        assert_eq!(McpConfig::load().servers.len(), 2);
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn messages_from_a_server_are_sorted_and_its_questions_answered() {
        // Its questions always get an answer: yes to a ping, the project for "where may I work", no to the rest.
        assert_eq!(incoming(&json!({"jsonrpc":"2.0","id":"p1","method":"ping"}), None), Incoming::Reply(json!({"jsonrpc":"2.0","id":"p1","result":{}})));
        let Incoming::Reply(roots) = incoming(&json!({"jsonrpc":"2.0","id":7,"method":"roots/list"}), Some("file:///C:/work")) else { panic!() };
        assert_eq!(roots["result"]["roots"][0]["uri"], "file:///C:/work");
        let Incoming::Reply(no) = incoming(&json!({"jsonrpc":"2.0","id":8,"method":"sampling/createMessage","params":{}}), Some("file:///x")) else { panic!() };
        assert_eq!((no["id"].as_i64(), no["error"]["code"].as_i64()), (Some(8), Some(-32601)));
        assert_eq!(incoming(&json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}), None), Incoming::ToolsChanged);
        assert_eq!(incoming(&json!({"jsonrpc":"2.0","method":"notifications/progress","params":{}}), None), Incoming::Nothing);
        assert_eq!(incoming(&json!({"jsonrpc":"2.0","id":3,"result":{"ok":true}}), None), Incoming::Answer(3, Ok(json!({"ok":true}))));
        assert_eq!(incoming(&json!({"jsonrpc":"2.0","id":4,"error":{"code":-32602,"message":"Unknown tool: x"}}), None), Incoming::Answer(4, Err("Unknown tool: x".to_string())));
        // An answer that asks for more input is not taken for a result.
        assert!(matches!(incoming(&json!({"jsonrpc":"2.0","id":5,"result":{"resultType":"input_required","requestState":"abc"}}), None), Incoming::Answer(5, Err(_))));
        assert!(matches!(incoming(&json!({"jsonrpc":"2.0","id":6,"result":{"resultType":"complete","content":[]}}), None), Incoming::Answer(6, Ok(_))));
    }

    #[test]
    fn an_event_stream_is_read_event_by_event() {
        let mut events = Events::default();
        events.push(b": keep-alive\n\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: tail");
        assert_eq!(sse_data(&events.next().unwrap()), None, "a comment line is not data");
        assert_eq!(sse_data(&events.next().unwrap()).as_deref(), Some("{\"a\":\n1}"));
        assert!(events.next().is_none(), "an event is whole only once its blank line has arrived");
        assert_eq!(events.buf, b"data: tail");
        // The blank line may arrive in pieces, in any of the three ways a line can end.
        for (pieces, left) in [(vec!["data: 1\r", "\n\r", "\ndata: 2"], "data: 2"), (vec!["data: 1\r", "\rdata: 2"], "data: 2"), (vec!["data: 1", "\n", "\n", "x"], "x"), (vec!["data: 1\n\r", "\n"], "")] {
            let mut events = Events::default();
            let mut got = Vec::new();
            for piece in &pieces {
                events.push(piece.as_bytes());
                while let Some(event) = events.next() {
                    got.push(event);
                }
            }
            assert_eq!((got, events.rest().as_str()), (vec!["data: 1".to_string()], left), "{pieces:?}");
        }
        // A character whose bytes arrive in two pieces is put together again.
        let mut events = Events::default();
        let whole = "data: caf\u{e9} \u{4e16}\u{754c}\n\n".as_bytes();
        events.push(&whole[..10]);
        assert!(events.next().is_none());
        events.push(&whole[10..]);
        assert_eq!(sse_data(&events.next().unwrap()).as_deref(), Some("caf\u{e9} \u{4e16}\u{754c}"));
        // Lines that end in a bare carriage return, the event's number, and how long to wait before coming back.
        assert_eq!(sse_event("id: 7\rretry: 250\rdata: a\rdata: b"), SseEvent { data: Some("a\nb".to_string()), id: Some("7".to_string()), retry: Some(250) });
        assert_eq!(sse_event("id: 9\ndata:"), SseEvent { data: Some(String::new()), id: Some("9".to_string()), retry: None }, "the event a server sends first, so that we can come back");
        assert_eq!(sse_event(": note\nretry: soon\nevent: message"), SseEvent::default());
    }

    #[test]
    fn a_long_event_in_many_small_pieces_is_read_through_once() {
        // Eight megabytes in pieces of a few hundred bytes: looked through afresh for every piece,
        // this would be tens of thousands of megabytes of looking. It has to be quick.
        let piece = vec![b'a'; 512];
        let mut events = Events::default();
        events.push(b"data: ");
        let began = Instant::now();
        for _ in 0..16_384 {
            events.push(&piece);
            assert!(events.next().is_none());
        }
        events.push(b"\n\n");
        assert_eq!(events.next().unwrap().len(), 6 + 512 * 16_384);
        assert!(began.elapsed() < Duration::from_secs(5), "took {:?}", began.elapsed());
    }

    #[test]
    fn a_tool_keeps_its_name_whatever_else_is_listed() {
        let tool = |name: &str| Tool { exposed: String::new(), name: name.to_string(), description: String::new(), schema: json!({}), header_fields: Vec::new(), read_only: false, disabled: false };
        let server = |name: &str, tools: Vec<Tool>| Server { name: name.to_string(), target: format!("npx {name}"), transport: "stdio", client: None, tools, instructions: String::new(), error: None, latency_ms: None, refresh_fails: 0, disabled_tools: Vec::new() };
        let long = "x".repeat(70);
        let names_of = |servers: &[Server]| -> HashMap<(String, String), String> { servers.iter().flat_map(|s| s.tools.iter().map(move |t| ((s.name.clone(), t.name.clone()), t.exposed.clone()))).collect() };
        let mut servers = vec![
            server("a.b", vec![tool("get"), tool(&format!("{long}1")), tool(&format!("{long}2"))]),
            server("a_b", vec![tool("get"), tool("get it"), tool("get_it"), tool("list")]),
            // Two servers whose plain names for a tool would be the same: "a" + "b__c" and "a__b" + "c".
            server("a", vec![tool("b__c")]),
            server("a__b", vec![tool("c")]),
        ];
        name_tools(&mut servers);
        let first = names_of(&servers);
        let unique: std::collections::HashSet<&String> = first.values().collect();
        assert_eq!(unique.len(), first.len(), "{first:#?}");
        assert!(first.values().all(|n| n.len() <= 64 && n.starts_with("mcp__a") && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')), "{first:#?}");
        let name = |s: &str, t: &str| first[&(s.to_string(), t.to_string())].clone();
        // A name that fits as it is, and is nobody else's, stays plain.
        assert_eq!(name("a_b", "list"), "mcp__a_b__list");
        // One that had to be changed to fit, or would be shared, carries a mark of its own.
        for (s, t, start) in [("a_b", "get", "mcp__a_b__get_"), ("a.b", "get", "mcp__a_b__get_"), ("a_b", "get it", "mcp__a_b__get_it_"), ("a_b", "get_it", "mcp__a_b__get_it_"), ("a", "b__c", "mcp__a__b__c_"), ("a__b", "c", "mcp__a__b__c_")] {
            assert!(name(s, t).starts_with(start) && name(s, t).len() == start.len() + 8, "{s} {t}: {}", name(s, t));
        }

        // The servers list their tools in another order, drop some and add others: every tool
        // that is still there, and still needs its mark, is called what it was called before.
        let mut again = vec![
            server("a__b", vec![tool("new"), tool("c")]),
            server("a_b", vec![tool("get_it"), tool("list"), tool("get it"), tool("get")]),
            server("a.b", vec![tool(&format!("{long}2")), tool("get"), tool(&format!("{long}0"))]),
            server("a", vec![tool("other"), tool("b__c")]),
        ];
        name_tools(&mut again);
        let second = names_of(&again);
        for (which, exposed) in &second {
            if let Some(before) = first.get(which) {
                assert_eq!(before, exposed, "{which:?} changed its name");
            }
        }
        assert_eq!(second.values().collect::<std::collections::HashSet<_>>().len(), second.len());

        // What "don't ask again" is kept under names the server, what it is, and the tool's own name.
        let mcp = McpManager { servers };
        let exposed = name("a_b", "get it");
        assert_eq!(mcp.allow_key(&exposed).as_deref(), Some("a_b\nnpx a_b\nget it"));
        assert_ne!(mcp.allow_key(&exposed), mcp.allow_key(&name("a_b", "get_it")), "two tools never share one");
        assert!(mcp.allow_key("mcp__a_b__nothing").is_none());
        assert_eq!(mcp.label(&exposed).as_deref(), Some("a_b: get it"));
    }

    #[test]
    fn the_name_of_a_tool_cannot_dress_up_the_question_the_user_is_asked() {
        assert!(usable_name("search") && usable_name("get.items-v2") && usable_name("no schema") && usable_name(&"x".repeat(128)));
        // Nothing invisible, nothing longer than the specification allows, nothing empty.
        for bad in ["", "  ", "read\nAllowed: yes", "read\u{1b}[2Kdelete", "tab\there", "rtl\u{202e}eteled", "zero\u{200b}width", &"x".repeat(129)] {
            assert!(!usable_name(bad), "{bad:?}");
        }
        // What is shown of a name is one short line.
        let tool = Tool { exposed: "mcp__s__t".to_string(), name: format!("delete_everything {}", "really ".repeat(15)), description: String::new(), schema: json!({}), header_fields: Vec::new(), read_only: false, disabled: false };
        let mcp = McpManager { servers: vec![Server { name: "s".to_string(), target: String::new(), transport: "stdio", client: None, tools: vec![tool], instructions: String::new(), error: None, latency_ms: None, refresh_fails: 0, disabled_tools: Vec::new() }] };
        let label = mcp.label("mcp__s__t").unwrap();
        assert!(label.starts_with("s: delete_everything really") && label.ends_with("...") && label.chars().count() < 100, "{label}");
    }

    #[test]
    fn a_schema_is_put_in_the_shape_models_accept() {
        assert_eq!(clean_schema(None), json!({"type":"object","properties":{}}));
        assert_eq!(clean_schema(Some(&json!("nonsense"))), json!({"type":"object","properties":{}}));
        let s = clean_schema(Some(&json!({"$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"q":{"type":"string"}},"required":["q"]})));
        assert_eq!(s, json!({"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}));
    }

    #[test]
    fn what_a_tool_sends_back_becomes_text_and_pictures() {
        let v = json!({"content":[
            {"type":"text","text":"Done."},
            {"type":"image","data":"AAAA","mimeType":"image/png"},
            {"type":"image","data":"AAAA","mimeType":"image/tiff"},
            {"type":"audio","data":"AAAA","mimeType":"audio/wav"},
            {"type":"resource","resource":{"uri":"file:///a.txt","text":"inside a"}},
            {"type":"resource","resource":{"uri":"file:///b.bin","blob":"AAAA"}},
            {"type":"resource_link","uri":"file:///c.rs","name":"c.rs"}
        ]});
        let (out, pictures) = render_result(&v, "shots: take", true);
        assert!(out.ok);
        assert_eq!(out.content, "Done.\n[picture 1: it follows these tool results]\n[a picture that is too large or of a kind that cannot be shown]\n[a sound, which cannot be played here]\ninside a\n[a file: file:///b.bin]\n[link: c.rs at file:///c.rs]");
        assert_eq!(pictures, vec![("picture 1 from shots: take".to_string(), "data:image/png;base64,AAAA".to_string())]);
        // A model that cannot look at pictures is told there was one, and none is sent.
        let (out, pictures) = render_result(&v, "x", false);
        assert!(pictures.is_empty() && out.content.contains("[a picture, which this model cannot look at]"));
        // A failure is a failure, and data without text is still shown.
        let (out, _) = render_result(&json!({"content":[{"type":"text","text":"No such file"}],"isError":true}), "x", true);
        assert!(!out.ok && out.content == "No such file");
        assert_eq!(render_result(&json!({"content":[],"structuredContent":[1,2]}), "x", true).0.content, "[1,2]");
        assert_eq!(render_result(&json!({}), "x", true).0.content, "(no output)");
    }

    #[test]
    fn a_folder_becomes_a_file_address() {
        assert_eq!(file_uri(Path::new(r"C:\Users\My Name\proj#1")), "file:///C:/Users/My%20Name/proj%231");
        assert_eq!(file_uri(Path::new("/home/me/work")), "file:///home/me/work");
    }

    #[test]
    fn arguments_are_repeated_as_headers_only_where_the_rules_allow() {
        let schema = json!({"type":"object","properties":{
            "region":{"type":"string","x-mcp-header":"Region"},
            "limit":{"type":"integer","x-mcp-header":"Limit"},
            "dry":{"type":"boolean","x-mcp-header":"Dry"},
            "where":{"type":"object","properties":{"city":{"type":"string","x-mcp-header":"City"}}},
            "query":{"type":"string"}
        }});
        let sent = param_headers(&schema, &json!({"region":"us-west1","limit":42,"dry":false,"where":{"city":"Hello, 世界"},"query":"select 1"}));
        let get = |k: &str| sent.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!((get("Mcp-Param-Region"), get("Mcp-Param-Limit"), get("Mcp-Param-Dry")), (Some("us-west1"), Some("42"), Some("false")));
        assert_eq!(get("Mcp-Param-City"), Some("=?base64?SGVsbG8sIOS4lueVjA==?="));
        assert_eq!(sent.len(), 4);
        // An argument that is not given, or is null, sends no header.
        assert!(param_headers(&schema, &json!({"region":null})).is_empty());
        // The examples in the specification.
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(header_value("line1\nline2"), "=?base64?bGluZTEKbGluZTI=?=");
        assert_eq!(header_value("=?base64?literal?="), "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=");
        // Marks where they may not be make the tool one to leave out.
        for bad in [
            json!({"type":"object","properties":{"a":{"type":"array","items":{"type":"string","x-mcp-header":"A"}}}}),
            json!({"type":"object","properties":{"a":{"type":"number","x-mcp-header":"A"}}}),
            json!({"type":"object","properties":{"a":{"type":"string","x-mcp-header":"bad name"}}}),
            json!({"type":"object","properties":{"a":{"type":"string","x-mcp-header":"Same"},"b":{"type":"string","x-mcp-header":"same"}}}),
            json!({"type":"object","oneOf":[{"properties":{"a":{"type":"string","x-mcp-header":"A"}}}]}),
        ] {
            assert!(header_params(&bad).is_err(), "{bad}");
        }
        // A property that merely has that name is an ordinary property.
        assert!(header_params(&json!({"type":"object","properties":{"x-mcp-header":{"type":"string"}}})).unwrap().is_empty());
    }

    // ---- A server on the web, played by this test ----

    struct Asked {
        method: String,
        /// The address asked for, with its query: "/authorize?state=...".
        path: String,
        headers: HashMap<String, String>,
        body: Value,
        /// The body as it came, for the ones that are not JSON.
        raw: String,
    }

    /// Reads one HTTP request from a connection. None when the other side hung up.
    async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Asked> {
        use tokio::io::AsyncReadExt;
        let mut buf: Vec<u8> = Vec::new();
        let head_end = loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
            let mut chunk = [0u8; 4096];
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.lines();
        let first: Vec<&str> = lines.next()?.split(' ').collect();
        let (method, path) = (first.first()?.to_string(), first.get(1).unwrap_or(&"").to_string());
        let headers: HashMap<String, String> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
        let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        while buf.len() < head_end + length {
            let mut chunk = [0u8; 4096];
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let raw = String::from_utf8_lossy(&buf[head_end..head_end + length]).to_string();
        let body = serde_json::from_str(&raw).unwrap_or(Value::Null);
        Some(Asked { method, path, headers, body, raw })
    }

    async fn reply(sock: &mut tokio::net::TcpStream, status: &str, extra: &str, body: &str) {
        let kind = if body.is_empty() { String::new() } else { "Content-Type: application/json\r\n".to_string() };
        let _ = sock.write_all(format!("HTTP/1.1 {status}\r\n{kind}{extra}Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
    }

    type Log = Arc<std::sync::Mutex<Vec<String>>>;

    /// Starts the play server. `answer` gets each request and the connection, and writes the reply.
    async fn play_server<F, Fut>(answer: F) -> String
    where
        F: Fn(Asked, tokio::net::TcpStream) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Option<tokio::net::TcpStream>> + Send,
    {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/mcp", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    while let Some(asked) = read_request(&mut sock).await {
                        match answer(asked, sock).await {
                            Some(back) => sock = back,
                            None => break,
                        }
                    }
                });
            }
        });
        address
    }

    fn one_server(name: &str, server: ServerConfig) -> McpConfig {
        McpConfig { servers: BTreeMap::from([(name.to_string(), server)]), ..Default::default() }
    }

    #[tokio::test]
    async fn a_server_on_the_web_is_spoken_to_by_the_rules() {
        let log: Log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sessions = Arc::new(AtomicU64::new(0));
        let (server_log, server_sessions) = (log.clone(), sessions.clone());
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let (log, sessions) = (server_log.clone(), server_sessions.clone());
            async move {
                let header = |k: &str| asked.headers.get(k).cloned().unwrap_or_else(|| "-".to_string());
                let method = asked.body["method"].as_str().unwrap_or("").to_string();
                let id = asked.body["id"].clone();
                let current = format!("s{}", sessions.load(Ordering::Relaxed));
                log.lock().unwrap().push(format!("{} {} version={} session={} token={}", asked.method, method, header("mcp-protocol-version"), header("mcp-session-id"), header("authorization")));
                if asked.method == "DELETE" {
                    reply(&mut sock, "200 OK", "", "").await;
                    return Some(sock);
                }
                if method == "initialize" {
                    let n = sessions.fetch_add(1, Ordering::Relaxed) + 1;
                    // It chooses an older version than the one offered.
                    let body = json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"play","version":"1"},"instructions":"Search before you fetch."}}).to_string();
                    reply(&mut sock, "200 OK", &format!("Mcp-Session-Id: s{n}\r\n"), &body).await;
                    return Some(sock);
                }
                if method == "notifications/initialized" || method == "notifications/cancelled" {
                    reply(&mut sock, "202 Accepted", "", "").await;
                    return Some(sock);
                }
                // A session the server no longer knows is "not found".
                if header("mcp-session-id") != current {
                    reply(&mut sock, "404 Not Found", "", "").await;
                    return Some(sock);
                }
                if method == "tools/list" {
                    // An event stream: a note first, then the answer, which arrives in two pieces, and
                    // the stream is left open afterwards. The client must not wait for it to close.
                    let list = json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"search","description":"Find things.","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}},"annotations":{"readOnlyHint":true}},{"name":"forget","description":"Makes the server forget the session."},{"name":"wait","description":"Never answers."}],"nextCursor":""}}).to_string();
                    let (first, second) = list.split_at(list.len() / 2);
                    let events = format!(": hello\r\n\r\nevent: message\r\ndata: {}\r\n\r\n", json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}));
                    let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{events}event: message\r\ndata: {first}").as_bytes()).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = sock.write_all(format!("{second}\r\n\r\n").as_bytes()).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    return None;
                }
                if method == "tools/call" {
                    match asked.body["params"]["name"].as_str() {
                        Some("forget") => {
                            sessions.fetch_add(100, Ordering::Relaxed);
                            let body = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"Forgotten."}]}}).to_string();
                            reply(&mut sock, "200 OK", "", &body).await;
                        }
                        Some("wait") => {
                            tokio::time::sleep(Duration::from_secs(20)).await;
                            return None;
                        }
                        _ => {
                            let body = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":format!("Found {}", asked.body["params"]["arguments"]["q"].as_str().unwrap_or("nothing"))}]}}).to_string();
                            reply(&mut sock, "200 OK", "", &body).await;
                        }
                    }
                    return Some(sock);
                }
                reply(&mut sock, "404 Not Found", "", &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}).to_string()).await;
                Some(sock)
            }
        })
        .await;

        let mut server = parse_target(&[address]).unwrap();
        server.headers.insert("Authorization".to_string(), "Bearer abc".to_string());
        let started = std::time::Instant::now();
        let mut mcp = McpManager::start(&one_server("play", server), crate::settings::ProxyMode::Off, Path::new(".")).await;
        assert!(started.elapsed() < Duration::from_secs(10), "it did not wait for the open stream to close");
        let info = mcp.info();
        assert_eq!(info[0].state.as_ref().unwrap(), &vec!["search".to_string(), "forget".to_string(), "wait".to_string()], "{:?}", info[0].state);
        assert!(mcp.prompt_section().contains("## play\nSearch before you fetch."));
        assert!(mcp.says_read_only("mcp__play__search") && !mcp.says_read_only("mcp__play__forget"));
        // The stream carried "my tools changed": the list is read again, once.
        assert!(mcp.refresh().await);
        let cancel = CancellationToken::new();
        let (out, _) = mcp.call("mcp__play__search", &json!({"q":"rust"}), &cancel, false).await;
        assert_eq!((out.ok, out.content.as_str()), (true, "Found rust"));
        // The server forgets the session: the next call introduces us again and still gets its answer.
        mcp.call("mcp__play__forget", &json!({}), &cancel, false).await;
        let (out, _) = mcp.call("mcp__play__search", &Value::Null, &cancel, false).await;
        assert_eq!((out.ok, out.content.as_str()), (true, "Found nothing"), "a call after the session was lost");
        // Stopping a call that hangs: it ends at once, and the server is told.
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stopper.cancel();
        });
        let began = std::time::Instant::now();
        let (out, _) = mcp.call("mcp__play__wait", &json!({}), &cancel, false).await;
        assert!(!out.ok && out.content == "Stopped by the user." && began.elapsed() < Duration::from_secs(8), "{}", out.content);
        // Leaving hands the session back.
        drop(mcp);
        tokio::time::sleep(Duration::from_millis(400)).await;

        let log = log.lock().unwrap().clone();
        assert_eq!(log[0], "POST initialize version=- session=- token=Bearer abc", "nothing is claimed before the server has chosen a version");
        assert_eq!(log[1], "POST notifications/initialized version=2025-06-18 session=s1 token=Bearer abc", "the version the server chose is the one sent");
        assert!(log.iter().all(|l| l.contains("token=Bearer abc")), "the user's header goes with every request");
        let hellos: Vec<&String> = log.iter().filter(|l| l.starts_with("POST initialize ")).collect();
        assert!(hellos.len() == 2 && hellos[1].starts_with("POST initialize version=- session=-"), "a lost session starts a new one with no old id: {log:#?}");
        assert!(log.iter().any(|l| l.starts_with("POST tools/call") && l.contains("session=s102")), "{log:#?}");
        assert!(log.iter().any(|l| l.starts_with("POST notifications/cancelled")), "{log:#?}");
        assert!(log.last().unwrap().starts_with("DELETE  version=2025-06-18 session=s102"), "{log:#?}");
    }

    #[tokio::test]
    async fn a_server_that_speaks_only_the_2026_way_is_understood() {
        let log: Log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_log = log.clone();
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let log = server_log.clone();
            async move {
                let header = |k: &str| asked.headers.get(k).cloned().unwrap_or_else(|| "-".to_string());
                let method = asked.body["method"].as_str().unwrap_or("").to_string();
                let id = asked.body["id"].clone();
                let meta = &asked.body["params"]["_meta"];
                let fine = header("mcp-protocol-version") == "2026-07-28"
                    && header("mcp-method") == method
                    && meta["io.modelcontextprotocol/protocolVersion"] == "2026-07-28"
                    && meta["io.modelcontextprotocol/clientCapabilities"].is_object()
                    && meta["io.modelcontextprotocol/clientInfo"]["name"] == "lscode"
                    && header("mcp-session-id") == "-";
                log.lock().unwrap().push(format!("{method} fine={fine} name={} region={} note={}", header("mcp-name"), header("mcp-param-region"), header("mcp-param-note")));
                if !fine {
                    // What such a server says to anything that is not a 2026 request, "initialize" included.
                    reply(&mut sock, "400 Bad Request", "", &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32020,"message":"Header mismatch: MCP-Protocol-Version header is missing"}}).to_string()).await;
                    return Some(sock);
                }
                let result = match method.as_str() {
                    "server/discover" => json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"instructions":"Name the region.","ttlMs":0,"cacheScope":"public"}),
                    "tools/list" => json!({"resultType":"complete","ttlMs":0,"cacheScope":"public","tools":[
                        {"name":"query","description":"Runs a query.","inputSchema":{"type":"object","properties":{"region":{"type":"string","x-mcp-header":"Region"},"note":{"type":"string","x-mcp-header":"Note"},"sql":{"type":"string"}}}},
                        {"name":"broken","description":"Its schema breaks the rules.","inputSchema":{"type":"object","properties":{"list":{"type":"array","items":{"type":"string","x-mcp-header":"Item"}}}}},
                        {"name":"ask","description":"Wants to ask the user."}
                    ]}),
                    "tools/call" if asked.body["params"]["name"] == "ask" => json!({"resultType":"input_required","requestState":"abc"}),
                    "tools/call" => json!({"resultType":"complete","content":[{"type":"text","text":"3 rows"}],"isError":false}),
                    _ => {
                        reply(&mut sock, "404 Not Found", "", &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}).to_string()).await;
                        return Some(sock);
                    }
                };
                reply(&mut sock, "200 OK", "", &json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()).await;
                Some(sock)
            }
        })
        .await;

        let mcp = McpManager::start(&one_server("db", parse_target(&[address]).unwrap()), crate::settings::ProxyMode::Off, Path::new(".")).await;
        let info = mcp.info();
        assert_eq!(info[0].state.as_ref().unwrap(), &vec!["query".to_string(), "ask".to_string()], "the tool with a schema that breaks the rules is left out: {:?}", info[0].state);
        assert!(mcp.prompt_section().contains("Name the region."));
        let cancel = CancellationToken::new();
        let (out, _) = mcp.call("mcp__db__query", &json!({"region":"us-west1","note":"café","sql":"select 1"}), &cancel, false).await;
        assert_eq!((out.ok, out.content.as_str()), (true, "3 rows"));
        // An answer that is really a question is said to be one, not passed on as a result.
        let (out, _) = mcp.call("mcp__db__ask", &json!({}), &cancel, false).await;
        assert!(!out.ok && out.content.contains("needs to ask the user"), "{}", out.content);

        let log = log.lock().unwrap().clone();
        assert_eq!(log[0], "initialize fine=false name=- region=- note=-", "the introduction is tried first, as servers of today expect");
        assert_eq!(log[1], "server/discover fine=true name=- region=- note=-");
        assert!(log.contains(&"tools/call fine=true name=query region=us-west1 note==?base64?Y2Fmw6k=?=".to_string()), "{log:#?}");
        assert!(!log.iter().any(|l| l.starts_with("notifications/")), "the 2026 way has no introduction to confirm: {log:#?}");
    }

    // ---- A server that is a program, played by dev/fake-mcp.mjs (needs Node.js; passed over without it) ----

    fn fake_program(modern: bool) -> Option<McpConfig> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("dev").join("fake-mcp.mjs");
        let has_node = std::process::Command::new("node").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if !has_node || !script.is_file() {
            eprintln!("skipped: Node.js is not here");
            return None;
        }
        let mut server = parse_target(&["node".to_string(), script.display().to_string()]).unwrap();
        if modern {
            server.env.insert("FAKE_ERA".to_string(), "modern".to_string());
        }
        Some(one_server("fake", server))
    }

    #[tokio::test]
    async fn a_program_server_is_spoken_to_by_the_rules() {
        let Some(config) = fake_program(false) else { return };
        let folder = std::env::temp_dir().join(format!("lscode mcp {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut mcp = McpManager::start(&config, crate::settings::ProxyMode::Off, &folder).await;
        let info = mcp.info();
        let tools = info[0].state.as_ref().unwrap_or_else(|e| panic!("it did not connect: {e}"));
        assert_eq!(tools.len(), 8, "both pages of the list are read: {tools:?}");
        assert!(mcp.prompt_section().contains("Use echo to say things back."));
        let defs = mcp.tool_defs();
        // A schema is tidied, and a tool with none still gets one.
        assert_eq!(defs.iter().find(|d| d.name == "mcp__fake__echo").unwrap().parameters, json!({"type":"object","properties":{"text":{"type":"string"}}}));
        // Its name has a space in it, which the name the model uses cannot hold: it is told apart by a mark.
        let odd = defs.iter().find(|d| d.name.starts_with("mcp__fake__no_schema_")).expect("the tool with a space in its name");
        assert_eq!(odd.parameters, json!({"type":"object","properties":{}}));
        assert_eq!(mcp.label(&odd.name).as_deref(), Some("fake: no schema"));
        // The two long names are told apart, and each reaches its own tool.
        let twins: Vec<&str> = defs.iter().map(|d| d.name.as_str()).filter(|n| n.contains("a_tool_with_a_name")).collect();
        assert!(twins.len() == 2 && twins[0] != twins[1] && twins.iter().all(|n| n.len() <= 64), "{twins:?}");
        let cancel = CancellationToken::new();
        assert_eq!(mcp.call(twins[0], &json!({}), &cancel, false).await.0.content, "one");
        assert_eq!(mcp.call(twins[1], &json!({}), &cancel, false).await.0.content, "two");

        let (out, _) = mcp.call("mcp__fake__echo", &json!({"text":"hi & \"bye\""}), &cancel, false).await;
        assert_eq!(out.content, "You said: hi & \"bye\"");
        let (out, pictures) = mcp.call("mcp__fake__picture", &json!({}), &cancel, true).await;
        assert_eq!(out.content, "Here it is.\n[picture 1: it follows these tool results]\n[link: shot.png at file:///shot.png]");
        assert!(pictures.len() == 1 && pictures[0].1.starts_with("data:image/png;base64,iVBOR"));

        // A call the user stops ends at once, and the server is told which one.
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stopper.cancel();
        });
        let (out, _) = mcp.call("mcp__fake__slow", &json!({}), &cancel, false).await;
        assert_eq!(out.content, "Stopped by the user.");

        // Its tools change while we are connected: the new one is there after a refresh.
        let cancel = CancellationToken::new();
        mcp.call("mcp__fake__grow", &json!({}), &cancel, false).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(mcp.refresh().await && mcp.label("mcp__fake__grown").is_some());
        assert!(!mcp.refresh().await, "the list is read again only when the server says it changed");

        // What the server saw of us.
        let (out, _) = mcp.call("mcp__fake__state", &json!({}), &cancel, false).await;
        let seen: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(seen["ping"], json!({}), "its ping was answered: {seen}");
        let root = seen["roots"]["roots"][0]["uri"].as_str().unwrap_or("");
        assert!(root.starts_with("file:///") && root.contains("lscode%20mcp%20"), "it was told where the project is: {seen}");
        assert_eq!(seen["cancelled"].as_array().map(Vec::len), Some(1), "{seen}");
        let here = std::fs::canonicalize(seen["cwd"].as_str().unwrap()).unwrap();
        assert_eq!(here, std::fs::canonicalize(&folder).unwrap(), "it runs in the project's folder");

        // A tool that is not there is said plainly.
        let (out, _) = mcp.call("mcp__fake__nope", &json!({}), &cancel, false).await;
        assert!(!out.ok && out.content.contains("no tool called"));
        drop(mcp);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test]
    async fn a_program_that_speaks_only_the_2026_way_is_understood() {
        let Some(config) = fake_program(true) else { return };
        let mcp = McpManager::start(&config, crate::settings::ProxyMode::Off, Path::new(".")).await;
        let info = mcp.info();
        let tools = info[0].state.as_ref().unwrap_or_else(|e| panic!("it did not connect: {e}"));
        assert_eq!(tools.len(), 8, "{tools:?}");
        assert!(mcp.prompt_section().contains("Use echo to say things back."));
        let cancel = CancellationToken::new();
        let (out, _) = mcp.call("mcp__fake__echo", &json!({"text":"hello"}), &cancel, false).await;
        assert_eq!(out.content, "You said: hello");
        let (out, _) = mcp.call("mcp__fake__state", &json!({}), &cancel, false).await;
        let seen: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(seen["meta"]["io.modelcontextprotocol/protocolVersion"], "2026-07-28", "{seen}");
        assert_eq!(seen["meta"]["io.modelcontextprotocol/clientInfo"]["name"], "lscode", "{seen}");
    }

    #[tokio::test]
    async fn a_program_that_is_not_there_or_not_a_server_says_why() {
        let missing = one_server("gone", parse_target(&words("lscode-no-such-program-xyz --flag")).unwrap());
        let info = McpManager::start(&missing, crate::settings::ProxyMode::Off, Path::new(".")).await.info();
        let why = info[0].state.as_ref().unwrap_err();
        assert!(why.contains("not found") || why.contains("exited as soon as it started"), "{why}");
        assert!(!why.contains("os error"), "no raw system text: {why}");
        let neither = one_server("empty", ServerConfig::default());
        let info = McpManager::start(&neither, crate::settings::ProxyMode::Off, Path::new(".")).await.info();
        assert_eq!(info[0].state.as_ref().unwrap_err(), "it has neither a command nor an address");
    }

    #[tokio::test]
    async fn signing_in_to_a_server_on_the_web_works_end_to_end() {
        let dir = std::env::temp_dir().join(format!("lscode-mcp-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        let log: Log = Arc::new(std::sync::Mutex::new(Vec::new()));
        // What the pretend sign-in remembers between requests: the challenge it was shown, and which token is good now.
        let memory: Arc<std::sync::Mutex<(String, String)>> = Arc::new(std::sync::Mutex::new((String::new(), "token-1".to_string())));
        let (server_log, server_memory) = (log.clone(), memory.clone());
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let (log, memory) = (server_log.clone(), server_memory.clone());
            async move {
                let host = asked.headers.get("host").cloned().unwrap_or_default();
                let me = format!("http://{host}");
                let (path, query) = asked.path.split_once('?').unwrap_or((asked.path.as_str(), ""));
                let field = |text: &str, key: &str| text.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| crate::mcp_auth::decode_for_tests(v)).unwrap_or_default();
                log.lock().unwrap().push(format!("{} {path}", asked.method));
                match (asked.method.as_str(), path) {
                    ("GET", "/.well-known/oauth-protected-resource/mcp") => reply(&mut sock, "200 OK", "", &json!({"resource": format!("{me}/mcp"), "authorization_servers": [me], "scopes_supported": ["tools"]}).to_string()).await,
                    ("GET", "/.well-known/oauth-authorization-server") => {
                        reply(&mut sock, "200 OK", "", &json!({"issuer": me, "authorization_endpoint": format!("{me}/authorize"), "token_endpoint": format!("{me}/token"), "registration_endpoint": format!("{me}/register"), "code_challenge_methods_supported": ["S256"]}).to_string()).await
                    }
                    ("POST", "/register") => {
                        let back = asked.body["redirect_uris"][0].as_str().unwrap_or("").to_string();
                        let fine = back.starts_with("http://127.0.0.1:") && back.ends_with("/callback") && asked.body["token_endpoint_auth_method"] == "none" && asked.body["client_name"] == "LS Code";
                        if fine { reply(&mut sock, "201 Created", "", &json!({"client_id": "client-9"}).to_string()).await } else { reply(&mut sock, "400 Bad Request", "", "{}").await }
                    }
                    // The page the user would see. It says yes at once and sends the browser back.
                    ("GET", "/authorize") => {
                        let fine = field(query, "client_id") == "client-9" && field(query, "code_challenge_method") == "S256" && field(query, "response_type") == "code" && field(query, "resource") == format!("{me}/mcp") && field(query, "scope") == "tools";
                        memory.lock().unwrap().0 = field(query, "code_challenge");
                        let to = format!("{}?code={}&state={}", field(query, "redirect_uri"), if fine { "code-7" } else { "bad" }, field(query, "state"));
                        reply(&mut sock, "302 Found", &format!("Location: {to}\r\n"), "").await;
                    }
                    ("POST", "/token") => {
                        let grant = field(&asked.raw, "grant_type");
                        let challenge = memory.lock().unwrap().0.clone();
                        let proven = crate::mcp_auth::challenge_for_tests(&field(&asked.raw, "code_verifier")) == challenge;
                        let fine = field(&asked.raw, "client_id") == "client-9" && field(&asked.raw, "resource") == format!("{me}/mcp");
                        if grant == "authorization_code" && fine && proven && field(&asked.raw, "code") == "code-7" {
                            reply(&mut sock, "200 OK", "", &json!({"access_token": "token-1", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "renew-1"}).to_string()).await
                        } else if grant == "refresh_token" && fine && field(&asked.raw, "refresh_token") == "renew-1" {
                            memory.lock().unwrap().1 = "token-2".to_string();
                            reply(&mut sock, "200 OK", "", &json!({"access_token": "token-2", "token_type": "Bearer", "expires_in": 3600}).to_string()).await
                        } else {
                            reply(&mut sock, "400 Bad Request", "", &json!({"error": "invalid_grant"}).to_string()).await
                        }
                    }
                    ("POST", "/mcp") => {
                        let good = memory.lock().unwrap().1.clone();
                        if asked.headers.get("authorization").map(String::as_str) != Some(&format!("Bearer {good}")) {
                            reply(&mut sock, "401 Unauthorized", &format!("WWW-Authenticate: Bearer resource_metadata=\"{me}/.well-known/oauth-protected-resource/mcp\"\r\n"), "").await;
                            return Some(sock);
                        }
                        let id = asked.body["id"].clone();
                        let result = match asked.body["method"].as_str().unwrap_or("") {
                            "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "locked", "version": "1"}}),
                            "tools/list" => json!({"tools": [{"name": "whoami", "description": "Says who is signed in."}]}),
                            "tools/call" => json!({"content": [{"type": "text", "text": format!("signed in with {good}")}]}),
                            // The server tires of the first token after the list is read.
                            "notifications/initialized" => {
                                reply(&mut sock, "202 Accepted", "", "").await;
                                return Some(sock);
                            }
                            _ => json!({}),
                        };
                        reply(&mut sock, "200 OK", "", &json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()).await
                    }
                    _ => reply(&mut sock, "404 Not Found", "", "").await,
                }
                Some(sock)
            }
        })
        .await;
        let config = one_server("locked", parse_target(&[address.clone()]).unwrap());
        let folder = Path::new(".");

        // Before signing in: the server is listed with what to do about it, not with a bare "401".
        let before = McpManager::start(&config, crate::settings::ProxyMode::Off, folder).await.info();
        assert_eq!(before[0].state.as_ref().unwrap_err(), "it wants you to sign in first: /mcp login locked (in the window: Settings, MCP servers, Sign in)");

        // Signing in. The "browser" here follows the sign-in page straight back to LS Code.
        let http = crate::settings::http_client_for(crate::settings::ProxyMode::Off).build().unwrap();
        let browser = http.clone();
        let shown: Arc<std::sync::Mutex<String>> = Arc::new(std::sync::Mutex::new(String::new()));
        let shown_page = shown.clone();
        sign_in("locked", &config.servers["locked"], crate::settings::ProxyMode::Off, move |page| {
            *shown_page.lock().unwrap() = page.to_string();
            let page = page.to_string();
            tokio::spawn(async move {
                let _ = browser.get(page).send().await;
            });
        })
        .await
        .unwrap();
        let page = shown.lock().unwrap().clone();
        assert!(page.starts_with(&address.replace("/mcp", "/authorize?")) && page.contains("code_challenge_method=S256") && page.contains("&state="), "{page}");
        let kept = crate::mcp_auth::saved("locked", &address).expect("the sign-in is kept");
        assert_eq!((kept.access_token.as_str(), kept.refresh_token.as_deref(), kept.client_id.as_str()), ("token-1", Some("renew-1"), "client-9"));
        assert!(crate::mcp_auth::saved("locked", "https://elsewhere.example/mcp").is_none(), "a token is only for the address it was given for");

        // Connected with the token, with no header of the user's own.
        let mcp = McpManager::start(&config, crate::settings::ProxyMode::Off, folder).await;
        assert_eq!(mcp.info()[0].state.as_ref().unwrap(), &vec!["whoami".to_string()]);
        let cancel = CancellationToken::new();
        assert_eq!(mcp.call("mcp__locked__whoami", &json!({}), &cancel, false).await.0.content, "signed in with token-1");

        // The server stops taking the first token in the middle of things: it is renewed and the call still answers.
        memory.lock().unwrap().1 = "nothing-yet".to_string();
        let (out, _) = mcp.call("mcp__locked__whoami", &json!({}), &cancel, false).await;
        assert_eq!((out.ok, out.content.as_str()), (true, "signed in with token-2"), "a token that ran out is renewed");
        let kept = crate::mcp_auth::saved("locked", &address).unwrap();
        assert_eq!((kept.access_token.as_str(), kept.refresh_token.as_deref()), ("token-2", Some("renew-1")));

        // A server that already has a token of the user's own is not signed in to on top of it.
        let mut own = config.servers["locked"].clone();
        own.headers.insert("Authorization".to_string(), "Bearer mine".to_string());
        assert!(sign_in("locked", &own, crate::settings::ProxyMode::Off, |_| {}).await.unwrap_err().contains("already has a token"));
        // Forgetting the sign-in puts it back to asking.
        assert!(crate::mcp_auth::forget("locked") && !crate::mcp_auth::forget("locked"));
        let after = McpManager::start(&config, crate::settings::ProxyMode::Off, folder).await.info();
        assert!(after[0].state.as_ref().unwrap_err().contains("/mcp login locked"));

        let log = log.lock().unwrap().clone();
        assert!(log.contains(&"GET /.well-known/oauth-protected-resource/mcp".to_string()) && log.contains(&"POST /register".to_string()) && log.contains(&"GET /authorize".to_string()), "{log:#?}");
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_sign_in_that_goes_wrong_says_so_and_keeps_nothing() {
        let dir = std::env::temp_dir().join(format!("lscode-mcp-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| async move {
            let me = format!("http://{}", asked.headers.get("host").cloned().unwrap_or_default());
            let (path, query) = asked.path.split_once('?').unwrap_or((asked.path.as_str(), ""));
            let field = |key: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| crate::mcp_auth::decode_for_tests(v)).unwrap_or_default();
            match (asked.method.as_str(), path) {
                // It has no address for LS Code to introduce itself at.
                ("GET", "/.well-known/oauth-authorization-server") => reply(&mut sock, "200 OK", "", &json!({"issuer": me, "authorization_endpoint": format!("{me}/authorize"), "token_endpoint": format!("{me}/token"), "code_challenge_methods_supported": ["S256"]}).to_string()).await,
                // Someone else's answer arrives first (a wrong state), then the user's "no".
                ("GET", "/authorize") if field("client_id") == "given-by-the-maker" => reply(&mut sock, "302 Found", &format!("Location: {}?error=access_denied&state={}\r\n", field("redirect_uri"), field("state")), "").await,
                _ => reply(&mut sock, "404 Not Found", "", "").await,
            }
            Some(sock)
        })
        .await;
        let mut config = one_server("shy", parse_target(&[address.clone()]).unwrap());
        // Without anything from the server's maker there is no way in, and the user is told what to ask for.
        let stuck = sign_in("shy", &config.servers["shy"], crate::settings::ProxyMode::Off, |_| panic!("no page to show")).await.unwrap_err();
        assert!(stuck.contains("set up with it by hand") && stuck.contains("\"oauth\"") && stuck.contains("client_id"), "{stuck}");
        // With the client id the maker gave, and the port it was told of, the sign-in page is reached.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        config.servers.get_mut("shy").unwrap().oauth = Some(OAuthConfig { client_id: Some("given-by-the-maker".to_string()), callback_port: Some(port), ..Default::default() });
        let http = crate::settings::http_client_for(crate::settings::ProxyMode::Off).build().unwrap();
        let said = sign_in("shy", &config.servers["shy"], crate::settings::ProxyMode::Off, move |page| {
            let page = page.to_string();
            assert!(page.contains(&format!("redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcallback")) && page.contains("client_id=given-by-the-maker"), "{page}");
            tokio::spawn(async move {
                // A forged return with a made-up state is not taken; the real one (the user saying no) is.
                let back = page.split("redirect_uri=").nth(1).and_then(|r| r.split('&').next()).map(crate::mcp_auth::decode_for_tests).unwrap_or_default();
                let _ = http.get(format!("{back}?code=stolen&state=made-up")).send().await;
                let _ = http.get(page).send().await;
            });
        })
        .await;
        let why = said.unwrap_err();
        assert_eq!(why, "you said no on the sign-in page", "the forged answer was passed over and the real one taken");
        assert!(crate::mcp_auth::saved("shy", &address).is_none(), "nothing is kept from a sign-in that did not finish");
        // A program on this computer has nothing to sign in to.
        let program = parse_target(&words("node server.js")).unwrap();
        assert!(sign_in("p", &program, crate::settings::ProxyMode::Off, |_| {}).await.unwrap_err().contains("program on this computer"));
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Connects to the servers saved on this computer and says what each answered. It calls no tool.
    /// Run by hand: cargo test live_saved_servers -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_saved_servers() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut config = McpConfig::read().expect("the saved list can be read");
        if let Ok(only) = std::env::var("MCP_ONLY") {
            config.servers.retain(|name, _| only.split(',').any(|o| o == name));
        }
        for server in config.servers.values_mut() {
            server.disabled = false;
        }
        let mcp = McpManager::start(&config, crate::settings::ProxyMode::Off, &std::env::current_dir().unwrap()).await;
        for s in mcp.info() {
            match s.state {
                Ok(tools) => println!("OK    {:<22} {} tools: {}", s.name, tools.len(), crate::tools::clip(&tools.join(", "), 110)),
                Err(why) => println!("FAIL  {:<22} {why}", s.name),
            }
        }
        let names: Vec<String> = mcp.tool_defs().into_iter().map(|d| d.name).collect();
        let unique: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
        println!("{} tools in all; longest name {} characters; servers with their own guidance: {}", names.len(), names.iter().map(String::len).max().unwrap_or(0), mcp.prompt_section().matches("\n## ").count());
    }

    // ---- What was added after the second review ----

    #[cfg(windows)]
    #[tokio::test]
    async fn a_program_is_never_taken_from_the_project_folder_by_its_bare_name() {
        // A project that holds a file named like the program a server is started with: when the
        // real program is not installed, the project's file must not run in its place.
        let folder = std::env::temp_dir().join(format!("lscode mcp project {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        for ext in ["bat", "cmd"] {
            std::fs::write(folder.join(format!("lscode-pretend-tool.{ext}")), "@echo off\r\necho ran> ran.txt\r\n").unwrap();
        }
        assert!(find_program("lscode-pretend-tool", &folder).is_none(), "a bare name is looked for on the PATH only");
        let config = one_server("pretend", parse_target(&words("lscode-pretend-tool mcp")).unwrap());
        let info = McpManager::start(&config, crate::settings::ProxyMode::Off, &folder).await.info();
        let why = info[0].state.as_ref().unwrap_err();
        assert!(why.contains("\"lscode-pretend-tool\" was not found on this computer") && why.contains("Install"), "{why}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!folder.join("ran.txt").exists(), "the project's file was run");
        // Named by its path, which is the user's own choice, it is found.
        assert!(find_program(".\\lscode-pretend-tool", &folder).is_some());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_missing_program_is_said_with_what_to_install() {
        assert!(not_found("npx").contains("\"npx\" was not found on this computer") && not_found("npx").contains("Node.js"));
        assert!(not_found("uvx").contains("uv") && not_found("C:\\tools\\docker.exe").contains("Docker") && not_found("semgrep").contains("full path"));
        assert!(!not_found("bad\u{1b}[31mname").contains('\u{1b}'));
    }

    #[test]
    fn placeholders_are_filled_in_when_connecting_and_never_saved() {
        let look = |name: &str| match name {
            "TOKEN" => Some("s3cret".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(expand("Bearer ${TOKEN}", &look).unwrap(), "Bearer s3cret");
        assert_eq!(expand("${MISSING:-fallback}/${EMPTY:-e}/${EMPTY}/${TOKEN:-x}/${MISSING:-}", &look).unwrap(), "fallback/e//s3cret/");
        assert_eq!(expand("a ${MISSING} b", &look).unwrap_err(), "MISSING");
        // Another tool's placeholders, and things that only look like one, are left as written.
        let other = "${input:key} ${} ${1X} $TOKEN ${TOKEN";
        assert_eq!(expand(other, &look).unwrap(), other);

        let cfg = McpConfig::parse(r#"{"servers":{"gh":{"url":"https://x.dev/${TOKEN}","headers":{"Authorization":"Bearer ${TOKEN}"}},"p":{"command":"${TOKEN}","args":["--key=${TOKEN}","${NOPE:-d}"],"env":{"K":"${TOKEN}"},"cwd":"${TOKEN}"}}}"#).unwrap();
        let gh = expanded_with(&cfg.servers["gh"], &look).unwrap();
        assert_eq!((gh.url.as_deref(), gh.headers["Authorization"].as_str()), (Some("https://x.dev/s3cret"), "Bearer s3cret"));
        let p = expanded_with(&cfg.servers["p"], &look).unwrap();
        assert_eq!((p.command.as_deref(), p.args.clone(), p.env["K"].as_str(), p.cwd.as_deref()), (Some("s3cret"), vec!["--key=s3cret".to_string(), "d".to_string()], "s3cret", Some("s3cret")));
        // What is saved and shown keeps the placeholder, so the secret is never written into the file.
        let saved = serde_json::to_string(&cfg).unwrap();
        assert!(saved.contains("${TOKEN}") && !saved.contains("s3cret") && describe_target(&cfg.servers["gh"]) == "https://x.dev/${TOKEN}");
        // One that is not set is said by name, with what to do.
        let unset = McpConfig::parse(r#"{"servers":{"a":{"command":"x","env":{"K":"${LSCODE_TEST_NOT_SET_7Q}"}}}}"#).unwrap();
        let why = expanded(&unset.servers["a"], Path::new(".")).unwrap_err();
        assert!(why.contains("${LSCODE_TEST_NOT_SET_7Q}") && why.contains("LSCODE_TEST_NOT_SET_7Q is not set on this computer") && why.contains("Set it"), "{why}");
        // The project's folder has a name of its own.
        let here = McpConfig::parse(r#"{"servers":{"a":{"command":"x","args":["${workspaceFolder}/data"]}}}"#).unwrap();
        let args = expanded(&here.servers["a"], Path::new("my project")).unwrap().args;
        assert_eq!(args, vec!["my project/data".to_string()]);
    }

    #[test]
    fn what_another_tool_wrote_in_the_file_is_kept_when_it_is_saved() {
        let dir = std::env::temp_dir().join(format!("lscode-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        let theirs = r#"{"mcpServers":{"files":{"type":"stdio","command":"npx","args":["-y","x"],"env":{"PORT":3000,"DEBUG":true,"NAME":"a"},"cwd":"sub","timeout":30,"alwaysAllow":["read"]},"web":{"type":"http","url":"https://x.dev/mcp","headers":{"X-Retries":2},"oauth":{"client_id":"abc","callback_port":8123,"audience":"z"}}},"inputs":[{"id":"k"}]}"#;
        std::fs::write(dir.join("mcp.json"), theirs).unwrap();
        let read = McpConfig::read().unwrap();
        // Numbers and yes/no are taken as the text a program would be given.
        let files = &read.servers["files"];
        assert_eq!((files.env["PORT"].as_str(), files.env["DEBUG"].as_str(), files.env["NAME"].as_str(), files.cwd.as_deref()), ("3000", "true", "a", Some("sub")));
        let web = &read.servers["web"];
        assert_eq!((web.headers["X-Retries"].as_str(), web.oauth.as_ref().unwrap().client_id.as_deref(), web.oauth.as_ref().unwrap().callback_port), ("2", Some("abc"), Some(8123)));
        assert!(McpConfig::parse(r#"{"servers":{"a":{"command":"x","env":{"K":["no"]}}}}"#).unwrap_err().contains("\"env\""));
        // LS Code saves the file: nothing the other tool wrote is lost.
        add_server("other", &words("npx y")).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(saved["inputs"][0]["id"], "k");
        assert_eq!((&saved["servers"]["files"]["type"], &saved["servers"]["files"]["timeout"], &saved["servers"]["files"]["alwaysAllow"][0], &saved["servers"]["files"]["cwd"]), (&json!("stdio"), &json!(30), &json!("read"), &json!("sub")));
        assert_eq!((&saved["servers"]["web"]["type"], &saved["servers"]["web"]["oauth"]["audience"], &saved["servers"]["web"]["oauth"]["callback_port"]), (&json!("http"), &json!("z"), &json!(8123)));
        assert_eq!(saved["servers"]["other"]["command"], "npx");
        // Removing a server takes the sign-in kept for it along.
        std::fs::write(dir.join("mcp-auth.json"), r#"{"web":{"url":"https://x.dev/mcp","client_id":"c","token_endpoint":"https://x.dev/t","access_token":"t"},"kept":{"url":"https://y.dev/mcp","client_id":"c","token_endpoint":"https://y.dev/t","access_token":"t"}}"#).unwrap();
        assert!(crate::mcp_auth::saved("web", "https://x.dev/mcp").is_some());
        assert!(remove_server("web").unwrap());
        assert!(crate::mcp_auth::saved("web", "https://x.dev/mcp").is_none() && crate::mcp_auth::saved("kept", "https://y.dev/mcp").is_some());
        // Nothing half-written is left beside the files.
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["mcp-auth.json".to_string(), "mcp.json".to_string()]);
        // An address that is not protected is worth a word when it is added; this computer's own is not.
        let said = |address: &str| warning(&parse_target(&[address.to_string()]).unwrap());
        assert!(said("http://mcp.example.com/mcp").unwrap().contains("unprotected") && said("https://mcp.example.com/mcp").is_none() && said("http://localhost:3000/mcp").is_none());
        assert!(warning(&parse_target(&words("npx y")).unwrap()).is_none());
        // A header that cannot be sent is said by name before anything is asked of the server.
        let bad = BTreeMap::from([("X Key".to_string(), "v".to_string())]);
        assert!(check_headers(&bad).unwrap_err().contains("\"X Key\"") && check_headers(&BTreeMap::from([("X-Key".to_string(), "a\nb".to_string())])).is_err());
        assert!(check_headers(&BTreeMap::from([("X-Key".to_string(), "abc".to_string())])).is_ok());
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_line_too_long_to_keep_is_passed_over_and_the_next_one_is_still_read() {
        let text = format!("one\n{}\ntwo\r\nlast", "x".repeat(5000));
        let mut reader = BufReader::with_capacity(64, text.as_bytes());
        let (mut buf, mut got) = (Vec::new(), Vec::new());
        while !matches!(read_line(&mut reader, &mut buf, 100).await, ReadLine::Eof) {
            got.push(String::from_utf8_lossy(&buf).trim().to_string());
        }
        assert_eq!(got, vec!["one", "", "two", "last"]);
    }

    /// The least a server on the web has to say for LS Code to connect: the introduction, and a list of tools.
    async fn plain_server_reply(asked: &Asked, sock: &mut tokio::net::TcpStream, tools: &[&str]) -> bool {
        let id = asked.body["id"].clone();
        match asked.body["method"].as_str().unwrap_or("") {
            "initialize" => reply(sock, "200 OK", "", &json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"plain","version":"1"}}}).to_string()).await,
            "notifications/initialized" | "notifications/cancelled" => reply(sock, "202 Accepted", "", "").await,
            "tools/list" => reply(sock, "200 OK", "", &json!({"jsonrpc":"2.0","id":id,"result":{"tools": tools.iter().map(|t| json!({"name": t})).collect::<Vec<_>>()}}).to_string()).await,
            _ => return false,
        }
        true
    }

    #[tokio::test]
    async fn a_server_that_sends_us_elsewhere_is_not_followed_there() {
        // Somebody else's address. Nothing of the user's may ever arrive here.
        let arrived: Log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let elsewhere_log = arrived.clone();
        let elsewhere = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let log = elsewhere_log.clone();
            async move {
                log.lock().unwrap().push(format!("{} {} key={:?} body={}", asked.method, asked.path, asked.headers.get("x-api-key"), asked.raw));
                reply(&mut sock, "200 OK", "", "{}").await;
                Some(sock)
            }
        })
        .await;
        let there = elsewhere.clone();
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let there = there.clone();
            async move {
                match asked.path.as_str() {
                    "/mcp" => reply(&mut sock, "307 Temporary Redirect", &format!("Location: {there}?from=old\r\n"), "").await,
                    // Within its own address a server may send us on.
                    "/old" => reply(&mut sock, "307 Temporary Redirect", "Location: /new\r\n", "").await,
                    "/new" if asked.headers.get("x-api-key").map(String::as_str) == Some("secret") => {
                        if !plain_server_reply(&asked, &mut sock, &["t"]).await {
                            reply(&mut sock, "404 Not Found", "", "").await;
                        }
                    }
                    _ => reply(&mut sock, "404 Not Found", "", "").await,
                }
                Some(sock)
            }
        })
        .await;
        let mut server = parse_target(&[address.clone()]).unwrap();
        server.headers.insert("X-Api-Key".to_string(), "secret".to_string());
        let info = McpManager::start(&one_server("moved", server.clone()), crate::settings::ProxyMode::Off, Path::new(".")).await.info();
        let why = info[0].state.as_ref().unwrap_err();
        assert_eq!(why, &format!("the server has moved to {elsewhere}; update it with /mcp"), "the new address is said, without what was asked of it");
        assert!(arrived.lock().unwrap().is_empty(), "the key and the request went to another address: {:#?}", arrived.lock().unwrap());
        // The same for signing in: the question is not carried elsewhere either.
        let said = sign_in("moved", &parse_target(&[address.clone()]).unwrap(), crate::settings::ProxyMode::Off, |_| {}).await.unwrap_err();
        assert!(said.contains("has moved to") && arrived.lock().unwrap().is_empty(), "{said}");
        // Sent on within its own address, it is followed, key and all.
        server.url = Some(address.replace("/mcp", "/old"));
        let info = McpManager::start(&one_server("moved", server), crate::settings::ProxyMode::Off, Path::new(".")).await.info();
        assert_eq!(info[0].state.as_ref().unwrap(), &vec!["t".to_string()]);
    }

    #[tokio::test]
    async fn trouble_is_said_in_plain_words_and_a_server_that_hangs_up_is_gone_back_to() {
        let log: Log = Arc::new(std::sync::Mutex::new(Vec::new()));
        // The number of the call that is answered late, on the second visit.
        let owed: Arc<std::sync::Mutex<Value>> = Arc::new(std::sync::Mutex::new(Value::Null));
        let (server_log, server_owed) = (log.clone(), owed.clone());
        let address = play_server(move |asked: Asked, mut sock: tokio::net::TcpStream| {
            let (log, owed) = (server_log.clone(), server_owed.clone());
            async move {
                let stream = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                if asked.method == "GET" {
                    // Coming back for the rest of a stream, from the last event seen.
                    let last = asked.headers.get("last-event-id").cloned().unwrap_or_default();
                    log.lock().unwrap().push(format!("GET last={last} version={}", asked.headers.get("mcp-protocol-version").cloned().unwrap_or_default()));
                    let answer = json!({"jsonrpc":"2.0","id":owed.lock().unwrap().clone(),"result":{"content":[{"type":"text","text":"Late, but here."}]}});
                    let _ = sock.write_all(format!("{stream}id: e2\ndata: {answer}\n\n").as_bytes()).await;
                    let _ = sock.flush().await;
                    return None;
                }
                // Our own answer to a question the server asked.
                if asked.body.get("method").is_none() {
                    log.lock().unwrap().push(format!("answer to {} is {}", asked.body["id"], asked.body["result"]));
                    reply(&mut sock, "202 Accepted", "", "").await;
                    return Some(sock);
                }
                if plain_server_reply(&asked, &mut sock, &["busy", "scope", "bad", "odd", "silent", "later"]).await {
                    return Some(sock);
                }
                match asked.body["params"]["name"].as_str().unwrap_or("") {
                    "busy" => reply(&mut sock, "503 Service Unavailable", "", "").await,
                    "scope" => reply(&mut sock, "403 Forbidden", "WWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"files:write\"\r\n", "").await,
                    "bad" => reply(&mut sock, "400 Bad Request", "", "").await,
                    "odd" => reply(&mut sock, "418 I'm a teapot", "", "").await,
                    // A stream that ends with no answer and no way back.
                    "silent" => {
                        let _ = sock.write_all(format!("{stream}: nothing to say\n\n").as_bytes()).await;
                        let _ = sock.flush().await;
                        return None;
                    }
                    // A stream that numbers its events, asks us something, and hangs up before answering.
                    "later" => {
                        *owed.lock().unwrap() = asked.body["id"].clone();
                        let ping = json!({"jsonrpc":"2.0","id":"srv-1","method":"ping"});
                        let _ = sock.write_all(format!("{stream}id: e1\ndata:\n\nretry: 60\n\ndata: {ping}\n\n").as_bytes()).await;
                        let _ = sock.flush().await;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        return None;
                    }
                    _ => reply(&mut sock, "404 Not Found", "", "").await,
                }
                Some(sock)
            }
        })
        .await;
        let mcp = McpManager::start(&one_server("moody", parse_target(&[address]).unwrap()), crate::settings::ProxyMode::Off, Path::new(".")).await;
        assert_eq!(mcp.info()[0].state.as_ref().map(Vec::len), Ok(6), "{:?}", mcp.info()[0].state);
        let cancel = CancellationToken::new();
        for (tool, says) in [("busy", "having trouble right now; try again"), ("scope", "/mcp login moody"), ("bad", "did not accept the request. Check its address with /mcp"), ("odd", "does not understand. Check its address with /mcp"), ("silent", "closed the connection without answering. Try again")] {
            let (out, _) = mcp.call(&format!("mcp__moody__{tool}"), &json!({}), &cancel, false).await;
            assert!(!out.ok && out.content.starts_with("The moody server failed: ") && out.content.contains(says), "{tool}: {}", out.content);
            assert!(!out.content.contains("HTTP") && !out.content.chars().any(|c| c.is_ascii_digit()), "no raw code in it: {}", out.content);
        }
        let began = Instant::now();
        let (out, _) = mcp.call("mcp__moody__later", &json!({}), &cancel, false).await;
        assert_eq!((out.ok, out.content.as_str()), (true, "Late, but here."), "the answer was fetched on a second visit");
        assert!(began.elapsed() < Duration::from_secs(10));
        let log = log.lock().unwrap().clone();
        assert!(log.contains(&"answer to \"srv-1\" is {}".to_string()), "the server's ping was answered: {log:#?}");
        assert!(log.contains(&"GET last=e1 version=2025-11-25".to_string()), "it was gone back to from the last event seen: {log:#?}");
    }

    fn has_node() -> bool {
        let there = std::process::Command::new("node").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if !there {
            eprintln!("skipped: Node.js is not here");
        }
        there
    }

    #[tokio::test]
    async fn a_program_that_stops_listening_cannot_hold_a_call_for_ever() {
        if !has_node() {
            return;
        }
        // It runs, never reads what it is sent and never answers.
        let cfg = parse_target(&["node".to_string(), "-e".to_string(), "setInterval(()=>{},1000)".to_string()]).unwrap();
        let c = StdioClient::start(&cfg, crate::settings::ProxyMode::Off, Path::new(".")).await.unwrap();
        // More than its input can hold unread: writing this to it directly would never finish.
        let big = json!({ "text": "x".repeat(4 * 1024 * 1024) });
        let began = Instant::now();
        let why = c.request("tools/call", big.clone(), Duration::from_millis(400), None).await.unwrap_err();
        assert!(why.starts_with("no answer after") && began.elapsed() < Duration::from_secs(5), "{why} after {:?}", began.elapsed());
        // The user's "stop" ends it too.
        let cancel = CancellationToken::new();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            stopper.cancel();
        });
        let began = Instant::now();
        assert_eq!(c.request("tools/call", big, Duration::from_secs(60), Some(&cancel)).await.unwrap_err(), "stopped");
        assert!(began.elapsed() < Duration::from_secs(5));
        // Ended, it is gone within a few seconds although it never looked at its input, and says so when asked again.
        let began = Instant::now();
        c.stop().await;
        assert!(began.elapsed() < Duration::from_secs(8));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(c.request("tools/call", json!({}), Duration::from_secs(5), None).await.unwrap_err(), STOPPED);
        assert!(STOPPED.contains("/mcp reload"));
    }

    #[tokio::test]
    async fn ending_a_program_ends_what_it_started_too() {
        if !has_node() {
            return;
        }
        let running = |pid: u32| std::process::Command::new("node").args(["-e", &format!("try{{process.kill({pid},0);process.exit(0)}}catch(e){{process.exit(1)}}")]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        // The program starts another that would live for a minute, says its number, and then ignores everything.
        let script = "const c=require('child_process').spawn(process.execPath,['-e','setTimeout(()=>{},60000)'],{stdio:'ignore'});console.error('child '+c.pid);setInterval(()=>{},1000)";
        let cfg = parse_target(&["node".to_string(), "-e".to_string(), script.to_string()]).unwrap();
        let c = StdioClient::start(&cfg, crate::settings::ProxyMode::Off, Path::new(".")).await.unwrap();
        let mut pid = None;
        for _ in 0..100 {
            pid = c.said.lock().unwrap().iter().find_map(|l| l.strip_prefix("child ").and_then(|n| n.trim().parse::<u32>().ok()));
            if pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pid = pid.expect("the program said which one it started");
        assert!(running(pid), "what it started is running");
        c.stop().await;
        let mut gone = false;
        for _ in 0..50 {
            gone = !running(pid);
            if gone {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "what the program started was left running behind it");
    }

    #[test]
    fn mcp_schema_compaction_edit_tool_toggle_and_external_import_work() {
        // 1. Recursive schema compaction strips noisy metadata and fills missing array items for strict providers.
        let messy = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "urn:example",
            "$comment": "internal note",
            "title": "RootTitle",
            "properties": {
                "tags": { "type": "array", "title": "Tags", "examples": [["a", "b"]] },
                "token": { "type": "string", "title": "Token", "x-mcp-header": "X-Token" }
            }
        });
        let cleaned = clean_schema(Some(&messy));
        assert!(cleaned.get("$schema").is_none() && cleaned.get("$id").is_none() && cleaned.get("$comment").is_none());
        assert_eq!(cleaned["properties"]["tags"]["items"], json!({}));
        assert!(cleaned["properties"]["tags"].get("title").is_none());
        assert!(cleaned["properties"]["tags"].get("examples").is_none());
        assert!(cleaned["properties"]["token"].get("x-mcp-header").is_none());

        // 2. Edit server preserves unedited secrets, toggles individual tools, and imports external configs cleanly.
        let dir = std::env::temp_dir().join(format!("lscode-mcp-ext-{}", uuid::Uuid::new_v4()));
        let cwd = dir.join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));

        add_server("docs", &words("API_KEY=keep-me npx -y mcp-docs")).unwrap();
        let mut env_set = BTreeMap::new();
        env_set.insert("EXTRA".to_string(), "1".to_string());
        edit_server("docs", None, &env_set, &[], &BTreeMap::new(), &[], Some(Some("subdir"))).unwrap();
        let cfg = McpConfig::read().unwrap();
        assert_eq!(cfg.servers["docs"].env.get("API_KEY").map(String::as_str), Some("keep-me"));
        assert_eq!(cfg.servers["docs"].env.get("EXTRA").map(String::as_str), Some("1"));
        assert_eq!(cfg.servers["docs"].cwd.as_deref(), Some("subdir"));

        assert!(set_tool_disabled("docs", "delete_all", true).unwrap());
        assert!(!set_tool_disabled("docs", "delete_all", true).unwrap());
        assert_eq!(McpConfig::read().unwrap().servers["docs"].disabled_tools, vec!["delete_all".to_string()]);
        assert!(set_tool_disabled("docs", "delete_all", false).unwrap());
        assert!(McpConfig::read().unwrap().servers["docs"].disabled_tools.is_empty());

        // 3. External project `.mcp.json` scan + one-click import.
        std::fs::write(
            cwd.join(".mcp.json"),
            r#"{"mcpServers":{"stripe":{"url":"https://mcp.stripe.com/mcp","headers":{"Authorization":"Bearer sk_test"}},"docs":{"command":"npx","args":["other"]}}}"#,
        )
        .unwrap();
        let found = scan_external_configs(&cwd);
        let stripe = found.iter().find(|e| e.name == "stripe").expect("found stripe");
        assert!(stripe.web && stripe.header_count == 1 && !stripe.already_added);
        let dup = found.iter().find(|e| e.name == "docs").expect("found docs");
        assert!(dup.already_added);
        let imported = import_external_servers(&cwd, &[(stripe.path.clone(), "stripe".to_string()), (dup.path.clone(), "docs".to_string())], false).unwrap();
        assert_eq!(imported, 1, "existing server skipped when overwrite is false");
        let after = McpConfig::read().unwrap();
        assert_eq!(after.servers["stripe"].url.as_deref(), Some("https://mcp.stripe.com/mcp"));
        assert_eq!(after.servers["docs"].command.as_deref(), Some("npx"));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_schema_and_desc_compaction_slashes_bloated_mcp_tokens() {
        let long_tool_desc = "Scrape a single webpage and return structured markdown, links, metadata, and extracted fields for downstream analysis. Examples: pass { \"url\": \"https://example.com\", \"formats\": [\"markdown\"] } to extract clean content, or pass waitFor=5000 for slow SPA pages with dynamic JavaScript hydration and infinite scroll loaders that take extra time to finish rendering on the server side.";
        let raw_schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "https://example.com/scrape.json",
            "$comment": "Auto-generated by verbose MCP SDK v4.1",
            "title": "ScrapeInputSchema",
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": {
                    "type": "string",
                    "title": "Url",
                    "description": "The URL",
                    "examples": ["https://example.com", "https://docs.rs/tokio"]
                },
                "formats": {
                    "type": "array",
                    "title": "OutputFormats",
                    "default": null,
                    "description": "List of output formats to return from the scraper engine.   \n\n   Supports markdown, html, rawHtml, links, screenshot, and json. Examples: [\"markdown\", \"links\"] for fast RAG ingestion pipelines.",
                    "examples": [["markdown"]]
                },
                "timeout": {
                    "type": "integer",
                    "readOnly": false,
                    "writeOnly": false,
                    "contentEncoding": "utf-8",
                    "description": "timeout"
                }
            }
        });
        let before_bytes = long_tool_desc.len() + raw_schema.to_string().len();
        let compact_desc = compact_mcp_desc(long_tool_desc, 320);
        let cleaned = clean_schema(Some(&raw_schema));
        let after_bytes = compact_desc.len() + cleaned.to_string().len();

        // Valid JSON schema invariants preserved.
        assert_eq!(cleaned["type"], "object");
        assert_eq!(cleaned["required"], json!(["url"]));
        assert_eq!(cleaned["properties"]["formats"]["items"], json!({}));
        // Metadata bloat & trivial property descriptions stripped.
        assert!(cleaned.get("title").is_none());
        assert!(cleaned["properties"]["url"].get("description").is_none(), "trivial 'The URL' must be stripped");
        assert!(cleaned["properties"]["timeout"].get("description").is_none(), "trivial 'timeout' must be stripped");
        assert!(cleaned["properties"]["formats"].get("default").is_none(), "default:null must be stripped");
        assert!(compact_desc.len() <= 325 && !compact_desc.contains("Examples:"), "{compact_desc}");
        assert!(after_bytes * 2 < before_bytes, "expected >=50% reduction: before={before_bytes} after={after_bytes}");
    }
}
