import { useCallback, useEffect, useState } from "react";
import { Monitor, Plus, Smartphone, Trash2 } from "lucide-react";
import { Banner, Button, IconButton, Modal, Select, Switch, Tooltip } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { DesktopHostBridgeStatusView, HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  HostMachinePublicView,
  SandboxMode,
  SettingsWorkspaceSnapshot,
  SystemVersionView,
} from "../../lib/types";
import { InitializationOptions, type InitializationMode } from "./InitializationOptions";
import { OutcomeGoMigrateWizard } from "./OutcomeGoMigrateWizard";
import { LocalDeployWizard } from "./LocalDeployWizard";
import { LocalServicesPanel } from "./LocalServicesPanel";
import { describeHostError } from "./localServiceState";
import { useOptionalAuth } from "../../stores/auth";
import { ServerActivityRow } from "./ServerActivityRow";
import type { SettingsTabId } from "./settingsNavigation";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow, StatusLabel } from "./SettingsUi";

const SANDBOX_MODES: SandboxMode[] = [
  "none",
  "os-sandbox",
  "docker",
  "local-vm",
  "e2b",
  "daytona",
  "boat",
  "wuying",
];

/** Product names stay as-is; generic modes are translated. */
const SANDBOX_LABEL: Record<SandboxMode, AppMessageKey | string> = {
  none: "settingsServerSandboxNone",
  "os-sandbox": "settingsServerSandboxOs",
  docker: "Docker",
  "local-vm": "settingsServerSandboxLocalVm",
  e2b: "E2B",
  daytona: "Daytona",
  boat: "Boat",
  wuying: "Wuying",
};

type ConnectionState = "checking" | "ok" | "degraded" | "error" | "unknown";
type LoadState = "loading" | "ready" | "error";

