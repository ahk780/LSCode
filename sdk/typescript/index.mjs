/**
 * Zero-dependency JavaScript / TypeScript SDK for LS Code (`lscode serve`).
 * Works natively in Node 18+, Bun, Deno, and browsers with zero runtime dependencies.
 * For Node.js process embedding (`createServer`, `connectOrSpawn`, `signWebhookBody`),
 * import from `@lessstrict/lscode-sdk/server`.
 */

export class LSCodeApiError extends Error {
  /**
   * @param {number} status
   * @param {string} message
   * @param {unknown} body
   */
  constructor(status, message, body) {
    super(message);
    this.name = "LSCodeApiError";
    this.status = status;
    this.body = body;
  }
}

export class LSCodeClient {
  /**
   * @param {{ baseUrl?: string, token?: string, fetch?: typeof fetch, timeoutMs?: number }} [options]
   */
  constructor(options = {}) {
    this.baseUrl = (options.baseUrl || "http://127.0.0.1:4096").replace(/\/+$/, "");
    this.token = options.token || "";
    this.timeoutMs = options.timeoutMs ?? 60_000;
    this._fetch = options.fetch || globalThis.fetch;
    if (typeof this._fetch !== "function") {
      throw new Error("Global fetch() is unavailable; pass a custom fetch implementation.");
    }
  }

  /**
   * @param {Record<string, string>} [extra]
   */
  _headers(extra = {}) {
    const h = { "Content-Type": "application/json", ...extra };
    if (this.token) {
      h["Authorization"] = `Bearer ${this.token}`;
    }
    return h;
  }

