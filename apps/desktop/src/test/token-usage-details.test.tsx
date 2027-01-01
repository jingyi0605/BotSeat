import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { EnterpriseUsageSection, ModelSection } from "../features/settings/ModelSection";
import {
  TokenUsageDetailsModal,
  formatUsageBucketAxisLabel,
  formatUsageBucketDetailLabel,
  formatUsageBucketLabel,
  formatUsagePercent,
  formatUsageTokens,
  getLocalTzOffsetMinutes,
  selectAxisTickIndices,
} from "../features/settings/TokenUsageDetailsModal";
import type { WorkspaceApi } from "../lib/api-client";
import type { PersonalTokenUsageDetailsView } from "../lib/types";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("token usage formatting helpers", () => {
  it("converts JS west-positive timezone offset to backend east-positive minutes", () => {
    const utcPlus8 = { getTimezoneOffset: () => -480 } as Date;
    const utcMinus5 = { getTimezoneOffset: () => 300 } as Date;
    const utcZero = { getTimezoneOffset: () => 0 } as Date;

    expect(getLocalTzOffsetMinutes(utcPlus8)).toBe(480);
    expect(getLocalTzOffsetMinutes(utcMinus5)).toBe(-300);
    expect(Object.is(getLocalTzOffsetMinutes(utcZero), 0)).toBe(true);
  });

  it("distinguishes zero invocations from unknown token counts", () => {
    expect(formatUsageTokens(null, 0, "未知", 0)).toBe("0");
    expect(formatUsageTokens(undefined, 0, "未知")).toBe("0");
    expect(formatUsageTokens(null, 3, "未知", 0)).toBe("未知");
    expect(formatUsageTokens(15_400, 5, "未知", 5)).toBe("15.4K");
  });

  it("formats cache hit rate and reasoning share safely", () => {
    expect(formatUsagePercent(16_257_920, 21_608_485, 424, 424)).toBe("75.2%");
    expect(formatUsagePercent(206_691, 389_751, 424, 424)).toBe("53.0%");
    expect(formatUsagePercent(0, 10_000, 3, 3)).toBe("0%");
    expect(formatUsagePercent(10_000, 10_000, 3, 3)).toBe("100%");
    expect(formatUsagePercent(null, 10_000, 3, 3)).toBeNull();
    expect(formatUsagePercent(1_000, 0, 3, 3)).toBeNull();
    expect(formatUsagePercent(1_000, 10_000, 0, 0)).toBeNull();
    expect(formatUsagePercent(1_000, 10_000, 3, 0)).toBeNull();
  });

  it("formats hourly, daily, and monthly buckets cleanly", () => {
    expect(formatUsageBucketLabel("2026-12-25T09:00", "hour")).toBe("09:00 – 10:00");
    expect(formatUsageBucketLabel("2026-12-25T23:00", "hour")).toBe("23:00 – 24:00");
    expect(formatUsageBucketDetailLabel("2026-12-25T09:00", "hour")).toBe(
      "2026-12-25 09:00–10:00",
    );
    expect(formatUsageBucketAxisLabel("2026-12-25T09:00", "hour")).toBe("09:00");

    expect(formatUsageBucketLabel("2026-12-25", "day")).toBe("2026-12-25");
    expect(formatUsageBucketAxisLabel("2026-12-25", "day")).toBe("12/25");

    expect(formatUsageBucketLabel("2026-12", "month")).toBe("2026-12");
    expect(formatUsageBucketAxisLabel("2026-12", "month")).toBe("2026-12");

    expect(selectAxisTickIndices(30, 5)).toEqual([0, 7, 15, 22, 29]);
    expect(selectAxisTickIndices(4, 5)).toEqual([0, 1, 2, 3]);
  });
});

