// The Crew page: futuristic autonomous AI robots that work by themselves and hand work across a live pipeline.
// Data arrives every two seconds while open and is patched in place (never rebuilding intact robot figures)
// so animations, scroll position, and typed inputs run smoothly without interruption.

const Crew = {
  open: false,
  crews: [],
  sel: null,
  stage: null,
  view: "list",
  openItem: null,
  editingItem: null,
  query: "",
  feedRobot: "",
  addingItem: false,
  editingBudget: false,
  sheetId: null,
  mode: "floor",
  form: null,
  timer: null,
  clock: null,
  feedTick: 0,
  lastItems: "",
  itemsLate: false,
  lastFeed: "",
  saving: false,
  counts: {},
  els: null,
  openPicker: null,
};

function pulseClass(node, cls) {
  if (!node) return;
  node.classList.remove(cls);
  requestAnimationFrame(() => node.classList.add(cls));
}

// ---- 10 Custom Futuristic AI Robot Characters & 8 Cyber Chassis Palettes ----
// Every figure shares a unified precision-hardware craft language: 3-stop metallic chassis gradient,
// obsidian OLED visor glass with glint & glowing cyan optics, animated state arms/thrusters/orbits,
// a holographic hover-emitter docking pad, and twin in-frame holographic work consoles while active.
const SHUT = (d) => `<path class="r-lids" d="${d}"/>`;

const PAD = (n) =>
  `<path class="r-beam" d="M26 119 44 26h32l18 93z" style="fill:url(#rb${n})"/>` +
  `<ellipse class="r-base" cx="60" cy="124.2" rx="42" ry="7.2"/>` +
  `<ellipse class="r-pad" cx="60" cy="121.2" rx="42" ry="7.2"/>` +
  `<ellipse class="r-ring" cx="60" cy="120.2" rx="35" ry="5.3"/>` +
  `<ellipse class="r-ring-in" cx="60" cy="120.2" rx="25" ry="3.7"/>` +
  `<ellipse class="r-shadow" cx="60" cy="119.8" rx="22" ry="3.1"/>`;

const DEFS = (n) =>
  `<defs>` +
  `<linearGradient id="rg${n}" x1="0" y1="0" x2="0.2" y2="1"><stop offset="0" class="g-a"/><stop offset="0.52" class="g-m"/><stop offset="1" class="g-b"/></linearGradient>` +
  `<linearGradient id="rf${n}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" class="f-a"/><stop offset="1" class="f-b"/></linearGradient>` +
  `<linearGradient id="rb${n}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" class="b-a"/><stop offset="1" class="b-b"/></linearGradient>` +
  `<radialGradient id="rc${n}" cx="50%" cy="50%" r="50%"><stop offset="0" class="c-a"/><stop offset="1" class="c-b"/></radialGradient>` +
  `</defs>`;

// Twin holographic HUD terminals kept cleanly inside viewBox 0..120 so they never clip at bay edges.
const HOLO =
  `<g class="r-holo">` +
  `<g class="h-in">` +
  `<rect class="h-pane" x="2" y="42" width="26" height="21" rx="3.5"/>` +
  `<path class="h-bar" d="M2 47h26"/>` +
  `<path class="h-l l1" d="M5.5 51.2h12"/>` +
  `<path class="h-l l2" d="M5.5 55.2h18"/>` +
  `<path class="h-l l3" d="M5.5 59.2h10"/>` +
  `<circle class="h-cur" cx="22.5" cy="59.2" r="1.3"/>` +
  `</g>` +
  `<g class="h-in h-r">` +
  `<rect class="h-pane" x="92" y="45" width="26" height="15" rx="3.5"/>` +
  `<rect class="h-eq e1" x="96.5" y="50" width="2.8" height="7" rx="1"/>` +
  `<rect class="h-eq e2" x="101.2" y="48.5" width="2.8" height="8.5" rx="1"/>` +
  `<rect class="h-eq e3" x="105.9" y="51" width="2.8" height="6" rx="1"/>` +
  `<rect class="h-eq e4" x="110.6" y="49" width="2.8" height="8" rx="1"/>` +
  `</g>` +
  `</g>` +
  `<circle class="r-mote m1" cx="35" cy="115" r="1.6"/>` +
  `<circle class="r-mote m2" cx="56" cy="111" r="1.3"/>` +
  `<circle class="r-mote m3" cx="77" cy="114" r="1.5"/>` +
  `<circle class="r-mote m4" cx="87" cy="116" r="1.2"/>`;

const ZZ = `<g class="r-zz"><text x="93" y="25">z</text><text x="103" y="15">z</text></g>`;

const FIGS = {
  // 1. Unit-01 — Precision Industrial Humanoid
  bot: `<g class="r-all">
    <path class="r-line" d="M60 22V11"/><circle class="r-wave" cx="60" cy="8.5" r="4.4"/><circle class="r-wave w2" cx="60" cy="8.5" r="4.4"/><circle class="r-light" cx="60" cy="8.5" r="4.4"/>
    <g class="r-arm l"><rect class="r-dark" x="20" y="64" width="10" height="27" rx="5"/><circle class="r-lite" cx="25" cy="67" r="4.2"/><rect class="r-glow" x="22.5" y="75" width="5" height="3" rx="1.5"/><circle class="r-lite" cx="25" cy="95" r="5.6"/></g>
    <g class="r-arm r"><rect class="r-dark" x="90" y="64" width="10" height="27" rx="5"/><circle class="r-lite" cx="95" cy="67" r="4.2"/><rect class="r-glow" x="92.5" y="75" width="5" height="3" rx="1.5"/><circle class="r-lite" cx="95" cy="95" r="5.6"/></g>
    <rect class="r-dark" x="43" y="101" width="11.5" height="12" rx="4"/><rect class="r-dark" x="65.5" y="101" width="11.5" height="12" rx="4"/>
    <rect class="r-lite" x="39" y="109.5" width="19.5" height="8" rx="4"/><rect class="r-lite" x="61.5" y="109.5" width="19.5" height="8" rx="4"/>
    <rect class="r-dark" x="51" y="56" width="18" height="8.5" rx="3"/>
    <rect class="r-body" x="32" y="61" width="56" height="44" rx="13"/><path class="r-seam" d="M34 91h52"/><circle class="r-bolt" cx="38" cy="67" r="1.3"/><circle class="r-bolt" cx="82" cy="67" r="1.3"/>
    <path class="r-shade" d="M32.8 89h54.4v4a12 12 0 0 1-12 12H44.8a12 12 0 0 1-12-12z"/>
    <rect class="r-face" x="43.5" y="69.5" width="33" height="16.5" rx="6"/><circle class="r-dot d1" cx="52" cy="77.8" r="2.5"/><circle class="r-dot d2" cx="60" cy="77.8" r="2.5"/><circle class="r-dot d3" cx="68" cy="77.8" r="2.5"/>
    <g class="r-head">
      <rect class="r-dark" x="21" y="34" width="7.5" height="15" rx="3.4"/><rect class="r-dark" x="91.5" y="34" width="7.5" height="15" rx="3.4"/>
      <rect class="r-glow" x="23" y="38" width="3.5" height="7" rx="1.6"/><rect class="r-glow" x="93.5" y="38" width="3.5" height="7" rx="1.6"/>
      <rect class="r-skin" x="27.5" y="21" width="65" height="40" rx="15"/><rect class="r-gloss" x="38" y="24.3" width="25" height="3.4" rx="1.7"/>
      <rect class="r-face" x="34.5" y="29.5" width="51" height="25" rx="10.5"/><path class="r-glint" d="M41 32.5h8.5l-6.5 18.5h-6z"/>
      <g class="r-eyes"><circle cx="49.5" cy="42" r="5.1"/><circle cx="70.5" cy="42" r="5.1"/><circle class="r-spark" cx="47.8" cy="40.2" r="1.6"/><circle class="r-spark" cx="68.8" cy="40.2" r="1.6"/></g>${SHUT("M44.5 43h10M65.5 43h10")}<path class="r-smile" d="M56.5 50q3.5 2.3 7 0"/>
    </g></g>`,

  // 2. Valkyrie — Futuristic Cyber-Sentinel Mecha
  mecha: `<g class="r-all">
    <path class="r-wing r-dark" d="M34 65 13 46l5 25 15 9zM86 65l21-19-5 25-15 9z"/>
    <path class="r-glow" d="M18 53l10 10-8 2zM102 53l-10 10 8 2z"/>
    <g class="r-arm l"><path class="r-lite" d="M19 60 32 58 31 71 19 69z"/><rect class="r-dark" x="20" y="69" width="10" height="24" rx="4"/><rect class="r-glow" x="22.5" y="75" width="4.5" height="10" rx="2"/><path class="r-lite" d="M19 92h12l-2 7h-8z"/></g>
    <g class="r-arm r"><path class="r-lite" d="M101 60 88 58 89 71 101 69z"/><rect class="r-dark" x="90" y="69" width="10" height="24" rx="4"/><rect class="r-glow" x="93" y="75" width="4.5" height="10" rx="2"/><path class="r-lite" d="M89 92h12l-2 7h-8z"/></g>
    <path class="r-dark" d="M42 98h12l-1 13H41zM66 98h12l1 13H67z"/>
    <path class="r-lite" d="M37 110h19l1 7H35zM64 110h19l2 7H63z"/>
    <path class="r-body" d="M33 60h54l-5 40-22 6-22-6z"/><path class="r-shade" d="M36 86h48l-2 14-22 6-22-6z"/>
    <polygon class="r-face" points="60,66 72,73 68,87 52,87 48,73"/><circle class="r-core" cx="60" cy="77" r="6"/><circle class="r-dot d2" cx="60" cy="77" r="3"/>
    <circle class="r-dot d1" cx="44" cy="72" r="2.1"/><circle class="r-dot d3" cx="76" cy="72" r="2.1"/>
    <g class="r-head">
      <path class="r-lite" d="M60 22 41 9l6 16zM60 22l19-13-6 16z"/>
      <circle class="r-wave" cx="60" cy="19" r="3.6"/><circle class="r-wave w2" cx="60" cy="19" r="3.6"/><circle class="r-light" cx="60" cy="19" r="3.4"/>
      <path class="r-skin" d="M32 34 40 21h40l8 13-4 20-24 6-24-6z"/><rect class="r-gloss" x="45" y="23.5" width="20" height="2.8" rx="1.4"/>
      <path class="r-face" d="M36 35h48l-4 15-20 4-20-4z"/><path class="r-glint" d="M42 36.5h8l-4.5 13h-6z"/>
      <g class="r-eyes"><polygon points="43,39.5 55,41 53.5,46 44.5,45"/><polygon points="77,39.5 65,41 66.5,46 75.5,45"/><circle class="r-spark" cx="47" cy="41.5" r="1.2"/><circle class="r-spark" cx="71" cy="41.5" r="1.2"/></g>${SHUT("M43.5 42.5h11M65.5 42.5h11")}
    </g></g>`,

  // 3. Aether — Levitating Gyro-Orb Core
  orb: `<g class="r-all">
    <path class="r-jet" d="M53 92h14l-7 17z"/><rect class="r-dark" x="50" y="88" width="20" height="5.5" rx="2.7"/>
    <g class="r-orbit o1"><ellipse class="r-gyro" cx="60" cy="59" rx="41" ry="12.5" transform="rotate(-23 60 59)"/><circle class="r-glow" cx="23" cy="74" r="3.2"/></g>
    <g class="r-arm l"><rect class="r-dark" x="14" y="57" width="9" height="17" rx="4.5"/><circle class="r-glow" cx="18.5" cy="65.5" r="2.4"/><path class="r-line" d="M18.5 76v6"/></g>
    <g class="r-arm r"><rect class="r-dark" x="97" y="57" width="9" height="17" rx="4.5"/><circle class="r-glow" cx="101.5" cy="65.5" r="2.4"/><path class="r-line" d="M101.5 76v6"/></g>
    <g class="r-head">
      <circle class="r-wave" cx="60" cy="24" r="3.6"/><circle class="r-wave w2" cx="60" cy="24" r="3.6"/><circle class="r-light" cx="60" cy="24" r="3.5"/>
      <circle class="r-skin" cx="60" cy="59" r="29"/><path class="r-seam" d="M31.5 59h57"/>
      <ellipse class="r-gloss" cx="47" cy="40" rx="9" ry="3.8" transform="rotate(-30 47 40)"/>
      <path class="r-shade" d="M33 69q27 16 54 0a29 29 0 0 1-54 0z"/>
      <circle class="r-face" cx="60" cy="59" r="18.5"/><path class="r-glint" d="M47 47h7l-6 20h-5.5z"/>
      <g class="r-eyes"><circle class="r-iris" cx="60" cy="59" r="10.5"/><circle class="r-pupil" cx="60" cy="59" r="5.5"/><circle cx="60" cy="59" r="2.6"/><circle class="r-spark" cx="56.5" cy="55.2" r="2"/></g>${SHUT("M49 59h22")}
      <circle class="r-dot d1" cx="50" cy="82" r="2.1"/><circle class="r-dot d2" cx="60" cy="84" r="2.1"/><circle class="r-dot d3" cx="70" cy="82" r="2.1"/>
    </g>
    <g class="r-orbit o2"><ellipse class="r-gyro g2" cx="60" cy="59" rx="39" ry="10.5" transform="rotate(21 60 59)"/><circle class="r-glow" cx="95" cy="72" r="2.8"/></g></g>`,

  // 4. Neko-9 — Synth-Feline Cyber Scout
  cybercat: `<g class="r-all">
    <path class="r-line thick" d="M82 95c15-2 21-15 16-27"/><circle class="r-wave" cx="98" cy="65" r="3.8"/><circle class="r-wave w2" cx="98" cy="65" r="3.8"/><circle class="r-light" cx="98" cy="65" r="3.6"/>
    <g class="r-arm l"><rect class="r-dark" x="22" y="72" width="10" height="23" rx="5"/><circle class="r-lite" cx="27" cy="96" r="5.3"/></g>
    <g class="r-arm r"><rect class="r-dark" x="88" y="72" width="10" height="23" rx="5"/><circle class="r-lite" cx="93" cy="96" r="5.3"/></g>
    <rect class="r-dark" x="42" y="102" width="12" height="11" rx="4"/><rect class="r-dark" x="66" y="102" width="12" height="11" rx="4"/>
    <rect class="r-lite" x="39" y="110" width="17" height="7.5" rx="3.8"/><rect class="r-lite" x="64" y="110" width="17" height="7.5" rx="3.8"/>
    <rect class="r-body" x="36" y="68" width="48" height="37" rx="14"/><path class="r-shade" d="M36.8 90h46.4v3a12 12 0 0 1-12 12H48.8a12 12 0 0 1-12-12z"/>
    <rect class="r-dark" x="41" y="64" width="38" height="6.5" rx="3.2"/><circle class="r-glow" cx="60" cy="69.5" r="3.8"/>
    <circle class="r-dot d1" cx="51" cy="84" r="2.3"/><circle class="r-dot d2" cx="60" cy="86" r="2.3"/><circle class="r-dot d3" cx="69" cy="84" r="2.3"/>
    <g class="r-head">
      <path class="r-skin" d="M33 34 29 11l20 13zM87 34l4-23-20 13z"/>
      <path class="r-glow" d="M35 30 33 17l11 8zM85 30l2-13-11 8z"/>
      <rect class="r-skin" x="28" y="23" width="64" height="42" rx="18"/><rect class="r-gloss" x="40" y="26.5" width="22" height="3.2" rx="1.6"/>
      <rect class="r-face" x="34.5" y="31.5" width="51" height="27.5" rx="12.5"/><path class="r-glint" d="M41 34.5h8l-6 19.5h-5.5z"/>
      <path class="r-whisk" d="M23 44h7M24 49h6M90 44h7M90 49h6"/>
      <g class="r-eyes"><ellipse cx="49" cy="44" rx="5.2" ry="6"/><ellipse cx="71" cy="44" rx="5.2" ry="6"/><circle class="r-spark" cx="47.2" cy="41.8" r="1.7"/><circle class="r-spark" cx="69.2" cy="41.8" r="1.7"/></g>${SHUT("M43.5 44.5q5.5 4.5 11 0M65.5 44.5q5.5 4.5 11 0")}
      <path class="r-smile" d="M54.5 52.5q2.8 2.8 5.5 0q2.7 2.8 5.5 0"/>
    </g></g>`,

  // 5. Aero — Twin-Wing Coax Hover Drone (cohesive head assembly)
  drone: `<g class="r-all">
    <g class="r-arm l"><path class="r-line thick" d="M39 78q-8 8-6 18"/><path class="r-line" d="M30 96l-3 6.5M36 96l3 6.5"/></g>
    <g class="r-arm r"><path class="r-line thick" d="M81 78q8 8 6 18"/><path class="r-line" d="M84 96l-3 6.5M90 96l3 6.5"/></g>
    <g class="r-head">
      <rect class="r-dark" x="57" y="19" width="6" height="12" rx="2.5"/><g class="r-spin"><rect class="r-lite" x="23" y="13.5" width="74" height="6" rx="3"/></g>
      <circle class="r-wave" cx="60" cy="16.5" r="4.2"/><circle class="r-wave w2" cx="60" cy="16.5" r="4.2"/><circle class="r-light" cx="60" cy="16.5" r="4"/>
      <path class="r-dark" d="M13 55 32 48v16l-17-3zM107 55 88 48v16l17-3z"/><circle class="r-glow" cx="17" cy="56" r="2.2"/><circle class="r-glow" cx="103" cy="56" r="2.2"/>
      <path class="r-jet" d="M54 91h12l-6 15z"/><rect class="r-dark" x="50.5" y="86" width="19" height="6.5" rx="2.5"/>
      <circle class="r-skin" cx="60" cy="58" r="29.5"/><ellipse class="r-gloss" cx="46" cy="39" rx="9.5" ry="3.8" transform="rotate(-28 46 39)"/>
      <path class="r-shade" d="M31.5 66.5q28.5 16 57 0A29.5 29.5 0 0 1 31.5 66.5z"/>
      <rect class="r-face" x="35.5" y="45.5" width="49" height="24.5" rx="12"/><path class="r-glint" d="M42 48.5h8l-5.5 18.5h-6.5z"/>
      <g class="r-eyes"><rect x="45" y="52.5" width="8.5" height="10.5" rx="4.2"/><rect x="66.5" y="52.5" width="8.5" height="10.5" rx="4.2"/><circle class="r-spark" cx="47.8" cy="55.2" r="1.4"/><circle class="r-spark" cx="69.3" cy="55.2" r="1.4"/></g>${SHUT("M43.5 58h11M65.5 58h11")}<path class="r-smile" d="M56.5 66.2q3.5 2.2 7 0"/>
      <circle class="r-dot d1" cx="50" cy="79" r="2.3"/><circle class="r-dot d2" cx="60" cy="81" r="2.3"/><circle class="r-dot d3" cx="70" cy="79" r="2.3"/>
    </g></g>`,

  // 6. Atlas — Tracked Planetary Explorer Rover (left antenna avoids ZZ overlap!)
  rover: `<g class="r-all">
    <g class="r-head">
      <rect class="r-dark" x="55.5" y="40" width="9" height="21" rx="3"/>
      <path class="r-line" d="M33 22h-6"/><circle class="r-wave" cx="24.5" cy="22" r="3.8"/><circle class="r-wave w2" cx="24.5" cy="22" r="3.8"/><circle class="r-light" cx="24.5" cy="22" r="3.6"/>
      <rect class="r-skin" x="33" y="14" width="54" height="32" rx="13"/><rect class="r-gloss" x="43" y="17.3" width="22" height="3.2" rx="1.6"/>
      <rect class="r-face" x="40" y="21" width="40" height="19" rx="8.5"/><path class="r-glint" d="M45 23.5h7l-4.5 13.5h-6z"/>
      <g class="r-eyes"><circle cx="59" cy="30.5" r="6.8"/><circle class="r-pupil" cx="60" cy="31" r="3"/><circle class="r-spark" cx="56.8" cy="27.8" r="1.7"/><circle cx="72" cy="28" r="2.1"/></g>${SHUT("M51 31h16")}
    </g>
    <g class="r-arm l"><rect class="r-dark" x="13" y="65" width="9.5" height="23" rx="4.7"/><path class="r-line" d="M15 90l-3.8 6.8M20.5 90l3.8 6.8"/></g>
    <g class="r-arm r"><rect class="r-dark" x="97.5" y="65" width="9.5" height="23" rx="4.7"/><path class="r-line" d="M99.5 90l-3.8 6.8M105 90l3.8 6.8"/></g>
    <rect class="r-body" x="24.5" y="58" width="71" height="39" rx="11.5"/><circle class="r-bolt" cx="31" cy="64" r="1.4"/><circle class="r-bolt" cx="89" cy="64" r="1.4"/>
    <path class="r-shade" d="M25.4 82h69.2v4a10.6 10.6 0 0 1-10.6 10.6H36A10.6 10.6 0 0 1 25.4 86z"/>
    <rect class="r-face" x="36" y="66.5" width="48" height="14.5" rx="5.5"/><circle class="r-dot d1" cx="46" cy="73.8" r="2.6"/><circle class="r-dot d2" cx="60" cy="73.8" r="2.6"/><circle class="r-dot d3" cx="74" cy="73.8" r="2.6"/>
    <rect class="r-dark" x="17" y="97" width="86" height="20.5" rx="10.2"/><rect class="r-tread-bed" x="23" y="102.2" width="74" height="10" rx="5"/><path class="r-tread" d="M28 107.2h64"/>
    <circle class="r-lite" cx="28.5" cy="107.2" r="4.4"/><circle class="r-lite" cx="60" cy="107.2" r="3.6"/><circle class="r-lite" cx="91.5" cy="107.2" r="4.4"/></g>`,

  // 7. Weaver — Hex-Leg Precision Spider Assembler
  arachnid: `<g class="r-all">
    <path class="r-line thick" d="M40 76 23 86 19 112M44 82 32 95 31 115M80 76l17 10 4 26M76 82l12 13 1 20"/>
    <circle class="r-lite" cx="23" cy="86" r="3.4"/><circle class="r-lite" cx="97" cy="86" r="3.4"/><circle class="r-lite" cx="32" cy="95" r="3"/><circle class="r-lite" cx="88" cy="95" r="3"/>
    <g class="r-arm l"><path class="r-line thick" d="M36 66 24 77 27 94"/><circle class="r-glow" cx="27" cy="96" r="3.6"/></g>
    <g class="r-arm r"><path class="r-line thick" d="M84 66 96 77 93 94"/><circle class="r-glow" cx="93" cy="96" r="3.6"/></g>
    <g class="r-head">
      <path class="r-line" d="M60 33V23"/><circle class="r-wave" cx="60" cy="20" r="3.8"/><circle class="r-wave w2" cx="60" cy="20" r="3.8"/><circle class="r-light" cx="60" cy="20" r="3.6"/>
      <path class="r-skin" d="M32 56c0-15 12-25 28-25s28 10 28 25c0 16-10 28-28 28S32 72 32 56z"/>
      <ellipse class="r-gloss" cx="48" cy="40" rx="9" ry="3.5" transform="rotate(-20 48 40)"/>
      <path class="r-shade" d="M33 65q27 14 54 0c-3 12-13 19-27 19s-24-7-27-19z"/>
      <rect class="r-face" x="36" y="46" width="48" height="22" rx="11"/><path class="r-glint" d="M43 48.5h7l-4.5 16.5h-6z"/>
      <g class="r-eyes"><circle cx="60" cy="57" r="6.2"/><circle class="r-pupil" cx="60" cy="57.5" r="2.7"/><circle class="r-spark" cx="58" cy="54.8" r="1.5"/><circle cx="45.5" cy="57" r="3.4"/><circle cx="74.5" cy="57" r="3.4"/></g>${SHUT("M42 57h36")}
      <circle class="r-dot d1" cx="50" cy="76" r="2.2"/><circle class="r-dot d2" cx="60" cy="78" r="2.2"/><circle class="r-dot d3" cx="70" cy="76" r="2.2"/>
    </g></g>`,

  // 8. Prism — Floating Hexagonal AI Monolith
  sentinel: `<g class="r-all">
    <path class="r-jet" d="M53.5 98h13L60 113z"/>
    <g class="r-arm l"><polygon class="r-dark" points="19,52 29,43 27,76 17,67"/><path class="r-glow" d="M23 50v18"/></g>
    <g class="r-arm r"><polygon class="r-dark" points="101,52 91,43 93,76 103,67"/><path class="r-glow" d="M97 50v18"/></g>
    <g class="r-head">
      <circle class="r-wave" cx="60" cy="11" r="4"/><circle class="r-wave w2" cx="60" cy="11" r="4"/><circle class="r-light" cx="60" cy="11" r="3.8"/>
      <polygon class="r-skin" points="60,18 87,39 81,82 60,99 39,82 33,39"/>
      <polygon class="r-shade" points="60,18 87,39 81,82 60,99"/>
      <path class="r-gloss" d="M44 37 59 24l3 3-14 12z"/>
      <polygon class="r-face" points="60,31 76,45 72,72 60,82 48,72 44,45"/>
      <g class="r-eyes"><polygon points="60,44 70,54 60,64 50,54"/><circle class="r-pupil" cx="60" cy="54" r="3.6"/><circle class="r-spark" cx="58.2" cy="52" r="1.5"/></g>${SHUT("M50 54h20")}
      <circle class="r-dot d1" cx="60" cy="70" r="2.1"/><circle class="r-dot d2" cx="60" cy="77" r="2.1"/><circle class="r-dot d3" cx="60" cy="87" r="2.1"/>
    </g></g>`,

  // 9. Cosmo — Exo-Tech Cosmic Bio-Scout
  alien: `<g class="r-all">
    <g class="r-arm l"><path class="r-line thick" d="M36 78c-9 2-13 9-12 18"/><circle class="r-glow" cx="23.5" cy="98" r="5.2"/></g>
    <g class="r-arm r"><path class="r-line thick" d="M84 78c9 2 13 9 12 18"/><circle class="r-glow" cx="96.5" cy="98" r="5.2"/></g>
    <path class="r-dark" d="M43 96q-1 16-9 20.5h20q-4.5-6-2.5-20.5zM77 96q1 16 9 20.5H66q4.5-6 2.5-20.5z"/>
    <path class="r-body" d="M38 70q22-10 44 0l-4.5 29q-17.5 9.5-35 0z"/>
    <path class="r-shade" d="M40.7 88q19.3 8 38.6 0l-1.8 11q-17.5 9.5-35 0z"/>
    <circle class="r-dot d1" cx="52" cy="84" r="2.5"/><circle class="r-dot d2" cx="60" cy="86" r="2.5"/><circle class="r-dot d3" cx="68" cy="84" r="2.5"/>
    <g class="r-head">
      <path class="r-line" d="M45 21 37 9M75 21 83 9"/><circle class="r-wave" cx="36" cy="8" r="4"/><circle class="r-wave w2" cx="84" cy="8" r="4"/><circle class="r-light" cx="36" cy="8" r="4"/><circle class="r-light" cx="84" cy="8" r="4"/>
      <ellipse class="r-skin" cx="60" cy="45" rx="34.5" ry="27.5"/><ellipse class="r-gloss" cx="45" cy="28" rx="9.5" ry="4" transform="rotate(-24 45 28)"/>
      <circle class="r-spot" cx="80" cy="29" r="2.8"/><circle class="r-spot" cx="73" cy="23" r="1.7"/>
      <path class="r-shade" d="M27 54q33 20 66 0-5 18.5-33 18.5T27 54z"/>
      <rect class="r-face" x="32" y="34" width="56" height="24" rx="12"/><path class="r-glint" d="M38 36.5h8l-5 19h-6z"/>
      <g class="r-eyes"><ellipse cx="46.5" cy="46" rx="7" ry="8.5"/><ellipse cx="73.5" cy="46" rx="7" ry="8.5"/><circle cx="60" cy="29.5" r="3.8"/><circle class="r-pupil" cx="47.5" cy="47.5" r="3.2"/><circle class="r-pupil" cx="74.5" cy="47.5" r="3.2"/><circle class="r-spark" cx="45" cy="43" r="1.6"/><circle class="r-spark" cx="72" cy="43" r="1.6"/></g>${SHUT("M40 46.5q6.5 5.5 13 0M67 46.5q6.5 5.5 13 0")}
      <path class="r-mouth" d="M54 63q6 3.8 12 0"/>
    </g></g>`,

  // 10. SlimeOS — Liquid-Nano Holo Companion (cohesive head+body wobble!)
  blob: `<g class="r-all"><g class="r-wob" style="transform-origin:50% 100%"><g class="r-head">
    <path class="r-line" d="M60 33V22"/><circle class="r-wave" cx="60" cy="19" r="4.4"/><circle class="r-wave w2" cx="60" cy="19" r="4.4"/><circle class="r-light" cx="60" cy="19" r="4.4"/>
    <g class="r-arm l"><path class="r-line thick" d="M29 84q-10 0-12.5 10"/></g>
    <g class="r-arm r"><path class="r-line thick" d="M91 84q10 0 12.5 10"/></g>
    <path class="r-body" d="M25 99c-4-33 11-65 35-65s39 32 35 65c-1 12-10 17.5-18 13.5-6-3-10 4-17 4s-11-7-17-4c-8 4-17-1.5-18-13.5z"/>
    <path class="r-shade" d="M25.3 91c16 10 53.4 10 69.4 0 .6 2.7.7 5.3.3 8-1 12-10 17.5-18 13.5-6-3-10 4-17 4s-11-7-17-4c-8 4-17-1.5-18-13.5-.4-2.7-.3-5.3.3-8z"/>
    <ellipse class="r-gloss" cx="43" cy="50" rx="9" ry="4" transform="rotate(-32 43 50)"/>
    <circle class="r-face" cx="60" cy="69" r="16"/><g class="r-eyes"><circle cx="60" cy="69" r="10.5"/><circle class="r-pupil" cx="61.5" cy="70.5" r="5.5"/><circle class="r-spark" cx="58" cy="66.5" r="2.2"/></g>${SHUT("M48 70q12 8.5 24 0")}
    <ellipse class="r-cheek" cx="41" cy="87.5" rx="4.5" ry="2.4"/><ellipse class="r-cheek" cx="79" cy="87.5" rx="4.5" ry="2.4"/><path class="r-mouth" d="M52 93q8 5.5 16 0"/>
    <circle class="r-dot d1" cx="41" cy="103" r="2.3"/><circle class="r-dot d2" cx="60" cy="107" r="2.3"/><circle class="r-dot d3" cx="79" cy="103" r="2.3"/>
  </g></g></g>`,
};

