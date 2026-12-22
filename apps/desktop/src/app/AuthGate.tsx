import { Spinner } from "../components/ui";
import { translate } from "../i18n";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import { OnboardingGate } from "../features/onboarding";
import { useAuth } from "../stores/auth";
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

export function AuthGate(props: AuthGateProps) {
  const { phase } = useAuth();

  if (phase === "checking") {
    return (
      <div className="h-screen w-screen flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{translate(props.locale, "loading")}</span>
      </div>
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
