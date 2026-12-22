import { useEffect, useState, type FormEvent } from "react";
import { Plus, Trash2 } from "lucide-react";
import { Badge, Button, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  CalendarFeedRecord,
  CalendarSyncAccountRecord,
  FeatureModelOverride,
  FeatureSettingsView,
  OutcomeAutoAcceptRuleView,
  TaskPolicyValue,
} from "../../lib/types";
import { TASK_POLICY_FIELDS, type TaskPolicyFieldSpec, type TaskPolicyGroupKey } from "./goalPolicyMeta";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

function overrideToString(val: FeatureModelOverride | string | null | undefined): string {
  if (!val) return "";
  if (typeof val === "string") return val;
  return `${val.providerId}/${val.modelId}`;
}

function parseOverrideString(raw: string): FeatureModelOverride | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const idx = trimmed.indexOf("/");
  if (idx > 0 && idx < trimmed.length - 1) {
    return { providerId: trimmed.slice(0, idx).trim(), modelId: trimmed.slice(idx + 1).trim() };
  }
  return { providerId: "default", modelId: trimmed };
}

function PolicyFieldRow({
  field,
  stored,
  disabled,
  locale,
  onSave,
}: {
  field: TaskPolicyFieldSpec;
  stored: TaskPolicyValue | undefined;
  disabled: boolean;
  locale: Locale;
  onSave: (key: string, value: TaskPolicyValue) => Promise<void>;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const isCustom = stored !== undefined;
  const effective = isCustom ? stored : field.initial;
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const text = draft ?? (effective === null ? "" : String(effective));

  const commit = async (val: TaskPolicyValue) => {
    setSaving(true);
    try {
      await onSave(field.key, val);
      setDraft(null);
    } finally {
      setSaving(false);
    }
  };

  const commitText = () => {
    if (draft === null) return;
    const trimmed = draft.trim();
    if (field.type === "integer") {
      if (trimmed === "" && field.unlimitedWhenUnset) {
        void commit(null);
        return;
      }
      const num = Number(trimmed);
      if (
        Number.isInteger(num) &&
        (field.min === undefined || num >= field.min) &&
        (field.max === undefined || num <= field.max)
      ) {
        void commit(num);
      }
      return;
    }
    if (field.type === "time" && /^([01]\d|2[0-3]):[0-5]\d$/.test(trimmed)) {
      void commit(trimmed);
    }
  };

  return (
    <SettingsRow
      stackControl
      title={t(field.titleKey)}
      description={t(field.descKey)}
      control={
        <div className="flex flex-wrap items-center justify-end gap-1.5">
          {field.type === "boolean" ? (
            <Switch
              checked={effective === true}
              disabled={disabled || saving}
              ariaLabel={t(field.titleKey)}
              onCheckedChange={(checked) => void commit(checked)}
            />
          ) : field.type === "enum" ? (
            <select
              aria-label={t(field.titleKey)}
              disabled={disabled || saving}
              value={String(effective ?? field.options?.[0] ?? "")}
              onChange={(e) => void commit(e.target.value)}
              className="bs-settings-select w-[130px]"
            >
              {(field.options ?? []).map((opt) => (
                <option key={opt} value={opt}>
                  {opt}
                </option>
              ))}
            </select>
          ) : (
            <>
              <input
                aria-label={t(field.titleKey)}
                disabled={disabled || saving}
                value={text}
                placeholder={field.unlimitedWhenUnset ? "∞" : undefined}
                onChange={(e) => setDraft(e.target.value)}
                onBlur={commitText}
                onKeyDown={(e) => {
                  if (e.key === "Enter") commitText();
                }}
                className="bs-settings-input w-[96px] text-right tabular-nums"
              />
              {draft !== null ? (
                <Button variant="secondary" size="xs" disabled={saving} onClick={commitText}>
                  {t("settingsSaveBtn")}
                </Button>
              ) : null}
            </>
          )}
          {isCustom ? (
            <Button
              variant="ghost"
              size="xs"
              disabled={disabled || saving}
              onClick={() => void commit(null)}
            >
              {t("settingsRestoreDefaultBtn")}
            </Button>
          ) : null}
        </div>
      }
    />
  );
}

export interface GoalsSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  bots: BotSummary[];
}

