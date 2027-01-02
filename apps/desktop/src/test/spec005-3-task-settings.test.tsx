import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ExecutorProfilesSection } from "../features/settings/ExecutorProfilesSection";
import { SettingsView } from "../features/settings/SettingsView";
import { ToolsPermissionsSection } from "../features/settings/ToolsPermissionsSection";
import {
  resolveDeepLinkPanel,
  resolveDeepLinkTab,
} from "../features/settings/settingsNavigation";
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
      approvalCustomized: false,
      catalogModeCustomized: false,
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
      approvalCustomized: false,
      catalogModeCustomized: false,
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
    /** Personal spaces open in smart mode; most tests exercise the full "custom" view. */
    view?: "smart" | "custom";
    onPluginToolsChange?: (next: PluginCenterSnapshot) => void;
  } = {},
) {
  const result = render(
    <TooltipProvider>
      <ToolsPermissionsSection
        api={api}
        locale={opts.locale ?? "zh-CN"}
        isEnterprise={opts.isEnterprise ?? false}
        enterprisePaused={opts.enterprisePaused ?? false}
        pluginTools={opts.pluginTools ?? PLUGIN_TOOLS}
        onPluginToolsChange={opts.onPluginToolsChange ?? (() => {})}
      />
    </TooltipProvider>,
  );
  if (!opts.isEnterprise && (opts.view ?? "custom") === "custom") {
    fireEvent.click(
      screen.getByRole("radio", { name: opts.locale === "en-US" ? "Custom" : "自定义" }),
    );
  }
  return result;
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
    // Enterprise hides plugin batch controls but keeps built-in batch controls available
    expect(screen.queryByTestId("tools-batch-plugin")).not.toBeInTheDocument();
    expect(screen.queryByTestId("plugin-group-batch-whatsapp")).not.toBeInTheDocument();
    expect(screen.getByTestId("tools-batch-builtin")).toBeInTheDocument();
  });

  it("batch-updates plugin and built-in permissions based on search results and plugin groups", async () => {
    const notionTools: PluginCenterSnapshot = {
      plugins: [],
      lazyThreshold: 20,
      tools: [
        {
          name: "notion:notion-search",
          pluginKey: "notion",
          toolName: "notion-search",
          pluginName: { zhCn: "Notion 知识库", en: "Notion" },
          source: "MCP",
          description: "Search Notion pages and databases.",
          access: "read",
          risk: "read",
          catalogMode: "auto",
          approval: "allow",
        },
        {
          name: "notion:notion-create-page",
          pluginKey: "notion",
          toolName: "notion-create-page",
          pluginName: { zhCn: "Notion 知识库", en: "Notion" },
          source: "MCP",
          description: "Create a new Notion page.",
          access: "write",
          risk: "write",
          catalogMode: "auto",
          approval: "ask",
        },
        {
          name: "whatsapp:send_text",
          pluginKey: "whatsapp",
          toolName: "send_text",
          pluginName: { zhCn: "WhatsApp", en: "WhatsApp" },
          source: "MCP",
          description: "Send a WhatsApp message.",
          access: "write",
          risk: "write",
          catalogMode: "auto",
          approval: "ask",
        },
      ],
    };

    const updateLazyToolPoliciesBatch = vi.fn(async (toolNames: string[], patch) => ({
      ...notionTools,
      tools: notionTools.tools.map((tool) =>
        toolNames.includes(tool.name)
          ? {
              ...tool,
              approval: patch.approval ?? tool.approval,
              catalogMode: patch.catalogMode ?? tool.catalogMode,
              approvalCustomized: patch.approval ? true : tool.approvalCustomized,
              catalogModeCustomized: patch.catalogMode ? patch.catalogMode !== "auto" : tool.catalogModeCustomized,
            }
          : tool,
      ),
    }));
    const onPluginToolsChange = vi.fn();
    const { api, updates } = taskApi(
      { executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: [] },
      { updateLazyToolPoliciesBatch },
    );

    renderTools(api, { pluginTools: notionTools, onPluginToolsChange });
    await screen.findByTestId("settings-tools-panel");

    // 1. Search by Chinese plugin display name ("知识库") and batch-allow all matching Notion tools
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "知识库" } });
    const batchBar = screen.getByTestId("tools-batch-bar");
    expect(within(batchBar).getByText("批量修改搜索结果")).toBeInTheDocument();
    expect(within(batchBar).queryByTestId("tools-batch-builtin")).not.toBeInTheDocument();
    const pluginBatch = within(batchBar).getByTestId("tools-batch-plugin");
    expect(pluginBatch).toHaveTextContent("插件工具（2 个）");

    fireEvent.click(within(pluginBatch).getByRole("radio", { name: "允许" }));
    await waitFor(() =>
      expect(updateLazyToolPoliciesBatch).toHaveBeenCalledWith(
        ["notion:notion-search", "notion:notion-create-page"],
        { approval: "allow" },
      ),
    );
    await waitFor(() => expect(onPluginToolsChange).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("tools-plugin-feedback")).toHaveTextContent("已批量更新 2 个插件工具");

    // 2. Narrow search within Notion ("create") -> group batch updates only matched subset
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "create" } });
    const notionGroup = screen.getByTestId("plugin-group-notion");
    expect(within(notionGroup).getByText("匹配 1 / 2 个工具")).toBeInTheDocument();
    fireEvent.click(
      within(screen.getByTestId("plugin-group-batch-notion")).getByRole("radio", { name: "禁止" }),
    );
    await waitFor(() =>
      expect(updateLazyToolPoliciesBatch).toHaveBeenLastCalledWith(
        ["notion:notion-create-page"],
        { approval: "block" },
      ),
    );

    // 3. Search built-in abilities ("browser_click") and batch-disable / batch-allow only matched results
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "browser_click" } });
    expect(screen.queryByTestId("tools-batch-plugin")).not.toBeInTheDocument();
    const builtinBatch = screen.getByTestId("tools-batch-builtin");
    expect(builtinBatch).toHaveTextContent("内置能力（1 项，已允许 1）");

    fireEvent.click(screen.getByTestId("tools-batch-builtin-block"));
    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0].disabledToolIdentifiers).toEqual(["BROWSER_CLICK"]);

    fireEvent.click(screen.getByTestId("tools-batch-builtin-allow"));
    await waitFor(() => expect(updates).toHaveLength(2));
    expect(updates[1].disabledToolIdentifiers).toEqual([]);

    // 4. Canonical built-in ID search ("OPENAI_COMPUTER_USE") matches Computer
    fireEvent.change(screen.getByTestId("tools-perm-search"), {
      target: { value: "OPENAI_COMPUTER_USE" },
    });
    expect(screen.getByTestId("builtin-tool-Computer")).toBeInTheDocument();

    // 5. Batch loading mode when "Show loading mode" is toggled on + cross-locale search ("Notion" in zh-CN)
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "Notion" } });
    fireEvent.click(screen.getByRole("switch", { name: "显示加载方式" }));
    const modeBatch = screen.getByTestId("tools-batch-plugin");
    fireEvent.click(within(modeBatch).getByRole("radio", { name: "按需" }));
    await waitFor(() =>
      expect(updateLazyToolPoliciesBatch).toHaveBeenLastCalledWith(
        ["notion:notion-search", "notion:notion-create-page"],
        { catalogMode: "lazy" },
      ),
    );

    // 6. Clearing search and clicking "Disable all" built-in abilities submits >100 items cleanly
    fireEvent.change(screen.getByTestId("tools-perm-search"), { target: { value: "" } });
    fireEvent.click(screen.getByTestId("tools-batch-builtin-block"));
    await waitFor(() => expect(updates).toHaveLength(3));
    expect(updates[2].disabledToolIdentifiers?.length).toBeGreaterThan(100);
  });
});

