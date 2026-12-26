#!/usr/bin/env node
// Stages and validates the deterministic Windows x64 WSL2 rootfs archive
// (`botseat-engine-windows-x86_64.tar.gz`) from a raw tar exported by
// `docker buildx build --platform linux/amd64 --file engine-assets/windows-x64.Dockerfile`.
//
// Usage:
//   sudo node scripts/release/build-windows-engine.mjs --windows-rootfs <rootfs.tar> <output-dir>
//   node scripts/release/build-windows-engine.mjs --verify-notices

import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { createReadStream } from "node:fs";
import { chmod, copyFile, lstat, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

export const WINDOWS_ENGINE_ASSET = "botseat-engine-windows-x86_64.tar.gz";
export const MAX_WINDOWS_ASSET_BYTES = 768 * 1024 * 1024;

const SLUG_RE = /^[\w.+-]+$/;
const VERSION_RE = /^[\w.:+~\-]+$/;

function isHttpsUrl(value) {
  try {
    return new URL(value).protocol === "https:";
  } catch {
    return false;
  }
}

export function componentIds(inventory) {
  if (!Array.isArray(inventory)) {
    throw new Error("Expected a component inventory array.");
  }
  const ids = new Set();
  for (const entry of inventory) {
    if (
      !entry ||
      ![entry.name, entry.version, entry.license, entry.source, entry.notice].every(
        (v) => typeof v === "string" && v.length > 0
      ) ||
      !SLUG_RE.test(entry.name) ||
      !VERSION_RE.test(entry.version) ||
      !isHttpsUrl(entry.source) ||
      /^(?:unknown|unverified|pending)$/i.test(entry.license)
    ) {
      throw new Error(
        "Incomplete engine component metadata: name, pinned version, valid license, HTTPS source, and notice are required."
      );
    }
    const id = `${entry.name}@${entry.version}`;
    if (ids.has(id)) {
      throw new Error(`Duplicate component: ${id}`);
    }
    ids.add(id);
  }
  return ids;
}

export function readEngineNotices(noticesText, section = "windows") {
  const blocks = [...noticesText.matchAll(/^```engine-components-json(?: ([^\r\n]+))?\r?\n([\s\S]*?)^```\s*$/gm)];
  const block = blocks.find((m) => (m[1] ?? "windows") === section)?.[2];
  if (!block) {
    throw new Error(`THIRD-PARTY-NOTICES has no engine inventory for section '${section}'.`);
  }
  const declared = JSON.parse(block);
  componentIds(declared);
  return declared;
}

export function verifyEngineNotices(components, noticesText, section = "windows") {
  componentIds(components);
  if (!Array.isArray(components) || components.length === 0) {
    throw new Error("The staged engine inventory is empty.");
  }
  const declared = readEngineNotices(noticesText, section);
  const normalize = (list) =>
    list
      .map(({ name, version, license, source, notice }) =>
        JSON.stringify([name, version, license, source, notice])
      )
      .sort();
  if (JSON.stringify(normalize(components)) !== JSON.stringify(normalize(declared))) {
    throw new Error(`THIRD-PARTY-NOTICES (${section}) differs from the staged engine inventory.`);
  }
}

export function verifyWindowsPackageInventory(dpkgStatusText, expectedIds) {
  const installed = new Set();
  for (const paragraph of dpkgStatusText.trim().split(/\n\n+/)) {
    const fields = new Map([...paragraph.matchAll(/^([\w-]+): (.*)$/gm)].map(([, k, v]) => [k, v]));
    if (fields.get("Status") !== "install ok installed") continue;
    const arch = fields.get("Architecture");
    const id = `${fields.get("Package")}@${fields.get("Version")}`;
    if (arch !== "amd64" && arch !== "all") {
      throw new Error(`Unexpected package architecture: ${id} (${arch})`);
    }
    if (installed.has(id)) {
      throw new Error(`Duplicate installed package: ${id}`);
    }
    installed.add(id);
  }
  const declared = new Set(expectedIds);
  const added = [...installed].filter((id) => !declared.has(id)).sort();
  const missing = [...declared].filter((id) => !installed.has(id)).sort();
  if (added.length || missing.length) {
    throw new Error(
      `Windows package inventory differs. Unexpected: ${added.join(", ") || "none"}. Missing: ${missing.join(", ") || "none"}.`
    );
  }
}

async function sha256File(filePath) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(filePath)) {
    hash.update(chunk);
  }
  return hash.digest("hex");
}

function runCommand(cmd, args) {
  const res = spawnSync(cmd, args, { stdio: "inherit" });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`${cmd} ${args.join(" ")} failed with status ${res.status}`);
  }
}

