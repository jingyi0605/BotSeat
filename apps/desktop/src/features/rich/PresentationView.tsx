import * as React from "react";
import { MapPin, Star } from "lucide-react";
import { Badge, MarkdownText } from "../../components/ui";
import { translate } from "../../i18n";
import { translateRich } from "../../i18n/rich";
import type { Locale } from "../../lib/theme";
import type { PresentationPayload, PresentationPlace } from "../../lib/types";
import { ChartBlock } from "./ChartBlock";
import { DataTableBlock } from "./DataTableBlock";
import { RichBlockErrorBoundary } from "./RichBlockErrorBoundary";
import {
  parseChartSpec,
  parseDataTableSpec,
  parseStatItems,
} from "./richSpec";
import { StatTiles } from "./StatTiles";
import "./rich-content.css";

export interface PresentationViewProps {
  presentation: PresentationPayload;
  locale: Locale;
}

const PresentationBlockFallback: React.FC<{ raw: unknown; locale: Locale }> = ({
  raw,
  locale,
}) => (
  <div className="bs-rich-fallback" data-testid="rich-presentation-block-fallback">
    <div className="bs-rich-fallback-header">
      <span>{translateRich(locale, "richChartParseError")}</span>
    </div>
    <pre className="bs-rich-fallback-code">
      <code>{JSON.stringify(raw, null, 2)}</code>
    </pre>
  </div>
);

export const PresentationView: React.FC<PresentationViewProps> = React.memo(
  ({ presentation, locale }) => {
    const placeById = React.useMemo(() => {
      const map = new Map<string, PresentationPlace>();
      for (const p of presentation.places ?? []) {
        map.set(p.id, p);
      }
      return map;
    }, [presentation.places]);

    // Memoize parsed rich specs so parent re-renders (e.g. typing or activity polling)
    // keep stable object references and never recreate ECharts instances.
    const parsedBlocks = React.useMemo(
      () =>
        presentation.blocks.map((block) => {
          if (block.type === "chart") {
            return { block, parsedChart: parseChartSpec(block.spec) };
          }
          if (block.type === "data_table") {
            return { block, parsedTable: parseDataTableSpec(block.spec) };
          }
          if (block.type === "stat_tiles") {
            return { block, parsedStats: parseStatItems(block.items) };
          }
          return { block };
        }),
      [presentation.blocks],
    );

    return (
      <div className="space-y-3" data-testid="rich-presentation-view">
        {presentation.title && (
          <div className="text-h3 font-semibold text-[var(--text-primary)]">
            {presentation.title}
          </div>
        )}
        {parsedBlocks.map((entry, idx) => {
          const { block } = entry;
          if (block.type === "markdown") {
            return (
              <RichBlockErrorBoundary
                key={`pres-md-${idx}`}
                fallback={<PresentationBlockFallback raw={block} locale={locale} />}
              >
                <MarkdownText
                  content={block.content}
                  copyLabel={translate(locale, "copy")}
                  copiedLabel={translate(locale, "copied")}
                />
              </RichBlockErrorBoundary>
            );
          }

          if (block.type === "chart") {
            const parsed = entry.parsedChart;
            if (parsed?.ok) {
              return <ChartBlock key={`pres-chart-${idx}`} spec={parsed.spec} locale={locale} />;
            }
            return (
              <ChartBlock
                key={`pres-chart-err-${idx}`}
                source={JSON.stringify(block.spec, null, 2)}
                locale={locale}
              />
            );
          }

          if (block.type === "data_table") {
            const parsed = entry.parsedTable;
            if (parsed?.ok) {
              return <DataTableBlock key={`pres-dt-${idx}`} spec={parsed.spec} locale={locale} />;
            }
            return (
              <DataTableBlock
                key={`pres-dt-err-${idx}`}
                source={JSON.stringify(block.spec, null, 2)}
                locale={locale}
              />
            );
          }

          if (block.type === "stat_tiles") {
            const parsed = entry.parsedStats;
            if (parsed?.ok) {
              return (
                <RichBlockErrorBoundary
                  key={`pres-stat-${idx}`}
                  fallback={<PresentationBlockFallback raw={block} locale={locale} />}
                >
                  <StatTiles items={parsed.spec} />
                </RichBlockErrorBoundary>
              );
            }
            return <PresentationBlockFallback key={`pres-stat-err-${idx}`} raw={block} locale={locale} />;
          }

          if (block.type === "place_map") {
            const resolvedPlaces = block.placeIds
              .map((id) => placeById.get(id))
              .filter((p): p is PresentationPlace => Boolean(p));
            return (
              <RichBlockErrorBoundary
                key={`pres-places-${idx}`}
                fallback={<PresentationBlockFallback raw={block} locale={locale} />}
              >
                <section
                  className="bs-rich-card p-3 space-y-2"
                  data-testid="presentation-place-list"
                >
                  <div className="bs-rich-title">
                    {block.title || translateRich(locale, "richPresentationPlacesTitle")}
                  </div>
                  <div className="space-y-2">
                    {resolvedPlaces.map((place, pIdx) => (
                      <div
                        key={place.id}
                        className="flex items-start justify-between gap-2 p-2.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]"
                      >
                        <div className="flex items-start gap-2 min-w-0">
                          <MapPin className="w-4 h-4 shrink-0 text-[var(--accent)] mt-0.5" strokeWidth={1.75} />
                          <div className="min-w-0">
                            <div className="text-body-sm font-medium text-[var(--text-primary)]">
                              {pIdx + 1}. {place.name}
                            </div>
                            {(place.notes || place.description || place.address) && (
                              <div className="text-caption text-[var(--text-secondary)]">
                                {place.notes || place.description || place.address}
                              </div>
                            )}
                          </div>
                        </div>
                        <Badge tone="neutral" size="sm">
                          {place.latitude.toFixed(4)}, {place.longitude.toFixed(4)}
                        </Badge>
                      </div>
                    ))}
                  </div>
                </section>
              </RichBlockErrorBoundary>
            );
          }

          if (block.type === "ranked_media_list") {
            return (
              <RichBlockErrorBoundary
                key={`pres-ranked-${idx}`}
                fallback={<PresentationBlockFallback raw={block} locale={locale} />}
              >
                <section
                  className="bs-rich-card p-3 space-y-2"
                  data-testid="presentation-ranked-list"
                >
                  <div className="bs-rich-title">
                    {block.title || translateRich(locale, "richPresentationRankedTitle")}
                  </div>
                  <div className="space-y-2">
                    {block.items.map((item, rIdx) => (
                      <div
                        key={`${item.title}-${rIdx}`}
                        className="flex items-start justify-between gap-2 p-2.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="text-body-sm font-medium text-[var(--text-primary)]">
                            {rIdx + 1}. {item.title}
                          </div>
                          {item.subtitle && (
                            <div className="text-caption text-[var(--text-secondary)]">
                              {item.subtitle}
                            </div>
                          )}
                          {item.description && (
                            <div className="text-caption text-[var(--text-tertiary)]">
                              {item.description}
                            </div>
                          )}
                        </div>
                        {typeof item.rating === "number" && (
                          <Badge tone="info" size="sm" icon={<Star className="w-3 h-3" />}>
                            {item.rating.toFixed(1)}
                          </Badge>
                        )}
                      </div>
                    ))}
                  </div>
                </section>
              </RichBlockErrorBoundary>
            );
          }

          return null;
        })}
      </div>
    );
  },
);
