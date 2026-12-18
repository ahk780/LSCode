// End-to-end checks of how the program behaves when things go wrong or take long:
//   node dev/e2e/reliability.mjs <path to lscode> [part of a test name]
import { execFileSync } from "node:child_process";
import { startProvider, run, suite, check, equal, toolResult } from "./harness.mjs";

const exe = process.argv[2];
if (!exe) {
  console.error("usage: node dev/e2e/reliability.mjs <path to lscode> [filter]");
  process.exit(2);
}
const provider = await startProvider();
const t = suite("reliability");

async function calls(files, steps, extra = {}) {
  const script = steps.map((s) => (typeof s === "function" ? s : { tools: [s] }));
  script.push({ text: "done" });
  const r = await run(provider, { exe, files, task: "do the scripted work", script, ...extra });
  const last = r.requests[r.requests.length - 1];
  r.answers = steps.map((_, i) => (last ? toolResult(last, `call_${i}_0`) : null));
  return r;
}

/** The ids of running ping.exe processes whose command line has this marker. */
function pings(marker) {
  if (process.platform !== "win32") return [];
  const out = execFileSync("powershell.exe", ["-NoProfile", "-Command", `Get-CimInstance Win32_Process -Filter "Name='PING.EXE'" | Where-Object { $_.CommandLine -like '*${marker}*' } | ForEach-Object { $_.ProcessId }`], { encoding: "utf8" });
  return out.split(/\s+/).filter(Boolean);
}
function stop(pids) {
  for (const pid of pids) {
    try {
      execFileSync("taskkill", ["/PID", pid, "/F"], { stdio: "ignore" });
    } catch {
      /* already gone */
    }
  }
}

t.test("a command that runs out of time takes its child processes with it", async () => {
  if (process.platform !== "win32") return;
  // The marker makes this test's ping tell-able from any other on the machine.
  const marker = `-w ${4000 + Math.floor(Math.random() * 900)}`;
  const r = await calls({}, [{ name: "shell", args: { command: `ping -n 90 ${marker} 127.0.0.1`, timeout_ms: 2500 } }]);
  await new Promise((res) => setTimeout(res, 1500));
  const left = pings(marker);
  stop(left);
  check(/timed out|time limit|stopped/i.test(r.answers[0] ?? ""), `the model is told the command ran out of time: ${r.answers[0]}`);
  equal(left.length, 0, `ping processes left running after the time limit (${left.join(", ")})`);
  r.cleanup();
});

t.test("a background command is ended with its child processes when it is stopped", async () => {
  if (process.platform !== "win32") return;
  const marker = `-w ${5000 + Math.floor(Math.random() * 900)}`;
  const r = await calls({}, [
    { name: "shell", args: { command: `ping -n 90 ${marker} 127.0.0.1`, background: true } },
    { name: "shell", args: { command: "Start-Sleep -Milliseconds 1200" } },
    { name: "shell_stop", args: { job: 1 } },
    { name: "shell", args: { command: "Start-Sleep -Milliseconds 1200" } },
  ]);
  const left = pings(marker);
  stop(left);
  equal(left.length, 0, `ping processes left running after shell_stop (${left.join(", ")}); answers: ${JSON.stringify(r.answers)}`);
  r.cleanup();
});

t.test("background commands do not outlive the session that started them", async () => {
  if (process.platform !== "win32") return;
  const marker = `-w ${6000 + Math.floor(Math.random() * 900)}`;
  const r = await calls({}, [
    { name: "shell", args: { command: `ping -n 90 ${marker} 127.0.0.1`, background: true } },
    { name: "shell", args: { command: "Start-Sleep -Milliseconds 800" } },
  ]);
  await new Promise((res) => setTimeout(res, 1500));
  const left = pings(marker);
  stop(left);
  equal(left.length, 0, `ping processes left running after the program ended (${left.join(", ")})`);
  r.cleanup();
});

t.test("a run that answers one prompt sets nothing up in a new profile", async () => {
  // As a new user has it: no LSCODE_NO_DEFAULTS. A one-prompt run used to add a documentation
  // server on somebody else's computers to the profile, wait for it to connect, and send its tools
  // with every request, also when the model was a local one.
  const r = await run(provider, { exe, files: { "a.txt": "x\n" }, task: "say hello", script: [{ text: "hello" }], env: { LSCODE_NO_DEFAULTS: null } });
  equal(r.result?.status, "done");
  const said = r.events.map((e) => JSON.stringify(e)).join("\n");
  check(!/context7/i.test(said), "no server was added or connected");
  const tools = (r.requests[0].tools ?? []).map((x) => x.function.name);
  check(!tools.some((n) => n.startsWith("mcp__")), `no tools of a server nobody asked for: ${tools.join(" ")}`);
  const fs = await import("node:fs");
  const saved = fs.existsSync(`${r.home}/mcp.json`) ? fs.readFileSync(`${r.home}/mcp.json`, "utf8") : "";
  check(!/context7/.test(saved), `the profile's server list is as it was: ${saved}`);
  r.cleanup();
});

