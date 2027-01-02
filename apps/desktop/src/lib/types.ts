export type SpaceKind = "personal" | "enterprise";
export type AuthMode = "required" | "disabled";
export type ConnectionMode = "live" | "demo";

export interface AuthConfigSpace {
  spaceKind: SpaceKind;
  enterpriseId?: string | null;
  enterpriseName?: string | null;
}

export interface AuthCompatibility {
  mandatoryClientCapabilities: string[];
  mandatoryInstanceCapabilities: string[];
  policyState: string;
}

export type BrandingAssetSlot =
  | "appIconLight"
  | "appIconDark"
  | "wordmarkLight"
  | "wordmarkDark"
  | "favicon"
  | "loginBackgroundLight"
  | "loginBackgroundDark"
  | "loginHeroImage"
  | "trayIconMono"
  | "botDockMascot";

export interface BrandingAssetRef {
  assetId: string;
  slot: BrandingAssetSlot | string;
  url: string;
  fileName?: string;
  contentType?: string;
  sizeBytes?: number;
  sha256?: string;
  width?: number | null;
  height?: number | null;
  updatedAt?: string | null;
}

export interface EnterpriseBrandingProfile {
  schemaVersion: number;
  enabled: boolean;
  revision: number;
  updatedAt?: string | null;
  identity: {
    brandName: string;
    shortName: string;
    slogan: string;
    consoleSubtitle: string;
    copyrightText: string;
    hidePoweredBy: boolean;
    hidePublicLinks: boolean;
  };
  login: {
    title: string;
    subtitle: string;
    heroMode: "default_matrix" | "brand_card" | "custom_image";
    showHeroChips: boolean;
    notice: string;
    backgroundFit: "cover" | "contain";
    backgroundOverlayOpacity: number;
  };
  theme: {
    accentColor: string;
    defaultAppearance: "system" | "light" | "dark";
    allowUserThemeOverride: boolean;
  };
  workspace: {
    welcomeTitle: string;
    welcomeSubtitle: string;
    supportContact: string;
    helpCenterUrl: string;
    privacyPolicyUrl: string;
    termsOfServiceUrl: string;
  };
  watermark: {
    enabled: boolean;
    template: string;
    opacity: number;
    angle: number;
  };
  client: {
    enableRuntimeAppIcon: boolean;
    enableRuntimeTrayIcon: boolean;
    enableBotDockBranding: boolean;
  };
  assets: Partial<Record<BrandingAssetSlot, BrandingAssetRef | null>>;
}

export interface AuthConfigResponse {
  mode: AuthMode;
  serverKind: SpaceKind;
  space: AuthConfigSpace;
  branding?: EnterpriseBrandingProfile | null;
  compatibility?: AuthCompatibility;
  setupVersion?: number;
  ownerSetup?: "local" | "remote";
}

export interface UserSummary {
  id: string;
  username: string;
  displayName?: string | null;
  email?: string | null;
  /** Authenticated server path of the uploaded profile photo (cache-busted with `?v=`). */
  avatarUrl?: string | null;
}

export interface AuthSessionResponse {
  user?: UserSummary | null;
  spaceContext?: {
    enterpriseId?: string | null;
    enterpriseName?: string | null;
  };
}

/** `GET /api/v0/profile` — the signed-in user's editable profile. */
export interface UserProfileView {
  id: string;
  username: string | null;
  displayName: string;
  /** How bots address the user; null falls back to the display name. */
  addressName: string | null;
  hasAvatar: boolean;
  avatarUrl: string | null;
  /** False in enterprise spaces, where the Hub owns the identity. */
  editable: boolean;
}

export interface LoginResponse {
  ok: boolean;
  token: string;
  user: UserSummary;
}

export interface BotModelOverride {
  providerId: string;
  modelId: string;
  reasoning?: string | null;
}

export type GroupWakePolicy = "chief_first" | "all_turns";

export interface BotSummary {
  id: string;
  dmChannelId?: string | null;
  name: string;
  title?: string | null;
  description?: string | null;
  instructions?: string;
  voice?: string | null;
  /** Bot execution environment mode; `headless_only` means no cloud computer is used. */
  environmentMode?: string | null;
  targetComputerId?: string | null;
  isPrimary?: boolean;
  status: string;
  spaceType: SpaceKind;
  enterpriseLifecycle: string;
  ownershipEpoch: number;
  icon?: string | null;
  color?: string | null;
  hasAvatar?: boolean;
  avatarUrl?: string | null;
  imageGenerationEnabled?: boolean;
  notificationsEnabled?: boolean;
  notifyLevel: string;
  model?: BotModelOverride | null;
  effectiveModel?: BotModelOverride | null;
  inferenceFallback?: boolean;
  updatedAt: string;
}

export type InspectorTarget =
  | (BotSummary & { kind?: "bot" })
  | {
      kind: "group";
      id: string;
      name: string;
      description?: string | null;
      groupMode?: string;
      coordinatorBotId?: string | null;
      wakePolicy?: GroupWakePolicy;
      notificationsMuted?: boolean;
      hasAvatar?: boolean;
      avatarUrl?: string | null;
      updatedAt: string;
    };

export interface ChannelUnread {
  count: number;
  throughSequence: string;
  throughNotificationSequence: string;
}

export interface ChannelSummary {
  id: string;
  kind: string;
  name?: string | null;
  description?: string | null;
  groupMode: string;
  coordinatorBotId?: string | null;
  wakePolicy?: GroupWakePolicy;
  hasAvatar?: boolean;
  avatarUrl?: string | null;
  notificationsMuted: boolean;
  hiddenFromSidebar: boolean;
  updatedAt: string;
}

export interface LatestMessageSummary {
  id: string;
  sequence: string;
  channelId: string;
  senderKind: string;
  senderBotId?: string | null;
  status: string;
  content: string;
  createdAt: string;
}

export interface ActiveRunSummary {
  id: string;
  botId: string;
  channelId?: string | null;
  origin: string;
  status: string;
  backgroundWorkPending: boolean;
  startedAt?: string | null;
  createdAt: string;
}

export interface WorkspaceRuntimeSummary {
  status?: string;
  version?: string;
  sandboxProvider?: string;
  [key: string]: unknown;
}

export interface SpaceContext {
  spaceType: SpaceKind;
  serverKind: SpaceKind;
  enterpriseId?: string | null;
  enterpriseName?: string | null;
  instanceId?: string | null;
  policyState: string;
  branding?: EnterpriseBrandingProfile | null;
}

export interface ClientBootstrapSnapshot {
  cursor: string;
  notificationRouting?: Record<string, unknown>;
  workspace: {
    userId: string;
    username: string;
    displayName?: string | null;
    email?: string | null;
    avatarUrl?: string | null;
    locationEnabled: boolean;
  };
  bots: BotSummary[];
  channels: ChannelSummary[];
  latestMessages: LatestMessageSummary[];
  activeRuns: ActiveRunSummary[];
  channelRounds: Array<Record<string, unknown>>;
  subagents: Array<Record<string, unknown>>;
  runtime: WorkspaceRuntimeSummary;
  capabilities: {
    instance: string[];
    parallelTasksV1?: boolean;
    modelSettingsHidden: boolean;
  };
  spaceContext: SpaceContext;
}

export interface WireProductEvent {
  sequence: string;
  topic: string;
  entityId?: string | null;
  payload: Record<string, unknown>;
  createdAt: string;
}

export interface SearchHit {
  id: string;
  kind: string;
  title: string;
  snippet: string;
  channelId?: string | null;
  botId?: string | null;
  createdAt?: string | null;
}

export interface SearchResponse {
  query: string;
  hits: SearchHit[];
}

export interface ActivityPanelOverview {
  runningCount: number;
  needsMeCount: number;
  items: Array<{
    id: string;
    title: string;
    botName?: string;
    status: string;
    updatedAt: string;
  }>;
}

export interface SavedConnectionProfile {
  serverUrl: string;
  connectToEnterprise: boolean;
  spaceKind: SpaceKind;
  enterpriseId?: string | null;
  enterpriseName?: string | null;
  mode: ConnectionMode;
  authMode?: AuthMode;
  user?: UserSummary | null;
}

export interface ApiErrorPayload {
  code: string;
  message: string;
  status: number;
  details?: unknown;
}

/** User-defined sidebar section (bot grouping), persisted on the server. */
export interface SidebarSectionPreference {
  id: string;
  name: string;
  collapsed: boolean;
}

/** Server-persisted sidebar layout: pinned roster ids, sections and roster-to-section mapping. */
export interface SidebarLayoutPreferences {
  version: 2;
  pinnedIds: string[];
  sections: SidebarSectionPreference[];
  sectionByChannel: Record<string, string>;
}

/** Server-assigned layout version; a write must name the version it was edited from. */
export interface SidebarLayoutVersion {
  revision: number;
  updatedAt: string;
}

export type SidebarLayoutSaved = SidebarLayoutPreferences & SidebarLayoutVersion;

export type SidebarLayoutWrite = SidebarLayoutPreferences & {
  baseRevision: number;
  baseUpdatedAt: string;
};

// ============================================================================
// Task 2.2 Domain DTOs — Chat, Multi-Bot Relay, Interactive Cards,
// Outcomes / Decisions, Routines / CalDAV, Library, Plugins & LazyToolCatalog
// ============================================================================

export interface ToolCallTrace {
  id: string;
  toolName: string;
  summary: string;
  durationMs: number;
  status: "success" | "running" | "error" | "waiting_approval";
  paramsPreview?: string;
  resultPreview?: string;
}

export interface ExternalDraftContent {
  from?: string;
  to: string[];
  subject?: string;
  body: string;
}

export type ExternalDraftCardState =
  | "pending"
  | "sending"
  | "sent"
  | "failed"
  | "unknown"
  | "dismissed";

export interface UserFormFieldSpec {
  id?: string;
  key: string;
  label: string;
  type?: "text" | "textarea" | "email" | "password" | "number" | "select" | "checkbox" | string;
  required?: boolean;
  secret?: boolean;
  options?: string[];
  value: string;
  placeholder?: string;
}

export interface PresentationPlace {
  id: string;
  name: string;
  latitude: number;
  longitude: number;
  address?: string;
  description?: string;
  notes?: string;
  icon?: string;
  rating?: number;
  imageUrl?: string;
  url?: string;
}

export interface RankedMediaItem {
  title: string;
  subtitle?: string;
  description?: string;
  placeId?: string;
  rating?: number;
  imageUrl?: string;
  url?: string;
}

export type PresentationBlock =
  | { type: "markdown"; content: string }
  | { type: "chart"; spec: Record<string, unknown> }
  | { type: "data_table"; spec: Record<string, unknown> }
  | { type: "stat_tiles"; items: Array<Record<string, unknown>> }
  | { type: "place_map"; title?: string; placeIds: string[]; route?: Record<string, unknown> }
  | { type: "ranked_media_list"; title?: string; items: RankedMediaItem[] };

export interface PresentationPayload {
  version: number;
  title?: string;
  places?: PresentationPlace[];
  blocks: PresentationBlock[];
}

