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
  if (lsGet("studio_side_collapsed", false) && window.innerWidth > 860) setSideCollapsed(true);
  if ($("side-collapse")) $("side-collapse").addEventListener("click", () => setSideCollapsed(true));
  if ($("side-toggle")) {
    $("side-toggle").addEventListener("click", (e) => {
      if (window.innerWidth > 860 && $("shell").classList.contains("side-collapsed")) {
        e.stopImmediatePropagation();
        setSideCollapsed(false);
      }
    }, true);
  }

  // Filter tabs above #sessions
  const sideFilters = el("div", "side-filters");
  sideFilters.setAttribute("role", "tablist");
  for (const [key, label] of [["all", "All"], ["project", "Project"], ["active", "Active"]]) {
    const b = el("button", key === ST.sideFilter ? "on" : "", label);
    b.dataset.f = key;
    b.addEventListener("click", () => {
      ST.sideFilter = key;
      sideFilters.querySelectorAll("button").forEach((x) => x.classList.toggle("on", x.dataset.f === key));
      applySideDecorations();
    });
    sideFilters.appendChild(b);
  }
  const sessionsNav = $("sessions");
  if (sessionsNav && sessionsNav.parentNode) sessionsNav.parentNode.insertBefore(sideFilters, sessionsNav);

  function dateBucket(ts, active) {
    if (active) return "Active";
    if (!ts) return "Today";
    const now = new Date();
    const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
    if (ts >= startToday) return "Today";
    if (ts >= startToday - 86400) return "Yesterday";
    if (ts >= startToday - 7 * 86400) return "Previous 7 days";
    return "Older";
  }

  function applySideDecorations() {
    const box = $("sessions");
    if (!box) return;
    const find = ($("find")?.value || "").trim().toLowerCase();
    const hereKey = typeof keyOf === "function" && typeof nowCwd === "function" ? keyOf(nowCwd()) : "";
    const byId = new Map((S.sessions || []).map((s) => [s.id, s]));
    const rows = [...box.querySelectorAll(":scope > .session.row:not(.going)")];
    let activeCount = 0;
    let visibleCount = 0;
    const plan = [];
    const sigParts = [ST.sideFilter, find, hereKey];
    let lastGroup = "";
    for (const row of rows) {
      const k = row.dataset.key || "";
      const s = byId.get(k);
      const isCur = k === "cur" || row.classList.contains("current");
      // projects.js marks active rows with `.live` and `.waiting` (not `.working`).
      const isActive = row.classList.contains("live") || row.classList.contains("waiting");
      if (isActive) activeCount++;
      const rowCwd = s ? s.cwd : (typeof nowCwd === "function" ? nowCwd() : "");
      let hide = false;
      if (ST.sideFilter === "project" && hereKey && typeof keyOf === "function") {
        hide = !isCur && keyOf(rowCwd) !== hereKey;
      } else if (ST.sideFilter === "active") {
        hide = !isActive;
      }
      if (row.hidden !== hide) row.hidden = hide;
      if (hide) { sigParts.push(`${k}:0`); continue; }
      visibleCount++;
      const g = find ? "" : dateBucket(s ? s.updated : Date.now() / 1000, isActive);
      sigParts.push(`${k}:1:${g}`);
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
      extraHits = (ST.sessionHits.hits || []).filter((h) => !shownIds.has(h.id) && h.snippet);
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
  if ($("account")) {
    $("account").addEventListener("click", (e) => {
      e.stopPropagation();
      const willOpen = acctPop.hidden;
      if (willOpen) drawAcctPop();
      acctPop.hidden = !willOpen;
    });
  }
  document.addEventListener("mousedown", (e) => {
    if (!acctPop.hidden && !acctPop.contains(e.target) && e.target !== $("account") && !$("account")?.contains(e.target)) acctPop.hidden = true;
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
      if (ST.insTab === "changes") { refreshGit(true); if (ST.diffPath) post({ t: "git_diff", path: ST.diffPath }); }
      else if (ST.insTab === "files") { requestFiles(ST.fileQuery); if (ST.preview && ST.preview.path) post({ t: "file_read", path: ST.preview.path }); }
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

  function renderUnifiedDiff(diffText, ext) {
    const table = el("table", "diff-table");
    const tb = document.createElement("tbody");
    let oldN = 0, newN = 0;
    // readDiff (app.js) knows where each hunk starts and ends: only a heading outside a hunk is left out, so a
    // removed "-- note" or an added "++i" is shown and counted, and a line of neither file gets no number.
    for (const { line: raw, kind } of readDiff(diffText)) {
      if (kind === "file" || (kind === "meta" && (raw.startsWith("diff --git") || raw.startsWith("index ")))) continue;
      const tr = document.createElement("tr");
      if (kind === "hunk") {
        const m = raw.match(/@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
        if (m) { oldN = +m[1]; newN = +m[2]; }
        tr.className = "diff-row hunk";
        tr.append(el("td", "diff-ln", "…"), el("td", "diff-ln", "…"), el("td", "diff-txt", raw));
      } else if (kind === "add") {
        tr.className = "diff-row add";
        const txt = el("td", "diff-txt");
        txt.innerHTML = "+" + (window.highlight ? window.highlight(raw.slice(1), ext) : esc(raw.slice(1)));
        tr.append(el("td", "diff-ln", ""), el("td", "diff-ln", String(newN++)), txt);
      } else if (kind === "del") {
        tr.className = "diff-row del";
        const txt = el("td", "diff-txt");
        txt.innerHTML = "−" + (window.highlight ? window.highlight(raw.slice(1), ext) : esc(raw.slice(1)));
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
    for (let i = 0; i < left.length; i++) {
      const [lc, lln, lb] = left[i];
      const [rc, rln, rb] = right[i];
      const tr = el("tr", "diff-row");
      if (lc === "hunk") {
        const td = el("td", "diff-txt hunk", lb);
        td.colSpan = 4;
        tr.appendChild(td);
      } else {
        const ltd = el("td", `diff-txt${lc ? " " + lc : ""}`);
        ltd.innerHTML = lb ? (window.highlight ? window.highlight(lb, ext) : esc(lb)) : "";
        const rtd = el("td", `diff-txt${rc ? " " + rc : ""}`);
        rtd.innerHTML = rb ? (window.highlight ? window.highlight(rb, ext) : esc(rb)) : "";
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

  function openDiffFor(path) {
    ST.diffPath = path;
    ST.diffData = null;
    post({ t: "git_diff", path });
    drawInspector();
  }

  function openFilePreview(path, line) {
    ST.insTab = "files";
    ST.preview = { path, loading: true, line: line || null };
    openInspector("files");
    post({ t: "file_read", path, ...(line ? { line } : {}) });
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
    const prevSig = `${p.path}|${p.loading ? 1 : 0}|${p.error || ""}|${p.binary ? 1 : 0}|${p.size || 0}|${p.line || ""}|${(p.content || "").length}`;
    if (existing && ST._insPreviewSig === prevSig) return;
    ST._insPreviewSig = prevSig;

    const keepScroll = existing && existing.dataset.path === p.path ? (existing.querySelector(".ins-diff-scroll")?.scrollTop || 0) : 0;
    const pane = el("div", "ins-pane");
    pane.dataset.path = p.path || "";
    const ph = el("div", "ins-pane-head");
    ph.appendChild(el("span", "ins-pane-path", p.path));
    const mentionB = el("button", "ins-btn", "@Mention");
    mentionB.addEventListener("click", () => insertMention(p.path));
    const openB = el("button", "ins-btn", "Open");
    openB.addEventListener("click", () => post({ t: "open_path", path: p.path }));
    const closeB = el("button", "ins-btn", "×");
    closeB.addEventListener("click", () => { ST.preview = null; renderInspectorFilePreview(body); });
    ph.append(mentionB, openB, closeB);
    pane.appendChild(ph);
    const sc = el("div", "ins-diff-scroll");
    if (p.loading) sc.appendChild(el("div", "ins-empty", "Loading file…"));
    else if (p.error) sc.appendChild(el("div", "ins-empty", p.error));
    else if (p.binary) sc.appendChild(el("div", "ins-empty", `Binary file (${Math.round((p.size || 0) / 1024)} KB).`));
    else {
      const content = String(p.content || "");
      const ext = p.ext || extOf(p.path);
      const rawLines = content.split("\n");
      const maxInitial = p.line ? Math.max(1000, p.line + 200) : 1000;
      const renderLines = (limit) => {
        sc.textContent = "";
        const slice = rawLines.slice(0, limit);
        const joined = slice.join("\n");
        const hlLines = window.highlight ? splitHighlightedLines(window.highlight(joined, ext)) : slice.map((l) => esc(l));
        const t = el("table", "diff-table");
        const tb2 = document.createElement("tbody");
        let targetRow = null;
        for (let idx = 0; idx < slice.length; idx++) {
          const n = idx + 1;
          const tr = el("tr", p.line === n ? "diff-row hi" : "diff-row");
          if (p.line === n) targetRow = tr;
          const td = el("td", "diff-txt");
          td.innerHTML = hlLines[idx] ?? "";
          tr.append(el("td", "diff-ln", String(n)), td);
          tb2.appendChild(tr);
        }
        t.appendChild(tb2);
        sc.appendChild(t);
        if (rawLines.length > limit) {
          const more = el("button", "code-expand", `Show all ${rawLines.length} lines`);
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
    return `${g.branch || ""}|${g.ahead || 0}|${g.behind || 0}|${g.added || 0}|${g.removed || 0}|` + (g.files || []).map((f) => `${f.path}:${f.status}:${f.staged ? 1 : 0}:${f.added || 0}:${f.removed || 0}`).join(",");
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
        post({ t: "git_diff", path: ST.diffPath });
      } else if (!files.length) {
        ST.diffPath = null;
        ST.diffData = null;
      }
      const d = ST.diffData;
      const sig = `${gitSigOf(ST.git)}||${ST.diffPath || ""}|${ST.diffSplit ? 1 : 0}|${d ? (d.binary ? "B" : d.error ? "E:" + d.error : "D:" + (d.diff || "").length + ":" + (d.diff || "").slice(0, 64) + ":" + (d.diff || "").slice(-64)) : "L"}`;
      if (!force && ST._insTab === "changes" && ST._insGitSig === sig) return;
      const prevListTop = ST._insTab === "changes" ? (body.querySelector(".ins-list")?.scrollTop || 0) : 0;
      const prevDiffTop = (ST._insTab === "changes" && ST._lastDiffPath === ST.diffPath) ? (body.querySelector(".ins-diff-scroll")?.scrollTop || 0) : 0;
      ST._insTab = "changes";
      ST._insGitSig = sig;
      ST._lastDiffPath = ST.diffPath;
      body.textContent = "";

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
      const list = el("div", "ins-list");
      list.style.maxHeight = ST.diffPath ? "36%" : "none";
      list.style.overflowY = "auto";
      for (const f of files) {
        const btn = el("button", "ins-file" + (ST.diffPath === f.path ? " on" : ""));
        btn.append(el("span", `st-tag st-${f.status}`, f.status));
        const name = f.path.split("/").pop();
        const dir = f.path.includes("/") ? f.path.slice(0, f.path.lastIndexOf("/")) : "";
        const p = el("span", "ins-path");
        p.append(document.createTextNode(name));
        if (dir) p.appendChild(el("span", "ins-dir", dir));
        btn.appendChild(p);
        if (f.staged) btn.appendChild(el("span", "st-staged", "Staged"));
        const st = el("span", "ws-stat");
        if (f.added) st.appendChild(el("span", "add", `+${f.added}`));
        if (f.removed) st.appendChild(el("span", "del", `−${f.removed}`));
        btn.appendChild(st);
        btn.addEventListener("click", () => openDiffFor(f.path));
        list.appendChild(btn);
      }
      body.appendChild(list);
      if (prevListTop) list.scrollTop = prevListTop;

      if (ST.diffPath) {
        const activeFile = files.find((f) => f.path === ST.diffPath);
        const isUntracked = activeFile && activeFile.status === "U";
        const pane = el("div", "ins-pane");
        const ph = el("div", "ins-pane-head");
        ph.appendChild(el("span", "ins-pane-path", ST.diffPath));
        const splitB = el("button", "ins-btn" + (ST.diffSplit ? " on" : ""), ST.diffSplit ? "Split" : "Unified");
        splitB.addEventListener("click", () => { ST.diffSplit = !ST.diffSplit; drawInspector(true); });
        const copyB = el("button", "ins-btn", "Copy diff");
        copyB.disabled = !(ST.diffData && ST.diffData.diff);
        copyB.addEventListener("click", () => {
          if (!ST.diffData || !ST.diffData.diff) return;
          navigator.clipboard.writeText(ST.diffData.diff).then(() => {
            copyB.textContent = "Copied";
            setTimeout(() => { copyB.textContent = "Copy diff"; }, 1200);
          });
        });
        const openB = el("button", "ins-btn", "Open");
        openB.addEventListener("click", () => post({ t: "open_path", path: ST.diffPath }));
        const mentionB = el("button", "ins-btn", "@Mention");
        mentionB.addEventListener("click", () => insertMention(ST.diffPath));
        const revertB = el("button", "ins-btn danger", "Revert");
        revertB.disabled = !!isUntracked;
        if (isUntracked) revertB.title = "Untracked file — not in git HEAD yet";
        revertB.addEventListener("click", () => {
          if (isUntracked) return;
          const target = ST.diffPath;
          dialog("Revert uncommitted changes", (mb) => mb.appendChild(el("p", "d", `Discard all uncommitted edits to ${target} and restore HEAD?`)), [
            ["Revert file", "bad", () => { closeDialog(); ST.diffPath = null; ST.diffData = null; post({ t: "git_revert", path: target }); }],
          ]);
        });
        ph.append(splitB, copyB, mentionB, openB, revertB);
        pane.appendChild(ph);
        const sc = el("div", "ins-diff-scroll");
        if (!ST.diffData) {
          sc.appendChild(el("div", "ins-empty", "Loading diff…"));
        } else if (ST.diffData.binary) {
          sc.appendChild(el("div", "ins-empty", "Binary file — diff preview unavailable."));
        } else if (ST.diffData.error) {
          sc.appendChild(el("div", "ins-empty", ST.diffData.error));
        } else if (!ST.diffData.diff) {
          sc.appendChild(el("div", "ins-empty", "No textual differences."));
        } else {
          const ext = extOf(ST.diffPath);
          sc.appendChild(ST.diffSplit ? renderSplitDiff(ST.diffData.diff, ext) : renderUnifiedDiff(ST.diffData.diff, ext));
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

  // ========================================================================
  // 3. INLINE @ FUZZY FILE MENTION POPOVER
  // ========================================================================
  function insertMention(path) {
    const inp = $("input");
    if (!inp) return;
    const token = `@${path} `;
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
    ST.mentionOpen = false;
    ST.mentionStart = -1;
    ST.mentionItems = [];
    if ($("mention-pop")) $("mention-pop").hidden = true;
  }

  function drawMention() {
    const pop = $("mention-pop");
    if (!pop) return;
    if (!ST.mentionOpen || !ST.mentionItems.length) { pop.hidden = true; return; }
    pop.hidden = false;
    pop.textContent = "";
    const head = el("div", "mention-head");
    head.append(el("span", "", "Mention file"), el("span", "", "Tab / Enter to insert"));
    pop.appendChild(head);
    ST.mentionAt = Math.min(ST.mentionAt, ST.mentionItems.length - 1);
    ST.mentionItems.forEach((f, idx) => {
      const b = el("button", "mention-item" + (idx === ST.mentionAt ? " on" : ""));
      b.setAttribute("role", "option");
      b.append(el("span", "mention-name", f.name));
      if (f.dir) b.appendChild(el("span", "mention-dir", f.dir));
      b.addEventListener("mousedown", (e) => { e.preventDefault(); insertMention(f.path); });
      b.addEventListener("mousemove", () => {
        if (ST.mentionAt === idx) return;
        ST.mentionAt = idx;
        pop.querySelectorAll(".mention-item").forEach((x, j) => x.classList.toggle("on", j === idx));
      });
      pop.appendChild(b);
    });
    const active = pop.querySelector(".mention-item.on");
    if (active) active.scrollIntoView({ block: "nearest" });
  }

  function syncMentionActive() {
    const pop = $("mention-pop");
    if (!pop) return;
    let active = null;
    pop.querySelectorAll(".mention-item").forEach((x, j) => {
      const on = j === ST.mentionAt;
      x.classList.toggle("on", on);
      if (on) active = x;
    });
    if (active) active.scrollIntoView({ block: "nearest" });
  }

  let mentionTimer = null;
  const inputEl = $("input");
  if (inputEl) {
    const checkMention = () => {
      const val = inputEl.value || "";
      const rawPos = inputEl.selectionStart;
      const pos = (rawPos == null || (rawPos === 0 && inputEl.selectionEnd === 0 && val.length > 0 && document.activeElement !== inputEl)) ? val.length : rawPos;
      const before = val.slice(0, pos);
      const m = before.match(/(^|\s)@([^\s@]*)$/);
      if (!m) { closeMention(); return; }
      ST.mentionOpen = true;
      ST.mentionStart = pos - m[2].length - 1;
      ST.mentionAt = 0;
      const q = m[2];
      clearTimeout(mentionTimer);
      mentionTimer = setTimeout(() => {
        const seq = ++ST.reqSeq;
        ST.mentionSeq = seq;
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
      if (!ST.mentionOpen || !ST.mentionItems.length) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault(); e.stopImmediatePropagation();
        const n = ST.mentionItems.length;
        ST.mentionAt = (ST.mentionAt + (e.key === "ArrowDown" ? 1 : -1) + n) % n;
        syncMentionActive();
      } else if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault(); e.stopImmediatePropagation();
        const pick = ST.mentionItems[ST.mentionAt];
        if (pick) insertMention(pick.path);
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
    const ctxUsed = t ? (t.context_tokens ?? t.context_used ?? 0) : 0;
    const ctxWin = t ? (t.context_window ?? 0) : 0;
    const inTok = t ? (t.input_tokens ?? t.prompt_tokens ?? 0) : 0;
    const outTok = t ? (t.output_tokens ?? t.completion_tokens ?? 0) : 0;
    const cachedTok = t ? (t.cached_tokens ?? 0) : 0;
    const cost = t ? (t.value_usd ?? t.cost_usd) : null;
    const pct = ctxWin ? Math.min(100, Math.round((ctxUsed / ctxWin) * 100)) : 0;
    const compactAt = Math.max(40, Math.min(95, Number(S.settings?.compact_at) || 80));
    const head = el("div", "u-head");
    head.append(el("span", "", "Context window"), el("span", "u-num", ctxWin ? `${fmtK(ctxUsed)} / ${fmtK(ctxWin)} · ${pct}%` : "No tokens yet"));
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
    pop.appendChild(bar);

    const grid = el("div", "u-grid");
    const row = (k, v) => { grid.append(el("span", "", k), el("span", "u-num", v)); };
    if (t) {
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
    const walker = document.createTreeWalker(feed, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
        const p = node.parentElement;
        if (!p || p.closest(".turn-acts, .code-head, .fc-actions, .fc-foot, button")) return NodeFilter.FILTER_REJECT;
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
  function jumpFind(delta) {
    const n = ST.findHits.length;
    const count = $("find-count");
    if (!n) { if (count) count.textContent = $("find-in-chat")?.value.trim() ? "0 / 0" : ""; return; }
    if (ST.findHits[ST.findAt]) ST.findHits[ST.findAt].classList.remove("cur");
    ST.findAt = (ST.findAt + delta + n) % n;
    const hit = ST.findHits[ST.findAt];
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
  function closeFind() {
    clearFindMarks();
    if ($("find-bar")) $("find-bar").hidden = true;
    if ($("input")) $("input").focus();
  }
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
  const FILE_REF_RE = /^(?:[A-Za-z0-9_.-]+\/)*[A-Za-z0-9_.-]+\.(?:rs|ts|tsx|js|jsx|mjs|cjs|py|go|json|toml|yaml|yml|md|css|html|sql|sh|ps1|c|cpp|h|hpp|java|kt|rb|php|xml|svg|txt)(?::(\d+))?$/;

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

    // 1. Code block toolbars (upgrade finalized blocks immediately, skipping only the active streaming tail)
    const pres = root.matches && root.matches("pre:not([data-studio-code])") && insideAi
      ? [root]
      : insideAi
        ? root.querySelectorAll("pre:not([data-studio-code])")
        : root.querySelectorAll(".msg-ai pre:not([data-studio-code])");
    pres.forEach((pre) => {
      if (streamingTail && streamingTail.contains(pre)) return;
      if (streamingNode && streamingNode.contains(pre) && !pre.closest(".md-blk")) return;
      upgradeCodeBlock(pre);
    });

    // 2. Clickable project file references in inline <code> (skip fenced code blocks inside <pre> / .code-body)
    const codes = insideAi
      ? root.querySelectorAll(":not(pre):not(.code-body) > code:not([data-fref])")
      : root.querySelectorAll(".msg-ai :not(pre):not(.code-body) > code:not([data-fref])");
    codes.forEach((c) => {
      if (streamingTail && streamingTail.contains(c)) return;
      if (c.closest("pre, .code-body")) return;
      c.dataset.fref = "1";
      const txt = (c.textContent || "").trim();
      const m = FILE_REF_RE.exec(txt);
      if (!m) return;
      const line = m[1] ? Number(m[1]) : null;
      const path = line ? txt.slice(0, txt.lastIndexOf(":")) : txt;
      c.classList.add("file-ref");
      c.title = `Preview ${path}${line ? ` at line ${line}` : ""}`;
      c.addEventListener("click", () => openFilePreview(path, line));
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
        const del = el("button", "del", "Delete");
        del.title = "Delete this message and its reply from chat and AI context";
        del.addEventListener("click", () => confirmDeleteUserMessage(u));
        acts.append(cp, ed, re, del);
      } else {
        acts.append(cp);
      }
      const firstLine = getUserText(u).split(/\r?\n/)[0].trim().slice(0, 70);
      const cpMatch = (S.checkpoints || []).find((c) => c.label && firstLine && (c.label === firstLine || firstLine.startsWith(c.label.replace(/…$/, ""))));
      if (cpMatch) {
        const rw = el("button", "", "Rewind");
        rw.title = `Rewind files to before this prompt (checkpoint #${cpMatch.id})`;
        rw.addEventListener("click", () => {
          if (S.busy) return toast("Stop the running task before rewinding.");
          dialog(`Rewind to checkpoint #${cpMatch.id}`, (mb) => mb.appendChild(el("p", "d", `Restore files to their state before "${cpMatch.label}"? You can undo the rewind with Redo.`)), [
            ["Rewind", "primary", () => { closeDialog(); post({ t: "cmd", cmd: { Rewind: cpMatch.id } }); }],
          ]);
        });
        acts.appendChild(rw);
      }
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
        const clone = a.cloneNode(true);
        clone.querySelectorAll(".turn-acts, .code-head, .code-expand, .copy, .fc-tray").forEach((x) => x.remove());
        navigator.clipboard.writeText(clone.innerText.trim()).then(() => {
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

  // Targeted enhancement called directly from app.js (stream block finalize, endStream, userMessage, and afterLoad)
  // instead of a subtree MutationObserver that fired 60x/s across the entire feed during streaming.
  window.enhanceElement = enhanceFeedNode;
  if ($("feed")) enhanceFeedNode($("feed"));

  // ========================================================================
  // 7. SETTINGS SEARCH & GROUPED NAVIGATION
  // ========================================================================
  const SET_GROUPS = [
    ["Workspace", ["Work", "team", "Browser", "Sounds"]],
    ["AI & Models", ["models", "subscriptions", "providers", "local", "skills", "custom", "memory"]],
    ["Integrations", ["mcp", "servers", "dbs", "schedules", "hooks"]],
    ["System", ["remote", "proxy", "About"]],
  ];
  const SET_KEYWORDS = {
    Work: "temperature guard safety mode permission budget secrets plain simple technical appearance theme",
    team: "team workspace share invite limit budget spend cap members shared api key owner admin switch",
    Browser: "chrome edge playwright extensions pointer visual hold sensitive payment password",
    Sounds: "audio chime alert notification quiet mute",
    models: "judge subagent compact limit steps rounds effort auto context threshold",
    subscriptions: "claude code anthropic pro max google ai gemini cli antigravity agy kimi moonshot video audio chatgpt openai codex zai z.ai glm zhipu copilot github opencode subscription oauth sign in auto connect efforts quota",
    providers: "api key openai anthropic claude google gemini openrouter groq deepseek byok custom provider",
    local: "ollama lm studio lmstudio gguf llama vram gpu offline download huggingface benchmark unload eject ttl idle memory ram switch",
    skills: "slash instructions markdown prompt workflow",
    custom: "commands agents persona template",
    memory: "facts remember notes persistent",
    mcp: "servers tools oauth stdio http catalog import",
    servers: "ssh remote host linux deploy",
    dbs: "database sql postgres mysql sqlite query",
    schedules: "cron timer recurring automation background",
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
    sInp.placeholder = "Search settings (vram, guard, proxy…)";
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
        b.dataset.ssearch = `${gName} ${b.textContent || ""} ${k} ${SET_KEYWORDS[k] || ""}`.toLowerCase();
        groupBtns.push(b);
      }
      if (!groupBtns.length) continue;
      nav.appendChild(el("div", "set-group-h", gName));
      for (const b of groupBtns) nav.appendChild(b);
    }
    for (const b of rest) {
      b.dataset.ssearch = (b.textContent || "").toLowerCase();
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
      row("Command palette", ["Ctrl", "K"]);
      row("Toggle sidebar", ["Ctrl", "B"]);
      row("Workspace inspector (Diffs, Files, Checkpoints)", ["Ctrl", "Shift", "D"]);
      row("Find in conversation", ["Ctrl", "F"]);
      row("New conversation", ["Ctrl", "N"]);
      row("Settings", ["Ctrl", ","]);
      row("Keyboard shortcuts", ["Ctrl", "/"]);
      sec("Prompt & Steering");
      row("Mention project files", ["@"]);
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

  if (typeof paletteCommands === "function") {
    const basePaletteCommands = paletteCommands;
    paletteCommands = function () {
      const list = basePaletteCommands();
      const extra = [
        { kind: "View", name: "Workspace inspector: Changes & Diffs", about: "Ctrl+Shift+D", run: () => toggleInspector("changes") },
        { kind: "View", name: "Workspace inspector: Project Files", about: "Browse and preview files", run: () => openInspector("files") },
        { kind: "View", name: "Workspace inspector: Checkpoints", about: "Session undo timeline", run: () => openInspector("checkpoints") },
        { kind: "View", name: "Toggle sidebar", about: "Ctrl+B", run: () => setSideCollapsed(!$("shell").classList.contains("side-collapsed")) },
        { kind: "View", name: "Find in conversation", about: "Ctrl+F", run: openFind },
        { kind: "View", name: "Switch light / dark theme", about: "Toggle appearance", run: () => { const sw = document.querySelector('.theme-switch button[aria-pressed="false"]'); if (sw) sw.click(); } },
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
    pop.hidden = true;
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
    const overlayOpen = ($("settings") && !$("settings").hidden) || ($("modal") && !$("modal").hidden) || ($("media-lightbox") && !$("media-lightbox").hidden) || !!document.querySelector(".palette:not([hidden])");
    if (overlayOpen) return;
    const mod = e.ctrlKey || e.metaKey;
    if (mod && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "b") {
      e.preventDefault();
      if (window.innerWidth <= 860 && typeof setSideOpen === "function") setSideOpen(!$("shell").classList.contains("side-open"));
      else setSideCollapsed(!$("shell").classList.contains("side-collapsed"));
    } else if (mod && e.shiftKey && !e.altKey && e.key.toLowerCase() === "d") {
      e.preventDefault();
      toggleInspector();
    } else if (mod && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openFind();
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
      const clone = last.cloneNode(true);
      clone.querySelectorAll(".turn-acts, .code-head, .code-expand, .copy").forEach((x) => x.remove());
      const txt = clone.innerText.trim();
      if (txt) navigator.clipboard.writeText(txt).then(() => toast("Copied latest AI response."));
    } else if (mod && !e.shiftKey && !e.altKey && e.key === "/") {
      e.preventDefault();
      openShortcutsModal();
    } else if (e.altKey && !mod && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      const msgs = [...document.querySelectorAll("#feed .msg-user")];
      if (!msgs.length) return;
      e.preventDefault();
      const sc = $("scroll");
      const top = sc.scrollTop + 20;
      let target = null;
      if (e.key === "ArrowUp") {
        for (let i = msgs.length - 1; i >= 0; i--) if (msgs[i].offsetTop < top - 8) { target = msgs[i]; break; }
      } else {
        for (let i = 0; i < msgs.length; i++) if (msgs[i].offsetTop > top + 8) { target = msgs[i]; break; }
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
          if (ST.insOpen && ST.insTab === "checkpoints") drawInspector();
        }
        if (e.TurnFinished) {
          if (!S.loading && !S.replaying) {
            refreshGit(false);
            if (ST.insOpen && ST.insTab === "changes" && ST.diffPath) post({ t: "git_diff", path: ST.diffPath });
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
      case "git_info":
        ST.git = m.data || null;
        drawTopWorkspace();
        if (ST.insOpen && ST.insTab === "changes") drawInspector();
        break;
      case "git_diff":
        if (!ST.diffPath || !m.data || m.data.path === ST.diffPath || !m.data.path) {
          ST.diffData = m.data || { diff: "" };
          if (ST.insOpen && ST.insTab === "changes") drawInspector();
        }
        break;
      case "files_search":
        if (m.seq === ST.mentionSeq && ST.mentionOpen) {
          ST.mentionItems = (m.data && m.data.files) || [];
          drawMention();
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
      default:
        break;
    }
  };

  // Update composer hint with the new power-user shortcuts
  if ($("hint")) $("hint").textContent = "Enter send · @ files · / commands · Ctrl+K · Ctrl+Shift+D";

  // Initial sync once booted
  const bootPoll = setInterval(() => {
    if (S.boot && (S.boot.ready || S.boot.signedIn)) {
      clearInterval(bootPoll);
      ST.gitCwd = (S.state && S.state.cwd) || S.cwd || "";
      refreshGit(true);
      drawTopWorkspace();
      applySideDecorations();
    }
  }, 300);
})();
