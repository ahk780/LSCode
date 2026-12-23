// A scheduled task in LS Code's window, tried for real against the test stack: its runs are kept
// with the task (Settings), never among the user's conversations, neither while one is under way
// nor afterwards; a run can be opened and read; carrying on in it starts a conversation of the
// user's own and leaves the task's saved run alone.
// Run (with the test window up, started fresh): node dev/app-sched.mjs <the test home>
import { existsSync, statSync, readFileSync } from "node:fs";
import { join } from "node:path";
const HOME = process.argv[2];
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (fn, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await fn()) return true; } catch {} await sleep(300); } return false; };
const key = async (k, code, vk, text) => { await send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) }); await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk }); };
const say = async (text) => { await js(`(()=>{const i=document.getElementById('input');i.focus();i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'))})()`); await key("Enter", "Enter", 13, "\r"); };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 500)}`); };

const TASK = "RUN: ping -n 7 127.0.0.1";
// What the window knows: the scheduled tasks, the saved conversations, and the sessions at work.
const jobs = async () => { await js(`post({ t: "q", what: "schedules" })`); await sleep(350); return JSON.parse(await js(`JSON.stringify((S.data || {}).schedules || [])`)); };
const lists = async () => { await js(`post({ t: "sessions" })`); await sleep(450); return JSON.parse(await js(`JSON.stringify({ saved: S.sessions.map((s) => ({ id: s.id, title: s.title })), running: S.running.map((r) => ({ title: r.title, saved: r.saved })), rows: [...document.querySelectorAll('#sessions .session')].map((r) => r.innerText.replace(/\\s+/g, ' ').trim()) })`)); };
const mine = (l) => ({ saved: l.saved.filter((s) => s.title.startsWith("RUN: ping")), running: l.running.filter((r) => r.title.startsWith("RUN: ping")), rows: l.rows.filter((r) => r.includes("RUN: ping")) });
const mtime = (f) => (existsSync(f) ? statSync(f).mtimeMs : 0);

await until(() => js(`typeof S !== 'undefined' && !!S.state && !!S.data && !document.getElementById('shell').hidden`));
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
// Anything left from an earlier run goes first.
for (const j of (await jobs()).reverse()) { await js(`post({ t: "do", what: "schedule_remove", n: ${j.n} })`); await sleep(300); }
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);

// ---- A task is scheduled and started ----
await js(`post({ t: "do", what: "schedule_add", when: "every 6h", task: ${JSON.stringify(TASK)} })`);
check("the task is scheduled", await until(async () => (await jobs()).length === 1), await jobs());
const job = (await jobs())[0];
check("a task that has not run has no run to open", job && !job.run && !job.running && !job.ran, job);
await js(`post({ t: "do", what: "schedule_run", n: 1 })`);
check("the run starts by itself, in the background", await until(async () => (await jobs())[0]?.running, 45000), await jobs());

// ---- While it runs it is nobody's conversation ----
await sleep(2500);
let l = mine(await lists());
check("while it runs, it is not among the sessions at work in the list", l.running.length === 0 && l.rows.length === 0, l);
await js(`document.getElementById('open-settings').click()`); await sleep(500);
await js(`[...document.querySelectorAll('#settings-nav button')].find((b) => b.textContent.includes('Scheduled')).click()`); await sleep(900);
check("Settings shows the task as running now", await until(() => js(`document.querySelector('.sched .sched-state')?.textContent === 'Running now'`), 8000), await js(`document.querySelector('.sched')?.innerText || 'no card'`));
check("the run ends and its report is kept on the task", await until(async () => { const j = (await jobs())[0]; return j && !j.running && !!j.last; }, 90000), await jobs());

// ---- Afterwards it is still nobody's conversation, and is opened from the task ----
l = mine(await lists());
check("after it has run, it is not among the saved conversations either", l.saved.length === 0 && l.rows.length === 0, l);
const slot = (await jobs())[0].run;
const file = join(HOME, "sessions", `${slot}.json`);
check("the run is saved under the task's own slot", /^s_sched_[0-9a-f]{8}$/.test(slot || "") && existsSync(file), slot);
check("the task's card says when it ran, what it reported, and offers the run", await until(() => js(`(() => { const c = document.querySelector('.sched'); return !!c && c.innerText.includes('Last run') && c.innerText.includes('What it reported') && [...c.querySelectorAll('.btn')].some((b) => b.textContent === 'Open the last run'); })()`), 8000), await js(`document.querySelector('.sched')?.innerText || 'no card'`));
const before = mtime(file);
await js(`[...document.querySelectorAll('.sched .btn')].find((b) => b.textContent === 'Open the last run').click()`);
check("the run opens on screen, as it happened", await until(() => js(`document.getElementById('settings').hidden && [...document.querySelectorAll('.msg-user')].some((m) => m.textContent.startsWith('RUN: ping')) && (S.state.session || '').startsWith('s_sched_')`), 15000), await js(`JSON.stringify({ session: S.state.session, feed: document.getElementById('feed').innerText.slice(0, 200) })`));
// Looking at it, and changing something about the session, writes nothing to the task's run.
await js(`document.querySelector('#mode button[data-mode="auto-edit"]').click()`); await sleep(600);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(2500);
check("reading the run changes nothing on disk", mtime(file) === before, { before, now: mtime(file) });
l = mine(await lists());
check("and it is listed only as what is on screen", l.saved.length === 0 && l.rows.length === 1 && / Now /.test(l.rows[0]), l);

// ---- Carrying on in it starts a conversation of the user's own ----
await say("And what did the last line say?");
check("writing in it makes it a conversation of the user's own", await until(() => js(`!!S.state.session && !S.state.session.startsWith('s_sched_') && document.getElementById('status').hidden && [...document.querySelectorAll('.note')].some((n) => n.textContent.includes('a conversation of your own'))`), 60000), await js(`JSON.stringify({ session: S.state.session, notes: [...document.querySelectorAll('.note')].map((n) => n.textContent.slice(0, 80)) })`));
const own = await js(`S.state.session`);
await until(async () => mine(await lists()).saved.length === 1, 10000);
l = mine(await lists());
check("it is saved and listed once, as theirs", l.saved.length === 1 && l.saved[0].id === own && l.rows.length === 1, l);
check("the task's saved run is as it was", mtime(file) === before && existsSync(file), { before, now: mtime(file) });

// ---- The next run replaces the task's run and leaves the user's conversation alone ----
const ownFile = join(HOME, "sessions", `${own}.json`);
const ownBefore = mtime(ownFile);
await js(`post({ t: "do", what: "schedule_run", n: 1 })`);
check("the task runs again", await until(async () => (await jobs())[0]?.running, 45000));
await until(async () => { const j = (await jobs())[0]; return j && !j.running; }, 90000);
check("its run is written over the one before", mtime(file) > before, { before, now: mtime(file) });
const kept = existsSync(ownFile) ? JSON.parse(readFileSync(ownFile, "utf8")) : null;
check("the user's conversation is untouched by it", !!kept && mtime(ownFile) === ownBefore && kept.transcript.some((e) => e.UserMessage === "And what did the last line say?"), { ownBefore, now: mtime(ownFile) });
l = mine(await lists());
check("and the list still has one conversation of that name, not two", l.saved.length === 1 && l.running.length === 0 && l.rows.length === 1, l);

// ---- A task that is removed takes its run with it ----
await js(`post({ t: "do", what: "schedule_remove", n: 1 })`);
check("removing the task removes its saved run", await until(() => !existsSync(file), 8000) && (await jobs()).length === 0);

console.log(`\n${ok} passed, ${bad} failed`);
ws.close();
process.exit(bad ? 1 : 0);