// The case that cost every test-running benchmark run its "done": the task allows one exact test
// command, the model runs it after its edit and it passes, and the run still ended "failed" because
// LS Code wanted a different spelling of the same tests that nobody had allowed.
t.test("tests run with the command the user allowed count as the check of the edit", async () => {
  const fs = await import("node:fs");
  const memo = "class Memo:\n    def __init__(self):\n        self.d = {}\n    def get(self, k, make):\n        if self.d.get(k) is None:\n            self.d[k] = make()\n        return self.d[k]\n";
  const fixed = memo.replace("if self.d.get(k) is None:", "if k not in self.d:");
  const test = "import unittest\nfrom memo import Memo\n\nclass T(unittest.TestCase):\n    def test_none_is_a_hit(self):\n        m = Memo()\n        m.get('a', lambda: None)\n        self.assertIsNone(m.get('a', lambda: 12))\n\nif __name__ == '__main__':\n    unittest.main()\n";
  const cmd = "python -B -m unittest -q";
  const script = [
    { tools: [{ name: "shell", args: { command: cmd, description: "Run the tests" } }] },
    { tools: [{ name: "read_file", args: { path: "memo.py" } }] },
    { tools: [{ name: "edit_file", args: { path: "memo.py", old_string: "if self.d.get(k) is None:", new_string: "if k not in self.d:" } }] },
    { tools: [{ name: "shell", args: { command: cmd, description: "Run the tests again" } }] },
    { text: "Fixed memo.py; the tests pass." },
  ];
  const r = await run(provider, {
    exe,
    files: { "memo.py": memo, "test_memo.py": test },
    task: `Fix the failing test. Change only memo.py. Run only this exact test command before and after your change:\n${cmd}`,
    script,
    mode: "auto-edit",
    setup: ({ home }) => fs.writeFileSync(`${home}/permissions.json`, JSON.stringify([{ tool: "shell", pattern: cmd, effect: "allow" }])),
  });
  equal(r.text("memo.py"), fixed, "the edit was made");
  const refused = r.events.filter((e) => e.type === "refused").map((e) => e.step);
  equal(refused.length, 0, `nothing was asked for that the user had not allowed: ${refused.join(", ")}`);
  equal(r.result?.status, "done", `the run is done, not failed: ${JSON.stringify(r.result?.errors)}`);
  equal(r.requests.length, script.length, "the model was not sent back to run another check");
  const rows = (r.events.filter((e) => e.type === "verification").pop()?.checks ?? []).map((c) => `${c.command} [${c.status}]`);
  check(rows.some((x) => /unittest/.test(x) && /passed/.test(x)), `the check is shown as passed: ${rows.join("; ")}`);
  r.cleanup();
});

