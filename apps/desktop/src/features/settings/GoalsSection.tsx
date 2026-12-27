import { useEffect, useState, type FormEvent } from "react";
import { Plus, Trash2 } from "lucide-react";
import { Badge, Button, Select, Switch, type SelectOption } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  FeatureModelOverride,
  FeatureSettingsView,
  OutcomeAutoAcceptRuleView,
  TaskPolicyValue,
} from "../../lib/types";
import { ProviderIcon } from "../onboarding/ProviderIcon";
import { profileLabel } from "../onboarding/providers";
import { TASK_POLICY_FIELDS, type TaskPolicyFieldSpec, type TaskPolicyGroupKey } from "./goalPolicyMeta";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

function overrideToString(val: FeatureModelOverride | string | null | undefined): string {
  if (!val) return "";
  if (typeof val === "string") return val;
  return `${val.providerId}/${val.modelId}`;
}

interface GoalModelOption extends SelectOption {
  override: FeatureModelOverride;
}

async function loadGoalModels(api: WorkspaceApi): Promise<GoalModelOption[]> {
  const view = await api.getInferenceSettings();
  const providers = view.providers.filter((p) => p.connected && p.enabled);
  const groups = await Promise.all(
    providers.map(async (provider) => {
      const catalog = provider.id === view.modelProviderId
        ? view
        : await api.getInferenceSettings(provider.id).catch(() => null);
      const models = catalog?.models ?? [];
      const saved = view.inference;
      // A custom endpoint can have a manually configured model but no catalog.
      const choices = saved?.providerId === provider.id && !models.some((m) => m.id === saved.modelId)
        ? [{ id: saved.modelId, name: saved.modelId }, ...models]
        : models;
      const group = profileLabel(provider, view.providers) || provider.id;
      return choices.map((model) => {
        const override = { providerId: provider.id, modelId: model.id };
        const name = model.name || model.id;
        return {
          value: overrideToString(override),
          override,
          label: providers.length > 1 ? `${name} · ${group}` : name,
          description: name !== model.id ? model.id : undefined,
          group,
          icon: <ProviderIcon icon={provider.icon} />,
        };
      });
    }),
  );
  return groups.flat();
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
            <Select
              aria-label={t(field.titleKey)}
              disabled={disabled || saving}
              value={String(effective ?? field.options?.[0] ?? "")}
              onValueChange={(next) => void commit(next)}
              className="w-[130px]"
              align="end"
              options={(field.options ?? []).map((opt) => ({ value: opt, label: opt }))}
            />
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
  const [models, setModels] = useState<GoalModelOption[] | null>(null);
  const [modelSaveError, setModelSaveError] = useState(false);
  const [envDraft, setEnvDraft] = useState("");
  const [saving, setSaving] = useState(false);

  // Auto-accept rules
  const [rules, setRules] = useState<OutcomeAutoAcceptRuleView[]>([]);
  const [addingRule, setAddingRule] = useState(false);
  const [ruleName, setRuleName] = useState("");
  const [ruleRoutineId, setRuleRoutineId] = useState("");
  const [ruleBotId, setRuleBotId] = useState("");
  const [ruleSourceKind, setRuleSourceKind] = useState("");

  useEffect(() => {
    if (!api) return;
    let active = true;
    const load = async () => {
      const [featRes, rulesRes] = await Promise.all([
        api.getFeatureSettings?.().catch(() => null) ?? Promise.resolve(null),
        api.listOutcomeAutoAcceptRules?.().catch(() => []) ?? Promise.resolve([]),
      ]);
      if (!active) return;
      if (featRes) {
        setFeatures(featRes);
        setEnvDraft(featRes.environmentNote ?? "");
      }
      setRules(rulesRes);
    };
    void load();
    return () => {
      active = false;
    };
  }, [api]);

  useEffect(() => {
    if (!api || isEnterprise) return;
    let active = true;
    setModels(null);
    void loadGoalModels(api).catch(() => []).then((options) => {
      if (active) setModels(options);
    });
    return () => {
      active = false;
    };
  }, [api, isEnterprise]);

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

  const modelRow = (field: "plannerModel" | "reviewerModel") => {
    if (isEnterprise) return null;
    const planner = field === "plannerModel";
    const title = t(planner ? "settingsGoalsPlannerModelTitle" : "settingsGoalsReviewerModelTitle");
    const current = overrideToString(features?.[field]);
    return (
      <SettingsRow
        stackControl
        title={title}
        description={t(planner ? "settingsGoalsPlannerModelDesc" : "settingsGoalsReviewerModelDesc")}
        control={
          <Select
            aria-label={title}
            disabled={disabled || saving || !features || !models || !api?.patchFeatureSettings}
            value={current}
            onValueChange={(value) => {
              if (value === current) return;
              const override = models?.find((model) => model.value === value)?.override ?? null;
              setModelSaveError(false);
              void patchFeatures({ [field]: override }).catch(() => setModelSaveError(true));
            }}
            className="w-[220px]"
            align="end"
            searchable
            searchPlaceholder={t("aiSearch")}
            emptyText={t("aiNoMatches")}
            options={[
              { value: "", label: t("settingsModelUseGlobal") },
              ...(models?.length
                ? models
                : [{ value: "empty", label: t("settingsGoalsNoModels"), disabled: true }]),
            ]}
          />
        }
      />
    );
  };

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
              <Select
                aria-label={t("settingsGoalsPlannerBotTitle")}
                disabled={disabled}
                value={features?.plannerBotId ?? ""}
                onValueChange={(next) => void patchFeatures({ plannerBotId: next || null })}
                className="w-[200px]"
                align="end"
                options={[
                  { value: "", label: t("settingsGoalsUnset") },
                  ...bots.map((b) => ({ value: b.id, label: b.name })),
                ]}
              />
            }
          />
          {modelRow("plannerModel")}
          <SettingsRow
            stackControl
            title={t("settingsGoalsReviewerBotTitle")}
            description={t("settingsGoalsReviewerBotDesc")}
            control={
              <Select
                aria-label={t("settingsGoalsReviewerBotTitle")}
                disabled={disabled}
                value={features?.reviewerBotId ?? ""}
                onValueChange={(next) => void patchFeatures({ reviewerBotId: next || null })}
                className="w-[200px]"
                align="end"
                options={[
                  { value: "", label: t("settingsGoalsUnset") },
                  ...bots.map((b) => ({ value: b.id, label: b.name })),
                ]}
              />
            }
          />
          {modelRow("reviewerModel")}
          {!isEnterprise && modelSaveError ? (
            <p role="alert" className="text-caption text-[var(--status-danger-text)]">
              {t("botSettingsModelSaveFailed")}
            </p>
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
      </fieldset>
    </div>
  );
}
