/**
 * BotSeat lightweight `pi-model-bridge` sidecar (Plan B1, 2026-12-22 architecture).
 *
 * Thin Unix-socket wrapper directly over MIT `@earendil-works/pi-ai` & `@earendil-works/pi-coding-agent`:
 * - Listens ONLY on `BOTSEAT_PI_BRIDGE_SOCKET` (default `/run/botseat/pi-bridge.sock`, mode 0600).
 * - Strictly personal-space lazy on-demand sidecar; NEVER started in enterprise spaces (0 procs).
 * - Unidirectional call boundary: Rust owns NativeAgentLoop, AccountPool, PG17 credential storage,
 *   and Enterprise Hub Fail-Closed.
 */

import { randomUUID } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, unlinkSync } from "node:fs";
import { dirname } from "node:path";
import {
  getSupportedThinkingLevels,
  normalizeContext,
  type Api,
  type AssistantMessage,
  type AuthEvent,
  type AuthPrompt,
  type Context,
  type Credential,
  type CredentialInfo,
  type CredentialStore,
  type Message,
  type Model,
  type OAuthCredential,
  type ThinkingLevel,
  type Tool,
} from "@earendil-works/pi-ai";
import { streamSimple as streamAnthropicMessages } from "@earendil-works/pi-ai/api/anthropic-messages";
import { streamSimple as streamGoogleGenerativeAi } from "@earendil-works/pi-ai/api/google-generative-ai";
import { streamSimple as streamGoogleInteractions } from "@earendil-works/pi-ai/api/google-interactions";
import { streamSimple as streamOpenAiCodexResponses } from "@earendil-works/pi-ai/api/openai-codex-responses";
import { streamSimple as streamOpenAiCompletions } from "@earendil-works/pi-ai/api/openai-completions";
import { streamSimple as streamOpenAiResponses } from "@earendil-works/pi-ai/api/openai-responses";
import type { ModelRuntime } from "@earendil-works/pi-coding-agent";

const SOCKET_PATH = process.env.BOTSEAT_PI_BRIDGE_SOCKET || "/run/botseat/pi-bridge.sock";
const SESSION_TIMEOUT_MS = 15 * 60 * 1000;
const SESSION_RETENTION_MS = 30 * 60 * 1000;
const MAX_OAUTH_SESSIONS = 64;

const GOOGLE_AI_ULTRA_RECOMMENDED_ORDER = [
  "gemini-4-hydrogen",
  "gemini-4-neon",
  "gemini-4-carbon",
  "gemini-3.5-flash-lite",
];

interface ChatMessageInput {
  role: "system" | "user" | "assistant" | "tool";
  content: string;
  thinking?: string;
  thinkingSignature?: string;
  sourceProvider?: string;
  toolCallId?: string;
  toolName?: string;
  toolCalls?: Array<{ id: string; name: string; arguments: string }>;
  images?: Array<{ mimeType: string; dataBase64: string }>;
}

interface StreamRequest {
  providerId?: string;
  apiFormat:
    | "openai-completions"
    | "openai-responses"
    | "openai-codex-responses"
    | "anthropic-messages"
    | "google-generative-ai"
    | "google-interactions";
  baseUrl: string;
  modelId: string;
  apiKey?: string;
  oauthAccessToken?: string;
  chatgptAccountId?: string;
  reasoning?: string;
  maxTokens?: number;
  messages: ChatMessageInput[];
  tools?: Array<{ name: string; description?: string; parameters: Record<string, unknown> }>;
  extraHeaders?: Record<string, string>;
}

interface BridgeNotice {
  message: string;
  url?: string;
}

interface BridgePrompt {
  kind: string;
  message: string;
  options: string[];
}

interface BridgeOAuthSession {
  sessionId: string;
  providerId: string;
  status: "waiting" | "running" | "connected" | "failed" | "cancelled";
  authorizationUrl: string | null;
  deviceCode: string | null;
  prompt: BridgePrompt | null;
  notices: BridgeNotice[];
  messages: string[];
  poweredBy: string | null;
  error: string | null;
  credentials: OAuthCredential | null;
  controller: AbortController;
  promptResolver: ((value: string) => void) | null;
  promptRejecter: ((err: Error) => void) | null;
  readyWaiters: Array<() => void>;
  doneWaiters: Array<() => void>;
  createdAt: number;
  updatedAt: number;
}

