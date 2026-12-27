import * as React from "react";
import { Badge, type BadgeTone } from "../../components/ui/Badge";
import { translateRich } from "../../i18n/rich";
import type { Locale } from "../../lib/theme";
import { RichBlockErrorBoundary } from "./RichBlockErrorBoundary";
import {
  normalizeSemanticTone,
  parseDataTableSpec,
  type ColumnAlign,
  type DataTableColumn,
  type DataTableSpec,
  type SemanticTone,
} from "./richSpec";
import "./rich-content.css";

export interface DataTableBlockProps {
  source?: string;
  spec?: DataTableSpec;
  locale: Locale;
}

function effectiveAlign(col: DataTableColumn): ColumnAlign {
  if (col.align) return col.align;
  switch (col.type) {
    case "number":
    case "currency":
    case "percent":
    case "delta":
    case "ratio":
      return "right";
    default:
      return "left";
  }
}

// Constructing Intl.NumberFormat is far costlier than formatting, so reuse instances per locale/options.
const numberFormatCache = new Map<string, Intl.NumberFormat>();

function cachedNumberFormat(key: string, create: () => Intl.NumberFormat): Intl.NumberFormat {
  let formatter = numberFormatCache.get(key);
  if (!formatter) {
    formatter = create();
    numberFormatCache.set(key, formatter);
  }
  return formatter;
}

function formatGroupedNumber(value: number, locale: Locale): string {
  try {
    return cachedNumberFormat(`n|${locale}`, () =>
      new Intl.NumberFormat(locale, { maximumFractionDigits: 2 }),
    ).format(value);
  } catch {
    return String(value);
  }
}

function formatCurrencyValue(value: number, currency: string, locale: Locale): string {
  const code = currency.trim().toUpperCase() || "CNY";
  const fractionDigits = Number.isInteger(value) ? 0 : 2;
  try {
    return cachedNumberFormat(`c|${locale}|${code}|${fractionDigits}`, () =>
      new Intl.NumberFormat(locale, {
        style: "currency",
        currency: code,
        maximumFractionDigits: fractionDigits,
      }),
    ).format(value);
  } catch {
    return `${code} ${formatGroupedNumber(value, locale)}`;
  }
}

function formatWithUnit(value: number, unit: string | undefined, locale: Locale): string {
  const formatted = formatGroupedNumber(value, locale);
  const u = unit?.trim();
  if (!u) return formatted;
  return u === "%" ? `${formatted}%` : `${formatted} ${u}`;
}

function resolveProgressTone(value: number, explicit?: SemanticTone): SemanticTone {
  if (explicit) return explicit;
  if (value >= 80) return "success";
  if (value >= 50) return "accent";
  return "warning";
}

