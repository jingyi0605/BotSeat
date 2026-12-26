import {
  Component,
  lazy,
  type ComponentProps,
  type ComponentType,
  type ErrorInfo,
  type LazyExoticComponent,
  type ReactNode,
} from "react";
import { RefreshCw, RotateCcw, ShieldAlert } from "lucide-react";
import { translate } from "../../i18n";
import type { Locale } from "../../lib/theme";
import { Button } from "./Button";

/**
 * Wraps `React.lazy` so a rejected dynamic import resets its cached lazy component
 * before rethrowing to `ChunkErrorBoundary`. Clicking Retry then performs a fresh `import()`.
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function lazyWithRetry<T extends ComponentType<any>>(
  factory: () => Promise<{ default: T }>,
): ComponentType<ComponentProps<T>> {
  let cached: LazyExoticComponent<T> | null = null;
  const getLazy = (): LazyExoticComponent<T> => {
    if (!cached) {
      cached = lazy(() =>
        factory().catch((err) => {
          cached = null;
          throw err;
        }),
      );
    }
    return cached;
  };
  return function RetryableLazyComponent(props: ComponentProps<T>) {
    const LazyComp = getLazy();
    return <LazyComp {...props} />;
  };
}

export interface ChunkErrorBoundaryProps {
  children: ReactNode;
  locale?: Locale;
  compact?: boolean;
  onRetry?: () => void;
}

interface ChunkErrorBoundaryState {
  error: Error | null;
  retryKey: number;
}

function resolveFallbackLocale(explicit?: Locale): Locale {
  if (explicit) return explicit;
  if (typeof document !== "undefined") {
    const lang = document.documentElement.lang?.toLowerCase() ?? "";
    if (lang.startsWith("en")) return "en-US";
  }
  return "zh-CN";
}

export class ChunkErrorBoundary extends Component<
  ChunkErrorBoundaryProps,
  ChunkErrorBoundaryState
> {
  state: ChunkErrorBoundaryState = { error: null, retryKey: 0 };

  static getDerivedStateFromError(error: Error): Partial<ChunkErrorBoundaryState> {
    return { error };
  }

  componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Error is surfaced through the localized recovery UI.
  }

  private handleRetry = (): void => {
    this.setState((prev) => ({ error: null, retryKey: prev.retryKey + 1 }));
    this.props.onRetry?.();
  };

  private handleReload = (): void => {
    if (typeof window !== "undefined") {
      window.location.reload();
    }
  };

  render(): ReactNode {
    if (!this.state.error) {
      return <div key={this.state.retryKey} className="contents">{this.props.children}</div>;
    }

    const locale = resolveFallbackLocale(this.props.locale);
    const title = translate(locale, "chunkLoadErrorTitle");
    const desc = translate(locale, "chunkLoadErrorDesc");
    const retryLabel = translate(locale, "chunkLoadErrorRetry");
    const reloadLabel = translate(locale, "chunkLoadErrorReload");

    return (
      <div
        role="alert"
        data-testid="chunk-error-boundary"
        className={
          this.props.compact
            ? "rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2.5 text-[var(--text-primary)]"
            : "h-full min-h-[240px] w-full flex items-center justify-center p-6 bg-[var(--bg-window)] text-[var(--text-primary)]"
        }
      >
        <div
          className={
            this.props.compact
              ? "space-y-2.5"
              : "w-full max-w-[420px] rounded-[var(--radius-lg)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-sm space-y-3"
          }
        >
          <div className="flex items-center gap-2">
            <ShieldAlert
              className="w-4 h-4 shrink-0 text-[var(--status-danger-fg)]"
              strokeWidth={1.75}
            />
            <h2 className="text-body-sm font-semibold text-[var(--text-primary)]">{title}</h2>
          </div>
          <p className="text-caption text-[var(--text-secondary)]">{desc}</p>
          <div className="flex flex-wrap items-center gap-2 pt-0.5">
            <Button
              type="button"
              variant="primary"
              size="xs"
              leftIcon={<RotateCcw strokeWidth={1.75} />}
              onClick={this.handleRetry}
            >
              {retryLabel}
            </Button>
            <Button
              type="button"
              variant="secondary"
              size="xs"
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={this.handleReload}
            >
              {reloadLabel}
            </Button>
          </div>
        </div>
      </div>
    );
  }
}