function createMemoryCredentialStore(): CredentialStore {
  const entries = new Map<string, Credential>();
  const locks = new Map<string, Promise<void>>();
  return {
    async read(providerId) {
      return entries.get(providerId);
    },
    async list(): Promise<readonly CredentialInfo[]> {
      return [...entries.entries()].map(([providerId, cred]) => ({
        providerId,
        type: cred.type,
      }));
    },
    async modify(providerId, update) {
      const prev = locks.get(providerId) ?? Promise.resolve();
      let release!: () => void;
      const nextLock = new Promise<void>((r) => {
        release = r;
      });
      locks.set(providerId, prev.then(() => nextLock));
      await prev;
      try {
        const current = entries.get(providerId);
        const updated = await update(current);
        if (updated === undefined) {
          entries.delete(providerId);
        } else {
          entries.set(providerId, updated);
        }
        return updated;
      } finally {
        release();
      }
    },
  };
}

let runtimePromise: Promise<ModelRuntime> | null = null;

function getModelRuntime(): Promise<ModelRuntime> {
  if (!runtimePromise) {
    runtimePromise = (async () => {
      const { ModelRuntime: RuntimeClass } = await import("@earendil-works/pi-coding-agent");
      return RuntimeClass.create({
        credentials: createMemoryCredentialStore(),
        modelsPath: null,
        refreshOnCreate: false,
      });
    })();
  }
  return runtimePromise;
}

const oauthSessions = new Map<string, BridgeOAuthSession>();

function isTerminal(status: BridgeOAuthSession["status"]): boolean {
  return status === "connected" || status === "failed" || status === "cancelled";
}

function safeHttpsUrl(value?: string): string | undefined {
  if (!value) return undefined;
  try {
    const parsed = new URL(value);
    if (parsed.protocol === "https:" && !parsed.username && !parsed.password) {
      return parsed.href;
    }
  } catch {
    // ignore unsafe or malformed URL
  }
  return undefined;
}

function notifyWaiters(waiters: Array<() => void>) {
  while (waiters.length > 0) {
    const fn = waiters.shift();
    fn?.();
  }
}

function pruneOAuthSessions() {
  const now = Date.now();
  for (const [id, s] of oauthSessions.entries()) {
    if (!isTerminal(s.status) && now - s.createdAt > SESSION_TIMEOUT_MS) {
      s.status = "cancelled";
      s.error = "Authentication session timed out";
      s.prompt = null;
      s.controller.abort();
      s.promptRejecter?.(new Error("Authentication session timed out"));
      s.promptResolver = null;
      s.promptRejecter = null;
      s.updatedAt = now;
      notifyWaiters(s.readyWaiters);
      notifyWaiters(s.doneWaiters);
    }
    if (isTerminal(s.status) && now - s.updatedAt > SESSION_RETENTION_MS) {
      oauthSessions.delete(id);
    }
  }
}

function serializeOAuthSession(s: BridgeOAuthSession, includeCredentials: boolean) {
  return {
    sessionId: s.sessionId,
    providerId: s.providerId,
    status: s.status,
    authorizationUrl: s.authorizationUrl,
    deviceCode: s.deviceCode,
    prompt: s.prompt,
    notices: s.notices.map((n) => ({ message: n.message, ...(n.url ? { url: n.url } : {}) })),
    messages: [...s.messages],
    poweredBy: s.poweredBy,
    error: s.error,
    ...(includeCredentials && s.credentials ? { credentials: s.credentials } : {}),
  };
}

function mapReasoningLevel(level?: string): ThinkingLevel | undefined {
  switch (level) {
    case "minimal":
      return "minimal";
    case "low":
      return "low";
    case "medium":
      return "medium";
    case "high":
      return "high";
    case "xhigh":
    case "max":
      return "xhigh";
    default:
      return undefined;
  }
}

function minTokensForThinking(level?: ThinkingLevel): number {
  switch (level) {
    case "minimal":
      return 1024;
    case "low":
      return 2048;
    case "medium":
      return 8192;
    case "high":
      return 16384;
    case "xhigh":
      return 24576;
    default:
      return 0;
  }
}

function normalizeGoogleInteractionsBaseUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) return "https://generativelanguage.googleapis.com/v1beta";
  return trimmed.endsWith("/v1beta") ? trimmed : `${trimmed}/v1beta`;
}

