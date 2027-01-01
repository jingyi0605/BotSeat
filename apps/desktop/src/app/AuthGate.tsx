import { Suspense } from "react";
import { AlertTriangle, CheckCircle2, LogOut, RefreshCw, ServerOff, WifiOff } from "lucide-react";
import { Button } from "../components/ui/Button";
import { ChunkErrorBoundary, lazyWithRetry } from "../components/ui/ChunkErrorBoundary";
import { Spinner } from "../components/ui/Spinner";
import { translate } from "../i18n";
import { safeHttpUrl } from "../lib/enterprise-branding";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import { useAuth } from "../stores/auth";
import { SignInFlow } from "./SignInFlow";

const LazyOnboardingGate = lazyWithRetry(() =>
  import("../features/onboarding").then((m) => ({ default: m.OnboardingGate })),
);
const LazyWorkspaceShell = lazyWithRetry(() =>
  import("./WorkspaceShell").then((m) => ({ default: m.WorkspaceShell })),
);

export interface AuthGateProps {
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
}

function displayHost(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

export function AuthGate(props: AuthGateProps) {
  const {
    phase,
    probedConfig,
    probedServerUrl,
    pendingUser,
    provisionStatus,
    errorMessage,
    busy,
    isHostedWeb,
    retryRestore,
    refreshProvisionStatus,
    signOut,
    switchServer,
  } = useAuth();

  if (phase === "checking") {
    return (
      <div className="h-screen w-screen flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{translate(props.locale, "loading")}</span>
      </div>
    );
  }

  if (phase === "enterprise_instance_provisioning") {
    const enterpriseName = probedConfig?.space.enterpriseName;
    const accountLabel = pendingUser?.displayName || pendingUser?.username;
    const task = provisionStatus?.task ?? null;
    const isWaking =
      task?.taskType === "INSTANCE_WAKE" ||
      task?.kind === "INSTANCE_WAKE" ||
      task?.stage?.toUpperCase() === "WAKING";
    const isFailed = provisionStatus?.state === "FAILED" || task?.status === "FAILED";
    const percent = Math.max(
      0,
      Math.min(100, isFailed ? 100 : (task?.progressPercent ?? 15)),
    );
    const summaryText = isWaking
      ? (isFailed ? provisionStatus?.errorMessage || task?.errorMessage : null) ||
        translate(props.locale, "enterpriseWakeProgressFallback")
      : (isFailed ? provisionStatus?.errorMessage || task?.errorMessage : null) ||
        task?.progressSummary ||
        translate(props.locale, "enterpriseProvisioningDesc");
    const stepLogs = isWaking ? [] : (task?.logs ?? []).slice(-6);

    return (
      <main
        data-testid="enterprise-instance-provisioning-gate"
        aria-live="polite"
        className="h-screen w-screen flex items-center justify-center p-6 bg-[var(--bg-window)] text-[var(--text-primary)]"
      >
        <div
          className={`w-full ${isWaking ? "max-w-[440px]" : "max-w-[520px]"} rounded-[var(--radius-lg)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-sm space-y-4`}
        >
          <div className="flex items-center gap-2.5">
            {isFailed ? (
              <AlertTriangle
                className="w-5 h-5 shrink-0 text-[var(--status-danger-fg,var(--status-warning-fg))]"
                strokeWidth={1.75}
              />
            ) : (
              <Spinner size={18} />
            )}
            <h1 className="text-h2 text-[var(--text-primary)]">
              {translate(
                props.locale,
                isWaking
                  ? isFailed
                    ? "enterpriseWakeFailedTitle"
                    : "enterpriseWakeTitle"
                  : isFailed
                    ? "enterpriseProvisioningFailedTitle"
                    : "enterpriseProvisioningTitle",
              )}
            </h1>
          </div>

          <p className="text-body-sm text-[var(--text-secondary)]">
            {translate(
              props.locale,
              isWaking
                ? isFailed
                  ? "enterpriseWakeFailedDesc"
                  : "enterpriseWakeDesc"
                : isFailed
                  ? "enterpriseProvisioningFailedDesc"
                  : "enterpriseProvisioningDesc",
            )}
          </p>

          {!isWaking && (enterpriseName || accountLabel || probedServerUrl) && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3.5 py-2.5 space-y-1 text-caption">
              {enterpriseName && (
                <div className="flex items-center justify-between gap-3">
                  <span className="text-[var(--text-tertiary)]">
                    {translate(props.locale, "enterpriseInstanceUnassignedOrg")}
                  </span>
                  <span className="text-[var(--text-primary)] font-medium truncate">
                    {enterpriseName}
                  </span>
                </div>
              )}
              {accountLabel && (
                <div className="flex items-center justify-between gap-3">
                  <span className="text-[var(--text-tertiary)]">
                    {translate(props.locale, "enterpriseInstanceUnassignedAccount")}
                  </span>
                  <span className="text-[var(--text-primary)] font-mono truncate">
                    {accountLabel}
                  </span>
                </div>
              )}
              {task?.targetLabel && (
                <div className="flex items-center justify-between gap-3">
                  <span className="text-[var(--text-tertiary)]">
                    {translate(props.locale, "enterpriseProvisioningStageLabel")}
                  </span>
                  <span className="text-[var(--text-primary)] truncate">
                    {task.targetLabel}
                  </span>
                </div>
              )}
              {probedServerUrl && (
                <div className="text-[var(--text-tertiary)] font-mono truncate pt-0.5">
                  {displayHost(probedServerUrl)}
                </div>
              )}
            </div>
          )}

          {/* Live progress bar & current summary */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2 text-caption">
              <span
                className={
                  isFailed
                    ? "text-[var(--status-danger-fg,var(--status-warning-fg))] font-medium"
                    : "text-[var(--text-primary)] font-medium"
                }
              >
                {summaryText}
              </span>
              <span className="font-mono text-[var(--text-tertiary)] shrink-0">
                {percent}%
              </span>
            </div>
            <div className="h-2 w-full rounded-full bg-[var(--bg-subtle)] overflow-hidden">
              <div
                className="h-full rounded-full transition-all duration-500"
                style={{
                  width: `${percent}%`,
                  background: isFailed
                    ? "var(--status-danger-fg, #dc2626)"
                    : "var(--accent, #2563eb)",
                }}
              />
            </div>
          </div>

          {/* Live step logs (creation flow only) */}
          {stepLogs.length > 0 && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3.5 py-2.5 space-y-1.5">
              <div className="text-caption font-medium text-[var(--text-secondary)]">
                {translate(props.locale, "enterpriseProvisioningLogsTitle")}
              </div>
              <div className="max-h-36 overflow-y-auto space-y-1 text-caption">
                {stepLogs.map((entry, idx) => {
                  const isErr = entry.level?.toLowerCase() === "error";
                  const isLatest = idx === stepLogs.length - 1;
                  return (
                    <div
                      key={`${entry.at}-${idx}`}
                      className="flex items-start gap-2 leading-relaxed"
                    >
                      {isErr ? (
                        <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0 text-[var(--status-danger-fg,#dc2626)]" />
                      ) : (
                        <CheckCircle2
                          className={`w-3.5 h-3.5 mt-0.5 shrink-0 ${
                            isLatest
                              ? "text-[var(--accent,#2563eb)]"
                              : "text-[var(--text-tertiary)]"
                          }`}
                        />
                      )}
                      <span
                        className={
                          isErr
                            ? "text-[var(--status-danger-fg,#dc2626)]"
                            : isLatest
                              ? "text-[var(--text-primary)]"
                              : "text-[var(--text-secondary)]"
                        }
                      >
                        {entry.message}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void refreshProvisionStatus(isFailed)}
            >
              {translate(
                props.locale,
                isFailed
                  ? isWaking
                    ? "enterpriseWakeRetryBtn"
                    : "enterpriseProvisioningRetryBtn"
                  : "enterpriseProvisioningRefreshBtn",
              )}
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy}
              leftIcon={<LogOut strokeWidth={1.75} />}
              onClick={() => void signOut()}
            >
              {translate(props.locale, "signOut")}
            </Button>
            {!isHostedWeb && (
              <Button variant="secondary" size="sm" disabled={busy} onClick={switchServer}>
                {translate(props.locale, "useDifferentServer")}
              </Button>
            )}
          </div>
        </div>
      </main>
    );
  }

  if (phase === "enterprise_instance_unassigned") {
    const enterpriseName = probedConfig?.space.enterpriseName;
    const accountLabel = pendingUser?.displayName || pendingUser?.username;
    return (
      <main
        data-testid="enterprise-instance-unassigned-gate"
        aria-live="polite"
        className="h-screen w-screen flex items-center justify-center p-6 bg-[var(--bg-window)] text-[var(--text-primary)]"
      >
        <div className="w-full max-w-[460px] rounded-[var(--radius-lg)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-sm space-y-4">
          <div className="flex items-center gap-2.5">
            <ServerOff className="w-5 h-5 shrink-0 text-[var(--status-warning-fg)]" strokeWidth={1.75} />
            <h1 className="text-h2 text-[var(--text-primary)]">
              {translate(props.locale, "enterpriseInstanceUnassignedTitle")}
            </h1>
          </div>
          <p className="text-body-sm text-[var(--text-primary)]">
            {translate(props.locale, "enterpriseInstanceUnassignedDesc")}
          </p>
          <p className="text-caption text-[var(--text-secondary)]">
            {translate(props.locale, "enterpriseInstanceUnassignedHint")}
          </p>
          {probedConfig?.branding?.enabled &&
            (probedConfig.branding.workspace.supportContact ||
              safeHttpUrl(probedConfig.branding.workspace.helpCenterUrl)) && (
              <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3.5 py-2 text-caption text-[var(--text-secondary)] space-y-1">
                {probedConfig.branding.workspace.supportContact && (
                  <div>{probedConfig.branding.workspace.supportContact}</div>
                )}
                {safeHttpUrl(probedConfig.branding.workspace.helpCenterUrl) && (
                  <a
                    href={safeHttpUrl(probedConfig.branding.workspace.helpCenterUrl)!}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--accent-text)] hover:underline"
                  >
                    {props.locale === "zh-CN" ? "访问企业帮助中心" : "Enterprise Help Center"}
                  </a>
                )}
              </div>
            )}
          {(enterpriseName || accountLabel || probedServerUrl) && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-3.5 py-2.5 space-y-1 text-caption">
              {enterpriseName && (
                <div className="flex items-center justify-between gap-3">
                  <span className="text-[var(--text-tertiary)]">
                    {translate(props.locale, "enterpriseInstanceUnassignedOrg")}
                  </span>
                  <span className="text-[var(--text-primary)] font-medium truncate">
                    {enterpriseName}
                  </span>
                </div>
              )}
              {accountLabel && (
                <div className="flex items-center justify-between gap-3">
                  <span className="text-[var(--text-tertiary)]">
                    {translate(props.locale, "enterpriseInstanceUnassignedAccount")}
                  </span>
                  <span className="text-[var(--text-primary)] font-mono truncate">
                    {accountLabel}
                  </span>
                </div>
              )}
              {probedServerUrl && (
                <div className="text-[var(--text-tertiary)] font-mono truncate pt-0.5">
                  {displayHost(probedServerUrl)}
                </div>
              )}
            </div>
          )}
          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void retryRestore()}
            >
              {translate(props.locale, "enterpriseCheckAgainBtn")}
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={busy}
              leftIcon={<LogOut strokeWidth={1.75} />}
              onClick={() => void signOut()}
            >
              {translate(props.locale, "signOut")}
            </Button>
            {!isHostedWeb && (
              <Button variant="secondary" size="sm" disabled={busy} onClick={switchServer}>
                {translate(props.locale, "useDifferentServer")}
              </Button>
            )}
          </div>
        </div>
      </main>
    );
  }

  if (phase === "enterprise_paused_offline") {
    return (
      <main
        data-testid="enterprise-paused-offline-gate"
        aria-live="polite"
        className="h-screen w-screen flex items-center justify-center p-6 bg-[var(--bg-window)] text-[var(--text-primary)]"
      >
        <div className="w-full max-w-[440px] rounded-[var(--radius-lg)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-sm space-y-4">
          <div className="flex items-center gap-2.5">
            <WifiOff className="w-5 h-5 shrink-0 text-[var(--status-warning-fg)]" strokeWidth={1.75} />
            <h1 className="text-h2 text-[var(--text-primary)]">
              {translate(props.locale, "enterprisePausedTitle")}
            </h1>
          </div>
          <p className="text-body-sm text-[var(--text-secondary)]">
            {translate(props.locale, "enterprisePausedDesc")}
          </p>
          {probedServerUrl && (
            <div className="text-caption font-mono text-[var(--text-tertiary)] truncate">
              {displayHost(probedServerUrl)}
            </div>
          )}
          {probedConfig?.branding?.enabled && probedConfig.branding.workspace.supportContact && (
            <div className="text-caption text-[var(--text-secondary)]">
              {probedConfig.branding.workspace.supportContact}
            </div>
          )}
          {errorMessage && (
            <p className="text-caption text-[var(--status-danger-fg)] break-words">
              {errorMessage}
            </p>
          )}
          <div className="flex items-center gap-2 text-caption text-[var(--text-tertiary)]">
            <Spinner size={14} />
            <span>{translate(props.locale, "reconnectingAutoHint")}</span>
          </div>
          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void retryRestore()}
            >
              {translate(props.locale, "enterpriseRetryBtn")}
            </Button>
            {!isHostedWeb && (
              <Button variant="secondary" size="sm" onClick={switchServer}>
                {translate(props.locale, "useDifferentServer")}
              </Button>
            )}
          </div>
        </div>
      </main>
    );
  }

  const loadingFallback = (
    <div className="h-screen w-screen flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-secondary)]">
      <Spinner size={16} />
      <span>{translate(props.locale, "loading")}</span>
    </div>
  );

  if (phase !== "authenticated") {
    return (
      <SignInFlow
        locale={props.locale}
        appearance={props.appearance}
        desktopHost={props.desktopHost}
        onChangeLocale={props.onChangeLocale}
        onChangeAppearance={props.onChangeAppearance}
      />
    );
  }

  return (
    <ChunkErrorBoundary locale={props.locale}>
      <Suspense fallback={loadingFallback}>
        <LazyOnboardingGate
          locale={props.locale}
          appearance={props.appearance}
          desktopHost={props.desktopHost}
          onChangeLocale={props.onChangeLocale}
          onChangeAppearance={props.onChangeAppearance}
        >
          <LazyWorkspaceShell {...props} />
        </LazyOnboardingGate>
      </Suspense>
    </ChunkErrorBoundary>
  );
}
