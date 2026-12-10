# LS Code in the Microsoft Store

The Store signs the package itself, so the Store copy installs with no SmartScreen warning and no
certificate of our own. This folder holds everything needed to publish it.

| File | What it is |
|---|---|
| `build.ps1` | Turns a finished `lscode.exe` into the `.msix` package to upload |
| `AppxManifest.xml` | The package description (name, icons, the `lscode` command, permissions) |
| `identity.json` | The three names from Partner Center. You create it once (see step 2) |
| `assets/` | Icons inside the package |
| `listing/images/` | Pictures to upload on the Store page |
| `make-icons.mjs` | Redraws all the pictures if the logo changes |

## How the Store copy differs

- It does not update itself. `lscode update` and `/update` say the Store does it, and the
  "new version available" line is not shown. Windows forbids a Store app from changing its own files.
- Its Store version is one higher in the first number: LS Code 0.31.0 is 1.31.0.0 in the Store,
  because the Store refuses versions that start with 0. `lscode --version` still says 0.31.0.
- Started from the Start menu it opens in your home folder instead of its own read-only folder.
- It shares the sign-in and the `~/.lscode` folder with a copy installed from the website.
- A new file that LS Code's own file tool creates under `AppData` goes to a private copy that only
  LS Code sees (Windows does this to every Store app). Files made by commands it runs are not affected.

## Publishing, step by step

1. **Reserve the name.** Partner Center > Apps and games > New product > MSIX or PWA app > `LS Code`.
2. **Copy the identity.** Product management > Product identity shows three values. Put them in
   `packaging/store/identity.json` (copy `identity.example.json`):
   - Package/Identity/Name -> `name`
   - Package/Identity/Publisher -> `publisher` (starts with `CN=`)
   - Package/Properties/PublisherDisplayName -> `publisherDisplayName`
3. **Build.** `cargo build --release --locked`, then
   `powershell -ExecutionPolicy Bypass -File packaging\store\build.ps1`.
   The package appears in `target\store\LSCode-<version>-x64-store.msix`.
4. **Upload** that file on the submission's Packages page, and fill the other pages from the text below.
5. **Next releases:** raise the version in `Cargo.toml` as usual, build, upload the new package in a
   new submission. Only "What's new" has to be written again.

To try the package on this PC first: `build.ps1 -Test` and follow the two commands it prints
(the first one needs an administrator PowerShell, once).

## Text for the submission pages

### Pricing and availability
- Markets: all. Price: Free. Visibility: Public.

### Properties
- Category: **Developer tools**
- Privacy policy URL: `https://lessstrict.com/privacy`
- Website: `https://lessstrict.com/lscode`
- Support contact: `https://lessstrict.com/contact`
- "Does this product access, collect or transmit personal information?" **Yes** (it signs in to an account).
- System requirements: none beyond Windows 10 version 2004. Keyboard required.

### Age ratings
Answer the questionnaire truthfully for a developer tool: no violence, sexual content, gambling or
drugs in the app itself. Where it asks about internet access and content from other sources, say
that the app shows text produced by AI models at the user's request.

### Packages
Upload the `.msix`. Partner Center will then ask why the package needs one restricted capability.

**runFullTrust**
> LS Code is a classic Win32 command-line program packaged as MSIX. It needs full trust to read and
> edit the files of the project folder the user opens it in, and to run the user's own developer
> tools (git, compilers, package managers, test runners) at the user's request.

### Store listing (English, United States)

This is the text of the Store page. Only "What's new" has to be written again for a release; the
other parts change when a feature does.

**Product name:** LSCode (the name reserved in Partner Center; everywhere else it is written LS Code)

**Short description** (one line shown at the top)
> An AI coding agent in a window or your terminal. It reads your project, edits files, runs your commands and tests, works in your browser, and keeps working until the job is checked.

