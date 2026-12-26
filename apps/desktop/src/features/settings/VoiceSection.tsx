import { useState, useEffect, useRef, useMemo, useCallback } from "react";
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
import type { HostBridge } from "../../lib/host-bridge";
import { assessMicrophoneCapability } from "../../lib/live-voice-audio";
import {
  VOICE_DEFAULT_END_SILENCE_MS,
  VOICE_END_SILENCE_PRESETS,
  VOICE_MAX_END_SILENCE_MS,
  VOICE_MIN_END_SILENCE_MS,
  readVoiceInputModePreference,
  subscribeVoiceInputModePreference,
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
  VoiceLocalModelView,
  VoiceLocalModelsView,
  VoiceModelRetention,
  VoiceProviderId,
  VoiceRealtimeMode,
  VoiceRouteKind,
  VoiceSettingsFullView,
  VoiceVadMode,
} from "../../lib/types";
import {
  DEEPGRAM_VOICES,
  GEMINI_VOICES,
  GEMINI_VOICE_DEFAULTS,
  MANAGED_KOKORO_VOICES,
  VALID_MANAGED_VOICE_IDS,
} from "../../lib/voice-catalog";
import { ProviderVoiceSelect, VolcengineVoiceSelect, VoiceKeyLink } from "../voice/VoicePickers";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

const VOLCENGINE_ORIGIN = "https://openspeech.bytedance.com";
const DEEPGRAM_ORIGIN = "https://api.deepgram.com";
const MANAGED_DEFAULT_STT = "sensevoice-small-int8";
const MANAGED_DEFAULT_TTS = "kokoro-multi-lang-v1_1";
const MANAGED_DEFAULT_VOICE = "zf_001";

const LOCAL_STT_CATALOG = (
  [
    ["sensevoice-small-int8", "SenseVoice Small (INT8)"],
    ["whisper-large-v3-turbo-int8", "Whisper Large v3 Turbo (INT8)"],
  ] as const
).map(([id, label]) => ({ id, label }));

const LOCAL_TTS_CATALOG = [
  { id: "kokoro-multi-lang-v1_1", label: "Kokoro Multi-Lang v1.1" },
] as const;

type CloudSpeechProvider = VoiceProviderId | "gemini";
type ProviderSelection = CloudSpeechProvider | "managed" | "custom";

interface CloudSpeechPreset {
  sttModel: string;
  ttsModel: string;
  voice: string;
  language: string;
}

