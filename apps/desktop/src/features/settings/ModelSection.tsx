import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BarChart3, Plus, RefreshCw, Trash2 } from "lucide-react";
import { Badge, Button, Modal, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  FeatureModelOverride,
  FeatureSettingsView,
  ImageGenerationSettingsView,
  ImageModelRef,
  InferenceModelOption,
  InferenceSettingsView,
  InferenceProviderPreset,
  InferenceProviderView,
  ModelProviderItem,
  PersonalTokenUsageDetailsView,
  PersonalUsagePeriod,
  SettingsWorkspaceSnapshot,
  WorkspaceTokenUsageView,
} from "../../lib/types";
import { ProviderForm } from "../onboarding/ProviderForm";
import { ProviderIcon } from "../onboarding/ProviderIcon";
import { ProviderAuth } from "../onboarding/ProviderAuth";
import { draftFor, profileLabel, type ModelSource } from "../onboarding/providers";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";
import {
  TokenUsageDetailsModal,
  formatCompactTokens,
  formatUsagePercent,
  formatUsageTokens,
  getLocalTzOffsetMinutes,
  resolveSummaryCacheReadTokens,
  type UsageBreakdownTab,
} from "./TokenUsageDetailsModal";
import { ExecutorProfilesSection } from "./ExecutorProfilesSection";
import { DedicatedModelPicker, type DedicatedModelPickerLabels } from "./DedicatedModelPicker";

const CONTEXT_PRESETS = [64_000, 128_000, 200_000, 256_000, 512_000] as const;
const COMPACTION_PRESETS = [60, 70, 75, 80, 85, 90, 95] as const;

function defaultReasoning(levels?: string[]) {
  return !levels || levels.includes("medium") ? "medium" : levels[0] ?? "off";
}

function normalizeModelOverride(
  val: FeatureModelOverride | string | null | undefined,
): FeatureModelOverride | null {
  if (!val) return null;
  if (typeof val === "string") return parseModelOverride(val);
  return val.providerId && val.modelId ? val : null;
}

