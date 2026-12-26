import { useState, type ReactNode } from "react";
import { CheckSquare, ChevronRight, Clock, Lightbulb, StickyNote, Target, X } from "lucide-react";
import { Select } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { OutcomeRecord } from "../../lib/types";
import type { GoalContext } from "./GoalDashboard";
import {
  displayDate,
  finished,
  kinds,
  needsApproval,
  recordStatuses,
  type RecordScope,
} from "./goal-model";

const categories = {
  all: "goalAll",
  goals: "goGoals",
  scheduled_once: "goalScheduled",
  todo: "goalTodos",
  explore_idea: "goalIdeas",
  note: "goalNotes",
} as const;
const icons = {
  standard: Target,
  tracked: Target,
  scheduled_once: Clock,
  todo: CheckSquare,
  explore_idea: Lightbulb,
  note: StickyNote,
};

function RecordRow({ item, ctx }: { item: OutcomeRecord; ctx: GoalContext }) {
  const { locale, bots, childCounts, byId, open } = ctx;
  const t = (key: AppMessageKey) => translate(locale, key);
  const raw = item.raw;
  const kind = raw?.kind ?? "standard";
  const Icon = icons[kind] ?? Target;
  const owner = bots.find((b) => b.id === raw?.botId)?.name || item.ownerBotName;
  const parentId = raw?.parentOutcomeId;
  const children = childCounts.get(item.id) ?? 0;
  const time = (value?: string | null, label?: AppMessageKey) =>
    value && (
      <time className={label ? "go-date" : undefined} dateTime={value}>
        {label && t(label) + " "}
        {displayDate(value, locale)}
      </time>
    );
  const tone =
    item.status === "failed"
      ? "danger"
      : needsApproval(item)
        ? "warm"
        : ["accepted", "completed"].includes(item.status)
          ? "success"
          : finished(item)
            ? "muted"
            : "info";
  return (
    <li className="go-record">
      <span className="go-record-icon">
        <Icon aria-hidden size={17} strokeWidth={1.6} />
      </span>
      <div className="go-row-content">
        <button className="go-title" title={item.title} onClick={() => open(item.id)}>
          {item.title}
        </button>
        <div className="go-meta">
          <span className="go-record-kind">{t(kinds[kind])}</span>
          {children > 0 && (
            <span>
              {children} {t(children === 1 ? "goOneChild" : "goChildren")}
            </span>
          )}
          {parentId && (
            <>
              <span>{t("goSubtask")}</span>
              <button className="go-parent" onClick={() => open(parentId)}>
                {t("goParent")} · {byId.get(parentId)?.title ?? "#" + parentId.slice(0, 8)}
              </button>
            </>
          )}
          {owner && <span>{owner}</span>}
          {kind === "todo" ? (
            time(item.dueDate, "outcomesScheduleLabel")
          ) : kind === "scheduled_once" && raw?.scheduledAt ? (
            time(raw.scheduledAt, "goalScheduled")
          ) : (
            <>
              {(kind === "standard" || kind === "tracked") && item.contractVersion > 0 && (
                <span>
                  {t("goRevision")} {item.contractVersion}
                </span>
              )}
              {time(raw?.updatedAt)}
            </>
          )}
          {raw?.tags?.map((tag) => (
            <span key={tag}>#{tag}</span>
          ))}
        </div>
      </div>
      <span className="go-tag" data-tone={tone}>
        {t(recordStatuses[item.status] ?? "goalWaiting")}
      </span>
      <ChevronRight size={15} aria-hidden />
    </li>
  );
}

export function AllRecords({
  ctx,
  items,
  search,
  scope,
  resetScope,
  fixedKind,
}: {
  ctx: GoalContext;
  items: OutcomeRecord[];
  search: ReactNode;
  scope: RecordScope;
  resetScope: () => void;
  /** Lock the list to one record kind (the Notes view) and hide the category chips. */
  fixedKind?: keyof typeof categories;
}) {
  const t = (key: AppMessageKey) => translate(ctx.locale, key);
  const [pickedCategory, setCategory] = useState("all");
  const category = fixedKind ?? pickedCategory;
  const [status, setStatus] = useState("");
  const visible = items.filter((item) => {
    const kind = item.raw?.kind ?? "standard";
    const type = kind === "standard" || kind === "tracked" ? "goals" : kind;
    return (category === "all" || category === type) && (!status || item.status === status);
  });
  return (
    <section aria-label={t(fixedKind ? categories[fixedKind] : "goalRecords")} className="go-records">
      <div className="go-tools">
        {!fixedKind && <div className="go-categories" role="group" aria-label={t("goKind")}>
          {Object.entries(categories).map(([key, label]) => (
            <button
              key={key}
              aria-pressed={category === key && scope === "goalAll"}
              onClick={() => {
                resetScope();
                setCategory(key);
              }}
            >
              {t(label)}
            </button>
          ))}
          {scope !== "goalAll" && (
            <button aria-pressed="true" onClick={resetScope}>
              {t(scope)} <X aria-hidden size={13} />
            </button>
          )}
        </div>}
        {search}
        <Select
          className="go-select"
          aria-label={t("goStatus")}
          value={status}
          align="end"
          options={[
            { value: "", label: t("goAllStatuses") },
            ...Object.entries(recordStatuses).map(([key, label]) => ({
              value: key,
              label: t(label),
            })),
          ]}
          onValueChange={setStatus}
        />
      </div>
      {visible.length ? (
        <ul className="go-rows">
          {visible.map((item) => (
            <RecordRow key={item.id} item={item} ctx={ctx} />
          ))}
        </ul>
      ) : (
        <p className="go-empty">{t("goalEmpty")}</p>
      )}
    </section>
  );
}
