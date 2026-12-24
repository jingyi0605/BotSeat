import type { MemorySnapshotFact } from "./types";

export interface MemorySnapshotDiffResult {
  removed: MemorySnapshotFact[];
  added: MemorySnapshotFact[];
  unchanged: MemorySnapshotFact[];
}

/**
 * Exact `(logicalId, tier)` diff between a retained snapshot and the current active fact set.
 * Facts erased by permanent deletion are skipped from comparison.
 */
export function diffMemorySnapshot(
  snapshotFacts: readonly MemorySnapshotFact[],
  currentFacts: readonly MemorySnapshotFact[],
): MemorySnapshotDiffResult {
  const validSnapshot = snapshotFacts.filter((f) => !f.erased && f.fact.trim().length > 0);
  const validCurrent = currentFacts.filter((f) => !f.erased && f.fact.trim().length > 0);
  const key = (fact: MemorySnapshotFact) => `${fact.logicalId}:${fact.tier}`;
  const snapshotMap = new Map(validSnapshot.map((f) => [key(f), f]));
  const currentMap = new Map(validCurrent.map((f) => [key(f), f]));

  const unchanged: MemorySnapshotFact[] = [];
  const removed: MemorySnapshotFact[] = [];
  const added: MemorySnapshotFact[] = [];

  for (const fact of validSnapshot) {
    const cur = currentMap.get(key(fact));
    if (cur && cur.fact === fact.fact) {
      unchanged.push(fact);
    } else {
      removed.push(fact);
    }
  }

  for (const fact of validCurrent) {
    const prev = snapshotMap.get(key(fact));
    if (!prev || prev.fact !== fact.fact) {
      added.push(fact);
    }
  }

  return { removed, added, unchanged };
}

export interface IdentityDiffLine {
  kind: "added" | "removed" | "unchanged";
  text: string;
}

/**
 * Pure TypeScript line-level LCS diff for bot identity instructions (bounded up to 20k chars).
 * Falls back cleanly to block diff if either side has an extreme number of lines (> 800) so UI
 * rendering stays instantaneous without extra npm dependencies.
 */
export function diffIdentityLines(before: string, after: string): IdentityDiffLine[] {
  const split = (value: string) => (value === "" ? [] : value.split(/\r?\n/));
  const a = split(before);
  const b = split(after);

  if (a.length === 0 && b.length === 0) return [];
  if (a.length === 0) return b.map((text) => ({ kind: "added", text }));
  if (b.length === 0) return a.map((text) => ({ kind: "removed", text }));

  // Trim common prefix and suffix to keep the DP table compact.
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) {
    start += 1;
  }
  let endA = a.length - 1;
  let endB = b.length - 1;
  while (endA >= start && endB >= start && a[endA] === b[endB]) {
    endA -= 1;
    endB -= 1;
  }

  const prefix: IdentityDiffLine[] = a.slice(0, start).map((text) => ({ kind: "unchanged", text }));
  const suffix: IdentityDiffLine[] = a.slice(endA + 1).map((text) => ({ kind: "unchanged", text }));
  const midA = a.slice(start, endA + 1);
  const midB = b.slice(start, endB + 1);

  if (midA.length === 0) {
    return [...prefix, ...midB.map((text): IdentityDiffLine => ({ kind: "added", text })), ...suffix];
  }
  if (midB.length === 0) {
    return [...prefix, ...midA.map((text): IdentityDiffLine => ({ kind: "removed", text })), ...suffix];
  }

  // Guard worst-case O(N*M) memory for unusually huge line counts.
  if (midA.length * midB.length > 250_000) {
    return [
      ...prefix,
      ...midA.map((text): IdentityDiffLine => ({ kind: "removed", text })),
      ...midB.map((text): IdentityDiffLine => ({ kind: "added", text })),
      ...suffix,
    ];
  }

  const m = midA.length;
  const n = midB.length;
  const cols = n + 1;
  const dp = new Uint32Array((m + 1) * cols);

  for (let i = m - 1; i >= 0; i -= 1) {
    for (let j = n - 1; j >= 0; j -= 1) {
      if (midA[i] === midB[j]) {
        dp[i * cols + j] = dp[(i + 1) * cols + (j + 1)] + 1;
      } else {
        const down = dp[(i + 1) * cols + j];
        const right = dp[i * cols + (j + 1)];
        dp[i * cols + j] = down >= right ? down : right;
      }
    }
  }

  const middle: IdentityDiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (midA[i] === midB[j]) {
      middle.push({ kind: "unchanged", text: midA[i] });
      i += 1;
      j += 1;
    } else if (dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)]) {
      middle.push({ kind: "removed", text: midA[i] });
      i += 1;
    } else {
      middle.push({ kind: "added", text: midB[j] });
      j += 1;
    }
  }
  while (i < m) {
    middle.push({ kind: "removed", text: midA[i] });
    i += 1;
  }
  while (j < n) {
    middle.push({ kind: "added", text: midB[j] });
    j += 1;
  }

  return [...prefix, ...middle, ...suffix];
}

/** True when the user has an unsaved draft and the server's instructions changed underneath it. */
export function hasIdentityDraftConflict(
  draft: string | null,
  base: string,
  current: string,
): boolean {
  return draft !== null && draft !== current && base !== current;
}
