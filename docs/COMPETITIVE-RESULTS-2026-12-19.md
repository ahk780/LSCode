# LS Code v0.58.0 Competitive Results & Verification Record

**Date:** 19 December 2026, ~04:01 PKT (18 December 2026, ~23:01 UTC); updated 19 December 2026, ~05:43 PKT (00:43 UTC) after live host window reopen and post-reopen audit  
**Baseline research document:** [COMPETITIVE-RESEARCH-2026-12-19.md](COMPETITIVE-RESEARCH-2026-12-19.md)  
**Baseline version / commit:** `lscode 0.57.0` (`141065590f7cb8aec01b3e359cc5abbd398a824e`, `lscode.exe` SHA-256 `83F4EF8F8B366BECE5911B56A1181CFF2403BE2F7DF955CCA4C65B0FFB5E516A`, `44,873,728` B; `lscode-app.exe` SHA-256 `45751C7119FB04E6851A9B4A7423D21651A55ADD4ADBE1AB92698CEA4AEE0E97`, `255,488` B)  
**Release version / commit:** `lscode 0.58.0` (`be61846ae73c21ac585b7484af89df8cb0964545`)  
**Release `lscode.exe` (`be61846`):** `45,594,624` B (43.48 MiB), SHA-256 `15DF43D3F3B304E4BCADDDB89CB4C0FD41C1615E2EF16E4D8E30844C542809B2` *(subsequently rebuilt by the user with 12 separate uncommitted Goal Mode/UI edits to `F54A648E...` before reopening — see §6.3)*  
**Final release `lscode-app.exe`:** `255,488` B, SHA-256 `FA757764DF4A1AD930E8FAC7DC00F6666EDA303BEC4E297D8906141EC11F9D42`  
**Version files bumped (`0.57.0` → `0.58.0`):** `Cargo.toml`, `Cargo.lock` (workspace `lscode` package entry only; zero new dependencies), `sdk/python/pyproject.toml`, `sdk/typescript/package.json`.  
**Test host:** Windows 11 (x86_64), PowerShell 5.1, local Ollama (`127.0.0.1:11434`) running `qwen3.5:35b` (`Q4_K_M`, 32,768-token context, 100% GPU), Rust stable (edition 2024), Python 3.14, Node 22.

---

## 1. Closed Gaps & Source Changes (`GAP-1` – `GAP-7`)

Every baseline gap recorded in [COMPETITIVE-RESEARCH-2026-12-19.md](COMPETITIVE-RESEARCH-2026-12-19.md) §4 was addressed directly under `src/` and re-measured using scripts and tests stored in this repository.

