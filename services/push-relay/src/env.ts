/** Worker bindings, vars and secrets. Keep in sync with `wrangler.jsonc` and README.md. */
export interface RelayEnv {
  TOKEN_CACHE: DurableObjectNamespace<import("./tokenCache").TokenCache>;
  RATE_LIMITER: DurableObjectNamespace<import("./rateLimiter").RateLimiter>;

  // vars
  TERMS_VERSION: string;
  MIN_TERMS_VERSION: string;
  BANNED_INSTANCES: string;
  APNS_TOPICS: string;
  FCM_PROJECT_ID: string;
  REGISTER_LIMIT_PER_HOUR: string;
  PUSH_LIMIT_PER_MINUTE: string;

  // secrets (optional so a partially configured deployment still boots and /v1/health reports it)
  RELAY_SECRET?: string;
  APNS_KEY_P8?: string;
  APNS_KEY_ID?: string;
  APNS_TEAM_ID?: string;
  FCM_SERVICE_ACCOUNT_JSON?: string;
}

declare global {
  namespace Cloudflare {
    interface Env extends RelayEnv {}
  }
}

export function intVar(value: string | undefined, fallback: number): number {
  const n = Number.parseInt(value ?? "", 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
}
