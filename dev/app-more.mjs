// Drives the newer parts of LS Code's window: attachments, the "more" menu, and the saved lists in Settings.
import { writeFileSync, existsSync } from "node:fs";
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
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { if (await js(expr)) return true; await sleep(150); } return false; };
const key = async (k, code, vk, text) => { await send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) }); await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk }); };
const say = async (text) => { await js(`(()=>{const i=document.getElementById('input');i.focus();i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'))})()`); await key("Enter", "Enter", 13, "\r"); };
const feed = () => js(`[...document.querySelectorAll('#feed > *')].slice(-6).map(e=>e.className.split(' ')[0]+': '+e.innerText.replace(/\\s+/g,' ').slice(0,200)).join('\\n')`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const menu = (name) => js(`(()=>{const b=[...document.querySelectorAll('#more .menu button')].find(b=>b.innerText.startsWith(${JSON.stringify(name)}));if(!b)return false;b.click();return true})()`);
// Fills the open form in order and presses its main button.
const fill = (values) => js(`(()=>{const f=[...document.querySelectorAll('#modal-body input,#modal-body textarea,#modal-body select')];const v=${JSON.stringify(values)};v.forEach((x,i)=>{if(x===null||!f[i])return;if(f[i].type==='checkbox')f[i].checked=!!x;else f[i].value=x});document.querySelector('#modal-actions .btn.primary').click();return f.length})()`);
const openPart = (key) => js(`(()=>{document.getElementById('settings').hidden&&document.getElementById('open-settings').click();const d=document.querySelector('.part[data-part="${key}"]');if(!d.open){d.open=true;d.dispatchEvent(new Event('toggle'))}return true})()`);
const part = (key) => js(`document.querySelector('.part[data-part="${key}"] .part-body').innerText`);
const partBtn = (key, label, nth = 0) => js(`(()=>{const b=[...document.querySelectorAll('.part[data-part="${key}"] .part-body button')].filter(b=>b.textContent.trim().startsWith(${JSON.stringify(label)}))[${nth}];if(!b)return false;b.click();return true})()`);
const toastText = () => js(`document.getElementById('toast').hidden?'':document.getElementById('toast').textContent`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).slice(0, 500)}`); };

await until(`!document.getElementById('shell').hidden`, 20000);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
await sleep(400);

// --- Attaching: a file handed over (as a drop does) is listed, and goes with the message by its path.
const note = `${PROJ}\\notes.txt`.replace(/\//g, "\\");
writeFileSync(note, "the launch is on Friday");
await js(`window.ipc.postMessage(JSON.stringify({t:'dropped',paths:[${JSON.stringify(note)}]}))`);
check("a dropped file is listed above the message box", await until(`[...document.querySelectorAll('.attached span')].some(s=>s.textContent.includes('notes.txt'))`, 5000));
check("there is an attach button", await js(`!!document.getElementById('attach')`));
await say("ECHO: read this");
check("the message carries the file's path", await until(`[...document.querySelectorAll('.msg-user')].some(e=>[...e.querySelectorAll('.sent-files .file')].some(f=>f.textContent==='notes.txt'))`, 10000), await feed());
await idle();

// --- Rewind: a task writes a file; undoing it removes the file again.
await say("WRITE: undo-me.txt");
await until(`[...document.querySelectorAll('.tool.ok')].some(e=>e.innerText.includes('undo-me.txt'))`, 40000);
await idle();
check("the task wrote its file", existsSync(`${PROJ}/undo-me.txt`));
await menu("Undo a task");
check("the undo list names the task", await until(`!document.getElementById('modal').hidden && document.querySelectorAll('#modal-body .options button').length >= 1 && document.getElementById('modal-body').innerText.includes('WRITE: undo-me.txt')`, 5000), await js(`document.getElementById('modal-body').innerText`));
await shot("app-10-rewind");
await js(`[...document.querySelectorAll('#modal-body .options button')].find(b=>b.innerText.includes('undo-me.txt')).click()`);
check("undoing it removes the file", await until(`true`, 100) && await (async () => { for (let i = 0; i < 40; i++) { if (!existsSync(`${PROJ}/undo-me.txt`)) return true; await sleep(250); } return false; })());

// --- Usage, background commands, summary.
await menu("Usage and cost");
check("usage and cost are shown", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-body').innerText.includes('Tokens read')`, 5000));
await js(`document.querySelector('#modal-actions .btn').click()`);
await menu("Background commands");
check("background commands are shown in a window of their own", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-title').textContent === 'Background commands' && /background job/i.test(document.getElementById('modal-body').innerText)`, 10000), await js(`document.getElementById('modal').innerText`));
await js(`[...document.querySelectorAll('#modal-actions button')].pop().click()`);
await say("/timers");
check("/timers works as in the terminal", await until(`[...document.querySelectorAll('.note')].some(e=>e.textContent.toLowerCase().includes('timer'))`, 10000), await feed());

// --- A goal, from its form to the judge's approval.
await menu("Work towards a goal");
check("the menu switches goal on in the message box", await until(`!document.getElementById('goal-bar').hidden && document.getElementById('goal-toggle').getAttribute('aria-pressed') === 'true'`, 5000));
await js(`document.getElementById('goal-off').click()`);
check("it can be switched off again", await js(`document.getElementById('goal-bar').hidden && document.getElementById('goal-toggle').getAttribute('aria-pressed') === 'false' && document.getElementById('input').placeholder.startsWith('Describe a task')`));
await js(`document.getElementById('goal-toggle').click()`);
check("the icon in the message box switches goal on, with rounds and a limit to set", await js(`!document.getElementById('goal-bar').hidden && !!document.getElementById('goal-rounds') && !!document.getElementById('goal-budget') && document.getElementById('input').placeholder.startsWith('Describe the goal')`));
await shot("app-22-goal-mode");
await js(`(()=>{document.getElementById('goal-rounds').value='3';const i=document.getElementById('input');i.value='Write the word done into goal.txt';i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
check("what is written is sent as the goal, and goal switches off again", await until(`[...document.querySelectorAll('.msg-user')].some(e=>e.textContent.includes('/goal Write the word done')) && document.getElementById('goal-bar').hidden`, 8000));
check("the finish line is put to the user", await until(`!document.getElementById('sheet').hidden && document.getElementById('sheet').innerText.includes('Work until a judge confirms')`, 60000), await feed());
await js(`document.activeElement.blur()`);
await key("y", "KeyY", 89, "y");
check("the goal shows beside the conversation while it is worked on", await until(`[...document.querySelectorAll('#activity .chip')].some(c=>c.textContent.startsWith('Goal'))`, 30000), await js(`document.getElementById('activity').innerText`));
check("the judge approves and says so", await until(`!!document.querySelector('.judge.yes')`, 120000), await feed());
await shot("app-11-goal");
await idle();

// --- Settings: the saved lists.
await openPart("memory");
check("memory opens", await until(`document.querySelector('.part[data-part="memory"] .part-body').innerText.toLowerCase().includes('about this project')`, 5000));
await partBtn("memory", "Add a fact", 0);
await fill(["The launch is on Friday"]);
check("a fact is remembered and listed", await until(`document.querySelector('.part[data-part="memory"] .part-body').innerText.includes('The launch is on Friday')`, 5000), await part("memory"));
await partBtn("memory", "Forget", 0);
check("and forgotten again", await until(`!document.querySelector('.part[data-part="memory"] .part-body').innerText.includes('The launch is on Friday')`, 5000), await part("memory"));

await openPart("skills");
check("skills are listed with switches", await until(`document.querySelectorAll('.part[data-part="skills"] .switch').length > 3`, 5000), await part("skills"));
const before = await js(`document.querySelector('.part[data-part="skills"] .switch').getAttribute('aria-checked')`);
await js(`document.querySelector('.part[data-part="skills"] .switch').click()`);
check("a skill switches", await until(`document.querySelector('.part[data-part="skills"] .switch').getAttribute('aria-checked') !== ${JSON.stringify(before)}`, 5000));

await openPart("mcp");
await until(`document.querySelector('.part[data-part="mcp"] .part-body').innerText.includes('Add a server')`, 5000);
await partBtn("mcp", "Add a server");
await fill(["docs-test", "https://example.com/mcp"]);
check("an MCP server is added", await until(`document.querySelector('.part[data-part="mcp"] .part-body').innerText.includes('docs-test')`, 8000), await part("mcp"));
await shot("app-12-settings-mcp");
await js(`[...document.querySelectorAll('.part[data-part="mcp"] .row')].find(r=>r.innerText.startsWith('docs-test')).querySelectorAll('button')[1].click()`);
check("and removed", await until(`!document.querySelector('.part[data-part="mcp"] .part-body').innerText.includes('docs-test')`, 8000), await part("mcp"));

await openPart("servers");
await until(`document.querySelector('.part[data-part="servers"] .part-body').innerText.includes('Add a server')`, 5000);
await partBtn("servers", "Add a server");
await fill(["testbox", "203.0.113.10", "", "deploy", "", "s3cret-pass-123", "test server"]);
check("a server is saved by nickname", await until(`document.querySelector('.part[data-part="servers"] .part-body').innerText.includes('testbox')`, 8000), (await part("servers")) + " | " + (await toastText()));
check("and its password is not shown anywhere", !(await js(`document.body.innerText`)).includes("s3cret-pass-123"));
await partBtn("servers", "Remove", 0);
check("and removed", await until(`!document.querySelector('.part[data-part="servers"] .part-body').innerText.includes('testbox')`, 8000));

await openPart("dbs");
await until(`document.querySelector('.part[data-part="dbs"] .part-body').innerText.includes('Add a database')`, 5000);
await partBtn("dbs", "Add a database");
await fill(["shop", "postgres://app:hunter2pw@127.0.0.1:5432/shop", true, "orders"]);
check("a database is saved by nickname, read-only", await until(`document.querySelector('.part[data-part="dbs"] .part-body').innerText.includes('shop') && document.querySelector('.part[data-part="dbs"] .part-body').innerText.includes('read-only')`, 8000), (await part("dbs")) + " | " + (await toastText()));
check("and its address is not shown anywhere", !(await js(`document.body.innerText`)).includes("hunter2pw"));
await partBtn("dbs", "Remove", 0);

await openPart("schedules");
await until(`document.querySelector('.part[data-part="schedules"] .part-body').innerText.includes('Schedule a task')`, 5000);
await partBtn("schedules", "Schedule a task");
await fill(["daily 09:00", "Run the tests and tell me what failed"]);
check("a task is scheduled", await until(`document.querySelector('.part[data-part="schedules"] .part-body').innerText.includes('Run the tests and tell me what failed')`, 8000), (await part("schedules")) + " | " + (await toastText()));
await partBtn("schedules", "Remove", 0);
check("and removed", await until(`!document.querySelector('.part[data-part="schedules"] .part-body').innerText.includes('Run the tests')`, 8000));
await partBtn("schedules", "Schedule a task");
await fill(["whenever", "x"]);
check("a time that cannot be read is explained", await until(`document.getElementById('toast').classList.contains('bad') && !document.getElementById('toast').hidden`, 5000), await toastText());
await js(`document.getElementById('modal').hidden || document.querySelector('#modal-actions .btn:last-child').click()`);

await openPart("hooks");
await until(`document.querySelectorAll('.part[data-part="hooks"] textarea').length === 2`, 5000);
await js(`(()=>{const t=document.querySelectorAll('.part[data-part="hooks"] textarea');t[0].value='echo formatted';})()`);
await partBtn("hooks", "Save hooks");
check("hooks are saved", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('Hooks saved')`, 5000), await toastText());

