// Prints what each tool answers for awkward inputs, to read by eye. usage: node dev/e2e/probe-tools.mjs <lscode exe> [group]
import { startProvider, run, toolResults } from "./harness.mjs";

const exe = process.argv[2];
const only = process.argv[3] ?? "";
const provider = await startProvider();

async function group(name, files, calls, { show = [], after, mode = "full", setup } = {}) {
  if (only && !name.includes(only)) return;
  const steps = calls.map((c) => ({ tools: Array.isArray(c) ? c : [c] }));
  const started = Date.now();
  const r = await run(provider, { exe, files, task: `probe ${name}`, script: [...steps, { text: "ok" }], mode, setup, timeoutMs: 120000 });
  console.log(`\n################ ${name}  (exit ${r.code}, ${Date.now() - started} ms, ${r.requests.length} requests)`);
  const last = r.requests[r.requests.length - 1];
  const flat = calls.flatMap((c, i) => (Array.isArray(c) ? c : [c]).map((t, j) => ({ id: `call_${i}_${j}`, t })));
  for (const { id, t } of flat) {
    const res = last ? toolResults(last).find((x) => x.id === id) : null;
    const text = res ? res.text : "(no result)";
    console.log(`--- ${t.name} ${JSON.stringify(t.args).slice(0, 160)}\n${text.length > 1500 ? text.slice(0, 900) + `\n   [... ${text.length} chars ...]\n` + text.slice(-400) : text}`);
  }
  for (const f of show) console.log(`=== ${f}: ${r.exists(f) ? JSON.stringify(r.read(f).toString("latin1").slice(0, 400)) : "(missing)"}`);
  if (after) await after(r);
  if (r.stderr.trim()) console.log("stderr:", r.stderr.slice(0, 600));
  r.cleanup();
}

const crlf = "fn main() {\r\n    let a = 1;\r\n    let b = 2;\r\n    println!(\"{}\", a + b);\r\n}\r\n";
await group("edit-crlf", { "m.rs": crlf }, [
  { name: "edit_file", args: { path: "m.rs", old_string: "    let a = 1;\n    let b = 2;", new_string: "    let a = 10;\n    let b = 20;" } },
], { show: ["m.rs"] });

await group("edit-indent", { "t.py": "def f():\n\tif True:\n\t\treturn 1\n\treturn 2\n" }, [
  { name: "edit_file", args: { path: "t.py", old_string: "    if True:\n        return 1", new_string: "    if False:\n        return 1" } },
], { show: ["t.py"] });

await group("edit-trailing-ws", { "w.txt": "alpha  \nbeta\t\ngamma\n" }, [
  { name: "edit_file", args: { path: "w.txt", old_string: "alpha\nbeta\ngamma", new_string: "ALPHA\nbeta\ngamma" } },
], { show: ["w.txt"] });

await group("edit-multi-match", { "d.txt": "x = 1\ny = 2\nx = 1\nz = 3\nx = 1\n" }, [
  { name: "edit_file", args: { path: "d.txt", old_string: "x = 1", new_string: "x = 9" } },
  { name: "edit_file", args: { path: "d.txt", old_string: "nothing like this", new_string: "q" } },
  { name: "edit_file", args: { path: "d.txt", old_string: "y = 2", new_string: "y = 2" } },
  { name: "edit_file", args: { path: "missing.txt", old_string: "a", new_string: "b" } },
  { name: "edit_file", args: { path: "d.txt", old_string: "", new_string: "b" } },
], { show: ["d.txt"] });

await group("edit-near-miss", { "n.js": "function total(items) {\n  let sum = 0;\n  for (const item of items) {\n    sum += item.price * item.qty;\n  }\n  return sum;\n}\n" }, [
  { name: "edit_file", args: { path: "n.js", old_string: "  for (const item of items) {\n    sum += item.price * item.quantity;\n  }", new_string: "  for (const item of items) sum += item.total;" } },
  { name: "edit_file", args: { path: "n.js", old_string: "1 | function total(items) {\n2 |   let sum = 0;", new_string: "function total(items) {\n  let sum = 1;" } },
], { show: ["n.js"] });

await group("bom", { "b.txt": Buffer.from("\uFEFFfirst\r\nsecond\r\n", "utf8") }, [
  { name: "read_file", args: { path: "b.txt" } },
  { name: "edit_file", args: { path: "b.txt", old_string: "first", new_string: "FIRST" } },
], { show: ["b.txt"] });

await group("write-keeps-eol", { "e.txt": "a\r\nb\r\n" }, [
  { name: "write_file", args: { path: "e.txt", content: "a\nb\nc\n" } },
  { name: "write_file", args: { path: "new/deep/x.txt", content: "no newline at end" } },
], { show: ["e.txt", "new/deep/x.txt"] });

await group("read-odd", {
  "latin1.txt": Buffer.from([0x63, 0x61, 0x66, 0xe9, 0x0a, 0x6f, 0x6b, 0x0a]),
  "bin.dat": Buffer.from([0, 1, 2, 3, 255, 254, 0, 0, 65, 66]),
  "long.txt": "x".repeat(5000) + "\nshort\n",
  "big.txt": Array.from({ length: 5000 }, (_, i) => `line ${i + 1}`).join("\n") + "\n",
  "empty.txt": "",
  "utf16.txt": Buffer.from("\ufeffhello\r\nworld\r\n", "utf16le"),
}, [
  [{ name: "read_file", args: { path: "latin1.txt" } }, { name: "read_file", args: { path: "bin.dat" } }, { name: "read_file", args: { path: "long.txt" } }],
  [{ name: "read_file", args: { path: "big.txt" } }, { name: "read_file", args: { path: "big.txt", offset: 4990, limit: 20 } }, { name: "read_file", args: { path: "empty.txt" } }],
  [{ name: "read_file", args: { path: "utf16.txt" } }, { name: "read_file", args: { path: "nope.txt" } }, { name: "read_file", args: { path: "." } }],
  [{ name: "read_file", args: { path: "big.txt", offset: 4990, limit: 20 } }, { name: "read_file", args: { path: "big.txt", offset: 9000 } }],
  [{ name: "edit_file", args: { path: "latin1.txt", old_string: "ok", new_string: "OK" } }],
], { show: ["latin1.txt"] });

