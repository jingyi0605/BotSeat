import type { WorkspaceApi } from "../../lib/api-client";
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
  EvidenceRefView,
  ExportPreview,
  ForwardInput,
  HandoverManifestView,
  HandoverView,
  ImportBotInput,
  InstantiateOutcomeInput,
  OriginChainView,
  PendingVerificationView,
  PolicySyncResult,
  PreflightInput,
  ProjectMessage,
  ProjectWorkspace,
  ProjectScope,
  PreflightResult,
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
  const versions = arr(o.versions).map(versionName).filter(Boolean);
  const version = str(pick(o, "version", "latestVersion", "currentVersion"), versions[versions.length - 1] ?? "1.0.0");
  return {
    id: str(pick(o, "id", "templateId")),
    name: str(pick(o, "name", "title"), str(pick(o, "id", "templateId"))),
    kind: str(pick(o, "kind", "type", "templateKind"), "bot_role"),
    version,
    versions: versions.length ? versions : [version],
    description: str(pick(o, "description", "summary")),
    instructions: str(o.instructions ?? payload.instructions),
    requiredPlugins: strList(o.requiredPlugins ?? payload.requiredPlugins),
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
export function createEnterpriseClient(api: WorkspaceApi | null) {
  const requestJson = api?.requestJson?.bind(api);
  const requestRaw = api?.requestRaw?.bind(api);
  if (!requestJson || !requestRaw) return null;
  const get = <T>(path: string) => requestJson<T>(path, { method: "GET" });
  const send = <T>(method: string, path: string, body?: unknown) =>
    requestJson<T>(path, { method, ...(body === undefined ? {} : jsonBody(body)) });

  return {
    async projects() {
      const result = await get<{ workspaces: ProjectWorkspace[] }>("/api/v1/me/workspaces");
      return result.workspaces.filter((p) => p.participating);
    },
    async authorizeProject(id: string, seat: string, version: number, scope?: ProjectScope, primary?: {id: string; ownershipEpoch: number}) {
      return send("POST", `/api/v1/projects/${enc(id)}/seats/${enc(seat)}/authorization`, {
        action: scope ? "authorize" : "revoke", version, scope,
        ...(scope && primary ? {botId: primary.id, ownershipEpoch: primary.ownershipEpoch} : {}),
      });
    },
    async projectMessages(id: string) {
      return (await get<{ messages: ProjectMessage[] }>(`/api/v1/projects/${enc(id)}/messages`)).messages;
    },
    async publishProjectMessage(id: string, content: string, clientRequestId: string, targetSeatId?: string) {
      return send("POST", `/api/v1/projects/${enc(id)}/messages`, { content, clientRequestId, targetSeatId });
    },
    async reviewProjectTask(id: string, version: number, decision: "accept" | "rework", feedback: string) {
      return send("POST", `/api/v1/collab/delegations/${enc(id)}/acceptance`, {
        decision, expectedAcceptanceLockVersion: version, feedback,
      });
    },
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
        canSubmit: pick(o, "canSubmit", "canSubmitTemplates") !== false,
        canInstantiate: pick(o, "canInstantiate", "canUseTemplates") !== false,
      };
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
    ): Promise<ExportPreview> {
      const o = rec(
        await send<unknown>("POST", `${BASE}/templates/export-preview`, { kind, payload, title, summary }),
      );
      return {
        clean: bool(o.clean),
        strippedFields: strList(pick(o, "strippedFields", "stripped_fields")),
        blockers: arr(o.blockers).map(normalizeBlocker),
        digest: str(o.digest),
        sanitizedPayload: pick(o, "sanitizedPayload", "sanitized_payload"),
      };
    },
    async submitTemplate(kind: string, payload: unknown, title?: string, summary?: string) {
      const o = rec(
        await send<unknown>("POST", `${BASE}/templates/submissions`, { kind, payload, title, summary }),
      );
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
  };
}

export type EnterpriseClient = NonNullable<ReturnType<typeof createEnterpriseClient>>;
