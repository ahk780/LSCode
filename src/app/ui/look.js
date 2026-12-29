// How LS Code's window looks and is arranged, on top of what app.js, more.js and projects.js do:
// the colour a project, a kind of step and a permission mode each have; and Settings laid out as
// sections with a list to move between them. Loaded last.
"use strict";

// ---------- A colour for each project, from its name, so it is recognised at a glance ----------
function hueOf(text) {
  let h = 7;
  for (const c of String(text).toLowerCase()) h = (h * 31 + c.charCodeAt(0)) % 360;
  // Kept away from the reds, which mean "full access" and errors here.
  return 30 + (h % 300);
}
function badge(path) {
  const name = nameOf(path) || "?";
  // The letter is drawn by the stylesheet, so the text of what the badge sits in stays the plain name.
  const b = el("i", "pbadge");
  b.dataset.l = name.slice(0, 1).toUpperCase();
  b.style.setProperty("--h", hueOf(name));
  b.setAttribute("aria-hidden", "true");
  return b;
}
// The project's badge goes wherever the project is named: before the title and in the message box.
// Those names are written again whenever a task starts or ends, so the badge is put back each time
// (it used to go missing from the top for as long as a task ran).
const drawWhereLook = drawWhere;
drawWhere = function (list) {
  const cwd = nowCwd();
  drawWhereLook(list);
  const chip = $("project-chip");
  if (chip && chip.dataset.badged !== cwd) {
    chip.dataset.badged = cwd;
    const t = nameOf(cwd);
    chip.textContent = "";
    chip.append(badge(cwd || t), el("span", "", t));
  }
  const where = $("where").querySelector(".select-btn");
  if (where && where.dataset.badged !== cwd) {
    where.dataset.badged = cwd;
    const old = where.querySelector(".pbadge");
    if (old) old.remove();
    where.insertBefore(badge(cwd), where.firstChild);
  }
};

// ---------- The permission mode colours the message box, so what may happen is always in view ----------
const drawTopLook = drawTop;
drawTop = function () {
  drawTopLook();
  if (S.state) {
    $("composer").dataset.mode = S.state.mode;
    const on = document.querySelector(`#mode button[data-mode="${S.state.mode}"] .n`);
    if (on) $("mode-name").textContent = on.textContent;
  }
  syncEmpty();
};
// An empty conversation has its message box in the middle of the window. While another
// conversation is being put on screen the page is empty for a moment without being an empty
// conversation: the box stays where it is, and takes its place when that one is all here.
function syncEmpty() { if (!S.loading) $("main").classList.toggle("empty", $("feed").childElementCount === 0); }
function foldAllUsers() {
  // Cheap text heuristic skips layout reads on short messages so off-screen content-visibility stays intact.
  const tall = [];
  for (const n of $("feed").querySelectorAll(".msg-user")) {
    if (n.dataset.folded) continue;
    const raw = n.dataset.raw || n.textContent || "";
    if (raw.length < 320 && (raw.match(/\n/g) || []).length < 6) continue;
    if (n.scrollHeight >= 260) tall.push(n);
  }
  for (const n of tall) applyFold(n);
}
window.onFeedChange = syncEmpty;
window.afterLoad = () => { syncEmpty(); foldAllUsers(); };

