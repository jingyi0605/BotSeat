import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { base64urlDecode, base64urlEncode } from "../src/encoding";
import { issueInstanceToken, verifyInstanceToken } from "../src/instanceToken";
import { apnsRequest, call, push, register, resetCaches } from "./helpers";

beforeEach(resetCaches);
afterEach(() => vi.unstubAllGlobals());

describe("instance token", () => {
  it("issues a 50-byte token that verifies and carries the terms version", async () => {
    const issued = await issueInstanceToken("secret", 7);
    const raw = base64urlDecode(issued.instanceToken)!;
    expect(raw.length).toBe(50);
    expect(issued.instanceToken).not.toMatch(/[=+/]/);
    expect(issued.instanceId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(await verifyInstanceToken("secret", issued.instanceToken)).toEqual({ instanceId: issued.instanceId, termsVersion: 7 });
  });

  it("rejects tampered ids, versions, macs, other secrets and garbage", async () => {
    const { instanceToken } = await issueInstanceToken("secret", 1);
    const raw = base64urlDecode(instanceToken)!;
    for (const index of [0, 16, 17, 20, 49]) {
      const copy = raw.slice();
      copy[index]! ^= 0x01;
      expect(await verifyInstanceToken("secret", base64urlEncode(copy))).toBeNull();
    }
    expect(await verifyInstanceToken("other", instanceToken)).toBeNull();
    expect(await verifyInstanceToken("secret", base64urlEncode(raw.slice(0, 49)))).toBeNull();
    expect(await verifyInstanceToken("secret", "not base64!")).toBeNull();
    expect(await verifyInstanceToken("secret", "")).toBeNull();
  });

  it("matches the documented mac layout", async () => {
    const { instanceToken } = await issueInstanceToken("s3", 0x0102);
    const raw = base64urlDecode(instanceToken)!;
    expect([raw[16], raw[17]]).toEqual([1, 2]);
    const key = await crypto.subtle.importKey("raw", new TextEncoder().encode("s3"), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const prefix = new TextEncoder().encode("botseat-relay-instance:");
    const msg = new Uint8Array([...prefix, ...raw.slice(0, 18)]);
    const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, msg));
    expect([...mac]).toEqual([...raw.slice(18)]);
  });
});

describe("POST /v1/instances", () => {
  it("returns 201 with a usable token", async () => {
    const reg = await register();
    expect(reg.instanceId).toMatch(/^[0-9a-f-]{36}$/);
    // The issued token must authenticate a push (fails later on missing body fields, not with 401).
    const res = await push(reg.instanceToken, { provider: "x" });
    expect(res.status).toBe(200);
  });

  it("returns 412 terms_not_accepted below MIN_TERMS_VERSION", async () => {
    const res = await call("/v1/instances", {
      method: "POST",
      env: { MIN_TERMS_VERSION: "2" },
      body: JSON.stringify({ acceptedTermsVersion: 1, client: "c", version: "v" }),
    });
    expect(res.status).toBe(412);
    expect(await res.json()).toEqual({ error: "terms_not_accepted" });
  });

  it("rejects malformed bodies with 400", async () => {
    expect((await call("/v1/instances", { method: "POST", body: "nope" })).status).toBe(400);
    expect((await call("/v1/instances", { method: "POST", body: "{}" })).status).toBe(400);
  });

  it("rate limits per source IP", async () => {
    const ip = "198.51.100.77";
    const send = () =>
      call("/v1/instances", {
        method: "POST",
        env: { REGISTER_LIMIT_PER_HOUR: "2" },
        headers: { "cf-connecting-ip": ip },
        body: JSON.stringify({ acceptedTermsVersion: 1, client: "c", version: "v" }),
      });
    expect((await send()).status).toBe(201);
    expect((await send()).status).toBe(201);
    const limited = await send();
    expect(limited.status).toBe(429);
    expect(await limited.json()).toEqual({ error: "registration_rate_limited" });
    expect(Number(limited.headers.get("retry-after"))).toBeGreaterThan(0);
    // A different IP is unaffected.
    const other = await call("/v1/instances", {
      method: "POST",
      env: { REGISTER_LIMIT_PER_HOUR: "2" },
      headers: { "cf-connecting-ip": "198.51.100.78" },
      body: JSON.stringify({ acceptedTermsVersion: 1, client: "c", version: "v" }),
    });
    expect(other.status).toBe(201);
  });
});

describe("push admission", () => {
  it("401 for missing, malformed and forged credentials", async () => {
    for (const token of [null, "garbage", "A".repeat(67)]) {
      const res = await push(token, apnsRequest());
      expect(res.status).toBe(401);
      expect(await res.json()).toEqual({ error: "invalid_instance" });
    }
  });

  it("403 for banned instances", async () => {
    const reg = await register();
    const res = await push(reg.instanceToken, apnsRequest(), { BANNED_INSTANCES: `x, ${reg.instanceId.toUpperCase()}` });
    expect(res.status).toBe(403);
    expect(await res.json()).toEqual({ error: "instance_banned" });
  });

  it("returns rejected/terms_outdated once MIN_TERMS_VERSION is raised", async () => {
    const reg = await register(1);
    const res = await push(reg.instanceToken, apnsRequest(), { MIN_TERMS_VERSION: "2", TERMS_VERSION: "2" });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ result: "rejected", reason: "terms_outdated" });
  });

  it("applies the per-instance per-minute limit", async () => {
    const reg = await register();
    const other = await register();
    const send = (t: string) => push(t, { provider: "bogus" }, { PUSH_LIMIT_PER_MINUTE: "2" });
    expect((await (await send(reg.instanceToken)).json() as any).reason).toBe("invalid_request");
    expect((await (await send(reg.instanceToken)).json() as any).reason).toBe("invalid_request");
    const limited = (await (await send(reg.instanceToken)).json()) as any;
    expect(limited.result).toBe("retry");
    expect(limited.reason).toBe("rate_limited");
    expect(limited.retryAfterSeconds).toBeGreaterThan(0);
    expect(limited.retryAfterSeconds).toBeLessThanOrEqual(60);
    expect(((await (await send(other.instanceToken)).json()) as any).reason).toBe("invalid_request");
  });
});
