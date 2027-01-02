import { type FormEvent, useCallback, useContext, useEffect, useRef, useState } from "react";
import {
  ChevronDown,
  MoreHorizontal,
  RefreshCw,
  SlidersHorizontal,
  Terminal,
  Trash2,
} from "lucide-react";
import {
  Banner,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  Input,
  Modal,
  Select,
  Switch,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import {
  hostBridge,
  type DesktopHostBridgeStatusView,
  type HostMessagesPermissionsView,
} from "../../lib/host-bridge";
import { detectShortcutPlatform } from "../../lib/shortcuts";
import type { Locale } from "../../lib/theme";
import type {
  CloudComputerTelemetryItem,
  ComputerResourceLimitsView,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  MachineMessagesSettingsView,
  SettingsWorkspaceSnapshot,
} from "../../lib/types";
import { LocalControl } from "../chat/DesktopJobCard";
import { BrowserNetworkSection } from "./BrowserNetworkSection";
import { ComputerNetworkPolicyDialog } from "./ComputerNetworkPolicyDialog";
import {
  MessagesPermissionsDialog,
  listMissingMessagesGrants,
} from "./MessagesPermissionsDialog";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow, StatusLabel } from "./SettingsUi";

const TELEMETRY_INTERVAL_MS = 5000;

type PlatformKind = "debian" | "ubuntu" | "alpine" | "fedora" | "arch" | "macos" | "windows" | "linux";

interface PlatformSummary {
  title: string;
  kind: PlatformKind;
  archTag: string | null;
}

interface DeletionConflictInfo {
  envId: string;
  envName: string;
  attachedBots: Array<{ id: string; name: string }>;
  fallbackDefaultName: string | null;
}

function formatArchTag(rawArch: string | null | undefined): string | null {
  const cleaned = rawArch?.trim().toLowerCase();
  if (!cleaned) return null;
  if (cleaned === "amd64" || cleaned === "x64") return "x86_64";
  if (cleaned === "aarch64" || cleaned === "arm64") return "ARM64";
  return cleaned;
}

function detectPlatformKind(descriptor: string): PlatformKind {
  const text = descriptor.toLowerCase();
  if (text.includes("ubuntu")) return "ubuntu";
  if (text.includes("debian")) return "debian";
  if (text.includes("alpine")) return "alpine";
  if (text.includes("fedora") || text.includes("rhel") || text.includes("centos")) return "fedora";
  if (text.includes("arch")) return "arch";
  if (text.includes("darwin") || text.includes("mac")) return "macos";
  if (text.includes("win")) return "windows";
  return "linux";
}

function supportsGraphicalShell(caps: Record<string, unknown>): boolean {
  return Boolean(caps.graphical === true || caps.fileManager === "thunar");
}

function describeEnvironmentOs(
  env: ExecutionEnvironmentView,
  metrics: CloudComputerTelemetryItem | null,
): PlatformSummary {
  if (metrics?.os?.name) {
    const basis = metrics.os.family || metrics.os.name;
    return {
      title: metrics.os.name,
      kind: detectPlatformKind(basis),
      archTag: formatArchTag(metrics.os.arch),
    };
  }

  const caps = env.capabilities ?? {};
  const capName =
    typeof caps.osName === "string" && caps.osName.trim().length > 0
      ? caps.osName.trim()
      : typeof caps.os === "string" && caps.os.trim().length > 0
        ? caps.os.trim()
        : null;
  const capArch = typeof caps.arch === "string" ? caps.arch : null;

  if (capName) {
    return {
      title: capName,
      kind: detectPlatformKind(capName),
      archTag: formatArchTag(capArch),
    };
  }

  return {
    title: supportsGraphicalShell(caps) ? "Linux Desktop" : "Linux",
    kind: "linux",
    archTag: formatArchTag(capArch),
  };
}

function healthDotTone(status: string, lifecycle: string): string {
  const isHealthy = status === "ready" && lifecycle === "ready";
  if (isHealthy) return "bg-[var(--status-success-dot)]";
  const isTransitioning =
    status === "starting" || lifecycle === "provisioning" || lifecycle === "draining";
  if (isTransitioning) return "bg-[var(--status-warning-dot)]";
  return "bg-[var(--status-danger-dot)]";
}

function formatHealthText(
  status: string,
  lifecycle: string,
  t: (key: AppMessageKey) => string,
): string {
  if (status === "ready" && lifecycle === "ready") return t("settingsCloudOnline");
  if (status === "starting" || lifecycle === "provisioning") {
    return t("settingsCloudProvisioning");
  }
  if (lifecycle === "draining") return t("settingsCloudDraining");
  if (lifecycle === "frozen") return t("settingsCloudFrozen");
  if (status === "degraded" || lifecycle === "degraded") return t("settingsCloudDegraded");
  return t("settingsCloudOffline");
}

function displayBackdropClass(kind: PlatformKind): string {
  const palette: Record<PlatformKind, string> = {
    ubuntu: "from-[#32172f] via-[#21182c] to-[#13121e]",
    debian: "from-[#241628] via-[#181c2e] to-[#101421]",
    macos: "from-[#16253b] via-[#1a2942] to-[#101726]",
    windows: "from-[#112645] via-[#152d52] to-[#0e1b30]",
    fedora: "from-[#122640] via-[#182d4a] to-[#0f1928]",
    alpine: "from-[#142030] via-[#172336] to-[#0e141f]",
    arch: "from-[#142030] via-[#172336] to-[#0e141f]",
    linux: "from-[#142030] via-[#172336] to-[#0e141f]",
  };
  return palette[kind];
}

function compactByteSize(value: number): string {
  if (!Number.isFinite(value) || value < 0) return "0G";
  const gib = value / 1024 ** 3;
  if (gib >= 100) return `${Math.round(gib)}G`;
  if (gib >= 1) return `${gib.toFixed(1).replace(/\.0$/, "")}G`;
  return `${Math.max(1, Math.round(value / 1024 ** 2))}M`;
}

function formatUsageRatio(
  used: number | null | undefined,
  capacity: number | null | undefined,
): string | null {
  if (
    used == null ||
    capacity == null ||
    !Number.isFinite(used) ||
    !Number.isFinite(capacity) ||
    capacity <= 0
  ) {
    return null;
  }
  return `${compactByteSize(used)}/${compactByteSize(capacity)}`;
}

function PlatformGlyph({ kind }: { kind: PlatformKind }) {
  switch (kind) {
    case "windows":
      return (
        <svg aria-hidden="true" viewBox="0 0 20 20" className="size-3.5 text-sky-300" fill="currentColor">
          <rect x="2.5" y="3" width="6.5" height="6.2" rx="0.6" />
          <rect x="10.5" y="2.5" width="7" height="6.7" rx="0.6" />
          <rect x="2.5" y="10.6" width="6.5" height="6.2" rx="0.6" />
          <rect x="10.5" y="10.6" width="7" height="6.9" rx="0.6" />
        </svg>
      );
    case "ubuntu":
      return (
        <svg
          aria-hidden="true"
          viewBox="0 0 20 20"
          className="size-3.5 text-orange-300"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.75"
        >
          <circle cx="10" cy="10" r="5.5" />
          <circle cx="10" cy="3.2" r="1.4" fill="currentColor" stroke="none" />
          <circle cx="4.1" cy="13.4" r="1.4" fill="currentColor" stroke="none" />
          <circle cx="15.9" cy="13.4" r="1.4" fill="currentColor" stroke="none" />
        </svg>
      );
    case "debian":
      return (
        <svg
          aria-hidden="true"
          viewBox="0 0 20 20"
          className="size-3.5 text-rose-300"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
        >
          <circle cx="10" cy="10" r="6.2" strokeDasharray="28 11" />
          <circle cx="10.4" cy="9.8" r="2.6" strokeDasharray="12 5" />
        </svg>
      );
    case "macos":
      return (
        <svg
          aria-hidden="true"
          viewBox="0 0 20 20"
          className="size-3.5 text-sky-200"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.7"
          strokeLinecap="round"
        >
          <rect x="2.5" y="3.5" width="15" height="13" rx="2.8" />
          <circle cx="7.4" cy="8.8" r="0.8" fill="currentColor" stroke="none" />
          <circle cx="12.6" cy="8.8" r="0.8" fill="currentColor" stroke="none" />
          <path d="M7.2 12.2 Q10 14.3 12.8 12.2" />
        </svg>
      );
    default:
      return <Terminal aria-hidden="true" className="size-3.5 text-emerald-300" strokeWidth={1.9} />;
  }
}

function MetricProgressBar({
  label,
  value,
  tooltip,
}: {
  label: string;
  value: number | null | undefined;
  tooltip?: string | null;
}) {
  const pct =
    value == null || !Number.isFinite(value)
      ? null
      : Math.round(Math.min(100, Math.max(0, value)));

  let fillClass = "bg-[var(--border-strong)]/40";
  let valueClass = "text-[var(--text-tertiary)]";
  if (pct !== null) {
    if (pct >= 90) {
      fillClass = "bg-[var(--status-danger-dot)]";
      valueClass = "text-[var(--status-danger-fg)]";
    } else if (pct >= 70) {
      fillClass = "bg-[var(--status-warning-dot)]";
      valueClass = "text-[var(--status-warning-fg)]";
    } else {
      fillClass = "bg-[var(--status-success-dot)]";
      valueClass = "text-[var(--text-primary)]";
    }
  }

  const widthPct = pct === null ? 0 : pct > 0 ? Math.max(6, pct) : 0;

  return (
    <div className="min-w-0" title={tooltip ? `${label} (${tooltip})` : undefined}>
      <div className="flex items-center justify-between gap-1 text-[10px]">
        <span className="truncate text-[var(--text-secondary)]">{label}</span>
        <span className={`shrink-0 font-medium tabular-nums ${valueClass}`}>
          {pct === null ? "—" : `${pct}%`}
        </span>
      </div>
      <div className="mt-1 h-[3px] w-full overflow-hidden rounded-full bg-[var(--border-hairline)]">
        <div
          className={`h-full rounded-full transition-all duration-300 ${fillClass}`}
          style={{ width: `${widthPct}%` }}
        />
      </div>
    </div>
  );
}