// ---------- Settings: sections, and a list to move between them ----------
S.settingsPage = "Work";
// The sections in the order a person looks for them, under the short names the list shows.
const PAGE_ORDER = ["Work", "voice", "rules", "models", "team", "subscriptions", "providers", "local", "Browser", "Sounds", "skills", "plugins", "custom", "mcp", "memory", "servers", "dbs", "schedules", "workflows", "hooks", "remote", "proxy", "About"];
const PAGE_NAMES = { Work: "General", voice: "Voice & Jarvis", rules: "Permission rules", models: "Models and limits", team: "Team & workspaces", subscriptions: "Subscriptions", providers: "Your own models", local: "Local models", plugins: "Plugins", custom: "Commands & agents", mcp: "MCP servers", schedules: "Scheduled tasks", workflows: "Workflows", remote: "Remote control" };
const PAGE_ICONS = {
  voice: '<path d="M8 2.2a2.2 2.2 0 0 1 2.2 2.2v3.2a2.2 2.2 0 1 1-4.4 0V4.4A2.2 2.2 0 0 1 8 2.2z"/><path d="M4.2 7.6a3.8 3.8 0 0 0 7.6 0M8 11.4v2.4M5.8 13.8h4.4"/>',
  Browser: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M1.5 6h13"/>',
  Sounds: '<path d="M3 6.5v3h2.5L9 12.5v-9L5.5 6.5zM11.5 6a3 3 0 0 1 0 4"/>',
  Work: '<path d="M8 2l5 2.5v3.5c0 3-2.2 5-5 6-2.8-1-5-3-5-6V4.5z"/>',
  rules: '<path d="M8 1.8 13.2 4v3.8c0 3.3-2.3 5.5-5.2 6.4-2.9-.9-5.2-3.1-5.2-6.4V4z"/><path d="M5.7 8l1.6 1.6L10.6 6.3"/>',
  models: '<circle cx="8" cy="8" r="2.2"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4"/>',
  team: '<circle cx="6" cy="5.5" r="2.2"/><path d="M2 13c0-2.2 1.8-3.6 4-3.6s4 1.4 4 3.6"/><circle cx="11.5" cy="6.2" r="1.7"/><path d="M11.5 9.5c1.6 0 3 1 3 2.8"/>',
  subscriptions: '<path d="M9.5 2 4 8.8h4.2L6.5 14 12 7.2H7.8z"/>',
  skills: '<path d="M8 2l1.8 3.7 4 .6-2.9 2.8.7 4L8 11.2 4.4 13.1l.7-4L2.2 6.3l4-.6z"/>',
  plugins: '<path d="M6.5 2.5h3v2.5h2.5v3h-1.8a1.5 1.5 0 0 0 0 3h1.8v2.5h-9v-11h3.5z"/>',
  custom: '<path d="M3 4.5L6.5 8 3 11.5M8 11.5h5"/>',
  providers: '<circle cx="5.2" cy="10.8" r="2.7"/><path d="M7.2 8.8 13 3M10.6 5.4l1.9 1.9M12 4l1.5 1.5"/>',
  local: '<rect x="2" y="2.5" width="12" height="8" rx="1.5"/><path d="M5.5 13.5h5M8 10.5v3"/>',
  mcp: '<path d="M6 2v4M10 2v4M4 6h8v2a4 4 0 0 1-8 0zM8 12v2"/>',
  memory: '<path d="M4 2.5h8v11l-4-2.5-4 2.5z"/>',
  servers: '<rect x="2" y="2.5" width="12" height="4.5" rx="1.2"/><rect x="2" y="9" width="12" height="4.5" rx="1.2"/>',
  dbs: '<ellipse cx="8" cy="4" rx="5" ry="2"/><path d="M3 4v8c0 1.1 2.2 2 5 2s5-.9 5-2V4"/>',
  schedules: '<circle cx="8" cy="8" r="6"/><path d="M8 4.5V8l2.5 1.5"/>',
  workflows: '<path d="M3 4h4v3H3zM9 9h4v3H9zM7 5.5h3v3.5"/>',
  hooks: '<path d="M6 2.5v6a3 3 0 0 0 6 0M6 2.5h0M4 4.5l2-2 2 2"/>',
  remote: '<rect x="4.5" y="1.5" width="7" height="13" rx="1.5"/><path d="M7.5 12h1"/>',
  proxy: '<circle cx="8" cy="8" r="6"/><path d="M2 8h12M8 2c2 2 2 10 0 12M8 2c-2 2-2 10 0 12"/>',
  About: '<circle cx="8" cy="8" r="6"/><path d="M8 7.2v4M8 4.8h.01"/>',
};
function layoutSettings() {
  const body = $("settings-body"), nav = $("settings-nav");
  if (!nav) return;
  const pages = [];
  for (const node of body.children) {
    if (node.matches("section.group")) pages.push({ key: node.querySelector("h3").textContent, title: node.querySelector("h3").textContent, node });
    else if (node.matches("details.part")) pages.push({ key: node.dataset.part, title: node.querySelector("summary").textContent, node });
  }
  const place = (p) => { const i = PAGE_ORDER.indexOf(p.key); return i < 0 ? PAGE_ORDER.length : i; };
  pages.sort((a, b) => place(a) - place(b));
  for (const p of pages) p.title = PAGE_NAMES[p.key] || p.title;
  if (!pages.some((p) => p.key === S.settingsPage)) S.settingsPage = pages.length ? pages[0].key : "";
  for (const p of pages) p.node.classList.toggle("shown", p.key === S.settingsPage);
  const navSig = pages.map((p) => p.key).join("|");
  const existingBtns = nav.querySelectorAll("button[data-page]");
  if (nav.dataset.pagesSig === navSig && existingBtns.length === pages.length) {
    existingBtns.forEach((b) => {
      const on = b.dataset.page === S.settingsPage;
      b.classList.toggle("on", on);
      b.setAttribute("aria-current", on ? "page" : "false");
    });
  } else {
    nav.dataset.pagesSig = navSig;
    delete nav.dataset.groupedSig;
    nav.textContent = "";
    for (const p of pages) {
      const on = p.key === S.settingsPage;
      const b = el("button", on ? "on" : "");
      b.dataset.page = p.key;
      b.setAttribute("aria-current", on ? "page" : "false");
      const ico = el("span", "ico");
      ico.innerHTML = `<svg viewBox="0 0 16 16" aria-hidden="true">${PAGE_ICONS[p.key] || PAGE_ICONS.About}</svg>`;
      b.append(ico, el("span", "", p.title));
      b.addEventListener("click", () => showSettingsPage(p.key));
      nav.appendChild(b);
    }
  }
  const cur = pages.find((p) => p.key === S.settingsPage);
  $("settings-title").textContent = cur ? cur.title : "Settings";
}
function showSettingsPage(key) {
  if (typeof closeFloatingModelPicker === "function") closeFloatingModelPicker(false);
  S.settingsPage = key;
  for (const d of document.querySelectorAll("#settings-body details.part")) {
    const want = d.dataset.part === key;
    if (want) {
      if (S.open) S.open.add(key);
      if (!d.open) {
        d._knownOpen = true;
        d.open = true;
        if (typeof d._onOpen === "function") d._onOpen();
      }
    } else {
      if (d.open) {
        d._knownOpen = false;
        d.open = false;
      }
      if (S.open) S.open.delete(d.dataset.part);
    }
  }
  layoutSettings();
  $("settings-body").scrollTop = 0;
}
const moreSettingsLook = window.moreSettings;
window.moreSettings = function (body) {
  moreSettingsLook(body);
  // A section opened directly by other means (a link, a test) becomes the active page without
  // letting previously visited <details> sections hijack S.settingsPage on redraw.
  for (const d of body.querySelectorAll("details.part")) {
    d._onUserOpen = () => {
      if (S.settingsPage !== d.dataset.part) {
        S.settingsPage = d.dataset.part;
        for (const other of body.querySelectorAll("details.part")) {
          if (other !== d) {
            if (other.open) { other._knownOpen = false; other.open = false; }
            if (S.open) S.open.delete(other.dataset.part);
          }
        }
        layoutSettings();
      }
    };
  }
  layoutSettings();
};
// Clicking beside the settings window closes it, as with any dialog.
$("settings").addEventListener("mousedown", (e) => {
  if (e.target !== $("settings")) return;
  if (typeof closeFloatingModelPicker === "function" && closeFloatingModelPicker(false)) return;
  $("settings").hidden = true;
});

