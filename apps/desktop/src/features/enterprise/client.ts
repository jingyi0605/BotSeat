import {
  BotSeatApiError,
  CLIENT_CAPABILITIES_HEADER,
  CLIENT_TYPE_HEADER,
  DESKTOP_CLIENT_CAPABILITIES,
  resolveDesktopOrWebClientType,
  type WorkspaceApi,
} from "../../lib/api-client";
import type { PluginSkillSummary, RoutineExecutionView } from "../../lib/types";
import type {
  AssetView,
  AutoAcceptRuleView,
  ChannelMessageView,
  ChannelView,
  CreateDelegationInput,
  DecisionInput,
  DelegationDirection,
  DelegationView,
  DeliveryInput,
  DeliveryView,
  DirectoryMember,
  EnterpriseAssetCatalogItem,
  EvidenceRefView,
  ExportPreview,
  ForwardInput,
  HandoverManifestView,
  HandoverView,
  ImportBotInput,
  InstantiateOutcomeInput,
  OriginChainView,
  PairRoundView,
  PendingVerificationView,
  PolicySyncResult,
  PreflightInput,
  PreflightResult,
  ProjectCardRefView,
  ProjectKnowledgeItemView,
  ProjectKnowledgeListResult,
  ProjectKnowledgeStorageView,
  ProjectKnowledgeTextContent,
  ProjectKnowledgeUploaderView,
  ProjectMentionTarget,
  ProjectMessageType,
  ProjectMessageView,
  ProjectMessagesResult,
  ProjectParticipantView,
  ProjectParticipation,
  ProjectScheduleDetailView,
  ProjectScheduleKind,
  ProjectScheduleMutationInput,
  ProjectScheduleRunStatus,
  ProjectScheduleStatus,
  ProjectScheduleView,
  ProjectSeatView,
  ProjectSeatsResult,
  ProjectSenderKind,
  ProjectSummaryView,
  ReviewProjectDeliverableInput,
  RuleInput,
  SanitizationBlocker,
  ScopeView,
  SkillCatalogItem,
  SkillsCatalog,
  SubmissionView,
  TemplateCatalogItem,
  TemplatePermissions,
} from "./types";

// ---------------------------------------------------------------------------
// Tolerant readers (server rows are snake_case, Hub passthrough is camelCase)
// ---------------------------------------------------------------------------

type Rec = Record<string, unknown>;

const rec = (v: unknown): Rec => (v && typeof v === "object" && !Array.isArray(v) ? (v as Rec) : {});
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const str = (v: unknown, fallback = ""): string =>
  typeof v === "string" ? v : typeof v === "number" ? String(v) : fallback;
const optStr = (v: unknown): string | null => (typeof v === "string" && v.trim() ? v : null);
const num = (v: unknown, fallback = 0): number => {
  const n = typeof v === "number" ? v : typeof v === "string" ? Number(v) : NaN;
  return Number.isFinite(n) ? n : fallback;
};
const bool = (v: unknown, fallback = false): boolean => (typeof v === "boolean" ? v : fallback);
const strList = (v: unknown): string[] =>
  arr(v).filter((x): x is string => typeof x === "string" && x.length > 0);
/** First defined value among the given keys (camelCase first, snake_case second). */
const pick = (o: Rec, ...keys: string[]): unknown => {
  for (const k of keys) if (o[k] !== undefined && o[k] !== null) return o[k];
  return undefined;
};
/** First array found under any of the keys, or the value itself when it is already an array. */
const listFrom = (raw: unknown, ...keys: string[]): unknown[] => {
  if (Array.isArray(raw)) return raw;
  const o = rec(raw);
  for (const k of keys) if (Array.isArray(o[k])) return o[k] as unknown[];
  return [];
};

export function normalizeScope(raw: unknown): ScopeView {
  const o = rec(raw);
  return {
    projectId: optStr(pick(o, "projectId", "project_id")),
    allowedResources: strList(pick(o, "allowedResources", "allowed_resources")),
    maxForwardDepth: num(pick(o, "maxForwardDepth", "max_forward_depth"), 3),
  };
}

export function normalizeOriginChain(raw: unknown): OriginChainView | null {
  const o = rec(raw);
  if (!Object.keys(o).length) return null;
  const initiator = str(pick(o, "originInitiatorUserId", "origin_initiator_user_id"));
  if (!initiator && o.originScopeCeiling === undefined) return null;
  return {
    originInitiatorUserId: initiator,
    originOutcomeRef: str(pick(o, "originOutcomeRef", "origin_outcome_ref")),
    hopCount: num(pick(o, "hopCount", "hop_count")),
    visitedUserIds: strList(pick(o, "visitedUserIds", "visited_user_ids")),
    scope: normalizeScope(pick(o, "originScopeCeiling", "origin_scope_ceiling")),
  };
}

function normalizeEvidence(raw: unknown): EvidenceRefView {
  const o = rec(raw);
  return {
    evidenceId: str(pick(o, "evidenceId", "evidence_id")),
    title: str(o.title),
    summary: str(o.summary),
    sourceType: str(pick(o, "sourceType", "source_type")),
    contentHash: optStr(pick(o, "contentHash", "content_hash")),
  };
}

function normalizePending(raw: unknown): PendingVerificationView {
  const o = rec(raw);
  return {
    itemId: str(pick(o, "itemId", "item_id")),
    summary: str(o.summary),
    externalSystem: optStr(pick(o, "externalSystem", "external_system")),
  };
}

export function normalizeDelivery(raw: unknown): DeliveryView | null {
  const o = rec(raw);
  if (!Object.keys(o).length) return null;
  return {
    summaryText: str(pick(o, "summaryText", "summary_text")),
    progressMilestone: optStr(pick(o, "progressMilestone", "progress_milestone")),
    evidence: arr(pick(o, "authorizedEvidenceRefs", "authorized_evidence_refs")).map(normalizeEvidence),
    gaps: strList(pick(o, "uncoveredGaps", "uncovered_gaps")),
    pending: arr(pick(o, "pendingVerificationItems", "pending_verification_items")).map(
      normalizePending,
    ),
    needsVerification: bool(pick(o, "needsVerification", "needs_verification")),
    evidenceRestricted: bool(pick(o, "evidenceRestricted", "evidence_restricted")),
  };
}

export function normalizeDelegation(raw: unknown): DelegationView {
  const o = rec(raw);
  const payload = rec(o.payload);
  // Inbound rows keep the Hub event under `payload.raw`; outbound rows keep the fields on `payload`.
  const hub = rec(payload.raw);
  const direction: DelegationDirection = str(o.direction) === "inbound" ? "inbound" : "outbound";
  const narrowed = payload.narrowedScope ? normalizeScope(payload.narrowedScope) : null;
  return {
    id: str(o.id),
    hubDelegationId: str(pick(o, "hubDelegationId", "hub_delegation_id")),
    direction,
    status: str(o.status, "pending_acceptance"),
    senderUserId: str(pick(o, "senderUserId", "sender_user_id")),
    recipientUserId: str(pick(o, "recipientUserId", "recipient_user_id")),
    acceptanceLockVersion: num(pick(o, "acceptanceLockVersion", "acceptance_lock_version"), 1),
    title: str(payload.title ?? hub.title ?? hub.purpose ?? payload.note),
    instructions: str(payload.instructions ?? hub.instructions ?? hub.expectedDeliverable),
    riskLevel: str(payload.riskLevel ?? hub.riskLevel, "medium"),
    originChain: normalizeOriginChain(pick(o, "originScopeCeiling", "origin_scope_ceiling")),
    originInitiatorUserId: str(pick(o, "originInitiatorUserId", "origin_initiator_user_id")),
    parentDelegationId: optStr(pick(o, "parentDelegationId", "parent_delegation_id")),
    executorBotId: optStr(payload.executorBotId),
    executorTaskId: optStr(payload.executorTaskId),
    decisionReason: optStr(payload.decisionReason ?? payload.reason ?? payload.revocationReason),
    narrowedScope: narrowed,
    progress: normalizeDelivery(payload.latestProgress),
    delivery: normalizeDelivery(payload.delivery),
    acceptanceFeedback: optStr(payload.acceptanceFeedback ?? payload.feedback ?? payload.reworkReason),
    autoAcceptedRuleId: optStr(payload.autoAcceptedRuleId),
    note: optStr(payload.note),
    createdAt: str(pick(o, "createdAt", "created_at")),
    updatedAt: str(pick(o, "updatedAt", "updated_at")),
  };
}

