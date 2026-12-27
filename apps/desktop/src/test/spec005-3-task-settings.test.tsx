import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ExecutorProfilesSection } from "../features/settings/ExecutorProfilesSection";
import { SettingsView } from "../features/settings/SettingsView";
import { ToolsPermissionsSection } from "../features/settings/ToolsPermissionsSection";
import { resolveDeepLinkTab } from "../features/settings/settingsNavigation";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { WorkspaceApi } from "../lib/api-client";
import type { PluginCenterSnapshot, TaskConfiguration } from "../lib/types";

/**
 * Spec 005.3 task settings, as reorganized by Spec 005.4:
 * executor profiles live on the Model page ("Background helper models"), while the
 * graphical switch and disabled tools live on the merged "Tools & Permissions" page.
 */

const QUICK_PROFILE = {
  name: "quick",
  description: "快速执行文件与脚本任务",
  providerId: "openai",
  modelId: "gpt-5-mini",
  reasoning: "medium" as const,
};

function taskApi(initial: TaskConfiguration, extra: Record<string, unknown> = {}) {
  let stored: TaskConfiguration = initial;
  const updates: TaskConfiguration[] = [];
  const api = {
    getTaskSettings: vi.fn(async () => stored),
    updateTaskSettings: vi.fn(async (cfg: TaskConfiguration) => {
      updates.push(cfg);
      stored = cfg;
      return cfg;
    }),
    ...extra,
  } as unknown as WorkspaceApi;
  return { api, updates };
}

const inferenceSettings = vi.fn(async () => ({
  inference: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
  providers: [
    {
      id: "openai",
      displayName: "OpenAI",
      apiFormat: "openai-responses",
      baseUrl: "https://api.openai.com/v1",
      icon: "openai",
      authKind: "api_key",
      isCustom: false,
      connected: true,
      enabled: true,
    },
  ],
  models: [
    { id: "gpt-5-mini", name: "GPT-5 Mini" },
    { id: "gpt-5", name: "GPT-5" },
  ],
  modelProviderId: "openai",
}));

const PLUGIN_TOOLS: PluginCenterSnapshot = {
  plugins: [],
  lazyThreshold: 20,
  tools: [
    {
      name: "whatsapp:send_text",
      source: "MCP",
      access: "write",
      catalogMode: "auto",
      approval: "ask",
      pluginKey: "whatsapp",
      toolName: "send_text",
      pluginName: { en: "WhatsApp", zhCn: "WhatsApp" },
      title: { en: "Send text", zhCn: "发送文字消息" },
      summary: { en: "Send a text message.", zhCn: "以该 WhatsApp 账号发送文字消息。" },
      description: "Send text as this WhatsApp account.",
      risk: "write",
    },
    {
      name: "acme:list_open_issues",
      source: "OpenAPI",
      access: "read",
      catalogMode: "auto",
      approval: "allow",
      pluginKey: "acme",
      toolName: "list_open_issues",
      pluginName: null,
      title: null,
      summary: null,
      description: "Lists open issues. Supports paging.",
      risk: "read",
    },
  ],
};

function renderTools(
  api: WorkspaceApi,
  opts: {
    locale?: "zh-CN" | "en-US";
    isEnterprise?: boolean;
    enterprisePaused?: boolean;
    pluginTools?: PluginCenterSnapshot;
  } = {},
) {
  return render(
    <TooltipProvider>
      <ToolsPermissionsSection
        api={api}
        locale={opts.locale ?? "zh-CN"}
        isEnterprise={opts.isEnterprise ?? false}
        enterprisePaused={opts.enterprisePaused ?? false}
        pluginTools={opts.pluginTools ?? PLUGIN_TOOLS}
        onPluginToolsChange={() => {}}
      />
    </TooltipProvider>,
  );
}

