// Light or dark. Loaded last.
// The choice is this computer's: light, dark, or whatever Windows is set to, following it when it
// changes. Until one is made, LS Code is light. The choice is remembered. The window's own title
// bar is told too, so it matches. (first.js, in the head, puts the look on before anything is drawn.)
const savedTheme = stored("theme", null);
S.theme = savedTheme === "dark" || savedTheme === "light" || savedTheme === "system" ? savedTheme : "light";
const systemDark = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const themeNow = () => (S.theme === "system" ? (systemDark && systemDark.matches ? "dark" : "light") : S.theme === "dark" ? "dark" : "light");
function applyTheme() {
  const look = themeNow();
  document.documentElement.dataset.theme = look;
  post({ t: "theme", dark: look === "dark", system: S.theme === "system" });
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
  d.append(el("div", "n", "Appearance"), el("div", "d", "Light, dark, or the same as Windows."));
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
  for (const [value, label] of [["light", "Light"], ["dark", "Dark"], ["system", "Match Windows"]]) {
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
// Placed inside the unified "+" tools menu beside Attach files. It starts Windows' own voice
// typing in the message box: what is said appears there as text, to read over and send like anything typed.
(() => {
  const start = () => {
    // Never behind Settings, a dialog or the command list: the words would go where nobody is looking.
    if (!$("modal").hidden || !$("settings").hidden || !palette.hidden) return;
    closeMenus();
    $("input").focus();
    post({ t: "dictate" });
    // Said once: where to look, and what to do when Windows shows nothing.
    if (!stored("dictateTold", false)) {
      store("dictateTold", true);
      toast("Windows voice typing opens near the top of the screen: speak, and your words appear in the message box. If nothing opens, switch it on in Windows Settings > Time & language > Speech, or press the Windows key and H yourself.", 14000);
    }
  };
  let mic;
  if (typeof window.registerComposerTool === "function") {
    mic = window.registerComposerTool("input", {
      id: "dictate",
      label: "Voice typing",
      desc: "Dictate · Win+H",
      tag: "Win+H",
      title: "Dictate: speak instead of typing (Windows voice typing, also Windows key + H)",
      iconSvg: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="5.8" y="1.8" width="4.4" height="7.4" rx="2.2"/><path d="M3.4 7.6a4.6 4.6 0 0 0 9.2 0M8 12.2v2"/></svg>',
    });
  }
  if (!mic) {
    mic = el("button", "icon-btn clip");
    mic.id = "dictate";
    mic.type = "button";
    mic.setAttribute("aria-label", "Dictate");
    mic.title = "Dictate: speak instead of typing (Windows voice typing, also Windows key + H)";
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

// ---------- Settings, a dialog and the command list hold the keyboard while they are open ----------
// What is behind them cannot be reached with Tab or clicked; the keyboard goes into the one that
// opened, and back to where it was when the last one closes.
(() => {
  const layers = [$("settings"), $("modal"), palette];
  let outside = null, back = null, was = [false, false, false];
  document.addEventListener("focusin", (e) => { if (!layers.some((l) => l.contains(e.target))) outside = e.target; });
  const sync = () => {
    const open = layers.map((l) => !l.hidden);
    const [settings, modal, list] = open;
    const any = settings || modal || list, had = was.some(Boolean);
    if (any && !had) back = outside;
    $("side").inert = any;
    $("main").inert = any;
    $("settings").inert = modal || list;
    $("modal").inert = list;
    if (any) {
      const top = list ? layers[2] : modal ? layers[1] : layers[0];
      if (!top.contains(document.activeElement)) {
        // Settings keeps most of its sections out of sight, so its list of sections is where the keyboard starts.
        const to = top === layers[0] ? top.querySelector("#settings-nav button.on") || $("close-settings") : top.querySelector("input:not([type=checkbox]), textarea, select") || top.querySelector("button");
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
  for (const l of layers) watch.observe(l, { attributes: true, attributeFilter: ["hidden"] });
  sync();
})();
