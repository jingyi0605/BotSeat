import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "../components/ui";
import { GeneralSection } from "../features/settings/GeneralSection";
import { SettingsView } from "../features/settings/SettingsView";
import { APP_MESSAGES } from "../i18n";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";

function createTestBridge(): HostBridge {
  return {
    isDesktop: true,
    isHostedWeb: false,
    async readAuthToken() {
      return null;
    },
    async writeAuthToken() {},
    async clearAuthToken() {},
    readLastProfile: () => null,
    writeLastProfile: () => {},
    async readPrefs() {
      return DEFAULT_HOST_PREFS;
    },
    async writePrefs(patch) {
      return { ...DEFAULT_HOST_PREFS, ...patch };
    },
    async getGlassCapabilities() {
      return {
        backend: "liquid-glass",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: true,
      };
    },
    async setNativeGlassEnabled(enabled) {
      return {
        backend: enabled ? "liquid-glass" : "css-fallback",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: !enabled,
        supportsLiquidGlass: true,
      };
    },
    async setNativeTheme() {},
    applyGlassCapabilities() {},
    subscribeCrossTabSignOut: () => () => {},
    async getShortcuts() {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcut() {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcutRecording(recording) {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording };
    },
    async showNotification() {
      return { shown: true, suppressedReason: null };
    },
    subscribeNotificationClick: () => () => {},
    async durableSendRead() {
      return null;
    },
    async durableSendWrite() {
      return 1;
    },
    async durableSendStageFile(_scope, stagingId, bytes) {
      return { stagingId, byteSize: bytes.byteLength };
    },
    async durableSendReadStaged() {
      return new Uint8Array();
    },
    async durableSendDiscardStaged() {},
    async durableSendPruneOrphans() {
      return 0;
    },
  };
}

function renderGeneralSection(isEnterprise: boolean) {
  const api = new DemoWorkspaceApi(isEnterprise ? "enterprise" : "personal");
  return render(
    <TooltipProvider>
      <GeneralSection
        api={api}
        bridge={createTestBridge()}
        locale="zh-CN"
        appearance="light"
        accent="black"
        glassDisabled={false}
        glassBackend="liquid-glass"
        isEnterprise={isEnterprise}
        isHostedWeb={false}
        serverUrl={isEnterprise ? "https://hub.xinghe.demo" : "http://127.0.0.1:8787"}
        accountName="jackson"
        accountDetail={isEnterprise ? "星河科技" : "个人"}
        enterpriseName={isEnterprise ? "星河科技" : null}
        policyState="active"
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
}

describe("Enterprise Settings Navigation & GeneralSection layout", () => {
  it("omits enterprise usage and goal management rows in enterprise GeneralSection while keeping goal management in personal", async () => {
    const labels = APP_MESSAGES["zh-CN"];

    const enterprise = renderGeneralSection(true);
    await screen.findByTestId("settings-general-panel");
    expect(screen.queryByText(labels.settingsEnterpriseUsageTitle)).not.toBeInTheDocument();
    expect(screen.queryByTestId("enterprise-readonly-usage")).not.toBeInTheDocument();
    expect(screen.queryByText(labels.settingsFeatureGoalsTitle)).not.toBeInTheDocument();
    enterprise.unmount();

    renderGeneralSection(false);
    await screen.findByTestId("settings-general-panel");
    expect(screen.getByText(labels.settingsFeatureGoalsTitle)).toBeInTheDocument();
  });

  it.each([false, true])(
    "renders Appearance after Notifications and before Features in DOM order (isEnterprise=%s)",
    async (isEnterprise) => {
      const labels = APP_MESSAGES["zh-CN"];
      renderGeneralSection(isEnterprise);
      await screen.findByTestId("settings-general-panel");

      const notificationsHeading = screen.getByText(labels.settingsSectionNotifications);
      const appearanceHeading = screen.getByText(labels.settingsSectionAppearance);
      const featuresHeading = screen.getByText(labels.settingsSectionFeatures);

      expect(
        notificationsHeading.compareDocumentPosition(appearanceHeading) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      expect(
        appearanceHeading.compareDocumentPosition(featuresHeading) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    },
  );

  it("omits server, tools, and cloud-computers tabs and renders usage, goals, storage, and updates in enterprise SettingsView", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    render(
      <TooltipProvider>
        <SettingsView
          api={api}
          bridge={createTestBridge()}
          locale="zh-CN"
          appearance="light"
          accent="black"
          glassDisabled={false}
          glassBackend="liquid-glass"
          isEnterprise={true}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="https://hub.xinghe.demo"
          enterpriseName="星河科技"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );

    await screen.findByTestId("settings-tab-usage");
    expect(screen.getByTestId("settings-tab-goals")).toBeInTheDocument();
    expect(screen.getByTestId("settings-tab-storage")).toBeInTheDocument();
    expect(screen.getByTestId("settings-tab-updates")).toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-server")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-tools")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-cloud-computers")).not.toBeInTheDocument();
  });
});
