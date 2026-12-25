#!/usr/bin/env node
/**
 * Spec 010.2 live-instance acceptance runner.
 *
 * Drives the real `botseat-connector <plugin-key>` stdio MCP binary (the same native dispatcher the
 * server and worker use) against a REAL SiYuan / Home Assistant / CodexHost instance.
 *
 * Credentials are read ONLY from environment variables and are never written to disk or printed:
 *   siyuan          SIYUAN_BASE_URL, SIYUAN_API_TOKEN
 *   home-assistant  HA_BASE_URL, HA_ACCESS_TOKEN
 *   codex-host      CODEXHOST_LOGIN_LINK   (or CODEXHOST_BASE_URL + CODEXHOST_CLIENT_TOKEN)
 *
 * Usage:
 *   cargo build -p botseat-plugins --bin botseat-connector
 *   node scripts/acceptance-010-2.mjs <siyuan|home-assistant|codex-host> [--write] [--entity=<entity_id>]
 *
 * Safe by default: without `--write` only read-only tools run. With `--write`:
 *   siyuan          creates a scratch notebook `BotSeat-010.2-acceptance-<ts>` and exercises the write and
 *                   destructive tools ONLY inside it, then removes it. Existing notebooks are never touched.
 *   home-assistant  needs `--entity=<entity_id>` (e.g. an `input_boolean.*`); toggles only that entity.
 *   codex-host      write tools (delegate_start, thread_send, group_post, ...) are NOT run by this script;
 *                   exercise them in a real bot chat per the acceptance runbook.
 *
 * Every declared tool ends up as PASS, FAIL, or NOT-EXERCISED in the report; nothing is silently skipped.
 * Exit code is 1 when any step FAILs.
 */
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { existsSync } from "node:fs";
import { resolve } from "node:path";

const args = process.argv.slice(2);
const key = args.find((a) => !a.startsWith("--"));
const write = args.includes("--write");
const entity = args.find((a) => a.startsWith("--entity="))?.slice("--entity=".length);
const bin = resolve(process.env.BOTSEAT_CONNECTOR_BIN || "target/debug/botseat-connector");

if (!["siyuan", "home-assistant", "codex-host"].includes(key ?? "")) {
  console.error("usage: acceptance-010-2.mjs <siyuan|home-assistant|codex-host> [--write] [--entity=<id>]");
  process.exit(2);
}
if (!existsSync(bin)) {
  console.error(`connector binary not found at ${bin}; run: cargo build -p botseat-plugins --bin botseat-connector`);
  process.exit(2);
}

const REQUIRED_ENV = {
  siyuan: [["SIYUAN_BASE_URL", "SIYUAN_API_TOKEN"]],
  "home-assistant": [["HA_BASE_URL", "HA_ACCESS_TOKEN"]],
  "codex-host": [["CODEXHOST_LOGIN_LINK"], ["CODEXHOST_BASE_URL", "CODEXHOST_CLIENT_TOKEN"]],
}[key];
if (!REQUIRED_ENV.some((set) => set.every((k) => process.env[k]))) {
  console.error(`missing credentials; set one of: ${REQUIRED_ENV.map((s) => s.join("+")).join(" | ")}`);
  process.exit(2);
}

// Redact every secret-looking env value from anything we print.
const secretValues = ["SIYUAN_API_TOKEN", "HA_ACCESS_TOKEN", "CODEXHOST_LOGIN_LINK", "CODEXHOST_CLIENT_TOKEN"]
  .map((k) => process.env[k])
  .filter(Boolean);
const tokenFromLink = process.env.CODEXHOST_LOGIN_LINK?.match(/token=([^&\s]+)/)?.[1];
if (tokenFromLink) secretValues.push(tokenFromLink);
const redact = (s) => secretValues.reduce((acc, v) => acc.split(v).join("***"), String(s));

const child = spawn(bin, [key], { stdio: ["pipe", "pipe", "inherit"], env: process.env });
const pending = new Map();
let nextId = 1;
createInterface({ input: child.stdout }).on("line", (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  const p = pending.get(msg.id);
  if (p) {
    pending.delete(msg.id);
    p(msg);
  }
});
const rpc = (method, params = {}) =>
  new Promise((res) => {
    const id = nextId++;
    pending.set(id, res);
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  });

const results = new Map(); // tool -> {status, note}
let declared = [];
const mark = (tool, status, note = "") => {
  const prev = results.get(tool);
  if (prev?.status === "FAIL") return;
  results.set(tool, { status, note: redact(note).slice(0, 240) });
};

