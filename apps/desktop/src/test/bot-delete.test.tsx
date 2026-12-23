import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui";
import { BotSeatApiError } from "../lib/api-client";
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

describe("Bot deletion & primary bot protection flow", () => {
  it("rejects unconfirmed deleteBot calls and blocks primary bot deletion at the adapter boundary", async () => {
    const api = new DemoWorkspaceApi("personal");
    await expect(api.deleteBot("bot-lex")).rejects.toMatchObject({
      code: "delete_confirmation_required",
      status: 400,
    });
    try {
      await api.deleteBot("bot-lex", { confirm: false });
      expect.fail("Expected delete_confirmation_required");
    } catch (err) {
      expect(err).toBeInstanceOf(BotSeatApiError);
      expect((err as BotSeatApiError).code).toBe("delete_confirmation_required");
    }

    // Primary bot (bot-atlas) cannot be deleted even with confirm=true
    await expect(api.deleteBot("bot-atlas", { confirm: true })).rejects.toMatchObject({
      code: "primary_bot_cannot_be_deleted",
      status: 403,
    });
  });

  it("shows golden crown on primary bot without delete option, while secondary bots move library files to Archived with download & forward only", async () => {
    const bridge = createTestBridge();

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge}>
          <DemoWorkspaceHarness />
        </AuthProvider>
      </TooltipProvider>,
    );

    // Wait for sidebar bot list to load
    const botList = await screen.findByTestId("sidebar-bot-list");
    const atlasBtn = within(botList).getByRole("button", { name: /项目管家 Atlas/ });

    // Primary bot displays golden crown badge and hides Delete Bot in context menu
    expect(within(atlasBtn).getByTestId("primary-bot-crown")).toBeInTheDocument();
    fireEvent.contextMenu(atlasBtn);
    expect(screen.queryByRole("menuitem", { name: "删除机器人" })).toBeNull();

    // Secondary bot (合同审阅 Lex) has NO crown and supports second-confirmation deletion
    const lexBtn = within(botList).getByRole("button", { name: /合同审阅 Lex/ });
    expect(within(lexBtn).queryByTestId("primary-bot-crown")).toBeNull();

    // Right-click -> click Delete Bot -> opens second-confirmation modal without deleting yet
    fireEvent.contextMenu(lexBtn);
    const deleteMenuItem = await screen.findByRole("menuitem", { name: "删除机器人" });
    fireEvent.click(deleteMenuItem);

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("删除机器人")).toBeInTheDocument();
    expect(within(dialog).getByText(/已归档/)).toBeInTheDocument();
    expect(within(dialog).getByText(/仅支持下载到本地或转发给其他机器人/)).toBeInTheDocument();

    // Cancel must keep the bot untouched
    fireEvent.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(
      within(screen.getByTestId("sidebar-bot-list")).getByRole("button", { name: /合同审阅 Lex/ }),
    ).toBeInTheDocument();

    // Second attempt -> confirm deletion
    fireEvent.contextMenu(
      within(screen.getByTestId("sidebar-bot-list")).getByRole("button", { name: /合同审阅 Lex/ }),
    );
    fireEvent.click(await screen.findByRole("menuitem", { name: "删除机器人" }));
    const confirmDialog = await screen.findByRole("dialog");
    fireEvent.click(within(confirmDialog).getByRole("button", { name: "确认删除" }));

    // Secondary bot is removed from sidebar while primary bot remains
    await waitFor(() => {
      expect(
        within(screen.getByTestId("sidebar-bot-list")).queryByRole("button", { name: /合同审阅 Lex/ }),
      ).toBeNull();
    });
    expect(
      within(screen.getByTestId("sidebar-bot-list")).getByRole("button", { name: /项目管家 Atlas/ }),
    ).toBeInTheDocument();

    // Open Library via account menu (Radix DropdownMenu opens on pointerDown/Enter in jsdom)
    const accountTrigger = screen.getByTestId("sidebar-account-trigger");
    fireEvent.pointerDown(accountTrigger, { button: 0, ctrlKey: false });
    fireEvent.keyDown(accountTrigger, { key: "Enter" });
    const libMenuItem = await screen.findByRole("menuitem", { name: /资料空间/ });
    fireEvent.click(libMenuItem);

    const libNav = await screen.findByLabelText("资料库导航");
    const libMain = screen.getByRole("main");

    // Active library still has Atlas's file, NOT Lex's file
    await within(libMain).findByText("营收汇总与预算核算.xlsx");
    expect(within(libMain).queryByText("2027-供应商框架协议模板.docx")).toBeNull();

    // Trash scope does NOT contain Lex's file
    fireEvent.click(within(libNav).getByRole("button", { name: /回收站/ }));
    await within(libMain).findByText("W48-旧版草稿备份.pdf");
    expect(within(libMain).queryByText("2027-供应商框架协议模板.docx")).toBeNull();

    // Archived scope contains Lex's file with ONLY "下载到本地" and "转发给机器人" actions
    fireEvent.click(within(libNav).getByRole("button", { name: /已归档/ }));
    const archivedTitle = await within(libMain).findByText("2027-供应商框架协议模板.docx");
    const archivedRow = archivedTitle.closest(".library-list-row") as HTMLElement;
    expect(archivedRow).not.toBeNull();
    expect(within(archivedRow).getByText(/剩余 7 天后自动删除/)).toBeInTheDocument();

    const openArchivedMenu = () => {
      const moreBtn = within(archivedRow).getByRole("button", { name: "更多操作" });
      fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
      fireEvent.keyDown(moreBtn, { key: "Enter" });
    };

    openArchivedMenu();
    expect(await screen.findByRole("menuitem", { name: "下载到本地" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "转发给机器人" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "置顶" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "移入回收站" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "恢复" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "预览资料" })).toBeNull();

    // Clicking "下载到本地" works without errors
    fireEvent.click(screen.getByRole("menuitem", { name: "下载到本地" }));

    // Clicking "转发给机器人" opens forward modal and forwards to Atlas
    openArchivedMenu();
    fireEvent.click(await screen.findByRole("menuitem", { name: "转发给机器人" }));
    const fwdDialog = await screen.findByRole("dialog");
    expect(within(fwdDialog).getByText("转发已归档文件")).toBeInTheDocument();
    fireEvent.click(within(fwdDialog).getByRole("button", { name: "确认转发" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await within(libMain).findByText(/已转发给「项目管家 Atlas」/);

    // Switch back to All -> forwarded active copy is now present!
    fireEvent.click(within(libNav).getByRole("button", { name: /全部/ }));
    await within(libMain).findByText("2027-供应商框架协议模板.docx");
  });
});
