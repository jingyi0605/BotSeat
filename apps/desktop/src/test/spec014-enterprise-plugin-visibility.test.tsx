import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { PluginsView } from "../features/workspace/PluginsView";
import type { WorkspaceApi } from "../lib/api-client";

function makeApi(overrides: Partial<WorkspaceApi> = {}): WorkspaceApi {
  return {
    getPluginCenter: vi.fn().mockResolvedValue({
      plugins: [
        {
          id: "github",
          name: "GitHub 代码托管",
          nameEn: "GitHub",
          source: "marketplace",
          description: "GitHub Remote MCP",
          installed: false,
          connected: false,
          authKind: "api_key",
          version: "1.0.0",
          category: "developer",
          sourceOrigin: "builtin",
          enterpriseManaged: true,
          revokedByPolicy: false,
          canUninstall: true,
        },
        {
          id: "corp-shared-mcp",
          name: "企业共享 MCP",
          nameEn: "Corp Shared MCP",
          source: "mcp",
          description: "Hub 提供的共享 MCP",
          installed: true,
          connected: true,
          connectionStatus: "ready",
          authKind: "none",
          version: "1.0.0",
          category: "custom",
          sourceOrigin: "enterprise_mcp",
          enterpriseManaged: true,
          revokedByPolicy: false,
          canUninstall: true,
        },
        {
          id: "revoked-legacy",
          name: "已收回插件",
          nameEn: "Revoked Plugin",
          source: "marketplace",
          description: "已被管理员收回",
          installed: true,
          connected: false,
          connectionStatus: "revoked",
          authKind: "api_key",
          version: "1.0.0",
          category: "office",
          enterpriseManaged: true,
          revokedByPolicy: true,
          canUninstall: true,
        },
      ],
      lazyThreshold: 20,
      tools: [],
      managed: true,
      policyStatus: "synced",
      policyVersion: 4,
      allowCustomMcp: false,
      allowCustomPluginSources: false,
    }),
    listPluginSkills: vi.fn().mockResolvedValue([]),
    getOnlineDirectory: vi.fn().mockResolvedValue({
      items: [],
      nextCursor: null,
      hasMore: false,
      sources: [],
      failedSources: [],
    }),
    getOnlineDirectoryStats: vi.fn().mockResolvedValue({
      total: 100000,
      sources: [],
      updatedAt: null,
      refreshing: false,
    }),
    ...overrides,
  } as unknown as WorkspaceApi;
}

describe("Spec 014 desktop PluginsView enterprise visibility and entry gating", () => {
  it("hides online explore, custom MCP button, and does not probe public online stats when blocked by Hub", async () => {
    const api = makeApi();
    render(
      <PluginsView
        api={api}
        locale="zh-CN"
        isEnterprise={true}
        enterprisePaused={false}
        initialView="all"
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("GitHub 代码托管")).toBeTruthy();
      expect(screen.getByText("企业共享 MCP")).toBeTruthy();
    });

    // Revoked plugin is hidden from browsing views ("all")
    expect(screen.queryByText("已收回插件")).toBeNull();
    // 0-count categories are hidden in the sidebar while non-zero categories stay visible
    expect(screen.getByRole("button", { name: /开发工具/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /即时通讯/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /消息推送/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /智能家居/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /办公协作/ })).toBeNull();
    // Online market & plugin source / custom MCP settings button are hidden
    expect(screen.queryByText("在线市场")).toBeNull();
    expect(screen.queryByText("插件源设置")).toBeNull();
    // Never probes public online directory stats or GitHub community plugins when blocked
    expect(api.getOnlineDirectoryStats).not.toHaveBeenCalled();
    expect(api.getOnlineDirectory).not.toHaveBeenCalled();

    // Switching to "已安装" reveals the revoked plugin for cleanup
    fireEvent.click(screen.getByText("已安装"));
    await waitFor(() => {
      expect(screen.getByText("已收回插件")).toBeTruthy();
    });
  });

  it("allows installing authorized enterprise_mcp and uninstalling revoked plugin even when enterprisePaused", async () => {
    const toggleSpy = vi.fn().mockResolvedValue({
      plugins: [],
      lazyThreshold: 20,
      tools: [],
      managed: true,
      policyStatus: "unavailable",
      allowCustomMcp: false,
      allowCustomPluginSources: false,
    });
    const api = makeApi({
      getPluginCenter: vi.fn().mockResolvedValue({
        plugins: [
          {
            id: "corp-shared-mcp",
            name: "企业共享 MCP",
            nameEn: "Corp Shared MCP",
            source: "mcp",
            description: "Hub 提供的共享 MCP",
            installed: false,
            connected: false,
            authKind: "none",
            version: "1.0.0",
            category: "custom",
            sourceOrigin: "enterprise_mcp",
            enterpriseLocked: false,
            enterpriseManaged: true,
            revokedByPolicy: false,
            canUninstall: true,
          },
          {
            id: "revoked-legacy",
            name: "已收回插件",
            nameEn: "Revoked Plugin",
            source: "marketplace",
            description: "已被管理员收回",
            installed: true,
            connected: false,
            connectionStatus: "revoked",
            authKind: "api_key",
            version: "1.0.0",
            category: "office",
            enterpriseLocked: false,
            enterpriseManaged: true,
            revokedByPolicy: true,
            canUninstall: true,
          },
        ],
        lazyThreshold: 20,
        tools: [],
        managed: true,
        policyStatus: "synced",
        policyVersion: 4,
        allowCustomMcp: false,
        allowCustomPluginSources: false,
      }),
      togglePluginInstall: toggleSpy,
    });

    // 1. Authorized enterprise_mcp is installable (not locked)
    const { unmount } = render(
      <PluginsView
        api={api}
        locale="zh-CN"
        isEnterprise={true}
        enterprisePaused={false}
        initialView="all"
      />,
    );
    await waitFor(() => {
      expect(screen.getByText("企业共享 MCP")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("企业共享 MCP"));
    const installBtn = await screen.findByRole("button", { name: "安装" });
    fireEvent.click(installBtn);
    await waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith("corp-shared-mcp", true);
    });
    unmount();

    // 2. Revoked installed plugin can STILL be uninstalled even when enterprisePaused=true
    toggleSpy.mockClear();
    render(
      <PluginsView
        api={api}
        locale="zh-CN"
        isEnterprise={true}
        enterprisePaused={true}
        initialView="installed"
      />,
    );
    await waitFor(() => {
      expect(screen.getByText("已收回插件")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("已收回插件"));
    const uninstallBtn = await screen.findByRole("button", { name: "卸载" });
    expect((uninstallBtn as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(uninstallBtn);
    const confirmBtn = await screen.findByRole("button", { name: "确认卸载" });
    fireEvent.click(confirmBtn);
    await waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith("revoked-legacy", false);
    });
  });

  it("shows online explore and custom MCP entries when Hub explicitly enables both switches", async () => {
    const api = makeApi({
      getPluginCenter: vi.fn().mockResolvedValue({
        plugins: [],
        lazyThreshold: 20,
        tools: [],
        managed: true,
        policyStatus: "synced",
        allowCustomMcp: true,
        allowCustomPluginSources: true,
      }),
    });

    render(
      <PluginsView
        api={api}
        locale="zh-CN"
        isEnterprise={true}
        enterprisePaused={false}
        initialView="all"
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("在线市场")).toBeTruthy();
      expect(screen.getByText("插件源设置")).toBeTruthy();
    });
  });
});
