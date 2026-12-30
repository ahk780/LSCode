// The rest of LS Code's window: attaching files, the "more" menu (goal, rewind, saved tasks,
// publishing, racing two models, background commands, usage), and the parts of Settings that
// manage what is saved on this computer (skills, MCP servers, memory, servers, databases,
// schedules, hooks, remote control, the proxy). Channels live in their own Channels Hub (channels.js). It builds on app.js.
"use strict";

S.data = {};
S.checkpoints = [];
S.open = new Set();

// ---------- A small dialog, for forms and lists ----------
function dialog(title, build, actions) {
  const m = $("modal");
  $("modal-title").textContent = title;
  const body = $("modal-body");
  body.textContent = "";
  build(body);
  const acts = $("modal-actions");
  acts.textContent = "";
  for (const [label, cls, fn] of actions || []) { const b = el("button", "btn " + cls, label); b.addEventListener("click", fn); acts.appendChild(b); }
  const close = el("button", "btn", actions && actions.length ? "Cancel" : "Close");
  close.addEventListener("click", closeDialog);
  acts.appendChild(close);
  m.hidden = false;
  const first = body.querySelector("input, textarea, select, button.model-field-btn");
  if (first) first.focus();
}
function closeDialog() { if (typeof closeFloatingModelPicker === "function") closeFloatingModelPicker(false); $("modal").hidden = true; S.dialog = null; }
// ---------- Updates & Background Service center (Store + Direct + exact handover blockers) ----------
function getInstallSource() {
  if (S.installSource) return S.installSource;
  const store = !!(S.boot && S.boot.store);
  return {
    kind: store ? "microsoft_store" : "direct",
    label: store ? "Microsoft Store" : "Direct install",
    store,
    can_self_update: !store,
    store_uri: store ? "ms-windows-store://pdp/?ProductId=9N17VM1CXMHM" : null,
    update_url: store ? "https://apps.microsoft.com/detail/9N17VM1CXMHM" : "https://github.com/ahk780/LSCode/releases/latest",
    releases_url: "https://github.com/ahk780/LSCode/releases/latest",
    download_page_url: "https://lessstrict.com/lscode",
    staged_version: null,
    replaced_on_disk: false,
  };
}

function blockerKindLabel(kind) {
  switch (kind) {
    case "session_busy": return "Working";
    case "session_waiting": return "Waiting";
    case "session_pending": return "Timer / Repeat";
    case "session_attached": return "Open terminal";
    case "bg_task": return "Background task";
    case "robot": return "Crew / Schedule";
    case "work_in_progress": return "Starting";
    default: return "Active";
  }
}

function syncUpdateChrome() {
  const sideBtn = $("update-btn");
  const topBtn = $("top-update-btn");
  const banner = $("service-banner");
  const bannerText = $("service-banner-text");
  if (!S.boot) return;
  const ver = S.boot.version || "";
  const src = getInstallSource();
  const svc = S.serviceStatus;
  const isStale = !!(svc && svc.running && svc.stale);
  const blockers = (svc && Array.isArray(svc.blockers)) ? svc.blockers : [];
  const stagedVer = src.staged_version || (src.replaced_on_disk ? (S.latestVersion || "update") : "");
  const hasNewer = !!(S.latestVersion && newer(S.latestVersion, ver));

  let pillMode = "";
  let pillLabel = "";
  let pillSub = "";
  let pillTitle = "";
  let focusTab = "update";

  if (isStale) {
    pillMode = "warn";
    pillLabel = `Service ${svc.daemon_version}`;
    pillSub = blockers.length ? `${blockers.length} holding · Switch` : "Switch now";
    pillTitle = `Background service is LS Code ${svc.daemon_version} (this window is ${ver}). Click to see what is holding handover and switch.`;
    focusTab = "service";
  } else if (stagedVer) {
    pillMode = "ready";
    pillLabel = `Update ${stagedVer} ready`;
    pillSub = "Reopen";
    pillTitle = `LS Code ${stagedVer} is installed and waiting. Click to check service handover or reopen.`;
    focusTab = "update";
  } else if (hasNewer) {
    pillMode = "update";
    pillLabel = `Update ${S.latestVersion}`;
    pillSub = src.store ? "Store" : "Install";
    pillTitle = src.store
      ? `LS Code ${S.latestVersion} is available (you have ${ver}). Open Microsoft Store to update.`
      : `LS Code ${S.latestVersion} is available (you have ${ver}). Click to update or download.`;
    focusTab = "update";
  }

  for (const btn of [sideBtn, topBtn]) {
    if (!btn) continue;
    if (!pillMode) {
      btn.hidden = true;
      btn.dataset.mode = "";
      continue;
    }
    btn.hidden = false;
    btn.dataset.mode = pillMode;
    btn.dataset.focus = focusTab;
    btn.title = pillTitle;
    btn.textContent = "";
    const icon = el("span", "up-ico", pillMode === "warn" ? "!" : "↑");
    icon.setAttribute("aria-hidden", "true");
    const main = el("span", "up-main", pillLabel);
    const sub = el("span", "up-sub", pillSub);
    btn.append(icon, main, sub);
  }

  if (banner && bannerText) {
    const dismissKey = isStale ? `${svc.daemon_version}:${blockers.length}` : "";
    if (isStale && S.serviceBannerDismissed !== dismissKey) {
      const names = blockers.slice(0, 2).map((b) => b.label).join(", ");
      const more = blockers.length > 2 ? ` +${blockers.length - 2} more` : "";
      bannerText.textContent = blockers.length
        ? `Background service is still LS Code ${svc.daemon_version} (this is ${ver}) — held by ${names}${more}.`
        : `Background service is still LS Code ${svc.daemon_version} (this is ${ver}) and is ready to switch.`;
      banner.hidden = false;
      banner.dataset.key = dismissKey;
    } else {
      banner.hidden = true;
    }
  }
}
window.syncUpdateChrome = syncUpdateChrome;

function renderUpdateCenterBody(body) {
  const ver = (S.boot && S.boot.version) || "";
  const src = getInstallSource();
  const svc = S.serviceStatus;
  const hasNewer = !!(S.latestVersion && newer(S.latestVersion, ver));
  const stagedVer = src.staged_version || (src.replaced_on_disk ? (S.latestVersion || "new build") : "");
  const isStale = !!(svc && svc.running && svc.stale);
  const blockers = (svc && Array.isArray(svc.blockers)) ? svc.blockers : [];

  // Section 1: App version & update source
  const appCard = el("div", "uc-card");
  const appHead = el("div", "uc-head");
  const verMeta = el("div", "uc-meta");
  verMeta.append(
    el("div", "uc-title", `LS Code ${ver}`),
    el("div", "uc-sub", `Source: ${src.label}`)
  );
  const badge = el(
    "span",
    `uc-badge ${stagedVer ? "is-ok" : hasNewer ? "is-accent" : "is-muted"}`,
    stagedVer ? `${stagedVer} ready` : hasNewer ? `${S.latestVersion} available` : "Up to date"
  );
  appHead.append(verMeta, badge);
  appCard.appendChild(appHead);

  if (stagedVer) {
    appCard.appendChild(el("p", "d uc-copy", `LS Code ${stagedVer} is already installed on disk. Close and reopen LS Code Window to launch the updated interface.`));
  } else if (hasNewer) {
    appCard.appendChild(el("p", "d uc-copy", src.store
      ? `LS Code ${S.latestVersion} is available (you have ${ver}). Open Microsoft Store to check for and install the update. Store packages can appear shortly after a GitHub release.`
      : `LS Code ${S.latestVersion} is available (you have ${ver}). Install the signed update in place below, or open the release page to download it manually.`));
  } else {
    appCard.appendChild(el("p", "d uc-copy", src.store
      ? "This copy is managed by Microsoft Store. Use Open Microsoft Store anytime to check for Store updates."
      : "This copy is on the latest published release. Click Check again to verify against GitHub Releases."));
  }

  if (S.updateInstalling) {
    appCard.appendChild(el("div", "uc-notice", "Downloading and verifying the signed LS Code update…"));
  } else if (S.updateResult && S.updateResult.message) {
    appCard.appendChild(el("div", `uc-notice ${S.updateResult.ok ? "is-ok" : "is-bad"}`, S.updateResult.message));
  }

  const appActs = el("div", "uc-actions");
  if (src.store) {
    appActs.appendChild(button(hasNewer ? `Update ${S.latestVersion} in Microsoft Store` : "Open Microsoft Store", () => {
      post({ t: "open_update_url" });
    }, "primary"));
    appActs.appendChild(button("Open Store in browser", () => {
      post({ t: "open_update_url", url: src.update_url || "https://apps.microsoft.com/detail/9N17VM1CXMHM" });
    }));
  } else {
    if (src.can_self_update && !stagedVer) {
      const instBtn = button(
        S.updateInstalling ? "Updating…" : hasNewer ? `Install LS Code ${S.latestVersion}` : "Check & install update",
        () => {
          if (S.updateInstalling) return;
          S.updateInstalling = true;
          S.updateResult = null;
          if (S.dialog === "update_center") openUpdateCenter(S.updateFocus || "update", true);
          post({ t: "install_update", force: false });
        },
        hasNewer ? "primary" : ""
      );
      instBtn.disabled = !!S.updateInstalling;
      appActs.appendChild(instBtn);
    }
    appActs.appendChild(button("Download release (GitHub)", () => {
      post({ t: "open_update_url", url: src.releases_url || "https://github.com/ahk780/LSCode/releases/latest" });
    }));
  }
  appActs.appendChild(button("Check again", () => {
    S.updateResult = null;
    post({ t: "check_update" });
    toast("Checking for updates…");
  }));
  appCard.appendChild(appActs);

  // Section 2: Background service & exact handover blockers
  const svcCard = el("div", `uc-card${isStale ? " is-warn" : ""}`);
  const svcHead = el("div", "uc-head");
  const svcMeta = el("div", "uc-meta");
  const svcTitle = !svc
    ? "Background service"
    : !svc.running
      ? "Background service · Stopped"
      : `Background service · LS Code ${svc.daemon_version}`;
  const svcSub = !svc
    ? "Loading active sessions and tasks…"
    : !svc.running
      ? "Starts automatically when needed."
      : `${svc.pid ? `PID ${svc.pid} · ` : ""}${svc.sessions_total || 0} session${svc.sessions_total === 1 ? "" : "s"} in memory`;
  svcMeta.append(el("div", "uc-title", svcTitle), el("div", "uc-sub", svcSub));
  const svcBadge = el(
    "span",
    `uc-badge ${!svc ? "is-muted" : isStale ? "is-warn" : svc.running ? "is-ok" : "is-muted"}`,
    !svc ? "Checking" : isStale ? `Older (${svc.daemon_version} → ${ver})` : svc.running ? "Matched" : "Stopped"
  );
  svcHead.append(svcMeta, svcBadge);
  svcCard.appendChild(svcHead);

  if (isStale) {
    svcCard.appendChild(el("p", "d uc-copy", blockers.length
      ? `The background service stayed on LS Code ${svc.daemon_version} because ${blockers.length} item${blockers.length === 1 ? " is" : "s are"} currently active or attached. Stop individual items below, or switch all at once (conversations are saved and background tasks pause cleanly).`
      : `The background service is still LS Code ${svc.daemon_version}, and nothing is blocking handover now.`));
  } else if (svc && svc.running && blockers.length) {
    svcCard.appendChild(el("p", "d uc-copy", `Currently active in the background service (${blockers.length} item${blockers.length === 1 ? "" : "s"}):`));
  } else if (svc && svc.running) {
    svcCard.appendChild(el("p", "d uc-copy", "No active tasks or open terminals are holding the background service."));
  }

  if (blockers.length) {
    const list = el("div", "uc-blockers");
    for (const b of blockers) {
      const isSelf = !!(b.id && S.currentDaemonSession && b.id === S.currentDaemonSession);
      const item = el("div", "uc-blocker");
      const info = el("div", "uc-blocker-info");
      const top = el("div", "uc-blocker-top");
      top.append(
        el("span", `uc-kind k-${b.kind || "other"}`, blockerKindLabel(b.kind)),
        el("span", "uc-blocker-name", isSelf ? `${b.label} (this window)` : b.label)
      );
      info.appendChild(top);
      if (b.detail) info.appendChild(el("div", "uc-blocker-detail", b.detail));
      item.appendChild(info);
      if (b.stoppable && b.id) {
        const stopBtn = button(isSelf ? "Stop task" : "Stop", () => {
          post({ t: "service_stop_blocker", id: b.id, end: !isSelf });
        });
        item.appendChild(stopBtn);
      }
      list.appendChild(item);
    }
    svcCard.appendChild(list);
  }

  const svcActs = el("div", "uc-actions");
  if (svc && svc.running) {
    if (isStale || src.replaced_on_disk) {
      const switchLabel = blockers.length
        ? `Stop all & switch to ${src.replaced_on_disk ? (S.latestVersion || "new version") : ver}`
        : `Switch to ${src.replaced_on_disk ? (S.latestVersion || "new version") : ver} now`;
      svcActs.appendChild(button(switchLabel, () => {
        closeDialog();
        post({ t: "service_restart", force: true });
      }, "primary"));
    } else {
      svcActs.appendChild(button(blockers.length ? "Stop all & restart service" : "Restart service", () => {
        closeDialog();
        post({ t: "service_restart", force: true });
      }));
    }
  }
  svcActs.appendChild(button("Refresh status", () => {
    post({ t: "service_status" });
  }));
  svcCard.appendChild(svcActs);

  if (S.updateFocus === "service") {
    body.append(svcCard, appCard);
  } else {
    body.append(appCard, svcCard);
  }
}

function openUpdateCenter(focus = "update", skipFetch = false) {
  S.updateFocus = focus;
  S.dialog = "update_center";
  const title = focus === "service" ? "Background service & handover" : "Updates & background service";
  dialog(title, (body) => {
    renderUpdateCenterBody(body);
  }, []);
  if (!skipFetch) {
    post({ t: "service_status" });
  }
}
window.openUpdateCenter = openUpdateCenter;

// A background service left running from before an update: opens the live blocker inspector so
// the user sees every exact task/session holding it and can stop them or switch immediately.
function serviceOld() {
  openUpdateCenter("service");
}

window.onUpdateInfo = function (m) {
  if (m.latest_version) S.latestVersion = m.latest_version;
  if (m.install_source) S.installSource = m.install_source;
  syncUpdateChrome();
  if (S.dialog === "update_center") openUpdateCenter(S.updateFocus || "update", true);
  if (!$("settings").hidden) drawSettingsIfChanged();
  if (m.checked && S.boot) {
    const hasNewer = !!(S.latestVersion && newer(S.latestVersion, S.boot.version));
    if (hasNewer) {
      toast(`LS Code ${S.latestVersion} is available (you have ${S.boot.version}).`, 5000);
    } else {
      toast(`LS Code ${S.boot.version} is up to date.`, 3500);
    }
  }
};

window.onServiceStatus = function (m) {
  S.serviceStatus = m.data || null;
  if (m.current_session !== undefined) S.currentDaemonSession = m.current_session;
  syncUpdateChrome();
  if (m.open_modal) {
    openUpdateCenter("service", true);
  } else if (S.dialog === "update_center") {
    openUpdateCenter(S.updateFocus || "service", true);
  }
  if (!$("settings").hidden) drawSettingsIfChanged();
};

window.onUpdateInstallResult = function (m) {
  S.updateInstalling = false;
  S.updateResult = { ok: !!m.ok, status: m.status || "", message: m.message || "" };
  if (m.service) S.serviceStatus = m.service;
  if (m.install_source) S.installSource = m.install_source;
  if (m.current_session !== undefined) S.currentDaemonSession = m.current_session;
  syncUpdateChrome();
  if (S.dialog === "update_center") {
    openUpdateCenter(S.updateFocus || "update", true);
  } else if (m.message) {
    toast(m.message, m.ok ? 7000 : 8000, !m.ok);
  }
  if (!$("settings").hidden) drawSettingsIfChanged();
};

(function bindUpdateChrome() {
  const openFromBtn = (btn) => {
    if (!btn) return;
    btn.addEventListener("click", () => {
      openUpdateCenter(btn.dataset.focus || "update");
    });
  };
  openFromBtn($("update-btn"));
  openFromBtn($("top-update-btn"));
  if ($("service-banner-inspect")) {
    $("service-banner-inspect").addEventListener("click", () => openUpdateCenter("service"));
  }
  if ($("service-banner-close")) {
    $("service-banner-close").addEventListener("click", () => {
      const b = $("service-banner");
      if (b) {
        S.serviceBannerDismissed = b.dataset.key || "1";
        b.hidden = true;
      }
    });
  }
})();
// fields: [{key, label, type: text|password|textarea|number|select|model|check, placeholder, value, options, hint}]
function form(title, fields, go, onSubmit, hint) {
  const inputs = {};
  const submit = () => {
    const v = {};
    for (const f of fields) v[f.key] = f.type === "check" ? inputs[f.key].checked : inputs[f.key].value;
    if (onSubmit(v) !== false) closeDialog();
  };
  dialog(title, (body) => {
    if (hint) body.appendChild(el("p", "d", hint));
    const fm = el("form", "form");
    for (const f of fields) {
      const isModel = f.type === "model";
      const wrap = el(isModel ? "div" : "label", f.type === "check" ? "field-row check" : "field-row");
      let input;
      if (f.type === "textarea") { input = el("textarea", "field long tall"); input.rows = f.rows || 4; }
      else if (f.type === "select") { input = el("select", "field long"); for (const [value, label] of f.options) { const o = el("option", "", label); o.value = value; input.appendChild(o); } }
      else if (isModel) {
        input = createModelPicker({
          label: f.label,
          value: f.value || "",
          effort: f.effort || "",
          allowEffort: !!f.allowEffort,
          allowDefault: !!f.allowDefault,
          defaultLabel: f.defaultLabel || "Default",
          defaultDesc: f.defaultDesc || "",
        });
      }
      else { input = el("input", f.type === "check" ? "" : "field long"); input.type = f.type === "check" ? "checkbox" : f.type || "text"; }
      if (f.placeholder && !isModel) input.placeholder = f.placeholder;
      if (f.type === "check") input.checked = !!f.value; else if (f.value != null && !isModel) input.value = f.value;
      if (!isModel) input.autocomplete = "off";
      inputs[f.key] = input;
      if (f.type === "check") wrap.append(input, el("span", "", f.label)); else wrap.append(el("span", "lab", f.label), input);
      if (f.hint) wrap.appendChild(el("span", "d", f.hint));
      fm.appendChild(wrap);
    }
    fm.addEventListener("submit", (e) => { e.preventDefault(); submit(); });
    fm.addEventListener("keydown", (e) => { if (e.key === "Enter" && e.ctrlKey) { e.preventDefault(); submit(); } });
    body.appendChild(fm);
  }, [[go, "primary", submit]]);
}
const act = (what, more) => post({ t: "do", what, ...(more || {}) });
const idle = (what) => { if (S.busy) { toast(`Stop the running task before you ${what}.`); return false; } return true; };

// ---------- Attaching files ----------
$("attach").addEventListener("click", () => { closeMenus(); post({ t: "pick_files" }); });
window.addEventListener("dragover", (e) => e.preventDefault());
window.addEventListener("drop", (e) => e.preventDefault());

// ---------- The "more" menu ----------
const MORE = [
  ["Work towards a goal", "A judge checks the work and sends it back until it is really done", () => {
    form("Work towards a goal", [
      { key: "text", label: "The goal", type: "textarea", placeholder: "What should be true when this is finished? For example: every test passes and the README explains how to run them.", rows: 5 },
      { key: "rounds", label: "Rounds", type: "number", placeholder: "8", hint: "How often the judge may send the work back before LS Code stops and asks you." },
      { key: "budget", label: "Spending limit (USD)", type: "number", placeholder: "no limit", value: S.state && S.state.budget_usd ? S.state.budget_usd : "" },
    ], "Start", (v) => {
      const text = v.text.trim();
      if (!text) { toast("Say what the goal is."); return false; }
      if (!idle("start a goal")) return false;
      if (v.budget !== "") post({ t: "budget", usd: Number(v.budget) || null });
      userMessage(`/goal ${text}`, false);
      S.own.push(`/goal ${text}`);
      post({ t: "cmd", cmd: { GoalStart: { text, rounds: v.rounds ? Math.max(1, Math.min(50, Number(v.rounds))) : null } } });
    });
  }],
  ["Undo a task's file changes…", "Put the files back to how they were before an earlier task", () => {
    if (!S.checkpoints.length) return toast("Nothing to undo yet: no task in this conversation has changed a file.");
    dialog("Undo file changes", (body) => {
      body.appendChild(el("p", "d", "Choose a task. Every file changed by it and by the tasks after it is put back to how it was before that task, and the conversation is cut back to that point."));
      const list = el("div", "options");
      for (const c of [...S.checkpoints].reverse()) {
        const b = el("button");
        const paths = Array.isArray(c.paths) && c.paths.length ? ` · ${c.paths.slice(0, 3).join(", ")}${c.paths.length > 3 ? ` +${c.paths.length - 3}` : ""}` : "";
        b.append(el("b", "", `#${c.id}`), el("span", "", `${c.label || "(task)"} · ${c.files} file${c.files === 1 ? "" : "s"}${paths}`));
        b.addEventListener("click", () => { if (!idle("undo changes")) return; post({ t: "cmd", cmd: { Rewind: c.id } }); closeDialog(); });
        list.appendChild(b);
      }
      body.appendChild(list);
    });
  }],
  ["Summarize to free up room…", "Shorten a long conversation; you can say what to keep", () => {
    form("Summarize the conversation", [{ key: "focus", label: "What to keep in detail (optional)", placeholder: "for example: the API design and the open questions" }], "Summarize", (v) => { post({ t: "cmd", cmd: v.focus.trim() ? { CompactWith: v.focus.trim() } : "Compact" }); });
  }],
  ["Review my changes", "A second look at what is not committed yet: bugs and risks, most serious first", () => { if (S.busy) return toast("Wait for the current task to finish first"); userMessage("/review", false); S.own.push("/review"); post({ t: "cmd", cmd: { Submit: "/review" } }); }],
  ["Run UI Design Check…", "Audit HTML/CSS or a live URL against 39 craft & accessibility rules", () => {
    form("Run UI Design Check", [
      { key: "target", label: "Path or URL (optional)", placeholder: "e.g. src/ or http://localhost:3000", hint: "Leave blank to inspect this project's frontend files." },
    ], "Run check", (v) => {
      if (!idle("run a design check")) return false;
      const t = v.target.trim();
      const prompt = t ? `Run the design_check tool on ${t} and report the Must, Should, and Consider findings clearly.` : "Run the design_check tool on this project's UI and report the Must, Should, and Consider findings clearly.";
      userMessage(prompt, false); S.own.push(prompt); post({ t: "cmd", cmd: { Submit: prompt } });
    });
  }],
  ["Redo what was undone", "Take the last undo back: the files and the conversation as they were before it", () => post({ t: "cmd", cmd: "Redo" })],
  ["Fork conversation", "Branch into a new independent session while keeping this one intact", () => { if (!idle("fork")) return; post({ t: "cmd", cmd: { Fork: { index: null, label: null } } }); }],
  ["Turn timeline (Ctrl+J)", "Filter and jump directly to any user turn in this conversation", () => { if (window.openTimelineJump) window.openTimelineJump(); }],
  ["Search all conversations (Ctrl+Shift+F)", "Ranked BM25 full-text search across every past saved session", () => { if (window.openGlobalSearchModal) window.openGlobalSearchModal(""); }],
  ["Usage analytics dashboard (Ctrl+Shift+U)", "Tokens, cache efficiency, top models, and workspaces across sessions", () => { if (window.openAnalyticsModal) window.openAnalyticsModal(null); }],
  ["Initialize project instructions (/init)", "Analyze this codebase and generate or refine AGENTS.md", () => { if (!idle("run /init")) return; post({ t: "cmd", cmd: "Init" }); }],
  ["Inspect loaded instructions (/instructions)", "Show active AGENTS.md / CLAUDE.md / rules files and token costs", () => post({ t: "cmd", cmd: "Instructions" })],
  ["Export this conversation (Markdown)", "Save it as Markdown you can read or send, in Documents > LS Code", () => post({ t: "cmd", cmd: { Export: "" } })],
  ["Export as standalone HTML", "Self-contained dark/light secret-redacted HTML transcript", () => post({ t: "cmd", cmd: { Export: "conversation.html" } })],
  ["Show the summary so far", "What LS Code has recorded: files changed, commands run", () => post({ t: "cmd", cmd: "ShowSummary" })],
  ["Saved tasks…", "Run a task you saved, or save one", () => { S.dialog = "runbooks"; post({ t: "q", what: "runbooks" }); }],
  ["Publish a folder…", "Put a folder of static files online at a lessstrict.app address", () => {
    form("Publish a folder", [
      { key: "folder", label: "Folder", value: ".", hint: "Relative to the project folder. It must have index.html at its top level." },
      { key: "name", label: "Site name (optional)", placeholder: "my-site", hint: "3 to 40 lowercase letters, digits and hyphens. Empty reuses this folder's earlier name or gets a new one." },
    ], "Publish", (v) => { if (!idle("publish")) return false; post({ t: "cmd", cmd: { Deploy: { folder: v.folder.trim() || ".", name: v.name.trim() || null } } }); });
  }],
  ["Published sites", "List your sites; delete one with /sites delete <name>", () => post({ t: "cmd", cmd: { Sites: "" } })],
  ["Race two models…", "Give one task to two models and keep the better result", () => {
    if (S.models.length < 2) return toast("Racing needs at least two models.");
    const firstId = (S.state && S.models.some((m) => m.id === S.state.model)) ? S.state.model : S.models[0].id;
    const secondId = (S.models.find((m) => m.id !== firstId) || S.models[1]).id;
    form("Race two models", [
      { key: "a", label: "First model", type: "model", value: firstId },
      { key: "b", label: "Second model", type: "model", value: secondId },
      { key: "task", label: "The task", type: "textarea", placeholder: "Each model works on a copy of the project; you choose whose changes to keep.", rows: 4 },
    ], "Start the race", (v) => {
      if (v.a === v.b) { toast("Choose two different models."); return false; }
      if (!v.task.trim()) { toast("Say what the task is."); return false; }
      if (!idle("start a race")) return false;
      post({ t: "cmd", cmd: { Race: { models: [v.a, v.b], task: v.task.trim() } } });
    });
  }],
  ["Background commands", "Commands the AI left running, such as a dev server", () => askList("jobs", "")],
  ["Timers", "Timers the AI set to wake itself later", () => askList("timers", "")],
  ["Usage and cost", "What this conversation has used", () => {
    const t = S.totals;
    if (!t) return toast("Nothing has been used yet.");
    dialog("Usage and cost", (body) => {
      const context = t.cli_context_estimate
        ? ["Local chat estimate", `${t.context_tokens.toLocaleString()} tokens`]
        : ["Size of the conversation", t.context_window ? `${t.context_tokens.toLocaleString()} of ${t.context_window.toLocaleString()} tokens (${Math.round((t.context_tokens * 100) / t.context_window)}%)` : t.context_tokens.toLocaleString()];
      const rows = [["Requests", t.requests], ["Tokens read", t.input_tokens.toLocaleString()], ["of which from cache", t.cached_tokens.toLocaleString()], ["Tokens written", t.output_tokens.toLocaleString()], context, ["This task", `$${t.task_usd.toFixed(4)}`], ["This conversation is worth", `$${t.value_usd.toFixed(4)}`], ["of which charged to your wallet", `$${t.wallet_usd.toFixed(4)}`]];
      const tb = el("table", "kv");
      for (const [k, v] of rows) { const tr = el("tr"); tr.append(el("td", "", k), el("td", "", String(v))); tb.appendChild(tr); }
      body.appendChild(tb);
      body.appendChild(el("p", "d", "What your plan covers is not charged to the wallet."));
    });
  }],
  ["Check for updates", "Check updates, open Store/release link, or inspect background service", () => { openUpdateCenter("update"); post({ t: "check_update" }); }],
];
(function buildMore() {
  const menu = $("more").querySelector(".menu");
  for (const [name, about, fn] of MORE) {
    const b = el("button");
    b.append(el("span", "n", name), el("span", "d", about));
    b.addEventListener("click", () => { closeMenus(); (MORE.find((m) => m[1] === about) || [0, 0, fn])[2](); });
    menu.appendChild(b);
  }
})();

function runbookDialog(list) {
  dialog("Saved tasks", (body) => {
    if (!list.length) body.appendChild(el("p", "d", "No saved tasks yet. A saved task is a piece of work you give often, kept under a short name."));
    for (const r of list) {
      const row = el("div", "row");
      const d = el("div");
      d.append(el("div", "n", r.name), el("div", "d", `${r.about}${r.personal ? " · yours, in every project" : " · this project"}`));
      const btns = el("div", "chips");
      const run = el("button", "btn small primary", "Run");
      run.addEventListener("click", () => { if (!idle("run a saved task")) return; act("runbook_run", { name: r.name }); closeDialog(); });
      const del = el("button", "btn small", "Delete");
      del.addEventListener("click", () => { S.dialog = "runbooks"; act("runbook_delete", { name: r.name }); });
      btns.append(run, del);
      row.append(d, btns);
      body.appendChild(row);
    }
  }, [["Save a new task…", "", () => form("Save a task", [
    { key: "name", label: "Name", placeholder: "release", hint: "Letters, digits and hyphens." },
    { key: "text", label: "The task", type: "textarea", rows: 6, placeholder: "What the AI should do each time you run this." },
    { key: "personal", label: "Keep it for every project (otherwise: this project only)", type: "check" },
  ], "Save", (v) => { act("runbook_save", { name: v.name.trim(), text: v.text, personal: v.personal }); })]]);
}

