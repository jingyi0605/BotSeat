import { BotSeatApiError, type WorkspaceApi } from "./api-client";
import type { HostBridge } from "./host-bridge";
import type { DeviceLocationFix, UserLocationStateView } from "./types";

/** Background refresh cadence when sending messages (Spec 012.1 req 8.3). */
export const LOCATION_REFRESH_INTERVAL_MS = 10 * 60 * 1000;

export type LocationCaptureErrorCode = "permission_denied" | "timeout" | "unavailable";

export class LocationCaptureError extends Error {
  readonly code: LocationCaptureErrorCode;
  constructor(code: LocationCaptureErrorCode, message: string) {
    super(message);
    this.name = "LocationCaptureError";
    this.code = code;
  }
}

export function isLocationDisabledError(err: unknown): boolean {
  return (
    err instanceof BotSeatApiError &&
    (err.code === "location_disabled" || err.status === 404)
  );
}

export function isLocationRevisionConflict(err: unknown): boolean {
  return (
    err instanceof BotSeatApiError &&
    (err.code === "location_sharing_changed" || err.status === 409)
  );
}

function classifyDesktopError(err: unknown): LocationCaptureErrorCode {
  const text =
    typeof err === "object" && err !== null && "code" in err
      ? String((err as { code?: unknown }).code)
      : err instanceof Error
        ? err.message
        : String(err);
  if (/PERMISSION_DENIED|denied/i.test(text)) return "permission_denied";
  if (/TIMEOUT|timed out/i.test(text)) return "timeout";
  return "unavailable";
}

function browserGeolocationFix(timeoutMs: number): Promise<DeviceLocationFix> {
  return new Promise((resolve, reject) => {
    if (typeof navigator === "undefined" || !navigator.geolocation) {
      reject(
        new LocationCaptureError(
          "unavailable",
          "Geolocation is not supported in this environment.",
        ),
      );
      return;
    }
    navigator.geolocation.getCurrentPosition(
      (pos) => {
        resolve({
          latitude: pos.coords.latitude,
          longitude: pos.coords.longitude,
          accuracyMeters: Number.isFinite(pos.coords.accuracy)
            ? Math.round(pos.coords.accuracy)
            : null,
          capturedAt: new Date(pos.timestamp || Date.now()).toISOString(),
          device: "computer",
        });
      },
      (geoErr) => {
        if (geoErr.code === 1) {
          reject(
            new LocationCaptureError(
              "permission_denied",
              geoErr.message || "Location permission was denied.",
            ),
          );
        } else if (geoErr.code === 3) {
          reject(
            new LocationCaptureError(
              "timeout",
              geoErr.message || "Timed out getting location.",
            ),
          );
        } else {
          reject(
            new LocationCaptureError(
              "unavailable",
              geoErr.message || "Unable to determine current location.",
            ),
          );
        }
      },
      {
        enableHighAccuracy: false,
        timeout: timeoutMs,
        maximumAge: 60_000,
      },
    );
  });
}

/**
 * Capture a one-shot device fix: prefers native macOS CoreLocation via Tauri `host_location_fix`,
 * falling back to `navigator.geolocation` on Web / Windows WebView2 when native is unavailable.
 */
export async function captureDeviceLocation(
  bridge: HostBridge,
  timeoutMs = 15_000,
): Promise<DeviceLocationFix> {
  if (bridge.isDesktop && bridge.hostLocationFix) {
    try {
      const fix = await bridge.hostLocationFix();
      if (fix) {
        return {
          latitude: fix.latitude,
          longitude: fix.longitude,
          accuracyMeters:
            fix.accuracyMeters != null && Number.isFinite(fix.accuracyMeters)
              ? Math.round(fix.accuracyMeters)
              : null,
          capturedAt: new Date().toISOString(),
          device: "computer",
        };
      }
    } catch (err) {
      const code = classifyDesktopError(err);
      if (code === "permission_denied" || code === "timeout") {
        throw new LocationCaptureError(
          code,
          err instanceof Error ? err.message : String(err),
        );
      }
      // `UNAVAILABLE` (e.g. non-macOS desktop) falls through to WebView geolocation.
    }
  }
  return browserGeolocationFix(timeoutMs);
}

interface LocationCacheEntry {
  disabled: boolean;
  lastCheckedAt: number;
  lastReportedAt: number;
  inFlight: boolean;
}

const cacheByApi = new WeakMap<WorkspaceApi, LocationCacheEntry>();

function getCache(api: WorkspaceApi): LocationCacheEntry {
  let entry = cacheByApi.get(api);
  if (!entry) {
    entry = { disabled: false, lastCheckedAt: 0, lastReportedAt: 0, inFlight: false };
    cacheByApi.set(api, entry);
  }
  return entry;
}

export function invalidateLocationCache(api: WorkspaceApi | null | undefined) {
  if (api) cacheByApi.delete(api);
}

export function recordLocationReported(api: WorkspaceApi | null | undefined, now = Date.now()) {
  if (!api) return;
  const entry = getCache(api);
  entry.lastCheckedAt = now;
  entry.lastReportedAt = now;
}

/**
 * Non-blocking background location refresh triggered when the user sends a message.
 * Only reports when location sharing is enabled and the last fix is older than 10 minutes.
 */
export function maybeRefreshLocationOnSend(
  api: WorkspaceApi | null | undefined,
  bridge: HostBridge,
  now = Date.now(),
): void {
  if (!api?.getLocationState || !api.putUserLocation) return;
  const cache = getCache(api);
  if (cache.disabled || cache.inFlight) return;
  if (now - cache.lastReportedAt < LOCATION_REFRESH_INTERVAL_MS) return;
  if (now - cache.lastCheckedAt < 60_000) return;

  cache.inFlight = true;
  cache.lastCheckedAt = now;

  void (async () => {
    try {
      const state: UserLocationStateView = await api.getLocationState!();
      if (!state.sharing.enabled) {
        return;
      }
      const prevTs = state.location?.capturedAt ? Date.parse(state.location.capturedAt) : NaN;
      if (Number.isFinite(prevTs) && now - prevTs < LOCATION_REFRESH_INTERVAL_MS) {
        cache.lastReportedAt = prevTs;
        return;
      }
      const fix = await captureDeviceLocation(bridge, 8_000);
      await api.putUserLocation!({
        fix,
        sharingRevision: state.sharing.revision,
      });
      cache.lastReportedAt = Date.now();
    } catch (err) {
      if (isLocationDisabledError(err)) {
        cache.disabled = true;
      }
      // Never block or disrupt message sending on location failure.
    } finally {
      cache.inFlight = false;
    }
  })();
}
