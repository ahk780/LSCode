// Permission modes in LS Code's window: a request that is open when the mode changes, a mode
// changed in the middle of a task, a conversation opened again, and two projects with different modes.
import { mkdirSync } from "node:fs";
const B = process.argv[2];
mkdirSync(B, { recursive: true });
const win = (p) => p.replace(/\//g, "\\");
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
let ws, id = 0; const pending = new Map();
const connect = async () => {
  const t = await (await fetch(`http://127.0.0.1:9333/json`)).json();
  ws = new WebSocket(t.find((x) => x.type === "page" && x.url.endsWith("/index.html")).webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
};
await connect();
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(120); } return false; };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const ready = () => until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.state`, 30000);
const mode = async (m) => { await js(`document.querySelector('#mode button[data-mode="${m}"]').click()`); return until(`S.state && S.state.mode === ${JSON.stringify(m)}`, 5000); };
const asked = (ms = 15000) => until(`!document.getElementById('sheet').hidden && !!S.permission`, ms);
const sheet = () => js(`document.getElementById('sheet').hidden ? '' : document.getElementById('sheet').innerText`);
const yes = () => js(`document.querySelector('#sheet .sheet-actions .btn.primary').click()`);
const tools = (word) => js(`[...document.querySelectorAll('.tool')].filter(e=>e.textContent.includes(${JSON.stringify(word)})).length`);
const chip = () => js(`document.getElementById('project-chip')?.textContent`);
const refresh = async () => { await js(`post({t:'sessions'})`); await sleep(700); };
// The rows of conversations in a project other than the one on screen.
const OTHER = "[...document.querySelectorAll('#sessions .session.row')].filter(r=>r.querySelector('.pname').textContent!==document.getElementById('project-chip').textContent)";
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 400)}`); };

await ready();
check("a new conversation starts in ask mode", await mode("ask"));

// 1. A request is open; the user switches to full access instead of answering.
await say("RUN: ping -n 2 127.0.0.1");
check("in ask mode a command is asked about", await asked(), await sheet());
await mode("full");
check("switching to full access answers the open request", await until(`document.getElementById('sheet').hidden && !S.permission`, 4000), await sheet());
check("and the command runs", (await idle()) && (await tools("ping -n 2")) === 1 && !(await js(`[...document.querySelectorAll('.tool.failed')].length`)));

// 2. Full access, changed to ask in the middle of a task: the next step asks.
await say("RUN: ping -n 6 127.0.0.1; RUN: ping -n 2 127.0.0.2");
await until(`[...document.querySelectorAll('.tool.running')].length > 0`, 20000);
check("in full access the first step is not asked about", !(await js(`!!S.permission`)));
await mode("ask");
check("after switching to ask mid-task, the next step asks", await asked(30000), await sheet());
check("and it is the second command", (await sheet()).includes("127.0.0.2"), await sheet());

// 3. Answered, then the window looks at the conversation afresh: the answered request stays away.
await say("");
await yes();
await idle();
await say("RUN: ping -n 14 127.0.0.1");
await asked();
await yes();
await until(`[...document.querySelectorAll('.tool.running')].length > 0`, 20000);
await js(`setTimeout(()=>location.reload(), 50)`);
await sleep(2500); try { ws.close(); } catch {} await connect();
await ready();
await until(`!S.replaying && [...document.querySelectorAll('.tool')].some(e=>e.textContent.includes('ping -n 14'))`, 20000);
await sleep(800);
check("a request answered earlier does not come back when the conversation is opened again", (await js(`document.getElementById('sheet').hidden && !S.permission`)) && (await js(`!document.getElementById('status').hidden`)), await sheet());

// 4. Two projects, two modes. A is left at work in full access; B starts in its own mode.
await idle();
await mode("full");
await say("RUN: ping -n 30 127.0.0.1");
await until(`[...document.querySelectorAll('.tool.running')].length > 0`, 20000);
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
await until(`document.getElementById('project-chip')?.textContent === 'bmodes' && document.querySelectorAll('#feed > *').length === 0`, 20000);
await ready();
check("a conversation in another project does not take over full access", (await js(`S.state.mode`)) !== "full", await js(`S.state.mode`));
await mode("ask");
await say("RUN: ping -n 2 127.0.0.3");
check("it asks, while the first project works on in full access", await asked(), await sheet());
await yes(); await idle();
await mode("auto-edit");
await say("WRITE: b-note.txt");
await idle();
check("auto-edit in the second project changes a file without asking", (await tools("b-note.txt")) === 1 && !(await js(`[...document.querySelectorAll('.tool.failed')].length`)), await js(`document.getElementById('feed').innerText.slice(-300)`));
await refresh();
// Back to A, still running.
await js(`${OTHER}.find(r=>r.classList.contains('live')).querySelector('.open').click()`);
await until(`document.getElementById('project-chip')?.textContent === 'aproj'`, 20000);
await ready(); await until(`!S.replaying`, 10000); await sleep(600);
check("the first project is still in full access", (await js(`S.state.mode`)) === "full", await js(`S.state.mode`));
check("and shows no request", await js(`document.getElementById('sheet').hidden`), await sheet());
// While A still runs, open B's saved conversation: it comes back in its own mode.
await refresh();
await js(`${OTHER}.map(r=>r.querySelector('.open')).find(b=>b.innerText.includes('ping -n 2 127.0.0.3')||b.innerText.includes('RUN')).click()`);
await until(`document.getElementById('project-chip')?.textContent === 'bmodes' && [...document.querySelectorAll('.tool')].some(e=>e.innerText.includes('b-note.txt'))`, 30000);
await sleep(800);
check("the second project's conversation comes back in its own mode", (await js(`S.state.mode`)) === "auto-edit", await js(`S.state.mode`));
await say("RUN: ping -n 2 127.0.0.4");
check("where a command is asked about again", await asked(), await sheet());
await yes(); await idle();
// A finishes; opened from B (idle) it is in full access again, and says so.
await refresh();
await until(`![...document.querySelectorAll('.session.live')].length`, 60000); await refresh();
for (let i = 0; i < 40 && (await js(`S.running.length`)) > 0; i++) await refresh();
await js(`${OTHER}.find(r=>r.querySelector('.pname').textContent==='aproj').querySelector('.open').click()`);
await until(`document.getElementById('project-chip')?.textContent === 'aproj'`, 30000);
await sleep(1000);
check("the first project's conversation comes back with full access", (await js(`S.state.mode`)) === "full", await js(`S.state.mode`));
// Opened from its file, a note says that full access is back. A conversation the background
// service still holds (it finished there a moment ago) is opened as it is: it never left full
// access, so there is nothing to say, and the mode under the message box shows it.
const fromFile = await js(`[...document.querySelectorAll('#feed .note')].some(n=>n.textContent.startsWith('Resumed the session'))`);
check(fromFile ? "and that is said" : "and the mode under the message box says so", fromFile ? await js(`[...document.querySelectorAll('#feed .note')].some(n=>n.textContent.includes('had full access'))`) : (await js(`document.getElementById('mode-name').textContent`)) === "Full", await js(`[...document.querySelectorAll('#feed .note')].map(n=>n.textContent).slice(-3).join(' | ') + ' / ' + document.getElementById('mode-name').textContent`));
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