/** Call a tool; returns the parsed `result` or null on error. Records PASS/FAIL for `tool`. */
async function call(tool, argsObj = {}, { expectError = false, expectMessage = null, label = tool } = {}) {
  const resp = await rpc("tools/call", { name: tool, arguments: argsObj });
  const failed = Boolean(resp.error) || resp.result?.isError === true;
  if (expectError) {
    const text = JSON.stringify(resp.error ?? resp.result);
    // A rejection only counts when it is the guard we expect, not a network/auth failure.
    if (failed && (!expectMessage || expectMessage.test(text))) {
      mark(tool, "PASS", `${label}: rejected as expected`);
      return null;
    }
    if (failed) {
      mark(tool, "FAIL", `${label}: rejected for the wrong reason: ${text}`);
      return null;
    }
    mark(tool, "FAIL", `${label}: expected rejection but call succeeded`);
    return resp.result;
  }
  if (failed) {
    mark(tool, "FAIL", `${label}: ${JSON.stringify(resp.error ?? resp.result)}`);
    return null;
  }
  mark(tool, "PASS", label);
  const c = resp.result?.content ?? resp.result;
  return c;
}
const pick = (obj, ...paths) => {
  for (const p of paths) {
    const v = p.split(".").reduce((o, k) => (o == null ? undefined : o[k]), obj);
    if (v !== undefined && v !== null) return v;
  }
  return undefined;
};

async function runSiyuan() {
  await call("get_system_info");
  const nbs = await call("list_notebooks");
  console.log(`  existing notebooks visible: ${pick(nbs, "notebooks")?.length ?? "?"}`);
  // Write-guard: the SQL guard must refuse anything but SELECT/WITH even on a real kernel.
  await call("query_sql", { stmt: "SELECT id, type FROM blocks LIMIT 3" }, { label: "query_sql SELECT" });
  await call("query_sql", { stmt: "DELETE FROM blocks" }, { expectError: true, expectMessage: /read-only|Forbidden SQL keyword/i, label: "query_sql refuses DELETE" });
  await call("list_tags");
  await call("search_blocks", { query: "a", pageSize: 3 });
  await call("search_attribute_views", { keyword: "" });
  const firstNb = pick(nbs, "notebooks")?.find((n) => !n.closed)?.id;
  if (firstNb) await call("get_daily_note", { notebook: firstNb });
  await call("list_assets", { scope: "unused", limit: 5 });
  if (!write) return;

  const name = `BotSeat-010.2-acceptance-${Date.now()}`;
  const created = await call("create_notebook", { name });
  const nb = pick(created, "notebook.id", "id", "notebook");
  if (!nb || typeof nb !== "string") return console.log("  create_notebook returned no id; stopping write phase");
  console.log(`  scratch notebook: ${name} (${nb})`);
  try {
    await call("get_notebook_conf", { notebook: nb });
    await call("manage_notebook", { notebook: nb, action: "rename", name: `${name}-r` });
    await call("manage_notebook", { notebook: nb, action: "close" });
    await call("manage_notebook", { notebook: nb, action: "open" });
    const doc = await call("create_doc", { notebook: nb, path: "/acc/alpha", markdown: "# alpha\n\nfirst", tags: ["acc"] });
    const docId = pick(doc, "id", "docId", "doc.id");
    const doc2 = await call("create_doc", { notebook: nb, path: "/acc/beta", markdown: "# beta" });
    const doc2Id = pick(doc2, "id", "docId", "doc.id");
    await call("list_docs", { notebook: nb });
    await call("resolve_doc_path", { notebook: nb, hPath: "/acc/alpha" });
    if (docId) {
      await call("resolve_doc_path", { id: docId }, { label: "resolve_doc_path by id" });
      await call("rename_doc", { id: docId, title: "alpha-renamed" });
      const app = await call("append_block", { parentId: docId, data: "appended" });
      await call("prepend_block", { parentId: docId, data: "prepended" });
      await call("insert_block", { parentId: docId, data: "inserted" });
      await call("get_child_blocks", { id: docId });
      const blockId = pick(app, "id", "blockId", "block.id", "operations.0.doOperations.0.id");
      await call("get_block", { id: blockId ?? docId });
      if (blockId) {
        await call("update_block", { id: blockId, data: "updated" });
        await call("set_block_attrs", { id: blockId, attrs: { "custom-acc": "1" } });
        await call("get_block_attrs", { id: blockId });
        await call("set_block_fold", { id: blockId, folded: false });
        await call("move_block", { id: blockId, parentId: docId });
        await call("get_backlinks", { id: blockId });
        await call("delete_block", { id: blockId });
      }
      await call("get_doc_markdown", { id: docId, maxChars: 2000 });
      await call("create_or_append_daily_note", { notebook: nb, markdown: "acceptance entry" });
      // 1x1 PNG
      const png =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
      const up = await call("upload_asset", { contentBase64: png, fileName: "acc-010-2.png", docId });
      const assetPath = pick(up, "succMap.acc-010-2.png", "path", "assetPath");
      await call("list_assets", { scope: "doc", docId });
      if (assetPath) {
        const renamed = await call("rename_asset", { oldPath: assetPath, newName: "acc-010-2-renamed.png" });
        const newPath = pick(renamed, "newPath", "path") ?? assetPath;
        await call("remove_unused_asset", { path: newPath });
      }
      if (doc2Id) await call("move_docs", { fromIds: [doc2Id], toId: docId });
      await call("remove_doc", { id: docId });
    }
  } finally {
    await call("remove_notebook", { notebook: nb });
    console.log("  scratch notebook removed");
  }
  console.log("  note: Attribute View write tools need an existing AV; see runbook (marked NOT-EXERCISED if untouched)");
}

