import { openMicrophone } from "../../lib/live-voice-audio";
import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Camera, ExternalLink, Mic, MicOff, Send, Sparkles, X } from "lucide-react";
import { Badge, Button, IconButton, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import type { Locale } from "../../lib/theme";

export interface ScreenBotRosterBotView {
  id: string;
  name: string;
  title?: string | null;
  isPrimary?: boolean;
}

export interface ScreenBotShotView {
  shotId: string;
  accountEpoch: number;
  previewDataUrl: string;
  width: number;
  height: number;
  draft: string;
  selectedBotId: string | null;
  locale: Locale;
  appearance: string;
  bots: ScreenBotRosterBotView[];
}

export interface ScreenBotOverlayProps {
  /** Optional initial shot for isolated tests/previews; live Tauri window pulls + listens. */
  initialShot?: ScreenBotShotView | null;
  onSend?: (payload: { shotId: string; botId: string; content: string }) => Promise<void> | void;
  onClose?: (shotId: string) => void;
  onRecapture?: () => void;
  onOpenChat?: (botId: string) => void;
  onTranscribe?: (payload: {
    shotId: string;
    requestId: string;
    mimeType: string;
    audioBase64: string;
  }) => Promise<void> | void;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function formatOverlayError(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message;
    if (typeof rec.code === "string" && rec.code.trim()) return rec.code;
  }
  return fallback;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Credential-free ScreenBot floating overlay surface (Spec 012 Task 4.1, FP-086).
 * Strictly isolated from Keyring / auth tokens:
 * - Pulls active shot via `screenbot_get_shot` on cold mount (never misses first `emit`)
 * - Reports interactive capsule bounds to host 20ms cursor hit-tester so click-through works
 *   outside the capsule and mouse events resume immediately when hovering back over the capsule
 * - Listens to macOS `screenbot:fn` hold events for hands-free dictation
 * - Always exposes Recapture in production via `screenbot_recapture`
 */
export function ScreenBotOverlay({
  initialShot = null,
  onSend,
  onClose,
  onRecapture,
  onOpenChat,
  onTranscribe,
}: ScreenBotOverlayProps) {
  const [shot, setShot] = useState<ScreenBotShotView | null>(initialShot);
  const [draft, setDraft] = useState(initialShot?.draft ?? "");
  const [selectedBotId, setSelectedBotId] = useState<string>(
    initialShot?.selectedBotId ?? initialShot?.bots[0]?.id ?? "",
  );
  const [sending, setSending] = useState(false);
  const [recording, setRecording] = useState(false);
  const [transcribing, setTranscribing] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const capsuleRef = useRef<HTMLDivElement | null>(null);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const chunksRef = useRef<Blob[]>([]);
  const shotRef = useRef<ScreenBotShotView | null>(initialShot);
  const recordingRef = useRef(false);
  const transcribingRef = useRef(false);

  shotRef.current = shot;
  recordingRef.current = recording;
  transcribingRef.current = transcribing;

  const locale: Locale = shot?.locale === "en-US" ? "en-US" : "zh-CN";
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);

  const stopRecorderCleanup = useCallback(() => {
    try {
      if (recorderRef.current && recorderRef.current.state !== "inactive") {
        recorderRef.current.stop();
      }
    } catch {
      // ignore
    }
    recorderRef.current = null;
    streamRef.current?.getTracks().forEach((track) => track.stop());
    streamRef.current = null;
    chunksRef.current = [];
    setRecording(false);
  }, []);

  const applyIncomingShot = useCallback((next: ScreenBotShotView) => {
    setShot(next);
    setDraft(next.draft ?? "");
    setSelectedBotId(next.selectedBotId ?? next.bots[0]?.id ?? "");
    setErrorMsg(null);
    setSending(false);
    document.documentElement.dataset.theme = next.appearance === "dark" ? "dark" : "light";
    if (isTauriRuntime()) {
      void invoke("screenbot_ready", { shotId: next.shotId }).catch(() => {});
    }
  }, []);

  const startDictation = useCallback(async () => {
    const activeShot = shotRef.current;
    if (!activeShot || transcribingRef.current || recordingRef.current) return;

    if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
      setErrorMsg(t("screenbotMicUnavailable"));
      return;
    }

    try {
      setErrorMsg(null);
      const format = detectPreferredAudioFormat();
      const { stream } = await openMicrophone();
      streamRef.current = stream;
      chunksRef.current = [];
      const recorder = format.mimeType
        ? new MediaRecorder(stream, { mimeType: format.mimeType })
        : new MediaRecorder(stream);
      recorderRef.current = recorder;

      recorder.ondataavailable = (ev) => {
        if (ev.data.size > 0) chunksRef.current.push(ev.data);
      };
      recorder.onstop = async () => {
        const mimeType = format.mimeType || "audio/webm";
        const blob = new Blob(chunksRef.current, { type: mimeType });
        stopRecorderCleanup();
        const curShot = shotRef.current;
        if (!curShot || blob.size === 0) return;
        setTranscribing(true);
        const bytes = new Uint8Array(await blob.arrayBuffer());
        const req = {
          shotId: curShot.shotId,
          requestId: `dict-${Date.now()}`,
          mimeType,
          audioBase64: bytesToBase64(bytes),
        };
        try {
          if (onTranscribe) {
            await onTranscribe(req);
            setTranscribing(false);
          } else if (isTauriRuntime()) {
            await invoke("screenbot_transcribe", { request: req });
          }
        } catch (err) {
          setTranscribing(false);
          setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
        }
      };

      recorder.start();
      setRecording(true);
    } catch (err) {
      stopRecorderCleanup();
      setErrorMsg(formatOverlayError(err, t("screenbotMicUnavailable")));
    }
  }, [onTranscribe, stopRecorderCleanup, t]);

  const stopDictation = useCallback(() => {
    if (recordingRef.current && recorderRef.current && recorderRef.current.state !== "inactive") {
      recorderRef.current.stop();
      setRecording(false);
    }
  }, []);

  useEffect(() => {
    if (!initialShot) return;
    setShot(initialShot);
    setDraft(initialShot.draft);
    setSelectedBotId(initialShot.selectedBotId ?? initialShot.bots[0]?.id ?? "");
  }, [initialShot]);

  // Report floating capsule interactive rect to Rust 20ms cursor hit-tester
  useEffect(() => {
    if (!isTauriRuntime() || !shot) return;
    const el = capsuleRef.current;
    if (!el) return;

    const pushRect = () => {
      const r = el.getBoundingClientRect();
      void invoke("screenbot_set_interactive_rect", {
        rect: { x: r.left, y: r.top, width: r.width, height: r.height },
      }).catch(() => {});
    };

    pushRect();
    const observer =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(() => pushRect()) : null;
    observer?.observe(el);
    window.addEventListener("resize", pushRect);

    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", pushRect);
      void invoke("screenbot_set_interactive_rect", { rect: null }).catch(() => {});
    };
  }, [shot]);

  // Cold-start pull + Tauri event listeners (with async disposal guard)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const bind = <T,>(event: string, cb: (payload: T) => void) => {
      void listen<T>(event, (ev) => {
        if (!disposed) cb(ev.payload);
      }).then((u) => {
        if (disposed) {
          u();
        } else {
          unlisteners.push(u);
        }
      });
    };

    bind<ScreenBotShotView>("screenbot:shot", applyIncomingShot);
    bind<{ bots: ScreenBotRosterBotView[] }>("screenbot:roster", (payload) => {
      setShot((prev) => (prev ? { ...prev, bots: payload.bots } : prev));
    });
    bind("screenbot:reset", () => {
      stopRecorderCleanup();
      setShot(null);
      setDraft("");
      setSending(false);
      setTranscribing(false);
      setErrorMsg(null);
    });
    bind<{ pressed: boolean }>("screenbot:fn", (payload) => {
      if (payload.pressed) {
        void startDictation();
      } else {
        stopDictation();
      }
    });
    bind<{ ok: boolean; text?: string; error?: string }>(
      "screenbot:transcription-result",
      (payload) => {
        setTranscribing(false);
        if (payload.ok && payload.text) {
          setDraft((prev) => {
            const nextDraft = prev ? `${prev} ${payload.text}` : payload.text!;
            const curShot = shotRef.current;
            if (isTauriRuntime() && curShot) {
              void invoke("screenbot_update_draft", {
                shotId: curShot.shotId,
                draft: nextDraft,
                selectedBotId: curShot.selectedBotId,
              }).catch(() => {});
            }
            return nextDraft;
          });
        } else if (payload.error) {
          setErrorMsg(payload.error);
        }
      },
    );
    bind<{ ok: boolean; error?: string }>("screenbot:delivery-result", (payload) => {
      setSending(false);
      if (payload.ok) {
        setShot(null);
        setDraft("");
      } else {
        setErrorMsg(payload.error || t("screenbotDeliveryFailed"));
      }
    });

    // Cold-start pull so initial launch or post-2-min destroy never misses `screenbot:shot`
    void invoke<ScreenBotShotView | null>("screenbot_get_shot")
      .then((pending) => {
        if (!disposed && pending) {
          applyIncomingShot(pending);
        }
      })
      .catch(() => {});

    return () => {
      disposed = true;
      for (const u of unlisteners) u();
      stopRecorderCleanup();
    };
  }, [applyIncomingShot, startDictation, stopDictation, stopRecorderCleanup, t]);

  const syncDraft = (nextDraft: string, nextBotId?: string) => {
    setDraft(nextDraft);
    const bot = nextBotId ?? selectedBotId;
    if (isTauriRuntime() && shot) {
      void invoke("screenbot_update_draft", {
        shotId: shot.shotId,
        draft: nextDraft,
        selectedBotId: bot || null,
      }).catch(() => {});
    }
  };

  const handleClose = () => {
    stopRecorderCleanup();
    if (shot) {
      onClose?.(shot.shotId);
      if (isTauriRuntime()) {
        void invoke("screenbot_closed", { shotId: shot.shotId }).catch(() => {});
      }
    }
    setShot(null);
  };

  const handleRecapture = () => {
    if (onRecapture) {
      onRecapture();
      return;
    }
    if (isTauriRuntime()) {
      void invoke("screenbot_recapture").catch((err) => {
        setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
      });
    }
  };

  const handleSend = async () => {
    if (!shot || !selectedBotId || sending) return;
    setSending(true);
    setErrorMsg(null);
    const payload = { shotId: shot.shotId, botId: selectedBotId, content: draft.trim() };
    try {
      if (onSend) {
        await onSend(payload);
        setSending(false);
      } else if (isTauriRuntime()) {
        await invoke("screenbot_send", { request: payload });
      }
    } catch (err) {
      setSending(false);
      setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
    }
  };

  const handleToggleDictation = () => {
    if (recording) {
      stopDictation();
    } else {
      void startDictation();
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      handleClose();
    } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void handleSend();
    }
  };

  if (!shot) return null;

  return (
    <div
      data-testid="screenbot-overlay"
      className="fixed inset-0 flex flex-col justify-end items-center p-6 select-none"
      style={{ background: "transparent" }}
    >
      {/* Frozen display capture thumbnail backdrop */}
      {shot.previewDataUrl && (
        <img
          src={shot.previewDataUrl}
          alt={t("screenbotTitle")}
          className="fixed inset-0 w-full h-full object-cover pointer-events-none opacity-95"
        />
      )}

      {/* Interactive Liquid Glass Floating Question Capsule */}
      <div
        ref={capsuleRef}
        className="relative z-10 w-full max-w-[640px] bs-glass-floating rounded-[var(--radius-xl)] p-4 space-y-3 shadow-2xl"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <Sparkles className="w-4 h-4 text-[var(--accent-text)] shrink-0" strokeWidth={1.75} />
            <span className="text-h3 text-[var(--text-primary)] truncate">{t("screenbotTitle")}</span>
            <Badge tone="neutral" size="sm">
              {shot.width}×{shot.height}
            </Badge>
          </div>
          <div className="flex items-center gap-1">
            {(onRecapture || isTauriRuntime()) && (
              <Button
                variant="ghost"
                size="xs"
                leftIcon={<Camera strokeWidth={1.75} />}
                onClick={handleRecapture}
              >
                {t("screenbotRecaptureBtn")}
              </Button>
            )}
            <Button
              variant="ghost"
              size="xs"
              leftIcon={<ExternalLink strokeWidth={1.75} />}
              onClick={() => {
                if (selectedBotId) {
                  onOpenChat?.(selectedBotId);
                  if (isTauriRuntime()) {
                    void invoke("screenbot_open_chat", { botId: selectedBotId }).catch(() => {});
                  }
                }
              }}
            >
              {t("screenbotOpenChat")}
            </Button>
            <IconButton label={t("close")} size="sm" onClick={handleClose}>
              <X strokeWidth={1.75} />
            </IconButton>
          </div>
        </div>

        {/* Bot Selector Pills */}
        <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("screenbotTargetBotLabel")}>
          {shot.bots.map((bot) => {
            const active = bot.id === selectedBotId;
            return (
              <Button
                key={bot.id}
                size="xs"
                pill
                variant={active ? "primary" : "secondary"}
                onClick={() => {
                  setSelectedBotId(bot.id);
                  syncDraft(draft, bot.id);
                }}
              >
                @{bot.name}
              </Button>
            );
          })}
        </div>

        {/* Question Composer */}
        <textarea
          value={draft}
          onChange={(e) => syncDraft(e.target.value)}
          onFocus={() => {
            if (isTauriRuntime()) void invoke("screenbot_focus").catch(() => {});
          }}
          onKeyDown={handleKeyDown}
          rows={3}
          maxLength={100_000}
          placeholder={t("screenbotPlaceholder")}
          className="w-full rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-input)] px-3 py-2 text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none resize-none"
        />

        {errorMsg && (
          <div className="text-caption text-[var(--status-danger-fg)]">{errorMsg}</div>
        )}

        <div className="flex items-center justify-between gap-2">
          <Button
            variant={recording ? "danger" : "secondary"}
            size="sm"
            disabled={transcribing || sending}
            leftIcon={recording ? <MicOff strokeWidth={1.75} /> : <Mic strokeWidth={1.75} />}
            onClick={handleToggleDictation}
          >
            {transcribing
              ? t("screenbotDictating")
              : recording
                ? t("screenbotDictateStop")
                : t("screenbotDictateStart")}
          </Button>

          <Button
            variant="primary"
            size="sm"
            disabled={!selectedBotId || sending}
            leftIcon={sending ? <Spinner size={14} /> : <Send strokeWidth={1.75} />}
            onClick={() => void handleSend()}
          >
            {sending ? t("screenbotSending") : t("sendBtn")}
          </Button>
        </div>
      </div>
    </div>
  );
}
