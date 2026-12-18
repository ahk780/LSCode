// End-to-end harness: runs the real `lscode` program against a scripted local model, in a throw-away
// project and a throw-away home. No account and no network: the model is an OpenAI-style endpoint on
// 127.0.0.1 that this file serves, and LSCODE_API_URL points at a closed port so nothing can reach the site.
//
// A scenario gives the files to start with, the task, and a script: what the "model" answers on each
// request. A script step is either `{ tools: [{ name, args }] }` (one or more tool calls, sent together) or
// `{ text }` (the final answer), or a function of the request that returns one of those, so a step can
// look at what the previous tools returned.
import http from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";

export const MODEL = "local:e2e";

/** The scripted model. `provider.use(script)` sets the answers for the next run. */
export async function startProvider() {
  const state = { script: [], turn: 0, requests: [], delayMs: 0, usage: true };
  const server = http.createServer((req, res) => {
    if (req.method !== "POST") {
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ data: [{ id: "scripted" }] }));
    }
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", async () => {
      let request;
      try {
        request = JSON.parse(body);
      } catch {
        res.writeHead(400);
        return res.end("bad json");
      }
      const idx = state.turn++;
      state.requests.push({ at: Date.now(), bytes: body.length, request });
      let step = state.script[Math.min(idx, state.script.length - 1)] ?? { text: "done" };
      if (idx >= state.script.length) step = { text: "(script ended)" };
      if (typeof step === "function") step = await step(request, idx, state);
      if (step.status) {
        res.writeHead(step.status, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: step.error ?? "scripted failure" } }));
      }
      if (step.delayMs ?? state.delayMs) await new Promise((r) => setTimeout(r, step.delayMs ?? state.delayMs));
      const chunks = [];
      const base = { id: "scripted", model: "scripted" };
      if (step.tools?.length) {
        const calls = step.tools.map((t, i) => ({ index: i, id: `call_${idx}_${i}`, type: "function", function: { name: t.name, arguments: JSON.stringify(t.args ?? {}) } }));
        if (step.text) chunks.push({ ...base, choices: [{ index: 0, delta: { content: step.text }, finish_reason: null }] });
        chunks.push({ ...base, choices: [{ index: 0, delta: { tool_calls: calls }, finish_reason: "tool_calls" }] });
      } else {
        // The answer in a few pieces, as a real model streams it.
        const text = step.text ?? "";
        const size = Math.max(1, Math.ceil(text.length / 3));
        for (let i = 0; i < text.length || i === 0; i += size) {
          const last = i + size >= text.length;
          chunks.push({ ...base, choices: [{ index: 0, delta: { content: text.slice(i, i + size) }, finish_reason: last ? (step.finish ?? "stop") : null }] });
          if (last) break;
        }
      }
      if (state.usage) chunks[chunks.length - 1].usage = step.usage ?? { prompt_tokens: Math.ceil(body.length / 4), completion_tokens: 12, total_tokens: Math.ceil(body.length / 4) + 12 };
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      for (const c of chunks) res.write(`data: ${JSON.stringify(c)}\n\n`);
      res.end("data: [DONE]\n\n");
    });
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return {
    port: server.address().port,
    state,
    use(script) {
      state.script = script;
      state.turn = 0;
      state.requests = [];
    },
    close: () => new Promise((r) => server.close(r)),
  };
}

/** The text of the tool result with this call id, as the model was given it in a later request. */
export function toolResult(request, callId) {
  const m = request.messages.find((x) => x.role === "tool" && x.tool_call_id === callId);
  if (!m) return null;
  return typeof m.content === "string" ? m.content : (m.content ?? []).map((p) => p.text ?? "").join("");
}

/** Every tool result in the request, oldest first: [{ id, text }]. */
export function toolResults(request) {
  return request.messages
    .filter((x) => x.role === "tool")
    .map((m) => ({ id: m.tool_call_id, text: typeof m.content === "string" ? m.content : (m.content ?? []).map((p) => p.text ?? "").join("") }));
}

/**
 * One run of the program. Returns { code, events, result, stderr, ms, requests, dir, home, read(rel), exists(rel) }.
 * `files` maps a relative path to its content (a string, or a Buffer for bytes as they are).
 */
