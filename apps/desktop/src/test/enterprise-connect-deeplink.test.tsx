import { describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import { AuthProvider, useAuth } from "../stores/auth";
import type { DeepLinkRouteEvent, HostBridge } from "../lib/host-bridge";
import type { AuthConfigResponse } from "../lib/types";
import type { WorkspaceApi } from "../lib/api-client";

function makeEnterpriseConfig(name = "星辰科技"): AuthConfigResponse {
  return {
    mode: "required",
    serverKind: "enterprise",
    space: {
      spaceKind: "enterprise",
      enterpriseId: "ent-1",
      enterpriseName: name,
    },
  };
}

function makeFakeApi(config: AuthConfigResponse): WorkspaceApi {
  return {
    getAuthConfig: vi.fn().mockResolvedValue(config),
    getClientBootstrap: vi.fn().mockResolvedValue({}),
  } as unknown as WorkspaceApi;
}

function AuthStateProbe() {
  const { phase, probedServerUrl, probedConfig, errorCode } = useAuth();
  return (
    <div>
      <span data-testid="phase">{phase}</span>
      <span data-testid="server-url">{probedServerUrl}</span>
      <span data-testid="enterprise-name">{probedConfig?.space.enterpriseName ?? ""}</span>
      <span data-testid="error-code">{errorCode ?? ""}</span>
    </div>
  );
}

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    isDesktop: true,
    isHostedWeb: false,
    readPrefs: vi.fn().mockResolvedValue({}),
    writePrefs: vi.fn().mockResolvedValue(undefined),
    readLastProfile: vi.fn().mockReturnValue(null),
    writeLastProfile: vi.fn(),
    clearLastProfile: vi.fn(),
    readSecret: vi.fn().mockResolvedValue(null),
    writeSecret: vi.fn().mockResolvedValue(undefined),
    deleteSecret: vi.fn().mockResolvedValue(undefined),
    readAuthToken: vi.fn().mockResolvedValue(null),
    writeAuthToken: vi.fn().mockResolvedValue(undefined),
    deleteAuthToken: vi.fn().mockResolvedValue(undefined),
    subscribeCrossTabSignOut: vi.fn().mockReturnValue(() => {}),
    notifyCrossTabSignOut: vi.fn(),
    ...overrides,
  } as unknown as HostBridge;
}

describe("Desktop botseat://app/v1/enterprise/connect deep link", () => {
  it("auto-probes enterprise Hub and lands on credentials screen on cold start", async () => {
    const createHttpApi = vi.fn().mockReturnValue(makeFakeApi(makeEnterpriseConfig("星辰科技")));
    const bridge = makeBridge({
      takePendingDeepLink: vi.fn(async (filter?: (r: DeepLinkRouteEvent) => boolean) => {
        const route: DeepLinkRouteEvent = {
          route: "enterpriseConnect",
          hubUrl: "https://hub.acme.local",
          enterpriseSlug: "acme",
          enterpriseName: "星辰科技",
        };
        return !filter || filter(route) ? route : null;
      }),
      subscribeDeepLink: vi.fn().mockReturnValue(() => {}),
    });

    render(
      <AuthProvider bridge={bridge} createHttpApi={createHttpApi}>
        <AuthStateProbe />
      </AuthProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("phase").textContent).toBe("credentials");
    });
    expect(screen.getByTestId("server-url").textContent).toBe("https://hub.acme.local");
    expect(screen.getByTestId("enterprise-name").textContent).toBe("星辰科技");
    expect(createHttpApi).toHaveBeenCalledWith(
      "https://hub.acme.local",
      expect.any(Function),
      expect.any(Function),
    );
  });

  it("handles live enterpriseConnect deep link while app is already open", async () => {
    let listener: ((route: DeepLinkRouteEvent) => void) | null = null;
    const createHttpApi = vi.fn().mockReturnValue(makeFakeApi(makeEnterpriseConfig("星河集团")));
    const bridge = makeBridge({
      takePendingDeepLink: vi.fn().mockResolvedValue(null),
      subscribeDeepLink: vi.fn((cb) => {
        listener = cb;
        return () => {
          listener = null;
        };
      }),
    });

    render(
      <AuthProvider bridge={bridge} createHttpApi={createHttpApi}>
        <AuthStateProbe />
      </AuthProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("phase").textContent).toBe("welcome");
    });

    act(() => {
      listener?.({
        route: "enterpriseConnect",
        hubUrl: "https://hub.galaxy.local/",
        enterpriseSlug: "galaxy",
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("phase").textContent).toBe("credentials");
    });
    expect(screen.getByTestId("server-url").textContent).toBe("https://hub.galaxy.local");
    expect(screen.getByTestId("enterprise-name").textContent).toBe("星河集团");
  });
});
