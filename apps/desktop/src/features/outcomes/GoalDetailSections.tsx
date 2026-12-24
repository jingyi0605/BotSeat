import { useEffect, useState, type ReactNode } from "react";
import {
  Badge,
  Button,
  Input,
  Spinner,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type {
  OutcomeCommand,
  OutcomeThread,
  RevisionEntry,
} from "../../lib/outcome-wire";
import type { Locale } from "../../lib/theme";
import type { BotSummary, OutcomeRecord } from "../../lib/types";
import { GoalRichText } from "./GoalRichText";
import { splitRichSegments } from "../preview/RichMarkdown";
import { Disclosure } from "./GoalDisclosure";
import * as Dialog from "@radix-ui/react-dialog";
import { criterionReview, displayDate, humanActionMode, workStatuses } from "./goal-model";

type Perform = (work: () => Promise<OutcomeRecord>) => Promise<boolean>;
/** Titled block inside the expanded detail panel. */
export function Section({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <section className="go-dsection">
      <h3>{title}</h3>
      {children}
    </section>
  );
}

function localTime(value?: string) {
  if (!value) return "";
  const d = new Date(value);
  return new Date(d.getTime() - d.getTimezoneOffset() * 60000)
    .toISOString()
    .slice(0, 16);
}

// WebKit fires change for each year digit. Commit only a complete edit.
export function DateEditor({
  value,
  locale,
  disabled,
  save,
  schedule = false,
}: {
  value: string;
  locale: Locale;
  disabled: boolean;
  save: (day: string) => Promise<boolean>;
  schedule?: boolean;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const edited = draft ?? value;
  const label = translate(
    locale,
    schedule ? "goalSchedule" : "outcomesScheduleLabel",
  );
  return (
    <form
      className="go-due"
      onSubmit={async (e) => {
        e.preventDefault();
        if (edited !== value && (await save(edited))) setDraft(null);
      }}
    >
      <label>
        {label}
        <input
          type={schedule ? "datetime-local" : "date"}
          value={edited}
          disabled={disabled}
          onChange={(e) => setDraft(e.target.value)}
        />
      </label>
      {edited !== value && (
        <>
          <Button size="sm" type="submit" disabled={disabled}>
            {translate(locale, "save")}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            type="button"
            disabled={disabled}
            onClick={() => setDraft(null)}
          >
            {translate(locale, "cancel")}
          </Button>
        </>
      )}
    </form>
  );
}

type HistoryProps = { api: WorkspaceApi; item: OutcomeRecord; locale: Locale };

function HistoryLoad({
  api,
  item,
  locale,
  revisions = false,
}: HistoryProps & { revisions?: boolean }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [attempt, retry] = useState(0);
  const [data, setData] = useState<{
    revisions?: RevisionEntry[];
    plannerTurns?: OutcomeThread["plannerTurns"];
    failed?: boolean;
  }>();
  const id = item.id;
  const planningActive = !revisions && item.raw?.planningActive;
  useEffect(() => {
    let current = true;
    setData(undefined);
    async function load() {
      if (revisions)
        return { revisions: (await api.getOutcomeRevisions?.(id)) ?? [] };
      return api.getOutcomeHistory
        ? api.getOutcomeHistory(item)
        : {
            plannerTurns: item.planningNotes.map((summary) => ({
              status: "completed",
              payload: { summary },
            })),
          };
    }
    void load().then(
      (result) => {
        if (current) setData(result);
      },
      () => {
        if (current) setData({ failed: true });
      },
    );
    return () => {
      current = false;
    };
  }, [api, id, item.raw?.revision, planningActive, revisions, attempt]);
  if (!data) return <Spinner size={16} />;
  if (data.failed)
    return (
      <div className="go-inline-error" role="alert">
        {t(revisions ? "goHistoryError" : "goPlanningHistoryError")}
        <Button size="sm" onClick={() => retry((n) => n + 1)}>
          {t("retry")}
        </Button>
      </div>
    );
  if (data.revisions)
    return (
      <ul className="go-notes">
        {data.revisions.map((r) => {
          const basedOn = r.deliverables?.baseRevisionId;
          return (
            <li key={r.id}>
              <strong>
                v{r.revision} · {r.status}
              </strong>{" "}
              · {r.created_at && displayDate(r.created_at, locale)}
              {typeof r.deliverables?.changeSummary === "string" && (
                <p>{r.deliverables.changeSummary}</p>
              )}
              {typeof basedOn === "string" && (
                <p>
                  {t("goBasedOn")}{" "}
                  {data.revisions?.find((row) => row.id === basedOn)
                    ?.revision ?? basedOn}
                </p>
              )}
              {typeof r.deliverables?.sourceDecisionId === "string" && (
                <p>
                  {t("goSourceDecision")} {r.deliverables.sourceDecisionId}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    );
  return data.plannerTurns?.length ? (
    <ol className="go-planner-turns" aria-label={t("goalHistory")}>
      {data.plannerTurns.map((turn, index) => {
        const prompt = turn.payload?.text || turn.payload?.prompt;
        const reply = turn.payload?.summary;
        const active = turn.status === "queued" || turn.status === "running";
        const purpose =
          turn.purpose === "owner_message"
            ? "goOwnerMessage"
            : turn.purpose === "replan"
              ? "goReplan"
              : "goPlanTurn";
        return (
          <li key={turn.id ?? index} className="go-planner-turn">
            <header>
              <span className="go-turn-number">
                {translateVars(locale, "goRound", {
                  count: turn.sequence ?? index + 1,
                })}
              </span>
              <span>{t(purpose)}</span>
              {turn.created_at && (
                <time dateTime={turn.created_at}>
                  {displayDate(turn.created_at, locale)}
                </time>
              )}
            </header>
            {prompt?.trim() && <p className="go-turn-prompt">{prompt}</p>}
            {reply?.trim() ? (
              <GoalRichText className="go-turn-reply" content={reply} />
            ) : (
              turn.status === "completed" && (
                <p className="go-muted">{t("goTurnEmpty")}</p>
              )
            )}
            {active && (
              <p className="go-muted" role="status">
                {t("goTurnWorking")}
              </p>
            )}
            {turn.status === "failed" && (
              <p role="alert">{t("goTurnFailed")}</p>
            )}
          </li>
        );
      })}
    </ol>
  ) : (
    <p className="go-muted">{t("goHistoryEmpty")}</p>
  );
}

export function HistorySection(props: HistoryProps) {
  const { api, item, locale } = props;
  const revisions = api.getOutcomeRevisions && item.contractVersion > 1;
  const reviews = item.raw?.reviews;
  if (!revisions && !reviews?.length) return null;
  return (
    <Disclosure title={translate(locale, "goHistoryRevisions")}>
      {revisions && (
        <Disclosure title={translate(locale, "goRevisions")}>
          <HistoryLoad {...props} revisions />
        </Disclosure>
      )}
      {reviews?.map((r) => (
        <p key={r.criterion_id + ":" + r.sequence}>
          {item.raw?.criteria?.find((c) => c.id === r.criterion_id)
            ?.statement ?? r.criterion_id}{" "}
          · #{r.sequence} · {r.result}
        </p>
      ))}
    </Disclosure>
  );
}

export function PlannerConversation(props: HistoryProps) {
  const title = translate(props.locale, "goalHistory");
  return (
    <Dialog.Root>
      <Dialog.Trigger asChild>
        <Button size="sm" variant="ghost">
          {title}
        </Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="bs-dialog-overlay" />
        <Dialog.Content
          className="bs-dialog go-modal go-planner-modal"
          aria-describedby={undefined}
        >
          <Dialog.Title className="go-modal-title">{title}</Dialog.Title>
          <Dialog.Close
            className="go-modal-close"
            aria-label={translate(props.locale, "close")}
          >
            ×
          </Dialog.Close>
          <div className="go-modal-body">
            <HistoryLoad {...props} />
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

/** Work items of the current plan; `controls` enables execution actions. */
export function WorkList({
  api,
  item,
  locale,
  bots,
  disabled,
  perform,
  send,
  controls,
  skipId,
}: {
  api: WorkspaceApi;
  item: OutcomeRecord;
  locale: Locale;
  bots: BotSummary[];
  disabled: boolean;
  perform: Perform;
  send: (cmd: OutcomeCommand) => Promise<boolean>;
  controls: boolean;
  /** Work item whose controls are already shown above the fold. */
  skipId?: string;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [receipt, setReceipt] = useState<Record<string, string>>({});
  return (
    <ul className="go-works">
      {item.workItems.map((w) => {
        const work = item.raw?.workItems?.find((r) => r.id === w.id);
        const instructions = work?.instructions || w.instructions;
        const scheduledAt = work?.scheduledAt || w.scheduledAt;
        const active = w.status === "in_progress";
        const live = controls && w.id !== skipId;
        const canSchedule = live && w.kind === "bot" && work?.status === "queued";
        const human = live && humanActionMode(item, w);
        return (
          <li className="go-work" key={w.id}>
            <div className="go-work-head">
              <span className="go-work-title">
                {w.title} ·{" "}
                {item.raw && w.kind === "human_action"
                  ? t("goalHuman")
                  : bots.find((b) => b.id === w.assignee)?.name ||
                    (item.raw
                      ? t(w.kind === "bot" ? "goalBot" : "goalHuman")
                      : w.assignee)}
              </span>
              <Badge>
                {t(
                  workStatuses[work?.displayState ?? ""] ??
                    workStatuses[work?.status ?? w.status] ??
                    "goalWaiting",
                )}
              </Badge>
            </div>
            {instructions && <GoalRichText content={instructions} className="go-rich" />}
            {!!w.prerequisites?.length && (
              <p className="go-muted">
                {t("goPrerequisites")}: {w.prerequisites.join(", ")}
              </p>
            )}
            {scheduledAt && !canSchedule && (
              <p className="go-muted">
                {t("goalSchedule")}{" "}
                <time dateTime={scheduledAt}>
                  {displayDate(scheduledAt, locale)}
                </time>
              </p>
            )}
            {w.dueAt && (
              <p className="go-muted">
                {t("outcomesScheduleLabel")}{" "}
                <time dateTime={w.dueAt}>{displayDate(w.dueAt, locale)}</time>
              </p>
            )}
            {canSchedule && (
              <DateEditor
                schedule
                locale={locale}
                disabled={disabled}
                value={localTime(work.scheduledAt)}
                save={(value) =>
                  send({
                    path: `work-items/${w.id}/schedule`,
                    scheduledAt: value ? new Date(value).toISOString() : null,
                  })
                }
              />
            )}
            {live && work?.status === "running" && w.kind === "bot" && (
              <Button
                size="sm"
                disabled={disabled}
                onClick={() => void send({ path: `work-items/${w.id}/stop` })}
              >
                {t("goalStop")}
              </Button>
            )}
            {human && (
              <div className="go-inline-form">
                {human === "receipt" && (
                  <Input
                    className="flex-1 min-w-[160px]"
                    placeholder={t("outcomesReceiptPlaceholder")}
                    value={receipt[w.id] ?? ""}
                    onChange={(e) =>
                      setReceipt({ ...receipt, [w.id]: e.target.value })
                    }
                  />
                )}
                <Button
                  size="sm"
                  disabled={disabled}
                  onClick={() =>
                    void perform(() =>
                      api.updateHumanAction(
                        item.id,
                        w.id,
                        active ? "pause" : "start",
                        undefined,
                        item.contractVersion,
                      ),
                    )
                  }
                >
                  {t(
                    active
                      ? "outcomesPauseBtn"
                      : w.status === "paused"
                        ? "outcomesResumeBtn"
                        : "goalStart",
                  )}
                </Button>
                {human === "receipt" && (
                  <Button
                    size="sm"
                    disabled={disabled || !receipt[w.id]?.trim()}
                    onClick={async () => {
                      if (
                        await perform(() =>
                          api.updateHumanAction(
                            item.id,
                            w.id,
                            "complete",
                            receipt[w.id].trim(),
                            item.contractVersion,
                          ),
                        )
                      )
                        setReceipt((prev) => ({ ...prev, [w.id]: "" }));
                    }}
                  >
                    {t("outcomesSubmitReceiptBtn")}
                  </Button>
                )}
              </div>
            )}
            {live && w.pendingReceiptId && api.decideHumanReceipt && (
              <div className="go-inline-form">
                {(["accept", "reject"] as const).map((decision) => (
                  <Button
                    key={decision}
                    size="sm"
                    variant="secondary"
                    disabled={disabled}
                    onClick={() =>
                      void perform(() =>
                        api.decideHumanReceipt!(
                          item.id,
                          w.id,
                          w.pendingReceiptId!,
                          decision,
                        ),
                      )
                    }
                  >
                    {t(
                      decision === "accept"
                        ? "goalReceiptAccept"
                        : "goalReceiptReject",
                    )}
                  </Button>
                ))}
              </div>
            )}
            {w.receipt && (
              <p className="go-work-text">
                {t("outcomesReceiptRecordPrefix")}
                {w.receipt}
              </p>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/** Acceptance criteria; during review each one can be checked individually. */
export function CriteriaList({
  item,
  locale,
  disabled,
  send,
  review,
}: {
  item: OutcomeRecord;
  locale: Locale;
  disabled: boolean;
  send?: (cmd: OutcomeCommand) => Promise<boolean>;
  review: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const raw = item.raw;
  if (!raw?.criteria?.length) return null;
  return (
    <ol className="go-criteria">
      {raw.criteria.map((c) => {
        const { result, evidenceIds, missingEvidence } = criterionReview(raw, c);
        return (
          <li key={c.id}>
            <span className="go-criterion">
              {c.statement}
              {c.required && <span className="go-tag">{t("goRequired")}</span>}
              {result && <Badge>{result}</Badge>}
              {missingEvidence && <Badge>{t("goEvidenceNeeded")}</Badge>}
            </span>
            {review && send && (
              <span className="go-inline-form">
                {(["PASS", "FAIL"] as const).map((verdict) => (
                  <Button
                    key={verdict}
                    size="sm"
                    variant="secondary"
                    disabled={disabled || (verdict === "PASS" && missingEvidence)}
                    onClick={() =>
                      void send({
                        path: "reviews",
                        results: [
                          {
                            criterionId: c.id,
                            result: verdict,
                            evidenceIds: verdict === "PASS" ? evidenceIds : undefined,
                            userConfirmed: true,
                          },
                        ],
                      })
                    }
                  >
                    {t(verdict === "PASS" ? "goalPass" : "goalFail")}
                  </Button>
                ))}
              </span>
            )}
          </li>
        );
      })}
    </ol>
  );
}

export function Deliverables({ item }: { item: OutcomeRecord }) {
  const outputs = item.raw?.outputs;
  if (!outputs?.length) return null;
  // Prefer a visual from this plan without reordering the delivery history.
  const current = outputs.filter((o) => o.work_item_id
    ? item.workItems.some((w) => w.id === o.work_item_id)
    : item.contractVersion <= 1);
  const first = current.find((o) => o.content && splitRichSegments(o.content).some(
    (s) => s.kind === "rich" && s.closed && (s.richKind === "chart" || s.richKind === "datatable"),
  )) ?? current[0] ?? outputs[0];
  return (
    <div className="go-outputs">
      {outputs.map((o, index) => (
        <Disclosure
          key={o.id}
          initial={o === first}
          title={o.title || "#" + (index + 1)}
        >
          {o.content && <GoalRichText content={o.content} className="go-rich" />}
        </Disclosure>
      ))}
    </div>
  );
}

export function EvidenceList({
  api,
  item,
  locale,
  disabled,
  perform,
  editable,
}: {
  api: WorkspaceApi;
  item: OutcomeRecord;
  locale: Locale;
  disabled: boolean;
  perform: Perform;
  editable: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  if (!item.evidences.length)
    return <p className="go-muted">{t("outcomesEvidenceEmpty")}</p>;
  return (
    <ul className="go-evidence">
      {item.evidences.map((e) => (
        <li key={e.id}>
          <div className="go-work-head">
            <span className="go-work-title">
              <Badge>L{e.level}</Badge> <strong>{e.title}</strong>{" "}
              {e.fileSize && <span className="go-muted">{e.fileSize}</span>}
            </span>
            {editable && api.preApproveEvidence && (
              <Button
                size="sm"
                variant="secondary"
                disabled={disabled}
                onClick={() =>
                  void perform(() => api.preApproveEvidence!(item.id, e.id))
                }
              >
                {t(
                  e.preApproved
                    ? "outcomesPreApprovedBtn"
                    : "outcomesPreApproveBtn",
                )}
              </Button>
            )}
          </div>
          {e.summary && (
            <GoalRichText
              content={e.summary}
              className="go-rich"
              richBlocks={item.raw?.evidence?.some((source) =>
                source.id === e.id && ["agent_report", "ai_prereview"].includes(source.credibility),
              ) ?? false}
            />
          )}
        </li>
      ))}
    </ul>
  );
}

/** Free-text form kept for secondary requests (e.g. adding requirements while executing). */
export function MessageForm({
  locale,
  disabled,
  send,
}: {
  locale: Locale;
  disabled: boolean;
  send: (cmd: OutcomeCommand) => Promise<boolean>;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [message, setMessage] = useState("");
  return (
    <form
      className="go-inline-form"
      onSubmit={async (e) => {
        e.preventDefault();
        if (
          message.trim() &&
          (await send({ path: "thread/messages", text: message.trim() }))
        )
          setMessage("");
      }}
    >
      <Input
        className="flex-1 min-w-[160px]"
        value={message}
        onChange={(e) => setMessage(e.target.value)}
        placeholder={t("goalMessage")}
        aria-label={t("goalMessage")}
        disabled={disabled}
      />
      <Button type="submit" size="sm" disabled={disabled || !message.trim()}>
        {t("captureSubmit")}
      </Button>
    </form>
  );
}

const strings = (value: unknown) =>
  Array.isArray(value)
    ? value.filter((v): v is string => typeof v === "string" && !!v.trim())
    : [];

const budgetLabels: Record<string, AppMessageKey> = {
  amount: "goBudgetAmount",
  total: "goBudgetAmount",
  limit: "goBudgetLimit",
  max: "goBudgetLimit",
  cap: "goBudgetLimit",
  currency: "goBudgetCurrency",
  tokens: "goBudgetTokens",
  maxTokens: "goBudgetTokens",
  period: "goBudgetPeriod",
  note: "goBudgetNote",
};

/** Free-form budget JSON as readable lines, never raw JSON. */
export function budgetLines(value: unknown, locale: Locale): string[] {
  if (value == null || typeof value === "boolean") return [];
  if (typeof value === "string") return value.trim() ? [value.trim()] : [];
  if (typeof value === "number") return [value.toLocaleString(locale)];
  if (Array.isArray(value)) return value.flatMap((v) => budgetLines(v, locale));
  if (typeof value !== "object") return [];
  const entries = Object.entries(value as Record<string, unknown>);
  const currency = entries.find(
    ([k, v]) => k === "currency" && typeof v === "string",
  )?.[1] as string | undefined;
  const money = (n: number) => {
    try {
      return currency
        ? n.toLocaleString(locale, { style: "currency", currency })
        : n.toLocaleString(locale);
    } catch {
      return `${n.toLocaleString(locale)} ${currency}`;
    }
  };
  const lines: string[] = [];
  for (const [key, v] of entries) {
    if (key === "currency" && currency) continue;
    const label = budgetLabels[key]
      ? translate(locale, budgetLabels[key])
      : key
          .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
          .replace(/[_-]+/g, " ")
          .replace(/^./, (c) => c.toUpperCase());
    const text =
      typeof v === "number" && !/token/i.test(key)
        ? money(v)
        : budgetLines(v, locale).join(", ");
    if (text) lines.push(`${label}: ${text}`);
  }
  return lines;
}

/**
 * Plan scope from the proposal: goal statement plus the structured goals,
 * boundaries and budget when the revision carries them.
 */
export function ContractScope({
  item,
  locale,
}: {
  item: OutcomeRecord;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const raw = item.raw?.contractRevision?.deliverables;
  const data =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const title = item.title.trim();
  const statement = item.contractSummary?.trim();
  const goals = strings(data.goal).filter(
    (g) => g.trim() !== title && g.trim() !== statement,
  );
  const bounds =
    data.boundaries && typeof data.boundaries === "object"
      ? (data.boundaries as Record<string, unknown>)
      : {};
  const included = strings(bounds.included);
  const excluded = strings(bounds.excluded);
  const budget = budgetLines(data.budget, locale);
  const list = (label: AppMessageKey, rows: string[]) =>
    rows.length > 0 && (
      <div className="go-scope-group">
        <h4>{t(label)}</h4>
        <ul>
          {rows.map((row, i) => (
            <li key={i}>{row}</li>
          ))}
        </ul>
      </div>
    );
  if (
    !(statement && statement !== title) &&
    !goals.length &&
    !included.length &&
    !excluded.length &&
    !budget.length
  )
    return null;
  return (
    <Section title={t("goScope")}>
      {statement && statement !== title && (
        <GoalRichText content={statement} className="go-rich" />
      )}
      {list("goDeliverableGoals", goals)}
      {list("goIncluded", included)}
      {list("goExcluded", excluded)}
      {list("goBudget", budget)}
    </Section>
  );
}