function finalizeModelOverride(val: FeatureModelOverride | null): FeatureModelOverride | null {
  const modelId = val?.modelId.trim();
  return val?.providerId && modelId ? { providerId: val.providerId, modelId } : null;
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
  const [usagePeriod, setUsagePeriod] = useState<PersonalUsagePeriod>("today");
  const [usageDetails, setUsageDetails] = useState<PersonalTokenUsageDetailsView | null>(null);
  const [usageLoading, setUsageLoading] = useState(false);
  const [usageModalOpen, setUsageModalOpen] = useState(false);
  const [usageTab, setUsageTab] = useState<UsageBreakdownTab>("period");

  // Primary Inference Settings
  const [infView, setInfView] = useState<InferenceSettingsView | null>(null);
  const selectedProviderId = infView?.modelProviderId ?? "";
  const [selectedModelId, setSelectedModelId] = useState("");
  const [reasoning, setReasoning] = useState("medium");
  const [contextWindowLimit, setContextWindowLimit] = useState<string>("");
  const [contextCustomMode, setContextCustomMode] = useState(false);
  const [compactionPercent, setCompactionPercent] = useState<string>("90");
  const [compactionCustomMode, setCompactionCustomMode] = useState(false);
  const [infBusy, setInfBusy] = useState<"save" | "test" | null>(null);
  const [infFeedback, setInfFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  const [presets, setPresets] = useState<InferenceProviderPreset[]>([]);
  const [dialog, setDialog] = useState<"new" | InferenceProviderView | null>(null);
  const [providerQuery, setProviderQuery] = useState<{ id?: string; modelId?: string }>({});
  const [loadingProvider, setLoadingProvider] = useState(true);

  // Specialized Models (Utility & Routine)
  const [features, setFeatures] = useState<FeatureSettingsView | null>(null);
  const [utilityDraft, setUtilityDraft] = useState<FeatureModelOverride | null>(null);
  const [routineDraft, setRoutineDraft] = useState<FeatureModelOverride | null>(null);
  const [specialSaving, setSpecialSaving] = useState(false);
  const [specialFeedback, setSpecialFeedback] = useState<{ ok: boolean; text: string } | null>(null);
  const providerModelsCache = useRef(new Map<string, Promise<InferenceModelOption[]>>());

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
        const res = await api.getPersonalTokenUsageDetails(period, getLocalTzOffsetMinutes());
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
      const [feat, img] = await Promise.all([
        api.getFeatureSettings?.().catch(() => null),
        api.getImageGenerationSettings?.().catch(() => null),
      ]);
      if (!active) return;

      if (feat) {
        setFeatures(feat);
        setUtilityDraft(normalizeModelOverride(feat.utilityModel));
        setRoutineDraft(normalizeModelOverride(feat.routineModel));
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
    void Promise.resolve(api.listInferencePresets?.()).then((list) => {
      if (active && list) setPresets(list);
    }).catch(() => {
      if (active) setInfFeedback({ ok: false, text: t("aiCatalogError") });
    });
    void loadAll();
    return () => {
      active = false;
    };
  }, [api]);

  useEffect(() => {
    if (!api) return;
    let stale = false;
    setLoadingProvider(true);
    setInfFeedback(null);
    providerModelsCache.current.clear();
    void api.getInferenceSettings(providerQuery.id).then((view) => {
      if (stale) return;
      const id = providerQuery.id ?? view.inference?.providerId ?? "";
      const provider = view.providers.find((p) => p.id === id);
      const saved = view.inference?.providerId === id ? view.inference : null;
      const recommended = provider?.recommendedModels?.find((m) => view.models.some((v) => v.id === m));
      const picked = view.models.find((m) => m.id === providerQuery.modelId);
      const modelId = saved?.modelId ?? picked?.id ?? recommended ?? view.models[0]?.id ?? "";
      const levels = view.models.find((m) => m.id === modelId)?.reasoningLevels;
      setInfView({ ...view, modelProviderId: id });
      setSelectedModelId(modelId);
      setReasoning(saved?.reasoning ?? defaultReasoning(levels));
      const nextContextLimit = saved?.contextWindowLimit?.toString() ?? "";
      setContextWindowLimit(nextContextLimit);
      setContextCustomMode(
        Boolean(nextContextLimit) && !CONTEXT_PRESETS.some((p) => String(p) === nextContextLimit),
      );
      const nextCompaction = saved?.compactionThresholdPercent?.toString() ?? "90";
      setCompactionPercent(nextCompaction);
      setCompactionCustomMode(!COMPACTION_PRESETS.some((p) => String(p) === nextCompaction));
    }).catch((err) => {
      if (!stale) setInfFeedback({ ok: false, text: err instanceof Error ? err.message : t("aiCatalogError") });
    }).finally(() => {
      if (!stale) setLoadingProvider(false);
    });
    return () => { stale = true; };
  }, [api, providerQuery]);

  const connected = (source: ModelSource) => {
    setDialog(null);
    setProviderQuery({ id: source.id, modelId: source.recommended?.find((id) => source.models.some((m) => m.id === id)) });
  };

  const disconnect = async (id: string) => {
    if (!api?.disconnectInferenceProvider) return;
    setLoadingProvider(true);
    try {
      await api.disconnectInferenceProvider(id);
      setProviderQuery({});
    } catch (err) {
      setLoadingProvider(false);
      setInfFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    }
  };

  const handleApplyInference = async () => {
    if (!api || !selectedProviderId || !selectedModelId.trim()) return;
    setInfBusy("save");
    setInfFeedback(null);
    try {
      const ctxVal = contextWindowLimit.trim() ? Number(contextWindowLimit.trim()) : null;
      const cmpVal = compactionPercent.trim() ? Number(compactionPercent.trim()) : null;
      const inference = await api.selectInferenceModel({
        providerId: selectedProviderId,
        modelId: selectedModelId.trim(),
        reasoning,
        contextWindowLimit: Number.isFinite(ctxVal) && ctxVal ? ctxVal : null,
        compactionThresholdPercent: Number.isFinite(cmpVal) && cmpVal ? cmpVal : null,
      });
      setInfView((view) => view && { ...view, inference });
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

  const handleSaveSpecialized = async () => {
    if (!api?.patchFeatureSettings) return;
    setSpecialSaving(true);
    setSpecialFeedback(null);
    try {
      const next = await api.patchFeatureSettings({
        utilityModel: finalizeModelOverride(utilityDraft),
        routineModel: finalizeModelOverride(routineDraft),
      });
      setFeatures(next);
      setUtilityDraft(normalizeModelOverride(next.utilityModel));
      setRoutineDraft(normalizeModelOverride(next.routineModel));
      setSpecialFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setSpecialFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setSpecialSaving(false);
    }
  };

  const loadProviderModels = useCallback(
    (providerId: string) => {
      const cache = providerModelsCache.current;
      let pending = cache.get(providerId);
      if (!pending) {
        pending = api
          ? api.getInferenceSettings(providerId).then((view) => view.models)
          : Promise.resolve([]);
        pending.catch(() => cache.delete(providerId));
        cache.set(providerId, pending);
      }
      return pending;
    },
    [api],
  );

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

  const providerNames = useMemo(() => {
    const map: Record<string, string> = {};
    for (const p of infView?.providers ?? []) {
      map[p.id] = profileLabel(p, infView?.providers ?? []) || p.id;
    }
    return map;
  }, [infView?.providers]);

  const profiles = (infView?.providers ?? []).filter((p) => p.configured ?? (p.connected || p.isCustom));
  const levels = infView?.models.find((m) => m.id === selectedModelId)?.reasoningLevels;
  const activeProvider = profiles.find((p) => p.id === selectedProviderId);
  const dedicatedLabels = (title: string): DedicatedModelPickerLabels => ({
    title,
    provider: t("onbProviderLabel"),
    model: t("onbModelLabel"),
    followGlobal: t("settingsModelUseGlobal"),
    modelPlaceholder: t("onbModelPlaceholder"),
    providerSearch: t("aiProviderSearch"),
    modelSearch: t("aiSearch"),
    noMatches: t("aiNoMatches"),
  });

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
                {usageDetails
                  ? formatUsageTokens(
                      usageDetails.summary.totalTokens,
                      usageDetails.summary.invocationCount,
                      t("usageUnknown"),
                      usageDetails.summary.knownInvocationCount,
                    )
                  : "—"}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              {(() => {
                const cacheReadTokens = resolveSummaryCacheReadTokens(usageDetails?.summary);
                const cacheHitRate = usageDetails
                  ? formatUsagePercent(
                      cacheReadTokens,
                      usageDetails.summary.inputTokens,
                      usageDetails.summary.invocationCount,
                      usageDetails.summary.knownInvocationCount,
                    )
                  : null;
                return (
                  <div className="flex items-baseline justify-between gap-1.5">
                    <span className="text-[11px] text-[var(--text-tertiary)] truncate">
                      {t("settingsUsageInputTokens")}
                    </span>
                    {cacheHitRate ? (
                      <span
                        data-testid="usage-summary-cache-hit-rate"
                        title={`${t("settingsUsageCachedPrefix")} ${formatCompactTokens(cacheReadTokens, t("usageUnknown"))} / ${formatCompactTokens(usageDetails?.summary.inputTokens, t("usageUnknown"))}`}
                        className={`shrink-0 font-mono text-[10px] font-medium whitespace-nowrap ${
                          (cacheReadTokens ?? 0) > 0
                            ? "text-[var(--status-success-fg)]"
                            : "text-[var(--text-tertiary)]"
                        }`}
                      >
                        {cacheHitRate}
                      </span>
                    ) : null}
                  </div>
                );
              })()}
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {usageDetails
                  ? formatUsageTokens(
                      usageDetails.summary.inputTokens,
                      usageDetails.summary.invocationCount,
                      t("usageUnknown"),
                      usageDetails.summary.knownInvocationCount,
                    )
                  : "—"}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              {(() => {
                const reasoningTokens = usageDetails?.summary.reasoningTokens ?? null;
                const reasoningRate = usageDetails
                  ? formatUsagePercent(
                      reasoningTokens,
                      usageDetails.summary.outputTokens,
                      usageDetails.summary.invocationCount,
                      usageDetails.summary.knownInvocationCount,
                    )
                  : null;
                return (
                  <div className="flex items-baseline justify-between gap-1.5">
                    <span className="text-[11px] text-[var(--text-tertiary)] truncate">
                      {t("settingsUsageOutputTokens")}
                    </span>
                    {reasoningRate ? (
                      <span
                        data-testid="usage-summary-reasoning-rate"
                        title={`${t("settingsUsageReasoningPrefix")} ${formatCompactTokens(reasoningTokens, t("usageUnknown"))} / ${formatCompactTokens(usageDetails?.summary.outputTokens, t("usageUnknown"))}`}
                        className="shrink-0 font-mono text-[10px] font-medium whitespace-nowrap text-[var(--text-secondary)]"
                      >
                        {reasoningRate}
                      </span>
                    ) : null}
                  </div>
                );
              })()}
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {usageDetails
                  ? formatUsageTokens(
                      usageDetails.summary.outputTokens,
                      usageDetails.summary.invocationCount,
                      t("usageUnknown"),
                      usageDetails.summary.knownInvocationCount,
                    )
                  : "—"}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageInvocations")}
              </div>
              <div className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]">
                {usageDetails
                  ? formatCompactTokens(usageDetails.summary.invocationCount, "0")
                  : "—"}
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
                disabled={loadingProvider || !!infBusy}
                onValueChange={(id) => setProviderQuery({ id: id || undefined })}
                className="w-[200px]"
                inlineDescription
                searchable={profiles.length > 8}
                searchPlaceholder={t("aiProviderSearch")}
                emptyText={t("aiNoMatches")}
                options={[
                  ...(!selectedProviderId ? [{ value: "", label: t("onbProviderLabel"), disabled: true }] : []),
                  ...profiles.map((p) => ({
                    value: p.id,
                    label: providerNames[p.id],
                    icon: <ProviderIcon icon={p.icon} />,
                    description: p.baseUrl,
                    keywords: p.id,
                  })),
                ]}
              />
              <Button
                variant="secondary"
                size="xs"
                leftIcon={<Plus strokeWidth={1.75} />}
                disabled={loadingProvider || !!infBusy}
                onClick={() => setDialog("new")}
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
            activeProvider && (
              <div className="flex items-center gap-2">
                {activeProvider.connected && (
                  <Badge tone="success" size="sm" dot>
                    {t("settingsModelConnected")}
                  </Badge>
                )}
                <Button
                  variant={activeProvider.connected ? "secondary" : "primary"}
                  size="xs"
                  disabled={loadingProvider || !!infBusy}
                  onClick={() => setDialog(activeProvider)}
                >
                  {t("aiReconnect")}
                </Button>
                {activeProvider.connected && (
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={loadingProvider || !!infBusy}
                    onClick={() => void disconnect(activeProvider.id)}
                  >
                    {t("settingsModelDisconnectBtn")}
                  </Button>
                )}
              </div>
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
                onValueChange={(id) => {
                  setSelectedModelId(id);
                  setReasoning(defaultReasoning(infView.models.find((m) => m.id === id)?.reasoningLevels));
                  setInfFeedback(null);
                }}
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
                { value: "minimal", label: "Minimal" },
                { value: "low", label: "Low" },
                { value: "medium", label: "Medium" },
                { value: "high", label: "High" },
                { value: "xhigh", label: "Extra high" },
                { value: "max", label: "Max" },
              ].filter((o) => !levels || (levels.length ? levels.includes(o.value) : o.value === "off"))}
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
                value={contextCustomMode ? "custom" : contextWindowLimit}
                onValueChange={(next) => {
                  if (next === "custom") {
                    setContextCustomMode(true);
                    if (!contextWindowLimit) setContextWindowLimit("128000");
                  } else {
                    setContextCustomMode(false);
                    setContextWindowLimit(next);
                  }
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
              {contextCustomMode ? (
                <input
                  type="number"
                  aria-label={`${t("settingsModelContextLimitTitle")} · ${t("settingsModelContextCustom")}`}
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
                value={compactionCustomMode ? "custom" : compactionPercent}
                onValueChange={(next) => {
                  if (next === "custom") {
                    setCompactionCustomMode(true);
                    if (!compactionPercent) setCompactionPercent("90");
                  } else {
                    setCompactionCustomMode(false);
                    setCompactionPercent(next);
                  }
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
              {compactionCustomMode ? (
                <>
                  <input
                    type="number"
                    aria-label={`${t("settingsModelCompactionTitle")} · ${t("settingsModelContextCustom")}`}
                    min={30}
                    max={98}
                    value={compactionPercent}
                    onChange={(e) => setCompactionPercent(e.target.value)}
                    className="bs-settings-input w-[72px] text-right tabular-nums"
                  />
                  <span className="text-[12px] text-[var(--text-tertiary)]">%</span>
                </>
              ) : null}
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
              `${t("settingsModelInUsePrefix")} ${providerNames[infView.inference.providerId] ?? infView.inference.providerId} · ${infView.inference.modelId}`
            ) : (
              t("settingsModelNoSelection")
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              size="xs"
              loading={infBusy === "test"}
              disabled={loadingProvider || !!infBusy || !activeProvider?.connected || !selectedModelId.trim()}
              onClick={() => void handleTestInference()}
            >
              {t("settingsTestBtn")}
            </Button>
            <Button
              variant="primary"
              size="xs"
              loading={infBusy === "save"}
              disabled={loadingProvider || !!infBusy || !activeProvider?.connected || !selectedModelId.trim()}
              onClick={() => void handleApplyInference()}
            >
              {t("settingsApplyBtn")}
            </Button>
          </div>
        </div>
      </SettingsGroup>

      {/* Existing workspace provider records retain their test and toggle controls. */}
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
            <DedicatedModelPicker
              value={utilityDraft}
              onChange={(next) => {
                setUtilityDraft(next);
                setSpecialFeedback(null);
              }}
              profiles={profiles}
              providerNames={providerNames}
              loadModels={loadProviderModels}
              labels={dedicatedLabels(t("settingsModelUtilityTitle"))}
              disabled={!features || specialSaving}
            />
          }
        />
        <SettingsRow
          stackControl
          title={t("settingsModelRoutineTitle")}
          description={t("settingsModelRoutineDesc")}
          control={
            <DedicatedModelPicker
              value={routineDraft}
              onChange={(next) => {
                setRoutineDraft(next);
                setSpecialFeedback(null);
              }}
              profiles={profiles}
              providerNames={providerNames}
              loadModels={loadProviderModels}
              labels={dedicatedLabels(t("settingsModelRoutineTitle"))}
              disabled={!features || specialSaving}
            />
          }
        />
        <div className="bs-settings-row flex-wrap">
          <div className="min-w-0 flex-1 text-[12px]">
            {specialFeedback ? (
              <span
                className={
                  specialFeedback.ok
                    ? "text-[var(--status-success-fg)]"
                    : "text-[var(--status-danger-fg)]"
                }
              >
                {specialFeedback.text}
              </span>
            ) : null}
          </div>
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

      <div className="mt-6">
        <ExecutorProfilesSection api={api} locale={locale} />
      </div>

      {/* Personal Token Usage Breakdown Dialog */}
      <TokenUsageDetailsModal
        open={usageModalOpen}
        onOpenChange={setUsageModalOpen}
        locale={locale}
        usagePeriod={usagePeriod}
        onUsagePeriodChange={setUsagePeriod}
        usageTab={usageTab}
        onUsageTabChange={setUsageTab}
        usageDetails={usageDetails}
        usageLoading={usageLoading}
        providerNames={providerNames}
      />

      {api && dialog && (dialog !== "new" && dialog.authKind === "oauth" ? (
        <Modal open title={t("aiReconnect")} onOpenChange={() => setDialog(null)}>
          <ProviderAuth
            api={api}
            t={t}
            provider={{ ...dialog, connected: false }}
            onBack={() => setDialog(null)}
            onReady={connected}
          />
        </Modal>
      ) : (
        <ProviderForm
          api={api}
          t={t}
          presets={presets}
          providers={infView?.providers ?? []}
          draft={dialog === "new" ? undefined : draftFor(dialog)}
          onClose={() => setDialog(null)}
          onReady={connected}
        />
      ))}
    </div>
  );
}
