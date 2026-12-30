#!/usr/bin/env node
// Generates a Tauri v2 updater `latest.json` manifest from signed desktop release artifacts
// staged inside a release bundle directory.

import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export function desktopUpdaterPlatformSpecs(version) {
  return [
    {
      platform: "darwin-aarch64",
      payload: `BotSeat-${version}-mac-arm64.app.tar.gz`,
      signature: `BotSeat-${version}-mac-arm64.app.tar.gz.sig`,
    },
    {
      platform: "darwin-x86_64",
      payload: `BotSeat-${version}-mac-x86_64.app.tar.gz`,
      signature: `BotSeat-${version}-mac-x86_64.app.tar.gz.sig`,
    },
    {
      platform: "windows-x86_64",
      payload: `BotSeat-${version}-win-x86_64-setup.exe`,
      signature: `BotSeat-${version}-win-x86_64-setup.exe.sig`,
    },
    {
      platform: "linux-x86_64",
      payload: `BotSeat-${version}-linux-x86_64.AppImage`,
      signature: `BotSeat-${version}-linux-x86_64.AppImage.sig`,
    },
  ];
}

export function buildDesktopUpdaterManifest({
  version,
  bundleDir,
  downloadBaseUrl,
  releaseUrl = "",
  pubDate = new Date().toISOString(),
  notes = "",
}) {
  if (!version || typeof version !== "string") {
    throw new Error("Missing required --version");
  }
  if (!bundleDir || typeof bundleDir !== "string") {
    throw new Error("Missing required --bundle-dir");
  }
  if (!downloadBaseUrl || typeof downloadBaseUrl !== "string") {
    throw new Error("Missing required --download-base");
  }

  const base = downloadBaseUrl.replace(/\/+$/, "");
  const specs = desktopUpdaterPlatformSpecs(version);
  const existingSigs = specs.filter((spec) => existsSync(join(bundleDir, spec.signature)));

  if (existingSigs.length === 0) {
    return { generated: false, manifest: null, outputPath: null };
  }

  const missing = [];
  const platforms = {};

  for (const spec of specs) {
    const payloadPath = join(bundleDir, spec.payload);
    const sigPath = join(bundleDir, spec.signature);
    if (!existsSync(payloadPath)) {
      missing.push(spec.payload);
      continue;
    }
    if (!existsSync(sigPath)) {
      missing.push(spec.signature);
      continue;
    }
    const signature = readFileSync(sigPath, "utf8").trim();
    if (!signature) {
      missing.push(`${spec.signature} (empty)`);
      continue;
    }
    platforms[spec.platform] = {
      signature,
      url: `${base}/${encodeURIComponent(spec.payload)}`,
    };
  }

  if (missing.length > 0) {
    throw new Error(
      `Incomplete desktop updater artifacts in ${bundleDir}; missing: ${missing.join(", ")}`
    );
  }

  const resolvedNotes =
    notes.trim() || (releaseUrl.trim() ? `See release notes at ${releaseUrl.trim()}` : `BotSeat v${version}`);

  const manifest = {
    version,
    notes: resolvedNotes,
    pub_date: pubDate,
    platforms,
  };

  const outputPath = join(bundleDir, "latest.json");
  writeFileSync(outputPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  return { generated: true, manifest, outputPath };
}

function parseCliArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i];
    const value = argv[i + 1];
    if (!key.startsWith("--") || value === undefined) {
      throw new Error(`Unexpected argument: ${key}`);
    }
    out[key.slice(2)] = value;
    i += 1;
  }
  return out;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const args = parseCliArgs(process.argv.slice(2));
  const result = buildDesktopUpdaterManifest({
    version: args.version,
    bundleDir: args["bundle-dir"],
    downloadBaseUrl: args["download-base"],
    releaseUrl: args["release-url"] ?? "",
    pubDate: args["pub-date"] || new Date().toISOString(),
    notes: args.notes ?? "",
  });
  if (result.generated) {
    console.log(
      `[updater-manifest] Generated ${result.outputPath} for v${result.manifest.version} (${Object.keys(result.manifest.platforms).join(", ")})`
    );
  } else {
    console.log(
      "[updater-manifest] No desktop updater .sig files present; skipping latest.json generation."
    );
  }
}
