import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { SettingsView } from "../features/settings/SettingsView";
import { TasksSection } from "../features/settings/TasksSection";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { WorkspaceApi } from "../lib/api-client";
import type { TaskConfiguration } from "../lib/types";

describe("Spec 005.3 — Task Executor Profiles & Global Disabled Tools Settings UI", () => {
  it("allows configuring executor profiles, default profile, graphical toggle, and disabled tools in personal space (zh-CN + en-US)", async () => {
    let savedPayload: TaskConfiguration | null = null;
    const api = {
      getTaskSettings: vi.fn(async () => ({
        executorProfiles: [],
        graphicalAvailable: true,
        disabledToolIdentifiers: [],
      })),
      updateTaskSettings: vi.fn(async (cfg: TaskConfiguration) => {
        savedPayload = cfg;
        return cfg;
      }),
      getInferenceSettings: vi.fn(async () => ({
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
      })),
    } as unknown as WorkspaceApi;

    const { rerender } = render(
      <TooltipProvider>
        <TasksSection api={api} locale="zh-CN" isEnterprise={false} />
      </TooltipProvider>,
    );

    await screen.findByTestId("settings-tasks-panel");
    expect(screen.getByTestId("tasks-executor-profiles-section")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /执行器模型档案/ })).toBeInTheDocument();

    // Add a new executor profile
    fireEvent.click(screen.getByTestId("tasks-add-profile-btn"));
    await screen.findByTestId("tasks-profile-editor");

    fireEvent.change(screen.getByLabelText("档案名称"), { target: { value: "quick" } });
    fireEvent.change(screen.getByLabelText("适用场景描述"), {
      target: { value: "快速执行文件与脚本任务" },
    });
    fireEvent.click(screen.getByTestId("tasks-profile-apply-btn"));

    await waitFor(() => {
      expect(screen.getByText("quick")).toBeInTheDocument();
    });

    // Set as default
    fireEvent.click(screen.getByRole("button", { name: "设为默认" }));

    // Disable SHELL via quick toggle + custom tool identifier
    fireEvent.click(screen.getByTestId("tasks-toggle-tool-SHELL"));
    const customInput = screen.getByPlaceholderText(/SHELL/);
    fireEvent.change(customInput, { target: { value: "create_outcome" } });
    fireEvent.click(screen.getByTestId("tasks-add-disabled-tool-btn"));

    // Toggle graphical worker off
    const graphicalSwitch = screen.getByRole("switch", {
      name: "启用浏览器与桌面图形化工作器",
    });
    fireEvent.click(graphicalSwitch);

    // Save
    fireEvent.click(screen.getByTestId("tasks-settings-save-btn"));

    await waitFor(() => {
      expect(savedPayload).not.toBeNull();
    });
    expect(savedPayload).toEqual({
      executorProfiles: [
        {
          name: "quick",
          description: "快速执行文件与脚本任务",
          providerId: "openai",
          modelId: "gpt-5-mini",
          reasoning: "medium",
        },
      ],
      defaultExecutorProfile: "quick",
      graphicalAvailable: false,
      disabledToolIdentifiers: ["SHELL", "CREATE_OUTCOME"],
    });
    expect(screen.getByTestId("tasks-settings-feedback")).toHaveTextContent("任务设置已保存。");

    // Switch locale to en-US and verify English copy renders cleanly
    rerender(
      <TooltipProvider>
        <TasksSection api={api} locale="en-US" isEnterprise={false} />
      </TooltipProvider>,
    );
    expect(screen.getByRole("heading", { name: /Executor Model Profiles/ })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /Globally Disabled Tools/ })).toBeInTheDocument();
  });

  it("hides all executor profile & model selection controls in enterprise space while allowing non-model task settings", async () => {
    const getInferenceSettings = vi.fn();
    let savedPayload: TaskConfiguration | null = null;
    const api = {
      getTaskSettings: vi.fn(async () => ({
        executorProfiles: [],
        graphicalAvailable: true,
        disabledToolIdentifiers: ["BROWSER_CLICK"],
      })),
      updateTaskSettings: vi.fn(async (cfg: TaskConfiguration) => {
        savedPayload = cfg;
        return cfg;
      }),
      getInferenceSettings,
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <TasksSection api={api} locale="en-US" isEnterprise={true} />
      </TooltipProvider>,
    );

    await screen.findByTestId("settings-tasks-panel");
    expect(screen.getByTestId("tasks-enterprise-banner")).toBeInTheDocument();
    expect(screen.queryByTestId("tasks-executor-profiles-section")).not.toBeInTheDocument();
    expect(screen.queryByTestId("tasks-add-profile-btn")).not.toBeInTheDocument();
    expect(getInferenceSettings).not.toHaveBeenCalled();

    // Can still disable a tool and toggle graphical worker in enterprise space
    fireEvent.click(screen.getByTestId("tasks-toggle-tool-SHELL"));
    fireEvent.click(
      screen.getByRole("switch", { name: "Enable browser and desktop graphical workers" }),
    );
    fireEvent.click(screen.getByTestId("tasks-settings-save-btn"));

    await waitFor(() => {
      expect(savedPayload).toEqual({
        executorProfiles: [],
        graphicalAvailable: false,
        disabledToolIdentifiers: ["BROWSER_CLICK", "SHELL"],
      });
    });
  });

  it("mounts the Tasks tab inside SettingsView for both personal and enterprise spaces", async () => {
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

    const tasksTab = await screen.findByTestId("settings-tab-tasks");
    fireEvent.click(tasksTab);
    await screen.findByTestId("settings-tasks-panel");
    expect(screen.queryByTestId("tasks-executor-profiles-section")).not.toBeInTheDocument();
    expect(screen.getByTestId("tasks-enterprise-banner")).toBeInTheDocument();
  });
});
