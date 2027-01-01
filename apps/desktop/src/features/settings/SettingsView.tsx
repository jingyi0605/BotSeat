import { useEffect, useMemo, useRef, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { IconButton, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  hostBridge,
  type HostBridge,
  type ScreenBotShortcutStatusView,
} from "../../lib/host-bridge";
import type { KeyboardShortcutsView } from "../../lib/shortcuts";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../../lib/theme";
import type {
  BotSummary,
  PluginCenterSnapshot,
  SettingsWorkspaceSnapshot,
} from "../../lib/types";
import { CloudComputersSection } from "./CloudComputersSection";
import { GeneralSection } from "./GeneralSection";
import { GoalsSection } from "./GoalsSection";
import { KeyboardSection } from "./KeyboardSection";
import { EnterpriseUsageSection, ModelSection } from "./ModelSection";
import { ToolManagementSection } from "./ProvidersAndToolsSection";
import { ServerSection } from "./ServerSection";
import { StorageSection } from "./StorageSection";
import {
  getVisibleSettingsNavItems,
  type SettingsTabId,
} from "./settingsNavigation";
import { SettingsHeading } from "./SettingsUi";
import { UpdatesSection } from "./UpdatesSection";
import { VoiceSection } from "./VoiceSection";

export { getVisibleSettingsTabs, type SettingsTabId } from "./settingsNavigation";

export interface SettingsViewProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  enterprisePaused: boolean;
  serverUrl: string;
  enterpriseName?: string | null;
  policyState?: string;
  accountName?: string;
  accountDetail?: string;
  bots?: BotSummary[];
  initialTab?: SettingsTabId | null;
  initialPanel?: string | null;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
  onShortcutsChanged?: (shortcuts: KeyboardShortcutsView) => void;
  onRecordingChange?: (recording: boolean) => void;
  onSignOut?: () => void;
  onSwitchServer?: () => void;
  /** Optional close button handler when rendered inside a floating modal. */
  onClose?: () => void;
}

