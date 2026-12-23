// The window's Crew page, tried for real against the test stack: a crew is set up from the form,
// started, watched while its robots work, an item is approved, and the AI sets one up from words.
// Run (with the test window up on its inspection port): node dev/app-crew.mjs <folder for pictures>
import { writeFileSync } from "node:fs";
import { join } from "node:path";
const OUT = process.argv[2] || ".";
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(150); } return false; };
const shot = async (name) => writeFileSync(join(OUT, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64"));
const clickText = (sel, text) => js(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(sel)})].find((x) => x.textContent.trim().startsWith(${JSON.stringify(text)})); if (b) b.click(); return !!b; })()`);
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + String(typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 500)}`); };
const board = (...calls) => calls.map((c) => `BOARD: ${JSON.stringify(c)}`).join("\n");
const crewNow = (name) => js(`JSON.stringify((crewPage.state.crews.find((c) => c.name === ${JSON.stringify(name)}) || null))`).then(JSON.parse);
const stageCount = async (name, stage) => (await crewNow(name))?.stages.find((s) => s.name === stage)?.count;

await until(`typeof S !== 'undefined' && !!S.state && typeof crewPage !== 'undefined'`);
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
// Anything left from an earlier run goes first.
await js(`(crewPage.state.crews || []).forEach((c) => post({ t: "do", what: "crew_remove", crew: c.id }))`);
await sleep(1500);

// ---- The way in ----
check("the sidebar has the Crew button", (await js(`!!document.getElementById('open-crew')`)) === true);
await js(`crewPage.show(false)`);
await js(`document.getElementById('open-crew').click()`);
check("with no crew, the page says what a crew is and offers to set one up", await until(`document.querySelector('.crew-hello h1')?.textContent.includes('crew of robots') && !!document.getElementById('crew-wish') && document.querySelectorAll('.starter').length === 3`, 5000));
check("the conversation is put away while the page is open", (await js(`getComputedStyle(document.getElementById('composer')).display`)) === "none");
check("three robots are drawn, moving", (await js(`document.querySelectorAll('.crew-hello .trio svg.fig').length`)) === 3 && (await js(`getComputedStyle(document.querySelector('.crew-hello .s-working .r-all')).animationName`)) === "r-bob");
await sleep(600); await shot("crew-1-hello");

// ---- A starter opens the form with its robots and stages ----
await clickText(".starter", "Bug squad");
check("a starter fills the form", await until(`document.querySelectorAll('.rob-form').length === 3 && document.querySelectorAll('.stage-row').length === 4`, 4000), await js(`document.getElementById('crew').innerText.slice(0, 200)`));
await shot("crew-2-form");
await clickText(".crew-form .foot .btn", "Cancel");

// ---- A crew that cannot work is refused, with the reason, and the form stays ----
const spec = {
  name: "Leads",
  mission: "Find two agencies, check them, and reach the good one.",
  daily_limit: 10,
  stages: [{ name: "found", about: "Fresh from the web" }, { name: "verified", about: "Checked and real", needs_ok: true }, { name: "rejected" }, { name: "contacted" }],
  robots: [
    { name: "Scout", look: "rover", takes: "", gives: ["found"], every: "5m", mode: "full", writes: false, job: `Add the agencies you find.\n${board({ action: "status", text: "Searching the web for agencies" })}\nRUN: Start-Sleep -Seconds 7\n${board({ action: "add", title: "Acme Web", key: "acme.dev", fields: { site: "https://acme.dev" }, note: "Found on a directory." }, { action: "add", title: "Parked Place", key: "parked.dev" }, { action: "notebook", text: "Covered the first directory page." })}\nSLOW:4` },
    { name: "Checker", look: "alien", takes: "found", gives: ["verified", "rejected"], mode: "look", job: `Check each agency.\n${board({ action: "take", count: 5 }, { action: "status", text: "Opening acme.dev" }, { action: "move", item: 1, to: "verified", note: "Real agency, four people.", fields: { email: "hello@acme.dev" } }, { action: "move", item: 2, to: "rejected", note: "Parked domain." })}` },
    { name: "Writer", look: "bot", takes: "verified", gives: ["contacted"], mode: "look", job: `Reach each approved agency.\n${board({ action: "take" }, { action: "move", item: 1, to: "contacted", note: "Offer drafted and filed." })}` },
  ],
};
await js(`openForm(null, ${JSON.stringify({ ...spec, robots: spec.robots.map((r, i) => (i === 1 ? { ...r, gives: [] } : r)) })})`);
await clickText(".crew-form .foot .btn", "Set up the crew");
check("a robot with nowhere to put its work is refused, in words", await until(`!document.getElementById('toast').hidden && document.getElementById('toast').textContent.includes('Checker')`, 5000), await js(`document.getElementById('toast').textContent`));
check("and the form stays open with what was typed", (await js(`document.querySelectorAll('.rob-form').length`)) === 3);

