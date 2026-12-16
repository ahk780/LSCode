export type PermissionMode = "ask" | "auto-edit" | "full" | "plan";
export type PermissionDecision = "once" | "always" | "deny";
export type MemoryScope = "project" | "personal" | "user";
export type WebhookSource = "github" | "stripe" | "sentry" | "custom";
export type DeliveryOn = "always" | "success" | "failure";
export type ConditionOp = "eq" | "ne" | "contains" | "not_contains" | "regex" | "exists" | "gt" | "lt";

export type JsonPrimitive = string | number | boolean | null;
export type JsonValue = JsonPrimitive | JsonObject | JsonArray;
export interface JsonObject { [key: string]: JsonValue; }
export type JsonArray = JsonValue[];

export interface LSCodeClientOptions {
  baseUrl?: string;
  token?: string;
  fetch?: typeof fetch;
  timeoutMs?: number;
}

export interface HealthResponse {
  ok: boolean;
  service: string;
  version: string;
  uptime_secs: number;
  cwd: string;
  active_sessions: number;
  plugins_active: number;
  workflows_enabled: number;
}

export interface SessionInfo {
  id: string;
  cwd: string;
  title: string;
  busy: boolean;
  waiting: boolean;
  attached: number;
  idle_secs: number;
  robot: boolean;
  saved: string;
  repeating: boolean;
}

export interface SavedSessionSummary {
  id: string;
  title: string;
  cwd: string;
  updated: number;
}

export interface SessionSearchHit {
  id: string;
  title: string;
  cwd: string;
  updated: number;
  score: number;
  snippets: string[];
}

export interface SessionDetail {
  id: string;
  cwd: string;
  busy: boolean;
  pending: number | null;
  title: string;
  state: JsonObject | null;
  usage: JsonObject | null;
  checkpoints: JsonArray | null;
}

export interface SendAndWaitResult {
  session_id: string;
  status: "done" | "cancelled" | "budget_reached" | "failed" | "timeout";
  answer: string;
  errors: string[];
  usage: JsonObject | null;
}

export interface PermissionNeededPayload {
  id: number;
  summary: string;
  detail: string | null;
  access: JsonValue;
  call: string | null;
  guarded: boolean;
}

export interface QuestionPayload {
  id: number;
  question: string;
  choices: string[];
}

export interface SSEEvent {
  id: string;
  event: string;
  data: JsonValue;
}

export interface StreamEventsOptions {
  signal?: AbortSignal;
  lastEventId?: string | number;
  after?: string | number;
  reconnect?: boolean;
  maxReconnects?: number;
  retryMs?: number;
}

export interface CollectTurnOptions {
  signal?: AbortSignal;
  after?: string | number;
  onEvent?: (ev: SSEEvent) => void | Promise<void>;
  onPermission?: (req: PermissionNeededPayload) => PermissionDecision | Promise<PermissionDecision>;
  onQuestion?: (req: QuestionPayload) => string | Promise<string>;
}

export interface CollectTurnResult {
  status: string;
  answer: string;
  errors: string[];
  events: SSEEvent[];
}

export interface MemoryHit {
  scope: MemoryScope | "user_profile";
  number: number;
  text: string;
  tags: string[];
  importance: number;
  score: number;
  access_count: number;
  updated_at: number;
}

export interface MemoryStats {
  total_facts: number;
  project_count: number;
  personal_count: number;
  user_count: number;
  indexed_terms: number;
  tagged_facts: number;
  top_tags: Array<[string, number]>;
}

export interface SkillTelemetry {
  uses: number;
  successes: number;
  failures: number;
  tool_errors: number;
  retries: number;
  last_error: string;
  last_used_at: number;
  last_maintained_at: number;
}

export interface SkillEntry {
  name: string;
  description: string;
  origin: string;
  enabled: boolean;
  telemetry: SkillTelemetry;
}

export interface SkillSnapshot {
  id: string;
  skill_name: string;
  scope: string;
  op: string;
  created_at: number;
  bytes: number;
}

export interface SkillProposal {
  id: string;
  kind: "create" | "refine" | "consolidate" | "prune";
  skill_name: string;
  target_skill: string | null;
  scope: string;
  title: string;
  reason: string;
  draft_description: string;
  draft_body: string;
  created_at: number;
  status: "pending" | "approved" | "dismissed";
}

export interface PluginEntry {
  id: string;
  name: string;
  version: string;
  description: string;
  author: string;
  origin: string;
  dir: string;
  enabled: boolean;
  trusted: boolean;
  active: boolean;
  hooks: string[];
  tools: Array<{ name: string; full_name: string; description: string; read_only: boolean }>;
  commands: Array<{ name: string; description: string }>;
  status_badge: string | null;
}

export interface DeliveryTarget {
  channel: string;
  target?: string;
  on?: DeliveryOn;
}