export function directoryPosition(department: unknown, jobTitle: unknown): string {
  return [optStr(department)?.trim(), optStr(jobTitle)?.trim()].filter(Boolean).join(" / ");
}

export function normalizeDirectoryMember(raw: unknown): DirectoryMember {
  const o = rec(raw);
  const memberType = str(pick(o, "memberType", "role"), "member").toLowerCase();
  const explicit = pick(o, "delegatable");
  return {
    userId: str(pick(o, "userId", "memberId", "id")),
    displayName: str(pick(o, "displayName", "name", "username", "userId", "memberId")),
    memberType,
    instanceStatus: o.instanceStatus === "online" || o.instanceStatus === "working" ? o.instanceStatus : "offline",
    // Guests can never receive delegations, whatever Hub says.
    delegatable: memberType !== "guest" && (typeof explicit === "boolean" ? explicit : true),
    title: directoryPosition(o.department, optStr(o.jobTitle) ?? o.title) || null,
  };
}

export function normalizeChannel(raw: unknown): ChannelView {
  const o = rec(raw);
  const permissions = rec(o.permissions);
  const revoked = bool(permissions.revoked) || bool(o.revoked);
  const hubId = str(pick(o, "hubChannelId", "hub_channel_id", "id"));
  return {
    id: str(o.id, hubId),
    hubChannelId: hubId,
    name: str(o.name, hubId),
    projectId: optStr(pick(o, "projectId", "project_id")),
    memberRole: str(pick(o, "memberRole", "member_role"), "member"),
    canPost: !revoked && permissions.canPost !== false && str(pick(o, "memberRole", "member_role")) !== "viewer",
    revoked,
    afterSequence: num(pick(o, "afterSequence", "after_sequence")),
  };
}

export function normalizeChannelMessage(raw: unknown, index: number): ChannelMessageView {
  const o = rec(raw);
  return {
    id: str(pick(o, "id", "messageId", "hubMessageId"), `msg-${index}`),
    sequence: num(o.sequence, index),
    content: str(pick(o, "content", "text", "body")),
    senderUserId: optStr(pick(o, "senderUserId", "sender_user_id", "authorUserId", "userId")),
    createdAt: optStr(pick(o, "createdAt", "created_at")),
  };
}

export function normalizeRule(raw: unknown): AutoAcceptRuleView {
  const o = rec(raw);
  return {
    id: str(o.id),
    name: str(o.name),
    allowedSenderUserIds: strList(pick(o, "allowedSenderUserIds", "allowed_sender_user_ids")),
    allowedProjectIds: strList(pick(o, "allowedProjectIds", "allowed_project_ids")),
    executorBotId: optStr(pick(o, "executorBotId", "executor_bot_id")),
    enabled: bool(o.enabled, true),
    expiresAt: optStr(pick(o, "expiresAt", "expires_at")),
    matchCount: num(pick(o, "matchCount", "match_count")),
    lastMatchedAt: optStr(pick(o, "lastMatchedAt", "last_matched_at")),
  };
}

export function normalizeAsset(raw: unknown): AssetView {
  const o = rec(raw);
  const metadata = rec(o.metadata);
  return {
    id: str(o.id),
    kind: str(pick(o, "assetKind", "asset_kind")),
    botId: optStr(pick(o, "botId", "bot_id")),
    entityType: optStr(pick(o, "entityType", "entity_type")),
    entityId: optStr(pick(o, "entityId", "entity_id")),
    assetKey: str(pick(o, "assetKey", "asset_key")),
    assetVersion: str(pick(o, "assetVersion", "asset_version")),
    policyStatus: str(pick(o, "policyStatus", "policy_status"), "active"),
    contentSha256: optStr(pick(o, "contentSha256", "content_sha256")),
    localRelPath: optStr(pick(o, "localRelPath", "local_rel_path")),
    name: optStr(metadata.name),
    slug: optStr(metadata.slug),
    metadata,
    updatedAt: str(pick(o, "updatedAt", "updated_at")),
  };
}

function versionName(v: unknown): string {
  if (typeof v === "string") return v;
  const o = rec(v);
  return str(pick(o, "version", "name", "id"));
}

export function normalizeCatalogItem(raw: unknown): TemplateCatalogItem {
  const o = rec(raw);
  const payload = rec(o.payload);
  const layer = rec(o.professionalCapabilityLayer);
  const versions = arr(o.versions).map(versionName).filter(Boolean);
  const version = str(pick(o, "version", "latestVersion", "currentVersion"), versions[versions.length - 1] ?? "1.0.0");
  const rawSkills = arr(layer.skills ?? payload.skills ?? o.skills);
  const skills = rawSkills
    .map((s) => {
      const r = rec(s);
      const name = str(r.name);
      if (!name) return null;
      return {
        slug: optStr(r.slug) ?? undefined,
        name,
        description: optStr(r.description) ?? undefined,
        body: optStr(r.body ?? r.content) ?? undefined,
      };
    })
    .filter((x): x is NonNullable<typeof x> => x !== null);
  const rawNodes = arr(layer.workflowNodes ?? payload.workflowNodes ?? payload.tasks ?? o.workflowNodes);
  const workflowNodes = rawNodes
    .map((n, idx) => {
      const r = rec(n);
      const id = str(pick(r, "id", "planKey"), `step-${idx + 1}`);
      const title = str(pick(r, "title", "name"), id);
      return {
        id,
        title,
        roleRef: optStr(pick(r, "roleRef", "roleSlot")),
        dependsOn: strList(r.dependsOn),
        requiresApproval: bool(r.requiresApproval, false),
      };
    });
  const knowledgeFiles = arr(o.knowledgeFiles)
    .map((f) => {
      const r = rec(f);
      const fileId = str(pick(r, "fileId", "id"));
      if (!fileId) return null;
      const orig = str(pick(r, "originalFilename", "fileName"), fileId);
      return {
        fileId,
        originalFilename: orig,
        normalizedFilename: str(pick(r, "normalizedFilename", "fileName"), orig),
        normalizedFormat: str(pick(r, "normalizedFormat"), "md"),
        sizeBytes: typeof r.sizeBytes === "number" ? r.sizeBytes : undefined,
      };
    })
    .filter((x): x is NonNullable<typeof x> => x !== null);
  const instructions = str(
    o.instructions ?? layer.systemInstructions ?? layer.instructions ?? payload.systemInstructions ?? payload.instructions,
  );
  return {
    id: str(pick(o, "id", "templateId")),
    name: str(pick(o, "name", "title"), str(pick(o, "id", "templateId"))),
    kind: str(pick(o, "kind", "type", "templateKind"), "bot_role"),
    version,
    versions: versions.length ? versions : [version],
    description: str(pick(o, "description", "summary")),
    instructions,
    requiredPlugins: strList(o.requiredPlugins ?? payload.requiredPlugins),
    status: optStr(o.status) ?? undefined,
    revokedReason: optStr(pick(o, "revokedReason", "revoked_reason")),
    hasNewerVersion: bool(pick(o, "hasNewerVersion", "has_newer_version"), false),
    capabilityHints: strList(o.capabilityHints ?? payload.capabilityHints),
    skills,
    workflowNodes,
    knowledgeFiles,
  };
}

export function normalizeSubmission(raw: unknown): SubmissionView {
  const o = rec(raw);
  return {
    id: str(pick(o, "id", "submissionId")),
    title: str(pick(o, "title", "name"), str(pick(o, "id", "submissionId"))),
    kind: str(pick(o, "kind", "type")),
    status: str(o.status, "submitted"),
    digest: optStr(o.digest),
    note: optStr(pick(o, "reviewNote", "review_note", "note")),
    createdAt: optStr(pick(o, "createdAt", "created_at", "submittedAt")),
  };
}

function normalizeSkillItem(raw: unknown): SkillCatalogItem {
  const o = rec(raw);
  return {
    id: str(pick(o, "id", "assetId", "asset_id", "assetKey")),
    name: str(pick(o, "name", "title"), str(pick(o, "id", "assetId"))),
    description: str(pick(o, "description", "summary")),
    version: str(pick(o, "version", "latestVersion", "assetVersion")),
  };
}

