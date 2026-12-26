import { useEffect, useMemo, useState } from "react";
import { Select, type SelectOption } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { profileLabel } from "../onboarding/providers";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotModelOverride, InferenceSettingsView } from "../../lib/types";

const DEFAULT_VALUE = "__global__";
const REASONING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh"] as const;

export interface BotModelOverrideSelectProps {
  api: WorkspaceApi | null;
  locale: Locale;
  value: BotModelOverride | null | undefined;
  effectiveModel?: BotModelOverride | null;
  fallbackWarning?: boolean;
  onChange: (next: BotModelOverride | null) => Promise<void>;
}

export function BotModelOverrideSelect({
  api,
  locale,
  value,
  effectiveModel,
  fallbackWarning = false,
  onChange,
}: BotModelOverrideSelectProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [settings, setSettings] = useState<InferenceSettingsView | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const activeProviderId = value?.providerId ?? "";

  useEffect(() => {
    if (!api) return;
    let active = true;
    void api
      .getInferenceSettings(activeProviderId || undefined)
      .then((next) => {
        if (active) setSettings(next);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, activeProviderId]);

  const providers = (settings?.providers ?? []).filter((p) => p.connected);
  const selectedProvider = providers.find((p) => p.id === activeProviderId);
  const models = settings?.models ?? [];

  const configuredUnavailable =
    Boolean(value) &&
    settings !== null &&
    (!selectedProvider ||
      (models.length > 0 && !models.some((m) => m.id === value?.modelId)));

  const apply = async (next: BotModelOverride | null) => {
    setSaving(true);
    setError(null);
    try {
      await onChange(next);
    } catch (err) {
      setError(err instanceof Error && err.message ? err.message : t("botSettingsModelSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const handleProviderChange = async (providerId: string) => {
    if (providerId === DEFAULT_VALUE) {
      await apply(null);
      return;
    }
    if (!api) return;
    setSaving(true);
    setError(null);
    try {
      const catalog = await api.getInferenceSettings(providerId);
      setSettings(catalog);
      const providerMeta = catalog.providers.find((p) => p.id === providerId);
      const recommendedId = providerMeta?.recommendedModels?.find((rid) =>
        catalog.models.some((m) => m.id === rid),
      );
      const picked = recommendedId ?? catalog.models[0]?.id ?? "";
      if (!picked) {
        setError(t("botSettingsModelNoModels"));
        return;
      }
      const details = catalog.models.find((m) => m.id === picked);
      await onChange({
        providerId,
        modelId: picked,
        reasoning:
          details?.reasoningLevels?.[0] ?? catalog.inference?.reasoning ?? "medium",
      });
    } catch (err) {
      setError(err instanceof Error && err.message ? err.message : t("botSettingsModelSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const providerOptions = useMemo<SelectOption[]>(
    () => [
      { value: DEFAULT_VALUE, label: t("botSettingsModelUseGlobal") },
      ...providers.map((p) => ({
        value: p.id,
        label: profileLabel(p, providers) || p.id,
        keywords: p.id,
      })),
    ],
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [providers, locale],
  );

  const modelOptions = useMemo<SelectOption[]>(() => {
    const list: SelectOption[] = [];
    if (value && !models.some((m) => m.id === value.modelId)) {
      list.push({ value: value.modelId, label: value.modelId });
    }
    for (const m of models) {
      list.push({
        value: m.id,
        label: m.name || m.id,
        description: m.name && m.name !== m.id ? m.id : undefined,
        keywords: m.id,
      });
    }
    return list;
  }, [models, value]);

  const reasoningOptions = useMemo<SelectOption[]>(
    () => REASONING_LEVELS.map((level) => ({ value: level, label: level })),
    [],
  );

  return (
    <div className="flex flex-col gap-2.5" data-testid="bot-model-override-section">
      <div className="flex flex-col gap-1">
        <span className="px-0.5 text-[11px] font-medium text-[var(--text-tertiary)]">
          {t("botSettingsModelProvider")}
        </span>
        <Select
          variant="inspector"
          aria-label={t("botSettingsModelProvider")}
          disabled={saving}
          value={value ? value.providerId : DEFAULT_VALUE}
          options={providerOptions}
          onValueChange={(nextProvider) => void handleProviderChange(nextProvider)}
        />
      </div>

      {value && models.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="px-0.5 text-[11px] font-medium text-[var(--text-tertiary)]">
            {t("botSettingsModelSelect")}
          </span>
          <Select
            variant="inspector"
            aria-label={t("botSettingsModelSelect")}
            disabled={saving}
            value={value.modelId}
            options={modelOptions}
            searchable
            searchPlaceholder={t("aiSearch")}
            emptyText={t("aiNoMatches")}
            onValueChange={(modelId) => {
              const details = models.find((m) => m.id === modelId);
              void apply({
                providerId: value.providerId,
                modelId,
                reasoning: value.reasoning ?? details?.reasoningLevels?.[0] ?? "medium",
              });
            }}
          />
        </div>
      )}

      {value && (
        <div className="flex flex-col gap-1">
          <span className="px-0.5 text-[11px] font-medium text-[var(--text-tertiary)]">
            {t("botSettingsModelReasoning")}
          </span>
          <Select
            variant="inspector"
            aria-label={t("botSettingsModelReasoning")}
            disabled={saving}
            value={value.reasoning ?? "medium"}
            options={reasoningOptions}
            onValueChange={(nextReasoning) =>
              void apply({
                providerId: value.providerId,
                modelId: value.modelId,
                reasoning: nextReasoning,
              })
            }
          />
        </div>
      )}

      {effectiveModel && (
        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5 py-2">
          <div className="text-[10.5px] font-medium text-[var(--text-tertiary)]">
            {t("botSettingsModelEffective")}
          </div>
          <div className="mt-0.5 flex items-center gap-1.5 text-caption font-medium text-[var(--text-secondary)]">
            <span className="min-w-0 truncate">
              {effectiveModel.providerId} / {effectiveModel.modelId}
            </span>
            {effectiveModel.reasoning && (
              <span className="shrink-0 rounded-full bg-[var(--bg-canvas-elevated)] px-1.5 py-0.5 text-[10px] text-[var(--text-tertiary)]">
                {effectiveModel.reasoning}
              </span>
            )}
          </div>
        </div>
      )}

      {(fallbackWarning || configuredUnavailable) && (
        <p
          role="alert"
          className="rounded-[var(--radius-md)] bg-[var(--status-warning-bg)] px-2.5 py-2 text-caption text-[var(--status-warning-text)]"
        >
          {t("botSettingsModelFallbackWarn")}
        </p>
      )}

      {error && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {error}
        </p>
      )}
    </div>
  );
}
