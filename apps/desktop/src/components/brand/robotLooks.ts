import { robotNameHints } from "../../i18n/robotNames";

export type Motif = keyof typeof robotNameHints;
const motifs = Object.keys(robotNameHints) as Motif[];
export const ROBOT_MOTIFS: readonly Motif[] = motifs;

// Shell highlight, shell shadow and face lights.
const palettes = {
  indigo: ["#a4adff", "#4844cc", "#bdefff"],
  amber: ["#ffdb80", "#e7761c", "#fff0bd"],
  orchid: ["#f7a9ed", "#a13cc5", "#ffdcfb"],
  teal: ["#78f4dc", "#087785", "#aaffef"],
  slate: ["#cedbed", "#53627c", "#d3edff"],
  graphite: ["#758399", "#252c40", "#acf6ff"],
  pearl: ["#ffffff", "#a5b4ca", "#cbf6ff"],
  coral: ["#ffa78b", "#d73e51", "#ffe7bc"],
  mint: ["#bcffcc", "#269675", "#d8ffbe"],
  sky: ["#9be6ff", "#266ad3", "#afffff"],
  lilac: ["#e3c7ff", "#7651cc", "#ffe4fd"],
  citrus: ["#e6ff9a", "#78ab26", "#f4ffc9"],
  rose: ["#ffc3d7", "#df5086", "#ffe3e9"],
  copper: ["#f5c7a2", "#995335", "#ffdfb5"],
  lagoon: ["#81dde7", "#255298", "#9ef4ff"],
  gold: ["#fff4a7", "#d79626", "#fff5b9"],
} as const;
export type RobotPaletteColor = keyof typeof palettes;
const colors = Object.keys(palettes) as RobotPaletteColor[];
export const ROBOT_PALETTE_COLORS: readonly RobotPaletteColor[] = colors;

export function encodeRobot(parts: {
  motif: Motif;
  shell: number;
  eyes: number;
  smile: number;
  cheeks: number;
}): string {
  return `robot-v1-${parts.motif}-${parts.shell % 4}${parts.eyes % 8}${parts.smile % 4}${parts.cheeks % 4}`;
}

function nameSeed(name: string) {
  let hash = 2166136261;
  for (const char of name) hash = Math.imul(hash ^ char.codePointAt(0)!, 16777619);
  hash = Math.imul(hash ^ (hash >>> 16), 0x45d9f3b);
  return (hash ^ (hash >>> 16)) >>> 0;
}

// Store the actual parts so new name hints or changes to ordering never redraw a saved bot.
export function robotLook(name: string, variant = 0) {
  const normalized = name.trim().normalize("NFC");
  const seed = nameSeed(normalized);
  const hint = motifs.findIndex((key) => robotNameHints[key].test(normalized));
  const motif = motifs[((hint < 0 ? seed : hint) + variant * 5) % motifs.length];
  // Walk all silhouettes before repeating one, shifting the palette on each pass.
  const baseColor = hint >= 0 && motifs[hint] === "bear" ? colors.indexOf("pearl") : seed >>> 8;
  const pass = Math.floor(variant / motifs.length);
  const color = colors[(baseColor + variant * 7 + pass) % colors.length];
  const parts = variant === 0 ? seed : nameSeed(normalized + ":" + variant);
  const shell = (parts >>> 16) % 4;
  const eyes = (parts >>> 20) % 8;
  const smile = (parts >>> 24) % 4;
  const cheeks = (parts >>> 28) % 4;
  return { icon: `robot-v1-${motif}-${shell}${eyes}${smile}${cheeks}`, color };
}

export function isRobotPaletteColor(color?: string | null): color is RobotPaletteColor {
  return Boolean(color && Object.hasOwn(palettes, color));
}

export function robotPalette(color?: string | null) {
  return isRobotPaletteColor(color) ? palettes[color] : palettes.indigo;
}

export function decodeRobot(icon?: string | null) {
  const match = /^robot-v1-([a-z]+)-([0-3])([0-7])([0-3])([0-3])$/.exec(icon ?? "");
  if (!match || !Object.hasOwn(robotNameHints, match[1])) return null;
  const [, motif, shell, eyes, smile, cheeks] = match;
  return { motif: motif as Motif, shell: +shell, eyes: +eyes, smile: +smile, cheeks: +cheeks };
}
