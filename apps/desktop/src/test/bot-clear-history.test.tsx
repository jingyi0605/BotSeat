import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";

function createTestBridge(): HostBridge {
  return {
    isDesktop: false,
    isHostedWeb: true,
    async readAuthToken() {
      return null;
    },
    async writeAuthToken() {},
    async clearAuthToken() {},
    readLastProfile: () => null,
    writeLastProfile: () => {},
    async readPrefs() {
      return DEFAULT_HOST_PREFS;
    },
    async writePrefs(patch) {
      return { ...DEFAULT_HOST_PREFS, ...patch };
    },
    async getGlassCapabilities() {
      return {
        backend: "css-fallback",
        platform: "web",
        osMajorVersion: 0,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: false,
      };
    },
    async setNativeGlassEnabled() {
      return {
        backend: "css-fallback",
        platform: "web",
        osMajorVersion: 0,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: false,
      };
    },
    async setNativeTheme() {},
    applyGlassCapabilities() {},
    subscribeCrossTabSignOut: () => () => {},
    async getShortcuts() {
      return {
        bindings: {
          globalSearch: "CmdOrCtrl+K",
          toggleSidebar: "CmdOrCtrl+B",
          openSettings: "CmdOrCtrl+,",
          toggleInspector: "CmdOrCtrl+I",
          newChat: "CmdOrCtrl+N",
          stopActiveBranch: "Escape",
          dictation: "CmdOrCtrl+Shift+D",
          prevBot: "Alt+ArrowUp",
          nextBot: "Alt+ArrowDown",
        },
        screenbotShortcut: "DoubleCommand",
        recording: false,
      };
    },
    async setShortcut() {
      return this.getShortcuts();
    },
    async setShortcutRecording() {
      return this.getShortcuts();
    },
    async showNotification() {
      return { shown: true, suppressedReason: null };
    },
    subscribeNotificationClick: () => () => {},
    async durableSendRead() {
      return null;
    },
    async durableSendWrite() {
      return 1;
    },
    async durableSendStageFile(_scope, stagingId, bytes) {
      return { stagingId, byteSize: bytes.byteLength };
    },
    async durableSendReadStaged() {
      return new Uint8Array();
    },
    async durableSendDiscardStaged() {},
    async durableSendPruneOrphans() {
      return 0;
    },
  };
}

function DemoWorkspaceHarness() {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) {
      void enterDemoMode("personal");
    }
  }, [session, enterDemoMode]);

  if (!session) return null;
  return (
    <WorkspaceProvider>
      <WorkspaceShell
        locale="zh-CN"
        appearance="light"
        accent="blue"
        glassDisabled={false}
        glassBackend="css-fallback"
        desktopHost={false}
        onChangeLocale={() => {}}
        onChangeAppearance={() => {}}
        onChangeAccent={() => {}}
        onToggleGlassDisabled={() => {}}
      />
    </WorkspaceProvider>
  );
}

