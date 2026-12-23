// The list of conversations in LS Code's window, and going from one conversation to another.
//
// The list is one list, the conversation used last on top. A row has two lines: its title with
// the cross that deletes it, and under it when it was used and the project it is in (the last
// part of the folder's path). A row whose AI is at work shows it in motion. Opening another
// conversation shows it whole and at its end: it is never seen being written out from the top.
//
// The test window must be running: a debug build started in <home>/../side-proj/users with
// LSCODE_APP_DEBUG_PORT=9333, LSCODE_APP_UI_DIR=<repo>/src/app/ui and LSCODE_HOME=<home>, signed in
// to the local stack with the mock provider (tools on: mock-tools.mjs on).
//   node dev/app-side.mjs <test home> <folder for the pictures>
import { writeFileSync, readFileSync, mkdirSync, readdirSync, existsSync, statSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { randomBytes } from "node:crypto";

const PORT = process.env.APP_PORT || "9333";
const HOME = process.argv[2] && resolve(process.argv[2]);
const OUT = process.argv[3] && resolve(process.argv[3]);
if (!HOME || !OUT) { console.error("usage: node dev/app-side.mjs <test home> <folder for the pictures>"); process.exit(2); }
mkdirSync(OUT, { recursive: true });
const ROOT = resolve(HOME, "..", "side-proj");
const USERS = join(ROOT, "users"), API = join(ROOT, "api-server");
for (const d of [USERS, API]) mkdirSync(d, { recursive: true });

const targets = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map(); const errors = [];
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text); };
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (m) => (m.error ? rej(new Error(`${method}: ${m.error.message}`)) : res(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const until = async (expr, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await js(expr)) return true; } catch {} await sleep(120); } return false; };
const shot = async (name) => { await sleep(350); writeFileSync(join(OUT, `${name}.png`), Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64")); console.log(`  saved ${name}.png`); };
const say = (text) => js(`(()=>{const i=document.getElementById('input');i.value=${JSON.stringify(text)};i.dispatchEvent(new Event('input'));document.getElementById('send').click()})()`);
const idle = async () => { await until(`!document.getElementById('status').hidden`, 3000); return until(`document.getElementById('status').hidden`, 90000); };
const ready = () => until(`!document.getElementById('shell').hidden && typeof S !== 'undefined' && !!S.state && !S.loading`, 30000);
const refresh = async () => { await js(`post({t:'sessions'})`); await sleep(700); };
const mode = async (m) => { await js(`document.querySelector('#mode button[data-mode="${m}"]').click()`); await sleep(400); };
let passed = 0, failed = 0;
const ok = (name, cond, extra) => { if (cond) { passed++; console.log(`PASS ${name}`); } else { failed++; console.log(`FAIL ${name}${extra === undefined ? "" : `  -> ${(typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 700)}`}`); } };
await send("Runtime.enable");
await send("Page.enable");

// ---- what the page is asked ----
// The rows as a person reads them: where each part stands, and what it says.
const rows = () => js(`[...document.querySelectorAll('#sessions .session.row:not(.going)')].map(r=>{const b=r.getBoundingClientRect(),q=(s)=>r.querySelector(s),box=(e)=>{const x=e.getBoundingClientRect();return {l:Math.round(x.left-b.left),r:Math.round(b.right-x.right),t:Math.round(x.top-b.top),w:Math.round(x.width),h:Math.round(x.height)}};const del=q('.del'),sign=q('.sign');return {key:r.dataset.key,id:r.dataset.id,title:q('.t').textContent,when:q('.when').textContent,project:q('.pname').textContent,path:q('.open').title.split('\\n')[1]||'',current:r.classList.contains('current'),live:r.classList.contains('live'),waiting:r.classList.contains('waiting'),h:Math.round(b.height),t:box(q('.t')),whenBox:box(q('.when')),projBox:box(q('.proj')),del:del.hidden?null:box(del),delShown:!del.hidden&&+getComputedStyle(del).opacity,sign:getComputedStyle(sign).display!=='none',signSpins:getComputedStyle(sign).animationName,foot:getComputedStyle(r,'::after').content==='none'?'none':getComputedStyle(r,'::after').animationName,mark:+getComputedStyle(r,'::before').opacity}})`);
const row = async (title) => (await rows()).find((r) => r.title === title);
const clickRow = (title) => js(`[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(title)}).querySelector('.open').click()`);
// What is on screen in every frame from a click on, for `ms`: how much of the conversation is
// there, where it is scrolled to, and how much of it can be seen.
const WATCH = `window.__watch = (ms) => new Promise((done) => { const out=[], t0=performance.now(); const sc=document.getElementById('scroll'), feed=document.getElementById('feed'), main=document.getElementById('main'), wel=document.getElementById('welcome'), box=document.querySelector('.input-box'); const tick=()=>{ out.push({ t:Math.round(performance.now()-t0), n:feed.childElementCount, gap:Math.round(sc.scrollHeight-sc.scrollTop-sc.clientHeight), top:Math.round(sc.scrollTop), op:+(+getComputedStyle(sc).opacity).toFixed(2), feedSeen:getComputedStyle(feed).visibility!=='hidden', cls:main.className, wel:!wel.hidden, box:Math.round(box.getBoundingClientRect().top), first:(feed.firstElementChild&&feed.firstElementChild.textContent.slice(0,22))||'', title:document.getElementById('title').textContent }); if (performance.now()-t0<ms) requestAnimationFrame(tick); else done(out); }; requestAnimationFrame(tick); });`;
const watchClick = (title, ms = 1600) => js(`(async()=>{ ${WATCH} const p=window.__watch(${ms}); [...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(title)}).querySelector('.open').click(); return await p; })()`);
const watchDo = (code, ms = 1600) => js(`(async()=>{ ${WATCH} const p=window.__watch(${ms}); ${code}; return await p; })()`);
const state = () => js(`(()=>{const sc=document.getElementById('scroll'),feed=document.getElementById('feed');return {n:feed.childElementCount,gap:Math.round(sc.scrollHeight-sc.scrollTop-sc.clientHeight),first:(feed.firstElementChild&&feed.firstElementChild.textContent.slice(0,22))||'',last:(feed.lastElementChild&&feed.lastElementChild.textContent.slice(0,60))||'',title:document.getElementById('title').textContent,chip:document.getElementById('project-chip')?.textContent,cls:document.getElementById('main').className,loading:S.loading,busy:S.busy}})()`);

// ---- conversations to test with: long ones, written straight into the test home ----
const sessionsDir = join(HOME, "sessions");
// Each run names its conversations after itself, and clears away what earlier runs of this test left.
const TAG = randomBytes(2).toString("hex");
const OURS = /^(Alpha long history|Beta second talk|Gamma short note|Delta to delete)( \w{4})?$|^ECHO: seed for the list test|^RUN: ping -n (30|2) 127\.0\.0\.1$|^LONG:1800$/;
await ready();
await js(`document.getElementById('new-session').click()`);
await sleep(900);
for (const f of existsSync(sessionsDir) ? readdirSync(sessionsDir).filter((f) => f.endsWith(".json")) : []) {
  try { if (OURS.test(JSON.parse(readFileSync(join(sessionsDir, f), "utf8")).title || "")) rmSync(join(sessionsDir, f)); } catch {}
}
await ready();
await mode("full");
// One real turn, so that there is a saved conversation to take the shape of a file from.
await say(`ECHO: seed for the list test ${TAG}`);
await idle();
await sleep(1200);
const template = JSON.parse(readFileSync(join(sessionsDir, readdirSync(sessionsDir).filter((f) => f.endsWith(".json")).map((f) => ({ f, at: statSync(join(sessionsDir, f)).mtimeMs })).sort((a, b) => b.at - a.at)[0].f), "utf8"));
const now = Math.floor(Date.now() / 1000);
function longTalk(title, cwd, turns, updated) {
  const sid = `s_${randomBytes(16).toString("hex")}`;
  const transcript = [];
  for (let i = 1; i <= turns; i++) {
    transcript.push({ UserMessage: `${title}: question ${i}. Please look into part ${i} and say what you find.` });
    transcript.push({ Text: `## Part ${i}\n\nHere is what part ${i} does. It reads the settings, checks them against the limits and writes the result.\n\n- first point of part ${i}\n- second point of part ${i}\n\n\`\`\`rust\nfn part_${i}() -> u32 {\n    ${i} * 2\n}\n\`\`\`\n` });
    const tool = `call_${sid.slice(2, 10)}_${i}`;
    transcript.push({ ToolStarted: { id: tool, summary: `Read src/part_${i}.rs`, detail: null, access: "Read" } });
    transcript.push({ ToolFinished: { id: tool, ok: true, output: `fn part_${i}() -> u32 {\n    ${i} * 2\n}` } });
    transcript.push({ Text: `That is all of part ${i}. ${i === turns ? `The end of ${title}.` : ""}` });
  }
  // What the model is given agrees with what is shown: a saved conversation whose last answer is not
  // among the shown ones gets it put back at the end (a repair for files of old versions).
  const messages = [{ role: "user", content: transcript[transcript.length - 5].UserMessage }, { role: "assistant", content: transcript[transcript.length - 1].Text }];
  writeFileSync(join(sessionsDir, `${sid}.json`), JSON.stringify({ ...template, id: sid, cwd, title, named: true, updated, messages, transcript, goal: null, timers: [], summary: template.summary ?? null }));
  return { id: sid, title, cwd, end: `The end of ${title}.` };
}
const ALPHA = longTalk(`Alpha long history ${TAG}`, USERS, 70, now - 400);
const BETA = longTalk(`Beta second talk ${TAG}`, API, 45, now - 3 * 3600);
const GAMMA = longTalk(`Gamma short note ${TAG}`, USERS, 2, now - 3 * 86400);
const DELTA = longTalk(`Delta to delete ${TAG}`, API, 1, now - 5 * 86400);
await refresh();
ok("the conversations are listed", await until(`document.querySelectorAll('#sessions .session.row').length >= 5`, 8000), await js(`document.getElementById('sessions').innerText`));

// ---------------------------------------------------------------- the list
console.log("\n# the list");
ok("no folder groups, no carets, no switch between two kinds of list", await js(`!document.querySelector('.project, .project-head, .project-name, .caret, .group-toggle, .show-more')`));
{
  const list = await rows();
  const a = list.find((r) => r.title === ALPHA.title), b = list.find((r) => r.title === BETA.title), g = list.find((r) => r.title === GAMMA.title);
  console.log("  a row:", JSON.stringify(b));
  ok("every row is a direct child of the list", await js(`[...document.querySelectorAll('#sessions .session.row')].every(r=>r.parentElement.id==='sessions')`));
  ok("a row is two lines: the title above, the time and the project under it", b && b.t.t < b.whenBox.t && Math.abs(b.whenBox.t - b.projBox.t) <= 3 && b.h >= 44 && b.h <= 64, b);
  ok("the time is at the left, the project at the right", b && b.whenBox.l <= 16 && b.projBox.r <= 14 && b.projBox.l > b.whenBox.l + b.whenBox.w, b);
  ok("the project is the last part of the folder's path", a && b && a.project === "users" && b.project === "api-server" && a.path.replace(/\\/g, "/").endsWith("/side-proj/users"), [a && a.project, b && b.project, a && a.path]);
  ok("the time says how long ago", b && /^3 h ago$/.test(b.when) && g && /^3 days ago$/.test(g.when) && a && /min ago$/.test(a.when), [a && a.when, b && b.when, g && g.when]);
  ok("the cross is at the end of the title's line", b && b.del && b.del.r <= 8 && b.del.t <= 8 && b.del.t + b.del.h <= b.whenBox.t + 4 && b.t.l + b.t.w <= b.h * 20 && b.del.w >= 20, b);
  ok("the title leaves room for the cross", await js(`(()=>{const r=[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(BETA.title)});const t=r.querySelector('.t').getBoundingClientRect(),d=r.querySelector('.del').getBoundingClientRect(),cs=getComputedStyle(r.querySelector('.t'));return t.right-parseFloat(cs.paddingRight)<=d.left+1})()`));
  ok("the newest is on top", list.findIndex((r) => r.title === ALPHA.title) < list.findIndex((r) => r.title === BETA.title) && list.findIndex((r) => r.title === BETA.title) < list.findIndex((r) => r.title === GAMMA.title), list.map((r) => r.title));
  const cur = list.filter((r) => r.current);
  ok("the conversation on screen is the one marked, and only it", cur.length === 1 && cur[0].mark === 1 && list.filter((r) => !r.current).every((r) => r.mark === 0) && cur[0].title.includes("seed"), cur);
  ok("the open conversation has no cross; the others do", cur[0].del === null && b.del !== null);
  ok("each project has its own colour", await js(`(()=>{const hue=(t)=>[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===t).style.getPropertyValue('--h');return hue(${JSON.stringify(ALPHA.title)})===hue(${JSON.stringify(GAMMA.title)})&&hue(${JSON.stringify(ALPHA.title)})!==hue(${JSON.stringify(BETA.title)})})()`));
  ok("the head of the list says Conversations and opens a folder", await js(`document.querySelector('.side-title.with-button span').textContent==='Conversations' && !!document.getElementById('add-project').querySelector('svg') && document.getElementById('add-project').getAttribute('aria-label')==='Open a folder'`));
  ok("a row tells a screen reader what it is", await js(`[...document.querySelectorAll('#sessions .session.row .open')].find(b=>b.getAttribute('aria-label').startsWith(${JSON.stringify(BETA.title)})).getAttribute('aria-label')`) === `${BETA.title}, 3 h ago, in api-server`);
}
// The cross shows under the pointer.
{
  const at = await js(`(()=>{const r=[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(BETA.title)}).getBoundingClientRect();return {x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`);
  const before = (await row(BETA.title)).delShown;
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x, y: at.y });
  await sleep(350);
  const over = (await row(BETA.title)).delShown;
  ok("the cross shows when the pointer is on the row", before === 0 && over === 1, [before, over]);
  await shot("list-dark-hover");
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x + 600, y: at.y });
}
// Drawing the list again keeps the rows that are there.
{
  await js(`window.__rows=[...document.querySelectorAll('#sessions .session.row')]`);
  await refresh(); await js(`drawSessions()`); await refresh();
  ok("drawing the list again keeps its rows; none is made anew", await js(`window.__rows.every(r=>r.isConnected) && [...document.querySelectorAll('#sessions .session.row')].every((r,i)=>r===window.__rows[i])`));
}
// Search: by title and by project.
{
  const find = async (text) => { await js(`(()=>{const f=document.getElementById('find');f.value=${JSON.stringify(text)};f.dispatchEvent(new Event('input'))})()`); await sleep(250); return (await rows()).map((r) => r.title); };
  const byTitle = await find(`beta second talk ${TAG}`);
  ok("search narrows the list by title", byTitle.length === 1 && byTitle[0] === BETA.title, byTitle);
  const byProject = await find("api-serv");
  ok("and by project", byProject.length >= 2 && byProject.includes(BETA.title) && byProject.includes(DELTA.title) && !byProject.includes(ALPHA.title) && !byProject.includes(GAMMA.title), byProject);
  await find("zzz-nothing");
  ok("and says when nothing matches", await js(`document.querySelector('#sessions .none')?.textContent`) === "No conversation matches.");
  const all = await find("");
  ok("and the whole list is back when the search is emptied", all.includes(ALPHA.title) && all.includes(GAMMA.title) && !(await js(`!!document.querySelector('#sessions .none')`)), all);
}

