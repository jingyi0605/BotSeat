/**
 * Shared rich-content schema definitions, trailing-comma-tolerant JSON parsers,
 * validation, and pure ECharts option builder (zero runtime dependency on `echarts`).
 *
 * Kept strictly in sync with `crates/botseat-core/src/chat/rich_content.rs`.
 */

export const DEFAULT_RICH_SPEC_VERSION = 1;

export type ChartType =
  | "bar"
  | "hbar"
  | "line"
  | "area"
  | "pie"
  | "donut"
  | "scatter"
  | "radar"
  | "funnel"
  | "gauge"
  | "stat";

export const VALID_CHART_TYPES: ReadonlySet<ChartType> = new Set<ChartType>([
  "bar",
  "hbar",
  "line",
  "area",
  "pie",
  "donut",
  "scatter",
  "radar",
  "funnel",
  "gauge",
  "stat",
]);

export interface ChartDatum {
  label: string;
  value: number;
  highlight?: boolean;
  note?: string;
}

export interface ChartSeries {
  name: string;
  values: number[];
  highlight?: boolean;
  highlightIndexes?: number[];
}

export interface ScatterPoint {
  x: number;
  y: number;
  label?: string;
  group?: string;
  highlight?: boolean;
}

export interface RadarIndicator {
  name: string;
  max: number;
}

export type DeltaTone = "auto" | "positive" | "negative" | "neutral";

export interface StatItem {
  label: string;
  value: string | number;
  unit?: string;
  delta?: number | string;
  deltaTone?: DeltaTone;
  note?: string;
}

export interface ChartSpec {
  version?: number;
  type: ChartType;
  title?: string;
  subtitle?: string;
  unit?: string;
  height?: number;
  data?: ChartDatum[];
  categories?: string[];
  series?: ChartSeries[];
  stack?: boolean;
  points?: ScatterPoint[];
  xLabel?: string;
  yLabel?: string;
  indicators?: RadarIndicator[];
  value?: number;
  min?: number;
  max?: number;
  label?: string;
  items?: StatItem[];
}

export type DataTableCellType =
  | "text"
  | "number"
  | "currency"
  | "percent"
  | "progress"
  | "ratio"
  | "badge"
  | "delta";

export const VALID_CELL_TYPES: ReadonlySet<DataTableCellType> = new Set<DataTableCellType>([
  "text",
  "number",
  "currency",
  "percent",
  "progress",
  "ratio",
  "badge",
  "delta",
]);

export type ColumnAlign = "left" | "center" | "right";
export type SemanticTone = "neutral" | "success" | "warning" | "danger" | "info" | "accent";

export function normalizeDeltaTone(raw: unknown): DeltaTone | undefined {
  if (typeof raw !== "string") return undefined;
  switch (raw.trim().toLowerCase()) {
    case "auto":
      return "auto";
    case "positive":
    case "success":
    case "good":
    case "up":
    case "green":
    case "increase":
    case "higher":
      return "positive";
    case "negative":
    case "danger":
    case "error":
    case "warning":
    case "warn":
    case "bad":
    case "down":
    case "red":
    case "decrease":
    case "lower":
      return "negative";
    case "neutral":
    case "info":
    case "muted":
    case "default":
    case "flat":
    case "gray":
    case "grey":
      return "neutral";
    default:
      return undefined;
  }
}

export function normalizeSemanticTone(raw: unknown): SemanticTone | undefined {
  if (typeof raw !== "string") return undefined;
  switch (raw.trim().toLowerCase()) {
    case "neutral":
    case "muted":
    case "default":
    case "gray":
    case "grey":
      return "neutral";
    case "success":
    case "positive":
    case "ok":
    case "good":
    case "green":
      return "success";
    case "warning":
    case "warn":
    case "amber":
    case "yellow":
    case "caution":
      return "warning";
    case "danger":
    case "negative":
    case "error":
    case "err":
    case "critical":
    case "fail":
    case "failed":
    case "red":
      return "danger";
    case "info":
    case "primary":
    case "blue":
      return "info";
    case "accent":
      return "accent";
    default:
      return undefined;
  }
}

export interface DataTableColumn {
  key: string;
  label: string;
  type?: DataTableCellType;
  align?: ColumnAlign;
  unit?: string;
  currency?: string;
}

export interface DataTableSpec {
  version?: number;
  title?: string;
  columns: DataTableColumn[];
  rows: Record<string, unknown>[];
  footnote?: string;
}

export interface ParseResult<T> {
  ok: true;
  spec: T;
}

export interface ParseError {
  ok: false;
  error: string;
  field?: string;
}

export type RichParseOutcome<T> = ParseResult<T> | ParseError;

export interface ChartThemePalette {
  accent: string;
  neutral: string;
  categorical: string[];
  textPrimary: string;
  textSecondary: string;
  borderHairline: string;
  surfaceCard: string;
  statusSuccess: string;
  statusWarning: string;
  statusDanger: string;
  statusInfo: string;
}

