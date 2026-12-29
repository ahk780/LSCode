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
  own: [], localQueued: [], question: null, permission: null, replaying: false, sessions: [], running: [], mcp: [], attached: [],
  // A short id (the background service's) → the saved conversation it is. Both name the same thing.
  sessionsById: new Map(),
  // Remembers when each active session's current turn started so switching tabs never resets the thinking clock to 0s.
  startedBySession: new Map(), liveSession: "",
  // The two-press stop: lastEsc is when a first Esc that closed nothing was pressed; escArmed is that time handed on to
  // the very next Esc press, and 0 if a press in between was taken by something else.
  lastEsc: 0, escArmed: 0, stick: true, asked: "", scopes: new Map(),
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
const fmtInline = (t) => t
  .replace(/~~((?:(?!~~|\n).)+)~~/g, "<del>$1</del>")
  .replace(/\*\*((?:(?!\*\*|\n).)+)\*\*/g, "<strong>$1</strong>")
  .replace(/(^|[^*\w])\*([^*\s]|[^*\s][^*\n]*?[^*\s])\*(?!\w)/g, "$1<em>$2</em>")
  .replace(/(^|[^_\w])_([^_\s]|[^_\s][^_\n]*?[^_\s])_(?!\w)/g, "$1<em>$2</em>");