// ---------------------------------------------------------------- opening another conversation
console.log("\n# opening another conversation");
// What may be seen in any frame: the conversation that was open, whole; or the new one, whole and at its end.
// (How many parts the new one has on the page is what it has when it is all there: the last frame.)
function judge(frames, from, to) {
  const seen = frames.filter((f) => f.op > 0.03 && f.feedSeen);
  const all = frames[frames.length - 1].n;
  const isOld = (f) => f.n === from.n && f.first === from.first;
  const isNew = (f) => f.n === all && f.first === to.first;
  const half = seen.filter((f) => !isOld(f) && !(isNew(f) && f.gap <= 3));
  const hidden = frames.filter((f) => f.op <= 0.03);
  const shown = frames.findIndex((f, i) => i > 0 && isNew(f) && f.op >= 0.5);
  const last = frames[frames.length - 1];
  return {
    half, hiddenFrames: hidden.length,
    shownAt: shown < 0 ? null : frames[shown].t,
    fadedOut: hidden.length > 0 && frames.findIndex((f) => f.op <= 0.03) > 0,
    welcome: frames.filter((f) => f.wel && f.op > 0.03).length,
    empty: frames.filter((f) => /\bempty\b/.test(f.cls)).length,
    boxMoves: Math.max(...frames.map((f) => f.box)) - Math.min(...frames.map((f) => f.box)),
    scrolledPast: seen.filter((f) => isNew(f) && f.gap > 3).length,
    last,
    done: last.op === 1 && isNew(last) && last.gap <= 3 && !/swapping|holding|slow/.test(last.cls),
    titleAt: (frames.find((f) => f.title === to.title) || {}).t,
  };
}
const firstOf = (c) => `${c.title}: question 1. Please look into part 1`.slice(0, 22);
const A = { first: firstOf(ALPHA), title: ALPHA.title }, B = { first: firstOf(BETA), title: BETA.title }, G = { first: firstOf(GAMMA), title: GAMMA.title };
// The last words of the conversation are in the part of the page that is in view.
const endInView = (c) => js(`(()=>{const sc=document.getElementById('scroll').getBoundingClientRect();return [...document.querySelectorAll('#feed .msg-ai')].some(m=>m.textContent.includes(${JSON.stringify(c.end)})&&m.getBoundingClientRect().bottom<=sc.bottom+2&&m.getBoundingClientRect().bottom>sc.top)})()`);
{
  // From the short seed conversation to a long one.
  const before = await state();
  const frames = await watchClick(ALPHA.title);
  const v = judge(frames, before, A);
  console.log(`  ${frames.length} frames; unseen for ${v.hiddenFrames}; shown at ${v.shownAt} ms; title at ${v.titleAt} ms`);
  ok("a long conversation opens whole: no frame shows it half written", v.half.length === 0, v.half.slice(0, 4));
  ok("it is shown at its end, never scrolled past from the top", v.scrolledPast === 0 && v.done, v.last);
  ok("what was open fades out first", v.fadedOut);
  ok("the greeting of an empty conversation is not flashed in between", v.welcome === 0 && v.empty === 0, [v.welcome, v.empty]);
  ok("the message box stays where it is", v.boxMoves <= 2, v.boxMoves);
  ok("it is there within a second", v.shownAt !== null && v.shownAt < 1000, v.shownAt);
  ok("the title follows the click at once", v.titleAt !== undefined && v.titleAt <= 60, v.titleAt);
  const s = await state();
  ok("the end of the conversation is what is in view", (await endInView(ALPHA)) && s.gap <= 3 && s.chip === "users" && s.n > 200, s);
  ok("its row is the one marked now", (await rows()).filter((r) => r.current).map((r) => r.title).join() === ALPHA.title);
  ok("the note that it was resumed is at the end", await js(`[...document.querySelectorAll('#feed .note')].some(n=>n.textContent.startsWith('Resumed the session'))`));
  ok("the answer ends as it was saved, with nothing added to it", await js(`[...document.querySelectorAll('#feed .msg-ai')].pop().textContent.trim().endsWith(${JSON.stringify(ALPHA.end)})`));
}
{
  // From one long conversation to another, in another project.
  const before = await state();
  const frames = await watchClick(BETA.title);
  const v = judge(frames, { n: before.n, first: before.first }, B);
  console.log(`  ${frames.length} frames; unseen for ${v.hiddenFrames}; shown at ${v.shownAt} ms`);
  ok("from one long conversation to another: nothing half written is seen", v.half.length === 0 && v.scrolledPast === 0 && v.done, v.half.slice(0, 3).concat([v.last]));
  ok("no greeting, no jump of the message box, on the way", v.welcome === 0 && v.empty === 0 && v.boxMoves <= 2, [v.welcome, v.empty, v.boxMoves]);
  const s = await state();
  ok("the project named at the top is the other one now", s.chip === "api-server" && s.title === BETA.title && (await endInView(BETA)), s);
  await shot("conversation-dark");
}
{
  // Quickly from one to the next, before the first is there.
  await js(`(()=>{const go=(t)=>[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===t).querySelector('.open').click();go(${JSON.stringify(ALPHA.title)});setTimeout(()=>go(${JSON.stringify(GAMMA.title)}),40)})()`);
  await sleep(2600);
  const s = await state();
  ok("two rows clicked one right after the other: the page settles on one of them, whole", !s.loading && !/swapping|holding/.test(s.cls) && s.gap <= 3 && ((s.first === G.first && s.title === GAMMA.title && (await endInView(GAMMA))) || (s.first === A.first && s.title === ALPHA.title && (await endInView(ALPHA)))), s);
  const marked = (await rows()).filter((r) => r.current).map((r) => r.title);
  ok("and the list marks that same one", marked.length === 1 && marked[0] === s.title, [marked, s.title]);
}
{
  // The same again and again: every time whole, every time at the end.
  let bad = 0; const times = [];
  for (const c of [ALPHA, BETA, ALPHA, GAMMA, BETA]) {
    const cur = await state();
    if (cur.title === c.title) continue;
    const frames = await watchClick(c.title, 1400);
    const v = judge(frames, { n: cur.n, first: cur.first }, { first: firstOf(c) });
    if (v.half.length || !v.done || v.welcome || v.empty || v.boxMoves > 2 || !(await endInView(c))) bad++;
    times.push(v.shownAt);
  }
  console.log(`  shown after ${times.join(", ")} ms`);
  ok("five more times back and forth, the same every time", bad === 0 && times.every((t) => t !== null && t < 1000), times);
}
{
  // A new conversation: what was open fades, the greeting comes; from an empty one nothing blinks.
  const before = await state();
  const frames = await watchDo(`document.getElementById('new-session').click()`, 1200);
  const last = frames[frames.length - 1];
  const half = frames.filter((f) => f.op > 0.03 && !(f.n === before.n) && !(f.n === 0 && f.wel));
  ok("New conversation: the open one fades and the greeting comes in", half.length === 0 && last.n === 0 && last.wel && last.op === 1 && /\bempty\b/.test(last.cls) && !/swapping|holding/.test(last.cls), half.slice(0, 3).concat([last]));
  const again = await watchDo(`document.getElementById('new-session').click()`, 900);
  ok("New conversation from an empty one: the greeting does not blink", again.every((f) => f.op === 1 && f.wel && f.n === 0), again.filter((f) => f.op !== 1 || !f.wel).slice(0, 3));
  const cur = (await rows()).filter((r) => r.current);
  ok("the new conversation is on the list as the open one, in its project", cur.length === 1 && cur[0].title === "New conversation" && cur[0].when === "Now" && cur[0].project === "api-server", cur);
  // And from the greeting into a conversation.
  const into = await watchClick(GAMMA.title, 1300);
  const v = judge(into, { n: 0, first: "" }, G);
  ok("from the greeting into a conversation: whole, at its end", v.half.length === 0 && v.done, v.half.slice(0, 3).concat([v.last]));
}
{
  // A conversation that cannot be opened ends the wait at once and says why.
  const before = await state();
  const t0 = Date.now();
  await js(`(()=>{beginLoad({key:'nope',id:'s_nope',title:'Nothing there',cwd:''});post({t:'resume',id:'s_nope'})})()`);
  ok("a conversation that is not there: the wait ends by itself", await until(`!S.loading && !/swapping|holding/.test(document.getElementById('main').className)`, 4000), await state());
  const s = await state();
  ok("and what was open is still there, with the reason under it", s.n === before.n + 1 && s.title === before.title && Date.now() - t0 < 2000 && (await js(`document.querySelector('#feed .err')?.textContent||''`)).length > 5, [s, Date.now() - t0]);
}

