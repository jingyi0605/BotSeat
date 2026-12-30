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
import { checkVersions, readRootVersion, setVersion } from "./version.mjs";
import { copySources, extractStageRecipe, imageInputs } from "./image-inputs.mjs";
import { mkdirSync, writeFileSync } from "node:fs";
import {
  componentIds,
  readEngineNotices,
  verifyEngineNotices,
  verifyWindowsPackageInventory,
} from "./build-windows-engine.mjs";

const REPO_ROOT = fileURLToPath(new URL("../..", import.meta.url));

test("renderReleaseCompose pins worker and computer digests and rejects missing/mutable tags", () => {
  const source = readFileSync(join(REPO_ROOT, "deploy/compose.yaml"), "utf8");
  const dWorker = `sha256:${"a".repeat(64)}`;
  const dComputer = `sha256:${"b".repeat(64)}`;

  const rendered = renderReleaseCompose(source, {
    worker: dWorker,
    computer: dComputer,
  });

  assert.match(rendered, new RegExp(`botseat-worker@${dWorker}`));
  assert.match(rendered, new RegExp(`botseat-computer@${dComputer}`));
  assert.doesNotMatch(rendered, /botseat-voice-local/);
  assert.doesNotMatch(rendered, /botseat-(?:worker|computer):\$\{BOTSEAT_VERSION/);

  assert.throws(
    () => renderReleaseCompose(source, { worker: dWorker }),
    /Missing digest for botseat-computer/
  );
  assert.throws(
    () =>
      renderReleaseCompose(source, {
        worker: "not-a-digest",
        computer: dComputer,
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

    // Chinese language env renders localized installer status and forwards BOTSEAT_LANGUAGE.
    const runZh = await runAsync("sh", [installSh], {
      env: {
        ...process.env,
        HOME: homeDir,
        SHELL: "/bin/zsh",
        BOTSEAT_LANGUAGE: "zh-CN",
        BOTSEAT_BIN_DIR: binDir,
        BOTSEAT_RELEASE_BASE_URL: baseUrl,
        BOTSEAT_SKIP_INSTALL: "1",
      },
    });
    assert.equal(runZh.status, 0);
    assert.match(runZh.stdout, /正在下载 CLI/);
    assert.match(runZh.stdout, /下载校验通过/);
    assert.match(runZh.stdout, /CLI 已安装/);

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

test("install.ps1 targets botseat-windows-x86_64.exe, verifies SHA256SUMS, and supports custom base URL and beta channel", () => {
  const ps1 = readFileSync(join(REPO_ROOT, "scripts/release/install.ps1"), "utf8");
  assert.match(ps1, /botseat-windows-x86_64\.exe/);
  assert.match(ps1, /Get-FileHash -Algorithm SHA256/);
  assert.match(ps1, /SHA256SUMS/);
  assert.match(ps1, /BOTSEAT_RELEASE_BASE_URL/);
  assert.match(ps1, /BOTSEAT_UPDATE_CHANNEL/);
  assert.match(ps1, /BOTSEAT_LANGUAGE/);
  assert.match(ps1, /Select language \/ 选择语言/);
  assert.match(ps1, /releases\.atom/);
  assert.match(ps1, /& \$installedBinary install @args/);
});

test("version.mjs check passes on repository and set/check catches drift", () => {
  const version = readRootVersion(REPO_ROOT);
  assert.match(version, /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/);
  const ok = checkVersions({ root: REPO_ROOT, tag: `v${version}` });
  assert.equal(ok.ok, true, `Expected all versions to agree: ${ok.problems.join("; ")}`);

  const mismatch = checkVersions({ root: REPO_ROOT, tag: "v9.9.9" });
  assert.equal(mismatch.ok, false);
  assert.match(mismatch.problems[0], /does not match/);

  // Round-trip setVersion + drift detection in an isolated fixture tree.
  const tmp = mkdtempSync(join(tmpdir(), "botseat-version-test-"));
  try {
    const filesToCopy = [
      "Cargo.toml",
      "Cargo.lock",
      "apps/desktop/package.json",
      "apps/desktop/src-tauri/Cargo.toml",
      "apps/desktop/src-tauri/Cargo.lock",
      "apps/desktop/src-tauri/tauri.conf.json",
      "services/pi-model-bridge/package.json",
      "apps/mobile/pubspec.yaml",
      "deploy/compose.yaml",
      "crates/botseat-cli/src/compose/mod.rs",
    ];
    for (const rel of filesToCopy) {
      const dst = join(tmp, rel);
      mkdirSync(resolve(dst, ".."), { recursive: true });
      writeFileSync(dst, readFileSync(join(REPO_ROOT, rel), "utf8"));
    }

    assert.equal(setVersion("0.2.0-beta.3", { root: tmp }), "0.2.0-beta.3");
    assert.equal(checkVersions({ root: tmp, tag: "v0.2.0-beta.3" }).ok, true);
    assert.equal(
      checkVersions({ root: tmp, tag: "desktop-v0.2.0-beta.3", tagPrefix: "desktop-v" }).ok,
      true
    );
    const pubspec = readFileSync(join(tmp, "apps/mobile/pubspec.yaml"), "utf8");
    assert.match(pubspec, /^version:\s*0\.2\.0-beta\.3\+68$/m);

    // Introduce drift in tauri.conf.json and verify checkVersions flags it.
    const tauriPath = join(tmp, "apps/desktop/src-tauri/tauri.conf.json");
    writeFileSync(
      tauriPath,
      readFileSync(tauriPath, "utf8").replace("0.2.0-beta.3", "0.1.0")
    );
    const drifted = checkVersions({ root: tmp });
    assert.equal(drifted.ok, false);
    assert.ok(drifted.problems.some((p) => p.includes("tauri.conf.json")));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("both Rust images stage the shared protocol manifest and build with its real sources", () => {
  for (const image of ["worker", "computer"]) {
    const recipe = readFileSync(join(REPO_ROOT, "docker", image + ".Dockerfile"), "utf8");
    const manifests = copySources(extractStageRecipe(recipe, "deps-manifests"));
    const builder = copySources(extractStageRecipe(recipe, "builder"));
    assert.ok(manifests.includes("crates/botseat-hub-protocol/Cargo.toml"), image + " manifest");
    assert.ok(builder.includes("crates/botseat-hub-protocol"), image + " sources");
  }
});

test("image-inputs hashes worker, computer, and computer-base deterministically and fails closed on globs", () => {
  for (const kind of ["worker", "computer", "computer-base"]) {
    const hash = imageInputs(kind, REPO_ROOT);
    assert.match(hash, /^[a-f0-9]{64}$/, `Expected 64-hex hash for ${kind}`);
  }
  assert.throws(
    () => copySources("FROM alpine\nCOPY apps/desktop/*.html ./\n"),
    /Unsupported Docker COPY syntax/
  );
  const computerDf = readFileSync(join(REPO_ROOT, "docker/computer.Dockerfile"), "utf8");
  const baseStage = extractStageRecipe(computerDf, "computer-base");
  assert.match(baseStage, /AS computer-base/);
  assert.doesNotMatch(baseStage, /AS runtime/);
  assert.deepEqual(copySources(baseStage), []);
});

test("release workflows enforce unified SHA256SUMS.sigstore.json, image reuse, monitor, and CI reuse", () => {
  const releaseYml = readFileSync(join(REPO_ROOT, ".github/workflows/cli-release.yml"), "utf8");
  const ciYml = readFileSync(join(REPO_ROOT, ".github/workflows/ci.yml"), "utf8");
  const verifyYml = readFileSync(join(REPO_ROOT, ".github/workflows/verify-images.yml"), "utf8");

  assert.match(releaseYml, /uses:\s+\.\/\.github\/workflows\/ci\.yml/);
  assert.match(releaseYml, /Monitor Release Run/);
  assert.match(releaseYml, /scripts\/release\/image-inputs\.mjs/);
  assert.match(releaseYml, /botseat-computer-base/);
  assert.match(releaseYml, /type=registry,ref=\$\{\{ needs\.meta\.outputs\.image_prefix \}\}\/botseat-\$\{\{ matrix\.image \}\}:buildcache-/);
  assert.match(releaseYml, /build-native:/);
  assert.match(releaseYml, /SIGN_TARGETS=\(/);
  for (const signed of [
    "SHA256SUMS",
    "compose.yaml",
    "botseat-linux-x86_64",
    "botseat-linux-aarch64",
    "botseat-darwin-arm64",
    "botseat-darwin-x86_64",
    "botseat-windows-x86_64.exe",
  ]) {
    assert.match(releaseYml, new RegExp(`\\b${signed.replace(/\./g, "\\.")}\\b`));
  }
  assert.match(releaseYml, /--bundle "\$\{target\}\.sigstore\.json" "\$target"/);
  assert.match(releaseYml, /Client Downloads \/ 客户端下载/);
  assert.match(releaseYml, /body_path:\s+release-notes\.md/);
  assert.doesNotMatch(releaseYml, /SIGN_ASSETS=/);

  const workerDf = readFileSync(join(REPO_ROOT, "docker/worker.Dockerfile"), "utf8");
  const computerDf = readFileSync(join(REPO_ROOT, "docker/computer.Dockerfile"), "utf8");
  assert.match(workerDf, /AS deps/);
  assert.match(workerDf, /FROM deps AS builder/);
  assert.doesNotMatch(workerDf, /^COPY crates \.\/crates/m);
  assert.match(computerDf, /AS deps/);
  assert.match(computerDf, /FROM deps AS builder/);
  assert.doesNotMatch(computerDf, /^COPY crates \.\/crates/m);

  assert.match(ciYml, /workflow_call:/);
  assert.match(ciYml, /scripts\/release\/reuse-ci\.sh/);

  assert.match(verifyYml, /scripts\/release\/image-inputs\.mjs computer-base/);
  assert.match(verifyYml, /buildcache-/);

  // Guard the 10 GiB GitHub Actions cache quota: Docker builds must rely on GHCR registry
  // buildcache rather than writing multi-GiB BuildKit blobs to GHA cache, and Flutter SDK
  // tarballs (~1.6 GiB) must not be cached in GHA cache.
  const stripComments = (src) => src.replace(/^\s*#.*$/gm, "");
  const warmYml = readFileSync(join(REPO_ROOT, ".github/workflows/warm-release-cache.yml"), "utf8");
  assert.doesNotMatch(stripComments(releaseYml), /type=gha/);
  assert.doesNotMatch(stripComments(verifyYml), /type=gha/);
  assert.doesNotMatch(stripComments(releaseYml), /flutter-action@v2[\s\S]*?cache:\s*true/);
  assert.doesNotMatch(stripComments(warmYml), /flutter-action@v2[\s\S]*?cache:\s*true/);
  assert.match(warmYml, /CARGO_PROFILE_RELEASE_OPT_LEVEL:\s*"z"/);
  assert.match(warmYml, /CARGO_PROFILE_RELEASE_LTO:\s*"fat"/);
  assert.match(warmYml, /CARGO_PROFILE_RELEASE_CODEGEN_UNITS:\s*"1"/);
});
