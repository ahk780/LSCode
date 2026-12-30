<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="packaging/brand/wordmark-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="packaging/brand/wordmark-light.svg">
  <img alt="LS Code" src="packaging/brand/wordmark-dark.svg" width="250">
</picture>

### Open-source AI coding agent for your desktop window and terminal — built in Rust.

**No account required.** Connect your existing AI subscriptions (Claude Code, Antigravity, Kimi Code, Codex, Gemini, Z.AI, Copilot, OpenCode), run local GPU models (Ollama, LM Studio, llama.cpp), bring your own API keys, or optionally sign in to LessStrict Cloud.  
Multi-agent Crews · 11 Two-Way Messaging Channels · Embeddable HTTP/SSE/JSON-RPC API & TypeScript/Python SDKs · Plugin Runtime & Unified Marketplace · Atomic `apply_patch` · BM25+ Memory & Self-Improving Skills · HMAC Webhook Workflows · Mandatory Auto-Verification & Background Compaction

<p>
  <a href="https://github.com/ahk780/LSCode/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-orange.svg?style=flat-square" alt="License: Apache-2.0"></a>
  <a href="https://github.com/ahk780/LSCode/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/ahk780/LSCode/ci.yml?branch=main&style=flat-square&label=CI" alt="CI"></a>
  <a href="https://github.com/ahk780/LSCode/releases"><img src="https://img.shields.io/github/v/release/ahk780/LSCode?style=flat-square&color=blue" alt="Latest Release"></a>
  <a href="https://apps.microsoft.com/detail/9N17VM1CXMHM"><img src="https://img.shields.io/badge/Microsoft_Store-Windows_10%2F11-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Microsoft Store"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Edition_2024-DEA584?style=flat-square&logo=rust&logoColor=black" alt="Rust Edition 2024"></a>
  <a href="https://github.com/ahk780/LSCode/stargazers"><img src="https://img.shields.io/github/stars/ahk780/LSCode?style=flat-square&color=yellow" alt="GitHub Stars"></a>
</p>

<p>
  <a href="#quick-start">Quick Start</a> •
  <a href="#why-ls-code">Why LS Code</a> •
  <a href="#messaging-channels--mobile-cockpit">Channels</a> •
  <a href="#unified-marketplace-mcps-skills--plugins">Marketplace</a> •
  <a href="#connected-ai-subscriptions">Subscriptions</a> •
  <a href="#local-ai-models--gpu-memory-management">Local Models</a> •
  <a href="#bring-your-own-keys-byok">BYOK</a> •
  <a href="#lessstrict-teams">Teams</a> •
  <a href="#autonomous-multi-agent-crews">Crews</a> •
  <a href="#commands--shortcuts">Commands</a> •
  <a href="#architecture">Architecture</a> •
  <a href="#license">License</a>
</p>

<br>

<img src="packaging/brand/ad-hero-16x9.png" alt="LS Code — Desktop workbench and native terminal AI coding agent" width="100%">

</div>

---

**LS Code** is a fast, native, open-source AI coding agent written in **Rust**. It runs as both a full-screen **terminal TUI** (`lscode`) and a native **Desktop Studio window** (`lscode app`), sharing the same sessions, settings, and background daemon across projects.

Describe a task in plain language and LS Code reads your repository, plans steps, edits files with inspectable diffs, runs builds and tests, automates a real browser, delegates work to parallel subagents or autonomous multi-agent **Crews**, and checks its own work against acceptance criteria before calling a job done.

---

## Quick Start

### Install

