import { type ReactNode, useEffect, useRef, useState } from "react";
import * as Popover from "@radix-ui/react-popover";
import {
  ChevronRight,
  CircleAlert,
  Info,
  ListChecks,
  ShieldCheck,
  Target,
} from "lucide-react";
import { Badge, Button, type BadgeTone } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { deliverablesObject, type OutcomeBrief } from "../../lib/outcome-wire";
import type { Locale } from "../../lib/theme";
import type { OutcomeRecord } from "../../lib/types";
import { workStatuses } from "./goal-model";

type PopoverVisibility = "hidden" | "preview" | "locked";

function blockAutoFocus(ev: Event): void {
  ev.preventDefault();
}

/** Displays a source quote on hover/focus and locks it open on click until dismissed. */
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
  const [visibility, setVisibility] = useState<PopoverVisibility>("hidden");
  const hideDelayRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  const stopHideTimer = () => {
    if (hideDelayRef.current !== null) {
      clearTimeout(hideDelayRef.current);
      hideDelayRef.current = null;
    }
  };

  useEffect(() => () => stopHideTimer(), []);

  const revealPreview = () => {
    stopHideTimer();
    setVisibility((prev) => (prev === "hidden" ? "preview" : prev));
  };

  const schedulePreviewHide = () => {
    stopHideTimer();
    hideDelayRef.current = setTimeout(() => {
      hideDelayRef.current = null;
      setVisibility((prev) => (prev === "preview" ? "hidden" : prev));
    }, 150);
  };

  const dialogHost = buttonRef.current?.closest<HTMLElement>('[role="dialog"]');

  return (
    <Popover.Root
      open={visibility !== "hidden"}
      onOpenChange={(nextOpen) => {
        stopHideTimer();
        setVisibility(nextOpen ? "locked" : "hidden");
      }}
    >
      <Popover.Trigger asChild>
        <button
          ref={buttonRef}
          type="button"
          className="outcome-source-info"
          aria-label={translateVars(locale, "goSourceFor", { name })}
          onPointerEnter={revealPreview}
          onPointerLeave={schedulePreviewHide}
          onFocus={revealPreview}
          onBlur={schedulePreviewHide}
          onClick={(ev) => {
            ev.preventDefault();
            stopHideTimer();
            setVisibility((prev) => (prev === "locked" ? "hidden" : "locked"));
          }}
        >
          <Info size={13} aria-hidden="true" />
        </button>
      </Popover.Trigger>
      <Popover.Portal container={dialogHost}>
        <Popover.Content
          sideOffset={4}
          collisionBoundary={dialogHost}
          collisionPadding={16}
          align="start"
          side="top"
          className="outcome-source-popover"
          aria-label={translate(locale, "goOriginal")}
          data-outcome-source=""
          onPointerEnter={stopHideTimer}
          onPointerLeave={schedulePreviewHide}
          onOpenAutoFocus={blockAutoFocus}
          onCloseAutoFocus={blockAutoFocus}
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
  const [hasOpened, setHasOpened] = useState(false);

  return (
    <details
      className="outcome-brief-section"
      onToggle={(ev) => {
        if (ev.currentTarget.open && !hasOpened) {
          setHasOpened(true);
        }
      }}
    >
      <summary>
        <Icon size={15} aria-hidden="true" />
        <span className="outcome-brief-label">{title}</span>
        <span className="outcome-brief-preview">{preview}</span>
        <ChevronRight size={13} className="outcome-brief-chevron" aria-hidden="true" />
      </summary>
      {hasOpened && <div className="outcome-brief-body">{children}</div>}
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
  /** Sends raw user feedback directly to the bot to decide how to respond. */
  onRequestChanges: (text: string) => void;
  /** Blocks approval while the bot is still processing an earlier revision message. */
  waiting?: boolean;
  canMessage: boolean;
  unverified: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const hasFeedbackText = comment.trim().length > 0;
  const approveDisabled = busy || waiting || unverified;
  const feedbackDisabled = busy || !hasFeedbackText;

  const handleSendFeedback = () => {
    if (feedbackDisabled) return;
    onRequestChanges(comment);
  };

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
          onChange={(ev) => onComment(ev.target.value)}
        />
      </label>
      <div className="outcome-direct-buttons">
        <Button
          size="sm"
          variant="primary"
          disabled={approveDisabled}
          onClick={() => {
            if (!approveDisabled) onApprove();
          }}
        >
          {t(busy ? "goSubmitting" : "goApproveRun")}
        </Button>
        {canMessage && (
          <Button
            size="sm"
            // Allow queueing follow-up messages even while a turn is already running.
            disabled={feedbackDisabled}
            onClick={handleSendFeedback}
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

// The optional outcome brief adds readable context without overriding authoritative state.
export function useOutcomeBrief(api: WorkspaceApi, item: OutcomeRecord) {
  const id = item.id;
  const revision = item.raw?.revision;
  const revisionId = item.raw?.contractRevision?.id ?? null;
  const version = item.contractVersion;
  const cacheKey = JSON.stringify([id, revision, revisionId, version]);
  const [record, setRecord] = useState<{ key: string; brief?: OutcomeBrief }>();
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    if (!api.getOutcomeBrief) return;
    let mounted = true;
    setRecord(undefined);
    void api.getOutcomeBrief(id).then(
      (brief) => {
        if (!mounted) return;
        const matchesRevision =
          brief?.outcomeId === id &&
          !brief.summaryUnavailable &&
          Boolean(brief.sourceKey) &&
          (brief.outcomeRevision === undefined || brief.outcomeRevision === revision) &&
          (brief.revisionId === undefined
            ? brief.contractRevision === version
            : brief.revisionId === revisionId);
        setRecord(matchesRevision ? { key: cacheKey, brief } : { key: cacheKey });
      },
      () => {
        if (mounted) setRecord({ key: cacheKey });
      },
    );
    return () => {
      mounted = false;
    };
  }, [api, id, cacheKey, revisionId, revision, version, reloadTick]);

  const current = record?.key === cacheKey ? record : undefined;
  return {
    brief: current?.brief,
    loading: Boolean(api.getOutcomeBrief) && !current,
    error: Boolean(current) && !current?.brief,
    retry: () => setReloadTick((count) => count + 1),
  };
}

const BADGE_TONE_BY_KEY: Partial<Record<AppMessageKey, BadgeTone>> = {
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
        <Badge size="sm" tone={BADGE_TONE_BY_KEY[status]}>
          {translate(locale, status)}
        </Badge>
        {source && <OutcomeSourceInfo locale={locale} name={title} text={source} />}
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
  const tv = (key: AppMessageKey, count: number) => translateVars(locale, key, { count });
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

  if (Array.isArray(data.conflicts)) {
    for (const conflict of data.conflicts) {
      if (conflict?.severity === "blocking" && typeof conflict.message === "string") {
        conditions.push({
          title: t("goBlocking"),
          status: "unmet",
          explanation: conflict.message,
        });
      }
    }
  }

  const dependencies = new Set(tasks.flatMap((task) => task.prerequisites ?? []));
  for (const depTitle of dependencies) {
    const depTask = tasks.find((task) => task.title === depTitle);
    const wireItem = raw?.workItems?.find((w) => w.id === depTask?.id);
    const depSatisfied = wireItem
      ? wireItem.status === "completed" || wireItem.status === "accepted"
      : depTask?.status === "done";
    conditions.push({
      title: depTitle,
      status: !depTask ? "unknown" : depSatisfied ? "met" : "unmet",
    });
  }

  for (const check of brief?.prerequisites ?? []) {
    if (!conditions.some((c) => c.title === check.title)) {
      conditions.push({ ...check, status: "unknown" });
    }
  }

  const pending = conditions.filter((c) => c.status === "unmet").length;
  const unknown = conditions.filter((c) => c.status === "unknown").length;
  const risks = brief?.risks?.length
    ? brief.risks
    : Array.isArray(data.risks)
      ? data.risks
          .filter((risk): risk is string => typeof risk === "string" && Boolean(risk.trim()))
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
        <OutcomeSourceInfo locale={locale} name={t("goBackgroundSource")} text={source} />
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
          {conditions.map((c, idx) => (
            <li key={idx}>
              <BriefItemHeading
                title={c.title}
                status={
                  c.status === "met" ? "goMet" : c.status === "unmet" ? "goUnmet" : "goUnknown"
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
          preview={risks.length === 1 ? risks[0].title : tv("goRiskCount", risks.length)}
        >
          {risks.map((risk, idx) => (
            <p key={idx}>
              {risk.title} {risk.explanation}
              {risk.quote && (
                <OutcomeSourceInfo locale={locale} name={risk.title} text={risk.quote} />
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
              const wireRow = raw?.workItems?.find((r) => r.id === w.id);
              return (
                <li key={w.id}>
                  <BriefItemHeading
                    title={w.title}
                    status={workStatuses[wireRow?.displayState ?? w.status] ?? "goalWaiting"}
                    locale={locale}
                    source={[
                      w.instructions,
                      wireRow && `WorkItem ${wireRow.id}`,
                      `Revision ${item.contractVersion}`,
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
            {proposed.map((task, idx) => (
              <p key={idx}>
                {task.title} {task.explanation}
                <OutcomeSourceInfo locale={locale} name={task.title} text={task.quote} />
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
  const [expanded, setExpanded] = useState(initial);
  const [mountedOnce, setMountedOnce] = useState(initial);

  return (
    <details
      className="outcome-disclosure"
      open={expanded}
      onToggle={(ev) => {
        const isOpen = ev.currentTarget.open;
        setExpanded(isOpen);
        if (isOpen) setMountedOnce(true);
      }}
    >
      <summary>{title}</summary>
      {mountedOnce && children}
    </details>
  );
}