// ---------- Collapsible Goal monitor (default collapsed) & background activity ----------
const GOAL_META = {
  Planning:    { label: "Planning",     tone: "live", defaultDetail: "Inspecting project and drafting acceptance criteria…" },
  Review:      { label: "Review",       tone: "warn", defaultDetail: "Waiting for your approval" },
  Working:     { label: "Working",      tone: "live", defaultDetail: "Working through the criteria…" },
  Judging:     { label: "Checking",     tone: "info", defaultDetail: "Judge is checking the work…" },
  Paused:      { label: "Paused",       tone: "warn", defaultDetail: "Paused — carry on anytime" },
  Approved:    { label: "Approved",     tone: "ok",   defaultDetail: "Every criterion verified" },
  NotApproved: { label: "Not approved", tone: "bad",  defaultDetail: "Reached the round limit" },
  Blocked:     { label: "Needs you",    tone: "warn", defaultDetail: "Waiting on your action" },
};
const GOAL_ITEM_LABELS = {
  met: "Done",
  failed: "Failed",
  blocked: "Blocked",
  in_progress: "Active",
  pending: "Pending",
};
S.goalOpen = S.goalOpen || new Map();
S.goalFilter = S.goalFilter || new Map();

function goalSessionKey() {
  return (S.state && S.state.session) || "__current__";
}
function goalModelName(id) {
  if (!id) return "";
  const hit = (S.models || []).find((m) => m.id === id);
  return (hit && hit.name && hit.name.trim()) ? hit.name.trim() : id;
}
function resolveJudgeLabel(goal) {
  if (goal && goal.judge_model && String(goal.judge_model).trim()) return String(goal.judge_model).trim();
  const configured = S.settings && S.settings.model_judge;
  if (configured) return goalModelName(configured);
  const active = S.state && S.state.model ? goalModelName(S.state.model) : "";
  return active ? `Default (${active})` : "Default";
}
function openJudgeSettings() {
  S.settingsPage = "models";
  if ($("settings") && $("settings").hidden && $("open-settings")) {
    $("open-settings").click();
  }
  if (typeof showSettingsPage === "function") showSettingsPage("models");
}
function syncGoalBarMeta() {
  const nameEl = $("goal-judge-name");
  if (nameEl) nameEl.textContent = resolveJudgeLabel(null);
  const roundsEl = $("goal-rounds");
  if (roundsEl && S.settings && S.settings.goal_max_rounds) {
    roundsEl.placeholder = String(S.settings.goal_max_rounds);
  }
}
window.toggleGoalPanel = function (open) {
  if (!(S.state && S.state.goal)) return;
  const sid = goalSessionKey();
  const next = open === undefined ? !S.goalOpen.get(sid) : !!open;
  S.goalOpen.set(sid, next);
  window.drawGoalPanel(true);
};

// ---------- Structured, readable Judge verdict card (parses Event::Judge text) ----------
function parseJudgeText(raw) {
  const text = String(raw || "").replace(/\r\n?/g, "\n").trim();
  if (!text) return null;
  const out = { goal: "", achieved: "", checkedLabel: "", checks: [], missing: "", needsYou: "", whyFinished: "", why: "", next: "", preamble: [], extra: [] };
  const lines = text.split("\n");
  let lastCheck = null;
  let lastField = null;
  const LABELS = [
    ["Goal: ", "goal"],
    ["Achieved: ", "achieved"],
    ["Checked: ", "checkedLabel"],
    ["Why it is finished: ", "whyFinished"],
    ["Missing: ", "missing"],
    ["Needs you: ", "needsYou"],
    ["Why: ", "why"],
    ["Next: ", "next"],
  ];
  for (const line of lines) {
    const t = line.trim();
    if (!t) { lastField = null; continue; }
    if (t.startsWith("✓ ") || t.startsWith("✗ ")) {
      lastCheck = { ok: t.startsWith("✓ "), text: t.slice(2).trim(), evidence: "", evKind: t.startsWith("✓ ") ? "Proof" : "Found" };
      out.checks.push(lastCheck);
      lastField = null;
      continue;
    }
    if (lastCheck && (t.startsWith("Proof: ") || t.startsWith("Found: "))) {
      lastCheck.evKind = t.startsWith("Proof: ") ? "Proof" : "Found";
      lastCheck.evidence = t.slice(t.indexOf(": ") + 2).trim();
      lastField = "evidence";
      continue;
    }
    let matched = false;
    for (const [prefix, key] of LABELS) {
      if (t.startsWith(prefix)) {
        out[key] = t.slice(prefix.length).trim();
        lastCheck = null;
        lastField = key;
        matched = true;
        break;
      }
    }
    if (matched) continue;
    if (lastField === "evidence" && lastCheck) {
      lastCheck.evidence += "\n" + t;
    } else if (lastField && typeof out[lastField] === "string") {
      out[lastField] += "\n" + t;
    } else if (out.goal && !out.achieved && !out.checks.length && !out.missing && !out.needsYou && !out.whyFinished) {
      out.preamble.push(t);
    } else {
      out.extra.push(t);
    }
  }
  const hasStructured = !!(out.goal || out.achieved || out.checks.length || out.missing || out.needsYou || out.whyFinished || out.why || out.next);
  return hasStructured ? out : null;
}

function judgeCardMarkdown(v, parsed, title) {
  if (!parsed) return `## ${title}\n\n${String(v.text || "").trim()}`;
  const lines = [`## ${title}${v.round ? ` (Round ${v.round})` : ""}`];
  if (parsed.goal) lines.push("", `**Goal:** ${parsed.goal}`);
  if (parsed.achieved) lines.push("", `**Achieved:** ${parsed.achieved}`);
  if (parsed.checks.length) {
    const met = parsed.checks.filter((c) => c.ok).length;
    lines.push("", `### Verification Checklist (${met}/${parsed.checks.length})`);
    parsed.checks.forEach((c, i) => {
      lines.push(`${i + 1}. [${c.ok ? "x" : " "}] ${c.text}`);
      if (c.evidence) lines.push(`   - **${c.evKind}:** ${c.evidence}`);
    });
  }
  if (parsed.whyFinished) lines.push("", `**Why it is finished:** ${parsed.whyFinished}`);
  if (parsed.needsYou) lines.push("", `**Needs your action:** ${parsed.needsYou}`);
  if (parsed.missing) lines.push("", `**Missing:** ${parsed.missing}`);
  if (parsed.why) lines.push("", `**Why:** ${parsed.why}`);
  if (parsed.next) lines.push("", `**Next:** ${parsed.next}`);
  return lines.join("\n");
}

function setJudgeRichText(node, text) {
  const s = String(text || "").trim();
  if (!s) return;
  if (typeof inline === "function") {
    node.innerHTML = s.split("\n").map((line) => inline(line)).join("<br>");
  } else {
    node.textContent = s;
  }
}

window.renderJudgeCard = function (v) {
  const parsed = parseJudgeText(v.text);
  const isBlocked = !v.approved && !!(parsed && parsed.needsYou);
  const tone = v.approved ? "ok" : isBlocked ? "warn" : v.from_report ? "warn" : "bad";
  const card = el("section", `judge jc ${v.approved ? "yes" : "no"} tone-${tone}`);
  const title = v.approved
    ? "Judge approved"
    : isBlocked
      ? "Judge: needs your action"
      : v.from_report
        ? "Judge pre-check: not finished yet"
        : "Judge: not finished yet";
  card.setAttribute("aria-label", `${title}${v.round ? `, round ${v.round}` : ""}`);

  // Header band
  const head = el("div", "jc-head");
  const headLeft = el("div", "jc-head-left");
  const icon = el("span", `jc-ico tone-${tone}`);
  icon.setAttribute("aria-hidden", "true");
  const heading = el("strong", "jc-title", title);
  headLeft.append(icon, heading);
  if (v.round) headLeft.appendChild(el("span", "jc-pill", `Round ${v.round}`));
  if (parsed && parsed.checks.length) {
    const met = parsed.checks.filter((c) => c.ok).length;
    const fail = parsed.checks.length - met;
    headLeft.appendChild(el("span", `jc-pill ${fail === 0 ? "ok" : "neutral"}`, `${met}/${parsed.checks.length} verified`));
    if (fail > 0) headLeft.appendChild(el("span", "jc-pill bad", `${fail} failed`));
  } else if (v.from_report) {
    headLeft.appendChild(el("span", "jc-pill neutral", "Report only"));
  }
  const copyBtn = el("button", "jc-copy", "Copy");
  copyBtn.type = "button";
  copyBtn.title = "Copy verdict as Markdown";
  copyBtn.addEventListener("click", () => {
    const mdText = judgeCardMarkdown(v, parsed, title);
    const done = () => { copyBtn.textContent = "Copied"; setTimeout(() => { copyBtn.textContent = "Copy"; }, 1600); };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(mdText).then(done).catch(() => {});
    }
  });
  head.append(headLeft, copyBtn);
  card.appendChild(head);

  const body = el("div", "jc-body");
  if (!parsed) {
    const fallback = el("div", "jc-md md");
    if (typeof md === "function") fallback.innerHTML = md(v.text || "");
    else fallback.textContent = String(v.text || "");
    body.appendChild(fallback);
    card.appendChild(body);
    return card;
  }

  // Goal summary line (compact, expandable if long)
  if (parsed.goal) {
    const gWrap = el("div", "jc-goal");
    gWrap.appendChild(el("span", "jc-kicker", "Goal"));
    const gText = el("div", "jc-goal-text");
    setJudgeRichText(gText, parsed.goal);
    gWrap.appendChild(gText);
    if (parsed.goal.length > 160) {
      gText.classList.add("clamped");
      const more = el("button", "jc-link", "Show more");
      more.type = "button";
      more.addEventListener("click", () => {
        const clamped = gText.classList.toggle("clamped");
        more.textContent = clamped ? "Show more" : "Show less";
      });
      gWrap.appendChild(more);
    }
    body.appendChild(gWrap);
  }

  if (parsed.preamble.length) {
    const pre = el("p", "jc-preamble");
    setJudgeRichText(pre, parsed.preamble.join(" "));
    body.appendChild(pre);
  }

  // Achieved summary
  if (parsed.achieved) {
    const sec = el("div", "jc-section");
    sec.appendChild(el("div", "jc-kicker", "Achieved"));
    const p = el("div", "jc-prose");
    setJudgeRichText(p, parsed.achieved);
    sec.appendChild(p);
    body.appendChild(sec);
  }

  // Structured checklist
  if (parsed.checks.length) {
    const met = parsed.checks.filter((c) => c.ok).length;
    const fail = parsed.checks.length - met;
    const sec = el("div", "jc-section jc-checks-sec");
    const bar = el("div", "jc-checks-bar");
    const barLeft = el("div", "jc-checks-left");
    barLeft.appendChild(el("div", "jc-kicker", `Verification checklist · ${met} of ${parsed.checks.length}`));
    bar.appendChild(barLeft);

    const barRight = el("div", "jc-checks-right");
    let activeFilter = "all";
    const list = el("ol", "jc-list");
    const renderItems = () => {
      list.textContent = "";
      parsed.checks.forEach((c, idx) => {
        if (activeFilter === "ok" && !c.ok) return;
        if (activeFilter === "fail" && c.ok) return;
        const li = el("li", `jc-item ${c.ok ? "ok" : "fail"}`);
        const tick = el("span", "jc-tick");
        tick.setAttribute("aria-hidden", "true");
        const ib = el("div", "jc-item-body");
        const top = el("div", "jc-item-top");
        const crit = el("div", "jc-crit");
        crit.append(el("span", "jc-num", `${idx + 1}.`), document.createTextNode(" "));
        const critSpan = el("span");
        setJudgeRichText(critSpan, c.text);
        crit.appendChild(critSpan);
        const badge = el("span", `jc-status ${c.ok ? "ok" : "fail"}`, c.ok ? "Passed" : "Failed");
        top.append(crit, badge);
        ib.appendChild(top);
        if (c.evidence) {
          const ev = el("div", `jc-ev ${c.ok ? "ok" : "fail"}`);
          ev.appendChild(el("span", "jc-ev-lbl", c.evKind));
          const evText = el("div", "jc-ev-text");
          setJudgeRichText(evText, c.evidence);
          ev.appendChild(evText);
          ib.appendChild(ev);
        }
        li.append(tick, ib);
        list.appendChild(li);
      });
    };
    if (met > 0 && fail > 0) {
      const fWrap = el("div", "jc-filters");
      fWrap.setAttribute("role", "group");
      fWrap.setAttribute("aria-label", "Filter judge checks");
      const btns = [];
      for (const [key, lbl] of [["all", `All ${parsed.checks.length}`], ["fail", `Failed ${fail}`], ["ok", `Passed ${met}`]]) {
        const fb = el("button", `jc-fbtn${key === "all" ? " on" : ""}`, lbl);
        fb.type = "button";
        fb.setAttribute("aria-pressed", String(key === "all"));
        fb.addEventListener("click", () => {
          activeFilter = key;
          for (const [k, b] of btns) {
            b.classList.toggle("on", k === key);
            b.setAttribute("aria-pressed", String(k === key));
          }
          renderItems();
        });
        btns.push([key, fb]);
        fWrap.appendChild(fb);
      }
      barRight.appendChild(fWrap);
    }
    const collapseBtn = el("button", "jc-link", "Hide");
    collapseBtn.type = "button";
    collapseBtn.setAttribute("aria-expanded", "true");
    collapseBtn.addEventListener("click", () => {
      const hidden = !list.hidden;
      list.hidden = hidden;
      collapseBtn.setAttribute("aria-expanded", String(!hidden));
      collapseBtn.textContent = hidden ? `Show ${parsed.checks.length}` : "Hide";
    });
    barRight.appendChild(collapseBtn);
    bar.appendChild(barRight);
    renderItems();
    sec.append(bar, list);
    body.appendChild(sec);
  }

  // Callout helper for Missing / Needs you / Why it is finished / Why
  const addCallout = (label, value, cTone, asBullets) => {
    if (!value) return;
    const box = el("div", `jc-callout tone-${cTone}`);
    box.appendChild(el("div", "jc-kicker", label));
    const parts = asBullets && !value.includes("\n") && value.includes("; ")
      ? value.split(/\s*;\s+/).map((s) => s.trim()).filter(Boolean)
      : null;
    if (parts && parts.length > 1) {
      const ul = el("ul", "jc-bullets");
      for (const p of parts) {
        const li = el("li");
        setJudgeRichText(li, p);
        ul.appendChild(li);
      }
      box.appendChild(ul);
    } else if (value.includes("\n- ") || value.startsWith("- ")) {
      const div = el("div", "jc-md md");
      if (typeof md === "function") div.innerHTML = md(value);
      else div.textContent = value;
      box.appendChild(div);
    } else {
      const div = el("div", "jc-prose");
      setJudgeRichText(div, value);
      box.appendChild(div);
    }
    body.appendChild(box);
  };

  addCallout("Why it is finished", parsed.whyFinished, "ok", false);
  addCallout("Needs your action", parsed.needsYou, "warn", false);
  addCallout("Missing", parsed.missing, v.from_report ? "warn" : "bad", v.from_report);
  addCallout("Why", parsed.why, "neutral", false);

  if (parsed.extra.length) {
    const ex = el("div", "jc-md md");
    if (typeof md === "function") ex.innerHTML = md(parsed.extra.join("\n"));
    else ex.textContent = parsed.extra.join("\n");
    body.appendChild(ex);
  }

  if (parsed.next) {
    const foot = el("div", "jc-next");
    const cleanNext = parsed.next.replace(/^nothing\.\s*/i, "");
    foot.append(el("span", "jc-next-lbl", "Next"), document.createTextNode(" "));
    const span = el("span");
    setJudgeRichText(span, cleanNext.charAt(0).toUpperCase() + cleanNext.slice(1));
    foot.appendChild(span);
    body.appendChild(foot);
  }

  card.appendChild(body);
  return card;
};
window.drawGoalPanel = function (force) {
  const box = $("goal-panel");
  if (!box) return;
  const st = S.state;
  const g = st && st.goal;
  if (!g) {
    if (!box.hidden) box.hidden = true;
    delete box.dataset.sig;
    delete box.dataset.open;
    if (S.goalMode) syncGoalBarMeta();
    return;
  }
  const sid = goalSessionKey();
  // Collapsed by default per conversation until the user opens it.
  const open = !!S.goalOpen.get(sid);
  const items = Array.isArray(g.items) ? g.items : [];
  const total = typeof g.total === "number" && g.total >= items.length ? g.total : items.length;
  let met = 0, failed = 0, blocked = 0;
  for (const it of items) {
    if (it.status === "met") met++;
    else if (it.status === "failed") failed++;
    else if (it.status === "blocked") blocked++;
  }
  if (typeof g.met === "number" && items.length === 0) met = g.met;
  if (typeof g.failed === "number" && items.length === 0) failed = g.failed;
  if (typeof g.blocked === "number" && items.length === 0) blocked = g.blocked;
  const remaining = Math.max(0, total - met - failed - blocked);

  let filter = S.goalFilter.get(sid) || "all";
  if ((filter === "failed" && failed === 0) || (filter === "blocked" && blocked === 0)) {
    filter = "all";
    S.goalFilter.set(sid, "all");
  }

  const meta = GOAL_META[g.phase] || { label: g.phase, tone: "live", defaultDetail: "" };
  const isActive = g.phase === "Planning" || g.phase === "Review" || g.phase === "Working" || g.phase === "Judging";
  const isResumable = g.phase === "Paused" || g.phase === "Blocked" || g.phase === "NotApproved";
  const isApproved = g.phase === "Approved";
  const curRound = (g.phase === "Working" || g.phase === "Judging") && g.rounds
    ? Math.min((g.round || 0) + 1, g.rounds)
    : (g.round || 0);
  const roundText = curRound > 0 && g.rounds ? `Round ${curRound}/${g.rounds}` : "";
  const judgeLabel = resolveJudgeLabel(g);
  const firstLine = String(g.text || "").trim().split(/\r?\n/)[0] || "Goal";

  const sig = JSON.stringify([
    sid, open ? 1 : 0, filter, g.phase, g.round || 0, g.rounds || 0,
    firstLine, g.detail || "", g.pause_reason || "", g.last_note || "",
    judgeLabel, met, failed, blocked, total,
    open ? items.map((it) => [it.status, it.text, it.evidence || "", it.round || 0]) : null,
  ]);
  if (!force && !box.hidden && box.dataset.sig === sig) return;
  box.dataset.sig = sig;
  box.dataset.open = open ? "1" : "";
  box.dataset.tone = meta.tone;
  box.dataset.phase = g.phase;

  box.textContent = "";
  const head = el("div", "gp-head");
  const toggleBtn = el("button", "gp-toggle");
  toggleBtn.type = "button";
  toggleBtn.setAttribute("aria-expanded", String(open));
  toggleBtn.setAttribute("aria-controls", "gp-body");
  toggleBtn.title = open ? "Hide goal checklist" : "Show goal checklist and details";
  toggleBtn.addEventListener("click", () => {
    S.goalOpen.set(sid, !S.goalOpen.get(sid));
    window.drawGoalPanel(true);
  });

  // Ring / status glyph mirroring #plan's progress ring.
  const ring = el("span", "gp-ring" + (isApproved ? " ok" : g.phase === "Planning" ? " spin" : ""));
  ring.setAttribute("aria-hidden", "true");
  if (!isApproved && g.phase !== "Planning" && total > 0) {
    const pMet = (met / total) * 100;
    const pFail = ((met + failed) / total) * 100;
    const pBlock = ((met + failed + blocked) / total) * 100;
    ring.style.setProperty("--p-met", `${pMet.toFixed(2)}%`);
    ring.style.setProperty("--p-fail", `${pFail.toFixed(2)}%`);
    ring.style.setProperty("--p-block", `${pBlock.toFixed(2)}%`);
  } else {
    ring.style.setProperty("--p-met", isApproved ? "100%" : "0%");
    ring.style.setProperty("--p-fail", "0%");
    ring.style.setProperty("--p-block", "0%");
  }

  const phaseEl = el("span", "gp-phase tone-" + meta.tone);
  const dot = el("i", "gp-dot" + (isActive ? " pulse" : ""));
  dot.setAttribute("aria-hidden", "true");
  phaseEl.append(dot, document.createTextNode(meta.label));

  const titleEl = el("span", "gp-title", firstLine);
  titleEl.title = g.text || firstLine;

  toggleBtn.append(ring, phaseEl);
  if (roundText) toggleBtn.appendChild(el("span", "gp-round", roundText));
  toggleBtn.appendChild(titleEl);

  const counts = el("span", "gp-counts");
  if (failed > 0) counts.appendChild(el("span", "gp-pill bad", `${failed} failed`));
  if (blocked > 0) counts.appendChild(el("span", "gp-pill warn", `${blocked} blocked`));
  if (total > 0) counts.appendChild(el("span", "gp-count", `${met}/${total}`));
  else if (g.phase === "Planning") counts.appendChild(el("span", "gp-count", "Planning…"));
  const chev = el("span", "gp-chev chev", "›");
  chev.setAttribute("aria-hidden", "true");
  counts.appendChild(chev);
  toggleBtn.appendChild(counts);
  head.appendChild(toggleBtn);

  // Sibling action buttons (never nested inside toggleBtn).
  const actions = el("div", "gp-actions");
  if (isActive) {
    const pause = el("button", "gp-btn", "Pause");
    pause.type = "button";
    pause.title = "Pause the goal (progress is kept)";
    pause.addEventListener("click", (e) => {
      e.stopPropagation();
      if (typeof stop === "function") stop();
      else post({ t: "stop" });
    });
    actions.appendChild(pause);
  } else if (isResumable) {
    const go = el("button", "gp-btn primary", "Carry on");
    go.type = "button";
    go.addEventListener("click", (e) => {
      e.stopPropagation();
      if (idle("carry on with the goal")) post({ t: "cmd", cmd: "GoalResume" });
    });
    const drop = el("button", "gp-btn danger", "Drop");
    drop.type = "button";
    drop.addEventListener("click", (e) => {
      e.stopPropagation();
      post({ t: "cmd", cmd: "GoalDrop" });
    });
    actions.append(go, drop);
  } else if (isApproved) {
    const dismiss = el("button", "gp-btn", "Dismiss");
    dismiss.type = "button";
    dismiss.title = "Clear this completed goal banner";
    dismiss.addEventListener("click", (e) => {
      e.stopPropagation();
      post({ t: "cmd", cmd: "GoalDrop" });
    });
    actions.appendChild(dismiss);
  }
  if (actions.childNodes.length) head.appendChild(actions);
  box.appendChild(head);

  // Thin segmented progress bar.
  const bar = el("div", "gp-bar" + (g.phase === "Planning" ? " indet" : ""));
  bar.setAttribute("aria-hidden", "true");
  if (total > 0) {
    const sMet = el("i", "seg-met");
    sMet.style.width = `${(met / total) * 100}%`;
    const sFail = el("i", "seg-fail");
    sFail.style.width = `${(failed / total) * 100}%`;
    const sBlock = el("i", "seg-block");
    sBlock.style.width = `${(blocked / total) * 100}%`;
    bar.append(sMet, sFail, sBlock);
  } else if (g.phase === "Planning") {
    bar.appendChild(el("i", "seg-indet"));
  }
  box.appendChild(bar);

  // Collapsible body (only built when expanded).
  const body = el("div", "gp-body");
  body.id = "gp-body";
  body.hidden = !open;
  if (open) {
    const metaRow = el("div", "gp-meta");
    const fullText = String(g.text || "").trim();
    if (fullText && (fullText !== firstLine || fullText.length > 72)) {
      const promptEl = el("div", "gp-prompt", fullText);
      promptEl.title = fullText;
      metaRow.appendChild(promptEl);
    }
    const sub = el("div", "gp-sub");
    const detailText = (g.detail && g.detail.trim()) || meta.defaultDetail;
    sub.appendChild(el("span", "gp-detail", detailText));
    const judgeWrap = el("span", "gp-judge-wrap");
    judgeWrap.appendChild(el("span", "gp-judge-lbl", `Judge: ${judgeLabel}`));
    const changeBtn = el("button", "gp-link", "Change");
    changeBtn.type = "button";
    changeBtn.addEventListener("click", openJudgeSettings);
    judgeWrap.appendChild(changeBtn);
    sub.appendChild(judgeWrap);
    metaRow.appendChild(sub);
    body.appendChild(metaRow);

    if (g.pause_reason && String(g.pause_reason).trim()) {
      const alertTone = g.phase === "NotApproved" ? "bad" : "warn";
      const alert = el("div", "gp-alert tone-" + alertTone);
      const heading = g.phase === "Blocked" ? "Needs your action" : g.phase === "NotApproved" ? "Why it stopped" : "Why it paused";
      alert.append(el("strong", "", heading), document.createTextNode(String(g.pause_reason).trim()));
      body.appendChild(alert);
    } else if (g.last_note && String(g.last_note).trim() && !isApproved) {
      const noteBox = el("div", "gp-alert tone-info");
      noteBox.append(el("strong", "", "Latest check"), document.createTextNode(String(g.last_note).trim()));
      body.appendChild(noteBox);
    }

    if (total > 0) {
      const filters = el("div", "gp-filters");
      filters.setAttribute("role", "group");
      filters.setAttribute("aria-label", "Filter criteria");
      const defs = [
        ["all", "All", total, ""],
        ["met", "Done", met, "ok"],
        ["remaining", "Remaining", remaining, ""],
      ];
      if (failed > 0) defs.push(["failed", "Failed", failed, "bad"]);
      if (blocked > 0) defs.push(["blocked", "Blocked", blocked, "warn"]);
      for (const [key, label, count, cls] of defs) {
        const fb = el("button", `gp-fbtn ${cls}${filter === key ? " on" : ""}`);
        fb.type = "button";
        fb.setAttribute("aria-pressed", String(filter === key));
        fb.append(document.createTextNode(label + " "), el("span", "gp-fnum", String(count)));
        fb.addEventListener("click", () => {
          S.goalFilter.set(sid, key);
          window.drawGoalPanel(true);
        });
        filters.appendChild(fb);
      }
      body.appendChild(filters);

      const list = el("ol", "gp-list");
      let shown = 0;
      for (let i = 0; i < items.length; i++) {
        const it = items[i];
        const stName = it.status || "pending";
        const isRem = stName === "pending" || stName === "in_progress";
        if (filter === "met" && stName !== "met") continue;
        if (filter === "failed" && stName !== "failed") continue;
        if (filter === "blocked" && stName !== "blocked") continue;
        if (filter === "remaining" && !isRem) continue;
        shown++;
        const li = el("li", `gp-item st-${stName}`);
        const tick = el("span", "gp-tick");
        tick.setAttribute("aria-hidden", "true");
        const ib = el("div", "gp-item-body");
        const top = el("div", "gp-item-top");
        const txt = el("span", "gp-item-text");
        txt.append(el("span", "gp-item-num", `${i + 1}.`), document.createTextNode(" " + it.text));
        const tag = el("span", `gp-tag st-${stName}`, GOAL_ITEM_LABELS[stName] || stName);
        if (it.round && it.round > 0) {
          tag.appendChild(el("span", "gp-tag-r", ` · R${it.round}`));
        }
        top.append(txt, tag);
        ib.appendChild(top);
        if (it.evidence && String(it.evidence).trim()) {
          ib.appendChild(el("div", "gp-item-ev", String(it.evidence).trim()));
        }
        li.append(tick, ib);
        list.appendChild(li);
      }
      if (shown === 0) {
        const empty = el("li", "gp-empty", "No criteria in this group yet.");
        list.appendChild(empty);
      }
      body.appendChild(list);
    } else {
      const empty = el("div", "gp-empty-box");
      if (g.phase === "Planning") {
        const sp = el("i", "gp-mini-spin");
        sp.setAttribute("aria-hidden", "true");
        empty.appendChild(sp);
      }
      empty.appendChild(document.createTextNode(g.phase === "Planning"
        ? "Inspecting the project and drafting checkable acceptance criteria…"
        : "No acceptance criteria recorded yet."));
      body.appendChild(empty);
    }
  }
  box.appendChild(body);
  box.hidden = false;
  if (S.goalMode) syncGoalBarMeta();
  if (S.stick && !S.loading) follow();
};

window.drawActivity = function () {
  if (window.drawGoalPanel) window.drawGoalPanel();
  const box = $("activity");
  const st = S.state;
  if (!st) {
    if (!box.hidden) box.hidden = true;
    delete box.dataset.sig;
    return;
  }
  const sig = JSON.stringify([
    st.jobs || [],
    st.timers ? st.timers.length : 0,
  ]);
  if (box.dataset.sig === sig) return;
  box.dataset.sig = sig;
  box.textContent = "";
  const chip = (text, cls) => { const c = el("span", "chip " + (cls || "")); c.appendChild(el("span", "", text)); box.appendChild(c); return c; };
  if (st.jobs && st.jobs.length) { const c = chip(`${st.jobs.length} command${st.jobs.length === 1 ? "" : "s"} running in the background`, "live"); c.title = st.jobs.join("\n"); const b = el("button", "", "Show"); b.addEventListener("click", () => askList("jobs", "")); c.appendChild(b); }
  if (st.timers && st.timers.length) { const c = chip(`${st.timers.length} timer${st.timers.length === 1 ? "" : "s"} set`, ""); const b = el("button", "", "Show"); b.addEventListener("click", () => askList("timers", "")); c.appendChild(b); }
  box.hidden = !box.childNodes.length;
  if (S.stick && !S.loading) follow();
};
window.onMoreEvent = function (kind, v) {
  if (kind === "Checkpoints") S.checkpoints = v || [];
  if (kind === "Refreshed") {
    S.models = v.models || S.models;
    // The Crew page chooses robots' models from the same list.
    if (S.boot) S.boot.models = S.models;
    drawTop();
    if (typeof syncFloatingModelPickers === "function") syncFloatingModelPickers(false);
    if (window.drawGoalPanel) window.drawGoalPanel();
    syncGoalBarMeta();
    if (window.onCrewModelsRefreshed) window.onCrewModelsRefreshed();
    // The settings page for the user's own providers, when it is open, is brought up to date as well.
    const own = document.querySelector('.part[data-part="providers"]');
    if (own && own.open && !$("settings").hidden && !document.querySelector(".byo-add input:focus, .byo-find:focus")) post({ t: "q", what: "providers" });
  }
};

