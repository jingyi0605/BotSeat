import { useEffect, useState } from "react";
import { Check, Inbox, Undo2 } from "lucide-react";
import { Badge, Button, Card, Input, SegmentedControl, Spinner } from "../../components/ui";
import type { WorkspaceApi } from "../../lib/api-client";
import type { OutcomeDecision } from "../../lib/types";

export interface DecisionInboxViewProps {
  api: WorkspaceApi | null;
  enterprisePaused: boolean;
}

export function DecisionInboxView({ api, enterprisePaused }: DecisionInboxViewProps) {
  const [decisions, setDecisions] = useState<OutcomeDecision[]>([]);
  const [filter, setFilter] = useState<"pending" | "all">("pending");
  const [loading, setLoading] = useState(false);
  const [selections, setSelections] = useState<Record<string, string[]>>({});
  const [notes, setNotes] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .listDecisions()
      .then((list) => {
        if (!cancelled) {
          setDecisions(list);
          const initial: Record<string, string[]> = {};
          for (const d of list) {
            initial[d.id] = d.selectedOptions ?? (d.options[0] ? [d.options[0]] : []);
          }
          setSelections(initial);
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  const visible =
    filter === "pending" ? decisions.filter((d) => d.status === "pending") : decisions;

  const toggleOption = (dec: OutcomeDecision, opt: string) => {
    setSelections((prev) => {
      const current = prev[dec.id] ?? [];
      if (!dec.multiSelect) {
        return { ...prev, [dec.id]: [opt] };
      }
      const next = current.includes(opt)
        ? current.filter((x) => x !== opt)
        : [...current, opt];
      return { ...prev, [dec.id]: next };
    });
  };

  const replaceDecision = (updated: OutcomeDecision) => {
    setDecisions((prev) => prev.map((d) => (d.id === updated.id ? updated : d)));
  };

  if (loading && decisions.length === 0) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>加载决策收件箱...</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[820px] mx-auto space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Inbox className="w-4 h-4 text-[var(--status-warning-fg)]" strokeWidth={1.75} />
            <h2 className="text-h1 text-[var(--text-primary)]">决策收件箱（Decision Inbox）</h2>
          </div>
          <SegmentedControl<"pending" | "all">
            ariaLabel="Decision filter"
            size="xs"
            value={filter}
            onChange={setFilter}
            options={[
              {
                value: "pending",
                label: `待裁决 (${decisions.filter((d) => d.status === "pending").length})`,
              },
              { value: "all", label: `全部 (${decisions.length})` },
            ]}
          />
        </div>

        {visible.length === 0 ? (
          <Card className="p-8 text-center text-body-sm text-[var(--text-secondary)]">
            当前没有待裁决事项。
          </Card>
        ) : (
          <div className="space-y-3">
            {visible.map((dec) => {
              const chosen = selections[dec.id] ?? [];
              return (
                <Card
                  key={dec.id}
                  accentStripe={dec.status === "pending" ? "warning" : "success"}
                  className="p-5 space-y-3.5"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div>
                      <div className="text-caption text-[var(--text-tertiary)]">
                        {dec.outcomeTitle} · {dec.botName}
                      </div>
                      <h3 className="mt-0.5 text-h2 text-[var(--text-primary)]">{dec.question}</h3>
                    </div>
                    <Badge
                      tone={
                        dec.status === "pending"
                          ? "warning"
                          : dec.status === "resolved"
                            ? "success"
                            : "neutral"
                      }
                      dot
                    >
                      {dec.status === "pending"
                        ? "待裁决"
                        : dec.status === "resolved"
                          ? "已裁决"
                          : "已撤回"}
                    </Badge>
                  </div>

                  <div className="flex flex-wrap gap-2">
                    {dec.options.map((opt) => {
                      const active = chosen.includes(opt);
                      return (
                        <button
                          key={opt}
                          type="button"
                          disabled={dec.status !== "pending" || enterprisePaused}
                          onClick={() => toggleOption(dec, opt)}
                          className={`px-3 py-1.5 rounded-full text-body-sm border transition-colors cursor-pointer disabled:cursor-default ${
                            active
                              ? "bg-[var(--accent)] text-[var(--accent-fg)] border-transparent"
                              : "bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
                          }`}
                        >
                          {opt}
                        </button>
                      );
                    })}
                  </div>

                  {dec.status === "pending" ? (
                    <div className="flex flex-wrap items-center gap-2">
                      <Input
                        placeholder="可选：补充裁决备注..."
                        value={notes[dec.id] ?? ""}
                        onChange={(e) =>
                          setNotes((prev) => ({ ...prev, [dec.id]: e.target.value }))
                        }
                        className="flex-1 min-w-[200px]"
                      />
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={enterprisePaused || chosen.length === 0}
                        leftIcon={<Check strokeWidth={2} />}
                        onClick={() => {
                          if (!api) return;
                          void api
                            .resolveDecision(dec.id, chosen, notes[dec.id]?.trim() || undefined)
                            .then(replaceDecision);
                        }}
                      >
                        提交裁决
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={enterprisePaused}
                        leftIcon={<Undo2 strokeWidth={1.75} />}
                        onClick={() => {
                          if (!api) return;
                          void api.withdrawDecision(dec.id).then(replaceDecision);
                        }}
                      >
                        撤回
                      </Button>
                    </div>
                  ) : (
                    <div className="text-caption text-[var(--text-secondary)]">
                      {dec.selectedOptions?.length
                        ? `裁决结果：${dec.selectedOptions.join("、")}${dec.note ? `（${dec.note}）` : ""}`
                        : "该决策已撤回"}
                    </div>
                  )}
                </Card>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
