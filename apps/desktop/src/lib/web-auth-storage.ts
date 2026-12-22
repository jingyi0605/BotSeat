/**
 * Hosted Web authentication token persistence with graceful in-memory fallback
 * (`WEB_STORAGE_UNAVAILABLE`) and cross-tab `storage` sign-out synchronization
 * (`Spec 012` Task 6.2, `FP-089`).
 */

export const WEB_AUTH_TOKEN_KEY = "botseat:web-auth-token";

let inMemoryFallbackToken: string | null = null;
let storageUnavailable = false;

export function isWebStorageUnavailable(): boolean {
  return storageUnavailable;
}

export function readWebAuthToken(): string | null {
  try {
    if (typeof localStorage !== "undefined") {
      const val = localStorage.getItem(WEB_AUTH_TOKEN_KEY);
      if (val !== null) return val;
    }
  } catch {
    storageUnavailable = true;
  }
  return inMemoryFallbackToken;
}

export function writeWebAuthToken(token: string): void {
  inMemoryFallbackToken = token;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(WEB_AUTH_TOKEN_KEY, token);
      storageUnavailable = false;
    }
  } catch {
    storageUnavailable = true;
  }
}

export function clearWebAuthToken(): void {
  inMemoryFallbackToken = null;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.removeItem(WEB_AUTH_TOKEN_KEY);
    }
  } catch {
    storageUnavailable = true;
  }
}

/**
 * Listens for same-origin `storage` events so signing out in one browser tab
 * immediately signs out all sibling tabs.
 */
export function subscribeCrossTabWebSignOut(onSignOut: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  const handler = (event: StorageEvent) => {
    if (event.key === null || (event.key === WEB_AUTH_TOKEN_KEY && !event.newValue)) {
      inMemoryFallbackToken = null;
      onSignOut();
    }
  };
  window.addEventListener("storage", handler);
  return () => window.removeEventListener("storage", handler);
}
