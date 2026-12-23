// Several files and pictures on one message, in LS Code's window.
import { writeFileSync, mkdirSync } from "node:fs";
const PORT = process.env.APP_PORT || "9333";
const DIR = process.argv[2]; // a folder outside the project
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 20000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(`${name}.png`, Buffer.from(r.data, "base64")); };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 400)}`); };

mkdirSync(DIR, { recursive: true });
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64");
const files = ["one.png", "two.png", "three.png", "notes.txt", "data.csv"].map((n) => `${DIR}\\${n}`.replace(/\//g, "\\"));
files.forEach((f) => writeFileSync(f, f.endsWith(".png") ? png : "text"));
await until(`!document.getElementById('shell').hidden`);
const drop = (paths) => js(`window.ipc.postMessage(JSON.stringify({t:'dropped',paths:${JSON.stringify(paths)}}))`);
await drop(files.slice(0, 3));
await drop(files.slice(2)); // one of them again, and two more
check("five files are listed once each", await until(`document.querySelectorAll('.attached > span').length === 5`), await js(`document.querySelector('.attached')?.innerText`));
check("the pictures show as small pictures, from outside the project too", await until(`[...document.querySelectorAll('.attached img.thumb')].filter(i=>i.complete && i.naturalWidth>0).length === 3`), await js(`document.querySelectorAll('.attached img.thumb').length`));
check("there is a button to remove them all", await js(`!!document.querySelector('.attached .clear-all') && document.querySelector('.attached .clear-all').textContent.includes('5')`));
await shot("app-15-attached");
await js(`document.querySelector('.attached > span button').click()`);
check("one can be removed", await until(`document.querySelectorAll('.attached > span').length === 4`));
// A pasted picture joins them.
await js(`(()=>{const dt=new DataTransfer();const bytes=Uint8Array.from(atob(${JSON.stringify(png.toString("base64"))}),c=>c.charCodeAt(0));dt.items.add(new File([bytes],'pasted.png',{type:'image/png'}));dt.items.add(new File([bytes],'pasted2.png',{type:'image/png'}));const i=document.getElementById('input');i.focus();i.dispatchEvent(new ClipboardEvent('paste',{clipboardData:dt,bubbles:true,cancelable:true}))})()`);
check("two pasted pictures join them", await until(`document.querySelectorAll('.attached > span').length === 6`), await js(`document.querySelector('.attached')?.innerText`));
await js(`(()=>{const i=document.getElementById('input');i.value='ECHO: look at these';i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
check("the sent message shows the pictures and names the other files", await until(`(()=>{const m=[...document.querySelectorAll('.msg-user')].pop();return m && m.querySelectorAll('.sent-files img').length===4 && m.querySelectorAll('.sent-files .file').length===2 && !m.firstChild.textContent.includes('Attached:')})()`), await js(`[...document.querySelectorAll('.msg-user')].pop()?.innerHTML.slice(0,600)`));
check("the list is emptied for the next message", await js(`!document.querySelector('.attached')`));
check("the AI is told it got the pictures", await until(`[...document.querySelectorAll('.note')].some(e=>/Attached 4 images|cannot look at images/.test(e.textContent))`, 30000), await js(`[...document.querySelectorAll('#feed > *')].slice(-4).map(e=>e.innerText.slice(0,160)).join(' | ')`));
await sleep(1500);
await shot("app-16-sent");
// One button sends and stops.
await until(`document.getElementById('status').hidden`, 60000);
check("there is no separate Stop button", await js(`!document.getElementById('stop')`));
check("while nothing runs the button sends", await js(`!document.getElementById('send').classList.contains('stopping') && document.getElementById('send').getAttribute('aria-label')==='Send'`));
await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
await sleep(400);
await js(`(()=>{const i=document.getElementById('input');i.value='RUN: ping -n 30 127.0.0.1';i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
check("while the AI works the same button is Stop", await until(`!document.getElementById('status').hidden && document.getElementById('send').classList.contains('stopping') && document.getElementById('send').getAttribute('aria-label')==='Stop'`, 20000));
await js(`(()=>{const i=document.getElementById('input');i.value='one more thing';i.dispatchEvent(new Event('input'))})()`);
check("with something written it sends again", await js(`!document.getElementById('send').classList.contains('stopping')`));
await js(`(()=>{const i=document.getElementById('input');i.value='';i.dispatchEvent(new Event('input'))})()`);
await until(`[...document.querySelectorAll('.tool')].some(e=>e.innerText.includes('ping'))`, 30000);
await shot("app-17-stop");
await js(`document.getElementById('send').click()`);
check("pressing it stops the task", await until(`document.getElementById('status').hidden`, 15000), await js(`[...document.querySelectorAll('#feed > *')].slice(-3).map(e=>e.innerText.slice(0,160)).join(' | ')`));
check("and it is the send button again", await js(`!document.getElementById('send').classList.contains('stopping')`));
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