await group("patch", { "p.rs": "fn a() {}\nfn b() {}\nfn c() {}\n", "crlf.txt": "one\r\ntwo\r\nthree\r\n", "old.txt": "bye\n", "mv.txt": "m1\nm2\n" }, [
  { name: "apply_patch", args: { patch: "*** Begin Patch\n*** Update File: p.rs\n@@\n fn a() {}\n-fn b() {}\n+fn b() { 1 }\n fn c() {}\n*** Add File: added/n.txt\n+hello\n+world\n*** Delete File: old.txt\n*** Update File: mv.txt\n*** Move to: moved/mv2.txt\n@@\n m1\n-m2\n+M2\n*** End Patch" } },
  { name: "apply_patch", args: { patch: "*** Begin Patch\n*** Update File: crlf.txt\n@@\n one\n-two\n+TWO\n three\n*** End Patch" } },
  { name: "apply_patch", args: { patch: "*** Begin Patch\n*** Update File: p.rs\n@@\n fn a() {}\n-fn zzz() {}\n+fn y() {}\n*** Add File: should-not-exist.txt\n+x\n*** End Patch" } },
  { name: "apply_patch", args: { patch: "--- a/p.rs\n+++ b/p.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-fn b() { 1 }\n+fn b() { 2 }\n fn c() {}\n" } },
  { name: "apply_patch", args: { patch: "*** Begin Patch\n*** Update File: p.rs\n@@ fn c\n-fn c() {}\n+fn c() { 3 }\n*** End Patch" } },
], { show: ["p.rs", "added/n.txt", "old.txt", "mv.txt", "moved/mv2.txt", "crlf.txt", "should-not-exist.txt"] });

await group("multi-edit", { "a.txt": "aaa\n", "b.txt": "bbb\n" }, [
  { name: "multi_edit", args: { edits: [{ path: "a.txt", old_string: "aaa", new_string: "AAA" }, { path: "b.txt", old_string: "nope", new_string: "x" }] } },
  { name: "multi_edit", args: { edits: [{ path: "a.txt", old_string: "aaa", new_string: "A1" }, { path: "a.txt", old_string: "A1", new_string: "A2" }, { path: "b.txt", old_string: "bbb", new_string: "BBB" }] } },
], { show: ["a.txt", "b.txt"] });

await group("search", {
  "src/a.ts": "export function findUser(id: string) {\n  return db.users.get(id);\n}\n",
  "src/b.ts": "import { findUser } from './a';\nconst u = findUser('1');\n",
  "node_modules/pkg/index.js": "function findUser() {}\n",
  "target/debug/out.txt": "findUser in build output\n",
  "dist/bundle.min.js": "findUser".repeat(3) + "\n",
  ".git/HEAD": "ref: refs/heads/main\n",
  "data.bin": Buffer.concat([Buffer.from([0, 0, 1]), Buffer.from("findUser")]),
  "docs/readme.md": "Use findUser(id).\n",
}, [
  [{ name: "grep", args: { pattern: "findUser" } }, { name: "grep", args: { pattern: "find[A-Z]\\w+\\(", glob: "*.ts", context_lines: 1 } }],
  [{ name: "grep", args: { pattern: "findUser(", literal: true, files_only: true } }, { name: "grep", args: { pattern: "findUser(" } }, { name: "grep", args: { pattern: "FINDUSER", case_insensitive: true, path: "src" } }],
  [{ name: "glob", args: { pattern: "**/*.ts" } }, { name: "glob", args: { pattern: "**/*.js" } }, { name: "glob", args: { pattern: "*.md" } }, { name: "list_dir", args: {} }],
  [{ name: "grep", args: { pattern: "zzznomatch" } }, { name: "grep", args: { pattern: "findUser", path: "node_modules" } }],
]);

await group("shell", {}, [
  [{ name: "shell", args: { command: "Write-Output 'héllo wörld ✓'; exit 3", description: "Printing a line" } }],
  [{ name: "shell", args: { command: "1..40000 | ForEach-Object { \"line $_ of output that is long enough to matter\" }", description: "Printing many lines" } }],
  [{ name: "shell", args: { command: "Start-Sleep -Seconds 20", description: "Waiting", timeout_ms: 1500 } }],
  [{ name: "shell", args: { command: "[Console]::Error.WriteLine('to stderr'); Write-Output 'to stdout'", description: "Printing both" } }],
  [{ name: "shell", args: { command: "cmd /c \"echo %CD%\"; node -e \"console.log(process.cwd())\"", description: "Showing the folder" } }],
]);

await group("parallel", { "x.txt": "x\n" }, [
  [
    { name: "shell", args: { command: "Start-Sleep -Milliseconds 1500; 'a'", description: "Waiting a" } },
    { name: "shell", args: { command: "Start-Sleep -Milliseconds 1500; 'b'", description: "Waiting b" } },
    { name: "read_file", args: { path: "x.txt" } },
    { name: "grep", args: { pattern: "x" } },
  ],
]);

await provider.close();
