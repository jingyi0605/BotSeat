import { useEffect, useState, type ReactNode } from "react";
import { Spinner } from "../../components/ui";
import { translate } from "../../i18n";
import type { AppearanceMode, Locale } from "../../lib/theme";
import { useAuth } from "../../stores/auth";
import { useWorkspace } from "../../stores/workspace";
import { OnboardingFlow } from "./OnboardingFlow";

export function onboardingStorageKey(authScope: string): string {
  return `botseat:onboarding-done:${authScope}`;
}

function readDone(key: string): boolean {
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function writeDone(key: string) {
  try {
    window.localStorage.setItem(key, "1");
  } catch {
    // Storage unavailable: onboarding may show again next launch, which is harmless.
  }
}

type Decision =
  | { kind: "checking" }
  | { kind: "skip" }
  | { kind: "show"; existingBotCount: number };

export interface OnboardingGateProps {
  locale: Locale;
  appearance: AppearanceMode;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  children: ReactNode;
}

/**
 * First-run setup gate. A live session whose space has no bots yet, or (personal space only)
 * no inference model, gets a short guided setup before the workspace opens. Completion is
 * remembered per account scope so it never reappears for that space.
 */
export function OnboardingGate({ children, ...chrome }: OnboardingGateProps) {
  const { session, api, signOut } = useAuth();
  const { refreshSnapshot, selectBot } = useWorkspace();
  const storageKey = session ? onboardingStorageKey(session.authScope) : "";
  const eligible = Boolean(session && session.mode === "live" && api);
  const [decision, setDecision] = useState<Decision>(() =>
    !eligible || readDone(storageKey) ? { kind: "skip" } : { kind: "checking" },
  );

  useEffect(() => {
    if (!eligible || !api || !session) {
      setDecision({ kind: "skip" });
      return;
    }
    if (readDone(storageKey)) {
      setDecision({ kind: "skip" });
      return;
    }
    let cancelled = false;
    setDecision({ kind: "checking" });
    const enterprise = session.spaceKind === "enterprise";
    void Promise.all([
      api.getClientBootstrap(),
      enterprise ? Promise.resolve(null) : api.getInferenceSettings().catch(() => null),
    ])
      .then(([snap, settings]) => {
        if (cancelled) return;
        const needsBot = snap.bots.length === 0;
        const needsAi = !enterprise && !settings?.inference?.modelId;
        if (!needsBot && !needsAi) {
          writeDone(storageKey);
          setDecision({ kind: "skip" });
        } else {
          setDecision({ kind: "show", existingBotCount: snap.bots.length });
        }
      })
      .catch(() => {
        // Never block the workspace on a failed check; the workspace surfaces load errors itself.
        if (!cancelled) setDecision({ kind: "skip" });
      });
    return () => {
      cancelled = true;
    };
  }, [api, eligible, session, storageKey]);

  if (decision.kind === "checking") {
    return (
      <div className="bs-app-viewport w-full flex items-center justify-center gap-2.5 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{translate(chrome.locale, "onbPreparing")}</span>
      </div>
    );
  }

  if (decision.kind === "show" && api && session) {
    return (
      <OnboardingFlow
        {...chrome}
        api={api}
        enterprise={session.spaceKind === "enterprise"}
        existingBotCount={decision.existingBotCount}
        onSignOut={() => void signOut()}
        onFinish={(createdBotId) => {
          writeDone(storageKey);
          setDecision({ kind: "skip" });
          // The workspace snapshot was loaded before setup created anything; reload it.
          void refreshSnapshot().then(() => {
            if (createdBotId) selectBot(createdBotId);
          });
        }}
      />
    );
  }

  return <>{children}</>;
}
