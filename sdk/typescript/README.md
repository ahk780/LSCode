# LS Code TypeScript / JavaScript SDK

Zero-dependency client for embedding LS Code (`lscode serve`) in Node.js 18+, Bun, Deno, or browser tools.

## Quick Start

Start the LS Code API server:
```bash
lscode serve --port 4096
```

Use the SDK:
```ts
import { LSCodeClient } from "./index.mjs";

const client = new LSCodeClient({
  baseUrl: "http://127.0.0.1:4096",
  token: process.env.LSCODE_SERVE_TOKEN,
});

const { session } = await client.createSession({ cwd: process.cwd(), mode: "auto-edit" });
await client.sendMessage(session.id, "Add unit tests for src/auth.ts");

for await (const ev of client.streamEvents(session.id)) {
  if (ev.event === "text") process.stdout.write(ev.data.Text || "");
  if (ev.event === "turn_finished") break;
}
```

## Waiting for a turn, and answering what it asks

`sendAndWait` returns when the turn is over **or when the session needs something from you**. In that
case `status` is `"needs_input"` and `pending` holds the open permission request or question:

```ts
let turn = await client.sendAndWait(session.id, "Clean up the build folder");
while (turn.status === "needs_input") {
  const p = turn.pending;
  if (p.kind === "permission") await client.respondPermission(session.id, p.id, "once"); // "always" | "deny"
  else if (p.kind === "question") await client.answerQuestion(session.id, p.id, p.options?.[0] ?? "yes");
  else break;
  turn = await client.waitTurn(session.id); // the rest of the same turn
}
console.log(turn.status, turn.answer); // "done" | "failed" | "cancelled" | "budget_reached" | "timeout" | "idle"
```

Pass `{ on_question: "wait" }` as the fourth argument to keep waiting instead, when somebody else answers
(a person in the LS Code window, for example).

`collectTurn(sessionId, content, { onPermission, onQuestion, signal })` does the same over the event stream
and gives you every event of the turn. A question no handler answers comes back as `status: "needs_input"`;
aborting `signal` stops the turn on the server too.

## Streams that survive a restart

`streamEvents(sessionId, { reconnect: true })` opens the stream again when the connection breaks or the
server is away for a moment, and carries on after the last event it had, with no event twice and no text
repeated. It gives up after `maxReconnects` tries in a row (default 5) that bring nothing; a session that
is gone (404) or a wrong token (401) is an error at once.

## Without a token

`lscode serve` without `LSCODE_SERVE_TOKEN` answers only requests that come from this computer and that a
web page could not have sent: the `Host` must be a loopback name, and so must the `Origin` if there is one.
Set a token for anything else.
