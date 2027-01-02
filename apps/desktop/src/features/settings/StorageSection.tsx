import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bot,
  Database,
  FileArchive,
  HardDrive,
  Laptop,
  RefreshCw,
  ScrollText,
  Server,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import { Badge, Banner, Button, Modal, Select, Spinner, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  readDesktopStorageAutoCleanSettings,
  writeDesktopStorageAutoCleanSettings,
  type DesktopStorageAutoCleanSettings,
} from "../../lib/desktop-storage-auto-clean";
import type { HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  BotStorageItem,
  DesktopStorageSummaryView,
  StoragePolicySettings,
  StorageSummaryView,
} from "../../lib/types";
import { describeHostError, isLoopbackHost } from "./localServiceState";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

export interface StorageSectionProps {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  locale: Locale;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  serverUrl: string;
}

type ActiveModal =
  | { kind: "bots-all" }
  | { kind: "bot-one"; bot: BotStorageItem }
  | { kind: "attachments-orphans" }
  | { kind: "attachments-chat" }
  | { kind: "logs" }
  | { kind: "sandbox-artifacts" }
  | { kind: "client-cache" }
  | { kind: "local-attachment-cache" }
  | { kind: "local-logs" };

const DEFAULT_STORAGE_POLICY: StoragePolicySettings = {
  trashRetentionDays: 30,
  archivedBotFilesRetentionDays: 7,
  logRetentionDays: 30,
  autoCleanOrphanAssets: true,
  chatAttachmentRetentionDays: null,
  sandboxArtifactRetentionDays: null,
};

function encodeOptionalDays(days: number | null, offToken: "never" | "off"): string {
  return days === null || days <= 0 ? offToken : String(days);
}

function decodeOptionalDays(raw: string): number | null {
  if (raw === "never" || raw === "off") return null;
  const parsed = Number(raw);
  return Number.isFinite(parsed) && parsed > 0 ? Math.round(parsed) : null;
}

function buildRetentionOptions(
  presets: readonly number[],
  currentDays: number | null,
  offToken: "never" | "off",
  offLabel: string,
  formatDays: (days: number) => string,
  offFirst = false,
): Array<{ value: string; label: string }> {
  const days = [...presets];
  if (currentDays !== null && currentDays > 0 && !days.includes(currentDays)) {
    days.push(currentDays);
    days.sort((a, b) => a - b);
  }
  const dayOptions = days.map((d) => ({ value: String(d), label: formatDays(d) }));
  const offOption = { value: offToken, label: offLabel };
  return offFirst ? [offOption, ...dayOptions] : [...dayOptions, offOption];
}

function isEnterpriseLocalModal(kind: ActiveModal["kind"]): boolean {
  return (
    kind === "client-cache" ||
    kind === "local-attachment-cache" ||
    kind === "local-logs"
  );
}

interface CategorySegment {
  id:
    | "bot_data"
    | "attachments"
    | "logs"
    | "database_other"
    | "models_and_plugins"
    | "runtime_and_cache"
    | "server_storage"
    | "local_client";
  labelKey: AppMessageKey;
  bytes: number;
  colorClass: string;
}

