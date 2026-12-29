#!/usr/bin/env node
// Automatic Cargo target cache garbage collector for botseat-rs.
//
// Keeps incremental builds fast by retaining recent artifacts and the newest
// incremental compilation sessions per crate while pruning stale hashed files
// in `deps/` and `incremental/` and enforcing per-profile disk ceilings so
// `target/` and `apps/desktop/src-tauri/target/` never silently balloon.
//
// Environment variables:
//   BOTSEAT_AUTO_PRUNE_TARGET=0         Disable automatic pruning when called from hooks
//   BOTSEAT_TARGET_MAX_AGE_DAYS=3       Prune deps/incremental entries older than N days
//   BOTSEAT_TARGET_KEEP_INC_SESSIONS=2  Keep at most N newest incremental sessions per crate
//   BOTSEAT_TARGET_DEBUG_MAX_GB=12      Soft ceiling for target/debug (GiB)
//   BOTSEAT_TARGET_DEV_MAX_GB=8         Soft ceiling for target/dev-backend/debug (GiB)
//   BOTSEAT_TAURI_DEBUG_MAX_GB=8        Soft ceiling for apps/desktop/src-tauri/target/debug (GiB)
//   BOTSEAT_TARGET_PRUNE_INTERVAL_H=2   Throttle interval between automatic runs (hours)
//   BOTSEAT_EXTRA_TARGET_DIRS=""        Optional comma-separated extra target dirs (`path[:maxGb]`)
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
  realpathSync,
  rmdirSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const GiB = 1024 ** 3;
const RECENT_GUARD_MS = 10 * 60 * 1000;

