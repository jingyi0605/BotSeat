import { useEffect, useState, type ReactNode } from "react";
import { Spinner } from "../../components/ui";
import { translate } from "../../i18n";
import type { AppearanceMode, Locale } from "../../lib/theme";
import { useAuth } from "../../stores/auth";
import { useWorkspace } from "../../stores/workspace";
import { OnboardingFlow } from "./OnboardingFlow";

export function onboardingStorageKey(authScope: string, instanceId?: string | null): string {
  const normalizedInstance = instanceId?.trim();
  return normalizedInstance
    ? `botseat:onboarding-done:${authScope}:instance:${normalizedInstance}`
    : `botseat:onboarding-done:${authScope}`;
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
 * remembered per account scope (and per enterprise employee instanceId when present) so a
 * freshly provisioned enterprise employee instance always enters first-run onboarding.
 */
export function OnboardingGate({ children, ...chrome }: OnboardingGateProps) {
  const { session, api, signOut } = useAuth();
  const { snapshot, loadError, refreshSnapshot, selectBot } = useWorkspace();
  const eligible = Boolean(session && session.mode === "live" && api);
  const enterprise = session?.spaceKind === "enterprise";
  const instanceId = enterprise ? snapshot?.spaceContext?.instanceId?.trim() || null : null;
  const storageKey = session ? onboardingStorageKey(session.authScope, instanceId) : "";
  const [decision, setDecision] = useState<Decision>(() => {
    if (!eligible) return { kind: "skip" };
    if (enterprise) return { kind: "checking" };
    return readDone(storageKey) ? { kind: "skip" } : { kind: "checking" };
  });

  useEffect(() => {
    if (!eligible || !api || !session) {
      setDecision({ kind: "skip" });
      return;
    }
    if (!enterprise && readDone(storageKey)) {
      setDecision({ kind: "skip" });
      return;
    }
    if (!snapshot) {
      // If the server is unreachable after sign-in, show the workspace + top disconnect banner
      // instead of blocking on a full-screen loading spinner.
      setDecision(loadError ? { kind: "skip" } : { kind: "checking" });
      return;
    }

    let cancelled = false;
    const needsBot = snapshot.bots.length === 0;

    if (enterprise) {
      if (!needsBot) {
        writeDone(storageKey);
        setDecision({ kind: "skip" });
      } else if (readDone(storageKey)) {
        setDecision({ kind: "skip" });
      } else {
        setDecision({ kind: "show", existingBotCount: snapshot.bots.length });
      }
      return;
    }

    if (loadError) {
      setDecision({ kind: "skip" });
      return;
    }

    setDecision({ kind: "checking" });
    void api
      .getInferenceSettings()
      .then(
        (settings) => ({ ok: true as const, settings }),
        () => ({ ok: false as const, settings: null }),
      )
      .then((res) => {
        if (cancelled) return;
        if (!res.ok) {
          // Transient server/network failure: stay in workspace with the disconnect banner
          setDecision({ kind: "skip" });
          return;
        }
        const needsAi = !res.settings?.inference?.modelId;
        if (!needsBot && !needsAi) {
          writeDone(storageKey);
          setDecision({ kind: "skip" });
        } else {
          setDecision({ kind: "show", existingBotCount: snapshot.bots.length });
        }
      });

    return () => {
      cancelled = true;
    };
  }, [api, eligible, enterprise, loadError, session, snapshot, storageKey]);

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
