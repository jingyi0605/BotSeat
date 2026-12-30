import { describe, expect, it } from "vitest";
import { RELAY_VERSION } from "../src/version";
import pkg from "../package.json";
import { baseEnv, call } from "./helpers";

describe("GET /v1/health", () => {
  it("reports configured providers without calling upstream", async () => {
    const res = await call("/v1/health");
    expect(await res.json()).toEqual({ ok: true, apns: true, fcm: true, termsVersion: 1, version: RELAY_VERSION });
  });

  it("reports missing or unparseable secrets", async () => {
    const res = await call("/v1/health", { env: { APNS_KEY_P8: undefined, FCM_SERVICE_ACCOUNT_JSON: "{not json" } });
    expect(await res.json()).toMatchObject({ ok: true, apns: false, fcm: false });
    const bad = await call("/v1/health", { env: { APNS_KEY_P8: "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----" } });
    expect(await bad.json()).toMatchObject({ apns: false, fcm: true });
  });

  it("keeps the reported version equal to package.json", () => {
    expect(RELAY_VERSION).toBe(pkg.version);
    expect(baseEnv.TERMS_VERSION).toBe("1");
  });
});

describe("terms endpoints", () => {
  it("GET /v1/terms matches the Rust RelayTermsInfo shape and uses the request origin", async () => {
    const res = await call("/v1/terms");
    const json = (await res.json()) as any;
    expect(json).toMatchObject({
      version: 1,
      minVersion: 1,
      termsUrl: "https://push.botseat.cc/terms",
      privacyUrl: "https://push.botseat.cc/privacy",
    });
    expect(Object.keys(json.summary).sort()).toEqual(["en-US", "zh-CN"]);
    expect(json.summary["zh-CN"]).toContain("push.botseat.cc");
    const self = await (await fetchOn("https://relay.example.org/v1/terms")).json() as any;
    expect(self.termsUrl).toBe("https://relay.example.org/terms");
  });

  it("serves HTML and picks language from Accept-Language with ?lang= override", async () => {
    const zh = await call("/terms", { headers: { "accept-language": "zh-CN,zh;q=0.9,en;q=0.8" } });
    expect(zh.headers.get("content-type")).toContain("text/html");
    expect(await zh.text()).toContain("BotSeat 官方推送服务协议");
    const en = await (await call("/terms", { headers: { "accept-language": "en-US,en;q=0.9" } })).text();
    expect(en).toContain("BotSeat Official Push Service Terms");
    expect(await (await call("/terms")).text()).toContain("Official Push Service Terms");
    expect(await (await call("/privacy?lang=zh", { headers: { "accept-language": "en-US" } })).text()).toContain("隐私说明");
    expect(await (await call("/privacy?lang=en-US", { headers: { "accept-language": "zh-CN" } })).text()).toContain("Privacy Notice");
  });

  it("covers the mandatory topics in both languages", async () => {
    for (const lang of ["zh-CN", "en-US"]) {
      const text = (await (await call(`/terms?lang=${lang}`)).text()) + (await (await call(`/privacy?lang=${lang}`)).text());
      for (const word of ["Cloudflare", "APNs", "FCM", "github.com/jingyi0605/BotSeat/issues"]) expect(text).toContain(word);
    }
  });

  it("404s unknown paths", async () => {
    expect((await call("/nope")).status).toBe(404);
    expect((await call("/v1/push")).status).toBe(404);
  });
});

import worker from "../src/index";
import type { RelayEnv } from "../src/env";
function fetchOn(url: string): Promise<Response> {
  return worker.fetch(new Request(url), baseEnv as unknown as RelayEnv);
}
