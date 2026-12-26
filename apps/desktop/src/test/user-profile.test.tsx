import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "../components/ui";
import { userInitials } from "../components/brand/UserAvatar";
import { GeneralSection } from "../features/settings/GeneralSection";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import { BotSeatApiError } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

// jsdom's File has no arrayBuffer().
if (!File.prototype.arrayBuffer) {
  File.prototype.arrayBuffer = function arrayBuffer(this: File) {
    return Promise.resolve(new Uint8Array([1, 2, 3]).buffer);
  };
}

function renderRows(isEnterprise = false) {
  const api = new DemoWorkspaceApi(isEnterprise ? "enterprise" : "personal");
  const bridge = {
    isDesktop: false,
    isHostedWeb: true,
    readPrefs: async () => DEFAULT_HOST_PREFS,
    writePrefs: async (patch: object) => ({ ...DEFAULT_HOST_PREFS, ...patch }),
  } as unknown as HostBridge;
  render(
    <TooltipProvider>
      <GeneralSection
        api={api}
        bridge={bridge}
        locale="zh-CN"
        appearance="light"
        accent="black"
        glassDisabled={false}
        glassBackend="liquid-glass"
        isEnterprise={isEnterprise}
        isHostedWeb
        serverUrl="http://127.0.0.1:8787"
        accountName="demo"
        accountDetail="个人"
        settings={null}
        onSettingsChange={() => {}}
        onChangeLocale={() => {}}
        onChangeAppearance={() => {}}
        onChangeAccent={() => {}}
        onToggleGlassDisabled={() => {}}
        onNavigateTab={() => {}}
      />
    </TooltipProvider>,
  );
  return api;
}

describe("Account card profile editing", () => {
  it("edits the display name and persists it through the API", async () => {
    const api = renderRows();
    fireEvent.click(await screen.findByTestId("settings-profile-name-edit"));
    const input = screen.getByTestId("settings-profile-name-input") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "  Display One  " } });
    fireEvent.click(screen.getByTestId("settings-profile-name-save"));
    await waitFor(() => expect(screen.getByTestId("settings-profile-name").textContent).toBe("Display One"));
    expect((await api.getProfile()).displayName).toBe("Display One");
  });

  it("sets and clears the form of address bots use, independent of the display name", async () => {
    const api = renderRows();
    expect((await screen.findByTestId("settings-profile-address")).textContent).toBe(
      "未设置（使用用户名）",
    );
    fireEvent.click(screen.getByTestId("settings-profile-address-edit"));
    fireEvent.change(screen.getByTestId("settings-profile-address-input"), {
      target: { value: " Sam " },
    });
    fireEvent.click(screen.getByTestId("settings-profile-address-save"));
    await waitFor(() =>
      expect(screen.getByTestId("settings-profile-address").textContent).toBe("Sam"),
    );
    const saved = await api.getProfile();
    expect(saved.addressName).toBe("Sam");
    expect(saved.displayName).toBe("Demo");

    fireEvent.click(screen.getByTestId("settings-profile-address-edit"));
    fireEvent.change(screen.getByTestId("settings-profile-address-input"), { target: { value: "" } });
    fireEvent.click(screen.getByTestId("settings-profile-address-save"));
    await waitFor(async () => expect((await api.getProfile()).addressName).toBeNull());
  });

  it("explains an outdated server instead of a generic failure", async () => {
    const api = renderRows();
    api.updateProfile = async () => {
      throw new BotSeatApiError({ code: "not_found", message: "nope", status: 404 });
    };
    fireEvent.click(await screen.findByTestId("settings-profile-name-edit"));
    fireEvent.change(screen.getByTestId("settings-profile-name-input"), { target: { value: "X" } });
    fireEvent.click(screen.getByTestId("settings-profile-name-save"));
    expect(await screen.findByText(/服务端版本过旧/)).toBeTruthy();
  });

  it("rejects an empty display name without calling the API", async () => {
    const api = renderRows();
    fireEvent.click(await screen.findByTestId("settings-profile-name-edit"));
    fireEvent.change(screen.getByTestId("settings-profile-name-input"), { target: { value: "   " } });
    fireEvent.click(screen.getByTestId("settings-profile-name-save"));
    expect(await screen.findByText("请输入 1–40 个字符的名称。")).toBeTruthy();
    expect((await api.getProfile()).displayName).not.toBe("");
  });

  it("uploads an avatar image and rejects unsupported files", async () => {
    const api = renderRows();
    const input = (await screen.findByTestId("settings-profile-avatar-input")) as HTMLInputElement;
    fireEvent.change(input, {
      target: { files: [new File([new Uint8Array([1, 2, 3])], "a.gif", { type: "image/gif" })] },
    });
    expect(await screen.findByText("请选择 5 MB 以内的 PNG、JPEG 或 WebP 图片。")).toBeTruthy();
    expect((await api.getProfile()).hasAvatar).toBe(false);

    fireEvent.change(input, {
      target: { files: [new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" })] },
    });
    await waitFor(async () => expect((await api.getProfile()).hasAvatar).toBe(true));
  });

  it("renders nothing in enterprise spaces", () => {
    renderRows(true);
    expect(screen.queryByTestId("settings-profile-name-edit")).toBeNull();
    expect(screen.queryByTestId("settings-profile-avatar-change")).toBeNull();
  });

  it("shows a single initial: first Chinese character or uppercase letter", () => {
    expect(userInitials("某某某某")).toBe("某");
    expect(userInitials("  alice smith ")).toBe("A");
    expect(userInitials("")).toBe("U");
  });
});