export type ChatInteractiveCard =
  | {
      kind: "question";
      cardId: string;
      prompt: string;
      options: string[];
      optionItems?: Array<{ label: string; value: string; description?: string }>;
      allowCustom?: boolean;
      multiSelect?: boolean;
      status: "pending" | "answered" | "dismissed";
      answer?: string | string[];
      dismissalReason?: string | null;
    }
  | {
      kind: "user_form";
      cardId: string;
      title: string;
      instruction?: string;
      reason?: string;
      submitAfterFill?: boolean;
      fields: UserFormFieldSpec[];
      status: "pending" | "pending_host_fill" | "submitted";
      receipt?: Record<string, unknown> | null;
    }
  | {
      kind: "secret_input";
      cardId: string;
      secretName: string;
      botId?: string | null;
      protected?: boolean;
      title?: string;
      hint: string;
      fieldLabel?: string;
      status: "pending" | "submitted";
      stored?: boolean;
    }
  | {
      kind: "location_card";
      cardId: string;
      placeName: string;
      address: string;
      latitude: number;
      longitude: number;
    }
  | {
      kind: "computer_handoff";
      cardId: string;
      title: string;
      targetUrl: string;
      reason: string;
      status: "waiting_human" | "resumed" | "dismissed";
    }
  | {
      kind: "outcome_card";
      cardId: string;
      outcomeId?: string | null;
      title: string;
      stage: string;
      summary?: string | null;
      revision?: number | null;
      updatedAt?: string | null;
    }
  | {
      kind: "external_draft";
      cardId: string;
      approvalId?: string | null;
      connectionId?: string | null;
      cardState?: ExternalDraftCardState;
      draft?: ExternalDraftContent;
      channelLabel: string;
      toolName: string;
      recipients: string;
      preview: string;
      pausedSteps: number;
      status: "pending" | "sending" | "sent" | "failed" | "unknown" | "dismissed" | "approved_once" | "rejected";
    }
  | {
      kind: "plugin_tool_write";
      cardId: string;
      approvalId?: string | null;
      connectionId?: string | null;
      pluginKey?: string | null;
      toolName: string;
      botId?: string | null;
      storageSummary?: string | null;
      argumentsPreview?: string | null;
      cardState: "pending" | "approved" | "rejected" | "failed";
      approvedAlways?: boolean;
      approvedAlwaysScope?: "tool" | "plugin";
      isStorageWrite?: boolean;
    }
  | {
      kind: "bot_template";
      cardId: string;
      cardState: BotTemplateCardState;
      version: number;
      digest?: string | null;
      shareUrl?: string | null;
      outcomeText?: string | null;
      recipe: BotTemplateRecipe;
    }
  | {
      kind: "imessage_send";
      cardId: string;
      approvalId?: string | null;
      cardState: "pending" | "sending" | "sent" | "failed" | "unknown" | "dismissed";
      text: string;
      to?: string | null;
      chatId?: string | null;
      service?: string | null;
      recipientName?: string | null;
      recipientLabel: string;
      machineId?: string | null;
      machineLabel: string;
      allowable: boolean;
      attachments: Array<{ assetId: string; fileName: string; byteSize: number }>;
      allowedRecipient?: string | null;
      sentUnder?: boolean;
      sendError?: string | null;
    }
  | {
      kind: "credential_read_approval";
      cardId: string;
      approvalId?: string | null;
      provider: "bitwarden" | "1password" | string;
      accountLabel?: string | null;
      vaultAccount?: string | null;
      vaultName?: string | null;
      connectionId?: string | null;
      itemId?: string | null;
      vaultId?: string | null;
      itemTitle: string;
      vaultItemTitle?: string | null;
      itemUris?: string[];
      targetHostname: string;
      fields: string[];
      cardState: "pending" | "approved" | "rejected" | "expired";
      grantMode?: "once" | "temporary" | "permanent";
      allowInRoutines?: boolean;
      grantExpiresAt?: string | null;
      routineGrantId?: string | null;
    }
  | {
      kind: "routine_webhook_secret";
      cardId: string;
      approvalId?: string | null;
      routineId?: string | null;
      routineName: string;
      webhookId?: string | null;
      sourceKind?: string | null;
      callbackUrl?: string | null;
      reason: string;
      cardState: "pending" | "approved" | "consumed" | "rejected" | "expired";
      expiresAt?: string | null;
      consumedAt?: string | null;
    };

export type CredentialGrantMode = "once" | "temporary" | "permanent";

export interface RoutineCredentialGrant {
  id: string;
  ownerUserId: string;
  botId: string;
  connectionId: string;
  provider: string;
  itemId: string;
  vaultId: string;
  itemTitle: string;
  accountLabel: string;
  targetHostname: string;
  allowedFields: string[];
  allowInChat: boolean;
  allowInRoutines: boolean;
  expiresAt?: string | null;
  sourceApprovalId?: string | null;
  createdAt: string;
  updatedAt: string;
  lastUsedAt?: string | null;
  connectionStatus?: string | null;
}

export type BotTemplateCardState = "draft" | "published" | "unpublished";
export type BotTemplateMutationAction = "import" | "publish" | "unpublish";

export interface BotTemplateRecipeProfile {
  name: string;
  description: string;
  avatarColor?: string;
  avatarShape?: string;
}

export interface BotTemplateRecipeMemory {
  kind?: string;
  createdAt?: string;
  content: string;
}

export interface BotTemplateRecipeSkill {
  name: string;
  description?: string;
  content: string;
}

export interface BotTemplateRecipeRoutine {
  slug: string;
  name?: string;
  description: string;
  content: string;
}

export interface BotTemplateRecipePlugin {
  pluginId: string;
  name?: string;
  description?: string;
}

export interface BotTemplateRecipe {
  profile: BotTemplateRecipeProfile;
  memory: BotTemplateRecipeMemory[];
  skills: BotTemplateRecipeSkill[];
  routines: BotTemplateRecipeRoutine[];
  plugins: BotTemplateRecipePlugin[];
  visibility: "team" | "public";
}

export interface BotTemplateMutationResult {
  accepted: boolean;
  botId?: string | null;
  bot?: BotSummary | null;
  dmChannelId?: string | null;
  installedRecipe?: BotTemplateRecipe | null;
  message?: {
    id: string;
    metadata?: Record<string, unknown> | null;
  } | null;
  runId?: string | null;
}

export interface MessagesAllowedRecipientView {
  recipient: string;
  recipientName?: string | null;
}

export interface MachineMessagesSettingsView {
  machineId: string;
  messagesSupported: boolean;
  messagesEnabled: boolean;
  sendWithoutAsking: boolean;
  allowedRecipients: MessagesAllowedRecipientView[];
}

/** Display snapshot of a quoted message (sender + short excerpt). */
export interface ReplyQuoteSnapshot {
  senderName: string;
  excerpt: string;
  fullContent?: string;
}

export interface ChatMessage {
  sequence?: number;
  id: string;
  channelId: string;
  senderKind: "user" | "bot" | "system";
  senderBotId?: string | null;
  senderName: string;
  content: string;
  createdAt: string;
  nonce?: string;
  readReceipt?: boolean;
  replyTo?: { id: string; senderName: string; excerpt: string } | null;
  attachments?: ChatAttachmentRef[];
  thinkingDurationSec?: number;
  thinkingSummary?: string;
  toolCalls?: ToolCallTrace[];
  card?: ChatInteractiveCard;
  presentation?: PresentationPayload;
  branchId?: string | null;
  sourceRunId?: string | null;
  /** Raw server metadata (e.g. `toAgent` / `fromAgent` for agent-to-agent projections). */
  metadata?: Record<string, unknown> | null;
}

export interface ReplyPreviewItem {
  channelId: string;
  revision: number;
  active: boolean;
  clientId?: string | null;
  botId: string;
  runId?: string | null;
  text: string;
  retracted: boolean;
  reason?: string | null;
  updatedAt: string;
}

export interface ReplyPreviewSnapshot {
  channelId: string;
  revision: number;
  active: boolean;
  clientId?: string | null;
  botId?: string | null;
  runId?: string | null;
  text: string;
  retracted: boolean;
  reason?: string | null;
  updatedAt: string;
  previews?: ReplyPreviewItem[];
}

/** Newest in-flight run item of an active run (tool names only, never arguments). */
export interface ChannelActivityItem {
  kind: string;
  status?: string | null;
  toolName?: string | null;
  createdAt?: string | null;
}

/** Live bot run state for one channel (`GET /api/v0/channels/:id/activity`). */
export interface ChannelActivityRun {
  origin?: string;
  routine?: boolean;
  runId: string;
  botId: string;
  status: string;
  channelId?: string | null;
  createdAt: string;
  startedAt?: string | null;
  /** Whether the run already used a tool/command/file change (group "working" vs "reading"). */
  committed?: boolean;
  activity?: ChannelActivityItem | null;
}

/** One bot run (task) in the activity log, from `GET /api/v0/activity/panel/bots/:botId`. */
export interface ActivityLogTask {
  id: string;
  botId: string;
  status: string;
  title: string;
  detail: string;
  origin: string;
  channelId?: string | null;
  startedAt: string;
  updatedAt: string;
}

/** One step (tool call, command, thinking...) of a run, from `.../tasks/:taskId`. */
export interface ActivityLogOp {
  id: string;
  sequence: number;
  kind: string;
  status: string;
  title: string;
  detail: string;
  toolName?: string;
  input?: string;
  inputTruncated?: boolean;
  command?: string;
  commandTruncated?: boolean;
  output?: string;
  outputTruncated?: boolean;
  repeatCount?: number;
  createdAt: string;
  endedAt?: string;
}

export interface ActivityLogTaskDetail {
  task: ActivityLogTask | null;
  ops: ActivityLogOp[];
  truncated: boolean;
}

/** Pending approval item returned alongside a bot's Activity Panel payload. */
export interface ActivityPendingApproval {
  id: string;
  kind: string;
  status: string;
  title: string;
  preview: string;
  recipient?: string;
  detail?: string;
  bodyPreview?: string;
  messageId?: string;
  channelId?: string;
  createdAt?: string;
}

export interface GroupRelayState {
  active: boolean;
  branchId: string;
  currentBotName: string;
  queue: string[];
  subagents: Array<{ id: string; label: string; status: "running" | "done" }>;
}

export interface GroupGoalTask {
  id: string;
  title: string;
  assigneeBot: string;
  status: "todo" | "in_progress" | "done";
}

export interface GroupGoalSummary {
  id: string;
  title: string;
  progressPercent: number;
  tasks: GroupGoalTask[];
}

export interface ChatStopResult {
  status?: string;
  stoppedRunIds?: string[];
  backgroundWorkPending?: boolean;
  stale?: boolean;
}

export interface ChannelDetailSnapshot {
  stoppedAt?: string[];
  channelId: string;
  messages: ChatMessage[];
  relay?: GroupRelayState | null;
  groupGoal?: GroupGoalSummary | null;
}

export interface OutcomeEvidence {
  id: string;
  level: 1 | 2 | 3 | 4 | 5;
  title: string;
  fileSize: string;
  summary: string;
  preApproved: boolean;
}

export interface OutcomeWorkItem {
  id: string;
  title: string;
  kind: "bot" | "human_action";
  assignee: string;
  status: "todo" | "in_progress" | "paused" | "done";
  receipt?: string;
  pendingReceiptId?: string;
  /** Planned start (work item `scheduledAt` or plan task `startAt`). */
  scheduledAt?: string;
  dueAt?: string;
  instructions?: string;
  /** Titles of the tasks this one depends on. */
  prerequisites?: string[];
}

export interface OutcomeRecord {
  id: string;
  title: string;
  ownerBotName: string;
  status: string;
  raw?: import("./outcome-wire").OutcomeWire;
  prereviewTurnId?: string;
  dueDate: string;
  autoAcceptEnabled: boolean;
  contractVersion: number;
  contractSummary: string;
  planningNotes: string[];
  /** Short factual risks or material changes recorded on the proposal awaiting approval. */
  decisionNotices?: string[];
  workItems: OutcomeWorkItem[];
  evidences: OutcomeEvidence[];
}

export interface OutcomeDecision {
  contractRevision?: number;
  optionIds?: string[];
  id: string;
  outcomeId: string;
  outcomeTitle: string;
  botName: string;
  question: string;
  options: string[];
  multiSelect: boolean;
  status: "pending" | "resolved" | "withdrawn";
  selectedOptions?: string[];
  note?: string;
  createdAt: string;
}

export interface RoutineRecord {
  id: string;
  name: string;
  botName: string;
  /** Owning bot, when known (demo data). */
  botId?: string;
  triggerKind: "cron" | "interval" | "event";
  scheduleExpr: string;
  enabled: boolean;
  lastRunAt: string;
  lastStatus?: "success" | "running" | "failed";
  history: Array<{ id: string; ranAt: string; status: "success" | "failed"; summary: string }>;
}

/** One routine owned by a bot or group, as shown in the inspector's scheduled-task list. */
export interface BotRoutine {
  id: string;
  name: string;
  prompt?: string;
  scheduleKind: "cron" | "interval" | "event";
  /** Cron expressions (one routine may fire on several schedules). */
  cronExpressions: string[];
  intervalSeconds: number | null;
  triggerConfig?: Record<string, unknown> | null;
  enabled: boolean;
  nextRunAt: string | null;
  lastRunAt?: string | null;
}

export interface RoutineWebhookDetail {
  webhookId: string;
  routineId: string;
  sourceKind: string;
  publicUrl?: string | null;
  callbackUrl: string;
  legacyCallbackUrl?: string | null;
  authorizationHeader?: string | null;
  bearerToken?: string | null;
  key?: string | null;
  enabled: boolean;
  status: string;
  statusMessage?: string | null;
  lastTriggeredAt?: string | null;
}

export interface AutomationWebhookSubscription {
  id: string;
  sourceKind: string;
  name: string;
  routineId: string;
  routineName?: string | null;
  botId?: string | null;
  botName?: string | null;
  channelId?: string | null;
  channelName?: string | null;
  callbackUrl: string;
  configuration: Record<string, unknown>;
  status: string;
  statusMessage?: string | null;
  hasSigningSecret: boolean;
  enabled: boolean;
  lastTriggeredAt?: string | null;
  createdAt?: string | null;
}