export const DEFAULT_CHART_PALETTE: ChartThemePalette = {
  accent: "#3B82F6",
  neutral: "#CBD5E1",
  categorical: ["#3B82F6", "#10B981", "#F59E0B", "#8B5CF6", "#EC4899", "#06B6D4"],
  textPrimary: "#0F172A",
  textSecondary: "#64748B",
  borderHairline: "#E2E8F0",
  surfaceCard: "#FFFFFF",
  statusSuccess: "#10B981",
  statusWarning: "#F59E0B",
  statusDanger: "#EF4444",
  statusInfo: "#3B82F6",
};

/**
 * Strip trailing commas before `}` or `]` outside JSON string literals.
 * Mirrors `strip_trailing_commas` in `crates/botseat-core/src/chat/rich_content.rs`.
 */
export function stripTrailingCommas(input: string): string {
  let out = "";
  let inString = false;
  let escaped = false;
  const len = input.length;

  for (let i = 0; i < len; i += 1) {
    const ch = input[i]!;
    if (inString) {
      out += ch;
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
      out += ch;
      continue;
    }

    if (ch === ",") {
      let lookahead = i + 1;
      while (
        lookahead < len &&
        (input[lookahead] === " " ||
          input[lookahead] === "\t" ||
          input[lookahead] === "\r" ||
          input[lookahead] === "\n")
      ) {
        lookahead += 1;
      }
      if (lookahead < len && (input[lookahead] === "}" || input[lookahead] === "]")) {
        continue;
      }
    }

    out += ch;
  }

  return out;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function fail(error: string, field?: string): ParseError {
  return { ok: false, error, field };
}

export function parseChartSpec(raw: string | unknown): RichParseOutcome<ChartSpec> {
  let parsed: unknown = raw;
  if (typeof raw === "string") {
    try {
      parsed = JSON.parse(stripTrailingCommas(raw));
    } catch (err) {
      return fail(`Invalid chart JSON: ${err instanceof Error ? err.message : String(err)}`, "chart");
    }
  }

  if (!isRecord(parsed)) {
    return fail("Chart spec must be a JSON object", "chart");
  }

  if ("option" in parsed && parsed.option !== undefined) {
    return fail(
      "Native ECharts option passthrough is not supported; use ChartSpec fields or html-preview",
      "option",
    );
  }

  const rawType = parsed.type;
  if (typeof rawType !== "string" || !VALID_CHART_TYPES.has(rawType as ChartType)) {
    return fail(`Unsupported chart type: ${String(rawType ?? "")}`, "type");
  }
  const chartType = rawType as ChartType;

  if (parsed.version !== undefined && !isFiniteNumber(parsed.version)) {
    return fail("version must be a number", "version");
  }

  if (parsed.height !== undefined) {
    if (!isFiniteNumber(parsed.height) || parsed.height <= 0) {
      return fail("height must be a positive finite number", "height");
    }
  }

  const spec: ChartSpec = {
    version: typeof parsed.version === "number" ? parsed.version : DEFAULT_RICH_SPEC_VERSION,
    type: chartType,
    ...(typeof parsed.title === "string" ? { title: parsed.title } : {}),
    ...(typeof parsed.subtitle === "string" ? { subtitle: parsed.subtitle } : {}),
    ...(typeof parsed.unit === "string" ? { unit: parsed.unit } : {}),
    ...(typeof parsed.height === "number" ? { height: parsed.height } : {}),
  };

  if (chartType === "bar") {
    const hasMulti = parsed.categories !== undefined || parsed.series !== undefined;
    if (hasMulti) {
      const multiErr = validateAndAssignMultiSeries(parsed, spec);
      if (multiErr) return multiErr;
    } else {
      const singleErr = validateAndAssignSingleSeries(parsed, spec);
      if (singleErr) return singleErr;
    }
  } else if (
    chartType === "hbar" ||
    chartType === "pie" ||
    chartType === "donut" ||
    chartType === "funnel"
  ) {
    const singleErr = validateAndAssignSingleSeries(parsed, spec);
    if (singleErr) return singleErr;
  } else if (chartType === "line" || chartType === "area") {
    const multiErr = validateAndAssignMultiSeries(parsed, spec);
    if (multiErr) return multiErr;
  } else if (chartType === "scatter") {
    if (!Array.isArray(parsed.points) || parsed.points.length === 0) {
      return fail("scatter chart requires non-empty points", "points");
    }
    const points: ScatterPoint[] = [];
    for (let i = 0; i < parsed.points.length; i += 1) {
      const pt = parsed.points[i];
      if (!isRecord(pt) || !isFiniteNumber(pt.x) || !isFiniteNumber(pt.y)) {
        return fail(`scatter point ${i} must have finite x and y values`, `points[${i}]`);
      }
      points.push({
        x: pt.x,
        y: pt.y,
        ...(typeof pt.label === "string" ? { label: pt.label } : {}),
        ...(typeof pt.group === "string" ? { group: pt.group } : {}),
        ...(typeof pt.highlight === "boolean" ? { highlight: pt.highlight } : {}),
      });
    }
    spec.points = points;
    if (typeof parsed.xLabel === "string") spec.xLabel = parsed.xLabel;
    if (typeof parsed.yLabel === "string") spec.yLabel = parsed.yLabel;
  } else if (chartType === "radar") {
    if (!Array.isArray(parsed.indicators) || parsed.indicators.length === 0) {
      return fail("radar chart requires non-empty indicators", "indicators");
    }
    const indicators: RadarIndicator[] = [];
    for (let i = 0; i < parsed.indicators.length; i += 1) {
      const ind = parsed.indicators[i];
      if (
        !isRecord(ind) ||
        typeof ind.name !== "string" ||
        ind.name.trim().length === 0 ||
        !isFiniteNumber(ind.max)
      ) {
        return fail(`radar indicator ${i} requires non-empty name and finite max`, `indicators[${i}]`);
      }
      indicators.push({ name: ind.name, max: ind.max });
    }
    if (!Array.isArray(parsed.series) || parsed.series.length === 0) {
      return fail("radar chart requires non-empty series", "series");
    }
    const series: ChartSeries[] = [];
    for (let i = 0; i < parsed.series.length; i += 1) {
      const s = parsed.series[i];
      if (!isRecord(s) || typeof s.name !== "string" || !Array.isArray(s.values)) {
        return fail(`series[${i}] must have name and values array`, `series[${i}]`);
      }
      if (s.values.length !== indicators.length) {
        return fail(
          `series[${i}].values length ${s.values.length} does not match indicators length ${indicators.length}`,
          `series[${i}].values`,
        );
      }
      const values: number[] = [];
      for (let j = 0; j < s.values.length; j += 1) {
        if (!isFiniteNumber(s.values[j])) {
          return fail(`series[${i}].values[${j}] must be finite`, `series[${i}].values[${j}]`);
        }
        values.push(s.values[j] as number);
      }
      series.push({
        name: s.name,
        values,
        ...(typeof s.highlight === "boolean" ? { highlight: s.highlight } : {}),
      });
    }
    spec.indicators = indicators;
    spec.series = series;
  } else if (chartType === "gauge") {
    if (!isFiniteNumber(parsed.value)) {
      return fail("gauge chart requires finite numeric value", "value");
    }
    if (parsed.min !== undefined && !isFiniteNumber(parsed.min)) {
      return fail("gauge min must be finite", "min");
    }
    if (parsed.max !== undefined && !isFiniteNumber(parsed.max)) {
      return fail("gauge max must be finite", "max");
    }
    spec.value = parsed.value;
    if (typeof parsed.min === "number") spec.min = parsed.min;
    if (typeof parsed.max === "number") spec.max = parsed.max;
    if (typeof parsed.label === "string") spec.label = parsed.label;
  } else if (chartType === "stat") {
    const itemsResult = parseStatItems(parsed.items);
    if (!itemsResult.ok) return itemsResult;
    spec.items = itemsResult.spec;
  }

  return { ok: true, spec };
}

export function parseStatItems(raw: unknown): RichParseOutcome<StatItem[]> {
  if (!Array.isArray(raw) || raw.length === 0) {
    return fail("stat chart requires non-empty items", "items");
  }
  const items: StatItem[] = [];
  for (let i = 0; i < raw.length; i += 1) {
    const item = raw[i];
    if (!isRecord(item) || typeof item.label !== "string" || item.label.trim().length === 0) {
      return fail(`items[${i}].label must not be empty`, `items[${i}].label`);
    }
    const validValue =
      typeof item.value === "string" || isFiniteNumber(item.value);
    if (!validValue) {
      return fail(`items[${i}].value must be a string or finite number`, `items[${i}].value`);
    }
    let delta: number | string | undefined;
    if (item.delta !== undefined && item.delta !== null) {
      if (typeof item.delta === "string" || isFiniteNumber(item.delta)) {
        delta = item.delta;
      } else {
        return fail(`items[${i}].delta must be a string or finite number`, `items[${i}].delta`);
      }
    }
    const deltaTone = normalizeDeltaTone(item.deltaTone);
    items.push({
      label: item.label,
      value: item.value as string | number,
      ...(typeof item.unit === "string" ? { unit: item.unit } : {}),
      ...(delta !== undefined ? { delta } : {}),
      ...(deltaTone !== undefined ? { deltaTone } : {}),
      ...(typeof item.note === "string" ? { note: item.note } : {}),
    });
  }
  return { ok: true, spec: items };
}

function validateAndAssignSingleSeries(
  parsed: Record<string, unknown>,
  spec: ChartSpec,
): ParseError | null {
  if (!Array.isArray(parsed.data) || parsed.data.length === 0) {
    return fail(`${spec.type} chart requires non-empty data array`, "data");
  }
  const data: ChartDatum[] = [];
  for (let i = 0; i < parsed.data.length; i += 1) {
    const d = parsed.data[i];
    if (
      !isRecord(d) ||
      typeof d.label !== "string" ||
      d.label.trim().length === 0 ||
      !isFiniteNumber(d.value)
    ) {
      return fail(`data[${i}] requires non-empty label and finite value`, `data[${i}]`);
    }
    data.push({
      label: d.label,
      value: d.value,
      ...(typeof d.highlight === "boolean" ? { highlight: d.highlight } : {}),
      ...(typeof d.note === "string" ? { note: d.note } : {}),
    });
  }
  spec.data = data;
  return null;
}

function validateAndAssignMultiSeries(
  parsed: Record<string, unknown>,
  spec: ChartSpec,
): ParseError | null {
  if (!Array.isArray(parsed.categories) || parsed.categories.length === 0) {
    return fail(`${spec.type} chart requires non-empty categories array`, "categories");
  }
  const categories: string[] = [];
  for (let i = 0; i < parsed.categories.length; i += 1) {
    if (typeof parsed.categories[i] !== "string") {
      return fail(`categories[${i}] must be a string`, `categories[${i}]`);
    }
    categories.push(parsed.categories[i] as string);
  }
  if (!Array.isArray(parsed.series) || parsed.series.length === 0) {
    return fail(`${spec.type} chart requires non-empty series array`, "series");
  }
  const series: ChartSeries[] = [];
  for (let i = 0; i < parsed.series.length; i += 1) {
    const s = parsed.series[i];
    if (!isRecord(s) || typeof s.name !== "string" || !Array.isArray(s.values)) {
      return fail(`series[${i}] must have name and values array`, `series[${i}]`);
    }
    if (s.values.length !== categories.length) {
      return fail(
        `series[${i}].values length ${s.values.length} does not match categories length ${categories.length}`,
        `series[${i}].values`,
      );
    }
    const values: number[] = [];
    for (let j = 0; j < s.values.length; j += 1) {
      if (!isFiniteNumber(s.values[j])) {
        return fail(`series[${i}].values[${j}] must be finite`, `series[${i}].values[${j}]`);
      }
      values.push(s.values[j] as number);
    }
    let highlightIndexes: number[] | undefined;
    if (s.highlightIndexes !== undefined) {
      if (
        !Array.isArray(s.highlightIndexes) ||
        !s.highlightIndexes.every((idx) => typeof idx === "number" && Number.isInteger(idx) && idx >= 0)
      ) {
        return fail(`series[${i}].highlightIndexes must be non-negative integers`, `series[${i}].highlightIndexes`);
      }
      highlightIndexes = s.highlightIndexes as number[];
    }
    series.push({
      name: s.name,
      values,
      ...(typeof s.highlight === "boolean" ? { highlight: s.highlight } : {}),
      ...(highlightIndexes !== undefined ? { highlightIndexes } : {}),
    });
  }
  spec.categories = categories;
  spec.series = series;
  if (typeof parsed.stack === "boolean") spec.stack = parsed.stack;
  return null;
}

export function parseDataTableSpec(raw: string | unknown): RichParseOutcome<DataTableSpec> {
  let parsed: unknown = raw;
  if (typeof raw === "string") {
    try {
      parsed = JSON.parse(stripTrailingCommas(raw));
    } catch (err) {
      return fail(
        `Invalid datatable JSON: ${err instanceof Error ? err.message : String(err)}`,
        "datatable",
      );
    }
  }

  if (!isRecord(parsed)) {
    return fail("DataTable spec must be a JSON object", "datatable");
  }

  if (!Array.isArray(parsed.columns) || parsed.columns.length === 0) {
    return fail("datatable requires at least one column", "columns");
  }

  const columns: DataTableColumn[] = [];
  const seenKeys = new Set<string>();
  for (let i = 0; i < parsed.columns.length; i += 1) {
    const col = parsed.columns[i];
    if (!isRecord(col) || typeof col.key !== "string" || col.key.trim().length === 0) {
      return fail(`columns[${i}].key must not be empty`, `columns[${i}].key`);
    }
    if (typeof col.label !== "string") {
      return fail(`columns[${i}].label must be a string`, `columns[${i}].label`);
    }
    const key = col.key.trim();
    if (seenKeys.has(key)) {
      return fail(`duplicate column key '${key}'`, `columns[${i}].key`);
    }
    seenKeys.add(key);

    let colType: DataTableCellType = "text";
    if (col.type !== undefined) {
      if (typeof col.type !== "string" || !VALID_CELL_TYPES.has(col.type as DataTableCellType)) {
        return fail(`columns[${i}].type is unsupported: ${String(col.type)}`, `columns[${i}].type`);
      }
      colType = col.type as DataTableCellType;
    }

    let align: ColumnAlign | undefined;
    if (col.align !== undefined) {
      if (col.align !== "left" && col.align !== "center" && col.align !== "right") {
        return fail(`columns[${i}].align is invalid`, `columns[${i}].align`);
      }
      align = col.align;
    }

    columns.push({
      key: col.key,
      label: col.label,
      type: colType,
      ...(align ? { align } : {}),
      ...(typeof col.unit === "string" ? { unit: col.unit } : {}),
      ...(typeof col.currency === "string" ? { currency: col.currency } : {}),
    });
  }

  if (!Array.isArray(parsed.rows)) {
    return fail("datatable requires rows array", "rows");
  }

  const rows: Record<string, unknown>[] = [];
  for (let rIdx = 0; rIdx < parsed.rows.length; rIdx += 1) {
    const row = parsed.rows[rIdx];
    if (!isRecord(row)) {
      return fail(`rows[${rIdx}] must be an object`, `rows[${rIdx}]`);
    }
    const normalizedRow: Record<string, unknown> = { ...row };
    for (const col of columns) {
      const val = row[col.key];
      if (val === undefined || val === null) continue;
      const cellErr = validateAndNormalizeCellValue(
        col.type ?? "text",
        val,
        rIdx,
        col.key,
        normalizedRow,
      );
      if (cellErr) return cellErr;
    }
    rows.push(normalizedRow);
  }

  const spec: DataTableSpec = {
    version: typeof parsed.version === "number" ? parsed.version : DEFAULT_RICH_SPEC_VERSION,
    ...(typeof parsed.title === "string" ? { title: parsed.title } : {}),
    columns,
    rows,
    ...(typeof parsed.footnote === "string" ? { footnote: parsed.footnote } : {}),
  };

  return { ok: true, spec };
}

function validateAndNormalizeCellValue(
  colType: DataTableCellType,
  val: unknown,
  rowIdx: number,
  colKey: string,
  targetRow: Record<string, unknown>,
): ParseError | null {
  const field = `rows[${rowIdx}].${colKey}`;
  switch (colType) {
    case "text":
      if (typeof val !== "string" && typeof val !== "number" && typeof val !== "boolean") {
        return fail(`${field} must be a scalar text value`, field);
      }
      return null;
    case "number":
    case "currency":
    case "percent":
    case "delta":
      if (!isFiniteNumber(val)) {
        return fail(`${field} must be a finite number`, field);
      }
      return null;
    case "progress":
      if (isFiniteNumber(val)) return null;
      if (isRecord(val) && isFiniteNumber(val.value)) {
        const tone = normalizeSemanticTone(val.tone);
        targetRow[colKey] = tone ? { value: val.value, tone } : { value: val.value };
        return null;
      }
      return fail(`${field} progress must be a number or {value, tone?} object`, field);
    case "ratio":
      if (!Array.isArray(val) || val.length !== 2 || !isFiniteNumber(val[0]) || !isFiniteNumber(val[1])) {
        return fail(`${field} ratio must be a [used, total] array of 2 finite numbers`, field);
      }
      return null;
    case "badge":
      if (typeof val === "string") return null;
      if (isRecord(val) && typeof val.text === "string") {
        const tone = normalizeSemanticTone(val.tone);
        targetRow[colKey] = tone ? { text: val.text, tone } : { text: val.text };
        return null;
      }
      return fail(`${field} badge must be a string or {text, tone?} object`, field);
  }
}

/**
 * Compute target container pixel height for a chart.
 * `hbar` grows with item count without the 640px upper cap (per design §3.2.1);
 * all other chart types clamp to `[160, 640]`.
 */
export function computeChartHeight(spec: ChartSpec): number {
  if (spec.type === "hbar") {
    if (typeof spec.height === "number" && Number.isFinite(spec.height)) {
      return Math.max(120, Math.round(spec.height));
    }
    const count = spec.data?.length ?? 1;
    const headerOffset = spec.title ? (spec.subtitle ? 44 : 30) : 10;
    return Math.max(120, count * 26 + headerOffset);
  }

  const defaultByType: Record<ChartType, number> = {
    bar: 210,
    hbar: 180,
    line: 210,
    area: 210,
    pie: 220,
    donut: 220,
    scatter: 230,
    radar: 240,
    funnel: 210,
    gauge: 195,
    stat: 160,
  };
  const requested = spec.height ?? defaultByType[spec.type];
  return Math.max(160, Math.min(640, Math.round(requested)));
}

/**
 * Generate accessible text summary for a chart (`aria-label`).
 */
export function buildChartAriaLabel(spec: ChartSpec): string {
  const title = spec.title?.trim();
  const subtitle = spec.subtitle?.trim();
  if (title) {
    return subtitle ? `${title} — ${subtitle}` : title;
  }
  const itemCount =
    spec.data?.length ??
    spec.categories?.length ??
    spec.points?.length ??
    spec.indicators?.length ??
    spec.items?.length ??
    1;
  return `${spec.type} chart (${itemCount} items)`;
}

function formatUnitSuffix(unit?: string): string {
  const trimmed = unit?.trim();
  if (!trimmed) return "";
  return trimmed === "%" ? "%" : ` ${trimmed}`;
}

/**
 * Convert a validated `ChartSpec` (excluding `stat`, which renders via `StatTiles`)
 * into a deterministic ECharts option object with all theme colors explicitly applied.
 *
 * All tooltips enforce `renderMode: "richText"` so untrusted model strings cannot inject HTML.
 */
export function buildEChartsOption(
  spec: ChartSpec,
  palette: ChartThemePalette = DEFAULT_CHART_PALETTE,
): Record<string, unknown> {
  if (spec.type === "stat") {
    throw new Error("stat chart type renders via StatTiles rather than ECharts");
  }

  const unitSuffix = formatUnitSuffix(spec.unit);
  const baseTextStyle = {
    color: palette.textPrimary,
    fontFamily: 'system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
  };
  const axisLabelStyle = { color: palette.textSecondary, fontSize: 11.5 };
  const axisLineStyle = { lineStyle: { color: palette.borderHairline } };
  const splitLineStyle = { lineStyle: { color: palette.borderHairline, type: "dashed" } };

  const baseTooltip = {
    renderMode: "richText",
    backgroundColor: palette.surfaceCard,
    borderColor: palette.borderHairline,
    borderWidth: 1,
    textStyle: { color: palette.textPrimary, fontSize: 12 },
  };

  const compactLegend = {
    bottom: 0,
    itemWidth: 10,
    itemHeight: 8,
    itemGap: 10,
    textStyle: { color: palette.textSecondary, fontSize: 11.5 },
  };

  const titleOption = spec.title
    ? {
        text: spec.title,
        ...(spec.subtitle ? { subtext: spec.subtitle } : {}),
        left: 0,
        top: 0,
        itemGap: 3,
        textStyle: { color: palette.textPrimary, fontSize: 13, fontWeight: 600 },
        subtextStyle: { color: palette.textSecondary, fontSize: 11.5 },
      }
    : undefined;

  const topGridOffset = spec.title ? (spec.subtitle ? 42 : 28) : 8;
  const cartesianTopOffset =
    spec.title && spec.unit ? topGridOffset + 12 : topGridOffset;

  switch (spec.type) {
    case "hbar": {
      const data = spec.data ?? [];
      const hasHighlight = data.some((d) => d.highlight === true);
      const maxLabelLen = data.reduce(
        (acc, d) => Math.max(acc, `${d.value}${unitSuffix}`.length),
        0,
      );
      const rightPad = Math.max(64, Math.min(140, Math.ceil(maxLabelLen * 7.2) + 12));
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "axis", axisPointer: { type: "none" } },
        grid: {
          left: 4,
          right: rightPad,
          top: topGridOffset,
          bottom: 4,
          containLabel: true,
        },
        xAxis: {
          type: "value",
          show: false,
        },
        yAxis: {
          type: "category",
          inverse: true,
          data: data.map((d) => d.label),
          axisLine: { show: false },
          axisTick: { show: false },
          axisLabel: { color: palette.textPrimary, fontSize: 12 },
        },
        series: [
          {
            type: "bar",
            barMaxWidth: 15,
            data: data.map((d, idx) => ({
              value: d.value,
              itemStyle: {
                color: hasHighlight
                  ? d.highlight
                    ? palette.accent
                    : palette.neutral
                  : palette.categorical[idx % palette.categorical.length],
                borderRadius: [0, 4, 4, 0],
              },
            })),
            label: {
              show: true,
              position: "right",
              color: palette.textPrimary,
              fontSize: 11.5,
              fontWeight: 500,
              formatter: `{c}${unitSuffix}`,
            },
          },
        ],
      };
    }

    case "bar": {
      if (spec.categories && spec.series) {
        return buildMultiSeriesCartesianOption(spec, "bar", palette, {
          baseTextStyle,
          axisLabelStyle,
          axisLineStyle,
          splitLineStyle,
          baseTooltip,
          compactLegend,
          titleOption,
          topGridOffset: cartesianTopOffset,
        });
      }
      const data = spec.data ?? [];
      const hasHighlight = data.some((d) => d.highlight === true);
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "axis", axisPointer: { type: "shadow" } },
        grid: { left: 8, right: 12, top: cartesianTopOffset, bottom: 14, containLabel: true },
        xAxis: {
          type: "category",
          data: data.map((d) => d.label),
          axisLine: axisLineStyle,
          axisTick: { show: false },
          axisLabel: axisLabelStyle,
        },
        yAxis: {
          type: "value",
          name: spec.unit,
          nameGap: 8,
          nameTextStyle: axisLabelStyle,
          axisLabel: axisLabelStyle,
          splitLine: splitLineStyle,
        },
        series: [
          {
            type: "bar",
            barMaxWidth: 28,
            data: data.map((d, idx) => ({
              value: d.value,
              itemStyle: {
                color: hasHighlight
                  ? d.highlight
                    ? palette.accent
                    : palette.neutral
                  : palette.categorical[idx % palette.categorical.length],
                borderRadius: [4, 4, 0, 0],
              },
            })),
          },
        ],
      };
    }

    case "line":
    case "area":
      return buildMultiSeriesCartesianOption(spec, "line", palette, {
        baseTextStyle,
        axisLabelStyle,
        axisLineStyle,
        splitLineStyle,
        baseTooltip,
        compactLegend,
        titleOption,
        topGridOffset: cartesianTopOffset,
        area: spec.type === "area",
      });

    case "pie":
    case "donut": {
      const data = spec.data ?? [];
      const hasHighlight = data.some((d) => d.highlight === true);
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "item", formatter: `{b}: {c}${unitSuffix} ({d}%)` },
        legend: compactLegend,
        series: [
          {
            type: "pie",
            radius: spec.type === "donut" ? ["44%", "68%"] : "64%",
            center: ["50%", spec.title ? "49%" : "45%"],
            label: { color: palette.textPrimary, fontSize: 11.5 },
            itemStyle: {
              borderColor: palette.surfaceCard,
              borderWidth: 2,
              borderRadius: 4,
            },
            data: data.map((d, idx) => ({
              name: d.label,
              value: d.value,
              itemStyle: {
                color: hasHighlight
                  ? d.highlight
                    ? palette.accent
                    : palette.neutral
                  : palette.categorical[idx % palette.categorical.length],
              },
            })),
          },
        ],
      };
    }

    case "scatter": {
      const points = spec.points ?? [];
      const hasHighlight = points.some((p) => p.highlight === true);
      const groups = new Map<string, ScatterPoint[]>();
      for (const pt of points) {
        const key = pt.group?.trim() || "Series";
        const list = groups.get(key) ?? [];
        list.push(pt);
        groups.set(key, list);
      }
      const groupEntries = Array.from(groups.entries());
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "item" },
        ...(groupEntries.length > 1 ? { legend: compactLegend } : {}),
        grid: {
          left: 10,
          right: 16,
          top: topGridOffset,
          bottom: groupEntries.length > 1 ? 28 : 18,
          containLabel: true,
        },
        xAxis: {
          type: "value",
          name: spec.xLabel,
          nameLocation: "middle",
          nameGap: 18,
          nameTextStyle: axisLabelStyle,
          axisLine: axisLineStyle,
          axisLabel: axisLabelStyle,
          splitLine: splitLineStyle,
        },
        yAxis: {
          type: "value",
          name: spec.yLabel,
          nameGap: 8,
          nameTextStyle: axisLabelStyle,
          axisLine: axisLineStyle,
          axisLabel: axisLabelStyle,
          splitLine: splitLineStyle,
        },
        series: groupEntries.map(([groupName, pts], gIdx) => ({
          name: groupName,
          type: "scatter",
          symbolSize: 8,
          data: pts.map((p) => ({
            name: p.label ?? groupName,
            value: [p.x, p.y],
            itemStyle: {
              color: hasHighlight
                ? p.highlight
                  ? palette.accent
                  : palette.neutral
                : palette.categorical[gIdx % palette.categorical.length],
            },
          })),
        })),
      };
    }

    case "radar": {
      const indicators = spec.indicators ?? [];
      const series = spec.series ?? [];
      const hasHighlight = series.some((s) => s.highlight === true);
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "item" },
        legend: compactLegend,
        radar: {
          center: ["50%", spec.title ? "50%" : "46%"],
          radius: "60%",
          indicator: indicators.map((ind) => ({ name: ind.name, max: ind.max })),
          axisName: { color: palette.textSecondary, fontSize: 11.5 },
          splitLine: { lineStyle: { color: palette.borderHairline } },
          axisLine: { lineStyle: { color: palette.borderHairline } },
          splitArea: { show: false },
        },
        series: [
          {
            type: "radar",
            data: series.map((s, idx) => {
              const color = hasHighlight
                ? s.highlight
                  ? palette.accent
                  : palette.neutral
                : palette.categorical[idx % palette.categorical.length];
              return {
                name: s.name,
                value: s.values,
                lineStyle: { color, width: 2 },
                itemStyle: { color },
                areaStyle: { color, opacity: 0.16 },
              };
            }),
          },
        ],
      };
    }

    case "funnel": {
      const data = spec.data ?? [];
      const hasHighlight = data.some((d) => d.highlight === true);
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "item", formatter: `{b}: {c}${unitSuffix}` },
        series: [
          {
            type: "funnel",
            left: "8%",
            width: "84%",
            top: topGridOffset,
            bottom: 8,
            sort: "descending",
            gap: 3,
            label: { show: true, position: "inside", color: palette.surfaceCard, fontSize: 11.5 },
            data: data.map((d, idx) => ({
              name: d.label,
              value: d.value,
              itemStyle: {
                color: hasHighlight
                  ? d.highlight
                    ? palette.accent
                    : palette.neutral
                  : palette.categorical[idx % palette.categorical.length],
                borderWidth: 0,
              },
            })),
          },
        ],
      };
    }

    case "gauge": {
      const min = spec.min ?? 0;
      const max = spec.max ?? 100;
      const value = spec.value ?? 0;
      return {
        animationDuration: 300,
        textStyle: baseTextStyle,
        ...(titleOption ? { title: titleOption } : {}),
        tooltip: { ...baseTooltip, trigger: "item" },
        series: [
          {
            type: "gauge",
            center: ["50%", spec.title ? "62%" : "56%"],
            radius: "84%",
            min,
            max,
            progress: { show: true, width: 12, itemStyle: { color: palette.accent } },
            axisLine: { lineStyle: { width: 12, color: [[1, palette.neutral]] } },
            axisTick: { show: false },
            splitLine: { length: 6, lineStyle: { color: palette.borderHairline } },
            axisLabel: { color: palette.textSecondary, fontSize: 10.5, distance: 15 },
            pointer: { itemStyle: { color: palette.accent } },
            title: { color: palette.textSecondary, fontSize: 11.5, offsetCenter: [0, "70%"] },
            detail: {
              valueAnimation: true,
              color: palette.textPrimary,
              fontSize: 19,
              fontWeight: 600,
              formatter: `{value}${unitSuffix}`,
              offsetCenter: [0, "40%"],
            },
            data: [{ value, name: spec.label ?? "" }],
          },
        ],
      };
    }
  }
}

