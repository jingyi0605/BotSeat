import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactPortal,
} from "react";
import { createPortal } from "react-dom";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";
import { translate } from "../../i18n";
import type { Locale } from "../../lib/theme";

export type PluginToastTone = "success" | "danger" | "info" | "warning";

export interface PluginToastMessage {
  id: number;
  tone: PluginToastTone;
  text: string;
}

export interface PluginToastContextValue {
  showToast: (tone: PluginToastTone, text: string) => void;
  dismissToast: () => void;
}

export const PluginToastContext = createContext<PluginToastContextValue | null>(null);

const TOAST_DURATION_MS = 4000;
let nextToastSeq = 1;

function PluginToastIcon({ tone }: { tone: PluginToastTone }) {
  switch (tone) {
    case "success":
      return (
        <CheckCircle2
          className="w-4 h-4 shrink-0 text-[var(--status-success-fg)]"
          strokeWidth={2}
        />
      );
    case "danger":
      return (
        <AlertCircle
          className="w-4 h-4 shrink-0 text-[var(--status-danger-fg)]"
          strokeWidth={2}
        />
      );
    case "warning":
      return (
        <AlertTriangle
          className="w-4 h-4 shrink-0 text-[var(--status-warning-fg)]"
          strokeWidth={2}
        />
      );
    case "info":
    default:
      return (
        <Info className="w-4 h-4 shrink-0 text-[var(--status-info-fg)]" strokeWidth={2} />
      );
  }
}

function renderPluginToastPortal(
  toast: PluginToastMessage | null,
  locale: Locale,
  onDismiss: () => void,
): ReactPortal | null {
  if (!toast || typeof document === "undefined") {
    return null;
  }
  return createPortal(
    <div
      key={toast.id}
      role={toast.tone === "danger" ? "alert" : "status"}
      aria-live={toast.tone === "danger" ? "assertive" : "polite"}
      data-testid="plugin-toast"
      data-tone={toast.tone}
      className="bs-glass-overlay pointer-events-auto fixed bottom-6 left-1/2 -translate-x-1/2 z-[var(--z-toast)] flex items-center gap-2 rounded-full border border-[var(--border-subtle,var(--border-hairline))] px-4 py-2 text-body-sm shadow-lg max-w-[min(480px,90vw)]"
    >
      <PluginToastIcon tone={toast.tone} />
      <span className="text-[var(--text-primary)]">{toast.text}</span>
      <button
        type="button"
        aria-label={translate(locale, "close")}
        className="ml-1 inline-flex items-center justify-center rounded-full p-0.5 text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
        onClick={onDismiss}
      >
        <X className="w-3.5 h-3.5" strokeWidth={1.75} />
      </button>
    </div>,
    document.body,
  );
}

/**
 * Shared floating toast hook for Plugin Center views and connection blocks.
 *
 * When rendered inside an ancestor `PluginToastContext.Provider` (`PluginsView` or
 * `ConnectionPanel`), all calls route to that single shared toast slot and `toastPortal`
 * is `null`. When rendered standalone (e.g. unit tests), it manages a local portal so
 * notifications still render identically.
 */
export function usePluginToast(locale: Locale) {
  const parent = useContext(PluginToastContext);
  const [localToast, setLocalToast] = useState<PluginToastMessage | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const dismissLocal = useCallback(() => {
    clearTimer();
    setLocalToast(null);
  }, [clearTimer]);

  const showLocal = useCallback(
    (tone: PluginToastTone, text: string) => {
      clearTimer();
      setLocalToast({ id: nextToastSeq++, tone, text });
      timerRef.current = setTimeout(() => {
        setLocalToast(null);
        timerRef.current = null;
      }, TOAST_DURATION_MS);
    },
    [clearTimer],
  );

  useEffect(() => clearTimer, [clearTimer]);

  const contextValue = useMemo<PluginToastContextValue>(
    () => parent ?? { showToast: showLocal, dismissToast: dismissLocal },
    [parent, showLocal, dismissLocal],
  );

  const toastPortal = parent ? null : renderPluginToastPortal(localToast, locale, dismissLocal);

  return {
    showToast: contextValue.showToast,
    dismissToast: contextValue.dismissToast,
    toastPortal,
    contextValue,
  };
}
