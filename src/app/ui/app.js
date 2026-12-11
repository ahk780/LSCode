// LS Code's window. It shows what the session does and sends back what the user chooses; the
// work itself happens in the same engine the terminal uses. Messages travel as JSON:
// `post` to the program, `ls.recv` from it.
"use strict";

const $ = (id) => document.getElementById(id);
const post = (m) => window.ipc.postMessage(JSON.stringify(m));
const ESC_MAP = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ESC_MAP[c]);
const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };

const S = {
  boot: null, models: [], settings: {}, state: null, totals: null, cwd: "",
  busy: false, started: 0, streaming: null, thinking: null, tools: new Map(),
  own: [], question: null, permission: null, replaying: false, sessions: [], running: [], mcp: [], attached: [],
  // A short id (the background service's) → the saved conversation it is. Both name the same thing.
  sessionsById: new Map(),
  lastEsc: 0, stick: true, asked: "", scopes: new Map(),
  // A conversation is being put on screen: it is built out of sight and shown once, at its end.
  loading: false, opening: null, unseen: new Set(), unseenThink: new Set(),
};
// Draws a part of the page again and puts the keyboard back where it was: on the control in the
// same place, so switching something with the keyboard does not throw the user out of the list.
const CONTROLS = "button, input, select, textarea, summary";
function keepFocus(box, draw) {
  const at = box.contains(document.activeElement) ? [...box.querySelectorAll(CONTROLS)].indexOf(document.activeElement) : -1;
  draw();
  if (at < 0 || box.contains(document.activeElement)) return;
  const again = box.querySelectorAll(CONTROLS)[at];
  if (again && again.offsetParent !== null) again.focus({ preventScroll: true });
}

