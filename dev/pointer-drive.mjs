// The browser pointer and "a window for each AI", end to end: the real program, the real
// background service, a real browser window, against the local test site and its mock model.
//
//   LSCODE_API_URL=http://127.0.0.1:3000 LSCODE_HOME=<absolute test home> LSCODE_NO_DEFAULTS=1 LSCODE_NO_SOUND=1 \
//     node dev/pointer-drive.mjs <lscode.exe (a debug build)> <absolute project folder> [single|crew]
//
// Browser windows open on the screen while it runs (they are not brought to the front). The mock
// model does what BROWSER: [...] and BOARD: {...} in its task tell it to, so a task is its script.
// ls-mock needs tools on (in the site folder: node .local-test/resilience/mock-tools.mjs on).
//
// What it looks at is the browser itself, from outside: which windows there are, where they are,
// which tabs they hold, and what the pointer in each page says of itself.
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";

const [exe, project, only] = process.argv.slice(2);
const home = process.env.LSCODE_HOME;
if (!exe || !project || !home) {
  console.error("usage: LSCODE_HOME=<home> node dev/pointer-drive.mjs <lscode.exe> <project folder> [single|crew]");
  process.exit(2);
}
let passed = 0;
let failed = 0;
function ok(name, cond, extra) {
  if (cond) {
    passed += 1;
    console.log(`PASS ${name}`);
  } else {
    failed += 1;
    console.log(`FAIL ${name}${extra === undefined ? "" : `: ${typeof extra === "string" ? extra : JSON.stringify(extra)}`}`);
  }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (args, env = {}) => {
  const r = spawnSync(exe, args, { cwd: project, encoding: "utf8", env: { ...process.env, ...env }, timeout: 120_000 });
  return `${r.stdout ?? ""}${r.stderr ?? ""}`;
};
// A command that starts the background service is run without its output being read: the service
// would keep the pipe open, and the call would not come back until the service ended.
// Starting a crew here stands for the user's own hand: the build made for testing takes that.
const start = (args) => spawnSync(exe, args, { cwd: project, env: { ...process.env, LSCODE_TEST_HAND: "1" }, stdio: "ignore", timeout: 120_000 });
const COLOURS = ["#f0a63a", "#8f6cf0", "#4a8df0", "#1fb5a6", "#e3619f", "#3fbf7f"];

mkdirSync(project, { recursive: true });
mkdirSync(join(home, "crews"), { recursive: true });
const page = (title) => `<!doctype html><html><head><title>${title}</title></head><body style="margin:0;font-family:sans-serif">
<button id="a" style="position:absolute;left:220px;top:160px;width:160px;height:44px" onclick="document.getElementById('out').textContent='Pressed'">Alpha</button>
<button id="far" style="position:absolute;left:300px;top:2400px;width:160px;height:44px" onclick="document.getElementById('out').textContent='Far pressed'">Far away</button>
<p id="out" role="status" style="position:fixed;left:8px;bottom:4px;margin:0"></p><div style="height:3000px"></div></body></html>`;
writeFileSync(join(project, "pointer-page.html"), page("Pointer drive page"));
const settings = (more = {}) => writeFileSync(join(home, "settings.json"), JSON.stringify({ model_main: "ls-mock", model_fast: "ls-mock", model_judge: "ls-mock", model_subagent: "ls-mock", sounds_off: true, browser_own: true, ...more }));
const STATE = "JSON.stringify(window.__lsp?window.__lsp.state():null)";
// (No semicolon in either: the mock model reads its script up to the first one.)
const MIDDLE = "JSON.stringify((r=>[Math.round(r.left+r.width/2),Math.round(r.top+r.height/2)])(document.getElementById('a').getBoundingClientRect()))";

// ---------- One AI, run once ----------
// What the AI was given back for its browser steps is written out by a debug build.
const dump = join(home, "pointer-dump");
mkdirSync(dump, { recursive: true });
function once(name) {
  rmSync(join(dump, "last.txt"), { force: true });
  const steps = [{ do: "open", url: "pointer-page.html" }, { do: "click", name: "Alpha" }, { do: "js", code: STATE }, { do: "js", code: MIDDLE }, { do: "click", name: "Far away" }, { do: "scroll", to: "top" }];
  const began = Date.now();
  const out = run(["-p", `Do this in the browser. BROWSER: ${JSON.stringify(steps)}`, "--mode", "full", "--model", "ls-mock"], { LSCODE_BROWSER_DUMP: dump });
  const text = existsSync(join(dump, "last.txt")) ? readFileSync(join(dump, "last.txt"), "utf8") : "";
  const returned = [...text.matchAll(/The script returned:\n(.*)/g)].map((m) => { try { return JSON.parse(m[1]); } catch { return m[1]; } });
  console.log(`  ${name}: ${((Date.now() - began) / 1000).toFixed(1)} s; pointer ${JSON.stringify(returned[0])}`);
  return { text, state: returned[0], middle: returned[1], out };
}
if (only !== "crew") {
  run(["daemon", "stop"]);
  settings();
  let r = once("as it comes (tabs in one window)");
  ok("the steps ran", /1\. Opened/.test(r.text) && /Clicked \[/.test(r.text) && /Scrolled to the top/.test(r.text), r.text.slice(0, 400) || r.out.slice(0, 400));
  ok("in a tab behind the window's first tab, no pointer is drawn", r.state === null, r.state);

  settings({ browser_windows: true });
  r = once("a window of its own");
  ok("the steps ran in its own window", /Clicked \[/.test(r.text) && /Scrolled to the top/.test(r.text), r.text.slice(0, 400));
  ok("the pointer is drawn there", r.state && r.state.on === true && r.state.seen === true, r.state);
  ok("it is LS Code's, in LS Code's colour", r.state && r.state.name === "LS Code" && r.state.colour === COLOURS[0], r.state);
  ok("its tip is on the button that was clicked", r.state && r.middle && Math.abs(r.state.tip[0] - r.middle[0]) <= 1 && Math.abs(r.state.tip[1] - r.middle[1]) <= 1, [r.state && r.state.tip, r.middle]);
  ok("one click, one mark", r.state && r.state.presses === 1, r.state);

  settings({ browser_windows: true, browser_pointer_off: true });
  r = once("a window of its own, pointer switched off");
  ok("switched off in Settings, no pointer is drawn", r.state === null && /Clicked \[/.test(r.text), r.state);
  ok("the AI's own browser is closed when its run is over", !(await listening()));
}

// ---------- The browser, looked at from outside ----------
function endpoint() {
  try {
    const [port, path] = readFileSync(join(home, "browser", "DevToolsActivePort"), "utf8").trim().split(/\r?\n/);
    return `ws://127.0.0.1:${port.trim()}${path.trim()}`;
  } catch {
    return null;
  }
}
async function listening() {
  const ws = endpoint();
  if (!ws) return false;
  try {
    const s = new WebSocket(ws);
    const yes = await new Promise((r) => { s.onopen = () => r(true); s.onerror = () => r(false); setTimeout(() => r(false), 1500); });
    s.close();
    return yes;
  } catch {
    return false;
  }
}
/** Every page in the browser: its title, its window and where that is, and what its pointer says. */
async function look() {
  const ws = endpoint();
  if (!ws) return null;
  const sock = new WebSocket(ws);
  const opened = await new Promise((r) => { sock.onopen = () => r(true); sock.onerror = () => r(false); setTimeout(() => r(false), 2000); });
  if (!opened) return null;
  let next = 1;
  const pending = new Map();
  sock.onmessage = (m) => { const v = JSON.parse(m.data); if (v.id && pending.has(v.id)) { pending.get(v.id)(v); pending.delete(v.id); } };
  const call = (method, params = {}, sessionId) => new Promise((resolve) => { const id = next++; pending.set(id, (v) => resolve(v.result ?? null)); sock.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) })); setTimeout(() => { if (pending.delete(id)) resolve(null); }, 4000); });
  const out = [];
  const targets = (await call("Target.getTargets"))?.targetInfos?.filter((t) => t.type === "page" && !t.url.startsWith("devtools://")) ?? [];
  for (const t of targets) {
    const w = await call("Browser.getWindowForTarget", { targetId: t.targetId });
    const a = await call("Target.attachToTarget", { targetId: t.targetId, flatten: true });
    let state = null;
    if (a?.sessionId) {
      const r = await call("Runtime.evaluate", { expression: STATE, returnByValue: true }, a.sessionId);
      try { state = JSON.parse(r?.result?.value ?? "null"); } catch { state = null; }
      await call("Target.detachFromTarget", { sessionId: a.sessionId });
    }
    out.push({ target: t.targetId, title: t.title, url: t.url, window: w?.windowId, bounds: w?.bounds, pointer: state });
  }
  sock.close();
  return out;
}

