// Choosing the folder where a conversation is started, under the message box, and the list by date.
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
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(`${name}.png`, Buffer.from(r.data, "base64")); };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const ready = () => until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.state`, 30000);
const refresh = async () => { await js(`post({t:'sessions'})`); await sleep(700); };
const where = () => js(`document.getElementById('where-name').textContent`);
const menu = () => js(`document.querySelector('#where .menu').innerText.replace(/\\n+/g,' | ')`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 500)}`); };

await ready();
check("the folder is shown under the message box", (await where()) === "aproj", await where());
// A second project exists once something was said in it.
await js(`post({t:'new_in',cwd:${JSON.stringify(win(B))}})`);
await until(`document.getElementById('where-name').textContent === 'wproj'`, 20000); await ready();
await say("ECHO: hello from w"); await idle(); await refresh();
await js(`document.getElementById('new-session').click()`);
await until(`document.querySelectorAll('#feed > *').length === 0`, 10000); await refresh();

await js(`document.querySelector('#where .select-btn').click()`);
check("on a new conversation its menu offers the projects and Open folder", await until(`!document.querySelector('#where .menu').hidden`, 3000) && (await menu()).toLowerCase().startsWith("work in") && (await menu()).includes("aproj") && (await menu()).includes("Open folder"), await menu());
await shot("app-20-where");
await js(`[...document.querySelectorAll('#where .menu button')].find(b=>b.querySelector('.n').textContent==='aproj').click()`);
check("choosing one moves the new conversation there", await until(`document.getElementById('where-name').textContent === 'aproj' && document.getElementById('project-chip').textContent === 'aproj' && document.querySelectorAll('#feed > *').length === 0`, 20000), await where());
await ready();
await say("ECHO: now in a"); await idle();
check("the AI works in that folder", await js(`S.state.cwd.toLowerCase().endsWith('aproj')`), await js(`S.state.cwd`));
await js(`document.querySelector('#where .select-btn').click()`);
check("once a conversation has begun, the menu starts a new one elsewhere instead", (await menu()).toLowerCase().startsWith("start a new conversation in"), await menu());
await js(`[...document.querySelectorAll('#where .menu button')].find(b=>b.querySelector('.n').textContent==='wproj').click()`);
check("and it does, leaving this one as it is", await until(`document.getElementById('where-name').textContent === 'wproj' && document.querySelectorAll('#feed > *').length === 0`, 20000), await where());
await ready(); await refresh();

// The list: one list, each row naming its project.
check("the list is one list, each row naming its project", await until(`!document.querySelector('.project, .group-toggle') && [...document.querySelectorAll('.session.row .pname')].some(e=>e.textContent==='aproj') && [...document.querySelectorAll('.session.row .pname')].some(e=>e.textContent==='wproj')`, 5000), await js(`document.getElementById('sessions').innerText.replace(/\\n+/g,' | ')`));
await shot("app-21-list");
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
