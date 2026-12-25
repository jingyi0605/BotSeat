import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { ExternalLink, QrCode, RefreshCw, Wifi, X } from "lucide-react";
import { Button, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { PluginConnection } from "../../lib/types";
import { usePluginToast } from "./PluginToast";
import type { DeviceLinkNoticeKind } from "./useConnections";

export interface DeviceLinkBlockProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  connection: PluginConnection;
  hasDeviceLink: boolean;
  setupInstructions?: string | null;
  notice?: DeviceLinkNoticeKind | null;
  onDismissNotice?: () => void;
  locale: Locale;
  disabled?: boolean;
  busy?: boolean;
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
  onConnectionUpdated: (conn: PluginConnection) => void;
  onRefresh: () => Promise<void>;
  onChanged?: () => void;
}

const PNG_DATA_URL_RE = /^data:image\/png;base64,[A-Za-z0-9+/=]+$/;
const MAX_QR_DATA_URL_LEN = 70_000;

/** Strictly allow bounded PNG data URLs for QR display (aligned with OutcomeGo `deviceLinkImage`). */
function safeQrDataUrl(raw: string | null | undefined): string | null {
  return typeof raw === "string" && raw.length <= MAX_QR_DATA_URL_LEN && PNG_DATA_URL_RE.test(raw)
    ? raw
    : null;
}

/**
 * Pure presentation & action triggers for QR code device pairing (WeChat / DingTalk / Feishu)
 * and DSH-WEB LAN one-click pairing (Spec 010.1 Req 3).
 *
 * Periodic 2-second QR polling lives exclusively in `useConnections` so there is at most one
 * active polling timer across the entire panel.
 */