const LOCAL_KNOWN_EXT = /^(?:pdf|mp4|m4v|webm|mov|ogv|mkv|mp3|wav|ogg|oga|m4a|flac|aac|opus|weba|png|jpe?g|webp|gif|bmp|avif|ico|svg|html?|pptx?|key|odp|docx?|rtf|odt|xlsx?|ods|csv|tsv|zip|tar|gz|tgz|7z|rar|bz2|xz|msix|exe|msi|dmg|apk|md|markdown|txt|jsonc?|jsonl|ya?ml|toml|xml|ini|conf|log|rs|tsx?|jsx?|mjs|cjs|py|go|java|kt|cpp|hpp|[ch]|cs|rb|php|swift|s?css|sql|sh|bash|ps1|bat|gql|graphql)$/i;
function unescHtml(s) {
  return String(s).replace(/&amp;/g, "&").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'");
}
function parseFileTarget(raw) {
  let s = String(raw || "").trim();
  if (s.startsWith("<") && s.endsWith(">")) s = s.slice(1, -1).trim();
  let line = null;
  // Strip #L123 or #L123-L456 fragment first
  const hashM = s.match(/#L(\d+)(?:-L?\d+)?$/i);
  if (hashM) {
    line = parseInt(hashM[1], 10) || null;
    s = s.slice(0, hashM.index);
  }
  // Strip query string / remaining fragment
  s = s.split(/[?#]/)[0];
  // Strip trailing :line, :line:col, or :line-line (preserving Windows drive letter C:\)
  const colonM = s.match(/:(\d+)(?::\d+|-\d+)?$/);
  if (colonM && colonM.index > 1) {
    if (!line) line = parseInt(colonM[1], 10) || null;
    s = s.slice(0, colonM.index);
  }
  return { clean: s, line };
}
function localExtOf(raw) {
  const { clean } = parseFileTarget(raw);
  const m = clean.match(/\.([A-Za-z0-9]{1,10})$/);
  return m ? m[1].toLowerCase() : "";
}
function localKindOf(ext) {
  if (ext === "pdf") return "pdf";
  if (/^(?:mp4|m4v|webm|mov|ogv|mkv)$/.test(ext)) return "video";
  if (/^(?:mp3|wav|ogg|oga|m4a|flac|aac|opus|weba)$/.test(ext)) return "audio";
  if (/^(?:png|jpe?g|webp|gif|bmp|avif|ico|svg)$/.test(ext)) return "image";
  if (/^html?$/.test(ext)) return "html";
  if (/^(?:pptx?|key|odp)$/.test(ext)) return "slides";
  if (/^(?:docx?|rtf|odt)$/.test(ext)) return "doc";
  if (/^(?:xlsx?|ods|csv|tsv)$/.test(ext)) return "sheet";
  if (/^(?:zip|tar|gz|tgz|7z|rar|bz2|xz|msix|exe|msi|dmg|apk)$/.test(ext)) return "archive";
  return "file";
}
function isLocalLinkTarget(rawEsc) {
  let t = unescHtml(rawEsc).trim();
  if (t.startsWith("<") && t.endsWith(">")) t = t.slice(1, -1).trim();
  if (!t || /^(?:https?:|mailto:|javascript:|data:|blob:|tel:|ftp:|#)/i.test(t)) return false;
  if (/^file:\/\//i.test(t)) return true;
  if (/^[A-Za-z]:[\\/]/.test(t)) return true;
  const ext = localExtOf(t);
  if (!ext || !LOCAL_KNOWN_EXT.test(ext)) return false;
  if (/^(?:\/|\.\.?\/)/.test(t) || /[\\/]/.test(t)) return true;
  // Bare filename with an explicit file extension (skip domain-like names).
  return !/^[a-z0-9-]+\.(?:com|org|net|io|ai|sh|dev|app|co|gg|me|xyz|tv|uk|de|fr|jp)$/i.test(t);
}
function prettyFileHint(raw) {
  let { clean: s } = parseFileTarget(raw);
  if (/^file:\/\//i.test(s)) {
    s = s.replace(/^file:\/\/(?:localhost)?/i, "");
    try { s = decodeURIComponent(s); } catch {}
    if (/^\/[A-Za-z]:[\\/]/.test(s)) s = s.slice(1);
  }
  return s;
}
function renderLocalFileLink(labelEsc, targetEsc) {
  let raw = unescHtml(targetEsc).trim();
  if (raw.startsWith("<") && raw.endsWith(">")) raw = raw.slice(1, -1).trim();
  const parsed = parseFileTarget(raw);
  const ext = localExtOf(raw);
  const kind = localKindOf(ext);
  const hint = prettyFileHint(raw);
  const baseName = hint.split(/[\\/]/).filter(Boolean).pop() || hint;
  const shown = labelEsc && labelEsc.trim() ? fmtInline(labelEsc) : esc(parsed.line ? `${baseName}:${parsed.line}` : baseName);
  const badgeTxt = ext ? ext.toUpperCase().slice(0, 4) : "FILE";
  const lineAttr = parsed.line ? ` data-file-line="${parsed.line}"` : "";
  return `<button type="button" class="file-link fl-${kind}" data-file-path="${esc(parsed.clean)}"${lineAttr} data-file-label="${esc(unescHtml(labelEsc || "") || baseName)}" data-file-kind="${kind}" title="${esc(parsed.line ? `${hint}:${parsed.line}` : hint)}"><span class="fl-tag">${esc(badgeTxt)}</span><span class="fl-name">${shown}</span></button>`;
}
function extractInlineCode(s, codes) {
  if (!s.includes("`")) return s;
  let out = "", i = 0;
  while (i < s.length) {
    if (s[i] !== "`") { out += s[i++]; continue; }
    let run = 0;
    while (i + run < s.length && s[i + run] === "`") run++;
    let j = i + run, found = -1;
    while (j < s.length && s[j] !== "\n") {
      if (s[j] === "`") {
        let cr = 0;
        while (j + cr < s.length && s[j + cr] === "`") cr++;
        if (cr === run) { found = j; break; }
        j += cr;
      } else j++;
    }
    if (found >= 0) {
      let inner = s.slice(i + run, found);
      // CommonMark §6.1: strip one matching leading & trailing space if content is not all spaces.
      if (inner.length >= 2 && inner[0] === " " && inner[inner.length - 1] === " " && /[^ ]/.test(inner)) {
        inner = inner.slice(1, -1);
      }
      codes.push(inner);
      out += `\u0000${codes.length - 1}\u0000`;
      i = found + run;
    } else {
      out += s.slice(i, i + run);
      i += run;
    }
  }
  return out;
}
function inline(s) {
  s = esc(s);
  const codes = [];
  s = extractInlineCode(s, codes);
  const links = [];
  // Markdown images pointing at local files -> clickable file link (hydrated into rich preview card below).
  s = s.replace(/!\[([^\]\n]*)\]\((&lt;(?:(?!&gt;)[^\n])+&gt;|(?:[^\s()\n]|\([^\s()\n]*\))+)\)/g, (m, alt, target) => {
    if (!isLocalLinkTarget(target)) return m;
    links.push(renderLocalFileLink(alt, target));
    return `\u0001${links.length - 1}\u0001`;
  });
  // Web links: [label](https://...) including balanced parentheses in URLs.
  s = s.replace(/\[([^\]\n]+)\]\((https?:\/\/(?:[^\s()\n]|\([^\s()\n]*\))+)\)/g, (_, label, url) => {
    links.push(`<a href="${url}">${fmtInline(label)}</a>`);
    return `\u0001${links.length - 1}\u0001`;
  });
  // Local file links: [label](file:///...), [label](<file:///path with spaces>), [label](E:/...), [label](./out.pdf)
  s = s.replace(/\[([^\]\n]+)\]\((&lt;(?:(?!&gt;)[^\n])+&gt;|(?:[^\s()\n]|\([^\s()\n]*\))+)\)/g, (m, label, target) => {
    if (!isLocalLinkTarget(target)) return m;
    links.push(renderLocalFileLink(label, target));
    return `\u0001${links.length - 1}\u0001`;
  });
  // Bare file:/// URLs in prose.
  s = s.replace(/(^|[\s(])(file:\/\/\/(?:(?!&lt;|&gt;|&quot;|&#39;)[^\s)\n])+)/gi, (_, pre, rawUrl) => {
    const trimmed = rawUrl.replace(/[.,;:!?]+$/, "");
    const tail = rawUrl.slice(trimmed.length);
    if (!trimmed || trimmed.length <= 8) return `${pre}${rawUrl}`;
    links.push(renderLocalFileLink("", trimmed));
    return `${pre}\u0001${links.length - 1}\u0001${tail}`;
  });
  // Bare http(s) URLs in prose.
  s = s.replace(/(^|[\s(])(https?:\/\/[^\s<)]+[^\s<).,;:!?])/g, (_, pre, url) => {
    links.push(`<a href="${url}">${url}</a>`);
    return `${pre}\u0001${links.length - 1}\u0001`;
  });
  s = fmtInline(s);
  s = s.replace(/\u0001(\d+)\u0001/g, (_, i) => links[+i]);
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[+i]}</code>`);
}
// The ordinary renderer and the streaming tail use the same CommonMark §4.5 fence & GFM table helpers.
const TABLE_LINE = /^\s*\|.*\|\s*$/;
const TABLE_SEP_LINE = /^\s*\|[\s:|-]+\|\s*$/;
const LIST_LINE = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
const HR_LINE = /^ {0,3}(?:(-[ \t]*){3,}|(\*[ \t]*){3,}|(_[ \t]*){3,})$/;
const MD_FENCE_LANGS = new Set(["markdown", "md", "mdx", "rmd", "mkd"]);
// CommonMark §4.5: 0..3 leading spaces, 3+ backticks or 3+ tildes; backtick info strings cannot contain backticks.
function parseFenceOpen(line) {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*(.*)$/);
  if (!m) return null;
  const ch = m[1][0], len = m[1].length;
  const info = m[2].replace(/[ \t]+$/, "");
  if (ch === "`" && info.includes("`")) return null;
  const lang = (info.split(/\s+/)[0] || "").toLowerCase();
  return { ch, len, lang, info };
}
function isFenceCloseLine(line, ch, minLen) {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*$/);
  return !!(m && m[1][0] === ch && m[1].length >= minLen);
}
function isPartialFenceClose(line, ch) {
  const m = line.match(/^ {0,3}(`+|~+)[ \t]*$/);
  return !!(m && m[1][0] === ch);
}
function isNestedMdCodeOpen(line, outerCh, outerLen) {
  const f = parseFenceOpen(line);
  return !!(f && f.ch === outerCh && f.len === outerLen && f.lang.length > 0);
}
function countRemainingClosers(lines, fromIdx, ch, minLen) {
  let n = 0;
  for (let j = fromIdx; j < lines.length; j++) {
    const raw = typeof lines[j] === "string" ? lines[j] : lines[j].text;
    if (isFenceCloseLine(raw, ch, minLen)) n++;
  }
  return n;
}
// Splits a GFM table row into cells without splitting on `\|` or pipes inside inline code spans.
function splitTableCells(line) {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
  const cells = [];
  let cur = "", i = 0, codeRun = 0;
  while (i < s.length) {
    if (s[i] === "\\" && s[i + 1] === "|" && !codeRun) {
      cur += "|";
      i += 2;
      continue;
    }
    if (s[i] === "`") {
      let run = 0;
      while (i + run < s.length && s[i + run] === "`") run++;
      if (!codeRun) codeRun = run;
      else if (codeRun === run) codeRun = 0;
      cur += s.slice(i, i + run);
      i += run;
      continue;
    }
    if (s[i] === "|" && !codeRun) {
      cells.push(cur.trim());
      cur = "";
      i++;
      continue;
    }
    cur += s[i++];
  }
  cells.push(cur.trim());
  return cells;
}
function parseTableAligns(sepLine) {
  if (!TABLE_SEP_LINE.test(sepLine)) return null;
  const cells = splitTableCells(sepLine);
  if (!cells.length || !cells.every((c) => /^:?-{1,}:?$/.test(c))) return null;
  return cells.map((c) => {
    const l = c.startsWith(":"), r = c.endsWith(":");
    if (l && r) return "center";
    if (r) return "right";
    return null;
  });
}
function tableRowHtml(line, heading = false, aligns = null) {
  const tag = heading ? "th" : "td";
  const cells = splitTableCells(line);
  return `<tr>${cells.map((c, idx) => {
    const al = aligns && aligns[idx];
    const attr = al ? ` style="text-align:${al}"` : "";
    return `<${tag}${attr}>${inline(c)}</${tag}>`;
  }).join("")}</tr>`;
}
function listItemHtml(t) {
  const chk = t.match(/^\[([ xX])\]\s+(.*)$/);
  if (chk) return `<li class="task-li"><span class="task-box${chk[1] !== " " ? " checked" : ""}" aria-hidden="true"></span><span>${inline(chk[2])}</span></li>`;
  return `<li>${inline(t)}</li>`;
}
function md(text) {
  const lines = String(text).replace(/\r\n?/g, "\n").split("\n");
  const out = [];
  let i = 0;
  const para = [];
  const flush = () => { if (para.length) { out.push(`<p>${para.map(inline).join("<br>")}</p>`); para.length = 0; } };
  while (i < lines.length) {
    const l = lines[i];
    const fence = parseFenceOpen(l);
    if (fence) {
      flush();
      const ch = fence.ch, minLen = fence.len, lang = fence.lang;
      const isMd = MD_FENCE_LANGS.has(lang);
      const body = [];
      let innerDepth = 0;
      i++;
      while (i < lines.length) {
        const curLine = lines[i];
        if (isMd && isNestedMdCodeOpen(curLine, ch, minLen)) {
          if (countRemainingClosers(lines, i + 1, ch, minLen) >= innerDepth + 2) {
            innerDepth++;
          }
          body.push(lines[i++]);
          continue;
        }
        if (isFenceCloseLine(curLine, ch, minLen)) {
          if (innerDepth > 0) {
            innerDepth--;
            body.push(lines[i++]);
            continue;
          }
          break;
        }
        body.push(lines[i++]);
      }
      i++;
      out.push(`<pre${lang ? ` data-lang="${esc(lang)}"` : ""}><button class="copy">Copy</button><code>${window.highlight ? window.highlight(body.join("\n"), lang) : esc(body.join("\n"))}</code></pre>`);
      continue;
    }
    const aligns = TABLE_LINE.test(l) && i + 1 < lines.length ? parseTableAligns(lines[i + 1]) : null;
    if (aligns) {
      flush();
      i += 2;
      const rows = [];
      while (i < lines.length && TABLE_LINE.test(lines[i])) rows.push(tableRowHtml(lines[i++], false, aligns));
      out.push(`<table><thead>${tableRowHtml(l, true, aligns)}</thead><tbody>${rows.join("")}</tbody></table>`);
      continue;
    }
    const h = l.match(/^ {0,3}(#{1,6})[ \t]+(.+?)(?:[ \t]+#+[ \t]*)?$/);
    if (h) { flush(); const n = Math.min(h[1].length, 4); out.push(`<h${n}>${inline(h[2])}</h${n}>`); i++; continue; }
    if (HR_LINE.test(l)) { flush(); out.push("<hr>"); i++; continue; }
    const li = l.match(LIST_LINE);
    if (li) {
      flush();
      const ordered = /\d/.test(li[2]);
      const items = [];
      while (i < lines.length) {
        const m = lines[i].match(LIST_LINE);
        if (m) items.push([m[1].length, m[3]]);
        else if (lines[i].trim() && /^\s{2,}/.test(lines[i]) && items.length) items[items.length - 1][1] += " " + lines[i].trim();
        else break;
        i++;
      }
      const base = items[0][0];
      let html = "";
      let open = false;
      for (const [indent, t] of items) {
        if (indent > base && open) { html = html.replace(/<\/li>$/, "") + `<ul>${listItemHtml(t)}</ul></li>`; }
        else { html += listItemHtml(t); open = true; }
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
function splitBlocksFrom(text, startPos, final = false) {
  const slice = startPos ? text.slice(startPos) : text;
  const hasCr = slice.includes("\r");
  const norm = hasCr ? slice.replace(/\r\n?/g, "\n") : slice;
  const lineMeta = [];
  let scan = 0;
  const len = norm.length;
  while (scan <= len) {
    const nl = norm.indexOf("\n", scan);
    const hasNl = nl >= 0;
    const end = hasNl ? nl : len;
    lineMeta.push({ text: norm.slice(scan, end), start: scan, hasNl });
    scan = hasNl ? nl + 1 : len + 1;
  }
  const blocks = [], starts = [];
  let cur = [], curStart = 0, fenceCh = "", fenceLen = 0, fenceLang = "", innerDepth = 0;
  let sawNestedCandidate = false, pinStart = -1;
  const push = () => {
    if (cur.length) {
      blocks.push(cur.join("\n"));
      starts.push(curStart);
      cur = [];
    }
  };
  for (let idx = 0; idx < lineMeta.length; idx++) {
    const { text: l, start: pos, hasNl } = lineMeta[idx];
    if (fenceLen) {
      cur.push(l);
      const isMd = MD_FENCE_LANGS.has(fenceLang);
      if (isMd && isNestedMdCodeOpen(l, fenceCh, fenceLen)) {
        sawNestedCandidate = true;
        if (countRemainingClosers(lineMeta, idx + 1, fenceCh, fenceLen) >= innerDepth + 2) {
          innerDepth++;
        }
        continue;
      }
      if (hasNl && isFenceCloseLine(l, fenceCh, fenceLen)) {
        if (innerDepth > 0) {
          innerDepth--;
          continue;
        }
        // While streaming (!final), any markdown fence that contained an inner ```lang block
        // may receive more inner blocks and its true outer closer in later chunks, so keep
        // stablePos pinned at its start until final (TurnFinished).
        if (!final && sawNestedCandidate && pinStart < 0) {
          pinStart = curStart;
        }
        fenceCh = ""; fenceLen = 0; fenceLang = ""; innerDepth = 0;
        sawNestedCandidate = false;
        push();
      }
      continue;
    }
    const f = parseFenceOpen(l);
    if (f) {
      push();
      fenceCh = f.ch; fenceLen = f.len; fenceLang = f.lang; innerDepth = 0;
      sawNestedCandidate = false;
      curStart = pos;
      cur.push(l);
      continue;
    }
    if (!l.trim()) {
      push();
      continue;
    }
    if (!cur.length) curStart = pos;
    cur.push(l);
  }
  push();
  if (!final && pinStart >= 0) {
    let keep = 0;
    while (keep < starts.length && starts[keep] < pinStart) keep++;
    blocks.length = keep;
    starts.length = keep;
    blocks.push(norm.slice(pinStart));
    starts.push(pinStart);
  }
  // Always advance stablePos to the exact start of the trailing active block (blocks[last]).
  const nextStablePos = !hasCr && blocks.length ? startPos + starts[blocks.length - 1] : startPos;
  return { blocks, nextStablePos, openFence: fenceLen > 0 && pinStart < 0 };
}
// A single plain paragraph can grow without parsing again until a character that can
// change its markup arrives. Never append untrusted text as HTML.
const INLINE_MARK = /[\r\n`~*_\[\/\x00\x01]/;
function incrementalTail(st, block) {
  const root = st.tail.firstElementChild;
  if (!root || st.tail.childElementCount !== 1) return null;
  const end = st.stablePos + block.length;
  if (root.tagName === "P" && end === st.text.length && /^\p{L}/u.test(block) && !INLINE_MARK.test(block) &&
      root.childNodes.length === 1 && root.firstChild.nodeType === Node.TEXT_NODE) {
    return { text: root.firstChild, pos: end };
  }

  // Only the unfinished line can still change. Wait for the list's first line or both
  // lines of the table header before treating its container as stable.
  const table = root.tagName === "TABLE";
  if (!table && root.tagName !== "UL" && root.tagName !== "OL") return null;
  if (st.text.length > end + 1) return null;
  const pos = st.text.lastIndexOf("\n") + 1;
  if (pos <= st.stablePos || (table && pos <= st.stablePos + block.indexOf("\n") + 1)) return null;
  const host = table ? root.tBodies[0] : root;
  const aligns = table ? parseTableAligns(block.split("\n")[1] || "") : null;
  const indent = table ? null : block.match(/^\s*/)[0].length;
  const pending = pos < st.text.length ? host.lastElementChild : null;
  // Never remove a parent item because its last line is a child or a continuation.
  if (!table && pending && st.text.slice(pos).match(LIST_LINE)?.[1].length !== indent) return null;
  return { host, table, aligns, indent, pending, pos };
}

function extendTail(st) {
  const tail = st.incremental;
  const addition = st.text.slice(tail.pos);
  if (tail.text) {
    if (INLINE_MARK.test(addition) || !st.tail.contains(tail.text)) return false;
    tail.text.appendData(addition);
    tail.pos = st.text.length;
    return true;
  }
  if (addition.includes("\r")) return false;
  const lines = addition.split("\n");
  const partial = lines.pop();
  let html = "", preview = "";
  if (partial) lines.push(partial);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const item = !tail.table && line.match(LIST_LINE);
    if (tail.table && TABLE_LINE.test(line)) html += tableRowHtml(line, false, tail.aligns);
    else if (item && item[1].length === tail.indent) html += listItemHtml(item[3]);
    else if (partial && i === lines.length - 1 && (tail.table ? /^\s*\|/.test(line) : /^\d+[.)]?$|^[-+*]$/.test(line))) {
      // A partial row that doesn't parse yet is prose following the table/list.
      preview = md(line);
    } else return false; // Block boundary, nested list or continuation: let md decide.
  }
  tail.pending?.remove();
  if (html) tail.host.insertAdjacentHTML("beforeend", html);
  if (preview) st.tail.insertAdjacentHTML("beforeend", preview);
  tail.pending = !partial ? null : preview ? st.tail.lastElementChild : tail.host.lastElementChild;
  tail.pos = st.text.length - partial.length;
  return true;
}

function renderStream(st, final) {
  st.stablePos ??= 0;
  if (st.node) st.node.dataset.raw = st.text;
  if (!final && st.incremental && extendTail(st)) return;
  st.incremental = null;
  // Fast O(1) path while inside an unclosed fenced code block: only scan newly arrived characters
  // past `scanPos` for a closing fence line, appending directly into a single Text node.
  if (!final && st.openCode) {
    const oc = st.openCode;
    const text = st.text;
    let closed = false;
    let pos = oc.scanPos;
    while (pos < text.length) {
      const nl = text.indexOf("\n", pos);
      if (nl < 0) break;
      const line = text.slice(pos, nl);
      if (oc.isMd && isNestedMdCodeOpen(line, oc.fenceCh, oc.fenceLen)) {
        oc.hasNested = true;
      } else if (isFenceCloseLine(line, oc.fenceCh, oc.fenceLen)) {
        closed = true;
        break;
      }
      pos = nl + 1;
    }
    if (!closed) {
      const committed = pos > oc.committedPos ? text.slice(oc.committedPos, pos) : "";
      const rem = text.slice(pos);
      const showRem = isPartialFenceClose(rem, oc.fenceCh) ? "" : rem;
      if (committed) {
        if (oc.pendingTn.data) oc.pendingTn.data = "";
        oc.tn.appendData(committed);
        oc.committedPos = pos;
      }
      if (oc.pendingTn.data !== showRem) oc.pendingTn.data = showRem;
      oc.scanPos = pos;
      return;
    }
    st.openCode = null;
  }

  const { blocks, nextStablePos, openFence } = splitBlocksFrom(st.text, st.stablePos, final);
  if (!blocks.length) return;
  st.stablePos = nextStablePos;
  const stableCount = blocks.length - 1;
  if (stableCount > 0) {
    st.openCode = null;
    for (let i = 0; i < stableCount; i++) {
      const b = el("div", "md-blk");
      b.innerHTML = md(blocks[i]);
      if (st.tail) st.node.insertBefore(b, st.tail);
      else st.node.appendChild(b);
      // Upgrade finalized code blocks & file refs immediately so they never jump/collapse at turn end.
      if (!S.loading && window.enhanceElement) {
        window.enhanceElement(b);
        b.dataset.enhanced = "1";
      }
    }
    st.tailText = "";
  }
  if (!st.tail) {
    st.tail = el("div", "md-blk");
    st.node.appendChild(st.tail);
  }
  const last = blocks[blocks.length - 1];
  const firstNl = !final && openFence ? last.indexOf("\n") : -1;
  const fm = firstNl >= 0 ? parseFenceOpen(last.slice(0, firstNl)) : null;
  if (fm) {
    const lang = fm.lang;
    const headerEnd = st.stablePos + firstNl + 1;
    const body = st.text.slice(headerEnd);
    const lastNl = body.lastIndexOf("\n");
    const committedLen = lastNl >= 0 ? lastNl + 1 : 0;
    const committed = body.slice(0, committedLen);
    const rem = body.slice(committedLen);
    const showRem = isPartialFenceClose(rem, fm.ch) ? "" : rem;
    st.tail.textContent = "";
    const pre = el("pre");
    if (lang) pre.dataset.lang = lang;
    const copy = el("button", "copy", "Copy");
    const code = el("code");
    const tn = document.createTextNode(committed);
    const pendingTn = document.createTextNode(showRem);
    code.append(tn, pendingTn);
    pre.append(copy, code);
    st.tail.appendChild(pre);
    st.openCode = {
      lang,
      isMd: MD_FENCE_LANGS.has(lang),
      hasNested: false,
      fenceCh: fm.ch,
      fenceLen: fm.len,
      committedPos: headerEnd + committedLen,
      scanPos: headerEnd + committedLen,
      tn,
      pendingTn,
    };
    st.tailText = "";
    return;
  }
  st.openCode = null;
  if (st.tailText !== last || final) {
    st.tailText = last;
    st.tail.innerHTML = md(last);
  }
  if (!final) st.incremental = incrementalTail(st, last);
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
  if (!window.collaboration?.recover(kept) && kept.draft && !input.value) { input.value = kept.draft; grow(); }
  // The Crew and Channels pages are drawn by scripts that load after this one.
  const crew = () => { if (window.crewPage) window.crewPage.show(true); else setTimeout(crew, 200); };
  if (kept.crew) crew();
  const chans = () => { if (window.channelsPage) window.channelsPage.show(true); else setTimeout(chans, 200); };
  if (kept.channels) chans();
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
// Inspecting a team pauses automatic scrolling even if the entire chat still
// fits on screen. A layout or focus scroll must not re-arm it on the next frame.
let viewedTeam = null;
function viewTeamInChat(card) {
  viewedTeam = card;
  card.classList.add("is-viewing");
  S.stick = false;
  $("to-bottom").hidden = false;
}
function resumeFollowing() {
  viewedTeam?.classList.remove("is-viewing");
  viewedTeam = null;
  S.stick = true;
  $("to-bottom").hidden = true;
}
let followRaf = 0;
let autoScrollUntil = 0;
function followNow() {
  followRaf = 0;
  if (!S.stick || S.loading) return;
  const s = $("scroll");
  autoScrollUntil = performance.now() + 80;
  s.scrollTop = s.scrollHeight;
}
function follow() {
  if (!S.stick || S.loading || followRaf) return;
  followRaf = requestAnimationFrame(followNow);
}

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
  Channel: '<path d="M2.5 3.5h11a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H6.5L3 14v-2.5h-.5a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1z"/>',
};
const accessName = (a) => (typeof a === "string" ? a : Object.keys(a || {})[0] || "Read");
const WORKING = { Write: "Coding", Shell: "Running a command", Server: "Working on your server", Web: "Searching the web", Mcp: "Using a tool", Publish: "Publishing", Database: "Querying the database", Schedule: "Scheduling", Browser: "Working in the browser", Channel: "Sending a message", Read: "Reading" };

// ---------- The conversation ----------
function add(node) {
  $("feed").appendChild(node);
  $("welcome").hidden = true;
  if (window.onFeedChange) window.onFeedChange();
  follow();
  return node;
}
// Text that is being written is drawn about 60 times a second, on any screen. Drawing it in every
// frame the screen has costs four times as much at 240 Hz as at 60 Hz, and nobody reads faster for it.
const FRAME_MS = 16;
// Runs `draw` in the next frame, but not sooner than `gap` after `x` was last drawn. Asked again
// before then, it is still drawn once, with everything that has arrived by that time.
function paced(x, gap, draw) {
  if (x.pending || x.throttleTimer) return;
  const go = () => {
    x.throttleTimer = 0;
    x.pending = true;
    x.lastRenderAt = performance.now();
    requestAnimationFrame(() => { if (x.pending) { x.pending = false; draw(); } });
  };
  const wait = (x.lastRenderAt || 0) + gap - performance.now();
  if (wait > 0) x.throttleTimer = setTimeout(go, wait);
  else go();
}
// Text is laid out again whole each time something is added to it. A thought can be a hundred pages long,
// so it is kept in parts, each a block of its own that ends at the end of a line, and only the last one grows.
const THINK_PART = 3000;
function thinkPart(th) {
  th.tn = document.createTextNode("");
  th.part = el("span", "think-part");
  th.part.appendChild(th.tn);
  th.body.appendChild(th.part);
}
function flushThinking(th) {
  if (!th) return;
  if (th.throttleTimer) { clearTimeout(th.throttleTimer); th.throttleTimer = 0; }
  th.pending = false;
  S.unseenThink.delete(th);
  if (!th.buf) return;
  // Looking for a word (studio.js) puts marks in the place of the text it is in: what comes after goes behind them.
  if (!th.tn.isConnected) th.part.appendChild(th.tn = document.createTextNode(""));
  const end = th.tn.length > THINK_PART ? th.buf.lastIndexOf("\n") + 1 : 0;
  if (end) {
    th.tn.appendData(th.buf.slice(0, end));
    thinkPart(th);
  }
  th.tn.appendData(th.buf.slice(end));
  th.buf = "";
}
function endStream() {
  if (S.lastThink) flushThinking(S.lastThink);
  if (S.streaming) {
    const st = S.streaming;
    if (st.pendingCr) { st.text += "\n"; st.pendingCr = false; }
    if (st.throttleTimer) { clearTimeout(st.throttleTimer); st.throttleTimer = 0; }
    if (st.pending || S.unseen.has(st) || st.openCode || st.incremental || st.dirty) {
      st.pending = false;
      st.dirty = false;
      S.unseen.delete(st);
      renderStream(st, true);
    }
    st.node.classList.remove("streaming");
    S.streaming = null;
    if (!S.loading && window.enhanceElement) window.enhanceElement(st.node);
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
function userMessage(text, queued, isAnswer) {
  const m = el("div", "msg-user" + (queued ? " queued" : "") + (isAnswer ? " msg-answer" : ""), text);
  m.dataset.raw = text;
  if (queued) m.appendChild(el("span", "when", "sent while the AI is working; it takes this in at its next step"));
  if (window.showAttached) window.showAttached(m, text);
  const node = add(m);
  if (!S.loading) {
    if (window.enhanceElement) window.enhanceElement(node);
    if (window.foldUserMessage) requestAnimationFrame(() => window.foldUserMessage(node));
  }
  return node;
}
function note(text, cls = "note") { endStream(); return add(el("div", cls, text)); }

// Each line of a unified diff with what it is. A file's "--- name" and "+++ name" headings come only before
// its first "@@" hunk (GNU diffutils, "Detailed Description of Unified Format"); inside a hunk the first
// character alone decides, so a removed "-- note" (written "--- note"), a removed "---" fence or an added
// "++i;" is a change like any other. A hunk ends once the lines counted in its "@@" heading have come, or at
// the next "@@" or "diff" line. Kinds: file, hunk, add, del, ctx (an unchanged line of a hunk) and meta (the
// rest: "diff --git", "index", "\ No newline at end of file", ...). Every view of a change reads it here.
function readDiff(text) {
  const out = [];
  let left = null; // [old, new] lines still to come in this hunk; null outside a hunk
  for (const line of String(text || "").split("\n")) {
    let kind;
    if (line.startsWith("@@")) {
      const m = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(line);
      left = m ? [m[1] === undefined ? 1 : +m[1], m[2] === undefined ? 1 : +m[2]] : [Infinity, Infinity];
      kind = "hunk";
    } else if (line.startsWith("diff ")) {
      left = null;
      kind = "meta";
    } else if (left) {
      const c = line[0];
      if (c === "+") { left[1]--; kind = "add"; }
      else if (c === "-") { left[0]--; kind = "del"; }
      else if (c === "\\") kind = "meta";
      else { left[0]--; left[1]--; kind = "ctx"; }
    } else if (/^(---|\+\+\+)[ \t]/.test(line)) {
      kind = "file";
    } else {
      kind = line[0] === "+" ? "add" : line[0] === "-" ? "del" : "meta";
    }
    if (left && left[0] <= 0 && left[1] <= 0) left = null;
    out.push({ line, kind });
  }
  return out;
}
const DIFF_CLASS = { add: "diff-add", del: "diff-del", hunk: "diff-at" };
function colourDiff(pre, text) {
  pre.textContent = "";
  pre.classList.add("is-diff");
  const frag = document.createDocumentFragment();
  for (const { line, kind } of readDiff(text)) {
    if (kind === "file") continue;
    frag.appendChild(el("span", DIFF_CLASS[kind] || "diff-ctx", line));
  }
  pre.appendChild(frag);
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
function busyClockKeys() {
  const keys = [];
  if (S.liveSession) keys.push(S.liveSession);
  if (S.state && S.state.session) keys.push(S.state.session);
  if (S.opening && S.opening.id) keys.push(S.opening.id);
  return [...new Set(keys)];
}
function getRememberedStart() {
  for (const k of busyClockKeys()) {
    const v = S.startedBySession.get(k);
    if (typeof v === "number" && v > 0) return v;
  }
  return null;
}
function rememberStart(ts) {
  if (!(typeof ts === "number" && ts > 0)) return;
  for (const k of busyClockKeys()) S.startedBySession.set(k, ts);
}
function clearRememberedStart() {
  for (const k of busyClockKeys()) S.startedBySession.delete(k);
}
function setBusy(on, sinceMs) {
  S.busy = on;
  $("status").hidden = !on;
  drawPlaceholder();
  if (on) {
    const remembered = getRememberedStart();
    if (typeof sinceMs === "number" && sinceMs > 0) {
      S.started = Math.min(Date.now(), sinceMs);
    } else if (S.replaying && remembered) {
      S.started = remembered;
    } else {
      S.started = Date.now();
    }
    rememberStart(S.started);
    setStatus("Thinking");
    tick();
  }
  drawSend();
}
function drawPlaceholder() {
  if (window.collaboration?.hasQueued()) {
    $("input").placeholder = "Team message queued. You can draft another message here.";
    return;
  }
  $("input").placeholder = S.busy
    ? window.collaboration?.hasTeam() ? "Queue a follow-up for the team after this turn" : "Write to the AI while it works; it takes your message in at its next step"
    : "Describe a task and press Enter";
}
// One button: it sends, and while the AI works and nothing is written it stops the task instead.
function stopsNow() { return S.busy && !$("input").value.trim() && !S.attached.length; }
function drawSend() {
  const b = $("send"), stopping = stopsNow();
  b.classList.toggle("stopping", stopping);
  b.setAttribute("aria-label", stopping ? "Stop" : "Send");
  b.title = stopping ? "Stop the task (Esc, then Esc)" : S.busy && window.collaboration?.hasTeam()
    ? "Queue for the team (Enter)" : S.busy ? "Send to the AI while it works (Enter)" : "Send (Enter)";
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
// Fast, zero-hold conversation swap: incoming events are applied immediately off-screen while
// `S.loading` is true and revealed as soon as replay completes (no 150ms artificial blank delay).
const Load = { QUIET_MS: 24, FADE_MS: 0, LATEST_MS: 260, timer: 0, guard: 0, slow: 0, arrived: 0, t0: 0, held: null, sure: false, ending: 0 };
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
  resumeFollowing();
  s.scrollTop = s.scrollHeight;
  main.classList.remove("swapping", "holding", "slow");
  clearTimeout(Load.arrived);
  if (!stayed) {
    main.classList.add("arriving");
    Load.arrived = setTimeout(() => main.classList.remove("arriving"), 160);
  }
  // Pictures and long messages settle a moment later; the end stays in view.
  requestAnimationFrame(() => { if (S.stick && !S.loading) { autoScrollUntil = performance.now() + 80; s.scrollTop = s.scrollHeight; } });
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
    case "TurnStarted": window.collaboration?.dismissRecovery(); setBusy(true); break;
    case "Collaboration": window.collaboration.event(v); break;
    case "MessageQueued": {
      if (S.replaying) break;
      const lqIdx = S.localQueued.indexOf(v);
      if (lqIdx !== -1) {
        S.localQueued.splice(lqIdx, 1);
        break;
      }
      endStream();
      userMessage(v, true);
      S.own.push(v);
      break;
    }
    case "UserMessage": {
      if (!S.replaying) window.collaboration?.accepted(v);
      const ownIdx = !S.replaying ? S.own.indexOf(v) : -1;
      if (ownIdx !== -1) {
        S.own.splice(ownIdx, 1);
        const lqIdx = S.localQueued.indexOf(v);
        if (lqIdx !== -1) S.localQueued.splice(lqIdx, 1);
        const qEl = [...document.querySelectorAll(".msg-user.queued")].find(
          (m) => (m.dataset.raw ?? m.firstChild?.textContent) === v
        );
        if (qEl) {
          qEl.classList.remove("queued");
          qEl.querySelector(".when")?.remove();
        }
      } else {
        endStream();
        userMessage(v, false);
      }
      if (v && !String(v).trim().startsWith("/")) S.lastUserPrompt = String(v).trim();
      // The conversation is called after the first thing that was asked in it, until the user names it.
      if (!S.asked) { S.asked = v.split(/\r?\n/)[0].slice(0, 80); drawTop(); }
      break;
    }
    case "Text": {
      endThinking();
      if (!S.streaming) { S.streaming = { node: add(el("div", "msg-ai streaming")), text: "", tail: null, tailText: "", stablePos: 0, openCode: null, pendingCr: false, lastRenderAt: 0, throttleTimer: 0, dirty: false }; setStatus("Writing"); }
      const st = S.streaming;
      let chunk = String(v || "");
      if (st.pendingCr) { chunk = "\r" + chunk; st.pendingCr = false; }
      if (chunk.endsWith("\r")) { st.pendingCr = true; chunk = chunk.slice(0, -1); }
      if (chunk.includes("\r")) chunk = chunk.replace(/\r\n?/g, "\n");
      st.text += chunk;
      st.dirty = true;
      if (S.loading) { S.unseen.add(st); break; }
      // Slow the redraw only when a long, complex block still has to be set in type whole.
      paced(st, !st.openCode && !st.incremental && st.text.length - st.stablePos > 2500 ? 55 : FRAME_MS, () => {
        st.dirty = false;
        renderStream(st, false);
        follow();
      });
      break;
    }
    case "Reasoning": {
      // Some models think again in the middle of a sentence. The answer is not broken in two for that:
      // the thought joins the thinking shown before the answer, and the sentence carries on.
      if (S.streaming) {
        if (S.lastThink) {
          S.lastThink.buf = (S.lastThink.buf || "") + v;
          if (S.loading) { S.unseenThink.add(S.lastThink); break; }
          const th = S.lastThink;
          paced(th, FRAME_MS, () => flushThinking(th));
        }
        break;
      }
      if (!S.thinking) {
        endStream();
        const d = el("details", "think");
        const summary = el("summary", "", "Thinking…");
        const body = el("div");
        d.append(summary, body);
        add(d);
        S.thinking = { node: d, body, summary, t0: Date.now(), buf: "", pending: false };
        thinkPart(S.thinking);
        S.lastThink = S.thinking;
        setStatus("Thinking");
      }
      S.thinking.buf += v;
      if (S.loading) { S.unseenThink.add(S.thinking); break; }
      const th = S.thinking;
      paced(th, FRAME_MS, () => flushThinking(th));
      break;
    }
    case "ToolStarted": toolCard(v); break;
    case "ToolProgress": {
      const t = S.tools.get(v.id);
      if (t) { let p = t.card.querySelector(".tool-progress"); if (!p) { p = el("div", "tool-progress"); t.card.appendChild(p); } p.textContent = v.text; }
      break;
    }
    case "Verification": window.updateChecks?.(v); break;
    case "ToolFinished": toolDone(v); break;
    case "PermissionNeeded": endThinking(); S.permission = v; drawSheet(); break;
    case "GoalReview": S.permission = { id: v.id, summary: "The task counts as finished only when every point below is verified:", detail: v.criteria.map((c, i) => `${i + 1}. ${c}`).join("\n"), access: "Read", title: "Work until a judge confirms all of this?" }; drawSheet(); break;
    case "Question": endThinking(); S.question = v; note(`The AI asks: ${v.question}`); drawSheet(); break;
    case "Judge": { endStream(); const j = window.renderJudgeCard ? window.renderJudgeCard(v) : (() => { const d = el("div", "judge " + (v.approved ? "yes" : "no")); d.appendChild(el("b", "", v.approved ? `Judge approved (round ${v.round})` : v.from_report ? `Judge read the report: not finished yet (round ${v.round})` : `Judge: not finished yet (round ${v.round})`)); d.appendChild(document.createTextNode(v.text)); return d; })(); add(j); break; }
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
      window.collaboration?.turnFinished(v);
      if ($("attention").classList.contains("calm")) $("attention").hidden = true;
      clearRememberedStart();
      setBusy(false); endStream(); endThinking();
      S.question = null; S.permission = null; drawSheet();
      $("attention").hidden = true;
      for (const t of S.tools.values()) { t.card.classList.remove("running"); t.card.classList.add("failed"); t.meta.textContent = "stopped"; }
      S.tools.clear();
      if (v === "Cancelled") { S.own = []; S.localQueued = []; document.querySelectorAll(".msg-user.queued").forEach((m) => m.remove()); note("Stopped."); }
      // A conversation being read back has ended many tasks; the list is asked for once, when it is all here.
      if (!S.loading) post({ t: "sessions" });
      break;
    case "State":
      // The conversation that was asked for says it is the one on screen now.
      if (S.opening && S.opening.fresh && S.opening.id && v.session === S.opening.id) { S.opening.arrived = true; Load.sure = true; }
      S.state = v;
      if (v.repeat && v.repeat.prompt) S.lastRepeatPrompt = v.repeat.prompt;
      if (v.settings) S.settings = { ...S.settings, ...v.settings };
      if (v.cwd) S.cwd = v.cwd;
      window.collaboration?.sessionChanged();
      drawTop();
      if (typeof syncFloatingModelPickers === "function") syncFloatingModelPickers(!!v.settings);
      if (!$("settings").hidden) drawSettingsIfChanged();
      if (window.drawActivity) window.drawActivity();
      if (window.drawGoalPanel) window.drawGoalPanel();
      if (window.drawRepeatBar) window.drawRepeatBar();
      if (window.syncToolsIndicator) window.syncToolsIndicator();
      break;
    case "Repeat":
      if (!S.state) S.state = {};
      S.state.repeat = v || null;
      if (v && v.prompt) S.lastRepeatPrompt = v.prompt;
      if (window.drawRepeatBar) window.drawRepeatBar();
      break;
    case "Cleared":
      window.updateChecks?.([]);
      window.collaboration?.reset();
      // Either a new conversation, or a saved one that follows at once. Which of the two is known
      // a moment later, so the page is drawn then: an empty one is not flashed in between.
      // Its task list is its own: the one on screen goes, and comes back when its conversation does.
      if (window.clearStudioFind) window.clearStudioFind(true);
      beginLoad(null, true);
      $("feed").textContent = ""; S.group = null; S.own = []; S.localQueued = []; S.tools.clear(); S.unseen.clear(); S.unseenThink.clear(); endStream(); S.thinking = null; S.lastThink = null; S.asked = ""; S.lastUserPrompt = ""; if (S.state) { S.state.repeat = null; S.state.goal = null; } forgetPlan(); drawTop(); if (window.drawGoalPanel) window.drawGoalPanel(true); if (window.drawRepeatBar) window.drawRepeatBar();
      break;
    case "Replayed":
      S.replaying = false;
      // Everything the session had done is here now: nothing that follows is part of the past.
      if (S.loading) Load.sure = true;
      // Restore exact elapsed thinking time when re-attaching to a busy session so the clock never resets to 0s.
      if (S.busy) {
        if (typeof v.busy_since_ms === "number" && v.busy_since_ms > 0) {
          S.started = Math.min(Date.now(), v.busy_since_ms);
          rememberStart(S.started);
          tick();
        } else {
          const remembered = getRememberedStart();
          if (remembered) {
            S.started = remembered;
            rememberStart(S.started);
            tick();
          }
        }
      }
      // Restore any mid-turn user messages still queued in the daemon so switching tabs never hides them.
      if (Array.isArray(v.queued) && v.queued.length) {
        endStream();
        for (const q of v.queued) {
          userMessage(q, true);
          S.own.push(q);
        }
      }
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
    const titles = { Shell: "Run this command?", Mcp: "Use this tool from an MCP server?", Server: "Run this command on your server?", Publish: "Publish this folder to the web?", Database: "Run this on your database?", Schedule: "Let the AI set this up?", Browser: "Allow this in your browser?", Channel: "Send this outbound message?" };
    const h = el("h3");
    h.append(el("i", "dot"), document.createTextNode(p.title || titles[kind] || (kind === "Write" && p.access.Write && !p.access.Write.inside_project ? "Change a file outside this project?" : "Make this change?")));
    // What the guard says stands on a line of its own, which nothing else is ever written into.
    const mark = "  ·  Careful: ", summary = String(p.summary || ""), cut = summary.lastIndexOf(mark);
    const hasMark = cut >= 0;
    const guarded = hasMark || !!p.guarded;
    sheet.append(h, el("div", "what", hasMark ? summary.slice(0, cut) : summary));
    if (hasMark) { const c = el("div", "careful", `Careful: ${summary.slice(cut + mark.length)}`); c.setAttribute("role", "alert"); sheet.append(c, el("div", "why", "Asked by the Guard. Full access asks nothing · Settings › Guard")); }
    if (p.detail) { const pre = el("pre"); if (kind === "Write") colourDiff(pre, p.detail); else pre.textContent = p.detail; sheet.appendChild(pre); }
    // A step the guard holds is asked about every time, so there is no "don't ask again" for it.
    // For a command, the button says what it would cover, as the terminal does; a command nothing can be remembered for has no such button.
    const scope = S.scopes.get(p.id);
    const likeThis = S.scopes.has(p.id) ? (scope ? `don't ask again for "${scope}" commands` : null) : "don't ask again for commands like this";
    const always = p.title || guarded ? null : kind === "Write" && p.access.Write?.inside_project ? "don't ask again for edits in this project" : kind === "Shell" ? likeThis : kind === "Mcp" ? "don't ask again for this tool" : kind === "Server" ? "don't ask again for this server" : kind === "Channel" ? "don't ask again for this recipient" : kind === "Browser" && p.summary.startsWith("Let the AI work in your browser") ? "don't ask again for browser work in this session" : kind === "Browser" && p.summary.includes("run a script") ? "don't ask again for scripts in this session" : null;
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
  userMessage(text, false, true);
  S.question = null;
  drawSheet();
  $("input").focus();
}

// ---------- The bar at the top and the meter ----------
// Puts away the menus of the top bar and the composer (More, +, folder, model, mode) and says whether one was showing,
// so the Esc that closed it goes no further. With restoreFocus (Esc), focus that was inside the menu goes back to the
// button that opened it (WAI-ARIA APG Menu Button); a click outside or on an item leaves focus where the click put it.
function closeMenus(restoreFocus = false) {
  let closed = typeof closeFloatingModelPicker === "function" ? closeFloatingModelPicker(restoreFocus) : false, opener = null;
  document.querySelectorAll(".menu").forEach((m) => {
    if (m.hidden) return;
    if (m.getClientRects().length) closed = true;
    if (restoreFocus && m.contains(document.activeElement)) opener = m.parentElement && m.parentElement.querySelector(".select-btn");
    m.hidden = true;
  });
  document.querySelectorAll(".select-btn[aria-expanded]").forEach((b) => b.setAttribute("aria-expanded", "false"));
  if (opener && opener.offsetParent !== null) opener.focus({ preventScroll: true });
  return closed;
}
function modelCost(m) {
  if (!m) return "Unavailable";
  if (m.local) return "Local compute";
  if (m.subscription) return "Subscription quota";
  if (m.free) return "Free offer";
  const p = m.pricing;
  if (!p?.input_per_1m && !p?.output_per_1m) return "Price unavailable";
  return "$" + p.input_per_1m + " in / $" + p.output_per_1m + " out per 1M tokens";
}

function modelBrand(m) {
  const hay = `${(m && m.id) || ""} ${(m && m.name) || ""} ${(m && m.subscription) || ""} ${(m && m.provider) || ""}`.toLowerCase();
  if (hay.includes("claude") || hay.includes("anthropic")) return { glyph: "C", cls: "b-claude" };
  if (hay.includes("gpt") || hay.includes("openai") || hay.includes("codex") || /\bo[134]\b/.test(hay)) return { glyph: "O", cls: "b-openai" };
  if (hay.includes("gemini") || hay.includes("google") || hay.includes("antigravity")) return { glyph: "G", cls: "b-google" };
  if (hay.includes("deepseek")) return { glyph: "D", cls: "b-deepseek" };
  if (hay.includes("kimi") || hay.includes("moonshot")) return { glyph: "K", cls: "b-kimi" };
  if (hay.includes("qwen")) return { glyph: "Q", cls: "b-qwen" };
  if (hay.includes("llama") || hay.includes("meta")) return { glyph: "L", cls: "b-meta" };
  if (hay.includes("glm") || hay.includes("z.ai") || hay.includes("zai") || hay.includes("zhipu")) return { glyph: "Z", cls: "b-zai" };
  if (hay.includes("copilot") || hay.includes("github")) return { glyph: "GH", cls: "b-gh" };
  if (m && m.local) return { glyph: "L", cls: "b-local" };
  const ch = (((m && (m.name || m.id)) || "M").trim()[0] || "M").toUpperCase();
  return { glyph: ch, cls: "b-default" };
}
function modelSource(m) {
  if (m.subscription) return "sub";
  if (m.local) return "local";
  if (m.team_name || m.team_provider) return "team";
  if (m.provider) return "byok";
  return "cloud";
}
function loadPinnedModels() {
  try {
    const arr = JSON.parse(localStorage.getItem("lscode:pinned_models") || "[]");
    return new Set(Array.isArray(arr) ? arr.filter((x) => typeof x === "string") : []);
  } catch (_) { return new Set(); }
}
function savePinnedModels(set, skipMenu = null) {
  try { localStorage.setItem("lscode:pinned_models", JSON.stringify([...set])); } catch (_) {}
  // A pin can change in the collaborator, settings, or crew picker while the chat menu is closed.
  const menu = $("model-select").querySelector(".menu");
  delete menu.dataset.sig;
  menu.dataset.dirty = "1";
  if (typeof syncFloatingModelPickers === "function") syncFloatingModelPickers(false, skipMenu);
}
const EFFORT_HINTS = {
  default: "Balanced speed & depth",
  low: "Fastest responses",
  minimal: "Fastest responses",
  medium: "Thorough everyday coding",
  high: "Deep multi-step reasoning",
  max: "Maximum thinking depth",
  xhigh: "Extra-high thinking depth",
  ultra: "Ultra-deep reasoning",
  persistent: "Maximum sustained reasoning",
};
function drawModelButtonEffort(model, st) {
  const dot = $("model-brand-dot");
  if (dot) {
    if (model) {
      const b = modelBrand(model);
      dot.className = `model-brand-dot ${b.cls}`;
      dot.hidden = false;
    } else {
      dot.hidden = true;
    }
  }
  const pill = $("model-effort-pill");
  if (!pill) return;
  const levels = (model && model.effort_levels) || [];
  if (!levels.length) {
    pill.hidden = true;
    pill.textContent = "";
    pill.classList.remove("custom");
    return;
  }
  const active = levels.find((l) => l.id === (st && st.effort));
  pill.textContent = active ? active.name : "Default";
  pill.classList.toggle("custom", !!active);
  pill.hidden = false;
}
function renderEffortStrip(host, { levels = [], current = null, modelLabel = "", hintOverride = "", showDone = false, onPick, onDone }) {
  if (!host) return;
  host.hidden = levels.length === 0;
  if (!levels.length) {
    host.dataset.sig = "";
    host.textContent = "";
    return;
  }
  const curEffort = current || null;
  const effortSig = JSON.stringify([modelLabel, curEffort, hintOverride, !!showDone, levels.map((l) => [l.id, l.name])]);
  if (host.dataset.sig === effortSig) return;
  host.dataset.sig = effortSig;
  host.textContent = "";
  const head = el("div", "menu-effort-head");
  const left = el("span", "menu-effort-label");
  left.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.2 3.6 3.6 1.2-3.6 1.2L8 11.8 6.8 8.2 3.2 7l3.6-1.2z"/></svg><span>Thinking effort</span>';
  const hintKey = (curEffort || "default").toLowerCase();
  const hint = el("span", "menu-effort-for", hintOverride || EFFORT_HINTS[hintKey] || modelLabel);
  if (showDone) {
    const right = el("span", "menu-effort-right");
    const done = el("button", "menu-effort-done", "Done");
    done.type = "button";
    done.addEventListener("click", (e) => { e.stopPropagation(); if (onDone) onDone(); });
    right.append(hint, done);
    head.append(left, right);
  } else {
    head.append(left, hint);
  }
  const seg = el("div", "menu-effort-seg");
  seg.setAttribute("role", "radiogroup");
  seg.setAttribute("aria-label", "Thinking effort");
  for (const l of [{ id: null, name: "Default" }, ...levels]) {
    const active = curEffort === l.id;
    const b = el("button", "effort-opt" + (active ? " on" : ""), l.name);
    b.type = "button";
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(active));
    b.title = EFFORT_HINTS[(l.id || "default").toLowerCase()] || l.name;
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      if (onPick) onPick(l.id);
    });
    seg.appendChild(b);
  }
  host.append(head, seg);
}
function drawModelEffortStrip(menu, model, st) {
  if (!menu) return;
  const host = menu.querySelector(".menu-effort");
  const levels = (model && model.effort_levels) || [];
  renderEffortStrip(host, {
    levels,
    current: (st && st.effort) || null,
    modelLabel: (model && (model.name || model.id)) || "",
    onPick: (id) => {
      if (S.state) S.state.effort = id;
      drawModelButtonEffort(model, S.state || st);
      drawModelEffortStrip(menu, model, S.state || st);
      post({ t: "effort", id });
    },
  });
}
function drawTop() {
  const st = S.state;
  const t = $("title");
  // The conversation being opened is named at once, before the program has said anything about it.
  if (S.opening && S.opening.key && t.tagName === "BUTTON") t.textContent = S.opening.title || "New conversation";
  if (!st) return;
  if (t.tagName === "BUTTON" && !(S.opening && S.opening.key)) t.textContent = st.title || S.asked || "New conversation";
  const model = S.models.find((m) => m.id === st.model);
  $("model-name").textContent = model ? model.name || model.id : st.model || "Choose a model";
  drawModelButtonEffort(model, st);
  window.collaboration?.syncLead();
  drawWelcomeSetup();
  // The task list that stays in the panel is only the open conversation's own.
  if (S.planFor && st.session && S.planFor !== st.session) drawPlanOf(st.session);
  const modelMenu = $("model-select").querySelector(".menu");
  if (!modelMenu.hidden) {
    drawModelMenu(modelMenu, st);
    drawModelEffortStrip(modelMenu, model, st);
  } else {
    modelMenu.dataset.dirty = "1";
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
  const pinned = loadPinnedModels();
  const sig = JSON.stringify([!!(S.boot && S.boot.signedIn), S.boot && S.boot.team ? S.boot.team.id : "", st.model, [...pinned].sort(), all.map((m) => [m.id, m.name, m.provider, m.team_name, m.team_provider, m.local, m.local_runtime, m.local_size, m.subscription, m.free, m.free_until, m.context_length, m.capabilities?.vision, m.capabilities?.video, m.capabilities?.audio, m.capabilities?.reasoning, m.pricing?.input_per_1m, m.pricing?.output_per_1m])]);
  if (menu.dataset.sig === sig) return;
  menu.dataset.sig = sig;
  menu.textContent = "";

  const { counts } = buildModelPicker(menu, {
    current: st.model, chat: true,
    onPick: (m) => { post({ t: "model", id: m.id }); closeMenus(); },
  });

  const effortHost = el("div", "menu-effort");
  effortHost.hidden = true;
  effortHost.addEventListener("click", (e) => e.stopPropagation());
  menu.appendChild(effortHost);

  if (S.boot && !S.boot.signedIn) {
    const cloudBtn = el("button", "menu-cloud-cta");
    cloudBtn.type = "button";
    cloudBtn.append(el("span", "n", "Sign in to LessStrict"), el("span", "d", "Unlock hosted cloud models & free offers →"));
    cloudBtn.addEventListener("click", () => { closeMenus(); openSignIn(true); });
    menu.appendChild(cloudBtn);
  }

  const foot = el("div", "menu-more-row");
  const makeFootBtn = (label, count, svg, page, extraCls) => {
    const b = el("button", "menu-more-btn" + (extraCls ? ` ${extraCls}` : ""));
    b.type = "button";
    const ic = el("span", "menu-foot-ico");
    ic.innerHTML = svg;
    b.append(ic, el("span", "", label));
    if (count > 0) b.appendChild(el("span", "menu-foot-n", String(count)));
    b.addEventListener("click", () => { closeMenus(); $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage(page); });
    return b;
  };
  foot.append(
    makeFootBtn("Subscriptions", counts.sub, '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M9.2 1.8L3.6 9h4.2L6.8 14.2 12.4 7H8.2z"/></svg>', "subscriptions", ""),
    makeFootBtn("Local", counts.local, '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.2" y="3" width="11.6" height="7.6" rx="1.5"/><path d="M5.5 13h5M8 10.6V13"/></svg>', "local", ""),
    makeFootBtn("API keys", counts.byok, '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="5.6" cy="8" r="2.8"/><path d="M8.4 8h5.4M11.6 8v2.2M13.6 8v1.6"/></svg>', "providers", "menu-more")
  );
  menu.appendChild(foot);
}
// Shared model browser. The caller owns the selection, so adding a collaborator
// cannot change the chat model, effort, or connection settings.
function buildModelPicker(menu, { current = null, chat = false, onPick, decorate, initial = {}, defaultOption = null, emptyText = "" }) {
  const all = S.models;
  const pinned = loadPinnedModels();
  menu.replaceChildren();
  const counts = { cloud: 0, sub: 0, local: 0, team: 0, byok: 0 };
  for (const m of all) counts[modelSource(m)]++;
  let selected = current;
  let activeTab = initial.tab || "all";
  let typedQuery = initial.query || "";

  const headBox = el("div", "menu-find");
  headBox.addEventListener("click", (e) => e.stopPropagation());
  const searchWrap = el("div", "menu-search-wrap");
  const searchIco = el("span", "menu-search-ico");
  searchIco.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.6"/><path d="M10.6 10.6L14 14"/></svg>';
  const find = el("input", "field menu-search-input");
  find.type = "search";
  find.value = typedQuery;
  find.placeholder = all.length ? `Search ${all.length} models, providers, or capabilities…` : "No models connected yet";
  find.setAttribute("aria-label", "Find a model");
  find.autocomplete = "off";
  const countBadge = el("span", "menu-search-count", all.length ? String(all.length) : "");
  searchWrap.append(searchIco, find, countBadge);
  headBox.appendChild(searchWrap);

  const tabsRow = el("div", "menu-tabs");
  tabsRow.setAttribute("role", "tablist");
  tabsRow.setAttribute("aria-label", "Filter models by source");
  headBox.appendChild(tabsRow);
  menu.appendChild(headBox);

  const list = el("div", "menu-list");
  // The menu is a dialog (index.html); its rows hold a pick and a pin button, so they form a named group, not a
  // listbox (which may own only options, WAI-ARIA 1.2). The model in use is marked aria-current.
  list.setAttribute("role", "group");
  list.setAttribute("aria-label", "Models");
  const CAP_ICONS = {
    reasoning: { title: "Reasoning / thinking", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.1 3.3 3.3 1.1-3.3 1.1L8 11l-1.1-3.3L3.6 6.6l3.3-1.1z"/></svg>' },
    vision: { title: "Vision (sees images)", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1.8 8s2.3-4.2 6.2-4.2S14.2 8 14.2 8s-2.3 4.2-6.2 4.2S1.8 8 1.8 8z"/><circle cx="8" cy="8" r="1.8"/></svg>' },
    video: { title: "Video understanding", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2" y="4" width="8.5" height="8" rx="1.5"/><path d="M10.5 6.8l3.5-2v6.4l-3.5-2z"/></svg>' },
    audio: { title: "Audio understanding", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M5 5.5v5M11 5.5v5M2.4 7v2M13.6 7v2"/></svg>' },
  };
  const STAR_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.8 3.6 4 .6-2.9 2.8.7 4-3.6-1.9-3.6 1.9.7-4-2.9-2.8 4-.6z"/></svg>';
  const CHECK_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 8.4l3.1 3.1 6.5-6.8"/></svg>';

  const renderRow = (m) => {
    const isCurrent = m.id === selected;
    const isPinned = pinned.has(m.id);
    const brand = modelBrand(m);
    const row = el("div", "m-row" + (isCurrent ? " on" : "") + (isPinned ? " pinned" : ""));

    row.dataset.model = m.id;
    const pick = el("button", "m-pick");
    pick.type = "button";
    if (isCurrent) pick.setAttribute("aria-current", "true");
    const badge = el("span", `m-brand ${brand.cls}`, brand.glyph);
    badge.setAttribute("aria-hidden", "true");

    const main = el("span", "m-main");
    const top = el("span", "m-top");
    top.appendChild(el("span", "n", m.name || m.id));
    if (m.free) top.appendChild(el("span", "tag free", m.free_until ? `free ${m.free_until}` : "free"));
    else if (m.team_provider) top.appendChild(el("span", "tag team", "team key"));
    else if (m.team_name) top.appendChild(el("span", "tag team", "team"));
    else if (m.subscription) top.appendChild(el("span", "tag sub", "sub"));
    else if (m.local) top.appendChild(el("span", "tag local", m.local_runtime || "local"));

    const price = modelCost(m);
    const holds = m.context_length >= 1e6 ? `${+(m.context_length / 1e6).toFixed(1)}M ctx` : m.context_length ? `${Math.round(m.context_length / 1000)}k ctx` : "";
    const meta = el("span", "d", [holds, price].filter(Boolean).join(" · "));
    main.append(top, meta);

    const caps = el("span", "m-caps");
    if (m.capabilities) {
      for (const k of ["reasoning", "vision", "video", "audio"]) {
        if (m.capabilities[k]) {
          const ic = el("span", `m-cap c-${k}`);
          ic.title = CAP_ICONS[k].title;
          ic.innerHTML = CAP_ICONS[k].svg;
          caps.appendChild(ic);
        }
      }
    }

    pick.append(badge, main);
    if (caps.childNodes.length) pick.appendChild(caps);
    const ck = el("span", "m-check" + (isCurrent ? " on" : ""));
    ck.setAttribute("aria-hidden", "true");
    if (isCurrent) ck.innerHTML = CHECK_SVG;
    pick.appendChild(ck);
    pick.addEventListener("click", (e) => {
      e.stopPropagation();
      onPick(m);
    });

    const pin = el("button", "m-pin" + (isPinned ? " on" : ""));
    pin.type = "button";
    pin.title = isPinned ? "Unpin model" : "Pin to top";
    pin.setAttribute("aria-label", isPinned ? `Unpin ${m.name || m.id}` : `Pin ${m.name || m.id}`);
    pin.setAttribute("aria-pressed", String(isPinned));
    pin.innerHTML = STAR_SVG;
    pin.addEventListener("click", (e) => {
      e.stopPropagation();
      if (pinned.has(m.id)) pinned.delete(m.id);
      else pinned.add(m.id);
      savePinnedModels(pinned, menu);
      renderTabs();
      fill();
      if (e.detail === 0) {
        const moved = [...list.children].find((item) => item.dataset.model === m.id);
        (moved?.querySelector(".m-pin") || find).focus();
      }
      if (window.onCrewModelsRefreshed) window.onCrewModelsRefreshed();
    });

    row.append(pick, pin);
    if (decorate) decorate(row, m);
    return row;
  };

  const renderTabs = () => {
    tabsRow.textContent = "";
    const pinnedCount = all.filter((m) => pinned.has(m.id)).length;
    const sourcesPresent = Object.values(counts).filter((n) => n > 0).length;
    if (sourcesPresent < 2 && pinnedCount === 0) {
      tabsRow.hidden = true;
      activeTab = "all";
      return;
    }
    tabsRow.hidden = false;
    const defs = [{ id: "all", label: "All", n: all.length }];
    if (pinnedCount > 0) defs.push({ id: "pinned", label: "★ Pinned", n: pinnedCount });
    if (counts.cloud > 0) defs.push({ id: "cloud", label: "Cloud", n: counts.cloud });
    if (counts.sub > 0) defs.push({ id: "sub", label: "Subscriptions", n: counts.sub });
    if (counts.local > 0) defs.push({ id: "local", label: "Local", n: counts.local });
    if (counts.team > 0) defs.push({ id: "team", label: "Team", n: counts.team });
    if (counts.byok > 0) defs.push({ id: "byok", label: "API keys", n: counts.byok });
    if (!defs.some((d) => d.id === activeTab)) activeTab = "all";
    for (const d of defs) {
      const b = el("button", "menu-tab" + (activeTab === d.id ? " on" : ""));
      b.type = "button";
      b.setAttribute("role", "tab");
      b.setAttribute("aria-selected", String(activeTab === d.id));
      b.dataset.source = d.id;
      b.append(el("span", "", d.label), el("span", "menu-tab-n", String(d.n)));
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        activeTab = d.id;
        renderTabs();
        fill();
        list.scrollTop = 0;
        tabsRow.querySelector(".menu-tab.on")?.focus({ preventScroll: true });
      });
      tabsRow.appendChild(b);
    }
  };

  const fill = () => {
    list.textContent = "";
    const want = typedQuery.trim().toLowerCase();
    const fits = (m) => {
      if (activeTab === "pinned" && !pinned.has(m.id)) return false;
      if (activeTab !== "all" && activeTab !== "pinned" && modelSource(m) !== activeTab) return false;
      if (!want) return true;
      return `${m.name || ""} ${m.id} ${m.subscription ? `subscription ${m.subscription}` : m.local ? `local ${m.local_runtime || ""}` : m.team_provider ? `team ${m.team_name || ""} ${m.team_provider}` : m.provider || (m.team_name ? `team ${m.team_name} lessstrict` : "lessstrict cloud")} ${m.free ? "free" : ""} ${m.capabilities?.reasoning ? "reasoning thinking" : ""} ${m.capabilities?.vision ? "vision image pictures" : ""} ${m.capabilities?.video ? "video" : ""} ${m.capabilities?.audio ? "audio" : ""}`.toLowerCase().includes(want);
    };
    const matched = all.filter(fits);
    countBadge.textContent = matched.length ? `${matched.length}` : "0";
    const grouped = Object.values(counts).filter((n) => n > 0).length > 1 || counts.sub > 0 || counts.local > 0 || counts.byok > 0 || counts.team > 0;

    let hasDefaultShown = false;
    if (defaultOption && activeTab === "all") {
      const dLabel = defaultOption.label || "Default";
      const dDesc = typeof defaultOption.description === "function" ? defaultOption.description() : (defaultOption.description || "");
      if (!want || `${dLabel} default auto usual ${dDesc}`.toLowerCase().includes(want)) {
        hasDefaultShown = true;
        const isCurrent = selected == null || selected === "";
        const row = el("div", "m-row m-default-row" + (isCurrent ? " on" : ""));
        row.dataset.model = "";
        const pick = el("button", "m-pick");
        pick.type = "button";
        if (isCurrent) pick.setAttribute("aria-current", "true");
        const badge = el("span", "m-brand b-auto");
        badge.setAttribute("aria-hidden", "true");
        badge.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.2 3.6 3.6 1.2-3.6 1.2L8 11.8 6.8 8.2 3.2 7l3.6-1.2z"/></svg>';
        const main = el("span", "m-main");
        const top = el("span", "m-top");
        top.appendChild(el("span", "n", dLabel));
        main.appendChild(top);
        if (dDesc) main.appendChild(el("span", "d", dDesc));
        const ck = el("span", "m-check" + (isCurrent ? " on" : ""));
        ck.setAttribute("aria-hidden", "true");
        if (isCurrent) ck.innerHTML = CHECK_SVG;
        pick.append(badge, main, ck);
        pick.addEventListener("click", (e) => {
          e.stopPropagation();
          if (defaultOption.onPick) defaultOption.onPick();
        });
        row.appendChild(pick);
        list.appendChild(row);
      }
    }

    // Show pinned favorites right at the top when viewing "All" without an active search query.
    const showPinnedTop = activeTab === "all" && !want;
    const pinnedList = showPinnedTop ? matched.filter((m) => pinned.has(m.id)) : [];
    if (pinnedList.length) {
      const ph = el("div", "menu-group", "Pinned");
      ph.appendChild(el("span", "", "· quick access"));
      list.appendChild(ph);
      for (const m of pinnedList) list.appendChild(renderRow(m));
    }

    // Bucket remaining models by group name (preserving first-seen order) so models from the
    // same source never split into duplicate headings.
    const buckets = new Map();
    for (const m of matched) {
      if (showPinnedTop && pinned.has(m.id)) continue;
      const g = m.subscription ? m.subscription : m.local ? "Local" : m.team_provider ? `Team · ${m.team_provider}` : m.provider ? m.provider : m.team_name ? `Team · ${m.team_name}` : (grouped ? "LessStrict Cloud" : "");
      if (!buckets.has(g)) buckets.set(g, { first: m, items: [] });
      buckets.get(g).items.push(m);
    }
    for (const [g, bucket] of buckets) {
      const m = bucket.first;
      if (g) {
        const h = el("div", "menu-group", g);
        if (m.subscription) {
          h.appendChild(el("span", "", "· subscription"));
        } else if (m.local) {
          h.appendChild(el("span", "", "· on device"));
          if (chat) {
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
          }
        } else if (m.team_provider) {
          h.appendChild(el("span", "", `· ${m.team_name || "team"}`));
        } else if (m.provider) {
          h.appendChild(el("span", "", "· API key"));
        } else if (m.team_name) {
          h.appendChild(el("span", "", "· team plan"));
        }
        list.appendChild(h);
      }
      for (const item of bucket.items) list.appendChild(renderRow(item));
    }
    if (!list.childNodes.length || (!matched.length && !hasDefaultShown)) {
      list.appendChild(el("div", "menu-none", all.length ? "No models match your filter." : (emptyText || (chat ? "No models connected yet — connect a source below." : "Connect a model in Settings to add a helper."))));
    }
  };

  find.addEventListener("input", () => { typedQuery = find.value; fill(); list.scrollTop = 0; });
  find.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    const first = list.querySelector("button.m-pick:not(:disabled)");
    if (e.key === "Enter" && first) { e.preventDefault(); first.click(); }
    if (e.key === "ArrowDown" && first) { e.preventDefault(); first.focus(); }
  });
  list.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const items = [...list.querySelectorAll("button.m-pick:not(:disabled)")];
    const at = items.indexOf(document.activeElement);
    const next = items[at + (e.key === "ArrowDown" ? 1 : -1)];
    if (next) next.focus(); else if (e.key === "ArrowUp") find.focus();
  });

  menu.appendChild(list);
  renderTabs();
  fill();

  const setCurrent = (nextId, preserveScroll = true) => {
    selected = nextId || null;
    const top = list.scrollTop;
    fill();
    if (preserveScroll) list.scrollTop = top;
  };
  return { counts, find, activeTab: () => activeTab, setCurrent, query: () => typedQuery };
}

// ---------- Reusable floating Model (+ Effort) selector for Settings and modals ----------
const _floatingModelPickers = new Set();
let _openFloatingPicker = null;
const EFFORT_ORDER = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"];
function allModelEffortLevels() {
  const map = new Map();
  for (const m of S.models) {
    for (const l of m.effort_levels || []) {
      if (l && l.id && !map.has(l.id)) map.set(l.id, l);
    }
  }
  return [...map.values()].sort((a, b) => {
    const ai = EFFORT_ORDER.indexOf(String(a.id).toLowerCase());
    const bi = EFFORT_ORDER.indexOf(String(b.id).toLowerCase());
    return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi);
  });
}
function hasOpenModelPicker() { return !!_openFloatingPicker; }
function closeFloatingModelPicker(restoreFocus = false) {
  const cur = _openFloatingPicker;
  if (!cur) return false;
  _openFloatingPicker = null;
  cur.cleanup();
  cur.menu.remove();
  cur.btn.classList.remove("open");
  cur.btn.setAttribute("aria-expanded", "false");
  if (restoreFocus && cur.btn.isConnected && cur.btn.offsetParent !== null) {
    cur.btn.focus({ preventScroll: true });
  }
  return true;
}
function syncFloatingModelPickers(pullExternal = false, skipMenu = null) {
  for (const w of [..._floatingModelPickers]) {
    if (!w.isConnected) { _floatingModelPickers.delete(w); continue; }
    w._sync(pullExternal);
  }
  if (_openFloatingPicker) {
    if (_openFloatingPicker.menu === skipMenu) {
      if (_openFloatingPicker.markSynced) _openFloatingPicker.markSynced();
    } else if (_openFloatingPicker.refresh) {
      _openFloatingPicker.refresh();
    }
  }
}
window.hasOpenModelPicker = hasOpenModelPicker;
window.closeFloatingModelPicker = closeFloatingModelPicker;
window.syncSettingsModelPickers = syncFloatingModelPickers;

function createModelPicker({
  label = "Model",
  value = "",
  effort = "",
  allowEffort = false,
  allowDefault = true,
  defaultLabel = "Default",
  defaultDesc = "",
  readExternal = null,
  onChange = null,
} = {}) {
  let curValue = value || "";
  let curEffort = effort || "";
  const wrap = el("div", "model-field-wrap");
  const btn = el("button", "model-field-btn");
  btn.type = "button";
  btn.setAttribute("aria-haspopup", "dialog");
  btn.setAttribute("aria-expanded", "false");
  wrap.appendChild(btn);

  const AUTO_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.2 3.6 3.6 1.2-3.6 1.2L8 11.8 6.8 8.2 3.2 7l3.6-1.2z"/></svg>';
  const STAR_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.8 3.6 4 .6-2.9 2.8.7 4-3.6-1.9-3.6 1.9.7-4-2.9-2.8 4-.6z"/></svg>';
  const CHEV_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 6.2L8 10l3.8-3.8"/></svg>';

  const findModel = (id) => (id ? S.models.find((m) => m.id === id) || null : null);
  const descText = () => (typeof defaultDesc === "function" ? defaultDesc() : (defaultDesc || ""));
  const levelsFor = (id) => {
    if (!allowEffort) return [];
    if (!id) return allModelEffortLevels();
    const m = findModel(id);
    return (m && Array.isArray(m.effort_levels)) ? m.effort_levels : [];
  };

  const renderTrigger = () => {
    const m = findModel(curValue);
    const isDefault = !curValue;
    const isMissing = !isDefault && !m;
    const pinned = loadPinnedModels();
    const isPinned = !!m && pinned.has(m.id);
    const levels = levelsFor(curValue);
    const activeEffort = levels.find((l) => l.id === curEffort) || null;
    const displayName = isDefault ? defaultLabel : (m ? (m.name || m.id) : curValue);

    btn.textContent = "";
    if (isDefault) {
      const ico = el("span", "mf-auto-ico");
      ico.setAttribute("aria-hidden", "true");
      ico.innerHTML = AUTO_SVG;
      btn.appendChild(ico);
    } else {
      const b = modelBrand(m || { id: curValue });
      const dot = el("span", `model-brand-dot ${isMissing ? "b-missing" : b.cls}`);
      dot.setAttribute("aria-hidden", "true");
      btn.appendChild(dot);
    }

    const nameEl = el("span", "mf-name" + (isDefault ? " is-default" : ""), displayName);
    btn.appendChild(nameEl);

    const right = el("span", "mf-right");
    if (isPinned) {
      const st = el("span", "mf-star");
      st.setAttribute("aria-hidden", "true");
      st.title = "Pinned model";
      st.innerHTML = STAR_SVG;
      right.appendChild(st);
    }
    if (isMissing) {
      right.appendChild(el("span", "tag mf-missing", "unavailable"));
    } else if (m) {
      if (m.free) right.appendChild(el("span", "tag free", "free"));
      else if (m.team_provider) right.appendChild(el("span", "tag team", "team key"));
      else if (m.team_name) right.appendChild(el("span", "tag team", "team"));
      else if (m.subscription) right.appendChild(el("span", "tag sub", "sub"));
      else if (m.local) right.appendChild(el("span", "tag local", m.local_runtime || "local"));
    }
    if (allowEffort && (levels.length > 0 || (isMissing && curEffort))) {
      if (activeEffort) {
        right.appendChild(el("span", "model-effort-pill custom", activeEffort.name));
      } else if (isMissing && curEffort) {
        right.appendChild(el("span", "model-effort-pill custom", curEffort));
      } else if (!isDefault) {
        right.appendChild(el("span", "model-effort-pill", "Default"));
      }
    }
    const chev = el("span", "mf-chev");
    chev.setAttribute("aria-hidden", "true");
    chev.innerHTML = CHEV_SVG;
    right.appendChild(chev);
    btn.appendChild(right);

    const dText = isDefault ? descText() : "";
    const parts = [`${label}: ${displayName}`];
    if (dText) parts.push(`(${dText})`);
    if (isMissing) parts.push("unavailable");
    if (allowEffort && activeEffort) parts.push(`${activeEffort.name} thinking effort`);
    btn.setAttribute("aria-label", parts.join(" "));
    btn.title = isDefault
      ? (dText ? `${defaultLabel} — ${dText}` : defaultLabel)
      : (isMissing ? `${curValue} is not currently available — choose another model or ${defaultLabel}` : `${displayName}${activeEffort ? ` · ${activeEffort.name} effort` : ""}`);
  };

  const open = () => {
    if (_openFloatingPicker && _openFloatingPicker.btn === btn) {
      closeFloatingModelPicker(false);
      return;
    }
    closeFloatingModelPicker(false);
    const host = btn.closest("#modal, #settings") || document.body;
    const menu = el("div", "menu model-effort-menu floating-model-menu");
    menu.setAttribute("role", "dialog");
    menu.setAttribute("aria-label", `Choose ${label.toLowerCase()}`);
    menu.addEventListener("click", (e) => e.stopPropagation());
    host.appendChild(menu);
    btn.classList.add("open");
    btn.setAttribute("aria-expanded", "true");

    let pickerApi = null;
    const effortHost = allowEffort ? el("div", "menu-effort") : null;
    if (effortHost) {
      effortHost.hidden = true;
      effortHost.addEventListener("click", (e) => e.stopPropagation());
    }

    const position = () => {
      if (!btn.isConnected || btn.offsetParent === null) { closeFloatingModelPicker(false); return; }
      const r = btn.getBoundingClientRect();
      const vw = window.innerWidth, vh = window.innerHeight, pad = 12;
      const width = Math.min(Math.max(r.width, 432), vw - pad * 2);
      menu.style.minWidth = "0";
      menu.style.maxWidth = `${vw - pad * 2}px`;
      menu.style.width = `${width}px`;
      let left = r.width >= width ? r.left : r.right - width;
      left = Math.max(pad, Math.min(left, vw - width - pad));
      menu.style.left = `${left}px`;
      const spaceBelow = vh - r.bottom - pad - 6;
      const spaceAbove = r.top - pad - 6;
      const openAbove = spaceBelow < 320 && spaceAbove > spaceBelow;
      const maxH = Math.max(200, Math.min(540, openAbove ? spaceAbove : spaceBelow));
      menu.style.maxHeight = `${maxH}px`;
      if (openAbove) {
        menu.style.top = "auto";
        menu.style.bottom = `${Math.max(pad, vh - r.top + 6)}px`;
      } else {
        menu.style.bottom = "auto";
        menu.style.top = `${Math.max(pad, r.bottom + 6)}px`;
      }
    };

    const emitChange = () => {
      if (onChange) onChange(curValue || null, allowEffort ? (curEffort || null) : null);
    };

    const updateEffort = () => {
      if (!effortHost) return;
      const isDefault = !curValue;
      const m = findModel(curValue);
      const levels = levelsFor(curValue);
      const hintKey = (curEffort || "default").toLowerCase();
      const baseHint = EFFORT_HINTS[hintKey] || (m ? (m.name || m.id) : "");
      const hintOverride = isDefault
        ? (curEffort ? `${baseHint} · when supported` : "Applies when the model supports it")
        : baseHint;
      renderEffortStrip(effortHost, {
        levels,
        current: curEffort || null,
        modelLabel: m ? (m.name || m.id) : "",
        hintOverride,
        showDone: true,
        onPick: (id) => {
          curEffort = id || "";
          renderTrigger();
          updateEffort();
          emitChange();
        },
        onDone: () => closeFloatingModelPicker(true),
      });
    };

    const handlePickModel = (nextId) => {
      const normalized = nextId || "";
      const same = normalized === curValue;
      const levels = levelsFor(normalized);
      if (same) {
        closeFloatingModelPicker(true);
        return;
      }
      const hadFocusInList = !!(document.activeElement && menu.querySelector(".menu-list")?.contains(document.activeElement));
      curValue = normalized;
      if (allowEffort && curEffort && !levels.some((l) => l.id === curEffort)) {
        curEffort = "";
      }
      lastModelsSig = modelsSig();
      renderTrigger();
      if (pickerApi) pickerApi.setCurrent(curValue || null, true);
      updateEffort();
      emitChange();
      if (!allowEffort || levels.length === 0) {
        closeFloatingModelPicker(true);
      } else {
        position();
        if (hadFocusInList) {
          const pickedBtn = menu.querySelector(`.m-row[data-model="${CSS.escape(curValue)}"] button.m-pick`);
          if (pickedBtn) pickedBtn.focus({ preventScroll: true });
        }
      }
    };

    let lastModelsSig = "";
    const modelsSig = () => JSON.stringify([curValue, [...loadPinnedModels()].sort(), S.models.map((m) => [m.id, m.name, m.subscription, m.provider, m.local, m.team_name, (m.effort_levels || []).map((l) => l.id)])]);

    const mountPicker = (initial = {}) => {
      lastModelsSig = modelsSig();
      pickerApi = buildModelPicker(menu, {
        current: curValue || null,
        chat: false,
        initial,
        emptyText: allowDefault ? "No models connected yet — using Default." : "No models connected yet.",
        defaultOption: allowDefault ? {
          label: defaultLabel,
          description: descText,
          onPick: () => handlePickModel(""),
        } : null,
        onPick: (m) => handlePickModel(m.id),
      });
      if (effortHost) {
        effortHost.dataset.sig = "";
        menu.appendChild(effortHost);
        updateEffort();
      }
      position();
    };

    mountPicker();

    const onDocDown = (e) => {
      if (menu.contains(e.target) || btn.contains(e.target)) return;
      const isBackdrop = e.target === $("settings") || e.target === $("modal");
      closeFloatingModelPicker(false);
      if (isBackdrop) e.stopPropagation();
    };
    const onResize = () => position();
    const onScroll = (e) => {
      // Only close on scrolls outside the picker popover (e.g. scrolling the Settings drawer).
      if (e.target && (menu.contains(e.target) || e.target === menu)) return;
      closeFloatingModelPicker(false);
    };
    document.addEventListener("mousedown", onDocDown, true);
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, true);

    _openFloatingPicker = {
      btn,
      menu,
      cleanup: () => {
        document.removeEventListener("mousedown", onDocDown, true);
        window.removeEventListener("resize", onResize);
        window.removeEventListener("scroll", onScroll, true);
      },
      markSynced: () => { lastModelsSig = modelsSig(); },
      refresh: () => {
        const sig = modelsSig();
        if (sig === lastModelsSig) { updateEffort(); return; }
        if (menu.contains(document.activeElement) && document.activeElement.classList.contains("menu-search-input")) return;
        mountPicker({ tab: pickerApi ? pickerApi.activeTab() : "all", query: pickerApi ? pickerApi.query() : "" });
      },
    };
    if (pickerApi && pickerApi.find) pickerApi.find.focus({ preventScroll: true });
  };

  btn.addEventListener("click", (e) => {
    e.stopPropagation();
    open();
  });

  Object.defineProperty(wrap, "value", {
    get: () => curValue,
    set: (v) => { curValue = v || ""; renderTrigger(); },
  });
  Object.defineProperty(wrap, "effort", {
    get: () => curEffort,
    set: (v) => { curEffort = v || ""; renderTrigger(); },
  });
  wrap._sync = (pullExternal = false) => {
    const isOpen = _openFloatingPicker && _openFloatingPicker.btn === btn;
    if (pullExternal && !isOpen && typeof readExternal === "function") {
      const ext = readExternal();
      if (ext) {
        curValue = ext.value || "";
        curEffort = ext.effort || "";
      }
    }
    renderTrigger();
  };
  wrap._button = btn;
  _floatingModelPickers.add(wrap);
  renderTrigger();
  return wrap;
}

function drawUsage() {
  const t = S.totals;
  const u = $("usage");
  u.title = t?.cli_context_estimate
    ? "Estimated local chat size compared with model capacity. The connected CLI manages its own context. Click for usage details."
    : "Click for token breakdown and one-click Compact";
  if (!t) {
    u.textContent = "";
    u.style.setProperty("--pct", 0);
    u.classList.remove("high");
    return;
  }
  const parts = [];
  const pct = t.context_window ? Math.min(100, Math.round((t.context_tokens * 100) / t.context_window)) : 0;
  if (t.cli_context_estimate) parts.push(`Local chat est. ${t.context_tokens.toLocaleString()} tokens`);
  else if (t.context_window) parts.push(`${pct}% of context`);
  const usd = Number(t.value_usd) || 0;
  parts.push(`$${usd.toFixed(usd < 1 ? 3 : 2)}`);
  u.textContent = parts.join(" · ");
  u.style.setProperty("--pct", pct);
  u.classList.toggle("high", !t.cli_context_estimate && pct >= 70);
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
// A field in Settings is named by the title shown with it and described by the words under it
// (WCAG 2.1 SC 4.1.2 and 1.3.1, techniques ARIA16 and ARIA1): a placeholder such as "no limit" or
// "100" is not a name, and a <select> has none at all. A field that already has a name keeps it.
let settingsFieldIds = 0;
function nameRowFields(title, about, ...controls) {
  for (const c of controls) {
    if (!c || !c.matches) continue;
    for (const f of c.matches("input, select, textarea") ? [c] : c.querySelectorAll("input, select, textarea")) {
      if (f.type === "hidden" || f.hasAttribute("aria-label") || f.hasAttribute("aria-labelledby") || (f.labels && f.labels.length)) continue;
      if (!title.id) title.id = `set-field-${++settingsFieldIds}`;
      f.setAttribute("aria-labelledby", title.id);
      if (about && about.textContent.trim() && !f.hasAttribute("aria-describedby")) {
        if (!about.id) about.id = `${title.id}-about`;
        f.setAttribute("aria-describedby", about.id);
      }
    }
  }
}
function settingsSig() {
  const s = S.settings || {};
  const b = S.boot || {};
  const src = S.installSource || {};
  const svc = S.serviceStatus || null;
  return JSON.stringify([
    !!b.signedIn, b.version || "", b.email || "", b.plan || "", !!b.store,
    S.state ? S.state.budget_usd ?? "" : "",
    !!s.browser_own, !!s.browser_windows, !!s.browser_pointer_off, !!s.sounds_off,
    !!s.short_replies, !!s.auto_route, !!s.compact_off, !!s.verify_on_finish_off, s.temperature ?? "",
    !!s.guard_off, !!s.browser_sensitive_off, !!s.secrets_hidden, !!s.auto_update_off,
    S.browserInfo ? (S.browserInfo.extensions || []).join("|") : "",
    S.latestVersion || "", src.label || "", src.staged_version || "", !!src.replaced_on_disk,
    svc ? `${svc.running}:${svc.daemon_version}:${svc.stale}:${(svc.blockers || []).length}` : "",
  ]);
}
function drawSettingsIfChanged() {
  const modal = $("settings");
  if (modal.hidden) return;
  if (hasOpenModelPicker()) return;
  const active = document.activeElement;
  // Never wipe Settings DOM while the user is typing inside an input/textarea in Settings.
  if (active && modal.contains(active) && /^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName)) return;
  const sig = settingsSig();
  if (modal.dataset.sig === sig) return;
  drawSettings();
}
function drawSettings() { keepFocus($("settings"), drawSettingsNow); }
function drawSettingsNow() {
  const s = S.settings, body = $("settings-body");
  $("settings").dataset.sig = settingsSig();
  const keep = body.scrollTop;
  body.textContent = "";
  const group = (title) => { const g = el("section", "group"); g.appendChild(el("h3", "", title)); body.appendChild(g); return g; };
  const row = (g, name, about, control) => { const r = el("div", "row"); const d = el("div"); const n = el("div", "n", name), a = el("div", "d", about); d.append(n, a); if (control.getAttribute("role") === "switch") control.setAttribute("aria-label", name); nameRowFields(n, a, control); r.append(d, control); g.appendChild(r); return r; };
  const sw = (on, change) => {
    let cur = !!on;
    const b = el("button", "switch");
    b.setAttribute("role", "switch");
    b.setAttribute("aria-checked", String(cur));
    b.addEventListener("click", () => {
      cur = !cur;
      b.setAttribute("aria-checked", String(cur));
      change(cur);
    });
    return b;
  };
  const set = (patch, redraw) => {
    S.settings = { ...S.settings, ...patch };
    $("settings").dataset.sig = settingsSig();
    post({ t: "set", patch });
    if (redraw) drawSettings();
  };

  const g0 = group("Browser");
  const choice = el("div", "choice");
  for (const [own, name, about] of [[false, "Your own Chrome", "With the sites you are signed in to. Chrome asks you to click Allow each time LS Code connects."], [true, "A browser window of LS Code's own", "Nothing to set up. It keeps its own logins: sign in to a site there once."]]) {
    const b = el("button");
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(!!s.browser_own === own));
    b.append(el("span", "n", name), el("span", "d", about));
    b.addEventListener("click", () => set({ browser_own: own }, true));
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
  row(g0, "Separate windows", "Each AI works in a browser window of its own, to watch several side by side.", sw(!!s.browser_windows, (on) => set({ browser_windows: on }, true)));
  g0.appendChild(el("div", "d muted", `The AI works in ${s.browser_windows ? "a window" : "background tabs"} it opens itself. It never takes over your mouse or keyboard, and touches a tab of yours only when you said so.`));

  const g1 = group("Sounds");
  row(g1, "Play sounds", "When the AI asks you something, needs a yes, or finishes. A question left unanswered is repeated a few times.", sw(!s.sounds_off, (on) => set({ sounds_off: !on })));
  const chips = el("div", "chips");
  for (const [cue, label] of [["question", "Question"], ["attention", "Needs you"], ["done", "Finished"], ["failed", "Stopped"]]) { const b = el("button", "btn small", `▶ ${label}`); b.addEventListener("click", () => post({ t: "sound", cue })); chips.appendChild(b); }
  g1.appendChild(chips);

  const g2 = group("Work");
  row(g2, "Short replies", "When work is done, keep replies as short and easy to scan as possible instead of long recaps. Off by default; stays on or off until you change it.", sw(!!s.short_replies, (on) => { set({ short_replies: on }); if (window.syncToolsIndicator) window.syncToolsIndicator(); }));
  row(g2, "Auto routing", "A faster, cheaper model takes the tasks it judges simple.", sw(s.auto_route, (on) => set({ auto_route: on })));
  row(g2, "Make room by itself", "Clears old output, pre-warms summaries in the background, and compacts before the conversation stops fitting.", sw(!s.compact_off, (on) => set({ compact_off: !on })));
  row(g2, "Verify edits automatically", "Runs live LSP diagnostics and project build/test checks before accepting code edits as finished.", sw(!s.verify_on_finish_off, (on) => set({ verify_on_finish_off: !on })));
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
  row(g2, "Hold sensitive browser steps", "Off: the AI signs in, solves CAPTCHAs and checks out by itself. On: it asks you first before typing a password, a one-time code or card details, pressing a button that pays, orders or closes an account, or giving a website a file from outside the project or with secrets in it. Full access asks nothing.", sw(!s.browser_sensitive_off, (on) => set({ browser_sensitive_off: !on })));
  row(g2, "Secret firewall", "Hides keys and passwords found in files and output from the AI.", sw(!!s.secrets_hidden, (on) => set({ secrets_hidden: on })));

  const g5 = group("About");
  const src = S.installSource || {
    store: !!S.boot.store,
    label: S.boot.store ? "Microsoft Store" : "Direct install",
    can_self_update: !S.boot.store,
    update_url: S.boot.store ? "https://apps.microsoft.com/detail/9N17VM1CXMHM" : "https://github.com/ahk780/LSCode/releases/latest",
    releases_url: "https://github.com/ahk780/LSCode/releases/latest",
  };
  if (S.boot.signedIn) {
    row(g5, `LS Code ${S.boot.version}`, `${S.boot.email}${S.boot.plan ? ` · ${S.boot.plan} plan` : ""} · ${src.label}`, (() => { const b = el("button", "btn small", "Sign out"); b.addEventListener("click", () => { if (S.busy) return toast("Stop the running task first."); post({ t: "signout" }); }); return b; })());
  } else {
    row(g5, `LS Code ${S.boot.version}`, `Local mode (${src.label}) — no LessStrict account required. Sign in anytime for cloud models, free offers, Remote Control, and site deploys.`, (() => { const b = el("button", "btn small primary", "Sign in"); b.addEventListener("click", () => { $("settings").hidden = true; openSignIn(true); }); return b; })());
  }
  const hasNewer = !!(S.latestVersion && window.isNewerVersion && window.isNewerVersion(S.latestVersion, S.boot.version));
  const stagedVer = src.staged_version || (src.replaced_on_disk ? (S.latestVersion || "new build") : "");
  const updDesc = stagedVer
    ? `LS Code ${stagedVer} is already installed on disk. Reopen LS Code to switch to it.`
    : hasNewer
      ? (src.store
          ? `LS Code ${S.latestVersion} is available. Open Microsoft Store to check and install updates.`
          : `LS Code ${S.latestVersion} is available (you have ${S.boot.version}). Update in place or download from GitHub Releases.`)
      : (src.store
          ? "Installed from Microsoft Store. Updates are managed through the Store."
          : `Up to date on ${S.boot.version}. Check anytime or open GitHub Releases.`);
  const updBtns = el("div", "about-acts");
  if (src.store) {
    const storeBtn = el("button", hasNewer ? "btn small primary" : "btn small", hasNewer ? `Update ${S.latestVersion} in Store` : "Open Microsoft Store");
    storeBtn.type = "button";
    storeBtn.addEventListener("click", () => post({ t: "open_update_url" }));
    const chkBtn = el("button", "btn small", "Check now");
    chkBtn.type = "button";
    chkBtn.addEventListener("click", () => { post({ t: "check_update" }); toast("Checking for updates…"); });
    updBtns.append(storeBtn, chkBtn);
  } else {
    const goBtn = el("button", (hasNewer || stagedVer) ? "btn small primary" : "btn small", stagedVer ? "Manage update" : hasNewer ? `Update to ${S.latestVersion}` : "Check for updates");
    goBtn.type = "button";
    goBtn.addEventListener("click", () => { $("settings").hidden = true; if (window.openUpdateCenter) window.openUpdateCenter("update"); });
    const linkBtn = el("button", "btn small", "Release page");
    linkBtn.type = "button";
    linkBtn.addEventListener("click", () => post({ t: "open_update_url", url: src.releases_url || "https://github.com/ahk780/LSCode/releases/latest" }));
    updBtns.append(goBtn, linkBtn);
  }
  row(g5, "Updates", updDesc, updBtns);

  const svc = S.serviceStatus;
  const svcDesc = !svc
    ? "Checks sessions, background tasks, crews, and automatic version handover."
    : !svc.running
      ? "Background service is currently stopped."
      : svc.stale
        ? `Running LS Code ${svc.daemon_version} (older than this window ${S.boot.version}) · ${(svc.blockers || []).length} item${(svc.blockers || []).length === 1 ? "" : "s"} holding handover.`
        : `Running LS Code ${svc.daemon_version}${svc.pid ? ` (PID ${svc.pid})` : ""} · ${(svc.blockers || []).length} active item${(svc.blockers || []).length === 1 ? "" : "s"}.`;
  const svcBtn = el("button", svc && svc.stale ? "btn small primary" : "btn small", svc && svc.stale ? "Inspect & switch" : "Inspect service");
  svcBtn.type = "button";
  svcBtn.addEventListener("click", () => { $("settings").hidden = true; if (window.openUpdateCenter) window.openUpdateCenter("service"); });
  row(g5, "Background service", svcDesc, svcBtn);

  if (!S.boot.store) row(g5, "Update automatically", "A newer LS Code is fetched when you start it and used from the next start. Off: you are told, and choose when.", sw(!s.auto_update_off, (on) => set({ auto_update_off: !on })));
  g5.appendChild(el("div", "d muted", "What you change here applies to this conversation and is where new ones start. Conversations that are already open elsewhere keep their own settings. The terminal shows the same settings and the same sessions: it is the same LS Code."));
  if (window.moreSettings) window.moreSettings(body);
  body.scrollTop = keep;
}

// ---------- Sending ----------
function submit() {
  const input = $("input");
  const draftText = input.value;
  const rawTyped = draftText.trim();
  let text = rawTyped;
  if (!text && !S.attached.length) return;
  // Check the actual roster before changing the draft or detaching files. Ordinary messages,
  // including pasted @names, can never create a collaboration on their own.
  const collaboration = S.question && !S.permission ? null : window.collaboration?.prepare(rawTyped);
  if (collaboration === false) return;
  if (rawTyped && Array.isArray(S.sent)) {
    if (S.sent[S.sent.length - 1] !== rawTyped) S.sent.push(rawTyped);
    if (S.sent.length > 200) S.sent.shift();
    S.sentAt = -1;
    S.sentDraft = "";
  }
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
  resumeFollowing();
  if (S.question && !S.permission) return answer(text);
  if (S.goalMode && window.sendGoal) return window.sendGoal(text);
  // Inline `!command` shell execution directly from chat input (zero LLM tokens; output enters context).
  if (text.startsWith("!")) {
    const cmd = text.slice(1).trim();
    if (!cmd) return toast("Type a shell command after `!`, e.g. !git status");
    if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before running an inline !command."); }
    return post({ t: "cmd", cmd: { RunShellInline: cmd } });
  }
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
    if (name === "update") { if (window.openUpdateCenter) window.openUpdateCenter("update"); return; }
    if (name === "daemon" || name === "service") { if (window.openUpdateCenter) window.openUpdateCenter("service"); return; }
    // These answer in the conversation, and take the same words as in the terminal (/jobs stop 2, /sites delete name).
    if (name === "jobs") return post({ t: "cmd", cmd: { Jobs: rest.trim() } });
    if (name === "timers") return post({ t: "cmd", cmd: { Timers: rest.trim() } });
    if (name === "sites") return post({ t: "cmd", cmd: { Sites: rest.trim() } });
    if (name === "summary") return post({ t: "cmd", cmd: "ShowSummary" });
    if (name === "context") {
      if (window.openUsagePopover) { window.openUsagePopover(); return; }
      return post({ t: "cmd", cmd: "ShowSummary" });
    }
    if (name === "diff") {
      const arg = rest.trim();
      if (!arg && window.openDiffInspector) { window.openDiffInspector(); return; }
      return post({ t: "cmd", cmd: { Diff: arg } });
    }
    if (name === "undo") {
      if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before undoing."); }
      const n = rest.trim() ? parseInt(rest.trim(), 10) : null;
      return post({ t: "cmd", cmd: { Undo: Number.isFinite(n) && n > 0 ? n : null } });
    }
    if (name === "check" || name === "test") {
      if (S.busy) { input.value = text; grow(); return toast(`Wait for the current task to finish before running /${name}.`); }
      const arg = rest.trim();
      const fullArg = name === "test" ? (arg ? `test ${arg}` : "test") : arg;
      return post({ t: "cmd", cmd: { Check: fullArg } });
    }
    if (name === "redo") return post({ t: "cmd", cmd: "Redo" });
    if (name === "fork") {
      if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before forking."); }
      return post({ t: "cmd", cmd: { Fork: { index: null, label: rest.trim() || null } } });
    }
    if (name === "resume") {
      const id = rest.trim();
      if (!id) return window.openGlobalSearchModal ? window.openGlobalSearchModal("") : toast("Usage: /resume <session-id>");
      if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before resuming another session."); }
      return post({ t: "resume", id });
    }
    if (name === "init") {
      if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before running /init."); }
      return post({ t: "cmd", cmd: "Init" });
    }
    if (name === "instructions") return post({ t: "cmd", cmd: "Instructions" });
    if (name === "lsp") {
      if (window.openLspInspector) { window.openLspInspector(); return; }
      return post({ t: "cmd", cmd: "LspStatus" });
    }
    if (name === "jump" || name === "timeline") return window.openTimelineJump ? window.openTimelineJump() : toast("No turns in this conversation yet.");
    if (name === "rules") {
      if (!rest.trim() && window.openRulesSettings) { window.openRulesSettings(); return; }
      return post({ t: "cmd", cmd: { Rules: rest.trim() } });
    }
    if (name === "search") {
      if (window.openGlobalSearchModal) { window.openGlobalSearchModal(rest.trim()); return; }
      return post({ t: "cmd", cmd: { SearchSessions: rest.trim() } });
    }
    if (name === "stats") {
      const n = parseInt(rest.trim(), 10);
      const days = Number.isFinite(n) && n > 0 ? n : null;
      if (window.openAnalyticsModal) { window.openAnalyticsModal(days); return; }
      return post({ t: "cmd", cmd: { Stats: days } });
    }
    if (name === "race") {
      if (S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish before starting a race."); }
      const parts = rest.trim().match(/^(\S+)\s+(\S+)\s+([\s\S]+)$/);
      if (!parts) return toast("Usage: /race <model1> <model2> <task>", 5000);
      return post({ t: "cmd", cmd: { Race: { models: [parts[1], parts[2]], task: parts[3].trim() } } });
    }
    // A review is a task of its own: sent while another runs, it would reach the AI as the bare word.
    if (name === "review" && S.busy) { input.value = text; grow(); return toast("Wait for the current task to finish first"); }
    if (name === "review") { const typed = `/review${rest.trim() ? " " + rest.trim() : ""}`; userMessage(typed, S.busy); S.own.push(typed); if (S.busy) S.localQueued.push(typed); return post({ t: "cmd", cmd: { Submit: typed } }); }
    if (name === "export") return post({ t: "cmd", cmd: { Export: rest.trim() } });
    if (name === "goal") {
      const arg = rest.trim();
      const lower = arg.toLowerCase();
      const g = S.state && S.state.goal;
      const gActive = g && (g.phase === "Planning" || g.phase === "Review" || g.phase === "Working" || g.phase === "Judging");
      const gResumable = g && (g.phase === "Paused" || g.phase === "Blocked" || g.phase === "NotApproved");
      if (!arg) {
        if (g && window.toggleGoalPanel) { window.toggleGoalPanel(); return; }
        if (window.setGoalMode) { window.setGoalMode(!S.goalMode); return; }
        return;
      }
      if (lower === "status" || lower === "list" || lower === "items") {
        if (g && window.toggleGoalPanel) window.toggleGoalPanel(true);
        else toast("There is no active goal in this conversation.");
        return;
      }
      if (lower === "resume" || lower === "continue") {
        if (!gResumable) return toast("There is no paused or stopped goal to carry on with.");
        if (S.busy) return toast("Wait for the current task to finish first.");
        userMessage(text, false); S.own.push("/goal resume");
        return post({ t: "cmd", cmd: "GoalResume" });
      }
      if (lower === "pause" || lower === "stop") {
        if (gActive && S.busy) { stop(); return; }
        return toast("No goal is currently running.");
      }
      if (lower === "drop" || lower === "cancel" || lower === "forget") {
        if (!g) return toast("There is no goal to drop.");
        if (gActive) return toast("Pause the goal first, then drop it.");
        return post({ t: "cmd", cmd: "GoalDrop" });
      }
      if (S.busy) { input.value = text; grow(); return toast("A goal can be started when the running task has finished or been stopped."); }
      userMessage(text, false); S.own.push(`/goal ${arg}`); return post({ t: "cmd", cmd: { Goal: arg } });
    }
    if (name === "repeat") {
      const arg = rest.trim();
      const lower = arg.toLowerCase();
      if (!arg) { if (window.openRepeatDialog) window.openRepeatDialog(); return; }
      if (lower === "off" || lower === "stop" || lower === "cancel" || lower === "clear") {
        return post({ t: "cmd", cmd: "RepeatStop" });
      }
      S.lastRepeatPrompt = arg;
      return post({ t: "cmd", cmd: { RepeatSet: { prompt: arg, max_runs: null, start_now: !S.busy } } });
    }
    if (name === "short") {
      const arg = rest.trim().toLowerCase();
      const next = arg === "on" || arg === "true" || arg === "yes" ? true : arg === "off" || arg === "false" || arg === "no" ? false : !(S.settings && S.settings.short_replies);
      if (window.setShortReplies) window.setShortReplies(next);
      return;
    }
    if (name === "plugins" || name === "workflows") {
      if (typeof openSettingsPage === "function") { openSettingsPage(name); return; }
      if ($("open-settings")) { S.settingsPage = name; $("open-settings").click(); return; }
    }
    if (window.trySkill && window.trySkill(name, rest)) return;
    return toast(`/${name} is a terminal command. Here you have /diff, /undo, /check, /test, /context, /goal, /repeat, /short, /review, /fork, /jump, /resume, /init, /instructions, /race, /search, /stats, /lsp, /rules, /redo, /export, /compact, /unload, /clear, /jobs, /timers, /sites, /summary and your own commands (type / to see them all).`, 7000);
  }
  if (collaboration) {
    // The engine validates this exact team before acknowledging the user turn.
    // Wait for its UserMessage so rejected work leaves no ghost chat bubble.
    window.collaboration.sent(text, draftText, S.justAttached);
    post({ t: "cmd", cmd: { Collaborate: { ...collaboration, text } } });
    return;
  }
  userMessage(text, S.busy);
  S.own.push(text);
  if (S.busy) S.localQueued.push(text);
  post({ t: "cmd", cmd: { Submit: text } });
}
function grow() {
  const i = $("input");
  const v = i.value;
  if (!v) {
    if (i.style.height !== "") i.style.height = "";
    if (i.style.overflowY !== "hidden") i.style.overflowY = "hidden";
    drawSend();
    return;
  }
  // Avoid double reflow when typing on a single line that fits comfortably.
  if (!v.includes("\n") && v.length < 70 && (!i.style.height || i.style.height === "auto")) {
    drawSend();
    return;
  }
  i.style.height = "auto";
  const sh = i.scrollHeight;
  i.style.height = `${Math.min(200, sh)}px`;
  i.style.overflowY = sh > 200 ? "auto" : "hidden";
  drawSend();
}
function drawAttached() {
  window.collaboration?.remember();
  let box = document.querySelector(".attached");
  if (!S.attached.length) { if (box) box.remove(); return; }
  if (!box) { box = el("div", "attached"); $("composer").insertBefore(box, document.querySelector(".input-box")); }
  box.textContent = "";
  drawSend();
  S.attached.forEach((a, i) => { const s = el("span", "", a.name); if (window.thumb) window.thumb(s, a.path); const x = el("button", "", "×"); x.setAttribute("aria-label", `Remove ${a.name}`); x.addEventListener("click", () => { S.attached.splice(i, 1); drawAttached(); }); s.appendChild(x); box.appendChild(s); });
}
function stop() { post({ t: "stop" }); }

// The sign-in card is a modal dialog and holds the keyboard like Settings and the dialogs (theme.js lists it with
// them; WAI-ARIA APG Dialog (Modal), WCAG 2.1 SC 2.1.1 and 2.4.3). Its buttons come and go as it waits for the code,
// fails or closes, so after each change the layers follow at once: focus never stays on a button just hidden, on
// <body>, or on the control behind the card that opened it, and #main is no longer inert when the message box takes focus.
function holdSignIn() { if (window.syncFocusLayers) window.syncFocusLayers(); }
function closeSignIn() { $("signin").hidden = true; post({ t: "signin_cancel" }); holdSignIn(); }
// The controls in the card that can be seen, in order: the ones Tab goes round.
function signinControls() { return [...$("signin").querySelectorAll("button, [href], input, select, textarea")].filter((n) => !n.disabled && n.getClientRects().length > 0); }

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
  holdSignIn();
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
        if (m.latest_version) S.latestVersion = m.latest_version;
        if (m.install_source) S.installSource = m.install_source;
        $("boot").hidden = true;
        $("signin").hidden = booted;
        $("shell").hidden = !booted;
        $("app").classList.remove("loading");
        // Before the message box takes focus below: a sign-in card that just closed has left #main inert until the
        // layers follow. On the first screen the keyboard goes into the card instead.
        holdSignIn();
        if (booted) {
          $("version").textContent = m.version;
          if (typeof drawAccount === "function") drawAccount();
          else $("account").textContent = m.signedIn ? `${m.email}${m.plan ? ` · ${m.plan}` : ""}` : "Local mode · Sign in";
          S.replaying = !!m.replaying;
          $("folder-name").textContent = S.cwd;
          $("welcome-folder").textContent = short(S.cwd);
          drawWelcomeSetup();
          if (window.syncToolsIndicator) window.syncToolsIndicator();
          if (window.syncUpdateChrome) window.syncUpdateChrome();
          if (window.onStudioBoot) window.onStudioBoot();
          post({ t: "sessions" });
          $("input").focus();
          // A session of this window's own has nothing to replay: it is here already.
          loadProgress();
        }
        scheduleReveal();
        break;
      }
      case "events":
        if (m.session) S.liveSession = m.session;
        // The events are the conversation on screen's own: the program sends no other. They are not
        // marked with it: many are plain strings ("TurnStarted", "Cleared"), and in strict mode
        // giving a string a property throws, which lost every one of them.
        for (const e of m.list) { try { onEvent(e); } catch (err) { console.error(err, e); } }
        // Keep deferred texts batched until endLoad() renders them once after replay finishes.
        if (S.loading) loadProgress();
        break;
      case "sessions":
        S.sessions = Array.isArray(m.list) ? m.list : []; S.running = m.running || []; S.pinned = m.pinned || []; S.hiddenProjects = m.hidden || []; if (m.cwd) S.cwd = m.cwd;
        // A running conversation is known by its short id; its saved one ties it to a row.
        for (const r of S.running) if (r.id && r.saved) noteSession(r.id, r.saved);
        drawSessions();
        break;
      case "mcp": S.mcp = m.list; if (!$("settings").hidden) drawSettings(); break;
      case "signin": $("signin").hidden = false; $("signin-code").hidden = false; $("signin-code-value").textContent = m.code; $("signin-go").hidden = true; $("signin-error").hidden = true; $("signin-skip").textContent = "Cancel — stay in local mode"; holdSignIn(); break;
      case "signin_done": $("signin").hidden = true; $("signin-code").hidden = true; $("signin-go").hidden = false; holdSignIn(); break;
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
        holdSignIn();
        break;
      }
      case "image": S.attached.push({ path: m.path, name: m.name }); drawAttached(); break;
      case "toast": toast(m.text, m.ms || 3200, m.bad); break;
      case "service_old": serviceOld(); break;
      case "update_info": if (window.onUpdateInfo) window.onUpdateInfo(m); break;
      case "voice_state": if (window.onVoiceState) window.onVoiceState(m); break;
      case "voice_test_result": if (window.onVoiceTestResult) window.onVoiceTestResult(m); break;
      case "voice_preview_audio": if (window.onVoicePreviewAudio) window.onVoicePreviewAudio(m); break;
      case "service_status": if (window.onServiceStatus) window.onServiceStatus(m); break;
      case "update_install_result": if (window.onUpdateInstallResult) window.onUpdateInstallResult(m); break;
      case "recovered": recovered(); break;
      // What "don't ask again" would cover for the command that is about to be asked about.
      case "scope": S.scopes.set(m.id, m.key || ""); if (S.scopes.size > 200) S.scopes.delete(S.scopes.keys().next().value); break;
      case "mcp_test_result": if (window.onMcpTestResult) window.onMcpTestResult(m); break;
      case "mkt_search_result":
      case "mkt_inspect_result": if (window.onMktMsg) window.onMktMsg(m); break;
      case "local_download_progress": if (window.onLocalDownloadProgress) window.onLocalDownloadProgress(m.progress); break;
      case "local_search_result": if (window.onLocalSearchResult) window.onLocalSearchResult(m); break;
      case "local_test_result": if (window.onLocalTestResult) window.onLocalTestResult(m.result); break;
      case "sub_test_result": if (window.onSubTestResult) window.onSubTestResult(m.result); break;
      case "team_state": {
        if (S.boot && m.data) {
          S.boot.team = m.data.team || null;
          S.boot.teams = m.data.teams || [];
          S.boot.can_create_team = !!m.data.can_create_team;
          S.boot.can_share_team_providers = !!m.data.can_share_team_providers;
          if (m.data.teams_url) S.boot.teams_url = m.data.teams_url;
          window.collaboration?.sessionChanged();
          drawTop();
          const mm = $("model-select").querySelector(".menu");
          if (S.state) {
            if (!mm.hidden) drawModelMenu(mm, S.state);
            else mm.dataset.dirty = "1";
          }
          if (window.onTeamStateChanged) window.onTeamStateChanged(m.data);
        }
        break;
      }
      case "data": if (m.what === "browser") { S.browserInfo = m.data || { extensions: [] }; if (!$("settings").hidden) drawSettingsIfChanged(); } if (window.onData) window.onData(m); break;
      case "files": {
        for (const f of m.list || []) if (!S.attached.some((a) => a.path === f.path)) S.attached.push(f);
        drawAttached();
        const dirs = Array.isArray(m.dirs) ? m.dirs : [];
        const outside = [];
        for (const d of dirs) {
          if (d.rel) {
            if (window.insertStudioMention) window.insertStudioMention(`${d.rel}/`);
            else {
              const inp = $("input");
              const sp = inp.value && !/\s$/.test(inp.value) ? " " : "";
              inp.value += `${sp}@${d.rel}/ `;
              grow();
            }
          } else if (d.name) {
            outside.push(d.name);
          }
        }
        if (outside.length) {
          toast(`Folder${outside.length > 1 ? "s" : ""} outside this project (${outside.join(", ")}) cannot be attached directly. Switch folders to work there.`, 5500);
        }
        $("input").focus();
        break;
      }
      case "reset":
        window.collaboration?.reset();
        // Another session takes the screen. What it holds follows, and is shown when it is all here.
        // Skip the fade-out/fade-in load transition during cold initial boot (before #shell is revealed)
        // so opening the window never flashes opacity 0 -> 1 right after uncloaking.
        if (window.clearStudioFind) window.clearStudioFind(true);
        if (S.boot) beginLoad(null, true);
        S.asked = ""; S.lastUserPrompt = ""; S.liveSession = ""; $("feed").textContent = ""; S.group = null; S.own = []; S.localQueued = []; S.tools.clear(); S.unseen.clear(); S.unseenThink.clear(); S.streaming = null; S.thinking = null; S.lastThink = null; S.question = null; S.permission = null; S.state = null; S.totals = null; drawUsage(); setBusy(false); forgetPlan(); drawSheet(); if (window.drawGoalPanel) window.drawGoalPanel(true); if (window.drawRepeatBar) window.drawRepeatBar();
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
$("signin-go").addEventListener("click", () => { $("signin-go").hidden = true; $("signin-error").hidden = true; post({ t: "signin" }); holdSignIn(); });
$("signin-noproxy").addEventListener("click", () => { $("signin-noproxy").hidden = true; $("signin-error").hidden = true; post({ t: "proxy_off" }); post({ t: "signin" }); holdSignIn(); });
if ($("signin-skip")) $("signin-skip").addEventListener("click", closeSignIn);
// While the sign-in card is open it has the keys before anything else on the page: app.js is the first script to
// listen, and this listens on the window, capturing. Nothing behind the card (the message box, a waiting
// "Make this change?" and its Y/A/N, an answer's 1-9, Ctrl+K, Ctrl+N, Ctrl+, and the other shortcuts) gets a key.
// Tab and Shift+Tab go round its buttons, Enter and Space press the one with focus, and Esc closes it once LS Code
// is running; on the first screen, where the card is the way in, Esc does nothing. The browser keeps its own keys
// (zoom, copy) except the ones LS Code answers to. The file viewer, drawn above the card, has the keys itself (media.js).
window.addEventListener("keydown", (e) => {
  if ($("signin").hidden || ($("media-lightbox") && !$("media-lightbox").hidden)) return;
  e.stopImmediatePropagation();
  if (e.key === "Tab") {
    e.preventDefault();
    const all = signinControls();
    const at = all.indexOf(document.activeElement);
    const to = all[at < 0 ? (e.shiftKey ? all.length - 1 : 0) : (at + (e.shiftKey ? all.length - 1 : 1)) % all.length];
    if (to) to.focus();
  } else if (e.key === "Escape") {
    e.preventDefault();
    if (S.boot && (S.boot.ready || S.boot.signedIn)) closeSignIn();
    S.lastEsc = 0;
  } else if (((e.key === "Enter" || e.key === " ") && !$("signin").contains(e.target)) || ((e.ctrlKey || e.metaKey) && !e.altKey && /^[nkbfdm,/]$/i.test(e.key))) {
    e.preventDefault();
  }
}, true);
// The two-press stop (the Esc listener at the end of this file) needs two presses in a row that closed nothing. Every Esc
// hands the first press on from S.lastEsc to S.escArmed here, before the / list, the Crew, Channels and Marketplace pages,
// the file viewer (later scripts, on the window too), a dialog, the command list, the drawer or a popup can take it: a
// press one of them took in between leaves nothing armed. The sign-in card, above, clears it itself.
window.addEventListener("keydown", (e) => { if (e.key === "Escape") { S.escArmed = S.lastEsc; S.lastEsc = 0; } }, true);
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && !e.isComposing && _openFloatingPicker && !document.querySelector(".palette:not([hidden])")) {
    e.preventDefault();
    e.stopImmediatePropagation();
    closeFloatingModelPicker(true);
  }
}, true);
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
$("close-settings").addEventListener("click", () => { closeFloatingModelPicker(false); $("settings").hidden = true; });
$("attention-close").addEventListener("click", () => ($("attention").hidden = true));
$("to-bottom").addEventListener("click", () => { resumeFollowing(); follow(); });
let scrollRaf = 0;
$("scroll").addEventListener("scroll", () => {
  if (scrollRaf) return;
  scrollRaf = requestAnimationFrame(() => {
    scrollRaf = 0;
    if (S.loading || viewedTeam || performance.now() < autoScrollUntil) return;
    S.stick = atBottom();
    $("to-bottom").hidden = S.stick;
  });
}, { passive: true });
document.querySelectorAll(".idea").forEach((b) => b.addEventListener("click", () => { $("input").value = b.dataset.text; grow(); $("input").focus(); }));
document.querySelectorAll("#mode button").forEach((b) => b.addEventListener("click", () => post({ t: "mode", mode: b.dataset.mode })));
document.querySelectorAll(".select-btn").forEach((b) => b.addEventListener("click", (e) => {
  e.stopPropagation();
  const m = b.parentElement.querySelector(".menu");
  const was = m.hidden;
  closeMenus();
  m.hidden = !was;
  b.setAttribute("aria-expanded", String(!m.hidden));
}));
// The model list builds lazily on open, scrolled to the model in use.
$("model-select").querySelector(".select-btn").addEventListener("click", () => {
  const menu = $("model-select").querySelector(".menu");
  if (menu.hidden) return;
  if (S.state && (menu.dataset.dirty === "1" || !menu.childElementCount)) {
    delete menu.dataset.dirty;
    drawModelMenu(menu, S.state);
    const model = S.models.find((m) => m.id === S.state.model);
    drawModelEffortStrip(menu, model, S.state);
  }
  const find = menu.querySelector(".menu-find input");
  if (find) {
    if (find.value) { find.value = ""; find.dispatchEvent(new Event("input")); }
    find.focus();
  }
  const on = menu.querySelector(".menu-list .m-row.on");
  if (on) on.scrollIntoView({ block: "center" });
});
document.addEventListener("click", (e) => {
  closeMenus();
  const a = e.target.closest("a[href], button.file-link[data-file-path]");
  if (a) {
    e.preventDefault();
    if (a.classList.contains("file-link") || a.dataset.filePath) {
      const line = a.dataset.fileLine ? parseInt(a.dataset.fileLine, 10) : null;
      const rawPath = a.dataset.filePath || "";
      if (line && a.dataset.fileKind === "file" && !e.ctrlKey && !e.metaKey && window.openWorkspaceFile && !/^file:\/\//i.test(rawPath) && !/^[A-Za-z]:[\\/]/.test(rawPath)) {
        window.openWorkspaceFile(rawPath, line);
      } else if (window.onLocalFileLinkClick) {
        window.onLocalFileLinkClick(a, e);
      } else if (rawPath) {
        post({ t: "open_file", path: rawPath });
      }
    } else {
      post({ t: "open", url: a.href });
    }
  }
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
    if (h) {
      // Update only #to-bottom directly (never #main) so changing composer height doesn't
      // invalidate inherited styles across hundreds of messages in #feed.
      const btn = $("to-bottom");
      if (btn) btn.style.setProperty("--composer-h", `${h}px`);
      const tEl = $("toast");
      if (tEl) tEl.style.setProperty("--composer-h", `${h}px`);
      if (S.stick && !S.loading) follow();
    }
  }).observe($("composer"));
}
// A link clicked with the wheel (or any other button) goes to the user's browser too: the window never opens one of its own.
document.addEventListener("auxclick", (e) => {
  const a = e.target.closest && e.target.closest("a[href], button.file-link[data-file-path]");
  if (!a) return;
  e.preventDefault();
  if (e.button === 1) {
    if (a.classList.contains("file-link") || a.dataset.filePath) {
      if (a.dataset.filePath) post({ t: "open_file", path: a.dataset.filePath });
    } else {
      post({ t: "open", url: a.href });
    }
  }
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
  // Enter keeps the new name and Esc puts the old one back. The key is the field's alone: an Esc here never goes on to
  // say No to a waiting permission or count towards stopping the task. Focus goes back to the title (WCAG 2.4.3).
  input.addEventListener("keydown", (e) => {
    if ((e.key !== "Enter" && e.key !== "Escape") || e.isComposing) return;
    e.preventDefault();
    e.stopPropagation();
    finish(e.key === "Enter");
    b.focus({ preventScroll: true });
  });
  input.addEventListener("blur", () => finish(true));
});
// Adaptive sidebar refresh: faster while tasks are running, calm when idle.
let sessionsPollTimer = 0;
function scheduleSessionsPoll() {
  clearTimeout(sessionsPollTimer);
  const ms = (S.busy || (S.running && S.running.length > 0)) ? 10000 : 30000;
  sessionsPollTimer = setTimeout(() => {
    if (S.boot && (S.boot.ready || S.boot.signedIn) && !document.hidden) post({ t: "sessions" });
    scheduleSessionsPoll();
  }, ms);
}
scheduleSessionsPoll();
document.addEventListener("visibilitychange", () => {
  if (!document.hidden && S.boot && (S.boot.ready || S.boot.signedIn)) post({ t: "sessions" });
});
document.addEventListener("keydown", (e) => {
  const mod = e.ctrlKey || e.metaKey;
  const anyOverlay =
    ($("signin") && !$("signin").hidden) ||
    ($("modal") && !$("modal").hidden) ||
    ($("media-lightbox") && !$("media-lightbox").hidden) ||
    !!document.querySelector(".palette:not([hidden])");
  if (mod && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "n") {
    if (anyOverlay || ($("settings") && !$("settings").hidden)) return;
    e.preventDefault();
    return $("new-session").click();
  }
  if (mod && !e.altKey && e.key === ",") {
    if (anyOverlay) return;
    e.preventDefault();
    return $("open-settings").click();
  }
  const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName || "");
  if (e.key === "Escape") {
    // One Esc closes the one thing on top and nothing under it (WAI-ARIA APG Menu Button and Dialog). The sign-in card,
    // the file viewer, the / and @ lists, the Crew, Channels and Marketplace pages, a dialog, the command list, the drawer,
    // the find box, the title and message editors take their Esc before it gets here; one that marked it as taken
    // (preventDefault) did too, and so did the input method when it cancels what is being composed. Settings, then a
    // menu, then the account menu, find bar or usage popover come next. Only an Esc that closed none of these reaches
    // the last two: No to a waiting "Make this change?", then the two-press stop.
    if (e.defaultPrevented || e.isComposing) return;
    if (!$("settings").hidden) { e.preventDefault(); $("settings").hidden = true; return; }
    if (closeMenus(true) || (window.closeStudioPopups && window.closeStudioPopups())) { e.preventDefault(); return; }
    if (S.permission) { e.preventDefault(); return decide("Deny"); }
    // Stopping takes two presses in a row, so a slip of the finger does not throw work away.
    if (S.busy) { if (S.escArmed && Date.now() - S.escArmed < 1500) { S.escArmed = 0; stop(); } else { S.lastEsc = Date.now(); toast("Press Esc again to stop the task", 1500); } }
    return;
  }
  if (S.permission && !window.channelsPage?.state?.open && !window.crewPage?.state?.open && !window.marketplacePage?.state?.open && (!typing || (document.activeElement === $("input") && $("input").value === ""))) {
    const k = e.key.toLowerCase();
    if (k === "y") { e.preventDefault(); return decide("Once"); }
    if (k === "a" && $("sheet").dataset.always) { e.preventDefault(); return decide("Always"); }
    if (k === "n") { e.preventDefault(); return decide("Deny"); }
  }
  if (S.question && !S.permission && !typing && /^[1-9]$/.test(e.key)) { const o = S.question.options[Number(e.key) - 1]; if (o) { e.preventDefault(); answer(o); } }
});
let _revealed = false;
let _revealTimer = 0;
function scheduleReveal() {
  if (_revealed) return;
  _revealed = true;
  clearTimeout(_revealTimer);
  // Two animation frames ensure WebView2's GPU compositor commits the painted frame before uncloaking.
  requestAnimationFrame(() => requestAnimationFrame(() => post({ t: "reveal" })));
}
function bootReady() {
  post({ t: "ready" });
  // If boot arrives within 420ms (normal cached launch), we uncloak straight into the full workbench;
  // otherwise we uncloak cleanly onto the theme-matched splash screen with zero white flash.
  _revealTimer = setTimeout(scheduleReveal, 420);
}
if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", bootReady, { once: true });
} else {
  bootReady();
}