const LOOK_META = {
  bot: { label: "Unit-01", tag: "Humanoid" },
  mecha: { label: "Valkyrie", tag: "Sentinel" },
  orb: { label: "Aether", tag: "Gyro Core" },
  cybercat: { label: "Neko-9", tag: "Synth Cat" },
  drone: { label: "Aero", tag: "Hover Drone" },
  rover: { label: "Atlas", tag: "Rover" },
  arachnid: { label: "Weaver", tag: "Assembler" },
  sentinel: { label: "Prism", tag: "Monolith" },
  alien: { label: "Cosmo", tag: "Exo Scout" },
  blob: { label: "SlimeOS", tag: "Nano Gel" },
};
const LOOKS = Object.keys(FIGS);
const COLOR_NAMES = ["Amber", "Violet", "Cobalt", "Teal", "Rose", "Jade", "Cyan", "Titanium"];

let figCount = 0;
function figure(look) {
  const n = ++figCount;
  const body = (FIGS[look] || FIGS.bot)
    .replace(/class="(r-skin|r-body)"/g, `class="$1" style="fill:url(#rg${n})"`)
    .replace(/class="r-face"/g, `class="r-face" style="fill:url(#rf${n})"`)
    .replace(/class="r-core"/g, `class="r-core" style="fill:url(#rc${n})"`);
  return `<svg class="fig" viewBox="0 0 120 130" aria-hidden="true">${DEFS(n)}${PAD(n)}${body}${HOLO}${ZZ}</svg>`;
}

const robotColorIdx = (r, fallbackIdx) => (typeof r?.color === "number" && Number.isFinite(r.color) ? ((r.color % 8) + 8) % 8 : fallbackIdx % 6);

// What a robot is up to, as a small sign beside it.
const SIGNS = {
  working: '<path d="M13 8a5 5 0 1 1-1.6-3.7M13 2.8v2.7h-2.7"/>',
  waiting: '<path d="M4.2 8h.01M8 8h.01M11.8 8h.01" stroke-width="2.6"/>',
  resting: '<path d="M12.6 9.6A5.2 5.2 0 0 1 6.4 3.4a5.2 5.2 0 1 0 6.2 6.2z"/>',
  queued: '<path d="M4.8 2.5h6.4M4.8 13.5h6.4M5.5 2.5c0 3.2 5 3.3 5 5.5s-5 2.3-5 5.5M10.5 2.5c0 3.2-5 3.3-5 5.5s5 2.3 5 5.5"/>',
  limit: '<rect x="2.2" y="5" width="10.3" height="6" rx="1.6"/><path d="M14 7.2v1.6M4.6 7v2"/>',
  trouble: '<path d="M8 2.6l5.8 10.2H2.2zM8 6.6v3M8 11.4h.01"/>',
  paused: '<path d="M6 4.2v7.6M10 4.2v7.6"/>',
  off: '<path d="M8 2.6v5M4.7 4.7a4.8 4.8 0 1 0 6.6 0"/>',
};
const sign = (state) => `<svg viewBox="0 0 16 16" aria-hidden="true">${SIGNS[state] || SIGNS.waiting}</svg>`;

/** A robot as a picture only, for non-floor slots (hello trio, starters, sheets, form). */
function picture(look, colour, state) {
  const cIdx = ((Number(colour) || 0) % 8 + 8) % 8;
  const d = el("div", `robot c${cIdx} s-${state || "waiting"}`);
  d.innerHTML = `<span class="figwrap">${figure(look)}<span class="sign">${sign(state || "waiting")}</span></span>`;
  return d;
}

// Small line icons for buttons and controls.
const ic = (d) => `<svg viewBox="0 0 16 16" aria-hidden="true">${d}</svg>`;
const ICON = {
  back: ic('<path d="M9.5 3.5 5 8l4.5 4.5"/>'),
  menu: ic('<path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11"/>'),
  plus: ic('<path d="M8 3.2v9.6M3.2 8h9.6"/>'),
  loop: ic('<path d="M5.1 10.5a2.5 2.5 0 1 1 0-5c2.3 0 3.5 5 5.8 5a2.5 2.5 0 1 0 0-5c-2.3 0-3.5 5-5.8 5z"/>'),
  play: ic('<path d="M5.2 3.4v9.2l7.3-4.6z"/>'),
  pause: ic('<path d="M5.5 3.5v9M10.5 3.5v9"/>'),
  bolt: ic('<path d="M9.2 2L4 8.8h4L6.8 14 12 7.2H8z"/>'),
  stop: ic('<rect x="4" y="4" width="8" height="8" rx="1.6"/>'),
  edit: ic('<path d="M3 13l.6-2.9 7.4-7.4 2.3 2.3-7.4 7.4zM9.8 3.9l2.3 2.3"/>'),
  trash: ic('<path d="M3.2 4.5h9.6M6.3 4.5V3h3.4v1.5M4.5 4.5l.6 8.5h5.8l.6-8.5M6.8 7v3.8M9.2 7v3.8"/>'),
  send: ic('<path d="M13.5 2.5 7 9M13.5 2.5 9.3 13.5 7 9 2.5 6.7z"/>'),
  bell: ic('<path d="M4 11V7.5a4 4 0 0 1 8 0V11l1.2 1.5H2.8zM6.6 14h2.8"/>'),
  robot: ic('<rect x="3" y="5" width="10" height="8" rx="2.5"/><path d="M8 5V2.5M6.2 8.6h.01M9.8 8.6h.01M6.5 11h3"/>'),
  board: ic('<rect x="2.5" y="3" width="11" height="10" rx="2"/><path d="M6.2 3v10M9.8 3v10"/>'),
  list: ic('<path d="M3 4.5h10M3 8h10M3 11.5h10"/>'),
  sparkle: ic('<path d="M8 2l1.4 4.2L13.5 8l-4.1 1.4L8 13.5l-1.4-4.1L2.5 8l4.1-1.8z"/>'),
  coin: ic('<circle cx="8" cy="8" r="5.6"/><path d="M8 4.8v6.4M9.7 6.3H7.3a1 1 0 0 0 0 2h1.4a1 1 0 0 1 0 2H6.3"/>'),
  folder: ic('<path d="M2 4.5h4l1.3 1.6H14v6.4H2z"/>'),
  retry: ic('<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.8v2.8h-2.8"/>'),
  check: ic('<path d="M3.2 8.4l3.1 3.1 6.5-6.8"/>'),
};
const iconBtn = (cls, icon, label) => {
  const b = el("button", cls);
  b.type = "button";
  b.innerHTML = `${icon}<span>${esc(label)}</span>`;
  return b;
};

const STATE_WORD = {
  working: "Working",
  waiting: "Waiting for work",
  resting: "Resting",
  queued: "Next in line",
  limit: "Out of budget today",
  trouble: "Needs a look",
  paused: "Paused",
  off: "Off",
};
const nowSecs = () => Math.floor(Date.now() / 1000);
const mins = (secs) => (secs >= 3600 ? `${Math.round(secs / 3600)}h` : `${Math.max(1, Math.ceil(secs / 60))}m`);
const fmtDur = (secs) => {
  const s = Math.max(0, Math.round(Number(secs) || 0));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const r = s % 60;
  return r ? `${m}m ${r}s` : `${m}m`;
};
const money = (n) => `$${Number(n || 0).toFixed(2)}`;
const sendDo = (what, more) => post({ t: "do", what, ...more });
const current = () => Crew.crews.find((c) => c.id === Crew.sel) || Crew.crews[0] || null;
const needsCount = (c) => (c && c.needs ? (c.needs.ok || 0) + (c.needs.questions || 0) + (c.needs.stuck || 0) : 0);

// ---- The daily spending limit, as the user types it ----
// Its fields are text with the decimal keypad, not type="number": that one reports "5-", "1e" or "--5" as "" (HTML
// Living Standard, <input type="number">, badInput) and Chromium drops the comma of "2,5" (giving 25), and an empty
// or negative value used to be saved as 0, which is no limit at all. Only 0 (or the Unlimited preset) means no limit;
// anything else that is not an amount in USD with at most 2 decimals, up to the backend's 10000, is an error
// (WCAG 2.1 SC 3.3.1, 3.3.3, 3.3.4).
const DAILY_LIMIT_FORMAT = /^(?:[0-9]+(?:\.[0-9]{1,2})?|\.[0-9]{1,2})$/;
const DAILY_LIMIT_MAX = 10000;
function parseDailyLimit(raw) {
  const s = String(raw == null ? "" : raw).trim();
  if (!s) return { ok: false, error: "Enter a daily limit in USD (for example 10 or 2.50), or 0 for no limit." };
  if (s.includes(",")) return { ok: false, error: "Use a dot for decimals and no commas (for example 2.50 or 1000)." };
  if (s.startsWith("-")) return { ok: false, error: "Daily limit cannot be negative. Enter 0 for no limit, or a positive amount." };
  if (!DAILY_LIMIT_FORMAT.test(s)) return { ok: false, error: "Enter the amount in digits, with at most 2 decimals (for example 10 or 2.50)." };
  const v = Number(s);
  if (!Number.isFinite(v) || v < 0) return { ok: false, error: "Enter the amount in digits, with at most 2 decimals (for example 10 or 2.50)." };
  if (v > DAILY_LIMIT_MAX) return { ok: false, error: "The daily limit can be at most 10000 USD. Enter a smaller amount, or 0 for no limit." };
  return { ok: true, value: v };
}
// A limit as it is written into its field: in dollars and cents, without trailing zeros (25.5, not 25.50000001).
const dailyLimitText = (usd) => String(Math.round((Number(usd) || 0) * 100) / 100);
// What is wrong with a field is written under it, announced (role="alert"), marked on it and read with it; typing in
// the field again takes it away (WCAG 2.1 SC 3.3.1, 4.1.3, as the Repeat prompt dialog does).
function flagCrewField(field, err, text, hint) {
  err.textContent = text;
  err.hidden = false;
  field.setAttribute("aria-invalid", "true");
  field.setAttribute("aria-describedby", hint ? `${err.id} ${hint}` : err.id);
}
function unflagCrewField(field, err, hint) {
  err.textContent = "";
  err.hidden = true;
  field.removeAttribute("aria-invalid");
  if (hint) field.setAttribute("aria-describedby", hint);
  else field.removeAttribute("aria-describedby");
}

// ---- Models: each robot can work with one of its own ----
// Reads live S.models (kept fresh across subscription discovery, local model scans, BYOK & team reloads)
// and shares the exact same pinned favorites (`lscode:pinned_models`) and visual design as the chat selector.
const allModels = () => (Array.isArray(S.models) && S.models.length ? S.models : (S.boot && S.boot.models) || []);
const robotModels = () => allModels().filter((m) => !m.capabilities || m.capabilities.tools !== false);
const modelInfo = (id) => allModels().find((x) => x.id === id) || null;
const modelName = (id) => {
  const m = modelInfo(id);
  return (m && m.name) || id;
};
const usualName = () => (Crew.usualModel ? modelName(Crew.usualModel) : "");

