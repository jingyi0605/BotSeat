import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { SettingsView, getVisibleSettingsTabs } from "../features/settings/SettingsView";
import { StorageSection } from "../features/settings/StorageSection";
import type { WorkspaceApi } from "../lib/api-client";
import type { HostBridge } from "../lib/host-bridge";
import type {
  DesktopStorageSummaryView,
  StoragePolicySettings,
  StorageSummaryView,
} from "../lib/types";

const MOCK_SERVER_SUMMARY: StorageSummaryView = {
  generatedAt: "2026-12-29T07:00:00Z",
  totalBytes: 24_000_000,
  databaseTotalBytes: 10_000_000,
  categories: [
    {
      id: "bot_data",
      bytes: 4_000_000,
      itemCount: 150,
      cleanable: true,
      breakdown: [
        { key: "messages_and_runs", bytes: 3_500_000, itemCount: 140 },
        { key: "memories", bytes: 500_000, itemCount: 10 },
      ],
    },
    {
      id: "attachments",
      bytes: 8_000_000,
      itemCount: 20,
      cleanable: true,
      breakdown: [
        { key: "referenced_assets", bytes: 5_000_000, itemCount: 12 },
        { key: "orphan_assets", bytes: 2_000_000, itemCount: 5 },
        { key: "temp_uploads", bytes: 500_000, itemCount: 1 },
        { key: "plugin_media", bytes: 500_000, itemCount: 2 },
      ],
    },
    {
      id: "logs",
      bytes: 2_000_000,
      itemCount: 500,
      cleanable: true,
      breakdown: [
        { key: "event_and_job_logs", bytes: 1_500_000, itemCount: 400 },
        { key: "plugin_and_routine_logs", bytes: 500_000, itemCount: 100 },
      ],
    },
    {
      id: "database_other",
      bytes: 4_000_000,
      itemCount: 30,
      cleanable: false,
      breakdown: [
        { key: "outcomes_and_library", bytes: 1_500_000, itemCount: 30 },
        { key: "core_and_indexes", bytes: 2_500_000, itemCount: 0 },
      ],
    },
    {
      id: "models_and_plugins",
      bytes: 5_000_000,
      itemCount: 8,
      cleanable: false,
      breakdown: [
        { key: "voice_models", bytes: 4_000_000, itemCount: 4 },
        { key: "plugin_state", bytes: 1_000_000, itemCount: 4 },
      ],
    },
    {
      id: "sandbox_workspace",
      bytes: 1_000_000,
      itemCount: 15,
      cleanable: true,
      breakdown: [
        { key: "os_sandbox_runtime", bytes: 400_000, itemCount: 5 },
        { key: "os_sandbox_artifacts", bytes: 600_000, itemCount: 10 },
      ],
    },
  ],
  bots: [
    {
      botId: "bot-1",
      name: "ResearchBot",
      messageCount: 100,
      runCount: 25,
      memoryCount: 8,
      attachmentCount: 4,
      attachmentBytes: 1_500_000,
      estimatedBytes: 2_500_000,
    },
  ],
  attachmentsSummary: {
    totalAssetCount: 17,
    totalAssetBytes: 7_000_000,
    orphanAssetCount: 5,
    orphanAssetBytes: 2_000_000,
    chatAttachmentCount: 10,
    chatAttachmentBytes: 4_000_000,
    pluginMediaCount: 2,
    pluginMediaBytes: 500_000,
    tempUploadBytes: 500_000,
  },
  logsSummary: {
    eventCount: 350,
    finishedJobCount: 50,
    pluginLogCount: 60,
    routineExecutionCount: 40,
    totalBytes: 2_000_000,
  },
  sandboxSummary: {
    runtimeBytes: 400_000,
    runtimeFileCount: 5,
    artifactBytes: 600_000,
    artifactFileCount: 10,
  },
};