// ---------- Markdown, drawn safely: everything is escaped first, then marked up ----------
const fmtInline = (t) => t.replace(/~~([^~\n]+)~~/g, "<del>$1</del>").replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>").replace(/(^|[^*\w])\*([^*\n]+)\*(?!\w)/g, "$1<em>$2</em>").replace(/(^|[^_\w])_([^_\n]+)_(?!\w)/g, "$1<em>$2</em>");
function inline(s) {
  s = esc(s);
  const codes = [];
  s = s.replace(/`([^`\n]+)`/g, (_, c) => { codes.push(c); return `\u0000${codes.length - 1}\u0000`; });
  const links = [];
  s = s.replace(/\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, label, url) => {
    links.push(`<a href="${url}">${fmtInline(label)}</a>`);
    return `\u0001${links.length - 1}\u0001`;
  });
  s = s.replace(/(^|[\s(])(https?:\/\/[^\s<)]+[^\s<).,;:!?])/g, (_, pre, url) => {
    links.push(`<a href="${url}">${url}</a>`);
    return `${pre}\u0001${links.length - 1}\u0001`;
  });
  s = fmtInline(s);
  s = s.replace(/\u0001(\d+)\u0001/g, (_, i) => links[+i]);
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[+i]}</code>`);
}
function md(text) {
  const lines = String(text).replace(/\r\n?/g, "\n").split("\n");
  const out = [];
  let i = 0;
  const para = [];
  const flush = () => { if (para.length) { out.push(`<p>${para.map(inline).join("<br>")}</p>`); para.length = 0; } };
  while (i < lines.length) {
    const l = lines[i];
    const fence = l.match(/^\s*(`{3,}|~{3,})\s*([^\s`~]*)(.*)$/);
    if (fence) {
      flush();
      const ch = fence[1][0], minLen = fence[1].length;
      const body = [];
      i++;
      while (i < lines.length) {
        const t = lines[i].trim();
        if (t.length >= minLen && t[0] === ch && [...t].every((c) => c === ch)) break;
        body.push(lines[i++]);
      }
      i++;
      const lang = fence[2].toLowerCase();
      out.push(`<pre${lang ? ` data-lang="${esc(lang)}"` : ""}><button class="copy">Copy</button><code>${window.highlight ? window.highlight(body.join("\n"), lang) : esc(body.join("\n"))}</code></pre>`);
      continue;
    }
    if (/^\s*\|.*\|\s*$/.test(l) && i + 1 < lines.length && /^\s*\|[\s:|-]+\|\s*$/.test(lines[i + 1])) {
      flush();
      const cells = (r) => r.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
      const head = cells(l);
      i += 2;
      const rows = [];
      while (i < lines.length && /^\s*\|.*\|\s*$/.test(lines[i])) rows.push(cells(lines[i++]));
      out.push(`<table><thead><tr>${head.map((c) => `<th>${inline(c)}</th>`).join("")}</tr></thead><tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join("")}</tr>`).join("")}</tbody></table>`);
      continue;
    }
    const h = l.match(/^(#{1,4})\s+(.+)$/);
    if (h) { flush(); const n = Math.min(h[1].length, 3); out.push(`<h${n}>${inline(h[2])}</h${n}>`); i++; continue; }
    if (/^\s*([-*_])\s*\1\s*\1[\s\1]*$/.test(l)) { flush(); out.push("<hr>"); i++; continue; }
    const li = l.match(/^(\s*)([-*+]|\d+[.)])\s+(.*)$/);
    if (li) {
      flush();
      const ordered = /\d/.test(li[2]);
      const items = [];
      while (i < lines.length) {
        const m = lines[i].match(/^(\s*)([-*+]|\d+[.)])\s+(.*)$/);
        if (m) items.push([m[1].length, m[3]]);
        else if (lines[i].trim() && /^\s{2,}/.test(lines[i]) && items.length) items[items.length - 1][1] += " " + lines[i].trim();
        else break;
        i++;
      }
      const base = items[0][0];
      let html = "";
      let open = false;
      const liHtml = (t) => {
        const chk = t.match(/^\[([ xX])\]\s+(.*)$/);
        if (chk) return `<li class="task-li"><span class="task-box${chk[1] !== " " ? " checked" : ""}" aria-hidden="true"></span><span>${inline(chk[2])}</span></li>`;
        return `<li>${inline(t)}</li>`;
      };
      for (const [indent, t] of items) {
        if (indent > base && open) { html = html.replace(/<\/li>$/, "") + `<ul>${liHtml(t)}</ul></li>`; }
        else { html += liHtml(t); open = true; }
      }
      out.push(`<${ordered ? "ol" : "ul"}>${html.replace(/<\/ul><\/li><ul>/g, "")}</${ordered ? "ol" : "ul"}>`);
      continue;
    }
    if (/^\s*>\s?/.test(l)) {
      flush();
      const q = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) q.push(lines[i++].replace(/^\s*>\s?/, ""));
      out.push(`<blockquote>${q.map(inline).join("<br>")}</blockquote>`);
      continue;
    }
    if (!l.trim()) { flush(); i++; continue; }
    para.push(l);
    i++;
  }
  flush();
  return out.join("");
}
// Splits streaming Markdown into finalized top-level blocks + one active trailing block so
// completed paragraphs and code blocks render once (preserving selection and code scroll).
// Tracks character offsets so each frame only parses newly arrived text from the last stable boundary.
function splitBlocksFrom(text, startPos) {
  const slice = startPos ? text.slice(startPos) : text;
  const hasCr = slice.includes("\r");
  const norm = hasCr ? slice.replace(/\r\n?/g, "\n") : slice;
  const blocks = [], starts = [];
  let cur = [], curStart = 0, fenceCh = "", fenceLen = 0, pos = 0;
  const push = () => {
    if (cur.length) {
      blocks.push(cur.join("\n"));
      starts.push(curStart);
      cur = [];
    }
  };
  const len = norm.length;
  while (pos <= len) {
    const nl = norm.indexOf("\n", pos);
    const hasNl = nl >= 0;
    const end = hasNl ? nl : len;
    const l = norm.slice(pos, end);
    const nextPos = hasNl ? nl + 1 : len + 1;
    if (fenceLen) {
      cur.push(l);
      const t = l.trim();
      if (hasNl && t.length >= fenceLen && t[0] === fenceCh && [...t].every((c) => c === fenceCh)) {
        fenceCh = ""; fenceLen = 0;
        push();
      }
      pos = nextPos;
      continue;
    }
    const f = l.match(/^\s*(`{3,}|~{3,})\s*([^\s`~]*)(.*)$/);
    if (f) {
      push();
      fenceCh = f[1][0]; fenceLen = f[1].length;
      curStart = pos;
      cur.push(l);
      pos = nextPos;
      continue;
    }
    if (!l.trim()) {
      push();
      pos = nextPos;
      continue;
    }
    if (!cur.length) curStart = pos;
    cur.push(l);
    pos = nextPos;
  }
  push();
  // Always advance stablePos to the exact start of the trailing active block (blocks[last]).
  const nextStablePos = !hasCr && blocks.length > 1 ? startPos + starts[blocks.length - 1] : startPos;
  return { blocks, nextStablePos };
}
const OPEN_FENCE_RE = /^\s*(`{3,}|~{3,})\s*([^\s`~]*)\n([\s\S]*)$/;
function renderStream(st, final) {
  if (!st.done) { st.done = []; st.tail = null; st.tailText = ""; st.stablePos = 0; st.openCode = null; }
  const { blocks, nextStablePos } = splitBlocksFrom(st.text, st.stablePos);
  if (!blocks.length) return;
  const stableCount = blocks.length - 1;
  if (stableCount > 0) {
    st.openCode = null;
    for (let i = 0; i < stableCount; i++) {
      const b = el("div", "md-blk");
      b.innerHTML = md(blocks[i]);
      if (st.tail) st.node.insertBefore(b, st.tail);
      else st.node.appendChild(b);
      st.done.push(blocks[i]);
    }
    if (nextStablePos > st.stablePos) st.stablePos = nextStablePos;
    st.tailText = "";
  }
  if (!st.tail) {
    st.tail = el("div", "md-blk");
    st.node.appendChild(st.tail);
  }
  const last = blocks[blocks.length - 1];
  // While inside an unclosed fenced code block, append new text incrementally into a single Text
  // node (O(1) per frame) and run full syntax highlighting once the fence closes or streaming ends.
  const fm = !final && OPEN_FENCE_RE.exec(last);
  if (fm) {
    const lang = fm[2].toLowerCase();
    const body = fm[3];
    if (!st.openCode || st.openCode.lang !== lang || !body.startsWith(st.openCode.body)) {
      st.tail.textContent = "";
      const pre = el("pre");
      if (lang) pre.dataset.lang = lang;
      const copy = el("button", "copy", "Copy");
      const code = el("code");
      const tn = document.createTextNode(body);
      code.appendChild(tn);
      pre.append(copy, code);
      st.tail.appendChild(pre);
      st.openCode = { lang, body, tn };
    } else if (body.length > st.openCode.body.length) {
      st.openCode.tn.appendData(body.slice(st.openCode.body.length));
      st.openCode.body = body;
    }
    st.tailText = last;
    return;
  }
  st.openCode = null;
  if (st.tailText !== last || final) {
    st.tailText = last;
    st.tail.innerHTML = md(last);
  }
}

// ---------- Small helpers ----------
// What is on screen that a freshly loaded page would not know: the message being written, and
// whether the Crew page is open. Kept for the life of the window, so that a page the window had
// to start again (its process ended) can put it back.
const Kept = {
  read() { try { return JSON.parse(sessionStorage.getItem("ls.kept")) || {}; } catch { return {}; } },
  set(key, value) { try { const k = Kept.read(); k[key] = value; sessionStorage.setItem("ls.kept", JSON.stringify(k)); } catch {} },
};
function recovered() {
  const kept = Kept.read();
  const input = $("input");
  if (kept.draft && !input.value) { input.value = kept.draft; grow(); }
  // The Crew page is drawn by a script that loads after this one.
  const crew = () => { if (window.crewPage) window.crewPage.show(true); else setTimeout(crew, 200); };
  if (kept.crew) crew();
  toast("The window's display stopped and was started again. Nothing was lost.", 7000);
}

function toast(text, ms = 3200, bad = false) {
  const t = $("toast");
  t.textContent = text;
  t.classList.toggle("bad", !!bad);
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), ms);
}
function ago(secs) {
  const d = Math.max(0, Date.now() / 1000 - secs);
  if (d < 60) return "just now";
  if (d < 3600) return `${Math.floor(d / 60)} min ago`;
  if (d < 86400) return `${Math.floor(d / 3600)} h ago`;
  const n = Math.floor(d / 86400);
  return `${n} day${n === 1 ? "" : "s"} ago`;
}
const short = (p) => { const parts = String(p).split(/[\\/]/).filter(Boolean); return parts.length > 2 ? "…/" + parts.slice(-2).join("/") : p; };
// While a conversation is built out of sight nothing is measured and nothing is scrolled: asking
// where the end is after every line is what made a long one slow to open and scroll past the eye.
const atBottom = () => { if (S.loading) return true; const s = $("scroll"); return s.scrollHeight - s.scrollTop - s.clientHeight < 60; };
function follow() { if (S.stick && !S.loading) { const s = $("scroll"); s.scrollTop = s.scrollHeight; } }

const ICONS = {
  Read: '<path d="M3 2.5h7l3 3v8H3z"/><path d="M10 2.5v3h3"/>',
  Write: '<path d="M11 2.5l2.5 2.5-7.5 7.5-3 .5.5-3z"/>',
  Shell: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M4.5 6.5l2 2-2 2M8.5 10.5h3"/>',
  Web: '<circle cx="8" cy="8" r="6"/><path d="M2 8h12M8 2c2 2 2 10 0 12M8 2c-2 2-2 10 0 12"/>',
  Mcp: '<path d="M6 2v4M10 2v4M4 6h8v2a4 4 0 0 1-8 0zM8 12v2"/>',
  Server: '<rect x="2" y="2.5" width="12" height="4.5" rx="1.2"/><rect x="2" y="9" width="12" height="4.5" rx="1.2"/><path d="M4.5 4.8h.01M4.5 11.3h.01"/>',
  Publish: '<path d="M8 10.5V2.5M4.5 6L8 2.5 11.5 6M2.5 10.5v2a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1v-2"/>',
  Database: '<ellipse cx="8" cy="4" rx="5" ry="2"/><path d="M3 4v8c0 1.1 2.2 2 5 2s5-.9 5-2V4M3 8c0 1.1 2.2 2 5 2s5-.9 5-2"/>',
  Schedule: '<circle cx="8" cy="8" r="6"/><path d="M8 4.5V8l2.5 1.5"/>',
  Browser: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M1.5 6h13M4 4.3h.01M6 4.3h.01"/>',
};
const accessName = (a) => (typeof a === "string" ? a : Object.keys(a || {})[0] || "Read");
const WORKING = { Write: "Coding", Shell: "Running a command", Server: "Working on your server", Web: "Searching the web", Mcp: "Using a tool", Publish: "Publishing", Database: "Querying the database", Schedule: "Scheduling", Browser: "Working in the browser", Read: "Reading" };

// ---------- The conversation ----------
function add(node) {
  $("feed").appendChild(node);
  $("welcome").hidden = true;
  if (window.onFeedChange) window.onFeedChange();
  follow();
  return node;
}
function flushThinking(th) {
  if (!th) return;
  th.pending = false;
  S.unseenThink.delete(th);
  if (!th.buf) return;
  if (th.tn) th.tn.appendData(th.buf);
  else th.body.textContent += th.buf;
  th.buf = "";
}
function endStream() {
  if (S.lastThink) flushThinking(S.lastThink);
  if (S.streaming) {
    if (S.streaming.pending || S.unseen.has(S.streaming) || S.streaming.openCode) {
      S.streaming.pending = false;
      S.unseen.delete(S.streaming);
      renderStream(S.streaming, true);
    }
    S.streaming.node.classList.remove("streaming");
    S.streaming = null;
  }
}
function endThinking() {
  if (S.thinking) {
    flushThinking(S.thinking);
    const secs = Math.max(1, Math.round((Date.now() - S.thinking.t0) / 1000));
    S.thinking.summary.textContent = `Thought for ${secs} second${secs === 1 ? "" : "s"}`;
    S.thinking = null;
  }
}
function userMessage(text, queued) {
  const m = el("div", "msg-user" + (queued ? " queued" : ""), text);
  m.dataset.raw = text;
  if (queued) m.appendChild(el("span", "when", "sent while the AI is working; it takes this in at its next step"));
  if (window.showAttached) window.showAttached(m, text);
  const node = add(m);
  if (!S.loading && window.foldUserMessage) requestAnimationFrame(() => window.foldUserMessage(node));
  return node;
}
function note(text, cls = "note") { endStream(); return add(el("div", cls, text)); }

function colourDiff(pre, text) {
  pre.textContent = "";
  pre.classList.add("is-diff");
  for (const line of text.split("\n")) {
    if (line.startsWith("+++") || line.startsWith("---")) continue;
    const cls = line.startsWith("+") ? "diff-add" : line.startsWith("-") ? "diff-del" : line.startsWith("@@") ? "diff-at" : "diff-ctx";
    pre.appendChild(el("span", cls, line));
  }
}
function toolCard(e) {
  endStream(); endThinking();
  const kind = accessName(e.access);
  // A question is shown in full where it is answered; a second line for it here would only repeat it.
  if (e.summary.startsWith("Ask: ")) return;
  const card = el("div", "tool running");
  const head = el("button", "tool-head");
  head.innerHTML = `<span class="ico"><svg viewBox="0 0 16 16">${ICONS[kind] || ICONS.Read}</svg></span>`;
  head.appendChild(el("span", "tool-sum", e.summary));
  const meta = el("span", "tool-meta");
  meta.appendChild(el("i", "spinner"));
  head.appendChild(meta);
  card.appendChild(head);
  const body = el("div", "tool-body");
  body.hidden = true;
  if (e.summary.startsWith("Tasks ") && e.detail) {
    const list = el("div", "tasks");
    for (const l of e.detail.split("\n")) {
      const mark = l.slice(0, 3), text = l.slice(3).trim();
      const row = el("div", mark === "[x]" ? "done" : mark === "[>]" ? "doing" : "");
      row.appendChild(el("span", "", mark === "[x]" ? "✔" : mark === "[>]" ? "▸" : "☐"));
      row.appendChild(el("span", "", text));
      list.appendChild(row);
    }
    body.appendChild(list);
    body.hidden = false;
  } else if (e.detail) {
    const pre = el("pre", "tool-detail");
    // When S.simple hides diffs until clicked, defer diff-line span creation until the user expands it.
    if (kind === "Write" && S.simple) {
      pre._rawDiff = e.detail;
    } else if (kind === "Write") {
      colourDiff(pre, e.detail);
    } else {
      pre.textContent = e.detail;
    }
    body.appendChild(pre);
    // A change to a file is worth seeing at once in technical mode; the rest opens on a click.
    body.hidden = S.simple || kind !== "Write";
  }
  card.dataset.kind = /^(Run|Start|Stop|Background)/.test(e.summary) ? "run" : /^(Edit|Create|Write|Delete|Rename|Move)/.test(e.summary) ? "edit" : /^(Browser|Connect to the browser)/.test(e.summary) ? "browser" : /^(Search the web|Fetch|Open http)/.test(e.summary) ? "web" : /^(Read|List|Search|Find|Look|View)/.test(e.summary) ? "read" : "other";
  card.appendChild(body);
  head.addEventListener("click", () => {
    if (!body.childNodes.length) return;
    body.hidden = !body.hidden;
    if (!body.hidden) {
      const pre = body.querySelector(".tool-detail");
      if (pre && pre._rawDiff !== undefined) { const raw = pre._rawDiff; delete pre._rawDiff; colourDiff(pre, raw); }
    }
  });
  S.tools.set(e.id, { card, body, meta, kind, t0: Date.now(), summary: e.summary });
  setStatus((e.summary.startsWith("Search") || e.summary.startsWith("Find")) && kind === "Read" ? "Searching the project" : WORKING[kind] || "Working");
  return add(card);
}
function toolDone(e) {
  const t = S.tools.get(e.id);
  if (!t) return;
  t.card.classList.remove("running");
  t.card.classList.add(e.ok ? "ok" : "failed");
  const took = (Date.now() - t.t0) / 1000;
  t.meta.textContent = took >= 0.95 ? `${took < 10 ? took.toFixed(1) : Math.round(took)}s` : "";
  const prog = t.card.querySelector(".tool-progress");
  if (prog) prog.remove();
  if (e.output && e.output.trim()) {
    const pre = el("pre", "tool-out", e.output.trimEnd());
    t.body.appendChild(pre);
    // What a command printed, what the browser did, and anything that failed are shown without a click in technical mode.
    if (!S.simple && (!e.ok || t.kind === "Shell" || t.kind === "Browser" || t.kind === "Server" || t.kind === "Database")) t.body.hidden = false;
  }
  if (window.onToolOutput) window.onToolOutput(t, e);
  S.tools.delete(e.id);
  setStatus("Thinking");
  follow();
}

function setStatus(text) { $("status-text").textContent = text; }
function setBusy(on) {
  S.busy = on;
  $("status").hidden = !on;
  $("input").placeholder = on ? "Write to the AI while it works; it takes your message in at its next step" : "Describe a task and press Enter";
  if (on) { S.started = Date.now(); setStatus("Thinking"); tick(); }
  drawSend();
}
// One button: it sends, and while the AI works and nothing is written it stops the task instead.
function stopsNow() { return S.busy && !$("input").value.trim() && !S.attached.length; }
function drawSend() {
  const b = $("send"), stopping = stopsNow();
  b.classList.toggle("stopping", stopping);
  b.setAttribute("aria-label", stopping ? "Stop" : "Send");
  b.title = stopping ? "Stop the task (Esc, then Esc)" : S.busy ? "Send to the AI while it works (Enter)" : "Send (Enter)";
}
function tick() {
  // One clock, however many tasks a conversation that is opened again says it has started.
  clearTimeout(tick.timer);
  if (!S.busy) return;
  const s = Math.floor((Date.now() - S.started) / 1000);
  $("status-time").textContent = s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  tick.timer = setTimeout(tick, 1000);
}

// ---------- Putting another conversation on screen ----------
// A conversation arrives as everything that happened in it, one event after another. Drawn as it
// arrived, it was written out again from the top while the page ran after it to the bottom. So
// the page builds it out of sight and shows it once, whole and at its end: the one that was open
// fades out, the new one fades in. `S.opening` is the row the user chose, known before the program
// has answered, so the list and the title follow the click at once.
// FADE_MS is a little longer than the fade itself (side.css), which starts with the next frame.
const Load = { QUIET_MS: 50, FADE_MS: 150, LATEST_MS: 400, timer: 0, guard: 0, slow: 0, arrived: 0, t0: 0, held: null, sure: false, ending: 0 };
// `opening` is the row the user chose. `began` says the program has started to answer (it emptied
// the page): from then on what arrives belongs to the new conversation.
function beginLoad(opening, began) {
  if (opening) S.opening = { key: "", id: "", attach: false, title: "", cwd: "", ...opening, fresh: false, arrived: false };
  if (began && S.opening) S.opening.fresh = true;
  // A conversation chosen while another was still on its way, or a page emptied once more: what
  // was about to be shown is not the end of it after all.
  if (S.loading && (opening || began)) { clearTimeout(Load.timer); Load.sure = false; Load.ending = 0; }
  if (!S.loading) {
    S.loading = true;
    Load.t0 = performance.now();
    Load.sure = false;
    Load.ending = 0;
    const main = $("main");
    main.classList.remove("arriving");
    // An empty page that is only being emptied again (a new conversation from a new one) has
    // nothing to fade: the greeting stays where it is, and only what may follow is held back.
    const calm = !opening && !$("feed").childElementCount && !$("welcome").hidden;
    main.classList.add(calm ? "holding" : "swapping");
    // The user chose this, and the program has not answered yet: what is on screen fades before
    // anything of it is taken away. What the program sends in that moment waits for the fade.
    if (!began && !calm) {
      Load.held = [];
      setTimeout(() => { const waiting = Load.held || []; Load.held = null; for (const m of waiting) window.ls.recv(m); }, Load.FADE_MS);
    }
    // Only a load that takes long says that it is loading; a quick one would just flash it.
    clearTimeout(Load.slow);
    Load.slow = setTimeout(() => { if (S.loading) main.classList.add("slow"); }, 450);
  }
  // Whatever happens, the page is never left blank: an answer that does not come ends the wait.
  clearTimeout(Load.guard);
  Load.guard = setTimeout(endLoad, S.opening && !S.opening.fresh ? 2500 : 6000);
}
// Something of the conversation arrived. It is all here when the replay is over and the
// conversation that was asked for has said which one it is; then the page waits a moment for
// anything that follows closely, and for the old conversation to have faded.
//
// What arrives after that must not put the showing off: a conversation whose AI is writing right
// now sends something every few milliseconds, and would otherwise stay out of sight until it
// stopped. So once the end is known (`Load.sure`: the replay said it was over, or the
// conversation named itself) the page is shown at the time first set; and where nothing says
// where the end is, more may arrive for a short while only.
function loadProgress() {
  if (!S.loading) return;
  const o = S.opening;
  if (S.replaying || (o && !o.fresh)) return;
  const now = performance.now();
  const here = !o || o.arrived || o.attach;
  if (!here) {
    // A conversation that never names itself (an older background service) is shown once it has gone quiet.
    clearTimeout(Load.timer);
    Load.timer = setTimeout(endLoad, 700);
    return;
  }
  const faded = Math.max(0, Load.FADE_MS - (now - Load.t0));
  if (Load.ending && Load.sure) return;
  if (!Load.ending) Load.ending = now + Math.max(faded, Load.QUIET_MS) + (Load.sure ? 0 : Load.LATEST_MS);
  clearTimeout(Load.timer);
  Load.timer = setTimeout(endLoad, Load.sure ? Math.max(faded, Load.QUIET_MS) : Math.min(Math.max(faded, Load.QUIET_MS), Math.max(0, Load.ending - now)));
}
// Answers that arrived while out of sight are set in type once, not once for every word of them.
function flushTexts() {
  for (const th of S.unseenThink) flushThinking(th);
  S.unseenThink.clear();
  for (const st of S.unseen) renderStream(st, st !== S.streaming);
  S.unseen.clear();
}
function endLoad() {
  if (!S.loading) return;
  clearTimeout(Load.timer); clearTimeout(Load.guard); clearTimeout(Load.slow);
  flushTexts();
  S.loading = false;
  S.opening = null;
  Load.sure = false;
  Load.ending = 0;
  const main = $("main"), s = $("scroll");
  const full = $("feed").childElementCount > 0;
  // The greeting that stayed in view all along has nothing to arrive.
  const stayed = main.classList.contains("holding") && !full;
  $("welcome").hidden = full;
  if (window.afterLoad) window.afterLoad();
  S.stick = true;
  s.scrollTop = s.scrollHeight;
  $("to-bottom").hidden = true;
  main.classList.remove("swapping", "holding", "slow");
  clearTimeout(Load.arrived);
  if (!stayed) {
    main.classList.add("arriving");
    Load.arrived = setTimeout(() => main.classList.remove("arriving"), 320);
  }
  // Pictures and long messages settle a moment later; the end stays in view.
  requestAnimationFrame(() => { if (S.stick && !S.loading) s.scrollTop = s.scrollHeight; });
  drawTop();
  drawSessions();
  // The conversation that was left may be at work in the background now: the list is asked for again.
  post({ t: "sessions" });
}

// ---------- What the session reports ----------
// The daemon names a session by its short id; the conversation it belongs to is called by the long
// one in its state and its row. Both are remembered, so a list can be tied to the conversation.
function noteSession(short, saved) {
  if (short) S.sessionsById.set(short, saved || "");
}
const idIn = (e) => S.sessionsById.get(e.session) || e.session || (S.state && S.state.session) || "";
// `ev.session` is the conversation that sent it: a task still running in the background sends here too.
function onEvent(ev) {
  const [kind, v] = typeof ev === "string" ? [ev, null] : Object.entries(ev)[0];
  switch (kind) {
    // A task began in the conversation on screen. Not held back until its state has arrived: a
    // conversation opened while it works says it has started before it says which one it is.
    case "TurnStarted": setBusy(true); break;
    case "UserMessage":
      if (!S.replaying && S.own[0] === v) { S.own.shift(); document.querySelectorAll(".msg-user.queued").forEach((m) => { if ((m.dataset.raw ?? m.firstChild?.textContent) === v) { m.classList.remove("queued"); m.querySelector(".when")?.remove(); } }); }
      else { endStream(); userMessage(v, false); }
      // The conversation is called after the first thing that was asked in it, until the user names it.
      if (!S.asked) { S.asked = v.split(/\r?\n/)[0].slice(0, 80); drawTop(); }
      break;
    case "Text":
      endThinking();
      if (!S.streaming) { S.streaming = { node: add(el("div", "msg-ai streaming")), text: "", done: [], tail: null, tailText: "", stablePos: 0, openCode: null }; setStatus("Writing"); }
      S.streaming.text += v;
      if (S.loading) { S.unseen.add(S.streaming); break; }
      if (!S.streaming.pending) {
        S.streaming.pending = true;
        const st = S.streaming;
        requestAnimationFrame(() => { if (!st.pending) return; st.pending = false; renderStream(st, false); follow(); });
      }
      break;
    case "Reasoning":
      // Some models think again in the middle of a sentence. The answer is not broken in two for that:
      // the thought joins the thinking shown before the answer, and the sentence carries on.
      if (S.streaming) {
        if (S.lastThink) {
          S.lastThink.buf = (S.lastThink.buf || "") + v;
          if (S.loading) { S.unseenThink.add(S.lastThink); break; }
          if (!S.lastThink.pending) {
            S.lastThink.pending = true;
            const th = S.lastThink;
            requestAnimationFrame(() => flushThinking(th));
          }
        }
        break;
      }
      endStream();
      if (!S.thinking) {
        const d = el("details", "think");
        const summary = el("summary", "", "Thinking…");
        const body = el("div");
        const tn = document.createTextNode("");
        body.appendChild(tn);
        d.append(summary, body);
        add(d);
        S.thinking = { body, tn, summary, t0: Date.now(), buf: "", pending: false };
        S.lastThink = S.thinking;
        setStatus("Thinking");
      }
      S.thinking.buf += v;
      if (S.loading) { S.unseenThink.add(S.thinking); break; }
      if (!S.thinking.pending) {
        S.thinking.pending = true;
        const th = S.thinking;
        requestAnimationFrame(() => flushThinking(th));
      }
      break;
    case "ToolStarted": toolCard(v); break;
    case "ToolProgress": {
      const t = S.tools.get(v.id);
      if (t) { let p = t.card.querySelector(".tool-progress"); if (!p) { p = el("div", "tool-progress"); t.card.appendChild(p); } p.textContent = v.text; }
      break;
    }
    case "ToolFinished": toolDone(v); break;
    case "PermissionNeeded": endThinking(); S.permission = v; drawSheet(); break;
    case "GoalReview": S.permission = { id: v.id, summary: "The task counts as finished only when every point below is verified:", detail: v.criteria.map((c, i) => `${i + 1}. ${c}`).join("\n"), access: "Read", title: "Work until a judge confirms all of this?" }; drawSheet(); break;
    case "Question": endThinking(); S.question = v; note(`The AI asks: ${v.question}`); drawSheet(); break;
    case "Judge": { endStream(); const j = el("div", "judge " + (v.approved ? "yes" : "no")); j.appendChild(el("b", "", v.approved ? `Judge approved (round ${v.round})` : v.from_report ? `Judge read the report: not finished yet (round ${v.round})` : `Judge: not finished yet (round ${v.round})`)); j.appendChild(document.createTextNode(v.text)); add(j); break; }
    case "Usage": S.totals = v; drawUsage(); break;
    case "Notice": { const n = note(v); if (window.onNotice) window.onNotice(v, n); break; }
    case "Attention": note(v); $("attention-text").textContent = v; $("attention").classList.remove("calm"); $("attention").hidden = false; break;
    // What the user was called for is settled: the call goes, and a quiet line says how things stand until the task ends.
    case "AttentionOver": $("attention-text").textContent = v; $("attention").classList.add("calm"); $("attention").hidden = !v; break;
    case "Error":
      note(v, "err");
      if (S.opening && !S.opening.fresh) endLoad();
      break;
    case "TurnFinished":
      if ($("attention").classList.contains("calm")) $("attention").hidden = true;
      setBusy(false); endStream(); endThinking();
      S.question = null; S.permission = null; drawSheet();
      $("attention").hidden = true;
      for (const t of S.tools.values()) { t.card.classList.remove("running"); t.card.classList.add("failed"); t.meta.textContent = "stopped"; }
      S.tools.clear();
      if (v === "Cancelled") { S.own = []; document.querySelectorAll(".msg-user.queued").forEach((m) => m.remove()); note("Stopped."); }
      // A conversation being read back has ended many tasks; the list is asked for once, when it is all here.
      if (!S.loading) post({ t: "sessions" });
      break;
    case "State":
      // The conversation that was asked for says it is the one on screen now.
      if (S.opening && S.opening.fresh && S.opening.id && v.session === S.opening.id) { S.opening.arrived = true; Load.sure = true; }
      S.state = v;
      if (v.settings) S.settings = { ...S.settings, ...v.settings };
      if (v.cwd) S.cwd = v.cwd;
      drawTop(); if (!$("settings").hidden) drawSettings();
      if (window.drawActivity) window.drawActivity();
      break;
    case "Cleared":
      // Either a new conversation, or a saved one that follows at once. Which of the two is known
      // a moment later, so the page is drawn then: an empty one is not flashed in between.
      // Its task list is its own: the one on screen goes, and comes back when its conversation does.
      beginLoad(null, true);
      $("feed").textContent = ""; S.group = null; S.own = []; S.tools.clear(); S.unseen.clear(); S.unseenThink.clear(); endStream(); S.thinking = null; S.lastThink = null; S.asked = ""; forgetPlan(); drawTop();
      break;
    case "Replayed":
      S.replaying = false;
      // Everything the session had done is here now: nothing that follows is part of the past.
      if (S.loading) Load.sure = true;
      // A request or question that was answered before this window looked must not come back.
      if (S.permission && S.permission.id !== v.pending) S.permission = null;
      if (S.question && S.question.id !== v.pending) S.question = null;
      drawSheet();
      break;
    // A request or a question that was answered (here, in another window, the terminal or a channel)
    // or that needs no answer any more. It also arrives when a conversation is opened again, after
    // the question it settles, so an answered question does not come back.
    case "PermissionOver":
      if (S.permission && S.permission.id === v.id) { S.permission = null; drawSheet(); }
      if (S.question && S.question.id === v.id) { S.question = null; drawSheet(); }
      break;
    // A server that connected, or was signed in to or out of, updates Settings › MCP in place without thrashing the whole panel.
    case "Mcp":
      S.mcpLive = v;
      if (!$("settings").hidden) {
        if (window.refreshMcpSection) window.refreshMcpSection();
        else drawSettings();
        if (S.open && S.open.has("mcp")) post({ t: "q", what: "mcp" });
      }
      break;
    default: if (window.onMoreEvent) window.onMoreEvent(kind, v); break;
  }
}

// ---------- Questions and requests for a yes ----------
function drawSheet() {
  const sheet = $("sheet");
  sheet.textContent = "";
  if (S.permission) {
    const p = S.permission;
    const kind = accessName(p.access);
    const titles = { Shell: "Run this command?", Mcp: "Use this tool from an MCP server?", Server: "Run this command on your server?", Publish: "Publish this folder to the web?", Database: "Run this on your database?", Schedule: "Let the AI set this up?", Browser: "Allow this in your browser?" };
    const h = el("h3");
    h.append(el("i", "dot"), document.createTextNode(p.title || titles[kind] || (kind === "Write" && p.access.Write && !p.access.Write.inside_project ? "Change a file outside this project?" : "Make this change?")));
    // What the guard says stands on a line of its own, which nothing else is ever written into.
    const mark = "  ·  Careful: ", summary = String(p.summary || ""), cut = summary.lastIndexOf(mark);
    const guarded = cut >= 0;
    sheet.append(h, el("div", "what", guarded ? summary.slice(0, cut) : summary));
    if (guarded) { const c = el("div", "careful", `Careful: ${summary.slice(cut + mark.length)}`); c.setAttribute("role", "alert"); sheet.append(c, el("div", "why", "Asked by the Guard. Full access asks nothing · Settings › Guard")); }
    if (p.detail) { const pre = el("pre"); if (kind === "Write") colourDiff(pre, p.detail); else pre.textContent = p.detail; sheet.appendChild(pre); }
    // A step the guard holds is asked about every time, so there is no "don't ask again" for it.
    // For a command, the button says what it would cover, as the terminal does; a command nothing can be remembered for has no such button.
    const scope = S.scopes.get(p.id);
    const likeThis = S.scopes.has(p.id) ? (scope ? `don't ask again for "${scope}" commands` : null) : "don't ask again for commands like this";
    const always = p.title || guarded ? null : kind === "Write" && p.access.Write?.inside_project ? "don't ask again for edits in this project" : kind === "Shell" ? likeThis : kind === "Mcp" ? "don't ask again for this tool" : kind === "Server" ? "don't ask again for this server" : kind === "Browser" && p.summary.startsWith("Let the AI work in your browser") ? "don't ask again for browser work in this session" : kind === "Browser" && p.summary.includes("run a script") ? "don't ask again for scripts in this session" : null;
    const acts = el("div", "sheet-actions");
    const btn = (label, key, cls, decision) => { const b = el("button", "btn " + cls); b.append(document.createTextNode(label), el("kbd", "", key)); b.addEventListener("click", () => decide(decision)); return b; };
    acts.appendChild(btn("Yes", "Y", "primary", "Once"));
    if (always) acts.appendChild(btn(`Yes, and ${always}`, "A", "", "Always"));
    acts.appendChild(btn("No", "N", "", "Deny"));
    sheet.appendChild(acts);
    sheet.hidden = false;
    sheet.dataset.always = always ? "1" : "";
  } else if (S.question) {
    const q = S.question;
    const h = el("h3");
    h.append(el("i", "dot"), document.createTextNode("The AI is asking you"));
    sheet.append(h, el("div", "q", q.question));
    if (q.options.length) {
      const opts = el("div", "options");
      q.options.forEach((o, i) => { const b = el("button"); b.append(el("b", "", String(i + 1)), el("span", "", o)); b.addEventListener("click", () => answer(o)); opts.appendChild(b); });
      sheet.appendChild(opts);
    }
    const own = el("form", "own");
    const input = el("input");
    input.placeholder = q.options.length ? "Or type your own answer" : "Type your answer";
    input.id = "own-answer";
    const go = el("button", "btn primary", "Answer");
    own.append(input, go);
    own.addEventListener("submit", (e) => { e.preventDefault(); if (input.value.trim()) answer(input.value.trim()); });
    sheet.appendChild(own);
    sheet.hidden = false;
    if (!q.options.length) input.focus();
  } else {
    sheet.hidden = true;
  }
  follow();
}
function decide(decision) {
  if (!S.permission) return;
  post({ t: "cmd", cmd: { Permission: { id: S.permission.id, decision } } });
  S.permission = null;
  drawSheet();
  $("input").focus();
}
function answer(text) {
  if (!S.question) return;
  post({ t: "cmd", cmd: { Answer: { id: S.question.id, text } } });
  userMessage(text, false);
  S.question = null;
  drawSheet();
  $("input").focus();
}

// ---------- The bar at the top and the meter ----------
function closeMenus() { document.querySelectorAll(".menu").forEach((m) => (m.hidden = true)); }
function drawTop() {
  const st = S.state;
  const t = $("title");
  // The conversation being opened is named at once, before the program has said anything about it.
  if (S.opening && S.opening.key && t.tagName === "BUTTON") t.textContent = S.opening.title || "New conversation";
  if (!st) return;
  if (t.tagName === "BUTTON" && !(S.opening && S.opening.key)) t.textContent = st.title || S.asked || "New conversation";
  const model = S.models.find((m) => m.id === st.model);
  $("model-name").textContent = model ? model.name || model.id : st.model || "Choose a model";
  drawWelcomeSetup();
  // The task list that stays in the panel is only the open conversation's own.
  if (S.planFor && st.session && S.planFor !== st.session) drawPlanOf(st.session);
  drawModelMenu($("model-select").querySelector(".menu"), st);
  const levels = (model && model.effort_levels) || [];
  $("effort-select").hidden = levels.length === 0;
  if (levels.length) {
    $("effort-name").textContent = (levels.find((l) => l.id === st.effort) || { name: "Default" }).name;
    const em = $("effort-select").querySelector(".menu");
    const effortSig = JSON.stringify([st.effort || null, levels.map((l) => [l.id, l.name])]);
    if (em.dataset.sig !== effortSig) {
      em.dataset.sig = effortSig;
      em.textContent = "";
      for (const l of [{ id: null, name: "Default" }, ...levels]) {
        const b = el("button", (st.effort || null) === l.id ? "on" : "");
        b.appendChild(el("span", "n", l.name));
        b.addEventListener("click", () => { post({ t: "effort", id: l.id }); closeMenus(); });
        em.appendChild(b);
      }
    }
  }
  document.querySelectorAll("#mode button").forEach((b) => b.setAttribute("aria-checked", String(b.dataset.mode === st.mode)));
  $("folder-name").textContent = S.cwd;
  $("folder-name").title = S.cwd;
  $("welcome-folder").textContent = short(S.cwd);
  drawUsage();
}
// The list of models to choose from. LessStrict's come first; models of the user's own providers
// follow, each provider under its name. With more than a few, a box at the top narrows the list as
// you type, so a long list never has to be scrolled through.
function drawModelMenu(menu, st) {
  // Someone is typing in it or moving through it: leave it as it is.
  if (!menu.hidden && menu.contains(document.activeElement)) return;
  const all = S.models;
  const sig = JSON.stringify([!!(S.boot && S.boot.signedIn), st.model, all.map((m) => [m.id, m.name, m.provider, m.local, m.local_runtime, m.local_size, m.subscription, m.free, m.free_until, m.context_length, m.capabilities?.vision, m.capabilities?.video, m.capabilities?.audio, m.capabilities?.reasoning, m.pricing?.input_per_1m, m.pricing?.output_per_1m])]);
  if (menu.dataset.sig === sig) return;
  menu.dataset.sig = sig;
  menu.textContent = "";
  const own = all.some((m) => m.provider);
  const hasLocal = all.some((m) => m.local);
  const hasSub = all.some((m) => m.subscription);
  const grouped = own || hasLocal || hasSub;
  const list = el("div", "menu-list");
  const fill = (typed) => {
    list.textContent = "";
    const want = typed.trim().toLowerCase();
    const fits = (m) => !want || `${m.name || ""} ${m.id} ${m.subscription ? `subscription ${m.subscription}` : m.local ? `local ${m.local_runtime || ""}` : m.provider || "lessstrict"} ${m.capabilities?.reasoning ? "reasoning" : ""} ${m.capabilities?.vision ? "vision" : ""} ${m.capabilities?.video ? "video" : ""} ${m.capabilities?.audio ? "audio" : ""}`.toLowerCase().includes(want);
    let group = null;
    for (const m of all.filter(fits)) {
      const g = m.subscription ? m.subscription : m.local ? "Local" : m.provider || (grouped ? "LessStrict" : "");
      if (g && g !== group) {
        group = g;
        const h = el("div", "menu-group", g);
        if (m.subscription) {
          h.appendChild(el("span", "", "· your subscription"));
        } else if (m.local) {
          h.appendChild(el("span", "", "· on this device"));
          const ej = el("button", "menu-group-btn", "Unload GPU");
          ej.type = "button";
          ej.title = "Unload loaded local models to free GPU & RAM";
          ej.addEventListener("click", (e) => {
            e.stopPropagation();
            if (S.busy) return toast("Wait for the current task to finish before unloading local models.");
            closeMenus();
            post({ t: "do", what: "local_unload" });
          });
          h.appendChild(ej);
        } else if (m.provider) h.appendChild(el("span", "", "· your key"));
        list.appendChild(h);
      }
      const b = el("button", m.id === st.model ? "on" : "");
      const n = el("span", "n", m.name || m.id);
      if (m.subscription) n.appendChild(el("span", "tag sub", "subscription"));
      if (m.local) n.appendChild(el("span", "tag local", m.local_runtime || "local"));
      if (m.free) n.appendChild(el("span", "tag free", m.free_until ? `free ${m.free_until}` : "free"));
      if (m.capabilities && m.capabilities.reasoning) n.appendChild(el("span", "tag reason", "reasoning"));
      if (m.capabilities && m.capabilities.video) n.appendChild(el("span", "tag video", "video"));
      if (m.capabilities && m.capabilities.audio) n.appendChild(el("span", "tag audio", "audio"));
      if (m.capabilities && m.capabilities.vision) n.appendChild(el("span", "tag eyes", "sees pictures"));
      // A model of the user's own is billed by its provider: a price is shown only when the provider gave one.
      const priced = m.pricing && (m.pricing.input_per_1m || m.pricing.output_per_1m);
      const price = m.subscription ? "your subscription · $0" : m.local ? [m.local_size, "local · $0"].filter(Boolean).join(" · ") : m.provider ? (priced ? `about $${+m.pricing.input_per_1m.toFixed(2)} in · $${+m.pricing.output_per_1m.toFixed(2)} out per 1M` : `billed by ${m.provider}`) : m.pricing ? `$${m.pricing.input_per_1m} in · $${m.pricing.output_per_1m} out per 1M` : "";
      const holds = m.context_length >= 1e6 ? `${+(m.context_length / 1e6).toFixed(1)}M context` : m.context_length ? `${Math.round(m.context_length / 1000)}k context` : "";
      b.append(n, el("span", "d", [holds, price].filter(Boolean).join(" · ")));
      b.addEventListener("click", () => { post({ t: "model", id: m.id }); closeMenus(); });
      list.appendChild(b);
    }
    if (!list.childNodes.length) list.appendChild(el("div", "menu-none", all.length ? "No model fits that." : "No models connected yet — pick a source below."));
  };
  if (all.length > 5) {
    const box = el("div", "menu-find");
    const find = el("input", "field");
    find.type = "search";
    find.placeholder = "Find a model";
    find.setAttribute("aria-label", "Find a model");
    find.autocomplete = "off";
    find.addEventListener("click", (e) => e.stopPropagation());
    find.addEventListener("input", () => fill(find.value));
    // Enter takes the first one that fits; the arrow down goes into the list.
    find.addEventListener("keydown", (e) => {
      const first = list.querySelector("button:not(.menu-group-btn)");
      if (e.key === "Enter" && first) { e.preventDefault(); first.click(); }
      if (e.key === "ArrowDown" && first) { e.preventDefault(); first.focus(); }
    });
    box.appendChild(find);
    menu.appendChild(box);
  }
  list.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const items = [...list.querySelectorAll("button:not(.menu-group-btn)")];
    const at = items.indexOf(document.activeElement);
    const next = items[at + (e.key === "ArrowDown" ? 1 : -1)];
    if (next) next.focus(); else if (e.key === "ArrowUp") { const f = menu.querySelector(".menu-find input"); if (f) f.focus(); }
  });
  menu.appendChild(list);
  fill("");
  if (S.boot && !S.boot.signedIn) {
    const cloudBtn = el("button", "menu-cloud-cta");
    cloudBtn.type = "button";
    cloudBtn.append(el("span", "n", "Sign in to LessStrict"), el("span", "d", "Unlock hosted cloud models & free offers →"));
    cloudBtn.addEventListener("click", () => { closeMenus(); openSignIn(true); });
    menu.appendChild(cloudBtn);
  }
  const foot = el("div", "menu-more-row");
  const subBtn = el("button", "menu-more-btn");
  subBtn.textContent = hasSub ? "Subscriptions" : "Connect subscription";
  subBtn.addEventListener("click", () => { closeMenus(); $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("subscriptions"); });
  const locBtn = el("button", "menu-more-btn");
  locBtn.textContent = hasLocal ? "Local models" : "Local models";
  locBtn.addEventListener("click", () => { closeMenus(); $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("local"); });
  const more = el("button", "menu-more menu-more-btn");
  more.textContent = own ? "API keys" : "API keys";
  more.addEventListener("click", () => { closeMenus(); $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("providers"); });
  foot.append(subBtn, locBtn, more);
  menu.appendChild(foot);
}
function drawUsage() {
  const t = S.totals;
  const u = $("usage");
  if (!t) {
    u.textContent = "";
    u.style.setProperty("--pct", 0);
    u.classList.remove("high");
    return;
  }
  const parts = [];
  const pct = t.context_window ? Math.min(100, Math.round((t.context_tokens * 100) / t.context_window)) : 0;
  if (t.context_window) parts.push(`${pct}% of context`);
  parts.push(`$${t.value_usd.toFixed(t.value_usd < 1 ? 3 : 2)}`);
  u.textContent = parts.join(" · ");
  u.style.setProperty("--pct", pct);
  u.classList.toggle("high", pct >= 70);
}
function drawSessions() {
  const box = $("sessions");
  box.textContent = "";
  if (S.running.length) {
    box.appendChild(el("div", "head", "At work in the background"));
    for (const r of S.running) {
      const b = el("button", "session live");
      const t = el("span", "t");
      t.append(el("i", "dot"), el("span", "", r.title || "(no title)"));
      b.append(t, el("span", "m", `${r.waiting ? "waiting for your answer" : "working"} · ${short(r.cwd)}`));
      b.title = `${r.title}\n${r.cwd}`;
      b.addEventListener("click", () => post({ t: "attach", id: r.id }));
      box.appendChild(b);
    }
    box.appendChild(el("div", "head", "Earlier"));
  }
  if (!S.sessions.length) { box.appendChild(el("div", "none", "Conversations you have had appear here, so you can pick one up again.")); return; }
  for (const s of S.sessions.slice(0, 80)) {
    const b = el("button", "session" + (s.current ? " current" : ""));
    b.append(el("span", "t", s.title || "(no title)"), el("span", "m", `${ago(s.updated)} · ${short(s.cwd)}`));
    b.title = `${s.title}\n${s.cwd}`;
    b.addEventListener("click", () => { if (S.busy) return toast("Stop the running task before opening another conversation."); post({ t: "resume", id: s.id }); });
    box.appendChild(b);
  }
}

