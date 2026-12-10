// Plays an editor talking to `lscode acp` over the Agent Client Protocol, against the local test
// stack, and checks what comes back. Run: node dev/acp-drive.mjs <lscode program> <project folder>
// (with LSCODE_API_URL, LSCODE_HOME and friends set as for the other tests).
import { spawn } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createInterface } from "node:readline";

const EXE = process.argv[2];
// The protocol wants the folder as a full path.
const PROJECT = resolve(process.argv[3]);
const child = spawn(EXE, ["acp"], { cwd: PROJECT, stdio: ["pipe", "pipe", "inherit"] });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let nextId = 1;
const waiting = new Map();
const updates = [];
const stray = [];
// What this "editor" answers when the agent asks for a yes: set by the test before each task.
let permission = () => ({ outcome: { outcome: "cancelled" } });
const asked = [];
// Answers that belong to no request (a line that could not be read), and other notes from the agent.
const orphans = [];
const notes = [];
createInterface({ input: child.stdout }).on("line", (line) => {
  let m;
  try { m = JSON.parse(line); } catch { stray.push(line); return; }
  if (m.method === "session/update") return void updates.push(m.params.update);
  if (m.method === "session/request_permission") {
    asked.push(m.params);
    return void child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: permission(m.params) }) + "\n");
  }
  if (m.method) return void notes.push(m);
  if (m.id === null) return void orphans.push(m);
  if (m.id !== undefined && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); }
});
const call = (method, params) => new Promise((resolve) => { const id = nextId++; waiting.set(id, resolve); child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); });
const note = (method, params) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method, params }) + "\n");
const until = async (fn, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { if (fn()) return true; await sleep(50); } return false; };
let ok = 0, bad = 0;
const check = (name, cond, extra = "") => { cond ? ok++ : bad++; console.log(`${cond ? "PASS" : "FAIL"} ${name}${cond || !extra ? "" : "  -> " + (typeof extra === "string" ? extra : JSON.stringify(extra)).replace(/\s+/g, " ").slice(0, 500)}`); };
const said = () => updates.filter((u) => u.sessionUpdate === "agent_message_chunk").map((u) => u.content.text).join("");
const text = (prompt) => [{ type: "text", text: prompt }];

// Before the introduction nothing is answered.
let r = await call("session/new", { cwd: PROJECT, mcpServers: [] });
check("a request before initialize is refused", r.error?.code === -32600, r);

r = await call("initialize", { protocolVersion: 1, clientCapabilities: { fs: { readTextFile: true, writeTextFile: true }, terminal: true, auth: { terminal: true }, session: { notices: {} } }, clientInfo: { name: "test-editor", version: "1.0.0" } });
const init = r.result ?? {};
check("initialize answers with version 1 and what it can do", init.protocolVersion === 1 && init.agentCapabilities?.promptCapabilities?.image === true && init.agentCapabilities?.loadSession === true && !!init.agentCapabilities?.sessionCapabilities?.list && !!init.agentCapabilities?.sessionCapabilities?.resume && init.agentInfo?.name === "lscode", r);
check("it says how to sign in, with the terminal way first for an editor that has one", init.authMethods?.[0]?.type === "terminal" && init.authMethods[0].args[0] === "login" && init.authMethods.some((m) => !m.type), init.authMethods);
r = await call("authenticate", { methodId: "signed-in" });
check("authenticate succeeds on a computer that is signed in", !!r.result && !r.error, r);
r = await call("no/such_method", {});
check("an unknown request is told so", r.error?.code === -32601, r);

// A line that is not a message is said to be one, and the conversation goes on.
child.stdin.write("this is not json\n");
check("a line that is not JSON is answered with a parse error", await until(() => orphans.some((m) => m.error?.code === -32700), 5000), orphans);
r = await call("session/new", { cwd: join(PROJECT, "no-such-folder-acp"), mcpServers: [] });
check("a folder that does not exist is refused, not replaced by another", r.error?.code === -32602, r);
r = await call("session/new", { mcpServers: [] });
check("so is a session with no folder at all", r.error?.code === -32602, r);

r = await call("session/new", { cwd: PROJECT, mcpServers: [] });
const session = r.result?.sessionId;
check("a session starts in ask mode, with modes and options to choose from", !!session && r.result.modes?.currentModeId === "ask" && r.result.modes.availableModes.length === 4 && r.result.configOptions?.[0]?.id === "mode" && r.result.configOptions.some((o) => o.category === "model"), r);
check("the editor is told which commands there are", await until(() => updates.some((u) => u.sessionUpdate === "available_commands_update" && u.availableCommands.some((c) => c.name === "review") && u.availableCommands.some((c) => c.name === "shout"))), updates.map((u) => u.sessionUpdate));

