import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { VoiceSection, buildVoiceSettingsPayload, draftFromVoiceSettingsView } from "../features/settings/VoiceSection";
import { LiveVoiceLayer } from "../features/voice/LiveVoiceLayer";
import { VoiceMemoLayer } from "../features/voice/VoiceMemoLayer";
import { BotProviderVoiceSelect } from "../features/voice/VoicePickers";
import { BotSettingsPanel } from "../features/workspace/BotSettingsPanel";
import { VOICE_EN_US, VOICE_ZH_CN } from "../i18n/voice";
import type { WorkspaceApi } from "../lib/api-client";
import { PlaybackOutputScheduler } from "../lib/live-voice-audio";
import {
  decodeVoiceFrame,
  encodeVoiceFrame,
  parseReadyNegotiation,
  PttController,
  readVoiceInputModePreference,
  VOICE_INPUT_MODE_STORAGE_KEY,
  writeVoiceInputModePreference,
} from "../lib/live-voice-transport";
import { DEFAULT_IN_APP_SHORTCUTS, matchesShortcutBinding } from "../lib/shortcuts";
import type { BotSummary, VoiceSettingsFullView } from "../lib/types";
import { resolveBotVoicePickerState } from "../lib/voice-catalog";

function makeVoiceSettings(overrides: Partial<VoiceSettingsFullView> = {}): VoiceSettingsFullView {
  return {
    enabled: true,
    realtimeMode: "auto",
    defaultProvider: "volcengine",
    sttModel: "bigmodel",
    ttsModel: "",
    voice: "Aoede",
    language: "zh-CN",
    narrationModel: "",
    workspaceScope: "personal",
    providers: {
      volcengine: { configured: false, hasApiKey: false, baseUrl: "https://openspeech.bytedance.com" },
      gemini: { configured: true, hasApiKey: true, apiKeySuffix: "oQyw" },
      deepgram: { configured: false, hasApiKey: false, baseUrl: "https://api.deepgram.com" },
    },
    routing: {
      transcribeNotes: false,
      localOnly: false,
      retention: "balanced",
      stt: { kind: "gemini", model: "gemini-2.5-flash", language: "zh-CN" },
      tts: { kind: "gemini", model: "gemini-2.5-flash-preview-tts", voice: "Aoede", language: "zh-CN" },
    },
    effectiveRoute: {
      localOnly: false,
      stt: { kind: "gemini", model: "gemini-2.5-flash", language: "zh-CN", dataLocation: "cloud", available: true },
      tts: {
        kind: "gemini",
        model: "gemini-2.5-flash-preview-tts",
        voice: "Aoede",
        language: "zh-CN",
        dataLocation: "cloud",
        available: true,
      },
    },
    interaction: {
      endSilenceMs: 650,
      vad: "energy",
      allowInterrupt: true,
      recoverNoise: true,
    },
    capabilities: {
      managedModels: true,
      pushToTalk: true,
      screenControl: true,
      voiceTranscription: true,
    },
    ...overrides,
  };
}

