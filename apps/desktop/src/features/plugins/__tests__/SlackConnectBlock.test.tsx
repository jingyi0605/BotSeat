import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { PluginConnection } from "../../../lib/types";
import { SlackConnectBlock } from "../SlackConnectBlock";

function makeConn(overrides?: Partial<PluginConnection>): PluginConnection {
  return {
    id: "01960000-0000-7000-8000-000000000808",
    pluginKey: "slack-stealth",
    accountLabel: "Personal Slack",
    status: "disconnected",
    lastError: null,
    values: {},
    secretsConfigured: {},
    deviceLink: null,
    instructions: null,
    ...overrides,
  };
}

describe("SlackConnectBlock", () => {
  it("runs one-click Chrome discover -> owner approval -> workspace select -> ready", async () => {
    const discoverSlackChrome = vi.fn().mockResolvedValue({
      available: true,
      machineId: "01960000-0000-7000-8000-000000000010",
      machineLabel: "Jackson MacBook",
      chromeInstalled: true,
      slackProfiles: [
        {
          profileDir: "Default",
          profileName: "Personal",
          origins: ["slack.com", "acme.slack.com"],
          workspaceDomains: ["acme.slack.com"],
        },
      ],
    });
    const connectSlackChrome = vi
      .fn()
      .mockResolvedValueOnce({
        status: "approval_required",
        approvalId: "appr-1",
        machineId: "01960000-0000-7000-8000-000000000010",
        machineLabel: "Jackson MacBook",
        origins: ["slack.com"],
      })
      .mockResolvedValueOnce({
        status: "select_workspace",
        selectionToken: "slksel-1",
        workspaces: [
          { teamId: "T1", teamName: "Acme", domain: "acme.slack.com" },
          { teamId: "T2", teamName: "Beta", domain: "beta.slack.com" },
        ],
      })
      .mockResolvedValueOnce({
        status: "ready",
        connection: makeConn({ status: "ready" }),
        workspace: { teamId: "T2", teamName: "Beta", userId: "U1", userName: "jackson" },
      });
    const decideHostActionApproval = vi.fn().mockResolvedValue(undefined);
    const onConnectionUpdated = vi.fn();
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const api = {
      discoverSlackChrome,
      connectSlackChrome,
      decideHostActionApproval,
    } as unknown as WorkspaceApi;

    render(
      <SlackConnectBlock
        api={api}
        connection={makeConn({
          status: "needs_auth",
          lastError: "Slack session expired (invalid_auth).",
        })}
        locale="en-US"
        busy={false}
        run={async (_id, fn) => fn()}
        onConnectionUpdated={onConnectionUpdated}
        onRefresh={onRefresh}
      />,
    );

    // Expired-session banner appears immediately
    expect(screen.getByTestId("slack-expired-banner")).toBeTruthy();

    // Click connect with Chrome -> approval card appears
    const connectBtn = await screen.findByTestId("slack-chrome-connect-btn");
    fireEvent.click(connectBtn);
    const approveBtn = await screen.findByTestId("slack-chrome-approve-btn");
    fireEvent.click(approveBtn);

    await waitFor(() => {
      expect(decideHostActionApproval).toHaveBeenCalledWith("appr-1", "approve");
    });

    // Multi-workspace picker appears without exposing tokens
    const picker = await screen.findByTestId("slack-workspace-picker");
    expect(picker.textContent).not.toContain("xoxc-");
    expect(picker.textContent).not.toContain("xoxd-");
    const betaBtn = await screen.findByTestId("slack-workspace-option-beta.slack.com");
    fireEvent.click(betaBtn);

    await waitFor(() => {
      expect(onConnectionUpdated).toHaveBeenCalledWith(
        expect.objectContaining({ status: "ready" }),
      );
      expect(onRefresh).toHaveBeenCalled();
    });
  });

  it("shows manual token paste fallback hint when Chrome host bridge is offline", async () => {
    const api = {
      discoverSlackChrome: vi.fn().mockResolvedValue({
        available: false,
        reason: "machine_disconnected",
        message: "No online desktop computer connected.",
        chromeInstalled: false,
        slackProfiles: [],
      }),
    } as unknown as WorkspaceApi;

    render(
      <SlackConnectBlock
        api={api}
        connection={makeConn()}
        locale="zh-CN"
        busy={false}
        run={async (_id, fn) => fn()}
        onConnectionUpdated={vi.fn()}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    expect(await screen.findByTestId("slack-chrome-unavailable")).toBeTruthy();
  });

  it("aborts Chrome connect and displays error when owner approval fails", async () => {
    const discoverSlackChrome = vi.fn().mockResolvedValue({
      available: true,
      machineId: "01960000-0000-7000-8000-000000000010",
      machineLabel: "Jackson MacBook",
      chromeInstalled: true,
      slackProfiles: [
        {
          profileDir: "Default",
          profileName: "Personal",
          origins: [".slack.com", "acme.slack.com"],
          workspaceDomains: ["acme.slack.com"],
        },
      ],
    });
    const connectSlackChrome = vi.fn().mockResolvedValueOnce({
      status: "approval_required",
      approvalId: "appr-fail-1",
      machineId: "01960000-0000-7000-8000-000000000010",
      machineLabel: "Jackson MacBook",
      origins: [".slack.com"],
    });
    const decideHostActionApproval = vi
      .fn()
      .mockRejectedValueOnce(new Error("Approval expired on server"));

    const api = {
      discoverSlackChrome,
      connectSlackChrome,
      decideHostActionApproval,
    } as unknown as WorkspaceApi;

    render(
      <SlackConnectBlock
        api={api}
        connection={makeConn()}
        locale="en-US"
        busy={false}
        run={async (_id, fn) => fn()}
        onConnectionUpdated={vi.fn()}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    const connectBtn = await screen.findByTestId("slack-chrome-connect-btn");
    fireEvent.click(connectBtn);
    const approveBtn = await screen.findByTestId("slack-chrome-approve-btn");
    fireEvent.click(approveBtn);

    const errBanner = await screen.findByTestId("slack-chrome-error");
    expect(errBanner.textContent).toContain("Approval expired on server");
    // Must NOT invoke connectSlackChrome a second time after approval failed!
    expect(connectSlackChrome).toHaveBeenCalledTimes(1);
  });
});
