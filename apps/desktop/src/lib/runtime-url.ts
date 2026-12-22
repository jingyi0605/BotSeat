import { isHostedWebMode } from "./glass";

/**
 * Normalizes a server URL to its canonical `scheme://host[:port]` origin.
 */
export function normalizeOriginUrl(rawUrl: string): string {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  try {
    return new URL(trimmed).origin;
  } catch {
    return trimmed;
  }
}

/**
 * Resolves the effective API base URL (`Spec 012` Task 6.2):
 * - Hosted Web mode strictly locks to `window.location.origin` (same-origin);
 * - Desktop mode uses the normalized user-configured server origin.
 */
export function resolveRuntimeApiBaseUrl(configuredServerUrl: string): string {
  if (isHostedWebMode() && typeof window !== "undefined" && window.location?.origin) {
    return window.location.origin;
  }
  return normalizeOriginUrl(configuredServerUrl);
}

/**
 * Returns `true` when running in a browser over non-secure LAN HTTP (`http://192.168.x.x`),
 * where `window.isSecureContext` is `false` and `navigator.mediaDevices.getUserMedia` is unavailable.
 */
export function isInsecureHttpContext(): boolean {
  if (typeof window === "undefined") return false;
  if (!isHostedWebMode()) return false;
  if (typeof window.isSecureContext === "boolean") {
    return !window.isSecureContext;
  }
  const proto = window.location?.protocol ?? "";
  const host = window.location?.hostname ?? "";
  const isLoopback = host === "localhost" || host === "127.0.0.1" || host === "::1";
  return proto === "http:" && !isLoopback;
}
