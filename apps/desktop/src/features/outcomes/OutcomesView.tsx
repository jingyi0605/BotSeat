import { useEffect, useState, type FormEvent } from "react";
import {
  Calendar,
  Check,
  CheckCircle2,
  FileCheck2,
  Pause,
  Play,
  Plus,
  RotateCcw,
  Target,
  UserCheck,
} from "lucide-react";
import { Badge, Button, Card, Input, Spinner, Switch } from "../../components/ui";
import type { WorkspaceApi } from "../../lib/api-client";
import type { OutcomeRecord } from "../../lib/types";

export interface OutcomesViewProps {
  api: WorkspaceApi | null;
  enterprisePaused: boolean;
}

const STATUS_LABEL: Record<OutcomeRecord["status"], { text: string; tone: "neutral" | "info" | "warning" | "success" | "danger" }> = {
  planning: { text: "规划中", tone: "neutral" },
  contract_review: { text: "合同待批准", tone: "warning" },
  executing: { text: "执行中", tone: "info" },
  pending_acceptance: { text: "待终验", tone: "warning" },
  accepted: { text: "已验收通过", tone: "success" },
  rework: { text: "打回返工", tone: "danger" },
};

export function OutcomesView({ api, enterprisePaused }: OutcomesViewProps) {
  const [outcomes, setOutcomes] = useState<OutcomeRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [newIntent, setNewIntent] = useState("");
  const [receiptDraft, setReceiptDraft] = useState("");
  const [reworkReason, setReworkReason] = useState("");

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .listOutcomes()
      .then((list) => {
        if (!cancelled) {
          setOutcomes(list);
          setSelectedId((prev) => prev ?? list[0]?.id ?? null);
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  const selected = outcomes.find((o) => o.id === selectedId) ?? outcomes[0] ?? null;

  const replaceOutcome = (updated: OutcomeRecord) => {
    setOutcomes((prev) => prev.map((item) => (item.id === updated.id ? updated : item)));
  };

  const handleCreateIntake = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !newIntent.trim() || enterprisePaused) return;
    const created = await api.createOutcomeIntake(newIntent.trim(), "项目管家 Atlas");
    setOutcomes((prev) => [created, ...prev]);
    setSelectedId(created.id);
    setNewIntent("");
  };

  if (loading && outcomes.length === 0) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>加载交付目标...</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[1040px] mx-auto space-y-5">
        {/* Outcome Intake Bar */}
        <Card className="p-4">
          <form onSubmit={(e) => void handleCreateIntake(e)} className="flex flex-col sm:flex-row gap-2.5">
            <Input
              value={newIntent}
              onChange={(e) => setNewIntent(e.target.value)}
              disabled={enterprisePaused}
              placeholder="输入新交付目标意图（例如：下周五前输出 Q1 竞品定价与毛利对标报告）..."
            />
            <Button
              type="submit"
              variant="primary"
              size="md"
              disabled={enterprisePaused || !newIntent.trim()}
              leftIcon={<Plus strokeWidth={1.75} />}
            >
              意图接单
            </Button>
          </form>
        </Card>

        <div className="grid grid-cols-1 lg:grid-cols-[290px_1fr] gap-4">
          {/* Left Outcome List */}
          <div className="space-y-2">
            {outcomes.map((item) => {
              const st = STATUS_LABEL[item.status];
              const isSelected = selected?.id === item.id;
              return (
                <Card
                  key={item.id}
                  interactive
                  selected={isSelected}
                  className="p-3.5 space-y-1.5"
                  onClick={() => setSelectedId(item.id)}
                >
                  <div className="flex items-start justify-between gap-2">
                    <span className="text-body-sm font-medium text-[var(--text-primary)]">
                      {item.title}
                    </span>
                    <Badge tone={st.tone} size="sm" dot>
                      {st.text}
                    </Badge>
                  </div>
                  <div className="flex items-center justify-between text-micro text-[var(--text-tertiary)] tabular-nums">
                    <span>{item.ownerBotName}</span>
                    <span>截止 {item.dueDate}</span>
                  </div>
                </Card>
              );
            })}
          </div>

          {/* Right Outcome Detail Workbench */}
          {selected && (
            <div className="space-y-4">
              {/* Header, Schedule & Auto-Accept */}
              <Card className="p-5 space-y-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <div className="flex items-center gap-2">
                      <Target className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
                      <h2 className="text-h1 text-[var(--text-primary)]">{selected.title}</h2>
                    </div>
                    <p className="mt-1 text-body-sm text-[var(--text-secondary)]">
                      {selected.contractSummary}
                    </p>
                  </div>
                  <Badge tone={STATUS_LABEL[selected.status].tone} dot>
                    {STATUS_LABEL[selected.status].text} · 合同 v{selected.contractVersion}
                  </Badge>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-[var(--border-hairline)]">
                  <div className="flex items-center gap-2 text-body-sm">
                    <Calendar className="w-4 h-4 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                    <span className="text-[var(--text-secondary)]">独立排期截止日：</span>
                    <input
                      type="date"
                      value={selected.dueDate}
                      disabled={enterprisePaused}
                      onChange={(e) => {
                        if (!api) return;
                        void api.updateOutcomeDueDate(selected.id, e.target.value).then(replaceOutcome);
                      }}
                      className="px-2 py-1 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-input)] text-body-sm text-[var(--text-primary)] tabular-nums"
                    />
                  </div>

                  <div className="flex items-center gap-2">
                    <span className="text-body-sm text-[var(--text-secondary)]">自动验收规则</span>
                    <Switch
                      checked={selected.autoAcceptEnabled}
                      disabled={enterprisePaused}
                      ariaLabel="自动验收规则"
                      onCheckedChange={(checked) => {
                        if (!api) return;
                        void api.toggleOutcomeAutoAccept(selected.id, checked).then(replaceOutcome);
                      }}
                    />
                  </div>
                </div>
              </Card>

              {/* Contract Revision Diff & Approval */}
              <Card className="p-4 space-y-3" data-testid="outcome-contract-diff">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-h3 text-[var(--text-primary)]">
                    合同修订对比（v{selected.contractVersion}）与规划线程
                  </h3>
                  {selected.status === "contract_review" && (
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={enterprisePaused}
                      leftIcon={<Check strokeWidth={2} />}
                      onClick={() => {
                        if (!api) return;
                        void api.approveOutcomeContract(selected.id).then(replaceOutcome);
                      }}
                    >
                      批准合同并启动执行
                    </Button>
                  )}
                </div>

                <div className="space-y-1.5 text-body-sm">
                  {selected.contractDiffAdded.map((line) => (
                    <div
                      key={line}
                      className="px-3 py-1.5 rounded-[var(--radius-sm)] text-[var(--status-success-fg)]"
                      style={{ background: "var(--diff-add-bg)" }}
                    >
                      + {line}
                    </div>
                  ))}
                  {selected.contractDiffRemoved.map((line) => (
                    <div
                      key={line}
                      className="px-3 py-1.5 rounded-[var(--radius-sm)] text-[var(--status-danger-fg)]"
                      style={{ background: "var(--diff-del-bg)" }}
                    >
                      − {line}
                    </div>
                  ))}
                </div>
              </Card>

              {/* Work Items & Reality Human Action Cards */}
              <Card className="p-4 space-y-3">
                <h3 className="text-h3 text-[var(--text-primary)]">工作项看板与现实人工动作卡</h3>
                <div className="space-y-2.5">
                  {selected.workItems.map((wi) => (
                    <div
                      key={wi.id}
                      className="p-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-2"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          {wi.kind === "human_action" ? (
                            <UserCheck className="w-4 h-4 text-[var(--status-warning-fg)]" strokeWidth={1.75} />
                          ) : (
                            <CheckCircle2 className="w-4 h-4 text-[var(--status-info-fg)]" strokeWidth={1.75} />
                          )}
                          <span className="text-body-sm font-medium text-[var(--text-primary)]">
                            {wi.title}
                          </span>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <Badge tone="neutral" size="sm">
                            {wi.assignee}
                          </Badge>
                          <Badge
                            size="sm"
                            tone={
                              wi.status === "done"
                                ? "success"
                                : wi.status === "paused"
                                  ? "warning"
                                  : "info"
                            }
                          >
                            {wi.status}
                          </Badge>
                        </div>
                      </div>

                      {wi.kind === "human_action" && wi.status !== "done" && (
                        <div className="flex flex-wrap items-center gap-2 pt-1">
                          <Input
                            placeholder="填写现实动作回执（如：已签字归档编号 #2026-88）"
                            value={receiptDraft}
                            onChange={(e) => setReceiptDraft(e.target.value)}
                            className="flex-1 min-w-[200px]"
                          />
                          <Button
                            variant="secondary"
                            size="xs"
                            disabled={enterprisePaused}
                            leftIcon={wi.status === "paused" ? <Play strokeWidth={1.75} /> : <Pause strokeWidth={1.75} />}
                            onClick={() => {
                              if (!api) return;
                              void api
                                .updateHumanAction(
                                  selected.id,
                                  wi.id,
                                  wi.status === "paused" ? "start" : "pause",
                                )
                                .then(replaceOutcome);
                            }}
                          >
                            {wi.status === "paused" ? "恢复" : "暂停"}
                          </Button>
                          <Button
                            variant="primary"
                            size="xs"
                            disabled={enterprisePaused}
                            onClick={() => {
                              if (!api) return;
                              void api
                                .updateHumanAction(
                                  selected.id,
                                  wi.id,
                                  "complete",
                                  receiptDraft.trim() || "人工已完成并回执",
                                )
                                .then(replaceOutcome);
                              setReceiptDraft("");
                            }}
                          >
                            提交回执
                          </Button>
                        </div>
                      )}
                      {wi.receipt && (
                        <div className="text-caption text-[var(--status-success-fg)]">
                          回执记录：{wi.receipt}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </Card>

              {/* 5-Level Delivery Evidences & Final Acceptance / Rework */}
              <Card className="p-4 space-y-3" data-testid="outcome-evidences">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-h3 text-[var(--text-primary)]">5 级交付依据（L1–L5）与最终验收</h3>
                  <Badge tone="info" size="sm">
                    {selected.evidences.length} 项依据
                  </Badge>
                </div>

                {selected.evidences.length > 0 ? (
                  <div className="space-y-2">
                    {selected.evidences.map((ev) => (
                      <div
                        key={ev.id}
                        className="p-3 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-canvas-elevated)] flex flex-wrap items-center justify-between gap-3"
                      >
                        <div className="flex items-start gap-2.5 min-w-0">
                          <span className="bs-card-icon" data-tone="info">
                            <FileCheck2 strokeWidth={1.75} />
                          </span>
                          <div className="min-w-0">
                            <div className="flex items-center gap-2">
                              <span className="text-body-sm font-medium text-[var(--text-primary)]">
                                {ev.title}
                              </span>
                              <Badge tone="info" size="sm">
                                L{ev.level} 依据
                              </Badge>
                              <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
                                {ev.fileSize}
                              </span>
                            </div>
                            <p className="text-caption text-[var(--text-secondary)] mt-0.5">
                              {ev.summary}
                            </p>
                          </div>
                        </div>

                        <Button
                          variant={ev.preApproved ? "secondary" : "ghost"}
                          size="xs"
                          disabled={enterprisePaused}
                          onClick={() => {
                            if (!api) return;
                            void api.preApproveEvidence(selected.id, ev.id).then(replaceOutcome);
                          }}
                        >
                          {ev.preApproved ? "已预审采纳" : "预审采纳"}
                        </Button>
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="text-caption text-[var(--text-tertiary)]">
                    执行完成后 Bot 将自动上传带 L1–L5 级别标注的交付依据。
                  </p>
                )}

                {selected.status !== "accepted" && (
                  <div className="pt-2 border-t border-[var(--border-hairline)] flex flex-wrap items-center justify-between gap-2">
                    <Input
                      placeholder="若需打回返工，请填写整改意见..."
                      value={reworkReason}
                      onChange={(e) => setReworkReason(e.target.value)}
                      className="flex-1 min-w-[200px]"
                    />
                    <div className="flex items-center gap-2">
                      <Button
                        variant="danger"
                        size="sm"
                        disabled={enterprisePaused}
                        leftIcon={<RotateCcw strokeWidth={1.75} />}
                        onClick={() => {
                          if (!api) return;
                          void api
                            .decideOutcomeAcceptance(
                              selected.id,
                              "rework",
                              reworkReason.trim() || "请补充交付依据后重新提交",
                            )
                            .then(replaceOutcome);
                          setReworkReason("");
                        }}
                      >
                        打回返工
                      </Button>
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={enterprisePaused}
                        leftIcon={<Check strokeWidth={2} />}
                        onClick={() => {
                          if (!api) return;
                          void api.decideOutcomeAcceptance(selected.id, "accept").then(replaceOutcome);
                        }}
                      >
                        通过最终验收
                      </Button>
                    </div>
                  </div>
                )}
              </Card>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
