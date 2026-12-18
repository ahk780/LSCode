import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { LSCodeClient } from "../index.mjs";
import { runRecipe, createServer, connectOrSpawn, signWebhookBody } from "../server.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..", "..");
const defaultBin = process.env.LSCODE_BIN || path.join(repoRoot, "target", "release", process.platform === "win32" ? "lscode.exe" : "lscode");

test("TypeScript SDK end-to-end against real lscode binary", async (t) => {
  if (!fs.existsSync(defaultBin)) {
    assert.fail(`Compiled binary not found at ${defaultBin}`);
    return;
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "lscode-ts-sdk-"));
  const homeDir = path.join(tmpRoot, "home");
  const projDir = path.join(tmpRoot, "proj");
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(projDir, { recursive: true });

  const server = await createServer({
    binary: defaultBin,
    cwd: projDir,
    port: 0,
    token: "ts-sdk-secret-token-123456",
    env: { LSCODE_HOME: homeDir },
  });

  try {
    const client = server.client;
    assert.ok(server.port > 0, "ephemeral port allocated");
    assert.ok(server.url.startsWith("http://127.0.0.1:"));

    // 1. Health & OpenAPI discovery
    const h = await client.health();
    assert.equal(h.ok, true);
    assert.equal(h.service, "lscode");
    const spec = await client.openapi();
    assert.equal(spec.openapi, "3.1.0");
    assert.ok(spec.components?.schemas?.SendMessageRequest);
    assert.ok(spec.paths["/v1/sessions/{id}/messages"].post.requestBody?.content?.["application/json"]?.schema);
    assert.ok(spec.paths["/v1/sessions/{id}/messages"].post.responses?.["200"]?.content?.["application/json"]?.schema);
    assert.ok(spec.paths["/v1/schedules"]);
    assert.ok(spec.paths["/v1/sessions/search"]);
    assert.ok(spec.paths["/v1/skills/proposals"]);

    // 2. connectOrSpawn reuses live server
    const reused = await connectOrSpawn({ baseUrl: server.url, token: server.token });
    assert.equal(reused.spawned, false);
    assert.equal((await reused.client.health()).ok, true);

    // 3. Config & Permission Rules CRUD
    const cfg = await client.getConfig();
    assert.ok(typeof cfg.permission_mode === "string");
    await client.addRule({ effect: "deny", tool: "shell", pattern: "rm -rf *", note: "safety" });
    const rules = await client.listRules(projDir);
    assert.equal(rules.user.length, 1);
    await client.removeRule(1);

    // 4. Schedules (5-field cron + upcoming fire times + toggle + delete)
    const createdSched = await client.createSchedule({
      name: "Weekday check",
      cron: "0 9 * * 1-5",
      timezone: "UTC",
      task: "Run cargo test and summarize",
      mode: "plan",
      max_retries: 2,
    });
    const sid = createdSched.schedule.id;
    const schedList = await client.listSchedules();
    assert.equal(schedList.schedules.length, 1);
    assert.equal(schedList.schedules[0].next_runs.length, 3);
    await client.toggleSchedule(sid, false);
    await client.deleteSchedule(sid);

    // 5. Plugins lifecycle (create scaffold + test + toggle + remove)
    const createdPlug = await client.createPlugin({ id: "ts-demo-plug", scope: "personal", description: "SDK test plugin" });
    assert.equal(createdPlug.ok, true);
    const testRep = await client.testPlugin("ts-demo-plug");
    assert.equal(testRep.id, "ts-demo-plug");
    await client.togglePlugin("ts-demo-plug", false);
    const plugList = await client.listPlugins(projDir);
    assert.ok(plugList.plugins.some((p) => p.id === "ts-demo-plug" && p.enabled === false));
    await client.removePlugin("ts-demo-plug");

    // 6. Workflows (conditions + dry-run trigger + HMAC signing + delete)
    const wfCreated = await client.createWorkflow({
      slug: "ts-ci-triage",
      name: "CI Triage",
      source: "custom",
      events: ["build.failed"],
      prompt_template: "Inspect build {{payload.id}} on {{event}}",
      conditions: [{ path: "payload.branch", op: "eq", value: "main" }],
      mode: "plan",
    });
    assert.ok(wfCreated.secret.startsWith("whsec_"));
    const skipDry = await client.triggerWorkflow("ts-ci-triage", {
      event: "build.failed",
      payload: { id: "b1", branch: "dev" },
      dry_run: true,
    });
    assert.equal(skipDry.accepted, false);
    const okDry = await client.triggerWorkflow("ts-ci-triage", {
      event: "build.failed",
      payload: { id: "b2", branch: "main" },
      dry_run: true,
    });
    assert.equal(okDry.accepted, true);
    assert.match(okDry.prompt_preview, /Inspect build b2/);
    assert.ok(signWebhookBody(wfCreated.secret, "{}").startsWith("sha256="));
    await client.deleteWorkflow("ts-ci-triage");

    // 7. Skills audit, proposals, snapshots & JSON-RPC 2.0 batch array
    const batch = await client.rpcBatch([
      { id: 10, method: "health" },
      { id: 11, method: "schedules.list" },
      { id: 12, method: "skills.proposals" },
      { id: 13, method: "config.get" },
    ]);
    assert.equal(Array.isArray(batch), true);
    assert.equal(batch.length, 4);
    assert.equal(batch[0].id, 10);
    assert.equal(batch[0].result.ok, true);
    assert.equal(batch[3].id, 13);

    // 8. Unauthorized client rejected cleanly
    const badClient = new LSCodeClient({ baseUrl: server.url, token: "wrong-token" });
    await assert.rejects(() => badClient.listSessions(), (err) => err.status === 401);
  } finally {
    await server.close();
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("typed runbook inputs are checked before inference", async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "ls-recipe-"));
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }));
  const dir = path.join(cwd, ".lscode", "runbooks");
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "check.md"), "Check the given package.");
  fs.writeFileSync(path.join(dir, "check.inputs.json"), JSON.stringify({ type: "object", required: ["package"] }));
  const opts = { cwd, binary: defaultBin, validateOnly: true };
  await assert.rejects(runRecipe("check", {}, opts), /package/);
  const result = await runRecipe("check", { package: "sdk" }, opts);
  assert.equal(result.ok, true);
  assert.equal(result.invoked, false);
});

