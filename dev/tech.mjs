// Turns the technical view on, for the scenarios that read commands and their output off the page.
const t = await (await fetch("http://127.0.0.1:9333/json")).json();
const ws = new WebSocket(t.find((x) => x.type === "page" && x.url.endsWith("/index.html")).webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
ws.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression: "S.simple=false;store('simple',false);1" } }));
await new Promise((r) => (ws.onmessage = r));
ws.close();