await openPart("proxy");
await until(`document.querySelector('.part[data-part="proxy"] .part-body').innerText.includes('No proxy saved')`, 5000);
await partBtn("proxy", "Set");
await fill(["10.0.0.5:8080:sam:hunter2pw"]);
check("a proxy is saved with its password hidden", await until(`document.querySelector('.part[data-part="proxy"] .part-body').innerText.includes('sam:****@10.0.0.5:8080')`, 8000), (await part("proxy")) + " | " + (await toastText()));
check("and how it is used can be chosen", await js(`document.querySelectorAll('.part[data-part="proxy"] .choice button').length === 3`));
await partBtn("proxy", "Forget");
check("and forgotten", await until(`document.querySelector('.part[data-part="proxy"] .part-body').innerText.includes('No proxy saved')`, 8000));

await openPart("models");
check("judge, subagent and limits can be set", await js(`document.querySelectorAll('.part[data-part="models"] select').length >= 2 && document.querySelectorAll('.part[data-part="models"] input').length === 5`));
await openPart("remote");
check("remote control is there with its lock", await until(`document.querySelector('.part[data-part="remote"] .part-body').innerText.includes('Passphrase lock')`, 5000), await part("remote"));
await openPart("channels");
check("Telegram and notifications are there", await until(`document.querySelector('.part[data-part="channels"] .part-body').innerText.includes('Connect Telegram')`, 5000), await part("channels"));
await shot("app-13-settings-all");
await js(`document.getElementById('close-settings').click()`);

// --- Saved tasks.
await menu("Saved tasks");
check("saved tasks open", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-title').textContent === 'Saved tasks'`, 5000));
await js(`document.querySelector('#modal-actions .btn').click()`);
await until(`document.getElementById('modal-title').textContent === 'Save a task'`, 3000);
await fill(["hello-task", "ECHO: saved task ran", false]);
await sleep(600);
await menu("Saved tasks");
check("a saved task is listed", await until(`document.getElementById('modal-body').innerText.includes('hello-task')`, 5000), await js(`document.getElementById('modal-body').innerText`));
await js(`[...document.querySelectorAll('#modal-body .btn')].find(b=>b.textContent==='Run').click()`);
check("running it gives the AI its task", await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('saved task ran'))`, 40000), await feed());
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
