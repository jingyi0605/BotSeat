import type {
  ActivityPanelOverview,
  ApiErrorPayload,
  AuthConfigResponse,
  ClientBootstrapSnapshot,
  LoginResponse,
  SearchHit,
  SearchResponse,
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
  getAuthConfig(): Promise<AuthConfigResponse>;
  login(username: string, password: string): Promise<LoginResponse>;
  signOut(): Promise<void>;
  getClientBootstrap(): Promise<ClientBootstrapSnapshot>;
  getActivityPanel(): Promise<ActivityPanelOverview>;
  search(query: string): Promise<SearchResponse>;
  pollEvents(after: string, waitMs?: number, signal?: AbortSignal): Promise<WireProductEvent[]>;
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
      {
        method: "POST",
        body: JSON.stringify({ username, password }),
      },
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
        botName: typeof rec.botName === "string" ? rec.botName : typeof rec.name === "string" ? rec.name : undefined,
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
}
