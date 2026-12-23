# LS Code — Architecture & Engineering Guide

Deep technical documentation covering LS Code's command model, agent loop, background daemon,
Crews, local GPU runtimes, BYOK providers, browser control, MCP, skills, security controls, and tests.

## Use

```
lscode                 start in the current folder
lscode -p "task"       run one task and print the answer (for scripts and CI)
lscode login           sign this computer in
lscode logout          sign it out
lscode whoami          show the signed-in account
lscode update          install the newest version (also /update inside the app)
lscode --continue      carry on with the most recent session in this folder (-c)
lscode --resume        choose an earlier session in this folder
lscode sessions        list sessions running in the background
lscode attach [id]     open a background session again (the latest if no id)
lscode daemon stop     stop the background service and every session in it
lscode crew            how your crews of robots are doing (start, stop, ok, tell, model, remove)
```

Flags: `--model <slug>`, `--mode ask|auto-edit|full|plan`, `--budget <usd>`.

`lscode -p "task" --goal` (or `/goal task` inside the app) keeps working until a separate judge
model has checked the project itself and confirmed every acceptance criterion. The judge cannot
change files; it reads them and runs the project's checks. A goal ends when the judge approves,
when the judge says it cannot be finished without the user, at the task budget, or after
`goal_max_rounds` rounds (8 unless set in `settings.json`).

The main agent can start research subagents with the `task` tool. They have their own context,
can only read and search, and run in parallel when several are started in one reply.

Calls that only read (files, searches, web pages, MCP tools that say so) run side by side too. The
same holds when the model is a connected program such as Claude Code, which reaches LS Code's tools
through `lscode mcp-serve --bridge`: it sends the calls of one reply that only read all together, and
each is handed on as it comes and answered when it is done (`src/agent/bridge_calls.rs`). A call that
may change something, or that the user is asked about, waits for the ones before it and runs alone, in
the order it came. A call has no time limit besides its tool's own.

**Who runs on what.** Each role has its own model and reasoning effort, set with a command or in
`/settings`: `/model` and `/effort` for the main agent, `/judge` and `/judge effort` for the judge of
goal mode, `/subagent` and `/subagent effort` for subagents (the research subagents of `task` and the
coding workers of `delegate`). Left at the default, research runs on the fast model, workers on the
working model, and the judge on the account's judge model. An effort level is sent only to a model
that has that level, so a setting made for one model never breaks requests to another.

**Free models.** The server's start-up answer lists the models that are free in LS Code for this
account right now (`free_models`). They are marked `FREE` with their end date in the `/model` and
`/subagent` lists, and a new session says so in its first line.

A session on a free model keeps its side jobs on that model: subagents, summaries and the judge.
Left alone, those run on the models the service names for them, which cost money, and someone who
picked the free model would find bills for a session that said it costs nothing (`side_model` in
`agent.rs`). A model the user picked for subagents or the judge themselves is always kept.

A free offer has limits per account. A request past one of them is billed the usual way, and the
service says which limit in `lessstrict.offer_note`; the session shows that as a notice, at most
once in ten minutes, so the cost is known when it happens. When the only limit in the way is how
many free requests may run at once and nothing else can pay, the service answers 429 and the
request waits its turn like any other busy moment.

Every task is a checkpoint. `/rewind` puts the files a task changed (and the conversation) back to
how they were before it. Effects of shell commands outside those files are not undone.

Inside the app, type `/` for commands (`/goal`, `/model`, `/effort`, `/mode`, `/server`, `/mcp`, `/skills`,
`/budget`, `/cost`, `/rewind`, `/compact`, `/clear`, `/help`). Shift+Tab switches mode, Esc stops the current task.

A project can give standing instructions in `LSCODE.md` (or `AGENTS.md` / `CLAUDE.md`).

## Getting on with the work

The prompts and the built-in skills do not stop to ask permission. A risky or hard-to-undo step is announced in one line, with how to undo it, and then done. That applies to the whole session: publishing a site, running a command, changing a file, testing a host. No written authorisation, scope form or "are you sure" is required from the model.

The one gate is the user's own choice of **permission mode** (`/mode`, Shift+Tab), and each mode does what its name says. `ask` (the default) puts a question in front of every file change and every command. `auto-edit` changes files inside the project freely and still asks before commands. `full access` asks nothing at all, whichever tool it is (files, commands, the browser, MCP, servers, databases, publishing, crews, scheduled tasks) and whatever the step (one that cannot be undone, a password or a payment in the browser, the finish line of a goal): who chooses it takes the risk with it. `plan` only reads. Two protections ask on top of the other modes and have switches of their own in Settings: the Guard, which asks before what cannot be undone, and "Hold sensitive browser steps". The `ask_user` tool is for choices the model cannot make (a missing name, a fork between two designs), never for a routine go-ahead.

## What comes built in

**Skills** (`src/builtin_skills.rs`, compiled into the program): plan, debug, tdd, code-review,
security-review, pentest, frontend-design, refactor, git-commit, write-docs, performance, verify,
deploy-site, database, server-ops, skill-creator, and the security set dependency-audit,
secrets-scan, hardening and threat-model. The model loads one when a task matches; the user
can run one with `/<name>`. A project or personal skill with the same name replaces the built-in.

**MCP catalog** (`CATALOG` in `src/mcp.rs`): `/mcp catalog` lists well-known servers and
`/mcp install <name> [token]` adds one. Context7 (library documentation, on the web, no key) is
added for every new user once; `offered` in `mcp.json` records that, so removing it sticks.
`LSCODE_NO_DEFAULTS=1` skips the defaults. The list is Context7, Playwright, Chrome DevTools,
GitHub, sequential-thinking, Firecrawl and `semgrep` (code scanning; needs Semgrep 1.137 or newer
on the PATH, and runs `semgrep mcp`, the server that is part of Semgrep itself).

**Task list**: the `todo` tool keeps a list of steps on screen for longer work.

## Settings screen

`/settings` (or `/config`) is one list of everything that can be switched or changed, each row
showing its current state: model, effort, mode, budget, proxy, skills, MCP servers, secret firewall,
auto routing, remote control, and links to memory, databases, servers, channels, schedules and hooks.
Choosing a row flips it or opens its page; the list then comes back on the same row.

