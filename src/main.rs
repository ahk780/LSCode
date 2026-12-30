mod proc;
mod acp;
mod agent;
mod api;
#[cfg(feature = "desktop")]
mod app;
mod browser;
mod browser_js;
#[cfg(test)]
mod browser_tests;
mod builtin_skills;
mod compact;
mod copy;
mod custom;
mod design_check;
mod export;
mod guard;
mod design_render;
mod design_skill;
mod channels;
mod auth;
mod background;
mod bgtask;
mod daemon;
mod dbs;
mod history;
mod hooks;
mod install;
mod install_core;
mod images;
mod local;
mod lock;
mod lsp;
mod markdown_fence;
mod marketplace;
mod mcp;
mod catalog;
mod evidence;
mod mcp_auth;
mod mcp_serve;
mod memory;
mod mentions;
mod peer;
mod plugins;
mod prompt;
mod providers;
mod qr;
mod remote;
mod rules;
mod pilots;
mod runbooks;
mod schedule;
mod crew;
mod secrets;
mod serve;
mod servers;
mod settings;
mod sites;
mod store;
mod skills;
mod sound;
mod sub_bridge;
mod subscriptions;
mod textenc;
mod tools;
mod tui;
mod update;
mod voice;
mod wake;
mod workflows;
mod worktree;

use std::io::Write;

use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand};

use agent::{Command, Decision, EngineConfig, Event, TurnEnd};
use api::{Api, ApiError, ModelInfo, RemoteConfig, base_url};
use settings::{PermissionMode, Settings};
use tools::Access;

#[derive(Parser)]
#[command(name = "lscode", version, about = "LS Code: an AI coding agent in your terminal, by LessStrict")]
#[command(group(clap::ArgGroup::new("carry").args(["carry_on", "session"]).multiple(false)))]
struct Cli {
    #[command(subcommand)]
    command: Option<Sub>,

    /// Run one task without the full-screen interface and print the answer. "-" reads the task from standard input.
    #[arg(short = 'p', long = "print", value_name = "TASK")]
    print: Option<String>,

    /// With -p: how the result is printed. text (the answer), json (one object at the end, for
    /// scripts) or stream-json (one object per line as things happen, the last one being the
    /// same result object). The result says: ok, status (done, steps_refused, stopped,
    /// budget_reached, failed, not_signed_in), answer, texts, steps, refused, errors, model,
    /// session_id, seconds, cost_usd and the token counts. The program ends with 0 when the task
    /// is done, 1 when it failed, 2 when steps were refused because nobody could say yes, 3 when
    /// not signed in, 4 when the budget was reached and 130 when it was stopped.
    #[arg(long, value_name = "FORMAT", requires = "print")]
    output: Option<String>,
    /// Inputs for -p "/run NAME" declared in NAME.inputs.json.
    #[arg(long,requires="print")]
    input_json: Option<String>,
    /// Require a final JSON answer matching this local schema.
    #[arg(long,requires="print")]
    output_schema: Option<std::path::PathBuf>,
    /// Permit one local repair of a Markdown-fenced JSON answer.
    #[arg(long,requires="output_schema")]
    repair_output: bool,
    /// Validate the template, inputs and schema locally, without a provider.
    #[arg(long,requires="print")]
    validate_only: bool,
    /// Append content-free timing and usage data to this local JSONL file.
    #[arg(long,requires="print")]
    metrics: Option<std::path::PathBuf>,

    /// Model to use for this run (see /model inside lscode).
    #[arg(long)]
    model: Option<String>,

    /// Thinking effort level for this run (e.g. low, medium, high, max).
    #[arg(long)]
    effort: Option<String>,

    /// Keep final replies brief and easy to scan for this run.
    #[arg(long)]
    short: bool,

    /// How much may happen without asking: ask, auto-edit, full or plan.
    #[arg(long, value_name = "MODE")]
    mode: Option<String>,

    /// Stop a task once it has cost this many dollars.
    #[arg(long, value_name = "USD")]
    budget: Option<f64>,

    /// Switch the guard off for this run, in the modes where it asks (ask and auto-edit). Full
    /// access asks nothing, so it does not need this.
    #[arg(long = "no-guard")]
    no_guard: bool,

    /// With -p: keep working until an independent judge confirms the task is finished.
    #[arg(long, requires = "print")]
    goal: bool,

    /// Carry on with the most recent session in this folder. With -p the task is added to that
    /// session (when there is none, it starts a new one).
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    carry_on: bool,

    /// Choose an earlier session in this folder to carry on with.
    #[arg(long, conflicts_with = "print")]
    resume: bool,

    /// With -p: carry on with the saved session that has this id (the session_id of an earlier result).
    #[arg(long, value_name = "ID", requires = "print", conflicts_with = "resume")]
    session: Option<String>,

    /// With --continue or --session: branch off into a fresh forked session instead of modifying the original.
    #[arg(long, requires = "carry")]
    fork: bool,

    /// Comma-separated fallback models tried in order when the primary model is unavailable or rate-limited.
    #[arg(long = "fallback-model", value_name = "MODELS")]
    fallback_model: Option<String>,

    /// Minimal mode: skip LessStrict cloud/keychain reads, hooks, plugins, MCP, rules, memory, and skills.
    #[arg(long)]
    bare: bool,

    /// Safe troubleshooting mode: disable hooks, plugins, MCP, rules, memory, and skills while keeping configured auth/model.
    #[arg(long = "safe-mode")]
    safe_mode: bool,

    /// Run inside a disposable isolated git worktree snapshot (with -p).
    #[arg(short = 'w', long, requires = "print", conflicts_with = "carry")]
    worktree: bool,

    /// Attach an extra read-only directory to this session (repeatable).
    #[arg(long = "add-dir", value_name = "DIR")]
    add_dir: Vec<std::path::PathBuf>,

    /// Restrict tools to a comma-separated list of names ("" for none, "default" for standard).
    #[arg(long, value_name = "TOOLS")]
    tools: Option<String>,

    /// Auto-approve matching tools for this session (e.g. "shell(git *),edit_file").
    #[arg(long = "allowed-tools", value_name = "TOOLS")]
    allowed_tools: Vec<String>,

    /// Exclude matching tools from this session (e.g. "browser,web_search").
    #[arg(long = "disallowed-tools", value_name = "TOOLS")]
    disallowed_tools: Vec<String>,

    /// Defer secondary built-in tools behind `tool_search` to shrink prompt schemas.
    #[arg(long = "compact-tools")]
    compact_tools: bool,

    /// Replace the default system prompt for this session.
    #[arg(long = "system-prompt", value_name = "TEXT")]
    system_prompt: Option<String>,

    /// Append extra instructions to the end of the system prompt for this session.
    #[arg(long = "append-system-prompt", value_name = "TEXT")]
    append_system_prompt: Option<String>,

    /// Do not save the session transcript to disk (with -p).
    #[arg(long = "no-session-persistence", requires = "print")]
    no_session_persistence: bool,

    /// Write a JSON usage report (cost, tokens, requests, status) to PATH even when the run fails (with -p).
    #[arg(long = "usage-file", value_name = "PATH", requires = "print")]
    usage_file: Option<std::path::PathBuf>,

    /// Auto-compaction window: "auto" or an explicit token threshold (e.g. 200000).
    #[arg(long, value_name = "AUTO|TOKENS")]
    autocompact: Option<String>,

    /// Maximum nesting depth for read-only research subagents (1-4, default 2).
    #[arg(long = "subagent-depth", value_name = "N")]
    subagent_depth: Option<u8>,
}