async function buildPiModel(req: StreamRequest, reasoning?: ThinkingLevel): Promise<Model<Api>> {
  const api = req.apiFormat as Api;
  const provider = req.providerId || "custom";
  const baseUrl =
    api === "google-interactions"
      ? normalizeGoogleInteractionsBaseUrl(req.baseUrl)
      : req.baseUrl.replace(/\/+$/, "");
  const headers: Record<string, string> = { ...(req.extraHeaders || {}) };
  if (req.chatgptAccountId) {
    headers["chatgpt-account-id"] = req.chatgptAccountId;
  }
  const budget = minTokensForThinking(reasoning);
  const maxTokens = Math.max(req.maxTokens ?? 4096, budget > 0 ? budget + 2048 : 4096);

  if (api === "google-interactions") {
    const runtime = await getModelRuntime();
    const builtin = runtime.getModel("google-ai-ultra", req.modelId);
    if (builtin && builtin.api === "google-interactions") {
      return {
        ...builtin,
        baseUrl,
        maxTokens: req.maxTokens ?? builtin.maxTokens,
        headers: Object.keys(headers).length > 0 ? { ...(builtin.headers || {}), ...headers } : builtin.headers,
      };
    }
  }

  return {
    type: "chat",
    id: req.modelId,
    name: req.modelId,
    api,
    provider,
    baseUrl,
    reasoning: Boolean(reasoning) || api === "google-interactions",
    input: ["text", "image"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: api === "google-interactions" ? 1_048_576 : 128_000,
    maxTokens,
    headers: Object.keys(headers).length > 0 ? headers : undefined,
    compat:
      api === "openai-completions"
        ? { supportsUsageInStreaming: true, supportsStore: false }
        : undefined,
  };
}

function buildPiContext(req: StreamRequest, targetApi: Api): Context {
  const now = Date.now();
  const systemParts = req.messages.filter((m) => m.role === "system").map((m) => m.content);
  const messages: Message[] = [];

  for (const m of req.messages) {
    if (m.role === "system") continue;
    if (m.role === "user") {
      if (m.images?.length) {
        messages.push({
          role: "user",
          content: [
            { type: "text", text: m.content },
            ...m.images.map((img) => ({
              type: "image" as const,
              data: img.dataBase64,
              mimeType: img.mimeType,
            })),
          ],
          timestamp: now,
        });
      } else {
        messages.push({ role: "user", content: m.content, timestamp: now });
      }
    } else if (m.role === "assistant") {
      const content: AssistantMessage["content"] = [];
      if (m.thinking) {
        content.push({
          type: "thinking",
          thinking: m.thinking,
          thinkingSignature: m.thinkingSignature,
        });
      }
      if (m.content) {
        content.push({ type: "text", text: m.content });
      }
      for (const tc of m.toolCalls || []) {
        let parsedArgs: Record<string, unknown> = {};
        try {
          parsedArgs = JSON.parse(tc.arguments || "{}");
        } catch {
          parsedArgs = {};
        }
        content.push({ type: "toolCall", id: tc.id, name: tc.name, arguments: parsedArgs });
      }
      messages.push({
        role: "assistant",
        content,
        api: targetApi,
        provider: m.sourceProvider || req.providerId || "custom",
        model: req.modelId,
        usage: {
          input: 0,
          output: 0,
          cacheRead: 0,
          cacheWrite: 0,
          totalTokens: 0,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
        },
        stopReason: "stop",
        timestamp: now,
      });
    } else if (m.role === "tool") {
      const content: Array<
        | { type: "text"; text: string }
        | { type: "image"; data: string; mimeType: string }
      > = [{ type: "text", text: m.content }];
      if (m.images?.length) {
        for (const img of m.images) {
          content.push({
            type: "image",
            data: img.dataBase64,
            mimeType: img.mimeType,
          });
        }
      }
      messages.push({
        role: "toolResult",
        toolCallId: m.toolCallId || "call_0",
        toolName: m.toolName || "tool",
        content,
        isError: false,
        timestamp: now,
      });
    }
  }

  const tools: Tool[] | undefined = req.tools?.length
    ? req.tools.map((t) => ({
        name: t.name,
        description: t.description || "",
        parameters: t.parameters as any,
      }))
    : undefined;

  return {
    systemPrompt: systemParts.length ? systemParts.join("\n\n") : undefined,
    messages,
    tools,
  };
}

function dispatchPiStream(
  model: Model<Api>,
  context: Context,
  options: {
    apiKey?: string;
    reasoning?: ThinkingLevel;
    maxTokens?: number;
    headers?: Record<string, string>;
    maxRetries?: number;
  },
) {
  const transcript = normalizeContext(context);
  switch (model.api) {
    case "openai-completions":
      return streamOpenAiCompletions(model as Model<"openai-completions">, transcript, options);
    case "openai-responses":
      return streamOpenAiResponses(model as Model<"openai-responses">, transcript, options);
    case "openai-codex-responses":
      return streamOpenAiCodexResponses(
        model as Model<"openai-codex-responses">,
        transcript,
        options,
      );
    case "anthropic-messages":
      return streamAnthropicMessages(model as Model<"anthropic-messages">, transcript, options);
    case "google-generative-ai":
      return streamGoogleGenerativeAi(model as Model<"google-generative-ai">, transcript, options);
    case "google-interactions":
      return streamGoogleInteractions(model as Model<"google-interactions">, transcript, options);
    default:
      throw new Error(`Unsupported pi-model-bridge API format: ${model.api}`);
  }
}

async function handleStream(req: Request): Promise<Response> {
  const payload = (await req.json()) as StreamRequest;
  const reasoning = mapReasoningLevel(payload.reasoning);
  const model = await buildPiModel(payload, reasoning);
  const context = buildPiContext(payload, model.api);
  const token = payload.oauthAccessToken || payload.apiKey || "botseat-no-auth";
  const budget = minTokensForThinking(reasoning);
  const effectiveMaxTokens =
    model.api === "google-interactions"
      ? payload.maxTokens
      : Math.max(payload.maxTokens ?? 4096, budget > 0 ? budget + 2048 : 4096);

  const headers: Record<string, string> = { ...(model.headers || {}) };
  if (model.api === "google-interactions") {
    // Google AI Ultra model calls use plain Bearer auth (DPoP is only for oauth2.googleapis.com/token).
    const hasAuth = Object.keys(headers).some((k) => k.toLowerCase() === "authorization");
    if (!hasAuth && payload.oauthAccessToken) {
      headers["Authorization"] = `Bearer ${payload.oauthAccessToken}`;
    }
  }

  const eventStream = dispatchPiStream(model, context, {
    apiKey: model.api === "google-interactions" ? undefined : token,
    reasoning,
    maxTokens: effectiveMaxTokens,
    headers,
    maxRetries: 0,
  });

  const encoder = new TextEncoder();
  const body = new ReadableStream<Uint8Array>({
    async start(controller) {
      const emit = (ev: Record<string, unknown>) =>
        controller.enqueue(encoder.encode(`${JSON.stringify(ev)}\n`));

      try {
        const emittedToolArgs = new Set<number>();
        for await (const ev of eventStream) {
          if (ev.type === "text_delta" && ev.delta) {
            emit({ type: "text_delta", delta: ev.delta });
          } else if (ev.type === "thinking_delta" && ev.delta) {
            emit({ type: "thinking_delta", delta: ev.delta });
          } else if (ev.type === "toolcall_start") {
            const block = ev.partial.content[ev.contentIndex];
            if (block && block.type === "toolCall") {
              emit({ type: "tool_call_delta", id: block.id, name: block.name, argumentsDelta: "" });
            }
          } else if (ev.type === "toolcall_delta") {
            const block = ev.partial.content[ev.contentIndex];
            const id = block && block.type === "toolCall" ? block.id : String(ev.contentIndex);
            const name = block && block.type === "toolCall" ? block.name : undefined;
            if (ev.delta) {
              emittedToolArgs.add(ev.contentIndex);
            }
            emit({ type: "tool_call_delta", id, name, argumentsDelta: ev.delta });
          } else if (ev.type === "toolcall_end") {
            if (!emittedToolArgs.has(ev.contentIndex) && ev.toolCall) {
              emittedToolArgs.add(ev.contentIndex);
              emit({
                type: "tool_call_delta",
                id: ev.toolCall.id,
                name: ev.toolCall.name,
                argumentsDelta: JSON.stringify(ev.toolCall.arguments ?? {}),
              });
            }
          } else if (ev.type === "done") {
            const u = ev.message.usage;
            emit({
              type: "done",
              finishReason: ev.reason,
              usage: u
                ? {
                    inputTokens: u.input,
                    outputTokens: u.output,
                    cacheReadTokens: u.cacheRead || undefined,
                    cacheWriteTokens: u.cacheWrite || undefined,
                  }
                : undefined,
            });
          } else if (ev.type === "error") {
            emit({
              type: "error",
              message: ev.error.errorMessage || `Stream failed (${ev.reason})`,
            });
          }
        }
      } catch (err) {
        emit({ type: "error", message: err instanceof Error ? err.message : String(err) });
      } finally {
        controller.close();
      }
    },
  });

  return new Response(body, {
    status: 200,
    headers: { "content-type": "application/x-ndjson" },
  });
}

async function handleModels(providerId: string): Promise<Response> {
  const runtime = await getModelRuntime();
  const mappedProvider = providerId === "claude-code" ? "anthropic" : providerId;
  const rawModels = runtime.getModels(mappedProvider);
  if (rawModels.length === 0) {
    return Response.json({ models: [], poweredBy: "pi" });
  }

  const ordered =
    mappedProvider === "google-ai-ultra"
      ? [...rawModels].sort((a, b) => {
          const ia = GOOGLE_AI_ULTRA_RECOMMENDED_ORDER.indexOf(a.id);
          const ib = GOOGLE_AI_ULTRA_RECOMMENDED_ORDER.indexOf(b.id);
          const ra = ia === -1 ? 999 : ia;
          const rb = ib === -1 ? 999 : ib;
          return ra !== rb ? ra - rb : a.id.localeCompare(b.id);
        })
      : rawModels;

  const models = ordered.map((m) => ({
    id: m.id,
    name: m.name,
    contextWindow: m.contextWindow,
    maxTokens: m.maxTokens,
    reasoningLevels: getSupportedThinkingLevels(m),
    supportsImageInput: m.input.includes("image"),
    supportsTools: true,
    costPerMillionInput: m.cost.input,
    costPerMillionOutput: m.cost.output,
    poweredBy: "pi",
  }));

  return Response.json({ models, poweredBy: "pi" });
}

function handlePiAuthEvent(session: BridgeOAuthSession, event: AuthEvent) {
  session.updatedAt = Date.now();
  if (event.type === "auth_url") {
    session.authorizationUrl = event.url;
    if (event.instructions) {
      session.messages.push(event.instructions);
    }
    notifyWaiters(session.readyWaiters);
  } else if (event.type === "device_code") {
    session.authorizationUrl = event.url;
    session.deviceCode = event.code;
    if (event.instructions) {
      session.messages.push(event.instructions);
    }
    notifyWaiters(session.readyWaiters);
  } else if (event.type === "info") {
    const firstUrl = event.links?.map((l) => safeHttpsUrl(l.url)).find(Boolean);
    session.notices.push({ message: event.message, ...(firstUrl ? { url: firstUrl } : {}) });
    notifyWaiters(session.readyWaiters);
  } else if (event.type === "progress") {
    session.messages.push(event.message);
  }
}

function waitForPrompt(session: BridgeOAuthSession, prompt: AuthPrompt): Promise<string> {
  if (session.controller.signal.aborted) {
    return Promise.reject(new Error("Authentication session was cancelled"));
  }
  session.prompt = {
    kind: prompt.type === "secret" ? "secret" : prompt.type === "select" ? "select" : "manual_code",
    message: prompt.message,
    options: prompt.type === "select" ? prompt.options.map((o) => o.value) : [],
  };
  session.status = "waiting";
  session.updatedAt = Date.now();
  notifyWaiters(session.readyWaiters);

  return new Promise<string>((resolve, reject) => {
    session.promptResolver = resolve;
    session.promptRejecter = reject;
    const onAbort = () => {
      session.prompt = null;
      session.promptResolver = null;
      session.promptRejecter = null;
      reject(new Error("Authentication session was cancelled"));
    };
    session.controller.signal.addEventListener("abort", onAbort, { once: true });
  });
}

async function handleOAuthSessionStart(req: Request): Promise<Response> {
  pruneOAuthSessions();
  const body = (await req.json()) as { providerId?: string };
  const rawProviderId = (body.providerId || "").trim();
  const mappedProviderId = rawProviderId === "claude-code" ? "anthropic" : rawProviderId;

  const runtime = await getModelRuntime();
  const provider = runtime.getProvider(mappedProviderId);
  if (!provider?.auth?.oauth) {
    return Response.json(
      { error: { code: "unsupported_oauth_provider", message: `Provider '${rawProviderId}' does not support Pi OAuth` } },
      { status: 400 },
    );
  }

  for (const existing of oauthSessions.values()) {
    if (existing.providerId === rawProviderId && !isTerminal(existing.status)) {
      existing.status = "cancelled";
      existing.controller.abort();
      existing.promptRejecter?.(new Error("Superseded by a new authentication session"));
      existing.promptResolver = null;
      existing.promptRejecter = null;
      existing.updatedAt = Date.now();
    }
  }

  if (oauthSessions.size >= MAX_OAUTH_SESSIONS) {
    const oldest = [...oauthSessions.values()]
      .filter((s) => isTerminal(s.status))
      .sort((a, b) => a.updatedAt - b.updatedAt)[0];
    if (oldest) {
      oauthSessions.delete(oldest.sessionId);
    } else {
      return Response.json(
        { error: { code: "too_many_sessions", message: "Maximum concurrent OAuth sessions reached" } },
        { status: 429 },
      );
    }
  }

  const now = Date.now();
  const session: BridgeOAuthSession = {
    sessionId: `pi-auth-${randomUUID()}`,
    providerId: rawProviderId,
    status: "running",
    authorizationUrl: null,
    deviceCode: null,
    prompt: null,
    notices: [],
    messages: [],
    poweredBy: rawProviderId === "google-ai-ultra" ? "pi" : null,
    error: null,
    credentials: null,
    controller: new AbortController(),
    promptResolver: null,
    promptRejecter: null,
    readyWaiters: [],
    doneWaiters: [],
    createdAt: now,
    updatedAt: now,
  };
  oauthSessions.set(session.sessionId, session);

  const oauth = provider.auth.oauth;
  void (async () => {
    try {
      const cred = await oauth.login({
        signal: session.controller.signal,
        prompt: (p) => waitForPrompt(session, p),
        notify: (ev) => handlePiAuthEvent(session, ev),
      });
      if (session.controller.signal.aborted) {
        session.status = "cancelled";
      } else {
        session.credentials = cred;
        session.status = "connected";
        session.prompt = null;
        session.messages.push("Connected");
      }
    } catch (err) {
      if (session.controller.signal.aborted) {
        session.status = "cancelled";
      } else {
        session.status = "failed";
        session.error = err instanceof Error ? err.message : String(err);
      }
      session.prompt = null;
      session.promptResolver = null;
      session.promptRejecter = null;
    } finally {
      session.updatedAt = Date.now();
      notifyWaiters(session.readyWaiters);
      notifyWaiters(session.doneWaiters);
    }
  })();

  // Wait briefly until Pi emits authorizationUrl + prompt (or terminates) so the caller gets the URL immediately.
  if (!session.authorizationUrl && !isTerminal(session.status)) {
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 2500);
      session.readyWaiters.push(() => {
        if (session.authorizationUrl || isTerminal(session.status)) {
          clearTimeout(timer);
          resolve();
        }
      });
    });
    // Give one microtask tick for follow-up info notice + prompt to attach right after auth_url.
    await new Promise((resolve) => setTimeout(resolve, 25));
  }

  return Response.json(serializeOAuthSession(session, true), { status: 201 });
}

