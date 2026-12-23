// Steps that spend money or type a password are held for the user's yes in the modes that ask, and
// not with full access, which asks nothing. Run against a real public order form (httpbin.org), in
// LS Code's own hidden browser.
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 40000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const sheet = () => js(`document.getElementById('sheet').hidden ? '' : document.getElementById('sheet').innerText.replace(/\\s+/g,' ')`);
const last = () => js(`[...document.querySelectorAll('#feed .tool')].pop()?.innerText.replace(/\\s+/g,' ').slice(0,600)`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 500)}`); };

await until(`typeof S !== 'undefined' && !!S.state`);
await js(`document.querySelector('#mode button[data-mode="auto-edit"]').click()`); await sleep(500);
const steps = [{ do: "open", url: "https://httpbin.org/forms/post" }, { do: "type", name: "Customer name", text: "Maria" }, { do: "click", name: "Submit order" }];
await say("BROWSER: " + JSON.stringify(steps));
// Auto-edit asks about browser work as such first; that one may be answered for the whole session.
await until(`!document.getElementById('sheet').hidden && document.getElementById('sheet').innerText.includes('Let the AI work in your browser')`, 60000);
await js(`document.activeElement.blur()`);
await js(`[...document.querySelectorAll('#sheet button')].find(b=>/^Yes, and don.t ask again/.test(b.textContent.trim())).click()`);
check("in a mode that asks, pressing an order button asks first", await until(`!document.getElementById('sheet').hidden && /Let the AI press "Submit order" on httpbin\\.org\\?/.test(document.getElementById('sheet').innerText)`, 60000), await sheet());
check("it says this is asked every time", (await sheet()).includes("asked every time"), await sheet());
await js(`document.activeElement.blur()`);
await js(`[...document.querySelectorAll('#sheet button')].find(b=>/^No/.test(b.textContent.trim())).click()`);
await idle();
check("after no, the order was not sent and the AI is told to leave it to the user", /NOT DONE|said no/i.test(await last() || "") , await last());
await say("BROWSER: " + JSON.stringify([{ do: "click", name: "Submit order" }]));
check("asked again the next time (a yes is never remembered)", await until(`!document.getElementById('sheet').hidden && document.getElementById('sheet').innerText.includes('Submit order')`, 60000), await sheet());
await js(`document.activeElement.blur()`);
await js(`[...document.querySelectorAll('#sheet button')].find(b=>/^Yes/.test(b.textContent.trim())).click()`);
await idle();
check("after yes, the form is sent and the page moves on", /httpbin\.org\/post/.test(await last() || ""), await last());
// Full access: the same steps, and nothing is asked.
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);
await say("BROWSER: " + JSON.stringify(steps));
await idle();
check("with full access the order button is pressed without asking", (await sheet()) === "" && /httpbin\.org\/post/.test(await last() || ""), await last());
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
