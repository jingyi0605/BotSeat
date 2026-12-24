import type { OutcomeDecision, OutcomeRecord, OutcomeWorkItem } from "./types";

/** One contract revision as serialized by the server (`revision_json`). */
export interface OutcomeWireRevision {
  id: string;
  revision: number;
  goalStatement: string;
  status: string;
  planMode?: string;
  /** Object for owner/REST revisions (`boundaries`, `plan`, `changeSummary`, `conflicts`…);
   * planner-saved revisions store an array of deliverables instead. */
  deliverables?: unknown;
  createdAt?: string;
}

export interface OutcomeWire {
  id: string;
  kind: "standard" | "todo" | "note" | "scheduled_once" | "explore_idea" | "tracked";
  title: string;
  status: string;
  revision: number;
  botId?: string | null;
  currentContractRevision: number;
  /** Live human actions in the current revision. Older summaries omit this count. */
  actionableHumanCount?: number;
  revisionsCount?: number;
  planningActive?: boolean;
  planningFailed?: boolean;
  triageStatus?: string | null;
  description?: string | null;
  summary?: string | null;
  urgency?: string;
  tags?: string[];
  updatedAt?: string;
  acceptedAt?: string | null;
  dueAt?: string | null;
  scheduledAt?: string | null;
  parentOutcomeId?: string | null;
  attachments?: Array<{ sha256: string; fileName: string }>;
  contractRevision?: OutcomeWireRevision | null;
  /** Latest revision number while it awaits owner approval; `null` when none (list and detail). */
  pendingContractRevision?: number | null;
  /** Detail only: the awaiting proposal when it differs from the active `contractRevision`. */
  proposal?: (OutcomeWireRevision & { criteria?: OutcomeWire["criteria"] }) | null;
  /** Detail only: AI prereview turn bound to the active revision. */
  prereviewTurnId?: string | null;
  criteria?: Array<{ id: string; statement: string; required: boolean; verification_method?: string }>;
  reviews?: Array<{ criterion_id: string; result: string; sequence: number }>;
  outputs?: Array<{ id: string; work_item_id?: string | null; title?: string; content?: string; asset_sha256?: string }>;
  workItems?: Array<{
    id: string;
    contractRevisionId: string;
    title: string;
    status: string;
    displayState: string;
    executorType: string;
    botId?: string;
    scheduledAt?: string;
    dueAt?: string;
    progress?: number;
    instructions?: string;
    planKey?: string;
    dependsOn?: string[];
  }>;
  decisions?: Array<{
    id: string;
    status: string;
    problem_summary?: string;
    options: Array<{ optionId: string; label: string }>;
    resolution?: { optionId: string; customText?: string };
  }>;
  evidence?: Array<{
    id: string;
    criterion_id: string;
    source_type: string;
    content_summary?: string;
    credibility: string;
  }>;
}

export interface OutcomeBriefItem {
  title: string;
  explanation: string;
  quote: string;
}
export interface OutcomeBrief {
  outcomeId: string;
  contractRevision: number;
  sourceKey: string;
  outcomeRevision?: number;
  revisionId?: string | null;
  summaryUnavailable?: boolean;
  headline?: string;
  intent?: OutcomeBriefItem;
  background?: OutcomeBriefItem;
  prerequisites?: OutcomeBriefItem[];
  risks?: OutcomeBriefItem[];
  proposedTasks?: OutcomeBriefItem[];
}
export interface RevisionEntry {
  revision: number;
  status: string;
  created_at: string;
  deliverables?: { changeSummary?: string; baseRevisionId?: string; sourceDecisionId?: string };
  id: string;
}

export interface OutcomeThread {
  plannerTurns: Array<{
    id?: string;
    sequence?: number;
    purpose?: string;
    created_at?: string;
    status: string;
    payload: { summary?: string; text?: string; prompt?: string };
  }>;
  reviewerTurns: Array<{ id: string; purpose: string; payload: { contractRevisionId?: string } }>;
}

