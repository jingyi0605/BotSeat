import { useEffect, useMemo, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { Badge, Button, Select } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { profileLabel } from "../onboarding/providers";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  ExecutorProfile,
  InferenceModelOption,
  InferenceProviderView,
  TaskReasoningLevel,
} from "../../lib/types";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";
import { mergeProfileFields } from "./taskSettingsMerge";

const PROFILE_NAME_RE = /^[a-z][a-z0-9_-]{0,63}$/;
const MAX_PROFILES = 20;

const REASONING_LEVELS: ReadonlyArray<{ value: TaskReasoningLevel; key: AppMessageKey }> = [
  { value: "off", key: "helperReasoningOff" },
  { value: "minimal", key: "helperReasoningMinimal" },
  { value: "low", key: "helperReasoningLow" },
  { value: "medium", key: "helperReasoningMedium" },
  { value: "high", key: "helperReasoningHigh" },
  { value: "xhigh", key: "helperReasoningXhigh" },
  { value: "max", key: "helperReasoningMax" },
];

/** Levels the selected model accepts: unknown catalog → all, empty list → only "off". */
function allowedLevels(levels: string[] | undefined): TaskReasoningLevel[] {
  const all = REASONING_LEVELS.map((l) => l.value);
  if (!levels) return all;
  return levels.length ? all.filter((v) => levels.includes(v)) : ["off"];
}

function fitReasoning(current: TaskReasoningLevel, levels: string[] | undefined): TaskReasoningLevel {
  const allowed = allowedLevels(levels);
  if (allowed.includes(current)) return current;
  return allowed.includes("medium") ? "medium" : (allowed[0] ?? "off");
}

interface ProfileDraft {
  name: string;
  description: string;
  providerId: string;
  modelId: string;
  reasoning: TaskReasoningLevel;
}

const emptyDraft = (defaultProvider = "", defaultModel = ""): ProfileDraft => ({
  name: "",
  description: "",
  providerId: defaultProvider,
  modelId: defaultModel,
  reasoning: "medium",
});

/**
 * Spec 005.4 — "Background helper models" block on the personal-space Model page.
 * Edits Spec 005.3 executor profiles; saving keeps the tool switches owned by the
 * "Tools & Permissions" page (read-modify-write). Never mounted in enterprise spaces.
 */