const MOCK_DESKTOP_SUMMARY: DesktopStorageSummaryView = {
  attachmentPreviewCache: { bytes: 1_000_000, fileCount: 3 },
  faviconCache: { bytes: 200_000, fileCount: 20 },
  otherClientCache: { bytes: 300_000, fileCount: 1 },
  draftAndStaging: { bytes: 100_000, fileCount: 2 },
  clientLogs: { bytes: 200_000, fileCount: 2 },
  localInstalled: true,
  localInstallDir: "/Users/test/.botseat",
  localServiceLogs: { bytes: 800_000, fileCount: 4 },
  localBackups: { bytes: 2_000_000, fileCount: 2 },
  localRuntime: { bytes: 3_000_000, fileCount: 10 },
  localEngine: { bytes: 0, fileCount: 0 },
  totalBytes: 7_600_000,
};

function makeMockApi(options?: { policyEditable?: boolean }) {
  const getStorageSummary = vi.fn(async () => MOCK_SERVER_SUMMARY);
  const defaultPolicy: StoragePolicySettings = {
    trashRetentionDays: 30,
    archivedBotFilesRetentionDays: 7,
    logRetentionDays: 30,
    autoCleanOrphanAssets: true,
    chatAttachmentRetentionDays: null,
    sandboxArtifactRetentionDays: null,
  };
  const getStorageSettings = vi.fn(async () => ({
    settings: { ...defaultPolicy },
    editable: options?.policyEditable ?? true,
    updatedAt: "2027-01-02T04:00:00Z",
  }));
  const updateStorageSettings = vi.fn(async (input: StoragePolicySettings) => ({
    settings: { ...input },
    editable: options?.policyEditable ?? true,
    updatedAt: "2027-01-02T04:05:00Z",
  }));
  const cleanupStorageBots = vi.fn(async () => ({
    ok: true,
    cleanedBotCount: 1,
    deletedMessages: 100,
    deletedRuns: 25,
    cancelledRuns: 0,
    deletedMemories: 8,
    resetContextSessions: 1,
  }));
  const cleanupStorageAttachments = vi.fn(async () => ({
    ok: true,
    scope: "orphans_only",
    clearedMessageCount: 0,
    deletedLibraryEntries: 0,
    deletedAssets: 5,
    deletedTempFiles: 1,
    deletedPluginMediaFiles: 0,
    freedBytes: 2_500_000,
  }));
  const cleanupStorageLogs = vi.fn(async () => ({
    ok: true,
    retainDays: 7,
    deletedEvents: 300,
    deletedJobs: 40,
    deletedOutboxDeliveries: 0,
    deletedIdempotencyKeys: 0,
    deletedPluginLogs: 50,
    deletedRoutineExecutions: 20,
    deletedCollabEvents: 0,
    totalDeletedRows: 410,
  }));
  const cleanupStorageSandbox = vi.fn(async () => ({
    ok: true,
    olderThanDays: null,
    deletedFiles: 10,
    freedBytes: 600_000,
  }));

  const api = {
    getSettingsWorkspace: vi.fn(async () => null),
    getPluginCenter: vi.fn(async () => null),
    getStorageSummary,
    getStorageSettings,
    updateStorageSettings,
    cleanupStorageBots,
    cleanupStorageAttachments,
    cleanupStorageLogs,
    cleanupStorageSandbox,
  } as unknown as WorkspaceApi;

  return {
    api,
    getStorageSummary,
    getStorageSettings,
    updateStorageSettings,
    cleanupStorageBots,
    cleanupStorageAttachments,
    cleanupStorageLogs,
    cleanupStorageSandbox,
  };
}