export type OutcomeCommand =
  | { path: "plan"; mode: "triage" | "contract_plan" | "advice" }
  | { path: "actions"; action: string; botId?: string }
  | { path: "thread/messages"; text: string }
  | { path: "convert"; targetKind: "standard" | "todo"; botId?: string }
  | {
      path: "reviews";
      results: Array<{
        criterionId: string;
        result: "PASS" | "FAIL";
        userConfirmed: boolean;
        evidenceIds?: string[];
        comment?: string;
      }>;
    }
  | { path: "reviews/adopt-prereview"; turnId: string }
  | { path: "reconcile" | "runs" }
  | { path: `work-items/${string}/schedule`; scheduledAt: string | null }
  | { path: `work-items/${string}/stop` };

const credibility = [
  "deterministic_check",
  "human_confirmed",
  "external_record",
  "agent_report",
  "ai_prereview",
];

interface PlanTaskWire {
  key: string;
  title: string;
  botId?: string | null;
  executorType?: string;
  instructions?: string | null;
  dependsOn?: string[];
  startAt?: string | null;
  dueAt?: string | null;
}

/** Map dependency plan keys to task titles within the same revision. */
function prerequisites(dependsOn: unknown, titles: Map<string, string>): string[] | undefined {
  if (!Array.isArray(dependsOn) || !dependsOn.length) return undefined;
  return dependsOn.map((key) => titles.get(String(key)) ?? String(key));
}