// ---- The same crew, right this time ----
await js(`openForm(null, ${JSON.stringify(spec)})`);
await clickText(".crew-form .foot .btn", "Set up the crew");
check("the crew is set up and its floor is shown", await until(`document.querySelectorAll('.floor .robot').length === 3 && document.querySelector('.crew-title h1')?.textContent === 'Leads'`, 6000), await js(`document.getElementById('toast').textContent`));
check("it starts switched off, robots powered down", (await js(`document.querySelector('.crew-state').textContent`)) === "Off" && (await js(`[...document.querySelectorAll('.floor .robot')].every((r) => r.classList.contains('s-off'))`)) === true);
check("each robot shows its route", (await js(`document.querySelector('.floor .robot .route').textContent`)) === "new → found" && (await js(`document.querySelectorAll('.floor .robot .route')[1].textContent`)) === "found → verified or rejected");
check("the belt has the four stages, the one that needs an OK marked", (await js(`[...document.querySelectorAll('.crate .l')].map((x) => x.textContent).join()`)) === "found,verified,rejected,contacted" && (await js(`document.querySelectorAll('.crate .w')[1].textContent`)) === "needs your OK");
await shot("crew-3-off");

// ---- Instructions added on top, for everyone and for one robot ----
await js(`(() => { const i = document.querySelector('.crew-orders input'); i.value = 'Work on German agencies only.'; i.nextElementSibling.click(); })()`);
check("an instruction for every robot is added and listed", await until(`document.querySelector('.crew-orders .order span')?.textContent === 'Work on German agencies only.'`, 5000), await js(`document.querySelector('.crew-orders').innerText`));
await js(`document.querySelectorAll('.floor .robot')[1].click()`);
await until(`!document.getElementById('modal').hidden`, 3000);
await js(`(() => { const i = document.querySelector('#modal .order-add input'); i.value = 'Skip sites that are not in English.'; i.nextElementSibling.click(); })()`);
check("an instruction for one robot is kept with that robot", await until(`crewPage.state.crews[0].robots[1].orders[0] === 'Skip sites that are not in English.' && crewPage.state.crews[0].robots[0].orders.length === 0`, 5000), await js(`JSON.stringify(crewPage.state.crews[0].robots.map((r) => r.orders))`));
await js(`document.querySelectorAll('.floor .robot')[1].click()`);
check("the robot shows its instructions when opened", await until(`document.querySelector('#modal .order span')?.textContent === 'Skip sites that are not in English.'`, 3000));
await js(`document.querySelector('#modal .order .x-btn').click()`);
check("an instruction can be taken away again", await until(`crewPage.state.crews[0].robots[1].orders.length === 0`, 5000));

