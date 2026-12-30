import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { BotAvatar } from "../components/brand";
import { decodeRobot, robotLook } from "../components/brand/robotLooks";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { TooltipProvider } from "../components/ui";
import { OnboardingFlow, onboardingStorageKey } from "../features/onboarding";
import type { WorkspaceApi } from "../lib/api-client";
import { hostBridge, type PluginOAuthCallbackEvent } from "../lib/host-bridge";

const preset = {
  id: "deepseek-api",
  name: "DeepSeek",
  group: "vendor" as const,
  icon: "deepseek-color",
  endpoints: {
    openaiCompletions: "https://api.example.com/v1",
    anthropicMessages: "https://api.example.com/anthropic",
  },
  keyPolicy: "required" as const,
  keyUrl: "",
};
const provider = {
  id: "openai-codex",
  displayName: "Codex",
  icon: "openai",
  connected: false,
  enabled: false,
  authKind: "oauth",
  apiFormat: "openai-responses",
  baseUrl: "",
  isCustom: false,
  recommendedModels: ["model-b"],
};
const settings = {
  inference: null,
  providers: [
    provider,
    { ...provider, id: "openai", displayName: "OpenAI", authKind: "api_key" },
    { ...provider, id: "opencode", displayName: "OpenCode Zen", authKind: "api_key" },
  ],
  models: [
    { id: "model-a", name: "A" },
    { id: "model-b", name: "B", reasoningLevels: ["low", "medium"] },
  ],
  modelProviderId: provider.id,
};
const session = {
  sessionId: "s1",
  providerId: provider.id,
  method: "oauth",
  status: "waiting",
  authorizationUrl: "https://example.org/auth",
  prompt: { kind: "manual_code", message: "" },
  notices: [],
  messages: [],
};

function pickSelect(label: string, optionName: string | RegExp) {
  fireEvent.click(screen.getByLabelText(label));
  fireEvent.click(screen.getByRole("option", { name: optionName }));
}

async function choosePreset() {
  fireEvent.click(await screen.findByText("自定义服务"));
  pickSelect("服务商模板", preset.name);
}

function makeApi(overrides: Partial<WorkspaceApi> = {}): WorkspaceApi {
  return {
    listInferencePresets: vi.fn(async () => [preset]),
    getInferenceSettings: vi.fn(async () => settings),
    startProviderAuth: vi.fn(async () => session),
    respondProviderAuth: vi.fn(async () => ({ ...session, status: "connected" })),
    cancelProviderAuth: vi.fn(async () => {}),
    getProviderAuth: vi.fn(async () => session),
    connectInferenceProvider: vi.fn(async () => ({
      id: "deepseek-api",
      displayName: "DeepSeek",
      models: [
        { id: "deepseek-chat", name: "DeepSeek Chat", reasoningLevels: [] },
        { id: "deepseek-reasoner", name: "DeepSeek Reasoner", reasoningLevels: ["low", "medium", "high"] },
      ],
    })),
    selectInferenceModel: vi.fn(async (sel) => ({ reasoning: "off", ...sel })),
    testInference: vi.fn(async (sel) => ({ ok: true, latencyMs: 120, ...sel })),
    createBot: vi.fn(async (input) => ({
      bot: {
        id: "bot-1",
        name: input.name,
        status: "active",
        spaceType: "personal" as const,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "every_message",
        updatedAt: "2026-12-22T00:00:00Z",
      },
      dmChannelId: "dm-1",
    })),
    ...overrides,
  } as unknown as WorkspaceApi;
}

function renderFlow(api: WorkspaceApi, enterprise = false, onFinish = vi.fn()) {
  render(
    <TooltipProvider>
      <OnboardingFlow
        api={api}
        locale="zh-CN"
        appearance="light"
        desktopHost={false}
        enterprise={enterprise}
        existingBotCount={0}
        onChangeLocale={() => {}}
        onChangeAppearance={() => {}}
        onSignOut={() => {}}
        onFinish={onFinish}
      />
    </TooltipProvider>,
  );
  return onFinish;
}

