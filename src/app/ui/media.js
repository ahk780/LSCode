// Inline local file & media cards for LS Code: renders verified file location, exact filename,
// live metadata, one-click Open / Show in folder / Copy path, and direct inline viewing/playback
// for PDFs, videos, audio, images, and text/code deliverables right inside assistant messages.
"use strict";

(() => {
  const MEDIA_EXT_RE = /\.(?:pdf|mp4|m4v|webm|mov|ogv|mkv|mp3|wav|ogg|oga|m4a|flac|aac|opus|weba|png|jpe?g|webp|gif|bmp|avif|ico|svg|pptx?|key|odp|docx?|rtf|odt|xlsx?|ods|csv|tsv|html?|zip|tar|gz|tgz|7z|rar|msix|exe|dmg|apk)$/i;
  const BARE_PATH_RE = /(?:^|[\s(["'])((?:[A-Za-z]:[\\/]|\/(?:Users|home|tmp|var|opt|mnt|Volumes|Desktop|Documents|Downloads)\/)[^\s<>"'`)\],;]+?\.(?:pdf|mp4|m4v|webm|mov|ogv|mkv|mp3|wav|ogg|oga|m4a|flac|aac|opus|weba|png|jpe?g|webp|gif|bmp|avif|svg|pptx?|docx?|xlsx?|html?|zip|msix))(?=$|[\s.,;:!?)\]"'])/gi;

  const KIND_META = {
    pdf: { label: "PDF", icon: '<path d="M4 2h6l4 4v10a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 16V3.5A1.5 1.5 0 0 1 3.5 2z"/><path d="M10 2v4h4"/><path d="M5 11.5h6M5 14h4"/>' },
    video: { label: "VIDEO", icon: '<rect x="1.5" y="3.5" width="10.5" height="9" rx="1.6"/><path d="M12 6.8l3-1.8v6l-3-1.8z"/><path d="M6 6.5l3 1.5-3 1.5z"/>' },
    audio: { label: "AUDIO", icon: '<path d="M6 12.5V4.5l7.5-1.5v8"/><circle cx="4.3" cy="12.5" r="1.8"/><circle cx="11.8" cy="11" r="1.8"/>' },
    image: { label: "IMAGE", icon: '<rect x="2" y="2.5" width="12" height="11" rx="1.8"/><circle cx="5.8" cy="6.2" r="1.2"/><path d="M2.5 11.5l3.3-3.2 2.5 2.3 2.1-1.8 3.1 2.7"/>' },
    html: { label: "HTML", icon: '<circle cx="8" cy="8" r="6"/><path d="M2 8h12M8 2c2 2 2 10 0 12M8 2c-2 2-2 10 0 12"/>' },
    slides: { label: "SLIDES", icon: '<rect x="1.8" y="2.8" width="12.4" height="8.6" rx="1.4"/><path d="M5.5 14h5M8 11.4V14M5 6.2h6M5 8.6h3.5"/>' },
    doc: { label: "DOC", icon: '<path d="M3.5 2h6.5l3 3v9a1 1 0 0 1-1 1h-8.5a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z"/><path d="M10 2v3h3M5 8h6M5 10.8h6M5 13.3h3.8"/>' },
    sheet: { label: "SHEET", icon: '<rect x="2" y="2.5" width="12" height="11" rx="1.5"/><path d="M2 6h12M2 9.5h12M6.5 6v7.5"/>' },
    data: { label: "DATA", icon: '<rect x="2" y="2.5" width="12" height="11" rx="1.5"/><path d="M2 6h12M6.5 6v7.5M10.5 6v7.5"/>' },
    archive: { label: "ARCHIVE", icon: '<rect x="2.2" y="2.5" width="11.6" height="11" rx="1.6"/><path d="M8 2.5v11M6.5 5h3M6.5 7.5h3M6.5 10h3"/>' },
    text: { label: "FILE", icon: '<path d="M3.5 2h6.5l3 3v9a1 1 0 0 1-1 1h-8.5a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z"/><path d="M10 2v3h3M5.5 8.5l-1.5 1.5 1.5 1.5M10.5 8.5l1.5 1.5-1.5 1.5"/>' },
    file: { label: "FILE", icon: '<path d="M3.5 2h6.5l3 3v9a1 1 0 0 1-1 1h-8.5a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z"/><path d="M10 2v3h3"/>' },
  };

  const ACT_ICONS = {
    eye: '<path d="M1.5 8s2.5-4.2 6.5-4.2S14.5 8 14.5 8s-2.5 4.2-6.5 4.2S1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/>',
    expand: '<path d="M9.5 2.5h4v4M6.5 13.5h-4v-4M13.5 2.5L9 7M2.5 13.5L7 9"/>',
    open: '<path d="M9.5 2.5h4v4M13.5 2.5L7.5 8.5"/><path d="M12 9v3.2a1.3 1.3 0 0 1-1.3 1.3H3.8A1.3 1.3 0 0 1 2.5 12.2V5.3A1.3 1.3 0 0 1 3.8 4H7"/>',
    folder: '<path d="M1.8 4.2a1.2 1.2 0 0 1 1.2-1.2h3.1l1.5 1.5H13a1.2 1.2 0 0 1 1.2 1.2v6.1A1.2 1.2 0 0 1 13 13H3a1.2 1.2 0 0 1-1.2-1.2z"/>',
    copy: '<rect x="5.2" y="5.2" width="8.3" height="8.3" rx="1.4"/><path d="M3.8 10.8H3.4A1.4 1.4 0 0 1 2 9.4V3.4A1.4 1.4 0 0 1 3.4 2h6a1.4 1.4 0 0 1 1.4 1.4v.4"/>',
    check: '<path d="M3 8.5l3.2 3.2L13 4.5"/>',
    play: '<path d="M4.5 3.2l8.5 4.8-8.5 4.8z"/>',
    chev: '<path d="M4.5 6.2L8 9.8l3.5-3.6"/>',
    files: '<path d="M4.5 2h5l3 3v7.5a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z"/><path d="M9.5 2v3h3"/><path d="M2.5 5.2v8.3a1 1 0 0 0 1 1h6"/>',
  };

  let statSeq = 0;
  let previewSeq = 0;
  const pendingStats = new Map();
  const pendingPreviews = new Map();

  function svgEl(paths, cls) {
    const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    s.setAttribute("viewBox", "0 0 16 16");
    s.setAttribute("aria-hidden", "true");
    if (cls) s.setAttribute("class", cls);
    s.innerHTML = paths;
    return s;
  }

  function formatBytes(n) {
    const b = Number(n);
    if (!Number.isFinite(b) || b <= 0) return "";
    if (b < 1024) return `${b} B`;
    if (b < 1024 * 1024) return `${(b / 1024).toFixed(b < 10240 ? 1 : 0)} KB`;
    if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(2)} MB`;
    return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }

  function formatDuration(secs) {
    if (!Number.isFinite(secs) || secs <= 0) return "";
    const total = Math.round(secs);
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
    return `${m}:${String(s).padStart(2, "0")}`;
  }

  function normalizeDedupKey(raw) {
    let s = String(raw || "").trim();
    if (s.startsWith("<") && s.endsWith(">")) s = s.slice(1, -1).trim();
    if (/^file:\/\//i.test(s)) {
      s = s.replace(/^file:\/\/(?:localhost)?/i, "");
      try { s = decodeURIComponent(s.split(/[?#]/)[0]); } catch { s = s.split(/[?#]/)[0]; }
      if (/^\/[A-Za-z]:[\\/]/.test(s)) s = s.slice(1);
    } else {
      s = s.split(/[?#]/)[0];
    }
    return s.replace(/\\/g, "/").replace(/\/+/g, "/").toLowerCase();
  }

  function pdfEmbedSrc(mediaUrl) {
    if (!mediaUrl) return "";
    // Preserve #page=N if already in the URL; append Chromium PDF viewer fit parameter.
    if (mediaUrl.includes("#")) return `${mediaUrl}&view=FitH`;
    return `${mediaUrl}#view=FitH`;
  }

  function copyWithFeedback(btn, text, labelIdle) {
    if (!text) return;
    navigator.clipboard.writeText(text).then(() => {
      btn.classList.add("copied");
      const lbl = btn.querySelector(".fc-btn-lbl");
      if (lbl) lbl.textContent = "Copied";
      clearTimeout(btn._cpT);
      btn._cpT = setTimeout(() => {
        btn.classList.remove("copied");
        if (lbl) lbl.textContent = labelIdle || "Copy path";
      }, 1500);
    }).catch(() => toast("Could not copy path to clipboard.", 2500, true));
  }

  function makeActionBtn(iconName, label, title, cls, onClick) {
    const b = el("button", `fc-btn${cls ? ` ${cls}` : ""}`);
    b.type = "button";
    b.title = title || label;
    b.appendChild(svgEl(ACT_ICONS[iconName] || ACT_ICONS.open));
    b.appendChild(el("span", "fc-btn-lbl", label));
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      onClick(b, e);
    });
    return b;
  }

  // ========================================================================
  // FULLSCREEN LIGHTBOX / MEDIA VIEWER MODAL
  // ========================================================================
  let lightbox = null;
  let lbZoom = 0; // 0 = fit, 100/150/200 = explicit %

  function ensureLightbox() {
    if (lightbox) return lightbox;
    const overlay = el("div", "media-lightbox");
    overlay.id = "media-lightbox";
    overlay.hidden = true;
    overlay.setAttribute("role", "dialog");
    overlay.setAttribute("aria-modal", "true");
    overlay.setAttribute("aria-label", "File viewer");

    const sheet = el("div", "mlb-sheet");
    const head = el("div", "mlb-head");
    const titleWrap = el("div", "mlb-title-wrap");
    const badge = el("span", "mlb-badge");
    const title = el("div", "mlb-title");
    const sub = el("div", "mlb-sub");
    const textCol = el("div", "mlb-text-col");
    textCol.append(title, sub);
    titleWrap.append(badge, textCol);

    const actions = el("div", "mlb-actions");
    const closeBtn = el("button", "icon-btn mlb-close", "×");
    closeBtn.type = "button";
    closeBtn.title = "Close viewer (Esc)";
    closeBtn.setAttribute("aria-label", "Close viewer");
    closeBtn.addEventListener("click", closeLightbox);
    head.append(titleWrap, actions, closeBtn);

    const stage = el("div", "mlb-stage");
    sheet.append(head, stage);
    // Tab past the last control comes round to the first, and Shift+Tab before the first goes round to the last:
    // two stops at the edges that are never seen and hand the keyboard on at once. The controls of a video, an
    // audio player or a PDF keep their own Tab order inside, which a check of the focused element cannot see.
    const edge = (dir) => {
      const stop = el("span", "mlb-trap");
      stop.tabIndex = 0;
      stop.setAttribute("aria-hidden", "true");
      stop.addEventListener("focus", () => focusEdge(sheet, dir));
      return stop;
    };
    overlay.append(edge(-1), sheet, edge(1));

    overlay.addEventListener("mousedown", (e) => {
      if (e.target !== overlay) return;
      // Kept from the click itself, which would take focus off what the viewer gives it back to.
      e.preventDefault();
      closeLightbox();
    });
    ($("app") || document.body).appendChild(overlay);
    // It holds the keyboard as Settings and the dialogs do (theme.js): what is behind it is made inert, the
    // keyboard starts on Close, and it goes back to what opened the viewer when the viewer closes.
    if (window.registerFocusLayer) window.registerFocusLayer(overlay, () => closeBtn);
    lightbox = { overlay, sheet, badge, title, sub, actions, stage };
    return lightbox;
  }

  // The first (dir 1) or last (dir -1) control in the viewer that takes focus. A scrolled picture or text box
  // is tried too: the browser lets the keyboard into one only when it can scroll.
  const TABBABLE = "button, [href], input, select, textarea, iframe, video, audio, [tabindex], .mlb-code, .mlb-img-wrap";
  function focusEdge(root, dir) {
    const all = [...root.querySelectorAll(TABBABLE)].filter((n) => n.getAttribute("tabindex") !== "-1" && !n.disabled && n.getClientRects().length > 0);
    if (dir < 0) all.reverse();
    for (const n of all) {
      n.focus({ preventScroll: true });
      if (document.activeElement === n) return;
    }
  }

  function closeLightbox() {
    if (!lightbox || lightbox.overlay.hidden) return;
    lightbox.stage.querySelectorAll("video, audio").forEach((m) => {
      try { m.pause(); m.removeAttribute("src"); m.load(); } catch {}
    });
    lightbox.stage.textContent = "";
    lightbox.overlay.hidden = true;
    lbZoom = 0;
    if (window.syncFocusLayers) window.syncFocusLayers();
  }

  // Drawn above everything else, so it has the keys first (window, capture): Esc closes the viewer and nothing
  // under it, and Ctrl+K does not open the command list underneath it, where that list would take Enter and the
  // arrow keys from the viewer's own buttons.
  window.addEventListener("keydown", (e) => {
    if (!lightbox || lightbox.overlay.hidden) return;
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeLightbox();
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      e.stopPropagation();
    }
  }, true);

  function openLightbox(item, textPreviewData) {
    const lb = ensureLightbox();
    lb.stage.querySelectorAll("video, audio").forEach((m) => {
      try { m.pause(); } catch {}
    });
    lb.stage.textContent = "";
    lb.actions.textContent = "";
    lbZoom = 0;

    const km = KIND_META[item.kind] || KIND_META.file;
    lb.badge.className = `mlb-badge fc-k-${item.kind || "file"}`;
    lb.badge.textContent = (item.ext || km.label).toUpperCase().slice(0, 5);
    lb.title.textContent = item.name || item.path || "File";
    const metaParts = [];
    if (item.size) metaParts.push(formatBytes(item.size));
    if (item.path) metaParts.push(item.path);
    lb.sub.textContent = metaParts.join(" · ");
    lb.sub.title = item.path || "";

    if (item.kind === "image" && item.media_url) {
      const zoomBtn = el("button", "fc-btn", "Fit");
      zoomBtn.type = "button";
      zoomBtn.title = "Toggle image zoom";
      const img = el("img", "mlb-img");
      img.src = item.media_url;
      img.alt = item.name || "";
      const applyZoom = () => {
        if (lbZoom === 0) {
          img.classList.remove("zoomed");
          img.style.width = "";
          zoomBtn.textContent = "Fit";
        } else {
          img.classList.add("zoomed");
          img.style.width = `${Math.round((img.naturalWidth || 900) * (lbZoom / 100))}px`;
          zoomBtn.textContent = `${lbZoom}%`;
        }
      };
      const cycleZoom = () => {
        const steps = [0, 100, 150, 200];
        lbZoom = steps[(steps.indexOf(lbZoom) + 1) % steps.length];
        applyZoom();
      };
      zoomBtn.addEventListener("click", cycleZoom);
      img.addEventListener("click", cycleZoom);
      lb.actions.appendChild(zoomBtn);
      const wrap = el("div", "mlb-img-wrap");
      wrap.appendChild(img);
      lb.stage.appendChild(wrap);
    } else if (item.kind === "pdf" && item.media_url) {
      const frame = el("iframe", "mlb-pdf");
      frame.src = pdfEmbedSrc(item.media_url);
      frame.title = item.name || "PDF viewer";
      lb.stage.appendChild(frame);
    } else if (item.kind === "video" && item.media_url) {
      const vid = el("video", "mlb-video");
      vid.src = item.media_url;
      vid.controls = true;
      vid.autoplay = true;
      vid.playsInline = true;
      lb.stage.appendChild(vid);
    } else if (item.kind === "audio" && item.media_url) {
      const box = el("div", "mlb-audio-box");
      const art = el("div", `fc-icon fc-k-audio mlb-audio-ico`);
      art.appendChild(svgEl(KIND_META.audio.icon));
      const aud = el("audio", "mlb-audio");
      aud.src = item.media_url;
      aud.controls = true;
      aud.autoplay = true;
      box.append(art, el("div", "mlb-audio-name", item.name || ""), el("div", "mlb-audio-path", item.path || ""), aud);
      lb.stage.appendChild(box);
    } else if (textPreviewData && typeof textPreviewData.content === "string") {
      const pre = el("pre", "mlb-code");
      const code = el("code");
      if (window.highlight && textPreviewData.ext) {
        code.innerHTML = window.highlight(textPreviewData.content, textPreviewData.ext);
      } else {
        code.textContent = textPreviewData.content;
      }
      pre.appendChild(code);
      lb.stage.appendChild(pre);
    }

    lb.actions.appendChild(
      makeActionBtn("open", item.kind === "html" ? "Open in browser" : "Open", "Open with default application", "primary", () => {
        post({ t: "open_file", path: item.path });
      }),
    );
    lb.actions.appendChild(
      makeActionBtn("folder", "Show in folder", "Reveal file in folder", "", () => {
        post({ t: "reveal_file", path: item.path });
      }),
    );
    lb.actions.appendChild(
      makeActionBtn("copy", "Copy path", "Copy full file path", "", (b) => {
        copyWithFeedback(b, item.path, "Copy path");
      }),
    );

    lb.overlay.hidden = false;
    if (window.syncFocusLayers) window.syncFocusLayers();
  }

  // ========================================================================
  // INLINE FILE & MEDIA CARD RENDERER
  // ========================================================================
  function splitPathParts(item) {
    const full = String(item.path || item.raw || "");
    const name = item.name || full.split(/[\\/]/).filter(Boolean).pop() || full;
    let dir = item.dir || "";
    if (!dir && full.length > name.length) {
      dir = full.slice(0, full.length - name.length);
    }
    if (dir && !/[\\/]$/.test(dir)) {
      dir += full.includes("\\") ? "\\" : "/";
    }
    return { dir, name, full };
  }

  function buildMediaCard(item, opts) {
    const kind = item.kind || "file";
    const km = KIND_META[kind] || KIND_META.file;
    const exists = !!item.exists;
    const card = el("div", `fc-card fc-kind-${kind}${exists ? "" : " fc-missing"}`);
    card.dataset.fileKey = normalizeDedupKey(item.path || item.raw);
    card.dataset.rawKey = normalizeDedupKey(item.raw);
    card._item = item;

    // --- Header row ---
    const head = el("div", "fc-head");
    const ico = el("div", `fc-icon fc-k-${kind}`);
    ico.appendChild(svgEl(km.icon));

    const info = el("div", "fc-info");
    const nameRow = el("div", "fc-name-row");
    const nameEl = el("span", "fc-name", item.name || item.path || item.raw);
    nameEl.title = item.path || item.raw || "";
    const typePill = el("span", `fc-pill fc-k-${kind}`, (item.ext || km.label).toUpperCase().slice(0, 6));
    nameRow.append(nameEl, typePill);

    const metaRow = el("div", "fc-meta");
    const addMeta = (txt, cls) => {
      if (!txt) return null;
      const sp = el("span", cls || "fc-meta-item", txt);
      metaRow.appendChild(sp);
      return sp;
    };
    if (exists) {
      if (item.size) addMeta(formatBytes(item.size));
      if (item.fragment && kind === "pdf" && item.fragment.startsWith("page=")) {
        addMeta(`Page ${item.fragment.slice(5)}`, "fc-meta-item fc-meta-accent");
      }
    } else {
      addMeta("File not found on disk", "fc-meta-item fc-meta-warn");
    }
    const dynMeta = el("span", "fc-meta-item fc-meta-dyn");
    dynMeta.hidden = true;
    metaRow.appendChild(dynMeta);

    info.append(nameRow, metaRow);

    // --- Actions toolbar ---
    const actions = el("div", "fc-actions");
    const stage = el("div", "fc-stage");
    stage.hidden = true;

    const canStream = exists && !!item.media_url && (kind === "pdf" || kind === "video" || kind === "audio" || kind === "image");
    const canTextPreview = exists && !!item.text_previewable;
    let stageMounted = false;
    let cachedTextData = null;

    const setPreviewOpen = (open) => {
      stage.hidden = !open;
      card.classList.toggle("fc-open", open);
      if (toggleBtn) {
        const lbl = toggleBtn.querySelector(".fc-btn-lbl");
        if (lbl) {
          lbl.textContent = open
            ? "Hide"
            : kind === "pdf"
              ? "Preview PDF"
              : kind === "video"
                ? "Play video"
                : kind === "audio"
                  ? "Play audio"
                  : kind === "image"
                    ? "Preview"
                    : "Quick view";
        }
        toggleBtn.setAttribute("aria-expanded", String(open));
      }
      if (!open) {
        stage.querySelectorAll("video, audio").forEach((m) => {
          try { m.pause(); } catch {}
        });
        return;
      }
      if (stageMounted) return;
      stageMounted = true;

      if (kind === "pdf" && item.media_url) {
        const frameWrap = el("div", "fc-pdf-wrap");
        const frame = el("iframe", "fc-pdf-frame");
        frame.src = pdfEmbedSrc(item.media_url);
        frame.title = item.name || "PDF preview";
        frameWrap.appendChild(frame);

        const foot = el("div", "fc-foot");
        foot.appendChild(el("span", "fc-foot-note", "Embedded PDF viewer — scroll or use toolbar to navigate pages"));
        const footActs = el("div", "fc-foot-acts");
        const tallBtn = el("button", "fc-foot-btn", "Taller");
        tallBtn.type = "button";
        tallBtn.addEventListener("click", () => {
          const tall = frameWrap.classList.toggle("tall");
          tallBtn.textContent = tall ? "Compact" : "Taller";
        });
        const fullBtn = el("button", "fc-foot-btn", "Fullscreen");
        fullBtn.type = "button";
        fullBtn.addEventListener("click", () => openLightbox(item));
        footActs.append(tallBtn, fullBtn);
        foot.appendChild(footActs);
        stage.append(frameWrap, foot);
      } else if (kind === "video" && item.media_url) {
        const wrap = el("div", "fc-video-wrap");
        const vid = el("video", "fc-video");
        vid.src = item.media_url;
        vid.controls = true;
        vid.playsInline = true;
        vid.preload = "metadata";
        vid.addEventListener("loadedmetadata", () => {
          const parts = [];
          if (vid.videoWidth && vid.videoHeight) parts.push(`${vid.videoWidth}×${vid.videoHeight}`);
          if (vid.duration) parts.push(formatDuration(vid.duration));
          if (parts.length) {
            dynMeta.textContent = parts.join(" · ");
            dynMeta.hidden = false;
          }
          if (S.stick && !S.loading) follow();
        });
        vid.addEventListener("error", () => {
          wrap.textContent = "";
          const err = el("div", "fc-media-err");
          err.append(
            el("span", "", "This video codec cannot play inline in WebView2."),
            makeActionBtn("open", "Open in media player", "Play in default OS app", "primary", () => post({ t: "open_file", path: item.path })),
          );
          wrap.appendChild(err);
        });
        wrap.appendChild(vid);
        stage.appendChild(wrap);
      } else if (kind === "audio" && item.media_url) {
        const wrap = el("div", "fc-audio-wrap");
        const aud = el("audio", "fc-audio");
        aud.src = item.media_url;
        aud.controls = true;
        aud.preload = "metadata";
        aud.addEventListener("loadedmetadata", () => {
          const d = formatDuration(aud.duration);
          if (d) {
            dynMeta.textContent = d;
            dynMeta.hidden = false;
          }
        });
        aud.addEventListener("error", () => {
          wrap.textContent = "";
          const err = el("div", "fc-media-err");
          err.append(
            el("span", "", "This audio format cannot play inline."),
            makeActionBtn("open", "Open in audio player", "Play in default OS app", "primary", () => post({ t: "open_file", path: item.path })),
          );
          wrap.appendChild(err);
        });
        wrap.appendChild(aud);
        stage.appendChild(wrap);
      } else if (kind === "image" && item.media_url) {
        const wrap = el("div", "fc-img-wrap");
        const img = el("img", "fc-img");
        img.src = item.media_url;
        img.alt = item.name || "";
        img.loading = "lazy";
        img.title = "Click to zoom fullscreen";
        img.addEventListener("load", () => {
          if (img.naturalWidth && img.naturalHeight) {
            dynMeta.textContent = `${img.naturalWidth}×${img.naturalHeight}`;
            dynMeta.hidden = false;
          }
          if (S.stick && !S.loading) follow();
        });
        img.addEventListener("click", () => openLightbox(item));
        img.addEventListener("error", () => {
          wrap.textContent = "";
          wrap.appendChild(el("div", "fc-media-err", "Could not render image preview inline. Click Open to view."));
        });
        wrap.appendChild(img);
        stage.appendChild(wrap);
      } else if (canTextPreview) {
        const loading = el("div", "fc-text-loading", "Loading preview…");
        stage.appendChild(loading);
        const seq = ++previewSeq;
        pendingPreviews.set(seq, (data) => {
          stage.textContent = "";
          if (!data || data.error) {
            stage.appendChild(el("div", "fc-media-err", (data && data.error) || "Could not preview file."));
            return;
          }
          if (data.binary) {
            stage.appendChild(el("div", "fc-media-err", "Binary file — click Open to view in its default application."));
            return;
          }
          cachedTextData = data;
          const pre = el("pre", "fc-text-pre");
          const code = el("code");
          if (window.highlight && data.ext) {
            code.innerHTML = window.highlight(data.content || "", data.ext);
          } else {
            code.textContent = data.content || "";
          }
          pre.appendChild(code);
          const foot = el("div", "fc-foot");
          const note = `${data.lines || 0} line${data.lines === 1 ? "" : "s"}${data.truncated ? " · showing first 160 KB" : ""}`;
          foot.appendChild(el("span", "fc-foot-note", note));
          const footActs = el("div", "fc-foot-acts");
          const cpContent = el("button", "fc-foot-btn", "Copy content");
          cpContent.type = "button";
          cpContent.addEventListener("click", () => {
            navigator.clipboard.writeText(data.content || "").then(() => {
              cpContent.textContent = "Copied";
              setTimeout(() => { cpContent.textContent = "Copy content"; }, 1400);
            });
          });
          const expBtn = el("button", "fc-foot-btn", "Expand");
          expBtn.type = "button";
          expBtn.addEventListener("click", () => openLightbox(item, data));
          footActs.append(cpContent, expBtn);
          foot.appendChild(footActs);
          stage.append(pre, foot);
        });
        post({ t: "local_file_preview", seq, path: item.path });
      }
    };

    let toggleBtn = null;
    if (canStream || canTextPreview) {
      const iconKey = (kind === "video" || kind === "audio") ? "play" : "eye";
      toggleBtn = makeActionBtn(iconKey, "Preview", "Toggle inline viewer", "fc-toggle", () => {
        setPreviewOpen(stage.hidden);
      });
      actions.appendChild(toggleBtn);
    }

    if (canStream) {
      actions.appendChild(
        makeActionBtn("expand", "Expand", "Open fullscreen viewer", "", () => {
          openLightbox(item);
        }),
      );
    }

    if (exists) {
      const openLabel = kind === "html" ? "Open in browser" : "Open";
      actions.appendChild(
        makeActionBtn("open", openLabel, "Open with default application", kind === "html" || (!canStream && !canTextPreview) ? "primary" : "", () => {
          post({ t: "open_file", path: item.path });
        }),
      );
    }

    actions.appendChild(
      makeActionBtn("folder", exists ? "Folder" : "Open folder", "Show exact file in folder", "", () => {
        post({ t: "reveal_file", path: item.path || item.raw });
      }),
    );

    actions.appendChild(
      makeActionBtn("copy", "Copy path", "Copy exact file location", "", (b) => {
        copyWithFeedback(b, item.path || item.raw, "Copy path");
      }),
    );

    head.append(ico, info, actions);

    // --- Location bar (always shows BOTH directory path and exact filename clearly!) ---
    const { dir, name, full } = splitPathParts(item);
    const loc = el("div", "fc-loc");
    const locFolderBtn = el("button", "fc-loc-ico");
    locFolderBtn.type = "button";
    locFolderBtn.title = "Show in folder";
    locFolderBtn.setAttribute("aria-label", "Show in folder");
    locFolderBtn.appendChild(svgEl(ACT_ICONS.folder));
    locFolderBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      post({ t: "reveal_file", path: full });
    });

    const locText = el("div", "fc-loc-path");
    locText.title = `${full} (double-click to copy)`;
    if (dir) locText.appendChild(el("span", "fc-loc-dir", dir));
    locText.appendChild(el("span", "fc-loc-file", name));
    locText.addEventListener("dblclick", () => {
      navigator.clipboard.writeText(full).then(() => toast("Copied file path.", 1800));
    });

    loc.append(locFolderBtn, locText);

    card.append(head, loc, stage);

    card._openPreview = () => {
      if (canStream || canTextPreview) setPreviewOpen(true);
    };
    card._openLightbox = () => {
      if (canStream) openLightbox(item);
      else if (cachedTextData) openLightbox(item, cachedTextData);
      else if (exists) post({ t: "open_file", path: item.path });
    };

    // Auto-expand inline viewers for immediate zero-hunting viewing & playback!
    if (canStream && opts && opts.autoExpand) {
      setPreviewOpen(true);
    } else if (toggleBtn) {
      setPreviewOpen(false);
    }

    return card;
  }

  // ========================================================================
  // COMPACT COLLAPSIBLE REFERENCED FILES DROPDOWN (for code/markdown/text/extra files)
  // ========================================================================
  function isRichMediaItem(item) {
    if (!item || !item.exists) return false;
    const k = item.kind || "file";
    if (item.media_url && (k === "pdf" || k === "video" || k === "audio" || k === "image")) return true;
    return k === "slides" || k === "doc" || k === "sheet" || k === "html" || k === "archive";
  }

  function buildCompactFileRow(item) {
    const kind = item.kind || "file";
    const km = KIND_META[kind] || KIND_META.file;
    const exists = !!item.exists;
    const { dir, name, full } = splitPathParts(item);

    const wrap = el("div", `fc-ref-item${exists ? "" : " fc-missing"}`);
    wrap.dataset.fileKey = normalizeDedupKey(item.path || item.raw);
    wrap.dataset.rawKey = normalizeDedupKey(item.raw);
    wrap._item = item;

    const row = el("div", "fc-ref-row");
    const tag = el("span", `fc-pill fc-k-${kind} fc-ref-tag`, (item.ext || km.label).toUpperCase().slice(0, 5));

    const mid = el("div", "fc-ref-mid");
    const top = el("div", "fc-ref-top");
    const nameEl = el("span", "fc-ref-name", name);
    nameEl.title = full;
    top.appendChild(nameEl);
    if (exists && item.size) {
      top.appendChild(el("span", "fc-ref-size", formatBytes(item.size)));
    } else if (!exists) {
      top.appendChild(el("span", "fc-ref-miss", "not found"));
    }
    const pathEl = el("div", "fc-ref-path");
    pathEl.title = `${full} (double-click to copy)`;
    if (dir) pathEl.appendChild(el("span", "fc-loc-dir", dir));
    pathEl.appendChild(el("span", "fc-loc-file", name));
    pathEl.addEventListener("dblclick", () => {
      navigator.clipboard.writeText(full).then(() => toast("Copied file path.", 1800));
    });
    mid.append(top, pathEl);

    const acts = el("div", "fc-ref-acts");
    const previewBox = el("div", "fc-ref-preview");
    previewBox.hidden = true;
    let previewLoaded = false;
    let cachedText = null;

    const canStream = exists && !!item.media_url && (kind === "pdf" || kind === "video" || kind === "audio" || kind === "image");
    const canText = exists && !!item.text_previewable;

    const openRowPreview = () => {
      if (canStream) {
        openLightbox(item);
        return;
      }
      if (!canText) {
        if (exists) post({ t: "open_file", path: item.path });
        return;
      }
      const nextOpen = previewBox.hidden;
      previewBox.hidden = !nextOpen;
      wrap.classList.toggle("open", nextOpen);
      if (!nextOpen || previewLoaded) return;
      previewLoaded = true;
      previewBox.appendChild(el("div", "fc-text-loading", "Loading preview…"));
      const seq = ++previewSeq;
      pendingPreviews.set(seq, (data) => {
        previewBox.textContent = "";
        if (!data || data.error) {
          previewBox.appendChild(el("div", "fc-media-err", (data && data.error) || "Could not preview file."));
          return;
        }
        if (data.binary) {
          previewBox.appendChild(el("div", "fc-media-err", "Binary file — click Open to view."));
          return;
        }
        cachedText = data;
        const pre = el("pre", "fc-text-pre");
        const code = el("code");
        if (window.highlight && data.ext) code.innerHTML = window.highlight(data.content || "", data.ext);
        else code.textContent = data.content || "";
        pre.appendChild(code);
        const foot = el("div", "fc-foot");
        foot.appendChild(el("span", "fc-foot-note", `${data.lines || 0} line${data.lines === 1 ? "" : "s"}${data.truncated ? " · first 160 KB" : ""}`));
        const footActs = el("div", "fc-foot-acts");
        const exp = el("button", "fc-foot-btn", "Expand");
        exp.type = "button";
        exp.addEventListener("click", () => openLightbox(item, cachedText));
        const hide = el("button", "fc-foot-btn", "Hide");
        hide.type = "button";
        hide.addEventListener("click", () => { previewBox.hidden = true; wrap.classList.remove("open"); });
        footActs.append(exp, hide);
        foot.appendChild(footActs);
        previewBox.append(pre, foot);
      });
      post({ t: "local_file_preview", seq, path: item.path });
    };

    if (canStream || canText) {
      acts.appendChild(makeActionBtn("eye", "View", canStream ? "View fullscreen" : "Quick view inline", "compact", openRowPreview));
    }
    if (exists) {
      acts.appendChild(makeActionBtn("open", "Open", "Open with default app", "compact", () => post({ t: "open_file", path: item.path })));
    }
    acts.appendChild(makeActionBtn("folder", "Folder", "Show in folder", "compact", () => post({ t: "reveal_file", path: full })));
    acts.appendChild(makeActionBtn("copy", "Copy", "Copy exact file path", "compact", (b) => copyWithFeedback(b, full, "Copy")));

    row.append(tag, mid, acts);
    wrap.append(row, previewBox);
    wrap._openPreview = openRowPreview;
    return wrap;
  }

  function buildReferencedFilesDropdown(items, labelWord) {
    const group = el("div", "fc-ref-group");
    const head = el("button", "fc-ref-head");
    head.type = "button";
    head.setAttribute("aria-expanded", "false");

    const ico = el("span", "fc-ref-hico");
    ico.appendChild(svgEl(ACT_ICONS.files));

    const count = el("span", "fc-ref-count", `${items.length} ${labelWord}${items.length === 1 ? "" : "s"}`);

    const names = items.slice(0, 3).map((it) => it.name || splitPathParts(it).name);
    const previewTxt = names.join(", ") + (items.length > 3 ? ` +${items.length - 3} more` : "");
    const summary = el("span", "fc-ref-summary", previewTxt);

    const chev = el("span", "fc-ref-chev");
    chev.appendChild(svgEl(ACT_ICONS.chev));

    head.append(ico, count, summary, chev);

    const list = el("div", "fc-ref-list");
    list.hidden = true;
    let built = false;

    const ensureBuilt = () => {
      if (built) return;
      built = true;
      for (const it of items) {
        list.appendChild(buildCompactFileRow(it));
      }
    };

    const setOpen = (open) => {
      if (open) ensureBuilt();
      list.hidden = !open;
      group.classList.toggle("open", open);
      head.setAttribute("aria-expanded", String(open));
    };

    head.addEventListener("click", () => setOpen(list.hidden));
    group.append(head, list);
    group._setOpen = setOpen;
    group._ensureBuilt = ensureBuilt;
    return group;
  }

  // ========================================================================
  // MESSAGE SCANNER & ASYNC STAT HYDRATION
  // ========================================================================
  function collectCandidates(msgEl) {
    const seen = new Set();
    const out = []; // { raw, explicit }
    const addCand = (raw, explicit) => {
      const trimmed = String(raw || "").trim();
      if (!trimmed) return;
      const key = normalizeDedupKey(trimmed);
      if (!key) return;
      const existing = out.find((x) => x.key === key);
      if (existing) {
        if (explicit) existing.explicit = true;
        return;
      }
      if (seen.has(key)) return;
      seen.add(key);
      out.push({ raw: trimmed, key, explicit: !!explicit });
    };

    // 1. Explicit local file links parsed by inline() in app.js ([name](file:///...), ![alt](...), bare file:///)
    msgEl.querySelectorAll(".file-link[data-file-path]").forEach((a) => {
      addCand(a.dataset.filePath, true);
    });

    // 2. Inline <code> paths pointing at rich deliverables/media (skip fenced code blocks inside <pre>)
    msgEl.querySelectorAll(":not(pre):not(.code-body) > code").forEach((c) => {
      if (c.closest("pre, .code-body, .fc-tray")) return;
      const txt = (c.textContent || "").trim().replace(/^["']|["']$/g, "");
      if (!txt || txt.includes("\n") || txt.length > 340) return;
      if (/^(?:https?:|mailto:|data:|javascript:)/i.test(txt)) return;
      if (MEDIA_EXT_RE.test(txt)) {
        addCand(txt, false);
      }
    });

    // 3. Bare absolute Windows/Unix media paths written in plain prose
    const walker = document.createTreeWalker(msgEl, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        const p = node.parentElement;
        if (!p || p.closest("pre, code, a, .turn-acts, .fc-tray")) return NodeFilter.FILTER_REJECT;
        return node.nodeValue && node.nodeValue.length >= 6 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
      },
    });
    let tn;
    while ((tn = walker.nextNode())) {
      BARE_PATH_RE.lastIndex = 0;
      let m;
      while ((m = BARE_PATH_RE.exec(tn.nodeValue)) !== null) {
        addCand(m[1], false);
      }
    }

    return out.slice(0, 16);
  }

  function hydrateMessageMedia(msgEl) {
    if (!msgEl || !msgEl.classList || !msgEl.classList.contains("msg-ai")) return;
    if (S.streaming && S.streaming.node === msgEl) return;
    if (msgEl.dataset.mediaHydrated) return;

    const cands = collectCandidates(msgEl);
    if (!cands.length) {
      msgEl.dataset.mediaHydrated = "0";
      return;
    }
    msgEl.dataset.mediaHydrated = "1";

    const seq = ++statSeq;
    pendingStats.set(seq, { msgEl, cands });
    post({ t: "stat_files", seq, paths: cands.map((c) => c.raw) });
  }

  function renderStatsForMessage(entry, items) {
    const { msgEl, cands } = entry;
    if (!msgEl || !msgEl.isConnected || !Array.isArray(items)) return;

    const explicitByRaw = new Map(cands.map((c) => [c.raw, c.explicit]));
    const dedupResolved = new Set();
    const valid = [];

    for (const item of items) {
      if (!item || item.invalid) continue;
      const isExplicit = !!explicitByRaw.get(item.raw);
      if (!item.exists && !isExplicit) continue;
      const key = normalizeDedupKey(item.path || item.raw);
      if (dedupResolved.has(key)) continue;
      dedupResolved.add(key);
      valid.push(item);
    }
    if (!valid.length) return;

    // Remove any older tray before rebuilding
    const old = msgEl.querySelector(":scope > .fc-tray");
    if (old) old.remove();

    // Split into primary rich media/deliverables (PDF, video, audio, image, slides, docs, HTML)
    // vs. referenced code/markdown/text files so coding replies never push the AI answer off-screen.
    const richItems = [];
    const refItems = [];
    for (const item of valid) {
      if (isRichMediaItem(item)) richItems.push(item);
      else refItems.push(item);
    }

    // Keep at most 2 rich deliverable cards directly visible; fold any extra into the compact dropdown.
    const primaryRich = richItems.slice(0, 2);
    const overflowRich = richItems.slice(2);
    const dropdownItems = [...overflowRich, ...refItems];

    const tray = el("div", "fc-tray");
    let autoPdfCount = 0;
    let autoMediaCount = 0;

    for (const item of primaryRich) {
      let autoExpand = false;
      if (item.exists && item.media_url) {
        if (item.kind === "pdf") {
          autoExpand = autoPdfCount < 1;
          autoPdfCount++;
        } else if (item.kind === "video" || item.kind === "audio" || item.kind === "image") {
          autoExpand = autoMediaCount < 2;
          autoMediaCount++;
        }
      }
      const card = buildMediaCard(item, { autoExpand });
      tray.appendChild(card);
    }

    if (dropdownItems.length > 0) {
      const labelWord = primaryRich.length > 0 ? "more file" : "referenced file";
      tray.appendChild(buildReferencedFilesDropdown(dropdownItems, labelWord));
    }

    // Insert before .turn-acts so the floating action bar stays at the bottom-right cleanly.
    const tacts = msgEl.querySelector(":scope > .turn-acts");
    if (tacts) msgEl.insertBefore(tray, tacts);
    else msgEl.appendChild(tray);

    // Upgrade matching inline .file-link pills with verified full path & size tooltip.
    msgEl.querySelectorAll(".file-link[data-file-path]").forEach((a) => {
      const k = normalizeDedupKey(a.dataset.filePath);
      const match = valid.find((it) => normalizeDedupKey(it.raw) === k || normalizeDedupKey(it.path) === k);
      if (!match) return;
      a.dataset.resolvedPath = match.path || "";
      a.title = match.exists
        ? `${match.path}${match.size ? ` (${formatBytes(match.size)})` : ""} — click to preview or reveal`
        : `${match.path || match.raw} (not found on disk)`;
      a.classList.toggle("fl-missing", !match.exists);
    });

    // Only nudge scroll if the added tray is compact (never push the AI's reply text above the viewport!).
    if (S.stick && !S.loading && primaryRich.length === 0) follow();
  }

  function enhanceMediaInNode(root) {
    if (!root) return;
    if (root.matches && root.matches(".msg-ai")) {
      hydrateMessageMedia(root);
      return;
    }
    if (!root.querySelectorAll) return;
    // Batch all unhydrated AI messages in `root` into one deduplicated `stat_files` IPC call
    // instead of firing N simultaneous IPCs when opening a long conversation.
    const msgs = [...root.querySelectorAll(".msg-ai")];
    const entries = [];
    const uniquePaths = [];
    const seenPath = new Set();
    for (const msgEl of msgs) {
      if (S.streaming && S.streaming.node === msgEl) continue;
      if (msgEl.dataset.mediaHydrated) continue;
      const cands = collectCandidates(msgEl);
      if (!cands.length) {
        msgEl.dataset.mediaHydrated = "0";
        continue;
      }
      msgEl.dataset.mediaHydrated = "1";
      entries.push({ msgEl, cands });
      for (const c of cands) {
        if (!seenPath.has(c.raw)) {
          seenPath.add(c.raw);
          uniquePaths.push(c.raw);
        }
      }
    }
    if (!entries.length) return;
    const seq = ++statSeq;
    pendingStats.set(seq, { batch: entries });
    post({ t: "stat_files", seq, paths: uniquePaths });
  }

  // Clicking an inline .file-link scrolls to its rich viewer card (or opens fullscreen if already focused).
  window.onLocalFileLinkClick = function (a, e) {
    const raw = a.dataset.resolvedPath || a.dataset.filePath || "";
    const msgEl = a.closest(".msg-ai");
    if (msgEl) {
      const key = normalizeDedupKey(raw);
      const card = [...msgEl.querySelectorAll(".fc-card")].find(
        (c) => c.dataset.fileKey === key || c.dataset.rawKey === key,
      );
      if (card) {
        if (e && (e.ctrlKey || e.metaKey)) {
          post({ t: "open_file", path: card._item?.path || raw });
          return;
        }
        if (card.classList.contains("fc-open") && card._item && card._item.media_url) {
          card._openLightbox();
          return;
        }
        card._openPreview();
        card.scrollIntoView({ behavior: "smooth", block: "nearest" });
        card.classList.remove("fc-flash");
        requestAnimationFrame(() => {
          card.classList.add("fc-flash");
          setTimeout(() => card.classList.remove("fc-flash"), 900);
        });
        return;
      }
      // Also check compact referenced-files dropdown: expand it, jump to the row, and toggle its preview.
      const refGroup = msgEl.querySelector(".fc-ref-group");
      if (refGroup && refGroup._ensureBuilt) {
        refGroup._setOpen(true);
        const row = [...refGroup.querySelectorAll(".fc-ref-item")].find(
          (r) => r.dataset.fileKey === key || r.dataset.rawKey === key,
        );
        if (row) {
          if (e && (e.ctrlKey || e.metaKey)) {
            post({ t: "open_file", path: row._item?.path || raw });
            return;
          }
          row.scrollIntoView({ behavior: "smooth", block: "nearest" });
          row.classList.remove("fc-flash");
          requestAnimationFrame(() => {
            row.classList.add("fc-flash");
            setTimeout(() => row.classList.remove("fc-flash"), 900);
          });
          if (row._openPreview) row._openPreview();
          return;
        }
      }
    }
    if (raw) post({ t: "open_file", path: raw });
  };

  // Hook into studio.js / app.js lifecycle cleanly.
  const prevEnhance = window.enhanceElement;
  window.enhanceElement = function (root) {
    if (prevEnhance) prevEnhance(root);
    enhanceMediaInNode(root);
  };

  const prevAfterLoad = window.afterLoad;
  window.afterLoad = function () {
    if (prevAfterLoad) prevAfterLoad();
    if ($("feed")) enhanceMediaInNode($("feed"));
  };

  const prevOnStudioMsg = window.onStudioMsg;
  window.onStudioMsg = function (m) {
    if (m && m.t === "file_stats") {
      const entry = pendingStats.get(m.seq);
      if (entry) {
        pendingStats.delete(m.seq);
        if (entry.batch && Array.isArray(m.items)) {
          const byRaw = new Map(m.items.filter(Boolean).map((it) => [it.raw, it]));
          for (const sub of entry.batch) {
            const subItems = sub.cands.map((c) => byRaw.get(c.raw)).filter(Boolean);
            renderStatsForMessage(sub, subItems);
          }
        } else {
          renderStatsForMessage(entry, m.items);
        }
      }
      return;
    }
    if (m && m.t === "local_file_preview") {
      const cb = pendingPreviews.get(m.seq);
      if (cb) {
        pendingPreviews.delete(m.seq);
        cb(m.data);
      }
      return;
    }
    if (prevOnStudioMsg) prevOnStudioMsg(m);
  };

  // Expose testing/preview hook cleanly for automated verification.
  window.lsMedia = {
    enhance: enhanceMediaInNode,
    openLightbox,
    closeLightbox,
  };

  // Hydrate any messages already in DOM at script load time.
  if ($("feed")) enhanceMediaInNode($("feed"));
})();
