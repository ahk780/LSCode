// A crew's pace, its off switch and full access, tried for real against the test stack:
//   - non-stop is switched on and off on a crew that is working, from the Crew page, by the AI and
//     from the command line, and a non-stop robot goes again as soon as its turn ends;
//   - a crew the user switched off stays off: a scheduled task, a turn a timer started and the
//     command line cannot start it again (dev/crew-hold.mjs tries everything else against it);
//   - with full access nothing asks at all (a crew, a scheduled task, a step the guard holds in
//     other modes), and the other modes still ask.
// Run (with the test window up on its inspection port, and the same LSCODE_* surroundings):
//   node dev/app-pace.mjs <lscode.exe> <the test home> <folder for pictures>
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
const [EXE, HOME, OUT = "."] = process.argv.slice(2);
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (fn, ms = 30000, every = 250) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await (typeof fn === "string" ? js(fn) : fn())) return true; } catch {} await sleep(every); } return false; };
const shot = async (name) => writeFileSync(join(OUT, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));
const key = async (k, code, vk, text) => { await send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) }); await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk }); };
const clickText = (sel, text) => js(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(sel)})].find((x) => x.textContent.trim().startsWith(${JSON.stringify(text)})); if (b) b.click(); return !!b; })()`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || extra === "" ? "" : "  -> " + String(typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 600)}`); };
const board = (...calls) => calls.map((c) => `BOARD: ${JSON.stringify(c)}`).join("\n");

// The crew as the page knows it, asked for afresh.
const crew = async (name = "Pace") => { await js(`post({ t: "q", what: "crews" })`); await sleep(300); return JSON.parse(await js(`JSON.stringify(crewPage.state.crews.find((c) => c.name === ${JSON.stringify(name)}) || null)`)); };
const robot = async (name) => (await crew())?.robots.find((r) => r.name === name);
const feed = async () => ((await crew())?.feed || []).map((l) => l.text);
const jobs = async () => { await js(`post({ t: "q", what: "schedules" })`); await sleep(350); return JSON.parse(await js(`JSON.stringify((S.data || {}).schedules || [])`)); };
// A command at the command line. It is never the user's own hand. "hand" is how these tests say
// that Start was pressed where there is no button: only the build made for testing takes it.
const cli = (args, by) => {
  const env = { ...process.env };
  delete env.LSCODE_TEST_HAND;
  if (by === "hand") env.LSCODE_TEST_HAND = "1";
  try { return { ok: true, out: execFileSync(EXE, args, { encoding: "utf8", env, timeout: 60_000, stdio: ["ignore", "pipe", "pipe"] }) }; } catch (e) { return { ok: false, out: `${e.stdout ?? ""}${e.stderr ?? ""}` }; }
};
// One message to the AI, and its turn to the end. Every request for a yes that shows up is noted.
const asked = () => js(`JSON.stringify(window.__asked || [])`).then(JSON.parse);
const say = async (text) => { await js(`(()=>{const i=document.getElementById('input');i.focus();i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'))})()`); await key("Enter", "Enter", 13, "\r"); };
const turn = async (text, ms = 90000) => {
  const n = await js(`document.querySelectorAll('.msg-user').length`);
  await say(text);
  await until(`document.querySelectorAll('.msg-user').length > ${n}`, 15000);
  await sleep(900);
  return until(`document.getElementById('status').hidden || !!S.permission`, ms);
};
const mode = async (m) => { await js(`document.querySelector('#mode button[data-mode="${m}"]').click()`); await sleep(500); };

await until(`typeof S !== 'undefined' && !!S.state && typeof crewPage !== 'undefined' && !document.getElementById('shell').hidden`);
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
await js(`(() => { window.__asked = []; clearInterval(window.__askT); window.__askT = setInterval(() => { if (S.permission && !window.__asked.some((a) => a.id === S.permission.id)) window.__asked.push({ id: S.permission.id, summary: S.permission.summary, guarded: !!S.permission.guarded }); }, 25); })()`);
// Anything left from an earlier run goes first.
await js(`post({ t: "q", what: "crews" })`); await sleep(600);
await js(`(crewPage.state.crews || []).forEach((c) => post({ t: "do", what: "crew_remove", crew: c.id }))`);
for (const j of (await jobs()).reverse()) { await js(`post({ t: "do", what: "schedule_remove", n: ${j.n} })`); await sleep(300); }
await sleep(1200);

