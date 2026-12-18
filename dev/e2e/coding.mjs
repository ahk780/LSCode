// End-to-end checks of the coding tools, through the real program:
//   node dev/e2e/coding.mjs <path to lscode> [part of a test name]
// Each test is a whole task: the scripted model calls tools, the program runs them on real files in
// a throw-away project, and the test looks at the bytes left on disk and at what the model was told.
import { writeFileSync, appendFileSync } from "node:fs";
import path from "node:path";
import { startProvider, run, suite, check, equal, toolResult } from "./harness.mjs";

const exe = process.argv[2];
if (!exe) {
  console.error("usage: node dev/e2e/coding.mjs <path to lscode> [filter]");
  process.exit(2);
}
const provider = await startProvider();
const t = suite("coding");

/** Runs a script of tool calls, one call per step, and returns the run plus what each call answered. */
async function calls(files, steps, extra = {}) {
  const script = steps.map((s) => (typeof s === "function" ? s : { tools: [s] }));
  script.push({ text: "done" });
  const r = await run(provider, { exe, files, task: "do the scripted work", script, ...extra });
  const last = r.requests[r.requests.length - 1];
  r.answers = steps.map((_, i) => (last ? toolResult(last, `call_${i}_0`) : null));
  return r;
}
const bytes = (...parts) => Buffer.concat(parts.map((p) => (typeof p === "string" ? Buffer.from(p, "latin1") : p)));
const utf16 = (text) => Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, "utf16le")]);

t.test("a task finishes and reports its result", async () => {
  const r = await calls({ "a.txt": "one\n" }, [{ name: "read_file", args: { path: "a.txt" } }]);
  equal(r.code, 0, "exit code");
  equal(r.result?.status, "done", "status");
  check(r.answers[0].includes("1 | one"), `read_file answered: ${r.answers[0]}`);
  r.cleanup();
});

t.test("an edit of a Windows-1252 file leaves every other byte alone", async () => {
  const before = bytes("nom = caf\xE9\r\nville = Gen\xE8ve\r\nprix = 5\x80\r\n");
  const r = await calls({ "latin.txt": before }, [
    { name: "read_file", args: { path: "latin.txt" } },
    { name: "edit_file", args: { path: "latin.txt", old_string: "ville = Genève", new_string: "ville = Zürich" } },
  ]);
  check(r.answers[0].includes("café") && r.answers[0].includes("Genève") && r.answers[0].includes("5€"), `the model sees the real letters: ${r.answers[0]}`);
  check(r.answers[1].startsWith("Edited"), `edit answered: ${r.answers[1]}`);
  equal(r.read("latin.txt").toString("latin1"), "nom = caf\xE9\r\nville = Z\xFCrich\r\nprix = 5\x80\r\n", "bytes on disk");
  r.cleanup();
});

t.test("a UTF-16 file can be read, searched and edited, and stays UTF-16", async () => {
  const r = await calls({ "wide.ini": utf16("Name=Old\r\nPath=C:\\Temp\r\n") }, [
    { name: "read_file", args: { path: "wide.ini" } },
    { name: "grep", args: { pattern: "Path=" } },
    { name: "edit_file", args: { path: "wide.ini", old_string: "Name=Old", new_string: "Name=New" } },
  ]);
  check(r.answers[0].startsWith("1 | Name=Old"), `read: ${r.answers[0]}`);
  check(r.answers[1].includes("wide.ini:2: Path=C:\\Temp"), `grep: ${r.answers[1]}`);
  check(r.read("wide.ini").equals(utf16("Name=New\r\nPath=C:\\Temp\r\n")), "the file is still UTF-16 with the edit in it");
  r.cleanup();
});