test("collectTurn subscribes with after=live before posting and returns the new turn's answer", async (t) => {
  const order = [];
  const sseHeaders = [];
  const activeStreams = new Set();
  const history = [
    { id: 1, event: "text", data: { Text: "previous-answer" } },
    { id: 2, event: "turn_finished", data: { TurnFinished: "Done" } },
  ];
  let failPost = false;

  const srv = http.createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    if (req.method === "GET" && url.pathname === "/v1/sessions/s1/events") {
      const after = url.searchParams.get("after");
      order.push(`sse:${after}`);
      sseHeaders.push({ after, lastEventId: req.headers["last-event-id"] });
      res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache" });
      res.write("retry: 2000\n\n");
      if (after === "live") {
        res.write("id: 2\n: live\n\n");
      } else {
        for (const h of history) {
          res.write(`id: ${h.id}\nevent: ${h.event}\ndata: ${JSON.stringify(h.data)}\n\n`);
        }
      }
      activeStreams.add(res);
      req.on("close", () => activeStreams.delete(res));
      return;
    }
    if (req.method === "POST" && url.pathname === "/v1/sessions/s1/messages") {
      order.push("post");
      if (failPost) {
        res.writeHead(500, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: "boom" }));
        return;
      }
      res.writeHead(202, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ accepted: true, session_id: "s1", after_seq: 2 }));
      setTimeout(() => {
        for (const s of activeStreams) {
          s.write(`id: 3\nevent: text\ndata: ${JSON.stringify({ Text: "new-turn-answer" })}\n\n`);
          s.write(`id: 4\nevent: turn_finished\ndata: ${JSON.stringify({ TurnFinished: "Done" })}\n\n`);
        }
      }, 15);
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  t.after(() => {
    for (const s of activeStreams) s.destroy();
    srv.close();
  });
  const baseUrl = `http://127.0.0.1:${srv.address().port}`;
  const client = new LSCodeClient({ baseUrl });

  const turn = await client.collectTurn("s1", "second prompt");
  assert.equal(turn.status, "done");
  assert.equal(turn.answer, "new-turn-answer");
  assert.deepEqual(order, ["sse:live", "post"]);
  assert.equal(sseHeaders[0].lastEventId, undefined, "must not send Last-Event-ID: live");

  failPost = true;
  await assert.rejects(() => client.collectTurn("s1", "third prompt"), (err) => err.status === 500);
});

