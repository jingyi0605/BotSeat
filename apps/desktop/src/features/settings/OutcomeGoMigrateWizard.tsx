import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  ChevronDown,
  Database,
  Download,
  FolderSearch,
  FolderSync,
  KeyRound,
  Monitor,
  PauseCircle,
  RefreshCw,
  Server,
  ShieldAlert,
  SlidersHorizontal,
  Square,
  Terminal,
  TriangleAlert,
} from "lucide-react";
import {
  Banner,
  Button,
  Card,
  HelpButton,
  HelpDisclosure,
  HelpPanel,
  IconButton,
  Input,
  PasswordInput,
  SegmentedControl,
  Spinner,
  Switch,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  hostBridge,
  type DiscoveredOutcomeGoInstance,
  type EnginePreflightSnapshot,
  type HostBridge,
  type LocalDeployProgressEvent,
  type MigrationPullSummary,
  type SshAuthRequest,
  type SshDiscoverRequest,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { SetupCodeField } from "./InitializationOptions";
import type { SandboxMode } from "../../lib/types";

interface MigrateStageDef {
  id: string;
  aliases: string[];
  labelKey: AppMessageKey;
}

const MIGRATE_STAGES: MigrateStageDef[] = [
  { id: "source_prepare", aliases: ["detect"], labelKey: "migrateStagePrepare" },
  { id: "pull_files", aliases: [], labelKey: "migrateStagePullFiles" },
  { id: "export_db", aliases: [], labelKey: "migrateStageExportDb" },
  { id: "database", aliases: ["engine", "configure", "release", "pull"], labelKey: "migrateStageDatabase" },
  { id: "import_db", aliases: [], labelKey: "migrateStageImportDb" },
  { id: "restore_files", aliases: [], labelKey: "migrateStageRestoreFiles" },
  { id: "start", aliases: [], labelKey: "migrateStageStart" },
  { id: "health", aliases: ["owner"], labelKey: "migrateStageHealth" },
];

const PUSH_MIGRATE_STAGES: MigrateStageDef[] = [
  { id: "source_prepare", aliases: ["detect"], labelKey: "migrateStagePrepare" },
  { id: "pull_files", aliases: [], labelKey: "migrateStagePullFiles" },
  { id: "export_db", aliases: [], labelKey: "migrateStageExportDb" },
  { id: "upload", aliases: ["pack"], labelKey: "migrateStageUpload" },
  { id: "import_db", aliases: [], labelKey: "migrateStageImportDb" },
  { id: "restore_files", aliases: [], labelKey: "migrateStageRestoreFiles" },
];

export function resolveMigrateStageIndex(
  stage: string | null,
  stages: MigrateStageDef[] = MIGRATE_STAGES,
): number {
  if (!stage) return -1;
  const normalized = stage.trim().toLowerCase();
  return stages.findIndex(
    (s) => normalized === s.id || s.aliases.includes(normalized),
  );
}

function parseDiscoverInstances(
  rawJson: unknown,
  stdout: string,
): { instances: DiscoveredOutcomeGoInstance[]; warnings: string[] } {
  let obj: Record<string, unknown> | null =
    rawJson && typeof rawJson === "object" ? (rawJson as Record<string, unknown>) : null;
  if (!obj && stdout.trim()) {
    try {
      const parsed = JSON.parse(stdout.trim());
      if (parsed && typeof parsed === "object") obj = parsed as Record<string, unknown>;
    } catch {
      // ignore
    }
  }
  const instances = Array.isArray(obj?.instances)
    ? (obj.instances as DiscoveredOutcomeGoInstance[])
    : [];
  const warnings = Array.isArray(obj?.warnings)
    ? (obj.warnings as unknown[]).filter((w): w is string => typeof w === "string")
    : [];
  return { instances, warnings };
}

export interface OutcomeGoMigrateWizardProps {
  locale: Locale;
  bridge?: HostBridge;
  embedded?: boolean;
  targetUrl?: string;
  requireCode?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onMigratedConnect?: (targetUrl: string, username?: string) => void;
  /**
   * Replace mode for an initialized `targetUrl`: returns a one-time upload ticket issued to the
   * signed-in owner. The import then replaces all data on that server.
   */
  prepareReplace?: (copyWorkspace: boolean) => Promise<string>;
}

export function OutcomeGoMigrateWizard({
  locale,
  bridge = hostBridge,
  embedded = false,
  targetUrl,
  requireCode,
  onBusyChange,
  onMigratedConnect,
  prepareReplace,
}: OutcomeGoMigrateWizardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [preflight, setPreflight] = useState<EnginePreflightSnapshot | null>(null);
  const [downloadingCli, setDownloadingCli] = useState(false);

  // Source selector: local Docker auto-discovery vs remote SSH host
  const [sourceKind, setSourceKind] = useState<"local" | "ssh">("local");
  const [customLocalDir, setCustomLocalDir] = useState("");
  const [sshHost, setSshHost] = useState("");
  const [sshPort, setSshPort] = useState("22");
  const [sshUser, setSshUser] = useState("ubuntu");
  const [sshAuthKind, setSshAuthKind] = useState<"agent" | "key" | "password">("agent");
  const [sshKeyPath, setSshKeyPath] = useState("");
  const [sshPassphrase, setSshPassphrase] = useState("");
  const [sshPassword, setSshPassword] = useState("");
  const [sshRemoteDir, setSshRemoteDir] = useState("");

  const [scanning, setScanning] = useState(false);
  const [sshScanned, setSshScanned] = useState(false);
  const [instances, setInstances] = useState<DiscoveredOutcomeGoInstance[]>([]);
  const [discoverWarnings, setDiscoverWarnings] = useState<string[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  // Target BotSeat configuration
  const [engine, setEngine] = useState<"native" | "auto">("native");
  const [sandboxProvider, setSandboxProvider] = useState<SandboxMode>("os-sandbox");
  const [apiPort, setApiPort] = useState("8787");
  const [installDir, setInstallDir] = useState("");
  const [stopSourceServices, setStopSourceServices] = useState(true);
  const [copyWorkspace, setCopyWorkspace] = useState(true);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [customDirOpen, setCustomDirOpen] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const [logOpen, setLogOpen] = useState(false);
  const [replaceConfirm, setReplaceConfirm] = useState("");
  const replaceWord = t("migrateReplaceConfirmWord");
  const replaceConfirmed = !prepareReplace || replaceConfirm.trim() === replaceWord;

  // Migration view & runtime state (settings page vs progress/result page)
  const [view, setView] = useState<"settings" | "progress">("settings");
  const [preparing, setPreparing] = useState(false);
  const [running, setRunning] = useState(false);
  const [activeDeployId, setActiveDeployId] = useState<string | null>(null);
  const [runInstanceLabel, setRunInstanceLabel] = useState<string | null>(null);
  const [stoppedServices, setStoppedServices] = useState<string[]>([]);
  const [activeStage, setActiveStage] = useState<string | null>(null);
  const [stagePercents, setStagePercents] = useState<Record<string, number>>({});
  const [stageDetails, setStageDetails] = useState<Record<string, string>>({});
  const [progress, setProgress] = useState<LocalDeployProgressEvent[]>([]);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [runError, setRunError] = useState<string | null>(null);
  const [completed, setCompleted] = useState<{
    url: string;
    username?: string;
    summary?: MigrationPullSummary;
  } | null>(null);

  const loadPreflight = async () => {
    const snap = await bridge
      .localDeployEngines?.(Number(apiPort) || 8787, false)
      .catch(() => null);
    if (snap) {
      setPreflight(snap);
      if (!installDir && snap.defaultInstallDir) {
        setInstallDir(snap.defaultInstallDir);
      }
    }
  };

  // Never default target BotSeat directory to the same path as a selected local OutcomeGo instance.
  const resolveNonCollidingTargetDir = (
    currentTarget: string,
    selected: DiscoveredOutcomeGoInstance | null,
  ): string => {
    const trimmedTarget = currentTarget.trim().replace(/[\\/]+$/, "");
    const srcDir = selected?.installDir?.trim().replace(/[\\/]+$/, "");
    if (selected?.sourceKind === "local" && srcDir && trimmedTarget && srcDir === trimmedTarget) {
      return `${trimmedTarget}-v2`;
    }
    return currentTarget;
  };

  const buildSshRequest = (): SshDiscoverRequest => {
    let auth: SshAuthRequest;
    if (sshAuthKind === "key") {
      auth = {
        kind: "key",
        keyPath: sshKeyPath.trim(),
        passphrase: sshPassphrase ? sshPassphrase : undefined,
      };
    } else if (sshAuthKind === "password") {
      auth = { kind: "password", password: sshPassword };
    } else {
      auth = { kind: "agent" };
    }
    return {
      host: sshHost.trim(),
      port: Number(sshPort) || 22,
      username: sshUser.trim(),
      auth,
      remoteDir: sshRemoteDir.trim() || undefined,
    };
  };

  const scanId = useRef(0);
  const invalidateScan = () => {
    scanId.current++;
    setInstances([]);
    setSelectedId(null);
    setDiscoverWarnings([]);
    setScanning(false);
    setSshScanned(false);
  };

  const scan = async () => {
    invalidateScan();
    const id = scanId.current;
    setScanning(true);
    setSettingsError(null);
    try {
      const res = sourceKind === "ssh"
        ? await bridge.localMigrateDiscoverSsh?.(buildSshRequest())
        : await bridge.localMigrateDiscoverLocal?.(customLocalDir.trim() || undefined);
      if (id !== scanId.current || !res) return;
      if (!res.ok) {
        setSettingsError(res.stderr || res.stdout || t("error"));
        return;
      }
      const parsed = parseDiscoverInstances(res.json, res.stdout);
      setInstances(parsed.instances);
      setDiscoverWarnings(parsed.warnings);
      setSelectedId(parsed.instances[0]?.id ?? null);
      if (sourceKind === "ssh") {
        setSshScanned(true);
      }
    } catch (err) {
      if (id === scanId.current) setSettingsError(formatDesktopError(err));
    } finally {
      if (id === scanId.current) setScanning(false);
    }
  };

  useEffect(() => {
    void loadPreflight();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge]);

  useEffect(() => {
    if (sourceKind === "local") {
      setSshPassword("");
      setSshPassphrase("");
      void scan();
    } else {
      setSettingsError(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sourceKind]);

  useEffect(() => {
    if (sourceKind === "ssh") invalidateScan();
  }, [sourceKind, sshHost, sshPort, sshUser, sshAuthKind, sshPassword, sshKeyPath, sshPassphrase, sshRemoteDir]);

  const stages = targetUrl ? PUSH_MIGRATE_STAGES : MIGRATE_STAGES;

  useEffect(() => {
    const unsub = bridge.subscribeLocalDeployProgress?.((ev) => {
      if (ev.deployId) setActiveDeployId(ev.deployId);
      if (ev.stage === "source_stopped") {
        setStoppedServices((prev) => [...new Set([...prev, ...ev.message.trim().split(/\s+/)])]);
      } else if (ev.stage) {
        const idx = resolveMigrateStageIndex(ev.stage, stages);
        const canonicalId = idx >= 0 ? stages[idx].id : ev.stage.trim().toLowerCase();
        setActiveStage(canonicalId);
        const rawStatus =
          ev.payload && typeof ev.payload === "object"
            ? (ev.payload as { status?: unknown }).status
            : undefined;
        const status = typeof rawStatus === "string" ? rawStatus.toLowerCase() : "";
        setStagePercents((prev) => {
          const next = { ...prev };
          // Any earlier stage in sequence is implicitly complete once a later stage begins.
          if (idx > 0) {
            for (let i = 0; i < idx; i++) {
              next[stages[i].id] = 100;
            }
          }
          if (status === "completed") {
            next[canonicalId] = 100;
          } else if (typeof ev.percent === "number" && Number.isFinite(ev.percent)) {
            const clamped = Math.max(0, Math.min(100, Math.round(ev.percent)));
            next[canonicalId] = Math.max(prev[canonicalId] ?? 0, clamped);
          } else if (next[canonicalId] === undefined) {
            next[canonicalId] = 0;
          }
          return next;
        });
        if (ev.message.trim()) {
          setStageDetails((prev) => ({ ...prev, [canonicalId]: ev.message.trim() }));
        }
      }
      if (ev.kind === "error" || ev.errorCode) {
        setRunError([ev.errorCode, ev.errorField, ev.message].filter(Boolean).join(" · "));
      }
      setProgress((prev) => [...prev.slice(-80), ev]);
    });
    return () => {
      unsub?.();
    };
  }, [bridge, stages]);

  const handleDownloadCli = async () => {
    if (!bridge.localDeployEnsureCli) return;
    setDownloadingCli(true);
    setSettingsError(null);
    try {
      await bridge.localDeployEnsureCli();
      await loadPreflight();
      if (sourceKind === "local") {
        await scan();
      }
    } catch (err) {
      setSettingsError(formatDesktopError(err));
    } finally {
      setDownloadingCli(false);
    }
  };

  const selectedInstance = instances.find((i) => i.id === selectedId) ?? null;

  useEffect(() => {
    if (!selectedInstance) return;
    setInstallDir((prev) => resolveNonCollidingTargetDir(prev, selectedInstance));
  }, [selectedInstance]);

  const handleStartMigration = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (
      !bridge.localMigrateStart ||
      !selectedInstance ||
      selectedInstance.sourceKind !== sourceKind ||
      preparing ||
      running
    ) {
      return;
    }

    const code = new FormData(e.currentTarget).get("setupCode");
    const parsedPort = Number(apiPort) || 8787;
    const safeTargetDir = resolveNonCollidingTargetDir(installDir, selectedInstance);
    if (safeTargetDir !== installDir) {
      setInstallDir(safeTargetDir);
    }
    const sshReq = sourceKind === "ssh" ? buildSshRequest() : undefined;

    setSettingsError(null);
    let uploadTicket: string | undefined;
    if (prepareReplace) {
      setPreparing(true);
      onBusyChange?.(true);
      try {
        uploadTicket = await prepareReplace(copyWorkspace);
      } catch (err) {
        const apiCode =
          err && typeof err === "object" && typeof (err as { code?: unknown }).code === "string"
            ? (err as { code: string }).code
            : "";
        const replaceMessages: Record<string, AppMessageKey> = {
          workspace_read_only: "migrateReplaceWorkspaceReadOnly",
          owner_required: "migrateReplaceOwnerRequired",
          server_busy: "migrateReplaceServerBusy",
          migration_storage: "setupStorageConflict",
        };
        const mappedKey = apiCode ? replaceMessages[apiCode] : undefined;
        setSettingsError(mappedKey ? t(mappedKey) : formatDesktopError(err));
        setPreparing(false);
        onBusyChange?.(false);
        return;
      }
      setPreparing(false);
    } else {
      onBusyChange?.(true);
    }

    setRunError(null);
    setCompleted(null);
    setProgress([]);
    setStoppedServices([]);
    setStagePercents({ source_prepare: 0 });
    setStageDetails({});
    setLogOpen(false);
    setRunInstanceLabel(selectedInstance.label);
    setActiveStage("source_prepare");
    setRunning(true);
    setView("progress");

    try {
      const outcome = await bridge.localMigrateStart({
        ...(targetUrl
          ? {
              targetUrl,
              setupCode: typeof code === "string" && code.trim() ? code.trim() : undefined,
              uploadTicket,
            }
          : { engine, apiPort: parsedPort, sandboxProvider, installDir: safeTargetDir.trim() || undefined }),
        sourceKind,
        sourceInstallDir: selectedInstance.installDir ?? undefined,
        sourceComposeProject: selectedInstance.composeProject,
        ssh: sshReq,
        stopSourceServices,
        copyWorkspace,
        copyAgentData: true,
      });
      // Immediately scrub secrets from React state after handoff.
      setSshPassword("");
      setSshPassphrase("");

      if (outcome.ok) {
        const resPayload = (
          outcome.json && typeof outcome.json === "object"
            ? ((outcome.json as Record<string, unknown>).result ?? outcome.json)
            : null
        ) as Record<string, unknown> | null;
        const url = targetUrl ||
          (typeof resPayload?.url === "string" && resPayload.url) ||
          `http://127.0.0.1:${parsedPort}`;
        const username =
          typeof resPayload?.username === "string" ? resPayload.username : undefined;
        const summary = resPayload?.migrationSummary as MigrationPullSummary | undefined;
        setActiveStage(stages[stages.length - 1].id);
        setStagePercents(Object.fromEntries(stages.map((s) => [s.id, 100])));
        setCompleted({ url, username, summary });
      } else {
        const jsonErr =
          outcome.json && typeof outcome.json === "object"
            ? (outcome.json as Record<string, unknown>)
            : null;
        const structuredMsg =
          (typeof jsonErr?.message === "string" && jsonErr.message.trim()) ||
          (jsonErr?.error &&
          typeof jsonErr.error === "object" &&
          typeof (jsonErr.error as Record<string, unknown>).message === "string"
            ? String((jsonErr.error as Record<string, unknown>).message).trim()
            : "");
        const fallbackMsg = outcome.stderr.trim() || structuredMsg;
        const messages: Record<string, AppMessageKey> = {
          invalid_setup_code: "setupCodeInvalid",
          workspace_read_only: "setupWorkspaceReadOnly",
          migration_storage: "setupStorageConflict",
          owner_already_exists: "ownerAlreadyExists",
          owner_required: "migrateReplaceOwnerRequired",
          server_busy: "migrateReplaceServerBusy",
        };
        const key = Object.keys(messages).find((code) => fallbackMsg.includes(code));
        setRunError(key ? t(messages[key]) : fallbackMsg || t("error"));
        setLogOpen(true);
      }
    } catch (err) {
      setSshPassword("");
      setSshPassphrase("");
      setRunError(formatDesktopError(err));
      setLogOpen(true);
    } finally {
      setRunning(false);
      onBusyChange?.(false);
    }
  };

  const handleCancel = async () => {
    await bridge.localDeployCancel?.(activeDeployId ?? undefined).catch(() => {});
  };

  const currentStageIndex = resolveMigrateStageIndex(activeStage, stages);
  const Frame = embedded ? "div" : Card;
  const helpPanelId = useId();

  const canScanSsh =
    sshHost.trim().length > 0 &&
    sshUser.trim().length > 0 &&
    (sshAuthKind === "agent" ||
      (sshAuthKind === "key" && sshKeyPath.trim().length > 0) ||
      (sshAuthKind === "password" && sshPassword.length > 0));

  // Keep settings and migration progress on separate views rather than stacking them together.
  const hasRunHistory = running || completed !== null || currentStageIndex >= 0;
  const isProgressView = view === "progress" && hasRunHistory;
  const failed = !completed && !running && currentStageIndex >= 0;
  const displayInstanceLabel = runInstanceLabel ?? selectedInstance?.label ?? null;
  const doneCount = completed
    ? stages.length
    : Math.max(0, Math.min(currentStageIndex, stages.length));
  const activeStageDef = currentStageIndex >= 0 ? stages[currentStageIndex] : null;
  const activeStagePercent = activeStageDef
    ? (stagePercents[activeStageDef.id] ?? (running ? 0 : 0))
    : 0;
  const activeStageDetail = activeStageDef ? stageDetails[activeStageDef.id] : undefined;
  const percent = completed
    ? 100
    : Math.max(
        0,
        Math.min(
          100,
          Math.round(
            ((doneCount + (currentStageIndex >= 0 ? activeStagePercent / 100 : 0)) /
              stages.length) *
              100,
          ),
        ),
      );
  const activeStageLabel = activeStageDef ? t(activeStageDef.labelKey) : "";
  const formatCount = (value: number) => value.toLocaleString(locale);

  const sourceDirToggle = (
    <button
      type="button"
      className="bs-mig-link"
      aria-expanded={customDirOpen}
      onClick={() => setCustomDirOpen((v) => !v)}
    >
      <FolderSearch strokeWidth={1.75} aria-hidden="true" />
      {t("migrateCustomDirToggle")}
    </button>
  );

  const summary = completed?.summary;
  const metrics: Array<{ key: AppMessageKey; value: number }> = summary
    ? [
        { key: "migrateMetricTables", value: summary.tablesImported },
        { key: "migrateMetricRecords", value: summary.totalRecords },
        { key: "migrateMetricAssets", value: summary.assetsImported },
        { key: "migrateMetricProviders", value: summary.providersImported },
        { key: "migrateMetricWorkspace", value: summary.workspaceFilesCopied },
        { key: "migrateMetricAgent", value: summary.agentDataFilesCopied },
      ]
    : [];

  return (
    <Frame
      className={embedded ? "bs-mig" : "bs-mig bs-glass-overlay p-5"}
      data-testid="outcomego-migrate-wizard"
    >
      <div className="bs-mig-header-bar">
        <div className="text-caption text-[var(--text-secondary)] break-all min-w-0">
          {t("setupDestination")} · {targetUrl || completed?.url || `http://127.0.0.1:${Number(apiPort) || 8787}`}
        </div>
        {isProgressView && failed && (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            pill
            leftIcon={<ArrowLeft strokeWidth={1.75} />}
            onClick={() => setView("settings")}
          >
            {t("migrateBackToSettingsBtn")}
          </Button>
        )}
        {!isProgressView && failed && (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            pill
            rightIcon={<ArrowRight strokeWidth={1.75} />}
            onClick={() => setView("progress")}
          >
            {t("migrateViewLastRunBtn")}
          </Button>
        )}
      </div>

      {isProgressView ? (
        <div className="bs-mig-page" data-testid="migrate-view-progress">
          {runError && (
            <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
              <span className="break-words">{runError}</span>
            </Banner>
          )}

          {stoppedServices.length > 0 && (
            <Banner tone="warning" icon={<TriangleAlert strokeWidth={1.75} />}>
              {t("migrateStoppedServices").replace("{services}", stoppedServices.join(", "))}
            </Banner>
          )}

          {completed ? (
            <div data-testid="migrate-complete-card" className="bs-mig-success">
              <div className="bs-mig-success-head">
                <span className="bs-mig-success-orb" aria-hidden="true">
                  <CheckCircle2 strokeWidth={1.9} />
                </span>
                <div className="min-w-0">
                  <div className="bs-mig-success-title">{t("migrateSuccessTitle")}</div>
                  <div className="bs-mig-success-desc">
                    {t("migrateSuccessDesc")}
                    {completed.username && (
                      <span className="bs-mig-success-user">{completed.username}</span>
                    )}
                  </div>
                </div>
              </div>

              {metrics.length > 0 && (
                <dl className="bs-mig-metrics">
                  {metrics.map((m) => (
                    <div key={m.key} className="bs-mig-metric">
                      <dd>{formatCount(m.value)}</dd>
                      <dt>{t(m.key)}</dt>
                    </div>
                  ))}
                </dl>
              )}

              {summary && summary.reauthNotice.length > 0 && (
                <HelpDisclosure
                  className="bs-mig-reauth"
                  icon={<TriangleAlert strokeWidth={1.75} aria-hidden="true" />}
                  label={t("migrateReauthCount").replace(
                    "{count}",
                    String(summary.reauthNotice.length),
                  )}
                  items={summary.reauthNotice}
                />
              )}

              {onMigratedConnect && (
                <Button
                  type="button"
                  variant="primary"
                  size="lg"
                  className="w-full"
                  rightIcon={<ArrowRight strokeWidth={1.75} />}
                  onClick={() => onMigratedConnect(completed.url, completed.username)}
                >
                  {t("migrateGoLoginBtn")}
                </Button>
              )}

              <HelpDisclosure
                className="bs-mig-success-help"
                label={t("migrateHelpTitle")}
                items={[t("migrateHelpAccount"), t("migrateHelpSafe")]}
              />
            </div>
          ) : (
            <div className="bs-mig-run" data-state={failed ? "failed" : "running"}>
              <div className="bs-mig-run-head">
                <span className="bs-mig-run-orb" aria-hidden="true">
                  {failed ? <ShieldAlert strokeWidth={1.75} /> : <Spinner size={18} />}
                </span>
                <div className="min-w-0 flex-1">
                  <div className="bs-mig-run-title">
                    {failed ? t("migrateFailedTitle") : t("migrateRunningTitle")}
                  </div>
                  {displayInstanceLabel && (
                    <div className="bs-mig-run-sub" title={displayInstanceLabel}>
                      {displayInstanceLabel}
                    </div>
                  )}
                </div>
                {running &&
                  currentStageIndex < resolveMigrateStageIndex("import_db", stages) && (
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    pill
                    leftIcon={<Square strokeWidth={1.75} />}
                    onClick={() => void handleCancel()}
                  >
                    {t("migrateCancelBtn")}
                  </Button>
                )}
              </div>

              <div
                className="bs-mig-meter"
                role="progressbar"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={percent}
                aria-label={activeStageLabel || t("migrateRunningTitle")}
              >
                <span style={{ width: `${percent}%` }} />
              </div>
              <div className="bs-mig-meter-caption">
                <span>
                  {currentStageIndex >= 0
                    ? t("migrateStepOf")
                        .replace("{current}", String(currentStageIndex + 1))
                        .replace("{total}", String(stages.length))
                        .replace("{label}", activeStageLabel)
                    : ""}
                </span>
                <span className="tabular-nums">{percent}%</span>
              </div>
              {activeStageDetail && (
                <div
                  className="bs-mig-stage-detail"
                  data-testid="migrate-stage-detail"
                  title={activeStageDetail}
                >
                  {activeStageDetail}
                </div>
              )}

              <ol data-testid="migrate-stages" className="bs-mig-steps">
                {stages.map((st, idx) => {
                  const done = currentStageIndex > idx;
                  const current = currentStageIndex === idx;
                  const state = done
                    ? "done"
                    : current
                      ? failed
                        ? "failed"
                        : "current"
                      : "pending";
                  const stagePct = done
                    ? 100
                    : current
                      ? (stagePercents[st.id] ?? 0)
                      : 0;
                  return (
                    <li key={st.id} data-stage-id={st.id} data-stage-state={state}>
                      <div className="bs-mig-step-row">
                        <span className="bs-mig-step-mark" aria-hidden="true">
                          {done ? (
                            <Check strokeWidth={2.4} />
                          ) : state === "failed" ? (
                            "!"
                          ) : (
                            idx + 1
                          )}
                        </span>
                        <span className="truncate flex-1 min-w-0">{t(st.labelKey)}</span>
                        <span
                          className="bs-mig-step-pct tabular-nums"
                          data-testid={`migrate-stage-pct-${st.id}`}
                        >
                          {stagePct}%
                        </span>
                      </div>
                      <span className="bs-mig-step-bar" aria-hidden="true">
                        <span style={{ width: `${stagePct}%` }} />
                      </span>
                    </li>
                  );
                })}
              </ol>

              {progress.length > 0 && (
                <div className="bs-mig-log">
                  <button
                    type="button"
                    className="bs-mig-log-toggle"
                    aria-expanded={logOpen}
                    onClick={() => setLogOpen((v) => !v)}
                  >
                    <Terminal strokeWidth={1.75} aria-hidden="true" />
                    <span>{t("migrateLogTitle")}</span>
                    <span className="bs-mig-log-count">{progress.length}</span>
                    <ChevronDown className="bs-mig-chevron" strokeWidth={1.9} aria-hidden="true" />
                  </button>
                  {logOpen && (
                    <pre className="bs-mig-log-body">
                      {progress.map((p) => `[${p.stage ?? p.kind}] ${p.message}`).join("\n")}
                    </pre>
                  )}
                </div>
              )}

              {failed && (
                <div className="bs-mig-run-actions">
                  <Button
                    type="button"
                    variant="secondary"
                    size="md"
                    className="w-full"
                    leftIcon={<ArrowLeft strokeWidth={1.75} />}
                    onClick={() => setView("settings")}
                  >
                    {t("migrateBackToSettingsBtn")}
                  </Button>
                </div>
              )}
            </div>
          )}
        </div>
      ) : (
        <div className="bs-mig-page" data-testid="migrate-view-settings">
          {preflight && !preflight.cliAvailable && (
            <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span>{t("localDeployCliMissing")}</span>
                <Button
                  type="button"
                  variant="secondary"
                  size="xs"
                  loading={downloadingCli}
                  leftIcon={<Download strokeWidth={1.75} />}
                  onClick={() => void handleDownloadCli()}
                >
                  {t("localDeployDownloadCliBtn")}
                </Button>
              </div>
            </Banner>
          )}

          {settingsError && (
            <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
              <span className="break-words">{settingsError}</span>
            </Banner>
          )}

          {stoppedServices.length > 0 && (
            <Banner tone="warning" icon={<TriangleAlert strokeWidth={1.75} />}>
              {t("migrateStoppedServices").replace("{services}", stoppedServices.join(", "))}
            </Banner>
          )}

          {discoverWarnings.map((w, idx) => (
            <Banner key={idx} tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
              <span className="break-words">{w}</span>
            </Banner>
          ))}

          <form onSubmit={(e) => void handleStartMigration(e)} className="bs-mig-form">
          {requireCode && <SetupCodeField locale={locale} />}
          <div className="space-y-2">
            <div className="bs-mig-toolbar">
              <SegmentedControl<"local" | "ssh">
                ariaLabel={t("migrateSourceModeLabel")}
                size="sm"
                fullWidth
                className="flex-1 min-w-0"
                value={sourceKind}
                onChange={(next) => {
                  setCustomDirOpen(false);
                  setSourceKind(next);
                }}
                options={[
                  {
                    value: "local",
                    label: t("migrateSourceLocal"),
                    icon: <Monitor strokeWidth={1.75} />,
                  },
                  {
                    value: "ssh",
                    label: t("migrateSourceSsh"),
                    icon: <Terminal strokeWidth={1.75} />,
                  },
                ]}
              />
              <HelpButton
                variant="pill"
                label={t("migrateHelpTitle")}
                open={helpOpen}
                onOpenChange={setHelpOpen}
                controls={helpPanelId}
              />
            </div>
            {helpOpen && (
              <HelpPanel
                id={helpPanelId}
                label={t("migrateHelpTitle")}
                items={[
                  t("migrateHelpSafe"),
                  t("migrateHelpScope"),
                  t("migrateHelpAccount"),
                  t("migrateHelpDetect"),
                  t("migrateHelpReauth"),
                ]}
              />
            )}
          </div>

          {sourceKind === "ssh" && (
            <div className="bs-mig-group bs-mig-fields">
              <div className="grid grid-cols-[minmax(0,1fr)_88px] gap-2.5">
                <Input
                  label={t("migrateSshHostLabel")}
                  placeholder={t("migrateSshHostPlaceholder")}
                  value={sshHost}
                  onChange={(e) => setSshHost(e.target.value)}
                  required
                />
                <Input
                  label={t("migrateSshPortLabel")}
                  type="number"
                  min={1}
                  max={65535}
                  value={sshPort}
                  onChange={(e) => setSshPort(e.target.value)}
                  required
                />
              </div>
              <Input
                label={t("migrateSshUserLabel")}
                placeholder={t("migrateSshUserPlaceholder")}
                value={sshUser}
                onChange={(e) => setSshUser(e.target.value)}
                required
              />
              <div>
                <div className="bs-field-label">{t("migrateSshAuthLabel")}</div>
                <SegmentedControl<"agent" | "key" | "password">
                  ariaLabel={t("migrateSshAuthLabel")}
                  size="xs"
                  fullWidth
                  value={sshAuthKind}
                  onChange={(next) => setSshAuthKind(next)}
                  options={[
                    { value: "agent", label: t("migrateSshAuthAgent") },
                    { value: "key", label: t("migrateSshAuthKey") },
                    { value: "password", label: t("migrateSshAuthPassword") },
                  ]}
                />
              </div>

              {sshAuthKind === "key" && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <Input
                    label={t("migrateSshKeyPathLabel")}
                    placeholder={t("migrateSshKeyPathPlaceholder")}
                    value={sshKeyPath}
                    onChange={(e) => setSshKeyPath(e.target.value)}
                    required
                  />
                  <PasswordInput
                    label={t("migrateSshPassphraseLabel")}
                    value={sshPassphrase}
                    onChange={(e) => setSshPassphrase(e.target.value)}
                  />
                </div>
              )}

              {sshAuthKind === "password" && (
                <PasswordInput
                  label={t("migrateSshPasswordLabel")}
                  value={sshPassword}
                  onChange={(e) => setSshPassword(e.target.value)}
                  required
                />
              )}

              {customDirOpen && (
                <Input
                  label={t("migrateSshRemoteDirLabel")}
                  placeholder={t("migrateSshRemoteDirPlaceholder")}
                  value={sshRemoteDir}
                  onChange={(e) => setSshRemoteDir(e.target.value)}
                />
              )}

              <div className="bs-mig-fields-foot">
                {sourceDirToggle}
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  pill
                  loading={scanning}
                  disabled={scanning || !canScanSsh}
                  leftIcon={<RefreshCw strokeWidth={1.75} />}
                  onClick={() => void scan()}
                >
                  {scanning ? t("migrateScanning") : t("migrateSshConnectScanBtn")}
                </Button>
              </div>
            </div>
          )}

          <section className="space-y-2">
            <div className="bs-mig-section-head">
              <span className="bs-mig-section-title">{t("migrateInstancesTitle")}</span>
              {sourceKind === "local" && (
                <div className="flex items-center gap-1">
                  {sourceDirToggle}
                  <IconButton
                    label={t("migrateRescanBtn")}
                    variant="ghost"
                    size="sm"
                    pill
                    loading={scanning}
                    disabled={scanning}
                    onClick={() => void scan()}
                  >
                    <RefreshCw strokeWidth={1.75} />
                  </IconButton>
                </div>
              )}
            </div>

            {sourceKind === "local" && customDirOpen && (
              <div className="bs-mig-inline-field">
                <div className="flex-1 min-w-0">
                  <Input
                    aria-label={t("migrateLocalCustomDirLabel")}
                    placeholder={t("migrateLocalCustomDirPlaceholder")}
                    value={customLocalDir}
                    onChange={(e) => { invalidateScan(); setCustomLocalDir(e.target.value); }}
                  />
                </div>
                <Button
                  type="button"
                  variant="secondary"
                  size="md"
                  pill
                  loading={scanning}
                  disabled={scanning}
                  onClick={() => void scan()}
                >
                  {t("migrateScanBtn")}
                </Button>
              </div>
            )}

            <div className="bs-mig-instances" data-testid="migrate-instance-list">
              {instances.length === 0 ? (
                <div className="bs-mig-empty">
                  <span className="bs-mig-empty-icon" aria-hidden="true">
                    {scanning ? (
                      <Spinner size={16} />
                    ) : sourceKind === "local" ? (
                      <Database strokeWidth={1.6} />
                    ) : (
                      <Server strokeWidth={1.6} />
                    )}
                  </span>
                  <div className="min-w-0">
                    <div className="bs-mig-empty-title">
                      {scanning
                        ? t("migrateScanning")
                        : sourceKind === "local"
                          ? t("migrateEmptyLocalTitle")
                          : sshScanned
                            ? t("migrateEmptySshScannedTitle")
                            : t("migrateEmptySshTitle")}
                    </div>
                    {!scanning && (
                      <div className="bs-mig-empty-hint">
                        {sourceKind === "local"
                          ? t("migrateEmptyLocalHint")
                          : sshScanned
                            ? t("migrateEmptySshScannedHint")
                            : t("migrateEmptySshHint")}
                      </div>
                    )}
                  </div>
                </div>
              ) : (
                instances.map((inst) => {
                  const selected = inst.id === selectedId;
                  const location =
                    inst.sourceKind === "ssh" && inst.sshHost
                      ? `${inst.sshHost}:${inst.installDir ?? ""}`
                      : (inst.installDir ?? inst.label);
                  return (
                    <button
                      key={inst.id}
                      type="button"
                      data-testid={`migrate-instance-${inst.composeProject}`}
                      className="bs-mig-instance"
                      data-selected={selected ? "true" : undefined}
                      aria-pressed={selected}
                      title={inst.label}
                      onClick={() => setSelectedId(inst.id)}
                    >
                      <span className="bs-mig-instance-orb" aria-hidden="true">
                        {inst.sourceKind === "ssh" ? (
                          <Server strokeWidth={1.75} />
                        ) : (
                          <Database strokeWidth={1.75} />
                        )}
                      </span>
                      <span className="bs-mig-instance-body">
                        <span className="bs-mig-instance-title">
                          <span className="truncate">{inst.composeProject}</span>
                          {inst.version && (
                            <span className="bs-mig-chip">v{inst.version}</span>
                          )}
                        </span>
                        <span className="bs-mig-instance-path">{location}</span>
                        <span className="bs-mig-instance-meta">
                          <span
                            className="bs-mig-status"
                            data-running={inst.running ? "true" : undefined}
                          >
                            {inst.running
                              ? t("migrateInstanceRunning")
                              : t("migrateInstanceStopped")}
                          </span>
                          <span>
                            {t("migrateInstanceVolumesCount").replace(
                              "{count}",
                              String(inst.volumes.length),
                            )}
                          </span>
                          {inst.hasEnvSecrets && (
                            <span className="inline-flex items-center gap-1">
                              <KeyRound strokeWidth={1.75} aria-hidden="true" />
                              {t("migrateInstanceEnvReady")}
                            </span>
                          )}
                        </span>
                      </span>
                      <span className="bs-mig-instance-check" aria-hidden="true">
                        <Check strokeWidth={2.6} />
                      </span>
                    </button>
                  );
                })
              )}
            </div>
          </section>

          <div className="bs-mig-group bs-mig-options">
            <MigrateOptionRow
              icon={<PauseCircle strokeWidth={1.75} />}
              label={t("migrateStopSourceLabel")}
              help={t("migrateStopSourceHelp")}
              helpLabel={t("migrateOptionHelpLabel")}
              checked={stopSourceServices}
              onCheckedChange={setStopSourceServices}
            />
            <MigrateOptionRow
              icon={<FolderSync strokeWidth={1.75} />}
              label={t("migrateCopyWorkspaceLabel")}
              help={t("migrateCopyWorkspaceHelp")}
              helpLabel={t("migrateOptionHelpLabel")}
              checked={copyWorkspace}
              onCheckedChange={setCopyWorkspace}
            />
            {!targetUrl && (
              <div className="bs-mig-option">
                <button
                  type="button"
                  className="bs-mig-option-row bs-mig-advanced-toggle"
                  aria-expanded={advancedOpen}
                  onClick={() => setAdvancedOpen((v) => !v)}
                >
                  <span className="bs-mig-option-label">
                    <SlidersHorizontal strokeWidth={1.75} aria-hidden="true" />
                    {t("localDeployAdvanced")}
                  </span>
                  <ChevronDown className="bs-mig-chevron" strokeWidth={1.9} aria-hidden="true" />
                </button>
                {advancedOpen && (
                  <div className="bs-mig-advanced">
                    <div>
                      <div className="bs-field-label">{t("migrateModeLabel")}</div>
                      <SegmentedControl<"native" | "docker">
                        ariaLabel={t("migrateModeLabel")}
                        size="xs"
                        fullWidth
                        value={sandboxProvider === "docker" ? "docker" : "native"}
                        onChange={(mode) => {
                          if (mode === "native") {
                            setEngine("native");
                            setSandboxProvider("os-sandbox");
                          } else {
                            setEngine("auto");
                            setSandboxProvider("docker");
                          }
                        }}
                        options={[
                          { value: "native", label: t("migrateModeNative") },
                          { value: "docker", label: t("migrateModeDocker") },
                        ]}
                      />
                    </div>
                    <div className="grid grid-cols-[96px_minmax(0,1fr)] gap-2.5">
                      <Input
                        label={t("migratePortLabel")}
                        type="number"
                        min={1024}
                        max={65535}
                        value={apiPort}
                        onChange={(e) => setApiPort(e.target.value)}
                        required
                      />
                      <Input
                        label={t("migrateLocationLabel")}
                        value={installDir}
                        onChange={(e) => setInstallDir(e.target.value)}
                      />
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>

          {prepareReplace && (
            <Banner
              tone="danger"
              icon={<TriangleAlert strokeWidth={1.75} />}
              heading={t("migrateReplaceWarningTitle")}
              data-testid="migrate-replace-warning"
            >
              <p className="break-words">{t("migrateReplaceWarning")}</p>
              <Input
                className="mt-2.5"
                label={t("migrateReplaceConfirmLabel").replace("{word}", replaceWord)}
                value={replaceConfirm}
                autoComplete="off"
                data-testid="migrate-replace-confirm"
                onChange={(e) => setReplaceConfirm(e.target.value)}
              />
            </Banner>
          )}

          <Button
            type="submit"
            variant={prepareReplace ? "danger-solid" : "primary"}
            size="lg"
            className="w-full"
            loading={preparing}
            disabled={!selectedInstance || !replaceConfirmed || preparing}
            rightIcon={<ArrowRight strokeWidth={1.75} />}
          >
            {t(prepareReplace ? "migrateReplaceStartBtn" : "migrateStartBtn")}
          </Button>
          </form>
        </div>
      )}
    </Frame>
  );
}

interface MigrateOptionRowProps {
  icon: ReactNode;
  label: string;
  help: string;
  helpLabel: string;
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
}

function MigrateOptionRow({
  icon,
  label,
  help,
  helpLabel,
  checked,
  onCheckedChange,
}: MigrateOptionRowProps) {
  const [open, setOpen] = useState(false);
  const switchId = useId();
  const panelId = useId();
  return (
    <div className="bs-mig-option">
      <div className="bs-mig-option-row">
        <label htmlFor={switchId} className="bs-mig-option-label">
          {icon}
          {label}
        </label>
        <HelpButton
          label={`${label} · ${helpLabel}`}
          open={open}
          onOpenChange={setOpen}
          controls={panelId}
        />
        <span className="flex-1" />
        <Switch id={switchId} checked={checked} onCheckedChange={onCheckedChange} ariaLabel={label} />
      </div>
      {open && <HelpPanel id={panelId} label={label} className="bs-mig-option-help">{help}</HelpPanel>}
    </div>
  );
}