function handleOAuthSessionGet(sessionId: string): Response {
  pruneOAuthSessions();
  const session = oauthSessions.get(sessionId);
  if (!session) {
    return Response.json(
      { error: { code: "auth_session_not_found", message: "Auth session not found" } },
      { status: 404 },
    );
  }
  return Response.json(serializeOAuthSession(session, true));
}

async function handleOAuthSessionRespond(sessionId: string, req: Request): Promise<Response> {
  pruneOAuthSessions();
  const session = oauthSessions.get(sessionId);
  if (!session) {
    return Response.json(
      { error: { code: "auth_session_not_found", message: "Auth session not found" } },
      { status: 404 },
    );
  }
  const body = (await req.json()) as { value?: string };
  const value = (body.value || "").trim();
  if (!value) {
    return Response.json(
      { error: { code: "invalid_response", message: "Response value must not be empty" } },
      { status: 400 },
    );
  }

  if (session.status === "connected") {
    return Response.json(serializeOAuthSession(session, true));
  }

  if (!session.promptResolver) {
    return Response.json(
      { error: { code: "prompt_not_active", message: "Auth session is not waiting for input" } },
      { status: 409 },
    );
  }

  const resolvePrompt = session.promptResolver;
  session.promptResolver = null;
  session.promptRejecter = null;
  session.prompt = null;
  session.status = "running";
  session.updatedAt = Date.now();
  resolvePrompt(value);

  // Wait up to 25s for token exchange to settle so synchronous respond callers get the final state.
  if (!isTerminal(session.status)) {
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 25_000);
      session.doneWaiters.push(() => {
        clearTimeout(timer);
        resolve();
      });
    });
  }

  return Response.json(serializeOAuthSession(session, true));
}