describe("Bot clear conversation history flow", () => {
  it("clears demo channel messages and active runs while keeping the bot", async () => {
    const api = new DemoWorkspaceApi("personal");
    const before = await api.getChannelDetail("chan-atlas");
    expect(before.messages.length).toBeGreaterThan(0);

    const result = await api.clearBotHistory("bot-atlas");
    expect(result.ok).toBe(true);
    expect(result.channelId).toBe("chan-atlas");
    expect(result.deletedMessages).toBe(before.messages.length);

    const after = await api.getChannelDetail("chan-atlas");
    expect(after.messages).toHaveLength(0);

    const snap = await api.getClientBootstrap();
    expect(snap.bots.some((b) => b.id === "bot-atlas")).toBe(true);
    expect(snap.latestMessages.some((m) => m.channelId === "chan-atlas")).toBe(false);
    expect(snap.activeRuns.some((r) => r.channelId === "chan-atlas")).toBe(false);
  });

  it("shows red '清理记录' menu item for both primary and secondary bots and clears messages after confirmation", async () => {
    const bridge = createTestBridge();

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge}>
          <DemoWorkspaceHarness />
        </AuthProvider>
      </TooltipProvider>,
    );

    const botList = await screen.findByTestId("sidebar-bot-list");
    const atlasBtn = within(botList).getByRole("button", { name: /项目管家 Atlas/ });

    // Initial Atlas transcript should be visible
    await screen.findByText(/帮我汇总本周「星河 ERP 升级」的进度和预算消耗/);

    // Right-click primary bot: red "清理记录" is visible while "删除机器人" remains hidden
    fireEvent.contextMenu(atlasBtn);
    const clearPrimaryItem = await screen.findByRole("menuitem", { name: "清理记录" });
    expect(clearPrimaryItem).toHaveAttribute("data-danger", "");
    expect(screen.queryByRole("menuitem", { name: "删除机器人" })).toBeNull();

    // Right-click secondary bot: both red "清理记录" and red "删除机器人" are visible
    const lexBtn = within(botList).getByRole("button", { name: /合同审阅 Lex/ });
    fireEvent.contextMenu(lexBtn);
    const clearLexItem = await screen.findByRole("menuitem", { name: "清理记录" });
    expect(clearLexItem).toHaveAttribute("data-danger", "");
    expect(screen.getByRole("menuitem", { name: "删除机器人" })).toHaveAttribute("data-danger", "");

    // Open confirmation modal for Atlas and cancel first -> messages must stay intact
    fireEvent.contextMenu(atlasBtn);
    fireEvent.click(await screen.findByRole("menuitem", { name: "清理记录" }));
    const cancelDialog = await screen.findByRole("dialog");
    expect(within(cancelDialog).getByText("清理对话记录")).toBeInTheDocument();
    expect(within(cancelDialog).getByText(/长期记忆与资料库文件将被保留/)).toBeInTheDocument();
    fireEvent.click(within(cancelDialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(
      screen.getByText(/帮我汇总本周「星河 ERP 升级」的进度和预算消耗/),
    ).toBeInTheDocument();

    // Re-open and confirm -> messages cleared while Atlas remains in sidebar
    fireEvent.contextMenu(atlasBtn);
    fireEvent.click(await screen.findByRole("menuitem", { name: "清理记录" }));
    const confirmDialog = await screen.findByRole("dialog");
    fireEvent.click(within(confirmDialog).getByRole("button", { name: "确认清理" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => {
      expect(
        screen.queryByText(/帮我汇总本周「星河 ERP 升级」的进度和预算消耗/),
      ).toBeNull();
    });
    expect(
      within(screen.getByTestId("sidebar-bot-list")).getByRole("button", {
        name: /项目管家 Atlas/,
      }),
    ).toBeInTheDocument();
  });

  it("keeps the sidebar row context menu inside the window near the bottom-right edge", async () => {
    const widthSpy = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(200);
    const heightSpy = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(300);
    try {
      render(
        <TooltipProvider>
          <AuthProvider bridge={createTestBridge()}>
            <DemoWorkspaceHarness />
          </AuthProvider>
        </TooltipProvider>,
      );
      const botList = await screen.findByTestId("sidebar-bot-list");
      const atlasBtn = within(botList).getByRole("button", { name: /项目管家 Atlas/ });

      fireEvent.contextMenu(atlasBtn, {
        clientX: window.innerWidth - 20,
        clientY: window.innerHeight - 20,
      });
      const item = await screen.findByRole("menuitem", { name: "清理记录" });
      const menu = item.closest('[role="menu"]') as HTMLElement;
      await waitFor(() => {
        expect(menu.style.left).toBe(`${window.innerWidth - 200 - 8}px`);
        expect(menu.style.top).toBe(`${window.innerHeight - 300 - 8}px`);
      });

      // A click with enough room keeps the menu anchored at the cursor.
      fireEvent.pointerDown(document.body);
      fireEvent.contextMenu(atlasBtn, { clientX: 40, clientY: 60 });
      const item2 = await screen.findByRole("menuitem", { name: "清理记录" });
      const menu2 = item2.closest('[role="menu"]') as HTMLElement;
      await waitFor(() => {
        expect(menu2.style.left).toBe("40px");
        expect(menu2.style.top).toBe("60px");
      });
    } finally {
      widthSpy.mockRestore();
      heightSpy.mockRestore();
    }
  });
});