// A plain answer.
r = await call("session/prompt", { sessionId: session, prompt: text("ECHO: hello from the editor") });
check("a prompt is answered and ends with end_turn", r.result?.stopReason === "end_turn" && said().includes("hello from the editor"), [r, said()]);
check("the conversation gets its title", updates.some((u) => u.sessionUpdate === "session_info_update" && u.title.includes("ECHO")), updates.filter((u) => u.sessionUpdate === "session_info_update"));
check("how full the conversation is and what it cost are told", updates.some((u) => u.sessionUpdate === "usage_update" && u.size > 0 && u.cost?.currency === "USD"), updates.filter((u) => u.sessionUpdate === "usage_update"));

// A file the editor points at, with a space in its name and a line number after it.
// (This relies on the mock answering ECHO: with the whole of what it was sent.)
const spaced = join(PROJECT, "acp c d.txt");
writeFileSync(spaced, "spaced\n");
updates.length = 0;
const uri = "file:///" + spaced.replace(/\\/g, "/").replace(/^\//, "").split("/").map((p) => (/^[A-Za-z]:$/.test(p) ? p : encodeURIComponent(p))).join("/") + "#L1";
r = await call("session/prompt", { sessionId: session, prompt: [{ type: "text", text: "ECHO: which file" }, { type: "resource_link", uri, name: "acp c d.txt" }] });
check("a file address with %20 in it is read as the path it stands for", r.result?.stopReason === "end_turn" && said().includes("acp c d.txt") && !said().includes("%20") && !said().includes("#L1"), [uri, said()]);
rmSync(spaced, { force: true });

// A file change in ask mode: the editor is asked, says yes once.
const file = join(PROJECT, "acp-a.txt");
rmSync(file, { force: true });
permission = (p) => ({ outcome: { outcome: "selected", optionId: p.options.find((o) => o.kind === "allow_once").optionId } });
updates.length = 0; asked.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("WRITE: acp-a.txt") });
check("writing a file asks the editor first, with allow and reject to choose from", asked.length === 1 && asked[0].sessionId === session && asked[0].toolCall.title.includes("acp-a.txt") && asked[0].options.some((o) => o.kind === "allow_once") && asked[0].options.some((o) => o.kind === "reject_once"), asked);
const made = updates.find((u) => u.sessionUpdate === "tool_call" && /acp-a\.txt/.test(u.title));
check("the step is a tool call of kind edit that then completes", !!made && made.kind === "edit" && updates.some((u) => u.sessionUpdate === "tool_call_update" && u.toolCallId === made.toolCallId && u.status === "completed") && existsSync(file), updates.filter((u) => u.sessionUpdate.startsWith("tool_call")));
// The change itself, whole, for the editor to show as it shows its own: in the question and in the step.
const isDiff = (c) => c?.type === "diff" && /acp-a\.txt$/.test(c.path) && c.oldText === null && typeof c.newText === "string" && c.newText.length > 0;
check("the question carries the change as a diff, with where it is", asked[0]?.toolCall.toolCallId === made?.toolCallId && isDiff(asked[0]?.toolCall.content?.[0]) && asked[0].toolCall.locations?.[0]?.path === asked[0].toolCall.content[0].path && asked[0].toolCall.locations[0].line === 1, asked[0]?.toolCall);
check("and so does the tool call", isDiff(made?.content?.[0]) && made.locations?.[0]?.line === 1 && resolve(made.locations[0].path) === resolve(file), made);
check("a change inside the project may be allowed for good", asked[0]?.options.some((o) => o.kind === "allow_always"), asked[0]?.options);

// Saying no.
const second = join(PROJECT, "acp-b.txt");
rmSync(second, { force: true });
permission = () => ({ outcome: { outcome: "cancelled" } });
updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("WRITE: acp-b.txt") });
check("an answer that is not a yes is a no", r.result?.stopReason === "end_turn" && !existsSync(second) && updates.some((u) => u.sessionUpdate === "tool_call_update" && u.status === "failed"), updates.filter((u) => u.sessionUpdate.startsWith("tool_call")));

// Switching to full access through the options: no more questions.
r = await call("session/set_config_option", { sessionId: session, configId: "mode", value: "full" });
check("setting an option answers with the whole list", r.result?.configOptions?.find((o) => o.id === "mode")?.currentValue === "full", r);
r = await call("session/set_config_option", { sessionId: session, configId: "mode", value: "nonsense" });
check("a value that does not exist is refused", r.error?.code === -32602, r);
asked.length = 0; updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("WRITE: acp-b.txt") });
check("with full access the file is written without asking", asked.length === 0 && existsSync(second), asked);