t.test("a check nobody ran is run in the words the user allowed, and a wrong fix is sent back", async () => {
  const fs = await import("node:fs");
  const memo = "class Memo:\n    def __init__(self):\n        self.d = {}\n    def get(self, k, make):\n        if self.d.get(k) is None:\n            self.d[k] = make()\n        return self.d[k]\n";
  const test = "import unittest\nfrom memo import Memo\n\nclass T(unittest.TestCase):\n    def test_none_is_a_hit(self):\n        m = Memo()\n        m.get('a', lambda: None)\n        self.assertIsNone(m.get('a', lambda: 12))\n\nif __name__ == '__main__':\n    unittest.main()\n";
  const cmd = "python -B -m unittest -q";
  const allow = ({ home }) => fs.writeFileSync(`${home}/permissions.json`, JSON.stringify([{ tool: "shell", pattern: cmd, effect: "allow" }]));
  // The model edits and says it is done, without running anything.
  const good = await run(provider, {
    exe,
    files: { "memo.py": memo, "test_memo.py": test },
    task: "Fix the failing test. Change only memo.py.",
    script: [{ tools: [{ name: "edit_file", args: { path: "memo.py", old_string: "if self.d.get(k) is None:", new_string: "if k not in self.d:" } }] }, { text: "Fixed." }],
    mode: "auto-edit",
    setup: allow,
  });
  const ran = good.events.filter((e) => e.type === "step_started").map((e) => e.step);
  check(ran.some((x) => x.includes(cmd)), `LS Code ran the tests itself, in the allowed words: ${ran.join(" | ")}`);
  equal(good.events.filter((e) => e.type === "refused").length, 0, "nothing was refused");
  equal(good.result?.status, "done", JSON.stringify(good.result?.errors));
  good.cleanup();

  // A fix that fixes nothing: the failing tests go back to the model, which then mends it.
  const bad = await run(provider, {
    exe,
    files: { "memo.py": memo, "test_memo.py": test },
    task: "Fix the failing test. Change only memo.py.",
    script: [
      { tools: [{ name: "edit_file", args: { path: "memo.py", old_string: "self.d = {}", new_string: "self.d = dict()" } }] },
      { text: "Fixed." },
      { tools: [{ name: "edit_file", args: { path: "memo.py", old_string: "if self.d.get(k) is None:", new_string: "if k not in self.d:" } }] },
      { text: "Now it is fixed." },
    ],
    mode: "auto-edit",
    setup: allow,
  });
  const sentBack = JSON.stringify(bad.requests[2]?.messages.at(-1) ?? "");
  check(/Mandatory completion check/.test(sentBack) && /AssertionError|FAILED|FAIL:/.test(sentBack), `the failing tests were sent back to the model: ${sentBack.slice(0, 400)}`);
  equal(bad.result?.status, "done", `mended on the second try: ${JSON.stringify(bad.result?.errors)}`);
  bad.cleanup();
});

// What a model writes when told to run something "in" the project: "cd <the project>; <command>".
// The allowed command behind it was refused as a different command, the model sent it again, and
// the task was stopped with nothing done (two of five such tasks in one benchmark run).
t.test("an allowed command with a step to the project folder in front of it still runs", async () => {
  const fs = await import("node:fs");
  const cmd = "python -B -m unittest -q";
  const test = "import unittest\n\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertEqual(1, 1)\n";
  let where = "";
  const script = [
    () => ({ tools: [{ name: "shell", args: { command: `cd ${where}; ${cmd}`, description: "Running the tests" } }] }),
    () => ({ tools: [{ name: "shell", args: { command: `cd "${where}" ; ${cmd}`, description: "Running the tests" } }] }),
    { tools: [{ name: "shell", args: { command: `cd repo; ${cmd}`, description: "Running the tests" } }] },
    // A step to anywhere else is still a different command, and nobody is here to allow it.
    { tools: [{ name: "shell", args: { command: `cd ..; ${cmd}`, description: "Running the tests" } }] },
    { text: "The tests pass." },
  ];
  const r = await run(provider, {
    exe,
    files: { "test_ok.py": test },
    task: `Run only this exact test command:\n${cmd}`,
    script,
    mode: "auto-edit",
    setup: ({ home, dir }) => {
      where = dir;
      fs.writeFileSync(`${home}/permissions.json`, JSON.stringify([{ tool: "shell", pattern: cmd, effect: "allow" }]));
    },
  });
  const last = r.requests[r.requests.length - 1];
  const answers = [0, 1, 2, 3].map((i) => toolResult(last, `call_${i}_0`) ?? "");
  for (const i of [0, 1, 2]) check(/Ran 1 test/.test(answers[i]) && /OK/.test(answers[i]), `command ${i + 1} ran: ${answers[i].slice(0, 200)}`);
  const refused = r.events.filter((e) => e.type === "refused").map((e) => e.step);
  equal(refused.length, 1, `only the step to another folder was held: ${refused.join(" | ")}`);
  check(/nobody is here/.test(answers[3]), `the model is told why it did not run: ${answers[3]}`);
  check(answers[3].includes("`" + cmd + "`"), `and which command may run: ${answers[3]}`);
  // What the model sees of its own call is the command that ran.
  const sent = last.messages.filter((m) => m.role === "assistant").flatMap((m) => m.tool_calls ?? []).map((c) => JSON.parse(c.function.arguments).command);
  equal(sent[0], cmd, "the conversation keeps the command as it ran");
  // The task went on to its end, and its result says that a step was held.
  equal(r.result?.status, "steps_refused", JSON.stringify(r.result?.errors));
  equal(r.requests.length, script.length, "the task was not stopped");
  r.cleanup();
});

await t.finish();
await provider.close();
