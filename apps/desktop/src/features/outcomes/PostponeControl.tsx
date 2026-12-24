import { useId, useRef, useState } from "react";
import { Clock3 } from "lucide-react";
import { Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import { dateKey, displayDate } from "./goal-model";

const presets = [
  ["goTomorrow", 1],
  ["goInThreeDays", 3],
  ["goNextWeek", 7],
  ["goNextMonth", "month"],
] as const;

function presetDay(now: Date, offset: (typeof presets)[number][1]) {
  const date = new Date(now);
  if (offset === "month") {
    const lastDay = new Date(now.getFullYear(), now.getMonth() + 2, 0).getDate();
    date.setMonth(now.getMonth() + 1, Math.min(now.getDate(), lastDay));
  } else {
    date.setDate(now.getDate() + offset);
  }
  return dateKey(date);
}

export function PostponeControl({
  compact,
  locale,
  disabled,
  dueDate,
  saveDue,
}: {
  compact: boolean;
  locale: Locale;
  disabled: boolean;
  dueDate: string;
  saveDue: (day: string) => Promise<boolean>;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [mode, setMode] = useState<"closed" | "presets" | "custom">("closed");
  const [draft, setDraft] = useState<string | null>(null);
  const edited = draft ?? dueDate;
  const open = mode !== "closed";
  const custom = mode === "custom";
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);

  async function postpone(day: string) {
    if (await saveDue(day)) {
      setMode("closed");
      setDraft(null);
    }
  }

  return (
    <div
      className="go-postpone"
      onKeyDown={(event) => {
        if (event.key !== "Escape" || !open) return;
        event.preventDefault();
        event.stopPropagation();
        setMode("closed");
        setDraft(null);
        trigger.current?.focus();
      }}
    >
      <Button
        ref={trigger}
        size={compact ? "xs" : "sm"}
        variant={compact ? "ghost" : "secondary"}
        leftIcon={compact && <Clock3 aria-hidden />}
        disabled={disabled}
        aria-expanded={open}
        aria-controls={id}
        onClick={() => {
          setDraft(null);
          setMode(open ? "closed" : "presets");
        }}
      >
        {t("goalPostpone")}
      </Button>
      <div className="go-postpone-panel" id={id} inert={!open} aria-hidden={!open}>
        <div className="go-postpone-clip">
          <div className="go-postpone-options" role="group" aria-label={t("goalPostpone")}>
            {presets.map(([label, offset]) => {
              const day = presetDay(new Date(), offset);
              return (
                <button
                  key={label}
                  type="button"
                  disabled={disabled || day <= dueDate}
                  title={open ? displayDate(day, locale) : undefined}
                  onClick={() => void postpone(day)}
                >
                  {t(label)}
                </button>
              );
            })}
            <button
              type="button"
              aria-expanded={custom}
              disabled={disabled}
              onClick={() => setMode(custom ? "presets" : "custom")}
            >
              {t("goCustomDate")}
            </button>
          </div>
        </div>
      </div>
      {custom && (
        <form
          className="go-postpone-custom"
          onSubmit={(event) => {
            event.preventDefault();
            if (edited !== dueDate) void postpone(edited);
          }}
        >
          <input
            autoFocus
            type="date"
            aria-label={t("outcomesScheduleLabel")}
            disabled={disabled}
            value={edited}
            onChange={(event) => setDraft(event.target.value)}
          />
          <Button
            size={compact ? "xs" : "sm"}
            variant={compact ? "ghost" : "secondary"}
            type="submit"
            disabled={disabled || edited === dueDate}
          >
            {t("save")}
          </Button>
        </form>
      )}
    </div>
  );
}
