import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { PushRouteRows } from "../PushRouteRows";
import type { NotificationRouteView } from "../../../lib/api-client";

const base: NotificationRouteView = {
  mode: "local_only",
  relayUrl: null,
  official: false,
  relayRegistered: false,
  termsAcceptedVersion: null,
  termsAcceptedAt: null,
  termsOutdated: false,
  canManage: true,
  managedByEnterprise: false,
  enterpriseRouteConfigured: false,
};
const terms = {
  version: "2026-12-01",
  minVersion: "2026-12-01",
  summary: { "zh-CN": "中文摘要", "en-US": "English summary" },
  termsUrl: "https://botseat.cc/terms",
  privacyUrl: "https://botseat.cc/privacy",
};

function mk(route: Partial<NotificationRouteView>, put = vi.fn()) {
  const api = {
    getNotificationRoute: vi.fn().mockResolvedValue({ ...base, ...route }),
    getOfficialPushTerms: vi.fn().mockResolvedValue(terms),
    putNotificationRoute: put,
  };
  return api;
}

describe("PushRouteRows", () => {
  it("requires consent and sends acceptedTermsVersion", async () => {
    const put = vi.fn().mockResolvedValue({ ...base, mode: "relay", official: true, termsAcceptedVersion: "2026-12-01" });
    render(<PushRouteRows api={mk({}, put)} locale="en-US" />);
    fireEvent.click(await screen.findByText("Enable BotSeat official push service"));
    expect(await screen.findByText("English summary")).toBeTruthy();
    const confirm = screen.getByText("Agree and enable").closest("button")!;
    expect(confirm.disabled).toBe(true);
    fireEvent.click(screen.getByRole("checkbox"));
    expect(confirm.disabled).toBe(false);
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(put).toHaveBeenCalledWith({ mode: "relay", acceptedTermsVersion: "2026-12-01" }),
    );
    expect(await screen.findByText("Disable official push service")).toBeTruthy();
  });

  it("shows disable for official relay and sends local_only", async () => {
    const put = vi.fn().mockResolvedValue(base);
    render(
      <PushRouteRows
        api={mk({ mode: "relay", official: true, termsAcceptedVersion: "v1", termsAcceptedAt: "2026-12-01T00:00:00Z" }, put)}
        locale="zh-CN"
      />,
    );
    fireEvent.click(await screen.findByText("关闭官方推送服务"));
    fireEvent.click(screen.getByText("确认关闭"));
    await waitFor(() => expect(put).toHaveBeenCalledWith({ mode: "local_only" }));
  });

  it("offers re-consent when terms are outdated", async () => {
    render(<PushRouteRows api={mk({ mode: "relay", official: true, termsOutdated: true })} locale="zh-CN" />);
    expect(await screen.findByText("查看并同意新版协议")).toBeTruthy();
  });

  it("is read-only when managed by enterprise", async () => {
    render(<PushRouteRows api={mk({ managedByEnterprise: true, canManage: false })} locale="zh-CN" />);
    expect(await screen.findByText("企业管理员尚未开启后台推送")).toBeTruthy();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("is read-only without manage permission", async () => {
    render(<PushRouteRows api={mk({ canManage: false })} locale="zh-CN" />);
    await screen.findByText(/仅服务器所有者/);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("shows relay unreachable in the dialog", async () => {
    const api = mk({});
    const { BotSeatApiError } = await import("../../../lib/api-client");
    api.getOfficialPushTerms.mockRejectedValue(
      new BotSeatApiError({ code: "relay_unreachable", message: "x", status: 503 }),
    );
    render(<PushRouteRows api={api} locale="zh-CN" />);
    fireEvent.click(await screen.findByText("开启 BotSeat 官方推送服务"));
    expect(await screen.findByText("无法连接推送服务，请检查网络后重试。")).toBeTruthy();
  });
});