describe("Spec 005.4 — smart mode (personal spaces)", () => {
  it("opens in smart mode with a plain summary when nothing is customized", async () => {
    const { api } = taskApi({ executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: [] });
    renderTools(api, { view: "smart" });
    const summary = await screen.findByTestId("tools-smart-summary");
    expect(screen.getByRole("radio", { name: "智能（推荐）" })).toBeChecked();
    expect(within(summary).getByText(/全部 \d+ 项内置能力都可以使用/)).toBeInTheDocument();
    expect(
      within(summary).getByText("已连接插件的 2 个工具中，1 个可直接使用，1 个使用前会先征求你同意。"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("tools-perm-search")).not.toBeInTheDocument();
    expect(screen.queryByTestId("builtin-group-files")).not.toBeInTheDocument();
    expect(screen.queryByTestId("plugin-group-whatsapp")).not.toBeInTheDocument();

    // Switching to custom with nothing to clear is immediate and back again needs no dialog.
    fireEvent.click(screen.getByRole("radio", { name: "自定义" }));
    expect(await screen.findByTestId("builtin-group-files")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "智能（推荐）" }));
    expect(screen.queryByTestId("tools-smart-confirm")).not.toBeInTheDocument();
    expect(screen.getByTestId("tools-smart-summary")).toBeInTheDocument();
  });

  it("summarizes plugin tools that all run right away without a zero count", async () => {
    const { api } = taskApi({ executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: [] });
    const readOnly: PluginCenterSnapshot = {
      ...PLUGIN_TOOLS,
      tools: PLUGIN_TOOLS.tools.filter((tool) => tool.approval === "allow"),
    };
    renderTools(api, { view: "smart", pluginTools: readOnly, locale: "en-US" });
    expect(
      await screen.findByText("Every tool from your connected plugins (1) runs right away."),
    ).toBeInTheDocument();
  });

  it("opens in custom mode when settings are customized and restores defaults on confirm", async () => {
    const customized: PluginCenterSnapshot = {
      ...PLUGIN_TOOLS,
      tools: PLUGIN_TOOLS.tools.map((tool) =>
        tool.pluginKey === "whatsapp" ? { ...tool, approval: "block", approvalCustomized: true } : tool,
      ),
    };
    const resetToolPolicies = vi.fn(async () => PLUGIN_TOOLS);
    const onPluginToolsChange = vi.fn();
    const { api, updates } = taskApi(
      {
        executorProfiles: [QUICK_PROFILE],
        defaultExecutorProfile: "quick",
        graphicalAvailable: true,
        disabledToolIdentifiers: ["SHELL"],
      },
      { resetToolPolicies },
    );
    renderTools(api, { view: "smart", pluginTools: customized, onPluginToolsChange });
    await waitFor(() => expect(screen.getByRole("radio", { name: "自定义" })).toBeChecked());
    expect(screen.getByTestId("builtin-group-files")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: "智能（推荐）" }));
    expect(
      await screen.findByText(
        "你在自定义模式下的调整会被清除：1 项内置能力设置和 1 个插件工具设置将恢复为默认。",
      ),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("tools-smart-confirm"));

    await waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0]).toEqual({
      executorProfiles: [QUICK_PROFILE],
      defaultExecutorProfile: "quick",
      graphicalAvailable: true,
      disabledToolIdentifiers: [],
    });
    await waitFor(() => expect(resetToolPolicies).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(onPluginToolsChange).toHaveBeenCalledWith(PLUGIN_TOOLS));
  });

  it("waits for settings before offering smart mode", async () => {
    let resolve: (cfg: TaskConfiguration) => void = () => {};
    const getTaskSettings = vi.fn(
      () =>
        new Promise<TaskConfiguration>((r) => {
          resolve = r;
        }),
    );
    const api = { getTaskSettings, updateTaskSettings: vi.fn() } as unknown as WorkspaceApi;
    renderTools(api, { view: "smart" });
    expect(screen.getByTestId("tools-perm-loading")).toHaveTextContent("正在读取当前设置…");
    expect(screen.queryByTestId("tools-smart-summary")).not.toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "智能（推荐）" })).toBeDisabled();
    resolve({ executorProfiles: [], graphicalAvailable: false, disabledToolIdentifiers: [] });
    // A customized setting resolves to the custom view, never to an untrue smart summary.
    await waitFor(() => expect(screen.getByRole("radio", { name: "自定义" })).toBeChecked());
    expect(screen.queryByTestId("tools-smart-summary")).not.toBeInTheDocument();
  });

  it("stays on custom and shows the error when restoring defaults fails", async () => {
    const api = {
      getTaskSettings: vi.fn(async () => ({
        executorProfiles: [],
        graphicalAvailable: true,
        disabledToolIdentifiers: ["SHELL"],
      })),
      updateTaskSettings: vi.fn(async () => {
        throw new Error("boom");
      }),
    } as unknown as WorkspaceApi;
    renderTools(api, { view: "smart", pluginTools: { plugins: [], lazyThreshold: 20, tools: [] } });
    await waitFor(() => expect(screen.getByRole("radio", { name: "自定义" })).toBeChecked());
    fireEvent.click(screen.getByRole("radio", { name: "智能（推荐）" }));
    expect(
      await screen.findByText("你在自定义模式下的调整会被清除：1 项内置能力设置将恢复为默认。"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("tools-smart-confirm"));
    await waitFor(() =>
      expect(screen.getByTestId("tools-perm-feedback")).toHaveTextContent("保存失败，已恢复原设置: boom"),
    );
    expect(screen.getByRole("radio", { name: "自定义" })).toBeChecked();
    expect(screen.queryByTestId("tools-smart-summary")).not.toBeInTheDocument();
  });

  it("keeps the full view without a mode switch in enterprise spaces", async () => {
    const { api } = taskApi({ executorProfiles: [], graphicalAvailable: true, disabledToolIdentifiers: [] });
    renderTools(api, { isEnterprise: true });
    expect(await screen.findByTestId("builtin-group-files")).toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "智能（推荐）" })).not.toBeInTheDocument();
  });
});

