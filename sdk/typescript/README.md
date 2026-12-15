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