// ---------- Code blocks: the language named, the code coloured ----------
// The colouring works on the raw text and escapes each piece itself, so nothing in a code block
// can ever become markup.
const KEYWORDS = new Set("const let var function return if else for while do import from export default class extends new await async try catch finally throw typeof instanceof in of switch case break continue yield static public private protected interface type enum implements def lambda pass raise except with as not and or is None True False self fn pub use mod struct impl trait match mut ref where crate super package func go defer chan select map range nil void int long float double bool char string null undefined true false this echo then fi done elif end begin".split(" "));
const HASH_COMMENTS = new Set(["py", "python", "sh", "bash", "zsh", "shell", "yaml", "yml", "toml", "rb", "ruby", "ps1", "powershell", "dockerfile", "makefile", "ini", "conf", "r"]);
const HL_RE = new Map();
function hlRegex(lang) {
  const mode = HASH_COMMENTS.has(lang) ? "hash" : (lang === "html" || lang === "xml") ? "xml" : lang === "sql" ? "sql" : lang === "css" ? "css" : (lang === "rs" || lang === "rust") ? "rust" : "c";
  let re = HL_RE.get(mode);
  if (!re) {
    const comment = mode === "hash" ? "#[^\\n]*" : mode === "xml" ? "<!--[\\s\\S]*?-->" : mode === "sql" ? "--[^\\n]*" : mode === "css" ? "\\/\\*[\\s\\S]*?\\*\\/" : "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/";
    // Rust lifetimes ('a, 'static, '_) must not swallow the line as a single-quoted string.
    const str = mode === "rust"
      ? `"(?:\\\\.|[^"\\\\\\n])*"|'(?:\\\\(?:x[0-9a-fA-F]{2}|u\\{[0-9a-fA-F_]+\\}|.)|[^'\\\\\\n])'`
      : `"(?:\\\\.|[^"\\\\\\n])*"|'(?:\\\\.|[^'\\\\\\n])*'|\`(?:\\\\.|[^\`\\\\])*\``;
    re = new RegExp(`(${comment})|(${str})|\\b(\\d+(?:\\.\\d+)?)\\b|\\b([A-Za-z_][A-Za-z0-9_]*)\\b`, "g");
    HL_RE.set(mode, re);
  }
  re.lastIndex = 0;
  return re;
}
const PLAIN_LANGS = new Set(["", "text", "txt", "plain", "plaintext", "raw", "csv", "tsv", "log", "output", "console"]);
const MD_HL_LANGS = new Set(["markdown", "md", "mdx", "rmd", "mkd"]);
function highlightMarkdownInline(raw) {
  let out = "", i = 0;
  while (i < raw.length) {
    if (raw[i] === "`") {
      let run = 0;
      while (i + run < raw.length && raw[i + run] === "`") run++;
      let j = i + run, found = -1;
      while (j < raw.length) {
        if (raw[j] === "`") {
          let cr = 0;
          while (j + cr < raw.length && raw[j + cr] === "`") cr++;
          if (cr === run) { found = j; break; }
          j += cr;
        } else j++;
      }
      if (found >= 0) {
        out += `<span class="tok-s">${esc(raw.slice(i, found + run))}</span>`;
        i = found + run;
        continue;
      }
      out += esc(raw.slice(i, i + run));
      i += run;
      continue;
    }
    if (raw[i] === "*" && raw[i + 1] === "*") {
      const end = raw.indexOf("**", i + 2);
      if (end > i + 2) {
        out += `<span class="tok-t">${esc(raw.slice(i, end + 2))}</span>`;
        i = end + 2;
        continue;
      }
    }
    if (raw[i] === "[") {
      const cb = raw.indexOf("]", i + 1);
      if (cb > i + 1 && raw[cb + 1] === "(") {
        const cp = raw.indexOf(")", cb + 2);
        if (cp > cb + 2) {
          out += `<span class="tok-f">${esc(raw.slice(i, cb + 1))}</span><span class="tok-s">${esc(raw.slice(cb + 1, cp + 1))}</span>`;
          i = cp + 1;
          continue;
        }
      }
    }
    out += esc(raw[i++]);
  }
  return out;
}
function highlightMarkdownSource(raw) {
  const lines = raw.split("\n");
  let innerCh = "", innerLen = 0;
  return lines.map((line) => {
    const trimmed = line.replace(/^ {0,3}/, "");
    if (innerLen) {
      const m = trimmed.match(/^(`{3,}|~{3,})[ \t]*$/);
      if (m && m[1][0] === innerCh && m[1].length >= innerLen) {
        innerCh = ""; innerLen = 0;
        return `<span class="tok-c">${esc(line)}</span>`;
      }
      return `<span class="tok-s">${esc(line)}</span>`;
    }
    const open = trimmed.match(/^(`{3,}|~{3,})(.*)$/);
    if (open && !(open[1][0] === "`" && open[2].includes("`"))) {
      innerCh = open[1][0]; innerLen = open[1].length;
      return `<span class="tok-c">${esc(line)}</span>`;
    }
    if (/^#{1,6}[ \t]+/.test(trimmed)) return `<span class="tok-k">${esc(line)}</span>`;
    if (/^(?:(-[ \t]*){3,}|(\*[ \t]*){3,}|(_[ \t]*){3,})$/.test(trimmed)) return `<span class="tok-c">${esc(line)}</span>`;
    if (/^>/.test(trimmed)) return `<span class="tok-c">${esc(line)}</span>`;
    if (/^\|[\s:|-]+\|[ \t]*$/.test(trimmed)) return `<span class="tok-c">${esc(line)}</span>`;
    const li = line.match(/^([ \t]*(?:[-*+]|\d+[.)])[ \t]+)(.*)$/);
    if (li) return `<span class="tok-k">${esc(li[1])}</span>${highlightMarkdownInline(li[2])}`;
    return highlightMarkdownInline(line);
  }).join("\n");
}
window.highlight = function (raw, lang) {
  lang = String(lang || "").toLowerCase();
  if (PLAIN_LANGS.has(lang)) return esc(raw);
  if (MD_HL_LANGS.has(lang)) return highlightMarkdownSource(raw);
  if (lang === "diff" || lang === "patch") {
    // Read line by line with hunk state (readDiff, app.js): inside a hunk a removed "-- note" is a removal, not a heading.
    return readDiff(raw).map(({ line: l, kind }) => (kind === "file" || kind === "hunk" ? `<span class="tok-k">${esc(l)}</span>` : kind === "add" ? `<span class="tok-add">${esc(l)}</span>` : kind === "del" ? `<span class="tok-del">${esc(l)}</span>` : esc(l))).join("\n");
  }
  if (lang === "json" || lang === "jsonc") {
    return raw.replace(/(\/\/[^\n]*)|("(?:\\.|[^"\\\n])*")(\s*:)?|\b(true|false|null)\b|\b(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)\b/g, (m, c, s, colon, kw, num) => {
      if (c) return `<span class="tok-c">${esc(c)}</span>`;
      if (s) return colon ? `<span class="tok-f">${esc(s)}</span>${esc(colon)}` : `<span class="tok-s">${esc(s)}</span>`;
      if (kw) return `<span class="tok-k">${esc(kw)}</span>`;
      if (num) return `<span class="tok-n">${esc(num)}</span>`;
      return esc(m);
    });
  }
  if (lang === "html" || lang === "xml" || lang === "svg") {
    return raw.replace(/(<!--[\s\S]*?-->)|(<\/?[A-Za-z][A-Za-z0-9:-]*)|(\s[A-Za-z_:][A-Za-z0-9_.:-]*)(=)|("(?:\\.|[^"\\]*)")/g, (m, c, tag, attr, eq, str) => {
      if (c) return `<span class="tok-c">${esc(c)}</span>`;
      if (tag) return `<span class="tok-k">${esc(tag)}</span>`;
      if (attr) return `<span class="tok-f">${esc(attr)}</span>${esc(eq)}`;
      if (str) return `<span class="tok-s">${esc(str)}</span>`;
      return esc(m);
    });
  }
  const re = hlRegex(lang);
  let out = "", last = 0, m;
  while ((m = re.exec(raw))) {
    out += esc(raw.slice(last, m.index));
    last = m.index + m[0].length;
    if (m[1]) out += `<span class="tok-c">${esc(m[1])}</span>`;
    else if (m[2]) out += `<span class="tok-s">${esc(m[2])}</span>`;
    else if (m[3]) out += `<span class="tok-n">${esc(m[3])}</span>`;
    else if (KEYWORDS.has(m[4])) out += `<span class="tok-k">${esc(m[4])}</span>`;
    else if (/^[A-Z][A-Za-z0-9_]*$/.test(m[4]) && m[4].length > 1) out += `<span class="tok-t">${esc(m[4])}</span>`;
    else if (raw[last] === "(") out += `<span class="tok-f">${esc(m[4])}</span>`;
    else out += esc(m[4]);
  }
  return out + esc(raw.slice(last));
};

