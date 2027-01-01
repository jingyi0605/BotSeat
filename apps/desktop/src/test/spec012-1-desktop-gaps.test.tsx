import { describe, expect, it, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { GAPS_EN_US, GAPS_ZH_CN } from "../i18n/desktop-gaps";
import { createDictateGesture } from "../lib/dictate-gesture";
import {
  BOTSEAT_API_PROTOCOL_VERSION,
  botSeatCompatibility,
  compareBotSeatVersions,
  parseProtocolVersion,
} from "../lib/version-compatibility";
import { VersionMismatchBanner } from "../app/VersionMismatchBanner";
import {
  computeVirtualWindow,
  VIRTUAL_TIMELINE_THRESHOLD,
} from "../features/chat/useVirtualWindow";
import {
  MessageReactions,
  isReactionSupportedForMessage,
  parseMessageReactions,
} from "../features/chat/MessageReactions";
import { ServerActivityRow } from "../features/settings/ServerActivityRow";
import { LocationSharingRow } from "../features/settings/LocationSharingRow";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { createPluginTemplate } from "../features/plugins/PluginStudio";
import { catalogEntries } from "../features/plugins/PluginSourcesPanel";
import { readExternalCalendarSelection } from "../features/outcomes/external-calendar";
import { BotSeatApiError, type WorkspaceApi } from "../lib/api-client";
import type { HostBridge } from "../lib/host-bridge";
import type { ChatMessage } from "../lib/types";
import { TooltipProvider } from "../components/ui";

function makeMockBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    isDesktop: true,
    isHostedWeb: false,
    readAuthToken: vi.fn().mockResolvedValue(null),
    writeAuthToken: vi.fn().mockResolvedValue(undefined),
    deleteAuthToken: vi.fn().mockResolvedValue(undefined),
    openSystemSettings: vi.fn().mockResolvedValue(undefined),
    hostLocationFix: vi.fn().mockResolvedValue({
      latitude: 31.2304,
      longitude: 121.4737,
      accuracyMeters: 25,
    }),
    ...overrides,
  } as unknown as HostBridge;
}

describe("Spec 012.1 — i18n parity", () => {
  it("defines every GAPS_ZH_CN key in GAPS_EN_US with non-empty strings", () => {
    const zhKeys = Object.keys(GAPS_ZH_CN) as Array<keyof typeof GAPS_ZH_CN>;
    const enKeys = Object.keys(GAPS_EN_US) as Array<keyof typeof GAPS_EN_US>;
    expect(enKeys.sort()).toEqual(zhKeys.sort());
    for (const k of zhKeys) {
      expect(GAPS_ZH_CN[k].trim().length).toBeGreaterThan(0);
      expect(GAPS_EN_US[k].trim().length).toBeGreaterThan(0);
    }
  });
});

