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
  status: string;
  spaceType: SpaceKind;
  enterpriseLifecycle: string;
  ownershipEpoch: number;
  icon?: string | null;
  color?: string | null;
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
}

export interface ApiErrorPayload {
  code: string;
  message: string;
  status: number;
}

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
  readReceipt?: boolean;
  replyTo?: { id: string; senderName: string; excerpt: string } | null;
  thinkingDurationSec?: number;
  thinkingSummary?: string;
  toolCalls?: ToolCallTrace[];
  card?: ChatInteractiveCard;
  branchId?: string | null;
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

export interface ChannelDetailSnapshot {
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
  updatedAt: string;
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
