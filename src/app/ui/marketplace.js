// LSCode Marketplace Hub: Official MCP Registry, skills.sh Agent Skills, Open Plugin Marketplaces,
// Security-First Pre-Install Inspector & Unified Installed Manager.

(function () {
  const MKT_ICONS = {
    store: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.2" y="2.2" width="4.8" height="4.8" rx="1.2"/><rect x="9" y="2.2" width="4.8" height="4.8" rx="1.2"/><rect x="2.2" y="9" width="4.8" height="4.8" rx="1.2"/><path d="M11.4 9v4.8M9 11.4h4.8"/></svg>',
    back: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M10 3.5L5.5 8 10 12.5"/></svg>',
    menu: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2" y="2.5" width="12" height="11" rx="1.5"/><path d="M6 2.5v11"/></svg>',
    refresh: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.5-3.5L13 6"/><path d="M13 2.8V6H9.8"/></svg>',
    search: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/></svg>',
    disc: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2l1.6 3.7L13.5 7l-3.9 1.3L8 12l-1.6-3.7L2.5 7l3.9-1.3z"/></svg>',
    mcp: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 3v3.5M10.5 3v3.5M3.5 6.5h9v2.2a4.5 4.5 0 0 1-9 0V6.5zM8 13.2V14.5"/></svg>',
    skill: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 3h10v10H3z"/><path d="M5.5 6h5M5.5 8.5h5M5.5 11h3"/></svg>',
    plug: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l5 2.8v6L8 13.8 3 11V5l5-2.8z"/><path d="M3 5l5 2.8L13 5M8 7.8v6"/></svg>',
    inst: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 8.3l3.2 3.2L13 4.7"/></svg>',
  };

  const TABS = [
    { id: "discover", name: "Discover", sub: "Verified picks", icon: "disc", cls: "c-disc" },
    { id: "mcp", name: "MCP Servers", sub: "Official Registry", icon: "mcp", cls: "c-mcp" },
    { id: "skills", name: "Agent Skills", sub: "skills.sh catalog", icon: "skill", cls: "c-skill" },
    { id: "plugins", name: "Plugins", sub: "Open bundles", icon: "plug", cls: "c-plug" },
    { id: "installed", name: "Installed", sub: "Manage & test", icon: "inst", cls: "c-inst" },
  ];

  const SKILL_TOPICS = ["react", "security", "design", "playwright", "python", "rust", "docker", "sql", "nextjs", "stripe"];

  const Mkt = {
    open: false,
    tab: "discover",
    summary: null, // from { t: "data", what: "marketplace" }
    queries: { mcp: "", skills: "", plugins: "", installed: "" },
    mcpFilter: "all", // all | remote | local | nokey
    pluginCat: "all",
    pluginSource: "all",
    showSources: false,
    showBuiltins: false,
    // Live search state per catalog
    mcpRes: { loading: false, loaded: false, items: [], nextCursor: null, error: null },
    skillRes: { loading: false, loaded: false, items: [], error: null },
    pluginRes: { loading: false, loaded: false, items: [], categories: [], error: null },
    reqSeq: 0,
    activeReq: { mcp: 0, skills: 0, plugins: 0, inspect: 0 },
    searchTimer: null,
    testResults: {}, // { [serverName]: { ok, latency_ms, toolsCount, error } }
  };

  function svgNode(svgText) {
    if (!svgText || typeof svgText !== "string") return null;
    try {
      const normalized = svgText.includes("xmlns=")
        ? svgText
        : svgText.replace("<svg", '<svg xmlns="http://www.w3.org/2000/svg"');
      const doc = new DOMParser().parseFromString(normalized, "image/svg+xml");
      const root = doc.documentElement;
      if (root && root.tagName.toLowerCase() === "svg") return document.importNode(root, true);
    } catch {}
    return null;
  }

  function iconSpan(cls, key) {
    const sp = el("span", cls);
    const n = svgNode(MKT_ICONS[key]);
    if (n) sp.append(n);
    return sp;
  }

  function fmtInstalls(n) {
    const num = Number(n || 0);
    if (!num) return "";
    if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(1).replace(/\.0$/, "")}M installs`;
    if (num >= 1_000) return `${(num / 1_000).toFixed(1).replace(/\.0$/, "")}k installs`;
    return `${num} installs`;
  }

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
        b.textContent = confirmLabel || "Confirm?";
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

  function askSummary() {
    if (!S.boot || !(S.boot.ready || S.boot.signedIn)) return;
    post({ t: "q", what: "marketplace" });
  }

  function doMkt(what, extra) {
    post({ t: "do", what, ...(extra || {}) });
  }

  function triggerSearch(tab, appendCursor) {
    const id = ++Mkt.reqSeq;
    Mkt.activeReq[tab] = id;
    if (tab === "mcp") {
      Mkt.mcpRes.loading = true;
      Mkt.mcpRes.error = null;
      post({ t: "q", what: "mkt_search", tab: "mcp", query: Mkt.queries.mcp, cursor: appendCursor || "", filter: Mkt.mcpFilter, req_id: id });
    } else if (tab === "skills") {
      Mkt.skillRes.loading = true;
      Mkt.skillRes.error = null;
      post({ t: "q", what: "mkt_search", tab: "skills", query: Mkt.queries.skills, req_id: id });
    } else if (tab === "plugins") {
      Mkt.pluginRes.loading = true;
      Mkt.pluginRes.error = null;
      post({ t: "q", what: "mkt_search", tab: "plugins", query: Mkt.queries.plugins, category: Mkt.pluginCat, source: Mkt.pluginSource, req_id: id });
    }
    patchResultsArea();
  }

  function ensureTabLoaded(tab) {
    if (tab === "mcp" && !Mkt.mcpRes.loaded && !Mkt.mcpRes.loading) triggerSearch("mcp");
    if (tab === "skills" && !Mkt.skillRes.loaded && !Mkt.skillRes.loading) triggerSearch("skills");
    if (tab === "plugins" && !Mkt.pluginRes.loaded && !Mkt.pluginRes.loading) triggerSearch("plugins");
  }

  function drawSidebarButton() {
    const b = $("open-marketplace");
    if (!b) return;
    const total = Number(Mkt.summary?.total_installed || 0);
    const tail = b.querySelector(".mkt-tail");
    if (tail) {
      tail.textContent = total > 0 ? String(total) : "";
    }
    b.setAttribute("aria-pressed", String(Mkt.open));
  }

  function show(on, initialTab) {
    if (on) {
      if (window.crewPage?.state?.open) window.crewPage.show(false);
      if (window.channelsPage?.state?.open) window.channelsPage.show(false);
    }
    if (initialTab && TABS.some((t) => t.id === initialTab)) Mkt.tab = initialTab;
    Mkt.open = !!on;
    Kept.set("marketplace", Mkt.open);
    $("main").classList.toggle("marketplace-open", Mkt.open);
    $("marketplace").hidden = !Mkt.open;
    drawSidebarButton();
    if (Mkt.open) {
      render(true);
      askSummary();
      ensureTabLoaded(Mkt.tab);
    } else {
      $("input")?.focus();
    }
  }

  // ---- Security-First Pre-Install Inspection Modal ----
  function startInspect(kind, payload, titleLabel) {
    const reqId = ++Mkt.reqSeq;
    Mkt.activeReq.inspect = reqId;
    dialog(`Security Review · ${titleLabel}`, (body) => {
      const box = el("div", "mkt-inspect");
      box.id = "mkt-inspect-slot";
      box.append(el("div", "mkt-note-banner", "Fetching manifest and running static security scan…"));
      body.append(box);
    }, []);
    post({ t: "q", what: "mkt_inspect", kind, req_id: reqId, ...(payload || {}) });
  }

  function renderSecurityBanner(sec) {
    const risk = sec?.risk || "medium";
    const banner = el("div", `mkt-sec-banner ${risk}`);
    const head = el("div", "mkt-sec-head");
    head.append(
      el("span", "", sec?.score_label || "Security review"),
      el("span", `mkt-tag ${risk === "low" ? "ok" : risk === "high" ? "bad" : "warn"}`, `${risk.toUpperCase()} RISK`)
    );
    banner.append(head);

    if (sec?.checks?.length) {
      const list = el("div", "mkt-check-list");
      for (const c of sec.checks) {
        const row = el("div", `mkt-check-item ${c.severity || "info"}`);
        row.append(el("b", "", c.title || ""), document.createTextNode(c.detail || ""));
        list.append(row);
      }
      banner.append(list);
    }

    if (sec?.runtimes?.length) {
      const rTags = el("div", "mkt-tags");
      for (const rt of sec.runtimes) {
        rTags.append(el("span", `mkt-tag ${rt.available ? "ok" : "warn"}`, rt.available ? `${rt.name} installed` : `${rt.name} not found on PATH`));
      }
      banner.append(rTags);
    }
    return banner;
  }

  function showInspectResult(m) {
    if (m.req_id && m.req_id !== Mkt.activeReq.inspect) return;
    if ($("modal")?.hidden) return;
    if (!m.ok || !m.preview) {
      dialog("Inspection Failed", (body) => {
        body.append(el("div", "mkt-note-banner bad", m.error || "Could not inspect this marketplace item."));
      }, []);
      return;
    }

    if (m.kind === "mcp") {
      const ins = m.preview;
      const item = ins.item;
      const sec = ins.security;
      const isHigh = sec.risk === "high";
      let nameIn;
      const envInputs = {};
      const headerInputs = {};
      let ackChk = null;

      dialog(`Inspect & Install MCP · ${item.title}`, (body) => {
        const wrap = el("div", "mkt-inspect");
        wrap.append(renderSecurityBanner(sec));

        // Exact transport preview
        const cmdText = item.url
          ? `URL: ${item.url}`
          : `Command: ${item.command || ""} ${(item.args || []).join(" ")}`.trim();
        wrap.append(el("pre", "mkt-code-pre", cmdText));

        const form = el("div", "mkt-form-grid");
        const fName = el("div", "mkt-field");
        fName.append(el("label", "", "Server name in LS Code"));
        nameIn = el("input");
        nameIn.value = item.installed_name || item.slug || "";
        nameIn.placeholder = "e.g. github";
        fName.append(nameIn);
        form.append(fName);

        for (const h of item.headers || []) {
          const f = el("div", "mkt-field");
          f.append(el("label", "", `${h.name}${h.required ? " (required)" : " (optional)"}`));
          const inp = el("input");
          inp.type = h.secret ? "password" : "text";
          inp.placeholder = h.value_template || (h.secret ? "Paste token / key…" : "Value");
          headerInputs[h.name] = inp;
          f.append(inp);
          if (h.description) f.append(el("span", "mkt-hint", h.description));
          form.append(f);
        }

        for (const e of item.env_vars || []) {
          const f = el("div", "mkt-field");
          f.append(el("label", "", `${e.name === "TARGET_ARG" ? "Configuration" : e.name}${e.required ? " (required)" : " (optional)"}`));
          const inp = el("input");
          inp.type = e.secret ? "password" : "text";
          inp.value = e.default_value || "";
          inp.placeholder = e.secret ? "Enter secret value…" : (e.description || e.name);
          envInputs[e.name] = inp;
          f.append(inp);
          if (e.description) f.append(el("span", "mkt-hint", e.description));
          form.append(f);
        }
        wrap.append(form);

        if (isHigh) {
          const ack = el("label", "mkt-ack-box");
          ackChk = document.createElement("input");
          ackChk.type = "checkbox";
          ack.append(ackChk, document.createTextNode("I reviewed the high-risk security warnings above and trust this MCP server."));
          wrap.append(ack);
        }
        body.append(wrap);
      }, [
        [item.installed ? "Save & Reconnect" : "Install & Enable", "primary", () => {
          if (isHigh && ackChk && !ackChk.checked) {
            return toast("Confirm the security acknowledgment checkbox first.", 3500, true);
          }
          const env = {};
          for (const [k, inp] of Object.entries(envInputs)) {
            if (inp.value.trim()) env[k] = inp.value.trim();
          }
          const headers = {};
          for (const [k, inp] of Object.entries(headerInputs)) {
            if (inp.value.trim()) headers[k] = inp.value.trim();
          }
          closeDialog();
          doMkt("mkt_install_mcp", { item, name: nameIn.value.trim(), env, headers });
        }],
      ]);
      return;
    }

    if (m.kind === "skill") {
      const p = m.preview;
      const isHigh = p.security?.risk === "high";
      let scopeSel;
      let ackChk = null;

      dialog(`Inspect & Install Skill · ${p.name}`, (body) => {
        const wrap = el("div", "mkt-inspect");
        wrap.append(renderSecurityBanner(p.security));

        const tags = el("div", "mkt-tags");
        tags.append(
          el("span", "mkt-tag info", p.source_repo),
          el("span", "mkt-tag", `${p.lines} lines`),
          el("span", "mkt-tag", `~${p.approx_prompt_tokens} prompt tokens`)
        );
        if (p.reference_files?.length) {
          tags.append(el("span", "mkt-tag", `+${p.reference_files.length} reference files`));
        }
        wrap.append(tags);

        const fScope = el("div", "mkt-field");
        fScope.append(el("label", "", "Install location"));
        scopeSel = document.createElement("select");
        for (const [v, l] of [["personal", "Personal (~/.lscode/skills — available in all projects)"], ["project", "This project only (.lscode/skills)"]]) {
          const o = document.createElement("option");
          o.value = v;
          o.textContent = l;
          scopeSel.append(o);
        }
        fScope.append(scopeSel);
        wrap.append(fScope);

        const preWrap = el("div", "mkt-field");
        preWrap.append(el("label", "", "SKILL.md instructions preview (read-only)"));
        preWrap.append(el("pre", "mkt-code-pre", (p.raw_markdown || "").slice(0, 6000)));
        wrap.append(preWrap);

        if (isHigh) {
          const ack = el("label", "mkt-ack-box");
          ackChk = document.createElement("input");
          ackChk.type = "checkbox";
          ack.append(ackChk, document.createTextNode("I read the SKILL.md preview and security warnings above and trust this skill."));
          wrap.append(ack);
        }
        body.append(wrap);
      }, [
        ["Install Skill", "primary", () => {
          if (isHigh && ackChk && !ackChk.checked) {
            return toast("Confirm the security acknowledgment checkbox first.", 3500, true);
          }
          closeDialog();
          toast(`Installing skill ${p.slug}…`, 3500);
          doMkt("mkt_install_skill", { source: p.source_repo, skill_id: p.skill_id, scope: scopeSel.value });
        }],
      ]);
      return;
    }

    if (m.kind === "plugin") {
      const prev = m.preview;
      const item = prev.item;
      const isHigh = prev.security?.risk === "high";
      const totalComps = (prev.mcp_servers?.length || 0) + (prev.skills?.length || 0) + (prev.commands?.length || 0) + (prev.agents?.length || 0);
      const canInstall = !!item.installable && totalComps > 0;
      let scopeSel;
      let ackChk = null;
      const envInputs = {};
      const headerInputs = {};

      dialog(`Inspect & Install Plugin · ${item.title}`, (body) => {
        const wrap = el("div", "mkt-inspect");
        wrap.append(renderSecurityBanner(prev.security));

        const bBox = el("div", "mkt-bundle-box");
        const addLine = (lbl, names) => {
          if (!names.length) return;
          const row = el("div", "mkt-bundle-row");
          row.append(el("strong", "", `${lbl} (${names.length}): `), document.createTextNode(names.join(", ")));
          bBox.append(row);
        };
        addLine("MCP Servers", (prev.mcp_servers || []).map((x) => `${x.name} [${x.transport}]`));
        addLine("Skills", (prev.skills || []).map((x) => x.slug));
        addLine("Slash Commands", (prev.commands || []).map((x) => `/${x.slug}`));
        addLine("Subagents", (prev.agents || []).map((x) => x.slug));
        if (prev.skipped_scripts?.length) {
          const skip = el("div", "mkt-bundle-row");
          skip.append(el("strong", "", "Safely skipped: "), document.createTextNode(prev.skipped_scripts.join("; ")));
          bBox.append(skip);
        }
        if (!totalComps) {
          bBox.append(el("div", "mkt-bundle-row", "No declarative MCP, Skill, Command, or Agent components detected."));
        }
        wrap.append(bBox);

        if (canInstall) {
          const fScope = el("div", "mkt-field");
          fScope.append(el("label", "", "Install location for skills, commands & agents"));
          scopeSel = document.createElement("select");
          for (const [v, l] of [["personal", "Personal (~/.lscode — available everywhere)"], ["project", "This project only (.lscode)"]]) {
            const o = document.createElement("option");
            o.value = v;
            o.textContent = l;
            scopeSel.append(o);
          }
          fScope.append(scopeSel);
          wrap.append(fScope);

          // Collect any required env/headers across bundled MCP servers
          const form = el("div", "mkt-form-grid");
          for (const srv of prev.mcp_servers || []) {
            for (const h of srv.headers || []) {
              if (headerInputs[h.name]) continue;
              const f = el("div", "mkt-field");
              f.append(el("label", "", `${srv.name} · Header ${h.name}${h.required ? " (required)" : ""}`));
              const inp = el("input");
              inp.type = h.secret ? "password" : "text";
              inp.value = h.value_template || "";
              inp.placeholder = h.description || h.name;
              headerInputs[h.name] = inp;
              f.append(inp);
              form.append(f);
            }
            for (const e of srv.env_vars || []) {
              if (envInputs[e.name]) continue;
              const f = el("div", "mkt-field");
              f.append(el("label", "", `${srv.name} · ${e.name}${e.required ? " (required)" : ""}`));
              const inp = el("input");
              inp.type = e.secret ? "password" : "text";
              inp.value = e.default_value || "";
              inp.placeholder = e.description || e.name;
              envInputs[e.name] = inp;
              f.append(inp);
              form.append(f);
            }
          }
          if (form.childElementCount) wrap.append(form);

          if (isHigh) {
            const ack = el("label", "mkt-ack-box");
            ackChk = document.createElement("input");
            ackChk.type = "checkbox";
            ack.append(ackChk, document.createTextNode("I reviewed the high-risk warnings and bundled items above and trust this plugin."));
            wrap.append(ack);
          }
        }

        if (item.homepage && item.homepage.startsWith("https://")) {
          const linkBtn = el("button", "btn small", "Open Plugin Homepage ↗");
          linkBtn.type = "button";
          linkBtn.style.alignSelf = "flex-start";
          linkBtn.addEventListener("click", () => post({ t: "open", url: item.homepage }));
          wrap.append(linkBtn);
        }
        body.append(wrap);
      }, canInstall ? [
        ["Install Plugin", "primary", () => {
          if (isHigh && ackChk && !ackChk.checked) {
            return toast("Confirm the security acknowledgment checkbox first.", 3500, true);
          }
          const env = {};
          for (const [k, inp] of Object.entries(envInputs)) {
            if (inp.value.trim()) env[k] = inp.value.trim();
          }
          const headers = {};
          for (const [k, inp] of Object.entries(headerInputs)) {
            if (inp.value.trim()) headers[k] = inp.value.trim();
          }
          closeDialog();
          doMkt("mkt_install_plugin", { preview: prev, scope: scopeSel.value, env, headers });
        }],
      ] : []);
    }
  }

  // ---- Card Builders ----
  function makeMcpCard(item) {
    const card = el("article", `mkt-card${item.installed ? " installed" : ""}`);
    const top = el("div", "mkt-card-top");
    const titles = el("div", "");
    titles.style.minWidth = "0";
    titles.append(el("div", "mkt-card-title", item.title || item.slug), el("div", "mkt-card-id", item.id));
    top.append(titles);
    if (item.installed) {
      top.append(el("span", `mkt-tag ${item.enabled ? "ok" : "warn"}`, item.enabled ? "Enabled" : "Disabled"));
    }
    card.append(top);

    card.append(el("div", "mkt-card-desc", item.description || "Model Context Protocol server"));

    const tags = el("div", "mkt-tags");
    if (item.verified) tags.append(el("span", "mkt-tag ok", "Verified"));
    tags.append(el("span", "mkt-tag info", item.transport === "remote" ? "Remote HTTPS" : item.transport.toUpperCase()));
    if (item.category) tags.append(el("span", "mkt-tag", item.category));
    const needsKey = (item.env_vars || []).some((e) => e.required) || (item.headers || []).some((h) => h.required);
    if (needsKey) tags.append(el("span", "mkt-tag warn", "Key / Config"));
    card.append(tags);

    const foot = el("div", "mkt-card-foot");
    foot.append(el("span", "mkt-card-meta", item.source_label || "MCP Registry"));
    const acts = el("div", "mkt-card-acts");
    if (item.installed) {
      const tgl = el("button", "btn small", item.enabled ? "Disable" : "Enable");
      tgl.type = "button";
      tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "mcp", id: item.installed_name || item.slug, enabled: !item.enabled }));
      const cfg = el("button", "btn small quiet", "Configure");
      cfg.type = "button";
      cfg.addEventListener("click", () => startInspect("mcp", { item }, item.title || item.slug));
      acts.append(tgl, cfg);
    } else {
      const ins = el("button", "btn small primary", "Inspect & Install");
      ins.type = "button";
      ins.addEventListener("click", () => startInspect("mcp", { item }, item.title || item.slug));
      acts.append(ins);
    }
    foot.append(acts);
    card.append(foot);
    return card;
  }

  function makeSkillCard(item) {
    const card = el("article", `mkt-card${item.installed ? " installed" : ""}`);
    const top = el("div", "mkt-card-top");
    const titles = el("div", "");
    titles.style.minWidth = "0";
    titles.append(el("div", "mkt-card-title", item.name || item.skill_id), el("div", "mkt-card-id", item.source));
    top.append(titles);
    if (item.installed) {
      top.append(el("span", `mkt-tag ${item.enabled ? "ok" : "warn"}`, item.enabled ? "Enabled" : "Disabled"));
    }
    card.append(top);

    card.append(el("div", "mkt-card-desc", item.description || `Agent Skill from ${item.source}`));

    const tags = el("div", "mkt-tags");
    if (item.featured) tags.append(el("span", "mkt-tag ok", "Featured"));
    tags.append(el("span", "mkt-tag info", "SKILL.md"));
    const instTxt = fmtInstalls(item.installs);
    if (instTxt) tags.append(el("span", "mkt-tag", instTxt));
    card.append(tags);

    const foot = el("div", "mkt-card-foot");
    foot.append(el("span", "mkt-card-meta", "skills.sh"));
    const acts = el("div", "mkt-card-acts");
    if (item.installed) {
      const tgl = el("button", "btn small", item.enabled ? "Disable" : "Enable");
      tgl.type = "button";
      tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "skill", id: item.skill_id, enabled: !item.enabled }));
      acts.append(tgl);
    }
    const ins = el("button", item.installed ? "btn small quiet" : "btn small primary", item.installed ? "Inspect" : "Inspect & Install");
    ins.type = "button";
    ins.addEventListener("click", () => startInspect("skill", { source: item.source, skill_id: item.skill_id }, item.name || item.skill_id));
    acts.append(ins);
    foot.append(acts);
    card.append(foot);
    return card;
  }

  function makePluginCard(item) {
    const card = el("article", `mkt-card${item.installed ? " installed" : ""}`);
    const top = el("div", "mkt-card-top");
    const titles = el("div", "");
    titles.style.minWidth = "0";
    titles.append(el("div", "mkt-card-title", item.title || item.name), el("div", "mkt-card-id", `${item.author || item.source_label}${item.version ? " · v" + item.version : ""}`));
    top.append(titles);
    if (item.installed) {
      top.append(el("span", `mkt-tag ${item.enabled ? "ok" : "warn"}`, item.enabled ? "Enabled" : "Disabled"));
    } else if (!item.installable) {
      top.append(el("span", "mkt-tag warn", "Manual only"));
    }
    card.append(top);

    card.append(el("div", "mkt-card-desc", item.description || "Open Plugin Bundle"));

    const tags = el("div", "mkt-tags");
    if (item.category) tags.append(el("span", "mkt-tag info", item.category));
    tags.append(el("span", "mkt-tag", item.source_label || item.source_name));
    card.append(tags);

    const foot = el("div", "mkt-card-foot");
    foot.append(el("span", "mkt-card-meta", item.name));
    const acts = el("div", "mkt-card-acts");
    if (item.installed) {
      const tgl = el("button", "btn small", item.enabled ? "Disable" : "Enable");
      tgl.type = "button";
      tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "plugin", id: item.id, enabled: !item.enabled }));
      const rm = confirmBtn("Uninstall", "Confirm?", "btn small quiet", () => doMkt("mkt_remove", { kind: "plugin", id: item.id }));
      acts.append(tgl, rm);
    } else {
      const ins = el("button", item.installable ? "btn small primary" : "btn small", item.installable ? "Inspect & Install" : "Inspect");
      ins.type = "button";
      ins.addEventListener("click", () => startInspect("plugin", { item }, item.title || item.name));
      acts.append(ins);
    }
    foot.append(acts);
    card.append(foot);
    return card;
  }

  // ---- Tab Views ----
  function buildDiscoverView(into) {
    const hero = el("section", "mkt-hero");
    const top = el("div", "mkt-hero-top");
    const left = el("div");
    const h1 = el("h1", "", "LSCode Marketplace");
    h1.append(el("span", "mkt-tag ok", "100% Free & Open"));
    left.append(
      h1,
      el("p", "mkt-hero-sub", "Search and install thousands of MCP servers, tens of thousands of open Agent Skills, and curated Plugin bundles — all inspected before installation with 1-click enable, disable, and clean uninstall.")
    );
    const acts = el("div", "mkt-card-acts");
    const bMcp = el("button", "btn small primary", "Browse MCP Registry");
    bMcp.type = "button";
    bMcp.addEventListener("click", () => switchTab("mcp"));
    const bSk = el("button", "btn small", "Browse Skills");
    bSk.type = "button";
    bSk.addEventListener("click", () => switchTab("skills"));
    const bPl = el("button", "btn small", "Browse Plugins");
    bPl.type = "button";
    bPl.addEventListener("click", () => switchTab("plugins"));
    acts.append(bMcp, bSk, bPl);
    top.append(left, acts);
    hero.append(top);

    const strip = el("div", "mkt-sec-strip");
    strip.append(
      el("strong", "", "Security-First:"),
      document.createTextNode("Every MCP, Skill, and Plugin is statically scanned for hidden Unicode, prompt overrides, transport safety, and dangerous shell commands before installing. Bundled plugin scripts/hooks are never auto-executed.")
    );
    hero.append(strip);
    into.append(hero);

    const featMcps = Mkt.summary?.featured?.mcps || [];
    const hMcp = el("div", "mkt-sec-head");
    hMcp.append(el("h2", "", "Featured Verified MCP Servers"));
    const seeMcp = el("button", "btn small ghost", "Search all MCP servers →");
    seeMcp.type = "button";
    seeMcp.addEventListener("click", () => switchTab("mcp"));
    hMcp.append(seeMcp);
    into.append(hMcp);

    const gMcp = el("div", "mkt-grid");
    for (const m of featMcps.slice(0, 6)) gMcp.append(makeMcpCard(m));
    into.append(gMcp);

    const featSkills = Mkt.summary?.featured?.skills || [];
    const hSk = el("div", "mkt-sec-head");
    hSk.append(el("h2", "", "Popular Agent Skills (skills.sh)"));
    const seeSk = el("button", "btn small ghost", "Search tens of thousands of skills →");
    seeSk.type = "button";
    seeSk.addEventListener("click", () => switchTab("skills"));
    hSk.append(seeSk);
    into.append(hSk);

    const gSk = el("div", "mkt-grid");
    for (const s of featSkills.slice(0, 6)) gSk.append(makeSkillCard(s));
    into.append(gSk);
  }

  function buildSearchBar(tab, placeholder) {
    const row = el("div", "mkt-search-row");
    const box = el("div", "mkt-search-box");
    const ico = svgNode(MKT_ICONS.search);
    if (ico) box.append(ico);
    const inp = el("input", "mkt-search-in");
    inp.type = "search";
    inp.id = "mkt-search-input";
    inp.placeholder = placeholder;
    inp.value = Mkt.queries[tab] || "";
    inp.setAttribute("aria-label", placeholder);
    inp.addEventListener("input", () => {
      Mkt.queries[tab] = inp.value;
      if (tab === "installed") {
        patchResultsArea();
        return;
      }
      clearTimeout(Mkt.searchTimer);
      Mkt.searchTimer = setTimeout(() => triggerSearch(tab), 280);
    });
    inp.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && tab !== "installed") {
        e.preventDefault();
        clearTimeout(Mkt.searchTimer);
        triggerSearch(tab);
      }
    });
    box.append(inp);
    row.append(box);
    return row;
  }

  function buildMcpTab(into) {
    const tb = el("div", "mkt-toolbar");
    tb.append(buildSearchBar("mcp", "Search Official MCP Registry (github, postgres, playwright, stripe, notion…)"));
    const chips = el("div", "mkt-chips");
    for (const [k, lbl] of [["all", "All transports"], ["remote", "Remote HTTPS (zero setup)"], ["local", "Local (npx / uvx / docker)"], ["nokey", "No API key needed"]]) {
      const c = el("button", `mkt-chip${Mkt.mcpFilter === k ? " on" : ""}`, lbl);
      c.type = "button";
      c.addEventListener("click", () => {
        Mkt.mcpFilter = k;
        render(true);
        triggerSearch("mcp");
      });
      chips.append(c);
    }
    tb.append(chips);
    into.append(tb);

    const slot = el("div");
    slot.id = "mkt-results";
    into.append(slot);
    fillResultsSlot(slot);
  }

  function buildSkillsTab(into) {
    const tb = el("div", "mkt-toolbar");
    tb.append(buildSearchBar("skills", "Search skills.sh open directory (react, security, seo, playwright, rust, sql…)"));
    const chips = el("div", "mkt-chips");
    for (const topic of SKILL_TOPICS) {
      const on = Mkt.queries.skills.trim().toLowerCase() === topic;
      const c = el("button", `mkt-chip${on ? " on" : ""}`, topic);
      c.type = "button";
      c.addEventListener("click", () => {
        Mkt.queries.skills = on ? "" : topic;
        const inp = $("mkt-search-input");
        if (inp) inp.value = Mkt.queries.skills;
        render(true);
        triggerSearch("skills");
      });
      chips.append(c);
    }
    tb.append(chips);
    into.append(tb);

    const slot = el("div");
    slot.id = "mkt-results";
    into.append(slot);
    fillResultsSlot(slot);
  }

  function buildPluginsTab(into) {
    const tb = el("div", "mkt-toolbar");
    const row = buildSearchBar("plugins", "Search open plugins (supabase, linear, stripe, figma, code-review, security…)");
    const srcBtn = el("button", `btn small${Mkt.showSources ? " primary" : ""}`, `Sources (${(Mkt.summary?.sources || []).length})`);
    srcBtn.type = "button";
    srcBtn.addEventListener("click", () => {
      Mkt.showSources = !Mkt.showSources;
      render(true);
    });
    row.append(srcBtn);
    tb.append(row);

    const cats = ["all", ...(Mkt.pluginRes.categories || [])];
    if (cats.length > 1) {
      const chips = el("div", "mkt-chips");
      for (const cat of cats) {
        const c = el("button", `mkt-chip${Mkt.pluginCat === cat ? " on" : ""}`, cat === "all" ? "All categories" : cat);
        c.type = "button";
        c.addEventListener("click", () => {
          Mkt.pluginCat = cat;
          render(true);
          triggerSearch("plugins");
        });
        chips.append(c);
      }
      tb.append(chips);
    }
    into.append(tb);

    if (Mkt.showSources) {
      const sc = el("section", "mkt-sources-card");
      sc.append(el("h2", "", "Plugin Marketplace Sources"));
      const list = el("div", "mkt-list");
      for (const s of Mkt.summary?.sources || []) {
        const r = el("div", "mkt-row");
        const inf = el("div", "mkt-row-info");
        const t = el("div", "mkt-row-top");
        t.append(el("span", "mkt-row-name", s.label), el("span", `mkt-tag ${s.enabled ? "ok" : "warn"}`, s.enabled ? "Active" : "Off"));
        if (s.builtin) t.append(el("span", "mkt-tag", "Built-in"));
        inf.append(t, el("div", "mkt-row-desc", s.repo || s.url));
        const acts = el("div", "mkt-row-acts");
        const tgl = el("button", "btn small", s.enabled ? "Disable" : "Enable");
        tgl.type = "button";
        tgl.addEventListener("click", () => {
          doMkt("mkt_source_toggle", { name: s.name, enabled: !s.enabled });
          Mkt.pluginRes.loaded = false;
        });
        acts.append(tgl);
        if (!s.builtin) {
          acts.append(confirmBtn("Remove", "Confirm?", "btn small quiet", () => {
            doMkt("mkt_source_remove", { name: s.name });
            Mkt.pluginRes.loaded = false;
          }));
        }
        r.append(inf, acts);
        list.append(r);
      }
      sc.append(list);

      const form = el("form", "mkt-sources-form");
      const urlIn = el("input");
      urlIn.placeholder = "Add custom GitHub repo (owner/repo) or https://.../marketplace.json";
      urlIn.setAttribute("aria-label", "Custom marketplace repository or URL");
      const addBtn = el("button", "btn small primary", "Add Source");
      addBtn.type = "submit";
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        if (!urlIn.value.trim()) return toast("Enter a GitHub owner/repo or HTTPS marketplace.json URL.", 3500, true);
        toast("Validating custom marketplace.json…", 3500);
        doMkt("mkt_source_add", { url: urlIn.value.trim() });
        urlIn.value = "";
        Mkt.pluginRes.loaded = false;
      });
      form.append(urlIn, addBtn);
      sc.append(form);
      into.append(sc);
    }

    const slot = el("div");
    slot.id = "mkt-results";
    into.append(slot);
    fillResultsSlot(slot);
  }

  function buildInstalledTab(into) {
    const tb = el("div", "mkt-toolbar");
    tb.append(buildSearchBar("installed", "Filter installed plugins, MCP servers, and skills…"));
    into.append(tb);

    const slot = el("div");
    slot.id = "mkt-results";
    into.append(slot);
    fillResultsSlot(slot);
  }

  function patchResultsArea() {
    const slot = $("mkt-results");
    if (!slot) return;
    fillResultsSlot(slot);
  }

  function fillResultsSlot(slot) {
    slot.textContent = "";
    slot.style.display = "flex";
    slot.style.flexDirection = "column";
    slot.style.gap = "12px";

    if (Mkt.tab === "mcp") {
      if (Mkt.mcpRes.error) slot.append(el("div", "mkt-note-banner warn", Mkt.mcpRes.error));
      if (Mkt.mcpRes.loading && !Mkt.mcpRes.items.length) {
        slot.append(el("div", "mkt-empty", "Searching Official MCP Registry…"));
        return;
      }
      const items = Mkt.mcpRes.items.length ? Mkt.mcpRes.items : (Mkt.queries.mcp ? [] : (Mkt.summary?.featured?.mcps || []));
      if (!items.length) {
        slot.append(el("div", "mkt-empty", "No MCP servers matched that search. Try a broader term like `github`, `postgres`, `slack`, or `browser`."));
        return;
      }
      const head = el("div", "mkt-sec-head");
      head.append(el("h2", "", Mkt.queries.mcp.trim() ? `Results for "${Mkt.queries.mcp.trim()}"` : "MCP Servers"), el("span", "mkt-sub-note", `${items.length} shown${Mkt.mcpRes.loading ? " · updating…" : ""}`));
      slot.append(head);

      const grid = el("div", "mkt-grid");
      for (const m of items) grid.append(makeMcpCard(m));
      slot.append(grid);

      if (Mkt.mcpRes.nextCursor) {
        const more = el("div", "mkt-load-more");
        const b = el("button", "btn small", Mkt.mcpRes.loading ? "Loading…" : "Load more MCP servers");
        b.type = "button";
        b.disabled = Mkt.mcpRes.loading;
        b.addEventListener("click", () => triggerSearch("mcp", Mkt.mcpRes.nextCursor));
        more.append(b);
        slot.append(more);
      }
      return;
    }

    if (Mkt.tab === "skills") {
      if (Mkt.skillRes.error) slot.append(el("div", "mkt-note-banner warn", Mkt.skillRes.error));
      if (Mkt.skillRes.loading && !Mkt.skillRes.items.length) {
        slot.append(el("div", "mkt-empty", "Searching skills.sh open directory…"));
        return;
      }
      const items = Mkt.skillRes.items.length ? Mkt.skillRes.items : (Mkt.queries.skills ? [] : (Mkt.summary?.featured?.skills || []));
      if (!items.length) {
        slot.append(el("div", "mkt-empty", "No Agent Skills matched that search. Try keywords like `react`, `security`, `design`, `python`, or `sql`."));
        return;
      }
      const head = el("div", "mkt-sec-head");
      head.append(el("h2", "", Mkt.queries.skills.trim() ? `Skills matching "${Mkt.queries.skills.trim()}"` : "Trending & Featured Agent Skills"), el("span", "mkt-sub-note", `${items.length} shown${Mkt.skillRes.loading ? " · updating…" : ""}`));
      slot.append(head);

      const grid = el("div", "mkt-grid");
      for (const s of items) grid.append(makeSkillCard(s));
      slot.append(grid);
      return;
    }

    if (Mkt.tab === "plugins") {
      if (Mkt.pluginRes.error) slot.append(el("div", "mkt-note-banner warn", Mkt.pluginRes.error));
      if (Mkt.pluginRes.loading && !Mkt.pluginRes.items.length) {
        slot.append(el("div", "mkt-empty", "Loading Open Plugin Marketplaces…"));
        return;
      }
      const items = Mkt.pluginRes.items || [];
      if (!items.length) {
        slot.append(el("div", "mkt-empty", "No plugins matched that filter. Try clearing the search or enabling a plugin source above."));
        return;
      }
      const shown = items.slice(0, 60);
      const head = el("div", "mkt-sec-head");
      head.append(el("h2", "", "Open Plugin Bundles"), el("span", "mkt-sub-note", `Showing ${shown.length} of ${items.length} plugins`));
      slot.append(head);

      const grid = el("div", "mkt-grid");
      for (const p of shown) grid.append(makePluginCard(p));
      slot.append(grid);
      return;
    }

    if (Mkt.tab === "installed") {
      const q = (Mkt.queries.installed || "").trim().toLowerCase();
      const inst = Mkt.summary?.installed || { plugins: [], mcps: [], skills: [] };
      const match = (s) => !q || String(s || "").toLowerCase().includes(q);

      // 1. Installed Plugins
      const plugins = (inst.plugins || []).filter((p) => match(`${p.name} ${p.description} ${p.category} ${p.id}`));
      const ph = el("div", "mkt-sec-head");
      const rtBtn = el("button", "btn small ghost", "Runtime Plugins →");
      rtBtn.type = "button";
      rtBtn.addEventListener("click", () => {
        if (typeof closeMarketplace === "function") closeMarketplace();
        if (typeof openSettingsPage === "function") openSettingsPage("plugins");
        else if ($("open-settings")) { S.settingsPage = "plugins"; $("open-settings").click(); }
      });
      ph.append(el("h2", "", `Installed Plugins (${plugins.length})`), rtBtn);
      slot.append(ph);
      if (!plugins.length) {
        slot.append(el("div", "mkt-empty", q ? "No installed plugins match your filter." : "No plugin bundles installed yet. Browse the Plugins tab to install bundled MCPs + Skills + Commands in 1 click."));
      } else {
        const list = el("div", "mkt-list");
        for (const p of plugins) {
          const r = el("div", "mkt-row");
          const inf = el("div", "mkt-row-info");
          const t = el("div", "mkt-row-top");
          t.append(
            el("span", "mkt-row-name", p.name),
            el("span", `mkt-tag ${p.enabled ? "ok" : "warn"}`, p.enabled ? "Enabled" : "Disabled"),
            el("span", "mkt-tag", `${(p.mcp_servers || []).length} MCP · ${(p.skills || []).length} skill · ${(p.commands || []).length} cmd`)
          );
          inf.append(t, el("div", "mkt-row-desc", p.description || p.id));
          const acts = el("div", "mkt-row-acts");
          const tgl = el("button", "btn small", p.enabled ? "Disable" : "Enable");
          tgl.type = "button";
          tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "plugin", id: p.id, enabled: !p.enabled }));
          const rm = confirmBtn("Uninstall", "Confirm Uninstall?", "btn small quiet", () => doMkt("mkt_remove", { kind: "plugin", id: p.id }));
          acts.append(tgl, rm);
          r.append(inf, acts);
          list.append(r);
        }
        slot.append(list);
      }

      // 2. Installed MCP Servers
      const mcps = (inst.mcps || []).filter((m) => match(`${m.name} ${m.description} ${m.transport} ${m.url || m.command || ""}`));
      const mh = el("div", "mkt-sec-head");
      mh.append(el("h2", "", `Installed MCP Servers (${mcps.length})`));
      slot.append(mh);
      if (!mcps.length) {
        slot.append(el("div", "mkt-empty", q ? "No installed MCP servers match your filter." : "No MCP servers configured yet."));
      } else {
        const list = el("div", "mkt-list");
        for (const m of mcps) {
          const r = el("div", "mkt-row");
          const inf = el("div", "mkt-row-info");
          const t = el("div", "mkt-row-top");
          t.append(
            el("span", "mkt-row-name", m.name),
            el("span", `mkt-tag ${m.enabled ? "ok" : "warn"}`, m.enabled ? "Enabled" : "Disabled"),
            el("span", "mkt-tag info", m.transport === "remote" ? "Remote HTTPS" : (m.transport || "stdio").toUpperCase())
          );
          if (m.owner_plugin) t.append(el("span", "mkt-tag", `Plugin: ${m.owner_plugin}`));
          const tr = Mkt.testResults[m.name];
          if (tr) {
            t.append(el("span", `mkt-tag ${tr.ok ? "ok" : "bad"}`, tr.ok ? `✓ ${tr.toolsCount} tools · ${tr.latency_ms}ms` : `✗ ${tr.error || "Failed"}`));
          }
          const sub = m.url || (m.command ? `${m.command} ${(m.args || []).join(" ")}` : m.description || "");
          inf.append(t, el("div", "mkt-row-desc", sub));

          const acts = el("div", "mkt-row-acts");
          const testBtn = el("button", "btn small", "Test");
          testBtn.type = "button";
          testBtn.addEventListener("click", () => {
            testBtn.disabled = true;
            testBtn.textContent = "Testing…";
            doMkt("mcp_test", { name: m.name });
          });
          const tgl = el("button", "btn small", m.enabled ? "Disable" : "Enable");
          tgl.type = "button";
          tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "mcp", id: m.name, enabled: !m.enabled }));
          const rm = confirmBtn("Remove", "Confirm?", "btn small quiet", () => doMkt("mkt_remove", { kind: "mcp", id: m.name }));
          acts.append(testBtn, tgl, rm);
          r.append(inf, acts);
          list.append(r);
        }
        slot.append(list);
      }

      // 3. Installed Skills
      const allSkills = (inst.skills || []).filter((s) => (Mkt.showBuiltins || !s.builtin) && match(`${s.name} ${s.description} ${s.origin} ${s.source_repo}`));
      const sh = el("div", "mkt-sec-head");
      sh.append(el("h2", "", `Installed Skills (${allSkills.length})`));
      const bToggle = el("button", "btn small ghost", Mkt.showBuiltins ? "Hide built-in skills" : "Show built-in skills");
      bToggle.type = "button";
      bToggle.addEventListener("click", () => {
        Mkt.showBuiltins = !Mkt.showBuiltins;
        patchResultsArea();
      });
      sh.append(bToggle);
      slot.append(sh);

      if (!allSkills.length) {
        slot.append(el("div", "mkt-empty", q ? "No installed skills match your filter." : "No custom skills installed yet. Browse Agent Skills to install from skills.sh in 1 click."));
      } else {
        const list = el("div", "mkt-list");
        for (const s of allSkills) {
          const r = el("div", "mkt-row");
          const inf = el("div", "mkt-row-info");
          const t = el("div", "mkt-row-top");
          t.append(
            el("span", "mkt-row-name", s.name),
            el("span", `mkt-tag ${s.enabled ? "ok" : "warn"}`, s.enabled ? "Enabled" : "Disabled"),
            el("span", "mkt-tag", s.origin),
            el("span", "mkt-tag", `~${s.tokens || 0} tok`)
          );
          if (s.owner_plugin) t.append(el("span", "mkt-tag", `Plugin: ${s.owner_plugin}`));
          inf.append(t, el("div", "mkt-row-desc", s.description || s.source_repo || "Agent Skill"));

          const acts = el("div", "mkt-row-acts");
          const tgl = el("button", "btn small", s.enabled ? "Disable" : "Enable");
          tgl.type = "button";
          tgl.addEventListener("click", () => doMkt("mkt_toggle", { kind: "skill", id: s.name, enabled: !s.enabled }));
          acts.append(tgl);
          if (!s.builtin) {
            acts.append(confirmBtn("Remove", "Confirm?", "btn small quiet", () => doMkt("mkt_remove", { kind: "skill", id: s.name })));
          }
          r.append(inf, acts);
          list.append(r);
        }
        slot.append(list);
      }
    }
  }

  function switchTab(id) {
    Mkt.tab = id;
    render(true);
    ensureTabLoaded(id);
  }

  function render(force) {
    const page = $("marketplace");
    if (!page || !Mkt.open) return;
    if (!force && document.activeElement && page.contains(document.activeElement) && document.activeElement.id === "mkt-search-input") {
      patchResultsArea();
      return;
    }

    const prevStage = page.querySelector(".mkt-stage");
    const keepScroll = prevStage ? prevStage.scrollTop : 0;
    page.textContent = "";

    // Sticky Header
    const head = el("header", "mkt-head");
    const left = el("div", "mkt-head-left");
    const menuBtn = el("button", "btn small ghost mob-menu");
    menuBtn.type = "button";
    menuBtn.title = "Toggle sidebar";
    menuBtn.setAttribute("aria-label", "Toggle sidebar");
    const menuSvg = svgNode(MKT_ICONS.menu);
    if (menuSvg) menuBtn.append(menuSvg);
    menuBtn.addEventListener("click", () => $("side-toggle")?.click());

    const backBtn = el("button", "btn small ghost");
    backBtn.type = "button";
    const backSvg = svgNode(MKT_ICONS.back);
    if (backSvg) backBtn.append(backSvg);
    backBtn.append(document.createTextNode("Conversation"));
    backBtn.addEventListener("click", () => show(false));
    left.append(menuBtn, backBtn);

    const center = el("div", "mkt-head-center");
    center.append(el("span", "mkt-head-title", "Marketplace"));
    const pills = el("div", "mkt-head-pills");
    const total = Number(Mkt.summary?.total_installed || 0);
    const p1 = el("span", `ch-pill${total > 0 ? " ok" : ""}`);
    p1.append(el("i"), document.createTextNode(`${total} installed`));
    const p2 = el("span", "ch-pill");
    p2.append(el("i"), document.createTextNode("3 open registries · Free"));
    pills.append(p1, p2);
    center.append(pills);

    const right = el("div", "mkt-head-right");
    const refBtn = el("button", "btn small ghost");
    refBtn.type = "button";
    refBtn.title = "Clear caches and reload live catalogs";
    refBtn.setAttribute("aria-label", "Refresh Marketplace");
    const refSvg = svgNode(MKT_ICONS.refresh);
    if (refSvg) refBtn.append(refSvg);
    refBtn.append(el("span", "mkt-ref-lbl", "Refresh"));
    refBtn.addEventListener("click", () => {
      Mkt.mcpRes.loaded = false;
      Mkt.skillRes.loaded = false;
      Mkt.pluginRes.loaded = false;
      doMkt("mkt_refresh");
      if (["mcp", "skills", "plugins"].includes(Mkt.tab)) triggerSearch(Mkt.tab);
    });
    right.append(refBtn);
    head.append(left, center, right);

    // Body: Rail + Stage
    const body = el("div", "mkt-body");
    const railWrap = el("div", "mkt-rail-wrap");
    const rail = el("nav", "mkt-rail");
    rail.setAttribute("aria-label", "Marketplace sections");
    rail.setAttribute("role", "tablist");

    rail.append(el("div", "mkt-rail-sec", "Explore"));
    const tabBtns = [];
    for (const t of TABS) {
      if (t.id === "installed") rail.append(el("div", "mkt-rail-sec", "Library"));
      const on = Mkt.tab === t.id;
      const b = el("button", `mkt-nav-btn${on ? " on" : ""}`);
      b.type = "button";
      b.dataset.tab = t.id;
      b.setAttribute("role", "tab");
      b.setAttribute("aria-selected", String(on));
      b.tabIndex = on ? 0 : -1;
      const meta = el("span", "mkt-nav-meta");
      meta.append(el("span", "mkt-nav-name", t.name), el("span", "mkt-nav-sub", t.sub));
      b.append(iconSpan(`mkt-nav-ico ${t.cls}`, t.icon), meta);
      if (t.id === "installed" && total > 0) {
        b.append(el("span", "mkt-nav-cnt", String(total)));
      }
      b.addEventListener("click", () => switchTab(t.id));
      tabBtns.push(b);
      rail.append(b);
    }
    rail.addEventListener("keydown", (e) => {
      if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft"].includes(e.key)) return;
      const idx = tabBtns.findIndex((b) => b.dataset.tab === Mkt.tab);
      if (idx < 0) return;
      e.preventDefault();
      const next = (idx + (e.key === "ArrowDown" || e.key === "ArrowRight" ? 1 : -1) + tabBtns.length) % tabBtns.length;
      switchTab(tabBtns[next].dataset.tab);
      page.querySelector(`.mkt-nav-btn[data-tab="${Mkt.tab}"]`)?.focus();
    });
    railWrap.append(rail);

    const stage = el("div", "mkt-stage");
    stage.setAttribute("role", "tabpanel");
    const stageIn = el("div", "mkt-stage-in");
    if (Mkt.tab === "discover") buildDiscoverView(stageIn);
    else if (Mkt.tab === "mcp") buildMcpTab(stageIn);
    else if (Mkt.tab === "skills") buildSkillsTab(stageIn);
    else if (Mkt.tab === "plugins") buildPluginsTab(stageIn);
    else if (Mkt.tab === "installed") buildInstalledTab(stageIn);

    stage.append(stageIn);
    body.append(railWrap, stage);
    page.append(head, body);
    stage.scrollTop = keepScroll;
  }

  // ---- Hook into window.onData, window.onMktMsg & window.onMcpTestResult ----
  const beforeData = window.onData;
  window.onData = function (m) {
    if (beforeData) beforeData(m);
    if (m.what !== "marketplace") return;
    Mkt.summary = m.data || null;
    drawSidebarButton();
    // Sync installed/enabled status into already-loaded live search caches
    syncInstalledFlags();
    if (Mkt.open) {
      if (Mkt.tab === "discover" || Mkt.tab === "installed" || typeof m.ok === "boolean") {
        render(false);
        if (Mkt.tab === "plugins" && typeof m.ok === "boolean" && !Mkt.pluginRes.loaded) {
          triggerSearch("plugins");
        }
      } else {
        patchResultsArea();
      }
    }
  };

  function syncInstalledFlags() {
    if (!Mkt.summary) return;
    const instMcps = Mkt.summary.installed?.mcps || [];
    for (const item of Mkt.mcpRes.items) {
      const hit = instMcps.find((m) =>
        (m.registry_name && m.registry_name === item.id)
        || (item.url && m.url === item.url)
        || (item.command && m.command === item.command && JSON.stringify(m.args || []) === JSON.stringify(item.args || []))
        || (item.featured && m.name === item.slug)
      );
      item.installed = !!hit;
      item.enabled = !!(hit && hit.enabled);
      item.installed_name = hit ? hit.name : "";
    }
    const instSkills = Mkt.summary.installed?.skills || [];
    for (const item of Mkt.skillRes.items) {
      const hit = instSkills.find((s) => s.name.toLowerCase() === item.skill_id.toLowerCase() || (s.source_repo && s.source_repo.toLowerCase() === item.source.toLowerCase() && item.skill_id.toLowerCase().includes(s.name.toLowerCase())));
      item.installed = !!hit;
      item.enabled = !!(hit && hit.enabled);
    }
    const instPlugins = Mkt.summary.installed?.plugins || [];
    for (const item of Mkt.pluginRes.items) {
      const hit = instPlugins.find((p) => p.id === item.id);
      item.installed = !!hit;
      item.enabled = !!(hit && hit.enabled);
    }
  }

  window.onMktMsg = function (m) {
    if (m.t === "mkt_search_result") {
      if (m.req_id && m.req_id !== Mkt.activeReq[m.tab]) return;
      if (m.tab === "mcp") {
        Mkt.mcpRes.loading = false;
        Mkt.mcpRes.loaded = true;
        Mkt.mcpRes.error = m.error || null;
        Mkt.mcpRes.nextCursor = m.next_cursor || null;
        Mkt.mcpRes.items = m.append ? [...Mkt.mcpRes.items, ...(m.items || [])] : (m.items || []);
      } else if (m.tab === "skills") {
        Mkt.skillRes.loading = false;
        Mkt.skillRes.loaded = true;
        Mkt.skillRes.error = m.error || null;
        Mkt.skillRes.items = m.items || [];
      } else if (m.tab === "plugins") {
        const hadCats = Mkt.pluginRes.categories.length > 0;
        Mkt.pluginRes.loading = false;
        Mkt.pluginRes.loaded = true;
        Mkt.pluginRes.error = m.error || null;
        Mkt.pluginRes.items = m.items || [];
        Mkt.pluginRes.categories = m.categories || [];
        if (!hadCats && Mkt.pluginRes.categories.length && Mkt.open && Mkt.tab === "plugins") {
          render(false);
          return;
        }
      }
      if (Mkt.open) patchResultsArea();
    } else if (m.t === "mkt_inspect_result") {
      showInspectResult(m);
    }
  };

  const beforeMcpTest = window.onMcpTestResult;
  window.onMcpTestResult = function (m) {
    if (beforeMcpTest) beforeMcpTest(m);
    if (m && m.name) {
      Mkt.testResults[m.name] = {
        ok: !!m.ok,
        latency_ms: m.latency_ms || 0,
        toolsCount: Array.isArray(m.tools) ? m.tools.length : 0,
        error: m.error || "",
      };
      if (Mkt.open && Mkt.tab === "installed") patchResultsArea();
    }
  };

  // ---- Mount Sidebar Button & Page Section ----
  const btn = el("button", "btn wide mkt-btn");
  btn.id = "open-marketplace";
  btn.title = "Browse & install MCP servers, Agent Skills (skills.sh), and Open Plugins";
  const ico = svgNode(MKT_ICONS.store);
  if (ico) btn.append(ico);
  btn.append(el("span", "hub-lbl", "Marketplace"), el("span", "mkt-tail", ""));
  btn.addEventListener("click", () => show(!Mkt.open));

  const hubs = $("side-hubs");
  if (hubs) hubs.append(btn);
  else {
    const anchor = $("open-channels") || $("open-crew") || $("new-session");
    if (anchor) anchor.after(btn);
  }

  const section = el("section", "marketplace");
  section.id = "marketplace";
  section.hidden = true;
  section.setAttribute("aria-label", "Marketplace");
  $("main").append(section);

  $("new-session")?.addEventListener("click", () => { if (Mkt.open) show(false); });
  $("sessions")?.addEventListener("click", (e) => {
    if (!Mkt.open) return;
    if (e.target && e.target.closest(".session .open, button.session")) show(false);
  });

  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !Mkt.open || !$("settings").hidden || !$("modal").hidden) return;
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

  setTimeout(askSummary, 2100);
  window.marketplacePage = { show, state: Mkt };
})();
