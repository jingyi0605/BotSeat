/**
 * Semantic version compatibility evaluation between BotSeat Desktop and BotSeat Server
 * (ported from OutcomeGo `packages/contracts/src/version-compatibility.ts`, aligned to
 * botseat-rs `apiProtocolVersion = 0`).
 */

export const BOTSEAT_API_PROTOCOL_VERSION = 0;

export interface BotSeatClientCompatibilityPolicy {
  minimumClientVersion?: string | null;
  maximumClientVersionExclusive?: string | null;
  recommendedClientVersion?: string | null;
  minimumServerVersion?: string | null;
}

interface ParsedBotSeatVersion {
  major: number;
  minor: number;
  patch: number;
  prerelease: string[];
  normalized: string;
}

const VERSION_PATTERN =
  /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

const parseBotSeatVersion = (
  value: string | null | undefined,
): ParsedBotSeatVersion | null => {
  if (!value) return null;
  const match = value.trim().match(VERSION_PATTERN);
  if (!match) return null;
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]);
  if (![major, minor, patch].every(Number.isSafeInteger)) return null;
  const prerelease = match[4]?.split(".") ?? [];
  const normalized = `${major}.${minor}.${patch}${
    prerelease.length ? `-${prerelease.join(".")}` : ""
  }`;
  return { major, minor, patch, prerelease, normalized };
};

const compareNumericIdentifiers = (left: string, right: string) =>
  left.length === right.length ? (left < right ? -1 : 1) : left.length - right.length;

const compareParsedVersions = (
  left: ParsedBotSeatVersion,
  right: ParsedBotSeatVersion,
): number => {
  for (const key of ["major", "minor", "patch"] as const) {
    if (left[key] !== right[key]) return left[key] - right[key];
  }
  if (left.prerelease.length === 0 || right.prerelease.length === 0) {
    return left.prerelease.length === right.prerelease.length
      ? 0
      : left.prerelease.length === 0
        ? 1
        : -1;
  }
  const length = Math.max(left.prerelease.length, right.prerelease.length);
  for (let index = 0; index < length; index += 1) {
    const a = left.prerelease[index];
    const b = right.prerelease[index];
    if (a === undefined || b === undefined) return a === undefined ? -1 : 1;
    if (a === b) continue;
    const aNumeric = /^\d+$/.test(a);
    const bNumeric = /^\d+$/.test(b);
    if (aNumeric && bNumeric) return compareNumericIdentifiers(a, b);
    if (aNumeric !== bNumeric) return aNumeric ? -1 : 1;
    return a < b ? -1 : 1;
  }
  return 0;
};

export const normalizeBotSeatVersion = (value: string): string | null =>
  parseBotSeatVersion(value)?.normalized ?? null;

export const compareBotSeatVersions = (left: string, right: string): number | null => {
  const a = parseBotSeatVersion(left);
  const b = parseBotSeatVersion(right);
  return a && b ? compareParsedVersions(a, b) : null;
};

export const parseProtocolVersion = (
  value: string | number | null | undefined,
): number | null => {
  if (typeof value === "number") {
    return Number.isInteger(value) && value >= 0 ? value : null;
  }
  if (typeof value !== "string") return null;
  const trimmed = value.trim().replace(/^v/i, "");
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number(trimmed);
  return Number.isSafeInteger(parsed) ? parsed : null;
};

export const defaultBotSeatCompatibilityWindow = (
  releaseVersion: string,
): { minimum: string; maximumExclusive: string } | null => {
  const parsed = parseBotSeatVersion(releaseVersion);
  if (!parsed) return null;
  return {
    minimum: `${parsed.major}.${parsed.minor}.0-0`,
    maximumExclusive: `${parsed.major}.${parsed.minor + 1}.0-0`,
  };
};

export type BotSeatCompatibilityState =
  | "compatible"
  | "update-recommended"
  | "client-update-required"
  | "server-update-required"
  | "unknown";

export const botSeatCompatibility = (
  clientVersion: string,
  serverVersion: string | null,
  serverProtocolVersion: string | number | null = BOTSEAT_API_PROTOCOL_VERSION,
  policy: BotSeatClientCompatibilityPolicy = {},
  expectedProtocolVersion = BOTSEAT_API_PROTOCOL_VERSION,
): BotSeatCompatibilityState => {
  const client = parseBotSeatVersion(clientVersion);
  const server = parseBotSeatVersion(serverVersion);
  const parsedProto = parseProtocolVersion(serverProtocolVersion);
  if (!client || !server || parsedProto === null) return "unknown";

  if (parsedProto > expectedProtocolVersion) {
    return "client-update-required";
  }
  if (parsedProto < expectedProtocolVersion) {
    return "server-update-required";
  }

  const serverWindow = defaultBotSeatCompatibilityWindow(server.normalized);
  const clientWindow = defaultBotSeatCompatibilityWindow(client.normalized);
  const minimumClient = parseBotSeatVersion(
    policy.minimumClientVersion || serverWindow?.minimum || "",
  );
  const maximumClient = parseBotSeatVersion(
    policy.maximumClientVersionExclusive || serverWindow?.maximumExclusive || "",
  );
  const minimumServer = parseBotSeatVersion(
    policy.minimumServerVersion || clientWindow?.minimum || "",
  );
  if (!minimumClient || !maximumClient || !minimumServer) return "unknown";

  if (compareParsedVersions(client, minimumClient) < 0) return "client-update-required";
  if (
    compareParsedVersions(client, maximumClient) >= 0 ||
    compareParsedVersions(server, minimumServer) < 0
  ) {
    return "server-update-required";
  }

  const recommended = policy.recommendedClientVersion
    ? parseBotSeatVersion(policy.recommendedClientVersion)
    : null;
  if (recommended && compareParsedVersions(client, recommended) < 0) {
    return "update-recommended";
  }

  return client.normalized === server.normalized ? "compatible" : "update-recommended";
};
