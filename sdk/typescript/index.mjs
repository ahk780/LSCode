/**
 * Zero-dependency JavaScript / TypeScript SDK for LS Code (`lscode serve`).
 * Works natively in Node 18+, Bun, Deno, and browsers with zero runtime dependencies.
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
   * @param {{ baseUrl?: string, token?: string, fetch?: typeof fetch }} [options]
   */
  constructor(options = {}) {
    this.baseUrl = (options.baseUrl || "http://127.0.0.1:4096").replace(/\/+$/, "");
    this.token = options.token || "";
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
   */
  async _request(method, path, body) {
    const url = `${this.baseUrl}${path}`;
    const res = await this._fetch(url, {
      method,
      headers: this._headers(),
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await res.text();
    let parsed = null;
    try {
      parsed = text ? JSON.parse(text) : null;
    } catch {
      parsed = text;
    }
    if (!res.ok) {
      const msg = (parsed && typeof parsed === "object" && parsed.error) || `HTTP ${res.status}`;
      throw new LSCodeApiError(res.status, String(msg), parsed);
    }
    return parsed;
  }

  // ---- Health & Discovery ----

  health() {
    return this._request("GET", "/v1/health");
  }

  openapi() {
    return this._request("GET", "/v1/openapi.json");
  }

  // ---- Sessions ----

  listSessions() {
    return this._request("GET", "/v1/sessions");
  }

  /**
   * @param {{ cwd?: string, model?: string, mode?: "ask"|"auto-edit"|"full"|"plan", effort?: string }} [opts]
   */
  createSession(opts = {}) {
    return this._request("POST", "/v1/sessions", opts);
  }

  getSession(sessionId) {
    return this._request("GET", `/v1/sessions/${encodeURIComponent(sessionId)}`);
  }

  closeSession(sessionId) {
    return this._request("DELETE", `/v1/sessions/${encodeURIComponent(sessionId)}`);
  }

  /**
   * Send a message asynchronously (listen via `streamEvents`).
   */
  sendMessage(sessionId, content) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/messages`, {
      content,
      wait: false,
    });
  }

  /**
   * Send a message and wait until the turn finishes.
   */
  sendAndWait(sessionId, content, timeoutSecs = 300) {
    return this._request("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/messages`, {
      content,
      wait: true,
      timeout_secs: timeoutSecs,
    });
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
   * Streams live agent events for `sessionId` over Server-Sent Events (SSE).
   * @param {string} sessionId
   * @param {{ signal?: AbortSignal }} [opts]
   * @returns {AsyncGenerator<{ id: string, event: string, data: any }>}
   */
  async *streamEvents(sessionId, opts = {}) {
    const headers = {};
    if (this.token) headers["Authorization"] = `Bearer ${this.token}`;
    const res = await this._fetch(
      `${this.baseUrl}/v1/sessions/${encodeURIComponent(sessionId)}/events`,
      { method: "GET", headers, signal: opts.signal },
    );
    if (!res.ok || !res.body) {
      throw new LSCodeApiError(res.status, `Failed to open SSE stream (HTTP ${res.status})`, null);
    }
    const reader = res.body.getReader();
    const decoder = new TextDecoder("utf-8");
    let buf = "";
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
    } finally {
      reader.releaseLock();
    }
  }

  // ---- BM25 Indexed Memory ----

  listMemory(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/memory${qs}`);
  }

  addMemory({ fact, scope = "project", tags = [], importance = 3, cwd }) {
    return this._request("POST", "/v1/memory", {
      action: "add",
      fact,
      scope,
      tags,
      importance,
      cwd,
    });
  }

  searchMemory({ query, scope, tag, limit = 10, cwd }) {
    return this._request("POST", "/v1/memory/search", { query, scope, tag, limit, cwd });
  }

  reindexMemory(cwd) {
    return this._request("POST", "/v1/memory", { action: "reindex", cwd });
  }

  // ---- Skills & Self-Improvement ----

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

  // ---- Plugins ----

  listPlugins(cwd) {
    const qs = cwd ? `?cwd=${encodeURIComponent(cwd)}` : "";
    return this._request("GET", `/v1/plugins${qs}`);
  }

  togglePlugin(id, enabled) {
    return this._request("POST", `/v1/plugins/${encodeURIComponent(id)}/toggle`, { enabled });
  }

  trustPlugin(id, trusted, cwd) {
    return this._request("POST", `/v1/plugins/${encodeURIComponent(id)}/trust`, { trusted, cwd });
  }

  // ---- Webhook Workflows ----

  listWorkflows() {
    return this._request("GET", "/v1/workflows");
  }

  createWorkflow(spec) {
    return this._request("POST", "/v1/workflows", spec);
  }

  deleteWorkflow(idOrSlug) {
    return this._request("DELETE", `/v1/workflows/${encodeURIComponent(idOrSlug)}`);
  }

  // ---- JSON-RPC 2.0 ----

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
}

export default LSCodeClient;
