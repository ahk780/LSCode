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
  ];

  const Ch = {
    open: false,
    tab: "whatsapp",
    waMode: "qr", // "qr" | "pair_code" | "cloud"
    logFilter: "all",
    data: null,
    timer: null,
    lastSig: "",
  };

  function ask() {
    if (document.hidden || !S.boot || !(S.boot.ready || S.boot.signedIn)) return;
    post({ t: "q", what: "channels" });
  }

  function doAct(what, extra) {
    post({ t: "do", what, ...(extra || {}) });
  }

  function schedulePoll() {
    clearInterval(Ch.timer);
    const waState = Ch.data?.whatsapp?.runtime?.state || "off";
    const linking = ["starting", "installing", "qr_ready", "pair_code_ready", "connecting"].includes(waState);
    const ms = Ch.open ? (linking ? 1500 : 3500) : 30000;
    Ch.timer = setInterval(ask, ms);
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

  function runtimeOf(id) {
    if (!Ch.data) return { state: "off", detail: "" };
    if (id === "whatsapp") return Ch.data.whatsapp?.runtime || { state: "off", detail: "" };
    return Ch.data[id]?.runtime || { state: "off", detail: "" };
  }

  function isConnected(id) {
    if (!Ch.data) return false;
    if (id === "whatsapp") return !!(Ch.data.whatsapp?.enabled && (runtimeOf("whatsapp").state === "connected" || Ch.data.whatsapp?.mode === "cloud_api"));
    return !!(Ch.data[id] && Ch.data[id].enabled);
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
        tail.append(el("span", "live", `${live} live`));
      }
    }
    b.setAttribute("aria-pressed", String(Ch.open));
  }

  function show(on, initialTab) {
    if (on && window.crewPage?.state?.open) {
      window.crewPage.show(false);
    }
    if (initialTab) Ch.tab = initialTab;
    Ch.open = !!on;
    Kept.set("channels", Ch.open);
    $("main").classList.toggle("channels-open", Ch.open);
    $("channels").hidden = !Ch.open;
    drawSidebarButton();
    schedulePoll();
    if (Ch.open) {
      Ch.lastSig = "";
      render(true);
      ask();
    } else {
      $("input")?.focus();
    }
  }

  // Computes a structural signature so polling never blows away focused forms unnecessarily.
  function dataSig(d) {
    if (!d) return "";
    const w = d.whatsapp || {};
    const wr = w.runtime || {};
    return JSON.stringify({
      tab: Ch.tab,
      waMode: Ch.waMode,
      logFilter: Ch.logFilter,
      live: d.live_count,
      pending: (d.pending_pairs || []).map((p) => p.id),
      wa: [w.enabled, w.mode, w.linked_phone, w.self_chat, w.read_receipts, w.typing_indicator, wr.state, wr.detail, wr.pair_code, !!wr.qr_svg, (wr.qr_raw || "").slice(-10), (wr.recent_groups || []).length, w.policy],
      tg: d.telegram,
      dc: d.discord,
      sl: d.slack,
      mx: d.matrix,
      mm: d.mattermost,
      sg: d.signal,
      wh: d.notify,
      logLen: (d.log || []).length,
      logTop: d.log?.[0]?.at || 0,
    });
  }

  // Surgically updates live QR box & status lines while the user is typing in an input.
  function patchLiveNodes() {
    const page = $("channels");
    if (!page || !Ch.data) return;
    const qrSlot = page.querySelector("#wa-qr-live");
    if (qrSlot && Ch.tab === "whatsapp" && Ch.waMode === "qr") {
      const wr = Ch.data.whatsapp?.runtime || {};
      const key = `${wr.state}|${(wr.qr_raw || "").slice(-12)}|${wr.detail || ""}`;
      if (qrSlot.dataset.qrKey !== key) {
        qrSlot.dataset.qrKey = key;
        fillQrBox(qrSlot, wr);
      }
    }
    const stLine = page.querySelector("#wa-status-live");
    if (stLine) {
      const wr = Ch.data.whatsapp?.runtime || {};
      stLine.textContent = wr.detail || "Ready to link.";
      stLine.className = `wa-status-line${wr.state === "connected" ? " ok" : wr.state === "error" ? " err" : ""}`;
    }
    const codeSlot = page.querySelector("#wa-code-live");
    if (codeSlot) {
      const code = Ch.data.whatsapp?.runtime?.pair_code || "";
      if (code) {
        codeSlot.textContent = code;
        codeSlot.hidden = false;
      }
    }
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

  function render(force) {
    const page = $("channels");
    if (!page || !Ch.open) return;
    const sig = dataSig(Ch.data);
    if (!force && sig === Ch.lastSig) return;

    // Never wipe an input the user is actively typing in during a background poll.
    const active = document.activeElement;
    if (!force && active && page.contains(active) && ["INPUT", "TEXTAREA", "SELECT"].includes(active.tagName)) {
      patchLiveNodes();
      return;
    }

    const prevStage = page.querySelector(".ch-stage");
    const keepScroll = prevStage ? prevStage.scrollTop : 0;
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
    livePill.append(el("i"), document.createTextNode(liveN > 0 ? `${liveN} connected` : "None connected"));
    pills.append(livePill);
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
    const refSvg = svgNode(CH_ICONS.refresh);
    if (refSvg) refBtn.append(refSvg);
    refBtn.append(document.createTextNode("Refresh"));
    refBtn.addEventListener("click", () => ask());
    right.append(refBtn);

    head.append(left, center, right);

    // Body: Rail + Stage
    const body = el("div", "ch-body");
    const rail = el("nav", "ch-rail");
    rail.setAttribute("aria-label", "Messaging platforms");

    rail.append(el("div", "ch-rail-sec", "Messaging Channels"));
    for (const p of PLATFORMS) {
      const st = statusSummary(p.id);
      const b = el("button", `ch-nav-btn${Ch.tab === p.id ? " on" : ""}`);
      b.type = "button";
      b.dataset.tab = p.id;
      const meta = el("span", "ch-nav-meta");
      meta.append(el("span", "ch-nav-name", p.name), el("span", "ch-nav-sub", st.label));
      const dot = el("span", `ch-dot${st.dot ? " " + st.dot : ""}`);
      b.append(iconSpan(`ch-nav-ico ${p.cls}`, CH_ICONS[p.icon]), meta, dot);
      b.addEventListener("click", () => { Ch.tab = p.id; render(true); });
      rail.append(b);
    }

    rail.append(el("div", "ch-rail-sec", "Alerts & Control"));
    // Webhooks nav item
    {
      const nCount = (Ch.data?.notify || []).length;
      const b = el("button", `ch-nav-btn${Ch.tab === "webhooks" ? " on" : ""}`);
      b.type = "button";
      const meta = el("span", "ch-nav-meta");
      meta.append(el("span", "ch-nav-name", "Webhooks & Alerts"), el("span", "ch-nav-sub", nCount ? `${nCount} configured` : "Teams, GChat, Slack…"));
      b.append(iconSpan("ch-nav-ico c-wh", CH_ICONS.wh), meta, el("span", `ch-dot${nCount ? " on" : ""}`));
      b.addEventListener("click", () => { Ch.tab = "webhooks"; render(true); });
      rail.append(b);
    }
    // Activity & Pairing Queue nav item
    {
      const b = el("button", `ch-nav-btn${Ch.tab === "activity" ? " on" : ""}`);
      b.type = "button";
      const meta = el("span", "ch-nav-meta");
      meta.append(el("span", "ch-nav-name", "Pairing & Activity"), el("span", "ch-nav-sub", pendN ? `${pendN} awaiting approval` : `${(Ch.data?.log || []).length} events`));
      b.append(iconSpan("ch-nav-ico", CH_ICONS.act), meta);
      if (pendN > 0) b.append(el("span", "ch-cnt", String(pendN)));
      b.addEventListener("click", () => { Ch.tab = "activity"; render(true); });
      rail.append(b);
    }

    const stage = el("div", "ch-stage");
    const stageIn = el("div", "ch-stage-in");

    if (!Ch.data) {
      stageIn.append(el("div", "ch-empty", "Loading Channels status…"));
    } else {
      // Pending approvals banner for the active channel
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
      else if (Ch.tab === "webhooks") buildWebhooksView(stageIn);
      else if (Ch.tab === "activity") buildActivityView(stageIn);
    }

    stage.append(stageIn);
    body.append(rail, stage);
    page.append(head, body);
    stage.scrollTop = keepScroll;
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

  // ---- 1. WHATSAPP STUDIO ----
  function buildWhatsAppView(into) {
    const p = PLATFORMS[0];
    const wa = Ch.data.whatsapp || {};
    const rt = wa.runtime || { state: "off", detail: "" };
    const connected = !!(wa.enabled && (rt.state === "connected" || wa.mode === "cloud_api"));

    const rightBtns = [];
    if (connected) {
      if (wa.mode === "qr") {
        const gBtn = el("button", "btn small", "Refresh Groups");
        gBtn.type = "button";
        gBtn.addEventListener("click", () => doAct("wa_list_groups"));
        rightBtns.push(gBtn);
      }
      if (wa.linked_phone) {
        const testBtn = el("button", "btn small", "Test Myself");
        testBtn.type = "button";
        testBtn.addEventListener("click", () => doAct("channel_test_send", { channel: "whatsapp", target: wa.linked_phone, message: "Hello from LS Code WhatsApp — your link works!" }));
        rightBtns.push(testBtn);
      }
      const offBtn = el("button", "btn small quiet", "Unlink Device");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("wa_disconnect"));
      rightBtns.push(offBtn);
    } else if (wa.enabled) {
      const stopBtn = el("button", "btn small quiet", "Cancel");
      stopBtn.type = "button";
      stopBtn.addEventListener("click", () => doAct("wa_disconnect"));
      rightBtns.push(stopBtn);
    }

    const stLabel = connected
      ? (rt.linked_as || (wa.linked_phone ? `+${wa.linked_phone}` : "Connected"))
      : rt.state === "qr_ready" ? "Ready to scan"
      : rt.state === "pair_code_ready" ? "Pairing code ready"
      : rt.state === "installing" ? "Installing engine…"
      : rt.state === "connecting" || rt.state === "starting" ? "Connecting…"
      : rt.state === "error" ? "Needs attention"
      : "Not linked";

    const hero = makeHero(p, connected ? "connected" : rt.state, stLabel, rightBtns);

    if (!connected) {
      // Segmented mode switcher: Scan QR | Phone Code | Cloud API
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
        const qrBox = el("div", "wa-qr-box");
        qrBox.id = "wa-qr-live";
        fillQrBox(qrBox, rt);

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
        stLine.textContent = rt.detail || (Ch.data.node_version ? `Node.js ${Ch.data.node_version} detected — ready for instant QR scan.` : "Node.js 18+ is needed for QR scan (or use Business Cloud API tab).");
        steps.append(stLine);

        const btnRow = el("div", "ch-row");
        const linkBtn = el("button", "btn primary", wa.enabled ? "Refresh QR Code" : "Link WhatsApp (Show QR)");
        linkBtn.type = "button";
        linkBtn.addEventListener("click", () => doAct("wa_start_link", { fresh: !!wa.enabled }));
        btnRow.append(linkBtn);
        if (wa.has_auth && !wa.enabled) {
          const reconBtn = el("button", "btn", "Reconnect Saved Session");
          reconBtn.type = "button";
          reconBtn.addEventListener("click", () => doAct("wa_start_link", { fresh: false }));
          btnRow.append(reconBtn);
        }
        steps.append(btnRow);
        studio.append(qrBox, steps);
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

        const row = el("div", "ch-row-grow");
        const ph = el("input", "ch-in");
        ph.type = "tel";
        ph.placeholder = "+1 555 123 4567";
        ph.autocomplete = "off";
        const go = el("button", "btn primary", "Get 8-Digit Code");
        go.type = "button";
        go.addEventListener("click", () => {
          if (!ph.value.trim()) return toast("Enter your WhatsApp phone number with country code.", 3500, true);
          doAct("wa_request_pair_code", { phone: ph.value.trim() });
        });
        row.append(ph, go);
        hero.append(row);

        const codeEl = el("div", "wa-code-display", rt.pair_code || "");
        codeEl.id = "wa-code-live";
        codeEl.hidden = !rt.pair_code;
        hero.append(codeEl);

        const pairHint =
          rt.state === "pair_code_ready" || rt.state === "error" || rt.state === "installing"
            ? rt.detail
            : rt.pair_code
              ? "On your phone: WhatsApp → Linked Devices → Link with phone number instead → enter this code."
              : "Enter your full phone number with country code above and click Get 8-Digit Code.";
        const st = el("div", `wa-status-line${rt.state === "error" ? " err" : ""}`, pairHint);
        st.id = "wa-status-live";
        hero.append(st);
      } else {
        const box = el("div", "ch-guide");
        box.append(el("strong", "", "WhatsApp Business Cloud API (Meta Graph API v21.0)"));
        box.append(el("p", "ch-card-desc", "Ideal for teams or devices without Node.js. Sends outbound messages via Meta's official Cloud API; token is stored in your OS keychain."));
        hero.append(box);

        const grid = el("div", "ch-grid");
        const f1 = el("div", "ch-field");
        f1.append(el("label", "", "Phone Number ID"));
        const pid = el("input", "ch-in");
        pid.placeholder = "e.g. 109876543210987";
        pid.value = wa.cloud_phone_id || "";
        f1.append(pid);

        const f2 = el("div", "ch-field");
        f2.append(el("label", "", "Permanent Access Token"));
        const tok = el("input", "ch-in");
        tok.type = "password";
        tok.placeholder = "EAAG…";
        f2.append(tok);
        grid.append(f1, f2);
        hero.append(grid);

        const saveBtn = el("button", "btn primary", "Save Cloud API");
        saveBtn.type = "button";
        saveBtn.style.alignSelf = "flex-start";
        saveBtn.addEventListener("click", () => doAct("wa_cloud_save", { phone_id: pid.value.trim(), token: tok.value.trim() }));
        hero.append(saveBtn);
      }
    } else {
      // Connected quick toggles
      const toggles = el("div", "ch-toggles");
      const addToggle = (label, checked, key) => {
        const l = el("label", "ch-check");
        const c = document.createElement("input");
        c.type = "checkbox";
        c.checked = !!checked;
        c.addEventListener("change", () => doAct("channel_save_policy", { channel: "whatsapp", [key]: c.checked }));
        l.append(c, document.createTextNode(label));
        toggles.append(l);
      };
      addToggle("Allow messaging myself (Message Yourself chat)", wa.self_chat, "self_chat");
      addToggle("Show typing indicator", wa.typing_indicator, "typing_indicator");
      addToggle("Send read receipts", wa.read_receipts, "read_receipts");
      addToggle("Receive Crew & Schedule alerts", wa.policy?.send_alerts, "send_alerts");
      hero.append(toggles);
    }

    into.append(hero);

    // Always show Outbound Firewall, Inbound Access & Workspace sections once enabled or configured!
    if (wa.configured || wa.enabled) {
      buildOutboundCard(into, "whatsapp", wa.policy || {}, {
        idPlaceholder: "+15551234567 or group JID",
        idHint: "Phone number with country code (e.g. +15551234567) or WhatsApp group",
        groups: rt.recent_groups || [],
        selfHint: wa.linked_phone ? `Your linked number (+${wa.linked_phone}) can also be reached via target "self".` : "",
      });
      buildInboundCard(into, "whatsapp", wa.policy || {}, {
        senderPlaceholder: "+15551234567",
        groupPlaceholder: "1203630...@g.us",
        groups: rt.recent_groups || [],
      });
      buildWorkspaceCard(into, "whatsapp", wa.policy || {});
    }
  }

  // ---- 2. TELEGRAM VIEW ----
  function buildTelegramView(into) {
    const p = PLATFORMS[1];
    const t = Ch.data.telegram;
    const rt = runtimeOf("telegram");
    const btns = [];
    if (t) {
      const codeBtn = el("button", "btn small", "New Pair Code");
      codeBtn.type = "button";
      codeBtn.addEventListener("click", () => doAct("telegram_code"));
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("telegram_off"));
      btns.push(codeBtn, offBtn);
    }
    const stLabel = !t ? "Not connected" : t.paired ? `Paired with ${t.chat || "your chat"}` : "Waiting to pair";
    const hero = makeHero(p, t ? (t.paired ? "connected" : "connecting") : "off", stLabel, btns);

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

      const row = el("div", "ch-row-grow");
      const inp = el("input", "ch-in");
      inp.type = "password";
      inp.placeholder = "123456789:AAE… (BotFather token)";
      const go = el("button", "btn primary", "Connect Telegram");
      go.type = "button";
      go.addEventListener("click", () => doAct("telegram_connect", { token: inp.value.trim() }));
      row.append(inp, go);
      hero.append(row);
    } else {
      const info = el("div", "wa-status-line" + (t.paired ? " ok" : ""));
      if (t.paired) {
        info.textContent = `Bot @${t.bot} · Primary chat: ${t.chat || t.chat_id} · ${rt.detail || "Listening"}`;
      } else if (t.code) {
        info.textContent = `Open @${t.bot} in Telegram and send:  /pair ${t.code}`;
      } else {
        info.textContent = `Bot @${t.bot} connected. Click "New Pair Code" above to pair a chat.`;
      }
      hero.append(info);
    }
    into.append(hero);

    if (t) {
      buildOutboundCard(into, "telegram", t.policy || {}, {
        idPlaceholder: "Telegram Chat ID (e.g. 123456789 or -100123456)",
        idHint: "Numeric user or group chat ID",
        selfHint: t.chat_id ? `Your paired chat (${t.chat_id}) is also available as target "self".` : "",
      });
      buildInboundCard(into, "telegram", t.policy || {}, {
        senderPlaceholder: "Telegram User ID (e.g. 123456789)",
        groupPlaceholder: "Group Chat ID (e.g. -100123456789)",
      });
      buildWorkspaceCard(into, "telegram", t.policy || {});
    }
  }

  // ---- 3. DISCORD VIEW ----
  function buildDiscordView(into) {
    const p = PLATFORMS[2];
    const d = Ch.data.discord;
    const rt = runtimeOf("discord");
    const btns = [];
    if (d) {
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("discord_off"));
      btns.push(offBtn);
    }
    const hero = makeHero(p, d ? rt.state || "connected" : "off", d ? (rt.detail || d.bot_name) : "Not connected", btns);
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

      const row = el("div", "ch-row-grow");
      const inp = el("input", "ch-in");
      inp.type = "password";
      inp.placeholder = "Discord Bot Token";
      const go = el("button", "btn primary", "Connect Discord");
      go.type = "button";
      go.addEventListener("click", () => doAct("discord_connect", { token: inp.value.trim() }));
      row.append(inp, go);
      hero.append(row);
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
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("slack_off"));
      btns.push(offBtn);
    }
    const hero = makeHero(p, s ? rt.state || "connected" : "off", s ? `${s.bot_name} (${s.team_name})` : "Not connected", btns);
    if (!s) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect a Slack App using Socket Mode (works behind NAT/firewalls)"));
      const ol = document.createElement("ol");
      for (const line of [
        "At api.slack.com/apps create an app and enable Socket Mode → generate an App-Level Token (xapp-...) with connections:write.",
        "Under Event Subscriptions enable message.im & app_mention; enable Interactivity for approval buttons.",
        "Under OAuth & Permissions add chat:write, im:history, app_mentions:read, im:write → Install to Workspace and copy Bot Token (xoxb-...).",
      ]) {
        const li = document.createElement("li");
        li.textContent = line;
        ol.append(li);
      }
      guide.append(ol);
      hero.append(guide);

      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      f1.append(el("label", "", "Bot User OAuth Token (xoxb-)"));
      const bt = el("input", "ch-in");
      bt.type = "password";
      bt.placeholder = "xoxb-…";
      f1.append(bt);

      const f2 = el("div", "ch-field");
      f2.append(el("label", "", "App-Level Token (xapp-)"));
      const at = el("input", "ch-in");
      at.type = "password";
      at.placeholder = "xapp-1-…";
      f2.append(at);
      grid.append(f1, f2);
      hero.append(grid);

      const go = el("button", "btn primary", "Connect Slack");
      go.type = "button";
      go.style.alignSelf = "flex-start";
      go.addEventListener("click", () => doAct("slack_connect", { bot_token: bt.value.trim(), app_token: at.value.trim() }));
      hero.append(go);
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
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("matrix_off"));
      btns.push(offBtn);
    }
    const hero = makeHero(p, m ? rt.state || "connected" : "off", m ? m.user_id : "Not connected", btns);
    if (!m) {
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      f1.append(el("label", "", "Homeserver URL"));
      const hs = el("input", "ch-in");
      hs.placeholder = "https://matrix.org";
      hs.value = "https://matrix.org";
      f1.append(hs);

      const f2 = el("div", "ch-field");
      f2.append(el("label", "", "Access Token"));
      const tok = el("input", "ch-in");
      tok.type = "password";
      tok.placeholder = "syt_… (Element → Settings → Help & About)";
      f2.append(tok);
      grid.append(f1, f2);
      hero.append(grid);

      const go = el("button", "btn primary", "Connect Matrix");
      go.type = "button";
      go.style.alignSelf = "flex-start";
      go.addEventListener("click", () => doAct("matrix_connect", { homeserver: hs.value.trim(), token: tok.value.trim() }));
      hero.append(go);
    }
    into.append(hero);

    if (m) {
      buildOutboundCard(into, "matrix", m.policy || {}, {
        idPlaceholder: "Room ID (!abc123:matrix.org)",
        idHint: "Internal Matrix Room ID (Room Settings → Advanced)",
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
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("mattermost_off"));
      btns.push(offBtn);
    }
    const hero = makeHero(p, m ? rt.state || "connected" : "off", m ? `@${m.username}` : "Not connected", btns);
    if (!m) {
      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      f1.append(el("label", "", "Mattermost Server URL"));
      const url = el("input", "ch-in");
      url.placeholder = "https://chat.company.com";
      f1.append(url);

      const f2 = el("div", "ch-field");
      f2.append(el("label", "", "Bot / Personal Access Token"));
      const tok = el("input", "ch-in");
      tok.type = "password";
      tok.placeholder = "Mattermost access token";
      f2.append(tok);
      grid.append(f1, f2);
      hero.append(grid);

      const go = el("button", "btn primary", "Connect Mattermost");
      go.type = "button";
      go.style.alignSelf = "flex-start";
      go.addEventListener("click", () => doAct("mattermost_connect", { server_url: url.value.trim(), token: tok.value.trim() }));
      hero.append(go);
    }
    into.append(hero);

    if (m) {
      buildOutboundCard(into, "mattermost", m.policy || {}, {
        idPlaceholder: "Mattermost Channel ID",
        idHint: "26-character channel ID",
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
      const offBtn = el("button", "btn small quiet", "Disconnect");
      offBtn.type = "button";
      offBtn.addEventListener("click", () => doAct("signal_off"));
      btns.push(offBtn);
    }
    const hero = makeHero(p, s ? rt.state || "connected" : "off", s ? s.phone_number : "Not connected", btns);
    if (!s) {
      const guide = el("div", "ch-guide");
      guide.append(el("strong", "", "Connect Signal via local signal-cli-rest-api"));
      guide.append(el("p", "ch-card-desc", "Run bbernhard/signal-cli-rest-api locally (e.g. Docker on port 8080), register or link your Signal number there, then connect below."));
      hero.append(guide);

      const grid = el("div", "ch-grid");
      const f1 = el("div", "ch-field");
      f1.append(el("label", "", "signal-cli-rest-api URL"));
      const url = el("input", "ch-in");
      url.placeholder = "http://127.0.0.1:8080";
      url.value = "http://127.0.0.1:8080";
      f1.append(url);

      const f2 = el("div", "ch-field");
      f2.append(el("label", "", "Registered Signal Phone Number"));
      const ph = el("input", "ch-in");
      ph.placeholder = "+15551234567";
      f2.append(ph);
      grid.append(f1, f2);
      hero.append(grid);

      const go = el("button", "btn primary", "Connect Signal");
      go.type = "button";
      go.style.alignSelf = "flex-start";
      go.addEventListener("click", () => doAct("signal_connect", { api_url: url.value.trim(), phone: ph.value.trim() }));
      hero.append(go);
    }
    into.append(hero);

    if (s) {
      buildOutboundCard(into, "signal", s.policy || {}, {
        idPlaceholder: "+15551234567 or group.<id>",
        idHint: "Phone number with country code or Signal group ID",
      });
      buildInboundCard(into, "signal", s.policy || {}, {
        senderPlaceholder: "+15551234567",
        groupPlaceholder: "group.<id>",
      });
      buildWorkspaceCard(into, "signal", s.policy || {});
    }
  }

  // ---- SHARED CARD 1: WHERE AI CAN CONTACT (OUTBOUND FIREWALL) ----
  function buildOutboundCard(into, channel, policy, opts) {
    const card = el("section", "ch-card");
    const head = el("div", "ch-card-head");
    const left = el("div");
    left.append(
      el("h2", "", "Where AI Can Contact (Outbound Firewall)"),
      el("p", "ch-card-desc", "Strict recipient allowlist: the AI can ONLY send messages to contacts listed here. Unlisted numbers or channels are always blocked.")
    );
    const meter = el("span", "ch-badge", `${policy.sent_today || 0} / ${policy.daily_outbound_limit || 25} sent today`);
    head.append(left, meter);
    card.append(head);

    // Policy + Daily Limit + Quiet Hours
    const grid = el("div", "ch-grid-3");
    const fPol = el("div", "ch-field");
    fPol.append(el("label", "", "Outbound permission"));
    const selPol = el("select", "ch-sel");
    for (const [v, t] of [
      ["disabled", "Disabled — AI cannot send"],
      ["ask_first", "Ask before every message"],
      ["allowlist_auto", "Allowlist Auto (per-contact)"],
    ]) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = t;
      o.selected = (policy.outbound_policy || "ask_first") === v;
      selPol.append(o);
    }
    selPol.addEventListener("change", () => doAct("channel_save_policy", { channel, outbound_policy: selPol.value }));
    fPol.append(selPol);

    const fLim = el("div", "ch-field");
    fLim.append(el("label", "", "Daily limit (messages/day)"));
    const limIn = el("input", "ch-in");
    limIn.type = "number";
    limIn.min = "0";
    limIn.max = "500";
    limIn.value = String(policy.daily_outbound_limit ?? 25);
    limIn.addEventListener("change", () => doAct("channel_save_policy", { channel, daily_outbound_limit: Number(limIn.value) || 0 }));
    fLim.append(limIn);

    const fQuiet = el("div", "ch-field");
    fQuiet.append(el("label", "", "Quiet hours (HH:MM – HH:MM)"));
    const qRow = el("div", "ch-row");
    const q1 = el("input", "ch-in");
    q1.style.width = "88px";
    q1.placeholder = "22:00";
    q1.value = policy.quiet_start || "";
    const q2 = el("input", "ch-in");
    q2.style.width = "88px";
    q2.placeholder = "07:00";
    q2.value = policy.quiet_end || "";
    const saveQ = () => doAct("channel_save_policy", { channel, quiet_start: q1.value.trim(), quiet_end: q2.value.trim() });
    q1.addEventListener("change", saveQ);
    q2.addEventListener("change", saveQ);
    qRow.append(q1, el("span", "muted", "to"), q2);
    fQuiet.append(qRow);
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
        top.append(
          el("span", "ch-item-name", c.label || c.target),
          el("span", "ch-item-id", c.target),
          el("span", `ch-mode-tag ${c.mode === "auto" ? "auto" : "ask"}`, c.mode === "auto" ? "Auto-send" : "Ask first")
        );
        info.append(top);
        if (c.note) info.append(el("div", "ch-item-note", c.note));
        const acts = el("div", "ch-item-acts");
        const test = el("button", "btn small", "Test");
        test.type = "button";
        test.addEventListener("click", () => doAct("channel_test_send", { channel, target: c.target, message: `Hello ${c.label || ""}! Test message from LS Code.`.trim() }));
        const rm = el("button", "btn small quiet", "Remove");
        rm.type = "button";
        rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "outbound", id: c.target }));
        acts.append(test, rm);
        row.append(info, acts);
        list.append(row);
      }
    }
    card.append(list);

    // Add Outbound Contact Bar
    const addBar = el("div", "ch-add-bar");
    const idIn = el("input", "ch-in");
    idIn.placeholder = opts.idPlaceholder || "Phone or ID";
    const lblIn = el("input", "ch-in");
    lblIn.placeholder = "Label (e.g. Ops Lead)";
    const noteIn = el("input", "ch-in");
    noteIn.placeholder = "Note for AI (optional)";
    const modeSel = el("select", "ch-sel");
    for (const [mv, ml] of [["ask", "Ask first"], ["auto", "Auto"]]) {
      const o = document.createElement("option");
      o.value = mv;
      o.textContent = ml;
      modeSel.append(o);
    }
    const addBtn = el("button", "btn small primary", "Add contact");
    addBtn.type = "button";
    addBtn.addEventListener("click", () => {
      if (!idIn.value.trim()) return toast("Enter a phone number or ID first.", 3200, true);
      doAct("channel_contact_add", {
        channel,
        list: "outbound",
        id: idIn.value.trim(),
        label: lblIn.value.trim(),
        note: noteIn.value.trim(),
        mode: modeSel.value,
      });
    });
    addBar.append(idIn, lblIn, noteIn, modeSel, addBtn);
    card.append(addBar);

    // Quick-pick from synced WhatsApp groups
    if (opts.groups && opts.groups.length) {
      const gRow = el("div", "ch-row");
      const gSel = el("select", "ch-sel");
      gSel.style.maxWidth = "290px";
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
        idIn.value = gSel.value;
        lblIn.value = gSel.options[gSel.selectedIndex]?.textContent || "";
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
    fDm.append(el("label", "", "Direct messages"));
    const dmSel = el("select", "ch-sel");
    for (const [v, t] of [
      ["self_only", "Self-chat & allowlist only"],
      ["pairing", "Pairing approval (unknowns get code)"],
      ["allowlist", "Allowed senders only (silent drop)"],
      ["open", "Open (anyone can message)"],
    ]) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = t;
      o.selected = (policy.dm_policy || "pairing") === v;
      dmSel.append(o);
    }
    dmSel.addEventListener("change", () => doAct("channel_save_policy", { channel, dm_policy: dmSel.value }));
    fDm.append(dmSel);

    const fGrp = el("div", "ch-field");
    fGrp.append(el("label", "", "Group chats"));
    const grpSel = el("select", "ch-sel");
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
    fGrp.append(grpSel);

    const fPre = el("div", "ch-field");
    fPre.append(el("label", "", "Trigger prefix (optional)"));
    const preIn = el("input", "ch-in");
    preIn.placeholder = "e.g. !ai (blank = all)";
    preIn.value = policy.trigger_prefix || "";
    preIn.addEventListener("change", () => doAct("channel_save_policy", { channel, trigger_prefix: preIn.value.trim() }));
    fPre.append(preIn);

    grid.append(fDm, fGrp, fPre);
    card.append(grid);

    // Allowed Senders list
    card.append(el("label", "", "Allowed inbound senders"));
    const sList = el("div", "ch-list");
    const senders = policy.allowed_senders || [];
    if (!senders.length) {
      sList.append(el("div", "ch-empty", "No additional allowed senders yet."));
    } else {
      for (const s of senders) {
        const row = el("div", "ch-item");
        const info = el("div", "ch-item-info");
        const top = el("div", "ch-item-top");
        top.append(el("span", "ch-item-name", s.label || s.id), el("span", "ch-item-id", s.id));
        info.append(top);
        if (s.note) info.append(el("div", "ch-item-note", s.note));
        const rm = el("button", "btn small quiet", "Remove");
        rm.type = "button";
        rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "inbound", id: s.id }));
        row.append(info, rm);
        sList.append(row);
      }
    }
    card.append(sList);

    const addS = el("div", "ch-add-bar simple");
    const sId = el("input", "ch-in");
    sId.placeholder = opts.senderPlaceholder || "Sender phone / ID";
    const sLbl = el("input", "ch-in");
    sLbl.placeholder = "Name (e.g. Ali)";
    const sNote = el("input", "ch-in");
    sNote.placeholder = "Note (optional)";
    const sBtn = el("button", "btn small", "Allow sender");
    sBtn.type = "button";
    sBtn.addEventListener("click", () => {
      if (!sId.value.trim()) return;
      doAct("channel_contact_add", { channel, list: "inbound", id: sId.value.trim(), label: sLbl.value.trim(), note: sNote.value.trim() });
    });
    addS.append(sId, sLbl, sNote, sBtn);
    card.append(addS);

    // Allowed Groups list (when group_policy != disabled)
    if (policy.group_policy && policy.group_policy !== "disabled") {
      card.append(el("label", "", "Allowed groups / channels"));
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
          const rm = el("button", "btn small quiet", "Remove");
          rm.type = "button";
          rm.addEventListener("click", () => doAct("channel_contact_remove", { channel, list: "groups", id: g.id }));
          row.append(info, rm);
          gList.append(row);
        }
      }
      card.append(gList);

      const addG = el("div", "ch-add-bar simple");
      const gId = el("input", "ch-in");
      gId.placeholder = opts.groupPlaceholder || "Group ID";
      const gLbl = el("input", "ch-in");
      gLbl.placeholder = "Group name";
      const gNote = el("input", "ch-in");
      gNote.placeholder = "Note (optional)";
      const gBtn = el("button", "btn small", "Allow group");
      gBtn.type = "button";
      gBtn.addEventListener("click", () => {
        if (!gId.value.trim()) return;
        doAct("channel_contact_add", { channel, list: "groups", id: gId.value.trim(), label: gLbl.value.trim(), note: gNote.value.trim() });
      });
      addG.append(gId, gLbl, gNote, gBtn);
      card.append(addG);

      if (opts.groups && opts.groups.length) {
        const pick = el("select", "ch-sel");
        pick.style.maxWidth = "290px";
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
          gId.value = pick.value;
          gLbl.value = pick.options[pick.selectedIndex]?.textContent || "";
        });
        card.append(pick);
      }
    }

    into.append(card);
  }

  // ---- SHARED CARD 3: WORKSPACE & PERMISSION MODE ----
  function buildWorkspaceCard(into, channel, policy) {
    const card = el("section", "ch-card");
    card.append(
      el("h2", "", "Workspace & Execution Mode"),
      el("p", "ch-card-desc", "Choose which folder tasks from this channel run in, and how much the AI can do without asking.")
    );
    const grid = el("div", "ch-grid");
    const fDir = el("div", "ch-field");
    fDir.append(el("label", "", "Project folder"));
    const dRow = el("div", "ch-row-grow");
    const dirIn = el("input", "ch-in");
    dirIn.value = policy.folder || Ch.data?.cwd || "";
    dirIn.addEventListener("change", () => doAct("channel_save_policy", { channel, folder: dirIn.value.trim() }));
    const pickBtn = el("button", "btn small", "Choose…");
    pickBtn.type = "button";
    pickBtn.addEventListener("click", () => doAct("channel_pick_folder", { channel }));
    dRow.append(dirIn, pickBtn);
    fDir.append(dRow);

    const fMode = el("div", "ch-field");
    fMode.append(el("label", "", "Default permission mode"));
    const mSel = el("select", "ch-sel");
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
    fMode.append(mSel);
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
        const evText = (n.events && n.events.length) ? `Events: ${n.events.join(", ")}` : "Events: done, failed, budget";
        info.append(top, el("div", "ch-item-note", n.note ? `${evText} · ${n.note}` : evText));

        const acts = el("div", "ch-item-acts");
        const aiBtn = el("button", "btn small", n.allow_ai_send ? "Disable AI" : "Allow AI");
        aiBtn.type = "button";
        aiBtn.addEventListener("click", () => doAct("notify_toggle_ai", { name: n.name, allow: !n.allow_ai_send }));
        const tBtn = el("button", "btn small", "Test");
        tBtn.type = "button";
        tBtn.addEventListener("click", () => doAct("notify_test", { name: n.name }));
        const rm = el("button", "btn small quiet", "Remove");
        rm.type = "button";
        rm.addEventListener("click", () => doAct("notify_remove", { name: n.name }));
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
    const grid = el("div", "ch-grid-3");
    const fName = el("div", "ch-field");
    fName.append(el("label", "", "Short name"));
    const nIn = el("input", "ch-in");
    nIn.placeholder = "e.g. deploy-alerts";
    fName.append(nIn);

    const fKind = el("div", "ch-field");
    fKind.append(el("label", "", "Platform format"));
    const kSel = el("select", "ch-sel");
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
    fKind.append(kSel);

    const fNote = el("div", "ch-field");
    fNote.append(el("label", "", "Note (optional)"));
    const noteIn = el("input", "ch-in");
    noteIn.placeholder = "e.g. #engineering-deploys";
    fNote.append(noteIn);
    grid.append(fName, fKind, fNote);
    addCard.append(grid);

    const fUrl = el("div", "ch-field");
    fUrl.append(el("label", "", "Webhook URL"));
    const urlIn = el("input", "ch-in");
    urlIn.type = "password";
    urlIn.placeholder = "https://hooks.slack.com/services/…  or  https://chat.googleapis.com/…  or  https://ntfy.sh/…";
    fUrl.append(urlIn);
    addCard.append(fUrl);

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
      c.checked = def;
      evChecks[ek] = c;
      l.append(c, document.createTextNode(elbl));
      evWrap.append(l);
    }
    const aiLbl = el("label", "ch-check");
    const aiChk = document.createElement("input");
    aiChk.type = "checkbox";
    aiLbl.append(aiChk, document.createTextNode("Allow AI to send messages here (asks confirmation)"));
    evWrap.append(aiLbl);
    addCard.append(evWrap);

    const saveBtn = el("button", "btn primary", "Save Webhook");
    saveBtn.type = "button";
    saveBtn.style.alignSelf = "flex-start";
    saveBtn.addEventListener("click", () => {
      const events = Object.entries(evChecks).filter(([, c]) => c.checked).map(([k]) => k);
      doAct("notify_add", {
        name: nIn.value.trim(),
        url: urlIn.value.trim(),
        kind: kSel.value,
        events,
        allow_ai_send: aiChk.checked,
        note: noteIn.value.trim(),
      });
    });
    addCard.append(saveBtn);
    into.append(addCard);
  }

  // ---- 9. PAIRING QUEUE & ACTIVITY LOG ----
  function buildActivityView(into) {
    const p = { name: "Pairing Queue & Activity Log", icon: "act", cls: "", tagline: "Approve unknown senders requesting access, and audit every inbound, outbound, and blocked message" };
    const clearBtn = el("button", "btn small quiet", "Clear Log");
    clearBtn.type = "button";
    clearBtn.addEventListener("click", () => doAct("channels_clear_log"));
    into.append(makeHero(p, "off", `${(Ch.data.log || []).length} recorded`, [clearBtn]));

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
        mid.append(el("span", "ch-log-msg", e.text || ""));
        row.append(mid);

        const right = el("div", "ch-row");
        if (e.direction === "blocked" && e.peer_id && e.channel && e.channel !== "webhook") {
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
    if (Ch.open) render(false);
  };

  // ---- Mount Sidebar Button & Page Section ----
  const btn = el("button", "btn wide channels-btn");
  btn.id = "open-channels";
  btn.title = "WhatsApp QR Scan, Telegram, Discord, Slack, Matrix, Mattermost, Signal & Webhooks";
  const ico = svgNode(CH_ICONS.hub);
  if (ico) btn.append(ico);
  btn.append(el("span", "", "Channels"));
  const tail = el("span", "tail");
  tail.style.marginLeft = "auto";
  tail.style.display = "flex";
  btn.append(tail);
  btn.addEventListener("click", () => show(!Ch.open));

  const anchor = $("open-crew") || $("new-session");
  if (anchor) anchor.after(btn);

  const section = el("section", "channels");
  section.id = "channels";
  section.hidden = true;
  section.setAttribute("aria-label", "Channels");
  $("main").append(section);

  $("new-session")?.addEventListener("click", () => { if (Ch.open) show(false); });
  $("sessions")?.addEventListener("click", () => { if (Ch.open) show(false); });

  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !Ch.open || !$("settings").hidden) return;
    if (!$("modal").hidden) return;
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
