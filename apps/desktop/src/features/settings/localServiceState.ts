import type { AppMessageKey } from "../../i18n";

/** Default API port of a CLI-managed local installation (mirrors `DEFAULT_LOCAL_API_PORT`). */
export const DEFAULT_LOCAL_API_PORT = 8787;

/**
 * Friendly phase of the local service shown in Settings → Server.
 *
 * Stack phases map 1:1 onto `botseat status --json` `stack.state`; the rest describe
 * why the desktop app cannot manage or read the local installation.
 */
export type LocalServicePhase =
  | "checking"
  | "running"
  | "starting"
  | "updating"
  | "unhealthy"
  | "stopped"
  | "not-installed"
  | "unreachable"
  | "cli-missing"
  | "port-mismatch";

const STACK_STATES: ReadonlySet<string> = new Set([
  "running",
  "starting",
  "updating",
  "unhealthy",
  "stopped",
  "not-installed",
]);

export function isLoopbackHost(rawUrl: string): boolean {
  try {
    const h = new URL(rawUrl.trim()).hostname.toLowerCase();
    return h === "127.0.0.1" || h === "localhost" || h === "::1" || h === "[::1]";
  } catch {
    return false;
  }
}

/**
 * Mirrors `can_manage_local_installation` in the Tauri host: the server must be a loopback
 * http(s) URL whose port equals the managed installation's API port. Every local-service
 * command is rejected with `LOCAL_SERVER_REQUIRED` otherwise.
 */
export function canManageLocalInstallation(serverUrl: string, apiPort: number): boolean {
  try {
    const parsed = new URL(serverUrl.trim());
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return false;
    if (!isLoopbackHost(serverUrl)) return false;
    const port = parsed.port ? Number(parsed.port) : parsed.protocol === "https:" ? 443 : 80;
    return port === (apiPort > 0 ? apiPort : DEFAULT_LOCAL_API_PORT);
  } catch {
    return false;
  }
}

/** Maps a raw CLI `stack.state`; anything unexpected is treated as unreadable, never shown raw. */
export function normalizeStackState(raw: unknown): LocalServicePhase {
  if (typeof raw === "string" && STACK_STATES.has(raw)) return raw as LocalServicePhase;
  return "unreachable";
}

export const PHASE_LABEL_KEY: Record<LocalServicePhase, AppMessageKey> = {
  checking: "localServicesStateChecking",
  running: "localServicesStateRunning",
  starting: "localServicesStateStarting",
  updating: "localServicesStateUpdating",
  unhealthy: "localServicesStateUnhealthy",
  stopped: "localServicesStateStopped",
  "not-installed": "localServicesStateNotInstalled",
  unreachable: "localServicesStateUnreachable",
  "cli-missing": "localServicesStateUnreachable",
  "port-mismatch": "localServicesStateNotConnected",
};

export const PHASE_DESC_KEY: Record<LocalServicePhase, AppMessageKey | null> = {
  checking: null,
  running: "localServicesDescRunning",
  starting: "localServicesDescStarting",
  updating: "localServicesDescUpdating",
  unhealthy: "localServicesDescUnhealthy",
  stopped: "localServicesDescStopped",
  "not-installed": "localServicesDescNotInstalled",
  unreachable: "localServicesDescUnreachable",
  "cli-missing": "localServicesDescCliMissing",
  "port-mismatch": "localServicesDescPortMismatch",
};

export function phaseTone(phase: LocalServicePhase): "success" | "warning" | "danger" | "neutral" {
  switch (phase) {
    case "running":
      return "success";
    case "starting":
    case "updating":
    case "unhealthy":
      return "warning";
    case "unreachable":
    case "cli-missing":
      return "danger";
    default:
      return "neutral";
  }
}

/** Whether the stack can be operated (start/stop/restart and the dependent sections). */
export function isManagedPhase(phase: LocalServicePhase): boolean {
  return (
    phase === "running" ||
    phase === "starting" ||
    phase === "updating" ||
    phase === "unhealthy" ||
    phase === "stopped" ||
    phase === "unreachable"
  );
}

/**
 * Whether the app is connected to a BotSeat deployed on this computer: installed and reached via
 * its own loopback address and port. Covers every lifecycle state of such an install, including
 * "can't read the status" and a missing CLI (both repairable from the section). Not installed,
 * port mismatch and the initial check are not a local deployment (yet).
 */
export function isLocalDeploymentPhase(phase: LocalServicePhase): boolean {
  return isManagedPhase(phase) || phase === "cli-missing";
}

const COMPONENT_LABEL_KEY: Record<string, AppMessageKey> = {
  worker: "localServicesComponentWorker",
  computer: "localServicesComponentComputer",
  caddy: "localServicesComponentCaddy",
  "voice-local": "localServicesComponentVoice",
};

export function componentLabelKey(service: string): AppMessageKey | null {
  return COMPONENT_LABEL_KEY[service] ?? null;
}

/** Extracts a readable message from a Tauri `DesktopError` (`{ code, message }`) or CLI outcome. */
export function describeHostError(err: unknown): {
  code: string | null;
  message: string;
} {
  if (typeof err === "string") return { code: null, message: err };
  if (err instanceof Error) return { code: null, message: err.message };
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    const code = typeof rec.code === "string" ? rec.code : null;
    const message =
      typeof rec.message === "string" && rec.message.trim()
        ? rec.message
        : typeof rec.error === "string"
          ? rec.error
          : (code ?? "");
    return { code, message };
  }
  return { code: null, message: "" };
}

export function formatBytesShort(bytes?: number | null): string | null {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return null;
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  return `${Math.round(mb)} MB`;
}
