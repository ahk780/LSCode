// The AI's work shown for people who do not read commands: plain names, steps folded into one
// block, the plan with its bar, details behind a click, and the switch back to the full view.
import { writeFileSync } from "node:fs";
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(100); } return false; };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 120000); };
const shot = async (name) => writeFileSync(`${name}.png`, Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));
const feed = () => js(`document.getElementById('feed').innerText`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 400)}`); };

await until(`typeof S !== 'undefined' && !!S.state`);
await js(`(()=>{S.simple=true;store('simple',true)})()`);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);
const P = "Check the project | Change the file | Test it";
await say(`QUIETLY PLAN: 0 | ${P}; DO: Checking which files changed | git --version; RUN: ping -n 3 127.0.0.1; WRITE: steps-a.txt; PLAN: 2 | ${P}; DO: Running the tests | ping -n 5 127.0.0.1; PLAN: 3 | ${P}`);
check("the plan shows above the message box with what is being done", await until(`!document.getElementById('plan').hidden && document.querySelector('.plan-now').textContent === 'Check the project' && document.querySelector('.plan-count').textContent === '0 of 3'`, 20000), await js(`document.getElementById('plan').innerText`));
check("the steps are one block that says what is going on now", await until(`document.querySelector('.worklog.live .tool.running .tool-sum')?.textContent === 'Checking the connection'`, 30000), await js(`document.querySelector('.worklog')?.innerText`));
check("the status line says it in the same words", (await js(`document.getElementById('status-text').textContent`)) === "Checking the connection", await js(`document.getElementById('status-text').textContent`));
check("no command or output is in view while it works", !/git --version|ping -n|Reply from|Pinging/.test(await js(`document.querySelector('.worklog').innerText`)), await js(`document.querySelector('.worklog').innerText`));
await shot("steps-1-working");
check("the plan moves on and counts", await until(`document.querySelector('.plan-count')?.textContent === '2 of 3' && document.querySelector('.plan-now').textContent === 'Test it'`, 40000), await js(`document.getElementById('plan').innerText`));
await js(`document.querySelector('.plan-head').click()`);
check("the whole plan opens with a click", await js(`document.querySelectorAll('.plan-list > div').length === 3 && document.querySelectorAll('.plan-list .done').length === 2 && document.querySelectorAll('.plan-list .doing').length === 1`), await js(`document.getElementById('plan').innerText`));
await shot("steps-2-plan");
await idle(); await sleep(400);
const title = await js(`document.querySelector('.worklog .worklog-title').textContent`);
check("when the AI is done the block folds into one line that says what was done", (await js(`!document.querySelector('.worklog').classList.contains('live') && getComputedStyle(document.querySelector('.worklog-list')).display === 'none'`)) && /Changed 1 file and ran 3 commands/.test(title), title);
check("a finished plan goes away", await js(`document.getElementById('plan').hidden`));
await shot("steps-3-done");
await js(`document.querySelector('.worklog-head').click()`);
const names = await js(`[...document.querySelectorAll('.worklog .tool-sum')].map(e=>e.textContent)`);
check("opened, every step has a plain name", JSON.stringify(names) === JSON.stringify(["Checking which files changed", "Checking the connection", "Writing steps-a.txt", "Running the tests"]), JSON.stringify(names));
check("a changed file says how much changed", await js(`!!document.querySelector('.worklog .tool-delta .add')`));
await js(`document.querySelector('.worklog .tool-head').click()`);
const body = await js(`document.querySelector('.worklog .tool-body').innerText`);
check("the exact command and its answer are one click away", /The command/.test(body) && /git --version/.test(body) && /git version/.test(body) && !/Checking which files/.test(body), body);
await shot("steps-4-open");

// A step that fails is said calmly, with the reason behind a click.
await say("QUIETLY DO: Looking for a missing thing | cmd /c exit 3; RUN: ping -n 2 127.0.0.1; RUN: ping -n 2 127.0.0.2");
await idle(); await sleep(400);
const last = `[...document.querySelectorAll('.worklog')].pop()`;
check("a step that did not go through is marked, without alarm", /1 step had a problem/.test(await js(`${last}.querySelector('.worklog-meta').textContent`)), await js(`${last}.innerText`));

// One or two steps stay as they are; nothing to fold.
await say("DO: Checking the version | git --version");
await idle(); await sleep(300);
check("a single step is shown as itself", await js(`${last}.classList.contains('few') && getComputedStyle(${last}.querySelector('.worklog-head')).display === 'none' && ${last}.querySelector('.tool-sum').textContent === 'Checking the version'`), await js(`${last}.innerText`));

// The switch brings the full view back.
await js(`document.getElementById('open-settings').click()`);
await until(`!!document.getElementById('technical')`, 5000);
await js(`document.getElementById('technical').click()`);
await js(`document.getElementById('settings').hidden = true`);
const groups = await js(`document.querySelectorAll('.worklog').length`);
await say("DO: Checking the version | git --version");
await idle(); await sleep(300);
check("with technical details on, the command and its output are shown as before", (await js(`document.querySelectorAll('.worklog').length`)) === groups && /Run git --version/.test(await feed()) && /git version/.test(await feed()), (await feed()).slice(-300));
await js(`(()=>{S.simple=true;store('simple',true)})()`);
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
