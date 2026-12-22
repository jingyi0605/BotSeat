import { useEffect, useRef, useState, type FormEvent } from "react";
import { CheckCircle2, Cpu } from "lucide-react";
import { Banner, Button, Card, Input, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

export interface ResourcesSectionProps {
  serverUrl: string;
  locale: Locale;
  sandboxProvider?: string;
  bridge?: HostBridge;
}

const GIB = 1024 * 1024 * 1024;
const MIB = 1024 * 1024;

function formatBytesToCliSize(bytes: unknown, fallback: string): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return fallback;
  if (bytes % GIB === 0) return `${bytes / GIB}g`;
  return `${Math.max(512, Math.round(bytes / MIB))}m`;
}

interface InitialResourceValues {
  computerMemory: string;
  desktopMemory: string;
  computerCpu: string;
  workerConcurrency: string;
  engineMemory: string;
  engineCpu: string;
}

export function ResourcesSection({
  serverUrl,
  locale,
  sandboxProvider = "docker",
  bridge = hostBridge,
}: ResourcesSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const usesLocalComputer = sandboxProvider.toLowerCase() === "docker";

  const [computerMemory, setComputerMemory] = useState("4g");
  const [desktopMemory, setDesktopMemory] = useState("3g");
  const [computerCpu, setComputerCpu] = useState("2");
  const [workerConcurrency, setWorkerConcurrency] = useState("4");
  const [engineMemory, setEngineMemory] = useState("8g");
  const [engineCpu, setEngineCpu] = useState("4");
  const [engineKind, setEngineKind] = useState<string>("external");
  const [wslManaged, setWslManaged] = useState(false);
  const [applyWslconfig, setApplyWslconfig] = useState(false);
  const [restartWsl, setRestartWsl] = useState(false);
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const initialRef = useRef<InitialResourceValues>({
    computerMemory: "4g",
    desktopMemory: "3g",
    computerCpu: "2",
    workerConcurrency: "4",
    engineMemory: "8g",
    engineCpu: "4",
  });

  useEffect(() => {
    let active = true;
    void bridge
      .localServerResourcesGet?.(serverUrl)
      .then((res) => {
        if (!active || !res.ok || !res.json) return;
        const j = res.json;
        const nextCompMem = formatBytesToCliSize(j.computerMemoryBytes, "4g");
        const nextDeskMem = formatBytesToCliSize(j.desktopMemoryBytes, "3g");
        const nextCompCpu =
          typeof j.computerCpu === "number"
            ? String(j.computerCpu)
            : j.computerCpu === null
              ? "unlimited"
              : "2";
        const nextConc =
          typeof j.workerConcurrency === "number" ? String(j.workerConcurrency) : "4";
        const nextEngMem = formatBytesToCliSize(j.engineMemoryBytes, "8g");
        const nextEngCpu = typeof j.engineCpuCores === "number" ? String(j.engineCpuCores) : "4";

        setComputerMemory(nextCompMem);
        setDesktopMemory(nextDeskMem);
        setComputerCpu(nextCompCpu);
        setWorkerConcurrency(nextConc);
        setEngineMemory(nextEngMem);
        setEngineCpu(nextEngCpu);
        if (typeof j.engineKind === "string") setEngineKind(j.engineKind);
        setWslManaged(Boolean(j.wslConfigManaged));

        initialRef.current = {
          computerMemory: nextCompMem,
          desktopMemory: nextDeskMem,
          computerCpu: nextCompCpu,
          workerConcurrency: nextConc,
          engineMemory: nextEngMem,
          engineCpu: nextEngCpu,
        };
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [bridge, serverUrl]);

  const applyPreset = (preset: "light" | "balanced" | "performance") => {
    if (preset === "light") {
      if (usesLocalComputer) {
        setComputerMemory("2g");
        setDesktopMemory("1g");
        setComputerCpu("2");
      }
      setWorkerConcurrency("2");
      if (engineKind !== "external") {
        setEngineMemory("4g");
        setEngineCpu("2");
      }
    } else if (preset === "balanced") {
      if (usesLocalComputer) {
        setComputerMemory("4g");
        setDesktopMemory("3g");
        setComputerCpu("4");
      }
      setWorkerConcurrency("4");
      if (engineKind !== "external") {
        setEngineMemory("8g");
        setEngineCpu("4");
      }
    } else {
      if (usesLocalComputer) {
        setComputerMemory("8g");
        setDesktopMemory("6g");
        setComputerCpu("6");
      }
      setWorkerConcurrency("8");
      if (engineKind !== "external") {
        setEngineMemory("12g");
        setEngineCpu("6");
      }
    }
  };

  const handleSave = async (e: FormEvent) => {
    e.preventDefault();
    if (!bridge.localServerResourcesSet) return;
    setSaving(true);
    setError(null);
    setFeedback(null);
    try {
      const init = initialRef.current;
      // Only send modified & applicable fields so CLI never rejects `--computer-*` on `none`/cloud
      // sandboxes or engine flags on Windows ManagedWsl when `--apply-wslconfig` is unchecked (C2).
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

      if (usesLocalComputer) {
        if (computerMemory.trim() && computerMemory.trim() !== init.computerMemory) {
          payload.computerMemory = computerMemory.trim();
        }
        if (desktopMemory.trim() && desktopMemory.trim() !== init.desktopMemory) {
          payload.desktopMemory = desktopMemory.trim();
        }
        if (computerCpu.trim() && computerCpu.trim() !== init.computerCpu) {
          payload.computerCpu = computerCpu.trim();
        }
      }

      const parsedConc = Number(workerConcurrency);
      if (Number.isFinite(parsedConc) && workerConcurrency.trim() !== init.workerConcurrency) {
        payload.workerConcurrency = parsedConc;
      }

      const engineDirty =
        engineMemory.trim() !== init.engineMemory || engineCpu.trim() !== init.engineCpu;
      if (engineDirty && (!wslManaged || applyWslconfig)) {
        if (engineMemory.trim() && engineMemory.trim() !== init.engineMemory) {
          payload.engineMemory = engineMemory.trim();
        }
        const parsedEngineCpu = Number(engineCpu);
        if (Number.isFinite(parsedEngineCpu) && engineCpu.trim() !== init.engineCpu) {
          payload.engineCpu = parsedEngineCpu;
        }
        if (wslManaged && applyWslconfig) {
          payload.applyWslconfig = true;
          if (restartWsl) payload.restartWsl = true;
        }
      }

      // If user clicked Save without changing anything, send current workerConcurrency as a safe no-op
      if (Object.keys(payload).length === 0 && Number.isFinite(parsedConc)) {
        payload.workerConcurrency = parsedConc;
      }

      const outcome = await bridge.localServerResourcesSet(serverUrl, payload);
      if (outcome.ok) {
        initialRef.current = {
          computerMemory: computerMemory.trim(),
          desktopMemory: desktopMemory.trim(),
          computerCpu: computerCpu.trim(),
          workerConcurrency: workerConcurrency.trim(),
          engineMemory: engineMemory.trim(),
          engineCpu: engineCpu.trim(),
        };
        setFeedback(t("resourcesSaved"));
      } else {
        setError(outcome.stderr || outcome.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Card className="p-4 space-y-3" data-testid="resources-section">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Cpu className="w-4 h-4 text-[var(--text-secondary)]" strokeWidth={1.75} />
          <h3 className="text-h3 text-[var(--text-primary)]">{t("resourcesTitle")}</h3>
        </div>
        <div className="flex items-center gap-1.5">
          <Button type="button" variant="ghost" size="xs" onClick={() => applyPreset("light")}>
            {t("resourcesPresetLight")}
          </Button>
          <Button type="button" variant="ghost" size="xs" onClick={() => applyPreset("balanced")}>
            {t("resourcesPresetBalanced")}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            onClick={() => applyPreset("performance")}
          >
            {t("resourcesPresetPerformance")}
          </Button>
        </div>
      </div>

      {error && <Banner tone="danger">{error}</Banner>}
      {feedback && (
        <Banner tone="success" icon={<CheckCircle2 strokeWidth={1.75} />}>
          {feedback}
        </Banner>
      )}

      <form onSubmit={(e) => void handleSave(e)} className="grid grid-cols-1 sm:grid-cols-2 gap-3">
        {usesLocalComputer && (
          <>
            <Input
              label={t("resourcesComputerMemLabel")}
              value={computerMemory}
              onChange={(e) => setComputerMemory(e.target.value)}
            />
            <Input
              label={t("resourcesDesktopMemLabel")}
              value={desktopMemory}
              onChange={(e) => setDesktopMemory(e.target.value)}
            />
            <Input
              label={t("resourcesComputerCpuLabel")}
              value={computerCpu}
              onChange={(e) => setComputerCpu(e.target.value)}
            />
          </>
        )}
        <Input
          label={t("resourcesWorkerConcLabel")}
          type="number"
          min={1}
          max={64}
          value={workerConcurrency}
          onChange={(e) => setWorkerConcurrency(e.target.value)}
        />
        {engineKind !== "external" && (
          <>
            <Input
              label={t("resourcesEngineMemLabel")}
              value={engineMemory}
              onChange={(e) => setEngineMemory(e.target.value)}
            />
            <Input
              label={t("resourcesEngineCpuLabel")}
              type="number"
              min={1}
              max={128}
              value={engineCpu}
              onChange={(e) => setEngineCpu(e.target.value)}
            />
          </>
        )}

        {wslManaged && (
          <div className="sm:col-span-2 space-y-2 pt-1 border-t border-[var(--border-hairline)]">
            <div className="flex items-center justify-between gap-2">
              <span className="text-caption text-[var(--text-primary)]">
                {t("resourcesApplyWslConfigLabel")}
              </span>
              <Switch
                checked={applyWslconfig}
                ariaLabel={t("resourcesApplyWslConfigLabel")}
                onCheckedChange={setApplyWslconfig}
              />
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-caption text-[var(--text-secondary)]">
                {t("resourcesRestartWslLabel")}
              </span>
              <Switch
                checked={restartWsl}
                ariaLabel={t("resourcesRestartWslLabel")}
                onCheckedChange={setRestartWsl}
              />
            </div>
          </div>
        )}

        <div className="sm:col-span-2">
          <Button type="submit" variant="secondary" size="sm" loading={saving}>
            {t("resourcesSaveBtn")}
          </Button>
        </div>
      </form>
    </Card>
  );
}
