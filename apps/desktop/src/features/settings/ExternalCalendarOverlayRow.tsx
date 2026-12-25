import { useEffect, useState } from "react";
import { Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { ExternalCalendarSummary, PluginConnection } from "../../lib/types";
import {
  readExternalCalendarSelection,
  saveExternalCalendarSelection,
  type ExternalCalendarSelection,
} from "../outcomes/external-calendar";
import { SettingsRow } from "./SettingsUi";

const NONE_VALUE = "__none__";

export function ExternalCalendarOverlayRow({
  api,
  locale,
  disabled,
}: {
  api: WorkspaceApi | null | undefined;
  locale: Locale;
  disabled?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [selection, setSelection] = useState<ExternalCalendarSelection>(
    readExternalCalendarSelection,
  );
  const [connections, setConnections] = useState<PluginConnection[]>([]);
  const [loadingAccounts, setLoadingAccounts] = useState(false);
  const [calendars, setCalendars] = useState<ExternalCalendarSummary[]>([]);
  const [loadingCalendars, setLoadingCalendars] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getPluginManagement) return;
    let cancelled = false;
    setLoadingAccounts(true);
    api
      .getPluginManagement()
      .then((snap) => {
        if (cancelled) return;
        const googleCal = (snap.connections ?? []).filter(
          (c) => c.pluginKey === "google-calendar" && c.status === "ready",
        );
        setConnections(googleCal);
      })
      .catch(() => {
        if (!cancelled) setConnections([]);
      })
      .finally(() => {
        if (!cancelled) setLoadingAccounts(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  useEffect(() => {
    if (!api?.listExternalCalendars || !selection.connectionId) {
      setCalendars([]);
      setError(null);
      return;
    }
    let cancelled = false;
    setLoadingCalendars(true);
    setError(null);
    api
      .listExternalCalendars(selection.connectionId)
      .then((res) => {
        if (cancelled) return;
        setCalendars(res.calendars);
        if (res.unavailable) {
          setError(res.unavailable.message || res.unavailable.code);
          return;
        }
        const connId = selection.connectionId;
        if (res.calendars.length > 0) {
          setSelection((prev) => {
            if (prev.connectionId !== connId) return prev;
            if (res.calendars.some((c) => c.id === prev.calendarId)) return prev;
            const preferred = res.calendars.find((c) => c.primary) ?? res.calendars[0];
            const next: ExternalCalendarSelection = {
              ...prev,
              calendarId: preferred.id,
            };
            saveExternalCalendarSelection(next);
            return next;
          });
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setCalendars([]);
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setLoadingCalendars(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, selection.connectionId]);

  const updateSelection = (next: ExternalCalendarSelection) => {
    setSelection(next);
    saveExternalCalendarSelection(next);
  };

  const handleAccountChange = (value: string) => {
    if (value === NONE_VALUE) {
      updateSelection({ connectionId: "", calendarId: "", busyOnly: selection.busyOnly });
      return;
    }
    updateSelection({ connectionId: value, calendarId: "", busyOnly: selection.busyOnly });
  };

  const handleCalendarChange = (calendarId: string) => {
    updateSelection({ ...selection, calendarId });
  };

  const handleBusyOnlyChange = (busyOnly: boolean) => {
    updateSelection({ ...selection, busyOnly });
  };

  const accountOptions = [
    { value: NONE_VALUE, label: t("settingsGoalsCalendarExternalOff") },
    ...connections.map((c) => ({
      value: c.id,
      label: c.accountLabel || c.id,
    })),
  ];

  // Keep currently saved connection visible in the dropdown even if temporarily disconnected
  if (
    selection.connectionId &&
    !connections.some((c) => c.id === selection.connectionId)
  ) {
    accountOptions.push({
      value: selection.connectionId,
      label: `${selection.connectionId.slice(0, 8)} (${t("settingsUnavailable")})`,
    });
  }

  const calendarOptions = calendars.map((c) => ({
    value: c.id,
    label: c.primary ? `${c.name} (${t("settingsGoalsCalendarPrimary")})` : c.name,
  }));

  return (
    <>
      <SettingsRow
        title={t("settingsGoalsCalendarExternalTitle")}
        description={
          connections.length === 0 && !loadingAccounts && !selection.connectionId
            ? t("settingsGoalsCalendarExternalConnectHint")
            : t("settingsGoalsCalendarExternalDesc")
        }
        control={
          <Select
            disabled={disabled || loadingAccounts || !api}
            aria-label={t("settingsGoalsCalendarExternalTitle")}
            value={selection.connectionId || NONE_VALUE}
            onValueChange={handleAccountChange}
            className="w-[200px]"
            align="end"
            options={accountOptions}
          />
        }
      />
      {selection.connectionId ? (
        <>
          <SettingsRow
            title={t("settingsGoalsCalendarExternalPickLabel")}
            description={
              error
                ? error
                : loadingCalendars
                  ? t("settingsAxChecking")
                  : t("settingsGoalsCalendarExternalReadOnlyNote")
            }
            control={
              <Select
                disabled={disabled || loadingCalendars || calendarOptions.length === 0}
                aria-label={t("settingsGoalsCalendarExternalPickLabel")}
                value={selection.calendarId || calendarOptions[0]?.value || ""}
                onValueChange={handleCalendarChange}
                className="w-[200px]"
                align="end"
                options={
                  calendarOptions.length > 0
                    ? calendarOptions
                    : [{ value: "", label: t("settingsUnavailable") }]
                }
              />
            }
          />
          <SettingsRow
            title={t("settingsGoalsCalendarBusyOnlyTitle")}
            description={t("settingsGoalsCalendarBusyOnlyDesc")}
            control={
              <Switch
                checked={selection.busyOnly}
                disabled={disabled}
                ariaLabel={t("settingsGoalsCalendarBusyOnlyTitle")}
                onCheckedChange={handleBusyOnlyChange}
              />
            }
          />
        </>
      ) : null}
    </>
  );
}
