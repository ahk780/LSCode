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

  /**
   * Sends a message and resolves when its turn is over, or when the session needs something:
   * `status: "needs_input"` with the open question in `pending`. Answer it with
   * `respondPermission` / `answerQuestion`, then call `waitTurn` for the rest.
   * `opts.onQuestion: "wait"` keeps waiting instead, for when somebody else answers.
   */
  sendAndWait(sessionId, content, timeoutSecs = 300, opts = {}) {
    const body = { content, wait: true, timeout_secs: timeoutSecs };
    if (opts.onQuestion) body.on_question = opts.onQuestion;
    return this._request(
      "POST",
      `/v1/sessions/${encodeURIComponent(sessionId)}/messages`,
      body,
      { timeoutMs: (timeoutSecs + 15) * 1000, signal: opts.signal },
    );
  }

  /**
   * Waits for the turn that is under way: after answering a question `sendAndWait` returned
   * with, or after `sendMessage`. Resolves like `sendAndWait`; `status: "idle"` when nothing runs.
   */
  waitTurn(sessionId, timeoutSecs = 300, opts = {}) {
    const body = { timeout_secs: timeoutSecs };
    if (opts.onQuestion) body.on_question = opts.onQuestion;
    return this._request(
      "POST",
      `/v1/sessions/${encodeURIComponent(sessionId)}/wait`,
      body,
      { timeoutMs: (timeoutSecs + 15) * 1000, signal: opts.signal },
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
    // Tries in a row that brought nothing. Anything the server sends sets it back to none, so a
    // long-lived stream may reconnect any number of times, and a server that is gone is given up
    // on after `maxReconnects` tries.
    let failures = 0;
    const pause = () =>
      new Promise((resolve) => {
        const ms = Math.min(retryMs * 2 ** Math.max(failures - 1, 0), 30_000);
        const timer = setTimeout(resolve, ms);
        opts.signal?.addEventListener(
          "abort",
          () => {
            clearTimeout(timer);
            resolve();
          },
          { once: true },
        );
      });

    while (true) {
      const headers = {};
      if (this.token) headers["Authorization"] = `Bearer ${this.token}`;
      if (lastId && lastId !== "live") headers["Last-Event-ID"] = lastId;
      const qs = lastId ? `?after=${encodeURIComponent(lastId)}` : "";
      let res;
      try {
        res = await this._fetch(
          `${this.baseUrl}/v1/sessions/${encodeURIComponent(sessionId)}/events${qs}`,
          { method: "GET", headers, signal: opts.signal },
        );
      } catch (err) {
        // The server cannot be reached. With `reconnect` this is the very case to try again in:
        // it used to end the stream at once, so a restart of the server was never ridden out.
        if (opts.signal?.aborted || !reconnect || failures >= maxReconnects) throw err;
        failures += 1;
        await pause();
        continue;
      }
      if (!res.ok || !res.body) {
        try {
          await res.body?.cancel();
        } catch {
          // nothing to release
        }
        // A session that is gone, or a token that is wrong, stays so however often it is asked.
        if (reconnect && res.status >= 500 && failures < maxReconnects && !opts.signal?.aborted) {
          failures += 1;
          await pause();
          continue;
        }
        throw new LSCodeApiError(res.status, `Failed to open SSE stream (HTTP ${res.status})`, null);
      }
      if (opts.onOpen) opts.onOpen(res);
      const reader = res.body.getReader();
      const decoder = new TextDecoder("utf-8");
      let buf = "";
      let failed = null;
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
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
            failures = 0;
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
        failed = err;
      } finally {
        // Also when the caller stops reading before the end: the connection is closed. It was
        // only let go of, and stayed open on the server for as long as the session lived.
        try {
          await reader.cancel();
        } catch {
          // already closed
        }
        try {
          reader.releaseLock();
        } catch {
          // already released
        }
      }
      if (opts.signal?.aborted || !reconnect || failures >= maxReconnects) {
        if (failed) throw failed;
        break;
      }
      failures += 1;
      await pause();
    }
  }

  /**
   * High-level turn runner: opens SSE first, sends the prompt, invokes optional `onEvent` /
   * `onPermission` / `onQuestion` callbacks, and resolves with `{ status, answer, errors, events }`.
   */
  async collectTurn(sessionId, content, opts = {}) {
    const ctrl = new AbortController();
    let finished = false;
    let sent = false;
    // The caller gives up: the turn is stopped too. Only the reading stopped before, and the
    // turn went on working (and spending) on the server with nobody waiting for it.
    const onAbort = () => {
      ctrl.abort();
      if (sent && !finished) this.cancelSession(sessionId).catch(() => {});
    };
    if (opts.signal) {
      if (opts.signal.aborted) throw opts.signal.reason ?? new Error("Aborted");
      opts.signal.addEventListener("abort", onAbort, { once: true });
    }

    let answer = "";
    let clearOnNextText = false;
    const errors = [];
    const events = [];
    let status = "failed";
    let pending = null;
    // The same words the HTTP API uses ("budget_reached", not "budgetreached").
    const ENDS = { Done: "done", Cancelled: "cancelled", BudgetReached: "budget_reached", Failed: "failed" };
    // A question nobody is set to answer ends the wait with `status: "needs_input"`, unless
    // `unanswered: "wait"` says somebody else will answer it. It used to wait for ever.
    const handBack = (kind, payload) => {
      if (opts.unanswered === "wait") return false;
      status = "needs_input";
      pending = { kind, ...payload };
      finished = true;
      ctrl.abort();
      return true;
    };

    // Default to `after: "live"` so subsequent turns on the same session never replay and resolve
    // with the previous turn's `text` and `turn_finished` events. Await `onOpen` so the server
    // attaches the SSE subscriber before `sendMessage` submits the prompt.
    const cursor = opts.after !== undefined ? opts.after : "live";
    let resolveOpen;
    let isOpen = false;
    const opened = new Promise((r) => {
      resolveOpen = () => {
        if (!isOpen) {
          isOpen = true;
          r();
        }
      };
    });

    const streamPromise = (async () => {
      for await (const ev of this.streamEvents(sessionId, {
        signal: ctrl.signal,
        after: cursor,
        onOpen: resolveOpen,
      })) {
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
        } else if (ev.event === "permission_needed" && ev.data?.PermissionNeeded) {
          if (opts.onPermission) {
            const decision = await opts.onPermission(ev.data.PermissionNeeded);
            await this.respondPermission(sessionId, ev.data.PermissionNeeded.id, decision);
          } else if (handBack("permission", ev.data.PermissionNeeded)) {
            break;
          }
        } else if (ev.event === "question" && ev.data?.Question) {
          if (opts.onQuestion) {
            const ans = await opts.onQuestion(ev.data.Question);
            await this.answerQuestion(sessionId, ev.data.Question.id, ans);
          } else if (handBack("question", ev.data.Question)) {
            break;
          }
        } else if (ev.event === "goal_review" && ev.data?.GoalReview) {
          if (handBack("goal_review", ev.data.GoalReview)) break;
        } else if (ev.event === "error" && ev.data && typeof ev.data.Error === "string") {
          errors.push(ev.data.Error);
        } else if (ev.event === "turn_finished") {
          const rawEnd = ev.data?.TurnFinished;
          status = typeof rawEnd === "string" ? (ENDS[rawEnd] ?? rawEnd.toLowerCase()) : "done";
          finished = true;
          ctrl.abort();
          break;
        }
      }
    })();

    try {
      await Promise.race([opened, streamPromise]);
      if (!isOpen) {
        // Stream ended cleanly before delivering response headers (unexpected); avoid hanging.
        throw new Error("SSE stream closed before opening.");
      }
      await this.sendMessage(sessionId, content);
      sent = true;
      // Given up on while the message was on its way.
      if (opts.signal?.aborted) this.cancelSession(sessionId).catch(() => {});
      await streamPromise;
    } catch (err) {
      ctrl.abort();
      await streamPromise.catch(() => {});
      if (!finished) throw err;
    } finally {
      if (opts.signal) opts.signal.removeEventListener("abort", onAbort);
    }
    // The stream was closed under the turn (the session was closed, or the server stopped).
    if (!finished) throw new Error("The event stream ended before the turn did.");
    const result = { status, answer: answer.trim(), errors, events };
    if (pending) result.pending = pending;
    return result;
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