function ComputerCardActionsMenu({
  env,
  testing,
  deleting,
  t,
  onTest,
  onEdit,
  onSetDefault,
  onDelete,
}: {
  env: ExecutionEnvironmentView;
  testing: boolean;
  deleting: boolean;
  t: (key: AppMessageKey) => string;
  onTest: () => void;
  onEdit: () => void;
  onSetDefault: () => void;
  onDelete: () => void;
}) {
  const testActionLabel = testing ? t("settingsCloudTestingBtn") : t("settingsCloudTestConnBtn");
  const editActionLabel = t("settingsEditBtn");
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          aria-label={env.name}
          className="grid size-7 shrink-0 place-items-center rounded-[7px] bg-black/[0.055] text-[var(--text-secondary)] transition-colors hover:bg-black/[0.1] hover:text-[var(--text-primary)] dark:bg-white/[0.08] dark:hover:bg-white/[0.14]"
        >
          <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem onSelect={onTest} disabled={testing}>
          {testActionLabel}
        </DropdownMenuItem>
        <DropdownMenuItem onSelect={onEdit}>{editActionLabel}</DropdownMenuItem>
        {!env.isDefault && (
          <DropdownMenuItem onSelect={onSetDefault}>
            {t("settingsCloudSetDefaultBtn")}
          </DropdownMenuItem>
        )}
        <DropdownMenuSeparator />
        <DropdownMenuItem danger disabled={deleting} onSelect={onDelete}>
          {t("settingsCloudRemoveBtn")}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function CloudComputerCard({
  computer,
  telemetry,
  enterprise,
  testResult,
  testing,
  deleting,
  locale,
  onOpenAdvanced,
  onTest,
  onSetDefault,
  onEdit,
  onDelete,
}: {
  computer: ExecutionEnvironmentView;
  telemetry: CloudComputerTelemetryItem | null;
  enterprise: boolean;
  testResult?: ExecutionEnvironmentTestResult;
  testing: boolean;
  deleting: boolean;
  locale: Locale;
  onOpenAdvanced: () => void;
  onTest: () => void;
  onSetDefault: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const platform = describeEnvironmentOs(computer, telemetry);
  const res = telemetry?.resources ?? null;
  const telemetryLive =
    res !== null &&
    (res.cpuPercent != null || res.memoryPercent != null || res.diskPercent != null);

  return (
    <article className="flex flex-col overflow-hidden rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] transition-colors hover:border-[var(--border-strong)]">
      {/* Desktop monitor preview */}
      <div className="flex flex-col items-center bg-[var(--bg-canvas-elevated)]/60 px-3 pb-2 pt-2.5">
        <div className="w-full max-w-[180px] overflow-hidden rounded-[8px] border-2 border-[#2b303b] bg-[#0d1016] shadow-md dark:border-[#3a404f]">
          <div
            className={`relative flex aspect-[16/10] flex-col justify-between overflow-hidden bg-gradient-to-br p-1.5 text-white ${displayBackdropClass(
              platform.kind,
            )}`}
          >
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 bg-gradient-to-tr from-transparent via-transparent to-white/[0.08]"
            />

            <header className="relative z-10 flex items-center justify-between gap-1">
              <span className="inline-flex items-center gap-1 rounded-full bg-black/45 px-1.5 py-0.5 text-[9px] font-medium leading-none text-white/90">
                <span
                  className={`size-1.5 shrink-0 rounded-full ${healthDotTone(
                    computer.status,
                    computer.lifecycleState,
                  )}`}
                />
                <span>{formatHealthText(computer.status, computer.lifecycleState, t)}</span>
              </span>
              {computer.isDefault && (
                <span className="rounded-full bg-white/18 px-1.5 py-0.5 text-[9px] font-medium leading-none text-white">
                  {t("settingsCloudDefaultBadge")}
                </span>
              )}
            </header>

            <div className="relative z-10 my-auto flex flex-col items-center gap-1 text-center">
              <div className="flex size-6 items-center justify-center rounded-[6px] border border-white/15 bg-white/10">
                <PlatformGlyph kind={platform.kind} />
              </div>
              <span
                className="w-full truncate px-1 text-[11px] font-semibold leading-snug text-white"
                title={platform.title}
              >
                {platform.title}
              </span>
            </div>

            <footer className="relative z-10 flex justify-center">
              <span className="inline-flex max-w-full items-center gap-1 rounded-full bg-black/40 px-2 py-0.5 text-[9px] leading-none text-white/80">
                <span className="truncate">
                  {t("settingsCloudBoundBots").replace("{count}", String(computer.boundBotCount))}
                </span>
                {platform.archTag && (
                  <>
                    <span aria-hidden="true" className="opacity-40">
                      ·
                    </span>
                    <span className="shrink-0">{platform.archTag}</span>
                  </>
                )}
              </span>
            </footer>
          </div>
        </div>
        <div
          aria-hidden="true"
          className="h-1.5 w-5 rounded-b-[2px] bg-[var(--border-strong)] opacity-80"
        />
        <div
          aria-hidden="true"
          className="mt-px h-[3px] w-12 rounded-full bg-[var(--border-strong)] opacity-60"
        />
      </div>

      {/* Metadata and controls */}
      <div className="flex flex-1 flex-col gap-1.5 px-2.5 py-2.5">
        <div className="min-w-0">
          <div
            className="truncate text-[12.5px] font-semibold leading-tight text-[var(--text-primary)]"
            title={computer.name}
          >
            {computer.name}
          </div>
          {!enterprise && computer.endpointUrl && (
            <div
              className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-secondary)]"
              title={computer.endpointUrl}
            >
              {computer.endpointUrl}
            </div>
          )}
          {computer.notes && (
            <div
              className="mt-0.5 truncate text-[10px] text-[var(--text-tertiary)]"
              title={computer.notes}
            >
              {computer.notes}
            </div>
          )}
        </div>

        {testResult && (
          <div
            className={
              testResult.healthy
                ? "truncate text-[10.5px] text-[var(--status-success-fg)]"
                : "truncate text-[10.5px] text-[var(--status-danger-fg)]"
            }
            title={testResult.healthy ? undefined : (testResult.error ?? undefined)}
          >
            {testResult.healthy
              ? t("settingsCloudConnectedMs").replace("{ms}", String(testResult.latencyMs))
              : testResult.error || t("settingsCloudConnFailed")}
          </div>
        )}

        <div className="mt-auto flex items-center gap-1 pt-1">
          <button
            type="button"
            onClick={onOpenAdvanced}
            className="inline-flex h-7 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[var(--radius-xs)] bg-[var(--bg-surface-subtle)] px-2 text-[11.5px] font-normal text-[var(--text-primary)] transition-colors hover:bg-[var(--bg-surface-hover)]"
          >
            <SlidersHorizontal className="size-3 shrink-0" strokeWidth={1.75} />
            <span className="truncate">{t("settingsCloudAdvancedBtn")}</span>
          </button>
          {!enterprise && (
            <ComputerCardActionsMenu
              env={computer}
              testing={testing}
              deleting={deleting}
              t={t}
              onTest={onTest}
              onEdit={onEdit}
              onSetDefault={onSetDefault}
              onDelete={onDelete}
            />
          )}
        </div>
      </div>

      {/* Telemetry footer */}
      <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-2.5 py-2">
        <div className="flex items-center justify-between gap-1 text-[10px] text-[var(--text-tertiary)]">
          <span className="truncate">{t("settingsCloudResourceUsage")}</span>
          <span className="inline-flex shrink-0 items-center gap-1">
            <span
              className={`size-1.5 rounded-full ${
                telemetryLive ? "bg-[var(--status-success-dot)]" : "bg-[var(--text-tertiary)]/50"
              }`}
            />
            <span>{telemetryLive ? t("settingsCloudLiveTag") : t("settingsUnavailable")}</span>
          </span>
        </div>
        <div className="mt-1.5 grid grid-cols-3 gap-1.5">
          <MetricProgressBar label="CPU" value={res?.cpuPercent} />
          <MetricProgressBar
            label={t("settingsCloudRamLabel")}
            value={res?.memoryPercent}
            tooltip={formatUsageRatio(res?.memoryUsedBytes, res?.memoryTotalBytes)}
          />
          <MetricProgressBar
            label={t("settingsCloudDiskLabel")}
            value={res?.diskPercent}
            tooltip={formatUsageRatio(res?.diskUsedBytes, res?.diskTotalBytes)}
          />
        </div>
      </div>
    </article>
  );
}