test("a stream rides out a server that is gone for a moment, and stops when given up on", async (t) => {
  let hits = 0;
  let live = new Set();
  const srv = http.createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    if (url.pathname !== "/v1/sessions/s1/events") {
      res.writeHead(404);
      return res.end();
    }
    hits += 1;
    const after = req.headers["last-event-id"] ?? url.searchParams.get("after") ?? "";
    if (hits === 2) {
      // The server is restarting: no answer at all.
      return req.socket.destroy();
    }
    if (hits === 3) {
      res.writeHead(503);
      return res.end();
    }
    res.writeHead(200, { "Content-Type": "text/event-stream" });
    live.add(res);
    req.on("close", () => live.delete(res));
    if (hits === 1) {
      res.write(`id: 1\nevent: text\ndata: ${JSON.stringify({ Text: "one" })}\n\n`);
      // The connection breaks in the middle of the answer.
      setTimeout(() => res.destroy(), 10);
    } else {
      res.write(`id: 2\nevent: text\ndata: ${JSON.stringify({ Text: `after-${after}` })}\n\n`);
      res.write(`id: 3\nevent: turn_finished\ndata: ${JSON.stringify({ TurnFinished: "Done" })}\n\n`);
    }
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  t.after(() => {
    for (const s of live) s.destroy();
    srv.close();
  });
  const client = new LSCodeClient({ baseUrl: `http://127.0.0.1:${srv.address().port}` });

  const got = [];
  for await (const ev of client.streamEvents("s1", { reconnect: true, retryMs: 5 })) {
    got.push(ev.event === "text" ? ev.data.Text : ev.event);
    if (ev.event === "turn_finished") break;
  }
  // Broken off after event 1, refused, answered 503, then carried on after event 1: nothing twice, nothing lost.
  assert.deepEqual(got, ["one", "after-1", "turn_finished"]);
  assert.equal(hits, 4);
  // The caller stopped reading: the connection is closed, not left open on the server.
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(live.size, 0, "the connection of a stream that was stopped is closed");

  // A session that is gone is not asked for again and again.
  const before = hits;
  const gone = new LSCodeClient({ baseUrl: `http://127.0.0.1:${srv.address().port}` });
  await assert.rejects(async () => {
    for await (const _ of gone.streamEvents("nope", { reconnect: true, retryMs: 5 })) void _;
  }, (err) => err.status === 404);
  assert.equal(hits, before);

  // A server that never comes back is given up on after the tries allowed.
  const dead = new LSCodeClient({ baseUrl: "http://127.0.0.1:9" });
  const began = Date.now();
  await assert.rejects(async () => {
    for await (const _ of dead.streamEvents("s1", { reconnect: true, retryMs: 5, maxReconnects: 3 })) void _;
  });
  assert.ok(Date.now() - began < 5000);
});

test("collectTurn hands back a question nobody answers, uses the API's words, and stops the turn it gives up on", async (t) => {
  const posts = [];
  const live = new Set();
  let script = [];
  const srv = http.createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    if (req.method === "GET" && url.pathname === "/v1/sessions/s1/events") {
      res.writeHead(200, { "Content-Type": "text/event-stream" });
      res.write("id: 0\n: live\n\n");
      live.add(res);
      req.on("close", () => live.delete(res));
      return;
    }
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      posts.push(`${url.pathname.split("/").pop()}:${body}`);
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ ok: true, status: "done", answer: "the rest", errors: [], session_id: "s1" }));
      if (url.pathname.endsWith("/messages")) {
        setTimeout(() => {
          let n = 1;
          for (const [event, data] of script) for (const s of live) s.write(`id: ${n++}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
        }, 10);
      }
    });
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  t.after(() => {
    for (const s of live) s.destroy();
    srv.close();
  });
  const client = new LSCodeClient({ baseUrl: `http://127.0.0.1:${srv.address().port}` });

  // The turn asks for a yes and nobody is set to give it. It used to wait for ever.
  script = [["permission_needed", { PermissionNeeded: { id: 7, summary: "Run rm -rf build", detail: null, access: "Shell", call: null, guarded: false } }]];
  const asked = await client.collectTurn("s1", "clean up");
  assert.equal(asked.status, "needs_input");
  assert.deepEqual([asked.pending.kind, asked.pending.id, asked.pending.summary], ["permission", 7, "Run rm -rf build"]);
  // Answered, and the rest waited for.
  await client.respondPermission("s1", 7, "once");
  const rest = await client.waitTurn("s1", 30);
  assert.equal(rest.answer, "the rest");
  assert.ok(posts.some((p) => p.startsWith("wait:") && p.includes('"timeout_secs":30')));

  // With a handler it is answered as before.
  script = [
    ["question", { Question: { id: 8, question: "Which?", options: ["a", "b"] } }],
    ["text", { Text: "took a" }],
    ["turn_finished", { TurnFinished: "BudgetReached" }],
  ];
  const seen = [];
  const answered = await client.collectTurn("s1", "pick", { onQuestion: (q) => (seen.push(q.options.join("|")), "a") });
  assert.deepEqual(seen, ["a|b"]);
  assert.equal(answered.status, "budget_reached", "the same word the HTTP API uses");
  assert.equal(answered.answer, "took a");
  assert.ok(posts.some((p) => p.startsWith("permissions:") && p.includes('"answer":"a"')));

  // The caller gives up on a turn: it is stopped on the server too.
  script = [["text", { Text: "working..." }]];
  const ctrl = new AbortController();
  setTimeout(() => ctrl.abort(), 60);
  await assert.rejects(() => client.collectTurn("s1", "long job", { signal: ctrl.signal }));
  await new Promise((r) => setTimeout(r, 50));
  assert.ok(posts.some((p) => p.startsWith("cancel:")), `the turn is cancelled: ${posts.join(" ")}`);
});
