import {
  createContext,
  createElement,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type { DemoWorkspaceApi } from "../lib/demo-adapter";
import {
  BotSeatApiError,
  HttpWorkspaceApi,
  type EnterpriseInstanceProvisionStatus,
  type WorkspaceApi,
} from "../lib/api-client";
import {
  buildAuthScope,
  hostBridge,
  normalizeServerOrigin,
  forgetSpace,
  rememberSpace,
  resolveApiBaseUrl,
  type HostBridge,
  type SavedSpace,
} from "../lib/host-bridge";
import { clearWorkspaceCacheForScope } from "../lib/workspace-cache";
import {
  readCachedEnterpriseBranding,
  writeCachedEnterpriseBranding,
} from "../lib/enterprise-branding";
import type {
  AuthConfigResponse,
  ConnectionMode,
  EnterpriseBrandingProfile,
  SavedConnectionProfile,
  SpaceKind,
  UserSummary,
} from "../lib/types";

/**
 * Demo Mode is opt-in and strictly separated from the production bundle:
 * enabled in local dev/test, via `VITE_ENABLE_DEMO=true`, or `?demo=1`.
 */
export function isDemoModeAvailable(): boolean {
  if (import.meta.env.DEV || import.meta.env.VITE_ENABLE_DEMO === "true") {
    return true;
  }
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    return params.get("demo") === "1";
  }
  return false;
}

const AUTO_RECONNECT_INTERVAL_MS = 1_500;

const INSTANCE_UNASSIGNED_TEXT =
  /No enterprise employee instance is currently assigned to your account|No active employee instance is bound|当前账号尚未分配企业员工实例/i;

/**
 * Returns true when an enterprise Hub error indicates that the authenticated
 * employee has not yet been assigned an active enterprise employee instance.
 */
export function isEmployeeInstanceUnassignedError(err: unknown): boolean {
  if (!err || typeof err !== "object") {
    return false;
  }
  const code =
    "code" in err && typeof (err as { code?: unknown }).code === "string"
      ? (err as { code: string }).code.trim().toLowerCase()
      : "";
  const details =
    "details" in err && (err as { details?: unknown }).details && typeof (err as { details?: unknown }).details === "object"
      ? ((err as { details: Record<string, unknown> }).details)
      : null;
  const hubCode =
    details && typeof details.hubErrorCode === "string"
      ? details.hubErrorCode.trim().toLowerCase()
      : "";
  if (
    code === "employee_instance_unassigned" ||
    code === "instance_unassigned" ||
    code === "employee_instance_unbound" ||
    hubCode === "instance_unassigned" ||
    hubCode === "employee_instance_unassigned"
  ) {
    return true;
  }
  const message =
    "message" in err && typeof (err as { message?: unknown }).message === "string"
      ? (err as { message: string }).message
      : "";
  return INSTANCE_UNASSIGNED_TEXT.test(message);
}

function isAuthRejectionError(err: unknown): boolean {
  if (!(err instanceof BotSeatApiError)) {
    return false;
  }
  return (
    err.status === 401 ||
    err.code === "unauthorized" ||
    err.code === "invalid_credentials" ||
    err.code === "enterprise_session_revoked" ||
    err.code === "enterprise_member_blocked"
  );
}

function isTransientConnectionError(err: unknown): boolean {
  if (err instanceof BotSeatApiError) {
    return err.status === 0 || err.status >= 500 || err.code === "network_unreachable";
  }
  return true;
}

export type AuthPhase =
  | "checking"
  | "welcome"
  | "credentials"
  | "setup"
  | "enterprise_paused_offline"
  | "enterprise_instance_provisioning"
  | "enterprise_instance_unassigned"
  | "authenticated";

export interface ActiveSession {
  mode: ConnectionMode;
  serverUrl: string;
  spaceKind: SpaceKind;
  enterpriseId?: string | null;
  enterpriseName?: string | null;
  branding?: EnterpriseBrandingProfile | null;
  token: string | null;
  authScope: string;
  user: UserSummary | null;
  authMode: "required" | "disabled";
}

