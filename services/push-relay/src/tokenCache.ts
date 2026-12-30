import { DurableObject } from "cloudflare:workers";
import type { RelayEnv } from "./env";
import { importEs256Key, importRs256Key, signEs256, signRs256 } from "./jwt";

export type TokenKind = "apns" | "fcm";

/** Apple rejects provider tokens refreshed more often than every 20 minutes and after 60 minutes. */
export const APNS_JWT_TTL_MS = 50 * 60_000;
/** Refresh the FCM OAuth token this long before it expires. */
export const FCM_REFRESH_MARGIN_MS = 5 * 60_000;
/** A per-isolate copy avoids a Durable Object round trip on every push. */
const LOCAL_COPY_MAX_MS = 5 * 60_000;
const OAUTH_URL = "https://oauth2.googleapis.com/token";
const FCM_SCOPE = "https://www.googleapis.com/auth/firebase.messaging";

interface Cached {
  value: string;
  /** Epoch ms after which the value must not be reused. */
  expiresAt: number;
}

/** Errors are returned, not thrown, so they do not surface as uncaught Durable Object exceptions. */
export type CacheResult = Cached | { error: string };

export interface ServiceAccount {
  client_email: string;
  private_key: string;
  project_id?: string;
}

export function parseServiceAccount(json: string | undefined): ServiceAccount | null {
  if (!json) return null;
  try {
    const sa = JSON.parse(json) as Partial<ServiceAccount>;
    if (typeof sa.client_email === "string" && typeof sa.private_key === "string") return sa as ServiceAccount;
  } catch {
    /* fall through */
  }
  return null;
}

/** Test hook: clears the per-isolate copies. */
const local: Partial<Record<TokenKind, Cached>> = {};
export function clearLocalTokenCopies(): void {
  delete local.apns;
  delete local.fcm;
}

/** Single global instance (`idFromName("global")`) holding the APNs JWT and FCM access token. */
export class TokenCache extends DurableObject<RelayEnv> {
  private inflight: Partial<Record<TokenKind, Promise<Cached>>> = {};

  async apnsJwt(): Promise<CacheResult> {
    return this.safely(() => this.get("apns", () => this.mintApns()));
  }

  async fcmAccessToken(): Promise<CacheResult> {
    return this.safely(() => this.get("fcm", () => this.mintFcm()));
  }

  private async safely(fn: () => Promise<Cached>): Promise<CacheResult> {
    try {
      return await fn();
    } catch (err) {
      return { error: err instanceof Error ? err.message : "token_unavailable" };
    }
  }

  async invalidate(kind: TokenKind): Promise<void> {
    await this.ctx.storage.delete(kind);
  }

  private async get(kind: TokenKind, mint: () => Promise<Cached>): Promise<Cached> {
    const stored = await this.ctx.storage.get<Cached>(kind);
    if (stored && stored.expiresAt > Date.now()) return stored;
    // Deduplicate concurrent minting (crypto/network awaits let other calls interleave).
    this.inflight[kind] ??= (async () => {
      try {
        const fresh = await mint();
        await this.ctx.storage.put(kind, fresh);
        return fresh;
      } finally {
        delete this.inflight[kind];
      }
    })();
    return this.inflight[kind]!;
  }

  private async mintApns(): Promise<Cached> {
    const { APNS_KEY_P8, APNS_KEY_ID, APNS_TEAM_ID } = this.env;
    if (!APNS_KEY_P8 || !APNS_KEY_ID || !APNS_TEAM_ID) throw new Error("apns_not_configured");
    const key = await importEs256Key(APNS_KEY_P8);
    const iat = Math.floor(Date.now() / 1000);
    const value = await signEs256(key, { kid: APNS_KEY_ID }, { iss: APNS_TEAM_ID, iat });
    return { value, expiresAt: Date.now() + APNS_JWT_TTL_MS };
  }

  private async mintFcm(): Promise<Cached> {
    const sa = parseServiceAccount(this.env.FCM_SERVICE_ACCOUNT_JSON);
    if (!sa) throw new Error("fcm_not_configured");
    const key = await importRs256Key(sa.private_key);
    const iat = Math.floor(Date.now() / 1000);
    const assertion = await signRs256(key, {}, { iss: sa.client_email, scope: FCM_SCOPE, aud: OAUTH_URL, iat, exp: iat + 3600 });
    const res = await fetch(OAUTH_URL, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion }),
      signal: AbortSignal.timeout(8000),
    });
    if (!res.ok) throw new Error(`fcm_oauth_${res.status}`);
    const body = (await res.json()) as { access_token?: string; expires_in?: number };
    if (!body.access_token) throw new Error("fcm_oauth_malformed");
    const lifetimeMs = (body.expires_in ?? 3600) * 1000;
    return { value: body.access_token, expiresAt: Date.now() + Math.max(0, lifetimeMs - FCM_REFRESH_MARGIN_MS) };
  }
}

function stub(env: RelayEnv) {
  return env.TOKEN_CACHE.get(env.TOKEN_CACHE.idFromName("global"));
}

/** Returns a valid upstream credential, using the isolate copy when still fresh. */
export async function getUpstreamToken(env: RelayEnv, kind: TokenKind): Promise<string> {
  const now = Date.now();
  const copy = local[kind];
  if (copy && copy.expiresAt > now) return copy.value;
  const fresh = kind === "apns" ? await stub(env).apnsJwt() : await stub(env).fcmAccessToken();
  if ("error" in fresh) throw new Error(fresh.error);
  local[kind] = { value: fresh.value, expiresAt: Math.min(fresh.expiresAt, now + LOCAL_COPY_MAX_MS) };
  return fresh.value;
}

export async function invalidateUpstreamToken(env: RelayEnv, kind: TokenKind): Promise<void> {
  delete local[kind];
  await stub(env).invalidate(kind);
}