export function normalizeBlocker(raw: unknown): SanitizationBlocker {
  const o = rec(raw);
  return { path: str(o.path), rule: str(o.rule), message: str(o.message) };
}

export function normalizeHandover(raw: unknown): HandoverView {
  const o = rec(raw);
  return {
    handoverId: str(pick(o, "handoverId", "handover_id")),
    botId: str(pick(o, "botId", "bot_id")),
    botName: optStr(pick(o, "botName", "bot_name")),
    status: str(o.status),
    triggerType: str(pick(o, "triggerType", "trigger_type")),
    sourceOwnerUserId: str(pick(o, "sourceOwnerUserId", "source_owner_user_id")),
    sourceEpoch: num(pick(o, "sourceEpoch", "source_epoch")),
    targetEpoch: num(pick(o, "targetEpoch", "target_epoch")),
    botLifecycle: optStr(pick(o, "botLifecycle", "bot_lifecycle")),
    createdAt: str(pick(o, "createdAt", "created_at")),
    updatedAt: str(pick(o, "updatedAt", "updated_at")),
  };
}

export function normalizeManifest(raw: unknown): HandoverManifestView {
  const o = rec(raw);
  return {
    outcomeRef: str(pick(o, "outcomeRef", "outcome_ref")),
    summaryText: str(pick(o, "summaryText", "summary_text")),
    evidence: arr(pick(o, "authorizedEvidenceRefs", "authorized_evidence_refs")).map(normalizeEvidence),
    gaps: strList(pick(o, "uncoveredGaps", "uncovered_gaps")),
    pending: arr(pick(o, "pendingVerificationItems", "pending_verification_items")).map(
      normalizePending,
    ),
    openDelegationIds: strList(pick(o, "openDelegationIds", "open_delegation_ids")),
  };
}

function parseBotAvatarRef(raw: string | null): { icon: string | null; color: string | null } {
  if (!raw) return { icon: null, color: null };
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      const obj = parsed as Record<string, unknown>;
      const rawIcon = optStr(obj.icon);
      const icon =
        rawIcon && !/^(?:https?:\/\/|data:|blob:|\/)/i.test(rawIcon) ? rawIcon : null;
      const color = optStr(obj.color);
      return { icon, color };
    }
  } catch {
    /* ignore malformed botAvatarRef */
  }
  return { icon: null, color: null };
}

export function normalizeProjectSeat(raw: unknown): ProjectSeatView {
  const o = rec(raw);
  const rawStatus = str(pick(o, "status"), "PENDING_AUTHORIZATION").trim().toUpperCase();
  const rawOnline = pick(o, "instanceOnline", "instance_online", "online", "isOnline", "is_online");
  const botAvatarRef = optStr(pick(o, "botAvatarRef", "bot_avatar_ref"));
  const parsedAvatar = parseBotAvatarRef(botAvatarRef);
  const rawIcon = optStr(pick(o, "botIcon", "bot_icon", "icon"));
  const safeDirectIcon =
    rawIcon && !/^(?:https?:\/\/|data:|blob:|\/)/i.test(rawIcon) ? rawIcon : null;
  return {
    seatId: str(pick(o, "seatId", "seat_id", "id")),
    projectId: str(pick(o, "projectId", "project_id")),
    instanceId: str(pick(o, "instanceId", "instance_id")),
    ownerMemberId: str(pick(o, "ownerMemberId", "owner_member_id")),
    ownerDisplayName: optStr(pick(o, "ownerDisplayName", "owner_display_name")),
    primaryBotId: optStr(pick(o, "primaryBotId", "primary_bot_id")),
    ownershipEpoch:
      pick(o, "ownershipEpoch", "ownership_epoch") !== undefined
        ? num(pick(o, "ownershipEpoch", "ownership_epoch"))
        : null,
    botDisplayName: optStr(pick(o, "botDisplayName", "bot_display_name")),
    mentionHandle: optStr(pick(o, "mentionHandle", "mention_handle")),
    status: rawStatus || "PENDING_AUTHORIZATION",
    authorizedAt: optStr(pick(o, "authorizedAt", "authorized_at")),
    authorizedBy: optStr(pick(o, "authorizedBy", "authorized_by")),
    revokedAt: optStr(pick(o, "revokedAt", "revoked_at")),
    instanceHealth: optStr(pick(o, "instanceHealth", "instance_health")),
    online: typeof rawOnline === "boolean" ? rawOnline : null,
    botAvatarRef,
    botIcon: parsedAvatar.icon ?? safeDirectIcon,
    botColor: parsedAvatar.color ?? optStr(pick(o, "botColor", "bot_color", "color")),
    createdAt: optStr(pick(o, "createdAt", "created_at")),
    updatedAt: optStr(pick(o, "updatedAt", "updated_at")),
  };
}

export function normalizeProjectSummary(raw: unknown): ProjectSummaryView {
  const o = rec(raw);
  const rawPart = str(pick(o, "participation"), "member").trim().toLowerCase();
  const participation: ProjectParticipation = rawPart === "discoverable" ? "discoverable" : "member";
  const rawStatus = str(pick(o, "status"), "ACTIVE").trim().toUpperCase();
  return {
    projectId: str(pick(o, "projectId", "project_id", "id")),
    enterpriseId: str(pick(o, "enterpriseId", "enterprise_id")),
    name: str(pick(o, "name"), str(pick(o, "projectId", "project_id", "id"))),
    description: optStr(pick(o, "description")),
    status: rawStatus || "ACTIVE",
    visibilityScope: optStr(pick(o, "visibilityScope", "visibility_scope")),
    chatChannelId: optStr(pick(o, "chatChannelId", "chat_channel_id")),
    localChannelId: optStr(pick(o, "localChannelId", "local_channel_id")),
    participation,
    myRole: optStr(pick(o, "myRole", "my_role")),
    mySeats: arr(pick(o, "mySeats", "my_seats")).map(normalizeProjectSeat),
    pendingTaskCount: num(pick(o, "pendingTaskCount", "pending_task_count"), 0),
    seatCount: num(pick(o, "seatCount", "seat_count"), 0),
    authorizedSeatCount: num(pick(o, "authorizedSeatCount", "authorized_seat_count"), 0),
    unreadCount: num(pick(o, "unreadCount", "unread_count"), 0),
    lastSyncedSequence: num(pick(o, "lastSyncedSequence", "last_synced_sequence"), 0),
    pairRoundLimit:
      pick(o, "pairRoundLimit", "pair_round_limit") !== undefined
        ? num(pick(o, "pairRoundLimit", "pair_round_limit"))
        : null,
    seatTextLimit:
      pick(o, "seatTextLimit", "seat_text_limit") !== undefined
        ? num(pick(o, "seatTextLimit", "seat_text_limit"))
        : null,
    historyBackfillLimit:
      pick(o, "historyBackfillLimit", "history_backfill_limit") !== undefined
        ? num(pick(o, "historyBackfillLimit", "history_backfill_limit"))
        : null,
    updatedAt: optStr(pick(o, "updatedAt", "updated_at")),
  };
}

export function normalizeProjectParticipant(raw: unknown): ProjectParticipantView | null {
  const o = rec(raw);
  const memberId = str(pick(o, "memberId", "member_id", "userId", "user_id", "id"));
  if (!memberId) return null;
  const role = optStr(pick(o, "projectRole", "project_role", "role", "memberRole"));
  // Guests never appear in project chat or mention pickers.
  if (role && role.trim().toUpperCase() === "GUEST") return null;
  return {
    memberId,
    displayName: str(pick(o, "displayName", "display_name", "name"), memberId),
    projectRole: role,
  };
}

export function normalizeProjectMention(raw: unknown): ProjectMentionTarget | null {
  const o = rec(raw);
  const kind = str(o.kind).trim().toLowerCase();
  if (kind === "seat") {
    const seatId = str(pick(o, "seatId", "seat_id"));
    if (!seatId) return null;
    return {
      kind: "seat",
      seatId,
      handle: optStr(o.handle),
      displayName: optStr(pick(o, "displayName", "display_name")),
    };
  }
  if (kind === "member") {
    const memberId = str(pick(o, "memberId", "member_id"));
    if (!memberId) return null;
    return {
      kind: "member",
      memberId,
      displayName: optStr(pick(o, "displayName", "display_name")),
    };
  }
  return null;
}

