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
