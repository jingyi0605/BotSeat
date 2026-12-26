#!/usr/bin/env node
/**
 * Validates the hand-maintained prompt assets in `crates/botseat-core/assets/`:
 * `tool_contracts.json`, `platform_prompt.json` and `managed_skills.json`.
 *
 * These files are the source of truth and are edited directly. This check keeps them
 * safe for prompt-prefix caching:
 * - canonical serialization (recursively sorted keys, 2-space indent, trailing newline);
 * - no calendar dates in model-visible text (time comes from the Layer 3 `<timestamp>`);
 * - no legacy dynamic-tool names (only `FindTools` / `CallTool` are valid);
 * - every tool entry's `name` matches its map key and has a description and input schema.
 *
 * Usage: `node scripts/check-tool-contracts.mjs [--fix]` (`--fix` rewrites files canonically).
 */

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const assetsDir = join(
  resolve(dirname(fileURLToPath(import.meta.url)), ".."),
  "crates",
  "botseat-core",
  "assets",
);
const fix = process.argv.includes("--fix");
const LEGACY_TOOL_NAMES = /\b(DiscoverTools|GetDynamicTools|CallDynamicTool)\b/;
const CALENDAR_DATE = /\b20\d{2}-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])\b/;

const canonical = (value) => {
  if (Array.isArray(value)) return value.map(canonical);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.keys(value)
      .sort()
      .map((key) => [key, canonical(value[key])]),
  );
};

/** Yields every model-visible string together with a readable location. */
function* visibleText(file, data) {
  if (file === "tool_contracts.json") {
    for (const [name, tool] of Object.entries(data.tools)) {
      yield* walkStrings(tool, `tools.${name}`);
    }
  } else if (file === "platform_prompt.json") {
    for (const section of data.sections) yield [`sections.${section.id}`, section.text];
  } else {
    for (const skill of data.skills) {
      yield [`skills.${skill.id}.description`, skill.description];
      yield [`skills.${skill.id}.content`, skill.content];
    }
  }
}

function* walkStrings(value, path) {
  if (typeof value === "string") {
    yield [path, value];
  } else if (value && typeof value === "object") {
    for (const [key, child] of Object.entries(value)) yield* walkStrings(child, `${path}.${key}`);
  }
}

const errors = [];
for (const file of ["tool_contracts.json", "platform_prompt.json", "managed_skills.json"]) {
  const path = join(assetsDir, file);
  const raw = readFileSync(path, "utf8");
  const data = JSON.parse(raw);
  const expected = `${JSON.stringify(canonical(data), null, 2)}\n`;
  if (raw !== expected) {
    if (fix) writeFileSync(path, expected, "utf8");
    else errors.push(`${file}: not canonically serialized (run with --fix)`);
  }
  if (typeof data.schemaVersion !== "string" || typeof data.revision !== "string") {
    errors.push(`${file}: missing schemaVersion or revision`);
  }
  if (file === "tool_contracts.json") {
    for (const [key, tool] of Object.entries(data.tools)) {
      if (tool.name !== key) errors.push(`${file}: tools.${key}.name is "${tool.name}"`);
      if (!tool.description?.trim()) errors.push(`${file}: tools.${key} has no description`);
      if (tool.inputSchema?.type !== "object") errors.push(`${file}: tools.${key} has no object inputSchema`);
    }
  }
  for (const [where, text] of visibleText(file, data)) {
    if (LEGACY_TOOL_NAMES.test(text)) errors.push(`${file}: ${where} uses a legacy dynamic-tool name`);
    const date = text.match(CALENDAR_DATE);
    if (date) errors.push(`${file}: ${where} contains calendar date ${date[0]}`);
  }
}

if (errors.length > 0) {
  console.error(`[check-tool-contracts] ${errors.length} problem(s):\n- ${errors.join("\n- ")}`);
  process.exit(1);
}
console.log("[check-tool-contracts] assets OK");
