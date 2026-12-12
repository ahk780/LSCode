// How the AI's work is shown. Loaded last.
// Someone who does not read commands should still know what is going on: every step is named in
// plain words, steps that follow each other are one block that folds away when the AI moves on,
// the AI's plan is a checklist with a bar that fills, and the command, its output and the exact
// change are one click away. "Show technical details" in Settings brings the full view back.
S.simple = stored("simple", true);
S.group = null;
S.plan = null;
// The conversation the plan in the panel belongs to, and the last list each of the others set, so
// opening one again brings its own list back instead of an empty panel.
S.planFor = null;
S.planOf = new Map();

// ---------- Plain words for a step ----------
const fileName = (p) => String(p).split(/[\\/]/).filter(Boolean).pop() || String(p);
const hostOf = (u) => { try { return new URL(u).host.replace(/^www\./, ""); } catch { return String(u).replace(/^https?:\/\//, "").split(/[\/?#]/)[0]; } };
// A command with no note from the AI is named after what commands of its kind are for.
const COMMANDS = [
  [/^git\s+(status|diff|log|show|ls-files|ls-remote|branch\b(?!\s+-[dD]))/, "Checking what changed"],
  [/^git\s+add\b/, "Getting the changes ready to save"],
  [/^git\s+commit\b/, "Saving the changes"],
  [/^git\s+push\b/, "Sending the changes to GitHub"],
  [/^git\s+(pull|fetch)\b/, "Getting the latest version"],
  [/^git\s+clone\b/, "Downloading a project"],
  [/^git\s+(checkout|switch)\b/, "Switching to another version of the project"],
  [/^git\s+(reset|restore|stash|revert)\b/, "Undoing some changes"],
  [/^git\b/, "Working with the project's history"],
  [/^(npm|pnpm|yarn|bun)\s+(i|install|add|ci)\b|^pip3?\s+install\b|^cargo\s+(add|install)\b|^(python3?|py)\s+-m\s+pip\s+install\b/, "Installing what the project needs"],
  [/\b(typecheck|tsc)\b/, "Checking the code for mistakes"],
  [/\b(lint|eslint|clippy|prettier|fmt)\b/, "Checking the code's style"],
  [/\b(test|tests|pytest|jest|vitest|playwright)\b/, "Running the tests"],
  [/\b(build|compile)\b/, "Building the project"],
  [/^(npm|pnpm|yarn|bun)\s+(run\s+)?(dev|start|serve|preview)\b/, "Starting the app"],
  [/^(node|python3?|py|deno|bun|ruby|php|bash|sh|pwsh|powershell)\s+(?:-\S+\s+)*["']?([^\s"';|]+\.[a-z0-9]{1,5})/i, (m) => `Running the script ${fileName(m[2])}`],
  [/^(Remove-Item|rm|del|rmdir|rd)\b/i, "Deleting files"],
  [/^(Copy-Item|cp|copy|xcopy|robocopy)\b/i, "Copying files"],
  [/^(Move-Item|mv|move|Rename-Item|ren)\b/i, "Moving files"],
  [/^(New-Item|mkdir|md|touch)\b/i, "Creating a file or folder"],
  [/^(Get-ChildItem|ls|dir|tree|gci)\b/i, "Looking at the files"],
  [/^(Select-String|grep|rg|findstr|sls)\b/i, "Searching the files"],
  [/^(Get-Content|cat|type|head|tail|gc|more|less)\b/i, "Reading a file"],
  [/^(curl|wget|Invoke-WebRequest|Invoke-RestMethod|iwr|irm)\b/i, "Contacting a website"],
  [/^docker\b/i, "Working with Docker"],
  [/^ping\b/i, "Checking the connection"],
  [/^(Start-Sleep|sleep|timeout)\b/i, "Waiting a moment"],
  [/^(Set-Content|Add-Content|Out-File|echo|Write-Output)\b/i, "Writing some text"],
];
function nameCommand(command) {
  const parts = String(command).split(/\s*(?:;|&&|\|\||\n)\s*/).map((p) => p.trim()).filter((p) => p && !/^\$OutputEncoding\b|^cd\s|^Set-Location\b/i.test(p));
  for (const part of parts) {
    for (const [re, name] of COMMANDS) {
      const m = part.match(re);
      if (m) return typeof name === "function" ? name(m) : name;
    }
  }
  return "";
}
const BROWSER_WORDS = [
  [/^open (.+)$/, (m) => `opening ${hostOf(m[1])}`], [/^tabs/, () => "looking at the open tabs"], [/^(read|text|info)/, () => "reading the page"],
  [/^click/, () => "clicking"], [/^hover/, () => "pointing at something"], [/^type/, () => "typing"], [/^press (.+)$/, (m) => `pressing ${m[1]}`],
  [/^choose/, () => "choosing an option"], [/^scroll/, () => "scrolling"], [/^wait/, () => "waiting for the page"], [/^(back|forward)/, () => "going to another page"],
  [/^reload/, () => "loading the page again"], [/^use tab/, () => "switching tab"], [/^close/, () => "closing a tab"], [/^screenshot/, () => "taking a picture of the page"],
  [/^upload/, () => "attaching a file"], [/^run a script/, () => "running a script in the page"], [/^(console|network)/, () => "checking how the page behaves"],
  [/^device/, () => "changing the screen size"], [/^show/, () => "bringing the tab to the front"],
];
// The plain name of a step, and for a command the command itself without the AI's note.
function plainStep(summary, detail, access) {
  let command = null;
  if (access === "Shell") {
    command = detail || "";
    let said = "";
    if (command.startsWith("# ")) { const at = command.indexOf("\n"); said = command.slice(2, at < 0 ? undefined : at).trim(); command = at < 0 ? "" : command.slice(at + 1); }
    const background = summary.startsWith("Start in the background");
    const name = said || nameCommand(command) || (background ? "Starting something that keeps running" : "Running a command");
    return { title: name, command };
  }
  let m;
  if ((m = summary.match(/^Browser: (.+)$/))) {
    const acts = m[1].split(/,\s+/).map((a) => { for (const [re, f] of BROWSER_WORDS) { const x = a.trim().match(re); if (x) return f(x); } return ""; }).filter(Boolean);
    const said = [...new Set(acts)].slice(0, 3).join(", ");
    return { title: said ? `In the browser: ${said}` : "Working in the browser" };
  }
  if (summary === "Connect to the browser") return { title: "Connecting to your browser" };
  if ((m = summary.match(/^Search the web: (.+)$/))) return { title: `Searching the web for “${m[1]}”` };
  if ((m = summary.match(/^Open (https?:\/\/\S+)/))) return { title: `Reading ${hostOf(m[1])}` };
  if ((m = summary.match(/^Read (.+)$/))) return { title: `Reading ${fileName(m[1])}` };
  if ((m = summary.match(/^Edit (.+)$/))) return { title: `Changing ${fileName(m[1])}` };
  if ((m = summary.match(/^(?:Write|Create) (.+)$/))) return { title: `Writing ${fileName(m[1])}` };
  if ((m = summary.match(/^Delete (.+)$/))) return { title: `Deleting ${fileName(m[1])}` };
  if ((m = summary.match(/^List (.+)$/))) return { title: `Looking in ${m[1] === "." ? "the project folder" : fileName(m[1])}` };
  if ((m = summary.match(/^Check background job (\d+)/))) return { title: "Checking on a command that is still running" };
  if ((m = summary.match(/^Stop background job (\d+)/))) return { title: "Stopping a command that was left running" };
  if ((m = summary.match(/^Remember: (.+)$/))) return { title: `Remembering: ${m[1]}` };
  return { title: summary };
}
const kindOf = (summary, access) => (access === "Shell" || access === "Server" ? "run" : access === "Write" ? "edit" : access === "Browser" ? "browser" : access === "Web" ? "web" : /^(Read|List|Search|Find|Look|View)/.test(summary) ? "read" : "other");

// ---------- The plan: the AI's task list, with a bar that fills ----------
// The list belongs to the conversation on screen. Every place that puts another conversation, a new
// one or none at all on screen goes through forgetPlan(): a list set in one folder must not stay in
// the panel in the next. The program also says which conversation the panel is for (see planSet).
function forgetPlan() {
  S.plan = null;
  S.planFor = null;
  delete $("plan").dataset.open;
  drawPlan();
}
// "Tasks" in a conversation. `tasks` is the whole list as it stands, so the last one wins: an older
// conversation that is still working in the background cannot put its own list over the one here.
// A list always has an owner: without one it would be taken for the next conversation's.
function planSet(tasks, session) {
  const here = S.state && S.state.session;
  const owner = session || here || null;
  if (owner) S.planOf.set(owner, tasks);
  if (!here) {
    S.plan = null;
  } else if (owner === here) {
    S.plan = tasks;
    S.planFor = here;
  }
  drawPlan();
}
function drawPlan() {
  const box = $("plan");
  const p = S.plan;
  const done = p ? p.filter((i) => i.state === "done").length : 0;
  if (!p || !p.length || (!S.busy && done === p.length)) {
    if (!box.hidden) box.hidden = true;
    delete box.dataset.sig;
    return;
  }
  const open = box.dataset.open === "1";
  const pct = Math.round((done / p.length) * 100);
  const sig = `${open ? 1 : 0}|${done}/${p.length}|${p.map((i) => `${i.state}:${i.text}`).join("\n")}`;
  if (!box.hidden && box.dataset.sig === sig) return;
  box.dataset.sig = sig;
  const doing = p.find((i) => i.state === "doing") || p.find((i) => i.state !== "done");
  const nowText = done === p.length ? "Every step of the plan is done" : doing ? doing.text : "Working through the plan";
  const countText = `${done} of ${p.length}`;

  // Build skeleton once and patch in place so the progress bar smoothly transitions without blinking.
  if (!box._parts) {
    box.textContent = "";
    const head = el("button", "plan-head");
    const ring = el("span", "plan-ring");
    const now = el("span", "plan-now");
    const count = el("span", "plan-count");
    head.append(ring, now, count, el("span", "chev", "›"));
    head.addEventListener("click", () => { box.dataset.open = box.dataset.open === "1" ? "" : "1"; drawPlan(); });
    const bar = el("div", "plan-bar");
    const fill = el("i");
    bar.appendChild(fill);
    const list = el("div", "plan-list");
    list.hidden = true;
    box.append(head, bar, list);
    box._parts = { head, ring, now, count, fill, list };
  }
  const parts = box._parts;
  parts.head.setAttribute("aria-expanded", String(open));
  parts.head.title = open ? "Hide the plan" : "Show the whole plan";
  parts.ring.style.setProperty("--p", String(pct));
  if (parts.now.textContent !== nowText) parts.now.textContent = nowText;
  if (parts.count.textContent !== countText) parts.count.textContent = countText;
  parts.fill.style.width = `${(done / p.length) * 100}%`;
  parts.list.hidden = !open;
  if (open) {
    const listSig = p.map((i) => `${i.state}:${i.text}`).join("\n");
    if (parts.list.dataset.sig !== listSig) {
      parts.list.dataset.sig = listSig;
      const frag = document.createDocumentFragment();
      for (const i of p) {
        const row = el("div", i.state);
        row.append(el("span", "tick"), el("span", "", i.text));
        frag.appendChild(row);
      }
      parts.list.textContent = "";
      parts.list.appendChild(frag);
    }
  }
  box.hidden = false;
}
// `takePlan` reads a step's detail; `planSet` takes the list whole. Both end in the same panel.
function takePlan(detail, skipDraw) {
  const before = S.plan ? S.plan.filter((i) => i.state === "done").length : 0;
  const tasks = detail.split("\n").map((l) => ({ state: l.startsWith("[x]") ? "done" : l.startsWith("[>]") ? "doing" : "todo", text: l.slice(3).trim() })).filter((i) => i.text);
  S.plan = tasks;
  if (!skipDraw) drawPlan();
  // A step ticked off shows for a moment (avoid forced layout via offsetWidth).
  if (tasks.filter((i) => i.state === "done").length > before && !S.replaying) {
    const p = $("plan");
    p.classList.remove("tick");
    requestAnimationFrame(() => { p.classList.add("tick"); clearTimeout(p._tickT); p._tickT = setTimeout(() => p.classList.remove("tick"), 600); });
  }
  return tasks;
}

// ---------- Steps that follow each other are one block ----------
function openGroup() {
  if (S.group && S.group.el.isConnected && S.group.live) return S.group;
  const box = el("div", "worklog live few");
  const head = el("button", "worklog-head");
  const mark = el("span", "worklog-mark");
  mark.appendChild(el("i", "spinner"));
  const title = el("span", "worklog-title", "Working");
  const meta = el("span", "worklog-meta");
  head.append(mark, title, meta, el("span", "chev", "›"));
  const list = el("div", "worklog-list");
  box.append(head, list);
  head.addEventListener("click", () => box.classList.toggle("open"));
  $("feed").appendChild(box);
  $("welcome").hidden = true;
  if (window.onFeedChange) window.onFeedChange();
  S.group = { el: box, head, mark, title, meta, list, live: true, t0: Date.now(), steps: [] };
  return S.group;
}
const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
function sumUp(steps) {
  const count = (k) => steps.filter((s) => s.kind === k).length;
  const said = [];
  const [run, edit, read, web, browser] = ["run", "edit", "read", "web", "browser"].map(count);
  if (edit) said.push(`changed ${plural(edit, "file", "files")}`);
  if (run) said.push(`ran ${plural(run, "command", "commands")}`);
  if (read) said.push(`read ${plural(read, "file", "files")}`);
  if (web) said.push(`looked ${plural(web, "thing", "things")} up on the web`);
  if (browser) said.push(`worked in the browser ${browser === 1 ? "once" : `${browser} times`}`);
  const other = steps.length - run - edit - read - web - browser;
  if (other) said.push(said.length ? plural(other, "other step", "other steps") : plural(other, "step", "steps"));
  const text = said.length > 1 ? `${said.slice(0, -1).join(", ")} and ${said[said.length - 1]}` : said[0] || "";
  return text.charAt(0).toUpperCase() + text.slice(1);
}
const took = (ms) => { const s = Math.round(ms / 1000); return s < 1 ? "" : s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`; };
function drawGroup() {
  const g = S.group;
  if (!g) return;
  const running = g.steps.filter((s) => s.state === "running");
  const failed = g.steps.filter((s) => s.state === "failed").length;
  if (g.live) {
    g.title.textContent = running.length ? running[running.length - 1].title : g.steps.length ? "Thinking about the next step" : "Thinking";
    g.meta.textContent = g.steps.length > 1 ? `step ${g.steps.length}` : "";
  } else {
    g.title.textContent = sumUp(g.steps) || "Thought it through";
    g.meta.textContent = [failed ? `${plural(failed, "step", "steps")} had a problem` : "", took(g.ended - g.t0)].filter(Boolean).join(" · ");
  }
  g.el.classList.toggle("few", g.steps.length < 3);
  g.el.classList.toggle("problem", failed > 0);
}
function closeGroup() {
  const g = S.group;
  if (!g || !g.live) return;
  g.live = false;
  g.ended = Date.now();
  g.el.classList.remove("live", "open");
  g.mark.textContent = "";
  g.mark.appendChild(el("span", "done-mark", "✓"));
  for (const s of g.steps) if (s.state === "running") s.state = "stopped";
  if (!g.steps.length && !g.list.children.length) { g.el.remove(); S.group = null; return; }
  drawGroup();
}

const addBase = add;
add = function (node) {
  if (S.simple && node.classList && (node.classList.contains("tool") || node.classList.contains("think"))) {
    const g = openGroup();
    g.list.appendChild(node);
    follow();
    return node;
  }
  closeGroup();
  return addBase(node);
};

const toolCardBase = toolCard;
toolCard = function (e) {
  const access = accessName(e.access);
  const tasks = e.summary.startsWith("Tasks ") && e.detail;
  // `session` says which conversation set the list; without one (an older background service) it is
  // taken for the one on screen.
  if (tasks) planSet(takePlan(e.detail, true), idIn(e));
  // The plan has its own place above the message box; a card for every change to it would only repeat it.
  if (S.simple && tasks) { endStream(); endThinking(); return null; }
  const card = toolCardBase(e);
  if (!card) return card;
  card.dataset.kind = kindOf(e.summary, access);
  if (!S.simple) return card;
  const step = plainStep(e.summary, e.detail, access);
  const t = S.tools.get(e.id);
  const sum = card.querySelector(".tool-sum");
  sum.textContent = step.title;
  card.querySelector(".tool-head").title = "Show what was done exactly";
  if (t) {
    // The exact command or change stays behind a click.
    t.body.hidden = true;
    const pre = t.body.querySelector(".tool-detail");
    if (pre && step.command !== null && step.command !== undefined) {
      pre.textContent = step.command;
      t.body.insertBefore(el("div", "tool-label", "The command"), pre);
    } else if (pre && access === "Write") {
      const lines = (e.detail || "").split("\n").filter((l) => !l.startsWith("+++") && !l.startsWith("---"));
      const [plus, minus] = [lines.filter((l) => l.startsWith("+")).length, lines.filter((l) => l.startsWith("-")).length];
      if (plus || minus) { const d = el("span", "tool-delta"); if (plus) d.appendChild(el("b", "add", `+${plus}`)); if (minus) d.appendChild(el("b", "del", `−${minus}`)); card.querySelector(".tool-head").insertBefore(d, t.meta); }
      t.body.insertBefore(el("div", "tool-label", "The change"), pre);
    }
    t.title = step.title;
  }
  const g = S.group;
  if (g && g.live) { g.steps.push({ id: e.id, title: step.title, kind: card.dataset.kind, state: "running" }); drawGroup(); }
  setStatus(step.title);
  return card;
};

const toolDoneBase = toolDone;
toolDone = function (e) {
  const t = S.tools.get(e.id);
  toolDoneBase(e);
  if (!S.simple || !t) return;
  const shots = [...t.body.querySelectorAll("img.shot")];
  // What a step printed is for those who ask; a picture it made is for everyone.
  t.body.hidden = true;
  const out = t.body.querySelector(".tool-out");
  if (out && !t.body.querySelector(".tool-label.out")) t.body.insertBefore(el("div", "tool-label out", e.ok ? "What it answered" : "What went wrong"), out);
  if (!e.ok) { t.meta.textContent = `had a problem${t.meta.textContent ? " · " + t.meta.textContent : ""}`; t.card.title = "This step did not go through. The AI has seen that and deals with it. Click to see what happened."; }
  const g = S.group;
  if (g) {
    const s = g.steps.find((x) => x.id === e.id);
    if (s) s.state = e.ok ? "ok" : "failed";
    if (shots.length) {
      let strip = g.el.nextElementSibling;
      if (!strip || !strip.classList.contains("shots")) { strip = el("div", "shots"); g.el.after(strip); }
      for (const img of shots) strip.appendChild(img);
    }
    drawGroup();
  }
  setStatus("Thinking about the next step");
  follow();
};

// The block of work is finished when the task is, and the plan follows what is going on.
const setBusySteps = setBusy;
setBusy = function (on) {
  const was = S.busy;
  setBusySteps(on);
  if (!on) closeGroup();
  // A new task starts with a clean sheet; a plan that was finished is not carried into it.
  if (on && !was && S.plan && S.plan.every((i) => i.state === "done")) S.plan = null;
  drawPlan();
};
// The list is the conversation's own, so the panel is emptied whenever the conversation changes.
// A list set in one folder must not be left in the panel in the next; when the new conversation is
// there, its own list (if it has one) is drawn again.
const endLoadSteps = window.afterLoad;
window.afterLoad = function () {
  if (endLoadSteps) endLoadSteps();
  const session = S.state && S.state.session;
  drawPlanOf(session);
};
// Draw the list that belongs to `session`: its own, kept from before, or none.
function drawPlanOf(session) {
  S.plan = session ? S.planOf.get(session) || null : null;
  S.planFor = session || null;
  drawPlan();
}

// ---------- The switch in Settings ----------
const moreSettingsSteps = window.moreSettings;
window.moreSettings = function (body) {
  const g = el("section", "group");
  g.appendChild(el("h3", "", "Work"));
  const r = el("div", "row");
  const d = el("div");
  d.append(el("div", "n", "Show technical details"), el("div", "d", "Off: each step is named in plain words, and steps fold into one line when the AI moves on. On: every command, its output and each change are shown as they happen."));
  const b = el("button", "switch");
  b.setAttribute("role", "switch");
  b.setAttribute("aria-checked", String(!S.simple));
  b.id = "technical";
  b.setAttribute("aria-label", "Show technical details");
  b.addEventListener("click", () => { S.simple = !S.simple; store("simple", S.simple); closeGroup(); b.setAttribute("aria-checked", String(!S.simple)); toast(S.simple ? "Steps are shown in plain words from the next one on." : "Every command and its output are shown from the next step on."); });
  r.append(d, b);
  g.appendChild(r);
  const first = [...body.querySelectorAll("section.group")].find((s) => (s.querySelector("h3") || {}).textContent === "Work");
  if (first) first.appendChild(r); else body.prepend(g);
  if (moreSettingsSteps) moreSettingsSteps(body);
};

// ---------- A command that needs a yes: what it is for comes first, the command under it ----------
const drawSheetSteps = drawSheet;
drawSheet = function () {
  drawSheetSteps();
  const p = S.permission;
  if (!p || accessName(p.access) !== "Shell" || !p.detail || !p.detail.startsWith("# ")) return;
  const at = p.detail.indexOf("\n");
  const what = $("sheet").querySelector(".what"), pre = $("sheet").querySelector("pre");
  if (at < 0 || !what || !pre) return;
  what.textContent = p.detail.slice(2, at).trim();
  pre.textContent = p.detail.slice(at + 1);
};