// ---------- Settings ----------
function drawSettings() { keepFocus($("settings"), drawSettingsNow); }
function drawSettingsNow() {
  const s = S.settings, body = $("settings-body");
  const keep = body.scrollTop;
  body.textContent = "";
  const group = (title) => { const g = el("section", "group"); g.appendChild(el("h3", "", title)); body.appendChild(g); return g; };
  const row = (g, name, about, control) => { const r = el("div", "row"); const d = el("div"); d.append(el("div", "n", name), el("div", "d", about)); if (control.getAttribute("role") === "switch") control.setAttribute("aria-label", name); r.append(d, control); g.appendChild(r); return r; };
  const sw = (on, change) => { const b = el("button", "switch"); b.setAttribute("role", "switch"); b.setAttribute("aria-checked", String(!!on)); b.addEventListener("click", () => change(!on)); return b; };
  const set = (patch) => { S.settings = { ...S.settings, ...patch }; post({ t: "set", patch }); drawSettings(); };

  const g0 = group("Browser");
  const choice = el("div", "choice");
  for (const [own, name, about] of [[false, "Your own Chrome", "With the sites you are signed in to. Chrome asks you to click Allow each time LS Code connects."], [true, "A browser window of LS Code's own", "Nothing to set up. It keeps its own logins: sign in to a site there once."]]) {
    const b = el("button");
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(!!s.browser_own === own));
    b.append(el("span", "n", name), el("span", "d", about));
    b.addEventListener("click", () => set({ browser_own: own }));
    choice.appendChild(b);
  }
  g0.appendChild(choice);
  // LS Code's own browser is set up by hand once: extensions added, sites signed in to. It is all
  // kept in that browser, so every AI that works in it finds it ready.
  {
    const box = el("div", "browser-setup");
    const words = el("div", "words");
    words.append(el("span", "n", "Extensions and sign-ins in LS Code's browser"), el("span", "d", "Open it, add the extensions you want, and sign in to them and to your sites. Everything stays in that browser: whichever AI works in it gets the same extensions, already signed in and set up."));
    const acts = el("div", "acts");
    const open = (label, url, cls) => { const b = el("button", `btn small ${cls || ""}`, label); b.addEventListener("click", () => { post({ t: "do", what: "browser_open", url }); setTimeout(() => post({ t: "q", what: "browser" }), 4000); }); return b; };
    const again = el("button", "btn small", "Refresh the list");
    again.addEventListener("click", () => post({ t: "q", what: "browser" }));
    acts.append(open("Add extensions", "https://chromewebstore.google.com/", "primary"), open("Open the browser", "about:blank"), open("Manage extensions", "chrome://extensions/"), again);
    const list = el("div", "ext-list");
    const info = S.browserInfo;
    const exts = info && Array.isArray(info.extensions) ? info.extensions : [];
    if (!info) post({ t: "q", what: "browser" });
    else if (!exts.length) list.append(el("span", "d", "No extensions added yet."));
    else { list.append(el("span", "d", `Added (${exts.length}):`)); for (const name of exts) list.append(el("span", "ext", name)); }
    box.append(words, acts, list);
    if (info && info.separate && info.separate.length) box.append(el("span", "d warn", `The ${info.separate.join(" and ")} server is switched on. It starts a separate, empty browser of its own, without these extensions and sign-ins, and the AI may work in that one instead. Switch it off under MCP servers to keep browser work here.`));
    if (!s.browser_own) box.append(el("span", "d", "Browser work is set to your own Chrome right now, which already has your own extensions. Choose LS Code's own window above to have the AI use this one."));
    g0.appendChild(box);
  }
  if (!s.browser_own) {
    const ol = el("ol", "steps");
    ol.innerHTML = "<li>In Chrome, open <code>chrome://inspect/#remote-debugging</code></li><li>Tick “Allow remote debugging for this browser instance”</li><li>When the AI first uses the browser, click Allow in Chrome</li>";
    const open = el("button", "btn small", "Copy that page's address");
    open.addEventListener("click", () => post({ t: "switch_page" }));
    g0.append(ol, open);
  }
  row(g0, "Pointer", "Shows where the AI clicks and scrolls, in a tab you are looking at.", sw(!s.browser_pointer_off, (on) => set({ browser_pointer_off: !on })));
  row(g0, "Separate windows", "Each AI works in a browser window of its own, to watch several side by side.", sw(!!s.browser_windows, (on) => set({ browser_windows: on })));
  g0.appendChild(el("div", "d muted", `The AI works in ${s.browser_windows ? "a window" : "background tabs"} it opens itself. It never takes over your mouse or keyboard, and touches a tab of yours only when you said so.`));

  const g1 = group("Sounds");
  row(g1, "Play sounds", "When the AI asks you something, needs a yes, or finishes. A question left unanswered is repeated a few times.", sw(!s.sounds_off, (on) => set({ sounds_off: !on })));
  const chips = el("div", "chips");
  for (const [cue, label] of [["question", "Question"], ["attention", "Needs you"], ["done", "Finished"], ["failed", "Stopped"]]) { const b = el("button", "btn small", `▶ ${label}`); b.addEventListener("click", () => post({ t: "sound", cue })); chips.appendChild(b); }
  g1.appendChild(chips);

  const g2 = group("Work");
  row(g2, "Auto routing", "A faster, cheaper model takes the tasks it judges simple.", sw(s.auto_route, (on) => set({ auto_route: on })));
  row(g2, "Make room by itself", "Clears old output and, if needed, summarizes a long conversation before it stops fitting.", sw(!s.compact_off, (on) => set({ compact_off: !on })));
  const budget = el("input", "field");
  budget.type = "number"; budget.min = "0"; budget.step = "0.5"; budget.placeholder = "no limit";
  budget.value = S.state && S.state.budget_usd ? S.state.budget_usd : "";
  budget.addEventListener("change", () => post({ t: "budget", usd: budget.value ? Number(budget.value) : null }));
  row(g2, "Task budget (USD)", "A task stops when it has cost this much. Empty means no limit.", budget);
  const temp = el("input", "field");
  temp.type = "number"; temp.min = "0"; temp.max = "2"; temp.step = "0.1"; temp.placeholder = "default";
  temp.value = s.temperature ?? "";
  temp.addEventListener("change", () => set({ temperature: temp.value === "" ? null : Math.min(2, Math.max(0, Number(temp.value))) }));
  row(g2, "Temperature", "How freely the model picks its words, 0 to 2. Empty leaves it to the model.", temp);
  row(g2, "Guard", "In ask and auto-edit, asks before anything that can do real damage: deleting outside the project, dropping data, rewriting git history, running a program straight off the internet, publishing. Full access asks nothing.", sw(!s.guard_off, (on) => set({ guard_off: !on })));
  row(g2, "Hold sensitive browser steps", "Off: the AI signs in, solves CAPTCHAs and checks out by itself. On: it asks you first before typing a password, a one-time code or card details, or pressing a button that pays, orders or closes an account. Full access asks nothing.", sw(!s.browser_sensitive_off, (on) => set({ browser_sensitive_off: !on })));
  row(g2, "Secret firewall", "Hides keys and passwords found in files and output from the AI.", sw(!!s.secrets_hidden, (on) => set({ secrets_hidden: on })));

  const g5 = group("About");
  if (S.boot.signedIn) {
    row(g5, `LS Code ${S.boot.version}`, `${S.boot.email}${S.boot.plan ? ` · ${S.boot.plan} plan` : ""}`, (() => { const b = el("button", "btn small", "Sign out"); b.addEventListener("click", () => { if (S.busy) return toast("Stop the running task first."); post({ t: "signout" }); }); return b; })());
  } else {
    row(g5, `LS Code ${S.boot.version}`, "Local mode — no LessStrict account required. Sign in anytime for cloud models, free offers, Remote Control, and site deploys.", (() => { const b = el("button", "btn small primary", "Sign in"); b.addEventListener("click", () => { $("settings").hidden = true; openSignIn(true); }); return b; })());
  }
  if (!S.boot.store) row(g5, "Update automatically", "A newer LS Code is fetched when you start it and used from the next start. Off: you are told, and choose when.", sw(!s.auto_update_off, (on) => set({ auto_update_off: !on })));
  g5.appendChild(el("div", "d muted", "What you change here applies to this conversation and is where new ones start. Conversations that are already open elsewhere keep their own settings. The terminal shows the same settings and the same sessions: it is the same LS Code."));
  if (window.moreSettings) window.moreSettings(body);
  body.scrollTop = keep;
}