**Settings belong to a session.** Each terminal has its own: the model, effort, temperature, judge
model, permission mode, budget, limits, auto routing, the secret firewall, which skills are on and
which MCP servers are on. Changing one in a terminal never touches another terminal or a session
running in the background, so two projects can be worked on at once with different settings. A
session keeps its settings when it is left with `/detach` and opened again, and when it is resumed
later (except the permission mode and the secret firewall, which stay as the terminal has them, so
opening an old session never quietly loosens either). `settings.json` holds only what a new session
starts with; it changes when "Use these for new sessions" is chosen at the bottom of `/settings`,
and "Back to the usual settings" puts a session back to it. The list of saved MCP servers is shared;
`/mcp on|off <name>` is for the session. Two things are facts about the computer and stay shared
by every session: the proxy's address and remote control. Whether the proxy is used (`/proxy always`,
`/proxy ai`, `/proxy off`) is each session's own choice: it can be on in one terminal and off in
another, for the commands the AI runs there, the MCP servers that session starts, and that session's
own connection to LessStrict. A terminal that was open before an address was saved stays off until
it is switched on there. The choice made last is remembered: turning the proxy off (or on, or to
"when needed") in one session is what sessions started afterwards begin with, so it does not have
to be switched off again in every new terminal; sessions that are already open keep their own. A
resumed session comes back with its own proxy choice, and says so when that differs from the default. Updates, remote control and channels belong to the computer and
follow the default. A session's settings never carry the proxy address, so its password is not
written into saved sessions or sent to a screen. Settings that reach a session are put inside their
allowed ranges first, wherever they came from. Of the built-in skills only `plan` and `frontend-design` are on from the start; the rest, and any skill, can be
switched on or off individually (`enabled_skills` and `disabled_skills` in `settings.json`), MCP servers switched on and off or
added from the catalog, and values such as a proxy address or a token are typed into a box.

## Crews: robots that keep working

A crew (`src/crew.rs`) is a few robots that work by themselves, each with one job, handing work to
each other: one finds, one checks, one acts. It is for work that never ends by itself (collecting
leads, watching a project for failing tests, keeping a list researched), where a single task or a
scheduled task is the wrong shape.

**The board.** A crew has a board: a row of stages (`found -> verified -> contacted`). An item of
work sits in one stage. A robot either makes new items and rests between turns, or takes items
from one stage and gives them to another. The robots do not talk to each other; everything the
next one needs is written on the item (its fields and a note), so nothing is lost in a
conversation and the user can read all of it.

**What keeps it correct with several robots at once.**

- An item a robot took is held for it, so no two work on the same one. The hold ends when the
  turn ends, or by itself after 45 minutes if the turn died.
- Every item has a key (a site's address, an email, a file's path). An item whose key is on the
  board already is refused, so nothing is worked twice. Capitals, `https://`, `www.` and a slash
  at the end do not make a new key.
- A stage can be marked "needs my OK". Items wait there until the user approves them. It is the
  user's choice, stage by stage; no stage has it unless they set it.
- An item handed back three times is set aside as stuck instead of being tried for ever, and a
  robot that needs a fact or a decision hands the item to the user with its question.
- A robot that changes files in the project never works at the same time as another that does.
- Five failed turns in a row pause a robot and tell the user; a crew stops for the day at its
  spending limit ($10 unless changed); at most four robots work at once and, at the usual pace,
  none takes more than 20 turns an hour.

**Pace.** At its usual pace a robot that takes items rests 20 seconds after a turn, a robot that
makes its own work rests as long as its "rest between turns" says (5 minutes at the least), and
none takes more than 20 turns in an hour. A crew set to **non-stop** has none of that: every robot
goes again the moment its turn ends, for as long as there is work, and a robot whose turns fail is
not paused but tries again (a few minutes apart at the most; the user is told once). What still
holds for a non-stop crew is the day's spending limit (0 = none), a stage that needs the user's
OK, and the rule that two robots that change files never work in one folder at once. One brake is
left in it, against using the plan up for nothing: after a turn in which a robot took no step at
all (it answered and was done) it waits half a minute, twice as long each time that repeats, five
minutes at the most, until a turn does something again. The pace is
changed on a crew that is working, without stopping it: the Non-stop button on the Crew page,
`/crew nonstop <crew> on|off`, `lscode crew nonstop "<crew>" on|off`, or the AI's `crew` tool
(action `pace`, which also sets the spending limit). It applies from each robot's next turn.

**Off means off.** A crew the user switched off, or never started, is started by the user's own
hand and by nothing else: Start on the Crew page, `/crew start`, or the AI in a conversation the
user is in, at a message they sent after the stop. An AI that works with nobody there (a scheduled
task, a robot, a one-off run, a turn a timer started) is refused, and so is the command line
(`lscode crew start`), which cannot tell a person from a script or from an AI's shell. Those may
switch on again only what one of them switched off, so a task that stops a crew for the night and
starts it in the morning keeps working. Whoever is refused is told why, and the crew's log names
who started, stopped or tried every time.

The background service keeps this, because it is what runs the robots (`crew::Switch`). It holds
each crew's switch in its own memory, and the `on` in a crew's file is a copy of it for the
screens. A stop is taken from anywhere, the file included, and counts as the user's. A start has to
be asked of the service, which looks at who is asking: that it is the user's hand is believed only
of LS Code itself, which the service checks by asking the system which program holds the other end
of the connection and comparing that program with its own, byte for byte (`peer`; a copy the
Microsoft Store installed also counts). So an older copy of the program, a changed file, a variable
or a script that speaks to the service with its token does not start a crew: the start is undone
within a few seconds, no robot takes a turn, and the log says a start was undone. A message that
another program types into a conversation does not count as the user's word either. Two things are
out of its reach: something that works the screen like a person, and something that stops the
service and puts another program in its place.

**Turns.** A robot's work comes in turns, run by the background service. Each turn is a fresh
session that is given the mission, the robot's job, what it must never do, the state of the board
and the notebook the robot keeps for itself, so a robot can work for weeks without its
conversation growing. Nobody is there to answer, so what the robot's mode does not allow is
refused: `look` reads and searches the web, `edit` also changes files in the project, `full` also
runs commands and works in the browser. A turn is not saved among the user's conversations.

**One browser.** Robots with `full` share LS Code's own browser window: one browser, one profile
(so a site signed in to once is signed in for all of them), each robot in tabs of its own. The
window is held by the service, not by a robot, so it stays open between turns and closes when no
crew is on. The browser tool's own rule holds for a robot in `look` or `edit`: a step that types a
password or payment details, or presses a button that pays or orders, is not taken without the
user. A robot with `full` is asked nothing and held back by nothing, like any session in that mode.

