export type PermissionMode = "ask" | "auto-edit" | "full" | "plan";
export type MemoryScope = "project" | "personal" | "user";
export type WebhookSource = "github" | "stripe" | "sentry" | "custom";

export interface LSCodeClientOptions {
  baseUrl?: string;
  token?: string;
  fetch?: typeof fetch;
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

export interface SSEEvent {
  id: string;
  event: string;
  data: any;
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
}

export class LSCodeApiError extends Error {
  status: number;
  body: unknown;
  constructor(status: number, message: string, body: unknown);
}

export class LSCodeClient {
  baseUrl: string;
  token: string;
  constructor(options?: LSCodeClientOptions);
  health(): Promise<HealthResponse>;
  openapi(): Promise<Record<string, any>>;
  listSessions(): Promise<{ live: any[]; saved: any[] }>;
  createSession(opts?: { cwd?: string; model?: string; mode?: PermissionMode; effort?: string }): Promise<{ session: any; events_url: string }>;
  getSession(sessionId: string): Promise<any>;
  closeSession(sessionId: string): Promise<{ ok: boolean; closed: string }>;
  sendMessage(sessionId: string, content: string): Promise<{ accepted: boolean; session_id: string }>;
  sendAndWait(sessionId: string, content: string, timeoutSecs?: number): Promise<{ session_id: string; status: string; answer: string; errors: string[]; usage: any }>;
  respondPermission(sessionId: string, id: number, decision: "once" | "always" | "deny"): Promise<{ ok: boolean; id: number }>;
  answerQuestion(sessionId: string, id: number, answer: string): Promise<{ ok: boolean; answered: number }>;
  cancelSession(sessionId: string): Promise<{ ok: boolean; cancelled: string }>;
  streamEvents(sessionId: string, opts?: { signal?: AbortSignal }): AsyncGenerator<SSEEvent>;
  listMemory(cwd?: string): Promise<{ project: string[]; personal: string[]; user: string[]; stats: any }>;
  addMemory(opts: { fact: string; scope?: MemoryScope; tags?: string[]; importance?: number; cwd?: string }): Promise<{ ok: boolean; added: boolean; scope: string }>;
  searchMemory(opts: { query: string; scope?: MemoryScope; tag?: string; limit?: number; cwd?: string }): Promise<{ hits: MemoryHit[] }>;
  reindexMemory(cwd?: string): Promise<{ ok: boolean; stats: any }>;
  listSkills(cwd?: string): Promise<{ skills: any[] }>;
  auditSkills(cwd?: string): Promise<{ report: any; text: string }>;
  consolidateSkills(keep: string, merge: string, cwd?: string): Promise<{ ok: boolean; message: string }>;
  listPlugins(cwd?: string): Promise<{ plugins: any[]; personal_dir: string; project_dir: string }>;
  togglePlugin(id: string, enabled: boolean): Promise<{ ok: boolean; id: string; enabled: boolean }>;
  trustPlugin(id: string, trusted: boolean, cwd?: string): Promise<{ ok: boolean; message: string }>;
  listWorkflows(): Promise<{ workflows: any[] }>;
  createWorkflow(spec: CreateWorkflowInput): Promise<{ workflow: any; secret: string; endpoint: string }>;
  deleteWorkflow(idOrSlug: string): Promise<{ ok: boolean; removed: string }>;
  rpc<T = any>(method: string, params?: Record<string, any>, id?: number | string): Promise<T>;
}

export default LSCodeClient;