export function deliverablesObject(rev?: OutcomeWireRevision | null): Record<string, unknown> {
  const value = rev?.deliverables;
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/**
 * Short factual notices recorded on a proposal awaiting approval: the planner's change
 * summary and the contract conflicts detected by the server. Nothing is inferred.
 */
export function proposalNotices(rev?: OutcomeWireRevision | null): string[] {
  if (rev?.status !== "pending_approval") return [];
  const data = deliverablesObject(rev);
  const notes: string[] = [];
  if (typeof data.changeSummary === "string" && data.changeSummary.trim())
    notes.push(data.changeSummary.trim());
  // Explicit risk statements recorded on the revision, when the planner provided them.
  if (Array.isArray(data.risks))
    for (const risk of data.risks)
      if (typeof risk === "string" && risk.trim()) notes.push(risk.trim());
  if (Array.isArray(data.conflicts))
    for (const c of data.conflicts as Array<{ message?: unknown }>)
      if (typeof c?.message === "string" && c.message.trim()) notes.push(c.message.trim());
  return [...new Set(notes)];
}

/**
 * Resolve the revision the owner decides on: a newer proposal replaces the active revision
 * (whose reviews and evidence belong to the running version) so detail, criteria and the
 * approval target all refer to the same snapshot.
 */
function withProposal(raw: OutcomeWire): OutcomeWire {
  const proposal = raw.proposal;
  if (!proposal || proposal.id === raw.contractRevision?.id) return raw;
  const { criteria, ...revision } = proposal;
  return { ...raw, contractRevision: revision, criteria: criteria ?? [], reviews: [], evidence: [] };
}

/** A goal can need attention while some of its human tasks are still blocked. */
export function humanActionMode(item: OutcomeRecord, task: OutcomeWorkItem) {
  if (task.kind !== "human_action" || task.pendingReceiptId || task.status === "done")
    return;
  if (!item.raw) return "receipt";
  const work = item.raw.workItems?.find((w) => w.id === task.id);
  if (!work) return;
  // A legacy queued row is actionable only when the server has resolved it to ready.
  switch (work.displayState || work.status) {
    case "ready":
    case "pending":
    case "in_progress":
    case "paused":
      return "receipt";
    case "rejected":
      return "restart";
  }
}

/** Only a receipt that can be submitted or reviewed now belongs in Needs Me.
 * Rejected tasks can be restarted from execution progress. */
export function resolveHumanAttention(item: OutcomeRecord): OutcomeRecord {
  const raw = item.raw;
  if (
    raw?.kind !== "standard" ||
    raw.status !== "human_action_pending" ||
    item.status === "scheduled" ||
    raw.pendingContractRevision ||
    raw.contractRevision?.status === "pending_approval"
  ) return item;
  const ready = item.workItems.length
    ? item.workItems.some((w) => w.pendingReceiptId || humanActionMode(item, w) === "receipt")
    : raw.actionableHumanCount !== 0;
  const status = ready ? raw.status : "running";
  return status === item.status ? item : { ...item, status };
}

/** Never let a stale summary undo a readiness check for this same revision. */
export function reconcileHumanSummary(row: OutcomeRecord, detail: OutcomeRecord) {
  const raw = row.raw;
  if (
    raw?.kind !== "standard" || row.status !== "human_action_pending" ||
    raw.pendingContractRevision || raw.actionableHumanCount != null ||
    row.id !== detail.id || row.contractVersion !== detail.contractVersion ||
    raw.revision !== detail.raw?.revision || !detail.workItems.length ||
    !["running", "scheduled"].includes(detail.status)
  ) return row;
  return { ...row, status: detail.status, raw: { ...raw, scheduledAt: detail.raw.scheduledAt } };
}

export function outcomeRecord(input: OutcomeWire): OutcomeRecord {
  const raw = withProposal(input);
  const rev = raw.contractRevision;
  const wires = (raw.workItems ?? []).filter((w) => !rev || w.contractRevisionId === rev.id);
  let status = raw.status;
  let scheduledAt = raw.scheduledAt;
  if (
    raw.kind === "standard" &&
    !raw.pendingContractRevision &&
    (status === "running" || status === "human_action_pending")
  ) {
    const open = wires.filter((w) => !["completed", "accepted", "cancelled"].includes(w.status));
    const human = open.filter((w) => w.executorType === "human");
    // A summary carries the next start only when all remaining work is scheduled.
    if (!wires.length && status === "running" && scheduledAt) {
      status = "scheduled";
    } else if (
      open.length &&
      open.length === human.length &&
      human.every((w) => w.displayState === "scheduled" && w.scheduledAt)
    ) {
      scheduledAt = human.map((w) => w.scheduledAt!).sort((a, b) => Date.parse(a) - Date.parse(b))[0];
      status = "scheduled";
    }
  }
  const wireTitles = new Map(wires.flatMap((w) => (w.planKey ? [[w.planKey, w.title]] : [])));
  const work: OutcomeWorkItem[] = wires.map((w) => ({
    id: w.id,
    title: w.title,
    kind: w.executorType === "human" ? "human_action" : "bot",
    assignee: w.botId ?? "",
    status: ["completed", "accepted", "cancelled"].includes(w.status)
      ? "done"
      : w.status === "paused"
        ? "paused"
        : w.status === "running" || w.status === "in_progress"
          ? "in_progress"
          : "todo",
    scheduledAt: w.scheduledAt ?? undefined,
    dueAt: w.dueAt ?? undefined,
    instructions: w.instructions ?? undefined,
    prerequisites: prerequisites(w.dependsOn, wireTitles),
  }));
  // Owner-created proposals keep their task plan in the revision until approval
  // materializes work items; expose it so the plan can be reviewed before approving.
  const plan = deliverablesObject(rev).plan;
  if (!work.length && rev?.status === "pending_approval" && Array.isArray(plan)) {
    const tasks = (plan as PlanTaskWire[]).filter((task) => task?.key && task.title);
    const planTitles = new Map(tasks.map((task) => [task.key, task.title]));
    for (const task of tasks)
      work.push({
        id: "plan:" + task.key,
        title: task.title,
        kind: task.executorType === "human" ? "human_action" : "bot",
        assignee: task.botId ?? "",
        status: "todo",
        scheduledAt: task.startAt ?? undefined,
        dueAt: task.dueAt ?? undefined,
        instructions: task.instructions ?? undefined,
        prerequisites: prerequisites(task.dependsOn, planTitles),
      });
  }
  const day = raw.dueAt
    ? new Date(raw.dueAt.length === 10 ? raw.dueAt + "T00:00:00" : raw.dueAt)
    : null;
  return resolveHumanAttention({
    id: raw.id,
    title: raw.title,
    ownerBotName: "",
    raw: scheduledAt === raw.scheduledAt ? raw : { ...raw, scheduledAt },
    status,
    dueDate: day
      ? [
          day.getFullYear(),
          String(day.getMonth() + 1).padStart(2, "0"),
          String(day.getDate()).padStart(2, "0"),
        ].join("-")
      : "",
    autoAcceptEnabled: false,
    // List rows carry no revision object: the pending proposal number still identifies
    // the version awaiting approval so summaries can tell it apart from the running one.
    contractVersion: rev?.revision ?? Math.max(raw.pendingContractRevision ?? 0, raw.currentContractRevision),
    contractSummary: rev?.goalStatement ?? raw.description ?? raw.summary ?? "",
    // The planner conversation is loaded on demand.
    planningNotes: [],
    decisionNotices: proposalNotices(rev),
    prereviewTurnId: raw.prereviewTurnId ?? undefined,
    workItems: work,
    evidences: (raw.evidence ?? []).map((e) => ({
      id: e.id,
      title: e.source_type,
      summary: e.content_summary ?? "",
      fileSize: "",
      preApproved: false,
      level: (credibility.indexOf(e.credibility) + 1 || 5) as 1 | 2 | 3 | 4 | 5,
    })),
  });
}

/**
 * Proposal the caller saw: the pending revision number reported with the record (`null` when
 * none was pending). `undefined` only for rows from servers that do not report it.
 */
export function intendedRevision(item: OutcomeRecord): number | null | undefined {
  return item.raw ? item.raw.pendingContractRevision : item.contractVersion;
}

/** Whether `item` is a full detail snapshot (as opposed to a list row). */
export function isDetailSnapshot(item: OutcomeRecord): boolean {
  return !!item.raw && "revisionsCount" in item.raw;
}

/** The aggregate status can still describe the previous plan during a revision. */
export function isPlanning(item: OutcomeRecord): boolean {
  return item.raw?.planningActive === true || item.status === "planning";
}

/** An absent marker is allowed for legacy servers. An explicit null means no plan awaits approval. */
export function approvalTarget(item: OutcomeRecord): number | null {
  if (isPlanning(item)) return null;
  const raw = item.raw;
  if (!raw)
    return ["contract_review", "pending_approval"].includes(item.status) ? item.contractVersion : null;
  const rev = raw.contractRevision;
  if (rev?.status !== "pending_approval" || !rev.id) return null;
  if (raw.pendingContractRevision !== undefined && raw.pendingContractRevision !== rev.revision) return null;
  return rev.revision;
}

export interface InboxItem {
  outcomeId: string;
  decisionId?: string;
  contractRevision: number;
  problem: string;
  next: string;
  createdAt: string;
  requiresAction: boolean;
  category: string;
}

export function inboxDecision(row: InboxItem, item: OutcomeWire): OutcomeDecision | null {
  const decision = item.decisions?.find((d) => d.id === row.decisionId);
  if (!decision) return null;
  const options = decision.options ?? [];
  const selected = options.find((opt) => opt.optionId === decision.resolution?.optionId);
  return {
    id: decision.id,
    outcomeId: item.id,
    outcomeTitle: item.title,
    botName: "",
    question: decision.problem_summary || row.problem || row.next,
    options: options.map((o) => o.label),
    optionIds: options.map((o) => o.optionId),
    contractRevision: row.contractRevision,
    multiSelect: false,
    status: ["open", "presented"].includes(decision.status)
      ? "pending"
      : decision.status === "resolved"
        ? "resolved"
        : "withdrawn",
    selectedOptions: selected ? [selected.label] : undefined,
    note: decision.resolution?.customText,
    createdAt: row.createdAt,
  };
}