// ---------- Settings: what is saved on this computer ----------
// Each part opens on a click and is fetched then, so opening Settings stays instant.
const PARTS = [
  ["voice", "Voice & Jarvis", "voice"],
  ["models", "Judge, subagents and limits", null],
  ["rules", "Permission rules", "rules"],
  ["team", "Team & workspaces", "team"],
  ["subscriptions", "Subscriptions", "subscriptions"],
  ["providers", "Your own models", "providers"],
  ["local", "Local models", "local"],
  ["skills", "Skills", "skills"],
  ["plugins", "Plugins", "plugins"],
  ["custom", "Commands & agents", "custom"],
  ["mcp", "MCP servers (extra tools)", "mcp"],
  ["memory", "Memory", "memory"],
  ["servers", "Servers", "servers"],
  ["dbs", "Databases", "dbs"],
  ["schedules", "Scheduled tasks", "schedules"],
  ["workflows", "Workflows", "workflows"],
  ["hooks", "Hooks", "hooks"],
  ["remote", "Remote control", "remote"],
  ["proxy", "Proxy", "proxy"],
];
window.moreSettings = function (body) {
  for (const [key, title, source] of PARTS) {
    const d = el("details", "part");
    d.dataset.part = key;
    d.appendChild(el("summary", "", title));
    const inner = el("div", "part-body");
    d.appendChild(inner);
    const loadPart = () => {
      S.open.add(key);
      if (source) {
        if (S.data[source] !== undefined) drawPart(key, inner);
        post({ t: "q", what: source });
      } else {
        drawPart(key, inner);
      }
    };
    const initOpen = typeof S.settingsPage === "string" ? key === S.settingsPage : S.open.has(key);
    d._knownOpen = initOpen;
    d._onOpen = loadPart;
    d.open = initOpen;
    d.addEventListener("toggle", () => {
      // Setting details.open = true queues an asynchronous native toggle event in HTML; ignore
      // stale/duplicate events whose open state was already handled synchronously.
      if (d.open === d._knownOpen) return;
      d._knownOpen = d.open;
      if (d.open) {
        loadPart();
        if (typeof d._onUserOpen === "function") d._onUserOpen();
      } else {
        S.open.delete(key);
      }
    });
    body.insertBefore(d, body.lastElementChild);
    if (initOpen) {
      S.open.add(key);
      if (source && S.data[source] === undefined) post({ t: "q", what: source });
      drawPart(key, inner);
    }
  }
};
window.onData = function (m) {
  S.data[m.what] = m.data;
  if (m.what === "subscriptions" && m.scan_complete) {
    clearTimeout(SUB_UI.scanTimer);
    SUB_UI.scanTimer = null;
  }
  if (m.what === "runbooks" && S.dialog === "runbooks") runbookDialog(m.data || []);
  if (m.what === "skill_detail" && S.dialog === "skill_detail") renderSkillDetailModal(m.data);
  if (m.what === "mcp_import_scan" && S.dialog === "mcp_import") renderMcpImportModal(m.data || []);
  if (m.what === "usage_stats" && window.onUsageStatsData) window.onUsageStatsData(m.data);
  if (m.what === "voice" && window.onVoiceData) window.onVoiceData(m.data);
  if (m.what === "proxy" && S.boot) S.boot.proxy = !!(m.data && m.data.address);
  const part = document.querySelector(`.part[data-part="${m.what}"] .part-body`);
  if (part) drawPart(m.what, part);
};
window.onTeamStateChanged = function (d) {
  S.data.team = d;
  for (const k of ["team", "providers", "subscriptions"]) {
    const p = document.querySelector(`.part[data-part="${k}"] .part-body`);
    if (p && S.data[k] !== undefined) drawPart(k, p);
  }
};
const line = (box, name, about, ...controls) => { const r = el("div", "row"); const d = el("div"); const n = el("div", "n", name), a = el("div", "d", about || ""); d.append(n, a); const c = el("div", "chips"); for (const k of controls) if (k.getAttribute("role") === "switch") k.setAttribute("aria-label", name); nameRowFields(n, a, ...controls); c.append(...controls); r.append(d, c); box.appendChild(r); return r; };
const button = (label, fn, cls) => { const b = el("button", "btn small " + (cls || ""), label); b.addEventListener("click", fn); return b; };
const toggle = (on, fn) => { const b = el("button", "switch"); b.setAttribute("role", "switch"); b.setAttribute("aria-checked", String(!!on)); b.addEventListener("click", () => fn(!on)); return b; };
const para = (box, text) => box.appendChild(el("p", "d", text));
// A long text is shown by its first lines, and in full on a click.
const folded = (text, lines) => {
  const w = el("div", "folded");
  w.style.setProperty("--lines", lines);
  w.appendChild(el("div", "text", text));
  if (text.length > lines * 95 || text.split(/\r?\n/).length > lines) {
    const more = el("button", "more-btn", "Show all");
    more.addEventListener("click", () => { more.textContent = w.classList.toggle("all") ? "Show less" : "Show all"; });
    w.appendChild(more);
  }
  return w;
};
const setting = (patch) => { S.settings = { ...S.settings, ...patch }; post({ t: "set", patch }); };

// ---------- Your own models: AI providers used with the user's own API key ----------
const PROVIDER_ABOUT = {
  openai: "GPT and o-series models", anthropic: "Claude models", google: "Gemini models", xai: "Grok models", deepseek: "DeepSeek models",
  mistral: "Mistral and Codestral", groq: "Open models, served fast", openrouter: "Hundreds of models, one account",
  custom: "Ollama, LM Studio, or any OpenAI-compatible API",
};
const tokens = (n) => (n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : `${Math.round(n / 1000)}k`);
function drawProviders(box, d) {
  para(box, "Add models from other providers with your own API key. Model requests go straight from this computer to the provider, which bills you for them. Your API keys stay in your system keychain and transcripts stay on this computer.");
  if (!d.allowed) {
    const note = el("div", "byo-locked");
    const words = el("div");
    words.append(el("b", "", "Switched off at LessStrict"), el("p", "d", "An admin has switched own AI providers off. Providers you added before stay saved."));
    note.append(words);
    box.appendChild(note);
    return;
  }
  // The session puts these models in its list. A session that lives in a background service from
  // before this feature cannot, so when they have not arrived after a moment the way out is offered.
  if (d.providers.some((p) => p.shown > 0 && (p.has_key || p.preset === "custom"))) {
    const stale = el("div", "byo-stale");
    stale.hidden = true;
    stale.append(el("span", "", "These models are not in your model list yet: the background service is an older copy of LS Code."), button("Inspect & switch", () => openUpdateCenter("service")));
    box.appendChild(stale);
    clearTimeout(drawProviders.timer);
    drawProviders.timer = setTimeout(() => { stale.hidden = S.models.some((m) => m.provider); }, 2500);
  }
  for (const p of d.providers) box.appendChild(providerCard(p, d));
  box.appendChild(button("Add provider", () => addProvider(d), "primary"));
}
// One model of a provider: its name, its ID and size on one line, and one control at the end.
function modelRow(m, control) {
  const row = el("div", "byo-row");
  const text = el("div", "byo-text");
  text.appendChild(el("span", "byo-name", m.name));
  text.appendChild(el("span", "byo-id", m.name === m.id ? `${tokens(m.context)} context` : `${m.id} · ${tokens(m.context)}`));
  row.append(text, control);
  return row;
}
function providerCard(p, d) {
  const card = el("div", "byo");
  const head = el("div", "byo-head");
  const title = el("div", "byo-title");
  const all = p.models.length;
  title.append(el("b", "", p.name), el("span", "byo-count", p.shown === all ? `${all} model${all === 1 ? "" : "s"}` : `${p.shown} of ${all} models`));
  const acts = el("div", "chips");
  const refresh = button("Refresh", () => act("provider_refresh", { name: p.id }));
  refresh.title = "Get this provider's current list of models";
  acts.append(
    refresh,
    button(p.signed_in ? "Sign in again" : "Change key", () => (p.signed_in ? act("provider_login", { name: p.id }) : providerForm(d.presets.find((x) => x.id === p.preset) || { id: "custom", name: p.name }, p))),
  );
  if (p.has_key && p.base && p.base.startsWith("https://")) {
    const teamBtn = makeTeamShareButton("provider", p.id, p.name);
    if (teamBtn) acts.append(teamBtn);
  }
  acts.append(button("Remove", () => act("provider_remove", { name: p.id })));
  head.append(title, acts);
  card.appendChild(head);
  if (p.problem) card.appendChild(el("p", "byo-note", `${p.problem} Add a model by its id below.`));
  if (!p.has_key && p.preset !== "custom") card.appendChild(el("p", "byo-warn", "API key missing. Change the key to use these models."));
  const list = el("div", "byo-list");
  if (p.pick) {
    // Models are added one at a time: type part of an ID or a name and take one of those that fit.
    const add = el("div", "byo-add");
    const input = el("input", "field");
    const sample = p.models[Math.min(3, all - 1)];
    input.placeholder = sample ? `Model ID, e.g. ${sample.id}` : "Model ID";
    input.setAttribute("aria-label", `Add a ${p.name} model by ID`);
    input.autocomplete = "off";
    input.spellcheck = false;
    const hits = el("div", "byo-hits");
    const go = (id) => { if (id.trim()) act("provider_model_add", { name: p.id, model: id.trim() }); };
    input.addEventListener("input", () => {
      hits.textContent = "";
      const q = input.value.trim().toLowerCase();
      if (q.length < 2) return;
      for (const m of p.models.filter((m) => !m.shown && `${m.id} ${m.name}`.toLowerCase().includes(q)).slice(0, 6)) {
        const b = el("button", "byo-hit");
        b.type = "button";
        b.append(el("span", "byo-name", m.name), el("span", "byo-id", `${m.id} · ${tokens(m.context)}`));
        b.addEventListener("click", () => go(m.id));
        hits.appendChild(b);
      }
    });
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); go(input.value); } });
    add.append(input, button("Add", () => go(input.value)));
    card.append(add, hits);
    for (const m of p.models.filter((m) => m.shown)) {
      const x = el("button", "x-btn", "×");
      x.title = `Remove ${m.name}`;
      x.setAttribute("aria-label", x.title);
      x.addEventListener("click", () => act("provider_model_remove", { name: p.id, model: m.id }));
      list.appendChild(modelRow(m, x));
    }
  } else {
    const rows = [];
    for (const m of p.models) {
      const sw = toggle(m.shown, (on) => act(on ? "provider_model_add" : "provider_model_remove", { name: p.id, model: m.id }));
      sw.setAttribute("aria-label", m.name);
      const row = modelRow(m, sw);
      rows.push([row, `${m.id} ${m.name}`.toLowerCase()]);
      list.appendChild(row);
    }
    // A long list gets a box to narrow it.
    if (all > 10) {
      const find = el("input", "field byo-find");
      find.type = "search";
      find.placeholder = "Filter models";
      find.setAttribute("aria-label", `Filter ${p.name} models`);
      find.autocomplete = "off";
      find.addEventListener("input", () => { const q = find.value.trim().toLowerCase(); for (const [row, text] of rows) row.hidden = !!q && !text.includes(q); });
      card.appendChild(find);
    }
  }
  if (list.childNodes.length) card.appendChild(list);
  const foot = el("div", "byo-row byo-foot");
  const words = el("div", "byo-text");
  words.append(el("span", "byo-name", "Show all models"), el("span", "byo-id", p.pick ? "Off: only the models you add are listed" : "On: every model from this provider is listed"));
  const sw = toggle(!p.pick, (on) => act("provider_pick", { name: p.id, on: !on }));
  sw.setAttribute("aria-label", `Show all ${p.name} models`);
  foot.append(words, sw);
  card.appendChild(foot);
  return card;
}
// Choosing which provider to add: the ones LS Code knows, and any other that speaks the same format.
function addProvider(d) {
  dialog("Add provider", (body) => {
    const pick = el("div", "byo-presets");
    for (const p of [...d.presets, { id: "custom", name: "Custom" }]) {
      const b = el("button", "byo-preset");
      b.type = "button";
      const name = el("b", "", p.name);
      if (d.providers.some((x) => x.id === p.id)) name.appendChild(el("span", "tag", "Connected"));
      b.append(name, el("span", "byo-id", PROVIDER_ABOUT[p.id] || ""));
      b.addEventListener("click", () => providerForm(p));
      pick.appendChild(b);
    }
    body.appendChild(pick);
  }, []);
}
// The key for one provider (and, for a custom one, where it is). `had` is the saved provider
// when its key is being changed.
function providerForm(p, had) {
  const sending = () => toast(`Connecting to ${p.id === "custom" ? "the provider" : p.name}…`, 4000);
  if (p.id === "custom") {
    return form(had ? `Change key for ${had.name}` : "Add custom provider", [
      { key: "name", label: "Name", placeholder: "Ollama", value: had ? had.name : "" },
      { key: "base", label: "Base URL", placeholder: "http://localhost:11434/v1", value: had ? had.base : "", hint: "Must be OpenAI-compatible. Usually ends in /v1." },
      { key: "key", label: "API key (optional)", type: "password", hint: had ? "Leave blank to keep the saved key while the Base URL stays the same. Stored in your system keychain and sent only to this server." : "Stored in your system keychain and sent only to this server." },
      { key: "context", label: "Context window (optional)", placeholder: "128000", hint: "In tokens, if the server doesn't report it." },
    ], had ? "Save" : "Connect", (v) => {
      if (!v.name.trim() || !v.base.trim()) return false;
      // replace_id: this form changes that saved provider. Without it the provider is a new one,
      // and LS Code refuses a name a saved provider already has instead of replacing it.
      act("provider_add", { preset: "custom", name: v.name, base: v.base, key: v.key, context: v.context, replace_id: had ? had.id : "" });
      sending();
    });
  }
  form(had ? `Change key for ${p.name}` : `Connect ${p.name}`, [
    { key: "key", label: "API key", type: "password", hint: had ? `Leave blank to keep the saved key. Stored in your system keychain and sent only to ${p.name}.` : `Stored in your system keychain and sent only to ${p.name}.` },
  ], had ? "Save" : "Connect", (v) => {
    if (!had && !v.key.trim()) return false;
    act("provider_add", { preset: p.id, key: v.key, signed_in: Boolean(had && had.signed_in) });
    sending();
  });
  // Where a key is made, and for OpenRouter the other way in: signing in.
  const extra = el("div", "byo-alt");
  if (p.keys_at) extra.appendChild(button("Get an API key", () => post({ t: "open", url: p.keys_at })));
  if (p.sign_in) extra.appendChild(button("Sign in with OpenRouter", () => { closeDialog(); act("provider_login", { name: p.id }); }));
  if (extra.childNodes.length) $("modal-body").appendChild(extra);
}

let drawPart = function (key, box) {
  const d = S.data[key];
  box.textContent = "";
  if (key !== "models" && d === undefined) { para(box, "Loading…"); return; }
  if (key === "models") {
    const s = S.settings;
    para(box, "Choose which models handle goal checks and subagents, and pick their thinking effort inside each selector. Leave either on Default to follow your current setup.");
    const modelsHead = el("div", "sub models-sub-first", "Models");
    box.appendChild(modelsHead);
    const activeModelName = () => {
      const id = S.state && S.state.model;
      const m = id ? S.models.find((x) => x.id === id) : null;
      return m ? (m.name || m.id) : "";
    };
    const pick = (modelField, effortField, label, about, defaultDesc) => {
      const control = createModelPicker({
        label,
        value: s[modelField] || "",
        effort: s[effortField] || "",
        allowEffort: true,
        allowDefault: true,
        defaultLabel: "Default",
        defaultDesc,
        readExternal: () => ({ value: S.settings[modelField] || "", effort: S.settings[effortField] || "" }),
        onChange: (modelId, effortId) => setting({ [modelField]: modelId || null, [effortField]: effortId || null }),
      });
      const r = line(box, label, about, control);
      r.classList.add("row-model");
      const desc = r.querySelector(".d");
      if (desc && desc.textContent.trim()) {
        if (!desc.id) desc.id = `set-field-${modelField}-about`;
        control._button.setAttribute("aria-describedby", desc.id);
      }
    };
    pick(
      "model_judge",
      "effort_judge",
      "Judge model",
      "Checks a goal's work and decides when it is done.",
      () => { const n = activeModelName(); return n ? `Follows current model (${n})` : "Follows your current model"; },
    );
    pick(
      "model_subagent",
      "effort_subagent",
      "Subagent model",
      "Research subagents and coding workers. While you work on a free model, both stay on it.",
      "Fast model for research, current model for workers",
    );
    box.appendChild(el("div", "sub", "Limits"));
    const num = (field, label, about, min, max, dflt) => {
      const i = el("input", "field");
      i.type = "number"; i.min = min; i.max = max; i.placeholder = String(dflt); i.value = s[field] ?? "";
      i.addEventListener("change", () => setting({ [field]: i.value === "" ? null : Math.max(min, Math.min(max, Number(i.value))) }));
      line(box, label, about, i);
    };
    num("judge_max_steps", "Judge steps", "Steps the judge may take to check a goal once.", 10, 500, 100);
    num("judge_questions", "Judge questions", "Times the judge may question the worker before checking.", 0, 5, 2);
    num("goal_max_rounds", "Goal rounds", "Times the judge may send the work back before LS Code asks you.", 1, 50, 8);
    num("subagent_max_steps", "Research steps", "Steps a research subagent may take on one question.", 10, 300, 40);
    num("compact_at", "Make room at (%)", "How full the model's limit may get before room is made.", 40, 95, 80);
  } else if (key === "voice") {
    if (typeof window.drawVoiceSection === "function") window.drawVoiceSection(box, d || {});
  } else if (key === "skills") {
    drawSkillsSection(box, d);
  } else if (key === "plugins") {
    drawPluginsSection(box, d || { plugins: [], active_count: 0, untrusted_count: 0 });
  } else if (key === "workflows") {
    drawWorkflowsSection(box, d || { workflows: [] });
  } else if (key === "mcp") {
    drawMcpSection(box, d || { servers: [], catalog: [] });
  } else if (key === "memory") {
    para(box, "3-tier persistent memory LS Code keeps between conversations. The AI can read, update, curate, and search these; you can edit and deduplicate them here too.");
    const memBar = el("div", "rule-head-acts");
    const memFilter = el("input", "find");
    memFilter.type = "search";
    memFilter.placeholder = "Filter saved facts…";
    memFilter.setAttribute("aria-label", "Filter saved facts");
    memFilter.value = S.memFilter || "";
    const listWrap = el("div", "");
    const renderMem = () => {
      const q = (memFilter.value || "").trim().toLowerCase();
      S.memFilter = memFilter.value || "";
      listWrap.innerHTML = "";
      for (const [scope, title, ph] of [
        ["project", "About this project (.lscode/memory.md)", "Tests run with cargo test"],
        ["personal", "Personal memory (global facts & workflows)", "Always explain database migrations first"],
        ["user", "User profile (USER.md — role, stack & preferences)", "Senior Rust & TypeScript engineer; prefers concise diffs"],
      ]) {
        const all = d[scope] || [];
        const shown = all.map((f, i) => [f, i]).filter(([f]) => !q || String(f).toLowerCase().includes(q));
        listWrap.appendChild(el("div", "sub", `${title} (${q ? `${shown.length}/${all.length}` : all.length})`));
        shown.forEach(([f, i]) => line(
          listWrap,
          f,
          "",
          button("Edit", () => form(`Edit fact (${scope})`, [{ key: "fact", label: "One sentence", value: f }], "Save", (v) => { if (!v.fact.trim()) return false; act("memory_edit", { scope, number: i + 1, fact: v.fact.trim() }); })),
          button("Forget", () => act("memory_forget", { scope, number: i + 1 }))
        ));
        if (!shown.length) para(listWrap, q ? "No matching facts." : "Nothing yet.");
        listWrap.appendChild(button("Add a fact…", () => form(`Remember (${title.split(" (")[0]})`, [{ key: "fact", label: "One sentence", placeholder: ph }], "Remember", (v) => { if (!v.fact.trim()) return false; act("memory_add", { scope, fact: v.fact.trim() }); })));
      }
    };
    memFilter.addEventListener("input", renderMem);
    memBar.append(memFilter, button("Curate & deduplicate", () => act("memory_curate", { dry_run: false })));
    box.append(memBar, listWrap);
    renderMem();
  } else if (key === "rules") {
    const uRules = (d && Array.isArray(d.user)) ? d.user : [];
    const pRules = (d && Array.isArray(d.project)) ? d.project : [];
    para(box, "Declarative allow / ask / deny glob rules evaluated last-match-wins. An explicit deny ALWAYS blocks — even in Full access mode.");
    const addForm = () => form("Add permission rule", [
      { key: "effect", label: "Effect", type: "select", value: "deny", options: [["deny", "Deny (always block, even in Full mode)"], ["ask", "Ask (always confirm with you)"], ["allow", "Allow (auto-approve matching calls)"]] },
      { key: "tool", label: "Tool", type: "select", value: "shell", options: [["shell", "shell (terminal commands)"], ["read", "read (read_file, grep, glob)"], ["edit", "edit (edit_file, multi_edit)"], ["write", "write (write_file)"], ["webfetch", "webfetch (web requests)"], ["mcp", "mcp (MCP server tools)"], ["browser", "browser (browser automation)"], ["*", "* (any tool)"]] },
      { key: "pattern", label: "Glob pattern", placeholder: "e.g. git *  or  *.env*  or  *rm -rf*", hint: "Matches command string for shell, path for file tools, URL for webfetch, or tool name for MCP." },
      { key: "note", label: "Reason / note (optional)", placeholder: "e.g. Keep secret files unreadable" },
    ], "Add rule", (v) => {
      if (!v.tool || !v.pattern.trim()) return false;
      act("rule_add", { effect: v.effect, tool: v.tool, pattern: v.pattern.trim(), note: (v.note || "").trim() });
    });

    const headActs = el("div", "rule-head-acts");
    headActs.appendChild(button("Add rule…", addForm, "primary"));
    if (uRules.length) headActs.appendChild(button("Clear all", () => act("rule_clear")));
    box.appendChild(headActs);

    box.appendChild(el("div", "sub", "Quick guardrail presets"));
    const presets = el("div", "rule-presets");
    for (const [label, eff, tool, pat, note] of [
      ["Block reading .env files", "deny", "read", "*.env*", "Never read .env files"],
      ["Allow git status/diff/log", "allow", "shell", "git *", "Safe git commands"],
      ["Block rm -rf", "deny", "shell", "*rm -rf*", "Block recursive force delete"],
      ["Ask before force push", "ask", "shell", "*push*--force*", "Confirm before force push"],
    ]) {
      const exists = uRules.some((r) => r.effect === eff && r.tool === tool && r.pattern === pat);
      const b = button(exists ? `✓ ${label}` : `+ ${label}`, () => {
        if (!exists) act("rule_add", { effect: eff, tool, pattern: pat, note });
      });
      if (exists) b.disabled = true;
      presets.appendChild(b);
    }
    box.appendChild(presets);

    box.appendChild(el("div", "sub", `Your rules${d && d.user_path ? ` (${d.user_path})` : ""}`));
    if (!uRules.length) {
      para(box, "No user permission rules configured yet.");
    } else {
      const list = el("div", "rule-list");
      uRules.forEach((r, i) => {
        const card = el("div", "rule-card");
        const left = el("div", "rule-main");
        const top = el("div", "rule-top");
        top.append(
          el("span", `rule-eff eff-${r.effect}`, String(r.effect || "").toUpperCase()),
          el("span", "rule-tool mono", r.tool || "*"),
          el("code", "rule-pat", r.pattern || "*")
        );
        left.appendChild(top);
        if (r.note) left.appendChild(el("div", "rule-note", r.note));
        card.append(left, button("Remove", () => act("rule_remove", { number: i + 1 })));
        list.appendChild(card);
      });
      box.appendChild(list);
    }

    if (pRules.length) {
      box.appendChild(el("div", "sub", `Project safety rules (${d.project_path || ".lscode/permissions.json"} — read-only)`));
      para(box, "Repository rules can only tighten safety (ask / deny); any allow rule in a repo file is automatically ignored.");
      const plist = el("div", "rule-list");
      pRules.forEach((r) => {
        const card = el("div", "rule-card");
        const left = el("div", "rule-main");
        const top = el("div", "rule-top");
        top.append(
          el("span", `rule-eff eff-${r.effect}`, String(r.effect || "").toUpperCase()),
          el("span", "rule-tool mono", r.tool || "*"),
          el("code", "rule-pat", r.pattern || "*")
        );
        left.appendChild(top);
        if (r.note) left.appendChild(el("div", "rule-note", r.note));
        card.appendChild(left);
        plist.appendChild(card);
      });
      box.appendChild(plist);
    }
  } else if (key === "team") {
    drawTeamSection(box, d || {
      signed_in: !!(S.boot && S.boot.signed_in || S.boot && S.boot.signedIn),
      team: S.boot ? S.boot.team : null,
      teams: S.boot ? (S.boot.teams || []) : [],
      can_create_team: !!(S.boot && S.boot.can_create_team),
      can_share_team_providers: !!(S.boot && S.boot.can_share_team_providers),
      teams_url: (S.boot && S.boot.teams_url) || "https://lessstrict.com/dashboard/teams",
    });
  } else if (key === "subscriptions") {
    drawSubscriptionsSection(box, d || { auto_connect: true, connected: 0, installed: 0, items: [] });
  } else if (key === "providers") {
    drawProviders(box, d);
  } else if (key === "local") {
    drawLocalSection(box, d || { allowed: false, models: [], runtimes: [], recommended: [] });
  } else if (key === "servers") {
    para(box, "Servers the AI can work on by nickname, over SSH. Where they are and how to log in stays in this computer's keychain; the AI never sees it.");
    for (const s of d) line(box, s.name, `${s.where} · ${s.key ? "key file" : "password"}${s.note ? ` · ${s.note}` : ""}`, button(s.trusted ? "Trusted" : "Asks first", () => act("server_policy", { name: s.name, trusted: !s.trusted })), button("Test", () => { act("server_test", { name: s.name }); $("settings").hidden = true; }), button("Remove", () => act("server_remove", { name: s.name })));
    box.appendChild(button("Add a server…", () => form("Add a server", [
      { key: "name", label: "Nickname", placeholder: "staging" },
      { key: "host", label: "Address", placeholder: "203.0.113.10 or server.example.com" },
      { key: "port", label: "Port", placeholder: "22" },
      { key: "user", label: "User", placeholder: "deploy" },
      { key: "key_file", label: "Private key file (optional)", placeholder: "C:\\Users\\you\\.ssh\\id_ed25519", hint: "Leave empty to sign in with a password." },
      { key: "secret", label: "Password, or the key file's passphrase", type: "password", hint: "Stored in this computer's keychain." },
      { key: "note", label: "Note for the AI (optional)", placeholder: "staging web server, Ubuntu 24.04" },
    ], "Save", (v) => { act("server_add", v); })));
  } else if (key === "dbs") {
    para(box, "Databases the AI can query by nickname. The address and password stay in this computer's keychain; the AI never sees them.");
    for (const b of d) line(box, b.name, `${b.kind} · ${b.read_only ? "read-only" : "changes need your yes"}${b.note ? ` · ${b.note}` : ""}`, button("Remove", () => act("db_remove", { name: b.name })));
    box.appendChild(button("Add a database…", () => form("Add a database", [
      { key: "name", label: "Nickname", placeholder: "shop" },
      { key: "url", label: "Connection address", type: "password", placeholder: "postgres://user:password@host:5432/dbname  or  mysql://…", hint: "PostgreSQL or MySQL. Stored in this computer's keychain." },
      { key: "read_only", label: "Read-only: never let the AI change data here", type: "check", value: true },
      { key: "note", label: "Note for the AI (optional)", placeholder: "production orders database" },
    ], "Save", (v) => { act("db_add", v); })));
  } else if (key === "schedules") {
    const items = Array.isArray(d) ? d : [];
    const pausedAll = items.some((j) => j.paused_all === true);
    para(box, "Autonomous background tasks with standard 5-field cron, DST-aware timezones, retries, zero-token script watchdogs, max runs, and in-place editing.");
    if (pausedAll) para(box, "All scheduled tasks are currently paused globally.");
    const schedFields = (j) => [
      { key: "name", label: "Label (optional)", value: j ? (j.name || "") : "", placeholder: "Morning CI check" },
      { key: "when", label: "Schedule or 5-field cron", value: j ? "" : "", placeholder: j ? `Leave blank to keep (${j.when})` : "daily 09:00  or  cron \"0 9 * * 1-5\"", hint: "every 30m · daily 09:00 · weekdays 9:30 · in 45m · @daily · @weekdays · cron \"0 9 * * 1-5\"" },
      { key: "timezone", label: "Timezone (optional)", value: j ? (j.timezone || "") : "", placeholder: "Local (or UTC, America/New_York, Asia/Karachi)" },
      { key: "max_retries", label: "Auto-retries on failure (0-5)", value: j ? String(j.max_retries || 0) : "0", placeholder: "0" },
      { key: "max_runs", label: "Max runs (optional, blank = unlimited)", value: j && j.max_runs ? String(j.max_runs) : "", placeholder: "Unlimited" },
      { key: "script", label: "Zero-token shell script (optional, skips LLM)", value: j ? (j.script || "") : "", placeholder: "e.g. git status --short" },
      { key: "task", label: "The task (for LLM runs)", type: "textarea", rows: 4, value: j ? (j.task || "") : "", placeholder: "What the AI should do each time." },
    ];
    for (const j of items) {
      const card = el("div", "sched");
      const head = el("div", "sched-head");
      const titleLabel = j.name ? `${j.name} · ${j.when}` : j.when;
      const stateText = j.running ? "Running now" : j.enabled === false ? "Paused" : j.ran ? `Last run ${ago(j.ran)}` : "Scheduled";
      const runMeta = j.max_runs ? ` · ${j.run_count || 0}/${j.max_runs} runs` : "";
      const kindMeta = j.script ? " · script (0 tokens)" : ` · ${j.mode} mode`;
      head.append(
        el("b", "", titleLabel),
        el("span", "muted", `${short(j.folder)}${kindMeta}${j.timezone ? ` · ${j.timezone}` : ""}${j.max_retries ? ` · ${j.max_retries} retr${j.max_retries === 1 ? "y" : "ies"}` : ""}${runMeta}`),
        el("span", "sched-state" + (j.running ? " on" : ""), stateText)
      );
      card.append(head, folded(j.script ? `$ ${j.script}${j.task ? `\n${j.task}` : ""}` : j.task, 3));
      if (Array.isArray(j.next_runs) && j.next_runs.length && j.enabled !== false) {
        card.append(el("div", "d mono", `Next runs: ${j.next_runs.join("  ·  ")}`));
      }
      if (j.last) card.append(el("div", "sub", j.running ? "What the run before this one reported" : "What it reported"), folded(j.last, 4));
      const acts = el("div", "chips");
      if (j.run) acts.append(button(j.running ? "See the run so far" : "Open the last run", () => { $("close-settings").click(); post({ t: "resume", id: j.run }); }));
      acts.append(
        button("Edit", () => form("Edit scheduled task", schedFields(j), "Save changes", (v) => {
          const retries = parseInt(v.max_retries || "0", 10) || 0;
          const mr = parseInt(v.max_runs || "0", 10) || 0;
          const rawWhen = (v.when || "").trim();
          const isBareCron = rawWhen.split(/\s+/).length === 5 && !/^(every|daily|weekdays|once|in|at|cron)\b/i.test(rawWhen);
          act("schedule_edit", {
            id: j.id || String(j.n),
            name: (v.name || "").trim(),
            when: isBareCron ? "" : rawWhen,
            cron: isBareCron ? rawWhen : "",
            timezone: (v.timezone || "").trim(),
            max_retries: Math.max(0, Math.min(5, retries)),
            max_runs: mr > 0 ? mr : null,
            script: (v.script || "").trim(),
            task: (v.task || "").trim(),
          });
        }, "Updates in place without losing run history.")),
        button(j.enabled === false ? "Resume" : "Pause", () => act("schedule_toggle", { id: j.id || String(j.n), enabled: j.enabled === false })),
        button("Run now", () => { S.schedWatch = Date.now() + 45000; act("schedule_run", { n: j.n }); }),
        button("Remove", () => act("schedule_remove", { n: j.n }))
      );
      card.appendChild(acts);
      box.appendChild(card);
    }
    clearTimeout(S.schedPoll);
    if (items.some((j) => j.running) || Date.now() < (S.schedWatch || 0)) S.schedPoll = setTimeout(() => { if (!$("settings").hidden && box.offsetParent !== null) post({ t: "q", what: "schedules" }); }, 4000);
    const schedActs = el("div", "rule-head-acts");
    schedActs.appendChild(button("Schedule a task…", () => form("Schedule a task", schedFields(null), "Schedule", (v) => {
      const retries = parseInt(v.max_retries || "0", 10) || 0;
      const mr = parseInt(v.max_runs || "0", 10) || 0;
      const rawWhen = (v.when || "").trim();
      const isBareCron = rawWhen.split(/\s+/).length === 5 && !/^(every|daily|weekdays|once|in|at|cron)\b/i.test(rawWhen);
      act("schedule_add", {
        name: (v.name || "").trim(),
        when: isBareCron ? "" : rawWhen,
        cron: isBareCron ? rawWhen : "",
        timezone: (v.timezone || "").trim(),
        max_retries: Math.max(0, Math.min(5, retries)),
        max_runs: mr > 0 ? mr : null,
        script: (v.script || "").trim(),
        task: (v.task || "").trim(),
      });
    }, "Runs in this project folder with the active permission mode (or directly as a shell script when set).")));
    if (items.length) {
      schedActs.appendChild(button(pausedAll ? "Resume all" : "Pause all", () => act("schedule_pause_all", { paused: !pausedAll })));
    }
    box.appendChild(schedActs);
  } else if (key === "custom") {
    para(box, "Your own reusable /commands and subagents from .lscode/, .claude/, and .opencode/ (both in this project and in your home folder).");
    const cmds = d.commands || [], agents = d.agents || [];
    box.appendChild(el("div", "sub", `Commands (${cmds.length})`));
    if (!cmds.length) para(box, "No custom commands yet. Add a markdown file in .lscode/commands/<name>.md to run it with /<name>.");
    for (const c of cmds) {
      const hint = c.hint ? ` ${c.hint}` : "";
      line(box, `/${c.name}${hint}`, `${c.about || "Custom command"} · ${c.origin}`, button("Use", () => { $("close-settings").click(); const i = $("input"); i.value = `/${c.name} `; grow(); i.focus(); }));
    }
    box.appendChild(el("div", "sub", `Custom agents (${agents.length})`));
    if (!agents.length) para(box, "No custom agents yet. Add a markdown file in .lscode/agents/<name>.md with optional model and tool constraints.");
    for (const a of agents) {
      const tags = [a.origin, a.read_only ? "read-only" : "read/write", a.model ? `model: ${a.model}` : ""].filter(Boolean).join(" · ");
      line(box, a.name, `${a.about || "Custom agent"} (${tags})`, el("span", "muted", ""));
    }
  } else if (key === "hooks") {
    para(box, `Lifecycle commands from ${d.path || "~/.lscode/hooks.json"} (one command per line, 60s timeout). Pre-tool hooks that exit with code 2 deterministically block the action and report their output to the AI.`);
    if (d.error) box.appendChild(el("p", "error-text", d.error));
    const vars = el("div", "hook-vars");
    for (const [v, tip] of [
      ["{path}", "File path in before_edit / after_edit"],
      ["LSCODE_COMMAND", "Shell command env var in before_shell"],
      ["LSCODE_STATUS", "done / stopped / failed in on_finish"],
      ["LSCODE_SUMMARY", "Task or compaction summary env var"],
      ["exit 2", "Blocks tool call in before_shell / before_edit"],
    ]) {
      const chip = el("span", "hook-var mono", v);
      chip.title = tip;
      vars.appendChild(chip);
    }
    box.appendChild(vars);

    const a = el("textarea", "field long tall"); a.rows = 3; a.value = (d.after_edit || []).join("\n"); a.placeholder = "After a file change, e.g. npx prettier --write {path}";
    const f = el("textarea", "field long tall"); f.rows = 2; f.value = (d.on_finish || []).join("\n"); f.placeholder = "When a task finishes, e.g. notify-send \"LS Code\" \"$LSCODE_STATUS\"";
    const bs = el("textarea", "field long tall"); bs.rows = 2; bs.value = (d.before_shell || []).join("\n"); bs.placeholder = "Before a shell command (exit 2 blocks), e.g. guard script reading LSCODE_COMMAND";
    const be = el("textarea", "field long tall"); be.rows = 2; be.value = (d.before_edit || []).join("\n"); be.placeholder = "Before editing a file (exit 2 blocks), e.g. check-writable {path}";
    const oc = el("textarea", "field long tall"); oc.rows = 2; oc.value = (d.on_compact || []).join("\n"); oc.placeholder = "After context compaction (LSCODE_SUMMARY, LSCODE_CWD)";

    const appendUnique = (ta, cmd) => {
      const lines = ta.value.split("\n").map((s) => s.trim()).filter(Boolean);
      if (!lines.includes(cmd)) { lines.push(cmd); ta.value = lines.join("\n"); }
    };
    const presets = el("div", "rule-presets");
    for (const [label, target, cmd] of [
      ["+ Prettier (after_edit)", a, "npx prettier --write {path}"],
      ["+ rustfmt (after_edit)", a, "rustfmt {path}"],
      ["+ Ruff check --fix", a, "ruff check --fix {path}"],
      ["+ gofmt (after_edit)", a, "gofmt -w {path}"],
      ["+ ESLint --fix", a, "npx eslint --fix {path}"],
    ]) {
      presets.appendChild(button(label, () => appendUnique(target, cmd)));
    }
    box.appendChild(el("div", "sub", "Quick formatter & linter presets"));
    box.appendChild(presets);

    // Each box is named by the heading above it, not by its example text.
    const aTitle = el("div", "sub", "After a file change (after_edit)"), fTitle = el("div", "sub", "When a task finishes (on_finish)");
    const bsTitle = el("div", "sub", "Before a shell command (before_shell · exit 2 blocks)");
    const beTitle = el("div", "sub", "Before a file edit (before_edit · exit 2 blocks)");
    const ocTitle = el("div", "sub", "After conversation compaction (on_compact)");
    nameRowFields(aTitle, null, a); nameRowFields(fTitle, null, f);
    nameRowFields(bsTitle, null, bs); nameRowFields(beTitle, null, be); nameRowFields(ocTitle, null, oc);
    box.append(
      aTitle, a,
      bsTitle, bs,
      beTitle, be,
      ocTitle, oc,
      fTitle, f,
      button("Save hooks", () => act("hooks_save", {
        before_shell: bs.value.split("\n"),
        before_edit: be.value.split("\n"),
        after_edit: a.value.split("\n"),
        on_compact: oc.value.split("\n"),
        on_finish: f.value.split("\n"),
      }), "primary")
    );
  } else if (key === "remote") {
    para(box, "Watch and control the sessions on this computer from your LessStrict dashboard.");
    if (!d.available) para(box, "Remote control is not switched on for your account at LessStrict yet.");
    line(box, "Remote control", d.service ? "Shared by every session on this computer." : "Needs the background service, which is not running for this session.", toggle(d.enabled, (on) => act("remote_set", { on })));
    line(box, "Passphrase lock", d.locked ? "On: the dashboard needs your passphrase, and LessStrict only ever sees scrambled data." : "Off: set one so that your account alone is not enough.", button(d.locked ? "Change…" : "Set…", () => form("Lock remote control", [{ key: "passphrase", label: "Passphrase", type: "password", hint: "At least 8 characters; a few random words work well. It cannot be recovered: if you forget it, set a new one here." }], "Lock", (v) => { act("lock_set", { passphrase: v.passphrase }); })), ...(d.locked ? [button("Remove", () => act("lock_clear"))] : []));
  } else if (key === "proxy") {
    para(box, "Send LS Code's traffic and the AI's commands through a proxy. It only applies inside LS Code; your computer's own network settings are not changed.");
    line(box, d.address || "No proxy saved", d.address ? "The password is hidden." : "", button(d.address ? "Change…" : "Set…", () => form("Proxy address", [{ key: "address", label: "Address", type: "password", placeholder: "host:port  ·  host:port:user:password  ·  socks5://user:password@host:1080" }], "Save", (v) => { act("proxy_set", { address: v.address }); })), ...(d.address ? [button("Forget", () => act("proxy_forget"))] : []));
    if (d.address) {
      const c = el("div", "choice");
      for (const [mode, name, about] of [["always", "Always", "Everything LS Code and the AI's commands do goes through it."], ["when-needed", "When needed", "Only when the AI asks for it on a command."], ["off", "Off", "Saved but not used."]]) {
        const b = el("button");
        b.setAttribute("role", "radio");
        b.setAttribute("aria-checked", String((S.settings.proxy_mode || "always") === mode));
        b.append(el("span", "n", name), el("span", "d", about));
        b.addEventListener("click", () => { setting({ proxy_mode: mode }); drawPart("proxy", box); });
        c.appendChild(b);
      }
      box.appendChild(c);
    }
  }
};

