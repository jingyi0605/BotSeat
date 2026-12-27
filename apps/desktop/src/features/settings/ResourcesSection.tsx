import { useCallback, useEffect, useState } from "react";
import { Banner, Button, Input, SegmentedControl, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { describeHostError } from "./localServiceState";
import { SectionLabel, SettingsDisclosure, SettingsGroup, SettingsRow } from "./SettingsUi";

export interface ResourcesSectionProps {
  serverUrl: string;
  locale: Locale;
  sandboxProvider?: string;
  bridge?: HostBridge;
}

const GIB = 1024 * 1024 * 1024;
const MIB = 1024 * 1024;

type PresetId = "light" | "balanced" | "performance";
type PresetChoice = PresetId | "custom";

interface ResourceValues {
  computerMemory: string;
  desktopMemory: string;
  computerCpu: string;
  workerConcurrency: string;
  engineMemory: string;
  engineCpu: string;
}

const PRESETS: Record<PresetId, ResourceValues> = {
  light: {
    computerMemory: "2g",
    desktopMemory: "1g",
    computerCpu: "2",
    workerConcurrency: "2",
    engineMemory: "4g",
    engineCpu: "2",
  },
  balanced: {
    computerMemory: "4g",
    desktopMemory: "3g",
    computerCpu: "4",
    workerConcurrency: "4",
    engineMemory: "8g",
    engineCpu: "4",
  },
  performance: {
    computerMemory: "8g",
    desktopMemory: "6g",
    computerCpu: "6",
    workerConcurrency: "8",
    engineMemory: "12g",
    engineCpu: "6",
  },
};

function formatBytesToCliSize(bytes: unknown): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes % GIB === 0) return `${bytes / GIB}g`;
  return `${Math.max(512, Math.round(bytes / MIB))}m`;
}

/** Engine VM limits only apply to managed VMs (Lima / WSL); native & external engines ignore them. */
function engineIsManaged(kind: string): boolean {
  return kind === "managed-lima" || kind === "managed-wsl";
}

function applicableKeys(
  usesLocalComputer: boolean,
  managedEngine: boolean,
): (keyof ResourceValues)[] {
  const keys: (keyof ResourceValues)[] = ["workerConcurrency"];
  if (usesLocalComputer) keys.push("computerMemory", "desktopMemory", "computerCpu");
  if (managedEngine) keys.push("engineMemory", "engineCpu");
  return keys;
}

export function matchPreset(
  values: ResourceValues,
  usesLocalComputer: boolean,
  managedEngine: boolean,
): PresetChoice {
  const keys = applicableKeys(usesLocalComputer, managedEngine);
  for (const id of ["light", "balanced", "performance"] as const) {
    if (keys.every((k) => values[k].trim() === PRESETS[id][k])) return id;
  }
  return "custom";
}