#[derive(Subcommand)]
enum Sub {
    /// Attach a local reference by name. Omit arguments to list, use --remove NAME to detach.
    Reference {
        name:Option<String>, root:Option<std::path::PathBuf>,
        #[arg(long,requires="name",conflicts_with="root")] remove:bool,
    },
    /// Preview or run a check on selected files in a disposable offline Linux container.
    Isolate(pilots::Runner),
    /// Sign this computer in to your LessStrict account.
    Login,
    /// Sign this computer out.
    Logout,
    /// Show which account is signed in.
    Whoami,
    /// View or switch your active LessStrict Team workspace (`lscode team`, `lscode team use <name|personal>`).
    Team {
        /// Action: status (default) or use
        action: Option<String>,
        /// Team name, team ID, or "personal" when switching workspaces.
        target: Option<String>,
    },
    /// Install the newest version of LS Code.
    Update {
        /// Also stop any active tasks holding an older background service and switch to the new version immediately.
        #[arg(long, alias = "restart")]
        force: bool,
        /// Open the Microsoft Store or release download page in your browser.
        #[arg(long)]
        open: bool,
    },
    /// List the sessions that are running in the background.
    Sessions,
    /// Manage LS Code Voice ("Hey LS" Jarvis assistant, male/female voices, API key, and testing).
    Voice {
        /// status | voices | test | set-voice | set-model | set-wake | set-key | remove-key
        action: Option<String>,
        /// Value for set-voice, set-model, set-wake, set-key, or gender filter for voices (female|male).
        value: Option<String>,
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check a project's interface code against LS Code's design rules. Changes nothing.
    DesignCheck {
        /// A file or folder. Without one: the current folder.
        path: Option<String>,
        /// Also open this address (or HTML file) in a real browser at phone and desktop width.
        #[arg(long, value_name = "ADDRESS")]
        url: Option<String>,
        /// Output machine-readable JSON instead of plain text.
        #[arg(long)]
        json: bool,
        /// List every finding per rule without truncating to 5.
        #[arg(long)]
        all: bool,
    },
    /// Open a background session again. Without an id: the one used most recently.
    Attach { id: Option<String> },
    /// Background tasks: work that goes on with nobody watching, after the window or the terminal
    /// that started it is closed, and is carried on if the background service ends unexpectedly.
    /// Without an action: the list.
    Bg {
        #[command(subcommand)]
        action: Option<BgAction>,
    },
    /// Put this build (or --from FILE) where LS Code is installed, keeping the copy there to go back
    /// to. A folder LS Code runs from gets it the next time LS Code is opened from there; the
    /// launcher then watches it come up and goes back to the earlier copy when it does not.
    Install {
        /// The install folder (the one with lscode.exe). Can be given more than once.
        #[arg(long, required = true)]
        into: Vec<std::path::PathBuf>,
        /// The program to install. Default: this one.
        #[arg(long)]
        from: Option<std::path::PathBuf>,
        /// The launcher (lscode-app) to install with it. Default: the one next to the program.
        #[arg(long)]
        app: Option<std::path::PathBuf>,
        /// Only say what is installed there, what waits, and what can be gone back to.
        #[arg(long, conflicts_with = "rollback")]
        status: bool,
        /// Go back to the copy that ran before the last switch.
        #[arg(long)]
        rollback: bool,
    },
    /// The background service that keeps sessions running. Started automatically.
    #[command(hide = true)]
    Daemon {
        /// Action: status, restart, cancel, or stop (omit to run the service).
        action: Option<String>,
        /// Target session or background task ID (or "all") for `cancel`.
        target: Option<String>,
        /// Stop active tasks/sessions so the service can restart or end immediately.
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON (for `status`).
        #[arg(long)]
        json: bool,
    },
    /// Crews: robots that keep working by themselves. Without an action: how they are doing.
    /// Actions: start, stop, ok (approve what waits for you), remove; each followed by the crew's name.
    /// start switches on what a command or a scheduled task switched off. A crew you stopped by hand
    /// (the Crew page, /crew stop) is started by hand: the Crew page, or /crew start in LS Code.
    /// tell "<crew>" "<robot or all>" "<instruction>" adds a standing instruction while the crew works.
    /// model "<crew>" "<robot or all>" "<model or default>" gives a robot another model, also while it works.
    /// nonstop "<crew>" on|off: no rest between turns and no limit on turns, also while it works.
    Crew {
        action: Option<String>,
        name: Vec<String>,
    },
    /// Open LS Code in a window instead of the terminal: the same sessions and settings.
    App {
        /// Optional project folder to open in the desktop window.
        path: Option<std::path::PathBuf>,
    },
    /// For editors (Zed, JetBrains and others that speak the Agent Client Protocol): they start this
    /// themselves and talk to it. `lscode acp login` signs in, for editors that offer to.
    Acp { action: Option<String> },
    /// Play LS Code's sounds: question, attention, done, failed. Without a name: all four.
    Sound {
        name: Option<String>,
        /// Write the sound to this file instead of playing it.
        #[arg(long, value_name = "FILE")]
        save: Option<String>,
    },
    /// Manage MCP servers, which give the model extra tools.
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Add models from OpenAI, Anthropic, Google and others with your own API key.
    Providers {
        #[command(subcommand)]
        action: Option<ProviderAction>,
    },
    /// Detect, search, download, and run local AI models on your computer.
    Local {
        #[command(subcommand)]
        action: Option<LocalAction>,
    },
    /// Connect your existing AI coding subscriptions (Claude Code, Antigravity, Kimi Code, Codex, Gemini CLI, Z.AI, Copilot, OpenCode).
    Subscriptions {
        #[command(subcommand)]
        action: Option<SubAction>,
    },
    /// Manage messaging channels (WhatsApp QR scan, Telegram, Discord, Slack, Matrix, Mattermost, Signal, Webhooks).
    Channels {
        #[command(subcommand)]
        action: Option<ChannelAction>,
    },
    /// Browse, security-inspect, install, and manage MCP servers, Agent Skills, and Open Plugins.
    Marketplace {
        #[command(subcommand)]
        action: Option<MarketplaceAction>,
    },
    /// Show token usage, cache efficiency, top models, and estimated spend across saved sessions.
    Stats {
        /// Limit to the last N days (omit for all saved sessions).
        #[arg(long)]
        days: Option<u64>,
    },
    /// Show detected & active Language Servers (LSP) for this workspace.
    Lsp,
    /// Show every discovered AGENTS.md / CLAUDE.md / LSCODE.md / Cursor / Copilot instruction file and its token cost.
    Instructions {
        /// Output structured JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
    /// Manage declarative per-tool permission rules (`lscode rules`, `lscode rules add <allow|ask|deny> <tool> <pattern>`).
    Rules {
        /// Optional action: list (default), add, remove, clear
        action: Option<String>,
        /// Remaining rule arguments
        args: Vec<String>,
    },
    /// Start the embeddable HTTP/SSE + JSON-RPC 2.0 + Webhook API server for SDKs and automations.
    Serve {
        /// Bind host address (default: 127.0.0.1).
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// TCP port to listen on (default: 4096).
        #[arg(long, default_value_t = 4096)]
        port: u16,
        /// Optional Bearer API token (defaults to ~/.lscode/serve-token or LSCODE_SERVE_TOKEN).
        #[arg(long)]
        token: Option<String>,
        /// Disable Bearer auth on localhost (loopback only).
        #[arg(long)]
        no_auth: bool,
        /// Print a single machine-readable JSON readiness line (`{"ok":true,"url":...,"port":...,"token":...}`) on stdout.
        #[arg(long)]
        print_json: bool,
        /// Default workspace folder for API calls (defaults to current folder).
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
    },
    /// Indexed BM25+ full-text search across all past LS Code conversations (`"phrase"`, `-exclude`, `file:`, `role:`, `days:`).
    Search {
        /// Search query words (supports `"phrase"`, `-exclude`, `file:`, `role:`, `project:`, `model:`, `days:`).
        #[arg(required = true)]
        query: Vec<String>,
        /// Restrict results to the current project folder.
        #[arg(long)]
        project: bool,
        /// Filter by message role (`user`, `assistant`, or `tool`).
        #[arg(long)]
        role: Option<String>,
        /// Filter by file path substring touched in the session.
        #[arg(long)]
        file: Option<String>,
        /// Only include sessions updated in the last N days.
        #[arg(long)]
        days: Option<u64>,
        /// Maximum number of results (default 10).
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Print results as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage skills, health audits, autonomous proposals, consolidations, and backup snapshots.
    Skills {
        #[command(subcommand)]
        action: Option<SkillsAction>,
    },
    /// Manage HMAC-verified webhook-triggered automated workflows (`lscode workflows add|list|remove|toggle|secret|test`).
    Workflows {
        #[command(subcommand)]
        action: Option<WorkflowsAction>,
    },
    /// Manage LS Code plugins (hooks, custom tools, custom slash commands, and project trust).
    Plugins {
        #[command(subcommand)]
        action: Option<PluginsAction>,
    },
    /// Expose LS Code's memory, cross-session search, skills, and code outlines as an MCP stdio server.
    #[command(name = "mcp-serve")]
    McpServe {
        /// Workspace folder to serve project memory, skills, and code outlines for (defaults to current folder).
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// Proxy live tools directly to the active parent LS Code session bridge (`LSCODE_BRIDGE_URL`).
        #[arg(long)]
        bridge: bool,
    },
    /// Invoke a live tool on the active parent LS Code session bridge (`lscode tool list` or `lscode tool <name> --arg k=v ...`).
    Tool {
        /// Tool name (or `list` to list all active LS Code tools in this session).
        name: Option<String>,
        /// JSON object arguments for the tool (use `-` to read JSON from stdin).
        #[arg(long)]
        json: Option<String>,
        /// Path to a JSON file containing arguments for the tool.
        #[arg(long = "json-file")]
        json_file: Option<std::path::PathBuf>,
        /// Repeatable `key=value` tool arguments (no JSON quoting needed on Windows PowerShell).
        #[arg(short = 'a', long = "arg", value_name = "KEY=VALUE")]
        args: Vec<String>,
    },
    /// Check the health of your LS Code installation, configs, LSPs, tools, and runtimes.
    Doctor {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show a byte and token breakdown of the system prompt, instructions, memory, and tool schemas.
    #[command(name = "prompt-size")]
    PromptSize {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Include cloud feature tools when signed in (default inspects local core schema).
        #[arg(long)]
        compact: bool,
    },
    /// Manage 3-tier BM25+ persistent memory (`list`, `add`, `edit`, `forget`, `search`, `curate`, `stats`, `reindex`).
    Memory {
        /// Action: list (default), add, edit, forget, search, curate, stats, reindex.
        action: Option<String>,
        /// Additional arguments (fact text, index, or query).
        args: Vec<String>,
        /// Tier: project (default for add/edit/forget), personal, or user.
        #[arg(long)]
        scope: Option<String>,
        /// For curate: preview changes without writing to disk.
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// For curate: prune unaccessed low-importance facts older than N days.
        #[arg(long = "stale-days")]
        stale_days: Option<u64>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage scheduled tasks (`list`, `add`, `edit`, `enable`, `disable`, `remove`, `run`, `runs`, `pause-all`, `resume-all`).
    Schedule {
        /// Action: list (default), add, edit, enable, disable, remove, run, runs, pause-all, resume-all.
        action: Option<String>,
        /// Job ID/number or positional arguments.
        args: Vec<String>,
        /// Schedule timing (e.g. "daily 09:00", "every 30m", or 5-field cron).
        #[arg(long)]
        when: Option<String>,
        /// Task prompt for an LLM-driven scheduled run.
        #[arg(long)]
        task: Option<String>,
        /// Zero-token shell command run directly without invoking an LLM.
        #[arg(long)]
        script: Option<String>,
        /// Optional label.
        #[arg(long)]
        name: Option<String>,
        /// Optional IANA timezone (e.g. America/New_York, Asia/Karachi).
        #[arg(long)]
        tz: Option<String>,
        /// Optional permission mode (ask, auto-edit, full, plan).
        #[arg(long)]
        mode: Option<String>,
        /// Optional maximum executions before auto-disabling.
        #[arg(long = "max-runs")]
        max_runs: Option<u32>,
        /// Save switched off (for add).
        #[arg(long)]
        off: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect and validate user lifecycle hooks (`list`, `path`, `validate`).
    Hooks {
        /// Action: list (default), path, validate.
        action: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a shell completion script (`bash`, `zsh`, `fish`, or `powershell`).
    Completions {
        /// Target shell: bash, zsh, fish, powershell (or pwsh).
        shell: String,
    },
    /// Internal board bridge invoked by CLI subscription crew robots in full-access mode.
    #[command(name = "_crew-board", hide = true)]
    CrewBoard {
        #[arg(long)]
        crew: String,
        #[arg(long)]
        robot: String,
        #[arg(long)]
        json: String,
    },
}

#[derive(Subcommand)]
enum WorkflowsAction {
    /// List configured webhook workflows and their recent runs.
    List,
    /// Add a webhook-triggered workflow (prints the generated HMAC signing secret once).
    Add {
        /// URL slug (`/v1/webhooks/<slug>`)
        slug: String,
        /// Prompt template supporting `{{event}}`, `{{delivery_id}}`, `{{payload.field}}`, `{{payload_json}}`.
        prompt: String,
        /// Optional display name
        #[arg(long, default_value = "")]
        name: String,
        /// Webhook provider signature format: github, stripe, sentry, or custom
        #[arg(long, default_value = "custom")]
        source: String,
        /// Event filter (repeatable, e.g. `--event push --event pull_request.opened`; empty = all events)
        #[arg(short = 'e', long = "event")]
        events: Vec<String>,
        /// Permission mode when the workflow runs: plan, ask, auto-edit, or full
        #[arg(long, default_value = "auto-edit")]
        mode: String,
        /// Minimum seconds between runs for this workflow
        #[arg(long, default_value_t = 0)]
        cooldown: u64,
        /// Project folder (defaults to current folder)
        #[arg(long)]
        folder: Option<std::path::PathBuf>,
        /// Optional custom signing secret (auto-generated if omitted)
        #[arg(long)]
        secret: Option<String>,
        /// Optional recurring cron or timing schedule (e.g. `cron "0 9 * * 1-5"`, `@daily`, `every 2h`)
        #[arg(long)]
        schedule: Option<String>,
        /// Optional timezone for scheduled runs (e.g. `UTC`, `America/New_York`, `Asia/Karachi`)
        #[arg(long)]
        timezone: Option<String>,
        /// Max automatic retries on failure (0..5)
        #[arg(long, default_value_t = 0)]
        retries: u32,
    },
    /// Enable a workflow by slug or ID.
    Enable { target: String },
    /// Disable a workflow by slug or ID.
    Disable { target: String },
    /// Rotate and print a new signing secret for a workflow.
    RotateSecret {
        target: String,
        #[arg(long)]
        secret: Option<String>,
    },
    /// Remove a workflow and delete its signing secret.
    Remove { target: String },
    /// Dry-run a workflow's template & event filter locally against a JSON payload.
    Test {
        slug: String,
        #[arg(long, default_value = "webhook")]
        event: String,
        #[arg(long, default_value = "{}")]
        payload: String,
    },
}

#[derive(Subcommand)]
enum PluginsAction {
    /// List installed personal and project plugins with trust and active status.
    List,
    /// Inspect one plugin's manifest, hooks, tools, and slash commands.
    Inspect {
        /// Plugin ID
        id: String,
    },
    /// Create a ready-to-run starter plugin (`lscode-plugin.json` + `handler.mjs`).
    Create {
        /// Plugin slug (lowercase letters, digits, hyphens, underscores)
        id: String,
        /// Create inside the current project (`.lscode/plugins/`) instead of personal home (`~/.lscode/plugins/`).
        #[arg(long)]
        project: bool,
        /// Optional short description
        #[arg(long, default_value = "")]
        description: String,
    },
    /// Enable a previously disabled plugin.
    Enable { id: String },
    /// Disable a plugin without deleting its files.
    Disable { id: String },
    /// Trust a project-scoped plugin (`.lscode/plugins/<id>`) so its hooks and tools may run.
    Trust { id: String },
    /// Revoke trust for a project-scoped plugin.
    Untrust { id: String },
    /// Validate a plugin manifest and verify all declared hook/tool executables exist.
    Test { id: String },
    /// Install a plugin from a local directory (scanned for hidden Unicode / safety checks).
    Install {
        /// Path to a folder containing `lscode-plugin.json`
        folder: std::path::PathBuf,
        /// Install into the current project (`.lscode/plugins/`) instead of personal home (`~/.lscode/plugins/`).
        #[arg(long)]
        project: bool,
    },
    /// Delete a plugin directory permanently.
    Remove { id: String },
}

#[derive(Subcommand)]
enum SkillsAction {
    /// List installed skills with usage & success-rate telemetry.
    List,
    /// Audit skills for duplicates, stale entries, bloated instructions, high failure rates, and orphan stats.
    Audit,
    /// List pending autonomous skill crystallization/refinement/consolidation proposals.
    Proposals {
        /// Include already approved and dismissed proposals.
        #[arg(long)]
        all: bool,
    },
    /// Approve and apply a pending skill proposal by ID.
    Approve { id: String },
    /// Evaluate paired held-out examples from a local JSON file before approving a draft.
    Trial { id: String, results: std::path::PathBuf },
    /// Dismiss a pending skill proposal by ID.
    Dismiss { id: String },
    /// Merge a duplicate custom skill into a target skill and combine telemetry.
    Consolidate { keep: String, merge: String },
    /// Prune orphaned skill telemetry entries.
    Prune,
    /// List automatic pre-mutation skill backup snapshots.
    Snapshots {
        /// Optional skill name filter.
        name: Option<String>,
    },
    /// Rollback a custom skill to a backup snapshot (defaults to latest).
    Rollback {
        name: String,
        snapshot_id: Option<String>,
    },
}

#[derive(Subcommand)]
enum MarketplaceAction {
    /// List installed plugins, MCP servers, and skills.
    List,
    /// Search live registries (`mcp`, `skills`, or `plugins`).
    Search {
        /// Catalog: mcp, skills, or plugins
        kind: String,
        /// Search query (optional)
        #[arg(default_value = "")]
        query: String,
        /// For `mcp`: filter by transport (`all`, `remote`, `local`, or `nokey`).
        #[arg(long, default_value = "all")]
        transport: String,
        /// For `plugins`: filter by category (e.g. `development`, `productivity`, `security`, or `all`).
        #[arg(long, default_value = "all")]
        category: String,
    },
    /// Security-inspect an item before installing (`mcp <name>`, `skill <owner/repo/skill-id>`, or `plugin <name>`).
    Inspect {
        /// Item type: mcp, skill, or plugin
        kind: String,
        /// Identifier (e.g. `vercel-labs/agent-skills/vercel-react-best-practices` or `code-review`)
        target: String,
    },
    /// Install an MCP server, skill, or plugin after running static security checks.
    Install {
        /// Item type: mcp, skill, or plugin
        kind: String,
        /// Identifier (slug, registry name, `owner/repo/skill-id`, or plugin name)
        target: String,
        /// Custom server name when installing an MCP server.
        #[arg(long)]
        name: Option<String>,
        /// Environment variable `KEY=VALUE` for MCP servers/plugins (repeatable; use `TARGET_ARG=...` for path/arg templates).
        #[arg(short = 'e', long = "env", value_name = "KEY=VAL")]
        env: Vec<String>,
        /// HTTP header `NAME=VALUE` for remote MCP servers/plugins (repeatable).
        #[arg(short = 'H', long = "header", value_name = "NAME=VAL")]
        header: Vec<String>,
        /// Install skill/plugin into the current project (`.lscode/`) instead of personal home (`~/.lscode/`).
        #[arg(long)]
        project: bool,
        /// Confirm installation even when static security review reports high-risk findings.
        #[arg(long)]
        yes: bool,
    },
    /// Live-test an installed MCP server's connectivity, latency, and tools.
    Test {
        /// Installed MCP server name (as shown by `lscode marketplace list` or `lscode mcp list`).
        name: String,
    },
    /// Enable an installed plugin, MCP server, or skill.
    Enable {
        kind: String,
        id: String,
    },
    /// Disable an installed plugin, MCP server, or skill.
    Disable {
        kind: String,
        id: String,
    },
    /// Uninstall a plugin, MCP server, or skill.
    Remove {
        kind: String,
        id: String,
    },
    /// Manage plugin marketplace sources (`list`, `add <owner/repo|url>`, `remove <name>`, `enable <name>`, `disable <name>`).
    Sources {
        #[arg(default_value = "list")]
        op: String,
        target: Option<String>,
    },
}

#[derive(Subcommand)]
enum BgAction {
    /// Start a task in the background service. It keeps going when this terminal closes.
    Start {
        /// What to do.
        #[arg(required = true, num_args = 1..)]
        task: Vec<String>,
        /// Work until an independent judge confirms it is finished.
        #[arg(long)]
        goal: bool,
        /// The folder to work in (default: the current one).
        #[arg(long, value_name = "DIR")]
        cwd: Option<std::path::PathBuf>,
        /// The model (default: your setting).
        #[arg(long)]
        model: Option<String>,
        /// ask, auto-edit, full or plan (default: your setting). Steps the mode does not allow wait
        /// for you: answer them in the window or with lscode attach.
        #[arg(long)]
        mode: Option<String>,
        /// How hard the model thinks (default: your setting).
        #[arg(long)]
        effort: Option<String>,
        /// Stop when the task has cost this much (USD).
        #[arg(long, value_name = "USD")]
        budget: Option<f64>,
        /// Stop after this many hours.
        #[arg(long, value_name = "HOURS")]
        hours: Option<f64>,
        /// Print the task as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the background tasks and how each stands.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause a task: the step under way is stopped; resume carries on from there.
    Pause { id: String },
    /// Carry on with a task that is paused, stopped, failed or interrupted.
    Resume { id: String },
    /// Stop a task for good (it can still be resumed).
    Stop { id: String },
}

#[derive(Subcommand)]
enum ChannelAction {
    /// Show status of all configured channels, pending pairing requests, and webhooks.
    Status,
    /// Run health diagnostics on all channels, keychain secrets, Node.js, Voice STT, and media cache.
    Doctor,
    /// Link WhatsApp by scanning a QR code right in your terminal (or via 8-digit phone pairing code).
    Whatsapp {
        /// Action: pair (default) or unlink
        #[arg(default_value = "pair")]
        op: String,
        /// Optional phone number with country code (e.g. +15551234567) to link via 8-digit pairing code instead of QR.
        #[arg(long)]
        phone: Option<String>,
    },
    /// Connect a messaging platform (`telegram`, `discord`, `slack`, `matrix`, `mattermost`, `signal`, `whatsapp-cloud`).
    /// Secrets are prompted securely without echoing when omitted from arguments.
    Connect {
        /// Platform: telegram, discord, slack, matrix, mattermost, signal, or whatsapp-cloud
        platform: String,
        /// Optional connection arguments (e.g. homeserver URL, server URL, phone ID, or phone number).
        args: Vec<String>,
    },
    /// Disconnect a messaging platform and remove its local token/auth (`whatsapp`, `telegram`, `discord`, `slack`, `matrix`, `mattermost`, `signal`).
    Disconnect {
        platform: String,
    },
    /// List, approve, or deny pending DM pairing requests (`list`, `approve <id|code> [--outbound]`, `deny <id|code>`).
    Pairs {
        /// Operation: list (default), approve, or deny
        #[arg(default_value = "list")]
        op: String,
        /// Pairing request ID or 6-digit code (for approve/deny).
        id: Option<String>,
        /// With `approve`: also add this sender to Allowed Outbound Contacts (with Ask confirmation).
        #[arg(long)]
        outbound: bool,
    },
    /// Add a phone number, user ID, or group/channel ID to a channel's inbound, groups, or outbound AI firewall list.
    Allow {
        /// Channel: whatsapp, telegram, discord, slack, matrix, mattermost, or signal
        channel: String,
        /// Contact list: inbound, outbound, or groups
        list: String,
        /// Phone number (e.g. +15551234567), user ID, chat ID, room ID, or group JID
        id: String,
        /// Friendly nickname/label (optional)
        #[arg(long, default_value = "")]
        label: String,
        /// Note for the AI or yourself (optional)
        #[arg(long, default_value = "")]
        note: String,
        /// For `outbound`: `ask` (default, confirms before sending) or `auto` (when outbound policy is allowlist_auto)
        #[arg(long, default_value = "ask")]
        mode: String,
    },
    /// Remove a contact or group from a channel's inbound, outbound, or groups list.
    Disallow {
        channel: String,
        /// Contact list: inbound, outbound, or groups
        list: String,
        id: String,
    },
    /// View or update a channel's inbound & outbound AI firewall policy.
    Policy {
        /// Channel: whatsapp, telegram, discord, slack, matrix, mattermost, or signal
        channel: String,
        /// Inbound DM policy: self_only, pairing, allowlist, or open
        #[arg(long)]
        dm: Option<String>,
        /// Group policy: disabled, allowlist_mention, or allowlist_all
        #[arg(long)]
        groups: Option<String>,
        /// Outbound AI contact policy: disabled, ask_first, or allowlist_auto
        #[arg(long)]
        outbound: Option<String>,
        /// Daily outbound AI message limit (0 = unlimited, max 500)
        #[arg(long)]
        limit: Option<u32>,
        /// Quiet hours start (`HH:MM`, or `""` to clear)
        #[arg(long)]
        quiet_start: Option<String>,
        /// Quiet hours end (`HH:MM`, or `""` to clear)
        #[arg(long)]
        quiet_end: Option<String>,
        /// Default permission mode for tasks from this channel: ask, auto-edit, plan, or full
        #[arg(long)]
        mode: Option<String>,
        /// Trigger prefix required on messages (or `""` to clear)
        #[arg(long)]
        prefix: Option<String>,
        /// Default project folder for tasks started from this channel
        #[arg(long)]
        folder: Option<String>,
    },
    /// Manage outbound webhooks (`list`, `add <name> <url> [--ai]`, `remove <name>`, `ai <name> <on|off>`, `test [name]`).
    Webhooks {
        /// Operation: list (default), add, remove, ai, or test
        #[arg(default_value = "list")]
        op: String,
        /// Webhook name (for add, remove, ai, or optional for test)
        name: Option<String>,
        /// Webhook URL (for add) or `on`/`off` (for ai)
        value: Option<String>,
        /// With `add`: allow the AI to send messages to this webhook (with confirmation)
        #[arg(long)]
        ai: bool,
        /// With `add`: optional formatter (`slack`, `discord`, `teams`, `googlechat`, `ntfy`, `json`)
        #[arg(long)]
        kind: Option<String>,
        /// With `add`: optional note describing this webhook
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Show or clear the recent Channels activity & outbound firewall audit log.
    Log {
        /// Number of recent entries to print (default 30)
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Clear the audit log
        #[arg(long)]
        clear: bool,
    },
    /// Send a test message (or file attachment) through a connected channel (`lscode channels test whatsapp +15551234567 "Hello!" [--file shot.png]`).
    Test {
        channel: String,
        target: String,
        message: String,
        /// Optional local file path to attach (image, PDF, code file, audio, etc.; supported on all 7 two-way channels).
        #[arg(long)]
        file: Option<String>,
    },
}

#[derive(Subcommand)]
enum SubAction {
    /// Detect installed & signed-in subscription CLIs and show their status.
    Status,
    /// Open the official CLI sign-in flow (claude, agy, kimi, codex, gemini, copilot, opencode).
    Login { id: String },
    /// Enable a connected subscription in your model picker.
    Enable { id: String },
    /// Disable a connected subscription from your model picker.
    Disable { id: String },
    /// View or toggle automatic connection of detected subscriptions (`on` or `off`).
    AutoConnect {
        /// Optional: `on` or `off` (omit to show current setting)
        mode: Option<String>,
    },
    /// Run a live connection test for any subscription ID.
    Test { id: String },
    /// Set a custom executable path for a CLI subscription (pass "" to clear).
    Path { id: String, path: String },
    /// Pin a custom model ID under any subscription (future-proof for new releases).
    AddModel { id: String, model: String },
    /// Remove a custom model ID from a subscription.
    RemoveModel { id: String, model: String },
    /// Connect Z.AI GLM Coding Plan (stores key securely in system keychain).
    ZaiConnect {
        /// Region: "global" (api.z.ai) or "china" (open.bigmodel.cn).
        #[arg(long, default_value = "global")]
        region: String,
    },
    /// Disconnect Z.AI GLM Coding Plan and delete its key from the system keychain.
    ZaiDisconnect,
}

#[derive(Subcommand)]
enum LocalAction {
    /// Show detected hardware, local runtimes, GPU unload policy, and enabled models.
    List,
    /// Scan this computer for LM Studio, Ollama, and GGUF models.
    Scan,
    /// Search Hugging Face GGUF models with device-fit scores.
    Search { query: String },
    /// Enable a discovered local model in your model picker.
    Enable { id: String },
    /// Hide a local model from your model picker.
    Disable { id: String },
    /// Unload a specific local model (or ALL loaded local models) to free GPU VRAM and system RAM.
    Unload {
        /// Optional model ID to unload (omit to unload all loaded local models across Ollama, LM Studio, and built-in runner).
        id: Option<String>,
    },
    /// View or set GPU auto-unload idle timeout (`never`, `turn`, or `<minutes>`).
    Idle {
        /// `never`, `turn` (after each turn), or `1`..`1440` minutes. Omit to view current setting.
        value: Option<String>,
    },
    /// View or toggle automatic GPU unload when switching away from a local model (`on` or `off`).
    UnloadOnSwitch {
        /// `on` or `off`. Omit to view current setting.
        value: Option<String>,
    },
    /// Set the context window size (in tokens) for a local model.
    Context { id: String, tokens: u64 },
    /// Add a custom folder containing .gguf models.
    AddFolder { path: String },
    /// Remove a custom .gguf folder.
    RemoveFolder { path: String },
    /// Show detected CPU, RAM, and GPU/VRAM specs.
    Hardware,
}

#[derive(Subcommand)]
enum ProviderAction {
    /// Connect a provider with an API key.
    ///
    /// One of: openai, anthropic, google, xai, deepseek, mistral, groq, openrouter, or "other" for
    /// any OpenAI-compatible server (with --name and --address). To change a custom provider you
    /// added, give its id instead of "other"; a saved key is kept only while its address stays the
    /// same. The key is asked for without being shown, or read from the LSCODE_PROVIDER_KEY
    /// variable. It is never given as an argument.
    Add {
        /// openai, anthropic, google, xai, deepseek, mistral, groq, openrouter, other, or a custom provider's id.
        #[arg(value_name = "PROVIDER")]
        which: String,
        /// For "other" (or a custom provider's id): its name, e.g. Ollama.
        #[arg(long)]
        name: Option<String>,
        /// For "other" (or a custom provider's id): its base URL, e.g. http://localhost:11434/v1.
        #[arg(long, value_name = "URL")]
        address: Option<String>,
        /// For "other" (or a custom provider's id): its models' context window, if the server does not report it.
        #[arg(long, value_name = "TOKENS")]
        context: Option<u64>,
    },
    /// Sign in to OpenRouter in your browser.
    Login,
    /// Add one of a provider's models by its ID.
    Model { provider: String, id: String },
    /// Remove a model from your lists.
    Hide { provider: String, id: String },
    /// Get a provider's current models.
    Refresh { provider: String },
    /// Remove a provider and delete its key.
    Remove { provider: String },
    /// Show connected providers and their models.
    List,
}

/// Reads a key typed or pasted at the terminal without showing it. From a pipe, the first line.
fn read_secret(prompt: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        return Ok(line.trim().to_string());
    }
    print!("{prompt}");
    std::io::stdout().flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let mut typed = String::new();
    let done = loop {
        match crossterm::event::read() {
            Ok(crossterm::event::Event::Key(k)) if k.kind != crossterm::event::KeyEventKind::Release => match k.code {
                crossterm::event::KeyCode::Enter => break Ok(()),
                crossterm::event::KeyCode::Char('c') if k.modifiers.contains(crossterm::event::KeyModifiers::CONTROL) => break Err(anyhow::anyhow!("Stopped.")),
                crossterm::event::KeyCode::Esc => break Err(anyhow::anyhow!("Stopped.")),
                crossterm::event::KeyCode::Backspace => {
                    typed.pop();
                }
                crossterm::event::KeyCode::Char(c) => typed.push(c),
                _ => {}
            },
            Ok(crossterm::event::Event::Paste(text)) => typed.push_str(text.trim()),
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    let _ = crossterm::terminal::disable_raw_mode();
    println!();
    done.map(|()| typed.trim().to_string())
}

#[derive(Subcommand)]
enum McpAction {
    /// Add a server: a command that starts it, or its https:// address.
    Add {
        name: String,
        /// The command and its arguments (KEY=value words first for settings), or an address.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        target: Vec<String>,
    },
    /// Remove a server.
    Remove { name: String },
    /// Enable a disabled MCP server.
    Enable { name: String },
    /// Disable an MCP server without removing it.
    Disable { name: String },
    /// Live-test an MCP server's connection, latency, and tools.
    Test { name: String },
    /// Sign in to a server on the web that asks for it (opens your browser).
    Login { name: String },
    /// Forget a server's sign-in.
    Logout { name: String },
    /// List the saved servers.
    List,
}

fn parse_kv_pairs(pairs: &[String], flag: &str) -> Result<std::collections::BTreeMap<String, String>> {
    let mut map = std::collections::BTreeMap::new();
    for raw in pairs {
        let Some((k, v)) = raw.split_once('=') else {
            bail!("Invalid {flag} argument \"{raw}\". Expected KEY=VALUE.");
        };
        let key = k.trim();
        if key.is_empty() {
            bail!("Invalid {flag} argument \"{raw}\": key cannot be empty.");
        }
        map.insert(key.to_string(), v.to_string());
    }
    Ok(map)
}

async fn run_mcp_test(name: &str) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| settings::home_dir());
    let cfg = mcp::McpConfig::read().map_err(|e| anyhow!("{e}"))?;
    let Some(srv) = cfg.servers.get(name).cloned() else {
        bail!("There is no MCP server called \"{name}\".");
    };
    println!("Testing MCP server \"{name}\"...");
    let (tools, ms) = mcp::test_server(name, &srv, Settings::load().proxy_mode, &cwd)
        .await
        .map_err(|e| anyhow!("{e}"))?;
    println!("OK — \"{name}\" connected in {ms}ms ({} tool{}):", tools.len(), if tools.len() == 1 { "" } else { "s" });
    for t in tools.iter().take(40) {
        let mut_tag = if t.disabled { " [muted]" } else { "" };
        let desc = if t.description.is_empty() { String::new() } else { format!(" — {}", tools::clip(&t.description, 72)) };
        println!("  - {}{mut_tag}{desc}", t.name);
    }
    if tools.len() > 40 {
        println!("  ...and {} more", tools.len() - 40);
    }
    Ok(())
}

fn parse_mode(s: &str) -> Result<PermissionMode> {
    Ok(match s.to_lowercase().as_str() {
        "ask" => PermissionMode::Ask,
        "auto-edit" | "autoedit" | "auto" => PermissionMode::AutoEdit,
        "full" | "full-access" => PermissionMode::Full,
        "plan" => PermissionMode::Plan,
        other => bail!("Unknown mode \"{other}\". Use ask, auto-edit, full or plan."),
    })
}

/// Everything a session needs at start: optional LessStrict account config plus local/BYOK/subscription models.
pub struct Startup {
    pub api: Api,
    pub remote: RemoteConfig,
    pub models: Vec<ModelInfo>,
    /// True when signed in to a LessStrict account and connected; false in local/guest or offline mode.
    pub signed_in: bool,
    /// Optional status note shown when falling back to local mode (e.g. offline or expired sign-in).
    pub offline_note: Option<String>,
}

/// The error for "nobody is signed in on this computer", so a script can be told that apart from
/// every other failure. It reads the same as before to everything that only prints it.
#[derive(Debug)]
pub struct NotSignedIn(&'static str);

impl std::fmt::Display for NotSignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for NotSignedIn {}

/// Lightweight startup handshake that fetches only account config (used by `whoami` and `providers`).
pub async fn connect_config() -> Result<(Api, RemoteConfig)> {
    let token = auth::load_token().ok_or_else(|| anyhow::Error::new(NotSignedIn("You are not signed in yet. Run: lscode login")))?;
    let api = Api::new(Some(token))?;
    let remote = match api.config().await {
        Ok(r) => r,
        Err(ApiError::Server { status: 401, .. }) => return Err(anyhow::Error::new(NotSignedIn("This computer's sign-in is no longer valid (it may have been removed on the dashboard). Run: lscode login"))),
        Err(e) => return Err(api::into_anyhow(e)),
    };
    Ok((api, remote))
}

/// Lightweight disk cache of account config & cloud models so CLI/daemon launches open in <20ms
/// without blocking on LessStrict HTTPS round-trips or 20+ CLI subscription probes. Contains zero secrets.
#[derive(serde::Serialize, serde::Deserialize)]
struct StartupCacheDisk {
    #[serde(default)]
    token_hash: String,
    #[serde(default)]
    cached_at: u64,
    #[serde(default)]
    remote: RemoteConfig,
    #[serde(default)]
    models: Vec<ModelInfo>,
}

fn startup_cache_path() -> std::path::PathBuf {
    settings::home_dir().join("startup-cache.json")
}

fn token_fingerprint(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(token.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn read_startup_cache(token: &str, max_age_secs: u64) -> Option<(RemoteConfig, Vec<ModelInfo>)> {
    let raw = std::fs::read_to_string(startup_cache_path()).ok()?;
    let disk: StartupCacheDisk = serde_json::from_str(&raw).ok()?;
    if disk.token_hash != token_fingerprint(token) {
        return None;
    }
    if disk.models.is_empty() {
        return None;
    }
    if now_epoch_secs().saturating_sub(disk.cached_at) > max_age_secs {
        return None;
    }
    Some((disk.remote, disk.models))
}

/// Reads recent disk-cached LessStrict account config and cloud models for `token` (no network).
pub fn cached_cloud_models(token: &str) -> Option<(RemoteConfig, Vec<ModelInfo>)> {
    read_startup_cache(token, 3600)
}

#[cfg(test)]
pub fn write_startup_cache_for_test(token: &str, remote: &RemoteConfig, cloud_models: &[ModelInfo]) {
    write_startup_cache(token, remote, cloud_models);
}

fn write_startup_cache(token: &str, remote: &RemoteConfig, cloud_models: &[ModelInfo]) {
    if cloud_models.is_empty() {
        return;
    }
    let path = startup_cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let disk = StartupCacheDisk {
        token_hash: token_fingerprint(token),
        cached_at: now_epoch_secs(),
        remote: remote.clone(),
        models: cloud_models.to_vec(),
    };
    if let Ok(text) = serde_json::to_string(&disk) {
        let tmp = path.with_extension("json.tmp");
        let _ = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path));
    }
}

/// Include IDs and model metadata. Accounts can expose the same number of different models.
fn subscription_snapshot(models: &[ModelInfo]) -> Vec<serde_json::Value> {
    models.iter().filter(|m| subscriptions::is_subscription_id(&m.id)).map(|m| serde_json::json!(m)).collect()
}

fn reload_subscriptions_if_changed(handle: &agent::EngineHandle, before: &[serde_json::Value]) {
    let mut models = Vec::new();
    subscriptions::extend(&mut models);
    if subscription_snapshot(&models) != before {
        handle.send(Command::ReloadProviders);
    }
}

fn sync_subscriptions_after_startup(handle: &agent::EngineHandle, models: &[ModelInfo]) {
    let before = subscription_snapshot(models);
    let handle = handle.clone();
    tokio::spawn(async move {
        subscriptions::wait_background_warm().await;
        reload_subscriptions_if_changed(&handle, &before);
    });
}

/// Fast startup variant used by interactive sessions (CLI daemon): serves fresh disk-cached
/// LessStrict config/models in <5ms while refreshing live in the background, and never blocks
/// startup on spawning external CLI subscription probes.
pub async fn connect_fast() -> Result<Startup> {
    subscriptions::warm_in_background(3600);
    let Some(token) = auth::load_token() else {
        let api = Api::new(None)?;
        let remote = RemoteConfig::guest();
        let mut models = Vec::new();
        providers::extend(&mut models, true);
        local::extend(&mut models, true);
        subscriptions::extend(&mut models);
        return Ok(Startup { api, remote, models, signed_in: false, offline_note: None });
    };

    if let Some((remote, mut models)) = read_startup_cache(&token, 600) {
        let api = Api::new(Some(token.clone()))?;
        api::mark_free(&mut models, &remote);
        providers::extend(&mut models, remote.features.own_models);
        local::extend(&mut models, remote.local_models_allowed());
        subscriptions::extend(&mut models);
        // Refresh disk cache quietly in the background so subsequent opens stay up to date.
        let api_bg = api.clone();
        tokio::spawn(async move {
            let (r, m) = tokio::join!(api_bg.config_fast(), api_bg.models_fast());
            if let (Ok(rc), Ok(cm)) = (r, m) {
                if !cm.is_empty() {
                    write_startup_cache(&token, &rc, &cm);
                }
            }
        });
        return Ok(Startup { api, remote, models, signed_in: true, offline_note: None });
    }

    connect().await
}

/// Connects to LessStrict when signed in, or boots directly into local-first guest mode when not
/// signed in (or offline) so connected subscriptions, local models, and BYOK API keys always work.
pub async fn connect() -> Result<Startup> {
    connect_with_options(true).await
}

/// Builds an offline/local-first startup without reading the OS keychain or contacting LessStrict cloud.
fn connect_offline(load_sub_cache: bool) -> Result<Startup> {
    if load_sub_cache {
        let _ = subscriptions::load_cached_from_disk();
    }
    let api = Api::new(None)?;
    let remote = RemoteConfig::guest();
    let mut models = Vec::new();
    providers::extend(&mut models, true);
    local::extend(&mut models, true);
    if load_sub_cache {
        subscriptions::extend(&mut models);
    }
    Ok(Startup { api, remote, models, signed_in: false, offline_note: None })
}

/// Like `connect`, but allows skipping the background subscription CLI probe (`claude`, `codex`,
/// `gemini`, `kimi`, `copilot`) — used by headless `-p` runs so running a local/BYOK/cloud model
/// never spawns unrelated external subscription CLIs.
pub async fn connect_with_options(warm_subscriptions: bool) -> Result<Startup> {
    if warm_subscriptions {
        subscriptions::warm_in_background(3600);
    } else {
        let _ = subscriptions::load_cached_from_disk();
    }
    let Some(token) = auth::load_token() else {
        let api = Api::new(None)?;
        let remote = RemoteConfig::guest();
        let mut models = Vec::new();
        providers::extend(&mut models, true);
        local::extend(&mut models, true);
        subscriptions::extend(&mut models);
        return Ok(Startup { api, remote, models, signed_in: false, offline_note: None });
    };

    let api = Api::new(Some(token.clone()))?;
    let (remote, models) = tokio::join!(api.config_fast(), api.models_fast());
    match remote {
        Ok(remote) => {
            let cloud = match models {
                Ok(list) if !list.is_empty() => list,
                _ => match api.models_fast().await {
                    Ok(list) if !list.is_empty() => list,
                    _ => read_startup_cache(&token, 86_400).map(|(_, m)| m).unwrap_or_default(),
                },
            };
            write_startup_cache(&token, &remote, &cloud);
            let mut models = cloud;
            api::mark_free(&mut models, &remote);
            providers::extend(&mut models, remote.features.own_models);
            local::extend(&mut models, remote.local_models_allowed());
            subscriptions::extend(&mut models);
            Ok(Startup { api, remote, models, signed_in: true, offline_note: None })
        }
        Err(ApiError::Server { status: 401, .. }) => {
            let _ = std::fs::remove_file(startup_cache_path());
            let remote = RemoteConfig::guest();
            let mut models = Vec::new();
            providers::extend(&mut models, true);
            local::extend(&mut models, true);
            subscriptions::extend(&mut models);
            Ok(Startup {
                api: Api::new(None)?,
                remote,
                models,
                signed_in: false,
                offline_note: Some("Your LessStrict sign-in expired. Working in local mode — click Sign in to reconnect.".to_string()),
            })
        }
        Err(e) => {
            // Never lock out local models, BYOK providers, or connected subscriptions when offline.
            let remote = RemoteConfig::guest();
            let mut models = Vec::new();
            providers::extend(&mut models, true);
            local::extend(&mut models, true);
            subscriptions::extend(&mut models);
            Ok(Startup {
                api: Api::new(None)?,
                remote,
                models,
                signed_in: false,
                offline_note: Some(format!("LessStrict is unreachable ({e}) — working in local mode.")),
            })
        }
    }
}

/// When ssh (started by the server vault) needs a password, it runs this same program and reads the
/// answer from its output. Any other question, such as confirming a changed host key, gets no answer.
fn answer_ssh_prompt() -> bool {
    let Ok(secret) = std::env::var(servers::ASKPASS_ENV) else { return false };
    let prompt = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    if prompt.contains("yes/no") || prompt.contains("fingerprint") {
        std::process::exit(1);
    }
    println!("{secret}");
    true
}

type BoxFut = std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>>>>;

#[tokio::main]
async fn main() {
    if answer_ssh_prompt() {
        return;
    }
    // One TLS provider for the whole program; set before the first connection.
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Err(e) = Box::pin(run()).await {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    // Before anything can put another file where this program was started from.
    copy::note();
    store::leave_package_folder();
    // A command line that cannot be understood ends with 1, like every other failure: 2 is kept
    // for "steps were refused" in `lscode -p`. Asking for --help or --version is not a failure.
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        let _ = e.print();
        std::process::exit(if e.use_stderr() { 1 } else { 0 });
    });
    if !matches!(cli.command, Some(Sub::Daemon { .. })) {
        tokio::task::spawn_blocking(update::cleanup);
    }
    match cli.command {
        Some(Sub::Reference{name,root,remove})=>pilots::reference(&std::env::current_dir()?,name,root,remove),
        Some(Sub::Isolate(args))=>pilots::isolated(&std::env::current_dir()?,args).await,
        Some(Sub::Login) => Box::pin(auth::login()).await,
        Some(Sub::Logout) => Box::pin(async {
            // Background sessions hold the sign-in in memory; they end with it.
            let _ = daemon::stop().await;
            auth::logout().await
        }).await,
        Some(Sub::Providers { action }) => run_providers(action).await,
        Some(Sub::Local { action }) => run_local(action).await,
        Some(Sub::Subscriptions { action }) => run_subscriptions(action).await,
        Some(Sub::Channels { action }) => run_channels(action).await,
        Some(Sub::Voice { action, value, json }) => Box::pin(run_voice(action, value, json)).await,
        Some(Sub::Marketplace { action }) => run_marketplace(action).await,
        Some(Sub::Mcp { action }) => run_mcp(action).await,
        Some(Sub::Daemon { action, target, force, json }) => run_daemon(action, target, force, json).await,
        Some(Sub::Crew { action, name }) => run_crew(action, name).await,
        Some(Sub::CrewBoard { crew, robot, json }) => {
            let raw = if json.trim() == "-" {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf).map_err(|e| anyhow!("Could not read board JSON from stdin: {e}"))?;
                buf
            } else {
                json
            };
            let val: serde_json::Value = serde_json::from_str(raw.trim()).map_err(|e| anyhow!("Invalid board JSON: {e}"))?;
            let (_, out) = crew::board_call(&crew::Seat { crew, robot }, &val);
            if !out.content.is_empty() {
                println!("{}", out.content);
            }
            if !out.ok {
                bail!("{}", out.content);
            }
            Ok(())
        }
        Some(Sub::Sessions) => run_sessions().await,
        Some(Sub::Bg { action }) => run_bg(action).await,
        Some(Sub::Install { into, from, app, status, rollback }) => {
            let said = tokio::task::spawn_blocking(move || install::run(install::Request { into, from, app, status, rollback })).await??;
            print!("{said}");
            Ok(())
        }
        Some(Sub::DesignCheck { path, url, json, all }) => run_design_check(path, url, json, all).await,
        Some(Sub::Doctor { json }) => run_doctor(json).await,
        Some(Sub::PromptSize { json, compact }) => run_prompt_size(json, compact),
        Some(Sub::Memory { action, args, scope, dry_run, stale_days, json }) => run_memory_cli(action.as_deref(), &args, scope.as_deref(), dry_run, stale_days, json),
        Some(Sub::Schedule { action, args, when, task, script, name, tz, mode, max_runs, off, json }) => run_schedule_cli(action.as_deref(), &args, when.as_deref(), task.as_deref(), script.as_deref(), name.as_deref(), tz.as_deref(), mode.as_deref(), max_runs, off, json),
        Some(Sub::Hooks { action, json }) => run_hooks_cli(action.as_deref(), json),
        Some(Sub::Completions { shell }) => run_completions(&shell),
        Some(Sub::Attach { id }) => Box::pin(tui::run(Settings::for_new_session(), std::env::current_dir()?, Some(id), tui::Open::Fresh, None)).await,
        Some(Sub::Update { force, open }) => run_update(force, open).await,
        Some(Sub::Acp { action }) => run_acp(action).await,
        Some(Sub::App { path }) => {
            let start_dir = match path {
                Some(p) if p.is_dir() => p,
                Some(p) => p.parent().filter(|d| d.is_dir()).map(std::path::Path::to_path_buf).unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))),
                None => std::env::current_dir()?,
            };
            #[cfg(feature = "desktop")]
            {
                if let Err(e) = app::run(Settings::for_new_session(), start_dir) {
                    let log_path = settings::home_dir().join("window.log");
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log_path)
                        .and_then(|mut f| writeln!(f, "{} startup error: {e:#}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S")));
                    return Err(e);
                }
                return Ok(());
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = start_dir;
                return launch_external_desktop_app();
            }
        }
        Some(Sub::Sound { name, save }) => run_sound(name, save).await,
        Some(Sub::Whoami) => run_whoami().await,
        Some(Sub::Team { action, target }) => run_team(action, target).await,
        Some(Sub::Stats { days }) => {
            println!("{}", history::compute_stats(days).format_report(days));
            Ok(())
        }
        Some(Sub::Lsp) => {
            let mgr = lsp::LspManager::new();
            println!("{}", mgr.status_report().await);
            Ok(())
        }
        Some(Sub::Instructions { json }) => {
            let cwd = std::env::current_dir()?;
            let bundle = prompt::discover_instructions(&cwd);
            if json {
                let pending = prompt::find_pending_nested_files(&cwd, &bundle.loaded_paths, 40);
                let out = serde_json::json!({
                    "cwd": cwd.display().to_string(),
                    "total_tokens": bundle.total_tokens(),
                    "active": bundle.sources.iter().map(|s| serde_json::json!({
                        "scope": s.scope,
                        "label": s.label,
                        "path": s.path.display().to_string(),
                        "chars": s.chars,
                        "tokens": s.tokens,
                        "truncated": s.truncated,
                    })).collect::<Vec<_>>(),
                    "pending_nested": pending,
                    "pending_scoped": bundle.scoped_rules.iter().map(|r| serde_json::json!({
                        "label": r.label,
                        "globs": r.globs,
                    })).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", prompt::format_instructions_report(&cwd, &bundle, &[]));
            }
            Ok(())
        }
        Some(Sub::Rules { action, args }) => {
            let cwd = std::env::current_dir()?;
            match action.as_deref().unwrap_or("list").to_ascii_lowercase().as_str() {
                "list" | "status" => println!("{}", rules::RuleSet::load(&cwd).format_summary(&cwd)),
                "add" => {
                    if args.len() < 2 {
                        bail!("Usage: lscode rules add <allow|ask|deny> <tool> [pattern]");
                    }
                    let eff = rules::parse_effect(&args[0]).ok_or_else(|| anyhow!("Effect must be allow, ask, or deny."))?;
                    let tool = &args[1];
                    let pattern = if args.len() >= 3 { args[2..].join(" ") } else { "*".to_string() };
                    let r = rules::add_user_rule(eff, tool, &pattern, None).map_err(|e| anyhow!(e))?;
                    println!("Added rule: {:?} {} ({})", r.effect, r.tool, r.pattern);
                }
                "remove" | "rm" | "delete" => {
                    let n: usize = args.first().and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("Usage: lscode rules remove <number>"))?;
                    let r = rules::remove_user_rule(n).map_err(|e| anyhow!(e))?;
                    println!("Removed rule: {:?} {} ({})", r.effect, r.tool, r.pattern);
                }
                "clear" => {
                    let n = rules::clear_user_rules().map_err(|e| anyhow!(e))?;
                    println!("Cleared {n} user permission rule{}.", if n == 1 { "" } else { "s" });
                }
                other => bail!("Unknown rules action \"{other}\". Use: list, add, remove, clear."),
            }
            Ok(())
        }
        Some(Sub::Serve { host, port, token, no_auth, print_json, cwd }) => run_serve(host, port, token, no_auth, print_json, cwd).await,
        Some(Sub::Search { query, project, role, file, days, limit, json }) => run_search(query, project, role, file, days, limit, json).await,
        Some(Sub::Skills { action }) => run_skills(action).await,
        Some(Sub::Workflows { action }) => run_workflows(action).await,
        Some(Sub::Plugins { action }) => run_plugins(action).await,
        Some(Sub::McpServe { cwd, bridge }) => {
            let raw = match cwd {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let abs = if raw.is_absolute() { raw } else { std::env::current_dir()?.join(raw) };
            let root = std::fs::canonicalize(&abs).map(tools::strip_verbatim).unwrap_or_else(|_| tools::resolve(&abs, "."));
            mcp_serve::run_with_bridge(&root, bridge).await
        }
        Some(Sub::Tool { name, json, json_file, args }) => {
            let code = sub_bridge::run_cli_tool(name.as_deref(), json.as_deref(), json_file.as_deref(), &args);
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        None => run_session_entry(cli).await,
    }
}

/// Fallback for headless CLI-only builds (`--no-default-features`, e.g. static Linux `musl`
/// server binaries): if a companion desktop-enabled `lscode-desktop` binary is installed alongside
/// this executable or on `PATH`, forward `lscode app` to it; otherwise print clear install guidance.
#[cfg(not(feature = "desktop"))]
fn launch_external_desktop_app() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let candidate = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("lscode-desktop")))
        .filter(|p| p.is_file());
    let bin = candidate
        .map(std::ffi::OsString::from)
        .unwrap_or_else(|| std::ffi::OsString::from("lscode-desktop"));
    match std::process::Command::new(&bin)
        .arg("app")
        .current_dir(&cwd)
        .status()
    {
        Ok(status) => {
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let arch = match std::env::consts::ARCH {
                "aarch64" => "arm64",
                _ => "x64",
            };
            bail!(
                "This headless CLI build of LS Code does not include the desktop window.\n\
                 To use the native Desktop UI on Linux (Ubuntu, Zorin OS, Debian, Fedora, Arch), install the desktop package:\n\
                   • Ubuntu / Zorin OS / Debian: download `lscode-linux-{arch}.deb` from https://github.com/ahk780/LSCode/releases/latest and run `sudo apt install ./lscode-linux-{arch}.deb`\n\
                   • Other Linux desktops: download `lscode-linux-{arch}-desktop` from https://github.com/ahk780/LSCode/releases/latest\n\
                 Or run `lscode` right here in your terminal — it shares the exact same engine, sessions, and settings."
            );
        }
        Err(e) => bail!("Could not launch lscode-desktop: {e}"),
    }
}

#[inline(never)]
fn run_serve(host: String, port: u16, token: Option<String>, no_auth: bool, print_json: bool, cwd: Option<std::path::PathBuf>) -> BoxFut {
    Box::pin(async move {
        let raw = match cwd {
            Some(p) => p,
            None => std::env::current_dir()?,
        };
        let abs = if raw.is_absolute() { raw } else { std::env::current_dir()?.join(raw) };
        let root = std::fs::canonicalize(&abs).map(tools::strip_verbatim).unwrap_or(abs);
        serve::run_cli(serve::ServeConfig { host, port, cwd: root, token, no_auth, print_json }).await
    })
}

#[inline(never)]
fn run_search(query: Vec<String>, project: bool, role: Option<String>, file: Option<String>, days: Option<u64>, limit: usize, as_json: bool) -> BoxFut {
    Box::pin(async move {
        let cwd = std::env::current_dir()?;
        let raw = query.join(" ");
        let mut parsed = history::parse_session_query(&raw, project.then_some(cwd.as_path()), limit, days);
        if parsed.role_filter.is_none() { parsed.role_filter = role; }
        if parsed.file_filter.is_none() { parsed.file_filter = file; }
        let root = history::sessions_dir();
        let hits = tokio::task::spawn_blocking(move || history::search_sessions_advanced(&root, &parsed))
            .await
            .unwrap_or_default();
        if as_json {
            println!("{}", serde_json::to_string_pretty(&hits)?);
            return Ok(());
        }
        if hits.is_empty() {
            println!("No past sessions matched \"{raw}\".");
            return Ok(());
        }
        println!("Found {} matching session{}:", hits.len(), if hits.len() == 1 { "" } else { "s" });
        for h in hits {
            println!("  {}  {}  ({}, {})", h.id, h.title, history::ago(h.updated), history::short_folder(&h.cwd, 36));
            for sn in h.snippets.iter().take(2) {
                println!("    › {sn}");
            }
        }
        println!("\nResume with: lscode --resume <id>");
        Ok(())
    })
}

#[inline(never)]
fn run_skills(action: Option<SkillsAction>) -> BoxFut {
    Box::pin(async move {
        let cwd = std::env::current_dir()?;
        match action.unwrap_or(SkillsAction::List) {
            SkillsAction::List => {
                let all = skills::discover_all(&cwd);
                let telemetry = skills::load_telemetry();
                let settings = Settings::load();
                for s in all {
                    let on = if skills::is_on(&s, &settings) { "on" } else { "off" };
                    let t = telemetry.get(&s.name.to_ascii_lowercase());
                    let stats = match t {
                        Some(st) if st.uses > 0 => format!(" · {}× ({}/{} ok)", st.uses, st.successes, st.successes + st.failures),
                        _ => String::new(),
                    };
                    println!("{} [{} · {}{stats}] — {}", s.name, s.origin, on, s.description);
                }
            }
            SkillsAction::Audit => {
                println!("{}", skills::audit_skills(&cwd).format_report());
            }
            SkillsAction::Proposals { all } => {
                let list:Vec<_> = skills::list_proposals(all).into_iter().filter(|p|p.applies_to(&cwd)).collect();
                if list.is_empty() {
                    println!("No {}skill proposals.", if all { "" } else { "pending " });
                    return Ok(());
                }
                for p in list {
                    println!("[{}] {:?} {:?} `{}` — {}", p.id, p.status, p.kind, p.skill_name, p.title);
                    println!("    {}\n    {} source runs · {}\n{}", p.reason,p.source_runs.len(),p.trial.as_deref().unwrap_or("No comparative trial"),p.draft_body);
                }
            }
            SkillsAction::Trial {id,results}=>{
                println!("{}",skills::trial(&cwd,&id,&results).map_err(anyhow::Error::msg)?);
            }
            SkillsAction::Approve { id } => {
                let msg = skills::approve_proposal(&cwd, &id).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
            SkillsAction::Dismiss { id } => {
                let msg = skills::dismiss_proposal(&id).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
            SkillsAction::Consolidate { keep, merge } => {
                let msg = skills::consolidate_skills(&cwd, &keep, &merge).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
            SkillsAction::Prune => {
                let n = skills::prune_orphan_stats(&cwd).map_err(|e| anyhow!(e))?;
                println!("Pruned {n} orphaned skill telemetry entr{}.", if n == 1 { "y" } else { "ies" });
            }
            SkillsAction::Snapshots { name } => {
                let snaps = skills::list_snapshots(name.as_deref());
                if snaps.is_empty() {
                    println!("No skill backup snapshots found.");
                    return Ok(());
                }
                for s in snaps.iter().take(30) {
                    println!("[{}] `{}` ({}, {} bytes, op={})", s.id, s.skill_name, s.scope, s.bytes, s.op);
                }
            }
            SkillsAction::Rollback { name, snapshot_id } => {
                let msg = skills::rollback_skill(&cwd, &name, snapshot_id.as_deref()).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
        }
        Ok(())
    })
}

#[inline(never)]
fn run_workflows(action: Option<WorkflowsAction>) -> BoxFut {
    Box::pin(async move {
        match action.unwrap_or(WorkflowsAction::List) {
            WorkflowsAction::List => {
                let list = workflows::load();
                if list.is_empty() {
                    println!("No webhook workflows configured.");
                    println!("Add one with: lscode workflows add pr-review \"Review PR #{{{{payload.number}}}}\" --source github --event pull_request.opened");
                    return Ok(());
                }
                for w in list {
                    let evs = if w.events.is_empty() { "*".to_string() } else { w.events.join(", ") };
                    println!(
                        "{} ({}) [{} · {} · {}] — /v1/webhooks/{} · events: {} · runs: {}",
                        w.slug,
                        w.id,
                        w.source.label(),
                        if w.enabled { "on" } else { "off" },
                        w.mode.label(),
                        w.slug,
                        evs,
                        w.run_count
                    );
                    if let (Some(st), Some(res)) = (&w.last_status, &w.last_result) {
                        println!("  last ({st}): {}", tools::clip(res, 110));
                    }
                }
            }
            WorkflowsAction::Add { slug, prompt, name, source, events, mode, cooldown, folder, secret, schedule, timezone, retries } => {
                let dir = match folder {
                    Some(p) => p,
                    None => std::env::current_dir()?,
                };
                let perm = PermissionMode::from_arg(&mode).ok_or_else(|| anyhow!("Mode must be ask, auto-edit, full, or plan."))?;
                let parsed_sched = match schedule.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => {
                        let words: Vec<&str> = s.split_whitespace().collect();
                        let (w, _) = schedule::parse_when(&words).map_err(|e| anyhow!(e))?;
                        Some(w)
                    }
                    None => None,
                };
                let (wf, sec) = workflows::add(workflows::NewWorkflow {
                    slug,
                    name,
                    source: workflows::WebhookSource::parse(&source),
                    events,
                    folder: dir,
                    prompt_template: prompt,
                    mode: perm,
                    cooldown_secs: cooldown,
                    notify: true,
                    secret,
                    schedule: parsed_sched,
                    timezone,
                    max_retries: retries,
                    ..Default::default()
                })
                .map_err(|e| anyhow!(e))?;
                println!("Created workflow \"{}\" ({}) -> POST /v1/webhooks/{}", wf.name, wf.id, wf.slug);
                println!("Signing secret (save now — stored securely in keychain): {sec}");
                if let Some(ref sc) = wf.schedule {
                    println!("Recurring schedule: {}", schedule::describe_when(sc));
                }
                println!("Start the server with: lscode serve");
            }
            WorkflowsAction::Enable { target } => {
                let wf = workflows::set_enabled(&target, true).map_err(|e| anyhow!(e))?;
                println!("Enabled workflow \"{}\".", wf.slug);
            }
            WorkflowsAction::Disable { target } => {
                let wf = workflows::set_enabled(&target, false).map_err(|e| anyhow!(e))?;
                println!("Disabled workflow \"{}\".", wf.slug);
            }
            WorkflowsAction::RotateSecret { target, secret } => {
                let (wf, next) = workflows::rotate_secret(&target, secret.as_deref()).map_err(|e| anyhow!(e))?;
                println!("Rotated signing secret for \"{}\": {next}", wf.slug);
            }
            WorkflowsAction::Remove { target } => {
                let wf = workflows::remove(&target).map_err(|e| anyhow!(e))?;
                println!("Removed workflow \"{}\".", wf.slug);
            }
            WorkflowsAction::Test { slug, event, payload } => {
                let parsed: serde_json::Value = serde_json::from_str(&payload).map_err(|e| anyhow!("Invalid JSON payload: {e}"))?;
                let out = workflows::trigger_manual(&slug, &event, &parsed, true, None);
                println!("Status: {} ({})", if out.accepted { "MATCHED" } else { "SKIPPED" }, out.message);
                if !out.prompt_preview.is_empty() {
                    println!("Rendered prompt preview:\n{}", out.prompt_preview);
                }
            }
        }
        Ok(())
    })
}

#[inline(never)]
fn run_plugins(action: Option<PluginsAction>) -> BoxFut {
    Box::pin(async move {
        let cwd = std::env::current_dir()?;
        match action.unwrap_or(PluginsAction::List) {
            PluginsAction::List => {
                let all = plugins::discover_all(&cwd);
                if all.is_empty() {
                    println!(
                        "No plugins installed.\nCreate one with: lscode plugins create my-plugin\nPersonal folder: {}\nProject folder:  {}",
                        plugins::personal_plugins_dir().display(),
                        plugins::project_plugins_dir(&cwd).display()
                    );
                    return Ok(());
                }
                for p in all {
                    let status = if p.active {
                        "active"
                    } else if p.changed {
                        "changed since you trusted it (look at it, then run `lscode plugins trust <id>`)"
                    } else if !p.trusted {
                        "untrusted (run `lscode plugins trust <id>`)"
                    } else {
                        "disabled"
                    };
                    println!(
                        "{} v{} [{} · {}] — {} hooks, {} tools, {} commands",
                        p.manifest.id,
                        p.manifest.version,
                        p.origin,
                        status,
                        p.manifest.hooks.len(),
                        p.manifest.tools.len(),
                        p.manifest.commands.len()
                    );
                    if !p.manifest.description.is_empty() {
                        println!("  {}", p.manifest.description);
                    }
                }
            }
            PluginsAction::Inspect { id } => {
                let all = plugins::discover_all(&cwd);
                let Some(p) = all.iter().find(|x| x.manifest.id.eq_ignore_ascii_case(id.trim())) else {
                    bail!("No plugin named \"{id}\" was found.");
                };
                println!("{} ({}) v{}", p.manifest.name, p.manifest.id, p.manifest.version);
                println!("Origin: {} · Enabled: {} · Trusted: {} · Active: {}", p.origin, p.enabled, p.trusted, p.active);
                println!("Folder: {}", p.dir.display());
                if !p.manifest.description.is_empty() {
                    println!("About:  {}", p.manifest.description);
                }
                if !p.manifest.hooks.is_empty() {
                    println!("\nHooks:");
                    for h in &p.manifest.hooks {
                        let scope = if h.tools.is_empty() { "all".to_string() } else { h.tools.join(", ") };
                        println!("  - {} (tools: {}) -> {} {}", h.event, scope, h.command, h.args.join(" "));
                    }
                }
                if !p.manifest.tools.is_empty() {
                    println!("\nTools:");
                    for t in &p.manifest.tools {
                        println!("  - plugin__{}__{} [{}]: {}", p.manifest.id, t.name, if t.read_only { "read-only" } else { "mutating" }, t.description);
                    }
                }
                if !p.manifest.commands.is_empty() {
                    println!("\nSlash commands:");
                    for c in &p.manifest.commands {
                        println!("  - /{} — {}", c.name, c.description);
                    }
                }
            }
            PluginsAction::Create { id, project, description } => {
                let scope = if project { "project" } else { "personal" };
                let path = plugins::create_scaffold(&cwd, scope, &id, &description).map_err(|e| anyhow!(e))?;
                println!("Created plugin manifest at {}", path.display());
                if project {
                    println!("Project plugins are untrusted by default. Run `lscode plugins trust {id}` to activate it.");
                }
            }
            PluginsAction::Enable { id } => {
                plugins::set_enabled(&id, true).map_err(|e| anyhow!(e))?;
                println!("Enabled plugin \"{id}\".");
            }
            PluginsAction::Disable { id } => {
                plugins::set_enabled(&id, false).map_err(|e| anyhow!(e))?;
                println!("Disabled plugin \"{id}\".");
            }
            PluginsAction::Trust { id } => {
                let msg = plugins::trust_project_plugin(&cwd, &id, true).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
            PluginsAction::Untrust { id } => {
                let msg = plugins::trust_project_plugin(&cwd, &id, false).map_err(|e| anyhow!(e))?;
                println!("{msg}");
            }
            PluginsAction::Test { id } => {
                let report = plugins::test_plugin(&cwd, &id).map_err(|e| anyhow!(e))?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PluginsAction::Install { folder, project } => {
                let scope = if project { "project" } else { "personal" };
                let loaded = plugins::install_from_folder(&cwd, &folder, scope).map_err(|e| anyhow!(e))?;
                println!("Installed plugin \"{}\" ({}) to {}.", loaded.manifest.id, loaded.origin, loaded.dir.display());
                if !loaded.trusted {
                    println!("Project plugins require trust before running: lscode plugins trust {}", loaded.manifest.id);
                }
            }
            PluginsAction::Remove { id } => {
                let removed = plugins::remove_plugin(&cwd, &id).map_err(|e| anyhow!(e))?;
                println!("Removed plugin \"{removed}\".");
            }
        }
        Ok(())
    })
}

#[inline(never)]
fn run_providers(action: Option<ProviderAction>) -> BoxFut {
    Box::pin(async move {
            let list = || {
                let saved = providers::load().providers;
                if saved.is_empty() {
                    println!("No providers connected. Add one with: lscode providers add <openai|anthropic|google|xai|deepseek|mistral|groq|openrouter|other>");
                }
                let view = providers::view();
                for p in view["providers"].as_array().into_iter().flatten() {
                    let models: Vec<&str> = p["models"].as_array().into_iter().flatten().filter(|m| m["shown"].as_bool() == Some(true)).filter_map(|m| m["id"].as_str()).collect();
                    println!("{} ({}): {} of {} models{}", p["name"].as_str().unwrap_or(""), p["id"].as_str().unwrap_or(""), models.len(), p["models"].as_array().map(Vec::len).unwrap_or(0), if p["pick"].as_bool() == Some(true) { ", added by ID" } else { "" });
                    for m in models {
                        println!("  {}:{m}", p["id"].as_str().unwrap_or(""));
                    }
                }
            };
            let Some(action) = action else {
                list();
                return Ok(());
            };
            if matches!(action, ProviderAction::List) {
                list();
                return Ok(());
            }
            // Optional LessStrict switch check when signed in; local/guest users can always manage BYOK keys.
            if auth::load_token().is_some() {
                if let Ok((_, remote)) = connect_config().await {
                    if !remote.features.own_models {
                        bail!("Your own AI providers are switched off at LessStrict.");
                    }
                }
            }
            let said = match action {
                ProviderAction::Add { which, name, address, context } => {
                    let other = matches!(which.as_str(), "other" | "custom");
                    let saved = providers::load();
                    // The id of a custom provider added before: its key, address or name is changed.
                    let editing = if other || providers::preset(&which).is_some() { None } else { saved.providers.iter().find(|p| p.id == which && p.preset == providers::CUSTOM).cloned() };
                    if !other && providers::preset(&which).is_none() && editing.is_none() {
                        bail!("Unknown provider \"{which}\". Use one of: {}, \"other\" for a custom OpenAI-compatible server, or the id of a custom provider you added to change it.", providers::PRESETS.iter().map(|p| p.id).collect::<Vec<_>>().join(", "));
                    }
                    if other && (name.is_none() || address.is_none()) {
                        bail!("A custom provider needs a name and a base URL: lscode providers add other --name Ollama --address http://localhost:11434/v1");
                    }
                    // Said before the key is asked for: a new provider never takes the place of a saved one.
                    if other {
                        if let Some(t) = providers::name_taken(&saved, name.as_deref().unwrap_or(""), None) {
                            bail!("You already have a provider called \"{}\" ({}). To change its key or address: lscode providers add {}. To keep both, give this one another name.", t.name, t.id, t.id);
                        }
                    }
                    let key = match std::env::var("LSCODE_PROVIDER_KEY") {
                        Ok(k) if !k.trim().is_empty() => k,
                        _ => read_secret(if editing.is_some() { "API key (hidden; press enter to keep the saved one): " } else if other { "API key (hidden; press enter for none): " } else { "API key (hidden): " })?,
                    };
                    println!("Connecting...");
                    let adding = match &editing {
                        Some(e) => providers::Adding { preset: providers::CUSTOM.to_string(), name: name.unwrap_or_else(|| e.name.clone()), base: address.unwrap_or_else(|| e.base.clone()), key, context: context.or(e.context), signed_in: false, replace_id: Some(e.id.clone()) },
                        None => providers::Adding { preset: if other { providers::CUSTOM.to_string() } else { which }, name: name.unwrap_or_default(), base: address.unwrap_or_default(), key, context, signed_in: false, replace_id: None },
                    };
                    providers::add(adding).await.map(|p| {
                        let next = if p.chosen.is_some() { format!("Add one with: lscode providers model {} <id>", p.id) } else { "Pick one with /model in LS Code.".to_string() };
                        format!("{} {next}", providers::added_note(&p))
                    })
                }
                ProviderAction::Login => {
                    println!("Opening your browser to sign in to OpenRouter. Finish there; this waits up to five minutes.");
                    match providers::openrouter_sign_in(|page| {
                        println!("If no page opened, open this address yourself:\n{page}");
                        let _ = open::that(page);
                    })
                    .await
                    {
                        Ok(key) => providers::add(providers::Adding { preset: "openrouter".to_string(), key, signed_in: true, ..Default::default() }).await.map(|p| format!("{} Add one with: lscode providers model openrouter <id>", providers::added_note(&p))),
                        Err(e) => Err(e),
                    }
                }
                ProviderAction::Model { provider, id } => providers::add_model(&provider, &id).map(|m| format!("Added {provider}:{m}.")),
                ProviderAction::Hide { provider, id } => providers::remove_model(&provider, &id).map(|()| format!("Removed {id} from your lists.")),
                ProviderAction::Refresh { provider } => providers::refresh(&provider).await.map(|n| format!("Models refreshed: {n} available from {provider}.")),
                ProviderAction::Remove { provider } => match providers::remove(&provider) {
                    Ok(true) => Ok(format!("Removed {provider}. Its key was deleted from your keychain.")),
                    Ok(false) => Err(format!("There is no provider called {provider}.")),
                    Err(e) => Err(e),
                },
                ProviderAction::List => Ok(String::new()),
            };
            match said {
                Ok(text) => println!("{text}\nOpen sessions pick this up after /refresh."),
                Err(e) => bail!("{e}"),
            }
            Ok(())
    })
}

#[inline(never)]
fn run_local(action: Option<LocalAction>) -> BoxFut {
    Box::pin(async move {
            if matches!(action, Some(LocalAction::Hardware)) {
                let hw = local::detect_hardware();
                println!("{}", hw.summary);
                return Ok(());
            }
            if auth::load_token().is_some() {
                if let Ok((_, remote)) = connect_config().await {
                    if !remote.local_models_allowed() {
                        bail!("{}", remote.local_models_reason());
                    }
                }
            }
            match action.unwrap_or(LocalAction::List) {
                LocalAction::Hardware => {}
                LocalAction::List => {
                    let hw = local::detect_hardware();
                    let cfg = local::load_config();
                    println!("Device: {}", hw.summary);
                    println!(
                        "GPU unload: auto-unload {}  ·  unload on model switch: {}",
                        local::idle_unload_label(cfg.idle_unload_mins),
                        if cfg.unload_on_switch { "ON" } else { "off" }
                    );
                    if cfg.catalog.is_empty() {
                        println!("No local models scanned yet. Run: lscode local scan");
                    } else {
                        for m in &cfg.catalog {
                            let on = cfg.enabled.iter().any(|e| e == &m.id);
                            let fit = local::fit_for_device(m.size_bytes, &hw);
                            println!("  [{}] {}  ({} · {} · {})  id={}", if on { "ON " } else { "off" }, m.name, m.source, local::format_bytes(m.size_bytes), fit.label, m.id);
                        }
                    }
                }
                LocalAction::Scan => {
                    println!("Scanning LM Studio, Ollama, and GGUF folders...");
                    let res = local::scan_device().await;
                    println!("Device: {}", res.hardware.summary);
                    for rt in &res.runtimes {
                        println!("  Runtime {}: {} ({})", rt.name, if rt.running { "running" } else if rt.installed { "installed" } else { "not found" }, rt.note);
                    }
                    println!("Found {} local model{}:", res.models.len(), if res.models.len() == 1 { "" } else { "s" });
                    for m in &res.models {
                        let fit = local::fit_for_device(m.size_bytes, &res.hardware);
                        println!("  {}  [{} · {} · {}]  id={}", m.name, m.source, local::format_bytes(m.size_bytes), fit.label, m.id);
                    }
                }
                LocalAction::Search { query } => {
                    let hw = local::detect_hardware();
                    println!("Searching Hugging Face GGUF models for \"{query}\" ({})...", hw.summary);
                    let results = local::search_huggingface(&query, &hw).await.map_err(|e| anyhow!("{e}"))?;
                    if results.is_empty() {
                        println!("No matching GGUF models found.");
                    } else {
                        for r in results {
                            println!("{} ({} downloads)", r.repo, r.downloads);
                            for f in r.files {
                                println!("  - {}  [{} · {} · {}]", f.file, f.quant, f.size_label, f.fit.label);
                            }
                        }
                    }
                }
                LocalAction::Enable { id } => {
                    let msg = local::set_enabled(&id, true).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                LocalAction::Disable { id } => {
                    let msg = local::set_enabled(&id, false).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                LocalAction::Unload { id } => {
                    let msg = match id {
                        Some(mid) => local::unload_model(&mid).await.map_err(|e| anyhow!("{e}"))?,
                        None => local::unload_all().await.map_err(|e| anyhow!("{e}"))?,
                    };
                    println!("{msg}");
                }
                LocalAction::Idle { value } => match value {
                    None => println!("Local GPU auto-unload: {}", local::idle_unload_label(local::idle_unload_mins())),
                    Some(v) => {
                        let mins = match v.trim().to_ascii_lowercase().as_str() {
                            "never" | "off" | "none" | "-1" => -1,
                            "turn" | "each" | "after-turn" | "0" => 0,
                            n => n.parse::<i32>().map_err(|_| anyhow!("Use `never`, `turn`, or a number of minutes (1–1440)."))?,
                        };
                        let msg = local::set_idle_unload_mins(mins).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                },
                LocalAction::UnloadOnSwitch { value } => match value {
                    None => println!("Unload local model on switch: {}", if local::unload_on_switch_enabled() { "ON" } else { "off" }),
                    Some(v) => {
                        let on = match v.trim().to_ascii_lowercase().as_str() {
                            "on" | "true" | "yes" | "1" => true,
                            "off" | "false" | "no" | "0" => false,
                            other => bail!("Unknown value \"{other}\". Use `on` or `off`."),
                        };
                        let msg = local::set_unload_on_switch(on).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                },
                LocalAction::Context { id, tokens } => {
                    let msg = local::set_context(&id, tokens).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                LocalAction::AddFolder { path } => {
                    let msg = local::add_folder(&path).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
                LocalAction::RemoveFolder { path } => {
                    let msg = local::remove_folder(&path).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
            }
            Ok(())
    })
}

#[inline(never)]
fn run_subscriptions(action: Option<SubAction>) -> BoxFut {
    Box::pin(async move {
            match action.unwrap_or(SubAction::Status) {
                SubAction::Status => {
                    let list = subscriptions::detect_all().await;
                    let cfg = subscriptions::load_config();
                    println!("AI Subscriptions (auto-connect: {}):", if cfg.auto_connect { "ON" } else { "off" });
                    for s in &list {
                        let tag = match s.status.as_str() {
                            "connected" => "CONNECTED",
                            "needs_login" => "SIGN IN  ",
                            "desktop_only" => "APP ONLY ",
                            "disabled" => "OFF      ",
                            _ => "NOT FOUND",
                        };
                        let ver = if s.version.is_empty() { String::new() } else { format!(" v{}", s.version) };
                        let mut caps = Vec::new();
                        if s.supports_video { caps.push("video"); }
                        if s.supports_audio { caps.push("audio"); }
                        if s.supports_efforts { caps.push("efforts"); }
                        let cap_str = if caps.is_empty() { String::new() } else { format!(" [{}]", caps.join(", ")) };
                        println!("  [{tag}] {:<24} ({}{}){} — {}", s.name, s.cli_name, ver, cap_str, s.note);
                        if s.enabled {
                            let ids: Vec<&str> = s.models.iter().take(6).map(|m| m.id.as_str()).collect();
                            let more = if s.models.len() > 6 { format!(" (+{} more)", s.models.len() - 6) } else { String::new() };
                            println!("              Models: {}{}", ids.join(", "), more);
                        } else if !s.installed {
                            println!("              Setup:   {}", s.install_cmd);
                        } else if !s.signed_in {
                            println!("              Sign in: lscode subscriptions login {}", s.id);
                        }
                    }
                }
                SubAction::Login { id } => {
                    let msg = subscriptions::launch_login(&id).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
                SubAction::Enable { id } => {
                    let _ = subscriptions::detect_all().await;
                    let msg = subscriptions::set_enabled(&id, true).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::Disable { id } => {
                    let _ = subscriptions::detect_all().await;
                    let msg = subscriptions::set_enabled(&id, false).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::AutoConnect { mode } => match mode {
                    None => {
                        let on = subscriptions::load_config().auto_connect;
                        println!("Subscription auto-connect: {}", if on { "ON" } else { "off" });
                    }
                    Some(m) => {
                        let on = match m.trim().to_ascii_lowercase().as_str() {
                            "on" | "true" | "yes" | "1" => true,
                            "off" | "false" | "no" | "0" => false,
                            other => bail!("Unknown value \"{other}\". Use `on` or `off`."),
                        };
                        let msg = subscriptions::set_auto_connect(on).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                },
                SubAction::Test { id } => {
                    println!("Testing {id} subscription...");
                    let res = subscriptions::test_connection(&id).await;
                    if res.ok {
                        println!("OK — {} ({}) replied \"{}\" in {}ms.", res.name, res.model, res.reply, res.ttft_ms);
                    } else {
                        bail!("{}", res.error.unwrap_or_else(|| "Connection test failed.".to_string()));
                    }
                }
                SubAction::Path { id, path } => {
                    let msg = subscriptions::set_custom_path(&id, &path).map_err(|e| anyhow!("{e}"))?;
                    let _ = subscriptions::refresh(true).await;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::AddModel { id, model } => {
                    let msg = subscriptions::add_custom_model(&id, &model).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::RemoveModel { id, model } => {
                    let msg = subscriptions::remove_custom_model(&id, &model).map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::ZaiConnect { region } => {
                    let key = match std::env::var("ZAI_API_KEY") {
                        Ok(k) if !k.trim().is_empty() => k,
                        _ => read_secret("Z.AI GLM Coding Plan API key (hidden): ")?,
                    };
                    println!("Connecting Z.AI ({region})...");
                    let msg = subscriptions::connect_zai(&key, &region).await.map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}\nOpen sessions pick this up after /refresh.");
                }
                SubAction::ZaiDisconnect => {
                    let msg = subscriptions::disconnect_zai().map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
            }
            Ok(())
    })
}

#[inline(never)]
fn run_channels(action: Option<ChannelAction>) -> BoxFut {
    Box::pin(async move {
            match action.unwrap_or(ChannelAction::Status) {
                ChannelAction::Status => {
                    println!("{}", channels::describe());
                }
                ChannelAction::Doctor => {
                    println!("{}", channels::doctor());
                }
                ChannelAction::Whatsapp { op, phone } => {
                    if op.eq_ignore_ascii_case("unlink") || op.eq_ignore_ascii_case("off") || op.eq_ignore_ascii_case("disconnect") {
                        if daemon::channel_rpc("wa_disconnect", serde_json::json!({}), false).await.is_err() {
                            channels::whatsapp::wipe_and_disable().map_err(|e| anyhow!("{e}"))?;
                        }
                        println!("WhatsApp unlinked and local auth removed.");
                    } else {
                        let cwd = std::env::current_dir().unwrap_or_else(|_| settings::home_dir());
                        let started_at = history::now();
                        println!("Starting WhatsApp link in LS Code background service...");
                        daemon::channel_rpc("wa_start_link", serde_json::json!({ "folder": cwd.display().to_string(), "fresh": false }), true)
                            .await
                            .map_err(|e| anyhow!("{e}"))?;
                        if let Some(num) = phone {
                            daemon::channel_rpc("wa_request_pair_code", serde_json::json!({ "phone": num, "folder": cwd.display().to_string() }), true)
                                .await
                                .map_err(|e| anyhow!("{e}"))?;
                        }
                        let mut last_qr = String::new();
                        let mut last_code = String::new();
                        let mut last_state = String::new();
                        let mut linked = false;
                        for _ in 0..120 {
                            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            let rt = channels::load_runtime_map().remove("whatsapp").unwrap_or_default();
                            if rt.updated_at < started_at {
                                continue;
                            }
                            if rt.state != last_state && !rt.detail.is_empty() {
                                println!("[{}] {}", rt.state, rt.detail);
                                last_state = rt.state.clone();
                            }
                            if let Some(code) = &rt.pair_code {
                                if *code != last_code {
                                    println!("\nWhatsApp Pairing Code:  {code}\nOn your phone: WhatsApp → Linked Devices → Link with phone number instead.\n");
                                    last_code = code.clone();
                                }
                            } else if let Some(raw) = &rt.qr_raw {
                                if *raw != last_qr {
                                    if let Ok(mat) = qr::encode(raw) {
                                        println!("\nScan in WhatsApp → Linked Devices → Link a Device:\n{}", mat.to_unicode());
                                    }
                                    last_qr = raw.clone();
                                }
                            }
                            if rt.state == "connected" {
                                println!("WhatsApp connected! Manage allowed contacts & outbound firewall in LS Code → Channels.");
                                linked = true;
                                break;
                            }
                            if rt.state == "error" {
                                bail!("{}", rt.detail);
                            }
                        }
                        if !linked {
                            println!("Timed out waiting for WhatsApp link after 2 minutes. Run `lscode channels whatsapp pair` again or open LS Code Desktop → Channels.");
                        }
                    }
                }
                ChannelAction::Connect { platform, args } => {
                    let cwd = std::env::current_dir().unwrap_or_else(|_| settings::home_dir());
                    let plat = platform.trim().to_ascii_lowercase();
                    match plat.as_str() {
                        "telegram" => {
                            let token = match args.first() {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Telegram bot token from @BotFather (hidden): ")?,
                            };
                            let (bot, code) = channels::telegram_connect(&token, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Telegram bot @{bot}.\nOpen https://t.me/{bot} and send:\n  /pair {code}");
                        }
                        "discord" => {
                            let token = match args.first() {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Discord Bot Token (hidden): ")?,
                            };
                            let (name, _) = channels::discord::connect(&token, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Discord bot {name}. Manage allowed users & firewall with `lscode channels allow` or `lscode channels policy discord`.");
                        }
                        "slack" => {
                            let bot_token = match args.first() {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Slack Bot Token (xoxb-..., hidden): ")?,
                            };
                            let app_token = match args.get(1) {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Slack App-Level Token (xapp-..., hidden): ")?,
                            };
                            let (bot, team) = channels::slack::connect(&bot_token, &app_token, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Slack bot {bot} in {team} via Socket Mode.");
                        }
                        "matrix" => {
                            let hs = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect matrix <homeserver-url> [access-token]"))?;
                            let token = match args.get(1) {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Matrix access token (hidden): ")?,
                            };
                            let uid = channels::matrix::connect(&hs, &token, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Matrix as {uid}.");
                        }
                        "mattermost" => {
                            let url = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect mattermost <server-url> [token]"))?;
                            let token = match args.get(1) {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("Mattermost personal/bot access token (hidden): ")?,
                            };
                            let user = channels::mattermost::connect(&url, &token, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Mattermost as @{user}.");
                        }
                        "signal" => {
                            let url = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect signal <signal-cli-rest-api-url> <+phone>"))?;
                            let phone = args.get(1).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect signal <signal-cli-rest-api-url> <+phone>"))?;
                            let p = channels::signal::connect(&url, &phone, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Signal ({p}).");
                        }
                        "teams" => {
                            let bot_name = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "LSCode".to_string());
                            let hmac = args.get(1).map(|s| s.trim().to_string()).unwrap_or_default();
                            let url = args.get(2).map(|s| s.trim().to_string()).unwrap_or_default();
                            let hmac = if hmac.is_empty() && url.is_empty() { read_secret("Teams Outgoing Webhook HMAC secret (optional, Enter to skip): ")? } else { hmac };
                            let name = channels::teams::connect(&bot_name, &hmac, &url, &cwd).map_err(|e| anyhow!("{e}"))?;
                            println!("Connected Microsoft Teams (@{name}). Point Teams Outgoing Webhook to POST /v1/channels/teams/events on `lscode serve`.");
                        }
                        "gchat" | "google-chat" => {
                            let space = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Google Chat".to_string());
                            let tok = args.get(1).map(|s| s.trim().to_string()).unwrap_or_default();
                            let url = args.get(2).map(|s| s.trim().to_string()).unwrap_or_default();
                            let tok = if tok.is_empty() && url.is_empty() { read_secret("Google Chat verification token (optional, Enter to skip): ")? } else { tok };
                            let name = channels::gchat::connect(&space, &tok, &url, &cwd).map_err(|e| anyhow!("{e}"))?;
                            println!("Connected Google Chat ({name}). Point Google Chat App Webhook to POST /v1/channels/gchat/events on `lscode serve`.");
                        }
                        "irc" => {
                            let server = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect irc <server> <nick> [#chan1,#chan2] [port]"))?;
                            let nick = args.get(1).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect irc <server> <nick> [#chan1,#chan2] [port]"))?;
                            let chans: Vec<String> = args.get(2).map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default();
                            let port: u16 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(6697);
                            let use_tls = port != 6667;
                            let who = channels::irc::connect(&server, port, use_tls, &nick, chans, "", &cwd).map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected IRC ({who}, {}).", if use_tls { "TLS" } else { "plain TCP" });
                        }
                        "zulip" => {
                            let site = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect zulip <https://org.zulipchat.com> <bot-email> [api-key]"))?;
                            let email = args.get(1).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect zulip <https://org.zulipchat.com> <bot-email> [api-key]"))?;
                            let key = match args.get(2) {
                                Some(k) if !k.trim().is_empty() => k.trim().to_string(),
                                _ => read_secret("Zulip bot API key (hidden): ")?,
                            };
                            let name = channels::zulip::connect(&site, &email, &key, &cwd).await.map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), true).await;
                            println!("Connected Zulip as {name} ({email}).");
                        }
                        "whatsapp-cloud" | "whatsapp_cloud" | "wacloud" => {
                            let phone_id = args.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                .ok_or_else(|| anyhow!("Usage: lscode channels connect whatsapp-cloud <phone-number-id> [permanent-token]"))?;
                            let token = match args.get(1) {
                                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                                _ => read_secret("WhatsApp Business Cloud API permanent token (hidden): ")?,
                            };
                            channels::whatsapp::save_cloud_api(&phone_id, &token, &cwd).map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("Saved WhatsApp Business Cloud API (Phone ID {phone_id}).");
                        }
                        "whatsapp" => bail!("Use `lscode channels whatsapp pair [--phone +15551234567]` to link WhatsApp QR, or `lscode channels connect whatsapp-cloud <phone-id>` for Cloud API."),
                        other => bail!("Unknown platform \"{other}\". Use: telegram, discord, slack, matrix, mattermost, signal, teams, gchat, irc, zulip, or whatsapp-cloud."),
                    }
                }
                ChannelAction::Disconnect { platform } => {
                    let plat = platform.trim().to_ascii_lowercase();
                    match plat.as_str() {
                        "whatsapp" => {
                            if daemon::channel_rpc("wa_disconnect", serde_json::json!({}), false).await.is_err() {
                                channels::whatsapp::wipe_and_disable().map_err(|e| anyhow!("{e}"))?;
                            }
                            println!("WhatsApp unlinked and local auth removed.");
                        }
                        "telegram" => {
                            let removed = channels::telegram_off().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Telegram disconnected and bot token removed." } else { "Telegram was not connected." });
                        }
                        "discord" => {
                            let removed = channels::discord::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Discord disconnected and bot token removed." } else { "Discord was not connected." });
                        }
                        "slack" => {
                            let removed = channels::slack::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Slack disconnected and tokens removed." } else { "Slack was not connected." });
                        }
                        "matrix" => {
                            let removed = channels::matrix::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Matrix disconnected and token removed." } else { "Matrix was not connected." });
                        }
                        "mattermost" => {
                            let removed = channels::mattermost::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Mattermost disconnected and token removed." } else { "Mattermost was not connected." });
                        }
                        "signal" => {
                            let removed = channels::signal::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Signal disconnected." } else { "Signal was not connected." });
                        }
                        "teams" => {
                            let removed = channels::teams::disconnect().map_err(|e| anyhow!("{e}"))?;
                            println!("{}", if removed { "Microsoft Teams disconnected." } else { "Microsoft Teams was not connected." });
                        }
                        "gchat" | "google-chat" => {
                            let removed = channels::gchat::disconnect().map_err(|e| anyhow!("{e}"))?;
                            println!("{}", if removed { "Google Chat disconnected." } else { "Google Chat was not connected." });
                        }
                        "irc" => {
                            let removed = channels::irc::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "IRC disconnected." } else { "IRC was not connected." });
                        }
                        "zulip" => {
                            let removed = channels::zulip::disconnect().map_err(|e| anyhow!("{e}"))?;
                            let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                            println!("{}", if removed { "Zulip disconnected and API key removed." } else { "Zulip was not connected." });
                        }
                        other => bail!("Unknown platform \"{other}\". Use: whatsapp, telegram, discord, slack, matrix, mattermost, signal, teams, gchat, irc, or zulip."),
                    }
                }
                ChannelAction::Pairs { op, id, outbound } => match op.to_ascii_lowercase().as_str() {
                    "list" | "ls" => {
                        let list = channels::pending_pairs();
                        if list.is_empty() {
                            println!("No pending pairing requests.");
                        } else {
                            println!("Pending pairing requests ({}):", list.len());
                            for p in list {
                                println!("  [{}] code={}  id={}  {} ({})  \"{}\"", p.channel, p.code, p.id, p.sender_name, p.sender_id, p.preview);
                            }
                            println!("\nApprove: lscode channels pairs approve <code> [--outbound]\nDeny:    lscode channels pairs deny <code>");
                        }
                    }
                    "approve" | "ok" => {
                        let target = id.ok_or_else(|| anyhow!("Pass a pairing code or ID: lscode channels pairs approve <code> [--outbound]"))?;
                        match daemon::channel_rpc("pair_approve", serde_json::json!({ "id": target, "also_outbound": outbound }), false).await {
                            Ok(v) => println!(
                                "Approved {} ({}) on {}{}.",
                                v["sender_name"].as_str().unwrap_or(""),
                                v["sender_id"].as_str().unwrap_or(""),
                                v["channel"].as_str().unwrap_or(""),
                                if outbound { " (inbound + outbound)" } else { " (inbound)" }
                            ),
                            Err(_) => {
                                let pair = channels::approve_pair(&target, outbound).map_err(|e| anyhow!("{e}"))?;
                                println!("Approved {} ({}) on {}{}.", pair.sender_name, pair.sender_id, pair.channel, if outbound { " (inbound + outbound)" } else { " (inbound)" });
                            }
                        }
                    }
                    "deny" | "reject" | "rm" => {
                        let target = id.ok_or_else(|| anyhow!("Pass a pairing code or ID: lscode channels pairs deny <code>"))?;
                        let removed = if daemon::channel_rpc("pair_deny", serde_json::json!({ "id": target }), false).await.is_ok() {
                            true
                        } else {
                            channels::deny_pair(&target).map_err(|e| anyhow!("{e}"))?
                        };
                        println!("{}", if removed { "Pairing request denied and removed." } else { "Pairing request not found." });
                    }
                    other => bail!("Unknown pairs action \"{other}\". Use: list, approve <code|id> [--outbound], or deny <code|id>."),
                },
                ChannelAction::Allow { channel, list, id, label, note, mode } => {
                    let ch = channel.trim().to_ascii_lowercase();
                    let list_norm = match list.trim().to_ascii_lowercase().as_str() {
                        "group" | "groups" => "groups",
                        "inbound" | "senders" | "in" => "inbound",
                        "outbound" | "out" => "outbound",
                        other => bail!("Unknown list \"{other}\". Use `inbound`, `outbound`, or `groups`."),
                    };
                    channels::add_contact(&ch, list_norm, &id, &label, &note, &mode).map_err(|e| anyhow!("{e}"))?;
                    println!("Saved {id} in {ch} {list_norm} list.");
                }
                ChannelAction::Disallow { channel, list, id } => {
                    let ch = channel.trim().to_ascii_lowercase();
                    let list_norm = match list.trim().to_ascii_lowercase().as_str() {
                        "group" | "groups" => "groups",
                        "inbound" | "senders" | "in" => "inbound",
                        "outbound" | "out" => "outbound",
                        other => bail!("Unknown list \"{other}\". Use `inbound`, `outbound`, or `groups`."),
                    };
                    let removed = channels::remove_contact(&ch, list_norm, &id).map_err(|e| anyhow!("{e}"))?;
                    println!("{}", if removed { format!("Removed {id} from {ch} {list_norm} list.") } else { format!("{id} was not in {ch} {list_norm} list.") });
                }
                ChannelAction::Policy { channel, dm, groups, outbound, limit, quiet_start, quiet_end, mode, prefix, folder } => {
                    let ch = channel.trim().to_ascii_lowercase();
                    let mut patch = serde_json::Map::new();
                    if let Some(v) = dm { patch.insert("dm_policy".into(), serde_json::json!(v)); }
                    if let Some(v) = groups { patch.insert("group_policy".into(), serde_json::json!(v)); }
                    if let Some(v) = outbound { patch.insert("outbound_policy".into(), serde_json::json!(v)); }
                    if let Some(v) = limit { patch.insert("daily_outbound_limit".into(), serde_json::json!(v)); }
                    if let Some(v) = quiet_start { patch.insert("quiet_start".into(), serde_json::json!(v)); }
                    if let Some(v) = quiet_end { patch.insert("quiet_end".into(), serde_json::json!(v)); }
                    if let Some(v) = mode { patch.insert("permission_mode".into(), serde_json::json!(v)); }
                    if let Some(v) = prefix { patch.insert("trigger_prefix".into(), serde_json::json!(v)); }
                    if let Some(v) = folder { patch.insert("folder".into(), serde_json::json!(v)); }
                    if !patch.is_empty() {
                        channels::save_policy(&ch, &serde_json::Value::Object(patch)).map_err(|e| anyhow!("{e}"))?;
                        let _ = daemon::channel_rpc("reload", serde_json::json!({}), false).await;
                        println!("Updated policy for {ch}.");
                    }
                    let mut cfg = channels::Config::load();
                    let Some(pol) = cfg.policy_mut(&ch) else {
                        bail!("Channel \"{ch}\" is not connected yet.");
                    };
                    println!("Policy for {ch}:");
                    println!("  DM policy:       {:?}", pol.dm_policy);
                    println!("  Group policy:    {:?}", pol.group_policy);
                    println!("  Outbound policy: {:?}  (daily limit: {})", pol.outbound_policy, if pol.daily_outbound_limit == 0 { "unlimited".to_string() } else { pol.daily_outbound_limit.to_string() });
                    println!("  Permission mode: {}", pol.permission_mode);
                    println!("  Trigger prefix:  {}", if pol.trigger_prefix.is_empty() { "(none)" } else { &pol.trigger_prefix });
                    println!("  Quiet hours:     {}", if pol.quiet_start.is_empty() || pol.quiet_end.is_empty() { "(off)".to_string() } else { format!("{}–{}", pol.quiet_start, pol.quiet_end) });
                    println!("  Project folder:  {}", if pol.folder.is_empty() { "(default)" } else { &pol.folder });
                    println!("  Inbound allowed: {}  ·  Groups: {}  ·  Outbound contacts: {}", pol.allowed_senders.len(), pol.allowed_groups.len(), pol.outbound_contacts.len());
                }
                ChannelAction::Webhooks { op, name, value, ai, kind, note } => match op.to_ascii_lowercase().as_str() {
                    "list" | "ls" => {
                        let cfg = channels::Config::load();
                        if cfg.notify.is_empty() {
                            println!("No webhooks configured. Add one with: lscode channels webhooks add <name> <url> [--ai]");
                        } else {
                            for n in &cfg.notify {
                                println!(
                                    "  - {:<18} ({})  ai_send={}{}",
                                    n.name,
                                    channels::webhooks::kind_label(n.kind),
                                    if n.allow_ai_send { "ON" } else { "off" },
                                    if n.note.is_empty() { String::new() } else { format!("  ·  {}", n.note) }
                                );
                            }
                        }
                    }
                    "add" => {
                        let n = name.ok_or_else(|| anyhow!("Usage: lscode channels webhooks add <name> <url> [--ai]"))?;
                        let u = value.ok_or_else(|| anyhow!("Usage: lscode channels webhooks add <name> <url> [--ai]"))?;
                        let k = channels::webhooks::notify_add_ex(&n, &u, kind.as_deref(), None, ai, &note).map_err(|e| anyhow!("{e}"))?;
                        println!("Saved webhook \"{n}\" ({}){}.", channels::webhooks::kind_label(k), if ai { " · AI send enabled (asks first)" } else { "" });
                    }
                    "remove" | "rm" => {
                        let n = name.ok_or_else(|| anyhow!("Usage: lscode channels webhooks remove <name>"))?;
                        let ok = channels::notify_remove(&n).map_err(|e| anyhow!("{e}"))?;
                        println!("{}", if ok { format!("Removed webhook \"{n}\".") } else { format!("There is no webhook called \"{n}\".") });
                    }
                    "ai" => {
                        let n = name.ok_or_else(|| anyhow!("Usage: lscode channels webhooks ai <name> <on|off>"))?;
                        let v = value.ok_or_else(|| anyhow!("Usage: lscode channels webhooks ai <name> <on|off>"))?;
                        let on = match v.trim().to_ascii_lowercase().as_str() {
                            "on" | "true" | "yes" | "1" => true,
                            "off" | "false" | "no" | "0" => false,
                            other => bail!("Unknown value \"{other}\". Use `on` or `off`."),
                        };
                        let ok = channels::webhooks::notify_set_ai(&n, on).map_err(|e| anyhow!("{e}"))?;
                        if !ok {
                            bail!("There is no webhook called \"{n}\".");
                        }
                        println!("{}", if on { format!("AI can now send to webhook \"{n}\" (with confirmation).") } else { format!("Disabled AI sending for webhook \"{n}\".") });
                    }
                    "test" => {
                        let folder = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
                        if let Some(n) = name {
                            let msg = channels::webhooks::send_named(&n, "test", &folder, "Test notification from LS Code CLI.").await.map_err(|e| anyhow!("{e}"))?;
                            println!("{msg}");
                        } else {
                            let lines = channels::notify_all("test", &folder, "Test notification from LS Code CLI.").await;
                            if lines.is_empty() {
                                println!("No webhooks configured yet.");
                            } else {
                                println!("{}", lines.join("\n"));
                            }
                        }
                    }
                    other => bail!("Unknown webhooks action \"{other}\". Use: list, add, remove, ai, or test."),
                },
                ChannelAction::Log { limit, clear } => {
                    if clear {
                        if daemon::channel_rpc("clear_log", serde_json::json!({}), false).await.is_err() {
                            channels::clear_log();
                        }
                        println!("Channels activity log cleared.");
                    } else {
                        let entries = channels::recent_log(limit);
                        if entries.is_empty() {
                            println!("No channel activity recorded yet.");
                        } else {
                            for e in entries {
                                let status = if e.ok { "ok" } else { "ERR" };
                                println!("  [{:<10}] {:<7} ({status}) {} — {}", e.channel, e.direction, if e.peer_name.is_empty() { &e.peer_id } else { &e.peer_name }, e.text);
                            }
                        }
                    }
                }
                ChannelAction::Test { channel, target, message, file } => {
                    let file_abs = file.map(|f| {
                        let cwd = std::env::current_dir().unwrap_or_else(|_| settings::home_dir());
                        tools::resolve(&cwd, &f).display().to_string()
                    });
                    let res = daemon::channel_rpc(
                        "send_outbound",
                        serde_json::json!({ "channel": channel, "target": target, "message": message, "file": file_abs, "bypass_policy": true }),
                        true,
                    )
                    .await
                    .map_err(|e| anyhow!("{e}"))?;
                    println!("Sent: {res}");
                }
            }
            Ok(())
    })
}

#[inline(never)]
fn run_marketplace(action: Option<MarketplaceAction>) -> BoxFut {
    Box::pin(async move {
            let cwd = std::env::current_dir().unwrap_or_else(|_| settings::home_dir());
            match action.unwrap_or(MarketplaceAction::List) {
                MarketplaceAction::List => {
                    let v = marketplace::view_summary(&cwd);
                    println!("Installed Plugins:");
                    if let Some(arr) = v["installed"]["plugins"].as_array() {
                        if arr.is_empty() {
                            println!("  (none)");
                        } else {
                            for p in arr {
                                println!(
                                    "  - {} [{}] ({}) · {} MCP, {} skill, {} cmd",
                                    p["name"].as_str().unwrap_or(""),
                                    if p["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                                    p["id"].as_str().unwrap_or(""),
                                    p["mcp_servers"].as_array().map(|a| a.len()).unwrap_or(0),
                                    p["skills"].as_array().map(|a| a.len()).unwrap_or(0),
                                    p["commands"].as_array().map(|a| a.len()).unwrap_or(0),
                                );
                            }
                        }
                    }
                    println!("\nInstalled MCP Servers:");
                    if let Some(arr) = v["installed"]["mcps"].as_array() {
                        if arr.is_empty() {
                            println!("  (none)");
                        } else {
                            for m in arr {
                                println!(
                                    "  - {} [{}] ({})",
                                    m["name"].as_str().unwrap_or(""),
                                    if m["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                                    m["transport"].as_str().unwrap_or("stdio")
                                );
                            }
                        }
                    }
                    println!("\nInstalled Custom Skills:");
                    if let Some(arr) = v["installed"]["skills"].as_array() {
                        let custom: Vec<_> = arr.iter().filter(|s| !s["builtin"].as_bool().unwrap_or(false)).collect();
                        if custom.is_empty() {
                            println!("  (none)");
                        } else {
                            for s in custom {
                                println!(
                                    "  - {} [{}] ({})",
                                    s["name"].as_str().unwrap_or(""),
                                    if s["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                                    s["origin"].as_str().unwrap_or("personal")
                                );
                            }
                        }
                    }
                }
                MarketplaceAction::Search { kind, query, transport, category } => match kind.to_ascii_lowercase().as_str() {
                    "mcp" | "mcps" => {
                        let page = marketplace::search_mcp(&query, None, &transport, 25).await;
                        if let Some(err) = page.source_error {
                            eprintln!("Note: {err}");
                        }
                        for it in page.items {
                            let tag = if it.installed { " [installed]" } else { "" };
                            let ver = if it.verified { "✓" } else { " " };
                            println!("{ver} {:<24} ({:<6}) {}{}", it.slug, it.transport, it.description.chars().take(72).collect::<String>(), tag);
                        }
                    }
                    "skill" | "skills" => {
                        let (items, err) = marketplace::search_skills(&query, &cwd, 25).await;
                        if let Some(e) = err {
                            eprintln!("Note: {e}");
                        }
                        for it in items {
                            let tag = if it.installed { " [installed]" } else { "" };
                            println!("  {:<48} {:>7} installs{}", it.id, it.installs, tag);
                        }
                    }
                    "plugin" | "plugins" => {
                        let (items, _, err) = marketplace::search_plugins(&query, "all", &category).await;
                        if let Some(e) = err {
                            eprintln!("Note: {e}");
                        }
                        for it in items.into_iter().take(35) {
                            let tag = if it.installed { " [installed]" } else if !it.installable { " [manual]" } else { "" };
                            println!("  {:<28} ({:<12}) {}{}", it.name, it.category, it.description.chars().take(66).collect::<String>(), tag);
                        }
                    }
                    other => bail!("Unknown catalog \"{other}\". Use `mcp`, `skills`, or `plugins`."),
                },
                MarketplaceAction::Inspect { kind, target } => match kind.to_ascii_lowercase().as_str() {
                    "skill" | "skills" => {
                        let parts: Vec<&str> = target.trim().split('/').collect();
                        if parts.len() < 3 {
                            bail!("Pass skill as `owner/repo/skill-id` (e.g. `vercel-labs/agent-skills/vercel-react-best-practices`).");
                        }
                        let repo = format!("{}/{}", parts[0], parts[1]);
                        let sid = parts[2..].join("/");
                        let p = marketplace::inspect_skill(&repo, &sid).await.map_err(|e| anyhow!("{e}"))?;
                        println!("Skill: {} ({}) — {} lines, ~{} prompt tokens", p.name, p.slug, p.lines, p.approx_prompt_tokens);
                        println!("Source: {}", p.source_url);
                        println!("Security: [{}] {}", p.security.risk.to_uppercase(), p.security.score_label);
                        for c in &p.security.checks {
                            println!("  - [{}] {}: {}", c.severity, c.title, c.detail);
                        }
                    }
                    "plugin" | "plugins" => {
                        let (items, _, _) = marketplace::search_plugins(&target, "all", "all").await;
                        let item = items
                            .into_iter()
                            .find(|p| p.name.eq_ignore_ascii_case(&target) || p.id.eq_ignore_ascii_case(&target))
                            .ok_or_else(|| anyhow!("Plugin \"{target}\" not found."))?;
                        let p = marketplace::inspect_plugin(item).await.map_err(|e| anyhow!("{e}"))?;
                        println!("Plugin: {} ({}) by {}", p.item.title, p.item.id, p.item.author);
                        println!("Components: {} MCP, {} skills, {} commands, {} agents", p.mcp_servers.len(), p.skills.len(), p.commands.len(), p.agents.len());
                        if !p.skipped_scripts.is_empty() {
                            println!("Skipped for safety: {}", p.skipped_scripts.join(", "));
                        }
                        println!("Security: [{}] {}", p.security.risk.to_uppercase(), p.security.score_label);
                        for c in &p.security.checks {
                            println!("  - [{}] {}: {}", c.severity, c.title, c.detail);
                        }
                    }
                    "mcp" | "mcps" => {
                        let page = marketplace::search_mcp(&target, None, "all", 20).await;
                        let item = page
                            .items
                            .into_iter()
                            .find(|m| m.slug.eq_ignore_ascii_case(&target) || m.id.eq_ignore_ascii_case(&target))
                            .ok_or_else(|| anyhow!("MCP server \"{target}\" not found."))?;
                        let ins = marketplace::inspect_mcp_item(item);
                        println!("MCP: {} ({}) [{}]", ins.item.title, ins.item.id, ins.item.transport);
                        if let Some(u) = &ins.item.url {
                            println!("URL: {u}");
                        } else if let Some(cmd) = &ins.item.command {
                            println!("Command: {cmd} {}", ins.item.args.join(" "));
                        }
                        if !ins.item.env_vars.is_empty() {
                            println!("Environment variables (pass with -e KEY=VAL):");
                            for e in &ins.item.env_vars {
                                println!("  - {}{}  {}", e.name, if e.required { " [required]" } else { "" }, e.description);
                            }
                        }
                        if !ins.item.headers.is_empty() {
                            println!("HTTP headers (pass with -H NAME=VAL):");
                            for h in &ins.item.headers {
                                println!("  - {}{}  {}", h.name, if h.required { " [required]" } else { "" }, h.description);
                            }
                        }
                        println!("Security: [{}] {}", ins.security.risk.to_uppercase(), ins.security.score_label);
                        for c in &ins.security.checks {
                            println!("  - [{}] {}: {}", c.severity, c.title, c.detail);
                        }
                    }
                    other => bail!("Unknown type \"{other}\". Use `mcp`, `skill`, or `plugin`."),
                },
                MarketplaceAction::Install { kind, target, name, env, header, project, yes } => {
                    let scope = if project { "project" } else { "personal" };
                    let env_map = parse_kv_pairs(&env, "--env")?;
                    let header_map = parse_kv_pairs(&header, "--header")?;
                    match kind.to_ascii_lowercase().as_str() {
                        "skill" | "skills" => {
                            let parts: Vec<&str> = target.trim().split('/').collect();
                            if parts.len() < 3 {
                                bail!("Pass skill as `owner/repo/skill-id`.");
                            }
                            let repo = format!("{}/{}", parts[0], parts[1]);
                            let sid = parts[2..].join("/");
                            let preview = marketplace::inspect_skill(&repo, &sid).await.map_err(|e| anyhow!("{e}"))?;
                            if preview.security.risk == "high" && !yes {
                                bail!("High-risk security findings detected in {target}. Run `lscode marketplace inspect skill {target}` first, or re-run with --yes to confirm.");
                            }
                            let (slug, path) = marketplace::install_skill_from_registry(&repo, &sid, scope, &cwd)
                                .await
                                .map_err(|e| anyhow!("{e}"))?;
                            println!("Installed skill `{slug}` to {}. Open sessions pick this up after /refresh.", path.display());
                        }
                        "mcp" | "mcps" => {
                            let page = marketplace::search_mcp(&target, None, "all", 25).await;
                            let item = page
                                .items
                                .into_iter()
                                .find(|m| m.slug.eq_ignore_ascii_case(&target) || m.id.eq_ignore_ascii_case(&target))
                                .ok_or_else(|| anyhow!("MCP server \"{target}\" not found."))?;
                            let ins = marketplace::inspect_mcp_item(item);
                            if ins.security.risk == "high" && !yes {
                                bail!("High-risk security findings detected in {target}. Run `lscode marketplace inspect mcp {target}` first, or re-run with --yes to confirm.");
                            }
                            let installed_name = marketplace::install_mcp_item(&ins.item, name.as_deref(), &env_map, &header_map)
                                .map_err(|e| anyhow!("{e} (hint: pass -e KEY=VALUE or -H NAME=VALUE; run `lscode marketplace inspect mcp {target}` to see required settings)"))?;
                            println!("Installed MCP server `{installed_name}` into ~/.lscode/mcp.json.\nTest it with: lscode marketplace test {installed_name}");
                        }
                        "plugin" | "plugins" => {
                            let (items, _, _) = marketplace::search_plugins(&target, "all", "all").await;
                            let item = items
                                .into_iter()
                                .find(|p| p.name.eq_ignore_ascii_case(&target) || p.id.eq_ignore_ascii_case(&target))
                                .ok_or_else(|| anyhow!("Plugin \"{target}\" not found."))?;
                            let preview = marketplace::inspect_plugin(item).await.map_err(|e| anyhow!("{e}"))?;
                            if preview.security.risk == "high" && !yes {
                                bail!("High-risk security findings detected in {target}. Run `lscode marketplace inspect plugin {target}` first, or re-run with --yes to confirm.");
                            }
                            let rec = marketplace::install_plugin_from_preview(
                                &preview,
                                scope,
                                &cwd,
                                &env_map,
                                &header_map,
                            )
                            .map_err(|e| anyhow!("{e} (hint: pass -e KEY=VALUE or -H NAME=VALUE)"))?;
                            println!(
                                "Installed plugin `{}` ({} MCP, {} skills, {} commands, {} agents). Open sessions pick this up after /refresh.",
                                rec.name,
                                rec.mcp_servers.len(),
                                rec.skills.len(),
                                rec.commands.len(),
                                rec.agents.len()
                            );
                        }
                        other => bail!("Unknown type \"{other}\". Use `mcp`, `skill`, or `plugin`."),
                    }
                }
                MarketplaceAction::Test { name } => {
                    run_mcp_test(&name).await?;
                }
                MarketplaceAction::Enable { kind, id } => {
                    let msg = match kind.to_ascii_lowercase().as_str() {
                        "plugin" => marketplace::toggle_plugin(&id, true),
                        "mcp" => marketplace::toggle_mcp(&id, true),
                        "skill" => marketplace::toggle_skill_enabled(&cwd, &id, true),
                        other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                    }
                    .map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
                MarketplaceAction::Disable { kind, id } => {
                    let msg = match kind.to_ascii_lowercase().as_str() {
                        "plugin" => marketplace::toggle_plugin(&id, false),
                        "mcp" => marketplace::toggle_mcp(&id, false),
                        "skill" => marketplace::toggle_skill_enabled(&cwd, &id, false),
                        other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                    }
                    .map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
                MarketplaceAction::Remove { kind, id } => {
                    let msg = match kind.to_ascii_lowercase().as_str() {
                        "plugin" => marketplace::remove_plugin(&id),
                        "mcp" => marketplace::remove_mcp(&id),
                        "skill" => marketplace::remove_skill_item(&cwd, &id),
                        other => Err(format!("Unknown type \"{other}\". Use plugin, mcp, or skill.")),
                    }
                    .map_err(|e| anyhow!("{e}"))?;
                    println!("{msg}");
                }
                MarketplaceAction::Sources { op, target } => match op.to_ascii_lowercase().as_str() {
                    "add" => {
                        let t = target.ok_or_else(|| anyhow!("Pass a GitHub repo (`owner/repo`) or HTTPS marketplace.json URL."))?;
                        let src = marketplace::add_custom_source(&t, None).await.map_err(|e| anyhow!("{e}"))?;
                        println!("Added marketplace source `{}` ({}).", src.label, src.url);
                    }
                    "remove" | "rm" => {
                        let t = target.ok_or_else(|| anyhow!("Pass the source name to remove."))?;
                        let msg = marketplace::remove_custom_source(&t).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                    "enable" | "on" => {
                        let t = target.ok_or_else(|| anyhow!("Pass the source name to enable."))?;
                        let msg = marketplace::toggle_source(&t, true).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                    "disable" | "off" => {
                        let t = target.ok_or_else(|| anyhow!("Pass the source name to disable."))?;
                        let msg = marketplace::toggle_source(&t, false).map_err(|e| anyhow!("{e}"))?;
                        println!("{msg}");
                    }
                    _ => {
                        let st = marketplace::load_state();
                        for s in st.sources {
                            println!("  - {} [{}] {}", s.name, if s.enabled { "on" } else { "off" }, s.url);
                        }
                    }
                },
            }
            Ok(())
    })
}

#[inline(never)]
fn run_mcp(action: McpAction) -> BoxFut {
    Box::pin(async move {
            match action {
                McpAction::Add { name, target } => {
                    // lscode mcp add x "npx -y pkg": one quoted word that is a whole command line.
                    let target = match target.as_slice() {
                        [one] if one.contains(char::is_whitespace) && !std::path::Path::new(one).exists() => mcp::split_words(one),
                        _ => target,
                    };
                    mcp::add_server(&name, &target)?;
                    println!("Saved MCP server \"{name}\". It connects the next time lscode starts.");
                    if let Some(note) = mcp::McpConfig::load().servers.get(&name).and_then(mcp::warning) {
                        println!("{note}");
                    }
                }
                McpAction::Login { name } => {
                    let config = mcp::McpConfig::load();
                    let Some(server) = config.servers.get(&name) else { bail!("There is no MCP server called {name}.") };
                    println!("Opening your browser to sign in to {name}. Finish there; this waits up to five minutes.");
                    let said = mcp::sign_in(&name, server, Settings::load().proxy_mode, |page| {
                        println!("If no page opened, open this address yourself:\n{page}");
                        let _ = open::that(page);
                    })
                    .await;
                    match said {
                        Ok(()) => println!("Signed in to {name}. It is used the next time lscode connects."),
                        Err(why) => bail!("Signing in to {name} did not work: {why}."),
                    }
                }
                McpAction::Logout { name } => {
                    println!("{}", if mcp_auth::forget(&name) { format!("Forgot the sign-in to {name}.") } else { format!("There was no sign-in kept for {name}.") });
                }
                McpAction::Remove { name } => {
                    if mcp::remove_server(&name)? {
                        println!("Removed MCP server \"{name}\".");
                    } else {
                        bail!("There is no MCP server called {name}.");
                    }
                }
                McpAction::Enable { name } => {
                    mcp::set_default(&name, false)?;
                    println!("Enabled MCP server \"{name}\". Open sessions pick this up after /mcp reload.");
                }
                McpAction::Disable { name } => {
                    mcp::set_default(&name, true)?;
                    println!("Disabled MCP server \"{name}\". Open sessions pick this up after /mcp reload.");
                }
                McpAction::Test { name } => {
                    run_mcp_test(&name).await?;
                }
                McpAction::List => {
                    let cfg = mcp::McpConfig::load();
                    if cfg.servers.is_empty() {
                        println!("No MCP servers. Add one with: lscode mcp add <name> <command or address>");
                    }
                    for (name, s) in &cfg.servers {
                        let target = s.url.clone().unwrap_or_else(|| std::iter::once(s.command.clone().unwrap_or_default()).chain(s.args.iter().cloned()).collect::<Vec<_>>().join(" "));
                        println!("{name}{}  {target}", if s.disabled { " (off)" } else { "" });
                    }
                }
            }
            Ok(())
    })
}

#[inline(never)]
fn run_daemon(action: Option<String>, target: Option<String>, force: bool, json: bool) -> BoxFut {
    Box::pin(async move {
        match action.as_deref() {
            None => daemon::serve().await,
            Some("status") => {
                let status = daemon::inspect().await;
                if json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!("{}", daemon::format_status_text(&status));
                }
                Ok(())
            }
            Some("stop") => {
                let before = daemon::inspect().await;
                let stopped = daemon::stop_and_wait(std::time::Duration::from_secs(8)).await?;
                if !stopped {
                    println!("The background service is not running.");
                } else if before.blockers.is_empty() {
                    println!("The background service and its sessions are stopped.");
                } else {
                    println!(
                        "The background service is stopped ({} active item{} paused/cancelled).",
                        before.blockers.len(),
                        if before.blockers.len() == 1 { "" } else { "s" }
                    );
                }
                Ok(())
            }
            Some("restart") => {
                match daemon::restart(force, None).await? {
                    daemon::RestartOutcome::Started { version } => {
                        println!("Started the background service (LS Code {version}).");
                    }
                    daemon::RestartOutcome::Switched { from_version, to_version, stopped_blockers } => {
                        if stopped_blockers > 0 {
                            println!(
                                "Switched background service from LS Code {from_version} to LS Code {to_version} ({stopped_blockers} active item{} stopped/paused).",
                                if stopped_blockers == 1 { "" } else { "s" }
                            );
                        } else {
                            println!("Switched background service from LS Code {from_version} to LS Code {to_version}.");
                        }
                    }
                    daemon::RestartOutcome::Blocked { status } => {
                        println!("{}", daemon::format_status_text(&status));
                        println!("\nNothing was interrupted. Pass --force to stop those tasks and switch now:\n  lscode daemon restart --force");
                    }
                }
                Ok(())
            }
            Some("cancel") => {
                let Some(id) = target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    bail!("Give a session/task ID or \"all\". See active items with: lscode daemon status");
                };
                if id.eq_ignore_ascii_case("all") {
                    let status = daemon::inspect().await;
                    let stoppable: Vec<_> = status.blockers.iter().filter(|b| b.stoppable && !b.id.is_empty()).collect();
                    if stoppable.is_empty() {
                        println!("No stoppable sessions or background tasks are currently running.");
                        return Ok(());
                    }
                    for b in stoppable {
                        match daemon::stop_session(&b.id, force).await {
                            Ok(msg) => println!("{msg}"),
                            Err(e) => eprintln!("Could not stop {}: {e}", b.id),
                        }
                    }
                    return Ok(());
                }
                let msg = daemon::stop_session(id, force).await?;
                println!("{msg}");
                Ok(())
            }
            Some(other) => bail!("Unknown action \"{other}\". Use: lscode daemon status | restart [--force] | cancel <id|all> | stop"),
        }
    })
}

#[inline(never)]
fn run_bg(action: Option<BgAction>) -> BoxFut {
    Box::pin(async move {
        let action = action.unwrap_or(BgAction::List { json: false });
        let (verb, payload, json) = match action {
            BgAction::Start { task, goal, cwd, model, mode, effort, budget, hours, json } => {
                let mode = match mode.as_deref() {
                    Some(m) => Some(PermissionMode::from_arg(m).ok_or_else(|| anyhow!("Unknown mode \"{m}\". Use ask, auto-edit, full or plan."))?),
                    None => None,
                };
                let here = std::env::current_dir()?;
                let cwd = match cwd {
                    Some(c) => std::path::absolute(here.join(c))?,
                    None => here,
                };
                let start = bgtask::Start { cwd, task: task.join(" "), goal, model, mode, effort, budget, hours };
                ("start", serde_json::to_value(start)?, json)
            }
            BgAction::List { json } => ("list", serde_json::Value::Null, json),
            BgAction::Pause { id } => ("pause", serde_json::json!({ "id": id }), false),
            BgAction::Resume { id } => ("resume", serde_json::json!({ "id": id }), false),
            BgAction::Stop { id } => ("stop", serde_json::json!({ "id": id }), false),
        };
        if verb == "list" {
            // The service is started only when a task on disk needs one: it was running under a
            // service that has ended, and is carried on as soon as a service is up.
            let on_disk = bgtask::all();
            let needs = on_disk.iter().any(|t| matches!(t.state, bgtask::State::Running | bgtask::State::Pausing | bgtask::State::Stopping));
            let list: Vec<bgtask::Task> = match daemon::background_rpc("list", payload, needs).await {
                Ok(data) => serde_json::from_value(data)?,
                Err(_) if !needs => on_disk,
                Err(e) => bail!(e),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print!("{}", bgtask::describe(&list));
            }
            return Ok(());
        }
        let data = daemon::background_rpc(verb, payload, matches!(verb, "start" | "resume")).await.map_err(|e| anyhow!(e))?;
        let task: bgtask::Task = serde_json::from_value(data)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&task)?);
            return Ok(());
        }
        match verb {
            "start" => println!(
                "Started background task {id} in {cwd}.\nIt keeps going when this terminal or the window closes.\n  watch it:  lscode attach {live}   (or open it in the LS Code window)\n  see all:   lscode bg list\n  pause:     lscode bg pause {id}\n  stop:      lscode bg stop {id}",
                id = task.id,
                cwd = task.start.cwd.display(),
                live = task.live
            ),
            _ => print!("{}", bgtask::describe(std::slice::from_ref(&task))),
        }
        Ok(())
    })
}

#[inline(never)]
fn run_crew(action: Option<String>, name: Vec<String>) -> BoxFut {
    Box::pin(async move {
            let Some(action) = action else {
                println!("{}", crew::describe());
                return Ok(());
            };
            if action == "tell" {
                let [which, robot, text] = name.as_slice() else { bail!("Use: lscode crew tell \"<crew>\" \"<robot or all>\" \"<instruction>\"") };
                let Some(found) = crew::find(which) else { bail!("There is no crew called \"{which}\".") };
                match crew::tell(&found.crew.id, if robot.eq_ignore_ascii_case("all") { "" } else { robot }, text) {
                    Ok(said) => println!("{said}"),
                    Err(e) => bail!(e),
                }
                return Ok(());
            }
            if action == "model" {
                let [which, robot, model] = name.as_slice() else { bail!("Use: lscode crew model \"<crew>\" \"<robot or all>\" \"<model or default>\"") };
                let Some(found) = crew::find(which) else { bail!("There is no crew called \"{which}\".") };
                // The account's models, so a name is matched to one of them and a wrong one is said.
                let models = connect().await?.models;
                let robot = if robot.eq_ignore_ascii_case("all") { "" } else { robot.as_str() };
                match crew::act(&serde_json::json!({ "what": "crew_robot_model", "crew": found.crew.id, "robot": robot, "model": model }), &std::env::current_dir()?, &models) {
                    Ok(said) => println!("{said}"),
                    Err(e) => bail!(e),
                }
                return Ok(());
            }
            if action == "nonstop" {
                // The last word is on or off; the crew's name is what stands before it.
                let Some((last, which)) = name.split_last().filter(|(_, which)| !which.is_empty()) else { bail!("Use: lscode crew nonstop \"<crew>\" on|off") };
                let on = match last.to_ascii_lowercase().as_str() {
                    "on" | "yes" | "true" => true,
                    "off" | "no" | "false" => false,
                    _ => bail!("Use: lscode crew nonstop \"<crew>\" on|off"),
                };
                let which = which.join(" ");
                let Some(found) = crew::find(&which) else { bail!("There is no crew called \"{which}\".") };
                match crew::set_pace(&found.crew.id, Some(on), None) {
                    Ok(said) => println!("{said}"),
                    Err(e) => bail!(e),
                }
                return Ok(());
            }
            let what = match action.as_str() {
                "start" => "crew_start",
                "stop" => "crew_stop",
                "ok" => "crew_decide",
                "remove" => "crew_remove",
                other => bail!("Unknown action \"{other}\". Use: lscode crew start|stop|ok|remove <name>, lscode crew nonstop \"<crew>\" on|off, lscode crew tell \"<crew>\" \"<robot or all>\" \"<instruction>\", or lscode crew model \"<crew>\" \"<robot or all>\" \"<model or default>\""),
            };
            let name = name.join(" ");
            let Some(found) = crew::find(&name) else { bail!(if name.is_empty() { format!("Say which crew: lscode crew {action} <name>") } else { format!("There is no crew called \"{name}\".") }) };
            // The command line cannot tell a person from a script or from an AI's shell, so it
            // never counts as the user's hand: it starts what a command or an AI working alone
            // stopped, and not a crew the user switched off. The background service decides, so
            // for a start it is brought up first.
            if what == "crew_start" {
                daemon::up().await?;
            }
            let by = crew::Who::Command;
            // The tests that work a crew without a window have no Start to press. In the build made
            // for testing, and in no other, they may say that their command is the user's own hand.
            // The background service still takes that only from the same build it is itself.
            #[cfg(debug_assertions)]
            let by = if std::env::var_os("LSCODE_TEST_HAND").is_some() { crew::Who::User } else { by };
            match crew::act(&serde_json::json!({ "what": what, "crew": found.crew.id, "yes": true, "by": by.word() }), &std::env::current_dir()?, &[]) {
                Ok(said) => println!("{said}"),
                Err(e) => bail!(e),
            }
            Ok(())
    })
}

#[inline(never)]
fn run_sessions() -> BoxFut {
    Box::pin(async move {
            let list = daemon::list().await?;
            if list.is_empty() {
                println!("No sessions are running in the background.");
                return Ok(());
            }
            println!("{:<10} {:<18} {:<34} {}", "ID", "STATE", "FOLDER", "TASK");
            for s in list {
                let state = if s.waiting { "waiting for you".to_string() } else if s.busy { "working".to_string() } else { format!("idle {}m", s.idle_secs / 60) };
                println!("{:<10} {:<18} {:<34} {}", s.id, state, tools::clip(&history::short_folder(&s.cwd, 32), 32), tools::clip(&s.title, 60));
            }
            println!("\nOpen one with: lscode attach <id>");
            Ok(())
    })
}

#[inline(never)]
fn run_design_check(path: Option<String>, url: Option<String>, as_json: bool, all: bool) -> BoxFut {
    Box::pin(async move {
            let cwd = std::env::current_dir()?;
            let mut failed = false;
            if path.is_some() || url.is_none() {
                let root = path.map(|p| tools::resolve(&cwd, &p)).unwrap_or_else(|| cwd.clone());
                if !root.exists() {
                    anyhow::bail!("There is nothing at {}.", root.display());
                }
                let report = design_check::check(&root, &cwd);
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&design_check::render_json(&report))?);
                } else {
                    println!("{}", design_check::render_with_limit(&report, all));
                }
                failed |= design_check::has_must(&report);
            }
            if let Some(url) = url {
                let address = design_render::address(&cwd, &url).map_err(anyhow::Error::msg)?;
                let seen = design_render::check(&address, &design_render::picture_dir()).await.map_err(anyhow::Error::msg)?;
                println!("\n{}", design_render::render(&seen, false));
                failed |= design_render::has_must(&seen);
            }
            if failed {
                std::process::exit(1);
            }
            Ok(())
    })
}

fn find_on_path(bin: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into()).split(';').map(str::to_string).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path_var) {
        let base = dir.join(bin);
        if base.is_file() {
            return Some(base.display().to_string());
        }
        for ext in &exts {
            if !ext.is_empty() {
                let cand = dir.join(format!("{bin}{ext}"));
                if cand.is_file() {
                    return Some(cand.display().to_string());
                }
            }
        }
    }
    None
}

fn run_doctor(as_json: bool) -> BoxFut {
    Box::pin(async move {
        let cwd = std::env::current_dir()?;
        let home = settings::home_dir();
        let home_ok = home.is_dir();
        let hooks_res = hooks::Hooks::load();
        let hooks_count = hooks_res.as_ref().map(|h| h.before_shell.len() + h.before_edit.len() + h.after_edit.len() + h.on_start.len() + h.on_subagent_start.len() + h.on_compact.len() + h.on_finish.len()).unwrap_or(0);
        let mem_stats = memory::stats(&cwd);
        let schedules = schedule::load();
        let mcp_path = home.join("mcp.json");
        let mcp_valid = !mcp_path.is_file() || std::fs::read_to_string(&mcp_path).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).is_some();
        let settings_path = home.join("settings.json");
        let settings_valid = !settings_path.is_file() || std::fs::read_to_string(&settings_path).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).is_some();
        let local_models = std::fs::read_to_string(home.join("local_models.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("catalog").and_then(|c| c.as_array()).map(Vec::len))
            .unwrap_or(0);
        let tools_found = serde_json::json!({
            "git": find_on_path("git"),
            "node": find_on_path("node"),
            "python": find_on_path("python").or_else(|| find_on_path("python3")),
            "cargo": find_on_path("cargo"),
            "ollama": find_on_path("ollama"),
        });
        let report = serde_json::json!({
            "version": api::VERSION,
            "cwd": cwd.display().to_string(),
            "home": home.display().to_string(),
            "home_exists": home_ok,
            "executable": std::env::current_exe().ok().map(|p| p.display().to_string()),
            "checks": {
                "settings_json_valid": settings_valid,
                "mcp_json_valid": mcp_valid,
                "hooks_valid": hooks_res.is_ok(),
                "hooks_count": hooks_count,
                "hooks_error": hooks_res.as_ref().err(),
                "memory_facts": mem_stats.total_facts,
                "schedules_count": schedules.len(),
                "schedules_paused_all": schedule::is_all_paused(),
                "local_models_configured": local_models,
            },
            "runtime": tools_found,
            "ok": settings_valid && mcp_valid && hooks_res.is_ok(),
        });
        if as_json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("LS Code Doctor — v{}", api::VERSION);
            println!("  Home:       {} ({})", home.display(), if home_ok { "ok" } else { "not yet created" });
            println!("  Workspace:  {}", cwd.display());
            println!("  Settings:   {}", if settings_valid { "ok" } else { "INVALID JSON" });
            println!("  MCP config: {}", if mcp_valid { "ok" } else { "INVALID JSON" });
            match &hooks_res {
                Ok(_) => println!("  Hooks:      ok ({hooks_count} configured)"),
                Err(e) => println!("  Hooks:      ERROR — {e}"),
            }
            println!("  Memory:     {} facts ({} project, {} personal, {} user)", mem_stats.total_facts, mem_stats.project_count, mem_stats.personal_count, mem_stats.user_count);
            println!("  Schedules:  {} tasks{}", schedules.len(), if schedule::is_all_paused() { " (ALL PAUSED)" } else { "" });
            println!("  Local LLMs: {local_models} catalog entries");
            for (k, v) in tools_found.as_object().unwrap() {
                println!("  {:<10}  {}", k, v.as_str().unwrap_or("missing"));
            }
        }
        if !report["ok"].as_bool().unwrap_or(false) {
            std::process::exit(1);
        }
        Ok(())
    })
}

fn run_prompt_size(as_json: bool, compact: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let settings = Settings::for_new_session();
    let today = chrono::Local::now().format("%A, %B %-d, %Y").to_string();
    let in_git = prompt::is_git_repo(&cwd);
    let instr = prompt::discover_instructions(&cwd);
    let base_sys = prompt::system_prompt_with(&cwd, settings.permission_mode, &today, in_git, None);
    let instr_bytes: usize = instr.sources.iter().map(|s| s.chars).sum();
    let mem = memory::prompt_section_for(&cwd, true);
    let skills_list = skills::discover(&cwd, &settings);
    let skills_text = skills::prompt_section(&skills_list);
    let mut defs = tools::definitions(&api::Features::default(), settings.proxy_mode);
    if compact {
        catalog::defer_with_options(&mut defs, &std::collections::HashSet::new(), true);
    }
    let mut tool_rows: Vec<(String, usize)> = defs
        .iter()
        .map(|d| (d.name.clone(), serde_json::to_vec(d).map(|v| v.len()).unwrap_or(0)))
        .collect();
    tool_rows.sort_by(|a, b| b.1.cmp(&a.1));
    let tool_bytes: usize = tool_rows.iter().map(|(_, b)| *b).sum();
    let total_bytes = base_sys.len() + instr_bytes + mem.len() + skills_text.len() + tool_bytes;
    let out = serde_json::json!({
        "compact": compact,
        "system_bytes": base_sys.len(),
        "instructions_bytes": instr_bytes,
        "memory_bytes": mem.len(),
        "skills_bytes": skills_text.len(),
        "tool_count": tool_rows.len(),
        "tool_bytes": tool_bytes,
        "total_bytes": total_bytes,
        "est_tokens": total_bytes / 4,
        "tools": tool_rows.iter().map(|(n, b)| serde_json::json!({"name": n, "bytes": b, "est_tokens": b / 4})).collect::<Vec<_>>(),
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("Prompt size breakdown{}:", if compact { " (compact)" } else { "" });
        println!("  System prompt: {:>7} bytes (~{} tok)", base_sys.len(), base_sys.len() / 4);
        println!("  Instructions:  {:>7} bytes (~{} tok)", instr_bytes, instr_bytes / 4);
        println!("  Memory:        {:>7} bytes (~{} tok)", mem.len(), mem.len() / 4);
        println!("  Skills index:  {:>7} bytes (~{} tok)", skills_text.len(), skills_text.len() / 4);
        println!("  Tools ({:>2}):    {:>7} bytes (~{} tok)", tool_rows.len(), tool_bytes, tool_bytes / 4);
        println!("  Total:         {:>7} bytes (~{} tok)", total_bytes, total_bytes / 4);
        println!("\nLargest tool schemas:");
        for (n, b) in tool_rows.iter().take(12) {
            println!("  {:<18} {:>6} bytes (~{} tok)", n, b, b / 4);
        }
    }
    Ok(())
}

fn run_memory_cli(action: Option<&str>, args: &[String], scope_raw: Option<&str>, dry_run: bool, stale_days: Option<u64>, as_json: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let scope = memory::Scope::from_str(scope_raw.unwrap_or("project"));
    let explicit = scope_raw.and_then(memory::Scope::parse_opt);
    match action.unwrap_or("list").to_ascii_lowercase().as_str() {
        "list" | "ls" => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                    "project": memory::facts(memory::Scope::Project, &cwd),
                    "personal": memory::facts(memory::Scope::Personal, &cwd),
                    "user": memory::facts(memory::Scope::UserProfile, &cwd),
                    "stats": memory::stats(&cwd),
                }))?);
            } else {
                println!("{}", memory::format_all(&cwd));
            }
        }
        "add" => {
            let fact = args.join(" ");
            let added = memory::add(scope, &cwd, &fact).map_err(anyhow::Error::msg)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "added": added, "scope": scope.label()}))?);
            } else {
                println!("{}", if added { format!("Saved to {} memory.", scope.label()) } else { "Already saved.".into() });
            }
        }
        "edit" | "update" => {
            let n: usize = args.first().and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("Usage: lscode memory edit <number> <new fact>"))?;
            let fact = args.iter().skip(1).cloned().collect::<Vec<_>>().join(" ");
            let msg = memory::update_by_number(scope, &cwd, n, &fact).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "message": msg}))?); } else { println!("{msg}"); }
        }
        "forget" | "rm" | "remove" => {
            let needle = args.join(" ");
            let gone = if let Ok(n) = needle.trim().parse::<usize>() {
                memory::forget(scope, &cwd, n).map_err(anyhow::Error::msg)?
            } else {
                memory::forget_matching(scope, &cwd, &needle).map_err(anyhow::Error::msg)?
            };
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "removed": gone}))?); } else { println!("Forgot: {gone}"); }
        }
        "search" => {
            let q = args.join(" ");
            let hits = memory::search_ranked(&cwd, &q, explicit, None, 15);
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"hits": hits}))?); }
            else if hits.is_empty() { println!("No saved memories matched \"{q}\"."); }
            else { println!("{}", memory::format_hits(&hits)); }
        }
        "curate" => {
            let opts = memory::CurateOptions { dry_run, stale_days, ..Default::default() };
            let r = match explicit {
                Some(sc) => memory::curate(sc, &cwd, &opts),
                None => memory::curate_all(&cwd, &opts),
            }.map_err(anyhow::Error::msg)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("Memory curation{}: {} → {} facts ({} merged, {} pruned).", if r.dry_run { " (dry run)" } else { "" }, r.before, r.after, r.merged, r.pruned);
                for a in &r.actions { println!("  - {a}"); }
            }
        }
        "stats" | "reindex" => {
            let st = if action == Some("reindex") { memory::reindex_all(&cwd).map_err(anyhow::Error::msg)? } else { memory::stats(&cwd) };
            if as_json { println!("{}", serde_json::to_string_pretty(&st)?); }
            else { println!("{} total ({} project, {} personal, {} user) · {} terms · {} tagged", st.total_facts, st.project_count, st.personal_count, st.user_count, st.indexed_terms, st.tagged_facts); }
        }
        other => bail!("Unknown memory action \"{other}\". Use: list, add, edit, forget, search, curate, stats, reindex."),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_schedule_cli(action: Option<&str>, args: &[String], when_arg: Option<&str>, task_arg: Option<&str>, script_arg: Option<&str>, name: Option<&str>, tz: Option<&str>, mode_arg: Option<&str>, max_runs: Option<u32>, off: bool, as_json: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let parse_timing = |raw: &str| -> Result<schedule::When> {
        let t = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() == 5 && !matches!(parts[0].to_ascii_lowercase().as_str(), "every" | "daily" | "weekdays" | "once" | "in" | "at" | "cron") {
            let exp = schedule::expand_cron_macro(t).to_string();
            schedule::parse_cron_expr(&exp).map_err(anyhow::Error::msg)?;
            return Ok(schedule::When::Cron { expr: exp, tz: tz.map(str::to_string) });
        }
        schedule::parse_when(&parts).map(|(w, _)| w).map_err(anyhow::Error::msg)
    };
    match action.unwrap_or("list").to_ascii_lowercase().as_str() {
        "list" | "ls" => {
            if as_json { println!("{}", serde_json::to_string_pretty(&schedule::view_json())?); }
            else {
                if schedule::is_all_paused() { println!("WARNING: All scheduled tasks are globally paused (run `lscode schedule resume-all`).\n"); }
                println!("{}", schedule::describe());
            }
        }
        "add" => {
            let when_s = when_arg.ok_or_else(|| anyhow!("Pass --when (e.g. \"daily 09:00\", \"every 30m\", or \"0 9 * * 1-5\")."))?;
            let timing = parse_timing(when_s)?;
            let mode = match mode_arg { Some(m) => parse_mode(m)?, None => PermissionMode::Ask };
            let task = task_arg.unwrap_or("");
            let opts = schedule::JobOptions {
                name: name.unwrap_or("").to_string(),
                timezone: tz.map(str::to_string),
                script: script_arg.map(str::to_string),
                max_runs,
                off,
                ..Default::default()
            };
            let job = schedule::add_with_options(timing, &cwd, task, mode, opts).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&job)?); }
            else { println!("Scheduled {} ({}): {}", job.id, schedule::describe_when(&job.when), if job.script.is_some() { "script watchdog" } else { "LLM task" }); }
        }
        "edit" | "update" => {
            let id = args.first().ok_or_else(|| anyhow!("Usage: lscode schedule edit <id|number> [--name ...] [--when ...] [--task ...] [--script ...] [--max-runs N]"))?;
            let timing = match when_arg { Some(w) => Some(parse_timing(w)?), None => None };
            let mode = match mode_arg { Some(m) => Some(parse_mode(m)?), None => None };
            let patch = schedule::JobPatch {
                name: name.map(str::to_string),
                when: timing,
                task: task_arg.map(str::to_string),
                script: script_arg.map(|s| if s.is_empty() { None } else { Some(s.to_string()) }),
                timezone: tz.map(|s| if s.is_empty() { None } else { Some(s.to_string()) }),
                mode,
                max_runs: max_runs.map(Some),
                ..Default::default()
            };
            let job = schedule::update_by_id(id, patch).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&job)?); } else { println!("Updated {} in place.", job.id); }
        }
        "enable" | "resume" => {
            let id = args.first().ok_or_else(|| anyhow!("Specify a schedule ID or number."))?;
            let job = schedule::set_enabled(id, true).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&job)?); } else { println!("Enabled {}.", job.id); }
        }
        "disable" | "pause" => {
            let id = args.first().ok_or_else(|| anyhow!("Specify a schedule ID or number."))?;
            let job = schedule::set_enabled(id, false).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&job)?); } else { println!("Paused {}.", job.id); }
        }
        "remove" | "rm" | "delete" => {
            let id = args.first().ok_or_else(|| anyhow!("Specify a schedule ID or number."))?;
            let job = schedule::remove_by_id(id).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "removed": job.id}))?); } else { println!("Removed {}.", job.id); }
        }
        "run" => {
            let id = args.first().ok_or_else(|| anyhow!("Specify a schedule ID or number."))?;
            let job = schedule::run_now_by_id(id).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "queued": job.id}))?); } else { println!("Queued {} to run now.", job.id); }
        }
        "runs" => {
            let id = args.first().ok_or_else(|| anyhow!("Specify a schedule ID or number."))?;
            let jobs = schedule::load();
            let job = jobs.iter().find(|j| j.id == id.trim()).or_else(|| id.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| jobs.get(i))).ok_or_else(|| anyhow!("No schedule matching \"{id}\"."))?;
            if as_json { println!("{}", serde_json::to_string_pretty(&job.recent_runs)?); }
            else if job.recent_runs.is_empty() { println!("No runs recorded yet for {}.", job.id); }
            else { for r in &job.recent_runs { println!("  at={} status={} attempt={} duration={}ms — {}", r.at, r.status, r.attempt, r.duration_ms, r.summary); } }
        }
        "pause-all" => {
            schedule::set_all_paused(true).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "paused_all": true}))?); } else { println!("Paused all scheduled tasks."); }
        }
        "resume-all" => {
            schedule::set_all_paused(false).map_err(anyhow::Error::msg)?;
            if as_json { println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": true, "paused_all": false}))?); } else { println!("Resumed scheduled tasks."); }
        }
        other => bail!("Unknown schedule action \"{other}\". Use: list, add, edit, enable, disable, remove, run, runs, pause-all, resume-all."),
    }
    Ok(())
}