t.test("a byte-order mark is hidden from the model and kept on disk", async () => {
  const r = await calls({ "bom.cs": bytes(Buffer.from([0xef, 0xbb, 0xbf]), "using System;\r\nclass A {}\r\n") }, [
    { name: "read_file", args: { path: "bom.cs" } },
    { name: "apply_patch", args: { patch: "*** Begin Patch\n*** Update File: bom.cs\n@@\n-using System;\n+using System.IO;\n class A {}\n*** End Patch" } },
  ]);
  check(r.answers[0].startsWith("1 | using System;"), `line 1 has no mark: ${JSON.stringify(r.answers[0].slice(0, 30))}`);
  check(r.read("bom.cs").equals(bytes(Buffer.from([0xef, 0xbb, 0xbf]), "using System.IO;\r\nclass A {}\r\n")), "mark and line endings kept");
  r.cleanup();
});

t.test("spaces from the model become tabs in a tab-indented file", async () => {
  const py = "class A:\n\tdef f(self):\n\t\tif self.ok:\n\t\t\treturn 1\n\t\treturn 2\n";
  const r = await calls({ "a.py": py }, [
    { name: "edit_file", args: { path: "a.py", old_string: "        if self.ok:\n            return 1", new_string: "        if self.ok:\n            return 10\n        else:\n            return 11" } },
  ]);
  equal(r.text("a.py"), "class A:\n\tdef f(self):\n\t\tif self.ok:\n\t\t\treturn 10\n\t\telse:\n\t\t\treturn 11\n\t\treturn 2\n", "file");
  r.cleanup();
});

t.test("write_file keeps Windows line endings, and an edit keeps the endings of other lines", async () => {
  const r = await calls({ "win.txt": "a\r\nb\r\n", "mixed.txt": "one\ntwo\r\nthree\nfour\n" }, [
    { name: "write_file", args: { path: "win.txt", content: "a\nb\nc\n" } },
    { name: "edit_file", args: { path: "mixed.txt", old_string: "three", new_string: "THREE" } },
  ]);
  equal(r.text("win.txt"), "a\r\nb\r\nc\r\n", "rewritten file");
  check(r.answers[0].includes("kept its Windows line endings"), `the model is told: ${r.answers[0]}`);
  equal(r.text("mixed.txt"), "one\ntwo\r\nTHREE\nfour\n", "edited file");
  r.cleanup();
});

t.test("apply_patch takes what git diff writes", async () => {
  const diff = [
    "diff --git a/src/a.js b/src/a.js",
    "--- a/src/a.js",
    "+++ b/src/a.js",
    "@@ -1,3 +1,3 @@",
    " function one() {",
    "-  return 1;",
    "+  return 2;",
    " }",
    "diff --git a/src/new.js b/src/new.js",
    "new file mode 100644",
    "--- /dev/null",
    "+++ b/src/new.js",
    "@@ -0,0 +1 @@",
    "+export const fresh = true;",
    "",
  ].join("\n");
  const r = await calls({ "src/a.js": "function one() {\n  return 1;\n}\n" }, [{ name: "apply_patch", args: { patch: diff } }]);
  check(r.answers[0].startsWith("Applied patch"), `answer: ${r.answers[0]}`);
  equal(r.text("src/a.js"), "function one() {\n  return 2;\n}\n", "changed file");
  equal(r.text("src/new.js"), "export const fresh = true;\n", "new file");
  r.cleanup();
});

t.test("a search for code that is not a regular expression still finds it, in a fixed order", async () => {
  const files = {};
  for (let i = 0; i < 12; i++) files[`src/m${String(i).padStart(2, "0")}.js`] = `findUser(id${i});\n`;
  const r = await calls(files, [{ name: "grep", args: { pattern: "findUser(" } }]);
  const lines = r.answers[0].split("\n");
  check(lines[0].includes("plain text"), `says how it searched: ${lines[0]}`);
  equal(lines.length, 13, "one line per file plus the note");
  equal(lines.slice(1).map((l) => l.split(":")[0]).join(","), Object.keys(files).join(","), "files in name order");
  r.cleanup();
});

