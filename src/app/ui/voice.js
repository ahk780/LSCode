// LS Code Desktop Voice & Jarvis ("Hey LS") Settings UI + Top-Bar Quick Call Control.
"use strict";

(function () {
  const V = {
    data: null,
    gender: "all",
    query: "",
    activeCall: false,
    previewAudio: null,
    previewingVoice: null,
    testNote: null,
    testOk: false,
    testing: false,
    savingKey: false,
  };

  function syncTopVoiceBtn() {
    const btn = $("ws-voice-btn");
    if (!btn) return;
    const cfg = V.data && V.data.config;
    const wakeOn = !!(cfg && cfg.wake_word_enabled);
    btn.classList.toggle("live", V.activeCall);
    btn.classList.toggle("wake-on", wakeOn);
    const phrase = (cfg && cfg.wake_phrase) || "Hey LS";
    const hk = (cfg && cfg.hotkey) || "Ctrl+Shift+Space";
    btn.title = V.activeCall
      ? "Voice active — click to end & hide 3D LS robot · right-click for Voice Settings"
      : `${phrase} Voice Assistant (${hk})${wakeOn ? " · Offline wake word ON" : ""} · right-click for Voice Settings`;
    const lbl = btn.querySelector(".v-lbl");
    if (lbl) lbl.textContent = V.activeCall ? "Live" : "Voice";
  }

  function wireTopBtn() {
    const btn = $("ws-voice-btn");
    if (!btn || btn.dataset.wired) return;
    btn.dataset.wired = "1";
    btn.addEventListener("click", () => {
      if (V.activeCall) {
        post({ t: "voice_stop" });
      } else {
        post({ t: "voice_start", reason: "button" });
      }
    });
    btn.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      if ($("open-settings")) $("open-settings").click();
      if (typeof showSettingsPage === "function") showSettingsPage("voice");
    });
  }

  function patchVoice(patch) {
    if (V.data && V.data.config) {
      V.data.config = { ...V.data.config, ...patch };
    }
    post({ t: "voice_set", patch });
    syncTopVoiceBtn();
  }

  function playBase64Audio(b64, mime) {
    try {
      if (V.previewAudio) {
        V.previewAudio.pause();
        V.previewAudio = null;
      }
      const bin = atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      const blob = new Blob([bytes], { type: mime || "audio/wav" });
      const url = URL.createObjectURL(blob);
      const a = new Audio(url);
      V.previewAudio = a;
      a.onended = () => {
        URL.revokeObjectURL(url);
        V.previewingVoice = null;
        rerenderVoiceIfOpen();
      };
      a.onerror = () => {
        URL.revokeObjectURL(url);
        V.previewingVoice = null;
        rerenderVoiceIfOpen();
      };
      a.play().catch(() => {});
    } catch {}
  }

  function rerenderVoiceIfOpen() {
    const box = document.querySelector('#settings-body details.part[data-part="voice"] .part-body');
    if (box && V.data) window.drawVoiceSection(box, V.data);
  }

  window.onVoiceData = function (data) {
    V.data = data;
    syncTopVoiceBtn();
    rerenderVoiceIfOpen();
  };

  window.onVoiceState = function (msg) {
    V.activeCall = !!msg.active;
    syncTopVoiceBtn();
    rerenderVoiceIfOpen();
  };

  window.onVoiceTestResult = function (msg) {
    V.testing = false;
    V.testOk = !!msg.ok;
    V.testNote = msg.message || (msg.ok ? "Voice connection verified." : "Voice test failed.");
    rerenderVoiceIfOpen();
  };

  window.onVoicePreviewAudio = function (msg) {
    if (msg.ok && msg.audio_base64) {
      playBase64Audio(msg.audio_base64, msg.mime_type);
    } else {
      V.previewingVoice = null;
      if (typeof toast === "function") toast(msg.error || "Could not preview voice.", 4500);
      rerenderVoiceIfOpen();
    }
  };

  window.drawVoiceSection = function (box, data) {
    V.data = data;
    syncTopVoiceBtn();
    box.textContent = "";
    const cfg = (data && data.config) || {};
    const voices = Array.isArray(data && data.voices) ? data.voices : [];
    const liveModels = Array.isArray(data && data.live_models) ? data.live_models : [];
    const ttsModels = Array.isArray(data && data.tts_models) ? data.tts_models : [];
    const ls = data && data.lessstrict;

    const wrap = el("div", "vc-wrap");

    // 1. Hero Action Card
    const hero = el("div", "vc-hero");
    const copy = el("div", "vc-hero-copy");
    const readyText = data && data.ready
      ? `Ready · Voice: ${cfg.voice_name || "Aoede"} · Model: ${cfg.model || "gemini-4-live"}`
      : "Connect your LessStrict account (with Voice enabled) or add a personal Gemini API key below.";
    copy.append(
      el("h4", "", `"${cfg.wake_phrase || "Hey LS"}" Voice Assistant & 3D Hologram Robot`),
      el("p", "", readyText)
    );
    const acts = el("div", "vc-hero-acts");
    const callBtn = el("button", "btn primary small", V.activeCall ? "End Voice Call" : "Call Hey LS Now");
    callBtn.type = "button";
    callBtn.addEventListener("click", () => post({ t: V.activeCall ? "voice_stop" : "voice_start", reason: "settings" }));
    const demoBtn = el("button", "btn small", "Preview 3D Robot");
    demoBtn.type = "button";
    demoBtn.title = "Summons the transparent 3D LS-line robot in preview mode ($0 credits) — drag it anywhere!";
    demoBtn.addEventListener("click", () => post({ t: "voice_demo", voice: cfg.voice_name || "Aoede" }));
    const resetPosBtn = el("button", "btn small", "Reset position");
    resetPosBtn.type = "button";
    resetPosBtn.title = "Moves the floating 3D robot back to top-center";
    resetPosBtn.addEventListener("click", () => post({ t: "voice_reset_pos" }));
    acts.append(callBtn, demoBtn, resetPosBtn);
    hero.append(copy, acts);
    wrap.appendChild(hero);

    // 2. Voice Picker Card (All 30 Male & Female Gemini HD Voices)
    const vCard = el("div", "vc-card");
    const femaleCount = voices.filter((v) => v.gender === "female").length;
    const maleCount = voices.filter((v) => v.gender === "male").length;
    const vHead = el("div", "vc-card-head");
    vHead.append(
      el("h4", "", "Voice (Male & Female HD Voices)"),
      el("span", "vc-sub", `Active: ${cfg.voice_name || "Aoede"}`)
    );
    vCard.appendChild(vHead);

    const fbar = el("div", "vc-filter-bar");
    for (const [id, label] of [
      ["all", `All (${voices.length})`],
      ["female", `Female (${femaleCount})`],
      ["male", `Male (${maleCount})`],
    ]) {
      const p = el("button", "vc-pill" + (V.gender === id ? " on" : ""), label);
      p.type = "button";
      p.addEventListener("click", () => { V.gender = id; drawVoiceSection(box, V.data); });
      fbar.appendChild(p);
    }
    const srch = el("input", "vc-search");
    srch.type = "search";
    srch.placeholder = "Filter voices…";
    srch.value = V.query;
    srch.addEventListener("input", () => { V.query = srch.value; drawVoiceSection(box, V.data); });
    fbar.appendChild(srch);
    vCard.appendChild(fbar);

    const vList = el("div", "vc-voices");
    const q = V.query.trim().toLowerCase();
    const filtered = voices.filter((v) => {
      if (V.gender !== "all" && v.gender !== V.gender) return false;
      if (!q) return true;
      return `${v.name} ${v.gender} ${v.style} ${v.description}`.toLowerCase().includes(q);
    });
    for (const v of filtered) {
      const selected = String(cfg.voice_name || "Aoede").toLowerCase() === String(v.id).toLowerCase();
      const item = el("div", "vc-voice-item" + (selected ? " selected" : ""));
      item.addEventListener("click", () => {
        patchVoice({ voice_name: v.id });
        drawVoiceSection(box, V.data);
      });
      const top = el("div", "vc-voice-top");
      top.appendChild(el("span", "vc-voice-name", v.name + (v.recommended ? " ★" : "")));
      const tags = el("div", "vc-voice-tags");
      tags.append(
        el("span", "vc-tag " + v.gender, v.gender),
        el("span", "vc-tag", v.style)
      );
      top.appendChild(tags);
      item.append(top, el("div", "vc-voice-desc", v.description));
      const foot = el("div", "vc-voice-foot");
      foot.appendChild(el("span", "vc-hint", selected ? "Selected" : v.pitch));
      const prev = el("button", "vc-preview-btn", V.previewingVoice === v.id ? "Playing…" : "▶ Preview");
      prev.type = "button";
      prev.addEventListener("click", (e) => {
        e.stopPropagation();
        V.previewingVoice = v.id;
        drawVoiceSection(box, V.data);
        post({ t: "voice_preview_tts", voice: v.id });
      });
      foot.appendChild(prev);
      item.appendChild(foot);
      vList.appendChild(item);
    }
    vCard.appendChild(vList);
    wrap.appendChild(vCard);

    // 3. Wake Word ("Hey LS"), Auto-Hide, Drag & Captions
    const wCard = el("div", "vc-card");
    const wHead = el("div", "vc-card-head");
    const ws = (data && data.wake_status) || {};
    let wakeStatusText = "Zero cloud credits burned while idle";
    if (cfg.wake_word_enabled && data && data.wake_supported) {
      if (ws.last_error) {
        wakeStatusText = `Wake error: ${ws.last_error}`;
      } else if (ws.paused) {
        wakeStatusText = "Paused during live call";
      } else if (ws.ready) {
        wakeStatusText = `Listening for "${ws.phrase || cfg.wake_phrase || "Hey LS"}" · Offline mic active`;
      } else {
        wakeStatusText = "Starting offline mic listener…";
      }
    }
    wHead.append(
      el("h4", "", "Wake Word, 3D Robot & Auto-Hide"),
      el("span", "vc-sub", wakeStatusText)
    );
    wCard.appendChild(wHead);

    const addToggle = (title, desc, checked, onChange) => {
      const row = el("div", "vc-toggle-row");
      const left = el("div");
      left.append(el("strong", "", title), el("span", "", desc));
      const inp = document.createElement("input");
      inp.type = "checkbox";
      inp.checked = !!checked;
      inp.addEventListener("change", () => onChange(inp.checked));
      row.append(left, inp);
      wCard.appendChild(row);
    };

    addToggle(
      `Offline "${cfg.wake_phrase || "Hey LS"}" wake word`,
      data && data.wake_supported
        ? "Uses Windows built-in offline speech recognition ($0 API cost). Works hands-free even mid-sentence (e.g. \"Hey LS, check Opus\")."
        : "Offline wake word is supported on Windows; use the global hotkey or Voice button.",
      cfg.wake_word_enabled,
      (v) => patchVoice({ wake_word_enabled: v })
    );
    addToggle(
      "Auto-show floating 3D LS-Line Robot",
      "Pure floating 3D icon with zero box around it. Drag it anywhere on screen and LS remembers the spot; hover reveals quick mic mute.",
      cfg.overlay_enabled !== false,
      (v) => patchVoice({ overlay_enabled: v })
    );
    addToggle(
      "Show live captions text below robot",
      "Off by default so only the pure animated 3D robot floats on screen. Enable to see live spoken transcripts and tool status.",
      !!cfg.show_captions,
      (v) => patchVoice({ show_captions: v })
    );
    addToggle(
      "Proactive session alerts",
      "When you ask LS to watch a running task (like Opus 5.5), the 3D robot appears and tells you aloud when it finishes or needs approval.",
      cfg.proactive_alerts !== false,
      (v) => patchVoice({ proactive_alerts: v })
    );

    const g1 = el("div", "vc-grid2");
    const fPhrase = el("div", "vc-field");
    const iPhrase = document.createElement("input");
    iPhrase.type = "text";
    iPhrase.value = cfg.wake_phrase || "Hey LS";
    iPhrase.addEventListener("change", () => patchVoice({ wake_phrase: iPhrase.value }));
    fPhrase.append(el("label", "", "Wake phrase"), iPhrase, el("span", "vc-hint", 'Default: "Hey LS" (also understands "Hey L S", "Okay LS")'));

    const fSens = el("div", "vc-field");
    const sSens = document.createElement("select");
    const curSens = Number(cfg.wake_sensitivity || 0.46);
    const presets = [
      ["0.40", "Responsive — soft mics & international accents"],
      ["0.46", "Balanced (Recommended) — crisp wake, zero false triggers"],
      ["0.58", "Strict — loud speakers & noisy rooms"],
    ];
    let bestIdx = 1;
    let bestDiff = 99;
    presets.forEach(([val], idx) => {
      const d = Math.abs(curSens - Number(val));
      if (d < bestDiff) { bestDiff = d; bestIdx = idx; }
    });
    presets.forEach(([val, txt], idx) => {
      const o = document.createElement("option");
      o.value = val;
      o.textContent = txt;
      if (idx === bestIdx) o.selected = true;
      sSens.appendChild(o);
    });
    sSens.addEventListener("change", () => patchVoice({ wake_sensitivity: parseFloat(sSens.value) }));
    const sensHint = ws.last_trigger
      ? `Last trigger: ${ws.last_trigger}${ws.last_heard ? ` · Heard: ${ws.last_heard}` : ""}`
      : ws.last_heard
        ? `Last heard: ${ws.last_heard}`
        : "Competes against dictation & everyday speech to block false wakes";
    fSens.append(el("label", "", "Wake word sensitivity"), sSens, el("span", "vc-hint", sensHint));

    const fHotkey = el("div", "vc-field");
    const iHotkey = document.createElement("input");
    iHotkey.type = "text";
    iHotkey.placeholder = "Leave blank to disable";
    iHotkey.value = cfg.hotkey || "";
    iHotkey.addEventListener("change", () => patchVoice({ hotkey: iHotkey.value }));
    fHotkey.append(el("label", "", "Global summon / hide shortcut"), iHotkey, el("span", "vc-hint", "Works from any app (e.g. Ctrl+Shift+Space) · Clear to disable"));

    const fIdle = el("div", "vc-field");
    const iIdle = document.createElement("input");
    iIdle.type = "number";
    iIdle.min = "5";
    iIdle.max = "180";
    iIdle.value = String(cfg.idle_hide_secs || 15);
    iIdle.addEventListener("change", () => patchVoice({ idle_hide_secs: parseInt(iIdle.value, 10) || 15 }));
    fIdle.append(el("label", "", "Auto-hide after silence (seconds)"), iIdle, el("span", "vc-hint", "Closes Live socket & stops billing automatically"));

    const fLang = el("div", "vc-field");
    const sLang = document.createElement("select");
    for (const [val, txt] of [
      ["auto", "Auto (Urdu, English, Hinglish & All)"],
      ["Urdu", "Urdu (اردو + Tech English)"],
      ["English", "English"],
      ["Arabic", "Arabic"],
      ["Hindi", "Hindi"],
      ["Spanish", "Spanish"],
      ["French", "French"],
    ]) {
      const o = document.createElement("option");
      o.value = val;
      o.textContent = txt;
      if ((cfg.language || "auto") === val) o.selected = true;
      sLang.appendChild(o);
    }
    sLang.addEventListener("change", () => patchVoice({ language: sLang.value }));
    fLang.append(el("label", "", "Spoken language"), sLang, el("span", "vc-hint", "Gemini Live naturally mirrors your language"));

    const fAckMode = el("div", "vc-field");
    const sAckMode = document.createElement("select");
    for (const [val, txt] of [
      ["natural", 'Natural heads-up ("One sec, checking…" / "Ek second…")'],
      ["custom", "Custom checking phrase (set below)"],
      ["off", "Silent while checking tools"],
    ]) {
      const o = document.createElement("option");
      o.value = val;
      o.textContent = txt;
      if ((cfg.tool_ack_mode || "natural") === val) o.selected = true;
      sAckMode.appendChild(o);
    }
    sAckMode.addEventListener("change", () => {
      patchVoice({ tool_ack_mode: sAckMode.value });
      drawVoiceSection(box, V.data);
    });
    fAckMode.append(el("label", "", "While checking LS Code"), sAckMode, el("span", "vc-hint", "Prevents awkward silent pauses while running tools"));

    g1.append(fPhrase, fSens, fHotkey, fIdle, fLang, fAckMode);
    wCard.appendChild(g1);

    if ((cfg.tool_ack_mode || "natural") === "custom") {
      const fAckPhrase = el("div", "vc-field");
      const iAckPhrase = document.createElement("input");
      iAckPhrase.type = "text";
      iAckPhrase.placeholder = 'e.g. "Ek second, main check karta hoon…" or "Hold on, checking that…"';
      iAckPhrase.value = cfg.tool_ack_phrase || "";
      iAckPhrase.addEventListener("change", () => patchVoice({ tool_ack_phrase: iAckPhrase.value }));
      fAckPhrase.append(el("label", "", "Custom checking phrase"), iAckPhrase, el("span", "vc-hint", "LS naturally adapts this phrase to the language you are speaking"));
      wCard.appendChild(fAckPhrase);
    }

    wrap.appendChild(wCard);

    // 4. Models & WhatsApp / Telegram Voice Notes
    const mCard = el("div", "vc-card");
    const mHead = el("div", "vc-card-head");
    mHead.append(el("h4", "", "Voice Models & WhatsApp / Telegram Voice Notes"));
    mCard.appendChild(mHead);

    const g2 = el("div", "vc-grid2");
    const fLive = el("div", "vc-field");
    const sLive = document.createElement("select");
    for (const m of liveModels) {
      const o = document.createElement("option");
      o.value = m.id;
      o.textContent = `${m.label} (${m.id})`;
      if (cfg.model === m.id) o.selected = true;
      sLive.appendChild(o);
    }
    sLive.addEventListener("change", () => patchVoice({ model: sLive.value }));
    fLive.append(el("label", "", "Live Voice Call model"), sLive);

    const fTts = el("div", "vc-field");
    const sTts = document.createElement("select");
    for (const m of ttsModels) {
      const o = document.createElement("option");
      o.value = m.id;
      o.textContent = `${m.label} (${m.id})`;
      if (cfg.tts_model === m.id) o.selected = true;
      sTts.appendChild(o);
    }
    sTts.addEventListener("change", () => patchVoice({ tts_model: sTts.value }));
    fTts.append(el("label", "", "Voice Note / TTS model"), sTts);

    const fChan = el("div", "vc-field");
    const sChan = document.createElement("select");
    for (const [val, txt] of [
      ["match_voice", "Reply with voice note when user sends a voice note"],
      ["always", "Always send spoken voice notes on WhatsApp & Telegram"],
      ["off", "Text replies only (still transcribes inbound voice notes)"],
    ]) {
      const o = document.createElement("option");
      o.value = val;
      o.textContent = txt;
      if ((cfg.channel_voice_replies || "match_voice") === val) o.selected = true;
      sChan.appendChild(o);
    }
    sChan.addEventListener("change", () => patchVoice({ channel_voice_replies: sChan.value }));
    fChan.append(el("label", "", "WhatsApp & Telegram voice replies"), sChan);

    const fPers = el("div", "vc-field");
    const iPers = document.createElement("input");
    iPers.type = "text";
    iPers.placeholder = "e.g. Always keep Urdu replies super crisp & friendly";
    iPers.value = cfg.persona_note || "";
    iPers.addEventListener("change", () => patchVoice({ persona_note: iPers.value }));
    fPers.append(el("label", "", "Custom style / persona note"), iPers);

    g2.append(fLive, fTts, fChan, fPers);
    mCard.appendChild(g2);
    wrap.appendChild(mCard);

    // 5. Auth Source, LessStrict Quota & Personal Gemini API Key (BYOK)
    const aCard = el("div", "vc-card");
    const aHead = el("div", "vc-card-head");
    aHead.append(el("h4", "", "Voice Billing & API Key"));
    aCard.appendChild(aHead);

    if (ls) {
      const inc = ls.includedMinutes || 0;
      const used = ls.usedMinutes || 0;
      const pct = inc > 0 ? Math.min(100, Math.round((used / inc) * 100)) : 0;
      const qBox = el("div", "vc-field");
      qBox.append(
        el("label", "", `LessStrict Plan Voice Quota (${ls.planName || "Plan"}): ${used.toFixed(1)} / ${inc} min this month`),
      );
      if (inc > 0) {
        const bar = el("div", "vc-quota-bar");
        const fill = el("div", "vc-quota-fill");
        fill.style.width = `${pct}%`;
        bar.appendChild(fill);
        qBox.appendChild(bar);
      }
      qBox.appendChild(
        el("span", "vc-hint", ls.available
          ? `Overage rate: $${Number(ls.overageRateUsdPerMin || 0.08).toFixed(2)}/min from wallet credits (Balance: $${Number(ls.walletBalanceUsd || 0).toFixed(2)}).`
          : (ls.reason || "Not enabled on current plan."))
      );
      aCard.appendChild(qBox);
    }

    const fAuth = el("div", "vc-field");
    const sAuth = document.createElement("select");
    for (const [val, txt] of [
      ["auto", "Auto — use Personal Gemini key if saved, else LessStrict Voice"],
      ["lessstrict", "LessStrict Managed Voice (uses plan minutes & credits)"],
      ["byok", "Personal Gemini API Key only (your Google AI Studio / GDP credits)"],
    ]) {
      const o = document.createElement("option");
      o.value = val;
      o.textContent = txt;
      if ((cfg.auth_mode || "auto") === val) o.selected = true;
      sAuth.appendChild(o);
    }
    sAuth.addEventListener("change", () => patchVoice({ auth_mode: sAuth.value }));
    fAuth.append(el("label", "", "Voice provider source"), sAuth);
    aCard.appendChild(fAuth);

    const keyringName = window.__LS_PLATFORM === "macos"
      ? "macOS Keychain"
      : window.__LS_PLATFORM === "linux"
        ? "system keyring"
        : "Windows Credential Manager";
    const kField = el("div", "vc-field");
    kField.appendChild(
      el("label", "", data && data.has_byok_key
        ? `Personal Gemini API Key (saved: ${data.byok_key_preview} in ${keyringName})`
        : `Personal Gemini API Key (optional — stored in ${keyringName})`)
    );
    const kRow = el("div", "vc-key-row");
    const kInp = document.createElement("input");
    kInp.type = "password";
    kInp.placeholder = data && data.has_byok_key ? "Paste a new key to replace…" : "AIzaSy...";
    const kSave = el("button", "btn small primary", "Save key");
    kSave.type = "button";
    kSave.addEventListener("click", () => {
      if (!kInp.value.trim()) return;
      post({ t: "voice_save_key", key: kInp.value.trim() });
      kInp.value = "";
    });
    const kTest = el("button", "btn small", V.testing ? "Testing…" : "Test connection");
    kTest.type = "button";
    kTest.disabled = V.testing;
    kTest.addEventListener("click", () => {
      V.testing = true;
      V.testNote = null;
      drawVoiceSection(box, V.data);
      post({ t: "voice_test", key: kInp.value.trim() || undefined });
    });
    kRow.append(kInp, kSave, kTest);
    if (data && data.has_byok_key) {
      const kDel = el("button", "btn small", "Remove");
      kDel.type = "button";
      kDel.addEventListener("click", () => post({ t: "voice_delete_key" }));
      kRow.appendChild(kDel);
    }
    kField.appendChild(kRow);
    aCard.appendChild(kField);

    if (V.testNote) {
      aCard.appendChild(el("div", "vc-note " + (V.testOk ? "ok" : "err"), V.testNote));
    }

    wrap.appendChild(aCard);
    box.appendChild(wrap);
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", wireTopBtn);
  } else {
    wireTopBtn();
  }
})();
