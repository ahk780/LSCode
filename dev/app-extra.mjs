// Drives the last additions to LS Code's window: pictures, dimmed undone work, message history,
// keys and tips, settings as the usual ones, and a page that is loaded again.
import { writeFileSync } from "node:fs";
const PORT = process.env.APP_PORT || "9333";
const PROJ = process.argv[2];
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(method + ": " + m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(`${name}.png`, Buffer.from(r.data, "base64")); };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const key = async (k, code, vk, text) => { await send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) }); await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk }); };
const say = async (text) => { await js(`(()=>{const i=document.getElementById('input');i.focus();i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'))})()`); await key("Enter", "Enter", 13, "\r"); };
const feed = () => js(`[...document.querySelectorAll('#feed > *')].slice(-6).map(e=>e.className+': '+e.innerText.replace(/\\s+/g,' ').slice(0,200)).join('\\n')`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const menu = (name) => js(`(()=>{const b=[...document.querySelectorAll('#more .menu button')].find(b=>b.innerText.startsWith(${JSON.stringify(name)}));if(!b)return false;b.click();return true})()`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).slice(0, 500)}`); };

await until(`!document.getElementById('shell').hidden`, 20000);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
await sleep(400);

// A picture in the project is served to the page; a file that is not a picture, or outside, is not.
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64");
writeFileSync(`${PROJ}/pic.png`, png);
writeFileSync(`${PROJ}/notes.txt`, "private");
const load = (p) => js(`new Promise(r=>{const i=new Image();i.onload=()=>r(true);i.onerror=()=>r(false);i.src='picture?p='+encodeURIComponent(${JSON.stringify(p)})+'&n='+Math.random()})`);
check("a picture from the project is shown", await load("pic.png"));
check("a file that is not a picture is refused", !(await load("notes.txt")));
check("a picture outside the project is refused", !(await load("C:\\Windows\\Web\\Wallpaper\\Windows\\img0.jpg")));
// A tool whose output names a picture gets it shown beneath.
await say("RUN: echo saved " + `${PROJ}/pic.png`.replace(/\\/g, "/"));
check("a picture named in a step's output appears under it", await until(`!!document.querySelector('.tool img.shot')`, 40000), await feed());
await idle();
await shot("app-14-picture");

// Undone work is dimmed.
await say("WRITE: gone.txt");
await until(`[...document.querySelectorAll('.tool.ok')].some(e=>e.innerText.includes('gone.txt'))`, 40000);
await idle();
await menu("Undo a task");
await until(`!document.getElementById('modal').hidden`, 5000);
await js(`[...document.querySelectorAll('#modal-body .options button')].find(b=>b.innerText.includes('gone.txt')).click()`);
check("what was undone is dimmed", await until(`document.querySelectorAll('#feed .undone').length >= 2 && [...document.querySelectorAll('#feed .msg-user.undone')].some(e=>e.textContent.includes('gone.txt'))`, 15000), await feed());
check("and what came before is not", await js(`![...document.querySelectorAll('#feed .undone')].some(e=>e.innerText.includes('pic.png'))`));

// Earlier messages with the up arrow.
await js(`document.getElementById('input').focus()`);
await key("ArrowUp", "ArrowUp", 38);
check("the up arrow brings back the last message", (await js(`document.getElementById('input').value`)) === "WRITE: gone.txt", await js(`document.getElementById('input').value`));
await key("ArrowUp", "ArrowUp", 38);
check("and the one before it", (await js(`document.getElementById('input').value`)).startsWith("RUN: echo saved"));
await key("ArrowDown", "ArrowDown", 40); await key("ArrowDown", "ArrowDown", 40);
check("down returns to an empty box", (await js(`document.getElementById('input').value`)) === "");

// Keys and tips.
await menu("Keys and tips");
check("keys and tips open", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-body').innerText.includes('Shift+Enter')`, 5000));
await key("Escape", "Escape", 27);
check("Esc closes a dialog", await until(`document.getElementById('modal').hidden`, 3000));

// A skill by its name.
const skill = await js(`S.skills.length ? S.skills[0][0] : ''`);
if (skill) {
  await say(`/${skill} ECHO: skill asked`);
  check("a skill can be asked for by name", await until(`[...document.querySelectorAll('.msg-user')].some(e=>e.textContent.includes('/${skill}'))`, 8000), await feed());
  await idle();
} else check("skills are known to the page", false, "no skills listed");

// Settings: efforts where models have them, and the two buttons.
await js(`document.getElementById('open-settings').click()`);
check("settings offer to use these for new conversations, and to go back", await until(`[...document.querySelectorAll('#settings-body button')].some(b=>b.textContent==='Use these for new conversations') && [...document.querySelectorAll('#settings-body button')].some(b=>b.textContent==='Back to the usual settings')`, 5000));
await js(`[...document.querySelectorAll('#settings-body .switch')][0].scrollIntoView()`);
await js(`[...document.querySelectorAll('#settings-body button')].find(b=>b.textContent==='Back to the usual settings').click()`);
check("going back says what was left alone", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('usual settings')`, 5000), await js(`document.getElementById('toast').textContent`));
await js(`document.getElementById('close-settings').click()`);

// The page loaded again: the conversation comes back.
const before = await js(`document.querySelectorAll('#feed .msg-user').length`);
await send("Page.reload");
await sleep(1500);
check("after a reload the window is filled again", await until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.boot`, 20000));
check("and the conversation is shown again", await until(`document.querySelectorAll('#feed .msg-user').length >= ${Math.max(1, before - 1)}`, 20000), `${before} before, now ${await js(`document.querySelectorAll('#feed .msg-user').length`)}`);
await say("ECHO: still here");
check("and it still works", await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('still here'))`, 40000), await feed());
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
