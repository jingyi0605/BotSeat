import { Suspense } from "react";
import { LogOut, RefreshCw, ServerOff, WifiOff } from "lucide-react";
import { Button } from "../components/ui/Button";
import { ChunkErrorBoundary, lazyWithRetry } from "../components/ui/ChunkErrorBoundary";
import { Spinner } from "../components/ui/Spinner";
import { translate } from "../i18n";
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
    errorMessage,
    busy,
    isHostedWeb,
    retryRestore,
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