function makeMockBridge(isDesktop = true) {
  const getDesktopStorageSummary = vi.fn(async () => (isDesktop ? MOCK_DESKTOP_SUMMARY : null));
  const cleanupDesktopStorage = vi.fn(async ({ scope }: { scope: string }) => ({
    ok: true,
    scope,
    deletedFiles: 3,
    truncatedFiles: scope === "logs" ? 2 : 0,
    freedBytes: 1_000_000,
  }));

  const bridge = {
    isDesktop,
    getShortcuts: vi.fn(async () => null),
    getDesktopStorageSummary,
    cleanupDesktopStorage,
  } as unknown as HostBridge;

  return { bridge, getDesktopStorageSummary, cleanupDesktopStorage };
}

describe("Spec 022 — Settings Storage Management tab & cleanup flows", () => {
  it("places storage tab after tools in personal space and after goals in enterprise space", () => {
    for (const isHostedWeb of [false, true]) {
      const personalTabs = getVisibleSettingsTabs({ isEnterprise: false, isHostedWeb });
      const personalToolsIdx = personalTabs.indexOf("tools");
      const personalStorageIdx = personalTabs.indexOf("storage");
      expect(personalToolsIdx).toBeGreaterThanOrEqual(0);
      expect(personalStorageIdx).toBe(personalToolsIdx + 1);

      const enterpriseTabs = getVisibleSettingsTabs({ isEnterprise: true, isHostedWeb });
      expect(enterpriseTabs.indexOf("tools")).toBe(-1);
      const enterpriseGoalsIdx = enterpriseTabs.indexOf("goals");
      const enterpriseStorageIdx = enterpriseTabs.indexOf("storage");
      expect(enterpriseGoalsIdx).toBeGreaterThanOrEqual(0);
      expect(enterpriseStorageIdx).toBe(enterpriseGoalsIdx + 1);
    }
  });

  it("renders storage tab inside SettingsView and combines server + desktop usage", async () => {
    const { api } = makeMockApi();
    const { bridge } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <SettingsView
          api={api}
          bridge={bridge}
          locale="zh-CN"
          appearance="system"
          accent="blue"
          glassDisabled={false}
          glassBackend="css-fallback"
          isEnterprise={false}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="http://127.0.0.1:8787"
          initialTab="storage"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("settings-tab-storage")).toHaveAttribute("aria-current", "page");
    await waitFor(() => {
      expect(screen.getByTestId("storage-grand-total")).toBeInTheDocument();
    });
    // Combined total = 24,000,000 (server) + 7,600,000 (desktop) = 31,600,000 bytes (~30.1 MB).
    expect(screen.getByTestId("storage-grand-total").textContent).toMatch(/30\.1\s*MB/);
    expect(screen.getByText("ResearchBot")).toBeInTheDocument();
  });

  it("cleans a single bot with includeMemories toggle and refreshes summary", async () => {
    const { api, cleanupStorageBots, getStorageSummary } = makeMockApi();
    const { bridge } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="http://127.0.0.1:8787"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("storage-clean-bot-bot-1")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("storage-clean-bot-bot-1"));
    fireEvent.click(screen.getByRole("switch"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));

    await waitFor(() => {
      expect(cleanupStorageBots).toHaveBeenCalledWith({
        botIds: ["bot-1"],
        includeMemories: true,
      });
    });
    await waitFor(() => {
      expect(getStorageSummary).toHaveBeenCalledTimes(2);
      expect(screen.getByTestId("storage-feedback-banner")).toBeInTheDocument();
    });
  });

  it("cleans orphan attachments + local preview cache and cleans logs across server + desktop", async () => {
    const { api, cleanupStorageAttachments, cleanupStorageLogs } = makeMockApi();
    const { bridge, cleanupDesktopStorage } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="http://127.0.0.1:8787"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("storage-clean-orphan-attachments-btn")).toBeInTheDocument();
    });

    // Clean orphan attachments & local preview cache.
    fireEvent.click(screen.getByTestId("storage-clean-orphan-attachments-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));
    await waitFor(() => {
      expect(cleanupStorageAttachments).toHaveBeenCalledWith({ scope: "orphans_only" });
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "attachment_cache",
        includeLocalStack: true,
      });
    });

    // Clean logs (default retain 7 days).
    fireEvent.click(screen.getByTestId("storage-clean-logs-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));
    await waitFor(() => {
      expect(cleanupStorageLogs).toHaveBeenCalledWith({ retainDays: 7 });
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "logs",
        retainDays: 7,
        includeLocalStack: true,
      });
    });
  });

  it("disables local stack inclusion for remote servers and refreshes on partial failure", async () => {
    const { api, getStorageSummary } = makeMockApi();
    const { bridge, getDesktopStorageSummary, cleanupDesktopStorage } = makeMockBridge(true);
    cleanupDesktopStorage.mockRejectedValueOnce(new Error("local permission denied"));

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="https://remote.example.com"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(getDesktopStorageSummary).toHaveBeenCalledWith(false);
    });

    fireEvent.click(screen.getByTestId("storage-clean-logs-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));

    await waitFor(() => {
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "logs",
        retainDays: 7,
        includeLocalStack: false,
      });
      // Server succeeded even though desktop failed -> must refresh and show both feedback and error.
      expect(getStorageSummary).toHaveBeenCalledTimes(2);
      expect(screen.getByTestId("storage-feedback-banner")).toBeInTheDocument();
      expect(screen.getByText(/local permission denied/)).toBeInTheDocument();
    });
  });

  it("splits enterprise storage into cleanable local client and read-only server sections", async () => {
    const {
      api,
      getStorageSummary,
      cleanupStorageBots,
      cleanupStorageAttachments,
      cleanupStorageLogs,
    } = makeMockApi();
    const { bridge, getDesktopStorageSummary, cleanupDesktopStorage } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={true}
          isHostedWeb={false}
          serverUrl="https://hub.example.com"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(getDesktopStorageSummary).toHaveBeenCalledWith(false);
      expect(screen.getByTestId("storage-enterprise-local-section")).toBeInTheDocument();
      expect(screen.getByTestId("storage-enterprise-server-section")).toBeInTheDocument();
    });

    // Overview splits into server storage + local client instead of 6 mixed suite categories.
    expect(screen.getByTestId("storage-legend-server_storage")).toBeInTheDocument();
    expect(screen.getByTestId("storage-legend-local_client")).toBeInTheDocument();
    expect(screen.queryByTestId("storage-legend-bot_data")).not.toBeInTheDocument();

    // Server cleanup actions must never exist in enterprise space.
    expect(screen.queryByTestId("storage-clean-all-bots-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("storage-clean-bot-bot-1")).not.toBeInTheDocument();
    expect(screen.queryByTestId("storage-clean-orphan-attachments-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("storage-clean-chat-attachments-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("storage-clean-logs-btn")).not.toBeInTheDocument();

    // All three local desktop client cleanup buttons are available and never call server cleanup APIs.
    fireEvent.click(screen.getByTestId("storage-clean-local-preview-cache-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));
    await waitFor(() => {
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "attachment_cache",
        includeLocalStack: false,
      });
    });

    fireEvent.click(screen.getByTestId("storage-clean-local-logs-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));
    await waitFor(() => {
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "logs",
        retainDays: 7,
        includeLocalStack: false,
      });
    });

    fireEvent.click(screen.getByTestId("storage-clean-client-cache-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));
    await waitFor(() => {
      expect(cleanupDesktopStorage).toHaveBeenCalledWith({
        scope: "client_cache",
        includeLocalStack: false,
      });
      expect(screen.getByTestId("storage-feedback-banner")).toBeInTheDocument();
      expect(getStorageSummary).toHaveBeenCalledTimes(4);
      expect(getDesktopStorageSummary).toHaveBeenCalledTimes(4);
    });

    expect(cleanupStorageBots).not.toHaveBeenCalled();
    expect(cleanupStorageAttachments).not.toHaveBeenCalled();
    expect(cleanupStorageLogs).not.toHaveBeenCalled();
    expect(screen.queryByTestId("storage-clean-sandbox-artifacts-btn")).not.toBeInTheDocument();
    expect(screen.getByTestId("storage-sandbox-runtime-size")).toBeInTheDocument();
    expect(screen.getByTestId("storage-sandbox-artifacts-size")).toBeInTheDocument();
    expect(screen.getByTestId("storage-space-saving-section")).toBeInTheDocument();
    expect(screen.getByTestId("storage-policy-trash-select")).toBeDisabled();
    expect(screen.getByTestId("storage-policy-local-preview-select")).not.toBeDisabled();
  });

  it("splits OS sandbox into non-cleanable runtime and cleanable artifacts and cleans artifacts", async () => {
    const { api, cleanupStorageSandbox, getStorageSummary } = makeMockApi();
    const { bridge } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="http://127.0.0.1:8787"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("storage-sandbox-runtime-size")).toBeInTheDocument();
      expect(screen.getByTestId("storage-sandbox-artifacts-size")).toBeInTheDocument();
      expect(screen.getByTestId("storage-clean-sandbox-artifacts-btn")).toBeInTheDocument();
    });

    expect(screen.getByTestId("storage-sandbox-runtime-size").textContent).toMatch(/391\s*KB/);
    expect(screen.getByTestId("storage-sandbox-artifacts-size").textContent).toMatch(/586\s*KB/);

    fireEvent.click(screen.getByTestId("storage-clean-sandbox-artifacts-btn"));
    fireEvent.click(screen.getByTestId("storage-confirm-cleanup-btn"));

    await waitFor(() => {
      expect(cleanupStorageSandbox).toHaveBeenCalledWith({ olderThanDays: null });
      expect(getStorageSummary).toHaveBeenCalledTimes(2);
      expect(screen.getByTestId("storage-feedback-banner")).toBeInTheDocument();
    });
  });

  it("saves space-saving auto-cleanup policy settings at the bottom of StorageSection", async () => {
    const { api, updateStorageSettings } = makeMockApi();
    const { bridge } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="http://127.0.0.1:8787"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("storage-space-saving-section")).toBeInTheDocument();
      expect(screen.getByTestId("storage-policy-trash-select")).toHaveTextContent("30 天");
    });

    fireEvent.click(screen.getByTestId("storage-policy-trash-select"));
    fireEvent.click(screen.getByRole("option", { name: "14 天" }));
    await waitFor(() => {
      expect(updateStorageSettings).toHaveBeenCalledWith(
        expect.objectContaining({ trashRetentionDays: 14, logRetentionDays: 30 }),
      );
    });

    fireEvent.click(screen.getByTestId("storage-policy-logs-select"));
    fireEvent.click(screen.getByRole("option", { name: "7 天" }));
    await waitFor(() => {
      expect(updateStorageSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ trashRetentionDays: 14, logRetentionDays: 7 }),
      );
    });

    fireEvent.click(screen.getByRole("switch", { name: "自动清理孤立附件与临时上传文件" }));
    await waitFor(() => {
      expect(updateStorageSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ autoCleanOrphanAssets: false }),
      );
    });
  });

  it("disables server policy writes and displays error when GET /api/storage/settings fails", async () => {
    const { api, getStorageSettings, updateStorageSettings } = makeMockApi();
    getStorageSettings.mockRejectedValueOnce(new Error("settings endpoint failed"));
    const { bridge } = makeMockBridge(true);

    render(
      <TooltipProvider>
        <StorageSection
          api={api}
          bridge={bridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="http://127.0.0.1:8787"
        />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("storage-policy-error-banner")).toHaveTextContent(
        /settings endpoint failed/,
      );
    });
    expect(screen.getByTestId("storage-policy-trash-select")).toBeDisabled();
    expect(updateStorageSettings).not.toHaveBeenCalled();
  });
});
