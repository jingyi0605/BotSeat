import { setMicrophoneScope } from "../lib/microphone";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { hostBridge } from "../lib/host-bridge";
import { AccountPreferenceContext, readAppearance, saveAppearance } from "../lib/account-preferences";
import type { AccountPreferences } from "../lib/api-client";
import { writePersonalSpaceName } from "../lib/space-names";
import {
  applyDesktopBrandingToDocument,
  resolveDesktopBrandAssetRef,
  resolveDesktopBrandAssetUrl,
} from "../lib/enterprise-branding";
import { applyThemeToDocument } from "../lib/theme";
import type { GlassCapabilities } from "../lib/glass";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider, useWorkspace } from "../stores/workspace";
import { AuthGate } from "./AuthGate";

export function App() {
  return (
    <AuthProvider>
      <WorkspaceProvider>
        <AccountApp />
      </WorkspaceProvider>
    </AuthProvider>
  );
}

// AuthProvider remounts this subtree when the authenticated scope changes.
function AccountApp() {
  const { session, probedConfig, probedServerUrl, phase, api } = useAuth();
  const { preferencesEventSeq, reconnectSeq, transport } = useWorkspace();
  const scope = session ? session.mode + ":" + session.authScope : "guest";
  const [device, setDevice] = useState(() => readAppearance(scope));
  const [initialized, setInitialized] = useState(!!session);
  const [remote, setRemote] = useState<AccountPreferences>();
  const [failed, setFailed] = useState(false);
  const [caps, setCaps] = useState<GlassCapabilities>();
  const desktopHost = hostBridge.isDesktop;
  const revision = useRef(0);
  const writes = useRef(Promise.resolve());

  const accept = useCallback((prefs: AccountPreferences) => {
    setRemote(prefs);
    if (session?.spaceKind === "personal") {
      writePersonalSpaceName(session.serverUrl, prefs.spaceName, session.user?.id);
    }
  }, [session]);

  useEffect(() => {
    if (session?.mode !== "live" || !api?.getAccountPreferences) return;
    let active = true;
    const refresh = async () => {
      const generation = revision.current;
      await writes.current;
      if (!active || generation !== revision.current) return;
      const prefs = await api.getAccountPreferences?.().catch(() => null);
      if (active && generation === revision.current && prefs) accept(prefs);
    };
    void refresh();
    window.addEventListener("focus", refresh);
    return () => {
      active = false;
      window.removeEventListener("focus", refresh);
    };
  }, [accept, api, preferencesEventSeq, reconnectSeq, session?.mode, transport]);

  useEffect(() => () => { revision.current++; }, []);

  const save = useCallback((patch: Partial<AccountPreferences>) => {
    if (session?.mode !== "live") {
      setRemote((old) => ({ accent: "black", spaceName: "", streamBotReplies: true, ...old, ...patch }));
      return;
    }
    const generation = ++revision.current;
    setFailed(false);
    writes.current = writes.current.then(async () => {
      try {
        const result = await api?.patchAccountPreferences?.(patch);
        if (generation !== revision.current) return;
        if (result) accept(result);
        else setFailed(true);
      } catch {
        if (generation === revision.current) setFailed(true);
      }
    });
  }, [accept, api, session?.mode]);

  const { locale, theme: appearance, disableNativeGlass } = device;
  const accent = remote?.accent ?? "black";
  const glassDisabled = disableNativeGlass || !!caps?.reduceTransparency || !!caps?.nativeGlassDisabled;
  const glassBackend = caps?.backend ?? "css-fallback";

  useEffect(() => {
    if (session) return;
    let active = true;
    void hostBridge.readPrefs().then((prefs) => {
      if (!active) return;
      // The entry screen retains its own preferences across sign-outs.
      setDevice(readAppearance("guest", prefs));
      setInitialized(true);
    });
    return () => { active = false; };
  }, [session]);

  useEffect(() => {
    if (initialized) saveAppearance(scope, device);
  }, [device, scope, initialized]);

  useEffect(() => {
    if (initialized && desktopHost) void hostBridge.writePrefs({ locale });
  }, [desktopHost, initialized, locale]);

  useEffect(() => {
    if (initialized && desktopHost) void hostBridge.writePrefs({ theme: appearance });
  }, [appearance, desktopHost, initialized]);

  useEffect(() => {
    let active = true;
    if (!initialized) return;
    const request = desktopHost
      ? hostBridge.setNativeGlassEnabled(!disableNativeGlass)
      : hostBridge.getGlassCapabilities();
    void request.then((next) => {
      if (!active) return;
      hostBridge.applyGlassCapabilities(next);
      setCaps(next);
    }).catch(() => {});
    return () => { active = false; };
  }, [desktopHost, disableNativeGlass, initialized]);

  useLayoutEffect(() => setMicrophoneScope(scope, desktopHost), [scope, desktopHost]);

  const activeEnterpriseBranding =
    session?.spaceKind === "enterprise" && session.branding?.enabled
      ? session.branding
      : !session &&
          (phase === "credentials" ||
            phase === "enterprise_instance_provisioning" ||
            phase === "enterprise_instance_unassigned" ||
            phase === "enterprise_paused_offline") &&
          probedConfig?.space.spaceKind === "enterprise" &&
          probedConfig.branding?.enabled
        ? probedConfig.branding
        : null;
  const brandingServerUrl = session?.serverUrl || probedServerUrl || "";

  const effectiveAppearance =
    activeEnterpriseBranding && !activeEnterpriseBranding.theme.allowUserThemeOverride
      ? activeEnterpriseBranding.theme.defaultAppearance
      : appearance;

  useLayoutEffect(() => {
    const apply = () => {
      const resolvedTheme = applyThemeToDocument({
        appearance: effectiveAppearance,
        locale,
        accent,
        glassDisabled,
        glassBackend,
      });
      applyDesktopBrandingToDocument({
        branding: activeEnterpriseBranding,
        resolvedTheme,
        serverUrl: brandingServerUrl,
      });
      document.documentElement.dataset.hostMode = desktopHost ? "desktop" : "web";
      if (desktopHost) void hostBridge.setNativeTheme(effectiveAppearance);
    };
    apply();
    if (effectiveAppearance !== "system" || typeof window.matchMedia !== "function") return;
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    media.addEventListener?.("change", apply);
    return () => media.removeEventListener?.("change", apply);
  }, [
    effectiveAppearance,
    locale,
    accent,
    glassDisabled,
    glassBackend,
    desktopHost,
    activeEnterpriseBranding,
    brandingServerUrl,
  ]);

  // Sync native runtime app icon (Dock/Taskbar/Window), window title, tray icon & BotDock
  // ONLY when signed into an Enterprise Space with active branding; revert immediately otherwise.
  useEffect(() => {
    if (!desktopHost) return;
    if (session?.spaceKind === "enterprise" && session.branding?.enabled && session.enterpriseId) {
      const b = session.branding;
      const appIconRef = resolveDesktopBrandAssetRef(b, "appIconLight", "appIconDark");
      const trayRef = resolveDesktopBrandAssetRef(b, "trayIconMono");
      const dockRef = resolveDesktopBrandAssetRef(b, "botDockMascot");
      void hostBridge
        .applyEnterpriseBrandingChrome?.({
          enterpriseId: session.enterpriseId,
          revision: b.revision,
          brandName: b.identity.brandName.trim() || session.enterpriseName || "BotSeat",
          shortName: b.identity.shortName.trim() || b.identity.brandName.trim() || session.enterpriseName || "BotSeat",
          appIconUrl: resolveDesktopBrandAssetUrl(session.serverUrl, b, "appIconLight", "appIconDark"),
          appIconSha256: appIconRef?.sha256 ?? null,
          trayIconUrl: resolveDesktopBrandAssetUrl(session.serverUrl, b, "trayIconMono"),
          trayIconSha256: trayRef?.sha256 ?? null,
          botDockMascotUrl: resolveDesktopBrandAssetUrl(session.serverUrl, b, "botDockMascot"),
          botDockMascotSha256: dockRef?.sha256 ?? null,
          enableRuntimeAppIcon: b.client.enableRuntimeAppIcon,
          enableRuntimeTrayIcon: b.client.enableRuntimeTrayIcon,
          enableBotDockBranding: b.client.enableBotDockBranding,
        })
        .catch(() => {});
    } else {
      void hostBridge.resetEnterpriseBrandingChrome?.().catch(() => {});
    }
  }, [desktopHost, session?.spaceKind, session?.enterpriseId, session?.enterpriseName, session?.serverUrl, session?.branding]);

  return (
    <AccountPreferenceContext.Provider value={{ save, failed, streamBotReplies: remote?.streamBotReplies, spaceName: remote?.spaceName }}>
      <AuthGate
        locale={locale}
        appearance={appearance}
        accent={accent}
        glassDisabled={glassDisabled}
        glassBackend={glassBackend}
        desktopHost={desktopHost}
        onChangeLocale={(locale) => setDevice((old) => ({ ...old, locale }))}
        onChangeAppearance={(theme) => setDevice((old) => ({ ...old, theme }))}
        onChangeAccent={(accent) => save({ accent })}
        onToggleGlassDisabled={(disableNativeGlass) => setDevice((old) => ({ ...old, disableNativeGlass }))}
      />
    </AccountPreferenceContext.Provider>
  );
}