t.test("text copied with its line numbers still edits the file", async () => {
  const r = await calls({ "a.rs": "fn a() {\n    let x = 1;\n    x + 1\n}\n" }, [
    { name: "edit_file", args: { path: "a.rs", old_string: "2 |     let x = 1;\n3 |     x + 1", new_string: "2 |     let x = 2;\n3 |     x + 2" } },
  ]);
  equal(r.text("a.rs"), "fn a() {\n    let x = 2;\n    x + 2\n}\n", "file");
  r.cleanup();
});

t.test("command output with an escape before an accented letter does not end the session", async () => {
  // PowerShell prints an escape character followed by é, as a binary file or a progress bar can.
  const r = await calls({ "a.txt": "x\n" }, [
    { name: "shell", args: { command: "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Write-Output ('before' + [char]27 + [char]0xE9 + 'after' + [char]27 + '(' + [char]0x2713 + 'end')" } },
    { name: "read_file", args: { path: "a.txt" } },
  ]);
  equal(r.code, 0, `exit code (stderr: ${r.stderr.slice(0, 300)})`);
  check(r.answers[0].includes("before") && r.answers[0].includes("end"), `shell answered: ${r.answers[0]}`);
  check(r.answers[1].includes("1 | x"), "the session carried on to the next tool");
  r.cleanup();
});

t.test("a file can be edited again after a command of the task rewrote it", async () => {
  const r = await calls({ "a.txt": "one\ntwo\n" }, [
    { name: "edit_file", args: { path: "a.txt", old_string: "one", new_string: "ONE" } },
    // The task's own formatter: it rewrites the file the task has just edited.
    { name: "shell", args: { command: "Add-Content -Path a.txt -Value 'three' -NoNewline" } },
    { name: "edit_file", args: { path: "a.txt", old_string: "two", new_string: "TWO" } },
    { name: "write_file", args: { path: "a.txt", content: "all new\n" } },
  ]);
  check(r.answers[2].startsWith("Edited"), `the edit after the command: ${r.answers[2]}`);
  check(!r.answers[2].includes("Note:"), "the task's own command is not reported as an outside change");
  check(r.answers[3].startsWith("Rewrote"), `the rewrite after the command: ${r.answers[3]}`);
  equal(r.text("a.txt"), "all new\n", "file");
  r.cleanup();
});

t.test("a change made outside the task is kept, said, and no longer blocks editing", async () => {
  let dir;
  const outside = (name, args) => async () => {
    // The user's editor saves the file while the task is between two steps.
    appendFileSync(path.join(dir, "a.txt"), "typed by the user\n");
    return { tools: [{ name, args }] };
  };
  const r = await calls(
    { "a.txt": "one\ntwo\n" },
    [
      { name: "edit_file", args: { path: "a.txt", old_string: "one", new_string: "ONE" } },
      outside("edit_file", { path: "a.txt", old_string: "two", new_string: "TWO" }),
      outside("write_file", { path: "a.txt", content: "replaced\n" }),
      { name: "read_file", args: { path: "a.txt", force: true } },
      { name: "write_file", args: { path: "a.txt", content: "replaced after reading\n" } },
    ],
    { setup: (p) => (dir = p.dir) },
  );
  check(r.answers[1].startsWith("Edited") && r.answers[1].includes("had been changed on disk"), `the edit goes through with a note: ${r.answers[1]}`);
  check(r.answers[2].includes("Read it again before replacing it"), `a blind rewrite is refused once: ${r.answers[2]}`);
  check(r.answers[3].includes("typed by the user"), "the user's lines are there to read");
  check(r.answers[4].startsWith("Rewrote"), `the rewrite after reading goes through: ${r.answers[4]}`);
  check(r.events.some((e) => JSON.stringify(e).includes("changed outside LS Code")), "the user is told about the outside change");
  r.cleanup();
});