export function ResourcesSection({
  serverUrl,
  locale,
  sandboxProvider = "docker",
  bridge = hostBridge,
}: ResourcesSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const usesLocalComputer = sandboxProvider.toLowerCase() === "docker";

  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">("loading");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [initial, setInitial] = useState<ResourceValues | null>(null);
  const [values, setValues] = useState<ResourceValues | null>(null);
  const [engineKind, setEngineKind] = useState<string>("external");
  const [wslManaged, setWslManaged] = useState(false);
  const [applyWslconfig, setApplyWslconfig] = useState(false);
  const [restartWsl, setRestartWsl] = useState(false);
  const [customOpen, setCustomOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const managedEngine = engineIsManaged(engineKind);

  const load = useCallback(async () => {
    if (!bridge.localServerResourcesGet) {
      setLoadState("error");
      return;
    }
    setLoadState("loading");
    setLoadError(null);
    try {
      const res = await bridge.localServerResourcesGet(serverUrl);
      const j = res.json;
      if (!res.ok || !j) {
        setLoadState("error");
        setLoadError((res.stderr || res.stdout || "").trim() || null);
        return;
      }
      const next: ResourceValues = {
        computerMemory: formatBytesToCliSize(j.computerMemoryBytes),
        desktopMemory: formatBytesToCliSize(j.desktopMemoryBytes),
        computerCpu:
          typeof j.computerCpu === "number"
            ? String(j.computerCpu)
            : j.computerCpu === null
              ? "unlimited"
              : "",
        workerConcurrency:
          typeof j.workerConcurrency === "number" ? String(j.workerConcurrency) : "",
        engineMemory: formatBytesToCliSize(j.engineMemoryBytes),
        engineCpu: typeof j.engineCpuCores === "number" ? String(j.engineCpuCores) : "",
      };
      setEngineKind(typeof j.engineKind === "string" ? j.engineKind : "external");
      setWslManaged(Boolean(j.wslConfigManaged));
      setInitial(next);
      setValues(next);
      setLoadState("ready");
    } catch (err) {
      setLoadState("error");
      setLoadError(describeHostError(err).message || null);
    }
  }, [bridge, serverUrl]);

  useEffect(() => {
    void load();
  }, [load]);

  const keys = applicableKeys(usesLocalComputer, managedEngine);
  const dirty =
    values !== null && initial !== null && keys.some((k) => values[k].trim() !== initial[k]);
  const preset: PresetChoice = values
    ? matchPreset(values, usesLocalComputer, managedEngine)
    : "custom";

  const setField = (key: keyof ResourceValues, value: string) => {
    setFeedback(null);
    setValues((prev) => (prev ? { ...prev, [key]: value } : prev));
  };

  const choosePreset = (next: PresetChoice) => {
    setFeedback(null);
    if (next === "custom") {
      setCustomOpen(true);
      return;
    }
    setValues((prev) => {
      if (!prev) return prev;
      const merged = { ...prev };
      for (const k of keys) merged[k] = PRESETS[next][k];
      return merged;
    });
  };

  const invalidField = (k: keyof ResourceValues): boolean => {
    if (!values) return false;
    const v = values[k].trim();
    if (!v) return true;
    if (k === "workerConcurrency") {
      const n = Number(v);
      return !Number.isInteger(n) || n < 1 || n > 64;
    }
    if (k === "engineCpu") {
      const n = Number(v);
      return !Number.isInteger(n) || n < 1;
    }
    return false;
  };

  const handleSave = async () => {
    if (!bridge.localServerResourcesSet || !values || !initial) return;
    if (keys.some(invalidField)) {
      setError(t("resourcesInvalid"));
      setCustomOpen(true);
      return;
    }
    setSaving(true);
    setError(null);
    setFeedback(null);
    try {
      // Only send modified & applicable fields so the CLI never rejects `--computer-*` on non-docker
      // sandboxes or engine flags on Windows ManagedWsl when `--apply-wslconfig` is unchecked.
      const payload: {
        computerMemory?: string;
        desktopMemory?: string;
        computerCpu?: string;
        workerConcurrency?: number;
        engineMemory?: string;
        engineCpu?: number;
        applyWslconfig?: boolean;
        restartWsl?: boolean;
      } = {};
      const changed = (k: keyof ResourceValues) =>
        values[k].trim() !== "" && values[k].trim() !== initial[k];

      if (usesLocalComputer) {
        if (changed("computerMemory")) payload.computerMemory = values.computerMemory.trim();
        if (changed("desktopMemory")) payload.desktopMemory = values.desktopMemory.trim();
        if (changed("computerCpu")) payload.computerCpu = values.computerCpu.trim();
      }
      const parsedConc = Number(values.workerConcurrency);
      if (changed("workerConcurrency") && Number.isFinite(parsedConc)) {
        payload.workerConcurrency = parsedConc;
      }
      if (managedEngine && (changed("engineMemory") || changed("engineCpu"))) {
        if (!wslManaged || applyWslconfig) {
          if (changed("engineMemory")) payload.engineMemory = values.engineMemory.trim();
          const parsedEngineCpu = Number(values.engineCpu);
          if (changed("engineCpu") && Number.isFinite(parsedEngineCpu)) {
            payload.engineCpu = parsedEngineCpu;
          }
          if (wslManaged && applyWslconfig) {
            payload.applyWslconfig = true;
            if (restartWsl) payload.restartWsl = true;
          }
        }
      }
      if (Object.keys(payload).length === 0) {
        setSaving(false);
        return;
      }

      const outcome = await bridge.localServerResourcesSet(serverUrl, payload);
      if (outcome.ok) {
        const trimmed = Object.fromEntries(
          Object.entries(values).map(([k, v]) => [k, v.trim()]),
        ) as unknown as ResourceValues;
        setInitial(trimmed);
        setValues(trimmed);
        setFeedback(t("resourcesSaved"));
      } else {
        setError((outcome.stderr || outcome.stdout || "").trim() || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setSaving(false);
    }
  };

  const fieldInput = (
    key: keyof ResourceValues,
    label: string,
    opts: { numeric?: boolean; min?: number; max?: number; hint?: string } = {},
  ) => (
    <Input
      compact
      label={label}
      hint={opts.hint}
      type={opts.numeric ? "number" : "text"}
      min={opts.min}
      max={opts.max}
      value={values?.[key] ?? ""}
      onChange={(e) => setField(key, e.target.value)}
    />
  );

  return (
    <section data-testid="resources-section">
      <SectionLabel>{t("resourcesTitle")}</SectionLabel>
      <SettingsGroup>
        {loadState === "error" ? (
          <SettingsRow
            title={t("resourcesPresetLabel")}
            description={t("resourcesLoadError")}
            tip={loadError ?? undefined}
            control={
              <Button variant="secondary" size="xs" onClick={() => void load()}>
                {t("resourcesRetryBtn")}
              </Button>
            }
          />
        ) : (
          <>
            <SettingsRow
              title={t("resourcesPresetLabel")}
              tip={t("resourcesPresetTip")}
              description={loadState === "loading" ? t("settingsServerActivityLoading") : undefined}
              control={
                loadState === "ready" ? (
                  <SegmentedControl<PresetChoice>
                    ariaLabel={t("resourcesPresetLabel")}
                    size="xs"
                    value={preset}
                    onChange={choosePreset}
                    options={[
                      { value: "light", label: t("resourcesPresetLight") },
                      { value: "balanced", label: t("resourcesPresetBalanced") },
                      { value: "performance", label: t("resourcesPresetPerformance") },
                      { value: "custom", label: t("resourcesPresetCustom") },
                    ]}
                  />
                ) : (
                  // Loading: no option is shown as selected until the real values arrive.
                  <span
                    aria-hidden="true"
                    data-testid="resources-preset-skeleton"
                    className="block h-[26px] w-[208px] animate-pulse rounded-[8px] bg-[var(--bg-surface-hover)]"
                  />
                )
              }
            />
            {loadState === "ready" ? (
              <SettingsDisclosure
                title={t("resourcesCustomTitle")}
                open={customOpen}
                onOpenChange={setCustomOpen}
                testId="resources-custom"
              >
                <div className="grid grid-cols-1 gap-3 pl-[22px] sm:grid-cols-2">
                  {fieldInput("workerConcurrency", t("resourcesWorkerConcLabel"), {
                    numeric: true,
                    min: 1,
                    max: 64,
                    hint: t("resourcesWorkerConcTip"),
                  })}
                  {usesLocalComputer ? (
                    <>
                      {fieldInput("computerMemory", t("resourcesComputerMemLabel"), {
                        hint: t("resourcesSizeHint"),
                      })}
                      {fieldInput("desktopMemory", t("resourcesDesktopMemLabel"), {
                        hint: t("resourcesSizeHint"),
                      })}
                      {fieldInput("computerCpu", t("resourcesComputerCpuLabel"))}
                    </>
                  ) : null}
                  {managedEngine ? (
                    <>
                      {fieldInput("engineMemory", t("resourcesEngineMemLabel"), {
                        hint: t("resourcesSizeHint"),
                      })}
                      {fieldInput("engineCpu", t("resourcesEngineCpuLabel"), {
                        numeric: true,
                        min: 1,
                        max: 128,
                      })}
                    </>
                  ) : null}
                </div>
                {managedEngine && wslManaged ? (
                  <div className="mt-2 pl-[22px]">
                    <div className="flex min-h-[36px] items-center justify-between gap-2">
                      <span className="text-[12.5px] text-[var(--text-primary)]">
                        {t("resourcesApplyWslConfigLabel")}
                      </span>
                      <Switch
                        checked={applyWslconfig}
                        ariaLabel={t("resourcesApplyWslConfigLabel")}
                        onCheckedChange={setApplyWslconfig}
                      />
                    </div>
                    <div className="flex min-h-[36px] items-center justify-between gap-2">
                      <span className="text-[12.5px] text-[var(--text-secondary)]">
                        {t("resourcesRestartWslLabel")}
                      </span>
                      <Switch
                        checked={restartWsl}
                        ariaLabel={t("resourcesRestartWslLabel")}
                        onCheckedChange={setRestartWsl}
                      />
                    </div>
                  </div>
                ) : null}
              </SettingsDisclosure>
            ) : null}
            {dirty ? (
              <SettingsRow
                title={
                  <span className="font-normal text-[var(--text-secondary)]">
                    {t("resourcesDirtyHint")}
                  </span>
                }
                control={
                  <div className="flex items-center gap-1.5">
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={saving}
                      onClick={() => {
                        setValues(initial);
                        setError(null);
                      }}
                    >
                      {t("resourcesResetBtn")}
                    </Button>
                    <Button
                      variant="primary"
                      size="xs"
                      loading={saving}
                      onClick={() => void handleSave()}
                    >
                      {t("resourcesSaveBtn")}
                    </Button>
                  </div>
                }
              />
            ) : null}
          </>
        )}
        {error ? (
          <div className="pb-3">
            <Banner tone="danger">{error}</Banner>
          </div>
        ) : null}
        {feedback ? (
          <div role="status" className="pb-2.5 text-[12px] text-[var(--status-success-fg)]">
            {feedback}
          </div>
        ) : null}
      </SettingsGroup>
    </section>
  );
}