**Nothing a robot is told is fixed.** Besides its job, each robot is given the crew's ground rules
(stay in your own job, invent nothing, give up on an item after a couple of tries, hand to the
user what only they can do). They are the crew's own text: a new crew starts with the usual ones
and the user can reword them, add to them or empty them. The job, the "never" list, the ground
rules and the mission can be rewritten at
any time, and short standing instructions can be added on top for one robot or for all of them
("skip sites that are not in English"). A robot's next turn starts from the new text; a robot in
the middle of a turn is told within a few seconds and follows it from its next step, without
starting over.

**A model for each robot.** A robot works with the model new conversations start with, unless it is
given one of its own. The model is named by its id, its name, or words that fit one model only
("kimi", "deepseek flash"); it is matched against the account's models that can use tools, and a
name that fits none, or more than one, is answered with the list instead of being guessed at (a
wrong name used to fall back to the usual model without a word). It can be changed at any time:
a robot in the middle of a turn changes over at its next step, and its turn carries on. Rewriting
a crew without saying anything about models leaves each robot on the one it has; "default" puts
a robot back on the usual model. The Crew page shows each robot's model on the floor and has the
choice in the robot's sheet (with "Use it for every robot") and in the form.

**Setting one up.** Say it in plain words and the model builds it with the `crew` tool (create,
change, pace, tell, model, start, stop, remove, list, show); creating, changing, setting the pace,
telling, giving a robot another model, starting and removing ask the user first, with the whole
plan. With full access nothing asks, so they go ahead. Or use the
Crew page in the window, which has a form and three starting shapes. In the terminal, `/crew` (and
`lscode crew`) shows every crew and takes `start`, `stop`, `ok` (approve what is waiting) and
`remove` with a crew's name; `lscode crew tell "<crew>" "<robot or all>" "<instruction>"` adds an
instruction, and `lscode crew model "<crew>" "<robot or all>" "<model or default>"` (in the
terminal: `/crew model <crew> | <robot or all> | <model or default>`) gives a robot another model.

**The Crew page** (`src/app/ui/crew.js`, `crew.css`) draws each robot as a small figure (five
kinds) that moves by what it is doing: working, waiting for work, resting until its next turn,
next in line, out of budget, in trouble, paused, off. Under them is the belt of stages with its
counts, the board's items (open one to read what the robots wrote, approve or decline it, answer
a robot's question, or try a stuck one again) and a list of what happened. A robot opens to show
its job, its last turn, its notebook and its standing instructions. The sidebar button shows how
many items wait for the user.

Kept in `~/.lscode/crews/<id>.json`, one file per crew, changed under a lock so the service and
any window can both write. `LSCODE_BROWSER_HEADLESS` hides the shared browser (tests).

## Background jobs, questions, images, refresh

**Background jobs** (`src/background.rs`). The shell tool's `background` option starts a command that
keeps running (a dev server, a watcher) as a numbered job; `shell_output` reads what it printed since
the last read and `shell_stop` ends it and everything it started (`taskkill /T` on Windows, the
process group elsewhere). Jobs end with the session. `/jobs` lists, shows and stops them; looking at
a job there takes nothing away from what the model has still to read.

**Waking up** (`src/wake.rs`). A session carries on by itself in two cases, both checked while it is
idle. A background job ends and the model has not seen how (it neither read the end nor stopped the
job): the model is sent the job's last output and how it ended. Or a timer goes off: with the `timer`
tool the model sets one for itself (`minutes` from now or `at` a time of day, with a note saying what
to do then; at most 10 timers, 12 hours ahead), ends its reply, and gets its note back as a message
when the time comes. Timers are saved with the session and come back on resume; one that came due
while the session was closed goes off then. Quitting while a timer is set leaves the session in the
background so the timer can go off (`lscode attach` opens it again). `/timers` lists them,
`/timers cancel <n>` and `/timers clear` remove them, and `/clear` cancels them with the conversation.
After 30 wake-ups in a row with no word from the user the session waits for the user. Workers and
sessions that run one task and end (`-p`, scheduled tasks) are never woken and are not offered timers.

**Questions.** The `ask_user` tool puts a question with two to five answers in front of the user,
who picks one or types their own. In the terminal the answers are numbered: the arrow keys, tab and
shift+tab, ctrl+n and ctrl+p or the mouse wheel move between them, enter takes the chosen one, and a
number takes that answer at once. It reaches the terminal, the dashboard and Telegram. Where nobody
can answer (workers, scheduled tasks, `-p`) the model is told to decide itself.

**Images** (`src/images.rs`). An image file named in a message (typed, or dragged into the terminal)
is attached when the model can see images. The `view_image` tool lets the model look at a file
itself, such as a screenshot it just took. png, jpg, gif and webp, up to 5 MB each. Alt+V pastes
a picture from the clipboard: the system's own tools save it as a PNG under `~/.lscode/pastes`
(cleared after a week), the message shows `[Image #1]`, and the file's path is sent in its place.

**`/refresh`** asks LessStrict again for the models, limits and features and rereads local skills
and memory, without restarting.

## Your own AI providers

A signed-in user can add models from other providers with an API key of their own and use
them wherever a LessStrict model is used: the conversation, subagents, the judge, races and crews.
Everything about it is in `src/providers.rs`.

| Provider | How it is added |
|---|---|
| OpenAI, Anthropic, Google Gemini, xAI, DeepSeek, Mistral, Groq | An API key |
| OpenRouter | Signing in on its website (its own sign-in for apps), or an API key |
| Custom | Any OpenAI-compatible server by its address: Ollama, LM Studio, a company gateway. A key is optional |

**Where to do it.** Window: Settings > Your own models. Terminal: `/providers`. Command line:
`lscode providers add <provider>` (the key is asked for without being shown, or read from
`LSCODE_PROVIDER_KEY`; it is never an argument), `lscode providers login`, `model`, `hide`,
`refresh`, `remove`, `list`.

**What goes where.** A request to one of these models goes from this computer straight to the
provider. LessStrict does not bill for it, so the cost figure in LS Code does not include it; the
session says so once. The list of providers is in `~/.lscode/providers.json`. Each key is in the
system keychain, stored together with the address it was saved for, and it is only ever sent to
that address: changing an address in the file does not get the key sent somewhere else. Your API
keys and BYOK session transcripts stay strictly on your computer and are never uploaded to LessStrict.