const CREW_MODEL_CAP_ICONS = {
  reasoning: { title: "Reasoning / thinking", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.1 3.3 3.3 1.1-3.3 1.1L8 11l-1.1-3.3L3.6 6.6l3.3-1.1z"/></svg>' },
  vision: { title: "Vision (sees images)", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1.8 8s2.3-4.2 6.2-4.2S14.2 8 14.2 8s-2.3 4.2-6.2 4.2S1.8 8 1.8 8z"/><circle cx="8" cy="8" r="1.8"/></svg>' },
  video: { title: "Video understanding", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2" y="4" width="8.5" height="8" rx="1.5"/><path d="M10.5 6.8l3.5-2v6.4l-3.5-2z"/></svg>' },
  audio: { title: "Audio understanding", svg: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M5 5.5v5M11 5.5v5M2.4 7v2M13.6 7v2"/></svg>' },
};
const CREW_STAR_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.8 3.6 4 .6-2.9 2.8.7 4-3.6-1.9-3.6 1.9.7-4-2.9-2.8 4-.6z"/></svg>';
const CREW_CHECK_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 8.4l3.1 3.1 6.5-6.8"/></svg>';
const CREW_CHEV_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 6.2L8 10l3.8-3.8"/></svg>';
const CREW_SPARK_SVG = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.2l1.2 3.6 3.6 1.2-3.6 1.2L8 11.8 6.8 8.2 3.2 7l3.6-1.2z"/></svg>';

function crewModelBrand(m) {
  if (typeof modelBrand === "function") return modelBrand(m);
  const ch = (((m && (m.name || m.id)) || "M").trim()[0] || "M").toUpperCase();
  return { glyph: ch, cls: "b-default" };
}
function crewModelSource(m) {
  if (typeof modelSource === "function") return modelSource(m);
  if (m.subscription) return "sub";
  if (m.local) return "local";
  if (m.team_name || m.team_provider) return "team";
  if (m.provider) return "byok";
  return "cloud";
}
function crewLoadPinned() {
  if (typeof loadPinnedModels === "function") return loadPinnedModels();
  try {
    const arr = JSON.parse(localStorage.getItem("lscode:pinned_models") || "[]");
    return new Set(Array.isArray(arr) ? arr.filter((x) => typeof x === "string") : []);
  } catch (_) { return new Set(); }
}
function crewSavePinned(set) {
  if (typeof savePinnedModels === "function") savePinnedModels(set);
  else { try { localStorage.setItem("lscode:pinned_models", JSON.stringify([...set])); } catch (_) {} }
  const chatMenu = $("model-select")?.querySelector(".menu");
  if (chatMenu) {
    delete chatMenu.dataset.sig;
    chatMenu.dataset.dirty = "1";
    if (!chatMenu.hidden && typeof drawModelMenu === "function" && S.state) {
      drawModelMenu(chatMenu, S.state);
    }
  }
}

function closeCrewModelPicker(restoreFocus) {
  const cur = Crew.openPicker;
  if (!cur) return;
  Crew.openPicker = null;
  cur.cleanup();
  cur.menu.remove();
  cur.trigger.classList.remove("open");
  cur.trigger.setAttribute("aria-expanded", "false");
  if (restoreFocus && cur.trigger.isConnected) cur.trigger.focus();
}

function positionCrewModelMenu(trigger, menu) {
  const rect = trigger.getBoundingClientRect();
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const pad = 12;
  const desiredW = Math.min(Math.max(rect.width, 468), Math.min(510, vw - pad * 2));
  menu.style.width = `${desiredW}px`;
  let left = rect.left;
  if (left + desiredW > vw - pad) left = vw - pad - desiredW;
  if (left < pad) left = pad;

  const below = vh - rect.bottom - pad - 6;
  const above = rect.top - pad - 6;
  const openAbove = below < 280 && above > below;
  const maxH = Math.max(200, Math.min(540, openAbove ? above : below));
  menu.style.maxHeight = `${maxH}px`;
  menu.style.left = `${Math.round(left)}px`;
  if (openAbove) {
    menu.style.top = "auto";
    menu.style.bottom = `${Math.round(vh - rect.top + 6)}px`;
  } else {
    menu.style.bottom = "auto";
    menu.style.top = `${Math.round(rect.bottom + 6)}px`;
  }
}

function modelSelect(value, on) {
  let curVal = value || "";
  const wrap = el("div", "crew-model-wrap");
  const trigger = el("button", "field crew-model-btn");
  trigger.type = "button";
  // It opens a dialog (search, source tabs, rows with a pin button), so it says so: aria-haspopup matches role="dialog".
  trigger.setAttribute("aria-haspopup", "dialog");
  trigger.setAttribute("aria-expanded", "false");

  const syncTrigger = () => {
    trigger.textContent = "";
    const m = curVal ? modelInfo(curVal) : null;
    const pinned = crewLoadPinned();
    const isPinned = !!(curVal && pinned.has(curVal));

    if (m) {
      const b = crewModelBrand(m);
      const dot = el("span", `model-brand-dot ${b.cls}`);
      dot.setAttribute("aria-hidden", "true");
      trigger.appendChild(dot);
    } else if (!curVal) {
      const sp = el("span", "cm-auto-ico");
      sp.setAttribute("aria-hidden", "true");
      sp.innerHTML = CREW_SPARK_SVG;
      trigger.appendChild(sp);
    } else {
      const dot = el("span", "model-brand-dot b-default");
      dot.setAttribute("aria-hidden", "true");
      trigger.appendChild(dot);
    }

    const labelText = !curVal
      ? (usualName() ? `Your usual model (${usualName()})` : "Your usual model")
      : (m ? (m.name || m.id) : `${curVal} (not connected)`);
    // The name carries the model it is set to, so a screen reader hears the value as well (WCAG 4.1.2, 2.5.3).
    trigger.setAttribute("aria-label", `Model: ${labelText}`);
    const nameEl = el("span", "cm-name" + (!curVal ? " is-usual" : ""), labelText);
    trigger.appendChild(nameEl);

    const badges = el("span", "cm-right");
    if (isPinned) {
      const st = el("span", "cm-star");
      st.title = "Pinned model";
      st.innerHTML = CREW_STAR_SVG;
      badges.appendChild(st);
    }
    if (m) {
      if (m.free) badges.appendChild(el("span", "tag free", "free"));
      else if (m.team_provider) badges.appendChild(el("span", "tag team", "team key"));
      else if (m.team_name) badges.appendChild(el("span", "tag team", "team"));
      else if (m.subscription) badges.appendChild(el("span", "tag sub", "sub"));
      else if (m.local) badges.appendChild(el("span", "tag local", m.local_runtime || "local"));
      else if (m.provider) badges.appendChild(el("span", "tag", m.provider));
    }
    const chev = el("span", "cm-chev");
    chev.setAttribute("aria-hidden", "true");
    chev.innerHTML = CREW_CHEV_SVG;
    badges.appendChild(chev);
    trigger.appendChild(badges);
    trigger.title = m && m.subscription ? `${m.name || m.id} (${m.subscription})` : labelText;
  };

  const openPopover = () => {
    if (Crew.openPicker && Crew.openPicker.trigger === trigger) {
      closeCrewModelPicker(false);
      return;
    }
    closeCrewModelPicker(false);

    const all = robotModels();
    const counts = { cloud: 0, sub: 0, local: 0, team: 0, byok: 0 };
    for (const m of all) counts[crewModelSource(m)]++;
    const pinned = crewLoadPinned();
    let activeTab = "all";
    let typedQuery = "";

    const menu = el("div", "crew-model-menu");
    menu.setAttribute("role", "dialog");
    menu.setAttribute("aria-label", "Choose robot model");
    menu.addEventListener("click", (e) => e.stopPropagation());
    menu.addEventListener("mousedown", (e) => e.stopPropagation());

    const headBox = el("div", "menu-find");
    const searchWrap = el("div", "menu-search-wrap");
    const searchIco = el("span", "menu-search-ico");
    searchIco.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.6"/><path d="M10.6 10.6L14 14"/></svg>';
    const find = el("input", "field menu-search-input");
    find.type = "search";
    find.placeholder = all.length ? `Search ${all.length} models, subscriptions, or capabilities…` : "No tool-capable models connected yet";
    find.setAttribute("aria-label", "Find a robot model");
    find.autocomplete = "off";
    const countBadge = el("span", "menu-search-count", all.length ? String(all.length) : "0");
    searchWrap.append(searchIco, find, countBadge);
    headBox.appendChild(searchWrap);

    const tabsRow = el("div", "menu-tabs");
    tabsRow.setAttribute("role", "tablist");
    tabsRow.setAttribute("aria-label", "Filter robot models by source");
    headBox.appendChild(tabsRow);
    menu.appendChild(headBox);

    const list = el("div", "menu-list");
    // A group, not a listbox: a listbox may own only options (WAI-ARIA 1.2), and these rows hold a pick
    // button and a pin button with headings between them. The model in use is marked aria-current.
    list.setAttribute("role", "group");
    list.setAttribute("aria-label", "Models");

    const choose = (nextVal) => {
      curVal = nextVal || "";
      syncTrigger();
      closeCrewModelPicker(true);
      on(curVal);
    };

    const renderUsualRow = () => {
      const isCurrent = !curVal;
      const row = el("div", "m-row cm-usual-row" + (isCurrent ? " on" : ""));
      const pick = el("button", "m-pick");
      pick.type = "button";
      if (isCurrent) pick.setAttribute("aria-current", "true");
      const badge = el("span", "m-brand b-usual");
      badge.setAttribute("aria-hidden", "true");
      badge.innerHTML = CREW_SPARK_SVG;
      const main = el("span", "m-main");
      const top = el("span", "m-top");
      top.appendChild(el("span", "n", "Your usual model"));
      top.appendChild(el("span", "tag", "default"));
      const sub = el("span", "d", usualName() ? `Follows chat default · ${usualName()}` : "Follows your default model for new chats");
      main.append(top, sub);
      const ck = el("span", "m-check" + (isCurrent ? " on" : ""));
      ck.setAttribute("aria-hidden", "true");
      if (isCurrent) ck.innerHTML = CREW_CHECK_SVG;
      pick.append(badge, main, ck);
      pick.addEventListener("click", () => choose(""));
      row.appendChild(pick);
      return row;
    };

    const renderRow = (m) => {
      const isCurrent = m.id === curVal;
      const isPinned = pinned.has(m.id);
      const brand = crewModelBrand(m);
      const row = el("div", "m-row" + (isCurrent ? " on" : "") + (isPinned ? " pinned" : ""));

      const pick = el("button", "m-pick");
      pick.type = "button";
      if (isCurrent) pick.setAttribute("aria-current", "true");
      const badge = el("span", `m-brand ${brand.cls}`, brand.glyph);
      badge.setAttribute("aria-hidden", "true");

      const main = el("span", "m-main");
      const top = el("span", "m-top");
      top.appendChild(el("span", "n", m.name || m.id));
      if (m.free) top.appendChild(el("span", "tag free", m.free_until ? `free ${m.free_until}` : "free"));
      else if (m.team_provider) top.appendChild(el("span", "tag team", "team key"));
      else if (m.team_name) top.appendChild(el("span", "tag team", "team"));
      else if (m.subscription) top.appendChild(el("span", "tag sub", "sub"));
      else if (m.local) top.appendChild(el("span", "tag local", m.local_runtime || "local"));

      const priced = m.pricing && (m.pricing.input_per_1m || m.pricing.output_per_1m);
      const price = m.subscription
        ? `${m.subscription} · $0`
        : m.local
          ? [m.local_size, "local · $0"].filter(Boolean).join(" · ")
          : m.team_provider
            ? (priced ? `~$${+m.pricing.input_per_1m.toFixed(2)}/$${+m.pricing.output_per_1m.toFixed(2)} per 1M` : `via ${m.team_provider}`)
            : m.provider
              ? (priced ? `$${+m.pricing.input_per_1m.toFixed(2)}/$${+m.pricing.output_per_1m.toFixed(2)} per 1M` : `via ${m.provider}`)
              : m.pricing
                ? `$${m.pricing.input_per_1m}/$${m.pricing.output_per_1m} per 1M`
                : "";
      const holds = m.context_length >= 1e6 ? `${+(m.context_length / 1e6).toFixed(1)}M ctx` : m.context_length ? `${Math.round(m.context_length / 1000)}k ctx` : "";
      const meta = el("span", "d", [holds, price].filter(Boolean).join(" · "));
      main.append(top, meta);

      const caps = el("span", "m-caps");
      if (m.capabilities) {
        for (const k of ["reasoning", "vision", "video", "audio"]) {
          if (m.capabilities[k]) {
            const ic = el("span", `m-cap c-${k}`);
            ic.title = CREW_MODEL_CAP_ICONS[k].title;
            ic.innerHTML = CREW_MODEL_CAP_ICONS[k].svg;
            caps.appendChild(ic);
          }
        }
      }

      pick.append(badge, main);
      if (caps.childNodes.length) pick.appendChild(caps);
      const ck = el("span", "m-check" + (isCurrent ? " on" : ""));
      ck.setAttribute("aria-hidden", "true");
      if (isCurrent) ck.innerHTML = CREW_CHECK_SVG;
      pick.appendChild(ck);
      pick.addEventListener("click", () => choose(m.id));

      const pin = el("button", "m-pin" + (isPinned ? " on" : ""));
      pin.type = "button";
      pin.title = isPinned ? "Unpin model" : "Pin to top";
      pin.setAttribute("aria-label", isPinned ? `Unpin ${m.name || m.id}` : `Pin ${m.name || m.id}`);
      pin.innerHTML = CREW_STAR_SVG;
      pin.addEventListener("click", (e) => {
        e.stopPropagation();
        if (pinned.has(m.id)) pinned.delete(m.id);
        else pinned.add(m.id);
        crewSavePinned(pinned);
        syncTrigger();
        renderTabs();
        fill();
      });

      row.append(pick, pin);
      return row;
    };

    const renderTabs = () => {
      tabsRow.textContent = "";
      const pinnedCount = all.filter((m) => pinned.has(m.id)).length;
      const sourcesPresent = Object.values(counts).filter((n) => n > 0).length;
      if (sourcesPresent < 2 && pinnedCount === 0) {
        tabsRow.hidden = true;
        activeTab = "all";
        return;
      }
      tabsRow.hidden = false;
      const defs = [{ id: "all", label: "All", n: all.length }];
      if (pinnedCount > 0) defs.push({ id: "pinned", label: "★ Pinned", n: pinnedCount });
      if (counts.cloud > 0) defs.push({ id: "cloud", label: "Cloud", n: counts.cloud });
      if (counts.sub > 0) defs.push({ id: "sub", label: "Subscriptions", n: counts.sub });
      if (counts.local > 0) defs.push({ id: "local", label: "Local", n: counts.local });
      if (counts.team > 0) defs.push({ id: "team", label: "Team", n: counts.team });
      if (counts.byok > 0) defs.push({ id: "byok", label: "API keys", n: counts.byok });
      if (!defs.some((d) => d.id === activeTab)) activeTab = "all";
      for (const d of defs) {
        const b = el("button", "menu-tab" + (activeTab === d.id ? " on" : ""));
        b.type = "button";
        b.setAttribute("role", "tab");
        b.setAttribute("aria-selected", String(activeTab === d.id));
        b.append(el("span", "", d.label), el("span", "menu-tab-n", String(d.n)));
        b.addEventListener("click", (e) => {
          e.stopPropagation();
          activeTab = d.id;
          renderTabs();
          fill();
        });
        tabsRow.appendChild(b);
      }
    };

    const fill = () => {
      list.textContent = "";
      const want = typedQuery.trim().toLowerCase();
      const showUsual = activeTab === "all" && (!want || `your usual model default ${usualName()}`.toLowerCase().includes(want));
      if (showUsual) list.appendChild(renderUsualRow());

      if (curVal && !all.some((m) => m.id === curVal) && (!want || curVal.toLowerCase().includes(want))) {
        const miss = el("div", "cm-missing", `Currently set to "${curVal}" (not among your connected models right now). Pick another model below or reconnect its source in Settings.`);
        list.appendChild(miss);
      }

      const fits = (m) => {
        if (activeTab === "pinned" && !pinned.has(m.id)) return false;
        if (activeTab !== "all" && activeTab !== "pinned" && crewModelSource(m) !== activeTab) return false;
        if (!want) return true;
        return `${m.name || ""} ${m.id} ${m.subscription ? `subscription ${m.subscription}` : m.local ? `local ${m.local_runtime || ""}` : m.team_provider ? `team ${m.team_name || ""} ${m.team_provider}` : m.provider || (m.team_name ? `team ${m.team_name} lessstrict` : "lessstrict cloud")} ${m.free ? "free" : ""} ${m.capabilities?.reasoning ? "reasoning thinking" : ""} ${m.capabilities?.vision ? "vision image pictures" : ""} ${m.capabilities?.video ? "video" : ""} ${m.capabilities?.audio ? "audio" : ""}`.toLowerCase().includes(want);
      };
      const matched = all.filter(fits);
      countBadge.textContent = String(matched.length);
      const grouped = Object.values(counts).filter((n) => n > 0).length > 1 || counts.sub > 0 || counts.local > 0 || counts.byok > 0 || counts.team > 0;

      const showPinnedTop = activeTab === "all" && !want;
      const pinnedList = showPinnedTop ? matched.filter((m) => pinned.has(m.id)) : [];
      if (pinnedList.length) {
        const ph = el("div", "menu-group", "Pinned");
        ph.appendChild(el("span", "", "· quick access"));
        list.appendChild(ph);
        for (const m of pinnedList) list.appendChild(renderRow(m));
      }

      const buckets = new Map();
      for (const m of matched) {
        if (showPinnedTop && pinned.has(m.id)) continue;
        const g = m.subscription ? m.subscription : m.local ? "Local" : m.team_provider ? `Team · ${m.team_provider}` : m.provider ? m.provider : m.team_name ? `Team · ${m.team_name}` : (grouped ? "LessStrict Cloud" : "");
        if (!buckets.has(g)) buckets.set(g, { first: m, items: [] });
        buckets.get(g).items.push(m);
      }
      for (const [g, bucket] of buckets) {
        const m = bucket.first;
        if (g) {
          const h = el("div", "menu-group", g);
          if (m.subscription) h.appendChild(el("span", "", "· subscription"));
          else if (m.local) h.appendChild(el("span", "", "· on device"));
          else if (m.team_provider) h.appendChild(el("span", "", `· ${m.team_name || "team"}`));
          else if (m.provider) h.appendChild(el("span", "", "· API key"));
          else if (m.team_name) h.appendChild(el("span", "", "· team plan"));
          list.appendChild(h);
        }
        for (const item of bucket.items) list.appendChild(renderRow(item));
      }
      if (!matched.length && !showUsual) {
        list.appendChild(el("div", "menu-none", all.length ? "No models match your filter." : "No tool-capable models connected yet — connect a subscription, local model, or API key below."));
      }
    };

    find.addEventListener("input", () => { typedQuery = find.value; fill(); });
    find.addEventListener("keydown", (e) => {
      const first = list.querySelector("button.m-pick");
      if (e.key === "Enter" && first) { e.preventDefault(); first.click(); }
      if (e.key === "ArrowDown" && first) { e.preventDefault(); first.focus(); }
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeCrewModelPicker(true); }
    });
    list.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeCrewModelPicker(true); return; }
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      e.preventDefault();
      const items = [...list.querySelectorAll("button.m-pick")];
      const at = items.indexOf(document.activeElement);
      const next = items[at + (e.key === "ArrowDown" ? 1 : -1)];
      if (next) next.focus(); else if (e.key === "ArrowUp") find.focus();
    });

    menu.appendChild(list);

    const foot = el("div", "cm-foot");
    const manageBtn = el("button", "cm-foot-btn", "Manage subscriptions, local models & keys →");
    manageBtn.type = "button";
    manageBtn.addEventListener("click", () => {
      closeCrewModelPicker(false);
      if (!$("modal").hidden) hideCrewModal();
      $("open-settings")?.click();
      if (typeof showSettingsPage === "function") showSettingsPage("subscriptions");
    });
    foot.appendChild(manageBtn);
    menu.appendChild(foot);

    renderTabs();
    fill();
    document.body.appendChild(menu);
    positionCrewModelMenu(trigger, menu);
    trigger.classList.add("open");
    trigger.setAttribute("aria-expanded", "true");

    const onOutside = (e) => {
      if (!menu.contains(e.target) && !trigger.contains(e.target)) closeCrewModelPicker(false);
    };
    const onResize = () => {
      if (!trigger.isConnected) return closeCrewModelPicker(false);
      positionCrewModelMenu(trigger, menu);
    };
    const onScroll = (e) => {
      if (e.target && (menu.contains(e.target) || e.target === menu)) return;
      if (!trigger.isConnected) return closeCrewModelPicker(false);
      positionCrewModelMenu(trigger, menu);
    };
    setTimeout(() => {
      document.addEventListener("mousedown", onOutside, true);
      window.addEventListener("resize", onResize);
      window.addEventListener("scroll", onScroll, true);
    }, 0);

    Crew.openPicker = {
      trigger,
      menu,
      cleanup: () => {
        document.removeEventListener("mousedown", onOutside, true);
        window.removeEventListener("resize", onResize);
        window.removeEventListener("scroll", onScroll, true);
      },
    };
    requestAnimationFrame(() => find.focus());
  };

  trigger.addEventListener("click", (e) => {
    e.stopPropagation();
    openPopover();
  });
  wrap.appendChild(trigger);
  wrap._syncLabel = syncTrigger;
  Object.defineProperty(wrap, "value", {
    get: () => curVal,
    set: (v) => { curVal = v || ""; syncTrigger(); },
  });
  syncTrigger();
  return wrap;
}