export async function buildWslRootfs(sourceTar, destinationTarGz, expectedPackages) {
  if (process.platform !== "linux" || process.getuid?.() !== 0) {
    throw new Error("Build WSL rootfs as root inside an isolated Linux builder preserving numeric ownership.");
  }
  const workDir = await mkdtemp(join(tmpdir(), "botseat-rootfs-"));
  const root = join(workDir, "root");
  try {
    await mkdir(root, { mode: 0o700 });
    runCommand("tar", ["--numeric-owner", "--same-owner", "-xf", sourceTar, "-C", root]);
    await chmod(root, 0o755);

    const dpkgStatus = await readFile(join(root, "var/lib/dpkg/status"), "utf8");
    verifyWindowsPackageInventory(dpkgStatus, expectedPackages);

    for (const dir of ["etc", "etc/systemd", "etc/systemd/system"]) {
      if (!(await lstat(join(root, dir))).isDirectory()) {
        throw new Error(`Missing rootfs directory: ${dir}`);
      }
    }
    for (const bin of [
      "usr/bin/docker",
      "usr/sbin/dockerd",
      "usr/libexec/docker/cli-plugins/docker-compose",
      "usr/bin/systemctl",
      "usr/bin/flock",
      "bin/sleep",
      "usr/bin/tar",
    ]) {
      if (!(await lstat(join(root, bin))).isFile()) {
        throw new Error(`Missing rootfs executable: ${bin}`);
      }
    }

    const systemdWantsDir = "etc/systemd/system/multi-user.target.wants";
    for (const stale of [
      "etc/hostname",
      "etc/resolv.conf",
      "etc/wsl.conf",
      "etc/systemd/system/docker.service",
      `${systemdWantsDir}/docker.service`,
      `${systemdWantsDir}/containerd.service`,
      "etc/systemd/system/sockets.target.wants/docker.socket",
    ]) {
      await rm(join(root, stale), { force: true });
    }

    const wslConfLines = [
      "[boot]",
      "systemd=true",
      "[automount]",
      "root=/mnt/",
      "[interop]",
      "enabled=false",
      "appendWindowsPath=false",
    ];
    await writeFile(join(root, "etc", "wsl.conf"), `${wslConfLines.join("\n")}\n`, {
      mode: 0o644,
    });

    const dockerUnitLines = [
      "[Unit]",
      "Description=BotSeat Managed Container Engine",
      "After=network.target",
      "[Service]",
      "ExecStart=/usr/sbin/dockerd --host=unix:///var/run/docker.sock --config-file=/etc/botseat-dockerd.json",
      "Restart=on-failure",
      "Delegate=yes",
    ];
    await writeFile(
      join(root, "etc", "systemd", "system", "docker.service"),
      `${dockerUnitLines.join("\n")}\n`,
      { mode: 0o644 }
    );
    const daemonConfigPath = join(root, "etc", "botseat-dockerd.json");
    await writeFile(daemonConfigPath, "{}\n", { mode: 0o644, flag: "wx" });

    const outTar = join(workDir, "rootfs.tar");
    runCommand("tar", [
      "--sort=name",
      "--format=gnu",
      "--mtime=@0",
      "--numeric-owner",
      "-cf",
      outTar,
      "-C",
      root,
      ".",
    ]);
    runCommand("gzip", ["-n", outTar]);
    await copyFile(`${outTar}.gz`, destinationTarGz);

    const info = await stat(destinationTarGz);
    if (info.size > MAX_WINDOWS_ASSET_BYTES) {
      throw new Error(
        `${basename(destinationTarGz)} exceeds 768 MiB limit (${info.size} bytes)`
      );
    }
  } finally {
    await rm(workDir, { recursive: true, force: true });
  }
}

async function main() {
  const [mode, arg1, arg2] = process.argv.slice(2);
  const notices = await readFile(resolve("THIRD-PARTY-NOTICES"), "utf8");

  if (mode === "--verify-notices") {
    const winComponents = readEngineNotices(notices, "windows");
    const macComponents = readEngineNotices(notices, "macos");
    const macJson = JSON.parse(await readFile(resolve("engine-assets/macos-components.json"), "utf8"));
    verifyEngineNotices(macJson, notices, "macos");
    console.log(
      `Verified THIRD-PARTY-NOTICES: ${winComponents.length} Windows packages, ${macComponents.length} macOS components.`
    );
    return;
  }

  if (mode === "--windows-rootfs" && arg1 && arg2) {
    const sourceTar = resolve(arg1);
    const outDir = resolve(arg2);
    const components = readEngineNotices(notices, "windows");
    await mkdir(outDir, { recursive: true, mode: 0o700 });
    const destination = join(outDir, WINDOWS_ENGINE_ASSET);
    await buildWslRootfs(sourceTar, destination, [...componentIds(components)]);
    const digest = await sha256File(destination);
    await writeFile(join(outDir, "SHA256SUMS"), `${digest}  ${WINDOWS_ENGINE_ASSET}\n`, "utf8");
    await writeFile(
      join(outDir, "engine-components.json"),
      `${JSON.stringify(components, null, 2)}\n`,
      "utf8"
    );
    console.log(`Staged ${WINDOWS_ENGINE_ASSET} (sha256=${digest}).`);
    return;
  }

  console.error(
    "Usage: node scripts/release/build-windows-engine.mjs --windows-rootfs <rootfs.tar> <output-dir> | --verify-notices"
  );
  process.exit(1);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await main();
}
