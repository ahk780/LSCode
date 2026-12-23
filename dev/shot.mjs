// node shot.mjs <name> [javascript to run first] [wait ms]  -> <name>.png of the test window, plus console errors seen.
import { writeFileSync } from "node:fs";
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map(); const errors = [];
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text); };
const send = (method, params = {}) => new Promise((resolve) => { const i = ++id; pending.set(i, (m) => resolve(m.result || m.error)); ws.send(JSON.stringify({ id: i, method, params })); });
await send("Runtime.enable");
const [name, code, wait] = process.argv.slice(2);
if (code) { const r = await send("Runtime.evaluate", { expression: code, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) console.log("ERROR", r.exceptionDetails.exception?.description || r.exceptionDetails.text); else if (r.result && r.result.value !== undefined) console.log(String(r.result.value).slice(0, 600)); }
await new Promise((r) => setTimeout(r, Number(wait || 700)));
const r = await send("Page.captureScreenshot", { format: "png" });
writeFileSync(`${name}.png`, Buffer.from(r.data, "base64"));
if (errors.length) console.log("page errors:", errors.join(" | ").slice(0, 600));
ws.close();