export interface CreateAutomationWebhookInput {
  sourceKind: string;
  name: string;
  routineId: string;
  secret?: string;
  configuration?: Record<string, unknown>;
  enabled?: boolean;
}

export interface UpdateAutomationWebhookInput {
  name?: string;
  configuration?: Record<string, unknown>;
  enabled?: boolean;
  secret?: string;
}

export interface CalendarFeedConfig {
  icalUrl: string;
  caldavUrl: string;
  enabled: boolean;
  lastSyncedAt: string;
}

export const LIBRARY_SCOPES = [
  "all",
  "notes",
  "user_sent",
  "bot_sent",
  "archived",
  "trash",
] as const;

export const LIBRARY_SORTS = [
  "recent",
  "created",
  "opened",
] as const;

export const LIBRARY_SYSTEM_TAG_KEYS = [
  "sys:doc",
  "sys:slides",
  "sys:sheet",
  "sys:image",
  "sys:site_code",
  "sys:media",
  "sys:archive",
  "sys:deliverable",
  "sys:linked",
] as const;

export type LibraryScope = (typeof LIBRARY_SCOPES)[number];
export type LibrarySort = (typeof LIBRARY_SORTS)[number];
export type LibrarySystemTagKey = (typeof LIBRARY_SYSTEM_TAG_KEYS)[number];

export type LibraryOutcomeRelation =
  | "self"
  | "child"
  | "parent_note"
  | "attachment"
  | "deliverable"
  | "receipt"
  | "manual";

export interface LibraryNoteChildSummary {
  outcomeCount: number;
  deliverableCount: number;
}

export interface LibraryEntryBotView {
  id: string;
  name: string;
  avatarColor: string;
  icon?: string | null;
  avatarUrl?: string | null;
  hasAvatar: boolean;
  updatedAt: string;
}

export interface LibraryFileMetaView {
  fileName: string;
  mimeType: string;
  byteSize: number;
}

export interface LibraryLinkedOutcomeView {
  id: string;
  title: string;
  kind: string;
  status: string;
  relation: LibraryOutcomeRelation;
  removable: boolean;
}

export interface LibraryEntryView {
  kind: "note" | "file";
  id: string;
  sourceKind: string;
  origin: "user" | "bot";
  title: string;
  searchSnippet: string;
  assetSha256: string | null;
  assetRef: string | null;
  file: LibraryFileMetaView | null;
  outputFileUrl: string | null;
  canMaterialize: boolean;
  outcomeId: string | null;
  outcomeRevision: number | null;
  outcomeStatus: string | null;
  canRestore: boolean;
  canDeletePermanently: boolean;
  channelId: string | null;
  channelMessageId: string | null;
  channelAvailable: boolean;
  botId: string | null;
  bot: LibraryEntryBotView | null;
  systemTags: LibrarySystemTagKey[];
  tags: string[];
  linkedOutcomes: LibraryLinkedOutcomeView[];
  noteChildSummary: LibraryNoteChildSummary | null;
  pinnedAt: string | null;
  lastOpenedAt: string | null;
  trashedAt: string | null;
  trashPurgeAt: string | null;
  archivedAt: string | null;
  archivePurgeAt: string | null;
  createdAt: string;
  updatedAt: string;
  /** Full Markdown body hydrated by `GET /api/v0/library/entries/{eid}` for `kind = "note"`. */
  noteContent?: string | null;
  /** Whether the note summary is synced into user memory (`kind = "note"`). */
  syncToMemory?: boolean | null;
}

export interface LibraryNoteMentionBotResult {
  ok: boolean;
  channelId: string;
  messageId: string;
  targetBotId: string;
  botName: string;
}

export interface LibraryNoteTodoDraft {
  title: string;
  description?: string | null;
  dueAt?: string | null;
  urgency?: "low" | "normal" | "high";
}

export interface LibraryNoteGenerateTodosResult {
  mode: "direct" | "ai";
  extractionSource: "direct" | "ai" | "heuristic_fallback";
  created: Array<{
    id: string;
    title: string;
    kind: string;
    status: string;
  }>;
  drafts: LibraryNoteTodoDraft[];
  entry: LibraryEntryView;
}

export interface LibraryTagFacetView {
  key: string;
  kind: "system" | "custom";
  count: number;
}

export interface LibraryScopeCounts {
  all: number;
  notes: number;
  userSent: number;
  botSent: number;
  archived: number;
  trash: number;
}

export interface LibraryListParams {
  scope?: LibraryScope;
  tags?: readonly string[];
  q?: string;
  botId?: string;
  outcomeId?: string;
  includeChildOutcomes?: boolean;
  sort?: LibrarySort;
  cursor?: string;
  limit?: number;
  signal?: AbortSignal;
}

export interface LibraryListResponse {
  items: LibraryEntryView[];
  nextCursor: string | null;
  facets: LibraryTagFacetView[];
  scopeCounts: LibraryScopeCounts;
  hiddenBotIds?: string[];
}

export interface LibraryRecentResponse {
  items: LibraryEntryView[];
  total: number;
}

export interface LibraryPreferencesView {
  hiddenBotIds: string[];
}

export interface LibraryOutcomeSearchItem {
  id: string;
  title: string;
  kind: string;
  status: string;
}

export interface LibraryItem {
  id: string;
  name: string;
  kind: "pdf" | "spreadsheet" | "doc" | "image" | "code";
  sizeLabel: string;
  sourceLabel: string;
  pinned: boolean;
  trashed: boolean;
  archived?: boolean;
  updatedAt: string;
  botId?: string | null;
  assetSha256?: string | null;
  mimeType?: string | null;
  trashPurgeAt?: string | null;
  archivePurgeAt?: string | null;
}

export interface ForwardLibraryItemResult {
  ok: boolean;
  channelId: string;
  messageId: string;
  targetBotId: string;
  entry: LibraryItem;
  entryView?: LibraryEntryView;
}

export type ToolCatalogMode = "auto" | "pin" | "lazy";
export type ToolApprovalPolicy = "allow" | "ask" | "block";

export type OpenApiAuthConfigInput =
  | { type: "none" }
  | { type: "bearer"; token: string }
  | { type: "api_key_header"; header_name: string; value: string }
  | { type: "api_key_query"; param_name: string; value: string }
  | { type: "oauth2"; access_token: string };

export interface OpenApiImportOptions {
  baseUrlOverride?: string;
  auth?: OpenApiAuthConfigInput;
  allowPrivateEndpoint?: boolean;
}

export interface ConnectPipedreamInput {
  appSlug: string;
  clientId?: string;
  clientSecret?: string;
  projectId?: string;
  environment?: string;
  apiBaseUrl?: string;
  remoteMcpUrl?: string;
}

export interface ConnectComposioInput {
  mode?: "personal_mcp" | "managed_catalog";
  apiKey?: string;
  mcpUrl?: string;
  apiBaseUrl?: string;
}

export type ManagedCatalogCredentialSource = "saved" | "env" | "none";

export interface ManagedCatalogPipedreamStatus {
  configured: boolean;
  source: ManagedCatalogCredentialSource;
  projectId: string;
  clientId: string;
  hasClientSecret: boolean;
  environment: string;
  apiBaseUrl: string;
  remoteMcpUrl: string;
}

export interface ManagedCatalogComposioStatus {
  configured: boolean;
  source: ManagedCatalogCredentialSource;
  mode: "personal_mcp" | "managed_catalog";
  hasApiKey: boolean;
  mcpUrl: string;
  apiBaseUrl: string;
}

export interface ManagedCatalogConfigView {
  pipedream: ManagedCatalogPipedreamStatus;
  composio: ManagedCatalogComposioStatus;
}

export interface ManagedCatalogConfigUpdate {
  pipedream?: {
    clientId?: string;
    clientSecret?: string;
    projectId?: string;
    environment?: string;
    apiBaseUrl?: string;
    remoteMcpUrl?: string;
    clear?: boolean;
  };
  composio?: {
    mode?: "personal_mcp" | "managed_catalog";
    apiKey?: string;
    mcpUrl?: string;
    apiBaseUrl?: string;
    clear?: boolean;
  };
}

export interface PipedreamAppSummary {
  nameSlug: string;
  name: string;
  description?: string | null;
  authType?: string | null;
}

export interface PipedreamConnectTokenResult {
  token: string;
  connectLinkUrl: string;
  expiresAt: string;
}

export interface ComposioAppSummary {
  key: string;
  name: string;
  description?: string | null;
}

export interface ComposioInitiateResult {
  redirectUrl: string | null;
}

export type OnlineAppInstallKind =
  | "remote_free"
  | "remote_key"
  | "local_package"
  | "github_package"
  | "pipedream_oauth"
  | "composio_oauth"
  /** No recipe BotSeat can run (other runtimes, docker, hosted-only). */
  | "unsupported";

export interface OnlineDirectoryField {
  key: string;
  label: string;
  description?: string | null;
  target: "header" | "env";
  headerName?: string | null;
  valueTemplate?: string | null;
  required: boolean;
  secret: boolean;
  /** Plain (non-secret) value the form is prefilled with, e.g. `127.0.0.1`. */
  defaultValue?: string | null;
}

export interface OnlineDirectoryApp {
  id: string;
  source: "mcp_registry" | "modelscope" | "github_community" | "pipedream" | "composio";
  title: string;
  titleZh?: string | null;
  description: string;
  descriptionZh?: string | null;
  version: string;
  iconUrl?: string | null;
  websiteUrl?: string | null;
  repositoryUrl?: string | null;
  installKind: OnlineAppInstallKind;
  endpointUrl?: string | null;
  packageCommand?: string | null;
  packageArgs?: string[];
  packageUrl?: string | null;
  requiresLocalConfirm?: boolean;
  appSlug?: string | null;
  fields: OnlineDirectoryField[];
  installed: boolean;
  /** List card only: the install recipe must be fetched via `getOnlineDirectoryApp` first. */
  needsDetail?: boolean;
}

export interface OnlineDirectoryPage {
  items: OnlineDirectoryApp[];
  nextCursor: string | null;
  hasMore: boolean;
  sources: string[];
  /** Sources that errored while others still returned results. */
  failedSources?: string[];
}

/** Per-source app count of the online market, cached server-side and refreshed daily. */
export interface OnlineDirectorySourceCount {
  source: "mcp_registry" | "modelscope" | "github_community" | "pipedream" | "composio";
  /** `null` while the source has not been counted yet. */
  count: number | null;
  /** True when counting stopped at the crawl limit (actual catalog is larger, e.g. `100,000+`). */
  capped?: boolean;
}

export interface OnlineDirectoryStats {
  /** Sum of the known per-source counts (one app can be listed by several sources). */
  total: number;
  /** True when at least one counted source stopped at the crawl limit. */
  capped?: boolean;
  sources: OnlineDirectorySourceCount[];
  /** Last time every source was counted successfully; `null` before the first full refresh. */
  updatedAt: string | null;
  /** A background recount is running; a later call returns fresher numbers. */
  refreshing: boolean;
}

export interface InstallOnlineAppInput {
  app: OnlineDirectoryApp;
  values?: Record<string, string>;
  confirmLocalPackage?: boolean;
}

export interface PluginUsageTip {
  title: string;
  titleEn?: string;
  prompt: string;
  promptEn?: string;
}

export interface DingTalkAccount {
  userName: string;
  corpName: string;
}

export interface DingTalkAuthorization {
  url: string;
  userCode: string;
  stage: "device" | "pat";
}

export interface DingTalkPromptOption {
  value: string;
  label: string;
  selected: boolean;
}

export interface DingTalkPrompt {
  id: string;
  kind: "scope" | "domains";
  options: DingTalkPromptOption[];
}

export interface DingTalkOrganizationAccess {
  documentationUrl: string;
  code: "cli_access_required";
}

export interface DingTalkOperation {
  kind: "install" | "upgrade" | "authenticate";
  id: string;
  status: "running" | "succeeded" | "failed" | "cancelled";
  authorization?: DingTalkAuthorization;
  prompt?: DingTalkPrompt;
  organizationAccess?: DingTalkOrganizationAccess;
  error?: string;
}

export type DingTalkUpdateCheckState = "current" | "available" | "unavailable";

export interface DingTalkStatus {
  computer: string;
  installed: boolean;
  version: string | null;
  connection: "connected" | "disconnected" | "unknown";
  updateCheck: DingTalkUpdateCheckState;
  updateAvailable: boolean;
  latestVersion: string | null;
  account?: DingTalkAccount;
  error?: string;
  updateError?: string;
  operation?: DingTalkOperation;
}

export interface DingTalkActionInput {
  action: "install" | "upgrade" | "authenticate" | "cancel" | "respond";
  operationId?: string;
  promptId?: string;
  values?: string[];
}