window.onCrewModelsRefreshed = function () {
  document.querySelectorAll(".crew-model-wrap").forEach((w) => {
    if (typeof w._syncLabel === "function") w._syncLabel();
  });
  if (Crew.open && Crew.mode === "floor") {
    drawFloor();
    if (Crew.sheetId && !$("modal").hidden && !Crew.openPicker) refreshRobotSheet(Crew.sheetId);
  }
};

// ---- Reusable Live Character & Chassis Color Picker ----
function buildLookPicker(selectedLook, selectedColor, onPickLook, onPickColor, compact) {
  const wrap = el("div", `look-picker${compact ? " compact" : ""}`);
  const grid = el("div", "looks");
  const cIdx = ((Number(selectedColor) || 0) % 8 + 8) % 8;
  for (const l of LOOKS) {
    const meta = LOOK_META[l] || { label: l, tag: "" };
    const b = el("button", `look c${cIdx}`);
    b.type = "button";
    b.dataset.look = l;
    b.setAttribute("aria-pressed", String(selectedLook === l));
    b.setAttribute("aria-label", `Look: ${meta.label} (${l})`);
    b.title = `${meta.label} — ${meta.tag}`;
    b.innerHTML = `${figure(l)}<span class="look-name">${esc(meta.label)}</span>`;
    b.addEventListener("click", () => onPickLook(l, wrap));
    grid.append(b);
  }
  wrap.append(grid);
  if (onPickColor) {
    const sw = el("div", "color-row");
    sw.setAttribute("role", "group");
    sw.setAttribute("aria-label", "Robot chassis color");
    for (let ci = 0; ci < 8; ci++) {
      const btn = el("button", `c-dot c${ci}`);
      btn.type = "button";
      btn.dataset.color = String(ci);
      btn.setAttribute("aria-pressed", String(cIdx === ci));
      btn.setAttribute("aria-label", `Color: ${COLOR_NAMES[ci]}`);
      btn.title = COLOR_NAMES[ci];
      btn.addEventListener("click", () => onPickColor(ci, wrap));
      sw.append(btn);
    }
    wrap.append(sw);
  }
  return wrap;
}

// ---- Getting the data ----
const beforeCrew = window.onData;
window.onData = function (m) {
  if (beforeCrew) beforeCrew(m);
  if (m.what !== "crews") return;
  Crew.crews = Array.isArray(m.data) ? m.data : [];
  if (m.usual_model !== undefined) Crew.usualModel = m.usual_model;
  if (m.usual_rules) Crew.usual = m.usual_rules;
  else if (Crew.crews[0] && Crew.crews[0].usual_rules) Crew.usual = Crew.crews[0].usual_rules;
  if (!Crew.crews.some((c) => c.id === Crew.sel)) Crew.sel = Crew.crews.length ? Crew.crews[Crew.crews.length - 1].id : null;
  if (Crew.saving && m.ok !== undefined) {
    Crew.saving = false;
    if (m.ok) {
      Crew.mode = "floor";
      Crew.form = null;
      if (Crew.wantSel) {
        const made = Crew.crews.find((c) => c.name.toLowerCase() === Crew.wantSel);
        if (made) Crew.sel = made.id;
        Crew.wantSel = null;
      }
    } else if (Crew.open && Crew.mode === "form") {
      const saveBtn = $("crew")?.querySelector(".crew-form .foot .btn.primary");
      if (saveBtn) saveBtn.disabled = false;
    }
  }
  drawButton();
  if (Crew.open && Crew.mode === "floor") {
    drawFloor();
    if (Crew.sheetId && !$("modal").hidden) refreshRobotSheet(Crew.sheetId);
  }
};

function ask() {
  if (document.hidden || !S.boot || !(S.boot.ready || S.boot.signedIn)) return;
  post({ t: "q", what: "crews" });
}
function schedulePoll() {
  clearInterval(Crew.timer);
  const anyOn = Crew.crews.some((c) => c.on);
  const ms = Crew.open ? 2000 : anyOn ? 20000 : 60000;
  Crew.timer = setInterval(ask, ms);
}
function drawButton() {
  const b = $("open-crew");
  if (!b) return;
  const needs = Crew.crews.reduce((n, c) => n + (c.on ? needsCount(c) : 0), 0);
  const working = Crew.crews.some((c) => c.on);
  const html = needs ? `<span class="badge" title="Waiting for you">${needs}</span>` : working ? '<span class="live">working</span>' : "";
  const tail = b.querySelector(".tail");
  if (tail && tail.innerHTML !== html) tail.innerHTML = html;
  b.setAttribute("aria-pressed", String(Crew.open));
  if (!Crew.open) schedulePoll();
}

function tickElapsed() {
  if (!Crew.open || Crew.mode !== "floor" || document.hidden || !Crew.els) return;
  const c = current();
  if (!c) return;
  for (const r of c.robots) {
    if (r.state !== "working") continue;
    const refs = Crew.els.robots.get(r.id);
    if (!refs) continue;
    const took = Math.max(0, nowSecs() - (r.since || nowSecs()));
    const text = `Working · ${Math.floor(took / 60)}:${String(took % 60).padStart(2, "0")}`;
    if (refs.stateSpan.textContent !== text) refs.stateSpan.textContent = text;
  }
  // Periodically refresh relative timestamps on feed lines so "just now" ages cleanly.
  Crew.feedTick = (Crew.feedTick + 1) % 30;
  if (Crew.feedTick === 0 && c.feed && c.feed.length) {
    const times = $("crew-feed")?.querySelectorAll("time[data-at]");
    if (times) {
      for (const t of times) {
        const next = ago(Number(t.dataset.at));
        if (t.textContent !== next) t.textContent = next;
      }
    }
  }
}

function show(on) {
  if (on && window.channelsPage?.state?.open) window.channelsPage.show(false);
  if (on && window.marketplacePage?.state?.open) window.marketplacePage.show(false);
  Crew.open = on;
  Kept.set("crew", on);
  $("main").classList.toggle("crew-open", on);
  $("crew").hidden = !on;
  clearInterval(Crew.clock);
  schedulePoll();
  if (on) Crew.clock = setInterval(tickElapsed, 1000);
  drawButton();
  if (on) {
    Crew.lastItems = "";
    Crew.lastFeed = "";
    draw();
    ask();
  } else {
    closeCrewModelPicker(false);
    Crew.sheetId = null;
    $("input")?.focus();
  }
}

function draw() {
  closeCrewModelPicker(false);
  const box = $("crew");
  if (Crew.mode === "form") return drawForm(box);
  Crew.built = "";
  drawFloor();
}

// ---- Top bar (with responsive drawer toggle + per-crew needs badges) ----
function head(box) {
  const h = el("div", "crew-head");
  const inn = el("div", "crew-in");
  const left = el("div", "crew-head-left");
  const menu = iconBtn("btn small ghost mob-menu", ICON.menu, "");
  menu.title = "Open sidebar";
  menu.setAttribute("aria-label", "Open sidebar");
  menu.addEventListener("click", () => $("side-toggle")?.click());
  const back = iconBtn("btn small ghost back", ICON.back, "Conversation");
  back.title = "Back to the conversation";
  back.addEventListener("click", () => show(false));
  left.append(menu, back);

  const tabs = el("div", "crew-tabs");
  tabs.setAttribute("role", "tablist");
  syncTabs(tabs);

  const add = iconBtn("btn small new", ICON.plus, "New crew");
  add.addEventListener("click", () => {
    Crew.mode = "hello";
    draw();
  });
  inn.append(left, Crew.crews.length ? tabs : el("span"), Crew.crews.length ? add : el("span"));
  h.append(inn);
  box.append(h);
  return tabs;
}

function syncTabs(tabs) {
  if (!tabs) return;
  const sig = Crew.crews.map((c) => `${c.id}:${c.name}:${c.on ? 1 : 0}:${c.on ? needsCount(c) : 0}:${c.id === Crew.sel && Crew.mode !== "hello" ? 1 : 0}`).join("|");
  if (tabs.dataset.sig === sig) return;
  tabs.dataset.sig = sig;
  tabs.textContent = "";
  for (const c of Crew.crews) {
    const t = el("button");
    t.type = "button";
    t.dataset.crew = c.id;
    t.setAttribute("role", "tab");
    t.setAttribute("aria-selected", String(c.id === Crew.sel && Crew.mode !== "hello"));
    const n = c.on ? needsCount(c) : 0;
    t.innerHTML = `<i class="on-dot${c.on ? " on" : ""}"></i><span>${esc(c.name)}</span>${n ? `<em class="tab-n">${n}</em>` : ""}`;
    t.addEventListener("click", () => {
      Crew.sel = c.id;
      Crew.stage = null;
      Crew.openItem = null;
      Crew.editingItem = null;
      Crew.query = "";
      Crew.feedRobot = "";
      Crew.addingItem = false;
      Crew.editingBudget = false;
      Crew.mode = "floor";
      draw();
    });
    tabs.append(t);
  }
}

// ---- Inline quick budget editor ----
function openBudgetEditor(c) {
  const box = el("div", "budget-edit");
  const hadLimit = !!c.daily_usd;
  const p = el("p", "muted", "Set the crew's daily spending limit in USD (0 = no limit). Takes effect immediately without stopping the crew.");
  p.id = "crew-budget-hint";
  const input = el("input", "field");
  input.id = "crew-budget-input";
  input.type = "text";
  input.inputMode = "decimal";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.value = dailyLimitText(c.daily_usd);
  input.setAttribute("aria-label", "Daily spending limit in USD");
  input.setAttribute("aria-describedby", p.id);
  const err = el("p", "error-text budget-err");
  err.id = "crew-budget-err";
  err.setAttribute("role", "alert");
  err.hidden = true;
  // Taking the limit off is allowed, but said plainly before it is saved (WCAG 2.1 SC 3.3.4, NN/g heuristic #5).
  const warn = el("p", "budget-warn", "0 takes the limit off: nothing stops this crew's spending but you.");
  warn.id = "crew-budget-warn";
  warn.setAttribute("role", "status");
  const sync = () => {
    const got = parseDailyLimit(input.value);
    warn.hidden = !(hadLimit && got.ok && got.value === 0);
  };
  const clear = () => {
    if (input.hasAttribute("aria-invalid")) unflagCrewField(input, err, p.id);
    sync();
  };
  input.addEventListener("input", clear);
  // One field: Enter saves, as the Save limit button does (and is refused the same way).
  input.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || e.isComposing) return;
    e.preventDefault();
    $("modal-actions")?.querySelector(".btn.primary")?.click();
  });
  const presets = el("div", "budget-presets");
  for (const v of [0, 5, 10, 25, 50, 100]) {
    const b = el("button", "btn small ghost", v === 0 ? "Unlimited" : `$${v}/day`);
    b.type = "button";
    b.addEventListener("click", () => {
      input.value = String(v);
      clear();
      input.focus();
    });
    presets.append(b);
  }
  sync();
  box.append(p, input, err, warn, presets);
  // A wrong amount keeps the dialog open with the error under the field; nothing is sent.
  const check = () => {
    const got = parseDailyLimit(input.value);
    if (got.ok) return true;
    flagCrewField(input, err, got.error, p.id);
    input.focus();
    input.select();
    return false;
  };
  modalBox(`Daily limit · ${c.name}`, box, [
    ["Cancel", null],
    [
      "Save limit",
      () => {
        const got = parseDailyLimit(input.value);
        if (got.ok) sendDo("crew_pace", { crew: c.id, daily_limit: got.value });
      },
      "primary",
      check,
    ],
  ]);
  requestAnimationFrame(() => {
    input.focus();
    input.select();
  });
}