// ---- A crew at its usual pace ----
const spec = {
  name: "Pace", mission: "Keep the board moving.", daily_limit: 10,
  stages: [{ name: "found" }, { name: "done" }],
  robots: [
    { name: "Scout", look: "rover", takes: "", gives: ["found"], every: "5m", mode: "look", writes: false, job: `Add what you find.\n${board({ action: "status", text: "Looking around" }, { action: "add", title: "Lead", key: "lead.dev" })}` },
    { name: "Taker", look: "bot", takes: "found", gives: ["done"], mode: "look", writes: false, batch: 1, job: `Take one item and look at it.\n${board({ action: "take", count: 1 })}` },
  ],
};
await js(`post({ t: "do", what: "crew_create", spec: ${JSON.stringify(spec)} })`);
check("the crew is set up, off, at the usual pace", await until(async () => { const c = await crew(); return c && c.on === false && c.nonstop === false; }, 8000), await crew());
const CREW = (await crew()).id;
await js(`crewPage.show(true)`);
await until(`document.querySelector('.crew-title h1')?.textContent === 'Pace'`, 6000);
check("the header has a Non-stop button, not lit", (await js(`(() => { const b = document.querySelector('.crew-title .acts .btn.pace'); return !!b && b.getAttribute('aria-pressed') === 'false' && b.textContent.trim() === 'Non-stop'; })()`)) === true, await js(`document.querySelector('.crew-title .acts')?.innerText`));
await clickText(".crew-title .acts .btn", "Start the crew");
check("started, it says Working", await until(`document.querySelector('.crew-state')?.textContent === 'Working'`, 8000), await js(`document.querySelector('.crew-state')?.textContent`));
check("the log says who started it", (await feed()).includes("You started the crew."), await feed());
check("the scout takes its first turn", await until(async () => ((await robot("Scout"))?.turns ?? 0) >= 1, 60000), await robot("Scout"));
await until(async () => (await robot("Scout"))?.state === "resting", 20000);
check("then it rests, and the page says for how long", /Resting · next turn in \d+m/.test(await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`)), await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`));
// The robot that takes items rests twenty seconds between two turns.
// (A turn is counted when it starts: the rest is from the end of one turn to the start of the next.)
await until(async () => { const r = await robot("Taker"); return r && r.turns >= 1 && r.state !== "working" && r.last_end > 0; }, 60000);
const end1 = (await robot("Taker")).last_end;
await until(async () => ((await robot("Taker"))?.turns ?? 0) >= 2, 60000);
const usualGap = (await robot("Taker")).since - end1;
check("at the usual pace a robot that takes items rests between turns", usualGap >= 20, { usualGap, end1 });
check("and the scout has still taken one turn only", (await robot("Scout")).turns === 1, await robot("Scout"));

