/**
 * Embeddable process lifecycle manager for LS Code (`lscode serve --print-json`).
 * Zero runtime dependencies — uses only Node.js built-ins (`node:child_process`, `node:crypto`).
 */

import { spawn } from "node:child_process";
import { createHmac } from "node:crypto";
import { LSCodeClient } from "./index.mjs";

/**
 * Computes the `sha256=<hex>` header value for `X-LSCode-Signature-256` / `X-Hub-Signature-256`.
 * @param {string} secret
 * @param {string | Uint8Array | Buffer} body
 * @returns {string}
 */
export function signWebhookBody(secret, body) {
  const mac = createHmac("sha256", secret).update(body).digest("hex");
  return `sha256=${mac}`;
}

/**
 * Spawns a managed `lscode serve` process bound to an ephemeral (or explicit) port,
 * waits for its JSON readiness handshake, and returns a live `LSCodeClient` + `close()`.
 * Supports `await using server = await createServer(...)` (`Symbol.asyncDispose`).
 *
 * @param {{
 *   binary?: string,
 *   host?: string,
 *   port?: number,
 *   cwd?: string,
 *   token?: string,
 *   noAuth?: boolean,
 *   env?: Record<string, string | undefined>,
 *   timeoutMs?: number,
 * }} [options]
 */
export async function createServer(options = {}) {
  const binary = options.binary || process.env.LSCODE_BIN || "lscode";
  const host = options.host || "127.0.0.1";
  const port = options.port !== undefined ? options.port : 0;
  const timeoutMs = options.timeoutMs ?? 15_000;

  const args = ["serve", "--host", host, "--port", String(port), "--print-json"];
  if (options.cwd) args.push("--cwd", options.cwd);
  if (options.noAuth) args.push("--no-auth");
  else if (options.token) args.push("--token", options.token);

  const child = spawn(binary, args, {
    stdio: ["ignore", "pipe", "pipe"],
    env: options.env ? { ...process.env, ...options.env } : process.env,
    windowsHide: true,
  });

  let stderrBuf = "";
  child.stderr.on("data", (chunk) => {
    stderrBuf += chunk.toString("utf8");
    if (stderrBuf.length > 8192) stderrBuf = stderrBuf.slice(-8192);
  });

  const info = await new Promise((resolve, reject) => {
    let stdoutBuf = "";
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      try {
        child.kill();
      } catch {
        // ignore
      }
      reject(new Error(`Timed out waiting for \`${binary} serve\` readiness after ${timeoutMs}ms. stderr: ${stderrBuf.trim()}`));
    }, timeoutMs);

    const onData = (chunk) => {
      if (settled) return;
      stdoutBuf += chunk.toString("utf8");
      let nl;
      while ((nl = stdoutBuf.indexOf("\n")) !== -1) {
        const line = stdoutBuf.slice(0, nl).trim();
        stdoutBuf = stdoutBuf.slice(nl + 1);
        if (!line.startsWith("{")) continue;
        try {
          const parsed = JSON.parse(line);
          if (parsed && parsed.ok && parsed.url) {
            settled = true;
            clearTimeout(timer);
            child.stdout.off("data", onData);
            resolve(parsed);
            return;
          }
        } catch {
          // keep reading
        }
      }
    };

    child.stdout.on("data", onData);
    child.once("error", (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(new Error(`Failed to spawn \`${binary}\`: ${err.message}`));
    });
    child.once("exit", (code, sig) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(new Error(`\`${binary} serve\` exited early (code=${code}, signal=${sig}). stderr: ${stderrBuf.trim()}`));
    });
  });

  const token = typeof info.token === "string" ? info.token : (options.token || "");
  const client = new LSCodeClient({ baseUrl: info.url, token });
  let closed = false;

  async function close() {
    if (closed) return;
    closed = true;
    if (child.exitCode !== null || child.killed) return;
    await new Promise((resolve) => {
      const killTimer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {
          // ignore
        }
        resolve();
      }, 3_000);
      child.once("exit", () => {
        clearTimeout(killTimer);
        resolve();
      });
      try {
        child.kill("SIGTERM");
      } catch {
        clearTimeout(killTimer);
        resolve();
      }
    });
  }

  return {
    url: info.url,
    host: info.host,
    port: info.port,
    token,
    version: info.version || "",
    client,
    process: child,
    close,
    async [Symbol.asyncDispose]() {
      await close();
    },
  };
}

/**
 * Connects to an existing `lscode serve` instance at `baseUrl` if reachable; otherwise spawns
 * a managed local server automatically via `createServer`.
 *
 * @param {{
 *   baseUrl?: string,
 *   token?: string,
 *   binary?: string,
 *   host?: string,
 *   port?: number,
 *   cwd?: string,
 *   noAuth?: boolean,
 *   env?: Record<string, string | undefined>,
 *   timeoutMs?: number,
 * }} [options]
 */
export async function connectOrSpawn(options = {}) {
  if (options.baseUrl) {
    const client = new LSCodeClient({ baseUrl: options.baseUrl, token: options.token || "", timeoutMs: 3_000 });
    try {
      const h = await client.health();
      if (h && h.ok) {
        return {
          url: client.baseUrl,
          token: client.token,
          spawned: false,
          client: new LSCodeClient({ baseUrl: options.baseUrl, token: options.token || "" }),
          async close() {},
          async [Symbol.asyncDispose]() {},
        };
      }
    } catch {
      // Fall through and spawn a managed server.
    }
  }
  const srv = await createServer(options);
  return { ...srv, spawned: true };
}

/** Run a typed Markdown runbook through the local headless process. */
export function runRecipe(name, inputs, options = {}) {
  const args = ["-p", "/run " + name, "--output", "json", "--input-json", JSON.stringify(inputs)];
  if (options.outputSchema) args.push("--output-schema", options.outputSchema);
  if (options.validateOnly) args.push("--validate-only");
  if (options.repairOutput) args.push("--repair-output");
  return new Promise((resolve,reject) => {
    const child = spawn(options.binary || "lscode", args, {cwd: options.cwd, windowsHide: true, stdio: ["ignore","pipe","pipe"]});
    let data = "", err = "";
    child.stdout.setEncoding("utf8").on("data", part => data += part);
    child.stderr.setEncoding("utf8").on("data", part => err += part);
    child.on("error",reject);
    child.on("close", code => {
      if (code) return reject(new Error(data || err));
      try { resolve(JSON.parse(data)); } catch (e) { reject(e); }
    });
  });
}
