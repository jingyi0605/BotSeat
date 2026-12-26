/**
 * Evaluates semantic version and protocol compatibility between BotSeat Desktop
 * and BotSeat Server (apiProtocolVersion = 0).
 */

export const BOTSEAT_API_PROTOCOL_VERSION = 0;

export interface BotSeatClientCompatibilityPolicy {
  minimumClientVersion?: string | null;
  maximumClientVersionExclusive?: string | null;
  recommendedClientVersion?: string | null;
  minimumServerVersion?: string | null;
}

export type BotSeatCompatibilityState =
  | "compatible"
  | "update-recommended"
  | "client-update-required"
  | "server-update-required"
  | "unknown";

interface SemVerParts {
  major: number;
  minor: number;
  patch: number;
  preTokens: string[];
  canonical: string;
}

const DIGITS_ONLY = /^\d+$/;
const NON_ZERO_OR_ZERO = /^(?:0|[1-9]\d*)$/;
const PRERELEASE_ALNUM = /^(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)$/;
const BUILD_TOKEN = /^[0-9A-Za-z-]+$/;

function parseSemVer(raw: string | null | undefined): SemVerParts | null {
  if (typeof raw !== "string") return null;
  let rest = raw.trim();
  if (!rest) return null;
  if (rest.startsWith("v")) {
    rest = rest.slice(1);
  }

  // Strip and validate optional "+build.meta" suffix.
  const plusIdx = rest.indexOf("+");
  if (plusIdx !== -1) {
    const buildMeta = rest.slice(plusIdx + 1);
    const buildParts = buildMeta.split(".");
    if (buildParts.length === 0 || !buildParts.every((part) => BUILD_TOKEN.test(part))) {
      return null;
    }
    rest = rest.slice(0, plusIdx);
  }

  // Extract optional "-pre.release" section.
  let preTokens: string[] = [];
  const dashIdx = rest.indexOf("-");
  if (dashIdx !== -1) {
    const preRaw = rest.slice(dashIdx + 1);
    const parts = preRaw.split(".");
    if (parts.length === 0 || !parts.every((part) => PRERELEASE_ALNUM.test(part))) {
      return null;
    }
    preTokens = parts;
    rest = rest.slice(0, dashIdx);
  }

  const core = rest.split(".");
  if (core.length !== 3 || !core.every((segment) => NON_ZERO_OR_ZERO.test(segment))) {
    return null;
  }

  const major = Number(core[0]);
  const minor = Number(core[1]);
  const patch = Number(core[2]);
  if (!Number.isSafeInteger(major) || !Number.isSafeInteger(minor) || !Number.isSafeInteger(patch)) {
    return null;
  }

  const suffix = preTokens.length > 0 ? `-${preTokens.join(".")}` : "";
  return {
    major,
    minor,
    patch,
    preTokens,
    canonical: `${major}.${minor}.${patch}${suffix}`,
  };
}

function compareDecimalStrings(lhs: string, rhs: string): number {
  if (lhs.length !== rhs.length) {
    return lhs.length - rhs.length;
  }
  if (lhs === rhs) return 0;
  return lhs < rhs ? -1 : 1;
}

function comparePrereleaseLists(lhs: readonly string[], rhs: readonly string[]): number {
  const lhsStable = lhs.length === 0;
  const rhsStable = rhs.length === 0;
  if (lhsStable && rhsStable) return 0;
  if (lhsStable) return 1;
  if (rhsStable) return -1;

  const limit = Math.min(lhs.length, rhs.length);
  for (let i = 0; i < limit; i += 1) {
    const leftPart = lhs[i]!;
    const rightPart = rhs[i]!;
    if (leftPart === rightPart) continue;

    const leftIsNum = DIGITS_ONLY.test(leftPart);
    const rightIsNum = DIGITS_ONLY.test(rightPart);
    if (leftIsNum && rightIsNum) {
      return compareDecimalStrings(leftPart, rightPart);
    }
    if (leftIsNum) return -1;
    if (rightIsNum) return 1;
    return leftPart < rightPart ? -1 : 1;
  }

  return lhs.length - rhs.length;
}