export interface PluginItem {
  id: string;
  name: string;
  source: "marketplace" | "mcp" | "pipedream" | "composio" | "openapi" | "enterprise_private";
  description: string;
  installed: boolean;
  connected: boolean;
  authKind: "oauth" | "qr" | "api_key" | "none";
  enterpriseLocked?: boolean;
  enterpriseManaged?: boolean;
  sourceOrigin?: string;
  credentialMode?: string;
  revokedByPolicy?: boolean;
  canUninstall?: boolean;
  version: string;
  /** Fixed marketplace category (see `PLUGIN_CATEGORY_IDS`). */
  category?: PluginCategoryId;
  featured?: boolean;
  /** English copy when the server ships localized text; `name`/`description` hold zh-CN. */
  nameEn?: string;
  descriptionEn?: string;
  toolCount?: number;
  skillCount?: number;
  connectionCount?: number;
  /** Aggregate status of the caller's connections; `null` when none exist yet. */
  connectionStatus?: PluginConnectionState | null;
  personalModeOnly?: boolean;
  /** Plugin author / publisher; built-in plugins are authored by "BotSeat". */
  author?: string | null;
  /** True when the plugin is not a built-in BotSeat official plugin. */
  thirdParty?: boolean;
  /** Package-provided icon (`data:image/...` or https URL); built-ins use bundled icons. */
  logoUrl?: string | null;
  hasStorage?: boolean;
  storageCapabilities?: StorageCapabilities | null;
  usageTips?: PluginUsageTip[];
}

export const PLUGIN_CATEGORY_IDS = [
  "messaging",
  "office",
  "notification",
  "developer",
  "storage",
  "smart_home",
  "maps",
  "security",
  "custom",
] as const;

export type PluginCategoryId = (typeof PLUGIN_CATEGORY_IDS)[number];

export type PluginConnectionState = "ready" | "needs_auth" | "error" | "revoked" | "disconnected";

export interface PluginSetupField {
  name: string;
  label?: string | null;
  required: boolean;
  secret: boolean;
  default?: unknown;
  environment?: string | null;
  format?: string | null;
  description?: string | null;
  /** Neutral example shown inside the empty input. */
  placeholder?: string | null;
  /** Per-locale overrides (keyed by `zh-CN`) shipped by the plugin directory's `locales/`. */
  i18n?: Record<string, PluginSetupFieldText>;
}

export interface PluginSetupFieldText {
  label?: string | null;
  description?: string | null;
  placeholder?: string | null;
}

export interface PluginConnectorOAuthSummary {
  registration?: "dynamic" | "manual";
  clientType?: string;
  tokenEndpointAuthMethod?: string;
  supportsLoopbackRedirect?: boolean;
  authorizationEndpoint?: string;
  tokenEndpoint?: string;
  scope?: string;
}

export interface PluginConnectorSummary {
  id: string;
  transport: "http" | "stdio" | "builtin";
  auth: "none" | "oauth" | "token";
  oauth?: PluginConnectorOAuthSummary | null;
  endpoint?: string | null;
  setupFields: PluginSetupField[];
  setupInstructions?: string | null;
  setupInstructionsI18n?: Record<string, string>;
  hasDeviceLink: boolean;
  hasNotifications: boolean;
  notificationsSupportsPriority?: boolean;
  hasMessaging: boolean;
  hasStorage?: boolean;
  storageCapabilities?: StorageCapabilities | null;
  usageTips?: PluginUsageTip[];
}

export type StorageProviderKind =
  | "cloud_drive"
  | "nas"
  | "network_fs"
  | "photos"
  | "webdav"
  | "onedrive"
  | "google_drive"
  | "baidu_netdisk"
  | "aliyun_drive"
  | "dropbox"
  | "box"
  | "alist"
  | "nextcloud"
  | "synology"
  | "fnos"
  | "smb"
  | "nfs"
  | "s3"
  | "custom";

export interface StorageCapabilities {
  list: boolean;
  read: boolean;
  write: boolean;
  mkdir: boolean;
  move: boolean;
  delete: boolean;
  search: boolean;
  thumbnails: boolean;
  multiRoot: boolean;
  scopedDirectoryGrant: boolean;
  exportableDocs: boolean;
}

export interface StorageRoot {
  id: string;
  name: string;
  kind: string;
  readOnly: boolean;
}

export interface StorageExportFormat {
  mimeType: string;
  extension: string;
  label: string;
}

export interface StorageEntry {
  id: string;
  rootId: string;
  parentId?: string | null;
  name: string;
  path?: string | null;
  isDir: boolean;
  mimeType?: string | null;
  byteSize?: number | null;
  modifiedAt?: string | null;
  hasThumbnail: boolean;
  exportFormats?: StorageExportFormat[];
}

export interface StorageListResult {
  rootId: string;
  parentId?: string | null;
  entries: StorageEntry[];
  nextCursor?: string | null;
}

export interface StorageScope {
  rootId: string;
  folderId?: string | null;
  path?: string | null;
  label?: string | null;
}

export type StoragePermission = "list" | "read" | "write" | "delete";

export interface StorageBotGrant {
  connectionId: string;
  botId: string;
  permissions: StoragePermission[];
  allowedScopes: StorageScope[];
  requireWriteApproval: boolean;
  updatedAt?: string;
}

export interface StorageBotAccessSnapshot {
  connectionId: string;
  pluginKey: string;
  accountLabel: string;
  capabilities: StorageCapabilities;
  enterpriseLocked?: boolean;
  grants: StorageBotGrant[];
}

export interface ComposerStorageConnection {
  connectionId: string;
  pluginKey: string;
  pluginName: string;
  accountLabel: string;
  providerKind: StorageProviderKind;
  capabilities: StorageCapabilities;
  icon?: string | null;
}

export interface StorageImportRequestItem {
  clientItemId: string;
  rootId: string;
  itemId: string;
  name?: string;
  exportMimeType?: string;
}

export interface StorageImportItemResult {
  clientItemId: string;
  rootId: string;
  itemId: string;
  ok: boolean;
  asset?: UploadedAssetMeta;
  error?: { code: string; message: string };
}

export interface StorageImportBatchResult {
  results: StorageImportItemResult[];
}

export interface PluginManifestSummary {
  key: string;
  version: string;
  setupFields: PluginSetupField[];
  connectors: PluginConnectorSummary[];
}

export interface PluginInstallationRecord {
  id: string;
  pluginKey: string;
  version: string;
  status: string;
  manifest: PluginManifestSummary;
}

export interface PluginDeviceLinkState {
  status?: string;
  sessionId: string;
  challengeGeneration?: number;
  qrCodeDataUrl?: string | null;
  pairingUrl?: string | null;
  expiresAt?: string | null;
  instructions?: string | null;
}

export type OAuthCallbackMode = "auto" | "desktop" | "server" | "manual";
export type ResolvedOAuthCallbackMode = "desktop" | "server" | "manual";

export interface PluginConnection {
  id: string;
  pluginKey: string;
  accountLabel: string;
  status: PluginConnectionState;
  lastError: string | null;
  values: Record<string, unknown>;
  secretsConfigured: Record<string, boolean>;
  deviceLink: PluginDeviceLinkState | null;
  instructions?: string | null;
  oauthCallbackMode?: OAuthCallbackMode;
  resolvedOAuthCallbackMode?: ResolvedOAuthCallbackMode;
  oauthLoopbackPort?: number;
  manualCallbackUrl?: string;
  callbackUrl?: string | null;
  supportsWorkWebhook?: boolean;
  webhookPath?: string | null;
  webhookUrl?: string | null;
  webhookReceivedAt?: string | null;
}

/** Calendar of a connected Google account (Spec 012.1 external overlay). */
export interface ExternalCalendarSummary {
  id: string;
  name: string;
  primary: boolean;
}

export interface ExternalCalendarUnavailable {
  code: string;
  message: string;
}

/** Read-only `external_event` time item from `/api/v0/schedule/external`. */
export interface ExternalCalendarItem {
  id: string;
  kind: "external_event";
  title: string;
  /** null for all-day items; see `startDate`. */
  start: string | null;
  startDate?: string;
  end: string;
  allDay: boolean;
}

/** Device location fix submitted to `PUT /api/v0/location` (Spec 012.1 req 8). */
export interface DeviceLocationFix {
  latitude: number;
  longitude: number;
  accuracyMeters?: number | null;
  capturedAt: string;
  device: "phone" | "computer";
}

/** Server state returned by `GET/PUT/DELETE /api/v0/location*`. */
export interface UserLocationStateView {
  sharing: {
    enabled: boolean;
    revision: string;
  };
  location: DeviceLocationFix | null;
}

export interface PluginManagementSnapshot {
  installations: PluginInstallationRecord[];
  connections: PluginConnection[];
  /** Validated, not-yet-installed packages (Spec 012.1 plugin studio). */
  drafts?: PluginDraftView[];
  /** Remote plugin catalogs (Spec 012.1 plugin sources). */
  sources?: PluginSourceView[];
}

/** Server `plugin_drafts` row. `manifest` is the full `plugin.json`. */
export interface PluginDraftView {
  id: string;
  pluginKey: string;
  sourceKind: string;
  manifest: Record<string, unknown>;
  archiveSha256: string | null;
  validationErrors: unknown[];
  status: string;
  createdAt: string;
  updatedAt: string;
  /** Spec 010.6: Detected import format (`botseat`, `cursor-plugin`, `agent-plugin`). */
  format?: "botseat" | "cursor-plugin" | "agent-plugin";
  /** Spec 010.6: Non-fatal import warnings (e.g. skipped shell hooks or stripped upstream OAuth client). */
  warnings?: string[];
  /** Spec 010.6: Relative paths of supporting non-manifest files bundled in the draft archive. */
  files?: string[];
  /** Spec 010.6: Human-readable diff against an already-installed plugin of the same key. */
  changes?: string[];
}

/** Server `plugin_sources` row; `catalogCache` holds the last refreshed catalog JSON. */
export interface PluginSourceView {
  id: string;
  name: string;
  kind: string;
  url: string;
  enabled: boolean;
  lastSyncedAt: string | null;
  catalogCache: unknown;
  createdAt: string;
  updatedAt: string;
}

export interface PluginConnectionConfiguration {
  connectionId: string;
  pluginKey: string;
  accountLabel: string;
  status: PluginConnectionState;
  values: Record<string, unknown>;
  secretsConfigured: Record<string, boolean>;
  instructions?: string | null;
  oauthCallbackMode?: OAuthCallbackMode;
  resolvedOAuthCallbackMode?: ResolvedOAuthCallbackMode;
  oauthLoopbackPort?: number;
  manualCallbackUrl?: string;
  callbackUrl?: string | null;
  supportsWorkWebhook?: boolean;
  webhookPath?: string | null;
  webhookUrl?: string | null;
  webhookReceivedAt?: string | null;
}

export type PluginSecretEditMode = "keep" | "replace" | "clear";

export interface PluginSecretEdit {
  mode: PluginSecretEditMode;
  value?: string;
}

export interface ConfigureConnectionRequest {
  values: Record<string, unknown>;
  secrets: Record<string, PluginSecretEdit>;
  accountLabel?: string;
  oauthCallbackMode?: OAuthCallbackMode;
  oauthLoopbackPort?: number;
}

export interface PluginConnectionStatusItem {
  id: string;
  pluginKey: string;
  accountLabel: string;
  status: PluginConnectionState;
  lastError: string | null;
  deviceLink: PluginDeviceLinkState | null;
  supportsWorkWebhook?: boolean;
  webhookPath?: string | null;
  webhookUrl?: string | null;
  webhookReceivedAt?: string | null;
}

export interface PluginTestResult {
  ok: boolean;
  message?: string | null;
  connection?: PluginConnection;
}

export interface PluginDeviceLinkPollRequest {
  action: "start" | "poll" | "rotate" | "finish";
  sessionId?: string;
  qrCodeDataUrl?: string;
  ttlSeconds?: number;
  linked?: boolean;
}

export interface PluginDeviceLinkPollResult {
  status: "pending" | "ready" | "expired" | "stale" | "idle";
  deviceLink: PluginDeviceLinkState | null;
}

export interface SlackChromeProfileSummary {
  profileDir: string;
  profileName: string;
  origins: string[];
  workspaceDomains: string[];
}

export interface SlackChromeDiscoverResult {
  available: boolean;
  reason?: string | null;
  message?: string | null;
  machineId?: string | null;
  machineLabel?: string | null;
  chromeInstalled: boolean;
  slackProfiles: SlackChromeProfileSummary[];
}

export interface SlackDiscoveredWorkspace {
  teamId: string;
  teamName: string;
  domain: string;
  url?: string | null;
}