export function GoalsSection({ api, locale, isEnterprise, bots }: GoalsSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [features, setFeatures] = useState<FeatureSettingsView | null>(null);
  const [plannerModelDraft, setPlannerModelDraft] = useState("");
  const [reviewerModelDraft, setReviewerModelDraft] = useState("");
  const [envDraft, setEnvDraft] = useState("");
  const [saving, setSaving] = useState(false);

  // Auto-accept rules
  const [rules, setRules] = useState<OutcomeAutoAcceptRuleView[]>([]);
  const [addingRule, setAddingRule] = useState(false);
  const [ruleName, setRuleName] = useState("");
  const [ruleRoutineId, setRuleRoutineId] = useState("");
  const [ruleBotId, setRuleBotId] = useState("");
  const [ruleSourceKind, setRuleSourceKind] = useState("");

  // Calendar feeds & CalDAV sync accounts
  const [feeds, setFeeds] = useState<CalendarFeedRecord[]>([]);
  const [accounts, setAccounts] = useState<CalendarSyncAccountRecord[]>([]);

  useEffect(() => {
    if (!api) return;
    let active = true;
    const load = async () => {
      const [featRes, rulesRes, feedsRes, accRes] = await Promise.all([
        api.getFeatureSettings?.().catch(() => null) ?? Promise.resolve(null),
        api.listOutcomeAutoAcceptRules?.().catch(() => []) ?? Promise.resolve([]),
        api.listCalendarFeeds?.().catch(() => []) ?? Promise.resolve([]),
        api.listCalendarSyncAccounts?.().catch(() => []) ?? Promise.resolve([]),
      ]);
      if (!active) return;
      if (featRes) {
        setFeatures(featRes);
        setPlannerModelDraft(overrideToString(featRes.plannerModel));
        setReviewerModelDraft(overrideToString(featRes.reviewerModel));
        setEnvDraft(featRes.environmentNote ?? "");
      }
      setRules(rulesRes);
      setFeeds(feedsRes);
      setAccounts(accRes);
    };
    void load();
    return () => {
      active = false;
    };
  }, [api]);

  const patchFeatures = async (patch: Record<string, unknown>) => {
    if (!api?.patchFeatureSettings) return;
    setSaving(true);
    try {
      const next = await api.patchFeatureSettings(patch);
      setFeatures(next);
    } finally {
      setSaving(false);
    }
  };

  const handleSavePolicy = async (key: string, value: TaskPolicyValue) => {
    await patchFeatures({ taskPolicy: { [key]: value } });
  };

  const handleCreateRule = async (e: FormEvent) => {
    e.preventDefault();
    if (!api?.createOutcomeAutoAcceptRule || !ruleName.trim()) return;
    const created = await api.createOutcomeAutoAcceptRule({
      name: ruleName.trim(),
      routineId: ruleRoutineId.trim() || null,
      botId: ruleBotId.trim() || null,
      sourceKind: ruleSourceKind.trim() || null,
    });
    setRules((prev) => [...prev, created]);
    setRuleName("");
    setRuleRoutineId("");
    setRuleBotId("");
    setRuleSourceKind("");
    setAddingRule(false);
  };

  const disabled = features !== null && !features.outcomesEnabled;

  const policyGroups: Array<{ group: TaskPolicyGroupKey; titleKey: AppMessageKey }> = [
    { group: "schedule", titleKey: "settingsGoalsGroupSchedule" },
    { group: "activity", titleKey: "settingsGoalsGroupActivity" },
    { group: "pluginWork", titleKey: "settingsGoalsGroupPluginWork" },
    { group: "todo", titleKey: "settingsGoalsGroupTodo" },
    { group: "inspection", titleKey: "settingsGoalsGroupInspection" },
  ];

  return (
    <div data-testid="settings-goals-panel">
      <SettingsIntro>{t("settingsGoalsIntro")}</SettingsIntro>

      {/* 1. Master Switch */}
      <SectionLabel>{t("settingsGoalsGroupMaster")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          anchor="goal-management"
          title={t("settingsGoalsMasterTitle")}
          description={t("settingsGoalsMasterDesc")}
          control={
            <Switch
              checked={features?.outcomesEnabled ?? true}
              disabled={saving || !features}
              ariaLabel={t("settingsGoalsMasterTitle")}
              onCheckedChange={(checked) => void patchFeatures({ outcomesEnabled: checked })}
            />
          }
        />
      </SettingsGroup>

      {disabled ? (
        <p className="mt-2 px-1 text-[12px] text-[var(--text-tertiary)]">
          {t("settingsGoalsDisabledHint")}
        </p>
      ) : null}

      <fieldset disabled={disabled} className={disabled ? "opacity-60" : undefined}>
        {/* 2. Planning and Review */}
        <SectionLabel>{t("settingsGoalsGroupRoles")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            stackControl
            title={t("settingsGoalsPlannerBotTitle")}
            description={t("settingsGoalsPlannerBotDesc")}
            control={
              <select
                aria-label={t("settingsGoalsPlannerBotTitle")}
                value={features?.plannerBotId ?? ""}
                onChange={(e) =>
                  void patchFeatures({ plannerBotId: e.target.value || null })
                }
                className="bs-settings-select w-[200px]"
              >
                <option value="">{t("settingsGoalsUnset")}</option>
                {bots.map((b) => (
                  <option key={b.id} value={b.id}>
                    {b.name}
                  </option>
                ))}
              </select>
            }
          />
          {!isEnterprise ? (
            <SettingsRow
              stackControl
              title={t("settingsGoalsPlannerModelTitle")}
              description={t("settingsGoalsPlannerModelDesc")}
              control={
                <div className="flex items-center gap-2">
                  <input
                    aria-label={t("settingsGoalsPlannerModelTitle")}
                    value={plannerModelDraft}
                    onChange={(e) => setPlannerModelDraft(e.target.value)}
                    placeholder={t("settingsModelUseGlobal")}
                    className="bs-settings-input w-[180px]"
                  />
                  <Button
                    variant="secondary"
                    size="xs"
                    onClick={() =>
                      void patchFeatures({ plannerModel: parseOverrideString(plannerModelDraft) })
                    }
                  >
                    {t("settingsSaveBtn")}
                  </Button>
                </div>
              }
            />
          ) : null}
          <SettingsRow
            stackControl
            title={t("settingsGoalsReviewerBotTitle")}
            description={t("settingsGoalsReviewerBotDesc")}
            control={
              <select
                aria-label={t("settingsGoalsReviewerBotTitle")}
                value={features?.reviewerBotId ?? ""}
                onChange={(e) =>
                  void patchFeatures({ reviewerBotId: e.target.value || null })
                }
                className="bs-settings-select w-[200px]"
              >
                <option value="">{t("settingsGoalsUnset")}</option>
                {bots.map((b) => (
                  <option key={b.id} value={b.id}>
                    {b.name}
                  </option>
                ))}
              </select>
            }
          />
          {!isEnterprise ? (
            <SettingsRow
              stackControl
              title={t("settingsGoalsReviewerModelTitle")}
              description={t("settingsGoalsReviewerModelDesc")}
              control={
                <div className="flex items-center gap-2">
                  <input
                    aria-label={t("settingsGoalsReviewerModelTitle")}
                    value={reviewerModelDraft}
                    onChange={(e) => setReviewerModelDraft(e.target.value)}
                    placeholder={t("settingsModelUseGlobal")}
                    className="bs-settings-input w-[180px]"
                  />
                  <Button
                    variant="secondary"
                    size="xs"
                    onClick={() =>
                      void patchFeatures({ reviewerModel: parseOverrideString(reviewerModelDraft) })
                    }
                  >
                    {t("settingsSaveBtn")}
                  </Button>
                </div>
              }
            />
          ) : null}
          <div className="border-t border-[var(--border-hairline)] py-3 space-y-2">
            <div>
              <div className="text-[13px] font-medium text-[var(--text-primary)]">
                {t("settingsGoalsEnvNoteTitle")}
              </div>
              <div className="text-[12px] text-[var(--text-secondary)]">
                {t("settingsGoalsEnvNoteDesc")}
              </div>
            </div>
            <textarea
              aria-label={t("settingsGoalsEnvNoteTitle")}
              maxLength={8000}
              rows={4}
              value={envDraft}
              onChange={(e) => setEnvDraft(e.target.value)}
              placeholder={t("settingsGoalsEnvNotePlaceholder")}
              className="w-full rounded-[8px] border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-2 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--accent)]"
            />
            <div className="flex items-center justify-between text-[11.5px] text-[var(--text-tertiary)]">
              <span>{envDraft.length} / 8000</span>
              <Button
                variant="secondary"
                size="xs"
                loading={saving}
                onClick={() => void patchFeatures({ environmentNote: envDraft.trim() })}
              >
                {t("settingsSaveBtn")}
              </Button>
            </div>
          </div>
        </SettingsGroup>

        {/* 3. Task Policies (Schedule, Activity, DSH-WEB, To-dos, Inspection) */}
        {policyGroups.map(({ group, titleKey }) => {
          const fields = TASK_POLICY_FIELDS.filter((f) => f.group === group);
          return (
            <div key={group}>
              <SectionLabel>{t(titleKey)}</SectionLabel>
              <SettingsGroup>
                {fields.map((field) => (
                  <PolicyFieldRow
                    key={field.key}
                    field={field}
                    stored={features?.taskPolicy?.[field.key]}
                    disabled={disabled}
                    locale={locale}
                    onSave={handleSavePolicy}
                  />
                ))}
              </SettingsGroup>
            </div>
          );
        })}

        {/* 4. Auto-Accept Rules */}
        <SectionLabel
          action={
            <Button
              variant="secondary"
              size="xs"
              leftIcon={<Plus strokeWidth={1.75} />}
              onClick={() => setAddingRule((v) => !v)}
            >
              {t("settingsGoalsAutoAcceptAddBtn")}
            </Button>
          }
        >
          {t("settingsGoalsGroupAutoAccept")}
        </SectionLabel>
        <SettingsGroup>
          <div className="py-2.5 text-[12px] text-[var(--text-secondary)]">
            {t("settingsGoalsAutoAcceptDesc")}
          </div>
          {rules.length === 0 ? (
            <div className="border-t border-[var(--border-hairline)] py-3 text-[12px] text-[var(--text-tertiary)]">
              {t("settingsGoalsAutoAcceptEmpty")}
            </div>
          ) : (
            rules.map((rule) => (
              <SettingsRow
                key={rule.id}
                title={
                  <span className="inline-flex items-center gap-2">
                    <span>{rule.name}</span>
                    <Badge tone={rule.enabled ? "success" : "neutral"} size="sm" dot>
                      {rule.enabled ? t("settingsOn") : t("settingsOff")}
                    </Badge>
                  </span>
                }
                description={[
                  rule.routineId ? `Routine: ${rule.routineId}` : null,
                  rule.botId ? `Bot: ${rule.botId}` : null,
                  rule.sourceKind ? `Source: ${rule.sourceKind}` : null,
                  `${rule.matchCount}×`,
                ]
                  .filter(Boolean)
                  .join(" · ")}
                control={
                  <div className="flex items-center gap-1.5">
                    <Switch
                      checked={rule.enabled}
                      ariaLabel={rule.name}
                      onCheckedChange={(enabled) => {
                        void api
                          ?.updateOutcomeAutoAcceptRule?.(rule.id, { enabled })
                          .then((updated) =>
                            setRules((prev) =>
                              prev.map((r) => (r.id === updated.id ? updated : r)),
                            ),
                          );
                      }}
                    />
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => {
                        void api
                          ?.deleteOutcomeAutoAcceptRule?.(rule.id)
                          .then(() =>
                            setRules((prev) => prev.filter((r) => r.id !== rule.id)),
                          );
                      }}
                    >
                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                    </Button>
                  </div>
                }
              />
            ))
          )}
          {addingRule ? (
            <form
              onSubmit={(e) => void handleCreateRule(e)}
              className="border-t border-[var(--border-hairline)] py-3 space-y-2"
            >
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                <input
                  required
                  value={ruleName}
                  onChange={(e) => setRuleName(e.target.value)}
                  placeholder={t("settingsGoalsAutoAcceptNameLabel")}
                  className="bs-settings-input"
                />
                <input
                  value={ruleRoutineId}
                  onChange={(e) => setRuleRoutineId(e.target.value)}
                  placeholder={t("settingsGoalsAutoAcceptRoutineLabel")}
                  className="bs-settings-input"
                />
                <input
                  value={ruleBotId}
                  onChange={(e) => setRuleBotId(e.target.value)}
                  placeholder={t("settingsGoalsAutoAcceptBotLabel")}
                  className="bs-settings-input"
                />
                <input
                  value={ruleSourceKind}
                  onChange={(e) => setRuleSourceKind(e.target.value)}
                  placeholder={t("settingsGoalsAutoAcceptSourceLabel")}
                  className="bs-settings-input"
                />
              </div>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" size="xs" onClick={() => setAddingRule(false)}>
                  {t("cancel")}
                </Button>
                <Button variant="primary" size="xs" type="submit" disabled={!ruleName.trim()}>
                  {t("settingsSaveBtn")}
                </Button>
              </div>
            </form>
          ) : null}
        </SettingsGroup>

        {/* 5. Calendar (iCal Feeds, CalDAV Sync Accounts & External Google Calendar Overlay) */}
        <SectionLabel>{t("settingsGoalsGroupCalendar")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            title={t("settingsGoalsCalendarFeedsTitle")}
            description={t("settingsGoalsCalendarFeedsDesc")}
            control={
              <Button
                variant="secondary"
                size="xs"
                leftIcon={<Plus strokeWidth={1.75} />}
                onClick={() => {
                  void api
                    ?.createCalendarFeed?.(`BotSeat ${feeds.length + 1}`)
                    .then((created) => setFeeds((prev) => [...prev, created]));
                }}
              >
                {t("settingsGoalsCalendarFeedsAddBtn")}
              </Button>
            }
          />
          {feeds.map((feed) => (
            <SettingsRow
              key={feed.id}
              title={feed.name}
              description={<span className="font-mono text-[11px] break-all">{feed.url}</span>}
              control={
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => {
                    void api
                      ?.deleteCalendarFeed?.(feed.id)
                      .then(() => setFeeds((prev) => prev.filter((f) => f.id !== feed.id)));
                  }}
                >
                  <Trash2 className="size-3.5" strokeWidth={1.75} />
                </Button>
              }
            />
          ))}

          <SettingsRow
            title={t("settingsGoalsCalendarCaldavTitle")}
            description={t("settingsGoalsCalendarCaldavDesc")}
            control={
              <Button
                variant="secondary"
                size="xs"
                leftIcon={<Plus strokeWidth={1.75} />}
                onClick={() => {
                  void api
                    ?.createCalendarSyncAccount?.(`CalDAV ${accounts.length + 1}`)
                    .then((created) => setAccounts((prev) => [...prev, created]));
                }}
              >
                {t("settingsGoalsCalendarCaldavAddBtn")}
              </Button>
            }
          />
          {accounts.map((acc) => (
            <SettingsRow
              key={acc.id}
              title={acc.label}
              description={`${acc.username} · ${acc.caldavUrl}`}
              control={
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => {
                    void api
                      ?.deleteCalendarSyncAccount?.(acc.id)
                      .then(() => setAccounts((prev) => prev.filter((a) => a.id !== acc.id)));
                  }}
                >
                  <Trash2 className="size-3.5" strokeWidth={1.75} />
                </Button>
              }
            />
          ))}

          {/* External Google Calendar Overlay — Unimplemented */}
          <SettingsRow
            title={t("settingsGoalsCalendarExternalTitle")}
            description={t("settingsGoalsCalendarExternalDesc")}
            unimplemented
            unimplementedReasonKey="settingsUnimplementedBackendHint"
            locale={locale}
            control={
              <select disabled className="bs-settings-select w-[160px]">
                <option>{t("settingsUnavailable")}</option>
              </select>
            }
          />
        </SettingsGroup>
      </fieldset>
    </div>
  );
}
