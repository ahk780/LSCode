// Makes the pictures of LS Code's window for its Store page, in the light look. The window is the
// real one (the debug build, started with an inspection port); what is in it is staged, so the
// pictures show tidy example work instead of a test, and no real address, key or code.
// Run: node dev/store-shots.mjs <folder for the pictures>
import { writeFileSync, mkdirSync } from "node:fs";
const OUT = process.argv[2];
mkdirSync(OUT, { recursive: true });
const targets = await (await fetch(`http://127.0.0.1:9333/json`)).json();
const ws = new WebSocket(targets.find((t) => t.type === "page" && t.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const i = ++id; pending.set(i, (m) => (m.error ? reject(new Error(m.error.message)) : resolve(m.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const js = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
const ev = (e) => js(`onEvent(${JSON.stringify(e)})`);
const shot = async (name, wait = 1300) => { await sleep(wait); await side(); await sleep(300); writeFileSync(`${OUT}/${name}.png`, Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64")); console.log("saved", name); };

const P = "C:\\Projects\\";
const now = Math.floor(Date.now() / 1000);
const SESSIONS = [
  { id: "s2", cwd: P + "bakery-site", title: "Make the opening hours easier to find", updated: now - 3 * 3600, tasks: 2 },
  { id: "s3", cwd: P + "bakery-site", title: "Write the About us page", updated: now - 26 * 3600, tasks: 4 },
  { id: "s4", cwd: P + "client-portal", title: "Add a password reset email", updated: now - 2 * 86400, tasks: 3 },
  { id: "s5", cwd: P + "newsletter-tool", title: "Import subscribers from a spreadsheet", updated: now - 4 * 86400, tasks: 6 },
  { id: "s6", cwd: P + "newsletter-tool", title: "Weekly report of opens and clicks", updated: now - 6 * 86400, tasks: 2 },
];
const RUNNING = [{ id: "r1", cwd: P + "client-portal", title: "Fix the sign-in page on phones", busy: true, waiting: false }];
// The list at the side, the account and the names at the top are put back before every picture.
const side = () => js(`(()=>{
  S.sessions = ${JSON.stringify(SESSIONS)}; S.running = ${JSON.stringify(RUNNING)}; S.pinned = []; S.hiddenProjects = []; S.cwd = ${JSON.stringify(P + "bakery-site")};
  S.boot.email = "you@yourcompany.com"; S.boot.plan = "Pro";
  // The list and the name at the top go by the folder the conversation says it is in.
  if (S.state) S.state.cwd = S.cwd;
  // What is staged here is the whole conversation: nothing more is on its way that the page should wait for.
  if (S.loading && typeof endLoad === "function") endLoad();
  const m = S.models.find((x) => x.id === S.state.model); if (m) m.name = "LS Coder";
  drawSessions(); drawTop(); if (typeof drawAccount === "function") drawAccount();
})()`);
const state = (mode, title, more = {}) => js(`onEvent({ State: { ...S.state, mode: ${JSON.stringify(mode)}, title: ${JSON.stringify(title)}, cwd: ${JSON.stringify(P + "bakery-site")}, jobs: [], timers: [], goal: null, ...${JSON.stringify(more)} } })`);
const clear = async () => { await ev({ TurnFinished: "Done" }); await ev("Cleared"); await js(`(()=>{if (S.loading && typeof endLoad === "function") endLoad();S.plan=null;S.group=null;S.permission=null;S.question=null;drawSheet();document.getElementById('attention').hidden=true;document.getElementById('settings').hidden=true;document.getElementById('modal').hidden=true;closeMenus();S.simple=true;})()`); };
const usage = (pct, usd) => ev({ Usage: { requests: 14, input_tokens: 90000, output_tokens: 7000, cached_tokens: 0, value_usd: usd, wallet_usd: 0, task_usd: usd, context_tokens: pct * 2000, context_window: 200000 } });
let stepNo = 0;
const step = async (summary, access, detail = null, secs = 1.4, output = "Done.", ok = true) => {
  const n = "t" + ++stepNo;
  await ev({ ToolStarted: { id: n, summary, detail, access } });
  if (secs === null) return n;
  await js(`S.tools.get(${JSON.stringify(n)}).t0 = Date.now() - ${Math.round(secs * 1000)}`);
  await ev({ ToolFinished: { id: n, ok, output } });
  return n;
};
const diff = (plus, minus) => "@@ -1,4 +1,40 @@\n" + Array.from({ length: plus }, (_, i) => `+  <label for="f${i}">Field ${i}</label>`).join("\n") + "\n" + Array.from({ length: minus }, (_, i) => `-  <p>old line ${i}</p>`).join("\n");
const cmd = (about, command) => `# ${about}\n${command}`;
const WRITE = { Write: { inside_project: true } };
const PLAN = ["Look at how the home page is built", "Add the order form to the page", "Make it work well on phones", "Check that an order really arrives", "Tidy up and explain what changed"];
const plan = (done) => ev({ ToolStarted: { id: "p" + done, summary: `Tasks ${done}/${PLAN.length}`, detail: PLAN.map((t, i) => `${i < done ? "[x]" : i === done ? "[>]" : "[ ]"} ${t}`).join("\n"), access: "Read" } });
const TASK = "Add an online order form to the bakery website, and make sure it works on phones.";

const ANSWER = "The order form is on the home page and working.\n\n**What changed**\n- A new **Order online** section under the menu, with name, phone, pickup time and what to order.\n- On a phone the form fills the screen width and the buttons are easy to tap.\n- Each order is sent to the shop's inbox, and the customer sees a short thank-you message.\n\n**Checked**\n- The page has no mistakes, and the form passed on a phone-sized screen.\n- A test order arrived.";
// The order-form task from start to finish, without the pauses: the conversation the later pictures carry on from.
const finished = async () => {
  await ev({ UserMessage: TASK }); await ev("TurnStarted");
  await ev({ Text: "I'll add the order form to the home page, then check it on a phone-sized screen and send a test order." });
  await step("Read index.html", "Read", null, 0.4);
  await step("Read css/styles.css", "Read", null, 0.3);
  await step("Edit index.html", WRITE, diff(48, 3), 1.2, "Edited index.html.");
  await step("Create js/order-form.js", WRITE, diff(64, 0), 1.1, "Created js/order-form.js (64 lines).");
  await step("Edit css/styles.css", WRITE, diff(31, 2), 0.9, "Edited css/styles.css.");
  await step("Run npm run check", "Shell", cmd("Checking the page for mistakes", "npm run check"), 6.2, "No problems found.");
  await step("Run npm test", "Shell", cmd("Trying the form on a phone-sized screen", "npm test -- --device=phone"), 1.8, "3 tests passed.");
  await step("Run node scripts/send-test-order.mjs", "Shell", cmd("Sending a test order", "node scripts/send-test-order.mjs"), 3.1, "Order received.");
  await js(`S.group.t0 = Date.now() - 134000`);
  await ev({ Text: ANSWER });
  await ev({ TurnFinished: "Done" });
};
const toEnd = () => js(`document.getElementById('scroll').scrollTop = document.getElementById('scroll').scrollHeight`);

// The same size for every picture: 1440 x 900 drawn at twice the detail (2880 x 1800), in the light look.
await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
await js(`(()=>{ S.simple = true; S.theme = "light"; store("theme", "light"); applyTheme(); if (window.crewPage) crewPage.show(false); })()`);
// A long conversation gets a scroll bar, which moves its text a little to the left of the box under
// it. For the pictures the bar is not drawn, so the two stay in line.
await js(`(()=>{ const st = document.getElementById('shots-style') || document.createElement('style'); st.id = 'shots-style'; st.textContent = '#scroll::-webkit-scrollbar { width: 0; height: 0; }'; document.head.appendChild(st); })()`);

// 1. Starting: choose the folder, the model and how much may happen without asking.
await clear(); await state("ask", ""); await usage(0, 0);
await js(`document.getElementById('input').value = ${JSON.stringify(TASK)}; document.getElementById('input').dispatchEvent(new Event('input'))`);
await shot("01-start-a-task");

// 2. At work: the plan with its bar, and each step in plain words.
await js(`document.getElementById('input').value = ''; document.getElementById('input').dispatchEvent(new Event('input'))`);
await clear(); await state("auto-edit", "Add an online order form");
await ev({ UserMessage: TASK }); await ev("TurnStarted");
await ev({ Text: "I'll add the order form to the home page, then check it on a phone-sized screen and send a test order." });
await plan(0);
await step("Read index.html", "Read", null, 0.4);
await step("Read css/styles.css", "Read", null, 0.3);
await plan(1);
await step("Edit index.html", WRITE, diff(48, 3), 1.2, "Edited index.html.");
await step("Create js/order-form.js", WRITE, diff(64, 0), 1.1, "Created js/order-form.js (64 lines).");
await step("Edit css/styles.css", WRITE, diff(31, 2), 0.9, "Edited css/styles.css.");
await plan(2);
await step("Run npm run check", "Shell", cmd("Checking the page for mistakes", "npm run check"), 6.2, "No problems found.");
const live = await step("Run npm test", "Shell", cmd("Trying the form on a phone-sized screen", "npm test -- --device=phone"), null);
await js(`S.started = Date.now() - 83000; S.group.t0 = Date.now() - 80000; document.getElementById('plan').dataset.open = '1'; drawPlan()`);
await usage(9, 0.21);
await shot("02-see-the-progress");

// 3. Finished: the steps fold into one line, and the answer says what changed.
await ev({ ToolFinished: { id: live, ok: true, output: "3 tests passed." } });
await plan(3);
await step("Run node scripts/send-test-order.mjs", "Shell", cmd("Sending a test order", "node scripts/send-test-order.mjs"), 3.1, "Order received.");
await plan(5);
await js(`S.group.t0 = Date.now() - 134000`);
await ev({ Text: ANSWER + "\n\nWould you like a pickup-time limit, so nobody can order outside opening hours?" });
await ev({ TurnFinished: "Done" });
await usage(11, 0.34);
await shot("03-what-was-done");

// 4. You decide: a command that needs a yes says what it is for.
await clear(); await state("ask", "Add an online order form");
await finished();
await ev({ UserMessage: "Looks good. Publish it." }); await ev("TurnStarted");
await ev({ Text: "I'll save the changes and send them to GitHub, which puts the new page online." });
await step("Run git add -A; git commit -m ...", "Shell", cmd("Saving the changes", "git add -A; git commit -m \"Add the online order form\""), 0.8, "3 files changed.");
await ev({ PermissionNeeded: { id: 7, summary: "Run git push origin main", detail: cmd("Sending the changes to GitHub", "git push origin main"), access: "Shell" } });
await usage(12, 0.36);
await toEnd();
await shot("04-you-stay-in-control");

// ---- Crews ----
// A crew as the program hands it to the page (see `crew::data` in crew.rs), made up for the picture.
const robot = (id, name, look, more) => ({ id, name, look, state: "waiting", since: now, next_in: null, doing: "", step: "", trouble: "", last_result: "", turns: 0, handled: 0, takes: "", gives: [], model: "", on_model: "", every: 120, mode: "full", writes: false, spent: 0, job: "", never: "", orders: [], notebook: "", paused: false, batch: 1, ...more });
const item = (n, title, key, stage, by, minsAgo, more = {}) => ({ n, title, key, stage, ok: null, question: "", stuck: false, held: "", fields: {}, by, updated: now - minsAgo * 60, notes: [], ...more });
const SQUAD = {
  id: "c1", name: "Bug squad", on: true, usual_rules: "",
  mission: "Keep the client portal's tests passing. Find what is broken, fix it with the smallest change that is right, review every fix, and merge only what I approve.",
  daily_usd: 10, spent_today: 3.42, folder: P + "client-portal",
  needs: { ok: 2, questions: 0, stuck: 0, stuck_titles: [] },
  orders: ["Leave the payment code alone until Friday"],
  stages: [
    { name: "reported", count: 3, waiting: 0, needs_ok: false, about: "Something is broken: what, where, how to see it" },
    { name: "fixed", count: 2, waiting: 0, needs_ok: false, about: "A fix is in the project, waiting for review" },
    { name: "reviewed", count: 2, waiting: 2, needs_ok: true, about: "The fix was checked and holds. Waits for your OK" },
    { name: "merged", count: 14, waiting: 0, needs_ok: false, about: "Approved and merged" },
    { name: "needs a person", count: 1, waiting: 0, needs_ok: false, about: "Could not be fixed safely" },
  ],
  robots: [
    robot("r1", "Spotter", "drone", { state: "resting", next_in: 44 * 60, last_result: "Ran the tests and the linter: 3 failures, all reported.", turns: 12, handled: 20, gives: ["reported"], model: "ls-lite", spent: 0.38,
      job: "Run the project's tests and its linter the way the project does. For each failure, add an item: the title names the test or file, and the fields say the command that shows it and the error. Do not fix anything.", never: "Never change a file." }),
    robot("r2", "Fixer", "bot", { state: "working", since: now - 154, doing: "Running the tests again after the fix", step: "Run npm test -- cart", last_result: "Fixed the rounding in the cart total.", turns: 9, handled: 17, takes: "reported", gives: ["fixed", "needs a person"], writes: true, spent: 2.11,
      job: "For each item: reproduce the failure with the command in its fields, find the cause, and fix it with the smallest change that is right. Run the tests again. Move the item to fixed with a note that says what the cause was and which files you changed.", never: "Never delete or weaken a test to make it pass. Never commit or push." }),
    robot("r3", "Reviewer", "alien", { state: "working", since: now - 41, doing: "Reading the change to cart/totals.ts", step: "Read src/cart/totals.ts", last_result: "Reviewed 2 fixes. Both hold.", turns: 7, handled: 16, takes: "fixed", gives: ["reviewed"], model: "ls-scholar", on_model: "ls-scholar", spent: 0.71,
      job: "For each item: read the change the note describes, run the tests, and decide whether the fix is right and complete. Move it to reviewed with what you checked. If it is wrong, release the item with a note that says exactly what is wrong.", never: "Never change a file.",
      orders: ["Check that every fix comes with a test"], notebook: "The cart tests need the test database: run npm run db:test first.\nSnapshot tests in ui/ are slow; run only the folder a fix touched." }),
    robot("r4", "Merger", "rover", { state: "waiting", last_result: "Merged 2 approved fixes into main.", turns: 6, handled: 14, takes: "reviewed", gives: ["merged"], spent: 0.22,
      job: "For each approved item: merge its branch into main, run the tests once more, and move it to merged with the commit it ended up in.", never: "Never merge an item that was not approved." }),
  ],
  items: [
    item(21, "Cart total is one cent off with two coupons", "cart/totals.test.ts", "reviewed", "Reviewer", 6, { fields: { command: "npm test -- cart/totals", error: "expected 18.98, received 18.99" }, notes: [{ by: "Fixer", text: "The discount was rounded per line. It is now rounded once, on the total." }, { by: "Reviewer", text: "Read the change, ran the cart tests (24 pass). A new test covers two coupons." }] }),
    item(20, "Password reset link opens a blank page on phones", "auth/reset.spec.ts", "reviewed", "Reviewer", 19),
    item(23, "Invoice PDF cuts off long company names", "billing/invoice.test.ts", "fixed", "Fixer", 3, { held: "Reviewer" }),
    item(22, "Search ignores words with accents", "search/query.test.ts", "fixed", "Fixer", 11),
    item(24, "Sign-in form loses the email after a wrong password", "auth/signin.spec.ts", "reported", "Spotter", 14, { held: "Fixer" }),
    item(25, "Linter: unused import in settings/profile.tsx", "settings/profile.tsx", "reported", "Spotter", 14),
    item(26, "Export to CSV times out on large accounts", "export/csv.test.ts", "reported", "Spotter", 14),
    item(18, "Date picker shows the wrong week in January", "ui/datepicker.test.ts", "needs a person", "Fixer", 95),
  ],
  feed: [
    { at: now - 40, robot: "Reviewer", text: "took Invoice PDF cuts off long company names" },
    { at: now - 170, robot: "Fixer", text: "moved Invoice PDF cuts off long company names to fixed" },
    { at: now - 365, robot: "Reviewer", text: "moved Cart total is one cent off with two coupons to reviewed" },
    { at: now - 610, robot: "Fixer", text: "took Sign-in form loses the email after a wrong password" },
    { at: now - 840, robot: "Spotter", text: "added 3 items to reported" },
    { at: now - 1150, robot: "Reviewer", text: "moved Password reset link opens a blank page on phones to reviewed" },
    { at: now - 2400, robot: "Merger", text: "merged 2 approved fixes into main" },
    { at: now - 5600, robot: "", text: "You approved 2 items" },
  ],
};
const DESK = { id: "c2", name: "Research desk", on: false, usual_rules: "", mission: "Collect topics worth writing about and draft them.", daily_usd: 5, spent_today: 0, folder: P + "newsletter-tool", needs: { ok: 0, questions: 0, stuck: 0, stuck_titles: [] }, orders: [], stages: [{ name: "topics", count: 0, waiting: 0, needs_ok: false }], robots: [robot("d1", "Reader", "blob", { gives: ["topics"] })], items: [], feed: [] };
// The page asks the program for its crews every two seconds; that is stopped so the staged crew stays.
const crews = async (list, sel) => { await js(`crewPage.show(true)`); await sleep(900); await js(`(()=>{ clearInterval(crewPage.state.timer); crewPage.state.mode = "floor"; crewPage.state.stage = null; crewPage.state.openItem = null; crewPage.state.sel = ${JSON.stringify(sel)}; window.onData({ what: "crews", data: ${JSON.stringify(list)}, usual_model: "ls-coder" }); })()`); };

// 5. A crew at work: the robots, the board they pass work along, and what waits for you.
await clear(); await state("auto-edit", "");
await crews([SQUAD, DESK], "c1");
await shot("05-a-crew-at-work", 2600);

// 6. One robot, opened: its job, its own AI model, what it wrote down.
await js(`document.querySelector('.robot[data-id="r3"]').click()`);
await shot("06-each-robot-its-own-model", 900);
await js(`document.getElementById('modal').hidden = true`);

// 7. Setting a crew up: say it in words, or start from a shape.
await js(`(()=>{ crewPage.state.mode = "hello"; document.querySelector('.crew-head .new').click(); })()`);
await sleep(500);
await js(`(()=>{ const w = document.getElementById('crew-wish'); w.value = "Watch the client portal's tests. Report what breaks, fix each failure with a small change, review every fix, and ask me before anything is merged."; w.dispatchEvent(new Event('input')); })()`);
await shot("07-set-up-a-crew-in-words", 1200);
await js(`(()=>{ crewPage.state.crews = []; crewPage.show(false); })()`);

// 8. Goal mode: the work is done when a separate judge has checked every point.
const GOAL = "Make the sign-in page pass the accessibility check, with every test still passing.";
await clear(); await state("auto-edit", "Make sign-in accessible", { goal: { phase: "Approved", round: 2, rounds: 5, text: GOAL } });
await ev({ UserMessage: GOAL }); await ev("TurnStarted");
await ev({ Text: "The finish line, which the judge will check:\n1. The accessibility check reports no problems on the sign-in page.\n2. Every field can be reached and named with the keyboard and a screen reader.\n3. All tests pass." });
await step("Run npm run a11y -- /sign-in", "Shell", cmd("Running the accessibility check", "npm run a11y -- /sign-in"), 4.8, "5 problems found.");
await step("Edit src/auth/SignIn.tsx", WRITE, diff(22, 9), 1.3, "Edited src/auth/SignIn.tsx.");
await step("Run npm test", "Shell", cmd("Running the tests", "npm test"), 9.4, "42 tests passed.");
await ev({ Judge: { approved: false, round: 1, text: "Two fields still have no label, so a screen reader cannot name them: the email field and the one-time code field.", from_report: false } });
await ev({ Text: "Adding the two labels and checking again." });
await step("Edit src/auth/SignIn.tsx", WRITE, diff(6, 2), 0.8, "Edited src/auth/SignIn.tsx.");
await step("Run npm run a11y -- /sign-in", "Shell", cmd("Running the accessibility check", "npm run a11y -- /sign-in"), 4.6, "No problems found.");
await step("Run npm test", "Shell", cmd("Running the tests", "npm test"), 9.1, "42 tests passed.");
await ev({ Judge: { approved: true, round: 2, text: "All three points hold. The accessibility check reports no problems, every field has a label and can be reached with the keyboard, and the 42 tests pass.", from_report: false } });
await ev({ Text: "The sign-in page now passes the accessibility check, and the judge confirmed all three points." });
await ev({ TurnFinished: "Done" });
await usage(14, 0.52);
await toEnd();
await shot("08-goal-mode-with-a-judge");

// 9. The browser: the AI works in tabs of its own.
await clear(); await state("auto-edit", "Add an online order form");
await ev({ UserMessage: "Looks good. Publish it." }); await ev("TurnStarted");
await ev({ Text: "I'll save the changes and send them to GitHub, which puts the new page online." });
await step("Run git add -A; git commit -m ...", "Shell", cmd("Saving the changes", "git add -A; git commit -m \"Add the online order form\""), 0.8, "3 files changed.");
await step("Run git push origin main", "Shell", cmd("Sending the changes to GitHub", "git push origin main"), 2.7, "main -> main");
await js(`S.group.t0 = Date.now() - 9000`);
await ev({ Text: "Published. The new page is online at **bakery.example**, usually within a minute." });
await ev({ TurnFinished: "Done" });
await ev({ UserMessage: "Open the live site and check that the order form shows up." }); await ev("TurnStarted");
await ev({ Text: "I'll open the site in your browser and look at the page as a visitor sees it." });
await step("Connect to the browser", "Browser", null, 1.6, "Connected to Chrome. The AI works in background tabs; your own tabs are left alone.");
await ev({ AttentionOver: "LS Code is using your Chrome in background tabs of its own. You can carry on with your work; the tabs it opens are closed when the task is done." });
await step("Browser: open https://bakery.example, read", "Browser", null, 2.4, "Tab 1: Sunrise Bakery");
await step("Browser: scroll, click [14], read", "Browser", null, 1.9, "The Order online section is open.");
await step("Browser: type \"Two sourdough loaves\" [22], screenshot", "Browser", null, null);
await js(`S.started = Date.now() - 21000; S.group.t0 = Date.now() - 20000`);
await usage(13, 0.41);
await toEnd();
await shot("09-works-in-your-browser");

// 10. Settings: everything else has its place here.
await clear(); await state("auto-edit", "");
await js(`document.getElementById('open-settings').click()`);
await sleep(600);
await shot("10-settings");
await js(`document.getElementById('settings').hidden = true; document.getElementById('shots-style')?.remove()`);
await send("Emulation.clearDeviceMetricsOverride");
ws.close();
