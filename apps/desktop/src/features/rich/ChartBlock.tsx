import * as React from "react";
import { translateRich } from "../../i18n/rich";
import type { Locale } from "../../lib/theme";
import type { ECharts } from "./echartsRuntime";
import { observeThemeChanges, readChartThemePalette } from "./echartsTheme";
import {
  buildChartAriaLabel,
  buildEChartsOption,
  computeChartHeight,
  parseChartSpec,
  type ChartSpec,
} from "./richSpec";
import { StatTiles } from "./StatTiles";
import "./rich-content.css";

export interface ChartBlockProps {
  source?: string;
  spec?: ChartSpec;
  locale: Locale;
}

interface ErrorBoundaryState {
  hasError: boolean;
}

class RichChartErrorBoundary extends React.Component<
  { fallback: React.ReactNode; children: React.ReactNode },
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { hasError: false };

  static getDerivedStateFromError(): ErrorBoundaryState {
    return { hasError: true };
  }

  render() {
    if (this.state.hasError) {
      return this.props.fallback;
    }
    return this.props.children;
  }
}

const ChartSourceFallback: React.FC<{ source: string; locale: Locale; detail?: string }> = ({
  source,
  locale,
  detail,
}) => (
  <div className="bs-rich-fallback" data-testid="rich-chart-fallback">
    <div className="bs-rich-fallback-header">
      <span>{translateRich(locale, "richChartParseError")}</span>
      {detail && <span className="bs-rich-fallback-detail">{detail}</span>}
    </div>
    <pre className="bs-rich-fallback-code">
      <code>{source}</code>
    </pre>
  </div>
);

const EChartsCanvas: React.FC<{ spec: ChartSpec; source: string; locale: Locale }> = ({
  spec,
  source,
  locale,
}) => {
  const containerRef = React.useRef<HTMLDivElement | null>(null);
  const chartRef = React.useRef<ECharts | null>(null);
  const [inView, setInView] = React.useState(
    () => typeof IntersectionObserver === "undefined",
  );
  const [runtimeFailed, setRuntimeFailed] = React.useState(false);

  React.useEffect(() => {
    if (inView || typeof IntersectionObserver === "undefined") return;
    const node = containerRef.current;
    if (!node) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setInView(true);
          observer.disconnect();
        }
      },
      { rootMargin: "120px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [inView]);

  React.useEffect(() => {
    if (!inView) return;
    const node = containerRef.current;
    if (!node) return;

    let cancelled = false;
    let resizeObserver: ResizeObserver | null = null;
    let stopThemeObserve: (() => void) | null = null;

    const renderOption = (instance: ECharts) => {
      const palette = readChartThemePalette(node);
      const option = buildEChartsOption(spec, palette);
      instance.setOption(option, true);
    };

    import("./echartsRuntime")
      .then((runtime) => {
        if (cancelled) return;
        const instance = runtime.createSvgChart(node);
        chartRef.current = instance;
        renderOption(instance);

        stopThemeObserve = observeThemeChanges(() => {
          if (chartRef.current) {
            renderOption(chartRef.current);
          }
        });

        if (typeof ResizeObserver !== "undefined") {
          resizeObserver = new ResizeObserver(() => {
            chartRef.current?.resize();
          });
          resizeObserver.observe(node);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setRuntimeFailed(true);
        }
      });

    return () => {
      cancelled = true;
      stopThemeObserve?.();
      resizeObserver?.disconnect();
      if (chartRef.current) {
        chartRef.current.dispose();
        chartRef.current = null;
      }
    };
  }, [inView, spec]);

  if (runtimeFailed) {
    return <ChartSourceFallback source={source} locale={locale} />;
  }

  const height = computeChartHeight(spec);
  const ariaLabel = buildChartAriaLabel(spec);

  return (
    <div
      className="bs-rich-card bs-chart-card"
      data-testid="rich-chart-block"
      data-chart-type={spec.type}
    >
      <div
        ref={containerRef}
        className="bs-chart-canvas"
        style={{ height: `${height}px` }}
        role="img"
        aria-label={ariaLabel}
      />
    </div>
  );
};

export const ChartBlock: React.FC<ChartBlockProps> = ({ source, spec, locale }) => {
  const parsed = React.useMemo(() => {
    if (spec) return { ok: true as const, spec };
    return parseChartSpec(source ?? "");
  }, [source, spec]);

  const fallbackText = source ?? (spec ? JSON.stringify(spec, null, 2) : "");

  if (!parsed.ok) {
    return <ChartSourceFallback source={fallbackText} locale={locale} detail={parsed.error} />;
  }

  if (parsed.spec.type === "stat") {
    return (
      <RichChartErrorBoundary
        fallback={<ChartSourceFallback source={fallbackText} locale={locale} />}
      >
        <StatTiles
          items={parsed.spec.items ?? []}
          title={parsed.spec.title}
          subtitle={parsed.spec.subtitle}
        />
      </RichChartErrorBoundary>
    );
  }

  return (
    <RichChartErrorBoundary
      fallback={<ChartSourceFallback source={fallbackText} locale={locale} />}
    >
      <EChartsCanvas spec={parsed.spec} source={fallbackText} locale={locale} />
    </RichChartErrorBoundary>
  );
};
