// Compact Settings buttons, matching OutcomeGo's settings button styles.
const settingsButton =
  "inline-flex h-7 shrink-0 items-center justify-center gap-1.5 rounded-[8px] px-3 text-[12px] font-normal outline-none transition-colors focus-visible:ring-2 focus-visible:ring-[var(--focus-ring,rgba(59,130,246,0.4))] disabled:cursor-default disabled:opacity-50";

export const settingsPrimaryButton = `${settingsButton} bg-black text-white enabled:hover:opacity-80 disabled:bg-black/[0.07] disabled:text-[var(--text-primary)] [[data-theme=dark]_&]:bg-white [[data-theme=dark]_&]:text-black [[data-theme=dark]_&]:disabled:bg-white/[0.09] [[data-theme=dark]_&]:disabled:text-[var(--text-primary)]`;

export const settingsSecondaryButton = `${settingsButton} bg-black/[0.06] text-[var(--text-primary)] enabled:hover:bg-black/[0.1] [[data-theme=dark]_&]:bg-white/[0.09] [[data-theme=dark]_&]:enabled:hover:bg-white/[0.13]`;