fn run_hooks_cli(action: Option<&str>, as_json: bool) -> Result<()> {
    let path = hooks::Hooks::path();
    match action.unwrap_or("list").to_ascii_lowercase().as_str() {
        "path" => { println!("{}", path.display()); Ok(()) }
        "validate" | "list" | "ls" => match hooks::Hooks::load() {
            Ok(h) => {
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true, "path": path.display().to_string(),
                        "before_shell": h.before_shell, "before_edit": h.before_edit, "after_edit": h.after_edit,
                        "on_start": h.on_start, "on_subagent_start": h.on_subagent_start,
                        "on_compact": h.on_compact, "on_finish": h.on_finish,
                    }))?);
                } else {
                    println!("Hooks file: {}", path.display());
                    for (k, v) in [("before_shell", &h.before_shell), ("before_edit", &h.before_edit), ("after_edit", &h.after_edit), ("on_start", &h.on_start), ("on_subagent_start", &h.on_subagent_start), ("on_compact", &h.on_compact), ("on_finish", &h.on_finish)] {
                        println!("  {k} ({}): {}", v.len(), if v.is_empty() { "none".into() } else { v.join(" | ") });
                    }
                }
                Ok(())
            }
            Err(e) => bail!("{e}"),
        },
        other => bail!("Unknown hooks action \"{other}\". Use: list, path, validate."),
    }
}