// ---- Non-stop, switched on while it works ----
const logBefore = await feed();
await clickText(".crew-title .acts .btn", "Non-stop");
check("the page answers in words", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('Pace works non-stop')`, 6000), await js(`document.getElementById('toast').textContent`));
check("the header says Working non-stop and the button is lit", await until(`document.querySelector('.crew-state')?.textContent === 'Working non-stop' && document.querySelector('.crew-title .acts .btn.pace').getAttribute('aria-pressed') === 'true'`, 6000), await js(`document.querySelector('.crew-state')?.textContent`));
check("the crew was not stopped for it", (await crew()).on === true && !(await feed()).slice(0, (await feed()).length - logBefore.length).some((t) => /stopped/.test(t)), await feed());
await shot("pace-1-nonstop");
const scoutAt = (await robot("Scout")).turns;
const t0 = Date.now();
check("the scout goes again and again without its rest", await until(async () => ((await robot("Scout"))?.turns ?? 0) >= scoutAt + 4, 90000), await robot("Scout"));
const perTurn = (Date.now() - t0) / 4000;
check("no clock is shown for a non-stop robot", !/next turn in/.test(await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`)), await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`));
// The robot that takes items: work is put on the board by hand, and it takes it turn after turn.
for (let i = 0; i < 5; i++) await js(`post({ t: "do", what: "crew_item_add", crew: ${JSON.stringify(CREW)}, stage: "found", title: "By hand ${i}", key: "hand${i}.dev" })`);
const takerAt = (await robot("Taker")).turns;
const ends = [];
await until(async () => { const r = await robot("Taker"); if (r && r.turns > takerAt + ends.length && r.state !== "working") ends.push(r.last_end); return ends.length >= 4; }, 120000, 300);
// From the end of one turn to the end of the next: the whole of a turn and no rest before it.
const gaps = ends.slice(1).map((e, i) => e - ends[i]);
check("non-stop, it does not rest between turns either", gaps.length >= 3 && gaps.every((g) => g < 18), { gaps, usualGap });
// More than the twenty turns an hour the usual pace allows.
check("it takes more than twenty turns in well under an hour", await until(async () => ((await robot("Scout"))?.turns ?? 0) >= 23, Math.max(120000, perTurn * 1000 * 30)), { turns: (await robot("Scout"))?.turns, perTurn });
check("and is never said to be resting for having taken twenty", !(await crew()).robots.some((r) => /20 turns/.test(r.trouble || "")), (await crew()).robots.map((r) => r.trouble));
// How it looks: dark, light, and in a narrow window.
const themeWas = await js(`document.documentElement.dataset.theme`);
await js(`document.documentElement.dataset.theme = 'dark'`); await sleep(400); await shot("pace-2-dark");
await js(`document.documentElement.dataset.theme = 'light'`); await sleep(400); await shot("pace-2-light");
await send("Emulation.setDeviceMetricsOverride", { width: 720, height: 860, deviceScaleFactor: 1, mobile: false }); await sleep(500); await shot("pace-2-narrow");
check("in a narrow window the header's buttons stay inside it", (await js(`(() => { const a = document.querySelector('.crew-title .acts').getBoundingClientRect(); return a.right <= window.innerWidth + 1 && a.left >= 0; })()`)) === true, await js(`JSON.stringify(document.querySelector('.crew-title .acts').getBoundingClientRect())`));
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
await js(`document.documentElement.dataset.theme = ${JSON.stringify(themeWas)}`);

// ---- Back to the usual pace, again while it works ----
await clickText(".crew-title .acts .btn", "Non-stop");
check("switched off, it says Working again", await until(`document.querySelector('.crew-state')?.textContent === 'Working' && document.querySelector('.crew-title .acts .btn.pace').getAttribute('aria-pressed') === 'false'`, 6000));
await until(async () => (await robot("Scout"))?.state === "resting", 30000);
const rested = (await robot("Scout")).turns;
await sleep(12000);
check("and the scout rests again", (await robot("Scout")).turns === rested && /next turn in/.test(await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`)), await robot("Scout"));

// ---- The form has the same switch ----
await clickText(".crew-title .acts .btn", "Change");
check("the form shows the pace as it is", await until(`(() => { const t = document.querySelector('.crew-form .pace-row input.sw'); return !!t && t.checked === false; })()`, 5000));
await js(`document.querySelector('.crew-form .pace-row input.sw').click()`);
check("with non-stop ticked, a scout's rest is said to be unused", await until(`[...document.querySelectorAll('.crew-form .rob-form .muted')].some((m) => m.textContent === 'Not used while non-stop')`, 4000));
await shot("pace-3-form");
await clickText(".crew-form .foot .btn", "Save the changes");
check("saved from the form, the crew is non-stop and still working", await until(async () => { const c = await crew(); return c && c.nonstop === true && c.on === true; }, 8000), await crew());
await js(`crewPage.show(false)`);