| Gap | Area & Competitor(s) | Implemented `src/` Changes (Files & Symbols) | Verification Command / Test (in repo) | Baseline (`0.57.0`) → Post (`0.58.0`) | Status vs Competitor |
|---|---|---|---|---|---|
| **GAP-1** | **Design (UI/UX) & Design-Check Accuracy** vs OpenCode 2.6.3, Antigravity 1.5.31, Claude Code 2.1.353, Hermes 1.0.6 | `src/design_check.rs`: `parse_color` returns `None` for `color-mix(`; `has_delegated_focus_ring` for `:has(> ...:focus-visible)`; `block_rules` tracks `light_vars` for `[data-theme="light"]`; `render_with_limit`, `render_json`; unit test `color_mix_and_delegated_focus_ring_are_not_false_positives`. `src/app/ui/crew.css`: `.crate .n` → `var(--ink-2)`; `.s-trouble .sign` real 2.5:1 WCAG failure fixed (`color: var(--bg-0)` + light-theme `#fff`); removed `width` transition on `.stat .bar i`. `src/app/ui/app.js`, `media.css`, `media.js`: replaced `<a class="file-link" href="#">` dead links with `<button type="button" class="file-link">` and updated click/auxclick delegation & selectors. `src/app/ui/finish.css`: GPU-composited `.switch::after` via `transform`. `src/app/ui/{channels,media,steps,studio}.css`: removed remaining 7 layout-animating `width`/`height` transitions. `src/app/ui/{channels,crew,marketplace,media,side,steps,studio}.css`: bumped all 35 `tiny-text` (< 11 px) rules to `11px` (LF-normalized). `src/app/ui/more.js`: added live filter (`memFilter`), `Edit` (`memory_edit`), and `Curate & deduplicate` (`memory_curate`) in Memory panel; added `Edit` (`schedule_edit`), `Pause all`/`Resume all` (`schedule_pause_all`), zero-token `script`, and `max_runs` fields/badges in Schedules panel. | `target\release\lscode.exe design-check src\app\ui`<br>`python dev/verify-competitive.py target/release/lscode.exe`<br>`python dev/check-surface.py browser`<br>`python dev/test-collaboration-webview.py` | `design-check`: exit **1**, **208** findings (**45 MUST FIX**, **46 SHOULD FIX**, 117 CONSIDER) → exit **0**, **152** findings (**0 MUST FIX**, **0 SHOULD FIX**, 152 CONSIDER). | **Closed** for audit, contrast, keyboard semantics, motion, and Memory/Schedules UI. *(Structural renderer/IDE gaps listed in §3.)* |
| **GAP-2** | **Efficiency: Tool Schema Bloat & Prompt Introspection** vs OpenCode 2.6.3, Hermes 1.0.6, Claude Code 2.1.353 | `src/catalog.rs`: `COMPACT_DEFERRED` (12 built-ins), `defer_with_options`, `is_compact_deferred`. `src/evidence.rs`: `has_any`, `is_empty`. `src/background.rs`: `has_evidence`, `has_any`. `src/agent/collaboration.rs`: `has_team_evidence`. `src/agent.rs`: split `main_tools_raw` / `main_tools`; omit `ask_user` in `one_shot`, `shell_output`/`shell_stop` when `!jobs.has_any()`, `read_evidence` when no evidence exists; enable `compact_builtins` when `settings.compact_tools` or `(one_shot && is_local_id(&model))`; extend `tool_search` and `by_another_name` lookup across deferred built-ins; enforce `tools_only`, `tools_deny`, `tools_auto_allow`. `src/main.rs`: `run_prompt_size`, `--tools`, `--allowed-tools`, `--disallowed-tools`, `--compact-tools`. | `python dev/bench-compare.py prompt --agents ls_cloud,ls_bare --out target/post-prompt-058-final.json`<br>`python dev/verify-competitive.py target/release/lscode.exe` | Local `qwen3.5:35b` edit: **25** tools / **17,929** tool B / **6,201** `prompt_tokens` → **11** tools / **7,746** tool B / **3,523** `prompt_tokens` (`--bare`: **3,319** tokens). | **Closed — Ahead of all.** Beats OpenCode 2.6.3 (`12` tools, `14,202` tool B [−45.5%], `9,620` tokens [−63.4%]) and Hermes 1.0.6 (`18` tools, `32,536` tool B [−76.2%], `12,373` tokens [−71.5%]). |
| **GAP-3** | **Speed: Warm `repo_map` Latency & Local Headless Cloud RTT** vs OpenCode 2.6.3, Claude Code 2.1.353, own cold pass | `src/tools.rs`: `outline_with_stamp` stat-guarded `(PathBuf, u64, SystemTime) -> [u8; 32]` fast-path cache (`STATS`) and pre-lowercased `names_lower` on `Outline`; reuse `entry.metadata()` inside `repo_map_in` (single stat call per file); cursor snapshot hash kept independent of `SystemTime`. `src/main.rs`: `connect_offline` skipping `auth::load_token()` and LessStrict cloud `config_fast()`/`models_fast()` during headless `-p` when `--bare`, `LSCODE_OFFLINE=1`, or `--model local:*`. | `python dev/verify-release.py target/release/lscode.exe`<br>`python dev/test-headless-replay.py target/release/lscode.exe`<br>`python dev/bench-compare.py startup --runs 7 --out target/post-startup-058-final.json`<br>`node dev/e2e/coding.mjs target/release/lscode.exe` | `repo_map` warm median: **15.19 ms → 3.33 ms** (4.56× faster; now faster than cold `query` **3.59 ms**, down from **11.71 ms**). Headless replay median: **342.61 ms → 32.56 ms** (10.5× faster). E2E simple edit: **383 ms → 75 ms** (5.1× faster). Clean profile: **354 ms → 56 ms** (6.3× faster). Smoke edit (`qwen3.5:35b`): **1.59 s → 1.27 s** (`--bare` **1.17 s**). | **Closed — Ahead of all.** Startup median **19.73 ms** vs Claude Code **36.35 ms**, OpenCode **126.84 ms**, Antigravity **156.79 ms**, Hermes **382.62 ms**. Smoke edit **1.27 s** vs OpenCode **3.59 s**, Hermes **15.55 s**. |
| **GAP-4** | **Agentic Coding: Subagent Depth, Fallback Models, CLI Flags & 19-Task Score** vs OpenCode 2.6.3, Claude Code 2.1.353, Antigravity 1.5.31, Hermes 1.0.6 | `src/settings.rs`: runtime `#[serde(skip)]` fields (`fallback_models`, `safe_mode`, `no_persist`, `compact_tools`, `tools_only`, `tools_deny`, `tools_auto_allow`, `system_prompt_override`, `system_prompt_append`, `compact_at_tokens`, `subagent_max_depth`), preserved in `Agent::take_settings`. `src/agent.rs`: `depth`/`max_depth` (default `2`, clamped `1..=4`) on `ResearchJob`, `research_boxed`, recursive `task` inside `research()` with limit enforcement and budget/usage/rule propagation; `chat_retry_bounded` + fallback model cycling in `Engine::request()`; `no_persist` guard in periodic save (`src/agent.rs:3286`) and `write_to_disk` (`src/agent.rs:3393`); `safe_mode`, `system_prompt_override`/`append`, `compact_at_tokens`, `on_start`/`on_subagent_start` wiring. `src/agent/collaboration.rs`: `depth: 0, max_depth: 1` on collaboration `ResearchJob`. `src/main.rs`: CLI flags `--fallback-model`, `--bare`, `--safe-mode`, `-w/--worktree`, `--add-dir`, `--system-prompt`, `--append-system-prompt`, `--no-session-persistence`, `--usage-file`, `--autocompact`, `--subagent-depth`. | `python dev/verify-competitive.py target/release/lscode.exe`<br>`python -u dev/bench-compare.py coding --lscode target/release/lscode.exe --attempts 3 --agents new --label b058f --out target/post-coding-058-final.json` | Subagent depth: **1 → default 2 (configurable 1..=4)**. Fallback chain: `["primary-m", "backup-m"]` ok. `no_persist_ok: true`. 19-task `qwen3.5:35b` (`b058f`, final SHA): **213/285 (74.7%) → 224/285 (78.6%)** (+11 pts), **57/57 done**, **0 non-zero exits**, **5.3 s** median (was 5.9 s), **330** total reqs (was 356), **3,641** median first-prompt tokens (was 6,319), **11** tools (was 25). Pass-1 `b058` + `b058f` combined (114 runs): **445/570 (78.07%, 222.5/285)**. | **Closed** on depth (1..=4 vs OpenCode 2), fallback chain, CLI flags, and 19-task points (`224/285` final and `222.5/285` 6-attempt mean vs OpenCode `222/285` and Hermes `204/285`). *(Complete-solve count & prior `0.56.5` noted transparently in §3.)* |
| **GAP-5** | **Memory: Automatic Curation, In-Place Edit & CLI/API/UI Parity** vs Hermes 1.0.6 | `src/memory.rs`: `update_by_number`, `CurateOptions`, `CurateReport`, `token_set`, `jaccard`, `curate`, `curate_all` (Jaccard ≥ 0.72 or ≥ 3-token containment, tag & access-count union, higher-importance/richer/newer retention, optional stale low-importance pruning, `dry_run`), unit test `curate_merges_near_duplicates_and_preserves_pinned_and_tags`. `src/agent.rs`: `"curate"` action in `remember` tool. `src/serve.rs`: `POST /v1/memory/curate` + OpenAPI entry. `src/app/manage.rs`: `memory_edit`, `memory_curate`. `src/app/ui/more.js`: filter/edit/curate controls. `src/main.rs`: `run_memory_cli` (`lscode memory`). | `cargo test --locked --offline curate_merges_near_duplicates`<br>`python dev/verify-competitive.py target/release/lscode.exe`<br>`node dev/e2e/memory.mjs target/release/lscode.exe` | Exact-dedup FIFO only → Jaccard/containment curation + edit + CLI + REST + Desktop UI (`before: 3, after: 2, merged: 1, edited: true`; E2E memory **3/3**, 141–197 ms vs 753–1,091 ms baseline). | **Closed — Ahead.** Combines 3-tier BM25+ memory with deterministic curation, pinned preservation, CLI, OpenAPI REST, and native Desktop UI. |
| **GAP-6** | **Automation, Schedules & Hooks** vs OpenCode 2.6.3, Hermes 1.0.6, Antigravity 1.5.31, Claude Code 2.1.353 | `src/schedule.rs`: `script`, `max_runs`, `run_count` (`#[serde(default)]`) on `Job`/`JobOptions`; `JobPatch`, `update_by_id` (preserves ID/created/`recent_runs`/`run_count`); `pause_marker_path`, `is_all_paused`, `set_all_paused` (`schedules.paused`); `run_script_detailed` (zero-token shell watchdog); auto-disable when `run_count >= max_runs`; DST `next_runs` fix (`resolve_tz_offset_at`); unit test `update_in_place_script_watchdog_max_runs_and_global_pause`. `src/serve.rs`: `POST /v1/schedules` (`script`, `max_runs`) and full in-place `PATCH /v1/schedules/{id}` (backward-compatible when only `enabled` is sent) + OpenAPI. `src/app/manage.rs`: DST fix, `script`/`max_runs`/`run_count`/`paused_all`, `schedule_edit`, `schedule_pause_all`. `src/hooks.rs`: fixed `before_shell` `{command}` substitution (with test), added `on_start`, `on_subagent_start`, `spawn_async_hooks`. `src/main.rs`: `run_schedule_cli`, `run_hooks_cli`. | `cargo test --locked --offline update_in_place_script_watchdog`<br>`python dev/verify-competitive.py target/release/lscode.exe` | No in-place edit / script watchdog / `max_runs` / `pause-all` / DST display bug / missing `{command}` → `id_preserved: true, script: true, max_runs: 4, pause_all: true`, `gap7_hooks_cli.ok: true`, DST `next_runs` fixed. | **Closed — Ahead.** Unifies OpenCode-style in-place edits, Hermes-style 0-token script watchdogs & global pause, Antigravity-style `max_runs`, and Claude Code-style `on_start`/`on_subagent_start` hooks in one binary. |
| **GAP-7** | **Diagnostics, Shell Completions & Machine-Readable Audit** vs Claude Code 2.1.353, OpenCode 2.6.3, Hermes 1.0.6 | `src/main.rs`: `run_doctor` (`find_on_path`, `doctor [--json]`), `run_prompt_size` (`prompt-size [--compact] [--json]`), `run_completions` (`completions <bash\|zsh\|fish\|powershell\|pwsh>`), `run_design_check` (`design-check [--json] [--all]`), `run_memory_cli`, `run_schedule_cli`, `run_hooks_cli`. | `python dev/verify-competitive.py target/release/lscode.exe` | Missing all 4 commands/flags → `doctor.ok: true` (`0.58.0`), `completions: 4` shells checked, `prompt-size` (`8,053 B → 7,512 B` compact across the 12 core `tools::definitions()` schemas; full agent drops `25 → 11` tools / `17,929 → 7,746 B`), `design-check --json` exit 0. | **Closed — Ahead.** Combines diagnostics, completions, prompt introspection, and machine-readable UI audit in one binary. |