export interface SettingsModalProps extends Omit<SettingsViewProps, "onClose"> {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

/**
 * Core two-column Settings layout (left navigation rail + right scrollable section body).
 * Used directly by `SettingsModal` and also mountable inline in component tests.
 */
export function SettingsView({
  api,
  bridge = hostBridge,
  locale,
  appearance,
  accent,
  glassDisabled,
  glassBackend,
  isEnterprise,
  isHostedWeb,
  enterprisePaused,
  serverUrl,
  enterpriseName,
  policyState,
  accountName,
  accountDetail,
  bots = [],
  initialTab = null,
  initialPanel = null,
  onChangeLocale,
  onChangeAppearance,
  onChangeAccent,
  onToggleGlassDisabled,
  onShortcutsChanged,
  onRecordingChange,
  onSignOut,
  onSwitchServer,
  onClose,
}: SettingsViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const navItems = useMemo(
    () => getVisibleSettingsNavItems({ isEnterprise, isHostedWeb }),
    [isEnterprise, isHostedWeb],
  );
  const visibleTabIds = useMemo(() => navItems.map((i) => i.id), [navItems]);

  const [activeTab, setActiveTab] = useState<SettingsTabId>(
    initialTab && visibleTabIds.includes(initialTab) ? initialTab : "general",
  );
  const [settings, setSettings] = useState<SettingsWorkspaceSnapshot | null>(null);
  const [pluginTools, setPluginTools] = useState<PluginCenterSnapshot | null>(null);
  const [shortcuts, setShortcuts] = useState<KeyboardShortcutsView | null>(null);
  const [screenbotStatus, setScreenbotStatus] = useState<ScreenBotShortcutStatusView | null>(null);
  const [loading, setLoading] = useState(false);

  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (initialTab && visibleTabIds.includes(initialTab)) {
      setActiveTab(initialTab);
    }
  }, [initialTab, visibleTabIds]);

  useEffect(() => {
    if (!visibleTabIds.includes(activeTab)) {
      setActiveTab("general");
    }
  }, [activeTab, visibleTabIds]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    const loadAll = async () => {
      try {
        const [ws, plugins, sc, sbStatus] = await Promise.all([
          api ? api.getSettingsWorkspace().catch(() => null) : Promise.resolve(null),
          api ? api.getPluginCenter().catch(() => null) : Promise.resolve(null),
          !isHostedWeb ? bridge.getShortcuts().catch(() => null) : Promise.resolve(null),
          !isHostedWeb
            ? (bridge.getScreenBotShortcutStatus?.().catch(() => null) ?? Promise.resolve(null))
            : Promise.resolve(null),
        ]);
        if (!cancelled) {
          if (ws) setSettings(ws);
          if (plugins) setPluginTools(plugins);
          if (sc) setShortcuts(sc);
          if (sbStatus) setScreenbotStatus(sbStatus);
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    };
    void loadAll();
    return () => {
      cancelled = true;
    };
  }, [api, bridge, isHostedWeb]);

  const selectTab = (next: SettingsTabId) => {
    if (!visibleTabIds.includes(next)) return;
    setActiveTab(next);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  };

  const activeNavItem = navItems.find((i) => i.id === activeTab) ?? navItems[0];
  const resolvedAccountName =
    accountName ||
    (isEnterprise ? enterpriseName || t("enterpriseSpace") : t("personalSpace"));
  const resolvedAccountDetail =
    accountDetail || (isEnterprise ? t("enterpriseSpace") : t("personalSpace"));

  return (
    <>
      {/* Left Navigation Rail */}
      <aside className="bs-settings-rail">
        <div className="mb-3 hidden sm:flex items-center justify-between gap-2 px-2 pt-0.5">
          <span className="font-[var(--bs-font-display)] text-[13px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]">
            {t("navSettings")}
          </span>
          <span
            className="bs-settings-space-tag"
            data-space={isEnterprise ? "enterprise" : "personal"}
            data-testid="settings-space-tag"
          >
            <span aria-hidden="true" className="bs-settings-space-tag-dot" />
            {isEnterprise ? t("enterpriseSpace") : t("personalSpace")}
          </span>
        </div>

        <nav aria-label={t("navSettings")} className="flex sm:flex-col gap-0.5">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                aria-current={active ? "page" : undefined}
                data-testid={`settings-tab-${item.id}`}
                onClick={() => selectTab(item.id)}
                className="bs-settings-nav-item"
              >
                <Icon className="size-[15px] shrink-0" strokeWidth={1.75} />
                <span className="truncate">{t(item.labelKey)}</span>
              </button>
            );
          })}
        </nav>
      </aside>

      {/* Right Scrollable Content Pane */}
      <section className="bs-settings-body" data-tab={activeTab}>
        {onClose ? (
          <IconButton
            label={t("close")}
            size="sm"
            pill
            onClick={onClose}
            className="absolute right-3 top-3 z-10"
          >
            <X strokeWidth={1.75} />
          </IconButton>
        ) : null}

        <div ref={scrollRef} className="bs-settings-scroll">
          {loading && !settings ? (
            <div className="flex h-48 items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
              <Spinner size={16} />
              <span>{t("loading")}</span>
            </div>
          ) : (
            <div key={activeTab} className="bs-settings-view-enter mx-auto max-w-[660px]">
              {activeNavItem ? (
                <SettingsHeading>{t(activeNavItem.labelKey)}</SettingsHeading>
              ) : null}

              {activeTab === "general" ? (
                <GeneralSection
                  api={api}
                  bridge={bridge}
                  locale={locale}
                  appearance={appearance}
                  accent={accent}
                  glassDisabled={glassDisabled}
                  glassBackend={glassBackend}
                  isEnterprise={isEnterprise}
                  isHostedWeb={isHostedWeb}
                  serverUrl={serverUrl}
                  accountName={resolvedAccountName}
                  accountDetail={resolvedAccountDetail}
                  enterpriseName={enterpriseName}
                  policyState={policyState}
                  settings={settings}
                  onSettingsChange={setSettings}
                  onChangeLocale={onChangeLocale}
                  onChangeAppearance={onChangeAppearance}
                  onChangeAccent={onChangeAccent}
                  onToggleGlassDisabled={onToggleGlassDisabled}
                  onNavigateTab={selectTab}
                  onSignOut={onSignOut}
                />
              ) : null}

              {activeTab === "keyboard" && !isHostedWeb ? (
                <KeyboardSection
                  bridge={bridge}
                  locale={locale}
                  shortcuts={shortcuts}
                  screenbotStatus={screenbotStatus}
                  onShortcutsUpdate={(next) => {
                    setShortcuts(next);
                    onShortcutsChanged?.(next);
                  }}
                  onScreenbotStatusUpdate={setScreenbotStatus}
                  onRecordingChange={onRecordingChange}
                />
              ) : null}

              {activeTab === "model" && !isEnterprise ? (
                <ModelSection
                  api={api}
                  locale={locale}
                  settings={settings}
                  onSettingsChange={setSettings}
                />
              ) : null}

              {activeTab === "usage" && isEnterprise ? (
                <EnterpriseUsageSection
                  api={api}
                  locale={locale}
                  settings={settings}
                  policyState={policyState}
                />
              ) : null}

              {activeTab === "voice" ? (
                <VoiceSection api={api} bridge={bridge} locale={locale} isEnterprise={isEnterprise} />
              ) : null}

              {activeTab === "cloud-computers" && !isEnterprise ? (
                <CloudComputersSection
                  api={api}
                  locale={locale}
                  isEnterprise={isEnterprise}
                  isHostedWeb={isHostedWeb}
                  settings={settings}
                />
              ) : null}

              {activeTab === "goals" ? (
                <GoalsSection
                  api={api}
                  locale={locale}
                  isEnterprise={isEnterprise}
                  bots={bots}
                />
              ) : null}

              {activeTab === "server" && !isEnterprise ? (
                <ServerSection
                  api={api}
                  bridge={bridge}
                  locale={locale}
                  isEnterprise={isEnterprise}
                  isHostedWeb={isHostedWeb}
                  serverUrl={serverUrl}
                  initialPanel={initialPanel}
                  settings={settings}
                  onSettingsChange={setSettings}
                  onNavigateTab={selectTab}
                  onSwitchServer={onSwitchServer}
                  onSignOut={onSignOut}
                />
              ) : null}

              {activeTab === "storage" ? (
                <StorageSection
                  api={api}
                  bridge={bridge}
                  locale={locale}
                  isEnterprise={isEnterprise}
                  isHostedWeb={isHostedWeb}
                  serverUrl={serverUrl}
                />
              ) : null}

              {activeTab === "tools" && !isEnterprise ? (
                <ToolManagementSection
                  api={api}
                  locale={locale}
                  isEnterprise={isEnterprise}
                  enterprisePaused={enterprisePaused}
                  pluginTools={pluginTools}
                  onPluginToolsChange={setPluginTools}
                  initialSubTab={
                    initialPanel === "providers" || initialPanel === "permissions"
                      ? initialPanel
                      : null
                  }
                />
              ) : null}

              {activeTab === "updates" ? (
                <UpdatesSection
                  api={api}
                  locale={locale}
                  isHostedWeb={isHostedWeb}
                  isEnterprise={isEnterprise}
                  serverUrl={serverUrl}
                  serverInstanceVersion={settings?.serverRuntime?.instanceVersion}
                  bridge={bridge}
                />
              ) : null}
            </div>
          )}
        </div>
      </section>
    </>
  );
}

/**
 * Floating Settings Modal dialog.
 * Opens over the active workspace without replacing the current conversation or view.
 */
export function SettingsModal({ open, onOpenChange, ...viewProps }: SettingsModalProps) {
  const t = (key: AppMessageKey) => translate(viewProps.locale, key);

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay" />
        <DialogPrimitive.Content
          data-testid="settings-floating-modal"
          className="bs-settings-modal"
        >
          <DialogPrimitive.Title className="sr-only">{t("navSettings")}</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">
            {t("settingsModalSubtitle")}
          </DialogPrimitive.Description>
          <SettingsView {...viewProps} onClose={() => onOpenChange(false)} />
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
