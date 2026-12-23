// Several projects side by side in LS Code's window: each conversation in its own folder, one
// at work in the background while another is on screen.
import { writeFileSync, mkdirSync, readdirSync } from "node:fs";
const PORT = process.env.APP_PORT || "9333";
const [A, B, HOME] = [process.argv[2], process.argv[3], process.argv[4]];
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
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(`${name}.png`, Buffer.from(r.data, "base64")); };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const side = () => js(`document.getElementById('sessions').innerText.replace(/\\n+/g,' | ')`);
const full = async () => { await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(400); };
const ready = () => until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.state`, 30000);
const refresh = async () => { await js(`post({t:'sessions'})`); await sleep(700); };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 500)}`); };
const chip = () => js(`document.getElementById('project-chip')?.textContent`);
// The rows of conversations in a project other than the one on screen.
const OTHER = "[...document.querySelectorAll('#sessions .session.row')].filter(r=>r.querySelector('.pname').textContent!==document.getElementById('project-chip').textContent)";

await ready();
check("the project on screen is named at the top and in the list", (await chip()) === "aproj" && await until(`[...document.querySelectorAll('#sessions .session.row.current .pname')].some(e=>e.textContent==='aproj')`, 5000), (await chip()) + " / " + (await side()));
await say("ECHO: first in A");
await idle(); await refresh();
check("its conversation is listed, marked as the one open and naming its project", await until(`[...document.querySelectorAll('#sessions .session.row.current')].some(e=>e.innerText.includes('first in A')&&e.querySelector('.pname').textContent==='aproj')`, 8000), await side());

// A second project, with its own conversation.
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
check("a conversation starts in another project folder", await until(`document.getElementById('project-chip')?.textContent === 'bproj2' && document.querySelectorAll('#feed > *').length === 0`, 20000), await chip());
await ready(); await full();
await say("RUN: ping -n 25 127.0.0.1");
check("it works there", await until(`!document.getElementById('status').hidden && S.busy && document.getElementById('feed').innerText.includes('ping')`, 40000));
await refresh();
check("the conversations of both projects are in the one list, each naming its project", await until(`${OTHER}.some(r=>r.innerText.includes('first in A')&&r.querySelector('.pname').textContent==='aproj') && [...document.querySelectorAll('#sessions .session.row.current .pname')].some(e=>e.textContent==='bproj2') && !document.querySelector('.project')`, 8000), await side());
await shot("app-18-projects");

// While B works, open A's conversation: B carries on in the background.
await js(`${OTHER}.find(r=>r.innerText.includes('first in A')).querySelector('.open').click()`);
check("the other project's conversation opens while the task runs", await until(`document.getElementById('project-chip')?.textContent === 'aproj' && [...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('first in A'))`, 30000), (await chip()) + " / " + await js(`document.getElementById('feed').innerText.slice(0,200)`));
await refresh();
check("the running task is listed with its own project, as working", await until(`${OTHER}.some(r=>r.classList.contains('live')&&r.querySelector('.when').textContent==='Working'&&r.querySelector('.pname').textContent==='bproj2')`, 12000), await side());
await say("ECHO: second in A");
check("and work goes on here meanwhile", await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('second in A'))`, 40000));
await idle(); await refresh();
await shot("app-19-background");

// Back to the running one.
await js(`${OTHER}.find(r=>r.classList.contains('live')).querySelector('.open').click()`);
check("the running task is opened again, in its folder, with what it did", await until(`document.getElementById('project-chip')?.textContent === 'bproj2' && document.getElementById('feed').innerText.includes('ping')`, 30000), (await chip()) + " / " + await js(`document.getElementById('feed').innerText.slice(0,200)`));
check("and it is still at work or has finished properly", await until(`document.getElementById('status').hidden`, 90000));
await refresh();

// A new conversation while a task runs.
await say("RUN: ping -n 12 127.0.0.1");
await until(`!document.getElementById('status').hidden`, 20000);
await js(`document.getElementById('new-session').click()`);
check("New conversation opens one beside a running task", await until(`document.querySelectorAll('#feed > *').length === 0 && document.getElementById('status').hidden && document.getElementById('project-chip')?.textContent === 'bproj2'`, 20000));
await ready(); await refresh();
check("and the task is listed as working", await until(`[...document.querySelectorAll('#sessions .session.row.live:not(.current)')].some(e=>e.querySelector('.when').textContent==='Working')`, 12000), await side());

// Search and delete.
await js(`(()=>{const f=document.getElementById('find');f.value='second';f.dispatchEvent(new Event('input'))})()`);
check("search narrows the list", await js(`document.querySelectorAll('.session.row').length === 0 || [...document.querySelectorAll('.session.row')].every(e=>e.innerText.toLowerCase().includes('second'))`), await side());
await js(`(()=>{const f=document.getElementById('find');f.value='';f.dispatchEvent(new Event('input'))})()`);
const files = () => readdirSync(`${HOME}/sessions`).filter((f) => f.endsWith(".json")).length;
const before = files();
const DELETABLE = `${OTHER}.filter(r=>!r.querySelector('.del').hidden)`;
await until(`${DELETABLE}.length > 0`, 8000);
await js(`${DELETABLE}[0].querySelector('.del').click()`);
check("deleting asks first", await js(`document.querySelector('#sessions .session.row .del.sure').textContent === 'Delete?'`) && files() === before);
await js(`document.querySelector('#sessions .session.row .del.sure').click()`);
await sleep(1200);
check("and then deletes the conversation", files() === before - 1, `${before} -> ${files()}`);
await until(`document.getElementById('status').hidden`, 5000);
await until(`![...document.querySelectorAll('.session.live')].length`, 60000);
await refresh();
// A project added by hand is offered under the message box before it has a conversation, and
// its conversations are in the list once it has one.
const C = B + "-c";
mkdirSync(C, { recursive: true });
await js(`post({t:'new_in',cwd:${JSON.stringify(win(C))}})`);
await until(`document.getElementById('project-chip')?.textContent === 'bproj2-c'`, 20000);
await ready();
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
await until(`document.getElementById('project-chip')?.textContent === 'bproj2'`, 20000);
await ready(); await refresh();
const offered = (name) => js(`[...document.querySelectorAll('#where .menu button .n')].some(e=>e.textContent.trim()===${JSON.stringify(name)})`);
check("a project added by hand is offered under the message box before it has a conversation", await until(`[...document.querySelectorAll('#where .menu button .n')].some(e=>e.textContent.trim()==='bproj2-c')`, 8000), await js(`document.querySelector('#where .menu').innerText`));
await js(`post({t:'new_in',cwd:${JSON.stringify(win(C))}})`);
await until(`document.getElementById('project-chip')?.textContent === 'bproj2-c'`, 20000);
await ready(); await refresh();
check("a conversation started in it is on the list, under that project's name", (await offered("bproj2-c")) && await js(`[...document.querySelectorAll('#sessions .session.row.current .pname')].some(e=>e.textContent==='bproj2-c')`), await side());
check("a folder that is gone is refused", await (async () => { await js(`post({t:'new_in',cwd:'C:\\\\no\\\\such\\\\folder-xyz'})`); return until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('not there')`, 5000); })(), await js(`document.getElementById('toast').textContent`));
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
