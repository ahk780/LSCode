// Light or dark. Loaded last.
// The choice is this computer's: light, dark, or whatever Windows is set to, following it when it
// changes. Until one is made, LS Code is light. The choice is remembered. The window's own title
// bar is told too, so it matches. (first.js, in the head, puts the look on before anything is drawn.)
const savedTheme = stored("theme", null);
const initTheme = typeof window.__LS_INITIAL_THEME === "string" ? window.__LS_INITIAL_THEME : null;
S.theme = savedTheme === "dark" || savedTheme === "light" || savedTheme === "system"
  ? savedTheme
  : (initTheme === "dark" || initTheme === "light" || initTheme === "system" ? initTheme : "light");
const systemDark = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const themeNow = () => (S.theme === "system" ? (systemDark && systemDark.matches ? "dark" : "light") : S.theme === "dark" ? "dark" : "light");
let lastPostedTheme = typeof window.__LS_INITIAL_DARK === "boolean" && initTheme
  ? `${window.__LS_INITIAL_DARK}:${initTheme === "system"}`
  : null;
function applyTheme() {
  const look = themeNow();
  document.documentElement.dataset.theme = look;
  const sig = `${look === "dark"}:${S.theme === "system"}`;
  if (sig !== lastPostedTheme) {
    lastPostedTheme = sig;
    post({ t: "theme", dark: look === "dark", system: S.theme === "system" });
  }
  // The switch in the sidebar and the choice in Settings show the same thing.
  const sw = document.getElementById("theme-switch");
  if (sw) { sw.dataset.on = look; for (const b of sw.children) b.setAttribute("aria-pressed", String(b.dataset.theme === look)); }
  const pick = document.getElementById("theme-pick");
  if (pick) for (const o of pick.children) { const on = o.dataset.theme === S.theme; o.setAttribute("aria-checked", String(on)); o.tabIndex = on ? 0 : -1; }
}
// Light or dark, one click away at the foot of the sidebar. ("Match Windows" stays in Settings.)
(function () {
  const row = document.getElementById("foot-row");
  if (!row) return;
  const sw = el("div", "theme-switch");
  sw.id = "theme-switch";
  sw.setAttribute("role", "group");
  sw.setAttribute("aria-label", "Appearance");
  const icons = {
    light: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="2.800"/><path d="M8 1.600v1.600M8 12.800v1.600M1.600 8h1.600M12.800 8h1.600M3.500 3.500l1.100 1.100M11.400 11.400l1.100 1.100M3.500 12.500l1.100-1.100M11.400 4.600l1.100-1.100"/></svg>',
    dark: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13.200 9.800A5.600 5.600 0 0 1 6.200 2.800a5.600 5.600 0 1 0 7 7z"/></svg>',
  };
  for (const [value, label] of [["light", "Light"], ["dark", "Dark"]]) {
    const b = el("button");
    b.type = "button";
    b.dataset.theme = value;
    b.title = label;
    b.setAttribute("aria-label", label);
    b.innerHTML = icons[value];
    b.addEventListener("click", () => { S.theme = value; store("theme", value); applyTheme(); });
    sw.appendChild(b);
  }
  row.appendChild(sw);
})();
applyTheme();
if (systemDark && systemDark.addEventListener) systemDark.addEventListener("change", () => { if (S.theme === "system") applyTheme(); });

