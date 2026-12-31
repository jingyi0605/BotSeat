import { useCallback, useEffect, useState } from "react";
import { MapPin, RefreshCw, Trash2 } from "lucide-react";
import { Button, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { HostBridge } from "../../lib/host-bridge";
import { detectShortcutPlatform } from "../../lib/shortcuts";
import type { Locale } from "../../lib/theme";
import type { UserLocationStateView } from "../../lib/types";
import {
  LocationCaptureError,
  captureDeviceLocation,
  invalidateLocationCache,
  isLocationDisabledError,
  isLocationRevisionConflict,
  recordLocationReported,
} from "../../lib/user-location";
import { useEnterprisePolicy } from "../../stores/enterprise-policy";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";

export function LocationSharingRow({
  api,
  bridge,
  locale,
  isHostedWeb,
}: {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  locale: Locale;
  isHostedWeb: boolean;
}) {
  const t = (key: AppMessageKey, vars?: Record<string, string | number>) =>
    vars ? translateVars(locale, key, vars) : translate(locale, key);
  const enterprisePolicy = useEnterprisePolicy();
  const policyBlocksLocation = enterprisePolicy?.privacy?.allowLocationSubmission === false;

  const [state, setState] = useState<UserLocationStateView | null>(null);
  const [serverDisabled, setServerDisabled] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [permissionDenied, setPermissionDenied] = useState(false);

  const loadState = useCallback(async () => {
    if (!api?.getLocationState) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setErrorMessage(null);
    try {
      const next = await api.getLocationState();
      setState(next);
      setServerDisabled(false);
    } catch (err) {
      if (isLocationDisabledError(err)) {
        setServerDisabled(true);
        setState(null);
      } else {
        setErrorMessage(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void loadState();
  }, [loadState]);

  const handleToggle = async (enabled: boolean) => {
    if (!api?.updateLocationSharing || !state || busy) return;
    setBusy(true);
    setErrorMessage(null);
    setStatusMessage(null);
    setPermissionDenied(false);
    try {
      const updated = await api.updateLocationSharing({
        enabled,
        expectedRevision: state.sharing.revision,
      });
      setState(updated);
      invalidateLocationCache(api);
      setStatusMessage(
        enabled ? t("settingsLocationEnabledMsg") : t("settingsLocationDisabledMsg"),
      );
    } catch (err) {
      if (isLocationRevisionConflict(err)) {
        setErrorMessage(t("settingsLocationRevisionConflict"));
        await loadState();
      } else {
        setErrorMessage(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateNow = async () => {
    if (!api?.putUserLocation || !state?.sharing.enabled || busy) return;
    setBusy(true);
    setErrorMessage(null);
    setStatusMessage(null);
    setPermissionDenied(false);
    try {
      const fix = await captureDeviceLocation(bridge);
      const updated = await api.putUserLocation({
        fix,
        sharingRevision: state.sharing.revision,
      });
      setState(updated);
      recordLocationReported(api);
      setStatusMessage(t("settingsLocationUpdatedMsg"));
    } catch (err) {
      if (err instanceof LocationCaptureError && err.code === "permission_denied") {
        setPermissionDenied(true);
        const windows = !isHostedWeb && detectShortcutPlatform() === "windows";
        setErrorMessage(t(windows ? "settingsLocationWindowsDenied" : "settingsLocationPermissionDenied"));
      } else if (isLocationRevisionConflict(err)) {
        setErrorMessage(t("settingsLocationRevisionConflict"));
        await loadState();
      } else {
        setErrorMessage(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setBusy(false);
    }
  };

  const handleClear = async () => {
    if (!api?.clearUserLocation || busy) return;
    setBusy(true);
    setErrorMessage(null);
    setStatusMessage(null);
    try {
      const updated = await api.clearUserLocation();
      setState(updated);
      invalidateLocationCache(api);
      setStatusMessage(t("settingsLocationClearedMsg"));
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!api?.getLocationState) return null;

  const formatLastFix = () => {
    const loc = state?.location;
    if (!loc) return t("settingsLocationNoneSaved");
    const timeStr = (() => {
      const d = new Date(loc.capturedAt);
      return Number.isFinite(d.getTime())
        ? d.toLocaleString(locale, { dateStyle: "short", timeStyle: "short" })
        : loc.capturedAt;
    })();
    const deviceLabel =
      loc.device === "phone"
        ? t("settingsLocationDevicePhone")
        : t("settingsLocationDeviceComputer");
    const accLabel =
      loc.accuracyMeters != null
        ? t("settingsLocationAccuracy", { meters: Math.round(loc.accuracyMeters) })
        : "";
    return `${timeStr} · ${deviceLabel}${accLabel ? ` · ${accLabel}` : ""}`;
  };

  return (
    <>
      <SectionLabel>{t("settingsSectionPrivacy")}</SectionLabel>
      <SettingsGroup>
        {serverDisabled ? (
          <SettingsRow
            title={t("settingsLocationTitle")}
            description={t("settingsLocationServerDisabledDesc")}
            control={
              <span className="text-[12px] text-[var(--text-tertiary)]">
                {t("settingsUnavailable")}
              </span>
            }
          />
        ) : (
          <>
            <SettingsRow
              title={t("settingsLocationTitle")}
              description={
                policyBlocksLocation
                  ? t("policyLocationBlockedDesc")
                  : t("settingsLocationDesc")
              }
              control={
                <Switch
                  checked={state?.sharing.enabled === true}
                  disabled={
                    loading ||
                    busy ||
                    !state ||
                    (policyBlocksLocation && state?.sharing.enabled !== true)
                  }
                  ariaLabel={t("settingsLocationTitle")}
                  onCheckedChange={(checked) => void handleToggle(checked)}
                />
              }
            />
            {state?.sharing.enabled ? (
              <SettingsRow
                stackControl
                title={t("settingsLocationLastFixTitle")}
                description={formatLastFix()}
                control={
                  <div className="flex flex-wrap items-center justify-end gap-1.5">
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={busy || policyBlocksLocation}
                      leftIcon={<RefreshCw className="size-3.5" strokeWidth={1.75} />}
                      onClick={() => void handleUpdateNow()}
                    >
                      {t("settingsLocationUpdateNow")}
                    </Button>
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={busy || !state.location}
                      leftIcon={<Trash2 className="size-3.5" strokeWidth={1.75} />}
                      onClick={() => void handleClear()}
                    >
                      {t("settingsLocationClear")}
                    </Button>
                    {permissionDenied && !isHostedWeb && bridge.openSystemSettings ? (
                      <Button
                        variant="secondary"
                        size="xs"
                        leftIcon={<MapPin className="size-3.5" strokeWidth={1.75} />}
                        onClick={() =>
                          void bridge.openSystemSettings?.("location").catch(() => undefined)
                        }
                      >
                        {t("settingsLocationOpenSystemSettings")}
                      </Button>
                    ) : null}
                  </div>
                }
              />
            ) : null}
            {statusMessage ? (
              <p
                className="px-4 py-2 text-[12px] text-[var(--text-secondary)] border-t border-[var(--border-hairline)]"
                role="status"
              >
                {statusMessage}
              </p>
            ) : null}
            {errorMessage ? (
              <p
                className="px-4 py-2 text-[12px] text-[var(--danger)] border-t border-[var(--border-hairline)]"
                role="alert"
              >
                {errorMessage}
              </p>
            ) : null}
          </>
        )}
      </SettingsGroup>
    </>
  );
}