export interface SlackChromeConnectRequest {
  machineId?: string;
  profileDir?: string;
  workspaceDomain?: string;
  approvalId?: string;
  selectionToken?: string;
}

export interface SlackChromeConnectResult {
  status: "approval_required" | "select_workspace" | "ready";
  approvalId?: string;
  machineId?: string;
  machineLabel?: string;
  origins?: string[];
  selectionToken?: string;
  workspaces?: SlackDiscoveredWorkspace[];
  connection?: PluginConnection;
  workspace?: {
    teamId: string;
    teamName: string;
    userId: string;
    userName: string;
  };
  message?: string;
}

export interface DshPairRequest {
  hostUrl: string;
  username: string;
  password: string;
}

export interface DshPairResult {
  ok?: boolean;
  paired: boolean;
  connection?: PluginConnection;
  webhookUrl?: string | null;
}

export interface StartPluginOAuthRequest {
  authorizationEndpoint?: string;
  tokenEndpoint?: string;
  clientId?: string;
  redirectUri?: string;
  scope?: string;
  state?: string;
  oauthCallbackMode?: OAuthCallbackMode;
  force?: boolean;
}

export interface StartPluginOAuthResult {
  authorizationUrl: string;
  state: string;
  codeChallengeMethod?: string;
  oauthCallbackMode?: ResolvedOAuthCallbackMode;
  redirectUri?: string;
}

export interface PluginOAuthCallbackRequest {
  state: string;
  code?: string;
  error?: string;
  errorDescription?: string;
  redirectUri?: string;
  oauthCallbackMode?: ResolvedOAuthCallbackMode;
  iss?: string;
}

export interface ManualPluginAuthRequest {
  callbackUrl?: string;
  accessToken?: string;
  refreshToken?: string;
}

export interface PluginOAuthExchangeResult {
  authenticated: boolean;
  cancelled?: boolean;
  error?: string;
  errorDescription?: string;
  connection?: PluginConnection;
}

export type PluginNotificationCategory = "action" | "result" | "todo" | "message";
export type PluginNotificationMessageLevel = "final_only" | "all";

export interface PluginNotificationSubscription {
  enabled: boolean;
  categories: PluginNotificationCategory[];
  messageLevel: PluginNotificationMessageLevel;
  lastSuccessAt?: string | null;
  lastError?: string | null;
}

export interface PluginNotificationTestOutcome {
  sent: boolean;
  retryable: boolean;
  retryAfterSeconds?: number | null;
  error?: string | null;
}

export interface PluginMessagingBinding {
  id: string;
  platform: string;
  connectionId: string;
  botId: string;
  enabled: boolean;
  replyWindowHours: number | null;
  reminderEnabled: boolean;
  reminderTime: string;
  timeZone: string;
  updatedAt?: string | null;
}

export interface PluginMessagingDiagnostics {
  lastInboundAt: string | null;
  lastReminderAt: string | null;
  lastReminderOutcome: string | null;
  knownPeers: number;
}

export interface PluginMessagingBindingView {
  supported: boolean;
  platform: string | null;
  replyWindowHours: number | null;
  binding: PluginMessagingBinding | null;
  diagnostics: PluginMessagingDiagnostics;
}

export interface UpsertPluginMessagingBindingRequest {
  botId: string;
  enabled: boolean;
  replyWindowHours?: number | null;
  reminderEnabled?: boolean;
  reminderTime?: string | null;
  timeZone?: string;
}

/** `{ en, zhCn }` localized text pair returned by the plugin center. */
export interface PluginLocalizedTextView {
  en: string;
  zhCn?: string | null;
}

export interface LazyToolEntry {
  /** `<pluginKey>:<toolName>` identifier used by the approval / catalog-mode APIs. */
  name: string;
  source: "MCP" | "Pipedream" | "Composio" | "OpenAPI";
  access: "read" | "write";
  catalogMode: ToolCatalogMode;
  approval: ToolApprovalPolicy;
  /** Spec 005.4 display fields (absent on older servers). */
  pluginKey?: string;
  toolName?: string;
  pluginName?: PluginLocalizedTextView | null;
  title?: PluginLocalizedTextView | null;
  summary?: PluginLocalizedTextView | null;
  description?: string | null;
  risk?: "read" | "write" | "destructive";
  /** True when the owner stored their own approval / loading choice (smart mode is off for this tool). */
  approvalCustomized?: boolean;
  catalogModeCustomized?: boolean;
}

export interface PluginCenterSnapshot {
  plugins: PluginItem[];
  lazyThreshold: number;
  tools: LazyToolEntry[];
  managed?: boolean;
  policyStatus?: "synced" | "unavailable";
  policyVersion?: number | null;
  allowCustomMcp?: boolean;
  allowCustomPluginSources?: boolean;
}

export interface PluginSkillSummary {
  id: string;
  botId?: string | null;
  slug: string;
  name: string;
  description?: string | null;
  sourcePluginId?: string | null;
  body?: string;
  updatedAt?: string;
}

export interface PluginSkillInput {
  name: string;
  description?: string | null;
  body: string;
  /** Only honored on create; `null` makes the skill shared by every Bot. */
  botId?: string | null;
}

// ============================================================================
// Spec 012 Task 2.3 — Settings, VNC Takeover, Live Voice, Shortcuts & Notify
// ============================================================================

export type SandboxMode = "none" | "os-sandbox" | "docker" | "local-vm" | "e2b" | "daytona" | "boat" | "wuying";

export interface ModelProviderItem {
  id: string;
  name: string;
  presetKey: string;
  baseUrl: string;
  defaultModel: string;
  thinkingLevel: "off" | "low" | "medium" | "high";
  enabled: boolean;
  lastTestedStatus?: "ok" | "error" | null;
}

export interface TokenUsageSnapshot {
  status: "ready" | "syncing" | "unavailable";
  periodLabel: string;
  inputTokens?: number | null;
  outputTokens?: number | null;
  totalRequests?: number | null;
  quotaLabel?: string | null;
}

export interface WebProviderItem {
  id: string;
  name: string;
  category: "search" | "fetch" | "browser";
  endpoint: string;
  enabled: boolean;
  enterpriseLocked?: boolean;
}

export interface ServerRuntimeConfig {
  sandboxMode: SandboxMode;
  cloudDesktopResolution: "1280x800" | "1440x900" | "1920x1080";
  remoteAccessMode: "local" | "proxy" | "tailscale";
  instanceVersion: string;
  desktopVersion: string;
  updateTrack: "stable" | "beta";
}

export interface SettingsWorkspaceSnapshot {
  modelProviders: ModelProviderItem[];
  tokenUsage: TokenUsageSnapshot;
  voiceNotes: {
    enabled: boolean;
    autoTranscribe: boolean;
    language: string;
    modelName?: string | null;
  };
  serverRuntime: ServerRuntimeConfig;
  webProviders: WebProviderItem[];
  notifications: {
    enabled: boolean;
    throttleSeconds: number;
    soundEnabled: boolean;
    onlyWhenUnfocused: boolean;
  };
  localComputer: {
    deviceName: string;
    screenControlAuthorized: boolean;
  };
}

/** One-time VNC grant issued by `POST /api/bots/{botId}/screen/vnc-ticket`. */
export interface ScreenVncTicket {
  /** Server-relative WebSocket path, e.g. `/api/v0/bots/{botId}/screen/vnc`. */
  path: string;
  /** WebSocket subprotocols carrying the single-use ticket (`botseat-vnc`, `ticket.<token>`). */
  protocols: string[];
  /** RFB password for the live session. */
  password: string;
  expiresInMs: number;
}

/** Control lease returned by `POST /api/bots/{botId}/screen/takeover`. */
export interface ScreenControlSession {
  id: string | null;
  generation: number;
  active: boolean;
  controlPending?: boolean;
}

export interface ScreenTakeoverResult {
  controlSession: ScreenControlSession;
  ignored: boolean;
}

export interface ScreenTakeoverInput {
  active: boolean;
  controlId: string;
  generation?: number;
  renew?: boolean;
  force?: boolean;
}

export interface NotificationRequestPayload {
  channelId: string;
  messageId?: string;
  threadId?: string;
  title: string;
  body: string;
  forceWhenFocused?: boolean;
}

export interface NotificationDispatchResult {
  shown: boolean;
  suppressedReason?: string | null;
}

export interface NotificationClickPayload {
  channelId: string;
  messageId?: string;
  threadId?: string;
}

// ============================================================================
// Spec 012 Phase 3 — Rich-Media Attachments & Durable Send Queue (FP-085)
// ============================================================================

export interface ChatAttachmentRef {
  id: string;
  sha256?: string;
  name: string;
  mimeType: string;
  byteSize: number;
  url?: string;
  previewText?: string;
  bytes?: Uint8Array;
}

export interface StagedAttachmentRef {
  storageKind?: "staged" | "preuploaded";
  stagingId?: string;
  name: string;
  mimeType: string;
  byteSize: number;
  sha256?: string;
  uploadedAssetSha256?: string;
}

export interface DurableSendEntry {
  delegationRecipientId?: string;
  nonce: string;
  channelId: string;
  content: string;
  replyToId?: string | null;
  /** Snapshot of the quoted message persisted with the send so the quote survives delivery. */
  replyPreview?: ReplyQuoteSnapshot | null;
  attachments: StagedAttachmentRef[];
  status: "queued" | "uploading" | "sending" | "failed" | "permanent_error";
  retryCount: number;
  nextAttemptAt: number;
  createdAt: string;
  lastError?: string | null;
}

export interface DurableSendJournal {
  version: 1;
  items: DurableSendEntry[];
}

/** Matches Spec 004 `POST /api/v0/assets` response contract (`assets/http.rs`). */
export interface UploadedAssetMeta {
  sha256: string;
  byteSize: number;
  mimeType: string;
  fileName?: string | null;
  refCount?: number;
  url?: string;
}

export interface PreviewDocumentTarget {
  libraryItemId?: string;
  gallery?: PreviewDocumentTarget[];
  onReply?: () => void;
  id: string;
  assetSha256?: string;
  name: string;
  mimeType: string;
  sizeLabel?: string;
  sourceLabel?: string;
  url?: string;
  bytes?: Uint8Array;
  textContent?: string;
  /** Raw HTML source rendered inside the isolated `/api/v0/html-shell` preview modal. */
  htmlSource?: string;
}

// ============================================================================
// First-run onboarding — inference provider setup & first bot creation
// (`/api/v0/inference-provider-presets`, `/api/v0/server-settings`, `/api/v0/bots`)
// ============================================================================

export type InferenceApiFormat =
  | "openai-completions"
  | "openai-responses"
  | "openai-codex-responses"
  | "anthropic-messages"
  | "google-generative-ai"
  | "google-interactions";

export interface LocalInferenceEndpoint {
  baseUrl: string;
  presetIds: string[];
  modelIds: string[];
}

export interface InferenceProviderPreset {
  id: string;
  group: "vendor" | "cloud" | "relay" | "local";
  name: string;
  icon: string;
  catalog?: string | null;
  endpoints: {
    openaiCompletions?: string;
    openaiResponses?: string;
    anthropicMessages?: string;
  };
  keyPolicy: "required" | "optional" | "no_key";
  keyUrl: string;
}

export interface ProviderAuthSession {
  sessionId: string;
  providerId: string;
  method: "oauth" | "api_key";
  status: "waiting" | "running" | "connected" | "failed" | "cancelled";
  authorizationUrl?: string;
  deviceCode?: string;
  prompt?: { kind: string; message: string; options?: string[] };
  notices: { title: string; url?: string }[];
  messages: string[];
  error?: string;
}

export interface InferenceProviderView {
  presetId?: string | null;
  configured?: boolean;
  id: string;
  displayName: string;
  apiFormat: string;
  baseUrl: string;
  icon: string;
  authKind: "api_key" | "oauth" | "none" | string;
  isCustom: boolean;
  connected: boolean;
  enabled: boolean;
  recommendedModels?: string[];
}

export interface InferenceModelOption {
  id: string;
  name: string;
  contextWindow?: number | null;
  reasoningLevels?: string[];
}

export interface InferenceSelection {
  providerId: string;
  modelId: string;
  reasoning: string;
  contextWindowLimit?: number | null;
  compactionThresholdPercent?: number | null;
}

export interface InferenceSettingsView {
  inference: InferenceSelection | null;
  providers: InferenceProviderView[];
  models: InferenceModelOption[];
  modelProviderId: string;
}

export interface ConnectInferenceProviderInput {
  providerId?: string;
  presetId?: string;
  name?: string;
  apiFormat?: InferenceApiFormat;
  baseUrl?: string;
  apiKey?: string;
  noAuth?: boolean;
}

export interface ConnectedInferenceProvider {
  id: string;
  displayName: string;
  models: InferenceModelOption[];
}

