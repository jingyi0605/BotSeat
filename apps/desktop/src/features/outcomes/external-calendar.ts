import { useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import type { ExternalCalendarItem } from "../../lib/types";
import { dateKey, localDate, shift } from "./goal-model";

/** Local storage key and window event used to sync external calendar overlay selections. */
export const EXTERNAL_CALENDAR_STORAGE_KEY = "botseat.goal-calendar";
export const EXTERNAL_CALENDAR_CHANGED_EVENT = "botseat:external-calendar-changed";
const MAX_RANGE_DAYS = 93;

export interface ExternalCalendarSelection {
  connectionId: string;
  calendarId: string;
  busyOnly: boolean;
}

export function readExternalCalendarSelection(): ExternalCalendarSelection {
  try {
    const value = JSON.parse(
      localStorage.getItem(EXTERNAL_CALENDAR_STORAGE_KEY) ?? "{}",
    ) as Partial<ExternalCalendarSelection>;
    return {
      connectionId: typeof value.connectionId === "string" ? value.connectionId : "",
      calendarId: typeof value.calendarId === "string" ? value.calendarId : "",
      busyOnly: value.busyOnly === true,
    };
  } catch {
    return { connectionId: "", calendarId: "", busyOnly: false };
  }
}

export function saveExternalCalendarSelection(value: ExternalCalendarSelection) {
  localStorage.setItem(EXTERNAL_CALENDAR_STORAGE_KEY, JSON.stringify(value));
  window.dispatchEvent(new CustomEvent(EXTERNAL_CALENDAR_CHANGED_EVENT));
}

/** Local date keys (`YYYY-MM-DD`) an external item covers; all-day `end` is exclusive. */
export function externalItemDays(item: ExternalCalendarItem): string[] {
  if (!item.allDay) {
    return item.start ? [dateKey(localDate(item.start))] : [];
  }
  const first = item.startDate ?? item.end;
  const start = localDate(first);
  const end = localDate(item.end);
  const days: string[] = [];
  for (let d = start; d < end && days.length < MAX_RANGE_DAYS; d = shift(d, 1)) {
    days.push(dateKey(d));
  }
  return days.length ? days : [dateKey(start)];
}

/** Group external items by local date key. */
export function groupExternalItems(items: ExternalCalendarItem[]) {
  const map = new Map<string, ExternalCalendarItem[]>();
  for (const item of items) {
    for (const day of externalItemDays(item)) {
      if (!map.has(day)) map.set(day, []);
      map.get(day)!.push(item);
    }
  }
  return map;
}

/** Local midnight `Date` → RFC 3339 with the local UTC offset (server requires offsets). */
export function offsetIso(date: Date): string {
  const pad = (n: number) => String(Math.abs(n)).padStart(2, "0");
  const tz = -date.getTimezoneOffset();
  const sign = tz >= 0 ? "+" : "-";
  return (
    `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}` +
    `T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}` +
    `${sign}${pad(Math.trunc(tz / 60))}:${pad(tz % 60)}`
  );
}

/**
 * Fetch the selected Google calendar for `[from, to)`; refreshes when the selection changes
 * in Calendar settings. Failures surface as `unavailable` and never hide BotSeat items.
 */
export function useExternalCalendarOverlay(
  api: WorkspaceApi | null | undefined,
  from: Date,
  to: Date,
) {
  const [selection, setSelection] = useState(readExternalCalendarSelection);
  const [items, setItems] = useState<ExternalCalendarItem[]>([]);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const fromIso = offsetIso(from);
  const clampedTo = to.getTime() - from.getTime() > MAX_RANGE_DAYS * 86_400_000
    ? shift(from, MAX_RANGE_DAYS)
    : to;
  const toIso = offsetIso(clampedTo);

  useEffect(() => {
    const refresh = () => setSelection(readExternalCalendarSelection());
    window.addEventListener(EXTERNAL_CALENDAR_CHANGED_EVENT, refresh);
    window.addEventListener("storage", refresh);
    return () => {
      window.removeEventListener(EXTERNAL_CALENDAR_CHANGED_EVENT, refresh);
      window.removeEventListener("storage", refresh);
    };
  }, []);

  useEffect(() => {
    const { connectionId, calendarId, busyOnly } = selection;
    if (!api?.listExternalCalendarEvents || !connectionId || !calendarId) {
      setItems([]);
      setUnavailable(null);
      return;
    }
    let cancelled = false;
    api
      .listExternalCalendarEvents({ connectionId, calendarId, from: fromIso, to: toIso, busyOnly })
      .then((res) => {
        if (cancelled) return;
        setItems(res.items);
        setUnavailable(res.unavailable ? res.unavailable.message || res.unavailable.code : null);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setItems([]);
        setUnavailable(err instanceof Error ? err.message : String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [api, selection, fromIso, toIso]);

  return { items, unavailable, active: Boolean(selection.connectionId && selection.calendarId) };
}
