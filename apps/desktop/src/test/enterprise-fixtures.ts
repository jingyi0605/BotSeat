import { vi } from "vitest";
import type { WorkspaceApi } from "../lib/api-client";
import { BotSeatApiError } from "../lib/api-client";
import { ENT_EN_US, type EntKey } from "../i18n/enterprise";

export type RouteHandler = (call: {
  method: string;
  path: string;
  body: unknown;
  headers?: Record<string, string>;
}) => unknown;

export interface FakeCall {
  method: string;
  path: string;
  body: unknown;
  headers?: Record<string, string>;
}

/** English copy lookup so tests assert on the same strings the UI renders. */
export const T = (key: EntKey): string => ENT_EN_US[key];

/**
 * Minimal `WorkspaceApi` exposing only the generic request helpers the enterprise client needs.
 * Routes are matched as `"METHOD /path"` (query string included when the route lists it, otherwise stripped).
 */
export function fakeEnterpriseApi(
  routes: Record<string, RouteHandler | unknown>,
  opts?: { authToken?: string | null },
) {
  const calls: FakeCall[] = [];
  const normalizeHeaders = (raw?: HeadersInit): Record<string, string> | undefined => {
    if (!raw) return undefined;
    if (raw instanceof Headers) {
      const out: Record<string, string> = {};
      raw.forEach((v, k) => {
        out[k.toLowerCase()] = v;
      });
      return out;
    }
    if (Array.isArray(raw)) {
      return Object.fromEntries(raw.map(([k, v]) => [k.toLowerCase(), v]));
    }
    return Object.fromEntries(
      Object.entries(raw).map(([k, v]) => [k.toLowerCase(), String(v)]),
    );
  };
  const resolve = (method: string, path: string, body: unknown, headers?: Record<string, string>) => {
    calls.push({ method, path, body, headers });
    const bare = path.split("?")[0];
    const handler = routes[`${method} ${path}`] ?? routes[`${method} ${bare}`];
    if (handler === undefined) {
      throw new BotSeatApiError({ status: 404, code: "not_found", message: `no fake route ${method} ${path}` });
    }
    return typeof handler === "function"
      ? (handler as RouteHandler)({ method, path, body, headers })
      : handler;
  };
  const parse = (init?: RequestInit) => {
    const raw = init?.body;
    if (typeof raw === "string") {
      try {
        return JSON.parse(raw);
      } catch {
        return raw;
      }
    }
    return raw;
  };
  const api = {
    requestJson: vi.fn(async (path: string, init?: RequestInit) =>
      resolve((init?.method ?? "GET").toUpperCase(), path, parse(init), normalizeHeaders(init?.headers)),
    ),
    requestRaw: vi.fn(async (path: string, init?: RequestInit) => {
      const value = resolve(
        (init?.method ?? "GET").toUpperCase(),
        path,
        parse(init),
        normalizeHeaders(init?.headers),
      );
      return value as Response;
    }),
    getAuthToken: vi.fn(() => opts?.authToken ?? null),
  } as unknown as WorkspaceApi;
  const find = (method: string, pathPrefix: string) =>
    calls.filter((c) => c.method === method && c.path.startsWith(pathPrefix));
  return { api, calls, find };
}

export function apiError(status: number, code: string, message = code, details?: unknown) {
  return new BotSeatApiError({ status, code, message, details });
}

/** A snake_case delegation row exactly like the server serializes it. */
export function delegationRow(over: Record<string, unknown> = {}) {
  return {
    id: "d-1",
    hub_delegation_id: "hub-d-1",
    direction: "inbound",
    idempotency_key: "k",
    enterprise_id: "ent",
    origin_initiator_user_id: "alice",
    origin_outcome_ref: "oc-1",
    origin_scope_ceiling: {
      originInitiatorUserId: "alice",
      originOutcomeRef: "oc-1",
      originScopeCeiling: { allowedResources: ["doc:*"], maxForwardDepth: 2 },
      hopCount: 0,
      visitedUserIds: ["alice"],
    },
    sender_user_id: "alice",
    recipient_user_id: "bob",
    status: "pending_acceptance",
    acceptance_lock_version: 1,
    payload: { raw: { title: "Prepare report", instructions: "Summarize Q3", riskLevel: "low" } },
    created_at: "2026-12-20T08:00:00Z",
    updated_at: "2026-12-20T08:00:00Z",
    ...over,
  };
}
