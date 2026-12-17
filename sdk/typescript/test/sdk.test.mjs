import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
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