async function runHomeAssistant() {
  await call("ha_system_info");
  const found = await call("ha_search_entities", { limit: 5 });
  const firstEntity = entity ?? pick(found, "entities.0.entity_id", "items.0.entity_id", "results.0.entity_id");
  await call("ha_list_topology");
  await call("ha_list_services", { limit: 5 });
  if (firstEntity) {
    await call("ha_get_states", { entity_ids: [firstEntity] });
    await call("ha_get_history", { entity_ids: [firstEntity], hours: 1 });
    await call("ha_get_logbook", { entity_id: firstEntity, hours: 1, limit: 5 });
  }
  await call("ha_get_statistics", { hours: 24, limit: 5 });
  await call("ha_get_error_log", { limit: 5 });
  await call("ha_render_template", { template: "{{ states | count }}" });
  await call("ha_list_automations_scripts_scenes", { limit: 5 });
  await call("ha_get_dashboard", { action: "list" });
  await call("ha_watch_manage", { action: "list" });
  // Event bridge: first poll sets the baseline, the next one drains pushed state changes.
  const base = await call("_host_events_poll", { waitSeconds: 0 });
  const cursor = pick(base, "cursor", "nextCursor");
  console.log(`  event bridge baseline cursor: ${cursor === undefined ? "none" : "ok"}`);
  if (write && entity) {
    await call("ha_control_device", { entity_ids: [entity], action: "toggle" });
    await call("ha_control_device", { entity_ids: [entity], action: "toggle" }, { label: "ha_control_device (restore)" });
    const ev = await call("_host_events_poll", { cursor, waitSeconds: 5 }, { label: "_host_events_poll after toggle" });
    const n = pick(ev, "events")?.length ?? 0;
    console.log(`  events observed after toggling ${entity}: ${n}`);
    if (n === 0) mark("_host_events_poll", "FAIL", "no state_changed event observed after toggling the entity");
  } else if (write) {
    console.log("  --write for home-assistant requires --entity=<id>; control tools not exercised");
  }
}

async function runCodexHost() {
  await call("host_list");
  await call("host_info", { refresh: true });
  await call("project_list", { limit: 5 });
  const h = await call("harness_list");
  const hid = pick(h, "harnesses.0.id", "harnesses.0.harnessId", "items.0.id");
  if (hid) await call("harness_inspect", { harnessId: hid });
  const threads = await call("thread_list", { limit: 5 });
  const tid = pick(threads, "threads.0.ref", "threads.0.id", "items.0.ref", "items.0.threadId");
  await call("thread_watches");
  await call("group_list");
  await call("role_list");
  if (tid) {
    await call("thread_read", { thread: tid });
    await call("workspace_files_list", { thread: tid });
  }
  await call("events_poll", { timeoutMs: 1000 });
  const base = await call("_host_events_poll", { waitSeconds: 0 });
  console.log(`  event stream baseline cursor: ${pick(base, "cursor", "nextCursor") === undefined ? "none" : "ok"}`);
  await call("_host_work_scopes");
  await call("_host_work_sessions", { limit: 5 });
  if (write) console.log("  codex-host write tools are exercised in a real bot chat (see runbook), not by this script");
}

const init = await rpc("initialize", {});
console.log(`connector: ${init.result?.serverInfo?.name} ${init.result?.serverInfo?.version}`);
declared = (await rpc("tools/list")).result.tools.map((t) => t.name);
console.log(`declared tools: ${declared.length}`);

try {
  if (key === "siyuan") await runSiyuan();
  else if (key === "home-assistant") await runHomeAssistant();
  else await runCodexHost();
} finally {
  child.stdin.end();
}

let fails = 0;
console.log("\n=== report ===");
for (const t of declared) {
  const r = results.get(t) ?? { status: "NOT-EXERCISED", note: "" };
  if (r.status === "FAIL") fails++;
  console.log(`${r.status.padEnd(14)} ${t}${r.note ? `  — ${r.note}` : ""}`);
}
const tally = { PASS: 0, FAIL: 0, "NOT-EXERCISED": 0 };
for (const t of declared) tally[(results.get(t) ?? { status: "NOT-EXERCISED" }).status]++;
console.log(`\nsummary: ${JSON.stringify(tally)} of ${declared.length} declared tools (write=${write})`);
process.exit(fails ? 1 : 0);