function buildDailyBackendPayload(): PersonalTokenUsageDetailsView {
  const byPeriod: PersonalTokenUsageDetailsView["byPeriod"] = [];
  for (let day = 1; day <= 28; day += 1) {
    byPeriod.push({
      bucket: `2026-11-${String(day).padStart(2, "0")}`,
      invocationCount: 0,
      knownInvocationCount: 0,
      unknownInvocationCount: 0,
      totalTokens: null,
      inputTokens: null,
      outputTokens: null,
    });
  }
  byPeriod.push(
    {
      bucket: "2026-11-29",
      invocationCount: 3,
      knownInvocationCount: 0,
      unknownInvocationCount: 3,
      totalTokens: null,
      inputTokens: null,
      outputTokens: null,
    },
    {
      bucket: "2026-11-30",
      invocationCount: 12,
      knownInvocationCount: 10,
      unknownInvocationCount: 2,
      totalTokens: 120_000,
      inputTokens: 90_000,
      outputTokens: 30_000,
    },
  );

  return {
    spaceMode: "personal",
    period: "30d",
    granularity: "day",
    tzOffsetMinutes: 480,
    summary: {
      status: "partial",
      invocationCount: 15,
      knownInvocationCount: 10,
      unknownInvocationCount: 5,
      totalTokens: 120_000,
      inputTokens: 90_000,
      outputTokens: 30_000,
    },
    byPeriod,
    byModel: [
      {
        providerId: "openai",
        modelId: "gpt-5.2",
        invocationCount: 15,
        knownInvocationCount: 10,
        unknownInvocationCount: 5,
        totalTokens: 120_000,
        inputTokens: 90_000,
        outputTokens: 30_000,
      },
    ],
    byBot: [
      {
        botId: "__system__",
        botName: "System",
        deleted: false,
        invocationCount: 5,
        knownInvocationCount: 5,
        unknownInvocationCount: 0,
        totalTokens: 20_000,
        inputTokens: 15_000,
        outputTokens: 5_000,
      },
      {
        botId: "bot-1",
        botName: "雪兔",
        deleted: true,
        invocationCount: 10,
        knownInvocationCount: 5,
        unknownInvocationCount: 5,
        totalTokens: 100_000,
        inputTokens: 75_000,
        outputTokens: 25_000,
      },
    ],
    byTaskType: [
      {
        taskType: "routine",
        invocationCount: 0,
        knownInvocationCount: 0,
        unknownInvocationCount: 0,
        totalTokens: null,
        inputTokens: null,
        outputTokens: null,
      },
      {
        taskType: "chat",
        invocationCount: 15,
        knownInvocationCount: 10,
        unknownInvocationCount: 5,
        totalTokens: 120_000,
        inputTokens: 90_000,
        outputTokens: 30_000,
      },
    ],
  };
}