// ---- Started: the robots work, and the page follows them ----
await clickText(".crew-title .acts .btn", "Start the crew");
check("the crew is shown as working", await until(`document.querySelector('.crew-state')?.textContent === 'Working'`, 8000));
check("the scout is seen working, with what it says it is doing", await until(`document.querySelector('.floor .robot.s-working .doing')?.textContent.includes('Searching the web')`, 40000), await js(`document.querySelector('.floor .robots').innerText`));
check("a working robot moves faster and the belt runs", (await js(`getComputedStyle(document.querySelector('.floor .robot.s-working .r-arm')).animationName`)) === "r-swing" && (await js(`document.querySelector('.belt').classList.contains('running')`)) === true);
const figBefore = await js(`(() => { window.__fig = document.querySelector('.floor .robot .fig'); return true; })()`);
await shot("crew-4-working");
check("the checker sorted both leads", await until(`(() => { const c = crewPage.state.crews[0]; const n = (s) => c.stages.find((x) => x.name === s).count; return n('verified') === 1 && n('rejected') === 1; })()`, 60000), await crewNow("Leads").then((c) => c?.stages));
check("the robots were patched in place, not drawn again", figBefore && (await js(`window.__fig === document.querySelector('.floor .robot .fig')`)) === true);
check("the page says what waits for the user", await until(`!document.querySelector('.crew-needs').hidden && document.querySelector('.crew-needs .what').textContent.includes('1 item waits for your OK')`, 10000), await js(`document.querySelector('.crew-needs').textContent`));
check("the sidebar button carries the count", (await js(`document.querySelector('#open-crew .badge')?.textContent`)) === "1");
check("the writer waits, and says why", await until(`document.querySelectorAll('.floor .robot')[2].classList.contains('s-waiting') && document.querySelectorAll('.floor .robot .doing')[2].textContent.includes('your OK')`, 10000), await js(`document.querySelectorAll('.floor .robot')[2].innerText`));
await until(`document.querySelectorAll('.floor .robot')[0].classList.contains('s-resting')`, 20000);
check("the scout rests and says when it goes again", /Resting · next turn in \d+m/.test(await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`)), await js(`document.querySelectorAll('.floor .robot .state')[0].textContent`));
check("a resting robot sleeps", (await js(`getComputedStyle(document.querySelector('.floor .robot.s-resting .r-zz')).display`)) === "block" && (await js(`getComputedStyle(document.querySelector('.floor .robot.s-resting .r-eyes')).display`)) === "none");

// ---- The board ----
await clickText(".crew-needs .btn", "Show them");
check("the waiting item is listed with its tag", await until(`document.querySelectorAll('#crew-items .item').length === 1 && document.querySelector('#crew-items .tag').textContent === 'needs your OK'`, 4000));
await js(`document.querySelector('#crew-items .item > button').click()`);
check("opened, it shows what the checker found", await until(`document.querySelector('#crew-items .more')?.innerText.includes('hello@acme.dev') && document.querySelector('#crew-items .more').innerText.includes('Real agency, four people.')`, 3000), await js(`document.querySelector('#crew-items')?.innerText`));
await shot("crew-5-needs-you");
await clickText("#crew-items .row-acts .btn", "Approve");
check("approved, the writer takes it to the end", await until(`crewPage.state.crews[0].stages.find((x) => x.name === 'contacted').count === 1`, 60000), await crewNow("Leads").then((c) => c?.stages));
check("nothing waits any more", await until(`document.querySelector('.crew-needs').hidden && !document.querySelector('#open-crew .badge')`, 8000));
await js(`document.querySelector('.crate[data-stage="contacted"]').click()`);
check("a stage on the belt filters the board", await until(`document.getElementById('crew-board-title').textContent === 'contacted' && document.querySelectorAll('#crew-items .item').length === 1`, 3000));
check("the feed tells the story", ["added \"Acme Web\"", "to verified (waits for your OK)", "You approved 1 item", "to contacted"].every(async (t) => (await js(`document.getElementById('crew-feed').innerText`)).includes(t)) && (await js(`document.getElementById('crew-feed').innerText`)).includes("to contacted"));

// ---- One robot, opened ----
await until(`!document.querySelector('.floor .robot.s-working')`, 30000);
await js(`document.querySelectorAll('.floor .robot')[0].click()`);
check("a robot opens with its job, last turn and notebook", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-body').innerText.includes('Covered the first directory page.') && document.getElementById('modal-body').innerText.includes('Its job')`, 3000), await js(`document.getElementById('modal-body').innerText.slice(0, 300)`));
await shot("crew-6-robot");
await clickText("#modal-actions .btn", "Pause");
check("paused, it is shown powered down", await until(`document.querySelectorAll('.floor .robot')[0].classList.contains('s-paused')`, 6000));
const themeWas = await js(`document.documentElement.dataset.theme`);
await js(`document.documentElement.dataset.theme = 'dark'`); await sleep(400); await shot("crew-7-dark");
await js(`document.documentElement.dataset.theme = 'light'`); await sleep(400); await shot("crew-7-light");
await js(`document.documentElement.dataset.theme = ${JSON.stringify(themeWas)}`);

