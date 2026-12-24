#!/usr/bin/env node
// Automatic Cargo target cache garbage collector for botseat-rs.
//
// Keeps incremental builds fast by retaining recent artifacts while pruning
// stale hashed files in `deps/` and `incremental/` and enforcing per-profile
// disk ceilings so `target/` never silently balloons to 100+ GiB.
//
// Environment variables:
//   BOTSEAT_AUTO_PRUNE_TARGET=0        Disable automatic pruning when called from hooks
//   BOTSEAT_TARGET_MAX_AGE_DAYS=3      Prune deps/incremental entries older than N days
//   BOTSEAT_TARGET_DEBUG_MAX_GB=16     Soft ceiling for target/debug (GiB)
//   BOTSEAT_TARGET_DEV_MAX_GB=8        Soft ceiling for target/dev-backend (GiB)
//   BOTSEAT_TARGET_PRUNE_INTERVAL_H=6  Throttle interval between automatic runs (hours)
//
// CLI flags:
//   --force    Ignore throttle interval
//   --dry-run  Report what would be deleted without modifying files
//   --quiet    Suppress output when nothing was pruned

import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";

const args = new Set(process.argv.slice(2));
const force = args.has("--force");
const dryRun = args.has("--dry-run");
const quiet = args.has("--quiet");

if (!force && process.env.BOTSEAT_AUTO_PRUNE_TARGET === "0") {
  process.exit(0);
}

const ROOT = process.cwd();
const TARGET_ROOT = path.join(ROOT, "target");
const STAMP_FILE = path.join(TARGET_ROOT, ".botseat-prune-stamp");

const MAX_AGE_DAYS = Math.max(0.5, Number(process.env.BOTSEAT_TARGET_MAX_AGE_DAYS || 3));
const DEBUG_MAX_GB = Math.max(2, Number(process.env.BOTSEAT_TARGET_DEBUG_MAX_GB || 16));
const DEV_MAX_GB = Math.max(2, Number(process.env.BOTSEAT_TARGET_DEV_MAX_GB || 8));
const INTERVAL_HOURS = Math.max(0.5, Number(process.env.BOTSEAT_TARGET_PRUNE_INTERVAL_H || 6));

const GiB = 1024 ** 3;
const NOW = Date.now();
const MAX_AGE_MS = MAX_AGE_DAYS * 24 * 60 * 60 * 1000;
const INTERVAL_MS = INTERVAL_HOURS * 60 * 60 * 1000;

