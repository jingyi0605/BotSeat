import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent,
  type MouseEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  Clock,
  FileText,
  MessageSquare,
  Paperclip,
  Send,
  Sparkles,
  Target,
  Upload,
  X,
} from "lucide-react";
import {
  Badge,
  Button,
  CountBadge,
  IconButton,
  SegmentedControl,
  StatusDot,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatByteSize } from "../../lib/attachments";
import type { Locale } from "../../lib/theme";

export type BotDockSurfaceKind = "dock" | "invitation" | "composer";

export interface BotDockBotItem {
  id: string;
  name: string;
  messages: number;
  goals: number;
  running?: boolean;
  channelId?: string | null;
}

export interface BotDockRosterItem {
  id: string;
  name: string;
  title?: string | null;
  isPrimary?: boolean;
  channelId?: string | null;
}

export interface BotDockStateView {
  accountScope: string;
  locale: Locale;
  appearance: string;
  bots: BotDockBotItem[];
  roster: BotDockRosterItem[];
  outcomes?: { action: number; review: number } | null;
  anyRunning?: boolean;
}

export interface BotDockDroppedFileItem {
  id: string;
  fileName: string;
  mimeType: string;
  byteSize: number;
}

export interface BotDockAppProps {
  surface?: BotDockSurfaceKind;
  initialState?: BotDockStateView | null;
  initialDroppedFiles?: BotDockDroppedFileItem[];
  onOpenBot?: (botId: string | null) => void;
  onOpenGoals?: () => void;
  onContextAction?: (
    action: "open_app" | "snooze" | "disable",
    snooze?: "5m" | "30m" | "1h" | "today",
  ) => void;
  onSend?: (payload: {
    botId: string;
    mode: "chat" | "outcome";
    content: string;
    droppedIds: string[];
  }) => Promise<void> | void;
  onCloseComposer?: () => void;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function formatSurfaceError(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message;
    if (typeof rec.code === "string" && rec.code.trim()) return rec.code;
  }
  return fallback;
}

function resolveSurfaceParam(): BotDockSurfaceKind {
  if (typeof window === "undefined") return "dock";
  const val = new URLSearchParams(window.location.search).get("surface");
  if (val === "invitation" || val === "composer") return val;
  return "dock";
}

const AVATAR_TONES = [
  "var(--avatar-indigo)",
  "var(--avatar-amber)",
  "var(--avatar-orchid)",
  "var(--avatar-teal)",
];

/**
 * Credential-free three-surface BotDock Liquid Glass application (Spec 012 Task 4.2, FP-087):
 * - `dock`: compact 44px capsule with red/yellow/blue badges, ResizeObserver inward resize,
 *   8ms host cursor-polling drag (`botdock_drag_start`/`end`), and native OS right-click menu.
 * - `invitation`: centered Liquid Glass file drop invitation wired to Tauri native `onDragDropEvent`
 *   with 80ms drag-leave debounce -> `botdock_dropped_files` (`O_NOFOLLOW` + magic-byte MIME).
 * - `composer`: focusable quick-send panel with Chat/Outcome switch and zero-JSON raw binary
 *   paste staging (`botdock_stage_inline_file`).
 */
