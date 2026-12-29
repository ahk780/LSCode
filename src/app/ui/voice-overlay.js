// Realistic 3D-Style Cute Transparent LS-Line Robot Overlay + Ultra-Fast Full-Duplex Audio Engine.
// - Pure floating translucent 3D LS-Line icon directly over your desktop (zero box around it!)
// - Freely draggable anywhere on screen with remembered position across sessions
// - Hover reveals only a minimal floating mic mute + dismiss icon
// - Real-time Web Audio AnalyserNode drives 60fps talking equalizer bars, outer acoustic arcs,
//   expressive eyes, energetic vocal cadence & distinct Idle / Listening / Working / Speaking animations
// - Optional live captions hidden by default (enabled only via Settings -> Voice & Jarvis)
"use strict";

(function () {
  const stage = document.getElementById("stage");
  const canvas = document.getElementById("ls-robot-3d");
  const ctx = canvas.getContext("2d");
  const robotWrap = document.getElementById("robot-wrap");
  const btnMute = document.getElementById("btn-mute");
  const btnClose = document.getElementById("btn-close");
  const captionsBox = document.getElementById("captions");
  const capLine = document.getElementById("cap-line");
  const capTool = document.getElementById("cap-tool");

  function postHost(obj) {
    try {
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(JSON.stringify(obj));
      }
    } catch {}
  }

  // ---------- HiDPI canvas setup ----------
  const CSS_W = 176;
  const CSS_H = 124;
  function resizeCanvas() {
    const dpr = Math.min(window.devicePixelRatio || 1, 2.5);
    canvas.width = Math.round(CSS_W * dpr);
    canvas.height = Math.round(CSS_H * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }
  resizeCanvas();
  window.addEventListener("resize", resizeCanvas);

  // ---------- LS Code Icon Exact 2D Polygons (centered around 0, normalized from 64x64 viewBox) ----------
  const norm = (x, y) => [(x - 32) / 22, (y - 32) / 22];

  const L_BRACKET_1 = [
    norm(13, 13), norm(22, 13), norm(22, 42), norm(36, 42), norm(36, 51), norm(13, 51),
  ];
  const L_BRACKET_2 = [
    norm(28, 13), norm(51, 13), norm(51, 36), norm(42, 36), norm(42, 22), norm(28, 22),
  ];
  const ACCENT_CUBE = [
    norm(42, 42), norm(51, 42), norm(51, 51), norm(42, 51),
  ];

  function buildPrism(poly2d, zHalf) {
    const n = poly2d.length;
    const verts = [];
    for (let i = 0; i < n; i++) verts.push([poly2d[i][0], poly2d[i][1], zHalf]);
    for (let i = 0; i < n; i++) verts.push([poly2d[i][0], poly2d[i][1], -zHalf]);
    const edges = [];
    for (let i = 0; i < n; i++) {
      const next = (i + 1) % n;
      edges.push([i, next, "front"]);
      edges.push([n + i, n + next, "back"]);
      edges.push([i, n + i, "depth"]);
    }
    const quads = [];
    for (let i = 0; i < n; i++) {
      const next = (i + 1) % n;
      quads.push([i, next, n + next, n + i]);
    }
    return { n, verts, edges, quads };
  }

  const PRISM_L1 = buildPrism(L_BRACKET_1, 0.25);
  const PRISM_L2 = buildPrism(L_BRACKET_2, 0.25);
  const PRISM_CUBE = buildPrism(ACCENT_CUBE, 0.27);

  // Orbiting futuristic light motes
  const PARTICLES = Array.from({ length: 16 }, (_, i) => ({
    angle: (i / 16) * Math.PI * 2,
    radius: 1.15 + (i % 3) * 0.17,
    speed: (i % 2 === 0 ? 1 : -1) * (0.42 + (i % 4) * 0.16),
    yOff: ((i % 5) - 2) * 0.16,
    size: 1.0 + (i % 3) * 0.55,
  }));

  // ---------- Robot Live State ----------
  const R = {
    visible: false,
    state: "idle", // idle | connecting | listening | thinking | working | speaking | alert | error
    serverState: "idle",
    showCaptions: false,
    voiceName: "Aoede",
    modelName: "gemini-4-live",
    muted: false,
    micLevel: 0,
    spkLevel: 0,
    smoothLevel: 0,
    bands: [0, 0, 0, 0, 0, 0, 0], // 7 live frequency bands for expressive talking equalizer
    pointerX: 0,
    pointerY: 0,
    blinkTimer: 2.6,
    blinkPhase: 0,
    glanceTargetX: 0,
    glanceTimer: 3.0,
    captionText: "",
    toolText: "",
    demoMode: false,
  };

  const PALETTES = {
    idle:       { line: [176, 224, 248], glow: [72, 168, 224],  core: [251, 191, 36],  eye: [228, 246, 255], faceAlpha: 0.06 },
    connecting: { line: [175, 224, 255], glow: [56, 189, 248],  core: [251, 191, 36],  eye: [210, 240, 255], faceAlpha: 0.08 },
    listening:  { line: [142, 242, 255], glow: [14, 165, 233],  core: [251, 191, 36],  eye: [236, 254, 255], faceAlpha: 0.10 },
    muted:      { line: [158, 174, 196], glow: [100, 116, 139], core: [248, 113, 113], eye: [203, 213, 225], faceAlpha: 0.06 },
    thinking:   { line: [212, 196, 255], glow: [139, 92, 246],  core: [251, 191, 36],  eye: [244, 238, 255], faceAlpha: 0.11 },
    working:    { line: [167, 243, 208], glow: [16, 185, 129],  core: [251, 191, 36],  eye: [224, 253, 239], faceAlpha: 0.12 },
    speaking:   { line: [255, 236, 170], glow: [245, 158, 11],  core: [253, 224, 71],  eye: [255, 252, 235], faceAlpha: 0.15 },
    alert:      { line: [254, 205, 148], glow: [249, 115, 22],  core: [251, 191, 36],  eye: [255, 242, 224], faceAlpha: 0.14 },
    error:      { line: [252, 165, 165], glow: [239, 68, 68],   core: [248, 113, 113], eye: [254, 226, 226], faceAlpha: 0.11 },
  };

  function lerp(a, b, t) { return a + (b - a) * t; }
  function lerpRgb(c1, c2, t) {
    return [lerp(c1[0], c2[0], t), lerp(c1[1], c2[1], t), lerp(c1[2], c2[2], t)];
  }
  let curPal = {
    line: [...PALETTES.listening.line],
    glow: [...PALETTES.listening.glow],
    core: [...PALETTES.listening.core],
    eye: [...PALETTES.listening.eye],
    faceAlpha: PALETTES.listening.faceAlpha,
  };

  function rgba(c, a) {
    return `rgba(${Math.round(c[0])}, ${Math.round(c[1])}, ${Math.round(c[2])}, ${a.toFixed(3)})`;
  }

  // 3D rotation + perspective projection
  function project(v, rx, ry, rz, scale, cx, cy) {
    let [x, y, z] = v;
    const cz = Math.cos(rz), sz = Math.sin(rz);
    let x1 = x * cz - y * sz;
    let y1 = x * sz + y * cz;
    const cyr = Math.cos(ry), syr = Math.sin(ry);
    let x2 = x1 * cyr + z * syr;
    let z2 = -x1 * syr + z * cyr;
    const cxr = Math.cos(rx), sxr = Math.sin(rx);
    let y3 = y1 * cxr - z2 * sxr;
    let z3 = y1 * sxr + z2 * cxr;

    const fov = 4.2;
    const p = fov / (fov - z3);
    return [cx + x2 * scale * p, cy + y3 * scale * p, z3, p];
  }

  function drawPrism(prism, rx, ry, rz, scale, cx, cy, colLine, colGlow, faceAlpha, energy, scanPhase, isCore) {
    const pts = prism.verts.map((v) => project(v, rx, ry, rz, scale, cx, cy));

    // 1. Translucent holographic side glass faces (keeps the robot hollow & transparent!)
    const sortedQuads = prism.quads
      .map((q) => ({ q, z: (pts[q[0]][2] + pts[q[1]][2] + pts[q[2]][2] + pts[q[3]][2]) * 0.25 }))
      .sort((a, b) => a.z - b.z);

    for (const { q, z } of sortedQuads) {
      const depthFade = Math.max(0.25, Math.min(1, 0.55 + z * 0.7));
      ctx.beginPath();
      ctx.moveTo(pts[q[0]][0], pts[q[0]][1]);
      ctx.lineTo(pts[q[1]][0], pts[q[1]][1]);
      ctx.lineTo(pts[q[2]][0], pts[q[2]][1]);
      ctx.lineTo(pts[q[3]][0], pts[q[3]][1]);
      ctx.closePath();
      ctx.fillStyle = rgba(colGlow, faceAlpha * depthFade * (isCore ? 2.2 : 1.0));
      ctx.fill();
    }

    // 2. Crisp glowing edges with subtle dark contrast rim so robot pops on both dark & white windows
    const orderedEdges = prism.edges
      .map(([a, b, kind]) => ({ a, b, kind, z: (pts[a][2] + pts[b][2]) * 0.5 }))
      .sort((u, v) => u.z - v.z);

    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    for (const { a, b, kind } of orderedEdges) {
      const pa = pts[a], pb = pts[b];
      const isBack = kind === "back";
      const isDepth = kind === "depth";
      const baseAlpha = isBack ? 0.34 : isDepth ? 0.58 : 0.96;

      ctx.save();
      ctx.beginPath();
      ctx.moveTo(pa[0], pa[1]);
      ctx.lineTo(pb[0], pb[1]);
      ctx.strokeStyle = `rgba(10, 15, 26, ${(baseAlpha * 0.44).toFixed(3)})`;
      ctx.lineWidth = (isBack ? 3.2 : isCore ? 5.6 : 4.8) + energy * 1.4;
      ctx.stroke();

      ctx.strokeStyle = rgba(colGlow, baseAlpha * (0.54 + energy * 0.44));
      ctx.lineWidth = (isBack ? 2.2 : isCore ? 4.4 : 3.6) + energy * 2.0;
      ctx.shadowColor = rgba(colGlow, 0.95);
      ctx.shadowBlur = (isBack ? 5 : 13) + energy * 12;
      ctx.stroke();

      ctx.shadowBlur = 0;
      ctx.strokeStyle = rgba(colLine, Math.min(1, baseAlpha + 0.16));
      ctx.lineWidth = isBack ? 1.0 : isDepth ? 1.2 : isCore ? 1.85 : 1.55;
      ctx.stroke();
      ctx.restore();
    }

    // 3. Bright traveling light comet tracing the 3D LS tracks while working / thinking / speaking
    if (!isCore && scanPhase >= 0 && (R.state === "thinking" || R.state === "working" || R.state === "speaking")) {
      const n = prism.n;
      const trailSteps = R.state === "working" ? 3 : 2;
      for (let s = 0; s < trailSteps; s++) {
        const ph = (scanPhase - s * 0.045 + 1) % 1;
        const idx = Math.floor(ph * n) % n;
        const frac = (ph * n) % 1;
        const p0 = pts[idx];
        const p1 = pts[(idx + 1) % n];
        const sx = lerp(p0[0], p1[0], frac);
        const sy = lerp(p0[1], p1[1], frac);
        const rad = (9 - s * 2.2) + energy * 4.5;
        const g = ctx.createRadialGradient(sx, sy, 0.5, sx, sy, rad);
        g.addColorStop(0, `rgba(255,255,255,${(0.98 - s * 0.25).toFixed(2)})`);
        g.addColorStop(0.45, rgba(colGlow, 0.78 - s * 0.22));
        g.addColorStop(1, rgba(colGlow, 0));
        ctx.fillStyle = g;
        ctx.beginPath();
        ctx.arc(sx, sy, rad, 0, Math.PI * 2);
        ctx.fill();
      }
    }
  }

  function drawCuteHolographicEyes(rx, ry, rz, scale, cx, cy, t, energy) {
    const idleGlance = R.state === "idle" ? R.glanceTargetX * 0.06 : Math.sin(t * 0.9) * 0.022;
    const lookX = Math.max(-0.09, Math.min(0.09, R.pointerX * 0.07 + idleGlance));
    const lookY = Math.max(-0.06, Math.min(0.06, R.pointerY * 0.05 + (R.state === "thinking" ? -0.035 : 0)));
    const leftEye = project([-0.19 + lookX, -0.04 + lookY, 0.22], rx, ry, rz, scale, cx, cy);
    const rightEye = project([0.19 + lookX, -0.04 + lookY, 0.22], rx, ry, rz, scale, cx, cy);

    const openH = Math.max(0.08, 1 - R.blinkPhase);
    const eyeRx = 3.6 + energy * 0.9;
    const eyeRy = (R.state === "speaking" ? 4.4 : R.muted ? 2.6 : 4.9) * openH + energy * 1.1;

    ctx.save();
    ctx.shadowColor = rgba(curPal.glow, 0.95);
    ctx.shadowBlur = 11 + energy * 9;

    for (const [ex, ey] of [leftEye, rightEye]) {
      if (R.state === "speaking" && energy > 0.16 && openH > 0.45) {
        // Happy expressive smiling holographic eyes bouncing subtly with voice!
        const bounce = Math.sin(t * 14) * energy * 1.2;
        ctx.beginPath();
        ctx.arc(ex, ey + 2.0 - bounce, eyeRx + 0.8, Math.PI * 1.12, Math.PI * 1.88);
        ctx.strokeStyle = rgba(curPal.eye, 0.99);
        ctx.lineWidth = 2.6;
        ctx.lineCap = "round";
        ctx.stroke();
      } else if (R.state === "working" || R.state === "thinking") {
        // Futuristic scanning visor eyes with bright scanning glint sweeping left-right
        const barW = (eyeRx + 1.1) * 2;
        ctx.beginPath();
        ctx.roundRect(ex - barW * 0.5, ey - 1.7, barW, 3.4, 1.8);
        ctx.fillStyle = rgba(curPal.eye, 0.92);
        ctx.fill();
        const scanOff = Math.sin(t * 7.5) * (barW * 0.34);
        ctx.beginPath();
        ctx.arc(ex + scanOff, ey, 1.8, 0, Math.PI * 2);
        ctx.fillStyle = "#ffffff";
        ctx.fill();
      } else {
        // Cute luminous vertical holographic capsule eyes with specular pinpoint sparkle
        ctx.beginPath();
        ctx.ellipse(ex, ey, eyeRx, eyeRy, 0, 0, Math.PI * 2);
        ctx.fillStyle = rgba(curPal.eye, R.muted ? 0.65 : 0.97);
        ctx.fill();
        if (openH > 0.55 && !R.muted) {
          ctx.shadowBlur = 0;
          ctx.beginPath();
          ctx.arc(ex - 1.1, ey - 1.5, 1.2, 0, Math.PI * 2);
          ctx.fillStyle = "#ffffff";
          ctx.fill();
        }
      }
    }

    // Expressive holographic voice mouth inside the visor:
    // - Speaking: 7-bar golden voice synthesizer dancing live to 7 real audio frequency bands!
    // - Listening: crisp cyan reactive wave bars when user speaks!
    // - Idle: gentle tiny calm dot/breathing line so idle vs talking is unmistakable at a glance!
    const m = project([lookX * 0.45, 0.28, 0.24], rx, ry, rz, scale, cx, cy);
    if (R.state === "speaking") {
      const bars = 7;
      const spacing = 3.2;
      for (let i = 0; i < bars; i++) {
        const dist = Math.abs(i - 3);
        const band = R.bands[i] || 0;
        const synthWave = Math.abs(Math.sin(t * 17 + i * 1.1));
        const amp = Math.max(band, energy * (0.45 + 0.55 * synthWave));
        const h = Math.max(2.4, (1 - dist * 0.16) * (3.0 + amp * 15.5));
        ctx.fillStyle = rgba(i === 3 ? [255, 252, 232] : curPal.core, 0.96);
        ctx.shadowColor = rgba(curPal.core, 0.95);
        ctx.shadowBlur = 8;
        ctx.beginPath();
        ctx.roundRect(m[0] + (i - 3) * spacing - 1.05, m[1] - h * 0.5, 2.1, h, 1.1);
        ctx.fill();
      }
    } else if (R.state === "listening" && !R.muted) {
      const bars = 5;
      const spacing = 3.5;
      for (let i = 0; i < bars; i++) {
        const dist = Math.abs(i - 2);
        const wave = Math.abs(Math.sin(t * 7 + i * 1.2));
        const h = Math.max(1.8, (1 - dist * 0.22) * (1.8 + R.micLevel * 11.5 * (0.4 + 0.6 * wave)));
        ctx.fillStyle = rgba(curPal.line, 0.85);
        ctx.beginPath();
        ctx.roundRect(m[0] + (i - 2) * spacing - 0.95, m[1] - h * 0.5, 1.9, h, 1);
        ctx.fill();
      }
    } else if (R.state === "idle") {
      // Soft calm breathing smile dot-bar while idle
      const w = 7 + Math.sin(t * 2.2) * 1.4;
      ctx.fillStyle = rgba(curPal.line, 0.58);
      ctx.beginPath();
      ctx.roundRect(m[0] - w * 0.5, m[1] - 0.9, w, 1.8, 1);
      ctx.fill();
    }

    // Subtle visual mute indicator directly on bottom-left corner when muted (visible even when not hovering!)
    if (R.muted && R.state !== "idle") {
      ctx.shadowColor = "rgba(239, 68, 68, 0.9)";
      ctx.shadowBlur = 8;
      ctx.fillStyle = "#ef4444";
      ctx.beginPath();
      ctx.arc(cx - 34, cy + 32, 4.2, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 1.4;
      ctx.beginPath();
      ctx.moveTo(cx - 36.2, cy + 29.8);
      ctx.lineTo(cx - 31.8, cy + 34.2);
      ctx.stroke();
    }

    ctx.restore();
  }

  function drawAudioRingsAndHalo(cx, cy, t, energy) {
    ctx.save();

    // 1. Subtle floating hologram base ring underneath robot
    const hoverY = cy + 39;
    const rx = (R.state === "speaking" ? 27 : 22) + energy * 10;
    const ry = 4.2 + energy * 1.6;
    ctx.beginPath();
    ctx.ellipse(cx, hoverY, rx, ry, 0, 0, Math.PI * 2);
    ctx.strokeStyle = rgba(R.state === "speaking" ? curPal.core : curPal.glow, 0.24 + energy * 0.42);
    ctx.lineWidth = R.state === "speaking" ? 1.5 : 1.15;
    ctx.shadowColor = rgba(curPal.glow, 0.85);
    ctx.shadowBlur = 10;
    ctx.stroke();

    // 2. TALKING-SPECIFIC: Dual curved futuristic acoustic wave arcs flanking left & right (( [LS] ))
    if (R.state === "speaking") {
      for (let side of [-1, 1]) {
        for (let k = 0; k < 3; k++) {
          const wavePhase = (t * 2.4 + k * 0.33) % 1;
          const dist = 38 + wavePhase * (24 + energy * 22);
          const span = (0.36 + energy * 0.24) * (1 - wavePhase * 0.25);
          const alpha = (1 - wavePhase) * (0.28 + energy * 0.62);
          ctx.beginPath();
          const baseAng = side === 1 ? 0 : Math.PI;
          ctx.arc(cx, cy, dist, baseAng - span, baseAng + span);
          ctx.strokeStyle = rgba(k === 0 ? [255, 245, 200] : curPal.core, alpha);
          ctx.lineWidth = 1.9 - wavePhase * 0.9 + energy * 0.8;
          ctx.shadowColor = rgba(curPal.core, 0.9);
          ctx.shadowBlur = 9;
          ctx.stroke();
        }
      }
    }

    // 3. Expanding full sonar rings when speaking, listening actively, or alerting
    if (R.state === "speaking" || (R.state === "listening" && !R.muted) || R.state === "alert") {
      const rings = R.state === "speaking" ? 3 : 2;
      for (let k = 0; k < rings; k++) {
        const speed = R.state === "speaking" ? 1.45 : 0.72;
        const phase = (t * speed + k / rings) % 1;
        const rad = 28 + phase * (24 + energy * 24);
        const alpha = (1 - phase) * (R.state === "speaking" ? 0.16 + energy * 0.42 : 0.08 + energy * 0.34);
        ctx.beginPath();
        ctx.arc(cx, cy, rad, 0, Math.PI * 2);
        ctx.strokeStyle = rgba(R.state === "speaking" ? curPal.core : curPal.glow, alpha);
        ctx.lineWidth = R.state === "speaking" ? 1.35 : 1.05;
        ctx.shadowBlur = 6;
        ctx.stroke();
      }
    }

    // 4. Orbiting futuristic energy particles (calm slow drift when idle; accelerated orbit when working/speaking!)
    const speedMul = R.state === "working" ? 2.5 : R.state === "speaking" ? 1.75 : R.state === "idle" ? 0.55 : 1.0;
    for (const p of PARTICLES) {
      const ang = p.angle + t * p.speed * speedMul;
      const spread = 40 + (R.state === "speaking" ? energy * 10 : 0);
      const px = cx + Math.cos(ang) * spread * p.radius;
      const py = cy + Math.sin(ang) * 14 + p.yOff * 28;
      const depth = (Math.sin(ang) + 1) * 0.5;
      ctx.fillStyle = rgba(p.size > 1.35 ? curPal.core : curPal.line, (0.16 + depth * 0.54) * (0.55 + energy * 0.75));
      ctx.beginPath();
      ctx.arc(px, py, p.size * (0.7 + depth * 0.45), 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
  }

  // ---------- Real-time Speaker AnalyserNode for Exact Syllable-Synced Talking Animation ----------
  let gatewayUrl = "";
  let ws = null;
  let audioCtx = null;
  let spkAnalyser = null;
  let freqBins = null;
  let micStream = null;
  let micSource = null;
  let micProcessor = null;
  let playCursor = 0;
  let activeSources = [];
  let activeSession = false;
  let transcriptBufOut = "";

  function sampleLiveSpeakerAudio() {
    if (!spkAnalyser || !freqBins || !audioCtx) return false;
    const playing = activeSources.length > 0 && playCursor > audioCtx.currentTime + 0.02;
    if (!playing) return false;
    spkAnalyser.getByteFrequencyData(freqBins);
    // Extract 7 vocal frequency bands (~180Hz to ~4.5kHz) for the 7-bar visor equalizer!
    let total = 0;
    const binMap = [1, 2, 4, 6, 9, 13, 18];
    for (let i = 0; i < 7; i++) {
      const v = (freqBins[binMap[i]] || 0) / 255;
      R.bands[i] = lerp(R.bands[i], Math.min(1, v * 1.45), 0.55);
      total += R.bands[i];
    }
    const level = Math.min(1, (total / 7) * 1.35);
    R.spkLevel = Math.max(level, 0.18);
    return true;
  }

  let lastFrame = performance.now();
  let rafId = 0;
  let callSeq = 0;
  function startRenderLoop() {
    if (rafId) return;
    lastFrame = performance.now();
    rafId = requestAnimationFrame(render);
  }
  function stopRenderLoop() {
    if (rafId) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
    ctx.clearRect(0, 0, CSS_W, CSS_H);
  }
  function render(now) {
    rafId = 0;
    if (!R.visible) return;
    // Cap 3D hologram rendering at ~60fps so 240Hz displays don't waste 4x GPU/CPU on transparent shadowBlur canvas passes.
    if (now - lastFrame < 15.5) {
      rafId = requestAnimationFrame(render);
      return;
    }
    const dt = Math.min(0.05, (now - lastFrame) / 1000);
    lastFrame = now;
    const t = now / 1000;

    // Keep "speaking" animation tightly synced to REAL audio coming out of speakers!
    const audioPlayingNow = sampleLiveSpeakerAudio();
    if (audioPlayingNow && R.state !== "speaking" && activeSession) {
      R.state = "speaking";
      stage.dataset.state = "speaking";
    } else if (!audioPlayingNow && R.state === "speaking" && !R.demoMode && R.serverState !== "speaking") {
      R.state = R.serverState || "listening";
      stage.dataset.state = R.state;
    }

    // Smooth palette transitions (including subtle muted palette)
    const palKey = R.muted && (R.state === "listening" || R.state === "connecting") ? "muted" : R.state;
    const targetPal = PALETTES[palKey] || PALETTES.listening;
    const pt = Math.min(1, dt * 7);
    curPal.line = lerpRgb(curPal.line, targetPal.line, pt);
    curPal.glow = lerpRgb(curPal.glow, targetPal.glow, pt);
    curPal.core = lerpRgb(curPal.core, targetPal.core, pt);
    curPal.eye = lerpRgb(curPal.eye, targetPal.eye, pt);
    curPal.faceAlpha = lerp(curPal.faceAlpha, targetPal.faceAlpha, pt);

    // Demo mode synthetic vocal cadence so Preview 3D Robot showcases talking vividly!
    if (R.demoMode && R.state === "speaking") {
      const syll = Math.max(0, Math.sin(t * 9.5) * 0.55 + Math.sin(t * 15.3) * 0.35 + 0.35);
      R.spkLevel = 0.25 + syll * 0.65;
      for (let i = 0; i < 7; i++) {
        R.bands[i] = Math.min(1, R.spkLevel * (0.45 + 0.55 * Math.abs(Math.sin(t * 14 + i * 0.9))));
      }
    }

    // Smooth energy envelope
    const targetEnergy = R.state === "speaking"
      ? Math.max(R.spkLevel, 0.20)
      : R.state === "listening"
        ? (R.muted ? 0.03 : Math.max(R.micLevel, 0.05))
        : R.state === "working" || R.state === "thinking"
          ? 0.28 + Math.sin(t * 5.2) * 0.14
          : 0.07 + Math.sin(t * 1.8) * 0.03;
    R.smoothLevel = lerp(R.smoothLevel, targetEnergy, Math.min(1, dt * 16));
    if (!audioPlayingNow && !R.demoMode) {
      R.spkLevel = Math.max(0, R.spkLevel - dt * 2.4);
      for (let i = 0; i < 7; i++) R.bands[i] = Math.max(0, R.bands[i] - dt * 3.5);
    }
    R.micLevel = Math.max(0, R.micLevel - dt * 2.6);

    // Cute natural blinking & curious idle micro-glances
    R.blinkTimer -= dt;
    if (R.blinkTimer <= 0) {
      R.blinkPhase = Math.min(1, R.blinkPhase + dt * 15);
      if (R.blinkPhase >= 1) {
        R.blinkTimer = 2.2 + Math.random() * 3.4;
      }
    } else if (R.blinkPhase > 0) {
      R.blinkPhase = Math.max(0, R.blinkPhase - dt * 11);
    }
    R.glanceTimer -= dt;
    if (R.glanceTimer <= 0) {
      R.glanceTargetX = (Math.random() - 0.5) * 1.6;
      R.glanceTimer = 2.4 + Math.random() * 3.0;
    }

    ctx.clearRect(0, 0, CSS_W, CSS_H);

    // Expressive hovering + distinct motion personality for Talking vs Working vs Listening vs Idle!
    const talkBounce = R.state === "speaking" ? Math.sin(t * 11.5) * (1.8 + R.smoothLevel * 3.4) : 0;
    const hoverBob = Math.sin(t * (R.state === "idle" ? 1.9 : 2.8)) * (R.state === "idle" ? 3.8 : 2.8) - R.smoothLevel * 2.8 + talkBounce;
    const cx = CSS_W * 0.5;
    const cy = 57 + hoverBob;
    const scale = 32.5 + R.smoothLevel * (R.state === "speaking" ? 3.2 : 1.9);

    const idleYaw = Math.sin(t * (R.state === "idle" ? 0.85 : 1.2)) * 0.24 + R.pointerX * 0.24;
    const ry = R.state === "working"
      ? idleYaw + Math.sin(t * 3.6) * 0.22
      : R.state === "speaking"
        ? idleYaw + Math.sin(t * 4.8) * 0.14 * R.smoothLevel
        : idleYaw;
    const rx = Math.sin(t * 1.7) * 0.07 - R.pointerY * 0.16
      + (R.state === "listening" ? 0.11 : R.state === "speaking" ? -0.06 + Math.sin(t * 8.5) * 0.06 * R.smoothLevel : 0);
    const rz = Math.sin(t * 1.9) * 0.045 + (R.state === "speaking" ? Math.sin(t * 6.8) * 0.07 * R.smoothLevel : 0);

    drawAudioRingsAndHalo(cx, cy, t, R.smoothLevel);

    // Soft ambient radial glow behind transparent LS lines (no box!)
    const auraRad = 46 + R.smoothLevel * (R.state === "speaking" ? 16 : 10);
    const aura = ctx.createRadialGradient(cx, cy, 4, cx, cy, auraRad);
    aura.addColorStop(0, rgba(curPal.glow, 0.17 + R.smoothLevel * 0.20));
    aura.addColorStop(0.55, rgba(curPal.glow, 0.045));
    aura.addColorStop(1, "rgba(0,0,0,0)");
    ctx.fillStyle = aura;
    ctx.beginPath();
    ctx.arc(cx, cy, auraRad, 0, Math.PI * 2);
    ctx.fill();

    // Draw the 3D extruded LS Code lines
    const scan = (t * (R.state === "working" ? 1.75 : R.state === "speaking" ? 1.25 : 0.85)) % 1;
    drawPrism(PRISM_L1, rx, ry, rz, scale, cx, cy, curPal.line, curPal.glow, curPal.faceAlpha, R.smoothLevel, scan, false);
    drawPrism(PRISM_L2, rx, ry, rz, scale, cx, cy, curPal.line, curPal.glow, curPal.faceAlpha, R.smoothLevel, (scan + 0.5) % 1, false);

    // The glowing corner accent cube pulses with voice and gently spins when working/speaking!
    const corePulse = 1 + R.smoothLevel * (R.state === "speaking" ? 0.34 : 0.22) + Math.sin(t * 4.5) * 0.05;
    const coreSpin = (R.state === "working" || R.state === "thinking") ? t * 2.8 : R.state === "speaking" ? Math.sin(t * 6) * 0.22 : 0;
    const ccs = Math.cos(coreSpin), csn = Math.sin(coreSpin);
    const mx = (46.5 - 32) / 22;
    const my = (46.5 - 32) / 22;
    const corePrism = {
      ...PRISM_CUBE,
      verts: PRISM_CUBE.verts.map(([vx, vy, vz]) => {
        const dx = (vx - mx) * corePulse;
        const dy = (vy - my) * corePulse;
        const dz = vz * corePulse;
        return [mx + dx * ccs - dy * csn, my + dx * csn + dy * ccs, dz];
      }),
    };
    drawPrism(corePrism, rx, ry, rz, scale, cx, cy, [255, 250, 224], curPal.core, curPal.faceAlpha * 1.45, R.smoothLevel, -1, true);

    drawCuteHolographicEyes(rx, ry, rz, scale, cx, cy, t, R.smoothLevel);

    if (R.visible) {
      rafId = requestAnimationFrame(render);
    }
  }

  // Subtle eye tracking on hover
  window.addEventListener("pointermove", (e) => {
    R.pointerX = Math.max(-1, Math.min(1, (e.clientX / window.innerWidth - 0.5) * 2));
    R.pointerY = Math.max(-1, Math.min(1, (e.clientY / window.innerHeight - 0.5) * 2));
  });
  window.addEventListener("pointerleave", () => {
    R.pointerX = 0;
    R.pointerY = 0;
  });

  // ---------- Smooth Freely Draggable Window Interaction (click vs drag!) ----------
  let dragState = null;
  robotWrap.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    dragState = { x: e.clientX, y: e.clientY, dragged: false, pointerId: e.pointerId };
    try { robotWrap.setPointerCapture(e.pointerId); } catch {}
    postHost({ t: "voice_drag_start" });
  });
  robotWrap.addEventListener("pointermove", (e) => {
    if (!dragState) return;
    const dist = Math.hypot(e.clientX - dragState.x, e.clientY - dragState.y);
    if (!dragState.dragged && dist >= 5) {
      dragState.dragged = true;
      robotWrap.classList.add("dragging");
    }
    if (dragState.dragged) {
      postHost({ t: "voice_drag_move" });
    }
  });
  function finishPointer(e, canceled) {
    if (!dragState) return;
    const wasDragged = dragState.dragged;
    try { robotWrap.releasePointerCapture(dragState.pointerId); } catch {}
    robotWrap.classList.remove("dragging");
    dragState = null;
    if (wasDragged) {
      postHost({ t: "voice_drag_end" });
    } else if (!canceled) {
      // Clean click without dragging: toggle mic mute during active call (or hide preview)
      if (activeSession) {
        toggleMute();
      } else if (R.demoMode) {
        stopVoiceCall();
      }
    }
  }
  robotWrap.addEventListener("pointerup", (e) => finishPointer(e, false));
  robotWrap.addEventListener("pointercancel", (e) => finishPointer(e, true));

  // ---------- Optional Captions Helpers (strictly OFF unless user enables in Settings!) ----------
  function syncCaptionsVisibility() {
    if (!R.showCaptions) {
      captionsBox.hidden = true;
      return;
    }
    const hasText = !!(R.captionText || R.toolText);
    capLine.textContent = R.captionText;
    capLine.hidden = !R.captionText;
    capTool.textContent = R.toolText;
    capTool.hidden = !R.toolText;
    captionsBox.hidden = !hasText;
  }

  function setVisualState(state) {
    R.serverState = state;
    // Do not drop visual "speaking" state while audio is still playing from the speaker buffer!
    const stillPlaying = activeSources.length > 0 && audioCtx && playCursor > audioCtx.currentTime + 0.05;
    if (state === "listening" && stillPlaying) {
      return;
    }
    R.state = state;
    stage.dataset.state = state;
  }

  function setCaption(text) {
    R.captionText = (text || "").trim();
    syncCaptionsVisibility();
  }

  function setToolLine(text) {
    R.toolText = (text || "").trim();
    syncCaptionsVisibility();
  }

  function showStage() {
    R.visible = true;
    stage.classList.remove("hidden");
    syncCaptionsVisibility();
    startRenderLoop();
  }

  function hideStage() {
    R.visible = false;
    R.demoMode = false;
    stage.classList.add("hidden");
    setCaption("");
    setToolLine("");
    stopRenderLoop();
  }

  // ---------- Audio Helpers (Low-Latency 1024-frame Mic + AnalyserNode Playback) ----------
  function playWakeChime(rising) {
    try {
      const c = ensureAudioCtx();
      const now = c.currentTime;
      const osc = c.createOscillator();
      const gain = c.createGain();
      osc.type = "sine";
      osc.frequency.setValueAtTime(rising ? 540 : 660, now);
      osc.frequency.exponentialRampToValueAtTime(rising ? 920 : 410, now + 0.11);
      gain.gain.setValueAtTime(0.0001, now);
      gain.gain.exponentialRampToValueAtTime(0.065, now + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.0001, now + 0.14);
      osc.connect(gain);
      gain.connect(c.destination);
      osc.start(now);
      osc.stop(now + 0.15);
    } catch {}
  }

  function ensureAudioCtx() {
    if (!audioCtx || audioCtx.state === "closed") {
      const AC = window.AudioContext || window.webkitAudioContext;
      audioCtx = new AC({ sampleRate: 24000 });
      spkAnalyser = audioCtx.createAnalyser();
      spkAnalyser.fftSize = 128;
      spkAnalyser.smoothingTimeConstant = 0.55;
      spkAnalyser.connect(audioCtx.destination);
      freqBins = new Uint8Array(spkAnalyser.frequencyBinCount);
    }
    if (audioCtx.state === "suspended") {
      audioCtx.resume().catch(() => {});
    }
    return audioCtx;
  }

  function flushPlayback() {
    for (const s of activeSources) {
      try { s.stop(); } catch {}
    }
    activeSources = [];
    if (audioCtx) playCursor = audioCtx.currentTime;
    R.spkLevel = 0;
    R.bands.fill(0);
  }

  function queuePcm24k(arrayBuffer) {
    const c = ensureAudioCtx();
    const view = new Int16Array(arrayBuffer);
    if (view.length === 0) return;
    const f32 = new Float32Array(view.length);
    for (let i = 0; i < view.length; i++) {
      f32[i] = view[i] / 32768;
    }
    const buf = c.createBuffer(1, f32.length, 24000);
    buf.getChannelData(0).set(f32);
    const src = c.createBufferSource();
    src.buffer = buf;
    src.connect(spkAnalyser || c.destination);
    const startAt = Math.max(c.currentTime + 0.008, playCursor);
    src.start(startAt);
    playCursor = startAt + buf.duration;
    activeSources.push(src);
    src.onended = () => {
      const idx = activeSources.indexOf(src);
      if (idx >= 0) activeSources.splice(idx, 1);
      if (activeSources.length === 0 && R.state === "speaking" && R.serverState !== "speaking" && !R.demoMode) {
        R.state = R.serverState || "listening";
        stage.dataset.state = R.state;
      }
    };
  }

  function downsampleFloat32ToInt16(input, inRate, outRate) {
    if (inRate === outRate) {
      const out = new Int16Array(input.length);
      for (let i = 0; i < input.length; i++) {
        const s = Math.max(-1, Math.min(1, input[i]));
        out[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
      }
      return out.buffer;
    }
    const ratio = inRate / outRate;
    const newLen = Math.max(1, Math.round(input.length / ratio));
    const out = new Int16Array(newLen);
    let offsetResult = 0;
    let offsetBuffer = 0;
    while (offsetResult < newLen) {
      const nextOffset = Math.min(input.length, Math.round((offsetResult + 1) * ratio));
      let accum = 0;
      let count = 0;
      for (let i = offsetBuffer; i < nextOffset; i++) {
        accum += input[i];
        count++;
      }
      const avg = count > 0 ? accum / count : 0;
      const clamped = Math.max(-1, Math.min(1, avg));
      out[offsetResult] = clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff;
      offsetResult++;
      offsetBuffer = nextOffset;
    }
    return out.buffer;
  }

  async function startMicrophone() {
    if (micStream) return;
    const c = ensureAudioCtx();
    micStream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
    });
    micSource = c.createMediaStreamSource(micStream);
    // 1024 frames @ 24 kHz ~= 42ms ultra-snappy audio packet streaming (2x lower latency!)
    micProcessor = c.createScriptProcessor(1024, 1, 1);
    micProcessor.onaudioprocess = (ev) => {
      if (!activeSession || R.muted || !ws || ws.readyState !== WebSocket.OPEN) return;
      const ch = ev.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < ch.length; i++) sumSq += ch[i] * ch[i];
      const rms = Math.sqrt(sumSq / ch.length);
      R.micLevel = Math.min(1, rms * 4.8);
      const pcm = downsampleFloat32ToInt16(ch, c.sampleRate, 16000);
      try { ws.send(pcm); } catch {}
    };
    const silentGain = c.createGain();
    silentGain.gain.value = 0;
    micSource.connect(micProcessor);
    micProcessor.connect(silentGain);
    silentGain.connect(c.destination);
  }

  function stopMicrophone() {
    try { if (micProcessor) micProcessor.disconnect(); } catch {}
    try { if (micSource) micSource.disconnect(); } catch {}
    if (micStream) {
      for (const tr of micStream.getTracks()) {
        try { tr.stop(); } catch {}
      }
    }
    micProcessor = null;
    micSource = null;
    micStream = null;
    R.micLevel = 0;
  }

  function ensureGatewaySocket() {
    return new Promise((resolve, reject) => {
      if (!gatewayUrl) return reject(new Error("Voice gateway URL is not ready yet."));
      if (ws && ws.readyState === WebSocket.OPEN) return resolve(ws);
      try { if (ws) ws.close(); } catch {}
      ws = new WebSocket(gatewayUrl);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => resolve(ws);
      ws.onerror = () => reject(new Error("Could not connect to local voice bridge."));
      ws.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          queuePcm24k(ev.data);
          return;
        }
        let msg;
        try { msg = JSON.parse(ev.data); } catch { return; }
        switch (msg.type) {
          case "ready":
            R.voiceName = msg.voice || R.voiceName;
            R.modelName = msg.model || R.modelName;
            setVisualState("listening");
            break;
          case "state":
            if (msg.state === "listening") transcriptBufOut = "";
            setVisualState(msg.state);
            break;
          case "transcript_in":
            setCaption(msg.text);
            break;
          case "transcript_out":
            transcriptBufOut += msg.text;
            setCaption(transcriptBufOut);
            break;
          case "interrupted":
            flushPlayback();
            transcriptBufOut = "";
            setVisualState("listening");
            break;
          case "tool_start":
            setVisualState("working");
            setToolLine(`⚡ ${msg.label || msg.name}…`);
            break;
          case "tool_done":
            setToolLine(msg.ok ? `✓ ${msg.summary || msg.name}` : `✕ ${msg.summary || msg.name}`);
            break;
          case "voice_changed":
            R.voiceName = msg.voice || R.voiceName;
            break;
          case "error":
            setVisualState("error");
            // Even when captions are off, briefly surface fatal errors so user knows why voice failed
            if (!R.showCaptions && msg.message) {
              capLine.textContent = msg.message;
              capLine.hidden = false;
              capTool.hidden = true;
              captionsBox.hidden = false;
            } else {
              setCaption(msg.message || "Voice error");
            }
            break;
          case "ended":
            activeSession = false;
            stopMicrophone();
            const waitMs = audioCtx ? Math.max(0, Math.min(3500, (playCursor - audioCtx.currentTime) * 1000 + 220)) : 300;
            setTimeout(() => {
              if (!activeSession) {
                hideStage();
                postHost({ t: "voice_overlay_hidden", reason: msg.reason || "ended" });
              }
            }, msg.reason === "stopped" ? 100 : waitMs);
            break;
        }
      };
      ws.onclose = () => {
        if (activeSession) {
          activeSession = false;
          stopMicrophone();
          hideStage();
          postHost({ t: "voice_overlay_hidden", reason: "closed" });
        }
      };
    });
  }

  async function startVoiceCall(opts) {
    const seq = ++callSeq;
    const o = opts || {};
    R.demoMode = false;
    R.muted = false;
    btnMute.classList.remove("muted");
    btnMute.setAttribute("aria-pressed", "false");
    transcriptBufOut = "";
    setToolLine("");
    setCaption("");
    showStage();
    setVisualState("connecting");
    playWakeChime(true);

    try {
      // 1. Connect/reuse pre-warmed loopback socket and IMMEDIATELY trigger Gemini Live handshake
      //    BEFORE waiting for getUserMedia(), shaving 300-500ms off first-reply startup!
      await ensureGatewaySocket();
      if (seq !== callSeq) return;
      activeSession = true;
      ws.send(JSON.stringify({
        type: "start",
        reason: o.reason || "call",
        model: o.model || undefined,
        voice: o.voice || undefined,
        prompt: o.prompt || undefined,
      }));
      // 2. Open microphone in parallel while Rust finishes Gemini TLS/setupComplete
      //    (Rust buffers early PCM chunks until setupComplete arrives so zero words are lost!)
      await startMicrophone();
      if (seq !== callSeq) {
        stopMicrophone();
        return;
      }
    } catch (err) {
      if (seq !== callSeq) return;
      activeSession = false;
      stopMicrophone();
      setVisualState("error");
      capLine.textContent = String(err && err.message ? err.message : err);
      capLine.hidden = false;
      capTool.hidden = true;
      captionsBox.hidden = false;
      setTimeout(() => {
        if (seq === callSeq && !activeSession) {
          hideStage();
          postHost({ t: "voice_overlay_hidden", reason: "error" });
        }
      }, 4500);
    }
  }

  function stopVoiceCall() {
    callSeq++;
    activeSession = false;
    R.demoMode = false;
    flushPlayback();
    stopMicrophone();
    playWakeChime(false);
    try {
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "stop" }));
      }
    } catch {}
    hideStage();
    postHost({ t: "voice_overlay_hidden", reason: "stopped" });
  }

  // ---------- Hover Controls ----------
  function toggleMute() {
    R.muted = !R.muted;
    btnMute.classList.toggle("muted", R.muted);
    btnMute.setAttribute("aria-pressed", R.muted ? "true" : "false");
    btnMute.title = R.muted ? "Unmute microphone" : "Mute microphone";
  }
  btnMute.addEventListener("click", (e) => { e.stopPropagation(); toggleMute(); });
  btnClose.addEventListener("click", (e) => { e.stopPropagation(); stopVoiceCall(); });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") stopVoiceCall();
  });

  // ---------- Host Messages from Rust WebView2 ----------
  function onHostMessage(msg) {
    if (!msg || typeof msg !== "object") return;
    switch (msg.t) {
      case "voice_init":
        gatewayUrl = msg.ws_url || "";
        if (msg.voice) R.voiceName = msg.voice;
        if (msg.model) R.modelName = msg.model;
        if (typeof msg.show_captions === "boolean") {
          R.showCaptions = msg.show_captions;
          syncCaptionsVisibility();
        }
        // Pre-warm the local loopback WebSocket immediately so first call has 0ms local connect latency!
        if (gatewayUrl) {
          ensureGatewaySocket().catch(() => {});
        }
        break;
      case "voice_config":
        if (typeof msg.show_captions === "boolean") {
          R.showCaptions = msg.show_captions;
          syncCaptionsVisibility();
        }
        if (msg.voice) R.voiceName = msg.voice;
        if (msg.model) R.modelName = msg.model;
        break;
      case "voice_start":
        if (msg.voice) R.voiceName = msg.voice;
        if (msg.model) R.modelName = msg.model;
        if (typeof msg.show_captions === "boolean") R.showCaptions = msg.show_captions;
        startVoiceCall(msg);
        break;
      case "voice_stop":
        stopVoiceCall();
        break;
      case "voice_demo":
        R.demoMode = true;
        if (msg.voice) R.voiceName = msg.voice;
        if (typeof msg.show_captions === "boolean") R.showCaptions = msg.show_captions;
        showStage();
        setVisualState(msg.state || "speaking");
        setCaption(msg.caption || "Walaikum Assalam! Main aapke LS Code sessions monitor aur control kar sakta hoon.");
        setToolLine(msg.tool || "⚡ Checking active LS Code sessions");
        R.spkLevel = 0.68;
        playWakeChime(true);
        break;
    }
  }

  // Cross-platform host->overlay message bridge (macOS WKWebView & Linux WebKitGTK use evaluate_script).
  window.__lsVoiceRecv = function (raw) {
    const data = typeof raw === "string" ? (() => { try { return JSON.parse(raw); } catch { return null; } })() : raw;
    onHostMessage(data);
  };
  if (window.chrome && window.chrome.webview) {
    window.chrome.webview.addEventListener("message", (ev) => {
      window.__lsVoiceRecv(ev.data);
    });
  }

  // Preview hook for visual verification
  window.__LS_VOICE_PREVIEW__ = function (state, opts) {
    const o = opts || {};
    R.demoMode = true;
    R.showCaptions = !!o.captions;
    R.muted = !!o.muted;
    btnMute.classList.toggle("muted", R.muted);
    stage.classList.toggle("force-controls", !!o.hover);
    if (o.voice) R.voiceName = o.voice;
    showStage();
    setVisualState(state || "speaking");
    setCaption(o.caption || "");
    setToolLine(o.tool || "");
    if (state === "speaking") R.spkLevel = 0.78;
    if (state === "listening") R.micLevel = 0.58;
  };

  const params = new URLSearchParams(window.location.search);
  if (params.has("preview")) {
    stage.style.transition = "none";
    window.__LS_VOICE_PREVIEW__(params.get("preview") || "speaking", {
      captions: params.get("captions") === "1",
      hover: params.get("hover") === "1",
      muted: params.get("muted") === "1",
      caption: params.get("caption") || "Walaikum Assalam! Opus 5.5 ne tests pass kar liye hain.",
      tool: params.get("tool") || "",
      voice: params.get("voice") || "Aoede",
    });
  }

  postHost({ t: "voice_overlay_ready" });
})();
