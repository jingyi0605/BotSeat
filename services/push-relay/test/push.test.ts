import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { signStats } from "../src/jwt";
import {
  APNS_TOKEN, ENC, FCM_TOKEN, apnsRequest, baseEnv, fcmRequest, isOauth, jsonResponse, mockUpstream, push, register,
  resetAllTokens, resetCaches,
} from "./helpers";

let token: string;
beforeEach(async () => {
  await resetAllTokens();
  token = (await register()).instanceToken;
});
afterEach(() => vi.unstubAllGlobals());

const body = async (res: Response) => (await res.json()) as Record<string, unknown>;

describe("request validation", () => {
  it("rejects topics outside the allowlist without calling upstream", async () => {
    const calls = mockUpstream(() => jsonResponse(200, {}));
    const res = await push(token, apnsRequest({ apnsTopic: "evil.app" }));
    expect(await body(res)).toEqual({ result: "rejected", reason: "topic_not_allowed" });
    expect(calls).toHaveLength(0);
  });

  it("accepts a topic added to the allowlist", async () => {
    mockUpstream(() => jsonResponse(200, {}));
    const res = await push(token, apnsRequest({ apnsTopic: "dev.botseat.mobile.beta" }), {
      APNS_TOPICS: "dev.botseat.mobile, dev.botseat.mobile.beta",
    });
    expect((await body(res)).result).toBe("delivered");
  });

  it("enforces the 4096 byte limit exactly", async () => {
    const calls = mockUpstream(() => jsonResponse(200, {}));
    const sized = (n: number) => {
      const base = JSON.stringify({ pad: "" }).length;
      return { pad: "x".repeat(n - base) };
    };
    const ok = await push(token, apnsRequest({ apnsPayload: sized(4096) }));
    expect((await body(ok)).result).toBe("delivered");
    const big = await push(token, apnsRequest({ apnsPayload: sized(4097) }));
    expect(await body(big)).toEqual({ result: "rejected", reason: "payload_too_large" });
    expect(calls).toHaveLength(1);
    const bigFcm = await push(token, fcmRequest({ fcmData: { bs_enc: "x".repeat(5000) } }));
    expect(await body(bigFcm)).toEqual({ result: "rejected", reason: "payload_too_large" });
  });

  it("rejects requests missing the provider payload", async () => {
    mockUpstream(() => jsonResponse(200, {}));
    expect(await body(await push(token, apnsRequest({ apnsPayload: undefined })))).toEqual({ result: "rejected", reason: "invalid_request" });
    expect(await body(await push(token, fcmRequest({ fcmData: undefined })))).toEqual({ result: "rejected", reason: "invalid_request" });
    expect(await body(await push(token, fcmRequest({ fcmData: { a: 1 } })))).toEqual({ result: "rejected", reason: "invalid_request" });
  });

  it("refuses non-hex APNs tokens so they cannot alter the upstream URL", async () => {
    const calls = mockUpstream(() => jsonResponse(200, {}));
    const res = await push(token, apnsRequest({ token: "../../v2/x?y" }));
    expect((await body(res)).result).toBe("invalid_token");
    expect(calls).toHaveLength(0);
  });

  it("answers 400 for non-JSON bodies", async () => {
    const res = await push(token, "not json" as unknown);
    expect(res.status).toBe(400);
  });
});

