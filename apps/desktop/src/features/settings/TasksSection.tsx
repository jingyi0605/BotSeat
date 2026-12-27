import { useEffect, useMemo, useState } from "react";
import { Plus, Trash2, X } from "lucide-react";
import { Badge, Banner, Button, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { profileLabel } from "../onboarding/providers";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  ExecutorProfile,
  InferenceModelOption,
  InferenceProviderView,
  TaskConfiguration,
  TaskReasoningLevel,
} from "../../lib/types";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

const PROFILE_NAME_RE = /^[a-z][a-z0-9_-]{0,63}$/;
const TOOL_ID_RE = /^[A-Z][A-Z0-9_]{0,63}$/;
const MAX_PROFILES = 20;
const MAX_DISABLED_TOOLS = 100;

const REASONING_LEVELS: ReadonlyArray<TaskReasoningLevel> = [
  "off",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
];

const QUICK_TOOL_IDENTIFIERS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "SHELL", label: "Shell (+ AwaitShell)" },
  { id: "OPENAI_COMPUTER_USE", label: "Computer (GUI)" },
  { id: "SCREENSHOT", label: "Screenshot" },
  { id: "BROWSER_NAVIGATE", label: "browser_navigate" },
  { id: "BROWSER_CLICK", label: "browser_click" },
  { id: "WEBSEARCH", label: "WebSearch" },
  { id: "WEBFETCH", label: "WebFetch" },
  { id: "READFILE", label: "ReadFile" },
  { id: "WRITEFILE", label: "WriteFile" },
  { id: "TASK", label: "Task" },
];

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

