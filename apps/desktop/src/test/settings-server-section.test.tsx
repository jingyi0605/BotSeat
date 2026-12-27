import type { ReactElement, ReactNode } from "react";
import { fireEvent, render as rtlRender, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ServerSection } from "../features/settings/ServerSection";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { HostBridge } from "../lib/host-bridge";
import type { SettingsWorkspaceSnapshot } from "../lib/types";

function render(ui: ReactElement) {
  return rtlRender(ui, {
    wrapper: ({ children }: { children: ReactNode }) => (
      <TooltipProvider>{children}</TooltipProvider>
    ),
  });
}

const webBridge = { isDesktop: false, isHostedWeb: true } as unknown as HostBridge;

function renderServer(api: DemoWorkspaceApi, settings: SettingsWorkspaceSnapshot | null = null) {
  return render(
    <ServerSection
      api={api}
      bridge={webBridge}
      locale="en-US"
      isEnterprise={false}
      isHostedWeb
      serverUrl="https://botseat.example.test"
      settings={settings}
      onSettingsChange={() => {}}
      onNavigateTab={() => {}}
    />,
  );
}

describe("Settings → Server", () => {
  it("shows webhook save failures instead of swallowing them", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getAutomationWebhookPublicUrl").mockResolvedValue({
      publicUrl: null,
      valid: false,
      source: null,
    });
    vi.spyOn(api, "putAutomationWebhookPublicUrl").mockRejectedValue(new Error("server said no"));
    renderServer(api);

    const row = await screen.findByTestId("automation-webhook");
    await waitFor(() => expect(within(row).getByText("Not set")).toBeTruthy());
    // Only status is visible until the editor is opened.
    expect(within(row).queryByRole("textbox")).toBeNull();
    fireEvent.click(within(row).getByTestId("automation-webhook-toggle"));
    const editor = within(row).getByTestId("automation-webhook-editor");
    fireEvent.change(within(editor).getByRole("textbox"), {
      target: { value: "https://hooks.example.test" },
    });
    fireEvent.click(within(editor).getByRole("button", { name: "Save" }));
    expect(await within(editor).findByText("Couldn't save: server said no")).toBeTruthy();
  });

  it("reports a failed sandbox change next to the selector", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "updateServerRuntime").mockRejectedValue(new Error("runtime locked"));
    renderServer(api, {
      serverRuntime: { sandboxMode: "none" },
    } as unknown as SettingsWorkspaceSnapshot);

    fireEvent.click(screen.getByRole("combobox", { name: "Task sandbox" }));
    fireEvent.click(await screen.findByRole("option", { name: "System sandbox" }));
    await waitFor(() =>
      expect(api.updateServerRuntime).toHaveBeenCalledWith({ sandboxMode: "os-sandbox" }),
    );
    expect(await screen.findByText("Couldn't change the sandbox: runtime locked")).toBeTruthy();
  });

  it("labels devices in plain language and confirms before removing one", async () => {
    const api = new DemoWorkspaceApi("personal");
    const remove = vi.spyOn(api, "deleteMachine");
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("MacBook Pro (Demo)")).toBeTruthy();
    expect(within(devices).getByText("Desktop")).toBeTruthy();
    expect(within(devices).queryByText("relay")).toBeNull();

    fireEvent.click(within(devices).getByRole("button", { name: "Remove device" }));
    const dialog = await screen.findByRole("dialog");
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("mach-local-1"));
    await waitFor(() => expect(within(devices).queryByText("MacBook Pro (Demo)")).toBeNull());
  });

  it("explains a device list failure and offers a retry", async () => {
    const api = new DemoWorkspaceApi("personal");
    const list = vi
      .spyOn(api, "listMachines")
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue([]);
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("Couldn't load the device list.")).toBeTruthy();
    fireEvent.click(within(devices).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2));
  });

  it("adds a computer by bridge address from Devices and reports failures inline", async () => {
    const api = new DemoWorkspaceApi("personal");
    const register = vi
      .spyOn(api, "registerManualMachine")
      .mockRejectedValueOnce(new Error("bridge unreachable"));
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(within(devices).queryByLabelText("Computer bridge address")).toBeNull();
    fireEvent.click(within(devices).getByRole("button", { name: "Add manually" }));
    const input = within(devices).getByLabelText("Computer bridge address");

    // Invalid addresses are rejected inline, without calling the server.
    fireEvent.change(input, { target: { value: "lab.local:9100" } });
    fireEvent.click(within(devices).getByRole("button", { name: "Add" }));
    expect(
      await within(devices).findByText("Enter a full address starting with http:// or https://."),
    ).toBeTruthy();
    fireEvent.change(input, { target: { value: "ftp://lab.local" } });
    fireEvent.click(within(devices).getByRole("button", { name: "Add" }));
    expect(within(devices).getByRole("alert")).toBeTruthy();
    expect(register).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: "http://lab.local:9100" } });
    fireEvent.click(within(devices).getByRole("button", { name: "Add" }));
    expect(await within(devices).findByText("bridge unreachable")).toBeTruthy();

    fireEvent.click(within(devices).getByRole("button", { name: "Add" }));
    await waitFor(() => expect(register).toHaveBeenCalledTimes(2));
    // Success collapses the form and shows a transient confirmation.
    expect(await within(devices).findByText("Added.")).toBeTruthy();
    expect(within(devices).queryByLabelText("Computer bridge address")).toBeNull();
    expect(await within(devices).findByText("lab.local:9100")).toBeTruthy();
  });

  it("has no Advanced section and no server-level virtual computer resolution", async () => {
    const api = new DemoWorkspaceApi("personal");
    const display = vi.spyOn(api, "getComputerDisplay");
    renderServer(api);
    await screen.findByText("MacBook Pro (Demo)");
    expect(screen.queryByTestId("settings-server-advanced")).toBeNull();
    expect(screen.queryByText("Advanced")).toBeNull();
    expect(screen.queryByText(/resolution|Box/i)).toBeNull();
    expect(display).not.toHaveBeenCalled();
  });
});
