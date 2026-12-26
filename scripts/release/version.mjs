#!/usr/bin/env node
// Single release version manager for every BotSeat artifact
// (Rust workspace crates, Cargo.lock, Desktop Tauri/npm, Mobile Flutter pubspec,
// pi-model-bridge, and Compose release templates).
//
// Usage:
//   node scripts/release/version.mjs check [--tag v0.1.0-beta.1] [--tag-prefix v|desktop-v]
//   node scripts/release/version.mjs set <version>
//
// Root Cargo.toml ([workspace.package].version) is the single source of truth.

import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const DEFAULT_ROOT = fileURLToPath(new URL("../..", import.meta.url));
export const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?$/;

const JSON_MANIFESTS = [
  "apps/desktop/package.json",
  "apps/desktop/src-tauri/tauri.conf.json",
  "services/pi-model-bridge/package.json",
];

const CARGO_LOCK_FILES = [
  "Cargo.lock",
  "apps/desktop/src-tauri/Cargo.lock",
];

const readText = (root, rel) => readFileSync(resolve(root, rel), "utf8");
const writeText = (root, rel, contents) => writeFileSync(resolve(root, rel), contents, "utf8");

export function readRootVersion(root = DEFAULT_ROOT) {
  const cargoToml = readText(root, "Cargo.toml");
  const sectionMatch = cargoToml.match(/\[workspace\.package\][\s\S]*?(?=\n\[|\s*$)/);
  if (!sectionMatch) {
    throw new Error("Cargo.toml is missing [workspace.package]");
  }
  const versionMatch = sectionMatch[0].match(/^version\s*=\s*"([^"]+)"/m);
  const version = versionMatch?.[1];
  if (!version || !SEMVER_RE.test(version)) {
    throw new Error(`Invalid [workspace.package].version in Cargo.toml: ${version ?? "missing"}`);
  }
  return version;
}

function extractWorkspaceDepVersions(cargoToml) {
  const results = [];
  const re = /^(botseat-[a-z0-9-]+)\s*=\s*\{[^}]*\bversion\s*=\s*"([^"]+)"[^}]*\bpath\s*=\s*"crates\//gm;
  for (const match of cargoToml.matchAll(re)) {
    results.push({ name: match[1], version: match[2] });
  }
  return results;
}

function extractPackageVersionFromToml(toml, fileLabel) {
  const sectionMatch = toml.match(/\[package\][\s\S]*?(?=\n\[|\s*$)/);
  if (!sectionMatch) {
    throw new Error(`${fileLabel} is missing [package]`);
  }
  const versionMatch = sectionMatch[0].match(/^version\s*=\s*"([^"]+)"/m);
  return versionMatch?.[1] ?? null;
}

function extractCargoLockBotSeatVersions(lockText) {
  const results = [];
  const re = /^name = "(botseat-[a-z0-9-]+)"\r?\nversion = "([^"]+)"/gm;
  for (const match of lockText.matchAll(re)) {
    results.push({ name: match[1], version: match[2] });
  }
  return results;
}

