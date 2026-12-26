import { useCallback, useEffect, useState } from "react";
import { Chrome, RefreshCw, ShieldCheck } from "lucide-react";
import { Banner, Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  PluginConnection,
  SlackChromeDiscoverResult,
  SlackDiscoveredWorkspace,
} from "../../lib/types";
import { usePluginToast } from "./PluginToast";

export interface SlackConnectBlockProps {
  api: WorkspaceApi | null;
  connection: PluginConnection;
  locale: Locale;
  disabled?: boolean;
  busy: boolean;
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
  onConnectionUpdated: (updated: PluginConnection) => void;
  onRefresh: () => Promise<void>;
  onChanged?: () => void;
}

interface PendingApprovalPrompt {
  approvalId: string;
  machineId?: string;
  machineLabel?: string;
  origins: string[];
}

interface PendingWorkspaceChoice {
  selectionToken: string;
  workspaces: SlackDiscoveredWorkspace[];
}

export function SlackConnectBlock({
  api,
  connection,
  locale,
  disabled = false,
  busy,
  run,
  onConnectionUpdated,
  onRefresh,
  onChanged,
}: SlackConnectBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const { showToast, toastPortal } = usePluginToast(locale);

  const [discovering, setDiscovering] = useState(false);
  const [discovery, setDiscovery] = useState<SlackChromeDiscoverResult | null>(null);
  const [selectedProfileDir, setSelectedProfileDir] = useState<string>("");
  const [pendingApproval, setPendingApproval] = useState<PendingApprovalPrompt | null>(null);
  const [pendingWorkspaces, setPendingWorkspaces] = useState<PendingWorkspaceChoice | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const isExpired =
    connection.status === "needs_auth" ||
    Boolean(connection.lastError && /expired|invalid_auth|token_revoked|过期|失效/i.test(connection.lastError));

  const scanChrome = useCallback(async () => {
    if (!api?.discoverSlackChrome) return;
    setDiscovering(true);
    setActionError(null);
    try {
      const res = await api.discoverSlackChrome(connection.id);
      setDiscovery(res);
      if (res.slackProfiles.length > 0) {
        setSelectedProfileDir((prev) =>
          res.slackProfiles.some((p) => p.profileDir === prev)
            ? prev
            : res.slackProfiles[0].profileDir,
        );
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscovering(false);
    }
  }, [api, connection.id]);

  useEffect(() => {
    setPendingApproval(null);
    setPendingWorkspaces(null);
    setActionError(null);
    void scanChrome();
  }, [scanChrome]);

  if (connection.pluginKey !== "slack-stealth") {
    return null;
  }

  const startChromeConnect = async (opts?: {
    approvalId?: string;
    selectionToken?: string;
    workspaceDomain?: string;
  }) => {
    if (!api?.connectSlackChrome) return;
    setActionError(null);
    await run(connection.id, async () => {
      try {
        const res = await api.connectSlackChrome!(connection.id, {
          machineId: discovery?.machineId ?? undefined,
          profileDir: selectedProfileDir || undefined,
          approvalId: opts?.approvalId,
          selectionToken: opts?.selectionToken,
          workspaceDomain: opts?.workspaceDomain,
        });
        if (res.status === "approval_required" && res.approvalId) {
          setPendingWorkspaces(null);
          setPendingApproval({
            approvalId: res.approvalId,
            machineId: res.machineId,
            machineLabel: res.machineLabel ?? discovery?.machineLabel ?? undefined,
            origins: res.origins ?? ["slack.com"],
          });
          return;
        }
        if (res.status === "select_workspace" && res.selectionToken && res.workspaces) {
          setPendingApproval(null);
          setPendingWorkspaces({
            selectionToken: res.selectionToken,
            workspaces: res.workspaces,
          });
          return;
        }
        if (res.status === "ready") {
          setPendingApproval(null);
          setPendingWorkspaces(null);
          if (res.connection) {
            onConnectionUpdated(res.connection);
          }
          showToast("success", t("slackChromeConnectedToast"));
          await onRefresh();
          onChanged?.();
        }
      } catch (err) {
        setActionError(err instanceof Error ? err.message : String(err));
      }
    });
  };

  const approveAndContinue = async () => {
    if (!pendingApproval || !api?.decideHostActionApproval) return;
    const approvalId = pendingApproval.approvalId;
    setActionError(null);
    const approved = await run(connection.id, async () => {
      try {
        await api.decideHostActionApproval!(approvalId, "approve");
        return true;
      } catch (err) {
        setActionError(err instanceof Error ? err.message : String(err));
        return false;
      }
    });
    if (!approved) {
      return;
    }
    await startChromeConnect({ approvalId });
  };

  const cancelApproval = async () => {
    if (pendingApproval && api?.decideHostActionApproval) {
      try {
        await api.decideHostActionApproval(pendingApproval.approvalId, "deny");
      } catch {
        // Best-effort deny on cancel
      }
    }
    setPendingApproval(null);
  };

  const chromeAvailable = Boolean(discovery?.available);

  return (
    <div className="space-y-3" data-testid="slack-connect-block">
      {isExpired && (
        <Banner
          tone="warning"
          heading={t("slackExpiredTitle")}
          data-testid="slack-expired-banner"
          action={
            chromeAvailable && !disabled ? (
              <Button
                size="xs"
                variant="primary"
                leftIcon={<Chrome strokeWidth={1.75} />}
                loading={busy}
                onClick={() => void startChromeConnect()}
              >
                {t("slackChromeReconnectBtn")}
              </Button>
            ) : undefined
          }
        >
          {connection.lastError || t("slackExpiredDesc")}
        </Banner>
      )}

      <div className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 space-y-2.5">
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0">
            <h5 className="text-caption font-semibold text-[var(--text-primary)] flex items-center gap-1.5">
              <Chrome className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
              <span>{t("slackChromeTitle")}</span>
            </h5>
            <p className="mt-0.5 text-micro text-[var(--text-secondary)]">
              {t("slackChromeDesc")}
            </p>
          </div>
          <Button
            size="xs"
            variant="ghost"
            leftIcon={<RefreshCw strokeWidth={1.75} />}
            loading={discovering}
            disabled={disabled || busy}
            onClick={() => void scanChrome()}
          >
            {t("slackChromeRefreshBtn")}
          </Button>
        </div>

        {discovery && !chromeAvailable && (
          <p className="text-micro text-[var(--text-tertiary)]" data-testid="slack-chrome-unavailable">
            {discovery.message || t("slackChromeUnavailable")}
          </p>
        )}

        {chromeAvailable && discovery && (
          <div className="space-y-2">
            {discovery.slackProfiles.length > 1 && (
              <label className="block text-micro text-[var(--text-secondary)]">
                <span className="block mb-1">{t("slackChromeProfileLabel")}</span>
                <select
                  className="bs-plugin-conn-input w-full"
                  value={selectedProfileDir}
                  disabled={disabled || busy}
                  onChange={(e) => setSelectedProfileDir(e.target.value)}
                >
                  {discovery.slackProfiles.map((p) => (
                    <option key={p.profileDir} value={p.profileDir}>
                      {p.profileName} ({p.origins.join(", ")})
                    </option>
                  ))}
                </select>
              </label>
            )}

            {!pendingApproval && !pendingWorkspaces && (
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="xs"
                  variant="primary"
                  leftIcon={<Chrome strokeWidth={1.75} />}
                  loading={busy}
                  disabled={disabled}
                  data-testid="slack-chrome-connect-btn"
                  onClick={() => void startChromeConnect()}
                >
                  {isExpired ? t("slackChromeReconnectBtn") : t("slackChromeConnectBtn")}
                </Button>
                {discovery.machineLabel && (
                  <span className="text-micro text-[var(--text-tertiary)]">
                    {discovery.machineLabel}
                  </span>
                )}
              </div>
            )}
          </div>
        )}

        {pendingApproval && (
          <div
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 space-y-2"
            data-testid="slack-chrome-approval-card"
          >
            <div className="text-caption font-medium text-[var(--text-primary)] flex items-center gap-1.5">
              <ShieldCheck className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
              <span>{t("slackChromeApprovalTitle")}</span>
            </div>
            <p className="text-micro text-[var(--text-secondary)]">
              {t("slackChromeApprovalDesc")}{" "}
              <code className="font-mono">{pendingApproval.origins.join(", ")}</code>
              {pendingApproval.machineLabel ? ` (${pendingApproval.machineLabel})` : ""}
            </p>
            <div className="flex items-center gap-2">
              <Button
                size="xs"
                variant="primary"
                loading={busy}
                disabled={disabled}
                data-testid="slack-chrome-approve-btn"
                onClick={() => void approveAndContinue()}
              >
                {t("slackChromeApproveBtn")}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                disabled={busy}
                onClick={() => void cancelApproval()}
              >
                {t("cancel")}
              </Button>
            </div>
          </div>
        )}

        {pendingWorkspaces && (
          <div
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 space-y-2"
            data-testid="slack-workspace-picker"
          >
            <div className="text-caption font-medium text-[var(--text-primary)]">
              {t("slackChromeChooseWorkspace")}
            </div>
            <p className="text-micro text-[var(--text-secondary)]">
              {t("slackChromeChooseWorkspaceDesc")}
            </p>
            <div className="flex flex-wrap gap-2">
              {pendingWorkspaces.workspaces.map((ws) => (
                <Button
                  key={ws.domain}
                  size="xs"
                  variant="secondary"
                  loading={busy}
                  disabled={disabled}
                  data-testid={`slack-workspace-option-${ws.domain}`}
                  onClick={() =>
                    void startChromeConnect({
                      selectionToken: pendingWorkspaces.selectionToken,
                      workspaceDomain: ws.domain,
                    })
                  }
                >
                  {ws.teamName} ({ws.domain})
                </Button>
              ))}
            </div>
          </div>
        )}

        {actionError && (
          <Banner tone="danger" data-testid="slack-chrome-error">
            {actionError}
          </Banner>
        )}

        <p className="text-micro text-[var(--text-tertiary)]">
          {t("slackChromeManualFallbackHint")}
        </p>
      </div>
      {toastPortal}
    </div>
  );
}