// ---- Stopped and removed ----
await clickText(".crew-title .acts .btn", "Stop the crew");
check("stopped, the crew is off", await until(`document.querySelector('.crew-state')?.textContent === 'Off'`, 6000));
await clickText(".crew-title .acts .btn", "Remove");
check("removing asks first", await until(`!document.getElementById('modal').hidden && document.getElementById('modal-title').textContent === 'Remove Leads?'`, 3000));
await clickText("#modal-actions .btn", "Remove the crew");
check("removed, the page is back at the start", await until(`!!document.querySelector('.crew-hello') && crewPage.state.crews.length === 0`, 6000));

// ---- The AI sets one up from words ----
const made = { action: "create", name: "Desk", mission: "Collect topics and draft them.", stages: [{ name: "topics" }, { name: "drafted" }], robots: [{ name: "Reader", job: "Collect topics worth writing about and add each one.", gives: ["topics"], every: "1h" }, { name: "Drafter", job: "Write a short draft for each topic into the notes.", takes: "topics", gives: ["drafted"] }] };
await js(`(() => { const w = document.getElementById('crew-wish'); w.value = ${JSON.stringify(`Collect topics and draft them. CREW: ${JSON.stringify(made)}`)}; })()`);
await clickText(".crew-ask .btn", "Set it up for me");
check("asking in words goes to the conversation", await until(`document.getElementById('crew').hidden && document.getElementById('feed').innerText.includes('Set up a crew for this')`, 5000));
check("the AI's crew waits for the user's yes, with the whole plan", await until(`!!S.permission && document.getElementById('sheet').innerText.includes('Set up the crew Desk (2 robots)')`, 40000), await js(`document.getElementById('sheet').innerText.slice(0, 300)`));
check("the plan names each robot's job and that nothing runs yet", (await js(`document.getElementById('sheet').innerText`)).includes("Collect topics worth writing about") && (await js(`document.getElementById('sheet').innerText`)).includes("switched off"));
await shot("crew-8-ai-asks");
await js(`decide("Once")`);
await until(`document.getElementById('status').hidden`, 60000);
await js(`document.getElementById('open-crew').click()`);
check("after the yes, the crew exists, switched off", await until(`crewPage.state.crews.length === 1 && crewPage.state.crews[0].name === 'Desk' && crewPage.state.crews[0].on === false && document.querySelectorAll('.floor .robot').length === 2`, 8000), await js(`JSON.stringify(crewPage.state.crews.map((c) => [c.name, c.on]))`));
await js(`post({ t: "do", what: "crew_remove", crew: crewPage.state.crews[0].id })`);
await sleep(800);
await js(`crewPage.show(false)`);

console.log(`\n${ok} passed, ${bad} failed`);
ws.close();
process.exit(bad ? 1 : 0);
