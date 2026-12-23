// The two browser switches in the window's Settings: "Pointer" and "Separate windows".
// The test window must be running (a debug build with LSCODE_APP_DEBUG_PORT=9333 and its own LSCODE_HOME).
//   LSCODE_HOME=<absolute test home> node dev/app-pointer.mjs <folder for the pictures>
import { writeFileSync, readFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";

const OUT = process.argv[2];
const home = process.env.LSCODE_HOME;
if (!OUT || !home) { console.error("usage: LSCODE_HOME=<home> node dev/app-pointer.mjs <folder for the pictures>"); process.exit(2); }
mkdirSync(OUT, { recursive: true });
const targets = await (await fetch(`http://127.0.0.1:${process.env.APP_PORT || "9333"}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map(); const errors = [];
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text); };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(method + ": " + m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const shot = async (name) => { await sleep(350); writeFileSync(join(OUT, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64")); console.log(`  saved ${name}.png`); };
const until = async (expr, ms = 8000) => { const end = Date.now() + ms; while (Date.now() < end) { if (await js(expr)) return true; await sleep(100); } return false; };
let passed = 0, failed = 0;
const ok = (name, cond, extra) => { if (cond) { passed++; console.log(`PASS ${name}`); } else { failed++; console.log(`FAIL ${name}${extra === undefined ? "" : `: ${typeof extra === "string" ? extra : JSON.stringify(extra)}`}`); } };
const saved = () => { try { return JSON.parse(readFileSync(join(home, "settings.json"), "utf8")); } catch { return {}; } };
await send("Runtime.enable");

// The switch in the row with this name, as the page has it: where it is, whether it is on, and what the row says.
const row = (name) => js(`(()=>{const r=[...document.querySelectorAll('#settings-body .row')].find(r=>r.querySelector('.n')&&r.querySelector('.n').textContent===${JSON.stringify(name)});if(!r)return null;const b=r.querySelector('[role=switch]');const g=r.closest('.group');return {on:b.getAttribute('aria-checked')==='true',label:b.getAttribute('aria-label'),about:r.querySelector('.d').textContent,group:g&&g.querySelector('h3').textContent,h:Math.round(r.getBoundingClientRect().height)}})()`);
const press = (name) => js(`(()=>{const r=[...document.querySelectorAll('#settings-body .row')].find(r=>r.querySelector('.n')&&r.querySelector('.n').textContent===${JSON.stringify(name)});r.querySelector('[role=switch]').click()})()`);
const show = (name) => js(`(()=>{const r=[...document.querySelectorAll('#settings-body .row')].find(r=>r.querySelector('.n')&&r.querySelector('.n').textContent===${JSON.stringify(name)});r.scrollIntoView({block:'center'})})()`);

ok("the window is signed in and ready", await until(`typeof S!=='undefined'&&S.boot&&S.boot.signedIn!==false&&!!S.settings`), await js(`JSON.stringify(typeof S!=='undefined'&&S.boot)`));
await js(`document.getElementById('settings').hidden&&document.getElementById('open-settings').click()`);
ok("Settings opens", await until(`!document.getElementById('settings').hidden&&document.querySelectorAll('#settings-body .row').length>3`));
await js(`showSettingsPage("Browser")`);

// As it comes: the pointer on, one shared window.
let p = await row("Pointer"), w = await row("Separate windows");
console.log("  rows:", JSON.stringify({ p, w }));
ok("both switches are in the Browser part, and shown there", p && w && p.group === "Browser" && w.group === "Browser" && p.h > 30 && w.h > 30, { p, w });
ok("the pointer is on unless switched off", p && p.on === true);
ok("a window for each AI is off unless switched on", w && w.on === false);
ok("each says in one short line what it does", p && w && p.about.length < 90 && w.about.length < 90 && /clicks and scrolls/.test(p.about) && /window of its own/.test(w.about), [p && p.about, w && w.about]);
ok("each switch is named for a screen reader", p && w && p.label === "Pointer" && w.label === "Separate windows");
await show("Pointer");
await shot("settings-browser-dark-or-light-1");

// Switching one: the page shows it, the saved settings have it, and the line under them follows.
await press("Pointer");
ok("the pointer switch goes off", await until(`(()=>{const r=[...document.querySelectorAll('#settings-body .row')].find(r=>r.querySelector('.n').textContent==='Pointer');return r.querySelector('[role=switch]').getAttribute('aria-checked')==='false'})()`));
ok("and is saved for new conversations", await untilSaved((s) => s.browser_pointer_off === true), saved());
await press("Separate windows");
ok("the windows switch goes on", await until(`(()=>{const r=[...document.querySelectorAll('#settings-body .row')].find(r=>r.querySelector('.n').textContent==='Separate windows');return r.querySelector('[role=switch]').getAttribute('aria-checked')==='true'})()`));
ok("and is saved for new conversations", await untilSaved((s) => s.browser_windows === true), saved());
ok("the line under them says a window, not background tabs", await js(`[...document.querySelectorAll('#settings-body .group')].find(g=>g.querySelector('h3').textContent==='Browser').textContent.includes('The AI works in a window it opens itself')`));
ok("the conversation that is open has both", await js(`S.settings.browser_pointer_off===true&&S.settings.browser_windows===true`));
await show("Pointer");
await shot("settings-browser-switched");
// And back, so the test home is left as it was.
await press("Pointer");
await press("Separate windows");
ok("both go back", await untilSaved((s) => !s.browser_pointer_off && !s.browser_windows), saved());
ok("the line under them says background tabs again", await js(`[...document.querySelectorAll('#settings-body .group')].find(g=>g.querySelector('h3').textContent==='Browser').textContent.includes('The AI works in background tabs it opens itself')`));

// The same part in the other look, and in a narrow window.
const theme = await js(`document.documentElement.dataset.theme||document.documentElement.className||''`);
console.log("  look now:", JSON.stringify(theme));
await js(`(()=>{const d=document.documentElement;const dark=(d.dataset.theme||'').includes('dark')||d.classList.contains('dark');if(typeof setTheme==='function')setTheme(dark?'light':'dark');else d.dataset.theme=dark?'light':'dark'})()`);
await show("Pointer");
await shot("settings-browser-other-look");
await js(`(()=>{const d=document.documentElement;const dark=(d.dataset.theme||'').includes('dark')||d.classList.contains('dark');if(typeof setTheme==='function')setTheme(dark?'light':'dark');else d.dataset.theme=dark?'light':'dark'})()`);
await send("Emulation.setDeviceMetricsOverride", { width: 520, height: 760, deviceScaleFactor: 1, mobile: false });
await show("Pointer");
await shot("settings-browser-narrow");
const fit = await js(`(()=>{const rows=[...document.querySelectorAll('#settings-body .row')].filter(r=>['Pointer','Separate windows'].includes(r.querySelector('.n').textContent));return rows.every(r=>{const b=r.querySelector('[role=switch]').getBoundingClientRect();return b.right<=innerWidth&&b.left>=0&&r.scrollWidth<=r.clientWidth+1})})()`);
ok("in a narrow window the rows still fit, switch and all", fit);
await send("Emulation.clearDeviceMetricsOverride");
await js(`document.getElementById('close-settings').click()`);
ok("no errors on the page", errors.length === 0, errors.join(" | ").slice(0, 400));

async function untilSaved(cond, ms = 6000) { const end = Date.now() + ms; while (Date.now() < end) { if (cond(saved())) return true; await sleep(120); } return false; }
console.log(`\n${passed} passed, ${failed} failed`);
ws.close();
process.exit(failed ? 1 : 0);