export interface ChainAction {
  trigger_workflow?: string;
  crew_id?: string;
  crew_stage?: string;
  title_template?: string;
}

export interface Condition {
  path: string;
  op: ConditionOp;
  value?: string;
}

export interface CreateScheduleInput {
  name?: string;
  when?: string;
  cron?: string;
  timezone?: string;
  task: string;
  mode?: PermissionMode;
  cwd?: string;
  model?: string;
  effort?: string;
  max_retries?: number;
  retry_backoff_secs?: number;
  deliver_to?: DeliveryTarget[];
  on_success?: ChainAction;
  on_failure?: ChainAction;
}

export interface CreateWorkflowInput {
  slug: string;
  name?: string;
  source?: WebhookSource;
  events?: string[];
  cwd?: string;
  prompt_template: string;
  mode?: PermissionMode;
  cooldown_secs?: number;
  notify?: boolean;
  secret?: string;
  schedule?: string;
  cron?: string;
  timezone?: string;
  conditions?: Condition[];
  output_conditions?: Condition[];
  max_retries?: number;
  retry_backoff_secs?: number;
  model?: string;
  effort?: string;
  deliver_to?: DeliveryTarget[];
  on_success?: ChainAction;
  on_failure?: ChainAction;
}

export interface WorkflowTriggerOutcome {
  accepted: boolean;
  status_code: number;
  message: string;
  event: string;
  delivery_id: string;
  prompt_preview: string;
}

export interface JsonRpcBatchCall {
  method: string;
  params?: Record<string, unknown>;
  id?: number | string;
}

export interface JsonRpcResponse<T = JsonValue> {
  jsonrpc: "2.0";
  id: number | string | null;
  result?: T;
  error?: { code: number; message: string };
}

export class LSCodeApiError extends Error {
  status: number;
  body: unknown;
  constructor(status: number, message: string, body: unknown);
}

export class LSCodeClient {
  baseUrl: string;
  token: string;
  timeoutMs: number;
  constructor(options?: LSCodeClientOptions);

  health(): Promise<HealthResponse>;
  openapi(): Promise<JsonObject>;

  listModels(): Promise<{ models: JsonArray }>;
  getConfig(): Promise<JsonObject>;
  updateConfig(patch: Partial<{
    permission_mode: PermissionMode;
    model_main: string;
    effort: string | null;
    short_replies: boolean;
    compact_off: boolean;
    verify_on_finish_off: boolean;
  }>): Promise<{ ok: boolean }>;
  listRules(cwd?: string): Promise<{ user: JsonArray; project: JsonArray }>;
  addRule(rule: { effect: "allow" | "ask" | "deny"; tool: string; pattern: string; note?: string }): Promise<{ ok: boolean; rule: JsonObject }>;
  removeRule(index: number): Promise<{ ok: boolean; removed: JsonObject }>;

  listSessions(): Promise<{ live: SessionInfo[]; saved: SavedSessionSummary[] }>;
  createSession(opts?: { cwd?: string; model?: string; mode?: PermissionMode; effort?: string }): Promise<{ session: SessionInfo; events_url: string }>;
  getSession(sessionId: string): Promise<SessionDetail>;
  updateSession(sessionId: string, patch: Partial<{ model: string; effort: string | null; mode: PermissionMode; budget_usd: number | null; title: string }>): Promise<{ ok: boolean; session_id: string }>;
  closeSession(sessionId: string): Promise<{ ok: boolean; closed: string }>;
  getSessionMessages(sessionId: string): Promise<JsonObject>;
  getSessionDiff(sessionId: string, staged?: boolean): Promise<{ session_id: string; staged: boolean; diff: string }>;
  getSessionCheckpoints(sessionId: string): Promise<{ session_id: string; checkpoints: JsonArray | null }>;
  rewindSession(sessionId: string, checkpoint: number): Promise<{ ok: boolean; session_id: string; checkpoint: number }>;
  undoSession(sessionId: string, steps?: number): Promise<{ ok: boolean; session_id: string }>;
  redoSession(sessionId: string): Promise<{ ok: boolean; session_id: string }>;
  compactSession(sessionId: string, focus?: string): Promise<{ accepted: boolean; session_id: string }>;
  searchSessions(opts: { query: string; project_only?: boolean; role?: "user" | "assistant" | "tool"; file?: string; max_age_days?: number; limit?: number; cwd?: string }): Promise<{ hits: SessionSearchHit[] }>;
  getSessionExcerpt(sessionId: string, opts?: { query?: string; maxChars?: number }): Promise<{ session_id: string; excerpt: string }>;
  sendMessage(sessionId: string, content: string): Promise<{ accepted: boolean; session_id: string }>;
  sendAndWait(sessionId: string, content: string, timeoutSecs?: number): Promise<SendAndWaitResult>;
  respondPermission(sessionId: string, id: number, decision: PermissionDecision): Promise<{ ok: boolean; id: number }>;
  answerQuestion(sessionId: string, id: number, answer: string): Promise<{ ok: boolean; answered: number }>;
  cancelSession(sessionId: string): Promise<{ ok: boolean; cancelled: string }>;
  streamEvents(sessionId: string, opts?: StreamEventsOptions): AsyncGenerator<SSEEvent>;
  collectTurn(sessionId: string, content: string, opts?: CollectTurnOptions): Promise<CollectTurnResult>;

