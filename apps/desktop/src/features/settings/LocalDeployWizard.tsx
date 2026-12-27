import { useEffect, useMemo, useState, type FormEvent } from "react";
import {
  CheckCircle2,
  ChevronDown,
  HardDrive,
  Play,
  ShieldAlert,
  Square,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  Input,
  PasswordInput,
  SegmentedControl,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  hostBridge,
  type EnginePreflightSnapshot,
  type HostBridge,
  type LocalDeployProgressEvent,
} from "../../lib/host-bridge";
import { detectShortcutPlatform, type ShortcutPlatform } from "../../lib/shortcuts";
import type { Locale } from "../../lib/theme";
import {
  CLOUD_PROVIDER_NAMES,
  resolveLocalDeployTarget,
  type LocalDeployCloudProvider,
  type LocalDeployContainerEngine,
  type LocalDeployEngine,
  type LocalDeployScenario,
  type LocalDeployWorkMode,
  type LocalDeployWorkSelection,
} from "../../lib/local-deploy";

const CLOUD_PROVIDERS = (Object.keys(CLOUD_PROVIDER_NAMES) as LocalDeployCloudProvider[]).map(
  (value) => ({ value, label: CLOUD_PROVIDER_NAMES[value] }),
);

const WORK_MODE_DESC: Record<LocalDeployWorkMode, AppMessageKey> = {
  lightweight: "localDeployScenarioLightweightDesc",
  docker: "localDeployComputerDockerDesc",
  "macos-container": "localDeployComputerMacDesc",
  cloud: "localDeployComputerCloudDesc",
};

const CONTAINER_ENGINE_DESC: Record<LocalDeployContainerEngine, AppMessageKey> = {
  auto: "localDeployEngineAutoDesc",
  external: "localDeployEngineExternalDesc",
  managed: "localDeployEngineManagedDesc",
};

const DEPLOY_STAGES: Array<{ id: string; aliases: string[]; labelKey: AppMessageKey }> = [
  { id: "detect", aliases: ["preflight"], labelKey: "localDeployStagePreflight" },
  { id: "engine", aliases: [], labelKey: "localDeployStageEngine" },
  { id: "release", aliases: [], labelKey: "localDeployStageRelease" },
  { id: "configure", aliases: ["config"], labelKey: "localDeployStageConfig" },
  { id: "database", aliases: [], labelKey: "localDeployStageDatabase" },
  { id: "pull", aliases: ["images"], labelKey: "localDeployStageImages" },
  { id: "start", aliases: ["stack"], labelKey: "localDeployStageStack" },
  { id: "health", aliases: [], labelKey: "localDeployStageHealth" },
  { id: "owner", aliases: [], labelKey: "localDeployStageOwner" },
];

export function resolveDeployStageIndex(stage: string | null): number {
  if (!stage) return -1;
  const normalized = stage.trim().toLowerCase();
  return DEPLOY_STAGES.findIndex(
    (s) =>
      normalized === s.id ||
      s.aliases.includes(normalized) ||
      normalized.includes(s.id) ||
      s.aliases.some((a) => normalized.includes(a)),
  );
}

function formatGiB(bytes?: number): string | null {
  if (!bytes || bytes <= 0) return null;
  const gib = bytes / (1024 * 1024 * 1024);
  return `${gib >= 10 ? Math.round(gib) : gib.toFixed(1)} GB`;
}

function summarizeEngineState(
  externalEngine?: Record<string, unknown> | null,
  managedEngine?: Record<string, unknown> | null,
): { ready: boolean; label: string } | null {
  if (!externalEngine && !managedEngine) return null;
  const extReady =
    externalEngine?.ready === true ||
    externalEngine?.running === true ||
    externalEngine?.state === "ready" ||
    externalEngine?.state === "running";
  const mngReady =
    managedEngine?.ready === true ||
    managedEngine?.running === true ||
    managedEngine?.state === "ready" ||
    managedEngine?.state === "running";
  if (extReady) return { ready: true, label: "Docker" };
  if (mngReady) return { ready: true, label: "Managed VM" };
  return { ready: false, label: "Docker / VM" };
}

export interface LocalDeployWizardProps {
  locale: Locale;
  bridge?: HostBridge;
  onDeployedConnect?: (localUrl: string, credentials?: { username: string; password: string }) => void;
  onClose?: () => void;
  onBusyChange?: (busy: boolean) => void;
  /** Renders without card chrome/header and folds engine, port and location into "Advanced". */
  embedded?: boolean;
  /** Reports the actual scenario / bot computer selection and the target it deploys with. */
  onWorkModeChange?: (selection: LocalDeployWorkSelection) => void;
  /** Host OS; defaults to detection. The macOS container option is offered on macOS only. */
  platform?: ShortcutPlatform;
}