export function ExecutorProfilesSection({
  api,
  locale,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [profiles, setProfiles] = useState<ExecutorProfile[]>([]);
  const [defaultProfile, setDefaultProfile] = useState<string>("");
  const [providers, setProviders] = useState<InferenceProviderView[]>([]);
  const [modelsByProvider, setModelsByProvider] = useState<Record<string, InferenceModelOption[]>>(
    {},
  );

  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<ProfileDraft>(emptyDraft());
  const [draftError, setDraftError] = useState<string | null>(null);

  const [saving, setSaving] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "info" | "danger"; text: string } | null>(null);

  useEffect(() => {
    if (!api?.getTaskSettings) return;
    let active = true;
    void api
      .getTaskSettings()
      .then((cfg) => {
        if (!active) return;
        setProfiles(cfg.executorProfiles ?? []);
        setDefaultProfile(cfg.defaultExecutorProfile ?? "");
      })
      .catch(() => {});
    if (api.getInferenceSettings) {
      void api
        .getInferenceSettings()
        .then((inf) => {
          if (!active) return;
          setProviders((inf.providers ?? []).filter((p) => p.connected && p.enabled));
          if (inf.modelProviderId && Array.isArray(inf.models)) {
            setModelsByProvider((prev) => ({ ...prev, [inf.modelProviderId]: inf.models }));
          }
        })
        .catch(() => {});
    }
    return () => {
      active = false;
    };
  }, [api]);

  const loadModelsForProvider = (providerId: string) => {
    if (!providerId || !api?.getInferenceSettings || modelsByProvider[providerId]) return;
    void api
      .getInferenceSettings(providerId)
      .then((inf) => {
        setModelsByProvider((prev) => ({
          ...prev,
          [providerId]: Array.isArray(inf.models) ? inf.models : [],
        }));
      })
      .catch(() => {});
  };

  const draftProviderModels = useMemo(
    () => modelsByProvider[draft.providerId] ?? [],
    [modelsByProvider, draft.providerId],
  );

  // Reconcile draft.modelId once the selected provider's catalog loads asynchronously.
  useEffect(() => {
    if (!editing || draftProviderModels.length === 0) return;
    if (!draft.modelId || !draftProviderModels.some((m) => m.id === draft.modelId)) {
      setDraft((d) => ({ ...d, modelId: draftProviderModels[0]?.id ?? "" }));
    }
  }, [editing, draft.modelId, draftProviderModels]);

  // Keep the thinking effort within what the selected model supports.
  const draftLevels = draftProviderModels.find((m) => m.id === draft.modelId)?.reasoningLevels;
  useEffect(() => {
    if (!editing) return;
    setDraft((d) => {
      const next = fitReasoning(d.reasoning, draftLevels);
      return next === d.reasoning ? d : { ...d, reasoning: next };
    });
  }, [editing, draftLevels]);

  const markDirty = () => {
    setDirty(true);
    setFeedback(null);
  };

  const openAdd = () => {
    const firstProvider = providers[0]?.id ?? "";
    const firstModel = firstProvider ? (modelsByProvider[firstProvider]?.[0]?.id ?? "") : "";
    if (firstProvider) loadModelsForProvider(firstProvider);
    setEditingIndex(null);
    setEditing(true);
    setDraft(emptyDraft(firstProvider, firstModel));
    setDraftError(null);
  };

  const openEdit = (idx: number) => {
    const target = profiles[idx];
    if (!target) return;
    loadModelsForProvider(target.providerId);
    setEditingIndex(idx);
    setEditing(true);
    setDraft({
      name: target.name,
      description: target.description,
      providerId: target.providerId,
      modelId: target.modelId,
      reasoning: target.reasoning,
    });
    setDraftError(null);
  };

  const applyDraft = () => {
    const name = draft.name.trim();
    const description = draft.description.trim();
    const providerId = draft.providerId.trim();
    const modelId = draft.modelId.trim();
    if (!PROFILE_NAME_RE.test(name)) {
      setDraftError(t("helperValidationName"));
      return;
    }
    if (profiles.some((p, i) => p.name === name && i !== editingIndex)) {
      setDraftError(t("helperValidationDuplicate"));
      return;
    }
    if (!description || description.length > 500) {
      setDraftError(t("helperValidationWhen"));
      return;
    }
    if (!providerId || !modelId) {
      setDraftError(t("helperValidationModel"));
      return;
    }
    const existing = editingIndex !== null ? profiles[editingIndex] : undefined;
    const next: ExecutorProfile = {
      name,
      description,
      providerId,
      modelId,
      reasoning: draft.reasoning,
      ...(existing?.contextWindowLimit !== undefined
        ? { contextWindowLimit: existing.contextWindowLimit }
        : {}),
      ...(existing?.compactionThresholdPercent !== undefined
        ? { compactionThresholdPercent: existing.compactionThresholdPercent }
        : {}),
    };
    if (existing && defaultProfile === existing.name && existing.name !== name) {
      setDefaultProfile(name);
    }
    setProfiles((prev) =>
      editingIndex !== null && prev[editingIndex]
        ? prev.map((p, i) => (i === editingIndex ? next : p))
        : [...prev, next],
    );
    setEditing(false);
    setEditingIndex(null);
    setDraftError(null);
    markDirty();
  };

  const removeProfile = (idx: number) => {
    const removed = profiles[idx];
    setProfiles((prev) => prev.filter((_, i) => i !== idx));
    if (removed && defaultProfile === removed.name) setDefaultProfile("");
    markDirty();
  };

  const save = async () => {
    if (!api?.getTaskSettings || !api.updateTaskSettings) return;
    setSaving(true);
    setFeedback(null);
    try {
      const latest = await api.getTaskSettings();
      const saved = await api.updateTaskSettings(
        mergeProfileFields(latest, {
          executorProfiles: profiles,
          defaultExecutorProfile: defaultProfile,
        }),
      );
      setProfiles(saved.executorProfiles ?? []);
      setDefaultProfile(saved.defaultExecutorProfile ?? "");
      setDirty(false);
      setFeedback({ tone: "info", text: t("helperSaved") });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setFeedback({ tone: "danger", text: `${t("helperSaveFailed")}: ${msg}` });
    } finally {
      setSaving(false);
    }
  };

  const reasoningLabel = (value: string) => {
    const item = REASONING_LEVELS.find((l) => l.value === value);
    return item ? t(item.key) : value;
  };

  return (
    <section data-testid="helper-models-section">
      <SectionLabel
        action={
          <Button
            variant="secondary"
            size="xs"
            disabled={profiles.length >= MAX_PROFILES || editing}
            onClick={openAdd}
            data-testid="helper-add-btn"
            title={profiles.length >= MAX_PROFILES ? t("helperLimit") : undefined}
          >
            <Plus className="size-3.5" strokeWidth={1.75} />
            <span>{t("helperModelsAdd")}</span>
          </Button>
        }
      >
        {t("helperModelsHeading")}
      </SectionLabel>
      <p className="mb-2 px-1 text-[12px] leading-[17px] text-[var(--text-secondary)]">
        {t("helperModelsDesc")}
      </p>

      <SettingsGroup>
        {profiles.length === 0 ? (
          <div className="px-4 py-3.5 text-[12.5px] text-[var(--text-secondary)]">
            {t("helperModelsEmpty")}
          </div>
        ) : (
          profiles.map((profile, idx) => {
            const isDefault = defaultProfile === profile.name;
            return (
              <SettingsRow
                key={profile.name}
                title={
                  <span className="inline-flex flex-wrap items-center gap-2">
                    <span className="font-mono text-[12.5px]">{profile.name}</span>
                    {isDefault ? (
                      <Badge tone="accent" size="sm">
                        {t("helperDefaultBadge")}
                      </Badge>
                    ) : null}
                    <Badge tone="neutral" size="sm">
                      {profile.modelId} · {reasoningLabel(profile.reasoning)}
                    </Badge>
                  </span>
                }
                description={profile.description}
                control={
                  <div className="flex items-center gap-1.5">
                    {!isDefault ? (
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => {
                          setDefaultProfile(profile.name);
                          markDirty();
                        }}
                      >
                        {t("helperSetDefault")}
                      </Button>
                    ) : null}
                    <Button variant="ghost" size="xs" onClick={() => openEdit(idx)}>
                      {t("helperEdit")}
                    </Button>
                    <Button
                      variant="ghost"
                      size="xs"
                      aria-label={tv("helperDelete", { name: profile.name })}
                      onClick={() => removeProfile(idx)}
                    >
                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                    </Button>
                  </div>
                }
              />
            );
          })
        )}

        {profiles.length > 0 ? (
          <SettingsRow
            title={t("helperDefaultLabel")}
            description={t("helperDefaultDesc")}
            control={
              <Select
                aria-label={t("helperDefaultLabel")}
                value={defaultProfile}
                onValueChange={(v) => {
                  setDefaultProfile(v);
                  markDirty();
                }}
                options={[
                  { value: "", label: t("helperDefaultNone") },
                  ...profiles.map((p) => ({ value: p.name, label: p.name })),
                ]}
              />
            }
          />
        ) : null}
      </SettingsGroup>

      {editing ? (
        <SettingsGroup className="mt-3 space-y-3 p-4" testId="helper-profile-editor">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <label className="space-y-1 text-[12px]">
              <span className="font-medium text-[var(--text-primary)]">{t("helperNameLabel")}</span>
              <input
                type="text"
                aria-label={t("helperNameLabel")}
                value={draft.name}
                onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
                placeholder={t("helperNamePlaceholder")}
                className="bs-settings-input w-full font-mono"
              />
              <span className="block text-[11px] text-[var(--text-tertiary)]">
                {t("helperNameHint")}
              </span>
            </label>
            <label className="space-y-1 text-[12px]">
              <span className="font-medium text-[var(--text-primary)]">
                {t("helperReasoningLabel")}
              </span>
              <Select
                aria-label={t("helperReasoningLabel")}
                value={draft.reasoning}
                onValueChange={(v) => setDraft((d) => ({ ...d, reasoning: v as TaskReasoningLevel }))}
                options={REASONING_LEVELS.filter((l) =>
                  allowedLevels(draftLevels).includes(l.value),
                ).map((l) => ({ value: l.value, label: t(l.key) }))}
              />
            </label>
          </div>

          <label className="block space-y-1 text-[12px]">
            <span className="font-medium text-[var(--text-primary)]">{t("helperWhenLabel")}</span>
            <input
              type="text"
              aria-label={t("helperWhenLabel")}
              value={draft.description}
              onChange={(e) => setDraft((d) => ({ ...d, description: e.target.value }))}
              placeholder={t("helperWhenPlaceholder")}
              maxLength={500}
              className="bs-settings-input w-full"
            />
          </label>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <label className="space-y-1 text-[12px]">
              <span className="font-medium text-[var(--text-primary)]">
                {t("helperProviderLabel")}
              </span>
              {providers.length > 0 ? (
                <Select
                  aria-label={t("helperProviderLabel")}
                  value={draft.providerId}
                  onValueChange={(v) => {
                    loadModelsForProvider(v);
                    const nextModels = modelsByProvider[v] ?? [];
                    setDraft((d) => ({
                      ...d,
                      providerId: v,
                      modelId: nextModels.some((m) => m.id === d.modelId)
                        ? d.modelId
                        : (nextModels[0]?.id ?? ""),
                    }));
                  }}
                  options={providers.map((p) => ({
                    value: p.id,
                    label: profileLabel(p, providers) || p.id,
                  }))}
                />
              ) : (
                <input
                  type="text"
                  aria-label={t("helperProviderLabel")}
                  value={draft.providerId}
                  onChange={(e) => setDraft((d) => ({ ...d, providerId: e.target.value }))}
                  placeholder={t("helperProviderPlaceholder")}
                  className="bs-settings-input w-full font-mono"
                />
              )}
            </label>
            <label className="space-y-1 text-[12px]">
              <span className="font-medium text-[var(--text-primary)]">{t("helperModelLabel")}</span>
              {draftProviderModels.length > 0 ? (
                <Select
                  aria-label={t("helperModelLabel")}
                  value={draft.modelId}
                  onValueChange={(v) => setDraft((d) => ({ ...d, modelId: v }))}
                  options={draftProviderModels.map((m) => ({ value: m.id, label: m.name || m.id }))}
                />
              ) : (
                <input
                  type="text"
                  aria-label={t("helperModelLabel")}
                  value={draft.modelId}
                  onChange={(e) => setDraft((d) => ({ ...d, modelId: e.target.value }))}
                  placeholder={t("helperModelPlaceholder")}
                  className="bs-settings-input w-full font-mono"
                />
              )}
            </label>
          </div>

          {draftError ? (
            <p className="text-[12px] text-[var(--status-danger-fg)]">{draftError}</p>
          ) : null}

          <div className="flex items-center justify-end gap-2">
            <Button
              variant="ghost"
              size="xs"
              onClick={() => {
                setEditing(false);
                setEditingIndex(null);
                setDraftError(null);
              }}
            >
              {t("helperCancel")}
            </Button>
            <Button variant="primary" size="xs" data-testid="helper-apply-btn" onClick={applyDraft}>
              {t("helperApply")}
            </Button>
          </div>
        </SettingsGroup>
      ) : null}

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 px-1">
        <span
          className={
            feedback?.tone === "danger"
              ? "text-[12px] text-[var(--status-danger-fg)]"
              : "text-[12px] text-[var(--text-secondary)]"
          }
          data-testid="helper-feedback"
        >
          {feedback?.text ?? ""}
        </span>
        <Button
          variant="primary"
          size="xs"
          loading={saving}
          disabled={!api?.updateTaskSettings || !dirty}
          onClick={() => void save()}
          data-testid="helper-save-btn"
        >
          {t("helperSave")}
        </Button>
      </div>
    </section>
  );
}
