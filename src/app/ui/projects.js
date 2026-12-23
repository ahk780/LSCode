// The conversations on the left, and the folder a conversation works in. A conversation belongs
// to the folder it was started in, so any number of projects can be worked on side by side:
// opening another conversation leaves a running task at work in the background. The list is one
// list, the conversation used last on top; each row says when it was used and which project it
// is in. The folder is chosen where a conversation is started, under the message box. It builds
// on app.js.
"use strict";

S.pinned = [];
S.hiddenProjects = [];
const keyOf = (path) => String(path || "").replace(/[\\/]+$/, "").replace(/\//g, "\\").toLowerCase();
// The last part of a folder's path is the project's name: C:\Users\you\users is "users".
const nameOf = (path) => String(path || "").replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
const stored = (k, fallback) => { try { return JSON.parse(localStorage.getItem(k)) ?? fallback; } catch { return fallback; } };
const store = (k, v) => { try { localStorage.setItem(k, JSON.stringify(v)); } catch {} };
// The folder of the conversation being opened is shown at once, before the program has answered.
const nowCwd = () => (S.opening && S.opening.cwd) || (S.state && S.state.cwd) || S.cwd || "";
const isNew = () => !S.busy && !S.loading && $("feed").childElementCount === 0;

// The list is newest first: the conversation used last is on top. "Used last" is when a task was
// last started in it (or, for one changed elsewhere, when it was last saved). It is not every
// save: a conversation at work is saved every few seconds, and an order by that would shuffle the
// rows under the mouse while two of them work. So a row moves to the top once, when its task
// starts, and then holds still until something new happens.
S.rank = new Map();
function rankOf(id, updated, busy) {
  const now = Date.now() / 1000;
  let r = S.rank.get(id);
  if (!r) { r = { rank: updated || now, upd: updated || 0, busy, idleAt: 0 }; S.rank.set(id, r); return r.rank; }
  if (busy) {
    // A task has started. (Opening a conversation that is at work shows it as idle for a moment
    // before its state arrives; that is not a start, so one right after being busy is not counted.)
    if (!r.busy && now - r.idleAt > 15) r.rank = now;
    r.upd = Math.max(r.upd, updated || 0);
  } else {
    if (r.busy) r.idleAt = now;
    // The save that ends a task is part of that task, not something new.
    if ((updated || 0) > r.upd) { if (now - r.idleAt > 45) r.rank = updated; r.upd = updated; }
  }
  r.busy = busy;
  return r.rank;
}
const busyNow = (id) => (S.state && S.state.session === id && S.busy) || !!liveOf(id);
function newestFirst(list) {
  const rank = new Map(list.map((x) => [x.id, rankOf(x.id, x.updated, busyNow(x.id))]));
  return [...list].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || rank.get(b.id) - rank.get(a.id) || b.updated - a.updated || a.id.localeCompare(b.id));
}
// When each project was last opened in this window: opening one is using it.
S.openedAt = new Map();
S.lastHere = null;
// A conversation at work in the background, found by the saved conversation it is (O(1) map index).
let liveMap = new Map(), liveSrc = null;
const liveOf = (savedId) => {
  if (liveSrc !== S.running) {
    liveSrc = S.running;
    liveMap = new Map();
    for (const r of S.running) if (r.saved) liveMap.set(r.saved, r);
  }
  return liveMap.get(savedId) || null;
};

// Every folder that has a conversation, is at work, was added by hand, or is open now: the one
// used last on top. This is what the folder menu under the message box offers.
function projectList() {
  const here = keyOf(nowCwd());
  const hidden = new Set(S.hiddenProjects.map(keyOf));
  const projects = new Map();
  const project = (cwd) => {
    const k = keyOf(cwd);
    if (!projects.has(k)) projects.set(k, { key: k, cwd, running: [], sessions: [], latest: 0 });
    return projects.get(k);
  };
  if (here) project(nowCwd());
  for (const p of S.pinned) project(p);
  for (const r of S.running) project(r.cwd).running.push(r);
  if (here && here !== S.lastHere) { S.lastHere = here; S.openedAt.set(here, Date.now() / 1000); }
  for (const s of S.sessions) { const p = project(s.cwd); p.sessions.push(s); p.latest = Math.max(p.latest, rankOf(s.id, s.updated, busyNow(s.id))); }
  for (const p of projects.values()) p.latest = Math.max(p.latest, S.openedAt.get(p.key) || 0);
  return [...projects.values()]
    .filter((p) => p.key === here || p.running.length || !hidden.has(p.key))
    .sort((a, b) => b.latest - a.latest || nameOf(a.cwd).localeCompare(nameOf(b.cwd)));
}

