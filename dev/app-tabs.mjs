// LS Code working in "the user's" browser (a test Chrome started here with two tabs of its own):
// the status line while it works, and afterwards only LS Code's tabs are gone.
import { spawn } from "node:child_process";
import { mkdirSync, readFileSync, existsSync, rmSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const [S, EXE] = [process.argv[2], process.argv[3]];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const prof = `${S}/userchrome`;
try { rmSync(prof, { recursive: true, force: true }); } catch {}
mkdirSync(prof, { recursive: true });
const chrome = spawn("C:/Program Files/Google/Chrome/Application/chrome.exe", ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${prof}`, "--no-first-run", "--no-default-browser-check", "data:text/html,<title>Mine one</title>"], { stdio: "ignore" });
for (let i = 0; i < 100 && !existsSync(`${prof}/DevToolsActivePort`); i++) await sleep(100);
const port = readFileSync(`${prof}/DevToolsActivePort`, "utf8").split(/\r?\n/)[0];
await fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent("data:text/html,<title>Mine two</title>")}`, { method: "PUT" });
const pages = async () => (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).filter((t) => t.type === "page").map((t) => t.title);
await sleep(1200);
const before = (await pages()).sort();

const env = { ...process.env, LSCODE_API_URL: "http://127.0.0.1:3000", LSCODE_HOME: `${S}/ahome`, LSCODE_NO_DEFAULTS: "1", LSCODE_NO_SOUND: "1", LSCODE_BROWSER_PROFILE: prof, LSCODE_APP_DEBUG_PORT: "9333", LSCODE_APP_UI_DIR: resolve(REPO, "src/app/ui") };
const app = spawn(EXE, ["app"], { cwd: `${S}/bproj`, env, stdio: "ignore", detached: true });
app.unref();
await sleep(7000);
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 20000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(100); } return false; };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(extra).replace(/\s+/g, " ").slice(0, 500)}`); };

await until(`!document.getElementById('shell').hidden`);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`);
await sleep(400);
const steps = [{ do: "open", url: "signup.html" }, { do: "open", url: "signup.html", new_tab: true }, { do: "wait", seconds: 4 }];
await js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify("BROWSER: " + JSON.stringify(steps))};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
check("while it works, a quiet line says LS Code is using your Chrome", await until(`!document.getElementById('attention').hidden && document.getElementById('attention').classList.contains('calm') && /LS Code is using your Chrome/.test(document.getElementById('attention-text').textContent)`, 30000), await js(`document.getElementById('attention-text').textContent + ' | ' + [...document.querySelectorAll('#feed > *')].slice(-3).map(e=>e.innerText.slice(0,200)).join(' | ')`));
let during = [];
for (let i = 0; i < 30; i++) { during = await pages(); if (during.length >= before.length + 2) break; await sleep(150); }
check("it opened tabs of its own beside the user's two", during.length === before.length + 2, during.join(", "));
await until(`!document.getElementById('status').hidden`, 2000);
check("the task finishes", await until(`document.getElementById('status').hidden`, 60000));
await sleep(800);
const after = (await pages()).sort();
check("afterwards its tabs are closed and the user's two are still there", JSON.stringify(after) === JSON.stringify(before), `before: ${before.join(", ")} | after: ${after.join(", ")}`);
check("and the line is gone", await js(`document.getElementById('attention').hidden`));
console.log(`\n${ok}/${ok + bad} passed`);
ws.close(); chrome.kill();
