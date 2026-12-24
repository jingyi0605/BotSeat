import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DingTalkWorkspacePanel } from "../features/plugins/DingTalkWorkspacePanel";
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
  });
});
