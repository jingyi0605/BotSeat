import { useEffect, useLayoutEffect, useState } from "react";
import { hostBridge } from "../lib/host-bridge";
import {
  applyThemeToDocument,
  DEFAULT_THEME_STATE,
  type AccentColor,
  type AppearanceMode,
  type Locale,
  type ThemeState,
} from "../lib/theme";
import { AuthProvider } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";
import { AuthGate } from "./AuthGate";

export function App() {
  const [theme, setTheme] = useState<ThemeState>(DEFAULT_THEME_STATE);
  const desktopHost = hostBridge.isDesktop;

  // Hydrate saved preferences and native OS glass capabilities on mount
  useEffect(() => {
    let cancelled = false;
    void Promise.all([hostBridge.readPrefs(), hostBridge.getGlassCapabilities()]).then(
      ([prefs, caps]) => {
        if (cancelled) return;
        hostBridge.applyGlassCapabilities(caps);
        setTheme({
          appearance: prefs.theme,
          accent: prefs.accent,
          locale: prefs.locale,
          glassDisabled: prefs.disableNativeGlass || caps.reduceTransparency,
          glassBackend: caps.backend,
        });
        if (desktopHost) {
          void hostBridge.setNativeTheme(prefs.theme);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [desktopHost]);

  useLayoutEffect(() => {
    applyThemeToDocument(theme);
    if (typeof document !== "undefined") {
      document.documentElement.dataset.hostMode = desktopHost ? "desktop" : "web";
    }
    if (theme.appearance !== "system" || typeof window.matchMedia !== "function") return;
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const syncTheme = () => {
      applyThemeToDocument(theme);
      // Refresh the native tint while keeping the window free to follow the OS.
      if (desktopHost) void hostBridge.setNativeTheme("system");
    };
    media.addEventListener?.("change", syncTheme);
    return () => media.removeEventListener?.("change", syncTheme);
  }, [theme, desktopHost]);

  const handleLocale = (locale: Locale) => {
    setTheme((prev) => ({ ...prev, locale }));
    void hostBridge.writePrefs({ locale });
  };

  const handleAppearance = (appearance: AppearanceMode) => {
    setTheme((prev) => ({ ...prev, appearance }));
    void hostBridge.writePrefs({ theme: appearance });
    if (desktopHost) {
      void hostBridge.setNativeTheme(appearance);
    }
  };

  const handleAccent = (accent: AccentColor) => {
    setTheme((prev) => ({ ...prev, accent }));
    void hostBridge.writePrefs({ accent });
  };

  const handleToggleGlass = (disabled: boolean) => {
    setTheme((prev) => ({
      ...prev,
      glassDisabled: disabled,
      glassBackend: disabled ? "css-fallback" : prev.glassBackend,
    }));
    void hostBridge.setNativeGlassEnabled(!disabled).then((caps) => {
      hostBridge.applyGlassCapabilities(caps);
      setTheme((prev) => ({
        ...prev,
        glassDisabled: caps.nativeGlassDisabled || caps.reduceTransparency,
        glassBackend: caps.backend,
      }));
    });
  };

  return (
    <AuthProvider>
      <WorkspaceProvider>
        <AuthGate
          locale={theme.locale}
          appearance={theme.appearance}
          accent={theme.accent}
          glassDisabled={theme.glassDisabled}
          glassBackend={theme.glassBackend}
          desktopHost={desktopHost}
          onChangeLocale={handleLocale}
          onChangeAppearance={handleAppearance}
          onChangeAccent={handleAccent}
          onToggleGlassDisabled={handleToggleGlass}
        />
      </WorkspaceProvider>
    </AuthProvider>
  );
}