// ---- Floor view for one crew ----
function drawFloor() {
  const box = $("crew");
  const c = current();
  if (!c || Crew.mode === "hello") {
    if (Crew.built !== "hello") {
      box.textContent = "";
      head(box);
      hello(box);
      Crew.built = "hello";
      Crew.els = null;
    }
    return;
  }
  // Only rebuild the floor when this crew's id, robot IDs, or stage names change.
  // Look/color/name/other-crew updates patch in place so `.fig` DOM identity & scroll never break!
  const shape = `${c.id}|${c.robots.map((r) => r.id).join()}|${c.stages.map((s) => s.name).join()}`;
  if (Crew.built !== shape) {
    box.textContent = "";
    const tabsEl = head(box);
    const inn = el("div", "crew-in crew-page");
    const stat = (k, icon, label, more, click) =>
      `<div class="stat${click ? " clickable" : ""}" data-k="${k}"${click ? ' role="button" tabindex="0"' : ""}><span class="si">${icon}</span><span class="v"></span>${label ? `<span class="l">${label}</span>` : ""}${more || ""}</div>`;
    inn.innerHTML =
      `<div class="deck">` +
      `<div class="crew-title"><div class="who"><h1></h1><span class="crew-state"></span></div><div class="acts"></div></div>` +
      `<div class="mission-box"><p class="mission"></p><button class="more-btn" type="button" hidden></button></div>` +
      `<div class="crew-meta">${stat("work", ICON.robot, "at work", '<span class="pips"></span>')}${stat("board", ICON.board, "on the board", "", true)}${stat("you", ICON.bell, "waiting for you", "", true)}${stat("spend", ICON.coin, "used today", '<span class="bar"><i></i></span>', true)}${stat("folder", ICON.folder, "")}</div>` +
      `</div>` +
      `<div class="crew-needs" hidden></div>` +
      `<div class="floor">` +
      `<div class="floor-head"><b>The floor</b><span class="eq" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span class="note"></span><span class="floor-kpi"></span><span class="grow"></span><span class="hint">Click any robot to inspect its turn, swap its character, or switch models</span></div>` +
      `<div class="robots enter"></div>` +
      `<div class="belt"></div>` +
      `<div class="crew-orders"></div>` +
      `</div>` +
      `<div class="crew-cols">` +
      `<section class="crew-card board-card">` +
      `<header class="board-head">` +
      `<div class="board-head-top"><h3 id="crew-board-title">Board</h3><span class="muted" id="crew-board-sub"></span><span class="grow"></span><div class="board-tools" id="crew-board-tools"></div></div>` +
      `<div class="board-bar"><input id="crew-find" class="field board-find" type="search" placeholder="Filter items by title, key, field, or note…" aria-label="Filter board items"><button id="crew-clear-filter" type="button" class="btn small ghost" hidden>Show all</button><button id="crew-add-btn" type="button" class="btn small" title="Add an item directly to the board">+ Add item</button><button id="crew-clear-stage" type="button" class="btn small quiet" hidden title="Remove all unheld items from this stage">Clear stage</button></div>` +
      `<div class="item-add-form" id="crew-item-add" hidden></div>` +
      `</header>` +
      `<div class="items" id="crew-items"></div>` +
      `</section>` +
      `<section class="crew-card feed-card"><header class="feed-head"><h3>What happened</h3><div class="feed-filters" id="crew-feed-filters"></div></header><div class="feed-list" id="crew-feed"></div></section>` +
      `</div>`;
    box.append(inn);

    // Clickable deck stats
    const bindStat = (k, fn) => {
      const node = inn.querySelector(`.stat[data-k="${k}"]`);
      if (!node) return;
      node.addEventListener("click", fn);
      node.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          fn();
        }
      });
    };
    bindStat("board", () => {
      Crew.stage = null;
      Crew.lastItems = "";
      drawFloor();
      $("crew-items")?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    });
    bindStat("you", () => {
      Crew.stage = Crew.stage === "!needs" ? null : "!needs";
      Crew.lastItems = "";
      drawFloor();
      $("crew-items")?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    });
    bindStat("spend", () => {
      const cur = current();
      if (cur) openBudgetEditor(cur);
    });

    const findEl = inn.querySelector("#crew-find");
    findEl.value = Crew.query || "";
    findEl.addEventListener("input", () => {
      Crew.query = findEl.value;
      Crew.lastItems = "";
      drawItems(current());
    });
    inn.querySelector("#crew-clear-filter").addEventListener("click", () => {
      Crew.stage = null;
      Crew.query = "";
      findEl.value = "";
      Crew.lastItems = "";
      drawFloor();
    });
    inn.querySelector("#crew-add-btn").addEventListener("click", () => {
      Crew.addingItem = !Crew.addingItem;
      drawAddItemForm(current());
    });
    inn.querySelector("#crew-clear-stage").addEventListener("click", () => {
      const cur = current();
      if (!cur || !Crew.stage || Crew.stage === "!needs") return;
      const st = Crew.stage;
      confirmBox(`Clear "${st}"?`, `Remove all items currently waiting in "${st}" (items held by a working robot stay untouched).`, `Clear ${st}`, () => sendDo("crew_stage_clear", { crew: cur.id, stage: st }));
    });
    // A change that came while the user typed in one of the items' fields waited for them (see drawItems): it is
    // drawn as soon as focus leaves the field.
    inn.querySelector("#crew-items").addEventListener("focusout", () => {
      if (Crew.itemsLate) setTimeout(() => Crew.open && Crew.mode === "floor" && Crew.els && drawItems(current()), 0);
    });

    const robots = inn.querySelector(".robots");
    const robotRefs = new Map();
    c.robots.forEach((r, i) => {
      const cIdx = robotColorIdx(r, i);
      const b = el("div", `robot c${cIdx}`);
      // The card is a group named after the robot, not a button: a button's children are presentational
      // (WAI-ARIA 1.2), so the quick controls could not live inside one. Its open action is the real button on
      // the name, stretched over the whole card in CSS, and the quick controls follow it in the Tab order.
      b.setAttribute("role", "group");
      b.setAttribute("aria-label", r.name);
      b.dataset.id = r.id;
      b.dataset.look = r.look || "bot";
      b.innerHTML =
        `<span class="unit">${String(i + 1).padStart(2, "0")}</span>` +
        `<span class="figwrap">${figure(r.look)}<span class="sign"></span></span>` +
        `<button type="button" class="name"></button>` +
        `<div class="r-quick" role="group" aria-label="Quick controls">` +
        `<button type="button" class="rq-btn rq-now" title="Take a turn now" aria-label="Take a turn now">${ICON.bolt}</button>` +
        `<button type="button" class="rq-btn rq-pause" title="Pause or resume" aria-label="Pause or resume">${ICON.pause}</button>` +
        `<button type="button" class="rq-btn rq-look" title="Customize character" aria-label="Customize character">${ICON.sparkle}</button>` +
        `</div>` +
        `<span class="state"><i></i><span></span></span>` +
        `<span class="live-chip" hidden></span>` +
        `<span class="doing"></span>` +
        `<span class="route"></span>` +
        `<span class="model"></span>` +
        `<span class="tally"></span>`;

      // A click anywhere on the card still opens it (the figure and its badge sit above the stretched button);
      // Enter and Space come from the button itself. The keyboard goes to that button, so it is where focus
      // comes back to when the sheet closes, as it did when the whole card took focus.
      const open = b.querySelector(".name");
      b.addEventListener("click", (e) => {
        if (e.target.closest(".r-quick")) return;
        if (document.activeElement !== open) open.focus({ preventScroll: true });
        robotSheet(r.id);
      });
      b.querySelector(".rq-now").addEventListener("click", (e) => {
        e.stopPropagation();
        const cur = current();
        if (cur) sendDo("crew_robot_now", { crew: cur.id, robot: r.id });
      });
      b.querySelector(".rq-pause").addEventListener("click", (e) => {
        e.stopPropagation();
        const cur = current();
        const rob = cur?.robots.find((x) => x.id === r.id);
        if (cur && rob) sendDo("crew_robot_pause", { crew: cur.id, robot: r.id, paused: !rob.paused });
      });
      b.querySelector(".rq-look").addEventListener("click", (e) => {
        e.stopPropagation();
        robotSheet(r.id, true);
      });

      robots.append(b);
      robotRefs.set(r.id, {
        el: b,
        idx: i,
        figwrap: b.querySelector(".figwrap"),
        badge: b.querySelector(".sign"),
        pauseBtn: b.querySelector(".rq-pause"),
        nowBtn: b.querySelector(".rq-now"),
        name: b.querySelector(".name"),
        stateSpan: b.querySelector(".state span"),
        liveChip: b.querySelector(".live-chip"),
        doing: b.querySelector(".doing"),
        route: b.querySelector(".route"),
        model: b.querySelector(".model"),
        tally: b.querySelector(".tally"),
      });
    });

    const belt = inn.querySelector(".belt");
    const stageRefs = new Map();
    c.stages.forEach((s, i) => {
      if (i) belt.append(el("span", "link"));
      const k = el("button", "crate");
      k.type = "button";
      k.dataset.stage = s.name;
      k.innerHTML = '<span class="n"></span><span class="l"></span><span class="w"></span>';
      k.addEventListener("click", () => {
        Crew.stage = Crew.stage === s.name ? null : s.name;
        Crew.openItem = null;
        Crew.editingItem = null;
        Crew.lastItems = "";
        drawFloor();
      });
      belt.append(k);
      stageRefs.set(s.name, { el: k, n: k.querySelector(".n"), l: k.querySelector(".l"), w: k.querySelector(".w") });
    });

    const statEls = new Map();
    for (const st of inn.querySelectorAll(".stat[data-k]")) {
      statEls.set(st.dataset.k, { box: st, v: st.querySelector(".v"), l: st.querySelector(".l") });
    }

    // Build standing orders console once; patch only its pill list on poll to preserve input focus.
    const ordersHost = inn.querySelector(".crew-orders");
    const con = el("div", "console");
    const hd = el("div", "console-head");
    hd.append(el("h3", "", "Instructions for every robot"), el("span", "muted", "Added on top of each job. A robot that is working takes a new one in at its next step."));
    const ordersWidget = ordersBox(c, "", c.orders || [], "Tell every robot something", "");
    con.append(hd, ordersWidget);
    ordersHost.append(con);

    Crew.els = {
      tabs: tabsEl,
      title: inn.querySelector(".crew-title h1"),
      mission: inn.querySelector(".deck .mission"),
      more: inn.querySelector(".deck .more-btn"),
      missionBox: inn.querySelector(".mission-box"),
      acts: inn.querySelector(".crew-title .acts"),
      state: inn.querySelector(".crew-state"),
      deck: inn.querySelector(".deck"),
      stats: statEls,
      pips: inn.querySelector('.stat[data-k="work"] .pips'),
      spendBar: inn.querySelector('.stat[data-k="spend"] .bar'),
      floor: inn.querySelector(".floor"),
      floorNote: inn.querySelector(".floor-head .note"),
      floorKpi: inn.querySelector(".floor-head .floor-kpi"),
      orders: ordersHost,
      ordersWidget,
      needs: inn.querySelector(".crew-needs"),
      belt,
      robots: robotRefs,
      stages: stageRefs,
    };
    Crew.built = shape;
    Crew.lastItems = "";
    Crew.lastFeed = "";
    setTimeout(() => robots.classList.remove("enter"), 1500);
  }

  const E = Crew.els;
  syncTabs(E.tabs);

  if (E.title.textContent !== c.name) E.title.textContent = c.name;
  const mission = E.mission;
  const more = E.more;
  if (mission.textContent !== c.mission || !more.dataset.set) {
    mission.textContent = c.mission;
    more.dataset.set = "1";
    E.missionBox.hidden = !c.mission;
    const fit = () => {
      more.hidden = !mission.classList.contains("all") && mission.scrollHeight <= mission.clientHeight + 2;
      more.textContent = mission.classList.contains("all") ? "Show less" : "Show all of it";
    };
    more.onclick = () => {
      mission.classList.toggle("all");
      fit();
    };
    requestAnimationFrame(fit);
  }

  const acts = E.acts;
  const actsKey = `${c.on}|${c.nonstop}`;
  if (acts.dataset.key !== actsKey) {
    acts.dataset.key = actsKey;
    acts.textContent = "";
    const state = E.state;
    state.className = `crew-state${c.on ? " on" : ""}`;
    state.innerHTML = `<i></i>${c.on ? (c.nonstop ? "Working non-stop" : "Working") : "Off"}`;
    E.deck.classList.toggle("on", c.on);
    const go = iconBtn(`btn go ${c.on ? "halt" : "primary"}`, c.on ? ICON.stop : ICON.play, c.on ? "Stop the crew" : "Start the crew");
    go.addEventListener("click", () => sendDo(c.on ? "crew_stop" : "crew_start", { crew: c.id }));
    const pace = iconBtn("btn pace", ICON.loop, "Non-stop");
    pace.setAttribute("aria-pressed", String(!!c.nonstop));
    pace.title = c.nonstop ? "Non-stop is on: no rest between turns, no limit on turns. Click for the usual pace." : "Non-stop: no rest between turns, no limit on turns. Works while the crew runs.";
    pace.addEventListener("click", () => sendDo("crew_pace", { crew: c.id, nonstop: !c.nonstop }));
    const edit = iconBtn("btn only", ICON.edit, "Change");
    edit.title = "Change the crew: its mission, its board and its robots";
    edit.addEventListener("click", () => openForm(c));
    const rm = iconBtn("btn only quiet", ICON.trash, "Remove");
    rm.title = "Remove the crew";
    rm.addEventListener("click", () => confirmBox(`Remove ${c.name}?`, `The crew, its ${c.robots.length} robots and everything on its board are deleted. This cannot be undone.`, "Remove the crew", () => sendDo("crew_remove", { crew: c.id })));
    acts.append(go, pace, edit, rm);
  }

  const working = c.robots.filter((r) => r.state === "working").length;
  const totalHandled = c.robots.reduce((n, r) => n + (r.handled || 0), 0);
  const totalTurns = c.robots.reduce((n, r) => n + (r.turns || 0), 0);
  const waitingForYou = needsCount(c);
  const tell = (k, text) => {
    const v = E.stats.get(k).v;
    if (v.textContent === text) return;
    const had = v.textContent;
    v.textContent = text;
    if (had) pulseClass(v, "tick");
  };
  tell("work", `${working} of ${c.robots.length}`);
  const pips = E.pips;
  const pipKey = c.robots.map((r) => (r.state === "working" ? 1 : 0)).join("");
  if (pips.dataset.key !== pipKey) {
    pips.dataset.key = pipKey;
    pips.innerHTML = [...pipKey].map((x) => `<i${x === "1" ? ' class="on"' : ""}></i>`).join("");
  }
  tell("board", String(c.stages.reduce((n, s) => n + s.count, 0)));
  tell("you", String(waitingForYou));
  E.stats.get("you").box.classList.toggle("warn", waitingForYou > 0);
  tell("spend", c.daily_usd ? `${money(c.spent_today)} of ${money(c.daily_usd)}` : money(c.spent_today));
  // A crew with no limit says so where its spending is shown (NN/g heuristic #1), not only by a missing bar.
  const spendLabel = E.stats.get("spend").l;
  const spendWords = c.daily_usd ? "used today" : "used today · no limit";
  if (spendLabel && spendLabel.textContent !== spendWords) spendLabel.textContent = spendWords;
  E.stats.get("spend").box.title = "Click to adjust daily spending limit";
  const bar = E.spendBar;
  bar.hidden = !c.daily_usd;
  const used = c.daily_usd ? Math.min(100, (c.spent_today / c.daily_usd) * 100) : 0;
  bar.firstChild.style.width = `${used}%`;
  bar.classList.toggle("high", used >= 85);
  tell("folder", short(c.folder));
  E.stats.get("folder").box.title = `Works in ${c.folder}`;

  E.floor.classList.toggle("live", working > 0);
  const note = c.on ? (working ? "Live" : "Standing by") : "Powered down";
  if (E.floorNote.textContent !== note) E.floorNote.textContent = note;
  const kpi = totalTurns ? `${totalHandled} handled · ${totalTurns} turns` : "";
  if (E.floorKpi.textContent !== kpi) E.floorKpi.textContent = kpi;

  // Patch standing instructions list in place so typing in .crew-orders never loses focus!
  patchOrdersList(E.ordersWidget, c, "", c.orders || []);

  const needs = E.needs;
  const parts = [];
  if (c.needs.ok) parts.push(`${c.needs.ok} item${c.needs.ok === 1 ? "" : "s"} wait${c.needs.ok === 1 ? "s" : ""} for your OK`);
  if (c.needs.questions) parts.push(`${c.needs.questions} question${c.needs.questions === 1 ? "" : "s"} from the robots`);
  if (c.needs.stuck) {
    const names = c.needs.stuck_titles || [];
    parts.push(`${c.needs.stuck} stuck after 3 unfinished tries${names.length ? ` (${names.join(", ")}${c.needs.stuck > names.length ? ", and more" : ""})` : ""}`);
  }
  const needKey = parts.join();
  if (needs.dataset.key !== needKey) {
    needs.dataset.key = needKey;
    needs.hidden = !parts.length;
    needs.textContent = "";
    if (parts.length) {
      const bell = el("span", "bell");
      bell.innerHTML = ICON.bell;
      needs.append(bell, el("span", "what", `${parts.join(" · ")}.`));
      const look = el("button", "btn small", "Show them");
      look.type = "button";
      look.addEventListener("click", () => {
        Crew.stage = "!needs";
        Crew.lastItems = "";
        drawFloor();
        $("crew-items").scrollIntoView({ block: "nearest" });
      });
      needs.append(look);
      if (c.needs.ok) {
        const yes = el("button", "btn small primary", `Approve all ${c.needs.ok}`);
        yes.type = "button";
        yes.addEventListener("click", () => sendDo("crew_decide", { crew: c.id, yes: true, items: [] }));
        needs.append(yes);
      }
    }
  }

  for (const r of c.robots) {
    const refs = E.robots.get(r.id);
    if (!refs) continue;
    const b = refs.el;
    const cIdx = robotColorIdx(r, refs.idx);
    const cls = `robot c${cIdx} s-${r.state}`;
    if (b.className !== cls) {
      b.className = cls;
      if (b.dataset.was && b.dataset.was !== r.state) pulseClass(refs.figwrap, "flip");
      b.dataset.was = r.state;
    }
    // Live-swap just this robot's SVG if its character look changed!
    const wantLook = r.look || "bot";
    if (b.dataset.look !== wantLook) {
      b.dataset.look = wantLook;
      const oldSvg = refs.figwrap.querySelector("svg.fig");
      if (oldSvg) {
        const tmp = document.createElement("div");
        tmp.innerHTML = figure(wantLook);
        oldSvg.replaceWith(tmp.firstChild);
        pulseClass(refs.figwrap, "flip");
      }
    }
    if (refs.badge.dataset.state !== r.state) {
      refs.badge.dataset.state = r.state;
      refs.badge.innerHTML = sign(r.state);
    }
    // Sync inline quick pause/resume & run-now buttons
    const pauseIcon = r.paused ? ICON.play : ICON.pause;
    if (refs.pauseBtn.dataset.p !== String(!!r.paused)) {
      refs.pauseBtn.dataset.p = String(!!r.paused);
      refs.pauseBtn.innerHTML = pauseIcon;
      refs.pauseBtn.title = r.paused ? `Resume ${r.name}` : `Pause ${r.name}`;
      refs.pauseBtn.setAttribute("aria-label", refs.pauseBtn.title);
    }
    refs.nowBtn.disabled = r.state === "working";
    refs.nowBtn.title = r.state === "working" ? `${r.name} is working now` : `Run ${r.name} right away`;

    const set = (node, text) => {
      if (node.textContent !== text) node.textContent = text;
    };
    set(refs.name, r.name);
    // Names follow a rename in place (the floor is not rebuilt for one). They hold the robot's name only,
    // never the ticking timer or the step, so a screen reader is not read a name that changes every second.
    if (b.getAttribute("aria-label") !== r.name) b.setAttribute("aria-label", r.name);
    const openLabel = `${r.name} — open details`;
    if (refs.name.getAttribute("aria-label") !== openLabel) refs.name.setAttribute("aria-label", openLabel);
    const took = Math.max(0, nowSecs() - (r.since || nowSecs()));
    set(
      refs.stateSpan,
      r.state === "working"
        ? `Working · ${Math.floor(took / 60)}:${String(took % 60).padStart(2, "0")}`
        : r.state === "resting" && r.next_in != null
          ? `Resting · next turn in ${mins(r.next_in)}`
          : STATE_WORD[r.state] || r.state
    );
    // Live tool/step pill shown when working with active tool telemetry
    const liveParts = [];
    if (r.state === "working") {
      if (r.live_steps > 0) liveParts.push(`STEP ${r.live_steps}`);
      if (r.live_tool) liveParts.push(r.live_tool);
    }
    const chipText = liveParts.join(" · ");
    refs.liveChip.hidden = !chipText;
    if (chipText) set(refs.liveChip, chipText);

    const doingText =
      r.state === "working"
        ? r.doing && r.step && r.doing !== r.step
          ? `${r.doing} — ${r.step}`
          : r.doing || r.step || "Starting"
        : r.trouble || (r.last_result ? r.last_result.split("\n")[0] : r.turns ? "" : "Has not taken a turn yet");
    set(refs.doing, doingText);

    const routeHtml = `${r.takes ? `<b>${esc(r.takes)}</b>` : '<b class="src">new</b>'} → <b>${r.gives.map(esc).join("</b> or <b>")}</b>`;
    if (refs.route.innerHTML !== routeHtml) refs.route.innerHTML = routeHtml;

    const tallyExtra = r.streak >= 2 ? ` · ${r.streak} streak` : r.last_duration > 0 ? ` · ${fmtDur(r.last_duration)}` : "";
    set(refs.tally, `${r.turns} turn${r.turns === 1 ? "" : "s"} · ${r.handled} item${r.handled === 1 ? "" : "s"}${tallyExtra}`);

    set(refs.model, r.model ? modelName(r.model) : usualName() || "Usual model");
    refs.model.classList.toggle("own", !!r.model);
    const rmInfo = r.model ? modelInfo(r.model) : null;
    const rmSrc = rmInfo && rmInfo.subscription ? ` (${rmInfo.subscription})` : rmInfo && rmInfo.local ? " (local)" : "";
    const mdlTitle = r.model ? `${r.name} works with ${modelName(r.model)}${rmSrc}. Open it to change that.` : `${r.name} works with your usual model. Open it to give it one of its own.`;
    if (refs.model.title !== mdlTitle) refs.model.title = mdlTitle;
    const btnTitle = `${r.name}: open to see its job, customize character, change model, or read its notebook`;
    if (b.title !== btnTitle) b.title = btnTitle;
  }

  E.belt.classList.toggle("running", working > 0);
  for (const s of c.stages) {
    const refs = E.stages.get(s.name);
    if (!refs) continue;
    const k = refs.el;
    const key = `${c.id}/${s.name}`;
    if (Crew.counts[key] !== undefined && Crew.counts[key] !== s.count) pulseClass(k, "bump");
    Crew.counts[key] = s.count;
    const nStr = String(s.count);
    if (refs.n.textContent !== nStr) refs.n.textContent = nStr;
    if (refs.l.textContent !== s.name) refs.l.textContent = s.name;
    const wStr = s.waiting ? `${s.waiting} need${s.waiting === 1 ? "s" : ""} your OK` : s.needs_ok ? "needs your OK" : "";
    if (refs.w.textContent !== wStr) refs.w.textContent = wStr;
    k.setAttribute("aria-pressed", String(Crew.stage === s.name));
    k.classList.toggle("has", s.count > 0);
    k.classList.toggle("asks", s.waiting > 0);
    const stTitle = s.about || `Show what is in ${s.name}`;
    if (k.title !== stTitle) k.title = stTitle;
  }
  drawItems(c);
}

function drawAddItemForm(c, presetStage) {
  const wrap = $("crew-item-add");
  if (!wrap) return;
  wrap.hidden = !Crew.addingItem || !c;
  if (wrap.hidden) return;
  const wantStage = presetStage || (Crew.stage && Crew.stage !== "!needs" ? Crew.stage : "");
  if (wrap.dataset.crew === c.id && wrap.childElementCount) {
    const sel = wrap.querySelector("select");
    if (sel && wantStage && [...sel.options].some((o) => o.value === wantStage)) sel.value = wantStage;
    wrap.querySelector("input")?.focus();
    return;
  }
  wrap.dataset.crew = c.id;
  wrap.textContent = "";
  const title = el("input", "field");
  title.placeholder = "Item title (required)";
  title.setAttribute("aria-label", "Item title");
  const key = el("input", "field");
  key.placeholder = "Unique key (optional, e.g. URL or path)";
  key.setAttribute("aria-label", "Item unique key");
  const stage = el("select", "field");
  stage.setAttribute("aria-label", "Stage");
  for (const s of c.stages) {
    const o = el("option", "", s.name);
    o.value = s.name;
    stage.append(o);
  }
  if (wantStage && c.stages.some((s) => s.name === wantStage)) stage.value = wantStage;
  const note = el("input", "field");
  note.placeholder = "Note for the robots (optional)";
  note.setAttribute("aria-label", "Item note");
  const submit = el("button", "btn small primary", "Add");
  submit.type = "button";
  const cancel = el("button", "btn small ghost", "Cancel");
  cancel.type = "button";
  const go = () => {
    const t = title.value.trim();
    if (!t) return title.focus();
    const k = key.value.trim() || t.toLowerCase().replace(/\s+/g, "-").slice(0, 60) + "-" + Date.now().toString(36);
    sendDo("crew_item_add", { crew: c.id, title: t, key: k, stage: stage.value, note: note.value.trim(), fields: {} });
    title.value = "";
    key.value = "";
    note.value = "";
    Crew.addingItem = false;
    wrap.hidden = true;
  };
  submit.addEventListener("click", go);
  cancel.addEventListener("click", () => {
    Crew.addingItem = false;
    wrap.hidden = true;
  });
  title.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      go();
    }
  });
  const row1 = el("div", "item-add-row");
  row1.append(title, stage);
  const row2 = el("div", "item-add-row");
  row2.append(key, note, cancel, submit);
  wrap.append(row1, row2);
  title.focus();
}

