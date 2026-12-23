// Each message starts a fresh run. A chat can retain its selected models and
// settings, without retaining a prompt, attachments or a running task.
"use strict";
window.collaboration = (() => {
  const MAX_MEMBERS = 32;
  const MAX_MINUTES = 5256000;
  const MAX_ROUNDS = 1000000;
  const executions = { single: "Single task", until_complete: "Until completed", continuous: "Continuous 24/7" };
  const durations = [[15, "15m"], [30, "30m"], [60, "1h"], [120, "2h"], [360, "6h"], [720, "12h"], [1440, "24h"]];
  const STORAGE = "lscode:collaboration-presets:v1";
  const CHAT_TEAM = "lscode:chat-team:v1:";
  const teamwork = (strategy) => strategy === "auto" || strategy === "divide";
  const teamSteps = "Helpers share findings, run peer checks and make revisions. Eligible helpers perform final verification. These steps use extra quota.";
  const strategies = {
    auto: ["Auto · Teamwork", "The lead plans each round and handles edits. " + teamSteps],
    independent: ["Independent", "Compare separate answers before the lead checks the evidence."],
    divide: ["Divide the work", "The lead assigns tasks each round. Enable Parallel edits for isolated changes. " + teamSteps],
    review: ["Review", "Challenge assumptions and check the evidence together."],
  };
  const roles = ["", "Researcher", "Reviewer", "Engineer", "Tester"];
  const copy = (value) => JSON.parse(JSON.stringify(value));
  const find = (id) => S.models.find((m) => m.id === id);
  const name = (id) => find(id)?.name || id;
  const levels = (id) => find(id)?.effort_levels || [];
  const lead = () => ({ model: S.state?.model || "", effort: S.state?.effort || null });
  const member = (model, role = "") => ({ model, effort: null, role, assignment: "" });
  const empty = () => ({
    lead: lead(), members: [], strategy: "auto", parallel_edits: false, concurrency: 3,
    execution: "single", rounds: "auto", minutes: 15, budget_usd: null,
    share_history: false, share_workspace: true, share_draft: false, keep: true,
  });
  let draft = null;
  let catalog = null;
  let sessionBudget = null;
  let originalLead = null;
  let running = null;
  let lastSent = null;
  let queued = null;
  let linked = null;
  let scope = null;
  const suspended = new Map();
  const owner = () => JSON.stringify([S.boot?.signedIn ? S.boot?.email : "", S.boot?.team?.id || ""]);
  const sessionKey = () => S.state?.session ? JSON.stringify([owner(), S.state.session, S.cwd]) : null;

  function destination(m) {
    if (!m) return "Unavailable";
    if (m.subscription) return m.subscription;
    if (m.local) return m.local_runtime || "Local";
    if (m.team_provider || m.team_name) return [m.team_name || "Team", m.team_provider].filter(Boolean).join(" / ");
    return m.provider || "LessStrict";
  }
  // Z.AI is API-backed. Other subscription models run via external CLIs.
  const nativeCli = (m) => m?.helper_cli ?? (!!m && (m.subscription || m.id.startsWith("sub:")) && !m.id.startsWith("sub:zai/"));
  const usesCli = (config) => [config.lead, ...config.members].some((p) => nativeCli(find(p.model)));
  const canRead = (m) => m?.helper_reader ?? (!!m?.capabilities?.tools && !nativeCli(m));
  const canEdit = (p) => canRead(find(p.model)) && !["Researcher", "Reviewer"].includes(p.role);
  const planMode = () => S.state?.mode === "plan";
  const assignment = (p) => ((p.role ? p.role + ". " : "") + p.assignment.trim()).trim();
  const price = modelCost;

  function brand(model) {
    const b = modelBrand(find(model) || { id: model });
    const icon = el("span", `m-brand ${b.cls}`, b.glyph);
    icon.setAttribute("aria-hidden", "true");
    return icon;
  }
  function button(label, fn, cls = "btn small", id = "") {
    const b = el("button", cls, label);
    b.type = "button";
    if (id) b.id = id;
    b.addEventListener("click", fn);
    return b;
  }
  function field(label, control) {
    const box = el("label", "collab-field");
    box.append(el("span", "", label), control);
    return box;
  }
  function select(options, value, label, onChange, cls = "") {
    const s = el("select", "field " + cls);
    s.setAttribute("aria-label", label);
    for (const [id, title] of options) s.add(new Option(title, id));
    s.value = value;
    s.addEventListener("change", () => onChange(s.value));
    return s;
  }
  function effortSelect(p, index, onChange) {
    const options = levels(p.model).map((l) => [l.id, l.name || l.id]);
    const missing = p.effort && !options.some(([id]) => p.effort === id);
    if (missing) options.push([p.effort, p.effort + " (unavailable)"]);
    const label = `Thinking effort for ${index ? "helper " + index : "lead"} · ${name(p.model)}`;
    const s = select([["", "Default"], ...options], p.effort || "", label, (v) => {
      p.effort = v || null;
      onChange();
    }, "collab-effort");
    s.disabled = !options.length;
    s.title = s.disabled ? "This model has no adjustable thinking effort" : label;
    return s;
  }

  // Recommendations are computed on this device. No model call is made until Send.
  // Suggest a concrete, editable level only for helpers the user asks us to suggest.
  // LS Code's model catalog lists levels from lightest to heaviest.
  function suggestedEffort(m, config, task, count, role) {
    const choices = levels(m.id);
    if (!choices.length) return null;
    const budget = Math.min(config.budget_usd || Infinity, S.state?.budget_usd || Infinity);
    const inputPrice = Number(m.pricing?.input_per_1m) || 0;
    const outputPrice = Number(m.pricing?.output_per_1m) || 0;
    const allowance = budget * 0.6 / Math.max(count, 1);
    // Compare the price of a modest first pass with its share of the helper budget.
    const firstPass = ((1500 + Math.ceil(task.length / 3)) * inputPrice + 1500 * outputPrice) / 1e6;
    if (allowance < firstPass || config.minutes <= 2) return choices[0].id;
    const complex = task.length > 800 || /\b(architect\w*|race condition|migration|regression|concurren\w*|root cause|trade-?offs|audit|comprehensive|deep research)\b/i.test(task);
    const high = choices.find((l) => l.id === "high");
    const middle = choices.find((l) => l.id === "medium");
    if (complex || (role === "Engineer" && config.parallel_edits)) return (high || choices.at(-1)).id;
    return (middle || choices[Math.floor((choices.length - 1) / 2)]).id;
  }
  function ranked(task, config, query = "") {
    const coding = /\b(bug|fix|code|implement|refactor|debug|build|patch|test|tests|repo|migration|compile|stacktrace|race condition|regression|deadlock)\b/i.test(task);
    const research = /\b(research|sources?|citations?|investigate|compare|evidence|verify|find)\b/i.test(task);
    const pinned = loadPinnedModels();
    const selected = [config.lead, ...config.members];
    const providers = new Set(selected.map((p) => destination(find(p.model))));
    const ids = new Set(selected.map((p) => p.model));
    const search = query.replace(/^model:/, "").toLowerCase();
    return S.models.filter((m) => {
      if (!search) return true;
      return [m.name, m.id, destination(m)].some((s) => (s || "").toLowerCase().includes(search));
    }).map((m) => {
      const reason = m.capabilities?.reasoning || m.effort_levels?.length;
      let score = (pinned.has(m.id) ? 2 : 0) + (reason ? 3 : 0);
      if (!providers.has(destination(m))) score += 3;
      if (ids.has(m.id)) score -= 50;
      if (search && [m.id, m.name].some((x) => (x || "").toLowerCase().startsWith(search))) score += 60;
      if (config.share_workspace && canRead(m)) score += coding || research ? 15 : 5;
      if (research && m.context_length >= 100000) score += 3;
      if (coding && /cod(e|ing)|dev(elop)?/i.test([m.name, m.description].join(" "))) score += 2;
      const role = !canRead(m) || !config.share_workspace ? "Reviewer"
        : coding ? (config.parallel_edits ? "Engineer" : "Tester") : research ? "Researcher" : "Reviewer";
      return { m, score, role };
    }).sort((a, b) => b.score - a.score);
  }
  function mentions(query) {
    if (S.busy || S.goalMode || !S.state?.model) return [];
    const config = draft || empty();
    const matches = ranked($("input").value, config, query);
    const pinned = loadPinnedModels();
    // Keep direct name matches first, then surface favorites before other suggestions.
    const priority = ({ m }) => ([m.id, m.name].some((v) => v?.toLowerCase() === query) ? 2 : 0) + Number(pinned.has(m.id));
    matches.sort((a, b) => priority(b) - priority(a));
    const limit = query ? 12 : Math.max(2, Math.min(5, pinned.size));
    const items = matches.slice(0, limit).map(({ m }) => ({
      model: m.id, pinned: pinned.has(m.id), name: "@" + (m.name || m.id),
      dir: [destination(m), m.id === config.lead.model ? "another instance" : "", nativeCli(m) ? "Native CLI permissions apply" : !canRead(m) ? "no tools" : ""].filter(Boolean).join(" · "),
    }));
    if (!query || matches.length > items.length || /^(models?|collab|presets?)$/.test(query)) {
      items.push({ configure: true, name: "Collaborate…", dir: "All models & presets" });
    }
    return items;
  }
  function saveTeam(config, original = lead()) {
    if (!scope || scope !== sessionKey()) return;
    linked = config && config.keep !== false
      ? { config: freshRun(copy(config)), originalLead: copy(original) } : null;
    try {
      if (linked) localStorage.setItem(CHAT_TEAM + scope, JSON.stringify(linked));
      else localStorage.removeItem(CHAT_TEAM + scope);
    } catch {
      toast("Could not update this chat’s saved models. Check local storage.", 5500);
    }
  }
  function readTeam() {
    try {
      const data = JSON.parse(localStorage.getItem(CHAT_TEAM + scope));
      if (!validConfig(data?.config) || data.config.keep !== true || !data.originalLead) return null;
      return { config: freshRun(data.config), originalLead: data.originalLead };
    } catch { return null; }
  }
  function showTeam() {
    if (!linked || !scope || scope !== sessionKey() || draft || queued || lastSent && !lastSent.accepted) return;
    const config = copy(linked.config);
    const current = lead();
    if (current.model !== linked.originalLead.model || current.effort !== linked.originalLead.effort) config.lead = current;
    start(config);
  }
  function start(config) {
    if (draft && !config) Kept.set("collaboration", null);
    draft = config;
    originalLead = lead();
    remember();
    drawBar();
  }
  function editTeam(config) {
    if (!config || linked) saveTeam(config);
    start(config);
  }
  function addMember(id) {
    if (queued) { toast("Wait for the queued team message to start."); return false; }
    if (!find(id)) { toast("That model is no longer available."); return false; }
    const config = draft || empty();
    if (config.members.length >= MAX_MEMBERS) { toast("Up to 32 helpers can join a turn."); return false; }
    config.members.push(member(id));
    editTeam(config);
    return true;
  }
  function syncLead() {
    if (!$("modal").hidden) {
      $("collab-model")?.refreshCatalog?.();
      $("collab-limits-note")?.refresh?.();
    }
    if (!draft) return;
    const current = lead();
    if (originalLead?.model !== current.model || originalLead?.effort !== current.effort) {
      draft.lead = current;
      originalLead = current;
      remember();
      drawBar();
    } else if (catalog !== S.models || sessionBudget !== S.state?.budget_usd) drawBar();
  }
  function roundLimit(c) {
    if (c.execution === "single") return 1;
    if (c.rounds === "auto" && c.execution === "until_complete") return 8;
    return Number.isInteger(c.rounds) ? c.rounds : null;
  }
  // The interrupted task's deadline keeps counting through review, parked
  // drafts and display restarts. An explicit duration edit starts a new limit.
  function minutesLeft(c) {
    if (c.recoveryExpiresAt === undefined) return c.minutes;
    return Math.max(0, Math.min(c.minutes, Math.floor((c.recoveryExpiresAt - Date.now() / 1000) / 60)));
  }
  function freshRun(config) {
    const { recoveryExpiresAt, ...settings } = config;
    return settings;
  }
  function limitsSummary(c) {
    const count = roundLimit(c);
    const budget = Math.min(c.budget_usd ?? Infinity, S.state?.budget_usd ?? Infinity);
    const minutes = minutesLeft(c);
    const time = durations.find(([value]) => minutes === value)?.[1] || `${minutes} min`;
    return [
      c.execution === "single" ? "" : count ? `Up to ${count} ${count === 1 ? "round" : "rounds"}` : "No round limit",
      minutes === "unlimited" ? "No time limit" : c.recoveryExpiresAt ? time + " left" : time + " total",
      !Number.isFinite(budget) ? "No spending limit"
        : budget === S.state?.budget_usd ? `$${budget} session limit` : `$${budget} total`,
    ].filter(Boolean).join(" · ");
  }
  function drawBar() {
    drawPlaceholder();
    catalog = S.models;
    sessionBudget = S.state?.budget_usd;
    const bar = $("collab-bar");
    bar.replaceChildren();
    bar.hidden = !draft && !queued;
    if (queued && !draft) {
      const count = queued.config.members.length + 1;
      const note = el("span", "collab-info", `Queued for ${count} models · ${queued.typed}`);
      note.title = "The team will start this message after the current turn.";
      note.setAttribute("role", "status");
      bar.append(note);
    }
    if (!draft) return;
    const row = el("div", "collab-chips");
    const configure = button(`${draft.members.length + 1} models`, () => open(), "collab-config", "collab-config");
    configure.title = "Roles, strategy, sharing, limits and presets";
    configure.setAttribute("aria-haspopup", "dialog");
    const clear = button("×", () => { editTeam(null); $("input").focus(); }, "collab-remove", "collab-clear");
    clear.title = "Remove all helpers and use only the lead in this chat";
    clear.setAttribute("aria-label", clear.title);
    [draft.lead, ...draft.members].forEach((p, i) => {
      const chip = el("div", "collab-chip");
      chip.dataset.model = p.model;
      const b = button("", () => open(i), "collab-name");
      b.setAttribute("aria-haspopup", "dialog");
      const label = i ? "@" + name(p.model) : "Lead · " + name(p.model);
      b.append(brand(p.model), el("span", "collab-label", label));
      b.title = [label, destination(find(p.model)), p.role || "", p.assignment].filter(Boolean).join(" · ");
      chip.append(b);
      if (levels(p.model).length) chip.append(effortSelect(p, i, () => {
        remember();
        if (linked) saveTeam(draft, originalLead);
      }));
      if (i) {
        const remove = button("×", () => {
          draft.members.splice(i - 1, 1);
          editTeam(draft.members.length ? draft : null);
          $("input").focus();
        }, "collab-remove");
        remove.setAttribute("aria-label", `Remove helper ${i}, ${name(p.model)}`);
        chip.append(remove);
      }
      row.append(chip);
    });
    const addMore = button("+", () => open(), "collab-more");
    addMore.setAttribute("aria-label", "Add another model");
    row.append(addMore);
    const info = button("", () => open(null, true), "collab-info");
    info.setAttribute("aria-haspopup", "dialog");
    const destinations = [...new Set(draft.members.map((p) => destination(find(p.model))))].join(", ");
    info.textContent = [
      draft.keep === false ? "This message only" : "Team for this chat",
      draft.execution === "single" ? "" : executions[draft.execution],
      limitsSummary(draft),
      strategies[draft.strategy][0],
      draft.share_workspace ? "Project context" : "No project tools from LS Code",
      draft.share_history ? "With chat context" : "",
      draft.share_draft ? (teamwork(draft.strategy) ? "Lead questions and draft for review" : "Lead draft for review") : "",
      draft.parallel_edits ? "Parallel edits" : "",
      destinations, teamwork(draft.strategy) ? "Team checks use extra quota" : "Each model uses quota",
    ].filter(Boolean).join(" · ");
    info.title = info.textContent + ". Review what is shared.";
    bar.append(configure, row, clear, info);
    if (usesCli(draft)) bar.append(el("strong", "collab-cli", "Native CLI permissions apply"));
    row.scrollLeft = row.scrollWidth;
  }

  function needsTeamUpdate(c) {
    return teamwork(c.strategy) && S.state?.collaboration_team === false;
  }
  function limitsConflict(c) {
    if (needsTeamUpdate(c)) return "Teamwork needs the updated background service. Choose Independent or Review, or reopen LS Code Window after active tasks finish.";
    if (minutesLeft(c) === 0 && c.recoveryExpiresAt) {
      return "Less than one minute remains on this recovered task. Choose a new duration to continue.";
    }
    if (S.state?.collaboration_rounds === false &&
        (c.execution !== "single" || c.minutes === "unlimited" || c.minutes > 120 || c.concurrency === "auto" || c.concurrency > 8)) {
      return "These settings need the updated background service. Reopen LS Code Window once the current jobs finish.";
    }
    if (S.state?.repeat && c.execution !== "single") return "Turn off Repeat prompt to run multiple collaboration rounds.";
    return "";
  }
  function invalid(config) {
    if (!config.members.length || config.members.length > MAX_MEMBERS) return "Choose between 1 and 32 helpers.";
    if (!validLimits(config)) return "Review the collaboration limits.";
    const conflict = limitsConflict(config);
    if (conflict) return conflict;
    for (const p of [config.lead, ...config.members]) {
      if (!find(p.model)) return `${p.model || "The selected model"} is unavailable. Choose a connected model.`;
      if (p.effort && !levels(p.model).some((l) => l.id === p.effort)) return `Choose an available effort for ${name(p.model)}.`;
    }
    if (config.members.some((p) => assignment(p).length > 1500)) return "Each role and assignment can use up to 1,500 characters.";
    if (config.parallel_edits && (planMode() || !config.share_workspace || !config.members.some(canEdit))) return "Parallel edits need project access, an editing helper and a mode that allows changes.";
    return "";
  }
  function prepare(text) {
    if (queued || lastSent && !lastSent.accepted) {
      toast(queued ? "A team message is already queued." : "Waiting for the previous collaboration to start.");
      return false;
    }
    if (!draft) return null;
    const reason = S.state?.collaboration === false ? "The background service needs an update. Reopen LS Code Window when the older service is idle."
      : S.goalMode ? "Turn off Goal mode or clear the models to continue."
      : !text ? "Describe the task for the models."
      : /^(!|\/[\w-]+)/.test(text) ? "Use a regular message for collaboration or clear the models to run a command."
      : invalid(draft);
    if (reason) { toast(reason, 5500); return false; }
    const members = draft.members.map((p) => ({ model: p.model, effort: p.effort, assignment: assignment(p) }));
    const { lead: selected, strategy, parallel_edits, concurrency, budget_usd, share_history, share_workspace, share_draft, execution, rounds } = draft;
    const minutes = minutesLeft(draft);
    if (minutes === 0) { toast("Choose a new collaboration duration to continue."); return false; }
    // Older background services can still run a single task with the original settings.
    return { lead: { model: selected.model, effort: selected.effort }, members, strategy, parallel_edits, concurrency,
      minutes, budget_usd, share_history, share_workspace, share_draft, ...(execution === "single" ? {} : { execution, rounds }) };
  }
  function sent(text, typed, attached) {
    const submission = { text, typed, attached, config: draft, originalLead };
    if (S.busy) queued = submission;
    else lastSent = submission;
    start(null);
  }
  function accepted(text) {
    if (lastSent?.text !== text || lastSent.accepted) return;
    lastSent.accepted = true;
    saveTeam(lastSent.config, lastSent.originalLead);
    showTeam();
  }

  function presetKey() {
    // Bind existing device-wide presets to the first profile opening them.
    // New presets have separate storage for each account and team.
    const legacy = STORAGE + ":owner";
    if (localStorage.getItem(STORAGE) && !localStorage.getItem(legacy)) localStorage.setItem(legacy, owner());
    return localStorage.getItem(legacy) === owner() ? STORAGE : STORAGE + ":" + owner();
  }
  function validLimits(c) {
    const within = (n, max) => Number.isInteger(n) && n >= 1 && n <= max;
    return (c.execution === undefined || (typeof c.execution === "string" && Object.hasOwn(executions, c.execution)))
      && (c.rounds === undefined || c.rounds === "auto" || c.rounds === "unlimited" || within(c.rounds, MAX_ROUNDS))
      && (c.concurrency === "auto" || within(c.concurrency, MAX_MEMBERS))
      && (c.minutes === "unlimited" || within(c.minutes, MAX_MINUTES))
      && (c.recoveryExpiresAt === undefined || (Number.isInteger(c.minutes) && within(c.recoveryExpiresAt, Number.MAX_SAFE_INTEGER)))
      && (c.budget_usd === null || (Number.isFinite(c.budget_usd) && c.budget_usd > 0));
  }
  function fromStorage(c) {
    return { execution: "single", rounds: "auto", keep: true, ...c, share_draft: c.share_draft === true };
  }
  function validConfig(c) {
    const participant = (p) => p && typeof p.model === "string" && p.model && (p.effort === null || typeof p.effort === "string");
    return participant(c?.lead) && Array.isArray(c.members) && c.members.length && c.members.length <= MAX_MEMBERS
      && c.members.every((p) => participant(p) && roles.includes(p.role) && typeof p.assignment === "string")
      && typeof c.strategy === "string" && Object.hasOwn(strategies, c.strategy)
      && validLimits(c)
      && ["share_history", "share_workspace", "parallel_edits"].every((k) => typeof c[k] === "boolean");
  }
  function presets() {
    try {
      const data = JSON.parse(localStorage.getItem(presetKey()) || "[]");
      if (!Array.isArray(data)) return [];
      return data.filter((p) => typeof p?.title === "string" && p.title.trim() && validConfig(p.config))
        .map(({ title, config }) => ({ title, config: fromStorage(config) }));
    } catch { return []; }
  }
  function open(focusIndex = null, focusSharing = false, previous = null) {
    closeMenus();
    if (queued) return toast("Wait for the queued team message to start.");
    const openedWith = lead();
    let config = copy(previous || draft || empty());
    if (previous && config.lead.model !== openedWith.model) config.lead = openedWith;
    const editor = el("div", "collab-editor");
    const keep = el("input");
    keep.id = "collab-keep";
    keep.type = "checkbox";
    keep.addEventListener("change", () => { config.keep = keep.checked; });
    const retention = el("label", "collab-check");
    retention.append(keep, el("span", "", "Keep this team for follow-ups in this chat"));
    retention.title = "Saves models, roles, sharing and limits on this device after sending. Each follow-up starts a new run and uses quota.";
    const error = el("div", "collab-error");
    error.setAttribute("role", "alert");
    const fail = (text, field) => {
      error.textContent = text;
      if (field) field.focus();
    };
    const strategy = select(Object.entries(strategies).map(([key, [label]]) => [key, label]), config.strategy, "Strategy", (value) => {
      config.strategy = value;
      if (value !== "divide") config.parallel_edits = false;
      strategyNote.textContent = strategies[value][1];
      updateSharing();
    });
    strategy.id = "collab-strategy";
    const strategyNote = el("p", "collab-note", strategies[config.strategy][1]);
    strategyNote.id = "collab-strategy-note";
    strategy.setAttribute("aria-describedby", strategyNote.id);
    const top = el("div", "collab-line");
    top.append(field("Strategy", strategy), strategyNote);

    const roster = el("div", "collab-roster");
    const choose = el("section", "collab-picker");
    const heading = el("div", "collab-line");
    const count = el("span", "collab-count");
    count.setAttribute("role", "status");
    heading.append(el("strong", "", "Add models"), count);
    const picker = el("div", "model-effort-menu");
    picker.id = "collab-model";
    picker.setAttribute("role", "group");
    picker.setAttribute("aria-label", "Add a collaborator");
    choose.append(heading, picker);
    let findModel, browser, displayedModels, byId;
    const counts = new Map();
    function mark(row, m) {
      const n = counts.get(m.id) || 0;
      const pick = row.querySelector(".m-pick");
      const check = pick.querySelector(".m-check");
      const title = m.name || m.id;
      const repeat = n ? ` · ${n} added` : m.id === config.lead.model ? " · Also your lead" : "";
      row.classList.toggle("on", !!n);
      pick.disabled = config.members.length >= MAX_MEMBERS;
      pick.title = pick.disabled ? "Remove a helper to add another" : `Add ${title}${n ? " again" : ""}${repeat}`;
      pick.setAttribute("aria-label", pick.title + " · " + destination(m));
      check.textContent = n ? String(n) : "+";
    }
    function updatePicks() {
      counts.clear();
      for (const p of config.members) counts.set(p.model, (counts.get(p.model) || 0) + 1);
      const size = config.members.length;
      count.textContent = size === MAX_MEMBERS ? "32 helpers · Limit reached" : `${size} ${size === 1 ? "helper" : "helpers"}`;
      suggest.disabled = size === MAX_MEMBERS;
      for (const row of picker.querySelectorAll(".m-row")) {
        const m = byId.get(row.dataset.model);
        if (m) mark(row, m);
      }
    }
    picker.refreshCatalog = () => {
      if (displayedModels === S.models) return;
      const refocus = picker.contains(document.activeElement);
      displayedModels = S.models;
      byId = new Map(displayedModels.map((m) => [m.id, m]));
      browser = buildModelPicker(picker, {
        onPick: (m) => append(m.id),
        decorate: mark,
        initial: { tab: browser?.activeTab(), query: findModel?.value },
      });
      findModel = browser.find;
      findModel.setAttribute("aria-label", "Find a collaborator model");
      if (refocus) findModel.focus({ preventScroll: true });
    };
    const suggest = button("Suggest helpers", () => {
      const used = new Set([config.lead, ...config.members].map((p) => p.model));
      const task = $("input").value;
      const localOnly = [...used].every(id => id.startsWith("local:"));
      const candidates = ranked(task, config).filter(({ m }) => !used.has(m.id) && (!localOnly || m.id.startsWith("local:")));
      const next = candidates.slice(0, Math.min(2, MAX_MEMBERS - config.members.length));
      if (!next.length) return fail("All available models are already selected. Select a model again to give it another role.", findModel);
      const count = config.members.length + next.length + 1;
      next.forEach(({ m, role }, i) => {
        const candidate = member(m.id, i ? "Reviewer" : role);
        candidate.effort = suggestedEffort(m, config, $("input").value, count, candidate.role);
        config.members.push(candidate);
      });
      drawMembers();
      const disputed = /\b(disagree|conflict|failed|failure|unresolved|regression|missing check|irreversible|migration|data loss)\b/i.test(task);
      suggestion.textContent = disputed
        ? "An independent review may help with this risk. Add further review if findings disagree. Check model prices before sending."
        : "For a routine task the lead can start alone. Add review if a check fails or evidence conflicts. These suggestions are optional.";
    }, "collab-link", "collab-suggest");
    const suggestion = el("div", "collab-note");
    suggestion.setAttribute("role", "status");
    function append(id) {
      if (!id || !find(id)) return fail("Choose an available model.", findModel);
      if (config.members.length >= MAX_MEMBERS) return fail("You have 32 helpers. Remove one to add another.", findModel);
      config.members.push(member(id));
      drawMembers();
      // Keep the picker, search and scroll position stable for adding multiple helpers.
      if (document.activeElement === findModel) findModel.select();
      if (editor.scrollHeight > editor.clientHeight) roster.lastElementChild?.scrollIntoView({ block: "nearest" });
    }
    function drawMembers() {
      error.textContent = "";
      suggestion.textContent = "";
      roster.replaceChildren();
      [config.lead, ...config.members].forEach((p, i) => {
        const m = find(p.model);
        const row = el("div", "collab-member");
        row.dataset.model = p.model;
        row.dataset.member = String(i);
        const who = el("div", "collab-who");
        const meta = el("div");
        meta.append(el("strong", "", name(p.model)), el("small", "", destination(m)));
        who.append(brand(p.model), meta);
        who.title = `${p.model} · ${price(m)}`;
        const effort = field("Effort", effortSelect(p, i, () => { error.textContent = ""; }));
        if (!i) {
          row.append(who, el("span", "collab-lead", "Lead · final answer"), effort);
        } else {
          const role = select(roles.map((v) => [v, v || "Auto"]), p.role, `Role of helper ${i}`, (v) => {
            p.role = v;
            updateSharing();
          }, "collab-role");
          const remove = button("×", () => {
            config.members.splice(i - 1, 1);
            drawMembers();
            (roster.querySelector(`[data-member="${i}"] .collab-remove`) || findModel).focus();
          }, "collab-remove");
          remove.setAttribute("aria-label", `Remove helper ${i}, ${name(p.model)}`);
          const focus = el("input", "field collab-assignment");
          focus.placeholder = "Optional assignment, e.g. check the migration edge cases";
          focus.setAttribute("aria-label", `Assignment for helper ${i}, ${name(p.model)}`);
          focus.value = p.assignment;
          focus.maxLength = 1500;
          focus.addEventListener("input", () => { p.assignment = focus.value; error.textContent = ""; });
          row.append(who, field("Role", role), effort, remove, focus);
        }
        roster.append(row);
      });
      picker.refreshCatalog();
      updatePicks();
      updateSharing();
    }

    const sharing = el("div", "collab-sharing");
    const preview = el("div", "collab-preview");
    const context = el("div", "collab-note");
    const permissions = el("div", "collab-line");
    const checks = {};
    function check(id, key, text) {
      const input = el("input");
      input.type = "checkbox";
      input.id = id;
      input.addEventListener("change", () => { config[key] = input.checked; updateSharing(); });
      checks[key] = input;
      const label = el("label", "collab-check");
      label.append(input, el("span", "", text));
      permissions.append(label);
    }
    check("collab-workspace", "share_workspace", "Share project context");
    check("collab-history", "share_history", "Share recent chat history");
    check("collab-draft", "share_draft", "Share lead draft for review");
    check("collab-parallel", "parallel_edits", "Parallel edits");
    const previewDetails = el("details", "collab-destinations");
    const previewTitle = el("summary", "", "Preview sharing and prices");
    previewDetails.append(previewTitle, preview);
    const warning = el("div", "collab-cli", "Native CLI permissions apply. CLI helpers receive the brief in a temporary folder, with no LS Code tools. They cannot verify live sources.");
    sharing.append(el("strong", "", "What helpers receive"), permissions, warning, context, previewDetails);
    const scopeNote = el("div", "collab-scope");
    scopeNote.setAttribute("role", "status");
    const prepare = button("Prepare source brief", () => {
      previewDetails.open = true;
      const field = $("input");
      const brief = "\nSources and excerpts for helpers\n- ";
      if (!field.value.includes(brief)) field.value += brief;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      editTeam(config);
      closeDialog();
      queueMicrotask(() => field.focus());
    }, "collab-link");
    prepare.title = "Add a space for sources to your unsent task. Check the recipients before sending.";
    function updateSharing() {
      const allow = config.share_workspace && !planMode() && config.members.some(canEdit);
      if (!allow) config.parallel_edits = false;
      if (config.parallel_edits) {
        strategy.value = config.strategy = "divide";
        strategyNote.textContent = strategies.divide[1];
      }
      const coordinated = teamwork(config.strategy);
      checks.share_draft.nextElementSibling.textContent = coordinated ? "Share lead questions and draft" : "Share lead draft for review";
      limitsNote.refresh();
      checks.parallel_edits.disabled = !allow;
      for (const [k, box] of Object.entries(checks)) box.checked = config[k];
      warning.hidden = !usesCli(config);
      const readers = config.share_workspace ? config.members.filter(p => canRead(find(p.model))).length : 0;
      const recipients = config.members.map(p => find(p.model));
      const costs = [...new Set(recipients.map(price))];
      const summary = config.members.length + (config.members.length === 1 ? " helper" : " helpers") +
        " · " + readers + " with LS Code repository tools" +
        (readers ? "" : " · Brief only") + (config.share_workspace ? " · Shared excerpts" : "") +
        (costs.length ? " · " + (costs.length > 2 ? "Mixed rates" : costs.join(" · ")) : "");
      if (scopeNote.textContent !== summary) scopeNote.textContent = summary;
      prepare.hidden = !config.members.length || readers > 0;
      const access = !config.share_workspace ? "LS Code shares no project excerpts and provides no tools to helpers."
        : config.parallel_edits ? "Divide the work lets eligible helpers edit separate Git copies."
         : readers ? "Eligible helpers can read project files." : "Only the lead can inspect repository files.";
      const files = S.attached.length ? " Media goes to the lead. Helpers with project context may see attachment paths." : "";
      context.textContent = [
        "Helpers share the task, assignments and findings.",
        config.share_workspace ? "They receive project rules and permitted @file excerpts. File access requires project context and tool support." : "",
        access,
        config.share_history ? "Up to six recent message excerpts may include project details." : "Chat history stays with the lead.",
        coordinated
          ? config.share_draft ? "Helpers may receive lead questions and the draft. Both can quote earlier messages or project files even when other sharing is off."
            : "The lead can request predefined checks. Its own questions and draft stay private."
          : config.share_draft ? "One helper can check the draft, or up to three in Review. It may quote earlier messages or project files even when other sharing is off."
            : "Reviewers check independent evidence without seeing the draft.",
        !allow && config.share_workspace ? "Parallel edits require tools, an editing role and permission to edit." : "",
      ].filter(Boolean).join(" ") + files;
      preview.replaceChildren();
      preview.append(el("p", "collab-prompt", $("input").value.trim() || "Your task will appear here as you write it."));
      if (S.attached.length) preview.append(el("p", "", (config.share_workspace ? "Attachment paths shared with helpers · " : "Attachments for the lead only · ") + S.attached.map((file) => file.name || file.path).join(", ")));
      [config.lead, ...config.members].forEach((p, i) => {
        const m = find(p.model);
        const access = !i ? "Lead · current conversation" : nativeCli(m) ? "Native CLI permissions apply"
          : !config.share_workspace ? "Brief only · no LS Code tools"
          : !canRead(m) ? "Brief with project context · no LS Code tools"
          : config.parallel_edits && canEdit(p) ? "Isolated edits" : "Read only";
        const line = el("p");
        const scope = [access, i && config.share_history && "Recent chat", i && config.share_draft && coordinated && "Lead questions",
          i && config.share_draft && "Draft for review",
          i && (readers && canRead(m) ? "Investigation and review · scoped reads, web when enabled · no shell" : "All phases · supplied material only · no shell"),
          price(m)].filter(Boolean);
        line.append(el("b", "", `${name(p.model)} → ${destination(m)}`), el("span", "", scope.join(" · ")));
        preview.append(line);
      });
    }

    const limits = el("section", "collab-limits");
    limits.setAttribute("aria-label", "Execution and limits");
    const modes = el("div", "collab-modes");
    const caps = el("div", "collab-caps");
    const limitsNote = el("p", "collab-note");
    limitsNote.id = "collab-limits-note";
    limitsNote.setAttribute("role", "status");
    const runHint = el("p", "collab-note");
    const warningNote = el("p", "collab-note");
    const singleNote = el("p", "collab-note", "Run one round and let the lead give the final answer.");
    const execution = select(Object.entries(executions), config.execution, "Execution mode", (value) => {
      config.execution = value;
      rounds.change();
    });
    execution.id = "collab-execution";
    modes.append(field("Execution mode", execution), singleNote);
    const custom = ["custom", "Custom"];
    const auto = ["auto", "Auto"];
    const unlimited = ["unlimited", "Unlimited"];
    const controls = [];
    // The select owns the setting. An inactive number never supplies a limit.
    function limit(parent, key, id, label, choices, placeholder, max) {
      const wrap = el("div", "collab-limit");
      const menu = select(choices, "", label, change);
      menu.id = id + "-mode";
      const input = el("input", "field");
      input.id = id;
      input.type = "number";
      input.min = max ? 1 : 0;
      if (max) {
        input.max = max;
        input.title = `Enter a whole number from 1 to ${max.toLocaleString()}`;
      }
      input.step = max ? "1" : "any";
      input.required = true;
      input.placeholder = placeholder;
      input.setAttribute("aria-label", "Custom " + placeholder.toLowerCase());
      wrap.append(field(label, menu), input);
      parent.append(wrap);
      function change(userChange) {
        if (userChange && key === "minutes") delete config.recoveryExpiresAt;
        wrap.hidden = menu.disabled = key === "rounds" && config.execution === "single";
        input.hidden = input.disabled = wrap.hidden || menu.value !== "custom";
        if (wrap.hidden) config[key] = "auto";
        else if (!input.disabled) config[key] = input.valueAsNumber;
        else if (menu.value === "unlimited" && key === "budget_usd") config[key] = null;
        else config[key] = /^\d+$/.test(menu.value) ? Number(menu.value) : menu.value;
        error.textContent = "";
        limitsNote.refresh();
      }
      input.addEventListener("input", change);
      function load() {
        const value = config[key] ?? "unlimited";
        menu.value = choices.some(([id]) => id === value) ? value : "custom";
        input.value = Number.isFinite(value) ? value : "";
        change();
      }
      controls.push({ input, load });
      return { change };
    }
    const rounds = limit(modes, "rounds", "collab-rounds", "Collaboration rounds", [auto, custom, unlimited], "Rounds", MAX_ROUNDS);
    limit(caps, "concurrency", "collab-concurrency", "Concurrent models", [auto, custom], "Concurrent models", MAX_MEMBERS);
    limit(caps, "minutes", "collab-minutes", "Collaboration duration", [...durations, ["custom", "Custom (min)"], unlimited], "Minutes", MAX_MINUTES);
    limit(caps, "budget_usd", "collab-budget", "Budget ($)", [custom, unlimited], "Amount in USD");
    limitsNote.refresh = () => {
      const single = config.execution === "single";
      const continuous = config.execution === "continuous";
      singleNote.hidden = !single;
      const valid = validLimits(config);
      const summary = valid ? limitsSummary(config) : "Enter a positive value for each custom limit.";
      if (summary !== limitsNote.textContent) limitsNote.textContent = summary;
      const unbounded = valid && !roundLimit(config) && config.minutes === "unlimited" && !config.budget_usd && !S.state?.budget_usd;
      limitsNote.classList.toggle("unbounded", unbounded);
      warningNote.textContent = limitsConflict(config);
      runHint.textContent = [
        config.recoveryExpiresAt ? "Recovery time keeps counting until you send. Change the duration to set a new limit." : "",
        continuous ? "The team pauses between rounds and repeats until you stop it or it reaches a limit."
          : !single ? "The team checks for completion after each round. It can also stop if blocked or unable to verify progress." : "",
        config.concurrency === "auto" ? "Auto uses as many selected models at once as your account allows."
          : "Extra models wait for a slot. Account limits apply.",
        !single ? "All rounds share one duration and budget." : "",
        config.minutes === "unlimited" ? "" : "The lead can finish its answer after the deadline.",
      ].filter(Boolean).join(" ");
    };
    limits.append(modes, caps, limitsNote, warningNote, runHint,
      el("p", "collab-note", "Each model uses quota. The lower of the run and session budgets applies to tracked costs. Active requests can exceed it. External billing is separate."));
    function valid() {
      for (const { input } of controls) {
        if (!input.checkValidity()) { input.reportValidity(); return false; }
        if (!input.disabled && input.valueAsNumber <= 0) {
          fail("Enter a positive amount or select Unlimited.", input);
          return false;
        }
      }
      if (limitsConflict(config)) { fail(limitsConflict(config), needsTeamUpdate(config) ? strategy : execution); return false; }
      const reason = invalid(config);
      if (reason) { fail(reason, findModel); return false; }
      return true;
    }

    const saved = el("details", "collab-saved");
    saved.id = "collab-presets-section";
    const list = select([], "", "Saved presets", () => {});
    list.id = "collab-presets";
    const title = el("input", "field");
    title.id = "collab-preset-name";
    title.maxLength = 60;
    title.placeholder = "Preset name";
    title.setAttribute("aria-label", "Preset name");
    const status = el("p", "collab-note");
    status.setAttribute("role", "status");
    function updateList(selected) {
      list.replaceChildren();
      for (const { title } of presets()) list.add(new Option(title, title));
      list.disabled = restore.disabled = discard.disabled = !list.length;
      if (!list.length) list.add(new Option("No presets yet", ""));
      if (selected) list.value = selected;
    }
    function writePresets(items, message, selected) {
      try {
        localStorage.setItem(presetKey(), JSON.stringify(items));
        updateList(selected);
        status.textContent = message;
      } catch { fail("Could not save presets on this device. Check local storage."); }
    }
    const save = button("Save preset", () => {
      if (!valid()) return;
      const name = title.value.trim();
      if (!name) return fail("Name the preset first.", title);
      const items = presets();
      if (items.some((p) => p.title === name)) return fail("Choose a different name or delete the old preset first.", title);
      items.push({ title: name, config: freshRun(config) });
      writePresets(items, "Preset saved on this device.", name);
    }, "btn small", "collab-save");
    const restore = button("Restore", () => {
      const item = presets().find((p) => p.title === list.value);
      if (!item) return fail("Choose a saved preset.", list);
      config = item.config;
      if (config.lead.model !== lead().model) config.lead = lead();
      refresh();
      status.textContent = "Preset restored. Review the sharing and edit settings before applying.";
      strategy.focus();
    }, "btn small", "collab-restore");
    const discard = button("Delete", () => {
      writePresets(presets().filter((p) => p.title !== list.value), "Preset removed.");
    }, "btn small", "collab-delete");
    const presetsRow = el("div", "collab-line");
    presetsRow.append(list, restore, discard);
    const saveRow = el("div", "collab-line");
    saveRow.append(title, save);
    saved.append(el("summary", "", "Saved presets"), presetsRow, saveRow,
      el("p", "collab-note", "Stores helpers, assignments and settings on this device. Your current model stays in charge."), status);
    updateList();

    function refresh() {
      keep.checked = config.keep !== false;
      strategy.value = config.strategy;
      strategyNote.textContent = strategies[config.strategy][1];
      execution.value = config.execution;
      for (const control of controls) control.load();
      drawMembers();
    }
    const tools = el("div", "collab-line");
    tools.append(el("strong", "", "Models"), suggest);
    editor.append(top, retention, tools, roster, suggestion, sharing, limits, saved);
    refresh();
    dialog("Collaborate", (body) => body.append(choose, editor), [["Apply", "primary", () => {
      // Another surface may have changed this conversation's model while the
      // modal was open. Only retain the per-turn override for the same lead.
      const current = lead();
      if (current.model !== openedWith.model || current.effort !== openedWith.effort) config.lead = current;
      if (!valid()) return;
      editTeam(config);
      closeDialog();
      queueMicrotask(() => $("input").focus());
    }]]);
    const shortcuts = el("div", "collab-links");
    shortcuts.append(
      button("Limits", () => {
        execution.focus();
        limits.scrollIntoView({ block: "nearest" });
      }, "collab-link"),
      button("Presets", () => {
        saved.open = true;
        (list.disabled ? title : list).focus();
        saved.scrollIntoView({ block: "nearest" });
      }, "collab-link"),
    );
    $("modal-actions").prepend(error, scopeNote, shortcuts);
    shortcuts.append(prepare);
    if (focusSharing) {
      previewDetails.open = true;
      previewTitle.focus();
    } else if (focusIndex !== null) {
      const selector = `[data-member="${focusIndex}"]`;
      (roster.querySelector(selector + " .collab-role") || roster.querySelector(selector + " .collab-effort:not(:disabled)") || strategy).focus();
    } else findModel.focus();
  }

  // One card per run, one stable row per member. A repeated model ID can have
  // different assignments and controls, so it is deliberately not the row key.
  const stages = {
    planning: "Planning", queued: "Queued", working: "Working", question: "Question",
    exchange: "Sharing", discussing: "Peer check", revising: "Revising", checking: "Lead check", ready: "Available",
    reviewing: "Reviewing", done: "Done", stopped: "Stopped", failed: "Failed",
    integrating: "Integrating", waiting: "Waiting", finished: "Finished",
  };
  const ended = (stage) => ["done", "stopped", "failed", "finished"].includes(stage);
  // A report can close a specific exchange while leaving the helper available
  // for another question, a revision or the lead's final check.
  const reported = (stage) => stage === "ready" || ended(stage);
  function activity(run, fallback) {
    const lead = run.members.get(0);
    if (lead?.row.dataset.stage === "waiting") return "Waiting · " + lead.summary.textContent;
    const helpers = [...run.members.values()].filter((p) => p.index);
    if (!helpers.length) return fallback;
    if (!teamwork(run.strategy)) {
      const done = helpers.filter((p) => ended(p.row.dataset.stage)).length;
      return `${done} of ${helpers.length} ${helpers.length === 1 ? "helper" : "helpers"} finished`;
    }
    const counts = new Map();
    for (const p of helpers) {
      const stage = p.row.dataset.stage;
      counts.set(stage, (counts.get(stage) || 0) + 1);
    }
    const parts = [];
    if (["integrating", "checking", "reviewing", "discussing", "revising"].includes(lead?.row.dataset.stage)) parts.push(lead.stage.textContent);
    for (const [stage, count] of counts) {
      const label = stage === "discussing" ? (count === 1 ? "peer check" : "peer checks")
        : stage === "checking" ? (count === 1 ? "lead check" : "lead checks")
        : stages[stage]?.toLowerCase();
      if (label) parts.push(`${count} ${label}`);
    }
    return parts.join(" · ") || fallback;
  }
  // Reconnecting can replay a final lead snapshot followed by older helper
  // snapshots. A closed run may never take over another run's Stop controls.
  const closedRuns = new Set();
  function createRun(id) {
    const box = el("section", "collab-run");
    box.setAttribute("aria-label", "Model collaboration");
    box.dataset.run = id;
    const panel = el("details", "collab-panel");
    panel.open = !S.replaying;
    const heading = el("summary", "collab-summary");
    const title = el("strong");
    const tally = el("span");
    tally.setAttribute("role", "status");
    const usage = el("span", "collab-usage-summary");
    usage.hidden = true;
    usage.title = "Tracked costs across all rounds. External billing is separate.";
    heading.append(title, tally, usage);
    const list = el("div", "collab-participants");
    const exchanges = el("details", "collab-exchanges");
    exchanges.hidden = true;
    exchanges.append(el("summary", "", "Team discussion"));
    const actions = el("div", "collab-actions");
    const finish = button("Finish with results", () => {
      if (running?.actions !== actions) return;
      post({ t: "cmd", cmd: { CollabControl: { run: id, member: null } } });
      for (const p of running.members.values()) p.cancel.hidden = true;
      finish.disabled = true;
      finish.textContent = "Finishing…";
    }, "btn small collab-finish");
    finish.title = "Stop outstanding helpers and future rounds. Let the lead use completed results.";
    const cancel = button("Stop all", () => {
      if (running?.actions !== actions) return;
      stop();
      for (const p of running.members.values()) p.cancel.hidden = true;
      cancel.disabled = true;
      cancel.textContent = "Stopping…";
      finish.disabled = true;
    }, "btn small collab-stop-all");
    actions.append(finish, cancel);
    panel.append(heading, list, exchanges);
    box.append(panel, actions);
    add(box);
    const config = lastSent?.config ? freshRun(lastSent.config) : null;
    lastSent = null;
    const navigation = el("div", "collab-navigation");
    const view = button("", () => {
      if (running?.view !== view) return;
      viewTeamInChat(box);
      panel.open = true;
      heading.focus({ preventScroll: true });
      heading.scrollIntoView({ block: "start" });
    }, "collab-link", "collab-view-team");
    panel.id = "collab-team-" + id;
    view.setAttribute("aria-controls", panel.id);
    navigation.append(view);
    return { id, box, title, list, tally, usage, navigation, view, actions, finish, exchanges, config, members: new Map(), round: 0 };
  }
  function showLimits(run, ev) {
    if (Number.isFinite(ev?.spent_usd)) {
      // Reattached sessions replay the latest event per participant, which
      // can include older amounts and countdowns from the same round.
      run.spent = Math.max(run.spent || 0, ev.spent_usd);
      const spent = Number(run.spent.toFixed(4)) || run.spent;
      run.cost = Number.isFinite(ev.budget_usd) ? `$${spent} tracked of $${ev.budget_usd}` : `$${spent} tracked · No spending limit`;
    }
    if (ev && Object.hasOwn(ev, "seconds_left")) {
      const ms = Number.isFinite(ev.deadline_ms) ? ev.deadline_ms - Date.now() : ev.seconds_left * 1000;
      // A legacy service reports seconds relative to each snapshot. A stale
      // helper can shorten neither the clock's elapsed time nor an expired run.
      if (Number.isFinite(ev.seconds_left)) run.deadline = Math.min(run.deadline ?? Infinity, performance.now() + ms);
      else if (run.deadline === undefined) run.deadline = null;
    }
    clearTimeout(run.tick);
    const active = running === run;
    const left = active && run.deadline != null ? Math.ceil((run.deadline - performance.now()) / 1000) : 0;
    let time = "";
    if (active && run.deadline === null) time = "No time limit";
    else if (active && run.deadline != null) {
      const minutes = Math.floor(left / 60);
      const hours = Math.floor(minutes / 60);
      const parts = [hours && hours + "h", minutes % 60 && minutes % 60 + "m", !minutes && left + "s"];
      time = left > 0 ? parts.filter(Boolean).join(" ") + " left" : "Collaboration deadline reached";
      if (left > 0) run.tick = setTimeout(() => showLimits(run), 1000);
    }
    const line = [run.cost, time].filter(Boolean).join(" · ");
    if (run.usage.textContent !== line) run.usage.textContent = run.view.title = line;
    run.usage.hidden = !line;
  }
  function createParticipant(run, event) {
    const index = event.member;
    const row = el("div", "collab-participant");
    row.dataset.member = String(index);
    const header = el("div", "collab-line");
    const who = el("strong", "", `${index ? index + ". " : "Lead · "}${name(event.model)}`);
    who.title = event.model;
    const effort = el("span", "collab-effort-name", event.effort || "");
    const stage = el("span", "collab-stage");
    const usage = el("span", "collab-usage");
    const cancel = button("Stop", () => {
      if (running !== run || run.finish.disabled) return;
      post({ t: "cmd", cmd: { CollabControl: { run: run.id, member: index } } });
      cancel.disabled = true;
      cancel.textContent = "Stopping…";
      if (reported(row.dataset.stage)) {
        // There may be no new event for a helper stopped between rounds.
        row.dataset.stage = "stopped";
        stage.textContent = stages.stopped;
        stage.title = "";
        cancel.hidden = true;
        run.tally.textContent = activity(run, stages.stopped);
      }
    }, "collab-stop");
    cancel.setAttribute("aria-label", `Stop helper ${index}, ${name(event.model)}`);
    cancel.title = "Stop this helper for the rest of the run";
    header.append(brand(event.model), who, effort, stage, usage, cancel);
    const details = el("details", "collab-details");
    const summary = el("summary");
    const notes = el("div");
    const assignment = el("p", "collab-work");
    details.append(summary, assignment, notes);
    row.append(header, details);
    const next = [...run.list.children].find((x) => Number(x.dataset.member) > index);
    run.list.insertBefore(row, next || null);
    return { index, row, who, stage, usage, cancel, details, summary, notes, assignment };
  }
  // The bar that leads to the team, above the message box, and the class that goes with it (collaboration.css).
  function showNavigation(run, on) {
    if (!on) run.navigation.remove();
    else if (!run.navigation.isConnected) $("collab-bar").before(run.navigation);
    $("main").classList.toggle("team-at-work", on);
  }
  function complete(label) {
    const run = running;
    if (!run) return;
    running = null;
    closedRuns.add(run.id);
    if (closedRuns.size > 64) closedRuns.delete(closedRuns.values().next().value);
    showNavigation(run, false);
    if (viewedTeam === run.box) resumeFollowing();
    showLimits(run);
    let failed = 0, stopped = 0;
    for (const p of run.members.values()) {
      p.cancel.hidden = true;
      if (p.response) p.response.textContent = "No response before the turn ended.";
      if (p.row.dataset.stage === "ready") {
        p.row.dataset.stage = "done";
        p.stage.textContent = stages.done;
        p.stage.title = "";
      } else if (!ended(p.row.dataset.stage)) {
        p.stage.textContent = p.index ? "Stopped" : label;
        p.row.dataset.stage = p.index ? "stopped" : "finished";
        p.summary.textContent = p.index ? "Stopped before reporting" : label;
      }
      if (p.index && p.row.dataset.stage === "failed") failed++;
      if (p.index && p.row.dataset.stage === "stopped") stopped++;
    }
    run.actions.replaceChildren();
    if (run.config) {
      run.actions.append(button("Use these models again", () => open(null, false, run.config), "collab-link collab-again"));
    } else run.actions.hidden = true;
    run.tally.textContent = [label, failed && failed + " failed", stopped && stopped + " stopped"].filter(Boolean).join(" · ");
  }
  function event(ev) {
    if (!ev?.run || (ev.session && ev.session !== S.state?.session)) return;
    if (ev.stage === "recovered") return offerRecovery(ev);
    if (closedRuns.has(ev.run) || !Number.isInteger(ev.member) || ev.member < 0 || ev.member > MAX_MEMBERS) return;
    if (!running || running.id !== ev.run) {
      complete("Ended");
      // The daemon's bounded history can lose TurnStarted while the current
      // participant snapshots still describe an active run.
      if (!S.busy && ev.stage !== "finished") setBusy(true);
      running = createRun(ev.run);
    }
    const run = running;
    const round = ev.round || run.round || 1;
    if (round < run.round) return;
    run.strategy = ev.strategy || run.strategy || run.config?.strategy || "auto";
    showLimits(run, ev);
    const mode = ev.execution || run.config?.execution || "single";
    const multi = mode !== "single";
    const limit = ev.round_limit ?? (run.config ? roundLimit(run.config) : null);
    if (round !== run.round) {
      run.round = round;
      for (const x of run.members.values()) {
        if (x.response) {
          x.response.textContent = "No response before this round ended.";
          x.response = null;
        }
        if (!x.index || x.cancel.disabled || x.row.dataset.stage === "stopped") continue;
        x.row.dataset.stage = "queued";
        x.stage.textContent = stages.queued;
        x.stage.title = "";
        x.summary.textContent = "Waiting for assignment";
        x.assignment.textContent = "";
      }
    }
    const p = run.members.get(ev.member) || createParticipant(run, ev);
    run.members.set(ev.member, p);
    if (ev.member && (ev.stopped === true || p.row.dataset.stage === "stopped" || (p.cancel.disabled && (reported(ev.stage) || ev.stage === "queued")))) {
      ev = { ...ev, stage: "stopped", detail: ev.stage === "stopped" ? ev.detail : "Stopped for the rest of this run." };
    }
    const progress = limit ? `Round ${round} of ${limit}` : `Round ${round}`;
    if (multi || teamwork(run.strategy)) {
      showNavigation(run, true);
      run.view.textContent = multi ? progress + " · View team" : "View team";
      if (!S.replaying && (!ev.member || teamwork(run.strategy)) &&
          ["planning", "working", "discussing", "revising", "waiting", "reviewing", "checking", "integrating"].includes(ev.stage)) {
        setStatus(multi ? `${progress} · ${stages[ev.stage]}` : stages[ev.stage]);
      }
    }
    run.title.textContent = [
      "Model collaboration", strategies[run.strategy]?.[0] || "Auto",
      multi && executions[mode], multi && progress,
    ].filter(Boolean).join(" · ");
    p.row.dataset.stage = ev.stage;
    p.stage.textContent = stages[ev.stage] || ev.stage;
    p.stage.title = ev.stage === "ready" ? "Report submitted. Available for further checks."
      : ev.stage === "checking" ? "Checking a request from the lead" : "";
    p.usage.textContent = [
      ev.tokens ? ev.tokens.toLocaleString() + " tokens" : "",
      Number.isFinite(ev.usd) ? "$" + ev.usd.toFixed(4) : "",
    ].filter(Boolean).join(" · ");
    const moreRounds = multi && (!limit || round < limit);
    p.cancel.hidden = !ev.member || run.finish.disabled || ev.stage === "stopped" || (ended(ev.stage) && (!moreRounds || p.cancel.disabled));
    if (ev.assignment) p.assignment.textContent = ev.assignment;
    // Match replies to the recipient, even when other helpers respond first.
    // Open the first shared finding once. Respect a reader who folds it or
    // scrolls back to inspect an earlier exchange.
    const sharing = (ev.stage === "question" || ev.stage === "exchange") && ev.detail && !p.response;
    const replying = p.response && reported(ev.stage);
    const discussion = run.exchanges;
    const track = (sharing || replying) && (discussion.hidden ||
      (discussion.open && discussion.scrollTop + discussion.clientHeight >= discussion.scrollHeight - 16));
    if (sharing) {
      if (discussion.hidden && ev.stage === "exchange" && !S.replaying) discussion.open = true;
      run.exchanges.hidden = false;
      p.response = el("p", "collab-response", "Waiting for " + name(ev.model) + "…");
      const question = ev.detail.replace(/^From #(\d+) to #(\d+):/gm, (full, from, to) => {
        const modelAt = (slot) => run.members.get(Number(slot))?.who.textContent;
        return modelAt(from) && modelAt(to) ? `${modelAt(from)} → ${modelAt(to)}\n` : full;
      });
      run.exchanges.append(el("p", "collab-question", multi ? `Round ${round} · ${question}` : question), p.response);
    } else if (replying) {
      p.response.textContent = `${p.who.textContent} · ${ev.detail || p.stage.textContent}`;
      p.response = null;
    }
    // Bound exchange history on continuous runs. Don't discard an unanswered
    // question just because the rest of a large roster has submitted theirs.
    if (run.exchanges.childElementCount > 41) {
      const pending = new Set([...run.members.values()].map((x) => x.response));
      const pairs = run.exchanges.children;
      for (let i = 2; pairs.length > 41 && i < pairs.length;) {
        if (pending.has(pairs[i])) { i += 2; continue; }
        pairs[i].remove();
        pairs[i - 1].remove();
      }
    }
    if (sharing || replying || (!discussion.hidden && ev.stage === "planning")) {
      const count = (discussion.childElementCount - 1) / 2;
      discussion.firstElementChild.textContent = `Team discussion · ${count} ${count === 1 ? "exchange" : "exchanges"}`;
      if (track && discussion.open) discussion.scrollTop = discussion.scrollHeight;
    }
    const detail = ev.stage === "finished" ? "Lead activity" : ev.detail;
    if (detail && p.summary.textContent !== detail) {
      if (p.summary.textContent && p.summary.textContent !== p.assignment.textContent) {
        p.notes.append(el("p", "", p.summary.textContent));
        if (p.notes.childElementCount > 20) p.notes.firstChild.remove();
      }
      p.summary.textContent = detail;
    }
    p.details.hidden = !p.summary.textContent && !p.assignment.textContent;
    if (!p.summary.textContent) p.summary.textContent = "Assignment";
    const tally = activity(run, p.stage.textContent);
    if (run.tally.textContent !== tally) run.tally.textContent = tally;
    if (!ev.member && ev.stage === "finished") complete(ev.detail || "Finished");
    follow();
  }
  // An interrupted run is only an offer to recover the user's draft. Recheck
  // ownership, time and composer contents at the actual click, never auto-send.
  let recovery = null;
  function dismissRecovery() {
    recovery?.remove();
    recovery = null;
  }
  function offerRecovery(ev) {
    const key = sessionKey();
    if (!key || ev.session !== S.state.session || !ev.config || !Array.isArray(ev.config.members)) return;
    const { text, ...wire } = ev.config;
    if (typeof text !== "string" || !text.trim()) return;
    const config = fromStorage(wire);
    config.members = wire.members.map((m) => {
      const task = typeof m?.assignment === "string" ? m.assignment : "";
      const role = roles.find((r) => r && (task === r + "." || task.startsWith(r + ". "))) || "";
      return { ...m, role, assignment: role ? task.slice(role.length + 1).trim() : task };
    });
    if (config.minutes === "unlimited") {
      if (ev.expires_at !== null) return;
    } else {
      if (!Number.isSafeInteger(ev.expires_at)) return;
      config.recoveryExpiresAt = ev.expires_at;
    }
    if (!validConfig(config) || minutesLeft(config) === 0) return;
    dismissRecovery();
    const box = el("section", "collab-run collab-recovery");
    recovery = box;
    const actions = el("div", "collab-actions");
    const restoreDraft = button("Restore draft", () => {
      if (recovery !== box || key !== sessionKey()) return;
      if (S.busy || lastSent) return toast("Wait for this task to finish before restoring a draft.");
      if ((draft && !linked) || $("input").value || S.attached.length) return toast("Clear or send the current draft first.");
      if (config.lead.model !== lead().model) return toast(`Select ${name(config.lead.model)} as the chat model to restore this team.`);
      config.minutes = minutesLeft(config);
      // Remaining limits belong only to this interrupted run.
      config.keep = false;
      dismissRecovery();
      if (config.minutes === 0) return toast("The collaboration deadline has passed.");
      restore({ config, typed: text, originalLead: lead(), attached: [] });
      open(null, true);
    }, "btn small collab-recover");
    actions.append(restoreDraft, button("Dismiss", dismissRecovery, "collab-link collab-dismiss"));
    box.append(el("strong", "", "Interrupted collaboration"), el("p", "", ev.detail || "Restore your task and the remaining team limits."),
      el("p", "collab-note", "Review the settings and reattach any files before sending."), actions);
    add(box);
    follow();
  }
  function restore(saved) {
    const current = lead();
    if (saved.config) {
      if (current.model !== saved.originalLead?.model || current.effort !== saved.originalLead?.effort) saved.config.lead = current;
      saved.config = fromStorage(saved.config);
    }
    S.attached = saved.attached;
    $("input").value = saved.typed;
    clearTimeout(Kept.timer);
    Kept.set("draft", saved.typed);
    start(saved.config);
    drawAttached();
    grow();
  }
  function turnFinished(status) {
    // A queued Collaborate is a separate engine command. Its UserMessage
    // arrives only after the active turn has finished and validation succeeds.
    const next = queued;
    queued = null;
    // A remote model switch or catalog refresh may invalidate a roster between
    // Send and validation. Never overwrite something the user has since typed.
    if (status === "Failed" && lastSent && !lastSent.accepted && !draft && !$("input").value && !S.attached.length) {
      restore(lastSent);
    }
    lastSent = status === "Cancelled" ? null : next;
    complete(status === "Cancelled" ? "Stopped" : status || "Finished");
    if (next && status === "Cancelled" && !draft && !$("input").value && !S.attached.length) restore(next);
    if (next) drawBar();
    showTeam();
  }
  // The text, roster and files of an unsent turn travel together. Keep parked
  // drafts only in this window, keyed by conversation, account, team and project.
  function remember() {
    if (draft && scope) Kept.set("collaboration", { scope, config: draft, originalLead, attached: S.attached });
  }
  function recover(kept) {
    const saved = kept.collaboration;
    if (!saved?.scope || !validConfig(saved.config) || !Array.isArray(saved.attached)) return false;
    suspended.set(saved.scope, { ...saved, typed: kept.draft || "" });
    sessionChanged();
    return true;
  }
  function sessionChanged() {
    const next = sessionKey();
    if (scope && scope !== next) reset();
    const changed = scope !== next;
    scope = next;
    if (!scope) return;
    if (changed) linked = readTeam();
    if (draft || $("input").value || S.attached.length) return;
    if (suspended.has(scope)) {
      restore(suspended.get(scope));
      suspended.delete(scope);
    } else if (changed) showTeam();
  }
  function reset() {
    dismissRecovery();
    window.closeStudioMention?.();
    if (!$("modal").hidden && $("modal-body").querySelector(".collab-editor")) closeDialog();
    // If a collaboration is parked, also preserve an ordinary draft typed in
    // another chat before bringing the parked roster and its matching text back.
    if (scope && (draft || (suspended.size && ($("input").value || S.attached.length)))) {
      suspended.set(scope, { config: draft, originalLead, attached: S.attached, typed: $("input").value });
      if (suspended.size > 24) suspended.delete(suspended.keys().next().value);
      clearTimeout(Kept.timer);
      Kept.set("draft", "");
      $("input").value = "";
      S.attached = [];
      drawAttached();
      grow();
    }
    queued = null;
    linked = null;
    start(null);
    scope = null;
    if (running) {
      running.config = null;
      complete("Session changed");
    }
    closedRuns.clear();
    // A team switch can keep the same chat feed on screen.
    for (const button of $("feed").querySelectorAll(".collab-again")) button.remove();
    lastSent = null;
  }
  $("tools-collaborate").addEventListener("click", () => open());
  return { mentions, add: addMember, open: () => open(), syncLead, prepare, sent, accepted, event, turnFinished,
    hasTeam: () => !!draft, hasQueued: () => !!queued,
    reset, sessionChanged, remember, recover, dismissRecovery };
})();