describe("Spec 012.1 — Version compatibility & VersionMismatchBanner", () => {
  it("evaluates semver and protocol compatibility accurately", () => {
    expect(parseProtocolVersion("0")).toBe(0);
    expect(parseProtocolVersion("v0")).toBe(0);
    expect(parseProtocolVersion("2")).toBe(2);
    expect(parseProtocolVersion("bad")).toBeNull();

    expect(compareBotSeatVersions("0.1.0-beta.1", "0.1.0")).toBeLessThan(0);
    expect(compareBotSeatVersions("0.2.0", "0.1.9")).toBeGreaterThan(0);

    expect(
      botSeatCompatibility("0.1.0", "0.1.0", BOTSEAT_API_PROTOCOL_VERSION),
    ).toBe("compatible");

    expect(
      botSeatCompatibility("0.1.0-beta.1", "0.1.0-beta.1", BOTSEAT_API_PROTOCOL_VERSION, {
        minimumClientVersion: "0.1.0-0",
        maximumClientVersionExclusive: "0.2.0-0",
      }),
    ).toBe("compatible");

    expect(
      botSeatCompatibility("0.1.0", "0.1.2", BOTSEAT_API_PROTOCOL_VERSION, {
        minimumClientVersion: "0.1.0",
        maximumClientVersionExclusive: "2.0.0",
      }),
    ).toBe("update-recommended");

    expect(
      botSeatCompatibility("0.1.0", "0.2.0", BOTSEAT_API_PROTOCOL_VERSION, {
        minimumClientVersion: "0.2.0",
        maximumClientVersionExclusive: "2.0.0",
      }),
    ).toBe("client-update-required");

    expect(
      botSeatCompatibility("2.1.0", "0.1.0", BOTSEAT_API_PROTOCOL_VERSION, {
        minimumClientVersion: "0.1.0",
        maximumClientVersionExclusive: "2.0.0",
      }),
    ).toBe("server-update-required");

    expect(
      botSeatCompatibility("0.1.0", "0.1.0", BOTSEAT_API_PROTOCOL_VERSION + 1),
    ).toBe("client-update-required");

    expect(botSeatCompatibility("invalid", "0.1.0", 0)).toBe("unknown");
  });

  it("renders banner on client-update-required and hides on compatible / Hosted Web / Enterprise", async () => {
    const onOpenUpdates = vi.fn();
    const api = {
      getSystemVersion: vi.fn().mockResolvedValue({
        releaseVersion: "0.5.0",
        apiProtocolVersion: "0",
        minimumClientVersion: "0.5.0",
        maximumClientVersionExclusive: "2.0.0",
        recommendedClientVersion: "0.5.0",
        updateChannel: "stable",
        serverKind: "personal",
        instanceCapabilities: [],
      }),
      getSystemUpdate: vi.fn().mockResolvedValue({
        currentVersion: "0.5.0",
        agentAvailable: false,
        updateChannel: "stable",
      }),
    } as unknown as WorkspaceApi;

    const bridge = makeMockBridge();

    // Hidden on Hosted Web
    const hosted = render(
      <VersionMismatchBanner
        api={api}
        bridge={bridge}
        locale="zh-CN"
        isHostedWeb={true}
        isEnterprise={false}
        onOpenUpdates={onOpenUpdates}
        clientVersionOverride="0.1.0"
      />,
    );
    expect(hosted.queryByTestId("version-mismatch-banner")).toBeNull();
    hosted.unmount();

    // Hidden on Enterprise
    const ent = render(
      <VersionMismatchBanner
        api={api}
        bridge={bridge}
        locale="zh-CN"
        isHostedWeb={false}
        isEnterprise={true}
        onOpenUpdates={onOpenUpdates}
        clientVersionOverride="0.1.0"
      />,
    );
    expect(ent.queryByTestId("version-mismatch-banner")).toBeNull();
    ent.unmount();

    // Visible on desktop personal space when incompatible
    render(
      <VersionMismatchBanner
        api={api}
        bridge={bridge}
        locale="zh-CN"
        isHostedWeb={false}
        isEnterprise={false}
        onOpenUpdates={onOpenUpdates}
        clientVersionOverride="0.1.0"
      />,
    );

    const banner = await screen.findByTestId("version-mismatch-banner");
    expect(banner.getAttribute("data-compatibility")).toBe("client-update-required");
    expect(banner.textContent).toContain("0.1.0");
    expect(banner.textContent).toContain("0.5.0");

    fireEvent.click(screen.getByText(GAPS_ZH_CN.versionMismatchDetails));
    expect(onOpenUpdates).toHaveBeenCalledTimes(1);
  });
});

describe("Spec 012.1 — Fn dictation gesture state machine", () => {
  it("supports hold-to-talk and double-tap hands-free modes", () => {
    vi.useFakeTimers();
    let recState = "idle";
    let startedAt = 0;
    const start = vi.fn(() => {
      recState = "recording";
      startedAt = Date.now();
    });
    const stop = vi.fn(() => {
      recState = "idle";
    });
    const cancel = vi.fn(() => {
      recState = "idle";
    });
    const gesture = createDictateGesture({
      state: () => recState,
      active: () => recState === "recording" || recState === "requesting",
      start,
      stop,
      cancel,
      elapsedMs: () => Date.now() - startedAt,
    });

    // Hold >= 300ms then release -> stop & transcribe
    gesture.press();
    expect(start).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(500);
    gesture.release();
    expect(stop).toHaveBeenCalledTimes(1);
    expect(cancel).not.toHaveBeenCalled();

    // Double-tap within 300ms -> locks hands-free; next press stops
    start.mockClear();
    stop.mockClear();
    gesture.press();
    vi.advanceTimersByTime(100);
    gesture.release();
    vi.advanceTimersByTime(120);
    gesture.press();
    gesture.release();
    expect(stop).not.toHaveBeenCalled();

    // Next press ends hands-free recording after min recording duration
    vi.advanceTimersByTime(600);
    gesture.press();
    expect(stop).toHaveBeenCalledTimes(1);

    gesture.reset();
    vi.useRealTimers();
  });
});

