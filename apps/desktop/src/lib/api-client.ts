import type {
  ActivityPanelOverview,
  ApiErrorPayload,
  AuthConfigResponse,
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  BrowserNetworkConfigView,
  CalendarFeedConfig,
  CalendarFeedRecord,
  CalendarSyncAccountRecord,
  ActivityLogOp,
  ActivityLogTask,
  ActivityLogTaskDetail,
  ChannelActivityRun,
  ChatStopResult,
  ChannelDetailSnapshot,
  ChatMessage,
  ClientBootstrapSnapshot,
  CloudComputerTelemetryItem,
  ComputerNetworkPolicyRule,
  ComputerNetworkPolicyView,
  ConnectedInferenceProvider,
  ConnectInferenceProviderInput,
  CreateBotInput,
  CreateBotResult,
  DeleteBotResult,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  FeatureSettingsView,
  ForwardLibraryItemResult,
  HostMachinePublicView,
  ImageGenerationSettingsView,
  ImageGenerationTestResult,
  ImageModelRef,
  InferenceModelOption,
  InferenceProviderPreset,
  ProviderAuthSession,
  InferenceSelection,
  InferenceSettingsView,
  InferenceTestResult,
  LibraryItem,
  LiveVoiceSession,
  LoginResponse,
  ModelProviderItem,
  NotificationPreferencesView,
  OutcomeAutoAcceptRuleView,
  OutcomeDecision,
  OutcomeRecord,
  PersonalTokenUsageDetailsView,
  PersonalUsagePeriod,
  PluginCenterSnapshot,
  PluginSkillSummary,
  PluginWebhookBaseUrlView,
  RoutineRecord,
  SearchHit,
  SearchResponse,
  ServerRuntimeConfig,
  ServerUpdateView,
  SettingsWorkspaceSnapshot,
  SystemActivityView,
  SidebarLayoutSaved,
  SidebarLayoutWrite,
  SystemVersionView,
  ToolApprovalPolicy,
  ToolCatalogMode,
  TranscriptionCheckResult,
  TranscriptionSettingsView,
  UploadedAssetMeta,
  UserTimeZoneView,
  VncTicketSession,
  VoiceCheckResultView,
  VoiceLocalModelItem,
  VoiceSettingsFullView,
  WebProvidersFullView,
  WebToolKind,
  WebToolStrategy,
  WireProductEvent,
  WorkspaceTokenUsageView,
} from "./types";

export class BotSeatApiError extends Error {
  readonly code: string;
  readonly status: number;
  readonly details?: unknown;

  constructor(payload: ApiErrorPayload) {
    super(payload.message);
    this.name = "BotSeatApiError";
    this.code = payload.code;
    this.status = payload.status;
    this.details = payload.details;
  }
}

export interface ApiClientOptions {
  baseUrl: string;
  getToken: () => string | null;
  onUnauthorized?: () => void;
  fetchImpl?: typeof fetch;
}

export interface WorkspaceApi {
  // Spec 004 core endpoints
  getAuthConfig(): Promise<AuthConfigResponse>;
  login(username: string, password: string, action?: "login" | "setup"): Promise<LoginResponse>;
  signOut(): Promise<void>;
  getClientBootstrap(): Promise<ClientBootstrapSnapshot>;
  getActivityPanel(): Promise<ActivityPanelOverview>;
  /** Recent runs (tasks) of one bot for the activity log. */
  getBotActivityTasks?(botId: string): Promise<ActivityLogTask[]>;
  /** Ordered steps (tool calls) of one run. */
  getActivityTaskDetail?(taskId: string): Promise<ActivityLogTaskDetail>;
  search(query: string): Promise<SearchResponse>;
  pollEvents(after: string, waitMs?: number, signal?: AbortSignal): Promise<WireProductEvent[]>;

