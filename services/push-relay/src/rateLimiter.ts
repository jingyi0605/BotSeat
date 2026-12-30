import { DurableObject } from "cloudflare:workers";
import type { RelayEnv } from "./env";

export interface HitResult {
  allowed: boolean;
  retryAfterSeconds: number;
}

/** Fixed-window counter; one Durable Object per key (`ip:<hash>` / `inst:<id>`). Counters only. */
export class RateLimiter extends DurableObject<RelayEnv> {
  async hit(limit: number, windowMs: number): Promise<HitResult> {
    const now = Date.now();
    let state = await this.ctx.storage.get<{ start: number; count: number }>("w");
    if (!state || now >= state.start + windowMs) {
      state = { start: now, count: 0 };
      await this.ctx.storage.setAlarm(now + windowMs);
    }
    state.count++;
    await this.ctx.storage.put("w", state);
    if (state.count > limit) {
      return { allowed: false, retryAfterSeconds: Math.max(1, Math.ceil((state.start + windowMs - now) / 1000)) };
    }
    return { allowed: true, retryAfterSeconds: 0 };
  }

  async alarm(): Promise<void> {
    await this.ctx.storage.deleteAll();
  }
}

export async function rateLimit(env: RelayEnv, key: string, limit: number, windowMs: number): Promise<HitResult> {
  const stub = env.RATE_LIMITER.get(env.RATE_LIMITER.idFromName(key));
  return stub.hit(limit, windowMs);
}

export async function hashKey(value: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value)));
  return [...digest.slice(0, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
}