// ---------- Pictures the work produced are shown where they were made ----------
window.onToolOutput = function (t, e) {
  const text = `${e.output || ""}\n${t.summary || ""}`;
  const found = text.match(/(?:[A-Za-z]:[\\/]|\/)[^\n"<>|*?]+?\.(?:png|jpe?g|webp|gif)\b/gi) || [];
  const made = (t.summary || "").match(/^Create image (.+\.(?:png|jpe?g|webp|gif))$/i);
  if (made) found.push(made[1]);
  for (const p of [...new Set(found.map((f) => f.trim()))].slice(0, 4)) {
    const img = el("img", "shot");
    img.src = "picture?p=" + encodeURIComponent(p);
    img.alt = `Picture: ${p}`;
    img.title = "Click to enlarge";
    img.addEventListener("error", () => img.remove());
    img.addEventListener("load", () => follow());
    img.addEventListener("click", () => img.classList.toggle("big"));
    t.body.appendChild(img);
    t.body.hidden = false;
  }
};

// ---------- What was undone is dimmed, so the conversation shows where it now stands ----------
window.onNotice = function (text, node) {
  // An undo taken back: what was dimmed stands again.
  if (/^(Put back what the rewind|Redone:)/.test(text)) { document.querySelectorAll("#feed .undone").forEach((n) => n.classList.remove("undone")); return; }
  const m = text.match(/^Rewound to before "([\s\S]*?)":/);
  if (!m) return;
  const label = m[1].replace(/(…|\.\.\.)$/, "");
  const start = [...document.querySelectorAll("#feed .msg-user")].reverse().find((u) => u.firstChild && u.firstChild.textContent.startsWith(label));
  for (let n = start; n && n !== node; n = n.nextElementSibling) n.classList.add("undone");
};

// ---------- Earlier messages come back with the up arrow, as in the terminal ----------
S.sent = [];
S.sentAt = -1;
S.sentDraft = "";
$("input").addEventListener("input", () => {
  if (S.sentAt >= 0) { S.sentAt = -1; S.sentDraft = ""; }
});
document.addEventListener("keydown", (e) => {
  const input = $("input");
  if (e.target !== input || e.isComposing || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
  if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
  // Never hijack arrows while the /slash or @mention popup is open.
  const slashEl = $("slash");
  const mentionEl = $("mention-pop");
  if ((slashEl && !slashEl.hidden) || (mentionEl && !mentionEl.hidden)) return;
  const posStart = input.selectionStart ?? 0;
  const posEnd = input.selectionEnd ?? posStart;
  if (posStart !== posEnd) return;
  const val = input.value;
  const onFirstLine = !val.slice(0, posStart).includes("\n");
  const onLastLine = !val.slice(posEnd).includes("\n");
  if (e.key === "ArrowUp" && S.sent.length && onFirstLine && (val === "" || S.sentAt >= 0)) {
    e.preventDefault();
    if (S.sentAt < 0) S.sentDraft = val;
    S.sentAt = S.sentAt < 0 ? S.sent.length - 1 : Math.max(0, S.sentAt - 1);
    input.value = S.sent[S.sentAt];
    grow();
    input.setSelectionRange(input.value.length, input.value.length);
  } else if (e.key === "ArrowDown" && S.sentAt >= 0 && onLastLine) {
    e.preventDefault();
    S.sentAt += 1;
    if (S.sentAt >= S.sent.length) {
      S.sentAt = -1;
      input.value = S.sentDraft || "";
      S.sentDraft = "";
    } else {
      input.value = S.sent[S.sentAt];
    }
    grow();
    input.setSelectionRange(input.value.length, input.value.length);
  }
}, true);

// ---------- A skill can be asked for by its name, /debug for example ----------
S.skills = [];
window.trySkill = function (name, rest) {
  const k = S.skills.find((s) => s[0].toLowerCase() === name.toLowerCase());
  if (!k) return false;
  // Sent while a task runs it would reach the AI as the bare words, not as the command or the skill. What was typed stays in the box.
  if (S.busy) { $("input").value = `/${name}${rest.trim() ? " " + rest.trim() : ""}`; grow(); toast("Wait for the current task to finish first"); return true; }
  // One of the user's own commands goes as typed; the engine puts its saved text in.
  const typed = `/${k[0]}${rest.trim() ? " " + rest.trim() : ""}`;
  const isDirectCmd = k[2] === "command" || String(k[2] || "").startsWith("plugin:");
  const text = isDirectCmd ? typed : rest.trim() ? `Use the ${k[0]} skill: ${rest.trim()}` : `Use the ${k[0]} skill.`;
  userMessage(`/${name}${rest.trim() ? " " + rest.trim() : ""}`, S.busy);
  S.own.push(text);
  post({ t: "cmd", cmd: { Submit: text } });
  return true;
};
const moreEvents = window.onMoreEvent;
window.onMoreEvent = function (kind, v) {
  moreEvents(kind, v);
  if (kind === "Skills") S.skills = v || [];
  if (kind === "Refreshed" && v.latest_version && S.boot) {
    if (newer(v.latest_version, S.latestVersion || S.boot.version)) S.latestVersion = v.latest_version;
    syncUpdateChrome();
    if (newer(v.latest_version, S.boot.version) && !S.toldUpdate && (S.boot.store || (S.settings && S.settings.auto_update_off))) {
      S.toldUpdate = true;
      toast(
        S.boot.store
          ? `LS Code ${v.latest_version} is available (you have ${S.boot.version}). Click Update in the sidebar to open Microsoft Store.`
          : `LS Code ${v.latest_version} is available (you have ${S.boot.version}). Click Update in the sidebar to install it.`,
        9000
      );
    }
  }
};
function newer(a, b) {
  const [x, y] = [a, b].map((v) => String(v || "").replace(/^v/i, "").split(".").map((n) => parseInt(n, 10) || 0));
  for (let i = 0; i < 3; i++) { if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0); }
  return false;
}
window.isNewerVersion = newer;

// ---------- Keys and tips ----------
MORE.push(["Keys and tips", "Keyboard shortcuts and slash commands (Ctrl+/)", () => {
  if (window.openShortcutsModal) return window.openShortcutsModal();
  dialog("Keys and tips", (body) => {
    const tb = el("table", "kv keys");
    for (const [k, v] of [
      ["Enter", "Send. While the AI works, your message reaches it at its next step"],
      ["Shift+Enter", "A new line in your message"],
      ["Esc, then Esc", "Stop the running task (or pause a goal)"],
      ["Up / Down", "Bring back messages you sent earlier"],
      ["Ctrl+K", "Command palette — jump to any command, project, or conversation"],
      ["Ctrl+Shift+D", "Workspace inspector (Changes & Diffs, Files, Code, Checkpoints)"],
      ["Ctrl+/", "Show keyboard shortcuts"],
    ]) { const tr = el("tr"); tr.append(el("td", "", k), el("td", "", v)); tb.appendChild(tr); }
    body.appendChild(tb);
    body.appendChild(el("p", "d", "Closing the window while a task runs leaves it running in the background; open LS Code again and it is listed on the left. The terminal (lscode) shows the same conversations and settings."));
  });
}]);
(function addHelp() {
  const menu = $("more").querySelector(".menu");
  const [name, about, fn] = MORE[MORE.length - 1];
  const b = el("button");
  b.append(el("span", "n", name), el("span", "d", about));
  b.addEventListener("click", () => { closeMenus(); fn(); });
  menu.appendChild(b);
})();

// ---------- Skills & MCP Flagship UI (Search, Authoring, Tool Inspector, Edit, Test, Import) ----------
const SK_UI = { query: "", scope: "all", detailName: null, detailPart: "" };
const MCP_UI = { catQuery: "", catGroup: "All", openTools: new Set(), testing: new Set(), tests: new Map() };

const SKILL_TEMPLATES = [
  {
    id: "workflow",
    label: "Workflow checklist",
    name: "release-checklist",
    desc: "Step-by-step release checklist before tagging and shipping",
    body: "# When to use\nUse this skill before tagging a release or pushing production updates.\n\n# Steps\n1. Run the full test suite and confirm zero warnings.\n2. Verify version bump, changelog, and lockfiles match.\n3. Check for stray debug code or untracked scratch files.\n4. Summarize every verification command and its outcome.",
  },
  {
    id: "style",
    label: "Code conventions",
    name: "house-style",
    desc: "Follow our team's architecture, naming, and error-handling standards",
    body: "# Principles\n- Prefer small, single-responsibility modules.\n- Return actionable, user-facing errors without leaking internals.\n- Keep public interfaces minimal and backwards-compatible.\n\n# Verification\nAlways add a focused unit test for each behavior change.",
  },
  {
    id: "review",
    label: "Review & audit",
    name: "api-review",
    desc: "Audit API endpoints for auth, validation, rate limits, and edge cases",
    body: "# Audit checklist\n1. Verify authentication and authorization on every mutating route.\n2. Confirm strict input validation and safe error codes.\n3. Check idempotency and concurrency edge cases.\n4. Report concrete file:line findings ordered by severity.",
  },
  {
    id: "blank",
    label: "Blank",
    name: "",
    desc: "",
    body: "# Instructions\nWrite clear, step-by-step instructions for the AI to follow when this skill is loaded.",
  },
];

function openSkillEditor(opts) {
  const init = opts || {};
  const isEdit = !!init.edit;
  let scope = init.scope || "project";
  dialog(isEdit ? `Edit skill · ${init.name}` : "Create a new skill", (body) => {
    const wrap = el("div", "sk-editor");
    if (!isEdit) {
      const tRow = el("div", "sk-tpl-row");
      tRow.append(el("span", "muted", "Templates:"));
      for (const tpl of SKILL_TEMPLATES) {
        const tb = button(tpl.label, () => {
          if (!isEdit && tpl.name && !nameIn.value.trim()) nameIn.value = tpl.name;
          if (tpl.desc && !descIn.value.trim()) descIn.value = tpl.desc;
          bodyIn.value = tpl.body;
          bodyIn.focus();
        });
        tRow.append(tb);
      }
      wrap.append(tRow);

      const scRow = el("div", "sk-scope-row");
      const mkScope = (val, label) => {
        const b = el("button", "sk-pill", label);
        b.type = "button";
        b.setAttribute("aria-pressed", String(scope === val));
        b.addEventListener("click", () => {
          scope = val;
          for (const x of scRow.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === b));
        });
        return b;
      };
      scRow.append(el("span", "muted", "Save in:"), mkScope("project", "This project (.lscode/skills)"), mkScope("personal", "Personal (~/.lscode/skills)"));
      wrap.append(scRow);
    }

    const nameLab = el("label", "field-row");
    const nameIn = el("input", "field long");
    nameIn.value = init.name || "";
    nameIn.placeholder = "e.g. release-notes";
    nameIn.disabled = isEdit;
    nameLab.append(el("span", "lab", "Name (used as /name)"), nameIn, el("span", "muted", "Letters, digits, - and _ (up to 64 chars)."));

    const descLab = el("label", "field-row");
    const descIn = el("input", "field long");
    descIn.value = init.description || "";
    descIn.placeholder = "When the AI should load this skill (1 concise sentence)";
    descLab.append(el("span", "lab", "Description"), descIn);

    const bodyLab = el("label", "field-row");
    const bodyIn = el("textarea", "field long tall sk-md");
    bodyIn.rows = 11;
    bodyIn.value = init.body || "";
    bodyIn.placeholder = "# Steps\nWrite clear instructions for the AI to follow…";
    bodyLab.append(el("span", "lab", "Instructions (Markdown)"), bodyIn);

    wrap.append(nameLab, descLab, bodyLab);
    wrap._get = () => ({ scope, name: nameIn.value.trim(), description: descIn.value.trim(), body: bodyIn.value });
    body.append(wrap);
    requestAnimationFrame(() => (isEdit ? bodyIn : nameIn).focus());
  }, [
    [isEdit ? "Save changes" : "Save skill", "primary", () => {
      const wrap = $("modal-body")?.querySelector(".sk-editor");
      if (!wrap) return false;
      const v = wrap._get();
      if (!v.name) { toast("Enter a skill name first.", 3000, true); return false; }
      if (!v.body.trim()) { toast("Write the skill instructions first.", 3000, true); return false; }
      act("skill_save", v);
      closeDialog();
    }],
  ]);
}

function openSkillDetail(name, part) {
  SK_UI.detailName = name;
  SK_UI.detailPart = part || "";
  S.dialog = "skill_detail";
  dialog(`Skill · ${name}`, (body) => {
    body.append(el("p", "d", "Loading skill instructions…"));
  }, []);
  post({ t: "q", what: "skill_detail", name, part: part || "" });
}

function renderSkillDetailModal(payload) {
  if (!payload || !payload.ok || !payload.detail) {
    dialog(`Skill · ${SK_UI.detailName || ""}`, (body) => {
      body.append(el("p", "error-text", (payload && payload.error) || "Could not load skill."));
    }, []);
    return;
  }
  const d = payload.detail;
  const acts = [];
  if (d.builtin) {
    acts.push(["Customize copy…", "primary", () => openSkillEditor({ name: d.name, description: d.description, body: d.body, scope: "project", edit: false })]);
  } else {
    acts.push(["Delete", "quiet", () => {
      dialog(`Delete skill "${d.name}"?`, (b) => b.append(el("p", "d", `Removes ${d.path || "this skill folder"} from disk. This cannot be undone.`)), [
        ["Delete skill", "danger", () => { act("skill_delete", { name: d.name }); closeDialog(); }],
      ]);
    }]);
    acts.push(["Open folder", "", () => act("skill_open_dir", { name: d.name, scope: d.origin })]);
    acts.push(["Edit", "primary", () => openSkillEditor({ name: d.name, description: d.description, body: d.body, scope: d.origin, edit: true })]);
  }
  dialog(`/${d.name}`, (body) => {
    const meta = el("div", "sk-detail-meta");
    meta.append(
      el("span", `sk-badge orig-${d.origin}`, d.origin),
      el("span", "sk-badge", `${d.lines} lines · ~${d.tokens} prompt tok`),
      d.path ? el("span", "muted sk-path", d.path) : el("span", "muted", "Built into LS Code")
    );
    body.append(meta);
    if (d.description) body.append(el("p", "d", d.description));
    if (d.parts && d.parts.length) {
      const tabs = el("div", "sk-parts-tabs");
      const mkTab = (label, pVal) => {
        const b = el("button", "sk-pill", label);
        b.type = "button";
        b.setAttribute("aria-pressed", String((SK_UI.detailPart || "") === pVal));
        b.addEventListener("click", () => {
          SK_UI.detailPart = pVal;
          post({ t: "q", what: "skill_detail", name: d.name, part: pVal });
        });
        return b;
      };
      tabs.append(mkTab("SKILL.md", ""));
      for (const p of d.parts) tabs.append(mkTab(p, p));
      body.append(tabs);
    }
    const pre = el("pre", "sk-pre", d.body || "(empty)");
    body.append(pre);
  }, acts);
}

function drawPluginsSection(box, d) {
  const plugins = Array.isArray(d && d.plugins) ? d.plugins : [];
  const activeCount = d && typeof d.active_count === "number" ? d.active_count : plugins.filter((p) => p.active).length;
  const untrustedCount = d && typeof d.untrusted_count === "number" ? d.untrusted_count : plugins.filter((p) => p.origin === "project" && !p.trusted).length;

  const head = el("div", "ms-head");
  const kpi = el("div", "ms-kpi");
  kpi.append(
    el("span", "ms-stat", `${activeCount} active of ${plugins.length}`),
  );
  if (untrustedCount > 0) kpi.append(el("span", "ms-stat", `${untrustedCount} awaiting trust`));
  const headBtns = el("div", "ms-head-acts");
  headBtns.append(
    button("+ Create plugin", () => form("Create starter plugin", [
      { key: "id", label: "Plugin ID", placeholder: "my-guardrail", hint: "Lowercase letters, digits, hyphens, or underscores." },
      { key: "description", label: "Description", placeholder: "What hooks, tools, or /commands this plugin provides" },
      { key: "project", label: "Create in this project (.lscode/plugins) instead of personal home", type: "check", value: false },
    ], "Create", (v) => {
      if (!v.id || !v.id.trim()) return false;
      act("plugin_create", { id: v.id.trim(), description: (v.description || "").trim(), project: !!v.project });
    }), "primary"),
    button("Install folder…", () => form("Install plugin from folder", [
      { key: "folder", label: "Folder path containing lscode-plugin.json", placeholder: "C:\\path\\to\\my-plugin" },
      { key: "project", label: "Install into this project (.lscode/plugins)", type: "check", value: false },
    ], "Install", (v) => {
      if (!v.folder || !v.folder.trim()) return false;
      act("plugin_install", { folder: v.folder.trim(), project: !!v.project });
    }))
  );
  head.append(kpi, headBtns);
  box.append(head);

  para(box, "Runtime plugins extend LS Code with lifecycle hooks (before_tool, after_tool, before_prompt, on_file_edit, on_permission, on_turn_end, on_error), custom tools, and /slash commands. Project plugins never execute until explicitly trusted.");

  if (!plugins.length) {
    para(box, `No runtime plugins installed yet. Personal folder: ${d.personal_dir || "~/.lscode/plugins"} · Project folder: ${d.project_dir || ".lscode/plugins"}`);
    return;
  }

  for (const p of plugins) {
    const r = el("div", "row sk-row");
    const info = el("div", "ms-info");
    const top = el("div", "ms-title-row");
    const statusText = p.active ? "active" : p.changed ? "changed since trusted" : !p.trusted ? "untrusted" : "disabled";
    top.append(
      el("span", "n", `${p.name || p.id} v${p.version || "0.1.0"}`),
      el("code", "sk-slash", p.id),
      el("span", `sk-badge orig-${p.origin || "personal"}`, p.origin || "personal"),
      el("span", "sk-badge", statusText),
      el("span", "sk-badge", `${(p.hooks || []).length} hooks · ${(p.tools || []).length} tools · ${(p.commands || []).length} cmds`)
    );
    const desc = p.description || p.dir || "";
    const cmdHint = Array.isArray(p.commands) && p.commands.length ? `  ·  Commands: ${p.commands.map((c) => "/" + c.name).join(", ")}` : "";
    info.append(top, el("div", "d", `${desc}${cmdHint}`));

    const chips = el("div", "chips");
    if (p.origin === "project") {
      chips.append(button(p.trusted ? "Untrust" : p.changed ? "Trust again" : "Trust", () => act("plugin_trust", { id: p.id, trusted: !p.trusted }), p.trusted ? "ghost" : "primary"));
    }
    const sw = toggle(p.enabled, () => act("plugin_toggle", { id: p.id, enabled: !p.enabled }));
    sw.setAttribute("aria-label", `Enable plugin ${p.id}`);
    chips.append(
      sw,
      button("Validate", () => act("plugin_test", { id: p.id }), "ghost"),
      button("Remove", () => act("plugin_remove", { id: p.id }), "ghost")
    );
    r.append(info, chips);
    box.append(r);
  }
}

function drawWorkflowsSection(box, d) {
  const list = Array.isArray(d && d.workflows) ? d.workflows : [];
  const enabledCount = list.filter((w) => w.enabled).length;

  const head = el("div", "ms-head");
  const kpi = el("div", "ms-kpi");
  kpi.append(el("span", "ms-stat", `${enabledCount} of ${list.length} enabled`));
  const headBtns = el("div", "ms-head-acts");
  headBtns.append(
    button("+ New workflow", () => form("Create automated workflow", [
      { key: "slug", label: "Slug", placeholder: "pr-triage", hint: "Endpoint will be POST /v1/webhooks/<slug>" },
      { key: "name", label: "Display name", placeholder: "PR Auto Triage" },
      { key: "source", label: "Signature source", type: "select", value: "custom", options: [["custom", "Custom (X-LSCode-Signature-256)"], ["github", "GitHub (X-Hub-Signature-256)"], ["stripe", "Stripe (Stripe-Signature)"], ["sentry", "Sentry (Sentry-Hook-Signature)"]] },
      { key: "events", label: "Event filters (comma-separated, optional)", placeholder: "pull_request.opened, push" },
      { key: "schedule", label: "Optional cron/schedule", placeholder: "cron \"0 9 * * 1-5\"  or  @daily  (leave blank for webhook-only)" },
      { key: "max_retries", label: "Retries on failure (0-5)", placeholder: "0" },
      { key: "prompt_template", label: "Prompt template", type: "textarea", rows: 4, placeholder: "Inspect {{event}} payload {{payload.id}} and summarize findings." },
    ], "Create", (v) => {
      if (!v.slug || !v.slug.trim() || !v.prompt_template || !v.prompt_template.trim()) return false;
      const events = (v.events || "").split(",").map((s) => s.trim()).filter(Boolean);
      act("workflow_add", {
        slug: v.slug.trim(),
        name: (v.name || "").trim(),
        source: v.source || "custom",
        events,
        schedule: (v.schedule || "").trim(),
        max_retries: Math.max(0, Math.min(5, parseInt(v.max_retries || "0", 10) || 0)),
        prompt_template: v.prompt_template.trim(),
        notify: true,
      });
    }), "primary")
  );
  head.append(kpi, headBtns);
  box.append(head);

  para(box, "HMAC-SHA256 verified webhook and cron-triggered workflows with payload conditions, automatic retries, targeted channel delivery, and Crew board handoff.");

  if (!list.length) {
    para(box, "No workflows configured yet. Click + New workflow to add a webhook or scheduled automation.");
    return;
  }

  for (const w of list) {
    const card = el("div", "sched");
    const wh = el("div", "sched-head");
    wh.append(
      el("b", "", `${w.name || w.slug}`),
      el("span", "muted mono", `${w.endpoint || `/v1/webhooks/${w.slug}`} · ${w.source} · ${w.mode}`),
      el("span", "sched-state" + (w.enabled ? " on" : ""), w.enabled ? `${w.run_count || 0} runs` : "Disabled")
    );
    card.append(wh);
    if (w.schedule_label) {
      const nextStr = Array.isArray(w.next_runs) && w.next_runs.length ? ` · next: ${w.next_runs.join(", ")}` : "";
      card.append(el("div", "d mono", `Schedule: ${w.schedule_label}${nextStr}`));
    }
    card.append(folded(w.prompt_template || "", 2));
    if (w.last_result) {
      card.append(el("div", "d", `Last (${w.last_status || "ok"}): ${w.last_result}`));
    }
    const acts = el("div", "chips");
    const sw = toggle(w.enabled, () => act("workflow_toggle", { target: w.id || w.slug, enabled: !w.enabled }));
    sw.setAttribute("aria-label", `Enable workflow ${w.slug}`);
    acts.append(
      sw,
      button("Dry-run", () => act("workflow_trigger", { target: w.slug, event: "manual", payload: {}, dry_run: true }), "ghost"),
      button("Rotate secret", () => act("workflow_rotate_secret", { target: w.id || w.slug }), "ghost"),
      button("Remove", () => act("workflow_remove", { target: w.id || w.slug }), "ghost")
    );
    card.append(acts);
    box.append(card);
  }
}

function drawSkillsSection(box, raw) {
  const list = Array.isArray(raw) ? raw : (Array.isArray(raw && raw.skills) ? raw.skills : []);
  const proposals = (!Array.isArray(raw) && raw && Array.isArray(raw.proposals)) ? raw.proposals : [];
  const snapshots = (!Array.isArray(raw) && raw && Array.isArray(raw.snapshots)) ? raw.snapshots : [];
  const audit = (!Array.isArray(raw) && raw && raw.audit) ? raw.audit : null;
  const onCount = list.filter((k) => k.on).length;
  const promptToks = list.filter((k) => k.on).reduce((n, k) => n + (k.tokens || 0), 0);
  const totalUses = list.reduce((n, k) => n + (Number(k.uses) || 0), 0);

  const head = el("div", "ms-head");
  const kpi = el("div", "ms-kpi");
  kpi.append(
    el("span", "ms-stat", `${onCount} of ${list.length} active`),
    el("span", "ms-stat mono", `~${promptToks} prompt tok`),
  );
  if (totalUses > 0) kpi.append(el("span", "ms-stat", `${totalUses} total run${totalUses === 1 ? "" : "s"}`));
  if (proposals.length > 0) kpi.append(el("span", "ms-stat", `${proposals.length} proposal${proposals.length === 1 ? "" : "s"}`));
  const headBtns = el("div", "ms-head-acts");
  headBtns.append(
    button("+ New skill", () => openSkillEditor({}), "primary"),
    button("Audit", () => act("skill_audit"), "ghost"),
    button("Prune stats", () => act("skill_prune"), "ghost"),
    button("Reload", () => act("skill_reload")),
    button("Open folder", () => act("skill_open_dir", { scope: "personal" }), "ghost"),
  );
  head.append(kpi, headBtns);
  box.append(head);

  if (proposals.length > 0) {
    box.appendChild(el("div", "sub", `Autonomous skill proposals (${proposals.length})`));
    for (const p of proposals.slice(0, 6)) {
      const r = el("div", "row sk-row");
      const info = el("div", "ms-info");
      const top = el("div", "ms-title-row");
      top.append(el("span", "n", p.title || p.skill_name), el("span", "sk-badge", String(p.kind || "proposal").toUpperCase()));
      info.append(top, el("div", "d", p.reason || ""));
      if (p.draft_body) {
        const details = el("details");
        const sources = p.source_runs || [];
        const diff = p.draft_body.split("\n").map(line => "+ " + line).join("\n");
        details.append(el("summary", "", "Review proposed additions · " + (p.scope || "project")),
          el("pre", "", diff), el("div", "d", sources.join(", ")));
        info.append(el("div", "d", sources.length + " source runs · " + (p.trial || "No comparative trial")), details);
      }
      const chips = el("div", "chips");
      chips.append(
        button("Approve", () => act("skill_proposal_approve", { id: p.id }), "primary"),
        button("Dismiss", () => act("skill_proposal_dismiss", { id: p.id }), "ghost")
      );
      r.append(info, chips);
      box.append(r);
    }
  }
  if (audit && Array.isArray(audit.duplicates) && audit.duplicates.length > 0) {
    box.appendChild(el("div", "sub", `Overlapping custom skills detected (${audit.duplicates.length})`));
    for (const dup of audit.duplicates.slice(0, 3)) {
      line(
        box,
        `${dup.a} ↔ ${dup.b}`,
        `${Math.round((dup.similarity || 0) * 100)}% overlap — ${dup.reason || ""}`,
        button("Consolidate", () => act("skill_consolidate", { keep: dup.a, merge: dup.b }))
      );
    }
  }

  para(box, "Skills load specialized workflows on demand. Only enabled skill titles and short descriptions are sent in each prompt; full instructions load when invoked.");

  const bar = el("div", "ms-bar");
  const search = el("input", "field ms-search");
  search.type = "search";
  search.placeholder = "Filter skills…";
  search.setAttribute("aria-label", "Filter skills");
  search.value = SK_UI.query || "";
  const listHost = el("div", "ms-list");

  const scopes = el("div", "ms-pills");
  const renderList = () => {
    listHost.textContent = "";
    const q = (SK_UI.query || "").trim().toLowerCase();
    const filtered = list.filter((k) => {
      if (SK_UI.scope === "enabled" && !k.on) return false;
      if (SK_UI.scope === "used" && !(Number(k.uses) > 0)) return false;
      if (SK_UI.scope !== "all" && SK_UI.scope !== "enabled" && SK_UI.scope !== "used" && k.origin !== SK_UI.scope) return false;
      if (q && !(k.name.toLowerCase().includes(q) || (k.about || "").toLowerCase().includes(q) || (k.origin || "").toLowerCase().includes(q))) return false;
      return true;
    });
    if (SK_UI.scope === "used") filtered.sort((a, b) => (Number(b.uses) || 0) - (Number(a.uses) || 0));
    if (!filtered.length) {
      listHost.append(el("p", "d ms-empty", list.length ? "No skills match this filter." : "No skills found yet. Create one with + New skill."));
      return;
    }
    for (const k of filtered) {
      const r = el("div", "row sk-row");
      const info = el("div", "ms-info");
      const top = el("div", "ms-title-row");
      top.append(el("span", "n", k.name), el("code", "sk-slash", `/${k.name}`), el("span", `sk-badge orig-${k.origin || "built-in"}`, k.origin || "built-in"));
      if (k.parts && k.parts.length) top.append(el("span", "sk-badge", `${k.parts.length} part${k.parts.length === 1 ? "" : "s"}`));
      if (Number(k.uses) > 0) top.append(el("span", "sk-badge sk-uses", `${k.uses}× used`));
      const outcomes = (Number(k.successes) || 0) + (Number(k.failures) || 0);
      if (outcomes > 0) {
        const pct = Math.round(((Number(k.successes) || 0) * 100) / outcomes);
        top.append(el("span", "sk-badge", `${pct}% ok`));
      }
      if (k.tokens) top.append(el("span", "sk-tok", `~${k.tokens} tok`));
      info.append(top, el("div", "d", k.about || "No description"));

      const sw = toggle(k.on, () => act("skill", { name: k.name }));
      sw.setAttribute("aria-label", k.name);
      const useBtn = button("Use", () => {
        if (!k.on) act("skill", { name: k.name });
        $("close-settings")?.click();
        const inp = $("input");
        if (inp) {
          inp.value = `/${k.name} `;
          if (typeof grow === "function") grow();
          inp.focus();
        }
      }, "ghost");
      useBtn.title = `Use /${k.name} in this conversation`;
      const inspectBtn = button(k.builtin ? "Inspect" : "Edit", () => openSkillDetail(k.name), "ghost");
      const hasSnap = !k.builtin && snapshots.some((sn) => String(sn.skill_name || "").toLowerCase() === String(k.name || "").toLowerCase());

      const chips = el("div", "chips");
      chips.append(sw, useBtn, inspectBtn);
      if (hasSnap) chips.append(button("Rollback", () => act("skill_rollback", { name: k.name }), "ghost"));
      r.append(info, chips);
      listHost.append(r);
    }
  };

  search.addEventListener("input", () => {
    SK_UI.query = search.value;
    renderList();
  });
  for (const [val, label] of [["all", `All (${list.length})`], ["enabled", `Enabled (${onCount})`], ["used", "Most used"], ["project", "Project"], ["personal", "Personal"], ["built-in", "Built-in"]]) {
    const p = el("button", "sk-pill", label);
    p.type = "button";
    p.setAttribute("aria-pressed", String(SK_UI.scope === val));
    p.addEventListener("click", () => {
      SK_UI.scope = val;
      for (const x of scopes.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === p));
      renderList();
    });
    scopes.append(p);
  }
  bar.append(search, scopes);
  box.append(bar, listHost);
  renderList();
}