function buildItemMore(c, i, waits, fresh) {
  const more = el("div", fresh ? "more fresh" : "more");
  const dl = el("dl");
  for (const [k, v] of Object.entries(i.fields || {})) {
    dl.append(el("dt", "", k), el("dd", "", v));
  }
  const changed = el("dd", "", `${i.by} · changed ${ago(i.updated)}`);
  changed.dataset.changed = "";
  dl.append(el("dt", "", "stage"), el("dd", "", i.stage), el("dt", "", "added by"), changed);
  more.append(dl);

  if (i.question) more.append(el("div", "ask", `A robot asks: ${i.question}`));
  if (i.stuck) more.append(el("div", "ask", "Set aside as stuck: robots took this item 3 times and did not finish it, so they leave it alone now. Try it again, move it, or remove it from the board."));
  if (i.ok === false) more.append(el("div", "ask bad", "Declined earlier. Click Retry to put it back for approval, or move it to another stage."));

  if (i.notes && i.notes.length) {
    const notes = el("div", "notes");
    for (const n of i.notes) {
      const p = el("p");
      p.innerHTML = `<b>${esc(n.by)}</b> ${esc(n.text)}`;
      notes.append(p);
    }
    more.append(notes);
  }

  // Inline item editor when active
  if (Crew.editingItem === i.n) {
    const ef = el("div", "item-edit-box");
    // data-edit names each field, so a redraw finds it again (focus, and words the user typed: see keepTyped).
    // The title is its default value, so a title the user changed can be told from one they did not.
    const tIn = el("input", "field");
    tIn.defaultValue = i.title || "";
    tIn.placeholder = "Item title";
    tIn.setAttribute("aria-label", "Edit title");
    tIn.dataset.edit = "title";
    const nIn = el("input", "field");
    nIn.placeholder = "Add a note for the robots (optional)";
    nIn.setAttribute("aria-label", "Add note");
    nIn.dataset.edit = "note";
    const fKey = el("input", "field");
    fKey.placeholder = "Field name (optional)";
    fKey.setAttribute("aria-label", "Field name");
    fKey.dataset.edit = "field";
    const fVal = el("input", "field");
    fVal.placeholder = "Field value (blank removes key)";
    fVal.setAttribute("aria-label", "Field value");
    fVal.dataset.edit = "value";
    const saveEd = el("button", "btn small primary", "Save");
    saveEd.type = "button";
    saveEd.dataset.act = "save";
    const cancelEd = el("button", "btn small ghost", "Cancel");
    cancelEd.type = "button";
    cancelEd.dataset.act = "cancel";
    const commit = () => {
      const title = tIn.value.trim();
      if (!title) return tIn.focus();
      const payload = { crew: c.id, item: i.n, title, note: nIn.value.trim() };
      const fk = fKey.value.trim();
      if (fk) payload.fields = { [fk]: fVal.value.trim() };
      sendDo("crew_item_edit", payload);
      closeItemEdit(i.n);
    };
    saveEd.addEventListener("click", commit);
    cancelEd.addEventListener("click", () => closeItemEdit(i.n));
    tIn.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        commit();
      }
    });
    const r1 = el("div", "item-add-row");
    r1.append(tIn);
    const r2 = el("div", "item-add-row");
    r2.append(fKey, fVal);
    const r3 = el("div", "item-add-row");
    r3.append(nIn, cancelEd, saveEd);
    ef.append(r1, r2, r3);
    more.append(ef);
  }

  const acts = el("div", "row-acts");
  // data-act names each control, so when a redraw replaces the panel, focus finds the same one again.
  const small = (label, fn, cls, act) => {
    const x = el("button", `btn small ${cls || ""}`, label);
    x.type = "button";
    x.dataset.act = act;
    x.addEventListener("click", fn);
    acts.append(x);
    return x;
  };
  if (waits(i)) {
    small("Approve", () => sendDo("crew_decide", { crew: c.id, yes: true, items: [i.n] }), "primary", "approve");
    small("Decline", () => sendDo("crew_decide", { crew: c.id, yes: false, items: [i.n] }), "", "decline");
  }
  if (i.question) {
    const input = el("input", "field");
    input.placeholder = "Your answer for the robot";
    input.setAttribute("aria-label", "Your answer for the robot");
    input.dataset.edit = "answer";
    const send = () => {
      const val = input.value;
      // Focus leaves the field for the item's own button, not for the page, so the answered question can be
      // drawn away (a field with focus holds redraws back).
      const own = more.parentElement?.firstElementChild;
      if (own) own.focus();
      else input.blur();
      sendDo("crew_answer", { crew: c.id, item: i.n, text: val });
    };
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        send();
      }
    });
    acts.append(input);
    small("Send the answer", send, "primary", "answer");
  } else if (i.stuck) {
    small("Try it again", () => sendDo("crew_item_retry", { crew: c.id, item: i.n }), "primary", "retry");
  } else if (i.ok === false) {
    small("Retry", () => sendDo("crew_item_retry", { crew: c.id, item: i.n }), "primary", "retry");
  }

  // Stage move dropdown
  if (c.stages.length > 1) {
    const mvWrap = el("span", "move-wrap");
    const sel = el("select", "field move-sel");
    sel.setAttribute("aria-label", "Move item to stage");
    sel.dataset.act = "move";
    for (const st of c.stages) {
      const o = el("option", "", `Move → ${st.name}`);
      o.value = st.name;
      o.selected = st.name === i.stage;
      sel.append(o);
    }
    sel.addEventListener("change", () => {
      if (sel.value && sel.value !== i.stage) {
        sendDo("crew_item_move", { crew: c.id, item: i.n, to: sel.value });
      }
    });
    mvWrap.append(sel);
    acts.append(mvWrap);
  }

  small(Crew.editingItem === i.n ? "Close edit" : "Edit", () => {
    Crew.editingItem = Crew.editingItem === i.n ? null : i.n;
    Crew.lastItems = "";
    // The editor opens with focus on its title, and when it closes focus comes back to Edit.
    drawItems(current(), true, { n: i.n, sel: Crew.editingItem === i.n ? '[data-edit="title"]' : '[data-act="edit"]' });
  }, "ghost", "edit");
  small("Remove from the board", () => sendDo("crew_item_remove", { crew: c.id, item: i.n }), "quiet", "remove");
  more.append(acts);
  return more;
}

// ---- The board's items: patched in place, never rebuilt from under the user's focus ----
// WCAG 2.1 SC 2.4.3 and 3.2.2, WAI-ARIA APG Disclosure: opening an item, or a robot's update to the board, must
// not take away the control the user is on. Every item is one element keyed by its number (data-n), made once and
// patched after that: its button stays, aria-expanded changes on it, and its details are added or taken away
// beside it. Only another crew or the other view (List, Kanban) starts the items over.

/** The control `want.sel` (its data-act or data-edit) of item `want.n`, once the board is drawn. */
const itemControl = (want) => (want ? $("crew-items")?.querySelector(`.item[data-n="${want.n}"] ${want.sel}`) : null);

/** Closes item n's inline editor at once, even from inside one of its fields, and focus goes back to its Edit. */
function closeItemEdit(n) {
  Crew.editingItem = null;
  Crew.lastItems = "";
  drawItems(current(), true, { n, sel: '[data-act="edit"]' });
}

/** Lays `wanted` into `parent` in this order and takes every other child out. A node already in its place is left
 * alone, and the one that holds focus never moves (the others move around it), so it keeps focus. */
function syncChildren(parent, wanted) {
  const keep = new Set(wanted);
  for (const n of [...parent.children]) if (!keep.has(n)) n.remove();
  const lay = (from, to, ref) => {
    for (let k = from; k < to; k++) {
      if (wanted[k] === ref) ref = ref.nextElementSibling;
      else parent.insertBefore(wanted[k], ref);
    }
  };
  const focus = document.activeElement;
  const pin = wanted.findIndex((n) => n.parentNode === parent && n.contains(focus));
  if (pin < 0) return lay(0, wanted.length, parent.firstElementChild);
  lay(0, pin, parent.firstElementChild);
  lay(pin + 1, wanted.length, wanted[pin].nextElementSibling);
}

/** Where focus is among the board's items, so it can be found again if a redraw took its control away. */
function itemsFocus(items) {
  const a = document.activeElement;
  if (!a || !items.contains(a)) return null;
  const row = a.closest(".item[data-n]");
  const hook = ["act", "edit", "kact"].find((k) => a.dataset[k]);
  return {
    node: a,
    n: row ? row.dataset.n : null,
    sel: hook ? `[data-${hook}="${a.dataset[hook]}"]` : "",
    // Its place in its list, or in its own Kanban column.
    at: row ? [...row.parentElement.children].filter((x) => x.matches(".item[data-n]")).indexOf(row) : -1,
    stage: a.closest(".k-col")?.dataset.stage ?? null,
  };
}

/** After a redraw, focus is where it was. If its control is gone it goes to the nearest one left: the same control
 * of the same item, the item's own button, the item now in its place (in the same Kanban column), that column's
 * "+", and last the board's filter. */
function itemsRefocus(items, was) {
  if (!was || document.activeElement === was.node) return;
  const row = was.n != null ? items.querySelector(`.item[data-n="${was.n}"]`) : null;
  const col = was.stage != null ? [...items.querySelectorAll(".k-col")].find((k) => k.dataset.stage === was.stage) : null;
  const rows = (col || items).querySelectorAll(".item[data-n]");
  const near = was.at >= 0 && rows.length ? rows[Math.min(was.at, rows.length - 1)] : null;
  const to =
    (was.node.isConnected && items.contains(was.node) && was.node) ||
    (was.sel && (was.n != null ? row : col)?.querySelector(was.sel)) ||
    row?.firstElementChild ||
    near?.firstElementChild ||
    col?.querySelector('[data-kact="add"]') ||
    $("crew-find");
  to?.focus({ preventScroll: true });
}

/** A field the user typed in keeps their words when the open item is drawn again under it. */
function keepTyped(old, next) {
  for (const f of old.querySelectorAll("input[data-edit]")) {
    if (f.value === f.defaultValue) continue;
    const twin = next.querySelector(`input[data-edit="${f.dataset.edit}"]`);
    if (twin) twin.value = f.value;
  }
}

/** One item of the board, as a List row or a Kanban card: made the first time, patched after that. */
function itemRow(have, c, i, waits, kanban, justOpened) {
  let row = have.get(String(i.n));
  if (!row) {
    row = el("div", kanban ? "item k-card" : "item");
    row.dataset.n = String(i.n);
    const b = el("button", kanban ? "k-btn" : "");
    b.type = "button";
    b.addEventListener("click", () => {
      Crew.openItem = Crew.openItem === i.n ? null : i.n;
      Crew._justOpenedItem = Crew.openItem;
      Crew.editingItem = null;
      Crew.lastItems = "";
      drawItems(current());
    });
    row.append(b);
  }
  const b = row.firstElementChild;
  const open = Crew.openItem === i.n;
  if (kanban) row.classList.toggle("open", open);
  if (b.getAttribute("aria-expanded") !== String(open)) b.setAttribute("aria-expanded", String(open));
  const tag = i.question ? ["needs you", "warn"] : i.stuck ? ["stuck", "bad"] : waits(i) ? ["needs your OK", "warn"] : i.ok === false ? ["declined", "bad"] : i.held ? [`with ${i.held}`, "ok"] : kanban ? null : [i.stage, ""];
  const html = `<span class="t">${esc(i.title)}</span><span class="k">${esc(i.key)}</span>${tag ? `<span class="tag ${tag[1]}">${esc(tag[0])}</span>` : ""}`;
  if (b._html !== html) {
    b._html = html;
    b.innerHTML = html;
  }
  const had = row.querySelector(":scope > .more");
  if (!open) {
    had?.remove();
    return row;
  }
  // The details are drawn again only when something they show has changed.
  const sig = JSON.stringify([i.title, i.stage, i.fields, i.by, i.updated, i.notes, i.question, i.stuck, i.ok, !!waits(i), Crew.editingItem === i.n, c.stages.map((s) => s.name)]);
  if (!had || had._sig !== sig) {
    const more = buildItemMore(c, i, waits, justOpened === i.n);
    more._sig = sig;
    if (had) {
      keepTyped(had, more);
      had.replaceWith(more);
    } else row.append(more);
  } else {
    // "changed … ago" moves on with the clock on every redraw, as when each redraw made the details again.
    const when = had.querySelector("dd[data-changed]");
    const text = `${i.by} · changed ${ago(i.updated)}`;
    if (when && when.textContent !== text) when.textContent = text;
  }
  return row;
}

/** One Kanban column, made once per stage; drawItems patches its count, its OK button and its cards. */
function kanbanCol(st) {
  const col = el("div", "k-col");
  col.dataset.stage = st.name;
  const kh = el("div", "k-head");
  const kActs = el("div", "k-acts");
  const addHere = el("button", "k-mini", "+");
  addHere.type = "button";
  addHere.dataset.kact = "add";
  addHere.title = `Add item to ${st.name}`;
  addHere.addEventListener("click", () => {
    Crew.addingItem = true;
    drawAddItemForm(current(), st.name);
  });
  kActs.append(addHere);
  kh.append(el("span", "k-name", st.name), el("span", "k-cnt"), kActs);
  const body = el("div", "k-cards");
  body.dataset.stage = st.name;
  col.append(kh, body);
  return col;
}

/** Draws the board's items and the feed. `force` draws even while the user is in one of the items' fields (their
 * own Save, Cancel or Esc in the editor); `want` ({ n, sel }) is the control the user's own action moves focus to. */
function drawItems(c, force, want) {
  if (!c) return;
  const special = Crew.stage === "!needs";
  const q = (Crew.query || "").trim().toLowerCase();
  const waits = (i) => i.ok === null && c.stages.find((s) => s.name === i.stage)?.needs_ok;
  const stageList = c.items.filter((i) => (special ? waits(i) || i.question || i.stuck : !Crew.stage || i.stage === Crew.stage));
  const list = q
    ? stageList.filter(
        (i) =>
          (i.title || "").toLowerCase().includes(q) ||
          (i.key || "").toLowerCase().includes(q) ||
          (i.stage || "").toLowerCase().includes(q) ||
          (i.notes || []).some((n) => (n.text || "").toLowerCase().includes(q)) ||
          Object.values(i.fields || {}).some((v) => String(v).toLowerCase().includes(q))
      )
    : stageList;
  const there = q ? list.length : Math.max(list.length, special ? needsCount(c) : c.stages.find((s) => s.name === Crew.stage)?.count || 0);

  const clearFilter = $("crew-clear-filter");
  if (clearFilter) clearFilter.hidden = !Crew.stage && !q;
  const clearStage = $("crew-clear-stage");
  if (clearStage) {
    const stObj = !special && Crew.stage ? c.stages.find((s) => s.name === Crew.stage) : null;
    clearStage.hidden = !(stObj && stObj.count > 0);
  }

  // Board tools: List / Kanban view switcher + stage-scoped Approve all. Made once and patched (data-tool), so the
  // List or Kanban button just pressed keeps focus.
  const tools = $("crew-board-tools");
  const curStageObj = !special && Crew.stage ? c.stages.find((s) => s.name === Crew.stage) : null;
  const toolsKey = `${Crew.view}|${curStageObj ? curStageObj.name + ":" + curStageObj.waiting : ""}`;
  if (tools && tools.dataset.key !== toolsKey) {
    tools.dataset.key = toolsKey;
    let seg = tools.querySelector(".view-seg");
    if (!seg) {
      seg = el("div", "view-seg");
      seg.setAttribute("role", "group");
      seg.setAttribute("aria-label", "Board view");
      const bList = iconBtn("seg-btn", ICON.list, "List");
      bList.dataset.tool = "list";
      bList.addEventListener("click", () => {
        Crew.view = "list";
        Crew.lastItems = "";
        drawItems(current());
      });
      const bKan = iconBtn("seg-btn", ICON.board, "Kanban");
      bKan.dataset.tool = "kanban";
      bKan.addEventListener("click", () => {
        Crew.view = "kanban";
        Crew.stage = null;
        Crew.lastItems = "";
        drawFloor();
      });
      seg.append(bList, bKan);
      tools.append(seg);
    }
    seg.querySelector('[data-tool="list"]').setAttribute("aria-pressed", String(Crew.view !== "kanban"));
    seg.querySelector('[data-tool="kanban"]').setAttribute("aria-pressed", String(Crew.view === "kanban"));
    let ap = tools.querySelector('[data-tool="approve"]');
    if (curStageObj && curStageObj.waiting > 0) {
      if (!ap) {
        ap = iconBtn("btn small primary", ICON.check, "");
        ap.dataset.tool = "approve";
        ap.addEventListener("click", () => {
          const cur = current();
          if (cur) sendDo("crew_approve_all", { crew: cur.id, stage: ap.dataset.stage, yes: true });
        });
        tools.prepend(ap);
      }
      ap.dataset.stage = curStageObj.name;
      ap.querySelector("span").textContent = `Approve ${curStageObj.waiting}`;
      ap.title = `Approve all ${curStageObj.waiting} waiting items in ${curStageObj.name}`;
    } else if (ap) {
      // Nothing is left to approve: focus on it goes to the view button that is on, not to the page.
      const had = document.activeElement === ap;
      ap.remove();
      if (had) seg.querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
    }
  }

  const listKey = list.map((i) => `${i.n}:${i.stage}:${i.title}:${i.key}:${i.ok}:${i.held || ""}:${i.stuck ? 1 : 0}:${i.question || ""}:${i.updated}:${(i.notes || []).length}:${i.fields ? Object.keys(i.fields).length : 0}`).join("|");
  const itemsSig = `${c.id}|${Crew.view}|${Crew.stage || ""}|${q}|${Crew.openItem ?? ""}|${Crew.editingItem ?? ""}|${there}|${c.stages.map((s) => `${s.name}:${s.count}:${s.waiting}`).join(",")}|${listKey}`;
  const items = $("crew-items");
  const typingInItems = items && document.activeElement && items.contains(document.activeElement) && /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName);
  // A change that comes while the user types in one of the items' fields waits, and is drawn when focus leaves
  // the field (the focusout listener in drawFloor). Their own Save, Cancel or Esc in the editor passes `force`.
  Crew.itemsLate = itemsSig !== Crew.lastItems && typingInItems && !force;
  if (itemsSig !== Crew.lastItems && (force || !typingInItems)) {
    Crew.lastItems = itemsSig;
    const justOpened = Crew._justOpenedItem;
    Crew._justOpenedItem = null;
    $("crew-board-title").textContent = special ? "Waiting for you" : Crew.stage ? Crew.stage : "Board";
    $("crew-board-sub").textContent = q
      ? `${list.length} match${list.length === 1 ? "" : "es"}`
      : Crew.view === "kanban"
        ? `${c.stages.length} stages · click any card to inspect or move`
        : !special && !Crew.stage
          ? "newest first · pick a stage above to filter"
          : list.length < there
            ? `the newest ${list.length.toLocaleString()} of ${there.toLocaleString()}`
            : `${there} item${there === 1 ? "" : "s"}`;

    const top = items.scrollTop;
    const leftScroll = items.scrollLeft;
    // Each Kanban column scrolls on its own: like the board above, it stays where the user left it on a redraw.
    const colTops = new Map([...items.querySelectorAll(".k-cards")].map((k) => [k.dataset.stage, k.scrollTop]));
    const isKanban = Crew.view === "kanban" && !special;
    items.classList.toggle("kanban-mode", isKanban);
    items.closest(".crew-cols")?.classList.toggle("kanban-wide", isKanban);
    const was = itemsFocus(items);
    const mode = isKanban ? "kanban" : "list";
    if (items.dataset.mode !== mode || items.dataset.crew !== c.id) {
      items.textContent = "";
      items.dataset.mode = mode;
      items.dataset.crew = c.id;
    }
    const have = new Map([...items.querySelectorAll(".item[data-n]")].map((r) => [r.dataset.n, r]));

    if (isKanban) {
      const board = items.querySelector(":scope > .kanban") || el("div", "kanban");
      const cols = [];
      for (const st of c.stages) {
        const col = [...board.children].find((k) => k.dataset.stage === st.name) || kanbanCol(st);
        col.classList.toggle("asks", st.waiting > 0);
        const cnt = col.querySelector(".k-cnt");
        if (cnt.textContent !== String(st.count)) cnt.textContent = String(st.count);
        const kActs = col.querySelector(".k-acts");
        let okAll = kActs.querySelector('[data-kact="ok"]');
        if (st.waiting > 0) {
          if (!okAll) {
            okAll = el("button", "k-mini ok");
            okAll.type = "button";
            okAll.dataset.kact = "ok";
            okAll.addEventListener("click", () => sendDo("crew_approve_all", { crew: c.id, stage: st.name, yes: true }));
            kActs.prepend(okAll);
          }
          if (okAll.textContent !== `OK ${st.waiting}`) okAll.textContent = `OK ${st.waiting}`;
          okAll.title = `Approve all ${st.waiting} waiting in ${st.name}`;
        } else okAll?.remove();

        const cards = list.filter((i) => i.stage === st.name).map((i) => itemRow(have, c, i, waits, true, justOpened));
        const body = col.querySelector(".k-cards");
        if (!cards.length) {
          const none = body.querySelector(":scope > .k-empty") || el("div", "k-empty");
          if (none.textContent !== (q ? "No matches" : "Empty")) none.textContent = q ? "No matches" : "Empty";
          cards.push(none);
        }
        syncChildren(body, cards);
        cols.push(col);
      }
      syncChildren(board, cols);
      syncChildren(items, [board]);
    } else {
      const rows = list.map((i) => itemRow(have, c, i, waits, false, justOpened));
      if (!rows.length) {
        const none = items.querySelector(":scope > .crew-empty") || el("div", "crew-empty");
        const text = q ? `No items match "${Crew.query.trim()}".` : special ? "Nothing is waiting for you." : Crew.stage ? `Nothing in ${Crew.stage}.` : c.on ? "Nothing on the board yet. The robots are on it." : "Nothing on the board yet. Start the crew and the robots fill it.";
        if (none.textContent !== text) none.textContent = text;
        rows.push(none);
      }
      syncChildren(items, rows);
    }
    // Focus stays where it was, unless the user's own action sends it on (below, once the scroll is restored, so
    // the browser can bring that control into view): then it moves once, straight there.
    if (!itemControl(want)) itemsRefocus(items, was);
    items.scrollTop = top;
    items.scrollLeft = leftScroll;
    if (isKanban) {
      for (const k of items.querySelectorAll(".k-cards")) k.scrollTop = colTops.get(k.dataset.stage) || 0;
      // A card just opened grows past its column's edge: bring it into view inside that column only (the
      // nearest way, as scrollIntoView does, but without moving the page or the board).
      const opened = justOpened != null ? items.querySelector(".k-card.open") : null;
      if (opened) {
        const box = opened.parentElement;
        const pad = parseFloat(getComputedStyle(box).paddingTop) || 0;
        const view = box.getBoundingClientRect().top + box.clientTop;
        const above = opened.getBoundingClientRect().top - (view + pad);
        const below = opened.getBoundingClientRect().bottom - (view + box.clientHeight - pad);
        if (above < 0) box.scrollTop += above;
        else if (below > 0) box.scrollTop += Math.min(below, above);
      }
    }
  }
  const asked = itemControl(want);
  if (asked && document.activeElement !== asked) asked.focus();

  // Feed robot filter pills
  const ff = $("crew-feed-filters");
  const ffKey = `${c.id}|${c.robots.map((r) => r.name).join()}|${Crew.feedRobot}`;
  if (ff && ff.dataset.key !== ffKey) {
    ff.dataset.key = ffKey;
    ff.textContent = "";
    if (c.robots.length > 1) {
      for (const name of ["", ...c.robots.map((r) => r.name)]) {
        const b = el("button", "f-pill", name || "All");
        b.type = "button";
        b.setAttribute("aria-pressed", String(Crew.feedRobot === name));
        b.addEventListener("click", () => {
          Crew.feedRobot = name;
          Crew.lastFeed = "";
          drawItems(current());
        });
        ff.append(b);
      }
    }
  }

  const visibleFeed = Crew.feedRobot ? c.feed.filter((f) => f.robot === Crew.feedRobot) : c.feed;
  const feedSig = JSON.stringify([c.id, Crew.feedRobot, visibleFeed.length, visibleFeed.length ? visibleFeed[0].at + "|" + visibleFeed[0].text : ""]);
  if (feedSig !== Crew.lastFeed) {
    Crew.lastFeed = feedSig;
    const feed = $("crew-feed");
    const keepFeedTop = feed.scrollTop;
    feed.textContent = "";
    if (!visibleFeed.length) feed.append(el("div", "crew-empty", Crew.feedRobot ? `No activity from ${Crew.feedRobot} yet.` : "Nothing yet."));
    Crew.fed = Crew.fed || {};
    const seen = Crew.fed[c.id];
    const now = new Set();
    const frag = document.createDocumentFragment();
    for (const f of visibleFeed) {
      const key = `${f.at}|${f.robot || ""}|${f.text}`;
      now.add(key);
      const t = (f.text || "").toLowerCase();
      const kind = /did not finish|declined|stopped|trouble|paused/.test(t) ? "bad" : /approved|finished|moved/.test(t) ? "ok" : /needs you|added|told|reset/.test(t) ? "warn" : "";
      const p = el("p", `${seen && !seen.has(key) ? "new " : ""}${kind}`.trim());
      p.innerHTML = `<i></i><span>${f.robot ? `<b>${esc(f.robot)}</b> ` : ""}${esc(f.text)}</span><time data-at="${f.at}">${esc(ago(f.at))}</time>`;
      frag.append(p);
    }
    feed.append(frag);
    if (!Crew.feedRobot) Crew.fed[c.id] = now;
    if (keepFeedTop) feed.scrollTop = keepFeedTop;
  }
}