fn run_completions(shell: &str) -> Result<()> {
    let cmds = "app acp attach bg channels completions crew daemon design-check doctor help hooks instructions install isolate local login logout lsp marketplace mcp mcp-serve memory plugins prompt-size providers reference rules schedule search serve sessions skills sound stats subscriptions team tool update whoami workflows";
    match shell.trim().to_ascii_lowercase().as_str() {
        "bash" => println!("_lscode_completions() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  if [[ $COMP_CWORD -eq 1 ]]; then\n    COMPREPLY=( $(compgen -W \"{cmds}\" -- \"$cur\") )\n  fi\n}}\ncomplete -F _lscode_completions lscode"),
        "zsh" => println!("#compdef lscode\n_lscode() {{\n  local -a cmds\n  cmds=({cmds})\n  _describe 'command' cmds\n}}\ncompdef _lscode lscode"),
        "fish" => {
            for c in cmds.split_whitespace() {
                println!("complete -c lscode -n '__fish_use_subcommand' -a '{c}'");
            }
        }
        "powershell" | "pwsh" => {
            let quoted: Vec<String> = cmds.split_whitespace().map(|c| format!("'{c}'")).collect();
            println!("Register-ArgumentCompleter -Native -CommandName lscode -ScriptBlock {{\n  param($wordToComplete, $commandAst, $cursorPosition)\n  @({}) | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }}\n}}", quoted.join(", "));
        }
        other => bail!("Unsupported shell \"{other}\". Choose: bash, zsh, fish, powershell."),
    }
    Ok(())
}