function parseKvLines(text, sep) {
  const out = {};
  for (const raw of String(text || "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const idx = line.indexOf(sep);
    if (idx <= 0) continue;
    const k = line.slice(0, idx).trim();
    const v = line.slice(idx + 1).trim();
    if (k) out[k] = v;
  }
  return out;
}

function openAddMcpModal() {
  // Preserves exact input order for dev/app-more.mjs: [0]=name, [1]=target!
  form(
    "Add an MCP server",
    [
      { key: "name", label: "Name", placeholder: "files", hint: "Letters, digits, - and _." },
      { key: "target", label: "Program to start, or address", placeholder: "npx -y @modelcontextprotocol/server-filesystem .   or   https://example.com/mcp", hint: "Enter a local command (stdio) or an https:// Streamable HTTP address." },
      { key: "pairs", label: "Environment variables or HTTP headers (optional)", type: "textarea", rows: 3, placeholder: "API_KEY=your_token\nAuthorization: Bearer your_token", hint: "Use KEY=value for local programs, or Header-Name: value for remote HTTP servers (one per line)." },
      { key: "cwd", label: "Working folder for local command (optional)", placeholder: "Leave empty to use the active project folder" },
    ],
    "Add",
    (v) => {
      const target = v.target.trim();
      const isHttp = /^https?:\/\//i.test(target);
      const env = isHttp ? {} : parseKvLines(v.pairs, "=");
      const headers = isHttp ? parseKvLines(v.pairs, ":") : {};
      act("mcp_add", { name: v.name.trim(), target, env, headers, cwd: (v.cwd || "").trim() });
    }
  );
}

function openEditMcpModal(m) {
  const rmEnv = new Set();
  const rmHeaders = new Set();
  dialog(`Edit MCP server · ${m.name}`, (body) => {
    const wrap = el("div", "sk-editor");
    const targetLab = el("label", "field-row");
    const targetIn = el("input", "field long");
    targetIn.value = m.target || "";
    targetIn.placeholder = m.web ? "https://example.com/mcp" : "npx -y @scope/server";
    targetLab.append(el("span", "lab", m.web ? "Server URL" : "Command & arguments"), targetIn);
    wrap.append(targetLab);

    const existingKeys = m.web ? m.header_keys || [] : m.env_keys || [];
    if (existingKeys.length) {
      const kSec = el("div", "field-row");
      kSec.append(el("span", "lab", m.web ? "Saved HTTP headers (click × to remove)" : "Saved env vars (click × to remove)"));
      const kChips = el("div", "mcp-kv-chips");
      for (const k of existingKeys) {
        const chip = el("span", "mcp-kv-chip");
        chip.append(el("code", "", k), el("span", "muted", "••••"));
        const x = el("button", "x-mini", "×");
        x.type = "button";
        x.title = `Remove ${k}`;
        x.addEventListener("click", () => {
          const set = m.web ? rmHeaders : rmEnv;
          if (set.has(k)) { set.delete(k); chip.classList.remove("removed"); }
          else { set.add(k); chip.classList.add("removed"); }
        });
        chip.append(x);
        kChips.append(chip);
      }
      kSec.append(kChips);
      wrap.append(kSec);
    }

    const addLab = el("label", "field-row");
    const addIn = el("textarea", "field long tall");
    addIn.rows = 3;
    addIn.placeholder = m.web ? "Authorization: Bearer new_token\nX-Custom: value" : "API_KEY=new_value\nDEBUG=1";
    addLab.append(
      el("span", "lab", m.web ? "Add or replace HTTP headers (Header: value, one per line)" : "Add or replace environment variables (KEY=value, one per line)"),
      addIn,
      el("span", "muted", "Existing saved keys stay untouched unless replaced or marked for removal above.")
    );
    wrap.append(addLab);

    let cwdIn = null;
    if (!m.web) {
      const cwdLab = el("label", "field-row");
      cwdIn = el("input", "field long");
      cwdIn.value = m.cwd || "";
      cwdIn.placeholder = "Active project folder";
      cwdLab.append(el("span", "lab", "Working folder (optional)"), cwdIn);
      wrap.append(cwdLab);
    }

    wrap._get = () => {
      const target = targetIn.value.trim();
      const isHttp = /^https?:\/\//i.test(target);
      return {
        name: m.name,
        target,
        set_env: isHttp ? {} : parseKvLines(addIn.value, "="),
        remove_env: [...rmEnv],
        set_headers: isHttp ? parseKvLines(addIn.value, ":") : {},
        remove_headers: [...rmHeaders],
        cwd: cwdIn ? cwdIn.value.trim() : "",
      };
    };
    body.append(wrap);
    requestAnimationFrame(() => targetIn.focus());
  }, [
    ["Save changes", "primary", () => {
      const wrap = $("modal-body")?.querySelector(".sk-editor");
      if (!wrap) return false;
      const v = wrap._get();
      if (!v.target) { toast("Command or URL cannot be empty.", 3000, true); return false; }
      act("mcp_edit", v);
      closeDialog();
    }],
  ]);
}

function openMcpImportModal() {
  S.dialog = "mcp_import";
  dialog("Import MCP servers", (body) => {
    body.append(el("p", "d", "Scanning project .mcp.json, VS Code, Claude Code, Claude Desktop, and Cursor…"));
  }, []);
  post({ t: "q", what: "mcp_import_scan" });
}

function renderMcpImportModal(found) {
  const picks = new Map();
  dialog("Import MCP servers", (body) => {
    if (!found.length) {
      body.append(el("p", "d", "No external MCP server configurations were found in .mcp.json, .vscode/mcp.json, Claude Code, Claude Desktop, or Cursor."));
      return;
    }
    body.append(el("p", "d", "Select servers to copy into LS Code (~/.lscode/mcp.json). Credentials stay strictly on this computer."));
    const list = el("div", "mcp-imp-list");
    for (const item of found) {
      const key = `${item.path}|${item.name}`;
      const lab = el("label", "mcp-imp-row");
      const cb = el("input");
      cb.type = "checkbox";
      cb.checked = !item.already_added;
      if (cb.checked) picks.set(key, { path: item.path, name: item.name });
      cb.addEventListener("change", () => {
        if (cb.checked) picks.set(key, { path: item.path, name: item.name });
        else picks.delete(key);
      });
      const info = el("div", "ms-info");
      const top = el("div", "ms-title-row");
      top.append(el("span", "n", item.name), el("span", "sk-badge", item.source), el("span", "sk-badge", item.web ? "HTTP" : "STDIO"));
      if (item.already_added) top.append(el("span", "sk-badge", "already added"));
      info.append(top, el("div", "d", item.target));
      lab.append(cb, info);
      list.append(lab);
    }
    body.append(list);
  }, found.length ? [
    ["Import selected", "primary", () => {
      const selected = [...picks.values()];
      if (!selected.length) { toast("Select at least one server to import.", 3000, true); return false; }
      act("mcp_import", { picks: selected, overwrite: false });
      closeDialog();
    }],
  ] : []);
}

window.onMcpTestResult = function (m) {
  MCP_UI.testing.delete(m.name);
  MCP_UI.tests.set(m.name, m);
  if (window.refreshMcpSection) window.refreshMcpSection();
};

window.refreshMcpSection = function () {
  const box = document.querySelector('.part[data-part="mcp"] .part-body');
  if (box && S.data.mcp) {
    if (document.activeElement && box.contains(document.activeElement) && document.activeElement.classList.contains("mcp-cat-find")) return;
    drawMcpSection(box, S.data.mcp);
  }
};

function cleanMcpError(err) {
  return String(err || "").replace(/\/mcp reload\s+starts it again/gi, "Click Reconnect to restart it").replace(/\/mcp reload\s+tries again/gi, "Click Reconnect to try again").replace(/Check the command with \/mcp/gi, "Click Edit to check the command");
}

function drawMcpSection(box, d) {
  const servers = d.servers || [];
  const catalog = d.catalog || [];
  const liveList = S.mcpLive || [];
  box.textContent = "";

  let connectedCount = 0;
  let activeTools = 0;
  for (const m of servers) {
    const live = liveList.find((x) => x.name === m.name);
    if (!m.off && live && live.state && live.state.Ok) {
      connectedCount++;
      activeTools += live.state.Ok.length;
    }
  }

  const head = el("div", "ms-head");
  const kpi = el("div", "ms-kpi");
  kpi.append(
    el("span", "ms-stat", `${connectedCount} of ${servers.length} connected`),
    el("span", "ms-stat mono", `${activeTools} tool${activeTools === 1 ? "" : "s"} active`),
  );
  const headBtns = el("div", "ms-head-acts");
  headBtns.append(
    button("Add a server…", openAddMcpModal, "primary"),
    button("Import…", openMcpImportModal),
    button("Reconnect all", () => act("mcp_reload"), "ghost"),
  );
  head.append(kpi, headBtns);
  box.append(head);

  para(box, "MCP servers give the AI extra tools. Mute individual tools inside any server to save context tokens.");
  if (d.error) box.append(el("p", "error-text mcp-err-banner", d.error));

  if (!servers.length && !d.error) {
    box.append(el("p", "d ms-empty", "No MCP servers added yet. Add one above, import from Claude/Cursor, or pick from the catalog below."));
  }
  for (const m of servers) {
    const live = liveList.find((x) => x.name === m.name);
    const tested = MCP_UI.tests.get(m.name);
    const wantsSignIn = !m.off && live && !live.state.Ok && /\/mcp login/.test(live.state.Err || "");
    const isConnected = !m.off && live && live.state && Array.isArray(live.state.Ok);
    const toolsDetail = isConnected && Array.isArray(live.tools) && live.tools.length
      ? live.tools
      : tested && tested.ok && Array.isArray(tested.tools)
        ? tested.tools
        : isConnected
          ? live.state.Ok.map((tn) => ({ name: tn, description: "", read_only: false, disabled: (m.disabled_tools || []).includes(tn) }))
          : [];
    const mutedCount = (m.disabled_tools || []).length;

    const card = el("div", "mcp-card");
    const r = el("div", "row mcp-row");
    r.dataset.server = m.name;

    const info = el("div", "ms-info");
    const titleRow = el("div", "ms-title-row");
    // IMPORTANT: m.name MUST be the very first text in .row for dev/app-more.mjs compatibility!
    titleRow.append(el("span", "n", m.name));
    titleRow.append(el("span", "sk-badge", m.web ? "HTTP" : "STDIO"));
    if (m.off) {
      titleRow.append(el("span", "mcp-st off", "Off"));
    } else if (isConnected) {
      const ms = live.latency_ms != null ? ` · ${live.latency_ms}ms` : "";
      titleRow.append(el("span", "mcp-st ok", `Connected · ${live.state.Ok.length} tool${live.state.Ok.length === 1 ? "" : "s"}${ms}`));
    } else if (wantsSignIn) {
      titleRow.append(el("span", "mcp-st warn", "Sign-in needed"));
    } else if (live && live.state && live.state.Err) {
      titleRow.append(el("span", "mcp-st bad", "Disconnected"));
    } else if (tested) {
      titleRow.append(el("span", `mcp-st ${tested.ok ? "ok" : "bad"}`, tested.ok ? `Tested · ${tested.tools.length} tools · ${tested.latency_ms}ms` : "Test failed"));
    }
    if ((m.env_keys || []).length) titleRow.append(el("span", "sk-tok", `${m.env_keys.length} env`));
    if ((m.header_keys || []).length) titleRow.append(el("span", "sk-tok", `${m.header_keys.length} header${m.header_keys.length === 1 ? "" : "s"}`));
    if (mutedCount) titleRow.append(el("span", "sk-tok warn", `${mutedCount} muted`));

    info.append(titleRow, el("div", "d mcp-target", m.target));
    if (!m.off && live && !live.state.Ok) {
      const msgText = wantsSignIn ? "It wants you to sign in before it can be used." : cleanMcpError(live.state.Err);
      info.append(el("div", wantsSignIn ? "d warn" : "d bad", msgText));
    } else if (tested && !tested.ok && !isConnected) {
      info.append(el("div", "d bad", cleanMcpError(tested.error)));
    }

    // IMPORTANT button DOM order: [0]=switch, [1]=Remove, [2+]=Test/Edit/Tools/Sign in/Sign out!
    const chips = el("div", "chips");
    const sw = toggle(!m.off, (on) => {
      post({ t: "mcp_set", name: m.name, off: !on });
      post({ t: "q", what: "mcp" });
    });
    sw.setAttribute("aria-label", m.name);
    const rmBtn = button("Remove", () => act("mcp_remove", { name: m.name }), "quiet");
    const testBtn = button(MCP_UI.testing.has(m.name) ? "Testing…" : "Test", () => {
      MCP_UI.testing.add(m.name);
      drawMcpSection(box, d);
      act("mcp_test", { name: m.name });
    }, "ghost");
    testBtn.disabled = MCP_UI.testing.has(m.name);
    const editBtn = button("Edit", () => openEditMcpModal(m), "ghost");
    chips.append(sw, rmBtn, testBtn, editBtn);

    if (toolsDetail.length) {
      const open = MCP_UI.openTools.has(m.name);
      const tBtn = button(`Tools (${toolsDetail.length})`, () => {
        if (MCP_UI.openTools.has(m.name)) MCP_UI.openTools.delete(m.name);
        else MCP_UI.openTools.add(m.name);
        drawMcpSection(box, d);
      }, open ? "" : "ghost");
      chips.append(tBtn);
    }
    if (wantsSignIn) {
      const sIn = button("Sign in", () => { if (!idle("sign in")) return; $("settings").hidden = true; act("mcp_login", { name: m.name }); }, "primary");
      sIn.dataset.signin = m.name;
      chips.append(sIn);
    }
    if (m.web && m.signed_in) {
      const sOut = button("Sign out", () => { if (!idle("sign out")) return; act("mcp_logout", { name: m.name }); toast(`Signing out of ${m.name}.`); }, "ghost");
      sOut.dataset.signout = m.name;
      chips.append(sOut);
    }

    r.append(info, chips);
    card.append(r);

    if (toolsDetail.length && MCP_UI.openTools.has(m.name)) {
      const drawer = el("div", "mcp-tools-drawer");
      const dh = el("div", "mcp-tools-head");
      dh.append(el("span", "muted", `Discovered tools on ${m.name} — mute unused tools to reduce prompt tokens:`));
      drawer.append(dh);
      const tGrid = el("div", "mcp-tools-grid");
      for (const t of toolsDetail) {
        const isMuted = t.disabled || (m.disabled_tools || []).includes(t.name);
        const item = el("label", `mcp-tool-item${isMuted ? " muted-tool" : ""}`);
        const cb = el("input");
        cb.type = "checkbox";
        cb.checked = !isMuted;
        cb.addEventListener("change", () => {
          act("mcp_tool_toggle", { name: m.name, tool: t.name, disabled: !cb.checked });
        });
        const tMeta = el("div", "mcp-tool-meta");
        const tTop = el("div", "mcp-tool-top");
        tTop.append(el("code", "", t.name));
        if (t.read_only) tTop.append(el("span", "sk-badge", "read-only"));
        tMeta.append(tTop);
        if (t.description) tMeta.append(el("span", "d", t.description));
        item.append(cb, tMeta);
        tGrid.append(item);
      }
      drawer.append(tGrid);
      card.append(drawer);
    }
    box.append(card);
  }

  const more = catalog.filter((c) => !c.added);
  if (more.length) {
    box.append(el("div", "sub", `Well-known MCP servers (${more.length})`));
    para(box, "Curated third-party servers. Local npx/uvx servers run on this computer; remote HTTP servers receive what the AI sends them. Add only ones you trust.");
    const catBar = el("div", "ms-bar");
    const catFind = el("input", "field ms-search mcp-cat-find");
    catFind.type = "search";
    catFind.placeholder = "Search catalog…";
    catFind.setAttribute("aria-label", "Search MCP catalog");
    catFind.value = MCP_UI.catQuery || "";
    const catPills = el("div", "ms-pills");
    const catGrid = el("div", "mcp-cat-grid");
    const cats = ["All", ...new Set(more.map((c) => c.category || "Other"))];

    const renderCat = () => {
      catGrid.textContent = "";
      const q = (MCP_UI.catQuery || "").trim().toLowerCase();
      const shown = more.filter((c) => {
        if (MCP_UI.catGroup !== "All" && (c.category || "Other") !== MCP_UI.catGroup) return false;
        if (q && !(c.name.toLowerCase().includes(q) || (c.about || "").toLowerCase().includes(q) || (c.category || "").toLowerCase().includes(q))) return false;
        return true;
      });
      if (!shown.length) {
        catGrid.append(el("p", "d ms-empty", "No catalog servers match your filter."));
        return;
      }
      for (const c of shown) {
        const card = el("div", "mcp-cat-card");
        const top = el("div", "ms-title-row");
        top.append(el("span", "n", c.name), el("span", "sk-badge", c.web ? (c.key ? "HTTP · Key" : "HTTP · OAuth") : c.key ? "Local · Key" : "Local"));
        const addB = button("Add", () =>
          c.key
            ? form(`Add ${c.name}`, [{ key: "key", label: `Token or key (${c.needs || "from its provider"})`, type: "password" }], "Add", (v) => { act("mcp_install", { name: c.name, key: v.key }); })
            : act("mcp_install", { name: c.name })
        );
        top.append(el("span", "grow"), addB);
        card.append(top, el("div", "d", c.about));
        if (c.needs) card.append(el("div", "mcp-cat-needs", `Requires: ${c.needs}`));
        catGrid.append(card);
      }
    };

    catFind.addEventListener("input", () => {
      MCP_UI.catQuery = catFind.value;
      renderCat();
    });
    for (const grp of cats) {
      const p = el("button", "sk-pill", grp);
      p.type = "button";
      p.setAttribute("aria-pressed", String(MCP_UI.catGroup === grp));
      p.addEventListener("click", () => {
        MCP_UI.catGroup = grp;
        for (const x of catPills.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === p));
        renderCat();
      });
      catPills.append(p);
    }
    catBar.append(catFind, catPills);
    box.append(catBar, catGrid);
    renderCat();
  }
}

// ---------- Local AI Models Studio (LM Studio, Ollama, GGUF / llama.cpp — All Signed-In Accounts) ----------
const LOCAL_UI = {
  tab: "device",
  query: "",
  src: "all",
  recCat: "All",
  recQuery: "",
  hfQuery: "",
  hfBusy: false,
  hfResults: [],
  hfError: "",
  hfPicked: new Map(),
  downloads: new Map(),
  testing: new Set(),
  bench: new Map(),
  targetDir: "lscode",
};

function fmtBytesJs(b) {
  if (!b || b <= 0) return "";
  const gb = b / 1073741824;
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  return `${Math.max(1, Math.round(b / 1048576))} MB`;
}

