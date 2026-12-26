import type { AppMessageKey } from "../../i18n";
import { isPlanning, type OutcomeWire } from "../../lib/outcome-wire";
import type { OutcomeRecord } from "../../lib/types";
import type { Locale } from "../../lib/theme";

const statuses: Record<string, AppMessageKey> = {
  planning: "outcomesStatusPlanning",
  draft: "goalDraft",
  pending_approval: "goalApproval",
  contract_review: "outcomesStatusContractReview",
  approved: "goalReady",
  executing: "outcomesStatusExecuting",
  running: "goalWork",
  decision_pending: "goalDecisionPending",
  human_action_pending: "goalNeedsMe",
  pending_acceptance: "outcomesStatusPendingAcceptance",
  review_pending: "goalPendingReview",
  paused: "goalPaused",
  failed: "goalError",
  accepted: "goalComplete",
  cancelled: "goalCancelled",
  rework: "outcomesStatusRework",
  open: "goTodo",
  completed: "goalComplete",
  suggested: "goalSuggest",
  waiting: "goalWaiting",
  scheduled: "goalScheduled",
  preparing: "goalLater",
  archived: "goalArchived",
  active: "goalNotes",
  exploring: "goalIdeas",
};
export const recordStatuses: Record<string, AppMessageKey> = {
  ...statuses,
  accepted: "goAccepted",
  open: "goOpen",
  active: "goActive",
  exploring: "goExploring",
};
export const workStatuses: Record<string, AppMessageKey> = {
  queued: "goalLater",
  pending: "goalLater",
  ready: "goalReady",
  todo: "goalTodos",
  running: "goalWork",
  in_progress: "goalWork",
  submitted: "goalPendingReview",
  review_pending: "goalPendingReview",
  paused: "goalPaused",
  failed: "goalError",
  rejected: "goalFail",
  cancelled: "goalCancelled",
  completed: "goalComplete",
  accepted: "goalComplete",
  done: "goalComplete",
  scheduled: "goalScheduled",
  waiting_dependency: "goalWaiting",
};

export { humanActionMode } from "../../lib/outcome-wire";

export const kinds = {
  standard: "goGoals",
  tracked: "goalTracked",
  scheduled_once: "goalScheduled",
  todo: "goalTodos",
  note: "goalNotes",
  explore_idea: "goalIdeas",
} as const;
/** Sub-views of the "Goals" section, in display order. */
export const goalSubTabs = ["goalOverview", "goalRecords", "goalNeedsMe"] as const;
/** Top-level sections, matching the mobile workspace: Goals, Calendar, Notes, Library. */
export const sections = ["goGoals", "goalCalendar", "goNotesTab", "goLibraryTab"] as const;
export type GoalSection = (typeof sections)[number];
export { isPlanning };
export { approvalTarget } from "../../lib/outcome-wire";
/** Shared by list grouping, labels and the detail stage. A newer proposal counts even while
 * the previously approved revision keeps running (aggregate status stays `running`). */
export function needsApproval(item: OutcomeRecord) {
  if (["cancelled", "accepted", "archived"].includes(item.status)) return false;
  if ((item.raw?.pendingContractRevision ?? 0) > 0) return true;
  return item.raw?.contractRevision
    ? item.raw.contractRevision.status === "pending_approval"
    : ["contract_review", "pending_approval"].includes(item.status);
}
/** Approved revision whose work is still running while a newer proposal awaits approval. */
export function runningRevision(item: OutcomeRecord): number | null {
  const active = item.raw?.currentContractRevision ?? 0;
  return needsApproval(item) &&
    active > 0 &&
    active < item.contractVersion &&
    ["running", "executing", "approved", "rework"].includes(item.status)
    ? active
    : null;
}
export function status(item: OutcomeRecord): AppMessageKey {
  if (item.raw?.kind === "tracked" && item.status === "active") return "goalTracked";
  if (isPlanning(item) && (item.status === "draft" || needsApproval(item)))
    return "outcomesStatusPlanning";
  // Progress statuses defer to the pending approval; owner-action statuses keep their label.
  if (
    needsApproval(item) &&
    ["running", "executing", "approved", "rework", "draft"].includes(item.status)
  )
    return "goalApproval";
  if (item.raw?.kind === "note" && item.status === "active") {
    if (item.raw.triageStatus === "pending") return "goalPending";
    if (item.raw.triageStatus === "failed") return "goalFailed";
    if (item.raw.triageStatus === "split") return "goalSplit";
  }
  return statuses[item.status] ?? "goalWaiting";
}

