# LS Code Python SDK

Zero-dependency Python 3.9+ client for embedding LS Code (`lscode serve`) in scripts, CI pipelines, and backend automations.

## Quick Start

```python
import os
from lscode_sdk import LSCodeClient

client = LSCodeClient(
    base_url="http://127.0.0.1:4096",
    token=os.environ["LSCODE_SERVE_TOKEN"],
)

print(client.health())
hits = client.search_memory("database migrations")
print(hits)
```

## Waiting for a turn, and answering what it asks

`send_and_wait` returns when the turn is over **or when the session needs something from you**. Then
`status` is `"needs_input"` and `pending` holds the open permission request or question:

```python
turn = client.send_and_wait(session_id, "Clean up the build folder")
while turn["status"] == "needs_input":
    p = turn["pending"]
    if p["kind"] == "permission":
        client.respond_permission(session_id, p["id"], "once")  # "always" | "deny"
    elif p["kind"] == "question":
        client.answer_question(session_id, p["id"], (p.get("options") or ["yes"])[0])
    else:
        break
    turn = client.wait_turn(session_id)  # the rest of the same turn
print(turn["status"], turn["answer"])
```

`collect_turn(session_id, content, on_permission=..., on_question=...)` is that loop written for you.
`on_question="wait"` on `send_and_wait` keeps waiting instead, when somebody else answers.

## Streams that survive a restart

`stream_events(session_id, reconnect=True)` opens the stream again when the connection breaks or the server
is away for a moment and carries on after the last event it had. `read_timeout` (60 seconds) is how long the
stream may be silent before the connection counts as lost. A session that is gone raises `LSCodeApiError`.

## asyncio

`AsyncLSCodeClient` has every method of `LSCodeClient` as a coroutine, and `stream_events` as an async
iterator. Leaving the `async for` early closes the connection.
