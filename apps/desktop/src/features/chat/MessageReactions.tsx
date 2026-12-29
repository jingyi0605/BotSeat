import { useEffect, useRef, useState } from "react";
import * as Popover from "@radix-ui/react-popover";
import { Plus, SmilePlus } from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { ChatMessage } from "../../lib/types";

export const QUICK_REACTION_EMOJIS = ["👍", "❤️", "😂", "🎉", "👀", "🙏"] as const;

export const EMOJI_CATEGORIES: ReadonlyArray<{
  key: AppMessageKey;
  emojis: readonly string[];
}> = [
  {
    key: "chatReactionCategorySmileys",
    emojis: ["😀", "😄", "😊", "😂", "🥹", "😍", "🤔", "😮", "😢", "😅", "🤯", "🥳"],
  },
  {
    key: "chatReactionCategoryGestures",
    emojis: ["👍", "👎", "👏", "🙌", "🙏", "🤝", "💪", "👌", "✌️", "🫡", "❤️", "🔥"],
  },
  {
    key: "chatReactionCategoryWork",
    emojis: ["🎉", "✨", "🚀", "💡", "📌", "📝", "🎯", "⚡", "🛠️", "📦", "📊", "☕"],
  },
  {
    key: "chatReactionCategorySymbols",
    emojis: ["✅", "❌", "⚠️", "❓", "💯", "👀", "🔔", "⏳", "🏁", "🌟", "💬", "🔍"],
  },
];

export interface ParsedReactionEntry {
  emoji: string;
  actors: string[];
  count: number;
  reactedByMe: boolean;
}

/**
 * Extract normalized reactions from `message.metadata.reactions` (`Record<emoji, actorKey[]>`).
 */
export function parseMessageReactions(
  metadata: Record<string, unknown> | null | undefined,
  currentUserId: string | null | undefined,
): ParsedReactionEntry[] {
  const raw = metadata?.reactions;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return [];
  const entries: ParsedReactionEntry[] = [];
  for (const [emoji, value] of Object.entries(raw as Record<string, unknown>)) {
    const trimmed = emoji.trim();
    if (!trimmed || !Array.isArray(value)) continue;
    const actors = value.filter((v): v is string => typeof v === "string" && v.length > 0);
    if (actors.length === 0) continue;
    entries.push({
      emoji: trimmed,
      actors,
      count: actors.length,
      reactedByMe: Boolean(currentUserId && actors.includes(currentUserId)),
    });
  }
  return entries;
}

/**
 * System messages and goal/outcome notification cards do not accept emoji reactions
 * (Spec 012.1 req 11.4).
 */
export function isReactionSupportedForMessage(msg: ChatMessage): boolean {
  if (msg.senderKind === "system") return false;
  const meta = msg.metadata;
  if (!meta) return true;
  if (meta.event === "identity-changed") return false;
  if (meta.type === "event" || meta.type === "outcome-card" || meta.outcomeCard) return false;
  if (meta.goalNotification || meta.outcomeNotification) return false;
  if (meta.kind === "goal_notification" || meta.kind === "system_notification") return false;
  return true;
}

