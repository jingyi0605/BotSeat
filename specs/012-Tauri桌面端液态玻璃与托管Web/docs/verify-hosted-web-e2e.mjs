#!/usr/bin/env node
/**
 * Reproducible end-to-end verification script for Spec 012 (Hosted Web, web_static,
 * effectiveOrigin on login & sign-out, Desktop OAuth loopback -> server PKCE exchange,
 * real PDF upload + clientId idempotency, live Chromium PDF.js canvas rendering,
 * cross-tab sign-out sync, and mobile 375x812 dvh/safe-area/drawer ergonomics).
 *
 * Usage:
 *   node specs/012-Tauri桌面端液态玻璃与托管Web/docs/verify-hosted-web-e2e.mjs
 *
 * Optional environment overrides:
 *   BOTSEAT_DAEMON_BIN  Path to compiled `botseat-daemon` binary
 *   BOTSEAT_WEB_ROOT    Path to built `apps/desktop/dist` directory
 *   PLAYWRIGHT_PATH     Module path for `playwright` (auto-resolved if omitted)
 */
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, "../../..");

function loadPlaywright() {
  const candidates = [
    process.env.PLAYWRIGHT_PATH,
    "playwright",
    "/opt/homebrew/lib/node_modules/playwright",
    "/usr/local/lib/node_modules/playwright",
  ].filter(Boolean);
  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch {
      // try next candidate
    }
  }
  throw new Error(
    "Unable to resolve Playwright module; set PLAYWRIGHT_PATH or install playwright globally.",
  );
}

function resolveDaemonBinary() {
  const candidates = [
    process.env.BOTSEAT_DAEMON_BIN,
    path.join(os.homedir(), ".cache/botseat-agents/shared-target/debug/botseat-daemon"),
    path.join(REPO_ROOT, "target/debug/botseat-daemon"),
    path.join(REPO_ROOT, "target/release/botseat-daemon"),
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  throw new Error(
    "Missing botseat-daemon binary; build with `cargo build -p botseat-daemon` or set BOTSEAT_DAEMON_BIN.",
  );
}

const { chromium } = loadPlaywright();
const WEB_ROOT = process.env.BOTSEAT_WEB_ROOT || path.join(REPO_ROOT, "apps/desktop/dist");
const DAEMON_BIN = resolveDaemonBinary();

async function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
    srv.on("error", reject);
  });
}