function buildMultiSeriesCartesianOption(
  spec: ChartSpec,
  seriesType: "bar" | "line",
  palette: ChartThemePalette,
  shared: {
    baseTextStyle: Record<string, unknown>;
    axisLabelStyle: Record<string, unknown>;
    axisLineStyle: Record<string, unknown>;
    splitLineStyle: Record<string, unknown>;
    baseTooltip: Record<string, unknown>;
    compactLegend: Record<string, unknown>;
    titleOption?: Record<string, unknown>;
    topGridOffset: number;
    area?: boolean;
  },
): Record<string, unknown> {
  const categories = spec.categories ?? [];
  const series = spec.series ?? [];
  const anyHighlight = series.some(
    (s) => s.highlight === true || (s.highlightIndexes && s.highlightIndexes.length > 0),
  );

  return {
    animationDuration: 300,
    textStyle: shared.baseTextStyle,
    ...(shared.titleOption ? { title: shared.titleOption } : {}),
    tooltip: {
      ...shared.baseTooltip,
      trigger: "axis",
      axisPointer: { type: seriesType === "bar" ? "shadow" : "line" },
    },
    legend: shared.compactLegend,
    grid: {
      left: 8,
      right: 12,
      top: shared.topGridOffset,
      bottom: 24,
      containLabel: true,
    },
    xAxis: {
      type: "category",
      boundaryGap: seriesType === "bar",
      data: categories,
      axisLine: shared.axisLineStyle,
      axisTick: { show: false },
      axisLabel: shared.axisLabelStyle,
    },
    yAxis: {
      type: "value",
      name: spec.unit,
      nameGap: 8,
      nameTextStyle: shared.axisLabelStyle,
      axisLabel: shared.axisLabelStyle,
      splitLine: shared.splitLineStyle,
    },
    series: series.map((s, sIdx) => {
      const baseColor = anyHighlight
        ? s.highlight
          ? palette.accent
          : palette.neutral
        : palette.categorical[sIdx % palette.categorical.length];
      const highlightSet = new Set(s.highlightIndexes ?? []);
      const points = s.values.map((v, dIdx) =>
        highlightSet.has(dIdx)
          ? { value: v, itemStyle: { color: palette.accent } }
          : v,
      );

      return {
        name: s.name,
        type: seriesType,
        ...(spec.stack ? { stack: "total" } : {}),
        ...(seriesType === "bar"
          ? { barMaxWidth: 24, itemStyle: { color: baseColor, borderRadius: [4, 4, 0, 0] } }
          : {
              smooth: true,
              symbolSize: 5,
              itemStyle: { color: baseColor },
              lineStyle: { color: baseColor, width: 2 },
              ...(shared.area ? { areaStyle: { color: baseColor, opacity: 0.18 } } : {}),
            }),
        data: points,
      };
    }),
  };
}
