import { useCallback, useEffect, useRef, useState } from "react";

/** Distance from the bottom (px) within which scrolling down re-attaches to the bottom. */
export const ATTACH_THRESHOLD_PX = 80;
/** Distance from the bottom (px) after which the one-click return-to-bottom button appears. */
export const SCROLL_TO_BOTTOM_THRESHOLD_PX = 200;
/** Time constant of the follow glide; ~95% of a newly added line is revealed within 3 tau. */
const FOLLOW_TAU_MS = 70;
const MAX_FRAME_MS = 64;

export interface StickToBottom {
  /** Callback ref for the scroll container. */
  scrollRef: (el: HTMLElement | null) => void;
  /** Callback ref for the element whose size grows with the transcript. */
  contentRef: (el: HTMLElement | null) => void;
  /** Scroll handler for the container (detects the reader leaving / returning to the bottom). */
  onScroll: () => void;
  /** Whether new content should keep the view pinned to the bottom. */
  isStuck: () => boolean;
  /** Whether the reader has scrolled up far enough to display a return-to-bottom button. */
  showScrollToBottom: boolean;
  /** Re-attach and glide to the bottom (or jump when `instant` or the distance is large). */
  scrollToBottom: (instant?: boolean) => void;
  /** Follow growth if still attached. */
  follow: () => void;
}

function prefersReducedMotion(): boolean {
  return Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
}

/**
 * Stick-to-bottom scrolling for a streaming transcript.
 *
 * Content growth is observed with `ResizeObserver` (the reveal grows the bubble every frame
 * without re-rendering the transcript) and followed with an eased glide instead of per-line
 * jumps. The reader detaches by scrolling up (wheel up, drag, keys) and re-attaches by scrolling
 * back down near the bottom; programmatic glides and browser clamping on shrink never detach.
 */
