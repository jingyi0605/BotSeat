import { useEffect, useState, useSyncExternalStore } from "react";
import { Brain } from "lucide-react";
import { IconButton, Tooltip } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  acknowledgeMemoryChanges,
  hasUnseenMemoryChange,
  subscribeMemoryChanges,
} from "../../lib/memory-events";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";
import { BotMemoryModal } from "./BotMemoryModal";

export interface BotMemoryButtonProps {
  api: WorkspaceApi | null;
  bot: Pick<BotSummary, "id" | "name" | "status">;
  locale: Locale;
}

/**
 * Brain icon trigger placed in BOTH the inspector summary header and settings header (Decision D-3).
 * Displays a live accent indicator dot whenever `memory.changed` arrives while the modal is closed.
 */
export function BotMemoryButton({ api, bot, locale }: BotMemoryButtonProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [open, setOpen] = useState(false);

  const hasUnseen = useSyncExternalStore(
    subscribeMemoryChanges,
    () => hasUnseenMemoryChange(bot.id),
    () => false,
  );

  useEffect(() => {
    if (open) acknowledgeMemoryChanges(bot.id);
  }, [bot.id, open, hasUnseen]);

  const handleOpenChange = (next: boolean) => {
    setOpen(next);
    if (next) acknowledgeMemoryChanges(bot.id);
  };

  return (
    <>
      <Tooltip content={t("inspectorMemories")} side="bottom">
        <span className="relative inline-flex">
          <IconButton
            label={t("inspectorMemories")}
            size="sm"
            disabled={bot.status === "archived"}
            onClick={() => handleOpenChange(true)}
            data-testid="inspector-memory-btn"
          >
            <Brain size={15} strokeWidth={1.75} />
          </IconButton>
          {hasUnseen && (
            <span
              role="status"
              aria-label={t("inspectorMemoriesUpdated")}
              data-testid="inspector-memory-unseen-dot"
              className="pointer-events-none absolute top-1 right-1 size-1.5 rounded-full bg-[var(--accent)] shadow-[0_0_0_2px_var(--bg-canvas-elevated)]"
            />
          )}
        </span>
      </Tooltip>

      <BotMemoryModal
        api={api}
        bot={bot}
        locale={locale}
        open={open}
        onOpenChange={handleOpenChange}
      />
    </>
  );
}
