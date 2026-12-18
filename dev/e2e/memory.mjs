// End-to-end checks of what LS Code remembers from one conversation to the next:
//   node dev/e2e/memory.mjs <path to lscode> [part of a test name]
import { startProvider, run, suite, check, equal } from "./harness.mjs";

const exe = process.argv[2];
if (!exe) {
  console.error("usage: node dev/e2e/memory.mjs <path to lscode> [filter]");
  process.exit(2);
}
const provider = await startProvider();
const t = suite("memory");

const text = (m) => (typeof m.content === "string" ? m.content : (m.content ?? []).map((p) => p.text ?? "").join(""));
const system = (request) => request.messages.filter((m) => m.role === "system").map(text).join("\n");
const lastUser = (request) => text([...request.messages].reverse().find((m) => m.role === "user"));

const FACTS = [
  "Tests run with cargo nextest, never plain cargo test",
  "Auth uses JWT in httpOnly cookies",
  "The API lives under /v2 and is versioned by header",
  "CSS goes through Tailwind; no hand-written stylesheets",
  "Always ask before deleting branches",
  ...Array.from({ length: 9 }, (_, i) => `Deployment note ${i}: region eu-west-${i} holds the staging cluster ${i}`),
];

/** A first conversation in which the facts are saved, one tool call each. */
async function teach() {
  const r = await run(provider, {
    exe,
    files: { "README.md": "# demo\n" },
    task: "remember these things about the project",
    script: [{ tools: FACTS.map((fact) => ({ name: "remember", args: { fact, scope: "project" } })) }, { text: "saved" }],
  });
  equal(r.result?.status, "done", "the facts are saved");
  return r;
}

t.test("a short technical word brings its fact back, with the task and not in the standing instructions", async () => {
  const first = await teach();
  const asked = await run(provider, { exe, dir: first.dir, home: first.home, task: "how do I run a test here?", script: [{ text: "With cargo nextest." }] });
  const request = asked.requests[0];
  const user = lastUser(request);
  const sys = system(request);
  // Either it is among the few facts every conversation starts with, or it is recalled for this task.
  check(sys.includes("cargo nextest") || user.includes("cargo nextest"), `the fact about tests reaches the model:\n${user}`);
  check(!sys.includes("Relevant memory"), "what is recalled for a task is not put into the standing instructions");
  if (!sys.includes("cargo nextest")) {
    check(user.includes("<memory>") && user.includes("</memory>"), `recalled facts come with the message:\n${user}`);
    check(user.startsWith("how do I run a test here?"), "the user's own words come first");
  }
  first.cleanup();
});

t.test("words that say nothing bring nothing back", async () => {
  const first = await teach();
  const asked = await run(provider, { exe, dir: first.dir, home: first.home, task: "why is the navbar always visible before login?", script: [{ text: "Because of the layout." }] });
  const user = lastUser(asked.requests[0]);
  check(!user.includes("deleting branches") || system(asked.requests[0]).includes("deleting branches"), `"always" and "before" tie no fact to the task:\n${user}`);
  const thanks = await run(provider, { exe, dir: first.dir, home: first.home, task: "thanks, that works now", script: [{ text: "Good." }] });
  check(!lastUser(thanks.requests[0]).includes("<memory>"), "a message about nothing in particular recalls nothing");
  first.cleanup();
});

t.test("a pinned fact is in every conversation, however many other facts there are", async () => {
  const first = await run(provider, {
    exe,
    files: { "README.md": "# demo\n" },
    task: "remember these things about the project",
    script: [
      {
        tools: [
          ...Array.from({ length: 9 }, (_, i) => ({ name: "remember", args: { fact: `Pinned rule ${i}: ${"the deploy must go through the staging gate ".repeat(6).trim()}`, scope: "project", importance: 5 } })),
          ...FACTS.map((fact) => ({ name: "remember", args: { fact, scope: "project" } })),
        ],
      },
      { text: "saved" },
    ],
  });
  const next = await run(provider, { exe, dir: first.dir, home: first.home, task: "what should I know?", script: [{ text: "ok" }] });
  const sys = system(next.requests[0]);
  for (let i = 0; i < 9; i++) check(sys.includes(`Pinned rule ${i}:`), `pinned rule ${i} is in the instructions`);
  first.cleanup();
});

await t.finish();
await provider.close();
