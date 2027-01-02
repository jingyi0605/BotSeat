import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { isTauriDesktop } from "../lib/glass";
import { DesktopJobCard, DocumentJobProvider } from "../features/chat/DesktopJobCard";
import { CloudComputersSection } from "../features/settings/CloudComputersSection";
import type { DesktopJob, WorkspaceApi } from "../lib/api-client";
import { hostBridge, type DesktopHostBridgeStatusView, type HostBridge } from "../lib/host-bridge";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../lib/glass", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/glass")>()),
  isTauriDesktop: vi.fn(() => true),
}));

const job: DesktopJob = {
  state: "pending", engine: "python", fileName: "report.xlsx", script: "print(123)",
  inputs: [{ fileName: "notes.csv", sha256: "a".repeat(64), byteSize: 1 }],
};
const output = new ArrayBuffer(8);

function fixture() {
  const desktopJob = vi.fn().mockResolvedValue({ receipt: "test", job, sequence: 6 });
  const downloadAsset = vi.fn().mockResolvedValue(new Uint8Array([97]));
  const pendingDesktopJobs = vi.fn().mockResolvedValue({ ids: [] });
  const api = { desktopJob, downloadAsset, pendingDesktopJobs } as unknown as WorkspaceApi;
  const refresh = vi.fn();
  const card = (request = job, sequence = 6) => (
    <DesktopJobCard request={request} sequence={sequence} api={api} messageId="mid" locale="en-US" refresh={refresh} />
  );
  const readPrefs = vi.fn().mockResolvedValue({ localComputerControl: { scope: 5 } });
  const writePrefs = vi.fn().mockResolvedValue({});
  const bridge = { readPrefs, writePrefs } as unknown as HostBridge;
  return { desktopJob, downloadAsset, refresh, api, card, pendingDesktopJobs, bridge, readPrefs, writePrefs };
}

const hostStatus = {
  machineId: "m-1", label: "Mac", configured: true, connected: true, spaceKind: "personal",
  error: null, screenEnabled: false, screenSessionState: "idle",
  screenPermissions: { screenRecording: true, accessibility: true },
} as unknown as DesktopHostBridgeStatusView;

function stubHostBridge(status = hostStatus) {
  const bridge = hostBridge as Required<HostBridge>;
  vi.spyOn(bridge, "getHostBridgeStatus").mockResolvedValue(status);
  vi.spyOn(bridge, "subscribeHostBridgeStatus").mockReturnValue(() => {});
  vi.spyOn(bridge, "getHostMessagesPermissions").mockResolvedValue(null);
  return vi.spyOn(bridge, "setHostScreenEnabled").mockImplementation(
    async (enabled: boolean) => ({ ...status, screenEnabled: enabled }),
  );
}

function Settings({ api }: { api: WorkspaceApi }) {
  return <CloudComputersSection api={api} locale="zh-CN" isEnterprise={false} isHostedWeb={false} settings={null} />;
}