#[inline(never)]
fn run_update(force: bool, open_page: bool) -> BoxFut {
    Box::pin(async move {
        if store::packaged() {
            println!("{}", store::UPDATE_NOTE);
            if open_page || std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                match store::open_store() {
                    Ok(()) => println!("Opened Microsoft Store for LS Code ({}).", store::STORE_WEB_URL),
                    Err(_) => println!("Open Microsoft Store at: {}", store::STORE_WEB_URL),
                }
            }
            return Ok(());
        }
        if open_page {
            let url = update::open_update_page(None)?;
            println!("Opened release page: {url}");
            return Ok(());
        }
        // The server may name a different download address; not being signed in is no obstacle.
        let remote = match auth::load_token() {
            Some(t) => Api::new(Some(t))?.config().await.ok(),
            None => None,
        };
        println!("Checking for a newer LS Code (you have {})...", api::VERSION);
        match update::run(remote.as_ref().and_then(|r| r.download_base.as_deref()), None).await? {
            update::Outcome::Current => {
                println!("You already have the newest version ({}).", api::VERSION);
                let status = daemon::inspect().await;
                if status.running && status.stale {
                    match daemon::restart(force, None).await {
                        Ok(daemon::RestartOutcome::Switched { from_version, to_version, stopped_blockers }) => {
                            println!(
                                "Switched background service from LS Code {from_version} to LS Code {to_version}{}.",
                                if stopped_blockers > 0 { format!(" ({stopped_blockers} active item(s) stopped/paused)") } else { String::new() }
                            );
                        }
                        Ok(daemon::RestartOutcome::Blocked { status }) => {
                            println!("\n{}", daemon::format_status_text(&status));
                            println!("\nRun  lscode daemon restart --force  (or  lscode update --force  ) to stop those tasks and switch now.");
                        }
                        _ => {}
                    }
                }
            }
            update::Outcome::Updated { path } => {
                let version = update::version_label(&path);
                println!("Updated LS Code{version} at {}.", path.display());
                let status = daemon::inspect().await;
                if status.running {
                    match daemon::restart(force, Some(&path)).await {
                        Ok(daemon::RestartOutcome::Switched { from_version, to_version, stopped_blockers }) => {
                            println!(
                                "Background service automatically switched from LS Code {from_version} to LS Code {to_version}{}.",
                                if stopped_blockers > 0 { format!(" ({stopped_blockers} active item(s) stopped/paused)") } else { String::new() }
                            );
                        }
                        Ok(daemon::RestartOutcome::Started { version: v }) => {
                            println!("Background service started (LS Code {v}).");
                        }
                        Ok(daemon::RestartOutcome::Blocked { status }) => {
                            println!("\nThe older background service (LS Code {}) was kept running so active work is not interrupted:", status.daemon_version);
                            for b in &status.blockers {
                                let detail = if b.detail.is_empty() { String::new() } else { format!(" — {}", b.detail) };
                                println!("  • {}{detail}", b.label);
                            }
                            println!("Run  lscode daemon restart --force  (or  lscode update --force  ) to stop those tasks and switch now.");
                        }
                        Err(e) => {
                            println!("Start lscode again to use the new version (background service handover deferred: {e}).");
                        }
                    }
                } else {
                    println!("Start lscode again to use it.");
                }
            }
        }
        Ok(())
    })
}