// ---------- A long message of the user's is folded, so the answer stays in view ----------
function applyFold(node) {
  if (node.dataset.folded) return;
  node.dataset.folded = "1";
  node.classList.add("long");
  const more = el("button", "unfold", "Show all");
  more.addEventListener("click", () => { const open = node.classList.toggle("open"); more.textContent = open ? "Show less" : "Show all"; });
  node.appendChild(more);
}
function fold(node) {
  if (node.dataset.folded || node.scrollHeight < 260) return;
  applyFold(node);
}
window.foldUserMessage = fold;

// Turn-level action bars (Copy, Retry, Edit, Rewind) are handled cleanly without layout shift by studio.js.

// ---------- Who is signed in (or Local mode) ----------
function drawAccount() {
  const box = $("account");
  if (!S.boot) return;
  const teamName = S.boot.signedIn && S.boot.team ? S.boot.team.name : "";
  const key = S.boot.signedIn ? `in:${S.boot.email}:${S.boot.plan}:${teamName}` : "guest";
  if (box.dataset.for === key) return;
  box.dataset.for = key;
  box.textContent = "";
  if (S.boot.signedIn && S.boot.email) {
    const who = el("i", "avatar");
    who.dataset.l = (teamName || S.boot.email).slice(0, 1).toUpperCase();
    who.style.setProperty("--h", hueOf(teamName || S.boot.email));
    const text = el("span", "who", teamName ? `${teamName}` : S.boot.email);
    box.append(who, text);
    if (teamName) box.appendChild(el("span", "plan team-pill", "Team"));
    else if (S.boot.plan) box.appendChild(el("span", "plan", S.boot.plan));
    box.title = teamName ? `Active team: ${teamName} (${S.boot.email}) — click to switch workspace` : S.boot.email;
  } else {
    const who = el("i", "avatar guest");
    who.dataset.l = "L";
    who.style.setProperty("--h", 215);
    box.append(who, el("span", "who", "Local mode"), el("span", "plan signin-pill", "Sign in"));
    box.title = "Working in local mode — click for menu or to sign in to LessStrict";
  }
}
const drawTopLook2 = drawTop;
drawTop = function () { drawTopLook2(); drawAccount(); };

