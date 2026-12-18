// End-to-end checks of code intelligence, with a real language server where one is installed:
//   node dev/e2e/intelligence.mjs <path to lscode> [part of a test name]
// The language-server scenarios need pyright-langserver on PATH (npm install -g pyright), or its
// folder in PYRIGHT_BIN_DIR. Without it they are skipped, and say so.
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import path from "node:path";
import { startProvider, run, suite, check, equal, toolResult } from "./harness.mjs";

const exe = process.argv[2];
if (!exe) {
  console.error("usage: node dev/e2e/intelligence.mjs <path to lscode> [filter]");
  process.exit(2);
}
const provider = await startProvider();
const t = suite("intelligence");

function pyrightDir() {
  const given = process.env.PYRIGHT_BIN_DIR;
  if (given && (existsSync(path.join(given, "pyright-langserver.cmd")) || existsSync(path.join(given, "pyright-langserver")))) return given;
  try {
    const found = execFileSync(process.platform === "win32" ? "where" : "which", ["pyright-langserver"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).split(/\r?\n/)[0];
    return found ? path.dirname(found) : null;
  } catch {
    return null;
  }
}
const pyright = pyrightDir();
const withServer = pyright ? { PATH: `${pyright}${path.delimiter}${process.env.PATH}` } : null;

async function calls(files, steps, extra = {}) {
  const script = steps.map((s) => (typeof s === "function" ? s : { tools: [s] }));
  script.push({ text: "done" });
  const r = await run(provider, { exe, files, task: "do the scripted work", script, ...extra });
  const last = r.requests[r.requests.length - 1];
  r.answers = steps.map((_, i) => (last ? toolResult(last, `call_${i}_0`) : null));
  return r;
}

const BEFORE = "def plus(x: int) -> int:\n    return x + 1\n\n\nold: int = 'was wrong before'\nresult = plus(4)\n";

t.test("an edit is told which errors it made, apart from the ones that were there", async () => {
  if (!withServer) return console.log("  (skipped: no pyright-langserver on PATH)");
  const r = await calls(
    { "demo.py": BEFORE },
    [
      { name: "read_file", args: { path: "demo.py" } },
      // A new mistake two lines above the old one, which moves the old one down.
      { name: "edit_file", args: { path: "demo.py", old_string: "    return x + 1\n", new_string: "    return x + 1\n\nfresh: int = 'made by this edit'\n" } },
      // Mended again: nothing new is left.
      { name: "edit_file", args: { path: "demo.py", old_string: "fresh: int = 'made by this edit'\n", new_string: "fresh: int = 3\n" } },
    ],
    { env: withServer, timeoutMs: 120000 },
  );
  equal(r.result?.status, "done");
  const [, made, mended] = r.answers;
  check(/new error[^\n]*\n?[^\n]*made by this edit|made by this edit/.test(made) && /\[new error/.test(made), `the edit's own error is called new:\n${made}`);
  check(/pre-existing/.test(made), `the error that was there is called pre-existing, though it moved:\n${made}`);
  const newLines = made.split("\n").filter((l) => l.includes("[new error"));
  equal(newLines.length, 1, `one new error, not two:\n${made}`);
  check(!/\[new error/.test(mended), `after the mend nothing is new:\n${mended}`);
  r.cleanup();
});

t.test("a definition is found with its line of code, and without a server too", async () => {
  const files = { "calc.py": "def total(x):\n    return x\n", "use.py": "from calc import total\n\nprint(total(3))\n" };
  const ask = { name: "lsp", args: { action: "definition", path: "use.py", line: 3, col: 8 } };
  // Without any language server: the built-in search answers.
  const bare = await calls(files, [ask], { env: { PATH: process.env.SystemRoot ? `${process.env.SystemRoot}\\System32` : "/usr/bin:/bin" } });
  check(/calc\.py/.test(bare.answers[0] ?? ""), `found without a server:\n${bare.answers[0]}`);
  bare.cleanup();
  if (!withServer) return console.log("  (the part with a server is skipped: no pyright-langserver on PATH)");
  const real = await calls(files, [ask], { env: withServer, timeoutMs: 120000 });
  check(/calc\.py:1/.test(real.answers[0] ?? "") && /def total\(x\)/.test(real.answers[0] ?? ""), `the place and its line of code:\n${real.answers[0]}`);
  real.cleanup();
});

t.test("a symbol search puts the thing itself first and sees large files", async () => {
  const big = "// filler\n".repeat(70000) + "pub fn needle_in_big_file() {}\n"; // about 700 KB
  const r = await calls(
    { "src/big.rs": big, "src/a.rs": "pub fn parse() {}\npub fn parse_all() {}\nstruct Parser;\n", "tests/t.rs": "fn parse() {}\n" },
    [
      { name: "lsp", args: { action: "workspace_symbols", query: "parse" } },
      { name: "lsp", args: { action: "workspace_symbols", query: "needle_in_big_file" } },
    ],
    { env: { PATH: process.env.SystemRoot ? `${process.env.SystemRoot}\\System32` : "/usr/bin:/bin" } },
  );
  const [parse, needle] = r.answers;
  const first = (parse ?? "").split("\n").find((l) => l.startsWith("- "));
  check(/`parse`/.test(first ?? "") && /src\/a\.rs/.test(first ?? ""), `the exact name in the source folder comes first:\n${parse}`);
  check(/big\.rs/.test(needle ?? ""), `a 700 KB file is searched:\n${needle}`);
  r.cleanup();
});

await t.finish();
await provider.close();