describe("Spec 005.3 / 005.4 — Background helper models (Model page)", () => {
  it("adds a profile, sets it as default and keeps stored tool switches on save", async () => {
    const { api, updates } = taskApi(
      { executorProfiles: [], graphicalAvailable: false, disabledToolIdentifiers: ["SHELL"] },
      { getInferenceSettings: inferenceSettings },
    );
    const { rerender } = render(
      <TooltipProvider>
        <ExecutorProfilesSection api={api} locale="zh-CN" />
      </TooltipProvider>,
    );

    await screen.findByTestId("helper-models-section");
    expect(screen.getByRole("heading", { name: "后台帮手模型" })).toBeInTheDocument();
    expect(screen.getByText("还没有预设，帮手会使用与主机器人相同的模型。")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("helper-add-btn"));
    await screen.findByTestId("helper-profile-editor");
    fireEvent.change(screen.getByLabelText("预设名称"), { target: { value: "quick" } });
    fireEvent.change(screen.getByLabelText("什么时候用"), {
      target: { value: QUICK_PROFILE.description },
    });
    await waitFor(() => expect(inferenceSettings).toHaveBeenCalled());
    fireEvent.click(screen.getByTestId("helper-apply-btn"));
    await screen.findByText("quick");
    expect(screen.getByText("gpt-5-mini · 中")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "设为默认" }));
    fireEvent.click(screen.getByTestId("helper-save-btn"));

    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0]).toEqual({
      executorProfiles: [QUICK_PROFILE],
      defaultExecutorProfile: "quick",
      graphicalAvailable: false,
      disabledToolIdentifiers: ["SHELL"],
    });
    expect(screen.getByTestId("helper-feedback")).toHaveTextContent("已保存，从下一条消息开始生效。");

    rerender(
      <TooltipProvider>
        <ExecutorProfilesSection api={api} locale="en-US" />
      </TooltipProvider>,
    );
    expect(screen.getByRole("heading", { name: "Background helper models" })).toBeInTheDocument();
  });

  it("only offers reasoning levels the chosen model supports", async () => {
    const noReasoningSettings = vi.fn(async () => {
      const base = await inferenceSettings();
      return { ...base, models: [{ id: "gpt-5-mini", name: "GPT-5 Mini", reasoningLevels: [] }] };
    });
    const { api, updates } = taskApi(
      { executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: [] },
      { getInferenceSettings: noReasoningSettings },
    );
    render(
      <TooltipProvider>
        <ExecutorProfilesSection api={api} locale="zh-CN" />
      </TooltipProvider>,
    );
    fireEvent.click(await screen.findByTestId("helper-add-btn"));
    fireEvent.change(screen.getByLabelText("预设名称"), { target: { value: "quick" } });
    fireEvent.change(screen.getByLabelText("什么时候用"), { target: { value: "简单任务" } });
    await waitFor(() => expect(noReasoningSettings).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByTestId("helper-profile-editor")).toHaveTextContent("关闭"));
    fireEvent.click(screen.getByTestId("helper-apply-btn"));
    await screen.findByText("gpt-5-mini · 关闭");
    fireEvent.click(screen.getByTestId("helper-save-btn"));
    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0].executorProfiles?.[0].reasoning).toBe("off");
  });

  it("validates preset names before applying", async () => {
    const { api } = taskApi(
      { executorProfiles: [] },
      { getInferenceSettings: inferenceSettings },
    );
    render(
      <TooltipProvider>
        <ExecutorProfilesSection api={api} locale="en-US" />
      </TooltipProvider>,
    );
    fireEvent.click(await screen.findByTestId("helper-add-btn"));
    fireEvent.change(screen.getByLabelText("Preset name"), { target: { value: "Bad Name" } });
    fireEvent.click(screen.getByTestId("helper-apply-btn"));
    expect(screen.getByText(/Preset names must start with a lowercase letter/)).toBeInTheDocument();
  });
});

