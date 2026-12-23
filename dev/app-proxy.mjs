// LessStrict cannot be reached and a proxy is saved: the start screen names the proxy and offers
// to connect without it. Run against an address nothing answers on.
const PORT = process.env.APP_PORT || "9333";
const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(200); } return false; };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 400)}`); };
const card = () => js(`document.querySelector('.signin-card').innerText`);
await until(`!document.getElementById('signin').hidden`, 30000); await js(`document.getElementById('signin-go').click()`);
check("the screen says LessStrict cannot be reached, not 'sign in'", await until(`document.getElementById('signin-title').textContent === 'LS Code cannot reach LessStrict'`, 60000), await card());
check("it names the proxy with its password hidden", (await card()).includes("sam:****@127.0.0.1:9") && !(await card()).includes("hunter2pw"), await card());
check("it offers to connect without the proxy", await js(`!document.getElementById('signin-noproxy').hidden`));
await js(`document.getElementById('signin-noproxy').click()`);
check("after that the proxy is no longer blamed, and the screen says to check the internet", await until(`document.getElementById('signin-noproxy').hidden && document.getElementById('signin-about').textContent.includes('Check your internet connection') && !document.getElementById('signin-error').hidden`, 60000), await card());
console.log(`\n${ok}/${ok + bad} passed`);
ws.close();
