import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  Download,
  HardDrive,
  Mic,
  Play,
  RefreshCw,
  ShieldAlert,
  Square,
  X,
} from "lucide-react";
import { Badge, Button, Select, Switch } from "../../components/ui";
import { tVoice, tVoiceVars, type VoiceMessageKey } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import { assessMicrophoneCapability } from "../../lib/live-voice-audio";
import {
  readVoiceInputModePreference,
  subscribeVoiceInputModePreference,
  VOICE_DEFAULT_END_SILENCE_MS,
  VOICE_END_SILENCE_PRESETS,
  VOICE_MAX_END_SILENCE_MS,
  VOICE_MIN_END_SILENCE_MS,
  writeVoiceInputModePreference,
} from "../../lib/live-voice-transport";
import type { Locale } from "../../lib/theme";
import type {
  TranscriptionProviderKind,
  TranscriptionSettingsView,
  VoiceCheckResultView,
  VoiceCompatibleTtsFormat,
  VoiceDataLocation,
  VoiceInputMode,
  VoiceLocalModelAction,
  VoiceLocalModelsView,
  VoiceLocalModelView,
  VoiceModelRetention,
  VoiceProviderId,
  VoiceRealtimeMode,
  VoiceRouteKind,
  VoiceSettingsFullView,
  VoiceVadMode,
} from "../../lib/types";
import {
  DEEPGRAM_VOICES,
  GEMINI_VOICE_DEFAULTS,
  GEMINI_VOICES,
  MANAGED_KOKORO_VOICES,
  VALID_MANAGED_VOICE_IDS,
} from "../../lib/voice-catalog";
import {
  ProviderVoiceSelect,
  VolcengineVoiceSelect,
  VoiceKeyLink,
} from "../voice/VoicePickers";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

const DEFAULT_VOLCENGINE_BASE_URL = "https://openspeech.bytedance.com";
const DEFAULT_DEEPGRAM_BASE_URL = "https://api.deepgram.com";
const DEFAULT_MANAGED_STT_MODEL = "sensevoice-small-int8";
const DEFAULT_MANAGED_TTS_MODEL = "kokoro-multi-lang-v1_1";
const DEFAULT_MANAGED_TTS_VOICE = "zf_001";

const MANAGED_STT_MODEL_OPTIONS = [
  { id: "sensevoice-small-int8", label: "SenseVoice Small (INT8)" },
  { id: "whisper-large-v3-turbo-int8", label: "Whisper Large v3 Turbo (INT8)" },
] as const;

const MANAGED_TTS_MODEL_OPTIONS = [
  { id: "kokoro-multi-lang-v1_1", label: "Kokoro Multi-Lang v1.1" },
] as const;

type OnlineVoiceProvider = VoiceProviderId | "gemini";
type VoiceProviderChoice = OnlineVoiceProvider | "managed" | "custom";

const SPEECH_DEFAULTS: Record<
  OnlineVoiceProvider,
  { sttModel: string; ttsModel: string; voice: string; language: string }
> = {
  volcengine: {
    sttModel: "bigmodel",
    ttsModel: "",
    voice: "zh_female_vv_uranus_bigtts",
    language: "zh-CN",
  },
  gemini: GEMINI_VOICE_DEFAULTS,
  deepgram: {
    sttModel: "nova-3",
    ttsModel: "aura-2-thalia-en",
    voice: "aura-2-thalia-en",
    language: "en-US",
  },
};

export interface VoiceSettingsDraft {
  enabled: boolean;
  realtimeMode: VoiceRealtimeMode;
  defaultProvider: VoiceProviderId;
  volcengineApiKey: string;
  volcengineBaseUrl: string;
  volcengineSttUrl: string;
  volcengineTtsUrl: string;
  volcengineSttResourceId: string;
  volcengineTtsResourceId: string;
  geminiApiKey: string;
  deepgramApiKey: string;
  deepgramBaseUrl: string;
  sttModel: string;
  ttsModel: string;
  voice: string;
  language: string;
  narrationModel: string;
  transcribeNotes: boolean;
  localOnly: boolean;
  retention: VoiceModelRetention;
  sttKind: VoiceRouteKind;
  sttBaseUrl: string;
  sttStageModel: string;
  sttStageLanguage: string;
  sttCompatibleApiKey: string;
  ttsKind: VoiceRouteKind;
  ttsBaseUrl: string;
  ttsStageModel: string;
  ttsStageVoice: string;
  ttsStageLanguage: string;
  ttsStageFormat: VoiceCompatibleTtsFormat;
  ttsCompatibleApiKey: string;
  endSilenceMs: string;
  vad: VoiceVadMode;
  allowInterrupt: boolean;
  recoverNoise: boolean;
}

export interface VoiceKeyRemovalFlags {
  removeVolcengineKey: boolean;
  removeGeminiKey: boolean;
  removeDeepgramKey: boolean;
  removeSttCompatibleKey: boolean;
  removeTtsCompatibleKey: boolean;
}

function isProviderConfigured(view: VoiceSettingsFullView, provider: OnlineVoiceProvider): boolean {
  const block = view.providers?.[provider];
  return Boolean(block?.configured ?? block?.hasApiKey);
}

export function voiceProviderChoice(draft: VoiceSettingsDraft): VoiceProviderChoice {
  return draft.sttKind === draft.ttsKind && draft.sttKind !== "compatible"
    ? draft.sttKind
    : "custom";
}

export function selectVoiceProvider(
  draft: VoiceSettingsDraft,
  kind: VoiceRouteKind,
  stage: "stt" | "tts" | "both" = "both",
): VoiceSettingsDraft {
  if (draft.localOnly) return draft;
  const next = { ...draft };
  const defaults = kind === "compatible" || kind === "managed" ? undefined : SPEECH_DEFAULTS[kind];
  if (stage !== "tts" && kind !== draft.sttKind) {
    next.sttKind = kind;
    next.sttStageModel = kind === "managed" ? DEFAULT_MANAGED_STT_MODEL : (defaults?.sttModel ?? "");
    next.sttStageLanguage = kind === "managed" ? "zh" : (defaults?.language ?? "");
    next.sttCompatibleApiKey = "";
  }
  if (stage !== "stt" && kind !== draft.ttsKind) {
    next.ttsKind = kind;
    next.ttsStageModel = kind === "managed" ? DEFAULT_MANAGED_TTS_MODEL : (defaults?.ttsModel ?? "");
    next.ttsStageVoice = kind === "managed" ? DEFAULT_MANAGED_TTS_VOICE : (defaults?.voice ?? "");
    next.ttsStageLanguage = kind === "managed" ? "zh-CN" : (defaults?.language ?? "");
    next.ttsCompatibleApiKey = "";
  }
  return next;
}

export function draftFromVoiceSettingsView(view: VoiceSettingsFullView): VoiceSettingsDraft {
  const routing = view.routing;
  const interaction = view.interaction ?? {
    endSilenceMs: VOICE_DEFAULT_END_SILENCE_MS,
    vad: "energy" as const,
    allowInterrupt: true,
    recoverNoise: true,
  };
  const fallbackKind: VoiceProviderId =
    view.defaultProvider === "deepgram" ? "deepgram" : "volcengine";

  return {
    enabled: view.enabled,
    realtimeMode: view.realtimeMode ?? "auto",
    defaultProvider: fallbackKind,
    volcengineApiKey: "",
    volcengineBaseUrl: view.providers?.volcengine?.baseUrl || DEFAULT_VOLCENGINE_BASE_URL,
    volcengineSttUrl: view.providers?.volcengine?.sttUrl ?? "",
    volcengineTtsUrl: view.providers?.volcengine?.ttsUrl ?? "",
    volcengineSttResourceId:
      view.providers?.volcengine?.sttResourceId ?? view.providers?.volcengine?.resourceId ?? "",
    volcengineTtsResourceId: view.providers?.volcengine?.ttsResourceId ?? "",
    geminiApiKey: "",
    deepgramApiKey: "",
    deepgramBaseUrl: view.providers?.deepgram?.baseUrl || DEFAULT_DEEPGRAM_BASE_URL,
    sttModel: view.sttModel ?? "",
    ttsModel: view.ttsModel ?? "",
    voice: view.voice ?? "",
    language: view.language ?? "",
    narrationModel: view.narrationModel ?? "",
    transcribeNotes: routing?.transcribeNotes ?? false,
    localOnly: routing?.localOnly ?? false,
    retention: routing?.retention ?? "balanced",
    sttKind: routing?.stt.kind ?? fallbackKind,
    sttBaseUrl: routing?.stt.baseUrl ?? "",
    sttStageModel: routing?.stt.model ?? view.sttModel ?? "",
    sttStageLanguage: routing?.stt.language ?? view.language ?? "",
    sttCompatibleApiKey: "",
    ttsKind: routing?.tts.kind ?? fallbackKind,
    ttsBaseUrl: routing?.tts.baseUrl ?? "",
    ttsStageModel: routing?.tts.model ?? view.ttsModel ?? "",
    ttsStageVoice: routing?.tts.voice ?? view.voice ?? "",
    ttsStageLanguage: routing?.tts.language ?? view.language ?? "",
    ttsStageFormat: routing?.tts.format ?? "pcm",
    ttsCompatibleApiKey: "",
    endSilenceMs: String(interaction.endSilenceMs),
    vad: interaction.vad,
    allowInterrupt: interaction.allowInterrupt,
    recoverNoise: interaction.recoverNoise,
  };
}

