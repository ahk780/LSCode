// Runs a real crew end to end against the local test site and its mock model: three robots, run
// by the background service, pass two leads along a board, with the user's OK in the middle.
//
//   LSCODE_API_URL=http://127.0.0.1:3000 LSCODE_HOME=<absolute test home> LSCODE_NO_DEFAULTS=1 LSCODE_NO_SOUND=1 \
//     node dev/crew-drive.mjs <lscode.exe> <absolute project folder>
//
// The mock model does what the words BOARD: {...} in a robot's job tell it to, so each robot's job
// below is also its script.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";

const [exe, project] = process.argv.slice(2);
const home = process.env.LSCODE_HOME;
if (!exe || !project || !home) {
  console.error("usage: LSCODE_HOME=<home> node dev/crew-drive.mjs <lscode.exe> <project folder>");
  process.exit(2);
}

let passed = 0;
let failed = 0;
function ok(name, cond, extra) {
  if (cond) {
    passed += 1;
    console.log(`PASS ${name}`);
  } else {
    failed += 1;
    console.log(`FAIL ${name}${extra === undefined ? "" : `: ${typeof extra === "string" ? extra : JSON.stringify(extra)}`}`);
  }
}
const run = (...args) => {
  try {
    // Start and stop here stand for the user's own hand: the build made for testing takes that.
    return execFileSync(exe, args, { cwd: project, encoding: "utf8", env: { ...process.env, LSCODE_TEST_HAND: "1" }, timeout: 60_000 });
  } catch (e) {
    return `${e.stdout ?? ""}${e.stderr ?? ""}`;
  }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const file = join(home, "crews", "leadstest1.json");
const read = () => JSON.parse(readFileSync(file, "utf8"));
async function until(what, cond, secs = 90) {
  const end = Date.now() + secs * 1000;
  let last;
  while (Date.now() < end) {
    try {
      last = read();
      if (cond(last)) return last;
    } catch {
      /* the file is being rewritten */
    }
    await sleep(500);
  }
  console.log(`  timed out waiting for: ${what}`);
  return last;
}
const board = (...calls) => calls.map((c) => `BOARD: ${JSON.stringify(c)}`).join("\n");
const inStage = (s, stage) => s.items.filter((i) => i.stage === stage);

run("daemon", "stop");
mkdirSync(join(home, "crews"), { recursive: true });
mkdirSync(project, { recursive: true });
rmSync(file, { force: true });
if (!existsSync(join(home, "settings.json"))) writeFileSync(join(home, "settings.json"), JSON.stringify({ model_main: "ls-mock", model_fast: "ls-mock", model_judge: "ls-mock", model_subagent: "ls-mock", sounds_off: true, browser_own: true }));

const robot = (id, name, extra) => ({ id, name, look: "bot", never: "", every_minutes: 0, mode: "ask", model: null, writes: false, batch: 5, paused: false, ...extra });
writeFileSync(
  file,
  JSON.stringify({
    crew: {
      id: "leadstest1",
      name: "Leads Test",
      mission: "Find two agencies, check them, and reach the good one.",
      folder: project,
      stages: [{ name: "found", about: "Fresh from the web", needs_ok: false }, { name: "verified", about: "Checked and real", needs_ok: true }, { name: "rejected", about: "", needs_ok: false }, { name: "contacted", about: "", needs_ok: false }],
      robots: [
        robot("scout001", "Scout", {
          takes: null,
          gives: ["found"],
          every_minutes: 5,
          job: `Add the agencies you find.\n${board(
            { action: "status", text: "Searching for agencies" },
            { action: "add", title: "Acme Web", key: "https://www.acme.dev/", fields: { site: "https://acme.dev" }, note: "Found on a directory." },
            { action: "add", title: "Parked Place", key: "parked.dev" },
            { action: "add", title: "Acme again", key: "acme.dev" },
            { action: "notebook", text: "Covered: the first directory page." },
          )}`,
        }),
        robot("check001", "Checker", {
          takes: "found",
          gives: ["verified", "rejected"],
          job: `Check each agency.\n${board(
            { action: "take", count: 5 },
            { action: "move", item: 1, to: "verified", note: "Real agency, four people.", fields: { email: "hello@acme.dev" } },
            { action: "move", item: 2, to: "rejected", note: "Parked domain." },
            { action: "move", item: 2, to: "verified" },
          )}`,
        }),
        robot("write001", "Writer", {
          takes: "verified",
          gives: ["contacted"],
          job: `Reach each approved agency.\n${board({ action: "take" }, { action: "move", item: 1, to: "contacted", note: "Offer sent through the form." })}`,
        }),
      ],
      on: false,
      daily_usd: 10,
      created: 1,
    },
    items: [],
    next_n: 1,
    status: {},
    feed: [],
    spend: {},
  }),
);

let out = run("crew");
ok("the crew is listed, switched off", out.includes("Leads Test") && out.includes("off") && out.includes("Scout") && out.includes("found 0 -> verified 0"), out.slice(0, 300));
out = run("crew", "start", "nobody");
ok("a crew that does not exist is not started", out.includes("no crew called"), out);

out = run("crew", "start", "Leads", "Test");
ok("the crew starts", out.includes("is working"), out);

// The scout adds two leads (the third is the first again), then the checker sorts them.
let s = await until("the checker to sort both leads", (x) => inStage(x, "verified").length === 1 && inStage(x, "rejected").length === 1);
ok("the scout's two leads are on the board, the repeat is not", s.items.length === 2 && s.items[0].key === "acme.dev", s.items.map((i) => i.key));
ok("the checker moved one to verified and one to rejected", inStage(s, "verified")[0]?.title === "Acme Web" && inStage(s, "rejected")[0]?.title === "Parked Place");
ok("what the checker found travels with the item", inStage(s, "verified")[0]?.fields.email === "hello@acme.dev" && inStage(s, "verified")[0]?.notes.some((n) => n.by === "Checker" && n.text.includes("four people")));
ok("a move of an item it no longer holds changed nothing", inStage(s, "rejected").length === 1);
ok("the scout kept its notebook and its status line", s.status.scout001?.notebook.includes("first directory page") && s.status.scout001?.doing === "Searching for agencies");

s = await until("the writer to wait", (x) => x.status.write001?.state === "waiting" && x.status.check001?.state !== "working" && x.status.scout001?.state === "resting", 60);
ok("the verified lead waits for the user's OK", inStage(s, "verified")[0]?.ok === null && s.status.write001?.trouble.includes("your OK"), s.status.write001);
ok("the writer has not taken a turn", !s.status.write001?.turns, s.status.write001?.turns);
ok("the scout rests until its next turn, the checker waits for work", s.status.scout001?.state === "resting" && s.status.check001?.state === "waiting", [s.status.scout001?.state, s.status.check001?.state]);
ok("each robot's turn was counted and reported", s.status.scout001?.turns === 1 && s.status.check001?.turns === 1 && s.status.check001?.handled === 2 && s.status.scout001?.handled === 2 && s.status.check001?.last_result.length > 0, s.status);
ok("nothing is held after the turns ended", s.items.every((i) => i.hold === null));
out = run("crew");
ok("the terminal shows what needs the user", out.includes("needs you: 1 to approve") && out.includes("working"), out.slice(0, 500));

out = run("crew", "ok", "Leads", "Test");
ok("the user approves what is waiting", out.includes("Approved 1"), out);
s = await until("the writer to reach the lead", (x) => inStage(x, "contacted").length === 1);
ok("the writer took the approved lead and finished it", inStage(s, "contacted")[0]?.title === "Acme Web" && inStage(s, "contacted")[0]?.notes.some((n) => n.by === "Writer"));
s = await until("the writer's turn to end", (x) => x.status.write001?.state !== "working" && x.status.write001?.turns === 1, 30);
ok("the writer took exactly one turn", s.status.write001?.turns === 1 && s.status.write001?.handled === 1, s.status.write001);
ok("the feed tells the story", ["added \"Acme Web\"", "moved \"Acme Web\" to verified (waits for your OK)", "You approved 1 item", "moved \"Acme Web\" to contacted"].every((line) => s.feed.some((f) => f.text.includes(line))), s.feed.map((f) => f.text));
ok("the day's spending is kept", Object.keys(s.spend).length === 1);

out = run("crew", "stop", "Leads", "Test");
ok("the crew stops", out.includes("is stopped"), out);
s = await until("the robots to be shown as off", (x) => x.crew.on === false && x.status.scout001?.state === "off", 20);
ok("stopped robots are marked off", s.status.scout001?.state === "off" && s.status.check001?.state === "off", s.status.scout001?.state);
const turns = s.status.scout001.turns + s.status.check001.turns + s.status.write001.turns;
await sleep(9000);
s = read();
ok("nothing runs while the crew is off", s.status.scout001.turns + s.status.check001.turns + s.status.write001.turns === turns);

out = run("crew", "remove", "Leads", "Test");
ok("the crew is removed", out.includes("was removed") && !existsSync(file), out);

// ---- An instruction added while a robot is in the middle of a turn ----
const slow = join(home, "crews", "slowtest1.json");
const readSlow = () => JSON.parse(readFileSync(slow, "utf8"));
const untilSlow = async (cond, secs) => { const end = Date.now() + secs * 1000; let last; while (Date.now() < end) { try { last = readSlow(); if (cond(last)) return last; } catch {} await sleep(400); } return last; };
writeFileSync(
  slow,
  JSON.stringify({
    crew: { id: "slowtest1", name: "Slow", mission: "Take your time.", folder: project, stages: [{ name: "a", about: "", needs_ok: false }, { name: "b", about: "", needs_ok: false }], robots: [robot("slow0001", "Sleeper", { takes: null, gives: ["a"], every_minutes: 5, mode: "full", job: `Wait, then add one item.\nRUN: ${process.platform === "win32" ? "Start-Sleep -Seconds 14" : "sleep 14"}\n${board({ action: "add", title: "After the wait", key: "after" })}` })], on: false, daily_usd: 10, created: 2 },
    items: [], next_n: 1, status: {}, feed: [], spend: {},
  }),
);
run("crew", "start", "Slow");
let sl = await untilSlow((x) => x.status.slow0001?.state === "working" && /sleep/i.test(x.status.slow0001?.step ?? ""), 60);
ok("the slow robot is in the middle of a turn", sl.status.slow0001?.state === "working", sl.status.slow0001);
out = run("crew", "tell", "Slow", "Sleeper", "Skip anything that is not in English.");
ok("an instruction can be added while it works", out.includes("Added for Sleeper"), out);
out = run("crew", "tell", "Slow", "all", "Work on German agencies only.");
ok("and one for every robot", out.includes("Added for every robot"), out);
out = run("crew", "tell", "Slow", "Nobody", "x y z");
ok("a robot that is not in the crew is named as such", out.includes("no robot called"), out);
sl = await untilSlow((x) => x.feed.some((f) => f.text.includes("took in its changed instructions while working")), 30);
ok("the working robot is told during the same turn", sl.feed.some((f) => f.text.includes("took in its changed instructions")) && sl.status.slow0001?.turns === 1, sl.feed.map((f) => f.text));
sl = await untilSlow((x) => x.status.slow0001?.state === "resting" && x.items.length === 1, 60);
ok("and still finishes what it was doing", sl.items[0]?.title === "After the wait" && sl.status.slow0001?.fails === 0, [sl.items, sl.status.slow0001?.last_result]);
ok("the instructions are kept for its next turns", sl.crew.robots[0].orders[0] === "Skip anything that is not in English." && sl.crew.orders[0] === "Work on German agencies only.");

// ---- Off means off: stopping a crew stops the turn that is under way ----
const halt = join(home, "crews", "halttest1.json");
const haltSpec = readSlow();
Object.assign(haltSpec.crew, { id: "halttest1", name: "Halt", on: false, orders: [] });
haltSpec.crew.robots[0].orders = [];
Object.assign(haltSpec, { items: [], next_n: 1, status: {}, feed: [], spend: {} });
writeFileSync(halt, JSON.stringify(haltSpec));
const readHalt = () => JSON.parse(readFileSync(halt, "utf8"));
const untilHalt = async (cond, secs) => { const end = Date.now() + secs * 1000; let last; while (Date.now() < end) { try { last = readHalt(); if (cond(last)) return last; } catch {} await sleep(400); } return last; };
run("crew", "start", "Halt");
let ht = await untilHalt((x) => x.status.slow0001?.state === "working" && /sleep/i.test(x.status.slow0001?.step ?? ""), 60);
ok("a robot of the crew to be stopped is in the middle of a turn", ht.status.slow0001?.state === "working", ht.status.slow0001);
out = run("crew", "stop", "Halt");
ok("stopping says the working robot stops too", out.includes("stops within a few seconds"), out);
ht = await untilHalt((x) => x.status.slow0001?.state !== "working", 15);
ok("the robot stops within seconds, without finishing its turn", ht.status.slow0001?.state !== "working" && ht.items.length === 0 && ht.feed.some((f) => f.text.includes("was stopped")), [ht.status.slow0001, ht.feed.map((f) => f.text)]);
ok("being stopped is not counted against it", ht.status.slow0001?.fails === 0 && ht.crew.on === false, ht.status.slow0001);
run("crew", "remove", "Halt");
run("crew", "remove", "Slow");

// ---- Two robots in the one browser at the same time, each in a tab of its own ----
const web = join(home, "crews", "webtest01.json");
const page = `${process.env.LSCODE_API_URL}/pricing`;
const surfer = (id, name, stage) => robot(id, name, { takes: null, gives: [stage], every_minutes: 5, mode: "full", job: `Open the page and note its heading.\nBROWSER: ${JSON.stringify([{ do: "open", url: page }])}\nRUN: ${process.platform === "win32" ? "Start-Sleep -Seconds 5" : "sleep 5"}\nBROWSER: ${JSON.stringify([{ do: "read" }])}\n${board({ action: "add", title: `${name} saw the page`, key: name })}` });
writeFileSync(
  web,
  JSON.stringify({
    crew: { id: "webtest01", name: "Web", mission: "Look at one page each.", folder: project, stages: [{ name: "a", about: "", needs_ok: false }, { name: "b", about: "", needs_ok: false }], robots: [surfer("web00001", "Left", "a"), surfer("web00002", "Right", "b")], on: false, daily_usd: 10, created: 3 },
    items: [], next_n: 1, status: {}, feed: [], spend: {},
  }),
);
run("crew", "start", "Web");
const readWeb = () => JSON.parse(readFileSync(web, "utf8"));
let both = false;
let w;
for (const end = Date.now() + 120_000; Date.now() < end; await sleep(300)) {
  try { w = readWeb(); } catch { continue; }
  if (w.status.web00001?.state === "working" && w.status.web00002?.state === "working") both = true;
  if (w.items.length === 2 && w.status.web00001?.state === "resting" && w.status.web00002?.state === "resting") break;
}
ok("both robots were in the browser at the same moment", both, w?.status);
ok("each finished its own page in its own tab", w.items.length === 2 && w.status.web00001?.fails === 0 && w.status.web00002?.fails === 0, [w.items.map((i) => i.title), w.status.web00001?.last_result, w.status.web00002?.last_result]);
ok("neither was refused or lost its page", ![w.status.web00001?.last_result, w.status.web00002?.last_result].some((r) => /refused|not connected|did not finish/i.test(r ?? "")), [w.status.web00001?.last_result, w.status.web00002?.last_result]);
run("crew", "remove", "Web");
run("daemon", "stop");

console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
