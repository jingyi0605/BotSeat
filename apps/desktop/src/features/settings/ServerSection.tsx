import { useCallback, useEffect, useState } from "react";
import { Bot, Check, ChevronDown, Copy, Monitor, Plus, Smartphone, Trash2, Users } from "lucide-react";
import {
  Banner,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  IconButton,
  Modal,
  Select,
  Switch,
  Tooltip,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { DesktopHostBridgeStatusView, HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  AutomationWebhookSubscription,
  HostMachinePublicView,
  RoutineRecord,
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

  // Enrolled devices
  const [machines, setMachines] = useState<HostMachinePublicView[]>([]);
  const [machinesState, setMachinesState] = useState<LoadState>("loading");
  const [machinesBusy, setMachinesBusy] = useState(false);
  const [machinesError, setMachinesError] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<HostMachinePublicView | null>(null);
  const [localBridgeStatus, setLocalBridgeStatus] = useState<DesktopHostBridgeStatusView | null>(
    null,
  );
  const [uninstalled, setUninstalled] = useState<"keep-data" | "purge" | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importBusy, setImportBusy] = useState(false);
  const [webhookPublicUrlVersion, setWebhookPublicUrlVersion] = useState(0);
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
            onPublicUrlChanged={() => {
              setWebhookPublicUrlVersion((v) => v + 1);
              window.dispatchEvent(new CustomEvent("botseat:webhook-public-url-changed"));
            }}
          />
          <AutomationWebhooksRow
            api={api}
            locale={locale}
            publicUrlVersion={webhookPublicUrlVersion}
          />
        </SettingsGroup>
      </section>

      {/* 4. Devices */}
      <section data-testid="settings-server-devices">
        <SectionLabel
          action={
            machines.some((m) => !m.connected) ? (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    variant="ghost"
                    size="xs"
                    rightIcon={<ChevronDown strokeWidth={1.75} />}
                    disabled={machinesBusy || !api?.cleanupMachines}
                    data-testid="settings-server-devices-cleanup"
                  >
                    {t("settingsServerDevicesCleanupBtn")}
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="min-w-[160px]">
                  <DropdownMenuItem
                    disabled={machinesBusy || !api?.cleanupMachines}
                    onSelect={() => runMachineAction(() => api!.cleanupMachines!("duplicates"))}
                  >
                    {t("settingsServerDevicesRemoveDuplicates")}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    disabled={machinesBusy || !api?.cleanupMachines}
                    onSelect={() => runMachineAction(() => api!.cleanupMachines!("offline"))}
                  >
                    {t("settingsServerDevicesRemoveOffline")}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            ) : undefined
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
  onPublicUrlChanged,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  defaultOpen: boolean;
  onPublicUrlChanged?: () => void;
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
      onPublicUrlChanged?.();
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

const WEBHOOK_SUBSCRIPTION_SOURCES = [
  { value: "generic", label: "Generic Webhook" },
  { value: "github", label: "GitHub" },
  { value: "slack", label: "Slack" },
  { value: "linear", label: "Linear" },
  { value: "sentry", label: "Sentry" },
  { value: "pagerduty", label: "PagerDuty" },
  { value: "microsoftTeams", label: "Microsoft Teams" },
];

function formatWebhookSourceLabel(sourceKind: string, locale: Locale): string {
  if (sourceKind === "generic") {
    return translate(locale, "settingsServerAutoWebhooksSourceGeneric");
  }
  const matched = WEBHOOK_SUBSCRIPTION_SOURCES.find((item) => item.value === sourceKind);
  return matched ? matched.label : sourceKind;
}

function AutomationWebhooksRow({
  api,
  locale,
  publicUrlVersion = 0,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  publicUrlVersion?: number;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const [open, setOpen] = useState(false);
  const [hooks, setHooks] = useState<AutomationWebhookSubscription[]>([]);
  const [routines, setRoutines] = useState<RoutineRecord[]>([]);
  const [loadState, setLoadState] = useState<LoadState>("ready");
  const [error, setError] = useState<string | null>(null);
  const [addOpen, setAddOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [createdSecret, setCreatedSecret] = useState<{
    callbackUrl: string;
    secret: string;
    sourceKind: string;
  } | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<AutomationWebhookSubscription | null>(null);

  const [formSource, setFormSource] = useState("github");
  const [formName, setFormName] = useState("");
  const [formRoutineId, setFormRoutineId] = useState("");
  const [formSecret, setFormSecret] = useState("");
  const [formConfigJson, setFormConfigJson] = useState("");

  const load = useCallback(async () => {
    if (!api?.listAutomationWebhooks) return;
    setLoadState("loading");
    setError(null);
    try {
      const [list, routinesRes] = await Promise.all([
        api.listAutomationWebhooks(),
        api.listRoutines?.().catch(() => ({ routines: [], calendar: null })) ??
          Promise.resolve({ routines: [], calendar: null }),
      ]);
      setHooks(list);
      setRoutines(routinesRes.routines ?? []);
      if (!formRoutineId && routinesRes.routines?.[0]?.id) {
        setFormRoutineId(routinesRes.routines[0].id);
      }
      setLoadState("ready");
    } catch (err) {
      setLoadState("error");
      setError(errorMessage(err));
    }
  }, [api, formRoutineId]);

  useEffect(() => {
    if (open) void load();
  }, [open, load, publicUrlVersion]);

  if (!api?.listAutomationWebhooks) return null;

  const copyText = (key: string, val: string) => {
    void navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedId(key);
    window.setTimeout(() => setCopiedId((cur) => (cur === key ? null : cur)), 1500);
  };

  const handleCreate = async () => {
    if (!api.createAutomationWebhook || !formRoutineId || !formName.trim()) return;
    let parsedConfig: Record<string, unknown> | undefined;
    if (formConfigJson.trim()) {
      try {
        const parsed = JSON.parse(formConfigJson);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          throw new Error("Configuration must be a JSON object");
        }
        parsedConfig = parsed as Record<string, unknown>;
      } catch (err) {
        setError(errorMessage(err));
        return;
      }
    }
    setSaving(true);
    setError(null);
    try {
      const created = await api.createAutomationWebhook({
        sourceKind: formSource,
        name: formName.trim(),
        routineId: formRoutineId,
        ...(formSecret.trim() ? { secret: formSecret.trim() } : {}),
        ...(parsedConfig ? { configuration: parsedConfig } : {}),
      });
      setCreatedSecret({
        callbackUrl: created.webhook.callbackUrl,
        secret: created.secret,
        sourceKind: created.webhook.sourceKind,
      });
      setFormName("");
      setFormSecret("");
      setFormConfigJson("");
      setAddOpen(false);
      await load();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const handleToggle = async (hook: AutomationWebhookSubscription, enabled: boolean) => {
    if (!api.updateAutomationWebhook) return;
    setError(null);
    try {
      await api.updateAutomationWebhook(hook.id, { enabled });
      setHooks((prev) =>
        prev.map((item) =>
          item.id === hook.id
            ? { ...item, enabled, status: enabled ? "connected" : "paused" }
            : item,
        ),
      );
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const handleDelete = async () => {
    if (!deleteTarget || !api.deleteAutomationWebhook) return;
    setSaving(true);
    setError(null);
    try {
      await api.deleteAutomationWebhook(deleteTarget.id);
      setHooks((prev) => prev.filter((item) => item.id !== deleteTarget.id));
      setDeleteTarget(null);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      data-testid="automation-webhooks-manager"
      className="border-t border-[var(--border-hairline)]"
    >
      <SettingsRow
        className="border-t-0"
        title={t("settingsServerAutoWebhooksTitle")}
        description={t("settingsServerAutoWebhooksDesc")}
        control={
          <Button
            variant="ghost"
            size="xs"
            aria-expanded={open}
            data-testid="automation-webhooks-manage-toggle"
            onClick={() => setOpen((v) => !v)}
          >
            {open ? t("settingsServerWebhookDone") : t("settingsServerAutoWebhooksManage")}
          </Button>
        }
      />

      {open && (
        <div className="space-y-3 pb-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-caption text-[var(--text-tertiary)]">
              {hooks.length > 0
                ? tv("settingsServerAutoWebhooksCount", { count: hooks.length })
                : t("settingsServerAutoWebhooksEmpty")}
            </span>
            {api.createAutomationWebhook && (
              <Button
                variant="secondary"
                size="xs"
                onClick={() => {
                  setAddOpen((v) => !v);
                  setError(null);
                }}
              >
                <Plus size={12} />
                <span>{t("settingsServerAutoWebhooksAdd")}</span>
              </Button>
            )}
          </div>

          {createdSecret && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] p-2.5 space-y-1.5 text-caption">
              <div className="font-medium text-[var(--text-primary)]">
                {t("settingsServerAutoWebhooksCreatedSecretTitle")}
              </div>
              <div className="flex items-center justify-between gap-2">
                <code className="truncate font-mono text-[11px]">{createdSecret.callbackUrl}</code>
                <button
                  type="button"
                  onClick={() => copyText("new-url", createdSecret.callbackUrl)}
                  className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] shrink-0"
                >
                  {copiedId === "new-url" ? <Check size={11} /> : <Copy size={11} />}
                  <span>{copiedId === "new-url" ? t("routineEditorWebhookCopied") : t("routineEditorWebhookCopy")}</span>
                </button>
              </div>
              <div className="flex items-center justify-between gap-2">
                <code className="truncate font-mono text-[11px]">{createdSecret.secret}</code>
                <button
                  type="button"
                  onClick={() => copyText("new-sec", createdSecret.secret)}
                  className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] shrink-0"
                >
                  {copiedId === "new-sec" ? <Check size={11} /> : <Copy size={11} />}
                  <span>{copiedId === "new-sec" ? t("routineEditorWebhookCopied") : t("routineEditorWebhookCopy")}</span>
                </button>
              </div>
            </div>
          )}

          {addOpen && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 space-y-2">
              <div className="grid grid-cols-2 gap-2">
                <Select
                  variant="inspector"
                  value={formSource}
                  onValueChange={setFormSource}
                  options={WEBHOOK_SUBSCRIPTION_SOURCES}
                  aria-label={t("settingsServerAutoWebhooksSource")}
                />
                <Select
                  variant="inspector"
                  value={formRoutineId}
                  onValueChange={setFormRoutineId}
                  options={
                    routines.length > 0
                      ? routines.map((r) => ({
                          value: r.id,
                          label: r.botName ? `${r.name} · ${r.botName}` : r.name,
                        }))
                      : [{ value: "", label: t("inspectorRoutinesEmpty") }]
                  }
                  aria-label={t("settingsServerAutoWebhooksRoutine")}
                />
              </div>
              <input
                value={formName}
                onChange={(e) => setFormName(e.target.value)}
                placeholder={t("settingsServerAutoWebhooksName")}
                className="bs-settings-input w-full"
              />
              <input
                value={formSecret}
                onChange={(e) => setFormSecret(e.target.value)}
                placeholder={t("settingsServerAutoWebhooksSecret")}
                className="bs-settings-input w-full"
              />
              <input
                value={formConfigJson}
                onChange={(e) => setFormConfigJson(e.target.value)}
                placeholder={`${t("settingsServerAutoWebhooksConfig")} e.g. {"repository":"org/repo"}`}
                className="bs-settings-input w-full font-mono text-[12px]"
              />
              <div className="flex justify-end gap-2">
                <Button variant="ghost" size="xs" onClick={() => setAddOpen(false)}>
                  {t("cancel")}
                </Button>
                <Button
                  variant="primary"
                  size="xs"
                  loading={saving}
                  disabled={!formName.trim() || !formRoutineId}
                  onClick={() => void handleCreate()}
                >
                  {t("settingsSaveBtn")}
                </Button>
              </div>
            </div>
          )}

          {loadState === "loading" ? (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("settingsServerActivityLoading")}
            </p>
          ) : (
            <ul className="space-y-2">
              {hooks.map((hook) => {
                const matchedRoutine = routines.find((r) => r.id === hook.routineId);
                const ownerBotName = hook.botName || matchedRoutine?.botName || null;
                const ownerChannelName = hook.channelName || null;
                const routineName = hook.routineName || matchedRoutine?.name || null;
                const showDistinctRoutine =
                  Boolean(routineName) && routineName!.trim() !== hook.name.trim();
                const hasOwnerMeta =
                  Boolean(ownerBotName) || Boolean(ownerChannelName) || showDistinctRoutine;

                return (
                  <li
                    key={hook.id}
                    data-testid={`automation-webhook-item-${hook.id}`}
                    className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5 space-y-1.5"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                            {hook.name}
                          </span>
                          <StatusLabel tone={hook.enabled ? "success" : "neutral"}>
                            {formatWebhookSourceLabel(hook.sourceKind, locale)}
                          </StatusLabel>
                        </div>
                        {hasOwnerMeta && (
                          <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[11px] text-[var(--text-secondary)]">
                            {ownerBotName && (
                              <span
                                data-testid={`automation-webhook-bot-${hook.id}`}
                                title={tv("settingsServerAutoWebhooksBotOwner", {
                                  name: ownerBotName,
                                })}
                                className="inline-flex items-center gap-1 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--text-primary)] max-w-full"
                              >
                                <Bot
                                  size={11}
                                  className="shrink-0 text-[var(--text-tertiary)]"
                                  aria-hidden="true"
                                />
                                <span className="truncate">{ownerBotName}</span>
                              </span>
                            )}
                            {ownerChannelName && (
                              <span
                                title={tv("settingsServerAutoWebhooksChannelOwner", {
                                  name: ownerChannelName,
                                })}
                                className="inline-flex items-center gap-1 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[11px] text-[var(--text-secondary)] max-w-full"
                              >
                                <Users
                                  size={11}
                                  className="shrink-0 text-[var(--text-tertiary)]"
                                  aria-hidden="true"
                                />
                                <span className="truncate">{ownerChannelName}</span>
                              </span>
                            )}
                            {showDistinctRoutine && routineName && (
                              <span className="text-[11px] text-[var(--text-tertiary)] truncate">
                                {tv("settingsServerAutoWebhooksRoutineLabel", {
                                  name: routineName,
                                })}
                              </span>
                            )}
                          </div>
                        )}
                      </div>
                      <div className="flex items-center gap-2 shrink-0">
                        <Switch
                          ariaLabel={hook.name}
                          checked={hook.enabled}
                          onCheckedChange={(checked) => void handleToggle(hook, checked)}
                        />
                        <IconButton
                          label={t("routineEditorDelete")}
                          size="sm"
                          onClick={() => setDeleteTarget(hook)}
                        >
                          <Trash2 size={13} />
                        </IconButton>
                      </div>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <code className="truncate font-mono text-[11px] text-[var(--text-secondary)]">
                        {hook.callbackUrl}
                      </code>
                      <button
                        type="button"
                        onClick={() => copyText(hook.id, hook.callbackUrl)}
                        className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] shrink-0"
                      >
                        {copiedId === hook.id ? <Check size={11} /> : <Copy size={11} />}
                        <span>
                          {copiedId === hook.id
                            ? t("routineEditorWebhookCopied")
                            : t("routineEditorWebhookCopy")}
                        </span>
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          {error && <Banner tone="danger">{error}</Banner>}

          <Modal
            open={Boolean(deleteTarget)}
            onOpenChange={(next) => {
              if (!next && !saving) setDeleteTarget(null);
            }}
            title={t("routineEditorDelete")}
            description={t("settingsServerAutoWebhooksDeleteConfirm")}
            size="sm"
            closeLabel={t("close")}
            footer={
              <div className="flex justify-end gap-2">
                <Button variant="ghost" size="sm" onClick={() => setDeleteTarget(null)}>
                  {t("cancel")}
                </Button>
                <Button
                  variant="danger"
                  size="sm"
                  loading={saving}
                  onClick={() => void handleDelete()}
                >
                  {t("routineEditorDelete")}
                </Button>
              </div>
            }
          />
        </div>
      )}
    </div>
  );
}
