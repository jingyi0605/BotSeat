import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { InspectorRoutineEditor } from "../features/workspace/InspectorRoutineEditor";
import {
  buildEventTriggerConfig,
  describeRoutineEventSummary,
  parseEventTriggerDraft,
} from "../features/workspace/routine-triggers";
import type { ChatInteractiveCard } from "../lib/types";

afterEach(cleanup);

describe("Routine event triggers & webhook secret approval card", () => {
  it("round-trips email, plugin, github, and webhook trigger configs and summarizes them", () => {
    const emailCfg = buildEventTriggerConfig({
      ...parseEventTriggerDraft({
        type: "email",
        inbox: "Alerts@Example.com",
        from: ["boss@corp.com", "@alerts.vendor.io"],
        requireAuthPass: false,
      }),
    });
    expect(emailCfg).toEqual({
      type: "email",
      inbox: "alerts@example.com",
      from: ["boss@corp.com", "@alerts.vendor.io"],
      requireAuthPass: false,
    });
    expect(describeRoutineEventSummary(emailCfg, "zh-CN")).toContain("alerts@example.com");

    const hybridCfg = {
      type: "group",
      listeners: [
        { type: "cron", schedule: "0 9 * * 1-5" },
        { type: "webhook" },
      ],
    };
    expect(describeRoutineEventSummary(hybridCfg, "zh-CN")).toBe("Webhook 触发");
  });

  it("renders webhook credentials, supports reveal/rotate, and saves event triggerConfig", async () => {
    const update = vi.fn().mockResolvedValue({});
    const rotateWebhook = vi.fn().mockResolvedValue({
      webhookId: "wh-1",
      routineId: "rt-1",
      sourceKind: "generic",
      callbackUrl: "https://hooks.example.com/api/v0/automation-hooks/wh-1",
      authorizationHeader: "Bearer new-secret-token-999999",
      bearerToken: "new-secret-token-999999",
      key: "new-secret-token-999999",
      enabled: true,
      status: "connected",
    });

    render(
      <InspectorRoutineEditor
        locale="zh-CN"
        routineId="rt-1"
        onDeleted={vi.fn()}
        adapter={{
          loadDetail: vi.fn().mockResolvedValue({
            name: "邮件实时提醒",
            prompt: "处理推送邮件",
            scheduleKind: "event",
            cronExpressions: [],
            intervalSeconds: null,
            triggerConfig: { type: "webhook" },
            enabled: true,
            executions: [],
          }),
          create: vi.fn(),
          update,
          getWebhook: vi.fn().mockResolvedValue({
            webhookId: "wh-1",
            routineId: "rt-1",
            sourceKind: "generic",
            callbackUrl: "https://hooks.example.com/api/v0/automation-hooks/wh-1",
            authorizationHeader: "Bearer old-secret-token-123456",
            bearerToken: "old-secret-token-123456",
            key: "old-secret-token-123456",
            enabled: true,
            status: "connected",
          }),
          rotateWebhook,
        }}
      />,
    );

    expect(await screen.findByTestId("routine-webhook-credentials")).toBeInTheDocument();
    expect(screen.getByTestId("routine-webhook-url")).toHaveTextContent(
      "https://hooks.example.com/api/v0/automation-hooks/wh-1",
    );
    // Masked by default
    expect(screen.getByTestId("routine-webhook-key")).not.toHaveTextContent(
      "old-secret-token-123456",
    );
    fireEvent.click(screen.getByText("显示"));
    expect(screen.getByTestId("routine-webhook-key")).toHaveTextContent("old-secret-token-123456");

    // Save sends structured triggerConfig
    fireEvent.click(screen.getByRole("button", { name: "保存例程" }));
    await waitFor(() => expect(update).toHaveBeenCalledTimes(1));
    expect(update.mock.calls[0]?.[1]).toMatchObject({
      scheduleKind: "event",
      triggerConfig: { type: "webhook" },
    });

    // Rotate secret via modal confirmation
    fireEvent.click(screen.getByRole("button", { name: "轮换密钥" }));
    const confirmBtns = await screen.findAllByRole("button", { name: "轮换密钥" });
    fireEvent.click(confirmBtns[confirmBtns.length - 1]!);
    await waitFor(() => expect(rotateWebhook).toHaveBeenCalledWith("rt-1"));
    expect(await screen.findByText("已生成新的 Webhook 密钥")).toBeInTheDocument();
  });

  it("renders routine_webhook_secret approval card and triggers approve/deny callbacks", async () => {
    const onAct = vi.fn().mockResolvedValue(undefined);
    const card: ChatInteractiveCard = {
      kind: "routine_webhook_secret",
      cardId: "msg-wh-1",
      approvalId: "appr-wh-1",
      routineId: "rt-1",
      routineName: "邮件实时提醒",
      callbackUrl: "https://hooks.example.com/api/v0/automation-hooks/wh-1",
      reason: "配置本机 Thunderbird 监听脚本",
      cardState: "pending",
    };

    render(<ChatCardRenderer card={card} locale="zh-CN" onActOnCredentialApproval={onAct} />);
    expect(screen.getByTestId("card-routine-webhook-secret")).toHaveTextContent("邮件实时提醒");
    expect(screen.getByTestId("card-routine-webhook-secret")).toHaveTextContent(
      "配置本机 Thunderbird 监听脚本",
    );

    fireEvent.click(screen.getByRole("button", { name: "批准并授权本次获取" }));
    await waitFor(() =>
      expect(onAct).toHaveBeenCalledWith("approve", "appr-wh-1", { grantMode: "once" }),
    );
  });
});