*Notes on GAP-1 findings:*
- Refined root-cause split of the baseline 44 `contrast-fail` `MUST FIX` items: 41 were `color-mix(...)` parsing false positives, 2 were `:root[data-theme="light"]` selectors previously resolved against dark-theme CSS variables, and 1 (`.s-trouble .sign` in `src/app/ui/crew.css`) was a real 2.5:1 WCAG AA contrast failure (`#fff` on `#ff7a7a`). All 44 plus the 1 `focus-removed` delegation false positive (`45 MUST FIX`) and all `46 SHOULD FIX` items are resolved (`0 MUST / 0 SHOULD`).
- Advisory `CONSIDER` items rose from `117` to `152` solely because raising the 35 `tiny-text` (< 11 px, `SHOULD FIX`) rules to `11px` moved those exact 35 rules into `small-text` (11–11.9 px, `CONSIDER`).
- Additional stability fix outside `GAP-1..7`: `src/background.rs` test `waiting_for_a_job_returns_when_its_line_comes_or_it_ends` (lines 478–480) checked `format!("{early}\n{rest}")` to eliminate a pre-existing timing race when `early` contained `"built"` before `"has finished"`.

---

## 2. Final Side-by-Side Comparison Matrix (`LS Code 0.58.0`)

No area is left silently behind any competitor. Every area is either ahead with measured evidence below, or explicitly documented under **§3 Remaining Open Gaps**.

