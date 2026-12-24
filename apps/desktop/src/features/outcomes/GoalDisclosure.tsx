// Adapted from OutcomeGo's outcome-source-info, outcome-brief and contract-confirmation.
import { useEffect, useRef, useState, type ReactNode } from "react";
import * as Popover from "@radix-ui/react-popover";
import {
  ChevronRight,
  Info,
  Target,
  CircleAlert,
  ListChecks,
  ShieldCheck,
} from "lucide-react";
import type { WorkspaceApi } from "../../lib/api-client";
import type { OutcomeRecord } from "../../lib/types";
import { deliverablesObject, type OutcomeBrief } from "../../lib/outcome-wire";
import { workStatuses } from "./goal-model";
import { Badge, Button, type BadgeTone } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";

/** Hover previews; a deliberate click pins the source until Escape or outside dismissal. */
export function OutcomeSourceInfo({
  locale,
  text,
  name,
  children,
}: {
  locale: Locale;
  text?: string;
  name: string;
  children?: ReactNode;
}) {
  const [mode, setMode] = useState<"closed" | "hover" | "pinned">("closed");
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const trigger = useRef<HTMLButtonElement>(null);
  const cancel = () => clearTimeout(timer.current);
  useEffect(() => () => clearTimeout(timer.current), []);
  const leave = () => {
    cancel();
    timer.current = setTimeout(
      () => setMode((value) => (value === "hover" ? "closed" : value)),
      150,
    );
  };
  return (
    <Popover.Root
      open={mode !== "closed"}
      onOpenChange={(open) => {
        cancel();
        setMode(open ? "pinned" : "closed");
      }}
    >
      <Popover.Trigger asChild>
        <button
          ref={trigger}
          type="button"
          className="outcome-source-info"
          aria-label={translateVars(locale, "goSourceFor", { name })}
          onPointerEnter={() => {
            cancel();
            setMode((value) => (value === "closed" ? "hover" : value));
          }}
          onPointerLeave={leave}
          onFocus={() => {
            cancel();
            setMode((value) => (value === "closed" ? "hover" : value));
          }}
          onBlur={leave}
          onClick={(event) => {
            event.preventDefault();
            cancel();
            setMode((value) => (value === "pinned" ? "closed" : "pinned"));
          }}
        >
          <Info size={13} aria-hidden="true" />
        </button>
      </Popover.Trigger>
      <Popover.Portal
        container={trigger.current?.closest<HTMLElement>('[role="dialog"]')}
      >
        <Popover.Content
          sideOffset={4}
          collisionBoundary={trigger.current?.closest<HTMLElement>(
            '[role="dialog"]',
          )}
          collisionPadding={16}
          align="start"
          side="top"
          className="outcome-source-popover"
          aria-label={translate(locale, "goOriginal")}
          data-outcome-source=""
          onPointerEnter={cancel}
          onPointerLeave={leave}
          onOpenAutoFocus={(event) => event.preventDefault()}
          onCloseAutoFocus={(event) => event.preventDefault()}
        >
          <p className="outcome-source-heading">{name}</p>
          <div className="outcome-source-content">
            {children ?? <p className="go-full-text">{text}</p>}
          </div>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}

export function BriefSection({
  icon: Icon,
  title,
  preview,
  children,
}: {
  icon: typeof Target;
  title: string;
  preview: ReactNode;
  children: ReactNode;
}) {
  const [visited, setVisited] = useState(false);
  return (
    <details
      className="outcome-brief-section"
      onToggle={(event) => {
        if (event.currentTarget.open) setVisited(true);
      }}
    >
      <summary>
        <Icon size={15} aria-hidden="true" />
        <span className="outcome-brief-label">{title}</span>
        <span className="outcome-brief-preview">{preview}</span>
        <ChevronRight
          size={13}
          className="outcome-brief-chevron"
          aria-hidden="true"
        />
      </summary>
      {visited && <div className="outcome-brief-body">{children}</div>}
    </details>
  );
}

export function ContractConfirmation({
  locale,
  busy,
  comment,
  onComment,
  onApprove,
  onRequestChanges,
  waiting = false,
  canMessage,
  unverified,
}: {
  locale: Locale;
  busy: boolean;
  comment: string;
  onComment: (value: string) => void;
  onApprove: () => void;
  /** The owner's words go to the bot as written; what to do with them is the bot's call. */
  onRequestChanges: (text: string) => void;
  /** The bot is working on an earlier message: approving now could approve a plan about to change. */
  waiting?: boolean;
  canMessage: boolean;
  unverified: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  return (
    <section aria-label={t("goDecision")} className="outcome-approval">
      <label className="outcome-approval-comment">
        {t("goYourComments")}
        <textarea
          aria-label={t("goApprovalComments")}
          className="outcome-control"
          placeholder={t("goCommentsHint")}
          maxLength={400}
          rows={1}
          value={comment}
          disabled={busy}
          onChange={(event) => onComment(event.target.value)}
        />
      </label>
      <div className="outcome-direct-buttons">
        <Button
          size="sm"
          variant="primary"
          disabled={busy || waiting || unverified}
          onClick={() => {
            if (!busy && !waiting && !unverified) onApprove();
          }}
        >
          {t(busy ? "goSubmitting" : "goApproveRun")}
        </Button>
        {canMessage && (
          <Button
            size="sm"
            // Sending stays available while the bot works: a new message queues behind the running one.
            disabled={busy || !comment.trim()}
            onClick={() => {
              if (busy || !comment.trim()) return;
              onRequestChanges(comment);
            }}
          >
            {t("goSendBot")}
          </Button>
        )}
      </div>
      {waiting && (
        <p role="status" className="outcome-approval-status">
          {t("goRevising")}
        </p>
      )}
    </section>
  );
}

// As in OutcomeGo, the optional brief supplies context only, never decision authority.
export function useOutcomeBrief(api: WorkspaceApi, item: OutcomeRecord) {
  const id = item.id;
  const revision = item.raw?.revision;
  const revisionId = item.raw?.contractRevision?.id ?? null;
  const version = item.contractVersion;
  const key = JSON.stringify([id, revision, revisionId, version]);
  const [state, setState] = useState<{ key: string; brief?: OutcomeBrief }>();
  const [attempt, retry] = useState(0);
  useEffect(() => {
    if (!api.getOutcomeBrief) return;
    let current = true;
    setState(undefined);
    void api.getOutcomeBrief(id).then(
      (brief) => {
        if (!current) return;
        const valid =
          brief?.outcomeId === id &&
          !brief.summaryUnavailable &&
          brief.sourceKey &&
          (brief.outcomeRevision === undefined ||
            brief.outcomeRevision === revision) &&
          (brief.revisionId === undefined
            ? brief.contractRevision === version
            : brief.revisionId === revisionId);
        setState(valid ? { key, brief } : { key });
      },
      () => {
        if (current) setState({ key });
      },
    );
    return () => {
      current = false;
    };
  }, [api, id, key, revisionId, revision, version, attempt]);
  const snapshot = state?.key === key ? state : undefined;
  return {
    brief: snapshot?.brief,
    loading: !!api.getOutcomeBrief && !snapshot,
    error: !!snapshot && !snapshot.brief,
    retry: () => retry((n) => n + 1),
  };
}

const statusTones: Partial<Record<AppMessageKey, BadgeTone>> = {
  goMet: "success",
  goUnmet: "warning",
  goalComplete: "success",
  goalWork: "info",
  goalPendingReview: "warning",
  goalError: "danger",
  goalFail: "danger",
};

function BriefItemHeading({
  title,
  status,
  source,
  locale,
}: {
  title: string;
  status: AppMessageKey;
  source?: string;
  locale: Locale;
}) {
  return (
    <div className="outcome-item-heading">
      <strong>{title}</strong>
      <span className="outcome-item-state">
        <Badge size="sm" tone={statusTones[status]}>
          {translate(locale, status)}
        </Badge>
        {source && (
          <OutcomeSourceInfo locale={locale} name={title} text={source} />
        )}
      </span>
    </div>
  );
}

export function BriefFacts({
  item,
  locale,
  overview,
}: {
  item: OutcomeRecord;
  locale: Locale;
  overview: ReturnType<typeof useOutcomeBrief>;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, count: number) =>
    translateVars(locale, key, { count });
  const { brief } = overview;
  const raw = item.raw;
  const revision = raw?.contractRevision;
  const data = deliverablesObject(revision);
  const tasks = item.workItems;
  const source = raw?.description || item.title;
  const approved = revision?.status === "approved";
  const conditions: {
    title: string;
    status: "met" | "unmet" | "unknown";
    explanation?: string;
    quote?: string;
  }[] = [];
  conditions.push({
    title: t("goPlanApproval"),
    status: approved ? "met" : "unmet",
    explanation: t(approved ? "goApproved" : "goReviewFirst"),
  });
  if (Array.isArray(data.conflicts))
    for (const conflict of data.conflicts) {
      if (
        conflict?.severity === "blocking" &&
        typeof conflict.message === "string"
      )
        conditions.push({
          title: t("goBlocking"),
          status: "unmet",
          explanation: conflict.message,
        });
    }
  const dependencies = new Set(
    tasks.flatMap((task) => task.prerequisites ?? []),
  );
  for (const title of dependencies) {
    const dependency = tasks.find((task) => task.title === title);
    const record = raw?.workItems?.find((w) => w.id === dependency?.id);
    conditions.push({
      title,
      status: !dependency
        ? "unknown"
        : (
              record
                ? ["completed", "accepted"].includes(record.status)
                : dependency.status === "done"
            )
          ? "met"
          : "unmet",
    });
  }
  for (const check of brief?.prerequisites ?? [])
    if (!conditions.some((c) => c.title === check.title))
      conditions.push({ ...check, status: "unknown" });
  const pending = conditions.filter((c) => c.status === "unmet").length;
  const unknown = conditions.filter((c) => c.status === "unknown").length;
  const risks = brief?.risks?.length
    ? brief.risks
    : Array.isArray(data.risks)
      ? data.risks
          .filter(
            (risk): risk is string => typeof risk === "string" && !!risk.trim(),
          )
          .map((title) => ({ title, explanation: "", quote: "" }))
      : [];
  const proposed = brief?.proposedTasks ?? [];
  const completed = tasks.filter(
    (w) =>
      w.status === "done" &&
      !raw?.workItems?.some((r) => r.id === w.id && r.status === "cancelled"),
  ).length;
  const running = tasks.filter((w) => w.status === "in_progress").length;
  return (
    <div className="outcome-brief-facts">
      <BriefSection
        icon={Target}
        title={t("goBackground")}
        preview={
          brief?.background?.title ||
          (brief?.headline !== item.title && brief?.headline) ||
          t(overview.loading ? "goPreparingBrief" : "goBriefUnavailable")
        }
      >
        {brief?.background?.explanation ?? t("goOriginalAvailable")}
        <OutcomeSourceInfo
          locale={locale}
          name={t("goBackgroundSource")}
          text={source}
        />
      </BriefSection>
      <BriefSection
        icon={ShieldCheck}
        title={t("goPrerequisites")}
        preview={[
          pending ? tv("goPendingCount", pending) : t("goPlanApproved"),
          unknown
            ? tv("goUnknownCount", unknown)
            : !pending && !dependencies.size
              ? t("goNoChecks")
              : null,
        ]
          .filter(Boolean)
          .join(" · ")}
      >
        <ul className="outcome-brief-list">
          {conditions.map((c, i) => (
            <li key={i}>
              <BriefItemHeading
                title={c.title}
                status={
                  c.status === "met"
                    ? "goMet"
                    : c.status === "unmet"
                      ? "goUnmet"
                      : "goUnknown"
                }
                source={c.quote}
                locale={locale}
              />
              {c.explanation && <p>{c.explanation}</p>}
            </li>
          ))}
        </ul>
        {!brief && <p>{t("goUnverifiedChecks")}</p>}
      </BriefSection>
      {risks.length > 0 && (
        <BriefSection
          icon={CircleAlert}
          title={t("goRisks")}
          preview={
            risks.length === 1
              ? risks[0].title
              : tv("goRiskCount", risks.length)
          }
        >
          {risks.map((risk, i) => (
            <p key={i}>
              {risk.title} {risk.explanation}
              {risk.quote && (
                <OutcomeSourceInfo
                  locale={locale}
                  name={risk.title}
                  text={risk.quote}
                />
              )}
            </p>
          ))}
        </BriefSection>
      )}
      <BriefSection
        icon={ListChecks}
        title={t("goTasks")}
        preview={[
          !tasks.length && proposed.length
            ? tv("goSuggestedCount", proposed.length)
            : tv("goTasksCount", tasks.length),
          tv("goDoneCount", completed),
          tv("goRunningCount", running),
        ].join(" · ")}
      >
        {tasks.length ? (
          <ol className="outcome-brief-list">
            {tasks.map((w) => {
              const record = raw?.workItems?.find((r) => r.id === w.id);
              return (
                <li key={w.id}>
                  <BriefItemHeading
                    title={w.title}
                    status={
                      workStatuses[record?.displayState ?? w.status] ??
                      "goalWaiting"
                    }
                    locale={locale}
                    source={[
                      w.instructions,
                      record && "WorkItem " + record.id,
                      "Revision " + item.contractVersion,
                    ]
                      .filter(Boolean)
                      .join("\n")}
                  />
                </li>
              );
            })}
          </ol>
        ) : proposed.length ? (
          <>
            <p>{t("goSuggestedOnly")}</p>
            {proposed.map((task, i) => (
              <p key={i}>
                {task.title} {task.explanation}
                <OutcomeSourceInfo
                  locale={locale}
                  name={task.title}
                  text={task.quote}
                />
              </p>
            ))}
          </>
        ) : (
          t("goNoTasks")
        )}
      </BriefSection>
      {overview.error && (
        <div role="status" className="go-inline-error">
          {t("goBriefUnavailable")}{" "}
          <Button size="xs" variant="ghost" onClick={overview.retry}>
            {t("goRetryBrief")}
          </Button>
        </div>
      )}
    </div>
  );
}

export function Disclosure({
  title,
  initial = false,
  children,
}: {
  title: string;
  initial?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(initial);
  const [visited, setVisited] = useState(initial);
  return (
    <details
      className="outcome-disclosure"
      open={open}
      onToggle={(event) => {
        setOpen(event.currentTarget.open);
        if (event.currentTarget.open) setVisited(true);
      }}
    >
      <summary>{title}</summary>
      {visited && children}
    </details>
  );
}