function handleOAuthSessionCancel(sessionId: string): Response {
  pruneOAuthSessions();
  const session = oauthSessions.get(sessionId);
  if (!session) {
    return Response.json(
      { error: { code: "auth_session_not_found", message: "Auth session not found" } },
      { status: 404 },
    );
  }
  if (!isTerminal(session.status)) {
    session.status = "cancelled";
    session.prompt = null;
    session.controller.abort();
    session.promptRejecter?.(new Error("Authentication session cancelled"));
    session.promptResolver = null;
    session.promptRejecter = null;
    session.updatedAt = Date.now();
    notifyWaiters(session.readyWaiters);
    notifyWaiters(session.doneWaiters);
  }
  return Response.json(serializeOAuthSession(session, false));
}

async function handleOAuthExchange(req: Request): Promise<Response> {
  const body = (await req.json()) as {
    tokenUrl: string;
    clientId: string;
    code: string;
    codeVerifier: string;
    redirectUri: string;
    state?: string;
    jsonBody?: boolean;
    dpopProof?: string;
  };
  const headers: Record<string, string> = { accept: "application/json" };
  if (body.dpopProof) headers["dpop"] = body.dpopProof;

  let reqBody: string;
  if (body.jsonBody) {
    headers["content-type"] = "application/json";
    reqBody = JSON.stringify({
      grant_type: "authorization_code",
      client_id: body.clientId,
      code: body.code,
      code_verifier: body.codeVerifier,
      redirect_uri: body.redirectUri,
      state: body.state,
    });
  } else {
    headers["content-type"] = "application/x-www-form-urlencoded";
    reqBody = new URLSearchParams({
      grant_type: "authorization_code",
      client_id: body.clientId,
      code: body.code,
      code_verifier: body.codeVerifier,
      redirect_uri: body.redirectUri,
    }).toString();
  }

  const upstream = await fetch(body.tokenUrl, { method: "POST", headers, body: reqBody });
  const text = await upstream.text();
  return new Response(text, {
    status: upstream.status,
    headers: {
      "content-type": "application/json",
      ...(upstream.headers.get("dpop-nonce")
        ? { "dpop-nonce": upstream.headers.get("dpop-nonce")! }
        : {}),
    },
  });
}