**Windows (PowerShell):**
```powershell
irm https://lessstrict.com/install | iex
```
Or install the signed Windows desktop + CLI package directly from the **[Microsoft Store](https://apps.microsoft.com/detail/9N17VM1CXMHM)**.

**macOS & Linux:**
```bash
curl -fsSL https://lessstrict.com/install | sh
```

**Build from Source (Rust stable, edition 2024):**
```bash
git clone https://github.com/ahk780/LSCode.git
cd LSCode
cargo build --release --locked
```
Compiled binaries land in `target/release/lscode` (and `target/release/lscode-app.exe` on Windows).

### Start Coding (No Account Required)

Launch straight into LS Code — any installed subscription CLI, local GPU runtime, or BYOK key works immediately without creating an account:

```bash
cd your-project
lscode                              # Launch interactive terminal TUI
lscode app                          # Open the native Desktop Studio window
lscode subscriptions status         # Auto-detect Claude Code, Antigravity, Kimi, Codex, Gemini, Z.AI, Copilot, OpenCode
lscode -p "fix failing tests"       # Single headless run (scripts & CI)
lscode -p "ship auth flow" --goal   # Keep iterating until a separate judge verifies every criterion
lscode login                        # Optional: sign in to LessStrict for hosted cloud models, free offers, Remote Control & /deploy
```

---

## Why LS Code?

Most coding agents force a choice between a bare CLI or a heavy Electron app, or lock you into a single cloud provider. LS Code packs a complete engineering workbench into a single native Rust binary.

| Capability | What LS Code Gives You |
|---|---|
| **Desktop Studio + Native TUI** | Switch seamlessly between the native Desktop window (`lscode app`) and Ratatui terminal UI (`lscode`) — shared sessions, shared background daemon, zero Electron bloat, unified Model + Effort picker, Repeat Prompt & Short Replies, inline PDF/video/audio/image viewers, message edit & delete with live context cleanup, **no account required**. |
| **11 Two-Way Channels + Mobile Cockpit** | Code and steer LS Code from **WhatsApp (QR / Pairing Code / Cloud API), Telegram, Discord, Slack, Matrix, Mattermost, Signal, Microsoft Teams, Google Chat, IRC (TLS/TCP), and Zulip**, plus **6 outbound webhook platforms** — with photos, auto-transcribed voice notes, 15 MB file exchange, live-edited progress cards, instant `👀` receipt reactions, quoted replies, follow-up queuing, persistent sessions, strict inbound/outbound firewall, and `/diff`, `/undo`, `/crew`, `/schedule`. |
| **Embeddable HTTP/SSE/JSON-RPC API & SDKs** | Run `lscode serve` for a local OpenAPI 3.1 HTTP/1.1 + SSE + JSON-RPC 2.0 server with bearer auth, plus zero-dependency **TypeScript/JS** (`sdk/typescript/`) and **Python** (`sdk/python/`) SDKs to automate sessions, BM25 memory, skills, plugins, and webhooks from your own apps. |
| **Plugin Runtime & Unified Marketplace** | Extend LS Code with `lscode-plugin.json` plugins (lifecycle hooks `before_tool`/`after_tool`/`before_prompt`/`on_turn_end`/`on_compact`, custom `plugin__` tools, and custom slash commands with explicit project trust gating), plus browse, security-scan, install, and test **Official MCP Registry** servers, **Agent Skills (`skills.sh`)**, and **Open Plugin Directories** with Unicode/injection/SSRF protection. |
| **Atomic Patching, LSP & Auto-Verification** | Multi-file atomic `apply_patch` (Create, Move, Delete, Multi-hunk Edit with fuzzy fallback, CRLF preservation, secret guard, and automatic rollback), live **LSP diagnostics** (`rust-analyzer`, `vtsls`/`typescript-language-server`, `pyright`, `gopls`, `clangd`), and **mandatory executable completion checks** (auto-running LSP & build/test checks before accepting code edits as finished). |
| **BM25+ Memory, Self-Improving Skills & Background Compaction** | Three-tier persistent memory (`project`, `personal`, `user`) with persistent **BM25+ full-text search** (`#tags`, importance, recency/access scoring), automatic **memory curation & near-duplicate merging** (CLI, REST, UI), automatic **skill health audits & atomic consolidation**, and **speculative background context compaction** that pre-warms summaries before hitting context limits. |
| **HMAC Webhook Workflows, Schedules & Persistent Background Tasks** | Trigger autonomous agent runs from **GitHub, Stripe, Sentry, or custom webhooks** (`lscode workflows` + `POST /v1/webhooks/:slug`) with `ring::hmac` SHA-256 verification and deduplication; run cron schedules with **in-place edits, zero-token script watchdogs, `max_runs`, and global pause/resume** (`lscode schedule`); and launch **persistent background tasks** (`lscode bg`) that outlive the window, terminal, and daemon with automatic restart recovery. |
| **Connected AI Subscriptions** | Auto-detect and use your existing **Claude Code, Google Antigravity, Kimi Code (with video + 1M context), OpenAI Codex, Gemini CLI, Z.AI GLM Coding Plan, GitHub Copilot, and OpenCode** subscriptions with dynamic model discovery, reasoning efforts, live quota, and video/audio capabilities. |
| **Local GPU Models + Auto-Unload** | Native **Ollama** (`/api/chat` with `num_ctx` & `<think>`), **LM Studio**, and built-in **`llama.cpp` GGUF runner** — with hardware fit badges, resumable Hugging Face downloads, live `tok/s` benchmarks, configurable **idle auto-unload**, unload-on-switch, and one-click **Unload GPU**. |
| **Private BYOK Providers** | Connect **OpenAI, Anthropic, Google Gemini, xAI, DeepSeek, Mistral, Groq, OpenRouter**, or any OpenAI-compatible server. API keys stay strictly in your OS keychain; requests go directly to your provider; transcripts stay on your machine. |
| **Autonomous Multi-Agent Crews** | Orchestrate teams of specialized agents passing items across a Kanban stage board — rich searchable per-robot model picker (with pinned favorites, subscription CLIs via built-in board bridge, local GPU, Team, BYOK & Cloud), human approval gates, non-stop execution, live animated mission control, and mobile Crew alerts & approvals. |
| **Goal Mode, Repeat Prompt & Short Replies** | Run `--goal` or `/goal` with an independent read-only **judge model**, live **collapsible per-criterion checklist** (with filters, evidence, stagnation guard & pause reasons), structured **Judge verdict cards** with Markdown copy, arm `/repeat` to keep iterating automatically after each turn, or toggle `/short` for concise mobile-friendly replies. |
| **Inline Media, PDFs & Deliverables** | When the AI creates PDFs, videos, audio, images, or reports, LS Code renders rich inline cards showing both the exact filename and full folder location — with embedded PDF slide viewing, streaming video/audio playback, fullscreen zoom lightbox, Quick View, compact referenced-files dropdown, one-click Open, Show in folder, and Copy path. |
| **Workspace Diffs, Edit/Delete & Rewind** | Live Git status, unified & split diff viewer, `@` fuzzy file mentions, inline message **Edit** (desktop & full multi-line TUI `/edit`) & **Delete** (prune turns from live LLM context), automatic pre-turn checkpoints, and instant `/undo`, `/rewind` & `/redo`. |
| **Real Browser Automation** | Drives your own Chrome (with your existing logins) or an isolated LS Code browser window in background tabs, with a live visual pointer when you watch — never hijacking your mouse or keyboard. |
| **Safety You Control** | Four explicit permission modes (`ask`, `auto-edit`, `plan`, `full`), a hardened destructive-command **Guard** (blocking DB-wipe commands like `db:wipe`, `prisma --accept-data-loss`, `manage.py flush`, `migrate:refresh`, `schema:drop`), outbound channel contact firewall, and an enhanced **Secret Firewall** redacting cloud/API/config credentials before the model ever sees them. |

---

## Visual Tour

<table>
  <tr>
    <td width="50%">
      <img src="packaging/store/screenshots/02-see-the-progress.png" alt="Live task plan and progress in LS Code Desktop Studio">
      <p align="center"><sub><b>Desktop Studio:</b> Live step plan, inspectable diffs, and mid-turn steering</sub></p>
    </td>
    <td width="50%">
      <img src="packaging/store/screenshots/05-a-crew-at-work.png" alt="Autonomous multi-agent Crews board in LS Code">
      <p align="center"><sub><b>Crews:</b> Multi-agent robots handing items across stages with approval gates</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="packaging/store/screenshots/08-goal-mode-with-a-judge.png" alt="Goal mode verified by an independent judge model">
      <p align="center"><sub><b>Goal Mode:</b> Independent read-only judge verifies every requirement</sub></p>
    </td>
    <td width="50%">
      <img src="packaging/store/screenshots/09-works-in-your-browser.png" alt="Built-in browser automation with visual pointer">
      <p align="center"><sub><b>Browser Control:</b> Background tabs or watched tabs with a live AI pointer</sub></p>
    </td>
  </tr>
</table>

---

## Messaging Channels & Mobile Cockpit

Turn **WhatsApp, Telegram, Discord, Slack, Matrix, Mattermost, Signal, Microsoft Teams, Google Chat, IRC, or Zulip** into a full remote coding cockpit running directly from your computer. All credentials stay in your OS keychain.

| Platform | Connection | Rich Capabilities |
|---|---|---|
| **WhatsApp** | Live QR Scan, 8-Digit Phone Pairing Code (auto-discovers Node 20+ via PATH/NVM/fnm/Volta/Scoop), or Meta Cloud API | Self-chat ("Message Yourself"), photos, voice STT, 15 MB files, live-edited progress cards, `👀` reactions, quoted replies, Markdown formatting, read receipts & typing |
| **Telegram** | BotFather long-polling | Native `/` slash-command menu (`setMyCommands`), inline approval buttons, HTML code blocks, photos/voice/files, live progress cards, `👀` reactions, quoted replies |
| **Discord** | Gateway v10 WebSocket | ActionRow approval buttons, auto-threaded guild replies, attachments + voice STT, live-edited progress cards, `👀` reactions, quoted replies, outbound file uploads |
| **Slack** | Socket Mode WebSocket | Block Kit approval buttons, threaded replies, `file_share` screenshots & attachments + voice STT, live-edited progress cards, `👀` reactions, external file uploads |
| **Matrix** | Client-Server API v3 `/sync` | Authenticated media v1.11 + v3 upload/download, voice STT, typing indicators, `m.replace` live progress cards, authorized room auto-join |
| **Mattermost** | WebSocket + REST v4 | Threaded replies, inbound & outbound file attachments + voice STT, typing indicators, live-edited progress cards |
| **Signal** | Local `signal-cli-rest-api` | Note-to-Self + groups, inbound & outbound attachments (`base64_attachments`) + voice STT, quoted replies |
| **Microsoft Teams** | Outgoing Webhook (HMAC-SHA256) + Incoming/Workflow Webhook | Two-way verified Teams replies + rich Adaptive Cards via `POST /v1/channels/teams/events` |
| **Google Chat** | Google Chat App HTTP Endpoint + Space Webhooks | Two-way Workspace App & Space bot via `POST /v1/channels/gchat/events` with token verification |
| **IRC** | Native TLS/TCP IRCv3 (`rustls` + `webpki-roots`) | Libera.Chat, OFTC, and private servers with auto-join channels, NickServ/PASS auth, and DM/channel policies |
| **Zulip** | Real-time `/api/v1/register` + `/api/v1/events` long-polling | Stream/topic threaded replies and direct messages with full inbound/outbound firewall |
| **Webhooks** | Outbound HTTP POST | Native Adaptive Cards / rich payloads for **Microsoft Teams, Google Chat, Slack, Discord, ntfy**, and generic JSON |

- **Inbound & Outbound Contact Firewall:** Control exactly who can message your agent (`self_only`, `pairing` with 6-digit approval queue, `allowlist`, or `open`), restrict groups to `@mention` or trigger prefixes, grant explicit private-DM **Owner** roles, and enforce an outbound contact allowlist with daily limits, quiet hours, and **mandatory confirmation whenever the AI attaches a file**.
- **Full Mobile Cockpit & Persistence:** Every peer's `/cd` folder, `/model`, `/effort`, `/short`, `/mode`, and last conversation persist across daemon restarts (`~/.lscode/channels-peers.json`) and auto-resume seamlessly. Messages sent mid-task queue automatically; long code blocks split with balanced ` ``` ` fences; Crew & Schedule alerts route to any alert-enabled channel.
- **Chat Commands:** `/model`, `/effort`, `/mode`, `/cd`, `/pwd`, `/diff`, `/sessions`, `/use`, `/resume`, `/rename`, `/short`, `/repeat`, `/goal`, `/undo`, `/rewind`, `/compact`, `/crew`, `/schedule`, `/cost`, `/status`, `/stop`, `/help`.

```bash
lscode channels                              # Show live status, Voice STT backend, and Node.js version
lscode channels doctor                       # Full health check (daemon, Node 20+, STT, secrets, media cache)
lscode channels whatsapp pair                # Scan WhatsApp QR right in your terminal (or --phone +15551234567)
lscode channels connect telegram             # Connect Telegram, discord, slack, matrix, mattermost, signal, whatsapp-cloud
lscode channels test whatsapp +15551234567 "Build ready!" --file shot.png
```

---

## Unified Marketplace (MCPs, Skills & Plugins)

Browse, inspect, security-scan, and manage extensions from one unified **Marketplace** across Desktop Studio, TUI (`/marketplace`), and CLI (`lscode marketplace`):

- **Three Live Registries:** Search the **Official MCP Registry** (stdio & remote HTTPS/OAuth servers with per-tool toggles), **Agent Skills (`skills.sh` / `SKILL.md`)**, and **Open Plugin Directories (`marketplace.json`)** plus your own custom HTTPS marketplace sources.
- **Security-First Inspection Before Every Install:** Every skill, command, agent, and MCP spec is scanned before writing to disk for hidden invisible/BiDi Unicode characters, prompt-override phrases, piped shell commands, and credential references.
- **Hardened Execution & SSRF Protection:** Plugin `hooks/` and `scripts/` directories are never auto-executed (disclosed and skipped), local `command` plugins are refused, and remote fetches enforce strict HTTPS + full IPv4/IPv6/CGNAT & per-hop redirect SSRF validation.

```bash
lscode marketplace search "postgres" --type mcp
lscode marketplace install mcp <registry-id> --name postgres -e DATABASE_URL=...
lscode marketplace sources list | add <https-url-or-owner/repo>
```

---

## Connected AI Subscriptions

Already paying for an AI coding plan? Use it inside LS Code's Desktop Studio, TUI, and Crews at **$0 extra cost** — LS Code automatically detects installed official CLIs and queries live models, capabilities, flags, and quotas dynamically (zero hardcoded model lock-in).

| Subscription | Auto-Detected Tool | Capabilities |
|---|---|---|
| **Claude Code** (Anthropic Pro / Max) | `claude` CLI | Streaming, thinking, reasoning efforts, native `--resume` |
| **Google Antigravity** (Google AI) | `agy` CLI & Desktop UI | Dynamic `agy models`, live `agy usage` quota, efforts, vision & video |
| **Kimi Code** (Moonshot AI) | `kimi` CLI | Dynamic `kimi provider list`, **video + vision**, 1M context, efforts |
| **ChatGPT / OpenAI Codex** | Standalone `codex` CLI or the CLI bundled with ChatGPT or Codex Desktop | Reasoning efforts, live JSONL streaming, session resume |
| **Google AI / Gemini CLI** | `gemini` CLI | Multimodal **video, audio & vision**, native session resume |
| **Z.AI GLM Coding Plan** | Direct API (Global & China) | Dynamic `/models`, API key stored strictly in your OS keychain |
| **GitHub Copilot** | `copilot` CLI | Live streaming & tool execution via your Copilot plan |
| **OpenCode** | `opencode` CLI | Dynamic `opencode models` across all configured OpenCode providers |

LS Code looks for the official CLI and checks its sign-in status or local account metadata. A browser login alone cannot connect a provider. For ChatGPT, LS Code also checks the bundled CLI on Linux, macOS, and Windows. If your desktop app ships without it, install the standalone Codex CLI and run `codex login`.

After installing or signing in, choose **Settings → Subscriptions → Scan now** or run `lscode subscriptions status`. For a custom installation, run `lscode subscriptions path codex "/absolute/path/to/codex"` with the CLI executable. Run `lscode subscriptions test codex` to send a short live test through your account.

LS Code delegates turns to each official installed CLI and never reads, copies, or uploads OAuth tokens from any third-party tool.

```bash
lscode subscriptions status         # Auto-detect installed subscriptions, models, and live quota
lscode subscriptions enable claude  # Enable or disable a connected subscription
```

---

## Local AI Models & GPU Memory Management

LS Code treats local open-weight models as first-class citizens — zero extra proxy setup required.

- **Auto-discovery:** Detects models already installed in **LM Studio**, **Ollama**, **Jan**, **GPT4All**, `~/.lscode/models`, or any custom GGUF folder you add.
- **Hardware fit scoring:** Measures your GPU VRAM / unified memory, system RAM, and CPU threads to badge every local or Hugging Face GGUF quantization (`Great fit · GPU`, `Good fit`, `Tight`, `Too large`).
- **Native streaming & thinking:** Uses Ollama's native `/api/chat` with explicit `options.num_ctx`, live `<think>` reasoning streams, and reliable tool-call parsing.
- **Built-in speed benchmarking:** Run a live 1-turn speed probe (`Test`) inside Settings to measure real **tokens/sec** and **time-to-first-token (TTFT)**.
- **Automatic GPU & RAM unloading:** Never leave VRAM pinned after a task finishes:
  - **Idle auto-unload TTL:** Choose `After each turn`, `After 5 min` (default), `After 10 min`, `After 30 min`, or `Never` — enforced across built-in `llama-server`, Ollama (`keep_alive`), and LM Studio (`lms unload`).
  - **Unload on model switch:** Automatically frees VRAM when switching to another local, BYOK, or cloud model.
  - **One-click eject everywhere:** Click **Unload GPU** directly in the Model Picker, the Context/Usage popover, Settings → Local models (**Unload all now**), Command Palette (`Ctrl+K`), or run `/unload`.

```bash
lscode local hardware               # Inspect GPU VRAM, system RAM, and CPU threads
lscode local scan                   # Scan LM Studio, Ollama, and GGUF folders
lscode local search "qwen3"         # Search Hugging Face GGUF releases with device-fit badges
```

---

## Bring Your Own Keys (BYOK)

Connect any supported provider with your own API key (or one-click OAuth for OpenRouter):

| Providers | Protocol | Billing & Privacy |
|---|---|---|
| OpenAI, Google Gemini, xAI, DeepSeek, Mistral, Groq, OpenRouter, Custom | OpenAI Chat Completions | Direct connection to your provider; billed by your provider |
| Anthropic | Native Messages API (with extended thinking) | Direct connection to Anthropic; billed by Anthropic |

**Privacy by design:**
- Every personal API key is stored exclusively in your **operating system keychain** (Windows Credential Manager, macOS Keychain, or Linux Secret Service) and pinned to its provider base URL.
- Personal BYOK requests travel **directly from your computer to your chosen provider** — never sent to LessStrict.
- **Opt-in Team API key sharing (paid plans):** If you are a paid-plan **LessStrict Team** owner/admin and explicitly accept the server-storage confirmation alert, you may optionally share an official API key (Anthropic, OpenAI, Google Gemini, OpenRouter, Z.AI GLM, etc.) with your team. The key is encrypted at rest (`AES-256-GCM`) on LessStrict servers and proxied under your team's budgets and usage logs without exposing the raw key to members, and can be revoked and deleted at any time.

```bash
lscode providers add anthropic      # Prompts securely for API key (never passed as CLI arg)
lscode providers login              # One-click OpenRouter OAuth sign-in
lscode providers list               # Show connected providers and active models
```

---

## LessStrict Teams

Paid LessStrict plans include **Team workspaces** so engineering teams can collaborate cleanly inside LS Code and web chat:

- **Shared plan & optional wallet fallback:** Invite teammates by email or one-time link (`OWNER`, `ADMIN`, `MEMBER`) and let members switch between **Personal** and **Team** workspaces from the Account menu, Settings → **Team & workspaces**, or `lscode team`.
- **Granular model allowlists & hard caps:** Set team-wide default models or per-member overrides, plus daily USD, monthly USD, and monthly token ceilings enforced server-side before every request.
- **Optional encrypted team API keys (explicit consent):** Paid-plan owners/admins can opt in to share official developer API keys (from **Your own models** or **Z.AI GLM Coding Plan**) after confirming a clear server-storage notice. Local CLI subscriptions (Claude Code, Antigravity, Gemini CLI, Codex, Kimi, Copilot, OpenCode) remain strictly on-device.
- **Real-time analytics & audit logs:** Monitor per-member spend, token usage, model breakdowns, searchable request logs, governance audit events, and CSV exports on `https://lessstrict.com/dashboard/teams`.

```bash
lscode team                         # Show active workspace, team budgets, and joined teams
lscode team use "Engineering"       # Switch active workspace to a team
lscode team use personal            # Switch back to your Personal workspace
```

---

## Autonomous Multi-Agent Crews

For ongoing work that doesn't fit a single prompt — keeping tests green, triaging bugs, auditing docs, or monitoring research lists — set up a **Crew**:

- **Stage board (`found → verified → fixed → merged`):** Each robot takes items from one stage, writes structured notes and fields on the item, and hands it to the next stage.
- **Per-robot models & permissions:** Assign a fast model to a Scout (`look` mode), a flagship coder to a Fixer (`edit` mode), and a reasoning model to a Reviewer.
- **Human-in-the-loop gates:** Mark any stage as **"Needs my OK"** so items wait for your one-click approval before moving forward.
- **Safe concurrency:** Two file-editing robots never touch the same folder simultaneously; daily spending limits and failure brakes keep runs bounded, with an optional **Non-stop** toggle when you want continuous execution.

---

## MCP Servers, Skills, Editor ACP & CI Reviews

- **Model Context Protocol (MCP):** Built-in catalog (`Context7`, `Playwright`, `Chrome DevTools`, `GitHub`, `sequential-thinking`, `Firecrawl`, `Semgrep`) plus thousands more via the **Unified Marketplace** (`stdio` or remote HTTP/OAuth). Toggle individual tools on/off per server to keep token overhead minimal.
- **Skills & Project Rules:** Automatically reads `LSCODE.md`, `AGENTS.md`, or `CLAUDE.md` in your repo, plus custom slash commands and skills in `.lscode/skills/` or `~/.lscode/skills/`. Ships with 20+ built-in skills (`plan`, `debug`, `tdd`, `code-review`, `frontend-design`, `security-review`, `refactor`, `performance`, `verify`, etc.).
- **Editor Integration (ACP):** Connect LS Code directly to **Zed**, **JetBrains**, **Neovim**, or any Agent Client Protocol editor via `lscode acp`.
- **Automated PR Reviews in GitHub Actions:** Copy [packaging/github/lscode-review.yml](packaging/github/lscode-review.yml) into your repository to review every pull request automatically (with built-in fork-safety guards).
- **Infrastructure Tools:** Built-in SSH server vault (`/server`), PostgreSQL & MySQL database vault (`/db`), cron-style scheduled tasks (`/schedule`), after-edit hooks (`/hooks`), and full two-way Messaging Channels + Webhooks.

---

## Commands & Shortcuts

### CLI Quick Reference

```bash
lscode                              # Interactive terminal TUI in current directory
lscode app                          # Native Desktop Studio window
lscode -p "task"                    # Headless single-task run (--continue, --session, --fork, --bare, --safe-mode, --worktree, --add-dir, --fallback-model, --compact-tools)
lscode -p "task" --goal             # Goal mode with independent judge verification
lscode bg start | list | pause | resume | stop # Persistent background tasks that outlive window, terminal & daemon
lscode --continue | --resume        # Continue latest or pick an earlier session
lscode sessions | attach [id]       # List or re-attach to background daemon sessions
lscode memory | schedule | hooks    # Manage curated BM25+ memory, zero-token script watchdogs, and lifecycle hooks
lscode doctor | prompt-size | completions <shell> # Diagnostics, tool-schema payload audit, and shell completions
lscode channels [doctor | whatsapp pair | connect <platform> | pairs | allow | test --file]
lscode serve [--port 4096]          # Start HTTP/SSE + JSON-RPC 2.0 + OpenAPI 3.1 + Webhook server
lscode plugins [list | create | trust | enable | disable]
lscode workflows [list | add | remove | toggle | secret | test]
lscode marketplace [search | install | enable | disable | remove | test | sources]
lscode mcp serve                    # Expose LS Code tools, BM25 memory, and skills as an MCP server
lscode crew                         # Inspect and manage autonomous Crews
lscode subscriptions status         # Auto-detect and manage connected AI subscriptions
lscode local hardware | scan | unload # Inspect GPU hardware, local models, or free VRAM
lscode providers add | list         # Manage local keychain BYOK providers
lscode team [use <name|personal>]   # View budgets or switch LessStrict Team workspaces
lscode acp                          # Start Agent Client Protocol server for editors
lscode design-check [path | url]    # Run 39-rule UI craft & accessibility audit (--json, --all)
lscode install --into DIR [--status | --rollback] # Atomic staged local install with automatic rollback
lscode update                       # Verified Ed25519-signed self-update
```

### Key Slash Commands & Hotkeys

| Command / Shortcut | Action |
|---|---|
| `/model`, `/effort`, `/mode` | Switch active model, reasoning effort, or permission mode (`ask`, `auto-edit`, `plan`, `full`) |
| `/goal <criteria>` | Run Goal Mode with an independent read-only judge |
| `/repeat [prompt \| off]` | Automatically re-send a standing prompt whenever the AI finishes a turn |
| `/short [on \| off]` | Toggle persistent concise summaries when work finishes |
| `/channel`, `/marketplace` | Manage all 11 messaging channels, pairing approvals, diagnostics, and Marketplace MCPs/skills/plugins |
| `/review [branch \| PR]` | Second-look code review of uncommitted edits, a branch, or a pull request |
| `/unload` | Immediately unload local models from GPU & system RAM |
| `/edit`, `/delete` | Edit a sent message (update context in place or regenerate) or delete turns cleanly from live AI context and history |
| `/compact`, `/undo`, `/rewind`, `/redo` | Summarize long context or undo/redo file checkpoints |
| `/mcp`, `/skills`, `/settings` | Manage MCP servers, skills, hooks, schedules, and local models |
| `Ctrl+K` / `Ctrl+Shift+D` / `@` | Command Palette / Workspace Git & Diff Inspector / Fuzzy file mention |

---

## Architecture

LS Code separates the **Agent Engine** from every UI surface via a typed `Command` / `Event` stream, allowing the Desktop Studio, Terminal TUI, background daemon, HTTP/SSE/JSON-RPC API (`lscode serve`), editor ACP bridge, MCP server (`lscode mcp serve`), and all 11 Messaging Channels to attach to live sessions without blocking.

```text
  Desktop Studio (Wry / WebView2)   Terminal TUI (Ratatui)   HTTP/SDK · ACP · 11 Channels
                 \                            |                        /
                  └───────────────▶  Background Daemon  ◀─────────────┘
                                              │
                                       Agent Engine (src/agent.rs)
                          ┌───────────────────┼───────────────────┐
                          ▼                   ▼                   ▼
                   Model Routers          Core Tools       Orchestration
                • Subscriptions (8 CLIs) • apply_patch & LSP• Multi-Agent Crews
                • Local (Ollama/LM       • Shell + Guard    • Goal Mode + Judge
                  Studio/llama.cpp)      • BM25+ Memory     • Plugins & Workflows
                • BYOK (Keychain)        • Browser & MCP    • Channels & Webhooks
                • LessStrict Cloud (opt) • Marketplace      • BG Compaction & Verify
```

For the full module-by-module breakdown, daemon protocol, compaction algorithm, and test harness guide, see **[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)**.

---

## Contributing & Security

- **Contributing:** PRs and issues are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) for build instructions (`cargo test --locked`) and guidelines.
- **Security:** Please report vulnerabilities responsibly via [SECURITY.md](SECURITY.md).

---

## License

LS Code is open source under the **[Apache License 2.0](LICENSE)**.

**You are free to use, modify, redistribute, and commercially sell LS Code or derivative works**, provided you retain the [LICENSE](LICENSE) and [NOTICE](NOTICE) files and give clear attribution to **LS Code** and **LessStrict** (see Section 4 of the Apache License 2.0). Trademarks (`LS Code`, `LessStrict`) remain the property of LessStrict per Section 6.