function errorMessage(err: unknown): string {
  return describeHostError(err).message || String(err);
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(mb >= 100 ? 0 : 1)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(gb >= 100 ? 0 : 1)} GB`;
}

function getCategoryBytes(summary: StorageSummaryView | null, id: string): number {
  return summary?.categories.find((c) => c.id === id)?.bytes ?? 0;
}

function getBreakdown(summary: StorageSummaryView | null, catId: string, key: string) {
  const cat = summary?.categories.find((c) => c.id === catId);
  return cat?.breakdown.find((b) => b.key === key) ?? { key, bytes: 0, itemCount: 0 };
}

export function StorageSection({
  api,
  bridge,
  locale,
  isEnterprise,
  isHostedWeb,
  serverUrl,
}: StorageSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const isDesktop = !isHostedWeb && bridge.isDesktop;
  const includeLocalStack = isDesktop && !isEnterprise && isLoopbackHost(serverUrl);

  const [serverSummary, setServerSummary] = useState<StorageSummaryView | null>(null);
  const [desktopSummary, setDesktopSummary] = useState<DesktopStorageSummaryView | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const [modal, setModal] = useState<ActiveModal | null>(null);
  const [busy, setBusy] = useState(false);

  // Modal option states
  const [includeMemories, setIncludeMemories] = useState(false);
  const [chatRangeDays, setChatRangeDays] = useState<string>("all");
  const [logRetainDays, setLogRetainDays] = useState<string>("7");
  const [sandboxRangeDays, setSandboxRangeDays] = useState<string>("all");
  const [showAllBots, setShowAllBots] = useState(false);

  // Space-saving auto-cleanup policy states
  const [policySettings, setPolicySettings] = useState<StoragePolicySettings>(DEFAULT_STORAGE_POLICY);
  const [policyEditable, setPolicyEditable] = useState<boolean>(!isEnterprise);
  const [policySaving, setPolicySaving] = useState(false);
  const [policySavedTick, setPolicySavedTick] = useState(0);
  const [policyError, setPolicyError] = useState<string | null>(null);
  const [desktopAutoClean, setDesktopAutoClean] = useState<DesktopStorageAutoCleanSettings>(() =>
    readDesktopStorageAutoCleanSettings(),
  );
  const savedNoticeTimer = useRef<number | null>(null);
  const [showPolicySaved, setShowPolicySaved] = useState(false);

  useEffect(() => {
    if (policySavedTick === 0) return;
    setShowPolicySaved(true);
    if (savedNoticeTimer.current !== null) {
      window.clearTimeout(savedNoticeTimer.current);
    }
    savedNoticeTimer.current = window.setTimeout(() => {
      setShowPolicySaved(false);
    }, 2400);
    return () => {
      if (savedNoticeTimer.current !== null) {
        window.clearTimeout(savedNoticeTimer.current);
      }
    };
  }, [policySavedTick]);

  const loadAll = useCallback(
    async (isInitial = false) => {
      if (isInitial) setLoading(true);
      else setRefreshing(true);
      setLoadError(null);

      const errors: string[] = [];
      let policyLoadError: string | null = null;
      const [srv, desk, policyRes] = await Promise.all([
        api?.getStorageSummary
          ? api.getStorageSummary().catch((err: unknown) => {
              errors.push(errorMessage(err));
              return null;
            })
          : Promise.resolve(null),
        isDesktop && bridge.getDesktopStorageSummary
          ? bridge.getDesktopStorageSummary(includeLocalStack).catch((err: unknown) => {
              errors.push(errorMessage(err));
              return null;
            })
          : Promise.resolve(null),
        api?.getStorageSettings
          ? api.getStorageSettings().catch((err: unknown) => {
              policyLoadError = errorMessage(err);
              return null;
            })
          : Promise.resolve(null),
      ]);

      if (srv) setServerSummary(srv);
      if (desk) setDesktopSummary(desk);
      if (policyRes) {
        setPolicySettings(policyRes.settings);
        setPolicyEditable(!isEnterprise && policyRes.editable);
        setPolicyError(null);
      } else {
        setPolicyEditable(false);
        if (policyLoadError) {
          setPolicyError(policyLoadError);
        }
      }
      if (errors.length > 0) {
        setLoadError(tv("storageLoadPartialError", { error: errors.join("; ") }));
      }
      setLoading(false);
      setRefreshing(false);
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [api, bridge, isDesktop, includeLocalStack, isEnterprise, locale],
  );

  useEffect(() => {
    void loadAll(true);
  }, [loadAll]);

  const segments = useMemo<CategorySegment[]>(() => {
    const botDataBytes = getCategoryBytes(serverSummary, "bot_data");
    const attachmentsBytes =
      getCategoryBytes(serverSummary, "attachments") +
      (desktopSummary?.attachmentPreviewCache.bytes ?? 0);
    const logsBytes =
      getCategoryBytes(serverSummary, "logs") +
      (desktopSummary?.localServiceLogs.bytes ?? 0) +
      (desktopSummary?.clientLogs.bytes ?? 0);
    const databaseOtherBytes = getCategoryBytes(serverSummary, "database_other");
    const modelsPluginsBytes = getCategoryBytes(serverSummary, "models_and_plugins");
    const runtimeAndCacheBytes =
      getCategoryBytes(serverSummary, "sandbox_workspace") +
      (desktopSummary?.localRuntime.bytes ?? 0) +
      (desktopSummary?.localEngine.bytes ?? 0) +
      (desktopSummary?.localBackups.bytes ?? 0) +
      (desktopSummary?.faviconCache.bytes ?? 0) +
      (desktopSummary?.otherClientCache.bytes ?? 0) +
      (desktopSummary?.draftAndStaging.bytes ?? 0);

    return [
      {
        id: "bot_data",
        labelKey: "storageCatBotData",
        bytes: botDataBytes,
        colorClass: "bg-[var(--status-info-dot)]",
      },
      {
        id: "attachments",
        labelKey: "storageCatAttachments",
        bytes: attachmentsBytes,
        colorClass: "bg-[var(--status-success-dot)]",
      },
      {
        id: "logs",
        labelKey: "storageCatLogs",
        bytes: logsBytes,
        colorClass: "bg-[var(--status-warning-dot)]",
      },
      {
        id: "database_other",
        labelKey: "storageCatDatabaseOther",
        bytes: databaseOtherBytes,
        colorClass: "bg-[var(--status-enterprise-dot)]",
      },
      {
        id: "models_and_plugins",
        labelKey: "storageCatModelsPlugins",
        bytes: modelsPluginsBytes,
        colorClass: "bg-[var(--accent)]",
      },
      {
        id: "runtime_and_cache",
        labelKey: "storageCatRuntimeCache",
        bytes: runtimeAndCacheBytes,
        colorClass: "bg-[var(--text-tertiary)]",
      },
    ];
  }, [serverSummary, desktopSummary]);

  const serverTotalBytes = useMemo(() => {
    return (
      getCategoryBytes(serverSummary, "bot_data") +
      getCategoryBytes(serverSummary, "attachments") +
      getCategoryBytes(serverSummary, "logs") +
      getCategoryBytes(serverSummary, "database_other") +
      getCategoryBytes(serverSummary, "models_and_plugins") +
      getCategoryBytes(serverSummary, "sandbox_workspace")
    );
  }, [serverSummary]);

  const localClientBytes = useMemo(() => {
    if (!isDesktop || !desktopSummary) return 0;
    return (
      desktopSummary.attachmentPreviewCache.bytes +
      desktopSummary.clientLogs.bytes +
      desktopSummary.faviconCache.bytes +
      desktopSummary.otherClientCache.bytes +
      desktopSummary.draftAndStaging.bytes
    );
  }, [isDesktop, desktopSummary]);

  const overviewSegments = useMemo<CategorySegment[]>(() => {
    if (!isEnterprise) return segments;
    const list: CategorySegment[] = [
      {
        id: "server_storage",
        labelKey: "storageEnterpriseCatServer",
        bytes: serverTotalBytes,
        colorClass: "bg-[var(--status-enterprise-dot)]",
      },
    ];
    if (isDesktop) {
      list.push({
        id: "local_client",
        labelKey: "storageEnterpriseCatLocal",
        bytes: localClientBytes,
        colorClass: "bg-[var(--status-info-dot)]",
      });
    }
    return list;
  }, [isEnterprise, segments, serverTotalBytes, isDesktop, localClientBytes]);

  const grandTotalBytes = useMemo(
    () => overviewSegments.reduce((sum, seg) => sum + seg.bytes, 0),
    [overviewSegments],
  );

  const bots = serverSummary?.bots ?? [];
  const totalBotMessages = useMemo(
    () => bots.reduce((sum, b) => sum + b.messageCount, 0),
    [bots],
  );
  const totalBotRuns = useMemo(
    () => bots.reduce((sum, b) => sum + b.runCount, 0),
    [bots],
  );
  const totalBotMemories = useMemo(
    () => bots.reduce((sum, b) => sum + b.memoryCount, 0),
    [bots],
  );

  const openModal = (next: ActiveModal) => {
    if (isEnterprise && !isEnterpriseLocalModal(next.kind)) return;
    setActionError(null);
    setIncludeMemories(false);
    setChatRangeDays("all");
    setLogRetainDays("7");
    setSandboxRangeDays("all");
    setModal(next);
  };

  const handleUpdateServerPolicy = async (patch: Partial<StoragePolicySettings>) => {
    if (!policyEditable || !api?.updateStorageSettings || policySaving) return;
    const prev = policySettings;
    const next: StoragePolicySettings = { ...prev, ...patch };
    setPolicySettings(next);
    setPolicyError(null);
    setPolicySaving(true);
    try {
      const saved = await api.updateStorageSettings(next);
      setPolicySettings(saved.settings);
      setPolicyEditable(!isEnterprise && saved.editable);
      setPolicySavedTick((n) => n + 1);
    } catch (err) {
      setPolicySettings(prev);
      setPolicyError(errorMessage(err));
    } finally {
      setPolicySaving(false);
    }
  };

  const handleUpdateDesktopAutoClean = (patch: Partial<DesktopStorageAutoCleanSettings>) => {
    const saved = writeDesktopStorageAutoCleanSettings({ ...desktopAutoClean, ...patch });
    setDesktopAutoClean(saved);
    setPolicySavedTick((n) => n + 1);
  };

  const handleConfirm = async () => {
    if (!modal || busy) return;
    if (isEnterprise && !isEnterpriseLocalModal(modal.kind)) return;
    setBusy(true);
    setActionError(null);
    setFeedback(null);

    let anySucceeded = false;
    const errors: string[] = [];

    try {
      if (modal.kind === "bots-all" || modal.kind === "bot-one") {
        if (!api?.cleanupStorageBots) {
          throw new Error("Server storage cleanup API unavailable");
        }
        const res = await api.cleanupStorageBots(
          modal.kind === "bots-all"
            ? { allBots: true, includeMemories }
            : { botIds: [modal.bot.botId], includeMemories },
        );
        anySucceeded = true;
        setFeedback(
          tv("storageBotCleanupSuccess", {
            bots: res.cleanedBotCount,
            messages: res.deletedMessages,
            runs: res.deletedRuns,
            memories: res.deletedMemories,
          }),
        );
      } else if (modal.kind === "attachments-orphans" || modal.kind === "attachments-chat") {
        const olderThanDays =
          modal.kind === "attachments-chat"
            ? chatRangeDays === "all"
              ? null
              : Number(chatRangeDays)
            : undefined;
        const [srvSettled, deskSettled] = await Promise.allSettled([
          api?.cleanupStorageAttachments
            ? api.cleanupStorageAttachments(
                modal.kind === "attachments-chat"
                  ? { scope: "chat_attachments", olderThanDays }
                  : { scope: "orphans_only" },
              )
            : Promise.resolve(null),
          isDesktop && bridge.cleanupDesktopStorage
            ? bridge.cleanupDesktopStorage({
                scope: "attachment_cache",
                includeLocalStack,
              })
            : Promise.resolve(null),
        ]);

        const srvRes = srvSettled.status === "fulfilled" ? srvSettled.value : null;
        const deskRes = deskSettled.status === "fulfilled" ? deskSettled.value : null;
        if (srvSettled.status === "rejected") errors.push(errorMessage(srvSettled.reason));
        if (deskSettled.status === "rejected") errors.push(errorMessage(deskSettled.reason));

        if (srvRes || deskRes) {
          anySucceeded = true;
          const freed = (srvRes?.freedBytes ?? 0) + (deskRes?.freedBytes ?? 0);
          setFeedback(
            deskRes
              ? tv("storageAttachmentsCleanupSuccess", {
                  bytes: formatBytes(freed),
                  assets: (srvRes?.deletedAssets ?? 0) + (srvRes?.deletedTempFiles ?? 0),
                  media: srvRes?.deletedPluginMediaFiles ?? 0,
                  cache: deskRes.deletedFiles,
                })
              : tv("storageAttachmentsCleanupSuccessServerOnly", {
                  bytes: formatBytes(freed),
                  assets: (srvRes?.deletedAssets ?? 0) + (srvRes?.deletedTempFiles ?? 0),
                  media: srvRes?.deletedPluginMediaFiles ?? 0,
                }),
          );
        }
      } else if (modal.kind === "logs") {
        const retainDays = logRetainDays === "all" ? 0 : Number(logRetainDays);
        const [srvSettled, deskSettled] = await Promise.allSettled([
          api?.cleanupStorageLogs
            ? api.cleanupStorageLogs({ retainDays })
            : Promise.resolve(null),
          isDesktop && bridge.cleanupDesktopStorage
            ? bridge.cleanupDesktopStorage({
                scope: "logs",
                retainDays,
                includeLocalStack,
              })
            : Promise.resolve(null),
        ]);

        const srvRes = srvSettled.status === "fulfilled" ? srvSettled.value : null;
        const deskRes = deskSettled.status === "fulfilled" ? deskSettled.value : null;
        if (srvSettled.status === "rejected") errors.push(errorMessage(srvSettled.reason));
        if (deskSettled.status === "rejected") errors.push(errorMessage(deskSettled.reason));

        if (srvRes || deskRes) {
          anySucceeded = true;
          const localFiles = (deskRes?.deletedFiles ?? 0) + (deskRes?.truncatedFiles ?? 0);
          setFeedback(
            deskRes
              ? tv("storageLogsCleanupSuccess", {
                  rows: srvRes?.totalDeletedRows ?? 0,
                  files: localFiles,
                  bytes: formatBytes(deskRes.freedBytes),
                })
              : tv("storageLogsCleanupSuccessServerOnly", {
                  rows: srvRes?.totalDeletedRows ?? 0,
                }),
          );
        }
      } else if (modal.kind === "sandbox-artifacts") {
        if (!api?.cleanupStorageSandbox) {
          throw new Error("Server sandbox cleanup API unavailable");
        }
        const olderThanDays = sandboxRangeDays === "all" ? null : Number(sandboxRangeDays);
        const res = await api.cleanupStorageSandbox({ olderThanDays });
        anySucceeded = true;
        setFeedback(
          tv("storageSandboxCleanupSuccess", {
            files: res.deletedFiles,
            bytes: formatBytes(res.freedBytes),
          }),
        );
      } else if (modal.kind === "client-cache") {
        if (!isDesktop || !bridge.cleanupDesktopStorage) {
          throw new Error("Desktop storage cleanup unavailable");
        }
        const deskRes = await bridge.cleanupDesktopStorage({
          scope: "client_cache",
          includeLocalStack,
        });
        anySucceeded = true;
        setFeedback(
          tv("storageClientCacheCleanupSuccess", {
            files: deskRes?.deletedFiles ?? 0,
            bytes: formatBytes(deskRes?.freedBytes ?? 0),
          }),
        );
      } else if (modal.kind === "local-attachment-cache") {
        if (!isDesktop || !bridge.cleanupDesktopStorage) {
          throw new Error("Desktop storage cleanup unavailable");
        }
        const deskRes = await bridge.cleanupDesktopStorage({
          scope: "attachment_cache",
          includeLocalStack: false,
        });
        anySucceeded = true;
        setFeedback(
          tv("storageLocalPreviewCleanupSuccess", {
            files: deskRes?.deletedFiles ?? 0,
            bytes: formatBytes(deskRes?.freedBytes ?? 0),
          }),
        );
      } else if (modal.kind === "local-logs") {
        if (!isDesktop || !bridge.cleanupDesktopStorage) {
          throw new Error("Desktop storage cleanup unavailable");
        }
        const retainDays = logRetainDays === "all" ? 0 : Number(logRetainDays);
        const deskRes = await bridge.cleanupDesktopStorage({
          scope: "logs",
          retainDays,
          includeLocalStack: false,
        });
        anySucceeded = true;
        const localFiles = (deskRes?.deletedFiles ?? 0) + (deskRes?.truncatedFiles ?? 0);
        setFeedback(
          tv("storageLocalLogsCleanupSuccess", {
            files: localFiles,
            bytes: formatBytes(deskRes?.freedBytes ?? 0),
          }),
        );
      }

      if (errors.length > 0) {
        setActionError(errors.join("; "));
      }
      if (anySucceeded) {
        setModal(null);
        await loadAll(false);
      }
    } catch (err) {
      setActionError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  if (loading && !serverSummary && !desktopSummary) {
    return (
      <div
        data-testid="settings-storage-loading"
        className="flex h-40 items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]"
      >
        <Spinner size={16} />
        <span>{t("storageRefreshing")}</span>
      </div>
    );
  }

  const refAssets = getBreakdown(serverSummary, "attachments", "referenced_assets");
  const orphanAssets = getBreakdown(serverSummary, "attachments", "orphan_assets");
  const tempUploads = getBreakdown(serverSummary, "attachments", "temp_uploads");
  const pluginMedia = getBreakdown(serverSummary, "attachments", "plugin_media");
  const outcomeLibrary = getBreakdown(serverSummary, "database_other", "outcomes_and_library");
  const voiceModels = getBreakdown(serverSummary, "models_and_plugins", "voice_models");
  const pluginState = getBreakdown(serverSummary, "models_and_plugins", "plugin_state");
  const legacyOsSandbox = getBreakdown(serverSummary, "sandbox_workspace", "os_sandbox");
  const runtimeBreakdown = getBreakdown(serverSummary, "sandbox_workspace", "os_sandbox_runtime");
  const artifactBreakdown = getBreakdown(
    serverSummary,
    "sandbox_workspace",
    "os_sandbox_artifacts",
  );
  const osSandboxRuntime = serverSummary?.sandboxSummary
    ? {
        bytes: serverSummary.sandboxSummary.runtimeBytes,
        itemCount: serverSummary.sandboxSummary.runtimeFileCount,
      }
    : runtimeBreakdown.bytes > 0 || runtimeBreakdown.itemCount > 0
      ? runtimeBreakdown
      : { bytes: 0, itemCount: 0 };
  const osSandboxArtifacts = serverSummary?.sandboxSummary
    ? {
        bytes: serverSummary.sandboxSummary.artifactBytes,
        itemCount: serverSummary.sandboxSummary.artifactFileCount,
      }
    : artifactBreakdown.bytes > 0 || artifactBreakdown.itemCount > 0
      ? artifactBreakdown
      : legacyOsSandbox;

  const localLogsBytes =
    (desktopSummary?.localServiceLogs.bytes ?? 0) + (desktopSummary?.clientLogs.bytes ?? 0);
  const localLogsCount =
    (desktopSummary?.localServiceLogs.fileCount ?? 0) + (desktopSummary?.clientLogs.fileCount ?? 0);
  const localRuntimeBytes =
    (desktopSummary?.localRuntime.bytes ?? 0) + (desktopSummary?.localEngine.bytes ?? 0);
  const localRuntimeCount =
    (desktopSummary?.localRuntime.fileCount ?? 0) + (desktopSummary?.localEngine.fileCount ?? 0);
  const desktopGeneralCacheBytes =
    (desktopSummary?.faviconCache.bytes ?? 0) + (desktopSummary?.otherClientCache.bytes ?? 0);

  const botDataSegment = segments.find((s) => s.id === "bot_data");
  const attachmentsSegment = segments.find((s) => s.id === "attachments");
  const logsSegment = segments.find((s) => s.id === "logs");

  const confirmMemoryCount =
    modal?.kind === "bot-one" ? modal.bot.memoryCount : totalBotMemories;

  return (
    <div data-testid="settings-storage-panel" className="space-y-6">
      <SettingsIntro>{isEnterprise ? t("storageEnterpriseIntro") : t("storageIntro")}</SettingsIntro>

      {loadError ? <Banner tone="warning">{loadError}</Banner> : null}
      {feedback ? (
        <Banner tone="success" data-testid="storage-feedback-banner">
          {feedback}
        </Banner>
      ) : null}
      {actionError && !modal ? <Banner tone="danger">{actionError}</Banner> : null}

      {/* Top overview card: grand total + stacked proportional bar + category legend */}
      <SettingsGroup testId="storage-overview-group">
        <div className="space-y-4 px-4 py-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="min-w-0 space-y-1">
              <div className="flex items-center gap-2 text-[12px] font-medium text-[var(--text-secondary)]">
                <HardDrive className="size-3.5 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                <span>{isEnterprise ? t("storageEnterpriseTotalUsage") : t("storageTotalUsage")}</span>
              </div>
              <div
                data-testid="storage-grand-total"
                className="font-[var(--bs-font-display)] text-[24px] font-semibold leading-7 tracking-[-0.02em] text-[var(--text-primary)] tabular-nums"
              >
                {formatBytes(grandTotalBytes)}
              </div>
              <div className="text-[12px] leading-[17px] text-[var(--text-secondary)]">
                {isEnterprise
                  ? isDesktop
                    ? t("storageEnterpriseTotalSubtitle")
                    : t("storageEnterpriseTotalSubtitleWeb")
                  : isDesktop
                    ? t("storageTotalSubtitle")
                    : t("storageTotalSubtitleWeb")}
              </div>
            </div>
            <Button
              variant="secondary"
              size="sm"
              disabled={refreshing}
              onClick={() => void loadAll(false)}
              data-testid="storage-refresh-btn"
            >
              <RefreshCw
                className={`size-3.5 ${refreshing ? "animate-spin" : ""}`}
                strokeWidth={1.75}
              />
              <span>{refreshing ? t("storageRefreshing") : t("storageRefresh")}</span>
            </Button>
          </div>

          {/* Stacked proportional bar */}
          <div
            data-testid="storage-usage-bar"
            className="flex h-3 w-full overflow-hidden rounded-full bg-[var(--surface-sunken)]"
            role="img"
            aria-label={isEnterprise ? t("storageEnterpriseTotalUsage") : t("storageTotalUsage")}
          >
            {grandTotalBytes > 0 ? (
              overviewSegments.map((seg) => {
                if (seg.bytes <= 0) return null;
                const pct = Math.max(1.5, (seg.bytes / grandTotalBytes) * 100);
                return (
                  <div
                    key={seg.id}
                    data-testid={`storage-bar-${seg.id}`}
                    className={`${seg.colorClass} h-full border-r border-[var(--surface-elevated)] last:border-r-0 transition-all duration-300`}
                    style={{ width: `${pct}%` }}
                    title={`${t(seg.labelKey)}: ${formatBytes(seg.bytes)}`}
                  />
                );
              })
            ) : (
              <div className="flex w-full items-center justify-center text-[10px] text-[var(--text-tertiary)]">
                {t("storageEmptyUsage")}
              </div>
            )}
          </div>

          {/* Legend grid */}
          <div className="grid grid-cols-1 gap-x-4 gap-y-2 sm:grid-cols-2">
            {overviewSegments.map((seg) => {
              const pct =
                grandTotalBytes > 0 ? Math.round((seg.bytes / grandTotalBytes) * 100) : 0;
              return (
                <div
                  key={seg.id}
                  data-testid={`storage-legend-${seg.id}`}
                  className="flex items-center justify-between gap-2 text-[12px]"
                >
                  <span className="flex min-w-0 items-center gap-2 text-[var(--text-secondary)]">
                    <span className={`size-2.5 shrink-0 rounded-full ${seg.colorClass}`} />
                    <span className="truncate">{t(seg.labelKey)}</span>
                  </span>
                  <span className="shrink-0 font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(seg.bytes)}
                    <span className="ml-1.5 text-[11px] font-normal text-[var(--text-tertiary)]">
                      {pct}%
                    </span>
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      </SettingsGroup>

      {isEnterprise ? (
        <>
          {/* Enterprise Group 1: Local Client Storage (cleanable by employee) */}
          <div data-testid="storage-enterprise-local-section">
            <SectionLabel
              action={
                <span
                  data-testid="storage-enterprise-local-total"
                  className="text-[12px] font-medium tabular-nums text-[var(--text-secondary)]"
                >
                  {formatBytes(localClientBytes)}
                </span>
              }
            >
              <span className="inline-flex items-center gap-1.5">
                <Laptop className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                <span>{t("storageEnterpriseSectionLocal")}</span>
              </span>
            </SectionLabel>
            <SettingsGroup testId="storage-enterprise-local-group">
              {isDesktop ? (
                <>
                  <SettingsRow
                    title={t("storageAttachmentsLocalPreview")}
                    description={tv("storageAttachmentsLocalPreviewDesc", {
                      count: desktopSummary?.attachmentPreviewCache.fileCount ?? 0,
                    })}
                    control={
                      <div className="flex items-center gap-2.5">
                        <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                          {formatBytes(desktopSummary?.attachmentPreviewCache.bytes ?? 0)}
                        </span>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={!bridge.cleanupDesktopStorage || busy}
                          onClick={() => openModal({ kind: "local-attachment-cache" })}
                          data-testid="storage-clean-local-preview-cache-btn"
                        >
                          {t("storageLocalPreviewCleanBtn")}
                        </Button>
                      </div>
                    }
                  />
                  <SettingsRow
                    title={t("storageLocalLogsTitle")}
                    description={tv("storageLogsClientOnlyFilesDesc", {
                      count: desktopSummary?.clientLogs.fileCount ?? 0,
                    })}
                    control={
                      <div className="flex items-center gap-2.5">
                        <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                          {formatBytes(desktopSummary?.clientLogs.bytes ?? 0)}
                        </span>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={!bridge.cleanupDesktopStorage || busy}
                          onClick={() => openModal({ kind: "local-logs" })}
                          data-testid="storage-clean-local-logs-btn"
                        >
                          {t("storageLocalLogsCleanBtn")}
                        </Button>
                      </div>
                    }
                  />
                  <SettingsRow
                    title={t("storageCompClientCache")}
                    description={tv("storageCompClientCacheDesc", {
                      cache: formatBytes(desktopGeneralCacheBytes),
                      drafts: formatBytes(desktopSummary?.draftAndStaging.bytes ?? 0),
                    })}
                    control={
                      <div className="flex items-center gap-2.5">
                        <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                          {formatBytes(
                            desktopGeneralCacheBytes +
                              (desktopSummary?.draftAndStaging.bytes ?? 0),
                          )}
                        </span>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={!bridge.cleanupDesktopStorage || busy}
                          onClick={() => openModal({ kind: "client-cache" })}
                          data-testid="storage-clean-client-cache-btn"
                        >
                          {t("storageCompCleanClientCache")}
                        </Button>
                      </div>
                    }
                  />
                </>
              ) : (
                <div className="px-4 py-3 text-[12px] text-[var(--text-secondary)]">
                  {t("storageEnterpriseLocalWebNote")}
                </div>
              )}
            </SettingsGroup>
          </div>

          {/* Enterprise Group 2: Server Storage (strictly read-only) */}
          <div data-testid="storage-enterprise-server-section" className="space-y-4">
            <SectionLabel
              action={
                <span className="inline-flex items-center gap-2">
                  <Badge tone="neutral" size="sm">
                    {t("storageEnterpriseReadOnlyBadge")}
                  </Badge>
                  <span
                    data-testid="storage-enterprise-server-total"
                    className="text-[12px] font-medium tabular-nums text-[var(--text-secondary)]"
                  >
                    {formatBytes(serverTotalBytes)}
                  </span>
                </span>
              }
            >
              <span className="inline-flex items-center gap-1.5">
                <Server className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                <span>{t("storageEnterpriseSectionServer")}</span>
              </span>
            </SectionLabel>

            {/* Server Bots (read-only) */}
            <SettingsGroup testId="storage-bots-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <Bot className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageCatBotData")}</span>
                  </span>
                }
                description={tv("storageBotsSummaryDesc", {
                  messages: totalBotMessages,
                  runs: totalBotRuns,
                  memories: totalBotMemories,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(getCategoryBytes(serverSummary, "bot_data"))}
                  </span>
                }
              />
              {bots.length === 0 ? (
                <div className="px-4 py-3 text-[12px] text-[var(--text-tertiary)]">
                  {t("storageBotsEmpty")}
                </div>
              ) : (
                <>
                  {(showAllBots ? bots : bots.slice(0, 5)).map((bot) => (
                    <SettingsRow
                      key={bot.botId}
                      title={bot.name}
                      description={tv("storageBotRowMeta", {
                        messages: bot.messageCount,
                        runs: bot.runCount,
                        memories: bot.memoryCount,
                        attachments: formatBytes(bot.attachmentBytes),
                      })}
                      control={
                        <span className="text-[12px] tabular-nums text-[var(--text-secondary)]">
                          {formatBytes(bot.estimatedBytes)}
                        </span>
                      }
                    />
                  ))}
                  {bots.length > 5 ? (
                    <div className="flex justify-center border-t border-[var(--border-hairline)] px-4 py-2">
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => setShowAllBots((v) => !v)}
                        data-testid="storage-bots-toggle-more"
                      >
                        {showAllBots
                          ? t("storageBotsShowLess")
                          : tv("storageBotsShowMore", { count: bots.length - 5 })}
                      </Button>
                    </div>
                  ) : null}
                </>
              )}
            </SettingsGroup>

            {/* Server Attachments, Logs & Components (read-only) */}
            <SettingsGroup testId="storage-enterprise-server-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <FileArchive className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageAttachmentsServerAssets")}</span>
                  </span>
                }
                description={tv("storageAttachmentsServerAssetsDesc", {
                  referenced: formatBytes(refAssets.bytes),
                  orphan: formatBytes(orphanAssets.bytes),
                  temp: formatBytes(tempUploads.bytes),
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(refAssets.bytes + orphanAssets.bytes + tempUploads.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageAttachmentsPluginMedia")}
                description={tv("storageAttachmentsPluginMediaDesc", {
                  count: pluginMedia.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(pluginMedia.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <ScrollText className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageLogsServerDb")}</span>
                  </span>
                }
                description={tv("storageLogsServerDbDesc", {
                  events: serverSummary?.logsSummary.eventCount ?? 0,
                  jobs: serverSummary?.logsSummary.finishedJobCount ?? 0,
                  plugins: serverSummary?.logsSummary.pluginLogCount ?? 0,
                  routines: serverSummary?.logsSummary.routineExecutionCount ?? 0,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(serverSummary?.logsSummary.totalBytes ?? 0)}
                  </span>
                }
              />
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <Database className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageCompDatabaseOther")}</span>
                  </span>
                }
                description={tv("storageCompDatabaseOtherDesc", {
                  count: outcomeLibrary.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(getCategoryBytes(serverSummary, "database_other"))}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompVoiceModels")}
                description={tv("storageCompVoiceModelsDesc", {
                  count: voiceModels.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(voiceModels.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompPluginState")}
                description={tv("storageCompPluginStateDesc", {
                  count: pluginState.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(pluginState.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-2">
                    <span>{t("storageCompOsSandboxRuntime")}</span>
                    <Badge tone="neutral" size="sm">
                      {t("storageCompOsSandboxRuntimeBadge")}
                    </Badge>
                  </span>
                }
                description={tv("storageCompOsSandboxRuntimeDesc", {
                  count: osSandboxRuntime.itemCount,
                })}
                control={
                  <span
                    data-testid="storage-sandbox-runtime-size"
                    className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]"
                  >
                    {formatBytes(osSandboxRuntime.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompOsSandboxArtifacts")}
                description={tv("storageCompOsSandboxArtifactsDesc", {
                  count: osSandboxArtifacts.itemCount,
                })}
                control={
                  <span
                    data-testid="storage-sandbox-artifacts-size"
                    className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]"
                  >
                    {formatBytes(osSandboxArtifacts.bytes)}
                  </span>
                }
              />
            </SettingsGroup>
          </div>
        </>
      ) : (
        <>
          {/* Section 1: Bot Data */}
          <div>
            <SectionLabel
              action={
                <span className="text-[12px] font-medium tabular-nums text-[var(--text-secondary)]">
                  {formatBytes(botDataSegment?.bytes ?? 0)}
                </span>
              }
            >
              {t("storageSectionBots")}
            </SectionLabel>
            <SettingsGroup testId="storage-bots-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <Bot className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageCatBotData")}</span>
                  </span>
                }
                description={tv("storageBotsSummaryDesc", {
                  messages: totalBotMessages,
                  runs: totalBotRuns,
                  memories: totalBotMemories,
                })}
                control={
                  <Button
                    variant="danger"
                    size="sm"
                    disabled={!api?.cleanupStorageBots || bots.length === 0 || busy}
                    onClick={() => openModal({ kind: "bots-all" })}
                    data-testid="storage-clean-all-bots-btn"
                  >
                    <Trash2 className="size-3.5" strokeWidth={1.75} />
                    <span>{t("storageBotsCleanAll")}</span>
                  </Button>
                }
              />
              {bots.length === 0 ? (
                <div className="px-4 py-3 text-[12px] text-[var(--text-tertiary)]">
                  {t("storageBotsEmpty")}
                </div>
              ) : (
                <>
                  {(showAllBots ? bots : bots.slice(0, 5)).map((bot) => (
                    <SettingsRow
                      key={bot.botId}
                      title={bot.name}
                      description={tv("storageBotRowMeta", {
                        messages: bot.messageCount,
                        runs: bot.runCount,
                        memories: bot.memoryCount,
                        attachments: formatBytes(bot.attachmentBytes),
                      })}
                      control={
                        <div className="flex items-center gap-2.5">
                          <span className="text-[12px] tabular-nums text-[var(--text-secondary)]">
                            {formatBytes(bot.estimatedBytes)}
                          </span>
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={!api?.cleanupStorageBots || busy}
                            onClick={() => openModal({ kind: "bot-one", bot })}
                            data-testid={`storage-clean-bot-${bot.botId}`}
                          >
                            {t("storageBotsCleanOne")}
                          </Button>
                        </div>
                      }
                    />
                  ))}
                  {bots.length > 5 ? (
                    <div className="flex justify-center border-t border-[var(--border-hairline)] px-4 py-2">
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => setShowAllBots((v) => !v)}
                        data-testid="storage-bots-toggle-more"
                      >
                        {showAllBots
                          ? t("storageBotsShowLess")
                          : tv("storageBotsShowMore", { count: bots.length - 5 })}
                      </Button>
                    </div>
                  ) : null}
                </>
              )}
            </SettingsGroup>
          </div>

          {/* Section 2: Attachments & Media */}
          <div>
            <SectionLabel
              action={
                <span className="text-[12px] font-medium tabular-nums text-[var(--text-secondary)]">
                  {formatBytes(attachmentsSegment?.bytes ?? 0)}
                </span>
              }
            >
              {t("storageSectionAttachments")}
            </SectionLabel>
            <SettingsGroup testId="storage-attachments-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <FileArchive className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageAttachmentsServerAssets")}</span>
                  </span>
                }
                description={tv("storageAttachmentsServerAssetsDesc", {
                  referenced: formatBytes(refAssets.bytes),
                  orphan: formatBytes(orphanAssets.bytes),
                  temp: formatBytes(tempUploads.bytes),
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(refAssets.bytes + orphanAssets.bytes + tempUploads.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageAttachmentsPluginMedia")}
                description={tv("storageAttachmentsPluginMediaDesc", {
                  count: pluginMedia.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(pluginMedia.bytes)}
                  </span>
                }
              />
              {isDesktop ? (
                <SettingsRow
                  title={t("storageAttachmentsLocalPreview")}
                  description={tv("storageAttachmentsLocalPreviewDesc", {
                    count: desktopSummary?.attachmentPreviewCache.fileCount ?? 0,
                  })}
                  control={
                    <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                      {formatBytes(desktopSummary?.attachmentPreviewCache.bytes ?? 0)}
                    </span>
                  }
                />
              ) : null}
              <SettingsRow
                title={t("storageSectionAttachments")}
                control={
                  <div className="flex flex-wrap items-center justify-end gap-2">
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={(!api?.cleanupStorageAttachments && !isDesktop) || busy}
                      onClick={() => openModal({ kind: "attachments-orphans" })}
                      data-testid="storage-clean-orphan-attachments-btn"
                    >
                      {t("storageAttachmentsCleanOrphans")}
                    </Button>
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={!api?.cleanupStorageAttachments || busy}
                      onClick={() => openModal({ kind: "attachments-chat" })}
                      data-testid="storage-clean-chat-attachments-btn"
                    >
                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                      <span>{t("storageAttachmentsCleanChat")}</span>
                    </Button>
                  </div>
                }
              />
            </SettingsGroup>
          </div>

          {/* Section 3: Logs & Run Records */}
          <div>
            <SectionLabel
              action={
                <span className="text-[12px] font-medium tabular-nums text-[var(--text-secondary)]">
                  {formatBytes(logsSegment?.bytes ?? 0)}
                </span>
              }
            >
              {t("storageSectionLogs")}
            </SectionLabel>
            <SettingsGroup testId="storage-logs-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <ScrollText className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageLogsServerDb")}</span>
                  </span>
                }
                description={tv("storageLogsServerDbDesc", {
                  events: serverSummary?.logsSummary.eventCount ?? 0,
                  jobs: serverSummary?.logsSummary.finishedJobCount ?? 0,
                  plugins: serverSummary?.logsSummary.pluginLogCount ?? 0,
                  routines: serverSummary?.logsSummary.routineExecutionCount ?? 0,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(serverSummary?.logsSummary.totalBytes ?? 0)}
                  </span>
                }
              />
              {isDesktop ? (
                <SettingsRow
                  title={t("storageLogsLocalFiles")}
                  description={
                    includeLocalStack
                      ? tv("storageLogsLocalFilesDesc", { count: localLogsCount })
                      : tv("storageLogsClientOnlyFilesDesc", { count: localLogsCount })
                  }
                  control={
                    <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                      {formatBytes(localLogsBytes)}
                    </span>
                  }
                />
              ) : null}
              <SettingsRow
                title={t("storageSectionLogs")}
                control={
                  <Button
                    variant="danger"
                    size="sm"
                    disabled={(!api?.cleanupStorageLogs && !isDesktop) || busy}
                    onClick={() => openModal({ kind: "logs" })}
                    data-testid="storage-clean-logs-btn"
                  >
                    <Trash2 className="size-3.5" strokeWidth={1.75} />
                    <span>{t("storageLogsCleanButton")}</span>
                  </Button>
                }
              />
            </SettingsGroup>
          </div>

          {/* Section 4: Other Suite Components */}
          <div>
            <SectionLabel>{t("storageSectionComponents")}</SectionLabel>
            <SettingsGroup testId="storage-components-group">
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-1.5">
                    <Database className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                    <span>{t("storageCompDatabaseOther")}</span>
                  </span>
                }
                description={tv("storageCompDatabaseOtherDesc", {
                  count: outcomeLibrary.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(getCategoryBytes(serverSummary, "database_other"))}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompVoiceModels")}
                description={tv("storageCompVoiceModelsDesc", {
                  count: voiceModels.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(voiceModels.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompPluginState")}
                description={tv("storageCompPluginStateDesc", {
                  count: pluginState.itemCount,
                })}
                control={
                  <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                    {formatBytes(pluginState.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={
                  <span className="inline-flex items-center gap-2">
                    <span>{t("storageCompOsSandboxRuntime")}</span>
                    <Badge tone="neutral" size="sm">
                      {t("storageCompOsSandboxRuntimeBadge")}
                    </Badge>
                  </span>
                }
                description={tv("storageCompOsSandboxRuntimeDesc", {
                  count: osSandboxRuntime.itemCount,
                })}
                control={
                  <span
                    data-testid="storage-sandbox-runtime-size"
                    className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]"
                  >
                    {formatBytes(osSandboxRuntime.bytes)}
                  </span>
                }
              />
              <SettingsRow
                title={t("storageCompOsSandboxArtifacts")}
                description={tv("storageCompOsSandboxArtifactsDesc", {
                  count: osSandboxArtifacts.itemCount,
                })}
                control={
                  <div className="flex items-center gap-2.5">
                    <span
                      data-testid="storage-sandbox-artifacts-size"
                      className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]"
                    >
                      {formatBytes(osSandboxArtifacts.bytes)}
                    </span>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={!api?.cleanupStorageSandbox || busy}
                      onClick={() => openModal({ kind: "sandbox-artifacts" })}
                      data-testid="storage-clean-sandbox-artifacts-btn"
                    >
                      {t("storageCompOsSandboxCleanBtn")}
                    </Button>
                  </div>
                }
              />
              {isDesktop && (desktopSummary?.localInstalled || localRuntimeBytes > 0) ? (
                <SettingsRow
                  title={t("storageCompLocalRuntime")}
                  description={tv("storageCompLocalRuntimeDesc", {
                    count: localRuntimeCount,
                  })}
                  control={
                    <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                      {formatBytes(localRuntimeBytes)}
                    </span>
                  }
                />
              ) : null}
              {isDesktop &&
              (desktopSummary?.localInstalled || (desktopSummary?.localBackups.bytes ?? 0) > 0) ? (
                <SettingsRow
                  title={t("storageCompLocalBackups")}
                  description={tv("storageCompLocalBackupsDesc", {
                    count: desktopSummary?.localBackups.fileCount ?? 0,
                  })}
                  control={
                    <span className="text-[12.5px] font-medium tabular-nums text-[var(--text-primary)]">
                      {formatBytes(desktopSummary?.localBackups.bytes ?? 0)}
                    </span>
                  }
                />
              ) : null}
              {isDesktop ? (
                <SettingsRow
                  title={t("storageCompClientCache")}
                  description={tv("storageCompClientCacheDesc", {
                    cache: formatBytes(desktopGeneralCacheBytes),
                    drafts: formatBytes(desktopSummary?.draftAndStaging.bytes ?? 0),
                  })}
                  control={
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={!bridge.cleanupDesktopStorage || busy}
                      onClick={() => openModal({ kind: "client-cache" })}
                      data-testid="storage-clean-client-cache-btn"
                    >
                      {t("storageCompCleanClientCache")}
                    </Button>
                  }
                />
              ) : null}
            </SettingsGroup>
          </div>
        </>
      )}

      {/* Bottom Section: Space-Saving & Auto-Cleanup Settings */}
      <div data-testid="storage-space-saving-section">
        <SectionLabel
          action={
            <span className="inline-flex items-center gap-2 text-[12px] text-[var(--text-secondary)]">
              {policySaving ? (
                <span>{t("storageSpaceSavingSaving")}</span>
              ) : showPolicySaved ? (
                <Badge tone="success" size="sm" data-testid="storage-policy-saved-badge">
                  {t("storageSpaceSavingSaved")}
                </Badge>
              ) : isEnterprise ? (
                <Badge tone="neutral" size="sm">
                  {t("storageEnterpriseReadOnlyBadge")}
                </Badge>
              ) : null}
            </span>
          }
        >
          <span className="inline-flex items-center gap-1.5">
            <SlidersHorizontal
              className="size-3.5 text-[var(--text-secondary)]"
              strokeWidth={1.75}
            />
            <span>{t("storageSectionSpaceSaving")}</span>
          </span>
        </SectionLabel>
        {policyError ? (
          <div className="mb-3">
            <Banner tone="danger" data-testid="storage-policy-error-banner">
              {policyError}
            </Banner>
          </div>
        ) : null}
        <SettingsGroup testId="storage-space-saving-group">
          {isEnterprise ? (
            <div className="px-4 py-2.5 text-[12px] leading-[17px] text-[var(--text-secondary)]">
              {t("storageSpaceSavingEnterpriseNote")}
            </div>
          ) : null}
          <SettingsRow
            title={t("storagePolicyTrashTitle")}
            description={t("storagePolicyTrashDesc")}
            control={
              <Select
                value={encodeOptionalDays(policySettings.trashRetentionDays, "never")}
                onValueChange={(val) =>
                  void handleUpdateServerPolicy({ trashRetentionDays: decodeOptionalDays(val) })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                data-testid="storage-policy-trash-select"
                options={buildRetentionOptions(
                  [7, 14, 30, 90],
                  policySettings.trashRetentionDays,
                  "never",
                  t("storagePolicyOptionNever"),
                  (days) => tv("storagePolicyOptionDays", { days }),
                )}
              />
            }
          />
          <SettingsRow
            title={t("storagePolicyArchivedBotsTitle")}
            description={t("storagePolicyArchivedBotsDesc")}
            control={
              <Select
                value={encodeOptionalDays(policySettings.archivedBotFilesRetentionDays, "never")}
                onValueChange={(val) =>
                  void handleUpdateServerPolicy({
                    archivedBotFilesRetentionDays: decodeOptionalDays(val),
                  })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                data-testid="storage-policy-archived-bots-select"
                options={buildRetentionOptions(
                  [7, 14, 30, 90],
                  policySettings.archivedBotFilesRetentionDays,
                  "never",
                  t("storagePolicyOptionNever"),
                  (days) => tv("storagePolicyOptionDays", { days }),
                )}
              />
            }
          />
          <SettingsRow
            title={t("storagePolicyLogsTitle")}
            description={t("storagePolicyLogsDesc")}
            control={
              <Select
                value={encodeOptionalDays(policySettings.logRetentionDays, "never")}
                onValueChange={(val) =>
                  void handleUpdateServerPolicy({ logRetentionDays: decodeOptionalDays(val) })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                data-testid="storage-policy-logs-select"
                options={buildRetentionOptions(
                  [7, 14, 30, 90],
                  policySettings.logRetentionDays,
                  "never",
                  t("storagePolicyOptionNever"),
                  (days) => tv("storagePolicyOptionDays", { days }),
                )}
              />
            }
          />
          <SettingsRow
            title={t("storagePolicyOrphansTitle")}
            description={t("storagePolicyOrphansDesc")}
            control={
              <Switch
                checked={policySettings.autoCleanOrphanAssets}
                onCheckedChange={(checked) =>
                  void handleUpdateServerPolicy({ autoCleanOrphanAssets: checked })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                ariaLabel={t("storagePolicyOrphansTitle")}
              />
            }
          />
          <SettingsRow
            title={t("storagePolicySandboxTitle")}
            description={t("storagePolicySandboxDesc")}
            control={
              <Select
                value={encodeOptionalDays(policySettings.sandboxArtifactRetentionDays, "off")}
                onValueChange={(val) =>
                  void handleUpdateServerPolicy({
                    sandboxArtifactRetentionDays: decodeOptionalDays(val),
                  })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                data-testid="storage-policy-sandbox-select"
                options={buildRetentionOptions(
                  [7, 14, 30, 90],
                  policySettings.sandboxArtifactRetentionDays,
                  "off",
                  t("storagePolicyOptionOff"),
                  (days) => tv("storagePolicyOptionDays", { days }),
                  true,
                )}
              />
            }
          />
          <SettingsRow
            title={t("storagePolicyChatAttTitle")}
            description={t("storagePolicyChatAttDesc")}
            control={
              <Select
                value={encodeOptionalDays(policySettings.chatAttachmentRetentionDays, "off")}
                onValueChange={(val) =>
                  void handleUpdateServerPolicy({
                    chatAttachmentRetentionDays: decodeOptionalDays(val),
                  })
                }
                disabled={!policyEditable || policySaving || !api?.updateStorageSettings}
                data-testid="storage-policy-chat-att-select"
                options={buildRetentionOptions(
                  [30, 90, 180],
                  policySettings.chatAttachmentRetentionDays,
                  "off",
                  t("storagePolicyOptionOff"),
                  (days) => tv("storagePolicyOptionDays", { days }),
                  true,
                )}
              />
            }
          />
          {isDesktop ? (
            <>
              <SettingsRow
                title={t("storagePolicyLocalPreviewTitle")}
                description={t("storagePolicyLocalPreviewDesc")}
                control={
                  <Select
                    value={encodeOptionalDays(desktopAutoClean.previewCacheRetentionDays, "off")}
                    onValueChange={(val) =>
                      handleUpdateDesktopAutoClean({
                        previewCacheRetentionDays: decodeOptionalDays(val),
                      })
                    }
                    data-testid="storage-policy-local-preview-select"
                    options={[
                      { value: "off", label: t("storagePolicyOptionOff") },
                      { value: "7", label: tv("storagePolicyOptionDays", { days: 7 }) },
                      { value: "14", label: tv("storagePolicyOptionDays", { days: 14 }) },
                      { value: "30", label: tv("storagePolicyOptionDays", { days: 30 }) },
                    ]}
                  />
                }
              />
              <SettingsRow
                title={t("storagePolicyLocalLogsTitle")}
                description={t("storagePolicyLocalLogsDesc")}
                control={
                  <Select
                    value={encodeOptionalDays(desktopAutoClean.localLogsRetentionDays, "off")}
                    onValueChange={(val) =>
                      handleUpdateDesktopAutoClean({
                        localLogsRetentionDays: decodeOptionalDays(val),
                      })
                    }
                    data-testid="storage-policy-local-logs-select"
                    options={[
                      { value: "off", label: t("storagePolicyOptionOff") },
                      { value: "7", label: tv("storagePolicyOptionDays", { days: 7 }) },
                      { value: "14", label: tv("storagePolicyOptionDays", { days: 14 }) },
                      { value: "30", label: tv("storagePolicyOptionDays", { days: 30 }) },
                    ]}
                  />
                }
              />
            </>
          ) : null}
        </SettingsGroup>
      </div>

      {/* Confirmation Modal */}
      <Modal
        open={modal !== null}
        onOpenChange={(open) => {
          if (!open && !busy) setModal(null);
        }}
        title={
          modal?.kind === "bots-all" || modal?.kind === "bot-one"
            ? t("storageBotConfirmTitle")
            : modal?.kind === "attachments-orphans"
              ? t("storageAttachmentsOrphanConfirmTitle")
              : modal?.kind === "attachments-chat"
                ? t("storageAttachmentsChatConfirmTitle")
                : modal?.kind === "logs"
                  ? t("storageLogsConfirmTitle")
                  : modal?.kind === "sandbox-artifacts"
                    ? t("storageSandboxConfirmTitle")
                    : modal?.kind === "local-attachment-cache"
                      ? t("storageLocalPreviewConfirmTitle")
                      : modal?.kind === "local-logs"
                        ? t("storageLocalLogsConfirmTitle")
                        : t("storageClientCacheConfirmTitle")
        }
        description={
          modal?.kind === "bots-all"
            ? tv("storageBotConfirmAllDesc", { count: bots.length })
            : modal?.kind === "bot-one"
              ? tv("storageBotConfirmOneDesc", { name: modal.bot.name })
              : modal?.kind === "attachments-orphans"
                ? t("storageAttachmentsOrphanConfirmDesc")
                : modal?.kind === "attachments-chat"
                  ? t("storageAttachmentsChatConfirmDesc")
                  : modal?.kind === "logs"
                    ? t("storageLogsConfirmDesc")
                    : modal?.kind === "sandbox-artifacts"
                      ? t("storageSandboxConfirmDesc")
                      : modal?.kind === "local-attachment-cache"
                        ? t("storageLocalPreviewConfirmDesc")
                        : modal?.kind === "local-logs"
                          ? t("storageLocalLogsConfirmDesc")
                          : t("storageClientCacheConfirmDesc")
        }
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy}
              onClick={() => setModal(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={busy}
              onClick={() => void handleConfirm()}
              data-testid="storage-confirm-cleanup-btn"
            >
              {busy ? t("storageCleaning") : t("storageConfirmAction")}
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          {actionError ? <Banner tone="danger">{actionError}</Banner> : null}

          {modal?.kind === "bots-all" || modal?.kind === "bot-one" ? (
            <div className="flex items-start justify-between gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--surface-sunken)] p-3">
              <div className="space-y-0.5">
                <div className="text-[13px] font-medium text-[var(--text-primary)]">
                  {tv("storageBotIncludeMemoriesLabel", { count: confirmMemoryCount })}
                </div>
                <div className="text-[12px] text-[var(--text-secondary)]">
                  {t("storageBotIncludeMemoriesHint")}
                </div>
              </div>
              <Switch
                checked={includeMemories}
                onCheckedChange={setIncludeMemories}
                ariaLabel={tv("storageBotIncludeMemoriesLabel", { count: confirmMemoryCount })}
                data-testid="storage-include-memories-switch"
              />
            </div>
          ) : null}

          {modal?.kind === "attachments-chat" ? (
            <div className="flex items-center justify-between gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--surface-sunken)] p-3">
              <span className="text-[13px] font-medium text-[var(--text-primary)]">
                {t("storageAttachmentsRangeLabel")}
              </span>
              <Select
                value={chatRangeDays}
                onValueChange={setChatRangeDays}
                data-testid="storage-chat-range-select"
                options={[
                  { value: "all", label: t("storageRangeAll") },
                  { value: "30", label: t("storageRangeOlder30") },
                  { value: "90", label: t("storageRangeOlder90") },
                ]}
              />
            </div>
          ) : null}

          {modal?.kind === "sandbox-artifacts" ? (
            <div className="flex items-center justify-between gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--surface-sunken)] p-3">
              <span className="text-[13px] font-medium text-[var(--text-primary)]">
                {t("storageSandboxRangeLabel")}
              </span>
              <Select
                value={sandboxRangeDays}
                onValueChange={setSandboxRangeDays}
                data-testid="storage-sandbox-range-select"
                options={[
                  { value: "all", label: t("storageRangeAll") },
                  { value: "7", label: t("storageRangeOlder7") },
                  { value: "30", label: t("storageRangeOlder30") },
                ]}
              />
            </div>
          ) : null}

          {modal?.kind === "logs" || modal?.kind === "local-logs" ? (
            <div className="flex items-center justify-between gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--surface-sunken)] p-3">
              <span className="text-[13px] font-medium text-[var(--text-primary)]">
                {t("storageLogsRetainLabel")}
              </span>
              <Select
                value={logRetainDays}
                onValueChange={setLogRetainDays}
                data-testid="storage-logs-retain-select"
                options={[
                  { value: "7", label: t("storageRetain7Days") },
                  { value: "30", label: t("storageRetain30Days") },
                  { value: "all", label: t("storageRetainNone") },
                ]}
              />
            </div>
          ) : null}
        </div>
      </Modal>
    </div>
  );
}