function normalizeExpiryMs(raw: unknown): number {
  if (typeof raw === "number" && Number.isFinite(raw)) {
    return raw >= 100_000_000_000 ? raw : raw * 1000;
  }
  if (typeof raw === "string" && raw.trim()) {
    const asNum = Number(raw);
    if (Number.isFinite(asNum) && asNum > 0) {
      return asNum >= 100_000_000_000 ? asNum : asNum * 1000;
    }
    const parsed = Date.parse(raw);
    if (!Number.isNaN(parsed)) return parsed;
  }
  return 0;
}

async function handleOAuthRefresh(req: Request): Promise<Response> {
  const body = (await req.json()) as {
    providerId: string;
    credentials?: Record<string, unknown>;
    tokenUrl?: string;
    clientId?: string;
    refreshToken?: string;
    expires?: number;
    dpopProof?: string;
  };

  if (body.tokenUrl && body.clientId && body.refreshToken) {
    const headers: Record<string, string> = {
      accept: "application/json",
      "content-type": "application/x-www-form-urlencoded",
    };
    if (body.dpopProof) headers["dpop"] = body.dpopProof;
    const upstream = await fetch(body.tokenUrl, {
      method: "POST",
      headers,
      body: new URLSearchParams({
        grant_type: "refresh_token",
        client_id: body.clientId,
        refresh_token: body.refreshToken,
      }).toString(),
    });
    const text = await upstream.text();
    return new Response(text, {
      status: upstream.status,
      headers: { "content-type": "application/json" },
    });
  }

  const piId = body.providerId === "claude-code" ? "anthropic" : body.providerId;
  const runtime = await getModelRuntime();
  const provider = runtime.getProvider(piId);
  if (!provider?.auth?.oauth) {
    return Response.json(
      { error: { code: "unsupported_oauth_provider", message: `Provider '${body.providerId}' does not support Pi OAuth refresh` } },
      { status: 400 },
    );
  }

  const rawCred = body.credentials || {};
  const access = String(rawCred.access ?? rawCred.accessToken ?? "");
  const refresh = String(rawCred.refresh ?? rawCred.refreshToken ?? body.refreshToken ?? "");
  if (!refresh.trim()) {
    return Response.json(
      { error: { code: "missing_refresh_token", message: "Missing OAuth refresh token" } },
      { status: 400 },
    );
  }

  const credential: OAuthCredential = {
    ...rawCred,
    type: "oauth",
    access,
    refresh,
    expires: normalizeExpiryMs(rawCred.expiresAt ?? rawCred.expires ?? body.expires),
  };

  try {
    const refreshed = await provider.auth.oauth.refresh(credential, AbortSignal.timeout(30_000));
    return Response.json({ credentials: refreshed });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return Response.json(
      { error: { code: "oauth_refresh_failed", message } },
      { status: 401 },
    );
  }
}