export function TasksSection({
  api,
  locale,
  isEnterprise,
  enterprisePaused = false,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  enterprisePaused?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [profiles, setProfiles] = useState<ExecutorProfile[]>([]);
  const [defaultProfile, setDefaultProfile] = useState<string>("");
  const [graphicalAvailable, setGraphicalAvailable] = useState<boolean>(true);
  const [disabledTools, setDisabledTools] = useState<string[]>([]);

  const [providers, setProviders] = useState<InferenceProviderView[]>([]);
  const [modelsByProvider, setModelsByProvider] = useState<Record<string, InferenceModelOption[]>>(
    {},
  );

  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [addingProfile, setAddingProfile] = useState(false);
  const [draft, setDraft] = useState<ProfileDraft>(emptyDraft());
  const [draftError, setDraftError] = useState<string | null>(null);

  const [customToolInput, setCustomToolInput] = useState("");
  const [toolError, setToolError] = useState<string | null>(null);

  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "info" | "danger"; text: string } | null>(null);

  useEffect(() => {
    if (!api?.getTaskSettings) return;
    let active = true;
    void api
      .getTaskSettings()
      .then((cfg) => {
        if (!active) return;
        setProfiles(isEnterprise ? [] : (cfg.executorProfiles ?? []));
        setDefaultProfile(isEnterprise ? "" : (cfg.defaultExecutorProfile ?? ""));
        setGraphicalAvailable(cfg.graphicalAvailable !== false);
        setDisabledTools(cfg.disabledToolIdentifiers ?? []);
      })
      .catch(() => {});

    // Strictly NEVER fetch model providers in enterprise spaces.
    if (!isEnterprise && api.getInferenceSettings) {
      void api
        .getInferenceSettings()
        .then((inf) => {
          if (!active) return;
          const connected = (inf.providers ?? []).filter((p) => p.connected && p.enabled);
          setProviders(connected);
          if (inf.modelProviderId && Array.isArray(inf.models)) {
            setModelsByProvider((prev) => ({ ...prev, [inf.modelProviderId]: inf.models }));
          }
        })
        .catch(() => {});
    }
    return () => {
      active = false;
    };
  }, [api, isEnterprise]);

  const loadModelsForProvider = (providerId: string) => {
    if (isEnterprise || !providerId || !api?.getInferenceSettings) return;
    if (modelsByProvider[providerId]) return;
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

  // Reconcile draft.modelId whenever the selected provider's catalog finishes loading asynchronously
  useEffect(() => {
    if (!addingProfile || draftProviderModels.length === 0) return;
    if (!draft.modelId || !draftProviderModels.some((m) => m.id === draft.modelId)) {
      setDraft((d) => ({ ...d, modelId: draftProviderModels[0]?.id ?? "" }));
    }
  }, [addingProfile, draft.modelId, draftProviderModels]);

  const openAddProfile = () => {
    const firstProvider = providers[0]?.id ?? "";
    const firstModel = firstProvider ? (modelsByProvider[firstProvider]?.[0]?.id ?? "") : "";
    if (firstProvider) loadModelsForProvider(firstProvider);
    setEditingIndex(null);
    setAddingProfile(true);
    setDraft(emptyDraft(firstProvider, firstModel));
    setDraftError(null);
  };

  const openEditProfile = (idx: number) => {
    const target = profiles[idx];
    if (!target) return;
    loadModelsForProvider(target.providerId);
    setEditingIndex(idx);
    setAddingProfile(true);
    setDraft({
      name: target.name,
      description: target.description,
      providerId: target.providerId,
      modelId: target.modelId,
      reasoning: target.reasoning,
    });
    setDraftError(null);
  };

  const handleApplyDraft = () => {
    const cleanName = draft.name.trim();
    const cleanDesc = draft.description.trim();
    const cleanProvider = draft.providerId.trim();
    const cleanModel = draft.modelId.trim();

    if (!PROFILE_NAME_RE.test(cleanName)) {
      setDraftError(t("tasksProfileValidationName"));
      return;
    }
    const duplicate = profiles.some((p, i) => p.name === cleanName && i !== editingIndex);
    if (duplicate) {
      setDraftError(t("tasksProfileValidationDuplicate"));
      return;
    }
    if (!cleanDesc || cleanDesc.length > 500) {
      setDraftError(t("tasksProfileValidationDesc"));
      return;
    }
    if (!cleanProvider || !cleanModel) {
      setDraftError(t("tasksProfileValidationModel"));
      return;
    }

    const existing = editingIndex !== null ? profiles[editingIndex] : undefined;
    const nextProfile: ExecutorProfile = {
      name: cleanName,
      description: cleanDesc,
      providerId: cleanProvider,
      modelId: cleanModel,
      reasoning: draft.reasoning,
      ...(existing?.contextWindowLimit !== undefined
        ? { contextWindowLimit: existing.contextWindowLimit }
        : {}),
      ...(existing?.compactionThresholdPercent !== undefined
        ? { compactionThresholdPercent: existing.compactionThresholdPercent }
        : {}),
    };

    setProfiles((prev) => {
      if (editingIndex !== null && prev[editingIndex]) {
        const oldName = prev[editingIndex].name;
        const copy = [...prev];
        copy[editingIndex] = nextProfile;
        if (defaultProfile === oldName && oldName !== cleanName) {
          setDefaultProfile(cleanName);
        }
        return copy;
      }
      return [...prev, nextProfile];
    });
    setAddingProfile(false);
    setEditingIndex(null);
    setDraftError(null);
    setFeedback(null);
  };

  const handleRemoveProfile = (idx: number) => {
    const removed = profiles[idx];
    setProfiles((prev) => prev.filter((_, i) => i !== idx));
    if (removed && defaultProfile === removed.name) {
      setDefaultProfile("");
    }
    setFeedback(null);
  };

  const toggleDisabledTool = (id: string) => {
    setToolError(null);
    setFeedback(null);
    setDisabledTools((prev) => {
      if (prev.includes(id)) {
        return prev.filter((item) => item !== id);
      }
      if (prev.length >= MAX_DISABLED_TOOLS) return prev;
      return [...prev, id];
    });
  };

  const handleAddCustomTool = () => {
    const clean = customToolInput.trim().toUpperCase();
    if (!TOOL_ID_RE.test(clean)) {
      setToolError(t("tasksDisabledToolsInvalidId"));
      return;
    }
    if (!disabledTools.includes(clean) && disabledTools.length < MAX_DISABLED_TOOLS) {
      setDisabledTools((prev) => [...prev, clean]);
    }
    setCustomToolInput("");
    setToolError(null);
    setFeedback(null);
  };

  const handleSave = async () => {
    if (!api?.updateTaskSettings || enterprisePaused) return;
    setSaving(true);
    setFeedback(null);
    try {
      const payload: TaskConfiguration = isEnterprise
        ? {
            executorProfiles: [],
            graphicalAvailable,
            disabledToolIdentifiers: disabledTools,
          }
        : {
            executorProfiles: profiles,
            ...(defaultProfile ? { defaultExecutorProfile: defaultProfile } : {}),
            graphicalAvailable,
            disabledToolIdentifiers: disabledTools,
          };
      const saved = await api.updateTaskSettings(payload);
      setProfiles(isEnterprise ? [] : (saved.executorProfiles ?? []));
      setDefaultProfile(isEnterprise ? "" : (saved.defaultExecutorProfile ?? ""));
      setGraphicalAvailable(saved.graphicalAvailable !== false);
      setDisabledTools(saved.disabledToolIdentifiers ?? []);
      setFeedback({ tone: "info", text: t("tasksSavedFeedback") });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setFeedback({ tone: "danger", text: `${t("tasksSaveFailed")}: ${msg}` });
    } finally {
      setSaving(false);
    }
  };

  return (
    <div data-testid="settings-tasks-panel" className="space-y-4">
      <SettingsIntro>
        {isEnterprise ? t("tasksSettingsEnterpriseIntro") : t("tasksSettingsIntro")}
      </SettingsIntro>

      {isEnterprise ? (
        <Banner
          tone="info"
          heading={t("tasksSettingsEnterpriseBannerTitle")}
          data-testid="tasks-enterprise-banner"
        >
          {t("tasksSettingsEnterpriseBannerDesc")}
        </Banner>
      ) : (
        <section data-testid="tasks-executor-profiles-section">
          <SectionLabel
            action={
              <Button
                variant="secondary"
                size="xs"
                disabled={profiles.length >= MAX_PROFILES || addingProfile}
                onClick={openAddProfile}
                data-testid="tasks-add-profile-btn"
              >
                <Plus className="size-3.5" strokeWidth={1.75} />
                <span>{t("tasksProfileAddBtn")}</span>
              </Button>
            }
          >
            {t("tasksProfilesHeading")} ({profiles.length}/{MAX_PROFILES})
          </SectionLabel>

          <SettingsGroup>
            {profiles.length === 0 ? (
              <div className="px-4 py-3.5 text-[12.5px] text-[var(--text-secondary)]">
                {t("tasksProfilesEmpty")}
              </div>
            ) : (
              profiles.map((profile, idx) => {
                const isDef = defaultProfile === profile.name;
                return (
                  <SettingsRow
                    key={profile.name}
                    title={
                      <span className="inline-flex flex-wrap items-center gap-2">
                        <span className="font-mono text-[12.5px]">{profile.name}</span>
                        {isDef ? (
                          <Badge tone="accent" size="sm">
                            {t("tasksProfileDefaultBadge")}
                          </Badge>
                        ) : null}
                        <Badge tone="neutral" size="sm">
                          {profile.providerId}/{profile.modelId} · {profile.reasoning}
                        </Badge>
                      </span>
                    }
                    description={profile.description}
                    control={
                      <div className="flex items-center gap-1.5">
                        {!isDef ? (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() => setDefaultProfile(profile.name)}
                          >
                            {t("tasksProfileSetDefaultBtn")}
                          </Button>
                        ) : null}
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => openEditProfile(idx)}
                        >
                          {t("tasksProfileEditBtn")}
                        </Button>
                        <Button
                          variant="ghost"
                          size="xs"
                          aria-label={`${t("tasksProfileDeleteBtn")} ${profile.name}`}
                          onClick={() => handleRemoveProfile(idx)}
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
                title={t("tasksDefaultProfileLabel")}
                description={t("tasksDefaultProfileDesc")}
                control={
                  <Select
                    aria-label={t("tasksDefaultProfileLabel")}
                    value={defaultProfile}
                    onValueChange={(v) => setDefaultProfile(v)}
                    options={[
                      { value: "", label: t("tasksDefaultProfileNone") },
                      ...profiles.map((p) => ({ value: p.name, label: p.name })),
                    ]}
                  />
                }
              />
            ) : null}
          </SettingsGroup>

          {addingProfile ? (
            <SettingsGroup className="mt-3 p-4 space-y-3" testId="tasks-profile-editor">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="space-y-1 text-[12px]">
                  <span className="font-medium text-[var(--text-primary)]">
                    {t("tasksProfileNameLabel")}
                  </span>
                  <input
                    type="text"
                    aria-label={t("tasksProfileNameLabel")}
                    value={draft.name}
                    onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
                    placeholder={t("tasksProfileNamePlaceholder")}
                    className="bs-settings-input w-full font-mono"
                  />
                  <span className="block text-[11px] text-[var(--text-tertiary)]">
                    {t("tasksProfileNameHint")}
                  </span>
                </label>

                <label className="space-y-1 text-[12px]">
                  <span className="font-medium text-[var(--text-primary)]">
                    {t("tasksProfileReasoningLabel")}
                  </span>
                  <Select
                    aria-label={t("tasksProfileReasoningLabel")}
                    value={draft.reasoning}
                    onValueChange={(v) =>
                      setDraft((d) => ({ ...d, reasoning: v as TaskReasoningLevel }))
                    }
                    options={REASONING_LEVELS.map((lvl) => ({ value: lvl, label: lvl }))}
                  />
                </label>
              </div>

              <label className="block space-y-1 text-[12px]">
                <span className="font-medium text-[var(--text-primary)]">
                  {t("tasksProfileDescLabel")}
                </span>
                <input
                  type="text"
                  aria-label={t("tasksProfileDescLabel")}
                  value={draft.description}
                  onChange={(e) => setDraft((d) => ({ ...d, description: e.target.value }))}
                  placeholder={t("tasksProfileDescPlaceholder")}
                  maxLength={500}
                  className="bs-settings-input w-full"
                />
              </label>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="space-y-1 text-[12px]">
                  <span className="font-medium text-[var(--text-primary)]">
                    {t("tasksProfileProviderLabel")}
                  </span>
                  {providers.length > 0 ? (
                    <Select
                      aria-label={t("tasksProfileProviderLabel")}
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
                      aria-label={t("tasksProfileProviderLabel")}
                      value={draft.providerId}
                      onChange={(e) => setDraft((d) => ({ ...d, providerId: e.target.value }))}
                      placeholder={t("tasksProfileProviderPlaceholder")}
                      className="bs-settings-input w-full font-mono"
                    />
                  )}
                </label>

                <label className="space-y-1 text-[12px]">
                  <span className="font-medium text-[var(--text-primary)]">
                    {t("tasksProfileModelLabel")}
                  </span>
                  {draftProviderModels.length > 0 ? (
                    <Select
                      aria-label={t("tasksProfileModelLabel")}
                      value={draft.modelId}
                      onValueChange={(v) => setDraft((d) => ({ ...d, modelId: v }))}
                      options={draftProviderModels.map((m) => ({
                        value: m.id,
                        label: m.name || m.id,
                      }))}
                    />
                  ) : (
                    <input
                      type="text"
                      aria-label={t("tasksProfileModelLabel")}
                      value={draft.modelId}
                      onChange={(e) => setDraft((d) => ({ ...d, modelId: e.target.value }))}
                      placeholder={t("tasksProfileModelPlaceholder")}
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
                    setAddingProfile(false);
                    setEditingIndex(null);
                    setDraftError(null);
                  }}
                >
                  {t("tasksProfileCancelBtn")}
                </Button>
                <Button
                  variant="primary"
                  size="xs"
                  data-testid="tasks-profile-apply-btn"
                  onClick={handleApplyDraft}
                >
                  {t("tasksProfileConfirmBtn")}
                </Button>
              </div>
            </SettingsGroup>
          ) : null}
        </section>
      )}

      {/* Graphical worker toggle (available in both Personal and Enterprise spaces) */}
      <section>
        <SectionLabel>{t("tasksGraphicalHeading")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            title={t("tasksGraphicalTitle")}
            description={t("tasksGraphicalDesc")}
            control={
              <Switch
                ariaLabel={t("tasksGraphicalTitle")}
                checked={graphicalAvailable}
                disabled={enterprisePaused}
                onCheckedChange={(checked) => {
                  setGraphicalAvailable(checked);
                  setFeedback(null);
                }}
              />
            }
          />
        </SettingsGroup>
      </section>

      {/* Global disabled tools (available in both Personal and Enterprise spaces) */}
      <section data-testid="tasks-disabled-tools-section">
        <SectionLabel>
          {t("tasksDisabledToolsHeading")} ({disabledTools.length}/{MAX_DISABLED_TOOLS})
        </SectionLabel>
        <SettingsGroup className="p-4 space-y-3">
          <p className="text-[12px] text-[var(--text-secondary)]">{t("tasksDisabledToolsDesc")}</p>

          <div className="space-y-1.5">
            <div className="text-[11.5px] font-medium text-[var(--text-tertiary)]">
              {t("tasksDisabledToolsQuickLabel")}
            </div>
            <div className="flex flex-wrap gap-1.5">
              {QUICK_TOOL_IDENTIFIERS.map((tool) => {
                const isDisabled = disabledTools.includes(tool.id);
                return (
                  <Button
                    key={tool.id}
                    variant={isDisabled ? "danger" : "secondary"}
                    size="xs"
                    disabled={enterprisePaused}
                    data-testid={`tasks-toggle-tool-${tool.id}`}
                    onClick={() => toggleDisabledTool(tool.id)}
                  >
                    <span className="font-mono text-[11.5px]">{tool.label}</span>
                  </Button>
                );
              })}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <input
              type="text"
              aria-label={t("tasksDisabledToolsHeading")}
              value={customToolInput}
              disabled={enterprisePaused}
              onChange={(e) => {
                setCustomToolInput(e.target.value);
                setToolError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  handleAddCustomTool();
                }
              }}
              placeholder={t("tasksDisabledToolsCustomPlaceholder")}
              className="bs-settings-input flex-1 min-w-[220px] font-mono"
            />
            <Button
              variant="secondary"
              size="xs"
              disabled={enterprisePaused || disabledTools.length >= MAX_DISABLED_TOOLS}
              onClick={handleAddCustomTool}
              data-testid="tasks-add-disabled-tool-btn"
            >
              {t("tasksDisabledToolsAddBtn")}
            </Button>
          </div>

          {toolError ? (
            <p className="text-[12px] text-[var(--status-danger-fg)]">{toolError}</p>
          ) : null}

          {disabledTools.length === 0 ? (
            <p className="text-[12px] text-[var(--text-tertiary)]">{t("tasksDisabledToolsEmpty")}</p>
          ) : (
            <div className="flex flex-wrap gap-1.5 pt-1" data-testid="tasks-disabled-tools-chips">
              {disabledTools.map((id) => (
                <Badge key={id} tone="warning" size="sm">
                  <span className="inline-flex items-center gap-1 font-mono">
                    {id}
                    <button
                      type="button"
                      disabled={enterprisePaused}
                      aria-label={`Remove ${id}`}
                      onClick={() => toggleDisabledTool(id)}
                      className="cursor-pointer opacity-75 hover:opacity-100"
                    >
                      <X className="size-3" strokeWidth={2} />
                    </button>
                  </span>
                </Badge>
              ))}
            </div>
          )}
        </SettingsGroup>
      </section>

      <div className="flex flex-wrap items-center justify-between gap-2 px-1 pt-2">
        <span
          className={
            feedback?.tone === "danger"
              ? "text-[12px] text-[var(--status-danger-fg)]"
              : "text-[12px] text-[var(--text-secondary)]"
          }
          data-testid="tasks-settings-feedback"
        >
          {feedback?.text ?? (!isEnterprise ? t("tasksProfilesLimitHint") : "")}
        </span>
        <Button
          variant="primary"
          size="xs"
          loading={saving}
          disabled={!api?.updateTaskSettings || enterprisePaused}
          onClick={() => void handleSave()}
          data-testid="tasks-settings-save-btn"
        >
          {t("tasksSaveBtn")}
        </Button>
      </div>
    </div>
  );
}