function normalizeProjectCardRef(raw: unknown): ProjectCardRefView | null {
  const o = rec(raw);
  if (!Object.keys(o).length) return null;
  return {
    delegationId: optStr(pick(o, "delegationId", "delegation_id")),
    deliveryId: optStr(pick(o, "deliveryId", "delivery_id")),
    deliveryVersion:
      pick(o, "deliveryVersion", "delivery_version") !== undefined
        ? num(pick(o, "deliveryVersion", "delivery_version"))
        : null,
    reworkRound:
      pick(o, "reworkRound", "rework_round") !== undefined
        ? num(pick(o, "reworkRound", "rework_round"))
        : null,
    referencedMessageIds: strList(pick(o, "referencedMessageIds", "referenced_message_ids")),
  };
}

function normalizePairRound(raw: unknown): PairRoundView | null {
  const o = rec(raw);
  if (!Object.keys(o).length) return null;
  return {
    current: num(o.current, 0),
    limit: num(o.limit, 5),
    final: bool(pick(o, "final", "isFinal", "is_final"), false),
  };
}

export function normalizeProjectMessage(raw: unknown, index = 0): ProjectMessageView {
  const o = rec(raw);
  const rawSender = str(pick(o, "senderKind", "sender_kind"), "HUMAN").trim().toUpperCase();
  const senderKind: ProjectSenderKind =
    rawSender === "PRIMARY_BOT" ? "PRIMARY_BOT" : rawSender === "SYSTEM" ? "SYSTEM" : "HUMAN";
  const rawType = str(pick(o, "messageType", "message_type"), "text").trim().toLowerCase();
  const messageType: ProjectMessageType =
    rawType === "task_card" ||
    rawType === "delivery_card" ||
    rawType === "decision_request" ||
    rawType === "system"
      ? rawType
      : "text";
  const metadataRaw = o.metadata;
  const metadata =
    metadataRaw && typeof metadataRaw === "object" && !Array.isArray(metadataRaw)
      ? (metadataRaw as Record<string, unknown>)
      : null;
  const cardStatus =
    optStr(pick(o, "cardStatus", "card_status")) ??
    (metadata ? optStr(pick(metadata, "status", "cardStatus", "card_status")) : null);
  return {
    messageId: str(pick(o, "messageId", "message_id", "id"), `pmsg-${index}`),
    projectId: str(pick(o, "projectId", "project_id")),
    channelId: optStr(pick(o, "channelId", "channel_id")),
    sequence: num(o.sequence, index),
    senderKind,
    senderMemberId: str(pick(o, "senderMemberId", "sender_member_id")),
    senderSeatId: optStr(pick(o, "senderSeatId", "sender_seat_id")),
    senderInstanceId: optStr(pick(o, "senderInstanceId", "sender_instance_id")),
    senderBotId: optStr(pick(o, "senderBotId", "sender_bot_id")),
    senderDisplay: str(pick(o, "senderDisplay", "sender_display"), "—"),
    ownerDisplay: optStr(pick(o, "ownerDisplay", "owner_display")),
    messageType,
    content: str(o.content),
    mentions: arr(o.mentions)
      .map(normalizeProjectMention)
      .filter((m): m is ProjectMentionTarget => m !== null),
    cardRef: normalizeProjectCardRef(pick(o, "cardRef", "card_ref")),
    cardStatus,
    pairRound: normalizePairRound(pick(o, "pairRound", "pair_round")),
    clientRequestId: optStr(pick(o, "clientRequestId", "client_request_id")),
    metadata,
    createdAt: str(pick(o, "createdAt", "created_at")),
  };
}

/** True when a project summary represents a participating non-guest project chat. */
export function isParticipatingProjectChat(project: ProjectSummaryView): boolean {
  if (project.participation !== "member") return false;
  if (project.myRole && project.myRole.trim().toUpperCase() === "GUEST") return false;
  return Boolean(project.projectId);
}

function normalizeKnowledgeUploader(raw: unknown): ProjectKnowledgeUploaderView | null {
  const o = rec(raw);
  const memberId = str(pick(o, "memberId", "member_id", "userId", "id"));
  const displayName = str(pick(o, "displayName", "display_name", "name"), memberId);
  if (!memberId && !displayName) return null;
  return { memberId, displayName };
}

function normalizeKnowledgeStorage(raw: unknown): ProjectKnowledgeStorageView {
  const o = rec(raw);
  return {
    name: optStr(o.name),
    configured: bool(o.configured, false),
  };
}

export function normalizeProjectKnowledgeItem(raw: unknown): ProjectKnowledgeItemView {
  const o = rec(raw);
  const rawSource = str(pick(o, "sourceKind", "source_kind"), "UPLOAD").trim().toUpperCase();
  return {
    itemId: str(pick(o, "itemId", "item_id", "id")),
    projectId: str(pick(o, "projectId", "project_id")),
    fileName: str(pick(o, "fileName", "file_name", "name"), "untitled"),
    mimeType: str(pick(o, "mimeType", "mime_type"), "application/octet-stream"),
    sizeBytes: num(pick(o, "sizeBytes", "size_bytes"), 0),
    sha256: str(o.sha256),
    uploadedBy: normalizeKnowledgeUploader(pick(o, "uploadedBy", "uploaded_by")),
    sourceKind: rawSource === "DELIVERY" ? "DELIVERY" : "UPLOAD",
    sourceDeliveryId: optStr(pick(o, "sourceDeliveryId", "source_delivery_id")),
    canDelete: bool(pick(o, "canDelete", "can_delete"), false),
    createdAt: str(pick(o, "createdAt", "created_at")),
    updatedAt: str(pick(o, "updatedAt", "updated_at")),
  };
}

export function normalizeProjectSchedule(raw: unknown): ProjectScheduleView {
  const o = rec(raw);
  const rawKind = str(pick(o, "scheduleKind", "schedule_kind"), "cron").trim().toLowerCase();
  const scheduleKind: ProjectScheduleKind = rawKind === "interval" ? "interval" : "cron";
  const rawStatus = str(o.status, "enabled").trim().toLowerCase();
  const status: ProjectScheduleStatus =
    rawStatus === "paused" || rawStatus === "disabled" || rawStatus === "enabled"
      ? rawStatus
      : "enabled";
  const rawRunStatus = optStr(pick(o, "lastRunStatus", "last_run_status"));
  const lastRunStatus: ProjectScheduleRunStatus | null = rawRunStatus
    ? (rawRunStatus.toLowerCase() as ProjectScheduleRunStatus)
    : null;
  const rawInterval = pick(o, "intervalSeconds", "interval_seconds");
  const rawHubSynced = pick(o, "hubSynced", "hub_synced");
  return {
    scheduleId: str(pick(o, "scheduleId", "schedule_id", "routineRef", "routine_ref", "id")),
    projectId: str(pick(o, "projectId", "project_id")),
    seatId: str(pick(o, "seatId", "seat_id")),
    routineRef: str(pick(o, "routineRef", "routine_ref", "routineId", "routine_id", "scheduleId", "id")),
    botDisplayName: optStr(pick(o, "botDisplayName", "bot_display_name")),
    ownerMemberId: str(pick(o, "ownerMemberId", "owner_member_id")),
    ownerDisplayName: optStr(pick(o, "ownerDisplayName", "owner_display_name")),
    ownedByMe: bool(pick(o, "ownedByMe", "owned_by_me"), false),
    name: str(o.name),
    promptSummary: str(pick(o, "promptSummary", "prompt_summary", "prompt")),
    scheduleKind,
    cronExpression: optStr(pick(o, "cronExpression", "cron_expression")),
    intervalSeconds: rawInterval !== undefined ? num(rawInterval) : null,
    timezone: optStr(o.timezone),
    status,
    nextRunAt: optStr(pick(o, "nextRunAt", "next_run_at")),
    lastRunAt: optStr(pick(o, "lastRunAt", "last_run_at")),
    lastRunStatus,
    updatedAt: str(pick(o, "updatedAt", "updated_at")),
    hubSynced: typeof rawHubSynced === "boolean" ? rawHubSynced : true,
    pendingDelete: bool(pick(o, "pendingDelete", "pending_delete"), false),
  };
}

