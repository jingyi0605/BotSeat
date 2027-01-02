import type { Locale } from "../../lib/theme";

export type BotDockSurfaceKind = "dock" | "invitation" | "composer";

export type DockSide = "left" | "right";

export interface DockComposerAnchor {
  right: boolean;
  bottom: boolean;
}

export interface BotDockBotItem {
  id: string;
  name: string;
  messages: number;
  goals: number;
  running?: boolean;
  channelId?: string | null;
  icon?: string | null;
  color?: string | null;
  /** Small data URL of an uploaded avatar, resolved by the main window. */
  avatarDataUrl?: string | null;
}

export interface BotDockRosterItem {
  id: string;
  name: string;
  title?: string | null;
  isPrimary?: boolean;
  channelId?: string | null;
  icon?: string | null;
  color?: string | null;
  avatarDataUrl?: string | null;
}

export interface BotDockStateView {
  accountScope: string;
  locale: Locale;
  appearance: string;
  bots: BotDockBotItem[];
  roster: BotDockRosterItem[];
  outcomes?: { action: number; review: number } | null;
  anyRunning?: boolean;
}

export interface BotDockDroppedFileItem {
  id: string;
  fileName: string;
  mimeType: string;
  byteSize: number;
}

export type BotDockSendMode = "chat" | "outcome";

export interface BotDockSendPayload {
  botId: string;
  mode: BotDockSendMode;
  content: string;
  droppedIds: string[];
  /** The sender named the Bot (an `@mention` or an explicit pick) instead of the default one. */
  botSpecified?: boolean;
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function formatSurfaceError(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message;
    if (typeof rec.code === "string" && rec.code.trim()) return rec.code;
  }
  return fallback;
}