// ---------- The command palette: Ctrl+K, then type what you want ----------
const palette = el("div", "palette");
palette.hidden = true;
palette.innerHTML = '<div class="palette-card" role="dialog" aria-modal="true" aria-label="Commands"><input id="palette-input" type="text" placeholder="Type a command, a project or a conversation" autocomplete="off" spellcheck="false"><div id="palette-list" role="listbox"></div><div class="palette-foot"><span><kbd>↑</kbd><kbd>↓</kbd> to move</span><span><kbd>Enter</kbd> to choose</span><span><kbd>Esc</kbd> to close</span></div></div>';
$("app").appendChild(palette);
let paletteAt = 0, paletteItems = [], paletteCache = null;
function paletteCommands() {
  const mode = (m, label, about) => ({ kind: "Mode", name: label, about, run: () => document.querySelector(`#mode button[data-mode="${m}"]`).click() });
  const list = [
    { kind: "Do", name: "New conversation", about: "In this project", run: () => $("new-session").click() },
    { kind: "Do", name: "Open a folder", about: "Start a conversation in another project", run: () => post({ t: "new_in" }) },
    { kind: "Do", name: "Attach files", about: "Add files or pictures to your message", run: () => $("attach").click() },
    { kind: "Do", name: "Work towards a goal", about: "A judge checks the work until it is done", run: () => { if (!S.goalMode) $("goal-toggle").click(); } },
    { kind: "Do", name: (S.state && S.state.repeat) ? "Edit repeat prompt" : "Repeat prompt", about: "Re-send a prompt automatically every time AI finishes", run: () => { if (window.openRepeatDialog) window.openRepeatDialog(); } },
    ...((S.state && S.state.repeat) ? [{ kind: "Do", name: "Turn off repeat prompt", about: "Stop automatic repeat after the current turn", run: () => post({ t: "cmd", cmd: "RepeatStop" }) }] : []),
    { kind: "Do", name: (S.settings && S.settings.short_replies) ? "Short replies: Turn off" : "Short replies: Turn on", about: "Keep final replies brief and easy to scan (remembered)", run: () => { if (window.setShortReplies) window.setShortReplies(!(S.settings && S.settings.short_replies)); } },
    { kind: "Do", name: "Stop the running task", about: "", run: () => { if (S.busy) stop(); else toast("Nothing is running."); } },
    mode("ask", "Ask before changes", "Asks before every file change and command"),
    mode("auto-edit", "Auto-edit", "Edits files freely, asks before commands"),
    mode("full", "Full access", "Never asks"),
    mode("plan", "Plan only", "Reads and plans, changes nothing"),
    { kind: "Settings", name: "Settings", about: "", run: () => $("open-settings").click() },
  ];
  if (S.boot && !S.boot.signedIn) {
    list.push({ kind: "Account", name: "Sign in to LessStrict", about: "Optional — cloud models, free offers, Remote Control, /deploy", run: () => { if (window.openSignIn) window.openSignIn(true); } });
  }
  for (const [tab, name, about] of [
    ["discover", "Marketplace · Discover", "Browse featured verified MCP servers, Agent Skills & Open Plugins"],
    ["mcp", "Marketplace · Official MCP Registry", "Search & install thousands of remote and local MCP servers"],
    ["skills", "Marketplace · Agent Skills (skills.sh)", "Search & preview tens of thousands of open SKILL.md skills"],
    ["plugins", "Marketplace · Open Plugins", "Install curated bundles of MCPs + Skills + Commands + Agents"],
    ["installed", "Marketplace · Installed Manager", "Enable, disable, test, or uninstall plugins, MCPs & skills"],
  ]) {
    list.push({ kind: "Marketplace", name, about, run: () => { if (window.marketplacePage) window.marketplacePage.show(true, tab); } });
  }
  for (const [tab, name, about] of [
    ["whatsapp", "Channels · WhatsApp QR Scan", "Link WhatsApp by QR or phone code & configure allowed contacts"],
    ["telegram", "Channels · Telegram Bot", "Connect Telegram bot, pairing & outbound contacts"],
    ["discord", "Channels · Discord Bot", "Connect Discord Gateway bot & allowed channels"],
    ["slack", "Channels · Slack Bot", "Connect Slack Socket Mode app"],
    ["matrix", "Channels · Matrix", "Connect Matrix / Element homeserver"],
    ["mattermost", "Channels · Mattermost", "Connect Mattermost team server"],
    ["signal", "Channels · Signal", "Connect Signal via signal-cli-rest-api"],
    ["webhooks", "Channels · Webhooks & Alerts", "Teams, Google Chat, Slack, Discord, ntfy & JSON webhooks"],
    ["activity", "Channels · Pairing & Activity Log", "Approve pending senders & inspect message audit log"],
  ]) {
    list.push({ kind: "Channels", name, about, run: () => { if (window.channelsPage) window.channelsPage.show(true, tab); } });
  }
  for (const [key, title] of [["Work", "General"], ["models", "Models and limits"], ["team", "Team & workspaces"], ["subscriptions", "Subscriptions"], ["providers", "Your own models"], ["local", "Local models"], ["Browser", "Browser"], ["Sounds", "Sounds"], ["skills", "Skills"], ["custom", "Commands & agents"], ["mcp", "MCP servers"], ["memory", "Memory"], ["servers", "Servers"], ["dbs", "Databases"], ["schedules", "Scheduled tasks"], ["hooks", "Hooks"], ["remote", "Remote control"], ["proxy", "Proxy"]]) {
    list.push({ kind: "Settings", name: title, about: "", run: () => { $("open-settings").click(); showSettingsPage(key); } });
  }
  for (const [name, about, fn] of MORE) if (!list.some((x) => x.name === name)) list.push({ kind: "Do", name: name.replace(/…$/, ""), about, run: fn });
  // The user's own commands and skills: choosing one writes its name into the message box, ready for the words after it.
  for (const k of S.skills || []) list.push({ kind: k[2] === "command" ? "Command" : "Skill", name: `/${k[0]}`, about: k[1] || "", run: () => { const i = $("input"); i.value = `/${k[0]} `; grow(); i.focus(); i.setSelectionRange(i.value.length, i.value.length); } });
  const leavePages = () => { if (window.channelsPage?.state?.open) window.channelsPage.show(false); if (window.crewPage?.state?.open) window.crewPage.show(false); if (window.marketplacePage?.state?.open) window.marketplacePage.show(false); };
  for (const p of projectList()) list.push({ kind: "Project", name: `New conversation in ${nameOf(p.cwd)}`, about: short(p.cwd), run: () => { leavePages(); post({ t: "new_in", cwd: p.cwd }); } });
  for (const r of S.running) list.push({ kind: "Running", name: r.title || "(no title)", about: nameOf(r.cwd), run: () => { leavePages(); post({ t: "attach", id: r.id }); } });
  const current = S.state ? S.state.session : "";
  for (const s of S.sessions.slice(0, 200)) if (s.id !== current) list.push({ kind: "Conversation", name: s.title || "(no title)", about: `${nameOf(s.cwd)} · ${ago(s.updated)}`, run: () => { leavePages(); post({ t: "resume", id: s.id }); } });
  for (const c of list) c._q = `${c.kind} ${c.name} ${c.about}`.toLowerCase();
  return list;
}
function drawPalette() {
  const words = $("palette-input").value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const all = paletteCache || (paletteCache = paletteCommands());
  paletteItems = (words.length ? all.filter((c) => words.every((w) => c._q.includes(w))) : all).slice(0, 60);
  paletteAt = Math.min(paletteAt, Math.max(0, paletteItems.length - 1));
  const list = $("palette-list");
  list.textContent = "";
  if (!paletteItems.length) { list.appendChild(el("div", "none", "Nothing matches. Press Esc and type it to the AI instead.")); return; }
  const frag = document.createDocumentFragment();
  paletteItems.forEach((c, i) => {
    const b = el("button", i === paletteAt ? "on" : "");
    b.dataset.i = String(i);
    b.setAttribute("role", "option");
    b.append(el("span", `kind k-${c.kind.toLowerCase()}`, c.kind), el("span", "n", c.name), el("span", "d", c.about || ""));
    frag.appendChild(b);
  });
  list.appendChild(frag);
  const on = list.children[paletteAt];
  if (on) on.scrollIntoView({ block: "nearest" });
}
$("palette-list").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-i]");
  if (b) runPalette(Number(b.dataset.i));
});
$("palette-list").addEventListener("mousemove", (e) => {
  const b = e.target.closest("button[data-i]");
  if (!b) return;
  const i = Number(b.dataset.i);
  if (paletteAt === i) return;
  const list = $("palette-list");
  if (list.children[paletteAt]) list.children[paletteAt].classList.remove("on");
  paletteAt = i;
  b.classList.add("on");
});
function movePalette(delta) {
  const n = paletteItems.length;
  if (!n) return;
  const list = $("palette-list");
  if (list.children[paletteAt]) list.children[paletteAt].classList.remove("on");
  paletteAt = (paletteAt + delta + n) % n;
  const on = list.children[paletteAt];
  if (on) { on.classList.add("on"); on.scrollIntoView({ block: "nearest" }); }
}
function openPalette() { paletteCache = paletteCommands(); palette.hidden = false; $("palette-input").value = ""; paletteAt = 0; drawPalette(); $("palette-input").focus(); }
function closePalette() { palette.hidden = true; paletteCache = null; $("input").focus(); }
function runPalette(i) { const c = paletteItems[i]; closePalette(); if (c) c.run(); }
$("palette-input").addEventListener("input", () => { paletteAt = 0; drawPalette(); });
palette.addEventListener("mousedown", (e) => { if (e.target === palette) closePalette(); });
document.addEventListener("keydown", (e) => {
  const k = e.key.toLowerCase();
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && (k === "k" || k === "p")) { e.preventDefault(); e.stopImmediatePropagation(); palette.hidden ? openPalette() : closePalette(); return; }
  if (palette.hidden) return;
  if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); closePalette(); }
  else if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); e.stopImmediatePropagation(); movePalette(e.key === "ArrowDown" ? 1 : -1); }
  else if (e.key === "Enter") { e.preventDefault(); e.stopImmediatePropagation(); runPalette(paletteAt); }
}, true);
$("hint").textContent = "Enter to send · !cmd for shell · @file · Ctrl+K / Ctrl+P commands";