#[inline(never)]
fn run_acp(action: Option<String>) -> BoxFut {
    Box::pin(async move {
            match action.as_deref() {
                None => acp::serve().await,
                Some("login") => auth::login().await,
                Some(other) => bail!("lscode acp does not know \"{other}\". Editors start it as: lscode acp"),
            }
    })
}

#[inline(never)]
fn run_sound(name: Option<String>, save: Option<String>) -> BoxFut {
    Box::pin(async move {
            let wanted: Vec<sound::Cue> = match name.as_deref() {
                None => sound::Cue::ALL.to_vec(),
                Some(n) => vec![sound::Cue::ALL.into_iter().find(|c| c.name() == n.to_lowercase()).ok_or_else(|| anyhow!("There is no sound called \"{n}\". The sounds are: question, attention, done, failed."))?],
            };
            if let Some(file) = save {
                std::fs::write(&file, sound::wav(wanted[0]))?;
                println!("Saved the {} sound to {file}.", wanted[0].name());
                return Ok(());
            }
            for cue in wanted {
                println!("{:<10} {}", cue.name(), cue.about());
                if !sound::play(cue) {
                    bail!("This computer gave LS Code no way to play a sound.");
                }
                tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
            }
            Ok(())
    })
}

#[inline(never)]
fn run_whoami() -> BoxFut {
    Box::pin(async move {
            let (_, remote) = connect_config().await?;
            let team_note = remote.team.as_ref().map(|t| format!(" · team: {} ({})", t.name, t.role)).unwrap_or_default();
            println!("{} ({} plan){} on {}", remote.account.email, remote.account.plan.map(|p| p.name).unwrap_or_else(|| "no".into()), team_note, base_url());
            Ok(())
    })
}

