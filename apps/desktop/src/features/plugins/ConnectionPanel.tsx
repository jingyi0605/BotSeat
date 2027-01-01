import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  Trash2,
  Unplug,
  X,
  Zap,
} from "lucide-react";
import { Badge, Banner, Button, IconButton, type BadgeTone } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  ConfigureConnectionRequest,
  PluginConnection,
  PluginConnectionState,
  PluginItem,
  PluginSetupField,
  StorageCapabilities,
} from "../../lib/types";
import { AuthBlock } from "./AuthBlock";
import { DeviceLinkBlock } from "./DeviceLinkBlock";
import { MessagingBlock } from "./MessagingBlock";
import { NotificationBlock } from "./NotificationBlock";
import { PluginToastContext, usePluginToast } from "./PluginToast";
import { SetupForm, areRequiredFieldsConfigured } from "./SetupForm";
import { SlackConnectBlock } from "./SlackConnectBlock";
import { StorageAccessBlock } from "./StorageAccessBlock";
import { localizeAccountLabel, localizeSetupInstructions } from "./setupLocale";
import { useConnections } from "./useConnections";

const BUILTIN_MESSAGING_PLUGIN_KEYS = new Set([
  "wechat",
  "feishu",
  "feishu-bot",
  "dingtalk",
  "dingtalk-bot",
  "whatsapp",
]);

const FALLBACK_STORAGE_CAPABILITIES: StorageCapabilities = {
  list: true,
  read: true,
  write: false,
  mkdir: false,
  move: false,
  delete: false,
  search: false,
  thumbnails: false,
  multiRoot: false,
  scopedDirectoryGrant: true,
  exportableDocs: false,
};

export interface ConnectionPanelProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  authScope?: string;
  plugin: PluginItem;
  bots?: BotSummary[];
  locale: Locale;
  disabled?: boolean;
  focusSetup?: boolean;
  /** Controlled active instance ID (null = list view; string = detail view). Omit for uncontrolled mode. */
  selectedConnectionId?: string | null;
  onSelectConnection?: (connectionId: string | null) => void;
  /** Hide the inline back button when the parent modal topbar already renders navigation back to the plugin page. */
  hideInlineBack?: boolean;
  onChanged?: () => void;
  /** Called whenever live connections finish loading or update so parent plugin badges stay consistent. */
  onConnectionsSync?: (pluginId: string, connections: PluginConnection[]) => void;
}

function statusBadge(
  status: PluginConnectionState,
  locale: Locale,
): { tone: BadgeTone; label: string } {
  const t = (key: AppMessageKey) => translate(locale, key);
  switch (status) {
    case "ready":
      return { tone: "success", label: t("pcStatusReady") };
    case "needs_auth":
      return { tone: "warning", label: t("pcStatusNeedsAuth") };
    case "error":
      return { tone: "danger", label: t("pcStatusError") };
    case "revoked":
      return { tone: "danger", label: t("pcStatusRevoked") };
    case "disconnected":
    default:
      return { tone: "neutral", label: t("pcStatusDisconnected") };
  }
}

