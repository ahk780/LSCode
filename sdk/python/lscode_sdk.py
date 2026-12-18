"""Zero-dependency Python SDK & embeddable process runner for LS Code (`lscode serve`).

Uses only the Python standard library (`urllib.request`, `subprocess`, `asyncio`, `json`, `hmac`, `hashlib`).
Provides:
- `LSCodeClient` (synchronous client with full REST, SSE `Last-Event-ID` resume, and JSON-RPC 2.0 single & batch)
- `AsyncLSCodeClient` (asyncio client using `asyncio.to_thread` with zero external dependencies)
- `LSCodeServer` & `connect_or_spawn()` (managed `lscode serve --print-json` context manager supporting `with` and `async with`)
"""

from __future__ import annotations

import asyncio
import hashlib
import hmac
import http.client
import json
import os
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Any, AsyncIterator, Callable, Dict, Iterator, List, Optional, Sequence, TypedDict, Union


class LSCodeApiError(RuntimeError):
    def __init__(self, status: int, message: str, body: Any = None) -> None:
        super().__init__(f"HTTP {status}: {message}")
        self.status = status
        self.body = body


class HealthResponse(TypedDict, total=False):
    ok: bool
    service: str
    version: str
    uptime_secs: int
    cwd: str
    active_sessions: int
    plugins_active: int
    workflows_enabled: int


class MemoryHit(TypedDict, total=False):
    scope: str
    number: int
    text: str
    tags: List[str]
    importance: int
    score: float
    access_count: int
    updated_at: int


@dataclass
class SSEEvent:
    id: str
    event: str
    data: Any