describe("Spec 005.4 — settings navigation", () => {
  it("drops the Tasks tab, merges Tool Management in personal space, and hides tools/server/cloud-computers in enterprise space", async () => {
    expect(resolveDeepLinkTab("tasks")).toBe("tools");
    expect(resolveDeepLinkTab("providers")).toBe("tools");
    expect(resolveDeepLinkPanel("tasks")).toBe("permissions");
    expect(resolveDeepLinkPanel("providers")).toBe("providers");

    const personalApi = new DemoWorkspaceApi("personal");
    const { unmount } = render(
      <TooltipProvider>
        <SettingsView
          api={personalApi}
          locale="zh-CN"
          appearance="system"
          accent="blue"
          glassDisabled={false}
          glassBackend="css-fallback"
          isEnterprise={false}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="http://127.0.0.1:8787"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );
    const toolsTab = await screen.findByTestId("settings-tab-tools");
    expect(toolsTab).toHaveTextContent("工具管理");
    expect(screen.queryByTestId("settings-tab-tasks")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-providers")).not.toBeInTheDocument();
    fireEvent.click(toolsTab);
    const subTabs = await screen.findByTestId("settings-tools-tabs");
    await screen.findByTestId("settings-providers-panel");
    fireEvent.click(within(subTabs).getByRole("radio", { name: "工具与权限" }));
    await screen.findByTestId("settings-tools-panel");
    expect(screen.queryByTestId("helper-models-section")).not.toBeInTheDocument();
    unmount();

    const enterpriseApi = new DemoWorkspaceApi("enterprise");
    render(
      <TooltipProvider>
        <SettingsView
          api={enterpriseApi}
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
    await screen.findByTestId("settings-tab-usage");
    expect(screen.queryByTestId("settings-tab-tools")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-server")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-cloud-computers")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-tasks")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-providers")).not.toBeInTheDocument();
  });
});