async function handleRequest(req: Request): Promise<Response> {
  const url = new URL(req.url, "http://localhost");
  if (req.method === "GET" && url.pathname === "/health") {
    let oauthProviders: string[] = [];
    try {
      const runtime = await getModelRuntime();
      oauthProviders = runtime
        .getProviders()
        .filter((p) => Boolean(p.auth?.oauth))
        .map((p) => p.id);
    } catch {
      oauthProviders = [];
    }
    return Response.json({
      ok: true,
      bridge: "pi-model-bridge",
      runtime: "bun",
      piAi: true,
      oauthProviders,
    });
  }
  if (req.method === "POST" && url.pathname === "/v1/stream") {
    return handleStream(req);
  }
  if (req.method === "POST" && url.pathname === "/v1/models") {
    const body = (await req.json()) as { providerId?: string };
    return handleModels(body.providerId || "");
  }
  if (req.method === "POST" && url.pathname === "/v1/oauth/sessions") {
    return handleOAuthSessionStart(req);
  }
  if (url.pathname.startsWith("/v1/oauth/sessions/")) {
    const rest = url.pathname.slice("/v1/oauth/sessions/".length);
    if (req.method === "POST" && rest.endsWith("/respond")) {
      const sid = decodeURIComponent(rest.slice(0, -"/respond".length));
      return handleOAuthSessionRespond(sid, req);
    }
    const sid = decodeURIComponent(rest);
    if (req.method === "GET") {
      return handleOAuthSessionGet(sid);
    }
    if (req.method === "DELETE") {
      return handleOAuthSessionCancel(sid);
    }
  }
  if (req.method === "POST" && url.pathname === "/v1/oauth/start") {
    const body = (await req.json()) as { providerId: string };
    const piId = body.providerId === "claude-code" ? "anthropic" : body.providerId;
    const runtime = await getModelRuntime();
    const prov = runtime.getProvider(piId);
    const isGoogle = body.providerId === "google-ai-ultra";
    return Response.json({
      providerId: body.providerId,
      piOAuthProvider: prov?.auth?.oauth ? prov.id : null,
      poweredBy: isGoogle ? "pi" : undefined,
      notices: isGoogle
        ? [
            {
              title: "Google Unpaid Services Terms",
              url: "https://ai.google.dev/gemini-api/terms#unpaid-services",
            },
          ]
        : [],
    });
  }
  if (req.method === "POST" && url.pathname === "/v1/oauth/exchange") {
    return handleOAuthExchange(req);
  }
  if (req.method === "POST" && url.pathname === "/v1/oauth/refresh") {
    return handleOAuthRefresh(req);
  }
  return Response.json(
    { error: { code: "not_found", message: "Unknown bridge route" } },
    { status: 404 },
  );
}

mkdirSync(dirname(SOCKET_PATH), { recursive: true, mode: 0o700 });
if (existsSync(SOCKET_PATH)) {
  unlinkSync(SOCKET_PATH);
}

const server = Bun.serve({
  unix: SOCKET_PATH,
  fetch: handleRequest,
});

try {
  chmodSync(SOCKET_PATH, 0o600);
} catch {
  // best-effort permission tightening
}

function shutdown() {
  for (const s of oauthSessions.values()) {
    if (!isTerminal(s.status)) {
      s.controller.abort();
    }
  }
  server.stop(true);
  if (existsSync(SOCKET_PATH)) {
    try {
      unlinkSync(SOCKET_PATH);
    } catch {
      // ignore cleanup error on exit
    }
  }
  process.exit(0);
}

process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
