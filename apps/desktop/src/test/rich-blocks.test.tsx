import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChartBlock } from "../features/rich/ChartBlock";
import { DataTableBlock } from "../features/rich/DataTableBlock";
import { readChartThemePalette } from "../features/rich/echartsTheme";
import { StatTiles } from "../features/rich/StatTiles";
import { RICH_MESSAGES } from "../i18n/rich";
import { applyThemeToDocument } from "../lib/theme";

const mockSetOption = vi.fn();
const mockResize = vi.fn();
const mockDispose = vi.fn();

vi.mock("../features/rich/echartsRuntime", () => ({
  createSvgChart: vi.fn((container: HTMLElement) => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("data-testid", "mock-echarts-svg");
    container.appendChild(svg);
    return {
      setOption: mockSetOption,
      resize: mockResize,
      dispose: mockDispose,
    };
  }),
}));

describe("Spec 016 Tasks 3.1 & 3.2 — ChartBlock, DataTableBlock & StatTiles", () => {
  it("renders ChartBlock, redraws on theme/accent change without remount, and prevents HTML injection in labels", async () => {
    mockSetOption.mockClear();
    const xssFlag = { triggered: false };
    (window as unknown as Record<string, unknown>).__XSS_TEST__ = () => {
      xssFlag.triggered = true;
    };

    const source = JSON.stringify({
      type: "hbar",
      unit: "GB",
      data: [
        { label: '<img src=x onerror="window.__XSS_TEST__()">', value: 128, highlight: true },
        { label: "Mac mini", value: 64 },
      ],
    });

    applyThemeToDocument({
      appearance: "light",
      accent: "blue",
      glassDisabled: false,
      glassBackend: "css-fallback",
      locale: "zh-CN",
    });

    const { container, unmount } = render(<ChartBlock source={source} locale="zh-CN" />);

    // Untitled chart generates an accessible summary label automatically
    const imgRegion = screen.getByRole("img", { name: "hbar chart (2 items)" });
    expect(imgRegion).toBeInTheDocument();

    await waitFor(() => {
      expect(mockSetOption).toHaveBeenCalledTimes(1);
    });

    const firstOption = mockSetOption.mock.calls[0]![0] as Record<string, unknown>;
    expect((firstOption.tooltip as Record<string, unknown>).renderMode).toBe("richText");
    expect(container.querySelector("img")).toBeNull();
    expect(xssFlag.triggered).toBe(false);

    // Switching theme & accent redraws in-place via setOption(..., true)
    applyThemeToDocument({
      appearance: "dark",
      accent: "purple",
      glassDisabled: false,
      glassBackend: "css-fallback",
      locale: "zh-CN",
    });

    await waitFor(() => {
      expect(mockSetOption.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(mockSetOption.mock.calls[mockSetOption.mock.calls.length - 1]![1]).toBe(true);

    unmount();
    expect(mockDispose).toHaveBeenCalled();
  });

  it("degrades invalid chart JSON and native ECharts option to source view", () => {
    render(<ChartBlock source="{broken json" locale="zh-CN" />);
    expect(screen.getByTestId("rich-chart-fallback")).toBeInTheDocument();
    expect(screen.getByText("图表数据无法解析")).toBeInTheDocument();
    expect(screen.getByText("{broken json")).toBeInTheDocument();
  });

  it("delegates stat chart type to StatTiles with semantic delta tones", () => {
    const source = JSON.stringify({
      type: "stat",
      title: "本周关键指标",
      items: [
        { label: "活跃工作流", value: 18, unit: "个", delta: 3, deltaTone: "auto", note: "较上周" },
        { label: "异常率", value: "0.4%", delta: -0.2, deltaTone: "negative" },
      ],
    });
    render(<ChartBlock source={source} locale="zh-CN" />);
    expect(screen.getByTestId("rich-stat-tiles")).toBeInTheDocument();
    expect(screen.getByText("活跃工作流")).toBeInTheDocument();
    expect(screen.getByText("+3")).toHaveAttribute("data-tone", "positive");
    expect(screen.getByText("-0.2")).toHaveAttribute("data-tone", "negative");

    render(
      <StatTiles
        items={[{ label: "Uptime", value: 99.9, unit: "%", delta: 0, deltaTone: "auto" }]}
      />,
    );
    expect(screen.getByText("Uptime")).toBeInTheDocument();
  });

  it("renders all 8 DataTableBlock cell types including zero-total and over-budget ratios", () => {
    const tableSource = JSON.stringify({
      title: "周报摘要",
      columns: [
        { key: "name", label: "工作流", type: "text" },
        { key: "count", label: "次数", type: "number" },
        { key: "cost", label: "费用", type: "currency", currency: "CNY" },
        { key: "rate", label: "成功率", type: "percent" },
        { key: "progress", label: "进度", type: "progress" },
        { key: "budget", label: "已用 / 预算", type: "ratio", currency: "CNY" },
        { key: "delta", label: "环比", type: "delta", unit: "%" },
        { key: "status", label: "状态", type: "badge" },
      ],
      rows: [
        {
          name: "正常项目",
          count: 1200,
          cost: 5000,
          rate: 98,
          progress: 92,
          budget: [18400, 20000],
          delta: 4.5,
          status: { text: "正常", tone: "success" },
        },
        {
          name: "超支项目",
          count: 300,
          cost: 8000,
          rate: 76,
          progress: { value: 38, tone: "warning" },
          budget: [24500, 20000],
          delta: -3.2,
          status: { text: "超预算", tone: "danger" },
        },
        {
          name: "零预算项目",
          count: 10,
          cost: 3200,
          rate: 100,
          progress: 50,
          budget: [3200, 0],
          delta: 0,
          status: "待审批",
        },
      ],
      footnote: "统计口径：本周一至周五",
    });

    const { container } = render(<DataTableBlock source={tableSource} locale="zh-CN" />);
    expect(screen.getByTestId("rich-datatable-block")).toBeInTheDocument();
    expect(screen.getByText("周报摘要")).toBeInTheDocument();
    expect(screen.getByText("正常")).toBeInTheDocument();
    expect(screen.getByText("超预算")).toBeInTheDocument();
    expect(screen.getByText("待审批")).toBeInTheDocument();
    expect(screen.getByText("+4.5%")).toHaveAttribute("data-tone", "positive");
    expect(screen.getByText("-3.2%")).toHaveAttribute("data-tone", "negative");

    // Progress bars carry ARIA attributes and visible percentages
    const bars = screen.getAllByRole("progressbar");
    expect(bars).toHaveLength(3);
    expect(bars[0]).toHaveAttribute("aria-valuenow", "92");

    // Over-budget ratio marks used value with danger attribute
    const overEl = container.querySelector('[data-over-budget="true"]');
    expect(overEl).not.toBeNull();
    expect(overEl?.textContent).toContain("24,500");

    // Zero-total ratio renders only used value (no "/")
    const zeroRow = screen.getByText("零预算项目").closest("tr")!;
    const ratioCell = zeroRow.querySelectorAll("td")[5]!;
    expect(ratioCell.textContent).not.toContain("/");
    expect(ratioCell.textContent).toContain("3,200");

    // Scroll wrapper exists for wide tables
    expect(container.querySelector(".bs-dt-scroll")).not.toBeNull();
    expect(screen.getByText("统计口径：本周一至周五")).toBeInTheDocument();
  });

  it("degrades invalid datatable JSON to source fallback", () => {
    render(<DataTableBlock source='{"columns":[]}' locale="en-US" />);
    expect(screen.getByTestId("rich-table-fallback")).toBeInTheDocument();
    expect(screen.getByText("Unable to parse table data")).toBeInTheDocument();
  });

  it("keeps rich i18n zh-CN and en-US keys 100% symmetric", () => {
    expect(Object.keys(RICH_MESSAGES["zh-CN"]).sort()).toEqual(
      Object.keys(RICH_MESSAGES["en-US"]).sort(),
    );
  });

  it("promotes monochrome black UI accent to vivid chart colors and assigns colorful stat tile slots", () => {
    applyThemeToDocument({
      appearance: "light",
      accent: "black",
      glassDisabled: false,
      glassBackend: "css-fallback",
      locale: "zh-CN",
    });
    document.documentElement.style.setProperty("--accent", "#171717");

    const lightPalette = readChartThemePalette(document.documentElement);
    expect(lightPalette.accent).toBe("#2563EB");
    expect(lightPalette.categorical[0]).toBe("#2563EB");
    expect(lightPalette.categorical.length).toBeGreaterThanOrEqual(6);

    applyThemeToDocument({
      appearance: "dark",
      accent: "black",
      glassDisabled: false,
      glassBackend: "css-fallback",
      locale: "zh-CN",
    });
    document.documentElement.style.setProperty("--accent", "#f5f5f5");
    const darkPalette = readChartThemePalette(document.documentElement);
    expect(darkPalette.accent).toBe("#60A5FA");

    render(
      <StatTiles
        title="今日 Token 用量概览"
        items={[
          { label: "总消耗", value: "1.52M", unit: "tokens" },
          { label: "活跃机器人", value: 11, unit: "个" },
          { label: "较昨日", value: "+18%", delta: "+18%", deltaTone: "positive" },
          { label: "超时率", value: "0.8%", delta: "-0.3%", deltaTone: "negative" },
        ]}
      />,
    );
    const tiles = screen.getAllByTestId("rich-stat-tile");
    expect(tiles[0]).toHaveAttribute("data-color-slot", "blue");
    expect(tiles[1]).toHaveAttribute("data-color-slot", "emerald");
    expect(tiles[2]).toHaveAttribute("data-color-slot", "violet");
    expect(tiles[3]).toHaveAttribute("data-color-slot", "rose");

    document.documentElement.style.removeProperty("--accent");
  });
});
