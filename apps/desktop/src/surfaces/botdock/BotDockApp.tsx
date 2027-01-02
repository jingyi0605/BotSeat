import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Clock, Target, Upload } from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import { DockBotAvatar } from "./DockBotAvatar";
import { DockComposer, useDockComposer, type DockComposerDelivery } from "./dock-composer";
import {
  formatSurfaceError,
  isTauriRuntime,
  type BotDockBotItem,
  type BotDockDroppedFileItem,
  type BotDockRosterItem,
  type BotDockSendPayload,
  type BotDockStateView,
  type BotDockSurfaceKind,
  type DockComposerAnchor,
  type DockSide,
} from "./types";

export type {
  BotDockBotItem,
  BotDockDroppedFileItem,
  BotDockRosterItem,
  BotDockStateView,
  BotDockSurfaceKind,
  DockComposerAnchor,
  DockSide,
} from "./types";

/** Avatars stacked in the capsule; the rest collapse into a "+N" chip. */
const MAX_VISIBLE_BOTS = 4;
/** A press that moves farther than this is a drag of the capsule, not a click. */
const DRAG_THRESHOLD = 4;

const badgeText = (count: number) => (count > 99 ? "99+" : String(count));

export interface BotDockAppProps {
  surface?: BotDockSurfaceKind;
  initialState?: BotDockStateView | null;
  initialDroppedFiles?: BotDockDroppedFileItem[];
  initialSide?: DockSide;
  initialComposerAnchor?: DockComposerAnchor | null;
  onOpenBot?: (botId: string | null) => void;
  onOpenGoals?: () => void;
  onContextAction?: (
    action: "open_app" | "snooze" | "disable",
    snooze?: "5m" | "30m" | "1h" | "today",
  ) => void;
  onSend?: (payload: BotDockSendPayload) => Promise<void> | void;
  onCloseComposer?: () => void;
}

function resolveSurfaceParam(): BotDockSurfaceKind {
  if (typeof window === "undefined") return "dock";
  const val = new URLSearchParams(window.location.search).get("surface");
  if (val === "invitation" || val === "composer") return val;
  return "dock";
}

/**
 * The dock windows follow the app's appearance: an explicit light/dark wins, anything else
 * ("system") follows the operating system and keeps following it while it changes.
 */
function useDockTheme(appearance: string | undefined) {
  useEffect(() => {
    const root = document.documentElement;
    if (appearance === "dark" || appearance === "light") {
      root.dataset.theme = appearance;
      return;
    }
    const query = window.matchMedia?.("(prefers-color-scheme: dark)");
    const apply = () => {
      root.dataset.theme = query?.matches ? "dark" : "light";
    };
    apply();
    query?.addEventListener("change", apply);
    return () => query?.removeEventListener("change", apply);
  }, [appearance]);
}

/**
 * The BotDock floating surfaces, laid out like the OutcomeGo dock:
 * - `dock`: a glass capsule with the planet button, the Bots that have something waiting
 *   (overlapped, red unread / yellow goal badges) and a goals entry. Drags with the host cursor
 *   poller; a press that moved is never a click.
 * - `invitation`: the file-drop panel wired to Tauri's native drag-and-drop events.
 * - `composer`: the quick-send panel (`@Bot` picker, target chip, chat/goal mode, attachments).
 *   Its window follows the panel's size.
 */