// ---------- The list ----------
// What each row is: its words, how it stands, and what a click on it opens. `key` names the row
// for as long as it is on the list, so a row is drawn once and then only changed: it keeps its
// place under the pointer, and the sign that it is working keeps moving.
function listItems() {
  const find = $("find").value.trim().toLowerCase();
  const current = S.state ? S.state.session : "";
  const fits = (title, cwd) => !find || (title || "").toLowerCase().includes(find) || nameOf(cwd).toLowerCase().includes(find);
  const known = new Map(S.sessions.map((s) => [s.id, s]));
  const items = [];
  // The conversation on screen, while it is new and so not saved yet. One that is being left for
  // another is not shown as open any more.
  if (!find && !known.has(current) && !(S.opening && S.opening.key)) {
    items.push({ key: "cur", title: (S.state && S.state.title) || S.asked || "New conversation", cwd: nowCwd(), current: true, state: S.busy ? (S.question || S.permission ? "waiting" : "working") : "idle", when: "Now" });
  }
  // A conversation at work that is saved is shown once, as its saved row (which then opens the one
  // at work); only one that has nothing saved yet gets a row of its own.
  for (const r of S.running) {
    if (known.has(r.saved) || (r.saved && r.saved === current) || !fits(r.title, r.cwd)) continue;
    items.push({ key: `run:${r.id}`, title: r.title, cwd: r.cwd, live: r, state: r.waiting ? "waiting" : "working" });
  }
  for (const s of newestFirst(S.sessions)) {
    if (!fits(s.title, s.cwd)) continue;
    const isCurrent = s.id === current;
    const live = isCurrent ? null : liveOf(s.id);
    const state = isCurrent ? (S.busy ? (S.question || S.permission ? "waiting" : "working") : "idle") : live ? (live.waiting ? "waiting" : "working") : "idle";
    const parent = known.get(s.parent_session);
    const fork = !s.parent_session ? "" : parent?.title ? `Forked from "${parent.title}"` : `Forked from ${s.parent_session}`;
    items.push({ key: s.id, saved: s, pinned: !!s.pinned, title: s.title, cwd: s.cwd, current: isCurrent, live, state, when: ago(s.updated), canDelete: !isCurrent && !live, fork });
  }
  // The row the user has just chosen is the open one from the click on, before the program answers.
  if (S.opening && S.opening.key) for (const it of items) { it.current = it.key === S.opening.key; if (it.current) it.canDelete = false; }
  return items.slice(0, 160);
}
const WHEN = { working: "Working", waiting: "Needs you" };

// Opens the conversation of a row: the one at work as it is (a second copy is never started
// beside it), a saved one from its file.
function openItem(it) {
  if (it.current) return;
  // Another conversation's task list must not stay in the panel while this one loads.
  forgetPlan();
  beginLoad({ key: it.key, id: it.saved ? it.saved.id : it.live.saved || "", attach: !!it.live, title: it.title || "", cwd: it.cwd });
  // The row, the title and the folder follow the click at once.
  drawTop();
  drawList();
  post(it.live ? { t: "attach", id: it.live.id } : { t: "resume", id: it.saved.id });
}

