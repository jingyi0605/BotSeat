// Backend dev supervisor: debounced file watching, build-then-swap restarts,
// and a dedicated Cargo target dir so IDE/agent `cargo check`/`clippy` runs
// never hold the build lock the dev daemon is waiting on.
import { spawn } from "node:child_process";
import { existsSync, watch } from "node:fs";
import path from "node:path";

if (!process.env.DATABASE_URL && existsSync(".env")) {
  process.loadEnvFile(".env");
}
if (!process.env.DATABASE_URL) {
  throw new Error("Set DATABASE_URL in the repository root .env file.");
}

const ROOT = process.cwd();
const TARGET_DIR = process.env.BOTSEAT_DEV_TARGET_DIR || path.join(ROOT, "target", "dev-backend");
const DEBOUNCE_MS = Number(process.env.BOTSEAT_DEV_DEBOUNCE_MS || 800);
const STOP_TIMEOUT_MS = 15_000;
const BIN = path.join(TARGET_DIR, "debug", "botseat-daemon");
const PRUNE_SCRIPT = path.join(ROOT, "scripts", "prune-target.mjs");
const DAEMON_ARGS = ["--role", "all"];
const WATCH_PATHS = ["crates", "Cargo.toml", "Cargo.lock"];
const WATCH_EXT = new Set([".rs", ".toml", ".sql", ".lock"]);

const env = { ...process.env, CARGO_TARGET_DIR: TARGET_DIR };

let daemon = null;
let building = null;
let dirty = false;
let shuttingDown = false;
let debounceTimer = null;

const log = (msg) => console.log(`\x1b[36m[dev-backend]\x1b[0m ${msg}`);

function maybePruneTargetCache() {
  if (!existsSync(PRUNE_SCRIPT)) return;
  const child = spawn(process.execPath, [PRUNE_SCRIPT, "--quiet"], {
    cwd: ROOT,
    env: process.env,
    stdio: "inherit",
  });
  child.on("error", () => {});
}

function build() {
  return new Promise((resolve) => {
    const started = Date.now();
    building = spawn("cargo", ["build", "-p", "botseat-daemon", "--bin", "botseat-daemon"], {
      env,
      stdio: "inherit",
    });
    building.on("exit", (code, signal) => {
      building = null;
      const ok = code === 0;
      log(ok ? `build ok in ${((Date.now() - started) / 1000).toFixed(1)}s` : `build failed (${signal ?? code})`);
      resolve(ok);
    });
  });
}

function stopDaemon() {
  const child = daemon;
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      log("daemon did not exit in time; sending SIGKILL");
      child.kill("SIGKILL");
    }, STOP_TIMEOUT_MS);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
    child.kill("SIGTERM");
  });
}

function startDaemon() {
  log(`starting ${path.relative(ROOT, BIN)} ${DAEMON_ARGS.join(" ")}`);
  const child = spawn(BIN, DAEMON_ARGS, { env: process.env, stdio: "inherit" });
  child.on("exit", (code, signal) => {
    if (daemon === child) daemon = null;
    if (!shuttingDown) log(`daemon exited (${signal ?? code})`);
  });
  daemon = child;
}

// Build while the old daemon keeps serving; swap only after a successful build.
// Changes arriving mid-build mark the tree dirty and trigger one follow-up build
// instead of aborting the in-flight compile.
async function cycle() {
  if (building || shuttingDown) {
    dirty = true;
    return;
  }
  do {
    dirty = false;
    const ok = await build();
    if (shuttingDown) return;
    if (!ok) {
      if (!dirty) log(daemon ? "keeping previous daemon running; waiting for changes" : "waiting for changes");
      continue;
    }
    if (dirty) continue;
    await stopDaemon();
    if (!shuttingDown) {
      startDaemon();
      maybePruneTargetCache();
    }
  } while (dirty && !shuttingDown);
}

function onChange(file) {
  if (!file) return;
  const rel = file.toString();
  if (rel.split(path.sep).includes("target")) return;
  if (!WATCH_EXT.has(path.extname(rel))) return;
  clearTimeout(debounceTimer);
  debounceTimer = setTimeout(() => {
    log(`change detected: ${rel}`);
    cycle();
  }, DEBOUNCE_MS);
}

for (const p of WATCH_PATHS) {
  const abs = path.join(ROOT, p);
  if (p === "crates") {
    watch(abs, { recursive: true }, (_evt, f) => f && onChange(path.join(p, f.toString())));
  } else {
    watch(abs, () => onChange(p));
  }
}

async function shutdown(signal) {
  if (shuttingDown) return;
  shuttingDown = true;
  log(`${signal} received; stopping`);
  building?.kill("SIGTERM");
  await stopDaemon();
  process.exit(0);
}
process.on("SIGINT", () => shutdown("SIGINT"));
process.on("SIGTERM", () => shutdown("SIGTERM"));

log(`target dir: ${path.relative(ROOT, TARGET_DIR)} (debounce ${DEBOUNCE_MS}ms)`);
cycle();