  listSchedules(): Promise<{ schedules: JsonArray }>;
  createSchedule(spec: CreateScheduleInput): Promise<{ schedule: JsonObject }>;
  toggleSchedule(id: string, enabled: boolean): Promise<{ ok: boolean; schedule: JsonObject }>;
  deleteSchedule(id: string): Promise<{ ok: boolean; removed: string }>;
  runSchedule(id: string): Promise<{ ok: boolean; queued: string }>;

  listMemory(cwd?: string): Promise<{ project: string[]; personal: string[]; user: string[]; stats: MemoryStats }>;
  addMemory(opts: { fact: string; scope?: MemoryScope; tags?: string[]; importance?: number; cwd?: string }): Promise<{ ok: boolean; added: boolean; scope: string }>;
  updateMemory(opts: { old_text: string; fact: string; scope?: MemoryScope; tags?: string[]; importance?: number; cwd?: string }): Promise<{ ok: boolean; message: string }>;
  forgetMemory(opts: { fact: string; scope?: MemoryScope; cwd?: string }): Promise<{ ok: boolean; removed: string }>;
  searchMemory(opts: { query: string; scope?: MemoryScope; tag?: string; limit?: number; cwd?: string }): Promise<{ hits: MemoryHit[] }>;
  reindexMemory(cwd?: string): Promise<{ ok: boolean; stats: MemoryStats }>;

  listSkills(cwd?: string): Promise<{ skills: SkillEntry[] }>;
  auditSkills(cwd?: string): Promise<{ report: JsonObject; text: string }>;
  consolidateSkills(keep: string, merge: string, cwd?: string): Promise<{ ok: boolean; message: string }>;
  pruneSkills(cwd?: string): Promise<{ ok: boolean; pruned: number }>;
  listSkillSnapshots(name?: string): Promise<{ snapshots: SkillSnapshot[] }>;
  rollbackSkill(name: string, snapshotId?: string, cwd?: string): Promise<{ ok: boolean; message: string }>;
  listSkillProposals(includeResolved?: boolean): Promise<{ proposals: SkillProposal[] }>;
  approveSkillProposal(id: string, cwd?: string): Promise<{ ok: boolean; message: string }>;
  dismissSkillProposal(id: string): Promise<{ ok: boolean; message: string }>;

  listPlugins(cwd?: string): Promise<{ plugins: PluginEntry[]; active_count: number; untrusted_count: number; personal_dir: string; project_dir: string }>;
  createPlugin(opts: { id: string; scope?: "personal" | "project"; description?: string; cwd?: string }): Promise<{ ok: boolean; id: string; path: string }>;
  installPlugin(opts: { folder: string; scope?: "personal" | "project"; cwd?: string }): Promise<{ ok: boolean; id: string; origin: string; active: boolean }>;
  removePlugin(id: string, cwd?: string): Promise<{ ok: boolean; removed: string }>;
  testPlugin(id: string, cwd?: string): Promise<JsonObject>;
  togglePlugin(id: string, enabled: boolean): Promise<{ ok: boolean; id: string; enabled: boolean }>;
  trustPlugin(id: string, trusted: boolean, cwd?: string): Promise<{ ok: boolean; message: string }>;

  listWorkflows(): Promise<{ workflows: JsonArray }>;
  createWorkflow(spec: CreateWorkflowInput): Promise<{ workflow: JsonObject; secret: string; endpoint: string }>;
  toggleWorkflow(idOrSlug: string, enabled: boolean): Promise<{ ok: boolean; workflow: JsonObject }>;
  triggerWorkflow(idOrSlug: string, opts?: { event?: string; payload?: JsonObject; dry_run?: boolean }): Promise<WorkflowTriggerOutcome>;
  rotateWorkflowSecret(idOrSlug: string, secret?: string): Promise<{ ok: boolean; slug: string; secret: string }>;
  deleteWorkflow(idOrSlug: string): Promise<{ ok: boolean; removed: string }>;

  rpc<T = JsonValue>(method: string, params?: Record<string, unknown>, id?: number | string): Promise<T>;
  rpcBatch(calls: JsonRpcBatchCall[]): Promise<JsonRpcResponse[]>;
}

export default LSCodeClient;