// Choosing a mode closes its list, like any other choice.
document.querySelectorAll("#mode button").forEach((b) => b.addEventListener("click", () => closeMenus()));

// Narrow-window sidebar drawer toggle so conversations, Crew, and Settings stay reachable below 860px.
function setSideOpen(open) {
  const shell = $("shell"), veil = $("side-veil"), btn = $("side-toggle");
  if (!shell || !veil || !btn) return;
  shell.classList.toggle("side-open", !!open);
  veil.hidden = !open;
  btn.setAttribute("aria-expanded", String(!!open));
}
if ($("side-toggle")) $("side-toggle").addEventListener("click", () => setSideOpen(!$("shell").classList.contains("side-open")));
if ($("side-veil")) $("side-veil").addEventListener("click", () => setSideOpen(false));
$("side").addEventListener("click", (e) => {
  if (!$("shell").classList.contains("side-open")) return;
  if (e.target.closest("#new-session, .session .open, #open-settings, .crew-btn, .channels-btn")) setSideOpen(false);
});
// Esc closes the drawer, unless the account menu is open over it (.acct-pop z-index 80 > #side 55): that goes first (app.js).
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && $("shell").classList.contains("side-open") && !document.querySelector(".acct-pop:not([hidden])")) {
    e.preventDefault();
    e.stopImmediatePropagation();
    setSideOpen(false);
  }
}, true);