/** Pick up to two non-secret configured values as a concise summary subtitle on the instance list row. */
function summarizeConnectionValues(
  conn: PluginConnection,
  setupFields: PluginSetupField[],
): string | null {
  const secretKeys = new Set(setupFields.filter((f) => f.secret).map((f) => f.name));
  const orderedKeys = [
    ...setupFields.filter((f) => !f.secret).map((f) => f.name),
    ...Object.keys(conn.values).filter((k) => !secretKeys.has(k)),
  ];
  const seen = new Set<string>();
  const parts: string[] = [];
  for (const key of orderedKeys) {
    if (seen.has(key)) continue;
    seen.add(key);
    const val = conn.values[key];
    if (typeof val === "string" && val.trim()) {
      parts.push(val.trim());
      if (parts.length >= 2) break;
    }
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

/**
 * Two-level plugin connection management panel embedded inside `PluginDetailPanel`:
 * - Level 1 (plugin overview): displays ONLY concise account/instance records + add/delete controls.
 * - Level 2 (instance detail): displays full lifecycle controls, rename, manifest setup form,
 *   device pairing, OAuth/manual auth, outbound notifications, and storage bot permissions.
 */
export function ConnectionPanel({
  api,
  bridge,
  authScope = "personal",
  plugin,
  bots = [],
  locale,
  disabled = false,
  focusSetup = false,
  selectedConnectionId,
  onSelectConnection,
  hideInlineBack = false,
  onChanged,
  onConnectionsSync,
}: ConnectionPanelProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const readonly =
    Boolean(plugin.enterpriseLocked) || Boolean(plugin.revokedByPolicy) || disabled;
  // Spec 014 (R1 #1): When a plugin is revoked or Hub is paused/unavailable, block new connections
  // and edits (`readonly = true`) while ALWAYS permitting cleanup (disconnect / delete account).
  const allowCleanup =
    !plugin.enterpriseLocked &&
    (Boolean(plugin.revokedByPolicy) || plugin.canUninstall === true);
  const canDeleteAccount = (!readonly || allowCleanup) && Boolean(api?.deletePluginConnectionAccount);

  const {
    manifest,
    primaryConnector,
    setupFields,
    setupInstructions: baseSetupInstructions,
    isZeroConfig,
    isSkillsOnly,
    connections,
    syncedPluginKey,
    loading,
    error,
    busyById,
    deviceLinkNotices,
    clearDeviceLinkNotice,
    refresh,
    run,
    mergeConnection,
    removeConnection,
  } = useConnections({
    api,
    pluginKey: plugin.id,
    active: plugin.installed,
    onChanged,
  });
  const setupInstructions = localizeSetupInstructions(
    baseSetupInstructions,
    primaryConnector?.setupInstructionsI18n,
    locale,
  );

  const onConnectionsSyncRef = useRef(onConnectionsSync);
  onConnectionsSyncRef.current = onConnectionsSync;
  useEffect(() => {
    if (!plugin.installed || loading || error || syncedPluginKey !== plugin.id) return;
    onConnectionsSyncRef.current?.(plugin.id, connections);
  }, [plugin.installed, plugin.id, loading, error, syncedPluginKey, connections]);

  const sectionRef = useRef<HTMLElement | null>(null);
  const [internalSelectedId, setInternalSelectedId] = useState<string | null>(null);
  const isControlled = selectedConnectionId !== undefined;
  const activeConnectionId = isControlled ? selectedConnectionId : internalSelectedId;
  const setActiveConnectionId = useCallback(
    (nextId: string | null) => {
      if (!isControlled) {
        setInternalSelectedId(nextId);
      }
      onSelectConnection?.(nextId);
    },
    [isControlled, onSelectConnection],
  );

  const { showToast, dismissToast, toastPortal, contextValue } = usePluginToast(locale);
  const [confirmDisconnectId, setConfirmDisconnectId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [addingAccount, setAddingAccount] = useState(false);
  const [newAccountLabel, setNewAccountLabel] = useState("");
  const [accountActionBusy, setAccountActionBusy] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");

  useEffect(() => {
    setConfirmDisconnectId(null);
    setConfirmDeleteId(null);
    setAddingAccount(false);
    setNewAccountLabel("");
    setRenamingId(null);
    setRenameDraft("");
    if (!isControlled) {
      setInternalSelectedId(null);
    }
  }, [plugin.id, isControlled]);

  // If the currently viewed instance no longer exists (e.g. deleted), return to the list view
  const activeConnection = activeConnectionId
    ? connections.find((c) => c.id === activeConnectionId) ?? null
    : null;

  useEffect(() => {
    if (!loading && activeConnectionId && !activeConnection) {
      setActiveConnectionId(null);
    }
  }, [loading, activeConnectionId, activeConnection, setActiveConnectionId]);

  // Auto-scroll connection section into view on list page when opened from "Needs attention" / post-install
  useEffect(() => {
    if (focusSetup && !loading && !activeConnectionId && sectionRef.current) {
      sectionRef.current.scrollIntoView?.({ behavior: "smooth", block: "start" });
    }
  }, [focusSetup, loading, activeConnectionId]);

  useEffect(() => {
    if (!confirmDisconnectId) return;
    const timer = window.setTimeout(() => setConfirmDisconnectId(null), 4000);
    return () => window.clearTimeout(timer);
  }, [confirmDisconnectId]);

  useEffect(() => {
    if (!confirmDeleteId) return;
    const timer = window.setTimeout(() => setConfirmDeleteId(null), 4000);
    return () => window.clearTimeout(timer);
  }, [confirmDeleteId]);

  const handleSave = (connId: string) => async (req: ConfigureConnectionRequest) => {
    if (!api?.savePluginConnectionConfiguration) return;
    await run(connId, async () => {
      const saved = await api.savePluginConnectionConfiguration!(connId, req);
      const existing = connections.find((c) => c.id === connId);
      mergeConnection(
        {
          id: connId,
          pluginKey: saved.pluginKey || plugin.id,
          accountLabel: saved.accountLabel || existing?.accountLabel || plugin.name,
          status: saved.status,
          lastError: null,
          values: saved.values,
          secretsConfigured: saved.secretsConfigured,
          deviceLink: existing?.deviceLink ?? null,
          instructions: saved.instructions ?? null,
        },
        { replaceConfig: true },
      );
      onChanged?.();
    });
  };

  const handleConnect = (conn: PluginConnection, useRestart = false) => {
    const fn = useRestart
      ? api?.restartPluginConnection ?? api?.connectPluginConnection
      : api?.connectPluginConnection;
    if (!fn) return;
    void run(conn.id, async () => {
      dismissToast();
      try {
        const updated = await fn.call(api, conn.id);
        mergeConnection(updated);
        if (updated.status === "ready") {
          showToast("success", t("pcConnConnected"));
        } else if (updated.lastError) {
          showToast("danger", updated.lastError);
        }
        onChanged?.();
      } catch (err) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  const handleDisconnect = (conn: PluginConnection) => {
    if (!api?.disconnectPluginConnection) return;
    if (confirmDisconnectId !== conn.id) {
      setConfirmDisconnectId(conn.id);
      return;
    }
    setConfirmDisconnectId(null);
    void run(conn.id, async () => {
      try {
        const updated = await api.disconnectPluginConnection!(conn.id);
        mergeConnection(updated);
        showToast("info", t("pcConnDisconnected"));
        onChanged?.();
      } catch (err) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  const handleTest = (conn: PluginConnection) => {
    if (!api?.testPluginConnection) return;
    void run(conn.id, async () => {
      try {
        const res = await api.testPluginConnection!(conn.id);
        if (res.connection) {
          mergeConnection(res.connection);
          onChanged?.();
        }
        if (res.ok) {
          showToast("success", res.message || t("pcConnTestOk"));
        } else {
          showToast("danger", res.message || t("pcConnTestFailed"));
        }
      } catch (err) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  const handleRenameSubmit = (conn: PluginConnection) => {
    if (!api?.renamePluginConnectionAccount || readonly) return;
    const trimmed = renameDraft.trim();
    if (!trimmed || trimmed === conn.accountLabel) {
      setRenamingId(null);
      return;
    }
    void run(conn.id, async () => {
      try {
        const updated = await api.renamePluginConnectionAccount!(conn.id, trimmed);
        mergeConnection(updated);
        setRenamingId(null);
        showToast("success", t("pcConnAccountRenamed"));
        onChanged?.();
      } catch (err) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  const handleAddAccount = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || readonly || accountActionBusy) return;
    const label = newAccountLabel.trim() || `${plugin.name} #${connections.length + 1}`;
    setAccountActionBusy(true);
    dismissToast();
    try {
      if (connections.length > 0 && api.createPluginConnectionAccount) {
        const created = await api.createPluginConnectionAccount(connections[0].id, label);
        mergeConnection(created);
      } else {
        // All accounts were previously deleted; re-install idempotently recreates default connection
        await api.togglePluginInstall(plugin.id, true);
        await refresh();
        if (api.getPluginManagement && api.renamePluginConnectionAccount) {
          const mgmt = await api.getPluginManagement();
          const recreated = mgmt.connections.find((c) => c.pluginKey === plugin.id);
          if (recreated) {
            const renamed = await api.renamePluginConnectionAccount(recreated.id, label);
            mergeConnection(renamed);
          }
        }
      }
      setNewAccountLabel("");
      setAddingAccount(false);
      onChanged?.();
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setAccountActionBusy(false);
    }
  };

  const handleDeleteAccount = (conn: PluginConnection) => {
    if (!api?.deletePluginConnectionAccount || !canDeleteAccount) return;
    if (confirmDeleteId !== conn.id) {
      setConfirmDeleteId(conn.id);
      return;
    }
    setConfirmDeleteId(null);
    void run(conn.id, async () => {
      try {
        await api.deletePluginConnectionAccount!(conn.id);
        removeConnection(conn.id);
        if (activeConnectionId === conn.id) {
          setActiveConnectionId(null);
        }
        onChanged?.();
      } catch (err) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  if (!plugin.installed) {
    return null;
  }

  const supportsMultiAccount =
    !readonly &&
    ((manifest?.connectors.length ?? 0) > 0 || connections.length > 0) &&
    Boolean(api?.createPluginConnectionAccount);

  // =========================================================================
  // LEVEL 2: Instance Detail Page
  // =========================================================================
  if (activeConnection) {
    const conn = activeConnection;
    const index = Math.max(
      0,
      connections.findIndex((c) => c.id === conn.id),
    );
    const badge = statusBadge(conn.status, locale);
    const isBusy = Boolean(busyById[conn.id]);
    const configuredOk = areRequiredFieldsConfigured(
      setupFields,
      conn.values,
      conn.secretsConfigured,
    );
    const confirmingDisconnect = confirmDisconnectId === conn.id;
    const confirmingDelete = confirmDeleteId === conn.id;
    const isRenaming = renamingId === conn.id;
    const displayLabel =
      localizeAccountLabel(conn.accountLabel, plugin, locale) ||
      `${t("pcConnAccountDefaultLabel")} ${index + 1}`;

    return (
      <PluginToastContext.Provider value={contextValue}>
      <section
        ref={sectionRef}
        className="bs-plugin-account-detail-page"
        aria-label={displayLabel}
        data-testid="plugin-connection-detail-page"
      >
        {!hideInlineBack && (
          <div>
            <button
              type="button"
              className="bs-plugin-detail-back"
              onClick={() => setActiveConnectionId(null)}
              data-testid="plugin-connection-back-btn"
            >
              <ChevronLeft className="w-4 h-4" strokeWidth={1.75} />
              <span>{t("pcConnBackToAccounts")}</span>
            </button>
          </div>
        )}

        {plugin.enterpriseLocked && (
          <Banner tone="enterprise">{t("pcConnReadonlyHint")}</Banner>
        )}

        <div
          className="bs-plugin-conn-card"
          data-testid={`plugin-connection-card-${conn.id}`}
        >
          <div className="bs-plugin-conn-card-head">
            <div className="min-w-0 flex items-center gap-2 flex-1">
              {isRenaming ? (
                <form
                  className="flex items-center gap-1.5 min-w-0 flex-1 max-w-[340px]"
                  onSubmit={(e) => {
                    e.preventDefault();
                    handleRenameSubmit(conn);
                  }}
                >
                  <input
                    type="text"
                    autoFocus
                    aria-label={t("pcConnAccountRename")}
                    className="bs-plugin-conn-input min-w-0 flex-1 !h-8"
                    value={renameDraft}
                    disabled={isBusy}
                    onChange={(e) => setRenameDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.stopPropagation();
                        setRenamingId(null);
                      }
                    }}
                  />
                  <IconButton
                    size="sm"
                    label={t("pcConnAccountRenameSave")}
                    disabled={isBusy || !renameDraft.trim()}
                    onClick={() => handleRenameSubmit(conn)}
                  >
                    <Check className="w-3.5 h-3.5" strokeWidth={2} />
                  </IconButton>
                  <IconButton
                    size="sm"
                    label={t("cancel")}
                    disabled={isBusy}
                    onClick={() => setRenamingId(null)}
                  >
                    <X className="w-3.5 h-3.5" strokeWidth={1.75} />
                  </IconButton>
                </form>
              ) : (
                <>
                  <h3 className="truncate text-h3 text-[var(--text-primary)]">{displayLabel}</h3>
                  {!readonly && api?.renamePluginConnectionAccount && (
                    <IconButton
                      size="sm"
                      label={t("pcConnAccountRename")}
                      disabled={isBusy}
                      onClick={() => {
                        setRenameDraft(displayLabel);
                        setRenamingId(conn.id);
                      }}
                    >
                      <Pencil className="w-3.5 h-3.5" strokeWidth={1.75} />
                    </IconButton>
                  )}
                  <Badge size="sm" tone={badge.tone} dot>
                    {badge.label}
                  </Badge>
                </>
              )}
            </div>

            {canDeleteAccount && (
              confirmingDelete ? (
                <Button
                  size="xs"
                  variant="danger"
                  pill
                  disabled={isBusy}
                  onClick={() => handleDeleteAccount(conn)}
                >
                  {t("pcConnAccountConfirmDelete")}
                </Button>
              ) : (
                <IconButton
                  size="sm"
                  label={t("pcConnAccountDelete")}
                  disabled={isBusy}
                  onClick={() => handleDeleteAccount(conn)}
                >
                  <Trash2 strokeWidth={1.75} />
                </IconButton>
              )
            )}
          </div>

          {isZeroConfig && conn.status === "ready" && (
            <p className="text-caption text-[var(--text-secondary)]">
              {t("pcConnReadyNoConfig")}
            </p>
          )}

          {conn.lastError && <Banner tone="danger">{conn.lastError}</Banner>}

          {readonly && allowCleanup && conn.status !== "disconnected" && api?.disconnectPluginConnection && (
            <div className="bs-plugin-conn-actions" data-testid={`lifecycle-cleanup-bar-${conn.id}`}>
              <Button
                size="xs"
                variant={confirmingDisconnect ? "danger" : "secondary"}
                leftIcon={<Unplug strokeWidth={1.75} />}
                disabled={isBusy}
                onClick={() => handleDisconnect(conn)}
              >
                {confirmingDisconnect ? t("pcConnConfirmDisconnect") : t("pcConnDisconnect")}
              </Button>
            </div>
          )}

          {!readonly &&
            !(
              primaryConnector?.auth === "oauth" &&
              (conn.status === "disconnected" ||
                conn.status === "error" ||
                conn.status === "revoked")
            ) && (
              <div className="bs-plugin-conn-actions" data-testid={`lifecycle-bar-${conn.id}`}>
                {conn.status === "ready" && (
                  <>
                    <Button
                      size="xs"
                      variant="secondary"
                      leftIcon={<Zap strokeWidth={1.75} />}
                      loading={isBusy}
                      onClick={() => handleTest(conn)}
                    >
                      {t("pcConnTest")}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      leftIcon={<RefreshCw strokeWidth={1.75} />}
                      disabled={isBusy}
                      onClick={() => handleConnect(conn, true)}
                    >
                      {t("pcConnReconnect")}
                    </Button>
                    <Button
                      size="xs"
                      variant={confirmingDisconnect ? "danger" : "ghost"}
                      leftIcon={<Unplug strokeWidth={1.75} />}
                      disabled={isBusy}
                      onClick={() => handleDisconnect(conn)}
                    >
                      {confirmingDisconnect ? t("pcConnConfirmDisconnect") : t("pcConnDisconnect")}
                    </Button>
                  </>
                )}

                {conn.status === "disconnected" && primaryConnector?.auth !== "oauth" && (
                  <>
                    <Button
                      size="xs"
                      variant="primary"
                      leftIcon={<Plug strokeWidth={1.75} />}
                      loading={isBusy}
                      onClick={() => handleConnect(conn, false)}
                    >
                      {t("pcConnConnect")}
                    </Button>
                    <Button
                      size="xs"
                      variant="secondary"
                      leftIcon={<Zap strokeWidth={1.75} />}
                      disabled={isBusy || !configuredOk}
                      onClick={() => handleTest(conn)}
                    >
                      {t("pcConnTest")}
                    </Button>
                  </>
                )}

                {conn.status === "error" && primaryConnector?.auth !== "oauth" && (
                  <>
                    <Button
                      size="xs"
                      variant="primary"
                      leftIcon={<RefreshCw strokeWidth={1.75} />}
                      loading={isBusy}
                      onClick={() => handleConnect(conn, true)}
                    >
                      {t("pcConnRetry")}
                    </Button>
                    <Button
                      size="xs"
                      variant="secondary"
                      leftIcon={<Zap strokeWidth={1.75} />}
                      disabled={isBusy}
                      onClick={() => handleTest(conn)}
                    >
                      {t("pcConnTest")}
                    </Button>
                  </>
                )}

                {conn.status === "revoked" && primaryConnector?.auth !== "oauth" && (
                  <Button
                    size="xs"
                    variant="primary"
                    leftIcon={<RefreshCw strokeWidth={1.75} />}
                    loading={isBusy}
                    onClick={() => handleConnect(conn, true)}
                  >
                    {t("pcConnReauth")}
                  </Button>
                )}

                {conn.status === "needs_auth" && (
                  <>
                    {primaryConnector?.auth !== "oauth" && !primaryConnector?.hasDeviceLink && (
                      <Button
                        size="xs"
                        variant="primary"
                        leftIcon={<Plug strokeWidth={1.75} />}
                        loading={isBusy}
                        onClick={() => handleConnect(conn, false)}
                      >
                        {t("pcConnConnect")}
                      </Button>
                    )}
                    <Button
                      size="xs"
                      variant={confirmingDisconnect ? "danger" : "ghost"}
                      leftIcon={<Unplug strokeWidth={1.75} />}
                      disabled={isBusy}
                      onClick={() => handleDisconnect(conn)}
                    >
                      {confirmingDisconnect ? t("pcConnConfirmDisconnect") : t("pcConnDisconnect")}
                    </Button>
                  </>
                )}
              </div>
            )}

          {!readonly && conn.pluginKey === "slack-stealth" && (
            <SlackConnectBlock
              api={api}
              connection={conn}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              run={run}
              onConnectionUpdated={mergeConnection}
              onRefresh={refresh}
              onChanged={onChanged}
            />
          )}

          {!readonly && conn.pluginKey === "dsh-web" && (
            <DeviceLinkBlock
              api={api}
              bridge={bridge}
              connection={conn}
              hasDeviceLink={false}
              setupInstructions={setupInstructions}
              notice={deviceLinkNotices[conn.id] ?? null}
              onDismissNotice={() => clearDeviceLinkNotice(conn.id)}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              run={run}
              onConnectionUpdated={mergeConnection}
              onRefresh={refresh}
              onChanged={onChanged}
            />
          )}

          {!readonly && setupFields.length > 0 && (
            <SetupForm
              connectionId={conn.id}
              fields={setupFields}
              values={conn.values}
              secretsConfigured={conn.secretsConfigured}
              instructions={setupInstructions}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              focusRequired={focusSetup}
              onSave={handleSave(conn.id)}
            />
          )}

          {!readonly && conn.pluginKey !== "dsh-web" && (
            <DeviceLinkBlock
              api={api}
              bridge={bridge}
              connection={conn}
              hasDeviceLink={Boolean(primaryConnector?.hasDeviceLink)}
              setupInstructions={setupInstructions}
              notice={deviceLinkNotices[conn.id] ?? null}
              onDismissNotice={() => clearDeviceLinkNotice(conn.id)}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              run={run}
              onConnectionUpdated={mergeConnection}
              onRefresh={refresh}
              onChanged={onChanged}
            />
          )}

          {!readonly && (
            <AuthBlock
              key={conn.id}
              api={api}
              bridge={bridge}
              authScope={authScope}
              connection={conn}
              connector={primaryConnector}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              run={run}
              onConnectionUpdated={mergeConnection}
              onChanged={onChanged}
            />
          )}

          {!readonly &&
            (primaryConnector?.hasMessaging ||
              BUILTIN_MESSAGING_PLUGIN_KEYS.has(conn.pluginKey)) && (
              <MessagingBlock
                api={api}
                connection={conn}
                bots={bots}
                locale={locale}
                disabled={readonly}
                busy={isBusy}
                run={run}
                onChanged={onChanged}
              />
            )}

          {!readonly && primaryConnector?.hasNotifications && (
            <NotificationBlock
              api={api}
              connectionId={conn.id}
              configured={configuredOk}
              supportsTest={plugin.id.endsWith("-notify")}
              locale={locale}
              disabled={readonly}
              busy={isBusy}
              run={run}
            />
          )}

          {(primaryConnector?.hasStorage || plugin.hasStorage) && (
            <StorageAccessBlock
              api={api}
              connection={conn}
              pluginTitle={locale === "en-US" && plugin.nameEn ? plugin.nameEn : plugin.name}
              capabilities={
                primaryConnector?.storageCapabilities ??
                plugin.storageCapabilities ??
                FALLBACK_STORAGE_CAPABILITIES
              }
              bots={bots}
              locale={locale}
              readonly={readonly}
              enterpriseLocked={Boolean(plugin.enterpriseLocked)}
            />
          )}
        </div>
        {toastPortal}
      </section>
      </PluginToastContext.Provider>
    );
  }

  // =========================================================================
  // LEVEL 1: Concise Instance / Account Records List
  // =========================================================================
  return (
    <PluginToastContext.Provider value={contextValue}>
    <section
      ref={sectionRef}
      className="bs-plugin-conn-section"
      aria-label={t("pcConnInstancesTitle")}
      data-testid="plugin-connection-panel"
    >
      <div className="bs-plugin-conn-head">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <h4 className="text-caption font-semibold text-[var(--text-secondary)]">
              {t("pcConnInstancesTitle")}
            </h4>
            {connections.length > 0 && (
              <span className="text-micro px-1.5 py-0.5 rounded-full bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)] text-[var(--text-tertiary)] tabular-nums">
                {connections.length}
              </span>
            )}
          </div>
          {connections.length > 0 && (
            <p className="mt-0.5 text-micro text-[var(--text-tertiary)]">
              {t("pcConnInstancesHint")}
            </p>
          )}
        </div>

        {supportsMultiAccount && (
          <Button
            size="xs"
            variant="secondary"
            leftIcon={<Plus strokeWidth={1.75} />}
            disabled={accountActionBusy}
            onClick={() => {
              setAddingAccount((v) => !v);
            }}
          >
            {t("pcConnAccountAdd")}
          </Button>
        )}
      </div>

      {plugin.enterpriseLocked && (
        <Banner tone="enterprise" className="mb-3">
          {t("pcConnReadonlyHint")}
        </Banner>
      )}

      {loading ? (
        <div className="space-y-2" aria-busy="true" aria-label={t("pcConnLoading")}>
          <div className="bs-plugin-conn-skeleton" />
        </div>
      ) : error ? (
        <Banner
          tone="danger"
          heading={t("pcConnLoadFailed")}
          action={
            <Button size="xs" variant="ghost" onClick={() => void refresh()}>
              {t("retry")}
            </Button>
          }
        >
          {error}
        </Banner>
      ) : connections.length === 0 && !addingAccount ? (
        <div className="bs-plugin-conn-card">
          <p className="text-caption text-[var(--text-secondary)]">
            {isSkillsOnly ? t("pcConnSkillsOnly") : t("pcConnEmpty")}
          </p>
          {supportsMultiAccount && (
            <div>
              <Button
                size="xs"
                variant="secondary"
                leftIcon={<Plus strokeWidth={1.75} />}
                onClick={() => setAddingAccount(true)}
              >
                {t("pcConnCreateFirst")}
              </Button>
            </div>
          )}
        </div>
      ) : (
        <div className="bs-plugin-accounts-group">
          {addingAccount && !readonly && (
            <form
              className="bs-plugin-account-add-form"
              onSubmit={(e) => void handleAddAccount(e)}
            >
              <div className="flex items-center gap-2">
                <input
                  type="text"
                  autoFocus
                  className="bs-plugin-conn-input min-w-0 flex-1"
                  aria-label={t("pcConnAccountAdd")}
                  placeholder={t("pcConnAccountLabelPlaceholder")}
                  value={newAccountLabel}
                  disabled={accountActionBusy}
                  onChange={(e) => setNewAccountLabel(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.stopPropagation();
                      setAddingAccount(false);
                      setNewAccountLabel("");
                    }
                  }}
                />
                <Button type="submit" size="xs" variant="primary" loading={accountActionBusy}>
                  {t("pcConnAccountCreate")}
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  disabled={accountActionBusy}
                  onClick={() => {
                    setAddingAccount(false);
                    setNewAccountLabel("");
                  }}
                >
                  {t("cancel")}
                </Button>
              </div>
            </form>
          )}

          {connections.map((conn, index) => {
            const badge = statusBadge(conn.status, locale);
            const isBusy = Boolean(busyById[conn.id]);
            const confirmingDelete = confirmDeleteId === conn.id;
            const displayLabel =
              localizeAccountLabel(conn.accountLabel, plugin, locale) ||
              `${t("pcConnAccountDefaultLabel")} ${index + 1}`;
            const configuredOk = areRequiredFieldsConfigured(
              setupFields,
              conn.values,
              conn.secretsConfigured,
            );
            const valueSummary = summarizeConnectionValues(conn, setupFields);
            const subtitle = conn.lastError
              ? conn.lastError
              : valueSummary
                ? valueSummary
                : isZeroConfig && conn.status === "ready"
                  ? t("pcConnReadyNoConfig")
                  : primaryConnector?.auth === "oauth" && conn.status !== "ready" && !readonly
                    ? t("pcConnOauthClickToSignIn")
                    : !configuredOk && setupFields.length > 0 && !readonly
                      ? t("pcConnClickToSetup")
                      : t("pcConnDetailSubtitle");

            return (
              <div
                key={conn.id}
                className="bs-plugin-account-row"
                data-testid={`plugin-connection-row-${conn.id}`}
              >
                <button
                  type="button"
                  className="bs-plugin-account-main"
                  data-testid={`plugin-connection-open-${conn.id}`}
                  onClick={() => setActiveConnectionId(conn.id)}
                >
                  <span className="truncate max-w-full text-body-sm font-medium text-[var(--text-primary)]">
                    {displayLabel}
                  </span>
                  <span
                    className="bs-plugin-account-sub"
                    data-tone={conn.lastError ? "danger" : undefined}
                  >
                    {subtitle}
                  </span>
                </button>

                <div className="flex items-center gap-2 shrink-0">
                  <Badge size="sm" tone={badge.tone} dot>
                    {badge.label}
                  </Badge>

                  {canDeleteAccount && (
                    confirmingDelete ? (
                      <Button
                        size="xs"
                        variant="danger"
                        pill
                        disabled={isBusy}
                        onClick={() => handleDeleteAccount(conn)}
                      >
                        {t("pcConnAccountConfirmDelete")}
                      </Button>
                    ) : (
                      <IconButton
                        size="sm"
                        label={t("pcConnAccountDelete")}
                        disabled={isBusy}
                        onClick={() => handleDeleteAccount(conn)}
                      >
                        <Trash2 strokeWidth={1.75} />
                      </IconButton>
                    )
                  )}

                  <button
                    type="button"
                    aria-label={`${t("pcConnConfigure")} ${displayLabel}`}
                    className="inline-flex items-center justify-center w-7 h-7 rounded-full text-[var(--text-tertiary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-surface)] transition-colors cursor-pointer"
                    onClick={() => setActiveConnectionId(conn.id)}
                  >
                    <ChevronRight className="w-4 h-4" strokeWidth={1.75} />
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}
      {toastPortal}
    </section>
    </PluginToastContext.Provider>
  );
}
