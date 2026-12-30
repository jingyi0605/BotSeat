import { generateKeyPairSync } from "node:crypto";
import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

// Throwaway keys, regenerated on every run; they never leave the test process.
const ec = generateKeyPairSync("ec", { namedCurve: "P-256" });
const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
const pem = (key: { export(o: object): string | Buffer }, type: "pkcs8" | "spki") =>
  String(key.export({ type, format: "pem" }));

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      miniflare: {
        compatibilityFlags: ["nodejs_compat"],
        bindings: {
          RELAY_SECRET: "test-relay-secret",
          APNS_KEY_P8: pem(ec.privateKey, "pkcs8"),
          APNS_KEY_ID: "KEYID12345",
          APNS_TEAM_ID: "TEAMID1234",
          FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({
            type: "service_account",
            project_id: "test-project",
            client_email: "relay@test-project.iam.gserviceaccount.com",
            private_key: pem(rsa.privateKey, "pkcs8"),
          }),
          TEST_APNS_PUBLIC_KEY: pem(ec.publicKey, "spki"),
          TEST_FCM_PUBLIC_KEY: pem(rsa.publicKey, "spki"),
        },
      },
    }),
  ],
  test: { include: ["test/**/*.test.ts"] },
});