export function buildVoiceSettingsPayload(
  saved: VoiceSettingsFullView,
  draft: VoiceSettingsDraft,
  removals: VoiceKeyRemovalFlags,
): Record<string, unknown> {
  const defaultProvider: VoiceProviderId =
    draft.sttKind === "deepgram" || draft.ttsKind === "deepgram"
      ? "deepgram"
      : draft.sttKind === "volcengine" || draft.ttsKind === "volcengine"
        ? "volcengine"
        : saved.defaultProvider === "deepgram"
          ? "deepgram"
          : "volcengine";

  const switchCloud =
    defaultProvider !== saved.defaultProvider &&
    draft.sttKind === defaultProvider &&
    draft.ttsKind === defaultProvider;

  const parsedEndSilence = Number(draft.endSilenceMs.trim());
  const sttKind: VoiceRouteKind = draft.localOnly ? "managed" : draft.sttKind;
  const ttsKind: VoiceRouteKind = draft.localOnly ? "managed" : draft.ttsKind;

  const sttRoute: Record<string, unknown> =
    sttKind === "compatible"
      ? {
          kind: "compatible",
          baseUrl: draft.sttBaseUrl.trim(),
          model: draft.sttStageModel.trim(),
          language: draft.sttStageLanguage.trim(),
          ...(removals.removeSttCompatibleKey
            ? { apiKey: null }
            : draft.sttCompatibleApiKey.trim()
              ? { apiKey: draft.sttCompatibleApiKey.trim() }
              : {}),
        }
      : sttKind === "managed"
        ? {
            kind: "managed",
            model: draft.sttStageModel.trim() || DEFAULT_MANAGED_STT_MODEL,
            language: draft.sttStageLanguage.trim() || "zh",
          }
        : {
            kind: sttKind,
            model: draft.sttStageModel.trim(),
            language: draft.sttStageLanguage.trim(),
          };

  const ttsRoute: Record<string, unknown> =
    ttsKind === "compatible"
      ? {
          kind: "compatible",
          baseUrl: draft.ttsBaseUrl.trim(),
          model: draft.ttsStageModel.trim(),
          voice: draft.ttsStageVoice.trim(),
          language: draft.ttsStageLanguage.trim(),
          format: draft.ttsStageFormat,
          ...(removals.removeTtsCompatibleKey
            ? { apiKey: null }
            : draft.ttsCompatibleApiKey.trim()
              ? { apiKey: draft.ttsCompatibleApiKey.trim() }
              : {}),
        }
      : ttsKind === "managed"
        ? {
            kind: "managed",
            model: draft.ttsStageModel.trim() || DEFAULT_MANAGED_TTS_MODEL,
            voice: draft.ttsStageVoice.trim() || DEFAULT_MANAGED_TTS_VOICE,
            language: draft.ttsStageLanguage.trim() || "zh-CN",
          }
        : {
            kind: ttsKind,
            model: draft.ttsStageModel.trim(),
            voice: draft.ttsStageVoice.trim(),
            language: draft.ttsStageLanguage.trim(),
          };

  const includeTranscribeNotes =
    Boolean(saved.capabilities?.voiceTranscription) &&
    (draft.transcribeNotes || saved.routing?.transcribeNotes !== undefined);

  return {
    enabled: draft.enabled,
    realtimeMode: draft.localOnly && draft.realtimeMode === "live" ? "auto" : draft.realtimeMode,
    defaultProvider,
    volcengineBaseUrl: draft.volcengineBaseUrl.trim() || DEFAULT_VOLCENGINE_BASE_URL,
    volcengineSttUrl: draft.volcengineSttUrl.trim(),
    volcengineTtsUrl: draft.volcengineTtsUrl.trim(),
    volcengineSttResourceId: draft.volcengineSttResourceId.trim(),
    volcengineTtsResourceId: draft.volcengineTtsResourceId.trim(),
    deepgramBaseUrl: draft.deepgramBaseUrl.trim() || DEFAULT_DEEPGRAM_BASE_URL,
    sttModel: switchCloud ? draft.sttStageModel.trim() : saved.sttModel,
    ttsModel: switchCloud ? draft.ttsStageModel.trim() : saved.ttsModel,
    voice: switchCloud ? draft.ttsStageVoice.trim() : saved.voice,
    language: switchCloud ? draft.sttStageLanguage.trim() : saved.language,
    narrationModel: draft.narrationModel.trim(),
    ...(removals.removeVolcengineKey
      ? { volcengineApiKey: null }
      : draft.volcengineApiKey.trim()
        ? { volcengineApiKey: draft.volcengineApiKey.trim() }
        : {}),
    ...(removals.removeGeminiKey
      ? { geminiApiKey: null }
      : draft.geminiApiKey.trim()
        ? { geminiApiKey: draft.geminiApiKey.trim() }
        : {}),
    ...(removals.removeDeepgramKey
      ? { deepgramApiKey: null }
      : draft.deepgramApiKey.trim()
        ? { deepgramApiKey: draft.deepgramApiKey.trim() }
        : {}),
    interaction: {
      endSilenceMs: Number.isFinite(parsedEndSilence)
        ? Math.round(parsedEndSilence)
        : VOICE_DEFAULT_END_SILENCE_MS,
      vad: draft.vad,
      allowInterrupt: draft.allowInterrupt,
      recoverNoise: draft.recoverNoise,
    },
    routing: {
      ...(includeTranscribeNotes ? { transcribeNotes: draft.transcribeNotes } : {}),
      localOnly: draft.localOnly,
      retention: draft.retention,
      stt: sttRoute,
      tts: ttsRoute,
    },
  };
}