const moreSettingsTheme = window.moreSettings;
window.moreSettings = function (body) {
  if (moreSettingsTheme) moreSettingsTheme(body);
  const r = el("div", "row");
  const d = el("div");
  const plat = window.__LS_PLATFORM || "windows";
  const osName = plat === "macos" ? "macOS" : plat === "linux" ? "system" : "Windows";
  const matchLabel = plat === "macos" ? "Match macOS" : plat === "linux" ? "Match System" : "Match Windows";
  d.append(el("div", "n", "Appearance"), el("div", "d", `Light, dark, or the same as ${osName}.`));
  const pick = el("div", "theme-pick");
  pick.setAttribute("role", "radiogroup");
  pick.setAttribute("aria-label", "Appearance");
  pick.id = "theme-pick";
  // One of the three is on; Tab reaches that one, and the arrow keys move the choice, as in any group of this kind.
  const choose = (value, focus) => {
    S.theme = value;
    store("theme", value);
    applyTheme();
    for (const other of pick.children) {
      const on = other.dataset.theme === value;
      other.setAttribute("aria-checked", String(on));
      other.tabIndex = on ? 0 : -1;
      if (on && focus) other.focus();
    }
  };
  for (const [value, label] of [["light", "Light"], ["dark", "Dark"], ["system", matchLabel]]) {
    const b = el("button", "", label);
    b.type = "button";
    b.setAttribute("role", "radio");
    b.dataset.theme = value;
    b.setAttribute("aria-checked", String(S.theme === value));
    b.tabIndex = S.theme === value ? 0 : -1;
    b.addEventListener("click", () => choose(value, false));
    pick.appendChild(b);
  }
  pick.addEventListener("keydown", (e) => {
    const step = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const all = [...pick.children];
    const at = Math.max(0, all.findIndex((o) => o.dataset.theme === S.theme));
    choose(all[(at + step + all.length) % all.length].dataset.theme, true);
  });
  r.append(d, pick);
  const first = [...body.querySelectorAll("section.group")].find((s) => (s.querySelector("h3") || {}).textContent === "Work");
  if (first) first.appendChild(r);
  else { const g = el("section", "group"); g.append(el("h3", "", "Work"), r); body.prepend(g); }
};

// ---------- Voice typing ----------
// Placed inside the unified "+" tools menu beside Attach files. On Windows it starts Windows'
// built-in voice typing (Win+H); on macOS it guides users to macOS Dictation (Fn×2); on Linux
// users use LS Voice in the top bar directly.
(() => {
  const plat = window.__LS_PLATFORM || "windows";
  if (plat === "linux") return;
  const isMac = plat === "macos";
  const start = () => {
    // Never behind Settings, a dialog, the command list, the sign-in card or the file viewer: the words would go where nobody is looking.
    if (!$("modal").hidden || !$("settings").hidden || !palette.hidden || !$("signin").hidden || ($("media-lightbox") && !$("media-lightbox").hidden)) return;
    closeMenus();
    $("input").focus();
    post({ t: "dictate" });
    // Said once: where to look, and what to do when the OS shows nothing.
    if (!stored("dictateTold", false)) {
      store("dictateTold", true);
      if (isMac) {
        toast("macOS Dictation: choose Edit → Start Dictation in the menu bar or press the Dictation (Fn) key twice — or click Voice in the top bar.", 12000);
      } else {
        toast("Windows voice typing opens near the top of the screen: speak, and your words appear in the message box. If nothing opens, switch it on in Windows Settings > Time & language > Speech, or press the Windows key and H yourself.", 14000);
      }
    }
  };
  let mic;
  const tag = isMac ? "Fn×2" : "Win+H";
  const title = isMac
    ? "Dictate: speak instead of typing (macOS Dictation via Edit → Start Dictation or Fn twice)"
    : "Dictate: speak instead of typing (Windows voice typing, also Windows key + H)";
  if (typeof window.registerComposerTool === "function") {
    mic = window.registerComposerTool("input", {
      id: "dictate",
      label: "Voice typing",
      desc: `Dictate · ${tag}`,
      tag,
      title,
      iconSvg: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5.8" y="1.8" width="4.4" height="7.4" rx="2.2"/><path d="M3.4 7.6a4.6 4.6 0 0 0 9.2 0M8 12.2v2"/></svg>',
    });
  }
  if (!mic) {
    mic = el("button", "icon-btn clip");
    mic.id = "dictate";
    mic.type = "button";
    mic.setAttribute("aria-label", "Dictate");
    mic.title = title;
    mic.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5.8" y="1.8" width="4.4" height="7.4" rx="2.2"/><path d="M3.4 7.6a4.6 4.6 0 0 0 9.2 0M8 12.2v2"/></svg>';
    const clip = $("attach");
    if (clip && clip.parentNode) clip.parentNode.insertBefore(mic, clip.nextSibling);
  }
  // With the keyboard it starts when Enter is let go, not while it is held: a held Enter would land
  // in the message box and send what is written there.
  let held = false;
  mic.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); held = true; } });
  mic.addEventListener("keyup", (e) => { if (e.key === "Enter" && held) { held = false; start(); } });
  mic.addEventListener("blur", () => { held = false; });
  mic.addEventListener("click", start);
})();

