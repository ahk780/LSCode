// The window's newer pieces, tried for real against the test stack: the light look, a command of
// the user's own, /review, exporting a conversation, and taking an undo back.
// Run: node dev/app-new.mjs <the project folder the test window was started in>
import { writeFileSync, existsSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
const PROJECT = process.argv[2];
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
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 500)}`); };

await until(`typeof S !== 'undefined' && !!S.state`);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);

// ---- The light look ----
check("the window opens light, unless another look was chosen before", (await js(`(() => { let t = null; try { t = JSON.parse(localStorage.getItem('theme')); } catch {} const dark = t === 'dark' || (t === 'system' && matchMedia('(prefers-color-scheme: dark)').matches); return document.documentElement.dataset.theme === (dark ? 'dark' : 'light'); })()`)) === true);
await js(`document.getElementById('open-settings').click()`);
check("Settings has the appearance choice", await until(`!!document.getElementById('theme-pick')`, 5000));
await js(`document.querySelector('#theme-pick button[data-theme="light"]').click()`); await sleep(300);
const lum = (rgb) => { const m = rgb.match(/\d+/g).map(Number); return (m[0] * 299 + m[1] * 587 + m[2] * 114) / 1000; };
const bg = await js(`getComputedStyle(document.body).backgroundColor`), ink = await js(`getComputedStyle(document.body).color`);
check("choosing Light makes the page light with dark text", (await js(`document.documentElement.dataset.theme`)) === "light" && lum(bg) > 200 && lum(ink) < 80, `${bg} / ${ink}`);
check("the choice is marked and kept for next time", (await js(`document.querySelector('#theme-pick button[data-theme="light"]').getAttribute('aria-checked')`)) === "true" && (await js(`localStorage.getItem('theme')`)) === '"light"');
await shot("new-1-settings-light");
await js(`document.getElementById('settings').hidden = true`);

// ---- A command of the user's own ----
check("the user's command is known to the window", await until(`S.skills.some((s) => s[0] === 'shout' && s[2] === 'command')`, 8000), await js(`JSON.stringify(S.skills.map((s) => [s[0], s[2]]))`));
await say("/shout hello world"); await idle();
let text = await feed();
check("typing /shout sends the command's saved text with the words put in", text.includes("The command said hello world and first hello."), text);
check("the conversation shows what was typed", text.includes("/shout hello world") && !text.includes("$ARGUMENTS"), text);

// ---- /review ----
await js(`(()=>{S.simple=false;store('simple',false)})()`);
await say("/review"); await idle();
text = await feed();
check("/review loads the review instructions as a step, though that skill is off", /Skill code-review/.test(text), text.slice(-600));
await js(`(()=>{S.simple=true;store('simple',true)})()`);

// ---- Undo, and taking the undo back ----
const file = join(PROJECT, "redo-a.txt");
rmSync(file, { force: true });
await say("WRITE: redo-a.txt"); await idle();
check("a task wrote a file", existsSync(file));
const before = existsSync(file) ? readFileSync(file, "utf8") : "";
const cp = await js(`S.checkpoints[S.checkpoints.length - 1].id`);
await js(`post({ t: "cmd", cmd: { Rewind: ${cp} } })`);
check("undoing the task takes the file away", await until(`document.getElementById('feed').innerText.includes('Rewound to before')`, 10000) && !existsSync(file), await feed());
check("the undo says it can be taken back", (await feed()).includes("/redo puts it all back"));
await say("/redo");
check("redo puts the file back as it was", await until(`document.getElementById('feed').innerText.includes('Redone:')`, 10000) && existsSync(file) && readFileSync(file, "utf8") === before, await feed());
check("the task can be undone again afterwards", await until(`S.checkpoints.some((c) => c.id === ${cp})`, 5000));
await say("/redo");
check("a second redo says there is nothing to redo", await until(`document.getElementById('feed').innerText.includes('There is nothing to redo')`, 10000));

// ---- Export ----
const out = join(PROJECT, "talk.md");
rmSync(out, { force: true });
await say("/export talk");
check("export says where the file went", await until(`document.getElementById('feed').innerText.includes('Saved this conversation to')`, 10000) && existsSync(out), await feed());
const saved = existsSync(out) ? readFileSync(out, "utf8") : "";
check("the file reads as the conversation", saved.startsWith("# ") && saved.includes("## You\n\n/shout hello world") && saved.includes("## LS Code\n\nThe command said hello world and first hello.") && saved.includes("**Steps**"), saved.slice(0, 900));
await js(`document.getElementById('scroll').scrollTop = 0`);
await shot("new-2-conversation-light");
rmSync(out, { force: true });

// ---- Full access asks nothing; the guard holds in the modes that ask ----
const sheetText = () => js(`document.getElementById('sheet').hidden ? '' : document.getElementById('sheet').innerText`);
await say("RUN: ping -n 1 127.0.0.1"); await idle();
check("with full access an ordinary command runs without asking", !(await js(`!!S.permission`)));
await say("RUN: git stash clear"); await idle();
check("with full access a command that throws work away is not asked about either", !(await js(`!!S.permission`)), await feed());
// Auto-edit asks before commands; for one the guard holds, the question says why and has no "always".
await js(`document.querySelector('#mode button[data-mode="auto-edit"]').click()`); await sleep(500);
await say("RUN: git stash clear");
check("in a mode that asks, a command that throws work away is asked about", await until(`!!S.permission && !document.getElementById('sheet').hidden`, 15000), await feed());
const asked = await sheetText();
check("and the question says why", /Careful: it throws away saved work in git/.test(asked) && (await js(`!!document.querySelector('.careful')`)), asked);
check("and offers no always", !/don't ask again/.test(asked), asked);
await shot("new-3-guard");
await js(`post({ t: "cmd", cmd: { Permission: { id: S.permission.id, decision: "Deny" } } })`); await idle();
check("saying no stops it", /had a problem|You said no/.test(await feed()) && (await feed()).includes("did not allow this"), (await feed()).slice(-400));
await say("RUN: git stash clear");
await until(`!!S.permission`, 15000);
await js(`post({ t: "cmd", cmd: { Permission: { id: S.permission.id, decision: "Always" } } })`); await idle();
await say("RUN: git stash clear");
check("\"always\" does not cover it: the next one is asked about again", await until(`!!S.permission`, 15000));
// Switching to full access answers the question that is open: that mode asks nothing.
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);
check("switching to full access answers the guard's question", await until(`!S.permission`, 8000));
await idle();
await js(`document.querySelector('#mode button[data-mode="auto-edit"]').click()`); await sleep(400);
await js(`post({ t: "set", patch: { guard_off: true } })`); await sleep(600);
await say("RUN: git stash clear");
await until(`!!S.permission`, 15000);
check("with the guard switched off it is asked about like any command, without the warning", !/Careful:/.test(await sheetText()), await sheetText());
await js(`post({ t: "cmd", cmd: { Permission: { id: S.permission.id, decision: "Deny" } } })`); await idle();
await js(`post({ t: "set", patch: { guard_off: false } })`); await sleep(400);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);

// Back to how the window was, for the tests that run after this one.
await js(`(()=>{S.theme='dark';store('theme','dark');applyTheme();})()`);
check("back to dark", (await js(`document.documentElement.dataset.theme`)) === "dark");
console.log(`\n${ok} passed, ${bad} failed`);
ws.close();
process.exit(bad ? 1 : 0);