const Rows = new Map(); // key → the row on the page
const REDUCED_MOTION = window.matchMedia("(prefers-reduced-motion: reduce)");
const calmMotion = () => REDUCED_MOTION.matches;
function makeRow(key) {
  const row = el("div", "session row");
  row.dataset.key = key;
  const open = el("button", "open");
  const t = el("span", "t");
  const m = el("span", "m");
  const when = el("span", "when");
  const fork = el("span", "fork-tag", "⎇");
  fork.hidden = true;
  const proj = el("span", "proj");
  proj.append(el("i", "pbadge"), el("span", "pname"));
  m.append(when, fork, proj);
  open.append(t, m);
  open.addEventListener("click", () => { if (row.item) openItem(row.item); });
  // At the end of the first line: the sign that it is working, the pin toggle, and the cross that deletes it.
  // Both pin and del are siblings of .open (never nested inside <button class="open">).
  const sign = el("i", "sign");
  sign.setAttribute("aria-hidden", "true");
  const pin = el("button", "pin");
  pin.type = "button";
  pin.title = "Pin conversation to top";
  pin.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 2.5h5l-.8 4.2 2.1 2.1v1.2H8.6v3.5L8 14.5l-.6-1V10H4.2V8.8l2.1-2.1z"/></svg>';
  pin.addEventListener("click", (e) => {
    e.stopPropagation();
    const it = row.item;
    if (!it || !it.saved) return;
    const next = !it.saved.pinned;
    it.saved.pinned = next;
    post({ t: "pin_session", id: it.saved.id, pinned: next });
    drawSessions();
  });
  const del = el("button", "del", "×");
  del.type = "button";
  del.title = "Delete this conversation";
  del.addEventListener("click", () => {
    const it = row.item;
    if (!it || !it.canDelete) return;
    // Asked twice: the first press arms it for a moment.
    if (!del.classList.contains("sure")) {
      del.classList.add("sure");
      del.textContent = "Delete?";
      clearTimeout(del.timer);
      del.timer = setTimeout(() => { del.classList.remove("sure"); del.textContent = "×"; }, 3500);
      return;
    }
    post({ t: "delete_session", id: it.saved.id });
    S.sessions = S.sessions.filter((x) => x.id !== it.saved.id);
    drawSessions();
  });
  row.append(open, sign, pin, del);
  row.parts = { open, t, when, fork, proj, badge: proj.firstChild, pname: proj.lastChild, pin, del };
  return row;
}
// Writes only what changed, so nothing that is in motion starts again.
const setText = (node, text) => { if (node.textContent !== text) node.textContent = text; };
function fillRow(row, it) {
  // Clicks must use the latest saved/live objects even when nothing visible changed. Compare
  // the displayed values, not those objects: a pin can also change in place between polls.
  const prev = row.item;
  row.item = it;
  if (prev && prev.title === it.title && prev.cwd === it.cwd && prev.current === it.current &&
      prev.state === it.state && prev.when === it.when && prev.pinned === it.pinned &&
      prev.canDelete === it.canDelete && prev.fork === it.fork && !!prev.saved === !!it.saved) return;
  const p = row.parts;
  const title = it.title || "(no title)";
  setText(p.t, title);
  setText(p.when, WHEN[it.state] || it.when || "");
  p.fork.hidden = !it.fork;
  if (it.fork) p.fork.title = it.fork;
  const project = nameOf(it.cwd) || "";
  setText(p.pname, project);
  const letter = project.slice(0, 1).toUpperCase();
  if (p.badge.dataset.l !== letter) p.badge.dataset.l = letter;
  // The project's own colour (look.js), so its rows are found at a glance.
  const hue = String(typeof hueOf === "function" ? hueOf(project) : 40);
  if (row.dataset.hue !== hue) { row.dataset.hue = hue; row.style.setProperty("--h", hue); }
  row.classList.toggle("current", !!it.current);
  row.classList.toggle("live", it.state !== "idle");
  row.classList.toggle("waiting", it.state === "waiting");
  row.classList.toggle("pinned", !!it.pinned);
  row.dataset.id = it.saved ? it.saved.id : "";
  row.dataset.cwd = it.cwd || "";
  const about = `${title}\n${it.cwd}`;
  if (p.open.title !== about) p.open.title = about;
  p.open.setAttribute("aria-current", it.current ? "true" : "false");
  const said = it.state === "working" ? `${title}, working, in ${project}` : it.state === "waiting" ? `${title}, waiting for you, in ${project}` : `${title}, ${it.when || ""}, in ${project}`;
  if (p.open.getAttribute("aria-label") !== said) p.open.setAttribute("aria-label", said);
  p.pin.hidden = !it.saved;
  if (it.saved) {
    p.pin.classList.toggle("on", !!it.pinned);
    p.pin.setAttribute("aria-pressed", String(!!it.pinned));
    p.pin.title = it.pinned ? "Unpin conversation" : "Pin conversation to top";
    p.pin.setAttribute("aria-label", `${it.pinned ? "Unpin" : "Pin"} ${title}`);
  }
  p.del.hidden = !it.canDelete;
  if (it.canDelete) p.del.setAttribute("aria-label", `Delete the conversation ${title}`);
}

