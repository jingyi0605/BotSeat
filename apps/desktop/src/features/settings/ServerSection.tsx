import { useCallback, useEffect, useState } from "react";
import { Monitor, Smartphone, Trash2 } from "lucide-react";
import { Badge, Banner, Button, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { DesktopHostBridgeStatusView, HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  HostMachinePublicView,
  PluginWebhookBaseUrlView,
  SandboxMode,
  SettingsWorkspaceSnapshot,
  SystemActivityView,
  SystemVersionView,
} from "../../lib/types";
import { LocalDeployWizard } from "./LocalDeployWizard";
import { LocalServicesPanel } from "./LocalServicesPanel";
import { RemoteAccessSection } from "./RemoteAccessSection";
import type { SettingsTabId } from "./settingsNavigation";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";

const SPACE_NAME_STORAGE_KEY = "botseat:custom-space-name";

const SANDBOX_MODES: SandboxMode[] = [
  "none",
  "docker",
  "local-vm",
  "e2b",
  "daytona",
  "boat",
  "wuying",
];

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
}: ServerSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [deployOpen, setDeployOpen] = useState(initialPanel === "deploy");
  const [sysVersion, setSysVersion] = useState<SystemVersionView | null>(null);
  const [activity, setActivity] = useState<SystemActivityView | null>(null);

  // Space name (local preference)
  const [spaceName, setSpaceName] = useState(() => {
    try {
      return localStorage.getItem(SPACE_NAME_STORAGE_KEY) ?? "";
    } catch {
      return "";
    }
  });
  const [spaceNameSaved, setSpaceNameSaved] = useState(false);

  // Automation webhook public URL
  const [autoWebhook, setAutoWebhook] = useState<AutomationWebhookPublicUrlView | null>(null);
  const [autoWebhookDraft, setAutoWebhookDraft] = useState("");
  const [autoWebhookCheck, setAutoWebhookCheck] = useState<AutomationWebhookPublicUrlCheck | null>(null);
  const [autoWebhookBusy, setAutoWebhookBusy] = useState<"save" | "check" | null>(null);

  // Plugin webhook base URL
  const [pluginWebhook, setPluginWebhook] = useState<PluginWebhookBaseUrlView | null>(null);
  const [pluginWebhookDraft, setPluginWebhookDraft] = useState("");
  const [pluginWebhookBusy, setPluginWebhookBusy] = useState(false);

  // Enrolled devices & manual bridge address
  const [machines, setMachines] = useState<HostMachinePublicView[]>([]);
  const [machinesBusy, setMachinesBusy] = useState(false);
  const [localBridgeStatus, setLocalBridgeStatus] = useState<DesktopHostBridgeStatusView | null>(
    null,
  );
  const [manualBridgeDraft, setManualBridgeDraft] = useState("");
  const [manualBridgeBusy, setManualBridgeBusy] = useState(false);
  const [manualBridgeError, setManualBridgeError] = useState<string | null>(null);
  const [manualBridgeSaved, setManualBridgeSaved] = useState(false);

  const loadMachines = useCallback(async () => {
    if (!api?.listMachines) return;
    const list = await api.listMachines().catch(() => []);
    setMachines(list);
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
    let active = true;
    const loadAll = async () => {
      const [ver, act, autoWh, plugWh, mach] = await Promise.all([
        api.getSystemVersion?.().catch(() => null) ?? Promise.resolve(null),
        api.getSystemActivity?.().catch(() => null) ?? Promise.resolve(null),
        api.getAutomationWebhookPublicUrl?.().catch(() => null) ?? Promise.resolve(null),
        api.getPluginWebhookBaseUrl?.().catch(() => null) ?? Promise.resolve(null),
        api.listMachines?.().catch(() => []) ?? Promise.resolve([]),
      ]);
      if (!active) return;
      if (ver) setSysVersion(ver);
      if (act) setActivity(act);
      if (autoWh) {
        setAutoWebhook(autoWh);
        setAutoWebhookDraft(autoWh.publicUrl ?? "");
      }
      if (plugWh) {
        setPluginWebhook(plugWh);
        setPluginWebhookDraft(plugWh.baseUrl ?? "");
      }
      setMachines(mach);
    };
    void loadAll();
    return () => {
      active = false;
    };
  }, [api]);

  let serverHost = serverUrl || "Same-Origin";
  try {
    if (serverUrl) serverHost = new URL(serverUrl).host;
  } catch {
    // keep raw string
  }

  return (
    <div data-testid="settings-server-panel" className="space-y-5">
      {isEnterprise ? (
        <Banner tone="warning" heading={t("settingsServerEnterpriseHeading")}>
          {t("settingsServerEnterpriseNote")}
        </Banner>
      ) : null}

      {/* 1. Local Service Management & Local Deploy (Personal Desktop Only) */}
      {!isHostedWeb && !isEnterprise ? (
        <div className="space-y-3" data-settings-anchor="local-services">
          {deployOpen ? (
            <LocalDeployWizard
              locale={locale}
              bridge={bridge}
              onClose={() => setDeployOpen(false)}
            />
          ) : (
            <div className="flex flex-wrap items-center justify-end gap-2">
              {onSwitchServer ? (
                <Button variant="secondary" size="xs" onClick={onSwitchServer}>
                  {t("switchServer")}
                </Button>
              ) : null}
              <Button variant="secondary" size="xs" onClick={() => setDeployOpen(true)}>
                {t("settingsServerLocalDeployBtn")}
              </Button>
            </div>
          )}
          <LocalServicesPanel
            serverUrl={serverUrl}
            isEnterprise={isEnterprise}
            locale={locale}
            initialPanel={initialPanel}
            bridge={bridge}
          />
        </div>
      ) : null}

      {/* 2. Connected Server & Space Name */}
      <div>
        <SectionLabel>{t("settingsServerConnectedSection")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            title={`${t("settingsTabServer")} ${
              sysVersion?.releaseVersion || settings?.serverRuntime?.instanceVersion || ""
            }`}
            description={serverHost}
            control={
              <Button variant="secondary" size="xs" onClick={() => onNavigateTab("updates")}>
                {t("settingsServerViewUpdatesLink")}
              </Button>
            }
          />
          {!isEnterprise ? (
            <SettingsRow
              stackControl
              title={t("settingsServerSpaceNameTitle")}
              description={
                spaceNameSaved
                  ? `${t("settingsSavedFeedback")} · ${t("settingsServerSpaceNameDesc")}`
                  : t("settingsServerSpaceNameDesc")
              }
              control={
                <div className="flex items-center gap-2">
                  <input
                    aria-label={t("settingsServerSpaceNameTitle")}
                    value={spaceName}
                    maxLength={80}
                    onChange={(e) => {
                      setSpaceName(e.target.value);
                      setSpaceNameSaved(false);
                    }}
                    placeholder={t("personalSpace")}
                    className="bs-settings-input w-[180px]"
                  />
                  <Button
                    variant="secondary"
                    size="xs"
                    onClick={() => {
                      try {
                        localStorage.setItem(SPACE_NAME_STORAGE_KEY, spaceName.trim());
                      } catch {
                        // ignore
                      }
                      setSpaceNameSaved(true);
                    }}
                  >
                    {t("settingsSaveBtn")}
                  </Button>
                </div>
              }
            />
          ) : null}
          {!isEnterprise && settings?.serverRuntime ? (
            <SettingsRow
              stackControl
              title={t("settingsServerSandboxLabel")}
              control={
                <div className="flex flex-wrap gap-1.5">
                  {SANDBOX_MODES.map((mode) => (
                    <Button
                      key={mode}
                      size="xs"
                      variant={
                        settings.serverRuntime?.sandboxMode === mode ? "primary" : "secondary"
                      }
                      onClick={() => {
                        if (!api) return;
                        void api.updateServerRuntime({ sandboxMode: mode }).then(onSettingsChange);
                      }}
                    >
                      {mode === "none" ? t("settingsServerSandboxNone") : mode}
                    </Button>
                  ))}
                </div>
              }
            />
          ) : null}
        </SettingsGroup>
      </div>

      {/* 3. Live Server Activity */}
      <div>
        <SectionLabel>{t("settingsServerLiveActivitySection")}</SectionLabel>
        <SettingsGroup>
          <div className="grid grid-cols-3 gap-2 py-3 text-center tabular-nums">
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] py-2.5">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsServerActiveRunsLabel")}
              </div>
              <div className="mt-0.5 font-mono text-[16px] font-semibold text-[var(--text-primary)]">
                {activity?.activeRuns ?? 0}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] py-2.5">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsServerActiveRoundsLabel")}
              </div>
              <div className="mt-0.5 font-mono text-[16px] font-semibold text-[var(--text-primary)]">
                {activity?.activeRounds ?? 0}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] py-2.5">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsServerQueuedJobsLabel")}
              </div>
              <div className="mt-0.5 font-mono text-[16px] font-semibold text-[var(--text-primary)]">
                {activity?.queuedJobs ?? 0}
              </div>
            </div>
          </div>

          <SettingsRow
            title={t("settingsServerHostGaugesTitle")}
            unimplemented
            unimplementedReasonKey="settingsUnimplementedTelemetryHint"
            locale={locale}
            control={
              <span className="font-mono text-[12px] text-[var(--text-tertiary)]">
                CPU — · RAM — · Disk —
              </span>
            }
          />
        </SettingsGroup>
      </div>

      {/* 4. Automation Webhooks */}
      <div>
        <SectionLabel>{t("settingsServerAutomationWebhooksSection")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            stackControl
            title={t("settingsServerAutomationWebhookTitle")}
            description={
              autoWebhookCheck?.message || t("settingsServerAutomationWebhookDesc")
            }
            control={
              <div className="flex flex-wrap items-center gap-1.5">
                <input
                  aria-label={t("settingsServerAutomationWebhookTitle")}
                  type="url"
                  value={autoWebhookDraft}
                  onChange={(e) => {
                    setAutoWebhookDraft(e.target.value);
                    setAutoWebhookCheck(null);
                  }}
                  placeholder="https://hooks.example.com"
                  className="bs-settings-input w-[210px]"
                />
                <Button
                  variant="secondary"
                  size="xs"
                  loading={autoWebhookBusy === "check"}
                  disabled={!autoWebhookDraft.trim()}
                  onClick={() => {
                    if (!api?.checkAutomationWebhookPublicUrl) return;
                    setAutoWebhookBusy("check");
                    void api
                      .checkAutomationWebhookPublicUrl(autoWebhookDraft.trim())
                      .then(setAutoWebhookCheck)
                      .finally(() => setAutoWebhookBusy(null));
                  }}
                >
                  {t("settingsTestBtn")}
                </Button>
                <Button
                  variant="primary"
                  size="xs"
                  loading={autoWebhookBusy === "save"}
                  disabled={autoWebhookDraft.trim() === (autoWebhook?.publicUrl ?? "")}
                  onClick={() => {
                    if (!api?.putAutomationWebhookPublicUrl) return;
                    setAutoWebhookBusy("save");
                    void api
                      .putAutomationWebhookPublicUrl(autoWebhookDraft.trim())
                      .then((next) => {
                        setAutoWebhook(next);
                        setAutoWebhookDraft(next.publicUrl ?? "");
                      })
                      .finally(() => setAutoWebhookBusy(null));
                  }}
                >
                  {t("settingsSaveBtn")}
                </Button>
                {autoWebhook?.publicUrl ? (
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      if (!api?.putAutomationWebhookPublicUrl) return;
                      void api.putAutomationWebhookPublicUrl("").then((next) => {
                        setAutoWebhook(next);
                        setAutoWebhookDraft("");
                      });
                    }}
                  >
                    {t("settingsClearBtn")}
                  </Button>
                ) : null}
              </div>
            }
          />
        </SettingsGroup>
      </div>

      {/* 5. Plugin Webhooks */}
      <div>
        <SectionLabel>{t("settingsServerPluginWebhooksSection")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            stackControl
            anchor="plugin-webhook-base-url"
            title={t("settingsServerPluginWebhookTitle")}
            description={t("settingsServerPluginWebhookDesc")}
            control={
              <div className="flex flex-wrap items-center gap-1.5">
                <input
                  aria-label={t("settingsServerPluginWebhookTitle")}
                  type="url"
                  value={pluginWebhookDraft}
                  onChange={(e) => setPluginWebhookDraft(e.target.value)}
                  placeholder="https://hooks.example.com/botseat"
                  className="bs-settings-input w-[220px]"
                />
                <Button
                  variant="primary"
                  size="xs"
                  loading={pluginWebhookBusy}
                  disabled={pluginWebhookDraft.trim() === (pluginWebhook?.baseUrl ?? "")}
                  onClick={() => {
                    if (!api?.putPluginWebhookBaseUrl) return;
                    setPluginWebhookBusy(true);
                    void api
                      .putPluginWebhookBaseUrl(pluginWebhookDraft.trim() || null)
                      .then((next) => {
                        setPluginWebhook(next);
                        setPluginWebhookDraft(next.baseUrl ?? "");
                      })
                      .finally(() => setPluginWebhookBusy(false));
                  }}
                >
                  {t("settingsSaveBtn")}
                </Button>
              </div>
            }
          />
        </SettingsGroup>
      </div>

      {/* 6. Remote Access (Tailscale HTTPS) */}
      {!isHostedWeb && !isEnterprise ? (
        <RemoteAccessSection serverUrl={serverUrl} locale={locale} bridge={bridge} />
      ) : null}

      {/* 7. Manage Devices */}
      <div>
        <SectionLabel
          action={
            machines.some((m) => !m.connected) ? (
              <div className="flex items-center gap-1.5">
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={machinesBusy}
                  onClick={() => {
                    if (!api?.cleanupMachines) return;
                    setMachinesBusy(true);
                    void api
                      .cleanupMachines("duplicates")
                      .then(loadMachines)
                      .finally(() => setMachinesBusy(false));
                  }}
                >
                  {t("settingsServerDevicesRemoveDuplicates")}
                </Button>
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={machinesBusy}
                  onClick={() => {
                    if (!api?.cleanupMachines) return;
                    setMachinesBusy(true);
                    void api
                      .cleanupMachines("offline")
                      .then(loadMachines)
                      .finally(() => setMachinesBusy(false));
                  }}
                >
                  {t("settingsServerDevicesRemoveOffline")}
                </Button>
              </div>
            ) : null
          }
        >
          {t("settingsServerDevicesSection")}
        </SectionLabel>
        <SettingsGroup>
          {!isHostedWeb && localBridgeStatus && !localBridgeStatus.connected ? (
            <div role="status" className="py-2 text-[12px] text-[var(--text-secondary)]">
              {localBridgeStatus.error
                ? localBridgeStatus.error
                : localBridgeStatus.configured
                  ? locale === "zh-CN"
                    ? "正在连接本机宿主机桥接…"
                    : "Connecting this computer…"
                  : null}
            </div>
          ) : null}
          {machines.length === 0 ? (
            <div className="py-3 text-[12px] text-[var(--text-tertiary)]">
              {t("settingsServerDevicesEmpty")}
            </div>
          ) : (
            machines.map((m) => {
              const Icon = m.deviceKind === "mobile" ? Smartphone : Monitor;
              return (
                <SettingsRow
                  key={m.machineId}
                  title={
                    <span className="inline-flex items-center gap-2">
                      <Icon className="size-3.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
                      <span>{m.label}</span>
                      <Badge tone={m.connected && m.enabled ? "success" : "neutral"} size="sm" dot>
                        {m.connected && m.enabled
                          ? t("settingsCloudOnline")
                          : t("settingsCloudOffline")}
                      </Badge>
                    </span>
                  }
                  description={m.transport || m.bridgeUrl || m.deviceKind || "desktop"}
                  control={
                    <div className="flex items-center gap-1.5">
                      <Switch
                        checked={m.enabled}
                        disabled={machinesBusy}
                        ariaLabel={m.label}
                        onCheckedChange={(enabled) => {
                          if (!api?.patchMachine) return;
                          setMachinesBusy(true);
                          void api
                            .patchMachine(m.machineId, enabled)
                            .then(loadMachines)
                            .finally(() => setMachinesBusy(false));
                        }}
                      />
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={machinesBusy}
                        onClick={() => {
                          if (!api?.deleteMachine) return;
                          setMachinesBusy(true);
                          void api
                            .deleteMachine(m.machineId)
                            .then(loadMachines)
                            .finally(() => setMachinesBusy(false));
                        }}
                      >
                        <Trash2 className="size-3.5" strokeWidth={1.75} />
                      </Button>
                    </div>
                  }
                />
              );
            })
          )}
        </SettingsGroup>
      </div>

      {/* 8. Advanced (Manual Bridge URL & Box Display) */}
      <div>
        <SectionLabel>{t("settingsServerAdvancedSection")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            stackControl
            title={t("settingsServerManualBridgeTitle")}
            description={
              manualBridgeError
                ? manualBridgeError
                : manualBridgeSaved
                  ? `${t("settingsSavedFeedback")} · ${t("settingsServerManualBridgeDesc")}`
                  : t("settingsServerManualBridgeDesc")
            }
            locale={locale}
            control={
              <form
                className="flex items-center gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  const trimmed = manualBridgeDraft.trim();
                  if (!trimmed || !api?.registerManualMachine || manualBridgeBusy) return;
                  setManualBridgeBusy(true);
                  setManualBridgeError(null);
                  setManualBridgeSaved(false);
                  void api
                    .registerManualMachine(trimmed)
                    .then(() => {
                      setManualBridgeDraft("");
                      setManualBridgeSaved(true);
                      return loadMachines();
                    })
                    .catch((err) => {
                      setManualBridgeError((err as Error)?.message || String(err));
                    })
                    .finally(() => setManualBridgeBusy(false));
                }}
              >
                <input
                  aria-label={t("settingsServerManualBridgeTitle")}
                  type="url"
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
                  disabled={!manualBridgeDraft.trim() || !api?.registerManualMachine}
                >
                  {t("settingsSaveBtn")}
                </Button>
              </form>
            }
          />
          <SettingsRow
            stackControl
            title={t("settingsCloudBoxDisplayTitle")}
            description={t("settingsCloudBoxDisplayDesc")}
            unimplemented
            unimplementedReasonKey="settingsUnimplementedBackendHint"
            locale={locale}
            control={
              <div className="flex items-center gap-1.5">
                <input disabled value="1280" className="bs-settings-input w-[68px] text-right" />
                <span className="text-[var(--text-tertiary)]">×</span>
                <input disabled value="800" className="bs-settings-input w-[68px] text-right" />
                <Button variant="secondary" size="xs" disabled>
                  {t("settingsSaveBtn")}
                </Button>
              </div>
            }
          />
        </SettingsGroup>
      </div>
    </div>
  );
}
