// The Settings button for Chrome's switch page: it copies the address and says what to do.
const PORT = process.env.APP_PORT || "9333";
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 20000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
await until(`!document.getElementById('shell').hidden`);
await js(`document.getElementById('open-settings').click()`);
const found = await until(`[...document.querySelectorAll('#settings-body button')].some(b=>b.textContent==="Copy that page's address")`, 5000);
console.log(found ? "PASS the button says it copies the address" : "FAIL button not found");
await js(`[...document.querySelectorAll('#settings-body button')].find(b=>b.textContent==="Copy that page's address").click()`);
const said = await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('The address is copied')`, 5000);
console.log(said ? "PASS it says the address is copied and what to do" : "FAIL " + (await js(`document.getElementById('toast').textContent`)));
ws.close();