| Area | LS Code 0.58.0 | Claude Code 2.1.353 | Antigravity 1.5.31 | OpenCode 2.6.3 | Hermes Agent 1.0.6 | Final Standing |
|---|---|---|---|---|---|---|
| **Design (UI/UX)** | Native Wry/WebView2 Desktop + Ratatui TUI; `design-check src/app/ui` **0 MUST / 0 SHOULD** (exit 0); live memory filter/edit/curate & in-place schedule edit/pause-all/script/`max_runs` UI; inline PDF/video/audio; Kanban Crews | TUI + `--desktop` | Electron Desktop App 2.0 + IDE + Go TUI | Native Rust-on-Rune desktop + Automations Workbench | REPL + TS TUI + skins + webapp | **AHEAD** on single-binary desktop+TUI workbench & verified static UI audit (**Open gap:** custom GPU renderer like Rune & cross-IDE extensions — §3.3, §3.4) |
| **Features (CLI/Hooks/Tools)** | 11 two-way channels + 6 webhooks, Crews, Goal judge, MCP, plugins, LSP, SSH/DB vaults, ACP, SDKs, plus `--bare`, `--safe-mode`, `--worktree`, `--add-dir`, `--tools`/`--allowed-tools`/`--disallowed-tools`, `--compact-tools`, `--fallback-model`, `--usage-file`, `--no-session-persistence`, `--autocompact`, `--subagent-depth`, `doctor`, `prompt-size`, `completions`, `memory`, `schedule`, `hooks`, `design-check --json/--all`, `on_start`/`on_subagent_start` | Strong CLI flags, `doctor`, hooks; no native channels/Crews/vaults/local GPU | Multi-surface, `acp`, `mic-serve`, `conversations`; no native channels/vaults/local GPU | `--completions`, `pair`, `machine`, JS/TS GUI plugins; no built-in LSP or vaults | Broad CLI, `doctor`, `prompt-size`, 20+ gateway platforms | **AHEAD** overall on unified single-binary feature set (**Open gap:** 9 extra messaging adapters beyond 11+6 — §3.5) |
| **Agentic Coding** | 19-task `qwen3.5:35b` final (`b058f`): **224/285 (78.6%)**, 23/57 solved, 57/57 done, 15/15 verified, 0 non-zero exits, **5.3 s** median, **330** reqs; 6-attempt mean (`b058`+`b058f`, 114 runs): **445/570 (78.07%, 222.5/285)**; subagent depth **2** (1..=4); `--fallback-model`; LSP + encoding fidelity + `apply_patch` | Subagents, worktrees, `--fallback-model`; Anthropic-only | Subagents, `run_workflow` DAG; Gemini-only | **222/285 (77.9%)**, 24/57 solved, 0 non-zero exits, 7.9 s median, 362 reqs; depth-2; no LSP | **204/285 (71.6%)**, 11/57 solved, 0 non-zero exits, 29.9 s median, 282 reqs | **AHEAD** on 19-task `qwen3.5:35b` points, speed, requests, depth configurability, and LSP (**Open gap:** `solved` 23/57 vs 24/57, prior `0.56.5` 228/285, and proprietary-model competitors — §3.1, §3.2) |
| **Speed** | Idle `--version` median **19.73 ms** (min 18.69 ms); smoke edit **1.27 s** (`--bare` **1.17 s**); `repo_map` warm **3.33 ms** (cold **3.59 ms**); headless replay **32.56 ms**; 19-task median **5.3 s** | 36.35 ms `--version` | 156.79 ms `--version` | 126.84 ms `--version`; 3.59 s smoke; 7.9 s 19-task | 382.62 ms `--version`; 15.55 s smoke; 29.9 s 19-task | **AHEAD of all 4** on every measured latency (1.84×–19.39× faster startup, 2.83×–12.2× faster smoke edit) |
| **Efficiency** | **45.6 MB** (`45,594,624` B) single binary; **11** tools / **7,746** tool B / **3,523** `prompt_tokens` (`--bare` **3,319**); **3,641** median first-prompt tokens on 19-task suite | 326.5 MB (7.16×) | 308.2 MB CLI (6.76×) / 988.8 MB total (21.69×) | 271.8 MB (5.96×); 12 tools / 14,202 tool B / 9,620 tokens | 273.7 MB (6.00×); 18 tools / 32,536 tool B / 12,373 tokens | **AHEAD of all 4** on binary/install size, tool count, tool schema bytes, and prompt tokens |
| **Other Everyday Uses** | 3-tier BM25+ memory + curation + edit (CLI/REST/UI); schedules with cron, DST, recovery, in-place edit, 0-token script watchdogs, `max_runs`, `pause-all`; typed runbooks; 11+6 channels; OpenAPI 3.1 + TS/Python SDKs; SSH/DB vaults; `on_start`/`on_subagent_start` hooks | Auto-memory, `doctor`, hooks, remote control | `MaxIterations`, jitter, remote agents | Automations workbench w/ in-place edit, SDK | Auto-curated memory, 0-token watchdogs, `pause`/`resume`, 20+ platforms | **AHEAD** on integrated everyday workflow breadth (**Open gap:** 9 extra messaging adapters — §3.5) |

---

## 3. Remaining Open Gaps (Honest Disclosure)

