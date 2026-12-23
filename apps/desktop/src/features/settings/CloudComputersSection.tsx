import { LocalControl } from "../chat/DesktopJobCard";
import { useCallback, useContext, useEffect, useState, type FormEvent } from "react";
import { Monitor, MoreHorizontal, Plus, RefreshCw, SlidersHorizontal, Trash2 } from "lucide-react";
import {
  Badge,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  Input,
  Modal,
  Switch,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BrowserNetworkConfigView,
  CloudComputerTelemetryItem,
  ComputerNetworkPolicyView,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  SettingsWorkspaceSnapshot,
} from "../../lib/types";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

function ResourceBar({ label, percent }: { label: string; percent: number | null | undefined }) {
  const val =
    percent === null || percent === undefined || !Number.isFinite(percent)
      ? null
      : Math.round(Math.max(0, Math.min(100, percent)));
  return (
    <div className="min-w-0">
      <div className="flex items-baseline justify-between gap-1 text-[10.5px] tabular-nums">
        <span className="truncate text-[var(--text-secondary)]">{label}</span>
        <span className="font-medium text-[var(--text-primary)]">
          {val === null ? "—" : `${val}%`}
        </span>
      </div>
      <div className="mt-1 h-[3px] w-full overflow-hidden rounded-full bg-[var(--border-hairline)]">
        <div
          className="h-full rounded-full bg-[var(--accent)] transition-[width] duration-300"
          style={{ width: val === null ? "0%" : `${Math.max(val > 0 ? 6 : 0, val)}%` }}
        />
      </div>
    </div>
  );
}

export interface CloudComputersSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  settings: SettingsWorkspaceSnapshot | null;
}