function formatBytes(bytes) {
  if (bytes >= GiB) return `${(bytes / GiB).toFixed(2)} GiB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}

function shouldSkipByThrottle() {
  if (force || dryRun) return false;
  try {
    if (!existsSync(STAMP_FILE)) return false;
    const last = Number(readFileSync(STAMP_FILE, "utf8").trim());
    return Number.isFinite(last) && NOW - last < INTERVAL_MS;
  } catch {
    return false;
  }
}

function writeStamp() {
  if (dryRun) return;
  try {
    mkdirSync(TARGET_ROOT, { recursive: true });
    writeFileSync(STAMP_FILE, `${NOW}\n`, "utf8");
  } catch {
    // Never fail builds/tests on stamp write issues.
  }
}

function dirSizeAndMtime(dirPath) {
  let bytes = 0;
  let newestMtime = 0;
  const stack = [dirPath];
  while (stack.length > 0) {
    const current = stack.pop();
    let entries;
    try {
      entries = readdirSync(current, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      let st;
      try {
        st = lstatSync(full);
      } catch {
        continue;
      }
      if (st.mtimeMs > newestMtime) newestMtime = st.mtimeMs;
      if (st.isDirectory()) {
        stack.push(full);
      } else {
        bytes += st.size;
      }
    }
  }
  return { bytes, newestMtime };
}

function collectPrunableItems(profileDir) {
  const items = [];

  // 1. Top-level incremental crate session directories (`incremental/<crate-hash>`)
  const incDir = path.join(profileDir, "incremental");
  if (existsSync(incDir)) {
    let crates = [];
    try {
      crates = readdirSync(incDir, { withFileTypes: true });
    } catch {
      crates = [];
    }
    for (const crateEntry of crates) {
      if (!crateEntry.isDirectory()) continue;
      const cratePath = path.join(incDir, crateEntry.name);
      const { bytes, newestMtime } = dirSizeAndMtime(cratePath);
      items.push({
        path: cratePath,
        isDir: true,
        bytes,
        mtimeMs: newestMtime || 0,
      });
    }
  }

  // 2. Files inside `deps/` (stale hashed test binaries, .rlib, .rmeta, .d, .dSYM)
  const depsDir = path.join(profileDir, "deps");
  if (existsSync(depsDir)) {
    let entries = [];
    try {
      entries = readdirSync(depsDir, { withFileTypes: true });
    } catch {
      entries = [];
    }
    for (const entry of entries) {
      const full = path.join(depsDir, entry.name);
      let st;
      try {
        st = lstatSync(full);
      } catch {
        continue;
      }
      if (st.isDirectory()) {
        const { bytes, newestMtime } = dirSizeAndMtime(full);
        items.push({ path: full, isDir: true, bytes, mtimeMs: newestMtime || st.mtimeMs });
      } else {
        items.push({ path: full, isDir: false, bytes: st.size, mtimeMs: st.mtimeMs });
      }
    }
  }

  return items;
}

function removeItem(item) {
  if (dryRun) return true;
  try {
    if (item.isDir) {
      rmSync(item.path, { recursive: true, force: true });
    } else {
      unlinkSync(item.path);
    }
    return true;
  } catch {
    return false;
  }
}

function pruneProfile(profileDir, maxBytes) {
  if (!existsSync(profileDir)) return { removedCount: 0, reclaimedBytes: 0 };

  const items = collectPrunableItems(profileDir);
  if (items.length === 0) return { removedCount: 0, reclaimedBytes: 0 };

  let totalBytes = items.reduce((sum, item) => sum + item.bytes, 0);
  let removedCount = 0;
  let reclaimedBytes = 0;

  // Phase 1: remove stale items older than MAX_AGE_MS (never touch items touched within last 10 min)
  const recentGuardMs = 10 * 60 * 1000;
  const remaining = [];
  for (const item of items) {
    const ageMs = NOW - item.mtimeMs;
    if (ageMs > MAX_AGE_MS && ageMs > recentGuardMs) {
      if (removeItem(item)) {
        removedCount += 1;
        reclaimedBytes += item.bytes;
        totalBytes -= item.bytes;
        continue;
      }
    }
    remaining.push(item);
  }

  // Phase 2: if still above ceiling, evict oldest entries down to 80% of ceiling
  if (totalBytes > maxBytes) {
    const targetBytes = Math.floor(maxBytes * 0.8);
    remaining.sort((a, b) => a.mtimeMs - b.mtimeMs);
    for (const item of remaining) {
      if (totalBytes <= targetBytes) break;
      if (NOW - item.mtimeMs < recentGuardMs) continue;
      if (removeItem(item)) {
        removedCount += 1;
        reclaimedBytes += item.bytes;
        totalBytes -= item.bytes;
      }
    }
  }

  return { removedCount, reclaimedBytes };
}

function main() {
  if (!existsSync(TARGET_ROOT) || shouldSkipByThrottle()) {
    return;
  }

  const devTargetRoot = process.env.BOTSEAT_DEV_TARGET_DIR || path.join(TARGET_ROOT, "dev-backend");
  const profiles = [
    { dir: path.join(TARGET_ROOT, "debug"), maxBytes: DEBUG_MAX_GB * GiB },
    { dir: path.join(devTargetRoot, "debug"), maxBytes: DEV_MAX_GB * GiB },
    { dir: path.join(TARGET_ROOT, "llvm-cov-target", "debug"), maxBytes: 2 * GiB },
  ];

  let totalRemoved = 0;
  let totalReclaimed = 0;

  for (const profile of profiles) {
    const { removedCount, reclaimedBytes } = pruneProfile(profile.dir, profile.maxBytes);
    totalRemoved += removedCount;
    totalReclaimed += reclaimedBytes;
  }

  writeStamp();

  if (totalRemoved > 0 || !quiet) {
    const prefix = dryRun ? "[prune-target:dry-run]" : "[prune-target]";
    if (totalRemoved > 0) {
      console.log(
        `${prefix} Reclaimed ${formatBytes(totalReclaimed)} (${totalRemoved} stale cache entries).`,
      );
    } else if (!quiet) {
      console.log(`${prefix} Target cache is within limits; nothing to prune.`);
    }
  }
}

try {
  main();
} catch {
  // Never break developer workflows or CI due to cache pruning.
}