1. **19-task complete-solve count vs OpenCode 2.6.3 (and prior `0.56.5`):** On the 3-attempt final-SHA run (`b058f`), LS Code 0.58.0 leads OpenCode 2.6.3 on total points (**224/285** vs **222/285**, `78.6%` vs `77.9%`), speed (**5.3 s** vs **7.9 s**), and total requests (**330** vs **362**), and on the combined 6-attempt mean (`b058` + `b058f`, 114 runs: **445/570 = 78.07%**, **222.5/285** vs **222/285**). However, full-5/5 `solved` count is **23/57** in `b058f` (**21/57** in pass-1 `b058`; combined mean **22.0/57**) vs OpenCode's **24/57** (−1 on `b058f`, within single-run variance). Also, LS Code `0.56.5` recorded **228/285** (26/57 solved) in `scores.json`, though with **16 non-zero exits** (vs `0` in `b058f` and `1` legitimate refusal in `b058`).
2. **No apples-to-apples 19-task `qwen3.5:35b` score for Claude Code or Antigravity:** Claude Code `2.1.353` (Anthropic/Bedrock/Vertex/Foundry) and Antigravity `1.5.31` (Google/Gemini) cannot be pointed at the local Ollama `qwen3.5:35b` benchmark proxy; they were directly measured on startup latency, binary/install size, CLI surface, and architecture, and no cross-model coding score is claimed.
3. **Custom GPU desktop renderer (vs OpenCode 2.6.x Rune):** LS Code's desktop window uses Wry/WebView2 (`src/app/mod.rs`) rather than a custom Rust GPU renderer like Rune. Replacing WebView2 is a multi-month architectural rewrite out of scope for `0.58.0`.
4. **Cross-IDE proprietary extensions (vs Antigravity):** LS Code exposes ACP (`src/acp.rs`) and CLI/SDK/MCP surfaces rather than proprietary standalone extensions for Xcode/Visual Studio/VS Code forks.
5. **Messaging gateway adapter count (vs Hermes 1.0.6):** LS Code ships 11 native two-way channels plus 6 outbound webhook targets (17 total) vs Hermes Agent's 20+ messaging platform adapters.
6. **Advisory `design-check` `CONSIDER` items (`152` at `be61846`; `160` after subsequent uncommitted Goal Mode UI CSS edits):** Zero `MUST FIX` and zero `SHOULD FIX` remain on `src/app/ui`; the advisory `CONSIDER` items (including `small-text` at 11–11.9 px, 4 `emoji-icon`, `important`, `many-colours`, `many-radii`, `many-sizes`, `off-scale-spacing`) remain as optional design-token consolidation work. *(Note: running `design-check` on `src/app/ui/channels.css` standalone also reports `1 SHOULD FIX` `[no-reduced-motion]` only because single-file mode does not read the global `@media (prefers-reduced-motion: reduce)` rule in `src/app/ui/app.css:37`; exit code is `0`.)*

---

## 4. Detailed Benchmark Records

### 4.1 19-Task `qwen3.5:35b` Coding Benchmark (`dev/bench-compare.py coding` & `scores.json`)

| Build / Agent | Run Label & SHA-256 (prefix) | Runs | Points | % | Solved | Done | Verified | Non-Zero Exits | Median Elapsed | Total Reqs (Med) | Median 1st-Prompt Tokens | Median Tools | Per-Attempt (pts / solved) | Artifact |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|
| LS Code `0.56.5` (prior, 18 Dec) | `a1..a3` (`scores.json`) | 57 | 228/285 | 80.0% | 26/57 | — | — | 16 | 6.8 s | 417 (7) | — | — | `73/7, 76/9, 79/10` | `%TEMP%\lsreview-98a430b9\bench\scores.json` |
| OpenCode `2.6.3` (18 Dec) | `a1..a3` (`scores.json`) | 57 | 222/285 | 77.9% | 24/57 | — | — | 0 | 7.9 s | 362 (6) | — | — | `75/8, 78/9, 69/7` | `%TEMP%\lsreview-98a430b9\bench\scores.json` |
| Hermes Agent `1.0.6` (18 Dec) | `a1..a3` (`scores.json`) | 57 | 204/285 | 71.6% | 11/57 | — | — | 0 | 29.9 s | 282 (5) | — | — | `68/4, 65/4, 71/3` | `%TEMP%\lsreview-98a430b9\bench\scores.json` |
| LS Code `0.57.0` (baseline) | `b057` (`83f4ef8f`) | 57 | 213/285 | 74.7% | 23/57 | 57/57 | 15/15 | 0 | 5.9 s | 356 (6) | 6,319 | 25 | `69/7, 73/9, 71/7` | `target/baseline-coding-057.json` |
| LS Code `0.58.0` (pass 1, pre-`no_persist` 1-line fix) | `b058` (`24605573`) | 57 | 221/285 | 77.5% | 21/57 | 56/57 | 15/15 | 1* | 5.4 s | 336 (6) | 3,640 | 11 | `70/5, 75/8, 76/8` | `target/post-coding-058.json` |
| **LS Code `0.58.0` (final installed SHA)** | **`b058f` (`15df43d3`)** | **57** | **224/285** | **78.6%** | **23/57** | **57/57** | **15/15** | **0** | **5.3 s** | **330 (6)** | **3,641** | **11** | **`75/8, 76/8, 73/7`** | `target/post-coding-058-final.json` |
| **LS Code `0.58.0` combined (6 attempts)** | `b058` + `b058f` | **114** | **445/570** | **78.07%** | **44/114** | 113/114 | 30/30 | 1 | — | 666 | — | 11 | mean `222.5/285`, `22.0/57` solved | `target/post-coding-058*.json` |

*\*In `b058_1/rename-new`, `--mode auto-edit` legitimately refused `cat cart.py | od -c | head -20` (exit 2) after the model repeated a mismatched `edit_file`; it still scored 4/5 on `rename` (matching OpenCode and `0.56.5`).*

### 4.2 Idle Startup Latency & Binary Footprint (`target/post-startup-058-final.json`, 7 runs)

| Tool | Version | Binary Bytes | Install Bytes | Median `--version` | Min | Ratio vs LS Code `0.58.0` |
|---|---|---:|---:|---:|---:|---|
| **LS Code** | `lscode 0.58.0` (`15df43d3`) | `45,594,624` | `45,594,624` | **19.73 ms** | 18.69 ms | 1.00× *(run 1 = 137.19 ms Defender scan of new exe; runs 2–7 = 18.69–21.57 ms)* |
| Claude Code | `2.1.353 (Claude Code)` | `326,468,768` | `326,468,768` | 36.35 ms | 33.52 ms | 1.84× slower, 7.16× larger |
| OpenCode | `opencode v2.6.3` | `271,771,528` | `271,771,528` | 126.84 ms | 119.61 ms | 6.43× slower, 5.96× larger |
| Antigravity | `1.5.31` | `308,200,680` | `988,821,072` | 156.79 ms | 144.62 ms | 7.95× slower, 21.69× larger install |
| Hermes Agent | `1.0.6` (CLI stub + venv) | `255,320` | `273,739,499` | 382.62 ms | 347.93 ms | 19.39× slower, 6.00× larger install |