function normalizeRoutineExecution(raw: unknown, idx: number): RoutineExecutionView {
  const o = rec(raw);
  return {
    id: str(pick(o, "id", "executionId", "execution_id"), `exec-${idx}`),
    status: str(o.status, "unknown"),
    startedAt: str(pick(o, "startedAt", "started_at", "ranAt", "ran_at", "createdAt", "created_at")),
    finishedAt: optStr(pick(o, "finishedAt", "finished_at")),
    error: optStr(pick(o, "error", "errorSummary", "error_summary")),
  };
}

export function normalizeProjectScheduleDetail(
  raw: unknown,
  fallbackRoutineId: string,
): ProjectScheduleDetailView {
  const o = rec(raw);
  const routineRec = rec(o.routine);
  const scheduleRec = rec(o.schedule);
  const src = Object.keys(routineRec).length > 0 ? routineRec : Object.keys(scheduleRec).length > 0 ? scheduleRec : o;
  const schedule = Object.keys(scheduleRec).length > 0
    ? normalizeProjectSchedule(scheduleRec)
    : o.scheduleId || o.schedule_id || o.routineRef || o.routine_ref
      ? normalizeProjectSchedule(o)
      : null;

  const rawKind = str(
    pick(src, "scheduleKind", "schedule_kind") ?? schedule?.scheduleKind,
    "cron",
  )
    .trim()
    .toLowerCase();
  const scheduleKind: ProjectScheduleKind = rawKind === "interval" ? "interval" : "cron";

  const triggerCfg = rec(pick(src, "triggerConfig", "trigger_config"));
  const cronList = strList(
    pick(src, "cronExpressions", "cron_expressions", "schedules") ?? triggerCfg.schedules,
  );
  const singleCron = optStr(pick(src, "cronExpression", "cron_expression")) ?? schedule?.cronExpression ?? null;
  const cronExpressions = cronList.length > 0 ? cronList : singleCron ? [singleCron] : [];

  const rawInterval = pick(src, "intervalSeconds", "interval_seconds");
  const intervalSeconds =
    rawInterval !== undefined ? num(rawInterval) : (schedule?.intervalSeconds ?? null);

  const rawEnabled = pick(src, "enabled");
  const enabled =
    typeof rawEnabled === "boolean"
      ? rawEnabled
      : (schedule?.status ?? str(src.status, "enabled").toLowerCase()) === "enabled";

  const ownedByMe =
    typeof pick(o, "ownedByMe", "owned_by_me") === "boolean"
      ? bool(pick(o, "ownedByMe", "owned_by_me"))
      : schedule?.ownedByMe ?? Object.keys(routineRec).length > 0;

  const rawHubSynced = pick(o, "hubSynced", "hub_synced") ?? pick(src, "hubSynced", "hub_synced");
  const hubSynced =
    typeof rawHubSynced === "boolean" ? rawHubSynced : (schedule?.hubSynced ?? true);

  return {
    schedule,
    routineId: str(pick(src, "id", "routineRef", "routine_ref"), fallbackRoutineId),
    name: str(src.name ?? schedule?.name),
    prompt: str(pick(src, "prompt", "promptSummary", "prompt_summary") ?? schedule?.promptSummary),
    scheduleKind,
    cronExpressions,
    intervalSeconds,
    timezone: optStr(src.timezone) ?? schedule?.timezone ?? null,
    enabled,
    ownedByMe,
    hubSynced,
    executions: arr(o.executions ?? o.runs).map(normalizeRoutineExecution),
  };
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

export interface KnowledgeDownload {
  bytes: ArrayBuffer;
  fileName: string;
  contentType: string;
  sha256: string;
}

const BASE = "/api/enterprise";
const HEADER_ENTERPRISE_SESSION = "x-botseat-enterprise-session";
export const DELEGATION_DIRECTORY = BASE + "/collab/directory?forDelegation=true";
const enc = encodeURIComponent;
const jsonBody = (body: unknown): RequestInit => ({ body: JSON.stringify(body) });

async function sha256Hex(bytes: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function fileNameFromDisposition(header: string | null, fallback: string): string {
  if (!header) return fallback;
  const star = /filename\*=UTF-8''([^;]+)/i.exec(header);
  if (star?.[1]) {
    try {
      return decodeURIComponent(star[1]);
    } catch {
      /* fall through to the plain filename */
    }
  }
  const plain = /filename="?([^";]+)"?/i.exec(header);
  return plain?.[1] ?? fallback;
}

export class KnowledgeIntegrityError extends Error {
  constructor() {
    super("knowledge_file_sha256_mismatch");
    this.name = "KnowledgeIntegrityError";
  }
}