// ---- Standing instructions (focus-preserving list patching) ----
function patchOrdersList(widget, c, robot, list, after) {
  if (!widget) return;
  const sig = JSON.stringify([c.id, robot, list]);
  if (widget.dataset.sig === sig) return;
  widget.dataset.sig = sig;
  let rows = widget.querySelector(".order-list");
  if (!list.length) {
    if (rows) rows.remove();
    return;
  }
  if (!rows) {
    rows = el("div", "order-list");
    widget.append(rows);
  }
  rows.textContent = "";
  list.forEach((text, index) => {
    const row = el("div", "order");
    const rm = el("button", "x-btn", "×");
    rm.type = "button";
    rm.setAttribute("aria-label", "Remove this instruction");
    rm.title = "Remove this instruction";
    rm.addEventListener("click", () => {
      rm.disabled = true;
      sendDo("crew_untell", { crew: c.id, robot, index });
      if (after) after();
    });
    row.append(el("span", "", text), rm);
    rows.append(row);
  });
}

/** Standing instructions of one robot (or whole crew when `robot` is empty). Send button stays immediate nextElementSibling of input. */
function ordersBox(c, robot, list, placeholder, typed, after) {
  const box = el("div", "orders");
  const add = el("div", "order-add");
  const prompt = el("i", "prompt", "›");
  prompt.setAttribute("aria-hidden", "true");
  const input = el("input", "field");
  input.placeholder = `${placeholder}, for example: skip sites that are not in English`;
  input.setAttribute("aria-label", placeholder);
  input.maxLength = 500;
  input.value = typed || "";
  const go = iconBtn("btn small primary", ICON.send, "Send");
  go.title = "Send this instruction";
  const send = () => {
    const text = input.value.trim();
    if (text.length < 3) {
      if (typeof toast === "function") toast("Write at least a few words for the instruction.", 2600, true);
      return input.focus();
    }
    const cur = current() || c;
    sendDo("crew_tell", { crew: cur.id, robot, text });
    input.value = "";
    if (after) after();
  };
  go.addEventListener("click", send);
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      send();
    }
  });
  add.append(prompt, input, go);
  box.append(add);
  patchOrdersList(box, c, robot, list, after);
  return box;
}

// ---- One robot, opened ----
function hideCrewModal() {
  closeCrewModelPicker(false);
  Crew.sheetId = null;
  if (typeof closeDialog === "function") closeDialog();
  else $("modal").hidden = true;
}

// An action is [label, fn, cls, check]. The optional check runs before the dialog closes: when it returns false the
// dialog stays open (it has said what is wrong) and fn is not run. fn runs after the dialog is hidden, so it may open
// the next one.
function renderModalActions(actions) {
  const a = $("modal-actions");
  a.textContent = "";
  for (const [label, fn, cls, check] of actions) {
    const x = el("button", `btn ${cls || ""}`, label);
    x.type = "button";
    x.addEventListener("click", () => {
      if (check && check() === false) return;
      hideCrewModal();
      if (fn) fn();
    });
    a.append(x);
  }
}

function modalBox(title, body, actions, keepSheet) {
  if (!keepSheet) Crew.sheetId = null;
  $("modal-title").textContent = title;
  const b = $("modal-body");
  b.textContent = "";
  b.append(body);
  renderModalActions(actions);
  $("modal").hidden = false;
  b.scrollTop = 0;
}

function confirmBox(title, text, yes, fn) {
  modalBox(title, el("p", "muted", text), [
    ["Cancel", null],
    [yes, fn, "danger"],
  ]);
}

function robotSheetActions(c, r) {
  return [
    ["Close", null],
    ["Rewrite its job", () => openForm(c)],
    [r.paused ? "Put back to work" : "Pause", () => sendDo("crew_robot_pause", { crew: c.id, robot: r.id, paused: !r.paused })],
    ["Take a turn now", () => sendDo("crew_robot_now", { crew: c.id, robot: r.id }), "primary"],
  ];
}

function buildRobotSheetBody(c, r, typedOrder) {
  const body = el("div", "robot-sheet");
  const idx = c.robots.indexOf(r);
  const cIdx = robotColorIdx(r, idx);
  const top = el("div", "top");
  const words = el("div", "top-words");
  const scoutLine = r.takes ? `Takes from ${r.takes}` : c.nonstop ? "Makes new items (non-stop)" : `Makes new items, then rests ${mins(r.every * 60)}`;
  const metaLook = LOOK_META[r.look] || { label: r.look || "Unit-01", tag: "" };
  words.append(
    el("div", "sheet-status", `${STATE_WORD[r.state] || r.state}${r.state === "resting" && r.next_in != null ? ` · next turn in ${mins(r.next_in)}` : ""}`),
    el("div", "muted", `${scoutLine} · gives to ${r.gives.join(" or ")}`),
    el("div", "muted", `${{ look: "Reads and searches the web", edit: "Also changes files in the project", full: "Full access: commands, files and the browser" }[r.mode]}${r.writes ? " · works alone in the folder" : ""} · ${metaLook.label}`)
  );
  top.append(picture(r.look, cIdx, r.state), words);
  body.append(top);

  // Telemetry strip
  const tele = el("div", "sheet-tele");
  const kv = (idKey, k, v) => {
    const d = el("div", "tele-item");
    const tv = el("span", "tv", v);
    tv.dataset.tele = idKey;
    d.append(el("span", "tk", k), tv);
    return d;
  };
  tele.append(
    kv("turns", "Turns", String(r.turns || 0)),
    kv("handled", "Handled", String(r.handled || 0)),
    kv("streak", "Streak", r.streak ? `${r.streak}` : "—"),
    kv("dur", "Last turn", r.last_duration ? fmtDur(r.last_duration) : "—"),
    kv("spent", "Spent", money(r.spent))
  );
  body.append(tele);

  // Live Character & Chassis Color Customizer
  const styleSec = el("div", "sheet-style");
  styleSec.append(
    el("h4", "", "Character & chassis color"),
    buildLookPicker(
      r.look || "bot",
      cIdx,
      (look) => sendDo("crew_robot_look", { crew: c.id, robot: r.id, look }),
      (color) => sendDo("crew_robot_look", { crew: c.id, robot: r.id, color }),
      true
    )
  );
  body.append(styleSec);

  // Live Model selector
  const mdl = el("div", "sheet-model");
  const pick = modelSelect(r.model || "", (v) => sendDo("crew_robot_model", { crew: c.id, robot: r.id, model: v || "default" }));
  const everyone = el("button", "btn small", "Use it for every robot");
  everyone.type = "button";
  everyone.title = "Give every robot of this crew the model chosen here";
  everyone.addEventListener("click", () => sendDo("crew_robot_model", { crew: c.id, robot: "", model: pick.value || "default" }));
  const row = el("div", "model-row");
  row.append(pick, everyone);
  const setTo = r.model || Crew.usualModel || "";
  const ranOn = r.on_model && setTo && r.on_model !== setTo ? ` Its ${r.state === "working" ? "turn is running" : "last turn ran"} on ${modelName(r.on_model)}.` : "";
  mdl.append(el("h4", "", "Model"), row, el("div", "muted", `Change it whenever you like, also while the crew works: a robot in the middle of a turn changes over at its next step.${ranOn}`));
  body.append(mdl);

  const block = (title, text, cls, key) => {
    if (!text) return;
    const d = el("div");
    const box = el("div", `box ${cls || ""}`, text);
    if (key) box.dataset.sheetBox = key;
    d.append(el("h4", "", title), box);
    body.append(d);
  };
  block("Trouble", r.state === "trouble" ? r.trouble : "", "bad", "trouble");
  block("Doing now", r.state === "working" ? [r.doing, r.step].filter(Boolean).join("\n") : "", "", "doing");
  block("Its job", r.job);
  block("Never", r.never);
  const told = el("div");
  told.append(el("h4", "", "Standing instructions (added on top of its job; it takes a new one in at its next step, even mid-turn)"), ordersBox(c, r.id, r.orders || [], `Tell ${r.name} something`, typedOrder || ""));
  body.append(told);
  block("Last turn", r.last_result, "", "last");
  block("Its notebook (what it wrote down for its next turn)", r.notebook, "", "notebook");
  return body;
}

function robotSheetStructSig(c, r) {
  return JSON.stringify([
    r.state, r.look, r.color, r.orders, r.model, r.on_model, r.paused, c.nonstop,
    !!(r.state === "trouble" && r.trouble),
    !!(r.state === "working" && (r.doing || r.step)),
    !!r.last_result,
    !!r.notebook,
  ]);
}

function robotSheet(id, focusStyle) {
  const c = current();
  const r = c && c.robots.find((x) => x.id === id);
  if (!r) return;
  Crew.sheetId = id;
  Crew.sheetStructSig = robotSheetStructSig(c, r);
  Crew.sheetSig = JSON.stringify([r.state, r.next_in, r.look, r.color, r.doing, r.step, r.trouble, r.last_result, r.notebook, r.orders, r.model, r.on_model, r.turns, r.handled, r.streak, r.last_duration, r.spent, r.paused, c.nonstop]);
  modalBox(r.name, buildRobotSheetBody(c, r, ""), robotSheetActions(c, r), true);
  if (focusStyle) {
    requestAnimationFrame(() => $("modal-body")?.querySelector(".sheet-style")?.scrollIntoView({ block: "nearest", behavior: "smooth" }));
  }
}

function refreshRobotSheet(id) {
  const b = $("modal-body");
  // Never overwrite a non-Crew modal (e.g. Keyboard Shortcuts) if the sheet was closed via backdrop click.
  const sheet = b && b.querySelector(".robot-sheet");
  if (!sheet) {
    Crew.sheetId = null;
    return;
  }
  const c = current();
  const r = c && c.robots.find((x) => x.id === id);
  if (!r) {
    hideCrewModal();
    return;
  }
  if (Crew.openPicker) return;
  if (document.activeElement && b.contains(document.activeElement) && /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName)) return;
  const sig = JSON.stringify([r.state, r.next_in, r.look, r.color, r.doing, r.step, r.trouble, r.last_result, r.notebook, r.orders, r.model, r.on_model, r.turns, r.handled, r.streak, r.last_duration, r.spent, r.paused, c.nonstop]);
  if (sig === Crew.sheetSig) return;
  Crew.sheetSig = sig;
  const structSig = robotSheetStructSig(c, r);
  // Fast in-place patch when only telemetry/progress text changed: avoids rebuilding all 11 SVG figures every poll.
  if (structSig === Crew.sheetStructSig) {
    const st = sheet.querySelector(".sheet-status");
    if (st) st.textContent = `${STATE_WORD[r.state] || r.state}${r.state === "resting" && r.next_in != null ? ` · next turn in ${mins(r.next_in)}` : ""}`;
    const patchTele = (k, v) => { const n = sheet.querySelector(`[data-tele="${k}"]`); if (n && n.textContent !== v) n.textContent = v; };
    patchTele("turns", String(r.turns || 0));
    patchTele("handled", String(r.handled || 0));
    patchTele("streak", r.streak ? `${r.streak}` : "—");
    patchTele("dur", r.last_duration ? fmtDur(r.last_duration) : "—");
    patchTele("spent", money(r.spent));
    const patchBox = (k, v) => { const n = sheet.querySelector(`[data-sheet-box="${k}"]`); if (n && n.textContent !== v) n.textContent = v; };
    if (r.state === "trouble") patchBox("trouble", r.trouble || "");
    if (r.state === "working") patchBox("doing", [r.doing, r.step].filter(Boolean).join("\n"));
    if (r.last_result) patchBox("last", r.last_result);
    if (r.notebook) patchBox("notebook", r.notebook);
    return;
  }
  Crew.sheetStructSig = structSig;
  const keepTop = b.scrollTop;
  const typed = b.querySelector(".order-add input")?.value || "";
  b.textContent = "";
  b.append(buildRobotSheetBody(c, r, typed));
  renderModalActions(robotSheetActions(c, r));
  b.scrollTop = keepTop;
}

// ---- No crew yet: say it in words, or start from one of 3 curated templates ----
const STARTERS = [
  {
    name: "Find, check, prepare",
    flow: "found → checked → ready (needs your OK) → done",
    about: "One robot finds things on the web, one checks each of them, one prepares what to do with the good ones and waits for your OK.",
    spec: () => ({
      name: "",
      mission: "",
      daily_limit: 10,
      stages: [
        { name: "found", about: "Fresh from the web, not looked at yet" },
        { name: "checked", about: "Looked at and worth acting on" },
        { name: "rejected", about: "Not a fit, with the reason" },
        { name: "ready", about: "Prepared, waiting for your OK", needs_ok: true },
        { name: "done", about: "Finished" },
      ],
      robots: [
        { name: "Scout", look: "rover", job: "", takes: "", gives: ["found"], every: "30m", mode: "look" },
        { name: "Checker", look: "orb", job: "", takes: "found", gives: ["checked", "rejected"], mode: "look" },
        { name: "Maker", look: "mecha", job: "", takes: "checked", gives: ["ready"], mode: "look" },
        { name: "Closer", look: "drone", job: "", takes: "ready", gives: ["done"], mode: "full", writes: false },
      ],
    }),
  },
  {
    name: "Bug squad",
    flow: "reported → fixed → reviewed",
    about: "One robot looks for failing tests and errors, one fixes them one at a time, one reviews each fix before it counts.",
    spec: () => ({
      name: "Bug squad",
      mission: "Keep this project's tests passing. Find what is broken, fix it with the smallest change that is right, and review every fix.",
      daily_limit: 10,
      stages: [
        { name: "reported", about: "Something is broken: what, where, how to see it" },
        { name: "fixed", about: "A fix is in the project, waiting for review" },
        { name: "reviewed", about: "The fix was checked and holds" },
        { name: "needs a person", about: "Could not be fixed safely" },
      ],
      robots: [
        { name: "Spotter", look: "drone", job: "Run the project's tests and its linter the way the project does. For each failure, add an item: the title names the test or file, the key is the test's full name or the file path, and the fields say the command that shows it and the error. Do not fix anything.", never: "Never change a file.", takes: "", gives: ["reported"], every: "2h", mode: "full", writes: false },
        { name: "Fixer", look: "arachnid", job: "For each item: reproduce the failure with the command in its fields, find the cause, and fix it with the smallest change that is right. Run the tests again. Move the item to fixed with a note that says what the cause was and which files you changed. If the fix would need a design decision or a large rewrite, move it to needs a person and say why.", never: "Never delete or weaken a test to make it pass. Never commit or push.", takes: "reported", gives: ["fixed", "needs a person"], mode: "full", writes: true, batch: 2 },
        { name: "Reviewer", look: "sentinel", job: "For each item: read the change the note describes, run the tests, and decide whether the fix is right and complete. Move it to reviewed with what you checked. If it is wrong, release the item with a note saying exactly what is wrong.", never: "Never change a file.", takes: "fixed", gives: ["reviewed"], mode: "full", writes: false, batch: 3 },
      ],
    }),
  },
  {
    name: "Research desk",
    flow: "topics → drafted → ready (needs your OK)",
    about: "One robot collects topics worth writing about, one writes a draft for each into the project, one edits it and hands it to you.",
    spec: () => ({
      name: "",
      mission: "",
      daily_limit: 10,
      stages: [
        { name: "topics", about: "A subject worth covering, with sources" },
        { name: "drafted", about: "A first draft is in the drafts folder" },
        { name: "ready", about: "Edited and waiting for your OK", needs_ok: true },
        { name: "published", about: "Approved and filed" },
      ],
      robots: [
        { name: "Reader", look: "cybercat", job: "", takes: "", gives: ["topics"], every: "2h", mode: "look" },
        { name: "Writer", look: "bot", job: "", takes: "topics", gives: ["drafted"], mode: "edit", writes: true, batch: 2 },
        { name: "Editor", look: "orb", job: "", takes: "drafted", gives: ["ready"], mode: "edit", writes: true, batch: 2 },
        { name: "Filer", look: "rover", job: "", takes: "ready", gives: ["published"], mode: "edit", writes: true },
      ],
    }),
  },
];

function hello(box) {
  const inn = el("div", "crew-in crew-hello crew-page");
  const lead = el("div", "lead");
  const trio = el("div", "trio");
  trio.append(picture("mecha", 0, "working"), picture("cybercat", 6, "waiting"), picture("orb", 1, "resting"));
  lead.append(
    trio,
    el("h1", "", "A crew of robots that keeps working"),
    el("p", "", "Each robot has one job and takes turns by itself. They pass work to each other over a board: one finds, one checks, one acts. You watch them here, approve what should not happen without you, and change any robot's job when you like.")
  );
  const askBox = el("div", "crew-ask");
  const lab = el("label", "", "Say what the crew should do, and the AI sets it up");
  lab.setAttribute("for", "crew-wish");
  const wish = el("textarea", "field tall long");
  wish.id = "crew-wish";
  wish.placeholder = "For example: find small web agencies in Germany, check each one is real and has a contact page, then write a short first email for the good ones.";
  const foot = el("div", "foot");
  const go = iconBtn("btn primary", ICON.send, "Set it up for me");
  const submitWish = () => {
    const text = wish.value.trim();
    if (text.length < 15) return toast("Describe in a sentence or two what the robots should do.", 4000, true);
    const msg = `Set up a crew for this with the crew tool. Give each robot one clear job, written out in full. Leave it switched off, and tell me in a few lines what each robot will do.\n\n${text}`;
    show(false);
    userMessage(msg, S.busy);
    S.own.push(msg);
    post({ t: "cmd", cmd: { Submit: msg } });
  };
  go.addEventListener("click", submitWish);
  wish.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      submitWish();
    }
  });
  foot.append(el("span", "muted", "You see the whole plan and approve it before it exists. Nothing runs until you start it."), go);
  askBox.append(lab, wish, foot);
  const starters = el("div", "starters");
  for (const s of STARTERS) {
    const b = el("button", "starter");
    b.type = "button";
    const cast = el("span", "cast");
    s.spec().robots.forEach((r, i) => cast.append(picture(r.look, i, "waiting")));
    const flow = el("span", "flow");
    s.flow.split(" → ").forEach((step, i) => {
      if (i) flow.append(el("i", "", "›"));
      const needs = step.includes("(needs your OK)");
      flow.append(el("span", needs ? "ok" : "", step.replace(" (needs your OK)", "")));
    });
    b.append(el("b", "", s.name), el("span", "about", s.about), cast, flow);
    b.addEventListener("click", () => openForm(null, s.spec()));
    starters.append(b);
  }
  const own = el("div", "own");
  own.append(el("h3", "or-line", "Or build it yourself, from one of these shapes"), starters);
  inn.append(lead, askBox, own);
  if (Crew.crews.length) {
    const back = iconBtn("btn ghost", ICON.back, "Back to my crews");
    back.addEventListener("click", () => {
      Crew.mode = "floor";
      draw();
    });
    inn.append(back);
  }
  box.append(inn);
}