  // Spec 005 Chat & Multi-Bot Relay endpoints
  getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot>;
  /** Live bot activity (thinking / tool captions) for a channel. */
  getChannelActivity?(channelId: string): Promise<ChannelActivityRun[]>;
  sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
    options?: {
      clientId?: string;
      attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>;
    },
  ): Promise<ChatMessage>;
  uploadAsset(
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ): Promise<UploadedAssetMeta>;
  downloadAsset(sha256OrUrl: string): Promise<Uint8Array>;
  transcribeAudio(audioBytes: Uint8Array, mimeType: string): Promise<{ text: string }>;
  cancelRun(runId: string): Promise<ChatStopResult>;
  stopChannelRound(channelId: string, expectedRunIds: string[]): Promise<ChatStopResult>;
  stopChannelBranch(channelId: string, branchId: string): Promise<void>;
  submitCardAction(
    channelId: string,
    messageId: string,
    action: Record<string, unknown>,
  ): Promise<ChannelDetailSnapshot>;
  submitChannelSecret(
    channelId: string,
    messageId: string,
    payload: { name: string; value: string; botId?: string | null; protected?: boolean },
  ): Promise<ChannelDetailSnapshot>;

  // Spec 006 Outcomes & Decision Inbox endpoints
  listOutcomes(): Promise<OutcomeRecord[]>;
  createOutcomeIntake(
    intent: string,
    ownerBotName: string,
    attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>,
    options?: { botId?: string | null; clientRequestId?: string },
  ): Promise<OutcomeRecord>;
  approveOutcomeContract(outcomeId: string): Promise<OutcomeRecord>;
  updateOutcomeDueDate(outcomeId: string, dueDate: string): Promise<OutcomeRecord>;
  toggleOutcomeAutoAccept(outcomeId: string, enabled: boolean): Promise<OutcomeRecord>;
  updateHumanAction(
    outcomeId: string,
    workItemId: string,
    action: "start" | "pause" | "complete",
    receipt?: string,
  ): Promise<OutcomeRecord>;
  preApproveEvidence(outcomeId: string, evidenceId: string): Promise<OutcomeRecord>;
  decideOutcomeAcceptance(
    outcomeId: string,
    decision: "accept" | "rework",
    reason?: string,
  ): Promise<OutcomeRecord>;
  listDecisions(): Promise<OutcomeDecision[]>;
  resolveDecision(
    decisionId: string,
    selectedOptions: string[],
    note?: string,
  ): Promise<OutcomeDecision>;
  withdrawDecision(decisionId: string): Promise<OutcomeDecision>;

  // Spec 005/006/010 Routines, Library & Plugin Center endpoints
  listRoutines(): Promise<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig }>;
  toggleRoutine(routineId: string, enabled: boolean): Promise<RoutineRecord>;
  testRunRoutine(routineId: string): Promise<RoutineRecord>;
  listLibrary(): Promise<LibraryItem[]>;
  updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem>;
  forwardLibraryItem?(
    itemId: string,
    targetBotId: string,
    note?: string,
  ): Promise<ForwardLibraryItemResult>;
  materializeLibraryItem?(itemId: string): Promise<LibraryItem>;
  getPluginCenter(): Promise<PluginCenterSnapshot>;
  listPluginSkills?(botId?: string): Promise<PluginSkillSummary[]>;
  togglePluginInstall(pluginId: string, install: boolean): Promise<PluginCenterSnapshot>;
  importCustomConnector(
    kind: "mcp" | "openapi" | "url",
    name: string,
    spec: string,
  ): Promise<PluginCenterSnapshot>;
  updateLazyToolPolicy(
    toolName: string,
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot>;
  updateLazyThreshold(threshold: number): Promise<PluginCenterSnapshot>;

  // Spec 012 Task 2.3 — Settings, VNC One-Time Ticket & Live Voice Opus
  getSettingsWorkspace(): Promise<SettingsWorkspaceSnapshot>;
  saveModelProvider(provider: ModelProviderItem): Promise<SettingsWorkspaceSnapshot>;
  testModelProvider(providerId: string): Promise<SettingsWorkspaceSnapshot>;
  updateServerRuntime(patch: Partial<ServerRuntimeConfig>): Promise<SettingsWorkspaceSnapshot>;
  updateWebProvider(providerId: string, enabled: boolean): Promise<SettingsWorkspaceSnapshot>;
  updateNotificationPrefs(
    patch: Partial<SettingsWorkspaceSnapshot["notifications"]>,
  ): Promise<SettingsWorkspaceSnapshot>;
  issueVncTicket(botId: string): Promise<VncTicketSession>;
  setVncControlMode(
    ticketId: string,
    mode: "observe" | "take_over" | "release",
  ): Promise<VncTicketSession>;
  startLiveVoice(
    channelId: string,
    mode: "direct" | "group",
    mimeType: string,
  ): Promise<LiveVoiceSession>;
  interruptLiveVoice(sessionId: string): Promise<LiveVoiceSession>;
  toggleLiveVoiceCascadeHud(sessionId: string, active: boolean): Promise<LiveVoiceSession>;
  stopLiveVoice(sessionId: string): Promise<void>;

  // First-run onboarding: inference provider setup & first bot creation
  listInferencePresets(): Promise<InferenceProviderPreset[]>;
  getInferenceSettings(providerId?: string): Promise<InferenceSettingsView>;
  connectInferenceProvider(input: ConnectInferenceProviderInput): Promise<ConnectedInferenceProvider>;
  startProviderAuth(providerId: string, method: ProviderAuthSession["method"]): Promise<ProviderAuthSession>;
  getProviderAuth(sessionId: string): Promise<ProviderAuthSession>;
  respondProviderAuth(sessionId: string, value: string): Promise<ProviderAuthSession>;
  cancelProviderAuth(sessionId: string): Promise<void>;
  selectInferenceModel(selection: InferenceSelection, signal?: AbortSignal): Promise<InferenceSelection>;
  testInference(selection: { providerId: string; modelId: string }, signal?: AbortSignal): Promise<InferenceTestResult>;
  createBot(input: CreateBotInput): Promise<CreateBotResult>;
  deleteBot?(botId: string, options?: { confirm?: boolean }): Promise<DeleteBotResult>;

  // Complete Settings Modal APIs (wired to real botseat-server routes)
  getTimeZone?(): Promise<UserTimeZoneView>;
  patchTimeZone?(patch: {
    detectedTimeZone?: string;
    overrideTimeZone?: string | null;
  }): Promise<UserTimeZoneView>;
  getNotificationPreferences?(): Promise<NotificationPreferencesView>;
  patchNotificationPreferences?(patch: {
    smartEnabled?: boolean;
    botMessageLevel?: "every_message" | "final_only";
  }): Promise<NotificationPreferencesView>;
  getFeatureSettings?(): Promise<FeatureSettingsView>;
  patchFeatureSettings?(patch: Record<string, unknown>): Promise<FeatureSettingsView>;
  getWorkspaceTokenUsage?(window?: string): Promise<WorkspaceTokenUsageView>;
  getPersonalTokenUsageDetails?(
    period: PersonalUsagePeriod,
    tzOffsetMinutes: number,
  ): Promise<PersonalTokenUsageDetailsView>;
  disconnectInferenceProvider?(providerId: string): Promise<void>;
  removeCustomInferenceProvider?(providerId: string): Promise<void>;
  getImageGenerationSettings?(): Promise<ImageGenerationSettingsView>;
  putImageGenerationSettings?(input: {
    model: ImageModelRef | null;
    editModel: ImageModelRef | null;
    maxCallsPerTurn: number | null;
  }): Promise<ImageGenerationSettingsView>;
  testImageGeneration?(input: {
    providerId: string;
    modelId: string;
    mode: "generate" | "edit";
  }): Promise<ImageGenerationTestResult>;
  getTranscriptionSettings?(): Promise<TranscriptionSettingsView>;
  putTranscriptionSettings?(input: {
    enabled: boolean;
    provider: string;
    baseUrl?: string | null;
    model: string;
    language: string;
    apiKey?: string | null;
    clearApiKey?: boolean;
  }): Promise<TranscriptionSettingsView>;
  checkTranscription?(): Promise<TranscriptionCheckResult>;
  getVoiceSettings?(): Promise<VoiceSettingsFullView>;
  putVoiceSettings?(input: Record<string, unknown>): Promise<VoiceSettingsFullView>;
  checkVoiceStage?(stage: "stt" | "tts"): Promise<VoiceCheckResultView>;
  listVoiceLocalModels?(): Promise<{ models: VoiceLocalModelItem[] }>;
  runVoiceLocalModelAction?(input: {
    modelId: string;
    action: "download" | "cancel" | "delete" | "load" | "unload";
  }): Promise<{ models: VoiceLocalModelItem[] }>;
  listExecutionEnvironments?(): Promise<{ computers: ExecutionEnvironmentView[] }>;
  createExecutionEnvironment?(input: {
    name: string;
    endpointUrl: string;
    controlToken?: string;
    browserProfileMode: "shared" | "isolated";
    isDefault?: boolean;
    notes?: string;
  }): Promise<ExecutionEnvironmentView>;
  updateExecutionEnvironment?(
    id: string,
    patch: {
      name?: string;
      endpointUrl?: string;
      controlToken?: string;
      browserProfileMode?: "shared" | "isolated";
      isDefault?: boolean;
      notes?: string;
    },
  ): Promise<ExecutionEnvironmentView>;
  deleteExecutionEnvironment?(id: string): Promise<void>;
  testExecutionEnvironment?(id: string): Promise<ExecutionEnvironmentTestResult>;
  getExecutionEnvironmentsTelemetry?(): Promise<{ items: CloudComputerTelemetryItem[] }>;
  // Server-persisted sidebar layout (pins + sections), shared by every client of the account
  getSidebarLayout?(): Promise<SidebarLayoutSaved>;
  saveSidebarLayout?(write: SidebarLayoutWrite): Promise<SidebarLayoutSaved>;
  getBrowserNetworkSettings?(): Promise<BrowserNetworkConfigView>;
  patchBrowserNetworkSettings?(patch: {
    mode?: string;
    sourceOrder?: string[];
    expectedRevision?: number;
    computerId?: string;
  }): Promise<BrowserNetworkConfigView>;
  retryBrowserNetwork?(): Promise<BrowserNetworkConfigView>;
  getComputerNetworkPolicy?(computerId?: string): Promise<ComputerNetworkPolicyView>;
  patchComputerNetworkPolicy?(patch: {
    computerId?: string;
    mode: string;
    rules: ComputerNetworkPolicyRule[];
    expectedRevision: number;
  }): Promise<ComputerNetworkPolicyView>;
  listOutcomeAutoAcceptRules?(): Promise<OutcomeAutoAcceptRuleView[]>;
  createOutcomeAutoAcceptRule?(input: {
    name: string;
    routineId?: string | null;
    botId?: string | null;
    sourceKind?: string | null;
  }): Promise<OutcomeAutoAcceptRuleView>;
  updateOutcomeAutoAcceptRule?(
    id: string,
    patch: {
      name?: string;
      routineId?: string | null;
      botId?: string | null;
      sourceKind?: string | null;
      enabled?: boolean;
    },
  ): Promise<OutcomeAutoAcceptRuleView>;
  deleteOutcomeAutoAcceptRule?(id: string): Promise<void>;
  listCalendarFeeds?(): Promise<CalendarFeedRecord[]>;
  createCalendarFeed?(name: string): Promise<CalendarFeedRecord>;
  deleteCalendarFeed?(id: string): Promise<void>;
  listCalendarSyncAccounts?(): Promise<CalendarSyncAccountRecord[]>;
  createCalendarSyncAccount?(label: string): Promise<CalendarSyncAccountRecord>;
  deleteCalendarSyncAccount?(id: string): Promise<void>;
  getSystemVersion?(): Promise<SystemVersionView>;
  getSystemUpdate?(): Promise<ServerUpdateView>;
  triggerSystemUpdate?(): Promise<ServerUpdateView>;
  getUpdateChannel?(): Promise<{ channel: "stable" | "beta" }>;
  putUpdateChannel?(channel: "stable" | "beta"): Promise<{ channel: "stable" | "beta" }>;
  getSystemActivity?(): Promise<SystemActivityView>;
  getAutomationWebhookPublicUrl?(): Promise<AutomationWebhookPublicUrlView>;
  putAutomationWebhookPublicUrl?(publicUrl: string): Promise<AutomationWebhookPublicUrlView>;
  checkAutomationWebhookPublicUrl?(publicUrl: string): Promise<AutomationWebhookPublicUrlCheck>;
  getPluginWebhookBaseUrl?(): Promise<PluginWebhookBaseUrlView>;
  putPluginWebhookBaseUrl?(baseUrl: string | null): Promise<PluginWebhookBaseUrlView>;
  listMachines?(): Promise<HostMachinePublicView[]>;
  patchMachine?(machineId: string, enabled: boolean): Promise<HostMachinePublicView>;
  deleteMachine?(machineId: string): Promise<void>;
  cleanupMachines?(mode: "offline" | "duplicates"): Promise<void>;
  getWebProvidersConfig?(): Promise<WebProvidersFullView>;
  patchWebProvidersConfig?(patch: {
    search?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    fetch?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    keys?: Array<{ tool: WebToolKind; provider: string; apiKey: string | null }>;
  }): Promise<WebProvidersFullView>;
  checkWebProviderConfig?(tool: WebToolKind, provider: string): Promise<WebProvidersFullView>;
}

export class HttpWorkspaceApi implements WorkspaceApi {
  private readonly baseUrl: string;
  private readonly getToken: () => string | null;
  private readonly onUnauthorized?: () => void;
  private readonly fetchImpl: typeof fetch;

  constructor(options: ApiClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.getToken = options.getToken;
    this.onUnauthorized = options.onUnauthorized;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  }

  getBaseUrl(): string {
    return this.baseUrl;
  }

