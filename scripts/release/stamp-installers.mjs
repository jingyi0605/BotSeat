#!/usr/bin/env node
// Stamp `install.sh` / `install.ps1` with the release tag they are published under, so that
// `.../releases/download/<tag>/install.sh` installs exactly <tag> by default.
//
// Usage: node scripts/release/stamp-installers.mjs <vX.Y.Z[-pre]> <source-dir> <output-dir>

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const RELEASE_TAG_PLACEHOLDER = "@BOTSEAT_RELEASE_TAG@";
export const INSTALLER_FILES = ["install.sh", "install.ps1"];

export function stampInstaller(source, tag, name = "installer") {
  if (!/^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(tag)) {
    throw new Error(`Invalid release tag \`${tag}\` (expected vX.Y.Z or vX.Y.Z-pre).`);
  }
  const count = source.split(RELEASE_TAG_PLACEHOLDER).length - 1;
  if (count !== 1) {
    throw new Error(`${name} must contain ${RELEASE_TAG_PLACEHOLDER} exactly once (found ${count}).`);
  }
  return source.replace(RELEASE_TAG_PLACEHOLDER, tag);
}

export function stampInstallers(tag, sourceDir, outputDir) {
  for (const file of INSTALLER_FILES) {
    const source = readFileSync(join(sourceDir, file), "utf8");
    writeFileSync(join(outputDir, file), stampInstaller(source, tag, file));
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [tag, sourceDir, outputDir] = process.argv.slice(2);
  if (!tag || !sourceDir || !outputDir) {
    console.error("Usage: stamp-installers.mjs <vX.Y.Z> <source-dir> <output-dir>");
    process.exit(2);
  }
  stampInstallers(tag, sourceDir, outputDir);
  console.log(`Stamped ${INSTALLER_FILES.join(", ")} with ${tag}`);
}