const CLOUD_PROVIDER_PRESETS: Record<CloudSpeechProvider, CloudSpeechPreset> = {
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

const EMPTY_REMOVALS: VoiceKeyRemovalFlags = {
  removeVolcengineKey: false,
  removeGeminiKey: false,
  removeDeepgramKey: false,
  removeSttCompatibleKey: false,
  removeTtsCompatibleKey: false,
};

function hasSavedProviderKey(view: VoiceSettingsFullView, provider: CloudSpeechProvider): boolean {
  const entry = view.providers?.[provider];
  return Boolean(entry?.configured ?? entry?.hasApiKey);
}

export function voiceProviderChoice(draft: VoiceSettingsDraft): ProviderSelection {
  if (draft.sttKind === draft.ttsKind && draft.sttKind !== "compatible") {
    return draft.sttKind;
  }
  return "custom";
}

type RouteStageTarget = "stt" | "tts" | "both";

export function selectVoiceProvider(
  draft: VoiceSettingsDraft,
  kind: VoiceRouteKind,
  stage: RouteStageTarget = "both",
): VoiceSettingsDraft {
  if (draft.localOnly) return draft;
  const updated: VoiceSettingsDraft = { ...draft };
  const preset =
    kind === "volcengine" || kind === "deepgram" || kind === "gemini"
      ? CLOUD_PROVIDER_PRESETS[kind]
      : null;

  const applyStt = stage === "stt" || stage === "both";
  if (applyStt && updated.sttKind !== kind) {
    updated.sttKind = kind;
    updated.sttStageModel = kind === "managed" ? MANAGED_DEFAULT_STT : (preset?.sttModel ?? "");
    updated.sttStageLanguage = kind === "managed" ? "zh" : (preset?.language ?? "");
    updated.sttCompatibleApiKey = "";
  }

  const applyTts = stage === "tts" || stage === "both";
  if (applyTts && updated.ttsKind !== kind) {
    updated.ttsKind = kind;
    updated.ttsStageModel = kind === "managed" ? MANAGED_DEFAULT_TTS : (preset?.ttsModel ?? "");
    updated.ttsStageVoice = kind === "managed" ? MANAGED_DEFAULT_VOICE : (preset?.voice ?? "");
    updated.ttsStageLanguage = kind === "managed" ? "zh-CN" : (preset?.language ?? "");
    updated.ttsCompatibleApiKey = "";
  }

  // Selecting Gemini Live Voice as the unified provider auto-enables Gemini Live (`auto`).
  // Switching away from Gemini clears any stale explicit `"live"` mode back to `"auto"`.
  if (updated.sttKind === "gemini" && updated.ttsKind === "gemini") {
    updated.realtimeMode = "auto";
  } else if (updated.realtimeMode === "live") {
    updated.realtimeMode = "auto";
  }

  return updated;
}

export function draftFromVoiceSettingsView(view: VoiceSettingsFullView): VoiceSettingsDraft {
  const route = view.routing;
  const turn = view.interaction ?? {
    endSilenceMs: VOICE_DEFAULT_END_SILENCE_MS,
    vad: "energy" as const,
    allowInterrupt: true,
    recoverNoise: true,
  };
  const baseProvider: VoiceProviderId =
    view.defaultProvider === "deepgram" ? "deepgram" : "volcengine";
  const volc = view.providers?.volcengine;
  const dg = view.providers?.deepgram;

  return {
    enabled: view.enabled,
    realtimeMode: view.realtimeMode ?? "auto",
    defaultProvider: baseProvider,
    volcengineApiKey: "",
    volcengineBaseUrl: volc?.baseUrl || VOLCENGINE_ORIGIN,
    volcengineSttUrl: volc?.sttUrl ?? "",
    volcengineTtsUrl: volc?.ttsUrl ?? "",
    volcengineSttResourceId: volc?.sttResourceId ?? volc?.resourceId ?? "",
    volcengineTtsResourceId: volc?.ttsResourceId ?? "",
    geminiApiKey: "",
    deepgramApiKey: "",
    deepgramBaseUrl: dg?.baseUrl || DEEPGRAM_ORIGIN,
    sttModel: view.sttModel ?? "",
    ttsModel: view.ttsModel ?? "",
    voice: view.voice ?? "",
    language: view.language ?? "",
    narrationModel: view.narrationModel ?? "",
    transcribeNotes: route?.transcribeNotes ?? false,
    localOnly: route?.localOnly ?? false,
    retention: route?.retention ?? "balanced",
    sttKind: route?.stt.kind ?? baseProvider,
    sttBaseUrl: route?.stt.baseUrl ?? "",
    sttStageModel: route?.stt.model ?? view.sttModel ?? "",
    sttStageLanguage: route?.stt.language ?? view.language ?? "",
    sttCompatibleApiKey: "",
    ttsKind: route?.tts.kind ?? baseProvider,
    ttsBaseUrl: route?.tts.baseUrl ?? "",
    ttsStageModel: route?.tts.model ?? view.ttsModel ?? "",
    ttsStageVoice: route?.tts.voice ?? view.voice ?? "",
    ttsStageLanguage: route?.tts.language ?? view.language ?? "",
    ttsStageFormat: route?.tts.format ?? "pcm",
    ttsCompatibleApiKey: "",
    endSilenceMs: String(turn.endSilenceMs),
    vad: turn.vad,
    allowInterrupt: turn.allowInterrupt,
    recoverNoise: turn.recoverNoise,
  };
}

function keyPatch(
  fieldName: string,
  rawSecret: string,
  shouldClear: boolean,
): Record<string, string | null> {
  if (shouldClear) return { [fieldName]: null };
  const cleaned = rawSecret.trim();
  return cleaned ? { [fieldName]: cleaned } : {};
}

function serializeSttStage(
  kind: VoiceRouteKind,
  draft: VoiceSettingsDraft,
  clearCompatKey: boolean,
): Record<string, unknown> {
  if (kind === "compatible") {
    return {
      kind: "compatible",
      baseUrl: draft.sttBaseUrl.trim(),
      model: draft.sttStageModel.trim(),
      language: draft.sttStageLanguage.trim(),
      ...keyPatch("apiKey", draft.sttCompatibleApiKey, clearCompatKey),
    };
  }
  if (kind === "managed") {
    return {
      kind: "managed",
      model: draft.sttStageModel.trim() || MANAGED_DEFAULT_STT,
      language: draft.sttStageLanguage.trim() || "zh",
    };
  }
  return {
    kind,
    model: draft.sttStageModel.trim(),
    language: draft.sttStageLanguage.trim(),
  };
}

function serializeTtsStage(
  kind: VoiceRouteKind,
  draft: VoiceSettingsDraft,
  clearCompatKey: boolean,
): Record<string, unknown> {
  if (kind === "compatible") {
    return {
      kind: "compatible",
      baseUrl: draft.ttsBaseUrl.trim(),
      model: draft.ttsStageModel.trim(),
      voice: draft.ttsStageVoice.trim(),
      language: draft.ttsStageLanguage.trim(),
      format: draft.ttsStageFormat,
      ...keyPatch("apiKey", draft.ttsCompatibleApiKey, clearCompatKey),
    };
  }
  if (kind === "managed") {
    return {
      kind: "managed",
      model: draft.ttsStageModel.trim() || MANAGED_DEFAULT_TTS,
      voice: draft.ttsStageVoice.trim() || MANAGED_DEFAULT_VOICE,
      language: draft.ttsStageLanguage.trim() || "zh-CN",
    };
  }
  return {
    kind,
    model: draft.ttsStageModel.trim(),
    voice: draft.ttsStageVoice.trim(),
    language: draft.ttsStageLanguage.trim(),
  };
}

function resolveDefaultCloudProvider(
  saved: VoiceSettingsFullView,
  draft: VoiceSettingsDraft,
): VoiceProviderId {
  if (draft.sttKind === "deepgram" || draft.ttsKind === "deepgram") return "deepgram";
  if (draft.sttKind === "volcengine" || draft.ttsKind === "volcengine") return "volcengine";
  return saved.defaultProvider === "deepgram" ? "deepgram" : "volcengine";
}

export function buildVoiceSettingsPayload(
  saved: VoiceSettingsFullView,
  draft: VoiceSettingsDraft,
  removals: VoiceKeyRemovalFlags,
): Record<string, unknown> {
  const defaultProvider = resolveDefaultCloudProvider(saved, draft);
  const switchedCloudPair =
    defaultProvider !== saved.defaultProvider &&
    draft.sttKind === defaultProvider &&
    draft.ttsKind === defaultProvider;

  const effectiveSttKind: VoiceRouteKind = draft.localOnly ? "managed" : draft.sttKind;
  const effectiveTtsKind: VoiceRouteKind = draft.localOnly ? "managed" : draft.ttsKind;
  const parsedSilence = Number(draft.endSilenceMs.trim());
  const silenceMs = Number.isFinite(parsedSilence)
    ? Math.round(parsedSilence)
    : VOICE_DEFAULT_END_SILENCE_MS;

  const sendTranscribeNotes =
    Boolean(saved.capabilities?.voiceTranscription) &&
    (draft.transcribeNotes || saved.routing?.transcribeNotes !== undefined);

  const isGeminiUnifiedRoute =
    !draft.localOnly && effectiveSttKind === "gemini" && effectiveTtsKind === "gemini";
  const resolvedRealtimeMode: VoiceRealtimeMode = isGeminiUnifiedRoute
    ? draft.realtimeMode === "live"
      ? "live"
      : "auto"
    : draft.realtimeMode === "live"
      ? "auto"
      : draft.realtimeMode;

  return {
    enabled: draft.enabled,
    realtimeMode: resolvedRealtimeMode,
    defaultProvider,
    volcengineBaseUrl: draft.volcengineBaseUrl.trim() || VOLCENGINE_ORIGIN,
    volcengineSttUrl: draft.volcengineSttUrl.trim(),
    volcengineTtsUrl: draft.volcengineTtsUrl.trim(),
    volcengineSttResourceId: draft.volcengineSttResourceId.trim(),
    volcengineTtsResourceId: draft.volcengineTtsResourceId.trim(),
    deepgramBaseUrl: draft.deepgramBaseUrl.trim() || DEEPGRAM_ORIGIN,
    sttModel: switchedCloudPair ? draft.sttStageModel.trim() : saved.sttModel,
    ttsModel: switchedCloudPair ? draft.ttsStageModel.trim() : saved.ttsModel,
    voice: switchedCloudPair ? draft.ttsStageVoice.trim() : saved.voice,
    language: switchedCloudPair ? draft.sttStageLanguage.trim() : saved.language,
    narrationModel: draft.narrationModel.trim(),
    ...keyPatch("volcengineApiKey", draft.volcengineApiKey, removals.removeVolcengineKey),
    ...keyPatch("geminiApiKey", draft.geminiApiKey, removals.removeGeminiKey),
    ...keyPatch("deepgramApiKey", draft.deepgramApiKey, removals.removeDeepgramKey),
    interaction: {
      endSilenceMs: silenceMs,
      vad: draft.vad,
      allowInterrupt: draft.allowInterrupt,
      recoverNoise: draft.recoverNoise,
    },
    routing: {
      ...(sendTranscribeNotes ? { transcribeNotes: draft.transcribeNotes } : {}),
      localOnly: draft.localOnly,
      retention: draft.retention,
      stt: serializeSttStage(effectiveSttKind, draft, removals.removeSttCompatibleKey),
      tts: serializeTtsStage(effectiveTtsKind, draft, removals.removeTtsCompatibleKey),
    },
  };
}

const COMPARED_DRAFT_KEYS: readonly (keyof VoiceSettingsDraft)[] = [
  "enabled",
  "realtimeMode",
  "volcengineBaseUrl",
  "volcengineSttUrl",
  "volcengineTtsUrl",
  "volcengineSttResourceId",
  "volcengineTtsResourceId",
  "deepgramBaseUrl",
  "narrationModel",
  "transcribeNotes",
  "localOnly",
  "retention",
  "sttKind",
  "sttBaseUrl",
  "sttStageModel",
  "sttStageLanguage",
  "ttsKind",
  "ttsBaseUrl",
  "ttsStageModel",
  "ttsStageVoice",
  "ttsStageLanguage",
  "ttsStageFormat",
  "endSilenceMs",
  "vad",
  "allowInterrupt",
  "recoverNoise",
];

function isDraftModified(
  current: VoiceSettingsDraft,
  baseline: VoiceSettingsDraft,
  removals: VoiceKeyRemovalFlags,
): boolean {
  for (const prop of COMPARED_DRAFT_KEYS) {
    if (current[prop] !== baseline[prop]) return true;
  }
  const hasNewSecret =
    current.volcengineApiKey.trim().length > 0 ||
    current.geminiApiKey.trim().length > 0 ||
    current.deepgramApiKey.trim().length > 0 ||
    current.sttCompatibleApiKey.trim().length > 0 ||
    current.ttsCompatibleApiKey.trim().length > 0;
  if (hasNewSecret) return true;
  return Object.values(removals).some(Boolean);
}

function formatSizeLabel(bytes?: number): string {
  if (!bytes || !Number.isFinite(bytes) || bytes <= 0) return "0 MB";
  const gib = 1024 ** 3;
  if (bytes >= gib) return `${(bytes / gib).toFixed(1)} GB`;
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`;
}

type MicPermissionLevel = "granted" | "denied" | "prompt" | "unknown";

function useMicrophonePermissionStatus(enabled: boolean): MicPermissionLevel {
  const [level, setLevel] = useState<MicPermissionLevel>("unknown");

  useEffect(() => {
    if (!enabled || typeof navigator === "undefined" || !navigator.permissions?.query) {
      return undefined;
    }
    let mounted = true;
    navigator.permissions
      .query({ name: "microphone" as PermissionName })
      .then((permStatus) => {
        if (!mounted) return;
        const applyState = () => {
          if (!mounted) return;
          const st = permStatus.state;
          if (st === "granted" || st === "denied" || st === "prompt") {
            setLevel(st);
          }
        };
        applyState();
        permStatus.onchange = applyState;
      })
      .catch(() => undefined);

    return () => {
      mounted = false;
    };
  }, [enabled]);

  return level;
}

export interface VoiceSectionProps {
  api: WorkspaceApi | null;
  bridge?: Pick<HostBridge, "openExternalUrl"> | null;
  locale: Locale;
  isEnterprise: boolean;
}

export function VoiceSection({ api, bridge, locale, isEnterprise }: VoiceSectionProps) {
  const tv = useCallback((key: VoiceMessageKey) => tVoice(locale, key), [locale]);
  const tvv = useCallback(
    (key: VoiceMessageKey, vars: Record<string, string | number>) => tVoiceVars(locale, key, vars),
    [locale],
  );

  const [saved, setSaved] = useState<VoiceSettingsFullView | null>(null);
  const [draft, setDraft] = useState<VoiceSettingsDraft | null>(null);
  const [customSplitMode, setCustomSplitMode] = useState(false);
  const [removals, setRemovals] = useState<VoiceKeyRemovalFlags>(EMPTY_REMOVALS);
  const [ioBusy, setIoBusy] = useState<"load" | "save" | null>("load");
  const [saveFeedback, setSaveFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  // Legacy independent transcription fallback card
  const [legacyTr, setLegacyTr] = useState<TranscriptionSettingsView | null>(null);
  const [legacyTrExpanded, setLegacyTrExpanded] = useState(false);
  const [legacyTrApiKey, setLegacyTrApiKey] = useState("");
  const [legacyTrClearKey, setLegacyTrClearKey] = useState(false);
  const [legacyTrBusy, setLegacyTrBusy] = useState<"save" | "check" | null>(null);
  const [legacyTrMsg, setLegacyTrMsg] = useState<{ ok: boolean; text: string } | null>(null);

  // Connectivity checks and TTS audition playback
  const [checks, setChecks] = useState<{
    stt: VoiceCheckResultView | null;
    tts: VoiceCheckResultView | null;
  }>({ stt: null, tts: null });
  const [activeCheck, setActiveCheck] = useState<"stt" | "tts" | "both" | "preview" | null>(null);
  const [auditionPlaying, setAuditionPlaying] = useState(false);
  const [auditionError, setAuditionError] = useState("");
  const auditionElRef = useRef<HTMLAudioElement | null>(null);
  const auditionBlobUrlRef = useRef<string | null>(null);

  // Local managed speech runtimes
  const [localCatalog, setLocalCatalog] = useState<VoiceLocalModelsView | null>(null);
  const [catalogFetching, setCatalogFetching] = useState(false);
  const [pendingModelOp, setPendingModelOp] = useState<string | null>(null);
  const [modelOpError, setModelOpError] = useState("");

  // Client-local input mode and microphone checks
  const [deviceInputMode, setDeviceInputMode] = useState<VoiceInputMode>(() =>
    readVoiceInputModePreference(),
  );
  const micAssessment = useMemo(() => assessMicrophoneCapability(), []);
  const micPerm = useMicrophonePermissionStatus(micAssessment.canCapture);

  const haltAudition = useCallback(() => {
    const el = auditionElRef.current;
    if (el) {
      el.pause();
      el.src = "";
      auditionElRef.current = null;
    }
    const blobUrl = auditionBlobUrlRef.current;
    if (blobUrl) {
      URL.revokeObjectURL(blobUrl);
      auditionBlobUrlRef.current = null;
    }
    setAuditionPlaying(false);
  }, []);

  useEffect(() => () => haltAudition(), [haltAudition]);

  useEffect(
    () =>
      subscribeVoiceInputModePreference(() => {
        setDeviceInputMode(readVoiceInputModePreference());
      }),
    [],
  );

  const refreshLocalCatalog = useCallback(
    async (quiet = false) => {
      if (!api?.listVoiceLocalModels) return;
      if (!quiet) setCatalogFetching(true);
      try {
        const snapshot = await api.listVoiceLocalModels();
        setLocalCatalog(snapshot);
        setModelOpError("");
      } catch (err) {
        if (!quiet) {
          setModelOpError(err instanceof Error ? err.message : tv("secLoadModelsFailed"));
        }
      } finally {
        if (!quiet) setCatalogFetching(false);
      }
    },
    [api, tv],
  );

  const fetchSettings = useCallback(async () => {
    if (!api?.getVoiceSettings) {
      setIoBusy(null);
      return;
    }
    setIoBusy("load");
    setSaveFeedback(null);
    try {
      const [voiceView, trView] = await Promise.all([
        api.getVoiceSettings(),
        !isEnterprise
          ? (api.getTranscriptionSettings?.().catch(() => null) ?? Promise.resolve(null))
          : Promise.resolve(null),
      ]);
      setCustomSplitMode(false);
      setSaved(voiceView);
      setDraft(draftFromVoiceSettingsView(voiceView));
      setLegacyTr(trView);
      setChecks({ stt: null, tts: null });
      setAuditionError("");
    } catch (err) {
      setSaveFeedback({
        ok: false,
        text: err instanceof Error ? err.message : tv("secLoadFailed"),
      });
    } finally {
      setIoBusy(null);
    }
  }, [api, isEnterprise, tv]);

  useEffect(() => {
    void fetchSettings();
  }, [fetchSettings]);

  const lockedEnterprise = isEnterprise || saved?.workspaceScope === "enterprise";
  const localSectionVisible =
    !lockedEnterprise &&
    Boolean(saved?.capabilities?.managedModels) &&
    Boolean(draft && (draft.sttKind === "managed" || draft.ttsKind === "managed"));

  const activeLocalStages = useMemo<Array<"stt" | "tts" | "vad">>(() => {
    if (!localSectionVisible || !draft) return [];
    const stages: Array<"stt" | "tts" | "vad"> = [];
    if (draft.sttKind === "managed") stages.push("stt");
    if (draft.ttsKind === "managed") stages.push("tts");
    if (stages.length > 0 && draft.vad === "silero") stages.push("vad");
    return stages;
  }, [draft, localSectionVisible]);

  useEffect(() => {
    if (localSectionVisible) void refreshLocalCatalog();
  }, [localSectionVisible, refreshLocalCatalog]);

  const filteredModels = useMemo(() => {
    if (!localCatalog) return [];
    return localCatalog.models.filter((entry) => {
      const stage = entry.task ?? entry.stage;
      return stage ? activeLocalStages.includes(stage) : true;
    });
  }, [activeLocalStages, localCatalog]);

  const pollLocalProgress = filteredModels.some(
    (entry) =>
      entry.diskStatus === "downloading" ||
      entry.diskStatus === "verifying" ||
      entry.memoryStatus === "loading",
  );

  useEffect(() => {
    if (!localSectionVisible || !pollLocalProgress) return undefined;
    const handle = window.setInterval(() => void refreshLocalCatalog(true), 2000);
    return () => window.clearInterval(handle);
  }, [localSectionVisible, pollLocalProgress, refreshLocalCatalog]);

  const setRemovalFlag = <K extends keyof VoiceKeyRemovalFlags>(key: K, val: boolean) => {
    setRemovals((prev) => ({ ...prev, [key]: val }));
  };

  const renderInputModeRow = () => (
    <SettingsRow
      title={tv("secDeviceInputMode")}
      control={
        <Select
          aria-label={tv("secDeviceInputMode")}
          className="w-[170px]"
          align="end"
          value={deviceInputMode}
          onValueChange={(picked) => {
            const mode = picked as VoiceInputMode;
            setDeviceInputMode(mode);
            writeVoiceInputModePreference(mode);
          }}
          options={[
            { value: "open", label: tv("lvModeOpen") },
            { value: "hold", label: tv("lvModeHold") },
          ]}
        />
      }
    />
  );

  const renderMicEnvRow = () => {
    const warnTone = !micAssessment.canCapture || micPerm === "denied";
    const desc =
      micAssessment.status === "insecure_context"
        ? tv("secMicHttpsDesc")
        : micAssessment.status === "unsupported"
          ? tv("secMicUnsupportedDesc")
          : micPerm === "denied"
            ? tv("secMicDeniedDesc")
            : undefined;
    const badgeText =
      micAssessment.status === "insecure_context"
        ? tv("secMicHttpsBadge")
        : micAssessment.status === "unsupported"
          ? tv("secMicUnavailableBadge")
          : micPerm === "denied"
            ? tv("secMicDeniedBadge")
            : micPerm === "granted"
              ? tv("secMicReadyBadge")
              : tv("secMicSupportedBadge");

    return (
      <SettingsRow
        title={tv("secMicEnv")}
        description={desc}
        control={
          <Badge
            size="sm"
            tone={warnTone ? "warning" : "success"}
            icon={<Mic className="size-3" strokeWidth={1.75} />}
          >
            {badgeText}
          </Badge>
        }
      />
    );
  };

  if (!draft || !saved) {
    return (
      <div data-testid="settings-voice-notes-panel">
        <SettingsGroup>
          <div className="flex min-h-[72px] items-center justify-between gap-2 px-4 py-3 text-[13px] text-[var(--text-secondary)]">
            <span>
              {ioBusy === "load"
                ? tv("secLoading")
                : (saveFeedback?.text ?? tv("secLoadUnavailable"))}
            </span>
            {ioBusy !== "load" ? (
              <Button size="xs" variant="secondary" onClick={() => void fetchSettings()}>
                {tv("composerRetry")}
              </Button>
            ) : null}
          </div>
        </SettingsGroup>
      </div>
    );
  }

  // Enterprise workspaces expose only read-only policy and local client device settings.
  if (lockedEnterprise) {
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
          {renderInputModeRow()}
          {saved.interaction ? (
            <SettingsRow
              title={tv("secPauseAndVad")}
              description={tvv("secPauseAndVadDesc", {
                ms: saved.interaction.endSilenceMs,
                vad: saved.interaction.vad === "silero" ? tv("secVadSilero") : tv("secVadEnergy"),
              })}
            />
          ) : null}
          {renderMicEnvRow()}
        </SettingsGroup>
      </div>
    );
  }

  const baselineDraft = draftFromVoiceSettingsView(saved);

  const commitDraft = (next: VoiceSettingsDraft) => {
    setDraft(next);
    setSaveFeedback(null);
    setChecks({ stt: null, tts: null });
    setAuditionError("");
    haltAudition();
  };

  const patchField = <K extends keyof VoiceSettingsDraft>(
    field: K,
    value: VoiceSettingsDraft[K],
  ) => {
    commitDraft({ ...draft, [field]: value });
  };

  const applyRouteChoice = (kind: VoiceRouteKind, target: "stt" | "tts" | "both") => {
    const updated = selectVoiceProvider(draft, kind, target);
    if (updated.sttKind !== draft.sttKind) setRemovalFlag("removeSttCompatibleKey", false);
    if (updated.ttsKind !== draft.ttsKind) setRemovalFlag("removeTtsCompatibleKey", false);
    setCustomSplitMode(target !== "both");
    commitDraft(updated);
  };

  const silenceVal = Number(draft.endSilenceMs.trim());
  const silenceOutOfRange =
    !Number.isInteger(silenceVal) ||
    silenceVal < VOICE_MIN_END_SILENCE_MS ||
    silenceVal > VOICE_MAX_END_SILENCE_MS;

  const hasUnsavedChanges = isDraftModified(draft, baselineDraft, removals);

  const formatRouteKind = (kind: VoiceRouteKind): string => {
    const labels: Record<VoiceRouteKind, string> = {
      volcengine: "Volcengine",
      gemini: "Gemini Live Voice",
      deepgram: "Deepgram",
      compatible: tv("secRouteCompatible"),
      managed: tv("secRouteManaged"),
    };
    return labels[kind];
  };

  const formatDataLocation = (loc: VoiceDataLocation): string => {
    const labels: Record<VoiceDataLocation, string> = {
      local_managed: tv("secLocLocalManaged"),
      custom_compatible: tv("secLocCustomCompatible"),
      cloud: tv("secLocCloud"),
    };
    return labels[loc];
  };

  const activeProvider: ProviderSelection = customSplitMode ? "custom" : voiceProviderChoice(draft);
  const isUnifiedCloud = activeProvider !== "custom" && activeProvider !== "managed";
  const cloudCheckScope: "stt" | "both" = draft.transcribeNotes && !draft.enabled ? "stt" : "both";
  const primaryCheckScope = isUnifiedCloud ? cloudCheckScope : "tts";
  const hasUnifiedNotes = Boolean(saved.capabilities?.voiceTranscription);
  const effStt = saved.effectiveRoute?.stt;
  const effTts = saved.effectiveRoute?.tts;
  const sameCloudBackend =
    Boolean(effStt && effTts) &&
    effStt?.dataLocation === "cloud" &&
    effStt?.kind === effTts?.kind;

  const sttCompatHasKey = Boolean(
    saved.routing?.stt.apiKeyConfigured ??
      saved.routing?.stt.hasApiKey ??
      saved.providers?.compatible?.stt?.configured,
  );
  const ttsCompatHasKey = Boolean(
    saved.routing?.tts.apiKeyConfigured ??
      saved.routing?.tts.hasApiKey ??
      saved.providers?.compatible?.tts?.configured,
  );
  const sttCompatSuffix =
    saved.routing?.stt.apiKeySuffix ?? saved.providers?.compatible?.stt?.apiKeySuffix ?? "";
  const ttsCompatSuffix =
    saved.routing?.tts.apiKeySuffix ?? saved.providers?.compatible?.tts?.apiKeySuffix ?? "";

  const localTtsEntry = localCatalog?.models.find(
    (entry) =>
      (entry.task ?? entry.stage) === "tts" &&
      entry.id === (draft.ttsStageModel || MANAGED_DEFAULT_TTS),
  );
  const catalogVoices = localTtsEntry?.voices?.filter((v) => VALID_MANAGED_VOICE_IDS.has(v.id));
  const localTtsVoices =
    catalogVoices && catalogVoices.length > 0 ? catalogVoices : MANAGED_KOKORO_VOICES;

  const persistSettings = async () => {
    if (!api?.putVoiceSettings || silenceOutOfRange) return;
    setIoBusy("save");
    setSaveFeedback(null);
    try {
      const body = buildVoiceSettingsPayload(saved, draft, removals);
      const nextSaved = await api.putVoiceSettings(body);
      setSaved(nextSaved);
      setDraft(draftFromVoiceSettingsView(nextSaved));
      setRemovals(EMPTY_REMOVALS);
      setChecks({ stt: null, tts: null });
      setAuditionError("");
      setSaveFeedback({ ok: true, text: tv("secSaved") });
      if (typeof window !== "undefined") {
        window.dispatchEvent(new Event("botseat:voice-settings-updated"));
      }
    } catch (err) {
      setSaveFeedback({
        ok: false,
        text: err instanceof Error ? err.message : tv("secSaveFailed"),
      });
    } finally {
      setIoBusy(null);
    }
  };

  const probeSingleStage = async (stage: "stt" | "tts"): Promise<VoiceCheckResultView> => {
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

  const executeStageProbe = async (scope: "stt" | "tts" | "both") => {
    setActiveCheck(scope);
    setChecks((prev) => ({
      stt: scope !== "tts" ? null : prev.stt,
      tts: scope !== "stt" ? null : prev.tts,
    }));
    if (scope !== "stt") setAuditionError("");

    try {
      const [sttResult, ttsResult] = await Promise.all([
        scope !== "tts" ? probeSingleStage("stt") : Promise.resolve(null),
        scope !== "stt" ? probeSingleStage("tts") : Promise.resolve(null),
      ]);
      setChecks((prev) => ({
        stt: sttResult ?? prev.stt,
        tts: ttsResult ?? prev.tts,
      }));
    } finally {
      setActiveCheck(null);
    }
  };

  const toggleVoiceAudition = async () => {
    if (auditionPlaying) {
      haltAudition();
      return;
    }
    if (!api?.previewVoiceTts) return;
    setActiveCheck("preview");
    setAuditionError("");
    try {
      const audioBlob = await api.previewVoiceTts();
      haltAudition();
      const objectUrl = URL.createObjectURL(audioBlob);
      auditionBlobUrlRef.current = objectUrl;
      const player = new Audio(objectUrl);
      auditionElRef.current = player;
      player.onended = () => haltAudition();
      player.onerror = () => {
        haltAudition();
        setAuditionError(tv("secPreviewPlayFailed"));
      };
      setAuditionPlaying(true);
      await player.play();
    } catch (err) {
      haltAudition();
      setAuditionError(err instanceof Error ? err.message : tv("secPreviewFailed"));
    } finally {
      setActiveCheck(null);
    }
  };

  const dispatchLocalModelOp = async (modelId: string, action: VoiceLocalModelAction) => {
    if (!api?.runVoiceLocalModelAction) return;
    setPendingModelOp(`${modelId}:${action}`);
    setModelOpError("");
    try {
      await api.runVoiceLocalModelAction({ modelId, action });
      await refreshLocalCatalog(true);
    } catch (err) {
      setModelOpError(err instanceof Error ? err.message : tv("secModelUpdateFailed"));
    } finally {
      setPendingModelOp(null);
    }
  };

  const saveLegacyTranscription = async () => {
    if (!api?.putTranscriptionSettings || !legacyTr) return;
    setLegacyTrBusy("save");
    setLegacyTrMsg(null);
    try {
      const updated = await api.putTranscriptionSettings({
        enabled: legacyTr.enabled,
        provider: legacyTr.provider,
        baseUrl: legacyTr.baseUrl,
        model: legacyTr.model,
        language: legacyTr.language,
        apiKey: legacyTrApiKey.trim() || undefined,
        clearApiKey: legacyTrClearKey,
      });
      setLegacyTr(updated);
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

  const renderCloudKeyRow = (provider: CloudSpeechProvider) => {
    const providerTitle = formatRouteKind(provider);
    const configured = hasSavedProviderKey(saved, provider);
    const suffix = saved.providers?.[provider]?.apiKeySuffix ?? "";
    const draftKeyField = `${provider}ApiKey` as const;
    const removalKey: keyof VoiceKeyRemovalFlags =
      provider === "volcengine"
        ? "removeVolcengineKey"
        : provider === "deepgram"
          ? "removeDeepgramKey"
          : "removeGeminiKey";
    const markedForRemoval = removals[removalKey];

    return (
      <SettingsRow
        title={tvv("secProviderApiKey", { label: providerTitle })}
        description={
          <div className="space-y-0.5">
            <VoiceKeyLink provider={provider} locale={locale} bridge={bridge} />
            {markedForRemoval ? (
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
              aria-label={tvv("secProviderApiKey", { label: providerTitle })}
              value={draft[draftKeyField]}
              placeholder={configured ? `••••${suffix}` : tv("secApiKeyPlaceholder")}
              onChange={(ev) => {
                patchField(draftKeyField, ev.target.value);
                if (ev.target.value.trim()) setRemovalFlag(removalKey, false);
              }}
              className="bs-settings-input w-[210px]"
            />
            {configured ? (
              <Button
                size="xs"
                variant="secondary"
                onClick={() => setRemovalFlag(removalKey, !markedForRemoval)}
              >
                {markedForRemoval ? tv("secUndoDelete") : tv("secDeleteKey")}
              </Button>
            ) : null}
          </div>
        }
      />
    );
  };

  const renderProbeStatus = (result: VoiceCheckResultView | null) => {
    if (hasUnsavedChanges) {
      return (
        <span className="text-[11.5px] text-[var(--text-tertiary)]">
          {tv("secSaveBeforeTest")}
        </span>
      );
    }
    if (!result) {
      return (
        <span className="text-[11.5px] text-[var(--text-tertiary)]">{tv("secNotTested")}</span>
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

  const renderUnifiedProbeStatus = () => {
    if (cloudCheckScope === "stt") return renderProbeStatus(checks.stt);
    const { stt, tts } = checks;
    if (!stt || !tts) return renderProbeStatus(null);
    if (!stt.ok) return renderProbeStatus(stt);
    if (!tts.ok) return renderProbeStatus(tts);
    const slowest = stt.latencyMs >= tts.latencyMs ? stt : tts;
    return renderProbeStatus(slowest);
  };

  const availableRouteKinds: VoiceRouteKind[] = saved.capabilities?.managedModels
    ? ["volcengine", "deepgram", "gemini", "compatible", "managed"]
    : ["volcengine", "deepgram", "gemini", "compatible"];

  const notesToggleRow = hasUnifiedNotes ? (
    <SettingsRow
      title={tv("secEnableTranscription")}
      description={tvv("secTranscriptionDesc", { provider: formatRouteKind(draft.sttKind) })}
      control={
        <Switch
          ariaLabel={tv("secEnableTranscription")}
          checked={draft.transcribeNotes}
          onCheckedChange={(checked) => patchField("transcribeNotes", checked)}
        />
      }
    />
  ) : null;

  const formatDiskStatus = (state: VoiceLocalModelView["diskStatus"]): string => {
    const map: Record<VoiceLocalModelView["diskStatus"], VoiceMessageKey> = {
      not_installed: "secDiskNotInstalled",
      downloading: "secDiskDownloading",
      verifying: "secDiskVerifying",
      installed: "secDiskInstalled",
      failed: "secDiskFailed",
    };
    return tv(map[state]);
  };

  const formatMemoryStatus = (state?: VoiceLocalModelView["memoryStatus"]): string => {
    if (state === "loading") return tv("secMemLoading");
    if (state === "ready") return tv("secMemReady");
    if (state === "failed") return tv("secMemFailed");
    return tv("secMemUnloaded");
  };

  const renderLegacyCard =
    Boolean(legacyTr?.enabled) && saved.routing?.transcribeNotes === undefined;

  const isGeminiLiveAuto = !draft.localOnly && activeProvider === "gemini";
  const effectiveRealtimeSelectValue: VoiceRealtimeMode =
    draft.realtimeMode === "live" ? "auto" : draft.realtimeMode;

  const previewDisabled =
    hasUnsavedChanges || Boolean(ioBusy) || (activeCheck !== null && !auditionPlaying);

  return (
    <div data-testid="settings-voice-notes-panel">
      {renderLegacyCard && legacyTr ? (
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
                  onClick={() => setLegacyTrExpanded((prev) => !prev)}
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
                      onChange={(ev) => setLegacyTr({ ...legacyTr, baseUrl: ev.target.value })}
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
                    onChange={(ev) => setLegacyTr({ ...legacyTr, model: ev.target.value })}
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
                      onChange={(ev) => {
                        setLegacyTrApiKey(ev.target.value);
                        if (ev.target.value.trim()) setLegacyTrClearKey(false);
                      }}
                    />
                    {legacyTr.hasApiKey ? (
                      <Button
                        size="xs"
                        variant="secondary"
                        onClick={() => setLegacyTrClearKey((prev) => !prev)}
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
                  onClick={() => void saveLegacyTranscription()}
                >
                  {tv("secSave")}
                </Button>
              </div>
            </>
          ) : null}
        </SettingsGroup>
      ) : null}

      <fieldset disabled={Boolean(ioBusy)} className="min-w-0">
        <SettingsGroup>
          <SettingsRow
            title={tv("secEnableRealtime")}
            control={
              <Switch
                ariaLabel={tv("secEnableRealtime")}
                checked={draft.enabled}
                onCheckedChange={(checked) => patchField("enabled", checked)}
              />
            }
          />
          <SettingsRow
            title={tv("secVoiceProvider")}
            control={
              <Select
                aria-label={tv("secVoiceProvider")}
                disabled={draft.localOnly}
                className="w-[200px]"
                align="end"
                value={activeProvider}
                onValueChange={(val) => {
                  if (val === "custom") setCustomSplitMode(true);
                  else applyRouteChoice(val as VoiceRouteKind, "both");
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
          {isUnifiedCloud ? renderCloudKeyRow(activeProvider) : null}
          <SettingsRow
            title={tv("secRealtimeMode")}
            control={
              isGeminiLiveAuto ? (
                <Badge size="sm" tone="success">
                  {tv("secModeGeminiLiveAuto")}
                </Badge>
              ) : (
                <Select
                  aria-label={tv("secRealtimeMode")}
                  className="w-[170px]"
                  align="end"
                  value={effectiveRealtimeSelectValue}
                  onValueChange={(next) => patchField("realtimeMode", next as VoiceRealtimeMode)}
                  options={[
                    { value: "auto", label: tv("secModeAuto") },
                    { value: "cascaded", label: tv("secModeCascaded") },
                    { value: "classic", label: tv("secModeClassic") },
                  ]}
                />
              )
            }
          />
          {activeProvider !== "custom" ? notesToggleRow : null}

          <details className="border-t border-[var(--border-hairline)] px-4 py-2.5 text-[12px] text-[var(--text-secondary)]">
            <summary className="cursor-pointer select-none">{tv("secPrivacySummary")}</summary>
            {sameCloudBackend && effStt ? (
              <p className="mt-2 text-[var(--text-primary)]">
                {`${formatRouteKind(effStt.kind)} · ${formatDataLocation(effStt.dataLocation)}`}
              </p>
            ) : (
              <div className="mt-2 flex flex-wrap gap-x-4 text-[var(--text-primary)]">
                <span>
                  STT:{" "}
                  {effStt
                    ? formatDataLocation(effStt.dataLocation)
                    : formatRouteKind(baselineDraft.sttKind)}
                </span>
                <span>
                  TTS:{" "}
                  {effTts
                    ? formatDataLocation(effTts.dataLocation)
                    : formatRouteKind(baselineDraft.ttsKind)}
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
                  onCheckedChange={(checked) => patchField("localOnly", checked)}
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

        {!isUnifiedCloud ? (
          <>
            <SectionLabel>{tv("secSttHeading")}</SectionLabel>
            <SettingsGroup>
              {activeProvider === "custom" ? (
                <SettingsRow
                  title={tv("secSttProvider")}
                  control={
                    <Select
                      aria-label={tv("secSttProvider")}
                      disabled={draft.localOnly}
                      className="w-[200px]"
                      align="end"
                      value={draft.sttKind}
                      onValueChange={(next) => applyRouteChoice(next as VoiceRouteKind, "stt")}
                      options={availableRouteKinds.map((opt) => ({
                        value: opt,
                        label: formatRouteKind(opt),
                      }))}
                    />
                  }
                />
              ) : null}
              {activeProvider === "custom" ? notesToggleRow : null}

              {draft.sttKind === "managed" ? (
                <SettingsRow
                  title={tv("secSttModel")}
                  control={
                    <Select
                      aria-label={tv("secSttModel")}
                      className="w-[240px]"
                      align="end"
                      value={draft.sttStageModel || MANAGED_DEFAULT_STT}
                      onValueChange={(next) => patchField("sttStageModel", next)}
                      searchable
                      searchPlaceholder={tv("pickerSearchPlaceholder")}
                      emptyText={tv("pickerNoMatch")}
                      options={LOCAL_STT_CATALOG.map((item) => ({
                        value: item.id,
                        label: item.label,
                        keywords: item.id,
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
                            onChange={(ev) => patchField("sttBaseUrl", ev.target.value)}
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
                                sttCompatHasKey ? `••••${sttCompatSuffix}` : tv("secOptional")
                              }
                              onChange={(ev) => {
                                patchField("sttCompatibleApiKey", ev.target.value);
                                if (ev.target.value.trim()) {
                                  setRemovalFlag("removeSttCompatibleKey", false);
                                }
                              }}
                            />
                            {sttCompatHasKey ? (
                              <Button
                                size="xs"
                                variant="secondary"
                                onClick={() =>
                                  setRemovalFlag(
                                    "removeSttCompatibleKey",
                                    !removals.removeSttCompatibleKey,
                                  )
                                }
                              >
                                {removals.removeSttCompatibleKey
                                  ? tv("secUndo")
                                  : tv("secDeleteKey")}
                              </Button>
                            ) : null}
                          </div>
                        }
                      />
                    </>
                  ) : (
                    renderCloudKeyRow(draft.sttKind)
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
                            : CLOUD_PROVIDER_PRESETS[draft.sttKind].sttModel || tv("secModeAuto")
                        }
                        onChange={(ev) => patchField("sttStageModel", ev.target.value)}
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
                        : CLOUD_PROVIDER_PRESETS[draft.sttKind].language || tv("secModeAuto")
                    }
                    onChange={(ev) => patchField("sttStageLanguage", ev.target.value)}
                  />
                }
              />
              <SettingsRow
                title={tv("secTestSttTitle")}
                description={renderProbeStatus(checks.stt)}
                control={
                  <Button
                    size="xs"
                    variant="secondary"
                    disabled={hasUnsavedChanges || Boolean(ioBusy) || activeCheck !== null}
                    loading={activeCheck === "stt"}
                    onClick={() => void executeStageProbe("stt")}
                  >
                    {tv("secTestSttBtn")}
                  </Button>
                }
              />
            </SettingsGroup>
          </>
        ) : null}

        {!isUnifiedCloud ? <SectionLabel>{tv("secTtsHeading")}</SectionLabel> : null}
        <SettingsGroup className={isUnifiedCloud ? "mt-4" : undefined}>
          {!isUnifiedCloud && activeProvider === "custom" ? (
            <SettingsRow
              title={tv("secTtsProvider")}
              control={
                <Select
                  aria-label={tv("secTtsProvider")}
                  disabled={draft.localOnly}
                  className="w-[200px]"
                  align="end"
                  value={draft.ttsKind}
                  onValueChange={(next) => applyRouteChoice(next as VoiceRouteKind, "tts")}
                  options={availableRouteKinds.map((opt) => ({
                    value: opt,
                    label: formatRouteKind(opt),
                  }))}
                />
              }
            />
          ) : null}

          {!isUnifiedCloud && draft.ttsKind === "managed" ? (
            <SettingsRow
              title={tv("secTtsModel")}
              control={
                <Select
                  aria-label={tv("secTtsModel")}
                  className="w-[240px]"
                  align="end"
                  value={draft.ttsStageModel || MANAGED_DEFAULT_TTS}
                  onValueChange={(next) => patchField("ttsStageModel", next)}
                  searchable
                  searchPlaceholder={tv("pickerSearchPlaceholder")}
                  emptyText={tv("pickerNoMatch")}
                  options={LOCAL_TTS_CATALOG.map((item) => ({
                    value: item.id,
                    label: item.label,
                    keywords: item.id,
                  }))}
                />
              }
            />
          ) : null}

          {!isUnifiedCloud && draft.ttsKind === "compatible" ? (
            <>
              <SettingsRow
                title="TTS Base URL"
                control={
                  <input
                    aria-label="TTS Base URL"
                    className="bs-settings-input w-[240px]"
                    value={draft.ttsBaseUrl}
                    placeholder="http://tts:8000/v1"
                    onChange={(ev) => patchField("ttsBaseUrl", ev.target.value)}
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
                        ttsCompatHasKey ? `••••${ttsCompatSuffix}` : tv("secOptional")
                      }
                      onChange={(ev) => {
                        patchField("ttsCompatibleApiKey", ev.target.value);
                        if (ev.target.value.trim()) {
                          setRemovalFlag("removeTtsCompatibleKey", false);
                        }
                      }}
                    />
                    {ttsCompatHasKey ? (
                      <Button
                        size="xs"
                        variant="secondary"
                        onClick={() =>
                          setRemovalFlag(
                            "removeTtsCompatibleKey",
                            !removals.removeTtsCompatibleKey,
                          )
                        }
                      >
                        {removals.removeTtsCompatibleKey ? tv("secUndo") : tv("secDeleteKey")}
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
                    onValueChange={(next) =>
                      patchField("ttsStageFormat", next as VoiceCompatibleTtsFormat)
                    }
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
                    onChange={(ev) => patchField("ttsStageModel", ev.target.value)}
                  />
                }
              />
            </>
          ) : null}

          {!isUnifiedCloud &&
          draft.ttsKind !== "managed" &&
          draft.ttsKind !== "compatible" &&
          draft.ttsKind !== draft.sttKind
            ? renderCloudKeyRow(draft.ttsKind)
            : null}

          <SettingsRow
            title={tv("pickerDefaultVoice")}
            control={
              draft.ttsKind === "volcengine" ? (
                <VolcengineVoiceSelect
                  value={draft.ttsStageVoice}
                  defaultVoiceId={CLOUD_PROVIDER_PRESETS.volcengine.voice}
                  locale={locale}
                  onChange={(next) => patchField("ttsStageVoice", next)}
                />
              ) : draft.ttsKind === "deepgram" || draft.ttsKind === "gemini" ? (
                <ProviderVoiceSelect
                  value={draft.ttsStageVoice}
                  defaultVoiceId={CLOUD_PROVIDER_PRESETS[draft.ttsKind].voice}
                  voices={draft.ttsKind === "gemini" ? GEMINI_VOICES : DEEPGRAM_VOICES}
                  locale={locale}
                  onChange={(next) => patchField("ttsStageVoice", next)}
                />
              ) : draft.ttsKind === "managed" ? (
                <ProviderVoiceSelect
                  allowAutomatic={false}
                  value={draft.ttsStageVoice || MANAGED_DEFAULT_VOICE}
                  defaultVoiceId={MANAGED_DEFAULT_VOICE}
                  voices={localTtsVoices}
                  locale={locale}
                  onChange={(next) => patchField("ttsStageVoice", next)}
                />
              ) : (
                <input
                  aria-label={tv("pickerDefaultVoice")}
                  className="bs-settings-input w-[240px]"
                  value={draft.ttsStageVoice}
                  placeholder="default"
                  onChange={(ev) => patchField("ttsStageVoice", ev.target.value)}
                />
              )
            }
          />

          <SettingsRow
            title={isUnifiedCloud ? tv("secConnTestTitle") : tv("secTtsTestTitle")}
            description={
              <div className="space-y-0.5">
                <div>
                  {isUnifiedCloud ? renderUnifiedProbeStatus() : renderProbeStatus(checks.tts)}
                </div>
                {auditionError ? (
                  <div className="text-[11.5px] text-[var(--status-danger-fg)]">
                    {auditionError}
                  </div>
                ) : null}
              </div>
            }
            control={
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="xs"
                  variant="secondary"
                  disabled={hasUnsavedChanges || Boolean(ioBusy) || activeCheck !== null}
                  loading={activeCheck === primaryCheckScope}
                  onClick={() => void executeStageProbe(primaryCheckScope)}
                >
                  {isUnifiedCloud ? tv("secConnTestBtn") : tv("secTtsTestBtn")}
                </Button>
                <Button
                  size="xs"
                  variant="secondary"
                  disabled={previewDisabled}
                  loading={activeCheck === "preview"}
                  leftIcon={
                    auditionPlaying ? <Square className="size-3" /> : <Play className="size-3" />
                  }
                  onClick={() => void toggleVoiceAudition()}
                >
                  {auditionPlaying ? tv("secStopPreview") : tv("secPreviewVoice")}
                </Button>
              </div>
            }
          />
        </SettingsGroup>

        {localSectionVisible ? (
          <>
            <SectionLabel>{tv("secLocalModelsHeading")}</SectionLabel>
            <SettingsGroup>
              <SettingsRow
                title={tv("secLocalRuntimeTitle")}
                description={
                  localCatalog && !localCatalog.available
                    ? localCatalog.error || tv("secLocalNotRunning")
                    : undefined
                }
                control={
                  <div className="flex items-center gap-2">
                    <Badge
                      size="sm"
                      tone={
                        localCatalog?.health === "ready"
                          ? "success"
                          : localCatalog?.health === "degraded"
                            ? "warning"
                            : "neutral"
                      }
                      icon={<HardDrive className="size-3" />}
                    >
                      {catalogFetching
                        ? tv("secLoadingShort")
                        : localCatalog?.health === "ready"
                          ? tv("secMicReadyBadge")
                          : localCatalog?.health === "degraded"
                            ? tv("secDegraded")
                            : tv("secMicUnavailableBadge")}
                    </Badge>
                    <Button
                      size="xs"
                      variant="secondary"
                      disabled={catalogFetching}
                      leftIcon={
                        <RefreshCw
                          className={`size-3 ${catalogFetching ? "animate-spin" : ""}`}
                        />
                      }
                      onClick={() => void refreshLocalCatalog()}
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
                    onValueChange={(next) => patchField("retention", next as VoiceModelRetention)}
                    options={[
                      { value: "release", label: tv("secRetentionRelease") },
                      { value: "balanced", label: tv("secRetentionBalanced") },
                      { value: "resident", label: tv("secRetentionResident") },
                    ]}
                  />
                }
              />
              {modelOpError ? (
                <div className="border-t border-[var(--border-hairline)] px-4 py-2 text-[12px] text-[var(--status-danger-fg)]">
                  {modelOpError}
                </div>
              ) : null}
              {filteredModels.map((item) => {
                const title = item.displayName || item.name || item.id;
                const roleTag = (item.task || item.stage || "stt").toUpperCase();
                const pct =
                  item.sizeBytes && item.sizeBytes > 0
                    ? Math.min(100, Math.round(((item.downloadedBytes ?? 0) / item.sizeBytes) * 100))
                    : 0;
                const opRunning = pendingModelOp?.startsWith(`${item.id}:`) ?? false;
                const inTransfer =
                  item.diskStatus === "downloading" || item.diskStatus === "verifying";
                const needsDownload =
                  item.diskStatus === "not_installed" || item.diskStatus === "failed";
                const canWarm =
                  item.diskStatus === "installed" &&
                  (item.memoryStatus === "unloaded" || item.memoryStatus === "failed");
                const canUnload =
                  item.diskStatus === "installed" && item.memoryStatus === "ready";
                const leased = Boolean(item.activeLeases && item.activeLeases > 0);

                return (
                  <div
                    key={item.id}
                    className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--border-hairline)] px-4 py-3"
                  >
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-[13px] font-medium text-[var(--text-primary)]">
                          {title}
                        </span>
                        <Badge size="sm" tone="neutral">
                          {roleTag}
                        </Badge>
                        {item.sizeBytes ? (
                          <span className="text-[11px] text-[var(--text-tertiary)]">
                            {formatSizeLabel(item.sizeBytes)}
                          </span>
                        ) : null}
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--text-secondary)]">
                        <span>{formatDiskStatus(item.diskStatus)}</span>
                        <span>·</span>
                        <span>{formatMemoryStatus(item.memoryStatus)}</span>
                        {leased ? (
                          <>
                            <span>·</span>
                            <span>{tvv("secActiveLeases", { count: item.activeLeases! })}</span>
                          </>
                        ) : null}
                      </div>
                      {inTransfer ? (
                        <div className="text-[11px] text-[var(--text-tertiary)]">
                          {item.diskStatus === "verifying"
                            ? tv("secVerifyingEllipsis")
                            : `${pct}%`}
                        </div>
                      ) : null}
                      {item.error ? (
                        <div className="text-[11px] text-[var(--status-danger-fg)]">
                          {item.error}
                        </div>
                      ) : null}
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {needsDownload ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={opRunning}
                          leftIcon={<Download className="size-3" />}
                          onClick={() => void dispatchLocalModelOp(item.id, "download")}
                        >
                          {item.diskStatus === "failed" ? tv("composerRetry") : tv("secDownload")}
                        </Button>
                      ) : null}
                      {inTransfer ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={opRunning}
                          leftIcon={<X className="size-3" />}
                          onClick={() => void dispatchLocalModelOp(item.id, "cancel")}
                        >
                          {tv("lvCancel")}
                        </Button>
                      ) : null}
                      {canWarm ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={opRunning}
                          onClick={() => void dispatchLocalModelOp(item.id, "warm")}
                        >
                          {tv("secWarmUp")}
                        </Button>
                      ) : null}
                      {canUnload ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={opRunning || leased}
                          onClick={() => void dispatchLocalModelOp(item.id, "unload")}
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

        <SectionLabel>{tv("secInteractionHeading")}</SectionLabel>
        <SettingsGroup>
          {renderInputModeRow()}

          <SettingsRow
            title={tv("secPauseBeforeSend")}
            description={
              silenceOutOfRange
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
                  const active = draft.endSilenceMs.trim() === String(ms);
                  return (
                    <button
                      key={ms}
                      type="button"
                      onClick={() => patchField("endSilenceMs", String(ms))}
                      className={`h-7 rounded-[8px] px-2 text-[11.5px] font-medium transition-colors ${
                        active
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
                    onChange={(ev) => patchField("endSilenceMs", ev.target.value)}
                    className={`bs-settings-input w-[74px] text-right tabular-nums ${
                      silenceOutOfRange ? "border-[var(--status-danger-fg)]" : ""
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
                onValueChange={(next) => patchField("vad", next as VoiceVadMode)}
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
                onCheckedChange={(checked) => patchField("allowInterrupt", checked)}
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
                onCheckedChange={(checked) => patchField("recoverNoise", checked)}
              />
            }
          />
        </SettingsGroup>

        <div className="mt-4 flex flex-wrap items-center justify-end gap-2 px-1">
          {saveFeedback ? (
            <span
              role={saveFeedback.ok ? "status" : "alert"}
              className={`mr-auto text-[12px] ${
                saveFeedback.ok
                  ? "text-[var(--status-success-fg)]"
                  : "text-[var(--status-danger-fg)]"
              }`}
            >
              {saveFeedback.text}
            </span>
          ) : hasUnsavedChanges ? (
            <span className="mr-auto text-[12px] text-[var(--text-tertiary)]">
              {tv("secUnsavedChanges")}
            </span>
          ) : null}
          <Button
            size="sm"
            variant="primary"
            disabled={!hasUnsavedChanges || Boolean(ioBusy) || silenceOutOfRange}
            loading={ioBusy === "save"}
            onClick={() => void persistSettings()}
          >
            {tv("secSaveVoiceSettings")}
          </Button>
        </div>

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
                    onChange={(ev) => patchField("narrationModel", ev.target.value)}
                  />
                }
              />
              {draft.sttKind === "volcengine" || draft.ttsKind === "volcengine" ? (
                <>
                  {(
                    [
                      ["volcengineBaseUrl", "Base URL", VOLCENGINE_ORIGIN],
                      ["volcengineSttUrl", "STT WebSocket URL", tv("secOptionalCustomUrl")],
                      ["volcengineTtsUrl", "TTS WebSocket URL", tv("secOptionalCustomUrl")],
                      ["volcengineSttResourceId", "STT Resource ID", "volc.seedasr.sauc.duration"],
                      ["volcengineTtsResourceId", "TTS Resource ID", "seed-tts-2.0"],
                    ] as const
                  ).map(([fieldKey, title, placeholder]) => (
                    <SettingsRow
                      key={fieldKey}
                      title={title}
                      control={
                        <input
                          aria-label={title}
                          className="bs-settings-input w-[240px]"
                          value={draft[fieldKey]}
                          placeholder={placeholder}
                          onChange={(ev) => patchField(fieldKey, ev.target.value)}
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
                      placeholder={DEEPGRAM_ORIGIN}
                      onChange={(ev) => patchField("deepgramBaseUrl", ev.target.value)}
                    />
                  }
                />
              ) : null}
              {renderMicEnvRow()}
            </SettingsGroup>
          </div>
        </details>
      </fieldset>
    </div>
  );
}