function formatBytes(bytes?: number): string {
  if (!bytes || !Number.isFinite(bytes) || bytes <= 0) return "0 MB";
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`;
}

export interface VoiceSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
}

export function VoiceSection({ api, locale, isEnterprise }: VoiceSectionProps) {
  const tv = useCallback((key: VoiceMessageKey) => tVoice(locale, key), [locale]);
  const tvv = useCallback(
    (key: VoiceMessageKey, vars: Record<string, string | number>) => tVoiceVars(locale, key, vars),
    [locale],
  );

  const [saved, setSaved] = useState<VoiceSettingsFullView | null>(null);
  const [draft, setDraft] = useState<VoiceSettingsDraft | null>(null);
  const [editingCustom, setEditingCustom] = useState(false);
  const [removeVolcengineKey, setRemoveVolcengineKey] = useState(false);
  const [removeGeminiKey, setRemoveGeminiKey] = useState(false);
  const [removeDeepgramKey, setRemoveDeepgramKey] = useState(false);
  const [removeSttCompatibleKey, setRemoveSttCompatibleKey] = useState(false);
  const [removeTtsCompatibleKey, setRemoveTtsCompatibleKey] = useState(false);
  const [busy, setBusy] = useState<"load" | "save" | null>("load");
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  // Legacy independent transcription (only rendered when already enabled & not unified)
  const [legacyTr, setLegacyTr] = useState<TranscriptionSettingsView | null>(null);
  const [legacyTrExpanded, setLegacyTrExpanded] = useState(false);
  const [legacyTrApiKey, setLegacyTrApiKey] = useState("");
  const [legacyTrClearKey, setLegacyTrClearKey] = useState(false);
  const [legacyTrBusy, setLegacyTrBusy] = useState<"save" | "check" | null>(null);
  const [legacyTrMsg, setLegacyTrMsg] = useState<{ ok: boolean; text: string } | null>(null);

  // Stage connectivity checks & TTS preview audio
  const [sttCheck, setSttCheck] = useState<VoiceCheckResultView | null>(null);
  const [ttsCheck, setTtsCheck] = useState<VoiceCheckResultView | null>(null);
  const [checkingStage, setCheckingStage] = useState<"stt" | "tts" | "both" | "preview" | null>(null);
  const [previewPlaying, setPreviewPlaying] = useState(false);
  const [previewError, setPreviewError] = useState("");
  const previewAudioRef = useRef<HTMLAudioElement | null>(null);
  const previewUrlRef = useRef<string | null>(null);

  // Managed local models
  const [modelsView, setModelsView] = useState<VoiceLocalModelsView | null>(null);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelActionBusy, setModelActionBusy] = useState<string | null>(null);
  const [modelActionError, setModelActionError] = useState("");

  // Device-local input mode preference & microphone diagnostics
  const [inputModePref, setInputModePref] = useState<VoiceInputMode>(() =>
    readVoiceInputModePreference(),
  );
  const [micPermission, setMicPermission] = useState<"granted" | "denied" | "prompt" | "unknown">(
    "unknown",
  );
  const micCapability = useMemo(() => assessMicrophoneCapability(), []);

  const stopPreview = useCallback(() => {
    if (previewAudioRef.current) {
      previewAudioRef.current.pause();
      previewAudioRef.current.src = "";
      previewAudioRef.current = null;
    }
    if (previewUrlRef.current) {
      URL.revokeObjectURL(previewUrlRef.current);
      previewUrlRef.current = null;
    }
    setPreviewPlaying(false);
  }, []);

  useEffect(() => () => stopPreview(), [stopPreview]);

  useEffect(() => {
    return subscribeVoiceInputModePreference(() => {
      setInputModePref(readVoiceInputModePreference());
    });
  }, []);

  useEffect(() => {
    if (!micCapability.canCapture) return;
    let active = true;
    const permissions = typeof navigator !== "undefined" ? navigator.permissions : undefined;
    if (!permissions?.query) return;
    permissions
      .query({ name: "microphone" as PermissionName })
      .then((status) => {
        if (!active) return;
        const sync = () => {
          if (!active) return;
          if (status.state === "granted" || status.state === "denied" || status.state === "prompt") {
            setMicPermission(status.state);
          }
        };
        sync();
        status.onchange = sync;
      })
      .catch(() => {
        /* WebKit / some WebViews reject microphone permission queries. */
      });
    return () => {
      active = false;
    };
  }, [micCapability.canCapture]);

  const loadModels = useCallback(
    async (silent = false) => {
      if (!api?.listVoiceLocalModels) return;
      if (!silent) setModelsLoading(true);
      try {
        const next = await api.listVoiceLocalModels();
        setModelsView(next);
        setModelActionError("");
      } catch (err) {
        if (!silent) {
          setModelActionError(err instanceof Error ? err.message : tv("secLoadModelsFailed"));
        }
      } finally {
        if (!silent) setModelsLoading(false);
      }
    },
    [api, tv],
  );

  const load = useCallback(async () => {
    if (!api?.getVoiceSettings) {
      setBusy(null);
      return;
    }
    setBusy("load");
    setFeedback(null);
    try {
      const [voiceRes, trRes] = await Promise.all([
        api.getVoiceSettings(),
        !isEnterprise
          ? (api.getTranscriptionSettings?.().catch(() => null) ?? Promise.resolve(null))
          : Promise.resolve(null),
      ]);
      setEditingCustom(false);
      setSaved(voiceRes);
      setDraft(draftFromVoiceSettingsView(voiceRes));
      setLegacyTr(trRes);
      setSttCheck(null);
      setTtsCheck(null);
      setPreviewError("");
    } catch (err) {
      setFeedback({
        ok: false,
        text: err instanceof Error ? err.message : tv("secLoadFailed"),
      });
    } finally {
      setBusy(null);
    }
  }, [api, isEnterprise, tv]);

  useEffect(() => {
    void load();
  }, [load]);

  const effectiveEnterprise = isEnterprise || saved?.workspaceScope === "enterprise";
  const showLocalModelsSection =
    !effectiveEnterprise &&
    Boolean(saved?.capabilities?.managedModels) &&
    Boolean(draft && (draft.sttKind === "managed" || draft.ttsKind === "managed"));

  const localTasks = useMemo<Array<"stt" | "tts" | "vad">>(() => {
    if (!showLocalModelsSection || !draft) return [];
    const tasks: Array<"stt" | "tts" | "vad"> = [];
    if (draft.sttKind === "managed") tasks.push("stt");
    if (draft.ttsKind === "managed") tasks.push("tts");
    if (tasks.length > 0 && draft.vad === "silero") tasks.push("vad");
    return tasks;
  }, [draft, showLocalModelsSection]);

  useEffect(() => {
    if (showLocalModelsSection) void loadModels();
  }, [showLocalModelsSection, loadModels]);

  const visibleModels = useMemo(() => {
    if (!modelsView) return [];
    return modelsView.models.filter((m) => {
      const task = m.task ?? m.stage;
      return task ? localTasks.includes(task) : true;
    });
  }, [localTasks, modelsView]);

  const hasActiveModelTransition = visibleModels.some(
    (m) =>
      m.diskStatus === "downloading" ||
      m.diskStatus === "verifying" ||
      m.memoryStatus === "loading",
  );

  useEffect(() => {
    if (!showLocalModelsSection || !hasActiveModelTransition) return undefined;
    const timer = window.setInterval(() => void loadModels(true), 2000);
    return () => window.clearInterval(timer);
  }, [showLocalModelsSection, hasActiveModelTransition, loadModels]);

  const renderDeviceInputModeRow = () => (
    <SettingsRow
      title={tv("secDeviceInputMode")}
      control={
        <Select
          aria-label={tv("secDeviceInputMode")}
          className="w-[170px]"
          align="end"
          value={inputModePref}
          onValueChange={(val) => {
            const next = val as VoiceInputMode;
            setInputModePref(next);
            writeVoiceInputModePreference(next);
          }}
          options={[
            { value: "open", label: tv("lvModeOpen") },
            { value: "hold", label: tv("lvModeHold") },
          ]}
        />
      }
    />
  );

  const renderMicrophoneDiagnostics = () => (
    <SettingsRow
      title={tv("secMicEnv")}
      description={
        micCapability.status === "insecure_context"
          ? tv("secMicHttpsDesc")
          : micCapability.status === "unsupported"
            ? tv("secMicUnsupportedDesc")
            : micPermission === "denied"
              ? tv("secMicDeniedDesc")
              : undefined
      }
      control={
        <Badge
          size="sm"
          tone={!micCapability.canCapture || micPermission === "denied" ? "warning" : "success"}
          icon={<Mic className="size-3" strokeWidth={1.75} />}
        >
          {micCapability.status === "insecure_context"
            ? tv("secMicHttpsBadge")
            : micCapability.status === "unsupported"
              ? tv("secMicUnavailableBadge")
              : micPermission === "denied"
                ? tv("secMicDeniedBadge")
                : micPermission === "granted"
                  ? tv("secMicReadyBadge")
                  : tv("secMicSupportedBadge")}
        </Badge>
      }
    />
  );

  if (!draft || !saved) {
    return (
      <div data-testid="settings-voice-notes-panel">
        <SettingsGroup>
          <div className="flex min-h-[72px] items-center justify-between gap-2 px-4 py-3 text-[13px] text-[var(--text-secondary)]">
            <span>
              {busy === "load"
                ? tv("secLoading")
                : (feedback?.text ?? tv("secLoadUnavailable"))}
            </span>
            {busy !== "load" ? (
              <Button size="xs" variant="secondary" onClick={() => void load()}>
                {tv("composerRetry")}
              </Button>
            ) : null}
          </div>
        </SettingsGroup>
      </div>
    );
  }

  // Enterprise space: strictly hide all provider/model/key/voice/preview/local-model/narration controls
  if (effectiveEnterprise) {
    return (
      <div data-testid="settings-voice-notes-panel">
        <SettingsIntro>{tv("secEnterpriseIntro")}</SettingsIntro>
        <SettingsGroup>
          <SettingsRow
            title={tv("secEnterprisePolicy")}
            control={
              <Badge size="sm" tone={saved.enabled ? "success" : "neutral"}>
                {saved.enabled ? tv("secEnabled") : tv("secDisabled")}
              </Badge>
            }
          />
          {renderDeviceInputModeRow()}
          {saved.interaction ? (
            <SettingsRow
              title={tv("secPauseAndVad")}
              description={tvv("secPauseAndVadDesc", {
                ms: saved.interaction.endSilenceMs,
                vad: saved.interaction.vad === "silero" ? tv("secVadSilero") : tv("secVadEnergy"),
              })}
            />
          ) : null}
          {renderMicrophoneDiagnostics()}
        </SettingsGroup>
      </div>
    );
  }

  const initialDraft = draftFromVoiceSettingsView(saved);

  const updateDraft = (next: VoiceSettingsDraft) => {
    setDraft(next);
    setFeedback(null);
    setSttCheck(null);
    setTtsCheck(null);
    setPreviewError("");
    stopPreview();
  };

  const set = <K extends keyof VoiceSettingsDraft>(key: K, value: VoiceSettingsDraft[K]) =>
    updateDraft({ ...draft, [key]: value });

  const chooseProvider = (kind: VoiceRouteKind, stage: "stt" | "tts" | "both") => {
    const next = selectVoiceProvider(draft, kind, stage);
    if (next.sttKind !== draft.sttKind) setRemoveSttCompatibleKey(false);
    if (next.ttsKind !== draft.ttsKind) setRemoveTtsCompatibleKey(false);
    setEditingCustom(stage !== "both");
    updateDraft(next);
  };

  const parsedEndSilence = Number(draft.endSilenceMs.trim());
  const endSilenceInvalid =
    !Number.isInteger(parsedEndSilence) ||
    parsedEndSilence < VOICE_MIN_END_SILENCE_MS ||
    parsedEndSilence > VOICE_MAX_END_SILENCE_MS;

  const changed =
    draft.enabled !== initialDraft.enabled ||
    draft.realtimeMode !== initialDraft.realtimeMode ||
    draft.volcengineBaseUrl !== initialDraft.volcengineBaseUrl ||
    draft.volcengineSttUrl !== initialDraft.volcengineSttUrl ||
    draft.volcengineTtsUrl !== initialDraft.volcengineTtsUrl ||
    draft.volcengineSttResourceId !== initialDraft.volcengineSttResourceId ||
    draft.volcengineTtsResourceId !== initialDraft.volcengineTtsResourceId ||
    draft.deepgramBaseUrl !== initialDraft.deepgramBaseUrl ||
    draft.narrationModel !== initialDraft.narrationModel ||
    draft.transcribeNotes !== initialDraft.transcribeNotes ||
    draft.localOnly !== initialDraft.localOnly ||
    draft.retention !== initialDraft.retention ||
    draft.sttKind !== initialDraft.sttKind ||
    draft.sttBaseUrl !== initialDraft.sttBaseUrl ||
    draft.sttStageModel !== initialDraft.sttStageModel ||
    draft.sttStageLanguage !== initialDraft.sttStageLanguage ||
    draft.ttsKind !== initialDraft.ttsKind ||
    draft.ttsBaseUrl !== initialDraft.ttsBaseUrl ||
    draft.ttsStageModel !== initialDraft.ttsStageModel ||
    draft.ttsStageVoice !== initialDraft.ttsStageVoice ||
    draft.ttsStageLanguage !== initialDraft.ttsStageLanguage ||
    draft.ttsStageFormat !== initialDraft.ttsStageFormat ||
    draft.endSilenceMs !== initialDraft.endSilenceMs ||
    draft.vad !== initialDraft.vad ||
    draft.allowInterrupt !== initialDraft.allowInterrupt ||
    draft.recoverNoise !== initialDraft.recoverNoise ||
    Boolean(draft.volcengineApiKey.trim()) ||
    Boolean(draft.geminiApiKey.trim()) ||
    Boolean(draft.deepgramApiKey.trim()) ||
    Boolean(draft.sttCompatibleApiKey.trim()) ||
    Boolean(draft.ttsCompatibleApiKey.trim()) ||
    removeVolcengineKey ||
    removeGeminiKey ||
    removeDeepgramKey ||
    removeSttCompatibleKey ||
    removeTtsCompatibleKey;

  const routeKindLabel = (kind: VoiceRouteKind): string => {
    switch (kind) {
      case "volcengine":
        return "Volcengine";
      case "gemini":
        return "Gemini Live Voice";
      case "deepgram":
        return "Deepgram";
      case "compatible":
        return tv("secRouteCompatible");
      case "managed":
        return tv("secRouteManaged");
    }
  };

  const dataLocationLabel = (location: VoiceDataLocation): string => {
    switch (location) {
      case "local_managed":
        return tv("secLocLocalManaged");
      case "custom_compatible":
        return tv("secLocCustomCompatible");
      case "cloud":
        return tv("secLocCloud");
    }
  };

  const provider = editingCustom ? "custom" : voiceProviderChoice(draft);
  const online = provider !== "custom" && provider !== "managed";
  const onlineCheck = draft.transcribeNotes && !draft.enabled ? "stt" : "both";
  const checkTarget = online ? onlineCheck : "tts";
  const unified = Boolean(saved.capabilities?.voiceTranscription);
  const effectiveStt = saved.effectiveRoute?.stt;
  const effectiveTts = saved.effectiveRoute?.tts;
  const pairedCloud =
    effectiveStt?.dataLocation === "cloud" && effectiveStt.kind === effectiveTts?.kind;
  const savedSttCompatConfigured = Boolean(
    saved.routing?.stt.apiKeyConfigured ??
      saved.routing?.stt.hasApiKey ??
      saved.providers?.compatible?.stt?.configured,
  );
  const savedTtsCompatConfigured = Boolean(
    saved.routing?.tts.apiKeyConfigured ??
      saved.routing?.tts.hasApiKey ??
      saved.providers?.compatible?.tts?.configured,
  );
  const savedSttCompatSuffix =
    saved.routing?.stt.apiKeySuffix ?? saved.providers?.compatible?.stt?.apiKeySuffix ?? "";
  const savedTtsCompatSuffix =
    saved.routing?.tts.apiKeySuffix ?? saved.providers?.compatible?.tts?.apiKeySuffix ?? "";

  const managedTtsModelFromCatalog = modelsView?.models.find(
    (m) => (m.task ?? m.stage) === "tts" && m.id === (draft.ttsStageModel || DEFAULT_MANAGED_TTS_MODEL),
  );
  const managedVoices =
    managedTtsModelFromCatalog?.voices?.filter((v) => VALID_MANAGED_VOICE_IDS.has(v.id))?.length
      ? managedTtsModelFromCatalog.voices.filter((v) => VALID_MANAGED_VOICE_IDS.has(v.id))
      : MANAGED_KOKORO_VOICES;

  const save = async () => {
    if (!api?.putVoiceSettings || endSilenceInvalid) return;
    setBusy("save");
    setFeedback(null);
    try {
      const payload = buildVoiceSettingsPayload(saved, draft, {
        removeVolcengineKey,
        removeGeminiKey,
        removeDeepgramKey,
        removeSttCompatibleKey,
        removeTtsCompatibleKey,
      });
      const updated = await api.putVoiceSettings(payload);
      setSaved(updated);
      setDraft(draftFromVoiceSettingsView(updated));
      setRemoveVolcengineKey(false);
      setRemoveGeminiKey(false);
      setRemoveDeepgramKey(false);
      setRemoveSttCompatibleKey(false);
      setRemoveTtsCompatibleKey(false);
      setSttCheck(null);
      setTtsCheck(null);
      setPreviewError("");
      setFeedback({ ok: true, text: tv("secSaved") });
    } catch (err) {
      setFeedback({
        ok: false,
        text: err instanceof Error ? err.message : tv("secSaveFailed"),
      });
    } finally {
      setBusy(null);
    }
  };

  const checkStage = async (stage: "stt" | "tts"): Promise<VoiceCheckResultView> => {
    if (!api?.checkVoiceStage) {
      return { stage, ok: false, latencyMs: 0, message: tv("secCheckUnavailable") };
    }
    try {
      return await api.checkVoiceStage(stage);
    } catch (err) {
      return {
        stage,
        ok: false,
        latencyMs: 0,
        code: "request_failed",
        message: err instanceof Error ? err.message : tv("secCheckFailed"),
      };
    }
  };

  const runStageCheck = async (stage: "stt" | "tts" | "both") => {
    setCheckingStage(stage);
    if (stage !== "tts") setSttCheck(null);
    if (stage !== "stt") {
      setTtsCheck(null);
      setPreviewError("");
    }
    try {
      const [stt, tts] = await Promise.all([
        stage !== "tts" ? checkStage("stt") : null,
        stage !== "stt" ? checkStage("tts") : null,
      ]);
      if (stt) setSttCheck(stt);
      if (tts) setTtsCheck(tts);
    } finally {
      setCheckingStage(null);
    }
  };

  const runTtsPreview = async () => {
    if (previewPlaying) {
      stopPreview();
      return;
    }
    if (!api?.previewVoiceTts) return;
    setCheckingStage("preview");
    setPreviewError("");
    try {
      const blob = await api.previewVoiceTts();
      stopPreview();
      const url = URL.createObjectURL(blob);
      previewUrlRef.current = url;
      const audio = new Audio(url);
      previewAudioRef.current = audio;
      audio.onended = () => stopPreview();
      audio.onerror = () => {
        stopPreview();
        setPreviewError(tv("secPreviewPlayFailed"));
      };
      setPreviewPlaying(true);
      await audio.play();
    } catch (err) {
      stopPreview();
      setPreviewError(err instanceof Error ? err.message : tv("secPreviewFailed"));
    } finally {
      setCheckingStage(null);
    }
  };

  const triggerModelAction = async (modelId: string, action: VoiceLocalModelAction) => {
    if (!api?.runVoiceLocalModelAction) return;
    setModelActionBusy(`${modelId}:${action}`);
    setModelActionError("");
    try {
      await api.runVoiceLocalModelAction({ modelId, action });
      await loadModels(true);
    } catch (err) {
      setModelActionError(err instanceof Error ? err.message : tv("secModelUpdateFailed"));
    } finally {
      setModelActionBusy(null);
    }
  };

  const handleSaveLegacyTr = async () => {
    if (!api?.putTranscriptionSettings || !legacyTr) return;
    setLegacyTrBusy("save");
    setLegacyTrMsg(null);
    try {
      const res = await api.putTranscriptionSettings({
        enabled: legacyTr.enabled,
        provider: legacyTr.provider,
        baseUrl: legacyTr.baseUrl,
        model: legacyTr.model,
        language: legacyTr.language,
        apiKey: legacyTrApiKey.trim() || undefined,
        clearApiKey: legacyTrClearKey,
      });
      setLegacyTr(res);
      setLegacyTrApiKey("");
      setLegacyTrClearKey(false);
      setLegacyTrMsg({ ok: true, text: tv("secTrSaved") });
    } catch (err) {
      setLegacyTrMsg({
        ok: false,
        text: err instanceof Error ? err.message : tv("secTrSaveFailed"),
      });
    } finally {
      setLegacyTrBusy(null);
    }
  };

  const keyField = (target: OnlineVoiceProvider) => {
    const label = routeKindLabel(target);
    const savedKey = isProviderConfigured(saved, target);
    const suffix = saved.providers?.[target]?.apiKeySuffix ?? "";
    const field = `${target}ApiKey` as const;
    const [remove, setRemove] = (
      {
        volcengine: [removeVolcengineKey, setRemoveVolcengineKey],
        deepgram: [removeDeepgramKey, setRemoveDeepgramKey],
        gemini: [removeGeminiKey, setRemoveGeminiKey],
      } as const
    )[target];

    return (
      <SettingsRow
        title={tvv("secProviderApiKey", { label })}
        description={
          <div className="space-y-0.5">
            <VoiceKeyLink provider={target} locale={locale} />
            {remove ? (
              <div className="text-[11.5px] text-[var(--status-danger-fg)]">
                {tv("secKeyDeleteNote")}
              </div>
            ) : null}
          </div>
        }
        control={
          <div className="flex items-center gap-2">
            <input
              type="password"
              autoComplete="new-password"
              aria-label={tvv("secProviderApiKey", { label })}
              value={draft[field]}
              placeholder={savedKey ? `••••${suffix}` : tv("secApiKeyPlaceholder")}
              onChange={(event) => {
                set(field, event.target.value);
                if (event.target.value.trim()) setRemove(false);
              }}
              className="bs-settings-input w-[210px]"
            />
            {savedKey ? (
              <Button
                size="xs"
                variant="secondary"
                onClick={() => setRemove(!remove)}
              >
                {remove ? tv("secUndoDelete") : tv("secDeleteKey")}
              </Button>
            ) : null}
          </div>
        }
      />
    );
  };

  const renderCheckBadge = (result: VoiceCheckResultView | null) => {
    if (changed) {
      return (
        <span className="text-[11.5px] text-[var(--text-tertiary)]">
          {tv("secSaveBeforeTest")}
        </span>
      );
    }
    if (!result) {
      return (
        <span className="text-[11.5px] text-[var(--text-tertiary)]">
          {tv("secNotTested")}
        </span>
      );
    }
    if (result.ok) {
      return (
        <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--status-success-fg)]">
          <CheckCircle2 className="size-3.5" strokeWidth={1.75} />
          {tvv("secConnectedMs", { ms: result.latencyMs })}
        </span>
      );
    }
    return (
      <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--status-danger-fg)]">
        <AlertTriangle className="size-3.5" strokeWidth={1.75} />
        {result.message || result.code}
      </span>
    );
  };

  const renderOnlineCheck = () => {
    if (onlineCheck === "stt") return renderCheckBadge(sttCheck);
    if (!sttCheck || !ttsCheck) return renderCheckBadge(null);
    if (!sttCheck.ok) return renderCheckBadge(sttCheck);
    if (!ttsCheck.ok) return renderCheckBadge(ttsCheck);
    return renderCheckBadge(sttCheck.latencyMs > ttsCheck.latencyMs ? sttCheck : ttsCheck);
  };

  const routeKinds: VoiceRouteKind[] = ["volcengine", "deepgram", "gemini", "compatible"];
  if (saved.capabilities?.managedModels) routeKinds.push("managed");

  const transcriptionSwitch = unified ? (
    <SettingsRow
      title={tv("secEnableTranscription")}
      description={tvv("secTranscriptionDesc", { provider: routeKindLabel(draft.sttKind) })}
      control={
        <Switch
          ariaLabel={tv("secEnableTranscription")}
          checked={draft.transcribeNotes}
          onCheckedChange={(value) => set("transcribeNotes", value)}
        />
      }
    />
  ) : null;

  const diskStatusLabel = (status: VoiceLocalModelView["diskStatus"]): string => {
    switch (status) {
      case "not_installed":
        return tv("secDiskNotInstalled");
      case "downloading":
        return tv("secDiskDownloading");
      case "verifying":
        return tv("secDiskVerifying");
      case "installed":
        return tv("secDiskInstalled");
      case "failed":
        return tv("secDiskFailed");
    }
  };

  const memoryStatusLabel = (status?: VoiceLocalModelView["memoryStatus"]): string => {
    switch (status) {
      case "loading":
        return tv("secMemLoading");
      case "ready":
        return tv("secMemReady");
      case "failed":
        return tv("secMemFailed");
      default:
        return tv("secMemUnloaded");
    }
  };

  const showLegacyIndependentCard =
    Boolean(legacyTr?.enabled) && saved.routing?.transcribeNotes === undefined;

  return (
    <div data-testid="settings-voice-notes-panel">
      {/* Only show independent transcription banner if user already enabled legacy transcription */}
      {showLegacyIndependentCard && legacyTr ? (
        <SettingsGroup className="mb-4">
          <SettingsRow
            title={tv("secLegacyTrTitle")}
            description={tv("secLegacyTrDesc")}
            control={
              <div className="flex items-center gap-2">
                <Button
                  size="xs"
                  variant="secondary"
                  rightIcon={
                    <ChevronDown
                      className={`size-3.5 transition-transform ${legacyTrExpanded ? "rotate-180" : ""}`}
                    />
                  }
                  onClick={() => setLegacyTrExpanded((v) => !v)}
                >
                  {tv("secLegacyTrBtn")}
                </Button>
                <Switch
                  ariaLabel={tv("secLegacyTrTitle")}
                  checked={legacyTr.enabled}
                  onCheckedChange={(enabled) => setLegacyTr({ ...legacyTr, enabled })}
                />
              </div>
            }
          />
          {legacyTrExpanded ? (
            <>
              <SettingsRow
                title={tv("secProvider")}
                control={
                  <Select
                    aria-label={tv("secProvider")}
                    className="w-[200px]"
                    align="end"
                    value={legacyTr.provider}
                    onValueChange={(next) =>
                      setLegacyTr({
                        ...legacyTr,
                        provider: next as TranscriptionProviderKind,
                      })
                    }
                    options={[
                      { value: "openai", label: "OpenAI" },
                      { value: "deepgram", label: "Deepgram" },
                      { value: "openai-compatible", label: tv("secCustomCompat") },
                    ]}
                  />
                }
              />
              {legacyTr.provider === "openai-compatible" ? (
                <SettingsRow
                  title="Base URL"
                  control={
                    <input
                      className="bs-settings-input w-[240px]"
                      value={legacyTr.baseUrl}
                      placeholder="http://audio-server:8000/v1"
                      onChange={(e) => setLegacyTr({ ...legacyTr, baseUrl: e.target.value })}
                    />
                  }
                />
              ) : null}
              <SettingsRow
                title={tv("secModel")}
                control={
                  <input
                    className="bs-settings-input w-[200px]"
                    value={legacyTr.model}
                    placeholder="whisper-1"
                    onChange={(e) => setLegacyTr({ ...legacyTr, model: e.target.value })}
                  />
                }
              />
              <SettingsRow
                title="API Key"
                control={
                  <div className="flex items-center gap-2">
                    <input
                      type="password"
                      className="bs-settings-input w-[180px]"
                      value={legacyTrApiKey}
                      placeholder={
                        legacyTr.hasApiKey && !legacyTrClearKey
                          ? `••••${legacyTr.apiKeySuffix ?? ""}`
                          : tv("secApiKeyShort")
                      }
                      onChange={(e) => {
                        setLegacyTrApiKey(e.target.value);
                        if (e.target.value.trim()) setLegacyTrClearKey(false);
                      }}
                    />
                    {legacyTr.hasApiKey ? (
                      <Button
                        size="xs"
                        variant="secondary"
                        onClick={() => setLegacyTrClearKey((v) => !v)}
                      >
                        {legacyTrClearKey ? tv("secUndo") : tv("secDeleteKey")}
                      </Button>
                    ) : null}
                  </div>
                }
              />
              <div className="bs-settings-row">
                <span className="text-[12px] text-[var(--text-secondary)]">
                  {legacyTrMsg?.text ?? ""}
                </span>
                <Button
                  size="xs"
                  variant="primary"
                  loading={legacyTrBusy === "save"}
                  onClick={() => void handleSaveLegacyTr()}
                >
                  {tv("secSave")}
                </Button>
              </div>
            </>
          ) : null}
        </SettingsGroup>
      ) : null}

      <fieldset disabled={Boolean(busy)} className="min-w-0">
        {/* 1. Primary Voice Service Group (Matches Figure 2 minimalist structure) */}
        <SettingsGroup>
          <SettingsRow
            title={tv("secEnableRealtime")}
            control={
              <Switch
                ariaLabel={tv("secEnableRealtime")}
                checked={draft.enabled}
                onCheckedChange={(value) => set("enabled", value)}
              />
            }
          />
          <SettingsRow
            title={tv("secRealtimeMode")}
            control={
              <Select
                aria-label={tv("secRealtimeMode")}
                className="w-[170px]"
                align="end"
                value={draft.localOnly && draft.realtimeMode === "live" ? "auto" : draft.realtimeMode}
                onValueChange={(next) => set("realtimeMode", next as VoiceRealtimeMode)}
                options={[
                  { value: "auto", label: tv("secModeAuto") },
                  ...(!draft.localOnly ? [{ value: "live", label: "Gemini Live" }] : []),
                  { value: "cascaded", label: tv("secModeCascaded") },
                  { value: "classic", label: tv("secModeClassic") },
                ]}
              />
            }
          />
          {!draft.localOnly &&
          (draft.realtimeMode === "auto" || draft.realtimeMode === "live") &&
          draft.sttKind !== "gemini" &&
          draft.ttsKind !== "gemini"
            ? keyField("gemini")
            : null}
          <SettingsRow
            title={tv("secVoiceProvider")}
            control={
              <Select
                aria-label={tv("secVoiceProvider")}
                disabled={draft.localOnly}
                className="w-[200px]"
                align="end"
                value={provider}
                onValueChange={(val) => {
                  if (val === "custom") setEditingCustom(true);
                  else chooseProvider(val as VoiceRouteKind, "both");
                }}
                options={[
                  { value: "volcengine", label: "Volcengine" },
                  { value: "deepgram", label: "Deepgram" },
                  { value: "gemini", label: "Gemini Live Voice" },
                  ...(saved.capabilities?.managedModels
                    ? [{ value: "managed", label: tv("secRouteManaged") }]
                    : []),
                  { value: "custom", label: tv("secCustomCombo") },
                ]}
              />
            }
          />
          {provider !== "custom" ? transcriptionSwitch : null}
          {online ? keyField(provider) : null}

          <details className="border-t border-[var(--border-hairline)] px-4 py-2.5 text-[12px] text-[var(--text-secondary)]">
            <summary className="cursor-pointer select-none">
              {tv("secPrivacySummary")}
            </summary>
            {pairedCloud && effectiveStt ? (
              <p className="mt-2 text-[var(--text-primary)]">
                {routeKindLabel(effectiveStt.kind)} · {dataLocationLabel(effectiveStt.dataLocation)}
              </p>
            ) : (
              <div className="mt-2 flex flex-wrap gap-x-4 text-[var(--text-primary)]">
                <span>
                  STT:{" "}
                  {effectiveStt
                    ? dataLocationLabel(effectiveStt.dataLocation)
                    : routeKindLabel(initialDraft.sttKind)}
                </span>
                <span>
                  TTS:{" "}
                  {effectiveTts
                    ? dataLocationLabel(effectiveTts.dataLocation)
                    : routeKindLabel(initialDraft.ttsKind)}
                </span>
              </div>
            )}
            <p className="mt-1 text-[11.5px] text-[var(--text-tertiary)]">
              {tv("secPrivacyNote")}
            </p>
          </details>

          {draft.sttKind === "managed" && draft.ttsKind === "managed" ? (
            <SettingsRow
              title={tv("secLocalOnlyCalls")}
              control={
                <Switch
                  ariaLabel={tv("secLocalOnlyCalls")}
                  checked={draft.localOnly}
                  onCheckedChange={(value) => set("localOnly", value)}
                />
              }
            />
          ) : null}
          {draft.localOnly && !saved.routing?.localOnly ? (
            <div className="border-t border-[var(--border-hairline)] px-4 py-2.5">
              <div className="flex items-center gap-2 rounded-[8px] bg-amber-500/12 px-2.5 py-2 text-[12px] text-amber-800 dark:text-amber-200">
                <ShieldAlert className="size-4 shrink-0" />
                <span>{tv("secLocalOnlyWarn")}</span>
              </div>
            </div>
          ) : null}
        </SettingsGroup>

        {/* Custom / Managed STT stage config */}
        {!online ? (
          <>
            <SectionLabel>{tv("secSttHeading")}</SectionLabel>
            <SettingsGroup>
              {provider === "custom" ? (
                <SettingsRow
                  title={tv("secSttProvider")}
                  control={
                    <Select
                      aria-label={tv("secSttProvider")}
                      disabled={draft.localOnly}
                      className="w-[200px]"
                      align="end"
                      value={draft.sttKind}
                      onValueChange={(next) => chooseProvider(next as VoiceRouteKind, "stt")}
                      options={routeKinds.map((opt) => ({ value: opt, label: routeKindLabel(opt) }))}
                    />
                  }
                />
              ) : null}
              {provider === "custom" ? transcriptionSwitch : null}

              {draft.sttKind === "managed" ? (
                <SettingsRow
                  title={tv("secSttModel")}
                  control={
                    <Select
                      aria-label={tv("secSttModel")}
                      className="w-[240px]"
                      align="end"
                      value={draft.sttStageModel || DEFAULT_MANAGED_STT_MODEL}
                      onValueChange={(next) => set("sttStageModel", next)}
                      searchable
                      searchPlaceholder={tv("pickerSearchPlaceholder")}
                      emptyText={tv("pickerNoMatch")}
                      options={MANAGED_STT_MODEL_OPTIONS.map((opt) => ({
                        value: opt.id,
                        label: opt.label,
                        keywords: opt.id,
                      }))}
                    />
                  }
                />
              ) : (
                <>
                  {draft.sttKind === "compatible" ? (
                    <>
                      <SettingsRow
                        title="STT Base URL"
                        control={
                          <input
                            aria-label="STT Base URL"
                            className="bs-settings-input w-[240px]"
                            value={draft.sttBaseUrl}
                            placeholder="http://asr:8000/v1"
                            onChange={(e) => set("sttBaseUrl", e.target.value)}
                          />
                        }
                      />
                      <SettingsRow
                        title={tv("secSttApiKeyOpt")}
                        control={
                          <div className="flex items-center gap-2">
                            <input
                              type="password"
                              className="bs-settings-input w-[180px]"
                              value={draft.sttCompatibleApiKey}
                              placeholder={
                                savedSttCompatConfigured
                                  ? `••••${savedSttCompatSuffix}`
                                  : tv("secOptional")
                              }
                              onChange={(e) => {
                                set("sttCompatibleApiKey", e.target.value);
                                if (e.target.value.trim()) setRemoveSttCompatibleKey(false);
                              }}
                            />
                            {savedSttCompatConfigured ? (
                              <Button
                                size="xs"
                                variant="secondary"
                                onClick={() => setRemoveSttCompatibleKey((v) => !v)}
                              >
                                {removeSttCompatibleKey ? tv("secUndo") : tv("secDeleteKey")}
                              </Button>
                            ) : null}
                          </div>
                        }
                      />
                    </>
                  ) : (
                    keyField(draft.sttKind)
                  )}
                  <SettingsRow
                    title={tv("secSttModel")}
                    control={
                      <input
                        aria-label={tv("secSttModel")}
                        className="bs-settings-input w-[220px]"
                        value={draft.sttStageModel}
                        placeholder={
                          draft.sttKind === "compatible"
                            ? "whisper-1"
                            : SPEECH_DEFAULTS[draft.sttKind].sttModel || tv("secModeAuto")
                        }
                        onChange={(e) => set("sttStageModel", e.target.value)}
                      />
                    }
                  />
                </>
              )}

              <SettingsRow
                title={tv("secSttLanguage")}
                control={
                  <input
                    aria-label={tv("secSttLanguage")}
                    className="bs-settings-input w-[160px]"
                    value={draft.sttStageLanguage}
                    placeholder={
                      draft.sttKind === "managed" || draft.sttKind === "compatible"
                        ? "zh"
                        : SPEECH_DEFAULTS[draft.sttKind].language || tv("secModeAuto")
                    }
                    onChange={(e) => set("sttStageLanguage", e.target.value)}
                  />
                }
              />
              <SettingsRow
                title={tv("secTestSttTitle")}
                description={renderCheckBadge(sttCheck)}
                control={
                  <Button
                    size="xs"
                    variant="secondary"
                    disabled={changed || Boolean(busy) || checkingStage !== null}
                    loading={checkingStage === "stt"}
                    onClick={() => void runStageCheck("stt")}
                  >
                    {tv("secTestSttBtn")}
                  </Button>
                }
              />
            </SettingsGroup>
          </>
        ) : null}

        {/* 2. Voice & Connection Test Group (Matches Figure 2 second card) */}
        {!online ? <SectionLabel>{tv("secTtsHeading")}</SectionLabel> : null}
        <SettingsGroup className={online ? "mt-4" : undefined}>
          {!online && provider === "custom" ? (
            <SettingsRow
              title={tv("secTtsProvider")}
              control={
                <Select
                  aria-label={tv("secTtsProvider")}
                  disabled={draft.localOnly}
                  className="w-[200px]"
                  align="end"
                  value={draft.ttsKind}
                  onValueChange={(next) => chooseProvider(next as VoiceRouteKind, "tts")}
                  options={routeKinds.map((opt) => ({ value: opt, label: routeKindLabel(opt) }))}
                />
              }
            />
          ) : null}

          {!online && draft.ttsKind === "managed" ? (
            <SettingsRow
              title={tv("secTtsModel")}
              control={
                <Select
                  aria-label={tv("secTtsModel")}
                  className="w-[240px]"
                  align="end"
                  value={draft.ttsStageModel || DEFAULT_MANAGED_TTS_MODEL}
                  onValueChange={(next) => set("ttsStageModel", next)}
                  searchable
                  searchPlaceholder={tv("pickerSearchPlaceholder")}
                  emptyText={tv("pickerNoMatch")}
                  options={MANAGED_TTS_MODEL_OPTIONS.map((opt) => ({
                    value: opt.id,
                    label: opt.label,
                    keywords: opt.id,
                  }))}
                />
              }
            />
          ) : null}

          {!online && draft.ttsKind === "compatible" ? (
            <>
              <SettingsRow
                title="TTS Base URL"
                control={
                  <input
                    aria-label="TTS Base URL"
                    className="bs-settings-input w-[240px]"
                    value={draft.ttsBaseUrl}
                    placeholder="http://tts:8000/v1"
                    onChange={(e) => set("ttsBaseUrl", e.target.value)}
                  />
                }
              />
              <SettingsRow
                title={tv("secTtsApiKeyOpt")}
                control={
                  <div className="flex items-center gap-2">
                    <input
                      type="password"
                      className="bs-settings-input w-[180px]"
                      value={draft.ttsCompatibleApiKey}
                      placeholder={
                        savedTtsCompatConfigured
                          ? `••••${savedTtsCompatSuffix}`
                          : tv("secOptional")
                      }
                      onChange={(e) => {
                        set("ttsCompatibleApiKey", e.target.value);
                        if (e.target.value.trim()) setRemoveTtsCompatibleKey(false);
                      }}
                    />
                    {savedTtsCompatConfigured ? (
                      <Button
                        size="xs"
                        variant="secondary"
                        onClick={() => setRemoveTtsCompatibleKey((v) => !v)}
                      >
                        {removeTtsCompatibleKey ? tv("secUndo") : tv("secDeleteKey")}
                      </Button>
                    ) : null}
                  </div>
                }
              />
              <SettingsRow
                title={tv("secTtsFormat")}
                control={
                  <Select
                    aria-label={tv("secTtsFormat")}
                    className="w-[140px]"
                    align="end"
                    value={draft.ttsStageFormat}
                    onValueChange={(next) => set("ttsStageFormat", next as VoiceCompatibleTtsFormat)}
                    options={[
                      { value: "pcm", label: "PCM (24 kHz)" },
                      { value: "wav", label: "WAV" },
                    ]}
                  />
                }
              />
              <SettingsRow
                title={tv("secTtsModel")}
                control={
                  <input
                    className="bs-settings-input w-[220px]"
                    value={draft.ttsStageModel}
                    placeholder="kokoro"
                    onChange={(e) => set("ttsStageModel", e.target.value)}
                  />
                }
              />
            </>
          ) : null}

          {!online &&
          draft.ttsKind !== "managed" &&
          draft.ttsKind !== "compatible" &&
          draft.ttsKind !== draft.sttKind
            ? keyField(draft.ttsKind)
            : null}

          <SettingsRow
            title={tv("pickerDefaultVoice")}
            control={
              draft.ttsKind === "volcengine" ? (
                <VolcengineVoiceSelect
                  value={draft.ttsStageVoice}
                  defaultVoiceId={SPEECH_DEFAULTS.volcengine.voice}
                  locale={locale}
                  onChange={(value) => set("ttsStageVoice", value)}
                />
              ) : draft.ttsKind === "deepgram" || draft.ttsKind === "gemini" ? (
                <ProviderVoiceSelect
                  value={draft.ttsStageVoice}
                  defaultVoiceId={SPEECH_DEFAULTS[draft.ttsKind].voice}
                  voices={draft.ttsKind === "gemini" ? GEMINI_VOICES : DEEPGRAM_VOICES}
                  locale={locale}
                  onChange={(value) => set("ttsStageVoice", value)}
                />
              ) : draft.ttsKind === "managed" ? (
                <ProviderVoiceSelect
                  allowAutomatic={false}
                  value={draft.ttsStageVoice || DEFAULT_MANAGED_TTS_VOICE}
                  defaultVoiceId={DEFAULT_MANAGED_TTS_VOICE}
                  voices={managedVoices}
                  locale={locale}
                  onChange={(value) => set("ttsStageVoice", value)}
                />
              ) : (
                <input
                  aria-label={tv("pickerDefaultVoice")}
                  className="bs-settings-input w-[240px]"
                  value={draft.ttsStageVoice}
                  placeholder="default"
                  onChange={(e) => set("ttsStageVoice", e.target.value)}
                />
              )
            }
          />

          <SettingsRow
            title={online ? tv("secConnTestTitle") : tv("secTtsTestTitle")}
            description={
              <div className="space-y-0.5">
                <div>{online ? renderOnlineCheck() : renderCheckBadge(ttsCheck)}</div>
                {previewError ? (
                  <div className="text-[11.5px] text-[var(--status-danger-fg)]">{previewError}</div>
                ) : null}
              </div>
            }
            control={
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="xs"
                  variant="secondary"
                  disabled={changed || Boolean(busy) || checkingStage !== null}
                  loading={checkingStage === checkTarget}
                  onClick={() => void runStageCheck(checkTarget)}
                >
                  {online ? tv("secConnTestBtn") : tv("secTtsTestBtn")}
                </Button>
                <Button
                  size="xs"
                  variant="secondary"
                  disabled={changed || Boolean(busy) || (checkingStage !== null && !previewPlaying)}
                  loading={checkingStage === "preview"}
                  leftIcon={
                    previewPlaying ? (
                      <Square className="size-3" />
                    ) : (
                      <Play className="size-3" />
                    )
                  }
                  onClick={() => void runTtsPreview()}
                >
                  {previewPlaying ? tv("secStopPreview") : tv("secPreviewVoice")}
                </Button>
              </div>
            }
          />
        </SettingsGroup>

        {/* 3. Managed Local Models (Only when local voice is selected) */}
        {showLocalModelsSection ? (
          <>
            <SectionLabel>{tv("secLocalModelsHeading")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                title={tv("secLocalRuntimeTitle")}
                description={
                  modelsView && !modelsView.available
                    ? modelsView.error || tv("secLocalNotRunning")
                    : undefined
                }
                control={
                  <div className="flex items-center gap-2">
                    <Badge
                      size="sm"
                      tone={
                        modelsView?.health === "ready"
                          ? "success"
                          : modelsView?.health === "degraded"
                            ? "warning"
                            : "neutral"
                      }
                      icon={<HardDrive className="size-3" />}
                    >
                      {modelsLoading
                        ? tv("secLoadingShort")
                        : modelsView?.health === "ready"
                          ? tv("secMicReadyBadge")
                          : modelsView?.health === "degraded"
                            ? tv("secDegraded")
                            : tv("secMicUnavailableBadge")}
                    </Badge>
                    <Button
                      size="xs"
                      variant="secondary"
                      disabled={modelsLoading}
                      leftIcon={<RefreshCw className={`size-3 ${modelsLoading ? "animate-spin" : ""}`} />}
                      onClick={() => void loadModels()}
                    >
                      {tv("secRefresh")}
                    </Button>
                  </div>
                }
              />
              <SettingsRow
                title={tv("secRetentionTitle")}
                control={
                  <Select
                    aria-label={tv("secRetentionTitle")}
                    className="w-[190px]"
                    align="end"
                    value={draft.retention}
                    onValueChange={(next) => set("retention", next as VoiceModelRetention)}
                    options={[
                      { value: "release", label: tv("secRetentionRelease") },
                      { value: "balanced", label: tv("secRetentionBalanced") },
                      { value: "resident", label: tv("secRetentionResident") },
                    ]}
                  />
                }
              />
              {modelActionError ? (
                <div className="border-t border-[var(--border-hairline)] px-4 py-2 text-[12px] text-[var(--status-danger-fg)]">
                  {modelActionError}
                </div>
              ) : null}
              {visibleModels.map((model) => {
                const label = model.displayName || model.name || model.id;
                const task = model.task || model.stage || "stt";
                const progress =
                  model.sizeBytes && model.sizeBytes > 0
                    ? Math.min(100, Math.round(((model.downloadedBytes ?? 0) / model.sizeBytes) * 100))
                    : 0;
                const isBusy = modelActionBusy?.startsWith(`${model.id}:`) ?? false;
                return (
                  <div
                    key={model.id}
                    className="border-t border-[var(--border-hairline)] px-4 py-3 flex flex-wrap items-center justify-between gap-3"
                  >
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-[13px] font-medium text-[var(--text-primary)]">{label}</span>
                        <Badge size="sm" tone="neutral">
                          {task.toUpperCase()}
                        </Badge>
                        {model.sizeBytes ? (
                          <span className="text-[11px] text-[var(--text-tertiary)]">
                            {formatBytes(model.sizeBytes)}
                          </span>
                        ) : null}
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--text-secondary)]">
                        <span>{diskStatusLabel(model.diskStatus)}</span>
                        <span>·</span>
                        <span>{memoryStatusLabel(model.memoryStatus)}</span>
                        {model.activeLeases && model.activeLeases > 0 ? (
                          <>
                            <span>·</span>
                            <span>{tvv("secActiveLeases", { count: model.activeLeases })}</span>
                          </>
                        ) : null}
                      </div>
                      {model.diskStatus === "downloading" || model.diskStatus === "verifying" ? (
                        <div className="text-[11px] text-[var(--text-tertiary)]">
                          {model.diskStatus === "verifying" ? tv("secVerifyingEllipsis") : `${progress}%`}
                        </div>
                      ) : null}
                      {model.error ? (
                        <div className="text-[11px] text-[var(--status-danger-fg)]">{model.error}</div>
                      ) : null}
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {model.diskStatus === "not_installed" || model.diskStatus === "failed" ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={isBusy}
                          leftIcon={<Download className="size-3" />}
                          onClick={() => void triggerModelAction(model.id, "download")}
                        >
                          {model.diskStatus === "failed" ? tv("composerRetry") : tv("secDownload")}
                        </Button>
                      ) : null}
                      {model.diskStatus === "downloading" || model.diskStatus === "verifying" ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={isBusy}
                          leftIcon={<X className="size-3" />}
                          onClick={() => void triggerModelAction(model.id, "cancel")}
                        >
                          {tv("lvCancel")}
                        </Button>
                      ) : null}
                      {model.diskStatus === "installed" &&
                      (model.memoryStatus === "unloaded" || model.memoryStatus === "failed") ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={isBusy}
                          onClick={() => void triggerModelAction(model.id, "warm")}
                        >
                          {tv("secWarmUp")}
                        </Button>
                      ) : null}
                      {model.diskStatus === "installed" && model.memoryStatus === "ready" ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={isBusy || Boolean(model.activeLeases && model.activeLeases > 0)}
                          onClick={() => void triggerModelAction(model.id, "unload")}
                        >
                          {tv("secUnload")}
                        </Button>
                      ) : null}
                    </div>
                  </div>
                );
              })}
            </SettingsGroup>
          </>
        ) : null}

        {/* 4. Voice Interaction (Matches Figure 2 bottom section) */}
        <SectionLabel>{tv("secInteractionHeading")}</SectionLabel>
        <SettingsGroup>
          {renderDeviceInputModeRow()}

          <SettingsRow
            title={tv("secPauseBeforeSend")}
            description={
              endSilenceInvalid
                ? tvv("secPauseInvalid", {
                    min: VOICE_MIN_END_SILENCE_MS,
                    max: VOICE_MAX_END_SILENCE_MS,
                  })
                : undefined
            }
            control={
              <div className="flex flex-wrap items-center justify-end gap-1.5">
                {(
                  [
                    [VOICE_END_SILENCE_PRESETS.fast, tv("secPresetFast")],
                    [VOICE_DEFAULT_END_SILENCE_MS, tv("secPresetDefault")],
                    [VOICE_END_SILENCE_PRESETS.natural, tv("secPresetNatural")],
                    [VOICE_END_SILENCE_PRESETS.relaxed, tv("secPresetRelaxed")],
                    [VOICE_END_SILENCE_PRESETS.deep, tv("secPresetDeep")],
                  ] as const
                ).map(([ms, label]) => {
                  const selected = draft.endSilenceMs.trim() === String(ms);
                  return (
                    <button
                      key={ms}
                      type="button"
                      onClick={() => set("endSilenceMs", String(ms))}
                      className={`h-7 rounded-[8px] px-2 text-[11.5px] font-medium transition-colors ${
                        selected
                          ? "bg-[var(--text-primary)] text-[var(--bg-canvas)]"
                          : "bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] hover:bg-[var(--border-hairline)]"
                      }`}
                    >
                      {label} ({ms})
                    </button>
                  );
                })}
                <div className="flex items-center gap-1">
                  <input
                    aria-label={tv("secCustomPauseAria")}
                    type="number"
                    min={VOICE_MIN_END_SILENCE_MS}
                    max={VOICE_MAX_END_SILENCE_MS}
                    value={draft.endSilenceMs}
                    onChange={(e) => set("endSilenceMs", e.target.value)}
                    className={`bs-settings-input w-[74px] text-right tabular-nums ${
                      endSilenceInvalid ? "border-[var(--status-danger-fg)]" : ""
                    }`}
                  />
                  <span className="text-[11px] text-[var(--text-secondary)]">ms</span>
                </div>
              </div>
            }
          />

          <SettingsRow
            title={tv("secVoiceDetection")}
            control={
              <Select
                aria-label={tv("secVoiceDetection")}
                className="w-[170px]"
                align="end"
                value={draft.vad}
                onValueChange={(next) => set("vad", next as VoiceVadMode)}
                options={[
                  { value: "energy", label: tv("secVadEnergy") },
                  { value: "silero", label: tv("secVadSilero") },
                ]}
              />
            }
          />

          <SettingsRow
            title={tv("secAllowInterrupt")}
            control={
              <Switch
                ariaLabel={tv("secAllowInterrupt")}
                checked={draft.allowInterrupt}
                onCheckedChange={(value) => set("allowInterrupt", value)}
              />
            }
          />

          <SettingsRow
            title={tv("secRecoverNoise")}
            control={
              <Switch
                ariaLabel={tv("secRecoverNoise")}
                checked={draft.recoverNoise}
                disabled={!draft.allowInterrupt}
                onCheckedChange={(value) => set("recoverNoise", value)}
              />
            }
          />
        </SettingsGroup>

        {/* Save Bar */}
        <div className="mt-4 flex flex-wrap items-center justify-end gap-2 px-1">
          {feedback ? (
            <span
              role={feedback.ok ? "status" : "alert"}
              className={`mr-auto text-[12px] ${
                feedback.ok ? "text-[var(--status-success-fg)]" : "text-[var(--status-danger-fg)]"
              }`}
            >
              {feedback.text}
            </span>
          ) : changed ? (
            <span className="mr-auto text-[12px] text-[var(--text-tertiary)]">
              {tv("secUnsavedChanges")}
            </span>
          ) : null}
          <Button
            size="sm"
            variant="primary"
            disabled={!changed || Boolean(busy) || endSilenceInvalid}
            loading={busy === "save"}
            onClick={() => void save()}
          >
            {tv("secSaveVoiceSettings")}
          </Button>
        </div>

        {/* 5. Collapsible Advanced Settings & Diagnostics */}
        <details className="mt-5">
          <summary className="cursor-pointer select-none px-1 py-1.5 text-[12.5px] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]">
            {tv("secAdvancedSettings")}
          </summary>
          <div className="mt-2 space-y-3">
            <SettingsGroup>
              <SettingsRow
                title={tv("secNarrationModel")}
                control={
                  <input
                    aria-label={tv("secNarrationModel")}
                    className="bs-settings-input w-[240px]"
                    value={draft.narrationModel}
                    placeholder={tv("secSameAsBot")}
                    onChange={(e) => set("narrationModel", e.target.value)}
                  />
                }
              />
              {draft.sttKind === "volcengine" || draft.ttsKind === "volcengine" ? (
                <>
                  {(
                    [
                      ["volcengineBaseUrl", "Base URL", DEFAULT_VOLCENGINE_BASE_URL],
                      ["volcengineSttUrl", "STT WebSocket URL", tv("secOptionalCustomUrl")],
                      ["volcengineTtsUrl", "TTS WebSocket URL", tv("secOptionalCustomUrl")],
                      ["volcengineSttResourceId", "STT Resource ID", "volc.seedasr.sauc.duration"],
                      ["volcengineTtsResourceId", "TTS Resource ID", "seed-tts-2.0"],
                    ] as const
                  ).map(([key, label, placeholder]) => (
                    <SettingsRow
                      key={key}
                      title={label}
                      control={
                        <input
                          aria-label={label}
                          className="bs-settings-input w-[240px]"
                          value={draft[key]}
                          placeholder={placeholder}
                          onChange={(e) => set(key, e.target.value)}
                        />
                      }
                    />
                  ))}
                </>
              ) : null}
              {draft.sttKind === "deepgram" || draft.ttsKind === "deepgram" ? (
                <SettingsRow
                  title="Deepgram Base URL"
                  control={
                    <input
                      aria-label="Deepgram Base URL"
                      className="bs-settings-input w-[240px]"
                      value={draft.deepgramBaseUrl}
                      placeholder={DEFAULT_DEEPGRAM_BASE_URL}
                      onChange={(e) => set("deepgramBaseUrl", e.target.value)}
                    />
                  }
                />
              ) : null}
              {renderMicrophoneDiagnostics()}
            </SettingsGroup>
          </div>
        </details>
      </fieldset>
    </div>
  );
}