export function CloudComputersSection({
  api,
  locale,
  isEnterprise,
  isHostedWeb,
  settings,
}: CloudComputersSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const control = useContext(LocalControl);
  const [savingControl, setSavingControl] = useState(false);
  const [controlError, setControlError] = useState("");
  const [computers, setComputers] = useState<ExecutionEnvironmentView[]>([]);
  const [telemetry, setTelemetry] = useState<Record<string, CloudComputerTelemetryItem>>({});
  const [testResults, setTestResults] = useState<Record<string, ExecutionEnvironmentTestResult>>({});
  const [testingId, setTestingId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  // Add / Edit Computer Modal
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [nameDraft, setNameDraft] = useState("");
  const [endpointDraft, setEndpointDraft] = useState("");
  const [tokenDraft, setTokenDraft] = useState("");
  const [profileDraft, setProfileDraft] = useState<"shared" | "isolated">("shared");
  const [isDefaultDraft, setIsDefaultDraft] = useState(false);
  const [notesDraft, setNotesDraft] = useState("");
  const [savingForm, setSavingForm] = useState(false);

  // Advanced Settings Modal (Browser Network + Firewall Policy + Box Display)
  const [advComputer, setAdvComputer] = useState<ExecutionEnvironmentView | null>(null);
  const [browserNet, setBrowserNet] = useState<BrowserNetworkConfigView | null>(null);
  const [netPolicy, setNetPolicy] = useState<ComputerNetworkPolicyView | null>(null);
  const [newRuleHost, setNewRuleHost] = useState("");
  const [newRulePort, setNewRulePort] = useState("8080");
  const [advSaving, setAdvSaving] = useState(false);

  const loadAll = useCallback(async () => {
    if (!api?.listExecutionEnvironments) return;
    setLoading(true);
    try {
      const [envRes, telRes] = await Promise.all([
        api.listExecutionEnvironments(),
        api.getExecutionEnvironmentsTelemetry?.().catch(() => ({ items: [] })) ??
          Promise.resolve({ items: [] }),
      ]);
      setComputers(envRes.computers);
      const map: Record<string, CloudComputerTelemetryItem> = {};
      for (const item of telRes.items) {
        map[item.computerId] = item;
      }
      setTelemetry(map);
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const openAddForm = () => {
    setEditingId(null);
    setNameDraft("");
    setEndpointDraft("");
    setTokenDraft("");
    setProfileDraft("shared");
    setIsDefaultDraft(computers.length === 0);
    setNotesDraft("");
    setFormOpen(true);
  };

  const openEditForm = (comp: ExecutionEnvironmentView) => {
    setEditingId(comp.id);
    setNameDraft(comp.name);
    setEndpointDraft(comp.endpointUrl ?? "");
    setTokenDraft("");
    setProfileDraft(comp.browserProfileMode);
    setIsDefaultDraft(comp.isDefault);
    setNotesDraft(comp.notes ?? "");
    setFormOpen(true);
  };

  const handleSaveForm = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !nameDraft.trim() || !endpointDraft.trim()) return;
    setSavingForm(true);
    try {
      if (editingId) {
        await api.updateExecutionEnvironment?.(editingId, {
          name: nameDraft.trim(),
          endpointUrl: endpointDraft.trim(),
          ...(tokenDraft.trim() ? { controlToken: tokenDraft.trim() } : {}),
          browserProfileMode: profileDraft,
          isDefault: isDefaultDraft,
          notes: notesDraft.trim() || undefined,
        });
      } else {
        await api.createExecutionEnvironment?.({
          name: nameDraft.trim(),
          endpointUrl: endpointDraft.trim(),
          controlToken: tokenDraft.trim() || undefined,
          browserProfileMode: profileDraft,
          isDefault: isDefaultDraft,
          notes: notesDraft.trim() || undefined,
        });
      }
      setFormOpen(false);
      await loadAll();
    } finally {
      setSavingForm(false);
    }
  };

  const openAdvanced = async (comp: ExecutionEnvironmentView) => {
    setAdvComputer(comp);
    if (!api) return;
    const [bn, pol] = await Promise.all([
      api.getBrowserNetworkSettings?.().catch(() => null) ?? Promise.resolve(null),
      api.getComputerNetworkPolicy?.(comp.id).catch(() => null) ?? Promise.resolve(null),
    ]);
    if (bn) setBrowserNet(bn);
    if (pol) setNetPolicy(pol);
  };

  const handleSaveNetPolicy = async (nextMode: string, nextRules = netPolicy?.rules ?? []) => {
    if (!api?.patchComputerNetworkPolicy || !advComputer || !netPolicy) return;
    setAdvSaving(true);
    try {
      const updated = await api.patchComputerNetworkPolicy({
        computerId: advComputer.id,
        mode: nextMode,
        rules: nextRules,
        expectedRevision: netPolicy.revision,
      });
      setNetPolicy(updated);
    } finally {
      setAdvSaving(false);
    }
  };

  return (
    <div data-testid="settings-computer-panel">
      <SettingsIntro>{t("settingsCloudIntro")}</SettingsIntro>

      {/* 1. Cloud Computers Monitor Grid */}
      <SectionLabel
        action={
          <div className="flex items-center gap-1.5">
            <Button
              variant="ghost"
              size="xs"
              loading={loading}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void loadAll()}
            >
              {t("settingsRefreshBtn")}
            </Button>
            {!isEnterprise ? (
              <Button
                variant="secondary"
                size="xs"
                leftIcon={<Plus strokeWidth={1.75} />}
                onClick={openAddForm}
              >
                {t("settingsCloudAddBtn")}
              </Button>
            ) : null}
          </div>
        }
      >
        {t("settingsCloudSectionList")}
      </SectionLabel>

      {computers.length === 0 ? (
        <SettingsGroup>
          <div className="py-6 text-center text-[12.5px] text-[var(--text-tertiary)]">
            {t("settingsCloudEmpty")}
          </div>
        </SettingsGroup>
      ) : (
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3">
          {computers.map((comp) => {
            const tel = telemetry[comp.id];
            const online = comp.status === "ready" && comp.lifecycleState === "ready";
            const osName =
              tel?.os?.name ??
              (typeof comp.capabilities?.osName === "string"
                ? comp.capabilities.osName
                : "Linux Desktop");
            const testRes = testResults[comp.id];
            return (
              <article
                key={comp.id}
                className="flex flex-col overflow-hidden rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]"
              >
                {/* Compact Monitor Bezel Stage */}
                <div className="flex flex-col items-center bg-[var(--bg-canvas)] px-3 pb-2.5 pt-3 border-b border-[var(--border-hairline)]">
                  <div className="w-full max-w-[180px] rounded-[8px] border-2 border-[var(--border-strong)] bg-[var(--bg-canvas-elevated)] p-2 shadow-xs">
                    <div className="flex items-center justify-between gap-1">
                      <Badge tone={online ? "success" : "danger"} size="sm" dot>
                        {online ? t("settingsCloudOnline") : t("settingsCloudOffline")}
                      </Badge>
                      {comp.isDefault ? (
                        <Badge tone="accent" size="sm">
                          {t("settingsCloudDefaultBadge")}
                        </Badge>
                      ) : null}
                    </div>
                    <div className="my-2.5 flex flex-col items-center gap-1 text-center">
                      <Monitor className="size-4 text-[var(--text-secondary)]" strokeWidth={1.75} />
                      <div className="w-full truncate text-[11.5px] font-semibold text-[var(--text-primary)]">
                        {osName}
                      </div>
                      <div className="text-[10.5px] text-[var(--text-tertiary)]">
                        {t("settingsCloudBoundBots").replace("{count}", String(comp.boundBotCount))}
                      </div>
                    </div>
                  </div>
                  <div className="h-1.5 w-5 bg-[var(--border-strong)]" aria-hidden="true" />
                  <div className="h-[3px] w-12 rounded-full bg-[var(--border-strong)]" aria-hidden="true" />
                </div>

                {/* Info & Actions */}
                <div className="flex flex-1 flex-col gap-2 p-3">
                  <div className="min-w-0">
                    <div className="truncate text-[13px] font-semibold text-[var(--text-primary)]">
                      {comp.name}
                    </div>
                    {!isEnterprise && comp.endpointUrl ? (
                      <div className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-tertiary)]">
                        {comp.endpointUrl}
                      </div>
                    ) : null}
                    {testRes ? (
                      <div
                        className={`mt-1 text-[11px] ${
                          testRes.healthy
                            ? "text-[var(--status-success-fg)]"
                            : "text-[var(--status-danger-fg)]"
                        }`}
                      >
                        {testRes.healthy
                          ? `${t("aiVerified")} (${testRes.latencyMs} ms)`
                          : testRes.error || t("onbTestFailed")}
                      </div>
                    ) : null}
                  </div>

                  <div className="mt-auto flex items-center gap-1.5">
                    <Button
                      variant="secondary"
                      size="xs"
                      className="flex-1"
                      leftIcon={<SlidersHorizontal strokeWidth={1.75} />}
                      onClick={() => void openAdvanced(comp)}
                    >
                      {t("settingsCloudAdvancedBtn")}
                    </Button>
                    {!isEnterprise ? (
                      <DropdownMenu>
                        <DropdownMenuTrigger asChild>
                          <Button variant="secondary" size="xs" aria-label={comp.name}>
                            <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
                          </Button>
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem
                            disabled={testingId === comp.id}
                            onSelect={() => {
                              if (!api?.testExecutionEnvironment) return;
                              setTestingId(comp.id);
                              void api
                                .testExecutionEnvironment(comp.id)
                                .then((res) =>
                                  setTestResults((prev) => ({ ...prev, [comp.id]: res })),
                                )
                                .finally(() => setTestingId(null));
                            }}
                          >
                            {t("settingsCloudTestConnBtn")}
                          </DropdownMenuItem>
                          <DropdownMenuItem onSelect={() => openEditForm(comp)}>
                            {t("settingsEditBtn")}
                          </DropdownMenuItem>
                          {!comp.isDefault ? (
                            <>
                              <DropdownMenuItem
                                onSelect={() => {
                                  void api
                                    ?.updateExecutionEnvironment?.(comp.id, { isDefault: true })
                                    .then(() => loadAll());
                                }}
                              >
                                {t("settingsCloudSetDefaultBtn")}
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                danger
                                onSelect={() => {
                                  void api?.deleteExecutionEnvironment?.(comp.id).then(() => loadAll());
                                }}
                              >
                                {t("settingsDeleteBtn")}
                              </DropdownMenuItem>
                            </>
                          ) : null}
                        </DropdownMenuContent>
                      </DropdownMenu>
                    ) : null}
                  </div>
                </div>

                {/* Live Resource Usage Footer */}
                <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
                  <div className="mb-1 flex items-center justify-between text-[10px] text-[var(--text-tertiary)]">
                    <span>{t("settingsCloudResourceUsage")}</span>
                    <span>{tel?.resources ? t("settingsCloudLiveTag") : t("settingsUnavailable")}</span>
                  </div>
                  <div className="grid grid-cols-3 gap-2">
                    <ResourceBar label="CPU" percent={tel?.resources?.cpuPercent} />
                    <ResourceBar label="RAM" percent={tel?.resources?.memoryPercent} />
                    <ResourceBar label="Disk" percent={tel?.resources?.diskPercent} />
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      )}

      {/* Enterprise Image Self-Upgrades — Unimplemented */}
      {isEnterprise ? (
        <SettingsGroup className="mt-4">
          <SettingsRow
            title={t("settingsCloudEnterpriseUpgradeTitle")}
            description={t("settingsCloudEnterpriseUpgradeDesc")}
            unimplemented
            unimplementedReasonKey="settingsUnimplementedBackendHint"
            locale={locale}
            control={
              <Button variant="secondary" size="xs" disabled>
                {t("settingsCheckBtn")}
              </Button>
            }
          />
        </SettingsGroup>
      ) : null}

      {/* Local desktop settings */}
      {!isHostedWeb ? (
        <>
          <SectionLabel>{t("settingsYourComputerSection")}</SectionLabel>
          <SettingsGroup>
            <SettingsRow
              stackControl
              anchor="computers"
              title={t("settingsYourComputerCurrentTitle")}
              description={t("settingsYourComputerCurrentDesc")}
              unimplemented
              unimplementedReasonKey="settingsUnimplementedSpec013Hint"
              locale={locale}
              control={
                <div className="flex items-center gap-2">
                  <input
                    disabled
                    value={settings?.localComputer?.deviceName ?? "Local Computer"}
                    className="bs-settings-input w-[180px]"
                  />
                  <Button variant="secondary" size="xs" disabled>
                    {t("settingsSaveBtn")}
                  </Button>
                </div>
              }
            />
          </SettingsGroup>

          {/* macOS Messages Integration — Unimplemented Spec 013 */}
          <SectionLabel>{t("settingsYourComputerMessagesSection")}</SectionLabel>
          <SettingsGroup>
            <SettingsRow
              title={t("settingsYourComputerMessagesToggle")}
              description={t("settingsYourComputerMessagesDesc")}
              unimplemented
              unimplementedReasonKey="settingsUnimplementedSpec013Hint"
              locale={locale}
              control={
                <Switch
                  checked={false}
                  disabled
                  ariaLabel={t("settingsYourComputerMessagesToggle")}
                  onCheckedChange={() => {}}
                />
              }
            />
            <SettingsRow
              title={t("settingsYourComputerMessagesPerms")}
              unimplemented
              unimplementedReasonKey="settingsUnimplementedSpec013Hint"
              locale={locale}
              control={
                <Button variant="secondary" size="xs" disabled>
                  {t("settingsManageBtn")}
                </Button>
              }
            />
            <SettingsRow
              title={t("settingsYourComputerMessagesAutoSend")}
              unimplemented
              unimplementedReasonKey="settingsUnimplementedSpec013Hint"
              locale={locale}
              control={
                <Switch
                  checked={false}
                  disabled
                  ariaLabel={t("settingsYourComputerMessagesAutoSend")}
                  onCheckedChange={() => {}}
                />
              }
            />
          </SettingsGroup>

          {!isEnterprise ? (
            <>
              <SectionLabel>{t("settingsYourComputerScreenSection")}</SectionLabel>
              <SettingsGroup>
                <SettingsRow
                  title={t("settingsYourComputerScreenToggle")}
                  description={t("settingsYourComputerScreenDesc")}
                  locale={locale}
                  control={
                    <Switch
                      checked={control.after != null}
                      disabled={!control.ready || !control.setEnabled || savingControl}
                      ariaLabel={t("settingsYourComputerScreenToggle")}
                      onCheckedChange={async (value) => {
                        setSavingControl(true);
                        setControlError("");
                        try {
                          await control.setEnabled?.(value);
                        } catch (err) {
                          setControlError((err as Error)?.message || String(err));
                        } finally {
                          setSavingControl(false);
                        }
                      }}
                    />
                  }
                />
                {controlError && <p role="alert">{controlError}</p>}
                <SettingsRow
                  title={t("settingsYourComputerScreenPerms")}
                  unimplemented
                  unimplementedReasonKey="settingsUnimplementedSpec013Hint"
                  locale={locale}
                  control={
                    <Button variant="secondary" size="xs" disabled>
                      {t("settingsManageBtn")}
                    </Button>
                  }
                />
              </SettingsGroup>
            </>
          ) : null}
        </>
      ) : null}

      {/* Add / Edit Cloud Computer Modal */}
      <Modal
        open={formOpen}
        onOpenChange={setFormOpen}
        title={editingId ? t("settingsCloudEditTitle") : t("settingsCloudAddTitle")}
        size="md"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setFormOpen(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={savingForm}
              disabled={!nameDraft.trim() || !endpointDraft.trim()}
              onClick={() => void handleSaveForm({ preventDefault() {} } as FormEvent)}
            >
              {t("settingsSaveBtn")}
            </Button>
          </>
        }
      >
        <form onSubmit={(e) => void handleSaveForm(e)} className="space-y-3">
          <Input
            label={t("settingsCloudNameLabel")}
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            required
          />
          <Input
            label={t("settingsCloudEndpointLabel")}
            placeholder="http://127.0.0.1:8790"
            value={endpointDraft}
            onChange={(e) => setEndpointDraft(e.target.value)}
            required
          />
          <Input
            label={t("settingsCloudTokenLabel")}
            type="password"
            value={tokenDraft}
            onChange={(e) => setTokenDraft(e.target.value)}
          />
          <div className="space-y-1">
            <label className="bs-field-label">{t("settingsCloudBrowserProfileLabel")}</label>
            <select
              value={profileDraft}
              onChange={(e) => setProfileDraft(e.target.value as "shared" | "isolated")}
              className="bs-settings-select w-full"
            >
              <option value="shared">{t("settingsCloudProfileShared")}</option>
              <option value="isolated">{t("settingsCloudProfileIsolated")}</option>
            </select>
          </div>
          <Input
            label={t("settingsCloudNotesLabel")}
            value={notesDraft}
            onChange={(e) => setNotesDraft(e.target.value)}
          />
          <div className="flex items-center justify-between pt-1">
            <span className="text-body-sm text-[var(--text-primary)]">
              {t("settingsCloudSetDefaultBtn")}
            </span>
            <Switch
              checked={isDefaultDraft}
              ariaLabel={t("settingsCloudSetDefaultBtn")}
              onCheckedChange={setIsDefaultDraft}
            />
          </div>
        </form>
      </Modal>

      {/* Cloud Computer Advanced Settings Dialog */}
      <Modal
        open={Boolean(advComputer)}
        onOpenChange={(open) => {
          if (!open) setAdvComputer(null);
        }}
        title={advComputer ? `${advComputer.name} · ${t("settingsCloudAdvTitle")}` : ""}
        size="lg"
      >
        <div className="space-y-5">
          {/* Browser Network Egress */}
          <div>
            <SectionLabel>{t("settingsCloudBrowserNetSection")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                title={t("settingsCloudBrowserNetModeTitle")}
                control={
                  <div className="flex items-center gap-2">
                    <select
                      aria-label={t("settingsCloudBrowserNetModeTitle")}
                      value={browserNet?.mode ?? "direct"}
                      onChange={(e) => {
                        if (!api?.patchBrowserNetworkSettings || !browserNet) return;
                        void api
                          .patchBrowserNetworkSettings({
                            mode: e.target.value,
                            expectedRevision: browserNet.revision,
                            computerId: advComputer?.id,
                          })
                          .then(setBrowserNet);
                      }}
                      className="bs-settings-select"
                    >
                      <option value="direct">Direct (Server)</option>
                      <option value="relay">Host Relay</option>
                      <option value="auto">Auto Failover</option>
                    </select>
                    <Button
                      variant="secondary"
                      size="xs"
                      onClick={() => {
                        void api?.retryBrowserNetwork?.().then(setBrowserNet);
                      }}
                    >
                      {t("settingsCloudBrowserNetRetryBtn")}
                    </Button>
                  </div>
                }
              />
              <SettingsRow
                title={t("settingsCloudBrowserNetOrderTitle")}
                description={
                  Array.isArray(browserNet?.sourceOrder) && browserNet.sourceOrder.length > 0
                    ? browserNet.sourceOrder.join(" → ")
                    : "server"
                }
              />
            </SettingsGroup>
          </div>

          {/* Private Network Firewall */}
          <div>
            <SectionLabel>{t("settingsCloudFirewallSection")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                title={t("settingsCloudFirewallTitle")}
                description={t("settingsCloudFirewallDesc")}
                control={
                  <select
                    aria-label={t("settingsCloudFirewallTitle")}
                    disabled={advSaving || !netPolicy}
                    value={netPolicy?.mode ?? "block_private"}
                    onChange={(e) => void handleSaveNetPolicy(e.target.value)}
                    className="bs-settings-select"
                  >
                    <option value="block_private">{t("settingsCloudFirewallBlock")}</option>
                    <option value="allow_private">{t("settingsCloudFirewallAllow")}</option>
                  </select>
                }
              />
              <div className="border-t border-[var(--border-hairline)] py-3 space-y-2">
                <div className="text-[12px] font-medium text-[var(--text-secondary)]">
                  {t("settingsCloudFirewallRulesTitle")}
                </div>
                {(netPolicy?.rules ?? []).map((rule, idx) => (
                  <div
                    key={`${rule.host}:${rule.port}-${idx}`}
                    className="flex items-center justify-between gap-2 text-[12px]"
                  >
                    <span className="font-mono text-[var(--text-primary)]">
                      {rule.host}:{rule.port}
                      {rule.note ? ` · ${rule.note}` : ""}
                    </span>
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={advSaving}
                      onClick={() => {
                        const nextRules = (netPolicy?.rules ?? []).filter((_, i) => i !== idx);
                        void handleSaveNetPolicy(netPolicy?.mode ?? "block_private", nextRules);
                      }}
                    >
                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                    </Button>
                  </div>
                ))}
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <input
                    value={newRuleHost}
                    onChange={(e) => setNewRuleHost(e.target.value)}
                    placeholder="10.0.0.10"
                    className="bs-settings-input flex-1 min-w-[140px]"
                  />
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    value={newRulePort}
                    onChange={(e) => setNewRulePort(e.target.value)}
                    className="bs-settings-input w-[84px]"
                  />
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={advSaving || !newRuleHost.trim()}
                    onClick={() => {
                      const port = Number(newRulePort) || 80;
                      const nextRules = [
                        ...(netPolicy?.rules ?? []),
                        { host: newRuleHost.trim(), port },
                      ];
                      setNewRuleHost("");
                      void handleSaveNetPolicy(netPolicy?.mode ?? "block_private", nextRules);
                    }}
                  >
                    {t("settingsCloudFirewallAddRuleBtn")}
                  </Button>
                </div>
              </div>
            </SettingsGroup>
          </div>

          {/* Box Display Resolution — Unimplemented public API */}
          <div>
            <SectionLabel>{t("settingsCloudBoxDisplayTitle")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                stackControl
                title={t("settingsCloudBoxDisplayTitle")}
                description={t("settingsCloudBoxDisplayDesc")}
                unimplemented
                unimplementedReasonKey="settingsUnimplementedBackendHint"
                locale={locale}
                control={
                  <div className="flex items-center gap-1.5">
                    <input disabled value="1280" className="bs-settings-input w-[72px] text-right" />
                    <span className="text-[var(--text-tertiary)]">×</span>
                    <input disabled value="800" className="bs-settings-input w-[72px] text-right" />
                    <Button variant="secondary" size="xs" disabled>
                      {t("settingsSaveBtn")}
                    </Button>
                  </div>
                }
              />
            </SettingsGroup>
          </div>
        </div>
      </Modal>
    </div>
  );
}
