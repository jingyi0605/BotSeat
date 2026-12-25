#!/usr/bin/env node
// Builds and signs macOS managed Lima engine assets (`botseat-engine-darwin-<arch>.tar.gz`
// and `botseat-engine-darwin-<arch>.qcow2`) from pinned upstream inputs.
//
// Usage:
//   node scripts/release/build-macos-engine.mjs <arm64|x86_64|x64> <output-directory>
//
// Environment:
//   MACOS_SIGNING_IDENTITY          Developer ID Application identity (required for real publish)
//   BOTSEAT_MACOS_ADHOC_SIGN=1      Explicit opt-in for ad-hoc (`-`) codesign in dry-run/local tests
//   BOTSEAT_MACOS_ENGINE_CACHE_DIR  Optional local cache directory for upstream Lima/Ubuntu inputs

import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { createReadStream, createWriteStream } from "node:fs";
import { chmod, copyFile, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { basename, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { componentIds, verifyEngineNotices } from "./build-windows-engine.mjs";

const LIMA_VERSION = "2.1.4";

export const LIMA_INPUTS = {
  arm64: {
    runtime: {
      url: `https://github.com/lima-vm/lima/releases/download/v${LIMA_VERSION}/lima-${LIMA_VERSION}-Darwin-arm64.tar.gz`,
      sha256: "14c5b283f1c5eb4078e5a300b8d241f69197a3e41326dfc685a69c9455917acf",
    },
    guestagents: {
      url: `https://github.com/lima-vm/lima/releases/download/v${LIMA_VERSION}/lima-additional-guestagents-${LIMA_VERSION}-Darwin-arm64.tar.gz`,
      sha256: "475c9dbcda16ebbae239c57758c487d5c255aa13d9e6db437dae964d03f9414c",
    },
    image: {
      url: "https://cloud-images.ubuntu.com/jammy/20261213/jammy-server-cloudimg-arm64.img",
      sha256: "da58081ede3524e4807735659f93c34e5ca15a329a382f720bbc4ea0b7d3b0fb",
    },
  },
  x86_64: {
    runtime: {
      url: `https://github.com/lima-vm/lima/releases/download/v${LIMA_VERSION}/lima-${LIMA_VERSION}-Darwin-x86_64.tar.gz`,
      sha256: "57f319f2d2b3e781cdceaaf58efc0cae92e31ccc774fee988df438c3a22feb45",
    },
    guestagents: {
      url: `https://github.com/lima-vm/lima/releases/download/v${LIMA_VERSION}/lima-additional-guestagents-${LIMA_VERSION}-Darwin-x86_64.tar.gz`,
      sha256: "c36676c01551a4057bcd3586989fe068f9b408c6be3ae6e86cd8e95cc4032781",
    },
    image: {
      url: "https://cloud-images.ubuntu.com/jammy/20261213/jammy-server-cloudimg-amd64.img",
      sha256: "3b788f8261b332ecda073aae2d3eed458b54a824479c045a4902bc4861932143",
    },
  },
};

export function normalizeMacArch(raw) {
  if (raw === "arm64" || raw === "aarch64") return "arm64";
  if (raw === "x86_64" || raw === "x64") return "x86_64";
  throw new Error(`Unsupported macOS architecture: ${raw} (expected arm64 or x86_64)`);
}

async function sha256File(filePath) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(filePath)) {
    hash.update(chunk);
  }
  return hash.digest("hex");
}

function runCommand(cmd, args, cwd) {
  const res = spawnSync(cmd, args, { cwd, stdio: "inherit" });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`${cmd} ${args.join(" ")} exited with status ${res.status}`);
  }
}

async function downloadVerified(url, expectedSha256, destination, cacheDir) {
  const filename = new URL(url).pathname.split("/").pop() ?? basename(destination);
  if (cacheDir) {
    const cached = join(resolve(cacheDir), filename);
    try {
      if ((await sha256File(cached)) === expectedSha256) {
        console.log(`Reusing verified cached input: ${filename}`);
        await copyFile(cached, destination);
        return;
      }
    } catch {
      // Cache miss or unreadable; proceed with download.
    }
  }

  console.log(`Downloading ${url} ...`);
  const response = await fetch(url, { redirect: "follow" });
  if (!response.ok || !response.body) {
    throw new Error(`Could not download ${url} (HTTP ${response.status})`);
  }
  await pipeline(Readable.fromWeb(response.body), createWriteStream(destination));

  const actual = await sha256File(destination);
  if (actual !== expectedSha256) {
    throw new Error(`Unexpected SHA-256 for ${url}: expected ${expectedSha256}, got ${actual}`);
  }

  if (cacheDir) {
    await mkdir(resolve(cacheDir), { recursive: true });
    await copyFile(destination, join(resolve(cacheDir), filename));
  }
}

async function listFilesRecursive(dir) {
  const results = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...(await listFilesRecursive(full)));
    } else if (entry.isFile()) {
      results.push(full);
    }
  }
  return results;
}