class LSCodeClient:
    """Embeddable synchronous client for a running `lscode serve` instance."""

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
        body: Optional[Union[Dict[str, Any], List[Any]]] = None,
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
            try:
                raw = err.read().decode("utf-8", errors="replace")
            finally:
                err.close()
            try:
                parsed = json.loads(raw) if raw else None
            except json.JSONDecodeError:
                parsed = raw
            msg = parsed.get("error", raw) if isinstance(parsed, dict) else raw
            raise LSCodeApiError(err.code, str(msg), parsed) from err

    # ---- Health & Discovery ----

    def health(self) -> HealthResponse:
        return self._request("GET", "/v1/health")

    def openapi(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/openapi.json")

    # ---- Models, Config & Rules ----

    def list_models(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/models")

    def get_config(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/config")

    def update_config(self, patch: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("PATCH", "/v1/config", patch)

    def list_rules(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("GET", f"/v1/rules{qs}")

    def add_rule(self, effect: str, tool: str, pattern: str, note: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"effect": effect, "tool": tool, "pattern": pattern}
        if note:
            body["note"] = note
        return self._request("POST", "/v1/rules", body)

    def remove_rule(self, index: int) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/rules/{index}")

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

    def update_session(self, session_id: str, patch: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("PATCH", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}", patch)

    def close_session(self, session_id: str) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}")

    def get_session_messages(self, session_id: str) -> Dict[str, Any]:
        return self._request("GET", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/messages")

    def get_session_diff(self, session_id: str, staged: bool = False) -> Dict[str, Any]:
        qs = "?staged=true" if staged else ""
        return self._request("GET", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/diff{qs}")

    def get_session_checkpoints(self, session_id: str) -> Dict[str, Any]:
        return self._request("GET", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/checkpoints")

    def rewind_session(self, session_id: str, checkpoint: int) -> Dict[str, Any]:
        return self._request("POST", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/rewind", {"checkpoint": checkpoint})

    def undo_session(self, session_id: str, steps: int = 1) -> Dict[str, Any]:
        return self._request("POST", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/undo", {"steps": steps})

    def redo_session(self, session_id: str) -> Dict[str, Any]:
        return self._request("POST", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/redo", {})

    def compact_session(self, session_id: str, focus: str = "") -> Dict[str, Any]:
        return self._request("POST", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/compact", {"focus": focus})

    def search_sessions(
        self,
        query: str,
        project_only: bool = False,
        role: Optional[str] = None,
        file: Optional[str] = None,
        max_age_days: Optional[int] = None,
        limit: int = 10,
        cwd: Optional[str] = None,
    ) -> Dict[str, Any]:
        body: Dict[str, Any] = {"query": query, "project_only": project_only, "limit": limit}
        if role:
            body["role"] = role
        if file:
            body["file"] = file
        if max_age_days is not None:
            body["max_age_days"] = max_age_days
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/sessions/search", body)

    def get_session_excerpt(self, session_id: str, query: Optional[str] = None, max_chars: int = 10000) -> Dict[str, Any]:
        params: Dict[str, str] = {"max_chars": str(max_chars)}
        if query:
            params["query"] = query
        qs = urllib.parse.urlencode(params)
        return self._request("GET", f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/excerpt?{qs}")

    def send_message(self, session_id: str, content: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/messages",
            {"content": content, "wait": False},
        )

    def send_and_wait(self, session_id: str, content: str, timeout_secs: int = 300, on_question: Optional[str] = None) -> Dict[str, Any]:
        """Sends a message and returns when its turn is over, or when the session needs something.

        `status` is then `"needs_input"` and `pending` holds the open question (`kind` is
        `permission`, `question` or `goal_review`). Answer it with `respond_permission` or
        `answer_question`, then call `wait_turn` for the rest. `on_question="wait"` keeps waiting
        instead, for when somebody else answers.
        """
        body: Dict[str, Any] = {"content": content, "wait": True, "timeout_secs": timeout_secs}
        if on_question:
            body["on_question"] = on_question
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/messages",
            body,
            timeout=float(timeout_secs + 15),
        )

    def wait_turn(self, session_id: str, timeout_secs: int = 300, on_question: Optional[str] = None) -> Dict[str, Any]:
        """Waits for the turn that is under way: after answering a question, or after `send_message`.

        Returns like `send_and_wait`; `status` is `"idle"` when nothing runs.
        """
        body: Dict[str, Any] = {"timeout_secs": timeout_secs}
        if on_question:
            body["on_question"] = on_question
        return self._request(
            "POST",
            f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/wait",
            body,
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

    def stream_events(
        self,
        session_id: str,
        last_event_id: Optional[Union[str, int]] = None,
        after: Optional[Union[str, int]] = None,
        *,
        reconnect: bool = False,
        max_reconnects: int = 5,
        retry_secs: float = 1.5,
        read_timeout: Optional[float] = 60.0,
        stop: Optional[threading.Event] = None,
        _on_open: Optional[Callable[[Any], None]] = None,
    ) -> Iterator[SSEEvent]:
        """Yields live SSEEvent frames from `/v1/sessions/<id>/events` with gapless Last-Event-ID replay.

        `reconnect=True` opens the stream again when it breaks or the server cannot be reached,
        carrying on after the last event received; it gives up after `max_reconnects` tries in a
        row that bring nothing. `read_timeout` is how long the stream may be silent before the
        connection counts as lost (the server sends a sign of life every 15 seconds). Set `stop`
        from another thread to end the stream.
        """
        resume = last_event_id if last_event_id is not None else after
        path = f"/v1/sessions/{urllib.parse.quote(session_id, safe='')}/events"
        failures = 0

        def pause() -> None:
            wait = min(retry_secs * (2 ** max(failures - 1, 0)), 30.0)
            if stop is not None:
                stop.wait(wait)
            else:
                time.sleep(wait)

        while True:
            if stop is not None and stop.is_set():
                return
            qs = f"?after={urllib.parse.quote(str(resume), safe='')}" if resume is not None else ""
            hdrs: Dict[str, str] = {}
            if self.token:
                hdrs["Authorization"] = f"Bearer {self.token}"
            if resume is not None and str(resume) != "live":
                hdrs["Last-Event-ID"] = str(resume)
            req = urllib.request.Request(f"{self.base_url}{path}{qs}", headers=hdrs, method="GET")
            try:
                resp = urllib.request.urlopen(req, timeout=read_timeout)
            except urllib.error.HTTPError as err:
                code = err.code
                err.close()
                # A session that is gone, or a wrong token, stays so however often it is asked.
                if reconnect and code >= 500 and failures < max_reconnects:
                    failures += 1
                    pause()
                    continue
                raise LSCodeApiError(code, f"Failed to open SSE stream (HTTP {code})", None) from err
            except (urllib.error.URLError, OSError):
                if not reconnect or failures >= max_reconnects:
                    raise
                failures += 1
                pause()
                continue
            broken: Optional[BaseException] = None
            try:
                with resp:
                    if _on_open is not None:
                        _on_open(resp)
                    ev_id = ""
                    ev_type = "message"
                    data_lines: List[str] = []
                    for raw_line in resp:
                        failures = 0
                        if stop is not None and stop.is_set():
                            return
                        line = raw_line.decode("utf-8", errors="replace").rstrip("\r\n")
                        if not line:
                            if ev_id and ev_id != "0":
                                resume = ev_id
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
            except (OSError, http.client.HTTPException) as err:
                broken = err
            if stop is not None and stop.is_set():
                return
            if not reconnect or failures >= max_reconnects:
                if broken is not None:
                    raise broken
                return
            failures += 1
            pause()

    def collect_turn(
        self,
        session_id: str,
        content: str,
        *,
        on_permission: Optional[Callable[[Dict[str, Any]], str]] = None,
        on_question: Optional[Callable[[Dict[str, Any]], str]] = None,
        on_event: Optional[Callable[[SSEEvent], None]] = None,
        timeout_secs: int = 300,
    ) -> Dict[str, Any]:
        """Runs one turn to its end, answering what it asks with the handlers given.

        `on_permission(request)` returns `"once"`, `"always"` or `"deny"`; `on_question(request)`
        returns the answer. A question there is no handler for comes back as `status:
        "needs_input"` with the question in `pending`, like `send_and_wait`.
        """
        result = self.send_and_wait(session_id, content, timeout_secs)
        while result.get("status") == "needs_input":
            pending = result.get("pending") or {}
            kind = pending.get("kind")
            if on_event is not None:
                on_event(SSEEvent(id="", event=str(kind), data=pending))
            if kind == "permission" and on_permission is not None:
                self.respond_permission(session_id, int(pending["id"]), on_permission(pending))
            elif kind == "question" and on_question is not None:
                self.answer_question(session_id, int(pending["id"]), on_question(pending))
            else:
                return result
            result = self.wait_turn(session_id, timeout_secs)
        return result

    # ---- Schedules ----

    def list_schedules(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/schedules")

    def create_schedule(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("POST", "/v1/schedules", spec)

    def toggle_schedule(self, schedule_id: str, enabled: bool) -> Dict[str, Any]:
        return self._request("PATCH", f"/v1/schedules/{urllib.parse.quote(schedule_id, safe='')}", {"enabled": enabled})

    def delete_schedule(self, schedule_id: str) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/schedules/{urllib.parse.quote(schedule_id, safe='')}")

    def run_schedule(self, schedule_id: str) -> Dict[str, Any]:
        return self._request("POST", f"/v1/schedules/{urllib.parse.quote(schedule_id, safe='')}/run", {})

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

    # ---- Skills & Autonomous Maintenance ----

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

    def prune_skills(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        return self._request("POST", "/v1/skills/prune", {"cwd": cwd} if cwd else {})

    def list_skill_snapshots(self, name: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?name={urllib.parse.quote(name, safe='')}" if name else ""
        return self._request("GET", f"/v1/skills/snapshots{qs}")

    def rollback_skill(self, name: str, snapshot_id: Optional[str] = None, cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"name": name}
        if snapshot_id:
            body["snapshot_id"] = snapshot_id
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/skills/rollback", body)

    def list_skill_proposals(self, include_resolved: bool = False) -> Dict[str, Any]:
        qs = "?all=true" if include_resolved else ""
        return self._request("GET", f"/v1/skills/proposals{qs}")

    def approve_skill_proposal(self, proposal_id: str, cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"action": "approve"}
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", f"/v1/skills/proposals/{urllib.parse.quote(proposal_id, safe='')}", body)

    def dismiss_skill_proposal(self, proposal_id: str) -> Dict[str, Any]:
        return self._request("POST", f"/v1/skills/proposals/{urllib.parse.quote(proposal_id, safe='')}", {"action": "dismiss"})

    # ---- Plugins ----

    def list_plugins(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("GET", f"/v1/plugins{qs}")

    def create_plugin(self, plugin_id: str, scope: str = "personal", description: str = "", cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"id": plugin_id, "scope": scope, "description": description}
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/plugins", body)

    def install_plugin(self, folder: str, scope: str = "personal", cwd: Optional[str] = None) -> Dict[str, Any]:
        body: Dict[str, Any] = {"folder": folder, "scope": scope}
        if cwd:
            body["cwd"] = cwd
        return self._request("POST", "/v1/plugins", body)

    def remove_plugin(self, plugin_id: str, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("DELETE", f"/v1/plugins/{urllib.parse.quote(plugin_id, safe='')}{qs}")

    def test_plugin(self, plugin_id: str, cwd: Optional[str] = None) -> Dict[str, Any]:
        qs = f"?cwd={urllib.parse.quote(cwd, safe='')}" if cwd else ""
        return self._request("POST", f"/v1/plugins/{urllib.parse.quote(plugin_id, safe='')}/test{qs}", {})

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

    # ---- Webhook & Scheduled Workflows ----

    def list_workflows(self) -> Dict[str, Any]:
        return self._request("GET", "/v1/workflows")

    def create_workflow(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("POST", "/v1/workflows", spec)

    def toggle_workflow(self, id_or_slug: str, enabled: bool) -> Dict[str, Any]:
        return self._request("POST", f"/v1/workflows/{urllib.parse.quote(id_or_slug, safe='')}/toggle", {"enabled": enabled})

    def trigger_workflow(
        self,
        id_or_slug: str,
        event: str = "manual",
        payload: Optional[Dict[str, Any]] = None,
        dry_run: bool = False,
    ) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/workflows/{urllib.parse.quote(id_or_slug, safe='')}/trigger",
            {"event": event, "payload": payload or {}, "dry_run": dry_run},
        )

    def rotate_workflow_secret(self, id_or_slug: str, secret: Optional[str] = None) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/v1/workflows/{urllib.parse.quote(id_or_slug, safe='')}/rotate-secret",
            {"secret": secret} if secret else {},
        )

    def delete_workflow(self, id_or_slug: str) -> Dict[str, Any]:
        return self._request("DELETE", f"/v1/workflows/{urllib.parse.quote(id_or_slug, safe='')}")

    # ---- JSON-RPC 2.0 (Single & Batch) ----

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

    def rpc_batch(self, calls: Sequence[Dict[str, Any]]) -> List[Dict[str, Any]]:
        payload = [
            {
                "jsonrpc": "2.0",
                "id": c.get("id", idx + 1),
                "method": c["method"],
                "params": c.get("params", {}),
            }
            for idx, c in enumerate(calls)
        ]
        return self._request("POST", "/v1/rpc", payload)

    @staticmethod
    def sign_webhook_body(secret: str, body: bytes) -> str:
        """Computes the `sha256=<hex>` header value for `X-LSCode-Signature-256`."""
        digest = hmac.new(secret.encode("utf-8"), body, hashlib.sha256).hexdigest()
        return f"sha256={digest}"


class AsyncLSCodeClient:
    """Asyncio wrapper around `LSCodeClient` using only Python stdlib (`asyncio.to_thread`)."""

    def __init__(self, base_url: str = "http://127.0.0.1:4096", token: str = "", timeout: float = 60.0) -> None:
        self._sync = LSCodeClient(base_url=base_url, token=token, timeout=timeout)
        self.base_url = self._sync.base_url
        self.token = self._sync.token

    async def health(self) -> HealthResponse:
        return await asyncio.to_thread(self._sync.health)

    async def openapi(self) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.openapi)

    async def create_session(self, **kwargs: Any) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.create_session, **kwargs)

    async def get_session(self, session_id: str) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.get_session, session_id)

    async def close_session(self, session_id: str) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.close_session, session_id)

    async def send_message(self, session_id: str, content: str) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.send_message, session_id, content)

    async def send_and_wait(self, session_id: str, content: str, timeout_secs: int = 300) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.send_and_wait, session_id, content, timeout_secs)

    async def search_sessions(self, *args: Any, **kwargs: Any) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.search_sessions, *args, **kwargs)

    async def list_schedules(self) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.list_schedules)

    async def create_schedule(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.create_schedule, spec)

    async def list_plugins(self, cwd: Optional[str] = None) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.list_plugins, cwd)

    async def list_workflows(self) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.list_workflows)

    async def trigger_workflow(self, *args: Any, **kwargs: Any) -> Dict[str, Any]:
        return await asyncio.to_thread(self._sync.trigger_workflow, *args, **kwargs)

    async def rpc(self, method: str, params: Optional[Dict[str, Any]] = None, req_id: int = 1) -> Any:
        return await asyncio.to_thread(self._sync.rpc, method, params, req_id)

    async def rpc_batch(self, calls: Sequence[Dict[str, Any]]) -> List[Dict[str, Any]]:
        return await asyncio.to_thread(self._sync.rpc_batch, calls)

    def __getattr__(self, name: str) -> Any:
        # Every other method of the synchronous client, run off the event loop. Only a handful
        # were written out here, so `respond_permission`, `cancel_session`, the memory, skill and
        # plugin calls and the rest did not exist on the asyncio client at all.
        if name.startswith("_"):
            raise AttributeError(name)
        target = getattr(self._sync, name)
        if not callable(target):
            return target

        async def call(*args: Any, **kwargs: Any) -> Any:
            return await asyncio.to_thread(target, *args, **kwargs)

        call.__name__ = name
        return call

    async def stream_events(
        self,
        session_id: str,
        last_event_id: Optional[Union[str, int]] = None,
        after: Optional[Union[str, int]] = None,
        **options: Any,
    ) -> AsyncIterator[SSEEvent]:
        """The events of a session as an async iterator. Takes the options of `LSCodeClient.stream_events`."""
        loop = asyncio.get_running_loop()
        queue: asyncio.Queue[Optional[Union[SSEEvent, BaseException]]] = asyncio.Queue()
        stop = threading.Event()
        opened: List[Any] = []

        def put(item: Optional[Union[SSEEvent, BaseException]]) -> None:
            try:
                loop.call_soon_threadsafe(queue.put_nowait, item)
            except RuntimeError:
                pass  # the loop is closed: nobody is listening any more

        def _pump() -> None:
            try:
                for ev in self._sync.stream_events(session_id, last_event_id=last_event_id, after=after, stop=stop, _on_open=opened.append, **options):
                    if stop.is_set():
                        break
                    put(ev)
            except BaseException as exc:  # noqa: BLE001 - handed to the reader
                if not stop.is_set():
                    put(exc)
            finally:
                put(None)

        # A thread of its own, and a daemon. The reader used to run on asyncio's shared threads,
        # where one that was no longer wanted sat in a read for as long as the session lived: it
        # held one of those threads, and kept the program from exiting.
        thread = threading.Thread(target=_pump, name="lscode-sse", daemon=True)
        thread.start()
        try:
            while True:
                item = await queue.get()
                if item is None:
                    break
                if isinstance(item, BaseException):
                    raise item
                yield item
        finally:
            stop.set()
            # Wake the thread out of its read by ending the connection under it.
            for resp in opened:
                try:
                    resp.fp.raw._sock.shutdown(socket.SHUT_RDWR)  # noqa: SLF001
                except Exception:  # noqa: BLE001 - already closed, or built differently
                    pass


class LSCodeServer:
    """Managed `lscode serve --print-json` child process supporting `with` and `async with`."""

    def __init__(
        self,
        binary: Optional[str] = None,
        host: str = "127.0.0.1",
        port: int = 0,
        cwd: Optional[str] = None,
        token: Optional[str] = None,
        no_auth: bool = False,
        env: Optional[Dict[str, str]] = None,
        startup_timeout: float = 15.0,
    ) -> None:
        self.binary = binary or os.environ.get("LSCODE_BIN", "lscode")
        self.host = host
        self.port = port
        self.cwd = cwd
        self.token = token or ""
        self.no_auth = no_auth
        self.env = env
        self.startup_timeout = startup_timeout
        self.url: str = ""
        self.version: str = ""
        self.process: Optional[subprocess.Popen[str]] = None
        self.client: Optional[LSCodeClient] = None
        self.async_client: Optional[AsyncLSCodeClient] = None

    def start(self) -> "LSCodeServer":
        args = [self.binary, "serve", "--host", self.host, "--port", str(self.port), "--print-json"]
        if self.cwd:
            args.extend(["--cwd", self.cwd])
        if self.no_auth:
            args.append("--no-auth")
        elif self.token:
            args.extend(["--token", self.token])

        proc_env = os.environ.copy()
        if self.env:
            proc_env.update(self.env)

        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        self.process = subprocess.Popen(
            args,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            env=proc_env,
            creationflags=creationflags,
        )
        assert self.process.stdout is not None
        deadline = time.monotonic() + self.startup_timeout
        while time.monotonic() < deadline:
            line = self.process.stdout.readline()
            if not line:
                if self.process.poll() is not None:
                    err = self.process.stderr.read() if self.process.stderr else ""
                    raise RuntimeError(f"`{self.binary} serve` exited early ({self.process.returncode}): {err.strip()}")
                time.sleep(0.02)
                continue
            line = line.strip()
            if not line.startswith("{"):
                continue
            try:
                info = json.loads(line)
            except json.JSONDecodeError:
                continue
            if info.get("ok") and info.get("url"):
                self.url = str(info["url"])
                self.port = int(info.get("port", self.port))
                self.version = str(info.get("version", ""))
                if isinstance(info.get("token"), str):
                    self.token = info["token"]
                self.client = LSCodeClient(base_url=self.url, token=self.token)
                self.async_client = AsyncLSCodeClient(base_url=self.url, token=self.token)
                return self
        self.close()
        raise TimeoutError(f"Timed out waiting for `{self.binary} serve` readiness after {self.startup_timeout}s.")

    def close(self) -> None:
        proc = self.process
        self.process = None
        if proc is None:
            return
        try:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=2.0)
        finally:
            for stream in (proc.stdout, proc.stderr, proc.stdin):
                if stream is not None:
                    try:
                        stream.close()
                    except OSError:
                        pass

    def __enter__(self) -> "LSCodeServer":
        return self.start()

    def __exit__(self, *_exc: Any) -> None:
        self.close()

    async def __aenter__(self) -> "LSCodeServer":
        return await asyncio.to_thread(self.start)

    async def __aexit__(self, *_exc: Any) -> None:
        await asyncio.to_thread(self.close)


def connect_or_spawn(
    base_url: Optional[str] = None,
    token: Optional[str] = None,
    **server_kwargs: Any,
) -> Union[LSCodeClient, LSCodeServer]:
    """Returns a live `LSCodeClient` if `base_url` is reachable, or a started `LSCodeServer` otherwise."""
    if base_url:
        c = LSCodeClient(base_url=base_url, token=token or "", timeout=3.0)
        try:
            if c.health().get("ok"):
                return LSCodeClient(base_url=base_url, token=token or "")
        except Exception:
            pass
    return LSCodeServer(token=token, **server_kwargs).start()


def run_recipe(name: str, inputs: Dict[str, Any], *, binary: str = "lscode",
               cwd: Optional[str] = None, output_schema: Optional[str] = None,
               validate_only: bool = False, repair_output: bool = False) -> Dict[str, Any]:
    """Run a typed Markdown runbook through the local headless process."""
    argv = [binary, "-p", "/run " + name, "--output", "json", "--input-json", json.dumps(inputs)]
    if output_schema:
        argv += ["--output-schema", output_schema]
    if validate_only:
        argv.append("--validate-only")
    if repair_output:
        argv.append("--repair-output")
    proc = subprocess.run(argv, cwd=cwd, capture_output=True, encoding="utf-8")
    if proc.returncode:
        raise ValueError(proc.stdout or proc.stderr)
    return json.loads(proc.stdout)
