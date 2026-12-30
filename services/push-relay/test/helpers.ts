import { env as testEnv } from "cloudflare:test";
import { vi } from "vitest";
import worker from "../src/index";
import type { RelayEnv } from "../src/env";
import { clearLocalTokenCopies } from "../src/tokenCache";

export type TestEnv = RelayEnv & { TEST_APNS_PUBLIC_KEY: string; TEST_FCM_PUBLIC_KEY: string };
export const baseEnv = testEnv as unknown as TestEnv;

export const APNS_TOKEN = "ab12cd34ef56ab12cd34ef56ab12cd34ef56ab12cd34ef56ab12cd34ef56ab12";
export const FCM_TOKEN = "fcm-device-token-SECRET-9f8e7d6c5b4a";
export const ENC = "ZW5jLXNlY3JldC1wYXlsb2FkLWRvLW5vdC1sb2c";

export interface Call {
  url: string;
  method: string;
  headers: Headers;
  body: string;
}

export type UpstreamHandler = (call: Call) => Response | Promise<Response>;

/** Replaces global fetch (Worker and Durable Objects share the isolate) and records calls. */
export function mockUpstream(handler: UpstreamHandler): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const req = new Request(input, init);
    const call = { url: req.url, method: req.method, headers: req.headers, body: await req.text() };
    calls.push(call);
    return handler(call);
  });
  return calls;
}

/** Drops the per-isolate copies only (the Durable Object keeps its tokens). */
export function resetCaches(): void {
  clearLocalTokenCopies();
}

/** Drops both the isolate copies and the Durable Object's stored tokens. */
export async function resetAllTokens(): Promise<void> {
  clearLocalTokenCopies();
  const stub = baseEnv.TOKEN_CACHE.get(baseEnv.TOKEN_CACHE.idFromName("global"));
  await stub.invalidate("apns");
  await stub.invalidate("fcm");
}

export async function call(
  path: string,
  init: RequestInit & { env?: Partial<TestEnv> } = {},
): Promise<Response> {
  const { env, ...rest } = init;
  const request = new Request(`https://push.botseat.cc${path}`, rest);
  return worker.fetch(request, { ...baseEnv, ...env } as RelayEnv);
}

let ipCounter = 0;
export function uniqueIp(): string {
  ipCounter++;
  return `203.0.113.${ipCounter % 250}-${ipCounter}`;
}

export async function register(
  version = 1,
  env: Partial<TestEnv> = {},
): Promise<{ instanceId: string; instanceToken: string }> {
  const res = await call("/v1/instances", {
    method: "POST",
    env,
    headers: { "cf-connecting-ip": uniqueIp() },
    body: JSON.stringify({ acceptedTermsVersion: version, client: "botseat-server", version: "0.1.0" }),
  });
  if (res.status !== 201) throw new Error(`register failed: ${res.status}`);
  return res.json();
}

export function apnsRequest(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    provider: "apns",
    token: APNS_TOKEN,
    apnsEnvironment: "production",
    apnsTopic: "dev.botseat.mobile",
    apnsPushType: "alert",
    priority: "high",
    collapseId: "thread-1",
    ttlSeconds: 86400,
    apnsPayload: {
      aps: { alert: { "loc-key": "PUSH_GENERIC_BODY" }, "mutable-content": 1 },
      bs: { v: 1, sc: "scope", kv: 1, enc: ENC },
    },
    ...overrides,
  };
}

export function fcmRequest(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    provider: "fcm",
    token: FCM_TOKEN,
    priority: "high",
    collapseId: "thread-1",
    ttlSeconds: 3600,
    fcmData: { bs_v: "1", bs_sc: "scope", bs_kv: "1", bs_enc: ENC },
    ...overrides,
  };
}

export function push(
  instanceToken: string | null,
  body: unknown,
  env: Partial<TestEnv> = {},
): Promise<Response> {
  const headers: Record<string, string> = {};
  if (instanceToken) headers.authorization = `Bearer ${instanceToken}`;
  return call("/v1/push", { method: "POST", headers, body: JSON.stringify(body), env });
}

export const jsonResponse = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

export const isOauth = (c: Call) => c.url === "https://oauth2.googleapis.com/token";
