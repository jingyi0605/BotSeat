/**
 * RFC 4122 v4 UUID polyfill for non-secure LAN HTTP contexts (`http://192.168.x.x:8787`)
 * where browsers omit `window.crypto.randomUUID` (`Spec 012` Task 6.2, `FP-089`).
 */

function fillRandomBytes(buf: Uint8Array): Uint8Array {
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    return crypto.getRandomValues(buf);
  }
  for (let i = 0; i < buf.length; i += 1) {
    buf[i] = Math.floor(Math.random() * 256);
  }
  return buf;
}

/**
 * Generates an RFC 4122 v4 UUID directly from `crypto.getRandomValues` (never delegating
 * back into `crypto.randomUUID` so installing this function as `crypto.randomUUID` can never recurse).
 */
export function generateUuidV4(): string {
  const bytes = fillRandomBytes(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;

  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

/**
 * Installs `crypto.randomUUID` onto the global `Crypto` object when absent
 * (non-secure HTTP contexts), so any third-party or app code calling
 * `crypto.randomUUID()` works identically on LAN HTTP and HTTPS.
 */
export function installCryptoRandomUuidPolyfill(): boolean {
  if (typeof globalThis === "undefined") return false;
  const g = globalThis as unknown as { crypto?: Partial<Crypto> };
  if (!g.crypto) {
    try {
      Object.defineProperty(globalThis, "crypto", {
        value: { randomUUID: generateUuidV4 },
        configurable: true,
      });
      return true;
    } catch {
      return false;
    }
  }
  if (typeof g.crypto.randomUUID === "function") {
    return false;
  }
  try {
    Object.defineProperty(g.crypto, "randomUUID", {
      value: generateUuidV4,
      configurable: true,
      writable: true,
    });
    return true;
  } catch {
    return false;
  }
}
