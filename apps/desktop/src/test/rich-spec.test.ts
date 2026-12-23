// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readdirSync, readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  buildChartAriaLabel,
  buildEChartsOption,
  computeChartHeight,
  DEFAULT_CHART_PALETTE,
  parseChartSpec,
  parseDataTableSpec,
  stripTrailingCommas,
  type ChartSpec,
  type ChartType,
} from "../features/rich/richSpec";

declare const __dirname: string;

const SAMPLES_DIR: string = resolve(
  __dirname,
  "../../../../specs/016-对话富文本图表与HTML渲染/docs/samples",
);

describe("richSpec shared samples and option snapshots", () => {
  it("parses all shared chart and datatable samples cleanly", () => {
    const files: string[] = (readdirSync(SAMPLES_DIR) as string[]).sort();
    const chartFiles = files.filter((f) => f.startsWith("chart-") && f.endsWith(".json"));
    const tableFiles = files.filter((f) => f.startsWith("datatable-") && f.endsWith(".json"));
    const jsoncFiles = files.filter((f) => f.endsWith(".jsonc"));

    expect(chartFiles.length).toBeGreaterThanOrEqual(12);
    expect(tableFiles.length).toBeGreaterThanOrEqual(2);
    expect(jsoncFiles.length).toBeGreaterThanOrEqual(1);

    const coveredTypes = new Set<ChartType>();

    for (const file of chartFiles) {
      const raw: string = readFileSync(resolve(SAMPLES_DIR, file), "utf-8");
      const result = parseChartSpec(raw);
      expect(result.ok, `failed to parse ${file}: ${result.ok ? "" : result.error}`).toBe(true);
      if (!result.ok) continue;

      coveredTypes.add(result.spec.type);
      expect(buildChartAriaLabel(result.spec).length).toBeGreaterThan(0);

      if (result.spec.type !== "stat") {
        const option = buildEChartsOption(result.spec, DEFAULT_CHART_PALETTE);
        // Every chart tooltip enforces richText rendering (no raw HTML injection).
        expect((option.tooltip as Record<string, unknown>).renderMode).toBe("richText");
        expect(option).toMatchSnapshot(`chart-option:${file}`);
      } else {
        expect(result.spec.items).toMatchSnapshot(`stat-items:${file}`);
      }
    }

    // All 10 ECharts types + stat must be covered.
    expect(coveredTypes.size).toBe(11);

    for (const file of tableFiles) {
      const raw: string = readFileSync(resolve(SAMPLES_DIR, file), "utf-8");
      const result = parseDataTableSpec(raw);
      expect(result.ok, `failed to parse ${file}: ${result.ok ? "" : result.error}`).toBe(true);
    }

    for (const file of jsoncFiles) {
      const raw: string = readFileSync(resolve(SAMPLES_DIR, file), "utf-8");
      const result = parseChartSpec(raw);
      expect(result.ok).toBe(true);
    }
  });

  it("enforces highlight precedence: datum highlightIndexes override series color", () => {
    const raw: string = readFileSync(resolve(SAMPLES_DIR, "chart-bar-multi.json"), "utf-8");
    const parsed = parseChartSpec(raw);
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) return;

    const option = buildEChartsOption(parsed.spec, DEFAULT_CHART_PALETTE);
    const series = option.series as Array<{
      itemStyle: { color: string };
      data: Array<number | { value: number; itemStyle: { color: string } }>;
    }>;
    // Because highlightIndexes is set, non-highlighted series fall back to neutral
    expect(series[0]!.itemStyle.color).toBe(DEFAULT_CHART_PALETTE.neutral);
    expect(series[1]!.itemStyle.color).toBe(DEFAULT_CHART_PALETTE.neutral);
    // Highlighted datum at index 3 uses accent color
    expect(series[0]!.data[3]).toEqual({
      value: 45,
      itemStyle: { color: DEFAULT_CHART_PALETTE.accent },
    });
  });

  it("grows hbar height with item count without the 640px cap while clamping others", () => {
    const manyItems: ChartSpec = {
      type: "hbar",
      data: Array.from({ length: 28 }, (_, i) => ({ label: `Item ${i}`, value: i + 1 })),
    };
    expect(computeChartHeight(manyItems)).toBeGreaterThan(640);

    const tallBar: ChartSpec = {
      type: "bar",
      height: 1200,
      data: [{ label: "A", value: 1 }],
    };
    expect(computeChartHeight(tallBar)).toBe(640);

    const shortBar: ChartSpec = {
      type: "bar",
      height: 50,
      data: [{ label: "A", value: 1 }],
    };
    expect(computeChartHeight(shortBar)).toBe(160);
  });

  it("rejects native ECharts option, mismatched series lengths, and duplicate table keys", () => {
    const nativeOpt = parseChartSpec({
      type: "bar",
      data: [{ label: "A", value: 1 }],
      option: { xAxis: {} },
    });
    expect(nativeOpt.ok).toBe(false);

    const badLine = parseChartSpec({
      type: "line",
      categories: ["A", "B", "C"],
      series: [{ name: "S1", values: [1, 2] }],
    });
    expect(badLine.ok).toBe(false);

    const badRadar = parseChartSpec({
      type: "radar",
      indicators: [
        { name: "X", max: 100 },
        { name: "Y", max: 100 },
      ],
      series: [{ name: "S1", values: [50] }],
    });
    expect(badRadar.ok).toBe(false);

    const dupCols = parseDataTableSpec({
      columns: [
        { key: "k", label: "A" },
        { key: "k", label: "B" },
      ],
      rows: [],
    });
    expect(dupCols.ok).toBe(false);

    const badRatio = parseDataTableSpec({
      columns: [{ key: "r", label: "Ratio", type: "ratio" }],
      rows: [{ r: [10] }],
    });
    expect(badRatio.ok).toBe(false);
  });

  it("strips trailing commas without touching commas inside JSON strings", () => {
    const raw = '{"a": "hello, }", "b": [1, 2,],}';
    expect(JSON.parse(stripTrailingCommas(raw))).toEqual({ a: "hello, }", b: [1, 2] });
  });

  it("normalizes synonym and unknown deltaTone/badge/progress tones instead of failing", () => {
    const statRes = parseChartSpec({
      type: "stat",
      title: "今日 Token 用量",
      items: [
        { label: "总 Tokens", value: 2317000, delta: "+51.9%", deltaTone: "warning" },
        { label: "调用次数", value: 95, delta: "+12", deltaTone: "up" },
        { label: "缓存命中", value: "42%", delta: "0", deltaTone: "info" },
        { label: "推理", value: 14432, delta: null, deltaTone: "custom-unknown" },
        { label: "均耗", value: 24389, deltaTone: null },
      ],
    });
    expect(statRes.ok).toBe(true);
    if (!statRes.ok) return;
    expect(statRes.spec.items?.map((it) => it.deltaTone)).toEqual([
      "negative",
      "positive",
      "neutral",
      undefined,
      undefined,
    ]);

    const dtRes = parseDataTableSpec({
      columns: [
        { key: "name", label: "名称" },
        { key: "prog", label: "进度", type: "progress" },
        { key: "status", label: "状态", type: "badge" },
      ],
      rows: [
        {
          name: "A",
          prog: { value: 90, tone: "positive" },
          status: { text: "异常", tone: "error" },
        },
        {
          name: "B",
          prog: { value: 40, tone: "unknown-color" },
          status: { text: "提醒", tone: "warn" },
        },
      ],
    });
    expect(dtRes.ok).toBe(true);
    if (!dtRes.ok) return;
    expect(dtRes.spec.rows[0]).toEqual({
      name: "A",
      prog: { value: 90, tone: "success" },
      status: { text: "异常", tone: "danger" },
    });
    expect(dtRes.spec.rows[1]).toEqual({
      name: "B",
      prog: { value: 40 },
      status: { text: "提醒", tone: "warning" },
    });
  });

  it("expands hbar right grid padding for long value+unit labels", () => {
    const option = buildEChartsOption(
      {
        type: "hbar",
        unit: "K tokens",
        data: [{ label: "雪兔", value: 772.2, highlight: true }],
      },
      DEFAULT_CHART_PALETTE,
    );
    const grid = option.grid as { right: number };
    expect(grid.right).toBeGreaterThanOrEqual(105);
  });
});
