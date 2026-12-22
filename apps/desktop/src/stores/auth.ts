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
import { BotSeatApiError, HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import {
  buildAuthScope,
  hostBridge,
  normalizeServerOrigin,
  resolveApiBaseUrl,
  type HostBridge,
} from "../lib/host-bridge";
import type {
  AuthConfigResponse,
  ConnectionMode,
  SavedConnectionProfile,
  SpaceKind,
  UserSummary,
} from "../lib/types";

export type AuthPhase = "checking" | "welcome" | "credentials" | "authenticated";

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
  isHostedWeb: boolean;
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

  const tokenRef = useRef<string | null>(null);
  const sessionRef = useRef<ActiveSession | null>(null);
  sessionRef.current = session;
  tokenRef.current = session?.token ?? null;

  const makeApi = useCallback(
    (baseUrl: string, mode: ConnectionMode, spaceKind: SpaceKind, onUnauthorized: () => void): WorkspaceApi => {
      if (mode === "demo") {
        return new DemoWorkspaceApi(spaceKind);
      }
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
    if (clearStoredToken && active && active.mode === "live") {
      try {
        await bridge.clearAuthToken(active.authScope);
      } catch {
        // Ignore keyring cleanup errors during forced sign-out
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
    if (session) {
      return makeApi(session.serverUrl, session.mode, session.spaceKind, handleUnauthorized);
    }
    if (probedServerUrl) {
      return makeApi(
        probedServerUrl,
        "live",
        probedConfig?.space.spaceKind ?? (connectToEnterprise ? "enterprise" : "personal"),
        handleUnauthorized,
      );
    }
    return null;
  }, [session, probedServerUrl, probedConfig, connectToEnterprise, makeApi, handleUnauthorized]);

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
        const probeApi = makeApi(
          resolvedUrl,
          "live",
          wantEnterprise ? "enterprise" : "personal",
          handleUnauthorized,
        );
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
    [activateAuthenticatedSession, bridge, handleUnauthorized, makeApi],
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
        const loginApi = makeApi(
          probedServerUrl,
          "live",
          probedConfig.space.spaceKind,
          handleUnauthorized,
        );
        const res = await loginApi.login(username, password);
        const authScope = buildAuthScope({
          spaceKind: probedConfig.space.spaceKind,
          serverUrl: probedServerUrl,
          enterpriseId: probedConfig.space.enterpriseId,
          userId: "session",
        });
        // Persist under session scope so next probe restores seamlessly
        await bridge.writeAuthToken(authScope, res.token).catch(() => {});
        await activateAuthenticatedSession({
          mode: "live",
          serverUrl: probedServerUrl,
          config: probedConfig,
          token: res.token,
          user: res.user,
          persistToken: false,
        });
      } catch (err) {
        if (err instanceof BotSeatApiError) {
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
    [activateAuthenticatedSession, bridge, handleUnauthorized, makeApi, probedConfig, probedServerUrl],
  );

  const enterDemoMode = useCallback(
    async (spaceKind: SpaceKind) => {
      setBusy(true);
      setErrorCode(null);
      setErrorMessage(null);
      try {
        const demoApi = new DemoWorkspaceApi(spaceKind);
        const config = await demoApi.getAuthConfig();
        const loginRes = await demoApi.login(spaceKind === "enterprise" ? "zhoumingyuan" : "jackson");
        const demoUrl =
          spaceKind === "enterprise" ? "https://hub.xinghe.demo" : "http://127.0.0.1:8787";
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
    [activateAuthenticatedSession],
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
      isHostedWeb: bridge.isHostedWeb,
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
      bridge.isHostedWeb,
      probeServer,
      signIn,
      enterDemoMode,
      signOut,
      resetToWelcome,
      handleUnauthorized,
    ],
  );

  return createElement(AuthContext.Provider, { value }, children);
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error("useAuth must be used within AuthProvider");
  }
  return ctx;
}