export interface InferenceTestResult {
  rejected?: boolean;
  ok: boolean;
  providerId: string;
  modelId: string;
  latencyMs?: number;
  error?: string;
}

export interface CreateBotInput {
  name: string;
  title?: string;
  description?: string;
  instructions?: string;
  icon?: string;
  color?: string;
}

export interface CreateBotResult {
  bot: BotSummary;
  dmChannelId?: string | null;
}

export interface DeleteBotResult {
  ok: boolean;
  botId: string;
  archivedLibraryFiles: number;
  archivePurgeAt?: string | null;
}

export interface ClearBotHistoryResult {
  ok: boolean;
  botId: string;
  channelId: string | null;
  deletedMessages: number;
  cancelledRuns: number;
  resetContextSessions?: number;
}

// ============================================================================
// Complete Floating Settings Modal DTOs (aligned with botseat-server routes)
// ============================================================================

export interface UserTimeZoneView {
  detectedTimeZone: string | null;
  overrideTimeZone: string | null;
  timeZone: string;
}

export type BotMessageNotifyLevel = "every_message" | "final_only";

export interface NotificationPreferencesView {
  desktopEnabled?: boolean;
  onlyWhenUnfocused?: boolean;
  smartEnabled: boolean;
  botMessageLevel: BotMessageNotifyLevel;
  serverTime?: number;
}

export interface FeatureModelOverride {
  providerId: string;
  modelId: string;
}

export type TaskPolicyValue = number | boolean | string | null;

export interface FeatureSettingsView {
  outcomesEnabled: boolean;
  streamBotReplies: boolean;
  plannerBotId: string | null;
  reviewerBotId: string | null;
  plannerModel?: FeatureModelOverride | string | null;
  reviewerModel?: FeatureModelOverride | string | null;
  utilityModel?: FeatureModelOverride | string | null;
  routineModel?: FeatureModelOverride | string | null;
  environmentNote: string;
  taskPolicy: Record<string, TaskPolicyValue>;
  updatedAt?: string | null;
}

export type PersonalUsagePeriod =
  | "today"
  | "7d"
  | "30d"
  | "current_month"
  | "all";
export type PersonalUsageSummaryStatus = "ready" | "empty" | "partial" | "unknown";
export type PersonalUsageGranularity = "hour" | "day" | "month";
export type UsageTaskType =
  | "chat"
  | "routine"
  | "cloud_computer"
  | "other";

export interface WorkspaceTokenUsageView {
  status: "ready" | "unknown" | "updating" | "not_applicable";
  windowLabel: string;
  totalTokens?: number | null;
  inputTokens?: number | null;
  outputTokens?: number | null;
  updatedAt?: string | null;
}

export interface WorkspaceProjectTokenUsageItem {
  projectId: string;
  projectName: string;
  inputTokens: number;
  outputTokens: number;
  totalTokens: number;
}

export interface WorkspaceProjectTokenUsageView {
  status?: "ready" | "unknown";
  window: string;
  projects: WorkspaceProjectTokenUsageItem[];
}

export interface PersonalUsagePeriodBucket {
  bucket: string;
  /** Legacy alias kept optional for backwards compatibility with older mocks. */
  bucketKey?: string;
  label?: string;
  totalTokens: number | null;
  inputTokens: number | null;
  outputTokens: number | null;
  invocationCount: number;
  knownInvocationCount?: number;
  unknownInvocationCount?: number;
}

export interface PersonalTokenUsageDetailsView {
  spaceMode?: string;
  /** Legacy top-level status; backend returns status inside `summary.status`. */
  status?: PersonalUsageSummaryStatus;
  period: PersonalUsagePeriod;
  granularity?: PersonalUsageGranularity;
  tzOffsetMinutes?: number;
  summary: {
    status?: PersonalUsageSummaryStatus;
    totalTokens: number | null;
    inputTokens: number | null;
    cacheReadTokens?: number | null;
    cacheWriteTokens?: number | null;
    cachedInputTokens?: number | null;
    outputTokens: number | null;
    reasoningTokens?: number | null;
    invocationCount: number;
    knownInvocationCount?: number;
    unknownInvocationCount: number;
  };
  byPeriod: PersonalUsagePeriodBucket[];
  byModel: Array<{
    providerId: string | null;
    providerName?: string | null;
    modelId: string | null;
    modelName?: string | null;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
    knownInvocationCount?: number;
    unknownInvocationCount?: number;
  }>;
  byBot: Array<{
    botId: string | null;
    botName?: string | null;
    system?: boolean;
    deleted?: boolean;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
    knownInvocationCount?: number;
    unknownInvocationCount?: number;
  }>;
  byTaskType: Array<{
    taskType: UsageTaskType;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
    knownInvocationCount?: number;
    unknownInvocationCount?: number;
  }>;
}

export interface ImageModelRef {
  providerId: string;
  modelId: string;
}

export interface ImageCandidateModelView {
  id: string;
  name: string;
  textToImage: boolean;
  editing: boolean;
  likelyImage?: boolean;
  maxInputImages?: number;
}

export interface ImageGenerationSettingsView {
  enterpriseManaged?: boolean;
  enabled?: boolean;
  model: ImageModelRef | null;
  editModel: ImageModelRef | null;
  effectiveEditModel?: ImageModelRef | null;
  maxCallsPerTurn: number | null;
  providers: Array<{
    id: string;
    displayName: string;
    apiFormat: string;
  }>;
}

export interface ImageGenerationTestResult {
  ok: boolean;
  durationMs?: number;
  message?: string;
}

export type TranscriptionProviderKind = "openai" | "deepgram" | "openai-compatible";

export interface TranscriptionSettingsView {
  enterpriseManaged?: boolean;
  enabled: boolean;
  configured?: boolean;
  provider: TranscriptionProviderKind;
  baseUrl: string;
  model: string;
  language: string;
  hasApiKey: boolean;
  apiKeySuffix?: string | null;
}

export interface TranscriptionCheckResult {
  level: "ok" | "pass" | "warn" | "fail";
  status?: string;
  detail: string;
}

export type VoiceRouteKind = "volcengine" | "gemini" | "deepgram" | "managed" | "compatible";
export type VoiceProviderId = "volcengine" | "deepgram";
export type VoiceVadMode = "silero" | "energy";
export type VoiceInputMode = "open" | "hold";
export type VoiceCompatibleTtsFormat = "pcm" | "wav";
export type VoiceModelRetention = "release" | "balanced" | "resident";
export type VoiceRealtimeMode = "auto" | "live" | "cascaded" | "classic";
export type VoiceDataLocation =
  | "local_managed"
  | "custom_compatible"
  | "cloud";
export type VoiceFeature =
  | "splitSpeech"
  | "pauseOutput"
  | "pushToTalk"
  | "managedModels"
  | "screenControl";
export type VoiceClientPlatform = "macos" | "windows" | "linux" | "ios" | "android" | "web";
export type VoiceSessionStatus = "created" | "active" | "closing" | "ended" | "failed";

export interface VoiceProviderSettingsView {
  configured?: boolean;
  hasApiKey?: boolean;
  stt?: boolean;
  tts?: boolean;
  baseUrl?: string | null;
  sttUrl?: string | null;
  ttsUrl?: string | null;
  resourceId?: string | null;
  sttResourceId?: string | null;
  ttsResourceId?: string | null;
  apiKeySuffix?: string | null;
}

export interface VoiceStageRouteView {
  kind: VoiceRouteKind;
  baseUrl?: string | null;
  model?: string;
  voice?: string;
  language?: string;
  format?: VoiceCompatibleTtsFormat;
  apiKeyConfigured?: boolean;
  hasApiKey?: boolean;
  apiKeySuffix?: string | null;
}

export interface VoiceEffectiveStageView {
  kind: VoiceRouteKind;
  model: string;
  voice?: string | null;
  language?: string | null;
  available: boolean;
  reason?: string | null;
  dataLocation: VoiceDataLocation;
}

export interface VoiceEffectiveRouteView {
  available?: boolean;
  localOnly?: boolean;
  stt: VoiceEffectiveStageView;
  tts: VoiceEffectiveStageView;
  dataLocation?: VoiceDataLocation;
}

export interface VoiceInteractionSettings {
  endSilenceMs: number;
  vad: VoiceVadMode;
  allowInterrupt: boolean;
  recoverNoise: boolean;
}

export interface VoiceCapabilitiesView {
  realtimeVoice?: boolean;
  screenControl?: boolean;
  voiceTranscription?: boolean;
  managedModels?: boolean;
  pushToTalk?: boolean;
  pauseOutput?: boolean;
  splitSpeech?: boolean;
  effectiveEngine?: string;
}

export interface VoiceSettingsFullView {
  workspaceScope?: SpaceKind;
  enabled: boolean;
  realtimeMode?: VoiceRealtimeMode;
  defaultProvider: VoiceProviderId | "hub_managed";
  sttModel: string;
  ttsModel: string;
  voice: string;
  language: string;
  narrationModel: string;
  providers?: {
    volcengine?: VoiceProviderSettingsView;
    gemini?: VoiceProviderSettingsView;
    deepgram?: VoiceProviderSettingsView;
    compatible?: {
      stt?: { configured?: boolean; apiKeySuffix?: string | null };
      tts?: { configured?: boolean; apiKeySuffix?: string | null };
    };
  };
  routing?: {
    transcribeNotes?: boolean;
    localOnly?: boolean;
    retention?: VoiceModelRetention;
    stt: VoiceStageRouteView;
    tts: VoiceStageRouteView;
  } | null;
  effectiveRoute?: VoiceEffectiveRouteView | null;
  interaction?: VoiceInteractionSettings;
  capabilities?: VoiceCapabilitiesView;
}

export interface VoiceCheckResultView {
  stage: "stt" | "tts";
  ok: boolean;
  latencyMs: number;
  code?: string;
  message?: string;
}

export type VoiceLocalModelDiskStatus =
  | "not_installed"
  | "downloading"
  | "verifying"
  | "installed"
  | "failed";
export type VoiceLocalModelMemoryStatus =
  | "unloaded"
  | "loading"
  | "ready"
  | "failed";
export type VoiceLocalModelAction = "download" | "cancel" | "warm" | "unload";

export interface VoiceLocalModelVoice {
  id: string;
  name: string;
  language: string;
  gender?: string;
}

export interface VoiceLocalModelItem {
  id: string;
  stage?: "stt" | "tts" | "vad";
  task?: "stt" | "tts" | "vad";
  displayName?: string;
  name?: string;
  languages?: string[];
  voices?: VoiceLocalModelVoice[];
  sizeBytes?: number;
  downloadedBytes?: number;
  diskStatus: VoiceLocalModelDiskStatus;
  memoryStatus?: VoiceLocalModelMemoryStatus;
  activeLeases?: number;
  error?: string | null;
}

export type VoiceLocalModelView = VoiceLocalModelItem;

export interface VoiceLocalModelsView {
  available: boolean;
  health: "ready" | "degraded" | "unavailable";
  catalogVersion?: string;
  retention?: VoiceModelRetention;
  error?: string | null;
  models: VoiceLocalModelItem[];
}

export interface VoiceAudioConfig {
  codec: "opus";
  sampleRate: number;
  channels: 1;
  frameMs: 20;
  maxFrameBytes?: number;
}

export interface VoiceSessionCreateInput {
  botId: string;
  channelId: string;
  clientPlatform: VoiceClientPlatform;
  clientInstanceId: string;
  timeZone?: string;
  provider?: VoiceProviderId;
  participantBotIds?: string[];
}

export interface VoiceSessionTicketView {
  id: string;
  botId: string;
  channelId: string;
  participantBotIds?: string[];
  provider: string;
  status: VoiceSessionStatus;
  expiresAt: string;
  input: VoiceAudioConfig;
  output: VoiceAudioConfig;
  limits: { maxSessionMs: number; maxTurnMs: number };
  capabilities?: VoiceCapabilitiesView | null;
  path: string;
  protocols: [string, string] | string[];
}

export interface VoiceScreenControlState {
  type: "screen_control.state";
  enabled: boolean;
  state: "off" | "active" | "stopped" | "degraded";
  machineId?: string;
  reasonCode?: string;
}

export interface VoiceBackgroundTask {
  type: "voice.background_task";
  taskId: string;
  status: "running" | "completed" | "failed";
  summary?: string;
}

interface VoiceServerFrameBase {
  version: 1;
  sessionId: string;
  sequence: number;
}