describe("APNs", () => {
  it("delivers with the documented URL, headers and a verifiable ES256 JWT", async () => {
    const calls = mockUpstream(() => jsonResponse(200, {}));
    const res = await push(token, apnsRequest());
    expect(await body(res)).toEqual({ result: "delivered" });
    const c = calls[0]!;
    expect(c.url).toBe(`https://api.push.apple.com/3/device/${APNS_TOKEN}`);
    expect(c.headers.get("apns-topic")).toBe("dev.botseat.mobile");
    expect(c.headers.get("apns-push-type")).toBe("alert");
    expect(c.headers.get("apns-priority")).toBe("10");
    expect(c.headers.get("apns-collapse-id")).toBe("thread-1");
    const exp = Number(c.headers.get("apns-expiration"));
    expect(Math.abs(exp - (Date.now() / 1000 + 86400))).toBeLessThan(30);
    expect(JSON.parse(c.body).bs.enc).toBe(ENC);

    const jwt = c.headers.get("authorization")!.replace(/^bearer /, "");
    const [h, p, s] = jwt.split(".") as [string, string, string];
    const dec = (x: string) => JSON.parse(atob(x.replace(/-/g, "+").replace(/_/g, "/")));
    expect(dec(h)).toEqual({ alg: "ES256", kid: "KEYID12345" });
    expect(dec(p).iss).toBe("TEAMID1234");
    const sig = Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(s.length / 4) * 4, "=")), (ch) => ch.charCodeAt(0));
    expect(sig.length).toBe(64); // raw r||s, not DER
    const spki = Uint8Array.from(atob(baseEnv.TEST_APNS_PUBLIC_KEY.replace(/-----[^-]+-----|\s/g, "")), (ch) => ch.charCodeAt(0));
    const pub = await crypto.subtle.importKey("spki", spki, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
    expect(await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, pub, sig, new TextEncoder().encode(`${h}.${p}`))).toBe(true);
  });

  it("uses the sandbox host, normal priority and push type for development", async () => {
    const calls = mockUpstream(() => jsonResponse(200, {}));
    await push(token, apnsRequest({ apnsEnvironment: "development", priority: "normal", apnsPushType: "background", collapseId: undefined }));
    expect(calls[0]!.url).toContain("https://api.sandbox.push.apple.com/3/device/");
    expect(calls[0]!.headers.get("apns-priority")).toBe("5");
    expect(calls[0]!.headers.get("apns-push-type")).toBe("background");
    expect(calls[0]!.headers.has("apns-collapse-id")).toBe(false);
  });

  it("maps upstream results", async () => {
    const cases: Array<[Response, Record<string, unknown>]> = [
      [jsonResponse(410, { reason: "Unregistered" }), { result: "invalid_token", reason: "Unregistered" }],
      [jsonResponse(400, { reason: "BadDeviceToken" }), { result: "invalid_token", reason: "BadDeviceToken" }],
      [jsonResponse(400, { reason: "DeviceTokenNotForTopic" }), { result: "invalid_token", reason: "DeviceTokenNotForTopic" }],
      [jsonResponse(429, { reason: "TooManyRequests" }, { "retry-after": "42" }), { result: "retry", reason: "TooManyRequests", retryAfterSeconds: 42 }],
      [jsonResponse(500, { reason: "InternalServerError" }), { result: "retry", reason: "InternalServerError" }],
      [jsonResponse(503, {}, { "retry-after": "7" }), { result: "retry", reason: "apns_503", retryAfterSeconds: 7 }],
      [jsonResponse(400, { reason: "PayloadTooLarge" }), { result: "rejected", reason: "PayloadTooLarge" }],
      [jsonResponse(403, { reason: "MissingTopic" }), { result: "rejected", reason: "MissingTopic" }],
    ];
    for (const [upstream, expected] of cases) {
      mockUpstream(() => upstream.clone());
      expect(await body(await push(token, apnsRequest()))).toEqual(expected);
    }
  });

  it("returns retry on network failure", async () => {
    mockUpstream(() => {
      throw new TypeError("network down");
    });
    expect(await body(await push(token, apnsRequest()))).toEqual({ result: "retry", reason: "upstream_unreachable" });
  });

  it("invalidates the cached JWT on 403 ExpiredProviderToken and re-signs next time", async () => {
    let status = 403;
    mockUpstream(() => (status === 403 ? jsonResponse(403, { reason: "ExpiredProviderToken" }) : jsonResponse(200, {})));
    const before = signStats.es256;
    expect(await body(await push(token, apnsRequest()))).toEqual({ result: "retry", reason: "ExpiredProviderToken" });
    expect(signStats.es256).toBe(before + 1);
    status = 200;
    expect((await body(await push(token, apnsRequest()))).result).toBe("delivered");
    expect(signStats.es256).toBe(before + 2); // fresh token minted after invalidation
    await push(token, apnsRequest());
    expect(signStats.es256).toBe(before + 2);
  });

  it("signs the provider JWT once for consecutive pushes", async () => {
    mockUpstream(() => jsonResponse(200, {}));
    const before = signStats.es256;
    const auths = new Set<string>();
    const calls = mockUpstream(() => jsonResponse(200, {}));
    for (let i = 0; i < 5; i++) await push(token, apnsRequest());
    for (const c of calls) auths.add(c.headers.get("authorization")!);
    expect(auths.size).toBe(1);
    expect(signStats.es256 - before).toBeLessThanOrEqual(1);
    // Even after dropping the per-isolate copy the Durable Object serves the same token.
    resetCaches();
    const after = signStats.es256;
    await push(token, apnsRequest());
    expect(signStats.es256).toBe(after);
    expect(calls.at(-1)!.headers.get("authorization")).toBe([...auths][0]);
  });
});