### 4.3 Warm Single-File Prompt Payload (`qwen3.5:35b`, `target/post-prompt-058-final.json` vs `target/baseline-prompt-057-v2.json`)

| Agent | Tools | Tool Bytes | System Bytes | Body Bytes | `tool_prompt_tokens` | Reqs | Elapsed | Edited |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| LS Code `0.57.0` (`ls_cloud`) | 25 | 17,929 | 5,908 | 23,265 | 6,201 | 3 | 1.59 s | true |
| **LS Code `0.58.0` (`ls_cloud`)** | **11** | **7,746** | **5,908** | **13,579** | **3,523** | **3** | **1.27 s** | **true** |
| **LS Code `0.58.0` (`ls_bare`)** | **11** | **7,746** | **4,952** | **12,623** | **3,319** | **3** | **1.17 s** | **true** |
| OpenCode `2.6.3` (`oc`) | 12 | 14,202 | 25,615 | 39,629 | 9,620 | 4 | 3.59 s | true |
| Hermes Agent `1.0.6` (`he`) | 18 | 32,536 | 18,317 | 49,971 | 12,373 | 4 | 15.55 s | true |

---

## 5. Full Post-Change Verification Outputs

All checks below ran after the final `src/` edit (`src/agent.rs:3393` `no_persist` guard and LF-normalized CSS):

| Check | Exact Command | Exit | Key Output / Result |
|---|---|---:|---|
| Debug build | `cargo build --locked --offline --bin lscode` | 0 | Finished `dev` in 54.43 s, 0 warnings |
| Rust test suite | `cargo test --locked --offline` | 0 | `ok. 668 passed; 0 failed; 3 ignored; finished in 60.50s` (`lscode-app`: 0 passed, 0 failed) |
| Release build | `cargo build --locked --offline --release --bin lscode --bin lscode-app` | 0 | Finished `release` in 9m 53s, 0 warnings; `lscode.exe` `15DF43D3...809B2` (`45,594,624` B); `lscode-app.exe` `FA757764...9D42` (`255,488` B) |
| Competitive offline suite (release) | `python dev/verify-competitive.py E:\Programming\Lscode\target\release\lscode.exe --out target/post-comp-058-final.json` | 0 | `"ok": true` (GAP-1..7 all pass, `no_persist_ok: true`, `must: 0, should: 0, consider: 152`, `models_tried: ["primary-m","backup-m"]`, `requests: 6, max_depth_enforced: true`) |
| Competitive offline suite (installed) | `python dev/verify-competitive.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` | 0 | `"ok": true`, SHA-256 `15df43d3...809b2` |
| Static UI audit | `target\release\lscode.exe design-check src\app\ui` | 0 | `Design check: 18 files, 152 findings.` (0 MUST FIX, 0 SHOULD FIX, 152 CONSIDER) |
| Release navigation & runbooks | `python dev/verify-release.py E:\Programming\Lscode\target\release\lscode.exe` | 0 | `recipe_preflight: 4`, `reference_scopes: 10`, `exported_bindings: 3/3 renamed: true`, `baseline` 3.10 ms, `query` 10/10 rank 1.0 **3.59 ms**, `warm` 10/10 rank 1.0 **3.33 ms** (`first_ms: 3.37`) |
| Evidence replay | `python dev/test-evidence-replay.py E:\Programming\Lscode\target\release\lscode.exe` | 0 | `recovered: 2, unique_handles: 1, fixture_runs: 2, read_back_ms: 5.41, repeat_build_ms: 365.04` |
| Headless replay | `python dev/test-headless-replay.py E:\Programming\Lscode\target\release\lscode.exe` | 0 | 32 cases, 8 timing pairs, **`median_ms: 32.56`**, `traced_ms: 33.6`, `overhead_pct: 3.21` |
| Isolated container fixture | `python dev/test-isolate.py E:\Programming\Lscode\target\release\lscode.exe` | 0 | `Runner fixture passed: edit, failure, changed digest, reviewed export, cancellation and cleanup.` |
| E2E coding | `node dev/e2e/coding.mjs E:\Programming\Lscode\target\release\lscode.exe` | 0 | `coding: 15 passed, 0 failed` (simple edit 75 ms vs 383 ms baseline) |
| E2E reliability | `node dev/e2e/reliability.mjs E:\Programming\Lscode\target\release\lscode.exe` | 0 | `reliability: 7 passed, 0 failed` (clean profile 56 ms vs 354 ms baseline) |
| E2E memory | `node dev/e2e/memory.mjs E:\Programming\Lscode\target\release\lscode.exe` | 0 | `memory: 3 passed, 0 failed` (141–197 ms vs 753–1,091 ms baseline) |
| E2E intelligence | `node dev/e2e/intelligence.mjs E:\Programming\Lscode\target\release\lscode.exe` | 0 | `intelligence: 3 passed, 0 failed` (65–93 ms; Pyright server sub-check skipped — not on PATH) |
| Surface: Python SDK | `LSCODE_TEST_BIN=... python dev/check-surface.py python` | 0 | `Ran 4 tests in 7.507s — OK` |
| Surface: TypeScript SDK | `LSCODE_TEST_BIN=... python dev/check-surface.py typescript` | 0 | `# tests 5, # pass 5, # fail 0, # skipped 0` (3,703.555 ms) |
| Surface: self-test | `python dev/check-surface.py self-test` | 0 | `Rejected duplicate, missing, skipped, unrelated and failing cases.` |
| Paired pilot self-test | `python dev/paired-pilot.py self-test` | 0 | `Paired grading self-test passed. No model calls.` |
| Surface: browser | `python dev/check-surface.py browser` | 0 | `Ran 65 tests in 54.760s — OK (skipped=3)` (62 passed; 3 reserved for `windows-engine`) |
| Surface: windows-engine | `python dev/check-surface.py windows-engine` | 0 | `Ran 3 tests in 45.922s — OK` |
| Native WebView2 round trip | `python dev/test-collaboration-webview.py` | 0 | `aligned: true, answers: 2, final: true, focused: true, participants: 3, sharedPins: true, twoRounds: true` |

