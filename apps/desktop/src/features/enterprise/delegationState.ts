import type { DelegationStatus } from "./types";

// Hub's saturating u32 counter cannot exceed this wire value.
export function hasForwardLimit(depth: number | undefined) {
  return depth != null && depth !== 0xffff_ffff;
}

export function canReportProgress(status: DelegationStatus) {
  return status === "accepted" || status === "in_progress" || status === "rework_requested";
}

export function isOpenDelegation(status: DelegationStatus) {
  return status === "pending_acceptance" || canReportProgress(status) || status === "delivered";
}
