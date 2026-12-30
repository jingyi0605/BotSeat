import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { ExternalLink, KeyRound, X } from "lucide-react";
import { Banner, Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { formatDesktopError, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  OAuthCallbackMode,
  PluginConnection,
  PluginConnectorSummary,
  PluginOAuthCallbackRequest,
  ResolvedOAuthCallbackMode,
} from "../../lib/types";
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

/** Returns true when the connector supports MCP OAuth 2.1 discovery & dynamic client registration. */
export function isDynamicOAuthConnector(connector: PluginConnectorSummary | null): boolean {
  if (!connector || connector.auth !== "oauth") return false;
  if (connector.oauth?.registration === "dynamic") return true;
  if (connector.oauth?.registration === "manual") return false;
  return connector.transport === "http" && (connector.setupFields?.length ?? 0) === 0;
}

function defaultOAuthEndpoint(pluginKey: string, connector: PluginConnectorSummary | null): string {
  if (connector?.oauth?.authorizationEndpoint) return connector.oauth.authorizationEndpoint;
  if (isGooglePlugin(pluginKey)) return GOOGLE_AUTHORIZATION_ENDPOINT;
  if (connector?.endpoint && !isDynamicOAuthConnector(connector)) {
    return `${connector.endpoint.replace(/\/+$/, "")}/authorize`;
  }
  return "";
}

function defaultTokenEndpoint(pluginKey: string, connector: PluginConnectorSummary | null): string {
  if (connector?.oauth?.tokenEndpoint) return connector.oauth.tokenEndpoint;
  if (isGooglePlugin(pluginKey)) return GOOGLE_TOKEN_ENDPOINT;
  return "";
}

function extractStoredClientId(values: Record<string, unknown>): string {
  for (const key of ["OAUTH_CLIENT_ID", "GOOGLE_CLIENT_ID", "ONEDRIVE_CLIENT_ID", "clientId"]) {
    const raw = values[key];
    if (typeof raw === "string" && raw.trim()) return raw.trim();
  }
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

  const isDynamicOAuth = isDynamicOAuthConnector(connector);
  const [waiting, setWaiting] = useState(connection.status === "needs_auth");
  const [desktopFlowId, setDesktopFlowId] = useState<string | null>(null);
  const [pendingState, setPendingState] = useState<string | null>(null);
  const [activeRedirectUri, setActiveRedirectUri] = useState<string | null>(null);
  const [activeCallbackMode, setActiveCallbackMode] = useState<ResolvedOAuthCallbackMode | null>(
    null,
  );
  const [lastAuthUrl, setLastAuthUrl] = useState<string | null>(null);
  const [showManual, setShowManual] = useState(false);
  const [manualInput, setManualInput] = useState("");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [copiedCallbackUrl, setCopiedCallbackUrl] = useState(false);
  const [callbackMode, setCallbackMode] = useState<OAuthCallbackMode>(
    () => connection.oauthCallbackMode ?? "auto",
  );
  const [loopbackPort, setLoopbackPort] = useState<number>(
    () => connection.oauthLoopbackPort ?? 0,
  );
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
      : defaultTokenEndpoint(connection.pluginKey, connector),
  );
  const [clientId, setClientId] = useState(() => extractStoredClientId(connection.values));
  const [scope, setScope] = useState(() =>
    typeof connection.values.OAUTH_SCOPE === "string" && connection.values.OAUTH_SCOPE
      ? connection.values.OAUTH_SCOPE
      : connector?.oauth?.scope || defaultOAuthScope(connection.pluginKey),
  );

  useEffect(() => {
    const storedCid = extractStoredClientId(connection.values);
    if (storedCid) {
      setClientId((prev) => (prev.trim() ? prev : storedCid));
    }
  }, [connection.values]);

  const mountedRef = useRef(true);
  const consumedStatesRef = useRef<Set<string>>(new Set());
  const activeFlowIdRef = useRef<string | null>(null);
  const persistedCallbackRef = useRef<{ mode: OAuthCallbackMode; port: number }>({
    mode: connection.oauthCallbackMode ?? "auto",
    port: connection.oauthLoopbackPort ?? 0,
  });
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (connection.oauthCallbackMode) {
      setCallbackMode(connection.oauthCallbackMode);
      persistedCallbackRef.current.mode = connection.oauthCallbackMode;
    }
  }, [connection.oauthCallbackMode]);

  useEffect(() => {
    if (typeof connection.oauthLoopbackPort === "number") {
      setLoopbackPort(connection.oauthLoopbackPort);
      persistedCallbackRef.current.port = connection.oauthLoopbackPort;
    }
  }, [connection.oauthLoopbackPort]);

  const isValidLoopbackPort = (port: number) =>
    port === 0 || (Number.isInteger(port) && port >= 1024 && port <= 65535);

  const persistCallbackSettings = useCallback(
    async (nextMode: OAuthCallbackMode, nextPort: number) => {
      if (!api?.savePluginConnectionConfiguration) return;
      const saved = await api.savePluginConnectionConfiguration(connection.id, {
        values: connection.values,
        secrets: {},
        oauthCallbackMode: nextMode,
        oauthLoopbackPort: nextPort,
      });
      persistedCallbackRef.current = {
        mode: saved.oauthCallbackMode ?? nextMode,
        port: saved.oauthLoopbackPort ?? nextPort,
      };
      if (!mountedRef.current) return;
      onConnectionUpdated({
        ...connection,
        status: saved.status,
        values: saved.values,
        secretsConfigured: saved.secretsConfigured,
        oauthCallbackMode: saved.oauthCallbackMode ?? nextMode,
        resolvedOAuthCallbackMode: saved.resolvedOAuthCallbackMode,
        oauthLoopbackPort: saved.oauthLoopbackPort ?? nextPort,
        manualCallbackUrl: saved.manualCallbackUrl ?? connection.manualCallbackUrl,
        callbackUrl: saved.callbackUrl ?? connection.callbackUrl,
      });
      onChanged?.();
    },
    [api, connection, onChanged, onConnectionUpdated],
  );

  useEffect(() => {
    if (connection.status === "needs_auth") {
      setWaiting(true);
    } else {
      setWaiting(false);
      setDesktopFlowId(null);
      setPendingState(null);
      setActiveRedirectUri(null);
      setActiveCallbackMode(null);
      setLastAuthUrl(null);
    }
  }, [connection.status]);

  const exchangeCallbackCode = useCallback(
    async (req: PluginOAuthCallbackRequest) => {
      if (!api?.completePluginOAuthCallback) return;
      if (req.state && consumedStatesRef.current.has(req.state)) return;
      if (req.state) consumedStatesRef.current.add(req.state);

      await run(connection.id, async () => {
        try {
          const res = await api.completePluginOAuthCallback!(connection.id, req);
          if (!mountedRef.current) return;
          setWaiting(false);
          setDesktopFlowId(null);
          setPendingState(null);
          setActiveRedirectUri(null);
          setActiveCallbackMode(null);
          setLastAuthUrl(null);
          if (res.connection) {
            onConnectionUpdated(res.connection);
          } else if (res.authenticated) {
            onConnectionUpdated({ ...connection, status: "ready", lastError: null });
          }
          if (res.authenticated) {
            showToast("success", t("pcConnOauthSuccess"));
          } else if (res.error) {
            showToast("danger", res.errorDescription || res.error);
          }
          onChanged?.();
        } catch (err) {
          // Re-check connection status on transport errors instead of re-submitting a single-use OAuth code.
          if (api.getPluginConnectionStatuses) {
            const statuses = await api
              .getPluginConnectionStatuses([connection.id])
              .catch(() => null);
            const current = statuses?.find((s) => s.id === connection.id);
            if (current?.status === "ready" && mountedRef.current) {
              setWaiting(false);
              setDesktopFlowId(null);
              setPendingState(null);
              setActiveRedirectUri(null);
              setActiveCallbackMode(null);
              setLastAuthUrl(null);
              onConnectionUpdated({ ...connection, status: "ready", lastError: null });
              showToast("success", t("pcConnOauthSuccess"));
              onChanged?.();
              return;
            }
          }
          if (mountedRef.current) {
            setWaiting(false);
            showToast("danger", formatDesktopError(err));
          }
        }
      });
    },
    [api, connection, onChanged, onConnectionUpdated, run, showToast, t],
  );

  // Desktop: listen for Tauri loopback / deep-link OAuth callback event (Spec 012 Task 5.3 C3)
  useEffect(() => {
    if (!bridge?.isDesktop || !bridge.subscribePluginOAuthResult) return;
    const unsub = bridge.subscribePluginOAuthResult((ev) => {
      const currentFlow = activeFlowIdRef.current ?? desktopFlowId;
      if (currentFlow) {
        if (ev.flowId !== currentFlow) return;
      } else if (ev.connectionId !== connection.id) {
        return;
      }

      // Clean cancellations (user cancel or force-replaced prior flow) must not pop an error toast
      // or clobber a newer flow.
      if (ev.status === "cancelled") {
        if (ev.flowId === currentFlow) {
          activeFlowIdRef.current = null;
          setDesktopFlowId(null);
        }
        return;
      }

      activeFlowIdRef.current = null;
      setDesktopFlowId(null);
      const stateToUse = ev.state || pendingState || "";
      const redirectUriToUse = ev.redirectUri || activeRedirectUri || undefined;
      if (ev.status === "timeout") {
        const stateToCancel = ev.state || pendingState || undefined;
        const redirectToCancel = ev.redirectUri || activeRedirectUri || undefined;
        if (api?.cancelPluginOAuth) {
          void api
            .cancelPluginOAuth(
              connection.id,
              stateToCancel || redirectToCancel
                ? {
                    state: stateToCancel,
                    redirectUri: redirectToCancel,
                  }
                : undefined,
            )
            .catch(() => {});
        }
        setWaiting(false);
        setPendingState(null);
        setActiveRedirectUri(null);
        setActiveCallbackMode(null);
        setLastAuthUrl(null);
        showToast("danger", ev.errorDescription || ev.error || t("pcConnOauthCancel"));
        return;
      }

      if (ev.ok && ev.code) {
        const callbackReq: PluginOAuthCallbackRequest = {
          state: stateToUse,
          code: ev.code,
        };
        if (redirectUriToUse) callbackReq.redirectUri = redirectUriToUse;
        if (activeCallbackMode === "desktop" || ev.redirectUri) {
          callbackReq.oauthCallbackMode = "desktop";
        }
        if (ev.iss) callbackReq.iss = ev.iss;
        void exchangeCallbackCode(callbackReq);
      } else if (ev.error) {
        if (stateToUse && ev.status === "denied") {
          void exchangeCallbackCode({
            state: stateToUse,
            error: ev.error,
            errorDescription: ev.errorDescription || undefined,
            redirectUri: redirectUriToUse,
            oauthCallbackMode: "desktop",
            iss: ev.iss || undefined,
          });
        } else {
          setWaiting(false);
          showToast("danger", ev.errorDescription || ev.error);
        }
      }
    });
    return () => unsub();
  }, [
    activeCallbackMode,
    activeRedirectUri,
    api,
    bridge,
    connection.id,
    desktopFlowId,
    exchangeCallbackCode,
    pendingState,
    showToast,
    t,
  ]);

  // Desktop deep-link fallback (`botseat://app/v1/oauth/callback`) when not already consumed by plugin_oauth
  useEffect(() => {
    if (!waiting || !pendingState || !bridge?.isDesktop || !bridge.subscribeDeepLink) return;
    const unsub = bridge.subscribeDeepLink((route) => {
      if (route.route !== "oAuthCallback") return;
      const state = route.state || "";
      if (!state || state !== pendingState) return;
      if (route.code) {
        void exchangeCallbackCode({
          state,
          code: route.code,
          redirectUri: activeRedirectUri || "botseat://app/v1/oauth/callback",
          oauthCallbackMode: "desktop",
          iss: route.iss || undefined,
        });
      } else if (route.error) {
        void exchangeCallbackCode({
          state,
          error: route.error,
          errorDescription: route.errorDescription || undefined,
          redirectUri: activeRedirectUri || "botseat://app/v1/oauth/callback",
          oauthCallbackMode: "desktop",
          iss: route.iss || undefined,
        });
      }
    });
    return () => unsub();
  }, [activeRedirectUri, bridge, exchangeCallbackCode, pendingState, waiting]);

  // Web: listen for same-origin `postMessage` from `/api/v0/plugin-oauth/callback` popup (P0-2)
  useEffect(() => {
    if (!waiting || !pendingState || typeof window === "undefined") return;
    const onMessage = (ev: MessageEvent) => {
      if (ev.origin !== window.location.origin) return;
      const data = ev.data as Record<string, unknown> | null;
      if (!data || data.type !== WEB_OAUTH_CALLBACK_MSG_TYPE) return;
      const state = typeof data.state === "string" ? data.state : "";
      const code = typeof data.code === "string" ? data.code : "";
      const error = typeof data.error === "string" ? data.error : "";
      const iss = typeof data.iss === "string" && data.iss ? data.iss : undefined;
      if (!state || state !== pendingState) return;
      if (code) {
        void exchangeCallbackCode({ state, code, ...(iss ? { iss } : {}) });
      } else if (error) {
        void exchangeCallbackCode({
          state,
          error,
          errorDescription:
            typeof data.errorDescription === "string" ? data.errorDescription : undefined,
          ...(iss ? { iss } : {}),
        });
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [waiting, pendingState, exchangeCallbackCode]);

  if (connector?.auth !== "oauth") {
    return null;
  }

  const isLoopbackWebOrigin =
    typeof window !== "undefined" &&
    (window.location.hostname === "localhost" ||
      window.location.hostname === "127.0.0.1" ||
      window.location.hostname === "[::1]");
  const webOriginSupportsServerCallback =
    typeof window !== "undefined" &&
    (window.location.protocol === "https:" || isLoopbackWebOrigin);
  const effectiveCallbackMode: ResolvedOAuthCallbackMode =
    callbackMode === "auto"
      ? bridge?.isDesktop && bridge.pluginOAuthStart
        ? "desktop"
        : webOriginSupportsServerCallback
          ? "server"
          : "manual"
      : callbackMode;

  const manualRedirectUri = connection.manualCallbackUrl || "http://127.0.0.1:42813/callback";
  const serverRedirectUri = defaultRedirectUri();
  const displayCallbackUrl =
    effectiveCallbackMode === "manual" ? manualRedirectUri : serverRedirectUri;
  const hasLocalAuthFlow = Boolean(lastAuthUrl || desktopFlowId || pendingState);

  const handleStartOAuth = async () => {
    if (!api?.startPluginOAuth || disabled || busy) return;

    const cleanClientId = clientId.trim();
    const cleanAuthEp = authEndpoint.trim();
    if (!isDynamicOAuth && (!cleanClientId || !cleanAuthEp)) {
      setShowAdvanced(true);
      showToast("info", t("pcConnOauthClientIdRequired"));
      return;
    }

    if (
      effectiveCallbackMode === "desktop" &&
      loopbackPort !== 0 &&
      (!Number.isInteger(loopbackPort) || loopbackPort < 1024 || loopbackPort > 65535)
    ) {
      setShowAdvanced(true);
      showToast("danger", t("pcConnOauthLoopbackPortInvalid"));
      return;
    }

    dismissToast();
    await run(connection.id, async () => {
      let startedFlowId: string | null = null;
      try {
        if (
          (callbackMode !== persistedCallbackRef.current.mode ||
            loopbackPort !== persistedCallbackRef.current.port) &&
          api.savePluginConnectionConfiguration
        ) {
          await persistCallbackSettings(callbackMode, loopbackPort);
          if (!mountedRef.current) return;
        }

        let redirectUri: string | undefined =
          effectiveCallbackMode === "desktop"
            ? undefined
            : effectiveCallbackMode === "manual"
              ? manualRedirectUri
              : serverRedirectUri;
        let clientState: string | undefined;

        // Desktop: start Tauri loopback listener first and pass its state + redirectUri to the
        // server with `oauthCallbackMode: "desktop"` so both sides verify the exact same state.
        if (effectiveCallbackMode === "desktop" && bridge?.isDesktop && bridge.pluginOAuthStart) {
          const validPort = loopbackPort >= 1024 ? loopbackPort : undefined;
          const localFlow = await bridge.pluginOAuthStart(
            authScope,
            connection.id,
            true,
            undefined,
            validPort,
          );
          redirectUri = localFlow.redirectUri;
          startedFlowId = localFlow.flowId;
          activeFlowIdRef.current = localFlow.flowId;
          clientState = localFlow.state;
        }

        const shouldForce = connection.status === "ready" || connection.status === "revoked";
        const startPayload = isDynamicOAuth
          ? {
              redirectUri,
              state: clientState,
              oauthCallbackMode: effectiveCallbackMode,
              force: shouldForce,
            }
          : {
              authorizationEndpoint: cleanAuthEp,
              tokenEndpoint: tokenEndpoint.trim() || undefined,
              clientId: cleanClientId,
              redirectUri,
              scope: scope.trim() || undefined,
              state: clientState,
              oauthCallbackMode: effectiveCallbackMode,
              force: shouldForce,
            };

        const started = await api.startPluginOAuth!(connection.id, startPayload);

        if (!mountedRef.current) {
          if (startedFlowId && bridge?.pluginOAuthCancel) {
            void bridge.pluginOAuthCancel(startedFlowId).catch(() => {});
          }
          return;
        }
        const resolvedMode = started.oauthCallbackMode ?? effectiveCallbackMode;
        activeFlowIdRef.current = startedFlowId;
        setDesktopFlowId(startedFlowId);
        setPendingState(started.state || clientState || null);
        setActiveRedirectUri(started.redirectUri || redirectUri || null);
        setActiveCallbackMode(resolvedMode);
        setLastAuthUrl(started.authorizationUrl || null);
        setWaiting(true);
        if (resolvedMode === "manual") {
          setShowManual(true);
        }
        onConnectionUpdated({ ...connection, status: "needs_auth", lastError: null });
        onChanged?.();

        // Manual callback mode stays in BotSeat until the user reads the copy/paste steps
        // and clicks to open the browser in a fresh user gesture (matching OutcomeGo).
        if (started.authorizationUrl && resolvedMode !== "manual") {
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
          activeFlowIdRef.current = null;
          setDesktopFlowId(null);
          setActiveRedirectUri(null);
          setActiveCallbackMode(null);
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
        const flowToCancel = activeFlowIdRef.current ?? desktopFlowId;
        activeFlowIdRef.current = null;
        if (flowToCancel && bridge?.pluginOAuthCancel) {
          await bridge.pluginOAuthCancel(flowToCancel).catch(() => {});
        }
        await api.cancelPluginOAuth!(
          connection.id,
          pendingState || activeRedirectUri
            ? {
                state: pendingState || undefined,
                redirectUri: activeRedirectUri || undefined,
              }
            : undefined,
        );
        if (!mountedRef.current) return;
        setWaiting(false);
        setDesktopFlowId(null);
        setPendingState(null);
        setActiveRedirectUri(null);
        setActiveCallbackMode(null);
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
        // Safari may copy loopback callback URLs without the `http://` prefix;
        // normalize them before parsing manual OAuth callbacks.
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
        {(!waiting || !hasLocalAuthFlow) && (
          <Button
            size="xs"
            variant={connection.status === "ready" ? "secondary" : "primary"}
            leftIcon={<ExternalLink strokeWidth={1.75} />}
            loading={busy}
            disabled={disabled}
            onClick={() => void handleStartOAuth()}
          >
            {connection.status === "revoked" || connection.status === "ready"
              ? t("pcConnReauth")
              : t("pcConnOauthStart")}
          </Button>
        )}
      </div>

      {isDynamicOAuth && connection.status !== "ready" && (!waiting || !hasLocalAuthFlow) && (
        <p className="text-micro text-[var(--text-secondary)]">{t("pcConnOauthDynamicHint")}</p>
      )}

      {waiting && hasLocalAuthFlow && (
        <Banner
          tone="info"
          action={
            <div className="flex items-center gap-1.5">
              {lastAuthUrl && (
                <Button
                  size="xs"
                  variant={activeCallbackMode === "manual" ? "primary" : "ghost"}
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
                  {activeCallbackMode === "manual" ? t("pcConnOauthStart") : t("pcConnOauthReopen")}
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
          {isDynamicOAuth ? t("pcConnOauthCallbackToggle") : t("pcConnOauthAdvancedToggle")}
        </button>
      </div>

      {showAdvanced && (
        <div className="space-y-2">
          {!isDynamicOAuth && (
            <>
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
            </>
          )}
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`oauth-cb-mode-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnOauthCallbackModeLabel")}
            </label>
            <select
              id={`oauth-cb-mode-${connection.id}`}
              className="bs-plugin-conn-input"
              disabled={disabled || busy}
              value={callbackMode}
              onChange={(e) => {
                const nextMode = e.target.value as OAuthCallbackMode;
                setCallbackMode(nextMode);
                if (
                  isValidLoopbackPort(loopbackPort) &&
                  api?.savePluginConnectionConfiguration &&
                  !disabled &&
                  !busy
                ) {
                  void run(connection.id, async () => {
                    try {
                      await persistCallbackSettings(nextMode, loopbackPort);
                    } catch (err) {
                      if (mountedRef.current) {
                        showToast("danger", formatDesktopError(err));
                      }
                    }
                  });
                }
              }}
            >
              <option value="auto">{t("pcConnOauthCallbackModeAuto")}</option>
              <option value="desktop">{t("pcConnOauthCallbackModeDesktop")}</option>
              <option value="server">{t("pcConnOauthCallbackModeServer")}</option>
              <option value="manual">{t("pcConnOauthCallbackModeManual")}</option>
            </select>
          </div>
          {(callbackMode === "desktop" || effectiveCallbackMode === "desktop") && (
            <div className="bs-plugin-conn-field">
              <label
                htmlFor={`oauth-port-${connection.id}`}
                className="text-micro text-[var(--text-secondary)]"
              >
                {t("pcConnOauthLoopbackPortLabel")}
              </label>
              <input
                id={`oauth-port-${connection.id}`}
                type="number"
                min={0}
                max={65535}
                className="bs-plugin-conn-input"
                disabled={disabled || busy}
                value={loopbackPort}
                onChange={(e) => {
                  const parsed = Number.parseInt(e.target.value, 10);
                  setLoopbackPort(Number.isFinite(parsed) && parsed >= 0 ? parsed : 0);
                }}
                onBlur={() => {
                  if (
                    (loopbackPort !== persistedCallbackRef.current.port ||
                      callbackMode !== persistedCallbackRef.current.mode) &&
                    isValidLoopbackPort(loopbackPort) &&
                    api?.savePluginConnectionConfiguration &&
                    !disabled &&
                    !busy
                  ) {
                    void run(connection.id, async () => {
                      try {
                        await persistCallbackSettings(callbackMode, loopbackPort);
                      } catch (err) {
                        if (mountedRef.current) {
                          showToast("danger", formatDesktopError(err));
                        }
                      }
                    });
                  }
                }}
              />
            </div>
          )}
          {effectiveCallbackMode !== "desktop" && (
            <div className="bs-plugin-conn-field">
              <label
                htmlFor={`oauth-cb-url-${connection.id}`}
                className="text-micro text-[var(--text-secondary)]"
              >
                {t("pcConnOauthCallbackUrlLabel")}
              </label>
              <div className="flex items-center gap-2">
                <input
                  id={`oauth-cb-url-${connection.id}`}
                  type="text"
                  readOnly
                  className="bs-plugin-conn-input min-w-0 flex-1"
                  value={displayCallbackUrl}
                />
                <Button
                  size="xs"
                  variant="secondary"
                  type="button"
                  onClick={() => {
                    void navigator.clipboard?.writeText(displayCallbackUrl).then(() => {
                      setCopiedCallbackUrl(true);
                      window.setTimeout(() => setCopiedCallbackUrl(false), 1800);
                    });
                  }}
                >
                  {copiedCallbackUrl ? t("pcConnOauthCopied") : t("pcConnOauthCopy")}
                </Button>
              </div>
            </div>
          )}
        </div>
      )}

      {showManual && (
        <form className="space-y-2" onSubmit={(e) => void handleManualSubmit(e)} noValidate>
          {(activeCallbackMode === "manual" || effectiveCallbackMode === "manual") && (
            <p className="text-micro text-[var(--text-secondary)]">
              {t("pcConnOauthManualStepsHint")}
            </p>
          )}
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