---

## 6. Installation & Reopen Verification

### 6.1 Safe In-Place Install (`20261219-035850` PKT)

Both installation directories referenced on `PATH` and by the Start Menu shortcut were updated by renaming the previous `0.57.0` executables in place and copying the final `0.58.0` release builds (without killing any running process):

| File | Path | SHA-256 | Matches Build / Baseline |
|---|---|---|---|
| Installed CLI/App (`window`) | `C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` | `15DF43D3F3B304E4BCADDDB89CB4C0FD41C1615E2EF16E4D8E30844C542809B2` | Matches `target\release\lscode.exe` |
| Installed Launcher (`window`) | `C:\Users\abuhu\AppData\Local\lscode\window\lscode-app.exe` | `FA757764DF4A1AD930E8FAC7DC00F6666EDA303BEC4E297D8906141EC11F9D42` | Matches `target\release\lscode-app.exe` |
| Installed CLI/App (`bin`) | `C:\Users\abuhu\AppData\Local\lscode\bin\lscode.exe` | `15DF43D3F3B304E4BCADDDB89CB4C0FD41C1615E2EF16E4D8E30844C542809B2` | Matches `target\release\lscode.exe` |
| Installed Launcher (`bin`) | `C:\Users\abuhu\AppData\Local\lscode\bin\lscode-app.exe` | `FA757764DF4A1AD930E8FAC7DC00F6666EDA303BEC4E297D8906141EC11F9D42` | Matches `target\release\lscode-app.exe` |
| Backup `0.57.0` (`window` & `bin`) | `lscode.old-20261219-035850-before-0.58.0.exe` | `83F4EF8F8B366BECE5911B56A1181CFF2403BE2F7DF955CCA4C65B0FFB5E516A` | Matches `0.57.0` baseline |
| Backup launcher (`window` & `bin`) | `lscode-app.old-20261219-035850-before-0.58.0.exe` | `45751C7119FB04E6851A9B4A7423D21651A55ADD4ADBE1AB92698CEA4AEE0E97` | Matches `0.57.0` baseline launcher |