describe("TokenUsageDetailsModal", () => {
  it("renders empty banner when backend summary.status is empty", () => {
    const emptyDetails: PersonalTokenUsageDetailsView = {
      spaceMode: "personal",
      period: "30d",
      granularity: "day",
      tzOffsetMinutes: 480,
      summary: {
        status: "empty",
        invocationCount: 0,
        knownInvocationCount: 0,
        unknownInvocationCount: 0,
        totalTokens: null,
        inputTokens: null,
        outputTokens: null,
      },
      byPeriod: [
        {
          bucket: "2026-12-25",
          invocationCount: 0,
          knownInvocationCount: 0,
          unknownInvocationCount: 0,
          totalTokens: null,
          inputTokens: null,
          outputTokens: null,
        },
      ],
      byModel: [],
      byBot: [],
      byTaskType: [],
    };

    render(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="30d"
        onUsagePeriodChange={vi.fn()}
        usageTab="period"
        onUsageTabChange={vi.fn()}
        usageDetails={emptyDetails}
        usageLoading={false}
      />,
    );

    expect(screen.getByText("当前时间段暂无模型调用记录。")).toBeVisible();
    expect(screen.queryByText(/未知 \(0\)/)).toBeNull();
  });

  it("reads backend `bucket` field, hides empty days by default, and renders `0` when showing empty periods", () => {
    const details = buildDailyBackendPayload();

    render(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="30d"
        onUsagePeriodChange={vi.fn()}
        usageTab="period"
        onUsageTabChange={vi.fn()}
        usageDetails={details}
        usageLoading={false}
        providerNames={{ openai: "OpenAI" }}
      />,
    );

    const panel = screen.getByTestId("usage-period-panel");
    // Chart contains all 30 contiguous buckets
    expect(within(panel).getAllByRole("listitem")).toHaveLength(30);
    // Active days are visible immediately without scrolling past 28 empty rows
    expect(within(panel).getByText("2026-11-30")).toBeVisible();
    expect(within(panel).getByText("2026-11-29")).toBeVisible();
    expect(within(panel).queryByText("2026-11-01")).toBeNull();
    // 2026-11-29 has 3 calls with unknown tokens -> displays 未知
    expect(within(panel).getByText("未知")).toBeVisible();
    // Never renders the old broken `未知 (0)`
    expect(within(panel).queryByText(/未知 \(0\)/)).toBeNull();

    // Expanding empty periods shows 2026-11-01 with 0 tokens (not 未知)
    fireEvent.click(within(panel).getByRole("button", { name: "显示无调用时段" }));
    expect(within(panel).getByText("2026-11-01")).toBeVisible();
    expect(within(panel).getAllByText("无调用")).toHaveLength(28);
  });

  it("formats hourly buckets and renders model, bot, and taskType tabs accurately", () => {
    const details = buildDailyBackendPayload();
    const { rerender } = render(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="today"
        onUsagePeriodChange={vi.fn()}
        usageTab="period"
        onUsageTabChange={vi.fn()}
        usageDetails={{
          ...details,
          period: "today",
          granularity: "hour",
          byPeriod: [
            {
              bucket: "2026-12-25T09:00",
              invocationCount: 4,
              knownInvocationCount: 4,
              unknownInvocationCount: 0,
              totalTokens: 12_500,
              inputTokens: 10_000,
              outputTokens: 2_500,
            },
          ],
        }}
        usageLoading={false}
        providerNames={{ openai: "OpenAI" }}
      />,
    );

    expect(screen.getByText("09:00 – 10:00")).toBeVisible();

    // Model tab resolves provider display name from providerNames map
    rerender(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="30d"
        onUsagePeriodChange={vi.fn()}
        usageTab="model"
        onUsageTabChange={vi.fn()}
        usageDetails={details}
        usageLoading={false}
        providerNames={{ openai: "OpenAI" }}
      />,
    );
    expect(screen.getByText("gpt-5.2")).toBeVisible();
    expect(screen.getByText("· OpenAI")).toBeVisible();

    // Bot tab localizes __system__ and marks deleted bots
    rerender(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="30d"
        onUsagePeriodChange={vi.fn()}
        usageTab="bot"
        onUsageTabChange={vi.fn()}
        usageDetails={details}
        usageLoading={false}
      />,
    );
    expect(screen.getByText("系统后台")).toBeVisible();
    expect(screen.getByText("雪兔")).toBeVisible();
    expect(screen.getByText("已删除")).toBeVisible();

    // Task type tab renders 0 (not 未知) for zero-invocation categories
    rerender(
      <TokenUsageDetailsModal
        open
        onOpenChange={vi.fn()}
        locale="zh-CN"
        usagePeriod="30d"
        onUsagePeriodChange={vi.fn()}
        usageTab="taskType"
        onUsageTabChange={vi.fn()}
        usageDetails={details}
        usageLoading={false}
      />,
    );
    expect(screen.getByText("定时任务")).toBeVisible();
    expect(screen.getByText("无调用")).toBeVisible();
  });
});

