import { useMemo, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { Badge, Banner, Button, Card, Input, Modal, Select, Switch } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import { BotSeatApiError } from "../../lib/api-client";
import type { EnterpriseClient } from "./client";
import { ProjectPicker } from "./ProjectPicker";
import {
  EmptyState,
  ErrorBar,
  FieldLabel,
  PanelHeader,
  formatTime,
  splitList,
  useLoad,
  type EntT,
} from "./shared";
import type { AutoAcceptRuleView, ProjectSummaryView } from "./types";

export interface AutoAcceptPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots: BotSummary[];
  paused: boolean;
  /** Optional preloaded project list when embedded inside ProjectSpacesCenter. */
  projects?: ProjectSummaryView[];
  /** Compact heading style when embedded inside another panel. */
  embedded?: boolean;
  /** Optional back callback when opened as a sub-view from Delegations. */
  onBack?: () => void;
}

interface Draft {
  id?: string;
  name: string;
  senders: string;
  projects: string[];
  executor: string;
  enabled: boolean;
  expiresAt: string;
}

const EMPTY: Draft = { name: "", senders: "", projects: [], executor: "", enabled: true, expiresAt: "" };

/** `YYYY-MM-DD` in local time, matching how the date is rebuilt on save (`T23:59:59` local). */
function localDateInput(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function toDraft(rule: AutoAcceptRuleView): Draft {
  return {
    id: rule.id,
    name: rule.name,
    senders: rule.allowedSenderUserIds.join(", "),
    projects: [...rule.allowedProjectIds],
    executor: rule.executorBotId ?? "",
    enabled: rule.enabled,
    expiresAt: rule.expiresAt ? localDateInput(rule.expiresAt) : "",
  };
}

export function AutoAcceptPanel({
  client,
  t,
  locale,
  bots,
  paused,
  projects: providedProjects,
  embedded = false,
  onBack,
}: AutoAcceptPanelProps) {
  const list = useLoad(() => client.listRules(), true, [client]);
  const loadedProjects = useLoad(() => client.listProjects(), providedProjects === undefined, [client]);
  const allProjects = providedProjects ?? loadedProjects.data ?? [];
  const projectNameById = useMemo(
    () => new Map(allProjects.map((p) => [p.projectId, p.name])),
    [allProjects],
  );
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [deleting, setDeleting] = useState<AutoAcceptRuleView | null>(null);

  const save = async (d: Draft) => {
    setBusy(true);
    setError(null);
    try {
      await client.saveRule(
        {
          name: d.name.trim(),
          allowedSenderUserIds: splitList(d.senders),
          allowedProjectIds: d.projects,
          enabled: d.enabled,
          ...(d.executor ? { executorBotId: d.executor } : {}),
          ...(d.expiresAt ? { expiresAt: new Date(`${d.expiresAt}T23:59:59`).toISOString() } : {}),
        },
        d.id,
      );
      setDraft(null);
      list.reload();
    } catch (err) {
      // Keep the form open (and its contents) so a policy refusal never loses the user's input.
      setError(err);
    } finally {
      setBusy(false);
    }
  };

  const toggle = async (rule: AutoAcceptRuleView, enabled: boolean) => {
    setError(null);
    try {
      await client.saveRule(
        {
          name: rule.name,
          allowedSenderUserIds: rule.allowedSenderUserIds,
          allowedProjectIds: rule.allowedProjectIds,
          enabled,
          ...(rule.executorBotId ? { executorBotId: rule.executorBotId } : {}),
          ...(rule.expiresAt ? { expiresAt: rule.expiresAt } : {}),
        },
        rule.id,
      );
      list.reload();
    } catch (err) {
      setError(err);
    }
  };

  const remove = async (rule: AutoAcceptRuleView) => {
    setBusy(true);
    try {
      await client.deleteRule(rule.id);
      setDeleting(null);
      list.reload();
    } catch (err) {
      setError(err);
      setDeleting(null);
    } finally {
      setBusy(false);
    }
  };

  const policyDenied = error instanceof BotSeatApiError && error.code === "enterprise_auto_accept_disabled";

  return (
    <div data-testid="enterprise-rules" data-embedded={embedded ? "true" : undefined}>
      <PanelHeader
        title={t("navRules")}
        intro={t("rulesIntro")}
        loading={list.loading}
        onRefresh={list.reload}
        onBack={onBack}
        showClose={!embedded}
        t={t}
        actions={
          <Button
            size="sm"
            variant="primary"
            disabled={paused}
            leftIcon={<Plus className="size-3.5" />}
            onClick={() => {
              setError(null);
              setDraft({ ...EMPTY });
            }}
          >
            {t("newRule")}
          </Button>
        }
      />
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />
      {!draft ? <ErrorBar error={error} t={t} /> : null}
      {list.data && list.data.length === 0 ? <EmptyState>{t("emptyRules")}</EmptyState> : null}
      <div className="space-y-2">
        {(list.data ?? []).map((r) => (
          <Card key={r.id} padded data-testid={`rule-${r.id}`}>
            <div className="flex items-start gap-3">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="truncate text-[14px] font-medium text-[var(--text-primary)]">{r.name}</span>
                  <Badge tone="success" size="sm">
                    {t("riskOnlyLow")}
                  </Badge>
                  {!r.enabled ? (
                    <Badge tone="neutral" size="sm">
                      {t("disabled")}
                    </Badge>
                  ) : null}
                </div>
                <div className="mt-1 text-[12px] text-[var(--text-tertiary)]">
                  {t("allowedSenders")}: {r.allowedSenderUserIds.join(", ") || t("anyone")} ·{" "}
                  {t("allowedProjects")}:{" "}
                  {r.allowedProjectIds.length > 0
                    ? r.allowedProjectIds.map((id) => projectNameById.get(id) ?? id).join(", ")
                    : t("anyProject")}
                </div>
                <div className="mt-0.5 text-[12px] text-[var(--text-tertiary)]">
                  {t("matchCount")}: {r.matchCount}
                  {r.lastMatchedAt ? ` · ${t("lastMatched")}: ${formatTime(r.lastMatchedAt, locale)}` : ""}
                  {r.expiresAt ? ` · ${t("expires")}: ${formatTime(r.expiresAt, locale)}` : ""}
                </div>
              </div>
              <Switch
                checked={r.enabled}
                onCheckedChange={(v) => void toggle(r, v)}
                ariaLabel={`${t("enabled")}: ${r.name}`}
                disabled={paused}
                size="sm"
              />
              <Button
                size="xs"
                variant="ghost"
                disabled={paused}
                onClick={() => {
                  setError(null);
                  setDraft(toDraft(r));
                }}
              >
                {t("edit")}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                aria-label={`${t("delete")}: ${r.name}`}
                disabled={paused}
                onClick={() => setDeleting(r)}
              >
                <Trash2 className="size-3.5" />
              </Button>
            </div>
          </Card>
        ))}
      </div>

      <Modal
        open={draft !== null}
        onOpenChange={(open) => !open && setDraft(null)}
        title={draft?.id ? t("editRule") : t("newRule")}
        description={t("ruleLowRiskOnly")}
        size="lg"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDraft(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              loading={busy}
              disabled={paused || !draft?.name.trim()}
              onClick={() => draft && void save(draft)}
            >
              {t("save")}
            </Button>
          </>
        }
      >
        {draft ? (
          <div className="space-y-3 px-5 pb-2">
            {policyDenied ? <Banner tone="warning">{t("errAutoAcceptDisabled")}</Banner> : null}
            {!policyDenied ? <ErrorBar error={error} t={t} /> : null}
            <Input label={t("ruleName")} value={draft.name} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
            <Input
              label={t("allowedSendersHint")}
              value={draft.senders}
              onChange={(e) => setDraft({ ...draft, senders: e.target.value })}
            />
            <ProjectPicker
              multiple
              client={client}
              t={t}
              label={t("allowedProjects")}
              value={draft.projects}
              onChange={(projects) => setDraft({ ...draft, projects })}
              projects={allProjects}
              disabled={paused}
            />
            <div>
              <FieldLabel>{t("executorBot")}</FieldLabel>
              <Select
                value={draft.executor}
                aria-label={t("executorBot")}
                onValueChange={(v) => setDraft({ ...draft, executor: v })}
                options={[
                  { value: "", label: t("executorDefault") },
                  ...bots.map((b) => ({ value: b.id, label: b.name })),
                ]}
              />
            </div>
            <Input
              label={t("expiresOptional")}
              type="date"
              value={draft.expiresAt}
              onChange={(e) => setDraft({ ...draft, expiresAt: e.target.value })}
            />
            <label className="flex items-center gap-2 text-[13px] text-[var(--text-secondary)]">
              <Switch
                checked={draft.enabled}
                onCheckedChange={(v) => setDraft({ ...draft, enabled: v })}
                ariaLabel={t("enabled")}
                size="sm"
              />
              {t("enabled")}
            </label>
          </div>
        ) : null}
      </Modal>

      <Modal
        open={deleting !== null}
        onOpenChange={(open) => !open && setDeleting(null)}
        title={t("deleteRuleTitle")}
        description={deleting?.name}
        size="sm"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleting(null)}>
              {t("cancel")}
            </Button>
            <Button variant="danger-solid" loading={busy} onClick={() => deleting && void remove(deleting)}>
              {t("delete")}
            </Button>
          </>
        }
      />
    </div>
  );
}