function fmtSpeedJs(bps) {
  if (!bps || bps <= 0) return "";
  const mb = bps / 1048576;
  return mb >= 1 ? `${mb.toFixed(1)} MB/s` : `${Math.max(1, Math.round(bps / 1024))} KB/s`;
}

function fmtCountJs(n) {
  if (!n) return "0";
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
  return String(n);
}

function makeFitBadge(fit) {
  if (!fit || !fit.label) return null;
  const sp = el("span", `loc-fit fit-${fit.level || "good"}`, fit.label);
  if (fit.note) sp.title = fit.note;
  return sp;
}

function renderDownloadTray(tray) {
  if (!tray) return;
  const active = [...LOCAL_UI.downloads.values()].filter((p) => !p.done);
  tray.hidden = active.length === 0;
  const activeIds = new Set(active.map((p) => String(p.id)));
  for (const existing of [...tray.querySelectorAll(":scope > .loc-dl-item")]) {
    if (!activeIds.has(existing.dataset.dlId)) existing.remove();
  }
  for (const p of active) {
    const id = String(p.id);
    const pct = p.total > 0 ? Math.min(100, Math.round((p.downloaded / p.total) * 100)) : 0;
    const stats = [
      p.total > 0 ? `${pct}%` : "",
      p.total > 0 ? `${fmtBytesJs(p.downloaded)} / ${fmtBytesJs(p.total)}` : p.downloaded > 0 ? fmtBytesJs(p.downloaded) : "",
      fmtSpeedJs(p.speed_bps),
    ].filter(Boolean).join(" · ");
    let row = tray.querySelector(`:scope > .loc-dl-item[data-dl-id="${CSS.escape(id)}"]`);
    if (!row) {
      row = el("div", "loc-dl-item");
      row.dataset.dlId = id;
      const top = el("div", "loc-dl-top");
      const nameEl = el("span", "n");
      const statsEl = el("span", "muted mono");
      top.append(nameEl, statsEl, button("Cancel", () => act("local_cancel_download", { id: p.id }), "quiet"));
      const bar = el("div", "loc-dl-bar");
      const fill = el("div", "loc-dl-fill");
      bar.append(fill);
      const statusEl = el("div", "d");
      row.append(top, bar, statusEl);
      row._parts = { nameEl, statsEl, fill, statusEl };
      tray.append(row);
    }
    const parts = row._parts;
    const nameText = p.name || "Downloading…";
    const statText = stats || p.status || "Starting…";
    const statusText = p.status || "";
    if (parts.nameEl.textContent !== nameText) parts.nameEl.textContent = nameText;
    if (parts.statsEl.textContent !== statText) parts.statsEl.textContent = statText;
    parts.fill.classList.toggle("indet", !(p.total > 0));
    parts.fill.style.width = p.total > 0 ? `${pct}%` : "";
    if (parts.statusEl.textContent !== statusText) parts.statusEl.textContent = statusText;
  }
}

window.onLocalDownloadProgress = function (prog) {
  if (!prog || !prog.id) return;
  if (prog.done) LOCAL_UI.downloads.delete(prog.id);
  else LOCAL_UI.downloads.set(prog.id, prog);
  const tray = document.querySelector('.part[data-part="local"] .loc-dl-tray');
  if (tray) renderDownloadTray(tray);
};

window.onLocalSearchResult = function (m) {
  LOCAL_UI.hfBusy = false;
  LOCAL_UI.hfQuery = m.query || LOCAL_UI.hfQuery;
  LOCAL_UI.hfResults = m.ok && Array.isArray(m.results) ? m.results : [];
  LOCAL_UI.hfError = m.ok ? "" : (m.error || "Could not search Hugging Face.");
  const host = document.querySelector('.part[data-part="local"] .loc-hf-host');
  if (host) renderHfResults(host, S.data.local || {});
};

window.onLocalTestResult = function (res) {
  if (!res || !res.model_id) return;
  LOCAL_UI.testing.delete(res.model_id);
  LOCAL_UI.bench.set(res.model_id, res);
  const box = document.querySelector('.part[data-part="local"] .part-body');
  if (box && S.data.local) drawLocalSection(box, S.data.local);
};

// ---------- Connected AI Subscriptions (Claude Code, Antigravity, Kimi Code, Codex, Gemini, Z.AI, Copilot, OpenCode) ----------
const SUB_UI = {
  testing: new Set(),
  results: new Map(),
  scanTimer: null,
  filter: "all",
};

window.onSubTestResult = function (res) {
  if (!res || !res.id) return;
  SUB_UI.testing.delete(res.id);
  SUB_UI.results.set(res.id, res);
  const box = document.querySelector('.part[data-part="subscriptions"] .part-body');
  if (box && S.data.subscriptions) drawSubscriptionsSection(box, S.data.subscriptions);
};

function drawSubscriptionsSection(box, d) {
  box.textContent = "";
  const rawItems = Array.isArray(d.items) ? d.items : [];
  const rank = (s) => (s.status === "connected" ? 0 : s.status === "needs_login" || s.status === "desktop_only" ? 1 : s.status === "disabled" ? 2 : 3);
  const items = [...rawItems].sort((a, b) => rank(a) - rank(b));
  const connected = typeof d.connected === "number" ? d.connected : items.filter((s) => s.enabled && s.installed).length;
  const autoOn = d.auto_connect !== false;

  // Hero summary bar
  const hero = el("div", "sub-hero");
  const heroTop = el("div", "sub-hero-top");
  const heroText = el("div", "sub-hero-text");
  heroText.append(
    el("div", "loc-hw-kicker", "CONNECTED SUBSCRIPTIONS"),
    el("div", "sub-hero-title", connected > 0 ? `${connected} subscription${connected === 1 ? "" : "s"} connected` : "Use your existing AI subscriptions in LS Code"),
    el("div", "d", "Auto-detects Claude Code, Google Antigravity, Kimi Code (with video), ChatGPT Codex, Gemini CLI, Z.AI GLM Coding Plan, GitHub Copilot, and OpenCode. Discovers models, efforts, and capabilities dynamically with $0 LessStrict billing."),
  );

  const heroActs = el("div", "sub-hero-acts");
  const autoWrap = el("div", "sub-auto-ctl");
  autoWrap.append(el("span", "loc-mem-lbl", "Auto-connect"));
  const autoSw = toggle(autoOn, (v) => act("sub_auto_connect", { on: v }));
  autoSw.setAttribute("aria-label", "Auto-connect installed and signed-in subscriptions");
  autoWrap.append(autoSw);
  const scanBtn = button(SUB_UI.scanTimer ? "Scanning…" : "Scan now", () => {
    // Cached settings and startup probes can arrive before the requested rescan finishes.
    SUB_UI.scanTimer = setTimeout(() => {
      SUB_UI.scanTimer = null;
      const cur = document.querySelector('.part[data-part="subscriptions"] .part-body');
      if (cur && S.data.subscriptions) drawSubscriptionsSection(cur, S.data.subscriptions);
    }, 45000);
    drawSubscriptionsSection(box, d);
    act("sub_scan");
  }, "primary");
  scanBtn.disabled = !!SUB_UI.scanTimer;
  heroActs.append(autoWrap, scanBtn);
  heroTop.append(heroText, heroActs);
  hero.append(heroTop);
  box.append(hero);

  // Compact filter strip so users can focus on Connected or browse all 8 providers
  const fbar = el("div", "sub-filter-bar");
  const filters = [
    ["all", `All (${items.length})`],
    ["connected", `Connected (${connected})`],
    ["available", `Not connected (${items.length - connected})`],
  ];
  for (const [fk, flabel] of filters) {
    const fb = el("button", `sub-filter-btn${SUB_UI.filter === fk ? " on" : ""}`, flabel);
    fb.type = "button";
    fb.addEventListener("click", () => { SUB_UI.filter = fk; drawSubscriptionsSection(box, d); });
    fbar.append(fb);
  }
  box.append(fbar);

  const visible = items.filter((s) => {
    if (SUB_UI.filter === "connected") return s.enabled && s.installed;
    if (SUB_UI.filter === "available") return !(s.enabled && s.installed);
    return true;
  });

  // Cards for each subscription
  const grid = el("div", "sub-grid");
  const MARKS = { claude: "CC", agy: "AG", kimi: "KM", codex: "CX", gemini: "GM", zai: "Z.", copilot: "CP", opencode: "OC" };
  const SUB_DESC = {
    claude: "Anthropic Claude Pro, Max, or Team subscription via the official claude CLI.",
    agy: "Google Antigravity account via the official agy CLI (live model list, efforts, video & quota).",
    kimi: "Moonshot Kimi Code subscription via the official kimi CLI (live video, vision & thinking discovery).",
    codex: "OpenAI ChatGPT Plus, Pro, or Team subscription via the official codex CLI with reasoning efforts.",
    gemini: "Google AI / Gemini Code Assist subscription via the official @google/gemini-cli (video & audio).",
    zai: "Z.AI / Zhipu GLM Coding Plan (Global or China endpoint, dynamic model list, OS keychain storage).",
    copilot: "GitHub Copilot Pro, Business, or Enterprise subscription via the official copilot CLI.",
    opencode: "Multi-provider OpenCode CLI with dynamic model discovery and reasoning variants.",
  };

  if (!visible.length) {
    grid.append(el("p", "d ms-empty", SUB_UI.filter === "connected" ? "No subscriptions are connected yet. Switch to All to connect one." : "Every supported subscription is already connected!"));
  }

  for (const s of visible) {
    const card = el("div", `sub-card is-${s.status || "not_installed"}`);
    const isApiPlan = s.transport === "api_plan" || s.id === "zai";

    // Header: vendor mark, name, version, capability badges, status pill, enable switch
    const head = el("div", "sub-card-head");
    const left = el("div", "sub-card-id");
    left.append(el("div", `sub-mark sub-mark-${s.id}`, MARKS[s.id] || "AI"));
    const titleWrap = el("div", "sub-title-wrap");
    const titleRow = el("div", "sub-title-row");
    titleRow.append(el("span", "sub-name", s.name || s.id));
    if (s.vendor) titleRow.append(el("span", "sk-badge", s.vendor));
    if (s.version) titleRow.append(el("span", "sk-badge", `v${s.version}`));

    let pillCls = "sub-pill off";
    let pillText = isApiPlan ? "Not connected" : "Not installed";
    if (s.status === "connected") {
      pillCls = "sub-pill ok";
      pillText = s.plan_label ? `Connected · ${s.plan_label}` : "Connected";
    } else if (s.status === "needs_login") {
      pillCls = "sub-pill warn";
      pillText = isApiPlan ? "Check connection" : "Sign in needed";
    } else if (s.status === "desktop_only") {
      pillCls = "sub-pill warn";
      pillText = "Desktop app detected";
    } else if (s.status === "disabled") {
      pillCls = "sub-pill muted";
      pillText = s.signed_in ? "Signed in · Off" : "Turned off";
    }
    titleRow.append(el("span", pillCls, pillText));
    if (s.supports_video) titleRow.append(el("span", "sub-cap-pill video", "Video"));
    if (s.supports_audio) titleRow.append(el("span", "sub-cap-pill audio", "Audio"));
    if (s.supports_efforts) titleRow.append(el("span", "sub-cap-pill effort", "Efforts"));

    titleWrap.append(titleRow, el("div", "d", SUB_DESC[s.id] || s.note || ""));
    left.append(titleWrap);
    head.append(left);

    if (s.installed) {
      const sw = toggle(!!s.enabled, (v) => act("sub_toggle", { id: s.id, on: v }));
      sw.setAttribute("aria-label", `Enable ${s.name}`);
      head.append(sw);
    }
    card.append(head);

    // Status metadata line + detected path/desktop path + live test result
    const meta = el("div", "sub-meta");
    if (s.note) meta.append(el("div", "sub-note", s.note));
    if (s.binary_path) meta.append(el("div", "sub-path", s.binary_path));
    else if (s.desktop_detected && s.desktop_path) meta.append(el("div", "sub-path", `App: ${s.desktop_path}`));
    const tr = SUB_UI.results.get(s.id);
    if (tr) {
      meta.append(el("div", tr.ok ? "loc-bench ok" : "loc-bench bad", tr.ok ? `✓ Verified · ${tr.model} · ${tr.ttft_ms} ms` : `✕ ${tr.error || "Test failed"}`));
    }
    if (meta.childNodes.length) card.append(meta);

    // Clickable discovered + custom model pills
    const models = Array.isArray(s.models) ? s.models : [];
    if (models.length) {
      const mRow = el("div", "sub-models");
      mRow.append(el("span", "sub-models-lbl", s.enabled ? `Models (${models.length}) — click to switch:` : "Models:"));
      for (const m of models) {
        const isCurrent = S.state && S.state.model === m.id;
        const capsHint = [
          m.context_length ? `${tokens(m.context_length)} context` : "",
          m.video ? "video" : "",
          m.audio ? "audio" : "",
          Array.isArray(m.efforts) && m.efforts.length ? `efforts: ${m.efforts.join("/")}` : "",
        ].filter(Boolean).join(" · ");
        const suffix = m.video ? " · video" : "";

        if (s.installed && s.enabled) {
          const wrap = el("span", "sub-chip-wrap");
          const chip = el("button", `sub-chip active${isCurrent ? " current" : ""}`, `${isCurrent ? "● " : ""}${m.name}${suffix}`);
          chip.type = "button";
          chip.title = `Switch chat to ${m.name}${capsHint ? ` (${capsHint})` : ""}`;
          chip.addEventListener("click", () => {
            act("sub_use", { id: s.id, model: m.id });
            $("settings").hidden = true;
          });
          wrap.append(chip);
          if (m.custom) {
            const rm = el("button", "sub-chip-rm", "×");
            rm.type = "button";
            rm.title = `Remove custom model ${m.name}`;
            rm.addEventListener("click", (e) => {
              e.stopPropagation();
              act("sub_model_remove", { id: s.id, model: m.cli_model || m.id });
            });
            wrap.append(rm);
          }
          mRow.append(wrap);
        } else {
          const chip = el("span", "sub-chip", `${m.name}${suffix}`);
          if (capsHint) chip.title = capsHint;
          mRow.append(chip);
        }
      }
      card.append(mRow);
    }

    // Install helper when CLI is not detected (skip for API plan like Z.AI)
    if (!s.installed && !isApiPlan && s.install_cmd) {
      const inst = el("div", "sub-install");
      inst.append(el("code", "sub-install-cmd", s.install_cmd));
      inst.append(button("Copy", () => {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(s.install_cmd).then(() => toast("Copied. Run in your terminal (or open the link), then click Scan now.")).catch(() => toast(s.install_cmd));
        } else {
          toast(s.install_cmd);
        }
      }));
      card.append(inst);
    }

    // Action buttons
    const acts = el("div", "sub-actions");
    const openAddModelForm = () => {
      form(`Pin a model on ${s.name}`, [
        { key: "model", label: "Model ID / alias", placeholder: s.id === "zai" ? "glm-5.4" : s.id === "codex" ? "gpt-5.3-codex" : s.id === "gemini" ? "gemini-3-pro" : "latest-model-id", hint: "Passed directly to the CLI or Coding Plan endpoint — works even for brand-new releases." },
      ], "Add model", (v) => {
        if (!v.model.trim()) return false;
        act("sub_model_add", { id: s.id, model: v.model.trim() });
      });
    };
    const openZaiForm = () => {
      form("Connect Z.AI GLM Coding Plan", [
        { key: "region", label: "Platform region", type: "select", value: d.zai_region || "global", options: [["global", "Global — api.z.ai/api/coding/paas/v4"], ["china", "China Mainland — open.bigmodel.cn/api/coding/paas/v4"]] },
        { key: "key", label: "GLM Coding Plan API key", type: "password", placeholder: "Paste your Z.AI Coding Plan key", hint: "Stored securely in your system keychain — never written to disk in plaintext or uploaded to LessStrict." },
      ], "Connect", (v) => {
        if (!v.key.trim()) { toast("Paste your Z.AI GLM Coding Plan API key."); return false; }
        act("sub_zai_connect", { region: v.region, key: v.key.trim() });
      }, "LS Code fetches your latest GLM Coding Plan models dynamically from Z.AI's official Coding Plan endpoint.");
    };
    const openPathForm = () => {
      form(`Custom path for ${s.name}`, [
        { key: "path", label: `Path to ${s.cli_name} executable`, value: s.custom_path || s.binary_path || "", placeholder: "C:\\Users\\you\\.local\\bin\\claude.exe", hint: "Leave empty to restore automatic PATH detection." },
      ], "Save path", (v) => {
        act("sub_set_path", { id: s.id, path: v.path.trim() });
      });
    };

    if (isApiPlan) {
      if (s.installed) {
        if (s.enabled) {
          acts.append(button("Use in chat", () => {
            act("sub_use", { id: s.id, model: s.default_model_id });
            $("settings").hidden = true;
          }, "primary"));
        } else if (s.status !== "needs_login") {
          acts.append(button("Connect", () => act("sub_toggle", { id: s.id, on: true }), "primary"));
        }
        const isTesting = SUB_UI.testing.has(s.id);
        const testBtn = button(isTesting ? "Testing…" : "Test connection", () => {
          SUB_UI.testing.add(s.id);
          drawSubscriptionsSection(box, d);
          act("sub_test", { id: s.id });
        });
        testBtn.disabled = isTesting;
        acts.append(testBtn, button("+ Add model", openAddModelForm), button("Update key", openZaiForm));
        const zaiTeamBtn = makeTeamShareButton("zai", "zai", "Z.AI GLM Coding Plan");
        if (zaiTeamBtn) acts.append(zaiTeamBtn);
        acts.append(button("Disconnect", () => act("sub_zai_disconnect")));
      } else {
        acts.append(button("Connect Z.AI Plan", openZaiForm, "primary"));
        if (s.docs_url) acts.append(button("Get Coding Plan ↗", () => post({ t: "open", url: s.docs_url })));
      }
    } else if (s.installed) {
      if (s.enabled) {
        acts.append(button("Use in chat", () => {
          act("sub_use", { id: s.id, model: s.default_model_id });
          $("settings").hidden = true;
        }, "primary"));
      } else if (!s.signed_in) {
        acts.append(button("Sign in", () => act("sub_login", { id: s.id }), "primary"));
        acts.append(button("Connect anyway", () => act("sub_toggle", { id: s.id, on: true })));
      } else {
        acts.append(button("Connect", () => act("sub_toggle", { id: s.id, on: true }), "primary"));
      }

      const isTesting = SUB_UI.testing.has(s.id);
      const testBtn = button(isTesting ? "Testing…" : "Test connection", () => {
        SUB_UI.testing.add(s.id);
        drawSubscriptionsSection(box, d);
        act("sub_test", { id: s.id });
      });
      testBtn.disabled = isTesting;
      acts.append(testBtn);
      acts.append(button("+ Add model", openAddModelForm));
      if (s.signed_in || s.enabled) {
        acts.append(button("Sign in / switch account", () => act("sub_login", { id: s.id })));
      }
      acts.append(button("Set path…", openPathForm));
    } else {
      acts.append(button("Locate executable…", () => act("sub_pick_path", { id: s.id }), "primary"));
      acts.append(button("Enter path…", openPathForm));
      if (s.docs_url) acts.append(button("Install guide ↗", () => post({ t: "open", url: s.docs_url })));
    }
    card.append(acts);
    grid.append(card);
  }
  box.append(grid);

  // Privacy & compliance note
  const trust = el("div", "sub-trust");
  trust.append(
    el("strong", "", "Official CLI & keychain architecture"),
    el("span", "", " — LS Code delegates turns directly to each official installed CLI and queries live model lists, capabilities, and flags dynamically. CLI OAuth tokens stay strictly on your own computer and are never uploaded or team-shared. To share Claude, Gemini, OpenAI, or Z.AI models with a LessStrict Team, connect an official API key (in Your own models or Z.AI above) and opt in to Share with Team after explicit confirmation."),
  );
  box.append(trust);
}

// ---------- LessStrict Teams: workspaces, budgets & consented team API key sharing ----------
function manageableTeams() {
  const list = (S.boot && S.boot.teams) || [];
  return list.filter((t) => (t.role === "OWNER" || t.role === "ADMIN") && t.owner_plan_active);
}

function activeSharedProvider(slug) {
  const cur = S.boot && S.boot.team;
  if (!cur || !Array.isArray(cur.shared_providers)) return null;
  return cur.shared_providers.find((p) => p.slug === slug) || null;
}

function openTeamShareConsentDialog({ source, providerId, providerName }) {
  const teams = manageableTeams();
  if (!teams.length) {
    return dialog("Share with a LessStrict Team", (body) => {
      body.appendChild(el("p", "d", "Team API key sharing is available to Team Owners and Admins on a paid LessStrict plan. Create a team on your LessStrict dashboard first, then return here to share official API keys."));
    }, [["Open Teams Dashboard ↗", "primary", () => { closeDialog(); act("team_open_dashboard"); }]]);
  }
  const activeId = S.boot && S.boot.team && teams.some((t) => t.id === S.boot.team.id) ? S.boot.team.id : teams[0].id;
  let selectedTeamId = activeId;
  let accepted = false;
  let confirmBtn = null;

  dialog(`Share ${providerName} with your team`, (body) => {
    const warn = el("div", "team-consent-box");
    warn.append(
      el("div", "team-consent-title", "Important: Your API key will be sent to LessStrict's servers"),
      el("p", "team-consent-body", `Enabling Team Share transmits your ${providerName} API key over HTTPS to LessStrict and stores it encrypted (AES-256-GCM) on LessStrict's servers. Team members will see approved models and run requests under your team's budgets and usage logs without ever seeing the raw key. You can revoke and permanently delete this key from LessStrict anytime.`),
    );
    body.appendChild(warn);

    if (teams.length > 1) {
      const wrap = el("label", "field-row");
      wrap.appendChild(el("span", "lab", "Share with team"));
      const sel = el("select", "field long");
      for (const t of teams) {
        const o = el("option", "", `${t.name} (${t.role})`);
        o.value = t.id;
        if (t.id === selectedTeamId) o.selected = true;
        sel.appendChild(o);
      }
      sel.addEventListener("change", () => { selectedTeamId = sel.value; });
      wrap.appendChild(sel);
      body.appendChild(wrap);
    } else {
      body.appendChild(el("p", "d", `Target team: ${teams[0].name} (${teams[0].member_count} member${teams[0].member_count === 1 ? "" : "s"}).`));
    }

    const chkRow = el("label", "team-consent-check");
    const chk = el("input");
    chk.type = "checkbox";
    chk.addEventListener("change", () => {
      accepted = chk.checked;
      if (confirmBtn) confirmBtn.disabled = !accepted;
    });
    chkRow.append(chk, el("span", "", `I understand my ${providerName} API key will be sent to and stored encrypted on LessStrict's servers for my team.`));
    body.appendChild(chkRow);
  }, [[
    "Encrypt & share with team",
    "primary",
    () => {
      if (!accepted) {
        toast("Please check the confirmation box first.", 4000, true);
        return;
      }
      closeDialog();
      act("team_provider_share", {
        source,
        provider_id: providerId,
        team_id: selectedTeamId,
        consent_accepted: true,
      });
    },
  ]]);

  confirmBtn = $("modal-actions").querySelector(".btn.primary");
  if (confirmBtn) confirmBtn.disabled = true;
}

function makeTeamShareButton(source, providerId, providerName) {
  if (!S.boot || !S.boot.signedIn) return null;
  const teams = manageableTeams();
  if (!teams.length) return null;
  const shared = activeSharedProvider(providerId);
  if (shared && S.boot.team && S.boot.team.can_manage) {
    const b = button("Shared · Stop", () => {
      dialog(`Stop sharing ${providerName}?`, (body) => {
        body.appendChild(el("p", "d", `This immediately deletes the encrypted ${providerName} API key from LessStrict's servers and removes its shared models from ${S.boot.team.name}. Your local key in this computer's keychain stays untouched.`));
      }, [[
        "Stop sharing & delete key",
        "bad",
        () => {
          closeDialog();
          act("team_provider_unshare", { team_id: S.boot.team.id, slug: shared.slug, label: providerName });
        },
      ]]);
    }, "team-shared");
    b.title = `Shared encrypted with ${S.boot.team.name} — click to revoke and delete from LessStrict`;
    return b;
  }
  const b = button("Share with Team", () => openTeamShareConsentDialog({ source, providerId, providerName }));
  b.title = "Send this official API key encrypted to LessStrict so your team can use approved models under team budgets";
  return b;
}

function drawTeamSection(box, d) {
  const signedIn = !!(d.signed_in || (S.boot && S.boot.signedIn));
  const cur = d.team || null;
  const teams = Array.isArray(d.teams) ? d.teams : [];

  // Hero card
  const hero = el("div", "team-hero");
  const head = el("div", "team-hero-head");
  const info = el("div");
  info.append(
    el("div", "loc-hw-kicker", "LESSSTRICT TEAMS"),
    el("div", "sub-hero-title", cur ? `Active team: ${cur.name}` : signedIn ? "Personal workspace" : "Sign in to use LessStrict Teams"),
    el("p", "d", cur
      ? `Role: ${cur.role} · Owner: ${cur.owner_email}${!cur.owner_plan_active ? " · Paused (owner plan inactive)" : cur.is_paused ? " · Your access is paused" : ""}`
      : signedIn
        ? (teams.length ? "Switch into any team below to use shared models and budgets, or manage teams on lessstrict.com." : d.can_create_team ? "Your paid plan includes LessStrict Teams. Create a team on lessstrict.com to invite teammates, set limits, and share models." : "Upgrade to any paid LessStrict plan to create a Team, or accept an invite link from a teammate.")
        : "Teams let paid-plan owners share their LessStrict plan, model allowlists, per-member spend/token caps, and optional encrypted API keys across teammates."),
  );
  const acts = el("div", "chips");
  if (!signedIn) {
    acts.append(button("Sign in to LessStrict", () => { $("settings").hidden = true; if (window.openSignIn) window.openSignIn(true); }, "primary"));
  } else {
    acts.append(
      button("Open Teams Dashboard ↗", () => act("team_open_dashboard"), "primary"),
      button("Refresh", () => post({ t: "q", what: "team" })),
    );
  }
  head.append(info, acts);
  hero.appendChild(head);
  box.appendChild(hero);

  if (!signedIn) return;

  // Budget meters for active team
  if (cur) {
    const meters = el("div", "team-meters");
    const addMeter = (label, used, limit, fmt) => {
      const card = el("div", "team-meter");
      const top = el("div", "team-meter-top");
      top.append(el("span", "team-meter-lbl", label), el("span", "team-meter-val", limit != null ? `${fmt(used)} / ${fmt(limit)}` : `${fmt(used)} · no cap`));
      card.appendChild(top);
      if (limit != null && limit > 0) {
        const pct = Math.min(100, Math.round((used / limit) * 100));
        const bar = el("div", "team-meter-bar");
        const fill = el("div", `team-meter-fill${pct >= 90 ? " warn" : ""}`);
        fill.style.width = `${pct}%`;
        bar.appendChild(fill);
        card.appendChild(bar);
      }
      meters.appendChild(card);
    };
    const usd = (v) => `$${Number(v || 0).toFixed(2)}`;
    const toks = (v) => (v >= 1e6 ? `${(v / 1e6).toFixed(2)}M` : v >= 1e3 ? `${Math.round(v / 1e3)}k` : String(v || 0));
    addMeter("Today's spend", cur.today_cost_usd, cur.daily_limit_usd, usd);
    addMeter("Monthly spend", cur.month_cost_usd, cur.monthly_limit_usd, usd);
    addMeter("Monthly tokens", cur.month_tokens, cur.monthly_token_limit, toks);
    box.appendChild(meters);
  }

  // Workspace switcher
  box.appendChild(el("div", "sub", "Switch workspace"));
  const wsList = el("div", "team-ws-list");
  const addWs = (title, desc, active, teamId) => {
    const r = el("div", `team-ws-row${active ? " active" : ""}`);
    const left = el("div");
    const nameRow = el("div", "team-ws-title");
    nameRow.append(el("b", "", title));
    if (active) nameRow.append(el("span", "tag team", "Active"));
    left.append(nameRow, el("div", "d", desc));
    const right = el("div", "chips");
    if (!active) {
      right.append(button("Switch", () => act("team_switch", { team_id: teamId }), "primary"));
    }
    r.append(left, right);
    wsList.appendChild(r);
  };
  addWs("Personal", `${(S.boot && S.boot.email) || "Your account"}${S.boot && S.boot.plan ? ` · ${S.boot.plan} plan` : ""}`, !cur, null);
  for (const t of teams) {
    const statusNote = !t.owner_plan_active ? " · owner plan inactive" : t.is_paused ? " · paused" : "";
    addWs(
      t.name,
      `${t.role} · ${t.member_count} member${t.member_count === 1 ? "" : "s"} · ${t.provider_count} shared key${t.provider_count === 1 ? "" : "s"}${statusNote}`,
      !!(cur && cur.id === t.id),
      t.id,
    );
  }
  box.appendChild(wsList);

  // Team-shared official API keys
  if (cur) {
    box.appendChild(el("div", "sub", `Shared API keys in ${cur.name}`));
    const shared = Array.isArray(cur.shared_providers) ? cur.shared_providers : [];
    if (shared.length) {
      for (const p of shared) {
        const controls = [];
        if (cur.can_manage) {
          controls.push(button("Revoke & delete", () => {
            dialog(`Revoke ${p.name}?`, (b) => {
              b.appendChild(el("p", "d", `This deletes the encrypted ${p.name} key from LessStrict and immediately revokes team access to its models.`));
            }, [["Revoke & delete", "bad", () => { closeDialog(); act("team_provider_unshare", { team_id: cur.id, slug: p.slug, label: p.name }); }]]);
          }, "bad"));
        }
        line(box, p.name, `${p.is_enabled ? "Active · encrypted on LessStrict" : "Paused"} · slug: ${p.slug}`, ...controls);
      }
    } else {
      para(box, cur.can_manage
        ? "No shared API keys yet. Open Your own models or Subscriptions (Z.AI) to share an official API key with explicit confirmation, or add one on the Teams Dashboard."
        : "This team has no shared external API keys right now. You can use all LessStrict models enabled by your team admin.");
    }
    if (cur.can_manage) {
      const quick = el("div", "chips team-quick-links");
      quick.append(
        button("Share from Your own models →", () => { if (typeof showSettingsPage === "function") showSettingsPage("providers"); }),
        button("Share Z.AI Coding Plan →", () => { if (typeof showSettingsPage === "function") showSettingsPage("subscriptions"); }),
        button("Invite members & analytics ↗", () => act("team_open_dashboard")),
      );
      box.appendChild(quick);
    }
  }
}

