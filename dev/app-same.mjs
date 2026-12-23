// Two conversations at work in the same folder, in LS Code's window: each has one row, a click
// opens exactly the one that was clicked (the running conversation itself, never a second copy),
// and the rows keep their places while both work.
// Run (with the test window up, started fresh): node dev/app-same.mjs <the test home>
import { readdirSync } from "node:fs";
import { join } from "node:path";
const HOME = process.argv[2];
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 500)}`); };
// The rows of the list, top to bottom: which conversation, its title, and how it is marked.
const rows = () => js(`JSON.stringify([...document.querySelectorAll('#sessions .session')].map((r) => ({ id: r.dataset.id || '', title: r.querySelector('.t').textContent, current: r.classList.contains('current'), live: r.classList.contains('live'), m: r.querySelector('.when').textContent })))`).then(JSON.parse);
const refresh = async () => { await js(`post({ t: "sessions" })`); await sleep(900); };
const click = (word) => js(`(() => { const r = [...document.querySelectorAll('#sessions .session.row')].find((x) => x.querySelector('.t').textContent.includes(${JSON.stringify(word)})); if (r) r.querySelector('.open').click(); return !!r; })()`);
const wait = `RUN: Start-Sleep -Seconds 45`;

await until(`typeof S !== 'undefined' && !!S.state`);
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(500);

// ---- Two conversations in one folder, both at work ----
await say(`ALPHA job, the first of two\n${wait}`);
check("the first conversation is at work", await until(`S.busy && S.state && S.state.session`, 20000));
const alpha = await js(`S.state.session`);
await until(`S.sessions.some((s) => s.id === ${JSON.stringify(alpha)})`, 15000);
await js(`document.getElementById('new-session').click()`);
check("a new conversation opens in the same folder while the first works on", await until(`!S.busy && document.querySelectorAll('#feed > *').length === 0`, 15000));
await js(`document.querySelector('#mode button[data-mode="full"]').click()`); await sleep(400);
await say(`BRAVO job, the second of two\n${wait}`);
check("the second conversation is at work too", await until(`S.busy && S.state && S.state.session && S.state.session !== ${JSON.stringify(alpha)}`, 20000));
const bravo = await js(`S.state.session`);
await until(`S.sessions.some((s) => s.id === ${JSON.stringify(bravo)})`, 15000);
await refresh();

let list = await rows();
const titled = (word) => list.filter((r) => r.title.includes(word));
check("each conversation has exactly one row", titled("ALPHA").length === 1 && titled("BRAVO").length === 1 && list.length === 2, list);
check("the one on screen is marked as open, the other as working in the background", titled("BRAVO")[0]?.current && titled("ALPHA")[0]?.live && titled("ALPHA")[0]?.m === "Working", list);
const order = list.map((r) => r.id).join();

// ---- A click opens what was clicked: the conversation at work itself ----
for (const [round, word, want, other] of [[1, "ALPHA", alpha, "BRAVO"], [2, "BRAVO", bravo, "ALPHA"], [3, "ALPHA", alpha, "BRAVO"]]) {
  await click(word);
  check(`click ${round}: ${word} opens, and it is ${word}'s own conversation`, await until(`S.state && S.state.session === ${JSON.stringify(want)} && document.getElementById('feed').innerText.includes(${JSON.stringify(word + " job")})`, 15000), await js(`JSON.stringify([S.state && S.state.session, document.getElementById('feed').innerText.slice(0, 80)])`));
  check(`click ${round}: it is still at work, not started over`, (await js(`S.busy`)) === true && !(await js(`document.getElementById('feed').innerText`)).includes(`${other} job`));
  await refresh();
  list = await rows();
  check(`click ${round}: still one row each, in the same places`, list.length === 2 && list.map((r) => r.id).join() === order, list);
  check(`click ${round}: ${word} is the open one, ${other} works in the background`, titled(word)[0]?.current && titled(other)[0]?.live && !titled(other)[0]?.current, list);
}

// ---- The rows hold still while both work (each is saved every few seconds) ----
let moved = false;
for (let i = 0; i < 6; i++) { await refresh(); if ((await rows()).map((r) => r.id).join() !== order) moved = true; await sleep(1200); }
check("the rows do not change places while both conversations work", !moved);

// ---- Both finish as themselves: two conversations, not copies ----
check("the open one finishes", await until(`!S.busy`, 90000));
await until(`S.running.length === 0`, 30000).catch(() => {});
for (let i = 0; i < 20 && (await js(`S.running.length`)) > 0; i++) await refresh();
list = await rows();
check("when both are done there are still exactly two conversations, in the same places", list.length === 2 && list.map((r) => r.id).join() === order && !list.some((r) => r.live), list);
const saved = readdirSync(join(HOME, "sessions")).filter((f) => f.endsWith(".json"));
check("and two saved conversations on disk: no copy was made by opening one", saved.length === 2, saved);
await click("BRAVO");
check("a finished conversation opens with its own answer", await until(`S.state && S.state.session === ${JSON.stringify(bravo)} && document.getElementById('feed').innerText.includes('BRAVO job')`, 15000));

// ---- Newest first: the conversation used last goes to the top, and stays there ----
await sleep(16000);
await click("ALPHA");
await until(`S.state && S.state.session === ${JSON.stringify(alpha)}`, 15000);
await say("ALPHA again\nRUN: Start-Sleep -Seconds 4");
await until(`S.busy`, 15000);
await refresh();
list = await rows();
check("a conversation that is used again moves to the top", list[0]?.id === alpha && list[1]?.id === bravo, list);
await until(`!S.busy`, 60000);
await sleep(3000); await refresh();
check("and it stays there once its task is over", (await rows())[0]?.id === alpha);

// ---- LS Code's own browser, opened to be set up; what is added there is listed ----
await js(`post({ t: "do", what: "browser_open", url: "about:blank" })`);
check("opening LS Code's browser to set it up is confirmed", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes("LS Code's browser is open")`, 15000), await js(`document.getElementById('toast').textContent`));
await js(`post({ t: "q", what: "browser" })`);
check("the extensions added to it are known (none in a new one)", await until(`S.browserInfo && Array.isArray(S.browserInfo.extensions) && S.browserInfo.extensions.length === 0`, 8000), await js(`JSON.stringify(S.browserInfo || null)`));

console.log(`\n${ok} passed, ${bad} failed`);
ws.close();
process.exit(bad ? 1 : 0);
