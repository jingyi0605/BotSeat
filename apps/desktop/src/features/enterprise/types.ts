/**
 * Normalized view types for the enterprise collaboration center (Spec 011.1).
 * The server serializes record-style rows in `snake_case` and Hub passthrough bodies in `camelCase`;
 * `client.ts` converts both into these `camelCase` views.
 */

export type DelegationDirection = "inbound" | "outbound";

export type DelegationStatus =
  | "pending_acceptance"
  | "accepted"
  | "in_progress"
  | "delivered"
  | "rework_requested"
  | "verified_accepted"
  | "rejected"
  | "cancelled"
  | "paused_policy"
  | "revoked_aborted"
  | (string & {});

export interface ScopeView {
  projectId: string | null;
  allowedResources: string[];
  maxForwardDepth: number;
}

export interface OriginChainView {
  originInitiatorUserId: string;
  originOutcomeRef: string;
  hopCount: number;
  visitedUserIds: string[];
  scope: ScopeView;
}

export interface EvidenceRefView {
  evidenceId: string;
  title: string;
  summary: string;
  sourceType: string;
  contentHash?: string | null;
}

export interface PendingVerificationView {
  itemId: string;
  summary: string;
  externalSystem?: string | null;
}

export interface DeliveryView {
  summaryText: string;
  progressMilestone: string | null;
  evidence: EvidenceRefView[];
  gaps: string[];
  pending: PendingVerificationView[];
  needsVerification: boolean;
  evidenceRestricted: boolean;
}

export interface DelegationView {
  id: string;
  hubDelegationId: string;
  direction: DelegationDirection;
  status: DelegationStatus;
  senderUserId: string;
  recipientUserId: string;
  acceptanceLockVersion: number;
  title: string;
  instructions: string;
  riskLevel: string;
  originChain: OriginChainView | null;
  originInitiatorUserId: string;
  parentDelegationId: string | null;
  executorBotId: string | null;
  decisionReason: string | null;
  narrowedScope: ScopeView | null;
  progress: DeliveryView | null;
  delivery: DeliveryView | null;
  acceptanceFeedback: string | null;
  autoAcceptedRuleId: string | null;
  note: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface DirectoryMember {
  userId: string;
  displayName: string;
  memberType: string;
  delegatable: boolean;
  title: string | null;
}

export interface ChannelView {
  id: string;
  hubChannelId: string;
  name: string;
  projectId: string | null;
  memberRole: string;
  canPost: boolean;
  revoked: boolean;
  afterSequence: number;
}

export interface ChannelMessageView {
  id: string;
  sequence: number;
  content: string;
  senderUserId: string | null;
  createdAt: string | null;
}

export interface AutoAcceptRuleView {
  id: string;
  name: string;
  allowedSenderUserIds: string[];
  allowedProjectIds: string[];
  executorBotId: string | null;
  enabled: boolean;
  expiresAt: string | null;
  matchCount: number;
  lastMatchedAt: string | null;
}

export type TemplateKindValue = "bot_role" | "outcome_workflow";

export interface TemplateCatalogItem {
  id: string;
  name: string;
  kind: TemplateKindValue | string;
  version: string;
  versions: string[];
  description: string;
  instructions: string;
  requiredPlugins: string[];
}

export interface TemplatePermissions {
  canSubmit: boolean;
  canInstantiate: boolean;
}

export interface PreflightResult {
  allowed: boolean;
  passed: boolean;
  reason: string | null;
  policyVersion: string | null;
}

export interface KnowledgeMountInput {
  fileId: string;
  mountPath: string;
}

export interface AssetView {
  id: string;
  kind: string;
  botId: string | null;
  entityType: string | null;
  entityId: string | null;
  assetKey: string;
  assetVersion: string;
  policyStatus: string;
  contentSha256: string | null;
  localRelPath: string | null;
  name: string | null;
  slug: string | null;
  metadata: Record<string, unknown>;
  updatedAt: string;
}

export interface SanitizationBlocker {
  path: string;
  rule: string;
  message: string;
}

export interface ExportPreview {
  clean: boolean;
  strippedFields: string[];
  blockers: SanitizationBlocker[];
  digest: string;
  sanitizedPayload: unknown;
}

export interface SubmissionView {
  id: string;
  title: string;
  kind: string;
  status: string;
  digest: string | null;
  note: string | null;
  createdAt: string | null;
}

export interface SkillCatalogItem {
  id: string;
  name: string;
  description: string;
  version: string;
}

export interface SkillsCatalog {
  catalog: SkillCatalogItem[];
  installed: AssetView[];
}

export interface PolicySyncResult {
  appliedCount: number;
  pausedAssets: number;
  revokedPluginConnections: number;
  policyState: string;
}

export type HandoverStage = "staged" | "activated" | "cancelled" | "rolled_back" | (string & {});

export interface HandoverView {
  handoverId: string;
  botId: string;
  botName: string | null;
  status: HandoverStage;
  triggerType: string;
  sourceOwnerUserId: string;
  sourceEpoch: number;
  targetEpoch: number;
  botLifecycle: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface HandoverManifestView {
  outcomeRef: string;
  summaryText: string;
  evidence: EvidenceRefView[];
  gaps: string[];
  pending: PendingVerificationView[];
  openDelegationIds: string[];
}

export interface DeliveryInput {
  summaryText: string;
  progressMilestone?: string;
  authorizedEvidenceRefs?: EvidenceRefView[];
  uncoveredGaps?: string[];
  needsVerification?: boolean;
}

export interface CreateDelegationInput {
  recipientUserId: string;
  recipientMemberType?: string;
  title: string;
  instructions: string;
  riskLevel: "low" | "medium" | "high";
  scopeCeiling?: { projectId?: string; allowedResources: string[]; maxForwardDepth: number };
  idempotencyKey: string;
}

export type DecisionKind = "accept" | "narrow_accept" | "reject" | "cancel";

export interface DecisionInput {
  decision: DecisionKind;
  narrowedScope?: { projectId?: string; allowedResources: string[]; maxForwardDepth: number };
  executorBotId?: string;
  reason?: string;
}

export interface ForwardInput {
  nextRecipientUserId: string;
  requestedScope: { projectId?: string; allowedResources: string[]; maxForwardDepth: number };
  note?: string;
}

export interface RuleInput {
  name: string;
  allowedSenderUserIds: string[];
  allowedProjectIds: string[];
  executorBotId?: string;
  enabled: boolean;
  expiresAt?: string;
}

export interface ImportBotInput {
  version: string;
  name?: string;
  knowledgeMounts?: KnowledgeMountInput[];
}

export interface InstantiateOutcomeInput {
  version: string;
  approvalConfirmed: boolean;
  projectId: string;
  executionEnvironmentId: string;
  roleSlotMappings: Record<string, string>;
  authorizedPlugins: string[];
  title?: string;
  knowledgeMounts?: KnowledgeMountInput[];
}

export interface PreflightInput {
  version: string;
  kind: TemplateKindValue;
  projectId?: string;
  executionEnvironmentId?: string;
  authorizedPlugins?: string[];
}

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