export function ReactionPickerTrigger({
  locale,
  disabled,
  onSelect,
}: {
  locale: Locale;
  disabled?: boolean;
  onSelect: (emoji: string) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [open, setOpen] = useState(false);
  const [showAll, setShowAll] = useState(false);

  const pick = (emoji: string) => {
    setOpen(false);
    setShowAll(false);
    onSelect(emoji);
  };

  return (
    <Popover.Root
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (!next) setShowAll(false);
      }}
    >
      <Popover.Trigger asChild>
        <button
          type="button"
          className="bs-message-action"
          disabled={disabled}
          aria-label={t("chatReactAction")}
          title={t("chatReactAction")}
          data-testid="chat-react-trigger"
        >
          <SmilePlus strokeWidth={1.75} />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          side="top"
          align="center"
          sideOffset={6}
          className="z-50 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-2 shadow-lg backdrop-blur-md"
          data-testid="chat-reaction-popover"
        >
          <div className="flex items-center gap-1">
            {QUICK_REACTION_EMOJIS.map((emoji) => (
              <button
                key={emoji}
                type="button"
                onClick={() => pick(emoji)}
                className="inline-flex size-7 items-center justify-center rounded-[var(--radius-sm)] text-[16px] transition-transform hover:scale-110 hover:bg-[var(--bg-hover)] cursor-pointer"
                aria-label={emoji}
              >
                {emoji}
              </button>
            ))}
            <button
              type="button"
              onClick={() => setShowAll((v) => !v)}
              className="inline-flex size-7 items-center justify-center rounded-[var(--radius-sm)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] cursor-pointer"
              aria-label={t("chatReactionMore")}
              title={t("chatReactionMore")}
              data-testid="chat-reaction-more-btn"
            >
              <Plus className="size-3.5" strokeWidth={2} />
            </button>
          </div>
          {showAll ? (
            <div
              className="mt-2 max-h-[220px] w-[264px] space-y-2 overflow-y-auto border-t border-[var(--border-hairline)] pt-2"
              data-testid="chat-reaction-grid"
            >
              {EMOJI_CATEGORIES.map((cat) => (
                <div key={cat.key}>
                  <div className="mb-1 text-[10px] font-medium uppercase tracking-wide text-[var(--text-tertiary)]">
                    {t(cat.key)}
                  </div>
                  <div className="grid grid-cols-6 gap-1">
                    {cat.emojis.map((emoji) => (
                      <button
                        key={emoji}
                        type="button"
                        onClick={() => pick(emoji)}
                        className="inline-flex size-8 items-center justify-center rounded-[var(--radius-sm)] text-[16px] transition-transform hover:scale-110 hover:bg-[var(--bg-hover)] cursor-pointer"
                        aria-label={emoji}
                      >
                        {emoji}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          ) : null}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}

export function MessageReactions({
  reactions,
  align,
  disabled,
  onToggle,
}: {
  reactions: ParsedReactionEntry[];
  align: "left" | "right";
  disabled?: boolean;
  onToggle?: (emoji: string) => void;
}) {
  const seenRef = useRef<Set<string>>(new Set(reactions.map((r) => r.emoji)));
  const [freshEmojis, setFreshEmojis] = useState<Set<string>>(new Set());

  useEffect(() => {
    const added: string[] = [];
    for (const r of reactions) {
      if (!seenRef.current.has(r.emoji)) {
        seenRef.current.add(r.emoji);
        added.push(r.emoji);
      }
    }
    if (added.length > 0) {
      setFreshEmojis(new Set(added));
      const timer = window.setTimeout(() => setFreshEmojis(new Set()), 280);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [reactions]);

  if (reactions.length === 0) return null;

  return (
    <div
      className={`mt-1 flex flex-wrap items-center gap-1 ${
        align === "right" ? "justify-end" : "justify-start"
      }`}
      data-testid="chat-message-reactions"
    >
      {reactions.map((entry) => {
        const isFresh = freshEmojis.has(entry.emoji);
        return (
          <button
            key={entry.emoji}
            type="button"
            disabled={disabled || !onToggle}
            aria-pressed={entry.reactedByMe}
            data-testid={`reaction-pill-${entry.emoji}`}
            data-reacted={entry.reactedByMe ? "true" : "false"}
            onClick={() => onToggle?.(entry.emoji)}
            className={`inline-flex h-6 items-center gap-1 rounded-full border px-2 text-[12px] leading-none transition-all duration-150 ${
              entry.reactedByMe
                ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--text-primary)] font-medium"
                : "border-[var(--border-hairline)] bg-[var(--bg-control)] text-[var(--text-secondary)] hover:border-[var(--border-strong)]"
            } ${isFresh ? "scale-105" : "scale-100"} ${
              onToggle && !disabled ? "cursor-pointer" : "cursor-default"
            }`}
          >
            <span className="text-[13px] leading-none">{entry.emoji}</span>
            <span className="tabular-nums text-[11px]">{entry.count}</span>
          </button>
        );
      })}
    </div>
  );
}
