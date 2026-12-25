import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui";
import { translate } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { WorkspaceApi } from "../../lib/api-client";
import type { DingTalkActionInput, DingTalkStatus } from "../../lib/types";
import { usePluginToast } from "./PluginToast";

const DEFAULT_DOMAINS = new Set(["chat", "contact", "doc", "drive", "todo"]);

const cachedStatusByApi = new WeakMap<WorkspaceApi, DingTalkStatus>();

export function getCachedDingTalkStatus(api: WorkspaceApi): DingTalkStatus | null {
  return cachedStatusByApi.get(api) ?? null;
}

export function setCachedDingTalkStatus(api: WorkspaceApi, status: DingTalkStatus): void {
  cachedStatusByApi.set(api, status);
}

export interface DingTalkWorkspacePanelProps {
  api: WorkspaceApi;
  locale: Locale;
  disabled?: boolean;
  onStatusChange?: (status: DingTalkStatus) => void;
}

export function DingTalkWorkspacePanel({
  api,
  locale,
  disabled = false,
  onStatusChange,
}: DingTalkWorkspacePanelProps) {
  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);
  const [status, setStatus] = useState<DingTalkStatus | null>(() => getCachedDingTalkStatus(api));
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [selection, setSelection] = useState<string[]>([]);
  const mounted = useRef(false);
  const fetching = useRef(false);
  const onStatusChangeRef = useRef(onStatusChange);
  onStatusChangeRef.current = onStatusChange;
  const openedUrls = useRef(new Set<string>());

  const operation = status?.operation;
  const running = operation?.status === "running";
  const authorization = running ? operation.authorization : undefined;
  const prompt = running ? operation.prompt : undefined;
  const organizationAccess = operation?.organizationAccess;

  const refresh = useCallback(async (force = false) => {
    if (fetching.current || !api.getDingTalkWorkspaceRuntime) return;
    fetching.current = true;
    if (force && mounted.current) setRefreshing(true);
    try {
      const next = await api.getDingTalkWorkspaceRuntime(force);
      setCachedDingTalkStatus(api, next);
      if (mounted.current) {
        setStatus(next);
        onStatusChangeRef.current?.(next);
        setError("");
      }
    } catch (cause) {
      if (mounted.current) {
        setError(cause instanceof Error ? cause.message : t("dtStatusReadFailed"));
      }
    } finally {
      fetching.current = false;
      if (force && mounted.current) setRefreshing(false);
    }
  }, [api, locale]);

  useEffect(() => {
    mounted.current = true;
    const cached = getCachedDingTalkStatus(api);
    if (cached) {
      setStatus(cached);
      onStatusChangeRef.current?.(cached);
    }
    void refresh(false);
    return () => {
      mounted.current = false;
    };
  }, [api, refresh]);

  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(false), 2000);
    const onFocus = () => void refresh(false);
    window.addEventListener("focus", onFocus);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [running, refresh]);

  useEffect(() => {
    if (!authorization || openedUrls.current.has(authorization.url)) return;
    openedUrls.current.add(authorization.url);
    window.open(authorization.url, "_blank", "noopener,noreferrer");
  }, [authorization?.url]);

  useEffect(() => {
    if (!prompt) return;
    if (prompt.kind === "scope") {
      setSelection(prompt.options[0] ? [prompt.options[0].value] : []);
    } else {
      const defaults = prompt.options
        .filter((opt) => DEFAULT_DOMAINS.has(opt.label.split(/\s+/)[0] ?? ""))
        .map((opt) => opt.value);
      setSelection(defaults.length ? defaults : prompt.options.filter((o) => o.selected).map((o) => o.value));
    }
  }, [prompt?.id]);

  const act = async (input: DingTalkActionInput) => {
    if (busy || !api.postDingTalkWorkspaceRuntime) return;
    setBusy(true);
    setError("");
    dismissToast();
    try {
      const next = await api.postDingTalkWorkspaceRuntime(input);
      setCachedDingTalkStatus(api, next);
      if (mounted.current) {
        setStatus(next);
        onStatusChangeRef.current?.(next);
      }
    } catch (cause) {
      if (mounted.current) {
        showToast("danger", cause instanceof Error ? cause.message : t("dtOperationFailed"));
      }
    } finally {
      if (mounted.current) setBusy(false);
    }
  };

  const statusLabel = running
    ? operation.kind === "install"
      ? t("dtInstalling")
      : operation.kind === "upgrade"
        ? t("dtUpgrading")
        : t("dtAwaitingAuth")
    : !status
      ? t("dtChecking")
      : status.connection === "connected"
        ? t("dtConnected")
        : status.connection === "disconnected"
          ? t("dtDisconnected")
          : t("dtStatusUnavailable");

  return (
    <section
      className="mt-5 rounded-[12px] border border-[var(--border-subtle)] bg-[var(--surface-elevated)] p-4"
      aria-label={t("dtSectionTitle")}
      data-testid="dingtalk-workspace-panel"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="text-[13px] font-medium text-[var(--ink-primary)]">{t("dtSectionTitle")}</h3>
        <span
          role="status"
          className={
            status?.connection === "connected" && !running
              ? "text-[12px] font-medium text-emerald-600 dark:text-emerald-400"
              : "text-[12px] text-[var(--ink-secondary)]"
          }
        >
          {statusLabel}
        </span>
      </div>

      {status?.installed && (
        <p className="mt-2 text-[12px] text-[var(--ink-primary)]">
          {t("dtVersion")}: <code>{status.version ?? t("dtUnknown")}</code>
          {status.latestVersion && (
            <span className="text-[var(--ink-secondary)]">
              {" "}
              · {t("dtLatest")}: <code>{status.latestVersion}</code>
            </span>
          )}
        </p>
      )}

      {status?.account && (
        <p className="mt-1 text-[12px] text-[var(--ink-primary)]" data-testid="dingtalk-account">
          {status.account.userName} · {status.account.corpName}
        </p>
      )}

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {status && !status.installed && (
          <Button
            size="sm"
            pill
            variant="primary"
            disabled={disabled || busy || running}
            onClick={() => void act({ action: "install" })}
          >
            {t("dtInstall")}
          </Button>
        )}
        {status?.installed && (
          <>
            {status.updateAvailable && (
              <Button
                size="sm"
                pill
                variant="secondary"
                disabled={disabled || busy || running}
                onClick={() => void act({ action: "upgrade" })}
              >
                {t("dtUpgrade")}
              </Button>
            )}
            <Button
              size="sm"
              pill
              variant="primary"
              disabled={disabled || busy || running}
              onClick={() => void act({ action: "authenticate" })}
            >
              {status.connection === "connected" ? t("dtReconnect") : t("dtAuthenticate")}
            </Button>
          </>
        )}
        <Button
          size="sm"
          pill
          variant="secondary"
          loading={refreshing}
          disabled={disabled || busy || running || refreshing}
          onClick={() => void refresh(true)}
        >
          {t("dtRefresh")}
        </Button>
        {running && operation && (
          <Button
            size="sm"
            pill
            variant="danger"
            disabled={disabled || busy}
            onClick={() => void act({ action: "cancel", operationId: operation.id })}
          >
            {t("dtCancel")}
          </Button>
        )}
      </div>

      {authorization && (
        <div
          className="mt-3 space-y-1.5 rounded-[10px] border border-[var(--border-subtle)] p-3 text-[12px]"
          data-testid="dingtalk-auth-challenge"
        >
          <p className="text-[var(--ink-primary)]">
            {authorization.stage === "pat" ? t("dtApprovePat") : t("dtApproveDevice")}
          </p>
          {authorization.userCode && (
            <p className="text-[var(--ink-primary)]">
              {t("dtAuthCode")}:{" "}
              <code className="select-all font-mono font-semibold">{authorization.userCode}</code>
            </p>
          )}
          <a
            className="underline text-[var(--accent-fg)]"
            href={authorization.url}
            target="_blank"
            rel="noopener noreferrer"
          >
            {t("dtOpenAuthPage")}
          </a>
        </div>
      )}

      {prompt && operation && (
        <form
          className="mt-3 space-y-2 rounded-[10px] border border-[var(--border-subtle)] p-3 text-[12px]"
          data-testid="dingtalk-auth-prompt"
          onSubmit={(e) => {
            e.preventDefault();
            void act({
              action: "respond",
              operationId: operation.id,
              promptId: prompt.id,
              values: selection,
            });
          }}
        >
          <p className="text-[var(--ink-primary)]">
            {prompt.kind === "scope" ? t("dtChooseScope") : t("dtChooseDomains")}
          </p>
          <div className="grid gap-2 sm:grid-cols-2">
            {prompt.options.map((opt) => (
              <label key={opt.value} className="flex items-start gap-2 text-[var(--ink-primary)]">
                <input
                  type={prompt.kind === "scope" ? "radio" : "checkbox"}
                  name="dingtalk-scope"
                  checked={selection.includes(opt.value)}
                  disabled={disabled || busy}
                  onChange={(e) =>
                    setSelection((cur) =>
                      prompt.kind === "scope"
                        ? [opt.value]
                        : e.target.checked
                          ? [...cur, opt.value]
                          : cur.filter((v) => v !== opt.value),
                    )
                  }
                />
                <span>{opt.label}</span>
              </label>
            ))}
          </div>
          <Button size="sm" pill variant="primary" disabled={disabled || busy || !selection.length} type="submit">
            {t("dtContinue")}
          </Button>
        </form>
      )}

      {organizationAccess && (
        <div
          role="alert"
          data-testid="dingtalk-org-access-banner"
          className="mt-3 rounded-[10px] border border-amber-500/30 bg-amber-500/10 p-3 text-[12px] leading-5"
        >
          <p className="font-medium text-[var(--ink-primary)]">{t("dtOrgAccessTitle")}</p>
          <p className="mt-1 text-[var(--ink-secondary)]">{t("dtOrgAccessDesc")}</p>
          <a
            className="mt-2 inline-block underline text-[var(--accent-fg)]"
            href={organizationAccess.documentationUrl}
            target="_blank"
            rel="noopener noreferrer"
          >
            {t("dtOrgAccessGuide")}
          </a>
        </div>
      )}

      {!organizationAccess && (error || status?.error || operation?.error) && (
        <p role="alert" className="mt-3 text-[12px] text-red-600 dark:text-red-400">
          {error || status?.error || operation?.error}
        </p>
      )}

      {status?.updateError && (
        <p className="mt-2 text-[12px] text-[var(--ink-secondary)]">{t("dtUpdateCheckFailed")}</p>
      )}

      {operation?.status === "succeeded" && operation.kind !== "authenticate" && (
        <p className="mt-2 text-[12px] text-[var(--ink-secondary)]">{t("dtReadyNotice")}</p>
      )}
      {toastPortal}
    </section>
  );
}
