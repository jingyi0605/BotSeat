import type { RelayEnv } from "./env";
import { intVar } from "./env";
import { issueInstanceToken } from "./instanceToken";
import { handlePush, json } from "./push";
import { hashKey, rateLimit } from "./rateLimiter";
import { importEs256Key, importRs256Key } from "./jwt";
import { parseServiceAccount } from "./tokenCache";
import { SUMMARY } from "./terms/content";
import { pickLang, renderPage } from "./terms/pages";
import { resolveFcmProject } from "./upstream";
import { RELAY_VERSION } from "./version";

export { RateLimiter } from "./rateLimiter";
export { TokenCache } from "./tokenCache";

async function handleTerms(request: Request, env: RelayEnv): Promise<Response> {
  const origin = new URL(request.url).origin;
  return json({
    version: intVar(env.TERMS_VERSION, 1),
    minVersion: intVar(env.MIN_TERMS_VERSION, 1),
    summary: SUMMARY,
    termsUrl: `${origin}/terms`,
    privacyUrl: `${origin}/privacy`,
  });
}

async function handleRegister(request: Request, env: RelayEnv): Promise<Response> {
  if (!env.RELAY_SECRET) return json({ error: "relay_misconfigured" }, 500);
  let body: unknown;
  try {
    body = await request.json();
  } catch {
    return json({ error: "invalid_request" }, 400);
  }
  const accepted = (body as { acceptedTermsVersion?: unknown } | null)?.acceptedTermsVersion;
  if (typeof accepted !== "number" || !Number.isInteger(accepted) || accepted < 0 || accepted > 0xffff) {
    return json({ error: "invalid_request" }, 400);
  }
  if (accepted < intVar(env.MIN_TERMS_VERSION, 1)) return json({ error: "terms_not_accepted" }, 412);

  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const limit = await rateLimit(
    env,
    `ip:${await hashKey(ip)}`,
    intVar(env.REGISTER_LIMIT_PER_HOUR, 20),
    3600_000,
  );
  if (!limit.allowed) {
    return new Response(JSON.stringify({ error: "registration_rate_limited" }), {
      status: 429,
      headers: { "content-type": "application/json; charset=utf-8", "retry-after": String(limit.retryAfterSeconds) },
    });
  }
  const issued = await issueInstanceToken(env.RELAY_SECRET, accepted);
  return json({ instanceId: issued.instanceId, instanceToken: issued.instanceToken }, 201);
}

async function handleHealth(env: RelayEnv): Promise<Response> {
  let apns = false;
  if (env.APNS_KEY_P8 && env.APNS_KEY_ID && env.APNS_TEAM_ID) {
    apns = await importEs256Key(env.APNS_KEY_P8).then(() => true, () => false);
  }
  let fcm = false;
  const sa = parseServiceAccount(env.FCM_SERVICE_ACCOUNT_JSON);
  if (sa && resolveFcmProject(env)) {
    fcm = await importRs256Key(sa.private_key).then(() => true, () => false);
  }
  return json({
    ok: Boolean(env.RELAY_SECRET),
    apns,
    fcm,
    termsVersion: intVar(env.TERMS_VERSION, 1),
    version: RELAY_VERSION,
  });
}

export default {
  async fetch(request: Request, env: RelayEnv): Promise<Response> {
    const url = new URL(request.url);
    const { pathname } = url;
    const method = request.method;
    try {
      if (method === "GET" && pathname === "/v1/terms") return await handleTerms(request, env);
      if (method === "GET" && (pathname === "/terms" || pathname === "/privacy")) {
        const lang = pickLang(request.headers.get("accept-language"), url.searchParams.get("lang"));
        return new Response(renderPage(pathname === "/terms" ? "terms" : "privacy", lang), {
          headers: { "content-type": "text/html; charset=utf-8", "cache-control": "public, max-age=300", vary: "accept-language" },
        });
      }
      if (method === "POST" && pathname === "/v1/instances") return await handleRegister(request, env);
      if (method === "POST" && pathname === "/v1/push") return await handlePush(request, env);
      if (method === "GET" && pathname === "/v1/health") return await handleHealth(env);
    } catch {
      // Never surface internals (they could include upstream details).
      console.log(JSON.stringify({ event: "error", path: pathname }));
      return json({ error: "internal_error" }, 500);
    }
    return json({ error: "not_found" }, 404);
  },
} satisfies ExportedHandler<RelayEnv>;