function buildMinimalPdfBytes() {
  // Valid 1-page PDF with a visible dark filled rectangle so canvas pixels are guaranteed non-white.
  const objects = [
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>\nendobj\n",
    "4 0 obj\n<< /Length 44 >>\nstream\n0.1 0.2 0.8 rg\n20 20 260 160 re\nf\nendstream\nendobj\n",
  ];
  let body = "%PDF-1.4\n";
  const offsets = [0];
  for (const obj of objects) {
    offsets.push(Buffer.byteLength(body, "utf8"));
    body += obj;
  }
  const xrefPos = Buffer.byteLength(body, "utf8");
  body += `xref\n0 ${objects.length + 1}\n`;
  body += "0000000000 65535 f \n";
  for (let i = 1; i < offsets.length; i++) {
    body += `${String(offsets[i]).padStart(10, "0")} 00000 n \n`;
  }
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xrefPos}\n%%EOF\n`;
  return Buffer.from(body, "utf8");
}

function rawHttpRequest({ port, method = "GET", path: reqPath, headers = {}, body = null }) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: "127.0.0.1", port, method, path: reqPath, headers },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () =>
          resolve({
            status: res.statusCode,
            headers: res.headers,
            body: Buffer.concat(chunks),
          }),
        );
      },
    );
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
}

async function waitForHealth(port, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await rawHttpRequest({ port, path: "/health" });
      if (r.status === 200) return;
    } catch {
      // retry until ready
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(`botseat-daemon did not become healthy on port ${port}`);
}

const results = [];
function record(name, detail) {
  results.push({ name, detail });
  console.log(`PASS [${results.length}]: ${name} — ${detail}`);
}

const containerName = `botseat-spec012-e2e-${process.pid}-${Date.now()}`;
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "botseat-spec012-e2e-"));
let daemonProc = null;
let browser = null;

try {
  assert.ok(fs.existsSync(DAEMON_BIN), `Missing daemon binary: ${DAEMON_BIN}`);
  assert.ok(fs.existsSync(path.join(WEB_ROOT, "index.html")), `Missing web dist: ${WEB_ROOT}`);

  // 1. Start ephemeral PG17
  execFileSync("docker", [
    "run",
    "-d",
    "--rm",
    "--name",
    containerName,
    "-e",
    "POSTGRES_USER=botseat_e2e",
    "-e",
    "POSTGRES_PASSWORD=botseat_e2e",
    "-e",
    "POSTGRES_DB=botseat_e2e",
    "-p",
    "127.0.0.1::5432",
    "postgres:17-alpine",
    "postgres",
    "-c",
    "fsync=off",
    "-c",
    "synchronous_commit=off",
  ]);

  let pgPort = "";
  for (let i = 0; i < 50; i++) {
    const out = execFileSync("docker", ["port", containerName, "5432/tcp"], {
      encoding: "utf8",
    }).trim();
    const m = out.match(/:(\d+)$/m);
    if (m) {
      pgPort = m[1];
      break;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  assert.ok(pgPort, "Failed to discover PG17 port");

  for (let i = 0; i < 100; i++) {
    try {
      execFileSync(
        "docker",
        [
          "exec",
          containerName,
          "psql",
          "-U",
          "botseat_e2e",
          "-d",
          "botseat_e2e",
          "-c",
          "SELECT 1",
        ],
        { stdio: "ignore" },
      );
      break;
    } catch {
      await new Promise((r) => setTimeout(r, 200));
    }
  }

  const serverPort = await getFreePort();
  const origin = `http://127.0.0.1:${serverPort}`;
  const dbUrl = `postgres://botseat_e2e:botseat_e2e@127.0.0.1:${pgPort}/botseat_e2e`;

  daemonProc = spawn(DAEMON_BIN, ["--role", "server"], {
    env: {
      ...process.env,
      DATABASE_URL: dbUrl,
      BOTSEAT_SERVER_HOST: "127.0.0.1",
      BOTSEAT_PORT: String(serverPort),
      BOTSEAT_WEB_ROOT: WEB_ROOT,
      BOTSEAT_ASSET_DIR: path.join(tmpDir, "assets"),
      BOTSEAT_PLUGIN_STATE_DIR: path.join(tmpDir, "plugin-state"),
      RUST_LOG: "warn",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let daemonLogs = "";
  daemonProc.stderr.on("data", (d) => {
    daemonLogs += d.toString();
  });

  try {
    await waitForHealth(serverPort);
  } catch (e) {
    console.error("Daemon stderr:", daemonLogs);
    throw e;
  }
  record("Ephemeral PG17 + botseat-daemon startup", `PG17:${pgPort}, daemon:${serverPort}`);

  // 2. Task 6.1: web_static headers, HEAD, gzip, ETag/304, blocked overlays, traversal
  const rootGet = await rawHttpRequest({ port: serverPort, path: "/" });
  assert.equal(rootGet.status, 200);
  assert.equal(rootGet.headers["cache-control"], "no-cache");
  assert.equal(rootGet.headers["x-content-type-options"], "nosniff");
  assert.ok(rootGet.headers["etag"], "GET / must emit ETag");

  const rootHead = await rawHttpRequest({ port: serverPort, method: "HEAD", path: "/" });
  assert.equal(rootHead.status, 200);
  assert.equal(rootHead.body.length, 0);

  const htmlText = rootGet.body.toString("utf8");
  const mainJsMatch = htmlText.match(/src="(?:\.\/|\/)?(assets\/main-[^"]+\.js)"/);
  assert.ok(mainJsMatch, "index.html must reference assets/main-*.js");
  const mainJsPath = `/${mainJsMatch[1]}`;

  const assetGzip = await rawHttpRequest({
    port: serverPort,
    path: mainJsPath,
    headers: { "Accept-Encoding": "gzip" },
  });
  assert.equal(assetGzip.status, 200);
  assert.equal(assetGzip.headers["cache-control"], "public, max-age=31536000, immutable");
  assert.equal(assetGzip.headers["content-encoding"], "gzip");
  assert.equal(assetGzip.headers["x-content-type-options"], "nosniff");
  const etag = assetGzip.headers["etag"];
  assert.ok(etag, "Asset must emit ETag");

  const asset304 = await rawHttpRequest({
    port: serverPort,
    path: mainJsPath,
    headers: { "If-None-Match": etag },
  });
  assert.equal(asset304.status, 304);
  record(
    "Task 6.1 web_static caching, HEAD, gzip & ETag/304",
    `GET / no-cache, ${mainJsPath} immutable+gzip+304`,
  );

  for (const blocked of [
    "/screenbot.html",
    "/botdock.html",
    "/manifest.json",
    "/screen-control-confirm.html",
    "/%2e%2e/etc/passwd",
  ]) {
    const r = await rawHttpRequest({ port: serverPort, path: blocked });
    assert.equal(r.status, 404, `Expected 404 for ${blocked}, got ${r.status}`);
    assert.equal(r.headers["cache-control"], "no-store");
    assert.equal(r.headers["x-content-type-options"], "nosniff");
  }
  record(
    "Task 6.1 web_static security isolation",
    "desktop overlay HTMLs, manifest.json & path traversal all 404 + no-store + nosniff",
  );

  // 3. Owner setup + effectiveOrigin cross-site 403 on login AND sign-out
  const authCfg = await rawHttpRequest({ port: serverPort, path: "/api/auth/config" });
  assert.equal(authCfg.status, 200);
  const setupBody = JSON.stringify({ username: "owner", password: "TestPassword123!" });
  const setupRes = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/auth/setup",
    headers: {
      "Content-Type": "application/json",
      Origin: origin,
      "Content-Length": Buffer.byteLength(setupBody),
    },
    body: setupBody,
  });
  assert.equal(setupRes.status, 200, `setup failed: ${setupRes.body.toString()}`);

  const loginBody = JSON.stringify({ username: "owner", password: "TestPassword123!" });
  const badOrigin = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/auth/login",
    headers: {
      "Content-Type": "application/json",
      Origin: "https://evil.attacker.example",
      "X-Forwarded-Proto": "https",
      "X-Forwarded-Host": "evil.attacker.example",
      "x-botseat-server-origin": "https://evil.attacker.example",
      "Content-Length": Buffer.byteLength(loginBody),
    },
    body: loginBody,
  });
  assert.equal(badOrigin.status, 403);
  assert.ok(badOrigin.body.toString().includes("invalid_origin"));

  const goodLogin = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/auth/login",
    headers: {
      "Content-Type": "application/json",
      Origin: origin,
      "Content-Length": Buffer.byteLength(loginBody),
    },
    body: loginBody,
  });
  assert.equal(goodLogin.status, 200);
  const loginJson = JSON.parse(goodLogin.body.toString("utf8"));
  const apiToken = loginJson.token || loginJson.sessionToken;
  assert.ok(apiToken && apiToken.length > 16, "Expected bearer token from login");

  // Cross-site POST /api/auth/sign-out must return 403 invalid_origin without revoking session
  const badSignOut = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/auth/sign-out",
    headers: {
      Origin: "https://evil.attacker.example",
      Authorization: `Bearer ${apiToken}`,
    },
  });
  assert.equal(badSignOut.status, 403);
  assert.ok(badSignOut.body.toString().includes("invalid_origin"));

  record(
    "Task 6.1 effectiveOrigin anti-spoofing (login + sign-out)",
    "forged login & cross-site sign-out rejected 403 invalid_origin; same-origin login 200",
  );

  // 4. Task 5.3 C3: Desktop OAuth loopback -> server authenticate -> callback exchange E2E
  const installPluginBody = JSON.stringify({ pluginKey: "notion" });
  const createConnRes = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/plugins/install",
    headers: {
      Authorization: `Bearer ${apiToken}`,
      "Content-Type": "application/json",
      "Content-Length": Buffer.byteLength(installPluginBody),
    },
    body: installPluginBody,
  });
  if (createConnRes.status === 200 || createConnRes.status === 201) {
    const connJson = JSON.parse(createConnRes.body.toString("utf8"));
    let connId =
      connJson.connection?.id ||
      connJson.connections?.[0]?.id ||
      connJson.plugin?.connection?.id ||
      connJson.id;
    if (!connId) {
      const mgmtRes = await rawHttpRequest({
        port: serverPort,
        path: "/api/plugin-management",
        headers: { Authorization: `Bearer ${apiToken}` },
      });
      const mgmtJson = JSON.parse(mgmtRes.body.toString("utf8"));
      const conns = mgmtJson.connections || [];
      connId =
        conns.find((c) => c.pluginKey === "notion" || c.plugin_key === "notion")?.id ||
        conns[0]?.id;
    }
    assert.ok(connId, "Expected created plugin connection id");

    const desktopState = "desktop_loopback_state_20261225_abcdef";
    let receivedCode = null;
    let receivedState = null;
    const cbServer = http.createServer((req, res) => {
      const u = new URL(req.url, "http://127.0.0.1");
      if (u.pathname === "/callback" && u.searchParams.get("state") === desktopState) {
        receivedCode = u.searchParams.get("code");
        receivedState = u.searchParams.get("state");
        res.writeHead(200, { "Cache-Control": "no-store" });
        res.end("ok");
      } else {
        res.writeHead(400);
        res.end("bad");
      }
    });
    await new Promise((r) => cbServer.listen(0, "127.0.0.1", r));
    const cbPort = cbServer.address().port;
    const redirectUri = `http://127.0.0.1:${cbPort}/callback`;

    const startOAuthBody = JSON.stringify({
      authorizationEndpoint: "https://api.notion.com/v1/oauth/authorize",
      clientId: "test-client-id-123",
      redirectUri,
      state: desktopState,
    });
    const startOAuthRes = await rawHttpRequest({
      port: serverPort,
      method: "POST",
      path: `/api/plugin-connections/${connId}/authenticate`,
      headers: {
        Authorization: `Bearer ${apiToken}`,
        "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(startOAuthBody),
      },
      body: startOAuthBody,
    });
    assert.equal(startOAuthRes.status, 200, `start_oauth failed: ${startOAuthRes.body.toString()}`);
    const startOAuthJson = JSON.parse(startOAuthRes.body.toString("utf8"));
    assert.equal(startOAuthJson.state, desktopState);
    assert.ok(startOAuthJson.authorizationUrl.includes(encodeURIComponent(redirectUri)));
    assert.ok(startOAuthJson.authorizationUrl.includes("code_challenge_method=S256"));

    const cbHit = await rawHttpRequest({
      port: cbPort,
      path: `/callback?code=live-auth-code-999&state=${desktopState}`,
    });
    assert.equal(cbHit.status, 200);
    assert.equal(receivedCode, "live-auth-code-999");
    assert.equal(receivedState, desktopState);
    cbServer.close();

    const exchangeBody = JSON.stringify({ state: receivedState, code: receivedCode });
    const exchangeRes = await rawHttpRequest({
      port: serverPort,
      method: "POST",
      path: `/api/plugin-connections/${connId}/authenticate/callback`,
      headers: {
        Authorization: `Bearer ${apiToken}`,
        "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(exchangeBody),
      },
      body: exchangeBody,
    });
    assert.equal(
      exchangeRes.status,
      200,
      `oauth callback exchange failed: ${exchangeRes.body.toString()}`,
    );
    const exchangeJson = JSON.parse(exchangeRes.body.toString("utf8"));
    assert.equal(exchangeJson.connection?.status || exchangeJson.status, "ready");
    record(
      "Task 5.3 Desktop OAuth loopback -> server PKCE exchange (C3)",
      `POST /authenticate (unified state + S256) -> 127.0.0.1:${cbPort}/callback -> POST /authenticate/callback -> status=ready`,
    );
  } else {
    throw new Error(
      `Failed to create Notion plugin connection for OAuth E2E: HTTP ${createConnRes.status} ${createConnRes.body.toString()}`,
    );
  }

  // 5. Real Chromium Desktop (1366x860) & Mobile (375x812) Hosted Web E2E
  browser = await chromium.launch({ headless: true });
  const ctx1 = await browser.newContext({ viewport: { width: 1366, height: 860 } });
  const page = await ctx1.newPage();
  const pageErrors = [];
  let server5xx = 0;
  let sseSeen = false;
  let pdfWorker200 = false;

  page.on("pageerror", (err) => pageErrors.push(err.message));
  page.on("response", (res) => {
    if (res.status() >= 500) server5xx++;
    if (res.url().includes("/api/v0/events") && res.status() === 200) sseSeen = true;
    if (res.url().includes("pdf.worker") && res.status() === 200) pdfWorker200 = true;
  });

  await page.goto(origin, { waitUntil: "networkidle" });

  const uuidSample = await page.evaluate(() => crypto.randomUUID());
  assert.match(
    uuidSample,
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
  );

  const usernameInput = page.locator('input[autocomplete="username"]');
  await usernameInput.waitFor({ state: "visible", timeout: 10_000 });
  const passwordInput = page.locator('input[type="password"]').first();
  await usernameInput.fill("owner");
  await passwordInput.fill("TestPassword123!");
  await page.locator('button[type="submit"]').click();

  await page.waitForFunction(() => Boolean(localStorage.getItem("botseat:web-auth-token")), null, {
    timeout: 15_000,
  });
  const storedToken = await page.evaluate(() => localStorage.getItem("botseat:web-auth-token"));
  assert.ok(storedToken && storedToken.length > 16);
  record(
    "Task 6.2 Hosted Web address-free login & localStorage token",
    `direct sign-in form on ${origin}, token len=${storedToken.length}, uuid=${uuidSample.slice(0, 8)}...`,
  );

  const bootRes = await rawHttpRequest({
    port: serverPort,
    path: "/api/v0/client-bootstrap",
    headers: { Authorization: `Bearer ${storedToken}` },
  });
  assert.equal(bootRes.status, 200);
  const bootJson = JSON.parse(bootRes.body.toString("utf8"));

  let channelId = bootJson.channels?.[0]?.id;
  if (!channelId) {
    const createBotBody = JSON.stringify({ name: "Spec012Bot" });
    const createBotRes = await rawHttpRequest({
      port: serverPort,
      method: "POST",
      path: "/api/v0/bots",
      headers: {
        Authorization: `Bearer ${storedToken}`,
        "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(createBotBody),
      },
      body: createBotBody,
    });
    assert.ok(createBotRes.status === 200 || createBotRes.status === 201);
    const boot2 = JSON.parse(
      (
        await rawHttpRequest({
          port: serverPort,
          path: "/api/v0/client-bootstrap",
          headers: { Authorization: `Bearer ${storedToken}` },
        })
      ).body.toString("utf8"),
    );
    channelId = boot2.channels?.[0]?.id;
  }
  assert.ok(channelId, "Expected a live channelId");

  const pdfBytes = buildMinimalPdfBytes();
  const assetRes = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: "/api/v0/assets",
    headers: {
      Authorization: `Bearer ${storedToken}`,
      "Content-Type": "application/pdf",
      "X-File-Name": "spec012-sample.pdf",
      "Content-Length": pdfBytes.length,
    },
    body: pdfBytes,
  });
  assert.equal(assetRes.status, 201, `asset upload failed: ${assetRes.body.toString()}`);
  const assetJson = JSON.parse(assetRes.body.toString("utf8"));
  assert.ok(assetJson.sha256);

  const clientId = "spec012-idempotent-msg-1";
  const msgBody = JSON.stringify({
    content: "Please check spec012-sample.pdf",
    clientId,
    metadata: {
      attachments: [
        {
          fileName: "spec012-sample.pdf",
          mimeType: "application/pdf",
          sha256: assetJson.sha256,
          byteSize: pdfBytes.length,
        },
      ],
    },
  });
  const m1 = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: `/api/v0/channels/${channelId}/messages`,
    headers: {
      Authorization: `Bearer ${storedToken}`,
      "Content-Type": "application/json",
      "Content-Length": Buffer.byteLength(msgBody),
    },
    body: msgBody,
  });
  const m2 = await rawHttpRequest({
    port: serverPort,
    method: "POST",
    path: `/api/v0/channels/${channelId}/messages`,
    headers: {
      Authorization: `Bearer ${storedToken}`,
      "Content-Type": "application/json",
      "Content-Length": Buffer.byteLength(msgBody),
    },
    body: msgBody,
  });
  assert.equal(m1.status, 202);
  assert.equal(m2.status, 202);
  const histRes = await rawHttpRequest({
    port: serverPort,
    path: `/api/v0/channels/${channelId}/history`,
    headers: { Authorization: `Bearer ${storedToken}` },
  });
  const histJson = JSON.parse(histRes.body.toString("utf8"));
  const matchingMsgs = (histJson.messages || histJson.items || []).filter(
    (m) => m.content === "Please check spec012-sample.pdf",
  );
  assert.equal(
    matchingMsgs.length,
    1,
    `Expected 1 deduplicated message, found ${matchingMsgs.length}`,
  );
  record(
    "Task 6.2 & FP-085 Real PDF upload + clientId idempotency",
    `PDF sha256=${assetJson.sha256.slice(0, 12)}, 2x POST -> 1 persisted message`,
  );

  await page.waitForFunction(
    () => Object.keys(localStorage).some((k) => k.startsWith("botseat:cache:workspace:")),
    null,
    { timeout: 10_000 },
  );
  const onboardingKeys = await page.evaluate(() => {
    const entries = [];
    for (const k of Object.keys(localStorage)) {
      if (k.startsWith("botseat:cache:workspace:")) {
        const scope = k.slice("botseat:cache:workspace:".length);
        const doneKey = `botseat:onboarding-done:${scope}`;
        localStorage.setItem(doneKey, "1");
        entries.push([doneKey, "1"]);
      }
    }
    return entries;
  });
  await page.reload({ waitUntil: "domcontentloaded" });
  await page
    .locator('[data-testid="workspace-viewport"]')
    .waitFor({ state: "visible", timeout: 15_000 });
  await new Promise((r) => setTimeout(r, 800));
  assert.ok(sseSeen, "Expected /api/v0/events SSE connection to establish (200)");

  const botBtn = page.locator("button.bs-bot-row", { hasText: "Spec012Bot" }).first();
  if (await botBtn.isVisible().catch(() => false)) {
    await botBtn.click();
  }
  const pdfBtn = page.locator("button", { hasText: "spec012-sample.pdf" }).first();
  await pdfBtn.waitFor({ state: "visible", timeout: 10_000 });
  await pdfBtn.click();
  const canvas = page.locator("canvas").first();
  await canvas.waitFor({ state: "visible", timeout: 10_000 });
  await page.waitForFunction(
    () => {
      const c = document.querySelector("canvas");
      if (!c || c.width === 0 || c.height === 0) return false;
      const ctx = c.getContext("2d");
      const data = ctx.getImageData(
        Math.floor(c.width / 2),
        Math.floor(c.height / 2),
        10,
        10,
      ).data;
      let nonWhite = 0;
      for (let i = 0; i < data.length; i += 4) {
        if (data[i] < 240 || data[i + 1] < 240 || data[i + 2] < 240) nonWhite++;
      }
      return nonWhite > 0;
    },
    null,
    { timeout: 10_000 },
  );
  const dims = await canvas.evaluate((c) => ({ w: c.width, h: c.height }));
  record(
    "Task 6.2 & FP-085 Live Chromium PDF.js worker + canvas render",
    `canvas=${dims.w}x${dims.h}, pdfWorker200=${pdfWorker200}, non-white pixels verified`,
  );
  await page.keyboard.press("Escape").catch(() => {});

  const tab2 = await ctx1.newPage();
  await tab2.goto(origin, { waitUntil: "domcontentloaded" });
  await tab2.evaluate(() => localStorage.removeItem("botseat:web-auth-token"));
  await page.locator('input[autocomplete="username"]').waitFor({ state: "visible", timeout: 10_000 });
  await tab2.close();
  record(
    "Task 6.2 Cross-tab localStorage sign-out sync",
    "clearing token in Tab 2 returned Tab 1 to login screen",
  );

  const mobileCtx = await browser.newContext({
    viewport: { width: 375, height: 812 },
    isMobile: true,
    hasTouch: true,
  });
  const mPage = await mobileCtx.newPage();
  mPage.on("pageerror", (err) => pageErrors.push(err.message));
  await mPage.goto(origin, { waitUntil: "networkidle" });

  const viewportMeta = await mPage.locator('meta[name="viewport"]').getAttribute("content");
  assert.ok(viewportMeta.includes("viewport-fit=cover"));
  assert.ok(viewportMeta.includes("interactive-widget=resizes-content"));

  await mPage.evaluate(
    ({ tok, doneEntries }) => {
      localStorage.setItem("botseat:web-auth-token", tok);
      for (const [k, v] of doneEntries) {
        if (v) localStorage.setItem(k, v);
      }
    },
    { tok: storedToken, doneEntries: onboardingKeys },
  );
  await mPage.reload({ waitUntil: "domcontentloaded" });
  await mPage
    .locator('[data-testid="workspace-viewport"]')
    .waitFor({ state: "visible", timeout: 15_000 });

  const mobileMetrics = await mPage.evaluate(() => {
    const overflow = document.documentElement.scrollWidth > window.innerWidth;
    const sidebarMounted = Boolean(document.querySelector('[data-testid="workspace-sidebar"]'));
    const inspectorMounted = Boolean(
      document.querySelector('[data-testid="inspector-mobile-drawer"]'),
    );
    const vpStyle = getComputedStyle(document.querySelector('[data-testid="workspace-viewport"]'));
    return { overflow, sidebarMounted, inspectorMounted, vpHeight: vpStyle.height };
  });
  assert.equal(mobileMetrics.overflow, false, "Mobile 375x812 must have zero horizontal overflow");
  assert.equal(mobileMetrics.sidebarMounted, false, "Mobile sidebar must default collapsed");
  assert.equal(mobileMetrics.inspectorMounted, false, "Mobile inspector must default collapsed");

  const expandBtn = mPage
    .locator('button[aria-label="展开侧边栏"], button[aria-label="Expand sidebar"]')
    .first();
  const expandBox = await expandBtn.boundingBox();
  assert.ok(
    expandBox && expandBox.width >= 44 && expandBox.height >= 44,
    `Expand button too small: ${JSON.stringify(expandBox)}`,
  );

  await expandBtn.click();
  const backdrop = mPage.locator('[data-testid="mobile-sidebar-backdrop"]');
  await backdrop.waitFor({ state: "visible" });
  const zCheck = await mPage.evaluate(() => {
    const bd = document.querySelector('[data-testid="mobile-sidebar-backdrop"]');
    const sb = document.querySelector('[data-testid="workspace-sidebar"]');
    const shell = sb?.closest(".bs-sidebar-shell") || sb;
    return {
      backdropZ: Number(getComputedStyle(bd).zIndex),
      sidebarZ: Number(getComputedStyle(shell).zIndex),
    };
  });
  assert.ok(
    zCheck.backdropZ < zCheck.sidebarZ,
    `Expected backdrop z < sidebar z: ${JSON.stringify(zCheck)}`,
  );

  await backdrop.click({ position: { x: 350, y: 400 } });
  await mPage
    .locator('[data-testid="workspace-sidebar"]')
    .waitFor({ state: "detached", timeout: 5000 });
  record(
    "Task 6.2 Mobile browser 375x812 dvh/safe-area/drawer ergonomics",
    `overflow=false, vpHeight=${mobileMetrics.vpHeight}, expandBtn=${Math.round(expandBox.width)}x${Math.round(expandBox.height)}px, backdropZ=${zCheck.backdropZ}<sidebarZ=${zCheck.sidebarZ}`,
  );

  assert.equal(pageErrors.length, 0, `Unexpected page errors: ${pageErrors.join("; ")}`);
  assert.equal(server5xx, 0, `Unexpected server 5xx count: ${server5xx}`);
  console.log(`\nALL ${results.length} LIVE E2E CHECKS PASSED (pageErrors=0, server5xx=0)!`);
} finally {
  if (browser) await browser.close().catch(() => {});
  if (daemonProc) daemonProc.kill("SIGTERM");
  try {
    execFileSync("docker", ["rm", "-f", containerName], { stdio: "ignore" });
  } catch {
    // ignore cleanup race
  }
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
