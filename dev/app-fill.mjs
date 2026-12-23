// Fills the test window with a varied conversation, for looking at.
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve) => { const i = ++id; pending.set(i, (m) => resolve(m.result || m.error)); ws.send(JSON.stringify({ id: i, method, params })); });
const js = async (e) => (await send("Runtime.evaluate", { expression: e, returnByValue: true, awaitPromise: true })).result?.value;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (e, ms = 40000) => { const end = Date.now() + ms; while (Date.now() < end) { if (await js(e)) return true; await sleep(200); } return false; };
const say = (t) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(t)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); await until(`document.getElementById('status').hidden`, 60000); };
await until(`typeof S !== 'undefined' && !!S.state`);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(400);
await say("Add a retry to the fetch helper and show me how to use it"); await idle();
await say("WRITE: src/retry.ts"); await idle();
await say("RUN: echo 12 tests passed"); await idle();
await say("ECHO: ## What changed\n\nThe helper now retries **three times** with a growing delay. Two things to know:\n\n- It only retries on network errors and `5xx` answers\n- A `4xx` answer is returned at once\n\n```ts\nconst res = await fetchWithRetry(url, { retries: 3 });\nif (!res.ok) throw new Error(res.statusText);\n```\n\n| Attempt | Delay |\n|---|---:|\n| 1 | 200 ms |\n| 2 | 400 ms |\n\nSee [the docs](https://example.com) for more."); await idle();
ws.close();
