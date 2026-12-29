import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { parseExtraTargetDirs, pruneProfile, runPrune } from "./prune-target.mjs";

function writeSizedFile(filePath, sizeBytes, mtimeDate) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, Buffer.alloc(sizeBytes, 1));
  if (mtimeDate) {
    utimesSync(filePath, mtimeDate, mtimeDate);
  }
}

test("pruneProfile keeps only newest N incremental sessions per crate and removes sibling lock files", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "botseat-prune-inc-"));
  try {
    const now = Date.now();
    const profileDir = path.join(tmp, "debug");
    const crateDir = path.join(profileDir, "incremental", "botseat_desktop-abc123");

    const tNewest = new Date(now - 20 * 60 * 1000);
    const tSecond = new Date(now - 40 * 60 * 1000);
    const tThird = new Date(now - 60 * 60 * 1000);
    const tFourth = new Date(now - 90 * 60 * 1000);

    writeSizedFile(path.join(crateDir, "s-newest", "dep-graph.bin"), 4096, tNewest);
    writeSizedFile(path.join(crateDir, "s-newest.lock"), 32, tNewest);
    writeSizedFile(path.join(crateDir, "s-second", "dep-graph.bin"), 4096, tSecond);
    writeSizedFile(path.join(crateDir, "s-second.lock"), 32, tSecond);
    writeSizedFile(path.join(crateDir, "s-third-working", "dep-graph.bin"), 8192, tThird);
    writeSizedFile(path.join(crateDir, "s-third.lock"), 32, tThird);
    writeSizedFile(path.join(crateDir, "s-fourth", "dep-graph.bin"), 8192, tFourth);
    writeSizedFile(path.join(crateDir, "s-fourth.lock"), 32, tFourth);

    const res = pruneProfile(profileDir, 100 * 1024 * 1024, {
      now,
      keepIncSessions: 2,
      dryRun: false,
    });

    assert.equal(res.removedCount, 2);
    assert.equal(existsSync(path.join(crateDir, "s-newest")), true);
    assert.equal(existsSync(path.join(crateDir, "s-newest.lock")), true);
    assert.equal(existsSync(path.join(crateDir, "s-second")), true);
    assert.equal(existsSync(path.join(crateDir, "s-second.lock")), true);
    assert.equal(existsSync(path.join(crateDir, "s-third-working")), false);
    assert.equal(existsSync(path.join(crateDir, "s-third.lock")), false);
    assert.equal(existsSync(path.join(crateDir, "s-fourth")), false);
    assert.equal(existsSync(path.join(crateDir, "s-fourth.lock")), false);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("pruneProfile protects sessions touched within 10-minute recent guard", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "botseat-prune-guard-"));
  try {
    const now = Date.now();
    const profileDir = path.join(tmp, "debug");
    const crateDir = path.join(profileDir, "incremental", "botseat_server-xyz");

    const t1 = new Date(now - 1 * 60 * 1000);
    const t2 = new Date(now - 2 * 60 * 1000);
    const t3 = new Date(now - 3 * 60 * 1000);

    writeSizedFile(path.join(crateDir, "s-1", "data.bin"), 4096, t1);
    writeSizedFile(path.join(crateDir, "s-2", "data.bin"), 4096, t2);
    writeSizedFile(path.join(crateDir, "s-3", "data.bin"), 4096, t3);

    const res = pruneProfile(profileDir, 1024, { now, keepIncSessions: 2 });
    assert.equal(res.removedCount, 0);
    assert.equal(existsSync(path.join(crateDir, "s-3")), true);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("runPrune covers symlinked worktree targets, src-tauri/target/debug, and BOTSEAT_EXTRA_TARGET_DIRS", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "botseat-prune-wt-"));
  try {
    const now = Date.now();
    const oldTime = new Date(now - 5 * 24 * 60 * 60 * 1000);
    const mainRoot = path.join(tmp, "main");
    const wtRoot = path.join(tmp, "wt");
    const extraTarget = path.join(tmp, "extra-shared-target");

    mkdirSync(path.join(mainRoot, "target", "debug", "deps"), { recursive: true });
    mkdirSync(path.join(mainRoot, "apps", "desktop", "src-tauri", "target", "debug", "deps"), {
      recursive: true,
    });
    mkdirSync(path.join(wtRoot, "apps", "desktop", "src-tauri"), { recursive: true });
    mkdirSync(path.join(extraTarget, "debug", "deps"), { recursive: true });

    symlinkSync(path.join(mainRoot, "target"), path.join(wtRoot, "target"));
    symlinkSync(
      path.join(mainRoot, "apps", "desktop", "src-tauri", "target"),
      path.join(wtRoot, "apps", "desktop", "src-tauri", "target"),
    );

    const staleMainDep = path.join(mainRoot, "target", "debug", "deps", "old_main.rlib");
    const staleTauriDep = path.join(
      mainRoot,
      "apps",
      "desktop",
      "src-tauri",
      "target",
      "debug",
      "deps",
      "old_tauri.rlib",
    );
    const staleExtraDep = path.join(extraTarget, "debug", "deps", "old_extra.rlib");

    writeSizedFile(staleMainDep, 2048, oldTime);
    writeSizedFile(staleTauriDep, 4096, oldTime);
    writeSizedFile(staleExtraDep, 1024, oldTime);

    const res = runPrune({
      root: wtRoot,
      env: {
        BOTSEAT_EXTRA_TARGET_DIRS: `${extraTarget}:4`,
      },
      force: true,
      quiet: true,
      now,
    });

    assert.equal(res.skipped, false);
    assert.equal(res.totalRemoved, 3);
    assert.equal(existsSync(staleMainDep), false);
    assert.equal(existsSync(staleTauriDep), false);
    assert.equal(existsSync(staleExtraDep), false);
    assert.equal(parseExtraTargetDirs(`${extraTarget}:4`).length, 1);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});
