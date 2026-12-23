// A task list is the conversation's own. A list set in one folder must not be left in the panel in
// the next: not when another project's conversation is opened from the list, not when a new
// conversation is started, and not when a task in another folder is still working in the background.
// A list belongs to one conversation only; an older one cannot put it over another.
import { writeFileSync, mkdirSync } from "node:fs";
const PORT = process.env.APP_PORT || "9333";
const [A, B] = [process.argv[2], process.argv[3]];
mkdirSync(B, { recursive: true });
const win = (p) => p.replace(/\//g, "\\");
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(120); } return false; };
const shot = async (name) => writeFileSync(`${name}.png`, Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const full = async () => { await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(400); };
const ready = () => until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.state`, 30000);
const refresh = async () => { await js(`post({t:'sessions'})`); await sleep(800); };
const chip = () => js(`document.getElementById('project-chip')?.textContent`);
// What the panel above the message box says, if it is on screen at all.
const plan = () => js(`document.getElementById('plan').hidden ? '(hidden)' : document.querySelector('.plan-now')?.textContent + ' | ' + document.querySelector('.plan-count')?.textContent`);
// The whole panel, so which step is named as current does not matter.
const all = () => js(`JSON.stringify((S.plan || []).map((i) => i.state + " " + i.text))`);
// The row of a conversation in `aproj` (never one of this project, whatever is on screen).
const inA = `[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.pname').textContent==='aproj')`;
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 400)}`); };

await ready();
// The tests' own model, which answers on command.
await js(`post({t:'model',id:'ls-mock'})`);
await until(`S.state && S.state.model === 'ls-mock'`, 8000);
await sleep(400);
await full();

// A task with a plan in A.
await say("QUIETLY PLAN: 0 | One in A | Two in A | Three in A; DO: Checking the version | git --version; PLAN: 1 | One in A | Two in A | Three in A");
check("a plan is set in A and shown", await until(`!document.getElementById('plan').hidden && /One in A/.test(document.querySelector('.plan-now').textContent)`, 30000), await plan());
await idle();

// A conversation in another project: its own list must not carry A's plan.
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
check("moving to another project empties the panel at once", await until(`document.getElementById('plan').hidden && document.getElementById('project-chip')?.textContent === 'bproj'`, 20000), (await chip()) + " / " + await plan());
await ready();
await say("ECHO: hello from B");
await idle();
check("after a task in B the panel is still empty", (await all()) === "[]", await all());

// Going back to A brings A's own list, not an empty panel and not B's.
await refresh();
await js(`${inA}.querySelector('.open').click()`);
check("A is opened again", await until(`document.getElementById('project-chip')?.textContent === 'aproj'`, 20000), await chip());
await sleep(1200);
check("and A's own plan is back", (await all()).includes("One in A") && (await all()).includes("Three in A"), await plan());
await shot("app-20-plan-own");

// New conversation: nothing of another conversation's plan, even though it is not finished.
await sleep(1200);
await js(`document.getElementById('new-session').click()`);
check("a new conversation starts with an empty panel", await until(`document.getElementById('plan').hidden && !/One in A/.test(document.getElementById('plan').innerText)`, 20000), await plan());
await ready();

// A long task in A, still working in the background, must not put its list on B.
await refresh();
await js(`${inA}.querySelector('.open').click()`);
await until(`document.getElementById('project-chip')?.textContent === 'aproj'`, 20000);
await ready(); await full();
await say("QUIETLY PLAN: 0 | Long A one | Long A two; DO: Checking the version | git --version; PLAN: 1 | Long A one | Long A two; WAIT: 6");
await until(`!document.getElementById('status').hidden`, 20000);
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
check("a new conversation in B while A is still at work clears the panel", await until(`document.getElementById('plan').hidden && document.getElementById('project-chip')?.textContent === 'bproj'`, 20000), (await chip()) + " / " + await plan());
await ready();
// A moves its plan on while it works in the background.
await sleep(4000);
check("A's later change, made while it works elsewhere, is not put over B", await js(`document.getElementById('plan').hidden`), await plan());
await until(`document.getElementById('status').hidden`, 90000);
await refresh();

// Back in A its finished list is there; a fresh task starts from a clean sheet.
await js(`${inA}.querySelector('.open').click()`);
await until(`document.getElementById('project-chip')?.textContent === 'aproj'`, 20000);
await sleep(1200);
const back = await all();
check("A's list is shown again when A is opened", /Long A one/.test(back) && /Long A two/.test(back), back);
await ready(); await full();
await say("QUIETLY PLAN: 0 | Fresh one | Fresh two; DO: Checking the version | git --version; PLAN: 1 | Fresh one | Fresh two");
await until(`!document.getElementById('status').hidden`, 20000);
await sleep(1200);
const fresh = await all();
check("a new task here does not show the old list's steps", /Fresh one/.test(fresh) && !/Long A/.test(fresh), fresh);
await idle();
await shot("app-21-plan-fresh");
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