// ---------- Sending ----------
function submit() {
  const input = $("input");
  let text = input.value.trim();
  if (!text && !S.attached.length) return;
  if (S.attached.length) text += `${text ? "\n\n" : ""}Attached: ${S.attached.map((a) => `"${a.path}"`).join(" ")}`;
  S.justAttached = S.attached;
  S.attached = [];
  drawAttached();
  input.value = "";
  // Sent: it is no longer something being written.
  clearTimeout(Kept.timer);
  Kept.set("draft", "");
  grow();
  drawSend();
  S.stick = true;
  if (S.question && !S.permission) return answer(text);
  if (S.goalMode && window.sendGoal) return window.sendGoal(text);
  // A few commands, for people who know them from the terminal.
  // A skill's name may have hyphens in it: /code-review, /frontend-design.
  const slash = text.match(/^\/([\w-]+)\s*([\s\S]*)$/);
  if (slash) {
    const [, name, rest] = slash;
    if (name === "clear" || name === "new") return $("new-session").click();
    if (name === "compact") return post({ t: "cmd", cmd: "Compact" });
    if (name === "unload") {
      if (S.busy) return toast("Wait for the current task to finish before unloading local models.");
      return post({ t: "do", what: "local_unload" });
    }
    if (name === "settings") { $("open-settings").click(); return; }
    // These answer in the conversation, and take the same words as in the terminal (/jobs stop 2, /sites delete name).
    if (name === "jobs") return post({ t: "cmd", cmd: { Jobs: rest.trim() } });
    if (name === "timers") return post({ t: "cmd", cmd: { Timers: rest.trim() } });
    if (name === "sites") return post({ t: "cmd", cmd: { Sites: rest.trim() } });
    if (name === "summary") return post({ t: "cmd", cmd: "ShowSummary" });
    if (name === "redo") return post({ t: "cmd", cmd: "Redo" });
    // A review is a task of its own: sent while another runs, it would reach the AI as the bare word.
    if (name === "review" && S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish first"); }
    if (name === "review") { const typed = `/review${rest.trim() ? " " + rest.trim() : ""}`; userMessage(typed, S.busy); S.own.push(typed); return post({ t: "cmd", cmd: { Submit: typed } }); }
    if (name === "export") return post({ t: "cmd", cmd: { Export: rest.trim() } });
    if (name === "goal" && rest.trim()) { userMessage(text, false); S.own.push(`/goal ${rest.trim()}`); return post({ t: "cmd", cmd: { Goal: rest.trim() } }); }
    if (window.trySkill && window.trySkill(name, rest)) return;
    return toast(`/${name} is a terminal command. Here you have /goal, /review, /redo, /export, /compact, /unload, /clear, /jobs, /timers, /sites, /summary and your own commands (type / to see them all); the rest is in the menu at the top right and in Settings.`, 7000);
  }
  userMessage(text, S.busy);
  S.own.push(text);
  post({ t: "cmd", cmd: { Submit: text } });
}
function grow() { const i = $("input"); i.style.height = "auto"; i.style.height = Math.min(200, i.scrollHeight) + "px"; drawSend(); }
function drawAttached() {
  let box = document.querySelector(".attached");
  if (!S.attached.length) { if (box) box.remove(); return; }
  if (!box) { box = el("div", "attached"); $("composer").insertBefore(box, document.querySelector(".input-box")); }
  box.textContent = "";
  drawSend();
  S.attached.forEach((a, i) => { const s = el("span", "", a.name); if (window.thumb) window.thumb(s, a.path); const x = el("button", "", "×"); x.setAttribute("aria-label", `Remove ${a.name}`); x.addEventListener("click", () => { S.attached.splice(i, 1); drawAttached(); }); s.appendChild(x); box.appendChild(s); });
}
function stop() { post({ t: "stop" }); }

function openSignIn(startNow) {
  $("signin-title").textContent = "Sign in to LessStrict";
  $("signin-about").textContent = "Optional — unlock LessStrict cloud models, free promotional models, one-click site deploys, and Remote Control. Subscriptions, local models, and API keys work without an account.";
  $("signin-error").hidden = true;
  $("signin-noproxy").hidden = true;
  $("signin-code").hidden = true;
  $("signin-go").hidden = false;
  $("signin-go").textContent = "Sign in with browser";
  $("signin-skip").textContent = startNow ? "Cancel — stay in local mode" : "Continue without an account";
  $("signin").hidden = false;
  if (startNow) {
    $("signin-go").hidden = true;
    post({ t: "signin" });
  }
}
window.openSignIn = openSignIn;

function drawWelcomeSetup() {
  const host = $("welcome-setup");
  if (!host) return;
  const needSetup = (S.models || []).length === 0;
  host.hidden = !needSetup;
  if (!needSetup) return;
  if (host.dataset.drawn === "1") return;
  host.dataset.drawn = "1";
  host.textContent = "";
  host.appendChild(el("div", "welcome-setup-h", "Connect an AI model to get started — no account required"));
  const grid = el("div", "welcome-setup-grid");
  const cards = [
    ["Subscriptions", "Claude Code, Antigravity, Kimi, Codex, Gemini, Z.AI", () => { $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("subscriptions"); }],
    ["Local models", "Ollama, LM Studio, or built-in GGUF runner", () => { $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("local"); }],
    ["API keys (BYOK)", "OpenAI, Anthropic, Google, OpenRouter, or custom", () => { $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("providers"); }],
    ["LessStrict Cloud", "Sign in for hosted & free models, /deploy, Remote", () => openSignIn(true)],
  ];
  for (const [k, d, fn] of cards) {
    const b = el("button", "ws-setup-card");
    b.type = "button";
    b.append(el("span", "idea-k", k), el("span", "idea-t", d));
    b.addEventListener("click", fn);
    grid.appendChild(b);
  }
  host.appendChild(grid);
}

// ---------- What the program sends ----------
window.ls = {
  recv(m) {
    // The conversation on screen is fading out (see beginLoad): this is taken in right after.
    if (Load.held) { Load.held.push(m); return; }
    switch (m.t) {
      case "boot": {
        const booted = !!(m.ready || m.signedIn);
        S.boot = m; S.models = m.models || []; S.settings = m.settings || {}; S.cwd = m.cwd || "";
        $("boot").hidden = true;
        $("signin").hidden = booted;
        $("shell").hidden = !booted;
        $("app").classList.remove("loading");
        if (booted) {
          $("version").textContent = m.version;
          $("account").textContent = m.signedIn ? `${m.email}${m.plan ? ` · ${m.plan}` : ""}` : "Local mode · Sign in";
          S.replaying = !!m.replaying;
          $("folder-name").textContent = S.cwd;
          $("welcome-folder").textContent = short(S.cwd);
          drawWelcomeSetup();
          post({ t: "sessions" });
          $("input").focus();
          // A session of this window's own has nothing to replay: it is here already.
          loadProgress();
        }
        break;
      }
      case "events":
        // The events are the conversation on screen's own: the program sends no other. They are not
        // marked with it: many are plain strings ("TurnStarted", "Cleared"), and in strict mode
        // giving a string a property throws, which lost every one of them.
        for (const e of m.list) { try { onEvent(e); } catch (err) { console.error(err, e); } }
        // Keep deferred texts batched until endLoad() renders them once after replay finishes.
        if (S.loading) loadProgress();
        break;
      case "sessions":
        S.sessions = m.list; S.running = m.running || []; S.pinned = m.pinned || []; S.hiddenProjects = m.hidden || []; if (m.cwd) S.cwd = m.cwd;
        // A running conversation is known by its short id; its saved one ties it to a row.
        for (const r of S.running) if (r.id && r.saved) noteSession(r.id, r.saved);
        drawSessions();
        break;
      case "mcp": S.mcp = m.list; if (!$("settings").hidden) drawSettings(); break;
      case "signin": $("signin").hidden = false; $("signin-code").hidden = false; $("signin-code-value").textContent = m.code; $("signin-go").hidden = true; $("signin-error").hidden = true; $("signin-skip").textContent = "Cancel — stay in local mode"; break;
      case "signin_done": $("signin").hidden = true; $("signin-code").hidden = true; $("signin-go").hidden = false; break;
      case "signin_error": {
        $("signin").hidden = false;
        $("signin-error").textContent = m.text; $("signin-error").hidden = false; $("signin-code").hidden = true; $("signin-go").hidden = false; $("signin-go").textContent = "Try again";
        $("signin-skip").textContent = "Continue in local mode";
        // Not being able to reach LessStrict is not a sign-in problem, and a proxy in the way is the first suspect.
        $("signin-title").textContent = m.unreachable ? "LS Code cannot reach LessStrict" : "Sign in to LessStrict";
        $("signin-about").textContent = m.proxy
          ? `LS Code is set to connect through your proxy (${m.proxy}), and the connection did not get through it. You can connect without it or continue in local mode.`
          : m.unreachable ? "Check your internet connection, then try again — or continue in local mode with your local models, subscriptions, and API keys."
          : "Optional — unlock LessStrict cloud models, free promotional models, one-click site deploys, and Remote Control.";
        $("signin-noproxy").hidden = !m.proxy;
        break;
      }
      case "image": S.attached.push({ path: m.path, name: m.name }); drawAttached(); break;
      case "toast": toast(m.text, m.ms || 3200, m.bad); break;
      case "service_old": serviceOld(); break;
      case "recovered": recovered(); break;
      // What "don't ask again" would cover for the command that is about to be asked about.
      case "scope": S.scopes.set(m.id, m.key || ""); if (S.scopes.size > 200) S.scopes.delete(S.scopes.keys().next().value); break;
      case "mcp_test_result": if (window.onMcpTestResult) window.onMcpTestResult(m); break;
      case "local_download_progress": if (window.onLocalDownloadProgress) window.onLocalDownloadProgress(m.progress); break;
      case "local_search_result": if (window.onLocalSearchResult) window.onLocalSearchResult(m); break;
      case "local_test_result": if (window.onLocalTestResult) window.onLocalTestResult(m.result); break;
      case "sub_test_result": if (window.onSubTestResult) window.onSubTestResult(m.result); break;
      case "data": if (m.what === "browser") { S.browserInfo = m.data || { extensions: [] }; if (!$("settings").hidden) drawSettings(); } if (window.onData) window.onData(m); break;
      case "files": for (const f of m.list) if (!S.attached.some((a) => a.path === f.path)) S.attached.push(f); drawAttached(); $("input").focus(); break;
      case "reset":
        // Another session takes the screen. What it holds follows, and is shown when it is all here.
        beginLoad(null, true);
        S.asked = ""; $("feed").textContent = ""; S.group = null; S.own = []; S.tools.clear(); S.unseen.clear(); S.unseenThink.clear(); S.streaming = null; S.thinking = null; S.lastThink = null; S.question = null; S.permission = null; S.state = null; S.totals = null; drawUsage(); setBusy(false); forgetPlan(); drawSheet();
        break;
      default: if (window.onStudioMsg) window.onStudioMsg(m); break;
    }
  },
};
// Native WebView2 PostWebMessageAsJson delivery avoids per-message V8 script parse/compile overhead.
if (window.chrome && window.chrome.webview) {
  window.chrome.webview.addEventListener("message", (e) => {
    const d = typeof e.data === "string" ? JSON.parse(e.data) : e.data;
    if (d && window.ls && window.ls.recv) window.ls.recv(d);
  });
}

// ---------- Wiring ----------
$("signin-go").addEventListener("click", () => { $("signin-go").hidden = true; $("signin-error").hidden = true; post({ t: "signin" }); });
$("signin-noproxy").addEventListener("click", () => { $("signin-noproxy").hidden = true; $("signin-error").hidden = true; post({ t: "proxy_off" }); post({ t: "signin" }); });
if ($("signin-skip")) $("signin-skip").addEventListener("click", () => { $("signin").hidden = true; post({ t: "signin_cancel" }); });
$("send").addEventListener("click", () => (stopsNow() ? stop() : submit()));
$("input").addEventListener("input", () => { grow(); clearTimeout(Kept.timer); Kept.timer = setTimeout(() => Kept.set("draft", $("input").value), 300); });
$("input").addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); submit(); } });
$("input").addEventListener("paste", (e) => {
  for (const item of e.clipboardData?.items || []) {
    if (item.type.startsWith("image/")) {
      e.preventDefault();
      const r = new FileReader();
      r.onload = () => post({ t: "image", data: String(r.result) });
      r.readAsDataURL(item.getAsFile());
    }
  }
});
// While a task runs, a new conversation opens beside it and the task carries on in the background.
$("new-session").addEventListener("click", () => {
  // What is on screen fades out first; an empty conversation has nothing to fade.
  if ($("feed").childElementCount) beginLoad();
  post(S.busy ? { t: "new_in", cwd: (S.state && S.state.cwd) || S.cwd } : { t: "cmd", cmd: "Clear" });
  $("input").focus();
});
$("folder").addEventListener("click", () => { if (S.busy) return toast("Stop the running task before changing the folder."); post({ t: "folder" }); });
$("open-settings").addEventListener("click", () => { $("settings").hidden = false; drawSettings(); });
$("close-settings").addEventListener("click", () => ($("settings").hidden = true));
$("attention-close").addEventListener("click", () => ($("attention").hidden = true));
$("to-bottom").addEventListener("click", () => { S.stick = true; $("to-bottom").hidden = true; follow(); });
let scrollRaf = 0;
$("scroll").addEventListener("scroll", () => {
  if (scrollRaf) return;
  scrollRaf = requestAnimationFrame(() => {
    scrollRaf = 0;
    if (S.loading) return;
    S.stick = atBottom();
    $("to-bottom").hidden = S.stick;
  });
}, { passive: true });
document.querySelectorAll(".idea").forEach((b) => b.addEventListener("click", () => { $("input").value = b.dataset.text; grow(); $("input").focus(); }));
document.querySelectorAll("#mode button").forEach((b) => b.addEventListener("click", () => post({ t: "mode", mode: b.dataset.mode })));
document.querySelectorAll(".select-btn").forEach((b) => b.addEventListener("click", (e) => { e.stopPropagation(); const m = b.parentElement.querySelector(".menu"); const was = m.hidden; closeMenus(); m.hidden = !was; }));
// The model list opens ready to be typed into, scrolled to the model in use.
$("model-select").querySelector(".select-btn").addEventListener("click", () => {
  const menu = $("model-select").querySelector(".menu");
  if (menu.hidden) return;
  const find = menu.querySelector(".menu-find input");
  if (find) { find.value = ""; find.dispatchEvent(new Event("input")); find.focus(); }
  const on = menu.querySelector("button.on");
  if (on) on.scrollIntoView({ block: "center" });
});
document.addEventListener("click", (e) => {
  closeMenus();
  const a = e.target.closest("a[href]");
  if (a) { e.preventDefault(); post({ t: "open", url: a.href }); }
  const c = e.target.closest(".copy");
  if (c) {
    navigator.clipboard.writeText(c.parentElement.querySelector("code").textContent).then(() => {
      c.textContent = "✓ Copied";
      c.classList.add("copied");
      clearTimeout(c._t);
      c._t = setTimeout(() => { c.textContent = "Copy"; c.classList.remove("copied"); }, 1400);
    });
  }
});
if (typeof ResizeObserver === "function") {
  new ResizeObserver((entries) => {
    const e = entries[0];
    const h = e && e.borderBoxSize && e.borderBoxSize[0] ? Math.round(e.borderBoxSize[0].blockSize) : $("composer").offsetHeight;
    if (h) $("main").style.setProperty("--composer-h", `${h}px`);
  }).observe($("composer"));
}
// A link clicked with the wheel (or any other button) goes to the user's browser too: the window never opens one of its own.
document.addEventListener("auxclick", (e) => {
  const a = e.target.closest && e.target.closest("a[href]");
  if (!a) return;
  e.preventDefault();
  if (e.button === 1) post({ t: "open", url: a.href });
});
$("title").addEventListener("click", () => {
  const b = $("title");
  const input = el("input", "title-edit");
  input.value = S.state?.title || "";
  input.maxLength = 80;
  input.placeholder = "Name this conversation";
  b.replaceWith(input);
  input.focus(); input.select();
  let done = false;
  const finish = (save) => { if (done) return; done = true; if (save) post({ t: "cmd", cmd: { Rename: input.value.trim() } }); input.replaceWith(b); b.textContent = save && input.value.trim() ? input.value.trim() : S.state?.title || S.asked || "New conversation"; };
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") finish(true); if (e.key === "Escape") finish(false); });
  input.addEventListener("blur", () => finish(true));
});
// The list on the left is kept fresh while the window is open: a task in the background may finish or ask something.
setInterval(() => { if (S.boot && (S.boot.ready || S.boot.signedIn) && !document.hidden) post({ t: "sessions" }); }, 8000);
document.addEventListener("keydown", (e) => {
  if (e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "n") { e.preventDefault(); return $("new-session").click(); }
  if (e.ctrlKey && e.key === ",") { e.preventDefault(); return $("open-settings").click(); }
  const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName || "");
  if (e.key === "Escape") {
    if (!$("signin").hidden && S.boot && (S.boot.ready || S.boot.signedIn)) { $("signin").hidden = true; post({ t: "signin_cancel" }); return; }
    if (!$("settings").hidden) { $("settings").hidden = true; return; }
    closeMenus();
    if (S.permission) return decide("Deny");
    // Stopping takes two presses, so a slip of the finger does not throw work away.
    if (S.busy) { if (Date.now() - S.lastEsc < 1500) { stop(); S.lastEsc = 0; } else { S.lastEsc = Date.now(); toast("Press Esc again to stop the task", 1500); } }
    return;
  }
  if (S.permission && (!typing || $("input").value === "")) {
    const k = e.key.toLowerCase();
    if (k === "y") { e.preventDefault(); return decide("Once"); }
    if (k === "a" && $("sheet").dataset.always) { e.preventDefault(); return decide("Always"); }
    if (k === "n") { e.preventDefault(); return decide("Deny"); }
  }
  if (S.question && !S.permission && !typing && /^[1-9]$/.test(e.key)) { const o = S.question.options[Number(e.key) - 1]; if (o) { e.preventDefault(); answer(o); } }
});
if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", () => post({ t: "ready" }), { once: true });
} else {
  post({ t: "ready" });
}
