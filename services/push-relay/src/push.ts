import type { RelayEnv } from "./env";
import { intVar } from "./env";
import { verifyInstanceToken } from "./instanceToken";
import { rateLimit } from "./rateLimiter";
import { type PushOutcome, sendApns, sendFcm } from "./upstream";

export const MAX_PAYLOAD_BYTES = 4096;
const MAX_TTL_SECONDS = 30 * 24 * 3600;
const MAX_COLLAPSE_ID_BYTES = 64;
const encoder = new TextEncoder();

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json; charset=utf-8" } });
}

function rejected(reason: string): PushOutcome {
  return { result: "rejected", reason };
}

function bannedIds(env: RelayEnv): Set<string> {
  return new Set(
    env.BANNED_INSTANCES.split(",")
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean),
  );
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** One structured line per push: instance prefix, provider, result category. Never tokens or payload. */
function logPush(instanceId: string, provider: string, outcome: PushOutcome): void {
  console.log(
    JSON.stringify({ event: "push", instance: instanceId.slice(0, 8), provider, result: outcome.result, reason: outcome.reason }),
  );
}

export async function handlePush(request: Request, env: RelayEnv): Promise<Response> {
  const auth = request.headers.get("authorization") ?? "";
  const bearer = /^Bearer\s+(\S+)$/i.exec(auth)?.[1];
  const identity = bearer && env.RELAY_SECRET ? await verifyInstanceToken(env.RELAY_SECRET, bearer) : null;
  if (!identity) return json({ error: "invalid_instance" }, 401);
  if (bannedIds(env).has(identity.instanceId)) return json({ error: "instance_banned" }, 403);

  const respond = (outcome: PushOutcome, provider = "unknown") => {
    logPush(identity.instanceId, provider, outcome);
    return json(outcome);
  };

  if (identity.termsVersion < intVar(env.MIN_TERMS_VERSION, 1)) {
    return respond(rejected("terms_outdated"));
  }
  const limit = await rateLimit(env, `inst:${identity.instanceId}`, intVar(env.PUSH_LIMIT_PER_MINUTE, 600), 60_000);
  if (!limit.allowed) {
    return respond({ result: "retry", reason: "rate_limited", retryAfterSeconds: limit.retryAfterSeconds });
  }

  let body: unknown;
  try {
    body = await request.json();
  } catch {
    return json({ error: "invalid_request" }, 400);
  }
  if (!isRecord(body)) return json({ error: "invalid_request" }, 400);

  const provider = body.provider;
  if (provider !== "apns" && provider !== "fcm") return respond(rejected("invalid_request"));
  const token = body.token;
  if (typeof token !== "string" || token.length === 0 || token.length > 4096) return respond(rejected("invalid_request"), provider);
  const priority = body.priority;
  if (priority !== "high" && priority !== "normal") return respond(rejected("invalid_request"), provider);
  const ttl = body.ttlSeconds;
  if (typeof ttl !== "number" || !Number.isFinite(ttl) || ttl < 0) return respond(rejected("invalid_request"), provider);
  const ttlSeconds = Math.min(Math.floor(ttl), MAX_TTL_SECONDS);
  const collapseId = body.collapseId;
  if (collapseId !== undefined && collapseId !== null) {
    if (typeof collapseId !== "string" || encoder.encode(collapseId).length > MAX_COLLAPSE_ID_BYTES) {
      return respond(rejected("invalid_request"), provider);
    }
  }
  const collapse = typeof collapseId === "string" && collapseId ? collapseId : undefined;

  if (provider === "apns") {
    const topic = body.apnsTopic;
    const allowed = env.APNS_TOPICS.split(",").map((s) => s.trim()).filter(Boolean);
    if (typeof topic !== "string" || !allowed.includes(topic)) return respond(rejected("topic_not_allowed"), provider);
    if (body.apnsPayload === undefined || body.apnsPayload === null) return respond(rejected("invalid_request"), provider);
    if (encoder.encode(JSON.stringify(body.apnsPayload)).length > MAX_PAYLOAD_BYTES) {
      return respond(rejected("payload_too_large"), provider);
    }
    if (!isRecord(body.apnsPayload)) return respond(rejected("invalid_request"), provider);
    const environment = body.apnsEnvironment ?? "production";
    const pushType = body.apnsPushType ?? "alert";
    if (environment !== "production" && environment !== "development") return respond(rejected("invalid_request"), provider);
    if (pushType !== "alert" && pushType !== "background") return respond(rejected("invalid_request"), provider);
    // The token is interpolated into the upstream URL path, so it must be strictly hexadecimal.
    if (!/^[0-9a-fA-F]+$/.test(token)) return respond({ result: "invalid_token", reason: "malformed_token" }, provider);
    return respond(
      await sendApns(env, { token, environment, topic, pushType, priority, collapseId: collapse, ttlSeconds, payload: body.apnsPayload }),
      provider,
    );
  }

  const data = body.fcmData;
  if (data === undefined || data === null) return respond(rejected("invalid_request"), provider);
  if (encoder.encode(JSON.stringify(data)).length > MAX_PAYLOAD_BYTES) return respond(rejected("payload_too_large"), provider);
  if (!isRecord(data) || !Object.values(data).every((v) => typeof v === "string")) {
    return respond(rejected("invalid_request"), provider);
  }
  return respond(
    await sendFcm(env, { token, priority, collapseId: collapse, ttlSeconds, data: data as Record<string, string> }),
    provider,
  );
}
