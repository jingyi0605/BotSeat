import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  DesktopUpdateBadge,
  DesktopUpdateCard,
  DesktopUpdateDialog,
} from "../features/updates/DesktopUpdateNotice";
import {
  clientUpdateFailure,
  localizeDesktopUpdateMessage,
  useAccountMenuUpdate,
} from "../features/updates/desktopUpdate";
import { UpdatesSection } from "../features/settings/UpdatesSection";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { DesktopUpdateSnapshot, HostBridge } from "../lib/host-bridge";

const snapshot = (extra: Partial<DesktopUpdateSnapshot> = {}): DesktopUpdateSnapshot => ({
  currentVersion: "0.1.0-beta.6",
  latestVersion: null,
  status: "idle",
  progress: null,
  message: null,
  failureKind: null,
  track: "beta",
  ...extra,
});

function fakeBridge(initial: DesktopUpdateSnapshot) {
  const listeners = new Set<(next: DesktopUpdateSnapshot) => void>();
  const notify = (next: DesktopUpdateSnapshot) => listeners.forEach((cb) => cb(next));
  let current = initial;
  const bridge = {
    isDesktop: true,
    desktopUpdateStatus: vi.fn(async () => ({
      currentVersion: current.currentVersion,
      track: current.track,
      configured: true,
      snapshot: current,
    })),
    subscribeDesktopUpdateChanged: vi.fn((cb: (next: DesktopUpdateSnapshot) => void) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    }),
    desktopUpdateCheck: vi.fn(async (trackOverride?: "stable" | "beta") => {
      const track = trackOverride ?? current.track;
      current = snapshot({ status: "available", latestVersion: "0.1.0-beta.7", track });
      notify(current);
      return { currentVersion: "0.1.0-beta.6", track, available: true, notesTruncated: false };
    }),
    desktopUpdateSetTrack: vi.fn(async (track: "stable" | "beta") => {
      current = { ...current, track };
      notify(current);
      return track;
    }),
    desktopUpdateDownload: vi.fn().mockResolvedValue("0.1.0-beta.7"),
    desktopUpdateInstall: vi.fn().mockResolvedValue(true),
    desktopUpdateReleaseNotes: vi.fn().mockResolvedValue({
      version: "0.1.0-beta.7",
      notes: "## Fixes\n- Faster updates",
      url: "https://github.com/jingyi0605/BotSeat/releases/tag/v0.1.0-beta.7",
    }),
  } as unknown as HostBridge;
  const emit = (next: DesktopUpdateSnapshot) => {
    current = next;
    act(() => notify(next));
  };
  return { bridge, emit };
}

function AccountHarness({ bridge }: { bridge: HostBridge }) {
  const update = useAccountMenuUpdate(bridge, true, "zh-CN");
  return (
    <div>
      <button type="button" data-testid="open-menu" onClick={() => update.onOpenChange(true)}>
        menu
      </button>
      <DesktopUpdateBadge
        snapshot={update.snapshot}
        locale="zh-CN"
        descriptionId="update-desc"
        description={update.description}
      />
      {update.hasUpdate && update.snapshot ? (
        <DesktopUpdateCard
          snapshot={update.snapshot}
          locale="zh-CN"
          startingDownload={update.startingDownload}
          onUpdate={() => void update.download()}
        />
      ) : null}
      {update.error ? <p role="alert">{update.error}</p> : null}
      <DesktopUpdateDialog bridge={bridge} locale="zh-CN" enabled />
    </div>
  );
}

