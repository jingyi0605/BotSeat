#!/usr/bin/env node
// Content-addressed input hashing for BotSeat container images (`worker`, `computer`, `computer-base`).
// Mirrors OutcomeGo's fail-closed Dockerfile COPY-source hashing so unchanged images and heavy
// `computer-base` OS layers can be safely reused by immutable GHCR digest across releases.
//
// Usage:
//   node scripts/release/image-inputs.mjs <worker|computer|computer-base>

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, readlinkSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const RELEASE_IMAGES = ["worker", "computer", "computer-base"];
const DEFAULT_ROOT = fileURLToPath(new URL("../..", import.meta.url));

// Fail closed when COPY/ADD syntax grows beyond explicit repository source paths.
// Stage copies (`--from=...`) are already covered by the Dockerfile recipe and their inputs.
export function copySources(dockerfile) {
  const sources = [];
  for (const line of dockerfile.split(/\r?\n/)) {
    if (!/^(COPY|ADD)\s/i.test(line) || /\s--from=/.test(line)) continue;
    const fields = line
      .trim()
      .split(/\s+/)
      .slice(1)
      .filter((field) => !field.startsWith("--"));
    if (fields.length < 2 || fields.some((field) => /[\[\]"*?\\$]/.test(field))) {
      throw new Error(`Unsupported Docker COPY syntax: ${line}`);
    }
    for (const src of fields.slice(0, -1)) {
      sources.push(src.replace(/^\.\//, "").replace(/\/$/, ""));
    }
  }
  return [...new Set(sources)].sort();
}

export function extractStageRecipe(dockerfile, targetStage) {
  const firstFrom = dockerfile.search(/^FROM\s/m);
  if (firstFrom < 0) {
    throw new Error("Dockerfile is missing FROM instruction");
  }
  const header = dockerfile.slice(0, firstFrom);
  const body = dockerfile.slice(firstFrom);
  const stages = body.split(/(?=^FROM\s)/m).flatMap((recipe) => {
    const match = recipe.match(/^FROM\s+.*\s+AS\s+([\w-]+)\s*$/im);
    return match ? [{ name: match[1], recipe }] : [];
  });

  const selected = new Set();
  const visit = (name) => {
    const stage = stages.find((s) => s.name === name);
    if (!stage || selected.has(name)) return;
    selected.add(name);
    for (const ref of stage.recipe.matchAll(/(?:^FROM(?:\s+--platform=\S+)?\s+|\s--from=)([\w-]+)(?:\s|$)/gim)) {
      visit(ref[1]);
    }
  };
  visit(targetStage);
  if (selected.size === 0) {
    throw new Error(`Missing Docker stage: ${targetStage}`);
  }
  return [header, ...stages.filter((s) => selected.has(s.name)).map((s) => s.recipe)].join("\n");
}

export function imageInputs(image, root = DEFAULT_ROOT) {
  if (!RELEASE_IMAGES.includes(image)) {
    throw new Error(`Unknown image: ${image}`);
  }
  const dockerfilePath = image.startsWith("computer")
    ? "docker/computer.Dockerfile"
    : "docker/worker.Dockerfile";
  const dockerfile = readFileSync(join(root, dockerfilePath), "utf8");
  const recipe = image === "computer-base" ? extractStageRecipe(dockerfile, "computer-base") : dockerfile;
  const sources = copySources(recipe);

  const deleted = new Set(
    execFileSync("git", ["ls-files", "-z", "--deleted"], { cwd: root, encoding: "utf8" })
      .split("\0")
      .filter(Boolean)
  );
  const files = execFileSync(
    "git",
    ["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
    { cwd: root, encoding: "utf8" }
  )
    .split("\0")
    .filter((file) => Boolean(file) && !deleted.has(file));

  const selected = new Set(
    files.filter((file) =>
      sources.some((source) => file === source || file.startsWith(`${source}/`))
    )
  );
  for (const source of sources) {
    if (![...selected].some((file) => file === source || file.startsWith(`${source}/`))) {
      throw new Error(`No files found for Docker COPY source: ${source}`);
    }
  }
  selected.add(".dockerignore");
  if (image !== "computer-base") {
    selected.add("scripts/release/image-inputs.mjs");
    selected.add(".github/workflows/cli-release.yml");
  }

  const hash = createHash("sha256").update(`botseat-image-inputs-v1\0${image}\0${recipe}\0`);
  for (const file of [...selected].sort()) {
    const abs = join(root, file);
    const stat = lstatSync(abs);
    const bytes = stat.isSymbolicLink()
      ? Buffer.from(readlinkSync(abs), "utf8")
      : readFileSync(abs);
    const mode = stat.isSymbolicLink() ? "symlink" : stat.mode & 0o111 ? "executable" : "file";
    hash.update(`${file}\0${mode}\0${bytes.length}\0`).update(bytes).update("\0");
  }
  return hash.digest("hex");
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const image = process.argv[2];
  if (!RELEASE_IMAGES.includes(image)) {
    console.error(`Usage: node scripts/release/image-inputs.mjs <${RELEASE_IMAGES.join("|")}>`);
    process.exit(2);
  }
  console.log(imageInputs(image));
}
