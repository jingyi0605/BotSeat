import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DingTalkWorkspacePanel } from "../features/plugins/DingTalkWorkspacePanel";
import { PluginsView } from "../features/workspace/PluginsView";
import type { WorkspaceApi } from "../lib/api-client";
import type { DingTalkActionInput, DingTalkStatus } from "../lib/types";

function makeApi(
  getStatus: () => Promise<DingTalkStatus>,
  postAction: (input: DingTalkActionInput) => Promise<DingTalkStatus>,
): WorkspaceApi {
  return {
    getDingTalkWorkspaceRuntime: vi.fn(getStatus),
    postDingTalkWorkspaceRuntime: vi.fn(postAction),
  } as unknown as WorkspaceApi;
}

describe("DingTalkWorkspacePanel (Spec 010.3)", () => {
  it("renders install button when missing, then authenticates with device code & scope prompt", async () => {
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    let current: DingTalkStatus = {
      computer: "bot",
      installed: false,
      version: null,
      connection: "disconnected",
      latestVersion: null,
      updateAvailable: false,
      updateCheck: "unavailable",
    };

    const api = makeApi(
      async () => current,
      async (input) => {
        if (input.action === "install") {
          current = {
            computer: "bot",
            installed: true,
            version: "v1.0.68",
            connection: "disconnected",
            latestVersion: "v1.0.69",
            updateAvailable: true,
            updateCheck: "available",
            operation: { id: "op-install", kind: "install", status: "succeeded" },
          };
          return current;
        }
        if (input.action === "authenticate") {
          current = {
            ...current,
            operation: {
              id: "op-auth",
              kind: "authenticate",
              status: "running",
              authorization: {
                url: "https://login.dingtalk.com/oauth2/device/verify.htm?user_code=ABCD-1234",
                userCode: "ABCD-1234",
                stage: "device",
              },
              prompt: {
                id: "prompt-1",
                kind: "scope",
                options: [
                  { value: "1", label: "Personal workspace", selected: false },
                  { value: "2", label: "All scopes", selected: false },
                ],
              },
            },
          };
          return current;
        }
        if (input.action === "respond") {
          current = {
            ...current,
            connection: "connected",
            account: { userName: "Alice", corpName: "Acme Corp" },
            operation: { id: "op-auth", kind: "authenticate", status: "succeeded" },
          };
          return current;
        }
        return current;
      },
    );

    render(<DingTalkWorkspacePanel api={api} locale="en-US" />);

    const installBtn = await screen.findByRole("button", { name: "Install DWS" });
    fireEvent.click(installBtn);

    await waitFor(() => {
      expect(screen.getByText("v1.0.68")).toBeTruthy();
      expect(screen.getByRole("button", { name: "Upgrade DWS" })).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "Authenticate DingTalk" }));

    await waitFor(() => {
      expect(screen.getByTestId("dingtalk-auth-challenge")).toBeTruthy();
      expect(screen.getByText("ABCD-1234")).toBeTruthy();
      expect(screen.getByTestId("dingtalk-auth-prompt")).toBeTruthy();
      expect(
        (screen.getByRole("button", { name: "Continue" }) as HTMLButtonElement).disabled,
      ).toBe(false);
    });
    expect(openSpy).toHaveBeenCalledWith(
      "https://login.dingtalk.com/oauth2/device/verify.htm?user_code=ABCD-1234",
      "_blank",
      "noopener,noreferrer",
    );

    fireEvent.submit(screen.getByTestId("dingtalk-auth-prompt"));

    await waitFor(() => {
      expect(screen.getByTestId("dingtalk-account").textContent).toContain("Alice");
      expect(screen.getByTestId("dingtalk-account").textContent).toContain("Acme Corp");
    });
    openSpy.mockRestore();
  });

  it("displays organization CLI access guidance banner when enterprise CLI access is disabled", async () => {
    const status: DingTalkStatus = {
      computer: "bot",
      installed: true,
      version: "v1.0.68",
      connection: "disconnected",
      latestVersion: "v1.0.68",
      updateAvailable: false,
      updateCheck: "current",
      operation: {
        id: "op-denied",
        kind: "authenticate",
        status: "failed",
        organizationAccess: {
          code: "cli_access_required",
          documentationUrl:
            "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli#admin-enable-cli-access-for-your-organization",
        },
        error: "Your organization has not enabled CLI access to personal data.",
      },
    };
    const api = makeApi(
      async () => status,
      async () => status,
    );

    render(<DingTalkWorkspacePanel api={api} locale="zh-CN" />);

    await waitFor(() => {
      expect(screen.getByTestId("dingtalk-org-access-banner")).toBeTruthy();
      expect(screen.getByText("当前组织尚未开启钉钉 CLI 访问权限。")).toBeTruthy();
    });
    expect(screen.queryByText(/无需部署 Bot 计算机容器/)).toBeNull();
  });

  it("caches status per api instance across remounts and avoids refetching on window focus when idle", async () => {
    const connected: DingTalkStatus = {
      computer: "bot",
      installed: true,
      version: "v1.0.68",
      connection: "connected",
      latestVersion: "v1.0.74",
      updateAvailable: true,
      updateCheck: "available",
      account: { userName: "张杰", corpName: "济南嘉略信息技术有限公司" },
    };
    const getStatus = vi.fn(async (_force?: boolean) => connected);
    const api = {
      getDingTalkWorkspaceRuntime: getStatus,
      postDingTalkWorkspaceRuntime: vi.fn(async () => connected),
    } as unknown as WorkspaceApi;

    const { unmount } = render(<DingTalkWorkspacePanel api={api} locale="zh-CN" />);
    await waitFor(() => {
      expect(screen.getByTestId("dingtalk-account").textContent).toContain("张杰");
    });
    expect(screen.queryByText(/无需部署 Bot 计算机容器/)).toBeNull();
    expect(getStatus).toHaveBeenCalledTimes(1);
    expect(getStatus).toHaveBeenLastCalledWith(false);

    // Idle window focus should not trigger redundant status checks
    fireEvent(window, new Event("focus"));
    expect(getStatus).toHaveBeenCalledTimes(1);

    // Remounting with the same api renders cached account immediately without flashing "checking"
    unmount();
    let resolveRemount!: (s: DingTalkStatus) => void;
    getStatus.mockImplementationOnce(
      () =>
        new Promise<DingTalkStatus>((resolve) => {
          resolveRemount = resolve;
        }),
    );
    render(<DingTalkWorkspacePanel api={api} locale="zh-CN" />);
    expect(screen.getByTestId("dingtalk-account").textContent).toContain("张杰");
    expect(screen.queryByText("正在检查 DWS…")).toBeNull();
    resolveRemount(connected);
    await waitFor(() => expect(getStatus).toHaveBeenCalledTimes(2));

    // Clicking "刷新状态" explicitly forces refresh (force=true)
    fireEvent.click(screen.getByRole("button", { name: "刷新状态" }));
    await waitFor(() => {
      expect(getStatus).toHaveBeenCalledTimes(3);
      expect(getStatus).toHaveBeenLastCalledWith(true);
    });
  });

  it("updates dingtalk-workspace plugin badge to 已连接 when DWS account status is connected", async () => {
    const connected: DingTalkStatus = {
      computer: "bot",
      installed: true,
      version: "v1.0.68",
      connection: "connected",
      latestVersion: "v1.0.74",
      updateAvailable: true,
      updateCheck: "available",
      account: { userName: "张杰", corpName: "济南嘉略信息技术有限公司" },
    };
    const api = {
      getPluginCenter: vi.fn(async () => ({
        plugins: [
          {
            id: "dingtalk-workspace",
            name: "钉钉工作区",
            nameEn: "DingTalk Workspace",
            source: "marketplace",
            description: "使用当前已授权的钉钉个人身份管理待办、消息、钉盘文件和文档。",
            installed: true,
            connected: false,
            connectionStatus: null,
            authKind: "none",
            category: "office",
            version: "1.0.0",
          },
        ],
        lazyThreshold: 20,
        tools: [],
      })),
      listPluginSkills: vi.fn(async () => []),
      getPluginManagement: vi.fn(async () => ({
        installations: [
          {
            id: "inst-dws",
            pluginKey: "dingtalk-workspace",
            version: "1.0.0",
            status: "installed",
            manifest: {
              key: "dingtalk-workspace",
              version: "1.0.0",
              setupFields: [],
              connectors: [],
            },
          },
        ],
        connections: [],
      })),
      getDingTalkWorkspaceRuntime: vi.fn(async () => connected),
      postDingTalkWorkspaceRuntime: vi.fn(async () => connected),
    } as unknown as WorkspaceApi;

    render(
      <PluginsView
        api={api}
        locale="zh-CN"
        isEnterprise={false}
        enterprisePaused={false}
        initialView="all"
      />,
    );

    const card = await screen.findByRole("button", { name: "钉钉工作区" });
    await waitFor(() => {
      expect(within(card).getByText("已连接")).toBeTruthy();
    });

    fireEvent.click(card);
    const detail = await screen.findByTestId("plugin-detail-panel");
    await waitFor(() => {
      expect(within(detail).getByTestId("dingtalk-account").textContent).toContain("张杰");
    });
    expect(within(detail).queryByText("已安装")).toBeNull();
    expect(within(detail).getAllByText("已连接").length).toBeGreaterThanOrEqual(2);
    expect(within(detail).queryByText(/无需部署 Bot 计算机容器/)).toBeNull();
  });
});
