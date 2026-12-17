import type { ChildProcess } from "node:child_process";
import type { LSCodeClient } from "./index.d.ts";

export interface CreateServerOptions {
  binary?: string;
  host?: string;
  port?: number;
  cwd?: string;
  token?: string;
  noAuth?: boolean;
  env?: Record<string, string | undefined>;
  timeoutMs?: number;
}

export interface ManagedServer {
  url: string;
  host: string;
  port: number;
  token: string;
  version: string;
  client: LSCodeClient;
  process: ChildProcess;
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export interface ConnectOrSpawnOptions extends CreateServerOptions {
  baseUrl?: string;
}

export interface ConnectedOrSpawnedServer {
  url: string;
  token: string;
  spawned: boolean;
  client: LSCodeClient;
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export function signWebhookBody(secret: string, body: string | Uint8Array): string;
export function createServer(options?: CreateServerOptions): Promise<ManagedServer>;
export function connectOrSpawn(options?: ConnectOrSpawnOptions): Promise<ConnectedOrSpawnedServer>;

export function runRecipe(name: string, inputs: Record<string, unknown>, options?: {
  binary?: string; cwd?: string; outputSchema?: string; validateOnly?: boolean; repairOutput?: boolean;
}): Promise<Record<string, unknown>>;