export function BotDockApp({
  surface: surfaceProp,
  initialState = null,
  initialDroppedFiles = [],
  onOpenBot,
  onOpenGoals,
  onContextAction,
  onSend,
  onCloseComposer,
}: BotDockAppProps) {
  const surface = surfaceProp ?? resolveSurfaceParam();
  const [state, setState] = useState<BotDockStateView | null>(initialState);
  const [droppedFiles, setDroppedFiles] = useState<BotDockDroppedFileItem[]>(initialDroppedFiles);
  const [menuOpen, setMenuOpen] = useState(false);

  // Composer state
  const [selectedBotId, setSelectedBotId] = useState<string>(initialState?.roster[0]?.id ?? "");
  const [mode, setMode] = useState<"chat" | "outcome">("chat");
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const capsuleRef = useRef<HTMLDivElement | null>(null);
  const leaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hoverSentRef = useRef(false);
  const dragStateRef = useRef<{
    startX: number;
    startY: number;
    offsetX: number;
    offsetY: number;
    dragging: boolean;
  } | null>(null);

  const locale: Locale = state?.locale === "en-US" ? "en-US" : "zh-CN";
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);

  useEffect(() => {
    if (!initialState) return;
    setState(initialState);
    setSelectedBotId((prev) => prev || initialState.roster[0]?.id || "");
  }, [initialState]);

  useEffect(() => {
    if (initialDroppedFiles.length > 0) {
      setDroppedFiles(initialDroppedFiles);
    }
  }, [initialDroppedFiles]);

  // Sync capsule content width dynamically via `botdock_resize` so inward anchoring works
  useEffect(() => {
    if (!isTauriRuntime() || surface !== "dock") return;
    const el = capsuleRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const box = entries[0]?.contentRect;
      if (!box) return;
      const w = Math.max(120, Math.ceil(box.width));
      const h = Math.max(44, Math.ceil(box.height));
      void invoke("botdock_resize", { width: w, height: h }).catch(() => {});
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [surface]);

  // Subscribe to native Tauri v2 drag-and-drop (`onDragDropEvent`) so drops route through
  // Rust `botdock_dropped_files` (`O_NOFOLLOW`, magic-byte MIME, 10 files / 200 MiB)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlistenDrop: (() => void) | null = null;

    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (disposed) return;
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          if (leaveTimerRef.current) {
            clearTimeout(leaveTimerRef.current);
            leaveTimerRef.current = null;
          }
          if ((surface === "dock" || surface === "invitation") && !hoverSentRef.current) {
            hoverSentRef.current = true;
            void invoke("botdock_file_hover", { hovering: true }).catch(() => {});
          }
        } else if (payload.type === "leave") {
          if (surface === "dock" || surface === "invitation") {
            if (leaveTimerRef.current) clearTimeout(leaveTimerRef.current);
            leaveTimerRef.current = setTimeout(() => {
              hoverSentRef.current = false;
              void invoke("botdock_file_hover", { hovering: false }).catch(() => {});
            }, 80);
          }
        } else if (payload.type === "drop") {
          hoverSentRef.current = false;
          if (leaveTimerRef.current) {
            clearTimeout(leaveTimerRef.current);
            leaveTimerRef.current = null;
          }
          const paths = payload.paths ?? [];
          if (paths.length > 0) {
            void invoke<BotDockDroppedFileItem[]>("botdock_dropped_files", { paths })
              .then((files) => {
                if (!disposed) setDroppedFiles(files);
              })
              .catch((err) => {
                if (!disposed) setErrorMsg(formatSurfaceError(err, t("botdockDeliveryFailed")));
              });
          }
        }
      })
      .then((unsub) => {
        if (disposed) {
          unsub();
        } else {
          unlistenDrop = unsub;
        }
      })
      .catch(() => {});

    return () => {
      disposed = true;
      if (leaveTimerRef.current) clearTimeout(leaveTimerRef.current);
      unlistenDrop?.();
    };
  }, [surface, t]);

  // State hydration + host events (with async disposal guard)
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

    void invoke<{ state: BotDockStateView | null; droppedFiles: BotDockDroppedFileItem[] }>(
      "botdock_get_state",
    )
      .then((snap) => {
        if (disposed) return;
        if (snap.state) {
          setState(snap.state);
          setSelectedBotId((prev) => prev || snap.state?.roster[0]?.id || "");
          document.documentElement.dataset.theme =
            snap.state.appearance === "dark" ? "dark" : "light";
        }
        if (snap.droppedFiles?.length) {
          setDroppedFiles(snap.droppedFiles);
        }
      })
      .catch(() => {});

    bind<{ state: BotDockStateView | null; droppedFiles: BotDockDroppedFileItem[] }>(
      "botdock:state",
      (payload) => {
        setState(payload.state);
        if (payload.state) {
          setSelectedBotId((prev) => prev || payload.state?.roster[0]?.id || "");
          document.documentElement.dataset.theme =
            payload.state.appearance === "dark" ? "dark" : "light";
        }
        if (payload.droppedFiles) {
          setDroppedFiles(payload.droppedFiles);
        }
      },
    );

    bind<BotDockDroppedFileItem[]>("botdock:dropped-files", (payload) => {
      setDroppedFiles(payload);
    });

    bind<{ ok: boolean; error?: string }>("botdock:delivery-result", (payload) => {
      setSending(false);
      if (payload.ok) {
        setDraft("");
        setDroppedFiles([]);
        setErrorMsg(null);
      } else {
        setErrorMsg(payload.error || t("botdockDeliveryFailed"));
      }
    });

    return () => {
      disposed = true;
      for (const u of unlisteners) u();
    };
  }, [t]);

  // 8ms host cursor-polling drag handlers on capsule
  useEffect(() => {
    if (!isTauriRuntime() || surface !== "dock") return;

    const onMouseMove = (ev: globalThis.MouseEvent) => {
      const ds = dragStateRef.current;
      if (!ds || ds.dragging) return;
      const dist = Math.hypot(ev.screenX - ds.startX, ev.screenY - ds.startY);
      if (dist >= 4) {
        ds.dragging = true;
        void invoke("botdock_drag_start", {
          offsetX: ds.offsetX,
          offsetY: ds.offsetY,
        }).catch(() => {});
      }
    };

    const onMouseUp = () => {
      const ds = dragStateRef.current;
      dragStateRef.current = null;
      if (ds?.dragging) {
        void invoke("botdock_drag_end").catch(() => {});
      }
    };

    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onMouseUp);
    return () => {
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onMouseUp);
    };
  }, [surface]);

  const handleCapsuleMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !isTauriRuntime()) return;
    dragStateRef.current = {
      startX: e.screenX,
      startY: e.screenY,
      offsetX: e.clientX,
      offsetY: e.clientY,
      dragging: false,
    };
  };

  const triggerContextAction = (
    action: "open_app" | "snooze" | "disable",
    snooze?: "5m" | "30m" | "1h" | "today",
  ) => {
    setMenuOpen(false);
    onContextAction?.(action, snooze);
    if (isTauriRuntime()) {
      void invoke("botdock_context_menu", { payload: { action, snooze } }).catch(() => {});
    }
  };

  const handleOpenGoals = () => {
    onOpenGoals?.();
    if (isTauriRuntime()) {
      void invoke("botdock_open_goals").catch(() => {});
    }
  };

  const handleOpenBot = (bot: BotDockBotItem) => {
    if (bot.messages > 0) {
      onOpenBot?.(bot.id);
      if (isTauriRuntime()) {
        void invoke("botdock_open", { botId: bot.id }).catch(() => {});
      }
    } else if (bot.goals > 0) {
      handleOpenGoals();
    }
  };

  const handleOpenComposer = () => {
    onOpenBot?.(null);
    if (isTauriRuntime()) {
      void invoke("botdock_open", { botId: null }).catch(() => {});
    }
  };

  const handleComposerClose = () => {
    onCloseComposer?.();
    if (isTauriRuntime()) {
      void invoke("botdock_composer_close").catch(() => {});
    }
  };

  // Zero-JSON raw binary staging for pasted files via `botdock_stage_inline_file`
  const handlePasteFiles = async (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = Array.from(e.clipboardData.files ?? []);
    if (files.length === 0) return;

    for (const file of files.slice(0, Math.max(0, 10 - droppedFiles.length))) {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const fileName = file.name || "pasted-file.bin";
      if (isTauriRuntime()) {
        try {
          const meta = await invoke<BotDockDroppedFileItem>("botdock_stage_inline_file", bytes, {
            headers: { "x-file-name": encodeURIComponent(fileName) },
          });
          setDroppedFiles((prev) => [...prev, meta]);
        } catch (err) {
          setErrorMsg(formatSurfaceError(err, t("botdockDeliveryFailed")));
        }
      } else {
        setDroppedFiles((prev) => [
          ...prev,
          {
            id: `paste-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
            fileName,
            mimeType: file.type || "application/octet-stream",
            byteSize: bytes.byteLength,
          },
        ]);
      }
    }
  };

  const handleSend = async () => {
    if (!selectedBotId || sending || (!draft.trim() && droppedFiles.length === 0)) return;
    setSending(true);
    setErrorMsg(null);
    const payload = {
      botId: selectedBotId,
      mode,
      content: draft.trim(),
      droppedIds: droppedFiles.map((f) => f.id),
    };
    try {
      if (onSend) {
        await onSend(payload);
        setSending(false);
        setDraft("");
        setDroppedFiles([]);
      } else if (isTauriRuntime()) {
        await invoke("botdock_send", { request: payload });
      }
    } catch (err) {
      setSending(false);
      setErrorMsg(formatSurfaceError(err, t("botdockDeliveryFailed")));
    }
  };

  const handleComposerKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      handleComposerClose();
    } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void handleSend();
    }
  };

  // Surface 2: Global Drag Invitation Zone
  if (surface === "invitation") {
    return (
      <div
        data-testid="botdock-invitation-surface"
        className="w-full h-full p-3 flex items-center justify-center bs-glass-floating rounded-[var(--radius-xl)] border-2 border-dashed border-[var(--accent)]"
      >
        <div className="flex items-center gap-3 text-left">
          <span className="w-10 h-10 rounded-full bg-[var(--accent-soft)] text-[var(--accent-text)] inline-flex items-center justify-center shrink-0">
            <Upload className="w-5 h-5" strokeWidth={1.75} />
          </span>
          <div>
            <div className="text-body-sm font-semibold text-[var(--text-primary)]">
              {t("botdockInvitationTitle")}
            </div>
            <div className="text-micro text-[var(--text-tertiary)]">
              {t("botdockInvitationDesc")}
            </div>
          </div>
        </div>
      </div>
    );
  }

  // Surface 3: Focusable Quick Composer Panel
  if (surface === "composer") {
    const roster = state?.roster ?? [];
    return (
      <div
        data-testid="botdock-composer-surface"
        className="w-full h-full bs-glass-floating rounded-[var(--radius-xl)] p-3.5 flex flex-col gap-2.5"
      >
        <div className="flex items-center justify-between gap-2">
          <SegmentedControl<"chat" | "outcome">
            ariaLabel={t("botdockTitle")}
            size="xs"
            value={mode}
            onChange={setMode}
            options={[
              {
                value: "chat",
                label: t("botdockModeChat"),
                icon: <MessageSquare strokeWidth={1.75} />,
              },
              {
                value: "outcome",
                label: t("botdockModeOutcome"),
                icon: <Target strokeWidth={1.75} />,
              },
            ]}
          />
          <IconButton label={t("close")} size="sm" onClick={handleComposerClose}>
            <X strokeWidth={1.75} />
          </IconButton>
        </div>

        <div className="flex flex-wrap gap-1">
          {roster.map((bot) => (
            <Button
              key={bot.id}
              size="xs"
              pill
              variant={bot.id === selectedBotId ? "primary" : "secondary"}
              onClick={() => setSelectedBotId(bot.id)}
            >
              @{bot.name}
            </Button>
          ))}
        </div>

        {droppedFiles.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {droppedFiles.map((file) => (
              <span
                key={file.id}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] text-micro text-[var(--text-primary)]"
              >
                <FileText className="w-3 h-3 shrink-0" strokeWidth={1.75} />
                <span className="truncate max-w-[120px]">{file.fileName}</span>
                <span className="text-[var(--text-tertiary)] tabular-nums">
                  {formatByteSize(file.byteSize)}
                </span>
                <button
                  type="button"
                  aria-label={t("cancel")}
                  onClick={() => setDroppedFiles((prev) => prev.filter((f) => f.id !== file.id))}
                  className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                >
                  <X className="w-3 h-3" strokeWidth={1.75} />
                </button>
              </span>
            ))}
          </div>
        )}

        <textarea
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onPaste={(e) => void handlePasteFiles(e)}
          onKeyDown={handleComposerKeyDown}
          rows={3}
          placeholder={t("botdockComposerPlaceholder")}
          className="flex-1 w-full rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-2 text-body-sm text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none resize-none"
        />

        {errorMsg && <div className="text-micro text-[var(--status-danger-fg)]">{errorMsg}</div>}

        <div className="flex items-center justify-between gap-2">
          <span className="inline-flex items-center gap-1 text-micro text-[var(--text-tertiary)]">
            <Paperclip className="w-3 h-3" strokeWidth={1.75} />
            {t("botdockDropHint")}
          </span>
          <Button
            variant="primary"
            size="xs"
            disabled={!selectedBotId || sending || (!draft.trim() && droppedFiles.length === 0)}
            leftIcon={<Send strokeWidth={1.75} />}
            onClick={() => void handleSend()}
          >
            {t("sendBtn")}
          </Button>
        </div>
      </div>
    );
  }

  // Surface 1: Compact 44px Liquid Glass Capsule
  const activeBots = state?.bots ?? [];
  const totalUnread = activeBots.reduce((sum, b) => sum + b.messages, 0);
  const actionCount = state?.outcomes?.action ?? 0;
  const reviewCount = state?.outcomes?.review ?? 0;

  return (
    <div
      ref={capsuleRef}
      data-testid="botdock-capsule-surface"
      onMouseDown={handleCapsuleMouseDown}
      onContextMenu={(e: MouseEvent) => {
        e.preventDefault();
        if (isTauriRuntime()) {
          // Native OS popup menu — never clipped by the 44px capsule window bounds!
          void invoke("botdock_context_menu", { payload: { action: "show_menu" } }).catch(() => {});
        } else {
          setMenuOpen((v) => !v);
        }
      }}
      className="relative inline-flex items-center gap-2 h-[44px] px-3 bs-glass-floating rounded-full select-none cursor-grab active:cursor-grabbing"
    >
      {state?.anyRunning && <StatusDot tone="success" pulse />}

      {activeBots.length > 0 ? (
        <div className="flex items-center gap-1.5">
          {activeBots.slice(0, 4).map((bot, idx) => (
            <button
              key={bot.id}
              type="button"
              onClick={() => handleOpenBot(bot)}
              title={bot.name}
              className="relative w-7 h-7 rounded-full inline-flex items-center justify-center text-[11px] font-semibold cursor-pointer transition-transform hover:scale-105"
              style={{
                background: AVATAR_TONES[idx % AVATAR_TONES.length],
                color: "var(--avatar-fg)",
              }}
            >
              {bot.name.slice(0, 1).toUpperCase()}
              {bot.messages > 0 && (
                <span className="absolute -top-1 -right-1">
                  <CountBadge count={bot.messages} tone="danger" size="sm" />
                </span>
              )}
            </button>
          ))}
        </div>
      ) : (
        <button
          type="button"
          onClick={handleOpenComposer}
          className="inline-flex items-center gap-1.5 text-caption font-medium text-[var(--text-primary)] cursor-pointer"
        >
          <Sparkles className="w-3.5 h-3.5 text-[var(--accent-text)]" strokeWidth={1.75} />
          <span>{t("botdockIdleHint")}</span>
        </button>
      )}

      {/* Red unread / Yellow action / Blue review global counters */}
      <div className="flex items-center gap-1">
        {totalUnread > 0 && (
          <Badge tone="danger" size="sm" aria-label={t("botdockUnreadLabel")}>
            {totalUnread}
          </Badge>
        )}
        {actionCount > 0 && (
          <button
            type="button"
            aria-label={t("botdockGoalsLabel")}
            onClick={handleOpenGoals}
            className="cursor-pointer"
          >
            <Badge tone="warning" size="sm">
              {actionCount}
            </Badge>
          </button>
        )}
        {reviewCount > 0 && (
          <button
            type="button"
            aria-label={t("botdockReviewLabel")}
            onClick={handleOpenGoals}
            className="cursor-pointer"
          >
            <Badge tone="info" size="sm">
              {reviewCount}
            </Badge>
          </button>
        )}
      </div>

      {/* Fallback Bilingual Menu for non-Tauri / Vitest rendering */}
      {menuOpen && (
        <div
          data-testid="botdock-context-menu"
          className="absolute bottom-[50px] right-0 min-w-[188px] bs-glass-floating rounded-[var(--radius-md)] p-1.5 shadow-xl space-y-0.5 z-30 text-caption"
        >
          <button
            type="button"
            onClick={() => triggerContextAction("open_app")}
            className="w-full text-left px-2.5 py-1.5 rounded-[var(--radius-sm)] hover:bg-[var(--bg-surface-hover)] text-[var(--text-primary)] cursor-pointer"
          >
            {t("botdockContextOpenApp")}
          </button>
          <div className="my-1 border-t border-[var(--border-hairline)]" />
          {(
            [
              ["5m", t("botdockContextSnooze5m")],
              ["30m", t("botdockContextSnooze30m")],
              ["1h", t("botdockContextSnooze1h")],
              ["today", t("botdockContextSnoozeToday")],
            ] as const
          ).map(([preset, label]) => (
            <button
              key={preset}
              type="button"
              onClick={() => triggerContextAction("snooze", preset)}
              className="w-full flex items-center gap-1.5 text-left px-2.5 py-1.5 rounded-[var(--radius-sm)] hover:bg-[var(--bg-surface-hover)] text-[var(--text-secondary)] cursor-pointer"
            >
              <Clock className="w-3 h-3 shrink-0" strokeWidth={1.75} />
              <span>{label}</span>
            </button>
          ))}
          <div className="my-1 border-t border-[var(--border-hairline)]" />
          <button
            type="button"
            onClick={() => triggerContextAction("disable")}
            className="w-full text-left px-2.5 py-1.5 rounded-[var(--radius-sm)] hover:bg-[var(--bg-surface-hover)] text-[var(--status-danger-fg)] cursor-pointer"
          >
            {t("botdockContextDisable")}
          </button>
        </div>
      )}
    </div>
  );
}
