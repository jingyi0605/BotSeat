import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BarChart3, Plus, RefreshCw, Trash2 } from "lucide-react";
import { Badge, Button, Modal, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  FeatureModelOverride,
  FeatureSettingsView,
  ImageCandidateModelView,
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
  WorkspaceProjectTokenUsageItem,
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

function formatEnterpriseWindowLabel(
  rawWindow: string,
  t: (key: AppMessageKey) => string,
): string {
  if (rawWindow === "today") return t("settingsUsagePeriodToday");
  if (rawWindow === "7d") return t("settingsUsagePeriod7d");
  if (rawWindow === "30d") return t("settingsUsagePeriod30d");
  if (rawWindow === "current_month") return t("settingsUsagePeriodMonth");
  if (rawWindow === "all") return t("settingsUsagePeriodAll");
  return rawWindow;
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
  const [projectUsage, setProjectUsage] = useState<WorkspaceProjectTokenUsageItem[]>([]);
  const [projectUsageStatus, setProjectUsageStatus] = useState<"idle" | "ready" | "unknown">("idle");
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    if (!api?.getWorkspaceTokenUsage && !api?.getWorkspaceProjectTokenUsage) return;
    setLoading(true);
    try {
      const [summaryRes, projectsRes] = await Promise.allSettled([
        api.getWorkspaceTokenUsage ? api.getWorkspaceTokenUsage() : Promise.resolve(null),
        api.getWorkspaceProjectTokenUsage
          ? api.getWorkspaceProjectTokenUsage("current_month")
          : Promise.resolve(null),
      ]);
      if (summaryRes.status === "fulfilled" && summaryRes.value) {
        setUsage(summaryRes.value);
      }
      if (projectsRes.status === "fulfilled" && projectsRes.value) {
        setProjectUsage(Array.isArray(projectsRes.value.projects) ? projectsRes.value.projects : []);
        setProjectUsageStatus(projectsRes.value.status === "unknown" ? "unknown" : "ready");
      } else if (api.getWorkspaceProjectTokenUsage) {
        setProjectUsage([]);
        setProjectUsageStatus("unknown");
      }
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const summaryReady = usage
    ? usage.status === "ready"
    : settings?.tokenUsage?.status === "ready";
  const inputTokens = summaryReady
    ? (usage?.inputTokens ?? settings?.tokenUsage?.inputTokens ?? null)
    : null;
  const outputTokens = summaryReady
    ? (usage?.outputTokens ?? settings?.tokenUsage?.outputTokens ?? null)
    : null;
  const totalTokens = summaryReady
    ? (usage?.totalTokens ??
      (inputTokens != null && outputTokens != null ? inputTokens + outputTokens : null))
    : null;
  const rawWindow = usage?.windowLabel || settings?.tokenUsage?.periodLabel || "current_month";
  const windowLabel = formatEnterpriseWindowLabel(rawWindow, t);
  const effectivePolicyState = policyState || "active";
  const inputShare = formatUsagePercent(inputTokens, totalTokens, 1);
  const outputShare = formatUsagePercent(outputTokens, totalTokens, 1);

  const maxProjectTokens = useMemo(
    () =>
      Math.max(
        0,
        ...projectUsage.map((item) =>
          item.totalTokens != null && item.totalTokens > 0 ? item.totalTokens : 0,
        ),
      ),
    [projectUsage],
  );
  const projectSumTokens = useMemo(
    () =>
      projectUsage.reduce(
        (sum, item) =>
          sum + (item.totalTokens != null && item.totalTokens > 0 ? item.totalTokens : 0),
        0,
      ),
    [projectUsage],
  );
  const projectShareDenominator =
    rawWindow === "current_month" && totalTokens != null && totalTokens > 0
      ? totalTokens
      : projectSumTokens;

  return (
    <div data-testid="enterprise-readonly-usage">
      <SettingsIntro>{t("enterpriseModelHiddenNotice")}</SettingsIntro>

      <SettingsGroup className="mb-5">
        <div className="py-3.5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 min-w-0">
              <BarChart3
                className="size-4 shrink-0 text-[var(--text-secondary)]"
                strokeWidth={1.75}
              />
              <div className="min-w-0">
                <div className="text-[13px] font-semibold text-[var(--text-primary)]">
                  {t("settingsUsageCardTitle")}
                </div>
                <div className="text-[12px] text-[var(--text-secondary)]">
                  {t("settingsEnterpriseUsageDesc")}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              <Badge tone="enterprise" size="sm" data-testid="enterprise-usage-window-badge">
                {windowLabel}
              </Badge>
              <Badge tone="neutral" size="sm" data-testid="enterprise-usage-policy-badge">
                {effectivePolicyState}
              </Badge>
              <Button
                variant="secondary"
                size="xs"
                loading={loading}
                aria-label={t("settingsRefreshBtn")}
                title={t("settingsRefreshBtn")}
                onClick={() => void load()}
              >
                <RefreshCw className="size-3.5" strokeWidth={1.75} />
              </Button>
            </div>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2 tabular-nums">
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="text-[11px] text-[var(--text-tertiary)]">
                {t("settingsUsageTotalTokens")}
              </div>
              <div
                data-testid="enterprise-usage-total"
                className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]"
              >
                {formatCompactTokens(totalTokens, t("usageUnknown"))}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[11px] text-[var(--text-tertiary)] truncate">
                  {t("settingsUsageInputTokens")}
                </span>
                {inputShare ? (
                  <span
                    data-testid="enterprise-usage-input-share"
                    className="shrink-0 font-mono text-[10px] font-medium whitespace-nowrap text-[var(--text-secondary)]"
                  >
                    {inputShare}
                  </span>
                ) : null}
              </div>
              <div
                data-testid="enterprise-usage-input"
                className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]"
              >
                {formatCompactTokens(inputTokens, t("usageUnknown"))}
              </div>
            </div>
            <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3 py-2">
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[11px] text-[var(--text-tertiary)] truncate">
                  {t("settingsUsageOutputTokens")}
                </span>
                {outputShare ? (
                  <span
                    data-testid="enterprise-usage-output-share"
                    className="shrink-0 font-mono text-[10px] font-medium whitespace-nowrap text-[var(--text-secondary)]"
                  >
                    {outputShare}
                  </span>
                ) : null}
              </div>
              <div
                data-testid="enterprise-usage-output"
                className="mt-0.5 font-mono text-[15px] font-semibold text-[var(--text-primary)]"
              >
                {formatCompactTokens(outputTokens, t("usageUnknown"))}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)] pt-2.5 text-[11.5px] text-[var(--text-tertiary)]">
            <span>
              {t("settingsUsageLastUpdatedLabel")}:{" "}
              {summaryReady && usage?.updatedAt
                ? new Date(usage.updatedAt).toLocaleString(locale)
                : t("usageUnknown")}
            </span>
            <span>
              {t("settingsUsageWindowLabel")}: {windowLabel}
            </span>
          </div>
        </div>
      </SettingsGroup>

      <div className="mt-4" data-testid="enterprise-project-usage-section">
        <SectionLabel>{t("settingsEnterpriseProjectUsageTitle")}</SectionLabel>
        <SettingsGroup testId="enterprise-project-usage-list">
          {projectUsageStatus !== "ready" ? (
            <SettingsRow
              title={t("settingsEnterpriseProjectUsageUnavailable")}
              control={
                <span className="font-mono text-[12px] text-[var(--text-tertiary)]">
                  {t("usageUnknown")}
                </span>
              }
            />
          ) : projectUsage.length === 0 ? (
            <SettingsRow
              title={t("settingsEnterpriseProjectUsageEmpty")}
              control={
                <span className="font-mono text-[12px] text-[var(--text-tertiary)]">0</span>
              }
            />
          ) : (
            <div className="divide-y divide-[var(--border-hairline)]">
              {projectUsage.map((item) => {
                const barPct =
                  item.totalTokens != null && item.totalTokens > 0 && maxProjectTokens > 0
                    ? Math.max(
                        2,
                        Math.min(100, Math.round((item.totalTokens / maxProjectTokens) * 100)),
                      )
                    : 0;
                const projectShare = formatUsagePercent(
                  item.totalTokens,
                  projectShareDenominator,
                  1,
                );
                return (
                  <div key={item.projectId} className="space-y-1.5 py-2.5 tabular-nums">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[13px] font-medium text-[var(--text-primary)] truncate">
                        {item.projectName || item.projectId}
                      </span>
                      <span
                        data-testid={`enterprise-project-usage-row-${item.projectId}`}
                        className="shrink-0 font-mono text-[13px] font-semibold text-[var(--text-primary)] tabular-nums"
                      >
                        {formatCompactTokens(item.totalTokens, t("usageUnknown"))}
                      </span>
                    </div>
                    <div className="h-[3px] w-full overflow-hidden rounded-full bg-[var(--border-hairline)]">
                      {barPct > 0 ? (
                        <div
                          data-testid={`enterprise-project-usage-bar-${item.projectId}`}
                          className="h-full rounded-full bg-[var(--accent)]/80 transition-[width] duration-200"
                          style={{ width: `${barPct}%` }}
                        />
                      ) : null}
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-x-2 text-[11px] text-[var(--text-tertiary)] tabular-nums">
                      <span className="truncate">
                        {t("settingsUsageInputShort")}{" "}
                        {formatCompactTokens(item.inputTokens, t("usageUnknown"))} ·{" "}
                        {t("settingsUsageOutputShort")}{" "}
                        {formatCompactTokens(item.outputTokens, t("usageUnknown"))}
                      </span>
                      {projectShare ? (
                        <span
                          data-testid={`enterprise-project-usage-share-${item.projectId}`}
                          className="shrink-0 font-mono"
                        >
                          {projectShare}
                        </span>
                      ) : null}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </SettingsGroup>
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
  const CUSTOM_IMAGE_MODEL_VALUE = "__custom__";
  type ImageModelsLoadState = {
    status: "loading" | "loaded" | "error";
    models: ImageCandidateModelView[];
    error?: string;
  };
  const [imgGen, setImgGen] = useState<ImageGenerationSettingsView | null>(null);
  const [imgEnabled, setImgEnabled] = useState(false);
  const [imgProviderId, setImgProviderId] = useState("");
  const [imgModelId, setImgModelId] = useState("");
  const [imgCustomModelMode, setImgCustomModelMode] = useState(false);
  const [useSeparateEdit, setUseSeparateEdit] = useState(false);
  const [editProviderId, setEditProviderId] = useState("");
  const [editModelId, setEditModelId] = useState("");
  const [editCustomModelMode, setEditCustomModelMode] = useState(false);
  const [maxCallsDraft, setMaxCallsDraft] = useState("");
  const [imgModelsState, setImgModelsState] = useState<Record<string, ImageModelsLoadState>>({});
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
        const providers = img.providers ?? [];
        setImgGen({ ...img, providers });
        setImgEnabled(img.enabled ?? Boolean(img.model));
        setImgProviderId(img.model?.providerId ?? providers[0]?.id ?? "");
        setImgModelId(img.model?.modelId ?? "");
        setUseSeparateEdit(Boolean(img.editModel));
        setEditProviderId(img.editModel?.providerId ?? img.model?.providerId ?? providers[0]?.id ?? "");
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

  const fetchImageModelsFor = useCallback(
    async (providerId: string) => {
      if (!api?.listImageGenerationModels || !providerId) return;
      setImgModelsState((prev) => ({
        ...prev,
        [providerId]: {
          status: "loading",
          models: prev[providerId]?.models ?? [],
        },
      }));
      try {
        const models = await api.listImageGenerationModels(providerId);
        setImgModelsState((prev) => ({
          ...prev,
          [providerId]: {
            status: "loaded",
            models: Array.isArray(models) ? models : [],
          },
        }));
      } catch (err) {
        setImgModelsState((prev) => ({
          ...prev,
          [providerId]: {
            status: "error",
            models: prev[providerId]?.models ?? [],
            error: err instanceof Error ? err.message : String(err),
          },
        }));
      }
    },
    [api],
  );

  useEffect(() => {
    if (!imgProviderId || imgModelsState[imgProviderId]) return;
    void fetchImageModelsFor(imgProviderId);
  }, [imgProviderId, imgModelsState, fetchImageModelsFor]);

  useEffect(() => {
    if (!useSeparateEdit || !editProviderId || imgModelsState[editProviderId]) return;
    void fetchImageModelsFor(editProviderId);
  }, [useSeparateEdit, editProviderId, imgModelsState, fetchImageModelsFor]);

  const refreshImageGenProviders = useCallback(() => {
    if (!api?.getImageGenerationSettings) return;
    void api
      .getImageGenerationSettings()
      .then((img) => {
        if (!img) return;
        const providers = img.providers ?? [];
        setImgGen({ ...img, providers });
        setImgProviderId((cur) => cur || img.model?.providerId || providers[0]?.id || "");
        setEditProviderId((cur) => cur || img.editModel?.providerId || img.model?.providerId || providers[0]?.id || "");
      })
      .catch(() => {});
  }, [api]);

  const connected = (source: ModelSource) => {
    setDialog(null);
    setProviderQuery({ id: source.id, modelId: source.recommended?.find((id) => source.models.some((m) => m.id === id)) });
    refreshImageGenProviders();
  };

  const disconnect = async (id: string) => {
    if (!api?.disconnectInferenceProvider) return;
    setLoadingProvider(true);
    try {
      await api.disconnectInferenceProvider(id);
      setProviderQuery({});
      refreshImageGenProviders();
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

  const parseMaxCalls = (): { ok: true; value: number | null } | { ok: false } => {
    const trimmed = maxCallsDraft.trim();
    if (!trimmed) return { ok: true, value: null };
    const n = Number(trimmed);
    if (!Number.isInteger(n) || n < 1 || n > 100) return { ok: false };
    return { ok: true, value: n };
  };

  const persistImageGen = async (opts: { clear?: boolean; enabledOverride?: boolean } = {}) => {
    if (!api?.putImageGenerationSettings) return;
    const clear = Boolean(opts.clear);
    const nextEnabled = clear ? false : (opts.enabledOverride ?? imgEnabled);
    const parsedMax = parseMaxCalls();
    if (!parsedMax.ok) {
      setImgFeedback({ ok: false, text: t("settingsModelImageGenMaxCallsInvalid") });
      return;
    }

    const model: ImageModelRef | null =
      !clear && imgProviderId && imgModelId.trim()
        ? { providerId: imgProviderId, modelId: imgModelId.trim() }
        : null;
    if (!clear && nextEnabled && !model) {
      setImgFeedback({ ok: false, text: t("settingsModelImageGenNeedModel") });
      return;
    }
    const editModel: ImageModelRef | null =
      model && useSeparateEdit && editProviderId && editModelId.trim()
        ? { providerId: editProviderId, modelId: editModelId.trim() }
        : null;

    setImgBusy("save");
    setImgFeedback(null);
    try {
      const saved = await api.putImageGenerationSettings({
        enabled: nextEnabled,
        model,
        editModel,
        maxCallsPerTurn: parsedMax.value,
      });
      setImgGen((prev) => ({
        ...saved,
        providers: saved.providers ?? prev?.providers ?? [],
      }));
      setImgEnabled(saved.enabled ?? nextEnabled);
      if (clear) {
        setImgModelId("");
        setImgCustomModelMode(false);
        setUseSeparateEdit(false);
        setEditModelId("");
        setEditCustomModelMode(false);
      }
      setImgFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setImgFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setImgBusy(null);
    }
  };

  const handleToggleImageGenEnabled = (checked: boolean) => {
    setImgEnabled(checked);
    setImgFeedback(null);
    const hasModel = Boolean(imgProviderId && imgModelId.trim());
    if (!checked && (hasModel || imgGen?.model)) {
      void persistImageGen({ enabledOverride: false });
    } else if (checked && hasModel) {
      void persistImageGen({ enabledOverride: true });
    }
  };

  const handleSaveImageGen = async (clear = false) => {
    await persistImageGen({ clear });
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

  const renderImageModelPicker = (params: {
    kind: "generate" | "edit";
    providerId: string;
    modelId: string;
    onChangeModelId: (next: string) => void;
    customMode: boolean;
    onChangeCustomMode: (next: boolean) => void;
    ariaLabel: string;
    testIdPrefix: string;
  }) => {
    const state = params.providerId ? imgModelsState[params.providerId] : undefined;
    const rawModels = state?.models ?? [];
    const candidateModels =
      params.kind === "edit"
        ? [
            ...rawModels.filter((m) => m.editing !== false),
            ...rawModels.filter((m) => m.editing === false),
          ]
        : rawModels;
    const hasMixedGroups =
      candidateModels.some((m) => m.likelyImage !== false) &&
      candidateModels.some((m) => m.likelyImage === false);
    const hasSelectedInList = candidateModels.some((m) => m.id === params.modelId);

    const selectOptions = [
      ...(params.modelId && !hasSelectedInList
        ? [
            {
              value: params.modelId,
              label: params.modelId,
              group: hasMixedGroups ? t("settingsModelImageGenGroupLikely") : undefined,
              keywords: params.modelId,
            },
          ]
        : []),
      ...candidateModels.map((m) => ({
        value: m.id,
        label: m.name || m.id,
        description: m.name && m.name !== m.id ? m.id : undefined,
        group: hasMixedGroups
          ? m.likelyImage !== false
            ? t("settingsModelImageGenGroupLikely")
            : t("settingsModelImageGenGroupAll")
          : undefined,
        keywords: m.id,
      })),
      {
        value: CUSTOM_IMAGE_MODEL_VALUE,
        label: t("settingsModelImageGenCustomOption"),
      },
    ];

    const canDiscover = Boolean(params.providerId && api?.listImageGenerationModels);
    const isLoading = state?.status === "loading";

    return (
      <div className="flex flex-col items-end gap-1.5">
        <div className="flex flex-wrap items-center gap-2">
          <Select
            aria-label={`${params.ariaLabel} · ${t("onbProviderLabel")}`}
            data-testid={`${params.testIdPrefix}-provider-select`}
            value={params.providerId}
            disabled={imgBusy !== null || (imgGen?.providers ?? []).length === 0}
            onValueChange={(nextId) => {
              if (params.kind === "generate") {
                setImgProviderId(nextId);
                setImgCustomModelMode(false);
                if (!useSeparateEdit) {
                  setEditProviderId(nextId);
                  setEditCustomModelMode(false);
                }
                if (imgGen?.model?.providerId === nextId) {
                  setImgModelId(imgGen.model.modelId);
                } else {
                  setImgModelId("");
                }
              } else {
                setEditProviderId(nextId);
                setEditCustomModelMode(false);
                if (imgGen?.editModel?.providerId === nextId) {
                  setEditModelId(imgGen.editModel.modelId);
                } else {
                  setEditModelId("");
                }
              }
              setImgFeedback(null);
            }}
            className="w-[150px]"
            options={[
              { value: "", label: t("onbProviderLabel") },
              ...(imgGen?.providers ?? []).map((p) => ({
                value: p.id,
                label: p.displayName,
              })),
            ]}
          />
          {params.customMode || !canDiscover ? (
            <div className="flex items-center gap-1.5">
              <input
                aria-label={params.ariaLabel}
                data-testid={`${params.testIdPrefix}-custom-input`}
                value={params.modelId}
                disabled={imgBusy !== null}
                onChange={(e) => {
                  params.onChangeModelId(e.target.value);
                  setImgFeedback(null);
                }}
                placeholder={t("settingsModelImageGenCustomPlaceholder")}
                className="bs-settings-input w-[200px]"
              />
              {canDiscover ? (
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={imgBusy !== null}
                  onClick={() => params.onChangeCustomMode(false)}
                >
                  {t("settingsModelImageGenUseList")}
                </Button>
              ) : null}
            </div>
          ) : (
            <Select
              aria-label={params.ariaLabel}
              data-testid={`${params.testIdPrefix}-model-select`}
              value={params.modelId}
              disabled={imgBusy !== null || !params.providerId}
              placeholder={
                isLoading
                  ? t("settingsModelImageGenModelsLoading")
                  : t("settingsModelImageGenSelectPlaceholder")
              }
              searchable
              searchPlaceholder={t("aiSearch")}
              emptyText={t("aiNoMatches")}
              onValueChange={(nextVal) => {
                if (nextVal === CUSTOM_IMAGE_MODEL_VALUE) {
                  params.onChangeCustomMode(true);
                } else {
                  params.onChangeModelId(nextVal);
                }
                setImgFeedback(null);
              }}
              className="w-[220px]"
              options={selectOptions}
            />
          )}
          {canDiscover ? (
            <Button
              variant="ghost"
              size="xs"
              loading={isLoading}
              disabled={imgBusy !== null}
              data-testid={`${params.testIdPrefix}-refresh-btn`}
              onClick={() => void fetchImageModelsFor(params.providerId)}
              aria-label={`${params.ariaLabel} · ${t("settingsModelImageGenRefreshModels")}`}
            >
              <RefreshCw className="size-3.5" strokeWidth={1.75} />
            </Button>
          ) : null}
        </div>
        {isLoading ? (
          <div
            data-testid={`${params.testIdPrefix}-models-status`}
            className="text-[11.5px] text-[var(--text-tertiary)]"
          >
            {t("settingsModelImageGenModelsLoading")}
          </div>
        ) : state?.status === "error" ? (
          <div
            data-testid={`${params.testIdPrefix}-models-status`}
            className="text-[11.5px] text-[var(--status-danger-fg)]"
          >
            {t("settingsModelImageGenModelsErrorPrefix")}
            {state.error}
          </div>
        ) : state?.status === "loaded" && candidateModels.length === 0 ? (
          <div
            data-testid={`${params.testIdPrefix}-models-status`}
            className="text-[11.5px] text-[var(--text-secondary)]"
          >
            {t("settingsModelImageGenModelsEmpty")}
          </div>
        ) : null}
      </div>
    );
  };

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
      <SettingsGroup testId="image-generation-settings-group">
        <SettingsRow
          title={t("settingsModelImageGenEnabledTitle")}
          description={t("settingsModelImageGenEnabledDesc")}
          control={
            <Switch
              checked={imgEnabled}
              disabled={imgBusy !== null}
              ariaLabel={t("settingsModelImageGenEnabledTitle")}
              onCheckedChange={handleToggleImageGenEnabled}
            />
          }
        />
        {(imgGen?.providers ?? []).length === 0 ? (
          <div className="border-t border-[var(--border-hairline)] px-4 py-3 text-[12px] text-[var(--text-secondary)]">
            {t("settingsModelImageGenNoProviders")}
          </div>
        ) : null}
        <SettingsRow
          stackControl
          title={t("settingsModelImageGenModelTitle")}
          control={renderImageModelPicker({
            kind: "generate",
            providerId: imgProviderId,
            modelId: imgModelId,
            onChangeModelId: setImgModelId,
            customMode: imgCustomModelMode,
            onChangeCustomMode: setImgCustomModelMode,
            ariaLabel: t("settingsModelImageGenModelTitle"),
            testIdPrefix: "image-gen",
          })}
        />
        <SettingsRow
          title={t("settingsModelImageGenEditToggleTitle")}
          description={t("settingsModelImageGenEditToggleDesc")}
          control={
            <Switch
              checked={useSeparateEdit}
              disabled={!imgModelId.trim() || imgBusy !== null}
              ariaLabel={t("settingsModelImageGenEditToggleTitle")}
              onCheckedChange={(checked) => {
                setUseSeparateEdit(checked);
                if (checked && !editProviderId) {
                  setEditProviderId(imgProviderId || imgGen?.providers[0]?.id || "");
                }
              }}
            />
          }
        />
        {useSeparateEdit ? (
          <SettingsRow
            stackControl
            title={t("settingsModelImageGenEditModelTitle")}
            control={renderImageModelPicker({
              kind: "edit",
              providerId: editProviderId,
              modelId: editModelId,
              onChangeModelId: setEditModelId,
              customMode: editCustomModelMode,
              onChangeCustomMode: setEditCustomModelMode,
              ariaLabel: t("settingsModelImageGenEditModelTitle"),
              testIdPrefix: "image-edit",
            })}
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
              disabled={imgBusy !== null}
              value={maxCallsDraft}
              onChange={(e) => {
                setMaxCallsDraft(e.target.value);
                setImgFeedback(null);
              }}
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
            ) : !imgEnabled ? (
              t("settingsModelImageGenDisabled")
            ) : imgGen?.model ? (
              `${t("settingsModelInUsePrefix")} ${imgGen.model.providerId} · ${imgGen.model.modelId}`
            ) : (
              t("onbDoneNotSet")
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {imgModelId.trim() || imgGen?.model ? (
              <Button
                variant="ghost"
                size="xs"
                disabled={imgBusy !== null}
                leftIcon={<Trash2 strokeWidth={1.75} />}
                onClick={() => void handleSaveImageGen(true)}
              >
                {t("settingsModelImageGenClear")}
              </Button>
            ) : null}
            <Button
              variant="secondary"
              size="xs"
              disabled={!imgProviderId || !imgModelId.trim() || imgBusy !== null}
              onClick={() => void handleTestImageGen("generate")}
            >
              {t("settingsModelImageGenTestGen")}
            </Button>
            <Button
              variant="secondary"
              size="xs"
              disabled={!imgProviderId || !imgModelId.trim() || imgBusy !== null}
              onClick={() => void handleTestImageGen("edit")}
            >
              {t("settingsModelImageGenTestEdit")}
            </Button>
            <Button
              variant="primary"
              size="xs"
              loading={imgBusy === "save"}
              disabled={imgBusy !== null}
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
