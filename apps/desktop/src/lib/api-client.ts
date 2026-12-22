import type {
  ActivityPanelOverview,
  ApiErrorPayload,
  AuthConfigResponse,
  CalendarFeedConfig,
  ChannelDetailSnapshot,
  ChatMessage,
  ClientBootstrapSnapshot,
  LibraryItem,
  LiveVoiceSession,
  LoginResponse,
  ModelProviderItem,
  OutcomeDecision,
  OutcomeRecord,
  PluginCenterSnapshot,
  RoutineRecord,
  SearchHit,
  SearchResponse,
  ServerRuntimeConfig,
  SettingsWorkspaceSnapshot,
  ToolApprovalPolicy,
  ToolCatalogMode,
  VncTicketSession,
  WireProductEvent,
} from "./types";

export class BotSeatApiError extends Error {
  readonly code: string;
  readonly status: number;

  constructor(payload: ApiErrorPayload) {
    super(payload.message);
    this.name = "BotSeatApiError";
    this.code = payload.code;
    this.status = payload.status;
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
  login(username: string, password: string): Promise<LoginResponse>;
  signOut(): Promise<void>;
  getClientBootstrap(): Promise<ClientBootstrapSnapshot>;
  getActivityPanel(): Promise<ActivityPanelOverview>;
  search(query: string): Promise<SearchResponse>;
  pollEvents(after: string, waitMs?: number, signal?: AbortSignal): Promise<WireProductEvent[]>;

  // Spec 005 Chat & Multi-Bot Relay endpoints
  getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot>;
  sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
  ): Promise<ChatMessage>;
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
  createOutcomeIntake(intent: string, ownerBotName: string): Promise<OutcomeRecord>;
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
  getPluginCenter(): Promise<PluginCenterSnapshot>;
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
          ? (parsed as { error?: { code?: string; message?: string } }).error
          : null;
      throw new BotSeatApiError({
        code: errObj?.code ?? `http_${response.status}`,
        message: errObj?.message ?? (text || `Request failed (${response.status})`),
        status: response.status,
      });
    }

    return parsed as T;
  }

  async getAuthConfig(): Promise<AuthConfigResponse> {
    return this.request<AuthConfigResponse>("/api/auth/config", { method: "GET" }, false);
  }

  async login(username: string, password: string): Promise<LoginResponse> {
    return this.request<LoginResponse>(
      "/api/auth/login",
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

  async getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot> {
    return this.request<ChannelDetailSnapshot>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/history`,
      { method: "GET" },
    );
  }

  async sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
  ): Promise<ChatMessage> {
    return this.request<ChatMessage>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/messages`,
      {
        method: "POST",
        body: JSON.stringify({
          content,
          replyToMessageId: replyToId ?? undefined,
          nonce: `msg-${Date.now()}`,
        }),
      },
    );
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

  async createOutcomeIntake(intent: string, ownerBotName: string): Promise<OutcomeRecord> {
    return this.request<OutcomeRecord>("/api/v0/outcomes/intake", {
      method: "POST",
      body: JSON.stringify({ intent, ownerBotName }),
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
    const raw = await this.request<{ items?: LibraryItem[] }>("/api/v0/library", {
      method: "GET",
    });
    return raw.items ?? [];
  }

  async updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem> {
    return this.request<LibraryItem>(`/api/v0/library/${encodeURIComponent(itemId)}`, {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getPluginCenter(): Promise<PluginCenterSnapshot> {
    return this.request<PluginCenterSnapshot>("/api/v0/plugins", { method: "GET" });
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
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings", { method: "GET" });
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
}