describe("ModelSection usage request & summary card", () => {
  it("passes east-positive tzOffsetMinutes and renders 0 when summary has zero invocations", async () => {
    const getPersonalTokenUsageDetails = vi.fn().mockResolvedValue({
      spaceMode: "personal",
      period: "today",
      granularity: "hour",
      tzOffsetMinutes: getLocalTzOffsetMinutes(),
      summary: {
        status: "empty",
        invocationCount: 0,
        knownInvocationCount: 0,
        unknownInvocationCount: 0,
        totalTokens: null,
        inputTokens: null,
        outputTokens: null,
      },
      byPeriod: [],
      byModel: [],
      byBot: [],
      byTaskType: [],
    });

    const mockApi = {
      getPersonalTokenUsageDetails,
      getInferenceSettings: vi.fn().mockResolvedValue({
        providers: [],
        models: [],
        inference: null,
      }),
      getFeatureSettings: vi.fn().mockResolvedValue(null),
      getImageGenerationSettings: vi.fn().mockResolvedValue(null),
    } as unknown as WorkspaceApi;

    render(
      <ModelSection
        api={mockApi}
        locale="zh-CN"
        settings={null}
        onSettingsChange={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(getPersonalTokenUsageDetails).toHaveBeenCalledWith("today", getLocalTzOffsetMinutes());
    });

    const editor = screen.getByTestId("personal-model-editor");
    expect(within(editor).queryByText("未知")).toBeNull();
    expect(within(editor).getAllByText("0").length).toBeGreaterThanOrEqual(4);
    expect(within(editor).queryByTestId("usage-summary-cache-hit-rate")).toBeNull();
    expect(within(editor).queryByTestId("usage-summary-reasoning-rate")).toBeNull();
  });

  it("renders cache hit rate on input card and reasoning ratio on output card in both overview and details modal", async () => {
    const details: PersonalTokenUsageDetailsView = {
      spaceMode: "personal",
      period: "today",
      granularity: "hour",
      tzOffsetMinutes: getLocalTzOffsetMinutes(),
      summary: {
        status: "ready",
        invocationCount: 424,
        knownInvocationCount: 424,
        unknownInvocationCount: 0,
        totalTokens: 21_998_236,
        inputTokens: 21_608_485,
        cacheReadTokens: 16_257_920,
        outputTokens: 389_751,
        reasoningTokens: 206_691,
      },
      byPeriod: [
        {
          bucket: "2026-12-26",
          invocationCount: 94,
          knownInvocationCount: 94,
          unknownInvocationCount: 0,
          totalTokens: 13_222_107,
          inputTokens: 13_169_052,
          outputTokens: 53_055,
        },
      ],
      byModel: [],
      byBot: [],
      byTaskType: [],
    };

    const getPersonalTokenUsageDetails = vi.fn().mockResolvedValue(details);
    const mockApi = {
      getPersonalTokenUsageDetails,
      getInferenceSettings: vi.fn().mockResolvedValue({
        providers: [],
        models: [],
        inference: null,
      }),
      getFeatureSettings: vi.fn().mockResolvedValue(null),
      getImageGenerationSettings: vi.fn().mockResolvedValue(null),
    } as unknown as WorkspaceApi;

    render(
      <ModelSection
        api={mockApi}
        locale="zh-CN"
        settings={null}
        onSettingsChange={vi.fn()}
      />,
    );

    const cacheSummary = await screen.findByTestId("usage-summary-cache-hit-rate");
    expect(cacheSummary).toHaveTextContent("75.2%");
    expect(cacheSummary).toHaveAttribute("title", "缓存命中 16.26M / 21.61M");
    const reasoningSummary = screen.getByTestId("usage-summary-reasoning-rate");
    expect(reasoningSummary).toHaveTextContent("53.0%");
    expect(reasoningSummary).toHaveAttribute("title", "推理 206.7K / 389.8K");

    fireEvent.click(screen.getByRole("button", { name: "查看详情" }));

    const cacheModal = await screen.findByTestId("usage-modal-cache-hit-rate");
    expect(cacheModal).toHaveTextContent("75.2%");
    expect(cacheModal).toHaveAttribute("title", "缓存命中 16.26M / 21.61M");
    const reasoningModal = screen.getByTestId("usage-modal-reasoning-rate");
    expect(reasoningModal).toHaveTextContent("53.0%");
    expect(reasoningModal).toHaveAttribute("title", "推理 206.7K / 389.8K");
  });
});

