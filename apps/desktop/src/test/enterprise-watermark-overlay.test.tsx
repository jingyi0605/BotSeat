import { act, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { EnterpriseWatermarkOverlay } from "../components/EnterpriseWatermarkOverlay";
import type { WorkspaceApi } from "../lib/api-client";
import { hostBridge, type HostBridge } from "../lib/host-bridge";
import { AuthProvider, useAuth } from "../stores/auth";

describe("Spec 017: EnterpriseWatermarkOverlay", () => {
  it("renders only in enterprise space when enabled and cleans up immediately on personal space switch", () => {
    const fakeCtx = {
      clearRect: vi.fn(),
      save: vi.fn(),
      translate: vi.fn(),
      rotate: vi.fn(),
      fillText: vi.fn(),
      restore: vi.fn(),
      font: "",
      fillStyle: "",
      textAlign: "",
      textBaseline: "",
    };
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    const origToDataUrl = HTMLCanvasElement.prototype.toDataURL;
    HTMLCanvasElement.prototype.getContext = vi.fn(
      () => fakeCtx,
    ) as unknown as typeof HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.toDataURL = vi.fn(() => "data:image/png;base64,AAAA");

    try {
      const policy = {
        enabled: true,
        textTemplate: "{displayName} ({email}) · {enterpriseName}",
        opacity: 0.12,
        angleDeg: -25,
        fontSizePx: 14,
        spacingPx: 220,
        scope: "full_app",
        includeMobile: true,
      };

      const { rerender } = render(
        <EnterpriseWatermarkOverlay
          active={true}
          policy={policy}
          displayName="张明远"
          email="alice"
          enterpriseName="Acme Corp"
        />,
      );

      const overlay = screen.getByTestId("enterprise-watermark-overlay");
      expect(overlay).toBeTruthy();
      expect(overlay.style.pointerEvents).toBe("none");
      expect(fakeCtx.fillText).toHaveBeenCalledWith("张明远 (alice) · Acme Corp", 0, 0);

      // Switch to personal space -> watermark disappears immediately
      rerender(
        <EnterpriseWatermarkOverlay
          active={false}
          policy={policy}
          displayName="张明远"
          email="alice"
          enterpriseName="Acme Corp"
        />,
      );
      expect(screen.queryByTestId("enterprise-watermark-overlay")).toBeNull();
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext;
      HTMLCanvasElement.prototype.toDataURL = origToDataUrl;
    }
  });

  it("formats {date}, {time} (to the minute), {memberId}, {clientType}, and refreshes on minute ticks", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2027, 0, 1, 9, 5, 40));

    const fakeCtx = {
      clearRect: vi.fn(),
      save: vi.fn(),
      translate: vi.fn(),
      rotate: vi.fn(),
      fillText: vi.fn(),
      restore: vi.fn(),
      font: "",
      fillStyle: "",
      textAlign: "",
      textBaseline: "",
    };
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    const origToDataUrl = HTMLCanvasElement.prototype.toDataURL;
    HTMLCanvasElement.prototype.getContext = vi.fn(
      () => fakeCtx,
    ) as unknown as typeof HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.toDataURL = vi.fn(() => "data:image/png;base64,BBBB");

    try {
      const policy = {
        enabled: true,
        textTemplate: "{displayName} · {date} {time} · {memberId} · {clientType}",
        opacity: 0.1,
        angleDeg: -25,
        fontSizePx: 14,
        spacingPx: 220,
        scope: "full_app",
        includeMobile: true,
      };

      render(
        <EnterpriseWatermarkOverlay
          active={true}
          policy={policy}
          displayName="张明远"
          email="mingyuan@acme.com"
          memberId="mem-001"
          enterpriseName="Acme Corp"
          clientType="desktop"
        />,
      );

      expect(fakeCtx.fillText).toHaveBeenCalledWith(
        "张明远 · 2027-01-01 09:05 · mem-001 · desktop",
        0,
        0,
      );

      fakeCtx.fillText.mockClear();
      act(() => {
        vi.advanceTimersByTime(21_000);
      });

      expect(fakeCtx.fillText).toHaveBeenCalledWith(
        "张明远 · 2027-01-01 09:06 · mem-001 · desktop",
        0,
        0,
      );
    } finally {
      vi.useRealTimers();
      HTMLCanvasElement.prototype.getContext = origGetContext;
      HTMLCanvasElement.prototype.toDataURL = origToDataUrl;
    }
  });

  it("restores enterprise session displayName and email from Hub getAuthSession instead of falling back to external ID", async () => {
    const fakeBridge: HostBridge = {
      ...hostBridge,
      isDesktop: true,
      isHostedWeb: false,
      readLastProfile: () => ({
        serverUrl: "https://hub.acme.local",
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: "ent-1",
        enterpriseName: "Acme Corp",
        mode: "live",
        authMode: "required",
        user: { id: "mem-1", username: "local:emp_10086" },
      }),
      writeLastProfile: vi.fn(),
      readAuthToken: vi.fn(async () => "ent-token-1"),
      writeAuthToken: vi.fn(async () => {}),
      clearAuthToken: vi.fn(async () => {}),
      subscribeCrossTabSignOut: vi.fn(() => () => {}),
    };

    const fakeApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId: "ent-1",
          enterpriseName: "Acme Corp",
        },
      })),
      getEnterpriseInstanceProvisionStatus: vi.fn(async () => ({
        state: "READY" as const,
        bound: true,
      })),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: {
          userId: "mem-1",
          username: "local:emp_10086",
          locationEnabled: false,
        },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId: "ent-1",
          enterpriseName: "Acme Corp",
          policyState: "active",
        },
      })),
      getAuthSession: vi.fn(async () => ({
        user: {
          id: "mem-1",
          username: "local:emp_10086",
          displayName: "周明远",
          email: "mingyuan@acme.local",
        },
      })),
    } as unknown as WorkspaceApi;

    function SessionProbe() {
      const { phase, session } = useAuth();
      return (
        <div>
          <span data-testid="phase">{phase}</span>
          <span data-testid="display-name">{session?.user?.displayName ?? ""}</span>
          <span data-testid="email">{session?.user?.email ?? ""}</span>
        </div>
      );
    }

    render(
      <AuthProvider bridge={fakeBridge} createHttpApi={() => fakeApi}>
        <SessionProbe />
      </AuthProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("phase").textContent).toBe("authenticated");
    });
    expect(screen.getByTestId("display-name").textContent).toBe("周明远");
    expect(screen.getByTestId("email").textContent).toBe("mingyuan@acme.local");
  });
});