export function DeviceLinkBlock({
  api,
  bridge,
  connection,
  hasDeviceLink,
  setupInstructions = null,
  notice = null,
  onDismissNotice,
  locale,
  disabled = false,
  busy = false,
  run,
  onConnectionUpdated,
  onRefresh,
  onChanged,
}: DeviceLinkBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);
  const isDshWeb = connection.pluginKey === "dsh-web";
  const linkState = connection.deviceLink;
  const showQr = hasDeviceLink || Boolean(linkState);
  const qrImage = safeQrDataUrl(linkState?.qrCodeDataUrl);
  const isSyncingAfterScan = Boolean(linkState && linkState.status === "syncing");

  const [qrBusy, setQrBusy] = useState(false);

  // DSH-WEB LAN pairing state
  const [dshUrl, setDshUrl] = useState<string>(
    typeof connection.values.MCP_URL === "string" ? connection.values.MCP_URL : "",
  );
  const [dshCode, setDshCode] = useState<string>("");

  const mountedRef = useRef(true);
  const lastNoticeRef = useRef<DeviceLinkNoticeKind | null>(null);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!notice) {
      lastNoticeRef.current = null;
      return;
    }
    if (lastNoticeRef.current === notice) return;
    if (notice === "ready") {
      lastNoticeRef.current = notice;
      showToast("success", t("pcConnQrSuccess"));
      onDismissNotice?.();
    } else if (notice === "expired" && connection.status !== "ready") {
      lastNoticeRef.current = notice;
      showToast("info", t("pcConnQrExpired"));
      onDismissNotice?.();
    }
  }, [notice, connection.status, onDismissNotice, showToast, t]);

  useEffect(() => {
    if (typeof connection.values.MCP_URL === "string" && connection.values.MCP_URL) {
      setDshUrl(connection.values.MCP_URL);
    }
  }, [connection.values.MCP_URL]);

  const startSession = useCallback(async () => {
    if (!api?.pollPluginDeviceLink) return;
    setQrBusy(true);
    dismissToast();
    onDismissNotice?.();
    try {
      const res = await run(connection.id, () =>
        api.pollPluginDeviceLink!(connection.id, { action: "start" }),
      );
      if (!mountedRef.current) return;
      if (res.status === "ready") {
        showToast("success", t("pcConnQrSuccess"));
        onConnectionUpdated({ ...connection, status: "ready", deviceLink: null, lastError: null });
        onChanged?.();
      } else if (res.deviceLink) {
        onConnectionUpdated({ ...connection, status: "needs_auth", deviceLink: res.deviceLink });
        onChanged?.();
      }
    } catch (err) {
      if (mountedRef.current) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) setQrBusy(false);
    }
  }, [api, connection, dismissToast, onChanged, onConnectionUpdated, onDismissNotice, run, showToast, t]);

  const rotateSession = useCallback(async () => {
    if (!api?.pollPluginDeviceLink) return;
    setQrBusy(true);
    dismissToast();
    onDismissNotice?.();
    try {
      const action = linkState?.sessionId ? "rotate" : "start";
      const res = await run(connection.id, () =>
        api.pollPluginDeviceLink!(connection.id, {
          action,
          sessionId: linkState?.sessionId,
        }),
      );
      if (!mountedRef.current) return;
      if (res.status === "ready") {
        showToast("success", t("pcConnQrSuccess"));
        onConnectionUpdated({ ...connection, status: "ready", deviceLink: null, lastError: null });
        onChanged?.();
      } else if (res.status === "expired") {
        const fresh = await api.pollPluginDeviceLink!(connection.id, { action: "start" });
        if (!mountedRef.current) return;
        if (fresh.status === "ready") {
          showToast("success", t("pcConnQrSuccess"));
          onConnectionUpdated({ ...connection, status: "ready", deviceLink: null, lastError: null });
          onChanged?.();
        } else if (fresh.deviceLink) {
          onConnectionUpdated({ ...connection, status: "needs_auth", deviceLink: fresh.deviceLink });
        }
      } else if (res.deviceLink) {
        onConnectionUpdated({ ...connection, status: "needs_auth", deviceLink: res.deviceLink });
      }
    } catch (err) {
      if (mountedRef.current) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) setQrBusy(false);
    }
  }, [api, connection, dismissToast, linkState?.sessionId, onChanged, onConnectionUpdated, onDismissNotice, run, showToast, t]);

  const cancelSession = useCallback(async () => {
    if (!api?.cancelPluginDeviceLink) return;
    setQrBusy(true);
    dismissToast();
    onDismissNotice?.();
    try {
      await run(connection.id, () => api.cancelPluginDeviceLink!(connection.id));
      if (!mountedRef.current) return;
      onConnectionUpdated({ ...connection, status: "disconnected", deviceLink: null });
      onChanged?.();
    } catch (err) {
      if (mountedRef.current) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) setQrBusy(false);
    }
  }, [api, connection, dismissToast, onChanged, onConnectionUpdated, onDismissNotice, run, showToast]);

  const handleDshPair = async (e: FormEvent) => {
    e.preventDefault();
    if (!api?.dshPairPluginConnection || disabled || busy) return;
    const trimmedUrl = dshUrl.trim();
    try {
      const parsed = new URL(trimmedUrl);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        showToast("danger", t("pcConnFieldInvalidUrl"));
        return;
      }
    } catch {
      showToast("danger", t("pcConnFieldInvalidUrl"));
      return;
    }

    dismissToast();
    const codeSnapshot = dshCode.trim();
    try {
      const res = await run(connection.id, () =>
        api.dshPairPluginConnection!(connection.id, {
          mcpUrl: trimmedUrl,
          pairingCode: codeSnapshot || undefined,
        }),
      );
      if (!mountedRef.current) return;
      setDshCode("");
      if (res.connection) {
        onConnectionUpdated(res.connection);
      } else {
        await onRefresh();
      }
      showToast("success", t("pcConnDshPairSuccess"));
      onChanged?.();
    } catch (err) {
      if (mountedRef.current) {
        const rawMsg = err instanceof Error ? err.message : String(err);
        const safeMsg = codeSnapshot ? rawMsg.split(codeSnapshot).join("[REDACTED]") : rawMsg;
        showToast("danger", safeMsg);
      }
    }
  };

  if (!showQr && !isDshWeb) {
    return toastPortal;
  }

  if (!isDshWeb && connection.status === "ready" && !linkState) {
    return toastPortal;
  }

  return (
    <div className="bs-plugin-conn-block" data-testid={`device-link-block-${connection.id}`}>
      {showQr && (
        <div className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-caption font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
              <QrCode className="w-3.5 h-3.5" strokeWidth={1.75} />
              {t("pcConnQrTitle")}
            </span>
            {!linkState && connection.status !== "ready" && (
              <Button
                size="xs"
                variant="primary"
                loading={qrBusy || busy}
                disabled={disabled}
                onClick={() => void startSession()}
              >
                {t("pcConnQrStart")}
              </Button>
            )}
          </div>

          {linkState && (
            <div className="space-y-2" data-testid={`device-link-session-${linkState.sessionId}`}>
              {isSyncingAfterScan ? (
                <div
                  className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-3 space-y-1.5"
                  role="status"
                  aria-live="polite"
                  data-testid="device-link-syncing-state"
                >
                  <div className="flex items-center gap-2 text-caption font-medium text-[var(--text-primary)]">
                    <Spinner size={14} />
                    <span>
                      {locale === "zh-CN"
                        ? "手机已完成关联，正在同步初始消息…"
                        : "Phone linked — finishing initial history sync…"}
                    </span>
                  </div>
                  <p className="text-micro text-[var(--text-secondary)] leading-relaxed">
                    {locale === "zh-CN"
                      ? "请保持手机端保持打开状态。首次关联会自动同步近期会话与历史消息，通常需要 15～60 秒，完成后会自动刷新为「已连接」，无需重新扫码或刷新。"
                      : "Keep the app open on your phone. Initial pairing syncs recent chats and history (typically 15–60 seconds) and will switch to Connected automatically—no need to scan again."}
                  </p>
                </div>
              ) : qrImage ? (
                <>
                  <div className="bs-plugin-conn-qr-frame">
                    <img
                      src={qrImage}
                      alt={t("pcConnQrTitle")}
                      className="bs-plugin-conn-qr-img"
                      style={{ imageRendering: "pixelated" }}
                      draggable={false}
                    />
                  </div>
                  <div
                    className="flex items-center gap-1.5 text-micro text-[var(--text-secondary)]"
                    role="status"
                    aria-live="polite"
                  >
                    <Spinner size={14} />
                    <span>
                      {locale === "zh-CN"
                        ? "等待手机扫码确认…（二维码会自动刷新，扫码后请保持手机页面打开等待同步完成）"
                        : "Waiting for phone scan… (code refreshes automatically; keep your phone open while initial sync finishes)"}
                    </span>
                  </div>
                </>
              ) : (
                <div
                  className="flex items-center gap-2 text-micro text-[var(--text-secondary)] py-1"
                  role="status"
                  aria-live="polite"
                >
                  <Spinner size={14} />
                  <span>
                    {locale === "zh-CN"
                      ? "正在生成配对二维码，请稍候…"
                      : "Generating pairing QR code…"}
                  </span>
                </div>
              )}
              {linkState.pairingUrl && !isSyncingAfterScan && (
                <Button
                  size="xs"
                  variant="secondary"
                  leftIcon={<ExternalLink strokeWidth={1.75} />}
                  onClick={() => {
                    if (bridge?.openExternalUrl) {
                      void bridge.openExternalUrl(linkState.pairingUrl!);
                    } else if (typeof window !== "undefined") {
                      window.open(linkState.pairingUrl!, "_blank", "noopener,noreferrer");
                    }
                  }}
                >
                  {t("pcConnQrOpenLink")}
                </Button>
              )}
              {!isSyncingAfterScan && (
                <p className="text-micro text-[var(--text-tertiary)] leading-relaxed">
                  {setupInstructions || linkState.instructions || t("pcConnQrWaiting")}
                </p>
              )}
              <div className="flex flex-wrap gap-2">
                {!isSyncingAfterScan && (
                  <Button
                    size="xs"
                    variant="secondary"
                    leftIcon={<RefreshCw strokeWidth={1.75} />}
                    loading={qrBusy}
                    disabled={disabled}
                    onClick={() => void rotateSession()}
                  >
                    {t("pcConnQrRefresh")}
                  </Button>
                )}
                <Button
                  size="xs"
                  variant="ghost"
                  leftIcon={<X strokeWidth={1.75} />}
                  disabled={disabled || qrBusy}
                  onClick={() => void cancelSession()}
                >
                  {t("pcConnQrCancel")}
                </Button>
              </div>
            </div>
          )}
        </div>
      )}

      {isDshWeb && (
        <form className="space-y-2" onSubmit={(e) => void handleDshPair(e)} noValidate>
          <div className="text-caption font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
            <Wifi className="w-3.5 h-3.5" strokeWidth={1.75} />
            {t("pcConnDshTitle")}
          </div>
          <p className="text-micro text-[var(--text-secondary)]">{t("pcConnDshDesc")}</p>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`dsh-url-${connection.id}`}
              className="text-micro font-medium text-[var(--text-secondary)]"
            >
              {t("pcConnDshUrlLabel")}
            </label>
            <input
              id={`dsh-url-${connection.id}`}
              type="url"
              className="bs-plugin-conn-input"
              placeholder="http://192.168.1.10:3000/mcp"
              disabled={disabled || busy}
              value={dshUrl}
              onChange={(e) => setDshUrl(e.target.value)}
            />
          </div>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`dsh-code-${connection.id}`}
              className="text-micro font-medium text-[var(--text-secondary)]"
            >
              {t("pcConnDshCodeLabel")}
            </label>
            <input
              id={`dsh-code-${connection.id}`}
              type="password"
              autoComplete="new-password"
              className="bs-plugin-conn-input"
              placeholder={t("pcConnSecretPlaceholderEmpty")}
              disabled={disabled || busy}
              value={dshCode}
              onChange={(e) => setDshCode(e.target.value)}
            />
          </div>
          <div className="flex justify-end">
            <Button
              type="submit"
              size="xs"
              variant="primary"
              loading={busy}
              disabled={disabled || !dshUrl.trim()}
            >
              {t("pcConnDshPairBtn")}
            </Button>
          </div>
        </form>
      )}
      {toastPortal}
    </div>
  );
}
