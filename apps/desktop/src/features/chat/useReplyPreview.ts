import { AccountPreferenceContext } from "../../lib/account-preferences";
import { useContext, useEffect, useMemo, useRef, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import type { ChatMessage, ReplyPreviewItem, ReplyPreviewSnapshot } from "../../lib/types";

export interface ActiveReplyPreview {
  runId: string;
  botId: string | null;
  text: string;
  revision: number;
  awaitingDelivery?: boolean;
  retractedAt?: number;
}

export interface ReplyPreviewState {
  lastRevision: number;
  previews: Record<string, ActiveReplyPreview>;
  completedRunIds: Set<string>;
}

export function createInitialReplyPreviewState(): ReplyPreviewState {
  return {
    lastRevision: 0,
    previews: {},
    completedRunIds: new Set(),
  };
}

function normalizeItems(snap: ReplyPreviewSnapshot): ReplyPreviewItem[] {
  if (Array.isArray(snap.previews) && snap.previews.length > 0) {
    return snap.previews;
  }
  const runId = snap.runId ?? snap.clientId?.replace(/^text:/, "") ?? null;
  if (!runId && !snap.active && !snap.retracted) {
    return [];
  }
  return [
    {
      channelId: snap.channelId,
      revision: snap.revision,
      active: snap.active,
      clientId: snap.clientId,
      botId: snap.botId ?? "",
      runId,
      text: snap.text,
      retracted: snap.retracted,
      reason: snap.reason ?? null,
      updatedAt: snap.updatedAt,
    },
  ];
}

/**
 * Pure state transition for incoming reply-preview snapshots.
 * Enforces monotonic revision ordering, completed-run deduplication, delivered-retract hold,
 * and tool-retract re-activation within the same run.
 */
export function applyReplyPreviewSnapshot(
  state: ReplyPreviewState,
  snap: ReplyPreviewSnapshot,
  now = Date.now(),
): { next: ReplyPreviewState; shouldRefreshHistory: boolean } {
  if (snap.revision < state.lastRevision) {
    return { next: state, shouldRefreshHistory: false };
  }

  let shouldRefreshHistory = false;
  const nextPreviews: Record<string, ActiveReplyPreview> = { ...state.previews };
  const nextCompleted = new Set(state.completedRunIds);

  for (const item of normalizeItems(snap)) {
    const runId = item.runId ?? item.clientId?.replace(/^text:/, "") ?? null;
    if (!runId) continue;

    // Never re-activate a run that already completed/persisted.
    if (nextCompleted.has(runId)) {
      delete nextPreviews[runId];
      continue;
    }

    const existing = nextPreviews[runId];
    if (existing && item.revision < existing.revision) {
      continue;
    }

    if (item.active && !item.retracted) {
      nextPreviews[runId] = {
        runId,
        botId: item.botId || existing?.botId || null,
        text: item.text,
        revision: item.revision,
        awaitingDelivery: false,
      };
    } else if (item.retracted) {
      if (item.reason === "delivered") {
        // Hold bubble while refreshing history so persisted message replaces it in-place.
        shouldRefreshHistory = true;
        if (existing) {
          nextPreviews[runId] = {
            ...existing,
            revision: item.revision,
            awaitingDelivery: true,
            retractedAt: existing.retractedAt ?? now,
          };
        }
      } else {
        // stopped / error / silent / tool: remove bubble immediately.
        // For "tool", do NOT mark completed so the next text step in the same run can stream.
        delete nextPreviews[runId];
        if (item.reason && item.reason !== "tool") {
          nextCompleted.add(runId);
        }
      }
    }
  }

  return {
    next: {
      lastRevision: Math.max(state.lastRevision, snap.revision),
      previews: nextPreviews,
      completedRunIds: nextCompleted,
    },
    shouldRefreshHistory,
  };
}

// Files and their captions can precede the final text in the same run.
export function finalReplyRunId(message: ChatMessage): string | null {
  return message.attachments?.length ? null : message.sourceRunId ?? null;
}

export function reconcilePreviewsWithMessages(
  state: ReplyPreviewState,
  messages: ChatMessage[],
): ReplyPreviewState {
  let changed = false;
  const nextPreviews = { ...state.previews };
  const nextCompleted = new Set(state.completedRunIds);

  for (const msg of messages) {
    const srcRun = finalReplyRunId(msg);
    if (!srcRun) continue;
    if (!nextCompleted.has(srcRun)) {
      nextCompleted.add(srcRun);
      changed = true;
    }
    if (srcRun in nextPreviews) {
      delete nextPreviews[srcRun];
      changed = true;
    }
  }

  if (!changed) return state;
  return {
    lastRevision: state.lastRevision,
    previews: nextPreviews,
    completedRunIds: nextCompleted,
  };
}

/**
 * Remove bubbles whose `delivered` retraction timed out after 5 seconds without matching history.
 */
export function pruneExpiredDeliveredPreviews(
  state: ReplyPreviewState,
  now = Date.now(),
  maxWaitMs = 5_000,
): ReplyPreviewState {
  let changed = false;
  const nextPreviews = { ...state.previews };
  const nextCompleted = new Set(state.completedRunIds);

  for (const [runId, preview] of Object.entries(nextPreviews)) {
    if (preview.awaitingDelivery && preview.retractedAt && now - preview.retractedAt >= maxWaitMs) {
      delete nextPreviews[runId];
      nextCompleted.add(runId);
      changed = true;
    }
  }

  if (!changed) return state;
  return {
    lastRevision: state.lastRevision,
    previews: nextPreviews,
    completedRunIds: nextCompleted,
  };
}

export interface UseReplyPreviewOptions {
  api: WorkspaceApi | null;
  channelId: string | null;
  messages: ChatMessage[];
  refreshSeq: number;
  onRefreshHistory: () => void;
}

export function useReplyPreview({
  api,
  channelId,
  messages,
  refreshSeq,
  onRefreshHistory,
}: UseReplyPreviewOptions): ActiveReplyPreview[] {
  const accountStream = useContext(AccountPreferenceContext)?.streamBotReplies;
  const [fallbackEnabled, setEnabled] = useState(true);
  const enabled = accountStream ?? fallbackEnabled;
  const [state, setState] = useState<ReplyPreviewState>(createInitialReplyPreviewState);
  const stateRef = useRef<ReplyPreviewState>(state);
  stateRef.current = state;
  const refreshHistoryRef = useRef(onRefreshHistory);
  refreshHistoryRef.current = onRefreshHistory;

  // Reset state on channel switch.
  useEffect(() => {
    const initial = createInitialReplyPreviewState();
    stateRef.current = initial;
    setState(initial);
  }, [channelId]);

  // Re-read `streamBotReplies` when opening a channel or receiving settings/event refresh.
  useEffect(() => {
    if (accountStream !== undefined || !api?.getFeatureSettings || !channelId) return;
    let cancelled = false;
    void api
      .getFeatureSettings()
      .then((settings) => {
        if (!cancelled) {
          setEnabled(settings.streamBotReplies !== false);
        }
      })
      .catch(() => {
        // Default to true when settings endpoint is unavailable.
      });
    return () => {
      cancelled = true;
    };
  }, [api, channelId, refreshSeq, accountStream]);

  // Reconcile persisted messages whenever history updates.
  useEffect(() => {
    setState((prev) => {
      const next = reconcilePreviewsWithMessages(prev, messages);
      stateRef.current = next;
      return next;
    });
  }, [messages]);

  // Expire any delivered-retracted bubble if history did not arrive within 5s.
  const hasAwaiting = Object.values(state.previews).some((p) => p.awaitingDelivery);
  useEffect(() => {
    if (!hasAwaiting) return;
    const timer = window.setInterval(() => {
      setState((prev) => {
        const next = pruneExpiredDeliveredPreviews(prev, Date.now(), 5_000);
        stateRef.current = next;
        return next;
      });
    }, 500);
    return () => window.clearInterval(timer);
  }, [hasAwaiting]);

  // Long-poll `/api/v0/channels/{id}/reply-preview?after=<rev>&timeout_ms=25000`.
  useEffect(() => {
    if (!api || !api.getReplyPreview || !channelId || !enabled) {
      setState((prev) => {
        if (Object.keys(prev.previews).length === 0) return prev;
        const cleared = { ...prev, previews: {} };
        stateRef.current = cleared;
        return cleared;
      });
      return;
    }

    let cancelled = false;
    let activeController: AbortController | null = null;

    const runLoop = async () => {
      while (!cancelled) {
        if (typeof document !== "undefined" && document.hidden) {
          await new Promise<void>((resolve) => {
            const onVisible = () => {
              if (!document.hidden) {
                document.removeEventListener("visibilitychange", onVisible);
                resolve();
              }
            };
            document.addEventListener("visibilitychange", onVisible);
          });
          if (cancelled) break;
        }

        const controller = new AbortController();
        activeController = controller;
        try {
          const after = stateRef.current.lastRevision;
          const snap = await api.getReplyPreview!(channelId, after, 25_000, controller.signal);
          if (cancelled) break;
          const { next, shouldRefreshHistory } = applyReplyPreviewSnapshot(
            stateRef.current,
            snap,
          );
          if (next !== stateRef.current) {
            stateRef.current = next;
            setState(next);
          }
          if (shouldRefreshHistory) {
            refreshHistoryRef.current();
          }
          // Brief backoff when server returned unchanged revision after timeout
          if (snap.revision <= after) {
            await new Promise((r) => window.setTimeout(r, 150));
          }
        } catch {
          if (cancelled) break;
          await new Promise((r) => window.setTimeout(r, 1_000));
        }
      }
    };

    const onVisibilityChange = () => {
      if (document.hidden) {
        activeController?.abort();
      }
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }

    void runLoop();

    return () => {
      cancelled = true;
      activeController?.abort();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
    };
  }, [api, channelId, enabled]);

  return useMemo(
    () =>
      Object.values(state.previews)
        .filter((p) => p.text.trim().length > 0)
        .sort((a, b) => a.revision - b.revision),
    [state.previews],
  );
}
