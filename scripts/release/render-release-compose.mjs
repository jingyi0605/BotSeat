#!/usr/bin/env node
// Renders a digest-pinned release `compose.yaml` from `deploy/compose.yaml` and a directory
// containing `botseat-worker.digest`, `botseat-computer.digest`, and `botseat-voice-local.digest`.
//
// Usage:
//   node scripts/release/render-release-compose.mjs <source> <output> <digest-dir> [--allow-unpinned]

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const SERVICES = ["worker", "computer", "voice-local"];
const DIGEST_RE = /^sha256:[a-f0-9]{64}$/;

export function renderReleaseCompose(composeSource, digestsByService, { allowUnpinned = false } = {}) {
  let rendered = composeSource;

  for (const service of SERVICES) {
    const rawDigest = digestsByService[service]?.trim() ?? "";
    const pattern = new RegExp(
      `(\\$\\{BOTSEAT_IMAGE_PREFIX:-[^}]+\\}/botseat-${service}):\\$\\{BOTSEAT_VERSION:-[^}]+\\}`,
      "g"
    );

    if (!pattern.test(rendered)) {
      throw new Error(`Could not find release image reference for botseat-${service} in template`);
    }

    if (!rawDigest) {
      if (allowUnpinned) {
        continue;
      }
      throw new Error(`Missing digest for botseat-${service}`);
    }

    if (!DIGEST_RE.test(rawDigest)) {
      throw new Error(`Invalid digest for botseat-${service}: ${rawDigest}`);
    }

    rendered = rendered.replace(pattern, `$1@${rawDigest}`);
  }

  if (!allowUnpinned) {
    const mutableRe = /^\s*image:.*botseat-(?:worker|computer|voice-local):/m;
    if (mutableRe.test(rendered)) {
      throw new Error("Rendered release compose.yaml still contains mutable BotSeat image tags");
    }
    for (const service of SERVICES) {
      const pinnedRe = new RegExp(`botseat-${service}@sha256:[a-f0-9]{64}`);
      if (!pinnedRe.test(rendered)) {
        throw new Error(`Rendered release compose.yaml is missing pinned digest for botseat-${service}`);
      }
    }
  }

  return rendered;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const args = process.argv.slice(2);
  const allowUnpinned = args.includes("--allow-unpinned");
  const positional = args.filter((a) => a !== "--allow-unpinned");
  const [sourcePath, outputPath, digestDir] = positional;

  if (!sourcePath || !outputPath || (!digestDir && !allowUnpinned)) {
    console.error(
      "Usage: node scripts/release/render-release-compose.mjs <source> <output> <digest-dir> [--allow-unpinned]"
    );
    process.exit(1);
  }

  const source = readFileSync(resolve(sourcePath), "utf8");
  const digests = {};
  if (digestDir) {
    for (const service of SERVICES) {
      const file = join(resolve(digestDir), `botseat-${service}.digest`);
      try {
        digests[service] = readFileSync(file, "utf8").trim();
      } catch (err) {
        if (!allowUnpinned) {
          throw new Error(`Missing digest file ${file}: ${err.message}`);
        }
      }
    }
  }

  const output = renderReleaseCompose(source, digests, { allowUnpinned });
  const absOut = resolve(outputPath);
  mkdirSync(dirname(absOut), { recursive: true });
  writeFileSync(absOut, output, "utf8");
  console.log(
    allowUnpinned
      ? `Rendered dry-run compose.yaml (unpinned allowed) to ${absOut}`
      : `Rendered digest-pinned compose.yaml to ${absOut}`
  );
}
