#!/usr/bin/env node
// Automated tests for release scripts, digest-pinned compose rendering,
// THIRD-PARTY-NOTICES validation, and install.sh / install.ps1 behavior.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { renderReleaseCompose } from "./render-release-compose.mjs";
import { RELEASE_TAG_PLACEHOLDER, stampInstaller } from "./stamp-installers.mjs";
import { checkVersions, readRootVersion, setVersion } from "./version.mjs";
import { copySources, extractStageRecipe, imageInputs } from "./image-inputs.mjs";
import { cacheGroupKey, selectCachesToPrune } from "./prune-actions-caches.mjs";
import { buildDesktopUpdaterManifest } from "./generate-desktop-updater-manifest.mjs";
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

function hostAssetName() {
  const os = process.platform === "darwin" ? "darwin" : "linux";
  const arch =
    process.platform === "darwin"
      ? process.arch === "arm64"
        ? "arm64"
        : "x86_64"
      : process.arch === "arm64"
        ? "aarch64"
        : "x86_64";
  return `botseat-${os}-${arch}`;
}

// Mock github.com + api.github.com serving one repository with the given published tags,
// listed in the given order (GitHub listings are not SemVer-ordered). `atom: false` makes
// releases.atom fail so the api.github.com fallback is exercised.
async function startMockGithub({ stableTag = null, tags = [], cliScript, atom = true }) {
  const assetName = hostAssetName();
  const hash = createHash("sha256").update(cliScript).digest("hex");
  const repoPath = "/jingyi0605/BotSeat";
  const requests = [];
  const server = createServer((req, res) => {
    requests.push(req.url);
    if (req.url === `${repoPath}/releases/latest`) {
      res.writeHead(302, { Location: stableTag ? `${repoPath}/releases/tag/${stableTag}` : `${repoPath}/releases` });
      res.end();
      return;
    }
    if (req.url === `${repoPath}/releases` || req.url.startsWith(`${repoPath}/releases/tag/`)) {
      res.writeHead(200, { "Content-Type": "text/html" });
      res.end("<html></html>");
      return;
    }
    if (req.url === `/repos${repoPath}/releases?per_page=20`) {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(tags.map((t) => ({ tag_name: t, draft: false, prerelease: t.includes("-") }))));
      return;
    }
    if (req.url === `${repoPath}/releases.atom` && atom) {
      res.writeHead(200, { "Content-Type": "application/atom+xml" });
      res.end(tags.map((t) => `<link href="https://github.com${repoPath}/releases/tag/${t}"/>`).join("\n"));
      return;
    }
    const m = req.url.match(new RegExp(`^${repoPath}/releases/download/([^/]+)/(.+)$`));
    if (m && (tags.includes(m[1]) || m[1] === stableTag)) {
      if (m[2] === assetName) {
        res.writeHead(200);
        res.end(cliScript);
        return;
      }
      if (m[2] === "SHA256SUMS") {
        res.writeHead(200);
        res.end(`${hash}  ${assetName}\n`);
        return;
      }
    }
    res.writeHead(404);
    res.end("not found");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const base = `http://127.0.0.1:${server.address().port}`;
  return { server, base, requests };
}

test("stampInstaller replaces the release tag placeholder exactly once and validates tags", () => {
  for (const file of ["install.sh", "install.ps1"]) {
    const source = readFileSync(join(REPO_ROOT, "scripts/release", file), "utf8");
    assert.equal(source.split(RELEASE_TAG_PLACEHOLDER).length - 1, 1, `${file} placeholder count`);
    const stamped = stampInstaller(source, "v0.1.0-beta.8", file);
    assert.ok(stamped.includes('"v0.1.0-beta.8"'));
    assert.ok(!stamped.includes(RELEASE_TAG_PLACEHOLDER));
  }
  assert.throws(() => stampInstaller(`x ${RELEASE_TAG_PLACEHOLDER}`, "0.1.0"), /Invalid release tag/);
  assert.throws(() => stampInstaller("no placeholder", "v1.0.0"), /exactly once/);
});

test("install.sh prefers its stamped release tag, honors BOTSEAT_VERSION, hands its transcript to the CLI", async (t) => {
  if (process.platform === "win32") {
    t.skip("POSIX install.sh test skipped on Windows");
    return;
  }
  const cliScript = '#!/bin/sh\necho "FAKE_CLI:$*"\necho "TRANSCRIPT_BEGIN"\ncat "$BOTSEAT_INSTALLER_LOG"\n';
  const gh = await startMockGithub({ stableTag: "v1.0.0", tags: ["v9.9.9-beta.1", "v1.0.0"], cliScript });
  const work = mkdtempSync(join(tmpdir(), "botseat-install-sh-stamped-"));
  try {
    const stamped = join(work, "install.sh");
    writeFileSync(
      stamped,
      stampInstaller(readFileSync(join(REPO_ROOT, "scripts/release/install.sh"), "utf8"), "v9.9.9-beta.1")
    );
    const env = {
      ...process.env,
      HOME: join(work, "home"),
      SHELL: "/bin/sh",
      BOTSEAT_BIN_DIR: join(work, "bin"),
      BOTSEAT_GITHUB_BASE_URL: gh.base,
      BOTSEAT_GITHUB_API_BASE_URL: gh.base,
      BOTSEAT_UPDATE_CHANNEL: "",
      BOTSEAT_VERSION: "",
    };

    const run = await runAsync("sh", [stamped, "--no-setup"], { env });
    assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`);
    assert.match(run.stdout, /Version v9\.9\.9-beta\.1 \(the release this installer was downloaded from\)/);
    assert.match(run.stdout, /FAKE_CLI:install --no-setup/);
    assert.match(run.stdout, /handing off to: .*botseat install --no-setup/);
    assert.match(run.stdout, /sha256 botseat-/);
    assert.match(run.stdout, /export PATH=/);
    assert.ok(!gh.requests.some((u) => u.endsWith("/releases/latest")), "stamped installer must not look up latest");

    const pinned = await runAsync("sh", [stamped, "--no-setup"], { env: { ...env, BOTSEAT_VERSION: "1.0.0" } });
    assert.equal(pinned.status, 0, `${pinned.stdout}\n${pinned.stderr}`);
    assert.match(pinned.stdout, /Version v1\.0\.0 \(set by BOTSEAT_VERSION\)/);

    // Explicit channel bypasses the stamped tag and resolves online.
    const stable = await runAsync("sh", [stamped, "--no-setup"], { env: { ...env, BOTSEAT_UPDATE_CHANNEL: "stable" } });
    assert.equal(stable.status, 0, `${stable.stdout}\n${stable.stderr}`);
    assert.match(stable.stdout, /Version v1\.0\.0 \(latest stable\)/);
  } finally {
    gh.server.close();
    rmSync(work, { recursive: true, force: true });
  }
});

test("install.sh falls back to the latest beta when no stable release exists, and propagates CLI failures", async (t) => {
  if (process.platform === "win32") {
    t.skip("POSIX install.sh test skipped on Windows");
    return;
  }
  const cliScript = '#!/bin/sh\necho "FAKE_CLI:$*"\n[ "$1" = "install" ] && [ "$2" = "--fail" ] && exit 7\nexit 0\n';
  const gh = await startMockGithub({ stableTag: null, tags: ["v0.2.0-beta.3", "v0.2.0-beta.2"], cliScript });
  const work = mkdtempSync(join(tmpdir(), "botseat-install-sh-fallback-"));
  try {
    const installSh = join(REPO_ROOT, "scripts/release/install.sh");
    const env = {
      ...process.env,
      HOME: join(work, "home"),
      SHELL: "/bin/sh",
      BOTSEAT_BIN_DIR: join(work, "bin"),
      BOTSEAT_GITHUB_BASE_URL: gh.base,
      BOTSEAT_GITHUB_API_BASE_URL: gh.base,
      BOTSEAT_UPDATE_CHANNEL: "",
      BOTSEAT_VERSION: "",
    };
    const run = await runAsync("sh", [installSh, "--no-setup"], { env });
    assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`);
    assert.match(run.stdout, /No stable release found; falling back to the latest beta\./);
    assert.match(run.stdout, /Version v0\.2\.0-beta\.3 \(latest beta \(no stable release yet\)\)/);
    assert.ok(gh.requests.includes("/jingyi0605/BotSeat/releases/download/v0.2.0-beta.3/SHA256SUMS"));

    const zh = await runAsync("sh", [installSh, "--no-setup"], { env: { ...env, BOTSEAT_LANGUAGE: "zh-CN" } });
    assert.equal(zh.status, 0);
    assert.match(zh.stdout, /未找到正式版（stable），自动改用最新 beta 版。/);
    assert.match(zh.stdout, /如需在当前终端立即使用 botseat/);

    const failed = await runAsync("sh", [installSh, "--fail"], { env });
    assert.equal(failed.status, 7);
    assert.match(failed.stderr, /Server setup did not finish \(exit code 7\)/);
  } finally {
    gh.server.close();
    rmSync(work, { recursive: true, force: true });
  }
});