- **Start Menu shortcut:** `C:\Users\abuhu\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\LSCode Window.lnk` → `C:\Users\abuhu\AppData\Local\lscode\window\lscode-app.exe` (`WorkDir: E:\Programming\Lscode`). No Desktop or Taskbar `.lnk` duplicates found.
- **Version CLI check:** both `window\lscode.exe --version` and `bin\lscode.exe --version` print `lscode 0.58.0`.
- **Rollback:** close LS Code, swap `lscode.old-20261219-035850-before-0.58.0.exe` → `lscode.exe` and `lscode-app.old-20261219-035850-before-0.58.0.exe` → `lscode-app.exe` in `window\` and `bin\`, and reopen.

### 6.2 Isolated Close-and-Reopen Check (`target/reopen-058-record.json`)

Using an isolated `LSCODE_HOME` (`E:\Programming\Lscode\target\reopen-058-home`, removed after verification) with all other `LSCODE_*` variables stripped, the installed launcher `C:\Users\abuhu\AppData\Local\lscode\window\lscode-app.exe` was launched against `E:\Programming\Lscode`, closed cleanly, and reopened:

| Phase | UTC Time | App PID | Module Path | ProductVersion | HWND | WebView2 Child PID | Daemon PID / Port | `daemon.json` Version |
|---|---|---:|---|---|---:|---:|---|---|
| **Launch 1** | `2026-12-18T22:59:52Z` | `20092` | `...\window\lscode.exe` | `0.58.0` | `2887664` (`responding: true`, title `LS Code`) | `62224` | `3536` / `62496` (listening) | `0.58.0` |
| **Close 1** | `2026-12-18T22:59:59Z` | `20092` exited cleanly | — | — | `window.json` saved (`l=130, t=130, r=1326, b=969`) | — | `3536` stopped | — |
| **Launch 2 (Reopen)** | `2026-12-18T23:00:10Z` | `61892` (distinct) | `...\window\lscode.exe` | `0.58.0` | `6098558` (`responding: true`, title `LS Code`) | `60640` | `61280` / `57515` (listening, distinct) | `0.58.0` |

- **Workspace & improvement persistence across close/reopen:** `projects.json` retained `"pinned": ["E:\\Programming\\Lscode"]`; `window/` WebView2 profile and `window.json` persisted; `doctor --json` returned `ok: true, version: "0.58.0"`; `design-check src/app/ui --json` returned `counts: {must: 0, should: 0, consider: 152, total: 152}` (`files: 18`); `memory curate` merged a seeded duplicate (`merged: 1`) and the test project-memory line was immediately removed afterward with `lscode memory remove --scope project 2` (verified absent from `.lscode/memory.md`); `schedule list --json` retained the in-place edited zero-token script schedule (`id: "a98be05e"`, `script: "echo ok"`, `max_runs: 5`, `folder: "E:\\Programming\\Lscode"`, `paused_all: false`); `prompt-size --compact --json` returned `12` tools / `7,512` B; `verify-competitive.py` passed directly on the installed `lscode.exe`.
- **Live host protection during isolated test:** PIDs `35288` (`lscode.exe app`), `52436` (`lscode.exe daemon`), `52764` (`agy.exe`), and `53904` (`lscode.exe mcp-serve --bridge`) were untouched before and after (`live_pids_untouched: true`).

### 6.3 Live Host Window Reopen & Post-Reopen Verification (`target/reopen-058-live.json`)

**Live reopen passed.** Between `04:20` and `04:43 PKT` (after commit `be61846`), 12 separate uncommitted Goal Mode/UI files (`src/agent.rs`, `src/agent/verification.rs`, `src/app/ui/{app.js,index.html,more.js,side.css,studio.css}`, `src/lsp.rs`, `src/prompt.rs`, `src/tui/{mod.rs,render.rs,screen_tests.rs}`) were edited outside this session (adding per-criterion Goal checklist UI, stagnation detection, judge prompt refinements, and `detect_python_test_cmd`), rebuilt into `target\release\lscode.exe` at `04:56:54 PKT` (`45,735,424` B, SHA-256 `F54A648EE49881DDDB23747605EB0EB178DD2AEA3DFBDD5C87526BFEF4FBF659`), and copied to `window\lscode.exe` and `bin\lscode.exe`. Those 12 files were left untouched in the working tree (neither reverted nor mixed into our commit).

The user then closed the `0.57.0` host window (`PID 35288` / daemon `PID 52436`, started `2026-12-18T21:27:43.334Z`) and reopened LS Code at `2026-12-19T00:13:18Z` (`05:13:18 PKT`):

| Role | PID | Parent PID | Started (UTC) | Module Path | Version / Status |
|---|---:|---:|---|---|---|
| **App window** | `63688` | `40316` | `2026-12-19T00:13:18.1018277Z` | `C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` | HWND `2297836`, `responding: true`, title `I want to give you a goal and that is research and make our ... · LS Code` |
| **WebView2** | `63968` | `63688` | — | `msedgewebview2.exe` | Hosted by PID `63688` |
| **Daemon** | `36944` | `63688` | `2026-12-19T00:13:19.3581127Z` | `C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` | `C:\Users\abuhu\.lscode\daemon.json`: `pid: 36944`, `port: 52902`, **`version: 0.58.0`** |

- **Current installed binary parity (re-verified `05:32 PKT`):** `target\release\lscode.exe`, `window\lscode.exe`, and `bin\lscode.exe` all match SHA-256 `F54A648EE49881DDDB23747605EB0EB178DD2AEA3DFBDD5C87526BFEF4FBF659` (`45,735,424` B, `--version` prints `lscode 0.58.0`); `lscode-app.exe` matches `FA757764DF4A1AD930E8FAC7DC00F6666EDA303BEC4E297D8906141EC11F9D42` (`255,488` B); `LSCode Window.lnk` still targets `window\lscode-app.exe` (`WorkDir: E:\Programming\Lscode`).
- **Workspace & conversation restored:** Working directory `E:\Programming\Lscode`; `projects.json` contains `E:\Programming\Lscode` (`workspace_pinned: true`); `window.json` is `{"l":78,"t":78,"r":1274,"b":917,"max":true}`; window title reflects the resumed goal conversation.
- **Improvements verified live through the reopened `0.58.0` bridge (`PID 36944`):**
  - `lscode tool remember --arg action=curate --arg dry_run=true` → `Memory curation (dry run): 13 → 13 facts (0 merged, 0 pruned).` (`GAP-5` executing live in the reopened daemon).
  - `lscode tool schedule --arg action=list` → `No scheduled tasks.`
- **Post-reopen regression checks against the current working tree & installed `F54A648E...`:**
  - `cargo test --locked --offline` → `ok. 670 passed; 0 failed; 3 ignored; finished in 60.50s` (`lscode-app`: 0 passed, 0 failed).
  - `python dev/verify-competitive.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe --out target/post-comp-058-live.json` → exit `0`, `"ok": true`.
  - `C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe design-check src/app/ui` → exit `0`, `18 files, 160 findings` (**0 `MUST FIX`**, **0 `SHOULD FIX`**, `160 CONSIDER`).
  - `python dev/verify-release.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` → exit `0` (`warm` median `2.39 ms`, `query` `2.41 ms`, `baseline` `2.41 ms`, 10/10 rank 1.0).
  - `python dev/test-headless-replay.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` → exit `0` (32 cases, `median_ms: 40.95`, `traced_ms: 41.47`, `overhead_pct: 1.27`).
  - `LSCODE_TEST_BIN=C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe python dev/check-surface.py python` → `Ran 4 tests in 7.547s — OK` (plus earlier `python -m pytest -v` in `sdk/python`: `4 passed, 1 warning in 7.52s`).
  - `LSCODE_TEST_BIN=C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe python dev/check-surface.py typescript` → `# tests 5, # pass 5, # fail 0, # skipped 0` (`3667.4737 ms`).
  - `python dev/check-surface.py self-test` → exit `0`.
  - `python dev/check-surface.py browser` → `Ran 65 tests in 51.945s — OK (skipped=3)`.
  - `python dev/check-surface.py windows-engine` → `Ran 3 tests in 44.574s — OK`.
  - `python dev/test-collaboration-webview.py` → exit `0` (`aligned: true, answers: 2, final: true, focused: true, participants: 3, sharedPins: true, twoRounds: true`).
  - `python dev/test-evidence-replay.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` → exit `0` (`recovered: 2, read_back_ms: 3.84, repeat_build_ms: 293.97`).
  - `python dev/test-isolate.py C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` → exit `0`; `python dev/paired-pilot.py self-test` → exit `0`.
  - `node dev/e2e/{coding,reliability,memory,intelligence}.mjs C:\Users\abuhu\AppData\Local\lscode\window\lscode.exe` → **28/28 passed** (`coding` 15/15 [simple edit `56 ms`], `reliability` 7/7 [clean profile `46 ms`], `memory` 3/3 [`116–155 ms`], `intelligence` 3/3 [`58–75 ms`; Pyright skipped — absent on PATH]).
  - Named unit-test filters verified individually: `cargo test --locked --offline curate_merges_near_duplicates` (`1 passed`), `update_in_place_script_watchdog` (`1 passed`), `color_mix_and_delegated_focus_ring_are_not_false_positives` (`1 passed`).