function renderHfResults(host, d) {
  host.textContent = "";
  if (LOCAL_UI.hfBusy) {
    host.append(el("p", "d ms-empty", `Searching Hugging Face GGUF models for "${LOCAL_UI.hfQuery}"…`));
    return;
  }
  if (LOCAL_UI.hfError) {
    host.append(el("p", "error-text", LOCAL_UI.hfError));
    return;
  }
  if (!LOCAL_UI.hfResults.length) {
    host.append(el("p", "d ms-empty", LOCAL_UI.hfQuery ? `No GGUF models found matching "${LOCAL_UI.hfQuery}".` : "Type a model name above (like qwen3, devstral, deepseek, or gemma) to search Hugging Face GGUF releases with device-fit badges."));
    return;
  }
  const hasLms = (d.runtimes || []).some((r) => r.id === "lmstudio" && r.installed);
  for (const r of LOCAL_UI.hfResults) {
    const files = r.files || [];
    if (!files.length) continue;
    const pickedFile = LOCAL_UI.hfPicked.get(r.repo) || files[0].file;
    const selObj = files.find((f) => f.file === pickedFile) || files[0];

    const card = el("div", "loc-card");
    const top = el("div", "loc-card-top");
    const info = el("div", "ms-info");
    const tRow = el("div", "ms-title-row");
    tRow.append(el("span", "n", r.name));
    if (r.author) tRow.append(el("span", "sk-badge", r.author));
    if (r.params) tRow.append(el("span", "sk-badge", r.params));
    if (r.vision) tRow.append(el("span", "sk-badge orig-personal", "Vision"));
    if (r.reasoning) tRow.append(el("span", "sk-badge orig-project", "Reasoning"));
    const fb = makeFitBadge(selObj.fit);
    if (fb) tRow.append(fb);
    info.append(tRow, el("div", "d", `${r.repo} · ${fmtCountJs(r.downloads)} downloads · ${fmtCountJs(r.likes)} likes`));

    const jobId = `hf:${r.repo}/${selObj.file}`;
    const isDl = LOCAL_UI.downloads.has(jobId);
    const dlBtn = button(isDl ? "Downloading…" : `Download (${selObj.size_label})`, () => {
      act("local_download", {
        id: jobId,
        name: `${r.name} (${selObj.quant})`,
        method: "hf",
        hf_repo: r.repo,
        hf_file: selObj.file,
        target_dir: hasLms && LOCAL_UI.targetDir === "lmstudio" ? "lmstudio" : "lscode",
      });
    }, "primary");
    dlBtn.disabled = isDl;
    top.append(info, dlBtn);
    card.append(top);

    const qRow = el("div", "loc-quant-row");
    qRow.append(el("span", "muted", "Quant:"));
    for (const f of files) {
      const qb = el("button", "sk-pill", `${f.quant} · ${f.size_label}`);
      qb.type = "button";
      qb.setAttribute("aria-pressed", String(f.file === selObj.file));
      if (f.fit && f.fit.note) qb.title = f.fit.note;
      qb.addEventListener("click", () => {
        LOCAL_UI.hfPicked.set(r.repo, f.file);
        renderHfResults(host, d);
      });
      qRow.append(qb);
    }
    card.append(qRow);
    host.append(card);
  }
}

function drawHardwareCard(box, hw, runtimes, allowed) {
  const card = el("div", "loc-hw-card");
  const top = el("div", "loc-hw-top");
  const titleWrap = el("div", "loc-hw-title");
  titleWrap.append(
    el("span", "loc-hw-kicker", "YOUR DEVICE"),
    el("div", "loc-hw-summary", (hw && hw.summary) || "Detecting hardware…"),
  );
  top.append(titleWrap);

  const specs = el("div", "loc-hw-specs");
  if (hw && hw.gpu_name) {
    const vramTxt = hw.gpu_vram_bytes > 0 ? `${fmtBytesJs(hw.gpu_vram_bytes)} ${hw.unified_memory ? "unified" : "VRAM"}` : "GPU detected";
    specs.append(el("span", "ms-stat mono", vramTxt));
  }
  if (hw && hw.ram_total_bytes > 0) specs.append(el("span", "ms-stat mono", `${Math.round(hw.ram_total_bytes / 1073741824)} GB RAM`));
  if (hw && hw.cpu_cores > 0) specs.append(el("span", "ms-stat mono", `${hw.cpu_cores} threads`));
  top.append(specs);
  card.append(top);

  if (allowed && Array.isArray(runtimes) && runtimes.length) {
    const rtRow = el("div", "loc-rt-row");
    for (const rt of runtimes) {
      const chip = el("div", "loc-rt-chip");
      const stCls = rt.running ? "ok" : rt.installed ? "warn" : "off";
      const stTxt = rt.running ? "Running" : rt.installed ? "Ready" : "Not installed";
      chip.append(el("span", "n", rt.name), el("span", `mcp-st ${stCls}`, stTxt));
      if (rt.models_count > 0) chip.append(el("span", "sk-tok", `${rt.models_count} model${rt.models_count === 1 ? "" : "s"}`));
      if (rt.installed && !rt.running && (rt.id === "ollama" || rt.id === "lmstudio")) {
        chip.append(button("Start", () => act("local_start_server", { runtime: rt.id }), "ghost"));
      } else if (rt.running && (rt.id === "ollama" || rt.id === "lmstudio" || rt.id === "llama")) {
        const unl = button("Unload", () => act("local_unload", { runtime: rt.id }), "quiet");
        unl.title = `Unload active ${rt.name} model(s) to free VRAM`;
        chip.append(unl);
      } else if (rt.id === "llama" && !rt.installed) {
        const inst = button(LOCAL_UI.downloads.has("__runtime_llama") ? "Installing…" : "Install runner", () => act("local_install_runtime"), "primary");
        inst.disabled = LOCAL_UI.downloads.has("__runtime_llama");
        chip.append(inst);
      }
      if (rt.note) chip.title = rt.note;
      rtRow.append(chip);
    }
    card.append(rtRow);
  }
  box.append(card);
}

function drawLocalSection(box, d) {
  // Preserve search focus & caret across background scan/test updates.
  const activeSearch = box.contains(document.activeElement) && document.activeElement?.dataset?.locSearch
    ? { key: document.activeElement.dataset.locSearch, start: document.activeElement.selectionStart, end: document.activeElement.selectionEnd }
    : null;
  box.textContent = "";
  const hw = d.hardware || {};
  const runtimes = d.runtimes || [];
  const models = d.models || [];
  const recommended = d.recommended || [];
  if (Array.isArray(d.downloads)) {
    for (const p of d.downloads) if (p && p.id && !p.done) LOCAL_UI.downloads.set(p.id, p);
  }

  drawHardwareCard(box, hw, runtimes, !!d.allowed);

  // Shown only if an admin has switched local models off at LessStrict.
  if (!d.allowed) {
    const lock = el("div", "loc-locked");
    const copy = el("div", "loc-locked-copy");
    copy.append(
      el("b", "", "Switched off at LessStrict"),
      el("p", "d", d.reason || "An admin has switched local models off at LessStrict. Models already on your computer stay untouched."),
    );
    const acts = el("div", "loc-locked-acts");
    acts.append(button("Refresh", () => act("local_refresh_plan"), "ghost"));
    lock.append(copy, acts);
    box.append(lock);
    return;
  }

  const enabledCount = models.filter((m) => m.enabled).length;
  const loadedCount = models.filter((m) => m.loaded).length;
  const head = el("div", "ms-head");
  const kpi = el("div", "ms-kpi");
  kpi.append(
    el("span", "ms-stat", `${enabledCount} of ${models.length} enabled`),
    el("span", "ms-stat mono", "$0 local inference"),
  );
  if (loadedCount > 0) kpi.append(el("span", "mcp-st ok", `${loadedCount} loaded in memory`));
  const headBtns = el("div", "ms-head-acts");
  headBtns.append(
    button("Scan device", () => act("local_scan"), "primary"),
    button("+ Folder", () => act("local_pick_folder")),
    button("+ Local URL", () => form("Add local OpenAI-compatible server", [{ key: "url", label: "Localhost URL", placeholder: "http://127.0.0.1:8080/v1", hint: "Must be localhost or 127.0.0.1 (e.g. llama-server, Jan, vLLM)." }], "Add server", (v) => { if (!v.url.trim()) return false; act("local_add_endpoint", { url: v.url.trim() }); }), "ghost"),
    button("Open folder", () => act("local_open_dir"), "ghost"),
  );
  head.append(kpi, headBtns);
  box.append(head);

  // GPU & system RAM auto-unload controls (applies to Built-in runner, Ollama, and LM Studio).
  const memBar = el("div", "loc-mem-bar");
  const memCtrls = el("div", "loc-mem-controls");

  const ttlWrap = el("label", "loc-mem-ctl");
  ttlWrap.append(el("span", "loc-mem-lbl", "Auto-unload idle:"));
  const ttlSel = el("select", "loc-ctx-sel");
  ttlSel.setAttribute("aria-label", "Auto-unload idle local models");
  const curTtl = typeof d.idle_unload_mins === "number" ? d.idle_unload_mins : 5;
  const ttlOpts = [
    [0, "After each turn"],
    [5, "After 5 min"],
    [10, "After 10 min"],
    [30, "After 30 min"],
    [-1, "Never"],
  ];
  if (!ttlOpts.some(([v]) => v === curTtl)) ttlOpts.push([curTtl, `After ${curTtl} min`]);
  for (const [val, label] of ttlOpts) {
    const o = el("option", "", label);
    o.value = String(val);
    ttlSel.append(o);
  }
  ttlSel.value = String(curTtl);
  ttlSel.addEventListener("change", () => act("local_set_idle_unload", { mins: Number(ttlSel.value) }));
  ttlWrap.append(ttlSel);

  const swWrap = el("div", "loc-mem-ctl");
  const swLbl = el("span", "loc-mem-lbl", "Unload on model switch");
  const swAuto = toggle(d.unload_on_switch !== false, (on) => act("local_set_unload_on_switch", { on }));
  swAuto.setAttribute("aria-label", "Unload local model when switching models");
  swWrap.append(swLbl, swAuto);
  memCtrls.append(ttlWrap, swWrap);

  const memActs = el("div", "loc-mem-acts");
  const unlAllBtn = button("Unload all now", () => {
    if (S.busy) return toast("Wait for the current task to finish before unloading local models.");
    act("local_unload", {});
  }, loadedCount > 0 ? "primary" : "");
  unlAllBtn.title = "Immediately unload all local models across Ollama, LM Studio, and the built-in runner to free GPU & RAM";
  memActs.append(unlAllBtn);
  memBar.append(memCtrls, memActs);
  box.append(memBar);

  para(box, "Use models already downloaded in LM Studio, Ollama, or GGUF folders — or download new ones matched to your hardware. Enabled models appear under Local in your model picker.");

  const tray = el("div", "loc-dl-tray");
  renderDownloadTray(tray);
  box.append(tray);

  const tabBar = el("div", "loc-tabs");
  const tabHost = el("div", "loc-tab-host");
  const hasOllama = runtimes.some((r) => r.id === "ollama" && r.installed);
  const hasLms = runtimes.some((r) => r.id === "lmstudio" && r.installed);

  const renderTab = () => {
    tabHost.textContent = "";
    if (LOCAL_UI.tab === "device") {
      const bar = el("div", "ms-bar");
      const find = el("input", "field ms-search");
      find.type = "search";
      find.dataset.locSearch = "device";
      find.placeholder = "Filter discovered models…";
      find.setAttribute("aria-label", "Filter local models");
      find.value = LOCAL_UI.query || "";
      const pills = el("div", "ms-pills");
      const listHost = el("div", "ms-list");

      const drawDevList = () => {
        listHost.textContent = "";
        const q = (LOCAL_UI.query || "").trim().toLowerCase();
        const filtered = models.filter((m) => {
          if (LOCAL_UI.src === "enabled" && !m.enabled) return false;
          if (LOCAL_UI.src === "lmstudio" && m.runtime !== "lm_studio" && m.source !== "LM Studio") return false;
          if (LOCAL_UI.src === "ollama" && m.runtime !== "ollama") return false;
          if (LOCAL_UI.src === "gguf" && m.runtime !== "gguf") return false;
          if (LOCAL_UI.src === "server" && m.runtime !== "open_ai_local") return false;
          if (q && !`${m.name} ${m.source} ${m.quant} ${m.params} ${m.api_model}`.toLowerCase().includes(q)) return false;
          return true;
        });
        if (!filtered.length) {
          listHost.append(el("p", "d ms-empty", models.length ? "No local models match this filter." : "No local models detected yet. Click Scan device, add a folder, or download a model from Recommended / Hugging Face."));
          return;
        }
        for (const m of filtered) {
          const r = el("div", "row loc-row");
          const info = el("div", "ms-info");
          const tRow = el("div", "ms-title-row");
          tRow.append(el("span", "n", m.name), el("span", "sk-badge", m.source || m.runtime_label));
          if (m.loaded) tRow.append(el("span", "mcp-st ok", "Loaded"));
          if (m.params) tRow.append(el("span", "sk-badge", m.params));
          if (m.quant) tRow.append(el("span", "sk-tok", m.quant));
          if (m.size_label) tRow.append(el("span", "sk-tok", m.size_label));
          if (m.vision) tRow.append(el("span", "sk-badge orig-personal", "Vision"));
          if (m.reasoning) tRow.append(el("span", "sk-badge orig-project", "Reasoning"));
          const fb = makeFitBadge(m.fit);
          if (fb) tRow.append(fb);
          const bench = LOCAL_UI.bench.get(m.id);
          if (bench) {
            const bEl = el(
              "span",
              `loc-bench ${bench.ok ? "ok" : "bad"}`,
              bench.ok ? `${Number(bench.tok_per_sec || 0).toFixed(1)} tok/s · ${bench.ttft_ms} ms` : "Test failed",
            );
            if (!bench.ok && bench.error) bEl.title = bench.error;
            else if (bench.ok) bEl.title = `${bench.output_tokens} tokens in ${bench.total_ms} ms`;
            tRow.append(bEl);
          }
          const subParts = [
            m.context_length ? `${Math.round(m.context_length / 1024)}k ctx` : "",
            m.path ? m.path : m.api_model,
          ].filter(Boolean);
          info.append(tRow, el("div", "d mcp-target", subParts.join(" · ")));

          const chips = el("div", "chips");
          const sw = toggle(m.enabled, (on) => act("local_toggle", { id: m.id, on }));
          sw.setAttribute("aria-label", `Enable ${m.name}`);
          const ctxSel = el("select", "loc-ctx-sel");
          ctxSel.setAttribute("aria-label", `Context length for ${m.name}`);
          const ctxChoices = [8192, 16384, 32768, 65536, 131072];
          if (m.context_length >= 2048 && !ctxChoices.includes(m.context_length)) {
            ctxChoices.push(m.context_length);
            ctxChoices.sort((a, b) => a - b);
          }
          for (const tok of ctxChoices) {
            const lbl = tok % 1024 === 0 ? `${tok / 1024}k` : `${Math.round(tok / 1000)}k`;
            const o = el("option", "", lbl);
            o.value = String(tok);
            ctxSel.append(o);
          }
          ctxSel.value = String(m.context_length >= 2048 ? m.context_length : 32768);
          ctxSel.addEventListener("change", () => act("local_set_context", { id: m.id, context: Number(ctxSel.value) }));

          const isTesting = LOCAL_UI.testing.has(m.id);
          const testBtn = button(isTesting ? "Testing…" : "Test", () => {
            LOCAL_UI.testing.add(m.id);
            drawDevList();
            act("local_test", { id: m.id });
          }, "ghost");
          testBtn.disabled = isTesting;
          testBtn.title = "Run a live 1-turn speed probe (tok/s and TTFT)";

          const useBtn = button("Use", () => {
            act("local_use", { id: m.id });
            $("close-settings")?.click();
          }, m.enabled ? "primary" : "ghost");
          chips.append(sw, ctxSel, testBtn, useBtn);
          if (m.loaded && m.runtime !== "open_ai_local") {
            const unlBtn = button("Unload", () => act("local_unload", { id: m.id }), "quiet");
            unlBtn.title = "Unload model from GPU/RAM to free VRAM";
            chips.append(unlBtn);
          }
          if (m.removable) {
            chips.append(button("Delete", () => {
              dialog(`Delete "${m.name}"?`, (b) => b.append(el("p", "d", "Permanently deletes this downloaded local model from disk to free space.")), [
                ["Delete model", "danger", () => { act("local_delete_model", { id: m.id }); closeDialog(); }],
              ]);
            }, "quiet"));
          }
          r.append(info, chips);
          listHost.append(r);
        }
      };

      find.addEventListener("input", () => { LOCAL_UI.query = find.value; drawDevList(); });
      const pillSpecs = [["all", `All (${models.length})`], ["enabled", `Enabled (${enabledCount})`], ["lmstudio", "LM Studio"], ["ollama", "Ollama"], ["gguf", "GGUF files"]];
      if (models.some((m) => m.runtime === "open_ai_local")) pillSpecs.push(["server", "Local server"]);
      for (const [val, label] of pillSpecs) {
        const p = el("button", "sk-pill", label);
        p.type = "button";
        p.setAttribute("aria-pressed", String(LOCAL_UI.src === val));
        p.addEventListener("click", () => {
          LOCAL_UI.src = val;
          for (const x of pills.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === p));
          drawDevList();
        });
        pills.append(p);
      }
      bar.append(find, pills);
      tabHost.append(bar, listHost);
      drawDevList();
    } else if (LOCAL_UI.tab === "recommended") {
      if (hasLms) {
        const destBar = el("div", "sk-scope-row loc-dest-row");
        destBar.append(el("span", "muted", "Save GGUF downloads in:"));
        for (const [val, label] of [["lscode", "LS Code models (~/.lscode/models)"], ["lmstudio", "LM Studio (~/.lmstudio/models)"]]) {
          const b = el("button", "sk-pill", label);
          b.type = "button";
          b.setAttribute("aria-pressed", String(LOCAL_UI.targetDir === val));
          b.addEventListener("click", () => {
            LOCAL_UI.targetDir = val;
            for (const x of destBar.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === b));
          });
          destBar.append(b);
        }
        tabHost.append(destBar);
      }
      const bar = el("div", "ms-bar");
      const find = el("input", "field ms-search");
      find.type = "search";
      find.dataset.locSearch = "recommended";
      find.placeholder = "Filter recommended models…";
      find.setAttribute("aria-label", "Filter recommended models");
      find.value = LOCAL_UI.recQuery || "";
      const pills = el("div", "ms-pills");
      const grid = el("div", "mcp-cat-grid");

      const drawRecs = () => {
        grid.textContent = "";
        const q = (LOCAL_UI.recQuery || "").trim().toLowerCase();
        const shown = recommended.filter((r) => {
          if (LOCAL_UI.recCat !== "All" && r.category !== LOCAL_UI.recCat) return false;
          if (q && !`${r.name} ${r.about} ${r.family} ${r.params} ${r.category}`.toLowerCase().includes(q)) return false;
          return true;
        });
        if (!shown.length) {
          grid.append(el("p", "d ms-empty", "No recommended models match this filter."));
          return;
        }
        for (const r of shown) {
          const c = el("div", "mcp-cat-card loc-rec-card");
          const top = el("div", "ms-title-row");
          top.append(el("span", "n", r.name), el("span", "sk-badge", r.params), el("span", "sk-tok", r.size_label));
          if (r.vision) top.append(el("span", "sk-badge orig-personal", "Vision"));
          if (r.reasoning) top.append(el("span", "sk-badge orig-project", "Reasoning"));
          c.append(top);
          const fitRow = el("div", "ms-title-row");
          const fb = makeFitBadge(r.fit);
          if (fb) fitRow.append(fb);
          fitRow.append(el("span", "muted", `${r.quant} · ${Math.round((r.context || 32768) / 1024)}k ctx`));
          c.append(fitRow, el("div", "d", r.about));

          const foot = el("div", "loc-rec-foot");
          if (r.installed) {
            foot.append(el("span", "mcp-st ok", "Installed on device"));
          } else {
            const oId = `ollama:${r.ollama_tag}`;
            const gId = `hf:${r.hf_repo}/${r.hf_file}`;
            if (hasOllama) {
              const ob = button(LOCAL_UI.downloads.has(oId) ? "Pulling…" : "Pull via Ollama", () => {
                act("local_download", { id: oId, name: r.name, method: "ollama", ollama_tag: r.ollama_tag });
              }, "primary");
              ob.disabled = LOCAL_UI.downloads.has(oId);
              const gb = button(LOCAL_UI.downloads.has(gId) ? "Downloading…" : "GGUF", () => {
                act("local_download", { id: gId, name: r.name, method: "hf", hf_repo: r.hf_repo, hf_file: r.hf_file, target_dir: hasLms && LOCAL_UI.targetDir === "lmstudio" ? "lmstudio" : "lscode" });
              }, "ghost");
              gb.disabled = LOCAL_UI.downloads.has(gId);
              foot.append(ob, gb);
            } else {
              const gb = button(LOCAL_UI.downloads.has(gId) ? "Downloading…" : `Download (${r.size_label})`, () => {
                act("local_download", { id: gId, name: r.name, method: "hf", hf_repo: r.hf_repo, hf_file: r.hf_file, target_dir: hasLms && LOCAL_UI.targetDir === "lmstudio" ? "lmstudio" : "lscode" });
              }, "primary");
              gb.disabled = LOCAL_UI.downloads.has(gId);
              foot.append(gb);
            }
          }
          c.append(foot);
          grid.append(c);
        }
      };

      find.addEventListener("input", () => { LOCAL_UI.recQuery = find.value; drawRecs(); });
      for (const cat of ["All", "Coding", "Reasoning", "Fast", "Vision"]) {
        const p = el("button", "sk-pill", cat);
        p.type = "button";
        p.setAttribute("aria-pressed", String(LOCAL_UI.recCat === cat));
        p.addEventListener("click", () => {
          LOCAL_UI.recCat = cat;
          for (const x of pills.querySelectorAll(".sk-pill")) x.setAttribute("aria-pressed", String(x === p));
          drawRecs();
        });
        pills.append(p);
      }
      bar.append(find, pills);
      tabHost.append(bar, grid);
      drawRecs();
    } else {
      const sRow = el("div", "loc-hf-bar");
      const inp = el("input", "field ms-search");
      inp.type = "search";
      inp.dataset.locSearch = "hf";
      inp.placeholder = "Search Hugging Face GGUF models (e.g. qwen3, devstral, deepseek, gemma)…";
      inp.setAttribute("aria-label", "Search Hugging Face GGUF models");
      inp.value = LOCAL_UI.hfQuery || "";
      const goSearch = (qVal) => {
        const q = (qVal != null ? qVal : inp.value).trim();
        if (!q) return;
        inp.value = q;
        LOCAL_UI.hfQuery = q;
        LOCAL_UI.hfBusy = true;
        LOCAL_UI.hfError = "";
        renderHfResults(hfHost, d);
        post({ t: "q", what: "local_search", query: q });
      };
      inp.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); goSearch(); } });
      sRow.append(inp, button("Search", () => goSearch(), "primary"));

      const quick = el("div", "sk-tpl-row");
      quick.append(el("span", "muted", "Try:"));
      for (const tag of ["qwen3", "qwen2.5-coder", "devstral", "deepseek-r1", "gemma-3", "llama-3"]) {
        const qb = el("button", "sk-pill", tag);
        qb.type = "button";
        qb.addEventListener("click", () => goSearch(tag));
        quick.append(qb);
      }
      const hfHost = el("div", "loc-hf-host");
      tabHost.append(sRow, quick, hfHost);
      renderHfResults(hfHost, d);
    }
  };

  for (const [id, label] of [
    ["device", `On this device (${models.length})`],
    ["recommended", `Recommended for your PC (${recommended.length})`],
    ["search", "Search Hugging Face"],
  ]) {
    const tb = el("button", "loc-tab", label);
    tb.type = "button";
    tb.setAttribute("aria-pressed", String(LOCAL_UI.tab === id));
    tb.addEventListener("click", () => {
      LOCAL_UI.tab = id;
      for (const x of tabBar.querySelectorAll(".loc-tab")) x.setAttribute("aria-pressed", String(x === tb));
      renderTab();
    });
    tabBar.append(tb);
  }
  box.append(tabBar, tabHost);
  renderTab();

  // Custom folders & localhost endpoints footer.
  const folders = d.folders || [];
  const eps = d.custom_endpoints || [];
  if (folders.length || eps.length) {
    const fSec = el("div", "loc-extra-sec");
    if (folders.length) {
      fSec.append(el("div", "sub", "Custom GGUF folders"));
      const chips = el("div", "mcp-kv-chips");
      for (const f of folders) {
        const c = el("span", "mcp-kv-chip");
        c.append(el("code", "", f));
        const x = el("button", "x-mini", "×");
        x.type = "button";
        x.title = `Remove ${f}`;
        x.addEventListener("click", () => act("local_remove_folder", { folder: f }));
        c.append(x);
        chips.append(c);
      }
      fSec.append(chips);
    }
    if (eps.length) {
      fSec.append(el("div", "sub", "Custom local server URLs"));
      const chips = el("div", "mcp-kv-chips");
      for (const ep of eps) {
        const c = el("span", "mcp-kv-chip");
        c.append(el("code", "", ep));
        const x = el("button", "x-mini", "×");
        x.type = "button";
        x.title = `Remove ${ep}`;
        x.addEventListener("click", () => act("local_remove_endpoint", { url: ep }));
        c.append(x);
        chips.append(c);
      }
      fSec.append(chips);
    }
    box.append(fSec);
  }
  if (activeSearch) {
    const restored = box.querySelector(`input[data-loc-search="${activeSearch.key}"]`);
    if (restored) {
      restored.focus();
      if (activeSearch.start != null) try { restored.setSelectionRange(activeSearch.start, activeSearch.end); } catch {}
    }
  }
}
const moreSettingsBase = window.moreSettings;
window.moreSettings = function (body) {
  moreSettingsBase(body);
  const about = body.lastElementChild;
  const chips = el("div", "chips");
  chips.append(
    button("Use these for new conversations", () => post({ t: "defaults_save" })),
    button("Back to the usual settings", () => { post({ t: "defaults_load" }); setTimeout(drawSettings, 500); }),
  );
  about.insertBefore(chips, about.lastElementChild);
};

