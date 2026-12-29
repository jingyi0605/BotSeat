import { useEffect, useRef, useState } from "react";
import { Select, type SelectOption } from "../../components/ui";
import type {
  FeatureModelOverride,
  InferenceModelOption,
  InferenceProviderView,
} from "../../lib/types";
import { ProviderIcon } from "../onboarding/ProviderIcon";

export interface DedicatedModelPickerLabels {
  /** Row title, used to build accessible names for both controls. */
  title: string;
  provider: string;
  model: string;
  followGlobal: string;
  modelPlaceholder: string;
  providerSearch: string;
  modelSearch: string;
  noMatches: string;
}

export interface DedicatedModelPickerProps {
  value: FeatureModelOverride | null;
  onChange: (next: FeatureModelOverride | null) => void;
  /** Configured provider profiles, same list as the primary provider picker. */
  profiles: InferenceProviderView[];
  providerNames: Record<string, string>;
  loadModels: (providerId: string) => Promise<InferenceModelOption[]>;
  labels: DedicatedModelPickerLabels;
  disabled?: boolean;
}

/**
 * Provider + model picker for a feature-level model override. An empty provider
 * means "follow the global default model".
 */
export function DedicatedModelPicker({
  value,
  onChange,
  profiles,
  providerNames,
  loadModels,
  labels,
  disabled,
}: DedicatedModelPickerProps) {
  const providerId = value?.providerId ?? "";
  const [models, setModels] = useState<InferenceModelOption[]>([]);
  const [loading, setLoading] = useState(false);
  const latestProvider = useRef(providerId);
  latestProvider.current = providerId;

  useEffect(() => {
    if (!providerId) {
      setModels([]);
      return;
    }
    let stale = false;
    setLoading(true);
    void loadModels(providerId)
      .then((list) => {
        if (!stale) setModels(list);
      })
      .catch(() => {
        if (!stale) setModels([]);
      })
      .finally(() => {
        if (!stale) setLoading(false);
      });
    return () => {
      stale = true;
    };
  }, [providerId, loadModels]);

  const handleProviderChange = (id: string) => {
    if (!id) {
      onChange(null);
      return;
    }
    if (id === providerId) return;
    onChange({ providerId: id, modelId: "" });
    const recommended = profiles.find((p) => p.id === id)?.recommendedModels;
    void loadModels(id)
      .then((list) => {
        if (latestProvider.current !== id) return;
        const pick =
          recommended?.find((m) => list.some((o) => o.id === m)) ?? list[0]?.id ?? "";
        if (pick) onChange({ providerId: id, modelId: pick });
      })
      .catch(() => undefined);
  };

  const providerOptions: SelectOption[] = [
    { value: "", label: labels.followGlobal },
    ...profiles.map((p) => ({
      value: p.id,
      label: providerNames[p.id] ?? p.id,
      icon: <ProviderIcon icon={p.icon} />,
      description: p.baseUrl,
      keywords: p.id,
    })),
  ];
  // Keep a previously saved provider visible even if its profile is no longer configured.
  if (providerId && !profiles.some((p) => p.id === providerId)) {
    providerOptions.push({ value: providerId, label: providerNames[providerId] ?? providerId });
  }

  const modelId = value?.modelId ?? "";
  const modelOptions: SelectOption[] = models.map((m) => ({
    value: m.id,
    label: m.name || m.id,
    description: m.name && m.name !== m.id ? m.id : undefined,
    keywords: m.id,
  }));
  if (modelId && !models.some((m) => m.id === modelId)) {
    modelOptions.unshift({ value: modelId, label: modelId });
  }

  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <Select
        aria-label={`${labels.title} · ${labels.provider}`}
        value={providerId}
        disabled={disabled}
        onValueChange={handleProviderChange}
        className="w-[180px]"
        inlineDescription
        searchable={profiles.length > 8}
        searchPlaceholder={labels.providerSearch}
        emptyText={labels.noMatches}
        options={providerOptions}
      />
      {providerId ? (
        models.length > 0 || loading ? (
          <Select
            aria-label={`${labels.title} · ${labels.model}`}
            value={modelId}
            disabled={disabled || loading}
            onValueChange={(id) => onChange({ providerId, modelId: id })}
            placeholder={labels.model}
            className="w-[200px]"
            searchable
            searchPlaceholder={labels.modelSearch}
            emptyText={labels.noMatches}
            options={modelOptions}
          />
        ) : (
          <input
            aria-label={`${labels.title} · ${labels.model}`}
            value={modelId}
            disabled={disabled}
            onChange={(e) => onChange({ providerId, modelId: e.target.value })}
            placeholder={labels.modelPlaceholder}
            className="bs-settings-input w-[200px]"
          />
        )
      ) : null}
    </div>
  );
}
