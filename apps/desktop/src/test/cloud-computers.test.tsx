import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CloudComputersSection } from "../features/settings/CloudComputersSection";
import { BotSeatApiError, type WorkspaceApi } from "../lib/api-client";
import type { ExecutionEnvironmentView } from "../lib/types";

function makeComputer(overrides: Partial<ExecutionEnvironmentView> = {}): ExecutionEnvironmentView {
  return {
    id: "comp-default",
    name: "BotSeat Computer",
    status: "ready",
    lifecycleState: "ready",
    endpointUrl: "http://10.255.0.45:28790",
    browserProfileMode: "shared",
    isDefault: true,
    boundBotCount: 0,
    capabilities: { osName: "Debian GNU/Linux 12", arch: "x86_64" },
    ...overrides,
  };
}

function openCardMenu(name: string) {
  const trigger = screen.getByRole("button", { name });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.keyDown(trigger, { key: "Enter" });
}

describe("CloudComputersSection removal flow", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("exposes remove option on default cloud computer and removes it after confirmation", async () => {
    let computers: ExecutionEnvironmentView[] = [makeComputer()];
    const deleteExecutionEnvironment = vi.fn().mockImplementation(async (id: string) => {
      computers = computers.filter((c) => c.id !== id);
    });
    const listExecutionEnvironments = vi.fn().mockImplementation(async () => ({ computers }));
    const getExecutionEnvironmentsTelemetry = vi.fn().mockResolvedValue({ items: [] });

    const api = {
      listExecutionEnvironments,
      getExecutionEnvironmentsTelemetry,
      deleteExecutionEnvironment,
    } as unknown as WorkspaceApi;

    render(
      <CloudComputersSection
        api={api}
        locale="zh-CN"
        isEnterprise={false}
        isHostedWeb={true}
        settings={null}
      />,
    );

    await screen.findByText("BotSeat Computer");

    openCardMenu("BotSeat Computer");
    const removeItem = await screen.findByRole("menuitem", { name: "移除云电脑" });
    fireEvent.click(removeItem);

    expect(await screen.findByText(/确定要移除云电脑「BotSeat Computer」吗/)).toBeInTheDocument();
    expect(deleteExecutionEnvironment).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "移除" }));

    await waitFor(() => {
      expect(deleteExecutionEnvironment).toHaveBeenCalledWith("comp-default", {
        reassignToDefault: false,
      });
    });
    expect(await screen.findByText("已移除云电脑。")).toBeInTheDocument();
    expect(await screen.findByText("暂无可用云电脑，请先添加一台云电脑。")).toBeInTheDocument();
  });

  it("warns about default failover when removing default computer with fallback and handles conflict rebind", async () => {
    let computers: ExecutionEnvironmentView[] = [
      makeComputer({ id: "comp-1", name: "Primary Cloud", isDefault: true, boundBotCount: 1 }),
      makeComputer({
        id: "comp-2",
        name: "Secondary Cloud",
        endpointUrl: "http://10.255.0.46:28790",
        isDefault: false,
        boundBotCount: 0,
      }),
    ];

    const deleteExecutionEnvironment = vi
      .fn()
      .mockImplementationOnce(async () => {
        throw new BotSeatApiError({
          status: 409,
          code: "computer_in_use",
          message: "Cloud computer is still bound to active bots",
          details: {
            computerId: "comp-1",
            boundBots: [{ id: "bot-1", name: "Ops Bot" }],
            fallbackDefaultComputer: { id: "comp-2", name: "Secondary Cloud" },
          },
        });
      })
      .mockImplementationOnce(async (id: string) => {
        computers = computers
          .filter((c) => c.id !== id)
          .map((c) => ({ ...c, isDefault: true }));
      });

    const api = {
      listExecutionEnvironments: vi.fn().mockImplementation(async () => ({ computers })),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      deleteExecutionEnvironment,
    } as unknown as WorkspaceApi;

    render(
      <CloudComputersSection
        api={api}
        locale="zh-CN"
        isEnterprise={false}
        isHostedWeb={true}
        settings={null}
      />,
    );

    await screen.findByText("Primary Cloud");

    openCardMenu("Primary Cloud");
    fireEvent.click(await screen.findByRole("menuitem", { name: "移除云电脑" }));

    expect(
      await screen.findByText(/确定要移除默认云电脑「Primary Cloud」吗？移除后系统将自动把其他云电脑设为默认/),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "移除" }));

    expect(await screen.findByText("该云电脑仍绑定有机器人")).toBeInTheDocument();
    expect(screen.getByText("Ops Bot")).toBeInTheDocument();
    const rebindBtn = screen.getByRole("button", { name: "切回默认并移除" });
    fireEvent.click(rebindBtn);

    await waitFor(() => {
      expect(deleteExecutionEnvironment).toHaveBeenNthCalledWith(2, "comp-1", {
        reassignToDefault: true,
      });
    });
    expect(await screen.findByText("已移除云电脑。")).toBeInTheDocument();
    expect(screen.queryByText("Primary Cloud")).not.toBeInTheDocument();
    expect(screen.getByText("Secondary Cloud")).toBeInTheDocument();
  });

  it("shows unbind wording when removing the last cloud computer with bound bots", async () => {
    let computers: ExecutionEnvironmentView[] = [
      makeComputer({ id: "comp-only", name: "Solo Cloud", isDefault: true, boundBotCount: 1 }),
    ];

    const deleteExecutionEnvironment = vi
      .fn()
      .mockImplementationOnce(async () => {
        throw new BotSeatApiError({
          status: 409,
          code: "computer_in_use",
          message: "Cloud computer is still bound to active bots",
          details: {
            computerId: "comp-only",
            boundBots: [{ id: "bot-9", name: "Solo Bot" }],
            fallbackDefaultComputer: null,
          },
        });
      })
      .mockImplementationOnce(async () => {
        computers = [];
      });

    const api = {
      listExecutionEnvironments: vi.fn().mockImplementation(async () => ({ computers })),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      deleteExecutionEnvironment,
    } as unknown as WorkspaceApi;

    render(
      <CloudComputersSection
        api={api}
        locale="zh-CN"
        isEnterprise={false}
        isHostedWeb={true}
        settings={null}
      />,
    );

    await screen.findByText("Solo Cloud");
    openCardMenu("Solo Cloud");
    fireEvent.click(await screen.findByRole("menuitem", { name: "移除云电脑" }));
    fireEvent.click(screen.getByRole("button", { name: "移除" }));

    expect(await screen.findByText(/确认移除后，这些机器人将解除云电脑绑定/)).toBeInTheDocument();
    expect(screen.getByText("Solo Bot")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "解绑并移除" }));

    await waitFor(() => {
      expect(deleteExecutionEnvironment).toHaveBeenNthCalledWith(2, "comp-only", {
        reassignToDefault: true,
      });
    });
    expect(await screen.findByText("已移除云电脑。")).toBeInTheDocument();
  });

  it("loads and saves cloud computer CPU and memory limits inside Advanced settings", async () => {
    const getExecutionEnvironmentResources = vi.fn().mockResolvedValue({
      computerId: "comp-default",
      cpuLimitCores: 2,
      memoryLimitBytes: 4 * 1024 * 1024 * 1024,
      editable: true,
      runtime: {
        online: true,
        hostCpuCores: 16,
        containerCpuLimitCores: null,
        containerMemoryLimitBytes: 8 * 1024 * 1024 * 1024,
        effectiveCpuLimitCores: 2,
        effectiveMemoryLimitBytes: 4 * 1024 * 1024 * 1024,
        cgroupWritable: true,
        applyState: "applied",
        applyMessage: null,
      },
    });
    const saveExecutionEnvironmentResources = vi.fn().mockResolvedValue({
      computerId: "comp-default",
      cpuLimitCores: 4,
      memoryLimitBytes: 6 * 1024 * 1024 * 1024,
      editable: true,
      dockerConfig: {
        dockerHost: "ssh://user@docker-host.example",
        containerName: "botseat-computer-1",
        composeFile: null,
      },
      docker: {
        configured: true,
        available: true,
        applied: true,
        composeUpdated: true,
        dockerHost: "ssh://user@docker-host.example",
        containerName: "botseat-computer-1",
        composeFile: "/srv/botseat/docker-compose.yml",
        memoryBytes: 6 * 1024 * 1024 * 1024,
        cpuCores: 4,
        error: null,
      },
      runtime: {
        online: true,
        hostCpuCores: 16,
        containerCpuLimitCores: 4,
        containerMemoryLimitBytes: 6 * 1024 * 1024 * 1024,
        effectiveCpuLimitCores: 4,
        effectiveMemoryLimitBytes: 6 * 1024 * 1024 * 1024,
        cgroupWritable: false,
        applyState: "advisory",
        applyMessage: null,
      },
    });

    const api = {
      listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [makeComputer()] }),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      getBrowserNetworkSettings: vi.fn().mockResolvedValue({
        mode: "server",
        machineId: null,
        sourceOrder: [],
        revision: 1,
        devices: [],
        runtime: { state: "using_server", activeLabel: null },
      }),
      getComputerDisplay: vi.fn().mockResolvedValue({ width: 1280, height: 800 }),
      getExecutionEnvironmentResources,
      saveExecutionEnvironmentResources,
    } as unknown as WorkspaceApi;

    render(
      <CloudComputersSection
        api={api}
        locale="zh-CN"
        isEnterprise={false}
        isHostedWeb={true}
        settings={null}
      />,
    );

    await screen.findByText("BotSeat Computer");
    fireEvent.click(screen.getByRole("button", { name: "高级设置" }));

    const cpuInput = (await screen.findByLabelText("CPU 上限（核）")) as HTMLInputElement;
    const memInput = screen.getByLabelText("内存上限（GiB）") as HTMLInputElement;

    await waitFor(() => {
      expect(cpuInput.value).toBe("2");
      expect(memInput.value).toBe("4");
    });

    fireEvent.click(screen.getByRole("button", { name: /Docker 容器配置/ }));
    fireEvent.change(screen.getByLabelText("Docker 主机地址"), {
      target: { value: "ssh://user@docker-host.example" },
    });
    fireEvent.change(screen.getByLabelText("容器名称或 ID（可选）"), {
      target: { value: "botseat-computer-1" },
    });

    fireEvent.change(cpuInput, { target: { value: "4" } });
    fireEvent.change(memInput, { target: { value: "6" } });
    fireEvent.click(screen.getByRole("button", { name: "保存并应用" }));

    await waitFor(() => {
      expect(saveExecutionEnvironmentResources).toHaveBeenCalledWith("comp-default", {
        cpuLimitCores: 4,
        memoryLimitBytes: 6 * 1024 * 1024 * 1024,
        dockerConfig: {
          dockerHost: "ssh://user@docker-host.example",
          containerName: "botseat-computer-1",
          composeFile: null,
          composeService: null,
        },
      });
    });
    expect(
      await screen.findByText(/已实时更新 Docker 容器配额（botseat-computer-1）并同步写入 Compose 配置/),
    ).toBeInTheDocument();
  });
});
