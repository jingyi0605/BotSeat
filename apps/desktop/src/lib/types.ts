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

export interface AuthConfigResponse {
  mode: AuthMode;
  serverKind: SpaceKind;
  space: AuthConfigSpace;
  compatibility?: AuthCompatibility;
  ownerSetup?: "local" | "remote";
}

export interface UserSummary {
  id: string;
  username: string;
  displayName?: string | null;
}

export interface LoginResponse {
  ok: boolean;
  token: string;
  user: UserSummary;
}

export interface BotSummary {
  id: string;
  name: string;
  title?: string | null;
  description?: string | null;
  isPrimary?: boolean;
  status: string;
  spaceType: SpaceKind;
  enterpriseLifecycle: string;
  ownershipEpoch: number;
  icon?: string | null;
  color?: string | null;
  avatarUrl?: string | null;
  notifyLevel: string;
  updatedAt: string;
}

export interface ChannelSummary {
  id: string;
  kind: string;
  name?: string | null;
  description?: string | null;
  groupMode: string;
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
  policyState: string;
}

export interface ClientBootstrapSnapshot {
  cursor: string;
  notificationRouting?: Record<string, unknown>;
  workspace: {
    userId: string;
    username: string;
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

export type ChatInteractiveCard =
  | {
      kind: "question";
      cardId: string;
      prompt: string;
      options: string[];
      status: "pending" | "answered" | "dismissed";
      answer?: string;
    }
  | {
      kind: "user_form";
      cardId: string;
      title: string;
      fields: Array<{ key: string; label: string; value: string; placeholder?: string }>;
      status: "pending" | "submitted";
    }
  | {
      kind: "secret_input";
      cardId: string;
      secretName: string;
      botId?: string | null;
      protected?: boolean;
      title: string;
      hint: string;
      fieldLabel: string;
      status: "pending" | "submitted";
      redactedReceipt?: string;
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
      status: "waiting_human" | "resumed";
    }
  | {
      kind: "external_draft";
      cardId: string;
      channelLabel: string;
      toolName: string;
      recipients: string;
      preview: string;
      pausedSteps: number;
      status: "pending" | "approved_once" | "approved_always" | "rejected";
    };

export interface ChatMessage {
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
  branchId?: string | null;
  /** Raw server metadata (e.g. `toAgent` / `fromAgent` for agent-to-agent projections). */
  metadata?: Record<string, unknown> | null;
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
}

export interface OutcomeRecord {
  id: string;
  title: string;
  ownerBotName: string;
  status: "planning" | "contract_review" | "executing" | "pending_acceptance" | "accepted" | "rework";
  dueDate: string;
  autoAcceptEnabled: boolean;
  contractVersion: number;
  contractSummary: string;
  contractDiffAdded: string[];
  contractDiffRemoved: string[];
  planningNotes: string[];
  workItems: OutcomeWorkItem[];
  evidences: OutcomeEvidence[];
}

export interface OutcomeDecision {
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
  triggerKind: "cron" | "interval" | "event";
  scheduleExpr: string;
  enabled: boolean;
  lastRunAt: string;
  lastStatus: "success" | "running" | "failed";
  history: Array<{ id: string; ranAt: string; status: "success" | "failed"; summary: string }>;
}

export interface CalendarFeedConfig {
  icalUrl: string;
  caldavUrl: string;
  enabled: boolean;
  lastSyncedAt: string;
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
}

export type ToolCatalogMode = "auto" | "pin" | "lazy";
export type ToolApprovalPolicy = "allow" | "ask" | "block";

export interface PluginItem {
  id: string;
  name: string;
  source: "marketplace" | "mcp" | "pipedream" | "composio" | "openapi" | "enterprise_private";
  description: string;
  installed: boolean;
  connected: boolean;
  authKind: "oauth" | "qr" | "api_key" | "none";
  enterpriseLocked?: boolean;
  version: string;
}

export interface LazyToolEntry {
  name: string;
  source: "MCP" | "Pipedream" | "Composio" | "OpenAPI";
  access: "read" | "write";
  catalogMode: ToolCatalogMode;
  approval: ToolApprovalPolicy;
}

export interface PluginCenterSnapshot {
  plugins: PluginItem[];
  lazyThreshold: number;
  tools: LazyToolEntry[];
}

export interface PluginSkillSummary {
  id: string;
  botId?: string | null;
  slug: string;
  name: string;
  description?: string | null;
  sourcePluginId?: string | null;
}

// ============================================================================
// Spec 012 Task 2.3 — Settings, VNC Takeover, Live Voice, Shortcuts & Notify
// ============================================================================

export type SandboxMode = "none" | "docker" | "local-vm" | "e2b" | "daytona" | "boat" | "wuying";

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

export type VncControlState = "disconnected" | "observing" | "taking_over" | "controlling";

export interface VncTicketSession {
  ticketId: string;
  wsUrl: string;
  expiresAt: string;
  botId: string;
  botName: string;
  resolution: string;
  fps: number;
  latencyMs: number;
  state: VncControlState;
  activeAppTitle: string;
  currentStepLabel: string;
}

export interface LiveVoiceTranscriptLine {
  id: string;
  speaker: "user" | "bot";
  speakerName: string;
  text: string;
  timestamp: string;
  interrupted?: boolean;
}

export interface LiveVoiceSession {
  sessionId: string;
  channelId: string;
  mode: "direct" | "group";
  state: "idle" | "connecting" | "live" | "muted" | "interrupted";
  codec: "opus" | "aac";
  mimeType: string;
  wsUrl: string;
  cascadeScreenHudActive: boolean;
  activeSpeaker?: string | null;
  transcripts: LiveVoiceTranscriptLine[];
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
  stagingId: string;
  name: string;
  mimeType: string;
  byteSize: number;
  sha256?: string;
  uploadedAssetSha256?: string;
}

export interface DurableSendEntry {
  nonce: string;
  channelId: string;
  content: string;
  replyToId?: string | null;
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
  id: string;
  assetSha256?: string;
  name: string;
  mimeType: string;
  sizeLabel?: string;
  sourceLabel?: string;
  url?: string;
  bytes?: Uint8Array;
  textContent?: string;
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

export type PersonalUsagePeriod = "today" | "7d" | "30d" | "current_month" | "all";
export type UsageTaskType = "chat" | "routine" | "cloud_computer" | "other";

export interface WorkspaceTokenUsageView {
  status: "ready" | "unknown" | "updating" | "not_applicable";
  windowLabel: string;
  totalTokens?: number | null;
  inputTokens?: number | null;
  outputTokens?: number | null;
  updatedAt?: string | null;
}

export interface PersonalTokenUsageDetailsView {
  status: "ready" | "empty" | "partial" | "unknown";
  period: PersonalUsagePeriod;
  summary: {
    totalTokens: number | null;
    inputTokens: number | null;
    cachedInputTokens?: number | null;
    outputTokens: number | null;
    reasoningTokens?: number | null;
    invocationCount: number;
    unknownInvocationCount: number;
  };
  byPeriod: Array<{
    bucketKey: string;
    label: string;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
  }>;
  byModel: Array<{
    providerId: string | null;
    providerName?: string | null;
    modelId: string | null;
    modelName?: string | null;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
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
  }>;
  byTaskType: Array<{
    taskType: UsageTaskType;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
    invocationCount: number;
  }>;
}

export interface ImageModelRef {
  providerId: string;
  modelId: string;
}

export interface ImageGenerationSettingsView {
  enterpriseManaged?: boolean;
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
  level: "ok" | "warn" | "fail";
  detail: string;
}

export type VoiceRouteKind = "volcengine" | "gemini" | "deepgram" | "managed" | "compatible";
export type VoiceVadMode = "silero" | "energy";
export type VoiceModelRetention = "balanced" | "keep_loaded" | "unload_fast";

export interface VoiceSettingsFullView {
  workspaceScope?: SpaceKind;
  enabled: boolean;
  realtimeMode?: "auto" | "live" | "cascaded" | "classic";
  defaultProvider: "volcengine" | "deepgram";
  sttModel: string;
  ttsModel: string;
  voice: string;
  language: string;
  narrationModel: string;
  providers?: {
    volcengine?: {
      hasApiKey?: boolean;
      baseUrl?: string;
      sttUrl?: string;
      ttsUrl?: string;
      sttResourceId?: string;
      ttsResourceId?: string;
    };
    gemini?: { hasApiKey?: boolean };
    deepgram?: { hasApiKey?: boolean; baseUrl?: string };
  };
  routing?: {
    transcribeNotes?: boolean;
    localOnly?: boolean;
    retention?: VoiceModelRetention;
    stt: {
      kind: VoiceRouteKind;
      baseUrl?: string;
      model?: string;
      language?: string;
      hasApiKey?: boolean;
    };
    tts: {
      kind: VoiceRouteKind;
      baseUrl?: string;
      model?: string;
      voice?: string;
      language?: string;
      format?: "pcm" | "mp3" | "wav" | "opus";
      hasApiKey?: boolean;
    };
  };
  interaction?: {
    endSilenceMs: number;
    vad: VoiceVadMode;
    allowInterrupt: boolean;
    recoverNoise: boolean;
  };
  capabilities?: {
    managedModels?: boolean;
    voiceTranscription?: boolean;
  };
}

export interface VoiceCheckResultView {
  stage: "stt" | "tts";
  ok: boolean;
  latencyMs: number;
  code?: string;
  message: string;
}

export interface VoiceLocalModelItem {
  id: string;
  name: string;
  task: "stt" | "tts" | "vad";
  sizeBytes?: number;
  diskStatus: "not_downloaded" | "downloading" | "verifying" | "ready" | "error";
  memoryStatus?: "unloaded" | "loading" | "loaded";
  progressPercent?: number;
  error?: string | null;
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

export interface BrowserNetworkConfigView {
  deploymentId?: string | null;
  mode: string;
  sourceOrder: string[];
  revision: number;
  byComputer?: Record<string, string[]>;
  runtime?: Record<string, unknown>;
}

export interface ComputerNetworkPolicyRule {
  host: string;
  port: number;
  note?: string;
}

export interface ComputerNetworkPolicyView {
  mode: "block_private" | "allow_private" | string;
  rules: ComputerNetworkPolicyRule[];
  revision: number;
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

export interface ServerUpdateView {
  currentVersion: string;
  agentAvailable: boolean;
  updateChannel: "stable" | "beta" | string;
  request?: {
    requestId: string;
    status: string;
    phase: string;
    message?: string | null;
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
  valid: boolean;
  source?: string | null;
  error?: string | null;
}

export interface AutomationWebhookPublicUrlCheck {
  ok: boolean;
  message: string;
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