/** Typed wrapper over the BotSeat Server `/api/enterprise/*` routes (never talks to Hub directly). */
export function createEnterpriseClient(api: WorkspaceApi | null, enterpriseSessionToken?: string | null) {
  const requestJson = api?.requestJson?.bind(api);
  const requestRaw = api?.requestRaw?.bind(api);
  if (!requestJson || !requestRaw) return null;
  const sessionHeaders = (): Record<string, string> | undefined => {
    const token = (enterpriseSessionToken ?? api?.getAuthToken?.() ?? "").trim();
    return token ? { [HEADER_ENTERPRISE_SESSION]: token } : undefined;
  };
  const get = <T>(path: string, extraHeaders?: Record<string, string>) =>
    requestJson<T>(path, { method: "GET", ...(extraHeaders ? { headers: extraHeaders } : {}) });
  const send = <T>(method: string, path: string, body?: unknown, extraHeaders?: Record<string, string>) =>
    requestJson<T>(path, {
      method,
      ...(body === undefined ? {} : jsonBody(body)),
      ...(extraHeaders ? { headers: extraHeaders } : {}),
    });

  return {
    // ---- collaboration ----
    async listDelegations(direction?: DelegationDirection, signal?: AbortSignal): Promise<DelegationView[]> {
      const qs = direction ? `?direction=${direction}` : "";
      const raw = await requestJson<unknown>(`${BASE}/collab/delegations${qs}`, { method: "GET", signal });
      return listFrom(raw, "delegations").map(normalizeDelegation);
    },
    async createDelegation(input: CreateDelegationInput): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations`, input);
      return normalizeDelegation(rec(raw).delegation);
    },
    async retryAssignment(id: string): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/assignment`);
      return normalizeDelegation(rec(raw).delegation);
    },
    async taskDraft(botId: string, taskId: string) {
      const task = await api?.getBotTask?.(botId, taskId);
      return task?.resultSummary ?? task?.resultText ?? null;
    },
    async decide(id: string, input: DecisionInput): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/decision`, input);
      return normalizeDelegation(rec(raw).delegation);
    },
    async forward(id: string, input: ForwardInput): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/forward`, input);
      return normalizeDelegation(rec(raw).delegation);
    },
    async reportProgress(id: string, input: DeliveryInput): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/progress`, input);
      return normalizeDelegation(rec(raw).delegation);
    },
    async deliver(id: string, input: DeliveryInput): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/deliver`, input);
      return normalizeDelegation(rec(raw).delegation);
    },
    async decideAcceptance(
      id: string,
      decision: "accept" | "rework",
      expectedAcceptanceLockVersion: number,
      feedback?: string,
    ): Promise<DelegationView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/delegations/${enc(id)}/acceptance`, {
        decision,
        expectedAcceptanceLockVersion,
        ...(feedback ? { feedback } : {}),
      });
      return normalizeDelegation(rec(raw).delegation);
    },

    // ---- directory & channels ----
    async delegationDirectory(): Promise<DirectoryMember[]> {
      const raw = await get<unknown>(DELEGATION_DIRECTORY);
      return listFrom(raw, "members").map(normalizeDirectoryMember);
    },
    async directory(query?: string): Promise<DirectoryMember[]> {
      const q = query?.trim();
      const raw = await get<unknown>(`${BASE}/collab/directory${q ? `?q=${enc(q)}` : ""}`);
      return listFrom(raw, "members", "items", "entries").map(normalizeDirectoryMember);
    },
    async channels(): Promise<ChannelView[]> {
      const raw = await get<unknown>(`${BASE}/collab/channels`);
      return listFrom(raw, "channels", "items").map(normalizeChannel);
    },
    async syncChannel(
      hubChannelId: string,
      afterSequence?: number,
    ): Promise<{ messages: ChannelMessageView[]; afterSequence: number }> {
      const qs = afterSequence !== undefined ? `?afterSequence=${afterSequence}` : "";
      const raw = rec(await get<unknown>(`${BASE}/collab/channels/${enc(hubChannelId)}/messages${qs}`));
      return {
        messages: arr(raw.messages ?? raw.items).map(normalizeChannelMessage),
        afterSequence: num(rec(raw.binding).after_sequence ?? rec(raw.binding).afterSequence),
      };
    },
    async sendChannelMessage(hubChannelId: string, content: string, clientRequestId: string) {
      const raw = await send<Rec>("POST", `${BASE}/collab/channels/${enc(hubChannelId)}/messages`, {
        content,
        clientRequestId,
      });
      return normalizeChannelMessage({ content, ...rec(raw) }, 0);
    },

    // ---- auto-accept rules ----
    async listRules(): Promise<AutoAcceptRuleView[]> {
      const raw = await get<unknown>(`${BASE}/collab/auto-accept-rules`);
      return listFrom(raw, "rules").map(normalizeRule);
    },
    async saveRule(input: RuleInput, id?: string): Promise<AutoAcceptRuleView> {
      const body = { ...input, maxRiskLevel: "low" };
      const raw = await send<Rec>(
        id ? "PUT" : "POST",
        id ? `${BASE}/collab/auto-accept-rules/${enc(id)}` : `${BASE}/collab/auto-accept-rules`,
        body,
      );
      return normalizeRule(rec(raw).rule);
    },
    async deleteRule(id: string): Promise<void> {
      await send("DELETE", `${BASE}/collab/auto-accept-rules/${enc(id)}`);
    },

    // ---- templates ----
    async templatePermissions(): Promise<TemplatePermissions> {
      const o = rec(await get<unknown>(`${BASE}/templates/permissions`));
      return {
        canSubmit: pick(o, "canSubmit", "canSubmitTemplate", "canSubmitTemplates") !== false,
        canInstantiate: pick(o, "canInstantiate", "canUseTemplates", "canImport") !== false,
        reason: optStr(o.reason),
      };
    },
    async templateAssets(): Promise<EnterpriseAssetCatalogItem[]> {
      const raw = await get<unknown>(`${BASE}/templates/assets`);
      return listFrom(raw, "items", "assets").map((item) => {
        const o = rec(item);
        return {
          assetId: str(pick(o, "assetId", "id")),
          assetKey: str(pick(o, "assetKey", "slug", "id")),
          kind: str(o.kind, "plugin"),
          name: str(pick(o, "name", "title"), str(pick(o, "assetKey", "id"))),
          description: str(pick(o, "description", "summary")),
          version: str(o.version, "1.0.0"),
        };
      });
    },
    async listSavedSkills(botId?: string): Promise<PluginSkillSummary[]> {
      if (typeof api?.listPluginSkills === "function") {
        return api.listPluginSkills(botId);
      }
      const query = botId ? `?botId=${enc(botId)}` : "";
      const raw = await get<unknown>(`/api/v0/plugin-skills${query}`);
      return listFrom(raw, "skills", "items").map((item) => {
        const o = rec(item);
        return {
          id: str(o.id),
          botId: optStr(pick(o, "botId", "bot_id")),
          slug: str(o.slug),
          name: str(o.name, str(o.slug)),
          description: optStr(o.description),
          sourcePluginId: optStr(pick(o, "sourcePluginId", "source_plugin_id")),
          body: typeof o.body === "string" ? o.body : undefined,
          updatedAt: optStr(pick(o, "updatedAt", "updated_at")) ?? undefined,
        };
      });
    },
    async catalog(): Promise<TemplateCatalogItem[]> {
      const raw = await get<unknown>(`${BASE}/templates/catalog`);
      return listFrom(raw, "items", "templates", "catalog").map(normalizeCatalogItem);
    },
    async catalogItem(id: string): Promise<TemplateCatalogItem> {
      return normalizeCatalogItem(await get<unknown>(`${BASE}/templates/catalog/${enc(id)}`));
    },
    async preflight(id: string, input: PreflightInput): Promise<PreflightResult> {
      const o = rec(await send<unknown>("POST", `${BASE}/templates/${enc(id)}/preflight`, input));
      return {
        allowed: o.allowed !== false,
        passed: o.passed !== false,
        reason: optStr(o.reason),
        policyVersion: optStr(o.policyVersion),
      };
    },
    async importBot(id: string, input: ImportBotInput) {
      const o = rec(await send<unknown>("POST", `${BASE}/templates/${enc(id)}/import-bot`, input));
      const bot = rec(o.bot);
      return {
        botId: str(bot.id),
        botName: str(bot.name),
        dmChannelId: optStr(o.dmChannelId),
        provenance: o.provenance ? normalizeAsset(o.provenance) : null,
      };
    },
    async instantiateOutcome(id: string, input: InstantiateOutcomeInput) {
      const o = rec(
        await send<unknown>("POST", `${BASE}/templates/${enc(id)}/instantiate-outcome`, input),
      );
      const outcome = rec(o.outcome);
      return {
        outcomeId: str(outcome.id),
        title: str(outcome.title),
        provenance: o.provenance ? normalizeAsset(o.provenance) : null,
      };
    },
    async provenance(): Promise<AssetView[]> {
      const raw = await get<unknown>(`${BASE}/templates/provenance`);
      return listFrom(raw, "provenance").map(normalizeAsset);
    },
    async reauthorize(entityType: string, entityId: string, note?: string): Promise<AssetView> {
      const raw = await send<Rec>(
        "POST",
        `${BASE}/templates/provenance/${enc(entityType)}/${enc(entityId)}/reauthorize`,
        { approvalConfirmed: true, ...(note ? { note } : {}) },
      );
      return normalizeAsset(rec(raw).provenance);
    },
    async exportPreview(
      kind: string,
      payload: unknown,
      title?: string,
      summary?: string,
      extra?: { sourceType?: string; sourceId?: string },
    ): Promise<ExportPreview & { title?: string; summary?: string }> {
      const body: Record<string, unknown> = { kind, payload, title, summary };
      if (extra?.sourceType) body.sourceType = extra.sourceType;
      if (extra?.sourceId) body.sourceId = extra.sourceId;
      const o = rec(await send<unknown>("POST", `${BASE}/templates/export-preview`, body));
      return {
        clean: bool(o.clean),
        strippedFields: strList(pick(o, "strippedFields", "stripped_fields")),
        blockers: arr(o.blockers).map(normalizeBlocker),
        digest: str(o.digest),
        sanitizedPayload: pick(o, "sanitizedPayload", "sanitized_payload", "draft"),
        title: optStr(o.title) ?? undefined,
        summary: optStr(o.summary) ?? undefined,
      };
    },
    async submitTemplate(
      kind: string,
      payload: unknown,
      title?: string,
      summary?: string,
      extra?: {
        knowledgeFileIds?: string[];
        requiredPlugins?: unknown[];
        knowledgeRefs?: unknown[];
        audienceScopeType?: string;
        changeSummary?: string;
      },
    ) {
      const body: Record<string, unknown> = { kind, payload, title, summary };
      if (extra?.knowledgeFileIds?.length) body.knowledgeFileIds = extra.knowledgeFileIds;
      if (extra?.requiredPlugins?.length) body.requiredPlugins = extra.requiredPlugins;
      if (extra?.knowledgeRefs?.length) body.knowledgeRefs = extra.knowledgeRefs;
      if (extra?.audienceScopeType) body.audienceScopeType = extra.audienceScopeType;
      if (extra?.changeSummary) body.changeSummary = extra.changeSummary;
      const o = rec(await send<unknown>("POST", `${BASE}/templates/submissions`, body));
      const submission = rec(o.submission);
      return {
        submissionId: str(pick(submission, "submissionId", "id")),
        digest: str(o.digest),
        strippedFields: strList(o.strippedFields),
      };
    },
    async mySubmissions(): Promise<SubmissionView[]> {
      const raw = await get<unknown>(`${BASE}/templates/submissions/mine`);
      return listFrom(raw, "items", "submissions").map(normalizeSubmission);
    },
    async uploadKnowledgeFile(file: File): Promise<{ fileId: string; sha256: string; name: string }> {
      const form = new FormData();
      form.append("file", file, file.name);
      const res = await requestRaw(`${BASE}/templates/knowledge-files`, { method: "POST", body: form });
      const o = rec(await res.json());
      const kf = rec(o.knowledgeFile);
      return {
        fileId: str(pick(kf, "fileId", "id", "knowledgeFileId")),
        sha256: str(o.sha256),
        name: str(pick(kf, "name", "fileName"), file.name),
      };
    },
    async downloadKnowledgeFile(fileId: string): Promise<KnowledgeDownload> {
      const res = await requestRaw(`${BASE}/templates/knowledge-files/${enc(fileId)}/download`, {
        method: "GET",
      });
      const bytes = await res.arrayBuffer();
      const actual = await sha256Hex(bytes);
      const declared = res.headers.get("x-botseat-content-sha256")?.trim().toLowerCase();
      // Refuse to hand out bytes whose digest disagrees with what the server verified.
      if (!declared || declared !== actual) throw new KnowledgeIntegrityError();
      return {
        bytes,
        sha256: actual,
        contentType: res.headers.get("content-type") ?? "application/octet-stream",
        fileName: fileNameFromDisposition(res.headers.get("content-disposition"), `${fileId}.bin`),
      };
    },

    // ---- enterprise skills ----
    async skillsCatalog(): Promise<SkillsCatalog> {
      const o = rec(await get<unknown>(`${BASE}/skills/catalog`));
      return {
        catalog: listFrom(o.catalog, "items", "assets", "catalog").map(normalizeSkillItem),
        installed: arr(o.installed).map(normalizeAsset),
      };
    },
    async installSkill(assetId: string, botId?: string): Promise<AssetView> {
      const raw = await send<Rec>("POST", `${BASE}/skills/${enc(assetId)}/install`, botId ? { botId } : {});
      return normalizeAsset(rec(raw).skill);
    },
    async uninstallSkill(assetId: string): Promise<void> {
      await send("DELETE", `${BASE}/skills/${enc(assetId)}/install`);
    },
    async syncSkillPolicy(): Promise<PolicySyncResult> {
      const o = rec(await send<unknown>("POST", `${BASE}/skills/sync-policy`));
      return {
        appliedCount: num(o.appliedCount),
        pausedAssets: num(o.pausedAssets),
        revokedPluginConnections: num(o.revokedPluginConnections),
        policyState: str(o.policyState),
      };
    },

    // ---- handover ----
    async incomingHandovers(): Promise<HandoverView[]> {
      const raw = await get<unknown>(`${BASE}/handover/incoming`);
      return listFrom(raw, "handovers").map(normalizeHandover);
    },
    async resumeHandoverManifest(outcomeRef: string): Promise<HandoverManifestView> {
      const raw = await send<Rec>("POST", `${BASE}/collab/handover-manifests/${enc(outcomeRef)}/resume`);
      return normalizeManifest(rec(raw).manifest);
    },

    // ---- project spaces & cross-instance project group chat (Hub Spec 014 / Spec 024) ----
    async listProjects(): Promise<ProjectSummaryView[]> {
      const raw = await get<unknown>(`${BASE}/projects`, sessionHeaders());
      return listFrom(raw, "projects", "workspaces").map(normalizeProjectSummary);
    },
    async listProjectSeats(projectId: string): Promise<ProjectSeatsResult> {
      const raw = rec(await get<unknown>(`${BASE}/projects/${enc(projectId)}/seats`, sessionHeaders()));
      const seats = arr(raw.seats)
        .map(normalizeProjectSeat)
        .filter((s) => s.status !== "REMOVED");
      const rawParticipants = arr(raw.participants ?? raw.members)
        .map(normalizeProjectParticipant)
        .filter((p): p is ProjectParticipantView => p !== null);
      // Merge unique non-guest owners from active seats into participants so human owners are always mentionable.
      const seenMembers = new Set(rawParticipants.map((p) => p.memberId));
      const participants = [...rawParticipants];
      for (const s of seats) {
        if (s.ownerMemberId && !seenMembers.has(s.ownerMemberId)) {
          seenMembers.add(s.ownerMemberId);
          participants.push({
            memberId: s.ownerMemberId,
            displayName: s.ownerDisplayName || s.ownerMemberId,
            projectRole: null,
          });
        }
      }
      return {
        projectId: str(pick(raw, "projectId", "project_id"), projectId),
        seats,
        participants,
      };
    },
    async setProjectSeatAuthorization(
      projectId: string,
      seatId: string,
      action: "authorize" | "revoke",
      opts?: { botId?: string },
    ): Promise<ProjectSeatView> {
      const payload: Record<string, unknown> = { action };
      if (action === "authorize" && opts?.botId && opts.botId.trim()) {
        payload.primaryBotId = opts.botId.trim();
      }
      const raw = rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/seats/${enc(seatId)}/authorization`,
          payload,
          sessionHeaders(),
        ),
      );
      return normalizeProjectSeat(raw.seat ?? raw);
    },
    async listProjectMessages(
      projectId: string,
      opts?: { afterSequence?: number; limit?: number },
    ): Promise<ProjectMessagesResult> {
      const params = new URLSearchParams();
      if (opts?.afterSequence !== undefined) params.set("afterSequence", String(opts.afterSequence));
      if (opts?.limit !== undefined) params.set("limit", String(opts.limit));
      const qs = params.toString();
      const raw = rec(
        await get<unknown>(
          `${BASE}/projects/${enc(projectId)}/messages${qs ? `?${qs}` : ""}`,
          sessionHeaders(),
        ),
      );
      const messages = arr(raw.messages).map((m, idx) => normalizeProjectMessage(m, idx));
      return {
        projectId: str(pick(raw, "projectId", "project_id"), projectId),
        channelId: optStr(pick(raw, "channelId", "channel_id")),
        localChannelId: optStr(pick(raw, "localChannelId", "local_channel_id")),
        afterSequence: num(pick(raw, "afterSequence", "after_sequence"), opts?.afterSequence ?? 0),
        latestSequence: num(
          pick(raw, "latestSequence", "latest_sequence"),
          messages.reduce((max, m) => Math.max(max, m.sequence), opts?.afterSequence ?? 0),
        ),
        messages,
      };
    },
    async postProjectMessage(
      projectId: string,
      input: { content: string; mentions?: ProjectMentionTarget[]; clientRequestId?: string },
    ): Promise<{ message: ProjectMessageView; created: boolean }> {
      const body: Record<string, unknown> = { content: input.content };
      if (input.mentions && input.mentions.length > 0) body.mentions = input.mentions;
      if (input.clientRequestId) body.clientRequestId = input.clientRequestId;
      const raw = rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/messages`,
          body,
          sessionHeaders(),
        ),
      );
      return {
        message: normalizeProjectMessage(raw.message ?? raw, 0),
        created: bool(raw.created, true),
      };
    },
    async reviewProjectDeliverable(
      projectId: string,
      deliveryId: string,
      input: ReviewProjectDeliverableInput,
    ): Promise<Record<string, unknown>> {
      const body: Record<string, unknown> = { decision: input.decision };
      if (input.comment?.trim()) body.comment = input.comment.trim();
      if (input.expectedLockVersion !== undefined) {
        body.expectedLockVersion = input.expectedLockVersion;
      }
      return rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/deliveries/${enc(deliveryId)}/review`,
          body,
          sessionHeaders(),
        ),
      );
    },

    // ---- project knowledge base (Hub Spec 015 / Spec 024.1) ----
    async listProjectKnowledge(
      projectId: string,
      opts?: { query?: string; cursor?: string; limit?: number },
    ): Promise<ProjectKnowledgeListResult> {
      const params = new URLSearchParams();
      if (opts?.query?.trim()) params.set("query", opts.query.trim());
      if (opts?.cursor) params.set("cursor", opts.cursor);
      if (opts?.limit !== undefined) params.set("limit", String(opts.limit));
      const qs = params.toString();
      const raw = rec(
        await get<unknown>(
          `${BASE}/projects/${enc(projectId)}/knowledge${qs ? `?${qs}` : ""}`,
          sessionHeaders(),
        ),
      );
      return {
        items: arr(raw.items).map(normalizeProjectKnowledgeItem),
        nextCursor: optStr(pick(raw, "nextCursor", "next_cursor")),
        storage: normalizeKnowledgeStorage(raw.storage),
      };
    },
    async uploadProjectKnowledge(
      projectId: string,
      file: File,
      onProgress?: (percent: number) => void,
    ): Promise<ProjectKnowledgeItemView> {
      const path = `${BASE}/projects/${enc(projectId)}/knowledge`;
      const contentType = file.type || "application/octet-stream";
      const encodedName = enc(file.name);
      const baseUrl = api?.getBaseUrl?.();

      // Use XMLHttpRequest in live HTTP mode (including relative URL when baseUrl is "")
      // so large uploads stream real progress events.
      if (onProgress && typeof baseUrl === "string" && typeof XMLHttpRequest !== "undefined") {
        const uploadUrl = `${baseUrl.replace(/\/+$/, "")}${path}`;
        const parsed = await new Promise<unknown>((resolve, reject) => {
          const xhr = new XMLHttpRequest();
          xhr.open("POST", uploadUrl);
          xhr.withCredentials = true;
          xhr.setRequestHeader("Accept", "application/json");
          xhr.setRequestHeader(CLIENT_CAPABILITIES_HEADER, DESKTOP_CLIENT_CAPABILITIES.join(","));
          xhr.setRequestHeader(CLIENT_TYPE_HEADER, resolveDesktopOrWebClientType());
          xhr.setRequestHeader("x-botseat-capabilities", "parallelTasksV1");
          xhr.setRequestHeader("x-botseat-file-name", encodedName);
          xhr.setRequestHeader("Content-Type", contentType);
          const authToken = api?.getAuthToken?.();
          if (authToken) xhr.setRequestHeader("Authorization", `Bearer ${authToken}`);
          const sh = sessionHeaders();
          if (sh) {
            for (const [k, v] of Object.entries(sh)) xhr.setRequestHeader(k, v);
          }
          xhr.upload.onprogress = (ev) => {
            if (ev.lengthComputable && ev.total > 0) {
              onProgress(Math.min(99, Math.round((ev.loaded / ev.total) * 100)));
            }
          };
          xhr.onerror = () =>
            reject(
              new BotSeatApiError({
                code: "network_unreachable",
                message: "Network request failed",
                status: 0,
              }),
            );
          xhr.onload = () => {
            const text = xhr.responseText ?? "";
            if (xhr.status >= 200 && xhr.status < 300) {
              onProgress(100);
              try {
                resolve(text ? JSON.parse(text) : {});
              } catch {
                resolve({});
              }
              return;
            }
            type ErrBody = { code?: string; message?: string; details?: unknown };
            let errObj: ErrBody | null = null;
            try {
              const body = JSON.parse(text) as { error?: ErrBody } & ErrBody;
              errObj = body.error ?? (body.code || body.message ? body : null);
            } catch {
              errObj = null;
            }
            reject(
              new BotSeatApiError({
                code: errObj?.code ?? `http_${xhr.status}`,
                message: errObj?.message ?? (text || `Request failed (${xhr.status})`),
                status: xhr.status,
                details: errObj?.details,
              }),
            );
          };
          xhr.send(file);
        });
        const o = rec(parsed);
        return normalizeProjectKnowledgeItem(o.item ?? o);
      }

      onProgress?.(10);
      const res = await requestRaw(path, {
        method: "POST",
        body: file,
        headers: {
          ...sessionHeaders(),
          "x-botseat-file-name": encodedName,
          "content-type": contentType,
        },
      });
      onProgress?.(100);
      const raw = rec(await res.json().catch(() => ({})));
      return normalizeProjectKnowledgeItem(raw.item ?? raw);
    },
    async fetchProjectKnowledgeContent(
      projectId: string,
      itemId: string,
      mode: "binary" | "text" = "binary",
    ): Promise<{
      bytes?: Uint8Array;
      text?: ProjectKnowledgeTextContent;
      contentType: string;
      fileName: string;
    }> {
      const path = `${BASE}/projects/${enc(projectId)}/knowledge/${enc(itemId)}?mode=${mode}`;
      if (mode === "text") {
        const raw = rec(await get<unknown>(path, sessionHeaders()));
        const text: ProjectKnowledgeTextContent = {
          itemId: str(pick(raw, "itemId", "item_id"), itemId),
          fileName: str(pick(raw, "fileName", "file_name"), itemId),
          mimeType: str(pick(raw, "mimeType", "mime_type"), "text/plain"),
          sizeBytes: num(pick(raw, "sizeBytes", "size_bytes"), 0),
          content: str(raw.content),
          truncated: bool(raw.truncated, false),
        };
        return { text, contentType: text.mimeType, fileName: text.fileName };
      }
      const res = await requestRaw(path, { method: "GET", headers: sessionHeaders() });
      const buf = await res.arrayBuffer();
      return {
        bytes: new Uint8Array(buf),
        contentType: res.headers.get("content-type") ?? "application/octet-stream",
        fileName: fileNameFromDisposition(res.headers.get("content-disposition"), itemId),
      };
    },
    async deleteProjectKnowledge(projectId: string, itemId: string): Promise<void> {
      await send(
        "DELETE",
        `${BASE}/projects/${enc(projectId)}/knowledge/${enc(itemId)}`,
        undefined,
        sessionHeaders(),
      );
    },
    async saveDeliveryToProjectKnowledge(
      projectId: string,
      deliveryId: string,
    ): Promise<ProjectKnowledgeItemView> {
      const raw = rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/deliveries/${enc(deliveryId)}/knowledge`,
          {},
          sessionHeaders(),
        ),
      );
      return normalizeProjectKnowledgeItem(raw.item ?? raw);
    },

    // ---- project schedules (Hub Spec 015 / Spec 024.1) ----
    async listProjectSchedules(projectId: string): Promise<ProjectScheduleView[]> {
      const raw = await get<unknown>(
        `${BASE}/projects/${enc(projectId)}/schedules`,
        sessionHeaders(),
      );
      return listFrom(raw, "schedules", "items").map(normalizeProjectSchedule);
    },
    async getProjectScheduleDetail(
      projectId: string,
      routineId: string,
    ): Promise<ProjectScheduleDetailView> {
      const raw = await get<unknown>(
        `${BASE}/projects/${enc(projectId)}/schedules/${enc(routineId)}`,
        sessionHeaders(),
      );
      return normalizeProjectScheduleDetail(raw, routineId);
    },
    async createProjectSchedule(
      projectId: string,
      input: ProjectScheduleMutationInput,
    ): Promise<ProjectScheduleView> {
      const raw = rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/schedules`,
          input,
          sessionHeaders(),
        ),
      );
      return normalizeProjectSchedule(raw.schedule ?? raw);
    },
    async updateProjectSchedule(
      projectId: string,
      routineId: string,
      input: ProjectScheduleMutationInput,
    ): Promise<ProjectScheduleView> {
      const raw = rec(
        await send<unknown>(
          "PATCH",
          `${BASE}/projects/${enc(projectId)}/schedules/${enc(routineId)}`,
          input,
          sessionHeaders(),
        ),
      );
      return normalizeProjectSchedule(raw.schedule ?? raw);
    },
    async deleteProjectSchedule(projectId: string, routineId: string): Promise<void> {
      await send(
        "DELETE",
        `${BASE}/projects/${enc(projectId)}/schedules/${enc(routineId)}`,
        undefined,
        sessionHeaders(),
      );
    },
    async toggleProjectSchedule(
      projectId: string,
      routineId: string,
      enabled: boolean,
    ): Promise<ProjectScheduleView | null> {
      const raw = rec(
        await send<unknown>(
          "POST",
          `${BASE}/projects/${enc(projectId)}/schedules/${enc(routineId)}/toggle`,
          { enabled },
          sessionHeaders(),
        ),
      );
      return raw.schedule || raw.scheduleId || raw.routineRef
        ? normalizeProjectSchedule(raw.schedule ?? raw)
        : null;
    },
    async testRunProjectSchedule(projectId: string, routineId: string): Promise<void> {
      await send(
        "POST",
        `${BASE}/projects/${enc(projectId)}/schedules/${enc(routineId)}/test-run`,
        {},
        sessionHeaders(),
      );
    },
  };
}

export type EnterpriseClient = NonNullable<ReturnType<typeof createEnterpriseClient>>;
