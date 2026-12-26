// Channels Command Hub: WhatsApp QR Scan & Pairing Code, Telegram, Discord, Slack, Matrix,
// Mattermost, Signal, Webhooks (Teams, Google Chat, Slack, Discord, ntfy, JSON), Outbound AI
// Contact Firewall, Pairing Approvals, and Activity Audit Log.

(function () {
  const CH_ICONS = {
    hub: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H6.5L3 14v-2.5h-.5a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1z"/><circle cx="5.5" cy="7.5" r=".7" fill="currentColor"/><circle cx="8" cy="7.5" r=".7" fill="currentColor"/><circle cx="10.5" cy="7.5" r=".7" fill="currentColor"/></svg>',
    back: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M10 3.5L5.5 8 10 12.5"/></svg>',
    menu: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2" y="2.5" width="12" height="11" rx="1.5"/><path d="M6 2.5v11"/></svg>',
    refresh: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.5-3.5L13 6"/><path d="M13 2.8V6H9.8"/></svg>',
    wa: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2a6 6 0 0 0-5.15 9.08L2 14l3.02-.8A6 6 0 1 0 8 2z"/><path d="M6.1 5.7c-.2.5-.1 1.4.8 2.4.9.9 1.9 1.4 2.6 1.2.4-.1.7-.4.8-.7l-.9-.5-.4.3c-.4-.1-1-.6-1.4-1-.3-.4-.6-.9-.6-1.2l.3-.4-.5-.9c-.3 0-.6.3-.7.8z"/></svg>',
    tg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M14 2.5L2 7.2l4.1 1.5L11.5 5 7.7 9.5l3.8 3.2L14 2.5z"/><path d="M7.7 9.5l-.4 3.2 1.8-1.8"/></svg>',
    dc: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 4.2A10 10 0 0 1 6 3.3l.4.8a8.5 8.5 0 0 1 3.2 0l.4-.8a10 10 0 0 1 2.8.9c1.2 2 1.6 4.1 1.4 6.4a9.5 9.5 0 0 1-3.1 1.6l-.7-1.1c.6-.2 1.1-.5 1.6-.8m-9.2 0c.5.3 1 .6 1.6.8l-.7 1.1a9.5 9.5 0 0 1-3.1-1.6c-.2-2.3.2-4.4 1.4-6.4z"/><circle cx="6.1" cy="8.2" r="1" fill="currentColor"/><circle cx="9.9" cy="8.2" r="1" fill="currentColor"/></svg>',
    sl: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 2.5v4m4-4v4M6 9.5v4m4-4v4M2.5 6h4m3 0h4M2.5 10h4m3 0h4"/></svg>',
    mx: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 2.5H2.5v11H4M12 2.5h1.5v11H12M5.5 10.5V5.5l2.5 3 2.5-3v5"/></svg>',
    mm: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.5"/><path d="M10.2 3.2L8 8.3l1.7 1.7"/></svg>',
    sg: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5" stroke-dasharray="2.5 2"/><path d="M5.5 8a2.5 2.5 0 1 1 2.5 2.5H5.5V8z"/></svg>',
    tm: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.2" y="4.2" width="7.2" height="7.6" rx="1.4"/><path d="M4.2 6.4h3.2M5.8 6.4v3.4"/><circle cx="11.8" cy="5.5" r="1.5"/><path d="M10.4 11.8h2.6a1.1 1.1 0 0 0 1.1-1.1V9.3a1.5 1.5 0 0 0-1.5-1.5h-1.8"/></svg>',
    gc: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 3.2h8.2a1.3 1.3 0 0 1 1.3 1.3v4.8a1.3 1.3 0 0 1-1.3 1.3H6.4L3.5 13v-2.4H3a1.3 1.3 0 0 1-1.3-1.3V4.5A1.3 1.3 0 0 1 3 3.2z"/><path d="M6.2 6.8h4.2M6.2 8.7h2.7"/></svg>',
    ir: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6.2 2.8L4.6 13.2M11.4 2.8L9.8 13.2M2.8 6h10.4M2.2 10h10.4"/></svg>',
    zl: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 3.6h9l-9 8.8h9"/></svg>',
    wh: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.5a3 3 0 0 1 2.8 4L8 12.5M4.5 11.5a2.5 2.5 0 1 1 2.5-2.5M11.5 11.5a2.5 2.5 0 1 0-2.5-2.5"/></svg>',
    act: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 8h2.5l1.8-4.2 3.4 8.4L11.5 8H14"/></svg>',
    qr: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><path d="M14 14h3v3h-3zM18 18h3v3h-3zM14 20h2M20 14v2"/></svg>',
  };

  const PLATFORMS = [
    { id: "whatsapp", name: "WhatsApp", icon: "wa", cls: "c-wa", tagline: "Scan QR or link with phone number — control exact allowed numbers & groups" },
    { id: "telegram", name: "Telegram", icon: "tg", cls: "c-tg", tagline: "Two-way Telegram bot with inline approval buttons & multi-user allowlists" },
    { id: "discord", name: "Discord", icon: "dc", cls: "c-dc", tagline: "Real-time Gateway bot with interactive buttons for DMs & server channels" },
    { id: "slack", name: "Slack", icon: "sl", cls: "c-sl", tagline: "Socket Mode workspace bot with Block Kit approval buttons & threads" },
    { id: "matrix", name: "Matrix", icon: "mx", cls: "c-mx", tagline: "Open-protocol chat for Element, Synapse, and self-hosted homeservers" },
    { id: "mattermost", name: "Mattermost", icon: "mm", cls: "c-mm", tagline: "Self-hosted team chat with WebSocket listener & threaded replies" },
    { id: "signal", name: "Signal", icon: "sg", cls: "c-sg", tagline: "Private encrypted messaging via local signal-cli-rest-api" },
    { id: "teams", name: "MS Teams", icon: "tm", cls: "c-dc", tagline: "Two-way Microsoft Teams Outgoing Webhook (HMAC) & Adaptive Cards" },
    { id: "gchat", name: "Google Chat", icon: "gc", cls: "c-wa", tagline: "Two-way Google Chat App & Space webhooks for Workspace teams" },
    { id: "irc", name: "IRC", icon: "ir", cls: "c-mx", tagline: "Native TLS/TCP IRCv3 client for Libera.Chat, OFTC, and private servers" },
    { id: "zulip", name: "Zulip", icon: "zl", cls: "c-tg", tagline: "Real-time Zulip event-queue bot with stream/topic threads & DMs" },
  ];

  const Ch = {
    open: false,
    tab: "whatsapp",
    waMode: "qr", // "qr" | "pair_code" | "cloud"
    logFilter: "all",
    data: null,
    timer: null,
    tickTimer: null,
    busyTimer: null,
    lastSig: "",
    lastWaPhase: "",
    drafts: {}, // { [formKey]: { [field]: value } }
    pendingFormKey: "",
    busyAct: "",
    idSeq: 0,
  };

  function nextId(prefix) {
    Ch.idSeq += 1;
    return `ch-${prefix}-${Ch.idSeq}`;
  }

  function draftGet(formKey, field, fallback) {
    const bag = Ch.drafts[formKey];
    if (bag && Object.prototype.hasOwnProperty.call(bag, field)) return bag[field];
    return fallback;
  }

  function draftSet(formKey, field, val) {
    if (!Ch.drafts[formKey]) Ch.drafts[formKey] = {};
    Ch.drafts[formKey][field] = val;
  }

  function clearDraft(formKey) {
    if (formKey && Ch.drafts[formKey]) delete Ch.drafts[formKey];
  }

  function hasDirtyDraft() {
    for (const bag of Object.values(Ch.drafts)) {
      if (!bag) continue;
      for (const v of Object.values(bag)) {
        if (typeof v === "string" && v.trim() !== "") return true;
      }
    }
    return false;
  }

  function bindDraft(control, formKey, field, initialVal) {
    const isCheck = control.type === "checkbox";
    const cur = draftGet(formKey, field, initialVal);
    if (isCheck) control.checked = !!cur;
    else if (cur !== undefined && cur !== null) control.value = String(cur);
    const ev = isCheck || control.tagName === "SELECT" ? "change" : "input";
    control.addEventListener(ev, () => {
      draftSet(formKey, field, isCheck ? control.checked : control.value);
    });
    return control;
  }

  function ask() {
    if (document.hidden || !S.boot || !(S.boot.ready || S.boot.signedIn)) return;
    post({ t: "q", what: "channels" });
  }

  function doAct(what, extra, opts) {
    const o = opts || {};
    if (o.formKey) Ch.pendingFormKey = o.formKey;
    if (o.busyKey) {
      Ch.busyAct = o.busyKey;
      clearTimeout(Ch.busyTimer);
      Ch.busyTimer = setTimeout(() => {
        if (Ch.busyAct === o.busyKey) {
          Ch.busyAct = "";
          syncBusyButtons();
        }
      }, 15000);
      syncBusyButtons();
    }
    post({ t: "do", what, ...(extra || {}) });
    if (what === "wa_start_link" || what === "wa_request_pair_code") {
      setTimeout(ask, 700);
      setTimeout(ask, 1800);
    }
  }

  function syncBusyButtons() {
    const page = $("channels");
    if (!page) return;
    page.querySelectorAll("button[data-busy-key]").forEach((b) => {
      const busy = !!Ch.busyAct && b.dataset.busyKey === Ch.busyAct;
      b.disabled = busy;
      if (busy) {
        if (!b.dataset.origText) b.dataset.origText = b.textContent;
        b.textContent = "Working…";
      } else if (b.dataset.origText) {
        b.textContent = b.dataset.origText;
      }
    });
  }

  function schedulePoll() {
    clearInterval(Ch.timer);
    const waState = Ch.data?.whatsapp?.runtime?.state || "off";
    const linking = ["starting", "installing", "qr_ready", "pair_code_ready", "connecting"].includes(waState);
    const ms = Ch.open ? (linking ? 1500 : 3500) : 30000;
    Ch.timer = setInterval(ask, ms);
  }

  function scheduleClock() {
    clearInterval(Ch.tickTimer);
    if (!Ch.open) return;
    Ch.tickTimer = setInterval(updateCountdowns, 1000);
  }

  function updateCountdowns() {
    const page = $("channels");
    if (!page || !Ch.open || !Ch.data) return;
    const nowSec = Math.floor(Date.now() / 1000);
    // WhatsApp QR rotation countdown (~20s typical Baileys QR window)
    const wr = Ch.data.whatsapp?.runtime || {};
    const exp = Number(wr.qr_expires_at || 0);
    const timerTxt = page.querySelector("#wa-qr-timer-txt");
    const barFill = page.querySelector("#wa-qr-bar-fill");
    const timerWrap = page.querySelector("#wa-qr-timer");
    if (timerWrap && timerTxt && barFill) {
      if (wr.qr_svg && exp > 0) {
        timerWrap.hidden = false;
        const left = Math.max(0, exp - nowSec);
        const pct = Math.max(0, Math.min(100, Math.round((left / 45) * 100)));
        timerTxt.textContent = left > 0 ? `QR refreshes in ${left}s` : "Refreshing QR code…";
        barFill.style.width = `${pct}%`;
        barFill.classList.toggle("low", left <= 6);
      } else {
        timerWrap.hidden = true;
      }
    }
    // Telegram pairing code expiry countdown
    const tgExpEl = page.querySelector("#tg-pair-exp");
    const tgExp = Number(Ch.data.telegram?.pair_expires || 0);
    if (tgExpEl && tgExp > 0) {
      const left = Math.max(0, tgExp - nowSec);
      if (left > 0) {
        const m = Math.floor(left / 60);
        const s = left % 60;
        tgExpEl.textContent = m > 0 ? `Expires in ${m}m ${String(s).padStart(2, "0")}s` : `Expires in ${s}s`;
      } else {
        tgExpEl.textContent = "Code expired — click New Pair Code";
      }
    }
  }

  // Safely injects a static SVG string (our pure-Rust QR code or static icon) using DOMParser.
  function svgNode(svgText) {
    if (!svgText || typeof svgText !== "string") return null;
    try {
      const normalized = svgText.includes("xmlns=")
        ? svgText
        : svgText.replace("<svg", '<svg xmlns="http://www.w3.org/2000/svg"');
      const doc = new DOMParser().parseFromString(normalized, "image/svg+xml");
      const root = doc.documentElement;
      if (root && root.tagName.toLowerCase() === "svg") {
        return document.importNode(root, true);
      }
    } catch {}
    return null;
  }

  function iconSpan(cls, svgText) {
    const sp = el("span", cls);
    const n = svgNode(svgText);
    if (n) sp.append(n);
    return sp;
  }

  function copyText(text, btn, okLabel) {
    if (!text) return;
    const finish = () => {
      if (btn) {
        const prev = btn.dataset.copyOrig || btn.textContent;
        btn.dataset.copyOrig = prev;
        btn.textContent = okLabel || "Copied";
        setTimeout(() => { btn.textContent = prev; }, 1500);
      }
      toast("Copied to clipboard.", 2200);
    };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(finish).catch(() => {
        toast("Select and press Ctrl+C to copy.", 3000, true);
      });
    } else {
      toast("Select and press Ctrl+C to copy.", 3000, true);
    }
  }

  // 2-step inline confirmation button for destructive actions (unlink / disconnect / remove / clear).
  function confirmBtn(label, confirmLabel, cls, onConfirm) {
    const b = el("button", cls, label);
    b.type = "button";
    let armed = false;
    let t = null;
    const reset = () => {
      armed = false;
      clearTimeout(t);
      b.textContent = label;
      b.classList.remove("sure");
    };
    b.addEventListener("click", () => {
      if (!armed) {
        armed = true;
        b.textContent = confirmLabel || `Confirm ${label}?`;
        b.classList.add("sure");
        clearTimeout(t);
        t = setTimeout(reset, 4000);
        return;
      }
      reset();
      onConfirm();
    });
    return b;
  }

  function runtimeOf(id) {
    if (!Ch.data) return { state: "off", detail: "" };
    if (id === "whatsapp") return Ch.data.whatsapp?.runtime || { state: "off", detail: "" };
    return Ch.data[id]?.runtime || { state: "off", detail: "" };
  }

  function statusSummary(id) {
    const rt = runtimeOf(id);
    if (id === "whatsapp") {
      const w = Ch.data?.whatsapp;
      if (!w || !w.enabled) return { dot: "", label: "Not linked" };
      if (rt.state === "connected") return { dot: "on", label: w.linked_phone ? `+${w.linked_phone}` : (w.mode === "cloud_api" ? "Cloud API" : "Connected") };
      if (rt.state === "qr_ready") return { dot: "wait", label: "Scan QR" };
      if (rt.state === "pair_code_ready") return { dot: "wait", label: "Enter code" };
      if (rt.state === "installing") return { dot: "wait", label: "Installing…" };
      if (rt.state === "error") return { dot: "err", label: "Error" };
      return { dot: "wait", label: "Connecting…" };
    }
    if (id === "telegram") {
      const t = Ch.data?.telegram;
      if (!t) return { dot: "", label: "Not set up" };
      if (rt.state === "error") return { dot: "err", label: "Error" };
      if (t.paired) return { dot: "on", label: `@${t.bot}` };
      return { dot: "wait", label: "Pair chat" };
    }
    const c = Ch.data?.[id];
    if (!c) return { dot: "", label: "Not set up" };
    if (rt.state === "connected") return { dot: "on", label: rt.linked_as || "Connected" };
    if (rt.state === "error") return { dot: "err", label: "Error" };
    return { dot: "wait", label: "Connecting…" };
  }

  function drawSidebarButton() {
    const b = $("open-channels");
    if (!b) return;
    const live = Number(Ch.data?.live_count || 0);
    const pending = Number(Ch.data?.pending_count || 0);
    const tail = b.querySelector(".tail");
    if (tail) {
      tail.textContent = "";
      if (pending > 0) {
        const badge = el("span", "badge", String(pending));
        badge.title = `${pending} pending pairing approval${pending === 1 ? "" : "s"}`;
        tail.append(badge);
      } else if (live > 0) {
        const dot = el("span", "live", `${live} live`);
        dot.title = `${live} channel${live === 1 ? "" : "s"} connected`;
        tail.append(dot);
      }
    }
    b.setAttribute("aria-pressed", String(Ch.open));
  }

  function show(on, initialTab) {
    if (on && window.crewPage?.state?.open) {
      window.crewPage.show(false);
    }
    if (on && window.marketplacePage?.state?.open) {
      window.marketplacePage.show(false);
    }
    if (initialTab) Ch.tab = initialTab;
    Ch.open = !!on;
    Kept.set("channels", Ch.open);
    $("main").classList.toggle("channels-open", Ch.open);
    $("channels").hidden = !Ch.open;
    drawSidebarButton();
    schedulePoll();
    scheduleClock();
    if (Ch.open) {
      Ch.lastSig = "";
      render(true);
      ask();
    } else {
      $("input")?.focus();
    }
  }

  // Computes a complete structural signature so background polls never rebuild unchanged DOM.
  function dataSig(d) {
    if (!d) return "";
    const w = d.whatsapp || {};
    const wr = w.runtime || {};
    const topLog = d.log?.[0];
    return JSON.stringify({
      tab: Ch.tab,
      waMode: Ch.waMode,
      logFilter: Ch.logFilter,
      live: d.live_count,
      stt: d.stt,
      health: d.health,
      pending: (d.pending_pairs || []).map((p) => [p.id, p.code]),
      wa: [
        w.configured,
        w.enabled,
        w.mode,
        w.linked_phone,
        w.linked_name,
        w.cloud_phone_id,
        w.has_auth,
        w.self_chat,
        w.read_receipts,
        w.typing_indicator,
        wr.state,
        wr.detail,
        wr.linked_as,
        wr.pair_code,
        wr.qr_expires_at,
        !!wr.qr_svg,
        (wr.qr_raw || "").slice(-12),
        (wr.recent_groups || []).length,
        w.policy,
      ],
      tg: d.telegram,
      dc: d.discord,
      sl: d.slack,
      mx: d.matrix,
      mm: d.mattermost,
      sg: d.signal,
      tm: d.teams,
      gc: d.gchat,
      ir: d.irc,
      zl: d.zulip,
      wh: d.notify,
      logLen: (d.log || []).length,
      logTop: topLog ? [topLog.at, topLog.direction, topLog.peer_id, (topLog.text || "").slice(0, 24)] : null,
    });
  }

  // Surgically updates live QR box, countdown, pairing code, status lines, rail dots & header pills
  // while the user is actively typing or editing a form so focus and drafts are never disturbed.
  function patchLiveNodes() {
    const page = $("channels");
    if (!page || !Ch.data) return;
    const wr = Ch.data.whatsapp?.runtime || {};
    const qrSlot = page.querySelector("#wa-qr-live");
    if (qrSlot && Ch.tab === "whatsapp" && Ch.waMode === "qr") {
      const key = `${wr.state}|${(wr.qr_raw || "").slice(-12)}|${wr.detail || ""}`;
      if (qrSlot.dataset.qrKey !== key) {
        qrSlot.dataset.qrKey = key;
        fillQrBox(qrSlot, wr);
      }
    }
    const stLine = page.querySelector("#wa-status-live");
    if (stLine) {
      const txt = stLine.querySelector(".wa-status-txt") || stLine;
      txt.textContent = wr.detail || "Ready to link.";
      stLine.className = `wa-status-line${wr.state === "connected" ? " ok" : wr.state === "error" ? " err" : ""}`;
    }
    const codeWrap = page.querySelector("#wa-code-wrap");
    const codeVal = page.querySelector("#wa-code-val");
    if (codeWrap && codeVal) {
      const code = wr.pair_code || "";
      if (code) {
        codeVal.textContent = code;
        codeWrap.hidden = false;
      }
    }
    // Patch rail dots/subtitles & header live count pill
    for (const p of PLATFORMS) {
      const btn = page.querySelector(`.ch-nav-btn[data-tab="${p.id}"]`);
      if (!btn) continue;
      const st = statusSummary(p.id);
      const sub = btn.querySelector(".ch-nav-sub");
      const dot = btn.querySelector(".ch-dot");
      if (sub) sub.textContent = st.label;
      if (dot) dot.className = `ch-dot${st.dot ? " " + st.dot : ""}`;
    }
    const livePill = page.querySelector("#ch-live-pill");
    if (livePill) {
      const liveN = Number(Ch.data.live_count || 0);
      livePill.className = `ch-pill${liveN > 0 ? " ok" : ""}`;
      livePill.textContent = "";
      livePill.append(el("i"), document.createTextNode(liveN > 0 ? `${liveN} connected` : "None connected"));
    }
    updateCountdowns();
    syncBusyButtons();
  }

  function fillQrBox(box, wr) {
    box.textContent = "";
    if (wr.qr_svg) {
      box.classList.remove("idle");
      const node = svgNode(wr.qr_svg);
      if (node) box.append(node);
      return;
    }
    box.classList.add("idle");
    const ph = el("div", "wa-qr-placeholder");
    const ico = svgNode(CH_ICONS.qr);
    if (ico) ph.append(ico);
    let msg = "Click Link WhatsApp to generate a live QR code";
    if (wr.state === "installing") msg = "Installing WhatsApp engine (~15s)…";
    else if (wr.state === "starting" || wr.state === "connecting") msg = "Connecting to WhatsApp…";
    else if (wr.state === "error") msg = "Could not load QR — see status message";
    ph.append(el("span", "", msg));
    box.append(ph);
  }

  function updateRailFades(wrap, rail) {
    if (!wrap || !rail) return;
    const max = rail.scrollWidth - rail.clientWidth;
    wrap.classList.toggle("fade-l", max > 4 && rail.scrollLeft > 4);
    wrap.classList.toggle("fade-r", max > 4 && rail.scrollLeft < max - 4);
  }

  function render(force) {
    const page = $("channels");
    if (!page || !Ch.open) return;
    const sig = dataSig(Ch.data);
    if (!force && sig === Ch.lastSig) {
      updateCountdowns();
      return;
    }

    // Never wipe a focused input or an unsaved form draft during background polling —
    // EXCEPT when WhatsApp transitions between major phases (e.g. linking <-> connected),
    // which must swap the hero view immediately.
    const waObj = Ch.data?.whatsapp || {};
    const waRt = waObj.runtime || {};
    const waPhase = !!(waObj.enabled && (waRt.state === "connected" || waObj.mode === "cloud_api"))
      ? "connected"
      : !!(waObj.enabled && waObj.linked_phone && !waRt.qr_svg && waRt.state !== "qr_ready" && waRt.state !== "pair_code_ready" && (waRt.state === "connecting" || waRt.state === "starting"))
        ? "reconnecting"
        : "linking";
    const phaseChanged = Ch.lastWaPhase !== "" && waPhase !== Ch.lastWaPhase;
    const active = document.activeElement;
    const editingInPage = active && page.contains(active) && ["INPUT", "TEXTAREA", "SELECT"].includes(active.tagName);
    if (!force && !phaseChanged && (editingInPage || hasDirtyDraft())) {
      patchLiveNodes();
      return;
    }
    Ch.lastWaPhase = waPhase;

    const prevStage = page.querySelector(".ch-stage");
    const keepScroll = prevStage ? prevStage.scrollTop : 0;
    const prevRail = page.querySelector(".ch-rail");
    const keepRailX = prevRail ? prevRail.scrollLeft : 0;
    const keepRailY = prevRail ? prevRail.scrollTop : 0;
    Ch.lastSig = sig;
    page.textContent = "";

    // Sticky Header
    const head = el("header", "ch-head");
    const left = el("div", "ch-head-left");
    const menuBtn = el("button", "btn small ghost mob-menu");
    menuBtn.type = "button";
    menuBtn.title = "Toggle sidebar";
    menuBtn.setAttribute("aria-label", "Toggle sidebar");
    const menuSvg = svgNode(CH_ICONS.menu);
    if (menuSvg) menuBtn.append(menuSvg);
    menuBtn.addEventListener("click", () => $("side-toggle")?.click());

    const backBtn = el("button", "btn small ghost");
    backBtn.type = "button";
    const backSvg = svgNode(CH_ICONS.back);
    if (backSvg) backBtn.append(backSvg);
    backBtn.append(document.createTextNode("Conversation"));
    backBtn.addEventListener("click", () => show(false));
    left.append(menuBtn, backBtn);

    const center = el("div", "ch-head-center");
    center.append(el("span", "ch-head-title", "Channels"));
    const pills = el("div", "ch-head-pills");
    const liveN = Number(Ch.data?.live_count || 0);
    const livePill = el("span", `ch-pill${liveN > 0 ? " ok" : ""}`);
    livePill.id = "ch-live-pill";
    livePill.append(el("i"), document.createTextNode(liveN > 0 ? `${liveN} connected` : "None connected"));
    pills.append(livePill);
    const stt = Ch.data?.stt;
    if (stt) {
      const sttPill = el("span", `ch-pill${stt.ready ? " ok" : ""}`);
      sttPill.id = "ch-stt-pill";
      sttPill.title = stt.ready
        ? `Voice notes on all two-way channels auto-transcribe using ${stt.label}`
        : "Voice note transcription is off. Connect Groq or OpenAI in Settings → Providers (or install whisper CLI) to auto-transcribe voice notes.";
      sttPill.append(el("i"), document.createTextNode(stt.ready ? `Voice: ${stt.label}` : "Voice STT: Off"));
      pills.append(sttPill);
    }
    const pendN = Number(Ch.data?.pending_count || 0);
    if (pendN > 0) {
      const pp = el("button", "ch-pill warn");
      pp.type = "button";
      pp.append(el("i"), document.createTextNode(`${pendN} pending approval`));
      pp.addEventListener("click", () => { Ch.tab = "activity"; render(true); });
      pills.append(pp);
    }
    center.append(pills);

    const right = el("div", "ch-head-right");
    const refBtn = el("button", "btn small ghost");
    refBtn.type = "button";
    refBtn.title = "Refresh live channel status";
    refBtn.setAttribute("aria-label", "Refresh live channel status");
    const refSvg = svgNode(CH_ICONS.refresh);
    if (refSvg) refBtn.append(refSvg);
    refBtn.append(el("span", "ch-ref-lbl", "Refresh"));
    refBtn.addEventListener("click", () => ask());
    right.append(refBtn);

    head.append(left, center, right);

    // Body: Rail + Stage
    const body = el("div", "ch-body");
    const railWrap = el("div", "ch-rail-wrap");
    const rail = el("nav", "ch-rail");
    rail.setAttribute("aria-label", "Messaging platforms");
    rail.setAttribute("role", "tablist");

    const tabOrder = [];
    const addTab = (id, name, sub, icoCls, iconKey, dotCls, badgeCount) => {
      const activeTab = Ch.tab === id;
      const b = el("button", `ch-nav-btn${activeTab ? " on" : ""}`);
      b.type = "button";
      b.dataset.tab = id;
      b.setAttribute("role", "tab");
      b.setAttribute("aria-selected", String(activeTab));
      b.tabIndex = activeTab ? 0 : -1;
      const meta = el("span", "ch-nav-meta");
      meta.append(el("span", "ch-nav-name", name), el("span", "ch-nav-sub", sub));
      b.append(iconSpan(`ch-nav-ico ${icoCls}`, CH_ICONS[iconKey]), meta);
      if (badgeCount && badgeCount > 0) b.append(el("span", "ch-cnt", String(badgeCount)));
      else if (dotCls !== null) b.append(el("span", `ch-dot${dotCls ? " " + dotCls : ""}`));
      b.addEventListener("click", () => {
        Ch.tab = id;
        render(true);
      });
      tabOrder.push(b);
      rail.append(b);
    };

    rail.append(el("div", "ch-rail-sec", "Messaging Channels"));
    for (const p of PLATFORMS) {
      const st = statusSummary(p.id);
      addTab(p.id, p.name, st.label, p.cls, p.icon, st.dot, 0);
    }

    rail.append(el("div", "ch-rail-sec", "Alerts & Control"));
    const nCount = (Ch.data?.notify || []).length;
    addTab("webhooks", "Webhooks & Alerts", nCount ? `${nCount} configured` : "Teams, GChat, Slack…", "c-wh", "wh", nCount ? "on" : "", 0);
    addTab("activity", "Pairing & Activity", pendN ? `${pendN} awaiting approval` : `${(Ch.data?.log || []).length} events`, "", "act", null, pendN);

    rail.addEventListener("keydown", (e) => {
      if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End"].includes(e.key)) return;
      const idx = tabOrder.findIndex((b) => b.dataset.tab === Ch.tab);
      if (idx < 0) return;
      e.preventDefault();
      let next = idx;
      if (e.key === "ArrowDown" || e.key === "ArrowRight") next = (idx + 1) % tabOrder.length;
      else if (e.key === "ArrowUp" || e.key === "ArrowLeft") next = (idx - 1 + tabOrder.length) % tabOrder.length;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = tabOrder.length - 1;
      Ch.tab = tabOrder[next].dataset.tab;
      render(true);
      page.querySelector(`.ch-nav-btn[data-tab="${Ch.tab}"]`)?.focus();
    });
    rail.addEventListener("scroll", () => updateRailFades(railWrap, rail), { passive: true });
    railWrap.append(rail);

    const stage = el("div", "ch-stage");
    stage.setAttribute("role", "tabpanel");
    const stageIn = el("div", "ch-stage-in");

    if (!Ch.data) {
      stageIn.append(el("div", "ch-empty", "Loading Channels status…"));
    } else {
      const chanPairs = (Ch.data.pending_pairs || []).filter((p) => Ch.tab === "activity" || p.channel === Ch.tab);
      if (chanPairs.length && Ch.tab !== "activity") {
        stageIn.append(buildPendingBanner(chanPairs));
      }

      if (Ch.tab === "whatsapp") buildWhatsAppView(stageIn);
      else if (Ch.tab === "telegram") buildTelegramView(stageIn);
      else if (Ch.tab === "discord") buildDiscordView(stageIn);
      else if (Ch.tab === "slack") buildSlackView(stageIn);
      else if (Ch.tab === "matrix") buildMatrixView(stageIn);
      else if (Ch.tab === "mattermost") buildMattermostView(stageIn);
      else if (Ch.tab === "signal") buildSignalView(stageIn);
      else if (Ch.tab === "teams") buildTeamsView(stageIn);
      else if (Ch.tab === "gchat") buildGChatView(stageIn);
      else if (Ch.tab === "irc") buildIrcView(stageIn);
      else if (Ch.tab === "zulip") buildZulipView(stageIn);
      else if (Ch.tab === "webhooks") buildWebhooksView(stageIn);
      else if (Ch.tab === "activity") buildActivityView(stageIn);
    }

    stage.append(stageIn);
    body.append(railWrap, stage);
    page.append(head, body);

    stage.scrollTop = keepScroll;
    rail.scrollLeft = keepRailX;
    rail.scrollTop = keepRailY;
    const activeTabBtn = rail.querySelector(`.ch-nav-btn[data-tab="${Ch.tab}"]`);
    if (activeTabBtn && force) {
      activeTabBtn.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
    requestAnimationFrame(() => updateRailFades(railWrap, rail));
    updateCountdowns();
    syncBusyButtons();
  }

  function buildPendingBanner(pairs) {
    const box = el("div", "ch-pair-banner");
    box.append(el("h3", "", `${pairs.length} sender${pairs.length === 1 ? "" : "s"} waiting for pairing approval`));
    const list = el("div", "ch-list");
    for (const p of pairs) {
      const row = el("div", "ch-item");
      const info = el("div", "ch-item-info");
      const top = el("div", "ch-item-top");
      top.append(el("span", "ch-item-name", p.sender_name || p.sender_id), el("span", "ch-item-id", p.sender_id), el("span", "ch-mode-tag ask", `Code ${p.code}`));
      info.append(top, el("div", "ch-item-note", `${p.channel} · "${p.preview || ""}" · ${ago(p.at)}`));
      const acts = el("div", "ch-item-acts");
      const ok1 = el("button", "btn small primary", "Approve");
      ok1.type = "button";
      ok1.addEventListener("click", () => doAct("channel_pair_approve", { id: p.id, also_outbound: false }));
      const ok2 = el("button", "btn small", "Approve + Outbound");
      ok2.type = "button";
      ok2.title = "Approve for both inbound chats AND outbound AI messages";
      ok2.addEventListener("click", () => doAct("channel_pair_approve", { id: p.id, also_outbound: true }));
      const no = el("button", "btn small quiet", "Deny");
      no.type = "button";
      no.addEventListener("click", () => doAct("channel_pair_deny", { id: p.id }));
      acts.append(ok1, ok2, no);
      row.append(info, acts);
      list.append(row);
    }
    box.append(list);
    return box;
  }

  function makeHero(p, stateKey, statusLabel, rightBtns) {
    const hero = el("section", "ch-hero");
    const top = el("div", "ch-hero-top");
    const idBox = el("div", "ch-hero-id");
    const ico = iconSpan(`ch-hero-ico ${p.cls}`, CH_ICONS[p.icon]);
    const titles = el("div");
    const h1 = el("h1", "", p.name);
    const bCls = stateKey === "connected" ? " ok" : stateKey === "error" ? " bad" : stateKey && stateKey !== "off" ? " wait" : "";
    const badge = el("span", `ch-badge${bCls}`);
    badge.append(el("i"), document.createTextNode(statusLabel));
    h1.append(badge);
    titles.append(h1, el("p", "ch-hero-sub", p.tagline));
    idBox.append(ico, titles);

    const acts = el("div", "ch-hero-acts");
    for (const btn of rightBtns) acts.append(btn);
    top.append(idBox, acts);
    hero.append(top);
    return hero;
  }

  function appendCapabilitiesStrip(hero, channel) {
    const stt = Ch.data?.stt || { ready: false, label: "Off" };
    const bar = el("div", "ch-cap-bar");
    const chips = el("div", "ch-cap-chips");
    const items = [
      { label: "Photos & Files (15 MB)", on: true },
      { label: stt.ready ? `Voice STT · ${stt.label}` : "Voice STT · Add Groq/OpenAI key", on: !!stt.ready },
      { label: "Follow-up Queue", on: true },
      { label: "Persistent Sessions", on: true },
    ];
    if (channel !== "signal") {
      items.push({ label: "Live Progress Cards", on: true });
    }
    if (channel === "whatsapp" || channel === "telegram" || channel === "discord" || channel === "signal") {
      items.push({ label: "Quoted Replies", on: true });
    }
    if (channel === "telegram") {
      items.push({ label: "Native / Menu", on: true });
    }
    for (const it of items) {
      const sp = el("span", `ch-cap-chip${it.on ? " on" : ""}`);
      sp.append(el("i"), document.createTextNode(it.label));
      chips.append(sp);
    }
    const cmds = el("div", "ch-cap-cmds");
    cmds.append(
      el("span", "ch-cap-lbl", "Chat commands:"),
      el("code", "", "/model"),
      el("code", "", "/effort"),
      el("code", "", "/cd"),
      el("code", "", "/diff"),
      el("code", "", "/resume"),
      el("code", "", "/rename"),
      el("code", "", "/short"),
      el("code", "", "/repeat"),
      el("code", "", "/undo"),
      el("code", "", "/rewind"),
      el("code", "", "/compact"),
      el("code", "", "/crew"),
      el("code", "", "/schedule"),
      el("code", "", "/cost"),
      el("code", "", "/stop"),
      el("code", "", "/help")
    );
    bar.append(chips, cmds);
    hero.append(bar);
  }

  // Reusable modal for sending a custom test message (and optional file) on any connected channel.
  function openSendTestDialog(channel, platformName, policy, opts) {
    const o = opts || {};
    const contacts = policy?.outbound_contacts || [];
    const supportsFiles = [
      "whatsapp",
      "telegram",
      "discord",
      "slack",
      "matrix",
      "mattermost",
      "signal",
    ].includes(channel);
    let targetIn, msgIn, fileIn;
    dialog(`Send test message · ${platformName}`, (body) => {
      const wrap = el("div", "ch-modal-form");
      if (contacts.length || o.selfTarget) {
        const fPick = el("div", "ch-field");
        const pickId = nextId("test-pick");
        const lbl = el("label", "", "Quick pick recipient");
        lbl.htmlFor = pickId;
        const sel = el("select", "ch-sel");
        sel.id = pickId;
        const d0 = document.createElement("option");
        d0.value = "";
        d0.textContent = "Choose an outbound contact or type below…";
        sel.append(d0);
        if (o.selfTarget) {
          const so = document.createElement("option");
          so.value = o.selfTarget;
          so.textContent = o.selfLabel || `Self (${o.selfTarget})`;
          sel.append(so);
        }
        for (const c of contacts) {
          const co = document.createElement("option");
          co.value = c.target;
          co.textContent = c.label ? `${c.label} (${c.target})` : c.target;
          sel.append(co);
        }
        sel.addEventListener("change", () => {
          if (sel.value && targetIn) targetIn.value = sel.value;
        });
        fPick.append(lbl, sel);
        wrap.append(fPick);
      }

      const fTgt = el("div", "ch-field");
      const tgtId = nextId("test-tgt");
      const tLbl = el("label", "", "Recipient target");
      tLbl.htmlFor = tgtId;
      targetIn = el("input", "ch-in");
      targetIn.id = tgtId;
      targetIn.placeholder = o.placeholder || "Phone number, channel ID, or user ID";
      targetIn.value = o.defaultTarget || contacts[0]?.target || o.selfTarget || "";
      fTgt.append(tLbl, targetIn);

      const fMsg = el("div", "ch-field");
      const msgId = nextId("test-msg");
      const mLbl = el("label", "", supportsFiles ? "Message or caption" : "Message");
      mLbl.htmlFor = msgId;
      msgIn = el("textarea", "ch-in");
      msgIn.id = msgId;
      msgIn.value = `Hello from LS Code (${platformName}) — channel test succeeded!`;
      fMsg.append(mLbl, msgIn);

      wrap.append(fTgt, fMsg);

      if (supportsFiles) {
        const fFile = el("div", "ch-field");
        const fileId = nextId("test-file");
        const fLbl = el("label", "", "Attach local file (optional, max 15 MB)");
        fLbl.htmlFor = fileId;
        fileIn = el("input", "ch-in");
        fileIn.id = fileId;
        fileIn.placeholder = "Full path to image, PDF, audio, or code file…";
        fFile.append(fLbl, fileIn);
        wrap.append(fFile);
      }
      body.append(wrap);
    }, [
      ["Send Test", "primary", () => {
        const target = targetIn.value.trim();
        const message = msgIn.value.trim();
        const file = fileIn ? fileIn.value.trim() : "";
        if (!target) {
          toast("Enter a recipient target first.", 3200, true);
          targetIn.focus();
          return;
        }
        if (!message && !file) {
          toast("Enter a message or attach a file path.", 3200, true);
          msgIn.focus();
          return;
        }
        closeDialog();
        const payload = { channel, target, message };
        if (file) payload.file = file;
        doAct("channel_test_send", payload);
      }],
    ]);
  }

  // Reusable modal to update WhatsApp Cloud API credentials without unlinking.
  function openUpdateCloudApiDialog(currentPhoneId) {
    let pidIn, tokIn;
    dialog("Update WhatsApp Business Cloud API", (body) => {
      const wrap = el("div", "ch-modal-form");
      const f1 = el("div", "ch-field");
      const id1 = nextId("cloud-pid");
      const l1 = el("label", "", "Phone Number ID");
      l1.htmlFor = id1;
      pidIn = el("input", "ch-in");
      pidIn.id = id1;
      pidIn.placeholder = "e.g. 109876543210987";
      pidIn.value = currentPhoneId || "";
      f1.append(l1, pidIn);

      const f2 = el("div", "ch-field");
      const id2 = nextId("cloud-tok");
      const l2 = el("label", "", "Permanent Access Token");
      l2.htmlFor = id2;
      tokIn = el("input", "ch-in");
      tokIn.id = id2;
      tokIn.type = "password";
      tokIn.placeholder = "EAAG…";
      f2.append(l2, tokIn);

      wrap.append(f1, f2);
      body.append(wrap);
    }, [
      ["Save Credentials", "primary", () => {
        const phone_id = pidIn.value.trim();
        const token = tokIn.value.trim();
        if (!phone_id || !token) {
          toast("Enter both Phone Number ID and Access Token.", 3500, true);
          (!phone_id ? pidIn : tokIn).focus();
          return;
        }
        closeDialog();
        doAct("wa_cloud_save", { phone_id, token });
      }],
    ]);
  }

  // Reusable modal to edit an existing outbound contact (label, note, mode).
  function openEditContactDialog(channel, contact) {
    let lblIn, noteIn, modeSel;
    dialog(`Edit contact · ${contact.target}`, (body) => {
      const wrap = el("div", "ch-modal-form");
      const f1 = el("div", "ch-field");
      const id1 = nextId("ec-lbl");
      const l1 = el("label", "", "Label");
      l1.htmlFor = id1;
      lblIn = el("input", "ch-in");
      lblIn.id = id1;
      lblIn.placeholder = "e.g. Ops Lead";
      lblIn.value = contact.label || "";
      f1.append(l1, lblIn);

      const f2 = el("div", "ch-field");
      const id2 = nextId("ec-note");
      const l2 = el("label", "", "Note for AI");
      l2.htmlFor = id2;
      noteIn = el("input", "ch-in");
      noteIn.id = id2;
      noteIn.placeholder = "Optional context for the AI";
      noteIn.value = contact.note || "";
      f2.append(l2, noteIn);

      const f3 = el("div", "ch-field");
      const id3 = nextId("ec-mode");
      const l3 = el("label", "", "Send mode");
      l3.htmlFor = id3;
      modeSel = el("select", "ch-sel");
      modeSel.id = id3;
      for (const [mv, ml] of [["ask", "Ask first"], ["auto", "Auto-send (when policy is Allowlist Auto)"]]) {
        const o = document.createElement("option");
        o.value = mv;
        o.textContent = ml;
        o.selected = (contact.mode || "ask") === mv;
        modeSel.append(o);
      }
      f3.append(l3, modeSel);

      wrap.append(f1, f2, f3);
      body.append(wrap);
    }, [
      ["Save Contact", "primary", () => {
        closeDialog();
        doAct("channel_contact_add", {
          channel,
          list: "outbound",
          id: contact.target,
          label: lblIn.value.trim(),
          note: noteIn.value.trim(),
          mode: modeSel.value,
        });
      }],
    ]);
  }

  function appendRuntimeBanner(hero, rt, extraText) {
    if (!rt) return;
    if (rt.state === "error") {
      const box = el("div", "wa-status-line err", rt.detail || "Connection error — check credentials and click Refresh.");
      hero.append(box);
    } else if (rt.state === "connecting" || rt.state === "starting") {
      const box = el("div", "wa-status-line", rt.detail || "Connecting…");
      hero.append(box);
    } else if (extraText) {
      hero.append(el("div", "wa-status-line ok", extraText));
    }
  }

  function addPolicyToggle(toggles, label, checked, channel, key) {
    const l = el("label", "ch-check");
    const c = document.createElement("input");
    c.type = "checkbox";
    c.checked = !!checked;
    c.addEventListener("change", () => doAct("channel_save_policy", { channel, [key]: c.checked }));
    l.append(c, document.createTextNode(label));
    toggles.append(l);
  }

  // ---- 1. WHATSAPP STUDIO ----
  function buildWhatsAppView(into) {
    const p = PLATFORMS[0];
    const wa = Ch.data.whatsapp || {};
    const rt = wa.runtime || { state: "off", detail: "" };
    const connected = !!(wa.enabled && (rt.state === "connected" || wa.mode === "cloud_api"));
    // Only show the Reconnecting bar for an already-linked phone number when no QR/pairing code is active;
    // never hide the QR studio during a fresh link or QR refresh.
    const reconnecting = !connected && !!(wa.enabled && wa.linked_phone && !rt.qr_svg && rt.state !== "qr_ready" && rt.state !== "pair_code_ready" && (rt.state === "connecting" || rt.state === "starting"));

    const rightBtns = [];
    if (connected) {
      if (wa.mode === "qr") {
        const gBtn = el("button", "btn small", "Refresh Groups");
        gBtn.type = "button";
        gBtn.addEventListener("click", () => doAct("wa_list_groups"));
        rightBtns.push(gBtn);
      } else if (wa.mode === "cloud_api") {
        const updBtn = el("button", "btn small", "Update Cloud API");
        updBtn.type = "button";
        updBtn.addEventListener("click", () => openUpdateCloudApiDialog(wa.cloud_phone_id));
        rightBtns.push(updBtn);
      }
      const sendTestBtn = el("button", "btn small", "Send Test…");
      sendTestBtn.type = "button";
      sendTestBtn.addEventListener("click", () => openSendTestDialog("whatsapp", "WhatsApp", wa.policy, {
        placeholder: "+15551234567 or group JID",
        selfTarget: wa.linked_phone ? wa.linked_phone : "",
        selfLabel: wa.linked_phone ? `Myself (+${wa.linked_phone})` : "",
      }));
      rightBtns.push(sendTestBtn);
      rightBtns.push(confirmBtn("Unlink Device", "Confirm Unlink?", "btn small quiet", () => doAct("wa_disconnect")));
    } else if (wa.enabled) {
      rightBtns.push(confirmBtn("Cancel Link", "Confirm Cancel?", "btn small quiet", () => doAct("wa_disconnect")));
    }

    const stLabel = connected
      ? (rt.linked_as || (wa.linked_phone ? `+${wa.linked_phone}` : "Connected"))
      : reconnecting ? "Reconnecting…"
      : rt.state === "qr_ready" ? "Ready to scan"
      : rt.state === "pair_code_ready" ? "Pairing code ready"
      : rt.state === "installing" ? "Installing engine…"
      : rt.state === "connecting" || rt.state === "starting" ? "Connecting…"
      : rt.state === "error" ? "Needs attention"
      : "Not linked";

    const hero = makeHero(p, connected ? "connected" : rt.state, stLabel, rightBtns);

    if (reconnecting) {
      const box = el("div", "wa-status-line");
      box.id = "wa-status-live";
      const txt = el("span", "wa-status-txt", rt.detail || `Reconnecting saved WhatsApp session${wa.linked_phone ? " (+" + wa.linked_phone + ")" : ""}…`);
      const acts = el("div", "ch-row");
      const retry = el("button", "btn small", "Reconnect");
      retry.type = "button";
      retry.addEventListener("click", () => doAct("wa_start_link", { fresh: false }));
      const freshQr = confirmBtn("New QR", "Wipe & New QR?", "btn small quiet", () => {
        Ch.waMode = "qr";
        doAct("wa_start_link", { fresh: true });
      });
      acts.append(retry, freshQr);
      box.append(txt, acts);
      hero.append(box);
    } else if (!connected) {
      const seg = el("div", "ch-seg");
      for (const [m, label] of [["qr", "Scan QR Code"], ["pair_code", "Phone Pairing Code"], ["cloud", "Business Cloud API"]]) {
        const b = el("button", Ch.waMode === m ? "on" : "", label);
        b.type = "button";
        b.addEventListener("click", () => { Ch.waMode = m; render(true); });
        seg.append(b);
      }
      hero.append(seg);

      if (Ch.waMode === "qr") {
        const studio = el("div", "wa-qr-studio");
        const qrCol = el("div", "wa-qr-col");
        const qrBox = el("div", "wa-qr-box");
        qrBox.id = "wa-qr-live";
        fillQrBox(qrBox, rt);

        const timerWrap = el("div", "wa-qr-timer");
        timerWrap.id = "wa-qr-timer";
        timerWrap.hidden = !(rt.qr_svg && rt.qr_expires_at);
        const timerTxt = el("span", "", "");
        timerTxt.id = "wa-qr-timer-txt";
        const bar = el("div", "wa-qr-bar");
        const barFill = el("i");
        barFill.id = "wa-qr-bar-fill";
        bar.append(barFill);
        timerWrap.append(timerTxt, bar);
        qrCol.append(qrBox, timerWrap);

        const steps = el("div", "wa-qr-steps");
        const ol = document.createElement("ol");
        for (const [bold, rest] of [
          ["Open WhatsApp", " on your phone (Android or iPhone)."],
          ["Tap Linked Devices → Link a Device", " (Settings on iPhone, ⋮ menu on Android)."],
          ["Scan the QR code", " on the left. Your session stays strictly local on this PC."],
        ]) {
          const li = document.createElement("li");
          li.append(el("strong", "", bold), document.createTextNode(rest));
          ol.append(li);
        }
        steps.append(ol);

        const stLine = el("div", `wa-status-line${rt.state === "error" ? " err" : ""}`);
        stLine.id = "wa-status-live";
        stLine.append(el("span", "wa-status-txt", rt.detail || (Ch.data.node_version ? `Node.js ${Ch.data.node_version} detected — ready for instant QR scan.` : "Node.js 20+ is needed for QR scan (or use Business Cloud API tab).")));
        steps.append(stLine);

        const btnRow = el("div", "ch-row");
        if (wa.has_auth && !wa.enabled) {
          const reconBtn = el("button", "btn primary", "Reconnect Saved Session");
          reconBtn.type = "button";
          reconBtn.dataset.busyKey = "wa_recon";
          reconBtn.addEventListener("click", () => doAct("wa_start_link", { fresh: false }, { busyKey: "wa_recon" }));
          const freshBtn = el("button", "btn", "Link WhatsApp (New QR)");
          freshBtn.type = "button";
          freshBtn.dataset.busyKey = "wa_qr";
          freshBtn.addEventListener("click", () => doAct("wa_start_link", { fresh: true }, { busyKey: "wa_qr" }));
          btnRow.append(reconBtn, freshBtn);
        } else {
          const linkBtn = el("button", "btn primary", wa.enabled ? "Generate New QR" : "Link WhatsApp (Show QR)");
          linkBtn.type = "button";
          linkBtn.dataset.busyKey = "wa_qr";
          linkBtn.addEventListener("click", () => doAct("wa_start_link", { fresh: true }, { busyKey: "wa_qr" }));
          btnRow.append(linkBtn);
        }
        steps.append(btnRow);
        studio.append(qrCol, steps);
        hero.append(studio);
      } else if (Ch.waMode === "pair_code") {
        const box = el("div", "ch-guide");
        box.append(el("strong", "", "Link without a camera using an 8-digit WhatsApp Pairing Code"));
        const ol = document.createElement("ol");
        for (const t of [
          "Enter your WhatsApp phone number below with country code (no spaces or + needed, e.g. 15551234567).",
          "Click Get 8-Digit Code. Wait a few seconds for WhatsApp to issue the code.",
          "On your phone: WhatsApp → Linked Devices → Link a Device → Link with phone number instead.",
        ]) {
          const li = document.createElement("li");
          li.textContent = t;
          ol.append(li);
        }
        box.append(ol);
        hero.append(box);

        const form = el("form", "ch-row-grow");
        const ph = el("input", "ch-in");
        ph.type = "tel";
        ph.placeholder = "+1 555 123 4567";
        ph.autocomplete = "off";
        ph.setAttribute("aria-label", "WhatsApp phone number with country code");
        bindDraft(ph, "wa_pair", "phone", "");
        const go = el("button", "btn primary", "Get 8-Digit Code");
        go.type = "submit";
        go.dataset.busyKey = "wa_pair";
        form.addEventListener("submit", (e) => {
          e.preventDefault();
          if (!ph.value.trim()) {
            toast("Enter your WhatsApp phone number with country code.", 3500, true);
            ph.focus();
            return;
          }
          doAct("wa_request_pair_code", { phone: ph.value.trim() }, { formKey: "wa_pair", busyKey: "wa_pair" });
        });
        form.append(ph, go);
        hero.append(form);

        const codeWrap = el("div", "wa-code-wrap");
        codeWrap.id = "wa-code-wrap";
        codeWrap.hidden = !rt.pair_code;
        const codeVal = el("span", "wa-code-val", rt.pair_code || "");
        codeVal.id = "wa-code-val";
        const copyCodeBtn = el("button", "btn small", "Copy Code");
        copyCodeBtn.type = "button";
        copyCodeBtn.addEventListener("click", () => copyText(codeVal.textContent.trim(), copyCodeBtn, "Copied!"));
        codeWrap.append(codeVal, copyCodeBtn);
        hero.append(codeWrap);

        const pairHint =
          rt.state === "pair_code_ready" || rt.state === "error" || rt.state === "installing"
            ? rt.detail
            : rt.pair_code
              ? "On your phone: WhatsApp → Linked Devices → Link with phone number instead → enter this code."
              : "Enter your full phone number with country code above and click Get 8-Digit Code.";
        const st = el("div", `wa-status-line${rt.state === "error" ? " err" : ""}`);
        st.id = "wa-status-live";
        st.append(el("span", "wa-status-txt", pairHint));
        hero.append(st);
      } else {
        const box = el("div", "ch-guide");
        box.append(el("strong", "", "WhatsApp Business Cloud API (Meta Graph API v21.0)"));
        box.append(el("p", "ch-card-desc", "Ideal for teams or devices without Node.js. Sends outbound messages via Meta's official Cloud API; token is stored in your OS keychain."));
        hero.append(box);

        const form = el("form", "ch-form");
        const grid = el("div", "ch-grid");
        const f1 = el("div", "ch-field");
        const id1 = nextId("wa-pid");
        const l1 = el("label", "", "Phone Number ID");
        l1.htmlFor = id1;
        const pid = el("input", "ch-in");
        pid.id = id1;
        pid.placeholder = "e.g. 109876543210987";
        bindDraft(pid, "wa_cloud", "phone_id", wa.cloud_phone_id || "");
        f1.append(l1, pid);

        const f2 = el("div", "ch-field");
        const id2 = nextId("wa-tok");
        const l2 = el("label", "", "Permanent Access Token");
        l2.htmlFor = id2;
        const tok = el("input", "ch-in");
        tok.id = id2;
        tok.type = "password";
        tok.placeholder = "EAAG…";
        bindDraft(tok, "wa_cloud", "token", "");
        f2.append(l2, tok);
        grid.append(f1, f2);

        const saveBtn = el("button", "btn primary", "Save Cloud API");
        saveBtn.type = "submit";
        saveBtn.style.alignSelf = "flex-start";
        saveBtn.dataset.busyKey = "wa_cloud";
        form.addEventListener("submit", (e) => {
          e.preventDefault();
          if (!pid.value.trim() || !tok.value.trim()) {
            toast("Enter both Phone Number ID and Access Token.", 3500, true);
            (!pid.value.trim() ? pid : tok).focus();
            return;
          }
          doAct("wa_cloud_save", { phone_id: pid.value.trim(), token: tok.value.trim() }, { formKey: "wa_cloud", busyKey: "wa_cloud" });
        });
        form.append(grid, saveBtn);
        hero.append(form);
      }
    } else {
      // Connected quick toggles (hide Baileys-only switches when using Cloud API)
      const toggles = el("div", "ch-toggles");
      if (wa.mode !== "cloud_api") {
        addPolicyToggle(toggles, "Allow messaging myself (Message Yourself chat)", wa.self_chat, "whatsapp", "self_chat");
        addPolicyToggle(toggles, "Show typing indicator", wa.typing_indicator, "whatsapp", "typing_indicator");
        addPolicyToggle(toggles, "Send read receipts", wa.read_receipts, "whatsapp", "read_receipts");
      }
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", wa.policy?.send_alerts, "whatsapp", "send_alerts");
      hero.append(toggles);
      if (wa.mode !== "cloud_api") {
        appendCapabilitiesStrip(hero, "whatsapp");
      }
    }

    into.append(hero);

    if (wa.configured || wa.enabled) {
      buildOutboundCard(into, "whatsapp", wa.policy || {}, {
        idPlaceholder: "+15551234567 or group",
        idHint: "Phone number with country code (e.g. +15551234567) or WhatsApp group",
        groups: rt.recent_groups || [],
        selfHint: wa.linked_phone ? `Your linked number (+${wa.linked_phone}) is also available as target "self" (auto-sends under Allowlist Auto, asks under Ask first).` : "",
      });
      if (wa.mode !== "cloud_api") {
        buildInboundCard(into, "whatsapp", wa.policy || {}, {
          senderPlaceholder: "+15551234567",
          groupPlaceholder: "1203630...@g.us",
          groups: rt.recent_groups || [],
        });
        buildWorkspaceCard(into, "whatsapp", wa.policy || {});
      }
    }
  }

  // ---- 2. TELEGRAM VIEW ----
  function buildTelegramView(into) {
    const p = PLATFORMS[1];
    const t = Ch.data.telegram;
    const rt = runtimeOf("telegram");
    const btns = [];
    if (t) {
      const openBotBtn = el("button", "btn small", `Open @${t.bot}`);
      openBotBtn.type = "button";
      openBotBtn.addEventListener("click", () => post({ t: "open", url: `https://t.me/${encodeURIComponent(t.bot)}` }));
      const codeBtn = el("button", "btn small", "New Pair Code");
      codeBtn.type = "button";
      codeBtn.addEventListener("click", () => doAct("telegram_code"));
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("telegram", "Telegram", t.policy, {
        placeholder: "Telegram Chat ID (e.g. 123456789)",
        selfTarget: t.chat_id ? String(t.chat_id) : "",
        selfLabel: t.chat_id ? `Paired chat (${t.chat || t.chat_id})` : "",
      }));
      btns.push(openBotBtn, codeBtn, testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("telegram_off")));
    }
    const stKey = !t ? "off" : rt.state === "error" ? "error" : t.paired ? "connected" : "connecting";
    const stLabel = !t ? "Not connected" : rt.state === "error" ? "Needs attention" : t.paired ? `Paired with ${t.chat || "your chat"}` : "Waiting to pair";
    const hero = makeHero(p, stKey, stLabel, btns);

    if (!t) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect your own Telegram Bot in 60 seconds"));
      const ol = document.createElement("ol");
      for (const s of [
        "Open @BotFather in Telegram and send /newbot.",
        "Copy the HTTP API token (looks like 123456789:AAE...) and paste it below.",
        "Send the 6-digit pairing code to your bot to link your private chat.",
      ]) {
        const li = document.createElement("li");
        li.textContent = s;
        ol.append(li);
      }
      guide.append(ol);
      hero.append(guide);

      const form = el("form", "ch-row-grow");
      const inp = el("input", "ch-in");
      inp.type = "password";
      inp.placeholder = "123456789:AAE… (BotFather token)";
      inp.setAttribute("aria-label", "Telegram BotFather token");
      bindDraft(inp, "tg_connect", "token", "");
      const go = el("button", "btn primary", "Connect Telegram");
      go.type = "submit";
      go.dataset.busyKey = "tg_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!inp.value.trim()) {
          toast("Paste your Telegram BotFather token first.", 3500, true);
          inp.focus();
          return;
        }
        doAct("telegram_connect", { token: inp.value.trim() }, { formKey: "tg_connect", busyKey: "tg_connect" });
      });
      form.append(inp, go);
      hero.append(form);
    } else {
      if (rt.state === "error") {
        appendRuntimeBanner(hero, rt);
      } else if (t.paired) {
        hero.append(el("div", "wa-status-line ok", `Bot @${t.bot} · Primary chat: ${t.chat || t.chat_id} · ${rt.detail || "Listening"}`));
      } else if (t.code) {
        const pairBar = el("div", "wa-status-line");
        const leftTxt = el("span", "", `Open @${t.bot} in Telegram and send:`);
        const pill = el("span", "ch-copy-pill");
        const cmd = `/pair ${t.code}`;
        pill.append(el("code", "", cmd));
        const cp = el("button", "btn small", "Copy");
        cp.type = "button";
        cp.addEventListener("click", () => copyText(cmd, cp, "Copied!"));
        pill.append(cp);
        const expSpan = el("span", "hint", "");
        expSpan.id = "tg-pair-exp";
        pairBar.append(leftTxt, pill, expSpan);
        hero.append(pairBar);
      } else {
        hero.append(el("div", "wa-status-line", `Bot @${t.bot} connected. Click "New Pair Code" above to pair a chat.`));
      }

      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", t.policy?.send_alerts, "telegram", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "telegram");
    }
    into.append(hero);

    if (t) {
      buildOutboundCard(into, "telegram", t.policy || {}, {
        idPlaceholder: "Telegram Chat ID (e.g. 123456789 or -100123456)",
        idHint: "Numeric user or group chat ID",
        selfHint: t.chat_id ? `Your paired chat (${t.chat_id}) is also available as target "self" (auto-sends under Allowlist Auto, asks under Ask first).` : "",
      });
      buildInboundCard(into, "telegram", t.policy || {}, {
        senderPlaceholder: "Telegram User ID (e.g. 123456789)",
        groupPlaceholder: "Group Chat ID (e.g. -100123456789)",
      });
      buildWorkspaceCard(into, "telegram", t.policy || {}, t.folder);
    }
  }

  // ---- 3. DISCORD VIEW ----
  function buildDiscordView(into) {
    const p = PLATFORMS[2];
    const d = Ch.data.discord;
    const rt = runtimeOf("discord");
    const btns = [];
    if (d) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("discord", "Discord", d.policy, { placeholder: "Channel ID or user:<user_id>" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("discord_off")));
    }
    const hero = makeHero(p, d ? rt.state || "connected" : "off", d ? (rt.state === "error" ? "Needs attention" : (d.bot_name || "Connected")) : "Not connected", btns);
    if (!d) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect a Discord Bot (Gateway v10 — zero public server needed)"));
      const ol = document.createElement("ol");
      for (const s of [
        "Open Discord Developer Portal → Applications → New Application → Bot.",
        "Enable Message Content Intent under Privileged Gateway Intents.",
        "Copy the Bot Token and invite the bot to your server with Send Messages & Read Message History.",
      ]) {
        const li = document.createElement("li");
        li.textContent = s;
        ol.append(li);
      }
      guide.append(ol);
      hero.append(guide);

      const form = el("form", "ch-row-grow");
      const inp = el("input", "ch-in");
      inp.type = "password";
      inp.placeholder = "Discord Bot Token";
      inp.setAttribute("aria-label", "Discord Bot Token");
      bindDraft(inp, "dc_connect", "token", "");
      const go = el("button", "btn primary", "Connect Discord");
      go.type = "submit";
      go.dataset.busyKey = "dc_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!inp.value.trim()) {
          toast("Paste your Discord Bot Token first.", 3500, true);
          inp.focus();
          return;
        }
        doAct("discord_connect", { token: inp.value.trim() }, { formKey: "dc_connect", busyKey: "dc_connect" });
      });
      form.append(inp, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, rt.state === "connected" && rt.detail ? rt.detail : "");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Reply in threads for server messages", d.thread_replies, "discord", "thread_replies");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", d.policy?.send_alerts, "discord", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "discord");
    }
    into.append(hero);

    if (d) {
      buildOutboundCard(into, "discord", d.policy || {}, {
        idPlaceholder: "Channel ID or user:<user_id>",
        idHint: "Paste a Discord Channel ID, or user:123456789012345678 to DM a user",
      });
      buildInboundCard(into, "discord", d.policy || {}, {
        senderPlaceholder: "Discord User ID (enable Developer Mode → Copy User ID)",
        groupPlaceholder: "Discord Channel ID",
      });
      buildWorkspaceCard(into, "discord", d.policy || {});
    }
  }

  // ---- 4. SLACK VIEW ----
  function buildSlackView(into) {
    const p = PLATFORMS[3];
    const s = Ch.data.slack;
    const rt = runtimeOf("slack");
    const btns = [];
    if (s) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("slack", "Slack", s.policy, { placeholder: "Channel ID (C0123…) or User ID (U0123…)" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("slack_off")));
    }
    const hero = makeHero(p, s ? rt.state || "connected" : "off", s ? (rt.state === "error" ? "Needs attention" : `${s.bot_name} (${s.team_name})`) : "Not connected", btns);
    if (!s) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect a Slack App using Socket Mode (works behind NAT/firewalls)"));
      const ol = document.createElement("ol");
      for (const line of [
        "At api.slack.com/apps create an app and enable Socket Mode → generate an App-Level Token (xapp-...) with connections:write.",
        "Under Event Subscriptions enable message.im & app_mention; enable Interactivity for approval buttons.",
        "Under OAuth & Permissions add chat:write, im:history, app_mentions:read, im:write (plus files:read & files:write for screenshots/attachments) → Install to Workspace and copy Bot Token (xoxb-...).",
      ]) {
        const li = document.createElement("li");
        li.textContent = line;
        ol.append(li);
      }
      guide.append(ol);
      hero.append(guide);

      const form = el("form", "ch-form");
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      const id1 = nextId("sl-bt");
      const l1 = el("label", "", "Bot User OAuth Token (xoxb-)");
      l1.htmlFor = id1;
      const bt = el("input", "ch-in");
      bt.id = id1;
      bt.type = "password";
      bt.placeholder = "xoxb-…";
      bindDraft(bt, "sl_connect", "bot_token", "");
      f1.append(l1, bt);

      const f2 = el("div", "ch-field");
      const id2 = nextId("sl-at");
      const l2 = el("label", "", "App-Level Token (xapp-)");
      l2.htmlFor = id2;
      const at = el("input", "ch-in");
      at.id = id2;
      at.type = "password";
      at.placeholder = "xapp-1-…";
      bindDraft(at, "sl_connect", "app_token", "");
      f2.append(l2, at);
      grid.append(f1, f2);

      const go = el("button", "btn primary", "Connect Slack");
      go.type = "submit";
      go.style.alignSelf = "flex-start";
      go.dataset.busyKey = "sl_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!bt.value.trim() || !at.value.trim()) {
          toast("Enter both Bot Token (xoxb-) and App-Level Token (xapp-).", 3500, true);
          (!bt.value.trim() ? bt : at).focus();
          return;
        }
        doAct("slack_connect", { bot_token: bt.value.trim(), app_token: at.value.trim() }, { formKey: "sl_connect", busyKey: "sl_connect" });
      });
      form.append(grid, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, rt.state === "connected" && rt.detail ? rt.detail : "");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Reply inside threads", s.thread_replies, "slack", "thread_replies");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", s.policy?.send_alerts, "slack", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "slack");
    }
    into.append(hero);

    if (s) {
      buildOutboundCard(into, "slack", s.policy || {}, {
        idPlaceholder: "Channel ID (C0123...) or User ID (U0123...)",
        idHint: "Slack Channel ID or Member ID",
      });
      buildInboundCard(into, "slack", s.policy || {}, {
        senderPlaceholder: "Slack Member ID (e.g. U0123ABCD)",
        groupPlaceholder: "Slack Channel ID (e.g. C0123ABCD)",
      });
      buildWorkspaceCard(into, "slack", s.policy || {});
    }
  }

  // ---- 5. MATRIX VIEW ----
  function buildMatrixView(into) {
    const p = PLATFORMS[4];
    const m = Ch.data.matrix;
    const rt = runtimeOf("matrix");
    const btns = [];
    if (m) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("matrix", "Matrix", m.policy, { placeholder: "Room ID (!abc:matrix.org) or @user:server" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("matrix_off")));
    }
    const hero = makeHero(p, m ? rt.state || "connected" : "off", m ? (rt.state === "error" ? "Needs attention" : m.user_id) : "Not connected", btns);
    if (!m) {
      const form = el("form", "ch-form");
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      const id1 = nextId("mx-hs");
      const l1 = el("label", "", "Homeserver URL");
      l1.htmlFor = id1;
      const hs = el("input", "ch-in");
      hs.id = id1;
      hs.placeholder = "https://matrix.org";
      bindDraft(hs, "mx_connect", "homeserver", "https://matrix.org");
      f1.append(l1, hs);

      const f2 = el("div", "ch-field");
      const id2 = nextId("mx-tok");
      const l2 = el("label", "", "Access Token");
      l2.htmlFor = id2;
      const tok = el("input", "ch-in");
      tok.id = id2;
      tok.type = "password";
      tok.placeholder = "syt_… (Element → Settings → Help & About)";
      bindDraft(tok, "mx_connect", "token", "");
      f2.append(l2, tok);
      grid.append(f1, f2);

      const go = el("button", "btn primary", "Connect Matrix");
      go.type = "submit";
      go.style.alignSelf = "flex-start";
      go.dataset.busyKey = "mx_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!hs.value.trim() || !tok.value.trim()) {
          toast("Enter your Matrix homeserver URL and access token.", 3500, true);
          (!hs.value.trim() ? hs : tok).focus();
          return;
        }
        doAct("matrix_connect", { homeserver: hs.value.trim(), token: tok.value.trim() }, { formKey: "mx_connect", busyKey: "mx_connect" });
      });
      form.append(grid, go);
      hero.append(form);
    } else {
      if (m.homeserver) {
        const meta = el("div", "ch-hero-meta");
        meta.append(document.createTextNode("Homeserver:"), el("code", "", m.homeserver));
        hero.append(meta);
      }
      appendRuntimeBanner(hero, rt, rt.state === "connected" && rt.detail ? rt.detail : "");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Auto-join authorized room invites", m.auto_join_allowed, "matrix", "auto_join_allowed");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", m.policy?.send_alerts, "matrix", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "matrix");
    }
    into.append(hero);

    if (m) {
      buildOutboundCard(into, "matrix", m.policy || {}, {
        idPlaceholder: "Room ID (!abc:matrix.org) or @user:matrix.org",
        idHint: "Internal Matrix Room ID or @user:server handle",
      });
      buildInboundCard(into, "matrix", m.policy || {}, {
        senderPlaceholder: "@user:matrix.org",
        groupPlaceholder: "!roomid:matrix.org",
      });
      buildWorkspaceCard(into, "matrix", m.policy || {});
    }
  }

  // ---- 6. MATTERMOST VIEW ----
  function buildMattermostView(into) {
    const p = PLATFORMS[5];
    const m = Ch.data.mattermost;
    const rt = runtimeOf("mattermost");
    const btns = [];
    if (m) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("mattermost", "Mattermost", m.policy, { placeholder: "Channel ID or user:<user_id>" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("mattermost_off")));
    }
    const hero = makeHero(p, m ? rt.state || "connected" : "off", m ? (rt.state === "error" ? "Needs attention" : `@${m.username}`) : "Not connected", btns);
    if (!m) {
      const form = el("form", "ch-form");
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      const id1 = nextId("mm-url");
      const l1 = el("label", "", "Mattermost Server URL");
      l1.htmlFor = id1;
      const url = el("input", "ch-in");
      url.id = id1;
      url.placeholder = "https://chat.company.com";
      bindDraft(url, "mm_connect", "server_url", "");
      f1.append(l1, url);

      const f2 = el("div", "ch-field");
      const id2 = nextId("mm-tok");
      const l2 = el("label", "", "Bot / Personal Access Token");
      l2.htmlFor = id2;
      const tok = el("input", "ch-in");
      tok.id = id2;
      tok.type = "password";
      tok.placeholder = "Mattermost access token";
      bindDraft(tok, "mm_connect", "token", "");
      f2.append(l2, tok);
      grid.append(f1, f2);

      const go = el("button", "btn primary", "Connect Mattermost");
      go.type = "submit";
      go.style.alignSelf = "flex-start";
      go.dataset.busyKey = "mm_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!url.value.trim() || !tok.value.trim()) {
          toast("Enter your Mattermost server URL and access token.", 3500, true);
          (!url.value.trim() ? url : tok).focus();
          return;
        }
        doAct("mattermost_connect", { server_url: url.value.trim(), token: tok.value.trim() }, { formKey: "mm_connect", busyKey: "mm_connect" });
      });
      form.append(grid, go);
      hero.append(form);
    } else {
      if (m.server_url) {
        const meta = el("div", "ch-hero-meta");
        meta.append(document.createTextNode("Server:"), el("code", "", m.server_url));
        hero.append(meta);
      }
      appendRuntimeBanner(hero, rt, rt.state === "connected" && rt.detail ? rt.detail : "");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Reply inside threads", m.thread_replies, "mattermost", "thread_replies");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", m.policy?.send_alerts, "mattermost", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "mattermost");
    }
    into.append(hero);

    if (m) {
      buildOutboundCard(into, "mattermost", m.policy || {}, {
        idPlaceholder: "Channel ID or user:<user_id>",
        idHint: "26-character Mattermost Channel ID, or user:<user_id> for a direct message",
      });
      buildInboundCard(into, "mattermost", m.policy || {}, {
        senderPlaceholder: "Mattermost User ID",
        groupPlaceholder: "Mattermost Channel ID",
      });
      buildWorkspaceCard(into, "mattermost", m.policy || {});
    }
  }

  // ---- 7. SIGNAL VIEW ----
  function buildSignalView(into) {
    const p = PLATFORMS[6];
    const s = Ch.data.signal;
    const rt = runtimeOf("signal");
    const btns = [];
    if (s) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("signal", "Signal", s.policy, {
        placeholder: "+15551234567 or group.<id>",
        selfTarget: s.phone_number || "",
        selfLabel: s.phone_number ? `Note to Self (${s.phone_number})` : "",
      }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("signal_off")));
    }
    const hero = makeHero(p, s ? rt.state || "connected" : "off", s ? (rt.state === "error" ? "Needs attention" : s.phone_number) : "Not connected", btns);
    if (!s) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect Signal via local signal-cli-rest-api"));
      guide.append(el("p", "ch-card-desc", "Run bbernhard/signal-cli-rest-api locally (e.g. Docker on port 8080 in normal or native mode), register or link your Signal number there, then connect below."));
      hero.append(guide);

      const form = el("form", "ch-form");
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      const id1 = nextId("sg-url");
      const l1 = el("label", "", "signal-cli-rest-api URL");
      l1.htmlFor = id1;
      const url = el("input", "ch-in");
      url.id = id1;
      url.placeholder = "http://127.0.0.1:8080";
      bindDraft(url, "sg_connect", "api_url", "http://127.0.0.1:8080");
      f1.append(l1, url);

      const f2 = el("div", "ch-field");
      const id2 = nextId("sg-ph");
      const l2 = el("label", "", "Registered Signal Phone Number");
      l2.htmlFor = id2;
      const ph = el("input", "ch-in");
      ph.id = id2;
      ph.placeholder = "+15551234567";
      bindDraft(ph, "sg_connect", "phone", "");
      f2.append(l2, ph);
      grid.append(f1, f2);

      const go = el("button", "btn primary", "Connect Signal");
      go.type = "submit";
      go.style.alignSelf = "flex-start";
      go.dataset.busyKey = "sg_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!url.value.trim() || !ph.value.trim()) {
          toast("Enter the signal-cli-rest-api URL and registered phone number.", 3500, true);
          (!url.value.trim() ? url : ph).focus();
          return;
        }
        doAct("signal_connect", { api_url: url.value.trim(), phone: ph.value.trim() }, { formKey: "sg_connect", busyKey: "sg_connect" });
      });
      form.append(grid, go);
      hero.append(form);
    } else {
      if (s.api_url) {
        const meta = el("div", "ch-hero-meta");
        meta.append(document.createTextNode("REST API:"), el("code", "", s.api_url));
        hero.append(meta);
      }
      appendRuntimeBanner(hero, rt, rt.state === "connected" && rt.detail ? rt.detail : "");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", s.policy?.send_alerts, "signal", "send_alerts");
      hero.append(toggles);
      appendCapabilitiesStrip(hero, "signal");
    }
    into.append(hero);

    if (s) {
      buildOutboundCard(into, "signal", s.policy || {}, {
        idPlaceholder: "+15551234567 or group.<id>",
        idHint: "Phone number with country code or Signal group ID",
        selfHint: s.phone_number ? `Your registered number (${s.phone_number}) is also available as target "self" (auto-sends under Allowlist Auto, asks under Ask first).` : "",
      });
      buildInboundCard(into, "signal", s.policy || {}, {
        senderPlaceholder: "+15551234567",
        groupPlaceholder: "group.<id>",
      });
      buildWorkspaceCard(into, "signal", s.policy || {});
    }
  }

  // ---- 8. MICROSOFT TEAMS VIEW ----
  function buildTeamsView(into) {
    const p = PLATFORMS.find((x) => x.id === "teams");
    const t = Ch.data.teams;
    const rt = runtimeOf("teams");
    const btns = [];
    if (t) {
      if (t.has_webhook) {
        const testBtn = el("button", "btn small", "Send Test…");
        testBtn.type = "button";
        testBtn.addEventListener("click", () => openSendTestDialog("teams", "Microsoft Teams", t.policy, { placeholder: "default (Teams Incoming Webhook)" }));
        btns.push(testBtn);
      }
      btns.push(confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("teams_off")));
    }
    const hero = makeHero(p, t ? rt.state || "connected" : "off", t ? `@${t.bot_name}` : "Not connected", btns);
    if (!t) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect Microsoft Teams (Two-Way HMAC + Adaptive Cards)"));
      guide.append(el("p", "ch-card-desc", "Point a Teams Outgoing Webhook to POST /v1/channels/teams/events on `lscode serve` using the HMAC Security Token below, and optionally add an Incoming/Workflow Webhook URL for proactive replies."));
      hero.append(guide);
      const form = el("form", "ch-form");
      const f0 = el("div", "ch-field"); const idT0 = nextId("tm-bot"); const l0 = el("label", "", "Bot Name"); l0.htmlFor = idT0; const bName = el("input", "ch-in"); bName.id = idT0; bName.placeholder = "LSCode"; bindDraft(bName, "teams_connect", "bot_name", "LSCode"); f0.append(l0, bName);
      const f1 = el("div", "ch-field"); const idT1 = nextId("tm-hmac"); const l1 = el("label", "", "Outgoing Webhook HMAC Security Token"); l1.htmlFor = idT1; const hmac = el("input", "ch-in"); hmac.id = idT1; hmac.type = "password"; hmac.placeholder = "Base64 security token from Teams"; bindDraft(hmac, "teams_connect", "hmac_secret", ""); f1.append(l1, hmac);
      const f2 = el("div", "ch-field"); const idT2 = nextId("tm-url"); const l2 = el("label", "", "Incoming / Workflow Webhook URL (optional, for outbound)"); l2.htmlFor = idT2; const url = el("input", "ch-in"); url.id = idT2; url.placeholder = "https://..."; bindDraft(url, "teams_connect", "webhook_url", ""); f2.append(l2, url);
      const go = el("button", "btn primary", "Connect Microsoft Teams"); go.type = "submit"; go.style.alignSelf = "flex-start"; go.dataset.busyKey = "teams_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!hmac.value.trim() && !url.value.trim()) { toast("Enter an HMAC token and/or an Incoming Webhook URL.", 3500, true); return; }
        doAct("teams_connect", { bot_name: bName.value.trim() || "LSCode", hmac_secret: hmac.value.trim(), webhook_url: url.value.trim() }, { formKey: "teams_connect", busyKey: "teams_connect" });
      });
      form.append(f0, f1, f2, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, "POST /v1/channels/teams/events (HMAC-SHA256 verified)");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", t.policy?.send_alerts, "teams", "send_alerts");
      hero.append(toggles);
    }
    into.append(hero);
    if (t) {
      buildOutboundCard(into, "teams", t.policy || {}, {
        idPlaceholder: "default or https://...",
        idHint: "Use 'default' for the saved Teams webhook or an explicit https:// webhook URL",
        selfHint: t.has_webhook ? 'Target "default" / "self" uses your saved Teams webhook (auto-sends under Allowlist Auto, asks under Ask first).' : "",
      });
      buildInboundCard(into, "teams", t.policy || {}, { senderPlaceholder: "Teams User ID", groupPlaceholder: "Teams Conversation ID" });
      buildWorkspaceCard(into, "teams", t.policy || {});
    }
  }

  // ---- 9. GOOGLE CHAT VIEW ----
  function buildGChatView(into) {
    const p = PLATFORMS.find((x) => x.id === "gchat");
    const g = Ch.data.gchat;
    const rt = runtimeOf("gchat");
    const btns = [];
    if (g) {
      if (g.has_webhook) {
        const testBtn = el("button", "btn small", "Send Test…");
        testBtn.type = "button";
        testBtn.addEventListener("click", () => openSendTestDialog("gchat", "Google Chat", g.policy, { placeholder: "default (Space Webhook)" }));
        btns.push(testBtn);
      }
      btns.push(confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("gchat_off")));
    }
    const hero = makeHero(p, g ? rt.state || "connected" : "off", g ? g.space_name : "Not connected", btns);
    if (!g) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect Google Chat (Two-Way App & Space Webhooks)"));
      guide.append(el("p", "ch-card-desc", "Configure your Google Chat App HTTP endpoint to POST /v1/channels/gchat/events on `lscode serve` with a verification token, and optionally add a Space Incoming Webhook URL for proactive alerts."));
      hero.append(guide);
      const form = el("form", "ch-form");
      const f0 = el("div", "ch-field"); const idG0 = nextId("gc-sp"); const l0 = el("label", "", "Space / App Label"); l0.htmlFor = idG0; const sp = el("input", "ch-in"); sp.id = idG0; sp.placeholder = "Engineering Space"; bindDraft(sp, "gchat_connect", "space_name", ""); f0.append(l0, sp);
      const f1 = el("div", "ch-field"); const idG1 = nextId("gc-tok"); const l1 = el("label", "", "Verification Token (Bearer or payload token)"); l1.htmlFor = idG1; const tok = el("input", "ch-in"); tok.id = idG1; tok.type = "password"; tok.placeholder = "Shared verification token"; bindDraft(tok, "gchat_connect", "verify_token", ""); f1.append(l1, tok);
      const f2 = el("div", "ch-field"); const idG2 = nextId("gc-url"); const l2 = el("label", "", "Space Incoming Webhook URL (optional)"); l2.htmlFor = idG2; const url = el("input", "ch-in"); url.id = idG2; url.placeholder = "https://chat.googleapis.com/v1/spaces/..."; bindDraft(url, "gchat_connect", "webhook_url", ""); f2.append(l2, url);
      const go = el("button", "btn primary", "Connect Google Chat"); go.type = "submit"; go.style.alignSelf = "flex-start"; go.dataset.busyKey = "gchat_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!tok.value.trim() && !url.value.trim()) { toast("Enter a verification token and/or Space Webhook URL.", 3500, true); return; }
        doAct("gchat_connect", { space_name: sp.value.trim() || "Google Chat", verify_token: tok.value.trim(), webhook_url: url.value.trim() }, { formKey: "gchat_connect", busyKey: "gchat_connect" });
      });
      form.append(f0, f1, f2, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, "POST /v1/channels/gchat/events (token-verified)");
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", g.policy?.send_alerts, "gchat", "send_alerts");
      hero.append(toggles);
    }
    into.append(hero);
    if (g) {
      buildOutboundCard(into, "gchat", g.policy || {}, {
        idPlaceholder: "default or https://chat.googleapis.com/...",
        idHint: "Use 'default' for the saved Space webhook or an explicit https:// URL",
        selfHint: g.has_webhook ? 'Target "default" / "self" uses your saved Space webhook (auto-sends under Allowlist Auto, asks under Ask first).' : "",
      });
      buildInboundCard(into, "gchat", g.policy || {}, { senderPlaceholder: "users/<id>", groupPlaceholder: "spaces/<id>" });
      buildWorkspaceCard(into, "gchat", g.policy || {});
    }
  }

  // ---- 10. IRC VIEW ----
  function buildIrcView(into) {
    const p = PLATFORMS.find((x) => x.id === "irc");
    const i = Ch.data.irc;
    const rt = runtimeOf("irc");
    const btns = [];
    if (i) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("irc", "IRC", i.policy, { placeholder: "#channel or nickname" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("irc_off")));
    }
    const hero = makeHero(p, i ? rt.state || "connected" : "off", i ? `${i.nick}@${i.server}:${i.port}` : "Not connected", btns);
    if (!i) {
      const form = el("form", "ch-form");
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field"); const idI1 = nextId("ir-srv"); const l1 = el("label", "", "IRC Server"); l1.htmlFor = idI1; const srv = el("input", "ch-in"); srv.id = idI1; srv.placeholder = "irc.libera.chat"; bindDraft(srv, "irc_connect", "server", ""); f1.append(l1, srv);
      const f2 = el("div", "ch-field"); const idI2 = nextId("ir-port"); const l2 = el("label", "", "Port (6697 TLS / 6667 plain)"); l2.htmlFor = idI2; const port = el("input", "ch-in"); port.id = idI2; port.type = "number"; port.placeholder = "6697"; bindDraft(port, "irc_connect", "port", "6697"); f2.append(l2, port);
      const f3 = el("div", "ch-field"); const idI3 = nextId("ir-nick"); const l3 = el("label", "", "Nickname"); l3.htmlFor = idI3; const nick = el("input", "ch-in"); nick.id = idI3; nick.placeholder = "lscode-bot"; bindDraft(nick, "irc_connect", "nick", ""); f3.append(l3, nick);
      const f4 = el("div", "ch-field"); const idI4 = nextId("ir-ch"); const l4 = el("label", "", "Auto-join Channels (comma-separated)"); l4.htmlFor = idI4; const chs = el("input", "ch-in"); chs.id = idI4; chs.placeholder = "#dev, #ops"; bindDraft(chs, "irc_connect", "channels", ""); f4.append(l4, chs);
      grid.append(f1, f2, f3, f4);
      const f5 = el("div", "ch-field"); const idI5 = nextId("ir-pw"); const l5 = el("label", "", "Server Password (optional)"); l5.htmlFor = idI5; const pw = el("input", "ch-in"); pw.id = idI5; pw.type = "password"; pw.placeholder = "Optional PASS"; bindDraft(pw, "irc_connect", "password", ""); f5.append(l5, pw);
      const go = el("button", "btn primary", "Connect IRC"); go.type = "submit"; go.style.alignSelf = "flex-start"; go.dataset.busyKey = "irc_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!srv.value.trim() || !nick.value.trim()) { toast("Enter IRC server and nickname.", 3500, true); return; }
        const pnum = Number(port.value) || 6697;
        doAct("irc_connect", { server: srv.value.trim(), port: pnum, use_tls: pnum !== 6667, nick: nick.value.trim(), channels: chs.value.trim(), password: pw.value.trim() }, { formKey: "irc_connect", busyKey: "irc_connect" });
      });
      form.append(grid, f5, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, rt.detail || `${i.use_tls ? "TLS" : "TCP"} · ${(i.channels || []).join(", ")}`);
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", i.policy?.send_alerts, "irc", "send_alerts");
      hero.append(toggles);
    }
    into.append(hero);
    if (i) {
      buildOutboundCard(into, "irc", i.policy || {}, {
        idPlaceholder: "#channel or nick",
        idHint: "IRC channel name (#room) or user nickname",
        selfHint: i.channels && i.channels.length ? `Primary channel (${i.channels[0]}) is also available as target "self" (auto-sends under Allowlist Auto, asks under Ask first).` : "",
      });
      buildInboundCard(into, "irc", i.policy || {}, { senderPlaceholder: "IRC nickname", groupPlaceholder: "#channel" });
      buildWorkspaceCard(into, "irc", i.policy || {});
    }
  }

  // ---- 11. ZULIP VIEW ----
  function buildZulipView(into) {
    const p = PLATFORMS.find((x) => x.id === "zulip");
    const z = Ch.data.zulip;
    const rt = runtimeOf("zulip");
    const btns = [];
    if (z) {
      const testBtn = el("button", "btn small", "Send Test…");
      testBtn.type = "button";
      testBtn.addEventListener("click", () => openSendTestDialog("zulip", "Zulip", z.policy, { placeholder: "stream|topic or user@org.com" }));
      btns.push(testBtn, confirmBtn("Disconnect", "Confirm Disconnect?", "btn small quiet", () => doAct("zulip_off")));
    }
    const hero = makeHero(p, z ? rt.state || "connected" : "off", z ? `${z.bot_name} (${z.bot_email})` : "Not connected", btns);
    if (!z) {
      const form = el("form", "ch-form");
      const f1 = el("div", "ch-field"); const idZ1 = nextId("zl-site"); const l1 = el("label", "", "Zulip Site URL"); l1.htmlFor = idZ1; const site = el("input", "ch-in"); site.id = idZ1; site.placeholder = "https://your-org.zulipchat.com"; bindDraft(site, "zulip_connect", "site_url", ""); f1.append(l1, site);
      const f2 = el("div", "ch-field"); const idZ2 = nextId("zl-email"); const l2 = el("label", "", "Bot Email"); l2.htmlFor = idZ2; const email = el("input", "ch-in"); email.id = idZ2; email.placeholder = "lscode-bot@your-org.zulipchat.com"; bindDraft(email, "zulip_connect", "bot_email", ""); f2.append(l2, email);
      const f3 = el("div", "ch-field"); const idZ3 = nextId("zl-key"); const l3 = el("label", "", "Bot API Key"); l3.htmlFor = idZ3; const key = el("input", "ch-in"); key.id = idZ3; key.type = "password"; key.placeholder = "Zulip bot API key"; bindDraft(key, "zulip_connect", "api_key", ""); f3.append(l3, key);
      const go = el("button", "btn primary", "Connect Zulip"); go.type = "submit"; go.style.alignSelf = "flex-start"; go.dataset.busyKey = "zulip_connect";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!site.value.trim() || !email.value.trim() || !key.value.trim()) { toast("Enter Zulip site URL, bot email, and API key.", 3500, true); return; }
        doAct("zulip_connect", { site_url: site.value.trim(), bot_email: email.value.trim(), api_key: key.value.trim() }, { formKey: "zulip_connect", busyKey: "zulip_connect" });
      });
      form.append(f1, f2, f3, go);
      hero.append(form);
    } else {
      appendRuntimeBanner(hero, rt, rt.detail || z.site_url);
      const toggles = el("div", "ch-toggles");
      addPolicyToggle(toggles, "Receive Crew & Schedule alerts", z.policy?.send_alerts, "zulip", "send_alerts");
      hero.append(toggles);
    }
    into.append(hero);
    if (z) {
      buildOutboundCard(into, "zulip", z.policy || {}, { idPlaceholder: "stream|topic or alice@org.com", idHint: "Stream thread (stream|topic) or direct message email" });
      buildInboundCard(into, "zulip", z.policy || {}, { senderPlaceholder: "user@org.com", groupPlaceholder: "stream name" });
      buildWorkspaceCard(into, "zulip", z.policy || {});
    }
  }

  // ---- SHARED CARD 1: WHERE AI CAN CONTACT (OUTBOUND FIREWALL) ----
  function buildOutboundCard(into, channel, policy, opts) {
    const card = el("section", "ch-card");
    const head = el("div", "ch-card-head");
    const left = el("div");
    left.append(
      el("h2", "", "Where AI Can Contact (Outbound Firewall)"),
      el("p", "ch-card-desc", "Strict recipient allowlist: the AI can ONLY send messages to contacts listed here. Unlisted numbers or channels are always blocked. In Full access mode, allowed contacts send without prompting.")
    );
    const lim = policy.daily_outbound_limit ?? 25;
    const sent = policy.sent_today || 0;
    const meterText = lim === 0 ? `${sent} sent today · unlimited` : `${sent} / ${lim} sent today`;
    const meter = el("span", "ch-badge", meterText);
    head.append(left, meter);
    card.append(head);

    const outPolicy = policy.outbound_policy || "ask_first";

    // Policy + Daily Limit + Quiet Hours
    const grid = el("div", "ch-grid-3");
    const fPol = el("div", "ch-field");
    const polId = nextId("pol");
    const polLbl = el("label", "", "Outbound permission");
    polLbl.htmlFor = polId;
    const selPol = el("select", "ch-sel");
    selPol.id = polId;
    for (const [v, t] of [
      ["disabled", "Disabled — AI cannot send"],
      ["ask_first", "Ask before every message"],
      ["allowlist_auto", "Allowlist Auto (per-contact)"],
    ]) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = t;
      o.selected = outPolicy === v;
      selPol.append(o);
    }
    selPol.addEventListener("change", () => doAct("channel_save_policy", { channel, outbound_policy: selPol.value }));
    fPol.append(polLbl, selPol);

    const fLim = el("div", "ch-field");
    const limId = nextId("lim");
    const limLbl = el("label", "", "Daily limit (messages/day)");
    limLbl.htmlFor = limId;
    const limIn = el("input", "ch-in");
    limIn.id = limId;
    limIn.type = "number";
    limIn.min = "0";
    limIn.max = "500";
    limIn.value = String(lim);
    limIn.addEventListener("change", () => {
      const v = Math.max(0, Math.min(500, parseInt(limIn.value, 10) || 0));
      limIn.value = String(v);
      doAct("channel_save_policy", { channel, daily_outbound_limit: v });
    });
    fLim.append(limLbl, limIn, el("span", "hint", "0 = unlimited (up to 500/day when capped)"));

    const fQuiet = el("div", "ch-field");
    const q1Id = nextId("q1");
    const qLbl = el("label", "", "Quiet hours (HH:MM – HH:MM)");
    qLbl.htmlFor = q1Id;
    const qRow = el("div", "ch-row");
    const q1 = el("input", "ch-in");
    q1.id = q1Id;
    q1.style.width = "88px";
    q1.placeholder = "22:00";
    q1.setAttribute("aria-label", "Quiet hours start");
    q1.value = policy.quiet_start || "";
    const q2 = el("input", "ch-in");
    q2.style.width = "88px";
    q2.placeholder = "07:00";
    q2.setAttribute("aria-label", "Quiet hours end");
    q2.value = policy.quiet_end || "";
    const saveQ = () => doAct("channel_save_policy", { channel, quiet_start: q1.value.trim(), quiet_end: q2.value.trim() });
    q1.addEventListener("change", saveQ);
    q2.addEventListener("change", saveQ);
    qRow.append(q1, el("span", "muted", "to"), q2);
    fQuiet.append(qLbl, qRow);
    const hasOneQuiet = (!!policy.quiet_start) !== (!!policy.quiet_end);
    if (hasOneQuiet) {
      fQuiet.append(el("span", "hint", "Enter both start and end times (HH:MM) to activate quiet hours."));
    }
    grid.append(fPol, fLim, fQuiet);
    card.append(grid);

    if (opts.selfHint) {
      card.append(el("div", "hint", opts.selfHint));
    }

    // Contacts List
    const contacts = policy.outbound_contacts || [];
    const list = el("div", "ch-list");
    if (!contacts.length) {
      list.append(el("div", "ch-empty", "No outbound contacts added yet. Add numbers, people, or groups below that the AI is allowed to contact."));
    } else {
      for (const c of contacts) {
        const row = el("div", "ch-item");
        const info = el("div", "ch-item-info");
        const top = el("div", "ch-item-top");

        const isAuto = c.mode === "auto";
        let tagCls = isAuto ? "auto" : "ask";
        let tagText = isAuto ? "Auto-send" : "Ask first";
        let tagTitle = `Click to switch to ${isAuto ? "Ask first" : "Auto-send"}`;
        if (isAuto && outPolicy !== "allowlist_auto") {
          tagCls = "muted";
          tagText = outPolicy === "disabled" ? "Auto (outbound off)" : "Auto (asks first)";
          tagTitle = `Contact is set to Auto, but channel outbound permission is "${outPolicy}". Click to toggle contact mode.`;
        }
        const modeBtn = el("button", `ch-mode-tag ch-mode-btn ${tagCls}`, tagText);
        modeBtn.type = "button";
        modeBtn.title = tagTitle;
        modeBtn.addEventListener("click", () => {
          doAct("channel_contact_add", {
            channel,
            list: "outbound",
            id: c.target,
            label: c.label || "",
            note: c.note || "",
            mode: isAuto ? "ask" : "auto",
          });
        });

        top.append(
          el("span", "ch-item-name", c.label || c.target),
          el("span", "ch-item-id", c.target),
          modeBtn
        );
        info.append(top);
        if (c.note) info.append(el("div", "ch-item-note", c.note));

        const acts = el("div", "ch-item-acts");
        const editBtn = el("button", "btn small", "Edit");
        editBtn.type = "button";
        editBtn.addEventListener("click", () => openEditContactDialog(channel, c));
        const test = el("button", "btn small", "Test");
        test.type = "button";
        test.addEventListener("click", () => doAct("channel_test_send", {
          channel,
          target: c.target,
          message: c.label ? `Hello ${c.label}! Test message from LS Code.` : "Hello! Test message from LS Code.",
        }));
        const rm = el("button", "btn small quiet", "Remove");
        rm.type = "button";
        rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "outbound", id: c.target }));
        acts.append(editBtn, test, rm);
        row.append(info, acts);
        list.append(row);
      }
    }
    card.append(list);

    // Add Outbound Contact Form
    const formKey = `out_${channel}`;
    const addBar = el("form", "ch-add-bar");
    const idIn = el("input", "ch-in");
    idIn.placeholder = opts.idPlaceholder || "Phone or ID";
    idIn.setAttribute("aria-label", "Outbound contact target");
    bindDraft(idIn, formKey, "id", "");
    const lblIn = el("input", "ch-in");
    lblIn.placeholder = "Label (e.g. Ops Lead)";
    lblIn.setAttribute("aria-label", "Contact label");
    bindDraft(lblIn, formKey, "label", "");
    const noteIn = el("input", "ch-in");
    noteIn.placeholder = "Note for AI (optional)";
    noteIn.setAttribute("aria-label", "Contact note for AI");
    bindDraft(noteIn, formKey, "note", "");
    const modeSel = el("select", "ch-sel");
    modeSel.setAttribute("aria-label", "Contact approval mode");
    for (const [mv, ml] of [["ask", "Ask first"], ["auto", "Auto"]]) {
      const o = document.createElement("option");
      o.value = mv;
      o.textContent = ml;
      modeSel.append(o);
    }
    bindDraft(modeSel, formKey, "mode", "ask");
    const addBtn = el("button", "btn small primary", "Add contact");
    addBtn.type = "submit";
    addBtn.dataset.busyKey = formKey;
    addBar.addEventListener("submit", (e) => {
      e.preventDefault();
      if (!idIn.value.trim()) {
        toast("Enter a phone number or ID first.", 3200, true);
        idIn.focus();
        return;
      }
      doAct("channel_contact_add", {
        channel,
        list: "outbound",
        id: idIn.value.trim(),
        label: lblIn.value.trim(),
        note: noteIn.value.trim(),
        mode: modeSel.value,
      }, { formKey, busyKey: formKey });
    });
    addBar.append(idIn, lblIn, noteIn, modeSel, addBtn);
    card.append(addBar);

    // Quick-pick from synced WhatsApp groups
    if (opts.groups && opts.groups.length) {
      const gRow = el("div", "ch-row");
      const gSel = el("select", "ch-sel");
      gSel.style.maxWidth = "290px";
      gSel.setAttribute("aria-label", "Pick from your WhatsApp groups");
      const defOpt = document.createElement("option");
      defOpt.value = "";
      defOpt.textContent = "Or pick one of your WhatsApp groups…";
      gSel.append(defOpt);
      for (const [gid, gname] of opts.groups) {
        const o = document.createElement("option");
        o.value = gid;
        o.textContent = gname;
        gSel.append(o);
      }
      gSel.addEventListener("change", () => {
        if (!gSel.value) return;
        const name = gSel.options[gSel.selectedIndex]?.textContent || "";
        idIn.value = gSel.value;
        lblIn.value = name;
        draftSet(formKey, "id", idIn.value);
        draftSet(formKey, "label", lblIn.value);
        gSel.value = "";
      });
      gRow.append(gSel);
      card.append(gRow);
    }

    into.append(card);
  }

  // ---- SHARED CARD 2: WHO CAN MESSAGE YOUR AI (INBOUND ACCESS) ----
  function buildInboundCard(into, channel, policy, opts) {
    const card = el("section", "ch-card");
    card.append(
      el("h2", "", "Who Can Message Your AI (Inbound Access)"),
      el("p", "ch-card-desc", "Control which people and groups can send tasks to LS Code on this computer.")
    );

    const grid = el("div", "ch-grid-3");
    const fDm = el("div", "ch-field");
    const dmId = nextId("dm");
    const dmLbl = el("label", "", "Direct messages");
    dmLbl.htmlFor = dmId;
    const dmSel = el("select", "ch-sel");
    dmSel.id = dmId;
    for (const [v, t] of [
      ["self_only", "Self-chat only (Message Yourself)"],
      ["allowlist", "Self-chat & allowed senders only"],
      ["pairing", "Pairing approval (unknowns get code)"],
      ["open", "Open (anyone can message)"],
    ]) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = t;
      o.selected = (policy.dm_policy || "pairing") === v;
      dmSel.append(o);
    }
    dmSel.addEventListener("change", () => doAct("channel_save_policy", { channel, dm_policy: dmSel.value }));
    fDm.append(dmLbl, dmSel);

    const fGrp = el("div", "ch-field");
    const grpId = nextId("grp");
    const grpLbl = el("label", "", "Group chats");
    grpLbl.htmlFor = grpId;
    const grpSel = el("select", "ch-sel");
    grpSel.id = grpId;
    for (const [v, t] of [
      ["disabled", "Disabled (ignore all groups)"],
      ["allowlist_mention", "Allowed groups (@mention only)"],
      ["allowlist_all", "Allowed groups (every message)"],
    ]) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = t;
      o.selected = (policy.group_policy || "disabled") === v;
      grpSel.append(o);
    }
    grpSel.addEventListener("change", () => doAct("channel_save_policy", { channel, group_policy: grpSel.value }));
    fGrp.append(grpLbl, grpSel);

    const fPre = el("div", "ch-field");
    const preId = nextId("pre");
    const preLbl = el("label", "", "Trigger prefix (optional)");
    preLbl.htmlFor = preId;
    const preIn = el("input", "ch-in");
    preIn.id = preId;
    preIn.placeholder = "e.g. !ai (blank = all)";
    preIn.value = policy.trigger_prefix || "";
    preIn.addEventListener("change", () => doAct("channel_save_policy", { channel, trigger_prefix: preIn.value.trim() }));
    fPre.append(preLbl, preIn);

    grid.append(fDm, fGrp, fPre);
    card.append(grid);

    // Allowed Senders list
    card.append(el("h3", "ch-subhead", "Allowed inbound senders"));
    const sList = el("div", "ch-list");
    const senders = policy.allowed_senders || [];
    if ((policy.dm_policy || "pairing") === "self_only" && senders.length > 0) {
      const warn = el("div", "ch-item");
      warn.style.borderColor = "color-mix(in srgb, var(--warn, #e5a93c) 55%, var(--border))";
      warn.style.background = "color-mix(in srgb, var(--warn, #e5a93c) 9%, transparent)";
      const wInfo = el("div", "ch-item-info");
      wInfo.append(
        el(
          "div",
          "ch-item-note",
          "Direct messages is set to Self-chat only, so the allowed senders below are currently ignored. Switch Direct messages to \"Self-chat & allowed senders only\" so they can message your AI."
        )
      );
      const wBtn = el("button", "btn small", "Enable allowed senders");
      wBtn.type = "button";
      wBtn.addEventListener("click", () => doAct("channel_save_policy", { channel, dm_policy: "allowlist" }));
      warn.append(wInfo, wBtn);
      card.append(warn);
    }
    if (!senders.length) {
      sList.append(el("div", "ch-empty", "No additional allowed senders yet."));
    } else {
      for (const s of senders) {
        const row = el("div", "ch-item");
        const info = el("div", "ch-item-info");
        const top = el("div", "ch-item-top");
        top.append(el("span", "ch-item-name", s.label || s.id), el("span", "ch-item-id", s.id));
        if (s.owner) {
          const badge = el("span", "ch-mode-tag auto", "Owner");
          badge.title = "Can run /cd, /sessions, /use, /resume, and /rewind in private DMs";
          top.append(badge);
        }
        info.append(top);
        if (s.note) info.append(el("div", "ch-item-note", s.note));
        const acts = el("div", "ch-item-acts");
        const ownBtn = el("button", "btn small", s.owner ? "Unset owner" : "Make owner");
        ownBtn.type = "button";
        ownBtn.title = "Allow or revoke owner commands (/cd, /sessions, /resume, /rewind) in private DMs";
        ownBtn.addEventListener("click", () => doAct("channel_sender_owner", { channel, id: s.id, owner: !s.owner }));
        const rm = el("button", "btn small quiet", "Remove");
        rm.type = "button";
        rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "inbound", id: s.id }));
        acts.append(ownBtn, rm);
        row.append(info, acts);
        sList.append(row);
      }
    }
    card.append(sList);

    const sKey = `in_${channel}`;
    const addS = el("form", "ch-add-bar");
    const sId = el("input", "ch-in");
    sId.placeholder = opts.senderPlaceholder || "Sender phone / ID";
    sId.setAttribute("aria-label", "Allowed sender phone or ID");
    bindDraft(sId, sKey, "id", "");
    const sLbl = el("input", "ch-in");
    sLbl.placeholder = "Name (e.g. Ali)";
    sLbl.setAttribute("aria-label", "Sender name");
    bindDraft(sLbl, sKey, "label", "");
    const sNote = el("input", "ch-in");
    sNote.placeholder = "Note (optional)";
    sNote.setAttribute("aria-label", "Sender note");
    bindDraft(sNote, sKey, "note", "");
    const sBtn = el("button", "btn small", "Allow sender");
    sBtn.type = "submit";
    sBtn.dataset.busyKey = sKey;
    addS.addEventListener("submit", (e) => {
      e.preventDefault();
      if (!sId.value.trim()) {
        toast("Enter a sender phone number or ID first.", 3200, true);
        sId.focus();
        return;
      }
      doAct("channel_contact_add", {
        channel,
        list: "inbound",
        id: sId.value.trim(),
        label: sLbl.value.trim(),
        note: sNote.value.trim(),
      }, { formKey: sKey, busyKey: sKey });
    });
    addS.append(sId, sLbl, sNote, sBtn);
    card.append(addS);

    // Allowed Groups list (when group_policy != disabled)
    if (policy.group_policy && policy.group_policy !== "disabled") {
      card.append(el("h3", "ch-subhead", "Allowed groups / channels"));
      const gList = el("div", "ch-list");
      const groups = policy.allowed_groups || [];
      if (!groups.length) {
        gList.append(el("div", "ch-empty", "Add at least one allowed group below."));
      } else {
        for (const g of groups) {
          const row = el("div", "ch-item");
          const info = el("div", "ch-item-info");
          const top = el("div", "ch-item-top");
          top.append(el("span", "ch-item-name", g.label || g.id), el("span", "ch-item-id", g.id));
          info.append(top);
          if (g.note) info.append(el("div", "ch-item-note", g.note));
          const rm = el("button", "btn small quiet", "Remove");
          rm.type = "button";
          rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "groups", id: g.id }));
          row.append(info, rm);
          gList.append(row);
        }
      }
      card.append(gList);

      const gKey = `grp_${channel}`;
      const addG = el("form", "ch-add-bar");
      const gId = el("input", "ch-in");
      gId.placeholder = opts.groupPlaceholder || "Group ID";
      gId.setAttribute("aria-label", "Allowed group ID");
      bindDraft(gId, gKey, "id", "");
      const gLbl = el("input", "ch-in");
      gLbl.placeholder = "Group name";
      gLbl.setAttribute("aria-label", "Group name");
      bindDraft(gLbl, gKey, "label", "");
      const gNote = el("input", "ch-in");
      gNote.placeholder = "Note (optional)";
      gNote.setAttribute("aria-label", "Group note");
      bindDraft(gNote, gKey, "note", "");
      const gBtn = el("button", "btn small", "Allow group");
      gBtn.type = "submit";
      gBtn.dataset.busyKey = gKey;
      addG.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!gId.value.trim()) {
          toast("Enter a group ID first.", 3200, true);
          gId.focus();
          return;
        }
        doAct("channel_contact_add", {
          channel,
          list: "groups",
          id: gId.value.trim(),
          label: gLbl.value.trim(),
          note: gNote.value.trim(),
        }, { formKey: gKey, busyKey: gKey });
      });
      addG.append(gId, gLbl, gNote, gBtn);
      card.append(addG);

      if (opts.groups && opts.groups.length) {
        const pick = el("select", "ch-sel");
        pick.style.maxWidth = "290px";
        pick.setAttribute("aria-label", "Pick from your synced WhatsApp groups");
        const d0 = document.createElement("option");
        d0.value = "";
        d0.textContent = "Pick from your synced WhatsApp groups…";
        pick.append(d0);
        for (const [gid, gname] of opts.groups) {
          const o = document.createElement("option");
          o.value = gid;
          o.textContent = gname;
          pick.append(o);
        }
        pick.addEventListener("change", () => {
          if (!pick.value) return;
          const name = pick.options[pick.selectedIndex]?.textContent || "";
          gId.value = pick.value;
          gLbl.value = name;
          draftSet(gKey, "id", gId.value);
          draftSet(gKey, "label", gLbl.value);
          pick.value = "";
        });
        card.append(pick);
      }
    }

    into.append(card);
  }

  // ---- SHARED CARD 3: WORKSPACE & PERMISSION MODE ----
  function buildWorkspaceCard(into, channel, policy, fallbackFolder) {
    const card = el("section", "ch-card");
    card.append(
      el("h2", "", "Workspace & Execution Mode"),
      el("p", "ch-card-desc", "Choose which folder tasks from this channel run in, and how much the AI can do without asking.")
    );
    const grid = el("div", "ch-grid");
    const fDir = el("div", "ch-field");
    const dirId = nextId("dir");
    const dirLbl = el("label", "", "Project folder");
    dirLbl.htmlFor = dirId;
    const dRow = el("div", "ch-row-grow");
    const dirIn = el("input", "ch-in");
    dirIn.id = dirId;
    dirIn.value = policy.folder || fallbackFolder || Ch.data?.cwd || "";
    dirIn.addEventListener("change", () => doAct("channel_save_policy", { channel, folder: dirIn.value.trim() }));
    const pickBtn = el("button", "btn small", "Choose…");
    pickBtn.type = "button";
    pickBtn.addEventListener("click", () => doAct("channel_pick_folder", { channel }));
    dRow.append(dirIn, pickBtn);
    fDir.append(dirLbl, dRow);

    const fMode = el("div", "ch-field");
    const modeId = nextId("mode");
    const modeLbl = el("label", "", "Default permission mode");
    modeLbl.htmlFor = modeId;
    const mSel = el("select", "ch-sel");
    mSel.id = modeId;
    for (const [mv, ml] of [
      ["ask", "Ask (asks before edits & commands — recommended)"],
      ["auto-edit", "Auto-edit (edits project files, asks before commands)"],
      ["plan", "Plan (read-only analysis)"],
      ["full", "Full access (never asks — trusted setups only)"],
    ]) {
      const o = document.createElement("option");
      o.value = mv;
      o.textContent = ml;
      o.selected = (policy.permission_mode || "ask") === mv;
      mSel.append(o);
    }
    mSel.addEventListener("change", () => doAct("channel_save_policy", { channel, permission_mode: mSel.value }));
    fMode.append(modeLbl, mSel);
    grid.append(fDir, fMode);
    card.append(grid);
    into.append(card);
  }

  // ---- 8. WEBHOOKS & ALERTS VIEW ----
  function buildWebhooksView(into) {
    const p = { name: "Webhooks & Alerts", icon: "wh", cls: "c-wh", tagline: "Send task alerts or AI-approved messages to Microsoft Teams, Google Chat, Slack, Discord, ntfy, or any JSON endpoint" };
    const hooks = Ch.data.notify || [];
    const testAll = el("button", "btn small", "Test All");
    testAll.type = "button";
    testAll.disabled = !hooks.length;
    testAll.addEventListener("click", () => doAct("notify_test", {}));
    const hero = makeHero(p, hooks.length ? "connected" : "off", hooks.length ? `${hooks.length} active` : "None configured", [testAll]);
    into.append(hero);

    const listCard = el("section", "ch-card");
    listCard.append(el("h2", "", "Configured Webhooks"));
    const list = el("div", "ch-list");
    if (!hooks.length) {
      list.append(el("div", "ch-empty", "No webhooks configured yet. Add a Teams, Google Chat, Slack, Discord, ntfy, or JSON webhook below."));
    } else {
      for (const n of hooks) {
        const row = el("div", "ch-item");
        const info = el("div", "ch-item-info");
        const top = el("div", "ch-item-top");
        top.append(
          el("span", "ch-item-name", n.name),
          el("span", "ch-item-id", n.kind_label || n.kind),
          el("span", `ch-mode-tag${n.allow_ai_send ? " auto" : ""}`, n.allow_ai_send ? "AI send enabled" : "Alerts only")
        );
        const evs = n.events || [];
        const evText = evs.length === 0
          ? "Events: done, failed, budget"
          : evs.includes("none")
            ? "Events: none (AI send only)"
            : `Events: ${evs.join(", ")}`;
        info.append(top, el("div", "ch-item-note", n.note ? `${evText} · ${n.note}` : evText));

        const acts = el("div", "ch-item-acts");
        const aiBtn = el("button", "btn small", n.allow_ai_send ? "Disable AI" : "Allow AI");
        aiBtn.type = "button";
        aiBtn.addEventListener("click", () => doAct("notify_toggle_ai", { name: n.name, allow: !n.allow_ai_send }));
        const tBtn = el("button", "btn small", "Test");
        tBtn.type = "button";
        tBtn.addEventListener("click", () => doAct("notify_test", { name: n.name }));
        const rm = confirmBtn("Remove", "Confirm?", "btn small quiet", () => doAct("notify_remove", { name: n.name }));
        acts.append(aiBtn, tBtn, rm);
        row.append(info, acts);
        list.append(row);
      }
    }
    listCard.append(list);
    into.append(listCard);

    // Add Webhook Form
    const addCard = el("section", "ch-card");
    addCard.append(
      el("h2", "", "Add Webhook"),
      el("p", "ch-card-desc", "Webhook URLs are stored securely in your OS keychain and never exposed back to the AI.")
    );
    const form = el("form", "ch-form");
    const grid = el("div", "ch-grid-3");
    const fName = el("div", "ch-field");
    const idN = nextId("wh-name");
    const lN = el("label", "", "Short name");
    lN.htmlFor = idN;
    const nIn = el("input", "ch-in");
    nIn.id = idN;
    nIn.placeholder = "e.g. deploy-alerts";
    bindDraft(nIn, "wh_add", "name", "");
    fName.append(lN, nIn);

    const fKind = el("div", "ch-field");
    const idK = nextId("wh-kind");
    const lK = el("label", "", "Platform format");
    lK.htmlFor = idK;
    const kSel = el("select", "ch-sel");
    kSel.id = idK;
    for (const [kv, kl] of [
      ["auto", "Auto-detect from URL"],
      ["teams", "Microsoft Teams (Adaptive Card)"],
      ["googlechat", "Google Chat"],
      ["slack", "Slack Incoming Webhook"],
      ["discord", "Discord Webhook"],
      ["ntfy", "ntfy push notification"],
      ["json", "Generic JSON POST"],
    ]) {
      const o = document.createElement("option");
      o.value = kv;
      o.textContent = kl;
      kSel.append(o);
    }
    bindDraft(kSel, "wh_add", "kind", "auto");
    fKind.append(lK, kSel);

    const fNote = el("div", "ch-field");
    const idNt = nextId("wh-note");
    const lNt = el("label", "", "Note (optional)");
    lNt.htmlFor = idNt;
    const noteIn = el("input", "ch-in");
    noteIn.id = idNt;
    noteIn.placeholder = "e.g. #engineering-deploys";
    bindDraft(noteIn, "wh_add", "note", "");
    fNote.append(lNt, noteIn);
    grid.append(fName, fKind, fNote);
    form.append(grid);

    const fUrl = el("div", "ch-field");
    const idU = nextId("wh-url");
    const lU = el("label", "", "Webhook URL");
    lU.htmlFor = idU;
    const urlIn = el("input", "ch-in");
    urlIn.id = idU;
    urlIn.type = "password";
    urlIn.placeholder = "https://hooks.slack.com/services/…  or  https://chat.googleapis.com/…  or  https://ntfy.sh/…";
    bindDraft(urlIn, "wh_add", "url", "");
    fUrl.append(lU, urlIn);
    form.append(fUrl);

    const evWrap = el("div", "ch-toggles");
    const evChecks = {};
    for (const [ek, elbl, def] of [
      ["done", "Task finished", true],
      ["failed", "Task failed", true],
      ["budget", "Budget reached", true],
      ["crew", "Crew alerts", false],
      ["schedule", "Scheduled tasks", false],
    ]) {
      const l = el("label", "ch-check");
      const c = document.createElement("input");
      c.type = "checkbox";
      bindDraft(c, "wh_add", `ev_${ek}`, def);
      evChecks[ek] = c;
      l.append(c, document.createTextNode(elbl));
      evWrap.append(l);
    }
    const aiLbl = el("label", "ch-check");
    const aiChk = document.createElement("input");
    aiChk.type = "checkbox";
    bindDraft(aiChk, "wh_add", "allow_ai_send", false);
    aiLbl.append(aiChk, document.createTextNode("Allow AI to send messages here (asks confirmation unless in Full access)"));
    evWrap.append(aiLbl);
    form.append(evWrap);

    const saveBtn = el("button", "btn primary", "Save Webhook");
    saveBtn.type = "submit";
    saveBtn.style.alignSelf = "flex-start";
    saveBtn.dataset.busyKey = "wh_add";
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      if (!nIn.value.trim() || !urlIn.value.trim()) {
        toast("Enter a short name and webhook URL first.", 3500, true);
        (!nIn.value.trim() ? nIn : urlIn).focus();
        return;
      }
      const events = Object.entries(evChecks).filter(([, c]) => c.checked).map(([k]) => k);
      doAct("notify_add", {
        name: nIn.value.trim(),
        url: urlIn.value.trim(),
        kind: kSel.value,
        events,
        allow_ai_send: aiChk.checked,
        note: noteIn.value.trim(),
      }, { formKey: "wh_add", busyKey: "wh_add" });
    });
    form.append(saveBtn);
    addCard.append(form);
    into.append(addCard);
  }

  function isAlreadyAllowedSender(channel, peerId) {
    if (!channel || !peerId || !Ch.data) return false;
    const sec = Ch.data[channel];
    const senders = sec?.policy?.allowed_senders || [];
    const norm = String(peerId).trim().toLowerCase();
    return senders.some((s) => String(s.id || "").trim().toLowerCase() === norm);
  }

  // ---- 9. PAIRING QUEUE & ACTIVITY LOG ----
  function buildActivityView(into) {
    const p = { name: "Pairing Queue, Health & Activity", icon: "act", cls: "", tagline: "System diagnostics, pending sender approvals, and full inbound/outbound firewall audit log" };
    const totalLogs = (Ch.data.log || []).length;
    const clearBtn = confirmBtn("Clear Log", "Confirm Clear?", "btn small quiet", () => doAct("channels_clear_log"));
    clearBtn.disabled = totalLogs === 0;
    into.append(makeHero(p, "off", `${totalLogs} recorded`, [clearBtn]));

    // System Health & Diagnostics card
    const h = Ch.data.health;
    if (h) {
      const hCard = el("section", "ch-card");
      const hHead = el("div", "ch-card-head");
      hHead.append(el("h2", "", "System Health & Diagnostics"));
      const clearMediaBtn = confirmBtn("Clear Media Cache", "Confirm Clear?", "btn small quiet", () => doAct("channels_clear_media"));
      clearMediaBtn.disabled = !h.media_files;
      hHead.append(clearMediaBtn);
      hCard.append(hHead);

      const grid = el("div", "ch-health-grid");
      const addTile = (title, val, okState) => {
        const t = el("div", `ch-health-tile${okState === "ok" ? " ok" : okState === "warn" ? " warn" : ""}`);
        t.append(el("span", "ch-health-lbl", title), el("strong", "ch-health-val", val));
        grid.append(t);
      };
      addTile("Background Service", h.daemon_running ? "Running" : "Stopped", h.daemon_running ? "ok" : "warn");
      addTile("Node.js (WhatsApp QR)", h.node_version || "Not found", h.node_ok ? "ok" : "");
      const stt = Ch.data.stt || { ready: false, label: "Off" };
      addTile("Voice Note STT", stt.ready ? stt.label : "Off", stt.ready ? "ok" : "");
      addTile("Saved Peer Contexts", `${h.saved_peers || 0} chat${h.saved_peers === 1 ? "" : "s"}`, "ok");
      addTile("Inbound Media Cache", `${h.media_files || 0} files · ${h.media_size || "0 B"}`, "");
      hCard.append(grid);

      const issues = h.issues || [];
      if (issues.length) {
        const warnBox = el("div", "ch-health-issues");
        for (const msg of issues) {
          warnBox.append(el("div", "ch-health-issue", `⚠ ${msg}`));
        }
        hCard.append(warnBox);
      }
      into.append(hCard);
    }

    const pairs = Ch.data.pending_pairs || [];
    if (pairs.length) {
      into.append(buildPendingBanner(pairs));
    } else {
      const card = el("section", "ch-card");
      card.append(el("h2", "", "Pending Pairing Approvals"), el("div", "ch-empty", "No unknown senders waiting for approval."));
      into.append(card);
    }

    const logCard = el("section", "ch-card");
    const head = el("div", "ch-card-head");
    head.append(el("h2", "", "Recent Activity"));
    const seg = el("div", "ch-seg");
    for (const [f, lbl] of [["all", "All"], ["in", "Inbound"], ["out", "Outbound"], ["blocked", "Blocked"]]) {
      const b = el("button", Ch.logFilter === f ? "on" : "", lbl);
      b.type = "button";
      b.addEventListener("click", () => { Ch.logFilter = f; render(true); });
      seg.append(b);
    }
    head.append(seg);
    logCard.append(head);

    const logs = (Ch.data.log || []).filter((e) => Ch.logFilter === "all" || e.direction === Ch.logFilter);
    const list = el("div", "ch-list");
    if (!logs.length) {
      list.append(el("div", "ch-empty", "No channel activity recorded yet."));
    } else {
      for (const e of logs) {
        const row = el("div", "ch-log-row");
        row.append(
          el("span", `ch-dir ${e.direction || "system"}`, e.direction || "event"),
          el("span", "ch-item-id", e.channel || ""),
        );
        const mid = el("div", "ch-log-text");
        mid.append(el("span", "ch-log-peer", e.peer_name && e.peer_name !== e.peer_id ? `${e.peer_name} (${e.peer_id})` : (e.peer_id || e.channel)));
        const msgSpan = el("span", "ch-log-msg", e.text || "");
        if (e.text) msgSpan.title = e.text;
        mid.append(msgSpan);
        row.append(mid);

        const right = el("div", "ch-row");
        if (e.direction === "blocked" && e.peer_id && e.channel && e.channel !== "webhook" && !isAlreadyAllowedSender(e.channel, e.peer_id)) {
          const allow = el("button", "btn small", "Allow");
          allow.type = "button";
          allow.title = `Add ${e.peer_id} to ${e.channel} allowed senders`;
          allow.addEventListener("click", () => doAct("channel_contact_add", { channel: e.channel, list: "inbound", id: e.peer_id, label: e.peer_name || "" }));
          right.append(allow);
        }
        right.append(el("span", "ch-log-time", ago(e.at)));
        row.append(right);
        list.append(row);
      }
    }
    logCard.append(list);
    into.append(logCard);
  }

  // ---- Hook into window.onData ----
  const beforeChannels = window.onData;
  window.onData = function (m) {
    if (beforeChannels) beforeChannels(m);
    if (m.what !== "channels") return;
    Ch.data = m.data || null;
    drawSidebarButton();
    schedulePoll();
    const isActionReply = typeof m.ok === "boolean";
    if (isActionReply) {
      clearTimeout(Ch.busyTimer);
      Ch.busyAct = "";
      if (m.ok && Ch.pendingFormKey) clearDraft(Ch.pendingFormKey);
      Ch.pendingFormKey = "";
    }
    if (Ch.open) render(isActionReply);
  };

  // ---- Mount Sidebar Button & Page Section ----
  const btn = el("button", "btn wide channels-btn");
  btn.id = "open-channels";
  btn.title = "WhatsApp QR Scan, Telegram, Discord, Slack, Matrix, Mattermost, Signal, MS Teams, Google Chat, IRC, Zulip & Webhooks";
  const ico = svgNode(CH_ICONS.hub);
  if (ico) btn.append(ico);
  btn.append(el("span", "hub-lbl", "Channels"));
  const tail = el("span", "tail");
  btn.append(tail);
  btn.addEventListener("click", () => show(!Ch.open));

  const hubs = $("side-hubs");
  if (hubs) hubs.append(btn);
  else {
    const anchor = $("open-crew") || $("new-session");
    if (anchor) anchor.after(btn);
  }

  const section = el("section", "channels");
  section.id = "channels";
  section.hidden = true;
  section.setAttribute("aria-label", "Channels");
  $("main").append(section);

  $("new-session")?.addEventListener("click", () => { if (Ch.open) show(false); });
  $("sessions")?.addEventListener("click", (e) => {
    if (!Ch.open) return;
    if (e.target && e.target.closest(".session .open, button.session")) show(false);
  });

  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !Ch.open || !$("settings").hidden || !$("modal").hidden) return;
    // What is drawn over the page has its Esc first: the file viewer's listener comes after this one (media.js loads last).
    if (document.querySelector(".palette:not([hidden]), .acct-pop:not([hidden]), #media-lightbox:not([hidden])") || $("shell")?.classList.contains("side-open")) return;
    const active = document.activeElement;
    if (active && section.contains(active) && ["INPUT", "TEXTAREA", "SELECT"].includes(active.tagName)) {
      e.stopImmediatePropagation();
      e.preventDefault();
      active.blur();
      return;
    }
    e.stopImmediatePropagation();
    e.preventDefault();
    show(false);
  }, true);

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && Ch.open) ask();
  });

  schedulePoll();
  setTimeout(ask, 1800);

  window.channelsPage = { show, state: Ch };
})();