// ---------- Settings, a dialog, the command list and the file viewer hold the keyboard while they are open ----------
// What is behind them cannot be reached with Tab or clicked; the keyboard goes into the one on top, and
// back to where it was when the last one closes. They are listed as they are drawn, lowest first, so the
// one on top is the last open one. A layer made later (the file viewer, media.js) joins with registerFocusLayer.
// The sign-in card (z-index 90, over the command list) is one of them wherever it is opened from; app.js gives it
// the keys first and keeps the keyboard on one of its buttons as they come and go.
(() => {
  // The keyboard starts on the first field that is there to be seen, or else the first such button: a hidden one
  // (the sign-in card hides "Sign in with browser" while it waits for the code) cannot take focus.
  const shown = (n) => !n.disabled && n.getClientRects().length > 0;
  const field = (t) => [...t.querySelectorAll("input:not([type=checkbox]), textarea, select")].find(shown) || [...t.querySelectorAll("button")].find(shown);
  const layers = [
    // Settings keeps most of its sections out of sight, so its list of sections is where the keyboard starts.
    { el: $("settings"), pick: (t) => t.querySelector("#settings-nav button.on") || $("close-settings") },
    { el: $("modal"), pick: field },
    { el: palette, pick: field },
    { el: $("signin"), pick: field },
  ];
  const inLayer = (n) => layers.some((l) => l.el.contains(n));
  let outside = null, back = null, was = [];
  document.addEventListener("focusin", (e) => { if (!inLayer(e.target)) outside = e.target; });
  const sync = () => {
    const open = layers.map((l) => !l.el.hidden);
    const any = open.includes(true), had = was.includes(true);
    if (any && !had) {
      // What opened it: the control that has the keyboard now, or else the last one outside them that had it.
      const now = document.activeElement;
      back = now && now !== document.body && !inLayer(now) ? now : outside;
    }
    // Inert goes on (and comes off) before focus moves: nothing inside an inert part can take focus.
    // The inspector sits beside the conversation, so it is shut out as well; so is every layer under the top one.
    for (const id of ["side", "main", "inspector"]) if ($(id)) $(id).inert = any;
    layers.forEach((l, i) => { l.el.inert = open.indexOf(true, i + 1) > -1; });
    if (any) {
      const top = layers[open.lastIndexOf(true)];
      // Focus on a control the top layer has just hidden is focus lost: it moves on as well.
      const at = document.activeElement;
      if (!at || !top.el.contains(at) || at.getClientRects().length === 0) {
        const to = top.pick(top.el);
        if (to) to.focus({ preventScroll: true });
      }
    } else if (had) {
      const lost = !document.activeElement || document.activeElement === document.body || document.activeElement.offsetParent === null;
      const to = back && back.isConnected && back.offsetParent !== null ? back : $("input");
      if (lost && to.offsetParent !== null) to.focus({ preventScroll: true });
      back = null;
    }
    was = open;
  };
  const watch = new MutationObserver(sync);
  const follow = (l) => watch.observe(l.el, { attributes: true, attributeFilter: ["hidden"] });
  layers.forEach(follow);
  // A layer made later is drawn above these, so it goes on top. Its script calls syncFocusLayers as it opens
  // and closes, so the keyboard moves at once rather than when the observer gets to it.
  window.registerFocusLayer = (node, pick) => {
    if (!node || layers.some((l) => l.el === node)) return;
    const l = { el: node, pick: pick || field };
    layers.push(l);
    follow(l);
    sync();
  };
  window.syncFocusLayers = sync;
  sync();
})();
