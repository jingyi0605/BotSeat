import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { ExternalLink, KeyRound, X } from "lucide-react";
import { Banner, Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { formatDesktopError, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { PluginConnection, PluginConnectorSummary } from "../../lib/types";
import { usePluginToast } from "./PluginToast";

export interface AuthBlockProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  authScope?: string;
  connection: PluginConnection;
  connector: PluginConnectorSummary | null;
  locale: Locale;
  disabled?: boolean;
  busy?: boolean;
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
  onConnectionUpdated: (conn: PluginConnection) => void;
  onChanged?: () => void;
}

const WEB_OAUTH_CALLBACK_MSG_TYPE = "botseat:plugin-oauth-callback";

const GOOGLE_AUTHORIZATION_ENDPOINT = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_ENDPOINT = "https://oauth2.googleapis.com/token";

/** Default OAuth scopes for built-in Google plugins. */
export function defaultOAuthScope(pluginKey: string): string {
  if (pluginKey === "google-calendar") {
    return "https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/calendar.events.readonly";
  }
  if (pluginKey === "google-drive") return "https://www.googleapis.com/auth/drive";
  return "";
}

function isGooglePlugin(pluginKey: string): boolean {
  return pluginKey === "google-calendar" || pluginKey === "google-drive";
}

function defaultOAuthEndpoint(pluginKey: string, connector: PluginConnectorSummary | null): string {
  if (pluginKey === "notion") return "https://api.notion.com/v1/oauth/authorize";
  if (isGooglePlugin(pluginKey)) return GOOGLE_AUTHORIZATION_ENDPOINT;
  if (connector?.endpoint) {
    return `${connector.endpoint.replace(/\/+$/, "")}/authorize`;
  }
  return "";
}

function defaultTokenEndpoint(pluginKey: string): string {
  if (pluginKey === "notion") return "https://api.notion.com/v1/oauth/token";
  if (isGooglePlugin(pluginKey)) return GOOGLE_TOKEN_ENDPOINT;
  return "";
}

function defaultRedirectUri(): string {
  if (typeof window !== "undefined" && window.location?.origin) {
    return `${window.location.origin}/api/v0/plugin-oauth/callback`;
  }
  return "http://127.0.0.1:8787/api/v0/plugin-oauth/callback";
}

/**
 * OAuth 2.1 browser authorization (desktop loopback with unified state + web postMessage callback)
 * and manual callback URL / access token fallback (Spec 010.1 Req 4).
 */
export function AuthBlock({
  api,
  bridge,
  authScope = "personal",
  connection,
  connector,
  locale,
  disabled = false,
  busy = false,
  run,
  onConnectionUpdated,
  onChanged,
}: AuthBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);

  const [waiting, setWaiting] = useState(connection.status === "needs_auth");
  const [desktopFlowId, setDesktopFlowId] = useState<string | null>(null);
  const [pendingState, setPendingState] = useState<string | null>(null);
  const [lastAuthUrl, setLastAuthUrl] = useState<string | null>(null);
  const [showManual, setShowManual] = useState(false);
  const [manualInput, setManualInput] = useState("");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [authEndpoint, setAuthEndpoint] = useState(() =>
    typeof connection.values.OAUTH_AUTHORIZATION_ENDPOINT === "string" &&
    connection.values.OAUTH_AUTHORIZATION_ENDPOINT
      ? connection.values.OAUTH_AUTHORIZATION_ENDPOINT
      : defaultOAuthEndpoint(connection.pluginKey, connector),
  );
  const [tokenEndpoint, setTokenEndpoint] = useState(() =>
    typeof connection.values.OAUTH_TOKEN_ENDPOINT === "string" &&
    connection.values.OAUTH_TOKEN_ENDPOINT
      ? connection.values.OAUTH_TOKEN_ENDPOINT
      : defaultTokenEndpoint(connection.pluginKey),
  );
  const [clientId, setClientId] = useState(() =>
    typeof connection.values.OAUTH_CLIENT_ID === "string" && connection.values.OAUTH_CLIENT_ID
      ? connection.values.OAUTH_CLIENT_ID
      : typeof connection.values.GOOGLE_CLIENT_ID === "string"
        ? connection.values.GOOGLE_CLIENT_ID
        : "",
  );
  const [scope, setScope] = useState(() =>
    typeof connection.values.OAUTH_SCOPE === "string" && connection.values.OAUTH_SCOPE
      ? connection.values.OAUTH_SCOPE
      : defaultOAuthScope(connection.pluginKey),
  );

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (connection.status === "ready") {
      setWaiting(false);
      setDesktopFlowId(null);
      setPendingState(null);
      setLastAuthUrl(null);
    } else if (connection.status === "needs_auth") {
      setWaiting(true);
    }
  }, [connection.status]);

  const exchangeCallbackCode = useCallback(
    async (state: string, code: string) => {
      if (!api?.completePluginOAuthCallback) return;
      await run(connection.id, async () => {
        try {
          const res = await api.completePluginOAuthCallback!(connection.id, { state, code });
          if (!mountedRef.current) return;
          setWaiting(false);
          setDesktopFlowId(null);
          setPendingState(null);
          setLastAuthUrl(null);
          if (res.connection) {
            onConnectionUpdated(res.connection);
          } else {
            onConnectionUpdated({ ...connection, status: "ready", lastError: null });
          }
          showToast("success", t("pcConnOauthSuccess"));
          onChanged?.();
        } catch (err) {
          if (mountedRef.current) {
            setWaiting(false);
            showToast("danger", formatDesktopError(err));
          }
        }
      });
    },
    [api, connection, onChanged, onConnectionUpdated, run, showToast, t],
  );

  // Desktop: listen for Tauri loopback OAuth callback event (Req 4.1)
  useEffect(() => {
    if (!bridge?.isDesktop || !bridge.subscribePluginOAuthResult) return;
    const unsub = bridge.subscribePluginOAuthResult((ev) => {
      const matchesConn = ev.connectionId === connection.id;
      const matchesFlow = Boolean(desktopFlowId && ev.flowId === desktopFlowId);
      if (!matchesConn && !matchesFlow) return;

      setDesktopFlowId(null);
      if (ev.ok && ev.code) {
        const stateToUse = ev.state || pendingState || "";
        void exchangeCallbackCode(stateToUse, ev.code);
      } else if (ev.error) {
        setWaiting(false);
        showToast("danger", ev.errorDescription || ev.error);
      }
    });
    return () => unsub();
  }, [bridge, connection.id, desktopFlowId, exchangeCallbackCode, pendingState, showToast]);

  // Web: listen for same-origin `postMessage` from `/api/v0/plugin-oauth/callback` popup (P0-2)
  useEffect(() => {
    if (!waiting || !pendingState || typeof window === "undefined") return;
    const onMessage = (ev: MessageEvent) => {
      if (ev.origin !== window.location.origin) return;
      const data = ev.data as Record<string, unknown> | null;
      if (!data || data.type !== WEB_OAUTH_CALLBACK_MSG_TYPE) return;
      const state = typeof data.state === "string" ? data.state : "";
      const code = typeof data.code === "string" ? data.code : "";
      if (!state || !code || state !== pendingState) return;
      void exchangeCallbackCode(state, code);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [waiting, pendingState, exchangeCallbackCode]);

  if (connector?.auth !== "oauth") {
    return null;
  }

  const handleStartOAuth = async () => {
    if (!api?.startPluginOAuth || disabled || busy) return;

    const cleanClientId = clientId.trim();
    const cleanAuthEp = authEndpoint.trim();
    if (!cleanClientId || !cleanAuthEp) {
      setShowAdvanced(true);
      showToast("info", t("pcConnOauthClientIdRequired"));
      return;
    }

    dismissToast();
    await run(connection.id, async () => {
      let startedFlowId: string | null = null;
      try {
        let redirectUri = defaultRedirectUri();
        let clientState: string | undefined;

        // Desktop: start Tauri loopback listener first and pass its state to the server so both
        // sides verify the exact same OAuth state (P0-1).
        if (bridge?.isDesktop && bridge.pluginOAuthStart) {
          const localFlow = await bridge.pluginOAuthStart(authScope, connection.id, true);
          redirectUri = localFlow.redirectUri;
          startedFlowId = localFlow.flowId;
          clientState = localFlow.state;
        }

        const started = await api.startPluginOAuth!(connection.id, {
          authorizationEndpoint: cleanAuthEp,
          tokenEndpoint: tokenEndpoint.trim() || undefined,
          clientId: cleanClientId,
          redirectUri,
          scope: scope.trim() || undefined,
          state: clientState,
        });

        if (!mountedRef.current) {
          if (startedFlowId && bridge?.pluginOAuthCancel) {
            void bridge.pluginOAuthCancel(startedFlowId).catch(() => {});
          }
          return;
        }
        setDesktopFlowId(startedFlowId);
        setPendingState(started.state || clientState || null);
        setLastAuthUrl(started.authorizationUrl || null);
        setWaiting(true);
        onConnectionUpdated({ ...connection, status: "needs_auth", lastError: null });
        onChanged?.();

        if (started.authorizationUrl) {
          if (bridge?.isDesktop && bridge.openExternalUrl) {
            await bridge.openExternalUrl(started.authorizationUrl);
          } else if (typeof window !== "undefined") {
            // Web OAuth popup MUST omit `noopener`/`noreferrer` so the callback page can
            // `window.opener.postMessage` the code/state back to this window.
            window.open(started.authorizationUrl, "_blank");
          }
        }
      } catch (err) {
        if (startedFlowId && bridge?.pluginOAuthCancel) {
          void bridge.pluginOAuthCancel(startedFlowId).catch(() => {});
        }
        if (mountedRef.current) {
          setDesktopFlowId(null);
          setWaiting(false);
          showToast("danger", formatDesktopError(err));
        }
      }
    });
  };

  const handleCancelOAuth = async () => {
    if (!api?.cancelPluginOAuth || disabled || busy) return;
    await run(connection.id, async () => {
      try {
        if (desktopFlowId && bridge?.pluginOAuthCancel) {
          await bridge.pluginOAuthCancel(desktopFlowId).catch(() => {});
        }
        await api.cancelPluginOAuth!(connection.id);
        if (!mountedRef.current) return;
        setWaiting(false);
        setDesktopFlowId(null);
        setPendingState(null);
        setLastAuthUrl(null);
        onConnectionUpdated({ ...connection, status: "disconnected", lastError: null });
        onChanged?.();
      } catch (err) {
        if (mountedRef.current) {
          showToast("danger", formatDesktopError(err));
        }
      }
    });
  };

  const handleManualSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!api?.submitPluginManualAuth || disabled || busy) return;
    const raw = manualInput.trim();
    if (!raw) return;

    dismissToast();
    await run(connection.id, async () => {
      try {
        // Safari may copy loopback callback URLs without the `http://` prefix
        // (aligned with OutcomeGo `parseManualCallback`).
        const isLoopbackWithoutScheme =
          /^(127\.0\.0\.1|localhost)(:\d+)?\/.*\?/i.test(raw);
        const isUrl = /^https?:\/\//i.test(raw) || isLoopbackWithoutScheme;
        const normalizedCallbackUrl = isLoopbackWithoutScheme ? `http://${raw}` : raw;
        const res = await api.submitPluginManualAuth!(
          connection.id,
          isUrl ? { callbackUrl: normalizedCallbackUrl } : { accessToken: raw },
        );
        if (!mountedRef.current) return;
        setManualInput("");
        setShowManual(false);
        setWaiting(false);
        setPendingState(null);
        setLastAuthUrl(null);
        if (res.connection) {
          onConnectionUpdated(res.connection);
        } else {
          onConnectionUpdated({ ...connection, status: "ready", lastError: null });
        }
        showToast("success", t("pcConnOauthSuccess"));
        onChanged?.();
      } catch (err) {
        if (mountedRef.current) {
          const msg = formatDesktopError(err);
          const safe = raw.length >= 3 ? msg.split(raw).join("[REDACTED]") : msg;
          showToast("danger", safe);
        }
      }
    });
  };

  return (
    <div className="bs-plugin-conn-block" data-testid={`auth-block-${connection.id}`}>
      <div className="flex items-center justify-between gap-2">
        <span className="text-caption font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
          <KeyRound className="w-3.5 h-3.5" strokeWidth={1.75} />
          {t("pcConnOauthTitle")}
        </span>
        {!waiting && (
          <Button
            size="xs"
            variant="primary"
            leftIcon={<ExternalLink strokeWidth={1.75} />}
            loading={busy}
            disabled={disabled}
            onClick={() => void handleStartOAuth()}
          >
            {connection.status === "revoked" ? t("pcConnReauth") : t("pcConnOauthStart")}
          </Button>
        )}
      </div>

      {waiting && (
        <Banner
          tone="info"
          action={
            <div className="flex items-center gap-1.5">
              {lastAuthUrl && (
                <Button
                  size="xs"
                  variant="ghost"
                  leftIcon={<ExternalLink strokeWidth={1.75} />}
                  disabled={disabled || busy}
                  onClick={() => {
                    if (bridge?.isDesktop && bridge.openExternalUrl) {
                      void bridge.openExternalUrl(lastAuthUrl);
                    } else if (typeof window !== "undefined") {
                      window.open(lastAuthUrl, "_blank");
                    }
                  }}
                >
                  {locale === "zh-CN" ? "重新打开" : "Reopen"}
                </Button>
              )}
              <Button
                size="xs"
                variant="ghost"
                leftIcon={<X strokeWidth={1.75} />}
                disabled={disabled || busy}
                onClick={() => void handleCancelOAuth()}
              >
                {t("pcConnOauthCancel")}
              </Button>
            </div>
          }
        >
          {t("pcConnOauthWaiting")}
        </Banner>
      )}

      <div className="flex flex-wrap items-center gap-3">
        <button
          type="button"
          className="text-micro text-[var(--text-secondary)] hover:text-[var(--text-primary)] underline-offset-2 hover:underline"
          onClick={() => setShowManual((v) => !v)}
        >
          {t("pcConnOauthManualToggle")}
        </button>
        <button
          type="button"
          className="text-micro text-[var(--text-tertiary)] hover:text-[var(--text-primary)] underline-offset-2 hover:underline"
          onClick={() => setShowAdvanced((v) => !v)}
        >
          {t("pcConnOauthAdvancedToggle")}
        </button>
      </div>

      {showAdvanced && (
        <div className="space-y-2">
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-cid-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnOauthClientIdLabel")}
            </label>
            <input
              id={`oauth-cid-${connection.id}`}
              type="text"
              className="bs-plugin-conn-input"
              placeholder={t("pcConnOauthClientIdPlaceholder")}
              disabled={disabled || busy}
              value={clientId}
              onChange={(e) => setClientId(e.target.value)}
            />
          </div>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-ep-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnOauthEndpointLabel")}
            </label>
            <input
              id={`oauth-ep-${connection.id}`}
              type="url"
              className="bs-plugin-conn-input"
              disabled={disabled || busy}
              value={authEndpoint}
              onChange={(e) => setAuthEndpoint(e.target.value)}
            />
          </div>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-tep-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnOauthTokenEndpointLabel")}
            </label>
            <input
              id={`oauth-tep-${connection.id}`}
              type="url"
              className="bs-plugin-conn-input"
              disabled={disabled || busy}
              value={tokenEndpoint}
              onChange={(e) => setTokenEndpoint(e.target.value)}
            />
          </div>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-scope-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnOauthScopeLabel")}
            </label>
            <input
              id={`oauth-scope-${connection.id}`}
              type="text"
              className="bs-plugin-conn-input"
              disabled={disabled || busy}
              value={scope}
              onChange={(e) => setScope(e.target.value)}
            />
          </div>
        </div>
      )}

      {showManual && (
        <form className="space-y-2" onSubmit={(e) => void handleManualSubmit(e)} noValidate>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-manual-${connection.id}`}
              className="text-micro font-medium text-[var(--text-secondary)]"
            >
              {t("pcConnOauthManualUrlLabel")}
            </label>
            <input
              id={`oauth-manual-${connection.id}`}
              type="password"
              autoComplete="off"
              className="bs-plugin-conn-input"
              placeholder={t("pcConnOauthManualUrlPlaceholder")}
              disabled={disabled || busy}
              value={manualInput}
              onChange={(e) => setManualInput(e.target.value)}
            />
          </div>
          <div className="flex justify-end">
            <Button
              type="submit"
              size="xs"
              variant="secondary"
              loading={busy}
              disabled={disabled || !manualInput.trim()}
            >
              {t("pcConnOauthManualSubmit")}
            </Button>
          </div>
        </form>
      )}
      {toastPortal}
    </div>
  );
}