export type GoalTab = (typeof goalSubTabs)[number] | "goalCalendar" | "notes" | "library";
export type RecordScope = "goalAll" | "goAllGoals" | "goAccepted" | "goalWork";
export const isGoal = (o: OutcomeRecord) =>
  !o.raw || ["standard", "tracked", "scheduled_once"].includes(o.raw.kind);
export const finished = (o: OutcomeRecord) =>
  ["cancelled", "accepted", "archived", "completed", "done"].includes(o.status);
export const when = (o: OutcomeRecord) =>
  o.raw?.kind === "todo" ? o.dueDate : o.raw?.scheduledAt || o.raw?.dueAt || o.dueDate;
export function localDate(value: string) {
  return new Date(value.length === 10 ? value + "T00:00:00" : value);
}
export function dateKey(date: Date) {
  return [
    date.getFullYear(),
    String(date.getMonth() + 1).padStart(2, "0"),
    String(date.getDate()).padStart(2, "0"),
  ].join("-");
}
export function shift(date: Date, days: number) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days);
}
export function timestamp(o: OutcomeRecord) {
  const value = when(o);
  if (!value) return Infinity;
  const date = localDate(value);
  if (value.length === 10) date.setHours(23, 59, 59, 999);
  return date.getTime();
}
export const late = (o: OutcomeRecord, now: Date) =>
  !finished(o) && !!when(o) && timestamp(o) < now.getTime();
function needsAction(o: OutcomeRecord, now: Date) {
  if (
    needsApproval(o) ||
    [
      "review_pending",
      "pending_acceptance",
      "decision_pending",
      "human_action_pending",
      "suggested",
      "failed",
      "paused",
    ].includes(o.status) ||
    o.raw?.triageStatus === "failed" ||
    o.raw?.planningFailed
  )
    return true;
  return o.raw?.kind === "todo" && !!o.dueDate && o.dueDate <= dateKey(now);
}

export function groupGoals(rows: OutcomeRecord[], now: Date) {
  const groups: { goalNeedsMe: OutcomeRecord[]; goalWork: OutcomeRecord[] } = {
    goalNeedsMe: [],
    goalWork: [],
  };
  for (const item of rows) {
    if (finished(item)) continue;
    if (needsAction(item, now)) {
      groups.goalNeedsMe.push(item);
    } else if (
      ["planning", "approved", "running", "executing", "exploring", "preparing", "rework"].includes(
        item.status,
      ) ||
      (item.raw?.kind === "tracked" && item.status === "active")
    ) {
      groups.goalWork.push(item);
    }
  }
  const priority = (o: OutcomeRecord) => (late(o, now) ? 0 : o.raw?.urgency === "high" ? 1 : 2);
  groups.goalNeedsMe.sort((a, b) => priority(a) - priority(b) || timestamp(a) - timestamp(b));
  return groups;
}
export function displayDate(value: string, locale: Locale) {
  const date = localDate(value);
  return date.toLocaleString(locale, {
    dateStyle: "medium",
    timeStyle: value.length === 10 ? undefined : "short",
    hour12: false,
  });
}

/** Match the server's latest verdict and independent evidence rules. */
export function criterionReview(raw: OutcomeWire, criterion: NonNullable<OutcomeWire["criteria"]>[number]) {
  const { id } = criterion;
  const result = raw.reviews?.filter((r) => r.criterion_id === id)
    .sort((a, b) => b.sequence - a.sequence)[0]?.result;
  const evidenceIds = (raw.evidence ?? []).filter((e) =>
    e.criterion_id === id &&
    ["human_confirmed", "deterministic_check", "external_record"].includes(e.credibility),
  ).map((e) => e.id);
  const missingEvidence = criterion.required && criterion.verification_method === "deterministic_check"
    && !evidenceIds.length && result !== "WAIVED_BY_APPROVED_CHANGE";
  return { result, evidenceIds, missingEvidence };
}
