import type { RelayEnv } from "./env";
import { getUpstreamToken, invalidateUpstreamToken, parseServiceAccount } from "./tokenCache";

export type PushResult = "delivered" | "invalid_token" | "retry" | "rejected";

export interface PushOutcome {
  result: PushResult;
  reason?: string;
  retryAfterSeconds?: number;
}

export interface ApnsRequest {
  token: string;
  environment: "production" | "development";
  topic: string;
  pushType: string;
  priority: "high" | "normal";
  collapseId?: string;
  ttlSeconds: number;
  payload: unknown;
}

export interface FcmRequest {
  token: string;
  priority: "high" | "normal";
  collapseId?: string;
  ttlSeconds: number;
  data: Record<string, string>;
}

const UPSTREAM_TIMEOUT_MS = 8000;
const NOT_CONFIGURED_RETRY_SECONDS = 300;

function retryAfter(res: Response): number | undefined {
  const raw = res.headers.get("retry-after");
  const n = raw === null ? Number.NaN : Number.parseInt(raw, 10);
  return Number.isFinite(n) && n >= 0 ? n : undefined;
}

function retryOutcome(reason: string, res?: Response): PushOutcome {
  const after = res ? retryAfter(res) : undefined;
  return after === undefined ? { result: "retry", reason } : { result: "retry", reason, retryAfterSeconds: after };
}

async function jsonBody(res: Response): Promise<any> {
  try {
    return await res.json();
  } catch {
    return null;
  }
}

function isUpstreamTransient(status: number): boolean {
  return status === 429 || status >= 500;
}

export async function sendApns(env: RelayEnv, req: ApnsRequest): Promise<PushOutcome> {
  let jwt: string;
  try {
    jwt = await getUpstreamToken(env, "apns");
  } catch {
    return { result: "retry", reason: "apns_not_configured", retryAfterSeconds: NOT_CONFIGURED_RETRY_SECONDS };
  }
  const host = req.environment === "development" ? "api.sandbox.push.apple.com" : "api.push.apple.com";
  const headers: Record<string, string> = {
    authorization: `bearer ${jwt}`,
    "apns-topic": req.topic,
    "apns-push-type": req.pushType,
    "apns-priority": req.priority === "high" ? "10" : "5",
    "apns-expiration": String(Math.floor(Date.now() / 1000) + req.ttlSeconds),
    "content-type": "application/json",
  };
  if (req.collapseId) headers["apns-collapse-id"] = req.collapseId;

  let res: Response;
  try {
    res = await fetch(`https://${host}/3/device/${req.token}`, {
      method: "POST",
      headers,
      body: JSON.stringify(req.payload),
      signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
    });
  } catch {
    return { result: "retry", reason: "upstream_unreachable" };
  }
  if (res.status === 200) return { result: "delivered" };
  const reason: string | undefined = (await jsonBody(res))?.reason;
  if (res.status === 410) return { result: "invalid_token", reason: reason ?? "Unregistered" };
  if (res.status === 400 && (reason === "BadDeviceToken" || reason === "DeviceTokenNotForTopic")) {
    return { result: "invalid_token", reason };
  }
  if (res.status === 403 && (reason === "ExpiredProviderToken" || reason === "InvalidProviderToken")) {
    await invalidateUpstreamToken(env, "apns");
    return { result: "retry", reason };
  }
  if (isUpstreamTransient(res.status)) return retryOutcome(reason ?? `apns_${res.status}`, res);
  return { result: "rejected", reason: reason ?? `apns_${res.status}` };
}

export function resolveFcmProject(env: RelayEnv): string | null {
  return env.FCM_PROJECT_ID || parseServiceAccount(env.FCM_SERVICE_ACCOUNT_JSON)?.project_id || null;
}

export async function sendFcm(env: RelayEnv, req: FcmRequest): Promise<PushOutcome> {
  const project = resolveFcmProject(env);
  let accessToken: string;
  try {
    if (!project) throw new Error("fcm_not_configured");
    accessToken = await getUpstreamToken(env, "fcm");
  } catch (err) {
    const reason = err instanceof Error && err.message === "fcm_not_configured" ? "fcm_not_configured" : "fcm_auth_unavailable";
    return { result: "retry", reason, retryAfterSeconds: NOT_CONFIGURED_RETRY_SECONDS };
  }
  const android: Record<string, unknown> = {
    priority: req.priority === "high" ? "HIGH" : "NORMAL",
    ttl: `${req.ttlSeconds}s`,
  };
  if (req.collapseId) android.collapse_key = req.collapseId;

  let res: Response;
  try {
    res = await fetch(`https://fcm.googleapis.com/v1/projects/${encodeURIComponent(project!)}/messages:send`, {
      method: "POST",
      headers: { authorization: `Bearer ${accessToken}`, "content-type": "application/json" },
      body: JSON.stringify({ message: { token: req.token, data: req.data, android } }),
      signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
    });
  } catch {
    return { result: "retry", reason: "upstream_unreachable" };
  }
  if (res.status === 200) return { result: "delivered" };
  const err = (await jsonBody(res))?.error ?? {};
  const status: string = typeof err.status === "string" ? err.status : `fcm_${res.status}`;
  const detailCode: string | undefined = Array.isArray(err.details)
    ? err.details.find((d: any) => typeof d?.errorCode === "string")?.errorCode
    : undefined;
  const message = typeof err.message === "string" ? err.message.toLowerCase() : "";
  if (res.status === 404 || detailCode === "UNREGISTERED" || status === "NOT_FOUND") {
    return { result: "invalid_token", reason: detailCode ?? "UNREGISTERED" };
  }
  if (detailCode === "SENDER_ID_MISMATCH") return { result: "invalid_token", reason: detailCode };
  if (res.status === 400 && status === "INVALID_ARGUMENT" && message.includes("token")) {
    return { result: "invalid_token", reason: "INVALID_ARGUMENT" };
  }
  if (res.status === 401) {
    await invalidateUpstreamToken(env, "fcm");
    return { result: "retry", reason: "fcm_auth_expired" };
  }
  if (isUpstreamTransient(res.status)) return retryOutcome(detailCode ?? status, res);
  return { result: "rejected", reason: detailCode ?? status };
}