// ---------- Several files and pictures on one message ----------
const IS_PICTURE = /\.(png|jpe?g|webp|gif)$/i;
// A small picture of an attached image, in front of its name.
window.thumb = function (chip, path) {
  if (!IS_PICTURE.test(path)) return;
  const img = el("img", "thumb");
  img.src = "picture?p=" + encodeURIComponent(path);
  img.alt = "";
  img.addEventListener("error", () => img.remove());
  chip.prepend(img);
  chip.classList.add("pic");
};
// The pictures sent with a message are shown under it; other files are listed by name.
window.showAttached = function (node, text) {
  const m = text.match(/(?:^|\n)Attached: (".+")\s*$/);
  if (!m) return;
  const paths = [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
  node.firstChild.textContent = text.slice(0, m.index).trimEnd();
  const row = el("div", "sent-files");
  for (const p of paths) {
    const name = p.split(/[\\/]/).pop();
    if (IS_PICTURE.test(p)) {
      const img = el("img", "shot small");
      img.src = "picture?p=" + encodeURIComponent(p);
      img.alt = name;
      img.title = name;
      img.addEventListener("error", () => img.replaceWith(el("span", "file", name)));
      img.addEventListener("click", () => img.classList.toggle("big"));
      row.appendChild(img);
    } else row.appendChild(el("span", "file", name));
  }
  node.appendChild(row);
};
const drawAttachedBase = drawAttached;
drawAttached = function () {
  drawAttachedBase();
  const box = document.querySelector(".attached");
  if (!box || S.attached.length < 2) return;
  const all = el("button", "clear-all", `Remove all ${S.attached.length}`);
  all.addEventListener("click", () => { S.attached = []; drawAttached(); });
  box.appendChild(all);
};
// Several pictures copied at once (or files copied in Explorer that are pictures) are all attached.
$("input").addEventListener("paste", (e) => {
  const seen = new Set([...(e.clipboardData?.items || [])].filter((i) => i.type.startsWith("image/")).map((i) => i.getAsFile()).filter(Boolean).map((f) => f.name + f.size));
  for (const f of e.clipboardData?.files || []) {
    if (!f.type.startsWith("image/") || seen.has(f.name + f.size)) continue;
    e.preventDefault();
    const r = new FileReader();
    r.onload = () => post({ t: "image", data: String(r.result) });
    r.readAsDataURL(f);
  }
});

// ---------- Goal & Repeat Prompt, switched on from the unified + tools menu ----------
// With Goal on, what is written is the goal: the AI works on it and a judge checks the result,
// sending it back until it is really done. Rounds and a spending limit sit right above.
S.goalMode = false;
const PLAIN = { busy: "Write to the AI while it works; it takes your message in at its next step", idle: "Describe a task and press Enter" };
function syncToolsIndicator() {
  const rep = S.state && S.state.repeat;
  const gOn = !!S.goalMode;
  const rOn = !!rep;
  const sOn = !!(S.settings && S.settings.short_replies);
  const gBtn = $("goal-toggle");
  if (gBtn) {
    gBtn.setAttribute("aria-pressed", String(gOn));
    gBtn.setAttribute("aria-checked", String(gOn));
    gBtn.classList.toggle("active", gOn);
  }
  const gState = $("goal-menu-state");
  if (gState) gState.classList.toggle("on", gOn);

  const rWrap = $("repeat-item-wrap");
  if (rWrap) rWrap.classList.toggle("active", rOn);
  const rBtn = $("repeat-toggle");
  if (rBtn) {
    rBtn.setAttribute("aria-pressed", String(rOn));
    rBtn.setAttribute("aria-checked", String(rOn));
    rBtn.classList.toggle("active", rOn);
  }
  const rState = $("repeat-menu-state");
  if (rState) {
    if (!rep) rState.textContent = "Set up ›";
    else if (rep.runs > 0) rState.textContent = rep.max_runs ? `Round ${rep.runs}/${rep.max_runs}` : `Round ${rep.runs}`;
    else rState.textContent = "Armed";
    rState.classList.toggle("on", rOn);
    rState.classList.toggle("repeat", rOn);
  }
  const rDesc = $("repeat-menu-desc");
  if (rDesc) {
    if (rep && rep.prompt) {
      const line = String(rep.prompt).trim().split(/\r?\n/)[0];
      rDesc.textContent = line.length > 48 ? line.slice(0, 47) + "…" : line;
    } else {
      rDesc.textContent = "Auto re-send when AI finishes";
    }
  }
  const rOff = $("repeat-menu-off");
  if (rOff) rOff.hidden = !rOn;

  const sBtn = $("short-toggle");
  if (sBtn) {
    sBtn.setAttribute("aria-pressed", String(sOn));
    sBtn.setAttribute("aria-checked", String(sOn));
    sBtn.classList.toggle("active", sOn);
  }
  const sState = $("short-menu-state");
  if (sState) {
    sState.classList.toggle("on", sOn);
    sState.classList.toggle("short", sOn);
  }

  const activeNames = [];
  if (gOn) activeNames.push("Goal mode");
  if (rOn) activeNames.push("Repeat prompt");
  if (sOn) activeNames.push("Short replies");
  const badge = $("tools-active-badge");
  if (badge) {
    badge.textContent = activeNames.length ? `${activeNames.length} active` : "Drop files anywhere";
    badge.classList.toggle("on", activeNames.length > 0);
  }

  const dot = $("tools-dot");
  if (dot) dot.hidden = activeNames.length === 0;
  const tBtn = $("tools-btn");
  if (tBtn) {
    tBtn.classList.toggle("has-active", activeNames.length > 0);
    tBtn.classList.toggle("has-short", sOn);
    tBtn.classList.toggle("has-goal", gOn);
    tBtn.classList.toggle("has-repeat", rOn);
    tBtn.title = activeNames.length
      ? `Active: ${activeNames.join(", ")} — click for tools & modes`
      : "Add files, Goal mode, Repeat prompt, Short replies & tools";
  }
}
window.syncToolsIndicator = syncToolsIndicator;
window.setShortReplies = function (on) {
  const next = !!on;
  S.settings = { ...(S.settings || {}), short_replies: next };
  post({ t: "set", patch: { short_replies: next } });
  syncToolsIndicator();
  if (!$("settings").hidden) drawSettings();
  toast(next ? "Short replies enabled — final answers will stay brief and easy to scan." : "Short replies off — back to normal detailed replies.");
};
function setGoalMode(on) {
  if (on && S.busy) { toast("A goal can be started when the running task has finished or been stopped."); return; }
  S.goalMode = !!on;
  $("goal-bar").hidden = !S.goalMode;
  $("composer").classList.toggle("goal", S.goalMode);
  if (S.goalMode) {
    if (!$("goal-budget").value && S.state && S.state.budget_usd) $("goal-budget").value = S.state.budget_usd;
    syncGoalBarMeta();
  }
  $("input").placeholder = S.goalMode ? "Describe the goal: what should be true when it is finished?" : S.busy ? PLAIN.busy : PLAIN.idle;
  syncToolsIndicator();
  $("input").focus();
}
window.setGoalMode = setGoalMode;
$("goal-toggle").addEventListener("click", () => { closeMenus(); setGoalMode(!S.goalMode); });
$("goal-off").addEventListener("click", () => setGoalMode(false));
if ($("goal-judge-btn")) $("goal-judge-btn").addEventListener("click", openJudgeSettings);
window.sendGoal = function (text) {
  if (!text.trim()) return;
  if (S.busy) { $("input").value = text; grow(); return toast("A goal can be started when the running task has finished or been stopped."); }
  const rounds = $("goal-rounds").value ? Math.max(1, Math.min(50, Number($("goal-rounds").value))) : null;
  if ($("goal-budget").value !== "") post({ t: "budget", usd: Number($("goal-budget").value) || null });
  userMessage(`/goal ${text}`, false);
  S.own.push(`/goal ${text}`);
  post({ t: "cmd", cmd: { GoalStart: { text, rounds } } });
  setGoalMode(false);
};

// ---------- Repeat Prompt: automatically re-send a prompt whenever AI finishes ----------
window.drawRepeatBar = function () {
  const bar = $("repeat-bar");
  if (!bar) return;
  const rep = S.state && S.state.repeat;
  const on = !!rep;
  bar.hidden = !on;
  bar.classList.toggle("working", on && !!S.busy);
  $("composer").classList.toggle("repeat-on", on);
  if (rep) {
    const status = $("repeat-status");
    if (status) {
      if (rep.runs > 0) {
        status.textContent = rep.max_runs ? `Round ${rep.runs} / ${rep.max_runs}` : `Round ${rep.runs}`;
      } else if (S.busy) {
        status.textContent = rep.max_runs ? `Armed · 0/${rep.max_runs} · next after turn` : "Armed · next after turn";
      } else {
        status.textContent = rep.max_runs ? `Armed · up to ${rep.max_runs} rounds` : "Armed · runs after next turn";
      }
    }
    const prev = $("repeat-preview");
    if (prev) {
      const firstLine = String(rep.prompt || "").trim().split(/\r?\n/)[0];
      prev.textContent = firstLine.length > 90 ? firstLine.slice(0, 89) + "…" : firstLine;
      prev.title = rep.prompt || "Edit repeat prompt";
    }
  }
  syncToolsIndicator();
};
// "Max rounds" is read the way the TUI reads it (u32 from_str, then 1..=1000): blank means unlimited, and anything that
// is not plain digits ("5-", "1e2", "1.5", "--5") is refused. The field was a type="number" input, which reports "" for
// such typos (HTML: an unparsable number gives an empty value with validity.badInput), so a typo started an unlimited loop.
const REPEAT_MAX_DIGITS = /^\+?[0-9]+$/;
function readRepeatMax(raw) {
  const s = String(raw == null ? "" : raw).trim();
  if (!s) return { ok: true, value: null };
  if (!REPEAT_MAX_DIGITS.test(s)) return { ok: false, value: null };
  const n = Number(s);
  return n >= 1 && n <= 1000 ? { ok: true, value: n } : { ok: false, value: null };
}
window.openRepeatDialog = function () {
  closeMenus();
  const rep = S.state && S.state.repeat;
  const draft = $("input").value.trim();
  const useDraft = !rep && !!draft;
  const initialPrompt = rep ? rep.prompt : (draft || S.lastRepeatPrompt || "");
  const initialMax = rep && rep.max_runs ? String(rep.max_runs) : "";
  const busy = !!S.busy;
  let ta = null, maxInput = null, startCheck = null, promptErr = null, maxErr = null;
  // WCAG 2.1 SC 3.3.1 / 4.1.3: a wrong field is marked invalid, the error is written under it, announced, and read with it;
  // typing in the field again takes the error away.
  const MAX_HINT = "repeat-max-hint";
  const flag = (field, err, text, hint) => {
    err.textContent = text;
    err.hidden = false;
    field.setAttribute("aria-invalid", "true");
    field.setAttribute("aria-describedby", hint ? `${err.id} ${hint}` : err.id);
  };
  const unflag = (field, err, hint) => {
    err.textContent = "";
    err.hidden = true;
    field.removeAttribute("aria-invalid");
    if (hint) field.setAttribute("aria-describedby", hint); else field.removeAttribute("aria-describedby");
  };
  const submitRepeat = () => {
    if (!ta || !maxInput) return false;
    const prompt = ta.value.trim();
    const max = readRepeatMax(maxInput.value);
    if (prompt) unflag(ta, promptErr); else flag(ta, promptErr, "Enter a prompt to repeat.");
    if (max.ok) unflag(maxInput, maxErr, MAX_HINT);
    else flag(maxInput, maxErr, "Max rounds must be a whole number from 1 to 1000, or blank for unlimited.", MAX_HINT);
    if (!prompt || !max.ok) {
      const bad = prompt ? maxInput : ta;
      bad.focus();
      if (bad === maxInput) maxInput.select();
      return false;
    }
    const maxRuns = max.value;
    const startNow = rep ? false : (!busy && (!startCheck || startCheck.checked));
    S.lastRepeatPrompt = prompt;
    if (useDraft && $("input").value.trim() === draft) {
      $("input").value = "";
      clearTimeout(Kept.timer);
      Kept.set("draft", "");
      grow();
    }
    post({ t: "cmd", cmd: { RepeatSet: { prompt, max_runs: maxRuns, start_now: startNow } } });
    closeDialog();
    return true;
  };
  // dialog() adds the one Cancel button itself.
  const actions = [];
  if (rep) {
    actions.push(["Turn off repeat", "danger", () => { post({ t: "cmd", cmd: "RepeatStop" }); closeDialog(); }]);
  }
  actions.push([rep ? "Save changes" : (busy ? "Arm repeat" : "Start repeating"), "primary", submitRepeat]);
  dialog(rep ? "Edit repeat prompt" : "Repeat prompt", (body) => {
    const lead = el("p", "d repeat-lead", busy
      ? "The AI is currently working. Arming a repeat prompt sends this prompt automatically the moment the current turn finishes — and keeps repeating after every finished turn until you turn it off."
      : "Every time the AI finishes a turn in this session, LS Code automatically sends this prompt back so it keeps working until you turn it off.");
    body.appendChild(lead);
    const promptWrap = el("div", "field-wrap repeat-prompt-wrap");
    const headRow = el("div", "repeat-field-head");
    const promptLabel = el("label", "", "Prompt to repeat");
    promptLabel.htmlFor = "repeat-prompt-input";
    headRow.appendChild(promptLabel);
    if (S.lastUserPrompt && S.lastUserPrompt !== initialPrompt) {
      const reuse = el("button", "repeat-reuse-btn", "Use last message");
      reuse.type = "button";
      reuse.title = S.lastUserPrompt.slice(0, 140);
      reuse.addEventListener("click", () => {
        if (!ta) return;
        ta.value = S.lastUserPrompt;
        if (ta.hasAttribute("aria-invalid")) unflag(ta, promptErr);
        ta.focus();
        ta.setSelectionRange(ta.value.length, ta.value.length);
      });
      headRow.appendChild(reuse);
    }
    ta = el("textarea", "field repeat-ta");
    ta.id = "repeat-prompt-input";
    ta.rows = 5;
    ta.setAttribute("aria-required", "true");
    ta.placeholder = "e.g. Check the remaining TODOs, test your changes, fix any bugs or edge cases, and keep improving the implementation.";
    ta.value = initialPrompt;
    ta.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); submitRepeat(); }
    });
    promptErr = el("p", "error-text repeat-err");
    promptErr.id = "repeat-prompt-err";
    promptErr.setAttribute("role", "alert");
    promptErr.hidden = true;
    ta.addEventListener("input", () => { if (ta.hasAttribute("aria-invalid")) unflag(ta, promptErr); });
    promptWrap.append(headRow, ta, promptErr);
    body.appendChild(promptWrap);

    const optRow = el("div", "repeat-opts-row");
    const maxWrap = el("div", "field-wrap repeat-max-wrap");
    const maxLabel = el("label", "", "Max rounds (optional)");
    maxLabel.htmlFor = "repeat-max-input";
    // A text field with the numeric keypad, not type="number": that one turns "5-" or "1e" into "" (GOV.UK Design
    // System, "Asking for whole numbers"), and readRepeatMax checks the digits itself.
    maxInput = el("input", "field");
    maxInput.id = "repeat-max-input";
    maxInput.type = "text";
    maxInput.inputMode = "numeric";
    maxInput.autocomplete = "off";
    maxInput.spellcheck = false;
    maxInput.placeholder = "Unlimited";
    maxInput.value = initialMax;
    maxInput.setAttribute("aria-describedby", MAX_HINT);
    maxErr = el("p", "error-text repeat-err");
    maxErr.id = "repeat-max-err";
    maxErr.setAttribute("role", "alert");
    maxErr.hidden = true;
    maxInput.addEventListener("input", () => { if (maxInput.hasAttribute("aria-invalid")) unflag(maxInput, maxErr, MAX_HINT); });
    const maxHint = el("p", "d repeat-hint", "Leave blank to keep repeating until you click Turn off.");
    maxHint.id = MAX_HINT;
    maxWrap.append(maxLabel, maxInput, maxErr, maxHint);
    optRow.appendChild(maxWrap);
    body.appendChild(optRow);

    if (!rep && !busy) {
      const chkRow = el("label", "repeat-check");
      startCheck = el("input");
      startCheck.type = "checkbox";
      startCheck.checked = true;
      chkRow.append(startCheck, el("span", "", "Start round 1 immediately"));
      body.appendChild(chkRow);
    }
    setTimeout(() => { if (ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); } }, 0);
  }, actions);
};

// Extensible registry so future composer tools/modes can plug cleanly into the single "+" menu.
window.registerComposerTool = function (sectionKey, opts) {
  const menu = $("tools-menu");
  if (!menu || !opts || !opts.id) return null;
  if ($(opts.id)) return $(opts.id);
  const quickGrid = sectionKey === "input" ? $("tools-quick-grid") : null;
  if (quickGrid) {
    const btn = el("button", "tools-quick-card");
    btn.id = opts.id;
    btn.type = "button";
    btn.setAttribute("role", opts.role || "menuitem");
    if (opts.title) btn.title = opts.title;
    const ico = el("span", "tools-ico");
    if (opts.iconSvg) ico.innerHTML = opts.iconSvg;
    const meta = el("span", "tools-q-meta");
    meta.append(el("span", "n", opts.label || opts.id), el("span", "d", opts.desc || opts.tag || ""));
    btn.append(ico, meta);
    if (opts.onClick) btn.addEventListener("click", (e) => { closeMenus(); opts.onClick(e, btn); });
    quickGrid.appendChild(btn);
    return btn;
  }
  let sec = menu.querySelector(`.tools-section[data-section="${sectionKey}"]`);
  if (!sec) {
    sec = el("div", "tools-section");
    sec.dataset.section = sectionKey;
    if (opts.sectionTitle) sec.appendChild(el("div", "tools-heading", opts.sectionTitle));
    menu.appendChild(sec);
  }
  const btn = el("button", "tools-item");
  btn.id = opts.id;
  btn.type = "button";
  btn.setAttribute("role", opts.role || "menuitem");
  if (opts.title) btn.title = opts.title;
  const ico = el("span", "tools-ico");
  if (opts.iconSvg) ico.innerHTML = opts.iconSvg;
  const meta = el("span", "tools-meta");
  meta.append(el("span", "n", opts.label || opts.id), el("span", "d", opts.desc || ""));
  btn.append(ico, meta);
  if (opts.tag) btn.appendChild(el("span", "tools-tag", opts.tag));
  if (opts.onClick) btn.addEventListener("click", (e) => { closeMenus(); opts.onClick(e, btn); });
  sec.appendChild(btn);
  return btn;
};

if ($("repeat-toggle")) $("repeat-toggle").addEventListener("click", () => window.openRepeatDialog());
if ($("repeat-menu-off")) $("repeat-menu-off").addEventListener("click", (e) => { e.stopPropagation(); closeMenus(); post({ t: "cmd", cmd: "RepeatStop" }); });
if ($("short-toggle")) $("short-toggle").addEventListener("click", (e) => { e.stopPropagation(); window.setShortReplies(!(S.settings && S.settings.short_replies)); });
if ($("tools-mention")) $("tools-mention").addEventListener("click", () => {
  closeMenus();
  const inp = $("input");
  const v = inp.value;
  const sep = v && !/\s$/.test(v) ? " " : "";
  inp.value = `${v}${sep}@`;
  grow();
  inp.focus();
  inp.setSelectionRange(inp.value.length, inp.value.length);
  inp.dispatchEvent(new Event("input", { bubbles: true }));
});
if ($("tools-slash")) $("tools-slash").addEventListener("click", () => {
  closeMenus();
  const inp = $("input");
  inp.value = "/";
  grow();
  inp.focus();
  inp.setSelectionRange(1, 1);
  inp.dispatchEvent(new Event("input", { bubbles: true }));
});
if ($("tools-review")) $("tools-review").addEventListener("click", () => {
  closeMenus();
  if (S.busy) return toast("Wait for the current task to finish first.");
  const inp = $("input");
  inp.value = "/review";
  submit();
});
if ($("repeat-edit")) $("repeat-edit").addEventListener("click", () => window.openRepeatDialog());
if ($("repeat-preview")) $("repeat-preview").addEventListener("click", () => window.openRepeatDialog());
if ($("repeat-off")) $("repeat-off").addEventListener("click", () => post({ t: "cmd", cmd: "RepeatStop" }));

// The menu's entry switches the same thing on.
MORE[0][2] = () => setGoalMode(true);
MORE[0][0] = "Work towards a goal";
const setBusyGoal = setBusy;
setBusy = function (on) {
  setBusyGoal(on);
  if (S.goalMode) $("input").placeholder = "Describe the goal: what should be true when it is finished?";
  if (window.drawRepeatBar) window.drawRepeatBar();
};
syncToolsIndicator();

// ---------- Background commands and timers, shown in a window of their own ----------
// "Show" asks the engine; its answer is put where the user is looking, not at the end of the conversation.
S.wantList = null;
// Timers are known to the page already, so their list needs no asking and shows at once.
function showTimers() {
  const list = (S.state && S.state.timers) || [];
  dialog("Timers", (body) => {
    if (!list.length) { body.appendChild(el("p", "d", "No timers are set. The AI sets one to wake itself later in this conversation: to check on something, or to carry on at a time you named.")); return; }
    body.appendChild(el("p", "d", "The AI set these to wake itself in this conversation. They go off while the conversation is open or left running in the background."));
    for (const [due, note] of list) {
      const left = Math.max(0, due - Date.now() / 1000);
      const when = left < 90 ? "in under two minutes" : left < 3600 ? `in ${Math.round(left / 60)} minutes` : left < 86400 ? `in ${(left / 3600).toFixed(1)} hours` : `in ${Math.round(left / 86400)} days`;
      const row = el("div", "row");
      const d = el("div");
      d.append(el("div", "n", note || "(no note)"), el("div", "d", `${when} · ${new Date(due * 1000).toLocaleString()}`));
      row.appendChild(d);
      body.appendChild(row);
    }
  }, list.length ? [["Cancel all timers", "", () => { post({ t: "cmd", cmd: { Timers: "clear" } }); closeDialog(); toast(S.busy ? "The timers are cancelled at the AI's next step." : "The timers are cancelled."); }]] : []);
}
function askList(kind, arg) {
  if (kind === "timers" && !arg) return showTimers();
  S.wantList = { kind, until: Date.now() + 8000 };
  post({ t: "cmd", cmd: kind === "jobs" ? { Jobs: arg || "" } : { Timers: arg || "" } });
}
function showList(kind, text) {
  dialog(kind === "jobs" ? "Background commands" : "Timers", (body) => {
    const pre = el("pre", "listing", text);
    body.appendChild(pre);
    // Each numbered line gets its own buttons.
    const rows = el("div", "options");
    for (const m of text.matchAll(/^\s*(\d+)\.\s+(.*)$/gm)) {
      const row = el("div", "row");
      row.appendChild(el("div", "n", `${m[1]}. ${m[2].replace(/\s+/g, " ").slice(0, 90)}`));
      const btns = el("div", "chips");
      if (kind === "jobs") {
        const out = el("button", "btn small", "Latest output");
        out.addEventListener("click", () => askList("jobs", m[1]));
        const stop = el("button", "btn small danger", "Stop");
        stop.addEventListener("click", () => askList("jobs", `stop ${m[1]}`));
        btns.append(out, stop);
      } else {
        const cancel = el("button", "btn small", "Cancel");
        cancel.addEventListener("click", () => askList("timers", `cancel ${m[1]}`));
        btns.appendChild(cancel);
      }
      row.appendChild(btns);
      rows.appendChild(row);
    }
    if (rows.children.length) body.appendChild(rows);
  }, [["Refresh", "", () => askList(kind, "")]]);
}
const onNoticeBase = window.onNotice;
window.onNotice = function (text, node) {
  if (onNoticeBase) onNoticeBase(text, node);
  const w = S.wantList;
  if (!w || Date.now() > w.until) return;
  S.wantList = null;
  // The answer is shown in the window, so the line in the conversation is not needed as well.
  if (node && node.remove) node.remove();
  showList(w.kind, text);
};

// ---------- The slash menu: type / and what can follow it is listed above the message box ----------
// The window's own commands first, then the user's commands and skills, each with what it does.
// Up and Down move, Enter or Tab writes the name in, Esc puts the list away.
const SLASH = [
  ["diff", "Inspect git changes & diffs (or /diff --staged, /diff --session, /diff <file>)", "[--staged | --session | path]", "Work & verify"],
  ["check", "Auto-detect and run project checks, lint, or tests (/check fix to auto-fix)", "[test | lint | build | fix]", "Work & verify"],
  ["test", "Run the project's test suite (/test fix to auto-fix failures)", "[fix]", "Work & verify"],
  ["undo", "Undo the last N file-edit checkpoints (one-step rewind)", "[steps]", "Work & verify"],
  ["goal", "Work on a goal until a judge confirms it is really done", "<what should be true at the end>", "Work & verify"],
  ["repeat", "Re-send a prompt automatically every time AI finishes (/repeat off to stop)", "<prompt or off>", "Work & verify"],
  ["short", "Keep final replies short and easy to scan (/short on or off)", "[on | off]", "Work & verify"],
  ["review", "A second look at your changes that are not committed yet, or at what you name", "[what to review]", "Work & verify"],
  ["race", "Give one task to two models side-by-side and keep the better result", "<model1> <model2> <task>", "Work & verify"],
  ["sites", "Your published sites", "", "Work & verify"],
  ["context", "Open context window breakdown & one-click Compact popover", "", "Session"],
  ["fork", "Branch this conversation into a new independent session", "[label]", "Session"],
  ["jump", "Jump to any user turn in this conversation's timeline (Ctrl+J)", "", "Session"],
  ["compact", "Shorten a long conversation to make room", "", "Session"],
  ["export", "Save this conversation as Markdown or self-contained HTML (/export talk.html)", "[file name]", "Session"],
  ["search", "BM25 search across all past saved conversations", "<keywords>", "Session"],
  ["stats", "Usage analytics: tokens, cache hit rate, cost & top models", "[days]", "Session"],
  ["redo", "Take the last undo back", "", "Session"],
  ["summary", "What has been recorded so far: files changed, commands run", "", "Session"],
  ["clear", "Start a new conversation", "", "Session"],
  ["lsp", "Open Code / LSP inspector (language servers & workspace symbol search)", "", "Workspace"],
  ["init", "Analyze this repository and generate or refine AGENTS.md", "", "Workspace"],
  ["instructions", "Show active & pending AGENTS.md / CLAUDE.md / rules files and token cost", "", "Workspace"],
  ["resume", "Resume a saved conversation by ID or open global search", "[session-id]", "Session"],
  ["rules", "View or edit allow/ask/deny glob permission rules", "[add|remove|clear ...]", "Workspace"],
  ["unload", "Unload loaded local AI models to free GPU and system memory", "", "Workspace"],
  ["jobs", "Commands the AI left running", "", "Workspace"],
  ["timers", "Timers the AI set to wake itself later", "", "Workspace"],
  ["plugins", "Open Settings → Plugins (hooks, custom tools, /commands & trust)", "", "Workspace"],
  ["workflows", "Open Settings → Workflows (HMAC webhooks & cron automations)", "", "Workspace"],
  ["daemon", "Inspect tasks holding the background service, stop blockers, or switch version", "", "Workspace"],
  ["update", "Check for updates, open Microsoft Store / release link, or install in place", "", "Workspace"],
  ["settings", "Open Settings (models, subscriptions, providers, MCP, skills & more)", "", "Workspace"],
];
const slashBox = el("div", "slash");
slashBox.id = "slash";
slashBox.hidden = true;
slashBox.setAttribute("role", "listbox");
slashBox.setAttribute("aria-label", "Commands");
document.querySelector(".input-box").appendChild(slashBox);
$("input").setAttribute("aria-controls", "slash");
let slashAt = 0, slashItems = [], slashShut = null;
function slashList(typed) {
  const t = typed.toLowerCase();
  const all = SLASH.map(([name, about, hint, group]) => ({ name, about, hint, group, kind: "" }));
  for (const k of S.skills) {
    if (!all.some((c) => c.name === String(k[0]).toLowerCase())) {
      const orig = String(k[2] || "");
      const kind = orig === "command" ? "your command" : orig.startsWith("plugin:") ? "plugin command" : "skill";
      all.push({ name: k[0], about: k[1] || "", hint: "", group: "Skills & custom", kind });
    }
  }
  const starts = all.filter((c) => c.name.toLowerCase().startsWith(t));
  const has = all.filter((c) => !c.name.toLowerCase().startsWith(t) && c.name.toLowerCase().includes(t));
  // What was typed in full comes first, so Enter sends it.
  if (t) starts.sort((a, b) => (b.name.toLowerCase() === t) - (a.name.toLowerCase() === t));
  return [...starts, ...has].slice(0, 40);
}
function closeSlash() {
  if (slashBox.hidden) return;
  slashBox.hidden = true;
  $("input").removeAttribute("aria-activedescendant");
}
function drawSlash() {
  const input = $("input");
  const m = document.activeElement === input ? input.value.match(/^\/([\w-]*)$/) : null;
  if (!m || slashShut === input.value) return closeSlash();
  slashShut = null;
  slashItems = slashList(m[1]);
  if (!slashItems.length) return closeSlash();
  slashAt = Math.max(0, Math.min(slashAt, slashItems.length - 1));
  slashBox.textContent = "";
  let lastGroup = "";
  slashItems.forEach((c, i) => {
    if (c.group && c.group !== lastGroup) {
      lastGroup = c.group;
      slashBox.appendChild(el("div", "slash-group", c.group));
    }
    const row = el("div", "slash-item" + (i === slashAt ? " on" : ""));
    row.id = `slash-${i}`;
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(i === slashAt));
    const n = el("span", "n", `/${c.name}`);
    if (c.hint) n.appendChild(el("span", "hint", ` ${c.hint}`));
    row.append(n, el("span", "d", c.about));
    if (c.kind) row.appendChild(el("span", "slash-kind", c.kind));
    row.title = c.about;
    // The message box keeps the keyboard: a click chooses without taking it away.
    row.addEventListener("mousedown", (e) => { e.preventDefault(); pickSlash(i); });
    slashBox.appendChild(row);
  });
  slashBox.hidden = false;
  input.setAttribute("aria-activedescendant", `slash-${slashAt}`);
  const on = $(`slash-${slashAt}`);
  if (on && on.offsetTop < slashBox.scrollTop) slashBox.scrollTop = on.offsetTop;
  else if (on && on.offsetTop + on.offsetHeight > slashBox.scrollTop + slashBox.clientHeight) slashBox.scrollTop = on.offsetTop + on.offsetHeight - slashBox.clientHeight;
}
function pickSlash(i) {
  const c = slashItems[i];
  if (!c) return;
  const input = $("input");
  input.value = `/${c.name} `;
  closeSlash();
  grow();
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
}
$("input").addEventListener("input", () => { slashAt = 0; drawSlash(); });
$("input").addEventListener("focus", drawSlash);
$("input").addEventListener("blur", closeSlash);
function moveSlash(delta) {
  const n = slashItems.length;
  if (!n) return;
  const prev = $(`slash-${slashAt}`);
  if (prev) { prev.classList.remove("on"); prev.setAttribute("aria-selected", "false"); }
  slashAt = (slashAt + delta + n) % n;
  const on = $(`slash-${slashAt}`);
  if (on) {
    on.classList.add("on");
    on.setAttribute("aria-selected", "true");
    $("input").setAttribute("aria-activedescendant", `slash-${slashAt}`);
    if (on.offsetTop < slashBox.scrollTop) slashBox.scrollTop = on.offsetTop;
    else if (on.offsetTop + on.offsetHeight > slashBox.scrollTop + slashBox.clientHeight) slashBox.scrollTop = on.offsetTop + on.offsetHeight - slashBox.clientHeight;
  }
}
// Before every other key handler, so the arrows move in the list instead of through earlier messages.
window.addEventListener("keydown", (e) => {
  if (slashBox.hidden || e.target !== $("input") || e.isComposing) return;
  const mine = () => { e.preventDefault(); e.stopImmediatePropagation(); };
  if (e.key === "ArrowDown" || e.key === "ArrowUp") { mine(); moveSlash(e.key === "ArrowDown" ? 1 : -1); }
  else if (e.key === "Tab" && !e.shiftKey) { mine(); pickSlash(slashAt); }
  else if (e.key === "Enter" && !e.shiftKey) {
    // A name typed in full is sent as it is; a part of one is completed first.
    const c = slashItems[slashAt];
    if (c && `/${c.name}`.toLowerCase() !== $("input").value.toLowerCase()) { mine(); pickSlash(slashAt); } else closeSlash();
  } else if (e.key === "Escape") { mine(); slashShut = $("input").value; closeSlash(); }
}, true);
// Sending by the button, or by a script, puts the list away as well.
const submitSlash = submit;
submit = function () { closeSlash(); return submitSlash(); };

$("modal").addEventListener("click", (e) => { if (e.target === $("modal")) closeDialog(); });
// Esc closes the dialog, unless the command list was opened over it (Ctrl+K; .palette z-index 80 > #modal 70): that is on
// top, so its own Esc (look.js) goes first and the dialog stays.
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("modal").hidden && !document.querySelector(".palette:not([hidden])")) { e.stopImmediatePropagation(); closeDialog(); } }, true);