// Full access asks nothing, also not about a command the guard holds in the other modes.
asked.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("RUN: git stash clear") });
check("with full access a command the guard holds elsewhere is not asked about", asked.length === 0, asked);
// In a mode that asks, the guard's question says why and offers no "always".
await call("session/set_config_option", { sessionId: session, configId: "mode", value: "auto-edit" });
permission = () => ({ outcome: { outcome: "selected", optionId: "deny" } });
asked.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("RUN: git stash clear") });
check("the guard's question reaches the editor with the reason, and without an always", asked.length === 1 && asked[0].toolCall.title.includes("Careful:") && !asked[0].options.some((o) => o.kind === "allow_always"), asked);
await call("session/set_config_option", { sessionId: session, configId: "mode", value: "full" });

// The task list is the plan.
updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("QUIETLY PLAN: 1 | Look at it | Change it | Test it") });
const plan = updates.find((u) => u.sessionUpdate === "plan");
check("the task list arrives as a plan", !!plan && plan.entries.length === 3 && plan.entries[0].status === "completed" && plan.entries[1].status === "in_progress" && plan.entries[2].status === "pending" && plan.entries.every((e) => e.priority), plan ?? updates.map((u) => u.sessionUpdate));
check("and is not also shown as a tool call", !updates.some((u) => u.sessionUpdate === "tool_call" && /^Tasks /.test(u.title)));

// A command of the user's own, sent as the editor sends commands: as text.
updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("/shout from zed") });
check("a slash command of the user's own works from the editor", said().includes("The command said from zed and first from."), said());

// Stopping a task.
updates.length = 0;
const running = call("session/prompt", { sessionId: session, prompt: text("RUN: ping -n 30 127.0.0.1") });
await until(() => updates.some((u) => u.sessionUpdate === "tool_call" && u.kind === "execute"), 20000);
// While it runs, a second prompt is not taken: the first one's answer is still to come.
r = await call("session/prompt", { sessionId: session, prompt: text("ECHO: too early") });
check("a second prompt while one is open is refused", r.error?.code === -32600, r);
note("session/cancel", { sessionId: session });
r = await Promise.race([running, sleep(15000).then(() => ({ timeout: true }))]);
check("cancel stops the task and the prompt ends as cancelled", r.result?.stopReason === "cancelled", r);
updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("ECHO: after the stop") });
check("after the stop the session takes a prompt again", r.result?.stopReason === "end_turn" && said().includes("after the stop"), [r, said()]);

// A stop sent straight after the prompt, in a session that has only just started (it is still
// connecting its tools, so the task has not begun): the stop must not be lost.
permission = (p) => ({ outcome: { outcome: "selected", optionId: p.options.find((o) => o.kind === "allow_once").optionId } });
r = await call("session/new", { cwd: PROJECT, mcpServers: [] });
const early = r.result?.sessionId;
const stopped = call("session/prompt", { sessionId: early, prompt: text("RUN: ping -n 30 127.0.0.1") });
note("session/cancel", { sessionId: early });
r = await Promise.race([stopped, sleep(20000).then(() => ({ timeout: true }))]);
check("a stop sent right after the prompt still stops it", r.result?.stopReason === "cancelled", r);

// What LS Code remarks on reaches an editor that shows notices; /compact in a new session has one to make.
r = await call("session/new", { cwd: PROJECT, mcpServers: [] });
const fresh = r.result?.sessionId;
updates.length = 0;
r = await Promise.race([call("session/prompt", { sessionId: fresh, prompt: text("/compact") }), sleep(20000).then(() => ({ timeout: true }))]);
check("/compact ends its prompt, and what it says arrives as a notice", r.result?.stopReason === "end_turn" && updates.some((u) => u.sessionUpdate === "notice" && u.severity === "info" && /nothing to summarize/i.test(u.title)), [r, updates.filter((u) => u.sessionUpdate === "notice")]);

