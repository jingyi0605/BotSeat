import { useEffect, useState, type ReactNode } from "react";
import { Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { ExternalCalendarSummary, PluginConnection } from "../../lib/types";
import {
  readExternalCalendarSelection,
  saveExternalCalendarSelection,
  type ExternalCalendarSelection,
} from "./external-calendar";

const NONE_VALUE = "__none__";

function OverlayRow({
  title,
  description,
  control,
}: {
  title: string;
  description: string;
  control: ReactNode;
}) {
  return (
    <div className="bs-settings-row flex-wrap">
      <div className="min-w-0 flex-1 basis-60">
        <strong>{title}</strong>
        <p className="text-caption text-[var(--text-secondary)]">{description}</p>
      </div>
      {control}
    </div>
  );
}

export function ExternalCalendarOverlayRow({
  api,
  locale,
  disabled,
}: {
  api: WorkspaceApi;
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

  const updateSelection = (next: ExternalCalendarSelection) => {
    setSelection(next);
    saveExternalCalendarSelection(next);
  };

  useEffect(() => {
    if (!api.getPluginManagement) return;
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
    if (!api.listExternalCalendars || !selection.connectionId) {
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
        // The user may have changed accounts or busy-only mode while loading.
        const current = readExternalCalendarSelection();
        if (current.connectionId !== selection.connectionId) return;
        if (res.calendars.some((c) => c.id === current.calendarId)) return;
        const preferred = res.calendars.find((c) => c.primary) ?? res.calendars[0];
        if (preferred) updateSelection({ ...current, calendarId: preferred.id });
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

  const handleAccountChange = (value: string) => {
    updateSelection({ ...selection, connectionId: value === NONE_VALUE ? "" : value, calendarId: "" });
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
    <section className="bs-settings-group mt-4 text-body-sm">
      <OverlayRow
        title={t("settingsGoalsCalendarExternalTitle")}
        description={
          connections.length === 0 && !loadingAccounts && !selection.connectionId
            ? t("settingsGoalsCalendarExternalConnectHint")
            : t("settingsGoalsCalendarExternalDesc")
        }
        control={
          <Select
            disabled={disabled || loadingAccounts}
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
          <OverlayRow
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
          <OverlayRow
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
    </section>
  );
}
