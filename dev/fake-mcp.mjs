// A small MCP server for LS Code's own tests (src/mcp.rs). It talks over standard input and output
// and does the awkward things real servers do: prints a log line where messages belong, asks the
// client questions, changes its list of tools, has two tools whose long names start the same, and
// one tool that never answers. Run with FAKE_ERA=modern to be a server that knows only the 2026
// way of talking (no "initialize").
import { createInterface } from "node:readline";

const modern = process.env.FAKE_ERA === "modern";
const VERSION = modern ? "2026-07-28" : "2025-06-18";
const seen = { ping: null, roots: null, cancelled: [], meta: null, cwd: process.cwd() };
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const LONG = "a_tool_with_a_name_so_long_that_it_cannot_fit_in_what_a_model_accepts_";
const tools = [
  { name: "echo", description: "Says back what it was told.", inputSchema: { $schema: "https://json-schema.org/draft/2020-12/schema", type: "object", properties: { text: { type: "string" } } }, annotations: { readOnlyHint: true } },
  { name: "picture", description: "Sends a picture.", inputSchema: { type: "object" } },
  { name: "slow", description: "Never answers.", inputSchema: { type: "object" } },
  { name: "state", description: "What this server has seen.", inputSchema: { type: "object" } },
  { name: "grow", description: "Adds a tool.", inputSchema: { type: "object" } },
  { name: "no schema" },
  { name: LONG + "one", description: "First twin.", inputSchema: { type: "object" } },
  { name: LONG + "two", description: "Second twin.", inputSchema: { type: "object" } },
];
// One dot of a picture.
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

process.stdout.write("fake-mcp is starting (a log line, not a message)\n");
process.stderr.write("fake-mcp: ready\n");

const answer = (id, result) => out({ jsonrpc: "2.0", id, result });
const refuse = (id, code, message, data) => out({ jsonrpc: "2.0", id, error: { code, message, ...(data ? { data } : {}) } });

createInterface({ input: process.stdin }).on("line", (line) => {
  let m;
  try { m = JSON.parse(line); } catch { return; }
  // Answers to what this server asked the client.
  if (m.id === "srv-ping" && !m.method) { seen.ping = m.result ?? m.error; return; }
  if (m.id === "srv-roots" && !m.method) { seen.roots = m.result ?? m.error; return; }
  if (m.method === "notifications/cancelled") { seen.cancelled.push(m.params?.requestId); return; }
  if (m.method === "notifications/initialized") {
    out({ jsonrpc: "2.0", id: "srv-ping", method: "ping" });
    out({ jsonrpc: "2.0", id: "srv-roots", method: "roots/list" });
    return;
  }
  if (m.id === undefined) return;
  const meta = m.params?._meta;
  if (modern) {
    if (m.method === "initialize") return refuse(m.id, -32601, "Method not found");
    if (!meta?.["io.modelcontextprotocol/protocolVersion"] || !meta?.["io.modelcontextprotocol/clientCapabilities"]) return refuse(m.id, -32602, "Missing required _meta");
    if (meta["io.modelcontextprotocol/protocolVersion"] !== VERSION) return refuse(m.id, -32022, "Unsupported protocol version", { supported: [VERSION] });
    seen.meta = meta;
    if (m.method === "server/discover") return answer(m.id, { resultType: "complete", supportedVersions: [VERSION], capabilities: { tools: {} }, serverInfo: { name: "fake", version: "1" }, instructions: "Use echo to say things back." });
  } else if (m.method === "initialize") {
    return answer(m.id, { protocolVersion: VERSION, capabilities: { tools: { listChanged: true } }, serverInfo: { name: "fake", version: "1" }, instructions: "Use echo to say things back." });
  }
  if (m.method === "tools/list") {
    // Two pages, so a client that stops at the first misses tools.
    const half = Math.ceil(tools.length / 2);
    const page = m.params?.cursor === "2" ? { tools: tools.slice(half) } : { tools: tools.slice(0, half), nextCursor: "2" };
    return answer(m.id, modern ? { resultType: "complete", ttlMs: 0, cacheScope: "client", ...page } : page);
  }
  if (m.method === "tools/call") {
    const { name, arguments: args } = m.params ?? {};
    const done = (r) => answer(m.id, modern ? { resultType: "complete", ...r } : r);
    if (name === "echo") return done({ content: [{ type: "text", text: `You said: ${args?.text ?? ""}` }] });
    if (name === "picture") return done({ content: [{ type: "text", text: "Here it is." }, { type: "image", data: PNG, mimeType: "image/png" }, { type: "resource_link", uri: "file:///shot.png", name: "shot.png" }] });
    if (name === "slow") return;
    if (name === "state") return done({ content: [{ type: "text", text: JSON.stringify(seen) }] });
    if (name === "grow") {
      tools.push({ name: "grown", description: "A tool added later.", inputSchema: { type: "object" } });
      if (!modern) out({ jsonrpc: "2.0", method: "notifications/tools/list_changed" });
      return done({ content: [{ type: "text", text: "Added." }] });
    }
    if (name?.startsWith(LONG)) return done({ content: [{ type: "text", text: name.slice(LONG.length) }] });
    return done({ content: [{ type: "text", text: `Unknown tool: ${name}` }], isError: true });
  }
  refuse(m.id, -32601, "Method not found");
}).on("close", () => process.exit(0));