export function LocalDeployWizard({
  locale,
  bridge = hostBridge,
  onDeployedConnect,
  onBusyChange,
  onClose,
  embedded = false,
  onWorkModeChange,
  platform,
}: LocalDeployWizardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [preflight, setPreflight] = useState<EnginePreflightSnapshot | null>(null);
  const [workMode, setWorkMode] = useState<LocalDeployWorkMode>("lightweight");
  const [cloudProvider, setCloudProvider] = useState<LocalDeployCloudProvider>("e2b");
  const [containerEngine, setContainerEngine] = useState<LocalDeployContainerEngine>("auto");
  const [apiPort, setApiPort] = useState("8787");
  const [installDir, setInstallDir] = useState("");
  const [ownerUsername, setOwnerUsername] = useState("owner");
  const [ownerPassword, setOwnerPassword] = useState("");
  const [initializationPercent, setInitializationPercent] = useState<number | null>(null);
  const [enablingWsl, setEnablingWsl] = useState(false);
  const [running, setRunning] = useState(false);
  const [activeDeployId, setActiveDeployId] = useState<string | null>(null);
  const [activeStage, setActiveStage] = useState<string | null>(null);
  const [actionRequired, setActionRequired] = useState<string | null>(null);
  const [progress, setProgress] = useState<LocalDeployProgressEvent[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(!embedded);
  const [deployedInfo, setDeployedInfo] = useState<{
    url: string;
    username: string;
  } | null>(null);

  const hostPlatform = platform ?? detectShortcutPlatform();
  const selection = useMemo(
    () => resolveLocalDeployTarget(workMode, cloudProvider, containerEngine),
    [workMode, cloudProvider, containerEngine],
  );
  const { engine, sandboxProvider } = selection;

  const loadPreflight = async (targetEngine: LocalDeployEngine = engine) => {
    const portNum = Number(apiPort) || 8787;
    const includeContainerEngines = targetEngine !== "native";
    const snap = await bridge
      .localDeployEngines?.(portNum, includeContainerEngines)
      .catch(() => null);
    if (snap) {
      setPreflight(snap);
      if (!installDir && snap.defaultInstallDir) {
        setInstallDir(snap.defaultInstallDir);
      }
    }
  };

  useEffect(() => {
    void loadPreflight(engine);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, engine]);

  useEffect(() => {
    const unsub = bridge.subscribeLocalDeployProgress?.((ev) => {
      if (ev.stage === "cli-download") {
        const percent = ev.percent;
        if (typeof percent === "number" && Number.isFinite(percent)) {
          // The download can finish before verification and installation do.
          const next = Math.min(99, Math.floor(percent));
          setInitializationPercent((current) => current === null ? null : Math.max(current, next));
        }
        return;
      }
      if (ev.deployId) setActiveDeployId(ev.deployId);
      if (ev.stage) setActiveStage(ev.stage);
      if (ev.kind === "action-required" || ev.action) {
        setActionRequired(ev.action ?? ev.message);
      }
      if (ev.kind === "error" || ev.errorCode) {
        setError(
          [ev.errorCode, ev.errorField, ev.message].filter(Boolean).join(" · "),
        );
      }
      setProgress((prev) => [...prev.slice(-80), ev]);
    });

    return () => {
      unsub?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge]);

  useEffect(() => {
    onWorkModeChange?.(selection);
  }, [selection, onWorkModeChange]);

  const handleDownloadCli = async () => {
    if (!bridge.localDeployEnsureCli) return;
    setInitializationPercent(0);
    setError(null);
    try {
      await bridge.localDeployEnsureCli();
      setInitializationPercent(100);
      await loadPreflight();
    } catch {
      setError(t("localDeployInitializationFailed"));
    } finally {
      setInitializationPercent(null);
    }
  };

  const handleEnableWsl = async () => {
    if (!bridge.localServerEnableWsl) return;
    setEnablingWsl(true);
    setError(null);
    try {
      const res = await bridge.localServerEnableWsl();
      if (!res.ok) {
        setError(res.stderr || res.stdout || t("error"));
      } else {
        setActionRequired(null);
        await loadPreflight();
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setEnablingWsl(false);
    }
  };

  const handleStart = async (e: FormEvent) => {
    e.preventDefault();
    if (!bridge.localDeployStart) return;
    setError(null);
    setActionRequired(null);
    setDeployedInfo(null);
    setProgress([]);
    setActiveStage("detect");
    setRunning(true);
    onBusyChange?.(true);
    const submittedUser = ownerUsername.trim();
    const submittedPass = ownerPassword;
    try {
      const parsedPort = Number(apiPort) || 8787;
      const outcome = await bridge.localDeployStart({
        engine,
        apiPort: parsedPort,
        sandboxProvider,
        ownerUsername: submittedUser,
        ownerPassword: submittedPass,
        installDir: installDir.trim() || undefined,
      });
      // Immediately clear owner password from React state after handoff
      setOwnerPassword("");
      if (outcome.ok) {
        const url = `http://127.0.0.1:${parsedPort}`;
        setActiveStage("owner");
        setDeployedInfo({ url, username: submittedUser });
        onDeployedConnect?.(url, { username: submittedUser, password: submittedPass });
      } else {
        setError(outcome.stderr || outcome.stdout || t("error"));
      }
    } catch (err) {
      setOwnerPassword("");
      setError(formatDesktopError(err));
    } finally {
      setRunning(false);
      onBusyChange?.(false);
    }
  };

  const handleCancel = async () => {
    await bridge.localDeployCancel?.(activeDeployId ?? undefined).catch(() => {});
  };

  const currentStageIndex = resolveDeployStageIndex(activeStage);
  const ramLabel = formatGiB(preflight?.totalMemoryBytes);
  const freeDiskLabel = formatGiB(preflight?.freeDiskBytes);
  const engineSummary = summarizeEngineState(
    preflight?.externalEngine,
    preflight?.managedEngine,
  );

  const Frame = embedded ? "div" : Card;
  const descClass = "text-caption text-[var(--text-tertiary)] leading-relaxed";

  return (
    <Frame
      className={embedded ? "space-y-4" : "bs-glass-overlay p-5 space-y-4"}
      data-testid="local-deploy-wizard"
    >
      {!embedded && (
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-start gap-3">
          <span className="bs-card-icon" data-tone="accent">
            <HardDrive strokeWidth={1.75} />
          </span>
          <div>
            <h2 className="text-h2 text-[var(--text-primary)]">{t("localDeployTitle")}</h2>
            <p className="text-caption text-[var(--text-secondary)] mt-0.5">
              {t("localDeploySubtitle")}
            </p>
          </div>
        </div>
        {onClose && (
          <Button variant="ghost" size="xs" onClick={onClose}>
            {t("close")}
          </Button>
        )}
      </div>
      )}

      {/* Host Preflight Summary */}
      {preflight && (
        <div
          data-testid="local-deploy-preflight"
          className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 space-y-2"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-caption font-medium text-[var(--text-primary)]">
              {t("localDeployPreflightTitle")}
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              <Badge tone="neutral" size="sm">
                {preflight.cpuCores} CPU
              </Badge>
              {ramLabel && (
                <Badge tone="neutral" size="sm" data-testid="preflight-ram-badge">
                  {ramLabel} RAM
                </Badge>
              )}
              {freeDiskLabel && (
                <Badge tone="neutral" size="sm" data-testid="preflight-disk-badge">
                  {t("localDeployFreeDiskLabel")}: {freeDiskLabel}
                </Badge>
              )}
              {engineSummary && (
                <Badge
                  tone={engineSummary.ready ? "success" : "warning"}
                  size="sm"
                  dot
                  data-testid="preflight-engine-badge"
                >
                  {engineSummary.label} ·{" "}
                  {engineSummary.ready
                    ? t("localDeployEngineReady")
                    : t("localDeployEngineMissing")}
                </Badge>
              )}
              <Badge tone={preflight.defaultPortAvailable ? "success" : "warning"} size="sm" dot>
                {preflight.defaultPortAvailable
                  ? t("localDeployPortFree")
                  : t("localDeployPortBusy")}
              </Badge>
            </div>
          </div>

          {initializationPercent !== null ? (
            <div
              role="progressbar"
              aria-label={t("localDeployInitializeEnvironment")}
              aria-valuenow={initializationPercent}
              className="flex h-9 items-center justify-center text-body-sm font-medium tabular-nums text-[var(--text-primary)]"
            >
              {initializationPercent}%
            </div>
          ) : !preflight.cliAvailable && (
            <Button fullWidth onClick={() => void handleDownloadCli()}>
              {t("localDeployInitializeEnvironment")}
            </Button>
          )}
          {preflight.hasPendingResume && (
            <Banner tone="info">{t("localDeployResumeDetected")}</Banner>
          )}
        </div>
      )}

      {actionRequired && (
        <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span>{actionRequired}</span>
            {engine !== "native" && actionRequired.toLowerCase().includes("wsl") && (
              <Button
                type="button"
                variant="secondary"
                size="xs"
                loading={enablingWsl}
                onClick={() => void handleEnableWsl()}
              >
                {t("localDeployEnableWslBtn")}
              </Button>
            )}
          </div>
        </Banner>
      )}

      {error && (
        <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
          {error}
        </Banner>
      )}

      {deployedInfo && (
        <Banner tone="success" icon={<CheckCircle2 strokeWidth={1.75} />}>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span>{t("localDeploySuccess")}</span>
            {onDeployedConnect && (
              <Button
                variant="primary"
                size="xs"
                onClick={() => onDeployedConnect(deployedInfo.url)}
              >
                {t("localDeployConnectNowBtn")}
              </Button>
            )}
          </div>
        </Banner>
      )}

      {/* 9-Stage CLI NDJSON Progress Stepper */}
      {(running || currentStageIndex >= 0) && (
        <div
          data-testid="local-deploy-stages"
          className="grid grid-cols-3 sm:grid-cols-9 gap-1.5"
        >
          {DEPLOY_STAGES.map((st, idx) => {
            const done = currentStageIndex > idx || Boolean(deployedInfo);
            const current = !deployedInfo && currentStageIndex === idx;
            return (
              <div
                key={st.id}
                data-stage-id={st.id}
                data-stage-state={done ? "done" : current ? "current" : "pending"}
                className={`rounded-[var(--radius-sm)] px-2 py-1.5 text-center text-micro border ${
                  done
                    ? "border-[var(--status-success-fg)] bg-[var(--status-success-bg)] text-[var(--status-success-fg)]"
                    : current
                      ? "border-[var(--accent)] bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                      : "border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-tertiary)]"
                }`}
              >
                {t(st.labelKey)}
              </div>
            );
          })}
        </div>
      )}

      <form onSubmit={(e) => void handleStart(e)} className="space-y-3.5">
        <div className="space-y-1.5" data-testid="local-deploy-scenario">
          <div className="text-caption font-medium text-[var(--text-secondary)]">
            {t("localDeployScenarioLabel")}
          </div>
          <SegmentedControl<LocalDeployScenario>
            ariaLabel={t("localDeployScenarioLabel")}
            size="xs"
            value={selection.scenario}
            onChange={(next) => {
              if (next === selection.scenario) return;
              setWorkMode(next === "lightweight" ? "lightweight" : "docker");
            }}
            options={[
              { value: "lightweight", label: t("localDeployScenarioLightweight") },
              { value: "professional", label: t("localDeployScenarioProfessional") },
            ]}
          />
          {selection.scenario === "lightweight" && (
            <p className={descClass} aria-live="polite" data-testid="local-deploy-mode-desc">
              {t(WORK_MODE_DESC.lightweight)}
            </p>
          )}
        </div>

        {workMode !== "lightweight" && (
          <div className="space-y-1.5">
            <div className="text-caption font-medium text-[var(--text-secondary)]">
              {t("localDeployComputerLabel")}
            </div>
            <SegmentedControl<Exclude<LocalDeployWorkMode, "lightweight">>
              ariaLabel={t("localDeployComputerLabel")}
              size="xs"
              value={workMode}
              onChange={setWorkMode}
              options={[
                { value: "docker", label: t("localDeployComputerDocker") },
                ...(hostPlatform === "macos"
                  ? [{ value: "macos-container" as const, label: t("localDeployComputerMac") }]
                  : []),
                { value: "cloud", label: t("localDeployComputerCloud") },
              ]}
            />
            <p className={descClass} aria-live="polite" data-testid="local-deploy-mode-desc">
              {t(WORK_MODE_DESC[workMode])}
            </p>
          </div>
        )}

        {workMode === "cloud" && (
          <div className="space-y-1.5">
            <div className="text-caption font-medium text-[var(--text-secondary)]">
              {t("localDeployCloudProviderLabel")}
            </div>
            <SegmentedControl<LocalDeployCloudProvider>
              ariaLabel={t("localDeployCloudProviderLabel")}
              size="xs"
              value={cloudProvider}
              onChange={setCloudProvider}
              options={CLOUD_PROVIDERS}
            />
            <p className={descClass}>{t("localDeployCloudProviderDesc")}</p>
          </div>
        )}

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <Input
            label={t("localDeployOwnerUserLabel")}
            value={ownerUsername}
            onChange={(e) => setOwnerUsername(e.target.value)}
            autoComplete="username"
            required
          />
          <PasswordInput
            label={t("localDeployOwnerPassLabel")}
            value={ownerPassword}
            onChange={(e) => setOwnerPassword(e.target.value)}
            autoComplete="new-password"
            required
          />
        </div>

        {embedded && (
          <button
            type="button"
            className="inline-flex items-center gap-1 text-caption font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
          >
            {t("localDeployAdvanced")}
            <ChevronDown
              className={`w-3.5 h-3.5 transition-transform ${advancedOpen ? "rotate-180" : ""}`}
              strokeWidth={1.75}
            />
          </button>
        )}

        {advancedOpen && (
        <div className="space-y-3.5">
        {workMode === "docker" && (
          <div className="space-y-1.5">
            <div className="text-caption font-medium text-[var(--text-secondary)]">
              {t("localDeployEngineLabel")}
            </div>
            <SegmentedControl<LocalDeployContainerEngine>
              ariaLabel={t("localDeployEngineLabel")}
              size="xs"
              value={containerEngine}
              onChange={setContainerEngine}
              options={[
                { value: "auto", label: t("localDeployEngineAuto") },
                { value: "external", label: t("localDeployEngineExternal") },
                ...(hostPlatform === "linux"
                  ? []
                  : [{ value: "managed" as const, label: t("localDeployEngineManaged") }]),
              ]}
            />
            <p className={descClass}>
              {translateVars(locale, CONTAINER_ENGINE_DESC[containerEngine], {
                engine: hostPlatform === "windows" ? "WSL2" : "Lima",
              })}
            </p>
          </div>
        )}

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <Input
            label={t("localDeployPortLabel")}
            type="number"
            min={1024}
            max={65535}
            value={apiPort}
            onChange={(e) => setApiPort(e.target.value)}
            required
          />
          <Input
            label={t("localDeployLocationLabel")}
            value={installDir}
            onChange={(e) => setInstallDir(e.target.value)}
          />
        </div>

        {preflight && preflight.drives.length > 1 && (
          <div className="flex flex-wrap gap-1.5">
            {preflight.drives.map((drv) => (
              <Button
                key={drv.path}
                type="button"
                size="xs"
                variant={installDir === drv.path ? "primary" : "secondary"}
                onClick={() => setInstallDir(drv.path)}
              >
                {drv.label} ({drv.filesystem})
              </Button>
            ))}
          </div>
        )}

        </div>
        )}

        <div className="flex items-center gap-2 pt-1">
          <Button
            type="submit"
            variant="primary"
            size={embedded ? "lg" : "md"}
            className={embedded ? "flex-1" : undefined}
            loading={running}
            disabled={running || initializationPercent !== null || !ownerUsername.trim() || ownerPassword.length < 8}
            leftIcon={<Play strokeWidth={1.75} />}
          >
            {running ? t("localDeployRunning") : t("localDeployStartBtn")}
          </Button>
          {running && (
            <Button
              type="button"
              variant="danger"
              size="md"
              leftIcon={<Square strokeWidth={1.75} />}
              onClick={() => void handleCancel()}
            >
              {t("localDeployCancelBtn")}
            </Button>
          )}
        </div>
      </form>

      {progress.length > 0 && (
        <div className="space-y-1.5 pt-2 border-t border-[var(--border-hairline)]">
          <div className="flex items-center justify-between text-micro text-[var(--text-tertiary)]">
            <span>{t("localDeployProgressTitle")}</span>
            <Badge tone="neutral" size="sm">
              {progress.length}
            </Badge>
          </div>
          <pre className="max-h-[160px] overflow-auto rounded-[var(--radius-sm)] bg-[var(--bg-canvas)] border border-[var(--border-hairline)] p-2.5 text-code text-[var(--text-secondary)] whitespace-pre-wrap">
            {progress.map((p) => `[${p.stage ?? p.kind}] ${p.message}`).join("\n")}
          </pre>
        </div>
      )}
    </Frame>
  );
}