function compareSemVer(lhs: SemVerParts, rhs: SemVerParts): number {
  if (lhs.major !== rhs.major) return lhs.major - rhs.major;
  if (lhs.minor !== rhs.minor) return lhs.minor - rhs.minor;
  if (lhs.patch !== rhs.patch) return lhs.patch - rhs.patch;
  return comparePrereleaseLists(lhs.preTokens, rhs.preTokens);
}

export function normalizeBotSeatVersion(value: string): string | null {
  const parsed = parseSemVer(value);
  return parsed ? parsed.canonical : null;
}

export function compareBotSeatVersions(left: string, right: string): number | null {
  const lhs = parseSemVer(left);
  const rhs = parseSemVer(right);
  if (!lhs || !rhs) return null;
  return compareSemVer(lhs, rhs);
}

export function parseProtocolVersion(value: string | number | null | undefined): number | null {
  if (typeof value === "number") {
    return Number.isInteger(value) && value >= 0 ? value : null;
  }
  if (typeof value !== "string") return null;
  const cleaned = value.trim().replace(/^v/i, "");
  if (!DIGITS_ONLY.test(cleaned)) return null;
  const num = Number(cleaned);
  return Number.isSafeInteger(num) ? num : null;
}

export function defaultBotSeatCompatibilityWindow(
  releaseVersion: string,
): { minimum: string; maximumExclusive: string } | null {
  const parsed = parseSemVer(releaseVersion);
  if (!parsed) return null;
  return {
    minimum: `${parsed.major}.${parsed.minor}.0-0`,
    maximumExclusive: `${parsed.major}.${parsed.minor + 1}.0-0`,
  };
}

export function botSeatCompatibility(
  clientVersion: string,
  serverVersion: string | null,
  serverProtocolVersion: string | number | null = BOTSEAT_API_PROTOCOL_VERSION,
  policy: BotSeatClientCompatibilityPolicy = {},
  expectedProtocolVersion = BOTSEAT_API_PROTOCOL_VERSION,
): BotSeatCompatibilityState {
  const desktop = parseSemVer(clientVersion);
  const backend = parseSemVer(serverVersion);
  const protocol = parseProtocolVersion(serverProtocolVersion);
  if (!desktop || !backend || protocol === null) {
    return "unknown";
  }

  if (protocol > expectedProtocolVersion) return "client-update-required";
  if (protocol < expectedProtocolVersion) return "server-update-required";

  const backendDefault = defaultBotSeatCompatibilityWindow(backend.canonical);
  const desktopDefault = defaultBotSeatCompatibilityWindow(desktop.canonical);

  const floorClient = parseSemVer(policy.minimumClientVersion || backendDefault?.minimum || "");
  const ceilingClient = parseSemVer(
    policy.maximumClientVersionExclusive || backendDefault?.maximumExclusive || "",
  );
  const floorServer = parseSemVer(policy.minimumServerVersion || desktopDefault?.minimum || "");
  if (!floorClient || !ceilingClient || !floorServer) {
    return "unknown";
  }

  if (compareSemVer(desktop, floorClient) < 0) {
    return "client-update-required";
  }

  const desktopTooNew = compareSemVer(desktop, ceilingClient) >= 0;
  const serverTooOld = compareSemVer(backend, floorServer) < 0;
  if (desktopTooNew || serverTooOld) {
    return "server-update-required";
  }

  if (policy.recommendedClientVersion) {
    const targetDesktop = parseSemVer(policy.recommendedClientVersion);
    if (targetDesktop && compareSemVer(desktop, targetDesktop) < 0) {
      return "update-recommended";
    }
  }

  if (desktop.canonical === backend.canonical) {
    return "compatible";
  }
  return "update-recommended";
}