// MCP servers the editor gives a session: a program is started and its tools are there; an address
// on the web is passed over with a word about it; neither is written to the saved list.
const fake = fileURLToPath(new URL("./fake-mcp.mjs", import.meta.url));
updates.length = 0;
r = await call("session/new", { cwd: PROJECT, mcpServers: [{ name: "acp-fake", command: process.execPath, args: [fake], env: [{ name: "FAKE_ERA", value: "classic" }] }, { type: "http", name: "acp-web", url: "https://example.com/mcp", headers: [] }] });
check("a session with servers from the editor starts", !!r.result?.sessionId, r);
const notices = () => updates.filter((u) => u.sessionUpdate === "notice").map((u) => `${u.title} ${u.description ?? ""}`);
check("the editor's program is connected for that session", await until(() => notices().some((n) => /MCP servers? connected:.*acp-fake \(\d+ tools?\)/.test(n)), 30000), notices());
check("a server of a kind that is not taken is passed over with a word about it", updates.some((u) => u.sessionUpdate === "notice" && u.severity === "warning" && /acp-web/.test(`${u.title} ${u.description ?? ""}`)), notices());
if (process.env.LSCODE_HOME) {
  const saved = join(process.env.LSCODE_HOME, "mcp.json");
  check("and the saved list of servers is left as it was", !existsSync(saved) || !/acp-fake|acp-web/.test(readFileSync(saved, "utf8")));
}

// Sessions outlive the editor: the saved ones are listed, and one made earlier in this run is
// opened again with everything that was said in it.
r = await call("session/list", { cwd: PROJECT });
const listed = r.result?.sessions?.find((s) => s.sessionId === session);
check("the saved sessions of the folder are listed", !!listed && resolve(listed.cwd) === PROJECT && /ECHO/.test(listed.title ?? "") && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(listed.updatedAt), r.result?.sessions?.slice(0, 3) ?? r);
updates.length = 0;
r = await Promise.race([call("session/load", { sessionId: session, cwd: PROJECT, mcpServers: [] }), sleep(30000).then(() => ({ timeout: true }))]);
const replayed = updates.slice();
check("a session made earlier is loaded, with its modes and options", !!r.result && !!r.result.modes?.currentModeId && r.result.configOptions?.[0]?.id === "mode", r);
check("what the user said in it is told again", replayed.some((u) => u.sessionUpdate === "user_message_chunk" && u.content?.text?.includes("ECHO: hello from the editor")), replayed.map((u) => u.sessionUpdate));
check("and what was answered, and the steps", replayed.filter((u) => u.sessionUpdate === "agent_message_chunk").map((u) => u.content.text).join("").includes("hello from the editor") && replayed.some((u) => u.sessionUpdate === "tool_call" && /acp-a\.txt/.test(u.title)) && replayed.some((u) => u.sessionUpdate === "tool_call_update" && u.status === "completed"), replayed.map((u) => u.sessionUpdate));
const firstUser = replayed.findIndex((u) => u.sessionUpdate === "user_message_chunk");
const firstAnswer = replayed.findIndex((u) => u.sessionUpdate === "agent_message_chunk");
check("in the order it happened", firstUser >= 0 && firstAnswer > firstUser, [firstUser, firstAnswer]);
updates.length = 0;
r = await call("session/prompt", { sessionId: session, prompt: text("ECHO: back again") });
check("the loaded session carries on", r.result?.stopReason === "end_turn" && said().includes("back again"), [r, said()]);
updates.length = 0;
r = await Promise.race([call("session/resume", { sessionId: session, cwd: PROJECT, mcpServers: [] }), sleep(30000).then(() => ({ timeout: true }))]);
check("resume opens it without telling the conversation again", !!r.result?.modes && !updates.some((u) => ["user_message_chunk", "agent_message_chunk", "tool_call"].includes(u.sessionUpdate)), [r, updates.map((u) => u.sessionUpdate)]);
r = await call("session/prompt", { sessionId: session, prompt: text("ECHO: and again") });
check("and it carries on too", r.result?.stopReason === "end_turn", r);
r = await call("session/load", { sessionId: "s_no_such_session", cwd: PROJECT, mcpServers: [] });
check("a session that was never saved cannot be loaded", r.error?.code === -32002, r);

// The older way of switching modes still works.
r = await call("session/set_mode", { sessionId: session, modeId: "plan" });
check("set_mode is accepted and the editor hears the change", !!r.result && (await until(() => updates.some((u) => u.sessionUpdate === "current_mode_update" && u.currentModeId === "plan"), 5000)), [r, updates.filter((u) => u.sessionUpdate === "current_mode_update")]);
r = await call("session/prompt", { sessionId: "no-such-session", prompt: text("hi") });
check("a session that does not exist is said to be not found", r.error?.code === -32002, r);

check("nothing but protocol messages was written to standard output", stray.length === 0, stray);
rmSync(file, { force: true }); rmSync(second, { force: true });
child.stdin.end();
await sleep(500);
console.log(`\n${ok} passed, ${bad} failed`);
child.kill();
process.exit(bad ? 1 : 0);