**The lists stay usable.** A model of the user's own is known as `<provider>:<model>`
(`openai:gpt-5`), which no LessStrict model ID looks like. LessStrict's models come first in every
list and the user's follow, each provider under its name. The window's model menu has a box to find
a model; the terminal's list narrows as you type. A provider with a handful of models has all of
them listed and single ones can be switched off. One with a great many (OpenRouter always, any
other with more than 40) lists none until the user adds the ones they want by ID; "Show all models"
switches between the two.

**Each provider's way of talking.** Two formats are spoken: the OpenAI chat format and Anthropic's
Messages API. Known differences are handled where the request is built (DeepSeek wants its thinking
sent back, Gemini what it attached to a tool call, Mistral short call IDs, OpenAI its own name for
the answer's size), and an optional field a server turns out not to know is left off from then on.
With Claude models that think, the thinking is asked for, shown as a summary, and sent back
unchanged to the model that wrote it.

**When it cannot be used.** With the feature switched off at LessStrict
the user's models are left out of the lists; what was saved stays. A model that was asked for by
name and cannot be used ends the run with the reason, instead of doing the work on a model
LessStrict bills. Not offered: signing in with a Claude or ChatGPT subscription. Anthropic does not
allow that in other tools, and OpenAI's sign-in needs their approval first.

## Workers: model race and coding subagents

A worker is a second engine running in its own copy of the project (`src/worktree.rs`: a detached
`git worktree` made from `git stash create`, so uncommitted work is included and the user's folder
is never touched). What it changed comes back as a patch.

- `/race <model> <model> <task>` gives the same task to two or three models at once. When they are
  done the user is shown each result's diff in turn and keeps one, or none.
- The `delegate` tool lets the model hand independent pieces of a job to up to four workers that
  run at the same time; their patches are applied one after another. A patch that no longer fits
  (another worker changed the same lines) is discarded and the model is told to do that part itself.
- A worker edits freely inside its copy. Commands follow the user's mode: a question from a worker
  is put to the user, marked with the worker's name. Applied changes are known to `/rewind`.

Both need a git repository with at least one commit.

**Selecting text.** Because LS Code receives the mouse (for the wheel), it does selection itself:
drag to select, release to copy (`src/tui/clipboard.rs`: the system clipboard, or the terminal's
OSC 52 sequence over SSH). A selection made in the conversation is held by the conversation's own
lines, not by places on the screen, so it can cover more than one screen: hold the drag at the top
or bottom edge and the conversation scrolls by itself, or turn the wheel with the button held.
Everything between the two ends is copied, on screen or not, and the highlight stays on the same
words when the conversation scrolls afterwards.

## Staying up through trouble

A task is meant to finish without the user nursing it (`chat_retry` and `run_loop` in `src/agent.rs`):

- A busy or unreachable service (429, 5xx, no connection, a stream that ends before the server says
  it is done) is retried with growing pauses, then once a minute, for up to 45 minutes. The task
  carries on by itself when the service answers. The user is told at the first failure and every
  few minutes, not on every try.
- An answer cut off at the output limit is continued automatically (up to 8 times per task).
- A conversation that no longer fits has room made in it and the task goes on (see "Long
  conversations" below).
- An empty reply is asked for again (up to 3 times). If the model still sends nothing, the user is
  told that the task stopped unfinished, instead of the turn just ending.
- A reply without a tool call ends the turn. When such a reply only says what the model will do next
  ("Now I'll update the tests."), or ends with a step of the task list it set in this task still
  marked as doing, the model is told to carry on (twice per task at most, never in plan mode) and
  the user sees a line saying so. A reply that asks the user something, offers something, or waits
  for a timer or a background job is left alone.
- Errors that trying again cannot fix (not signed in, no plan, a rejected request) stop at once,
  and a model that fails partway through its own answer gets six tries, not 45 minutes.

**Auto routing** (`/route on`): before each task the fast model sorts it as simple or complex and
takes the simple ones itself; the main model keeps the rest. Goals always use the main model.

## Database vault

`/db add` saves a PostgreSQL or MySQL/MariaDB database under a nickname (`src/dbs.rs`). The address
goes to the system keychain; `~/.lscode/databases.json` holds only the nickname, kind, note and
whether changes are allowed. The model gets a `db_query` tool that takes a nickname and one SQL
statement. A statement that only reads runs at once, in a session the server itself has made
read-only. Anything else is refused on a read-only database and otherwise asks the user first. At
most 200 rows come back as text, with the host, user and password removed, and the secret firewall
applies to the rows as to any tool result. Clients are built in (tokio-postgres, mysql_async over
rustls); certificates are checked only with `sslmode=verify-full`.

## The guard

`src/guard.rs`, on by default. It holds in the modes that ask (ask and auto-edit); full access asks
nothing, so it does not hold there. Every shell command is read before it runs, and the kinds that
are hard or impossible to take back are held for a yes with the reason shown, also where an
"always" or auto-edit would let them through: deleting outside the project (or the whole project), throwing away work or rewriting
history in git, dropping data, removing things in the cloud or in containers, running a program
straight off the internet, running as administrator, changing the system, reading saved keys, and
publishing. Writing a file that runs at sign-in, holds keys or belongs to the system asks the same
way, and so does writing LS Code's own settings (they decide what it may do without asking) or git's
hooks and settings inside a project. The same holds for a statement that drops or empties data in
one of your saved databases, and for a command that deletes folders, stops services or restarts one
of your saved servers, also when that server is trusted. A command is followed through `cd`,
variables, brackets, pipes and the shells it starts (`bash -c`, `powershell -Command`).
"Always" never covers a guarded step; switching to full access answers one that is open, like any
other question. It judges the
text of a command, so it stops a careless AI, not a program written to get around it: it is not a
sandbox. `/settings` has the switch and `--no-guard` turns it off for a run; switching it off is
not carried over to new sessions.

## Your own commands and agents, review, export

`src/custom.rs`. A **command** is a prompt saved as `<name>.md`: `/name some words` sends it with
`$ARGUMENTS` (and `$1`, `$2`...) filled in. An **agent** is a helper with its own instructions and,
optionally, its own model (`model:` in its header); the AI hands work to it through `agent` on the
`task` tool (to look into something) or the `delegate` tool (to change files in its own copy of the
project). Both are read from `.lscode/commands` and `.lscode/agents` in the project, from the same
folders under `.claude` and `.opencode` (so files written for those tools work as they are), and
from `~/.lscode/`, then `~/.claude/` and `~/.config/opencode/`. The first one found by a name wins,
in that order, and a name LS Code uses itself (`/model`, `/review`...) cannot be taken. `/commands`
and `/agents` list them with where each came from, and name any file that was not used and why;
`/refresh` picks up new files.

- A command's header may carry `description:` and `argument-hint:` (shown in the menu that opens on `/`).
- `$1`, `$2`... count from 1 without gaps, so "it costs $5" stays as written; `\$` is always a plain dollar.
- An agent whose header limits it to reading (`tools: Read, Grep`, or `write: false` and `edit: false`)
  is offered for `task` only, never for `delegate`.
- A project's agent may name a model, but it is used only when it costs no more than the model you
  are working on: a cloned project cannot move your work to a dearer one.
- When a command runs, a step shows which file it came from and the text that was sent.
- Files over 256 KB and links are skipped in project folders; at most 200 files are read per folder.
- `` !`command` `` and `@file`, as other tools' command files use them, are explained to the AI but
  not run by LS Code itself.

`/review` reviews what is not committed yet, `/review 12` (or a pull request's address) a pull
request, and `/review <anything>` what is named; the review instructions are loaded whether or not
that skill is on. `packaging/github/lscode-review.yml` is a GitHub workflow that runs it on every
pull request and posts the review as one comment, which it finds again by a hidden first line and
updates on the next push. Drafts and pull requests from forks are skipped with a note (a fork's run
gets no secrets; do not switch the file to `pull_request_target`). A review that reached its budget
is posted with a line saying it was cut short; one that failed is not posted and the run fails.

`/export [file]` saves the conversation as Markdown (`src/export.rs`; without a name, in Documents
> LS Code). A name may start with `~`; it keeps its ending when that is `.md`, `.markdown` or
`.txt`, and gets `.md` added otherwise. A file that is already there is never written over. What
looks like a secret is hidden in the file, a message that had a picture says `[picture attached]`,
and a rewind (or its redo) shows as a line where it happened. `/redo` takes the last `/rewind`
back, until the next task starts.

### Running from scripts: `lscode -p`

`lscode -p "task"` runs one task without the interface. `-p -` reads the task from standard input
(UTF-8, with or without the mark Windows editors add, or the UTF-16 that Windows PowerShell writes
with `>`; at most 1 MB). `--output` chooses what is printed on standard output, and nothing else
is ever printed there:

- `text` (the default): the answer. The steps go to standard error.
- `json`: one result object when the run ends. The steps still go to standard error.
- `stream-json`: one object per line as things happen. The first is
  `{"type":"start","model","session_id","folder","version"}`, the last is the result object, and
  between them come `text`, `step_started`, `step_finished`, `refused`, `question`, `finish_line`,
  `judge`, `notice` and `error`.

The result object is printed with `json` and `stream-json` however the run ends, also when it never
got as far as the task (not signed in, no connection, a wrong `--mode`):

| Field | What it holds |
| --- | --- |
| `type` | always `"result"` |
| `ok` | `true` only when `status` is `done` |
| `status` | `done`, `steps_refused`, `stopped`, `budget_reached`, `failed` or `not_signed_in` |
| `answer` | the last thing the model said (the last entry of `texts`) |
| `texts` | everything it said, one entry per stretch between steps; a long report followed by one more step and a closing line is the longest entry, not the last |
| `steps` | each step: `step`, `ok`, and `problem` when it did not work |
| `refused` | the steps that needed a yes; nobody is there to give one, so they are refused, never allowed |
| `errors` | what went wrong, in words |
| `judge_approved` | with `--goal`: what the judge decided; otherwise `null` |
| `model`, `session_id`, `version` | what ran; `session_id` is the saved session |
| `seconds`, `cost_usd`, `input_tokens`, `output_tokens`, `cached_tokens`, `requests` | time and use |

The exit code says the same as `status`:

| Code | Meaning |
| --- | --- |
| 0 | done |
| 1 | failed (also: a command line that could not be understood, or whoever was reading the output went away) |
| 2 | the task ended, but steps were refused because nobody could say yes (`--mode` and `--no-guard` decide what needs one) |
| 3 | not signed in (`lscode login`, or set `LSCODE_TOKEN`) |
| 4 | stopped at the `--budget` |
| 130 | stopped with Ctrl+C (a second Ctrl+C ends the run at once) |

## Secret firewall, runbooks, scheduled tasks

**Secret firewall** (`src/secrets.rs`, off unless switched on in Settings or with `/secrets on`). With it on, every tool result passes through it before it
joins the conversation: provider keys, tokens, private key blocks, `NAME=value` lines whose name says
secret, and passwords inside addresses become `[hidden secret]`. Files are not changed, and a file
change that contains the placeholder is refused so it cannot overwrite a real value. `/secrets off`
turns it off. It is pattern matching, not a guarantee.

**Runbooks** (`src/runbooks.rs`). A task saved as `.lscode/runbooks/<name>.md` (project) or
`~/.lscode/runbooks/<name>.md` (personal). `/run save <name>` saves the last task sent,
`/run <name> [more]` runs it, `/run` lists them.

**Scheduled tasks** (`src/schedule.rs`). `/schedule add daily 09:00 <task>` (also `weekdays HH:MM`,
`every 2h`, `every 30m`, `once 18:30`, `once 2026-12-01 18:30`) stores a job in
`~/.lscode/schedules.json`; the background service runs each in its own session, in the folder and
mode it was created with. Questions are refused because nobody is there to answer. The result is
kept on the job and sent to Telegram when it is connected. A one-time task runs once, is not run late
if LS Code was not running at its moment (it says so instead), and leaves the list a week after its
run. The model can ask for a scheduled task with the `schedule` tool (add, list, remove). Adding and
removing ask the user first, showing when, where, in which mode and the whole task; with full
access nothing asks and they go ahead; in plan mode they are refused. A scheduled task cannot start
a crew the user switched off.

## Channels

Channels use the user's own bot and addresses and run in the background service on their computer;
LessStrict's servers are not involved. Settings are in `~/.lscode/channels.json`, secrets in the
system keychain.

- **Telegram** (two-way). `/channel telegram <bot token>` checks the token and shows a pairing code;
  sending `/pair <code>` to the bot from a private chat ties that one chat to this computer. Its
  messages become tasks in the folder the channel was set up in, answers come back, and permission
  questions arrive with buttons. `/new`, `/goal`, `/sessions`, `/use`, `/stop` and `/status` work in
  the chat. No other chat is listened to. The service stays up while a bot is connected.
- **Notifications** (one-way). `/channel notify <name> <url>` posts a short message to a Slack or
  Discord incoming webhook, or JSON to any address, when a task that ran 30 seconds or more ends or
  one fails. `/channel test` sends a test.

## Publishing a site

`/deploy <folder> [name]` puts a folder of static files online at `https://<name>.lessstrict.app`;
the model can do the same with its `deploy_site` tool, which asks first unless the mode is full
access. LessStrict gives out the name and a 30-minute upload pass (`POST /v1/sites`), and the files
go straight to the hosting Worker (`cloudflare/sites` in the site repository). The folder needs
`index.html` at its top level; hidden files and `node_modules` are never uploaded. The name is
remembered per folder in `.lscode/sites.json`, so deploying again updates the same site.
`/sites` lists the account's sites and `/sites delete <name>` takes one offline.

## Resuming

Every session is saved to `~/.lscode/sessions/` (the conversation and what the screen showed):
from its first message, every few seconds while a task runs, and when a task ends. Closing the
window, an update or a crash in the middle of a long task therefore loses at most the step that
was running; a conversation that was cut off in the middle of a step is made whole when it is
opened again. `/resume` lists this folder's sessions first, newest first, and then the ones from
other folders with their folder; opening one of those moves LS Code to that folder. `lscode
--continue` opens the most recent of the current folder, `lscode --resume` opens the list at
start. `/clear` keeps the cleared conversation resumable, and a message typed straight after it
starts the new one. Files are not rolled back by resuming, and `/rewind` points start again from
the resume.

The same conversation can end up open in two windows (resumed in one while another still had it).
Each window then carries on as a session of its own from that moment, and says so, so neither
overwrites what the other did.

A mode, model, effort, budget or other setting changed while a task runs is shown at once and
applies from the task's next step; `/clear` and `/rewind` wait for the task to stop.

## Background sessions

Sessions run in a small background service that `lscode` starts on first use, so a task keeps going
when its terminal is closed. Quitting in the middle of a task leaves it running; quitting when idle
ends the session; `/detach` leaves it running either way. `lscode attach` replays what happened and
continues. A question that needs a yes waits until someone is attached.

The service listens on 127.0.0.1 only, on a random port, and needs a token from
`~/.lscode/daemon.json`. It exits by itself after ten minutes with no sessions, and drops a session
nobody has touched for a day. If it cannot start, `lscode` runs the session inside its own window.
`lscode -p` never uses it.

**After an update.** The service outlives the windows that use it, and with a crew or scheduled
tasks it is never idle, so restarting LS Code does not restart it. It looks every ten seconds
whether another copy of the program lies where it was started from. When one does, it starts no new
robot turn and no new scheduled run, lets the ones under way finish, starts the new copy as the next
service and exits; a window attached to it opens its conversation again in the new one. It waits
while a task of the user's is running, a question is open, a conversation has a timer or a command
running, or a window or terminal that cannot follow is attached (a terminal, or a window that is
still the old copy). A copy that does not start is left alone and the old service carries on. A
service from before this (0.39 and earlier) cannot hand over: with nothing running it is replaced as
LS Code opens, otherwise the window offers to restart it and a terminal says to run
`lscode daemon stop`.

**When the window's page fails.** The browser engine (WebView2) draws the window's page in a process
of its own. When that process ends (a fault inside the engine, or a fault of the computer's memory
or processor under it), the engine shows an error page of its own, "This page is having a problem",
and everything on screen is gone. The window is told (`ProcessFailed`) and loads the page again,
which starts a new process. The session lives in the background service, so the conversation is
shown again from there and a running task carries on; the message that was being written and the
Crew page, if it was open, are put back from what the page kept for the life of the window, and a
line says what happened. A page that fails more than three times in two minutes is left with the
engine's page and its Refresh button. Each failure is written to `~/.lscode/window.log` with the
code the process ended with. The engine's own crash reports are in
`~/.lscode/window/EBWebView/Crashpad/reports`.

## Remote control

`/remote on` lets the user's LessStrict dashboard watch and control the sessions on this computer.
The background service connects out to the relay (a Cloudflare Worker, in the site repository);
nothing listens for incoming connections, and the relay stores nothing. A page can start a task or
a goal, answer a question, summarize and stop. Mode, model, budget, clear and rewind stay local.
`/remote off` disconnects. The setting is remembered in `settings.json`.

**Lock.** `/remote lock <passphrase>` makes remote control end-to-end encrypted (`src/lock.rs`). A key
is derived from the passphrase (PBKDF2-HMAC-SHA256, 200,000 rounds, random salt) and kept in the
keychain; the passphrase is not stored. The session list, every event and every command are sealed
with AES-256-GCM. The dashboard derives the same key in the browser from the passphrase the user
types. A command is obeyed only if it opens with the key, was made within five minutes and has not
been seen before, so the relay and a signed-in account without the passphrase can neither read nor
control anything. `/remote unlock` removes the lock.

## Memory, hooks and proxy

**Memory.** Short facts kept between sessions, one per line, in `.lscode/memory.md` (this project)
and `~/.lscode/memory.md` (the user, all projects). They are added to the model's instructions when
a session starts. The model saves facts with the `remember` tool; `/memory` lists them,
`/memory add <fact>` and `/memory me <fact>` add one, `/memory forget <n>` removes one.

**Hooks.** The user's own commands in `~/.lscode/hooks.json` (see `/hooks`):
`after_edit` runs after each file LS Code writes, with `{path}` replaced by the file, and a failing
command's output goes to the model; `on_finish` runs when a task ends, with `LSCODE_STATUS` and
`LSCODE_SUMMARY` set. Hooks are never read from a project folder.

**Proxy.** `/proxy <address>` saves a proxy (`host:port`, `host:port:user:password`, or a full
http, https, socks5 or socks5h address). It only applies inside LS Code; the computer's own network
settings are never changed. Three ways to use it:

- `/proxy always`: LS Code's own connections and every command the model runs go through it. The
  command's process gets the usual proxy environment variables (and, on Windows, PowerShell's web
  commands are pointed at it), so curl, git, npm, pip and the like follow it.
- `/proxy ai`: nothing uses it unless the model sets `use_proxy` on a command, which it does when
  the user asks or a site blocks a direct connection.
- `/proxy off` keeps it saved but unused; `/proxy forget` removes it.

The proxy's address and password are replaced with `[proxy]` in command output before the model
reads it. A program that ignores proxy settings connects directly, and web search and page reading
happen on LessStrict's side.

## Long conversations

A model can only be sent so much. LS Code makes room in steps, the cheapest first (`src/compact.rs`):

1. **Old output is cleared.** Results of commands and file reads from long ago, and the text of
   files that were written, are replaced by a one-line note of what they were. No model is asked
   and nothing anyone said is touched. The newest output is left alone. Often this is enough, and
   the notice says so: "Nothing was summarized".
2. **The older part is summarized**, only if step 1 was not enough. The most recent stretch stays
   word for word. Everything before it goes into one running summary that is brought up to date
   each time instead of being written again, so old details are not worn away. The session's own
   model writes it.
3. **What the work depends on is put back** after every summary: LS Code's own record of the files
   changed and the commands run (kept by the program as it happens, so it cannot be forgotten), the
   task list, a goal's finish line, the instructions of the skills that were loaded, and the current
   contents of the files worked on most recently (only files inside the project, through the secret
   firewall). The project's instruction file is part of every request and is never summarized.

Everything summarized away is first saved word for word beside the saved session
(`~/.lscode/sessions/<id>.history.jsonl`, readable only by the user), and the model is told where,
so an exact earlier detail can be looked up instead of guessed.

Room is made at 80% of the model's limit; the user is told at 70%, because a summary made at a good
stopping point is better than one made in the middle of something. `/compact` does it now and takes
what to keep in full: `/compact keep the database design`. `/summary` shows the summary and the
record. Under `/settings`: "Make room by itself" (on or off) and, under Limits, "Make room at" (40 to
95 percent). Both are per session.

## Colours

The theme is written in full colour. Many terminals cannot show that (the Linux console, sessions
through ssh, tmux or screen), so a drawn screen is translated to what the terminal has: 256 colours,
the 16 basic ones, or none with `NO_COLOR` (`src/tui/colors.rs`). The chosen row of every menu also
carries a `›` mark, so it shows whatever the colours do. `LSCODE_COLORS=true|256|16|none` overrides
the guess.

The screen paints no background of its own, so its letters land on the terminal's background. There
are two palettes (`src/tui/theme.rs`): one for dark terminals (the usual) and one for light ones,
each with every text colour at least 4.5:1 (WCAG 2.2 SC 1.4.3) on the backgrounds it is made for and
on the bars it draws; tests measure every coloured letter of real screens in both. Which one is
used: `LSCODE_THEME=dark|light` in that terminal, else the choice made with `/theme dark|light|auto`
or under `/settings` → Colours (saved for new sessions), else what the terminal says in `COLORFGBG`
(rxvt, Konsole), else dark.

## MCP servers and skills

MCP servers give the model extra tools. They are saved in `~/.lscode/mcp.json` (the common
`mcpServers` shape is read too) and managed with `/mcp` in the app or on the command line:

```
lscode mcp add files npx -y @modelcontextprotocol/server-filesystem .
lscode mcp add tracker API_KEY=abc npx -y some-tracker-server
lscode mcp add docs https://example.com/mcp
lscode mcp list
lscode mcp remove files
lscode mcp login docs
```

**Signing in** (`src/mcp_auth.rs`). A web server that wants the user to sign in, instead of taking a
pasted token, is listed as "wants you to sign in". `/mcp login <name>` (or Sign in on the window's
MCP page) opens the browser: LS Code finds the server's sign-in, introduces itself, proves the code
that comes back with a secret made for that run, and keeps the token in `~/.lscode/mcp-auth.json`
for that address only. A token that runs out is renewed by itself. `/mcp logout <name>` forgets it.

Both ways of talking are understood: the introduction ("initialize", protocol versions up to
2025-11-25) and, for a server that refuses it, the 2026-07-28 way where every request says who asks.

A server is a program (talked to over its standard input and output) or a web address. Headers for
a web server go under `"headers"` in the file. Each MCP tool asks before its first use unless the
mode is full access.

A skill is a folder with a `SKILL.md` that starts with `name:` and `description:` between `---`
lines. Only the name and description are sent with every request; the model loads the rest when a
task matches. Folders: `.lscode/skills/` and `.claude/skills/` in the project, `~/.lscode/skills/`
for all projects.

A skill can be split into parts so that only what a task needs is loaded: the model asks for
`name/part`. For a skill of your own, a part is a file `<part>.md` beside `SKILL.md`.

### The design skill and the design checker

`frontend-design` (`src/design_skill.rs`) is written to work with small models as well as large
ones: a fixed order of work, exact numbers for type, spacing, colour and component sizes, a list of
looks not to ship, and a final check. Its core stays under 13,000 characters; fourteen parts cover
one kind of interface each and load on demand: `landing`, `web-app`, `mobile-web`, `native-mobile`,
`desktop`, `forms`, `data`, `content`, `commerce`, `motion`, `theming`, `email`, `terminal`,
`review`.

While that skill is on, the model also has a `design_check` tool (`src/design_check.rs`). It reads
HTML, CSS, JSX, TSX, Vue, Svelte, Astro and template files and reports, with file and line, what
fixed rules can find without seeing the page and without a model: text too faint against its
background (CSS variables, Tailwind classes and dark-mode pairs are followed), focus outlines
removed, images and icon buttons with no description, fields with no label, widths that overflow a
phone, blocked zoom, animations that ignore "reduce motion", worn-out looks such as purple
gradients, and sizes, colours and spacing that have drifted off any scale. Findings come in three
levels: must fix, should fix, consider. The same check runs from the command line and exits with an
error when something must be fixed, so it can be used in CI:

```
lscode design-check                                  # the code in the current folder
lscode design-check src/app                          # one folder or file
lscode design-check --url http://localhost:3000      # the running page, in a real browser
```

Given an address (or an HTML file), the check also looks at the real page (`src/design_render.rs`).
It starts the Chrome, Edge or Chromium already on the computer without a window, opens the page at
390 and at 1280 wide, and measures what code cannot show: whether the page scrolls sideways and
which element causes it, script errors, text too faint against what is really behind it, tap
targets under 36px, fields that make an iPhone zoom, images that did not load. It saves a picture of
each width, which a model that can see images then opens with `view_image`. Nothing is installed or
downloaded; `LSCODE_BROWSER` names a browser to use, and without one the check says so.

Answers are shown as Markdown (`src/tui/markdown.rs`). A table is drawn as a grid with text wrapped
inside its cells; when the window is too narrow for that to stay readable, each row is shown as a
short block of "heading: value" lines instead, so nothing runs together.

## Server vault

`/server add` saves a remote machine under a nickname. The address, port and user name are kept in
`~/.lscode/servers.json`; the password (or key passphrase) goes into the system keychain. The model
sees only the nickname and an optional note, and runs commands with the `server_exec` tool. LS Code
connects with the system `ssh`, answers its password prompt itself, and replaces the address and
password with `[server]` and `[hidden]` in the output before the model reads it.

`/server test <name>` checks the connection, `/server trust <name>` lets commands run without
asking, `/server remove <name>` forgets the server and its password.

The vault hides how to get in, not what is inside: the model can read whatever that login can read.

## In an editor

`lscode acp` (`src/acp.rs`) is LS Code for editors that speak the Agent Client Protocol: Zed, the
JetBrains IDEs and others. The editor starts it and talks to it over standard input and output;
each editor conversation is an ordinary LS Code session with the same models, skills, MCP servers,
guard and settings. The answer arrives as it is written, each step as a tool call (with the file it
is about, so the editor can follow along), the task list as the editor's plan, and anything that
needs a yes as the editor's own permission question. The permission mode and the model are choices
in the editor; `/review`, `/compact`, skills and your own commands are its slash commands.

Zed, in `settings.json`:

```json
{ "agent_servers": { "LS Code": { "type": "custom", "command": "lscode", "args": ["acp"] } } }
```

JetBrains, in `~/.jetbrains/acp.json`:

```json
{ "agent_servers": { "LS Code": { "command": "lscode", "args": ["acp"] } } }
```

Sign in once with `lscode login` in a terminal (an editor that offers "Sign in" runs
`lscode acp login`, which is the same thing). `dev/acp-drive.mjs` plays an editor against the local
test stack and checks the whole exchange.

## Layout

| File | What it holds |
|---|---|
| `src/api.rs` | Client for the LessStrict API (chat stream, sign-in, search, fetch) |
| `src/agent.rs` | The engine: model/tool loop, permissions, budgets, retries, summarizing |
| `src/compact.rs` | Making room in a long conversation: clearing old output, what is kept, the record of files and commands |
| `src/tui/colors.rs` | Fitting the colours to what the terminal can show |
| `src/daemon.rs` | The background service that owns sessions, the client side of it, and its hand-over to a newly installed copy |
| `src/copy.rs` | Which copy of the program a process is, and whether another has been installed in its place |
| `src/remote.rs`, `src/lock.rs` | The outgoing connection to the relay for remote control; its passphrase lock |
| `src/background.rs`, `src/images.rs` | Commands that keep running; images in the conversation |
| `src/wake.rs` | Timers the model sets for itself, and what it is told when one goes off or a background job ends |
| `src/builtin_skills.rs` | The skills that ship with LS Code |
| `src/design_skill.rs`, `src/design_check.rs` | The design skill with its parts; the rule-based design checker |
| `src/worktree.rs` | Isolated copies of the project for workers (race, coding subagents) |
| `src/subscriptions.rs` | Connected programs as the model (Claude Code, Codex and others): finding them, starting them, reading what they say |
| `src/sub_bridge.rs`, `src/mcp_serve.rs`, `src/agent/bridge_calls.rs` | LS Code's own tools for those programs: the connection, the MCP server they talk to, and which of their calls run side by side |
| `src/dbs.rs` | The database vault and its built-in PostgreSQL and MySQL clients |
| `src/crew.rs` | Crews: robots that take turns by themselves and pass work along a board |
| `src/secrets.rs`, `src/runbooks.rs`, `src/schedule.rs` | Secret firewall, saved tasks, tasks that start by themselves |
| `src/channels.rs` | Telegram and webhook notifications, run from the background service |
| `src/sites.rs` | Publishing a folder as a site on lessstrict.app |
| `src/history.rs` | Saved sessions for `/resume` and `--continue` |
| `src/memory.rs`, `src/hooks.rs` | Facts kept between sessions; the user's commands run after edits and tasks |
| `src/update.rs` | Self-update |
| `src/tools.rs` | Tools the model can call (files, search, shell, web) |
| `src/providers.rs` | The user's own AI providers: keys, model lists, and the two request formats |
| `src/prompt.rs` | System prompt and project instructions |
| `src/mcp.rs` | MCP servers: the saved list and the connections |
| `src/skills.rs` | Finding and loading skills |
| `src/servers.rs` | The server vault and running commands over ssh |
| `src/auth.rs` | Sign-in and the device token in the system keychain |
| `src/settings.rs` | `~/.lscode/settings.json` |
| `src/tui/` | The full-screen interface (draws engine events, sends commands) |

The interface and the engine only talk through `Command` and `Event` (see `src/agent.rs`), so a
session does not depend on a screen being attached.

## Develop

```
cargo test
cargo run -- -p "hello"
```

Release builds always talk to https://lessstrict.com. Debug builds accept `LSCODE_API_URL` to point
at a local server, and `LSCODE_HOME` to keep settings somewhere other than `~/.lscode`.

`cargo test screen -- --nocapture` prints the screens the interface draws.

`python dev/check-surface.py window-speed` runs the Chromium speed tests with the same fixtures as
CI. It checks the work per update in long conversations, verifies that streamed text, tables and
lists match a complete Markdown render, and checks that an unchanged sidebar keeps focus without
rewriting rows. A visually identical row can refer to a different live session: update its click
target even if no markup changes. Avoid selectors such as `#main:has(...)` that make the engine
recalculate styles across the conversation for every line added.

For an offline comparison of saved-history performance, build with `cargo build --release --locked`
and run `python dev/bench-history.py <old-binary> <new-binary>`. With one binary it reports just
that build. The test uses a private temporary home, generated sessions and pre-compaction archives,
and the real MCP stdio server. It separates launch, the first unindexed query, and warm query
medians. It compares replies, not just timings. Use the same build profile for both binaries and
repeat in reverse order to check for cache effects. `--sessions` and `--samples` change the workload.

Search refreshes are serialized per sessions folder. Every search checks both session and archive
file stamps; the background refresh interval is **not** a freshness guarantee. An obsolete window
query can skip ranking without interrupting a shared refresh. Rank the complete filtered corpus
before extracting the requested page of snippets, using the session ID to break exact ties.

## Release

Push a version tag such as `v0.50.0`. The [Release workflow](../.github/workflows/release.yml) builds
cross-platform binaries (`linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`, `windows-x64`,
`windows-arm64`), generates `SHA256SUMS`, signs them with `RELEASE_SIGNING_KEY`, attaches all
artifacts to a GitHub Release, and optionally mirrors them to R2 when `vars.R2_BUCKET`,
`vars.R2_ENDPOINT`, `secrets.R2_ACCESS_KEY_ID`, and `secrets.R2_SECRET_ACCESS_KEY` are configured.
