/**
 * Lazy-loaded ECharts runtime boundary (tree-shaken core + SVG renderer).
 * Always imported via dynamic `import("./echartsRuntime")` so ECharts stays in
 * its own `echarts-vendor` chunk and never enters the initial bundle.
 */

import { init, use, type ECharts } from "echarts/core";
import {
  BarChart,
  FunnelChart,
  GaugeChart,
  LineChart,
  PieChart,
  RadarChart,
  ScatterChart,
} from "echarts/charts";
import {
  DatasetComponent,
  GridComponent,
  LegendComponent,
  TitleComponent,
  TooltipComponent,
} from "echarts/components";
import { SVGRenderer } from "echarts/renderers";

let registered = false;

function ensureRegistered(): void {
  if (registered) return;
  use([
    BarChart,
    LineChart,
    PieChart,
    ScatterChart,
    RadarChart,
    FunnelChart,
    GaugeChart,
    GridComponent,
    TooltipComponent,
    LegendComponent,
    TitleComponent,
    DatasetComponent,
    SVGRenderer,
  ]);
  registered = true;
}

export type { ECharts };

export function createSvgChart(container: HTMLElement): ECharts {
  ensureRegistered();
  return init(container, undefined, { renderer: "svg" });
}
