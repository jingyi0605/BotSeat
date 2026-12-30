import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { StreamPacer } from "../../lib/stream-pacer";
import { healStreamingMarkdown } from "../../lib/streaming-markdown";

/** Text longer than this on first mount (e.g. reopening a chat mid-reply) appears at once. */
const INSTANT_REVEAL_CHARS = 400;

function canAnimate(): boolean {
  if (typeof window === "undefined" || typeof window.requestAnimationFrame !== "function") {
    return false;
  }
  return !window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
}

function frameNow(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

/**
 * Reveals `text` at a smooth, network-independent pace (see `StreamPacer`).
 * `live` is true while the producer may still append; once false the remainder flushes quickly.
 * Returns the visible prefix and whether it has caught up with `text`.
 */
export function useSmoothStreamText(
  text: string,
  live: boolean,
): { text: string; caughtUp: boolean } {
  const [animated] = useState(canAnimate);
  const pacerRef = useRef<StreamPacer | null>(null);
  if (pacerRef.current === null) {
    pacerRef.current = new StreamPacer(text, frameNow(), {
      // A live preview mounts with `live: true` and updates in place when the final message lands.
      // Mounting fresh with `live: false` means the message is already final (e.g. virtual scroll
      // remount or fallback after preview unmount), so never replay the reveal from character 0.
      revealed: !animated || !live || text.length > INSTANT_REVEAL_CHARS,
    });
  }
  const pacer = pacerRef.current;
  const [, setFrame] = useState(0);

  useEffect(() => {
    pacer.update(text, frameNow());
    pacer.setLive(live);
    if (!animated) return;
    let raf = 0;
    const step = (now: number) => {
      if (pacer.tick(now)) setFrame((n) => n + 1);
      if (!pacer.caughtUp) raf = window.requestAnimationFrame(step);
    };
    if (!pacer.caughtUp) raf = window.requestAnimationFrame(step);
    return () => window.cancelAnimationFrame(raf);
  }, [animated, live, pacer, text]);

  if (!animated) return { text, caughtUp: true };
  // The pacer may trail `text` by one render until the effect applies the new snapshot.
  const visible = text.startsWith(pacer.text) ? pacer.text : text.slice(0, pacer.shownLength);
  return { text: visible, caughtUp: visible.length >= text.length };
}

export interface SmoothStreamContentProps {
  text: string;
  /** True while the reply may still grow; false once it is final (delivered or persisted). */
  live: boolean;
  /**
   * True while a delivered live preview is still waiting for the persisted message to take over.
   * Keeps unclosed rich fences (such as `html-preview`) in their loading skeleton instead of
   * flashing raw source code if the final coalesced preview snapshot lacked the closing fence.
   */
  awaitingFinal?: boolean;
  /** Renders Markdown; `streaming` stays true until the reveal has settled on the final text. */
  render: (content: string, streaming: boolean) => ReactNode;
}

/**
 * Bubble content for a reply that is (or just was) streaming. The same instance renders the live
 * preview and then its persisted message, so the reveal finishes in place, rich blocks keep their
 * DOM, and the hand-off from preview to final message is invisible.
 */
export function SmoothStreamContent({
  text,
  live,
  awaitingFinal = false,
  render,
}: SmoothStreamContentProps) {
  const { text: shown, caughtUp } = useSmoothStreamText(text, live);
  const streaming = live || awaitingFinal || !caughtUp;
  const content = useMemo(
    () => (streaming ? healStreamingMarkdown(shown) : text),
    [streaming, shown, text],
  );
  return (
    <div
      className="bs-stream-content"
      data-streaming={streaming ? "true" : undefined}
      aria-busy={streaming || undefined}
    >
      {content.trim() ? render(content, streaming) : null}
      {streaming && !content.trim() && <span className="bs-stream-caret" aria-hidden="true" />}
    </div>
  );
}