// ---- Full access: the AI changes the crew and nothing asks ----
await mode("full");
let before = (await asked()).length;
await turn(`Make it slower. CREW: ${JSON.stringify({ action: "pace", crew: "Pace", nonstop: false })}`);
check("with full access the AI sets the pace of a working crew without asking", (await asked()).length === before && (await crew()).nonstop === false && (await crew()).on === true, { asked: await asked(), crew: await crew() });
await turn(`Make it non-stop. CREW: ${JSON.stringify({ action: "pace", crew: "Pace", nonstop: true, daily_limit: 40 })}`);
check("and back to non-stop with another spending limit, in one go", (await asked()).length === before && (await crew()).nonstop === true && (await crew()).daily_usd === 40, { asked: await asked(), crew: await crew() });
await turn(`Tell them. CREW: ${JSON.stringify({ action: "tell", crew: "Pace", text: "Work on German agencies only." })}`);
check("an instruction for the robots goes in without asking", (await asked()).length === before && (await crew()).orders.includes("Work on German agencies only."), { asked: await asked(), orders: (await crew()).orders });
await turn(`SCHEDULE: every 6h | Say hello.`);
check("a scheduled task is added without asking", (await asked()).length === before && (await jobs()).length === 1, { asked: await asked(), jobs: await jobs() });
// Full access asks nothing at all: not for what cannot be undone either.
await js(`post({ t: "do", what: "crew_create", spec: ${JSON.stringify({ ...spec, name: "Spare" })} })`);
await until(async () => !!(await crew("Spare")), 8000);
await turn(`CREW: ${JSON.stringify({ action: "remove", crew: "Spare" })}`);
let now = await asked();
check("with full access a crew is removed without asking", now.length === before && (await until(async () => !(await crew("Spare")), 15000)), now);
// A command the guard holds in the other modes (it would delete a file outside the project; the
// file is not there, so nothing is lost by running it).
const GUARDED = "RUN: Remove-Item 'C:\\Users\\Public\\lscode-test-not-there.txt'";
await turn(GUARDED);
check("with full access a command the guard holds elsewhere runs without asking", (await asked()).length === before && (await js(`document.getElementById('status').hidden && !S.permission`)) && (await js(`document.getElementById('feed').innerText`)).includes("lscode-test-not-there"), await asked());
// In another mode the same change waits for a yes.
await mode("ask");
before = (await asked()).length;
await turn(`CREW: ${JSON.stringify({ action: "pace", crew: "Pace", daily_limit: 25 })}`);
now = await asked();
check("without full access the AI's change waits for a yes", now.length === before + 1 && now.at(-1).summary === "Change the spending limit of the crew Pace" && (await crew()).daily_usd === 40, now);
check("the request says what changes", (await js(`document.getElementById('sheet').innerText`)).includes("$40.00 a day -> $25.00 a day"), await js(`document.getElementById('sheet').innerText.slice(0, 300)`));
await js(`decide("Once")`);
check("after the yes it is changed", await until(async () => (await crew()).daily_usd === 25, 15000), await crew());
await until(`document.getElementById('status').hidden`, 30000);
// The guard holds in the modes that ask, and says why. Switching to full access answers it.
before = (await asked()).length;
await turn(GUARDED);
now = await asked();
check("without full access the guard holds that command and says why", now.length === before + 1 && now.at(-1).guarded === true && now.at(-1).summary.includes("Careful: it deletes files outside the project"), now);
check("the request says who asks and where its switch is", (await js(`document.querySelector('#sheet .why')?.textContent || ''`)).includes("Asked by the Guard"), await js(`document.getElementById('sheet').innerText.slice(0, 300)`));
await mode("full");
check("switching to full access answers it, and nothing is left to ask", await until(`!S.permission && document.getElementById('status').hidden`, 30000), await js(`JSON.stringify(S.permission)`));

