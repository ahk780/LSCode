// A look at one run: what the program sends to the model and what it prints. usage: node dev/e2e/probe.mjs <lscode exe>
import { startProvider, run, toolResults } from "./harness.mjs";

const exe = process.argv[2];
const provider = await startProvider();
const r = await run(provider, {
  exe,
  files: { "a.txt": "one\ntwo\nthree\n", "src/main.rs": "fn main() {\n    println!(\"hi\");\n}\n" },
  task: "Read a.txt and change two to TWO.",
  script: [
    { tools: [{ name: "read_file", args: { path: "a.txt" } }, { name: "list_dir", args: {} }] },
    { tools: [{ name: "edit_file", args: { path: "a.txt", old_string: "two", new_string: "TWO" } }] },
    { text: "Changed it." },
  ],
});
console.log("exit", r.code, "ms", r.ms, "requests", r.requests.length, "sizes", r.sizes.join(","));
console.log("event types:", r.events.map((e) => e.type).join(" "));
const first = r.requests[0];
if (first) {
  console.log("request keys:", Object.keys(first).join(","));
  console.log("tools offered:", (first.tools ?? []).map((t) => t.function?.name ?? t.name).join(", "));
  console.log("tools bytes:", JSON.stringify(first.tools ?? []).length);
  for (const m of first.messages) {
    const text = typeof m.content === "string" ? m.content : JSON.stringify(m.content);
    console.log(`--- ${m.role} (${text.length} chars)`);
    console.log(text.length > 6000 && process.argv[3] !== "full" ? text.slice(0, 2500) + "\n   [...]\n" + text.slice(-1500) : text);
  }
}
for (const [i, req] of r.requests.entries()) for (const t of toolResults(req)) if (i === r.requests.length - 1) console.log(`=== tool ${t.id}:\n${t.text}`);
console.log("=== result:", JSON.stringify(r.result, null, 1));
console.log("=== a.txt:", JSON.stringify(r.text("a.txt")));
if (r.stderr.trim()) console.log("=== stderr:", r.stderr.slice(0, 2000));
r.cleanup();
await provider.close();
