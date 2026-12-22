#!/usr/bin/env bash
set -euo pipefail

# Spec 012 Task 6.3 — Automated Desktop & Hosted Web Quality Budget Gate
# Verifies:
#   1. Hosted Web `/app/web` footprint < 15 MB (15,360 KiB) with headroom warning at 14 MB
#   2. Main entry initial JS (gzip) < 250 KB (256,000 bytes), rejecting empty/unmatched builds
#   3. Zero heavy preview / VNC / Demo chunks preloaded in `dist/index.html`
#   4. Zero cross-feature imports, zero circular dependencies, zero duplicate core runtime packages
#   5. Optional installer artifact budget when `--bundle-dir <dir>` is provided
#      (macOS `.dmg` & Windows NSIS `.exe` <= 25 MB; Linux `.AppImage` <= `--appimage-max-mb`)

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
DIST_DIR="$ROOT_DIR/apps/desktop/dist"
BUNDLE_DIR=""
APPIMAGE_MAX_MB=25

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bundle-dir)
      BUNDLE_DIR="${2:-}"
      shift 2
      ;;
    --appimage-max-mb)
      APPIMAGE_MAX_MB="${2:-25}"
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [[ ! -d "$DIST_DIR" || ! -f "$DIST_DIR/index.html" ]]; then
  echo "ERROR: $DIST_DIR not built yet. Run 'pnpm --dir apps/desktop run build' first." >&2
  exit 1
fi

echo "==> [1/4] Checking /app/web total dist footprint (< 15 MB)..."
DIST_KIB=$(du -sk "$DIST_DIR" | awk '{print $1}')
echo "    apps/desktop/dist = ${DIST_KIB} KiB (budget < 15360 KiB)"
if [[ "$DIST_KIB" -ge 15360 ]]; then
  echo "FAIL: dist exceeds 15 MB budget (${DIST_KIB} KiB)" >&2
  exit 1
elif [[ "$DIST_KIB" -ge 14336 ]]; then
  echo "WARN: dist is within 1 MB of the 15 MB budget (${DIST_KIB} KiB / 15360 KiB)" >&2
fi

echo "==> [2/4] Checking main entry initial JS gzip footprint (< 250 KB)..."
INITIAL_GZIP_BYTES=$(node -e '
const fs = require("node:fs");
const path = require("node:path");
const zlib = require("node:zlib");
const distDir = process.argv[1];
const html = fs.readFileSync(path.join(distDir, "index.html"), "utf8");
const refs = new Set();
for (const m of html.matchAll(/(?:src|href)="(?:\.\/|\/)?(assets\/[^"]+\.js)"/g)) {
  refs.add(m[1]);
}
if (refs.size === 0) {
  console.error("FAIL: no initial JS chunks matched in dist/index.html");
  process.exit(1);
}
let total = 0;
for (const rel of refs) {
  const full = path.join(distDir, rel);
  if (!fs.existsSync(full)) {
    console.error(`FAIL: referenced chunk missing on disk: ${rel}`);
    process.exit(1);
  }
  const buf = fs.readFileSync(full);
  const gz = zlib.gzipSync(buf).length;
  total += gz;
  console.error(`    chunk ${rel}: ${(gz / 1024).toFixed(2)} KiB gzip`);
}
if (total <= 0) {
  console.error("FAIL: computed initial JS gzip size is 0 bytes");
  process.exit(1);
}
console.log(total);
' "$DIST_DIR")

echo "    Total initial JS gzip = ${INITIAL_GZIP_BYTES} bytes (budget < 256000 bytes)"
if [[ "$INITIAL_GZIP_BYTES" -ge 256000 ]]; then
  echo "FAIL: initial JS gzip exceeds 250 KB budget (${INITIAL_GZIP_BYTES} bytes)" >&2
  exit 1
fi

echo "==> [3/4] Checking dist/index.html for zero heavy lazy-chunk preloads..."
FORBIDDEN_PRELOADS="katex|mermaid|shiki|pdf|xlsx|mammoth|rfb|demo-adapter"
if grep -Eiq "$FORBIDDEN_PRELOADS" "$DIST_DIR/index.html"; then
  echo "FAIL: forbidden heavy chunk leaked into dist/index.html preload:" >&2
  grep -Ei "$FORBIDDEN_PRELOADS" "$DIST_DIR/index.html" >&2
  exit 1
fi
echo "    OK: zero heavy preview / VNC / Demo chunks in index.html"

echo "==> [4/4] Checking feature dependency boundaries, circular imports & duplicate core modules..."
node -e '
const fs = require("node:fs");
const path = require("node:path");
const rootDir = process.argv[1];
const srcDir = path.join(rootDir, "apps/desktop/src");

function walk(dir, acc = []) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walk(full, acc);
    else if (/\.(ts|tsx)$/.test(ent.name) && !full.includes("/test/")) acc.push(full);
  }
  return acc;
}

const files = walk(srcDir);
const graph = new Map();
const violations = [];