// ---------------------------------------------------------------- an AI at work
console.log("\n# an AI at work");
{
  await js(`document.getElementById('new-session').click()`);
  await ready(); await mode("full");
  await say("RUN: ping -n 30 127.0.0.1");
  ok("a task starts", await until(`S.busy && document.getElementById('feed').innerText.includes('ping')`, 40000));
  await sleep(600);
  let r = (await rows()).find((x) => x.current);
  ok("the open conversation, at work, says so on its row and shows it moving", r && r.live && !r.waiting && r.when === "Working" && r.sign && r.signSpins === "spin" && r.foot === "side-run", r);
  await shot("working-current-dark");
  // It goes on in the background while another conversation is opened.
  const title = r.title;
  const frames = await watchClick(ALPHA.title, 1500);
  const v = judge(frames, { n: frames[0].n, first: frames[0].first }, A);
  ok("leaving a conversation at work for another: that one opens whole", v.half.length === 0 && v.done, v.half.slice(0, 3).concat([v.last]));
  ok("the one that was left is listed as working, in motion", await until(`[...document.querySelectorAll('#sessions .session.row.live')].some(r=>r.querySelector('.when').textContent==='Working'&&!r.classList.contains('current'))`, 12000), (await rows()).slice(0, 4));
  r = (await rows()).find((x) => x.live && !x.current);
  ok("its row has the ring where the cross would be, and no cross", r && r.sign && r.signSpins === "spin" && r.foot === "side-run" && r.del === null && r.title === title, r);
  // The ring keeps turning through a redraw of the list: the row is not made anew.
  const turning = async () => js(`(()=>{const s=document.querySelector('#sessions .session.row.live:not(.current) .sign');const a=s.getAnimations()[0];window.__sign=window.__sign||s;return {same:window.__sign===s,at:a?a.currentTime:null}})()`);
  await js(`delete window.__sign`);
  const t1 = await turning();
  await refresh(); await js(`drawSessions()`);
  const t2 = await turning();
  ok("the ring keeps turning while the list is drawn again", t1.same && t2.same && t1.at !== null && t2.at > t1.at + 300, [t1, t2]);
  await shot("working-background-dark");
  // For someone who has asked their computer for less motion: the row still says it is working, and nothing moves.
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await sleep(250);
  r = (await rows()).find((x) => x.live && !x.current);
  ok("with less motion asked for, the row says Working and holds still", r && r.when === "Working" && r.sign && r.signSpins === "none" && r.foot === "none", r);
  await send("Emulation.setEmulatedMedia", { features: [] });
  await sleep(250);
  // Back to the one at work: all it has done so far, whole and at its end, and it carries on.
  const back = await watchClick(title, 1800);
  const whole = back[back.length - 1];
  const partial = back.filter((f) => f.op > 0.03 && f.first !== A.first && (f.n === 0 || f.gap > 3));
  ok("back to the conversation at work: shown whole and at its end, not written out again", partial.length === 0 && whole.op === 1 && whole.gap <= 3 && whole.n >= 2 && !/swapping|holding/.test(whole.cls), partial.slice(0, 3).concat([whole]));
  ok("it is still at work, and says so", await until(`S.busy && !document.getElementById('status').hidden`, 5000) && (await rows()).find((x) => x.current).when === "Working");
  await js(`stop()`);
  await until(`!S.busy`, 15000);
  await sleep(500);
  r = (await rows()).find((x) => x.current);
  ok("when it stops, the row stops moving", r && !r.live && !r.sign && r.foot === "none", r);
}
{
  // One whose AI is writing at this very moment: it sends something every few milliseconds, and
  // must still be shown at once, at its end, and go on being written there.
  await js(`document.getElementById('new-session').click()`);
  await ready(); await mode("full");
  await say("LONG:1800");
  ok("an answer starts to be written", await until(`S.busy && (document.querySelector('#feed .msg-ai')?.textContent||'').includes('word20')`, 40000));
  const title = (await rows()).find((x) => x.current).title;
  await clickRow(GAMMA.title);
  await until(`!S.loading && document.getElementById('title').textContent===${JSON.stringify(GAMMA.title)}`, 8000);
  await until(`[...document.querySelectorAll('#sessions .session.row.live')].some(r=>!r.classList.contains('current'))`, 12000);
  const frames = await js(`(async()=>{ ${WATCH} const words=()=>((document.querySelector('#feed .msg-ai')||{}).textContent||'').split(' ').length; const p=window.__watch(2200); const marks=[]; const t0=performance.now(); const iv=setInterval(()=>marks.push({t:Math.round(performance.now()-t0),w:words(),loading:S.loading}),100); [...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(title)}).querySelector('.open').click(); const f=await p; clearInterval(iv); return {f,marks}; })()`);
  const f = frames.f, last = f[f.length - 1];
  const shown = f.find((x) => x.op >= 0.5 && x.first.startsWith("LONG:1800"));
  const stillLoading = frames.marks.filter((m) => m.loading && m.t > 900);
  const grew = frames.marks.filter((m) => !m.loading).map((m) => m.w);
  console.log(`  shown at ${shown ? shown.t : null} ms; words while watching: ${grew[0]} to ${grew[grew.length - 1]}`);
  ok("a conversation that is being written right now is shown at once, not when it pauses", shown && shown.t < 900 && stillLoading.length === 0, [shown && shown.t, stillLoading.slice(0, 3)]);
  ok("at its end, and it goes on being written there", last.op === 1 && last.gap <= 3 && f.slice(-30).every((x) => x.gap <= 3) && grew.length > 3 && grew[grew.length - 1] > grew[0] + 20 && !/swapping|holding/.test(last.cls), [last, grew[0], grew[grew.length - 1]]);
  ok("nothing of it was seen half built on the way", f.filter((x) => x.op > 0.03 && x.first.startsWith("LONG:1800") && x.gap > 40).length === 0, f.filter((x) => x.op > 0.03 && x.first.startsWith("LONG:1800") && x.gap > 40).slice(0, 3));
  await js(`stop()`);
  await until(`!S.busy`, 15000);
}
{
  // One that has stopped to ask: a steady call, not the running light.
  await js(`document.getElementById('new-session').click()`);
  await ready(); await mode("ask");
  await say("RUN: ping -n 2 127.0.0.1");
  ok("a command that needs a yes is asked about", await until(`!document.getElementById('sheet').hidden && !!S.permission`, 40000));
  await sleep(400);
  let r = (await rows()).find((x) => x.current);
  ok("the open conversation says it needs you", r && r.waiting && r.when === "Needs you" && r.foot === "none", r);
  const title = r.title;
  await clickRow(GAMMA.title);
  await until(`!S.loading && document.getElementById('title').textContent===${JSON.stringify(GAMMA.title)}`, 8000);
  ok("left waiting in the background, its row says it needs you", await until(`[...document.querySelectorAll('#sessions .session.row.waiting')].some(r=>r.querySelector('.when').textContent==='Needs you'&&!r.classList.contains('current'))`, 12000), (await rows()).slice(0, 4));
  r = (await rows()).find((x) => x.waiting && !x.current);
  ok("with a steady sign, not the running light", r && r.sign && r.signSpins === "pulse" && r.foot === "none", r);
  await shot("needs-you-dark");
  await clickRow(title);
  ok("opened again, it asks its question again", await until(`!S.loading && !document.getElementById('sheet').hidden && !!S.permission`, 10000), await state());
  await js(`decide('Deny')`);
  await until(`!S.busy`, 20000);
}