describe("lower-left desktop update badge", () => {
  it("shows OutcomeGo's badge and card copy for an available update and starts the download", async () => {
    const { bridge } = fakeBridge(snapshot({ status: "available", latestVersion: "0.1.0-beta.7" }));
    render(<AccountHarness bridge={bridge} />);
    const badge = await screen.findByTestId("sidebar-update-tag");
    expect(badge).toHaveTextContent("更新");
    expect(badge).toHaveAttribute("data-desktop-update-badge", "available");
    expect(document.getElementById("update-desc")).toHaveTextContent("有可用的 BotSeat 更新。");
    const card = screen.getByTestId("sidebar-update-card");
    expect(card).toHaveTextContent("有可用更新");
    expect(card).toHaveTextContent("BotSeat 0.1.0-beta.7");
    fireEvent.click(screen.getByRole("button", { name: /下载更新/ }));
    await waitFor(() => expect(bridge.desktopUpdateDownload).toHaveBeenCalledTimes(1));
  });

  it("follows download progress, then opens the restart dialog and installs", async () => {
    const { bridge, emit } = fakeBridge(snapshot({ status: "available", latestVersion: "0.1.0-beta.7" }));
    render(<AccountHarness bridge={bridge} />);
    await screen.findByTestId("sidebar-update-tag");

    emit(snapshot({ status: "downloading", latestVersion: "0.1.0-beta.7", progress: 42 }));
    expect(screen.getByTestId("sidebar-update-tag")).toHaveTextContent("42%");
    expect(screen.getByTestId("sidebar-update-card")).toHaveTextContent("正在下载更新");
    expect(screen.getByTestId("sidebar-update-card")).toHaveTextContent("你可以继续工作");

    emit(snapshot({ status: "downloading", latestVersion: "0.1.0-beta.7", progress: null }));
    expect(screen.getByTestId("sidebar-update-tag")).toHaveTextContent("正在更新");
    expect(screen.getByTestId("sidebar-update-card")).toHaveTextContent("正在准备…");

    emit(snapshot({ status: "downloaded", latestVersion: "0.1.0-beta.7", progress: 100 }));
    expect(screen.getByTestId("sidebar-update-tag")).toHaveTextContent("重启");
    expect(screen.getByTestId("sidebar-update-card")).toHaveTextContent("可以重启");
    expect(await screen.findByText("更新已就绪")).toBeInTheDocument();
    expect(
      screen.getByText("重启以完成安装 BotSeat 0.1.0-beta.7。你的机器人和工作内容都会保持原样。"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("desktop-update-restart"));
    await waitFor(() => expect(bridge.desktopUpdateInstall).toHaveBeenCalledTimes(1));
  });

  it("checks for updates when the account menu opens while the updater is idle", async () => {
    const { bridge } = fakeBridge(snapshot());
    render(<AccountHarness bridge={bridge} />);
    await waitFor(() => expect(bridge.desktopUpdateStatus).toHaveBeenCalled());
    expect(screen.queryByTestId("sidebar-update-tag")).toBeNull();
    fireEvent.click(screen.getByTestId("open-menu"));
    await waitFor(() => expect(bridge.desktopUpdateCheck).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("sidebar-update-tag")).toHaveTextContent("更新");
  });

  it("hides the badge when the update failed or the client is current", async () => {
    const { bridge, emit } = fakeBridge(snapshot({ status: "available", latestVersion: "0.1.0-beta.7" }));
    render(<AccountHarness bridge={bridge} />);
    await screen.findByTestId("sidebar-update-tag");
    emit(snapshot({ status: "error", failureKind: "download-failed", latestVersion: "0.1.0-beta.7" }));
    expect(screen.queryByTestId("sidebar-update-tag")).toBeNull();
    emit(snapshot({ status: "up-to-date", message: "You’re up to date" }));
    expect(screen.queryByTestId("sidebar-update-tag")).toBeNull();
  });
});

describe("desktop update copy", () => {
  it("translates host status messages and failure summaries", () => {
    expect(localizeDesktopUpdateMessage("You’re up to date", "zh-CN")).toBe("已是最新版本");
    expect(
      localizeDesktopUpdateMessage("No published desktop release is available yet.", "zh-CN"),
    ).toBe("尚未发布可用的桌面端版本。");
    expect(localizeDesktopUpdateMessage("Downloading 37%", "zh-CN")).toBe("正在下载 37%");
    expect(
      clientUpdateFailure(
        snapshot({
          status: "error",
          failureKind: "feed-http-status",
          message: "The update service returned HTTP 503. Try again in a few minutes.",
        }),
        "zh-CN",
      ),
    ).toBe("更新服务器拒绝了该请求。 更新服务返回了 HTTP 503，请几分钟后重试。");
    expect(
      clientUpdateFailure(
        snapshot({
          status: "error",
          failureKind: "signature-invalid",
          message: "The downloaded update failed signature verification and was not installed.",
        }),
        "zh-CN",
      ),
    ).toBe("下载的更新未通过签名验证，因此未安装。");
  });
});

describe("Settings → Updates desktop row", () => {
  it("offers release notes and the update button when an update is available", async () => {
    const { bridge } = fakeBridge(snapshot({ status: "available", latestVersion: "0.1.0-beta.7" }));
    render(<UpdatesSection bridge={bridge} locale="zh-CN" isHostedWeb={false} isEnterprise={false} />);
    const row = await screen.findByTestId("settings-desktop-update-row");
    await waitFor(() => expect(row).toHaveTextContent("桌面端 0.1.0-beta.7 可用"));
    expect(row).toHaveTextContent("桌面应用 0.1.0-beta.6");
    expect(screen.getByRole("button", { name: "更新桌面端" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "查看更新内容" }));
    expect(await screen.findByText("更新内容")).toBeInTheDocument();
    expect(screen.getByText("版本 0.1.0-beta.7")).toBeInTheDocument();
    expect(await screen.findByText("Faster updates")).toBeInTheDocument();
  });

  it("shows download progress on the update button", async () => {
    const { bridge, emit } = fakeBridge(snapshot({ status: "available", latestVersion: "0.1.0-beta.7" }));
    render(<UpdatesSection bridge={bridge} locale="zh-CN" isHostedWeb={false} isEnterprise={false} />);
    const row = await screen.findByTestId("settings-desktop-update-row");
    await waitFor(() => expect(row).toHaveTextContent("桌面端 0.1.0-beta.7 可用"));
    emit(
      snapshot({
        status: "downloading",
        latestVersion: "0.1.0-beta.7",
        progress: 64,
        message: "Downloading 64%",
      }),
    );
    expect(screen.getByRole("button", { name: /正在下载 64%/ })).toBeDisabled();
  });

  it("shows the up-to-date state with a check button", async () => {
    const { bridge } = fakeBridge(snapshot({ status: "up-to-date", message: "You’re up to date" }));
    render(<UpdatesSection bridge={bridge} locale="zh-CN" isHostedWeb={false} isEnterprise={false} />);
    const row = await screen.findByTestId("settings-desktop-update-row");
    await waitFor(() => expect(row).toHaveTextContent("已是最新版本"));
    fireEvent.click(screen.getByRole("button", { name: "检查更新" }));
    await waitFor(() => expect(bridge.desktopUpdateCheck).toHaveBeenCalledTimes(1));
  });

  it("reconciles local desktop track with a beta server channel and checks on beta", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.putUpdateChannel("beta");
    const { bridge } = fakeBridge(
      snapshot({
        currentVersion: "0.1.0-beta.8",
        status: "up-to-date",
        message: "No published desktop release is available yet.",
        track: "stable",
      }),
    );

    render(
      <UpdatesSection
        api={api}
        bridge={bridge}
        locale="zh-CN"
        isHostedWeb={false}
        isEnterprise={false}
      />,
    );

    await waitFor(() => expect(bridge.desktopUpdateSetTrack).toHaveBeenCalledWith("beta"));
    expect(screen.getByRole("button", { name: "开发版" })).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByRole("button", { name: "检查更新" }));
    await waitFor(() => expect(bridge.desktopUpdateCheck).toHaveBeenCalledWith("beta"));
    expect(await screen.findByText("桌面端 0.1.0-beta.7 可用")).toBeVisible();
  });
});