function BoxDisplayResolutionForm({
  api,
  locale,
  computerId,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  computerId: string;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [width, setWidth] = useState(1280);
  const [height, setHeight] = useState(800);
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getComputerDisplay) return;
    let mounted = true;
    setSaved(false);
    setError(null);
    void api
      .getComputerDisplay(computerId)
      .then((cfg) => {
        if (mounted && cfg) {
          setWidth(cfg.width);
          setHeight(cfg.height);
        }
      })
      .catch((err) => {
        if (mounted) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      mounted = false;
    };
  }, [api, computerId]);

  const onSave = (ev: FormEvent) => {
    ev.preventDefault();
    if (!api?.saveComputerDisplay || busy) return;
    setBusy(true);
    setError(null);
    void api
      .saveComputerDisplay({ width, height, computerId })
      .then((updated) => {
        setWidth(updated.width);
        setHeight(updated.height);
        setSaved(true);
      })
      .catch((err) => {
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => setBusy(false));
  };

  return (
    <section aria-label={t("settingsCloudBoxDisplaySection")} className="mt-6">
      <SectionLabel>{t("settingsCloudBoxDisplaySection")}</SectionLabel>
      <SettingsGroup>
        <form className="py-3" onSubmit={onSave}>
          <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--text-primary)]">
            <span className="mr-auto">{t("settingsCloudBoxDisplayTitle")}</span>
            <input
              aria-label={t("settingsBoxDisplayWidth")}
              className="bs-settings-input w-20 text-center tabular-nums"
              type="number"
              min={640}
              max={7680}
              required
              value={width}
              onChange={(ev) => {
                setSaved(false);
                setWidth(Number(ev.target.value));
              }}
            />
            <span aria-hidden="true" className="text-[var(--text-secondary)]">
              ×
            </span>
            <input
              aria-label={t("settingsBoxDisplayHeight")}
              className="bs-settings-input w-20 text-center tabular-nums"
              type="number"
              min={480}
              max={4320}
              required
              value={height}
              onChange={(ev) => {
                setSaved(false);
                setHeight(Number(ev.target.value));
              }}
            />
            <Button variant="secondary" size="xs" type="submit" loading={busy}>
              {t("settingsCloudBoxDisplaySaveBtn")}
            </Button>
          </div>
          {error ? (
            <p role="alert" className="mt-1.5 text-[12px] text-[var(--status-danger-fg)]">
              {error}
            </p>
          ) : null}
          <p className="mt-2 text-[12px] leading-4 text-[var(--text-secondary)]">
            {saved ? `${t("settingsCloudBoxDisplaySaved")} ` : ""}
            {t("settingsCloudBoxDisplayDesc")}
          </p>
        </form>
      </SettingsGroup>
    </section>
  );
}

const GIB_BYTES = 1024 * 1024 * 1024;

function formatGiB(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "—";
  const gib = bytes / GIB_BYTES;
  return `${Number.isInteger(gib) ? gib : gib.toFixed(1)} GiB`;
}

function bytesToGiBInput(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "";
  const gib = Math.round((bytes / GIB_BYTES) * 10) / 10;
  return String(gib);
}