  buildHeaders(extra?: Record<string, string>): HeadersInit {
    const headers: Record<string, string> = {
      Accept: "application/json",
      ...extra,
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    return headers;
  }

  private async request<T>(
    path: string,
    init: RequestInit = {},
    allowUnauthorizedCallback = true,
  ): Promise<T> {
    const url = `${this.baseUrl}${path}`;
    const headers = this.buildHeaders(
      init.body ? { "Content-Type": "application/json" } : undefined,
    );

    let response: Response;
    try {
      response = await this.fetchImpl(url, {
        ...init,
        credentials: "include",
        headers: {
          ...headers,
          ...(init.headers as Record<string, string> | undefined),
        },
      });
    } catch (err) {
      throw new BotSeatApiError({
        code: "network_unreachable",
        message: err instanceof Error ? err.message : "Network request failed",
        status: 0,
      });
    }

    if (response.status === 401 && allowUnauthorizedCallback) {
      this.onUnauthorized?.();
    }

    const text = await response.text();
    let parsed: unknown = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }

    if (!response.ok) {
      const errObj =
        parsed && typeof parsed === "object" && "error" in parsed
          ? (parsed as { error?: { code?: string; message?: string; details?: unknown } }).error
          : null;
      throw new BotSeatApiError({
        code: errObj?.code ?? `http_${response.status}`,
        message: errObj?.message ?? (text || `Request failed (${response.status})`),
        status: response.status,
        details: errObj?.details,
      });
    }

    return parsed as T;
  }

  async getAuthConfig(): Promise<AuthConfigResponse> {
    return this.request<AuthConfigResponse>("/api/auth/config", { method: "GET" }, false);
  }

  async login(username: string, password: string, action: "login" | "setup" = "login"): Promise<LoginResponse> {
    return this.request<LoginResponse>(
      action === "setup" ? "/api/auth/setup" : "/api/auth/login",
      { method: "POST", body: JSON.stringify({ username, password }) },
      false,
    );
  }

  async signOut(): Promise<void> {
    await this.request<{ ok: boolean }>("/api/auth/sign-out", { method: "POST" }, false);
  }

  async getClientBootstrap(): Promise<ClientBootstrapSnapshot> {
    return this.request<ClientBootstrapSnapshot>("/api/v0/client-bootstrap", { method: "GET" });
  }

