#!/usr/bin/env node
// Automated tests for release scripts, digest-pinned compose rendering,
// THIRD-PARTY-NOTICES validation, and install.sh / install.ps1 behavior.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { renderReleaseCompose } from "./render-release-compose.mjs";
import {
  componentIds,
  readEngineNotices,
  verifyEngineNotices,
  verifyWindowsPackageInventory,
} from "./build-windows-engine.mjs";

const REPO_ROOT = fileURLToPath(new URL("../..", import.meta.url));

test("renderReleaseCompose pins worker, computer, and voice-local digests and rejects missing/mutable tags", () => {
  const source = readFileSync(join(REPO_ROOT, "deploy/compose.yaml"), "utf8");
  const dWorker = `sha256:${"a".repeat(64)}`;
  const dComputer = `sha256:${"b".repeat(64)}`;
  const dVoice = `sha256:${"c".repeat(64)}`;

  const rendered = renderReleaseCompose(source, {
    worker: dWorker,
    computer: dComputer,
    "voice-local": dVoice,
  });

  assert.match(rendered, new RegExp(`botseat-worker@${dWorker}`));
  assert.match(rendered, new RegExp(`botseat-computer@${dComputer}`));
  assert.match(rendered, new RegExp(`botseat-voice-local@${dVoice}`));
  assert.doesNotMatch(rendered, /botseat-(?:worker|computer|voice-local):\$\{BOTSEAT_VERSION/);

  assert.throws(
    () => renderReleaseCompose(source, { worker: dWorker, computer: dComputer }),
    /Missing digest for botseat-voice-local/
  );
  assert.throws(
    () =>
      renderReleaseCompose(source, {
        worker: "not-a-digest",
        computer: dComputer,
        "voice-local": dVoice,
      }),
    /Invalid digest/
  );

  // Dry-run mode permits unpinned tags.
  const dryRun = renderReleaseCompose(source, {}, { allowUnpinned: true });
  assert.match(dryRun, /botseat-worker:\$\{BOTSEAT_VERSION:-latest\}/);
});

test("THIRD-PARTY-NOTICES and engine-assets/macos-components.json match strictly", () => {
  const notices = readFileSync(join(REPO_ROOT, "THIRD-PARTY-NOTICES"), "utf8");
  const win = readEngineNotices(notices, "windows");
  const mac = readEngineNotices(notices, "macos");
  const macJson = JSON.parse(
    readFileSync(join(REPO_ROOT, "engine-assets/macos-components.json"), "utf8")
  );
  assert.ok(win.length >= 60);
  assert.equal(mac.length, 3);
  verifyEngineNotices(macJson, notices, "macos");

  const statusSample = `Package: docker.io
Status: install ok installed
Architecture: amd64
Version: 26.1.5+dfsg1-9+deb13u1+b1

Package: systemd-sysv
Status: install ok installed
Architecture: amd64
Version: 257.13-1~deb13u1
`;
  verifyWindowsPackageInventory(statusSample, [
    "docker.io@26.1.5+dfsg1-9+deb13u1+b1",
    "systemd-sysv@257.13-1~deb13u1",
  ]);
  assert.throws(
    () => verifyWindowsPackageInventory(statusSample, ["docker.io@26.1.5+dfsg1-9+deb13u1+b1"]),
    /Unexpected: systemd-sysv/
  );
  assert.ok(componentIds(macJson).has("lima@2.1.4"));
});

function runAsync(cmd, args, options) {
  return new Promise((resolveRun, rejectRun) => {
    const child = spawn(cmd, args, { ...options, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => {
      stdout += d.toString();
    });
    child.stderr.on("data", (d) => {
      stderr += d.toString();
    });
    child.on("error", rejectRun);
    child.on("close", (status) => resolveRun({ status, stdout, stderr }));
  });
}

test("install.sh downloads, verifies SHA256SUMS, installs CLI, updates PATH idempotently, and rejects bad checksum", async (t) => {
  if (process.platform === "win32") {
    t.skip("POSIX install.sh test skipped on Windows");
    return;
  }

  const osMap = process.platform === "darwin" ? "darwin" : "linux";
  const archMap =
    process.platform === "darwin"
      ? process.arch === "arm64"
        ? "arm64"
        : "x86_64"
      : process.arch === "arm64"
        ? "aarch64"
        : "x86_64";
  const assetName = `botseat-${osMap}-${archMap}`;

  const fakeCli = "#!/bin/sh\necho \"FAKE_BOTSEAT_ARGS:$*\"\n";
  const goodHash = createHash("sha256").update(fakeCli).digest("hex");
  const badHash = "0".repeat(64);
  let serveBadHash = false;

  const server = createServer((req, res) => {
    if (req.url === `/${assetName}`) {
      res.writeHead(200, { "Content-Type": "application/octet-stream" });
      res.end(fakeCli);
      return;
    }
    if (req.url === "/SHA256SUMS") {
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end(`${serveBadHash ? badHash : goodHash}  ${assetName}\n`);
      return;
    }
    res.writeHead(404);
    res.end("not found");
  });

  await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}`;
  const work = mkdtempSync(join(tmpdir(), "botseat-install-sh-test-"));

  try {
    const binDir = join(work, "bin");
    const homeDir = join(work, "home");
    const installSh = join(REPO_ROOT, "scripts/release/install.sh");

    const run1 = await runAsync("sh", [installSh, "--no-setup", "--allow-unsigned"], {
      env: {
        ...process.env,
        HOME: homeDir,
        SHELL: "/bin/zsh",
        BOTSEAT_BIN_DIR: binDir,
        BOTSEAT_RELEASE_BASE_URL: baseUrl,
      },
    });
    assert.equal(run1.status, 0, `install.sh failed:\n${run1.stdout}\n${run1.stderr}`);
    assert.match(run1.stdout, /FAKE_BOTSEAT_ARGS:install --no-setup --allow-unsigned/);

    const zshrc = readFileSync(join(homeDir, ".zshrc"), "utf8");
    assert.match(zshrc, /# Added by the BotSeat installer/);

    // Second run must be idempotent on .zshrc.
    const run2 = await runAsync("sh", [installSh], {
      env: {
        ...process.env,
        HOME: homeDir,
        SHELL: "/bin/zsh",
        BOTSEAT_BIN_DIR: binDir,
        BOTSEAT_RELEASE_BASE_URL: baseUrl,
        BOTSEAT_SKIP_INSTALL: "1",
      },
    });
    assert.equal(run2.status, 0);
    const zshrcAfter = readFileSync(join(homeDir, ".zshrc"), "utf8");
    assert.equal(zshrcAfter, zshrc, "PATH update in .zshrc must be idempotent");

    // Checksum mismatch must fail closed.
    serveBadHash = true;
    const runBad = await runAsync("sh", [installSh], {
      env: {
        ...process.env,
        HOME: homeDir,
        BOTSEAT_BIN_DIR: join(work, "bin-bad"),
        BOTSEAT_RELEASE_BASE_URL: baseUrl,
      },
    });
    assert.notEqual(runBad.status, 0);
    assert.match(runBad.stderr, /checksum did not match/i);
  } finally {
    server.close();
    rmSync(work, { recursive: true, force: true });
  }
});

test("install.ps1 targets botseat-windows-x86_64.exe, verifies SHA256SUMS, and supports custom base URL", () => {
  const ps1 = readFileSync(join(REPO_ROOT, "scripts/release/install.ps1"), "utf8");
  assert.match(ps1, /botseat-windows-x86_64\.exe/);
  assert.match(ps1, /Get-FileHash -Algorithm SHA256/);
  assert.match(ps1, /SHA256SUMS/);
  assert.match(ps1, /BOTSEAT_RELEASE_BASE_URL/);
  assert.match(ps1, /& \$installedBinary install @args/);
});