export function BotDockApp({
  surface: surfaceProp,
  initialState = null,
  initialDroppedFiles = [],
  initialSide = "left",
  initialComposerAnchor = null,
  onOpenBot,
  onOpenGoals,
  onContextAction,
  onSend,
  onCloseComposer,
}: BotDockAppProps) {
  const surface = surfaceProp ?? resolveSurfaceParam();
  const [state, setState] = useState<BotDockStateView | null>(initialState);
  const [menuOpen, setMenuOpen] = useState(false);
  const [messageShake, setMessageShake] = useState(false);
  const [dockSide, setDockSide] = useState<DockSide>(initialSide);
  const [composerMotion, setComposerMotion] = useState<{
    anchor: DockComposerAnchor;
    open: boolean;
  } | null>(() => (initialComposerAnchor ? { anchor: initialComposerAnchor, open: true } : null));
  const [surfaceVisible, setSurfaceVisible] = useState<boolean>(() => !isTauriRuntime());
  const [dockBranding, setDockBranding] = useState<{
    mascotDataUrl: string | null;
    shortName: string | null;
  }>({ mascotDataUrl: null, shortName: null });

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    void invoke<{ mascotDataUrl?: string | null; shortName?: string | null }>(
      "branding_get_botdock_state",
    )
      .then((res) => {
        if (!disposed && res) {
          setDockBranding({
            mascotDataUrl: res.mascotDataUrl ?? null,
            shortName: res.shortName ?? null,
          });
        }
      })
      .catch(() => {});

    let unsub: (() => void) | null = null;
    void listen<{ mascotDataUrl?: string | null; shortName?: string | null }>(
      "botseat:branding-updated",
      (ev) => {
        if (!disposed) {
          setDockBranding({
            mascotDataUrl: ev.payload?.mascotDataUrl ?? null,
            shortName: ev.payload?.shortName ?? null,
          });
        }
      },
    ).then((fn) => {
      if (disposed) fn();
      else unsub = fn;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  }, []);

  // The first Bot in the roster is the main Bot, the composer's default recipient.
  const roster = useMemo<BotDockRosterItem[]>(() => {
    const items = state?.roster ?? [];
    return [...items].sort((a, b) => Number(b.isPrimary === true) - Number(a.isPrimary === true));
  }, [state?.roster]);
  const composer = useDockComposer(roster);
  const { replaceAttachments, settle, fail } = composer;

  const frameRef = useRef<HTMLDivElement | null>(null);
  const leaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hoverSentRef = useRef(false);
  const reportedRef = useRef("");
  const suppressClickRef = useRef(false);
  const dragStateRef = useRef<{
    startX: number;
    startY: number;
    offsetX: number;
    offsetY: number;
    dragging: boolean;
  } | null>(null);

  useDockTheme(state?.appearance);

  const locale: Locale = state?.locale === "en-US" ? "en-US" : "zh-CN";
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);

  useEffect(() => {
    if (!initialState) return;
    setState(initialState);
  }, [initialState]);

  useEffect(() => {
    if (initialDroppedFiles.length > 0) replaceAttachments(initialDroppedFiles);
  }, [initialDroppedFiles, replaceAttachments]);

  // The host sizes the window to the surface's frame (capsule, or composer panel), so the window
  // never shows more than what is drawn. Like OutcomeGo, wait until state hydrates before sizing
  // the composer so an empty pre-warmed container never overwrites the composer's real dimensions.
  const hasState = state !== null;
  useLayoutEffect(() => {
    if (!isTauriRuntime() || surface === "invitation" || (surface === "composer" && !hasState)) {
      return;
    }
    const frame = frameRef.current;
    if (!frame || typeof ResizeObserver === "undefined") return;
    const report = () => {
      const rect = frame.getBoundingClientRect();
      // Guard against older WebKit versions where `getBoundingClientRect()` omits CSS `zoom`.
      const zoom = Number.parseFloat(getComputedStyle(frame).zoom) || 1;
      const width = Math.max(rect.width, frame.offsetWidth * zoom);
      const height = Math.max(rect.height, frame.offsetHeight * zoom);
      const w = Math.max(44, Math.ceil(width));
      const h = Math.max(44, Math.ceil(height));
      const key = `${surface}:${w}x${h}`;
      if (key === reportedRef.current) return;
      reportedRef.current = key;
      void invoke("botdock_resize", { width: w, height: h }).catch(() => {});
    };
    report();
    const observer = new ResizeObserver(report);
    observer.observe(frame);
    return () => observer.disconnect();
  }, [surface, hasState]);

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
                if (!disposed) replaceAttachments(files);
              })
              .catch((err) => {
                if (!disposed) fail(formatSurfaceError(err, t("botdockDeliveryFailed")));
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
  }, [surface, t, replaceAttachments, fail]);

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

    let liveSideReceived = false;
    let liveAnchorReceived = false;
    let liveVisibleReceived = false;

    const applyState = (next: BotDockStateView | null) => setState(next);

    void invoke<{
      surface?: string;
      state: BotDockStateView | null;
      droppedFiles: BotDockDroppedFileItem[];
      side?: DockSide;
      composerAnchor?: DockComposerAnchor | null;
    }>("botdock_get_state")
      .then((snap) => {
        if (disposed) return;
        if (snap.state) applyState(snap.state);
        if (snap.droppedFiles?.length) replaceAttachments(snap.droppedFiles);
        if (!liveSideReceived && (snap.side === "left" || snap.side === "right")) {
          setDockSide(snap.side);
        }
        if (!liveAnchorReceived && snap.composerAnchor) {
          setComposerMotion({ anchor: snap.composerAnchor, open: true });
        }
        if (!liveVisibleReceived && surface === "composer" && snap.surface === "composer") {
          setSurfaceVisible(true);
        }
      })
      .catch(() => {});

    bind<{ state: BotDockStateView | null; droppedFiles: BotDockDroppedFileItem[] }>(
      "botdock:state",
      (payload) => {
        applyState(payload.state);
        if (payload.droppedFiles) replaceAttachments(payload.droppedFiles);
      },
    );

    bind<DockSide>("botdock:side", (side) => {
      if (side === "left" || side === "right") {
        liveSideReceived = true;
        setDockSide(side);
      }
    });

    bind<DockComposerAnchor | null>("botdock:composer-anchor", (anchor) => {
      liveAnchorReceived = true;
      setComposerMotion((previous) => {
        if (anchor) return { anchor, open: true };
        if (!previous || !previous.open) return previous;
        return { ...previous, open: false };
      });
    });

    bind<boolean>("botdock:surface-visible", (visible) => {
      liveVisibleReceived = true;
      setSurfaceVisible(visible === true);
    });

    bind<BotDockDroppedFileItem[]>("botdock:dropped-files", (payload) => {
      replaceAttachments(payload);
    });

    bind<{ ok: boolean; error?: string }>("botdock:delivery-result", (payload) => {
      settle(payload.ok, payload.error);
    });

    bind<{ botId: string }>("botdock:message-arrival", () => setMessageShake(true));

    return () => {
      disposed = true;
      for (const u of unlisteners) u();
    };
  }, [replaceAttachments, settle, surface]);

  // 8ms host cursor-polling drag handlers on the capsule
  useEffect(() => {
    if (!isTauriRuntime() || surface !== "dock") return;

    const onMouseMove = (ev: globalThis.MouseEvent) => {
      const ds = dragStateRef.current;
      if (!ds || ds.dragging) return;
      const dist = Math.hypot(ev.screenX - ds.startX, ev.screenY - ds.startY);
      if (dist >= DRAG_THRESHOLD) {
        ds.dragging = true;
        suppressClickRef.current = true;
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
    if (e.button !== 0 || !isTauriRuntime() || composerMotion?.open) return;
    suppressClickRef.current = false;
    dragStateRef.current = {
      startX: e.screenX,
      startY: e.screenY,
      offsetX: e.clientX,
      offsetY: e.clientY,
      dragging: false,
    };
  };

  // A press that dragged the capsule must not also activate the button it started on.
  const swallowClickAfterDrag = (e: MouseEvent<HTMLDivElement>) => {
    if (!suppressClickRef.current) return;
    suppressClickRef.current = false;
    e.preventDefault();
    e.stopPropagation();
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

  const handleFocusApp = () => {
    onContextAction?.("open_app");
    if (isTauriRuntime()) {
      void invoke("botdock_focus_app").catch(() => {});
    }
  };

  const handleComposerClose = useCallback(() => {
    onCloseComposer?.();
    if (isTauriRuntime()) {
      void invoke("botdock_composer_close").catch(() => {});
    }
  }, [onCloseComposer]);

  const delivery = useMemo<DockComposerDelivery>(
    () => ({
      confirmsAsync: !onSend && isTauriRuntime(),
      deliver: async (payload) => {
        if (onSend) {
          await onSend(payload);
        } else if (isTauriRuntime()) {
          await invoke("botdock_send", { request: payload });
        }
      },
    }),
    [onSend],
  );

  // Surface 2: Global Drag Invitation Zone
  if (surface === "invitation") {
    return (
      <div className="dock-invitation-frame">
        <div data-testid="botdock-invitation-surface" className="dock-invitation">
          <div className="flex items-center gap-3 text-left">
            <span className="dock-invitation-icon">
              <Upload className="w-5 h-5" strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-body-sm font-semibold">{t("botdockInvitationTitle")}</div>
              <div className="text-micro opacity-60">{t("botdockInvitationDesc")}</div>
            </div>
          </div>
        </div>
      </div>
    );
  }

  // Surface 3: Focusable Quick Composer Panel
  if (surface === "composer") {
    return (
      <div
        className="dock-frame dock-composer-frame"
        data-visible={surfaceVisible ? "" : undefined}
        ref={frameRef}
      >
        <div data-testid="botdock-composer-surface">
          {state ? (
            <DockComposer
              locale={locale}
              roster={roster}
              model={composer}
              delivery={delivery}
              visible={surfaceVisible}
              onClose={handleComposerClose}
            />
          ) : null}
        </div>
      </div>
    );
  }

  // Surface 1: the capsule (planet button, overlapped Bots with ringed badges, goals entry)
  const activeBots = state?.bots ?? [];
  const visibleBots = activeBots.slice(0, MAX_VISIBLE_BOTS);
  const hiddenBots = activeBots.length - visibleBots.length;
  const actionCount = state?.outcomes?.action ?? 0;
  const reviewCount = state?.outcomes?.review ?? 0;
  const hasOutcomes = actionCount + reviewCount > 0;
  const outcomeParts = [
    actionCount > 0 ? `${t("botdockGoalsLabel")}: ${actionCount}` : "",
    reviewCount > 0 ? `${t("botdockReviewLabel")}: ${reviewCount}` : "",
  ].filter(Boolean);
  const running = Boolean(state?.anyRunning);
  const runningLabel = running ? t("botdockRunning") : undefined;
  const openLabel = t("botdockIdleHint");

  return (
    <div
      className="dock-frame"
      data-dock-side={dockSide}
      data-standby="true"
      ref={frameRef}
    >
      <div
        className="dock-drop-target"
        data-composer-open={composerMotion?.open || undefined}
        data-composer-x={
          composerMotion ? (composerMotion.anchor.right ? "right" : "left") : undefined
        }
        data-composer-y={
          composerMotion ? (composerMotion.anchor.bottom ? "top" : "bottom") : undefined
        }
      >
        <div
          className="dock-message-motion"
          data-message-shake={messageShake ? "true" : undefined}
          onAnimationEnd={(event) => {
            if (event.target === event.currentTarget && event.animationName === "dock-shake") {
              setMessageShake(false);
            }
          }}
        >
          <div
            aria-label={dockBranding.shortName || "BotSeat"}
            data-testid="botdock-capsule-surface"
            data-running={running ? "" : undefined}
            onMouseDown={handleCapsuleMouseDown}
            onClickCapture={swallowClickAfterDrag}
            onContextMenu={(e: MouseEvent) => {
              e.preventDefault();
              dragStateRef.current = null;
              if (isTauriRuntime()) {
                // Native OS popup menu — never clipped by the capsule window bounds.
                void invoke("botdock_context_menu", { payload: { action: "show_menu" } }).catch(
                  () => {},
                );
              } else {
                setMenuOpen((v) => !v);
              }
            }}
            className="dock-capsule"
          >
            <button
              type="button"
              className="dock-home"
              data-custom-mascot={dockBranding.mascotDataUrl ? "true" : undefined}
              title={runningLabel}
              aria-label={runningLabel ? `${openLabel}, ${runningLabel}` : openLabel}
              style={
                dockBranding.mascotDataUrl
                  ? {
                      backgroundImage: `url("${dockBranding.mascotDataUrl}")`,
                      backgroundSize: "cover",
                      backgroundPosition: "center",
                      borderRadius: "50%",
                    }
                  : undefined
              }
              onClick={handleOpenComposer}
            />

            {(visibleBots.length > 0 || hasOutcomes) && (
              <div className="dock-bots">
                {hasOutcomes && (
                  <button
                    type="button"
                    className="dock-outcomes"
                    aria-label={[t("botdockOutcomesLabel"), ...outcomeParts].join(", ")}
                    title={[t("botdockOutcomesLabel"), ...outcomeParts].join(" · ")}
                    onClick={handleOpenGoals}
                  >
                    <Target aria-hidden="true" className="dock-outcomes-icon" strokeWidth={1.8} />
                    {actionCount > 0 && (
                      <span className="dock-badge dock-badge-goals dock-badge-top">
                        {badgeText(actionCount)}
                      </span>
                    )}
                    {reviewCount > 0 && (
                      <span className="dock-badge dock-badge-review">{badgeText(reviewCount)}</span>
                    )}
                  </button>
                )}
                {visibleBots.map((bot, idx) => (
                  <button
                    key={bot.id}
                    type="button"
                    onClick={() => handleOpenBot(bot)}
                    title={bot.name}
                    aria-label={[
                      bot.name,
                      bot.messages > 0 ? `${t("botdockUnreadLabel")}: ${bot.messages}` : "",
                      bot.goals > 0 ? `${t("botdockOutcomesLabel")}: ${bot.goals}` : "",
                    ]
                      .filter(Boolean)
                      .join(", ")}
                    className="dock-bot"
                    // Earlier Bots sit on top, so each badge stays visible over the next avatar.
                    style={{ zIndex: visibleBots.length - idx }}
                  >
                    <DockBotAvatar bot={bot} size={32} className="dock-avatar" />
                    {bot.messages > 0 && (
                      <span className="dock-badge dock-badge-messages">
                        {badgeText(bot.messages)}
                      </span>
                    )}
                    {bot.goals > 0 && (
                      <span className="dock-badge dock-badge-goals">{badgeText(bot.goals)}</span>
                    )}
                  </button>
                ))}
                {hiddenBots > 0 && (
                  <button type="button" className="dock-more" onClick={handleFocusApp}>
                    +{hiddenBots}
                  </button>
                )}
              </div>
            )}

            {/* Fallback bilingual menu for non-Tauri / Vitest rendering */}
            {menuOpen && (
              <div data-testid="botdock-context-menu" className="dock-menu">
                <button type="button" onClick={() => triggerContextAction("open_app")}>
                  {t("botdockContextOpenApp")}
                </button>
                <hr />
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
                  >
                    <Clock className="w-3 h-3 shrink-0" strokeWidth={1.75} />
                    <span>{label}</span>
                  </button>
                ))}
                <hr />
                <button type="button" data-danger="" onClick={() => triggerContextAction("disable")}>
                  {t("botdockContextDisable")}
                </button>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