  async getActivityPanel(): Promise<ActivityPanelOverview> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/activity/panel", {
      method: "GET",
    });
    const bots = Array.isArray(raw.bots) ? raw.bots : [];
    const items = bots.map((b, idx) => {
      const rec = (b && typeof b === "object" ? b : {}) as Record<string, unknown>;
      return {
        id: String(rec.botId ?? rec.id ?? idx),
        title: String(rec.summary ?? rec.title ?? rec.name ?? "Active task"),
        botName:
          typeof rec.botName === "string"
            ? rec.botName
            : typeof rec.name === "string"
              ? rec.name
              : undefined,
        status: String(rec.status ?? "idle"),
        updatedAt: String(rec.updatedAt ?? new Date().toISOString()),
      };
    });
    return {
      runningCount: Number(raw.runningCount ?? raw.activeRunsCount ?? 0),
      needsMeCount: Number(raw.needsMeCount ?? raw.pendingApprovalsCount ?? 0),
      items,
    };
  }

  async getBotActivityTasks(botId: string): Promise<ActivityLogTask[]> {
    const raw = await this.request<{ today?: unknown[]; earlier?: unknown[] }>(
      `/api/v0/activity/panel/bots/${encodeURIComponent(botId)}`,
      { method: "GET" },
    );
    return [...(raw?.today ?? []), ...(raw?.earlier ?? [])]
      .map(normalizeActivityLogTask)
      .filter((t): t is ActivityLogTask => t !== null);
  }

  async getActivityTaskDetail(taskId: string): Promise<ActivityLogTaskDetail> {
    const raw = await this.request<{ task?: unknown; ops?: unknown[]; truncated?: boolean }>(
      `/api/v0/activity/panel/tasks/${encodeURIComponent(taskId)}`,
      { method: "GET" },
    );
    return {
      task: normalizeActivityLogTask(raw?.task),
      ops: Array.isArray(raw?.ops)
        ? raw.ops.map(normalizeActivityLogOp).filter((o): o is ActivityLogOp => o !== null)
        : [],
      truncated: raw?.truncated === true,
    };
  }

  async search(query: string): Promise<SearchResponse> {
    const trimmed = query.trim();
    if (!trimmed) {
      return { query: "", hits: [] };
    }
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/search?q=${encodeURIComponent(trimmed)}`,
      { method: "GET" },
    );
    const list = Array.isArray(raw.results)
      ? raw.results
      : Array.isArray(raw.hits)
        ? raw.hits
        : [];
    const hits: SearchHit[] = list.map((entry, idx) => {
      const rec = (entry && typeof entry === "object" ? entry : {}) as Record<string, unknown>;
      return {
        id: String(rec.id ?? idx),
        kind: String(rec.kind ?? rec.type ?? "message"),
        title: String(rec.title ?? rec.channelName ?? rec.botName ?? "Result"),
        snippet: String(rec.snippet ?? rec.content ?? rec.description ?? ""),
        channelId: typeof rec.channelId === "string" ? rec.channelId : null,
        botId: typeof rec.botId === "string" ? rec.botId : null,
        createdAt: typeof rec.createdAt === "string" ? rec.createdAt : null,
      };
    });
    return { query: trimmed, hits };
  }

  async pollEvents(
    after: string,
    waitMs = 25_000,
    signal?: AbortSignal,
  ): Promise<WireProductEvent[]> {
    const params = new URLSearchParams({
      after,
      waitMs: String(Math.min(Math.max(waitMs, 0), 25_000)),
    });
    const raw = await this.request<{ events?: WireProductEvent[] }>(
      `/api/v0/events/poll?${params.toString()}`,
      { method: "GET", signal },
    );
    return Array.isArray(raw.events) ? raw.events : [];
  }

  private normalizeChatMessage(raw: unknown, fallbackChannelId: string): ChatMessage {
    const rec = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const meta =
      rec.metadata && typeof rec.metadata === "object"
        ? (rec.metadata as Record<string, unknown>)
        : null;
    const rawAttachments = Array.isArray(rec.attachments)
      ? rec.attachments
      : Array.isArray(meta?.attachments)
        ? meta.attachments
        : [];
    const attachments = rawAttachments
      .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
      .map((a) => {
        const sha256 =
          typeof a.sha256 === "string"
            ? a.sha256
            : typeof a.assetSha256 === "string"
              ? a.assetSha256
              : undefined;
        return {
          id: String(a.id ?? sha256 ?? a.fileName ?? a.name ?? "att"),
          sha256,
          name: String(a.name ?? a.fileName ?? a.file_name ?? "attachment"),
          mimeType: String(a.mimeType ?? a.mime_type ?? "application/octet-stream"),
          byteSize: Number(a.byteSize ?? a.byte_size ?? 0),
          url:
            typeof a.url === "string"
              ? a.url
              : sha256
                ? `${this.baseUrl}/api/v0/assets/${encodeURIComponent(sha256)}`
                : undefined,
        };
      });

    const senderKindRaw = String(rec.senderKind ?? rec.sender_kind ?? "bot");
    const senderKind: ChatMessage["senderKind"] =
      senderKindRaw === "user" || senderKindRaw === "system" ? senderKindRaw : "bot";
    const rawSenderBotId = rec.senderBotId ?? rec.sender_bot_id;
    const senderBotId =
      typeof rawSenderBotId === "string" && rawSenderBotId.trim().length > 0
        ? rawSenderBotId
        : null;
    const rawBranchId = rec.branchId ?? rec.branch_id;
    const branchId =
      typeof rawBranchId === "string" && rawBranchId.trim().length > 0 ? rawBranchId : null;

    return {
      ...(rec as unknown as ChatMessage),
      id: String(rec.id ?? `msg-${Date.now()}`),
      channelId: String(rec.channelId ?? rec.channel_id ?? fallbackChannelId),
      senderKind,
      senderBotId,
      senderName: String(
        rec.senderName ?? rec.sender_name ?? rec.senderId ?? rec.sender_id ?? senderKind,
      ),
      content: String(rec.content ?? ""),
      createdAt: String(rec.createdAt ?? rec.created_at ?? new Date().toISOString()),
      nonce:
        typeof rec.nonce === "string"
          ? rec.nonce
          : typeof rec.clientId === "string"
            ? rec.clientId
            : typeof rec.client_id === "string"
              ? rec.client_id
              : undefined,
      branchId,
      attachments: attachments.length > 0 ? attachments : undefined,
    };
  }

  async getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot> {
    const raw = await this.request<ChannelDetailSnapshot & { messages?: unknown[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/history`,
      { method: "GET" },
    );
    return {
      ...raw,
      channelId: raw.channelId || channelId,
      messages: Array.isArray(raw.messages)
        ? raw.messages.map((m) => this.normalizeChatMessage(m, channelId))
        : [],
    };
  }

  async getChannelActivity(channelId: string): Promise<ChannelActivityRun[]> {
    const raw = await this.request<{ runs?: unknown[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/activity`,
      { method: "GET" },
    );
    if (!Array.isArray(raw?.runs)) return [];
    return raw.runs
      .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === "object")
      .map((r) => {
        const item =
          r.activity && typeof r.activity === "object"
            ? (r.activity as Record<string, unknown>)
            : null;
        return {
          runId: String(r.runId ?? ""),
          origin: typeof r.origin === "string" ? r.origin : undefined,
          routine: r.routine === true,
          botId: String(r.botId ?? ""),
          status: String(r.status ?? "running"),
          channelId: typeof r.channelId === "string" ? r.channelId : null,
          createdAt: String(r.createdAt ?? new Date().toISOString()),
          startedAt: typeof r.startedAt === "string" ? r.startedAt : null,
          committed: r.committed === true,
          activity: item
            ? {
                kind: String(item.kind ?? "tool"),
                status: typeof item.status === "string" ? item.status : null,
                toolName: typeof item.toolName === "string" ? item.toolName : null,
                createdAt: typeof item.createdAt === "string" ? item.createdAt : null,
              }
            : null,
        };
      });
  }

  async sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
    options?: {
      clientId?: string;
      attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>;
    },
  ): Promise<ChatMessage> {
    const metadata: Record<string, unknown> = {};
    if (replyToId) {
      metadata.replyToMessageId = replyToId;
    }
    if (options?.attachments && options.attachments.length > 0) {
      metadata.attachments = options.attachments;
    }
    const effectiveContent =
      content.trim() ||
      (options?.attachments?.length
        ? options.attachments.map((a) => `[${a.fileName}]`).join(" ")
        : "");

    const raw = await this.request<
      Record<string, unknown> | { message: Record<string, unknown>; duplicate?: boolean }
    >(`/api/v0/channels/${encodeURIComponent(channelId)}/messages`, {
      method: "POST",
      body: JSON.stringify({
        content: effectiveContent,
        clientId: options?.clientId ?? `msg-${Date.now()}`,
        metadata: Object.keys(metadata).length > 0 ? metadata : undefined,
      }),
    });
    const unwrapped =
      raw && typeof raw === "object" && "message" in raw && raw.message ? raw.message : raw;
    return this.normalizeChatMessage(unwrapped, channelId);
  }

  /**
   * Streams raw binary bytes to `POST /api/v0/assets` with `Content-Type` and
   * percent-encoded `x-file-name` header, matching `crates/botseat-server/src/assets/http.rs`.
   */
  async uploadAsset(
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ): Promise<UploadedAssetMeta> {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);

    const headers: Record<string, string> = {
      Accept: "application/json",
      "Content-Type": mimeType || "application/octet-stream",
      "x-file-name": encodeURIComponent(fileName),
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }

    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/assets`, {
      method: "POST",
      headers,
      body: copy,
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: `Asset upload failed (${res.status})`,
      });
    }
    const meta = (await res.json()) as UploadedAssetMeta;
    return {
      ...meta,
      url: meta.url ?? `${this.baseUrl}/api/v0/assets/${encodeURIComponent(meta.sha256)}`,
    };
  }

  async downloadAsset(sha256OrUrl: string): Promise<Uint8Array> {
    const url =
      sha256OrUrl.startsWith("http://") || sha256OrUrl.startsWith("https://")
        ? sha256OrUrl
        : sha256OrUrl.startsWith("/")
          ? `${this.baseUrl}${sha256OrUrl}`
          : `${this.baseUrl}/api/v0/assets/${encodeURIComponent(sha256OrUrl)}`;
    const headers: Record<string, string> = {};
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const res = await this.fetchImpl(url, { method: "GET", headers });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: `Asset download failed (${res.status})`,
      });
    }
    return new Uint8Array(await res.arrayBuffer());
  }

  /**
   * Uploads recorded audio via `multipart/form-data` (`file` field carrying real extension
   * `voice.webm` / `voice.m4a` and MIME type) to `POST /api/v0/transcriptions`,
   * matching `crates/botseat-server/src/model_gateway/transcription.rs`.
   */
  async transcribeAudio(audioBytes: Uint8Array, mimeType: string): Promise<{ text: string }> {
    const resolvedMime = mimeType || "audio/webm";
    const ext = resolvedMime.includes("mp4") || resolvedMime.includes("m4a") ? "m4a" : "webm";
    const copy = new Uint8Array(audioBytes.byteLength);
    copy.set(audioBytes);
    const form = new FormData();
    form.append("file", new Blob([copy], { type: resolvedMime }), `voice.${ext}`);

    const headers: Record<string, string> = {
      Accept: "application/json",
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/transcriptions`, {
      method: "POST",
      headers,
      body: form,
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      let msg = `Transcription failed (${res.status})`;
      try {
        const errBody = (await res.json()) as { error?: { message?: string } };
        if (errBody?.error?.message) msg = errBody.error.message;
      } catch {
        // ignore non-JSON body
      }
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: msg,
      });
    }
    const data = (await res.json()) as { text?: string };
    return { text: String(data.text ?? "") };
  }

  async cancelRun(runId: string): Promise<ChatStopResult> {
    return this.request(`/api/v0/runs/${encodeURIComponent(runId)}/cancel`, { method: "POST" });
  }

  async stopChannelRound(channelId: string, expectedRunIds: string[]): Promise<ChatStopResult> {
    return this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/round/stop`, {
      method: "POST",
      body: JSON.stringify({ expectedRunIds }),
    });
  }

  async stopChannelBranch(channelId: string, branchId: string): Promise<void> {
    await this.request<unknown>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/branches/${encodeURIComponent(branchId)}/stop`,
      { method: "POST" },
    );
  }

  async submitCardAction(
    channelId: string,
    messageId: string,
    action: Record<string, unknown>,
  ): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/widget-response`,
      { method: "POST", body: JSON.stringify(action) },
    );
    return this.getChannelDetail(channelId);
  }

  async submitChannelSecret(
    channelId: string,
    messageId: string,
    payload: { name: string; value: string; botId?: string | null; protected?: boolean },
  ): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/secret`,
      {
        method: "POST",
        body: JSON.stringify({
          name: payload.name,
          value: payload.value,
          botId: payload.botId ?? undefined,
          protected: payload.protected ?? true,
        }),
      },
    );
    return this.getChannelDetail(channelId);
  }

  async listOutcomes(): Promise<OutcomeRecord[]> {
    const raw = await this.request<{ outcomes?: OutcomeRecord[] }>("/api/v0/outcomes", {
      method: "GET",
    });
    return raw.outcomes ?? [];
  }

  async createOutcomeIntake(
    intent: string,
    ownerBotName: string,
    attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>,
    options?: { botId?: string | null; clientRequestId?: string },
  ): Promise<OutcomeRecord> {
    const uuidPattern =
      /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
    const clientRequestId =
      options?.clientRequestId ?? `intake-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    return this.request<OutcomeRecord>("/api/v0/outcomes/intake", {
      method: "POST",
      body: JSON.stringify({
        text: intent,
        ownerBotName,
        botId: options?.botId && uuidPattern.test(options.botId) ? options.botId : undefined,
        clientRequestId,
        attachments: attachments && attachments.length > 0 ? attachments : undefined,
      }),
    });
  }

  async approveOutcomeContract(outcomeId: string): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}/contract/approve`,
      { method: "POST" },
    );
  }

  async updateOutcomeDueDate(outcomeId: string, dueDate: string): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}/schedule`,
      { method: "PATCH", body: JSON.stringify({ dueDate }) },
    );
  }

  async toggleOutcomeAutoAccept(outcomeId: string, enabled: boolean): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}/auto-accept`,
      { method: "PATCH", body: JSON.stringify({ enabled }) },
    );
  }

  async updateHumanAction(
    outcomeId: string,
    workItemId: string,
    action: "start" | "pause" | "complete",
    receipt?: string,
  ): Promise<OutcomeRecord> {
    const path =
      action === "complete"
        ? `/api/v0/work-items/${encodeURIComponent(workItemId)}/receipts`
        : `/api/v0/work-items/${encodeURIComponent(workItemId)}/${action}`;
    await this.request<unknown>(path, {
      method: "POST",
      body: JSON.stringify({ outcomeId, receipt }),
    });
    const list = await this.listOutcomes();
    const found = list.find((o) => o.id === outcomeId);
    if (!found) {
      throw new BotSeatApiError({ code: "not_found", message: "Outcome not found", status: 404 });
    }
    return found;
  }

  async preApproveEvidence(outcomeId: string, evidenceId: string): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}/evidences/${encodeURIComponent(evidenceId)}/pre-approve`,
      { method: "POST" },
    );
  }

  async decideOutcomeAcceptance(
    outcomeId: string,
    decision: "accept" | "rework",
    reason?: string,
  ): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}/acceptance`,
      { method: "POST", body: JSON.stringify({ decision, reason }) },
    );
  }

  async listDecisions(): Promise<OutcomeDecision[]> {
    const raw = await this.request<{ decisions?: OutcomeDecision[] }>("/api/v0/outcome-inbox", {
      method: "GET",
    });
    return raw.decisions ?? [];
  }

  async resolveDecision(
    decisionId: string,
    selectedOptions: string[],
    note?: string,
  ): Promise<OutcomeDecision> {
    return this.request<OutcomeDecision>(
      `/api/v0/decisions/${encodeURIComponent(decisionId)}/resolve`,
      { method: "POST", body: JSON.stringify({ selectedOptions, note }) },
    );
  }

  async withdrawDecision(decisionId: string): Promise<OutcomeDecision> {
    return this.request<OutcomeDecision>(
      `/api/v0/decisions/${encodeURIComponent(decisionId)}/withdraw`,
      { method: "POST" },
    );
  }

  async listRoutines(): Promise<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig }> {
    return this.request<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig }>(
      "/api/v0/routines",
      { method: "GET" },
    );
  }

  async toggleRoutine(routineId: string, enabled: boolean): Promise<RoutineRecord> {
    return this.request<RoutineRecord>(`/api/v0/routines/${encodeURIComponent(routineId)}`, {
      method: "PATCH",
      body: JSON.stringify({ enabled }),
    });
  }

  async testRunRoutine(routineId: string): Promise<RoutineRecord> {
    return this.request<RoutineRecord>(
      `/api/v0/routines/${encodeURIComponent(routineId)}/test-run`,
      { method: "POST" },
    );
  }

  async listLibrary(): Promise<LibraryItem[]> {
    const [activeRes, archivedRes, trashRes] = await Promise.all([
      this.request<{ items?: ServerLibraryEntryRaw[] }>("/api/v0/library/entries?scope=all&limit=100", {
        method: "GET",
      }),
      this.request<{ items?: ServerLibraryEntryRaw[] }>("/api/v0/library/entries?scope=archived&limit=100", {
        method: "GET",
      }),
      this.request<{ items?: ServerLibraryEntryRaw[] }>("/api/v0/library/entries?scope=trash&limit=100", {
        method: "GET",
      }),
    ]);
    const merged = [
      ...(activeRes.items ?? []),
      ...(archivedRes.items ?? []),
      ...(trashRes.items ?? []),
    ];
    const byId = new Map<string, LibraryItem>();
    for (const raw of merged) {
      const item = normalizeServerLibraryEntry(raw);
      byId.set(item.id, item);
    }
    return Array.from(byId.values());
  }

  async updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem> {
    const encodedId = encodeURIComponent(itemId);
    let raw: ServerLibraryEntryRaw | null = null;
    if (patch.trashed === true) {
      raw = await this.request<ServerLibraryEntryRaw>(
        `/api/v0/library/entries/${encodedId}/trash`,
        { method: "POST", body: JSON.stringify({}) },
      );
    } else if (patch.trashed === false) {
      raw = await this.request<ServerLibraryEntryRaw>(
        `/api/v0/library/entries/${encodedId}/restore`,
        { method: "POST", body: JSON.stringify({}) },
      );
    }
    if (typeof patch.pinned === "boolean" && patch.trashed !== true) {
      raw = await this.request<ServerLibraryEntryRaw>(
        `/api/v0/library/entries/${encodedId}/pin`,
        { method: "POST", body: JSON.stringify({ pinned: patch.pinned }) },
      );
    }
    if (!raw) {
      throw new BotSeatApiError({
        code: "invalid_request",
        message: "No library update field supplied",
        status: 400,
      });
    }
    return normalizeServerLibraryEntry(raw);
  }

  async forwardLibraryItem(
    itemId: string,
    targetBotId: string,
    note?: string,
  ): Promise<ForwardLibraryItemResult> {
    const raw = await this.request<{
      ok: boolean;
      channelId: string;
      messageId: string;
      targetBotId: string;
      entry: ServerLibraryEntryRaw;
    }>(`/api/v0/library/entries/${encodeURIComponent(itemId)}/forward`, {
      method: "POST",
      body: JSON.stringify({ targetBotId, note: note?.trim() || undefined }),
    });
    return {
      ok: Boolean(raw.ok),
      channelId: raw.channelId,
      messageId: raw.messageId,
      targetBotId: raw.targetBotId,
      entry: normalizeServerLibraryEntry(raw.entry),
    };
  }

  async materializeLibraryItem(itemId: string): Promise<LibraryItem> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(itemId)}/materialize`,
      { method: "POST" },
    );
    return normalizeServerLibraryEntry(raw);
  }

  async getPluginCenter(): Promise<PluginCenterSnapshot> {
    const raw = await this.request<Partial<PluginCenterSnapshot>>("/api/v0/plugins", {
      method: "GET",
    });
    return {
      plugins: Array.isArray(raw?.plugins) ? raw.plugins : [],
      lazyThreshold: typeof raw?.lazyThreshold === "number" ? raw.lazyThreshold : 16,
      tools: Array.isArray(raw?.tools) ? raw.tools : [],
    };
  }

  async listPluginSkills(botId?: string): Promise<PluginSkillSummary[]> {
    const query = botId ? `?botId=${encodeURIComponent(botId)}` : "";
    const raw = await this.request<{ skills?: PluginSkillSummary[] }>(
      `/api/v0/plugin-skills${query}`,
      { method: "GET" },
    );
    return Array.isArray(raw?.skills) ? raw.skills : [];
  }

  async togglePluginInstall(pluginId: string, install: boolean): Promise<PluginCenterSnapshot> {
    await this.request<unknown>(
      `/api/v0/plugins/${encodeURIComponent(pluginId)}/${install ? "install" : "uninstall"}`,
      { method: "POST" },
    );
    return this.getPluginCenter();
  }

  async importCustomConnector(
    kind: "mcp" | "openapi" | "url",
    name: string,
    spec: string,
  ): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/import", {
      method: "POST",
      body: JSON.stringify({ kind, name, spec }),
    });
    return this.getPluginCenter();
  }

  async updateLazyToolPolicy(
    toolName: string,
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/lazy-catalog/tools", {
      method: "PATCH",
      body: JSON.stringify({ toolName, ...patch }),
    });
    return this.getPluginCenter();
  }

  async updateLazyThreshold(threshold: number): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/lazy-catalog/threshold", {
      method: "PATCH",
      body: JSON.stringify({ threshold }),
    });
    return this.getPluginCenter();
  }

  async getSettingsWorkspace(): Promise<SettingsWorkspaceSnapshot> {
    const raw = await this.request<Partial<SettingsWorkspaceSnapshot>>("/api/v0/settings", {
      method: "GET",
    });
    return {
      modelProviders: Array.isArray(raw?.modelProviders) ? raw.modelProviders : [],
      tokenUsage: {
        status: raw?.tokenUsage?.status ?? "unavailable",
        periodLabel: raw?.tokenUsage?.periodLabel ?? "current_month",
        inputTokens: raw?.tokenUsage?.inputTokens ?? null,
        outputTokens: raw?.tokenUsage?.outputTokens ?? null,
        totalRequests: raw?.tokenUsage?.totalRequests ?? null,
        quotaLabel: raw?.tokenUsage?.quotaLabel ?? null,
      },
      voiceNotes: {
        enabled: Boolean(raw?.voiceNotes?.enabled),
        autoTranscribe: Boolean(raw?.voiceNotes?.autoTranscribe),
        language: raw?.voiceNotes?.language ?? "zh-CN",
        modelName: raw?.voiceNotes?.modelName ?? null,
      },
      serverRuntime: {
        sandboxMode: raw?.serverRuntime?.sandboxMode ?? "docker",
        cloudDesktopResolution: raw?.serverRuntime?.cloudDesktopResolution ?? "1280x800",
        remoteAccessMode: raw?.serverRuntime?.remoteAccessMode ?? "local",
        instanceVersion: raw?.serverRuntime?.instanceVersion ?? "v0.1.0",
        desktopVersion: raw?.serverRuntime?.desktopVersion ?? "0.1.0",
        updateTrack: raw?.serverRuntime?.updateTrack ?? "stable",
      },
      webProviders: Array.isArray(raw?.webProviders) ? raw.webProviders : [],
      notifications: {
        enabled: raw?.notifications?.enabled ?? true,
        throttleSeconds: raw?.notifications?.throttleSeconds ?? 5,
        soundEnabled: raw?.notifications?.soundEnabled ?? true,
        onlyWhenUnfocused: raw?.notifications?.onlyWhenUnfocused ?? true,
      },
      localComputer: {
        deviceName: raw?.localComputer?.deviceName ?? "Local Computer",
        screenControlAuthorized: Boolean(raw?.localComputer?.screenControlAuthorized),
      },
    };
  }

  async saveModelProvider(provider: ModelProviderItem): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings/model-providers", {
      method: "POST",
      body: JSON.stringify(provider),
    });
  }

  async testModelProvider(providerId: string): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>(
      `/api/v0/settings/model-providers/${encodeURIComponent(providerId)}/test`,
      { method: "POST" },
    );
  }

  async updateServerRuntime(
    patch: Partial<ServerRuntimeConfig>,
  ): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings/server-runtime", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async updateWebProvider(
    providerId: string,
    enabled: boolean,
  ): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>(
      `/api/v0/settings/web-providers/${encodeURIComponent(providerId)}`,
      { method: "PATCH", body: JSON.stringify({ enabled }) },
    );
  }

  async updateNotificationPrefs(
    patch: Partial<SettingsWorkspaceSnapshot["notifications"]>,
  ): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings/notifications", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async issueVncTicket(botId: string): Promise<VncTicketSession> {
    return this.request<VncTicketSession>(`/api/v0/computer/${encodeURIComponent(botId)}/vnc-ticket`, {
      method: "POST",
    });
  }

  async setVncControlMode(
    ticketId: string,
    mode: "observe" | "take_over" | "release",
  ): Promise<VncTicketSession> {
    return this.request<VncTicketSession>(`/api/v0/computer/vnc/${encodeURIComponent(ticketId)}`, {
      method: "PATCH",
      body: JSON.stringify({ mode }),
    });
  }

  async startLiveVoice(
    channelId: string,
    mode: "direct" | "group",
    mimeType: string,
  ): Promise<LiveVoiceSession> {
    return this.request<LiveVoiceSession>("/api/v0/voice/live/start", {
      method: "POST",
      body: JSON.stringify({ channelId, mode, mimeType }),
    });
  }

  async interruptLiveVoice(sessionId: string): Promise<LiveVoiceSession> {
    return this.request<LiveVoiceSession>(
      `/api/v0/voice/live/${encodeURIComponent(sessionId)}/interrupt`,
      { method: "POST" },
    );
  }

  async toggleLiveVoiceCascadeHud(sessionId: string, active: boolean): Promise<LiveVoiceSession> {
    return this.request<LiveVoiceSession>(
      `/api/v0/voice/live/${encodeURIComponent(sessionId)}/cascade-hud`,
      { method: "PATCH", body: JSON.stringify({ active }) },
    );
  }

  async stopLiveVoice(sessionId: string): Promise<void> {
    await this.request<unknown>(`/api/v0/voice/live/${encodeURIComponent(sessionId)}`, {
      method: "DELETE",
    });
  }

  async listInferencePresets(): Promise<InferenceProviderPreset[]> {
    return this.request<InferenceProviderPreset[]>("/api/v0/inference-provider-presets", {
      method: "GET",
    });
  }

  async getInferenceSettings(providerId?: string): Promise<InferenceSettingsView> {
    const query = providerId ? `?provider=${encodeURIComponent(providerId)}` : "";
    const raw = await this.request<Partial<InferenceSettingsView>>(
      `/api/v0/server-settings${query}`,
      { method: "GET" },
    );
    return {
      inference: raw.inference ?? null,
      providers: raw.providers ?? [],
      models: Array.isArray(raw.models) ? raw.models : [],
      modelProviderId: raw.modelProviderId ?? "",
    };
  }

  async connectInferenceProvider(
    input: ConnectInferenceProviderInput,
  ): Promise<ConnectedInferenceProvider> {
    const raw = await this.request<{
      id: string;
      displayName: string;
      models?: InferenceModelOption[];
    }>("/api/v0/inference-providers", {
      method: "POST",
      body: JSON.stringify(input),
    });
    return {
      id: raw.id,
      displayName: raw.displayName,
      models: Array.isArray(raw.models) ? raw.models : [],
    };
  }

  async startProviderAuth(providerId: string, method: ProviderAuthSession["method"]) {
    return this.request<ProviderAuthSession>(
      `/api/v0/inference-providers/${encodeURIComponent(providerId)}/auth-sessions`,
      { method: "POST", body: JSON.stringify({ method }) },
    );
  }

  private authSessionPath(sessionId: string) {
    return `/api/v0/inference-provider-auth-sessions/${encodeURIComponent(sessionId)}`;
  }

  async getProviderAuth(sessionId: string) {
    return this.request<ProviderAuthSession>(this.authSessionPath(sessionId), { method: "GET" });
  }

  async respondProviderAuth(sessionId: string, value: string) {
    return this.request<ProviderAuthSession>(`${this.authSessionPath(sessionId)}/respond`, {
      method: "POST",
      body: JSON.stringify({ value, discoverModels: true }),
    });
  }

  async cancelProviderAuth(sessionId: string) {
    await this.request(this.authSessionPath(sessionId), { method: "DELETE" });
  }

  async selectInferenceModel(selection: InferenceSelection, signal?: AbortSignal): Promise<InferenceSelection> {
    return this.request<InferenceSelection>("/api/v0/server-settings/inference", {
      signal,
      method: "PATCH",
      body: JSON.stringify(selection),
    });
  }

  async testInference(selection: {
    providerId: string;
    modelId: string;
  }, signal?: AbortSignal): Promise<InferenceTestResult> {
    return this.request<InferenceTestResult>("/api/v0/server-settings/inference/test", {
      signal,
      method: "POST",
      body: JSON.stringify(selection),
    });
  }

  async createBot(input: CreateBotInput): Promise<CreateBotResult> {
    return this.request<CreateBotResult>("/api/v0/bots", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async deleteBot(botId: string, options?: { confirm?: boolean }): Promise<DeleteBotResult> {
    const confirmed = options?.confirm === true;
    const query = confirmed ? "?confirm=true" : "";
    return this.request<DeleteBotResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}${query}`,
      {
        method: "DELETE",
        body: JSON.stringify({ confirm: confirmed }),
      },
    );
  }

  // ---- Complete Settings Modal APIs ----

  async getTimeZone(): Promise<UserTimeZoneView> {
    return this.request<UserTimeZoneView>("/api/v0/time-zone", { method: "GET" });
  }

  async patchTimeZone(patch: {
    detectedTimeZone?: string;
    overrideTimeZone?: string | null;
  }): Promise<UserTimeZoneView> {
    return this.request<UserTimeZoneView>("/api/v0/time-zone", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getNotificationPreferences(): Promise<NotificationPreferencesView> {
    return this.request<NotificationPreferencesView>("/api/v0/notification-preferences", {
      method: "GET",
    });
  }

  async patchNotificationPreferences(patch: {
    smartEnabled?: boolean;
    botMessageLevel?: "every_message" | "final_only";
  }): Promise<NotificationPreferencesView> {
    return this.request<NotificationPreferencesView>("/api/v0/notification-preferences", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getFeatureSettings(): Promise<FeatureSettingsView> {
    return this.request<FeatureSettingsView>("/api/v0/feature-settings", { method: "GET" });
  }

  async patchFeatureSettings(patch: Record<string, unknown>): Promise<FeatureSettingsView> {
    return this.request<FeatureSettingsView>("/api/v0/feature-settings", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getWorkspaceTokenUsage(window?: string): Promise<WorkspaceTokenUsageView> {
    const query = window ? `?window=${encodeURIComponent(window)}` : "";
    return this.request<WorkspaceTokenUsageView>(`/api/v0/workspace/token-usage${query}`, {
      method: "GET",
    });
  }

  async getPersonalTokenUsageDetails(
    period: PersonalUsagePeriod,
    tzOffsetMinutes: number,
  ): Promise<PersonalTokenUsageDetailsView> {
    const params = new URLSearchParams({
      period,
      tzOffsetMinutes: String(tzOffsetMinutes),
    });
    return this.request<PersonalTokenUsageDetailsView>(
      `/api/v0/workspace/token-usage/details?${params.toString()}`,
      { method: "GET" },
    );
  }

  async disconnectInferenceProvider(providerId: string): Promise<void> {
    await this.request<unknown>(`/api/v0/inference-providers/${encodeURIComponent(providerId)}`, {
      method: "DELETE",
    });
  }

  async removeCustomInferenceProvider(providerId: string): Promise<void> {
    await this.request<unknown>(
      `/api/v0/inference-custom-providers/${encodeURIComponent(providerId)}`,
      { method: "DELETE" },
    );
  }

  async getImageGenerationSettings(): Promise<ImageGenerationSettingsView> {
    return this.request<ImageGenerationSettingsView>("/api/v0/server-settings/image-generation", {
      method: "GET",
    });
  }

  async putImageGenerationSettings(input: {
    model: ImageModelRef | null;
    editModel: ImageModelRef | null;
    maxCallsPerTurn: number | null;
  }): Promise<ImageGenerationSettingsView> {
    return this.request<ImageGenerationSettingsView>("/api/v0/server-settings/image-generation", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async testImageGeneration(input: {
    providerId: string;
    modelId: string;
    mode: "generate" | "edit";
  }): Promise<ImageGenerationTestResult> {
    return this.request<ImageGenerationTestResult>(
      "/api/v0/server-settings/image-generation/test",
      { method: "POST", body: JSON.stringify(input) },
    );
  }

  async getTranscriptionSettings(): Promise<TranscriptionSettingsView> {
    return this.request<TranscriptionSettingsView>("/api/v0/server-settings/transcription", {
      method: "GET",
    });
  }

  async putTranscriptionSettings(input: {
    enabled: boolean;
    provider: string;
    baseUrl?: string | null;
    model: string;
    language: string;
    apiKey?: string | null;
    clearApiKey?: boolean;
  }): Promise<TranscriptionSettingsView> {
    return this.request<TranscriptionSettingsView>("/api/v0/server-settings/transcription", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async checkTranscription(): Promise<TranscriptionCheckResult> {
    return this.request<TranscriptionCheckResult>("/api/v0/server-settings/transcription/check", {
      method: "POST",
      body: JSON.stringify({}),
    });
  }

  async getVoiceSettings(): Promise<VoiceSettingsFullView> {
    return this.request<VoiceSettingsFullView>("/api/v0/server-settings/voice", { method: "GET" });
  }

  async putVoiceSettings(input: Record<string, unknown>): Promise<VoiceSettingsFullView> {
    return this.request<VoiceSettingsFullView>("/api/v0/server-settings/voice", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async checkVoiceStage(stage: "stt" | "tts"): Promise<VoiceCheckResultView> {
    return this.request<VoiceCheckResultView>("/api/v0/server-settings/voice/check", {
      method: "POST",
      body: JSON.stringify({ stage }),
    });
  }

  async listVoiceLocalModels(): Promise<{ models: VoiceLocalModelItem[] }> {
    return this.request<{ models: VoiceLocalModelItem[] }>("/api/v0/server-settings/voice/models", {
      method: "GET",
    });
  }

  async runVoiceLocalModelAction(input: {
    modelId: string;
    action: "download" | "cancel" | "delete" | "load" | "unload";
  }): Promise<{ models: VoiceLocalModelItem[] }> {
    return this.request<{ models: VoiceLocalModelItem[] }>(
      "/api/v0/server-settings/voice/models/actions",
      { method: "POST", body: JSON.stringify(input) },
    );
  }

  async listExecutionEnvironments(): Promise<{ computers: ExecutionEnvironmentView[] }> {
    const raw = await this.request<{
      computers?: ExecutionEnvironmentView[];
      items?: ExecutionEnvironmentView[];
    }>("/api/v0/execution-environments", { method: "GET" });
    return { computers: raw.computers ?? raw.items ?? [] };
  }

  async createExecutionEnvironment(input: {
    name: string;
    endpointUrl: string;
    controlToken?: string;
    browserProfileMode: "shared" | "isolated";
    isDefault?: boolean;
    notes?: string;
  }): Promise<ExecutionEnvironmentView> {
    return this.request<ExecutionEnvironmentView>("/api/v0/execution-environments", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async updateExecutionEnvironment(
    id: string,
    patch: {
      name?: string;
      endpointUrl?: string;
      controlToken?: string;
      browserProfileMode?: "shared" | "isolated";
      isDefault?: boolean;
      notes?: string;
    },
  ): Promise<ExecutionEnvironmentView> {
    return this.request<ExecutionEnvironmentView>(
      `/api/v0/execution-environments/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async deleteExecutionEnvironment(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/execution-environments/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async testExecutionEnvironment(id: string): Promise<ExecutionEnvironmentTestResult> {
    return this.request<ExecutionEnvironmentTestResult>(
      `/api/v0/execution-environments/${encodeURIComponent(id)}/test`,
      { method: "POST" },
    );
  }

  async getExecutionEnvironmentsTelemetry(): Promise<{ items: CloudComputerTelemetryItem[] }> {
    const raw = await this.request<{ items?: CloudComputerTelemetryItem[] }>(
      "/api/v0/execution-environments/telemetry",
      { method: "GET" },
    );
    return { items: raw.items ?? [] };
  }

  async getSidebarLayout(): Promise<SidebarLayoutSaved> {
    return this.request<SidebarLayoutSaved>("/api/v0/settings/sidebar", { method: "GET" });
  }

  async saveSidebarLayout(write: SidebarLayoutWrite): Promise<SidebarLayoutSaved> {
    return this.request<SidebarLayoutSaved>("/api/v0/settings/sidebar", {
      method: "PATCH",
      body: JSON.stringify(write),
    });
  }

  async getBrowserNetworkSettings(): Promise<BrowserNetworkConfigView> {
    return this.request<BrowserNetworkConfigView>("/api/v0/server-settings/browser-network", {
      method: "GET",
    });
  }

  async patchBrowserNetworkSettings(patch: {
    mode?: string;
    sourceOrder?: string[];
    expectedRevision?: number;
    computerId?: string;
  }): Promise<BrowserNetworkConfigView> {
    return this.request<BrowserNetworkConfigView>("/api/v0/server-settings/browser-network", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async retryBrowserNetwork(): Promise<BrowserNetworkConfigView> {
    return this.request<BrowserNetworkConfigView>(
      "/api/v0/server-settings/browser-network/retry",
      { method: "POST" },
    );
  }

  async getComputerNetworkPolicy(computerId?: string): Promise<ComputerNetworkPolicyView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<ComputerNetworkPolicyView>(
      `/api/v0/server-settings/computer-network-policy${query}`,
      { method: "GET" },
    );
  }

  async patchComputerNetworkPolicy(patch: {
    computerId?: string;
    mode: string;
    rules: ComputerNetworkPolicyRule[];
    expectedRevision: number;
  }): Promise<ComputerNetworkPolicyView> {
    return this.request<ComputerNetworkPolicyView>(
      "/api/v0/server-settings/computer-network-policy",
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async listOutcomeAutoAcceptRules(): Promise<OutcomeAutoAcceptRuleView[]> {
    const raw = await this.request<{ rules?: OutcomeAutoAcceptRuleView[] }>(
      "/api/v0/outcomes/auto-accept-rules",
      { method: "GET" },
    );
    return raw.rules ?? [];
  }

  async createOutcomeAutoAcceptRule(input: {
    name: string;
    routineId?: string | null;
    botId?: string | null;
    sourceKind?: string | null;
  }): Promise<OutcomeAutoAcceptRuleView> {
    return this.request<OutcomeAutoAcceptRuleView>("/api/v0/outcomes/auto-accept-rules", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async updateOutcomeAutoAcceptRule(
    id: string,
    patch: {
      name?: string;
      routineId?: string | null;
      botId?: string | null;
      sourceKind?: string | null;
      enabled?: boolean;
    },
  ): Promise<OutcomeAutoAcceptRuleView> {
    return this.request<OutcomeAutoAcceptRuleView>(
      `/api/v0/outcomes/auto-accept-rules/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async deleteOutcomeAutoAcceptRule(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/outcomes/auto-accept-rules/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async listCalendarFeeds(): Promise<CalendarFeedRecord[]> {
    const raw = await this.request<{ feeds?: CalendarFeedRecord[] }>("/api/v0/calendar/feeds", {
      method: "GET",
    });
    return raw.feeds ?? [];
  }

  async createCalendarFeed(name: string): Promise<CalendarFeedRecord> {
    return this.request<CalendarFeedRecord>("/api/v0/calendar/feeds", {
      method: "POST",
      body: JSON.stringify({ name }),
    });
  }

  async deleteCalendarFeed(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/calendar/feeds/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async listCalendarSyncAccounts(): Promise<CalendarSyncAccountRecord[]> {
    const raw = await this.request<{ accounts?: CalendarSyncAccountRecord[] }>(
      "/api/v0/calendar/sync-accounts",
      { method: "GET" },
    );
    return raw.accounts ?? [];
  }

  async createCalendarSyncAccount(label: string): Promise<CalendarSyncAccountRecord> {
    return this.request<CalendarSyncAccountRecord>("/api/v0/calendar/sync-accounts", {
      method: "POST",
      body: JSON.stringify({ label }),
    });
  }

  async deleteCalendarSyncAccount(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/calendar/sync-accounts/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async getSystemVersion(): Promise<SystemVersionView> {
    return this.request<SystemVersionView>("/api/v0/system/version", { method: "GET" });
  }

  async getSystemUpdate(): Promise<ServerUpdateView> {
    return this.request<ServerUpdateView>("/api/v0/system/update", { method: "GET" });
  }

  async triggerSystemUpdate(): Promise<ServerUpdateView> {
    return this.request<ServerUpdateView>("/api/v0/system/update", { method: "POST" });
  }

  async getUpdateChannel(): Promise<{ channel: "stable" | "beta" }> {
    const raw = await this.request<{ channel?: string; updateChannel?: string }>(
      "/api/v0/system/update-channel",
      { method: "GET" },
    );
    return { channel: (raw.channel ?? raw.updateChannel) === "beta" ? "beta" : "stable" };
  }

  async putUpdateChannel(channel: "stable" | "beta"): Promise<{ channel: "stable" | "beta" }> {
    const raw = await this.request<{ channel?: string; updateChannel?: string }>(
      "/api/v0/system/update-channel",
      { method: "PUT", body: JSON.stringify({ channel }) },
    );
    return { channel: (raw.channel ?? raw.updateChannel) === "beta" ? "beta" : "stable" };
  }

  async getSystemActivity(): Promise<SystemActivityView> {
    return this.request<SystemActivityView>("/api/v0/system/activity", { method: "GET" });
  }

  async getAutomationWebhookPublicUrl(): Promise<AutomationWebhookPublicUrlView> {
    return this.request<AutomationWebhookPublicUrlView>(
      "/api/v0/server-settings/automation-webhook-public-url",
      { method: "GET" },
    );
  }

  async putAutomationWebhookPublicUrl(publicUrl: string): Promise<AutomationWebhookPublicUrlView> {
    return this.request<AutomationWebhookPublicUrlView>(
      "/api/v0/server-settings/automation-webhook-public-url",
      { method: "PUT", body: JSON.stringify({ publicUrl }) },
    );
  }

  async checkAutomationWebhookPublicUrl(
    publicUrl: string,
  ): Promise<AutomationWebhookPublicUrlCheck> {
    return this.request<AutomationWebhookPublicUrlCheck>(
      "/api/v0/server-settings/automation-webhook-public-url/check",
      { method: "POST", body: JSON.stringify({ publicUrl }) },
    );
  }

  async getPluginWebhookBaseUrl(): Promise<PluginWebhookBaseUrlView> {
    const raw = await this.request<{
      baseUrl?: string | null;
      pluginWebhookBaseUrl?: string | null;
      warning?: boolean;
    }>("/api/v0/server-settings/plugin-webhook-base-url", { method: "GET" });
    return {
      baseUrl: raw.baseUrl ?? raw.pluginWebhookBaseUrl ?? null,
      warning: raw.warning,
    };
  }

  async putPluginWebhookBaseUrl(baseUrl: string | null): Promise<PluginWebhookBaseUrlView> {
    const raw = await this.request<{
      baseUrl?: string | null;
      pluginWebhookBaseUrl?: string | null;
      warning?: boolean;
    }>("/api/v0/server-settings/plugin-webhook-base-url", {
      method: "PUT",
      body: JSON.stringify({ pluginWebhookBaseUrl: baseUrl }),
    });
    return {
      baseUrl: raw.baseUrl ?? raw.pluginWebhookBaseUrl ?? null,
      warning: raw.warning,
    };
  }

  async listMachines(): Promise<HostMachinePublicView[]> {
    const raw = await this.request<{ machines?: HostMachinePublicView[] }>("/api/v0/machines", {
      method: "GET",
    });
    return raw.machines ?? [];
  }

  async patchMachine(machineId: string, enabled: boolean): Promise<HostMachinePublicView> {
    return this.request<HostMachinePublicView>(
      `/api/v0/machines/${encodeURIComponent(machineId)}`,
      { method: "PATCH", body: JSON.stringify({ enabled }) },
    );
  }

  async deleteMachine(machineId: string): Promise<void> {
    await this.request<unknown>(`/api/v0/machines/${encodeURIComponent(machineId)}`, {
      method: "DELETE",
    });
  }

  async cleanupMachines(mode: "offline" | "duplicates"): Promise<void> {
    await this.request<unknown>("/api/v0/machines/cleanup", {
      method: "POST",
      body: JSON.stringify({ mode }),
    });
  }

  async getWebProvidersConfig(): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers", {
      method: "GET",
    });
  }

  async patchWebProvidersConfig(patch: {
    search?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    fetch?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    keys?: Array<{ tool: WebToolKind; provider: string; apiKey: string | null }>;
  }): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async checkWebProviderConfig(tool: WebToolKind, provider: string): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers/check", {
      method: "POST",
      body: JSON.stringify({ tool, provider }),
    });
  }
}

interface ServerLibraryEntryRaw {
  id: string;
  botId?: string | null;
  kind?: string;
  sourceKind?: string;
  title?: string;
  fileName?: string | null;
  mimeType?: string | null;
  assetSha256?: string | null;
  pinned?: boolean;
  systemTags?: string[];
  trashedAt?: string | null;
  trashPurgeAt?: string | null;
  archivedAt?: string | null;
  archivePurgeAt?: string | null;
  updatedAt?: string;
}

function inferLibraryItemKind(raw: ServerLibraryEntryRaw): LibraryItem["kind"] {
  const tags = raw.systemTags ?? [];
  const mime = (raw.mimeType ?? "").toLowerCase();
  const name = (raw.fileName ?? raw.title ?? "").toLowerCase();
  if (mime.includes("pdf") || name.endsWith(".pdf")) return "pdf";
  if (
    tags.includes("sys:sheet") ||
    mime.includes("spreadsheet") ||
    mime.includes("csv") ||
    name.endsWith(".xlsx") ||
    name.endsWith(".xls") ||
    name.endsWith(".csv")
  ) {
    return "spreadsheet";
  }
  if (tags.includes("sys:image") || mime.startsWith("image/")) return "image";
  if (tags.includes("sys:site_code") || /\.(rs|ts|tsx|js|jsx|py|go|json|yaml|yml|sql|sh)$/.test(name)) {
    return "code";
  }
  return "doc";
}

function formatLibrarySourceLabel(
  sourceKind?: string,
  trashed?: boolean,
  archived?: boolean,
): string {
  if (trashed) return "回收站";
  if (archived) return "已归档";
  switch (sourceKind) {
    case "outcome_output":
      return "Outcome 产物";
    case "outcome_attachment":
      return "Outcome 附件";
    case "human_receipt":
      return "人工回执";
    case "chat_attachment":
      return "对话附件";
    case "forwarded_archive":
      return "归档转发";
    case "direct_upload":
      return "手动上传";
    case "outcome_note":
      return "笔记";
    default:
      return sourceKind || "资料";
  }
}

function normalizeServerLibraryEntry(raw: ServerLibraryEntryRaw): LibraryItem {
  const trashed = Boolean(raw.trashedAt);
  const archived = Boolean(raw.archivedAt) && !trashed;
  return {
    id: String(raw.id ?? ""),
    name: raw.fileName || raw.title || raw.id,
    kind: inferLibraryItemKind(raw),
    sizeLabel: raw.mimeType || raw.kind || "file",
    sourceLabel: formatLibrarySourceLabel(raw.sourceKind, trashed, archived),
    pinned: Boolean(raw.pinned),
    trashed,
    archived,
    updatedAt: raw.updatedAt ?? "",
    botId: raw.botId ?? null,
    assetSha256: raw.assetSha256 ?? null,
    mimeType: raw.mimeType ?? null,
    trashPurgeAt: raw.trashPurgeAt ?? null,
    archivePurgeAt: raw.archivePurgeAt ?? null,
  };
}

/** ASCII slug for a skill name; CJK-only names get a stable-enough generated slug. */
function skillSlugFor(name: string): string {
  const ascii = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return ascii || `skill-${Date.now().toString(36)}`;
}

/** Only image data URLs and http(s) URLs are rendered as plugin logos. */
function safeLogoUrl(v: unknown): string | null {
  return typeof v === "string" &&
    /^(?:https?:\/\/|data:image\/(?:png|jpeg|gif|webp|svg\+xml)(?:;base64)?,)/i.test(v)
    ? v
    : null;
}

function optText(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function normalizeActivityLogTask(value: unknown): ActivityLogTask | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Record<string, unknown>;
  const id = optText(r.id);
  if (!id) return null;
  const startedAt = optText(r.startedAt) ?? new Date().toISOString();
  return {
    id,
    botId: String(r.botId ?? ""),
    status: String(r.status ?? "completed"),
    title: String(r.title ?? ""),
    detail: String(r.detail ?? ""),
    origin: String(r.origin ?? ""),
    channelId: optText(r.channelId) ?? null,
    startedAt,
    updatedAt: optText(r.updatedAt) ?? startedAt,
  };
}

function normalizeActivityLogOp(value: unknown): ActivityLogOp | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Record<string, unknown>;
  const id = optText(r.id);
  if (!id) return null;
  return {
    id,
    sequence: typeof r.sequence === "number" ? r.sequence : 0,
    kind: String(r.kind ?? "tool"),
    status: String(r.status ?? "completed"),
    title: String(r.title ?? ""),
    detail: String(r.detail ?? ""),
    toolName: optText(r.toolName),
    input: optText(r.input),
    inputTruncated: r.inputTruncated === true,
    command: optText(r.command),
    commandTruncated: r.commandTruncated === true,
    output: optText(r.output),
    outputTruncated: r.outputTruncated === true,
    repeatCount: typeof r.repeatCount === "number" ? r.repeatCount : undefined,
    createdAt: optText(r.createdAt) ?? new Date().toISOString(),
    endedAt: optText(r.endedAt),
  };
}