// ---------- A crew: two robots, each with a window of its own ----------
if (only !== "single") {
  run(["daemon", "stop"]);
  await sleep(500);
  settings({ browser_windows: true });
  const file = join(home, "crews", "pointertest1.json");
  rmSync(file, { force: true });
  writeFileSync(join(project, "scout.html"), page("Scout page"));
  writeFileSync(join(project, "checker.html"), page("Checker page"));
  const read = () => JSON.parse(readFileSync(file, "utf8"));
  const board = (c) => `BOARD: ${JSON.stringify(c)}`;
  const browse = (file, secs) => `BROWSER: ${JSON.stringify([{ do: "open", url: file }, { do: "click", name: "Alpha" }, { do: "open", url: file, new_tab: true }, { do: "click", name: "Alpha" }, { do: "wait", seconds: secs }, { do: "click", name: "Far away" }])}`;
  const robot = (id, name, extra) => ({ id, name, look: "bot", never: "", every_minutes: 0, mode: "full", model: null, writes: false, batch: 5, paused: false, ...extra });
  writeFileSync(file, JSON.stringify({
    crew: {
      id: "pointertest1", name: "Pointer Test", mission: "Open two pages and press their buttons.", folder: project,
      stages: [{ name: "found", about: "", needs_ok: false }, { name: "done", about: "", needs_ok: false }],
      robots: [
        robot("scout001", "Scout", { takes: null, gives: ["found"], every_minutes: 30, job: `Add two things, then look at your page.\n${board({ action: "add", title: "First", key: "first" })}\n${board({ action: "add", title: "Second", key: "second" })}\n${browse("scout.html", 9)}` }),
        // One thing a turn, so two things give it two turns: the second must find the first's window.
        robot("check001", "Checker", { takes: "found", gives: ["done"], batch: 1, job: `Take one thing, look at your page, and finish it.\n${board({ action: "take", count: 1 })}\n${browse("checker.html", 6)}\n${board({ action: "move", item: 1, to: "done" })}\n${board({ action: "move", item: 2, to: "done" })}` }),
      ],
      on: false, daily_usd: 10, created: 1,
    },
    items: [], next_n: 1, status: {},
  }));
  start(["crew", "start", "pointertest1"]);
  ok("the crew starts", read().crew.on === true);

  // While the robots work: a window each, side by side, each with the robot's own pointer.
  const seen = { Scout: null, Checker: null };
  const windowsOf = { Scout: new Set(), Checker: new Set() };
  let both = null;
  const end = Date.now() + 150_000;
  let checkerTurns = 0;
  while (Date.now() < end) {
    const pages = await look();
    let crew = null;
    try { crew = read(); } catch { /* being rewritten */ }
    if (pages) {
      for (const [name, title] of [["Scout", "Scout page"], ["Checker", "Checker page"]]) {
        for (const p of pages.filter((p) => p.title === title)) {
          windowsOf[name].add(p.window);
          if (p.pointer && p.pointer.on) seen[name] = { ...p.pointer, window: p.window, bounds: p.bounds };
        }
      }
      const s = pages.find((p) => p.title === "Scout page"), c = pages.find((p) => p.title === "Checker page");
      if (s && c && !both) both = { scout: s, checker: c, windows: new Set(pages.map((p) => p.window)).size };
    }
    const st = crew?.status?.check001?.state ?? "";
    checkerTurns = Math.max(checkerTurns, crew?.status?.check001?.turns ?? 0);
    if (process.env.LSCODE_DRIVE_VERBOSE) console.log("  ", new Date().toISOString().slice(17, 23), "pages", pages ? pages.map((p) => `${p.title}:${p.pointer ? (p.pointer.on ? "ON" : "off") : "none"}`).join(", ") : "none", "| checker", st, "turns", crew?.status?.check001?.turns, "| scout", crew?.status?.scout001?.state, "| done", crew ? crew.items.filter((i) => i.stage === "done").length : "?");
    const done = crew && crew.items.filter((i) => i.stage === "done").length === 2 && crew.status?.scout001?.state !== "working" && st !== "working";
    if (done) break;
    await sleep(350);
  }
  let crew = read();
  ok("both robots did their work", crew.items.filter((i) => i.stage === "done").length === 2, crew.items.map((i) => `${i.title}:${i.stage}`));
  ok("the Checker had two turns", checkerTurns >= 2, checkerTurns);
  ok("each robot's page was open in the browser at the same time", !!both);
  ok("in a window each", both && both.scout.window !== both.checker.window, both && [both.scout.window, both.checker.window]);
  ok("side by side, not on top of each other", both && (both.scout.bounds.left !== both.checker.bounds.left || both.scout.bounds.top !== both.checker.bounds.top), both && [both.scout.bounds, both.checker.bounds]);
  ok("the Scout's pointer has its name and the first robot's colour", seen.Scout && seen.Scout.name === "Scout" && seen.Scout.colour === COLOURS[0], seen.Scout);
  ok("the Checker's pointer has its name and the second robot's colour", seen.Checker && seen.Checker.name === "Checker" && seen.Checker.colour === COLOURS[1], seen.Checker);
  ok("the Checker's second turn worked on in the window of its first", windowsOf.Checker.size === 1, [...windowsOf.Checker]);
  ok("the Scout kept to one window", windowsOf.Scout.size === 1, [...windowsOf.Scout]);

  // Their turns are over. Each robot's window is still there with one tab, and no pointer is left on it.
  await sleep(2500);
  const after = (await look()) ?? [];
  const mine = after.filter((p) => p.title === "Scout page" || p.title === "Checker page");
  console.log("  after the turns:", JSON.stringify(after.map((p) => ({ title: p.title, window: p.window, pointer: p.pointer && p.pointer.on }))));
  ok("each robot is left with one tab, in its window", mine.filter((p) => p.title === "Scout page").length === 1 && mine.filter((p) => p.title === "Checker page").length === 1, mine.map((p) => p.title));
  ok("the windows stayed where they were", mine.every((p) => (p.title === "Scout page" ? windowsOf.Scout : windowsOf.Checker).has(p.window)));
  ok("no pointer is left on a page nobody is working in", mine.every((p) => !p.pointer || p.pointer.on === false), mine.map((p) => p.pointer));

  // Switched off, the crew's browser goes with it.
  run(["crew", "stop", "pointertest1"]);
  let closed = false;
  for (let i = 0; i < 40 && !closed; i++) { await sleep(500); closed = !(await listening()); }
  ok("with the crew switched off, the browser the robots shared is closed", closed);
  run(["crew", "remove", "pointertest1"]);
  run(["daemon", "stop"]);
}

console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