test("install.sh picks the highest SemVer beta, not the first listed, from releases.atom and the API fallback", async (t) => {
  if (process.platform === "win32") {
    t.skip("POSIX install.sh test skipped on Windows");
    return;
  }
  const cliScript = '#!/bin/sh\necho "FAKE_CLI:$*"\nexit 0\n';
  // GitHub currently lists v0.1.0-beta.9 ahead of v0.1.0-beta.10.
  const tags = ["v0.1.0-beta.9", "v0.1.0-beta.10", "v0.1.0-beta.8"];
  for (const atom of [true, false]) {
    const gh = await startMockGithub({ stableTag: null, tags, cliScript, atom });
    const work = mkdtempSync(join(tmpdir(), "botseat-install-sh-semver-"));
    try {
      const env = {
        ...process.env,
        HOME: join(work, "home"),
        SHELL: "/bin/sh",
        BOTSEAT_BIN_DIR: join(work, "bin"),
        BOTSEAT_GITHUB_BASE_URL: gh.base,
        BOTSEAT_GITHUB_API_BASE_URL: gh.base,
        BOTSEAT_UPDATE_CHANNEL: "beta",
        BOTSEAT_VERSION: "",
      };
      const run = await runAsync("sh", [join(REPO_ROOT, "scripts/release/install.sh"), "--no-setup"], { env });
      assert.equal(run.status, 0, `atom=${atom}\n${run.stdout}\n${run.stderr}`);
      assert.match(run.stdout, /Version v0\.1\.0-beta\.10 \(latest beta\)/, `atom=${atom}\n${run.stdout}`);
      assert.ok(gh.requests.includes("/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10/SHA256SUMS"));
      assert.equal(gh.requests.includes("/repos/jingyi0605/BotSeat/releases?per_page=20"), !atom);
    } finally {
      gh.server.close();
      rmSync(work, { recursive: true, force: true });
    }
  }
});