**Description**
> LS Code is an AI coding agent for your computer. Describe a task in plain words and it reads your project, edits files with a diff you can see, runs your commands and tests, works in your browser, and reports back.
>
> Open LS Code from the Start menu to use it in a window. Or open any terminal, go to a project folder and type: lscode. Both show the same conversations and settings.
>
> WHAT IT DOES
> • Your own AI models: add OpenAI, Anthropic, Google, xAI, DeepSeek, Mistral, Groq, OpenRouter or any OpenAI-compatible server such as Ollama with your own API key, and use them everywhere a LessStrict model works
> • Crews: robots that each have one job, keep working by themselves and hand work to each other, with your approval where you want it. Each robot can use a different AI model, and you can change it while the crew works. Set a crew to non-stop and its robots work turn after turn without a rest
> • Reads, searches and edits your code, and runs your build and test commands
> • Asks before each change by default. Switch between ask, auto-edit, full access and plan-only
> • Projects: every conversation belongs to its folder and all of them are in one list, with a sign on the ones still working. Work in several projects side by side while tasks carry on in the background
> • Browser work: it can work in your own Chrome, with the sites you are signed in to, or in a browser window of its own. It uses background tabs, never your mouse or keyboard, and closes its tabs when it is done. In a tab you are watching, a pointer shows where the AI is working
> • Goal mode: give it a goal and a separate judge model checks every point before it may say "done"
> • Attach files and pictures by dropping or pasting them
> • Workers: large jobs are split between workers that each get their own copy of the project
> • Scheduled tasks: LS Code starts a task by itself every day or every few hours, and keeps each run with its task
> • Control a session from your phone through your dashboard, with an optional passphrase lock that encrypts everything on your computer first
> • Works on your servers (SSH) and databases (PostgreSQL, MySQL) by nickname. Logins stay in Windows Credential Manager and are never shown to the AI
> • Built-in skills for planning, debugging, test-first work, code review, refactoring and documentation
> • MCP servers add more tools; hooks run your own formatter or linter after edits
> • Shows tokens and cost the whole time, with a spending limit per task
> • Its own sounds tell you when it has a question, needs you, or has finished
> • SEO skill: audits your site, plans and writes pages from your own facts, runs originality and style checks, drafts outreach for links, and reports monthly. You approve everything before it goes public
>
> ACCOUNT AND COST
> LS Code needs a LessStrict account (free to create at lessstrict.com). The app is free. AI usage counts against your LessStrict plan or wallet. Models you add with your own API key are billed by their provider, not by LessStrict. Sign in from the window, or type "lscode login" in a terminal.
>
> PRIVACY
> LS Code runs on your computer and sends the AI model only what a task needs. An optional secret firewall (Settings) hides keys and passwords it comes across in files and output. If you add an AI provider of your own or run local models, your API keys stay in Windows Credential Manager on your computer, requests go directly to that provider or local runtime, and transcripts stay on your computer.

**What's new in this version** (0.50.0; at most 1500 characters)
> Open-Source Release & Local-First Privacy
> • LS Code is now open source under the Apache License 2.0 (github.com/ahk780/LSCode)
> • Bring Your Own Keys (BYOK) privacy upgrade: your provider API keys stay strictly in Windows Credential Manager on your device, requests go directly to your chosen provider, and BYOK/local transcripts stay on your computer
>
> Automatic GPU & System RAM Unloading for Local Models
> • Configurable idle auto-unload (After each turn, 5 min default, 10 min, 30 min, or Never) across Built-in GGUF (`llama-server`), Ollama (`keep_alive`), and LM Studio (`lms unload`)
> • Automatic unload on model switch and clean teardown on Desktop, TUI, and daemon exit with cross-process server state tracking
> • One-click GPU & RAM eject everywhere: Settings → Local models (`Unload all now`), inline `Unload GPU` in the Model Picker and Context/Usage popover, Command Palette (`Ctrl+K`), Desktop & TUI `/unload`, and TUI `Settings · Local models`
>
> Local AI Models Studio & Engine Improvements
> • Native Ollama `/api/chat` streaming with full `num_ctx`, live `<think>` reasoning, live speed benchmarks (`tok/s` & TTFT), hardware fit badges, and resumable Hugging Face / Ollama downloads — unlocked for every signed-in LessStrict account

The previous Store text (0.42.2) is in this file's history: `git show 08cde30:packaging/store/README.md`.

**Product features** (one per line; 20 at most, and all 20 are in use)
- Edits code and runs commands and tests, in a window or your terminal
- Asks before every change unless you choose otherwise
- Goal mode with an independent judge
- Parallel workers on separate copies of your project
- Resume, rewind and background sessions
- Remote control from your dashboard with end-to-end lock
- Safe access to servers and databases by nickname
- Built-in skills, MCP servers and hooks
- Live token and cost display with per-task budget
- Several projects side by side, each conversation in its own folder
- Its own browser with your extensions and sign-ins, and a pointer that shows where the AI works
- Attach files and pictures by drop or paste
- Crews of robots that pass work along a board, each with its own AI model, non-stop if you want
- Built-in SEO skill with checks and your approval at each step
- A guard that asks before steps that cannot be undone, unless you chose full access
- Scheduled tasks that start by themselves, daily or every few hours
- Review your branch or a pull request with /review
- Your own commands and agents, including ones written for Claude Code and OpenCode
- Voice typing: talk instead of typing
- Undo and redo whole tasks, and export a conversation as a file

