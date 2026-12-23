// Looks at LS Code's window from outside (through WebView2's inspection port) and uses it as a person would.
// usage: node app-drive.mjs <scenario> [shot name]
import { writeFileSync } from "node:fs";
const PORT = process.env.APP_PORT || "9333";
const scenario = process.argv[2] || "look";
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(method + ": " + m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); writeFileSync(`${name}.png`, Buffer.from(r.data, "base64")); console.log(`saved ${name}.png`); };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { if (await js(expr)) return true; await sleep(150); } return false; };
const type = async (text) => { await js(`(()=>{const i=document.getElementById('input');i.focus();i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'))})()`); };
const key = async (k, code, vk, text) => { await send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) }); await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk }); };
const enter = () => key("Enter", "Enter", 13, "\r");
const say = async (text) => { await type(text); await enter(); };
const feed = () => js(`[...document.querySelectorAll('#feed > *')].map(e=>e.className.split(' ')[0]+': '+e.innerText.replace(/\\s+/g,' ').slice(0,160)).join('\\n')`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + extra}`); };

if (scenario === "look") {
  console.log(await js(`JSON.stringify({shell: !document.getElementById('shell').hidden, signin: !document.getElementById('signin').hidden, boot: !document.getElementById('boot').hidden, model: document.getElementById('model-name').textContent, account: document.getElementById('account').textContent, folder: document.getElementById('folder-name').textContent, version: document.getElementById('version').textContent, errors: window.__errs||[]})`));
  await shot(process.argv[3] || "app-look");
} else if (scenario === "shot") {
  await shot(process.argv[3] || "app-shot");
} else if (scenario === "run") {
  check("the window shows the signed-in app", await until(`!document.getElementById('shell').hidden`, 20000));
  check("with the account, the folder and the model", (await js(`document.getElementById('account').textContent`)).includes("tester@") && (await js(`document.getElementById('folder-name').textContent`)).includes("aproj") && (await js(`document.getElementById('model-name').textContent`)).length > 1, await js(`document.getElementById('model-name').textContent`));
  await shot("app-1-welcome");

  // A plain message and its answer, drawn as Markdown.
  await say("TABLE?");
  check("the answer arrives and is drawn as a table", await until(`!!document.querySelector('.msg-ai table')`, 40000), await feed());
  check("the task is over and the meter shows the cost", await until(`document.getElementById('status').hidden && document.getElementById('usage').textContent.includes('$')`, 20000), await js(`document.getElementById('usage').textContent`));
  await shot("app-2-answer");

  // Ask mode: a command needs a yes.
  await say("RUN: echo window-says-hi");
  check("a command asks for a yes", await until(`!document.getElementById('sheet').hidden && document.getElementById('sheet').innerText.includes('Run this command?')`, 40000), await js(`document.getElementById('sheet').innerText`));
  await shot("app-3-permission");
  await js(`document.activeElement.blur()`);
  await key("y", "KeyY", 89, "y");
  check("Y allows it and the command's output is shown", await until(`[...document.querySelectorAll('.tool-out')].some(e=>e.textContent.includes('window-says-hi'))`, 40000), await feed());
  await until(`document.getElementById('status').hidden`, 30000);

  // A question from the AI, answered with a click.
  await say("ASK: Which colour should the button be? | Amber | Plum");
  check("the AI's question comes up with its choices", await until(`!document.getElementById('sheet').hidden && document.querySelectorAll('.options button').length === 2`, 40000), await js(`document.getElementById('sheet').innerText`));
  await shot("app-4-question");
  await js(`document.querySelectorAll('.options button')[1].click()`);
  check("the choice is sent and shown", await until(`[...document.querySelectorAll('.msg-user')].some(e=>e.textContent.startsWith('Plum'))`, 10000), await feed());
  await until(`document.getElementById('status').hidden`, 30000);

  // A message sent while a task runs.
  await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
  check("the mode switches to full access", await until(`document.querySelector('#mode button[data-mode="full"]').getAttribute('aria-checked')==='true'`, 10000));
  await say("RUN: ping -n 6 127.0.0.1; WRITE: one.txt");
  await until(`!document.getElementById('status').hidden`, 20000);
  await sleep(1500);
  await say("and also WRITE: two.txt");
  check("a message sent mid-task is shown as waiting for the next step", await js(`!!document.querySelector('.msg-user.queued')`), await feed());
  await shot("app-5-midtask");
  check("the AI takes it in within the same task", await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('While I worked you also wrote: and also WRITE: two.txt'))`, 60000), await feed());
  check("and the waiting mark is gone", await js(`!document.querySelector('.msg-user.queued')`));
  await until(`document.getElementById('status').hidden`, 30000);

  // Browser work.
  await say(`BROWSER: [{"do":"open","url":"https://example.com"}]`);
  check("browser work is shown as a step with what was done", await until(`[...document.querySelectorAll('.tool')].some(e=>e.innerText.includes('In the browser: opening example.com'))`, 90000), await feed());
  await until(`document.getElementById('status').hidden`, 30000);
  await shot("app-6-browser");

  // Settings: a change is kept.
  await js(`document.getElementById('open-settings').click()`);
  check("the settings open", await until(`!document.getElementById('settings').hidden && document.querySelectorAll('#settings-body .group').length >= 4`, 5000));
  await shot("app-7-settings");
  await js(`[...document.querySelectorAll('#settings-body .row')].find(r=>r.innerText.startsWith('Auto routing')).querySelector('.switch').click()`);
  check("a switch flips", await until(`[...document.querySelectorAll('#settings-body .row')].find(r=>r.innerText.startsWith('Auto routing')).querySelector('.switch').getAttribute('aria-checked')==='true'`, 5000));
  await js(`document.getElementById('close-settings').click()`);
  await sleep(600);

  // The list of earlier conversations, and a new one.
  check("the conversation is listed on the left", await until(`document.querySelectorAll('.session').length >= 1`, 10000), await js(`document.getElementById('sessions').innerText`));
  await js(`document.getElementById('new-session').click()`);
  check("a new conversation starts empty", await until(`document.querySelectorAll('#feed > *').length === 0 && !document.getElementById('welcome').hidden`, 10000));
  await sleep(500);
  await js(`document.querySelector('.session.row:not(.current) .open').click()`);
  check("an earlier one opens again with what was said", await until(`[...document.querySelectorAll('.msg-user')].some(e=>e.textContent.includes('TABLE?'))`, 15000), await feed());
  await shot("app-8-resumed");
  console.log(`\n${ok}/${ok + bad} passed`);
}
if (scenario === "bg1") {
  await until(`!document.getElementById('shell').hidden`, 20000);
  await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
  await sleep(500);
  await say("RUN: ping -n 14 127.0.0.1; WRITE: after-close.txt");
  check("a long task is running", await until(`S.busy && !document.getElementById('status').hidden && document.getElementById('feed').innerText.includes('ping')`, 30000), await feed());
} else if (scenario === "bg2") {
  await until(`!document.getElementById('shell').hidden`, 20000);
  check("the task left running is listed as at work in the background", await until(`[...document.querySelectorAll('.session.live')].some(e=>e.innerText.includes('RUN: ping'))`, 15000), await js(`document.getElementById('sessions').innerText`));
  await shot("app-9-background");
  await js(`(document.querySelector('.session.live .open') || document.querySelector('.session.live')).click()`);
  check("opening it shows what it did so far", await until(`[...document.querySelectorAll('.msg-user')].some(e=>e.textContent.includes('RUN: ping -n 14'))`, 20000), await feed());
  check("and it finishes in front of the user", await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('Here is what I found after 2 web steps') || e.textContent.includes('was run'))`, 60000), await feed());
  console.log(`
${ok}/${ok + bad} passed`);
} else if (scenario === "slash") {
  await until(`!document.getElementById('shell').hidden`, 20000);
  await say("/model");
  check("a terminal-only command says where it lives", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('terminal command')`, 5000), await js(`document.getElementById('toast').textContent`));
  await say("ECHO: one");
  await until(`[...document.querySelectorAll('.msg-ai')].some(e=>e.textContent.includes('one'))`, 30000);
  await until(`document.getElementById('status').hidden`, 20000);
  await say("/clear");
  check("/clear starts a new conversation", await until(`document.querySelectorAll('#feed > *').length === 0`, 10000), await feed());
  console.log(`
${ok}/${ok + bad} passed`);
}
ws.close();