export function formatBytes(bytes) {
  if (bytes >= GiB) return `${(bytes / GiB).toFixed(2)} GiB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}

export function resolveRealPath(targetPath) {
  if (!existsSync(targetPath)) return null;
  try {
    return realpathSync(targetPath);
  } catch {
    return path.resolve(targetPath);
  }
}

export function expandHome(rawPath) {
  if (rawPath === "~") return os.homedir();
  if (rawPath.startsWith("~/")) {
    return path.join(os.homedir(), rawPath.slice(2));
  }
  return rawPath;
}

export function parseExtraTargetDirs(rawSpec, defaultMaxGb = 8) {
  if (!rawSpec || !rawSpec.trim()) return [];
  const results = [];
  for (const part of rawSpec.split(",")) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    let rawDir = trimmed;
    let maxGb = defaultMaxGb;
    const colonIdx = trimmed.lastIndexOf(":");
    if (colonIdx > 1) {
      const suffix = trimmed.slice(colonIdx + 1);
      const parsed = Number(suffix);
      if (Number.isFinite(parsed) && parsed > 0) {
        rawDir = trimmed.slice(0, colonIdx);
        maxGb = Math.max(1, parsed);
      }
    }
    const expanded = expandHome(rawDir);
    const debugSubdir = path.join(expanded, "debug");
    const chosenDir = existsSync(debugSubdir) ? debugSubdir : expanded;
    results.push({ dir: chosenDir, maxBytes: maxGb * GiB });
  }
  return results;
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

export function collectPrunableItems(profileDir, { keepIncSessions = 2 } = {}) {
  const items = [];
  const incCrateDirs = [];

  // 1. Per-session directories inside `incremental/<crate-hash>/<session>`
  // Keeping only the newest N sessions per crate prevents active crates from
  // accumulating tens of GiB of historical incremental sessions.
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
      incCrateDirs.push(cratePath);

      let children = [];
      try {
        children = readdirSync(cratePath, { withFileTypes: true });
      } catch {
        continue;
      }

      const sessionDirs = [];
      const lockFiles = new Map();
      const otherFiles = [];

      for (const child of children) {
        const full = path.join(cratePath, child.name);
        let st;
        try {
          st = lstatSync(full);
        } catch {
          continue;
        }
        if (st.isDirectory()) {
          const { bytes, newestMtime } = dirSizeAndMtime(full);
          sessionDirs.push({
            name: child.name,
            path: full,
            isDir: true,
            bytes,
            mtimeMs: newestMtime || st.mtimeMs,
          });
        } else if (child.name.endsWith(".lock")) {
          lockFiles.set(child.name, { path: full, bytes: st.size, mtimeMs: st.mtimeMs });
        } else {
          otherFiles.push({
            path: full,
            isDir: false,
            bytes: st.size,
            mtimeMs: st.mtimeMs,
            excessIncremental: false,
            siblingLocks: [],
          });
        }
      }

      sessionDirs.sort((a, b) => b.mtimeMs - a.mtimeMs);
      const claimedLocks = new Set();

      for (let i = 0; i < sessionDirs.length; i += 1) {
        const session = sessionDirs[i];
        const candidateLockNames = [
          `${session.name}.lock`,
          `${session.name.replace(/-working$/, "")}.lock`,
        ];
        const siblingLocks = [];
        let extraBytes = 0;
        for (const lockName of candidateLockNames) {
          if (claimedLocks.has(lockName)) continue;
          const lockInfo = lockFiles.get(lockName);
          if (lockInfo) {
            claimedLocks.add(lockName);
            siblingLocks.push(lockInfo.path);
            extraBytes += lockInfo.bytes;
          }
        }
        items.push({
          path: session.path,
          isDir: true,
          bytes: session.bytes + extraBytes,
          mtimeMs: session.mtimeMs,
          excessIncremental: i >= keepIncSessions,
          siblingLocks,
        });
      }

      for (const [lockName, lockInfo] of lockFiles.entries()) {
        if (claimedLocks.has(lockName)) continue;
        items.push({
          path: lockInfo.path,
          isDir: false,
          bytes: lockInfo.bytes,
          mtimeMs: lockInfo.mtimeMs,
          excessIncremental: true,
          siblingLocks: [],
        });
      }

      for (const file of otherFiles) {
        items.push(file);
      }
    }
  }

  // 2. Files inside `deps/` (stale hashed test binaries, .rlib, .rmeta, .d, .dSYM, .rcgu.o)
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
        items.push({
          path: full,
          isDir: true,
          bytes,
          mtimeMs: newestMtime || st.mtimeMs,
          excessIncremental: false,
          siblingLocks: [],
        });
      } else {
        items.push({
          path: full,
          isDir: false,
          bytes: st.size,
          mtimeMs: st.mtimeMs,
          excessIncremental: false,
          siblingLocks: [],
        });
      }
    }
  }

  return { items, incCrateDirs };
}

function removeItem(item, dryRun) {
  if (dryRun) return true;
  try {
    if (item.isDir) {
      rmSync(item.path, { recursive: true, force: true });
    } else {
      unlinkSync(item.path);
    }
    if (item.siblingLocks) {
      for (const lockPath of item.siblingLocks) {
        try {
          unlinkSync(lockPath);
        } catch {
          // Best-effort sibling lock cleanup.
        }
      }
    }
    return true;
  } catch {
    return false;
  }
}

export function pruneProfile(
  profileDir,
  maxBytes,
  {
    now = Date.now(),
    maxAgeMs = 3 * 24 * 60 * 60 * 1000,
    recentGuardMs = RECENT_GUARD_MS,
    keepIncSessions = 2,
    dryRun = false,
  } = {},
) {
  if (!existsSync(profileDir)) return { removedCount: 0, reclaimedBytes: 0 };

  const { items, incCrateDirs } = collectPrunableItems(profileDir, { keepIncSessions });
  if (items.length === 0) return { removedCount: 0, reclaimedBytes: 0 };

  let totalBytes = items.reduce((sum, item) => sum + item.bytes, 0);
  let removedCount = 0;
  let reclaimedBytes = 0;

  // Phase 1: remove excess incremental sessions (> keepIncSessions per crate)
  // and stale items older than maxAgeMs, always respecting recentGuardMs.
  const remaining = [];
  for (const item of items) {
    const ageMs = now - item.mtimeMs;
    const isProtectedRecent = ageMs < recentGuardMs;
    if (!isProtectedRecent && (item.excessIncremental || ageMs > maxAgeMs)) {
      if (removeItem(item, dryRun)) {
        removedCount += 1;
        reclaimedBytes += item.bytes;
        totalBytes -= item.bytes;
        continue;
      }
    }
    remaining.push(item);
  }

  // Phase 2: if still above ceiling, evict oldest entries down to 80% of ceiling.
  if (totalBytes > maxBytes) {
    const targetBytes = Math.floor(maxBytes * 0.8);
    remaining.sort((a, b) => a.mtimeMs - b.mtimeMs);
    for (const item of remaining) {
      if (totalBytes <= targetBytes) break;
      if (now - item.mtimeMs < recentGuardMs) continue;
      if (removeItem(item, dryRun)) {
        removedCount += 1;
        reclaimedBytes += item.bytes;
        totalBytes -= item.bytes;
      }
    }
  }

  // Clean up empty incremental/<crate-hash> directories left after session pruning.
  if (!dryRun && removedCount > 0) {
    for (const crateDir of incCrateDirs) {
      try {
        if (readdirSync(crateDir).length === 0) {
          rmdirSync(crateDir);
        }
      } catch {
        // Ignore non-empty or concurrently modified dirs.
      }
    }
  }

  return { removedCount, reclaimedBytes };
}

function shouldSkipByThrottle(stampFile, now, intervalMs, force, dryRun) {
  if (force || dryRun) return false;
  try {
    if (!existsSync(stampFile)) return false;
    const last = Number(readFileSync(stampFile, "utf8").trim());
    return Number.isFinite(last) && now - last < intervalMs;
  } catch {
    return false;
  }
}

function writeStamp(targetRoot, stampFile, now, dryRun) {
  if (dryRun) return;
  try {
    mkdirSync(targetRoot, { recursive: true });
    writeFileSync(stampFile, `${now}\n`, "utf8");
  } catch {
    // Never fail builds/tests on stamp write issues.
  }
}

export function runPrune({
  root = process.cwd(),
  env = process.env,
  force = false,
  dryRun = false,
  quiet = false,
  now = Date.now(),
} = {}) {
  if (!force && env.BOTSEAT_AUTO_PRUNE_TARGET === "0") {
    return { skipped: true, totalRemoved: 0, totalReclaimed: 0 };
  }

  const rawTargetRoot = path.join(root, "target");
  const targetRoot = resolveRealPath(rawTargetRoot) || rawTargetRoot;
  const stampFile = path.join(targetRoot, ".botseat-prune-stamp");

  const maxAgeDays = Math.max(0.5, Number(env.BOTSEAT_TARGET_MAX_AGE_DAYS || 3));
  const keepIncSessions = Math.max(1, Math.floor(Number(env.BOTSEAT_TARGET_KEEP_INC_SESSIONS || 2)));
  const debugMaxGb = Math.max(2, Number(env.BOTSEAT_TARGET_DEBUG_MAX_GB || 12));
  const devMaxGb = Math.max(2, Number(env.BOTSEAT_TARGET_DEV_MAX_GB || 8));
  const tauriDebugMaxGb = Math.max(2, Number(env.BOTSEAT_TAURI_DEBUG_MAX_GB || 8));
  const intervalHours = Math.max(0.25, Number(env.BOTSEAT_TARGET_PRUNE_INTERVAL_H || 2));

  const maxAgeMs = maxAgeDays * 24 * 60 * 60 * 1000;
  const intervalMs = intervalHours * 60 * 60 * 1000;

  if (shouldSkipByThrottle(stampFile, now, intervalMs, force, dryRun)) {
    return { skipped: true, totalRemoved: 0, totalReclaimed: 0 };
  }

  const devTargetRoot = env.BOTSEAT_DEV_TARGET_DIR || path.join(targetRoot, "dev-backend");
  const tauriTargetRoot = path.join(root, "apps", "desktop", "src-tauri", "target");

  const candidateProfiles = [
    { dir: path.join(targetRoot, "debug"), maxBytes: debugMaxGb * GiB },
    { dir: path.join(devTargetRoot, "debug"), maxBytes: devMaxGb * GiB },
    { dir: path.join(tauriTargetRoot, "debug"), maxBytes: tauriDebugMaxGb * GiB },
    { dir: path.join(targetRoot, "llvm-cov-target", "debug"), maxBytes: 2 * GiB },
    ...parseExtraTargetDirs(env.BOTSEAT_EXTRA_TARGET_DIRS),
  ];

  const seenRealDirs = new Set();
  const profiles = [];
  for (const candidate of candidateProfiles) {
    const resolved = resolveRealPath(candidate.dir);
    if (!resolved || seenRealDirs.has(resolved)) continue;
    seenRealDirs.add(resolved);
    profiles.push({ dir: resolved, maxBytes: candidate.maxBytes });
  }

  if (profiles.length === 0) {
    return { skipped: false, totalRemoved: 0, totalReclaimed: 0 };
  }

  let totalRemoved = 0;
  let totalReclaimed = 0;

  for (const profile of profiles) {
    const { removedCount, reclaimedBytes } = pruneProfile(profile.dir, profile.maxBytes, {
      now,
      maxAgeMs,
      keepIncSessions,
      dryRun,
    });
    totalRemoved += removedCount;
    totalReclaimed += reclaimedBytes;
  }

  if (existsSync(targetRoot)) {
    writeStamp(targetRoot, stampFile, now, dryRun);
  }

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

  return { skipped: false, totalRemoved, totalReclaimed };
}

const isMainModule =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isMainModule) {
  try {
    const args = new Set(process.argv.slice(2));
    runPrune({
      force: args.has("--force"),
      dryRun: args.has("--dry-run"),
      quiet: args.has("--quiet"),
    });
  } catch {
    // Never break developer workflows or CI due to cache pruning.
  }
}