export interface AuthContextValue {
  phase: AuthPhase;
  session: ActiveSession | null;
  probedConfig: AuthConfigResponse | null;
  probedServerUrl: string;
  pendingUser: UserSummary | null;
  provisionStatus: EnterpriseInstanceProvisionStatus | null;
  errorCode: string | null;
  errorMessage: string | null;
  busy: boolean;
  enterprisePaused: boolean;
  api: WorkspaceApi | null;
  bridge: HostBridge;
  isHostedWeb: boolean;
  demoModeAvailable: boolean;
  probeServer: (serverUrl: string, expectedSpace?: SpaceKind) => Promise<void>;
  retryRestore: () => Promise<void>;
  refreshProvisionStatus: (autoStart?: boolean) => Promise<void>;
  signIn: (username: string, password: string, setupCode?: string) => Promise<void>;
  enterDemoMode: (spaceKind: SpaceKind) => Promise<void>;
  signOut: () => Promise<void>;
  savedSpaces: SavedSpace[];
  switchSpace: (target: SavedSpace) => Promise<"expired" | "failed" | void>;
  /** Forgets a saved space other than the active one, including its locally stored credential. */
  removeSpace: (target: SavedSpace) => Promise<void>;
  switchServer: () => void;
  resetToWelcome: () => void;
  setEnterprisePaused: (paused: boolean) => void;
  markEnterpriseInstanceUnassigned: (err: unknown) => void;
  handleUnauthorized: () => void;
  /**
   * Defer automatic sign-out on 401 while an action that intentionally invalidates the session
   * (replacing server data) still needs to show its result.
   */
  holdUnauthorized: (hold: boolean) => void;
  /** Merge profile edits (display name / avatar) into the active session and saved profile. */
  updateSessionUser: (patch: Partial<UserSummary>) => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export interface AuthProviderProps {
  children: ReactNode;
  bridge?: HostBridge;
  createHttpApi?: (baseUrl: string, getToken: () => string | null, onUnauthorized: () => void) => WorkspaceApi;
}

export function AuthProvider({ children, bridge = hostBridge, createHttpApi }: AuthProviderProps) {
  const [phase, setPhase] = useState<AuthPhase>("checking");
  const [session, setSession] = useState<ActiveSession | null>(null);
  const [probedConfig, setProbedConfig] = useState<AuthConfigResponse | null>(null);
  const [probedServerUrl, setProbedServerUrl] = useState<string>("");
  const [pendingUser, setPendingUser] = useState<UserSummary | null>(null);
  const [provisionStatus, setProvisionStatus] = useState<EnterpriseInstanceProvisionStatus | null>(
    null,
  );
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const provisionContextRef = useRef<{
    serverUrl: string;
    config: AuthConfigResponse;
    token: string;
    user: UserSummary | null;
  } | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [enterprisePaused, setEnterprisePaused] = useState(false);
  const [demoApis, setDemoApis] = useState<Partial<Record<SpaceKind, DemoWorkspaceApi>>>({});

  const [savedSpaces, setSavedSpaces] = useState<SavedSpace[]>([]);
  const sessionRef = useRef<ActiveSession | null>(null);
  const authGenRef = useRef(0);
  const restoreInFlightRef = useRef<Promise<void> | null>(null);

  sessionRef.current = session;

  const demoModeAvailable = isDemoModeAvailable();

  const makeLiveApi = useCallback(
    (baseUrl: string, onUnauthorized: () => void, token: string | null = null): WorkspaceApi => {
      // Each client stays bound to its own server's credential, including during a switch.
      const getToken = () => token;
      return createHttpApi
        ? createHttpApi(baseUrl, getToken, onUnauthorized)
        : new HttpWorkspaceApi({ baseUrl, getToken, onUnauthorized });
    },
    [createHttpApi],
  );

  const verifySession = useCallback(
    async (serverUrl: string, token: string, spaceKind?: SpaceKind): Promise<UserSummary> => {
      const liveApi = makeLiveApi(serverUrl, () => {}, token);
      const { workspace } = await liveApi.getClientBootstrap();
      const base: UserSummary = {
        id: workspace.userId,
        username: workspace.username,
        displayName: workspace.displayName?.trim() || null,
        email: workspace.email?.trim() || null,
        avatarUrl: workspace.avatarUrl ?? null,
      };
      if (spaceKind === "enterprise" && liveApi.getAuthSession) {
        const authSession = await liveApi.getAuthSession().catch(() => null);
        const hubUser = authSession?.user;
        if (hubUser) {
          return {
            id: hubUser.id || base.id,
            username: hubUser.username || base.username,
            displayName: hubUser.displayName?.trim() || base.displayName || null,
            email: hubUser.email?.trim() || base.email || null,
            avatarUrl: hubUser.avatarUrl ?? base.avatarUrl ?? null,
          };
        }
      }
      return base;
    },
    [makeLiveApi],
  );

  const checkEnterpriseProvisioning = useCallback(
    async (params: {
      serverUrl: string;
      config: AuthConfigResponse;
      token: string;
      user: UserSummary | null;
      autoStart: boolean;
      gen: number;
    }): Promise<"ready" | "handled"> => {
      const { serverUrl, config, token, user, autoStart, gen } = params;
      if (config.space.spaceKind !== "enterprise") return "ready";
      const liveApi = makeLiveApi(serverUrl, () => {}, token);
      if (!liveApi.getEnterpriseInstanceProvisionStatus) return "ready";

      const status = await liveApi.getEnterpriseInstanceProvisionStatus(autoStart);
      if (gen !== authGenRef.current) return "handled";
      if (!status || status.state === "READY" || status.bound) {
        provisionContextRef.current = null;
        setProvisionStatus(null);
        return "ready";
      }

      const pendingProfile: SavedConnectionProfile = {
        serverUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: config.space.enterpriseId ?? null,
        enterpriseName: config.space.enterpriseName ?? null,
        mode: "live",
        authMode: config.mode,
        user,
      };
      if (!bridge.isHostedWeb) setSavedSpaces(rememberSpace(pendingProfile));
      bridge.writeLastProfile(pendingProfile);
      setProbedConfig(config);
      setProbedServerUrl(serverUrl);
      setEnterprisePaused(false);
      setPendingUser(user);
      setSession(null);
      sessionRef.current = null;
      if (bridge.isDesktop) {
        void bridge.stopHostBridge?.().catch(() => {});
      }

      if (status.state === "PROVISIONING" || status.state === "FAILED") {
        provisionContextRef.current = { serverUrl, config, token, user };
        setProvisionStatus(status);
        setErrorCode(status.state === "FAILED" ? "instance_provision_failed" : null);
        setErrorMessage(status.errorMessage ?? status.task?.errorMessage ?? null);
        setPhase("enterprise_instance_provisioning");
        return "handled";
      }

      provisionContextRef.current = null;
      setProvisionStatus(null);
      setErrorCode("employee_instance_unassigned");
      setErrorMessage(null);
      setPhase("enterprise_instance_unassigned");
      return "handled";
    },
    [bridge, makeLiveApi],
  );

  const readStoredSessionToken = useCallback(
    async (params: {
      spaceKind: SpaceKind;
      serverUrl: string;
      enterpriseId?: string | null;
      userId?: string | null;
    }): Promise<{ token: string | null; scope: string }> => {
      const sessionScope = buildAuthScope({
        spaceKind: params.spaceKind,
        serverUrl: params.serverUrl,
        enterpriseId: params.enterpriseId,
        userId: "session",
      });
      const sessionToken = await bridge.readAuthToken(sessionScope).catch(() => null);
      if (sessionToken) {
        return { token: sessionToken, scope: sessionScope };
      }
      if (params.userId && params.userId !== "session") {
        const userScope = buildAuthScope({
          spaceKind: params.spaceKind,
          serverUrl: params.serverUrl,
          enterpriseId: params.enterpriseId,
          userId: params.userId,
        });
        const userToken = await bridge.readAuthToken(userScope).catch(() => null);
        if (userToken) {
          return { token: userToken, scope: userScope };
        }
      }
      return { token: null, scope: sessionScope };
    },
    [bridge],
  );

  const clearStoredScopes = useCallback(
    async (scopes: Iterable<string>) => {
      const unique = new Set(scopes);
      for (const scope of unique) {
        try {
          await bridge.clearAuthToken(scope);
        } catch {
          // Ignore keyring cleanup errors during forced sign-out
        }
      }
    },
    [bridge],
  );

  const endSession = useCallback(
    async (reason: "signOut" | "unauthorized" | "crossTab", signOutApi?: WorkspaceApi | null) => {
      authGenRef.current += 1;
      const active = sessionRef.current;
      // Detach before revocation can trigger 401s from pending workspace requests.
      sessionRef.current = null;
      setErrorCode(reason === "unauthorized" ? "unauthorized" : null);
      setErrorMessage(null);
      setPendingUser(null);
      setBusy(false);
      setEnterprisePaused(false);
      setSession(null);
      setDemoApis({});
      if (bridge.isDesktop) {
        void bridge.stopHostBridge?.().catch(() => {});
      }
      if (reason !== "crossTab" && active?.mode === "live") {
        setPhase("checking");
        if (signOutApi) {
          try {
            await signOutApi.signOut();
          } catch {
            // Local sign-out must still complete when the server is offline.
          }
        }
        // Clear BOTH the user-partitioned scope and the server-level `"session"` scope
        // so desktop Keyring never resurrects an expired/signed-out credential on next probe.
        const sessionScope = buildAuthScope({
          spaceKind: active.spaceKind,
          serverUrl: active.serverUrl,
          enterpriseId: active.enterpriseId,
          userId: "session",
        });
        await clearStoredScopes([active.authScope, sessionScope]);
        clearWorkspaceCacheForScope(active.authScope);
        if (sessionScope !== active.authScope) {
          clearWorkspaceCacheForScope(sessionScope);
        }
      }
      const needsLogin = active?.mode === "live" && active.authMode === "required";
      setPhase(bridge.isHostedWeb || needsLogin || reason === "unauthorized" ? "credentials" : "welcome");
    },
    [bridge, clearStoredScopes],
  );

  const scope = session?.authScope;
  const unauthorizedHeldRef = useRef(false);
  const holdUnauthorized = useCallback((hold: boolean) => {
    unauthorizedHeldRef.current = hold;
  }, []);
  const handleUnauthorized = useCallback(() => {
    if (unauthorizedHeldRef.current) return;
    if (!scope || sessionRef.current?.authScope !== scope) return;
    void endSession("unauthorized");
  }, [endSession, scope]);

  // Profile edits must not recreate the client and restart the profile fetch.
  const demoSpace = session?.mode === "demo" ? session.spaceKind : null;
  const serverUrl = session?.serverUrl ?? probedServerUrl;
  const token = session?.token ?? null;
  const api = useMemo<WorkspaceApi | null>(() => {
    if (demoSpace) return demoApis[demoSpace] ?? null;
    return serverUrl ? makeLiveApi(serverUrl, handleUnauthorized, token) : null;
  }, [demoSpace, demoApis, serverUrl, token, makeLiveApi, handleUnauthorized]);

  const activateAuthenticatedSession = useCallback(
    async (params: {
      mode: ConnectionMode;
      serverUrl: string;
      config: AuthConfigResponse;
      token: string | null;
      user: UserSummary | null;
      persistToken: boolean;
    }) => {
      const spaceKind = params.config.space.spaceKind;
      const authScope = buildAuthScope({
        spaceKind,
        serverUrl: params.serverUrl,
        enterpriseId: params.config.space.enterpriseId,
        userId: params.user?.id ?? "session",
      });

      // Strict space isolation: clear any stale enterprise pause flag before entering new space
      setEnterprisePaused(false);

      if (params.persistToken && params.mode === "live" && params.token) {
        try {
          await bridge.writeAuthToken(authScope, params.token);
        } catch {
          // Keep in-memory token if OS keyring/storage rejects
        }
      }

      // Demo spaces must never replace the last real server on the sign-in screen.
      if (params.mode === "live") {
        const profile: SavedConnectionProfile = {
          serverUrl: params.serverUrl,
          connectToEnterprise: spaceKind === "enterprise",
          spaceKind,
          enterpriseId: params.config.space.enterpriseId ?? null,
          enterpriseName: params.config.space.enterpriseName ?? null,
          mode: params.mode,
          authMode: params.config.mode,
          user: params.user,
        };
        if (!bridge.isHostedWeb) setSavedSpaces(rememberSpace(profile));
        bridge.writeLastProfile(profile);

        setProbedConfig(params.config);
        setProbedServerUrl(params.serverUrl);

        if (bridge.isDesktop && params.serverUrl) {
          void bridge
            .configureHostBridge?.({
              serverUrl: params.serverUrl,
              spaceKind,
              token: params.token,
            })
            .catch(() => {});
        }
      }
      const enterpriseId = params.config.space.enterpriseId ?? null;
      let resolvedBranding: EnterpriseBrandingProfile | null = null;
      if (spaceKind === "enterprise") {
        if (params.config.branding !== undefined) {
          resolvedBranding = params.config.branding?.enabled ? params.config.branding : null;
          writeCachedEnterpriseBranding(enterpriseId, resolvedBranding);
        } else {
          resolvedBranding = readCachedEnterpriseBranding(enterpriseId);
        }
      }
      setSession({
        mode: params.mode,
        serverUrl: params.serverUrl,
        spaceKind,
        enterpriseId,
        enterpriseName: params.config.space.enterpriseName ?? null,
        branding: resolvedBranding,
        token: params.token,
        authScope,
        user: params.user,
        authMode: params.config.mode,
      });
      setPendingUser(null);
      setErrorCode(null);
      setErrorMessage(null);
      setPhase("authenticated");
    },
    [bridge],
  );

  const resolveServerUrl = useCallback(
    (rawUrl: string): string =>
      bridge.isHostedWeb ? resolveApiBaseUrl(rawUrl) : normalizeServerOrigin(rawUrl),
    [bridge.isHostedWeb],
  );

  const probeServer = useCallback(
    async (rawServerUrl: string, expectedSpace?: SpaceKind) => {
      const resolvedUrl = resolveServerUrl(rawServerUrl);
      if (!resolvedUrl || (!resolvedUrl.startsWith("http://") && !resolvedUrl.startsWith("https://"))) {
        setErrorCode("invalid_url");
        setErrorMessage("Please enter a valid http:// or https:// URL");
        return;
      }

      const gen = authGenRef.current;
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);

      try {
        // Pass a no-op onUnauthorized during probe so 401 token checks are handled locally.
        const probeApi = makeLiveApi(resolvedUrl, () => {});
        const config = await probeApi.getAuthConfig();
        if (gen !== authGenRef.current) return;

        if (expectedSpace && config.space.spaceKind !== expectedSpace) {
          setErrorCode("space_mismatch");
          return;
        }

        setProbedConfig(config);
        setProbedServerUrl(resolvedUrl);
        setPendingUser(null);

        if (config.mode === "disabled") {
          await activateAuthenticatedSession({
            mode: "live",
            serverUrl: resolvedUrl,
            config,
            token: null,
            user: null,
            persistToken: false,
          });
          return;
        }

        if (config.space.spaceKind === "personal" && config.ownerSetup) {
          setPhase("setup");
          return;
        }

        // Check existing saved credential for this space scope
        const { token: storedToken, scope: tokenScope } = await readStoredSessionToken({
          spaceKind: config.space.spaceKind,
          serverUrl: resolvedUrl,
          enterpriseId: config.space.enterpriseId,
        });
        if (gen !== authGenRef.current) return;

        if (storedToken) {
          try {
            const provOutcome = await checkEnterpriseProvisioning({
              serverUrl: resolvedUrl,
              config,
              token: storedToken,
              user: null,
              autoStart: true,
              gen,
            });
            if (gen !== authGenRef.current || provOutcome === "handled") return;
            const user = await verifySession(resolvedUrl, storedToken, config.space.spaceKind);
            if (gen !== authGenRef.current) return;
            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config,
              token: storedToken,
              user,
              persistToken: false,
            });
            return;
          } catch (err) {
            if (gen !== authGenRef.current) return;
            if (isAuthRejectionError(err)) {
              await clearStoredScopes([tokenScope]);
            } else if (
              config.space.spaceKind === "enterprise" &&
              isEmployeeInstanceUnassignedError(err)
            ) {
              setEnterprisePaused(false);
              setPendingUser(null);
              setErrorCode("employee_instance_unassigned");
              setErrorMessage(err instanceof Error ? err.message : null);
              setPhase("enterprise_instance_unassigned");
              return;
            } else {
              // Preserve the saved credential during transient 5xx/network errors.
              if (config.space.spaceKind === "enterprise") {
                setErrorCode(err instanceof BotSeatApiError ? err.code : "network_unreachable");
                setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
                setPhase("enterprise_paused_offline");
                return;
              }
              await activateAuthenticatedSession({
                mode: "live",
                serverUrl: resolvedUrl,
                config,
                token: storedToken,
                user: null,
                persistToken: false,
              });
              return;
            }
          }
        }

        setPhase("credentials");
      } catch (err) {
        if (gen !== authGenRef.current) return;
        if (err instanceof BotSeatApiError) {
          setErrorCode(err.code);
          setErrorMessage(err.message);
        } else {
          setErrorCode("network_unreachable");
          setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
        }
      } finally {
        if (gen === authGenRef.current) {
          setBusy(false);
        }
      }
    },
    [
      activateAuthenticatedSession,
      clearStoredScopes,
      makeLiveApi,
      readStoredSessionToken,
      resolveServerUrl,
      verifySession,
    ],
  );

  const readHostedSavedProfile = useCallback(
    (origin: string): SavedConnectionProfile | null => {
      const saved = bridge.readLastProfile();
      if (!saved || saved.mode !== "live" || !saved.serverUrl) {
        return null;
      }
      return normalizeServerOrigin(saved.serverUrl) === origin ? saved : null;
    },
    [bridge],
  );

  /**
   * Restores the last logged-in space automatically on launch (or reconnect).
   * Used on Desktop and for same-origin Hosted Web sessions that have previously signed in.
   * - Online + valid credential (or disabled auth): enters `authenticated` directly.
   * - Personal space offline/5xx with saved credential: preserves offline tolerance, enters
   *   `authenticated` so WorkspaceProvider hydrates local cache, retries bootstrap, and
   *   shows only the top disconnect banner until synced.
   * - Enterprise space offline/5xx with saved credential: fails closed into
   *   `enterprise_paused_offline` (never falls back to personal) and auto-retries until Hub recovers.
   * - Explicit 401/revocation: clears the stale token and opens `credentials` for that server.
   * - Signed out (no saved token & auth required): lands on `welcome` (Desktop) or `credentials` (Hosted Web).
   */
  const restoreSavedProfile = useCallback(
    async (saved: SavedConnectionProfile, options?: { silentIfSignedOut?: boolean }) => {
      if (restoreInFlightRef.current) {
        return restoreInFlightRef.current;
      }

      const task = (async () => {
        const gen = authGenRef.current;
        const resolvedUrl = resolveServerUrl(saved.serverUrl);
        if (!resolvedUrl || (!resolvedUrl.startsWith("http://") && !resolvedUrl.startsWith("https://"))) {
          if (gen === authGenRef.current) {
            setPhase(bridge.isHostedWeb ? "credentials" : "welcome");
          }
          return;
        }

        const expectedSpace: SpaceKind =
          saved.spaceKind === "enterprise" || saved.connectToEnterprise ? "enterprise" : "personal";
        setProbedServerUrl(resolvedUrl);

        const initialStored = await readStoredSessionToken({
          spaceKind: expectedSpace,
          serverUrl: resolvedUrl,
          enterpriseId: saved.enterpriseId,
          userId: saved.user?.id,
        });
        if (gen !== authGenRef.current) return;

        setBusy(true);
        try {
          const probeApi = makeLiveApi(resolvedUrl, () => {});
          const config = await probeApi.getAuthConfig();
          if (gen !== authGenRef.current) return;

          if (!bridge.isHostedWeb && config.space.spaceKind !== expectedSpace) {
            setErrorCode("space_mismatch");
            setErrorMessage(null);
            setPhase("welcome");
            return;
          }

          setProbedConfig(config);
          setProbedServerUrl(resolvedUrl);

          if (config.mode === "disabled" && config.space.spaceKind === "personal") {
            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config,
              token: null,
              user: null,
              persistToken: false,
            });
            return;
          }

          if (config.space.spaceKind === "personal" && config.ownerSetup) {
            setErrorCode(null);
            setErrorMessage(null);
            setPhase("setup");
            return;
          }

          // On Hosted Web, if the same-origin server switched space kinds, never reuse a token from the old kind.
          const spaceKindChangedOnSameOrigin =
            bridge.isHostedWeb && config.space.spaceKind !== expectedSpace;

          // Re-check token with the authoritative enterpriseId returned by `/api/auth/config`
          const stored = spaceKindChangedOnSameOrigin
            ? { token: null, scope: "" }
            : initialStored.token
              ? initialStored
              : await readStoredSessionToken({
                  spaceKind: config.space.spaceKind,
                  serverUrl: resolvedUrl,
                  enterpriseId: config.space.enterpriseId,
                  userId: saved.user?.id,
                });
          if (gen !== authGenRef.current) return;

          if (!stored.token) {
            setPendingUser(null);
            setErrorCode(null);
            setErrorMessage(null);
            setPhase(!bridge.isHostedWeb && options?.silentIfSignedOut ? "welcome" : "credentials");
            return;
          }

          try {
            const provOutcome = await checkEnterpriseProvisioning({
              serverUrl: resolvedUrl,
              config,
              token: stored.token,
              user: saved.user ?? null,
              autoStart: true,
              gen,
            });
            if (gen !== authGenRef.current || provOutcome === "handled") return;
            const user = await verifySession(resolvedUrl, stored.token, config.space.spaceKind);
            if (gen !== authGenRef.current) return;
            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config,
              token: stored.token,
              user,
              persistToken: false,
            });
            return;
          } catch (err) {
            if (gen !== authGenRef.current) return;
            if (isAuthRejectionError(err)) {
              const sessionScope = buildAuthScope({
                spaceKind: config.space.spaceKind,
                serverUrl: resolvedUrl,
                enterpriseId: config.space.enterpriseId,
                userId: "session",
              });
              await clearStoredScopes([stored.scope, sessionScope]);
              setPendingUser(null);
              setErrorCode("unauthorized");
              setErrorMessage(null);
              setPhase("credentials");
              return;
            }

            if (
              config.space.spaceKind === "enterprise" &&
              isEmployeeInstanceUnassignedError(err)
            ) {
              setEnterprisePaused(false);
              setPendingUser(saved.user ?? null);
              setErrorCode("employee_instance_unassigned");
              setErrorMessage(err instanceof Error ? err.message : null);
              setPhase("enterprise_instance_unassigned");
              return;
            }

            // Transient outage during bootstrap verification: keep stored credential intact
            if (config.space.spaceKind === "enterprise") {
              setErrorCode(err instanceof BotSeatApiError ? err.code : "network_unreachable");
              setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
              setPhase("enterprise_paused_offline");
              return;
            }

            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config,
              token: stored.token,
              user: saved.user ?? null,
              persistToken: false,
            });
            return;
          }
        } catch (err) {
          if (gen !== authGenRef.current) return;
          if (isAuthRejectionError(err)) {
            if (initialStored.token) {
              await clearStoredScopes([initialStored.scope]);
            }
            setPendingUser(null);
            setErrorCode(err instanceof BotSeatApiError ? err.code : "unauthorized");
            setErrorMessage(err instanceof Error ? err.message : null);
            setPhase("credentials");
            return;
          }

          const hasSavedCredentials =
            Boolean(initialStored.token) ||
            (expectedSpace === "personal" && saved.authMode === "disabled");

          if (!hasSavedCredentials) {
            if (bridge.isHostedWeb) {
              if (err instanceof BotSeatApiError) {
                setErrorCode(err.code);
                setErrorMessage(err.message);
              } else {
                setErrorCode("network_unreachable");
                setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
              }
              setPhase("credentials");
            } else {
              // Signed-out desktop user: stay cleanly on welcome without showing an unexpected offline error
              setErrorCode(null);
              setErrorMessage(null);
              setPhase("welcome");
            }
            return;
          }

          if (isTransientConnectionError(err)) {
            if (expectedSpace === "enterprise") {
              setErrorCode(err instanceof BotSeatApiError ? err.code : "network_unreachable");
              setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
              setPhase("enterprise_paused_offline");
              return;
            }

            const fallbackConfig: AuthConfigResponse = {
              mode: saved.authMode ?? "required",
              serverKind: "personal",
              space: { spaceKind: "personal" },
            };
            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config: fallbackConfig,
              token: initialStored.token,
              user: saved.user ?? null,
              persistToken: false,
            });
            return;
          }

          setErrorCode(err instanceof BotSeatApiError ? err.code : "network_unreachable");
          setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
          setPhase(bridge.isHostedWeb ? "credentials" : "welcome");
        } finally {
          if (gen === authGenRef.current) {
            setBusy(false);
          }
        }
      })().finally(() => {
        restoreInFlightRef.current = null;
      });

      restoreInFlightRef.current = task;
      return task;
    },
    [
      activateAuthenticatedSession,
      bridge.isHostedWeb,
      clearStoredScopes,
      makeLiveApi,
      readStoredSessionToken,
      resolveServerUrl,
      verifySession,
    ],
  );

  const retryRestore = useCallback(async () => {
    if (bridge.isHostedWeb) {
      const origin = resolveApiBaseUrl("");
      if (origin && (origin.startsWith("http://") || origin.startsWith("https://"))) {
        const saved = readHostedSavedProfile(origin);
        if (saved) {
          await restoreSavedProfile(saved, { silentIfSignedOut: false });
        } else {
          await probeServer(origin);
        }
      }
      return;
    }
    const saved = bridge.readLastProfile();
    const savedMatchesProbed =
      saved &&
      saved.mode === "live" &&
      saved.serverUrl &&
      (!probedServerUrl ||
        normalizeServerOrigin(saved.serverUrl) === normalizeServerOrigin(probedServerUrl)) &&
      (!probedConfig ||
        (saved.spaceKind === "enterprise" || saved.connectToEnterprise ? "enterprise" : "personal") ===
          probedConfig.space.spaceKind);
    if (savedMatchesProbed) {
      await restoreSavedProfile(saved, { silentIfSignedOut: false });
      return;
    }
    if (probedServerUrl) {
      await probeServer(probedServerUrl, probedConfig?.space.spaceKind);
    }
  }, [
    bridge,
    probeServer,
    probedConfig,
    probedServerUrl,
    readHostedSavedProfile,
    restoreSavedProfile,
  ]);

  const signIn = useCallback(
    async (username: string, password: string, setupCode?: string) => {
      if (!probedConfig || !probedServerUrl) {
        setErrorCode("missing_server");
        return;
      }
      authGenRef.current += 1;
      const gen = authGenRef.current;
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);

      try {
        const loginApi = makeLiveApi(probedServerUrl, handleUnauthorized);
        const res = phase === "setup" && setupCode
          ? await loginApi.login(username, password, "setup", setupCode)
          : await loginApi.login(username, password, phase === "setup" ? "setup" : "login");
        if (gen !== authGenRef.current) return;
        const sessionScope = buildAuthScope({
          spaceKind: probedConfig.space.spaceKind,
          serverUrl: probedServerUrl,
          enterpriseId: probedConfig.space.enterpriseId,
          userId: "session",
        });
        // Persist under unified server session scope so probe and sign-out/401 operate on the exact same key
        await bridge.writeAuthToken(sessionScope, res.token).catch(() => {});

        if (probedConfig.space.spaceKind === "enterprise") {
          try {
            const provOutcome = await checkEnterpriseProvisioning({
              serverUrl: probedServerUrl,
              config: { ...probedConfig, ownerSetup: undefined },
              token: res.token,
              user: res.user,
              autoStart: true,
              gen,
            });
            if (gen !== authGenRef.current || provOutcome === "handled") return;
            await verifySession(probedServerUrl, res.token);
            if (gen !== authGenRef.current) return;
          } catch (verifyErr) {
            if (gen !== authGenRef.current) return;
            if (isEmployeeInstanceUnassignedError(verifyErr)) {
              const pendingProfile: SavedConnectionProfile = {
                serverUrl: probedServerUrl,
                connectToEnterprise: true,
                spaceKind: "enterprise",
                enterpriseId: probedConfig.space.enterpriseId ?? null,
                enterpriseName: probedConfig.space.enterpriseName ?? null,
                mode: "live",
                authMode: probedConfig.mode,
                user: res.user,
              };
              if (!bridge.isHostedWeb) setSavedSpaces(rememberSpace(pendingProfile));
              bridge.writeLastProfile(pendingProfile);
              setEnterprisePaused(false);
              setPendingUser(res.user);
              setErrorCode("employee_instance_unassigned");
              setErrorMessage(verifyErr instanceof Error ? verifyErr.message : null);
              setPhase("enterprise_instance_unassigned");
              return;
            }
            if (isAuthRejectionError(verifyErr)) {
              await clearStoredScopes([sessionScope]);
              if (gen !== authGenRef.current) return;
              setPendingUser(null);
              setErrorCode(verifyErr instanceof BotSeatApiError ? verifyErr.code : "unauthorized");
              setErrorMessage(verifyErr instanceof Error ? verifyErr.message : "Sign-in failed");
              return;
            }
          }
        }

        await activateAuthenticatedSession({
          mode: "live",
          serverUrl: probedServerUrl,
          config: { ...probedConfig, ownerSetup: undefined },
          token: res.token,
          user: res.user,
          persistToken: false,
        });
      } catch (err) {
        if (gen !== authGenRef.current) return;
        if (err instanceof BotSeatApiError) {
          if (err.code === "owner_already_exists") {
            setProbedConfig({ ...probedConfig, ownerSetup: undefined });
            setPhase("credentials");
          }
          setErrorCode(err.status === 401 ? "invalid_credentials" : err.code);
          setErrorMessage(err.message);
        } else {
          setErrorCode("network_unreachable");
          setErrorMessage(err instanceof Error ? err.message : "Sign-in failed");
        }
      } finally {
        if (gen === authGenRef.current) {
          setBusy(false);
        }
      }
    },
    [
      activateAuthenticatedSession,
      bridge,
      clearStoredScopes,
      handleUnauthorized,
      makeLiveApi,
      phase,
      probedConfig,
      probedServerUrl,
      verifySession,
    ],
  );

  const enterDemoMode = useCallback(
    async (spaceKind: SpaceKind) => {
      if (!demoModeAvailable || sessionRef.current?.spaceKind === spaceKind) {
        return;
      }
      authGenRef.current += 1;
      const gen = authGenRef.current;
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);
      try {
        // Dynamically chunk DemoWorkspaceApi out of the default production entry bundle
        const { DemoWorkspaceApi } = await import("../lib/demo-adapter");
        if (gen !== authGenRef.current) return;
        const demoApi = demoApis[spaceKind] ?? new DemoWorkspaceApi(spaceKind);
        const config = await demoApi.getAuthConfig();
        const loginRes = await demoApi.login(spaceKind === "enterprise" ? "zhoumingyuan" : "jackson");
        if (gen !== authGenRef.current) return;
        const demoUrl =
          spaceKind === "enterprise" ? "https://hub.xinghe.demo" : "http://127.0.0.1:8787";
        setDemoApis((prev) => ({ ...prev, [spaceKind]: demoApi }));
        await activateAuthenticatedSession({
          mode: "demo",
          serverUrl: demoUrl,
          config,
          token: loginRes.token,
          user: loginRes.user,
          persistToken: false,
        });
      } finally {
        if (gen === authGenRef.current) {
          setBusy(false);
        }
      }
    },
    [activateAuthenticatedSession, demoApis, demoModeAvailable],
  );

  const signOut = useCallback(async () => {
    const active = sessionRef.current;
    if (!active) {
      if (!probedServerUrl || !probedConfig) return;
      authGenRef.current += 1;
      const gen = authGenRef.current;
      setBusy(true);
      try {
        const spaceKind = probedConfig.space.spaceKind;
        const stored = await readStoredSessionToken({
          spaceKind,
          serverUrl: probedServerUrl,
          enterpriseId: probedConfig.space.enterpriseId,
          userId: pendingUser?.id,
        });
        if (stored.token) {
          try {
            await makeLiveApi(probedServerUrl, () => {}, stored.token).signOut();
          } catch {
            // Local sign-out must still complete if Hub is unreachable.
          }
        }
        const sessionScope = buildAuthScope({
          spaceKind,
          serverUrl: probedServerUrl,
          enterpriseId: probedConfig.space.enterpriseId,
          userId: "session",
        });
        const scopes = [sessionScope, stored.scope];
        if (pendingUser?.id) {
          scopes.push(
            buildAuthScope({
              spaceKind,
              serverUrl: probedServerUrl,
              enterpriseId: probedConfig.space.enterpriseId,
              userId: pendingUser.id,
            }),
          );
        }
        await clearStoredScopes(scopes);
        for (const s of scopes) {
          clearWorkspaceCacheForScope(s);
        }
        const saved = bridge.readLastProfile();
        if (
          saved &&
          saved.mode === "live" &&
          saved.serverUrl &&
          normalizeServerOrigin(saved.serverUrl) === normalizeServerOrigin(probedServerUrl)
        ) {
          bridge.writeLastProfile({
            serverUrl: saved.serverUrl,
            connectToEnterprise: saved.connectToEnterprise,
            spaceKind: saved.spaceKind,
            enterpriseId: saved.enterpriseId ?? null,
            enterpriseName: saved.enterpriseName ?? null,
            mode: saved.mode,
          });
        }
        if (gen !== authGenRef.current) return;
        setPendingUser(null);
        setErrorCode(null);
        setErrorMessage(null);
        setEnterprisePaused(false);
        setPhase("credentials");
      } finally {
        if (gen === authGenRef.current) {
          setBusy(false);
        }
      }
      return;
    }
    if (active.mode === "live") {
      // Keep the server address for "Last used", but clear cached user/authMode so next launch stays signed out.
      const saved = bridge.readLastProfile();
      if (
        saved &&
        saved.mode === "live" &&
        saved.serverUrl &&
        normalizeServerOrigin(saved.serverUrl) === normalizeServerOrigin(active.serverUrl)
      ) {
        bridge.writeLastProfile({
          serverUrl: saved.serverUrl,
          connectToEnterprise: saved.connectToEnterprise,
          spaceKind: saved.spaceKind,
          enterpriseId: saved.enterpriseId ?? null,
          enterpriseName: saved.enterpriseName ?? null,
          mode: saved.mode,
        });
      }
    }
    await endSession("signOut", api);
  }, [
    api,
    bridge,
    clearStoredScopes,
    endSession,
    makeLiveApi,
    pendingUser?.id,
    probedConfig,
    probedServerUrl,
    readStoredSessionToken,
  ]);

  const updateSessionUser = useCallback(
    (patch: Partial<UserSummary>) => {
      const current = sessionRef.current;
      if (!current?.user) return;
      const nextUser: UserSummary = { ...current.user, ...patch };
      const next: ActiveSession = { ...current, user: nextUser };
      sessionRef.current = next;
      setSession(next);
      if (current.mode === "live") {
        const saved = bridge.readLastProfile();
        if (saved && saved.mode === "live" && saved.user?.id === nextUser.id) {
          bridge.writeLastProfile({ ...saved, user: nextUser });
        }
      }
    },
    [bridge],
  );

  const switchSpace = useCallback<AuthContextValue["switchSpace"]>(async (target) => {
    const active = sessionRef.current;
    if (busy || bridge.isHostedWeb || active?.mode !== "live" || active.serverUrl === target.serverUrl) return;

    const gen = ++authGenRef.current;
    setBusy(true);
    try {
      const { serverUrl, spaceKind } = target;
      const config = await makeLiveApi(serverUrl, () => {}).getAuthConfig();
      if (gen !== authGenRef.current) return;
      if (config.space.spaceKind !== spaceKind) return "failed";
      if (spaceKind === "enterprise" && (config.space.enterpriseId ?? null) !== (target.enterpriseId ?? null)) {
        return "failed";
      }
      if (config.ownerSetup) return "expired";

      let token: string | null = null;
      let user: UserSummary | null = null;
      if (config.mode !== "disabled" || spaceKind === "enterprise") {
        const stored = await readStoredSessionToken(target);
        if (gen !== authGenRef.current) return;
        if (!stored.token) return "expired";
        token = stored.token;
        try {
          if (spaceKind === "enterprise") {
            const provOutcome = await checkEnterpriseProvisioning({
              serverUrl,
              config,
              token,
              user: null,
              autoStart: true,
              gen,
            });
            if (gen !== authGenRef.current || provOutcome === "handled") return;
          }
          user = await verifySession(serverUrl, token, spaceKind);
        } catch (err) {
          if (gen !== authGenRef.current) return;
          if (spaceKind === "enterprise" && isEmployeeInstanceUnassignedError(err)) {
            const pendingProfile: SavedConnectionProfile = {
              serverUrl,
              connectToEnterprise: true,
              spaceKind: "enterprise",
              enterpriseId: config.space.enterpriseId ?? null,
              enterpriseName: config.space.enterpriseName ?? null,
              mode: "live",
              authMode: config.mode,
              user: null,
            };
            if (!bridge.isHostedWeb) setSavedSpaces(rememberSpace(pendingProfile));
            bridge.writeLastProfile(pendingProfile);
            setProbedConfig(config);
            setProbedServerUrl(serverUrl);
            setPendingUser(null);
            setEnterprisePaused(false);
            setSession(null);
            sessionRef.current = null;
            setErrorCode("employee_instance_unassigned");
            setErrorMessage(err instanceof Error ? err.message : null);
            setPhase("enterprise_instance_unassigned");
            return;
          }
          if (!isAuthRejectionError(err)) return "failed";
          await clearStoredScopes([stored.scope]);
          return "expired";
        }
      }
      if (gen !== authGenRef.current) return;
      await activateAuthenticatedSession({ mode: "live", serverUrl, config, token, user, persistToken: false });
    } catch {
      return "failed";
    } finally {
      if (gen === authGenRef.current) setBusy(false);
    }
  }, [
    activateAuthenticatedSession, bridge.isHostedWeb, busy, clearStoredScopes,
    makeLiveApi, readStoredSessionToken, verifySession,
  ]);

  const removeSpace = useCallback<AuthContextValue["removeSpace"]>(async (target) => {
    const active = sessionRef.current;
    if (bridge.isHostedWeb || active?.mode !== "live") return;
    if (normalizeServerOrigin(active.serverUrl) === normalizeServerOrigin(target.serverUrl)) return;
    setSavedSpaces(forgetSpace(target.serverUrl));
    const scopes = [buildAuthScope({ ...target, userId: "session" })];
    if (target.userId) scopes.push(buildAuthScope(target));
    await clearStoredScopes(scopes);
    scopes.forEach(clearWorkspaceCacheForScope);
  }, [bridge.isHostedWeb, clearStoredScopes]);

  const markEnterpriseInstanceUnassigned = useCallback(
    (err: unknown) => {
      const active = sessionRef.current;
      authGenRef.current += 1;
      sessionRef.current = null;
      setPendingUser(active?.user ?? null);
      setEnterprisePaused(false);
      setSession(null);
      setDemoApis({});
      if (bridge.isDesktop) {
        void bridge.stopHostBridge?.().catch(() => {});
      }
      setErrorCode("employee_instance_unassigned");
      setErrorMessage(err instanceof Error ? err.message : null);
      setPhase("enterprise_instance_unassigned");
    },
    [bridge],
  );

  const switchServer = useCallback(() => {
    authGenRef.current += 1;
    sessionRef.current = null;
    provisionContextRef.current = null;
    setProvisionStatus(null);
    setPendingUser(null);
    setEnterprisePaused(false);
    setSession(null);
    setDemoApis({});
    setErrorCode(null);
    setErrorMessage(null);
    setPhase(bridge.isHostedWeb ? "credentials" : "welcome");
  }, [bridge.isHostedWeb]);

  const resetToWelcome = useCallback(() => {
    authGenRef.current += 1;
    setPendingUser(null);
    setErrorCode(null);
    setErrorMessage(null);
    setEnterprisePaused(false);
    setPhase(bridge.isHostedWeb ? "credentials" : "welcome");
  }, [bridge.isHostedWeb]);

  const handleEnterpriseConnectDeepLink = useCallback(
    async (rawHubUrl: string) => {
      if (bridge.isHostedWeb) return;
      const resolvedUrl = resolveServerUrl(rawHubUrl);
      if (
        !resolvedUrl ||
        (!resolvedUrl.startsWith("http://") && !resolvedUrl.startsWith("https://"))
      ) {
        return;
      }
      const current = sessionRef.current;
      if (
        current?.mode === "live" &&
        current.spaceKind === "enterprise" &&
        resolveServerUrl(current.serverUrl) === resolvedUrl
      ) {
        return;
      }
      switchServer();
      setProbedServerUrl(resolvedUrl);
      await probeServer(resolvedUrl, "enterprise");
    },
    [bridge.isHostedWeb, probeServer, resolveServerUrl, switchServer],
  );

  // Initial bootstrap: Hosted Web auto-probes same-origin; Desktop automatically restores
  // and signs into the last logged-in live space (never silently enters demo mode).
  useEffect(() => {
    let active = true;
    const init = async () => {
      if (bridge.isHostedWeb) {
        const origin = resolveApiBaseUrl("");
        if (origin && (origin.startsWith("http://") || origin.startsWith("https://"))) {
          const saved = readHostedSavedProfile(origin);
          if (saved) {
            await restoreSavedProfile(saved, { silentIfSignedOut: false });
          } else {
            await probeServer(origin);
          }
          if (active && sessionRef.current === null) {
            setPhase((prev) => (prev === "checking" ? "credentials" : prev));
          }
          return;
        }
      }

      if (!bridge.isHostedWeb && bridge.takePendingDeepLink) {
        const pendingEnterprise = await bridge
          .takePendingDeepLink((r) => r.route === "enterpriseConnect")
          .catch(() => null);
        if (
          active &&
          pendingEnterprise?.route === "enterpriseConnect" &&
          pendingEnterprise.hubUrl
        ) {
          await handleEnterpriseConnectDeepLink(pendingEnterprise.hubUrl);
          return;
        }
      }

      const saved = bridge.readLastProfile();
      if (saved && saved.mode === "live" && saved.serverUrl) {
        await restoreSavedProfile(saved, { silentIfSignedOut: true });
        if (active && sessionRef.current === null) {
          setPhase((prev) => (prev === "checking" ? "welcome" : prev));
        }
        return;
      }
      if (active) {
        setPhase("welcome");
      }
    };
    void init();

    const unsubCrossTab = bridge.subscribeCrossTabSignOut(() => {
      void endSession("crossTab");
    });

    const unsubDeepLink = bridge.isHostedWeb
      ? undefined
      : bridge.subscribeDeepLink?.((route) => {
          if (route.route === "enterpriseConnect" && route.hubUrl) {
            void handleEnterpriseConnectDeepLink(route.hubUrl);
          }
        });

    return () => {
      active = false;
      unsubCrossTab();
      unsubDeepLink?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Auto-reconnect loop when Enterprise Hub is offline at startup or Hosted Web initial probe failed.
  useEffect(() => {
    const shouldAutoReconnectEnterprise = phase === "enterprise_paused_offline";
    const shouldAutoReconnectHosted =
      bridge.isHostedWeb && !probedConfig && phase !== "authenticated" && phase !== "checking";

    if (!shouldAutoReconnectEnterprise && !shouldAutoReconnectHosted) {
      return;
    }

    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const clearTimer = () => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    };

    const scheduleNext = () => {
      if (cancelled) return;
      clearTimer();
      timer = setTimeout(() => {
        timer = null;
        void runAttempt();
      }, AUTO_RECONNECT_INTERVAL_MS);
    };

    const runAttempt = async () => {
      if (cancelled) return;
      await retryRestore();
      if (!cancelled) {
        scheduleNext();
      }
    };

    const nudge = () => {
      if (cancelled) return;
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      clearTimer();
      void runAttempt();
    };

    scheduleNext();
    window.addEventListener("online", nudge);
    window.addEventListener("focus", nudge);
    document.addEventListener("visibilitychange", nudge);

    return () => {
      cancelled = true;
      clearTimer();
      window.removeEventListener("online", nudge);
      window.removeEventListener("focus", nudge);
      document.removeEventListener("visibilitychange", nudge);
    };
  }, [bridge.isHostedWeb, phase, probedConfig, retryRestore]);

  const refreshProvisionStatus = useCallback(
    async (autoStart = false) => {
      const ctx = provisionContextRef.current;
      if (!ctx) {
        await retryRestore();
        return;
      }
      const gen = authGenRef.current;
      setBusy(true);
      try {
        const liveApi = makeLiveApi(ctx.serverUrl, () => {}, ctx.token);
        if (!liveApi.getEnterpriseInstanceProvisionStatus) {
          await retryRestore();
          return;
        }
        const status = await liveApi.getEnterpriseInstanceProvisionStatus(autoStart);
        if (gen !== authGenRef.current) return;
        if (!status || status.state === "READY" || status.bound) {
          const verifiedUser = await verifySession(ctx.serverUrl, ctx.token, ctx.config.space.spaceKind);
          if (gen !== authGenRef.current) return;
          await activateAuthenticatedSession({
            mode: "live",
            serverUrl: ctx.serverUrl,
            config: ctx.config,
            token: ctx.token,
            user: verifiedUser,
            persistToken: false,
          });
          provisionContextRef.current = null;
          setProvisionStatus(null);
          return;
        }
        if (status.state === "PROVISIONING" || status.state === "FAILED") {
          setProvisionStatus(status);
          setErrorCode(status.state === "FAILED" ? "instance_provision_failed" : null);
          setErrorMessage(status.errorMessage ?? status.task?.errorMessage ?? null);
          setPhase("enterprise_instance_provisioning");
          return;
        }
        provisionContextRef.current = null;
        setProvisionStatus(null);
        setErrorCode("employee_instance_unassigned");
        setPhase("enterprise_instance_unassigned");
      } catch (err) {
        if (gen !== authGenRef.current) return;
        if (isAuthRejectionError(err)) {
          provisionContextRef.current = null;
          setProvisionStatus(null);
          setPhase("credentials");
        }
      } finally {
        if (gen === authGenRef.current) setBusy(false);
      }
    },
    [activateAuthenticatedSession, makeLiveApi, retryRestore, verifySession],
  );

  // Auto-poll Hub live provisioning status every 1.5s while instance is being created or woken
  useEffect(() => {
    if (phase !== "enterprise_instance_provisioning") return;
    if (provisionStatus?.state !== "PROVISIONING") return;
    const ctx = provisionContextRef.current;
    if (!ctx) return;

    let cancelled = false;
    let inFlight = false;
    const timer = window.setInterval(() => {
      if (cancelled || inFlight) return;
      const liveApi = makeLiveApi(ctx.serverUrl, () => {}, ctx.token);
      if (!liveApi.getEnterpriseInstanceProvisionStatus) return;
      inFlight = true;
      const gen = authGenRef.current;
      void liveApi
        .getEnterpriseInstanceProvisionStatus(false)
        .then(async (status) => {
          if (cancelled || gen !== authGenRef.current) return;
          if (!status || status.state === "READY" || status.bound) {
            // Keep `provisionStatus` intact until session verification and activation complete;
            // clearing it early changes `provisionStatus?.state`, triggering effect cleanup
            // (`cancelled = true`) and permanently stranding the user on the provisioning screen.
            try {
              const verifiedUser = await verifySession(ctx.serverUrl, ctx.token, ctx.config.space.spaceKind);
              if (cancelled || gen !== authGenRef.current) return;
              await activateAuthenticatedSession({
                mode: "live",
                serverUrl: ctx.serverUrl,
                config: ctx.config,
                token: ctx.token,
                user: verifiedUser,
                persistToken: false,
              });
              provisionContextRef.current = null;
              setProvisionStatus(null);
            } catch {
              // Next tick or manual refresh can retry verification without losing context
            }
            return;
          }
          if (status.state === "PROVISIONING" || status.state === "FAILED") {
            setProvisionStatus(status);
            setErrorCode(status.state === "FAILED" ? "instance_provision_failed" : null);
            setErrorMessage(status.errorMessage ?? status.task?.errorMessage ?? null);
            return;
          }
          provisionContextRef.current = null;
          setProvisionStatus(null);
          setErrorCode("employee_instance_unassigned");
          setPhase("enterprise_instance_unassigned");
        })
        .catch(() => {})
        .finally(() => {
          inFlight = false;
        });
    }, 1500);

    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [activateAuthenticatedSession, makeLiveApi, phase, provisionStatus?.state, verifySession]);

  const value = useMemo<AuthContextValue>(
    () => ({
      phase,
      session,
      probedConfig,
      probedServerUrl,
      pendingUser,
      provisionStatus,
      errorCode,
      errorMessage,
      busy,
      enterprisePaused,
      api,
      bridge,
      isHostedWeb: bridge.isHostedWeb,
      demoModeAvailable,
      probeServer,
      retryRestore,
      refreshProvisionStatus,
      signIn,
      enterDemoMode,
      signOut,
      savedSpaces,
      switchSpace,
      removeSpace,
      switchServer,
      resetToWelcome,
      setEnterprisePaused,
      markEnterpriseInstanceUnassigned,
      handleUnauthorized,
      holdUnauthorized,
      updateSessionUser,
    }),
    [
      phase,
      session,
      probedConfig,
      probedServerUrl,
      pendingUser,
      provisionStatus,
      errorCode,
      errorMessage,
      busy,
      enterprisePaused,
      api,
      bridge,
      demoModeAvailable,
      probeServer,
      retryRestore,
      refreshProvisionStatus,
      signIn,
      enterDemoMode,
      signOut,
      savedSpaces,
      switchSpace,
      removeSpace,
      switchServer,
      resetToWelcome,
      markEnterpriseInstanceUnassigned,
      handleUnauthorized,
      holdUnauthorized,
      updateSessionUser,
    ],
  );

  // Reset all workspace state, including drafts, when moving between spaces.
  const key = session?.authScope;
  return createElement(AuthContext.Provider, { value, key }, children);
}

export function useOptionalAuth(): AuthContextValue | null {
  return useContext(AuthContext);
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error("useAuth must be used within AuthProvider");
  }
  return ctx;
}
