// LS Code Studio workbench layer: live git & diff inspector drawer, @ fuzzy file mentions,
// interactive context meter popover, in-conversation find (Ctrl+F), smart code block toolbars,
// clickable file references, zero-shift turn actions, sidebar filters/date groups/full-text search,
// Settings search & grouping, clickable account menu, drag-and-drop veil, and keyboard shortcuts.
"use strict";

(() => {
  const ST = {
    git: null,
    gitCwd: "",
    insOpen: false,
    insTab: "changes",
    diffPath: null,
    diffData: null,
    diffSplit: false,
    diffScope: "all", // all | staged | unstaged
    diffHunkAt: -1,
    commitMsg: "",
    committing: false,
    _lastDiffFileSig: "",
    _lastPreviewClick: null,
    fileQuery: "",
    fileList: [],
    fileTotal: 0,
    preview: null,
    mentionOpen: false,
    mentionStart: -1,
    mentionAt: 0,
    mentionItems: [],
    mentionSeq: 0,
    fileSearchSeq: 0,
    reqSeq: 0,
    sessionSearchSeq: 0,
    sessionHits: null,
    sideFilter: "all", // all | project | active
    autoCollapsedSide: false,
    findHits: [],
    findAt: 0,
    lastTotals: null,
    lspData: null,
    lspQuery: "",
    fileOutline: null, // { path, symbols }
    bm25Seq: 0,
    bm25State: null, // active modal controller
    statsState: null, // active analytics modal controller
    _sideDecoSig: "",
    _insTab: "",
    _insGitSig: "",
    _insPreviewSig: "",
    _insCpSig: "",
    _lastDiffPath: null,
    _gitRefreshAt: 0,
  };

  const lsGet = (k, d) => { try { const v = localStorage.getItem(k); return v === null ? d : JSON.parse(v); } catch { return d; } };
  const lsSet = (k, v) => { try { localStorage.setItem(k, JSON.stringify(v)); } catch {} };

  // ========================================================================
  // 1. SIDEBAR COLLAPSE, FILTERS, DATE GROUPS, FULL-TEXT SEARCH & ACCOUNT MENU
  // ========================================================================
  function setSideCollapsed(collapsed) {
    const shell = $("shell");
    if (!shell) return;
    shell.classList.toggle("side-collapsed", !!collapsed);
    lsSet("studio_side_collapsed", !!collapsed);
  }
  if (lsGet("studio_side_collapsed", false)) setSideCollapsed(true);
  if ($("side-collapse")) $("side-collapse").addEventListener("click", () => {
    if (window.innerWidth <= 860) setSideOpen(false);
    else setSideCollapsed(true);
  });
  if ($("side-toggle")) {
    $("side-toggle").addEventListener("click", (e) => {
      if (window.innerWidth > 860 && $("shell").classList.contains("side-collapsed")) {
        e.stopImmediatePropagation();
        setSideCollapsed(false);
      }
    }, true);
  }

  const sideGrip = $("side-resize");
  if (sideGrip) {
    const side = $("side"), inspector = $("inspector");
    const min = Number(sideGrip.getAttribute("aria-valuemin"));
    const initial = Number(sideGrip.getAttribute("aria-valuenow"));
    const saved = lsGet("studio_side_w", initial);
    let preferred = Number.isFinite(saved) && saved >= min ? saved : initial;
    let max, width, drag = null;

    function showWidth(w) {
      width = Math.max(min, Math.min(max, Math.round(w)));
      side.style.setProperty("--side-width", width + "px");
      sideGrip.setAttribute("aria-valuenow", width);
      sideGrip.setAttribute("aria-valuetext", width + " pixels");
    }
    function saveWidth(w) {
      showWidth(w);
      preferred = width;
      lsSet("studio_side_w", preferred);
    }
    // Leave room for chat. A smaller window or a docked inspector only limits the
    // displayed width, so the user's choice comes back when there's space again.
    function fitSidebar() {
      const docked = window.innerWidth > 980 ? inspector.offsetWidth : 0;
      max = Math.max(min, Math.min(Math.floor(window.innerWidth / 2), window.innerWidth - docked - 520));
      sideGrip.setAttribute("aria-valuemax", max);
      showWidth(preferred);
    }
    fitSidebar();
    const layout = new ResizeObserver(fitSidebar);
    layout.observe($("shell"));
    layout.observe(inspector);

    sideGrip.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || !e.isPrimary || drag) return;
      e.preventDefault();
      sideGrip.setPointerCapture(e.pointerId);
      drag = { id: e.pointerId, x: e.clientX, width };
    });
    sideGrip.addEventListener("pointermove", (e) => {
      if (drag?.id === e.pointerId) showWidth(drag.width + e.clientX - drag.x);
    });
    sideGrip.addEventListener("pointerup", (e) => {
      if (drag?.id !== e.pointerId) return;
      if (width !== drag.width) saveWidth(width);
      drag = null;
    });
    sideGrip.addEventListener("lostpointercapture", (e) => {
      if (drag?.id !== e.pointerId) return;
      drag = null;
      showWidth(preferred);
    });
    sideGrip.addEventListener("dblclick", () => saveWidth(initial));
    sideGrip.addEventListener("keydown", (e) => {
      if (e.ctrlKey || e.altKey || e.metaKey) return;
      const step = e.shiftKey ? 1 : 10;
      if (e.key === "ArrowLeft") saveWidth(width - step);
      else if (e.key === "ArrowRight") saveWidth(width + step);
      else if (e.key === "Home") saveWidth(min);
      else if (e.key === "End") saveWidth(max);
      else if (e.key === "Enter") saveWidth(initial);
      else return;
      e.preventDefault();
    });
  }

  // Filter tabs above #sessions
  const sideFilters = el("div", "side-filters");
  sideFilters.setAttribute("role", "tablist");
  sideFilters.setAttribute("aria-label", "Filter conversations");
  for (const [key, label] of [["all", "All"], ["project", "Project"], ["active", "Active"]]) {
    const b = el("button", key === ST.sideFilter ? "on" : "", label);
    b.type = "button";
    b.setAttribute("role", "tab");
    b.setAttribute("aria-selected", String(key === ST.sideFilter));
    b.dataset.f = key;
    b.addEventListener("click", () => {
      ST.sideFilter = key;
      sideFilters.querySelectorAll("button").forEach((x) => {
        const on = x.dataset.f === key;
        x.classList.toggle("on", on);
        x.setAttribute("aria-selected", String(on));
      });
      applySideDecorations();
    });
    sideFilters.appendChild(b);
  }
  const sessionsNav = $("sessions");
  if (sessionsNav && sessionsNav.parentNode) sessionsNav.parentNode.insertBefore(sideFilters, sessionsNav);

  function dateBucket(ts, active, startToday) {
    if (active) return "Active";
    if (!ts || ts >= startToday) return "Today";
    if (ts >= startToday - 86400) return "Yesterday";
    if (ts >= startToday - 7 * 86400) return "Previous 7 days";
    return "Older";
  }

  function applySideDecorations() {
    const box = $("sessions");
    if (!box) return;
    const find = ($("find")?.value || "").trim().toLowerCase();
    const hereKey = typeof keyOf === "function" && typeof nowCwd === "function" ? keyOf(nowCwd()) : "";
    const startToday = new Date().setHours(0, 0, 0, 0) / 1000;
    const rows = [...box.querySelectorAll(":scope > .session.row:not(.going)")];
    let activeCount = 0;
    let visibleCount = 0;
    const plan = [];
    const sigParts = [ST.sideFilter, find, hereKey];
    let lastGroup = "";
    for (const row of rows) {
      const k = row.dataset.key || "";
      const s = row.item?.saved;
      const isCur = k === "cur" || row.classList.contains("current");
      // projects.js marks active rows with `.live` and `.waiting` (not `.working`).
      const isActive = row.classList.contains("live") || row.classList.contains("waiting");
      if (isActive) activeCount++;
      const rowCwd = s ? s.cwd : (row.dataset.cwd || (typeof nowCwd === "function" ? nowCwd() : ""));
      let hide = false;
      if (ST.sideFilter === "project" && hereKey && typeof keyOf === "function") {
        hide = !isCur && keyOf(rowCwd) !== hereKey;
      } else if (ST.sideFilter === "active") {
        hide = !isActive;
      }
      if (row.hidden !== hide) row.hidden = hide;
      if (hide) { sigParts.push(`${k}:0`); continue; }
      visibleCount++;
      const isPinned = !!(s && s.pinned);
      const g = find ? "" : isPinned ? "Pinned" : dateBucket(s?.updated, isActive, startToday);
      sigParts.push(`${k}:1:${isPinned ? "P" : ""}:${g}`);
      if (!find && g !== lastGroup) {
        lastGroup = g;
        plan.push([row, g]);
      }
    }
    const activeTab = sideFilters.querySelector('button[data-f="active"]');
    const activeLabel = activeCount > 0 ? `Active (${activeCount})` : "Active";
    if (activeTab && activeTab.textContent !== activeLabel) activeTab.textContent = activeLabel;

    let extraHits = [];
    if (find.length >= 2 && ST.sessionHits && ST.sessionHits.query.toLowerCase() === find) {
      const shownIds = new Set(rows.filter((r) => !r.hidden).map((r) => r.dataset.key));
      extraHits = (ST.sessionHits.hits || []).filter((h) => {
        if (shownIds.has(h.id) || !h.snippet) return false;
        if (ST.sideFilter === "project" && hereKey && typeof keyOf === "function") {
          return keyOf(h.cwd || "") === hereKey;
        }
        return true;
      });
      sigParts.push("fts:" + extraHits.map((h) => `${h.id}:${h.snippet}`).join(","));
    }
    const decoSig = sigParts.join("|");
    // Skip wiping and re-creating .side-group headers when row order, visibility, date buckets, and FTS hits are unchanged.
    if (ST._sideDecoSig === decoSig && (plan.length === 0 || box.querySelector(":scope > .side-group"))) return;
    ST._sideDecoSig = decoSig;

    box.querySelectorAll(".side-group, .studio-fts-wrap, .side-empty").forEach((n) => n.remove());
    for (const [row, g] of plan) box.insertBefore(el("div", "side-group", g), row);
    if (visibleCount === 0 && !find && rows.length > 0) {
      const msg = ST.sideFilter === "active"
        ? "No active conversations right now."
        : ST.sideFilter === "project"
          ? "No conversations in this project folder yet."
          : "";
      if (msg) box.appendChild(el("div", "side-empty", msg));
    }
    if (extraHits.length) {
      const wrap = el("div", "studio-fts-wrap");
      wrap.appendChild(el("div", "side-group", `In messages (${extraHits.length})`));
      for (const h of extraHits) {
        const r = el("div", "session row");
        const btn = el("button", "open");
        btn.append(el("span", "t", h.title || "(no title)"), el("span", "session-snip", h.snippet));
        btn.addEventListener("click", () => {
          if (typeof forgetPlan === "function") forgetPlan();
          if (typeof beginLoad === "function") beginLoad({ key: h.id, id: h.id, title: h.title || "", cwd: h.cwd });
          post({ t: "resume", id: h.id });
        });
        r.appendChild(btn);
        wrap.appendChild(r);
      }
      box.appendChild(wrap);
    }
  }

  // Hook into projects.js drawList so date-group headers are inserted before FLIP measurement.
  window.decorateSessions = applySideDecorations;
  let ftsTimer = null;
  if ($("find")) {
    $("find").addEventListener("input", () => {
      clearTimeout(ftsTimer);
      const q = $("find").value.trim();
      if (q.length < 2) { ST.sessionHits = null; applySideDecorations(); return; }
      ftsTimer = setTimeout(() => {
        const seq = ++ST.sessionSearchSeq;
        post({ t: "search_sessions", q, seq });
      }, 180);
    });
  }

  // Clickable account footer popover
  const acctPop = el("div", "acct-pop");
  acctPop.hidden = true;
  $("app").appendChild(acctPop);
  function drawAcctPop() {
    acctPop.textContent = "";
    const isSignedIn = !!(S.boot && S.boot.signedIn);
    const head = el("div", "acct-head");
    head.append(
      el("div", "acct-email", isSignedIn ? ((S.boot && S.boot.email) || "Signed in") : "Local mode"),
      el("div", "acct-plan", (isSignedIn ? (S.boot && S.boot.plan ? `${S.boot.plan} plan` : "LessStrict account") : "No LessStrict account") + (S.boot && S.boot.version ? ` · v${S.boot.version}` : "")),
    );
    acctPop.appendChild(head);
    const addBtn = (label, kbdText, cls, fn) => {
      const b = el("button", cls || "");
      b.append(el("span", "", label));
      if (kbdText) b.appendChild(el("span", "kbd", kbdText));
      b.addEventListener("click", () => { acctPop.hidden = true; fn(); });
      acctPop.appendChild(b);
    };
    if (!isSignedIn) {
      addBtn("Sign in to LessStrict", "", "accent", () => { if (window.openSignIn) window.openSignIn(true); });
    } else {
      const teams = (S.boot && S.boot.teams) || [];
      const curTeam = (S.boot && S.boot.team) || null;
      if (teams.length > 0 || (S.boot && S.boot.can_create_team)) {
        const ws = el("div", "acct-ws-section");
        ws.appendChild(el("div", "acct-ws-label", "Workspace"));
        const mkWs = (name, meta, active, teamId) => {
          const b = el("button", `acct-ws-item${active ? " active" : ""}`);
          b.type = "button";
          const left = el("span", "acct-ws-name", name);
          const right = el("span", "acct-ws-meta", active ? `Active${meta ? ` · ${meta}` : ""}` : meta);
          b.append(left, right);
          b.addEventListener("click", () => {
            acctPop.hidden = true;
            if (!active) post({ t: "do", what: "team_switch", team_id: teamId });
          });
          ws.appendChild(b);
        };
        mkWs("Personal", S.boot.plan || "", !curTeam, null);
        for (const t of teams) {
          mkWs(t.name, t.role ? t.role.toLowerCase() : "team", !!(curTeam && curTeam.id === t.id), t.id);
        }
        acctPop.appendChild(ws);
      }
      addBtn("Team & workspaces", "", "", () => { $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("team"); });
    }
    addBtn("Subscriptions", "", "", () => { $("open-settings").click(); if (typeof showSettingsPage === "function") showSettingsPage("subscriptions"); });
    addBtn("Settings", "Ctrl ,", "", () => $("open-settings").click());
    addBtn("Command palette", "Ctrl K", "", () => openPalette());
    addBtn("Keyboard shortcuts", "Ctrl /", "", () => openShortcutsModal());
    addBtn("Workspace inspector", "Ctrl Shift D", "", () => toggleInspector());
    if (isSignedIn) {
      addBtn("Sign out", "", "bad", () => {
        dialog("Sign out of LS Code", (b) => b.appendChild(el("p", "d", "Sign out on this computer? You can keep working in local mode, and saved conversations stay in your local folder.")), [
          ["Sign out", "bad", () => { closeDialog(); post({ t: "signout" }); }],
        ]);
      });
    }
  }
  function setAcctPopOpen(open) {
    if (open) drawAcctPop();
    acctPop.hidden = !open;
    if ($("account")) $("account").setAttribute("aria-expanded", String(!!open));
  }
  if ($("account")) {
    $("account").addEventListener("click", (e) => {
      e.stopPropagation();
      setAcctPopOpen(acctPop.hidden);
    });
    $("account").addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        e.stopPropagation();
        setAcctPopOpen(acctPop.hidden);
      }
    });
  }
  document.addEventListener("mousedown", (e) => {
    if (!acctPop.hidden && !acctPop.contains(e.target) && e.target !== $("account") && !$("account")?.contains(e.target)) setAcctPopOpen(false);
    const up = $("usage-pop");
    if (up && !up.hidden && !up.contains(e.target) && e.target !== $("usage") && !$("usage")?.contains(e.target)) up.hidden = true;
  });

  // ========================================================================
  // 2. LIVE GIT STATUS, WORKSPACE STRIP & INSPECTOR DRAWER
  // ========================================================================
  let gitTimer = null;
  function refreshGit(immediate) {
    clearTimeout(gitTimer);
    if (!S.boot || !(S.boot.ready || S.boot.signedIn)) return;
    const wait = immediate ? 0 : Math.max(280, 1200 - (Date.now() - ST._gitRefreshAt));
    gitTimer = setTimeout(() => {
      ST._gitRefreshAt = Date.now();
      post({ t: "git_info" });
    }, wait);
  }

  function drawTopWorkspace() {
    const gitBtn = $("ws-git");
    const cpBtn = $("ws-cp");
    const wGit = $("welcome-git");
    if (gitBtn) {
      if (ST.git && ST.git.is_repo) {
        gitBtn.hidden = false;
        $("ws-branch").textContent = ST.git.branch || "HEAD";
        const stat = $("ws-stat");
        stat.textContent = "";
        const n = (ST.git.files || []).length;
        if (n > 0) {
          stat.appendChild(el("span", "cnt", `${n}`));
          if (ST.git.added > 0) stat.appendChild(el("span", "add", `+${ST.git.added}`));
          if (ST.git.removed > 0) stat.appendChild(el("span", "del", `−${ST.git.removed}`));
        }
        gitBtn.classList.toggle("active", ST.insOpen && ST.insTab === "changes");
        if (wGit) {
          const dirty = n > 0 ? ` · ${n} changed` : " · clean";
          wGit.textContent = `${ST.git.branch || "git"}${dirty}`;
        }
      } else {
        gitBtn.hidden = true;
        if (wGit) wGit.textContent = "";
      }
    }
    const cps = S.checkpoints || [];
    if (cpBtn) {
      cpBtn.hidden = cps.length === 0;
      $("ws-cp-n").textContent = `${cps.length}`;
      cpBtn.classList.toggle("active", ST.insOpen && ST.insTab === "checkpoints");
    }
    const cn = $("ins-changes-n");
    if (cn) cn.textContent = ST.git && ST.git.files && ST.git.files.length ? String(ST.git.files.length) : "";
    const cpn = $("ins-cp-n");
    if (cpn) cpn.textContent = cps.length ? String(cps.length) : "";
    if ($("ws-inspector-btn")) $("ws-inspector-btn").setAttribute("aria-expanded", String(ST.insOpen));
  }

  function openInspector(tab) {
    if (window.channelsPage?.state?.open) window.channelsPage.show(false);
    if (window.crewPage?.state?.open) window.crewPage.show(false);
    if (window.marketplacePage?.state?.open) window.marketplacePage.show(false);
    if (tab) ST.insTab = tab;
    const wasOpen = ST.insOpen;
    ST.insOpen = true;
    const ins = $("inspector");
    if (ins) {
      const savedW = lsGet("studio_ins_w", 0);
      if (savedW >= 300 && savedW <= 760) ins.style.width = Math.min(savedW, Math.floor(window.innerWidth * 0.52)) + "px";
      ins.hidden = false;
    }
    // At 980px and below the drawer floats above the composer and the top bar (studio.css), so a menu or popover
    // still open there would end up under it: put them away, as a click outside them does.
    if (window.matchMedia("(max-width: 980px)").matches) closeCoveredPops();
    // Auto-collapse sidebar on medium viewports so the conversation & composer stay spacious.
    if (!wasOpen && window.innerWidth < 1260 && window.innerWidth > 860 && !$("shell").classList.contains("side-collapsed")) {
      ST.autoCollapsedSide = true;
      $("shell").classList.add("side-collapsed");
    }
    syncInspectorTabs();
    if (ST.insTab === "changes") refreshGit(true);
    else if (ST.insTab === "files") requestFiles(ST.fileQuery);
    drawInspector();
    drawTopWorkspace();
  }
  function closeInspector() {
    ST.insOpen = false;
    if ($("inspector")) $("inspector").hidden = true;
    if (ST.autoCollapsedSide) {
      ST.autoCollapsedSide = false;
      if (!lsGet("studio_side_collapsed", false)) $("shell").classList.remove("side-collapsed");
    }
    drawTopWorkspace();
  }
  function toggleInspector(tab) {
    if (ST.insOpen && (!tab || ST.insTab === tab)) closeInspector();
    else openInspector(tab || ST.insTab);
  }
  // The composer's and the top bar's menus and popovers (model, mode, tools, folder, More, usage, / commands, @ files).
  // Focus that was inside one goes back to the button that opened it (WAI-ARIA APG Menu Button), not to <body>.
  function closeCoveredPops() {
    const had = document.activeElement;
    const pop = had && had.closest ? had.closest(".menu, #usage-pop") : null;
    if (typeof closeMenus === "function") closeMenus();
    if (typeof closeSlash === "function") closeSlash();
    closeMention();
    if ($("usage-pop")) $("usage-pop").hidden = true;
    if (pop) {
      const opener = pop.id === "usage-pop" ? $("usage") : pop.parentElement && pop.parentElement.querySelector(".select-btn");
      if (opener) opener.focus({ preventScroll: true });
    }
  }
  function syncInspectorTabs() {
    document.querySelectorAll("#inspector .ins-tab").forEach((b) => {
      const on = b.dataset.tab === ST.insTab;
      b.classList.toggle("on", on);
      b.setAttribute("aria-selected", String(on));
    });
  }

  if ($("ws-git")) $("ws-git").addEventListener("click", () => toggleInspector("changes"));
  if ($("ws-cp")) $("ws-cp").addEventListener("click", () => toggleInspector("checkpoints"));
  if ($("ws-inspector-btn")) $("ws-inspector-btn").addEventListener("click", () => toggleInspector());
  if ($("ins-close")) $("ins-close").addEventListener("click", () => closeInspector());
  if ($("ins-refresh")) {
    $("ins-refresh").addEventListener("click", () => {
      if (ST.insTab === "changes") { refreshGit(true); if (ST.diffPath) post({ t: "git_diff", path: ST.diffPath, scope: ST.diffScope }); }
      else if (ST.insTab === "files") { requestFiles(ST.fileQuery); if (ST.preview && ST.preview.path) { post({ t: "file_read", path: ST.preview.path, ...(ST.preview.line ? { line: ST.preview.line } : {}) }); post({ t: "file_outline", path: ST.preview.path }); } }
      else if (ST.insTab === "lsp") { post({ t: "lsp_snapshot", q: ST.lspQuery || "" }); }
      else drawInspector();
    });
  }
  document.querySelectorAll("#inspector .ins-tab").forEach((b) => {
    b.addEventListener("click", () => openInspector(b.dataset.tab));
  });

  // Resizable inspector handle
  const resizer = $("inspector-resize");
  if (resizer) {
    resizer.addEventListener("mousedown", (e) => {
      e.preventDefault();
      const startX = e.clientX;
      const ins = $("inspector");
      const startW = ins.getBoundingClientRect().width;
      const move = (ev) => {
        const w = Math.max(300, Math.min(Math.floor(window.innerWidth * 0.64), startW + (startX - ev.clientX)));
        ins.style.width = w + "px";
      };
      const up = () => {
        window.removeEventListener("mousemove", move);
        window.removeEventListener("mouseup", up);
        lsSet("studio_ins_w", Math.round(ins.getBoundingClientRect().width));
      };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
    });
  }

  // Computes inline character/word diff highlights for a paired del+add line.
  function wordDiffPair(oldStr, newStr) {
    if (!oldStr || !newStr || oldStr === newStr || oldStr.length > 600 || newStr.length > 600) return null;
    let pre = 0;
    const minLen = Math.min(oldStr.length, newStr.length);
    while (pre < minLen && oldStr.charCodeAt(pre) === newStr.charCodeAt(pre)) pre++;
    let suf = 0;
    while (
      suf < minLen - pre &&
      oldStr.charCodeAt(oldStr.length - 1 - suf) === newStr.charCodeAt(newStr.length - 1 - suf)
    ) suf++;
    // Skip noisy highlights when lines share virtually nothing.
    if (pre + suf < 2 || (pre + suf) * 4 < minLen) return null;
    const oldMid = oldStr.slice(pre, oldStr.length - suf);
    const newMid = newStr.slice(pre, newStr.length - suf);
    const tail = suf ? oldStr.slice(oldStr.length - suf) : "";
    const head = oldStr.slice(0, pre);
    return {
      delHtml: `${esc(head)}${oldMid ? `<mark class="dw-del">${esc(oldMid)}</mark>` : ""}${esc(tail)}`,
      addHtml: `${esc(head)}${newMid ? `<mark class="dw-add">${esc(newMid)}</mark>` : ""}${esc(tail)}`,
    };
  }

  function renderUnifiedDiff(diffText, ext) {
    const table = el("table", "diff-table");
    const tb = document.createElement("tbody");
    let oldN = 0, newN = 0;
    // readDiff (app.js) knows where each hunk starts and ends: only a heading outside a hunk is left out, so a
    // removed "-- note" or an added "++i" is shown and counted, and a line of neither file gets no number.
    const parsed = [];
    for (const item of readDiff(diffText)) {
      if (item.kind === "file" || (item.kind === "meta" && (item.line.startsWith("diff --git") || item.line.startsWith("index ")))) continue;
      parsed.push(item);
    }
    // Pair consecutive del-block + add-block lines for word-level highlight spans.
    const wordHtml = new Map();
    for (let i = 0; i < parsed.length; ) {
      if (parsed[i].kind !== "del") { i++; continue; }
      const dStart = i;
      while (i < parsed.length && parsed[i].kind === "del") i++;
      const aStart = i;
      while (i < parsed.length && parsed[i].kind === "add") i++;
      const dLen = aStart - dStart, aLen = i - aStart;
      if (dLen > 0 && aLen > 0 && dLen === aLen && dLen <= 12) {
        for (let k = 0; k < dLen; k++) {
          const wd = wordDiffPair(parsed[dStart + k].line.slice(1), parsed[aStart + k].line.slice(1));
          if (wd) {
            wordHtml.set(dStart + k, wd.delHtml);
            wordHtml.set(aStart + k, wd.addHtml);
          }
        }
      }
    }
    let hunkIdx = 0;
    for (let idx = 0; idx < parsed.length; idx++) {
      const { line: raw, kind } = parsed[idx];
      const tr = document.createElement("tr");
      if (kind === "hunk") {
        const m = raw.match(/@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
        if (m) { oldN = +m[1]; newN = +m[2]; }
        tr.className = "diff-row hunk";
        tr.dataset.hunk = String(hunkIdx++);
        tr.append(el("td", "diff-ln", "…"), el("td", "diff-ln", "…"), el("td", "diff-txt", raw));
      } else if (kind === "add") {
        tr.className = "diff-row add";
        const txt = el("td", "diff-txt");
        txt.innerHTML = "+" + (wordHtml.has(idx) ? wordHtml.get(idx) : (window.highlight ? window.highlight(raw.slice(1), ext) : esc(raw.slice(1))));
        tr.append(el("td", "diff-ln", ""), el("td", "diff-ln", String(newN++)), txt);
      } else if (kind === "del") {
        tr.className = "diff-row del";
        const txt = el("td", "diff-txt");
        txt.innerHTML = "−" + (wordHtml.has(idx) ? wordHtml.get(idx) : (window.highlight ? window.highlight(raw.slice(1), ext) : esc(raw.slice(1))));
        tr.append(el("td", "diff-ln", String(oldN++)), el("td", "diff-ln", ""), txt);
      } else {
        tr.className = "diff-row";
        const body = raw.startsWith(" ") ? raw.slice(1) : raw;
        const txt = el("td", "diff-txt");
        txt.innerHTML = " " + (window.highlight ? window.highlight(body, ext) : esc(body));
        const numbered = kind === "ctx";
        tr.append(el("td", "diff-ln", numbered && oldN ? String(oldN++) : ""), el("td", "diff-ln", numbered && newN ? String(newN++) : ""), txt);
      }
      tb.appendChild(tr);
    }
    table.appendChild(tb);
    return table;
  }

  function renderSplitDiff(diffText, ext) {
    const left = [], right = [];
    let oldN = 0, newN = 0;
    for (const { line: raw, kind } of readDiff(diffText)) {
      if (kind === "file" || (kind === "meta" && (raw.startsWith("diff --git") || raw.startsWith("index ")))) continue;
      if (kind === "hunk") {
        while (left.length < right.length) left.push(["", "", ""]);
        while (right.length < left.length) right.push(["", "", ""]);
        const m = raw.match(/@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
        if (m) { oldN = +m[1]; newN = +m[2]; }
        left.push(["hunk", "…", raw]);
        right.push(["hunk", "", ""]);
      } else if (kind === "del") {
        left.push(["del", String(oldN++), raw.slice(1)]);
      } else if (kind === "add") {
        right.push(["add", String(newN++), raw.slice(1)]);
      } else {
        while (left.length < right.length) left.push(["", "", ""]);
        while (right.length < left.length) right.push(["", "", ""]);
        const b = raw.startsWith(" ") ? raw.slice(1) : raw;
        const numbered = kind === "ctx";
        left.push(["", numbered && oldN ? String(oldN++) : "", b]);
        right.push(["", numbered && newN ? String(newN++) : "", b]);
      }
    }
    while (left.length < right.length) left.push(["", "", ""]);
    while (right.length < left.length) right.push(["", "", ""]);
    const t = el("table", "diff-table split");
    const tb = document.createElement("tbody");
    let hunkIdx = 0;
    for (let i = 0; i < left.length; i++) {
      const [lc, lln, lb] = left[i];
      const [rc, rln, rb] = right[i];
      const tr = el("tr", "diff-row");
      if (lc === "hunk") {
        tr.dataset.hunk = String(hunkIdx++);
        const td = el("td", "diff-txt hunk", lb);
        td.colSpan = 4;
        tr.appendChild(td);
      } else {
        const wd = (lc === "del" && rc === "add") ? wordDiffPair(lb, rb) : null;
        const ltd = el("td", `diff-txt${lc ? " " + lc : ""}`);
        ltd.innerHTML = wd ? wd.delHtml : (lb ? (window.highlight ? window.highlight(lb, ext) : esc(lb)) : "");
        const rtd = el("td", `diff-txt${rc ? " " + rc : ""}`);
        rtd.innerHTML = wd ? wd.addHtml : (rb ? (window.highlight ? window.highlight(rb, ext) : esc(rb)) : "");
        tr.append(el("td", `diff-ln${lc ? " " + lc : ""}`, lln), ltd, el("td", `diff-ln split-div${rc ? " " + rc : ""}`, rln), rtd);
      }
      tb.appendChild(tr);
    }
    t.appendChild(tb);
    return t;
  }

  function extOf(path) {
    const m = String(path || "").match(/\.([A-Za-z0-9]+)$/);
    return m ? m[1].toLowerCase() : "";
  }

  function openDiffFor(path, scope) {
    if (scope) ST.diffScope = scope;
    ST.diffPath = path;
    ST.diffData = null;
    ST.diffHunkAt = -1;
    post({ t: "git_diff", path, scope: ST.diffScope });
    drawInspector();
  }

  function openFilePreview(path, line) {
    ST.insTab = "files";
    ST.preview = { path, loading: true, line: line || null };
    ST.fileOutline = null;
    openInspector("files");
    post({ t: "file_read", path, ...(line ? { line } : {}) });
    post({ t: "file_outline", path });
  }

  function requestFiles(q) {
    ST.fileQuery = q || "";
    const seq = ++ST.reqSeq;
    ST.fileSearchSeq = seq;
    post({ t: "files_search", q: ST.fileQuery, limit: 80, seq });
  }

  function renderInspectorFilesList(body) {
    const list = body.querySelector(":scope > .ins-list");
    const badge = body.querySelector(":scope > .ins-toolbar > .ins-badge");
    if (badge) badge.textContent = ST.fileTotal ? `${ST.fileTotal}` : "";
    if (!list) return false;
    const keepTop = list.scrollTop;
    list.style.maxHeight = ST.preview ? "34%" : "none";
    list.textContent = "";
    if (!ST.fileList.length) {
      list.appendChild(el("div", "ins-empty", ST.fileQuery ? "No matching files." : "Loading project files…"));
    } else {
      const frag = document.createDocumentFragment();
      for (const f of ST.fileList) {
        const b = el("button", "ins-file" + (ST.preview && ST.preview.path === f.path ? " on" : ""));
        b.dataset.path = f.path;
        const p = el("span", "ins-path");
        p.append(document.createTextNode(f.name));
        if (f.dir) p.appendChild(el("span", "ins-dir", f.dir));
        b.appendChild(p);
        b.addEventListener("click", () => openFilePreview(f.path));
        frag.appendChild(b);
      }
      list.appendChild(frag);
    }
    list.scrollTop = keepTop;
    return true;
  }

  function renderInspectorFilePreview(body) {
    const existing = body.querySelector(":scope > .ins-pane");
    const list = body.querySelector(":scope > .ins-list");
    if (list) {
      list.style.maxHeight = ST.preview ? "34%" : "none";
      const activePath = ST.preview ? ST.preview.path : "";
      list.querySelectorAll(".ins-file").forEach((b) => b.classList.toggle("on", b.dataset.path === activePath));
    }
    if (!ST.preview) {
      if (existing) existing.remove();
      ST._insPreviewSig = "";
      return;
    }
    const p = ST.preview;
    const outlineSig = (ST.fileOutline && ST.fileOutline.path === p.path && Array.isArray(ST.fileOutline.symbols)) ? ST.fileOutline.symbols.length : -1;
    const startLine = Math.max(1, Number(p.start_line) || 1);
    const prevSig = `${p.path}|${p.loading ? 1 : 0}|${p.error || ""}|${p.binary ? 1 : 0}|${p.size || 0}|${p.line || ""}|${startLine}|${p.windowed ? 1 : 0}|${p.truncated ? 1 : 0}|${outlineSig}|${(p.content || "").length}`;
    if (existing && ST._insPreviewSig === prevSig) return;
    ST._insPreviewSig = prevSig;

    const keepScroll = existing && existing.dataset.path === p.path ? (existing.querySelector(".ins-diff-scroll")?.scrollTop || 0) : 0;
    const pane = el("div", "ins-pane");
    pane.dataset.path = p.path || "";
    const ph = el("div", "ins-pane-head");
    const pathEl = el("span", "ins-pane-path", p.path);
    pathEl.title = p.path || "";
    ph.appendChild(pathEl);
    const acts = el("div", "ins-pane-acts");
    const mentionB = el("button", "ins-btn", "@Mention");
    mentionB.type = "button";
    mentionB.addEventListener("click", () => insertMention(p.path));
    const openB = el("button", "ins-btn", "Open");
    openB.type = "button";
    openB.addEventListener("click", () => post({ t: "open_path", path: p.path }));
    const closeB = el("button", "ins-btn", "×");
    closeB.type = "button";
    closeB.setAttribute("aria-label", "Close file preview");
    closeB.addEventListener("click", () => { ST.preview = null; renderInspectorFilePreview(body); });
    acts.append(mentionB, openB, closeB);
    ph.appendChild(acts);
    pane.appendChild(ph);
    // Compact clickable Symbol Outline bar when structural symbols exist for this file.
    if (ST.fileOutline && ST.fileOutline.path === p.path && Array.isArray(ST.fileOutline.symbols) && ST.fileOutline.symbols.length) {
      const ob = el("div", "ins-outline");
      for (const s of ST.fileOutline.symbols.slice(0, 40)) {
        const chip = el("button", "ins-sym-chip");
        chip.type = "button";
        chip.title = `${s.kind} ${s.name} (line ${s.line})`;
        chip.append(el("span", "sym-k", s.kind), el("span", "sym-n", s.name));
        chip.addEventListener("click", () => {
          const row = pane.querySelector(`.diff-table tbody tr[data-line="${s.line}"]`);
          if (row) {
            pane.querySelectorAll(".diff-row.hi").forEach((r) => r.classList.remove("hi"));
            row.classList.add("hi");
            row.scrollIntoView({ block: "center", behavior: "smooth" });
          } else {
            openFilePreview(p.path, s.line);
          }
        });
        ob.appendChild(chip);
      }
      pane.appendChild(ob);
    }
    const sc = el("div", "ins-diff-scroll");
    if (p.loading) sc.appendChild(el("div", "ins-empty", "Loading file…"));
    else if (p.error) sc.appendChild(el("div", "ins-empty", p.error));
    else if (p.binary) sc.appendChild(el("div", "ins-empty", `Binary file (${Math.round((p.size || 0) / 1024)} KB).`));
    else {
      const content = String(p.content || "");
      const ext = p.ext || extOf(p.path);
      const rawLines = content.split("\n");
      if (rawLines.length > 1 && rawLines[rawLines.length - 1] === "") rawLines.pop();
      if (p.windowed || p.truncated) {
        const endLine = startLine + rawLines.length - 1;
        const totalTxt = p.total_lines ? ` of ${p.total_lines}` : "";
        const msg = p.windowed
          ? `Showing lines ${startLine}–${endLine}${totalTxt}${p.line ? ` (around line ${p.line})` : ""} · Click any line number to @mention`
          : `Showing first ${rawLines.length} lines (${Math.round((p.size || 0) / 1024)} KB file) · Click Open for full file`;
        sc.appendChild(el("div", "ins-trunc-banner", msg));
      }
      const relTarget = p.line ? Math.max(0, p.line - startLine + 1) : 0;
      const maxInitial = relTarget ? Math.max(1000, relTarget + 200) : 1000;
      const renderLines = (limit) => {
        sc.querySelectorAll("table.diff-table, button.code-expand").forEach((x) => x.remove());
        const slice = rawLines.slice(0, limit);
        const joined = slice.join("\n");
        const hlLines = window.highlight ? splitHighlightedLines(window.highlight(joined, ext)) : slice.map((l) => esc(l));
        const t = el("table", "diff-table");
        const tb2 = document.createElement("tbody");
        let targetRow = null;
        for (let idx = 0; idx < slice.length; idx++) {
          const n = startLine + idx;
          const tr = el("tr", p.line === n ? "diff-row hi" : "diff-row");
          tr.dataset.line = String(n);
          if (p.line === n) targetRow = tr;
          const lnTd = el("td", "diff-ln clickable", String(n));
          lnTd.title = `Click to insert @${p.path}:${n} · Shift+click for line range`;
          lnTd.addEventListener("click", (ev) => {
            if (ev.shiftKey && ST._lastPreviewClick && ST._lastPreviewClick.path === p.path) {
              const lo = Math.min(ST._lastPreviewClick.line, n);
              const hi = Math.max(ST._lastPreviewClick.line, n);
              insertMention(lo === hi ? `${p.path}:${lo}` : `${p.path}:${lo}-${hi}`);
            } else {
              ST._lastPreviewClick = { path: p.path, line: n };
              insertMention(`${p.path}:${n}`);
            }
          });
          const td = el("td", "diff-txt");
          td.innerHTML = hlLines[idx] ?? "";
          tr.append(lnTd, td);
          tb2.appendChild(tr);
        }
        t.appendChild(tb2);
        sc.appendChild(t);
        if (rawLines.length > limit) {
          const more = el("button", "code-expand", `Show all ${rawLines.length} loaded lines`);
          more.addEventListener("click", () => renderLines(rawLines.length));
          sc.appendChild(more);
        }
        if (targetRow) requestAnimationFrame(() => targetRow.scrollIntoView({ block: "center" }));
      };
      renderLines(Math.min(rawLines.length, maxInitial));
    }
    pane.appendChild(sc);
    if (existing) existing.replaceWith(pane);
    else body.appendChild(pane);
    if (keepScroll && !p.line) sc.scrollTop = keepScroll;
  }

  function gitSigOf(g) {
    if (!g) return "null";
    if (!g.is_repo) return "norepo";
    return `${g.branch || ""}|${g.ahead || 0}|${g.behind || 0}|${g.added || 0}|${g.removed || 0}|` + (g.files || []).map((f) => `${f.path}:${f.status}:${f.staged ? 1 : 0}:${f.unstaged ? 1 : 0}:${f.added || 0}:${f.removed || 0}:${f.staged_added || 0}:${f.unstaged_added || 0}`).join(",");
  }

  // Keep the proof independently of Git refreshes and never execute a command
  // supplied by a message. The engine owns the rerun plan.
  let checks = [], expandedCheck = "", checkOpen = false;
  window.updateChecks = (rows) => {
    checks = Array.isArray(rows) ? rows : [];
    if (!checks.length) { expandedCheck = ""; checkOpen = false; }
    if (ST.insOpen && ST.insTab === "changes") drawInspector(true);
  };
  function checkPanel() {
    const panel = el("details", "check-panel");
    panel.open = checkOpen;
    panel.addEventListener("toggle", () => { if (panel.isConnected) checkOpen = panel.open; });
    const unresolved = checks.filter(r => r.status !== "passed");
    const label = !checks.length ? "No verification recorded" : unresolved.length ?
      unresolved.length + " of " + checks.length + " checks unresolved" : checks.length + " checks passed";
    const header = el("summary", unresolved.length ? "check-warning" : "", label);
    panel.append(header);
    if (!checks.length) return panel;
    const action = (text, fn) => {
      const b = el("button", "ins-btn", text);
      b.type = "button";
      b.addEventListener("click", fn);
      return b;
    };
    const check = checks.find(r => r.id === expandedCheck);
    if (!check) {
      for (const row of [...unresolved, ...checks.filter(r => r.status === "passed")]) {
        const b = action(row.status + " · " + (row.cwd || ".") + " · " + row.command, () => {
          expandedCheck = row.id; checkOpen = true;
          const file = row.files.find(p => ST.git?.files?.some(f => f.path === p));
          if (file) openDiffFor(file);
          drawInspector(true);
          $("ins-body").querySelector(".check-back")?.focus();
        });
        b.dataset.check = row.id;
        b.classList.add("check-row");
        panel.append(b);
      }
    } else {
      const back = action("Back to changes", () => {
        expandedCheck = "";
        drawInspector(true);
        [...$("ins-body").querySelectorAll(".check-row")].find(b => b.dataset.check === check.id)?.focus();
      });
      back.classList.add("check-back");
      const proof = el("pre", "", check.command + "\n" + check.status + " · " + (check.cwd || ".") +
        " · revision " + check.revision + (check.previous ? " · last pass " + check.previous : "") +
      (check.changed?.length ? "\nChanged since the last pass\n" + check.changed.join("\n") : "") + "\n" + check.detail);
      panel.append(back, action("Copy command", () => navigator.clipboard.writeText(check.command)
        .then(() => toast("Command copied")).catch(() => toast("Select the command to copy it."))), proof);
      for (const p of check.files) panel.append(action(p, () => openDiffFor(p)));
    }
    panel.append(action("Rerun affected checks", () => {
      if (S.busy) return toast("Wait for the current task to finish.");
      post({ t: "cmd", cmd: { Check: "--affected" } });
    }));
    return panel;
  }

  function drawInspector(force) {
    if (!ST.insOpen) return;
    const body = $("ins-body");
    if (!body) return;

    if (ST.insTab === "changes") {
      const files = (ST.git && ST.git.is_repo && ST.git.files) || [];
      if (ST.git && ST.git.is_repo && files.length && (!ST.diffPath || !files.some((f) => f.path === ST.diffPath))) {
        ST.diffPath = files[0].path;
        ST.diffData = null;
        post({ t: "git_diff", path: ST.diffPath, scope: ST.diffScope });
      } else if (!files.length) {
        ST.diffPath = null;
        ST.diffData = null;
      }
      const d = ST.diffData;
      const sig = `${gitSigOf(ST.git)}||${ST.diffPath || ""}|${ST.diffScope}|${ST.diffSplit ? 1 : 0}|${ST.committing ? 1 : 0}|${d ? (d.binary ? "B" : d.error ? "E:" + d.error : (d.truncated ? "T" : "") + "D:" + (d.diff || "").length + ":" + (d.diff || "").slice(0, 64) + ":" + (d.diff || "").slice(-64)) : "L"}`;
      if (!force && ST._insTab === "changes" && ST._insGitSig === sig) return;
      const prevCommitInp = body.querySelector(".git-commit-input");
      const commitHadFocus = !!(prevCommitInp && document.activeElement === prevCommitInp);
      const commitSelStart = commitHadFocus ? prevCommitInp.selectionStart : null;
      const commitSelEnd = commitHadFocus ? prevCommitInp.selectionEnd : null;
      const prevListTop = ST._insTab === "changes" ? (body.querySelector(".ins-list")?.scrollTop || 0) : 0;
      const prevDiffTop = (ST._insTab === "changes" && ST._lastDiffPath === ST.diffPath) ? (body.querySelector(".ins-diff-scroll")?.scrollTop || 0) : 0;
      ST._insTab = "changes";
      ST._insGitSig = sig;
      ST._lastDiffPath = ST.diffPath;
      const oldCheck = body.querySelector(".check-panel");
      const focused = oldCheck?.contains(document.activeElement);
      const index = focused ? [...oldCheck.querySelectorAll("button, summary")].indexOf(document.activeElement) : -1;
      const panel = checkPanel();
      body.replaceChildren(panel);
      panel.scrollTop = oldCheck?.scrollTop || 0;
      if (focused) panel.querySelectorAll("button, summary")[index]?.focus({preventScroll:true});

      if (!ST.git || !ST.git.is_repo) {
        body.appendChild(el("div", "ins-empty", "This folder is not a git repository."));
        return;
      }
      const tb = el("div", "ins-toolbar");
      const branchWrap = el("span", "ins-path");
      branchWrap.append(document.createTextNode(`${ST.git.branch || "HEAD"} · ${files.length} changed file${files.length === 1 ? "" : "s"}`));
      if (ST.git.ahead > 0 || ST.git.behind > 0) {
        const sync = el("span", "git-sync");
        const parts = [];
        if (ST.git.ahead > 0) parts.push(`↑${ST.git.ahead}`);
        if (ST.git.behind > 0) parts.push(`↓${ST.git.behind}`);
        sync.textContent = parts.join(" ");
        sync.title = `${ST.git.ahead || 0} ahead, ${ST.git.behind || 0} behind upstream`;
        branchWrap.appendChild(sync);
      }
      tb.appendChild(branchWrap);
      if (files.length) {
        const revBtn = el("button", "ins-btn", "Ask AI to review");
        revBtn.type = "button";
        revBtn.addEventListener("click", () => {
          if (S.busy) return toast("Wait for the current task to finish first.");
          userMessage("/review", false);
          S.own.push("/review");
          post({ t: "cmd", cmd: { Submit: "/review" } });
        });
        tb.appendChild(revBtn);
      }
      body.appendChild(tb);
      if (!files.length) {
        body.appendChild(el("div", "ins-empty", "Working tree is clean. File edits made by LS Code will appear here live."));
        return;
      }

      const stagedFiles = files.filter((f) => f.staged);
      const unstagedFiles = files.filter((f) => f.unstaged !== undefined ? f.unstaged : !f.staged);

      // Compact Git Commit bar
      const commitBox = el("div", "git-commit-box");
      const commitInp = el("input", "git-commit-input");
      commitInp.type = "text";
      commitInp.placeholder = stagedFiles.length ? `Commit ${stagedFiles.length} staged file${stagedFiles.length === 1 ? "" : "s"}…` : "Stage files below, then write a commit message…";
      commitInp.setAttribute("aria-label", "Git commit message");
      commitInp.value = ST.commitMsg || "";
      const commitBtn = el("button", "ins-btn primary git-commit-btn", ST.committing ? "Committing…" : stagedFiles.length ? `Commit (${stagedFiles.length})` : "Commit");
      commitBtn.type = "button";
      const syncCommitBtn = () => {
        commitBtn.disabled = ST.committing || stagedFiles.length === 0 || !ST.commitMsg.trim();
      };
      syncCommitBtn();
      const doCommit = () => {
        if (commitBtn.disabled) return;
        ST.committing = true;
        syncCommitBtn();
        post({ t: "git_commit", message: ST.commitMsg.trim() });
      };
      commitInp.addEventListener("input", () => { ST.commitMsg = commitInp.value; syncCommitBtn(); });
      commitInp.addEventListener("keydown", (e) => {
        if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); doCommit(); }
      });
      commitBtn.addEventListener("click", doCommit);
      commitBox.append(commitInp, commitBtn);
      body.appendChild(commitBox);
      if (commitHadFocus) {
        commitInp.focus({ preventScroll: true });
        if (commitSelStart !== null && commitSelEnd !== null) commitInp.setSelectionRange(commitSelStart, commitSelEnd);
      }

      const list = el("div", "ins-list");
      list.style.maxHeight = ST.diffPath ? "34%" : "none";
      list.style.overflowY = "auto";

      const confirmDiscardFile = (f) => {
        const target = f.path;
        if (f.status === "U") {
          dialog("Delete untracked file", (mb) => mb.appendChild(el("p", "d", `Permanently delete untracked file ${target}? This cannot be undone with git.`)), [
            ["Delete file", "bad", () => { closeDialog(); if (ST.diffPath === target) { ST.diffPath = null; ST.diffData = null; } post({ t: "git_discard_untracked", path: target }); }],
          ]);
        } else if (f.status === "A") {
          post({ t: "git_unstage", path: target });
        } else {
          dialog("Revert uncommitted changes", (mb) => mb.appendChild(el("p", "d", `Discard all uncommitted edits to ${target} and restore HEAD?`)), [
            ["Revert file", "bad", () => { closeDialog(); if (ST.diffPath === target) { ST.diffPath = null; ST.diffData = null; } post({ t: "git_revert", path: target }); }],
          ]);
        }
      };

      const appendGroup = (title, groupFiles, isStagedGroup) => {
        if (!groupFiles.length) return;
        const gh = el("div", "git-group-head");
        gh.appendChild(el("span", "git-group-title", `${title} (${groupFiles.length})`));
        const allBtn = el("button", "git-mini-btn", isStagedGroup ? "Unstage all" : "Stage all");
        allBtn.type = "button";
        allBtn.addEventListener("click", () => post({ t: isStagedGroup ? "git_unstage" : "git_stage" }));
        gh.appendChild(allBtn);
        list.appendChild(gh);

        for (const f of groupFiles) {
          const isSelected = ST.diffPath === f.path && (isStagedGroup ? ST.diffScope !== "unstaged" : ST.diffScope !== "staged");
          const row = el("div", "ins-file-row" + (isSelected ? " on" : ""));
          const btn = el("button", "ins-file");
          btn.type = "button";
          btn.append(el("span", `st-tag st-${f.status}`, f.status));
          const name = f.path.split("/").pop();
          const dir = f.path.includes("/") ? f.path.slice(0, f.path.lastIndexOf("/")) : "";
          const p = el("span", "ins-path");
          p.append(document.createTextNode(name));
          if (dir) p.appendChild(el("span", "ins-dir", dir));
          btn.appendChild(p);
          const a = isStagedGroup ? (f.staged_added ?? f.added ?? 0) : (f.unstaged_added ?? f.added ?? 0);
          const r = isStagedGroup ? (f.staged_removed ?? f.removed ?? 0) : (f.unstaged_removed ?? f.removed ?? 0);
          const st = el("span", "ws-stat");
          if (a) st.appendChild(el("span", "add", `+${a}`));
          if (r) st.appendChild(el("span", "del", `−${r}`));
          btn.appendChild(st);
          btn.addEventListener("click", () => {
            const wantScope = (f.staged && f.unstaged) ? (isStagedGroup ? "staged" : "unstaged") : (isStagedGroup ? "staged" : "all");
            openDiffFor(f.path, wantScope);
          });
          const acts = el("div", "ins-file-acts");
          if (isStagedGroup) {
            const unB = el("button", "ins-act-btn", "−");
            unB.type = "button";
            unB.title = `Unstage ${f.path}`;
            unB.setAttribute("aria-label", `Unstage ${f.path}`);
            unB.addEventListener("click", (e) => { e.stopPropagation(); post({ t: "git_unstage", path: f.path }); });
            acts.appendChild(unB);
          } else {
            const stB = el("button", "ins-act-btn", "+");
            stB.type = "button";
            stB.title = `Stage ${f.path}`;
            stB.setAttribute("aria-label", `Stage ${f.path}`);
            stB.addEventListener("click", (e) => { e.stopPropagation(); post({ t: "git_stage", path: f.path }); });
            const revB = el("button", "ins-act-btn danger", "↩");
            revB.type = "button";
            revB.title = f.status === "U" ? `Delete untracked ${f.path}` : `Revert ${f.path}`;
            revB.setAttribute("aria-label", revB.title);
            revB.addEventListener("click", (e) => { e.stopPropagation(); confirmDiscardFile(f); });
            acts.append(stB, revB);
          }
          row.append(btn, acts);
          list.appendChild(row);
        }
      };

      appendGroup("Staged", stagedFiles, true);
      appendGroup("Changes", unstagedFiles, false);
      body.appendChild(list);
      if (prevListTop) list.scrollTop = prevListTop;

      if (ST.diffPath) {
        const activeFile = files.find((f) => f.path === ST.diffPath);
        const isUntracked = activeFile && activeFile.status === "U";
        const isNewStaged = activeFile && activeFile.status === "A";
        const pane = el("div", "ins-pane");
        const ph = el("div", "ins-pane-head");
        const pathEl = el("span", "ins-pane-path", ST.diffPath);
        pathEl.title = ST.diffPath;
        ph.appendChild(pathEl);

        const acts = el("div", "ins-pane-acts");
        // Scope toggle pill (All | Staged | Unstaged)
        const scopeSeg = el("div", "git-scope-seg");
        scopeSeg.setAttribute("role", "group");
        scopeSeg.setAttribute("aria-label", "Diff scope");
        for (const [scKey, scLbl] of [["all", "All"], ["staged", "Staged"], ["unstaged", "Unstaged"]]) {
          const sb = el("button", "git-scope-btn" + (ST.diffScope === scKey ? " on" : ""), scLbl);
          sb.type = "button";
          sb.setAttribute("aria-pressed", String(ST.diffScope === scKey));
          sb.addEventListener("click", () => {
            if (ST.diffScope === scKey) return;
            openDiffFor(ST.diffPath, scKey);
          });
          scopeSeg.appendChild(sb);
        }
        acts.appendChild(scopeSeg);

        // Prev / Next Hunk stepper
        const prevHunkB = el("button", "ins-btn", "↑");
        prevHunkB.type = "button";
        prevHunkB.title = "Previous hunk";
        prevHunkB.setAttribute("aria-label", "Previous hunk");
        const nextHunkB = el("button", "ins-btn", "↓");
        nextHunkB.type = "button";
        nextHunkB.title = "Next hunk";
        nextHunkB.setAttribute("aria-label", "Next hunk");

        const splitB = el("button", "ins-btn" + (ST.diffSplit ? " on" : ""), ST.diffSplit ? "Split" : "Unified");
        splitB.type = "button";
        splitB.addEventListener("click", () => { ST.diffSplit = !ST.diffSplit; drawInspector(true); });
        const copyB = el("button", "ins-btn", "Copy");
        copyB.type = "button";
        copyB.title = "Copy unified diff";
        copyB.disabled = !(ST.diffData && ST.diffData.diff);
        copyB.addEventListener("click", () => {
          if (!ST.diffData || !ST.diffData.diff) return;
          navigator.clipboard.writeText(ST.diffData.diff).then(() => {
            copyB.textContent = "Copied";
            setTimeout(() => { copyB.textContent = "Copy"; }, 1200);
          });
        });
        const openB = el("button", "ins-btn", "Open");
        openB.type = "button";
        openB.addEventListener("click", () => post({ t: "open_path", path: ST.diffPath }));
        const mentionB = el("button", "ins-btn", "@");
        mentionB.type = "button";
        mentionB.title = `Mention @${ST.diffPath}`;
        mentionB.addEventListener("click", () => insertMention(ST.diffPath));
        const revertB = el("button", "ins-btn danger", isUntracked ? "Discard" : isNewStaged ? "Unstage" : "Revert");
        revertB.type = "button";
        revertB.title = isUntracked ? "Delete untracked file" : isNewStaged ? "Unstage newly added file" : "Revert uncommitted changes to HEAD";
        revertB.addEventListener("click", () => {
          if (activeFile) confirmDiscardFile(activeFile);
        });
        acts.append(prevHunkB, nextHunkB, splitB, copyB, mentionB, openB, revertB);
        ph.appendChild(acts);
        pane.appendChild(ph);

        const sc = el("div", "ins-diff-scroll");
        if (!ST.diffData) {
          sc.appendChild(el("div", "ins-empty", "Loading diff…"));
        } else if (ST.diffData.binary) {
          sc.appendChild(el("div", "ins-empty", "Binary file — diff preview unavailable."));
        } else if (ST.diffData.error) {
          sc.appendChild(el("div", "ins-empty", ST.diffData.error));
        } else if (!ST.diffData.diff) {
          sc.appendChild(el("div", "ins-empty", ST.diffScope === "staged" ? "No staged changes for this file." : ST.diffScope === "unstaged" ? "No unstaged changes for this file." : "No textual differences."));
        } else {
          if (ST.diffData.truncated) {
            sc.appendChild(el("div", "ins-trunc-banner", "Diff truncated at 260 KB — click Open or run /diff <path> to view more."));
          }
          const ext = extOf(ST.diffPath);
          sc.appendChild(ST.diffSplit ? renderSplitDiff(ST.diffData.diff, ext) : renderUnifiedDiff(ST.diffData.diff, ext));
        }
        const hunks = [...sc.querySelectorAll("tr[data-hunk]")];
        if (!hunks.length) {
          prevHunkB.disabled = true;
          nextHunkB.disabled = true;
        } else {
          const jumpHunk = (delta) => {
            ST.diffHunkAt = ST.diffHunkAt < 0 ? (delta > 0 ? 0 : hunks.length - 1) : (ST.diffHunkAt + delta + hunks.length) % hunks.length;
            hunks.forEach((h, i) => h.classList.toggle("hi", i === ST.diffHunkAt));
            hunks[ST.diffHunkAt].scrollIntoView({ block: "start", behavior: "smooth" });
          };
          prevHunkB.addEventListener("click", () => jumpHunk(-1));
          nextHunkB.addEventListener("click", () => jumpHunk(1));
        }
        pane.appendChild(sc);
        body.appendChild(pane);
        if (prevDiffTop) sc.scrollTop = prevDiffTop;
      }
      return;
    }

    if (ST.insTab === "files") {
      // Preserve search input focus and file list scroll when already on the Files tab.
      if (!force && ST._insTab === "files" && body.querySelector('input[data-ins-files-search]')) {
        renderInspectorFilePreview(body);
        return;
      }
      ST._insTab = "files";
      ST._insPreviewSig = "";
      body.textContent = "";
      const tb = el("div", "ins-toolbar");
      const inp = el("input");
      inp.type = "search";
      inp.dataset.insFilesSearch = "1";
      inp.placeholder = "Filter project files…";
      inp.setAttribute("aria-label", "Filter project files");
      inp.value = ST.fileQuery;
      let tmr = null;
      inp.addEventListener("input", () => {
        clearTimeout(tmr);
        tmr = setTimeout(() => requestFiles(inp.value), 90);
      });
      tb.appendChild(inp);
      tb.appendChild(el("span", "ins-badge", ST.fileTotal ? `${ST.fileTotal}` : ""));
      body.appendChild(tb);

      const list = el("div", "ins-list");
      list.style.overflowY = "auto";
      body.appendChild(list);
      renderInspectorFilesList(body);
      renderInspectorFilePreview(body);
      return;
    }

    if (ST.insTab === "lsp") {
      const hasInput = !force && ST._insTab === "lsp" && body.querySelector("input[data-ins-lsp-search]");
      if (!hasInput) {
        ST._insTab = "lsp";
        body.textContent = "";
        const tb = el("div", "ins-toolbar");
        const inp = el("input");
        inp.type = "search";
        inp.dataset.insLspSearch = "1";
        inp.placeholder = "Search workspace symbols (fn, struct, class…)";
        inp.setAttribute("aria-label", "Search workspace symbols");
        inp.value = ST.lspQuery || "";
        let tmr = null;
        inp.addEventListener("input", () => {
          ST.lspQuery = inp.value;
          clearTimeout(tmr);
          tmr = setTimeout(() => post({ t: "lsp_snapshot", q: ST.lspQuery }), 110);
        });
        const statusB = el("button", "ins-btn", "Diagnostics");
        statusB.title = "Ask engine for active LSP server status";
        statusB.addEventListener("click", () => post({ t: "cmd", cmd: "LspStatus" }));
        tb.append(inp, statusB);
        body.appendChild(tb);

        const srvBox = el("div", "lsp-servers");
        srvBox.dataset.lspServers = "1";
        body.appendChild(srvBox);

        const list = el("div", "ins-list lsp-sym-list");
        list.dataset.lspSymbols = "1";
        list.style.overflowY = "auto";
        body.appendChild(list);

        if (!ST.lspData) post({ t: "lsp_snapshot", q: ST.lspQuery || "" });
      }
      renderInspectorLspBody(body);
      return;
    }

    if (ST.insTab === "checkpoints") {
      const cps = S.checkpoints || [];
      const sig = cps.map((c) => `${c.id}:${c.files}:${c.label || ""}`).join("|");
      if (!force && ST._insTab === "checkpoints" && ST._insCpSig === sig) return;
      ST._insTab = "checkpoints";
      ST._insCpSig = sig;
      body.textContent = "";
      const tb = el("div", "ins-toolbar");
      tb.appendChild(el("span", "ins-path", `${cps.length} checkpoint${cps.length === 1 ? "" : "s"} this session`));
      const redoB = el("button", "ins-btn", "Redo last undo");
      redoB.addEventListener("click", () => post({ t: "cmd", cmd: "Redo" }));
      tb.appendChild(redoB);
      body.appendChild(tb);
      if (!cps.length) {
        body.appendChild(el("div", "ins-empty", "Checkpoints are captured automatically before every turn that edits files."));
        return;
      }
      for (const c of [...cps].reverse()) {
        const card = el("div", "cp-card");
        const top = el("div", "cp-top");
        top.appendChild(el("span", "cp-id", `#${c.id} · ${c.files} file${c.files === 1 ? "" : "s"}`));
        const rb = el("button", "ins-btn danger", "Rewind here");
        rb.addEventListener("click", () => {
          if (S.busy) return toast("Stop the running task before rewinding.");
          dialog(`Rewind to checkpoint #${c.id}`, (mb) => mb.appendChild(el("p", "d", `Restore files to their state before "${c.label || "this task"}"? You can undo the rewind with Redo.`)), [
            ["Rewind", "primary", () => { closeDialog(); post({ t: "cmd", cmd: { Rewind: c.id } }); }],
          ]);
        });
        top.appendChild(rb);
        card.append(top, el("div", "cp-lbl", c.label || "(task)"));
        if (Array.isArray(c.paths) && c.paths.length) {
          const chips = el("div", "cp-files");
          for (const p of c.paths) {
            const ch = el("button", "cp-chip", p);
            ch.addEventListener("click", () => openFilePreview(p));
            chips.appendChild(ch);
          }
          card.appendChild(chips);
        }
        body.appendChild(card);
      }
    }
  }

  function renderInspectorLspBody(body) {
    const srvBox = body.querySelector("[data-lsp-servers]");
    const list = body.querySelector("[data-lsp-symbols]");
    if (!srvBox || !list) return;
    srvBox.textContent = "";
    list.textContent = "";
    if (!ST.lspData) {
      srvBox.appendChild(el("span", "d", "Scanning language servers & symbols…"));
      return;
    }
    const servers = Array.isArray(ST.lspData.servers) ? ST.lspData.servers : [];
    if (!servers.length) {
      srvBox.appendChild(el("span", "lsp-pill muted", "Built-in structural outline active (no external LSP on PATH)"));
    } else {
      for (const s of servers) {
        const pill = el("span", `lsp-pill ${s.status === "active" ? "ok" : "ready"}`);
        pill.title = s.path || s.program || "";
        pill.append(el("i", "lsp-dot"), el("span", "", `${s.id} · ${s.program}`));
        srvBox.appendChild(pill);
      }
    }
    const fixB = el("button", "ins-btn", "@diagnostics");
    fixB.title = "Insert @diagnostics mention into composer";
    fixB.addEventListener("click", () => insertMention("diagnostics"));
    srvBox.appendChild(fixB);

    const syms = Array.isArray(ST.lspData.symbols) ? ST.lspData.symbols : [];
    if (!syms.length) {
      list.appendChild(el("div", "ins-empty", ST.lspQuery ? `No workspace symbols matched "${ST.lspQuery}".` : "Type a symbol name above to search across your workspace."));
      return;
    }
    for (const s of syms) {
      const row = el("div", "ins-row lsp-sym-row");
      const main = el("button", "lsp-sym-main");
      main.type = "button";
      main.append(
        el("span", "sym-k", s.kind || "sym"),
        el("span", "lsp-sym-name mono", s.name || ""),
        el("span", "lsp-sym-loc", `${s.path}:${s.line}`)
      );
      main.addEventListener("click", () => openFilePreview(s.path, s.line));
      const refB = el("button", "ins-btn", "@");
      refB.title = `Mention @symbol:${s.name}`;
      refB.addEventListener("click", (e) => { e.stopPropagation(); insertMention(`symbol:${s.name}`); });
      row.append(main, refB);
      list.appendChild(row);
    }
  }

  // ========================================================================
  // 3. INLINE @ MODELS, FILES AND CONTEXT
  // ========================================================================
  function insertMention(path) {
    const inp = $("input");
    if (!inp) return;
    // Omit trailing space on prefix tokens like `symbol:` so `@symbol:Name` stays one valid mention token.
    const token = String(path).endsWith(":") ? `@${path}` : `@${path} `;
    if (ST.mentionOpen && ST.mentionStart >= 0) {
      const pos = inp.selectionStart || inp.value.length;
      inp.value = inp.value.slice(0, ST.mentionStart) + token + inp.value.slice(pos);
      const nextPos = ST.mentionStart + token.length;
      inp.setSelectionRange(nextPos, nextPos);
    } else {
      const needsSpace = inp.value && !/\s$/.test(inp.value);
      inp.value += (needsSpace ? " " : "") + token;
      inp.setSelectionRange(inp.value.length, inp.value.length);
    }
    closeMention();
    if (typeof grow === "function") grow();
    inp.focus();
  }

  function closeMention() {
    clearTimeout(mentionTimer);
    ST.mentionOpen = false;
    ST.mentionExplicit = false;
    ST.mentionStart = -1;
    ST.mentionItems = [];
    const pop = $("mention-pop");
    if (pop) { pop.hidden = true; pop.replaceChildren(); }
    $("input")?.removeAttribute("aria-activedescendant");
    $("input")?.removeAttribute("aria-controls");
  }
  window.closeStudioMention = closeMention;

  function chooseMention(item) {
    const input = $("input");
    const at = ST.mentionStart;
    if (at < 0 || input.value.slice(at, input.selectionStart) !== "@" + ST.mentionQuery) return;
    if (!item.model && !item.configure) return insertMention(item.path);
    // Keep model identifiers out of the text that expands @files and @custom-agents.
    if (item.model && !window.collaboration.add(item.model)) return;
    input.setRangeText("", at, input.selectionStart, "end");
    closeMention();
    input.focus();
    input.dispatchEvent(new Event("input", { bubbles: true }));
    if (item.configure) window.collaboration.open();
  }

  function mentionChoices(files) {
    const query = ST.mentionQuery.toLowerCase();
    const quick = QUICK_MENTIONS.filter((x) => !query || x.path.startsWith(query) || x.name.includes(query));
    const previous = ST.mentionExplicit ? ST.mentionItems[ST.mentionAt] : null;
    const command = /^(?:!|\/[\w-]+)/.test($("input").value.trimStart());
    const models = command ? [] : window.collaboration?.mentions(query) || [];
    // Prefer an exact file over a partial model match. Keep the same selection
    // if workspace results arrive after explicit keyboard navigation.
    const exact = (file) => query && [file.name, file.path].some((s) => s?.toLowerCase() === query);
    ST.mentionItems = query ? [...quick, ...files.filter(exact), ...models, ...files.filter((f) => !exact(f))]
      : [...models, ...quick, ...files];
    if (previous) ST.mentionAt = ST.mentionItems.findIndex((x) => x.model === previous.model && x.path === previous.path && x.configure === previous.configure);
    drawMention();
  }

  const QUICK_MENTIONS = [
    { name: "@git", dir: "live git status + diff", path: "git" },
    { name: "@diff", dir: "unstaged git diff", path: "diff" },
    { name: "@staged", dir: "staged git diff", path: "staged" },
    { name: "@diagnostics", dir: "active LSP compiler errors", path: "diagnostics" },
    { name: "@symbol:", dir: "search code symbol definitions", path: "symbol:" },
  ];

  function drawMention() {
    const pop = $("mention-pop");
    if (!pop) return;
    if (!ST.mentionOpen || !ST.mentionItems.length) {
      pop.hidden = true;
      pop.replaceChildren();
      $("input").removeAttribute("aria-activedescendant");
      $("input").removeAttribute("aria-controls");
      return;
    }
    pop.hidden = false;
    $("input").setAttribute("aria-controls", pop.id);
    pop.textContent = "";
    const head = el("div", "mention-head");
    head.setAttribute("aria-hidden", "true");
    head.append(el("span", "", "Models, files & context"), el("span", "", "Tab / Enter to select"));
    pop.appendChild(head);
    ST.mentionAt = Math.min(ST.mentionAt, ST.mentionItems.length - 1);
    ST.mentionItems.forEach((f, idx) => {
      const b = el("button", "mention-item" + (idx === ST.mentionAt ? " on" : ""));
      b.id = "mention-choice-" + idx;
      b.tabIndex = -1;
      b.setAttribute("role", "option");
      b.setAttribute("aria-selected", String(idx === ST.mentionAt));
      if (f.model || f.configure) {
        b.classList.add(f.model ? "mention-model" : "mention-configure");
        if (f.model) b.dataset.model = f.model;
        b.append(el("span", "mention-kind", f.model ? (f.pinned ? "★ Model" : "Model") : "Set up"));
      }
      b.append(el("span", "mention-name", f.name));
      if (f.dir) b.appendChild(el("span", "mention-dir", f.dir));
      b.addEventListener("mousedown", (e) => e.preventDefault());
      b.addEventListener("click", () => chooseMention(f));
      b.addEventListener("mousemove", () => {
        if (ST.mentionAt < 0 || ST.mentionAt === idx) return;
        ST.mentionAt = idx;
        syncMentionActive(false);
      });
      pop.appendChild(b);
    });
    const active = pop.querySelector(".mention-item.on");
    if (active) {
      $("input").setAttribute("aria-activedescendant", active.id);
      active.scrollIntoView({ block: "nearest" });
    } else $("input").removeAttribute("aria-activedescendant");
  }

  function syncMentionActive(scroll = true) {
    const pop = $("mention-pop");
    if (!pop) return;
    let active = null;
    pop.querySelectorAll(".mention-item").forEach((x, j) => {
      const on = j === ST.mentionAt;
      x.classList.toggle("on", on);
      x.setAttribute("aria-selected", String(on));
      if (on) active = x;
    });
    if (active) {
      $("input").setAttribute("aria-activedescendant", active.id);
      if (scroll) active.scrollIntoView({ block: "nearest" });
    }
  }

  let mentionTimer = null;
  const inputEl = $("input");
  if (inputEl) {
    const checkMention = (event) => {
      const val = inputEl.value || "";
      const rawPos = inputEl.selectionStart;
      const pos = (rawPos == null || (rawPos === 0 && inputEl.selectionEnd === 0 && val.length > 0 && document.activeElement !== inputEl)) ? val.length : rawPos;
      const before = val.slice(0, pos);
      const m = before.match(/(^|\s)@([^\s@]*)$/);
      if (!m) { closeMention(); return; }
      ST.mentionOpen = true;
      ST.mentionStart = pos - m[2].length - 1;
      // Pasted text (e.g. a quoted @name) is literal by default. Keep the
      // options clickable but require arrow navigation before Tab/Enter.
      const pasted = /^(insertFromPaste|insertFromDrop|historyUndo|historyRedo)/.test(event?.inputType || "");
      ST.mentionAt = pasted ? -1 : 0;
      ST.mentionExplicit = false;
      const q = m[2];
      ST.mentionQuery = q;
      clearTimeout(mentionTimer);
      // Clear stale results immediately. A file search for a previous query can arrive
      // while a fast typist is already selecting a model from the local catalog.
      const seq = ++ST.reqSeq;
      ST.mentionSeq = seq;
      mentionChoices([]);
      mentionTimer = setTimeout(() => {
        post({ t: "files_search", q, limit: 14, seq });
      }, q ? 25 : 0);
    };
    inputEl.addEventListener("input", checkMention);
    inputEl.addEventListener("keyup", (e) => {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "Home" || e.key === "End") checkMention();
    });
    inputEl.addEventListener("click", checkMention);
    inputEl.addEventListener("blur", () => setTimeout(() => { if (document.activeElement !== inputEl) closeMention(); }, 160));
    inputEl.addEventListener("keydown", (e) => {
      if (e.isComposing || !ST.mentionOpen || !ST.mentionItems.length) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault(); e.stopImmediatePropagation();
        const n = ST.mentionItems.length;
        ST.mentionExplicit = true;
        ST.mentionAt = ST.mentionAt < 0 ? (e.key === "ArrowDown" ? 0 : n - 1)
          : (ST.mentionAt + (e.key === "ArrowDown" ? 1 : -1) + n) % n;
        syncMentionActive();
      } else if (e.key === "Enter" || e.key === "Tab") {
        if (ST.mentionAt < 0) { closeMention(); return; }
        e.preventDefault(); e.stopImmediatePropagation();
        const pick = ST.mentionItems[ST.mentionAt];
        if (pick) chooseMention(pick);
      } else if (e.key === "Escape") {
        e.preventDefault(); e.stopImmediatePropagation();
        closeMention();
      }
    }, true);
  }

  // ========================================================================
  // 4. INTERACTIVE CONTEXT WINDOW & COST POPOVER
  // ========================================================================
  function fmtK(n) {
    if (!n) return "0";
    if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
    if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
    return String(n);
  }
  function drawUsagePopover() {
    const pop = $("usage-pop");
    if (!pop) return;
    // Preserve typed focus prompt and selection if the user is typing while Usage/State arrives.
    const prevInp = pop.querySelector(".u-actions input");
    const keepVal = prevInp ? prevInp.value : "";
    const hadFocus = !!(prevInp && document.activeElement === prevInp);
    const selStart = hadFocus ? prevInp.selectionStart : null;
    const selEnd = hadFocus ? prevInp.selectionEnd : null;
    pop.textContent = "";
    const t = S.totals || ST.lastTotals;
    const cliEstimate = !!t?.cli_context_estimate;
    const ctxUsed = t ? (t.context_tokens ?? t.context_used ?? 0) : 0;
    const ctxWin = t ? (t.context_window ?? 0) : 0;
    const inTok = t ? (t.input_tokens ?? t.prompt_tokens ?? 0) : 0;
    const outTok = t ? (t.output_tokens ?? t.completion_tokens ?? 0) : 0;
    const cachedTok = t ? (t.cached_tokens ?? 0) : 0;
    const cost = t ? (t.value_usd ?? t.cost_usd) : null;
    const pct = ctxWin ? Math.min(100, Math.round((ctxUsed / ctxWin) * 100)) : 0;
    const compactAt = Math.max(40, Math.min(95, Number(S.settings?.compact_at) || 80));
    const head = el("div", "u-head");
    const contextLabel = cliEstimate ? "Local chat estimate" : "Context window";
    const contextSize = cliEstimate ? `${fmtK(ctxUsed)} tokens` : ctxWin ? `${fmtK(ctxUsed)} / ${fmtK(ctxWin)} · ${pct}%` : "No tokens yet";
    head.append(el("span", "", contextLabel), el("span", "u-num", contextSize));
    pop.appendChild(head);
    const bar = el("div", "u-bar");
    const fill = el("div", "u-fill" + (pct >= 90 ? " hot" : pct >= compactAt - 5 ? " warn" : ""));
    fill.style.width = `${pct}%`;
    bar.appendChild(fill);
    if (!S.settings?.compact_off) {
      const tick = el("i", "u-tick");
      tick.style.left = `${compactAt}%`;
      tick.title = `Auto-compact threshold (${compactAt}%)`;
      bar.appendChild(tick);
    }
    if (cliEstimate) {
      pop.appendChild(el("p", "muted", "The connected CLI manages its own context. Its current usage is unavailable. Token totals include all requests."));
    } else {
      pop.appendChild(bar);
    }

    const grid = el("div", "u-grid");
    const row = (k, v) => { grid.append(el("span", "", k), el("span", "u-num", v)); };
    if (t) {
      if (cliEstimate && ctxWin) row("Model capacity", `${fmtK(ctxWin)} tokens`);
      row("Input tokens", fmtK(inTok));
      row("Cached tokens", `${fmtK(cachedTok)}${inTok ? ` (${Math.round((cachedTok / Math.max(1, inTok)) * 100)}%)` : ""}`);
      row("Output tokens", fmtK(outTok));
      if (typeof t.task_usd === "number" && t.task_usd > 0) row("This turn", `$${t.task_usd.toFixed(t.task_usd < 0.01 ? 4 : 3)}`);
      if (typeof cost === "number") row("Session value", `$${cost.toFixed(cost < 0.01 ? 4 : 3)}`);
      if (typeof t.wallet_usd === "number" && t.wallet_usd > 0) row("Wallet billed", `$${t.wallet_usd.toFixed(t.wallet_usd < 0.01 ? 4 : 3)}`);
      if (t.requests) row("Model requests", String(t.requests));
    } else {
      row("Status", "Start a turn to track usage");
    }
    pop.appendChild(grid);

    const bd = !cliEstimate && t && t.breakdown;
    if (bd && (bd.system || bd.instructions || bd.skills || bd.builtin_tools || bd.mcp_tools || bd.conversation)) {
      const bdTitle = el("div", "u-subhead", "Context breakdown (est.)");
      pop.appendChild(bdTitle);
      const bdGrid = el("div", "u-grid u-bd-grid");
      const bRow = (k, v) => { if (v > 0) { bdGrid.append(el("span", "", k), el("span", "u-num", fmtK(v))); } };
      bRow("System & memory", bd.system || 0);
      bRow("Instructions (AGENTS.md)", bd.instructions || 0);
      bRow("Skills index", bd.skills || 0);
      bRow("Built-in tools", bd.builtin_tools || 0);
      bRow("MCP tools", bd.mcp_tools || 0);
      bRow("Conversation", bd.conversation || 0);
      pop.appendChild(bdGrid);
    }

    const acts = el("div", "u-actions");
    const focusInp = el("input");
    focusInp.placeholder = "Optional: keep details about…";
    if (keepVal) focusInp.value = keepVal;
    const doCompact = () => {
      if (S.busy) return toast("Wait for the current task to finish first.");
      const f = focusInp.value.trim();
      pop.hidden = true;
      post({ t: "cmd", cmd: f ? { CompactWith: f } : "Compact" });
    };
    focusInp.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); doCompact(); }
    });
    const compactBtn = el("button", "btn primary", "Compact");
    compactBtn.addEventListener("click", doCompact);
    acts.append(focusInp, compactBtn);
    pop.appendChild(acts);

    const foot = el("div", "u-foot");
    const statsBtn = el("button", "btn small ghost", "All-time analytics (Ctrl+Shift+U) →");
    statsBtn.type = "button";
    statsBtn.addEventListener("click", () => { pop.hidden = true; openAnalyticsModal(null); });
    foot.appendChild(statsBtn);
    pop.appendChild(foot);
    if (hadFocus) {
      focusInp.focus();
      if (selStart !== null && selEnd !== null) focusInp.setSelectionRange(selStart, selEnd);
    }

    const curModel = (S.models || []).find((m) => m.id === S.state?.model);
    if (curModel && curModel.local) {
      const locRow = el("div", "u-local");
      locRow.append(el("span", "u-local-lbl", `${curModel.local_runtime || "Local"} · running on device`));
      const ejBtn = el("button", "btn", "Unload GPU");
      ejBtn.title = "Unload loaded local models from GPU and system memory";
      ejBtn.addEventListener("click", () => {
        if (S.busy) return toast("Wait for the current task to finish first.");
        pop.hidden = true;
        post({ t: "do", what: "local_unload" });
      });
      locRow.append(ejBtn);
      pop.appendChild(locRow);
    } else if (curModel && curModel.subscription) {
      const subRow = el("div", "u-local");
      subRow.append(el("span", "u-local-lbl", `${curModel.subscription} · $0`));
      const mgBtn = el("button", "btn", "Subscriptions");
      mgBtn.title = "Manage connected AI subscriptions";
      mgBtn.addEventListener("click", () => {
        pop.hidden = true;
        $("open-settings").click();
        if (typeof showSettingsPage === "function") showSettingsPage("subscriptions");
      });
      subRow.append(mgBtn);
      pop.appendChild(subRow);
    }
  }
  const usageEl = $("usage");
  if (usageEl) {
    usageEl.classList.add("clickable");
    usageEl.setAttribute("role", "button");
    usageEl.setAttribute("tabindex", "0");
    usageEl.setAttribute("aria-haspopup", "dialog");
    usageEl.title = "Click for token breakdown and one-click Compact";
    const toggleUsage = (e) => {
      e.stopPropagation();
      const pop = $("usage-pop");
      if (!pop) return;
      if (pop.hidden) drawUsagePopover();
      pop.hidden = !pop.hidden;
    };
    usageEl.addEventListener("click", toggleUsage);
    usageEl.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") { e.preventDefault(); toggleUsage(e); }
    });
  }

  // ========================================================================
  // 5. IN-CONVERSATION FIND BAR (CTRL+F)
  // ========================================================================
  function clearFindMarks() {
    for (const m of ST.findHits) {
      if (m && m.parentNode) {
        m.replaceWith(document.createTextNode(m.textContent || ""));
      }
    }
    ST.findHits = [];
    ST.findAt = 0;
    const feed = $("feed");
    if (feed) feed.normalize();
  }
  function runFind(query) {
    clearFindMarks();
    const count = $("find-count");
    const q = String(query || "").trim();
    if (!q) { if (count) count.textContent = ""; return; }
    const feed = $("feed");
    if (!feed) return;
    const lower = q.toLowerCase();
    // Hydrate any lazy tool diffs in Simple mode that contain the search query so matches inside collapsed edits are found.
    feed.querySelectorAll("pre.tool-detail").forEach((pre) => {
      if (pre._rawDiff !== undefined && pre._rawDiff.toLowerCase().includes(lower) && typeof colourDiff === "function") {
        const raw = pre._rawDiff;
        delete pre._rawDiff;
        colourDiff(pre, raw);
      }
    });
    const activeStreamNode = S.streaming && S.streaming.node;
    const activeThinkNode = S.thinking && S.thinking.node;
    const walker = document.createTreeWalker(feed, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
        const p = node.parentElement;
        if (!p || p.closest(".turn-acts, .code-head, .fc-actions, .fc-foot, button")) return NodeFilter.FILTER_REJECT;
        // Never mutate text nodes inside a live streaming AI or thinking block.
        if (p.closest(".msg-ai.streaming")) return NodeFilter.FILTER_REJECT;
        if (activeStreamNode && activeStreamNode.contains(p)) return NodeFilter.FILTER_REJECT;
        if (activeThinkNode && activeThinkNode.contains(p)) return NodeFilter.FILTER_REJECT;
        return node.nodeValue.toLowerCase().includes(lower) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
      },
    });
    const nodes = [];
    let cur;
    while ((cur = walker.nextNode())) nodes.push(cur);
    for (const node of nodes) {
      const text = node.nodeValue;
      const ltext = text.toLowerCase();
      const frag = document.createDocumentFragment();
      let from = 0, idx;
      while ((idx = ltext.indexOf(lower, from)) !== -1) {
        if (idx > from) frag.appendChild(document.createTextNode(text.slice(from, idx)));
        const mk = el("mark", "find-hit", text.slice(idx, idx + q.length));
        ST.findHits.push(mk);
        frag.appendChild(mk);
        from = idx + q.length;
        if (ST.findHits.length >= 400) break;
      }
      if (from < text.length) frag.appendChild(document.createTextNode(text.slice(from)));
      node.parentNode.replaceChild(frag, node);
      if (ST.findHits.length >= 400) break;
    }
    jumpFind(0);
  }
  function revealCollapsedAncestors(node) {
    let cur = node ? node.parentElement : null;
    while (cur && cur.id !== "feed") {
      if (cur.tagName === "DETAILS" && !cur.open) cur.open = true;
      if (cur.classList.contains("worklog") && !cur.classList.contains("open")) {
        cur.classList.add("open");
        const sum = cur.querySelector(":scope > .worklog-head");
        if (sum) sum.setAttribute("aria-expanded", "true");
      }
      if (cur.classList.contains("tool-body") && cur.hidden) {
        cur.hidden = false;
        const pre = cur.querySelector(".tool-detail");
        if (pre && pre._rawDiff !== undefined && typeof colourDiff === "function") {
          const raw = pre._rawDiff;
          delete pre._rawDiff;
          colourDiff(pre, raw);
        }
      }
      if (cur.classList.contains("studio-code") && cur.classList.contains("collapsed")) {
        cur.classList.remove("collapsed");
        const exp = cur.querySelector(":scope > .code-expand");
        if (exp) exp.textContent = "Collapse";
      }
      if (cur.classList.contains("msg-user") && cur.classList.contains("long") && !cur.classList.contains("open")) {
        cur.classList.add("open");
      }
      cur = cur.parentElement;
    }
  }
  function jumpFind(delta) {
    const n = ST.findHits.length;
    const count = $("find-count");
    if (!n) { if (count) count.textContent = $("find-in-chat")?.value.trim() ? "0 / 0" : ""; return; }
    if (ST.findHits[ST.findAt]) ST.findHits[ST.findAt].classList.remove("cur");
    ST.findAt = (ST.findAt + delta + n) % n;
    const hit = ST.findHits[ST.findAt];
    revealCollapsedAncestors(hit);
    hit.classList.add("cur");
    hit.scrollIntoView({ block: "center", behavior: "smooth" });
    if (count) count.textContent = `${ST.findAt + 1} / ${n}`;
  }
  function openFind() {
    if (window.channelsPage?.state?.open) window.channelsPage.show(false);
    if (window.crewPage?.state?.open) window.crewPage.show(false);
    if (window.marketplacePage?.state?.open) window.marketplacePage.show(false);
    const bar = $("find-bar");
    if (!bar) return;
    bar.hidden = false;
    const inp = $("find-in-chat");
    inp.focus();
    inp.select();
    if (inp.value) runFind(inp.value);
  }
  function closeFind(silent) {
    clearFindMarks();
    if ($("find-bar")) $("find-bar").hidden = true;
    if (!silent && $("input")) $("input").focus();
  }
  window.clearStudioFind = closeFind;
  if ($("ws-find-btn")) $("ws-find-btn").addEventListener("click", openFind);
  if ($("ws-palette-btn")) $("ws-palette-btn").addEventListener("click", () => { if (typeof openPalette === "function") openPalette(); });
  if ($("find-close")) $("find-close").addEventListener("click", closeFind);
  if ($("find-next")) $("find-next").addEventListener("click", () => jumpFind(1));
  if ($("find-prev")) $("find-prev").addEventListener("click", () => jumpFind(-1));
  if ($("find-in-chat")) {
    let ft = null;
    $("find-in-chat").addEventListener("input", () => { clearTimeout(ft); ft = setTimeout(() => runFind($("find-in-chat").value), 100); });
    $("find-in-chat").addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); jumpFind(e.shiftKey ? -1 : 1); }
      // The Esc that closes the find box stops here: it never also says No to a waiting permission or counts
      // towards stopping the task (app.js's Esc listener is on the document, after this field).
      else if (e.key === "Escape" && !e.isComposing) { e.preventDefault(); e.stopPropagation(); closeFind(); }
    });
  }

  // ========================================================================
  // 6. CODE BLOCK TOOLBARS, CLICKABLE FILE REFS & ZERO-SHIFT TURN ACTIONS
  // ========================================================================
  const FILE_REF_RE = /^((?:[A-Za-z0-9_.-]+[\\/])*[A-Za-z0-9_.-]+\.(?:rs|ts|tsx|js|jsx|mjs|cjs|py|go|json|jsonc|toml|yaml|yml|md|mdx|css|scss|sass|less|html|htm|sql|sh|bash|zsh|ps1|bat|c|cpp|cc|cxx|h|hpp|java|kt|kts|rb|php|xml|svg|txt|svelte|vue|astro|zig|lua|ex|exs|dart|scala|swift|cs|tf|hcl|proto|graphql|gql|prisma|env|ini|conf|lock))(?:(?::(\d+)(?::\d+|-\d+)?)|(?:#L(\d+)(?:-L?\d+)?))?$/i;

  // Splits syntax-highlighted HTML across newlines while keeping multi-line <span class="tok-...">
  // tags balanced on every line so line numbers never break multi-line block comments or strings.
  function splitHighlightedLines(html) {
    const lines = [""];
    const openTags = [];
    const re = /(<span\b[^>]*>|<\/span>|\n)/g;
    let last = 0, m;
    while ((m = re.exec(html)) !== null) {
      if (m.index > last) lines[lines.length - 1] += html.slice(last, m.index);
      const tok = m[0];
      if (tok === "\n") {
        for (let i = openTags.length - 1; i >= 0; i--) lines[lines.length - 1] += "</span>";
        lines.push(openTags.join(""));
      } else if (tok === "</span>") {
        if (openTags.length) openTags.pop();
        lines[lines.length - 1] += tok;
      } else {
        openTags.push(tok);
        lines[lines.length - 1] += tok;
      }
      last = m.index + tok.length;
    }
    if (last < html.length) lines[lines.length - 1] += html.slice(last);
    for (let i = openTags.length - 1; i >= 0; i--) lines[lines.length - 1] += "</span>";
    return lines;
  }

  function getUserText(u) {
    if (u && typeof u.dataset?.raw === "string" && u.dataset.raw.trim()) return u.dataset.raw.trim();
    const clone = u.cloneNode(true);
    clone.querySelectorAll(".turn-acts, .unfold, .pics, .files, .sent-files, .when, .msg-edit-box").forEach((x) => x.remove());
    return clone.innerText.trim();
  }

  function userTurnPosition(u) {
    const all = [...document.querySelectorAll("#feed .msg-user:not(.queued):not(.msg-answer)")];
    return { index: all.indexOf(u), total: all.length };
  }

  function openInlineUserEditor(u) {
    if (S.busy) return toast("Stop the current task first before editing messages.");
    if (u.classList.contains("queued")) return toast("Wait for this queued message to be sent first.");
    if (u.classList.contains("editing")) return;
    const { index, total } = userTurnPosition(u);
    if (index < 0) return toast("Could not locate this message in the conversation.");

    // Split optional trailing `Attached: "..."` line so editing prose preserves file attachments cleanly.
    const fullRaw = getUserText(u);
    const attMatch = fullRaw.match(/(?:^|\n)(Attached: ".+")\s*$/);
    const attachedTail = attMatch ? attMatch[1] : "";
    const editableBody = attMatch ? fullRaw.slice(0, attMatch.index).trimEnd() : fullRaw;

    // Close any other open inline editor first.
    document.querySelectorAll("#feed .msg-user.editing").forEach((other) => {
      if (other._cancelEdit) other._cancelEdit();
    });

    const savedNodes = [];
    for (const child of [...u.childNodes]) {
      if (child.nodeType === 1 && child.classList.contains("turn-acts")) continue;
      savedNodes.push(child);
      if (child.nodeType === 1) child.hidden = true;
      else if (child.nodeType === 3) {
        const sp = el("span", "msg-edit-saved-txt", child.nodeValue);
        sp.hidden = true;
        child.replaceWith(sp);
        savedNodes[savedNodes.length - 1] = sp;
      }
    }

    u.classList.add("editing", "open");

    const box = el("div", "msg-edit-box");
    const ta = el("textarea", "msg-edit-input");
    ta.value = editableBody;
    ta.rows = Math.min(10, Math.max(2, editableBody.split("\n").length));
    ta.setAttribute("aria-label", "Edit sent message");
    const autoSize = () => {
      ta.style.height = "auto";
      ta.style.height = `${Math.min(320, Math.max(54, ta.scrollHeight))}px`;
    };
    ta.addEventListener("input", autoSize);

    const buildFinalText = () => {
      const body = ta.value.trimEnd();
      if (!body.trim()) return "";
      return attachedTail ? `${body}\n${attachedTail}` : body;
    };

    const restore = () => {
      box.remove();
      u.classList.remove("editing");
      for (const n of savedNodes) {
        if (n.classList && n.classList.contains("msg-edit-saved-txt")) {
          n.replaceWith(document.createTextNode(n.textContent || ""));
        } else if (n.nodeType === 1) {
          n.hidden = false;
        }
      }
      delete u._cancelEdit;
    };
    u._cancelEdit = restore;

    const submitEdit = (resend) => {
      if (S.busy) return toast("Stop the current task first before editing messages.");
      const nextText = buildFinalText();
      if (!nextText) return toast("Message cannot be empty. Use Delete to remove it instead.", 3000, true);
      if (nextText === fullRaw && !resend) {
        restore();
        return;
      }
      const pos = userTurnPosition(u);
      if (pos.index < 0) { restore(); return; }
      restore();
      post({ t: "cmd", cmd: { EditMessage: { index: pos.index, text: nextText, resend: !!resend } } });
    };

    ta.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        restore();
      } else if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        e.stopPropagation();
        submitEdit(true);
      }
    });

    box.appendChild(ta);

    if (attachedTail) {
      box.appendChild(el("div", "msg-edit-att", "Attached files will be kept with this edited message."));
    }

    const foot = el("div", "msg-edit-foot");
    const hint = el(
      "span",
      "msg-edit-hint",
      index < total - 1
        ? "Save & resend replaces this turn and later turns · Save only updates context in place"
        : "Enter to save & resend · Shift+Enter new line · Esc cancel",
    );
    const btns = el("div", "msg-edit-btns");
    const cancelBtn = el("button", "btn small", "Cancel");
    cancelBtn.type = "button";
    cancelBtn.addEventListener("click", restore);

    const saveOnlyBtn = el("button", "btn small", "Save only");
    saveOnlyBtn.type = "button";
    saveOnlyBtn.title = "Update this message in chat and AI context without re-running";
    saveOnlyBtn.addEventListener("click", () => submitEdit(false));

    const resendBtn = el("button", "btn small primary", "Save & resend");
    resendBtn.type = "button";
    resendBtn.title = "Update message in context and regenerate the AI response from here";
    resendBtn.addEventListener("click", () => submitEdit(true));

    btns.append(cancelBtn, saveOnlyBtn, resendBtn);
    foot.append(hint, btns);
    box.appendChild(foot);
    u.appendChild(box);

    requestAnimationFrame(() => {
      autoSize();
      ta.focus();
      ta.setSelectionRange(ta.value.length, ta.value.length);
    });
  }

  function confirmDeleteUserMessage(u) {
    if (S.busy) return toast("Stop the current task first before deleting messages.");
    if (u.classList.contains("queued")) return toast("Wait for this queued message to be sent first.");
    const { index, total } = userTurnPosition(u);
    if (index < 0) return toast("Could not locate this message in the conversation.");
    const hasAfter = index < total - 1;
    const raw = getUserText(u);
    const preview = raw.length > 160 ? raw.slice(0, 160).trimEnd() + "…" : raw;

    const actions = [
      [
        hasAfter ? "Delete this turn only" : "Delete from context",
        "bad",
        () => {
          closeDialog();
          post({ t: "cmd", cmd: { DeleteMessage: { index, and_after: false } } });
        },
      ],
    ];
    if (hasAfter) {
      const count = total - index;
      actions.push([
        `Delete from here (${count} turns)`,
        "bad",
        () => {
          closeDialog();
          post({ t: "cmd", cmd: { DeleteMessage: { index, and_after: true } } });
        },
      ]);
    }

    dialog(
      "Delete message from chat and context",
      (mb) => {
        mb.appendChild(el("p", "d", "This permanently removes your message and its AI reply (including tool steps) from both the conversation and the AI's context, freeing context tokens."));
        if (preview) {
          mb.appendChild(el("div", "msg-del-quote", preview));
        }
        if (hasAfter) {
          mb.appendChild(el("p", "d msg-del-sub", "Choose whether to remove just this turn or everything from this message onward."));
        }
      },
      actions,
    );
  }

  function upgradeCodeBlock(pre) {
    if (pre.dataset.studioCode) return;
    const code = pre.querySelector(":scope > code");
    if (!code) return;
    pre.dataset.studioCode = "1";
    pre.classList.add("studio-code");
    const lang = pre.getAttribute("data-lang") || "code";
    const rawText = code.textContent || "";
    if (lang && lang !== "code" && window.highlight && !code.dataset.hl && !code.querySelector("span[class^='tok-']")) {
      code.innerHTML = window.highlight(rawText, lang);
    }
    code.dataset.hl = "1";
    const lineCount = rawText.split("\n").length;

    const head = el("div", "code-head");
    head.append(el("span", "code-lang", lang), el("span", "code-lines", `${lineCount} line${lineCount === 1 ? "" : "s"}`), el("span", "code-sp"));

    const wrapBtn = el("button", "", "Wrap");
    const defaultWrap = /^(?:markdown|md|mdx|rmd|mkd|text|txt|plain|plaintext|raw)$/.test(lang.toLowerCase());
    if (defaultWrap) {
      pre.classList.add("wrapped");
      wrapBtn.classList.add("on");
    }
    wrapBtn.addEventListener("click", () => {
      const on = pre.classList.toggle("wrapped");
      wrapBtn.classList.toggle("on", on);
    });

    const numBtn = el("button", "", "Lines");
    let rawCodeHtml = null;
    numBtn.addEventListener("click", () => {
      const on = pre.classList.toggle("numbered");
      numBtn.classList.toggle("on", on);
      if (on) {
        if (rawCodeHtml === null) rawCodeHtml = code.innerHTML;
        const parts = splitHighlightedLines(rawCodeHtml);
        code.innerHTML = parts.map((p, i) => `<span class="code-line"><span class="code-ln">${i + 1}</span><span>${p || " "}</span></span>`).join("");
      } else if (rawCodeHtml !== null) {
        code.innerHTML = rawCodeHtml;
      }
    });

    const copyBtn = el("button", "", "Copy");
    copyBtn.addEventListener("click", () => {
      navigator.clipboard.writeText(rawText).then(() => {
        copyBtn.textContent = "Copied";
        copyBtn.classList.add("copied");
        setTimeout(() => { copyBtn.textContent = "Copy"; copyBtn.classList.remove("copied"); }, 1400);
      });
    });

    head.append(numBtn, wrapBtn, copyBtn);
    const body = el("div", "code-body");
    body.appendChild(code);
    pre.prepend(head);
    pre.appendChild(body);

    if (lineCount > 48) {
      pre.classList.add("collapsed");
      const exp = el("button", "code-expand", `Show all ${lineCount} lines`);
      exp.addEventListener("click", () => {
        const col = pre.classList.toggle("collapsed");
        exp.textContent = col ? `Show all ${lineCount} lines` : "Collapse";
      });
      pre.appendChild(exp);
    }
  }

  function enhanceFeedNode(root) {
    if (!root) return;
    const streamingNode = S.streaming && S.streaming.node;
    const streamingTail = S.streaming && S.streaming.tail;
    const insideAi = !!(root.closest && root.closest(".msg-ai"));

    // 1. Code block toolbars (upgrade finalized blocks immediately, skipping already-enhanced blocks and the active tail)
    const pres = root.matches && root.matches("pre:not([data-studio-code])") && insideAi
      ? [root]
      : insideAi
        ? (root.classList && root.classList.contains("md-blk")
          ? root.querySelectorAll("pre:not([data-studio-code])")
          : root.querySelectorAll(".md-blk:not([data-enhanced]) pre:not([data-studio-code]), :scope > pre:not([data-studio-code])"))
        : root.querySelectorAll(".msg-ai .md-blk:not([data-enhanced]) pre:not([data-studio-code]), .msg-ai > pre:not([data-studio-code])");
    pres.forEach((pre) => {
      if (streamingTail && streamingTail.contains(pre)) return;
      if (streamingNode && streamingNode.contains(pre) && !pre.closest(".md-blk")) return;
      upgradeCodeBlock(pre);
    });

    // 2. Clickable project file references in inline <code> (skip fenced code blocks and already-enhanced blocks)
    const codes = insideAi
      ? (root.classList && root.classList.contains("md-blk")
        ? root.querySelectorAll(":not(pre):not(.code-body) > code:not([data-fref])")
        : root.querySelectorAll(".md-blk:not([data-enhanced]) :not(pre):not(.code-body) > code:not([data-fref]), :scope > :not(.md-blk):not(pre):not(.code-body) code:not([data-fref])"))
      : root.querySelectorAll(".msg-ai .md-blk:not([data-enhanced]) :not(pre):not(.code-body) > code:not([data-fref]), .msg-ai > :not(.md-blk):not(pre):not(.code-body) code:not([data-fref])");
    codes.forEach((c) => {
      if (streamingTail && streamingTail.contains(c)) return;
      if (c.closest("pre, .code-body")) return;
      c.dataset.fref = "1";
      const txt = (c.textContent || "").trim();
      const m = FILE_REF_RE.exec(txt);
      if (!m) return;
      const path = m[1].replace(/\\/g, "/");
      const line = m[2] ? Number(m[2]) : m[3] ? Number(m[3]) : null;
      c.classList.add("file-ref");
      c.setAttribute("tabindex", "0");
      c.setAttribute("role", "button");
      c.title = `Preview ${path}${line ? ` at line ${line}` : ""}`;
      const openRef = () => openFilePreview(path, line);
      c.addEventListener("click", openRef);
      c.addEventListener("keydown", (ev) => {
        if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); openRef(); }
      });
    });

    // 3. Zero-shift turn action bars on User & AI messages
    const userNodes = root.matches && root.matches(".msg-user:not([data-tacts])")
      ? [root]
      : insideAi
        ? []
        : root.querySelectorAll(".msg-user:not([data-tacts])");
    userNodes.forEach((u) => {
      u.dataset.tacts = "1";
      const acts = el("div", "turn-acts");
      const cp = el("button", "", "Copy");
      cp.addEventListener("click", () => {
        navigator.clipboard.writeText(getUserText(u)).then(() => {
          cp.textContent = "Copied"; cp.classList.add("copied");
          setTimeout(() => { cp.textContent = "Copy"; cp.classList.remove("copied"); }, 1200);
        });
      });
      if (!u.classList.contains("msg-answer")) {
        const ed = el("button", "", "Edit");
        ed.title = "Edit this message in chat and AI context";
        ed.addEventListener("click", () => openInlineUserEditor(u));
        const re = el("button", "", "Retry");
        re.title = "Send this prompt again";
        re.addEventListener("click", () => {
          if (S.busy) return toast("Wait for the current task to finish first.");
          const txt = getUserText(u);
          if (!txt) return;
          userMessage(txt, false);
          S.own.push(txt);
          post({ t: "cmd", cmd: { Submit: txt } });
        });
        const fk = el("button", "", "Fork");
        fk.title = "Fork a new independent branch from this message";
        fk.addEventListener("click", () => {
          if (S.busy) return toast("Stop the current task before forking.");
          const { index } = userTurnPosition(u);
          if (index < 0) return toast("Could not locate this message.");
          post({ t: "cmd", cmd: { Fork: { index, label: null } } });
        });
        const del = el("button", "del", "Delete");
        del.title = "Delete this message and its reply from chat and AI context";
        del.addEventListener("click", () => confirmDeleteUserMessage(u));
        acts.append(cp, ed, re, fk, del);
      } else {
        acts.append(cp);
      }
      const firstLine = getUserText(u).split(/\r?\n/)[0].trim().slice(0, 70);
      attachRewindButtonIfMatched(u, acts, firstLine);
      u.appendChild(acts);
    });

    const aiNodes = root.matches && root.matches(".msg-ai:not([data-tacts])")
      ? [root]
      : insideAi
        ? []
        : root.querySelectorAll(".msg-ai:not([data-tacts])");
    aiNodes.forEach((a) => {
      if (streamingNode && streamingNode === a) return;
      a.dataset.tacts = "1";
      const acts = el("div", "turn-acts");
      const cp = el("button", "", "Copy");
      cp.addEventListener("click", () => {
        const rawMd = typeof a.dataset?.raw === "string" && a.dataset.raw.trim() ? a.dataset.raw.trim() : null;
        let text = rawMd;
        if (!text) {
          const clone = a.cloneNode(true);
          clone.querySelectorAll(".turn-acts, .code-head, .code-expand, .copy, .fc-tray, .code-ln").forEach((x) => x.remove());
          text = clone.innerText.trim();
        }
        navigator.clipboard.writeText(text).then(() => {
          cp.textContent = "Copied"; cp.classList.add("copied");
          setTimeout(() => { cp.textContent = "Copy"; cp.classList.remove("copied"); }, 1200);
        });
      });
      const retry = el("button", "", "Retry");
      retry.title = "Send the preceding prompt again";
      retry.addEventListener("click", () => {
        if (S.busy) return toast("Wait for the current task to finish first.");
        let prev = a.previousElementSibling;
        while (prev && !prev.classList.contains("msg-user")) prev = prev.previousElementSibling;
        if (!prev) return toast("No previous prompt found.");
        const txt = getUserText(prev);
        if (!txt) return;
        userMessage(txt, false);
        S.own.push(txt);
        post({ t: "cmd", cmd: { Submit: txt } });
      });
      acts.append(cp, retry);
      a.appendChild(acts);
    });
  }

  function attachRewindButtonIfMatched(u, acts, firstLine) {
    if (!acts || acts.querySelector("button[data-rewind-btn]")) return;
    const line = firstLine || getUserText(u).split(/\r?\n/)[0].trim().slice(0, 70);
    const cpMatch = (S.checkpoints || []).find((c) => c.label && line && (c.label === line || line.startsWith(c.label.replace(/…$/, ""))));
    if (!cpMatch) return;
    const rw = el("button", "", "Rewind");
    rw.dataset.rewindBtn = "1";
    rw.title = `Rewind files to before this prompt (checkpoint #${cpMatch.id})`;
    rw.addEventListener("click", () => {
      if (S.busy) return toast("Stop the running task before rewinding.");
      dialog(`Rewind to checkpoint #${cpMatch.id}`, (mb) => mb.appendChild(el("p", "d", `Restore files to their state before "${cpMatch.label}"? You can undo the rewind with Redo.`)), [
        ["Rewind", "primary", () => { closeDialog(); post({ t: "cmd", cmd: { Rewind: cpMatch.id } }); }],
      ]);
    });
    acts.appendChild(rw);
  }

  function syncRewindButtons() {
    document.querySelectorAll("#feed .msg-user[data-tacts]").forEach((u) => {
      const acts = u.querySelector(":scope > .turn-acts");
      if (acts) attachRewindButtonIfMatched(u, acts, "");
    });
  }

  // Targeted enhancement called directly from app.js (stream block finalize, endStream, userMessage, and afterLoad)
  // instead of a subtree MutationObserver that fired 60x/s across the entire feed during streaming.
  window.enhanceElement = enhanceFeedNode;
  if ($("feed")) enhanceFeedNode($("feed"));

  // ========================================================================
  // 7. SETTINGS SEARCH & GROUPED NAVIGATION
  // ========================================================================
  const SET_GROUPS = [
    ["Workspace", ["Work", "voice", "rules", "team", "Browser", "Sounds"]],
    ["AI & Models", ["models", "subscriptions", "providers", "local", "skills", "custom", "memory"]],
    ["Integrations", ["plugins", "mcp", "servers", "dbs", "schedules", "workflows", "hooks"]],
    ["System", ["remote", "proxy", "About"]],
  ];
  const SET_KEYWORDS = {
    Work: "temperature guard safety mode permission budget secrets plain simple technical appearance theme",
    voice: "voice jarvis hey ls robot 3d microphone mic wake word sensitivity male female voices gemini live tts audio urdu captions drag hotkey shortcut whatsapp telegram checking filler",
    rules: "permission rules allow ask deny glob block env guardrail policy security safety",
    team: "team workspace share invite limit budget spend cap members shared api key owner admin switch",
    Browser: "chrome edge playwright extensions pointer visual hold sensitive payment password",
    Sounds: "audio chime alert notification quiet mute",
    models: "judge subagent compact limit steps rounds effort auto context threshold",
    subscriptions: "claude code anthropic pro max google ai gemini cli antigravity agy kimi moonshot video audio chatgpt openai codex zai z.ai glm zhipu copilot github opencode subscription oauth sign in auto connect efforts quota",
    providers: "api key openai anthropic claude google gemini openrouter groq deepseek byok custom provider",
    local: "ollama lm studio lmstudio gguf llama vram gpu offline download huggingface benchmark unload eject ttl idle memory ram switch",
    skills: "slash instructions markdown prompt workflow audit proposals rollback snapshot",
    plugins: "plugin runtime hooks custom tools slash commands trust project extension",
    custom: "commands agents persona template",
    memory: "facts remember notes persistent",
    mcp: "servers tools oauth stdio http catalog import",
    servers: "ssh remote host linux deploy",
    dbs: "database sql postgres mysql sqlite query",
    schedules: "cron timer recurring automation background timezone retries delivery chain",
    workflows: "webhook hmac github stripe sentry cron automation condition trigger chain crew",
    hooks: "after edit finish script lint format",
    remote: "phone web qr relay mobile",
    proxy: "firewall vpn corporate http socks",
    About: "version update defaults reset account",
  };
  const CHANNEL_SEARCH_MAP = [
    ["whatsapp", "WhatsApp QR Scan", ["whatsapp", "wa", "qr", "phone code", "baileys", "cloud api"]],
    ["telegram", "Telegram Bot", ["telegram", "botfather"]],
    ["discord", "Discord Bot", ["discord"]],
    ["slack", "Slack Bot", ["slack", "socket mode"]],
    ["matrix", "Matrix / Element", ["matrix", "element", "synapse"]],
    ["mattermost", "Mattermost", ["mattermost"]],
    ["signal", "Signal", ["signal"]],
    ["webhooks", "Webhooks & Alerts", ["webhook", "teams", "google chat", "gchat", "ntfy", "alert", "notification"]],
    ["activity", "Pairing & Activity Log", ["pairing", "outbound", "firewall", "allowlist", "channel", "social", "messaging"]],
  ];
  let setFilterVal = "";
  function filterSettingsNav() {
    const nav = $("settings-nav");
    if (!nav) return;
    nav.querySelectorAll(".set-empty, .set-ch-jump").forEach((x) => x.remove());
    let curHeader = null, curCount = 0, totalVisible = 0;
    for (const node of [...nav.children]) {
      if (node.classList.contains("set-group-h")) {
        if (curHeader) curHeader.hidden = curCount === 0;
        curHeader = node;
        curCount = 0;
      } else if (node.tagName === "BUTTON") {
        const hay = node.dataset.ssearch || (node.textContent || "").toLowerCase();
        const show = !setFilterVal || hay.includes(setFilterVal);
        node.hidden = !show;
        if (show) { curCount++; totalVisible++; }
      }
    }
    if (curHeader) curHeader.hidden = curCount === 0;
    let jumped = false;
    if (setFilterVal && window.marketplacePage) {
      const mktHit = [
        ["mcp", "Official MCP Registry", ["mcp registry", "marketplace", "store", "catalog", "extension", "extensions"]],
        ["skills", "Agent Skills (skills.sh)", ["skills.sh", "skill store", "agent skills"]],
        ["plugins", "Plugin Bundles", ["plugin", "plugins", "bundle", "marketplace.json"]],
      ].find(([, title, keys]) => title.toLowerCase().includes(setFilterVal) || keys.some((k) => k.includes(setFilterVal) || setFilterVal.includes(k)));
      if (mktHit) {
        jumped = true;
        const [tab, label] = mktHit;
        const jb = el("button", "set-ch-jump");
        jb.type = "button";
        jb.append(el("span", "set-ch-k", "LSCode Marketplace"), el("span", "set-ch-v", `Open ${label} →`));
        jb.addEventListener("click", () => {
          $("settings").hidden = true;
          window.marketplacePage.show(true, tab);
        });
        nav.appendChild(jb);
      }
    }
    if (setFilterVal && window.channelsPage) {
      const hit = CHANNEL_SEARCH_MAP.find(([, title, keys]) =>
        title.toLowerCase().includes(setFilterVal) || keys.some((k) => k.includes(setFilterVal) || setFilterVal.includes(k))
      );
      if (hit) {
        jumped = true;
        const [tab, label] = hit;
        const jb = el("button", "set-ch-jump");
        jb.type = "button";
        jb.append(el("span", "set-ch-k", "Moved to Channels Hub"), el("span", "set-ch-v", `Open ${label} →`));
        jb.addEventListener("click", () => {
          $("settings").hidden = true;
          window.channelsPage.show(true, tab);
        });
        nav.appendChild(jb);
      }
    }
    if (totalVisible === 0 && !jumped && setFilterVal) {
      nav.appendChild(el("div", "set-empty", "No settings match that search."));
    }
  }
  const settingsSide = document.querySelector(".settings-side");
  if (settingsSide && $("settings-nav")) {
    const sInp = el("input", "set-search");
    sInp.type = "search";
    sInp.placeholder = "Search settings…";
    sInp.setAttribute("aria-label", "Filter settings");
    sInp.addEventListener("input", () => {
      setFilterVal = sInp.value.trim().toLowerCase();
      filterSettingsNav();
    });
    sInp.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        const first = $("settings-nav")?.querySelector("button:not([hidden])");
        if (first) { e.preventDefault(); first.click(); }
      }
    });
    settingsSide.insertBefore(sInp, $("settings-nav"));
  }
  function applySettingsNavGrouping() {
    const nav = $("settings-nav");
    if (!nav) return;
    if (nav.dataset.groupedSig && nav.dataset.groupedSig === nav.dataset.pagesSig && nav.querySelector(".set-group-h")) {
      filterSettingsNav();
      return;
    }
    const buttons = [...nav.querySelectorAll(":scope > button")];
    if (!buttons.length) return;
    const keyByTitle = new Map();
    if (typeof PAGE_ORDER !== "undefined" && typeof PAGE_NAMES !== "undefined") {
      for (const k of PAGE_ORDER) keyByTitle.set((PAGE_NAMES[k] || k).toLowerCase(), k);
    }
    const byKey = new Map();
    const rest = [];
    for (const b of buttons) {
      const k = b.dataset.page || keyByTitle.get((b.textContent || "").trim().toLowerCase());
      if (k && !byKey.has(k)) byKey.set(k, b);
      else rest.push(b);
    }
    nav.textContent = "";
    for (const [gName, keys] of SET_GROUPS) {
      const groupBtns = [];
      for (const k of keys) {
        const b = byKey.get(k);
        if (!b) continue;
        byKey.delete(k);
        b.dataset.ssearch = `${gName} ${b.textContent || ""} ${k} ${SET_KEYWORDS[k] || ""}`.toLowerCase();
        groupBtns.push(b);
      }
      if (!groupBtns.length) continue;
      nav.appendChild(el("div", "set-group-h", gName));
      for (const b of groupBtns) nav.appendChild(b);
    }
    for (const [k, b] of byKey.entries()) {
      b.dataset.ssearch = `${b.textContent || ""} ${k} ${SET_KEYWORDS[k] || ""}`.toLowerCase();
      rest.push(b);
    }
    for (const b of rest) {
      if (!b.dataset.ssearch) b.dataset.ssearch = (b.textContent || "").toLowerCase();
      nav.appendChild(b);
    }
    nav.dataset.groupedSig = nav.dataset.pagesSig || "1";
    filterSettingsNav();
  }
  if (typeof layoutSettings === "function") {
    const baseLayoutSettings = layoutSettings;
    layoutSettings = function () {
      baseLayoutSettings();
      applySettingsNavGrouping();
    };
  }

  // ========================================================================
  // 8. KEYBOARD SHORTCUTS CHEAT SHEET & COMMAND PALETTE EXTENSIONS
  // ========================================================================
  function openShortcutsModal() {
    dialog("Keyboard shortcuts", (body) => {
      const grid = el("div", "kb-grid");
      const sec = (t) => grid.appendChild(el("div", "kb-sec", t));
      const row = (what, keys) => {
        grid.appendChild(el("span", "", what));
        const right = el("span");
        keys.forEach((k) => right.appendChild(el("span", "kbd", k)));
        grid.appendChild(right);
      };
      sec("Navigation & Workspace");
      row("Command palette", ["Ctrl", "K / P"]);
      row("Turn timeline jump", ["Ctrl", "J"]);
      row("Global BM25 search (all chats)", ["Ctrl", "Shift", "F"]);
      row("Usage analytics dashboard", ["Ctrl", "Shift", "U"]);
      row("Toggle sidebar", ["Ctrl", "B"]);
      row("Workspace inspector (Diffs, Files, Code, Checkpoints)", ["Ctrl", "Shift", "D"]);
      row("Find in conversation", ["Ctrl", "F"]);
      row("New conversation", ["Ctrl", "N"]);
      row("Settings", ["Ctrl", ","]);
      row("Keyboard shortcuts", ["Ctrl", "/"]);
      sec("Prompt & Steering");
      row("Mention files, @git, @diagnostics, @symbol", ["@"]);
      row("Inline shell command (zero LLM tokens)", ["!cmd"]);
      row("Slash commands & skills", ["/"]);
      row("Cycle permission mode", ["Ctrl", "Shift", "M"]);
      row("Copy latest AI response", ["Ctrl", "Shift", "C"]);
      row("Jump to previous / next prompt", ["Alt", "↑ / ↓"]);
      row("Stop running task", ["Esc", "Esc"]);
      sec("Approvals");
      row("Allow once / Allow for session / Deny", ["Y", "A", "N"]);
      body.appendChild(grid);
    });
  }

  // Visual Turn-Timeline Jump (Ctrl+J / /jump): filterable jump + per-turn fork list for long conversations.
  function openTimelineJump() {
    const turns = [...document.querySelectorAll("#feed .msg-user:not(.queued):not(.msg-answer)")];
    if (!turns.length) return toast("No user turns in this conversation yet.");
    dialog(`Conversation timeline (${turns.length} turn${turns.length === 1 ? "" : "s"})`, (body) => {
      const filter = el("input", "field long tl-filter");
      filter.type = "search";
      filter.placeholder = "Filter turns by prompt text…";
      const list = el("div", "tl-list");
      const items = turns.map((node, idx) => ({
        idx,
        node,
        text: getUserText(node).replace(/\s+/g, " ").trim(),
      }));
      let shownItems = items;
      let tlAt = 0;
      const jumpTo = (it) => {
        if (!it) return;
        closeDialog();
        it.node.scrollIntoView({ block: "center", behavior: "smooth" });
        it.node.classList.remove("tl-flash");
        void it.node.offsetWidth;
        it.node.classList.add("tl-flash");
        setTimeout(() => it.node.classList.remove("tl-flash"), 1600);
      };
      const syncTlActive = () => {
        let activeRow = null;
        list.querySelectorAll(".tl-row").forEach((r, i) => {
          const on = i === tlAt;
          r.classList.toggle("on", on);
          if (on) activeRow = r;
        });
        if (activeRow) activeRow.scrollIntoView({ block: "nearest" });
      };
      const render = (q) => {
        list.textContent = "";
        const needle = (q || "").trim().toLowerCase();
        shownItems = needle ? items.filter((it) => it.text.toLowerCase().includes(needle) || String(it.idx + 1) === needle) : items;
        tlAt = 0;
        if (!shownItems.length) {
          list.appendChild(el("div", "d", "No matching turns."));
          return;
        }
        shownItems.forEach((it, pos) => {
          const row = el("div", "tl-row" + (pos === tlAt ? " on" : ""));
          const go = el("button", "tl-main");
          go.type = "button";
          go.append(
            el("span", "tl-num mono", `#${it.idx + 1}`),
            el("span", "tl-txt", it.text.length > 140 ? `${it.text.slice(0, 140)}…` : (it.text || "(attachment)"))
          );
          go.addEventListener("click", () => jumpTo(it));
          const fk = el("button", "btn tl-fork", "Fork");
          fk.type = "button";
          fk.title = `Fork a new branch from turn #${it.idx + 1}`;
          fk.addEventListener("click", () => {
            if (S.busy) return toast("Stop the current task before forking.");
            closeDialog();
            post({ t: "cmd", cmd: { Fork: { index: it.idx, label: null } } });
          });
          row.append(go, fk);
          list.appendChild(row);
        });
      };
      filter.addEventListener("input", () => render(filter.value));
      filter.addEventListener("keydown", (e) => {
        if (!shownItems.length) return;
        if (e.key === "ArrowDown") { e.preventDefault(); tlAt = (tlAt + 1) % shownItems.length; syncTlActive(); }
        else if (e.key === "ArrowUp") { e.preventDefault(); tlAt = (tlAt - 1 + shownItems.length) % shownItems.length; syncTlActive(); }
        else if (e.key === "Enter") { e.preventDefault(); jumpTo(shownItems[tlAt]); }
      });
      body.append(filter, list);
      render("");
      setTimeout(() => filter.focus(), 20);
    });
  }
  window.openTimelineJump = openTimelineJump;
  window.openShortcutsModal = openShortcutsModal;
  window.openWorkspaceFile = openFilePreview;
  window.openDiffInspector = () => openInspector("changes");
  window.openUsagePopover = () => { const pop = $("usage-pop"); if (pop) { drawUsagePopover(); pop.hidden = false; } };
  window.insertStudioMention = insertMention;

  function openRulesSettings() {
    if ($("open-settings")) $("open-settings").click();
    setTimeout(() => {
      if (typeof showSettingsPage === "function") showSettingsPage("rules");
      else {
        const rb = [...document.querySelectorAll("#settings-nav button")].find((b) => b.dataset.page === "rules" || (b.textContent || "").includes("Permission rules"));
        if (rb) rb.click();
      }
    }, 30);
  }
  window.openRulesSettings = openRulesSettings;

  function openLspInspector() {
    openInspector("lsp");
    post({ t: "lsp_snapshot", q: ST.lspQuery || "" });
  }
  window.openLspInspector = openLspInspector;

  // Safe DOM text highlighter (never uses innerHTML on untrusted snippets).
  function appendHighlighted(parent, text, query) {
    const terms = String(query || "").trim().toLowerCase().split(/\s+/).filter((t) => t.length >= 2);
    if (!terms.length) { parent.appendChild(document.createTextNode(text)); return; }
    const escRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const re = new RegExp(`(${terms.map(escRe).join("|")})`, "gi");
    const parts = String(text || "").split(re);
    for (let i = 0; i < parts.length; i++) {
      if (!parts[i]) continue;
      if (i % 2 === 1) parent.appendChild(el("mark", "gs-hi", parts[i]));
      else parent.appendChild(document.createTextNode(parts[i]));
    }
  }

  // Flagship Global Cross-Session BM25 Search Modal (Ctrl+Shift+F / /search)
  function openGlobalSearchModal(initialQuery) {
    const state = { q: String(initialQuery || ""), projectOnly: false, days: null, hits: [], at: 0, loading: false, previewId: null, previewText: "" };
    ST.bm25State = state;
    dialog("Search across all conversations (BM25)", (body) => {
      const top = el("div", "gs-top");
      const inp = el("input", "field long gs-input");
      inp.type = "search";
      inp.placeholder = "Search keywords across every saved conversation…";
      inp.value = state.q;
      top.appendChild(inp);

      const filters = el("div", "gs-filters");
      const scopeBtn = el("button", "sk-pill", "All workspaces");
      scopeBtn.type = "button";
      scopeBtn.setAttribute("aria-pressed", "false");
      scopeBtn.addEventListener("click", () => {
        state.projectOnly = !state.projectOnly;
        scopeBtn.textContent = state.projectOnly ? "This workspace only" : "All workspaces";
        scopeBtn.setAttribute("aria-pressed", String(state.projectOnly));
        runQuery();
      });
      filters.appendChild(scopeBtn);

      for (const [dVal, dLabel] of [[null, "Any time"], [7, "7d"], [30, "30d"]]) {
        const b = el("button", "sk-pill", dLabel);
        b.type = "button";
        b.dataset.days = dVal == null ? "" : String(dVal);
        b.setAttribute("aria-pressed", String(state.days === dVal));
        b.addEventListener("click", () => {
          state.days = dVal;
          for (const x of filters.querySelectorAll("button[data-days]")) x.setAttribute("aria-pressed", String(x === b));
          runQuery();
        });
        filters.appendChild(b);
      }
      state.role = null;
      for (const [rVal, rLabel] of [[null, "Any role"], ["user", "User"], ["assistant", "Assistant"], ["tool", "Tools"]]) {
        const b = el("button", "sk-pill", rLabel);
        b.type = "button";
        b.dataset.role = rVal == null ? "" : rVal;
        b.setAttribute("aria-pressed", String(state.role === rVal));
        b.addEventListener("click", () => {
          state.role = rVal;
          for (const x of filters.querySelectorAll("button[data-role]")) x.setAttribute("aria-pressed", String(x === b));
          runQuery();
        });
        filters.appendChild(b);
      }

      const list = el("div", "gs-list");
      const preview = el("pre", "gs-preview");
      preview.hidden = true;

      const openHit = (hit) => {
        if (!hit) return;
        if (S.busy) return toast("Wait for the current task to finish before resuming another session.");
        closeDialog();
        ST.bm25State = null;
        post({ t: "resume", id: hit.id });
      };

      const render = () => {
        list.textContent = "";
        if (!state.q.trim()) {
          list.appendChild(el("div", "gs-empty", "Instant indexed BM25+ search across all saved conversations. Supports \"exact phrase\", -exclude, file:name, role:user|assistant, project:name, days:7."));
          preview.hidden = true;
          return;
        }
        if (state.loading) {
          list.appendChild(el("div", "gs-empty", "Searching saved conversations…"));
          return;
        }
        if (!state.hits.length) {
          list.appendChild(el("div", "gs-empty", `No past conversations matched "${state.q.trim()}".`));
          preview.hidden = true;
          return;
        }
        state.at = Math.max(0, Math.min(state.at, state.hits.length - 1));
        state.hits.forEach((h, idx) => {
          const card = el("div", "gs-card" + (idx === state.at ? " on" : ""));
          const head = el("div", "gs-card-head");
          const title = el("button", "gs-title");
          title.type = "button";
          appendHighlighted(title, h.title || h.id, state.q);
          title.addEventListener("click", () => openHit(h));
          const acts = el("div", "gs-acts");
          const prevB = el("button", "btn small ghost", state.previewId === h.id ? "Hide" : "Preview");
          prevB.type = "button";
          prevB.addEventListener("click", () => {
            if (state.previewId === h.id) {
              state.previewId = null;
              preview.hidden = true;
              render();
              return;
            }
            state.previewId = h.id;
            state.previewText = "Loading excerpt…";
            preview.hidden = false;
            preview.textContent = state.previewText;
            post({ t: "session_excerpt", id: h.id, q: state.q.trim() });
            render();
          });
          const goB = el("button", "btn small primary", "Resume");
          goB.type = "button";
          goB.addEventListener("click", () => openHit(h));
          acts.append(prevB, goB);
          head.append(title, acts);
          const meta = el("div", "gs-meta");
          const folder = String(h.cwd || "").replace(/\\/g, "/").split("/").filter(Boolean).pop() || "";
          meta.append(
            el("span", "mono", folder),
            el("span", "", typeof ago === "function" ? ago(h.updated) : ""),
            el("span", "gs-score mono", `score ${Number(h.score || 0).toFixed(1)}`)
          );
          card.append(head, meta);
          if (Array.isArray(h.snippets) && h.snippets.length) {
            const snBox = el("div", "gs-snips");
            for (const sn of h.snippets.slice(0, 2)) {
              const p = el("div", "gs-snip");
              appendHighlighted(p, sn, state.q);
              snBox.appendChild(p);
            }
            card.appendChild(snBox);
          }
          list.appendChild(card);
        });
        const activeCard = list.querySelector(".gs-card.on");
        if (activeCard) activeCard.scrollIntoView({ block: "nearest" });
      };

      state.render = render;
      state.setExcerpt = (id, text) => {
        if (state.previewId !== id) return;
        state.previewText = text;
        preview.hidden = false;
        preview.textContent = text;
      };

      let timer = null;
      const runQuery = () => {
        const q = state.q.trim();
        if (!q) { state.hits = []; state.loading = false; render(); return; }
        state.loading = true;
        render();
        const seq = ++ST.bm25Seq;
        post({ t: "search_bm25", seq, q, project_only: state.projectOnly, days: state.days, role: state.role });
      };

      inp.addEventListener("input", () => {
        state.q = inp.value;
        state.previewId = null;
        preview.hidden = true;
        clearTimeout(timer);
        timer = setTimeout(runQuery, 120);
      });
      inp.addEventListener("keydown", (e) => {
        if (e.key === "ArrowDown" && state.hits.length) { e.preventDefault(); state.at = (state.at + 1) % state.hits.length; render(); }
        else if (e.key === "ArrowUp" && state.hits.length) { e.preventDefault(); state.at = (state.at - 1 + state.hits.length) % state.hits.length; render(); }
        else if (e.key === "Enter" && state.hits[state.at]) { e.preventDefault(); openHit(state.hits[state.at]); }
      });

      body.append(top, filters, list, preview);
      if (state.q.trim()) runQuery();
      else render();
      setTimeout(() => inp.focus(), 20);
    });
  }
  window.openGlobalSearchModal = openGlobalSearchModal;

  // Interactive Cross-Session Usage Analytics Dashboard Modal (Ctrl+Shift+U / /stats)
  function fmtTokShort(n) {
    n = Number(n) || 0;
    if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`;
    if (n >= 1e6) return `${(n / 1e6).toFixed(2)}M`;
    if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
    return String(n);
  }
  function openAnalyticsModal(initialDays) {
    const state = { days: initialDays || null, stats: null, loading: true };
    ST.statsState = state;
    dialog("Usage analytics", (body) => {
      const tabs = el("div", "gs-filters");
      const content = el("div", "an-body");
      const load = (days) => {
        state.days = days;
        state.loading = true;
        for (const b of tabs.querySelectorAll("button")) b.setAttribute("aria-pressed", String(b.dataset.days === (days == null ? "" : String(days))));
        render();
        post({ t: "q", what: "usage_stats", days });
      };
      for (const [dVal, label] of [[7, "Last 7 days"], [30, "Last 30 days"], [90, "Last 90 days"], [null, "All time"]]) {
        const b = el("button", "sk-pill", label);
        b.type = "button";
        b.dataset.days = dVal == null ? "" : String(dVal);
        b.addEventListener("click", () => load(dVal));
        tabs.appendChild(b);
      }

      const render = () => {
        content.textContent = "";
        if (state.loading || !state.stats) {
          content.appendChild(el("div", "gs-empty", "Computing analytics across saved sessions…"));
          return;
        }
        const st = state.stats;
        const cachePct = st.input_tokens > 0 ? Math.round((st.cached_tokens * 100) / st.input_tokens) : 0;
        const kpis = el("div", "an-kpis");
        const kpi = (label, val, sub) => {
          const c = el("div", "an-kpi");
          c.append(el("div", "an-kpi-l", label), el("div", "an-kpi-v mono", val), el("div", "an-kpi-s", sub));
          return c;
        };
        kpis.append(
          kpi("Sessions", String(st.sessions || 0), `${st.total_turns || 0} user turns`),
          kpi("Input tokens", fmtTokShort(st.input_tokens), `${fmtTokShort(st.output_tokens)} output`),
          kpi("Prompt cache", `${cachePct}%`, `${fmtTokShort(st.cached_tokens)} cached`),
          kpi("Estimated value", `$${Number(st.cost_usd || 0).toFixed(2)}`, "Subscriptions & local = $0")
        );
        content.appendChild(kpis);

        const drawBars = (heading, rows) => {
          if (!rows.length) return;
          content.appendChild(el("div", "sub", heading));
          const max = Math.max(1, ...rows.map((r) => r.count));
          const list = el("div", "an-bars");
          for (const r of rows.slice(0, 8)) {
            const item = el("div", "an-bar-row");
            const lbl = el("div", "an-bar-top");
            lbl.append(el("span", "an-bar-name mono", r.name), el("span", "an-bar-meta mono", r.meta));
            const track = el("div", "an-track");
            const fill = el("div", "an-fill");
            fill.style.width = `${Math.max(4, Math.round((r.count * 100) / max))}%`;
            track.appendChild(fill);
            item.append(lbl, track);
            list.appendChild(item);
          }
          content.appendChild(list);
        };

        const models = (st.models || []).map(([m, c, usd]) => ({
          name: m,
          count: c,
          meta: `${c} session${c === 1 ? "" : "s"}${usd > 0 ? ` · $${Number(usd).toFixed(2)}` : ""}`,
        }));
        const projects = (st.projects || []).map(([p, c]) => ({
          name: String(p).replace(/\\/g, "/").split("/").filter(Boolean).slice(-2).join("/") || p,
          count: c,
          meta: `${c} session${c === 1 ? "" : "s"}`,
        }));
        drawBars("Top models", models);
        drawBars("Top workspaces", projects);
      };
      state.render = render;
      body.append(tabs, content);
      load(state.days);
    });
  }
  window.openAnalyticsModal = openAnalyticsModal;
  window.onUsageStatsData = function (data) {
    if (!ST.statsState || !data) return;
    ST.statsState.stats = data.stats || null;
    ST.statsState.loading = false;
    if (ST.statsState.render) ST.statsState.render();
  };

  if (typeof paletteCommands === "function") {
    const basePaletteCommands = paletteCommands;
    paletteCommands = function () {
      const list = basePaletteCommands();
      const extra = [
        { kind: "View", name: "Workspace inspector: Changes & Diffs", about: "Ctrl+Shift+D", run: () => toggleInspector("changes") },
        { kind: "View", name: "Workspace inspector: Project Files", about: "Browse and preview files", run: () => openInspector("files") },
        { kind: "View", name: "Workspace inspector: Code & LSP Symbols", about: "/lsp · servers & symbols", run: openLspInspector },
        { kind: "View", name: "Workspace inspector: Checkpoints", about: "Session undo timeline", run: () => openInspector("checkpoints") },
        { kind: "View", name: "Jump to turn in conversation timeline", about: "Ctrl+J · /jump", run: openTimelineJump },
        { kind: "View", name: "Toggle sidebar", about: "Ctrl+B", run: () => setSideCollapsed(!$("shell").classList.contains("side-collapsed")) },
        { kind: "View", name: "Find in conversation", about: "Ctrl+F", run: openFind },
        { kind: "View", name: "Switch light / dark theme", about: "Toggle appearance", run: () => { const sw = document.querySelector('.theme-switch button[aria-pressed="false"]'); if (sw) sw.click(); } },
        { kind: "Session", name: "Fork conversation into a new branch", about: "/fork — keep original intact", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "cmd", cmd: { Fork: { index: null, label: null } } }); } },
        { kind: "Session", name: "Export conversation as HTML", about: "/export conversation.html", run: () => post({ t: "cmd", cmd: { Export: "conversation.html" } }) },
        { kind: "Session", name: "Usage analytics dashboard (tokens, cache & cost)", about: "Ctrl+Shift+U · /stats", run: () => openAnalyticsModal(null) },
        { kind: "Session", name: "Search across all past conversations (BM25)", about: "Ctrl+Shift+F · /search", run: () => openGlobalSearchModal("") },
        { kind: "Workspace", name: "Attach read-only reference project", about: "Choose a folder for the lead to search by name", run: () => post({ t: "reference_folder" }) },
        { kind: "Workspace", name: "Run project checks / lint / build", about: "/check — auto-detect Cargo, npm, pytest, go", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "cmd", cmd: { Check: "" } }); } },
        { kind: "Workspace", name: "Run project test suite", about: "/test — run tests and report failures", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "cmd", cmd: { Check: "test" } }); } },
        { kind: "Session", name: "Undo last checkpoint (one-step rewind)", about: "/undo", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "cmd", cmd: { Undo: null } }); } },
        { kind: "Session", name: "Context window & token breakdown", about: "/context", run: () => { const pop = $("usage-pop"); if (pop) { drawUsagePopover(); pop.hidden = false; } } },
        { kind: "Workspace", name: "Initialize project instructions (AGENTS.md)", about: "/init", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "cmd", cmd: "Init" }); } },
        { kind: "Workspace", name: "Inspect loaded project instructions", about: "/instructions — AGENTS.md, CLAUDE.md, scoped rules", run: () => post({ t: "cmd", cmd: "Instructions" }) },
        { kind: "Workspace", name: "Permission rules (allow / ask / deny globs)", about: "Settings → Permission rules", run: openRulesSettings },
        { kind: "Workspace", name: "Run inline shell command (!cmd)", about: "Zero LLM tokens · injects output into chat", run: () => { const i = $("input"); i.value = "!"; grow(); i.focus(); i.setSelectionRange(1, 1); } },
        { kind: "Local", name: "Unload local models (free GPU / RAM)", about: "/unload", run: () => { if (S.busy) return toast("Wait for the current task to finish first."); post({ t: "do", what: "local_unload" }); } },
        { kind: "Help", name: "Keyboard shortcuts", about: "Ctrl+/", run: openShortcutsModal },
      ];
      for (const c of extra) c._q = `${c.kind} ${c.name} ${c.about}`.toLowerCase();
      return [...extra, ...list];
    };
  }

  // Esc for the account menu, the find bar and the usage popover. app.js's Esc listener is on the document before this
  // file's (index.html order), so it calls this before it says No to a waiting permission or counts a press towards
  // stopping the task, and one press closes one of them only: the one that has focus, else the one drawn on top
  // (.acct-pop z-index 80 > #find-bar 45 > the composer's #usage-pop). Focus that was inside goes back to what opened it
  // (WAI-ARIA APG Menu Button and Dialog). Says whether one was closed.
  window.closeStudioPopups = function () {
    const at = document.activeElement;
    const open = [acctPop, $("find-bar"), $("usage-pop")].filter((p) => p && !p.hidden && p.getClientRects().length);
    if (!open.length) return false;
    const pop = open.find((p) => p.contains(at)) || open[0];
    if (pop.id === "find-bar") { closeFind(); return true; }
    const inside = pop.contains(at);
    if (pop === acctPop) setAcctPopOpen(false);
    else pop.hidden = true;
    if (inside) {
      const opener = pop === acctPop ? $("account") : $("usage");
      const to = opener && opener.tabIndex >= 0 && opener.offsetParent !== null ? opener : $("input");
      if (to) to.focus({ preventScroll: true });
    }
    return true;
  };

  // Global Studio hotkeys (scoped so they never hijack open modals, Settings, or Command Palette)
  const MODES = ["ask", "auto-edit", "plan", "full"];
  document.addEventListener("keydown", (e) => {
    // Esc is app.js's: it closes the account menu, the find bar or the usage popover through closeStudioPopups (above).
    if (e.key === "Escape") return;
    const overlayOpen =
      ($("settings") && !$("settings").hidden) ||
      ($("modal") && !$("modal").hidden) ||
      ($("media-lightbox") && !$("media-lightbox").hidden) ||
      ($("signin") && !$("signin").hidden) ||
      !!(window.crewPage && window.crewPage.state && window.crewPage.state.open) ||
      !!(window.channelsPage && window.channelsPage.state && window.channelsPage.state.open) ||
      !!(window.marketplacePage && window.marketplacePage.state && window.marketplacePage.state.open) ||
      !!document.querySelector(".palette:not([hidden])");
    if (overlayOpen) return;
    const mod = e.ctrlKey || e.metaKey;
    if (mod && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "b") {
      e.preventDefault();
      if (window.innerWidth <= 860 && typeof setSideOpen === "function") setSideOpen(!$("shell").classList.contains("side-open"));
      else setSideCollapsed(!$("shell").classList.contains("side-collapsed"));
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "d") {
      e.preventDefault();
      toggleInspector();
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openGlobalSearchModal("");
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "u") {
      e.preventDefault();
      openAnalyticsModal(null);
    } else if (mod && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openFind();
    } else if (mod && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "j") {
      e.preventDefault();
      openTimelineJump();
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "m") {
      e.preventDefault();
      const cur = (S.state && S.state.mode) || "ask";
      const next = MODES[(MODES.indexOf(cur) + 1) % MODES.length];
      const btn = document.querySelector(`#mode button[data-mode="${next}"]`);
      if (btn) btn.click();
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "c") {
      const sel = window.getSelection ? String(window.getSelection()) : "";
      if (sel) return;
      const replies = document.querySelectorAll("#feed .msg-ai");
      const last = replies[replies.length - 1];
      if (!last) return;
      e.preventDefault();
      const rawMd = typeof last.dataset?.raw === "string" && last.dataset.raw.trim() ? last.dataset.raw.trim() : null;
      let txt = rawMd;
      if (!txt) {
        const clone = last.cloneNode(true);
        clone.querySelectorAll(".turn-acts, .code-head, .code-expand, .copy, .fc-tray, .msg-bar, .code-ln").forEach((x) => x.remove());
        txt = clone.innerText.trim();
      }
      if (txt) navigator.clipboard.writeText(txt).then(() => toast("Copied latest AI response."));
    } else if (mod && !e.shiftKey && !e.altKey && e.key === "/") {
      e.preventDefault();
      openShortcutsModal();
    } else if (e.altKey && !mod && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      const msgs = [...document.querySelectorAll("#feed .msg-user")];
      if (!msgs.length) return;
      e.preventDefault();
      const sc = $("scroll");
      const scRect = sc.getBoundingClientRect();
      let target = null;
      if (e.key === "ArrowUp") {
        for (let i = msgs.length - 1; i >= 0; i--) {
          if (msgs[i].getBoundingClientRect().top < scRect.top - 8) { target = msgs[i]; break; }
        }
      } else {
        for (let i = 0; i < msgs.length; i++) {
          if (msgs[i].getBoundingClientRect().top > scRect.top + 16) { target = msgs[i]; break; }
        }
      }
      if (target) target.scrollIntoView({ block: "start", behavior: "smooth" });
    }
  });

  // ========================================================================
  // 9. HOOK INTO ENGINE EVENTS & STUDIO IPC MESSAGES
  // ========================================================================
  const prevOnEvent = typeof onEvent === "function" ? onEvent : null;
  if (prevOnEvent) {
    onEvent = function (e) {
      const finishedTool = (e && typeof e === "object" && e.ToolFinished) ? S.tools.get(e.ToolFinished.id) : null;
      prevOnEvent(e);
      if (e && typeof e === "object") {
        if (e.Usage) {
          ST.lastTotals = e.Usage;
          if ($("usage-pop") && !$("usage-pop").hidden) drawUsagePopover();
        }
        if (e.Checkpoints) {
          drawTopWorkspace();
          syncRewindButtons();
          if (ST.insOpen && ST.insTab === "checkpoints") drawInspector();
        }
        if (e.TurnFinished) {
          if (!S.loading && !S.replaying) {
            refreshGit(false);
            if (ST.insOpen && ST.insTab === "changes" && ST.diffPath) post({ t: "git_diff", path: ST.diffPath, scope: ST.diffScope });
          }
        } else if (e.ToolFinished) {
          // Only re-poll git when a tool could have modified the working tree (skip Read/Web/Browser/etc. and replay).
          const mayMutate = !finishedTool || finishedTool.kind === "Write" || finishedTool.kind === "Shell" || finishedTool.kind === "Server";
          if (!S.loading && !S.replaying && mayMutate) refreshGit(false);
        }
        if (e.State) {
          if ($("usage-pop") && !$("usage-pop").hidden) drawUsagePopover();
          if (e.State.cwd && e.State.cwd !== ST.gitCwd) {
            ST.gitCwd = e.State.cwd;
            ST.diffPath = null;
            ST.diffData = null;
            ST.preview = null;
            ST._insGitSig = "";
            if (!S.loading) refreshGit(true);
          }
        }
      }
    };
  }

  const prevAfterLoad = window.afterLoad;
  window.afterLoad = function () {
    // Enhance synchronously before #scroll jumps to bottom and #main fades in, eliminating 1-frame code-block collapse flashes.
    enhanceFeedNode($("feed"));
    if (prevAfterLoad) prevAfterLoad();
    drawTopWorkspace();
    refreshGit(true);
  };

  window.onStudioMsg = function (m) {
    switch (m.t) {
      case "drag":
        if ($("drop-veil")) $("drop-veil").hidden = !m.on;
        break;
      case "git_info": {
        ST.git = m.data || null;
        drawTopWorkspace();
        if (ST.insOpen && ST.insTab === "changes") {
          const activeF = ST.diffPath && ST.git && Array.isArray(ST.git.files) ? ST.git.files.find((f) => f.path === ST.diffPath) : null;
          const activeSig = activeF ? `${activeF.path}:${activeF.status}:${activeF.staged ? 1 : 0}:${activeF.unstaged ? 1 : 0}:${activeF.added}:${activeF.removed}` : "";
          if (activeF && activeSig !== ST._lastDiffFileSig) {
            ST._lastDiffFileSig = activeSig;
            post({ t: "git_diff", path: ST.diffPath, scope: ST.diffScope });
          }
          drawInspector();
        }
        break;
      }
      case "git_committed":
        ST.committing = false;
        if (!m.error) ST.commitMsg = "";
        if (ST.insOpen && ST.insTab === "changes") drawInspector(true);
        break;
      case "session_pinned": {
        const hit = (S.sessions || []).find((s) => s.id === m.id);
        if (hit) hit.pinned = !!m.pinned;
        if (typeof drawSessions === "function") drawSessions();
        break;
      }
      case "git_diff":
        if (!ST.diffPath || !m.data || m.data.path === ST.diffPath || !m.data.path) {
          ST.diffData = m.data || { diff: "" };
          if (ST.insOpen && ST.insTab === "changes") drawInspector();
        }
        break;
      case "files_search":
        if (m.seq === ST.mentionSeq && ST.mentionOpen) {
          mentionChoices((m.data && m.data.files) || []);
        }
        if (m.seq === ST.fileSearchSeq) {
          ST.fileList = (m.data && m.data.files) || [];
          ST.fileTotal = (m.data && m.data.total) || ST.fileList.length;
          if (ST.insOpen && ST.insTab === "files") {
            // Update the list in place so typing in the Files search input never loses focus!
            const body = $("ins-body");
            if (!body || !body.querySelector('input[data-ins-files-search]') || !renderInspectorFilesList(body)) {
              drawInspector();
            }
          }
        }
        break;
      case "file_read":
        ST.preview = m.data || null;
        if (ST.insOpen && ST.insTab === "files") drawInspector();
        break;
      case "search_sessions":
        if (m.seq === ST.sessionSearchSeq) {
          ST.sessionHits = m.data || null;
          applySideDecorations();
        }
        break;
      case "search_bm25":
        if (ST.bm25State && (!m.seq || m.seq === ST.bm25Seq)) {
          ST.bm25State.hits = Array.isArray(m.hits) ? m.hits : [];
          ST.bm25State.loading = false;
          if (ST.bm25State.render) ST.bm25State.render();
        }
        break;
      case "session_excerpt":
        if (ST.bm25State && ST.bm25State.setExcerpt) {
          ST.bm25State.setExcerpt(m.id, m.ok ? (m.text || "") : (m.error || "Could not read excerpt."));
        }
        break;
      case "lsp_snapshot":
        ST.lspData = m.data || { servers: [], symbols: [] };
        if (ST.insOpen && ST.insTab === "lsp") {
          const body = $("ins-body");
          if (body && body.querySelector("[data-lsp-servers]")) renderInspectorLspBody(body);
          else drawInspector(true);
        }
        break;
      case "file_outline":
        ST.fileOutline = { path: m.path || "", symbols: Array.isArray(m.symbols) ? m.symbols : [] };
        if (ST.insOpen && ST.insTab === "files" && ST.preview && ST.preview.path === ST.fileOutline.path) {
          const body = $("ins-body");
          if (body) renderInspectorFilePreview(body);
        }
        break;
      default:
        break;
    }
  };

  // Update composer hint with the new power-user shortcuts
  if ($("hint")) $("hint").textContent = window.__LS_PLATFORM === "macos"
    ? "Enter send · @ models & files · / commands · ⌘K · ⌘⇧D"
    : "Enter send · @ models & files · / commands · Ctrl+K · Ctrl+Shift+D";

  // Initial sync immediately on boot (no 300ms post-reveal layout pop-in); keep fallback poll only if boot fired earlier.
  let studioBooted = false;
  function runStudioBoot() {
    if (studioBooted) return;
    if (!S.boot || !(S.boot.ready || S.boot.signedIn)) return;
    studioBooted = true;
    clearInterval(bootPoll);
    ST.gitCwd = (S.state && S.state.cwd) || S.cwd || "";
    refreshGit(true);
    drawTopWorkspace();
    applySideDecorations();
  }
  window.onStudioBoot = runStudioBoot;
  const bootPoll = setInterval(runStudioBoot, 300);
  runStudioBoot();
})();