describe("Spec 012.1 — Virtualized timeline window math", () => {
  it("slices large timelines to viewport + overscan and preserves sticky bottom", () => {
    expect(VIRTUAL_TIMELINE_THRESHOLD).toBe(120);

    const mid = computeVirtualWindow({
      count: 1000,
      scrollTop: 500 * 80,
      viewportHeight: 640,
      overscanItems: 8,
      sizeAt: () => 80,
      followBottom: false,
    });
    expect(mid.start).toBe(492);
    expect(mid.end).toBe(516);
    expect(mid.padTop).toBe(492 * 80);
    expect(mid.padBottom).toBe((1000 - 516) * 80);
    expect(mid.totalHeight).toBe(80_000);

    const bottom = computeVirtualWindow({
      count: 1000,
      scrollTop: 0,
      viewportHeight: 640,
      overscanItems: 8,
      sizeAt: () => 80,
      followBottom: true,
    });
    expect(bottom.end).toBe(1000);
    expect(bottom.padBottom).toBe(0);
    expect(bottom.end - bottom.start).toBeLessThan(30);
  });
});

describe("Spec 012.1 — Message emoji reactions", () => {
  it("parses reactions, highlights current user, toggles on click, and excludes system messages", () => {
    const parsed = parseMessageReactions(
      { reactions: { "👍": ["user-1", "bot:abc"], "🎉": ["bot:abc"] } },
      "user-1",
    );
    expect(parsed).toHaveLength(2);
    expect(parsed[0]).toMatchObject({ emoji: "👍", count: 2, reactedByMe: true });
    expect(parsed[1]).toMatchObject({ emoji: "🎉", count: 1, reactedByMe: false });

    const sysMsg = {
      id: "m1",
      channelId: "c1",
      senderKind: "system",
      senderName: "system",
      content: "hi",
      createdAt: new Date().toISOString(),
    } as ChatMessage;
    const goalNotif = {
      id: "m2",
      channelId: "c1",
      senderKind: "bot",
      senderName: "bot",
      content: "goal",
      createdAt: new Date().toISOString(),
      metadata: { goalNotification: true },
    } as ChatMessage;
    const botMsg = {
      id: "m3",
      channelId: "c1",
      senderKind: "bot",
      senderName: "bot",
      content: "hello",
      createdAt: new Date().toISOString(),
    } as ChatMessage;

    expect(isReactionSupportedForMessage(sysMsg)).toBe(false);
    expect(isReactionSupportedForMessage(goalNotif)).toBe(false);
    expect(isReactionSupportedForMessage(botMsg)).toBe(true);

    const onToggle = vi.fn();
    render(
      <MessageReactions
        reactions={parsed}
        align="left"
        onToggle={onToggle}
      />,
    );
    const thumbs = screen.getByTestId("reaction-pill-👍");
    expect(thumbs.getAttribute("data-reacted")).toBe("true");
    fireEvent.click(thumbs);
    expect(onToggle).toHaveBeenCalledWith("👍");
  });
});

describe("Spec 012.1 — ServerActivityRow", () => {
  it("renders CPU/RAM/Disk usage with server telemetry values", async () => {
    const api = {
      getSystemActivity: vi.fn().mockResolvedValue({
        activeRuns: 0,
        activeRounds: 0,
        queuedJobs: 0,
        cpuPercent: 42.3,
        memoryPercent: 75.0,
        diskPercent: 92.5,
        sampledAt: new Date().toISOString(),
      }),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <ServerActivityRow api={api} locale="en-US" />
      </TooltipProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("server-activity-metrics").textContent).toBe(
        "CPU 42% · Memory 75% · Disk 93%",
      );
    });
    expect(screen.getByText("0 running · 0 queued")).toBeTruthy();
  });

  it("explains missing telemetry instead of rendering empty gauges", async () => {
    const api = {
      getSystemActivity: vi.fn().mockResolvedValue({
        activeRuns: 1,
        activeRounds: 0,
        queuedJobs: 2,
        cpuPercent: null,
        memoryPercent: null,
        diskPercent: null,
        sampledAt: new Date().toISOString(),
      }),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <ServerActivityRow api={api} locale="zh-CN" />
      </TooltipProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("server-activity-metrics").textContent).toBe(
        "该服务器暂不提供资源占用数据",
      );
    });
    expect(screen.getByText("1 个任务运行中 · 2 个排队")).toBeTruthy();
    expect(screen.queryByText(/CPU/)).toBeNull();
  });

  it("shows an error with retry when activity cannot be loaded", async () => {
    const api = {
      getSystemActivity: vi.fn().mockRejectedValue(new Error("boom")),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <ServerActivityRow api={api} locale="en-US" />
      </TooltipProvider>,
    );
    expect(await screen.findByText(/Couldn't load/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
  });
});

