import { Target } from "lucide-react";
import { Button } from "../../components/ui";
import type { OutcomeCommand } from "../../lib/outcome-wire";
import type { OutcomeRecord } from "../../lib/types";
import { translate, type AppMessageKey } from "../../i18n";
import { PostponeControl } from "./PostponeControl";
import type { Locale } from "../../lib/theme";

/** Direct actions for to-dos, notes and ideas; goal actions live in GoalDetail. */
export function OutcomeActions({
  item,
  locale,
  paused,
  send,
  saveDue,
  defaultBotId,
  compact = false,
}: {
  item: OutcomeRecord;
  locale: Locale;
  paused: boolean;
  send: (cmd: OutcomeCommand) => Promise<boolean>;
  saveDue: (day: string) => Promise<boolean>;
  defaultBotId?: string;
  compact?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const raw = item.raw;
  if (!raw) return null;
  const closed = ["accepted", "cancelled", "archived"].includes(raw.status);
  const canPostpone = raw.kind === "todo" && !closed;
  const botId = raw.botId ?? defaultBotId;
  const action = (label: AppMessageKey, cmd: OutcomeCommand) => (
    <Button
      size={compact ? "xs" : "sm"}
      variant={compact ? "ghost" : "secondary"}
      leftIcon={compact && label === "goalConvert" && <Target aria-hidden />}
      disabled={paused}
      onClick={() => void send(cmd)}
    >
      {t(label)}
    </Button>
  );
  const state = (label: AppMessageKey, actionName: string) =>
    action(label, { path: "actions", action: actionName });
  return (
    <div
      className={canPostpone ? "go-postpone-actions" : "flex flex-wrap gap-2"}
    >
      {raw.triageStatus === "failed" &&
        raw.kind === "note" &&
        !closed &&
        action("goalRetry", { path: "plan", mode: "triage" })}
      {raw.kind === "todo" && (
        <>
          {raw.status === "suggested" && (
            <>
              {state("goalAdopt", "accept_todo")}
              {state("goalDismiss", "dismiss")}
            </>
          )}
          {!compact &&
            ["open", "waiting"].includes(raw.status) &&
            state("goalDone", "complete")}
          {(closed || raw.status === "waiting") &&
            state("goalRestore", "restore")}
          {canPostpone && (
            <PostponeControl
              key={item.id}
              compact={compact}
              locale={locale}
              disabled={paused}
              dueDate={item.dueDate}
              saveDue={saveDue}
            />
          )}
        </>
      )}
      {raw.kind === "note" &&
        (closed
          ? state("goalRestore", "restore")
          : state("goalArchive", "archive"))}
      {!closed &&
        raw.triageStatus !== "pending" &&
        ["note", "explore_idea", "todo"].includes(raw.kind) &&
        botId &&
        action("goalConvert", {
          path: "convert",
          targetKind: "standard",
          botId,
        })}
      {!closed &&
        ["note", "explore_idea"].includes(raw.kind) &&
        raw.triageStatus !== "pending" &&
        action("goalConvertTodo", { path: "convert", targetKind: "todo" })}
    </div>
  );
}