/** Bridge addresses must be absolute http(s) URLs. */
function isHttpUrl(value: string): boolean {
  try {
    const url = new URL(value);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

function errorMessage(err: unknown): string {
  return describeHostError(err).message || String(err);
}

export interface ServerSectionProps {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  locale: Locale;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  serverUrl: string;
  initialPanel?: string | null;
  settings: SettingsWorkspaceSnapshot | null;
  onSettingsChange: (next: SettingsWorkspaceSnapshot) => void;
  onNavigateTab: (tab: SettingsTabId) => void;
  onSwitchServer?: () => void;
  /** Ends the current session, e.g. after an OutcomeGo import replaced all server data. */
  onSignOut?: () => void;
}

export function ServerSection({
  api,
  bridge,
  locale,
  isEnterprise,
  isHostedWeb,
  serverUrl,
  initialPanel,
  settings,
  onSettingsChange,
  onNavigateTab,
  onSwitchServer,
  onSignOut,
}: ServerSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [deployMethod, setDeployMethod] = useState<InitializationMode>("fresh");
  const [deployBusy, setDeployBusy] = useState(false);
  const [deployOpen, setDeployOpen] = useState(initialPanel === "deploy");
  const [sysVersion, setSysVersion] = useState<SystemVersionView | null>(null);
  const [connection, setConnection] = useState<ConnectionState>("checking");
  const [connectionError, setConnectionError] = useState<string | null>(null);
  const [sandboxSaving, setSandboxSaving] = useState(false);
  const [sandboxError, setSandboxError] = useState<string | null>(null);

  // Enrolled devices & manual bridge address
  const [machines, setMachines] = useState<HostMachinePublicView[]>([]);
  const [machinesState, setMachinesState] = useState<LoadState>("loading");
  const [machinesBusy, setMachinesBusy] = useState(false);
  const [machinesError, setMachinesError] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<HostMachinePublicView | null>(null);
  const [localBridgeStatus, setLocalBridgeStatus] = useState<DesktopHostBridgeStatusView | null>(
    null,
  );
  const [manualBridgeOpen, setManualBridgeOpen] = useState(false);
  const [manualBridgeDraft, setManualBridgeDraft] = useState("");
  const [manualBridgeBusy, setManualBridgeBusy] = useState(false);
  const [manualBridgeError, setManualBridgeError] = useState<string | null>(null);
  const [manualBridgeSaved, setManualBridgeSaved] = useState(false);
  const [uninstalled, setUninstalled] = useState<"keep-data" | "purge" | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importBusy, setImportBusy] = useState(false);
  const holdUnauthorized = useOptionalAuth()?.holdUnauthorized;
  const prepareOutcomeGoReplace = api?.prepareOutcomeGoReplace?.bind(api);
  const canImportOutcomeGo =
    bridge.isDesktop &&
    !isHostedWeb &&
    !isEnterprise &&
    Boolean(serverUrl && prepareOutcomeGoReplace && bridge.localMigrateStart);

  // Replacing server data revokes this session; keep the dialog up to show the result.
  useEffect(() => {
    if (!importOpen) return;
    holdUnauthorized?.(true);
    return () => holdUnauthorized?.(false);
  }, [holdUnauthorized, importOpen]);

  const checkConnection = useCallback(async () => {
    if (!api?.getSystemVersion) {
      setConnection("unknown");
      return;
    }
    setConnection("checking");
    setConnectionError(null);
    try {
      setSysVersion(await api.getSystemVersion());
      setConnection("ok");
    } catch (err) {
      if (err instanceof BotSeatApiError && err.status > 0) {
        // The server answered: a missing version endpoint is not a connectivity problem.
        if (err.status === 404 || err.status === 405 || err.status === 501) {
          setConnection("ok");
        } else {
          setConnection("degraded");
          setConnectionError(err.message);
        }
      } else {
        setConnection("error");
        setConnectionError(errorMessage(err));
      }
    }
  }, [api]);

  const loadMachines = useCallback(async () => {
    if (!api?.listMachines) {
      setMachinesState("ready");
      return;
    }
    try {
      setMachines(await api.listMachines());
      setMachinesState("ready");
    } catch (err) {
      setMachinesState("error");
      setMachinesError(errorMessage(err));
    }
  }, [api]);

  useEffect(() => {
    if (isHostedWeb || !bridge.isDesktop) return;
    let active = true;
    void bridge
      .getHostBridgeStatus?.()
      .then((st) => {
        if (active && st) setLocalBridgeStatus(st);
      })
      .catch(() => {});
    const unsub = bridge.subscribeHostBridgeStatus?.((st) => {
      if (active) {
        setLocalBridgeStatus(st);
        void loadMachines();
      }
    });
    return () => {
      active = false;
      unsub?.();
    };
  }, [bridge, isHostedWeb, loadMachines]);

  useEffect(() => {
    if (!api) return;
    void checkConnection();
    void loadMachines();
  }, [api, checkConnection, loadMachines]);

  // Re-check the connection whenever the window becomes visible again.
  useEffect(() => {
    const onVisible = () => {
      if (document.visibilityState === "visible") void checkConnection();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, [checkConnection]);

  // "Added." is a transient confirmation shown after the form collapses.
  useEffect(() => {
    if (!manualBridgeSaved) return;
    const timer = window.setTimeout(() => setManualBridgeSaved(false), 4000);
    return () => window.clearTimeout(timer);
  }, [manualBridgeSaved]);

  const runMachineAction = (action: () => Promise<unknown>) => {
    setMachinesBusy(true);
    setMachinesError(null);
    void action()
      .then(loadMachines)
      .catch((err) =>
        setMachinesError(tv("settingsServerActionFailed", { error: errorMessage(err) })),
      )
      .finally(() => setMachinesBusy(false));
  };

  let serverHost = serverUrl || t("settingsServerSameOrigin");
  try {
    if (serverUrl) serverHost = new URL(serverUrl).host;
  } catch {
    // keep raw string
  }

  const serverVersion =
    sysVersion?.releaseVersion || settings?.serverRuntime?.instanceVersion || "";
  const connectionView: Record<
    Exclude<ConnectionState, "unknown">,
    { tone: "success" | "warning" | "danger" | "neutral"; label: string }
  > = {
    checking: { tone: "neutral", label: t("settingsServerChecking") },
    ok: { tone: "success", label: t("settingsServerConnected") },
    degraded: { tone: "warning", label: t("settingsServerConnectionDegraded") },
    error: { tone: "danger", label: t("settingsServerUnreachable") },
  };
  const conn = connection === "unknown" ? null : connectionView[connection];
  const sandboxLabel = (mode: SandboxMode) => {
    const key = SANDBOX_LABEL[mode];
    return key.startsWith("settings") ? t(key as AppMessageKey) : key;
  };

  return (
    <div data-testid="settings-server-panel" className="space-y-6">
      <SettingsIntro>{t("settingsServerIntro")}</SettingsIntro>
      {isEnterprise ? (
        <Banner tone="warning" heading={t("settingsServerEnterpriseHeading")}>
          {t("settingsServerEnterpriseNote")}
        </Banner>
      ) : null}

      {/* 1. Current server, connection status, activity and sandbox */}
      <section>
        <SectionLabel>{t("settingsServerConnectedSection")}</SectionLabel>
        <SettingsGroup testId="settings-server-current">
          <SettingsRow
            title={
              <span className="inline-flex items-center gap-2.5">
                <span>
                  {t("settingsServerTitleLabel")}
                  {serverVersion ? (
                    <span className="ml-1.5 font-normal text-[var(--text-tertiary)]">
                      {serverVersion}
                    </span>
                  ) : null}
                </span>
                {conn ? (
                  <StatusLabel tone={conn.tone} testId="settings-server-connection">
                    {conn.label}
                  </StatusLabel>
                ) : null}
              </span>
            }
            tip={
              connectionError
                ? tv("localServicesErrorDetail", { error: connectionError })
                : undefined
            }
            description={serverHost}
            control={
              <div className="flex items-center gap-1.5">
                {connection === "error" || connection === "degraded" ? (
                  <Button variant="ghost" size="xs" onClick={() => void checkConnection()}>
                    {t("settingsServerRecheckBtn")}
                  </Button>
                ) : null}
                {onSwitchServer && !isEnterprise ? (
                  <Button variant="secondary" size="xs" onClick={onSwitchServer}>
                    {t("switchServer")}
                  </Button>
                ) : null}
                <Button variant="ghost" size="xs" onClick={() => onNavigateTab("updates")}>
                  {t("settingsServerViewUpdatesLink")}
                </Button>
              </div>
            }
          />
          <ServerActivityRow api={api} locale={locale} />
          {!isEnterprise && settings?.serverRuntime ? (
            <SettingsRow
              title={t("settingsServerSandboxLabel")}
              tip={t("settingsServerSandboxTip")}
              description={
                sandboxError ? (
                  <span role="alert" className="text-[var(--status-danger-fg)]">
                    {sandboxError}
                  </span>
                ) : undefined
              }
              control={
                <Select
                  value={settings.serverRuntime.sandboxMode ?? "none"}
                  aria-label={t("settingsServerSandboxLabel")}
                  align="end"
                  className="w-[160px]"
                  disabled={sandboxSaving}
                  onValueChange={(mode) => {
                    if (!api) return;
                    setSandboxSaving(true);
                    setSandboxError(null);
                    void api
                      .updateServerRuntime({ sandboxMode: mode as SandboxMode })
                      .then(onSettingsChange)
                      .catch((err) =>
                        setSandboxError(
                          tv("settingsServerSandboxSaveFailed", { error: errorMessage(err) }),
                        ),
                      )
                      .finally(() => setSandboxSaving(false));
                  }}
                  options={SANDBOX_MODES.map((mode) => ({
                    value: mode,
                    label: sandboxLabel(mode),
                  }))}
                />
              }
            />
          ) : null}
          {canImportOutcomeGo ? (
            <SettingsRow
              title={t("settingsServerImportOutcomeGoLabel")}
              description={t("settingsServerImportOutcomeGoDesc")}
              control={
                <Button
                  variant="secondary"
                  size="xs"
                  data-testid="settings-server-import-outcomego"
                  onClick={() => setImportOpen(true)}
                >
                  {t("settingsServerImportOutcomeGoBtn")}
                </Button>
              }
            />
          ) : null}
        </SettingsGroup>
      </section>

      {/* 2. This computer: local service, performance, proxy and remote access. LocalServicesPanel
          renders only when connected to a BotSeat deployed on this computer. */}
      {!isHostedWeb && !isEnterprise ? (
        deployOpen ? (
          <div data-settings-anchor="local-services">
            <InitializationOptions
              locale={locale}
              value={deployMethod}
              disabled={deployBusy}
              onChange={setDeployMethod}
            />
            {deployMethod === "fresh" ? (
              <LocalDeployWizard
                locale={locale}
                bridge={bridge}
                onBusyChange={setDeployBusy}
                onClose={() => setDeployOpen(false)}
              />
            ) : (
              <>
                <Button variant="ghost" size="xs" disabled={deployBusy} onClick={() => {
                  setDeployMethod("fresh");
                  setDeployOpen(false);
                }}>
                  {t("close")}
                </Button>
                <OutcomeGoMigrateWizard
                  locale={locale}
                  bridge={bridge}
                  onBusyChange={setDeployBusy}
                  onMigratedConnect={onSwitchServer}
                />
              </>
            )}
          </div>
        ) : (
          <>
            {uninstalled ? (
              <Banner
                tone="success"
                data-testid="settings-server-uninstalled"
                heading={
                  uninstalled === "purge"
                    ? t("settingsServerUninstalledPurge")
                    : t("settingsServerUninstalledKeepData")
                }
                action={
                  onSwitchServer ? (
                    <Button variant="secondary" size="xs" onClick={onSwitchServer}>
                      {t("switchServer")}
                    </Button>
                  ) : undefined
                }
                onDismiss={() => setUninstalled(null)}
                dismissLabel={t("close")}
              >
                {t("settingsServerUninstalledHint")}
              </Banner>
            ) : null}
            <LocalServicesPanel
              serverUrl={serverUrl}
              isEnterprise={isEnterprise}
              locale={locale}
              initialPanel={initialPanel}
              bridge={bridge}
              onDeploy={() => setDeployOpen(true)}
              onUninstalled={(purge) => setUninstalled(purge ? "purge" : "keep-data")}
            />
          </>
        )
      ) : null}

      {/* 3. Webhooks */}
      <section data-testid="settings-server-webhooks">
        <SectionLabel>{t("settingsServerWebhooksSection")}</SectionLabel>
        <SettingsGroup>
          <WebhookRow
            key={serverUrl}
            api={api}
            locale={locale}
            defaultOpen={initialPanel === "plugin-webhook-base-url"}
          />
        </SettingsGroup>
      </section>

      {/* 4. Devices */}
      <section data-testid="settings-server-devices">
        <SectionLabel
          action={
            <div className="flex items-center gap-1.5">
              {machines.some((m) => !m.connected) ? (
                <>
                  <Button
                    variant="ghost"
                    size="xs"
                    disabled={machinesBusy || !api?.cleanupMachines}
                    onClick={() => runMachineAction(() => api!.cleanupMachines!("duplicates"))}
                  >
                    {t("settingsServerDevicesRemoveDuplicates")}
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    disabled={machinesBusy || !api?.cleanupMachines}
                    onClick={() => runMachineAction(() => api!.cleanupMachines!("offline"))}
                  >
                    {t("settingsServerDevicesRemoveOffline")}
                  </Button>
                </>
              ) : null}
              {api?.registerManualMachine ? (
                <Button
                  variant="ghost"
                  size="xs"
                  leftIcon={<Plus strokeWidth={1.75} />}
                  aria-expanded={manualBridgeOpen}
                  data-testid="settings-server-manual-add"
                  onClick={() => {
                    setManualBridgeOpen((v) => !v);
                    setManualBridgeError(null);
                    setManualBridgeSaved(false);
                  }}
                >
                  {t("settingsServerManualAddBtn")}
                </Button>
              ) : null}
            </div>
          }
        >
          {t("settingsServerDevicesSection")}
        </SectionLabel>
        <SettingsGroup>
          {!isHostedWeb && localBridgeStatus && !localBridgeStatus.connected ? (
            <div role="status" className="py-2.5 text-[12px] text-[var(--text-secondary)]">
              {localBridgeStatus.error
                ? localBridgeStatus.error
                : localBridgeStatus.configured
                  ? t("settingsServerBridgeConnecting")
                  : null}
            </div>
          ) : null}
          {machinesState === "error" ? (
            <SettingsRow
              title={t("settingsServerLoadFailed")}
              description={t("settingsServerDevicesLoadFailed")}
              tip={machinesError ?? undefined}
              control={
                <Button
                  variant="secondary"
                  size="xs"
                  onClick={() => {
                    setMachinesState("loading");
                    void loadMachines();
                  }}
                >
                  {t("settingsServerRetryBtn")}
                </Button>
              }
            />
          ) : machinesState === "loading" ? (
            <div className="py-3 text-[12px] text-[var(--text-tertiary)]">
              {t("settingsServerActivityLoading")}
            </div>
          ) : machines.length === 0 ? (
            <div className="py-3 text-[12px] text-[var(--text-tertiary)]">
              {t("settingsServerDevicesEmpty")}
            </div>
          ) : (
            machines.map((m) => {
              const mobile = m.deviceKind === "mobile";
              const Icon = mobile ? Smartphone : Monitor;
              const online = m.connected && m.enabled;
              const raw = [m.transport, m.bridgeUrl].filter(Boolean).join(" · ");
              const kindLabel = mobile
                ? t("settingsServerDeviceMobile")
                : t("settingsServerDeviceDesktop");
              return (
                <SettingsRow
                  key={m.machineId}
                  title={
                    <span className="inline-flex items-center gap-2">
                      <Icon className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                      <span>{m.label}</span>
                      <StatusLabel tone={online ? "success" : "neutral"}>
                        {online ? t("settingsCloudOnline") : t("settingsCloudOffline")}
                      </StatusLabel>
                    </span>
                  }
                  description={
                    raw ? (
                      <Tooltip content={raw} align="start" delayDuration={200}>
                        <span
                          tabIndex={0}
                          className="rounded-[4px] outline-none focus-visible:shadow-[var(--shadow-focus)]"
                          data-testid={`device-kind-${m.machineId}`}
                        >
                          {kindLabel}
                        </span>
                      </Tooltip>
                    ) : (
                      kindLabel
                    )
                  }
                  control={
                    <div className="flex items-center gap-1">
                      <Switch
                        checked={m.enabled}
                        disabled={machinesBusy || !api?.patchMachine}
                        ariaLabel={m.label}
                        onCheckedChange={(enabled) =>
                          runMachineAction(() => api!.patchMachine!(m.machineId, enabled))
                        }
                      />
                      <IconButton
                        label={t("settingsServerDeviceDeleteLabel")}
                        size="sm"
                        variant="ghost"
                        disabled={machinesBusy || !api?.deleteMachine}
                        onClick={() => setDeleteTarget(m)}
                      >
                        <Trash2 strokeWidth={1.75} />
                      </IconButton>
                    </div>
                  }
                />
              );
            })
          )}
          {manualBridgeOpen && api?.registerManualMachine ? (
            <SettingsRow
              stackControl
              anchor="manual-bridge"
              title={t("settingsServerManualBridgeTitle")}
              tip={t("settingsServerManualBridgeDesc")}
              description={
                manualBridgeError ? (
                  <span role="alert" className="text-[var(--status-danger-fg)]">
                    {manualBridgeError}
                  </span>
                ) : undefined
              }
              control={
                <form
                  noValidate
                  className="flex items-center gap-1.5"
                  data-testid="settings-server-manual-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    const trimmed = manualBridgeDraft.trim();
                    if (!trimmed || !api?.registerManualMachine || manualBridgeBusy) return;
                    if (!isHttpUrl(trimmed)) {
                      setManualBridgeError(t("settingsServerManualBridgeInvalid"));
                      return;
                    }
                    setManualBridgeBusy(true);
                    setManualBridgeError(null);
                    setManualBridgeSaved(false);
                    void api
                      .registerManualMachine(trimmed)
                      .then(() => {
                        setManualBridgeDraft("");
                        setManualBridgeOpen(false);
                        setManualBridgeSaved(true);
                        return loadMachines();
                      })
                      .catch((err) => setManualBridgeError(errorMessage(err)))
                      .finally(() => setManualBridgeBusy(false));
                  }}
                >
                  <input
                    aria-label={t("settingsServerManualBridgeTitle")}
                    type="url"
                    autoFocus
                    value={manualBridgeDraft}
                    onChange={(e) => {
                      setManualBridgeDraft(e.target.value);
                      setManualBridgeError(null);
                      setManualBridgeSaved(false);
                    }}
                    placeholder="http://computer.local:port"
                    className="bs-settings-input w-[220px]"
                  />
                  <Button
                    type="submit"
                    variant="secondary"
                    size="xs"
                    loading={manualBridgeBusy}
                    disabled={!manualBridgeDraft.trim()}
                  >
                    {t("settingsServerManualAddSubmit")}
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      setManualBridgeOpen(false);
                      setManualBridgeDraft("");
                      setManualBridgeError(null);
                      setManualBridgeSaved(false);
                    }}
                  >
                    {t("cancel")}
                  </Button>
                </form>
              }
            />
          ) : null}
          {manualBridgeSaved && !manualBridgeOpen ? (
            <div role="status" className="py-2.5 text-[12px] text-[var(--status-success-fg)]">
              {t("settingsServerManualAdded")}
            </div>
          ) : null}
          {machinesError && machinesState !== "error" ? (
            <div className="pb-3">
              <Banner tone="danger">{machinesError}</Banner>
            </div>
          ) : null}
        </SettingsGroup>
      </section>

      <Modal
        open={deleteTarget !== null}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        title={tv("settingsServerDeviceDeleteTitle", { name: deleteTarget?.label ?? "" })}
        maxWidthClass="max-w-[420px]"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setDeleteTarget(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={machinesBusy}
              onClick={() => {
                const target = deleteTarget;
                if (!target || !api?.deleteMachine) return;
                setMachinesBusy(true);
                setMachinesError(null);
                void api
                  .deleteMachine(target.machineId)
                  .then(loadMachines)
                  .then(() => setDeleteTarget(null))
                  .catch((err) => {
                    setDeleteTarget(null);
                    setMachinesError(
                      tv("settingsServerActionFailed", { error: errorMessage(err) }),
                    );
                  })
                  .finally(() => setMachinesBusy(false));
              }}
            >
              {t("settingsServerDeviceDeleteBtn")}
            </Button>
          </>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)]">
          {t("settingsServerDeviceDeleteDesc")}
        </p>
      </Modal>

      {canImportOutcomeGo && prepareOutcomeGoReplace ? (
        <Modal
          open={importOpen}
          onOpenChange={(open) => {
            if (!open && !importBusy) setImportOpen(false);
          }}
          title={t("settingsServerImportOutcomeGoLabel")}
          size="lg"
          hideClose={importBusy}
          closeLabel={t("close")}
        >
          <OutcomeGoMigrateWizard
            locale={locale}
            bridge={bridge}
            embedded
            targetUrl={serverUrl}
            prepareReplace={async (copyWorkspace) => {
              // Running bots would hold locks on and write into data that is about to be replaced.
              const busy = await api?.getBusyBots?.().catch(() => null);
              for (const bot of busy?.bots ?? []) {
                await api?.stopBot?.(bot.botId);
              }
              return (await prepareOutcomeGoReplace({ copyWorkspace })).ticket;
            }}
            onBusyChange={setImportBusy}
            onMigratedConnect={() => {
              setImportOpen(false);
              holdUnauthorized?.(false);
              onSignOut?.();
            }}
          />
        </Modal>
      ) : null}
    </div>
  );
}

