/** Theme-invariant avatar tones defined in `styles/tokens.css`. */
export const BOT_TONES = ["indigo", "amber", "orchid", "teal", "slate", "graphite"] as const;
export type BotTone = (typeof BOT_TONES)[number];

export function botToneVar(tone: string | null | undefined): string {
  const known = (BOT_TONES as readonly string[]).includes(tone ?? "") ? tone : "indigo";
  return `var(--avatar-${known})`;
}