  /**
   * @param {string} method
   * @param {string} path
   * @param {unknown} [body]
   * @param {{ signal?: AbortSignal, timeoutMs?: number }} [opts]
   */
  async _request(method, path, body, opts = {}) {
    const url = `${this.baseUrl}${path}`;
    const timeoutMs = opts.timeoutMs ?? this.timeoutMs;
    let signal = opts.signal;
    let timeoutCtrl = null;
    let timer = null;
    if (!signal && timeoutMs > 0 && typeof AbortController !== "undefined") {
      timeoutCtrl = new AbortController();
      timer = setTimeout(() => timeoutCtrl.abort(new Error(`Request timed out after ${timeoutMs}ms`)), timeoutMs);
      signal = timeoutCtrl.signal;
    }
    try {
      const res = await this._fetch(url, {
        method,
        headers: this._headers(),
        body: body !== undefined ? JSON.stringify(body) : undefined,
        signal,
      });
      const text = await res.text();
      let parsed = null;
      try {
        parsed = text ? JSON.parse(text) : null;
      } catch {
        parsed = text;
      }
      if (!res.ok) {
        const msg = (parsed && typeof parsed === "object" && "error" in parsed && parsed.error) || `HTTP ${res.status}`;
        throw new LSCodeApiError(res.status, String(msg), parsed);
      }
      return parsed;
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  // ---- Health & Discovery ----

  health() {
    return this._request("GET", "/v1/health");
  }

  openapi() {
    return this._request("GET", "/v1/openapi.json");
  }

  // ---- Models, Config & Permission Rules ----

  listModels() {
    return this._request("GET", "/v1/models");
  }

  getConfig() {
    return this._request("GET", "/v1/config");
  }

  updateConfig(patch) {
    return this._request("PATCH", "/v1/config", patch);
  }

  listRules(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/rules${qs}`);
  }

  addRule(rule) {
    return this._request("POST", "/v1/rules", rule);
  }

  removeRule(index) {
    return this._request("DELETE", `/v1/rules/${encodeURIComponent(String(index))}`);
  }

  // ---- Sessions ----

  listSessions() {
    return this._request("GET", "/v1/sessions");
  }

  createSession(opts = {}) {
    return this._request("POST", "/v1/sessions", opts);
  }

  getSession(sessionId) {
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}`);
  }

  updateSession(sessionId, patch) {
    return this._request("PATCH", `/v1/sessions/${encodeURIComponent(sessionId)}`, patch);
  }

  closeSession(sessionId) {
    return this._request("DELETE", `/v1/sessions/${encodeURIComponent(sessionId)}`);
  }

  getSessionMessages(sessionId) {
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}/messages`);
  }

  getSessionDiff(sessionId, staged = false) {
    const qs = staged ? "?staged=true" : "";
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}/diff${qs}`);
  }

  getSessionCheckpoints(sessionId) {
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}/checkpoints`);
  }

  rewindSession(sessionId, checkpoint) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/rewind`, { checkpoint });
  }

  undoSession(sessionId, steps = 1) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/undo`, { steps });
  }

  redoSession(sessionId) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/redo`, {});
  }

  compactSession(sessionId, focus = "") {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/compact`, { focus });
  }

  searchSessions(opts) {
    return this._request("POST", "/v1/sessions/search", opts);
  }

  getSessionExcerpt(sessionId, opts = {}) {
    const params = new URLSearchParams();
    if (opts.query) params.set("query", opts.query);
    if (opts.maxChars) params.set("max_chars", String(opts.maxChars));
    const qs = params.toString() ? `?${params.toString()}` : "";
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}/excerpt${qs}`);
  }

  sendMessage(sessionId, content) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/messages`, {
      content,
      wait: false,
    });
  }

  sendAndWait(sessionId, content, timeoutSecs = 300) {
    return this._request(
      "POST",
      `/v1/sessions/${encodeURIComponent(sessionId)}/messages`,
      { content, wait: true, timeout_secs: timeoutSecs },
      { timeoutMs: (timeoutSecs + 15) * 1000 },
    );
  }

  respondPermission(sessionId, id, decision) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/permissions`, {
      id,
      decision,
    });
  }

  answerQuestion(sessionId, id, answer) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/permissions`, {
      id,
      answer,
    });
  }

  cancelSession(sessionId) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/cancel`, {});
  }

  /**
   * Streams live agent events for `sessionId` over Server-Sent Events (SSE),
   * supporting gapless `Last-Event-ID` / `?after=` replay and optional automatic reconnect.
   */
  async *streamEvents(sessionId, opts = {}) {
    let lastId = opts.lastEventId !== undefined ? String(opts.lastEventId) : (opts.after !== undefined ? String(opts.after) : "");
    const reconnect = opts.reconnect === true;
    const maxReconnects = opts.maxReconnects ?? 5;
    const retryMs = opts.retryMs ?? 1_500;
    let attempts = 0;

    while (true) {
      const headers = {};
      if (this.token) headers["Authorization"] = `Bearer ${this.token}`;
      if (lastId) headers["Last-Event-ID"] = lastId;
      const qs = lastId ? `?after=${encodeURIComponent(lastId)}` : "";
      const res = await this._fetch(
        `${this.baseUrl}/v1/sessions/${encodeURIComponent(sessionId)}/events${qs}`,
        { method: "GET", headers, signal: opts.signal },
      );
      if (!res.ok || !res.body) {
        throw new LSCodeApiError(res.status, `Failed to open SSE stream (HTTP ${res.status})`, null);
      }
      attempts = 0;
      const reader = res.body.getReader();
      const decoder = new TextDecoder("utf-8");
      let buf = "";
      let streamClosedNormally = false;
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) {
            streamClosedNormally = true;
            break;
          }
          buf += decoder.decode(value, { stream: true });
          let idx;
          while ((idx = buf.indexOf("\n\n")) !== -1) {
            const frame = buf.slice(0, idx);
            buf = buf.slice(idx + 2);
            let id = "";
            let event = "message";
            const dataLines = [];
            for (const line of frame.split(/\r?\n/)) {
              if (!line || line.startsWith(":")) continue;
              if (line.startsWith("id:")) id = line.slice(3).trim();
              else if (line.startsWith("event:")) event = line.slice(6).trim();
              else if (line.startsWith("data:")) dataLines.push(line.slice(5).trim());
            }
            if (id && id !== "0") lastId = id;
            if (dataLines.length > 0) {
              const raw = dataLines.join("\n");
              let data = raw;
              try {
                data = JSON.parse(raw);
              } catch {
                // keep raw string
              }
              yield { id, event, data };
            }
          }
        }
      } catch (err) {
        if (opts.signal?.aborted || !reconnect || attempts >= maxReconnects) {
          throw err;
        }
      } finally {
        reader.releaseLock();
      }
      if (!reconnect || opts.signal?.aborted || (streamClosedNormally && attempts >= maxReconnects)) {
        break;
      }
      attempts += 1;
      await new Promise((r) => setTimeout(r, retryMs));
    }
  }

  /**
   * High-level turn runner: opens SSE first, sends the prompt, invokes optional `onEvent` /
   * `onPermission` / `onQuestion` callbacks, and resolves with `{ status, answer, errors, events }`.
   */
  async collectTurn(sessionId, content, opts = {}) {
    const ctrl = new AbortController();
    const onAbort = () => ctrl.abort();
    if (opts.signal) opts.signal.addEventListener("abort", onAbort, { once: true });

    let answer = "";
    let clearOnNextText = false;
    const errors = [];
    const events = [];
    let status = "failed";

    const streamPromise = (async () => {
      for await (const ev of this.streamEvents(sessionId, { signal: ctrl.signal, after: opts.after })) {
        events.push(ev);
        if (opts.onEvent) await opts.onEvent(ev);
        if (ev.event === "text" && ev.data && typeof ev.data.Text === "string") {
          if (clearOnNextText) {
            answer = "";
            clearOnNextText = false;
          }
          answer += ev.data.Text;
        } else if (ev.event === "tool_started" && ev.data && ev.data.ToolStarted) {
          const tid = String(ev.data.ToolStarted.id || "");
          if (tid.startsWith("verify-")) clearOnNextText = true;
          else {
            answer = "";
            clearOnNextText = false;
          }
        } else if (ev.event === "permission_needed" && opts.onPermission && ev.data?.PermissionNeeded) {
          const decision = await opts.onPermission(ev.data.PermissionNeeded);
          await this.respondPermission(sessionId, ev.data.PermissionNeeded.id, decision);
        } else if (ev.event === "question" && opts.onQuestion && ev.data?.Question) {
          const ans = await opts.onQuestion(ev.data.Question);
          await this.answerQuestion(sessionId, ev.data.Question.id, ans);
        } else if (ev.event === "error" && ev.data && typeof ev.data.Error === "string") {
          errors.push(ev.data.Error);
        } else if (ev.event === "turn_finished") {
          const rawEnd = ev.data?.TurnFinished;
          status = typeof rawEnd === "string" ? rawEnd.toLowerCase() : "done";
          ctrl.abort();
          break;
        }
      }
    })();

    try {
      await this.sendMessage(sessionId, content);
      await streamPromise;
    } catch (err) {
      if (!ctrl.signal.aborted || opts.signal?.aborted) throw err;
    } finally {
      if (opts.signal) opts.signal.removeEventListener("abort", onAbort);
    }
    return { status, answer: answer.trim(), errors, events };
  }

  // ---- Schedules (Cron, Retries, Delivery & Chaining) ----

  listSchedules() {
    return this._request("GET", "/v1/schedules");
  }

  createSchedule(spec) {
    return this._request("POST", "/v1/schedules", spec);
  }

  toggleSchedule(id, enabled) {
    return this._request("PATCH", `/v1/schedules/${encodeURIComponent(id)}`, { enabled });
  }

  deleteSchedule(id) {
    return this._request("DELETE", `/v1/schedules/${encodeURIComponent(id)}`);
  }

  runSchedule(id) {
    return this._request("POST", `/v1/schedules/${encodeURIComponent(id)}/run`, {});
  }

  // ---- BM25 Indexed Memory ----

  listMemory(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/memory${qs}`);
  }

  addMemory({ fact, scope = "project", tags = [], importance = 3, cwd }) {
    return this._request("POST", "/v1/memory", { action: "add", fact, scope, tags, importance, cwd });
  }

  updateMemory({ old_text, fact, scope = "project", tags = [], importance = 3, cwd }) {
    return this._request("POST", "/v1/memory", { action: "replace", old_text, fact, scope, tags, importance, cwd });
  }

  forgetMemory({ fact, scope = "project", cwd }) {
    return this._request("POST", "/v1/memory", { action: "forget", fact, scope, cwd });
  }

  searchMemory({ query, scope, tag, limit = 10, cwd }) {
    return this._request("POST", "/v1/memory/search", { query, scope, tag, limit, cwd });
  }

  reindexMemory(cwd) {
    return this._request("POST", "/v1/memory", { action: "reindex", cwd });
  }

  // ---- Skills & Autonomous Maintenance ----

  listSkills(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/skills${qs}`);
  }

  auditSkills(cwd) {
    return this._request("POST", "/v1/skills/audit", { cwd });
  }

  consolidateSkills(keep, merge, cwd) {
    return this._request("POST", "/v1/skills/consolidate", { keep, merge, cwd });
  }

  pruneSkills(cwd) {
    return this._request("POST", "/v1/skills/prune", { cwd });
  }

  listSkillSnapshots(name) {
    const qs = name ? `?name=${encodeURIComponent(name)}` : "";
    return this._request("GET", `/v1/skills/snapshots${qs}`);
  }

  rollbackSkill(name, snapshotId, cwd) {
    return this._request("POST", "/v1/skills/rollback", { name, snapshot_id: snapshotId, cwd });
  }

  listSkillProposals(includeResolved = false) {
    const qs = includeResolved ? "?all=true" : "";
    return this._request("GET", `/v1/skills/proposals${qs}`);
  }

  approveSkillProposal(id, cwd) {
    return this._request("POST", `/v1/skills/proposals/${encodeURIComponent(id)}`, { action: "approve", cwd });
  }

  dismissSkillProposal(id) {
    return this._request("POST", `/v1/skills/proposals/${encodeURIComponent(id)}`, { action: "dismiss" });
  }

  // ---- Plugins ----

  listPlugins(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/plugins${qs}`);
  }

  createPlugin({ id, scope = "personal", description = "", cwd }) {
    return this._request("POST", "/v1/plugins", { id, scope, description, cwd });
  }

  installPlugin({ folder, scope = "personal", cwd }) {
    return this._request("POST", "/v1/plugins", { folder, scope, cwd });
  }

  removePlugin(id, cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("DELETE", `/v1/plugins/${encodeURIComponent(id)}${qs}`);
  }

  testPlugin(id, cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("POST", `/v1/plugins/${encodeURIComponent(id)}/test${qs}`, {});
  }

  togglePlugin(id, enabled) {
    return this._request("POST", `/v1/plugins/${encodeURIComponent(id)}/toggle`, { enabled });
  }

  trustPlugin(id, trusted, cwd) {
    return this._request("POST", `/v1/plugins/${encodeURIComponent(id)}/trust`, { trusted, cwd });
  }

  // ---- Webhook & Scheduled Workflows ----

  listWorkflows() {
    return this._request("GET", "/v1/workflows");
  }

  createWorkflow(spec) {
    return this._request("POST", "/v1/workflows", spec);
  }

  toggleWorkflow(idOrSlug, enabled) {
    return this._request("POST", `/v1/workflows/${encodeURIComponent(idOrSlug)}/toggle`, { enabled });
  }

  triggerWorkflow(idOrSlug, opts = {}) {
    return this._request("POST", `/v1/workflows/${encodeURIComponent(idOrSlug)}/trigger`, opts);
  }

  rotateWorkflowSecret(idOrSlug, secret) {
    return this._request("POST", `/v1/workflows/${encodeURIComponent(idOrSlug)}/rotate-secret`, secret ? { secret } : {});
  }

  deleteWorkflow(idOrSlug) {
    return this._request("DELETE", `/v1/workflows/${encodeURIComponent(idOrSlug)}`);
  }

  // ---- JSON-RPC 2.0 (Single & Batch) ----

  async rpc(method, params = {}, id = Date.now()) {
    const res = await this._request("POST", "/v1/rpc", {
      jsonrpc: "2.0",
      id,
      method,
      params,
    });
    if (res && res.error) {
      throw new LSCodeApiError(500, res.error.message || "JSON-RPC error", res.error);
    }
    return res ? res.result : null;
  }

  /**
   * Sends a JSON-RPC 2.0 batch request array and returns the raw array of JSON-RPC responses.
   * @param {Array<{ method: string, params?: Record<string, unknown>, id?: number | string }>} calls
   */
  rpcBatch(calls) {
    const payload = calls.map((c, idx) => ({
      jsonrpc: "2.0",
      id: c.id !== undefined ? c.id : idx + 1,
      method: c.method,
      params: c.params || {},
    }));
    return this._request("POST", "/v1/rpc", payload);
  }
}

export default LSCodeClient;
