/**
 * BotSeat lightweight `pi-model-bridge` sidecar (Plan B1, 2026-12-22 architecture).
 *
 * Thin Unix-socket wrapper directly over MIT `@mariozechner/pi-ai` & `@mariozechner/pi-ai/oauth`:
 * - Listens ONLY on `BOTSEAT_PI_BRIDGE_SOCKET` (default `/run/botseat/pi-bridge.sock`, mode 0600).
 * - Strictly personal-space lazy on-demand sidecar; NEVER started in enterprise spaces (0 procs).
 * - Unidirectional call boundary: Rust owns NativeAgentLoop, AccountPool, and Enterprise Hub Fail-Closed.
 */

import { chmodSync, existsSync, mkdirSync, unlinkSync } from "node:fs";
import { dirname } from "node:path";
import {
  getModels,
  getProviders,
  streamSimple,
  type Api,
  type AssistantMessage,
  type Context,
  type KnownProvider,
  type Message,
  type Model,
  type ThinkingLevel,
  type Tool,
} from "@mariozechner/pi-ai";
import { getOAuthProvider, getOAuthProviders, refreshOAuthToken } from "@mariozechner/pi-ai/oauth";

const SOCKET_PATH = process.env.BOTSEAT_PI_BRIDGE_SOCKET || "/run/botseat/pi-bridge.sock";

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

const GOOGLE_AI_ULTRA_PLAN_MODELS = [
  {
    id: "gemini-4-hydrogen",
    name: "Gemini 4 Hydrogen",
    contextWindow: 1048576,
    maxTokens: 65536,
    reasoningLevels: ["low", "medium", "high"],
    supportsImageInput: true,
    supportsTools: true,
    poweredBy: "pi",
  },
  {
    id: "gemini-4-neon",
    name: "Gemini 4 Neon",
    contextWindow: 1048576,
    maxTokens: 65536,
    reasoningLevels: ["low", "medium", "high"],
    supportsImageInput: true,
    supportsTools: true,
    poweredBy: "pi",
  },
  {
    id: "gemini-4-carbon",
    name: "Gemini 4 Carbon",
    contextWindow: 1048576,
    maxTokens: 65536,
    reasoningLevels: ["low", "medium", "high"],
    supportsImageInput: true,
    supportsTools: true,
    poweredBy: "pi",
  },
  {
    id: "gemini-3.5-flash-lite",
    name: "Gemini 3.5 Flash Lite",
    contextWindow: 1048576,
    maxTokens: 32768,
    reasoningLevels: ["off", "low", "medium", "high"],
    supportsImageInput: true,
    supportsTools: true,
    poweredBy: "pi",
  },
];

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

function buildPiModel(req: StreamRequest, reasoning?: ThinkingLevel): Model<Api> {
  const api: Api =
    req.apiFormat === "google-interactions" ? "google-generative-ai" : (req.apiFormat as Api);
  const provider = req.providerId || "custom";
  const baseUrl = req.baseUrl.replace(/\/+$/, "");
  const headers: Record<string, string> = { ...(req.extraHeaders || {}) };
  if (req.chatgptAccountId) {
    headers["chatgpt-account-id"] = req.chatgptAccountId;
  }
  const budget = minTokensForThinking(reasoning);
  const maxTokens = Math.max(req.maxTokens ?? 4096, budget > 0 ? budget + 2048 : 4096);

  return {
    id: req.modelId,
    name: req.modelId,
    api,
    provider,
    baseUrl,
    reasoning: Boolean(reasoning),
    input: ["text", "image"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 128000,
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

async function handleStream(req: Request): Promise<Response> {
  const payload = (await req.json()) as StreamRequest;
  const reasoning = mapReasoningLevel(payload.reasoning);
  const model = buildPiModel(payload, reasoning);
  const context = buildPiContext(payload, model.api);
  const apiKey = payload.oauthAccessToken || payload.apiKey || "botseat-no-auth";
  const budget = minTokensForThinking(reasoning);
  const effectiveMaxTokens = Math.max(
    payload.maxTokens ?? 4096,
    budget > 0 ? budget + 2048 : 4096,
  );

  const eventStream = streamSimple(model, context, {
    apiKey,
    reasoning,
    maxTokens: effectiveMaxTokens,
    headers: model.headers,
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

function handleModels(providerId: string): Response {
  if (providerId === "google-ai-ultra") {
    return Response.json({ models: GOOGLE_AI_ULTRA_PLAN_MODELS, poweredBy: "pi" });
  }
  const known = getProviders();
  const mappedProvider = (providerId === "claude-code" ? "anthropic" : providerId) as KnownProvider;
  if (known.includes(mappedProvider)) {
    const models = getModels(mappedProvider).map((m) => ({
      id: m.id,
      name: m.name,
      contextWindow: m.contextWindow,
      maxTokens: m.maxTokens,
      reasoningLevels: m.reasoning ? ["off", "low", "medium", "high"] : [],
      supportsImageInput: m.input.includes("image"),
      supportsTools: true,
      costPerMillionInput: m.cost.input,
      costPerMillionOutput: m.cost.output,
      poweredBy: "pi",
    }));
    return Response.json({ models, poweredBy: "pi" });
  }
  return Response.json({ models: [], poweredBy: "pi" });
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

async function handleOAuthRefresh(req: Request): Promise<Response> {
  const body = (await req.json()) as {
    providerId: string;
    tokenUrl?: string;
    clientId?: string;
    refreshToken: string;
    expires?: number;
    dpopProof?: string;
  };
  if (body.tokenUrl && body.clientId) {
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
  const refreshed = await refreshOAuthToken(piId, {
    access: "",
    refresh: body.refreshToken,
    expires: body.expires ?? 0,
  });
  return Response.json(refreshed);
}

async function handleRequest(req: Request): Promise<Response> {
  const url = new URL(req.url, "http://localhost");
  if (req.method === "GET" && url.pathname === "/health") {
    return Response.json({
      ok: true,
      bridge: "pi-model-bridge",
      runtime: "bun",
      piAi: true,
      oauthProviders: getOAuthProviders().map((p) => p.id),
    });
  }
  if (req.method === "POST" && url.pathname === "/v1/stream") {
    return handleStream(req);
  }
  if (req.method === "POST" && url.pathname === "/v1/models") {
    const body = (await req.json()) as { providerId?: string };
    return handleModels(body.providerId || "");
  }
  if (req.method === "POST" && url.pathname === "/v1/oauth/start") {
    const body = (await req.json()) as { providerId: string };
    const piId = body.providerId === "claude-code" ? "anthropic" : body.providerId;
    const prov = getOAuthProvider(piId);
    const isGoogle = body.providerId === "google-ai-ultra";
    return Response.json({
      providerId: body.providerId,
      piOAuthProvider: prov?.id ?? null,
      poweredBy: isGoogle ? "pi" : undefined,
      notices: isGoogle
        ? [{ title: "Google Unpaid Services Terms", url: "https://ai.google.dev/gemini-api/terms" }]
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