describe("Spec 012.1 — LocationSharingRow", () => {
  it("hides section when server returns 404 location_disabled", async () => {
    let rejectRequest!: (err: unknown) => void;
    const api = {
      getLocationState: vi.fn().mockImplementation(
        () =>
          new Promise((_resolve, reject) => {
            rejectRequest = reject;
          }),
      ),
    } as unknown as WorkspaceApi;

    const { container } = render(
      <LocationSharingRow
        api={api}
        bridge={makeMockBridge()}
        locale="zh-CN"
        isHostedWeb={false}
      />,
    );

    expect(container.firstChild).toBeNull();

    await waitFor(() => {
      expect(api.getLocationState).toHaveBeenCalledTimes(1);
    });

    await act(async () => {
      rejectRequest(
        new BotSeatApiError({
          code: "location_disabled",
          message: "disabled",
          status: 404,
        }),
      );
      await Promise.resolve();
    });

    expect(screen.queryByText(GAPS_ZH_CN.settingsSectionPrivacy)).toBeNull();
    expect(screen.queryByText(GAPS_ZH_CN.settingsLocationTitle)).toBeNull();
    expect(screen.queryByText(GAPS_ZH_CN.settingsLocationServerDisabledDesc)).toBeNull();
    expect(container.firstChild).toBeNull();
  });

  it("opens Windows location privacy settings after a denial", async () => {
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    try {
      const api = {
        getLocationState: vi.fn().mockResolvedValue({ sharing: { enabled: true }, location: null }),
        putUserLocation: vi.fn(),
      } as unknown as WorkspaceApi;
      const bridge = makeMockBridge({
        hostLocationFix: vi.fn().mockRejectedValue({ code: "PERMISSION_DENIED" }),
      });
      render(<LocationSharingRow api={api} bridge={bridge} locale="en-US" isHostedWeb={false} />);
      fireEvent.click(await screen.findByText(GAPS_EN_US.settingsLocationUpdateNow));
      await screen.findByText(GAPS_EN_US.settingsLocationWindowsDenied);
      fireEvent.click(screen.getByText(GAPS_EN_US.settingsLocationOpenSystemSettings));
      expect(bridge.openSystemSettings).toHaveBeenCalledWith("location");
    } finally {
      platform.mockRestore();
    }
  });

  it("toggles sharing with expectedRevision and updates location", async () => {
    const rev1 = "01950000-0000-7000-8000-000000000001";
    const rev2 = "01950000-0000-7000-8000-000000000002";
    const api = {
      getLocationState: vi.fn().mockResolvedValue({
        sharing: { enabled: false, revision: rev1 },
        location: null,
      }),
      updateLocationSharing: vi.fn().mockResolvedValue({
        sharing: { enabled: true, revision: rev2 },
        location: null,
      }),
      putUserLocation: vi.fn().mockResolvedValue({
        sharing: { enabled: true, revision: rev2 },
        location: {
          latitude: 31.2304,
          longitude: 121.4737,
          accuracyMeters: 25,
          capturedAt: new Date().toISOString(),
          device: "computer",
        },
      }),
      clearUserLocation: vi.fn().mockResolvedValue({
        sharing: { enabled: true, revision: rev2 },
        location: null,
      }),
    } as unknown as WorkspaceApi;

    render(
      <LocationSharingRow
        api={api}
        bridge={makeMockBridge()}
        locale="en-US"
        isHostedWeb={false}
      />,
    );

    const toggle = await screen.findByRole("switch");
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(api.updateLocationSharing).toHaveBeenCalledWith({
        enabled: true,
        expectedRevision: rev1,
      });
    });

    const updateBtn = await screen.findByText(GAPS_EN_US.settingsLocationUpdateNow);
    fireEvent.click(updateBtn);
    await waitFor(() => {
      expect(api.putUserLocation).toHaveBeenCalledWith(
        expect.objectContaining({
          sharingRevision: rev2,
          fix: expect.objectContaining({
            latitude: 31.2304,
            longitude: 121.4737,
            device: "computer",
          }),
        }),
      );
    });
  });
});