export type VoiceServerMessage = VoiceServerFrameBase &
  (
    | VoiceScreenControlState
    | VoiceBackgroundTask
    | {
        type: "ready";
        input: VoiceAudioConfig;
        output: VoiceAudioConfig;
        echoCancellation: boolean;
        features?: string[];
        inputMode?: VoiceInputMode;
        vadMode?: VoiceVadMode;
        vadFallbackReason?: string;
      }
    | {
        type: "session.state";
        state: VoiceSessionStatus;
      }
    | {
        type: "input.mode_ack";
        mode: VoiceInputMode;
        accepted: boolean;
        reason?: string;
      }
    | {
        type: "turn.started";
        turnId: string;
      }
    | {
        type: "transcript.partial";
        turnId: string;
        text: string;
        isFinal: false;
      }
    | {
        type: "transcript.final";
        turnId: string;
        text: string;
        isFinal: true;
      }
    | {
        type: "reply.message";
        turnId: string;
        messageId: string;
        text: string;
        generation: number;
        speakerBotId?: string;
        replaces?: string;
      }
    | {
        type: "audio.started";
        turnId: string;
        generation: number;
        speakerBotId?: string;
      }
    | {
        type: "audio.stopped";
        generation: number;
        reason: "barge_in" | "stop" | "cancel" | "completed";
      }
    | {
        type: "output.hold";
        generation: number;
        turnId: string;
      }
    | {
        type: "output.resume";
        generation: number;
        turnId: string;
      }
    | {
        type: "barge_in";
        turnId: string;
        generation: number;
      }
    | {
        type: "model.status";
        stage: "stt" | "tts";
        status: "loading" | "ready" | "failed";
        modelId?: string;
        message?: string;
      }
    | {
        type: "turn.completed";
        turnId: string;
        userMessageId?: string | null;
        runId?: string | null;
        assistantMessageIds: string[];
        status: string;
      }
    | {
        type: "error";
        code: string;
        message: string;
        retryable: boolean;
      }
    | {
        type: "ended";
        reason: string;
      }
    | {
        type: "pong";
      }
  );

export interface ComputerDockerConfig {
  dockerHost?: string | null;
  containerName?: string | null;
  composeFile?: string | null;
  composeService?: string | null;
}

export interface ComputerDockerRuntimeView {
  configured: boolean;
  available: boolean;
  applied: boolean;
  composeUpdated: boolean;
  dockerHost?: string | null;
  containerId?: string | null;
  containerName?: string | null;
  composeFile?: string | null;
  composeService?: string | null;
  memoryBytes?: number | null;
  memorySwapBytes?: number | null;
  cpuCores?: number | null;
  error?: string | null;
}

export interface ComputerResourceLimitsRuntimeView {
  online: boolean;
  containerId?: string | null;
  hostCpuCores?: number | null;
  hostMemoryBytes?: number | null;
  containerCpuLimitCores?: number | null;
  containerMemoryLimitBytes?: number | null;
  effectiveCpuLimitCores?: number | null;
  effectiveMemoryLimitBytes?: number | null;
  cgroupWritable?: boolean;
  applyState?: "applied" | "clamped_by_container" | "advisory" | "pending" | "unsupported" | "error";
  applyMessage?: string | null;
}

export interface ComputerResourceLimitsView {
  computerId: string;
  cpuLimitCores: number | null;
  memoryLimitBytes: number | null;
  updatedAt?: string | null;
  editable?: boolean;
  dockerConfig?: ComputerDockerConfig | null;
  docker?: ComputerDockerRuntimeView | null;
  runtime?: ComputerResourceLimitsRuntimeView | null;
}

export interface ExecutionEnvironmentView {
  id: string;
  name: string;
  status: string;
  lifecycleState: string;
  endpointUrl?: string | null;
  browserProfileMode: "shared" | "isolated";
  isDefault: boolean;
  boundBotCount: number;
  notes?: string | null;
  viewerPortBase?: number | null;
  resourceLimits?: {
    cpuLimitCores?: number | null;
    memoryLimitBytes?: number | null;
    updatedAt?: string | null;
  } | null;
  capabilities?: Record<string, unknown>;
}

export interface CloudComputerTelemetryItem {
  computerId: string;
  os?: {
    name?: string;
    family?: string;
    arch?: string;
  } | null;
  resources?: {
    cpuPercent: number | null;
    cpuLimitCores?: number | null;
    memoryPercent: number | null;
    memoryUsedBytes?: number | null;
    memoryTotalBytes?: number | null;
    diskPercent: number | null;
    diskUsedBytes?: number | null;
    diskTotalBytes?: number | null;
  } | null;
}

export interface ExecutionEnvironmentTestResult {
  healthy: boolean;
  latencyMs: number;
  error?: string | null;
}

export interface BrowserNetworkDeviceView {
  machineId: string;
  label: string;
  connected: boolean;
  enabled: boolean;
  sharingAllowed: boolean;
  working: boolean;
}

export interface BrowserNetworkRuntimeView {
  state?: string;
  activeMachineId?: string | null;
  routeEpoch?: string;
  streamWindow?: number;
  ipv4Ready?: boolean;
  ipv6Ready?: boolean;
  sources?: Array<{
    id: string;
    online: boolean;
    applied: boolean;
    leased: boolean;
  }>;
}

export interface BrowserNetworkConfigView {
  deploymentId?: string | null;
  mode: string;
  machineId?: string | null;
  sourceOrder: string[];
  revision: number;
  byComputer?: Record<string, string[]>;
  devices?: BrowserNetworkDeviceView[];
  runtime?: BrowserNetworkRuntimeView;
}

export interface BrowserNetworkEgressView {
  ip: string;
  location: string;
  city?: string | null;
  country?: string | null;
  isp?: string | null;
  latencyMs?: number | null;
  secondaryReachable?: boolean;
  cached?: boolean;
  epoch?: string | null;
}

export interface BrowserNetworkQualityView {
  latencyMs: number;
  medianLatencyMs?: number;
  latenciesMs?: number[];
  downloadMbps: number;
  uploadMbps: number;
  cached?: boolean;
  epoch?: string | null;
}

export type ComputerNetworkPolicyMode = "lan" | "allowlist";

export interface ComputerNetworkPolicyRule {
  cidr: string;
  portStart: number;
  portEnd: number;
  description?: string | null;
}

export interface ComputerNetworkPolicyRuntimeView {
  state: "applied" | "applying" | "pending" | "error" | "unavailable" | string;
  appliedRevision?: number | null;
  modelEndpointCount?: number | null;
  error?: string | null;
}

export interface ComputerNetworkPolicyView {
  mode: ComputerNetworkPolicyMode;
  rules: ComputerNetworkPolicyRule[];
  revision: number;
  runtime?: ComputerNetworkPolicyRuntimeView | null;
}

export interface ComputerDisplayConfigView {
  width: number;
  height: number;
}

export interface OutcomeAutoAcceptRuleView {
  id: string;
  name: string;
  routineId?: string | null;
  botId?: string | null;
  sourceKind?: string | null;
  enabled: boolean;
  matchCount: number;
  lastMatchedAt?: string | null;
}

export interface PluginWorkRecord {
  id: string;
  connectionId: string;
  plugin: string;
  agentType?: string | null;
  botId?: string | null;
  state: "working" | "waiting_owner" | "failed" | "completed" | "interrupted" | "ended" | "idle";
  attention?: "permission" | "question" | "error" | null;
  updatedAt: string;
  summary: {
    title?: string | null;
    workspace?: string | null;
    detail?: string | null;
    requestRunId?: string | null;
    outcomeId?: string | null;
    revision?: number;
    needsMeVisible?: boolean | null;
    acknowledgedRevision?: number | null;
  };
}

export interface CalendarFeedRecord {
  id: string;
  name: string;
  url: string;
  createdAt: string;
}

export interface CalendarSyncAccountRecord {
  id: string;
  label: string;
  username: string;
  caldavUrl: string;
  passwordOnce?: string | null;
  writable?: boolean;
  insecureTransport?: boolean;
  createdAt: string;
}

export interface SystemVersionView {
  releaseVersion: string;
  apiProtocolVersion: string;
  minimumClientVersion: string;
  maximumClientVersionExclusive: string;
  recommendedClientVersion: string;
  updateChannel: "stable" | "beta" | string;
  serverKind: SpaceKind | string;
  instanceCapabilities: string[];
}

export interface BusyBotEntry {
  botId: string;
  name: string;
  runIds: string[];
}

export interface BusyBotsView {
  bots: BusyBotEntry[];
}

export interface ServerUpdateView {
  currentVersion: string;
  agentAvailable: boolean;
  updaterAvailable?: boolean;
  status?: "ready" | "updating" | "updated" | "unavailable" | "error" | string;
  targetVersion?: string | null;
  phase?: string | null;
  message?: string | null;
  jobId?: string | null;
  safeToCloseDesktop?: boolean;
  updateChannel: "stable" | "beta" | string;
  request?: {
    requestId: string;
    targetVersion?: string | null;
    status: string;
    phase: string;
    message?: string | null;
    jobId?: string | null;
    targetChannel: string;
    updatedAt: string;
  } | null;
}

export interface SystemActivityView {
  activeRuns: number;
  activeRounds: number;
  queuedJobs: number;
  busy: boolean;
  generatedAt: string;
  cpuPercent?: number | null;
  memoryPercent?: number | null;
  diskPercent?: number | null;
}

export interface AutomationWebhookPublicUrlView {
  publicUrl: string | null;
  effectivePublicUrl?: string;
  pluginWebhookBaseUrl?: string | null;
  valid: boolean;
  source?: string | null;
  error?: string | null;
}

export interface AutomationWebhookPublicUrlCheck {
  ok: boolean;
  message?: string;
}

export interface PluginWebhookBaseUrlView {
  baseUrl: string | null;
  warning?: boolean;
}

export interface HostMachinePublicView {
  machineId: string;
  label: string;
  deviceKind?: "desktop" | "mobile" | string;
  transport?: string;
  bridgeUrl?: string | null;
  enabled: boolean;
  connected: boolean;
  lastSeenAt?: string | null;
  messages?: string | null;
}

export type WebToolKind = "search" | "fetch";
export type WebToolStrategy = "failover" | "round_robin";

export interface WebProviderPublicStatus {
  id: string;
  secretSaved?: boolean;
  ready?: boolean;
  check?: {
    status: "passed" | "failed";
    message: string;
    checkedAt: string;
  } | null;
}

export interface WebProvidersFullView {
  enterpriseManaged?: boolean;
  search: {
    strategy: WebToolStrategy;
    providers: string[];
    selected?: string | null;
    cursor?: number;
  };
  fetch: {
    strategy: WebToolStrategy;
    providers: string[];
    selected?: string | null;
    cursor?: number;
  };
  searchProviders?: WebProviderPublicStatus[];
  fetchProviders?: WebProviderPublicStatus[];
}

// ============================================================================
// Spec 005.1 — Bot & Group Inspector Settings, Identity History & Memory System
// ============================================================================

export interface UpdateBotInput {
  name?: string;
  title?: string | null;
  description?: string | null;
  instructions?: string;
  identityRecognition?: string;
  voice?: string | null;
  icon?: string | null;
  color?: string | null;
  environmentMode?: string;
  targetComputerId?: string | null;
  assignedComputerId?: string | null;
  imageGenerationEnabled?: boolean;
  notificationsEnabled?: boolean;
  notifyLevel?: string;
  model?: BotModelOverride | null;
}

export interface BotIdentityRevision {
  id: string;
  botId: string;
  source: "owner" | "bot" | "baseline" | string;
  content: string;
  charCount: number;
  restoredFromId?: string | null;
  createdAt: string;
}

export interface IdentityChangedEventPayload {
  revisionId: string;
  previousRevisionId?: string | null;
  source?: string;
  charCount?: number;
  restoredFromId?: string | null;
}

export type BotMemoryTier = "profile" | "log" | "note";
export type BotMemoryOrigin = "owner" | "tool" | "extract" | "template" | "curation" | string;

export interface BotMemoryEntry {
  id: string;
  logicalId: string;
  fact: string;
  factHash: string;
  tier: BotMemoryTier;
  origin: BotMemoryOrigin;
  createdAt: string;
  updatedAt: string;
}

export interface BotMemoryListResponse {
  memories: BotMemoryEntry[];
  revision: number;
  total: number;
  limit: number;
}

export interface BotMemoryCreateInput {
  content: string;
  kind: "profile" | "log";
  reason?: string;
}

export interface BotMemoryUpdateInput {
  content: string;
  kind: "profile" | "log";
  expectedFactHash?: string;
  reason?: string;
}

export interface BotMemoryMutationResult {
  memory?: BotMemoryEntry;
  duplicate?: boolean;
  snapshotId?: string | null;
}

export interface MemorySnapshotFact {
  logicalId: string;
  tier: BotMemoryTier;
  fact: string;
  origin?: BotMemoryOrigin;
  erased?: boolean;
}