function renderCell(col: DataTableColumn, raw: unknown, locale: Locale): React.ReactNode {
  if (raw === undefined || raw === null) {
    return <span className="bs-dt-empty">—</span>;
  }

  switch (col.type ?? "text") {
    case "text":
      return <span>{String(raw)}</span>;

    case "number": {
      const n = Number(raw);
      return <span className="bs-dt-num">{formatWithUnit(n, col.unit, locale)}</span>;
    }

    case "currency": {
      const n = Number(raw);
      return (
        <span className="bs-dt-num">
          {formatCurrencyValue(n, col.currency ?? "CNY", locale)}
        </span>
      );
    }

    case "percent": {
      const n = Number(raw);
      return <span className="bs-dt-num">{formatGroupedNumber(n, locale)}%</span>;
    }

    case "progress": {
      let value = 0;
      let tone: SemanticTone | undefined;
      if (typeof raw === "number") {
        value = raw;
      } else if (typeof raw === "object" && raw !== null) {
        const obj = raw as { value: number; tone?: unknown };
        value = obj.value;
        tone = normalizeSemanticTone(obj.tone);
      }
      const clamped = Math.max(0, Math.min(100, value));
      const resolvedTone = resolveProgressTone(value, tone);
      return (
        <div
          className="bs-dt-progress"
          role="progressbar"
          aria-valuenow={Math.round(value)}
          aria-valuemin={0}
          aria-valuemax={100}
        >
          <div className="bs-dt-progress-track">
            <div
              className="bs-dt-progress-fill"
              data-tone={resolvedTone}
              style={{ width: `${clamped}%` }}
            />
          </div>
          <span className="bs-dt-progress-label">{formatGroupedNumber(value, locale)}%</span>
        </div>
      );
    }

    case "ratio": {
      if (!Array.isArray(raw) || raw.length !== 2) return <span className="bs-dt-empty">—</span>;
      const used = Number(raw[0]);
      const total = Number(raw[1]);
      const fmt = (v: number) =>
        col.currency
          ? formatCurrencyValue(v, col.currency, locale)
          : formatWithUnit(v, col.unit, locale);

      if (total === 0) {
        return <span className="bs-dt-num">{fmt(used)}</span>;
      }
      const overBudget = used > total;
      return (
        <span className="bs-dt-num bs-dt-ratio">
          <span className={overBudget ? "bs-dt-ratio-over" : undefined} data-over-budget={overBudget ? "true" : undefined}>
            {fmt(used)}
          </span>
          <span className="bs-dt-ratio-sep"> / </span>
          <span className="bs-dt-ratio-total">{fmt(total)}</span>
        </span>
      );
    }

    case "badge": {
      let text = "";
      let tone: BadgeTone = "neutral";
      if (typeof raw === "string") {
        text = raw;
      } else if (typeof raw === "object" && raw !== null) {
        const obj = raw as { text: string; tone?: unknown };
        text = obj.text;
        tone = (normalizeSemanticTone(obj.tone) ?? "neutral") as BadgeTone;
      }
      return (
        <Badge tone={tone} size="sm">
          {text}
        </Badge>
      );
    }

    case "delta": {
      const n = Number(raw);
      const tone = n > 0 ? "positive" : n < 0 ? "negative" : "neutral";
      const prefix = n > 0 ? "+" : "";
      return (
        <span className="bs-dt-num bs-dt-delta" data-tone={tone}>
          {prefix}
          {formatWithUnit(n, col.unit, locale)}
        </span>
      );
    }
  }
}

function DataTableBlockImpl({ source, spec, locale }: DataTableBlockProps) {
  const parsed = React.useMemo(() => {
    if (spec) return { ok: true as const, spec };
    return parseDataTableSpec(source ?? "");
  }, [source, spec]);

  const fallbackText = source ?? (spec ? JSON.stringify(spec, null, 2) : "");

  const sourceFallback = (detail?: string) => (
    <div className="bs-rich-fallback" data-testid="rich-table-fallback">
      <div className="bs-rich-fallback-header">
        <span>{translateRich(locale, "richTableParseError")}</span>
        {detail && <span className="bs-rich-fallback-detail">{detail}</span>}
      </div>
      <pre className="bs-rich-fallback-code">
        <code>{fallbackText}</code>
      </pre>
    </div>
  );

  if (!parsed.ok) {
    return sourceFallback(parsed.error);
  }

  const tableSpec = parsed.spec;

  return (
    <RichBlockErrorBoundary fallback={sourceFallback()}>
      <section
        className="bs-rich-card bs-dt-card"
        aria-label={tableSpec.title || "Data table"}
        data-testid="rich-datatable-block"
      >
        {tableSpec.title && (
          <header className="bs-rich-header">
            <div className="bs-rich-title">{tableSpec.title}</div>
          </header>
        )}
        <div className="bs-dt-scroll">
          <table className="bs-dt-table">
            <thead>
              <tr>
                {tableSpec.columns.map((col) => {
                  const align = effectiveAlign(col);
                  return (
                    <th key={col.key} data-align={align} scope="col">
                      {col.label}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {tableSpec.rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {tableSpec.columns.map((col) => {
                    const align = effectiveAlign(col);
                    return (
                      <td key={col.key} data-align={align}>
                        {renderCell(col, row[col.key], locale)}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {tableSpec.footnote && <footer className="bs-dt-footnote">{tableSpec.footnote}</footer>}
      </section>
    </RichBlockErrorBoundary>
  );
}

// Tables re-render with every transcript commit otherwise; their props are plain strings/specs.
export const DataTableBlock = React.memo(DataTableBlockImpl);
