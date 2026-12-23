import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { Plug, Plus, RefreshCw, Trash2, Unplug, Zap } from "lucide-react";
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
  StorageCapabilities,
} from "../../lib/types";
import { AuthBlock } from "./AuthBlock";
import { DeviceLinkBlock } from "./DeviceLinkBlock";
import { NotificationBlock } from "./NotificationBlock";
import { SetupForm, areRequiredFieldsConfigured } from "./SetupForm";
import { StorageAccessBlock } from "./StorageAccessBlock";
import { useConnections } from "./useConnections";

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
  onChanged?: () => void;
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

/**
 * Plugin connection management panel embedded inside `PluginDetailPanel`.
 * Displays per-account status, lifecycle controls, manifest-driven setup form,
 * QR/DSH pairing, OAuth/manual auth, outbound notification testing, and multi-account CRUD.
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
  onChanged,
}: ConnectionPanelProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const readonly = Boolean(plugin.enterpriseLocked) || disabled;

  const {
    manifest,
    primaryConnector,
    setupFields,
    setupInstructions,
    isZeroConfig,
    isSkillsOnly,
    connections,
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

  const sectionRef = useRef<HTMLElement | null>(null);
  const [feedbackById, setFeedbackById] = useState<
    Record<string, { tone: "success" | "danger" | "info"; text: string }>
  >({});
  const [confirmDisconnectId, setConfirmDisconnectId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [addingAccount, setAddingAccount] = useState(false);
  const [newAccountLabel, setNewAccountLabel] = useState("");
  const [accountActionBusy, setAccountActionBusy] = useState(false);
  const [accountError, setAccountError] = useState<string | null>(null);
  const [focusedConnectionId, setFocusedConnectionId] = useState<string | null>(null);

  useEffect(() => {
    setFeedbackById({});
    setConfirmDisconnectId(null);
    setConfirmDeleteId(null);
    setAddingAccount(false);
    setNewAccountLabel("");
    setAccountError(null);
    setFocusedConnectionId(null);
  }, [plugin.id]);

  // Auto-scroll connection panel into view when opened after install or from "Needs attention"
  useEffect(() => {
    if (focusSetup && !loading && sectionRef.current) {
      sectionRef.current.scrollIntoView?.({ behavior: "smooth", block: "start" });
    }
  }, [focusSetup, loading]);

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

  const setFeedback = (id: string, tone: "success" | "danger" | "info", text: string) => {
    setFeedbackById((prev) => ({ ...prev, [id]: { tone, text } }));
  };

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
      setFeedbackById((prev) => {
        const copy = { ...prev };
        delete copy[conn.id];
        return copy;
      });
      try {
        const updated = await fn.call(api, conn.id);
        mergeConnection(updated);
        if (updated.status === "ready") {
          setFeedback(conn.id, "success", t("pcConnConnected"));
        } else if (updated.lastError) {
          setFeedback(conn.id, "danger", updated.lastError);
        }
        onChanged?.();
      } catch (err) {
        setFeedback(conn.id, "danger", err instanceof Error ? err.message : String(err));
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
        setFeedback(conn.id, "info", t("pcConnDisconnected"));
        onChanged?.();
      } catch (err) {
        setFeedback(conn.id, "danger", err instanceof Error ? err.message : String(err));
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
          setFeedback(conn.id, "success", res.message || t("pcConnTestOk"));
        } else {
          setFeedback(conn.id, "danger", res.message || t("pcConnTestFailed"));
        }
      } catch (err) {
        setFeedback(conn.id, "danger", err instanceof Error ? err.message : String(err));
      }
    });
  };

  const handleAddAccount = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || readonly || accountActionBusy) return;
    const label =
      newAccountLabel.trim() || `${plugin.name} #${connections.length + 1}`;
    setAccountActionBusy(true);
    setAccountError(null);
    try {
      if (connections.length > 0 && api.createPluginConnectionAccount) {
        const created = await api.createPluginConnectionAccount(connections[0].id, label);
        mergeConnection(created);
        setFocusedConnectionId(created.id);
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
            setFocusedConnectionId(renamed.id);
          }
        }
      }
      setNewAccountLabel("");
      setAddingAccount(false);
      onChanged?.();
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountActionBusy(false);
    }
  };

  const handleDeleteAccount = (conn: PluginConnection) => {
    if (!api?.deletePluginConnectionAccount || readonly) return;
    if (confirmDeleteId !== conn.id) {
      setConfirmDeleteId(conn.id);
      return;
    }
    setConfirmDeleteId(null);
    void run(conn.id, async () => {
      try {
        await api.deletePluginConnectionAccount!(conn.id);
        removeConnection(conn.id);
        onChanged?.();
      } catch (err) {
        setFeedback(conn.id, "danger", err instanceof Error ? err.message : String(err));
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

  return (
    <section
      ref={sectionRef}
      className="bs-plugin-conn-section"
      aria-label={t("pcConnSectionTitle")}
      data-testid="plugin-connection-panel"
    >
      <div className="bs-plugin-conn-head">
        <h4 className="text-caption font-semibold text-[var(--text-secondary)]">
          {t("pcConnSectionTitle")}
        </h4>
        {supportsMultiAccount && (
          <Button
            size="xs"
            variant="ghost"
            leftIcon={<Plus strokeWidth={1.75} />}
            disabled={accountActionBusy}
            onClick={() => {
              setAddingAccount((v) => !v);
              setAccountError(null);
            }}
          >
            {t("pcConnAccountAdd")}
          </Button>
        )}
      </div>

      {addingAccount && !readonly && (
        <form className="bs-plugin-conn-card mb-3" onSubmit={(e) => void handleAddAccount(e)}>
          <div className="flex items-center gap-2">
            <input
              type="text"
              className="bs-plugin-conn-input min-w-0 flex-1"
              aria-label={t("pcConnAccountAdd")}
              placeholder={t("pcConnAccountLabelPlaceholder")}
              value={newAccountLabel}
              disabled={accountActionBusy}
              onChange={(e) => setNewAccountLabel(e.target.value)}
            />
            <Button type="submit" size="xs" variant="primary" loading={accountActionBusy}>
              {t("pcConnAccountCreate")}
            </Button>
          </div>
          {accountError && <Banner tone="danger">{accountError}</Banner>}
        </form>
      )}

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
      ) : connections.length === 0 ? (
        <div className="bs-plugin-conn-card">
          <p className="text-caption text-[var(--text-secondary)]">
            {isSkillsOnly ? t("pcConnSkillsOnly") : t("pcConnEmpty")}
          </p>
          {supportsMultiAccount && !addingAccount && (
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
        connections.map((conn, index) => {
          const badge = statusBadge(conn.status, locale);
          const isBusy = Boolean(busyById[conn.id]);
          const feedback = feedbackById[conn.id];
          const configuredOk = areRequiredFieldsConfigured(
            setupFields,
            conn.values,
            conn.secretsConfigured,
          );
          const confirmingDisconnect = confirmDisconnectId === conn.id;
          const confirmingDelete = confirmDeleteId === conn.id;
          const shouldFocus =
            focusedConnectionId === conn.id || (focusSetup && !focusedConnectionId && index === 0);

          return (
            <div
              key={conn.id}
              className="bs-plugin-conn-card"
              data-testid={`plugin-connection-card-${conn.id}`}
            >
              <div className="bs-plugin-conn-card-head">
                <div className="min-w-0 flex items-center gap-2">
                  <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                    {conn.accountLabel || `${t("pcConnAccountDefaultLabel")} ${index + 1}`}
                  </span>
                  <Badge size="sm" tone={badge.tone} dot>
                    {badge.label}
                  </Badge>
                </div>
                {!readonly && api?.deletePluginConnectionAccount && (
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

              {feedback && (
                <Banner
                  tone={feedback.tone}
                  onDismiss={() =>
                    setFeedbackById((prev) => {
                      const copy = { ...prev };
                      delete copy[conn.id];
                      return copy;
                    })
                  }
                  dismissLabel={t("close")}
                >
                  {feedback.text}
                </Banner>
              )}

              {!readonly && (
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
                        {confirmingDisconnect
                          ? t("pcConnConfirmDisconnect")
                          : t("pcConnDisconnect")}
                      </Button>
                    </>
                  )}

                  {conn.status === "disconnected" && (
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

                  {conn.status === "error" && (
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
                        {confirmingDisconnect
                          ? t("pcConnConfirmDisconnect")
                          : t("pcConnDisconnect")}
                      </Button>
                    </>
                  )}
                </div>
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
                  focusRequired={shouldFocus}
                  onSave={handleSave(conn.id)}
                />
              )}

              {!readonly && (
                <DeviceLinkBlock
                  api={api}
                  bridge={bridge}
                  connection={conn}
                  hasDeviceLink={Boolean(primaryConnector?.hasDeviceLink)}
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
          );
        })
      )}
    </section>
  );
}