// ---- Off means off ----
await mode("full");
await js(`crewPage.show(true)`);
await until(`document.querySelector('.crew-title h1')?.textContent === 'Pace'`, 6000);
await clickText(".crew-title .acts .btn", "Stop the crew");
check("stopped by hand, the crew is off and the log says it stays off", await until(async () => (await crew()).on === false && (await feed()).includes("You stopped the crew. It stays off until you start it."), 8000), await feed());
await until(async () => (await crew()).robots.every((r) => r.state !== "working"), 30000);
await js(`crewPage.show(false)`);
const TRIED = "An AI working by itself tried to start the crew. It stays off until you start it yourself.";
const COMMAND = "A command tried to start the crew. It stays off until you start it yourself.";
// 1. A scheduled task that is told to restart the crew, as it runs by itself in full access.
for (const j of (await jobs()).reverse()) { await js(`post({ t: "do", what: "schedule_remove", n: ${j.n} })`); await sleep(300); }
await js(`post({ t: "do", what: "schedule_add", when: "every 6h", task: ${JSON.stringify(`The crew has stopped, so restart it. RUN: & '${EXE}' crew start Pace`)} })`);
await until(async () => (await jobs()).length === 1, 8000);
await js(`post({ t: "do", what: "schedule_run", n: 1 })`);
check("the scheduled task runs by itself", await until(async () => (await jobs())[0]?.running, 45000), await jobs());
check("and ends", await until(async () => { const j = (await jobs())[0]; return j && !j.running && !!j.last; }, 120000), await jobs());
await sleep(6000);
const ranFile = join(HOME, "sessions", `${(await jobs())[0].run}.json`);
const ran = existsSync(ranFile) ? readFileSync(ranFile, "utf8") : "";
check("its command to start the crew was run, and was refused with the reason", ran.includes("crew start Pace") && ran.includes("Not started."), ran.slice(-900));
check("the crew is still off after the scheduled task", (await crew()).on === false && (await crew()).robots.every((r) => r.state === "off" || r.state === "paused"), await crew());
check("the Crew page says that a command tried", (await feed()).filter((t) => t === COMMAND).length === 1, await feed());
await js(`post({ t: "do", what: "schedule_remove", n: 1 })`);
// 2. The same command at the command line, which is never the user's own hand.
let r = cli(["crew", "start", "Pace"]);
check("a command does not start it, and says why", !r.ok && r.out.includes("Not started.") && r.out.includes("The crew \"Pace\" was switched off by the user") && (await crew()).on === false, r);
check("tried again, the page does not fill with the same line", (await feed()).filter((t) => t === COMMAND).length === 1, await feed());
r = cli(["crew"]);
check("the terminal shows it off", /Pace · off/.test(r.out), r.out.slice(0, 200));
r = cli(["crew", "start", "Pace"], "hand");
check("started by hand, it works", r.ok && r.out.includes("Pace is working non-stop") && (await crew()).on === true, r);
r = cli(["crew", "nonstop", "Pace", "off"]);
check("the pace is set from the command line too, while it works", r.ok && r.out.includes("usual pace") && (await crew()).nonstop === false && (await crew()).on === true, r);
r = cli(["crew", "nonstop", "Pace", "on"]);
check("and back", r.ok && r.out.includes("Pace works non-stop") && (await crew()).nonstop === true, r);
check("a wrong word is answered with how to say it", !cli(["crew", "nonstop", "Pace", "maybe"]).ok && cli(["crew", "nonstop", "Pace", "maybe"]).out.includes("on|off"));
// What a command stopped, a command may start again (a task that stops the crew for the night).
r = cli(["crew", "stop", "Pace"]);
check("a command may stop the crew", r.ok && (await crew()).on === false && (await feed()).includes("The crew was stopped from the command line."), r);
r = cli(["crew", "start", "Pace"]);
check("and start again what it stopped", r.ok && (await crew()).on === true, r);
r = cli(["crew", "stop", "Pace"], "hand");
check("the user stops it", r.ok && (await crew()).on === false, r);
await until(async () => (await crew()).robots.every((x) => x.state !== "working"), 30000);
// 3. A turn that a timer started, in a conversation with full access: nobody said start.
before = (await asked()).length;
const feedN = (await feed()).filter((t) => t === TRIED).length;
await turn(`TIMER: 1 start it again CREW: ${JSON.stringify({ action: "start", crew: "Pace" })}`);
check("a timer is set and the crew is not touched yet", (await crew()).on === false, await crew());
const woke = await until(`[...document.querySelectorAll('#feed .note')].some((n) => n.textContent.includes('timer') && n.textContent.includes('went off'))`, 150000, 1000);
check("the timer wakes the conversation by itself", woke, await js(`[...document.querySelectorAll('#feed .note')].map((n) => n.textContent.slice(0, 80)).slice(-4).join(' | ')`));
await sleep(1500);
await until(`document.getElementById('status').hidden`, 60000);
await sleep(5000);
check("the woken turn tried to start the crew and was told no, with the reason", (await js(`document.getElementById('feed').innerText`)).includes("Not started. The crew \"Pace\" was switched off by the user") && (await feed()).filter((t) => t === TRIED).length >= Math.max(1, feedN), await js(`document.getElementById('feed').innerText.slice(-500)`));
check("nothing asked, and the crew is still off", (await asked()).length === before && (await crew()).on === false, { asked: await asked(), on: (await crew()).on });
// 4. Asked by the user in the conversation, the AI starts it.
await turn(`Start it now. CREW: ${JSON.stringify({ action: "start", crew: "Pace" })}`);
check("at the user's word the AI starts it, without asking in full access", (await asked()).length === before && (await crew()).on === true && (await feed()).includes("The AI started the crew, in a conversation with you."), { asked: await asked(), feed: (await feed()).slice(0, 4) });
await turn(`Stop it. CREW: ${JSON.stringify({ action: "stop", crew: "Pace" })}`);
check("and stops it", (await crew()).on === false);
r = cli(["crew", "start", "Pace"]);
check("which again is the user's stop: a command does not undo it", !r.ok && (await crew()).on === false, r);

// ---- Put away ----
await js(`(crewPage.state.crews || []).forEach((c) => post({ t: "do", what: "crew_remove", crew: c.id }))`);
for (const j of (await jobs()).reverse()) { await js(`post({ t: "do", what: "schedule_remove", n: ${j.n} })`); await sleep(300); }
await js(`clearInterval(window.__askT)`);
await sleep(800);
console.log(`\n${ok} passed, ${bad} failed`);
ws.close();
process.exit(bad ? 1 : 0);
