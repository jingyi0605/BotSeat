import { useCallback, useEffect, useState, type FormEvent } from "react";
import { BarChart3, Bot, Cpu, Monitor, Plus, RefreshCw, Trash2 } from "lucide-react";
import { Badge, Banner, Button, Input, Modal, Select, Spinner, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  FeatureModelOverride,
  FeatureSettingsView,
  ImageGenerationSettingsView,
  ImageModelRef,
  InferenceSettingsView,
  ModelProviderItem,
  PersonalTokenUsageDetailsView,
  PersonalUsagePeriod,
  SettingsWorkspaceSnapshot,
  UsageTaskType,
  WorkspaceTokenUsageView,
} from "../../lib/types";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

const CONTEXT_PRESETS = [64_000, 128_000, 200_000, 256_000, 512_000] as const;
const COMPACTION_PRESETS = [60, 70, 75, 80, 85, 90, 95] as const;

function formatCompactTokens(value: number | null | undefined, unknownLabel: string): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return unknownLabel;
  const n = Math.trunc(value);
  if (Math.abs(n) >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2).replace(/\.0+$/, "")}B`;
  if (Math.abs(n) >= 1_000_000) return `${(n / 1_000_000).toFixed(2).replace(/\.0+$/, "")}M`;
  if (Math.abs(n) >= 10_000) return `${(n / 1_000).toFixed(1).replace(/\.0+$/, "")}K`;
  return n.toLocaleString();
}

function modelOverrideToText(val: FeatureModelOverride | string | null | undefined): string {
  if (!val) return "";
  if (typeof val === "string") return val;
  return `${val.providerId}/${val.modelId}`;
}

function parseModelOverride(raw: string): FeatureModelOverride | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const slash = trimmed.indexOf("/");
  if (slash > 0 && slash < trimmed.length - 1) {
    return {
      providerId: trimmed.slice(0, slash).trim(),
      modelId: trimmed.slice(slash + 1).trim(),
    };
  }
  return { providerId: "default", modelId: trimmed };
}

/**
 * Enterprise space strictly mounts ONLY this read-only Token Usage panel
 * and NEVER mounts any model provider or model override DOM.
 */
export function EnterpriseUsageSection({
  api,
  locale,
  settings,
  policyState,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  settings: SettingsWorkspaceSnapshot | null;
  policyState?: string;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [usage, setUsage] = useState<WorkspaceTokenUsageView | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    if (!api?.getWorkspaceTokenUsage) return;
    setLoading(true);
    try {
      const res = await api.getWorkspaceTokenUsage();
      setUsage(res);
    } catch {
      // Fallback to snapshot usage
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const inputTokens = usage?.inputTokens ?? settings?.tokenUsage?.inputTokens ?? null;
  const outputTokens = usage?.outputTokens ?? settings?.tokenUsage?.outputTokens ?? null;
  const totalTokens =
    usage?.totalTokens ??
    (inputTokens != null && outputTokens != null ? inputTokens + outputTokens : null);

  return (
    <div data-testid="enterprise-readonly-usage">
      <SettingsIntro>{t("enterpriseModelHiddenNotice")}</SettingsIntro>
      <SettingsGroup>
        <SettingsRow
          title={t("settingsUsageTotalTokens")}
          description={t("settingsEnterpriseUsageDesc")}
          control={
            <span className="font-mono text-[14px] font-semibold text-[var(--text-primary)] tabular-nums">
              {formatCompactTokens(totalTokens, t("usageUnknown"))}
            </span>
          }
        />
        <SettingsRow
          title={t("settingsUsageInputTokens")}
          control={
            <span className="font-mono text-[13px] text-[var(--text-secondary)] tabular-nums">
              {formatCompactTokens(inputTokens, t("usageUnknown"))}
            </span>
          }
        />
        <SettingsRow
          title={t("settingsUsageOutputTokens")}
          control={
            <span className="font-mono text-[13px] text-[var(--text-secondary)] tabular-nums">
              {formatCompactTokens(outputTokens, t("usageUnknown"))}
            </span>
          }
        />
        <SettingsRow
          title={t("settingsUsageWindowLabel")}
          control={
            <Badge tone="enterprise" size="sm">
              {usage?.windowLabel || settings?.tokenUsage?.periodLabel || "current_month"}
            </Badge>
          }
        />
        <SettingsRow
          title={t("policyStateLabel")}
          control={
            <Badge tone="neutral" size="sm">
              {policyState || "active"}
            </Badge>
          }
        />
        <SettingsRow
          title={t("settingsUsageLastUpdatedLabel")}
          control={
            <span className="text-[12px] text-[var(--text-tertiary)]">
              {usage?.updatedAt
                ? new Date(usage.updatedAt).toLocaleString(locale)
                : t("usageUnknown")}
            </span>
          }
        />
      </SettingsGroup>
      <div className="mt-3 flex justify-end">
        <Button
          variant="secondary"
          size="xs"
          loading={loading}
          leftIcon={<RefreshCw strokeWidth={1.75} />}
          onClick={() => void load()}
        >
          {t("settingsRefreshBtn")}
        </Button>
      </div>
    </div>
  );
}

export interface ModelSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  settings: SettingsWorkspaceSnapshot | null;
  onSettingsChange: (next: SettingsWorkspaceSnapshot) => void;
}

export function ModelSection({
  api,
  locale,
  settings,
  onSettingsChange,
}: ModelSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  // Personal Token Usage
  const [usagePeriod, setUsagePeriod] = useState<PersonalUsagePeriod>("30d");
  const [usageDetails, setUsageDetails] = useState<PersonalTokenUsageDetailsView | null>(null);
  const [usageLoading, setUsageLoading] = useState(false);
  const [usageModalOpen, setUsageModalOpen] = useState(false);
  const [usageTab, setUsageTab] = useState<"period" | "model" | "bot" | "taskType">("period");

  // Primary Inference Settings
  const [infView, setInfView] = useState<InferenceSettingsView | null>(null);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [selectedModelId, setSelectedModelId] = useState("");
  const [reasoning, setReasoning] = useState("medium");
  const [contextWindowLimit, setContextWindowLimit] = useState<string>("");
  const [compactionPercent, setCompactionPercent] = useState<string>("80");
  const [infBusy, setInfBusy] = useState<"save" | "test" | null>(null);
  const [infFeedback, setInfFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  // Add Custom Model Modal
  const [addModelOpen, setAddModelOpen] = useState(false);
  const [newProviderName, setNewProviderName] = useState("");
  const [newProviderUrl, setNewProviderUrl] = useState("https://api.openai.com/v1");
  const [newProviderModel, setNewProviderModel] = useState("gpt-5.2");
  const [newProviderApiKey, setNewProviderApiKey] = useState("");

  // Specialized Models (Utility & Routine)
  const [features, setFeatures] = useState<FeatureSettingsView | null>(null);
  const [utilityDraft, setUtilityDraft] = useState("");
  const [routineDraft, setRoutineDraft] = useState("");
  const [specialSaving, setSpecialSaving] = useState(false);

  // Image Generation
  const [imgGen, setImgGen] = useState<ImageGenerationSettingsView | null>(null);
  const [imgProviderId, setImgProviderId] = useState("");
  const [imgModelId, setImgModelId] = useState("");
  const [useSeparateEdit, setUseSeparateEdit] = useState(false);
  const [editProviderId, setEditProviderId] = useState("");
  const [editModelId, setEditModelId] = useState("");
  const [maxCallsDraft, setMaxCallsDraft] = useState("");
  const [imgBusy, setImgBusy] = useState<"save" | "test" | null>(null);
  const [imgFeedback, setImgFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  const loadUsage = useCallback(
    async (period: PersonalUsagePeriod) => {
      if (!api?.getPersonalTokenUsageDetails) return;
      setUsageLoading(true);
      try {
        const res = await api.getPersonalTokenUsageDetails(period, new Date().getTimezoneOffset());
        setUsageDetails(res);
      } catch {
        // ignore
      } finally {
        setUsageLoading(false);
      }
    },
    [api],
  );

  useEffect(() => {
    void loadUsage(usagePeriod);
  }, [loadUsage, usagePeriod]);

  useEffect(() => {
    if (!api) return;
    let active = true;
    const loadAll = async () => {
      const [inf, feat, img] = await Promise.all([
        api.getInferenceSettings().catch(() => null),
        api.getFeatureSettings?.().catch(() => null) ?? Promise.resolve(null),
        api.getImageGenerationSettings?.().catch(() => null) ?? Promise.resolve(null),
      ]);
      if (!active) return;
      if (inf) {
        setInfView(inf);
        const curProvider = inf.inference?.providerId ?? inf.providers[0]?.id ?? "";
        setSelectedProviderId(curProvider);
        setSelectedModelId(inf.inference?.modelId ?? inf.models[0]?.id ?? "");
        setReasoning(inf.inference?.reasoning ?? "medium");
        setContextWindowLimit(
          inf.inference?.contextWindowLimit ? String(inf.inference.contextWindowLimit) : "",
        );
        setCompactionPercent(
          inf.inference?.compactionThresholdPercent
            ? String(inf.inference.compactionThresholdPercent)
            : "80",
        );
      }
      if (feat) {
        setFeatures(feat);
        setUtilityDraft(modelOverrideToText(feat.utilityModel));
        setRoutineDraft(modelOverrideToText(feat.routineModel));
      }
      if (img) {
        setImgGen(img);
        setImgProviderId(img.model?.providerId ?? img.providers[0]?.id ?? "");
        setImgModelId(img.model?.modelId ?? "");
        setUseSeparateEdit(Boolean(img.editModel));
        setEditProviderId(img.editModel?.providerId ?? img.providers[0]?.id ?? "");
        setEditModelId(img.editModel?.modelId ?? "");
        setMaxCallsDraft(img.maxCallsPerTurn != null ? String(img.maxCallsPerTurn) : "");
      }
    };
    void loadAll();
    return () => {
      active = false;
    };
  }, [api]);

  const handleApplyInference = async () => {
    if (!api || !selectedProviderId || !selectedModelId.trim()) return;
    setInfBusy("save");
    setInfFeedback(null);
    try {
      const ctxVal = contextWindowLimit.trim() ? Number(contextWindowLimit.trim()) : null;
      const cmpVal = compactionPercent.trim() ? Number(compactionPercent.trim()) : null;
      await api.selectInferenceModel({
        providerId: selectedProviderId,
        modelId: selectedModelId.trim(),
        reasoning,
        contextWindowLimit: Number.isFinite(ctxVal) && ctxVal ? ctxVal : null,
        compactionThresholdPercent: Number.isFinite(cmpVal) && cmpVal ? cmpVal : null,
      });
      setInfFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setInfFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setInfBusy(null);
    }
  };

  const handleTestInference = async () => {
    if (!api || !selectedProviderId || !selectedModelId.trim()) return;
    setInfBusy("test");
    setInfFeedback(null);
    try {
      const res = await api.testInference({
        providerId: selectedProviderId,
        modelId: selectedModelId.trim(),
      });
      setInfFeedback({
        ok: res.ok,
        text: res.ok
          ? `${t("aiVerified")}${res.latencyMs ? ` · ${res.latencyMs} ms` : ""}`
          : res.error || t("onbTestFailed"),
      });
    } catch (err) {
      setInfFeedback({ ok: false, text: err instanceof Error ? err.message : t("onbTestFailed") });
    } finally {
      setInfBusy(null);
    }
  };

  const handleAddCustomModel = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !newProviderName.trim()) return;
    const next = await api.saveModelProvider({
      id: `mp-custom-${Date.now()}`,
      name: newProviderName.trim(),
      presetKey: "custom",
      baseUrl: newProviderUrl.trim(),
      defaultModel: newProviderModel.trim(),
      thinkingLevel: "medium",
      enabled: true,
      lastTestedStatus: null,
    });
    onSettingsChange(next);
    if (newProviderApiKey.trim()) {
      await api
        .connectInferenceProvider({
          name: newProviderName.trim(),
          baseUrl: newProviderUrl.trim(),
          apiFormat: "openai-completions",
          apiKey: newProviderApiKey.trim(),
        })
        .catch(() => {});
    }
    setNewProviderName("");
    setNewProviderApiKey("");
    setAddModelOpen(false);
  };

  const handleSaveSpecialized = async () => {
    if (!api?.patchFeatureSettings) return;
    setSpecialSaving(true);
    try {
      const next = await api.patchFeatureSettings({
        utilityModel: parseModelOverride(utilityDraft),
        routineModel: parseModelOverride(routineDraft),
      });
      setFeatures(next);
    } finally {
      setSpecialSaving(false);
    }
  };

  const handleSaveImageGen = async (clear = false) => {
    if (!api?.putImageGenerationSettings) return;
    setImgBusy("save");
    setImgFeedback(null);
    try {
      const model: ImageModelRef | null =
        !clear && imgProviderId && imgModelId.trim()
          ? { providerId: imgProviderId, modelId: imgModelId.trim() }
          : null;
      const editModel: ImageModelRef | null =
        model && useSeparateEdit && editProviderId && editModelId.trim()
          ? { providerId: editProviderId, modelId: editModelId.trim() }
          : null;
      const maxCalls = maxCallsDraft.trim() ? Number(maxCallsDraft.trim()) : null;
      const saved = await api.putImageGenerationSettings({
        model,
        editModel,
        maxCallsPerTurn: Number.isFinite(maxCalls) ? maxCalls : null,
      });
      setImgGen(saved);
      if (clear) {
        setImgModelId("");
        setUseSeparateEdit(false);
        setEditModelId("");
      }
      setImgFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setImgFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setImgBusy(null);
    }
  };

  const handleTestImageGen = async (mode: "generate" | "edit") => {
    if (!api?.testImageGeneration || !imgProviderId || !imgModelId.trim()) return;
    setImgBusy("test");
    setImgFeedback(null);
    try {
      const target =
        mode === "edit" && useSeparateEdit && editProviderId && editModelId.trim()
          ? { providerId: editProviderId, modelId: editModelId.trim() }
          : { providerId: imgProviderId, modelId: imgModelId.trim() };
      const res = await api.testImageGeneration({ ...target, mode });
      setImgFeedback({
        ok: res.ok,
        text: res.ok
          ? `${t("aiVerified")}${res.durationMs ? ` · ${res.durationMs} ms` : ""}`
          : res.message || t("onbTestFailed"),
      });
    } catch (err) {
      setImgFeedback({ ok: false, text: err instanceof Error ? err.message : t("onbTestFailed") });
    } finally {
      setImgBusy(null);
    }
  };

  const taskTypeLabel = (tt: UsageTaskType): string => {
    if (tt === "chat") return t("settingsUsageTaskChat");
    if (tt === "routine") return t("settingsUsageTaskRoutine");
    if (tt === "cloud_computer") return t("settingsUsageTaskCloud");
    return t("settingsUsageTaskOther");
  };

  const activeProvider = infView?.providers.find((p) => p.id === selectedProviderId);

  return (
    <div data-testid="personal-model-editor">
      <SettingsIntro>{t("settingsModelIntro")}</SettingsIntro>

      {/* Personal Token Usage Summary Card */}
      <SettingsGroup className="mb-5">
        <div className="py-3.5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 min-w-0">
              <BarChart3 className="size-4 shrink-0 text-[var(--text-secondary)]" strokeWidth={1.75} />
              <div className="min-w-0">
                <div className="text-[13px] font-semibold text-[var(--text-primary)]">
                  {t("settingsUsageCardTitle")}
                </div>
                <div className="text-[12px] text-[var(--text-secondary)]">
                  {t("settingsUsageCardDesc")}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1.5">
              <Select
                aria-label={t("settingsUsageWindowLabel")}
                value={usagePeriod}
                onValueChange={(next) => setUsagePeriod(next as PersonalUsagePeriod)}
                className="h-7 text-[12px]"
                align="end"
                options={[
                  { value: "today", label: t("settingsUsagePeriodToday") },
                  { value: "7d", label: t("settingsUsagePeriod7d") },
                  { value: "30d", label: t("settingsUsagePeriod30d") },
                  { value: "current_month", label: t("settingsUsagePeriodMonth") },
                  { value: "all", label: t("settingsUsagePeriodAll") },
                ]}
              />
              <Button
                variant="secondary"
                size="xs"
                loading={usageLoading}
                onClick={() => void loadUsage(usagePeriod)}
              >
                <RefreshCw className="size-3.5" strokeWidth={1.75} />
              </Button>
              <Button variant="secondary" size="xs" onClick={() => setUsageModalOpen(true)}>
                {t("settingsUsageViewDetailsBtn")}
              </Button>
            </div>
          </div>

          <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 tabular-nums">
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageTotalTokens")}
              </div>
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {formatCompactTokens(usageDetails?.summary.totalTokens, t("usageUnknown"))}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageInputTokens")}
              </div>
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {formatCompactTokens(usageDetails?.summary.inputTokens, t("usageUnknown"))}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageOutputTokens")}
              </div>
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {formatCompactTokens(usageDetails?.summary.outputTokens, t("usageUnknown"))}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageInvocations")}
              </div>
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {formatCompactTokens(usageDetails?.summary.invocationCount, "0")}
              </div>
            </div>
          </div>
        </div>
      </SettingsGroup>

      {/* Primary Inference Provider & Model Selection */}
      <SettingsGroup>
        <SettingsRow
          stackControl
          anchor="inference-provider"
          title={t("settingsModelProviderRowTitle")}
          description={t("settingsModelProviderRowDesc")}
          control={
            <div className="flex items-center gap-2">
              <Select
                aria-label={t("settingsModelProviderRowTitle")}
                value={selectedProviderId}
                onValueChange={(id) => {
                  setSelectedProviderId(id);
                  void api?.getInferenceSettings(id).then((next) => {
                    setInfView(next);
                    if (next.models[0]) setSelectedModelId(next.models[0].id);
                  });
                }}
                className="w-[200px]"
                searchable={(infView?.providers ?? []).length > 8}
                searchPlaceholder={t("aiSearch")}
                emptyText={t("aiNoMatches")}
                options={[
                  { value: "", label: t("onbProviderLabel") },
                  ...(infView?.providers ?? []).map((p) => ({
                    value: p.id,
                    label: p.displayName,
                    keywords: p.id,
                  })),
                ]}
              />
              <Button
                variant="secondary"
                size="xs"
                leftIcon={<Plus strokeWidth={1.75} />}
                onClick={() => setAddModelOpen(true)}
              >
                {t("settingsModelAddBtn")}
              </Button>
            </div>
          }
        />

        <SettingsRow
          title={t("settingsModelConnectionRowTitle")}
          description={
            activeProvider?.connected
              ? t("settingsModelConnected")
              : t("settingsModelDisconnected")
          }
          control={
            activeProvider?.connected ? (
              <div className="flex items-center gap-2">
                <Badge tone="success" size="sm" dot>
                  {t("settingsModelConnected")}
                </Badge>
                <Button
                  variant="secondary"
                  size="xs"
                  onClick={() => {
                    if (!api?.disconnectInferenceProvider) return;
                    void api.disconnectInferenceProvider(activeProvider.id).then(() =>
                      api.getInferenceSettings().then(setInfView),
                    );
                  }}
                >
                  {t("settingsModelDisconnectBtn")}
                </Button>
              </div>
            ) : (
              <Button variant="primary" size="xs" onClick={() => setAddModelOpen(true)}>
                {t("settingsModelConnectKeyBtn")}
              </Button>
            )
          }
        />

        <SettingsRow
          stackControl
          anchor="inference-model"
          title={t("settingsModelModelRowTitle")}
          description={t("settingsModelModelRowDesc")}
          control={
            Array.isArray(infView?.models) && infView.models.length > 0 ? (
              <Select
                aria-label={t("settingsModelModelRowTitle")}
                value={selectedModelId}
                onValueChange={setSelectedModelId}
                className="w-[220px]"
                searchable
                searchPlaceholder={t("aiSearch")}
                emptyText={t("aiNoMatches")}
                options={infView.models.map((m) => ({
                  value: m.id,
                  label: m.name || m.id,
                  description: m.name && m.name !== m.id ? m.id : undefined,
                  keywords: m.id,
                }))}
              />
            ) : (
              <input
                aria-label={t("settingsModelModelRowTitle")}
                value={selectedModelId}
                onChange={(e) => setSelectedModelId(e.target.value)}
                placeholder={t("onbModelPlaceholder")}
                className="bs-settings-input w-[220px]"
              />
            )
          }
        />

        <SettingsRow
          stackControl
          anchor="inference-reasoning"
          title={t("settingsModelReasoningRowTitle")}
          description={t("settingsModelReasoningRowDesc")}
          control={
            <Select
              aria-label={t("settingsModelReasoningRowTitle")}
              value={reasoning}
              onValueChange={setReasoning}
              className="w-[140px]"
              options={[
                { value: "off", label: "Off" },
                { value: "low", label: "Low" },
                { value: "medium", label: "Medium" },
                { value: "high", label: "High" },
                { value: "xhigh", label: "Extra high" },
              ]}
            />
          }
        />

        <SettingsRow
          stackControl
          title={t("settingsModelContextLimitTitle")}
          description={t("settingsModelContextLimitDesc")}
          control={
            <div className="flex items-center gap-2">
              <Select
                aria-label={t("settingsModelContextLimitTitle")}
                value={
                  CONTEXT_PRESETS.some((p) => String(p) === contextWindowLimit)
                    ? contextWindowLimit
                    : contextWindowLimit
                      ? "custom"
                      : ""
                }
                onValueChange={(next) => {
                  if (next === "custom") setContextWindowLimit("128000");
                  else setContextWindowLimit(next);
                }}
                className="w-[150px]"
                options={[
                  { value: "", label: t("settingsModelContextModelMax") },
                  ...CONTEXT_PRESETS.map((n) => ({
                    value: String(n),
                    label: `${n / 1000}K (${n.toLocaleString()})`,
                  })),
                  { value: "custom", label: t("settingsModelContextCustom") },
                ]}
              />
              {contextWindowLimit ? (
                <input
                  type="number"
                  min={8000}
                  step={1000}
                  value={contextWindowLimit}
                  onChange={(e) => setContextWindowLimit(e.target.value)}
                  className="bs-settings-input w-[110px] text-right tabular-nums"
                />
              ) : null}
            </div>
          }
        />

        <SettingsRow
          stackControl
          title={t("settingsModelCompactionTitle")}
          description={t("settingsModelCompactionDesc")}
          control={
            <div className="flex items-center gap-2">
              <Select
                aria-label={t("settingsModelCompactionTitle")}
                value={
                  COMPACTION_PRESETS.some((p) => String(p) === compactionPercent)
                    ? compactionPercent
                    : "custom"
                }
                onValueChange={(next) => {
                  if (next !== "custom") setCompactionPercent(next);
                }}
                className="w-[120px]"
                options={[
                  ...COMPACTION_PRESETS.map((p) => ({
                    value: String(p),
                    label: `${p}%`,
                  })),
                  { value: "custom", label: t("settingsModelContextCustom") },
                ]}
              />
              <input
                type="number"
                min={30}
                max={98}
                value={compactionPercent}
                onChange={(e) => setCompactionPercent(e.target.value)}
                className="bs-settings-input w-[72px] text-right tabular-nums"
              />
              <span className="text-[12px] text-[var(--text-tertiary)]">%</span>
            </div>
          }
        />

        <div className="bs-settings-row flex-wrap">
          <div className="min-w-0 flex-1 text-[12px] text-[var(--text-secondary)]">
            {infFeedback ? (
              <span
                className={
                  infFeedback.ok
                    ? "text-[var(--status-success-fg)]"
                    : "text-[var(--status-danger-fg)]"
                }
              >
                {infFeedback.text}
              </span>
            ) : infView?.inference?.modelId ? (
              `${t("settingsModelInUsePrefix")} ${infView.inference.providerId} · ${infView.inference.modelId}`
            ) : (
              t("settingsModelNoSelection")
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              size="xs"
              loading={infBusy === "test"}
              disabled={!selectedProviderId || !selectedModelId.trim()}
              onClick={() => void handleTestInference()}
            >
              {t("settingsTestBtn")}
            </Button>
            <Button
              variant="primary"
              size="xs"
              loading={infBusy === "save"}
              disabled={!selectedProviderId || !selectedModelId.trim()}
              onClick={() => void handleApplyInference()}
            >
              {t("settingsApplyBtn")}
            </Button>
          </div>
        </div>
      </SettingsGroup>

      {/* Configured Model Providers List (preserves Spec 012 provider test/toggle/add workflow) */}
      {Array.isArray(settings?.modelProviders) && settings.modelProviders.length > 0 ? (
        <>
          <SectionLabel>{t("settingsModelCustomProvidersTitle")}</SectionLabel>
          <SettingsGroup>
            {settings.modelProviders.map((provider: ModelProviderItem) => (
              <SettingsRow
                key={provider.id}
                title={
                  <span className="inline-flex flex-wrap items-center gap-1.5">
                    <span>{provider.name}</span>
                    <Badge tone="neutral" size="sm">
                      {provider.defaultModel}
                    </Badge>
                    {provider.lastTestedStatus === "ok" ? (
                      <Badge tone="success" size="sm" dot>
                        {t("settingsModelTestOk")}
                      </Badge>
                    ) : null}
                  </span>
                }
                description={<span className="font-mono text-[11.5px]">{provider.baseUrl}</span>}
                control={
                  <div className="flex items-center gap-2">
                    <Button
                      variant="secondary"
                      size="xs"
                      onClick={() => {
                        if (!api) return;
                        void api.testModelProvider(provider.id).then(onSettingsChange);
                      }}
                    >
                      {t("settingsModelTestBtn")}
                    </Button>
                    <Switch
                      checked={provider.enabled}
                      ariaLabel={`${t("routinesEnableAriaPrefix")} ${provider.name}`}
                      onCheckedChange={(enabled) => {
                        if (!api) return;
                        void api.saveModelProvider({ ...provider, enabled }).then(onSettingsChange);
                      }}
                    />
                  </div>
                }
              />
            ))}
          </SettingsGroup>
        </>
      ) : null}

      {/* Specialized Models */}
      <SectionLabel>{t("settingsModelSpecializedTitle")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          stackControl
          title={t("settingsModelUtilityTitle")}
          description={t("settingsModelUtilityDesc")}
          control={
            <input
              aria-label={t("settingsModelUtilityTitle")}
              value={utilityDraft}
              onChange={(e) => setUtilityDraft(e.target.value)}
              placeholder={t("settingsModelUseGlobal")}
              className="bs-settings-input w-[220px]"
            />
          }
        />
        <SettingsRow
          stackControl
          title={t("settingsModelRoutineTitle")}
          description={t("settingsModelRoutineDesc")}
          control={
            <input
              aria-label={t("settingsModelRoutineTitle")}
              value={routineDraft}
              onChange={(e) => setRoutineDraft(e.target.value)}
              placeholder={t("settingsModelUseGlobal")}
              className="bs-settings-input w-[220px]"
            />
          }
        />
        <div className="bs-settings-row justify-end">
          <Button
            variant="secondary"
            size="xs"
            loading={specialSaving}
            disabled={!features}
            onClick={() => void handleSaveSpecialized()}
          >
            {t("settingsSaveBtn")}
          </Button>
        </div>
      </SettingsGroup>

      {/* Image Generation */}
      <SectionLabel>{t("settingsModelImageGenTitle")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          stackControl
          title={t("settingsModelImageGenModelTitle")}
          control={
            <div className="flex flex-wrap items-center gap-2">
              <Select
                aria-label={`${t("settingsModelImageGenModelTitle")} · ${t("onbProviderLabel")}`}
                value={imgProviderId}
                onValueChange={setImgProviderId}
                className="w-[140px]"
                options={[
                  { value: "", label: t("onbProviderLabel") },
                  ...(imgGen?.providers ?? []).map((p) => ({
                    value: p.id,
                    label: p.displayName,
                  })),
                ]}
              />
              <input
                aria-label={t("settingsModelImageGenModelTitle")}
                value={imgModelId}
                onChange={(e) => setImgModelId(e.target.value)}
                placeholder="gpt-image-1"
                className="bs-settings-input w-[160px]"
              />
            </div>
          }
        />
        <SettingsRow
          title={t("settingsModelImageGenEditToggleTitle")}
          description={t("settingsModelImageGenEditToggleDesc")}
          control={
            <Switch
              checked={useSeparateEdit}
              disabled={!imgModelId.trim()}
              ariaLabel={t("settingsModelImageGenEditToggleTitle")}
              onCheckedChange={setUseSeparateEdit}
            />
          }
        />
        {useSeparateEdit ? (
          <SettingsRow
            stackControl
            title={t("settingsModelImageGenEditModelTitle")}
            control={
              <div className="flex flex-wrap items-center gap-2">
                <Select
                  aria-label={`${t("settingsModelImageGenEditModelTitle")} · ${t("onbProviderLabel")}`}
                  value={editProviderId}
                  onValueChange={setEditProviderId}
                  className="w-[140px]"
                  options={(imgGen?.providers ?? []).map((p) => ({
                    value: p.id,
                    label: p.displayName,
                  }))}
                />
                <input
                  aria-label={t("settingsModelImageGenEditModelTitle")}
                  value={editModelId}
                  onChange={(e) => setEditModelId(e.target.value)}
                  placeholder="gpt-image-1"
                  className="bs-settings-input w-[160px]"
                />
              </div>
            }
          />
        ) : null}
        <SettingsRow
          title={t("settingsModelImageGenMaxCallsTitle")}
          description={t("settingsModelImageGenMaxCallsDesc")}
          control={
            <input
              aria-label={t("settingsModelImageGenMaxCallsTitle")}
              type="number"
              min={1}
              max={100}
              value={maxCallsDraft}
              onChange={(e) => setMaxCallsDraft(e.target.value)}
              className="bs-settings-input w-[84px] text-right tabular-nums"
            />
          }
        />
        <div className="bs-settings-row flex-wrap">
          <div className="min-w-0 flex-1 text-[12px] text-[var(--text-secondary)]">
            {imgFeedback ? (
              <span
                className={
                  imgFeedback.ok
                    ? "text-[var(--status-success-fg)]"
                    : "text-[var(--status-danger-fg)]"
                }
              >
                {imgFeedback.text}
              </span>
            ) : imgGen?.model ? (
              `${t("settingsModelInUsePrefix")} ${imgGen.model.providerId} · ${imgGen.model.modelId}`
            ) : (
              t("onbDoneNotSet")
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {imgModelId.trim() ? (
              <Button
                variant="ghost"
                size="xs"
                leftIcon={<Trash2 strokeWidth={1.75} />}
                onClick={() => void handleSaveImageGen(true)}
              >
                {t("settingsModelImageGenClear")}
              </Button>
            ) : null}
            <Button
              variant="secondary"
              size="xs"
              disabled={!imgModelId.trim() || imgBusy !== null}
              onClick={() => void handleTestImageGen("generate")}
            >
              {t("settingsModelImageGenTestGen")}
            </Button>
            <Button
              variant="secondary"
              size="xs"
              disabled={!imgModelId.trim() || imgBusy !== null}
              onClick={() => void handleTestImageGen("edit")}
            >
              {t("settingsModelImageGenTestEdit")}
            </Button>
            <Button
              variant="primary"
              size="xs"
              loading={imgBusy === "save"}
              onClick={() => void handleSaveImageGen(false)}
            >
              {t("settingsApplyBtn")}
            </Button>
          </div>
        </div>
      </SettingsGroup>

      {/* Personal Token Usage Breakdown Dialog */}
      <Modal
        open={usageModalOpen}
        onOpenChange={setUsageModalOpen}
        title={t("settingsUsageDetailsTitle")}
        description={t("settingsUsageDetailsDesc")}
        size="lg"
      >
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="inline-flex rounded-[9px] bg-[var(--bg-surface-subtle)] p-0.5 border border-[var(--border-hairline)]">
              {(
                [
                  ["period", t("settingsUsageTabPeriod"), BarChart3],
                  ["model", t("settingsUsageTabModel"), Cpu],
                  ["bot", t("settingsUsageTabBot"), Bot],
                  ["taskType", t("settingsUsageTabTaskType"), Monitor],
                ] as const
              ).map(([id, label, Icon]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setUsageTab(id)}
                  className={`inline-flex items-center gap-1.5 rounded-[7px] px-2.5 py-1 text-[12px] cursor-pointer transition-colors ${
                    usageTab === id
                      ? "bg-[var(--bg-canvas-elevated)] text-[var(--text-primary)] font-medium shadow-xs"
                      : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  <Icon className="size-3.5" strokeWidth={1.75} />
                  <span>{label}</span>
                </button>
              ))}
            </div>
            <Select
              aria-label={t("settingsUsageWindowLabel")}
              value={usagePeriod}
              onValueChange={(next) => setUsagePeriod(next as PersonalUsagePeriod)}
              className="h-7 text-[12px]"
              align="end"
              options={[
                { value: "today", label: t("settingsUsagePeriodToday") },
                { value: "7d", label: t("settingsUsagePeriod7d") },
                { value: "30d", label: t("settingsUsagePeriod30d") },
                { value: "current_month", label: t("settingsUsagePeriodMonth") },
                { value: "all", label: t("settingsUsagePeriodAll") },
              ]}
            />
          </div>

          {usageLoading || !usageDetails ? (
            <div className="flex h-40 items-center justify-center gap-2 text-caption text-[var(--text-secondary)]">
              <Spinner size={16} />
              <span>{t("loading")}</span>
            </div>
          ) : usageDetails.status === "empty" ? (
            <Banner tone="info">{t("settingsUsageEmpty")}</Banner>
          ) : usageTab === "period" ? (
            <div className="divide-y divide-[var(--border-hairline)] rounded-[10px] border border-[var(--border-hairline)]">
              {(usageDetails.byPeriod ?? []).map((b) => (
                <div key={b.bucketKey} className="flex items-center justify-between px-3 py-2 text-[12.5px] tabular-nums">
                  <span className="font-mono text-[var(--text-primary)]">{b.bucketKey}</span>
                  <span className="text-[var(--text-secondary)]">
                    {formatCompactTokens(b.totalTokens, t("usageUnknown"))} ({b.invocationCount})
                  </span>
                </div>
              ))}
            </div>
          ) : usageTab === "model" ? (
            <div className="divide-y divide-[var(--border-hairline)] rounded-[10px] border border-[var(--border-hairline)]">
              {(usageDetails.byModel ?? []).map((m, idx) => (
                <div key={`${m.modelId}-${idx}`} className="flex items-center justify-between px-3 py-2 text-[12.5px] tabular-nums">
                  <span className="text-[var(--text-primary)]">
                    {m.modelName || m.modelId || t("settingsUnknown")}
                    {m.providerName ? (
                      <span className="ml-1.5 text-[var(--text-tertiary)]">· {m.providerName}</span>
                    ) : null}
                  </span>
                  <span className="font-mono text-[var(--text-secondary)]">
                    {formatCompactTokens(m.totalTokens, t("usageUnknown"))}
                  </span>
                </div>
              ))}
            </div>
          ) : usageTab === "bot" ? (
            <div className="divide-y divide-[var(--border-hairline)] rounded-[10px] border border-[var(--border-hairline)]">
              {(usageDetails.byBot ?? []).map((b, idx) => (
                <div key={`${b.botId}-${idx}`} className="flex items-center justify-between px-3 py-2 text-[12.5px] tabular-nums">
                  <span className="text-[var(--text-primary)]">
                    {b.botName || t("settingsUsageTaskOther")}
                  </span>
                  <span className="font-mono text-[var(--text-secondary)]">
                    {formatCompactTokens(b.totalTokens, t("usageUnknown"))}
                  </span>
                </div>
              ))}
            </div>
          ) : (
            <div className="divide-y divide-[var(--border-hairline)] rounded-[10px] border border-[var(--border-hairline)]">
              {(usageDetails.byTaskType ?? []).map((item) => (
                <div key={item.taskType} className="flex items-center justify-between px-3 py-2 text-[12.5px] tabular-nums">
                  <span className="text-[var(--text-primary)]">{taskTypeLabel(item.taskType)}</span>
                  <span className="font-mono text-[var(--text-secondary)]">
                    {formatCompactTokens(item.totalTokens, t("usageUnknown"))}
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </Modal>

      {/* Add Custom Model Provider Modal */}
      <Modal
        open={addModelOpen}
        onOpenChange={setAddModelOpen}
        title={t("settingsModelAddBtn")}
        size="md"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setAddModelOpen(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={!newProviderName.trim()}
              onClick={() => void handleAddCustomModel({ preventDefault() {} } as FormEvent)}
            >
              {t("settingsModelSaveBtn")}
            </Button>
          </>
        }
      >
        <form onSubmit={(e) => void handleAddCustomModel(e)} className="space-y-3">
          <Input
            label={t("settingsModelNameLabel")}
            placeholder={t("settingsModelNamePlaceholder")}
            value={newProviderName}
            onChange={(e) => setNewProviderName(e.target.value)}
            required
          />
          <Input
            label="Base URL"
            value={newProviderUrl}
            onChange={(e) => setNewProviderUrl(e.target.value)}
          />
          <Input
            label={t("settingsModelDefaultLabel")}
            value={newProviderModel}
            onChange={(e) => setNewProviderModel(e.target.value)}
          />
          <Input
            label={t("onbApiKeyLabel")}
            type="password"
            placeholder={t("onbApiKeyPlaceholder")}
            value={newProviderApiKey}
            onChange={(e) => setNewProviderApiKey(e.target.value)}
          />
        </form>
      </Modal>
    </div>
  );
}