function extractPubspecVersion(pubspecText) {
  const match = pubspecText.match(/^version:\s*([^\s+#]+)(?:\+(\d+))?\s*$/m);
  if (!match) return null;
  return { version: match[1], buildNumber: match[2] ?? null };
}

function extractComposeReleaseVersion(text, escapedBraces) {
  const re = escapedBraces
    ? /BOTSEAT_RELEASE_VERSION:\s*"\$\{\{BOTSEAT_VERSION:-([^}]+)\}\}"/
    : /BOTSEAT_RELEASE_VERSION:\s*"\$\{BOTSEAT_VERSION:-([^}]+)\}"/;
  return text.match(re)?.[1] ?? null;
}

export function checkVersions({ root = DEFAULT_ROOT, tag, tagPrefix = "v" } = {}) {
  const version = readRootVersion(root);
  const problems = [];

  if (tag) {
    const expectedTag = `${tagPrefix}${version}`;
    if (tag !== expectedTag) {
      problems.push(`tag ${tag} does not match expected ${expectedTag}`);
    }
  }

  const rootCargo = readText(root, "Cargo.toml");
  const wsDeps = extractWorkspaceDepVersions(rootCargo);
  if (wsDeps.length === 0) {
    problems.push("Cargo.toml has no internal botseat-* [workspace.dependencies] entries");
  }
  for (const dep of wsDeps) {
    if (dep.version !== version) {
      problems.push(`Cargo.toml [workspace.dependencies].${dep.name} is ${dep.version}, expected ${version}`);
    }
  }

  for (const file of JSON_MANIFESTS) {
    const parsed = JSON.parse(readText(root, file));
    if (parsed.version !== version) {
      problems.push(`${file} is ${parsed.version ?? "missing"}, expected ${version}`);
    }
  }

  const desktopCargo = readText(root, "apps/desktop/src-tauri/Cargo.toml");
  const desktopCargoVersion = extractPackageVersionFromToml(
    desktopCargo,
    "apps/desktop/src-tauri/Cargo.toml"
  );
  if (desktopCargoVersion !== version) {
    problems.push(
      `apps/desktop/src-tauri/Cargo.toml is ${desktopCargoVersion ?? "missing"}, expected ${version}`
    );
  }

  for (const lockFile of CARGO_LOCK_FILES) {
    const entries = extractCargoLockBotSeatVersions(readText(root, lockFile));
    if (entries.length === 0) {
      problems.push(`${lockFile} has no botseat-* package entries`);
    }
    for (const entry of entries) {
      if (entry.version !== version) {
        problems.push(`${lockFile} package ${entry.name} is ${entry.version}, expected ${version}`);
      }
    }
  }

  const pubspec = extractPubspecVersion(readText(root, "apps/mobile/pubspec.yaml"));
  if (!pubspec || pubspec.version !== version) {
    problems.push(
      `apps/mobile/pubspec.yaml is ${pubspec?.version ?? "missing"}, expected ${version}`
    );
  }

  const deployComposeVer = extractComposeReleaseVersion(readText(root, "deploy/compose.yaml"), false);
  if (deployComposeVer !== version) {
    problems.push(
      `deploy/compose.yaml BOTSEAT_RELEASE_VERSION default is ${deployComposeVer ?? "missing"}, expected ${version}`
    );
  }

  const cliComposeVer = extractComposeReleaseVersion(
    readText(root, "crates/botseat-cli/src/compose/mod.rs"),
    true
  );
  if (cliComposeVer !== version) {
    problems.push(
      `crates/botseat-cli/src/compose/mod.rs BOTSEAT_RELEASE_VERSION default is ${cliComposeVer ?? "missing"}, expected ${version}`
    );
  }

  return { ok: problems.length === 0, version, problems };
}

export function setVersion(nextVersion, { root = DEFAULT_ROOT } = {}) {
  if (!nextVersion || !SEMVER_RE.test(nextVersion)) {
    throw new Error(
      `Invalid version "${nextVersion ?? ""}". Expected SemVer: <major.minor.patch[-prerelease]>`
    );
  }

  // 1. Root Cargo.toml ([workspace.package] + internal botseat-* workspace.dependencies)
  let rootCargo = readText(root, "Cargo.toml");
  rootCargo = rootCargo.replace(
    /(\[workspace\.package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m,
    `$1${nextVersion}$3`
  );
  rootCargo = rootCargo.replace(
    /^(botseat-[a-z0-9-]+\s*=\s*\{[^}]*\bversion\s*=\s*")([^"]+)("[^}]*\bpath\s*=\s*"crates\/)/gm,
    `$1${nextVersion}$3`
  );
  writeText(root, "Cargo.toml", rootCargo);

  // 2. JSON manifests
  for (const file of JSON_MANIFESTS) {
    const raw = readText(root, file);
    if (!/"version"\s*:\s*"[^"]+"/.test(raw)) {
      throw new Error(`${file} has no top-level version field`);
    }
    writeText(root, file, raw.replace(/("version"\s*:\s*")([^"]+)(")/, `$1${nextVersion}$3`));
  }

  // 3. Desktop Tauri Cargo.toml
  const desktopCargo = readText(root, "apps/desktop/src-tauri/Cargo.toml");
  writeText(
    root,
    "apps/desktop/src-tauri/Cargo.toml",
    desktopCargo.replace(/(\[package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m, `$1${nextVersion}$3`)
  );

  // 4. Cargo.lock files (workspace crates only)
  for (const lockFile of CARGO_LOCK_FILES) {
    const lockText = readText(root, lockFile);
    writeText(
      root,
      lockFile,
      lockText.replace(
        /^(name = "botseat-[a-z0-9-]+"\r?\nversion = ")([^"]+)(")/gm,
        `$1${nextVersion}$3`
      )
    );
  }

  // 5. Flutter mobile pubspec.yaml (preserve existing +buildNumber)
  const pubspec = readText(root, "apps/mobile/pubspec.yaml");
  writeText(
    root,
    "apps/mobile/pubspec.yaml",
    pubspec.replace(
      /^(version:\s*)([^\s+#]+)((?:\+\d+)?\s*)$/m,
      `$1${nextVersion}$3`
    )
  );

  // 6. Compose release templates
  const deployCompose = readText(root, "deploy/compose.yaml");
  writeText(
    root,
    "deploy/compose.yaml",
    deployCompose.replace(
      /(BOTSEAT_RELEASE_VERSION:\s*"\$\{BOTSEAT_VERSION:-)([^}]+)(\}")/,
      `$1${nextVersion}$3`
    )
  );

  const cliCompose = readText(root, "crates/botseat-cli/src/compose/mod.rs");
  writeText(
    root,
    "crates/botseat-cli/src/compose/mod.rs",
    cliCompose.replace(
      /(BOTSEAT_RELEASE_VERSION:\s*"\$\{\{BOTSEAT_VERSION:-)([^}]+)(\}\}")/,
      `$1${nextVersion}$3`
    )
  );

  const verified = checkVersions({ root });
  if (!verified.ok) {
    throw new Error(`Post-set verification failed:\n- ${verified.problems.join("\n- ")}`);
  }
  return nextVersion;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [command, ...rest] = process.argv.slice(2);
  if (command === "check") {
    const tagIndex = rest.indexOf("--tag");
    const prefixIndex = rest.indexOf("--tag-prefix");
    const tag = tagIndex >= 0 ? rest[tagIndex + 1] : undefined;
    const tagPrefix = prefixIndex >= 0 ? rest[prefixIndex + 1] : "v";
    const result = checkVersions({ tag, tagPrefix });
    if (!result.ok) {
      console.error(`Version check failed:\n- ${result.problems.join("\n- ")}`);
      process.exit(1);
    }
    console.log(`All BotSeat versions agree: ${result.version}${tag ? ` (tag ${tag})` : ""}`);
  } else if (command === "set") {
    const target = rest[0];
    const updated = setVersion(target);
    console.log(`Set BotSeat version to ${updated} across all manifests and lockfiles.`);
  } else {
    console.error(
      "Usage: node scripts/release/version.mjs <check [--tag vX] [--tag-prefix v|desktop-v] | set <version>>"
    );
    process.exit(2);
  }
}