function ComputerResourceLimitsForm({
  api,
  locale,
  computerId,
  telemetry,
  enterprise,
  onSaved,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  computerId: string;
  telemetry: CloudComputerTelemetryItem | null;
  enterprise: boolean;
  onSaved?: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [cpuDraft, setCpuDraft] = useState("");
  const [memGiBDraft, setMemGiBDraft] = useState("");
  const [dockerHostDraft, setDockerHostDraft] = useState("");
  const [containerNameDraft, setContainerNameDraft] = useState("");
  const [composeFileDraft, setComposeFileDraft] = useState("");
  const [dockerOpen, setDockerOpen] = useState(false);
  const [snapshot, setSnapshot] = useState<ComputerResourceLimitsView | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [savedNotice, setSavedNotice] = useState<{
    tone: "success" | "warning" | "muted";
    text: string;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const activeComputerIdRef = useRef(computerId);
  const mountedRef = useRef(true);
  activeComputerIdRef.current = computerId;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setSnapshot(null);
    setCpuDraft("");
    setMemGiBDraft("");
    setDockerHostDraft("");
    setContainerNameDraft("");
    setComposeFileDraft("");
    setDockerOpen(false);
    setError(null);
    setSavedNotice(null);
    if (!api?.getExecutionEnvironmentResources) return;
    let mounted = true;
    setLoading(true);
    void api
      .getExecutionEnvironmentResources(computerId)
      .then((res) => {
        if (!mounted) return;
        setSnapshot(res);
        setCpuDraft(res.cpuLimitCores != null ? String(res.cpuLimitCores) : "");
        setMemGiBDraft(bytesToGiBInput(res.memoryLimitBytes));
        setDockerHostDraft(res.dockerConfig?.dockerHost ?? "");
        setContainerNameDraft(res.dockerConfig?.containerName ?? "");
        setComposeFileDraft(res.dockerConfig?.composeFile ?? "");
        if (res.dockerConfig?.dockerHost || res.docker?.error) {
          setDockerOpen(true);
        }
      })
      .catch((err) => {
        if (mounted) setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (mounted) setLoading(false);
      });
    return () => {
      mounted = false;
    };
  }, [api, computerId]);

  const readOnly = enterprise || snapshot?.editable === false;
  const runtime = snapshot?.runtime;
  const docker = snapshot?.docker;
  const containerMemBytes =
    docker?.memoryBytes ??
    runtime?.containerMemoryLimitBytes ??
    runtime?.hostMemoryBytes ??
    telemetry?.resources?.memoryTotalBytes ??
    runtime?.effectiveMemoryLimitBytes ??
    null;
  const effectiveContainerCpu = runtime?.online
    ? (runtime.containerCpuLimitCores ?? docker?.cpuCores ?? null)
    : (docker?.cpuCores ?? runtime?.containerCpuLimitCores ?? null);
  const containerCpuLabel =
    effectiveContainerCpu != null
      ? `${effectiveContainerCpu} ${locale === "zh-CN" ? "核" : "cores"}`
      : runtime?.hostCpuCores != null
        ? `${t("settingsCloudResourcesPresetUnlimited")} (${tv("settingsCloudResourcesHostCores", { cores: runtime.hostCpuCores })})`
        : t("settingsCloudResourcesPresetUnlimited");

  const applyPreset = (cpu: string, memGiB: string) => {
    if (readOnly) return;
    setCpuDraft(cpu);
    setMemGiBDraft(memGiB);
    setSavedNotice(null);
    setError(null);
  };

  const onSave = (ev: FormEvent) => {
    ev.preventDefault();
    if (!api?.saveExecutionEnvironmentResources || busy || readOnly) return;
    setError(null);
    setSavedNotice(null);

    const cpuRaw = cpuDraft.trim();
    let cpuLimitCores: number | null = null;
    if (cpuRaw !== "") {
      const parsedCpu = Number(cpuRaw);
      if (!Number.isFinite(parsedCpu) || parsedCpu < 0.5 || parsedCpu > 256) {
        setError(t("settingsCloudResourcesInvalidCpu"));
        return;
      }
      cpuLimitCores = Math.round(parsedCpu * 100) / 100;
    }

    const memRaw = memGiBDraft.trim();
    let memoryLimitBytes: number | null = null;
    if (memRaw !== "") {
      const parsedMem = Number(memRaw);
      if (!Number.isFinite(parsedMem) || parsedMem < 0.5 || parsedMem > 512) {
        setError(t("settingsCloudResourcesInvalidMem"));
        return;
      }
      memoryLimitBytes = Math.round(parsedMem * GIB_BYTES);
    }

    const dockerConfig = {
      dockerHost: dockerHostDraft.trim() || null,
      containerName: containerNameDraft.trim() || null,
      composeFile: composeFileDraft.trim() || null,
      composeService: snapshot?.dockerConfig?.composeService ?? null,
    };

    const targetComputerId = computerId;
    setBusy(true);
    void api
      .saveExecutionEnvironmentResources(targetComputerId, {
        cpuLimitCores,
        memoryLimitBytes,
        dockerConfig,
      })
      .then((updated) => {
        if (!mountedRef.current || activeComputerIdRef.current !== targetComputerId) return;
        setSnapshot(updated);
        setCpuDraft(updated.cpuLimitCores != null ? String(updated.cpuLimitCores) : "");
        setMemGiBDraft(bytesToGiBInput(updated.memoryLimitBytes));
        setDockerHostDraft(updated.dockerConfig?.dockerHost ?? "");
        setContainerNameDraft(updated.dockerConfig?.containerName ?? "");
        setComposeFileDraft(updated.dockerConfig?.composeFile ?? "");

        const d = updated.docker;
        if (d?.applied) {
          const cname = d.containerName || d.containerId || "container";
          if (d.error) {
            setSavedNotice({
              tone: "warning",
              text: tv("settingsCloudResourcesSavedDockerPartialCompose", {
                container: cname,
                error: d.error,
              }),
            });
          } else if (d.composeUpdated) {
            setSavedNotice({
              tone: "success",
              text: tv("settingsCloudResourcesSavedDockerAndCompose", { container: cname }),
            });
          } else {
            setSavedNotice({
              tone: "success",
              text: tv("settingsCloudResourcesSavedDockerLiveOnly", { container: cname }),
            });
          }
          onSaved?.();
          return;
        }
        if (d?.configured && d.error) {
          setDockerOpen(true);
          setError(d.error);
          onSaved?.();
          return;
        }

        const st = updated.runtime?.applyState;
        const ceilingMemStr = formatGiB(
          updated.runtime?.containerMemoryLimitBytes ??
            updated.runtime?.hostMemoryBytes ??
            containerMemBytes,
        );
        const ceilingCpuVal =
          updated.runtime?.containerCpuLimitCores ?? updated.runtime?.hostCpuCores ?? null;
        const ceilingCpuStr =
          ceilingCpuVal != null
            ? `${ceilingCpuVal} ${locale === "zh-CN" ? "核" : "cores"}`
            : t("settingsCloudResourcesPresetUnlimited");
        if (st === "applied") {
          setSavedNotice({ tone: "success", text: t("settingsCloudResourcesSavedApplied") });
        } else if (st === "clamped_by_container") {
          setSavedNotice({
            tone: "warning",
            text: tv("settingsCloudResourcesSavedClamped", {
              mem: ceilingMemStr,
              cpu: ceilingCpuStr,
            }),
          });
        } else if (st === "advisory") {
          setSavedNotice({ tone: "muted", text: t("settingsCloudResourcesSavedAdvisory") });
        } else if (st === "unsupported") {
          setSavedNotice({ tone: "muted", text: t("settingsCloudResourcesSavedUnsupported") });
        } else if (st === "error") {
          setError(updated.runtime?.applyMessage || t("settingsCloudResourcesSavedPending"));
        } else {
          setSavedNotice({ tone: "muted", text: t("settingsCloudResourcesSavedPending") });
        }
        onSaved?.();
      })
      .catch((err) => {
        if (!mountedRef.current || activeComputerIdRef.current !== targetComputerId) return;
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (mountedRef.current && activeComputerIdRef.current === targetComputerId) {
          setBusy(false);
        }
      });
  };

  const autoContainerHint =
    docker?.containerName || runtime?.containerId || "botseat-computer-1";
  const autoComposeHint = docker?.composeFile || t("settingsCloudResourcesDockerComposePlaceholder");

  const presets = [
    { label: locale === "zh-CN" ? "2 核 / 4 GiB" : "2 CPU / 4 GiB", cpu: "2", mem: "4" },
    { label: locale === "zh-CN" ? "4 核 / 8 GiB" : "4 CPU / 8 GiB", cpu: "4", mem: "8" },
    { label: locale === "zh-CN" ? "8 核 / 16 GiB" : "8 CPU / 16 GiB", cpu: "8", mem: "16" },
    { label: t("settingsCloudResourcesPresetDefault"), cpu: "", mem: "" },
  ];
  const memPlaceholder =
    containerMemBytes != null
      ? tv("settingsCloudResourcesMemPlaceholderCurrent", { mem: formatGiB(containerMemBytes) })
      : t("settingsCloudResourcesMemPlaceholder");

  return (
    <section aria-label={t("settingsCloudResourcesSection")} className="mt-6">
      <SectionLabel>{t("settingsCloudResourcesSection")}</SectionLabel>
      <SettingsGroup>
        <form className="py-3 space-y-3" noValidate onSubmit={onSave}>
          <div className="flex flex-wrap items-center justify-between gap-2 text-[12px] text-[var(--text-secondary)]">
            <span>
              {tv("settingsCloudResourcesCeilingSummary", {
                mem: formatGiB(containerMemBytes),
                cpu: containerCpuLabel,
              })}
            </span>
            {!readOnly ? (
              <div className="flex flex-wrap items-center gap-1.5">
                {presets.map((p) => {
                  const active = cpuDraft.trim() === p.cpu && memGiBDraft.trim() === p.mem;
                  return (
                    <button
                      key={p.label}
                      type="button"
                      onClick={() => applyPreset(p.cpu, p.mem)}
                      className={`rounded-[6px] border px-2 py-0.5 text-[11px] transition-colors ${
                        active
                          ? "border-[var(--accent)] bg-[var(--accent)]/12 text-[var(--text-primary)]"
                          : "border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      {p.label}
                    </button>
                  );
                })}
              </div>
            ) : null}
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end">
            <label className="flex flex-col gap-1 text-[12px] text-[var(--text-secondary)]">
              <span>{t("settingsCloudResourcesCpuLabel")}</span>
              <input
                aria-label={t("settingsCloudResourcesCpuLabel")}
                className="bs-settings-input w-full tabular-nums"
                type="number"
                step="any"
                min={0.5}
                max={256}
                disabled={readOnly || loading}
                placeholder={t("settingsCloudResourcesCpuPlaceholder")}
                value={cpuDraft}
                onChange={(ev) => {
                  setSavedNotice(null);
                  setError(null);
                  setCpuDraft(ev.target.value);
                }}
              />
            </label>
            <label className="flex flex-col gap-1 text-[12px] text-[var(--text-secondary)]">
              <span>{t("settingsCloudResourcesMemLabel")}</span>
              <input
                aria-label={t("settingsCloudResourcesMemLabel")}
                className="bs-settings-input w-full tabular-nums"
                type="number"
                step="any"
                min={0.5}
                max={512}
                disabled={readOnly || loading}
                placeholder={memPlaceholder}
                value={memGiBDraft}
                onChange={(ev) => {
                  setSavedNotice(null);
                  setError(null);
                  setMemGiBDraft(ev.target.value);
                }}
              />
            </label>
            {!readOnly ? (
              <Button variant="secondary" size="xs" type="submit" loading={busy} disabled={loading}>
                {t("settingsCloudResourcesSaveBtn")}
              </Button>
            ) : null}
          </div>

          {!readOnly ? (
            <div className="border-t border-[var(--border-hairline)] pt-2.5">
              <button
                type="button"
                onClick={() => setDockerOpen((prev) => !prev)}
                className="flex w-full items-center justify-between gap-2 text-left text-[12px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
              >
                <span className="inline-flex items-center gap-1.5">
                  <ChevronDown
                    className={`size-3.5 transition-transform ${dockerOpen ? "rotate-180" : ""}`}
                    strokeWidth={1.75}
                  />
                  <span>{t("settingsCloudResourcesDockerToggle")}</span>
                </span>
                {docker?.available && (docker.containerName || docker.containerId) ? (
                  <span className="text-[11px] font-medium text-[var(--status-success-fg)]">
                    {tv("settingsCloudResourcesDockerConnected", {
                      container: docker.containerName || docker.containerId || "",
                    })}
                  </span>
                ) : null}
              </button>

              {dockerOpen ? (
                <div className="mt-2.5 space-y-2.5">
                  <label className="flex flex-col gap-1 text-[12px] text-[var(--text-secondary)]">
                    <span>{t("settingsCloudResourcesDockerHostLabel")}</span>
                    <input
                      aria-label={t("settingsCloudResourcesDockerHostLabel")}
                      className="bs-settings-input w-full font-mono text-[12px]"
                      type="text"
                      disabled={loading || busy}
                      placeholder={t("settingsCloudResourcesDockerHostPlaceholder")}
                      value={dockerHostDraft}
                      onChange={(ev) => {
                        setSavedNotice(null);
                        setError(null);
                        setDockerHostDraft(ev.target.value);
                      }}
                    />
                    <span className="text-[11px] text-[var(--text-tertiary)]">
                      {t("settingsCloudResourcesDockerHostHint")}
                    </span>
                  </label>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <label className="flex flex-col gap-1 text-[12px] text-[var(--text-secondary)]">
                      <span>{t("settingsCloudResourcesDockerContainerLabel")}</span>
                      <input
                        aria-label={t("settingsCloudResourcesDockerContainerLabel")}
                        className="bs-settings-input w-full font-mono text-[12px]"
                        type="text"
                        disabled={loading || busy}
                        placeholder={tv("settingsCloudResourcesDockerContainerPlaceholder", {
                          example: autoContainerHint,
                        })}
                        value={containerNameDraft}
                        onChange={(ev) => {
                          setSavedNotice(null);
                          setError(null);
                          setContainerNameDraft(ev.target.value);
                        }}
                      />
                    </label>
                    <label className="flex flex-col gap-1 text-[12px] text-[var(--text-secondary)]">
                      <span>{t("settingsCloudResourcesDockerComposeLabel")}</span>
                      <input
                        aria-label={t("settingsCloudResourcesDockerComposeLabel")}
                        className="bs-settings-input w-full font-mono text-[12px]"
                        type="text"
                        disabled={loading || busy}
                        placeholder={autoComposeHint}
                        value={composeFileDraft}
                        onChange={(ev) => {
                          setSavedNotice(null);
                          setError(null);
                          setComposeFileDraft(ev.target.value);
                        }}
                      />
                    </label>
                  </div>
                </div>
              ) : null}
            </div>
          ) : null}

          {error ? (
            <p role="alert" className="text-[12px] text-[var(--status-danger-fg)]">
              {error}
            </p>
          ) : null}
          {savedNotice ? (
            <p
              className={`text-[12px] leading-4 ${
                savedNotice.tone === "success"
                  ? "text-[var(--status-success-fg)]"
                  : savedNotice.tone === "warning"
                    ? "text-[var(--status-warning-fg)]"
                    : "text-[var(--text-secondary)]"
              }`}
            >
              {savedNotice.text}
            </p>
          ) : readOnly ? (
            <p className="text-[12px] leading-4 text-[var(--text-secondary)]">
              {t("settingsCloudResourcesEnterpriseHint")}
            </p>
          ) : null}
        </form>
      </SettingsGroup>
    </section>
  );
}

function EnvironmentAdvancedModal({
  api,
  locale,
  computer,
  telemetry,
  enterprise,
  isHostedWeb,
  onRefreshTelemetry,
  onClose,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  computer: ExecutionEnvironmentView | null;
  telemetry: CloudComputerTelemetryItem | null;
  enterprise: boolean;
  isHostedWeb: boolean;
  onRefreshTelemetry?: () => void;
  onClose: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [policyModalOpen, setPolicyModalOpen] = useState(false);

  useEffect(() => {
    setPolicyModalOpen(false);
  }, [computer?.id]);

  if (!computer) return null;

  const platform = describeEnvironmentOs(computer, telemetry);
  const profileLabel =
    computer.browserProfileMode === "isolated"
      ? t("settingsCloudProfileIsolated")
      : t("settingsCloudProfileShared");
  const details: string[] = [platform.title];
  if (!enterprise && computer.endpointUrl) {
    details.push(computer.endpointUrl);
  }
  details.push(profileLabel);

  return (
    <>
      <Modal
        open={Boolean(computer)}
        onOpenChange={(isOpen) => {
          if (!isOpen) onClose();
        }}
        title={`${computer.name} · ${t("settingsCloudAdvTitle")}`}
        description={details.join(" · ")}
        maxWidthClass="max-w-[660px]"
      >
        <div className="space-y-1">
          <BrowserNetworkSection
            api={api}
            locale={locale}
            computerId={computer.id}
            isHostedWeb={isHostedWeb}
          />

          <section aria-label={t("settingsCloudFirewallSection")} className="mt-6">
            <SectionLabel>{t("settingsCloudFirewallSection")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                title={t("settingsCloudFirewallTitle")}
                description={t("settingsCloudFirewallDesc")}
                locale={locale}
                control={
                  <button
                    type="button"
                    aria-label={t("settingsManageBtn")}
                    title={t("settingsManageBtn")}
                    onClick={() => setPolicyModalOpen(true)}
                    className="grid size-8 place-items-center rounded-[8px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] transition-colors hover:border-[var(--accent)]/50 hover:bg-[var(--accent)]/10"
                  >
                    <SlidersHorizontal className="size-3.5" strokeWidth={1.75} />
                  </button>
                }
              />
            </SettingsGroup>
          </section>

          <ComputerResourceLimitsForm
            key={computer.id}
            api={api}
            locale={locale}
            computerId={computer.id}
            telemetry={telemetry}
            enterprise={enterprise}
            onSaved={onRefreshTelemetry}
          />

          <BoxDisplayResolutionForm api={api} locale={locale} computerId={computer.id} />
        </div>
      </Modal>

      <ComputerNetworkPolicyDialog
        api={api}
        locale={locale}
        open={policyModalOpen}
        onOpenChange={setPolicyModalOpen}
        computerId={computer.id}
        computerName={computer.name}
      />
    </>
  );
}

export interface CloudComputersSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  settings: SettingsWorkspaceSnapshot | null;
}

function PermissionState({ granted, locale }: { granted: boolean; locale: Locale }) {
  return (
    <span
      className={
        granted
          ? "font-medium text-[var(--status-success-fg)]"
          : "font-medium text-[var(--status-warning-fg)]"
      }
    >
      {translate(locale, granted ? "settingsPermGranted" : "settingsPermNotGranted")}
    </span>
  );
}

export function CloudComputersSection({
  api,
  locale,
  isEnterprise,
  isHostedWeb,
  settings,
}: CloudComputersSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const localControl = useContext(LocalControl);
  const [savingControl, setSavingControl] = useState(false);
  const [savingScreen, setSavingScreen] = useState(false);
  const [savingBridge, setSavingBridge] = useState(false);
  const [bridgeEnabledOverride, setBridgeEnabledOverride] = useState<boolean | null>(null);
  const [bridgeError, setBridgeError] = useState("");
  // Strictly partition local computer settings by the active OS client so each OS only sees its own controls.
  const hostPlatform = !isHostedWeb ? detectShortcutPlatform() : null;
  const isMacHost = hostPlatform === "macos";
  const isWindowsHost = hostPlatform === "windows";
  const isLinuxHost = hostPlatform === "linux";
  const [controlError, setControlError] = useState("");
  const [hostStatus, setHostStatus] = useState<DesktopHostBridgeStatusView | null>(null);
  const showMessages = isMacHost && !isEnterprise && hostStatus?.messagesSupported === true;
  const [permBusy, setPermBusy] = useState<string | null>(null);
  const [messagesPerms, setMessagesPerms] = useState<HostMessagesPermissionsView | null>(null);
  const [messagesSettings, setMessagesSettings] = useState<MachineMessagesSettingsView | null>(
    null,
  );
  const [messagesSettingsFailed, setMessagesSettingsFailed] = useState(false);
  const [messagesSaving, setMessagesSaving] = useState<string | null>(null);
  const [messagesError, setMessagesError] = useState<string | null>(null);
  const [messagesDialogOpen, setMessagesDialogOpen] = useState(false);
  const [recipientsOpen, setRecipientsOpen] = useState(false);

  const loadMessagesSettings = useCallback(
    (machineId: string | undefined) => {
      if (!machineId || !api?.getMachineMessagesSettings) return;
      void api
        .getMachineMessagesSettings(machineId)
        .then((val) => {
          setMessagesSettings(val);
          setMessagesSettingsFailed(false);
        })
        .catch(() => setMessagesSettingsFailed(true));
    },
    [api],
  );

  useEffect(() => {
    if (isHostedWeb || !hostBridge.isDesktop) return;
    let active = true;
    const update = (status: DesktopHostBridgeStatusView | null) => {
      if (!active || !status) return;
      setHostStatus(status);
      if (isMacHost && !isEnterprise && status.messagesPermissions) {
        setMessagesPerms(status.messagesPermissions);
      }
    };
    const refresh = () => {
      void hostBridge.getHostBridgeStatus?.().then(update).catch(() => {});
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        refresh();
      }
    };
    refresh();
    const unsub = hostBridge.subscribeHostBridgeStatus?.(update);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      active = false;
      unsub?.();
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [isHostedWeb, isMacHost, isEnterprise]);

  useEffect(() => {
    if (isHostedWeb || isEnterprise || !hostStatus?.machineId || !api?.listMachines) {
      setBridgeEnabledOverride(null);
      return;
    }
    let active = true;
    void api
      .listMachines()
      .then((machines) => {
        if (!active) return;
        const match = machines.find((m) => m.machineId === hostStatus.machineId);
        if (match) {
          setBridgeEnabledOverride(match.enabled);
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, isHostedWeb, isEnterprise, hostStatus?.machineId]);

  useEffect(() => {
    if (!showMessages) return;
    loadMessagesSettings(hostStatus.machineId);
    let active = true;
    const refreshPerms = () => {
      void hostBridge
        .getHostMessagesPermissions?.()
        .then((p) => {
          if (active && p) setMessagesPerms(p);
        })
        .catch(() => {});
    };
    refreshPerms();
    window.addEventListener("focus", refreshPerms);
    return () => {
      active = false;
      window.removeEventListener("focus", refreshPerms);
    };
  }, [showMessages, hostStatus?.machineId, loadMessagesSettings]);

  const [envList, setEnvList] = useState<ExecutionEnvironmentView[]>([]);
  const [telemetryById, setTelemetryById] = useState<Record<string, CloudComputerTelemetryItem>>(
    {},
  );
  const [probeResults, setProbeResults] = useState<
    Record<string, ExecutionEnvironmentTestResult>
  >({});
  const [probingId, setProbingId] = useState<string | null>(null);
  const [removingId, setRemovingId] = useState<string | null>(null);
  const [confirmRemoveEnv, setConfirmRemoveEnv] = useState<ExecutionEnvironmentView | null>(null);
  const [conflictPrompt, setConflictPrompt] = useState<DeletionConflictInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [bannerNotice, setBannerNotice] = useState<string | null>(null);

  // Create / edit environment dialog state
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [nameDraft, setNameDraft] = useState("");
  const [endpointDraft, setEndpointDraft] = useState("");
  const [tokenDraft, setTokenDraft] = useState("");
  const [profileDraft, setProfileDraft] = useState<"shared" | "isolated">("shared");
  const [isDefaultDraft, setIsDefaultDraft] = useState(false);
  const [notesDraft, setNotesDraft] = useState("");
  const [viewerPortBaseDraft, setViewerPortBaseDraft] = useState("");
  const [formError, setFormError] = useState("");
  const [savingForm, setSavingForm] = useState(false);

  // Inspected environment for advanced dialog
  const [inspectedEnvId, setInspectedEnvId] = useState<string | null>(null);

  const fetchEnvironments = useCallback(async () => {
    if (!api?.listExecutionEnvironments) return;
    setLoading(true);
    setBannerError(null);
    try {
      const [listRes, metricsRes] = await Promise.all([
        api.listExecutionEnvironments(),
        api.getExecutionEnvironmentsTelemetry?.().catch(() => ({ items: [] })) ??
          Promise.resolve({ items: [] }),
      ]);
      setEnvList(listRes.computers);
      const indexed: Record<string, CloudComputerTelemetryItem> = {};
      for (const metric of metricsRes.items) {
        indexed[metric.computerId] = metric;
      }
      setTelemetryById(indexed);
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void fetchEnvironments();
  }, [fetchEnvironments]);

  // Periodically poll telemetry while the tab is visible.
  useEffect(() => {
    if (!api?.getExecutionEnvironmentsTelemetry || envList.length === 0) return;
    let active = true;
    let inFlight = false;

    const pollOnce = async () => {
      if (inFlight || document.visibilityState === "hidden") return;
      inFlight = true;
      try {
        const res = await api.getExecutionEnvironmentsTelemetry?.();
        if (active && res) {
          const indexed: Record<string, CloudComputerTelemetryItem> = {};
          for (const item of res.items) {
            indexed[item.computerId] = item;
          }
          setTelemetryById(indexed);
        }
      } catch {
        // Retain prior snapshot if polling fails transiently.
      } finally {
        inFlight = false;
      }
    };

    const intervalId = window.setInterval(() => void pollOnce(), TELEMETRY_INTERVAL_MS);
    return () => {
      active = false;
      window.clearInterval(intervalId);
    };
  }, [api, envList.length]);

  const openCreateModal = () => {
    setEditingId(null);
    setNameDraft("");
    setEndpointDraft("");
    setTokenDraft("");
    setProfileDraft("shared");
    setIsDefaultDraft(envList.length === 0);
    setNotesDraft("");
    setViewerPortBaseDraft("");
    setFormError("");
    setBannerError(null);
    setBannerNotice(null);
    setFormOpen(true);
  };

  const openEditModal = (env: ExecutionEnvironmentView) => {
    setEditingId(env.id);
    setNameDraft(env.name);
    setEndpointDraft(env.endpointUrl ?? "");
    setTokenDraft("");
    setProfileDraft(env.browserProfileMode);
    setIsDefaultDraft(env.isDefault);
    setNotesDraft(env.notes ?? "");
    const existingPort =
      env.viewerPortBase ??
      (typeof env.capabilities?.viewerPortBase === "number" ? env.capabilities.viewerPortBase : null);
    setViewerPortBaseDraft(existingPort ? String(existingPort) : "");
    setFormError("");
    setBannerError(null);
    setBannerNotice(null);
    setFormOpen(true);
  };

  const submitForm = async (ev: FormEvent) => {
    ev.preventDefault();
    if (!api || !nameDraft.trim() || !endpointDraft.trim()) return;
    const rawPort = viewerPortBaseDraft.trim();
    let parsedPort: number | null | undefined;
    if (rawPort) {
      const numeric = Number(rawPort);
      if (!Number.isInteger(numeric) || numeric < 1 || numeric > 65535) {
        setFormError("VNC port base must be an integer between 1 and 65535");
        return;
      }
      parsedPort = numeric;
    } else if (editingId) {
      parsedPort = null;
    }

    setSavingForm(true);
    setFormError("");
    try {
      if (editingId) {
        await api.updateExecutionEnvironment?.(editingId, {
          name: nameDraft.trim(),
          endpointUrl: endpointDraft.trim(),
          ...(tokenDraft.trim() ? { controlToken: tokenDraft.trim() } : {}),
          browserProfileMode: profileDraft,
          isDefault: isDefaultDraft,
          notes: notesDraft.trim() || null,
          viewerPortBase: parsedPort,
        });
        setBannerNotice(t("settingsCloudUpdatedNotice"));
      } else {
        await api.createExecutionEnvironment?.({
          name: nameDraft.trim(),
          endpointUrl: endpointDraft.trim(),
          controlToken: tokenDraft.trim() || undefined,
          browserProfileMode: profileDraft,
          isDefault: isDefaultDraft,
          notes: notesDraft.trim() || undefined,
          ...(parsedPort ? { viewerPortBase: parsedPort } : {}),
        });
        setBannerNotice(t("settingsCloudAddedNotice"));
      }
      setFormOpen(false);
      await fetchEnvironments();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingForm(false);
    }
  };

  const probeEnvironment = async (id: string) => {
    if (!api?.testExecutionEnvironment) return;
    setProbingId(id);
    setBannerError(null);
    try {
      const result = await api.testExecutionEnvironment(id);
      setProbeResults((prev) => ({ ...prev, [id]: result }));
      await fetchEnvironments();
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    } finally {
      setProbingId(null);
    }
  };

  const promoteDefault = async (id: string) => {
    if (!api?.updateExecutionEnvironment) return;
    setBannerError(null);
    setBannerNotice(null);
    try {
      await api.updateExecutionEnvironment(id, { isDefault: true });
      setBannerNotice(t("settingsCloudDefaultUpdatedNotice"));
      await fetchEnvironments();
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    }
  };

  const removeEnvironment = async (env: ExecutionEnvironmentView, reassignToDefault = false) => {
    if (!api?.deleteExecutionEnvironment) return;
    setRemovingId(env.id);
    setBannerError(null);
    setBannerNotice(null);
    try {
      await api.deleteExecutionEnvironment(env.id, { reassignToDefault });
      setConfirmRemoveEnv(null);
      setConflictPrompt(null);
      if (inspectedEnvId === env.id) {
        setInspectedEnvId(null);
      }
      setProbeResults((prev) => {
        if (!(env.id in prev)) return prev;
        const next = { ...prev };
        delete next[env.id];
        return next;
      });
      setBannerNotice(t("settingsCloudRemovedNotice"));
      await fetchEnvironments();
    } catch (err) {
      setConfirmRemoveEnv(null);
      if (
        err instanceof BotSeatApiError &&
        err.code === "computer_in_use" &&
        err.details &&
        typeof err.details === "object" &&
        Array.isArray((err.details as { boundBots?: unknown }).boundBots)
      ) {
        const details = err.details as {
          boundBots: Array<{ id: string; name: string }>;
          fallbackDefaultComputer?: { id: string; name: string } | null;
        };
        const fallbackDefaultName =
          details.fallbackDefaultComputer?.name ??
          (details.fallbackDefaultComputer === undefined
            ? (envList.find((item) => item.id !== env.id && item.isDefault)?.name ??
              envList.find((item) => item.id !== env.id)?.name ??
              null)
            : null);
        setConflictPrompt({
          envId: env.id,
          envName: env.name,
          attachedBots: details.boundBots,
          fallbackDefaultName,
        });
      } else {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setRemovingId(null);
    }
  };

  const inspectedEnv = envList.find((item) => item.id === inspectedEnvId) ?? null;

  const bridgeDisabled =
    bridgeEnabledOverride === false || Boolean(hostStatus?.error?.includes("machine_disabled"));
  const bridgeEnabled =
    bridgeEnabledOverride !== null
      ? bridgeEnabledOverride
      : !bridgeDisabled && Boolean(hostStatus?.connected || hostStatus?.configured);
  const bridgeOnline = Boolean(hostStatus?.connected) && !bridgeDisabled;
  const hostPlatformLabel = isMacHost
    ? "macOS"
    : isWindowsHost
      ? "Windows"
      : isLinuxHost
        ? hostStatus?.screenSupported === false
          ? "Linux"
          : "Linux · X11"
        : null;
  const screenDescForPlatform = isWindowsHost
    ? t("settingsYourComputerScreenDescWindows")
    : isLinuxHost
      ? t("settingsYourComputerScreenDescLinux")
      : t("settingsYourComputerScreenDesc");
  const screenUnsupportedCopy = isLinuxHost
    ? t("settingsYourComputerScreenUnsupportedLinux")
    : t("settingsYourComputerScreenUnsupported");

  return (
    <div data-testid="settings-computer-panel">
      <SettingsIntro>
        {isEnterprise
          ? t("settingsCloudIntroEnterprise")
          : isHostedWeb
            ? t("settingsCloudIntro")
            : t("settingsCloudIntroDesktop")}
      </SettingsIntro>

      {bannerError ? (
        <Banner tone="danger" className="mb-4 text-[12px]">
          {bannerError}
        </Banner>
      ) : null}

      {bannerNotice ? (
        <Banner tone="success" className="mb-4 text-[12px]">
          {bannerNotice}
        </Banner>
      ) : null}

      {conflictPrompt ? (
        <SettingsGroup className="mb-5 border-[color-mix(in_srgb,var(--status-warning-dot)_32%,var(--border-hairline))] bg-[var(--status-warning-bg)] p-4">
          <div className="text-[13px] font-medium text-[var(--text-primary)]">
            {t("settingsCloudDeleteConflictTitle")}
          </div>
          <p className="mt-1 text-[12px] text-[var(--text-secondary)]">
            {(conflictPrompt.fallbackDefaultName
              ? t("settingsCloudDeleteConflictDesc").replace(
                  "{target}",
                  conflictPrompt.fallbackDefaultName,
                )
              : t("settingsCloudDeleteConflictUnbindDesc")
            ).replace("{name}", conflictPrompt.envName)}
          </p>
          <ul className="mt-2 list-disc pl-5 text-[12px] text-[var(--text-primary)]">
            {conflictPrompt.attachedBots.map((bot) => (
              <li key={bot.id}>{bot.name}</li>
            ))}
          </ul>
          <div className="mt-3 flex items-center justify-end gap-2">
            <Button
              variant="secondary"
              size="xs"
              disabled={removingId === conflictPrompt.envId}
              onClick={() => setConflictPrompt(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="xs"
              loading={removingId === conflictPrompt.envId}
              onClick={() => {
                const match = envList.find((item) => item.id === conflictPrompt.envId);
                if (match) void removeEnvironment(match, true);
              }}
            >
              {conflictPrompt.fallbackDefaultName
                ? t("settingsCloudDeleteRebindBtn")
                : t("settingsCloudDeleteUnbindBtn")}
            </Button>
          </div>
        </SettingsGroup>
      ) : null}

      <SectionLabel
        action={
          <div className="flex items-center gap-2">
            <Button
              variant="ghost"
              size="xs"
              loading={loading}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void fetchEnvironments()}
            >
              {t("settingsRefreshBtn")}
            </Button>
            {!isEnterprise ? (
              <Button variant="primary" size="sm" onClick={openCreateModal}>
                {t("settingsCloudAddBtn")}
              </Button>
            ) : null}
          </div>
        }
      >
        {isEnterprise ? t("settingsCloudSectionListEnterprise") : t("settingsCloudSectionList")}
      </SectionLabel>

      {loading && envList.length === 0 ? (
        <SettingsGroup>
          <div className="py-5 text-center text-[12.5px] text-[var(--text-tertiary)]">
            {t("settingsCloudLoading")}
          </div>
        </SettingsGroup>
      ) : envList.length === 0 ? (
        <SettingsGroup>
          <div className="py-6 text-center text-[12.5px] text-[var(--text-tertiary)]">
            {isEnterprise ? t("settingsCloudEmptyEnterprise") : t("settingsCloudEmpty")}
          </div>
        </SettingsGroup>
      ) : (
        <div
          data-settings-anchor="browser-network"
          className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3"
        >
          {envList.map((env) => (
            <CloudComputerCard
              key={env.id}
              computer={env}
              telemetry={telemetryById[env.id] ?? null}
              enterprise={isEnterprise}
              testResult={probeResults[env.id]}
              testing={probingId === env.id}
              deleting={removingId === env.id}
              locale={locale}
              onOpenAdvanced={() => setInspectedEnvId(env.id)}
              onTest={() => void probeEnvironment(env.id)}
              onSetDefault={() => void promoteDefault(env.id)}
              onEdit={() => openEditModal(env)}
              onDelete={() => {
                setConflictPrompt(null);
                setConfirmRemoveEnv(env);
              }}
            />
          ))}
        </div>
      )}

      {isEnterprise ? (
        <SettingsGroup className="mt-4">
          <SettingsRow
            title={t("settingsCloudEnterpriseUpgradeTitle")}
            description={t("settingsCloudEnterpriseUpgradeDesc")}
            unimplemented
            unimplementedReasonKey="settingsUnimplementedBackendHint"
            locale={locale}
            control={
              <Button variant="secondary" size="xs" disabled>
                {t("settingsCheckBtn")}
              </Button>
            }
          />
        </SettingsGroup>
      ) : null}

      {!isHostedWeb ? (
        <>
          <SectionLabel>{t("settingsYourComputerBridgeSection")}</SectionLabel>
          <SettingsGroup testId="local-computer-bridge-section">
            {!isEnterprise ? (
              <SettingsRow
                title={
                  <span className="inline-flex flex-wrap items-center gap-2">
                    <span>{t("settingsYourComputerBridgeToggle")}</span>
                    <StatusLabel
                      tone={bridgeOnline ? "success" : bridgeDisabled ? "warning" : "neutral"}
                    >
                      {bridgeDisabled
                        ? t("settingsYourComputerBridgeDisabledBadge")
                        : bridgeOnline
                          ? t("settingsCloudOnline")
                          : t("settingsCloudOffline")}
                    </StatusLabel>
                    {hostPlatformLabel ? (
                      <span
                        data-testid="local-computer-platform-badge"
                        className="rounded-full bg-[var(--bg-surface-subtle)] px-2 py-0.5 text-[11px] font-normal text-[var(--text-secondary)]"
                      >
                        {hostPlatformLabel}
                      </span>
                    ) : null}
                  </span>
                }
                description={
                  bridgeError
                    ? bridgeError
                    : bridgeDisabled
                      ? t("settingsYourComputerBridgeDisabledDesc")
                      : bridgeOnline
                        ? t("settingsYourComputerBridgeOnlineDesc")
                        : t("settingsYourComputerBridgeOfflineDesc")
                }
                locale={locale}
                control={
                  <Switch
                    checked={bridgeEnabled}
                    disabled={
                      !hostStatus?.machineId || !api?.patchMachine || savingBridge
                    }
                    ariaLabel={t("settingsYourComputerBridgeToggle")}
                    onCheckedChange={async (nextEnabled) => {
                      if (!hostStatus?.machineId || !api?.patchMachine) return;
                      setSavingBridge(true);
                      setBridgeError("");
                      try {
                        const updated = await api.patchMachine(hostStatus.machineId, nextEnabled);
                        setBridgeEnabledOverride(updated.enabled);
                        const nextStatus = await hostBridge.getHostBridgeStatus?.().catch(() => null);
                        if (nextStatus) setHostStatus(nextStatus);
                      } catch (err) {
                        setBridgeError(err instanceof Error ? err.message : String(err));
                      } finally {
                        setSavingBridge(false);
                      }
                    }}
                  />
                }
              />
            ) : null}
            <SettingsRow
              stackControl
              anchor="computers"
              title={t("settingsYourComputerCurrentTitle")}
              description={
                hostStatus
                  ? `${
                      bridgeDisabled
                        ? t("settingsYourComputerBridgeDisabledBadge")
                        : bridgeOnline
                          ? t("settingsCloudOnline")
                          : t("settingsCloudOffline")
                    } · ${hostStatus.machineId}`
                  : t("settingsYourComputerCurrentDesc")
              }
              locale={locale}
              control={
                <div className="flex items-center gap-2">
                  <input
                    readOnly
                    aria-label={t("settingsYourComputerCurrentTitle")}
                    value={
                      hostStatus?.label ?? settings?.localComputer?.deviceName ?? "Local Computer"
                    }
                    className="bs-settings-input w-[200px]"
                  />
                </div>
              }
            />
          </SettingsGroup>

          {!isEnterprise ? (
            <>
              <SectionLabel>{t("settingsYourComputerScreenSection")}</SectionLabel>
              <SettingsGroup testId="local-computer-screen-section">
                <SettingsRow
                  title={t("settingsYourComputerScreenToggle")}
                  description={
                    hostStatus?.screenSupported === false
                      ? screenUnsupportedCopy
                      : bridgeDisabled
                        ? `${screenDescForPlatform} ${t("settingsYourComputerScreenDisabled")}`
                        : hostStatus && !hostStatus.connected
                          ? `${screenDescForPlatform} ${t("settingsYourComputerScreenOffline")}`
                          : screenDescForPlatform
                  }
                  locale={locale}
                  control={
                    <Switch
                      checked={
                        hostStatus?.screenSupported !== false &&
                        !bridgeDisabled &&
                        Boolean(hostStatus?.screenEnabled)
                      }
                      disabled={
                        !hostStatus ||
                        hostStatus.screenSupported === false ||
                        bridgeDisabled ||
                        !hostBridge.setHostScreenEnabled ||
                        savingScreen
                      }
                      ariaLabel={t("settingsYourComputerScreenToggle")}
                      onCheckedChange={async (value) => {
                        setSavingScreen(true);
                        setControlError("");
                        try {
                          const updated = await hostBridge.setHostScreenEnabled?.(value);
                          if (updated) setHostStatus(updated);
                        } catch (err) {
                          setControlError(err instanceof Error ? err.message : String(err));
                        } finally {
                          setSavingScreen(false);
                        }
                      }}
                    />
                  }
                />
                {isMacHost ? (
                  <SettingsRow
                    title={t("settingsYourComputerScreenPerms")}
                    description={
                      hostStatus ? (
                        <>
                          {t("settingsYourComputerPermScreenLabel")}
                          <PermissionState
                            granted={hostStatus.screenPermissions.screenRecording}
                            locale={locale}
                          />
                          {" · "}
                          {t("settingsYourComputerPermAxLabel")}
                          <PermissionState
                            granted={hostStatus.screenPermissions.accessibility}
                            locale={locale}
                          />
                        </>
                      ) : undefined
                    }
                    locale={locale}
                    control={
                      <div className="flex flex-wrap items-center gap-1.5">
                        <Button
                          variant="secondary"
                          size="xs"
                          loading={permBusy === "screenRecording"}
                          disabled={!hostBridge.isDesktop || permBusy !== null}
                          onClick={() => {
                            setPermBusy("screenRecording");
                            void hostBridge
                              .requestHostScreenPermission?.("screenRecording")
                              .then((status) => {
                                if (status) setHostStatus(status);
                              })
                              .finally(() => setPermBusy(null));
                          }}
                        >
                          {t("settingsYourComputerPermScreenButton")}
                        </Button>
                        <Button
                          variant="secondary"
                          size="xs"
                          loading={permBusy === "accessibility"}
                          disabled={!hostBridge.isDesktop || permBusy !== null}
                          onClick={() => {
                            setPermBusy("accessibility");
                            void hostBridge
                              .requestHostScreenPermission?.("accessibility")
                              .then((status) => {
                                if (status) setHostStatus(status);
                              })
                              .finally(() => setPermBusy(null));
                          }}
                        >
                          {t("settingsYourComputerPermAxButton")}
                        </Button>
                      </div>
                    }
                  />
                ) : null}
                {controlError && <p role="alert">{controlError}</p>}
              </SettingsGroup>

              <SectionLabel>{t("settingsYourComputerCapabilitiesSection")}</SectionLabel>
              <SettingsGroup testId="local-computer-capabilities-section">
                <SettingsRow
                  title={t("settingsYourComputerFilesToggle")}
                  description={t("settingsYourComputerFilesDesc")}
                  locale={locale}
                  control={
                    <Switch
                      checked={localControl.after != null}
                      disabled={!localControl.ready || !localControl.setEnabled || savingControl}
                      ariaLabel={t("settingsYourComputerFilesToggle")}
                      onCheckedChange={async (value) => {
                        setSavingControl(true);
                        setControlError("");
                        try {
                          await localControl.setEnabled?.(value);
                        } catch (err) {
                          setControlError(err instanceof Error ? err.message : String(err));
                        } finally {
                          setSavingControl(false);
                        }
                      }}
                    />
                  }
                />

                {/* macOS-only Messages & Contacts integration (`Spec 013.2`) */}
                {showMessages ? (
                  <>
                    <SettingsRow
                      title={t("settingsYourComputerMessagesToggle")}
                      description={
                        messagesError
                          ? messagesError
                          : t("settingsYourComputerMessagesDesc")
                      }
                      locale={locale}
                      control={
                        <Switch
                          checked={Boolean(hostStatus?.messagesEnabled)}
                          disabled={!hostBridge.isDesktop || messagesSaving !== null}
                          ariaLabel={t("settingsYourComputerMessagesToggle")}
                          onCheckedChange={async (enabled) => {
                            setMessagesSaving("enabled");
                            setMessagesError(null);
                            try {
                              const updated = await hostBridge.setHostMessagesEnabled?.(enabled);
                              if (updated) {
                                setHostStatus(updated);
                                if (updated.messagesPermissions) {
                                  setMessagesPerms(updated.messagesPermissions);
                                }
                              }
                              setMessagesSettings((cur) =>
                                cur
                                  ? {
                                      ...cur,
                                      messagesEnabled: enabled,
                                      sendWithoutAsking: false,
                                      allowedRecipients: [],
                                    }
                                  : cur,
                              );
                              if (enabled) {
                                const currentPerms = await hostBridge
                                  .getHostMessagesPermissions?.()
                                  .catch(() => null);
                                if (currentPerms) {
                                  setMessagesPerms(currentPerms);
                                  if (listMissingMessagesGrants(currentPerms, locale).length > 0) {
                                    setMessagesDialogOpen(true);
                                  }
                                }
                              }
                            } catch (err) {
                              setMessagesError((err as Error)?.message || String(err));
                            } finally {
                              setMessagesSaving(null);
                            }
                          }}
                        />
                      }
                    />
                    {hostStatus?.messagesEnabled ? (
                      <>
                        <SettingsRow
                          title={t("settingsYourComputerMessagesPerms")}
                          description={(() => {
                            if (!messagesPerms) {
                              return locale === "zh-CN" ? "正在检查权限…" : "Checking permissions…";
                            }
                            const missing = listMissingMessagesGrants(messagesPerms, locale);
                            if (missing.length > 0) {
                              return locale === "zh-CN"
                                ? `尚需授权：${missing.join("、")}`
                                : `Needs ${missing.join(", ")}`;
                            }
                            return locale === "zh-CN"
                              ? "完全磁盘访问、自动化和通讯录权限均已开启"
                              : "Full Disk Access, Automation, and Contacts are allowed";
                          })()}
                          locale={locale}
                          control={
                            <Button
                              variant="secondary"
                              size="xs"
                              disabled={!hostBridge.isDesktop}
                              onClick={() => setMessagesDialogOpen(true)}
                              data-testid="messages-perms-manage-btn"
                            >
                              {listMissingMessagesGrants(messagesPerms, locale).length > 0
                                ? locale === "zh-CN"
                                  ? "立即配置"
                                  : "Set up"
                                : t("settingsManageBtn")}
                            </Button>
                          }
                        />
                        <SettingsRow
                          title={t("settingsYourComputerMessagesAutoSend")}
                          description={
                            !messagesSettings
                              ? messagesSettingsFailed
                                ? locale === "zh-CN"
                                  ? "无法加载自动发送设置"
                                  : "Couldn't load send settings"
                                : locale === "zh-CN"
                                  ? "加载中…"
                                  : "Loading…"
                              : locale === "zh-CN"
                                ? "开启后将跳过所有短信/iMessage 发送审批卡片"
                                : "Bypass confirmation cards for all outbound texts sent through this Mac"
                          }
                          locale={locale}
                          control={
                            messagesSettingsFailed ? (
                              <Button
                                variant="ghost"
                                size="xs"
                                onClick={() => loadMessagesSettings(hostStatus?.machineId)}
                              >
                                {locale === "zh-CN" ? "重试" : "Retry"}
                              </Button>
                            ) : (
                              <Switch
                                checked={Boolean(messagesSettings?.sendWithoutAsking)}
                                disabled={
                                  !messagesSettings ||
                                  !hostStatus?.machineId ||
                                  messagesSaving !== null ||
                                  !api?.updateMachineMessagesSettings
                                }
                                ariaLabel={t("settingsYourComputerMessagesAutoSend")}
                                onCheckedChange={async (sendWithoutAsking) => {
                                  if (!hostStatus?.machineId || !api?.updateMachineMessagesSettings) {
                                    return;
                                  }
                                  setMessagesSaving("standing");
                                  setMessagesError(null);
                                  try {
                                    const next = await api.updateMachineMessagesSettings(
                                      hostStatus.machineId,
                                      { sendWithoutAsking },
                                    );
                                    setMessagesSettings(next);
                                  } catch (err) {
                                    setMessagesError((err as Error)?.message || String(err));
                                  } finally {
                                    setMessagesSaving(null);
                                  }
                                }}
                              />
                            )
                          }
                        />
                        {messagesSettings &&
                        !messagesSettings.sendWithoutAsking &&
                        messagesSettings.allowedRecipients.length > 0 ? (
                          <>
                            <SettingsRow
                              title={locale === "zh-CN" ? "免确认联系人" : "Allowed recipients"}
                              description={
                                locale === "zh-CN"
                                  ? "机器人给以下联系人发消息时无需再次确认"
                                  : "Deliver messages to these saved recipients immediately without confirmation"
                              }
                              locale={locale}
                              control={
                                <Button
                                  variant="secondary"
                                  size="xs"
                                  onClick={() => setRecipientsOpen((open) => !open)}
                                  data-testid="messages-allowed-recipients-toggle"
                                >
                                  <span>
                                    {locale === "zh-CN"
                                      ? `${messagesSettings.allowedRecipients.length} 位联系人`
                                      : messagesSettings.allowedRecipients.length === 1
                                        ? "1 person"
                                        : `${messagesSettings.allowedRecipients.length} people`}
                                  </span>
                                  <ChevronDown
                                    className={`size-3.5 ml-1 transition-transform ${
                                      recipientsOpen ? "rotate-180" : ""
                                    }`}
                                    strokeWidth={2}
                                  />
                                </Button>
                              }
                            />
                            {recipientsOpen ? (
                              <ul
                                className="px-4 pb-2 space-y-1.5"
                                data-testid="messages-allowed-recipients-list"
                              >
                                {messagesSettings.allowedRecipients.map((item) => (
                                  <li
                                    key={item.recipient}
                                    className="flex items-center justify-between gap-2 py-1 border-t border-[var(--border-hairline)] first:border-t-0"
                                  >
                                    <div className="min-w-0 flex-1">
                                      {item.recipientName ? (
                                        <div className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                                          {item.recipientName}
                                        </div>
                                      ) : null}
                                      <div
                                        className="truncate text-caption text-[var(--text-secondary)]"
                                        dir="ltr"
                                      >
                                        {item.recipient}
                                      </div>
                                    </div>
                                    <Button
                                      variant="ghost"
                                      size="xs"
                                      disabled={messagesSaving !== null}
                                      aria-label={
                                        locale === "zh-CN"
                                          ? `移除 ${item.recipientName ?? item.recipient}`
                                          : `Remove ${item.recipientName ?? item.recipient}`
                                      }
                                      onClick={async () => {
                                        if (
                                          !hostStatus?.machineId ||
                                          !api?.updateMachineMessagesSettings
                                        ) {
                                          return;
                                        }
                                        setMessagesSaving(item.recipient);
                                        try {
                                          const next = await api.updateMachineMessagesSettings(
                                            hostStatus.machineId,
                                            { removeRecipient: item.recipient },
                                          );
                                          setMessagesSettings(next);
                                        } catch (err) {
                                          setMessagesError((err as Error)?.message || String(err));
                                        } finally {
                                          setMessagesSaving(null);
                                        }
                                      }}
                                    >
                                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                                    </Button>
                                  </li>
                                ))}
                              </ul>
                            ) : null}
                          </>
                        ) : null}
                      </>
                    ) : null}
                  </>
                ) : null}
              </SettingsGroup>
              {showMessages ? (
                <MessagesPermissionsDialog
                  open={messagesDialogOpen}
                  onOpenChange={setMessagesDialogOpen}
                  locale={locale}
                  initialPermissions={messagesPerms}
                  onPermissionsChange={setMessagesPerms}
                />
              ) : null}
            </>
          ) : null}
        </>
      ) : null}

      <Modal
        open={formOpen}
        onOpenChange={setFormOpen}
        title={editingId ? t("settingsCloudEditTitle") : t("settingsCloudAddTitle")}
        size="md"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setFormOpen(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={savingForm}
              disabled={!nameDraft.trim() || !endpointDraft.trim()}
              onClick={() => void submitForm({ preventDefault() {} } as FormEvent)}
            >
              {t("settingsSaveBtn")}
            </Button>
          </>
        }
      >
        <form onSubmit={(ev) => void submitForm(ev)} className="space-y-3">
          <Input
            label={t("settingsCloudNameLabel")}
            placeholder={t("settingsCloudNamePlaceholder")}
            value={nameDraft}
            onChange={(ev) => setNameDraft(ev.target.value)}
            required
          />
          <Input
            label={t("settingsCloudEndpointLabel")}
            placeholder="http://127.0.0.1:8790"
            value={endpointDraft}
            onChange={(ev) => setEndpointDraft(ev.target.value)}
            required
          />
          <Input
            label={editingId ? t("settingsCloudTokenEditLabel") : t("settingsCloudTokenLabel")}
            type="password"
            placeholder="••••••••"
            value={tokenDraft}
            onChange={(ev) => setTokenDraft(ev.target.value)}
          />
          <div className="space-y-1">
            <label className="bs-field-label">{t("settingsCloudBrowserProfileLabel")}</label>
            <Select
              aria-label={t("settingsCloudBrowserProfileLabel")}
              value={profileDraft}
              onValueChange={(next) => setProfileDraft(next as "shared" | "isolated")}
              className="w-full"
              options={[
                { value: "shared", label: t("settingsCloudProfileShared") },
                { value: "isolated", label: t("settingsCloudProfileIsolated") },
              ]}
            />
          </div>
          <Input
            label={t("settingsCloudViewerPortBaseLabel")}
            placeholder="6200"
            value={viewerPortBaseDraft}
            onChange={(ev) => setViewerPortBaseDraft(ev.target.value)}
          />
          <Input
            label={t("settingsCloudNotesLabel")}
            value={notesDraft}
            onChange={(ev) => setNotesDraft(ev.target.value)}
          />
          {formError ? (
            <p role="alert" className="text-[12px] text-[var(--status-danger-fg)]">
              {formError}
            </p>
          ) : null}
          <div className="flex items-center justify-between pt-1">
            <span className="text-body-sm text-[var(--text-primary)]">
              {t("settingsCloudSetDefaultBtn")}
            </span>
            <Switch
              checked={isDefaultDraft}
              ariaLabel={t("settingsCloudSetDefaultBtn")}
              onCheckedChange={setIsDefaultDraft}
            />
          </div>
        </form>
      </Modal>

      <Modal
        open={confirmRemoveEnv !== null}
        onOpenChange={(isOpen) => {
          if (!isOpen && removingId === null) setConfirmRemoveEnv(null);
        }}
        title={t("settingsCloudRemoveConfirmTitle")}
        size="sm"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={removingId !== null}
              onClick={() => setConfirmRemoveEnv(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={confirmRemoveEnv !== null && removingId === confirmRemoveEnv.id}
              onClick={() => {
                if (confirmRemoveEnv) void removeEnvironment(confirmRemoveEnv, false);
              }}
            >
              {t("settingsRemoveBtn")}
            </Button>
          </>
        }
      >
        <p className="text-[13px] leading-5 text-[var(--text-secondary)]">
          {confirmRemoveEnv
            ? (confirmRemoveEnv.isDefault && envList.length > 1
                ? t("settingsCloudRemoveDefaultConfirmDesc")
                : t("settingsCloudRemoveConfirmDesc")
              ).replace("{name}", confirmRemoveEnv.name)
            : null}
        </p>
      </Modal>

      <EnvironmentAdvancedModal
        api={api}
        locale={locale}
        computer={inspectedEnv}
        telemetry={inspectedEnv ? (telemetryById[inspectedEnv.id] ?? null) : null}
        enterprise={isEnterprise}
        isHostedWeb={isHostedWeb}
        onRefreshTelemetry={() => void fetchEnvironments()}
        onClose={() => setInspectedEnvId(null)}
      />
    </div>
  );
}