describe("Spec 005.4 — Tools & Permissions page", () => {
  it("saves built-in switches immediately and keeps stored executor profiles", async () => {
    const { api, updates } = taskApi({
      executorProfiles: [QUICK_PROFILE],
      defaultExecutorProfile: "quick",
      graphicalAvailable: true,
      disabledToolIdentifiers: [],
    });
    renderTools(api);

    await screen.findByTestId("settings-tools-panel");
    expect(screen.getByRole("heading", { name: "内置能力" })).toBeInTheDocument();
    const files = screen.getByTestId("builtin-group-files");
    expect(within(files).getByText("文件与命令")).toBeInTheDocument();
    await waitFor(() =>
      expect(within(files).getByRole("switch", { name: "允许「文件与命令」全部能力" })).toBeEnabled(),
    );

    // Expand the group and block "Run commands" (Shell)
    fireEvent.click(within(files).getByRole("button", { expanded: false }));
    const shellRow = screen.getByTestId("builtin-tool-Shell");
    expect(within(shellRow).getByText("运行终端命令")).toBeInTheDocument();
    expect(within(shellRow).getByText("Run commands")).toBeInTheDocument();
    fireEvent.click(within(shellRow).getByRole("switch", { name: "允许「运行终端命令」" }));

    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0]).toEqual({
      executorProfiles: [QUICK_PROFILE],
      defaultExecutorProfile: "quick",
      graphicalAvailable: true,
      disabledToolIdentifiers: ["SHELL"],
    });
    await waitFor(() =>
      expect(screen.getByTestId("tools-perm-feedback")).toHaveTextContent(
        "已保存，从下一条消息开始生效。",
      ),
    );
    expect(within(shellRow).getByRole("switch", { name: "允许「运行终端命令」" })).not.toBeChecked();

    // Graphical switch
    fireEvent.click(screen.getByRole("switch", { name: "允许操作浏览器和电脑界面" }));
    await waitFor(() => expect(updates).toHaveLength(2));
    expect(updates[1].graphicalAvailable).toBe(false);
    expect(updates[1].executorProfiles).toEqual([QUICK_PROFILE]);

    // Advanced block-by-ID
    fireEvent.click(screen.getByTestId("tools-advanced-toggle"));
    fireEvent.change(screen.getByLabelText("按工具标识禁止"), { target: { value: "send_text" } });
    fireEvent.click(screen.getByTestId("tools-advanced-add"));
    await waitFor(() => expect(updates).toHaveLength(3));
    expect(updates[2].disabledToolIdentifiers).toEqual(["SHELL", "SEND_TEXT"]);
    expect(within(screen.getByTestId("tools-advanced-blocked")).getByText("SEND_TEXT")).toBeInTheDocument();
  });

  it("rolls back a switch when saving fails", async () => {
    const api = {
      getTaskSettings: vi.fn(async () => ({
        executorProfiles: [],
        graphicalAvailable: true,
        disabledToolIdentifiers: [],
      })),
      updateTaskSettings: vi.fn(async () => {
        throw new Error("boom");
      }),
    } as unknown as WorkspaceApi;
    renderTools(api, { locale: "en-US" });
    const sw = await screen.findByRole("switch", { name: "Allow browser and desktop control" });
    await waitFor(() => expect(sw).toBeEnabled());
    fireEvent.click(sw);
    await waitFor(() =>
      expect(screen.getByTestId("tools-perm-feedback")).toHaveTextContent(
        "Couldn't save, so the previous setting was restored: boom",
      ),
    );
    expect(sw).toBeChecked();
  });

  it("keeps a failure visible when a later queued save is skipped", async () => {
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const api = {
      getTaskSettings: vi.fn(async () => ({
        executorProfiles: [],
        graphicalAvailable: true,
        disabledToolIdentifiers: [],
      })),
      updateTaskSettings: vi.fn(async () => {
        await gate;
        throw new Error("boom");
      }),
    } as unknown as WorkspaceApi;
    renderTools(api, { locale: "en-US" });
    const sw = await screen.findByRole("switch", { name: "Allow browser and desktop control" });
    await waitFor(() => expect(sw).toBeEnabled());
    fireEvent.click(sw);
    fireEvent.click(within(screen.getByTestId("builtin-group-web")).getByRole("switch"));
    release();
    await waitFor(() =>
      expect(screen.getByTestId("tools-perm-feedback")).toHaveTextContent(
        "Couldn't save, so the previous setting was restored: boom",
      ),
    );
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByTestId("tools-perm-feedback")).not.toHaveTextContent("Saved");
    expect(sw).toBeChecked();
    expect(within(screen.getByTestId("builtin-group-web")).getByRole("switch")).toBeChecked();
  });

  it("blocks a whole group, unblocks an advanced ID and locks switches while paused", async () => {
    const { api, updates } = taskApi({
      executorProfiles: [],
      graphicalAvailable: true,
      disabledToolIdentifiers: ["CUSTOM_TOOL"],
    });
    const view = renderTools(api);
    const web = await screen.findByTestId("builtin-group-web");
    const groupSwitch = within(web).getByRole("switch", { name: "允许「网络」全部能力" });
    await waitFor(() => expect(groupSwitch).toBeEnabled());
    fireEvent.click(groupSwitch);
    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0].disabledToolIdentifiers).toEqual(["CUSTOM_TOOL", "WEBSEARCH", "WEBFETCH"]);

    fireEvent.click(screen.getByTestId("tools-advanced-toggle"));
    await waitFor(() => expect(screen.getByRole("button", { name: "取消禁止 CUSTOM_TOOL" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "取消禁止 CUSTOM_TOOL" }));
    await waitFor(() => expect(updates).toHaveLength(2));
    expect(updates[1].disabledToolIdentifiers).toEqual(["WEBSEARCH", "WEBFETCH"]);

    view.unmount();
    renderTools(api, { enterprisePaused: true });
    const paused = await screen.findByRole("switch", { name: "允许操作浏览器和电脑界面" });
    await waitFor(() => expect(api.getTaskSettings).toHaveBeenCalledTimes(4));
    expect(paused).toBeDisabled();
    expect(within(screen.getByTestId("builtin-group-web")).getByRole("switch")).toBeDisabled();
  });

  it("explains a load failure and lets the user retry", async () => {
    const getTaskSettings = vi
      .fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue({ executorProfiles: [], graphicalAvailable: false, disabledToolIdentifiers: [] });
    const api = { getTaskSettings, updateTaskSettings: vi.fn() } as unknown as WorkspaceApi;
    renderTools(api, { locale: "en-US" });
    expect(
      await screen.findByText("Couldn't load your current settings, so the switches are unavailable"),
    ).toBeInTheDocument();
    expect(screen.getByText("offline")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("tools-perm-retry"));
    const sw = await screen.findByRole("switch", { name: "Allow browser and desktop control" });
    await waitFor(() => expect(sw).toBeEnabled());
    expect(sw).not.toBeChecked();
    expect(screen.queryByTestId("tools-perm-retry")).not.toBeInTheDocument();
  });

  it("filters abilities by Chinese, English or tool name", async () => {
    const { api } = taskApi({ executorProfiles: [] });
    renderTools(api);
    await screen.findByTestId("settings-tools-panel");
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "联网" } });
    expect(screen.getByTestId("builtin-tool-WebSearch")).toBeInTheDocument();
    expect(screen.queryByTestId("builtin-group-files")).not.toBeInTheDocument();
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "browser_click" } });
    expect(screen.getByTestId("builtin-tool-browser_click")).toBeInTheDocument();
    // No plugin tool matches, so the plugin section says so instead of going blank.
    expect(screen.queryByTestId("plugin-group-whatsapp")).not.toBeInTheDocument();
    expect(screen.getByText("没有匹配的能力。")).toBeInTheDocument();
  });

  it("shows plugin tools with bilingual names and localized approval choices", async () => {
    const updateLazyToolPolicy = vi.fn(async () => PLUGIN_TOOLS);
    const { api } = taskApi({ executorProfiles: [] }, { updateLazyToolPolicy });
    renderTools(api);
    await screen.findByTestId("settings-tools-panel");

    fireEvent.click(within(screen.getByTestId("plugin-group-whatsapp")).getByRole("button"));
    const row = screen.getByTestId("plugin-tool-whatsapp:send_text");
    expect(within(row).getByText("发送文字消息")).toBeInTheDocument();
    expect(within(row).getByText("Send text")).toBeInTheDocument();
    expect(within(row).getByText("会修改")).toBeInTheDocument();
    expect(within(row).getByText("以该 WhatsApp 账号发送文字消息。")).toBeInTheDocument();
    fireEvent.click(within(row).getByRole("radio", { name: "禁止" }));
    await waitFor(() =>
      expect(updateLazyToolPolicy).toHaveBeenCalledWith("whatsapp:send_text", { approval: "block" }),
    );

    // Third-party tool falls back to a humanized name and its own first sentence.
    fireEvent.click(within(screen.getByTestId("plugin-group-acme")).getByRole("button"));
    const fallback = screen.getByTestId("plugin-tool-acme:list_open_issues");
    expect(within(fallback).getByText("List open issues")).toBeInTheDocument();
    expect(within(fallback).getByText("Lists open issues.")).toBeInTheDocument();

    // Loading mode is hidden until requested.
    expect(within(row).queryByRole("radio", { name: "常驻" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch", { name: "显示加载方式" }));
    expect(within(row).getByRole("radio", { name: "常驻" })).toBeInTheDocument();
  });

  it("shows an empty state when no plugin tools are connected", async () => {
    const { api } = taskApi({ executorProfiles: [] });
    renderTools(api, { locale: "en-US", pluginTools: { plugins: [], lazyThreshold: 20, tools: [] } });
    expect(
      await screen.findByText("No plugin tools yet. Tools from connected plugins will appear here."),
    ).toBeInTheDocument();
  });

  it("never sends model fields in enterprise spaces and keeps plugin approvals read-only", async () => {
    const getInferenceSettings = vi.fn();
    const { api, updates } = taskApi(
      { executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: ["BROWSER_CLICK"] },
      { getInferenceSettings },
    );
    renderTools(api, { locale: "en-US", isEnterprise: true });
    const sw = await screen.findByRole("switch", { name: "Allow browser and desktop control" });
    await waitFor(() => expect(sw).toBeEnabled());
    expect(screen.getByTestId("builtin-group-enterprise")).toBeInTheDocument();
    fireEvent.click(sw);
    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0]).toEqual({
      executorProfiles: [],
      graphicalAvailable: false,
      disabledToolIdentifiers: ["BROWSER_CLICK"],
    });
    expect(getInferenceSettings).not.toHaveBeenCalled();

    fireEvent.click(within(screen.getByTestId("plugin-group-whatsapp")).getByRole("button"));
    const row = screen.getByTestId("plugin-tool-whatsapp:send_text");
    expect(within(row).queryByRole("radio")).not.toBeInTheDocument();
    expect(within(row).getByText("Ask")).toBeInTheDocument();
  });
});

describe("Spec 005.4 — settings navigation", () => {
  it("drops the Tasks tab, renames Tools and redirects the tasks deep link", async () => {
    expect(resolveDeepLinkTab("tasks")).toBe("tools");
    const api = new DemoWorkspaceApi("enterprise");
    render(
      <TooltipProvider>
        <SettingsView
          api={api}
          locale="zh-CN"
          appearance="system"
          accent="blue"
          glassDisabled={false}
          glassBackend="css-fallback"
          isEnterprise={true}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="https://hub.example.com"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );
    const toolsTab = await screen.findByTestId("settings-tab-tools");
    expect(toolsTab).toHaveTextContent("工具与权限");
    expect(screen.queryByTestId("settings-tab-tasks")).not.toBeInTheDocument();
    fireEvent.click(toolsTab);
    await screen.findByTestId("settings-tools-panel");
    expect(screen.queryByTestId("helper-models-section")).not.toBeInTheDocument();
  });
});