describe("Sandboxed desktop document processing", () => {
  beforeEach(() => {
    vi.mocked(isTauriDesktop).mockReturnValue(true);
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    vi.mocked(invoke).mockReset().mockResolvedValue(output);
  });
  afterEach(() => vi.restoreAllMocks());

  it("uses the shared web card and approves only the selected desktop", async () => {
    vi.mocked(isTauriDesktop).mockReturnValue(false);
    const f = fixture();
    f.desktopJob.mockResolvedValueOnce({ devices: [
      { id: "mac", name: "Studio Mac" }, { id: "win", name: "Office PC" },
    ] });
    render(f.card({ ...job, webApproval: true }));
    const question = await screen.findByText("Use “Studio Mac” to perform this action?");
    expect(question.closest(".bs-card")).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("button", { name: "Select an online computer" }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Office PC" }));
    await screen.findByText("Use “Office PC” to perform this action?");
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText(/Waiting for “Office PC”/);
    expect(f.desktopJob.mock.calls).toEqual([["mid", "devices"], ["mid", "approve", { deviceId: "win" }]]);
    expect(f.downloadAsset).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("allows declining on the web with no online computer", async () => {
    vi.mocked(isTauriDesktop).mockReturnValue(false);
    const f = fixture();
    f.desktopJob.mockResolvedValueOnce({ devices: [] });
    render(f.card({ ...job, webApproval: true }));
    await screen.findByText(/No online desktop computers/);
    expect(screen.getByRole("button", { name: "Allow" })).toBeDisabled();
    fireEvent.click(screen.getByText("Decline"));
    await screen.findByText("Declined");
    expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "decline");
    expect(invoke).not.toHaveBeenCalled();
  });

  it("advertises an online desktop even with auto-run off and executes only web-approved jobs", async () => {
    const f = fixture();
    f.readPrefs.mockResolvedValue({ localComputerControl: {} });
    vi.mocked(invoke).mockResolvedValueOnce("Studio Mac").mockResolvedValueOnce(output);
    const runner = vi.fn().mockResolvedValue({ ids: ["ignored-local"], assigned: ["mid"] });
    f.api.desktopRunner = runner;
    f.desktopJob.mockResolvedValueOnce({ receipt: "valid", job: { ...job, webApproval: true, state: "approved" } });
    const view = render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="scope" channelEvents={0}>
      {f.card({ ...job, webApproval: true })}
    </DocumentJobProvider>);
    await screen.findByText("Awaiting confirmation on the web");
    expect(screen.queryByRole("button")).toBeNull();
    await waitFor(() => expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "complete", "valid", output));
    const key = runner.mock.calls[0][0].key;
    expect(runner).toHaveBeenCalledWith({ key, name: "Studio Mac" });
    expect(f.desktopJob).toHaveBeenCalledWith("mid", "assigned", { runnerKey: key });
    expect(f.desktopJob).not.toHaveBeenCalledWith("ignored-local", "auto");
    expect(invoke).toHaveBeenCalledWith("run_document_job", expect.objectContaining({ automaticScope: null }));
    view.unmount();
    expect(runner).toHaveBeenLastCalledWith({ key });
  });

  it("advertises the enabled computer and runs a web assignment without a local prompt", async () => {
    const f = fixture();
    vi.mocked(invoke).mockResolvedValueOnce("Studio Mac").mockResolvedValueOnce(output);
    const runner = vi.fn().mockResolvedValue({ ids: [], assigned: ["mid"] });
    f.api.desktopRunner = runner;
    f.desktopJob.mockResolvedValueOnce({ receipt: "valid", job: { ...job, webApproval: true, state: "approved" } });
    const view = render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="scope" channelEvents={0}>
      {f.card({ ...job, webApproval: true })}
    </DocumentJobProvider>);
    await waitFor(() => expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "complete", "valid", output));
    const key = runner.mock.calls[0][0].key;
    expect(runner).toHaveBeenCalledWith({ key, name: "Studio Mac", after: 5 });
    expect(f.desktopJob).toHaveBeenCalledWith("mid", "assigned", { runnerKey: key });
    expect(invoke).toHaveBeenCalledWith("run_document_job", expect.objectContaining({ automaticScope: null }));
    expect(screen.queryByRole("button")).toBeNull();
    view.unmount();
    expect(runner).toHaveBeenLastCalledWith({ key });
  });

  it("uses one card and delivers the output without another confirmation", async () => {
    const f = fixture();
    render(f.card());
    expect(screen.getByText("report.xlsx")).toBeTruthy();
    expect(screen.queryByText("print(123)")).toBeNull();
    expect(screen.queryByText(/notes.csv/)).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText("File delivered");
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("run_document_job", {
      job: { ...job, inputs: [{ ...job.inputs[0], data: "YQ==" }] },
      automaticScope: null,
    });
    expect(f.desktopJob.mock.calls).toEqual([
      ["mid", "claim"], ["mid", "start", "test"], ["mid", "complete", "test", output],
    ]);
  });

  it("declines without downloading or executing", async () => {
    const f = fixture();
    render(f.card());
    fireEvent.click(screen.getByText("Decline"));
    await screen.findByText("Declined");
    expect(f.desktopJob.mock.calls).toEqual([["mid", "decline"]]);
    expect(f.downloadAsset).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("does not start after another device claimed the request", async () => {
    const f = fixture();
    f.desktopJob.mockRejectedValueOnce({ status: 409 });
    render(f.card());
    fireEvent.click(screen.getByText("Allow"));
    await waitFor(() => expect(f.refresh).toHaveBeenCalled());
    expect(f.downloadAsset).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("checks authorization again after downloads and stops on revocation", async () => {
    const f = fixture();
    f.desktopJob.mockResolvedValueOnce({ receipt: "test", job }).mockRejectedValueOnce(new Error("revoked"));
    render(f.card());
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText("revoked");
    expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "fail", "test");
    expect(invoke).not.toHaveBeenCalled();
  });

  it("offers a fresh decision when the winning device disappears and its lease expires", async () => {
    const f = fixture();
    f.desktopJob.mockRejectedValueOnce({ status: 409 });
    const view = render(f.card());
    fireEvent.click(screen.getByText("Allow"));
    await waitFor(() => expect(f.refresh).toHaveBeenCalled());
    view.rerender(f.card({ ...job, state: "running", expiresAt: 1 }));
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText("File delivered");
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it("runs silently on an enabled device and also processes inactive chats", async () => {
    const f = fixture();
    f.pendingDesktopJobs.mockResolvedValueOnce({ ids: ["mid", "background"] });
    render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="scope" channelEvents={1}>
      {f.card()}
    </DocumentJobProvider>);
    expect(screen.queryByText("Allow")).toBeNull();
    await screen.findByText("File delivered");
    await waitFor(() => expect(f.desktopJob).toHaveBeenLastCalledWith("background", "complete", "test", output));
    expect(f.pendingDesktopJobs).toHaveBeenCalledWith(5);
    expect(f.desktopJob).toHaveBeenCalledWith("mid", "auto");
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenCalledWith("run_document_job", expect.objectContaining({ automaticScope: "scope" }));
    expect(screen.queryByText("Allow")).toBeNull();
  });

  it("keeps expired jobs manual even when control is active", async () => {
    const f = fixture();
    render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="scope" channelEvents={0}>
      {f.card({ ...job, state: "running", expiresAt: 1 })}
    </DocumentJobProvider>);
    await waitFor(() => expect(f.pendingDesktopJobs).toHaveBeenCalledWith(5));
    expect(invoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText("File delivered");
    expect(f.desktopJob).toHaveBeenCalledWith("mid", "claim");
  });

  it("captures the opt-in cursor per account and leaves older requests manual", async () => {
    const setScreen = stubHostBridge();
    const f = fixture();
    f.pendingDesktopJobs.mockResolvedValueOnce({ cursor: 6, ids: [] });
    render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="other" channelEvents={1}>
      <Settings api={f.api} />{f.card()}
    </DocumentJobProvider>);
    await screen.findByText("Allow");
    expect(f.pendingDesktopJobs).not.toHaveBeenCalled();
    const toggle = screen.getByRole("switch", { name: "允许机器人使用这台电脑生成文件" });
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).toBeChecked());
    expect(f.writePrefs).toHaveBeenCalledWith({ localComputerControl: { scope: 5, other: 6 } });
    expect(f.pendingDesktopJobs).toHaveBeenLastCalledWith(6);
    expect(screen.getByText("Allow")).toBeTruthy();
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).not.toBeChecked());
    expect(f.writePrefs).toHaveBeenLastCalledWith({ localComputerControl: { scope: 5 } });
    expect(invoke).not.toHaveBeenCalled();
    expect(setScreen).not.toHaveBeenCalled();
  });

  it("keeps screen control and file generation on separate switches", async () => {
    const setScreen = stubHostBridge();
    const f = fixture();
    render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="other" channelEvents={1}>
      <Settings api={f.api} />
    </DocumentJobProvider>);
    const screenToggle = await screen.findByRole("switch", { name: "允许机器人控制这台电脑屏幕" });
    const filesToggle = screen.getByRole("switch", { name: "允许机器人使用这台电脑生成文件" });
    await waitFor(() => expect(screenToggle).not.toBeDisabled());
    expect(screenToggle).not.toBeChecked();
    fireEvent.focus(window);
    expect(screen.queryByText(/macOS|信息集成|屏幕录制|辅助功能/)).toBeNull();
    expect(hostBridge.getHostMessagesPermissions).not.toHaveBeenCalled();
    fireEvent.click(screenToggle);
    await waitFor(() => expect(screenToggle).toBeChecked());
    expect(setScreen).toHaveBeenCalledWith(true);
    expect(filesToggle).not.toBeChecked();
    expect(f.writePrefs).not.toHaveBeenCalled();
  });

  it("explains why screen control is unavailable while this computer is offline", async () => {
    stubHostBridge({ ...hostStatus, connected: false, error: "Enroll failed (403 Forbidden): machine_disabled" });
    const f = fixture();
    render(<Settings api={f.api} />);
    await screen.findByText(/本机桥接已停用，请先在上方「本机连接（电脑桥接）」中重新开启/);
  });

  it("does not start an automatic job when control is turned off during download", async () => {
    stubHostBridge();
    const f = fixture();
    f.pendingDesktopJobs.mockResolvedValueOnce({ ids: ["mid"] });
    let finish!: (bytes: Uint8Array) => void;
    f.downloadAsset.mockReturnValueOnce(new Promise<Uint8Array>((resolve) => { finish = resolve; }));
    render(<DocumentJobProvider api={f.api} bridge={f.bridge} scope="scope" channelEvents={0}>
      <Settings api={f.api} />
    </DocumentJobProvider>);
    await waitFor(() => expect(f.downloadAsset).toHaveBeenCalled());
    const toggle = screen.getByRole("switch", { name: "允许机器人使用这台电脑生成文件" });
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).not.toBeChecked());
    finish(new Uint8Array([97]));
    await waitFor(() => expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "fail", "test"));
    expect(invoke).not.toHaveBeenCalled();
  });

  it("never falls back to unrestricted execution on sandbox failure", async () => {
    const f = fixture();
    vi.mocked(invoke).mockRejectedValueOnce(new Error("Sandbox unavailable"));
    render(f.card());
    fireEvent.click(screen.getByText("Allow"));
    await screen.findByText("Sandbox unavailable");
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(f.desktopJob).toHaveBeenLastCalledWith("mid", "fail", "test");
  });
});
