import * as React from "react";
import type { DeltaTone, StatItem } from "./richSpec";
import "./rich-content.css";

export interface StatTilesProps {
  items: StatItem[];
  title?: string;
  subtitle?: string;
}

function resolveDeltaTone(delta: number | string, tone?: DeltaTone): "positive" | "negative" | "neutral" {
  if (tone === "positive" || tone === "negative" || tone === "neutral") {
    return tone;
  }
  if (typeof delta === "number") {
    if (delta > 0) return "positive";
    if (delta < 0) return "negative";
    return "neutral";
  }
  const trimmed = delta.trim();
  if (trimmed.startsWith("+")) return "positive";
  if (trimmed.startsWith("-")) return "negative";
  return "neutral";
}

function formatStatDelta(delta: number | string): string {
  if (typeof delta === "number") {
    return delta > 0 ? `+${delta}` : String(delta);
  }
  return delta;
}

const STAT_COLOR_SLOTS = ["blue", "emerald", "violet", "amber", "cyan", "rose"] as const;
type StatColorSlot = (typeof STAT_COLOR_SLOTS)[number];

function resolveTileColorSlot(
  idx: number,
  explicitDeltaTone?: DeltaTone,
): StatColorSlot {
  if (explicitDeltaTone === "negative") return "rose";
  return STAT_COLOR_SLOTS[idx % STAT_COLOR_SLOTS.length]!;
}

export const StatTiles: React.FC<StatTilesProps> = ({ items, title, subtitle }) => {
  return (
    <section
      className="bs-rich-card bs-stat-section"
      aria-label={title || "Key metrics"}
      data-testid="rich-stat-tiles"
    >
      {(title || subtitle) && (
        <header className="bs-rich-header">
          {title && <div className="bs-rich-title">{title}</div>}
          {subtitle && <div className="bs-rich-subtitle">{subtitle}</div>}
        </header>
      )}
      <div className="bs-stat-grid">
        {items.map((item, idx) => {
          const deltaTone =
            item.delta !== undefined ? resolveDeltaTone(item.delta, item.deltaTone) : null;
          const colorSlot = resolveTileColorSlot(idx, item.deltaTone);
          return (
            <div
              key={`${item.label}-${idx}`}
              className="bs-stat-tile"
              data-testid="rich-stat-tile"
              data-color-slot={colorSlot}
            >
              <div className="bs-stat-label">{item.label}</div>
              <div className="bs-stat-value-row">
                <span className="bs-stat-value">{String(item.value)}</span>
                {item.unit && <span className="bs-stat-unit">{item.unit}</span>}
              </div>
              {(item.delta !== undefined || item.note) && (
                <div className="bs-stat-meta">
                  {item.delta !== undefined && deltaTone && (
                    <span className="bs-stat-delta" data-tone={deltaTone}>
                      {formatStatDelta(item.delta)}
                    </span>
                  )}
                  {item.note && <span className="bs-stat-note">{item.note}</span>}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
};