export function useStickToBottom(): StickToBottom {
  const scrollElRef = useRef<HTMLElement | null>(null);
  const contentElRef = useRef<HTMLElement | null>(null);
  const stuckRef = useRef(true);
  const lastTopRef = useRef(0);
  const rafRef = useRef(0);
  const lastFrameRef = useRef<number | null>(null);
  const observerRef = useRef<ResizeObserver | null>(null);
  const showScrollToBottomRef = useRef(false);
  const [showScrollToBottom, setShowScrollToBottom] = useState(false);

  const setVisible = useCallback((next: boolean) => {
    if (showScrollToBottomRef.current === next) return;
    showScrollToBottomRef.current = next;
    setShowScrollToBottom(next);
  }, []);

  const syncVisibility = useCallback(
    (el: HTMLElement | null) => {
      if (!el || stuckRef.current) {
        setVisible(false);
        return;
      }
      const distance = Math.max(0, el.scrollHeight - el.clientHeight - el.scrollTop);
      if (distance >= SCROLL_TO_BOTTOM_THRESHOLD_PX) {
        setVisible(true);
      } else if (distance <= ATTACH_THRESHOLD_PX) {
        setVisible(false);
      }
    },
    [setVisible],
  );

  const stop = useCallback(() => {
    if (rafRef.current) window.cancelAnimationFrame(rafRef.current);
    rafRef.current = 0;
    lastFrameRef.current = null;
  }, []);

  const jump = useCallback(() => {
    const el = scrollElRef.current;
    if (!el) return;
    stop();
    el.scrollTop = Math.max(0, el.scrollHeight - el.clientHeight);
    lastTopRef.current = el.scrollTop;
  }, [stop]);

  const step = useCallback(
    (now: number) => {
      rafRef.current = 0;
      const el = scrollElRef.current;
      if (!el || !stuckRef.current) {
        lastFrameRef.current = null;
        return;
      }
      const target = Math.max(0, el.scrollHeight - el.clientHeight);
      const gap = target - el.scrollTop;
      if (gap <= 0.5) {
        lastFrameRef.current = null;
        return;
      }
      // Far away (history load, channel switch, huge block): jump rather than scroll through it.
      if (gap > el.clientHeight) {
        el.scrollTop = target;
        lastTopRef.current = el.scrollTop;
        lastFrameRef.current = null;
        return;
      }
      const dt =
        lastFrameRef.current === null ? 16 : Math.min(MAX_FRAME_MS, now - lastFrameRef.current);
      lastFrameRef.current = now;
      const advance = gap < 1 ? gap : Math.max(1, gap * (1 - Math.exp(-dt / FOLLOW_TAU_MS)));
      el.scrollTop = Math.min(target, el.scrollTop + advance);
      lastTopRef.current = el.scrollTop;
      rafRef.current = window.requestAnimationFrame(step);
    },
    [],
  );

  const follow = useCallback(() => {
    if (!stuckRef.current) return;
    const el = scrollElRef.current;
    if (!el) return;
    // A side pane is sliding and the column re-wrapped: the height change is layout, not new
    // content, so stay glued to the bottom instead of visibly easing toward it.
    if (
      typeof window.requestAnimationFrame !== "function" ||
      prefersReducedMotion() ||
      el.closest("[data-chat-reflow]")
    ) {
      jump();
      return;
    }
    if (!rafRef.current) rafRef.current = window.requestAnimationFrame(step);
  }, [jump, step]);

  const scrollToBottom = useCallback(
    (instant = false) => {
      stuckRef.current = true;
      setVisible(false);
      if (instant) jump();
      else follow();
    },
    [follow, jump, setVisible],
  );

  const onScroll = useCallback(() => {
    const el = scrollElRef.current;
    if (!el) return;
    const top = el.scrollTop;
    const movedUp = top < lastTopRef.current - 1;
    lastTopRef.current = top;
    const distance = Math.max(0, el.scrollHeight - el.clientHeight - top);
    if (movedUp && distance > 1) {
      // The reader scrolled up (clamping after content shrinks leaves distance at 0).
      stuckRef.current = false;
      stop();
    } else if (!movedUp && distance <= ATTACH_THRESHOLD_PX) {
      stuckRef.current = true;
    }
    syncVisibility(el);
  }, [stop, syncVisibility]);

  const onWheel = useCallback(
    (event: WheelEvent) => {
      const el = scrollElRef.current;
      if (event.deltaY < 0 && el && el.scrollHeight > el.clientHeight) {
        stuckRef.current = false;
        stop();
        syncVisibility(el);
      }
    },
    [stop, syncVisibility],
  );

  const observe = useCallback(() => {
    observerRef.current?.disconnect();
    observerRef.current = null;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      follow();
      syncVisibility(scrollElRef.current);
    });
    if (scrollElRef.current) observer.observe(scrollElRef.current);
    if (contentElRef.current) observer.observe(contentElRef.current);
    observerRef.current = observer;
  }, [follow, syncVisibility]);

  const scrollRef = useCallback(
    (el: HTMLElement | null) => {
      scrollElRef.current?.removeEventListener("wheel", onWheel);
      scrollElRef.current = el;
      if (el) {
        el.addEventListener("wheel", onWheel, { passive: true });
        lastTopRef.current = el.scrollTop;
      }
      observe();
    },
    [observe, onWheel],
  );

  const contentRef = useCallback(
    (el: HTMLElement | null) => {
      contentElRef.current = el;
      observe();
    },
    [observe],
  );

  useEffect(
    () => () => {
      stop();
      observerRef.current?.disconnect();
      scrollElRef.current?.removeEventListener("wheel", onWheel);
    },
    [onWheel, stop],
  );

  const isStuck = useCallback(() => stuckRef.current, []);

  return {
    scrollRef,
    contentRef,
    onScroll,
    isStuck,
    showScrollToBottom,
    scrollToBottom,
    follow,
  };
}
