import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { BotActivityLog } from "../features/activity/BotActivityLog";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { CloudComputersSection } from "../features/settings/CloudComputersSection";
import { MessagesPermissionsDialog } from "../features/settings/MessagesPermissionsDialog";
import type { WorkspaceApi } from "../lib/api-client";
import * as hostBridgeModule from "../lib/host-bridge";
import type { BotSummary, ChatInteractiveCard } from "../lib/types";

const sampleBot: BotSummary = {
  id: "bot-1",
  name: "MsgBot",
  title: "Messaging Assistant",
  description: null,
  status: "active",
  spaceType: "personal",
  enterpriseLifecycle: "active",
  ownershipEpoch: 1,
  notifyLevel: "every_message",
  updatedAt: "2026-12-25T00:00:00Z",
};

describe("Spec 013.2 macOS Messages & Contacts frontend", () => {
  it("MessagesPermissionsDialog renders grants and only requests permission on explicit click", async () => {
    const requestMock = vi.fn().mockResolvedValue({
      fullDiskAccess: false,
      automation: "granted",
      contacts: "notAsked",
    });
    const getPermsMock = vi.fn().mockResolvedValue({
      fullDiskAccess: false,
      automation: "notAsked",
      contacts: "notAsked",
    });
    const bridge = hostBridgeModule.hostBridge as unknown as Record<string, unknown>;
    const origReq = bridge.requestHostMessagesPermission;
    const origGet = bridge.getHostMessagesPermissions;
    bridge.requestHostMessagesPermission = requestMock;
    bridge.getHostMessagesPermissions = getPermsMock;

    try {
      const onPerms = vi.fn();
      render(
        <MessagesPermissionsDialog
          open
          onOpenChange={() => {}}
          locale="en-US"
          initialPermissions={{
            fullDiskAccess: false,
            automation: "notAsked",
            contacts: "notAsked",
          }}
          onPermissionsChange={onPerms}
        />,
      );

      expect(screen.getByTestId("messages-permissions-dialog")).toBeInTheDocument();
      expect(requestMock).not.toHaveBeenCalled();

      fireEvent.click(screen.getByTestId("messages-perm-btn-automation"));
      await waitFor(() => expect(requestMock).toHaveBeenCalledWith("automation"));
      expect(onPerms).toHaveBeenCalledWith(expect.objectContaining({ automation: "granted" }));
    } finally {
      bridge.requestHostMessagesPermission = origReq;
      bridge.getHostMessagesPermissions = origGet;
    }
  });

  it("CloudComputersSection shows Messages settings in personal space and hides them in enterprise space", async () => {
    const status = {
      machineId: "01944444-4444-7444-8444-444444444444",
      label: "Studio Mac",
      configured: true,
      connected: true,
      spaceKind: "personal",
      screenEnabled: false,
      screenSessionState: "idle" as const,
      screenPermissions: { screenRecording: false, accessibility: false },
      messagesSupported: true,
      messagesEnabled: true,
      messagesPermissions: {
        fullDiskAccess: true,
        automation: "granted" as const,
        contacts: "granted" as const,
      },
      browserNetwork: {
        supported: true,
        connected: false,
        sharingAllowed: false,
        providing: false,
        activeStreams: 0,
      },
    };
    const bridge = hostBridgeModule.hostBridge as unknown as Record<string, unknown>;
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    const origIsDesktop = bridge.isDesktop;
    const origStatus = bridge.getHostBridgeStatus;
    const origPerms = bridge.getHostMessagesPermissions;
    const origSub = bridge.subscribeHostBridgeStatus;

    Object.defineProperty(bridge, "isDesktop", { value: true, configurable: true });
    bridge.getHostBridgeStatus = vi.fn().mockResolvedValue(status);
    bridge.getHostMessagesPermissions = vi.fn().mockResolvedValue(status.messagesPermissions);
    bridge.subscribeHostBridgeStatus = vi.fn().mockReturnValue(() => {});

    try {
      const getMessagesSettings = vi.fn().mockResolvedValue({
        machineId: status.machineId,
        messagesSupported: true,
        messagesEnabled: true,
        sendWithoutAsking: false,
        allowedRecipients: [{ recipient: "+14155550134", recipientName: "Maya Chen" }],
      });
      const api = {
        listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [] }),
        getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
        getMachineMessagesSettings: getMessagesSettings,
        updateMachineMessagesSettings: vi.fn().mockResolvedValue({
          machineId: status.machineId,
          messagesSupported: true,
          messagesEnabled: true,
          sendWithoutAsking: true,
          allowedRecipients: [],
        }),
      } as unknown as WorkspaceApi;

      const { rerender } = render(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="en-US"
            isEnterprise={false}
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );

      await waitFor(() =>
        expect(screen.getByTestId("messages-perms-manage-btn")).toBeInTheDocument(),
      );
      expect(await screen.findByTestId("messages-allowed-recipients-toggle")).toHaveTextContent(
        "1 person",
      );

      expect(screen.getByRole("button", { name: "Screen Recording" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Accessibility" })).toBeInTheDocument();

      // Enterprise space must completely hide personal Messages settings
      rerender(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="en-US"
            isEnterprise
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );
      expect(screen.queryByTestId("messages-perms-manage-btn")).not.toBeInTheDocument();
      expect(screen.queryByTestId("messages-allowed-recipients-toggle")).not.toBeInTheDocument();
    } finally {
      platform.mockRestore();
      Object.defineProperty(bridge, "isDesktop", { value: origIsDesktop, configurable: true });
      bridge.getHostBridgeStatus = origStatus;
      bridge.getHostMessagesPermissions = origPerms;
      bridge.subscribeHostBridgeStatus = origSub;
    }
  });

  it("CloudComputersSection refreshes macOS screen permissions on live events and window focus", async () => {
    const baseStatus = {
      machineId: "01944444-4444-7444-8444-444444444444",
      label: "Studio Mac",
      configured: true,
      connected: true,
      spaceKind: "personal",
      screenEnabled: true,
      screenSessionState: "idle" as const,
      screenPermissions: { screenRecording: false, accessibility: false },
      messagesSupported: false,
      messagesEnabled: false,
      messagesPermissions: {
        fullDiskAccess: false,
        automation: "unknown" as const,
        contacts: "unknown" as const,
      },
      browserNetwork: {
        supported: true,
        connected: false,
        sharingAllowed: false,
        providing: false,
        activeStreams: 0,
      },
    };
    const subscriber: { current: ((status: typeof baseStatus) => void) | null } = { current: null };
    const bridge = hostBridgeModule.hostBridge as unknown as Record<string, unknown>;
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    const origIsDesktop = bridge.isDesktop;
    const origStatus = bridge.getHostBridgeStatus;
    const origSub = bridge.subscribeHostBridgeStatus;

    const getStatusMock = vi
      .fn()
      .mockResolvedValueOnce(baseStatus)
      .mockResolvedValueOnce({
        ...baseStatus,
        screenPermissions: { screenRecording: true, accessibility: true },
      });

    Object.defineProperty(bridge, "isDesktop", { value: true, configurable: true });
    bridge.getHostBridgeStatus = getStatusMock;
    bridge.subscribeHostBridgeStatus = vi.fn((cb: (status: typeof baseStatus) => void) => {
      subscriber.current = cb;
      return () => {
        subscriber.current = null;
      };
    });

    try {
      const api = {
        listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [] }),
        getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      } as unknown as WorkspaceApi;

      render(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="zh-CN"
            isEnterprise={false}
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );

      await waitFor(() => expect(screen.getAllByText("未授权")).toHaveLength(2));

      // Live push from Rust macOS permission watcher updates immediately without clicking again.
      act(() => {
        subscriber.current?.({
          ...baseStatus,
          screenPermissions: { screenRecording: true, accessibility: false },
        });
      });
      await waitFor(() => expect(screen.getAllByText("已授权")).toHaveLength(1));
      expect(screen.getAllByText("未授权")).toHaveLength(1);

      // Returning window focus also triggers an immediate status refresh.
      fireEvent.focus(window);
      await waitFor(() => expect(getStatusMock).toHaveBeenCalledTimes(2));
      await waitFor(() => expect(screen.getAllByText("已授权")).toHaveLength(2));
    } finally {
      platform.mockRestore();
      Object.defineProperty(bridge, "isDesktop", { value: origIsDesktop, configurable: true });
      bridge.getHostBridgeStatus = origStatus;
      bridge.subscribeHostBridgeStatus = origSub;
    }
  });

  it("IMessageSendCard shows Always allow for 1:1, hides it for group, and shows only Refresh on unknown", async () => {
    const onAction = vi.fn().mockResolvedValue(undefined);
    const dmCard: ChatInteractiveCard = {
      kind: "imessage_send",
      cardId: "msg-1",
      cardState: "pending",
      recipientLabel: "Maya Chen",
      to: "+14155550134",
      text: "Running 5 mins late",
      attachments: [],
      machineLabel: "Studio Mac",
      allowable: true,
    };
    const { rerender } = render(
      <ChatCardRenderer card={dmCard} locale="en-US" onActOnIMessageSend={onAction} />,
    );
    expect(screen.getByRole("button", { name: /Always allow/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^Send$/i }));
    await waitFor(() => expect(onAction).toHaveBeenCalledWith("send"));

    rerender(
      <ChatCardRenderer
        card={{ ...dmCard, cardId: "msg-2", allowable: false, to: null, chatId: "any;+;chat1" }}
        locale="en-US"
        onActOnIMessageSend={onAction}
      />,
    );
    expect(screen.queryByRole("button", { name: /Always allow/i })).not.toBeInTheDocument();

    rerender(
      <ChatCardRenderer
        card={{ ...dmCard, cardId: "msg-3", cardState: "unknown" }}
        locale="en-US"
        onActOnIMessageSend={onAction}
      />,
    );
    expect(screen.getByRole("button", { name: /Refresh/i })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Send$/i })).not.toBeInTheDocument();
  });

  it("BotActivityLog renders imessage_send pending approvals and invokes approve/reject", async () => {
    const decideApproval = vi.fn().mockResolvedValue({ id: "ap-1", status: "consumed" });
    const getPendingApprovals = vi
      .fn()
      .mockResolvedValueOnce([
        {
          id: "ap-1",
          kind: "imessage_send",
          status: "pending",
          title: "Review text message · Maya Chen",
          recipient: "Maya Chen",
          detail: "Studio Mac",
          preview: "On my way!",
          bodyPreview: "On my way!",
          messageId: "m-1",
        },
      ])
      .mockResolvedValue([]);
    const api = {
      getBotActivityTasks: vi.fn().mockResolvedValue([]),
      getBotPendingApprovals: getPendingApprovals,
      decideActivityApproval: decideApproval,
    } as unknown as WorkspaceApi;

    render(
      <BotActivityLog
        api={api}
        target={{ ...sampleBot, kind: "bot" }}
        locale="en-US"
      />,
    );

    await waitFor(() =>
      expect(screen.getByTestId("activity-approval-imessage_send")).toBeInTheDocument(),
    );
    expect(screen.getByText(/Maya Chen/)).toBeInTheDocument();
    expect(screen.getByText(/On my way!/)).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("activity-approval-approve-ap-1"));
    await waitFor(() => expect(decideApproval).toHaveBeenCalledWith("ap-1", "approve"));
  });
});
