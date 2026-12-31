// ---------------------------------------------------------------------------
// Project Space Primary-Bot Cross-Instance Group Chat (Hub Spec 014 / Spec 024)
// ---------------------------------------------------------------------------

export type ProjectSeatStatus =
  | "PENDING_AUTHORIZATION"
  | "AUTHORIZED"
  | "REVOKED"
  | "REMOVED"
  | (string & {});

export type ProjectParticipation = "member" | "discoverable";

export interface ProjectSeatView {
  seatId: string;
  projectId: string;
  instanceId: string;
  ownerMemberId: string;
  ownerDisplayName: string | null;
  primaryBotId: string | null;
  ownershipEpoch: number | null;
  botDisplayName: string | null;
  mentionHandle: string | null;
  status: ProjectSeatStatus;
  authorizedAt: string | null;
  authorizedBy: string | null;
  revokedAt: string | null;
  instanceHealth: string | null;
  /** Optional online indicator returned by extended `/seats` endpoint (`instanceOnline`). */
  online?: boolean | null;
  /** Optional serialized JSON `{"icon":...,"color":...}` avatar reference from Hub `/seats`. */
  botAvatarRef?: string | null;
  botIcon?: string | null;
  botColor?: string | null;
  createdAt: string | null;
  updatedAt: string | null;
}

export interface ProjectSummaryView {
  projectId: string;
  enterpriseId: string;
  name: string;
  description: string | null;
  status: "ACTIVE" | "ARCHIVED" | (string & {});
  visibilityScope: string | null;
  chatChannelId: string | null;
  localChannelId: string | null;
  participation: ProjectParticipation;
  myRole: string | null;
  mySeats: ProjectSeatView[];
  pendingTaskCount: number;
  seatCount: number;
  authorizedSeatCount: number;
  unreadCount: number;
  lastSyncedSequence: number;
  pairRoundLimit: number | null;
  seatTextLimit: number | null;
  historyBackfillLimit: number | null;
  updatedAt: string | null;
}

export interface ProjectParticipantView {
  memberId: string;
  displayName: string;
  projectRole: string | null;
}

export interface ProjectSeatsResult {
  projectId: string;
  seats: ProjectSeatView[];
  participants: ProjectParticipantView[];
}

export type ProjectSenderKind = "HUMAN" | "PRIMARY_BOT" | "SYSTEM";

export type ProjectMessageType =
  | "text"
  | "task_card"
  | "delivery_card"
  | "decision_request"
  | "system";

export type ProjectMentionTarget =
  | {
      kind: "seat";
      seatId: string;
      handle?: string | null;
      displayName?: string | null;
    }
  | {
      kind: "member";
      memberId: string;
      displayName?: string | null;
    };

export interface ProjectCardRefView {
  delegationId: string | null;
  deliveryId: string | null;
  deliveryVersion: number | null;
  reworkRound: number | null;
  referencedMessageIds: string[];
}

export interface PairRoundView {
  current: number;
  limit: number;
  final: boolean;
}

export interface ProjectMessageView {
  messageId: string;
  projectId: string;
  channelId: string | null;
  sequence: number;
  senderKind: ProjectSenderKind;
  senderMemberId: string;
  senderSeatId: string | null;
  senderInstanceId: string | null;
  senderBotId: string | null;
  senderDisplay: string;
  ownerDisplay: string | null;
  messageType: ProjectMessageType;
  content: string;
  mentions: ProjectMentionTarget[];
  cardRef: ProjectCardRefView | null;
  cardStatus: string | null;
  pairRound: PairRoundView | null;
  clientRequestId: string | null;
  metadata: Record<string, unknown> | null;
  createdAt: string;
}

export interface ProjectMessagesResult {
  projectId: string;
  channelId: string | null;
  localChannelId: string | null;
  afterSequence: number;
  latestSequence: number;
  messages: ProjectMessageView[];
}

export type ProjectDeliverableReviewDecision = "accept" | "rework" | "reject";

export interface ReviewProjectDeliverableInput {
  decision: ProjectDeliverableReviewDecision;
  comment?: string;
  expectedLockVersion?: number;
}

// ---------------------------------------------------------------------------
// Project Space Knowledge Base & Schedules (Hub Spec 015 / Spec 024.1)
// ---------------------------------------------------------------------------

export type ProjectKnowledgeSourceKind = "UPLOAD" | "DELIVERY" | (string & {});

export interface ProjectKnowledgeUploaderView {
  memberId: string;
  displayName: string;
}

export interface ProjectKnowledgeStorageView {
  name: string | null;
  configured: boolean;
}

export interface ProjectKnowledgeItemView {
  itemId: string;
  projectId: string;
  fileName: string;
  mimeType: string;
  sizeBytes: number;
  sha256: string;
  uploadedBy: ProjectKnowledgeUploaderView | null;
  sourceKind: ProjectKnowledgeSourceKind;
  sourceDeliveryId: string | null;
  canDelete: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface ProjectKnowledgeListResult {
  items: ProjectKnowledgeItemView[];
  nextCursor: string | null;
  storage: ProjectKnowledgeStorageView;
}

export interface ProjectKnowledgeTextContent {
  itemId: string;
  fileName: string;
  mimeType: string;
  sizeBytes: number;
  content: string;
  truncated: boolean;
}

export type ProjectScheduleKind = "cron" | "interval";

export type ProjectScheduleStatus = "enabled" | "disabled" | "paused" | (string & {});

export type ProjectScheduleRunStatus =
  | "succeeded"
  | "failed"
  | "skipped_unauthorized"
  | "skipped_paused"
  | (string & {});

export interface ProjectScheduleView {
  scheduleId: string;
  projectId: string;
  seatId: string;
  routineRef: string;
  botDisplayName: string | null;
  ownerMemberId: string;
  ownerDisplayName: string | null;
  ownedByMe: boolean;
  name: string;
  promptSummary: string;
  scheduleKind: ProjectScheduleKind;
  cronExpression: string | null;
  intervalSeconds: number | null;
  timezone: string | null;
  status: ProjectScheduleStatus;
  nextRunAt: string | null;
  lastRunAt: string | null;
  lastRunStatus: ProjectScheduleRunStatus | null;
  updatedAt: string;
  /** False when local routine changes have not yet synced to Hub (own schedules only). */
  hubSynced: boolean;
  /** True when a local deletion failed Hub sync and is queued for retry. */
  pendingDelete?: boolean;
}

export interface ProjectScheduleDetailView {
  schedule: ProjectScheduleView | null;
  routineId: string;
  name: string;
  prompt: string;
  scheduleKind: ProjectScheduleKind;
  cronExpressions: string[];
  intervalSeconds: number | null;
  timezone: string | null;
  enabled: boolean;
  ownedByMe: boolean;
  hubSynced: boolean;
  executions: import("../../lib/types").RoutineExecutionView[];
}

export interface ProjectScheduleMutationInput {
  name: string;
  prompt: string;
  scheduleKind: ProjectScheduleKind;
  cronExpressions?: string[];
  intervalSeconds?: number | null;
  timezone?: string | null;
  enabled?: boolean;
}