/**
 * One webhook address: shows only set / not set plus the address; the editor (input, test,
 * save, clear) opens on demand. Failures are surfaced inline instead of being swallowed.
 */
function WebhookRow({
  api,
  locale,
  defaultOpen,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  defaultOpen: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const [open, setOpen] = useState(defaultOpen);
  const [settings, setSettings] = useState<AutomationWebhookPublicUrlView | null>(null);
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const [edit, setEdit] = useState<string | null>(null);
  const value = settings?.publicUrl ?? null;
  const inherited = settings?.source === "environment" ? settings.effectivePublicUrl : null;
  const displayed = value ?? inherited;
  const draft = edit ?? displayed ?? "";
  const pluginUrl = settings?.pluginWebhookBaseUrl;
  const conflict = !!value && !!pluginUrl && pluginUrl !== value;
  const title = t("settingsServerWebhookTitle");
  const [busy, setBusy] = useState<"save" | "test" | "clear" | null>(null);
  const [check, setCheck] = useState<AutomationWebhookPublicUrlCheck | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const load = useCallback(async () => {
    if (!api?.getAutomationWebhookPublicUrl) {
      setLoadState("ready");
      return;
    }
    setLoadState("loading");
    try {
      setSettings(await api.getAutomationWebhookPublicUrl());
      setLoadState("ready");
    } catch {
      setLoadState("error");
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const save = async (next: string, kind: "save" | "clear") => {
    if (!api?.putAutomationWebhookPublicUrl) return;
    setCheck(null);
    setBusy(kind);
    setError(null);
    setSaved(false);
    try {
      setSettings(await api.putAutomationWebhookPublicUrl(next));
      setEdit(null);
      setSaved(true);
    } catch (err) {
      setError(tv("settingsServerSaveFailed", { error: errorMessage(err) }));
    } finally {
      setBusy(null);
    }
  };

  const invalid = settings?.valid === false;
  const status =
    loadState === "loading" ? null : displayed ? (
      <StatusLabel tone={invalid ? "warning" : "success"}>
        {invalid ? t("settingsServerWebhookInvalid") : t("settingsServerWebhookSet")}
      </StatusLabel>
    ) : (
      <StatusLabel tone="neutral">{t("settingsServerWebhookUnset")}</StatusLabel>
    );

  return (
    <div
      data-testid="automation-webhook"
      data-settings-anchor="plugin-webhook-base-url"
      className="border-t border-[var(--border-hairline)] first:border-t-0"
    >
      <SettingsRow
        className="border-t-0"
        title={
          <span className="inline-flex items-center gap-2.5">
            <span>{title}</span>
            {loadState === "error" ? (
              <StatusLabel tone="danger">{t("settingsServerLoadFailed")}</StatusLabel>
            ) : (
              status
            )}
          </span>
        }
        tip={t("settingsServerWebhookDesc")}
        description={
          loadState === "loading" ? (
            t("settingsServerActivityLoading")
          ) : loadState === "ready" && displayed ? (
            <span className="break-all">
              {inherited ? tv("settingsServerWebhookEnvironment", { url: displayed }) : displayed}
              {conflict && (
                <span className="block text-[var(--status-warning-fg)]">
                  {tv("settingsServerWebhookConflict", { url: pluginUrl })}
                </span>
              )}
            </span>
          ) : undefined
        }
        control={
          loadState === "error" ? (
            <Button variant="secondary" size="xs" onClick={() => void load()}>
              {t("settingsServerRetryBtn")}
            </Button>
          ) : loadState === "ready" && api?.putAutomationWebhookPublicUrl ? (
            <Button
              variant="ghost"
              size="xs"
              aria-expanded={open}
              data-testid="automation-webhook-toggle"
              onClick={() => {
                setOpen((v) => !v);
                setEdit(null);
                setError(null);
                setCheck(null);
                setSaved(false);
              }}
            >
              {open
                ? t("settingsServerWebhookDone")
                : displayed
                  ? t("settingsServerWebhookEdit")
                  : t("settingsServerWebhookSetup")}
            </Button>
          ) : null
        }
      />
      {open && loadState === "ready" ? (
        <div className="space-y-2 pb-3" data-testid="automation-webhook-editor">
          <div className="flex flex-wrap items-center gap-1.5">
            <input
              aria-label={title}
              type="url"
              value={draft}
              onChange={(e) => {
                setEdit(e.target.value);
                setError(null);
                setCheck(null);
                setSaved(false);
              }}
              disabled={busy !== null}
              placeholder="https://hooks.example.com"
              className="bs-settings-input min-w-[220px] flex-1"
            />
            {api?.checkAutomationWebhookPublicUrl ? (
              <Button
                variant="secondary"
                size="xs"
                loading={busy === "test"}
                disabled={!draft.trim() || busy !== null}
                onClick={() => {
                  setSaved(false);
                  setBusy("test");
                  setError(null);
                  setCheck(null);
                  void api.checkAutomationWebhookPublicUrl!(draft.trim())
                    .then(setCheck)
                    .catch((err) =>
                      setError(tv("settingsServerTestFailed", { error: errorMessage(err) })),
                    )
                    .finally(() => setBusy(null));
                }}
              >
                {t("settingsTestBtn")}
              </Button>
            ) : null}
            <Button
              variant="primary"
              size="xs"
              loading={busy === "save"}
              disabled={!draft.trim() || (!conflict && draft.trim() === displayed) || busy !== null}
              onClick={() => void save(draft.trim(), "save")}
            >
              {t("settingsSaveBtn")}
            </Button>
            {value ? (
              <Button
                variant="ghost"
                size="xs"
                loading={busy === "clear"}
                disabled={busy !== null}
                onClick={() => void save("", "clear")}
              >
                {t("settingsClearBtn")}
              </Button>
            ) : null}
          </div>
          {check ? (
            <p
              role="status"
              className={`text-[12px] ${check.ok ? "text-[var(--status-success-fg)]" : "text-[var(--status-danger-fg)]"}`}
            >
              {check.message || t(check.ok ? "settingsModelTestOk" : "settingsServerUnreachable")}
            </p>
          ) : null}
          {saved && !error ? (
            <p role="status" className="text-[12px] text-[var(--status-success-fg)]">
              {t("settingsSavedFeedback")}
            </p>
          ) : null}
          {error ? <Banner tone="danger">{error}</Banner> : null}
        </div>
      ) : null}
    </div>
  );
}
