"""Zero-dependency Python SDK for LS Code (`lscode serve`).

Uses only the Python standard library (`urllib.request`, `json`, `hmac`, `hashlib`).
Supports REST, streaming Server-Sent Events (SSE), BM25 memory, skills audit/consolidation,
plugins management, HMAC webhook workflows, and JSON-RPC 2.0.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Any, Dict, Iterator, List, Optional


class LSCodeApiError(RuntimeError):
    def __init__(self, status: int, message: str, body: Any = None) -> None:
        super().__init__(f"HTTP {status}: {message}")
        self.status = status
        self.body = body


@dataclass
class SSEEvent:
    id: str
    event: str
    data: Any


class LSCodeClient:
    """Embeddable client for a running `lscode serve` instance."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:4096",
        token: str = "",
        timeout: float = 60.0,
    ) -> None:
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.timeout = timeout

    def _headers(self, extra: Optional[Dict[str, str]] = None) -> Dict[str, str]:
        hdrs: Dict[str, str] = {"Content-Type": "application/json"}
        if self.token:
            hdrs["Authorization"] = f"Bearer {self.token}"
        if extra:
            hdrs.update(extra)
        return hdrs

    def _request(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        timeout: Optional[float] = None,
    ) -> Any:
        url = f"{self.base_url}{path}"
        data = json.dumps(body).encode("utf-8") if body is not None else None
        req = urllib.request.Request(url, data=data, headers=self._headers(), method=method)
        try:
            with urllib.request.urlopen(req, timeout=timeout or self.timeout) as resp:
                raw = resp.read().decode("utf-8")
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as err:
            raw = err.read().decode("utf-8", errors="replace")
            try:
                parsed = json.loads(raw) if raw else None
            except json.JSONDecodeError:
                parsed = raw
            msg = parsed.get("error", raw) if isinstance(parsed, dict) else raw
            raise LSCodeApiError(err.code, str(msg), parsed) from err

    # ---- Health & Discovery ----

    def health(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/health")

    def openapi(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/openapi.json")

    # ---- Sessions ----

    def list_sessions(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/sessions")

    def create_session(
        self,
        cwd: Optional[str] = None,
        model: Optional[str] = None,
        mode: Optional[str] = None,
        effort: Optional[str] = None,
    ) -> Dict[str, Any]:
        payload: Dict[str, Any] = {}
        if cwd:
            payload["cwd"] = cwd
        if model:
            payload["model"] = model
        if mode:
            payload["mode"] = mode
        if effort:
            payload["effort"] = effort
        return self._request("POST", "/v1/sessions", payload)

    def get_session(self, session_id: str) -> Dict[str, Any]:
        return self._request("GET", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}")

    def close_session(self, session_id: str) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}")

    def send_message(self, session_id: str, content: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/messages",
            {"content": content, "wait": False},
        )

    def send_and_wait(
        self,
        session_id: str,
        content: str,
        timeout_secs: int = 300,
    ) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/messages",
            {"content": content, "wait": True, "timeout_secs": timeout_secs},
            timeout=float(timeout_secs + 15),
        )

    def respond_permission(self, session_id: str, perm_id: int, decision: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/permissions",
            {"id": perm_id, "decision": decision},
        )

    def answer_question(self, session_id: str, question_id: int, answer: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/permissions",
            {"id": question_id, "answer": answer},
        )

    def cancel_session(self, session_id: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/cancel",
            {},
        )

    def stream_events(self, session_id: str) -> Iterator[SSEEvent]:
        """Yields live SSEEvent frames from `/v1/sessions/<id>/events`."""
        url = f"{self.base_url}/v1/sessions/{urllib.parse.quote(session_id, safe='')}/events"
        hdrs: Dict[str, str] = {}
        if self.token:
            hdrs["Authorization"] = f"Bearer {self.token}"
        req = urllib.request.Request(url, headers=hdrs, method="GET")
        with urllib.request.urlopen(req, timeout=None) as resp:
            ev_id = ""
            ev_type = "message"
            data_lines: List[str] = []
            for raw_line in resp:
                line = raw_line.decode("utf-8", errors="replace").rstrip("\r\n")
                if not line:
                    if data_lines:
                        joined = "\n".join(data_lines)
                        try:
                            parsed: Any = json.loads(joined)
                        except json.JSONDecodeError:
                            parsed = joined
                        yield SSEEvent(id=ev_id, event=ev_type, data=parsed)
                        ev_id = ""
                        ev_type = "message"
                        data_lines = []
                    continue
                if line.startswith(":"):
                    continue
                if line.startswith("id:"):
                    ev_id = line[3:].strip()
                elif line.startswith("event:"):
                    ev_type = line[6:].strip()
                elif line.startswith("data:"):
                    data_lines.append(line[5:].strip())

    # ---- BM25 Indexed Memory ----

    def list_memory(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("GET", f"/v1/memory{qs}")

    def add_memory(
        self,
        fact: str,
        scope: str = "project",
        tags: Optional[List[str]] = None,
        importance: int = 3,
        cwd: Optional[str] = None,
    ) -> Dict[str, Any]:
        body: Dict[str, Any] = {
            "action": "add",
            "fact": fact,
            "scope": scope,
            "tags": tags or [],
            "importance": importance,
        }
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/memory", body)

    def search_memory(
        self,
        query: str,
        scope: Optional[str] = None,
        tag: Optional[str] = None,
        limit: int = 10,
        cwd: Optional[str] = None,
    ) -> Dict[str, Any]:
        body: Dict[str, Any] = {"query": query, "limit": limit}
        if scope:
            body["scope"] = scope
        if tag:
            body["tag"] = tag
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/memory/search", body)

    # ---- Skills & Self-Improvement ----

    def list_skills(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("GET", f"/v1/skills{qs}")

    def audit_skills(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        return self._request("POST", "/v1/skills/audit", {"cwd": cwd} if cwd else {})

    def consolidate_skills(self, keep: str, merge: str, cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"keep": keep, "merge": merge}
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/skills/consolidate", body)

    # ---- Plugins ----

    def list_plugins(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("GET", f"/v1/plugins{qs}")

    def toggle_plugin(self, plugin_id: str, enabled: bool) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/plugins/{urllib.parse.quote(plugin_id, safe='')}/toggle",
            {"enabled": enabled},
        )

    def trust_plugin(self, plugin_id: str, trusted: bool, cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"trusted": trusted}
        if cwd:
            body["cwd"] = cwd
        return self._request(
            "POST",
            f"/v1/plugins/{urllib.parse.quote(plugin_id, safe='')}/trust",
            body,
        )

    # ---- Webhook Workflows ----

    def list_workflows(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/workflows")

    def create_workflow(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("POST", "/v1/workflows", spec)

    def delete_workflow(self, id_or_slug: str) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/workflows/{urllib.parse.quote(id_or_slug, safe='')}")

    # ---- JSON-RPC 2.0 ----

    def rpc(self, method: str, params: Optional[Dict[str, Any]] = None, req_id: int = 1) -> Any:
        res = self._request(
            "POST",
            "/v1/rpc",
            {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params or {}},
        )
        if isinstance(res, dict) and "error" in res:
            err = res["error"]
            raise LSCodeApiError(500, err.get("message", "JSON-RPC error"), err)
        return res.get("result") if isinstance(res, dict) else res

    @staticmethod
    def sign_webhook_body(secret: str, body: bytes) -> str:
        """Computes the `sha256=<hex>` header value for `X-LSCode-Signature-256`."""
        digest = hmac.new(secret.encode("utf-8"), body, hashlib.sha256).hexdigest()
        return f"sha256={digest}"