async function signMachOFiles(directory, identity, entitlements, adhoc) {
  const files = await listFilesRecursive(directory);
  let signedCount = 0;
  for (const filePath of files) {
    const probe = spawnSync("file", ["-b", filePath], { encoding: "utf8" });
    if (probe.status !== 0 || !probe.stdout.includes("Mach-O")) continue;

    const signArgs = adhoc
      ? ["--force", "--entitlements", entitlements, "--sign", "-", filePath]
      : [
          "--force",
          "--options",
          "runtime",
          "--timestamp",
          "--entitlements",
          entitlements,
          "--sign",
          identity,
          filePath,
        ];
    runCommand("codesign", signArgs);
    runCommand("codesign", ["--verify", "--strict", filePath]);
    signedCount += 1;
  }
  if (signedCount === 0) {
    throw new Error("Expected at least one Mach-O binary inside Lima runtime archive");
  }
  console.log(`Signed and verified ${signedCount} Mach-O files (adhoc=${adhoc}).`);
}

async function main() {
  const [archArg, outputArg] = process.argv.slice(2);
  if (!archArg || !outputArg) {
    console.error("Usage: node scripts/release/build-macos-engine.mjs <arm64|x86_64> <output-directory>");
    process.exit(1);
  }
  const arch = normalizeMacArch(archArg);
  const adhocAllowed = process.env.BOTSEAT_MACOS_ADHOC_SIGN === "1";
  const identity = process.env.MACOS_SIGNING_IDENTITY?.trim() ?? "";

  if (!identity && !adhocAllowed) {
    throw new Error(
      "MACOS_SIGNING_IDENTITY must name the Developer ID Application identity (or set BOTSEAT_MACOS_ADHOC_SIGN=1 for dry-run/local tests)."
    );
  }
  if (identity === "-" && !adhocAllowed) {
    throw new Error("Refusing ad-hoc '-' signing without BOTSEAT_MACOS_ADHOC_SIGN=1");
  }
  const useAdhoc = adhocAllowed || !identity || identity === "-";

  const entitlements = resolve("engine-assets/entitlements.engine.mac.plist");
  const componentsPath = resolve("engine-assets/macos-components.json");
  const noticesPath = resolve("THIRD-PARTY-NOTICES");

  const components = JSON.parse(await readFile(componentsPath, "utf8"));
  verifyEngineNotices(components, await readFile(noticesPath, "utf8"), "macos");

  const output = resolve(outputArg);
  const work = `${output}.work`;
  const runtimeDir = join(work, "runtime");
  const cacheDir = process.env.BOTSEAT_MACOS_ENGINE_CACHE_DIR?.trim() || "";
  const input = LIMA_INPUTS[arch];

  await rm(work, { recursive: true, force: true });
  await mkdir(runtimeDir, { recursive: true, mode: 0o700 });
  await mkdir(output, { recursive: true, mode: 0o700 });

  const runtimeInput = join(work, "lima.tar.gz");
  const guestagentsInput = join(work, "guestagents.tar.gz");
  const imageInput = join(work, "ubuntu.img");

  try {
    await downloadVerified(input.runtime.url, input.runtime.sha256, runtimeInput, cacheDir);
    await downloadVerified(input.guestagents.url, input.guestagents.sha256, guestagentsInput, cacheDir);
    await downloadVerified(input.image.url, input.image.sha256, imageInput, cacheDir);

    runCommand("tar", ["-xzf", runtimeInput, "-C", runtimeDir]);
    runCommand("tar", ["-xzf", guestagentsInput, "-C", runtimeDir]);

    await signMachOFiles(runtimeDir, identity, entitlements, useAdhoc);
    runCommand("codesign", ["--verify", "--strict", join(runtimeDir, "bin", "limactl")]);

    const runtimeAsset = join(output, `botseat-engine-darwin-${arch}.tar.gz`);
    const imageAsset = join(output, `botseat-engine-darwin-${arch}.qcow2`);

    runCommand("tar", [
      "--uid",
      "0",
      "--gid",
      "0",
      "--uname",
      "root",
      "--gname",
      "wheel",
      "-czf",
      runtimeAsset,
      "-C",
      runtimeDir,
      ".",
    ]);
    await chmod(runtimeAsset, 0o600);
    await copyFile(imageInput, imageAsset);
    await chmod(imageAsset, 0o600);

    const checksums = [
      `${await sha256File(runtimeAsset)}  ${basename(runtimeAsset)}`,
      `${await sha256File(imageAsset)}  ${basename(imageAsset)}`,
    ];
    await writeFile(join(output, "SHA256SUMS"), `${checksums.join("\n")}\n`, "utf8");
    await writeFile(
      join(output, "engine-components-macos.json"),
      `${JSON.stringify(components, null, 2)}\n`,
      "utf8"
    );
    console.log(
      `Prepared macOS ${arch} engine assets (${componentIds(components).size} reviewed components, adhoc=${useAdhoc}).`
    );
  } finally {
    await rm(work, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await main();
}