export interface MemorySnapshotChange {
  action: "add" | "replace" | "retire" | "forget" | "restore" | string;
  logicalId?: string;
  tier?: BotMemoryTier;
  fact?: string | null;
  previousFact?: string | null;
  reason?: string | null;
  erased?: boolean;
  restoredFromSeq?: number | null;
}

export interface BotMemorySnapshotSummary {
  id: string;
  seq: number;
  kind: "rolling" | "pre_curation" | string;
  source: string;
  factCount: number;
  changes: MemorySnapshotChange[];
  createdAt: string;
  expiresAt?: string | null;
}

export interface BotMemorySnapshotDetail extends BotMemorySnapshotSummary {
  facts: MemorySnapshotFact[];
  currentActiveFacts: MemorySnapshotFact[];
}

export interface BotMemoryCurationView {
  botId: string;
  enabled: boolean;
  scheduleTime: string;
  timeZone: string;
  nextRunAt?: string | null;
  activeRunId?: string | null;
  lastRunAt?: string | null;
  lastStatus?: string | null;
  lastSkipReason?: string | null;
  lastError?: string | null;
  /** Dream apply mode (Spec 005.2): `auto` applies edits now, `review` waits for the owner. */
  applyMode?: BotDreamApplyMode;
  /** Dream whose proposals still wait for review. */
  pendingReviewRunId?: string | null;
  /** Most recent dream journal entry, when the server supports dreams. */
  lastDream?: BotDream | null;
}

export type BotDreamApplyMode = "auto" | "review";

export type BotDreamOperationStatus =
  | "applied"
  | "proposed"
  | "discarded"
  | "skipped"
  | "refused";

export interface BotDreamOperation {
  id: string;
  action: "add" | "retire" | string;
  logicalId?: string | null;
  fact: string;
  tier?: BotMemoryTier | string | null;
  reason?: string | null;
  status: BotDreamOperationStatus | string;
}

/** One dream: a reflective pass over recent conversations and memory (Spec 005.2). */
export interface BotDream {
  id: string;
  botId: string;
  status: "running" | "completed" | "partial" | "failed" | "cancelled" | string;
  trigger: "scheduled" | "manual" | string;
  applyMode: BotDreamApplyMode;
  review?: "pending" | "applied" | "discarded" | null;
  reviewedAt?: string | null;
  startedAt: string;
  finishedAt?: string | null;
  sessionsReviewed: number;
  messagesReviewed: number;
  factsBefore: number;
  summary?: string | null;
  operations: BotDreamOperation[];
  preSnapshotId?: string | null;
  preSnapshotExpiresAt?: string | null;
  error?: string | null;
}

export interface BotDreamReviewInput {
  decision: "apply" | "discard";
  /** Apply only these operation IDs; omit to apply every proposal. */
  operationIds?: string[];
}

export interface BotDreamReviewResult {
  dream: BotDream;
  curation?: BotMemoryCurationView;
}

export interface BotMemoryCurationRunResult {
  runId: string;
  status: string;
  skipReason?: string | null;
  queued?: boolean;
  curation: BotMemoryCurationView;
}

export interface GroupCoordinationUpdateInput {
  groupMode?: "relay" | "coordinated";
  coordinatorBotId?: string | null;
  wakePolicy?: GroupWakePolicy;
  goalTitle?: string;
  goalCriteria?: string;
}

export interface GroupGoalView {
  title: string;
  criteria?: string | null;
  status?: string | null;
}

export interface GroupTasksSummaryView {
  goal: GroupGoalView | null;
  openCount: number;
  inProgressCount: number;
  doneCount: number;
}

export interface RoutineExecutionView {
  id: string;
  status: string;
  startedAt: string;
  finishedAt?: string | null;
  error?: string | null;
}

export interface CreateOrUpdateRoutineInput {
  name: string;
  prompt: string;
  scheduleKind: "cron" | "interval" | "event";
  cronExpressions?: string[];
  intervalSeconds?: number | null;
  triggerConfig?: Record<string, unknown> | null;
  enabled?: boolean;
}

// ============================================================================
// Spec 005.3 — Task Executor Profiles & Global Disabled Tools
// (`/api/v0/server-settings/tasks`)
// ============================================================================

export type TaskReasoningLevel =
  | "off"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

export interface ExecutorProfile {
  name: string;
  description: string;
  providerId: string;
  modelId: string;
  reasoning: TaskReasoningLevel;
  contextWindowLimit?: number;
  compactionThresholdPercent?: number;
}

export interface TaskConfiguration {
  executorProfiles: ExecutorProfile[];
  defaultExecutorProfile?: string;
  graphicalAvailable?: boolean;
  disabledToolIdentifiers?: string[];
}

// ============================================================================
// Spec 022 — Storage Management (`/api/v0/storage/*` & Desktop Tauri storage)
// ============================================================================

export interface StorageBreakdownItem {
  key: string;
  bytes: number;
  itemCount: number;
}

export interface StorageCategoryView {
  id: string;
  bytes: number;
  itemCount: number;
  cleanable: boolean;
  breakdown: StorageBreakdownItem[];
}

export interface BotStorageItem {
  botId: string;
  name: string;
  messageCount: number;
  runCount: number;
  memoryCount: number;
  attachmentCount: number;
  attachmentBytes: number;
  estimatedBytes: number;
}

export interface AttachmentsStorageSummary {
  totalAssetCount: number;
  totalAssetBytes: number;
  orphanAssetCount: number;
  orphanAssetBytes: number;
  chatAttachmentCount: number;
  chatAttachmentBytes: number;
  pluginMediaCount: number;
  pluginMediaBytes: number;
  tempUploadBytes: number;
}

export interface LogsStorageSummary {
  eventCount: number;
  finishedJobCount: number;
  pluginLogCount: number;
  routineExecutionCount: number;
  totalBytes: number;
}

export interface SandboxStorageSummary {
  runtimeBytes: number;
  runtimeFileCount: number;
  artifactBytes: number;
  artifactFileCount: number;
}

export interface StorageSummaryView {
  generatedAt: string;
  totalBytes: number;
  databaseTotalBytes: number;
  categories: StorageCategoryView[];
  bots: BotStorageItem[];
  attachmentsSummary: AttachmentsStorageSummary;
  logsSummary: LogsStorageSummary;
  sandboxSummary?: SandboxStorageSummary;
}

export interface StoragePolicySettings {
  trashRetentionDays: number | null;
  archivedBotFilesRetentionDays: number | null;
  logRetentionDays: number | null;
  autoCleanOrphanAssets: boolean;
  chatAttachmentRetentionDays: number | null;
  sandboxArtifactRetentionDays: number | null;
}

export interface StoragePolicyResponse {
  settings: StoragePolicySettings;
  editable: boolean;
  updatedAt?: string | null;
}

export interface CleanupStorageSandboxRequest {
  olderThanDays?: number | null;
}

export interface CleanupStorageSandboxResponse {
  ok: boolean;
  olderThanDays: number | null;
  deletedFiles: number;
  freedBytes: number;
}

export interface CleanupStorageBotsRequest {
  botIds?: string[];
  allBots?: boolean;
  includeMemories?: boolean;
}

export interface CleanupStorageBotsResponse {
  ok: boolean;
  cleanedBotCount: number;
  deletedMessages: number;
  deletedRuns: number;
  cancelledRuns: number;
  deletedMemories: number;
  resetContextSessions: number;
}

export type AttachmentCleanupScope = "orphans_only" | "chat_attachments";

export interface CleanupStorageAttachmentsRequest {
  scope: AttachmentCleanupScope;
  olderThanDays?: number | null;
}

export interface CleanupStorageAttachmentsResponse {
  ok: boolean;
  scope: string;
  clearedMessageCount: number;
  deletedLibraryEntries: number;
  deletedAssets: number;
  deletedTempFiles: number;
  deletedPluginMediaFiles: number;
  freedBytes: number;
}

export interface CleanupStorageLogsRequest {
  retainDays?: number | null;
}

export interface CleanupStorageLogsResponse {
  ok: boolean;
  retainDays: number | null;
  deletedEvents: number;
  deletedJobs: number;
  deletedOutboxDeliveries: number;
  deletedIdempotencyKeys: number;
  deletedPluginLogs: number;
  deletedRoutineExecutions: number;
  deletedCollabEvents: number;
  totalDeletedRows: number;
}

export interface LocalDirMetric {
  bytes: number;
  fileCount: number;
}

export interface DesktopStorageSummaryView {
  attachmentPreviewCache: LocalDirMetric;
  faviconCache: LocalDirMetric;
  otherClientCache: LocalDirMetric;
  draftAndStaging: LocalDirMetric;
  clientLogs: LocalDirMetric;
  localInstalled: boolean;
  localInstallDir: string | null;
  localServiceLogs: LocalDirMetric;
  localBackups: LocalDirMetric;
  localRuntime: LocalDirMetric;
  localEngine: LocalDirMetric;
  totalBytes: number;
}

export type DesktopStorageCleanupScope = "attachment_cache" | "logs" | "client_cache";

export interface DesktopStorageCleanupRequest {
  scope: DesktopStorageCleanupScope;
  retainDays?: number | null;
  includeLocalStack?: boolean;
}

export interface DesktopStorageCleanupReport {
  ok: boolean;
  scope: string;
  deletedFiles: number;
  truncatedFiles: number;
  freedBytes: number;
}

// ============================================================================
// Spec 023 — Parallel Tasks & Temporary Sessions (`bot_tasks`, `bot_side_chat`)
// ============================================================================

export type BotTaskStatus =
  | "queued"
  | "running"
  | "waiting_approval"
  | "completed"
  | "failed"
  | "cancelled";

export type BotTaskDeliveryMode = "panel" | "legacy";

export interface BotTaskView {
  id: string;
  botId: string;
  ownerUserId: string;
  ownershipEpoch: number;
  originChannelId: string;
  originChannelName?: string | null;
  originChannelKind?: string | null;
  originMessageId?: string | null;
  assignmentNo: number;
  generation: number;
  deliveryMode: BotTaskDeliveryMode;
  viewedGeneration: number;
  hasUnreadResult: boolean;
  resultRef?: Record<string, unknown> | null;
  activeSubagentId?: string | null;
  latestRunId?: string | null;
  title: string;
  status: BotTaskStatus;
  workspaceSubdir: string;
  resultSummary?: string | null;
  lastError?: string | null;
  pendingApprovalId?: string | null;
  pendingApprovalMessageId?: string | null;
  createdAt: string;
  updatedAt: string;
  completedAt?: string | null;
}

export interface BotTaskMessage {
  id: string;
  subagentId: string;
  taskId?: string | null;
  senderKind: "parent_agent" | "user_steer" | string;
  clientId: string;
  sequence: number;
  content: string;
  consumedAt?: string | null;
  createdAt: string;
}

export interface BotTaskRunStep {
  id: string;
  sequence: number;
  kind: string;
  status: string;
  title: string;
  detail?: string | null;
  toolName?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface BotTaskDetailView extends BotTaskView {
  subagentType?: string | null;
  subagentStatus?: string | null;
  prompt?: string | null;
  resultText?: string | null;
  messages: BotTaskMessage[];
  steps?: BotTaskRunStep[];
}

export interface CreateQuickTaskInput {
  prompt: string;
  clientId: string;
  originChannelId?: string | null;
  title?: string | null;
  subagentType?: string | null;
}

export interface CreateQuickTaskResult {
  task: BotTaskView;
  taskId: string;
  subagentId: string;
  duplicate: boolean;
}

export interface PostBotTaskMessageResult {
  task: BotTaskDetailView;
  message: BotTaskMessage;
  delivery: "queued" | "waiting_approval" | "resumed" | string;
  duplicate: boolean;
}

export interface StopBotTaskResult {
  task: BotTaskDetailView;
  cancelledSubagentIds: string[];
  cancelledRunIds: string[];
  cancelledApprovalIds: string[];
  cancelTransportPending: boolean;
}

export interface ShareBotTaskResult {
  message: ChatMessage;
  duplicate: boolean;
}

export interface SideChatView {
  channelId: string;
  botId: string;
  name: string;
  isOpen: boolean;
  unreadCount: number;
  lastMessagePreview?: string | null;
  activeTaskCount: number;
  createdAt: string;
  updatedAt: string;
}

export interface CreateSideChatInput {
  clientId: string;
  name?: string | null;
  initialMessage?: string | null;
}

export interface CreateSideChatResult {
  sideChat: SideChatView;
  initialMessage?: ChatMessage | null;
  duplicate: boolean;
}

export interface DeleteSideChatResult {
  ok: boolean;
  deleted: boolean;
  deleting?: boolean;
  channelId: string;
  cancelTransportPending: boolean;
}
