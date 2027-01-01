import { describe, expect, it } from "vitest";
import chatTranscriptCss from "../styles/chat-transcript.css?raw";
import componentsCss from "../styles/components.css?raw";
import tokensCss from "../styles/tokens.css?raw";

type Rgba = [number, number, number, number];
type Vars = Record<string, string>;

const ACCENTS = ["black", "blue", "purple", "green"] as const;

function blocks(css: string): { selectors: string[]; body: string }[] {
  const out: { selectors: string[]; body: string }[] = [];
  const re = /([^{}]+)\{([^{}]*)\}/g;
  const stripped = css.replace(/\/\*[\s\S]*?\*\//g, "");
  for (const m of stripped.matchAll(re)) {
    out.push({ selectors: m[1].split(",").map((s) => s.trim()), body: m[2] });
  }
  return out;
}

function declarations(body: string): Vars {
  const vars: Vars = {};
  const clean = body.replace(/\/\*[\s\S]*?\*\//g, "");
  for (const m of clean.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}

function themeVars(theme: "light" | "dark", accent: string, css = tokensCss): Vars {
  const wanted = new Set([
    ":root",
    `[data-theme="${theme}"]`,
    `[data-theme="${theme}"][data-accent="${accent}"]`,
  ]);
  const all = blocks(css);
  const vars: Vars = {};
  // Pass 1: base light root; pass 2: requested theme; pass 3: accent.
  for (const b of all) if (b.selectors.includes(":root")) Object.assign(vars, declarations(b.body));
  for (const b of all) if (b.selectors.includes(`[data-theme="${theme}"]`)) Object.assign(vars, declarations(b.body));
  for (const b of all)
    if (b.selectors.some((s) => wanted.has(s) && s.includes("data-accent"))) Object.assign(vars, declarations(b.body));
  return vars;
}

function resolve(vars: Vars, name: string, depth = 0): string {
  const raw = vars[name];
  if (raw === undefined) throw new Error(`Missing token ${name}`);
  if (depth > 8) throw new Error(`Cyclic token ${name}`);
  return raw.replace(/var\((--[\w-]+)\)/g, (_, inner: string) => resolve(vars, inner, depth + 1));
}

function parseColor(value: string): Rgba {
  const v = value.trim();
  const hex = /^#([0-9a-f]{6})$/i.exec(v);
  if (hex) {
    const n = parseInt(hex[1], 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255, 1];
  }
  const rgba = /^rgba?\(([^)]+)\)$/i.exec(v);
  if (rgba) {
    const raw = rgba[1].trim();
    if (raw.includes(",")) {
      const [r, g, b, a = "1"] = raw.split(",").map((s) => s.trim());
      return [Number(r), Number(g), Number(b), Number(a)];
    }
    const [rgbPart, alphaPart] = raw.split("/").map((s) => s.trim());
    const [r, g, b] = rgbPart.split(/\s+/).map(Number);
    const a = alphaPart ? (alphaPart.endsWith("%") ? parseFloat(alphaPart) / 100 : Number(alphaPart)) : 1;
    return [r, g, b, a];
  }
  throw new Error(`Unsupported colour ${value}`);
}

function over(top: Rgba, base: Rgba): Rgba {
  const a = top[3];
  return [top[0] * a + base[0] * (1 - a), top[1] * a + base[1] * (1 - a), top[2] * a + base[2] * (1 - a), 1];
}

function luminance([r, g, b]: Rgba): number {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function contrast(a: Rgba, b: Rgba): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

describe("WCAG contrast across all 8 theme combinations", () => {
  for (const theme of ["light", "dark"] as const) {
    for (const accent of ACCENTS) {
      it(`${theme} × ${accent} keeps text, accent, status and count pairs >= 4.5:1`, () => {
        const vars = themeVars(theme, accent);
        const color = (name: string) => parseColor(resolve(vars, name));
        const card = color("--bg-surface-card");
        const failures: string[] = [];
        const check = (label: string, fg: Rgba, bg: Rgba) => {
          const ratio = contrast(over(fg, bg), bg);
          if (ratio < 4.5) failures.push(`${label}: ${ratio.toFixed(2)}`);
        };

        for (const surface of ["--bg-canvas", "--bg-canvas-elevated", "--bg-surface-card"]) {
          const bg = color(surface);
          for (const text of ["--text-primary", "--text-secondary", "--text-tertiary"]) {
            check(`${text} on ${surface}`, color(text), bg);
          }
          check(`--accent-text on ${surface}`, color("--accent-text"), bg);
          check(`--accent-text on --accent-soft (${surface})`, color("--accent-text"), over(color("--accent-soft"), bg));
        }
        check("--accent-fg on --accent", color("--accent-fg"), color("--accent"));
        check("--accent-fg on --accent-hover", color("--accent-fg"), color("--accent-hover"));

        const transcriptVars = themeVars(theme, accent, `${tokensCss}\n${chatTranscriptCss}`);
        const transcriptColor = (name: string) => parseColor(resolve(transcriptVars, name));
        const userBubbleBg = over(transcriptColor("--message-user"), color("--bg-canvas"));
        check("--message-user-foreground on --message-user", transcriptColor("--message-user-foreground"), userBubbleBg);
        const userMentionBg = over(transcriptColor("--message-user-mention-bg"), userBubbleBg);
        check(
          "--message-user-mention-fg on --message-user-mention-bg",
          transcriptColor("--message-user-mention-fg"),
          userMentionBg,
        );
        check(
          "--message-user-selection-fg on --message-user-selection-bg",
          transcriptColor("--message-user-selection-fg"),
          transcriptColor("--message-user-selection-bg"),
        );

        check("danger solid", color("--status-danger-solid-fg"), color("--status-danger-solid"));
        check("danger solid hover", color("--status-danger-solid-fg"), color("--status-danger-solid-hover"));

        for (const tone of ["success", "warning", "danger", "info", "enterprise"]) {
          check(`status ${tone}`, color(`--status-${tone}-fg`), over(color(`--status-${tone}-bg`), card));
        }
        for (const tone of ["danger", "warning", "info", "neutral"]) {
          check(`count ${tone}`, color(`--count-${tone}-fg`), over(color(`--count-${tone}-bg`), card));
        }
        check("tooltip", color("--text-tooltip"), over(color("--bg-tooltip"), color("--bg-canvas")));

        expect(failures).toEqual([]);
      });
    }
  }

  it("links user bubbles and active navigation states to non-black accent tokens", () => {
    for (const theme of ["light", "dark"] as const) {
      const blackBubble = resolve(themeVars(theme, "black", `${tokensCss}\n${chatTranscriptCss}`), "--message-user");
      for (const accent of ["blue", "purple", "green"] as const) {
        const bubble = resolve(themeVars(theme, accent, `${tokensCss}\n${chatTranscriptCss}`), "--message-user");
        expect(bubble).not.toBe(blackBubble);
      }
    }
    expect(componentsCss).toMatch(/\.bs-settings-nav-item\[aria-current="page"\]\s*\{[^}]*var\(--accent-soft\)/);
    expect(componentsCss).toMatch(/\.bs-pinned-tile\[data-selected="true"\]\s*\{[^}]*var\(--accent-soft\)/);
    expect(componentsCss).toMatch(/\.bs-bot-row\[data-selected="true"\]\s*\{[^}]*var\(--accent-soft\)/);
    expect(componentsCss).not.toContain("--accent-primary");
  });
});
