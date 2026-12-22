import { useEffect, useMemo, useState } from "react";
import { ChevronDown, Download, Play, Trash2 } from "lucide-react";
import { Badge, Banner, Button, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import type { Locale } from "../../lib/theme";
import type {
  TranscriptionProviderKind,
  TranscriptionSettingsView,
  VoiceCheckResultView,
  VoiceLocalModelItem,
  VoiceModelRetention,
  VoiceRouteKind,
  VoiceSettingsFullView,
  VoiceVadMode,
} from "../../lib/types";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";

const VOICE_INPUT_MODE_KEY = "botseat:voice-input-mode";

function formatBytesMb(bytes?: number): string {
  if (!bytes || !Number.isFinite(bytes)) return "";
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`;
}

export interface VoiceSectionProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
}

export function VoiceSection({ api, locale, isEnterprise }: VoiceSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const audioFormat = useMemo(() => detectPreferredAudioFormat(), []);

  // Transcription (Voice notes)
  const [tr, setTr] = useState<TranscriptionSettingsView | null>(null);
  const [trExpanded, setTrExpanded] = useState(false);
  const [trApiKey, setTrApiKey] = useState("");
  const [trClearKey, setTrClearKey] = useState(false);
  const [trBusy, setTrBusy] = useState<"save" | "check" | null>(null);
  const [trFeedback, setTrFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  // Local device voice input mode
  const [inputMode, setInputMode] = useState<"auto" | "push_to_talk">(() => {
    try {
      return localStorage.getItem(VOICE_INPUT_MODE_KEY) === "push_to_talk"
        ? "push_to_talk"
        : "auto";
    } catch {
      return "auto";
    }
  });

  // Realtime Voice
  const [voice, setVoice] = useState<VoiceSettingsFullView | null>(null);
  const [volcKey, setVolcKey] = useState("");
  const [geminiKey, setGeminiKey] = useState("");
  const [deepgramKey, setDeepgramKey] = useState("");
  const [voiceBusy, setVoiceBusy] = useState<"save" | "stt" | "tts" | null>(null);
  const [voiceFeedback, setVoiceFeedback] = useState<{ ok: boolean; text: string } | null>(null);
  const [sttCheck, setSttCheck] = useState<VoiceCheckResultView | null>(null);
  const [ttsCheck, setTtsCheck] = useState<VoiceCheckResultView | null>(null);

  // Managed Local Models
  const [localModels, setLocalModels] = useState<VoiceLocalModelItem[]>([]);
  const [modelBusyId, setModelBusyId] = useState<string | null>(null);

  useEffect(() => {
    if (!api) return;
    let active = true;
    const load = async () => {
      const [trRes, voiceRes, modelsRes] = await Promise.all([
        api.getTranscriptionSettings?.().catch(() => null) ?? Promise.resolve(null),
        api.getVoiceSettings?.().catch(() => null) ?? Promise.resolve(null),
        !isEnterprise
          ? (api.listVoiceLocalModels?.().catch(() => null) ?? Promise.resolve(null))
          : Promise.resolve(null),
      ]);
      if (!active) return;
      if (trRes) setTr(trRes);
      if (voiceRes) setVoice(voiceRes);
      if (Array.isArray(modelsRes?.models)) setLocalModels(modelsRes.models);
    };
    void load();
    return () => {
      active = false;
    };
  }, [api, isEnterprise]);

  const handleSaveTranscription = async () => {
    if (!api?.putTranscriptionSettings || !tr) return;
    setTrBusy("save");
    setTrFeedback(null);
    try {
      const saved = await api.putTranscriptionSettings({
        enabled: tr.enabled,
        provider: tr.provider,
        baseUrl: tr.baseUrl,
        model: tr.model,
        language: tr.language,
        apiKey: trApiKey.trim() || undefined,
        clearApiKey: trClearKey,
      });
      setTr(saved);
      setTrApiKey("");
      setTrClearKey(false);
      setTrFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setTrFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setTrBusy(null);
    }
  };

  const handleCheckTranscription = async () => {
    if (!api?.checkTranscription) return;
    setTrBusy("check");
    setTrFeedback(null);
    try {
      const res = await api.checkTranscription();
      setTrFeedback({ ok: res.level !== "fail", text: res.detail });
    } catch (err) {
      setTrFeedback({ ok: false, text: err instanceof Error ? err.message : t("error") });
    } finally {
      setTrBusy(null);
    }
  };

  const handleSaveVoice = async () => {
    if (!api?.putVoiceSettings || !voice) return;
    setVoiceBusy("save");
    setVoiceFeedback(null);
    try {
      const payload: Record<string, unknown> = {
        enabled: voice.enabled,
        realtimeMode: voice.realtimeMode ?? "auto",
        defaultProvider: voice.defaultProvider,
        sttModel: voice.sttModel,
        ttsModel: voice.ttsModel,
        voice: voice.voice,
        language: voice.language,
        narrationModel: voice.narrationModel,
        routing: voice.routing,
        interaction: voice.interaction,
        ...(volcKey.trim() ? { volcengineApiKey: volcKey.trim() } : {}),
        ...(geminiKey.trim() ? { geminiApiKey: geminiKey.trim() } : {}),
        ...(deepgramKey.trim() ? { deepgramApiKey: deepgramKey.trim() } : {}),
      };
      const saved = await api.putVoiceSettings(payload);
      setVoice(saved);
      setVolcKey("");
      setGeminiKey("");
      setDeepgramKey("");
      setVoiceFeedback({ ok: true, text: t("settingsSavedFeedback") });
    } catch (err) {
      setVoiceFeedback({ ok: false, text: err instanceof Error ? err.message : t("settingsSaveFailed") });
    } finally {
      setVoiceBusy(null);
    }
  };

  const handleCheckVoiceStage = async (stage: "stt" | "tts") => {
    if (!api?.checkVoiceStage) return;
    setVoiceBusy(stage);
    try {
      const res = await api.checkVoiceStage(stage);
      if (stage === "stt") setSttCheck(res);
      else setTtsCheck(res);
    } finally {
      setVoiceBusy(null);
    }
  };

  const handleLocalModelAction = async (
    modelId: string,
    action: "download" | "cancel" | "delete" | "load" | "unload",
  ) => {
    if (!api?.runVoiceLocalModelAction) return;
    setModelBusyId(modelId);
    try {
      const res = await api.runVoiceLocalModelAction({ modelId, action });
      setLocalModels(res.models);
    } finally {
      setModelBusyId(null);
    }
  };

  return (
    <div data-testid="settings-voice-notes-panel">
      <SettingsIntro>{t("settingsVoiceIntro")}</SettingsIntro>

      {/* 1. Voice Notes (Independent Transcription) */}
      <SectionLabel>{t("settingsVoiceNotesSection")}</SectionLabel>
      {isEnterprise ? (
        <Banner tone="info" heading={t("settingsVoiceNotesEnterpriseHeading")}>
          {t("settingsVoiceNotesEnterpriseReadonly")}
        </Banner>
      ) : (
        <SettingsGroup>
          <SettingsRow
            title={t("settingsVoiceNotesTitle")}
            description={t("settingsVoiceNotesDesc")}
            control={
              <div className="flex items-center gap-2.5">
                <Button
                  variant="secondary"
                  size="xs"
                  rightIcon={
                    <ChevronDown
                      className={`transition-transform ${trExpanded ? "rotate-180" : ""}`}
                      strokeWidth={1.75}
                    />
                  }
                  onClick={() => setTrExpanded((v) => !v)}
                >
                  {t("settingsVoiceNotesConfigBtn")}
                </Button>
                <Switch
                  checked={tr?.enabled ?? false}
                  disabled={!tr}
                  ariaLabel={t("settingsVoiceNotesToggle")}
                  onCheckedChange={(enabled) => {
                    if (tr) setTr({ ...tr, enabled });
                    if (enabled && !tr?.configured) setTrExpanded(true);
                  }}
                />
              </div>
            }
          />
          {trExpanded && tr ? (
            <>
              <SettingsRow
                stackControl
                title={t("settingsVoiceNotesProviderLabel")}
                control={
                  <select
                    aria-label={t("settingsVoiceNotesProviderLabel")}
                    value={tr.provider}
                    onChange={(e) =>
                      setTr({ ...tr, provider: e.target.value as TranscriptionProviderKind })
                    }
                    className="bs-settings-select w-[210px]"
                  >
                    <option value="openai">OpenAI</option>
                    <option value="deepgram">Deepgram</option>
                    <option value="openai-compatible">Custom / OpenAI-compatible</option>
                  </select>
                }
              />
              {tr.provider === "openai-compatible" ? (
                <SettingsRow
                  stackControl
                  title={t("settingsVoiceNotesBaseUrlLabel")}
                  control={
                    <input
                      aria-label={t("settingsVoiceNotesBaseUrlLabel")}
                      value={tr.baseUrl ?? ""}
                      onChange={(e) => setTr({ ...tr, baseUrl: e.target.value })}
                      placeholder="http://audio-server:8000/v1"
                      className="bs-settings-input w-[240px]"
                    />
                  }
                />
              ) : null}
              <SettingsRow
                stackControl
                title={t("settingsVoiceNotesModelLabel")}
                control={
                  <input
                    aria-label={t("settingsVoiceNotesModelLabel")}
                    value={tr.model ?? ""}
                    onChange={(e) => setTr({ ...tr, model: e.target.value })}
                    placeholder="whisper-1"
                    className="bs-settings-input w-[210px]"
                  />
                }
              />
              <SettingsRow
                stackControl
                title={t("settingsVoiceNotesApiKeyLabel")}
                control={
                  <div className="flex items-center gap-2">
                    <input
                      aria-label={t("settingsVoiceNotesApiKeyLabel")}
                      type="password"
                      value={trApiKey}
                      onChange={(e) => {
                        setTrApiKey(e.target.value);
                        if (e.target.value.trim()) setTrClearKey(false);
                      }}
                      placeholder={
                        tr.hasApiKey && !trClearKey
                          ? tr.apiKeySuffix
                            ? `••••${tr.apiKeySuffix}`
                            : t("settingsProvidersKeySaved")
                          : t("settingsProvidersApiKeyPlaceholder")
                      }
                      className="bs-settings-input w-[180px]"
                    />
                    {tr.hasApiKey ? (
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => setTrClearKey((v) => !v)}
                      >
                        {trClearKey ? t("cancel") : t("settingsVoiceNotesDeleteKeyBtn")}
                      </Button>
                    ) : null}
                  </div>
                }
              />
              <SettingsRow
                stackControl
                title={t("settingsVoiceNotesLanguageLabel")}
                control={
                  <input
                    aria-label={t("settingsVoiceNotesLanguageLabel")}
                    value={tr.language ?? ""}
                    onChange={(e) => setTr({ ...tr, language: e.target.value })}
                    placeholder="zh / en"
                    className="bs-settings-input w-[140px]"
                  />
                }
              />
              <div className="bs-settings-row flex-wrap">
                <div className="min-w-0 flex-1 text-[12px]">
                  {trFeedback ? (
                    <span
                      className={
                        trFeedback.ok
                          ? "text-[var(--status-success-fg)]"
                          : "text-[var(--status-danger-fg)]"
                      }
                    >
                      {trFeedback.text}
                    </span>
                  ) : null}
                </div>
                <div className="flex items-center gap-2">
                  <Button
                    variant="secondary"
                    size="xs"
                    loading={trBusy === "check"}
                    onClick={() => void handleCheckTranscription()}
                  >
                    {t("settingsVoiceNotesTestBtn")}
                  </Button>
                  <Button
                    variant="primary"
                    size="xs"
                    loading={trBusy === "save"}
                    onClick={() => void handleSaveTranscription()}
                  >
                    {t("settingsVoiceNotesSaveBtn")}
                  </Button>
                </div>
              </div>
            </>
          ) : null}

          <SettingsRow
            title={t("settingsVoiceNotesFormatLabel")}
            description={audioFormat.fallbackReason ? `Fallback: ${audioFormat.fallbackReason}` : undefined}
            control={
              <Badge tone="success" size="sm" dot>
                {audioFormat.mimeType} ({audioFormat.codec.toUpperCase()})
              </Badge>
            }
          />
        </SettingsGroup>
      )}

      {/* 2. Realtime Voice */}
      <SectionLabel>{t("settingsVoiceRealtimeSection")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          title={t("settingsVoiceInputModeTitle")}
          description={t("settingsVoiceInputModeDesc")}
          control={
            <select
              aria-label={t("settingsVoiceInputModeTitle")}
              value={inputMode}
              onChange={(e) => {
                const val = e.target.value as "auto" | "push_to_talk";
                setInputMode(val);
                try {
                  localStorage.setItem(VOICE_INPUT_MODE_KEY, val);
                } catch {
                  // ignore
                }
              }}
              className="bs-settings-select"
            >
              <option value="auto">{t("settingsVoiceInputAuto")}</option>
              <option value="push_to_talk">{t("settingsVoiceInputPushToTalk")}</option>
            </select>
          }
        />

        {!isEnterprise && voice ? (
          <>
            <SettingsRow
              title={t("settingsVoiceRealtimeEnableTitle")}
              description={t("settingsVoiceRealtimeEnableDesc")}
              control={
                <Switch
                  checked={voice.enabled}
                  ariaLabel={t("settingsVoiceRealtimeEnableTitle")}
                  onCheckedChange={(enabled) => setVoice({ ...voice, enabled })}
                />
              }
            />
            <SettingsRow
              title={t("settingsVoiceRealtimeModeTitle")}
              description={t("settingsVoiceRealtimeModeDesc")}
              control={
                <select
                  aria-label={t("settingsVoiceRealtimeModeTitle")}
                  value={voice.realtimeMode ?? "auto"}
                  onChange={(e) =>
                    setVoice({
                      ...voice,
                      realtimeMode: e.target.value as VoiceSettingsFullView["realtimeMode"],
                    })
                  }
                  className="bs-settings-select"
                >
                  <option value="auto">Auto</option>
                  <option value="live">Live (End-to-End)</option>
                  <option value="cascaded">Cascaded (STT + LLM + TTS)</option>
                  <option value="classic">Classic</option>
                </select>
              }
            />
          </>
        ) : null}
      </SettingsGroup>

      {/* 3. Routing & Engines (Personal Space Only) */}
      {!isEnterprise && voice ? (
        <>
          <SectionLabel>{t("settingsVoiceRoutingSection")}</SectionLabel>
          <SettingsGroup>
            <SettingsRow
              title={t("settingsVoiceLocalOnlyTitle")}
              description={t("settingsVoiceLocalOnlyDesc")}
              control={
                <Switch
                  checked={Boolean(voice.routing?.localOnly)}
                  ariaLabel={t("settingsVoiceLocalOnlyTitle")}
                  onCheckedChange={(localOnly) =>
                    setVoice({
                      ...voice,
                      routing: {
                        ...(voice.routing ?? {
                          stt: { kind: "volcengine" },
                          tts: { kind: "volcengine" },
                        }),
                        localOnly,
                        stt: localOnly
                          ? { ...(voice.routing?.stt ?? {}), kind: "managed" }
                          : (voice.routing?.stt ?? { kind: "volcengine" }),
                        tts: localOnly
                          ? { ...(voice.routing?.tts ?? {}), kind: "managed" }
                          : (voice.routing?.tts ?? { kind: "volcengine" }),
                      },
                    })
                  }
                />
              }
            />

            <SettingsRow
              title={t("settingsVoiceReuseNotesTitle")}
              description={t("settingsVoiceReuseNotesDesc")}
              control={
                <Switch
                  checked={Boolean(voice.routing?.transcribeNotes)}
                  ariaLabel={t("settingsVoiceReuseNotesTitle")}
                  onCheckedChange={(transcribeNotes) =>
                    setVoice({
                      ...voice,
                      routing: {
                        ...(voice.routing ?? {
                          stt: { kind: "volcengine" },
                          tts: { kind: "volcengine" },
                        }),
                        transcribeNotes,
                      },
                    })
                  }
                />
              }
            />

            <SettingsRow
              title={t("settingsVoiceRetentionTitle")}
              control={
                <select
                  aria-label={t("settingsVoiceRetentionTitle")}
                  value={voice.routing?.retention ?? "balanced"}
                  onChange={(e) =>
                    setVoice({
                      ...voice,
                      routing: {
                        ...(voice.routing ?? {
                          stt: { kind: "volcengine" },
                          tts: { kind: "volcengine" },
                        }),
                        retention: e.target.value as VoiceModelRetention,
                      },
                    })
                  }
                  className="bs-settings-select"
                >
                  <option value="balanced">Balanced</option>
                  <option value="keep_loaded">Keep loaded</option>
                  <option value="unload_fast">Unload fast</option>
                </select>
              }
            />

            <SettingsRow
              stackControl
              title={t("settingsVoiceSttProviderTitle")}
              control={
                <div className="flex flex-wrap items-center gap-2">
                  <select
                    aria-label={t("settingsVoiceSttProviderTitle")}
                    disabled={Boolean(voice.routing?.localOnly)}
                    value={voice.routing?.stt?.kind ?? voice.defaultProvider ?? "volcengine"}
                    onChange={(e) =>
                      setVoice({
                        ...voice,
                        routing: {
                          ...(voice.routing ?? {
                            stt: { kind: "volcengine" },
                            tts: { kind: "volcengine" },
                          }),
                          stt: {
                            ...(voice.routing?.stt ?? {}),
                            kind: e.target.value as VoiceRouteKind,
                          },
                        },
                      })
                    }
                    className="bs-settings-select w-[150px]"
                  >
                    <option value="volcengine">Volcengine</option>
                    <option value="gemini">Gemini</option>
                    <option value="deepgram">Deepgram</option>
                    <option value="managed">Managed Local</option>
                    <option value="compatible">OpenAI-Compatible</option>
                  </select>
                  <input
                    value={voice.routing?.stt?.model ?? voice.sttModel ?? ""}
                    onChange={(e) =>
                      setVoice({
                        ...voice,
                        sttModel: e.target.value,
                        routing: voice.routing
                          ? { ...voice.routing, stt: { ...voice.routing.stt, model: e.target.value } }
                          : undefined,
                      })
                    }
                    placeholder="STT model"
                    className="bs-settings-input w-[160px]"
                  />
                </div>
              }
            />

            <SettingsRow
              stackControl
              title={t("settingsVoiceTtsProviderTitle")}
              control={
                <div className="flex flex-wrap items-center gap-2">
                  <select
                    aria-label={t("settingsVoiceTtsProviderTitle")}
                    disabled={Boolean(voice.routing?.localOnly)}
                    value={voice.routing?.tts?.kind ?? voice.defaultProvider ?? "volcengine"}
                    onChange={(e) =>
                      setVoice({
                        ...voice,
                        routing: {
                          ...(voice.routing ?? {
                            stt: { kind: "volcengine" },
                            tts: { kind: "volcengine" },
                          }),
                          tts: {
                            ...(voice.routing?.tts ?? {}),
                            kind: e.target.value as VoiceRouteKind,
                          },
                        },
                      })
                    }
                    className="bs-settings-select w-[150px]"
                  >
                    <option value="volcengine">Volcengine</option>
                    <option value="gemini">Gemini</option>
                    <option value="deepgram">Deepgram</option>
                    <option value="managed">Managed Local</option>
                    <option value="compatible">OpenAI-Compatible</option>
                  </select>
                  <input
                    value={voice.routing?.tts?.voice ?? voice.voice ?? ""}
                    onChange={(e) =>
                      setVoice({
                        ...voice,
                        voice: e.target.value,
                        routing: voice.routing
                          ? { ...voice.routing, tts: { ...voice.routing.tts, voice: e.target.value } }
                          : undefined,
                      })
                    }
                    placeholder={t("settingsVoiceVoiceIdTitle")}
                    className="bs-settings-input w-[180px]"
                  />
                </div>
              }
            />

            <SettingsRow
              stackControl
              title="Volcengine API Key"
              control={
                <input
                  type="password"
                  value={volcKey}
                  onChange={(e) => setVolcKey(e.target.value)}
                  placeholder={
                    voice.providers?.volcengine?.hasApiKey
                      ? t("settingsProvidersKeySaved")
                      : t("settingsProvidersApiKeyPlaceholder")
                  }
                  className="bs-settings-input w-[220px]"
                />
              }
            />

            <SettingsRow
              stackControl
              title="Gemini API Key"
              control={
                <input
                  type="password"
                  value={geminiKey}
                  onChange={(e) => setGeminiKey(e.target.value)}
                  placeholder={
                    voice.providers?.gemini?.hasApiKey
                      ? t("settingsProvidersKeySaved")
                      : t("settingsProvidersApiKeyPlaceholder")
                  }
                  className="bs-settings-input w-[220px]"
                />
              }
            />

            <SettingsRow
              stackControl
              title="Deepgram API Key"
              control={
                <input
                  type="password"
                  value={deepgramKey}
                  onChange={(e) => setDeepgramKey(e.target.value)}
                  placeholder={
                    voice.providers?.deepgram?.hasApiKey
                      ? t("settingsProvidersKeySaved")
                      : t("settingsProvidersApiKeyPlaceholder")
                  }
                  className="bs-settings-input w-[220px]"
                />
              }
            />

            <SettingsRow
              stackControl
              title={t("settingsVoiceNarrationModelTitle")}
              control={
                <input
                  value={voice.narrationModel ?? ""}
                  onChange={(e) => setVoice({ ...voice, narrationModel: e.target.value })}
                  placeholder={t("settingsModelUseGlobal")}
                  className="bs-settings-input w-[220px]"
                />
              }
            />
          </SettingsGroup>

          {/* 4. Interaction & Turn-Taking */}
          <SectionLabel>{t("settingsVoiceInteractionSection")}</SectionLabel>
          <SettingsGroup>
            <SettingsRow
              title={t("settingsVoiceEndSilenceTitle")}
              description={t("settingsVoiceEndSilenceDesc")}
              control={
                <input
                  type="number"
                  min={300}
                  max={3000}
                  step={50}
                  value={voice.interaction?.endSilenceMs ?? 700}
                  onChange={(e) =>
                    setVoice({
                      ...voice,
                      interaction: {
                        ...(voice.interaction ?? {
                          endSilenceMs: 700,
                          vad: "silero",
                          allowInterrupt: true,
                          recoverNoise: true,
                        }),
                        endSilenceMs: Number(e.target.value) || 700,
                      },
                    })
                  }
                  className="bs-settings-input w-[100px] text-right tabular-nums"
                />
              }
            />
            <SettingsRow
              title={t("settingsVoiceVadTitle")}
              control={
                <select
                  aria-label={t("settingsVoiceVadTitle")}
                  value={voice.interaction?.vad ?? "silero"}
                  onChange={(e) =>
                    setVoice({
                      ...voice,
                      interaction: {
                        ...(voice.interaction ?? {
                          endSilenceMs: 700,
                          vad: "silero",
                          allowInterrupt: true,
                          recoverNoise: true,
                        }),
                        vad: e.target.value as VoiceVadMode,
                      },
                    })
                  }
                  className="bs-settings-select"
                >
                  <option value="silero">Silero VAD</option>
                  <option value="energy">Energy</option>
                </select>
              }
            />
            <SettingsRow
              title={t("settingsVoiceAllowInterruptTitle")}
              description={t("settingsVoiceAllowInterruptDesc")}
              control={
                <Switch
                  checked={voice.interaction?.allowInterrupt ?? true}
                  ariaLabel={t("settingsVoiceAllowInterruptTitle")}
                  onCheckedChange={(allowInterrupt) =>
                    setVoice({
                      ...voice,
                      interaction: {
                        ...(voice.interaction ?? {
                          endSilenceMs: 700,
                          vad: "silero",
                          allowInterrupt: true,
                          recoverNoise: true,
                        }),
                        allowInterrupt,
                      },
                    })
                  }
                />
              }
            />
            <SettingsRow
              title={t("settingsVoiceRecoverNoiseTitle")}
              description={t("settingsVoiceRecoverNoiseDesc")}
              control={
                <Switch
                  checked={voice.interaction?.recoverNoise ?? true}
                  ariaLabel={t("settingsVoiceRecoverNoiseTitle")}
                  onCheckedChange={(recoverNoise) =>
                    setVoice({
                      ...voice,
                      interaction: {
                        ...(voice.interaction ?? {
                          endSilenceMs: 700,
                          vad: "silero",
                          allowInterrupt: true,
                          recoverNoise: true,
                        }),
                        recoverNoise,
                      },
                    })
                  }
                />
              }
            />

            {/* TTS Audio Preview — Backend preview endpoint not implemented yet */}
            <SettingsRow
              title={t("settingsVoicePreviewTtsBtn")}
              description={t("settingsVoicePreviewTtsDesc")}
              unimplemented
              unimplementedReasonKey="settingsUnimplementedBackendHint"
              locale={locale}
              control={
                <Button variant="secondary" size="xs" leftIcon={<Play strokeWidth={1.75} />} disabled>
                  {t("settingsVoicePreviewTtsBtn")}
                </Button>
              }
            />

            <div className="bs-settings-row flex-wrap">
              <div className="min-w-0 flex-1 space-y-0.5 text-[12px]">
                {voiceFeedback ? (
                  <div
                    className={
                      voiceFeedback.ok
                        ? "text-[var(--status-success-fg)]"
                        : "text-[var(--status-danger-fg)]"
                    }
                  >
                    {voiceFeedback.text}
                  </div>
                ) : null}
                {sttCheck ? (
                  <div
                    className={
                      sttCheck.ok
                        ? "text-[var(--status-success-fg)]"
                        : "text-[var(--status-danger-fg)]"
                    }
                  >
                    STT: {sttCheck.message} ({sttCheck.latencyMs} ms)
                  </div>
                ) : null}
                {ttsCheck ? (
                  <div
                    className={
                      ttsCheck.ok
                        ? "text-[var(--status-success-fg)]"
                        : "text-[var(--status-danger-fg)]"
                    }
                  >
                    TTS: {ttsCheck.message} ({ttsCheck.latencyMs} ms)
                  </div>
                ) : null}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  variant="secondary"
                  size="xs"
                  loading={voiceBusy === "stt"}
                  onClick={() => void handleCheckVoiceStage("stt")}
                >
                  {t("settingsVoiceTestSttBtn")}
                </Button>
                <Button
                  variant="secondary"
                  size="xs"
                  loading={voiceBusy === "tts"}
                  onClick={() => void handleCheckVoiceStage("tts")}
                >
                  {t("settingsVoiceTestTtsBtn")}
                </Button>
                <Button
                  variant="primary"
                  size="xs"
                  loading={voiceBusy === "save"}
                  onClick={() => void handleSaveVoice()}
                >
                  {t("settingsSaveBtn")}
                </Button>
              </div>
            </div>
          </SettingsGroup>

          {/* 5. Managed Local Voice Models */}
          {localModels.length > 0 ? (
            <>
              <SectionLabel>{t("settingsVoiceLocalModelsSection")}</SectionLabel>
              <SettingsGroup>
                {localModels.map((model) => (
                  <SettingsRow
                    key={model.id}
                    title={
                      <span className="inline-flex items-center gap-2">
                        <span>{model.name}</span>
                        <Badge tone="neutral" size="sm">
                          {model.task.toUpperCase()}
                        </Badge>
                        <Badge
                          tone={model.diskStatus === "ready" ? "success" : "neutral"}
                          size="sm"
                          dot
                        >
                          {model.diskStatus}
                        </Badge>
                      </span>
                    }
                    description={formatBytesMb(model.sizeBytes)}
                    control={
                      <div className="flex items-center gap-1.5">
                        {model.diskStatus === "ready" ? (
                          <>
                            <Button
                              variant="secondary"
                              size="xs"
                              loading={modelBusyId === model.id}
                              onClick={() =>
                                void handleLocalModelAction(
                                  model.id,
                                  model.memoryStatus === "loaded" ? "unload" : "load",
                                )
                              }
                            >
                              {model.memoryStatus === "loaded"
                                ? t("settingsVoiceModelUnloadBtn")
                                : t("settingsVoiceModelLoadBtn")}
                            </Button>
                            <Button
                              variant="ghost"
                              size="xs"
                              disabled={modelBusyId === model.id}
                              leftIcon={<Trash2 strokeWidth={1.75} />}
                              onClick={() => void handleLocalModelAction(model.id, "delete")}
                            >
                              {t("settingsVoiceModelDeleteBtn")}
                            </Button>
                          </>
                        ) : (
                          <Button
                            variant="secondary"
                            size="xs"
                            loading={modelBusyId === model.id}
                            leftIcon={<Download strokeWidth={1.75} />}
                            onClick={() => void handleLocalModelAction(model.id, "download")}
                          >
                            {t("settingsVoiceModelDownloadBtn")}
                          </Button>
                        )}
                      </div>
                    }
                  />
                ))}
              </SettingsGroup>
            </>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