// ---- The form: a crew's mission, its board and its robots (preserves robot IDs, colors, and focus!) ----
function openForm(crew, spec) {
  Crew.form = {
    id: crew ? crew.id : null,
    spec: spec || {
      name: crew.name,
      mission: crew.mission,
      rules: crew.rules,
      daily_limit: crew.daily_usd || 0,
      nonstop: !!crew.nonstop,
      stages: crew.stages.map((s) => ({ name: s.name, about: s.about, needs_ok: s.needs_ok })),
      robots: crew.robots.map((r) => ({
        id: r.id,
        name: r.name,
        look: r.look,
        color: r.color,
        job: r.job,
        never: r.never,
        takes: r.takes || "",
        gives: [...r.gives],
        every: `${r.every || 30}m`,
        mode: r.mode,
        writes: r.writes,
        batch: r.batch,
        model: r.model || "",
      })),
    },
  };
  Crew.mode = "form";
  $("crew").scrollTop = 0;
  draw();
}

function drawForm(box) {
  const f = Crew.form;
  const sp = f.spec;
  const keep = box.scrollTop;
  box.textContent = "";

  // Slim top bar inside form so users can always navigate back cleanly.
  const fBar = el("div", "crew-head");
  const fBarIn = el("div", "crew-in");
  const fBack = iconBtn("btn small ghost back", ICON.back, f.id ? "Back to crew" : "Back");
  fBack.addEventListener("click", () => {
    Crew.mode = Crew.crews.length && f.id ? "floor" : "hello";
    Crew.form = null;
    draw();
  });
  fBarIn.append(fBack, el("span", "form-crumb", f.id ? `Editing ${sp.name || "crew"}` : "New crew"), el("span"));
  fBar.append(fBarIn);
  box.append(fBar);

  const inn = el("div", "crew-in crew-form crew-page");
  if (Crew.formDrawn === f) inn.classList.remove("crew-page");
  Crew.formDrawn = f;
  const top = el("div", "form-head");
  const formH1 = el("h1", "", f.id ? `Change ${sp.name}` : "A new crew");
  top.append(formH1, el("p", "", f.id ? "Robots take their new jobs from their next turn. The board stays as it is." : "Four steps: what it is for, the stages work moves through, the robots, and the rules they all keep."));
  inn.append(top);
  const sec = (n, title, d) => {
    const h = el("div", "sec-head");
    const w = el("div");
    w.append(el("h3", "", title));
    if (d) w.append(el("p", "d", d));
    h.append(el("span", "num", String(n)), w);
    return h;
  };
  const labelled = (label, node, hint) => {
    const d = el("label", "field-row");
    d.append(el("span", "lab", label), node);
    if (hint) d.append(el("span", "muted", hint));
    return d;
  };
  const input = (value, on, cls, ph) => {
    const i = el("input", `field ${cls || ""}`);
    i.value = value ?? "";
    if (ph) i.placeholder = ph;
    i.addEventListener("input", () => on(i.value));
    return i;
  };
  const area = (value, on, ph, rows) => {
    const t = el("textarea", "field tall long");
    t.rows = rows || 3;
    t.value = value ?? "";
    if (ph) t.placeholder = ph;
    t.addEventListener("input", () => on(t.value));
    return t;
  };

  // The daily limit is read as it was typed (parseDailyLimit) when the form is saved. What was typed, and what was
  // wrong with it, survive the form being drawn again (adding a stage or a robot redraws it).
  if (f.limitText == null) f.limitText = dailyLimitText(sp.daily_limit);
  const limitRow = el("div", "field-row");
  const limitLab = el("label", "lab", "Limit a day, $");
  limitLab.htmlFor = "crew-limit-input";
  const limitInput = el("input", "field");
  limitInput.id = "crew-limit-input";
  limitInput.type = "text";
  limitInput.inputMode = "decimal";
  limitInput.autocomplete = "off";
  limitInput.spellcheck = false;
  limitInput.value = f.limitText;
  const limitHint = el("span", "muted", "0 = no limit");
  limitHint.id = "crew-limit-hint";
  limitInput.setAttribute("aria-describedby", limitHint.id);
  const limitErr = el("span", "error-text budget-err");
  limitErr.id = "crew-limit-err";
  limitErr.setAttribute("role", "alert");
  limitErr.hidden = true;
  limitInput.addEventListener("input", () => {
    f.limitText = limitInput.value;
    f.limitErr = "";
    if (limitInput.hasAttribute("aria-invalid")) unflagCrewField(limitInput, limitErr, limitHint.id);
  });
  if (f.limitErr) flagCrewField(limitInput, limitErr, f.limitErr, limitHint.id);
  limitRow.append(limitLab, limitInput, limitErr, limitHint);

  const basics = el("section");
  const two = el("div", "two");
  two.append(
    labelled(
      "Name",
      input(
        sp.name,
        (v) => {
          sp.name = v;
          if (f.id) formH1.textContent = `Change ${v || "crew"}`;
        },
        "",
        "Leads"
      )
    ),
    limitRow
  );
  const nonstop = el("label", "switch-lab pace-row");
  const nonstopTick = el("input", "sw");
  nonstopTick.type = "checkbox";
  nonstopTick.checked = !!sp.nonstop;
  nonstopTick.addEventListener("change", () => {
    sp.nonstop = nonstopTick.checked;
    // Patch robot rest hints in place instead of wiping the whole form!
    for (const hint of inn.querySelectorAll(".rest-hint")) {
      hint.textContent = sp.nonstop ? "Not used while non-stop" : "30m, 2h, 1d (5m at the least)";
    }
  });
  nonstop.append(nonstopTick, document.createTextNode("Non-stop"), el("span", "muted", "No rest between turns, no limit on turns"));
  basics.append(sec(1, "What it is for", "Its name, what it is working towards, and how much it may spend in a day."), two, nonstop, labelled("Mission", area(sp.mission, (v) => (sp.mission = v), "What the whole crew is working towards. Every robot reads this at the start of each turn.", 3)));

  const usual = (Crew.crews[0] && Crew.crews[0].usual_rules) || Crew.usual || "";
  if (sp.rules == null) sp.rules = usual;
  const rulesArea = area(sp.rules, (v) => (sp.rules = v), "One rule per line. Leave empty for no ground rules.", 7);
  const usualBtn = el("button", "btn small ghost", "Put the usual ones back");
  usualBtn.type = "button";
  usualBtn.style.justifySelf = "start";
  usualBtn.addEventListener("click", () => {
    sp.rules = usual;
    rulesArea.value = usual;
  });
  const rulesBox = el("section");
  rulesBox.append(sec(4, "Ground rules for every robot", "Every robot reads these each turn, after its job. They are yours: reword them, add to them, or empty the box. A robot that is working takes a change in at its next step."), rulesArea, usualBtn);

  const board = el("section");
  board.append(sec(2, "The board", 'The stages work moves through, in order. Tick "needs my OK" on the stage before anything you want to approve yourself: items wait there until you say yes.'));
  sp.stages.forEach((s, i) => {
    const row = el("div", "stage-row");
    const ok = el("label", "switch-lab");
    const tick = el("input", "sw");
    tick.type = "checkbox";
    tick.checked = !!s.needs_ok;
    tick.addEventListener("change", () => (s.needs_ok = tick.checked));
    ok.append(tick, document.createTextNode("needs my OK"));
    const rm = el("button", "x-btn", "×");
    rm.type = "button";
    rm.setAttribute("aria-label", `Remove the stage ${s.name || i + 1}`);
    rm.addEventListener("click", () => {
      const dead = (s.name || "").trim();
      sp.stages.splice(i, 1);
      if (dead) {
        for (const r of sp.robots) {
          if (r.takes === dead) r.takes = "";
          if (Array.isArray(r.gives)) r.gives = r.gives.filter((g) => g !== dead);
        }
      }
      drawForm(box);
    });
    let prevStage = s.name;
    const name = input(s.name, (v) => (s.name = v), "", "stage name");
    name.setAttribute("aria-label", "Stage name");
    name.addEventListener("focus", () => {
      prevStage = s.name;
    });
    name.addEventListener("change", () => {
      const oldN = (prevStage || "").trim();
      const newN = (s.name || "").trim();
      if (oldN && newN && oldN !== newN) {
        for (const r of sp.robots) {
          if (r.takes === oldN) r.takes = newN;
          if (Array.isArray(r.gives)) r.gives = r.gives.map((g) => (g === oldN ? newN : g));
        }
      }
      prevStage = s.name;
      // Refresh robot takes/gives options in place without wiping focus!
      syncStageBindings(inn, sp);
    });
    const about = input(s.about, (v) => (s.about = v), "", "what it means for an item to be here");
    about.setAttribute("aria-label", "What the stage means");
    row.append(el("span", "idx", String(i + 1)), name, about, ok, rm);
    board.append(row);
  });
  const addStage = iconBtn("btn small", ICON.plus, "Add a stage");
  addStage.style.justifySelf = "start";
  addStage.addEventListener("click", () => {
    sp.stages.push({ name: "", about: "", needs_ok: false });
    drawForm(box);
    const stageInputs = box.querySelectorAll('.stage-row input[aria-label="Stage name"]');
    stageInputs[stageInputs.length - 1]?.focus();
  });
  board.append(addStage);

  const robots = el("section");
  robots.append(sec(3, "The robots", "A robot starts every turn knowing only the mission, its job, the board and its own notebook. Write its job as you would brief a new colleague: where to look, what a finished item must contain, when to give up on one."));
  sp.robots.forEach((r, i) => {
    const cIdx = robotColorIdx(r, i);
    const card = el("div", `rob-form c${cIdx}`);
    card.dataset.ridx = String(i);
    const pic = el("div", "pic");
    const preview = picture(r.look || LOOKS[i % LOOKS.length], cIdx, "waiting");
    const cap = el("span", "cap", r.name || `Robot ${i + 1}`);
    pic.append(preview, cap);

    const mine = r.look || LOOKS[i % LOOKS.length];
    const picker = buildLookPicker(
      mine,
      cIdx,
      (l, wrap) => {
        r.look = l;
        for (const b of wrap.querySelectorAll(".look")) b.setAttribute("aria-pressed", String(b.dataset.look === l));
        const curC = robotColorIdx(r, i);
        const nextPic = picture(l, curC, "waiting");
        pic.firstChild.replaceWith(nextPic);
      },
      (ci, wrap) => {
        r.color = ci;
        card.className = `rob-form c${ci}`;
        for (const b of wrap.querySelectorAll(".look")) {
          b.className = `look c${ci}`;
        }
        for (const d of wrap.querySelectorAll(".c-dot")) d.setAttribute("aria-pressed", String(Number(d.dataset.color) === ci));
        const nextPic = picture(r.look || LOOKS[i % LOOKS.length], ci, "waiting");
        pic.firstChild.replaceWith(nextPic);
      },
      false
    );
    const looksRow = el("div", "field-row");
    looksRow.append(el("span", "lab", "Character & color"), picker);

    const grid = el("div", "grid");
    const line1 = el("div", "line");
    const takes = el("select", "field takes-sel");
    takes.addEventListener("change", () => {
      r.takes = takes.value;
      r.gives = (r.gives || []).filter((g) => g !== r.takes);
      drawForm(box);
    });
    const mode = el("select", "field");
    for (const [value, label] of [
      ["look", "Reads and searches the web"],
      ["edit", "Also changes files in the project"],
      ["full", "Full: commands, files, browser"],
    ]) {
      const o = el("option", "", label);
      o.value = value;
      o.selected = (r.mode || "look") === value;
      mode.append(o);
    }
    mode.addEventListener("change", () => {
      const prev = r.mode || "look";
      r.mode = mode.value;
      if (r.mode === "look") r.writes = false;
      else if (prev === "look") r.writes = true;
      drawForm(box);
    });
    line1.append(
      labelled(
        "Name",
        input(
          r.name,
          (v) => {
            r.name = v;
            cap.textContent = v || `Robot ${i + 1}`;
          },
          "",
          "Scout"
        )
      ),
      labelled("It takes", takes),
      labelled("It may", mode)
    );

    const gives = el("div", "gives");
    const givesRow = el("div", "field-row");
    givesRow.append(el("span", "lab", "It puts its work into"), gives);

    const line2 = el("div", r.takes ? "line line-model-2" : "line line-model-3");
    if (!r.takes) {
      const restRow = labelled("Rest between turns", input(r.every || "30m", (v) => (r.every = v), "", "30m"), sp.nonstop ? "Not used while non-stop" : "30m, 2h, 1d (5m at the least)");
      restRow.querySelector(".muted")?.classList.add("rest-hint");
      line2.append(restRow);
    }
    line2.append(
      labelled(
        r.takes ? "Items a turn" : "Items to aim for a turn",
        (() => {
          const n = input(r.batch || 5, (v) => (r.batch = Number(v) || 5));
          n.type = "number";
          n.min = "1";
          n.max = "25";
          return n;
        })()
      )
    );
    line2.append(labelled("Model", modelSelect(r.model || "", (v) => (r.model = v))));
    if ((r.mode || "look") !== "look") {
      const w = el("label", "field-row check");
      const c = el("input");
      c.type = "checkbox";
      c.checked = r.writes !== false;
      c.addEventListener("change", () => (r.writes = c.checked));
      w.append(c, el("span", "", "It changes files in the project (so it never works at the same time as another robot that does)"));
      line2.append(w);
    }
    const rm = iconBtn("btn small quiet", ICON.trash, "Remove this robot");
    rm.style.justifySelf = "start";
    rm.addEventListener("click", () => {
      sp.robots.splice(i, 1);
      drawForm(box);
    });
    grid.append(
      line1,
      looksRow,
      givesRow,
      labelled("Its job", area(r.job, (v) => (r.job = v), "What it does each turn, step by step. Where it looks, what a finished item must contain, and when to give one up.", 5)),
      labelled("It must never", area(r.never, (v) => (r.never = v), "For example: never send anything; never contact the same address twice; never change files outside src/.", 2)),
      line2,
      rm
    );
    card.append(pic, grid);
    robots.append(card);
  });
  syncStageBindings(robots, sp);

  const addRobot = iconBtn("btn small", ICON.plus, "Add a robot");
  addRobot.style.justifySelf = "start";
  addRobot.disabled = sp.robots.length >= 6;
  addRobot.addEventListener("click", () => {
    sp.robots.push({ name: "", look: LOOKS[sp.robots.length % LOOKS.length], job: "", never: "", takes: "", gives: [], every: "30m", mode: "look", batch: 5 });
    drawForm(box);
  });
  robots.append(addRobot);

  const foot = el("div", "foot");
  const save = el("button", "btn primary", f.id ? "Save the changes" : "Set up the crew");
  save.type = "button";
  save.disabled = Crew.saving;
  save.addEventListener("click", () => {
    if (Crew.saving) return;
    // A wrong daily limit is said under its field and nothing is sent; it is never saved as 0 (no limit).
    const limit = parseDailyLimit(f.limitText);
    if (!limit.ok) {
      f.limitErr = limit.error;
      flagCrewField(limitInput, limitErr, limit.error, limitHint.id);
      limitInput.scrollIntoView({ block: "center" });
      limitInput.focus({ preventScroll: true });
      limitInput.select();
      return;
    }
    sp.daily_limit = limit.value;
    const spec = {
      ...sp,
      robots: sp.robots.map((r) => ({
        ...r,
        takes: r.takes || null,
        model: r.model || "default",
      })),
    };
    Crew.saving = true;
    save.disabled = true;
    Crew.wantSel = String(sp.name || "").trim().toLowerCase();
    sendDo(f.id ? "crew_change" : "crew_create", { crew: f.id, spec });
  });
  const cancel = el("button", "btn", "Cancel");
  cancel.type = "button";
  cancel.addEventListener("click", () => {
    Crew.mode = Crew.crews.length && f.id ? "floor" : "hello";
    Crew.form = null;
    draw();
  });
  foot.append(el("span", "muted", f.id ? "Robots take their new jobs from their next turn." : "It is set up switched off. Nothing runs until you start it."), cancel, save);
  inn.append(basics, board, robots, rulesBox, foot);
  box.append(inn);
  box.scrollTop = keep;
}

function syncStageBindings(root, sp) {
  const stageNames = sp.stages.map((s) => (s.name || "").trim()).filter(Boolean);
  for (const card of root.querySelectorAll(".rob-form[data-ridx]")) {
    const r = sp.robots[Number(card.dataset.ridx)];
    if (!r) continue;
    const takes = card.querySelector(".takes-sel");
    if (takes) {
      takes.textContent = "";
      for (const [value, label] of [["", "Nothing: it makes new items"], ...stageNames.map((n) => [n, `Items from ${n}`])]) {
        const o = el("option", "", label);
        o.value = value;
        o.selected = (r.takes || "") === value;
        takes.append(o);
      }
    }
    const gives = card.querySelector(".gives");
    if (gives) {
      gives.textContent = "";
      for (const n of stageNames.filter((x) => x !== r.takes)) {
        const l = el("label");
        const c = el("input");
        c.type = "checkbox";
        c.checked = (r.gives || []).includes(n);
        c.addEventListener("change", () => {
          r.gives = c.checked ? [...new Set([...(r.gives || []), n])] : (r.gives || []).filter((g) => g !== n);
        });
        l.append(c, document.createTextNode(n));
        gives.append(l);
      }
    }
  }
}

// ---- Sidebar button & global lifecycle ----
(function () {
  const b = el("button", "btn wide crew-btn");
  b.id = "open-crew";
  b.title = "Robots that keep working by themselves and hand work to each other";
  b.innerHTML = `${ICON.robot}<span class="hub-lbl">Crew</span><span class="tail"></span>`;
  b.addEventListener("click", () => show(!Crew.open));
  const hubs = $("side-hubs");
  if (hubs) hubs.append(b);
  else $("new-session").after(b);
  const page = el("section", "crew");
  page.id = "crew";
  page.hidden = true;
  page.setAttribute("aria-label", "Crew");
  $("main").append(page);
  $("new-session").addEventListener("click", () => {
    if (Crew.open) show(false);
  });
  $("sessions").addEventListener("click", () => {
    if (Crew.open) show(false);
  });
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key !== "Escape" || !Crew.open || !$("settings").hidden) return;
      // What is drawn over the page has its Esc first: the file viewer's listener comes after this one (media.js loads last).
      if (document.querySelector(".palette:not([hidden]), .acct-pop:not([hidden]), #media-lightbox:not([hidden])") || $("shell")?.classList.contains("side-open")) return;
      e.stopImmediatePropagation();
      e.preventDefault();
      if (Crew.openPicker) {
        closeCrewModelPicker(true);
        return;
      }
      if (!$("modal").hidden) {
        hideCrewModal();
        return;
      }
      // Esc while an item's inline editor is open, with focus in that item's panel, closes the editor (as its Cancel
      // does) and not the whole page. The next Esc goes back to the conversation, as before.
      if (Crew.editingItem != null && document.activeElement?.closest("#crew-items .more")?.querySelector(".item-edit-box")) {
        closeItemEdit(Crew.editingItem);
        return;
      }
      if (Crew.mode !== "floor" && Crew.crews.length) {
        Crew.mode = "floor";
        Crew.form = null;
        draw();
      } else show(false);
    },
    true
  );
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && Crew.open) ask();
  });
  schedulePoll();
  setTimeout(ask, 1500);
})();

window.crewPage = { show, state: Crew };