// ---------------------------------------------------------------- deleting
console.log("\n# deleting");
{
  await refresh();
  const files = () => readdirSync(sessionsDir).filter((f) => f.endsWith(".json")).length;
  const before = files();
  const press = () => js(`[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(DELTA.title)}).querySelector('.del').click()`);
  await js(`[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(DELTA.title)}).scrollIntoView({block:'center'})`);
  await press();
  ok("the cross asks first", (await js(`[...document.querySelectorAll('#sessions .session.row')].find(r=>r.querySelector('.t').textContent===${JSON.stringify(DELTA.title)}).querySelector('.del').textContent`)) === "Delete?" && files() === before);
  await shot("delete-asks-dark");
  await press();
  await sleep(900);
  ok("and then deletes the conversation", files() === before - 1 && !(await row(DELTA.title)) && !existsSync(join(sessionsDir, `${DELTA.id}.json`)), [before, files()]);
  ok("the rows left are all still there", (await rows()).some((r) => r.title === ALPHA.title) && (await js(`document.querySelectorAll('#sessions .session.row.going').length`)) === 0);
}

// ---------------------------------------------------------------- how it looks
console.log("\n# how it looks");
{
  // Both looks, whichever the window is in.
  const theme = await js(`document.documentElement.dataset.theme||''`);
  const look = async (name) => { await js(`document.documentElement.dataset.theme=${JSON.stringify(name)}`); await sleep(300); };
  for (const name of ["dark", "light"]) {
    await look(name);
    const r = (await rows()).find((x) => x.current);
    ok(`in the ${name} look the open row is marked`, r && r.mark === 1 && (await js(`getComputedStyle(document.querySelector('#sessions .session.row.current')).backgroundColor`)) !== "rgba(0, 0, 0, 0)");
    await shot(`list-${name}`);
  }
  await look(theme === "light" ? "light" : "dark");
  // Long words in a title or a folder name stay inside the row.
  ok("nothing in a row runs out of it", await js(`[...document.querySelectorAll('#sessions .session.row')].every(r=>{const b=r.getBoundingClientRect();return [...r.querySelectorAll('.t,.when,.proj,.del:not([hidden])')].every(e=>{const x=e.getBoundingClientRect();return x.left>=b.left-1&&x.right<=b.right+1})})`));
}
ok("no errors on the page", errors.length === 0, errors.join(" | ").slice(0, 500));

console.log(`\n${passed} passed, ${failed} failed`);
ws.close();
process.exit(failed ? 1 : 0);