#[inline(never)]
fn run_team(action: Option<String>, target: Option<String>) -> BoxFut {
    Box::pin(async move {
            let (api, remote) = connect_config().await?;
            match action.as_deref().unwrap_or("status").to_ascii_lowercase().as_str() {
                "status" | "list" | "ls" => {
                    if let Some(t) = &remote.team {
                        println!("Active workspace: Team \"{}\" ({}) · role: {}", t.name, t.id, t.role);
                        if !t.owner_plan_active {
                            println!("  Status: paused (team owner needs an active paid LessStrict plan)");
                        } else if t.is_paused {
                            println!("  Status: paused by team admin");
                        }
                        if let Some(d) = t.daily_limit_usd {
                            println!("  Daily spend:   ${:.2} / ${:.2}", t.today_cost_usd, d);
                        }
                        if let Some(m) = t.monthly_limit_usd {
                            println!("  Monthly spend: ${:.2} / ${:.2}", t.month_cost_usd, m);
                        }
                        if let Some(tok) = t.monthly_token_limit {
                            println!("  Monthly tokens: {} / {}", t.month_tokens, tok);
                        }
                        if !t.shared_providers.is_empty() {
                            let names = t.shared_providers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
                            println!("  Shared API keys: {names}");
                        }
                    } else {
                        println!("Active workspace: Personal ({})", remote.account.email);
                    }
                    if remote.teams.is_empty() {
                        println!("\nNo teams yet. Create or join a team at {}/dashboard/teams", base_url());
                    } else {
                        println!("\nYour teams:");
                        let active_id = remote.team.as_ref().map(|t| t.id.as_str());
                        for t in &remote.teams {
                            let mark = if active_id == Some(t.id.as_str()) { "*" } else { " " };
                            println!(" {mark} {}  ({})  role={}  members={}  shared_keys={}", t.name, t.id, t.role, t.member_count, t.provider_count);
                        }
                        println!("\nSwitch workspace: lscode team use <team-name-or-id | personal>");
                    }
                }
                "use" | "switch" => {
                    let wanted = target.as_deref().map(str::trim).unwrap_or("");
                    if wanted.is_empty() {
                        bail!("Specify a team name, team ID, or \"personal\". Example: lscode team use personal");
                    }
                    if matches!(wanted.to_ascii_lowercase().as_str(), "personal" | "none" | "off" | "me") {
                        api.set_active_team(None).await.map_err(api::into_anyhow)?;
                        println!("Switched to your Personal workspace.");
                    } else {
                        let low = wanted.to_ascii_lowercase();
                        let picked = remote
                            .teams
                            .iter()
                            .find(|t| t.id == wanted || t.name.eq_ignore_ascii_case(wanted) || t.name.to_ascii_lowercase().contains(&low))
                            .ok_or_else(|| anyhow::anyhow!("No team matching \"{wanted}\". Run `lscode team` to list your teams."))?;
                        api.set_active_team(Some(&picked.id)).await.map_err(api::into_anyhow)?;
                        println!("Switched active workspace to Team \"{}\" ({}).", picked.name, picked.role);
                    }
                }
                other => bail!("Unknown team action \"{other}\". Use: lscode team [status | use <name|id|personal>]"),
            }
            Ok(())
    })
}

#[inline(never)]
fn run_session_entry(cli: Cli) -> BoxFut {
    Box::pin(async move {
    // A model named on the command line is the user's word for this run, also over what a resumed session had.
    let asked_model = cli.model.clone();
    let is_bare = cli.bare;
    let is_safe = cli.safe_mode || cli.bare;
    let use_worktree = cli.worktree;
    let add_dirs = cli.add_dir;
    let usage_file = cli.usage_file;
    let fallback_models: Vec<String> = cli
        .fallback_model
        .map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    let tools_only: Option<Vec<String>> = cli.tools.and_then(|s| {
        let t = s.trim();
        if t.eq_ignore_ascii_case("default") { None }
        else if t.is_empty() { Some(Vec::new()) }
        else { Some(t.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()) }
    });
    let tools_auto_allow: Vec<String> = cli.allowed_tools.into_iter().flat_map(|s| s.split(',').map(|x| x.trim().to_string()).collect::<Vec<_>>()).filter(|x| !x.is_empty()).collect();
    let tools_deny: Vec<String> = cli.disallowed_tools.into_iter().flat_map(|s| s.split(',').map(|x| x.trim().to_string()).collect::<Vec<_>>()).filter(|x| !x.is_empty()).collect();
    let compact_tools = cli.compact_tools || cli.bare;
    let no_persist = cli.no_session_persistence;
    let sys_override = cli.system_prompt;
    let sys_append = cli.append_system_prompt;
    let autocompact_raw = cli.autocompact;
    let subagent_depth = cli.subagent_depth;
    // Said on the command line for this run: with --continue they also stand over what the saved session had.
    let (effort_given, budget_given) = (cli.effort.is_some(), cli.budget.is_some());
    let (mode, model, effort, short, budget, no_guard) = (cli.mode, cli.model, cli.effort, cli.short, cli.budget, cli.no_guard);
    // Worked out inside each branch, so that with -p a wrong --mode is reported the way the
    // script asked for (as a result object), not only as a line on standard error.
    let session_settings = move || -> Result<(Settings, std::path::PathBuf)> {
        let mut settings = if is_safe { Settings::default() } else { Settings::for_new_session() };
        if let Some(m) = &mode {
            settings.permission_mode = parse_mode(m)?;
        }
        if let Some(m) = model {
            settings.model_main = Some(m);
        }
        if let Some(e) = effort {
            let clean = e.trim().to_ascii_lowercase();
            settings.effort = if clean.is_empty() || matches!(clean.as_str(), "default" | "none" | "off") { None } else { Some(clean) };
        }
        if short {
            settings.short_replies = true;
        }
        if let Some(b) = budget {
            settings.task_budget_usd = Some(b);
        }
        if no_guard {
            settings.guard_off = true;
        }
        settings.fallback_models = fallback_models;
        settings.safe_mode = is_safe;
        settings.no_persist = no_persist;
        settings.compact_tools = compact_tools;
        settings.tools_only = tools_only;
        settings.tools_deny = tools_deny;
        settings.tools_auto_allow = tools_auto_allow;
        settings.system_prompt_override = sys_override;
        settings.system_prompt_append = sys_append;
        settings.subagent_max_depth = subagent_depth;
        if let Some(ac) = autocompact_raw {
            let t = ac.trim().to_ascii_lowercase();
            if !t.is_empty() && t != "auto" {
                let parsed: u64 = t.parse().map_err(|_| anyhow!("--autocompact expects \"auto\" or a token integer (got \"{ac}\")."))?;
                if parsed == 0 { bail!("--autocompact token threshold must be positive."); }
                settings.compact_at_tokens = Some(parsed);
            }
        }
        Ok((settings, std::env::current_dir()?))
    };

    match cli.print {
        Some(task) => {
            let format = Output::parse(cli.output.as_deref())?;
            let began = std::time::Instant::now();
            let goal = cli.goal;
            let usage_file_ref = usage_file.clone();
            let outcome = async {
                let (mut settings, mut cwd) = session_settings()?;
                let mut temp_tree: Option<worktree::Tree> = None;
                if use_worktree {
                    let snap = worktree::Base::prepare(&cwd).await.map_err(anyhow::Error::msg)?;
                    let t = worktree::Tree::create_from(&snap).await.map_err(anyhow::Error::msg)?;
                    cwd = t.cwd.clone();
                    temp_tree = Some(t);
                }
                let temp_refs = pilots::TempRefGuard::attach(&cwd, &add_dirs)?;
                for (i, dir) in add_dirs.iter().enumerate() {
                    let alias = format!("add-dir-{i}");
                    let note = format!("Additional read-only directory attached as reference `{alias}`: {}", dir.display());
                    settings.system_prompt_append = Some(match settings.system_prompt_append.take() {
                        Some(prev) => format!("{prev}\n{note}"),
                        None => note,
                    });
                }
                // A task piped in: lscode -p - < task.txt
                let task = if task.trim() == "-" { read_task()? } else { task };
                if task.trim().is_empty() {
                    bail!("There is no task. Give one after -p, or pipe one in with: lscode -p -");
                }
                let mut task=if let Some(name)=task.trim().strip_prefix("/run ") {
                    runbooks::render(&cwd,name,cli.input_json.as_deref()).map_err(anyhow::Error::msg)?
                } else {
                    if cli.input_json.is_some(){bail!("--input-json requires a /run NAME task.");}
                    task
                };
                let contract=cli.output_schema.as_deref().map(runbooks::schema).transpose().map_err(anyhow::Error::msg)?;
                if cli.validate_only {
                    println!("{}",serde_json::json!({"type":"preflight","ok":true,"schema_version":2,"capabilities":["runbook_inputs","output_schema","local_fence_repair"],"invoked":false}));
                    return Ok("done");
                }
                if let Some((schema,_))=&contract{
                    task.push_str(&format!("\nReturn only JSON matching this schema, without Markdown:\n{schema}"));
                }
                // Never launch unrelated subscription CLIs (e.g. kimi/claude/codex/gemini) in the
                // background during a headless `-p` run; also skip LessStrict cloud HTTP/keychain
                // lookups when `--bare`, `LSCODE_OFFLINE=1`, or `--model local:*` is requested so
                // local-only runs stay fast and never inject cloud-only tool schemas.
                let want_model = asked_model.as_deref().or(settings.model_main.as_deref());
                let skip_cloud = is_bare
                    || std::env::var_os("LSCODE_OFFLINE").is_some()
                    || want_model.is_some_and(local::is_local_id);
                let mut s = if skip_cloud {
                    connect_offline(!is_bare)?
                } else {
                    connect_with_options(false).await?
                };
                if let Some(kind) = want_model.filter(|m| !s.models.iter().any(|x| x.id == *m)).and_then(subscriptions::kind_of_model) {
                    subscriptions::detect_for_headless(kind).await;
                    subscriptions::extend(&mut s.models);
                }
                // A model of the user's own that was asked for by name and cannot be used: the run
                // stops here, instead of quietly doing the work on a model LessStrict bills.
                if let Some(m) = asked_model.as_deref().filter(|m| m.contains(':') && !s.models.iter().any(|x| x.id == *m)) {
                    if api::is_team_model_id(m) {
                        bail!("Team model {m} is not enabled in your active workspace. Run `lscode team` to check your active workspace.");
                    }
                    if subscriptions::is_subscription_id(m) {
                        bail!("{}", subscriptions::gone(m));
                    }
                    if local::is_local_id(m) {
                        bail!("{}", local::gone(m));
                    }
                    bail!("{}", providers::gone(m));
                }
                // --continue and --session: the task is added to a saved conversation. A session named
                // by its id that cannot be read ends the run here, before any work is done elsewhere.
                let carry = if cli.carry_on || cli.session.is_some() {
                    let id = match cli.session.as_deref().map(str::trim) {
                        Some(id) => {
                            let (dir, wanted) = (history::sessions_dir(), id.to_string());
                            tokio::task::spawn_blocking(move || history::load_in(&dir, &wanted).map(drop))
                                .await
                                .map_err(|e| anyhow!("The session could not be read: {e}"))?
                                .map_err(anyhow::Error::msg)?;
                            Some(id.to_string())
                        }
                        None => history::list(&cwd).first().map(|s| s.id.clone()),
                    };
                    Some(Carry {
                        id,
                        fork: cli.fork,
                        model: asked_model.clone(),
                        effort: effort_given.then(|| settings.effort.clone()),
                        budget: budget_given.then_some(settings.task_budget_usd),
                    })
                } else {
                    None
                };
                let res = headless(s, settings, cwd, task, goal, format, contract.map(|(_,v)|v), cli.repair_output, cli.metrics.as_deref(), usage_file_ref.as_deref(), carry).await;
                drop(temp_refs);
                if let Some(t) = temp_tree {
                    t.remove().await;
                }
                res
            }
            .await;
            let status = match outcome {
                Ok(status) => {
                    match status {
                        "stopped" => eprintln!("Stopped."),
                        "budget_reached" => eprintln!("Stopped at the budget."),
                        "failed" => eprintln!("The task did not finish."),
                        "steps_refused" => eprintln!("Some steps were refused, because nobody was there to say yes. See --mode and --no-guard in: lscode --help"),
                        _ => {}
                    }
                    status
                }
                // It never got as far as the task. A script that asked for JSON still gets its result object.
                Err(e) => {
                    let status = if e.downcast_ref::<NotSignedIn>().is_some() { "not_signed_in" } else { "failed" };
                    eprintln!("{e}");
                    if format != Output::Text {
                        let got = Gathered { errors: vec![e.to_string()], ..Default::default() };
                        put(&format!("{}\n", got.result(status, "", began.elapsed().as_secs_f64())));
                    }
                    if let Some(ref up) = usage_file {
                        let _ = std::fs::write(up, serde_json::to_string_pretty(&serde_json::json!({
                            "ok": false, "status": status, "error": e.to_string(),
                            "seconds": (began.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                            "cost_usd": 0.0, "input_tokens": 0, "output_tokens": 0, "cached_tokens": 0, "requests": 0,
                        })).unwrap_or_default());
                    }
                    status
                }
            };
            local::stop_managed_server();
            match exit_code(status) {
                0 => Ok(()),
                // The engine may still be busy stopping; the result is out, so this ends here.
                code => std::process::exit(code),
            }
        }
        None => {
            let (settings, cwd) = session_settings()?;
            let open = if cli.carry_on && cli.fork {
                tui::Open::LatestFork
            } else if cli.carry_on {
                tui::Open::Latest
            } else if cli.resume {
                tui::Open::Pick
            } else {
                tui::Open::Fresh
            };
            let res = Box::pin(tui::run(settings, cwd, None, open, asked_model)).await;
            local::stop_managed_server();
            res
        }
    }
    })
}

/// The most that `lscode -p -` reads from standard input.
const MAX_TASK: usize = 1024 * 1024;

/// The task for `lscode -p -`, read from standard input.
fn read_task() -> Result<String> {
    use std::io::{IsTerminal, Read};
    let stdin = std::io::stdin();
    // Nothing was piped in: without a word, this would look like it had frozen.
    if stdin.is_terminal() {
        eprintln!("Type the task, then press {} to send it.", if cfg!(windows) { "Ctrl+Z and then Enter" } else { "Ctrl+D" });
    }
    let mut bytes = Vec::new();
    stdin.lock().take(MAX_TASK as u64 + 1).read_to_end(&mut bytes)?;
    decode_task(&bytes)
}

/// Piped text as a task, whatever wrote it: plain UTF-8, UTF-8 with the mark Windows editors put
/// in front, or the UTF-16 that Windows PowerShell writes with `>`. Bytes that are no text at all
/// become the replacement sign instead of stopping the run.
fn decode_task(bytes: &[u8]) -> Result<String> {
    if bytes.len() > MAX_TASK {
        bail!("The task piped in is larger than 1 MB. Put the long material in a file and name that file in the task instead.");
    }
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| -> String {
        let units = rest.chunks_exact(2).map(|c| unit([c[0], c[1]]));
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, u16::from_le_bytes)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, u16::from_be_bytes)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    Ok(text.trim_start_matches('\u{FEFF}').to_string())
}

/// Writes to standard output and hands it on at once. False when nobody is reading any more
/// (`lscode -p ... | head -1`): the caller then ends quietly instead of failing loudly.
fn put(text: &str) -> bool {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes()).and_then(|_| out.flush()).is_ok()
}

/// What the program ends with for each way a `-p` run can end.
fn exit_code(status: &str) -> i32 {
    match status {
        "done" => 0,
        "steps_refused" => 2,
        "not_signed_in" => 3,
        "budget_reached" => 4,
        "stopped" => 130,
        _ => 1,
    }
}

/// How `lscode -p` prints what happened.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Output {
    /// The answer on standard output, the steps on standard error. For people.
    Text,
    /// One JSON object when the task ends. For scripts.
    Json,
    /// One JSON object per line as things happen, the last one being the result.
    StreamJson,
}

impl Output {
    fn parse(word: Option<&str>) -> Result<Output> {
        Ok(match word.map(str::to_lowercase).as_deref() {
            None | Some("text") => Output::Text,
            Some("json") => Output::Json,
            Some("stream-json" | "stream" | "jsonl") => Output::StreamJson,
            Some(other) => bail!("--output does not know \"{other}\". It takes text, json or stream-json."),
        })
    }
}

/// What a `-p` run gathers for its JSON result.
#[derive(Default)]
struct Gathered {
    checks: Vec<agent::Proof>,
    structured:Option<serde_json::Value>,
    /// What is being said right now: the words since the last step.
    answer: String,
    /// What was said before each run of steps, in order.
    texts: Vec<String>,
    steps: Vec<serde_json::Value>,
    errors: Vec<String>,
    refused: Vec<String>,
    usage: Option<agent::Totals>,
    judge: Option<bool>,
    /// The saved session this run became, as the engine reported it.
    session: String,
}

impl Gathered {
    /// A step is starting: what was said up to here is one finished piece of text.
    fn end_block(&mut self) {
        let said = self.answer.trim();
        if !said.is_empty() {
            self.texts.push(said.to_string());
        }
        self.answer.clear();
    }

    /// How the run ended, in the word the result carries. A task that ended normally but had steps
    /// refused did not do what was asked, and a script must be able to tell.
    fn status(&self, end: &TurnEnd) -> &'static str {
        match end {
            TurnEnd::Done if !self.refused.is_empty() => "steps_refused",
            TurnEnd::Done => "done",
            TurnEnd::Cancelled => "stopped",
            TurnEnd::BudgetReached => "budget_reached",
            TurnEnd::Failed => "failed",
        }
    }

    /// The result object: the same for json and as the last line of stream-json.
    ///
    /// `texts` is everything the model said, one entry per stretch between steps. `answer` is the
    /// last of them: normally what it said after its last step, and when it ran one more step
    /// after writing its answer, the answer it wrote before that step.
    fn result(&self, status: &str, model: &str, seconds: f64) -> serde_json::Value {
        let mut texts = self.texts.clone();
        if !self.answer.trim().is_empty() {
            texts.push(self.answer.trim().to_string());
        }
        let u = self.usage.clone().unwrap_or_default();
        let measured = u.measured();
        let session = Some(self.session.as_str()).filter(|s| !s.is_empty());
        serde_json::json!({
            "type": "result", "schema_version": 2, "role":"lead", "parent":null,
            "verification": self.checks,"structured": self.structured,
            "verified": agent::Proof::verified(status, &self.checks),
            "measured_usage": measured,
            "cache_write_tokens":u.cache_write_tokens,
            "usage_known":measured["usage_known"],
            "provider_value_usd":measured["cost_usd"],
            "summaries":{"completed":u.summaries_completed,"discarded":u.summaries_discarded,"used":u.summaries_used,"wait_ms":u.summary_wait_ms},
            "wallet_debit_usd": measured["wallet_debit_usd"],
            "quota_value_usd": measured["quota_value_usd"],
            "context_estimates":u.breakdown,
            "ok": status == "done",
            "status": status,
            "answer": texts.last().cloned().unwrap_or_default(),
            "texts": texts,
            "steps": self.steps,
            "refused": self.refused,
            "errors": self.errors,
            "judge_approved": self.judge,
            "model": model,
            "session_id": session,
            "seconds": (seconds * 10.0).round() / 10.0,
            "cost_usd": (u.value_usd * 1e6).round() / 1e6,
            "input_tokens": u.input_tokens,
            "output_tokens": u.output_tokens,
            "cached_tokens": u.cached_tokens,
            "requests": u.requests,
            "version": api::VERSION,
        })
    }
}

/// `lscode -p "task"`: no screen to ask on, so anything that would need a yes is refused unless the
/// mode already allows it. Returns the word for how it ended (see `exit_code`); by then the result
/// has been printed.
#[allow(clippy::too_many_arguments)]
/// What a -p run carries on with (--continue, --session): the saved session, and what the command
/// line said for this run that stands over the session's own settings.
struct Carry {
    /// None: --continue found no earlier session in this folder, so the task starts a new one.
    id: Option<String>,
    /// Branch off into a new session first; the saved one stays as it was.
    fork: bool,
    model: Option<String>,
    effort: Option<Option<String>>,
    budget: Option<Option<f64>>,
}

async fn headless(s: Startup, mut settings: Settings, cwd: std::path::PathBuf, task: String, goal: bool, format: Output, validator: Option<jsonschema::Validator>, repair:bool, metrics:Option<&std::path::Path>, usage_file:Option<&std::path::Path>, carry: Option<Carry>) -> Result<&'static str> {
    let text = format == Output::Text;
    // With json the steps still go to standard error, where a script's output is not; a stream has them as lines.
    let quiet = format == Output::StreamJson;
    macro_rules! say {
        ($($arg:tt)*) => { if !quiet { eprintln!($($arg)*); } };
    }
    let began = std::time::Instant::now();
    let mut got = Gathered::default();
    let mut model = settings.model_main.clone().unwrap_or_default();
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let folder = cwd.display().to_string();
    // One task and out: nothing could wake this session later. It was asked for at the command line.
    settings.one_shot = true;
    settings.cli_run = true;
    let (handle, mut events) = agent::spawn(EngineConfig { api: s.api, cwd, settings, remote: s.remote, models: s.models }).map_err(|e| anyhow!(e))?;
    // Ctrl+C once asks the task to stop, and the result then says "stopped". A second one ends
    // the run at once, for when stopping itself hangs (a command that will not die).
    let force = std::sync::Arc::new(tokio::sync::Notify::new());
    {
        let (h, force) = (handle.clone(), force.clone());
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_err() {
                return;
            }
            h.cancel();
            if !quiet {
                eprintln!("Stopping. Press Ctrl+C again to end at once.");
            }
            if tokio::signal::ctrl_c().await.is_ok() {
                force.notify_one();
            }
        });
    }
    // Carrying on: the saved conversation is taken back first, branched off with --fork (so the
    // original stays as it was), and then what the command line said for this run is applied to it.
    // The engine takes these one after another, all before the task.
    let mut no_earlier = false;
    if let Some(c) = &carry {
        match &c.id {
            Some(id) => {
                handle.send(Command::Resume(id.clone()));
                if c.fork {
                    handle.send(Command::Fork { index: None, label: None });
                }
                if let Some(m) = &c.model {
                    handle.send(Command::SetModel(m.clone()));
                }
                if let Some(e) = &c.effort {
                    handle.send(Command::SetEffort(e.clone()));
                }
                if let Some(b) = c.budget {
                    handle.send(Command::SetBudget(b));
                }
            }
            None => no_earlier = true,
        }
    }
    handle.send(if goal { Command::Goal(task) } else { Command::Submit(task) });
    // Until the task starts, what is said belongs to taking the session back: the first line of a
    // stream waits for it, so that it names the session the task is really added to, and the lines
    // said meanwhile follow it.
    let mut hold_open = carry.as_ref().is_some_and(|c| c.id.is_some());
    let mut held: Vec<serde_json::Value> = Vec::new();
    // A conversation shown again for screens (a fork does that) is not this run's work.
    let mut replaying = false;
    let mut wrote_text = false;
    let mut cost = 0.0;
    let mut first_text=None;
    let mut first_tool=None;
    let mut verification_started=None;
    let mut verification_ms=0u128;

    // Whoever reads the output has gone (`| head -1`): stop the work and end without a word.
    macro_rules! out {
        ($text:expr) => {
            if !put($text) {
                handle.cancel();
                std::process::exit(1);
            }
        };
    }
    macro_rules! line {
        ($value:expr) => {
            if format == Output::StreamJson {
                let mut item=$value;
                item["schema_version"]=serde_json::json!(2);
                item["elapsed_ms"]=serde_json::json!(began.elapsed().as_millis());
                item["role"]=serde_json::json!("lead");
                if hold_open {
                    held.push(item);
                } else {
                    out!(&format!("{}\n", item));
                }
            }
        };
    }
    // Prints the result and ends the run with the given word.
    macro_rules! finish {
        ($status:expr) => {{
            let mut status: &'static str = $status;
            if status=="done" && let Some(schema)=&validator {
                match runbooks::validate_answer(&got.answer,schema,repair){
                    Ok(v)=>{if text {out!(&format!("{v}\n"));}got.structured=Some(v);}
                    Err(e)=>{say!("{e}");got.errors.push(e);status="invalid_output";}
                }
            }
            if let Some(up) = usage_file {
                let u = got.usage.as_ref().cloned().unwrap_or_default().measured();
                let mut report = serde_json::json!({
                    "ok": status == "done",
                    "status": status,
                    "model": model,
                    "seconds": (began.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                    "steps": got.steps.len(),
                    "errors": got.errors,
                    "verified": agent::Proof::verified(status, &got.checks),
                });
                report.as_object_mut().unwrap().extend(u.as_object().unwrap().clone());
                if let Some(parent) = up.parent().filter(|p| !p.as_os_str().is_empty()) {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::write(up, serde_json::to_string_pretty(&report)?)?;
            }
            if let Some(path)=metrics{
                use std::io::Write;
                let usage=got.usage.as_ref().filter(|u|u.requests>0);
                let mut record=serde_json::json!({"schema_version":2,"version":api::VERSION,"status":status,"elapsed_ms":began.elapsed().as_millis(),
                    "role":"lead","parent":null,"model":model,"revision":got.checks.iter().map(|r|r.revision).max(),
                    "adapter":if subscriptions::uses_cli(&model) {"cli"}else if local::is_local_id(&model) {"local"}else {"native"},
                    "context_estimates":usage.and_then(|u|u.breakdown.as_ref()),
                    "verified":agent::Proof::verified(status, &got.checks),
                    "first_text_ms":first_text,"first_tool_ms":first_tool,"verification_ms":verification_ms,"steps":got.steps.len(),"refusals":got.refused.len(),
                    "checks":got.checks.iter().map(|r|(&r.id,r.revision,&r.status)).collect::<Vec<_>>()});
                let measured = got.usage.as_ref().cloned().unwrap_or_default().measured();
                record.as_object_mut().unwrap().extend(measured.as_object().unwrap().clone());
                writeln!(std::fs::OpenOptions::new().append(true).create(true).open(path)?,"{record}")?;
            }
            if wrote_text {
                out!("\n");
            }
            say!("(${cost:.4})");
            if !text {
                out!(&format!("{}\n", got.result(status, &model, began.elapsed().as_secs_f64())));
            }
            return Ok(status);
        }};
    }
    // The first line of a stream: what is running, where. The engine says so before anything else.
    let mut opened = false;
    macro_rules! open {
        () => {
            if !opened {
                // (Set also on the way out, where nothing reads it again.)
                #[allow(unused_assignments)]
                {
                    opened = true;
                }
                let session = Some(got.session.as_str()).filter(|s| !s.is_empty());
                line!(serde_json::json!({ "type": "start", "model": model, "session_id": session, "folder": folder, "version": api::VERSION }));
                for item in std::mem::take(&mut held) {
                    out!(&format!("{}\n", item));
                }
                if no_earlier {
                    let note = "There is no earlier session in this folder to continue, so this is a new one.";
                    say!("{note}");
                    line!(serde_json::json!({ "type": "notice", "text": note }));
                }
            }
        };
    }
    loop {
        let ev = tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => ev,
                None => break,
            },
            _ = force.notified() => {
                hold_open = false;
                open!();
                finish!("stopped")
            }
        };
        match &ev {
            Event::Cleared => {
                replaying = true;
                continue;
            }
            Event::Replayed { .. } => {
                replaying = false;
                continue;
            }
            Event::TurnStarted => {
                replaying = false;
                hold_open = false;
            }
            _ if replaying => continue,
            _ => {}
        }
        if !hold_open && !matches!(ev, Event::State(_)) {
            open!();
        }
        // The answer streams to stdout without a line end; anything else starts on a fresh line.
        if wrote_text && !matches!(ev, Event::Text(_) | Event::Reasoning(_) | Event::Usage(_) | Event::State(_) | Event::ToolProgress { .. }) {
            out!("\n");
            wrote_text = false;
        }
        match ev {
            Event::Text(t) => {
                first_text.get_or_insert(began.elapsed().as_millis());
                got.answer.push_str(&t);
                line!(serde_json::json!({ "type": "text", "text": t }));
                if text && validator.is_none() {
                    wrote_text = true;
                    out!(&t);
                }
            }
            Event::State(state) => {
                model = state.model;
                got.session = state.session;
                if !hold_open {
                    open!();
                }
            }
            Event::ToolStarted { id, summary, .. } => {
                first_tool.get_or_insert(began.elapsed().as_millis());
                if id.starts_with("verify-"){verification_started=Some(std::time::Instant::now());}
                say!("- {summary}");
                // What was said so far is one piece of text; the answer is the last such piece.
                got.end_block();
                line!(serde_json::json!({ "type": "step_started", "id": id, "step": summary }));
                names.insert(id, summary);
            }
            Event::ToolFinished { id, ok, output } => {
                // The engine's words for a refusal are written for someone at a screen. Here nobody was asked.
                if id.starts_with("verify-") && let Some(t)=verification_started.take(){verification_ms+=t.elapsed().as_millis();}
                let output = if !ok && output.trim() == "You said no." { "Refused: nobody was there to say yes.".to_string() } else { output };
                if !ok {
                    say!("  failed: {}", tools::clip(output.lines().next().unwrap_or(""), 200));
                }
                let step = names.remove(&id).unwrap_or_default();
                let mut entry = serde_json::json!({ "step": step, "ok": ok });
                if !ok {
                    entry["problem"] = serde_json::json!(tools::clip(&output, 2000));
                }
                let mut shown = entry.clone();
                shown["type"] = serde_json::json!("step_finished");
                shown["id"] = serde_json::json!(id);
                line!(shown);
                got.steps.push(entry);
            }
            Event::PermissionNeeded { id, summary, access, .. } => {
                got.refused.push(summary.clone());
                line!(serde_json::json!({ "type": "refused", "step": summary }));
                let how = match access {
                    Access::Shell => "allow commands with --mode full",
                    Access::Mcp => "allow MCP tools with --mode full",
                    Access::Server => "allow commands on servers with --mode full, or mark the server trusted with /server trust",
                    Access::Publish => "allow publishing with --mode full",
                    Access::Database => "allow database changes with --mode full",
                    Access::Channel => "allow outbound contacts as 'auto' with `lscode channels allow <ch> outbound <id> --mode auto` or in LS Code → Channels",
                    _ => "allow file changes with --mode auto-edit or --mode full",
                };
                // The guard holds in ask and auto-edit. Full access asks nothing, and --no-guard lets a guarded step through in the other modes.
                let how = if summary.contains("  ·  Careful: ") { "the guard holds this kind of step for a yes; --mode full asks nothing at all, and --no-guard switches the guard off for a run" } else { how };
                say!("- {summary}: refused. There is no screen to ask on; {how}.");
                handle.send(Command::Permission { id, decision: Decision::Deny });
            }
            Event::Question { id, question, .. } => {
                say!("- The AI asked: {question}\n  There is no screen to answer on, so it was told to decide itself.");
                line!(serde_json::json!({ "type": "question", "question": question }));
                handle.send(Command::Answer { id, text: "There is no way to answer here. Decide sensibly yourself and say what you decided.".to_string() });
            }
            Event::GoalReview { id, criteria } => {
                say!("Finished means all of these, checked by the judge:");
                for (i, c) in criteria.iter().enumerate() {
                    say!("  {}. {c}", i + 1);
                }
                line!(serde_json::json!({ "type": "finish_line", "criteria": criteria }));
                handle.send(Command::Permission { id, decision: Decision::Once });
            }
            Event::Judge { approved, round, text, from_report } => {
                say!("{} (round {round})", if approved { "Judge approved" } else if from_report { "Judge read the report: not finished yet" } else { "Judge: not finished yet" });
                for l in text.lines().filter(|l| !l.trim().is_empty()) {
                    say!("  {}", l.trim());
                }
                got.judge = Some(approved);
                line!(serde_json::json!({ "type": "judge", "approved": approved, "round": round, "text": text }));
            }
            Event::Notice(n) => {
                say!("{n}");
                line!(serde_json::json!({ "type": "notice", "text": n }));
            }
            Event::Error(e) => {
                say!("Error: {e}");
                line!(serde_json::json!({ "type": "error", "text": e }));
                got.errors.push(e);
            }
            Event::Usage(t) => {
                cost = t.value_usd;
                got.usage = Some(t);
            }
            Event::Verification(rows)=>{
                line!(serde_json::json!({"type":"verification","checks":rows}));
                got.checks=rows;
            }
            Event::TurnFinished(end) => finish!(got.status(&end)),
            _ => {}
        }
    }
    // The engine went away without saying how the task ended. That is a failure, and it is said
    // as one: a script waiting for the result must not be left with nothing and a 0.
    let gone = "LS Code stopped before the task finished.";
    say!("Error: {gone}");
    hold_open = false;
    open!();
    line!(serde_json::json!({ "type": "error", "text": gone }));
    got.errors.push(gone.to_string());
    finish!("failed")
}