describe("Spec 012.1 — ExternalCalendarOverlayRow", () => {
  beforeEach(() => {
    const store = new Map<string, string>();
    const fakeStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, String(v));
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
      clear: () => store.clear(),
      key: (i: number) => Array.from(store.keys())[i] ?? null,
      get length() {
        return store.size;
      },
    };
    Object.defineProperty(globalThis, "localStorage", {
      value: fakeStorage,
      configurable: true,
    });
    Object.defineProperty(window, "localStorage", {
      value: fakeStorage,
      configurable: true,
    });
  });

  it("applies the primary calendar and persists overlay changes from Calendar settings", async () => {
    const api = Object.assign(new DemoWorkspaceApi("personal"), {
      listExternalCalendarEvents: vi.fn().mockResolvedValue({ items: [] }),
      getPluginManagement: vi.fn().mockResolvedValue({
        installations: [],
        connections: [
          {
            id: "conn-gcal-1",
            pluginKey: "google-calendar",
            accountLabel: "Alice Google",
            status: "ready",
            lastError: null,
            values: {},
            secretsConfigured: {},
            deviceLink: null,
          },
        ],
        drafts: [],
        sources: [],
      }),
      listExternalCalendars: vi.fn().mockResolvedValue({
        calendars: [
          { id: "alice@example.com", name: "Alice", primary: true },
          { id: "work@example.com", name: "Work", primary: false },
        ],
      }),
    });
    render(
      <OutcomesView initialTab="goalCalendar" api={api} locale="en-US" enterprisePaused={false} />,
    );
    const trigger = screen.getByRole("button", { name: "Calendar settings" });
    expect(api.getPluginManagement).not.toHaveBeenCalled();
    fireEvent.click(trigger);
    const account = screen.getByRole("combobox", { name: "External Google Calendar overlay" });
    await waitFor(() => expect(account).toBeEnabled());
    fireEvent.click(account);
    fireEvent.click(await screen.findByRole("option", { name: "Alice Google" }));
    await waitFor(() => {
      expect(api.listExternalCalendars).toHaveBeenCalledWith("conn-gcal-1");
      expect(readExternalCalendarSelection()).toEqual({
        connectionId: "conn-gcal-1",
        calendarId: "alice@example.com",
        busyOnly: false,
      });
    });
    fireEvent.click(screen.getByRole("combobox", { name: "Calendar to overlay" }));
    fireEvent.click(await screen.findByRole("option", { name: "Work" }));
    fireEvent.click(screen.getByRole("switch", { name: "Show as busy only" }));
    await waitFor(() => expect(api.listExternalCalendarEvents).toHaveBeenLastCalledWith(
      expect.objectContaining({ connectionId: "conn-gcal-1", calendarId: "work@example.com", busyOnly: true }),
    ));
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(trigger).toHaveFocus());
    fireEvent.click(trigger);
    await waitFor(() => expect(screen.getByLabelText("Calendar to overlay")).toHaveTextContent("Work"));
    expect(screen.getByRole("switch", { name: "Show as busy only" })).toBeChecked();
  });
});

describe("Spec 012.1 — PluginStudio & PluginSourcesPanel helpers", () => {
  it("generates valid plugin templates for all 4 modes and parses source catalogs", () => {
    for (const mode of ["skills", "remote-mcp", "packaged-mcp", "hybrid"] as const) {
      const tpl = createPluginTemplate(mode, `demo-${mode}`);
      expect(tpl.schemaVersion).toBe(1);
      expect(tpl.key).toBe(`demo-${mode}`);
    }

    const fromArray = catalogEntries([
      { key: "p1", name: "Plugin 1", version: "1.0.0", manifest: { key: "p1" } },
      { key: "p2", name: { en: "Plugin 2" }, packageUrl: "https://example.com/p2.zip" },
    ]);
    expect(fromArray).toHaveLength(2);
    expect(fromArray[0]).toMatchObject({ key: "p1", name: "Plugin 1" });
    expect(fromArray[1]).toMatchObject({
      key: "p2",
      name: "Plugin 2",
      packageUrl: "https://example.com/p2.zip",
    });

    const fromObject = catalogEntries({
      plugins: [{ manifest: { key: "p3", name: "Plugin 3" } }],
    });
    expect(fromObject).toHaveLength(1);
    expect(fromObject[0].key).toBe("p3");
  });
});