describe("Spec 009 Stage 5 — Frontend voice parity & minimalist UI", () => {
  it("enforces 100% zh-CN / en-US voice i18n key symmetry", () => {
    expect(Object.keys(VOICE_ZH_CN).sort()).toEqual(Object.keys(VOICE_EN_US).sort());
  });

  it("round-trips 18-byte 0x4F56 Opus voice wire frames accurately", () => {
    const payload = new Uint8Array([0x11, 0x22, 0x33, 0x44, 0x55]);
    const encoded = encodeVoiceFrame({
      kind: "input",
      version: 1,
      generation: 7,
      sequence: 42,
      timestampMs: 123456,
      payload,
    });
    expect(encoded.byteLength).toBe(18 + payload.byteLength);
    expect(encoded[0]).toBe(0x4f);
    expect(encoded[1]).toBe(0x56);

    const decoded = decodeVoiceFrame(encoded, "input");
    expect(decoded.kind).toBe("input");
    expect(decoded.version).toBe(1);
    expect(decoded.generation).toBe(7);
    expect(decoded.sequence).toBe(42);
    expect(decoded.timestampMs).toBe(123456);
    expect(Array.from(decoded.payload)).toEqual([0x11, 0x22, 0x33, 0x44, 0x55]);
    expect(() => decodeVoiceFrame(new Uint8Array([0x00, 0x00]))).toThrow();
  });

  it("manages PTT controller gating, negotiation, and legacy input mode migration", () => {
    const store = new Map<string, string>();
    const fakeStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    };
    Object.defineProperty(globalThis, "localStorage", {
      value: fakeStorage,
      configurable: true,
    });
    localStorage.setItem(VOICE_INPUT_MODE_STORAGE_KEY, "push_to_talk");
    expect(readVoiceInputModePreference()).toBe("hold");
    writeVoiceInputModePreference("open");
    expect(readVoiceInputModePreference()).toBe("open");

    const ready = parseReadyNegotiation({
      type: "ready",
      version: 1,
      sessionId: "sess-1",
      sequence: 1,
      input: { codec: "opus", sampleRate: 48000, channels: 1, frameMs: 20 },
      output: { codec: "opus", sampleRate: 24000, channels: 1, frameMs: 20 },
      echoCancellation: true,
      features: ["pushToTalk", "screenControl"],
      inputMode: "hold",
      vadMode: "energy",
      vadFallbackReason: "onnx_runtime_unavailable",
    });
    expect(ready.inputMode).toBe("hold");
    expect(ready.features).toContain("pushToTalk");

    const ptt = new PttController();
    ptt.configure({ negotiated: true, inputMode: "hold" });
    expect(ptt.shouldSendUplinkFrame(false)).toBe(false);
    const pressId = ptt.startPress();
    expect(pressId).toBeTruthy();
    expect(ptt.shouldSendUplinkFrame(false)).toBe(true);
    expect(ptt.shouldSendUplinkFrame(true)).toBe(false);
    expect(ptt.endPress()).toBe(pressId);
    expect(ptt.shouldSendUplinkFrame(false)).toBe(false);
  });

  it("performs lossless sample-boundary hold/resume and generation invalidation in PlaybackOutputScheduler", () => {
    const scheduled: Array<{ samples: number; startAt: number }> = [];
    const acks: Array<{ generation: number; seq: number }> = [];
    let now = 1.0;

    const scheduler = new PlaybackOutputScheduler(
      {
        currentTime: () => now,
        schedule: (samples, startAt) => {
          scheduled.push({ samples: samples.length, startAt });
          return { stop: vi.fn(), clearOnEnded: vi.fn() };
        },
      },
      {
        onPlaybackAck: (generation, seq) => acks.push({ generation, seq }),
        onPlaybackIdle: vi.fn(),
      },
      24000,
    );

    // Enqueue two 20ms chunks (480 samples each at 24kHz)
    const chunk1 = new Float32Array(480).fill(0.5);
    const chunk2 = new Float32Array(480).fill(0.25);
    scheduler.enqueueFrame(1, 1, chunk1);
    scheduler.enqueueFrame(1, 2, chunk2);
    expect(scheduled).toHaveLength(2);

    // Advance 30ms (past 20ms lead + 10ms into chunk 1) and hold playback
    now += 0.03;
    expect(scheduler.hold(1)).toBe(true);
    expect(scheduler.isHeld).toBe(true);
    // Resume playback — remaining ~240 samples of chunk 1 + full 480 samples of chunk 2 are re-scheduled
    expect(scheduler.resume(1)).toBe(true);
    expect(scheduled.length).toBeGreaterThanOrEqual(4);
    expect(scheduled[2]!.samples).toBeLessThan(480);
    expect(scheduled[3]!.samples).toBe(480);

    // Stop generation 1 — stale generation 1 frames are ignored thereafter
    scheduler.stop(1);
    const countBefore = scheduled.length;
    scheduler.enqueueFrame(1, 3, new Float32Array(480));
    expect(scheduled.length).toBe(countBefore);
  });

  it("renders minimalist VoiceSection, builds flat payload with key removal, previews TTS, and locks down Enterprise", async () => {
    const initial = makeVoiceSettings();
    const putVoiceSettings = vi.fn(async (payload: Record<string, unknown>) => ({
      ...initial,
      routing: {
        ...initial.routing!,
        transcribeNotes: Boolean((payload.routing as { transcribeNotes?: boolean })?.transcribeNotes),
      },
    }));
    const previewVoiceTts = vi.fn(async () => new Blob([new Uint8Array([0x52, 0x49, 0x46, 0x46])], { type: "audio/wav" }));

    const api = {
      getVoiceSettings: vi.fn(async () => initial),
      getTranscriptionSettings: vi.fn(async () => ({
        enabled: false,
        configured: false,
        provider: "openai" as const,
        baseUrl: "",
        model: "whisper-1",
        language: "",
        hasApiKey: false,
      })),
      putVoiceSettings,
      previewVoiceTts,
      checkVoiceStage: vi.fn(async (stage: "stt" | "tts") => ({ stage, ok: true, latencyMs: 42 })),
    } as unknown as WorkspaceApi;

    const { unmount } = render(
      <TooltipProvider>
        <VoiceSection api={api} locale="zh-CN" isEnterprise={false} />
      </TooltipProvider>,
    );

    await screen.findByText("启用实时语音");
    expect(screen.getByText("实时语音模式")).toBeInTheDocument();
    expect(screen.getByText("语音服务商")).toBeInTheDocument();
    expect(screen.getByText("启用语音转写")).toBeInTheDocument();
    expect(screen.getByText("默认音色")).toBeInTheDocument();
    expect(screen.getByText("试听音色")).toBeInTheDocument();

    // Test payload builder with key deletion & transcribeNotes
    const draft = draftFromVoiceSettingsView(initial);
    draft.transcribeNotes = true;
    const payload = buildVoiceSettingsPayload(initial, draft, {
      removeVolcengineKey: false,
      removeGeminiKey: true,
      removeDeepgramKey: false,
      removeSttCompatibleKey: false,
      removeTtsCompatibleKey: false,
    });
    expect(payload.geminiApiKey).toBeNull();
    expect((payload.routing as { transcribeNotes: boolean }).transcribeNotes).toBe(true);

    // Toggle unified transcription and save
    fireEvent.click(screen.getByRole("switch", { name: "启用语音转写" }));
    fireEvent.click(screen.getByRole("button", { name: "保存语音设置" }));
    await waitFor(() => expect(putVoiceSettings).toHaveBeenCalledTimes(1));
    unmount();

    // Enterprise space strictly hides provider/key/voice/preview controls
    render(
      <TooltipProvider>
        <VoiceSection api={api} locale="zh-CN" isEnterprise />
      </TooltipProvider>,
    );
    await screen.findByText("企业语音策略");
    expect(screen.queryByText("语音服务商")).toBeNull();
    expect(screen.queryByText("试听音色")).toBeNull();
    expect(screen.queryByText("保存语音设置")).toBeNull();
  });

  it("renders Group LiveVoiceLayer participant picker and VoiceMemoLayer Esc discard", async () => {
    const bots: BotSummary[] = [
      {
        id: "bot-1",
        name: "Nova",
        title: "Architect",
        status: "online",
        spaceType: "personal",
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2026-12-24T00:00:00Z",
      },
      {
        id: "bot-2",
        name: "Ledger",
        title: "Finance",
        status: "online",
        spaceType: "personal",
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2026-12-24T00:00:00Z",
      },
    ];
    const api = {
      getVoiceSettings: vi.fn(async () => makeVoiceSettings()),
      getGroupMemberBotIds: vi.fn(async () => ["bot-1", "bot-2"]),
    } as unknown as WorkspaceApi;

    const { unmount } = render(
      <TooltipProvider>
        <LiveVoiceLayer
          api={api}
          bot={bots[0]!}
          bots={bots}
          channelId="chan-group-1"
          group
          locale="zh-CN"
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    const launcher = await screen.findByTestId("live-voice-launcher");
    fireEvent.click(launcher);
    expect(await screen.findByText("群语音通话")).toBeInTheDocument();
    expect(screen.getByText("默认主讲人")).toBeInTheDocument();
    expect(screen.getByText("开始群语音通话")).toBeInTheDocument();
    unmount();

    // VoiceMemoLayer recording & Esc discard
    const onDiscard = vi.fn();
    const onSend = vi.fn();
    render(
      <VoiceMemoLayer
        mode="recording"
        stream={null}
        elapsedMs={12_000}
        locale="zh-CN"
        onDiscard={onDiscard}
        onSend={onSend}
        onCancelProcessing={vi.fn()}
      />,
    );
    expect(screen.getByText("0:12")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onDiscard).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "结束并转写" }));
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  it("adapts BotSettingsPanel voice picker to active TTS provider and hides in Enterprise", async () => {
    const settings = makeVoiceSettings();
    expect(resolveBotVoicePickerState(settings)).toEqual({
      hidden: false,
      ttsKind: "gemini",
      defaultVoiceId: "Aoede",
    });

    const bot: BotSummary = {
      id: "bot-1",
      name: "Nova",
      title: "Architect",
      status: "online",
      voice: "Puck",
      spaceType: "personal",
      enterpriseLifecycle: "active",
      ownershipEpoch: 1,
      notifyLevel: "all",
      updatedAt: "2026-12-24T00:00:00Z",
    };
    const api = {
      getBotDetail: vi.fn(async () => bot),
      listBotRoutines: vi.fn(async () => []),
      getVoiceSettings: vi.fn(async () => settings),
      getInferenceSettings: vi.fn(async () => null),
      listExecutionEnvironments: vi.fn(async () => []),
      updateBot: vi.fn(async (_id: string, input: { voice?: string | null }) => ({
        ...bot,
        voice: input.voice ?? null,
      })),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <BotSettingsPanel
          api={api}
          bot={bot}
          locale="zh-CN"
          isEnterprise={false}
          onOpenRoutine={vi.fn()}
          onOpenIdentityHistory={vi.fn()}
        />
      </TooltipProvider>,
    );

    // Wait for ProviderVoiceSelect dropdown to appear for Gemini TTS
    const select = await screen.findByRole("combobox", { name: "默认音色" });
    expect(select).toHaveTextContent(/帕克/);
    fireEvent.click(select);
    const listbox = await screen.findByRole("listbox");
    expect(listbox.parentElement?.className).toContain("bs-glass-overlay");
    fireEvent.click(screen.getByRole("option", { name: /科蕾/ }));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenCalledWith(
        "bot-1",
        expect.objectContaining({ voice: "Kore" }),
      ),
    );
  });

  it("matches the dictation keyboard shortcut cleanly across platforms", () => {
    expect(DEFAULT_IN_APP_SHORTCUTS.dictation).toBe("CmdOrCtrl+Shift+D");
    const macEvent = new KeyboardEvent("keydown", {
      key: "d",
      metaKey: true,
      shiftKey: true,
    });
    const ctrlEvent = new KeyboardEvent("keydown", {
      key: "D",
      ctrlKey: true,
      shiftKey: true,
    });
    const nonMatching = new KeyboardEvent("keydown", {
      key: "d",
      metaKey: true,
      shiftKey: false,
    });
    expect(
      matchesShortcutBinding(macEvent, DEFAULT_IN_APP_SHORTCUTS.dictation) ||
        matchesShortcutBinding(ctrlEvent, DEFAULT_IN_APP_SHORTCUTS.dictation),
    ).toBe(true);
    expect(matchesShortcutBinding(nonMatching, DEFAULT_IN_APP_SHORTCUTS.dictation)).toBe(false);
  });

  it("renders Volcengine bot voice dropdown using global liquid glass menu styles", () => {
    const onChange = vi.fn();
    render(
      <BotProviderVoiceSelect
        ttsKind="volcengine"
        value=""
        defaultVoiceId="zh_female_vv_uranus_bigtts"
        locale="zh-CN"
        onChange={onChange}
      />,
    );

    const trigger = screen.getByRole("combobox", { name: "默认音色" });
    fireEvent.click(trigger);

    const listbox = screen.getByRole("listbox");
    expect(listbox.parentElement?.className).toContain("bs-menu");
    expect(listbox.parentElement?.className).toContain("bs-glass-overlay");

    const option = screen.getByRole("option", { name: /小何 2\.0/ });
    expect(option.className).toContain("bs-menu-item");
    fireEvent.click(option);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("listbox")).toBeNull();
  });
});