describe("FCM", () => {
  const router = (send: () => Response) => (c: { url: string }) =>
    isOauth(c as never) ? jsonResponse(200, { access_token: "ya29.test", expires_in: 3600 }) : send();

  it("delivers with OAuth exchange and the documented message shape", async () => {
    const calls = mockUpstream(router(() => jsonResponse(200, { name: "projects/x/messages/1" })));
    expect(await body(await push(token, fcmRequest()))).toEqual({ result: "delivered" });
    const oauth = calls.find(isOauth)!;
    const form = new URLSearchParams(oauth.body);
    expect(form.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
    const [h, p, s] = form.get("assertion")!.split(".") as [string, string, string];
    const dec = (x: string) => JSON.parse(atob(x.replace(/-/g, "+").replace(/_/g, "/")));
    expect(dec(h).alg).toBe("RS256");
    expect(dec(p)).toMatchObject({
      iss: "relay@test-project.iam.gserviceaccount.com",
      scope: "https://www.googleapis.com/auth/firebase.messaging",
      aud: "https://oauth2.googleapis.com/token",
    });
    const sigB64 = s.replace(/-/g, "+").replace(/_/g, "/");
    const sig = Uint8Array.from(atob(sigB64.padEnd(Math.ceil(sigB64.length / 4) * 4, "=")), (ch) => ch.charCodeAt(0));
    const spki = Uint8Array.from(atob(baseEnv.TEST_FCM_PUBLIC_KEY.replace(/-----[^-]+-----|\s/g, "")), (ch) => ch.charCodeAt(0));
    const pub = await crypto.subtle.importKey("spki", spki, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["verify"]);
    expect(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", pub, sig, new TextEncoder().encode(`${h}.${p}`))).toBe(true);

    const send = calls.find((c) => !isOauth(c))!;
    expect(send.url).toBe("https://fcm.googleapis.com/v1/projects/test-project/messages:send");
    expect(send.headers.get("authorization")).toBe("Bearer ya29.test");
    expect(JSON.parse(send.body)).toEqual({
      message: {
        token: FCM_TOKEN,
        data: { bs_v: "1", bs_sc: "scope", bs_kv: "1", bs_enc: ENC },
        android: { priority: "HIGH", ttl: "3600s", collapse_key: "thread-1" },
      },
    });
  });

  it("prefers FCM_PROJECT_ID over the service account project", async () => {
    const calls = mockUpstream(router(() => jsonResponse(200, {})));
    await push(token, fcmRequest({ priority: "normal" }), { FCM_PROJECT_ID: "override-proj" });
    const send = calls.find((c) => !isOauth(c))!;
    expect(send.url).toContain("/projects/override-proj/");
    expect(JSON.parse(send.body).message.android.priority).toBe("NORMAL");
  });

  it("maps upstream results", async () => {
    const cases: Array<[Response, Record<string, unknown>]> = [
      [jsonResponse(404, { error: { status: "NOT_FOUND", details: [{ errorCode: "UNREGISTERED" }] } }), { result: "invalid_token", reason: "UNREGISTERED" }],
      [jsonResponse(400, { error: { status: "INVALID_ARGUMENT", message: "The registration token is not a valid FCM registration token" } }), { result: "invalid_token", reason: "INVALID_ARGUMENT" }],
      [jsonResponse(400, { error: { status: "INVALID_ARGUMENT", message: "Invalid JSON payload" } }), { result: "rejected", reason: "INVALID_ARGUMENT" }],
      [jsonResponse(503, { error: { status: "UNAVAILABLE" } }, { "retry-after": "9" }), { result: "retry", reason: "UNAVAILABLE", retryAfterSeconds: 9 }],
      [jsonResponse(429, { error: { status: "RESOURCE_EXHAUSTED" } }), { result: "retry", reason: "RESOURCE_EXHAUSTED" }],
      [jsonResponse(403, { error: { status: "PERMISSION_DENIED" } }), { result: "rejected", reason: "PERMISSION_DENIED" }],
    ];
    for (const [upstream, expected] of cases) {
      mockUpstream(router(() => upstream.clone()));
      expect(await body(await push(token, fcmRequest()))).toEqual(expected);
    }
  });

  it("reuses the OAuth access token across pushes", async () => {
    const calls = mockUpstream(router(() => jsonResponse(200, {})));
    for (let i = 0; i < 4; i++) await push(token, fcmRequest());
    resetCaches();
    await push(token, fcmRequest());
    expect(calls.filter(isOauth)).toHaveLength(1);
  });

  it("refreshes the OAuth token inside the 5 minute margin", async () => {
    // expires_in of 200s is already within the margin, so every push must re-exchange.
    const calls = mockUpstream((c) => (isOauth(c) ? jsonResponse(200, { access_token: "short", expires_in: 200 }) : jsonResponse(200, {})));
    await push(token, fcmRequest());
    resetCaches();
    await push(token, fcmRequest());
    expect(calls.filter(isOauth)).toHaveLength(2);
  });

  it("retries when the OAuth exchange fails", async () => {
    mockUpstream((c) => (isOauth(c) ? jsonResponse(500, {}) : jsonResponse(200, {})));
    const res = await body(await push(token, fcmRequest()));
    expect(res.result).toBe("retry");
  });
});

describe("logging", () => {
  it("never writes device tokens, ciphertext or JWTs to the console", async () => {
    const lines: string[] = [];
    for (const m of ["log", "info", "warn", "error", "debug"] as const) {
      vi.spyOn(console, m).mockImplementation((...a: unknown[]) => void lines.push(a.map(String).join(" ")));
    }
    mockUpstream((c) => (isOauth(c) ? jsonResponse(200, { access_token: "ya29.test", expires_in: 3600 }) : jsonResponse(200, {})));
    const reg = await register();
    await push(reg.instanceToken, apnsRequest());
    await push(reg.instanceToken, fcmRequest());
    await push(reg.instanceToken, apnsRequest({ apnsTopic: "bad" }));
    const out = lines.join("\n");
    expect(out).toContain(reg.instanceId.slice(0, 8));
    expect(out).toContain('"provider":"apns"');
    for (const secret of [APNS_TOKEN, FCM_TOKEN, ENC, "ya29.test", reg.instanceToken, "PUSH_GENERIC_BODY"]) {
      expect(out).not.toContain(secret);
    }
    expect(out).not.toContain(reg.instanceId);
    vi.restoreAllMocks();
  });
});