(All 20 lines match the live Store page as of 2026-12-10; no change required.)

**Search terms** (seven at most)
`AI coding agent`, `terminal`, `command line`, `code assistant`, `developer tools`, `CLI`, `LessStrict`

**Copyright and trademark info:** `© 2026 LessStrict`

**Additional license terms:** `https://lessstrict.com/terms`

**Screenshots** (PNG, 1366 x 768 or larger; ten at most, and all ten are in use)
The ten in `screenshots/` are for the page, in this order. They are in the light look, 2880 x 1800
(the window at 1440 x 900, drawn at twice the detail). They are made by `node dev/store-shots.mjs
<folder>` from the test window (the debug build on its inspection port, against the local test
site); what is in them is staged, so no email address, key or private code is on screen. Each has
a caption for the Store's caption box (200 characters at most):

| Picture | Caption |
|---|---|
| `01-start-a-task.png` | Say what you want in plain words. Pick the project folder, the AI model and how much may happen without asking. |
| `02-see-the-progress.png` | Watch it work: a plan with a progress bar, and every step named in plain words. Write to it while it works. |
| `03-what-was-done.png` | When it finishes, the steps fold into one line and the answer says what changed and what was checked. |
| `04-you-stay-in-control.png` | You stay in control. A command that needs your yes says what it is for before it runs. |
| `05-a-crew-at-work.png` | Crews: robots that each have one job, keep working by themselves and pass work along a board. Approve what should not happen without you. |
| `06-each-robot-its-own-model.png` | Open a robot to see its job and notebook, give it its own AI model, or tell it something new while it works. |
| `07-set-up-a-crew-in-words.png` | Say what the crew should do and the AI sets it up, or start from a ready-made shape. Nothing runs until you start it. |
| `08-goal-mode-with-a-judge.png` | Goal mode: a separate judge checks every point of the goal, and sends the work back until all of them hold. |
| `09-works-in-your-browser.png` | It works in your own browser, in background tabs of its own, and closes them when the task is done. |
| `10-settings.png` | Settings for everything else: models and limits, skills, MCP servers, servers and databases, scheduled tasks, remote control and more. |

**Store logo:** upload `listing/images/app-icon-300x300.png` as the 1:1 app tile icon.
(The 2:3 poster and 1:1 box art slots are for games; leave them empty.)

### Submission options > Notes for certification
> LS Code opens in a window from the Start menu. It can also be used in a terminal by typing: lscode
>
> It needs a LessStrict account. Test account: EMAIL / PASSWORD (please fill in).
> In the window choose Sign in; a browser page opens at lessstrict.com where you sign in with the
> test account and approve this computer. Then type a task such as "create a file hello.txt that
> says hello". The app asks for permission before it writes the file.
>
> New in this version: Local AI Models Studio (Settings > Local models, available for every signed-in
> LessStrict account) — auto-detects GPU/RAM and models already downloaded in LM Studio, Ollama, and
> GGUF folders, searches Hugging Face GGUF models with device-fit scores, downloads models with live
> progress, and runs them directly in LS Code's model picker via LM Studio, Ollama, or an optional
> built-in llama.cpp runner. Also includes upgraded MCP & Skills settings and Crew command deck.
> Nothing new needs a setting or a key to test: the test account works as before.
>
> Settings > Your own models lets a signed-in user add an AI provider with an API key of their own
> (OpenAI, Anthropic, Google and others). No key is needed to test the app. A key the user adds is
> kept in Windows Credential Manager and on their LessStrict account, and the page says so.
>
> While a crew is switched on or a scheduled task exists, a small background process
> (lscode.exe daemon) keeps running after the window is closed, so that the work goes on. Stopping
> the crew ends its work at once, and the process ends by itself ten minutes after nothing is left
> for it to do.
>
> The app is updated only through the Store; its self-update command is turned off in this package.

Create that test account on lessstrict.com before submitting, give it a little wallet credit, and
put its email and password in the note.