// The first step of two benchmark runs in three: the project folder's own name in front of the path.
t.test("a path that starts with the project folder's own name finds the file", async () => {
  const r = await calls({ "reports.py": "rows = 1\n", "src/pay.py": "fee = 2\n" }, [
    { name: "read_file", args: { path: "repo/reports.py" } },
    { name: "edit_file", args: { path: "repo/src/pay.py", old_string: "fee = 2", new_string: "fee = 3" } },
    { name: "list_dir", args: { path: "repo" } },
    { name: "grep", args: { pattern: "rows", path: "repo" } },
    // A file that is yet to be made stays where it was put.
    { name: "write_file", args: { path: "repo/new.py", content: "n = 0\n" } },
  ]);
  const [read, edited, listed, found] = r.answers;
  check(read.includes("1 | rows = 1"), `the file was read: ${read}`);
  equal(r.text("src/pay.py"), "fee = 3\n", "the edit went to the file that was meant");
  check(/Edited src[\\/]pay\.py/.test(edited), `and says where: ${edited}`);
  check(/reports\.py/.test(listed) && /src/.test(listed), `the folder's own name lists the folder: ${listed}`);
  check(/reports\.py/.test(found), `and is searched: ${found}`);
  check(r.exists("repo/new.py") && !r.exists("new.py"), "a new file is made where it was asked for");
  r.cleanup();
});

t.test("a tool asked for by another program's name and arguments is carried out", async () => {
  const r = await calls({ "a.py": "x = 1\n" }, [
    { name: "Read", args: { file_path: "a.py" } },
    { name: "str_replace", args: { file_path: "a.py", old_str: "x = 1", new_str: "x = 2" } },
    { name: "run_shell", args: { cmd: "echo it-ran" } },
    { name: "no_such_tool_at_all", args: {} },
  ]);
  const [read, edited, ran, unknown] = r.answers;
  check(read.includes("1 | x = 1"), `Read is read_file: ${read}`);
  equal(r.text("a.py"), "x = 2\n", "str_replace with old_str and new_str edited the file");
  check(/Edited a\.py/.test(edited), edited);
  check(/it-ran/.test(ran), `run_shell is shell: ${ran}`);
  check(/There is no tool called no_such_tool_at_all/.test(unknown), `a name that means nothing is still refused: ${unknown}`);
  check(/The tools you have are: .*read_file.*edit_file.*shell/.test(unknown), `and the model is told which tools there are: ${unknown}`);
  r.cleanup();
});

// Seen in one benchmark run in six: an edit with the text to replace and no file name. The model
// was told "Missing argument: path" and sent the same edit again with the name.
t.test("an edit that names no file goes to the one file it can mean", async () => {
  const files = { "limit.mjs": "export const limit = 1;\n", "other.mjs": "export const other = 1;\n", "twin.mjs": "export const limit = 1;\n" };
  const r = await calls(files, [
    { name: "read_file", args: { path: "limit.mjs" } },
    { name: "read_file", args: { path: "other.mjs" } },
    { name: "edit_file", args: { old_string: "export const other = 1;", new_string: "export const other = 2;" } },
    // Two of the files that were read hold this text: nothing is guessed.
    { name: "read_file", args: { path: "twin.mjs" } },
    { name: "edit_file", args: { old_string: "export const limit = 1;", new_string: "export const limit = 9;" } },
    // A task list the way other programs write theirs.
    { name: "todo", args: { todos: [{ content: "Read", status: "completed" }, { content: "Edit", status: "in_progress" }] } },
    { name: "run", args: { command: "echo it-ran" } },
  ]);
  const [, , edited, , unclear, listed, ran] = r.answers;
  equal(r.text("other.mjs"), "export const other = 2;\n", "the edit went to the file that holds the text");
  check(/Edited other\.mjs/.test(edited), `and the answer names it: ${edited}`);
  check(/Missing argument: path/.test(unclear), `an edit that could mean two files is asked about: ${unclear}`);
  equal(r.text("limit.mjs") + r.text("twin.mjs"), files["limit.mjs"] + files["twin.mjs"], "and neither file was touched");
  check(/task list is updated \(1 of 2 done\)/.test(listed), `the task list was taken: ${listed}`);
  check(/it-ran/.test(ran), `run with a command is the shell: ${ran}`);
  r.cleanup();
});

await t.finish();
await provider.close();
