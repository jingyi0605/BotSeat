import { useEffect, useState } from "react";
import { Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  type DesktopAutostartStatusView,
  type HostBridge,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { SettingsRow } from "./SettingsUi";

/**
 * "Open BotSeat after login" (plus "start minimized to the tray"). A desktop app preference that
 * applies regardless of which server the app is connected to; rendered only on hosts that
 * support it.
 */
export function DesktopAutostartRows({ bridge, locale }: { bridge: HostBridge; locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [status, setStatus] = useState<DesktopAutostartStatusView | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!bridge.desktopAutostartGet) return;
    let alive = true;
    void bridge
      .desktopAutostartGet()
      .then((next) => {
        if (alive) setStatus(next);
      })
      .catch(() => {
        // Unsupported or unreadable: keep the rows hidden rather than showing a guessed state.
        if (alive) setStatus(null);
      });
    return () => {
      alive = false;
    };
  }, [bridge]);

  if (!status?.supported) return null;

  const apply = (enabled: boolean, minimizedToTray: boolean) => {
    if (!bridge.desktopAutostartSet) return;
    setSaving(true);
    setError(null);
    void bridge
      .desktopAutostartSet(enabled, minimizedToTray)
      .then((next) => {
        if (next) setStatus(next);
      })
      .catch((err) => setError(formatDesktopError(err)))
      .finally(() => setSaving(false));
  };

  return (
    <>
      <SettingsRow
        anchor="desktop-autostart"
        title={t("localServicesDesktopAutostartLabel")}
        description={
          error ? (
            <span role="alert" className="text-[var(--status-danger-fg)]">
              {error}
            </span>
          ) : undefined
        }
        control={
          <Switch
            checked={status.enabled}
            disabled={saving}
            ariaLabel={t("localServicesDesktopAutostartLabel")}
            onCheckedChange={(checked) => apply(checked, status.minimizedToTray)}
          />
        }
      />
      {status.enabled ? (
        <SettingsRow
          className="pl-4"
          title={
            <span className="font-normal text-[var(--text-secondary)]">
              {t("localServicesDesktopAutostartMinLabel")}
            </span>
          }
          control={
            <Switch
              checked={status.minimizedToTray}
              disabled={saving}
              ariaLabel={t("localServicesDesktopAutostartMinLabel")}
              onCheckedChange={(min) => apply(status.enabled, min)}
            />
          }
        />
      ) : null}
    </>
  );
}