test("install.ps1 picks the highest SemVer release tag (runs where pwsh is available)", async (t) => {
  const probe = await runAsync("pwsh", ["-NoProfile", "-Command", "exit 0"], {}).catch(() => null);
  if (!probe || probe.status !== 0) {
    t.skip("pwsh not installed");
    return;
  }
  const run = await runAsync(
    "pwsh",
    ["-NoProfile", "-File", join(REPO_ROOT, "scripts/release/test-install-ps1-tags.ps1")],
    {},
  );
  assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`);
  assert.match(run.stdout, /10\/10 cases passed/);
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
  assert.match(warmYml, /scripts\/release\/prune-actions-caches\.mjs/);

  // Every Swatinem/rust-cache@v2 step across CI and release workflows must restrict saves to
  // refs/heads/main so PR branches read main caches without crowding out the 10 GiB repo cap.
  for (const wf of ["ci.yml", "cli-installer.yml", "cli-release.yml", "warm-release-cache.yml"]) {
    const src = stripComments(readFileSync(join(REPO_ROOT, ".github/workflows", wf), "utf8"));
    const blocks = src.split("Swatinem/rust-cache@v2").slice(1);
    assert.ok(blocks.length > 0, `${wf} should use Swatinem/rust-cache@v2`);
    for (const block of blocks) {
      const nextStepIdx = block.search(/\n\s+-\s+(?:name|uses|run):/);
      const stepBody = nextStepIdx === -1 ? block : block.slice(0, nextStepIdx);
      assert.match(
        stepBody,
        /save-if:\s*\$\{\{\s*github\.ref\s*==\s*'refs\/heads\/main'\s*\}\}/,
        `${wf} rust-cache step must restrict saves to refs/heads/main`
      );
    }
  }
});

test("prune-actions-caches keeps newest main caches per group and prunes non-main, blocked, and superseded entries", () => {
  assert.equal(
    cacheGroupKey("v0-rust-release-native-linux-x86_64-Linux-x64-8df2d88f-66d79a30"),
    "v0-rust-release-native-linux-x86_64-Linux-x64"
  );
  assert.equal(
    cacheGroupKey("v0-rust-release-desktop-macos-Darwin-arm64-1ff70d99-2faefb52"),
    "v0-rust-release-desktop-macos-Darwin-arm64"
  );
  assert.equal(
    cacheGroupKey("node-cache-macOS-arm64-pnpm-" + "a".repeat(64)),
    "node-cache-macOS-arm64-pnpm"
  );
  assert.equal(
    cacheGroupKey("gradle-dependencies-v1-8fc075b909b4c57d9a6d2e9902074033"),
    "gradle-dependencies-v1"
  );
  assert.equal(
    cacheGroupKey("gradle-home-v1|Linux-X64|warm-android[53d3948b4265641ca50521d720097129]-65d092855a3584f51e0efc8ab68766df0b7dda1e"),
    "gradle-home-v1|Linux-X64|warm-android"
  );

  const sample = [
    { id: 1, ref: "refs/heads/main", created_at: "2026-12-28T00:00:00Z", key: "v0-rust-release-native-linux-x86_64-Linux-x64-8df2d88f-11111111" },
    { id: 2, ref: "refs/heads/main", created_at: "2026-12-30T00:00:00Z", key: "v0-rust-release-native-linux-x86_64-Linux-x64-8df2d88f-22222222" },
    { id: 3, ref: "refs/heads/main", created_at: "2026-12-30T00:00:00Z", key: "v0-rust-release-native-linux-aarch64-Linux-arm64-113a47d0-22222222" },
    { id: 4, ref: "refs/heads/main", created_at: "2026-12-29T00:00:00Z", key: "gradle-dependencies-v1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
    { id: 5, ref: "refs/heads/main", created_at: "2026-12-30T00:00:00Z", key: "gradle-dependencies-v1-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" },
    { id: 6, ref: "refs/pull/64/merge", created_at: "2026-12-30T01:00:00Z", key: "v0-rust-installer-regression-Darwin-x64-4114a031-66d79a30" },
    { id: 7, ref: "refs/heads/main", created_at: "2026-12-30T01:00:00Z", key: "buildkit-blob-sha256:deadbeef" },
    { id: 8, ref: "refs/heads/main", created_at: "2026-12-30T01:00:00Z", key: "flutter-linux-stable-3.50.4-x64-abcd" },
    { id: 9, ref: "refs/heads/main", created_at: "2026-12-30T00:00:00Z", key: "custom-unknown-cache-key" },
  ];

  const { keep, remove } = selectCachesToPrune(sample);
  assert.deepEqual(keep.map((c) => c.id).sort((a, b) => a - b), [2, 3, 5, 9]);
  assert.deepEqual(
    remove.map((r) => [r.cache.id, r.reason]).sort((a, b) => a[0] - b[0]),
    [
      [1, "superseded-key"],
      [4, "superseded-key"],
      [6, "non-main-ref"],
      [7, "blocked-prefix"],
      [8, "blocked-prefix"],
    ]
  );
});

test("generate-desktop-updater-manifest writes latest.json for all 4 platforms and skips when unsigned", () => {
  const unsignedDir = mkdtempSync(join(tmpdir(), "botseat-updater-unsigned-"));
  const skipped = buildDesktopUpdaterManifest({
    version: "0.1.0-beta.10",
    bundleDir: unsignedDir,
    downloadBaseUrl: "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10",
  });
  assert.equal(skipped.generated, false);
  assert.equal(existsSync(join(unsignedDir, "latest.json")), false);

  const signedDir = mkdtempSync(join(tmpdir(), "botseat-updater-signed-"));
  const files = {
    "BotSeat-0.1.0-beta.10-mac-arm64.app.tar.gz": "mac-arm64-bytes",
    "BotSeat-0.1.0-beta.10-mac-arm64.app.tar.gz.sig": "SIG_ARM64\n",
    "BotSeat-0.1.0-beta.10-mac-x86_64.app.tar.gz": "mac-x64-bytes",
    "BotSeat-0.1.0-beta.10-mac-x86_64.app.tar.gz.sig": "SIG_X64\n",
    "BotSeat-0.1.0-beta.10-win-x86_64-setup.exe": "win-bytes",
    "BotSeat-0.1.0-beta.10-win-x86_64-setup.exe.sig": "SIG_WIN\n",
    "BotSeat-0.1.0-beta.10-linux-x86_64.AppImage": "linux-bytes",
    "BotSeat-0.1.0-beta.10-linux-x86_64.AppImage.sig": "SIG_LINUX\n",
  };
  for (const [name, content] of Object.entries(files)) {
    writeFileSync(join(signedDir, name), content, "utf8");
  }

  const built = buildDesktopUpdaterManifest({
    version: "0.1.0-beta.10",
    bundleDir: signedDir,
    downloadBaseUrl: "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10/",
    releaseUrl: "https://github.com/jingyi0605/BotSeat/releases/tag/v0.1.0-beta.10",
    pubDate: "2026-12-30T12:00:00Z",
  });
  assert.equal(built.generated, true);
  const parsed = JSON.parse(readFileSync(join(signedDir, "latest.json"), "utf8"));
  assert.equal(parsed.version, "0.1.0-beta.10");
  assert.equal(parsed.pub_date, "2026-12-30T12:00:00Z");
  assert.equal(parsed.platforms["darwin-aarch64"].signature, "SIG_ARM64");
  assert.equal(
    parsed.platforms["darwin-aarch64"].url,
    "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10/BotSeat-0.1.0-beta.10-mac-arm64.app.tar.gz"
  );
  assert.equal(parsed.platforms["windows-x86_64"].signature, "SIG_WIN");
  assert.equal(parsed.platforms["linux-x86_64"].signature, "SIG_LINUX");

  // Partial signatures must fail loudly rather than publishing an incomplete manifest.
  const partialDir = mkdtempSync(join(tmpdir(), "botseat-updater-partial-"));
  writeFileSync(join(partialDir, "BotSeat-0.1.0-beta.10-mac-arm64.app.tar.gz"), "bytes");
  writeFileSync(join(partialDir, "BotSeat-0.1.0-beta.10-mac-arm64.app.tar.gz.sig"), "SIG");
  assert.throws(
    () =>
      buildDesktopUpdaterManifest({
        version: "0.1.0-beta.10",
        bundleDir: partialDir,
        downloadBaseUrl: "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10",
      }),
    /Incomplete desktop updater artifacts/
  );
});
