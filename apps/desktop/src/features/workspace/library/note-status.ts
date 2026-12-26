import type { AppMessageKey } from "../../../i18n";
import { recordStatuses, workStatuses } from "../../outcomes/goal-model";

/** Visual tone of a status pill; drives the tinted background, text and dot. */
export type NoteStatusTone = "open" | "active" | "attention" | "done" | "danger" | "muted";

const TONES: Record<string, NoteStatusTone> = {
  open: "open",
  draft: "open",
  planning: "open",
  suggested: "open",
  scheduled: "open",
  preparing: "open",
  queued: "open",
  pending: "open",
  ready: "open",
  todo: "open",
  exploring: "open",
  approved: "active",
  executing: "active",
  running: "active",
  in_progress: "active",
  active: "active",
  waiting: "attention",
  waiting_dependency: "attention",
  paused: "attention",
  rework: "attention",
  pending_approval: "attention",
  contract_review: "attention",
  decision_pending: "attention",
  human_action_pending: "attention",
  pending_acceptance: "attention",
  review_pending: "attention",
  submitted: "attention",
  completed: "done",
  accepted: "done",
  done: "done",
  failed: "danger",
  rejected: "danger",
  cancelled: "muted",
  archived: "muted",
};

/** Map a raw outcome wire status (e.g. `open`) to a localized label key and a semantic tone. */
export function noteLinkStatus(status: string): { labelKey: AppMessageKey; tone: NoteStatusTone } {
  const key = status.trim().toLowerCase();
  return {
    labelKey: recordStatuses[key] ?? workStatuses[key] ?? "goalWaiting",
    tone: TONES[key] ?? "open",
  };
}
