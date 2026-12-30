#!/usr/bin/env node
// Prunes non-main, blocked, and superseded GitHub Actions caches so main-branch
// release caches never hit the 10 GiB repository cache cap and get LRU-evicted.

import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const BLOCKED_PREFIXES = ["buildkit-", "index-", "flutter-linux-"];

export function isBlockedCacheKey(key) {
  return BLOCKED_PREFIXES.some((prefix) => key.startsWith(prefix));
}

export function cacheGroupKey(key) {
  if (key.startsWith("v0-rust-")) {
    return key.replace(/-[0-9a-f]{8}-[0-9a-f]{8}$/i, "");
  }
  if (key.startsWith("node-cache-")) {
    return key.replace(/-[0-9a-f]{64}$/i, "");
  }
  if (key.startsWith("gradle-home-v1|")) {
    return key.replace(/\[[0-9a-f]+\]-[0-9a-f]+$/i, "");
  }
  if (key.startsWith("gradle-")) {
    return key.replace(/-[0-9a-f]{32,}$/i, "");
  }
  return key;
}

export function selectCachesToPrune(caches, { defaultBranch = "refs/heads/main" } = {}) {
  const remove = [];
  const mainGroups = new Map();

  for (const cache of caches) {
    if (isBlockedCacheKey(cache.key)) {
      remove.push({ cache, reason: "blocked-prefix" });
      continue;
    }
    if (cache.ref !== defaultBranch) {
      remove.push({ cache, reason: "non-main-ref" });
      continue;
    }
    const group = cacheGroupKey(cache.key);
    const list = mainGroups.get(group) ?? [];
    list.push(cache);
    mainGroups.set(group, list);
  }

  const keep = [];
  for (const entries of mainGroups.values()) {
    entries.sort((a, b) => {
      const timeCmp = String(b.created_at ?? "").localeCompare(String(a.created_at ?? ""));
      if (timeCmp !== 0) return timeCmp;
      return Number(b.id ?? 0) - Number(a.id ?? 0);
    });
    keep.push(entries[0]);
    for (const stale of entries.slice(1)) {
      remove.push({ cache: stale, reason: "superseded-key" });
    }
  }

  return { keep, remove };
}

function ghJsonPages(apiPath) {
  const raw = execFileSync("gh", ["api", "--paginate", "--slurp", apiPath], {
    encoding: "utf8",
  });
  return JSON.parse(raw);
}

function resolveRepo(argRepo) {
  if (argRepo) return argRepo;
  if (process.env.GITHUB_REPOSITORY) return process.env.GITHUB_REPOSITORY;
  return execFileSync("gh", ["repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"], {
    encoding: "utf8",
  }).trim();
}

function formatMiB(bytes) {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function main(argv) {
  let dryRun = false;
  let argRepo = "";
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--dry-run") {
      dryRun = true;
    } else if (argv[i] === "--repo" && argv[i + 1]) {
      argRepo = argv[i + 1];
      i += 1;
    } else {
      throw new Error(`Unknown argument: ${argv[i]}`);
    }
  }

  const repo = resolveRepo(argRepo);
  const pages = ghJsonPages(`repos/${repo}/actions/caches?per_page=100`);
  const caches = pages.flatMap((page) => page.actions_caches ?? []);
  const { keep, remove } = selectCachesToPrune(caches);

  const keepBytes = keep.reduce((sum, c) => sum + (c.size_in_bytes ?? 0), 0);
  const removeBytes = remove.reduce((sum, item) => sum + (item.cache.size_in_bytes ?? 0), 0);
  console.log(
    `Scanned ${caches.length} caches in ${repo}: keeping ${keep.length} (${formatMiB(keepBytes)}), pruning ${remove.length} (${formatMiB(removeBytes)})${dryRun ? " [dry-run]" : ""}.`
  );

  let deleted = 0;
  for (const { cache, reason } of remove) {
    console.log(
      `  ${dryRun ? "WOULD DELETE" : "DELETE"} [${reason}] id=${cache.id} ref=${cache.ref} size=${formatMiB(cache.size_in_bytes ?? 0)} key=${cache.key}`
    );
    if (dryRun) continue;
    try {
      execFileSync("gh", ["api", "-X", "DELETE", `repos/${repo}/actions/caches/${cache.id}`], {
        stdio: "ignore",
      });
      deleted += 1;
    } catch (err) {
      // Cache may already have been evicted concurrently; log and continue.
      console.warn(`  WARN failed to delete cache id=${cache.id}: ${err.message}`);
    }
  }

  if (!dryRun && remove.length > 0) {
    console.log(`Deleted ${deleted}/${remove.length} stale caches.`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main(process.argv.slice(2));
}