describe("First-run onboarding", () => {
  it("uses stable name-based designs and rotates through every silhouette and palette", () => {
    expect(robotLook("  墨白 ")).toEqual(robotLook("墨白"));
    expect(robotLook("Café")).toEqual(robotLook("Cafe\u0301"));
    expect(decodeRobot(robotLook("墨白").icon)?.motif).toBe("bear");
    expect(decodeRobot(robotLook("青禾").icon)?.motif).toBe("sprout");
    expect(decodeRobot(robotLook("Nova").icon)?.motif).toBe("star");
    expect(robotLook("Aster 🦊")).not.toEqual(robotLook("Aster 🦋"));
    const variants = Array.from({ length: 256 }, (_, i) => robotLook("墨白", i));
    const pairs = variants.map(({ icon, color }) => [decodeRobot(icon)?.motif, color].join("/"));
    expect(new Set(pairs).size).toBe(256);
    expect(variants.every(({ icon }) => decodeRobot(icon))).toBe(true);
  });

  it("updates the live preview, keeps the name when browsing and saves the selected look", async () => {
    const api = new DemoWorkspaceApi();
    const create = vi.spyOn(api, "createBot");
    renderFlow(api, true);
    const name = screen.getByLabelText("名称");
    const rename = (value: string) => fireEvent.change(name, { target: { value } });
    const preview = () => document.querySelector(".bs-robot-hero")?.getAttribute("data-robot-icon");
    const options = () => within(screen.getByRole("group", { name: "形象" })).getAllByRole("button");
    rename("墨白");
    expect(preview()).toBe(robotLook("墨白").icon);
    expect(options()).toHaveLength(6);
    fireEvent.click(options()[3]);
    expect(preview()).toBe(robotLook("墨白", 3).icon);
    fireEvent.click(screen.getByRole("button", { name: "换一组" }));
    expect(name).toHaveValue("墨白");
    expect(preview()).toBe(robotLook("墨白", 6).icon);
    fireEvent.click(screen.getByRole("button", { name: "恢复自动" }));
    expect(preview()).toBe(robotLook("墨白").icon);
    fireEvent.click(options()[1]);
    rename("青禾");
    expect(options()[0]).toHaveAttribute("aria-pressed", "true");
    expect(preview()).toBe(robotLook("青禾").icon);
    fireEvent.click(options()[4]);
    const selected = robotLook("青禾", 4);
    fireEvent.click(screen.getByRole("radio", { name: /研究员/ }));
    expect(preview()).toBe(selected.icon);
    fireEvent.click(screen.getByRole("button", { name: "创建机器人" }));
    await screen.findByText("一切就绪");
    const { bot } = await create.mock.results[0].value;
    expect(bot).toMatchObject({ name: "青禾", ...selected });
    expect(document.querySelector("dd svg")).toHaveAttribute("data-robot-icon", selected.icon);
    const { container, rerender } = render(<BotAvatar icon={bot.icon} color={bot.color}>Q</BotAvatar>);
    expect(container.querySelector("svg")).toHaveAttribute("data-robot-icon", selected.icon);
    rerender(<BotAvatar icon="robot" color="indigo">Q</BotAvatar>);
    expect(container).toHaveTextContent("Q");

    // Strict priority: custom uploaded avatarUrl > explicit icon > fallbackName auto-match
    rerender(
      <BotAvatar
        avatarUrl="https://cdn.example.com/custom.png"
        icon={selected.icon}
        color={bot.color}
        fallbackName="雪兔"
      >
        Q
      </BotAvatar>,
    );
    expect(container.querySelector("img")).toHaveAttribute(
      "src",
      "https://cdn.example.com/custom.png",
    );

    rerender(
      <BotAvatar icon="🦊" color="amber" fallbackName="青禾">
        Q
      </BotAvatar>,
    );
    expect(container.querySelector('[data-avatar-source="custom-icon"]')).toHaveTextContent("🦊");

    rerender(
      <BotAvatar icon={null} color={null} fallbackName="寻风">
        Q
      </BotAvatar>,
    );
    expect(container.querySelector("svg")?.getAttribute("data-robot-icon")).toMatch(
      /^robot-v1-wings-/,
    );
  });

  it("connects a preset, tests the model, creates the first bot and finishes", async () => {
    const api = makeApi();
    const onFinish = renderFlow(api);

    await choosePreset();
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "sk-test" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));

    await screen.findByText(/已发现 2 个模型/);
    expect(api.connectInferenceProvider).toHaveBeenCalledWith(
      expect.objectContaining({ presetId: "deepseek-api", apiKey: "sk-test" }),
    );

    fireEvent.click(screen.getByRole("button", { name: "测试连接" }));
    await screen.findByText(/模型响应正常/);
    // Catalog model without reasoning levels must be saved with reasoning "off"
    expect(api.selectInferenceModel).toHaveBeenCalledWith(
      {
        providerId: "deepseek-api",
        modelId: "deepseek-chat",
        reasoning: "off",
      },
      expect.any(AbortSignal),
    );

    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    await screen.findByText("创建第一个机器人");
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "小星" } });
    fireEvent.click(screen.getByRole("radio", { name: /研究员/ }));
    fireEvent.click(screen.getByRole("button", { name: "创建机器人" }));

    await screen.findByText("一切就绪");
    expect(api.createBot).toHaveBeenCalledWith(expect.objectContaining({ name: "小星", title: "研究员" }));
    expect(screen.getByText("DeepSeek · deepseek-chat")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "进入工作台" }));
    expect(onFinish).toHaveBeenCalledWith("bot-1");
  });

  it("shows a failed model test and lets the user continue anyway", async () => {
    const api = makeApi({
      testInference: vi.fn(async (sel) => ({ ok: false, error: "503 service unavailable", ...sel })),
    });
    renderFlow(api);
    await choosePreset();
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "bad" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/已发现 2 个模型/);
    fireEvent.click(screen.getByRole("button", { name: "测试连接" }));
    await screen.findByText(/503 service unavailable/);
    fireEvent.click(screen.getByRole("button", { name: "仍然继续" }));
    await screen.findByText("创建第一个机器人");
    fireEvent.click(screen.getByRole("button", { name: "创建机器人" }));
    await screen.findByText("模型测试未通过 · DeepSeek · deepseek-chat");
  });

  it("returns a rejected credential to the same service without retaining the key", async () => {
    const api = makeApi({
      testInference: vi.fn(async (sel) => ({ ok: false, rejected: true, error: "Unauthorized", ...sel })),
    });
    renderFlow(api);
    await choosePreset();
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "bad" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    fireEvent.click(await screen.findByRole("button", { name: "测试连接" }));
    fireEvent.click(await screen.findByRole("button", { name: "重新连接" }));
    expect(screen.getByLabelText("服务商模板")).toHaveTextContent(preset.name);
    expect(screen.getByPlaceholderText("粘贴你的 API Key")).toHaveValue("");
  });

  it("reconnects the saved profile using its template and its own ID", async () => {
    const id = "studio-profile";
    const api = makeApi({
      getInferenceSettings: async () => ({
        ...settings,
        providers: [
          {
            ...provider,
            id,
            presetId: preset.id,
            isCustom: true,
            connected: true,
            displayName: "Studio",
            apiFormat: "anthropic-messages",
            baseUrl: "https://studio.example",
          },
        ],
        inference: { providerId: id, modelId: "model-b", reasoning: "medium" },
        modelProviderId: id,
      }),
      testInference: vi.fn(async (sel) => ({ ...sel, ok: false, rejected: true })),
    });
    renderFlow(api);
    fireEvent.click(await screen.findByRole("button", { name: "重新连接" }));
    expect(screen.getByLabelText("服务商模板")).toHaveTextContent(preset.name);
    expect(screen.getByLabelText("接口地址")).toHaveValue("https://studio.example");
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "new-key" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    expect(api.connectInferenceProvider).toHaveBeenCalledWith(
      expect.objectContaining({
        providerId: id,
        presetId: preset.id,
        name: "Studio",
        apiFormat: "anthropic-messages",
      }),
    );
    await screen.findByText(/已发现 2 个模型/);
  });

  it("sends noAuth for an empty optional key and accepts a manually entered model", async () => {
    const api = makeApi({
      listInferencePresets: async () => [{ ...preset, keyPolicy: "optional" }],
      connectInferenceProvider: vi.fn(async () => ({ id: preset.id, displayName: preset.name, models: [] })),
    });
    renderFlow(api);
    await choosePreset();
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    const input = await screen.findByLabelText("模型");
    expect(api.connectInferenceProvider).toHaveBeenCalledWith(expect.objectContaining({ noAuth: true }));
    fireEvent.change(input, { target: { value: "manual-id" } });
    fireEvent.click(screen.getByRole("button", { name: "测试连接" }));
    await screen.findByText(/模型响应正常/);
    expect(api.testInference).toHaveBeenCalledWith(
      { providerId: preset.id, modelId: "manual-id" },
      expect.any(AbortSignal),
    );
  });

  it("aborts a stalled selection save before testing", async () => {
    const api = makeApi({
      selectInferenceModel: (_, signal) =>
        new Promise((_, reject) => {
          signal?.addEventListener("abort", () => reject(signal.reason));
        }),
    });
    renderFlow(api);
    await choosePreset();
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "fixture" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/已发现 2 个模型/);
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole("button", { name: "测试连接" }));
      await act(() => vi.advanceTimersByTimeAsync(90_000));
      expect(screen.getByRole("alert")).toHaveTextContent(/模型响应超时/);
      expect(api.testInference).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "重试" })).toBeEnabled();
    } finally {
      vi.useRealTimers();
    }
  });

  const localPreset = {
    ...preset,
    id: "omlx-local",
    name: "oMLX",
    icon: "omlx",
    group: "local" as const,
    endpoints: { openaiCompletions: "http://127.0.0.1:8000/v1" },
    keyPolicy: "optional" as const,
  };

  it("prefills a detected local port and carries the chosen model through setup after confirmation", async () => {
    const baseUrl = "http://127.0.0.1:9050/v1";
    const api = makeApi({
      listInferencePresets: async () => [localPreset],
      detectLocalProviders: async () => [{
        baseUrl, presetIds: [localPreset.id], modelIds: ["deepseek-chat", "deepseek-reasoner"],
      }],
    });
    renderFlow(api);
    fireEvent.click(await screen.findByText("自定义服务"));
    await screen.findByLabelText("服务器发现的模型");
    expect(screen.getByLabelText("服务商模板")).toHaveTextContent("oMLX");
    expect(screen.getByLabelText("接口地址")).toHaveValue(baseUrl);
    pickSelect("服务器发现的模型", "deepseek-reasoner");
    expect(api.connectInferenceProvider).not.toHaveBeenCalled();
    expect(api.selectInferenceModel).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/已发现 2 个模型/);
    expect(api.connectInferenceProvider).toHaveBeenCalledWith(
      expect.objectContaining({ name: "oMLX", presetId: "omlx-local", noAuth: true, baseUrl }),
    );
    expect(screen.getByLabelText("模型")).toHaveTextContent("DeepSeek Reasoner");
    expect(api.selectInferenceModel).not.toHaveBeenCalled();
  });

  it("asks for the runtime on shared ports and keeps a manually edited URL on rescan", async () => {
    const other = { ...localPreset, id: "vllm-local", name: "vLLM", icon: "vllm-color" };
    const detect = vi.fn(async () => [{
      baseUrl: localPreset.endpoints.openaiCompletions,
      presetIds: [localPreset.id, other.id],
      modelIds: ["model-a"],
    }]);
    const api = makeApi({ listInferencePresets: async () => [localPreset, other], detectLocalProviders: detect });
    renderFlow(api);
    fireEvent.click(await screen.findByText("自定义服务"));
    await screen.findByText(/服务器上有 1 个地址/);
    expect(screen.getByLabelText("接口地址")).toHaveValue("");
    pickSelect("服务商模板", /vLLM/);
    expect(screen.getByText(/多个服务商共用此端口/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "重新检测" }));
    fireEvent.change(screen.getByLabelText("接口地址"), { target: { value: "http://localhost:8999/v1" } });
    await waitFor(() => expect(detect).toHaveBeenCalledTimes(2));
    expect(screen.queryByLabelText("服务器发现的模型")).toBeNull();
    expect(screen.getByLabelText("接口地址")).toHaveValue("http://localhost:8999/v1");
    expect(api.connectInferenceProvider).not.toHaveBeenCalled();
  });

  it("updates preset protocols and clears the secret before a no-key local service", async () => {
    const local = {
      ...preset,
      id: "local",
      name: "Ollama",
      group: "local" as const,
      keyPolicy: "no_key" as const,
    };
    const api = makeApi({ listInferencePresets: async () => [preset, local] });
    renderFlow(api);
    await choosePreset();
    pickSelect("接口协议", "Anthropic Messages");
    expect(screen.getByLabelText("接口地址")).toHaveValue(preset.endpoints.anthropicMessages);
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "never-send" } });
    pickSelect("服务商模板", "Ollama");
    expect(screen.queryByPlaceholderText("粘贴你的 API Key")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/已发现 2 个模型/);
    expect(api.connectInferenceProvider).toHaveBeenCalledWith({
      presetId: "local",
      name: "Ollama",
      baseUrl: preset.endpoints.openaiCompletions,
      apiFormat: "openai-completions",
      noAuth: true,
    });
  });

  it("does not replace a typed address on protocol change or submit a missing key", async () => {
    renderFlow(makeApi());
    fireEvent.click(await screen.findByText("自定义服务"));
    fireEvent.change(screen.getByLabelText("接口地址"), { target: { value: "https://example.com" } });
    fireEvent.change(screen.getByLabelText("服务名称"), { target: { value: "Test" } });
    pickSelect("接口协议", "OpenAI Responses");
    expect(screen.getByLabelText("接口地址")).toHaveValue("https://example.com");
    expect(screen.getByRole("button", { name: "连接" })).toBeDisabled();
  });

  it("submits only the matching desktop callback and ignores unrelated events", async () => {
    const state = "fixture-state-123456";
    const redirectUri = "http://localhost:1455/auth/callback";
    const authorizationUrl =
      "https://example.org/auth?" + new URLSearchParams({ state, redirect_uri: redirectUri });
    const api = makeApi({
      startProviderAuth: async () => ({ ...session, method: "oauth", status: "waiting", authorizationUrl }),
    });
    const flow = {
      flowId: "flow",
      connectionId: session.sessionId,
      scope: "inference:openai-codex",
      redirectUri,
      state,
      expiresInSecs: 60,
    };
    let notify: (event: PluginOAuthCallbackEvent) => void = () => {};
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const desktop = hostBridge as Required<typeof hostBridge>;
    const start = vi.spyOn(desktop, "pluginOAuthStart").mockResolvedValue(flow);
    const stop = vi.spyOn(desktop, "pluginOAuthCancel").mockResolvedValue(true);
    const subscribe = vi.spyOn(desktop, "subscribePluginOAuthResult").mockImplementation((callback) => {
      notify = callback;
      return () => {};
    });
    try {
      renderFlow(api);
      fireEvent.click(await screen.findByText("ChatGPT"));
      fireEvent.click(screen.getByText("使用订阅登录"));
      await waitFor(() => expect(start).toHaveBeenCalledWith(flow.scope, session.sessionId, false, state));
      const event = { ...flow, ok: true, status: "completed", code: "fixture" };
      act(() => notify({ ...event, flowId: "different" }));
      expect(api.respondProviderAuth).not.toHaveBeenCalled();
      act(() => notify(event));
      await screen.findByText(/模型响应正常/);
      expect(api.respondProviderAuth).toHaveBeenCalledWith(session.sessionId, "code=fixture&state=" + state);
      expect(stop).toHaveBeenCalledWith("flow");
    } finally {
      start.mockRestore();
      stop.mockRestore();
      subscribe.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it("only tests the selected free model when the catalog also contains paid models", async () => {
    const api = makeApi({
      listInferencePresets: async () => [{ ...preset, id: "zhipu-api" }],
      connectInferenceProvider: async () => ({
        id: "zhipu-api",
        displayName: "GLM",
        models: [
          { id: "paid", name: "Paid" },
          { id: "glm-4.7-flash", name: "Flash" },
        ],
      }),
    });
    renderFlow(api);
    fireEvent.click(await screen.findByText("免费与限量模型"));
    fireEvent.click(screen.getByText("glm-4.7-flash"));
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "fixture" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/模型响应正常/);
    expect(api.testInference).toHaveBeenCalledTimes(1);
    expect(api.testInference).toHaveBeenCalledWith(
      { providerId: "zhipu-api", modelId: "glm-4.7-flash" },
      expect.any(AbortSignal),
    );
  });

  it("skips the AI setup without reporting a verified model", async () => {
    const api = makeApi();
    renderFlow(api);
    fireEvent.click(await screen.findByText("稍后配置"));
    fireEvent.click(screen.getByRole("button", { name: "创建机器人" }));
    await screen.findByText("未配置");
    expect(api.testInference).not.toHaveBeenCalled();
  });

  it("places Ultra after ChatGPT and keeps both Claude methods first in More providers", async () => {
    const api = makeApi({
      getInferenceSettings: async () => ({
        ...settings,
        providers: [
          ...settings.providers,
          { ...provider, id: "google-ai-ultra", displayName: "Google AI Ultra", icon: "gemini-color" },
          { ...provider, id: "claude-code", displayName: "Claude Code" },
          { ...provider, id: "anthropic", displayName: "Anthropic", authKind: "api_key" },
        ],
      }),
    });
    renderFlow(api);
    const ultra = await screen.findByRole("button", { name: /Google AI Ultra/ });
    const choices = within(screen.getByTestId("onboarding-flow")).getAllByRole("button");
    expect(choices[0]).toHaveTextContent("ChatGPT");
    expect(choices[1]).toBe(ultra);
    expect(screen.queryByText("Claude")).toBeNull();
    fireEvent.click(ultra);
    await screen.findByText("打开授权页");
    expect(api.startProviderAuth).toHaveBeenCalledWith("google-ai-ultra", "oauth");
    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    fireEvent.click(screen.getByText("更多服务商"));
    const dialog = within(screen.getByRole("dialog"));
    expect(dialog.queryByText("Google AI Ultra")).toBeNull();
    const entries = dialog.getAllByRole("button", { name: /Claude|OpenCode Zen/ });
    expect(entries[0]).toHaveTextContent("Claude");
    fireEvent.click(entries[0]);
    expect(screen.getByRole("button", { name: /使用订阅登录/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /使用 API Key.*Anthropic/ })).toBeInTheDocument();
  });

  it("uses the authenticated profile ID when adding another subscription from a template", async () => {
    const id = "codex-office";
    const api = makeApi({
      getInferenceSettings: vi.fn(async () => ({
        ...settings,
        providers: [
          { ...provider, configured: false, presetId: provider.id },
          { ...provider, configured: true, connected: true, presetId: provider.id, id: "codex-home" },
        ],
      })),
      respondProviderAuth: vi.fn<WorkspaceApi["respondProviderAuth"]>(async () => ({
        ...session,
        method: "oauth",
        status: "connected",
        providerId: id,
      })),
    });
    renderFlow(api);
    fireEvent.click(await screen.findByText("自定义服务"));
    fireEvent.click(screen.getByLabelText("服务商模板"));
    const codex = screen.getByRole("option", { name: /Codex.*使用订阅登录/ });
    expect(within(codex).getByText("Codex").parentElement).toHaveClass("flex", "items-center");
    expect(codex.querySelector("[style*='mask']")).toBeInTheDocument();
    fireEvent.click(codex);
    fireEvent.change(screen.getByLabelText("服务名称"), { target: { value: "Office" } });
    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    fireEvent.change(await screen.findByLabelText("回调地址或授权码"), { target: { value: "fixture" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/模型响应正常/);
    expect(api.startProviderAuth).toHaveBeenCalledWith(provider.id, "oauth", true);
    expect(api.respondProviderAuth).toHaveBeenCalledWith("s1", "fixture", "Office");
    expect(api.getInferenceSettings).toHaveBeenCalledWith(id);
    expect(api.selectInferenceModel).toHaveBeenCalledWith(
      expect.objectContaining({ providerId: id }),
      expect.any(AbortSignal),
    );
  });

  it("cancels an unfinished subscription session on back", async () => {
    const api = makeApi();
    renderFlow(api);
    fireEvent.click(await screen.findByText("ChatGPT"));
    fireEvent.click(screen.getByText("使用订阅登录"));
    await screen.findByText("打开授权页");
    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    expect(api.cancelProviderAuth).toHaveBeenCalledWith("s1");
    expect(api.testInference).not.toHaveBeenCalled();
  });

  it.each([
    ["使用订阅登录", "openai-codex", "oauth"],
    ["使用 API Key", "openai", "api_key"],
  ])("connects via %s and tests the recommended model", async (method, id, auth) => {
    const api = makeApi();
    renderFlow(api);
    fireEvent.click(await screen.findByText("ChatGPT"));
    fireEvent.click(screen.getByText(method));
    const input =
      auth === "oauth"
        ? await screen.findByLabelText("回调地址或授权码")
        : screen.getByPlaceholderText("粘贴你的 API Key");
    fireEvent.change(input, { target: { value: "fixture" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/模型响应正常/);
    expect(api.startProviderAuth).toHaveBeenCalledWith(id, auth);
    expect(api.respondProviderAuth).toHaveBeenCalledWith("s1", "fixture");
    expect(api.selectInferenceModel).toHaveBeenCalledWith(
      { providerId: id, modelId: "model-b", reasoning: "medium" },
      expect.any(AbortSignal),
    );
    expect(api.cancelProviderAuth).not.toHaveBeenCalled();
  });

  it("keeps a missing free model pinned and never tests a different one", async () => {
    const api = makeApi({ listInferencePresets: async () => [{ ...preset, id: "zhipu-api" }] });
    renderFlow(api);
    fireEvent.click(await screen.findByText("免费与限量模型"));
    fireEvent.click(screen.getByText("glm-4.7-flash"));
    fireEvent.change(screen.getByPlaceholderText("粘贴你的 API Key"), { target: { value: "fixture" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    await screen.findByText(/此服务未列出指定模型/);
    expect(api.selectInferenceModel).not.toHaveBeenCalled();
    expect(api.testInference).not.toHaveBeenCalled();
  });

  it("requires terms and an explicit OpenCode key", async () => {
    const api = makeApi();
    renderFlow(api);
    fireEvent.click(await screen.findByText("免费与限量模型"));
    fireEvent.click(screen.getByText("OpenCode Zen"));
    expect(screen.getByRole("button", { name: "继续" })).toBeDisabled();
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    expect(screen.getByPlaceholderText("粘贴你的 API Key")).toHaveValue("");
    expect(api.startProviderAuth).not.toHaveBeenCalled();
  });

  it("retests a saved selection without rewriting it and restores its settings on return", async () => {
    const inference = {
      providerId: provider.id,
      modelId: "model-b",
      reasoning: "low",
      contextWindowLimit: 8192,
      compactionThresholdPercent: 80,
    };
    const api = makeApi({
      getInferenceSettings: async () => ({
        ...settings,
        providers: [{ ...provider, connected: true }],
        inference,
      }),
    });
    renderFlow(api);
    await screen.findByText(/模型响应正常/);
    expect(api.selectInferenceModel).not.toHaveBeenCalled();
    pickSelect("模型", /model-a/);
    await screen.findByText(/模型响应正常/);
    pickSelect("模型", /model-b/);
    await waitFor(() => expect(api.testInference).toHaveBeenCalledTimes(3));
    expect(api.selectInferenceModel).toHaveBeenLastCalledWith(inference, expect.any(AbortSignal));
  });

  it("skips the AI step entirely in enterprise spaces", async () => {
    const api = makeApi();
    renderFlow(api, true);
    await screen.findByText("创建第一个机器人");
    expect(screen.queryByText("配置 AI 服务")).not.toBeInTheDocument();
    expect(api.getInferenceSettings).not.toHaveBeenCalled();
    expect(api.listInferencePresets).not.toHaveBeenCalled();
  });

  it("scopes onboardingStorageKey by enterprise instanceId when provided", () => {
    expect(onboardingStorageKey("enterprise:http://hub:8990:ent-1:u-1")).toBe(
      "botseat:onboarding-done:enterprise:http://hub:8990:ent-1:u-1",
    );
    expect(onboardingStorageKey("enterprise:http://hub:8990:ent-1:u-1", "   ")).toBe(
      "botseat:onboarding-done:enterprise:http://hub:8990:ent-1:u-1",
    );
    expect(onboardingStorageKey("enterprise:http://hub:8990:ent-1:u-1", "inst-new-1")).toBe(
      "botseat:onboarding-done:enterprise:http://hub:8990:ent-1:u-1:instance:inst-new-1",
    );
  });
});
