import { RefreshCw, WifiOff } from "lucide-react";
import { Button, Spinner } from "../components/ui";
import { translate } from "../i18n";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import { OnboardingGate } from "../features/onboarding";
import { useAuth } from "../stores/auth";
import { useWorkspace } from "../stores/workspace";
import { SignInFlow } from "./SignInFlow";
import { WorkspaceShell } from "./WorkspaceShell";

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
    session,
    probedServerUrl,
    errorMessage,
    busy,
    isHostedWeb,
    retryRestore,
    switchServer,
  } = useAuth();
  const { snapshot, loadError, loading, refreshSnapshot } = useWorkspace();

  if (phase === "checking") {
    return (
      <div className="h-screen w-screen flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{translate(props.locale, "loading")}</span>
      </div>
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

  if (session?.mode === "live" && !snapshot) {
    return (
      <main
        data-testid="workspace-connecting"
        aria-live="polite"
        className="h-screen w-screen flex items-center justify-center p-6 bg-[var(--bg-window)] text-[var(--text-primary)]"
      >
        <div className="w-full max-w-[400px] text-center space-y-3">
          <div className="flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-primary)]">
            <Spinner size={18} />
            <span>{translate(props.locale, "connectingToServer")}</span>
          </div>
          {session.serverUrl && (
            <div className="text-caption font-mono text-[var(--text-tertiary)] truncate">
              {displayHost(session.serverUrl)}
            </div>
          )}
          {loadError && (
            <div className="space-y-3 pt-1">
              <p className="text-caption text-[var(--status-danger-fg)] break-words">
                {loadError}
              </p>
              <p className="text-caption text-[var(--text-tertiary)]">
                {translate(props.locale, "reconnectingAutoHint")}
              </p>
              <div className="flex items-center justify-center gap-2 pt-1">
                <Button
                  variant="secondary"
                  size="sm"
                  loading={loading}
                  leftIcon={<RefreshCw strokeWidth={1.75} />}
                  onClick={() => void refreshSnapshot()}
                >
                  {translate(props.locale, "retry")}
                </Button>
                {!isHostedWeb && (
                  <Button variant="ghost" size="sm" onClick={switchServer}>
                    {translate(props.locale, "useDifferentServer")}
                  </Button>
                )}
              </div>
            </div>
          )}
        </div>
      </main>
    );
  }

  return (
    <OnboardingGate
      locale={props.locale}
      appearance={props.appearance}
      desktopHost={props.desktopHost}
      onChangeLocale={props.onChangeLocale}
      onChangeAppearance={props.onChangeAppearance}
    >
      <WorkspaceShell {...props} />
    </OnboardingGate>
  );
}
