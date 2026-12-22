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
import { BotSeatApiError, HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import {
  buildAuthScope,
  hostBridge,
  normalizeServerOrigin,
  resolveApiBaseUrl,
  type HostBridge,
} from "../lib/host-bridge";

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
import type {
  AuthConfigResponse,
  ConnectionMode,
  SavedConnectionProfile,
  SpaceKind,
  UserSummary,
} from "../lib/types";

export type AuthPhase = "checking" | "welcome" | "credentials" | "setup" | "authenticated";

export interface ActiveSession {
  mode: ConnectionMode;
  serverUrl: string;
  spaceKind: SpaceKind;
  enterpriseId?: string | null;
  enterpriseName?: string | null;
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
  connectToEnterprise: boolean;
  errorCode: string | null;
  errorMessage: string | null;
  busy: boolean;
  enterprisePaused: boolean;
  api: WorkspaceApi | null;
  bridge: HostBridge;
  isHostedWeb: boolean;
  demoModeAvailable: boolean;
  probeServer: (serverUrl: string, connectToEnterprise: boolean) => Promise<void>;
  signIn: (username: string, password: string) => Promise<void>;
  enterDemoMode: (spaceKind: SpaceKind) => Promise<void>;
  signOut: () => Promise<void>;
  resetToWelcome: () => void;
  setEnterprisePaused: (paused: boolean) => void;
  handleUnauthorized: () => void;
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
  const [connectToEnterprise, setConnectToEnterprise] = useState(false);
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [enterprisePaused, setEnterprisePaused] = useState(false);
  const [demoApis, setDemoApis] = useState<Partial<Record<SpaceKind, DemoWorkspaceApi>>>({});

  const tokenRef = useRef<string | null>(null);
  const sessionRef = useRef<ActiveSession | null>(null);
  sessionRef.current = session;
  tokenRef.current = session?.token ?? null;

  const demoModeAvailable = isDemoModeAvailable();

  const makeLiveApi = useCallback(
    (baseUrl: string, onUnauthorized: () => void): WorkspaceApi => {
      if (createHttpApi) {
        return createHttpApi(baseUrl, () => tokenRef.current, onUnauthorized);
      }
      return new HttpWorkspaceApi({
        baseUrl,
        getToken: () => tokenRef.current,
        onUnauthorized,
      });
    },
    [createHttpApi],
  );

  const clearSessionInMemory = useCallback(async (clearStoredToken: boolean) => {
    const active = sessionRef.current;
    tokenRef.current = null;
    setEnterprisePaused(false);
    setSession(null);
    setDemoApis({});
    if (clearStoredToken && active && active.mode === "live") {
      // Clear BOTH the user-partitioned scope and the server-level `"session"` scope
      // so desktop Keyring never resurrects an expired/signed-out credential on next probe.
      const sessionScope = buildAuthScope({
        spaceKind: active.spaceKind,
        serverUrl: active.serverUrl,
        enterpriseId: active.enterpriseId,
        userId: "session",
      });
      const scopesToClear = new Set([active.authScope, sessionScope]);
      for (const scope of scopesToClear) {
        try {
          await bridge.clearAuthToken(scope);
        } catch {
          // Ignore keyring cleanup errors during forced sign-out
        }
      }
    }
    if (bridge.isHostedWeb) {
      setPhase("credentials");
    } else {
      setPhase("welcome");
    }
  }, [bridge]);

  const handleUnauthorized = useCallback(() => {
    setErrorCode("unauthorized");
    setErrorMessage(null);
    void clearSessionInMemory(true);
  }, [clearSessionInMemory]);

  const api = useMemo<WorkspaceApi | null>(() => {
    if (session?.mode === "demo") {
      return demoApis[session.spaceKind] ?? null;
    }
    if (session) {
      return makeLiveApi(session.serverUrl, handleUnauthorized);
    }
    if (probedServerUrl) {
      return makeLiveApi(probedServerUrl, handleUnauthorized);
    }
    return null;
  }, [session, demoApis, probedServerUrl, makeLiveApi, handleUnauthorized]);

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
      tokenRef.current = params.token;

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
        };
        bridge.writeLastProfile(profile);

        setProbedConfig(params.config);
        setProbedServerUrl(params.serverUrl);
        setConnectToEnterprise(spaceKind === "enterprise");
      }
      setSession({
        mode: params.mode,
        serverUrl: params.serverUrl,
        spaceKind,
        enterpriseId: params.config.space.enterpriseId ?? null,
        enterpriseName: params.config.space.enterpriseName ?? null,
        token: params.token,
        authScope,
        user: params.user,
        authMode: params.config.mode,
      });
      setErrorCode(null);
      setErrorMessage(null);
      setPhase("authenticated");
    },
    [bridge],
  );

  const probeServer = useCallback(
    async (rawServerUrl: string, wantEnterprise: boolean) => {
      const resolvedUrl = resolveApiBaseUrl(rawServerUrl);
      if (!resolvedUrl || (!resolvedUrl.startsWith("http://") && !resolvedUrl.startsWith("https://"))) {
        setErrorCode("invalid_url");
        setErrorMessage("Please enter a valid http:// or https:// URL");
        return;
      }

      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);

      try {
        const probeApi = makeLiveApi(resolvedUrl, handleUnauthorized);
        const config = await probeApi.getAuthConfig();

        // Enforce explicit personal/enterprise separation on desktop welcome flow
        if (!bridge.isHostedWeb) {
          if (wantEnterprise && config.space.spaceKind !== "enterprise") {
            setErrorCode("space_mismatch_enterprise");
            return;
          }
          if (!wantEnterprise && config.space.spaceKind === "enterprise") {
            setErrorCode("space_mismatch_personal");
            return;
          }
        }

        setProbedConfig(config);
        setProbedServerUrl(resolvedUrl);
        setConnectToEnterprise(config.space.spaceKind === "enterprise");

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
        const authScope = buildAuthScope({
          spaceKind: config.space.spaceKind,
          serverUrl: resolvedUrl,
          enterpriseId: config.space.enterpriseId,
          userId: "session",
        });
        const storedToken = await bridge.readAuthToken(authScope).catch(() => null);
        if (storedToken) {
          tokenRef.current = storedToken;
          try {
            const snap = await probeApi.getClientBootstrap();
            await activateAuthenticatedSession({
              mode: "live",
              serverUrl: resolvedUrl,
              config,
              token: storedToken,
              user: {
                id: snap.workspace.userId,
                username: snap.workspace.username,
              },
              persistToken: false,
            });
            return;
          } catch {
            tokenRef.current = null;
            await bridge.clearAuthToken(authScope).catch(() => {});
          }
        }

        setPhase("credentials");
      } catch (err) {
        if (err instanceof BotSeatApiError) {
          setErrorCode(err.code);
          setErrorMessage(err.message);
        } else {
          setErrorCode("network_unreachable");
          setErrorMessage(err instanceof Error ? err.message : "Failed to connect");
        }
      } finally {
        setBusy(false);
      }
    },
    [activateAuthenticatedSession, bridge, handleUnauthorized, makeLiveApi],
  );

  const signIn = useCallback(
    async (username: string, password: string) => {
      if (!probedConfig || !probedServerUrl) {
        setErrorCode("missing_server");
        return;
      }
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);

      try {
        const loginApi = makeLiveApi(probedServerUrl, handleUnauthorized);
        const res = await loginApi.login(username, password, phase === "setup" ? "setup" : "login");
        const sessionScope = buildAuthScope({
          spaceKind: probedConfig.space.spaceKind,
          serverUrl: probedServerUrl,
          enterpriseId: probedConfig.space.enterpriseId,
          userId: "session",
        });
        // Persist under unified server session scope so probe and sign-out/401 operate on the exact same key
        await bridge.writeAuthToken(sessionScope, res.token).catch(() => {});
        await activateAuthenticatedSession({
          mode: "live",
          serverUrl: probedServerUrl,
          config: { ...probedConfig, ownerSetup: undefined },
          token: res.token,
          user: res.user,
          persistToken: false,
        });
      } catch (err) {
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
        setBusy(false);
      }
    },
    [activateAuthenticatedSession, bridge, handleUnauthorized, makeLiveApi, phase, probedConfig, probedServerUrl],
  );

  const enterDemoMode = useCallback(
    async (spaceKind: SpaceKind) => {
      if (!demoModeAvailable || sessionRef.current?.spaceKind === spaceKind) {
        return;
      }
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);
      try {
        // Dynamically chunk DemoWorkspaceApi out of the default production entry bundle
        const { DemoWorkspaceApi } = await import("../lib/demo-adapter");
        const demoApi = demoApis[spaceKind] ?? new DemoWorkspaceApi(spaceKind);
        const config = await demoApi.getAuthConfig();
        const loginRes = await demoApi.login(spaceKind === "enterprise" ? "zhoumingyuan" : "jackson");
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
        setBusy(false);
      }
    },
    [activateAuthenticatedSession, demoApis, demoModeAvailable],
  );

  const signOut = useCallback(async () => {
    const active = sessionRef.current;
    if (active && active.mode === "live" && api) {
      try {
        await api.signOut();
      } catch {
        // Proceed with local cleanup even if server is offline
      }
    }
    await clearSessionInMemory(true);
  }, [api, clearSessionInMemory]);

  const resetToWelcome = useCallback(() => {
    setErrorCode(null);
    setErrorMessage(null);
    setEnterprisePaused(false);
    setPhase(bridge.isHostedWeb ? "credentials" : "welcome");
  }, [bridge.isHostedWeb]);

  // Initial bootstrap: Hosted Web skips welcome and auto-probes same-origin;
  // Desktop restores last URL into welcome form (never silently enters demo mode).
  useEffect(() => {
    let active = true;
    const init = async () => {
      if (bridge.isHostedWeb) {
        const origin = resolveApiBaseUrl("");
        if (origin && (origin.startsWith("http://") || origin.startsWith("https://"))) {
          await probeServer(origin, false);
          if (active && sessionRef.current === null) {
            setPhase((prev) => (prev === "checking" ? "credentials" : prev));
          }
          return;
        }
      }

      const saved = bridge.readLastProfile();
      if (saved && saved.mode === "live" && saved.serverUrl) {
        setProbedServerUrl(normalizeServerOrigin(saved.serverUrl));
        setConnectToEnterprise(saved.connectToEnterprise);
      }
      if (active) {
        setPhase("welcome");
      }
    };
    void init();

    const unsubCrossTab = bridge.subscribeCrossTabSignOut(() => {
      void clearSessionInMemory(false);
    });

    return () => {
      active = false;
      unsubCrossTab();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const value = useMemo<AuthContextValue>(
    () => ({
      phase,
      session,
      probedConfig,
      probedServerUrl,
      connectToEnterprise,
      errorCode,
      errorMessage,
      busy,
      enterprisePaused,
      api,
      bridge,
      isHostedWeb: bridge.isHostedWeb,
      demoModeAvailable,
      probeServer,
      signIn,
      enterDemoMode,
      signOut,
      resetToWelcome,
      setEnterprisePaused,
      handleUnauthorized,
    }),
    [
      phase,
      session,
      probedConfig,
      probedServerUrl,
      connectToEnterprise,
      errorCode,
      errorMessage,
      busy,
      enterprisePaused,
      api,
      bridge,
      demoModeAvailable,
      probeServer,
      signIn,
      enterDemoMode,
      signOut,
      resetToWelcome,
      handleUnauthorized,
    ],
  );

  // Demo spaces share fixture IDs. Reset the workspace and its drafts on a switch.
  const key = session?.mode === "demo" ? session.spaceKind : undefined;
  return createElement(AuthContext.Provider, { value, key }, children);
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error("useAuth must be used within AuthProvider");
  }
  return ctx;
}