describe("EnterpriseUsageSection per-project read-only token usage (Hub Spec 014 Req 10.3)", () => {
  it("fetches and renders caller's own KPI summary cards and per-project breakdown bars read-only in zh-CN and en-US", async () => {
    const getWorkspaceTokenUsage = vi.fn().mockResolvedValue({
      status: "ready",
      windowLabel: "current_month",
      totalTokens: 150_000,
      inputTokens: 110_000,
      outputTokens: 40_000,
      updatedAt: "2026-12-31T10:00:00Z",
    });
    const getWorkspaceProjectTokenUsage = vi.fn().mockResolvedValue({
      status: "ready",
      window: "current_month",
      projects: [
        {
          projectId: "proj-alpha",
          projectName: "Alpha Launch",
          inputTokens: 80_000,
          outputTokens: 20_000,
          totalTokens: 100_000,
        },
        {
          projectId: "proj-beta",
          projectName: "Beta Ops",
          inputTokens: 30_000,
          outputTokens: 20_000,
          totalTokens: 50_000,
        },
      ],
    });
    const mockApi = {
      getWorkspaceTokenUsage,
      getWorkspaceProjectTokenUsage,
    } as unknown as WorkspaceApi;

    const { rerender } = render(
      <EnterpriseUsageSection
        api={mockApi}
        locale="zh-CN"
        settings={null}
        policyState="active"
      />,
    );

    const container = await screen.findByTestId("enterprise-readonly-usage");
    expect(await screen.findByTestId("enterprise-project-usage-row-proj-alpha")).toHaveTextContent(
      "100K",
    );
    expect(screen.getByTestId("enterprise-project-usage-row-proj-beta")).toHaveTextContent("50K");

    // Summary KPI cards and header badges
    expect(screen.getByTestId("enterprise-usage-window-badge")).toHaveTextContent("本月");
    expect(screen.getByTestId("enterprise-usage-policy-badge")).toHaveTextContent("active");
    expect(screen.getByTestId("enterprise-usage-total")).toHaveTextContent("150K");
    expect(screen.getByTestId("enterprise-usage-input")).toHaveTextContent("110K");
    expect(screen.getByTestId("enterprise-usage-input-share")).toHaveTextContent("73.3%");
    expect(screen.getByTestId("enterprise-usage-output")).toHaveTextContent("40K");
    expect(screen.getByTestId("enterprise-usage-output-share")).toHaveTextContent("26.7%");

    // Project proportional bars & shares
    expect(screen.getByTestId("enterprise-project-usage-bar-proj-alpha")).toHaveStyle({
      width: "100%",
    });
    expect(screen.getByTestId("enterprise-project-usage-bar-proj-beta")).toHaveStyle({
      width: "50%",
    });
    expect(screen.getByTestId("enterprise-project-usage-share-proj-alpha")).toHaveTextContent(
      "66.7%",
    );
    expect(screen.getByTestId("enterprise-project-usage-share-proj-beta")).toHaveTextContent(
      "33.3%",
    );

    expect(container).toHaveTextContent("按项目拆分用量");
    expect(container).toHaveTextContent("Alpha Launch");
    expect(container).toHaveTextContent("Beta Ops");
    expect(getWorkspaceProjectTokenUsage).toHaveBeenCalledWith("current_month");
    // Strictly read-only: no text inputs, selects, or model configuration controls
    expect(within(container).queryByRole("textbox")).toBeNull();
    expect(within(container).queryByRole("combobox")).toBeNull();

    rerender(
      <EnterpriseUsageSection
        api={mockApi}
        locale="en-US"
        settings={null}
        policyState="active"
      />,
    );
    expect(screen.getByTestId("enterprise-readonly-usage")).toHaveTextContent("Usage by project");
    expect(screen.getByTestId("enterprise-usage-window-badge")).toHaveTextContent("This month");
  });

  it("falls back to unknown labels cleanly when enterprise usage data is not ready", async () => {
    const getWorkspaceTokenUsage = vi.fn().mockResolvedValue({
      status: "unknown",
      windowLabel: "custom_window",
      totalTokens: null,
      inputTokens: null,
      outputTokens: null,
      updatedAt: null,
    });
    const getWorkspaceProjectTokenUsage = vi.fn().mockResolvedValue({
      status: "unknown",
      window: "current_month",
      projects: [],
    });
    const mockApi = {
      getWorkspaceTokenUsage,
      getWorkspaceProjectTokenUsage,
    } as unknown as WorkspaceApi;

    render(
      <EnterpriseUsageSection
        api={mockApi}
        locale="zh-CN"
        settings={{
          tokenUsage: {
            status: "ready",
            periodLabel: "current_month",
            inputTokens: 99_999,
            outputTokens: 11_111,
          },
        } as unknown as Parameters<typeof EnterpriseUsageSection>[0]["settings"]}
        policyState="restricted"
      />,
    );

    const container = await screen.findByTestId("enterprise-readonly-usage");
    await waitFor(() => {
      expect(screen.getByTestId("enterprise-usage-window-badge")).toHaveTextContent(
        "custom_window",
      );
    });
    expect(screen.getByTestId("enterprise-usage-policy-badge")).toHaveTextContent("restricted");
    expect(screen.getByTestId("enterprise-usage-total")).toHaveTextContent("未知");
    expect(screen.getByTestId("enterprise-usage-input")).toHaveTextContent("未知");
    expect(screen.getByTestId("enterprise-usage-output")).toHaveTextContent("未知");
    expect(screen.queryByTestId("enterprise-usage-input-share")).toBeNull();
    expect(screen.queryByTestId("enterprise-usage-output-share")).toBeNull();
    expect(screen.getByTestId("enterprise-project-usage-list")).toHaveTextContent("未知");
    expect(within(container).queryByRole("textbox")).toBeNull();
    expect(within(container).queryByRole("combobox")).toBeNull();
  });

  it("refreshes enterprise summary and per-project usage when clicking the compact refresh button", async () => {
    const getWorkspaceTokenUsage = vi
      .fn()
      .mockResolvedValueOnce({
        status: "ready",
        windowLabel: "today",
        totalTokens: 10_000,
        inputTokens: 6_000,
        outputTokens: 4_000,
        updatedAt: "2026-12-31T09:00:00Z",
      })
      .mockResolvedValueOnce({
        status: "ready",
        windowLabel: "7d",
        totalTokens: 20_000,
        inputTokens: 15_000,
        outputTokens: 5_000,
        updatedAt: "2026-12-31T10:00:00Z",
      });
    const getWorkspaceProjectTokenUsage = vi
      .fn()
      .mockResolvedValueOnce({
        status: "ready",
        window: "current_month",
        projects: [],
      })
      .mockResolvedValueOnce({
        status: "ready",
        window: "current_month",
        projects: [
          {
            projectId: "proj-gamma",
            projectName: "Gamma Core",
            inputTokens: 15_000,
            outputTokens: 5_000,
            totalTokens: 20_000,
          },
        ],
      });
    const mockApi = {
      getWorkspaceTokenUsage,
      getWorkspaceProjectTokenUsage,
    } as unknown as WorkspaceApi;

    render(<EnterpriseUsageSection api={mockApi} locale="zh-CN" settings={null} />);

    const container = await screen.findByTestId("enterprise-readonly-usage");
    await waitFor(() => {
      expect(screen.getByTestId("enterprise-usage-total")).toHaveTextContent("10K");
    });
    expect(screen.getByTestId("enterprise-usage-window-badge")).toHaveTextContent("今天");
    expect(screen.getByTestId("enterprise-project-usage-list")).toHaveTextContent("0");

    const refreshBtn = within(container).getByRole("button", { name: "刷新" });
    fireEvent.click(refreshBtn);

    await waitFor(() => {
      expect(getWorkspaceTokenUsage).toHaveBeenCalledTimes(2);
      expect(getWorkspaceProjectTokenUsage).toHaveBeenCalledTimes(2);
      expect(screen.getByTestId("enterprise-usage-total")).toHaveTextContent("20K");
    });
    expect(screen.getByTestId("enterprise-usage-window-badge")).toHaveTextContent("近 7 天");
    expect(screen.getByTestId("enterprise-usage-input-share")).toHaveTextContent("75.0%");
    expect(screen.getByTestId("enterprise-usage-output-share")).toHaveTextContent("25.0%");
    expect(screen.getByTestId("enterprise-project-usage-row-proj-gamma")).toHaveTextContent("20K");
    expect(screen.getByTestId("enterprise-project-usage-bar-proj-gamma")).toHaveStyle({
      width: "100%",
    });
    expect(screen.getByTestId("enterprise-project-usage-share-proj-gamma")).toHaveTextContent(
      "100%",
    );
    expect(within(container).queryByRole("textbox")).toBeNull();
    expect(within(container).queryByRole("combobox")).toBeNull();
  });
});