async fn run_voice(action: Option<String>, value: Option<String>, as_json: bool) -> Result<()> {
    let op = action.unwrap_or_else(|| "status".to_string()).trim().to_ascii_lowercase();
    match op.as_str() {
        "status" => {
            let status = voice::ui_status_payload().await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                let cfg = &status["config"];
                println!("LS Code Voice (Jarvis / \"{}\")", cfg["wake_phrase"].as_str().unwrap_or("Hey LS"));
                println!("  Ready:        {}", if status["ready"].as_bool().unwrap_or(false) { "yes" } else { "no (add Gemini key or sign in to LessStrict)" });
                println!("  Voice:        {} ({})", cfg["voice_name"].as_str().unwrap_or("Aoede"), voice::resolve_voice(cfg["voice_name"].as_str().unwrap_or("Aoede")).gender);
                println!("  Live model:   {}", cfg["model"].as_str().unwrap_or("gemini-4-live"));
                println!("  TTS model:    {}", cfg["tts_model"].as_str().unwrap_or("gemini-3.8-flash-tts"));
                println!("  Wake word:    {} ({})", if cfg["wake_word_enabled"].as_bool().unwrap_or(false) { "on" } else { "off" }, cfg["wake_phrase"].as_str().unwrap_or("Hey LS"));
                println!("  Hotkey:       {}", cfg["hotkey"].as_str().unwrap_or("Ctrl+Shift+Space"));
                println!("  Auto-hide:    {}s silence", cfg["idle_hide_secs"].as_u64().unwrap_or(15));
                println!("  Personal key: {}", if status["has_byok_key"].as_bool().unwrap_or(false) { status["byok_key_preview"].as_str().unwrap_or("saved") } else { "not set" });
                if let Some(q) = status.get("lessstrict").filter(|v| !v.is_null()) {
                    println!(
                        "  LessStrict:   {:.1} / {} min used this month (overage ${:.2}/min)",
                        q["usedMinutes"].as_f64().unwrap_or(0.0),
                        q["includedMinutes"].as_u64().unwrap_or(0),
                        q["overageRateUsdPerMin"].as_f64().unwrap_or(0.08)
                    );
                }
            }
            Ok(())
        }
        "voices" => {
            let filter = value.as_deref().map(str::trim).unwrap_or("").to_ascii_lowercase();
            let list: Vec<&voice::VoiceOption> = voice::VOICES
                .iter()
                .filter(|v| filter.is_empty() || filter == "all" || v.gender.eq_ignore_ascii_case(&filter))
                .collect();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                for v in list {
                    let star = if v.recommended { " ★" } else { "" };
                    println!("{:<14} {:<6} {:<12} {}{}", v.name, v.gender, v.style, v.description, star);
                }
            }
            Ok(())
        }
        "test" => {
            let res = voice::test_voice_connection(value.as_deref()).await.map_err(|e| anyhow!(e))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("{}", res["message"].as_str().unwrap_or("OK"));
            }
            Ok(())
        }
        "set-voice" => {
            let raw = value.ok_or_else(|| anyhow!("Pass a voice name or gender, e.g. `lscode voice set-voice Charon` or `Aoede`."))?;
            let opt = voice::resolve_voice(&raw);
            voice::VoiceConfig::apply_patch(&serde_json::json!({ "voice_name": opt.id })).map_err(|e| anyhow!(e))?;
            println!("Voice set to {} ({}, {}).", opt.name, opt.gender, opt.style);
            Ok(())
        }
        "set-model" => {
            let raw = value.ok_or_else(|| anyhow!("Pass a Live model id, e.g. `lscode voice set-model gemini-4-live`."))?;
            voice::VoiceConfig::apply_patch(&serde_json::json!({ "model": raw })).map_err(|e| anyhow!(e))?;
            println!("Live voice model set to {raw}.");
            Ok(())
        }
        "set-wake" => {
            let raw = value.ok_or_else(|| anyhow!("Pass `on`, `off`, or a custom wake phrase (e.g. `lscode voice set-wake \"Hey LS\"`)."))?;
            let lower = raw.trim().to_ascii_lowercase();
            if lower == "on" {
                voice::VoiceConfig::apply_patch(&serde_json::json!({ "wake_word_enabled": true })).map_err(|e| anyhow!(e))?;
                println!("Offline wake-word listener enabled.");
            } else if lower == "off" {
                voice::VoiceConfig::apply_patch(&serde_json::json!({ "wake_word_enabled": false })).map_err(|e| anyhow!(e))?;
                println!("Offline wake-word listener disabled.");
            } else {
                voice::VoiceConfig::apply_patch(&serde_json::json!({ "wake_word_enabled": true, "wake_phrase": raw })).map_err(|e| anyhow!(e))?;
                println!("Wake phrase set to \"{raw}\" and enabled.");
            }
            Ok(())
        }
        "set-key" => {
            let key = value.ok_or_else(|| anyhow!("Pass your Gemini API key: `lscode voice set-key AIza...`"))?;
            voice::save_gemini_key(&key).map_err(|e| anyhow!(e))?;
            println!("Saved personal Gemini Voice API key securely ({}).", voice::mask_key(&key));
            Ok(())
        }
        "remove-key" => {
            voice::delete_gemini_key().map_err(|e| anyhow!(e))?;
            println!("Removed personal Gemini Voice API key.");
            Ok(())
        }
        other => bail!("Unknown `lscode voice` action '{other}'. Use: status | voices | test | set-voice | set-model | set-wake | set-key | remove-key"),
    }
}

#[cfg(test)]
mod print_tests {
    use super::*;

    #[test]
    fn picker_detects_replaced_subscription_models_and_capability_changes() {
        let model = |id: &str, vision: bool| -> ModelInfo {
            serde_json::from_value(serde_json::json!({ "id": id, "capabilities": { "vision": vision } })).unwrap()
        };
        let first = subscription_snapshot(&[model("sub:codex/first", false)]);
        assert_ne!(first, subscription_snapshot(&[model("sub:codex/second", false)]));
        assert_ne!(first, subscription_snapshot(&[model("sub:codex/first", true)]));
        assert_eq!(first, subscription_snapshot(&[model("cloud", true), model("sub:codex/first", false)]));
    }

    #[test]
    fn a_piped_task_is_read_whatever_wrote_it() {
        assert_eq!(decode_task(b"fix the tests\r\n").unwrap(), "fix the tests\r\n");
        // The mark some Windows editors put in front must not hide a command.
        assert_eq!(decode_task(b"\xEF\xBB\xBF/review 12").unwrap(), "/review 12");
        assert!(decode_task(b"\xEF\xBB\xBF").unwrap().trim().is_empty());
        // What Windows PowerShell writes with `>`: UTF-16 with its mark, and the other byte order.
        let le: Vec<u8> = [0xFF, 0xFE].into_iter().chain("/review é".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be: Vec<u8> = [0xFE, 0xFF].into_iter().chain("/review é".encode_utf16().flat_map(u16::to_be_bytes)).collect();
        assert_eq!(decode_task(&le).unwrap(), "/review é");
        assert_eq!(decode_task(&be).unwrap(), "/review é");
        // Bytes that are not text do not stop the run.
        assert_eq!(decode_task(b"caf\xE9").unwrap(), "caf\u{FFFD}");
        assert!(decode_task(&vec![b'a'; MAX_TASK]).is_ok());
        let said = decode_task(&vec![b'a'; MAX_TASK + 1]).unwrap_err().to_string();
        assert!(said.contains("larger than 1 MB"), "{said}");
    }

    #[test]
    fn the_result_says_how_it_ended_and_the_program_ends_to_match() {
        let mut got = Gathered::default();
        assert_eq!((got.status(&TurnEnd::Done), got.status(&TurnEnd::Cancelled), got.status(&TurnEnd::BudgetReached), got.status(&TurnEnd::Failed)), ("done", "stopped", "budget_reached", "failed"));
        assert_eq!(["done", "failed", "steps_refused", "not_signed_in", "budget_reached", "stopped", "anything else"].map(exit_code), [0, 1, 2, 3, 4, 130, 1]);
        // The answer is the last thing said, also when one more step came after it.
        got.answer.push_str("Looking at the code.");
        got.end_block();
        got.answer.push_str("  Here is the review: two problems.  ");
        got.end_block();
        got.end_block();
        let r = got.result("done", "m", 1.26);
        assert_eq!(r["answer"], "Here is the review: two problems.");
        assert_eq!(r["texts"], serde_json::json!(["Looking at the code.", "Here is the review: two problems."]));
        assert_eq!((r["ok"].as_bool(), r["seconds"].as_f64(), r["session_id"].is_null(), r["type"].as_str()), (Some(true), Some(1.3), true, Some("result")));
        got.answer.push_str("Done.");
        got.session = "s_1".into();
        assert_eq!(got.result("done", "m", 0.0)["answer"], "Done.");
        assert_eq!(got.result("done", "m", 0.0)["session_id"], "s_1");
        // A step nobody could say yes to: the task ended, but not as asked.
        got.refused.push("Run npm install".into());
        assert_eq!(got.status(&TurnEnd::Done), "steps_refused");
        let r = got.result(got.status(&TurnEnd::Done), "m", 0.0);
        assert_eq!((r["ok"].as_bool(), r["status"].as_str()), (Some(false), Some("steps_refused")));
        // A failure before the task began still has every field a script reads.
        let early = Gathered { errors: vec!["You are not signed in yet. Run: lscode login".into()], ..Default::default() }.result("not_signed_in", "", 0.0);
        assert_eq!((early["ok"].as_bool(), early["status"].as_str(), early["answer"].as_str(), early["errors"][0].as_str()), (Some(false), Some("not_signed_in"), Some(""), Some("You are not signed in yet. Run: lscode login")));
        for key in ["type", "ok", "status", "answer", "texts", "steps", "refused", "errors", "judge_approved", "model", "session_id", "seconds", "cost_usd", "input_tokens", "output_tokens", "cached_tokens", "requests", "version"] {
            assert!(early.get(key).is_some(), "{key}");
        }
        assert!(anyhow::Error::new(NotSignedIn("x")).downcast_ref::<NotSignedIn>().is_some());
    }

    #[test]
    fn mixed_metered_and_unknown_usage_preserves_legacy_fields_without_claiming_a_total() {
        let mut totals = agent::Totals { requests: 2, input_tokens: 15, output_tokens: 3, cached_tokens: 5, cache_write_tokens: 4,
            wallet_usd: 0.25, value_usd: 0.75, ..Default::default() };
        let normal = totals.measured();
        assert_eq!(normal["quota_value_usd"], 0.50);
        assert_eq!(normal["cache_write_tokens"], 4);
        totals.unmetered_requests = 1;
        let result = Gathered { usage: Some(totals), ..Default::default() }.result("done", "m", 0.0);
        assert_eq!(result["input_tokens"], 15);
        assert_eq!(result["measured_usage"]["unknown_requests"], 1);
        for key in ["cost_usd", "input_tokens", "output_tokens", "cached_tokens", "cache_write_tokens", "wallet_debit_usd", "quota_value_usd"] {
            assert!(result["measured_usage"].get(key).unwrap().is_null(), "{key}");
        }
        assert!(result["wallet_debit_usd"].is_null());
    }

    #[test]
    fn a_script_can_carry_on_a_session() {
        let parse = |args: &[&str]| Cli::try_parse_from(std::iter::once("lscode").chain(args.iter().copied()));
        // -p with --continue (the latest session here) or --session (one by its id), forked or not.
        let cli = parse(&["-p", "and now the docs", "--continue"]).unwrap();
        assert!(cli.carry_on && cli.session.is_none() && !cli.fork);
        let cli = parse(&["-p", "x", "-c", "--fork", "--mode", "full"]).unwrap();
        assert!(cli.carry_on && cli.fork);
        let cli = parse(&["-p", "x", "--session", "s_0123", "--fork"]).unwrap();
        assert_eq!(cli.session.as_deref(), Some("s_0123"));
        // The full-screen interface keeps its own: --continue, --continue --fork, --resume.
        assert!(parse(&["--continue", "--fork"]).is_ok());
        assert!(parse(&["--resume"]).is_ok());
        // What cannot go together is refused before anything runs.
        let refused = |args: &[&str]| parse(args).err().map(|e| e.to_string()).unwrap_or_else(|| panic!("{args:?} was taken"));
        assert!(refused(&["--session", "s_1"]).contains("--print"));
        assert!(refused(&["-p", "x", "--fork"]).contains("--fork"));
        assert!(refused(&["-p", "x", "--continue", "--session", "s_1"]).contains("cannot be used with"));
        assert!(refused(&["-p", "x", "--continue", "-w"]).contains("cannot be used with"));
        assert!(refused(&["--resume", "--continue"]).contains("cannot be used with"));
        // Asked with --validate-only, as a script checks whether this version can carry on at all.
        assert!(parse(&["-p", "x", "--continue", "--validate-only"]).is_ok());
    }

    #[test]
    fn cli_flags_and_subcommands_parse_with_full_ui_parity() {
        // Top-level --effort and --short work in headless -p mode
        let cli = Cli::try_parse_from(["lscode", "--model", "ls-coder", "--effort", "high", "--short", "-p", "hi"]).unwrap();
        assert_eq!(cli.model.as_deref(), Some("ls-coder"));
        assert_eq!(cli.effort.as_deref(), Some("high"));
        assert!(cli.short);
        assert_eq!(cli.print.as_deref(), Some("hi"));

        // Marketplace: search filters, install env/header/name, test, sources toggle
        let cli = Cli::try_parse_from(["lscode", "marketplace", "search", "mcp", "github", "--transport", "remote"]).unwrap();
        assert!(matches!(cli.command, Some(Sub::Marketplace { action: Some(MarketplaceAction::Search { ref kind, ref query, ref transport, .. }) }) if kind == "mcp" && query == "github" && transport == "remote"));

        let cli = Cli::try_parse_from([
            "lscode", "marketplace", "install", "mcp", "github", "--name", "gh",
            "-e", "GITHUB_TOKEN=abc", "-H", "X-Api=123", "--yes",
        ]).unwrap();
        match cli.command {
            Some(Sub::Marketplace { action: Some(MarketplaceAction::Install { kind, target, name, env, header, yes, .. }) }) => {
                assert_eq!((kind.as_str(), target.as_str(), name.as_deref(), yes), ("mcp", "github", Some("gh"), true));
                assert_eq!(parse_kv_pairs(&env, "--env").unwrap().get("GITHUB_TOKEN").map(String::as_str), Some("abc"));
                assert_eq!(parse_kv_pairs(&header, "--header").unwrap().get("X-Api").map(String::as_str), Some("123"));
            }
            _ => panic!("expected marketplace install"),
        }
        assert!(parse_kv_pairs(&["MISSING_EQUALS".to_string()], "--env").is_err());

        let cli = Cli::try_parse_from(["lscode", "marketplace", "test", "context7"]).unwrap();
        assert!(matches!(cli.command, Some(Sub::Marketplace { action: Some(MarketplaceAction::Test { ref name }) }) if name == "context7"));

        let cli = Cli::try_parse_from(["lscode", "marketplace", "sources", "disable", "official-plugins"]).unwrap();
        assert!(matches!(cli.command, Some(Sub::Marketplace { action: Some(MarketplaceAction::Sources { ref op, target: Some(ref t) }) }) if op == "disable" && t == "official-plugins"));

        // MCP: enable, disable, test
        assert!(matches!(Cli::try_parse_from(["lscode", "mcp", "test", "docs"]).unwrap().command, Some(Sub::Mcp { action: McpAction::Test { ref name } }) if name == "docs"));
        assert!(matches!(Cli::try_parse_from(["lscode", "mcp", "disable", "docs"]).unwrap().command, Some(Sub::Mcp { action: McpAction::Disable { ref name } }) if name == "docs"));
        assert!(matches!(Cli::try_parse_from(["lscode", "mcp", "enable", "docs"]).unwrap().command, Some(Sub::Mcp { action: McpAction::Enable { ref name } }) if name == "docs"));

        // Channels: connect, disconnect, pairs, allow, disallow, policy, webhooks, log
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "connect", "discord"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Connect { ref platform, .. }) }) if platform == "discord"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "disconnect", "whatsapp"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Disconnect { ref platform }) }) if platform == "whatsapp"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "pairs", "approve", "123456", "--outbound"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Pairs { ref op, id: Some(ref id), outbound: true }) }) if op == "approve" && id == "123456"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "allow", "whatsapp", "outbound", "+15551234567", "--mode", "auto", "--label", "Ops"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Allow { ref channel, ref list, ref mode, ref label, .. }) }) if channel == "whatsapp" && list == "outbound" && mode == "auto" && label == "Ops"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "policy", "whatsapp", "--dm", "pairing", "--outbound", "ask_first", "--limit", "15"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Policy { ref channel, dm: Some(ref dm), limit: Some(15), .. }) }) if channel == "whatsapp" && dm == "pairing"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "webhooks", "add", "alerts", "https://hooks.slack.com/x", "--ai"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Webhooks { ref op, ai: true, .. }) }) if op == "add"));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "log", "--limit", "10"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Log { limit: 10, clear: false }) })));
        assert!(matches!(Cli::try_parse_from(["lscode", "channels", "test", "whatsapp", "+15551234567", "Hi", "--file", "shot.png"]).unwrap().command, Some(Sub::Channels { action: Some(ChannelAction::Test { ref channel, file: Some(ref f), .. }) }) if channel == "whatsapp" && f == "shot.png"));

        // Local & Subscriptions parity
        assert!(matches!(Cli::try_parse_from(["lscode", "local", "unload"]).unwrap().command, Some(Sub::Local { action: Some(LocalAction::Unload { id: None }) })));
        // Background tasks: the words of the task need no quotes, and a bare `lscode bg` is the list.
        match Cli::try_parse_from(["lscode", "bg", "start", "--goal", "--hours", "2", "--mode", "auto-edit", "make", "the", "tests", "pass"]).unwrap().command {
            Some(Sub::Bg { action: Some(BgAction::Start { task, goal, hours, mode, budget, .. }) }) => {
                assert_eq!((task.join(" ").as_str(), goal, hours, mode.as_deref(), budget), ("make the tests pass", true, Some(2.0), Some("auto-edit"), None));
            }
            _ => panic!("bg start did not parse"),
        }
        assert!(matches!(Cli::try_parse_from(["lscode", "bg"]).unwrap().command, Some(Sub::Bg { action: None })));
        assert!(matches!(Cli::try_parse_from(["lscode", "bg", "pause", "bg0123abcd"]).unwrap().command, Some(Sub::Bg { action: Some(BgAction::Pause { ref id }) }) if id == "bg0123abcd"));
        assert!(Cli::try_parse_from(["lscode", "bg", "start"]).is_err(), "a task needs words");
        match Cli::try_parse_from(["lscode", "install", "--into", "a", "--into", "b", "--from", "x.exe"]).unwrap().command {
            Some(Sub::Install { into, from, app, status, rollback }) => {
                assert_eq!((into.len(), from.is_some(), app, status, rollback), (2, true, None, false, false));
            }
            _ => panic!("install did not parse"),
        }
        assert!(Cli::try_parse_from(["lscode", "install"]).is_err(), "install needs a folder");
        assert!(Cli::try_parse_from(["lscode", "install", "--into", "a", "--status", "--rollback"]).is_err());
        assert!(matches!(Cli::try_parse_from(["lscode", "local", "idle", "turn"]).unwrap().command, Some(Sub::Local { action: Some(LocalAction::Idle { value: Some(ref v) }) }) if v == "turn"));
        assert!(matches!(Cli::try_parse_from(["lscode", "local", "unload-on-switch", "on"]).unwrap().command, Some(Sub::Local { action: Some(LocalAction::UnloadOnSwitch { value: Some(ref v) }) }) if v == "on"));
        assert!(matches!(Cli::try_parse_from(["lscode", "local", "context", "local:ollama/qwen", "65536"]).unwrap().command, Some(Sub::Local { action: Some(LocalAction::Context { tokens: 65536, .. }) })));
        assert!(matches!(Cli::try_parse_from(["lscode", "subscriptions", "auto-connect", "off"]).unwrap().command, Some(Sub::Subscriptions { action: Some(SubAction::AutoConnect { mode: Some(ref m) }) }) if m == "off"));
        assert!(matches!(Cli::try_parse_from(["lscode", "app"]).unwrap().command, Some(Sub::App { path: None })));
        assert!(matches!(Cli::try_parse_from(["lscode", "app", "/tmp"]).unwrap().command, Some(Sub::App { path: Some(ref p) }) if p == std::path::Path::new("/tmp")));
    }

    #[test]
    fn run_future_stays_small_on_windows_stack() {
        let sz = std::mem::size_of_val(&run());
        assert!(sz < 16_384, "run() future is {sz} bytes — keep subcommands boxed so Windows debug builds never overflow the 1 MB stack!");
    }
}
