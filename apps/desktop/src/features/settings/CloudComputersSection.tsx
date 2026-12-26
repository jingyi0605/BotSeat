import { LocalControl } from "../chat/DesktopJobCard";
import { useCallback, useContext, useEffect, useState, type FormEvent } from "react";
import { ChevronDown, MoreHorizontal, RefreshCw, SlidersHorizontal, Trash2 } from "lucide-react";
import {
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
import { translate, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import {
  hostBridge,
  type DesktopHostBridgeStatusView,
  type HostMessagesPermissionsView,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  CloudComputerTelemetryItem,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  MachineMessagesSettingsView,
  SettingsWorkspaceSnapshot,
} from "../../lib/types";
import { BrowserNetworkSection } from "./BrowserNetworkSection";
import { ComputerNetworkPolicyDialog } from "./ComputerNetworkPolicyDialog";
import {
  MessagesPermissionsDialog,
  listMissingMessagesGrants,
} from "./MessagesPermissionsDialog";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

type OsFamily = "debian" | "ubuntu" | "alpine" | "fedora" | "arch" | "macos" | "windows" | "linux";

interface OsPresentation {
  name: string;
  family: OsFamily;
  archLabel: string | null;
}

interface DeleteConflictState {
  computerId: string;
  computerName: string;
  boundBots: Array<{ id: string; name: string }>;
}

function normalizeArchLabel(arch: string | null | undefined): string | null {
  const raw = arch?.trim().toLowerCase();
  if (!raw) return null;
  if (raw === "x64" || raw === "amd64") return "x86_64";
  if (raw === "arm64" || raw === "aarch64") return "ARM64";
  return raw;
}

function inferOsFamily(raw: string): OsFamily {
  const lower = raw.toLowerCase();
  if (lower.includes("ubuntu")) return "ubuntu";
  if (lower.includes("debian")) return "debian";
  if (lower.includes("alpine")) return "alpine";
  if (lower.includes("fedora") || lower.includes("centos") || lower.includes("rhel")) {
    return "fedora";
  }
  if (lower.includes("arch")) return "arch";
  if (lower.includes("mac") || lower.includes("darwin")) return "macos";
  if (lower.includes("win")) return "windows";
  return "linux";
}

function resolveOsPresentation(
  computer: ExecutionEnvironmentView,
  telemetry: CloudComputerTelemetryItem | null,
): OsPresentation {
  if (telemetry?.os?.name) {
    const family = telemetry.os.family
      ? inferOsFamily(telemetry.os.family)
      : inferOsFamily(telemetry.os.name);
    return {
      name: telemetry.os.name,
      family,
      archLabel: normalizeArchLabel(telemetry.os.arch),
    };
  }
  const caps = computer.capabilities ?? {};
  const rawOs =
    typeof caps.osName === "string" && caps.osName.trim()
      ? caps.osName.trim()
      : typeof caps.os === "string" && caps.os.trim()
        ? caps.os.trim()
        : null;
  const rawArch = typeof caps.arch === "string" ? caps.arch : null;
  if (rawOs) {
    return {
      name: rawOs,
      family: inferOsFamily(rawOs),
      archLabel: normalizeArchLabel(rawArch),
    };
  }
  const hasDesktop = caps.graphical === true || caps.fileManager === "thunar";
  return {
    name: hasDesktop ? "Linux Desktop" : "Linux",
    family: "linux",
    archLabel: normalizeArchLabel(rawArch),
  };
}

function statusDotClass(status: string, lifecycleState: string): string {
  if (lifecycleState === "ready" && status === "ready") return "bg-emerald-400";
  if (lifecycleState === "provisioning" || status === "starting" || lifecycleState === "draining") {
    return "bg-amber-400";
  }
  return "bg-red-400";
}

function statusLabel(
  status: string,
  lifecycleState: string,
  t: (key: AppMessageKey) => string,
): string {
  if (lifecycleState === "ready" && status === "ready") return t("settingsCloudOnline");
  if (lifecycleState === "provisioning" || status === "starting") {
    return t("settingsCloudProvisioning");
  }
  if (lifecycleState === "draining") return t("settingsCloudDraining");
  if (lifecycleState === "frozen") return t("settingsCloudFrozen");
  if (lifecycleState === "degraded" || status === "degraded") return t("settingsCloudDegraded");
  return t("settingsCloudOffline");
}

function screenThemeByOs(family: OsFamily): string {
  switch (family) {
    case "ubuntu":
      return "from-[#2d142c] via-[#1f1629] to-[#12111d]";
    case "debian":
      return "from-[#1e1526] via-[#151a2c] to-[#0f1320]";
    case "macos":
      return "from-[#132238] via-[#17263f] to-[#0e1525]";
    case "windows":
      return "from-[#0e2340] via-[#122a4d] to-[#0c192d]";
    case "fedora":
      return "from-[#10243d] via-[#162a47] to-[#0e1726]";
    default:
      return "from-[#131d2d] via-[#162033] to-[#0d121d]";
  }
}

function formatCompactBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0G";
  const gib = bytes / 1024 ** 3;
  if (gib >= 100) return `${Math.round(gib)}G`;
  if (gib >= 1) return `${gib.toFixed(1).replace(/\.0$/, "")}G`;
  const mib = Math.max(1, Math.round(bytes / 1024 ** 2));
  return `${mib}M`;
}

function formatUsedOverTotal(
  used: number | null | undefined,
  total: number | null | undefined,
): string | null {
  if (
    used == null ||
    total == null ||
    !Number.isFinite(used) ||
    !Number.isFinite(total) ||
    total <= 0
  ) {
    return null;
  }
  return `${formatCompactBytes(used)}/${formatCompactBytes(total)}`;
}

function OsEmblem({ family }: { family: OsFamily }) {
  if (family === "windows") {
    return (
      <svg aria-hidden="true" className="size-3.5 text-sky-300" viewBox="0 0 24 24" fill="currentColor">
        <path d="M3 5.5 11 4.4v7.1H3V5.5Zm9.5-1.3L21 3v8.5h-8.5V4.2ZM3 12.8h8v7.1l-8-1.1v-6Zm9.5 0H21V21l-8.5-1.2v-7Z" />
      </svg>
    );
  }
  if (family === "ubuntu") {
    return (
      <svg
        aria-hidden="true"
        className="size-3.5 text-orange-300"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
      >
        <circle cx="12" cy="12" r="6.5" />
        <circle cx="12" cy="4.2" r="1.7" fill="currentColor" stroke="none" />
        <circle cx="5.2" cy="15.8" r="1.7" fill="currentColor" stroke="none" />
        <circle cx="18.8" cy="15.8" r="1.7" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  if (family === "debian") {
    return (
      <svg
        aria-hidden="true"
        className="size-3.5 text-rose-300"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
      >
        <path d="M12.5 19.5c-4.5 0-8-3.4-8-7.8 0-4.1 3.3-7.2 7.5-7.2 3.8 0 6.8 2.8 6.8 6.3 0 2.9-2.2 5-5 5-2.3 0-4-1.6-4-3.7 0-1.7 1.3-3 3-3 1.3 0 2.3.9 2.3 2.1" />
      </svg>
    );
  }
  if (family === "macos") {
    return (
      <svg
        aria-hidden="true"
        className="size-3.5 text-sky-200"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <rect x="3.5" y="4.5" width="17" height="15" rx="3" />
        <path d="M8.5 10.5h.01M15.5 10.5h.01M8.5 14.5c1 1.2 2.2 1.8 3.5 1.8s2.5-.6 3.5-1.8" />
      </svg>
    );
  }
  return (
    <svg
      aria-hidden="true"
      className="size-3.5 text-emerald-300"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <rect x="3.5" y="4.5" width="17" height="15" rx="2.5" />
      <path d="m7.5 10 2.5 2-2.5 2" />
      <path d="M12.5 14h4" />
    </svg>
  );
}

function ResourceMeter({
  label,
  percent,
  detail,
}: {
  label: string;
  percent: number | null | undefined;
  detail?: string | null;
}) {
  const clamped =
    percent == null || !Number.isFinite(percent)
      ? null
      : Math.round(Math.max(0, Math.min(100, percent)));

  const barTone =
    clamped === null
      ? "bg-[var(--border-strong)]/40"
      : clamped < 70
        ? "bg-emerald-500"
        : clamped < 90
          ? "bg-amber-500"
          : "bg-red-500";

  const textTone =
    clamped === null
      ? "text-[var(--text-tertiary)]"
      : clamped < 70
        ? "text-[var(--text-primary)]"
        : clamped < 90
          ? "text-amber-600 dark:text-amber-400"
          : "text-red-600 dark:text-red-400";

  return (
    <div className="min-w-0" title={detail ? `${label}: ${detail}` : undefined}>
      <div className="flex items-baseline justify-between gap-0.5 text-[10px]">
        <span className="truncate text-[var(--text-secondary)]">{label}</span>
        <span className={`shrink-0 font-medium tabular-nums ${textTone}`}>
          {clamped === null ? "—" : `${clamped}%`}
        </span>
      </div>
      <div className="mt-1 h-[3px] w-full overflow-hidden rounded-full bg-black/[0.08] dark:bg-white/[0.1]">
        <div
          className={`h-full rounded-full transition-[width] duration-300 ease-out ${barTone}`}
          style={{
            width: clamped === null ? "0%" : `${Math.max(clamped > 0 ? 6 : 0, clamped)}%`,
          }}
        />
      </div>
    </div>
  );
}

function CloudComputerMonitorCard({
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
  const os = resolveOsPresentation(computer, telemetry);
  const resources = telemetry?.resources ?? null;
  const hasTelemetry =
    resources !== null &&
    (resources.cpuPercent != null ||
      resources.memoryPercent != null ||
      resources.diskPercent != null);

  return (
    <article className="flex flex-col overflow-hidden rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] transition-colors hover:border-[var(--border-strong)]">
      {/* Dark Metallic Monitor Stage (migrated from OutcomeGo) */}
      <div className="flex flex-col items-center bg-gradient-to-b from-black/[0.03] to-black/[0.065] px-2.5 pb-2 pt-2.5 dark:from-white/[0.035] dark:to-white/[0.015]">
        <div className="w-full max-w-[178px] overflow-hidden rounded-[8px] border-[2px] border-[#262a33] bg-[#0e1117] shadow-[0_6px_14px_-5px_rgba(0,0,0,0.42)] dark:border-[#343946]">
          <div
            className={`relative flex aspect-[16/10] flex-col justify-between overflow-hidden bg-gradient-to-br p-1.5 text-white ${screenThemeByOs(
              os.family,
            )}`}
          >
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 bg-[radial-gradient(circle_at_22%_12%,rgba(255,255,255,0.14),transparent_55%)]"
            />
            {/* Top bar inside screen */}
            <div className="relative z-10 flex items-center justify-between gap-1">
              <span className="inline-flex items-center gap-1 rounded-full bg-black/40 px-1.5 py-px text-[9px] font-medium leading-tight text-white/90 ring-1 ring-white/10">
                <span
                  className={`size-1.5 shrink-0 rounded-full ${statusDotClass(
                    computer.status,
                    computer.lifecycleState,
                  )}`}
                />
                <span>{statusLabel(computer.status, computer.lifecycleState, t)}</span>
              </span>
              {computer.isDefault ? (
                <span className="rounded-full bg-white/15 px-1.5 py-px text-[9px] font-medium leading-tight text-white/95 ring-1 ring-white/15">
                  {t("settingsCloudDefaultBadge")}
                </span>
              ) : null}
            </div>

            {/* Center OS emblem & name */}
            <div className="relative z-10 my-auto flex flex-col items-center gap-1 px-1 text-center">
              <div className="grid size-6 place-items-center rounded-[7px] bg-white/[0.09] ring-1 ring-white/15">
                <OsEmblem family={os.family} />
              </div>
              <div
                className="w-full truncate text-[11px] font-semibold leading-tight tracking-tight text-white/95"
                title={os.name}
              >
                {os.name}
              </div>
            </div>

            {/* Mini taskbar pill */}
            <div className="relative z-10 flex items-center justify-center">
              <div className="inline-flex max-w-full items-center gap-1 rounded-full bg-black/35 px-2 py-px text-[9px] leading-tight text-white/75 ring-1 ring-white/10">
                <span className="truncate">
                  {t("settingsCloudBoundBots").replace("{count}", String(computer.boundBotCount))}
                </span>
                {os.archLabel ? (
                  <>
                    <span aria-hidden="true" className="text-white/35">
                      ·
                    </span>
                    <span className="shrink-0">{os.archLabel}</span>
                  </>
                ) : null}
              </div>
            </div>
          </div>
        </div>
        {/* Monitor Neck & Base Stand */}
        <div
          aria-hidden="true"
          className="h-2 w-6 bg-gradient-to-b from-[#343944] to-[#9aa1ae] dark:from-[#3d424e] dark:to-[#272b34]"
        />
        <div
          aria-hidden="true"
          className="h-[4px] w-14 rounded-full bg-gradient-to-r from-[#b4bac6] via-[#e4e8ef] to-[#b4bac6] dark:from-[#282d37] dark:via-[#4d5566] dark:to-[#282d37]"
        />
      </div>

      {/* Computer Identity & Actions */}
      <div className="flex flex-1 flex-col gap-1.5 px-2.5 py-2.5">
        <div className="min-w-0">
          <div
            className="truncate text-[12.5px] font-semibold leading-tight text-[var(--text-primary)]"
            title={computer.name}
          >
            {computer.name}
          </div>
          {!enterprise && computer.endpointUrl ? (
            <div
              className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-secondary)]"
              title={computer.endpointUrl}
            >
              {computer.endpointUrl}
            </div>
          ) : null}
          {computer.notes ? (
            <div
              className="mt-0.5 truncate text-[10px] text-[var(--text-tertiary)]"
              title={computer.notes}
            >
              {computer.notes}
            </div>
          ) : null}
        </div>

        {testResult ? (
          <div
            className={
              testResult.healthy
                ? "truncate text-[10.5px] text-emerald-700 dark:text-emerald-300"
                : "truncate text-[10.5px] text-red-600 dark:text-red-400"
            }
            title={testResult.healthy ? undefined : (testResult.error ?? undefined)}
          >
            {testResult.healthy
              ? t("settingsCloudConnectedMs").replace("{ms}", String(testResult.latencyMs))
              : testResult.error || t("settingsCloudConnFailed")}
          </div>
        ) : null}

        <div className="mt-auto flex items-center gap-1 pt-1">
          <button
            type="button"
            onClick={onOpenAdvanced}
            className="inline-flex h-7 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[7px] bg-black/[0.055] px-2 text-[11.5px] font-normal text-[var(--text-primary)] transition-colors hover:bg-black/[0.1] dark:bg-white/[0.08] dark:hover:bg-white/[0.14]"
          >
            <SlidersHorizontal className="size-3 shrink-0" strokeWidth={1.75} />
            <span className="truncate">{t("settingsCloudAdvancedBtn")}</span>
          </button>
          {!enterprise ? (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  aria-label={computer.name}
                  className="grid size-7 shrink-0 place-items-center rounded-[7px] bg-black/[0.055] text-[var(--text-secondary)] transition-colors hover:bg-black/[0.1] hover:text-[var(--text-primary)] dark:bg-white/[0.08] dark:hover:bg-white/[0.14]"
                >
                  <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem disabled={testing} onSelect={onTest}>
                  {testing ? t("settingsCloudTestingBtn") : t("settingsCloudTestConnBtn")}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={onEdit}>{t("settingsEditBtn")}</DropdownMenuItem>
                {!computer.isDefault ? (
                  <>
                    <DropdownMenuItem onSelect={onSetDefault}>
                      {t("settingsCloudSetDefaultBtn")}
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem danger disabled={deleting} onSelect={onDelete}>
                      {t("settingsDeleteBtn")}
                    </DropdownMenuItem>
                  </>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          ) : null}
        </div>
      </div>

      {/* Resource Usage Footer */}
      <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-2.5 py-2">
        <div className="flex items-center justify-between gap-1 text-[10px] text-[var(--text-tertiary)]">
          <span className="truncate">{t("settingsCloudResourceUsage")}</span>
          <span className="inline-flex shrink-0 items-center gap-1">
            <span
              className={`size-1.5 rounded-full ${
                hasTelemetry ? "bg-emerald-500" : "bg-[var(--text-tertiary)]/50"
              }`}
            />
            <span>{hasTelemetry ? t("settingsCloudLiveTag") : t("settingsUnavailable")}</span>
          </span>
        </div>
        <div className="mt-1.5 grid grid-cols-3 gap-1.5">
          <ResourceMeter label="CPU" percent={resources?.cpuPercent} />
          <ResourceMeter
            label={t("settingsCloudRamLabel")}
            percent={resources?.memoryPercent}
            detail={formatUsedOverTotal(resources?.memoryUsedBytes, resources?.memoryTotalBytes)}
          />
          <ResourceMeter
            label={t("settingsCloudDiskLabel")}
            percent={resources?.diskPercent}
            detail={formatUsedOverTotal(resources?.diskUsedBytes, resources?.diskTotalBytes)}
          />
        </div>
      </div>
    </article>
  );
}

function CloudComputerDisplaySection({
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
    let active = true;
    setSaved(false);
    setError(null);
    void api
      .getComputerDisplay(computerId)
      .then((cfg) => {
        if (active && cfg) {
          setWidth(cfg.width);
          setHeight(cfg.height);
        }
      })
      .catch((err) => {
        if (active) setError((err as Error)?.message || String(err));
      });
    return () => {
      active = false;
    };
  }, [api, computerId]);

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    if (!api?.saveComputerDisplay || busy) return;
    setBusy(true);
    setError(null);
    void api
      .saveComputerDisplay({ width, height, computerId })
      .then((next) => {
        setWidth(next.width);
        setHeight(next.height);
        setSaved(true);
      })
      .catch((err) => {
        setError((err as Error)?.message || String(err));
      })
      .finally(() => setBusy(false));
  };

  return (
    <section aria-label={t("settingsCloudBoxDisplaySection")} className="mt-6">
      <SectionLabel>{t("settingsCloudBoxDisplaySection")}</SectionLabel>
      <SettingsGroup>
        <form className="py-3" onSubmit={handleSubmit}>
          <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--text-primary)]">
            <span className="mr-auto">{t("settingsCloudBoxDisplayTitle")}</span>
            <input
              aria-label="Box display width"
              className="bs-settings-input w-20 text-center tabular-nums"
              type="number"
              min={640}
              max={7680}
              required
              value={width}
              onChange={(e) => {
                setSaved(false);
                setWidth(Number(e.target.value));
              }}
            />
            <span aria-hidden="true" className="text-[var(--text-secondary)]">
              ×
            </span>
            <input
              aria-label="Box display height"
              className="bs-settings-input w-20 text-center tabular-nums"
              type="number"
              min={480}
              max={4320}
              required
              value={height}
              onChange={(e) => {
                setSaved(false);
                setHeight(Number(e.target.value));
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

function CloudComputerAdvancedDialog({
  api,
  locale,
  computer,
  telemetry,
  enterprise,
  isHostedWeb,
  onClose,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  computer: ExecutionEnvironmentView | null;
  telemetry: CloudComputerTelemetryItem | null;
  enterprise: boolean;
  isHostedWeb: boolean;
  onClose: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [policyOpen, setPolicyOpen] = useState(false);

  useEffect(() => {
    setPolicyOpen(false);
  }, [computer?.id]);

  if (!computer) return null;

  const os = resolveOsPresentation(computer, telemetry);
  const subtitleParts = [
    os.name,
    !enterprise && computer.endpointUrl ? computer.endpointUrl : null,
    computer.browserProfileMode === "isolated"
      ? t("settingsCloudProfileIsolated")
      : t("settingsCloudProfileShared"),
  ].filter(Boolean);

  return (
    <>
      <Modal
        open={Boolean(computer)}
        onOpenChange={(open) => {
          if (!open) onClose();
        }}
        title={`${computer.name} · ${t("settingsCloudAdvTitle")}`}
        description={subtitleParts.join(" · ")}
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
                    onClick={() => setPolicyOpen(true)}
                    className="grid size-8 place-items-center rounded-[8px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] transition-colors hover:border-[var(--accent)]/50 hover:bg-[var(--accent)]/10"
                  >
                    <SlidersHorizontal className="size-3.5" strokeWidth={1.75} />
                  </button>
                }
              />
            </SettingsGroup>
          </section>

          <CloudComputerDisplaySection api={api} locale={locale} computerId={computer.id} />
        </div>
      </Modal>

      <ComputerNetworkPolicyDialog
        api={api}
        locale={locale}
        open={policyOpen}
        onOpenChange={setPolicyOpen}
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

export function CloudComputersSection({
  api,
  locale,
  isEnterprise,
  isHostedWeb,
  settings,
}: CloudComputersSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const control = useContext(LocalControl);
  const [savingControl, setSavingControl] = useState(false);
  const [controlError, setControlError] = useState("");
  const [hostStatus, setHostStatus] = useState<DesktopHostBridgeStatusView | null>(null);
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
      if (isEnterprise || !machineId || !api?.getMachineMessagesSettings) return;
      void api
        .getMachineMessagesSettings(machineId)
        .then((val) => {
          setMessagesSettings(val);
          setMessagesSettingsFailed(false);
        })
        .catch(() => setMessagesSettingsFailed(true));
    },
    [api, isEnterprise],
  );

  useEffect(() => {
    if (isHostedWeb || !hostBridge.isDesktop) return;
    let active = true;
    const refreshPerms = () => {
      if (isEnterprise) return;
      void hostBridge
        .getHostMessagesPermissions?.()
        .then((p) => {
          if (active && p) setMessagesPerms(p);
        })
        .catch(() => {});
    };
    void hostBridge
      .getHostBridgeStatus?.()
      .then((st) => {
        if (active && st) {
          setHostStatus(st);
          if (!isEnterprise) {
            if (st.messagesPermissions) setMessagesPerms(st.messagesPermissions);
            if (st.machineId) loadMessagesSettings(st.machineId);
          }
        }
      })
      .catch(() => {});
    refreshPerms();
    window.addEventListener("focus", refreshPerms);
    const unsub = hostBridge.subscribeHostBridgeStatus?.((st) => {
      if (active) {
        setHostStatus(st);
        if (!isEnterprise && st.messagesPermissions) setMessagesPerms(st.messagesPermissions);
      }
    });
    return () => {
      active = false;
      window.removeEventListener("focus", refreshPerms);
      unsub?.();
    };
  }, [isHostedWeb, isEnterprise, loadMessagesSettings]);
  const [computers, setComputers] = useState<ExecutionEnvironmentView[]>([]);
  const [telemetry, setTelemetry] = useState<Record<string, CloudComputerTelemetryItem>>({});
  const [testResults, setTestResults] = useState<Record<string, ExecutionEnvironmentTestResult>>(
    {},
  );
  const [testingId, setTestingId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [deleteConflict, setDeleteConflict] = useState<DeleteConflictState | null>(null);
  const [loading, setLoading] = useState(false);
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [bannerNotice, setBannerNotice] = useState<string | null>(null);

  // Add / Edit Computer Modal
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

  // Advanced Settings Modal
  const [advancedComputerId, setAdvancedComputerId] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    if (!api?.listExecutionEnvironments) return;
    setLoading(true);
    setBannerError(null);
    try {
      const [envRes, telRes] = await Promise.all([
        api.listExecutionEnvironments(),
        api.getExecutionEnvironmentsTelemetry?.().catch(() => ({ items: [] })) ??
          Promise.resolve({ items: [] }),
      ]);
      setComputers(envRes.computers);
      const map: Record<string, CloudComputerTelemetryItem> = {};
      for (const item of telRes.items) {
        map[item.computerId] = item;
      }
      setTelemetry(map);
    } catch (err) {
      setBannerError((err as Error)?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  // 5-second live telemetry polling while page is visible (matching OutcomeGo)
  useEffect(() => {
    if (!api?.getExecutionEnvironmentsTelemetry || computers.length === 0) return;
    let disposed = false;
    let pending = false;

    const refreshTelemetry = async () => {
      if (pending || document.visibilityState === "hidden") return;
      pending = true;
      try {
        const res = await api.getExecutionEnvironmentsTelemetry?.();
        if (!disposed && res) {
          const map: Record<string, CloudComputerTelemetryItem> = {};
          for (const item of res.items) {
            map[item.computerId] = item;
          }
          setTelemetry(map);
        }
      } catch {
        // Keep last good telemetry or show unavailable without fabricating host metrics.
      } finally {
        pending = false;
      }
    };

    const timer = window.setInterval(() => void refreshTelemetry(), 5_000);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [api, computers.length]);

  const openAddForm = () => {
    setEditingId(null);
    setNameDraft("");
    setEndpointDraft("");
    setTokenDraft("");
    setProfileDraft("shared");
    setIsDefaultDraft(computers.length === 0);
    setNotesDraft("");
    setViewerPortBaseDraft("");
    setFormError("");
    setBannerError(null);
    setBannerNotice(null);
    setFormOpen(true);
  };

  const openEditForm = (comp: ExecutionEnvironmentView) => {
    setEditingId(comp.id);
    setNameDraft(comp.name);
    setEndpointDraft(comp.endpointUrl ?? "");
    setTokenDraft("");
    setProfileDraft(comp.browserProfileMode);
    setIsDefaultDraft(comp.isDefault);
    setNotesDraft(comp.notes ?? "");
    const rawPort =
      comp.viewerPortBase ??
      (typeof comp.capabilities?.viewerPortBase === "number"
        ? comp.capabilities.viewerPortBase
        : null);
    setViewerPortBaseDraft(rawPort ? String(rawPort) : "");
    setFormError("");
    setBannerError(null);
    setBannerNotice(null);
    setFormOpen(true);
  };

  const handleSaveForm = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !nameDraft.trim() || !endpointDraft.trim()) return;
    const trimmedPort = viewerPortBaseDraft.trim();
    let parsedPortBase: number | null | undefined;
    if (trimmedPort) {
      const n = Number(trimmedPort);
      if (!Number.isInteger(n) || n < 1 || n > 65535) {
        setFormError("VNC port base must be an integer between 1 and 65535");
        return;
      }
      parsedPortBase = n;
    } else if (editingId) {
      parsedPortBase = null;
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
          viewerPortBase: parsedPortBase,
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
          ...(parsedPortBase ? { viewerPortBase: parsedPortBase } : {}),
        });
        setBannerNotice(t("settingsCloudAddedNotice"));
      }
      setFormOpen(false);
      await loadAll();
    } catch (err) {
      setFormError((err as Error)?.message || String(err));
    } finally {
      setSavingForm(false);
    }
  };

  const handleTest = async (computerId: string) => {
    if (!api?.testExecutionEnvironment) return;
    setTestingId(computerId);
    setBannerError(null);
    try {
      const res = await api.testExecutionEnvironment(computerId);
      setTestResults((prev) => ({ ...prev, [computerId]: res }));
      await loadAll();
    } catch (err) {
      setBannerError((err as Error)?.message || String(err));
    } finally {
      setTestingId(null);
    }
  };

  const handleSetDefault = async (computerId: string) => {
    if (!api?.updateExecutionEnvironment) return;
    setBannerError(null);
    setBannerNotice(null);
    try {
      await api.updateExecutionEnvironment(computerId, { isDefault: true });
      setBannerNotice(t("settingsCloudDefaultUpdatedNotice"));
      await loadAll();
    } catch (err) {
      setBannerError((err as Error)?.message || String(err));
    }
  };

  const handleDelete = async (comp: ExecutionEnvironmentView, reassignToDefault = false) => {
    if (!api?.deleteExecutionEnvironment) return;
    setDeletingId(comp.id);
    setBannerError(null);
    setBannerNotice(null);
    try {
      await api.deleteExecutionEnvironment(comp.id, { reassignToDefault });
      setDeleteConflict(null);
      setBannerNotice(t("settingsCloudRemovedNotice"));
      await loadAll();
    } catch (err) {
      if (
        err instanceof BotSeatApiError &&
        err.code === "computer_in_use" &&
        err.details &&
        typeof err.details === "object" &&
        Array.isArray((err.details as { boundBots?: unknown }).boundBots)
      ) {
        const boundBots = (err.details as { boundBots: Array<{ id: string; name: string }> })
          .boundBots;
        setDeleteConflict({
          computerId: comp.id,
          computerName: comp.name,
          boundBots,
        });
      } else {
        setBannerError((err as Error)?.message || String(err));
      }
    } finally {
      setDeletingId(null);
    }
  };

  const advancedComputer = computers.find((c) => c.id === advancedComputerId) ?? null;

  return (
    <div data-testid="settings-computer-panel">
      <SettingsIntro>
        {isEnterprise ? t("settingsCloudIntroEnterprise") : t("settingsCloudIntro")}
      </SettingsIntro>

      {bannerError ? (
        <div
          role="alert"
          className="mb-4 rounded-[9px] border border-red-500/25 bg-red-500/10 px-3 py-2 text-[12px] text-red-700 dark:text-red-300"
        >
          {bannerError}
        </div>
      ) : null}

      {bannerNotice ? (
        <div className="mb-4 rounded-[9px] border border-emerald-500/25 bg-emerald-500/10 px-3 py-2 text-[12px] text-emerald-700 dark:text-emerald-300">
          {bannerNotice}
        </div>
      ) : null}

      {deleteConflict ? (
        <SettingsGroup className="mb-5 border-amber-500/40 bg-amber-500/10 p-4">
          <div className="text-[13px] font-medium text-[var(--text-primary)]">
            {t("settingsCloudDeleteConflictTitle")}
          </div>
          <p className="mt-1 text-[12px] text-[var(--text-secondary)]">
            {t("settingsCloudDeleteConflictDesc").replace("{name}", deleteConflict.computerName)}
          </p>
          <ul className="mt-2 list-disc pl-5 text-[12px] text-[var(--text-primary)]">
            {deleteConflict.boundBots.map((bot) => (
              <li key={bot.id}>{bot.name}</li>
            ))}
          </ul>
          <div className="mt-3 flex items-center justify-end gap-2">
            <Button variant="secondary" size="xs" onClick={() => setDeleteConflict(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="xs"
              loading={deletingId === deleteConflict.computerId}
              onClick={() => {
                const target = computers.find((c) => c.id === deleteConflict.computerId);
                if (target) void handleDelete(target, true);
              }}
            >
              {t("settingsCloudDeleteRebindBtn")}
            </Button>
          </div>
        </SettingsGroup>
      ) : null}

      {/* 1. Cloud Computers Monitor Grid */}
      <SectionLabel
        action={
          <div className="flex items-center gap-2">
            <Button
              variant="ghost"
              size="xs"
              loading={loading}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void loadAll()}
            >
              {t("settingsRefreshBtn")}
            </Button>
            {!isEnterprise ? (
              <button
                type="button"
                onClick={openAddForm}
                className="inline-flex h-8 items-center justify-center rounded-[8px] bg-[#141414] px-3.5 text-[12.5px] font-medium text-white transition-colors hover:bg-[#2a2a2a] dark:bg-white dark:text-[#111] dark:hover:bg-white/90"
              >
                {t("settingsCloudAddBtn")}
              </button>
            ) : null}
          </div>
        }
      >
        {isEnterprise ? t("settingsCloudSectionListEnterprise") : t("settingsCloudSectionList")}
      </SectionLabel>

      {loading && computers.length === 0 ? (
        <SettingsGroup>
          <div className="py-5 text-center text-[12.5px] text-[var(--text-tertiary)]">
            {t("settingsCloudLoading")}
          </div>
        </SettingsGroup>
      ) : computers.length === 0 ? (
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
          {computers.map((comp) => (
            <CloudComputerMonitorCard
              key={comp.id}
              computer={comp}
              telemetry={telemetry[comp.id] ?? null}
              enterprise={isEnterprise}
              testResult={testResults[comp.id]}
              testing={testingId === comp.id}
              deleting={deletingId === comp.id}
              locale={locale}
              onOpenAdvanced={() => setAdvancedComputerId(comp.id)}
              onTest={() => void handleTest(comp.id)}
              onSetDefault={() => void handleSetDefault(comp.id)}
              onEdit={() => openEditForm(comp)}
              onDelete={() => void handleDelete(comp, false)}
            />
          ))}
        </div>
      )}

      {/* Enterprise Image Self-Upgrades — Unimplemented */}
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

      {/* Local desktop settings */}
      {!isHostedWeb ? (
        <>
          <SectionLabel>{t("settingsYourComputerSection")}</SectionLabel>
          <SettingsGroup>
            <SettingsRow
              stackControl
              anchor="computers"
              title={t("settingsYourComputerCurrentTitle")}
              description={
                hostStatus
                  ? `${hostStatus.connected ? t("settingsCloudOnline") : t("settingsCloudOffline")} · ${hostStatus.machineId}`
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

          {/* macOS Messages & Contacts Integration (`Spec 013.2`, FP-093 / FP-094 — personal spaces only) */}
          {!isEnterprise ? (
            <>
              <SectionLabel>{t("settingsYourComputerMessagesSection")}</SectionLabel>
              <SettingsGroup>
            {hostStatus && hostStatus.messagesSupported === false ? (
              <SettingsRow
                title={t("settingsYourComputerMessagesToggle")}
                description={
                  locale === "zh-CN"
                    ? "当前操作系统不是 macOS，信息与通讯录桥接仅支持 macOS 电脑。"
                    : "Messages and Contacts bridge is only supported on macOS."
                }
                locale={locale}
                control={
                  <Switch
                    checked={false}
                    disabled
                    ariaLabel={t("settingsYourComputerMessagesToggle")}
                    onCheckedChange={() => {}}
                  />
                }
              />
            ) : (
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
                          <ul className="px-4 pb-2 space-y-1.5" data-testid="messages-allowed-recipients-list">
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
            )}
          </SettingsGroup>
          <MessagesPermissionsDialog
            open={messagesDialogOpen}
            onOpenChange={setMessagesDialogOpen}
            locale={locale}
            initialPermissions={messagesPerms}
            onPermissionsChange={setMessagesPerms}
          />
            </>
          ) : null}

          {!isEnterprise ? (
            <>
              <SectionLabel>{t("settingsYourComputerScreenSection")}</SectionLabel>
              <SettingsGroup>
                <SettingsRow
                  title={t("settingsYourComputerScreenToggle")}
                  description={t("settingsYourComputerScreenDesc")}
                  locale={locale}
                  control={
                    <Switch
                      checked={
                        hostStatus ? hostStatus.screenEnabled : control.after != null
                      }
                      disabled={(!hostStatus && (!control.ready || !control.setEnabled)) || savingControl}
                      ariaLabel={t("settingsYourComputerScreenToggle")}
                      onCheckedChange={async (value) => {
                        setSavingControl(true);
                        setControlError("");
                        try {
                          if (hostBridge.isDesktop && hostBridge.setHostScreenEnabled) {
                            const updated = await hostBridge.setHostScreenEnabled(value);
                            if (updated) setHostStatus(updated);
                          }
                          if (control.setEnabled) {
                            await control.setEnabled(value);
                          }
                        } catch (err) {
                          setControlError((err as Error)?.message || String(err));
                        } finally {
                          setSavingControl(false);
                        }
                      }}
                    />
                  }
                />
                {controlError && <p role="alert">{controlError}</p>}
                <SettingsRow
                  title={t("settingsYourComputerScreenPerms")}
                  description={
                    hostStatus
                      ? locale === "zh-CN"
                        ? `屏幕录制：${hostStatus.screenPermissions.screenRecording ? "已授权" : "未授权"} · 辅助功能：${hostStatus.screenPermissions.accessibility ? "已授权" : "未授权"}`
                        : `Screen Recording: ${hostStatus.screenPermissions.screenRecording ? "Granted" : "Not granted"} · Accessibility: ${hostStatus.screenPermissions.accessibility ? "Granted" : "Not granted"}`
                      : undefined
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
                            .then((st) => {
                              if (st) setHostStatus(st);
                            })
                            .finally(() => setPermBusy(null));
                        }}
                      >
                        {locale === "zh-CN" ? "屏幕录制权限" : "Screen Recording"}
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
                            .then((st) => {
                              if (st) setHostStatus(st);
                            })
                            .finally(() => setPermBusy(null));
                        }}
                      >
                        {locale === "zh-CN" ? "辅助功能权限" : "Accessibility"}
                      </Button>
                    </div>
                  }
                />
              </SettingsGroup>
            </>
          ) : null}
        </>
      ) : null}

      {/* Add / Edit Cloud Computer Modal */}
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
              onClick={() => void handleSaveForm({ preventDefault() {} } as FormEvent)}
            >
              {t("settingsSaveBtn")}
            </Button>
          </>
        }
      >
        <form onSubmit={(e) => void handleSaveForm(e)} className="space-y-3">
          <Input
            label={t("settingsCloudNameLabel")}
            placeholder={t("settingsCloudNamePlaceholder")}
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            required
          />
          <Input
            label={t("settingsCloudEndpointLabel")}
            placeholder="http://127.0.0.1:8790"
            value={endpointDraft}
            onChange={(e) => setEndpointDraft(e.target.value)}
            required
          />
          <Input
            label={editingId ? t("settingsCloudTokenEditLabel") : t("settingsCloudTokenLabel")}
            type="password"
            placeholder="••••••••"
            value={tokenDraft}
            onChange={(e) => setTokenDraft(e.target.value)}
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
            onChange={(e) => setViewerPortBaseDraft(e.target.value)}
          />
          <Input
            label={t("settingsCloudNotesLabel")}
            value={notesDraft}
            onChange={(e) => setNotesDraft(e.target.value)}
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

      {/* Cloud Computer Advanced Settings Modal (migrated from OutcomeGo) */}
      <CloudComputerAdvancedDialog
        api={api}
        locale={locale}
        computer={advancedComputer}
        telemetry={advancedComputer ? (telemetry[advancedComputer.id] ?? null) : null}
        enterprise={isEnterprise}
        isHostedWeb={isHostedWeb}
        onClose={() => setAdvancedComputerId(null)}
      />
    </div>
  );
}