export async function run(provider, { exe, files = {}, task, script, mode = "full", args = [], env = {}, timeoutMs = 60000, home: keepHome, dir: keepDir, setup }) {
  const root = keepDir ? null : mkdtempSync(path.join(os.tmpdir(), "lscode-e2e-"));
  const dir = keepDir ?? path.join(root, "repo");
  const home = keepHome ?? path.join(root, "home");
  mkdirSync(dir, { recursive: true });
  mkdirSync(home, { recursive: true });
  for (const [rel, content] of Object.entries(files)) {
    const p = path.join(dir, rel);
    mkdirSync(path.dirname(p), { recursive: true });
    writeFileSync(p, content);
  }
  const model = { id: MODEL, name: "Scripted", runtime: "open_ai_local", api_model: "scripted", base_url: `http://127.0.0.1:${provider.port}/v1`, context_length: 128000 };
  writeFileSync(path.join(home, "local_models.json"), JSON.stringify({ catalog: [model], enabled: [MODEL] }));
  if (!existsSync(path.join(home, "settings.json"))) writeFileSync(path.join(home, "settings.json"), JSON.stringify({ model_main: MODEL, sounds_off: true }));
  if (setup) await setup({ dir, home });
  provider.use(script);
  const clean = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("LSCODE_")));
  // A scenario takes a variable away by giving it as null (LSCODE_NO_DEFAULTS: null = a profile as a new user has it).
  const childEnv = { ...clean, LSCODE_HOME: home, LSCODE_NO_DEFAULTS: "1", LSCODE_API_URL: "http://127.0.0.1:9", ...env };
  for (const [k, v] of Object.entries(childEnv)) if (v === null || v === undefined) delete childEnv[k];
  const started = Date.now();
  const child = spawn(exe, ["--model", MODEL, "--mode", mode, "--output", "stream-json", ...args, "-p", task], {
    cwd: dir,
    env: childEnv,
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  let out = "", err = "";
  child.stdout.on("data", (d) => (out += d));
  child.stderr.on("data", (d) => (err += d));
  const code = await new Promise((resolve) => {
    const timer = setTimeout(() => {
      child.kill();
      resolve("timeout");
    }, timeoutMs);
    child.on("exit", (c) => {
      clearTimeout(timer);
      resolve(c);
    });
  });
  const events = [];
  for (const line of out.split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      events.push(JSON.parse(line));
    } catch {
      events.push({ type: "unparsed", line });
    }
  }
  const result = [...events].reverse().find((e) => e.type === "result") ?? null;
  return {
    code,
    events,
    result,
    stderr: err,
    stdout: out,
    ms: Date.now() - started,
    requests: provider.state.requests.map((r) => r.request),
    sizes: provider.state.requests.map((r) => r.bytes),
    times: provider.state.requests.map((r) => r.at),
    dir,
    home,
    read: (rel) => readFileSync(path.join(dir, rel)),
    text: (rel) => readFileSync(path.join(dir, rel), "utf8"),
    exists: (rel) => existsSync(path.join(dir, rel)),
    // A language server the run started can hold the folder for a moment after the program ends.
    cleanup: () => {
      if (!root) return;
      try {
        rmSync(root, { recursive: true, force: true, maxRetries: 12, retryDelay: 250 });
      } catch {
        /* left for the system's temp cleaning */
      }
    },
  };
}

/** A tiny test runner: `test(name, fn)` collects, `finish()` prints the tally and sets the exit code. */
export function suite(label) {
  const filter = process.argv[3] ?? "";
  const results = [];
  const tests = [];
  return {
    test(name, fn) {
      if (!filter || name.includes(filter)) tests.push({ name, fn });
    },
    async finish() {
      for (const t of tests) {
        const started = Date.now();
        try {
          await t.fn();
          results.push({ name: t.name, ok: true });
          console.log(`PASS ${t.name} (${Date.now() - started} ms)`);
        } catch (e) {
          results.push({ name: t.name, ok: false });
          console.log(`FAIL ${t.name}\n     ${String(e?.message ?? e).split("\n").join("\n     ")}`);
        }
      }
      const bad = results.filter((r) => !r.ok).length;
      console.log(`${label}: ${results.length - bad} passed, ${bad} failed`);
      process.exitCode = bad ? 1 : 0;
    },
  };
}

export function check(cond, message) {
  if (!cond) throw new Error(message);
}

export function equal(got, want, message) {
  if (got !== want) throw new Error(`${message}\n  got:  ${JSON.stringify(got)}\n  want: ${JSON.stringify(want)}`);
}