for (const f of files) {
  const rel = path.relative(srcDir, f);
  const rawContent = fs.readFileSync(f, "utf8");
  // Ignore type-only imports/exports so TS type references do not create false runtime cycles
  const content = rawContent
    .replace(/^\s*(?:import|export)\s+type\s+[\s\S]*?from\s+["'\''][^"'\'']+["'\''];?/gm, "");

  const deps = [];
  const patterns = [
    /(?:import|export)[^;]*?\s+from\s+["'\''](\.[^"'\'']+)["'\'']/g,
    /^\s*import\s+["'\''](\.[^"'\'']+)["'\'']/gm,
  ];
  for (const re of patterns) {
    for (const m of content.matchAll(re)) {
      const raw = m[1].split("?")[0];
      const base = path.resolve(path.dirname(f), raw);
      const candidates = [
        base,
        `${base}.ts`,
        `${base}.tsx`,
        path.join(base, "index.ts"),
        path.join(base, "index.tsx"),
      ];
      const resolved = candidates.find((c) => fs.existsSync(c) && fs.statSync(c).isFile());
      if (resolved) {
        const targetRel = path.relative(srcDir, resolved);
        if (!deps.includes(targetRel)) deps.push(targetRel);

        // Enforce zero cross-feature imports (except shared preview/RichMarkdown)
        const srcFeat = rel.match(/^features\/([^/]+)\//)?.[1];
        const dstFeat = targetRel.match(/^features\/([^/]+)\//)?.[1];
        if (srcFeat && dstFeat && srcFeat !== dstFeat && dstFeat !== "preview") {
          violations.push(`Cross-feature import: ${rel} -> ${targetRel}`);
        }
      }
    }
  }
  graph.set(rel, deps);
}

// Detect circular dependencies via DFS
const state = new Map(); // 0=unvisited, 1=visiting, 2=done
function dfs(node, stack) {
  state.set(node, 1);
  for (const next of graph.get(node) || []) {
    const st = state.get(next) || 0;
    if (st === 1) {
      const cycleStart = stack.indexOf(next);
      violations.push(`Circular dependency: ${stack.slice(cycleStart).concat(next).join(" -> ")}`);
    } else if (st === 0) {
      dfs(next, stack.concat(next));
    }
  }
  state.set(node, 2);
}

for (const node of graph.keys()) {
  if ((state.get(node) || 0) === 0) dfs(node, [node]);
}

// Zero duplicate core runtime modules in pnpm-lock.yaml
const lockPath = path.join(rootDir, "apps/desktop/pnpm-lock.yaml");
if (fs.existsSync(lockPath)) {
  const lockText = fs.readFileSync(lockPath, "utf8");
  const corePackages = ["react", "react-dom", "lucide-react", "zod"];
  for (const pkg of corePackages) {
    const escaped = pkg.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const versions = new Set();
    const re = new RegExp(`^\\s{2}${escaped}@([^(:\\s]+)`, "gm");
    for (const m of lockText.matchAll(re)) versions.add(m[1]);
    if (versions.size > 1) {
      violations.push(`Duplicate core module versions for ${pkg}: ${Array.from(versions).join(", ")}`);
    }
  }
}

if (violations.length > 0) {
  for (const v of violations) console.error("FAIL:", v);
  process.exit(1);
}
console.log(`    OK: scanned ${files.length} source files (0 cross-feature violations, 0 cycles, 0 duplicate core modules)`);
' "$ROOT_DIR"

if [[ -n "$BUNDLE_DIR" ]]; then
  if [[ ! -d "$BUNDLE_DIR" ]]; then
    echo "FAIL: --bundle-dir does not exist: $BUNDLE_DIR" >&2
    exit 1
  fi
  echo "==> [Extra] Checking desktop installer bundle sizes..."
  FOUND=0
  while IFS= read -r -d '' artifact; do
    FOUND=1
    SIZE_MB=$(du -m "$artifact" | awk '{print $1}')
    LIMIT_MB=25
    if [[ "$artifact" == *.AppImage ]]; then
      LIMIT_MB="$APPIMAGE_MAX_MB"
    fi
    echo "    $(basename "$artifact"): ${SIZE_MB} MB (budget <= ${LIMIT_MB} MB)"
    if [[ "$SIZE_MB" -gt "$LIMIT_MB" ]]; then
      echo "FAIL: installer $artifact exceeds ${LIMIT_MB} MB budget (${SIZE_MB} MB)" >&2
      exit 1
    fi
  done < <(find "$BUNDLE_DIR" -type f \( -name "*.dmg" -o -name "*.exe" -o -name "*.AppImage" \) -print0)
  if [[ "$FOUND" -eq 0 ]]; then
    echo "FAIL: no .dmg/.exe/.AppImage artifacts found under $BUNDLE_DIR" >&2
    exit 1
  fi
fi

echo "PASS: All Spec 012 desktop & hosted Web quality budgets satisfied."