// While a conversation is being put on screen the list waits: everything that conversation ever
// did passes by in a moment, and the list is drawn once when it is all here (see endLoad).
// Coalesce back-to-back calls (e.g. drawTop + setBusy + drawSheet in one batch) into one frame.
let sessionsRaf = 0;
drawSessions = function () {
  if (S.loading || sessionsRaf) return;
  sessionsRaf = requestAnimationFrame(() => { sessionsRaf = 0; if (!S.loading) drawList(); });
};
let drawnFind = null;
let prevKeys = [];
function drawList() {
  const box = $("sessions");
  const find = $("find").value.trim().toLowerCase();
  const items = listItems();
  const first = Rows.size === 0;
  const nextKeys = items.map((it) => it.key);
  const orderChanged = nextKeys.length !== prevKeys.length || nextKeys.some((k, i) => k !== prevKeys[i]);
  // Rows that move are slid to their new place, not jumped there: where each one was is noted
  // first. Skip FLIP layout reads completely when the row keys and order have not changed.
  const moving = orderChanged && !first && !calmMotion() && find === drawnFind && !document.hidden;
  // Only what is in view is slid: a row that moves out of sight, from one place to another, has
  // nobody watching it, and a long list would set off an animation for every row it has.
  const top = moving ? box.scrollTop : 0, bottom = moving ? top + box.clientHeight : 0;
  const inView = (y, h) => y + h > top && y < bottom;
  const was = new Map();
  if (moving) for (const [k, n] of Rows) if (!n.hidden) was.set(k, n.offsetTop);
  const keys = new Set(nextKeys);
  const leaving = [];
  for (const [k, n] of Rows) {
    if (keys.has(k)) continue;
    Rows.delete(k);
    const h = moving && n.isConnected && !n.hidden ? n.offsetHeight : 0;
    leaving.push([n, h && inView(was.get(k), h) ? h : 0]);
  }
  // Batch offsetHeight reads above before mutating classes/animations to avoid layout thrashing.
  for (const [n, h] of leaving) {
    if (!h) { n.remove(); continue; }
    n.classList.add("going");
    const a = n.animate([{ height: `${h}px`, opacity: 1 }, { height: "0px", opacity: 0 }], { duration: 170, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
    a.onfinish = a.oncancel = () => n.remove();
  }
  let before = box.firstElementChild;
  const added = new Set();
  // Rows on their way out and non-row decorations (date-group headers, empty notices) stay skipped
  // so unchanged rows are never shuffled in the DOM.
  const isMeta = (n) => n.classList.contains("going") || n.classList.contains("none") || n.classList.contains("side-group") || n.classList.contains("studio-fts-wrap") || n.classList.contains("side-empty");
  const skipGoing = () => { while (before && isMeta(before)) before = before.nextElementSibling; };
  for (const it of items) {
    let row = Rows.get(it.key);
    if (!row) { row = makeRow(it.key); Rows.set(it.key, row); added.add(row); }
    fillRow(row, it);
    skipGoing();
    if (before === row) before = row.nextElementSibling;
    else box.insertBefore(row, before);
  }
  let none = box.querySelector(":scope > .none");
  if (!items.length) {
    if (!none) { none = el("div", "none"); box.appendChild(none); }
    setText(none, find ? "No conversation matches." : "Your conversations appear here.");
  } else if (none) none.remove();
  // Apply date-group headers and filter visibility before measuring post-move FLIP positions so
  // headers never cause false jump animations.
  if (typeof window.decorateSessions === "function") window.decorateSessions();
  if (moving) {
    const deltas = [], arrived = [];
    for (const [k, n] of Rows) {
      if (n.hidden) continue;
      const from = was.get(k), to = n.offsetTop, h = n.offsetHeight;
      if (added.has(n)) { if (inView(to, h)) arrived.push(n); }
      else if (from !== undefined && from !== to && (inView(from, h) || inView(to, h))) deltas.push([n, from - to]);
    }
    for (const n of arrived) n.animate([{ opacity: 0, transform: "translateY(-6px)" }, { opacity: 1, transform: "none" }], { duration: 200, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
    for (const [n, by] of deltas) n.animate([{ transform: `translateY(${by}px)` }, { transform: "none" }], { duration: 240, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
  }
  prevKeys = nextKeys;
  drawnFind = find;
  drawWhere();
}

// ---------- Where a conversation works: chosen under the message box ----------
// On a new conversation the folder is changed right there, before the first message. A
// conversation that has begun stays in its folder; the same menu then starts a new one elsewhere.
function drawWhere(list) {
  const here = keyOf(nowCwd());
  const fresh = isNew();
  setText($("where-name"), nameOf(nowCwd()) || "Choose a folder");
  const button = $("where").querySelector(".select-btn");
  const title = `${nowCwd()}\n${fresh ? "Choose the folder this conversation works in" : "This conversation works in this folder. Choose another to start a new conversation there."}`;
  if (button.title !== title) button.title = title;
  const menu = $("where").querySelector(".menu");
  const projects = (list || projectList()).slice(0, 12);
  const whereSig = JSON.stringify([here, fresh, projects.map((p) => [p.key, p.cwd])]);
  if (menu.dataset.sig !== whereSig) {
    menu.dataset.sig = whereSig;
    const wasOpen = !menu.hidden;
    menu.textContent = "";
    menu.appendChild(el("div", "menu-head", fresh ? "Work in" : "Start a new conversation in"));
    for (const p of projects) {
      const b = el("button", p.key === here ? "on" : "");
      b.setAttribute("role", "option");
      b.append(el("span", "n", nameOf(p.cwd)), el("span", "d", short(p.cwd)));
      b.title = p.cwd;
      b.addEventListener("click", () => {
        closeMenus();
        if (p.key === here && fresh) return;
        // What is on screen fades out first; an empty conversation has nothing to fade.
        if ($("feed").childElementCount) beginLoad();
        post({ t: "new_in", cwd: p.cwd });
        $("input").focus();
      });
      menu.appendChild(b);
    }
    const open = el("button", "open-folder");
    open.append(el("span", "n", "Open folder…"), el("span", "d", "Choose any folder on this computer"));
    open.addEventListener("click", () => { closeMenus(); post({ t: "new_in" }); });
    menu.appendChild(open);
    menu.hidden = !wasOpen;
  }

  // The same project, named before the title.
  let chip = $("project-chip");
  if (!chip) {
    chip = el("button", "project-chip");
    chip.id = "project-chip";
    chip.addEventListener("click", (e) => { e.stopPropagation(); $("where").querySelector(".select-btn").click(); });
    $("top").insertBefore(chip, $("title"));
  }
  const curCwd = nowCwd();
  const curName = nameOf(curCwd);
  const labelSpan = chip.querySelector(":scope > span");
  if (labelSpan) {
    if (labelSpan.textContent !== curName) labelSpan.textContent = curName;
  } else if (chip.textContent !== curName) {
    chip.textContent = curName;
  }
  if (chip.title !== curCwd) chip.title = curCwd;
  const wf = $("welcome-folder");
  const wfText = short(curCwd);
  if (wf && wf.textContent !== wfText) wf.textContent = wfText;
}

$("add-project").addEventListener("click", () => post({ t: "new_in" }));
$("find").addEventListener("input", () => drawSessions());
// The list and the folder control follow what happens on screen: a new title, a task starting or
// ending, a question that waits for an answer.
const drawTopBase = drawTop;
drawTop = function () { drawTopBase(); drawSessions(); };
const setBusyBase = setBusy;
setBusy = function (on) { setBusyBase(on); drawSessions(); };
const drawSheetBase = drawSheet;
drawSheet = function () { drawSheetBase(); drawSessions(); };
// Update relative "5 min ago" labels in place every 30s without full sidebar/header teardown.
setInterval(() => {
  if (!S.boot || !(S.boot.ready || S.boot.signedIn) || document.hidden || S.loading) return;
  for (const row of Rows.values()) {
    const it = row.item;
    if (!it || it.state !== "idle" || !it.saved || !it.saved.updated) continue;
    const text = ago(it.saved.updated);
    if (it.when !== text) fillRow(row, { ...it, when: text });
  }
}, 30000);
