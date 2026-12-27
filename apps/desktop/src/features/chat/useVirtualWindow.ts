import {
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/** Entry threshold above which the chat transcript switches to windowed rendering (Spec 012.1 req 10). */
export const VIRTUAL_TIMELINE_THRESHOLD = 120;
export const DEFAULT_VIRTUAL_OVERSCAN_ITEMS = 8;
export const DEFAULT_ESTIMATED_ITEM_HEIGHT = 76;

export interface VirtualWindowInput {
  count: number;
  scrollTop: number;
  viewportHeight: number;
  overscanItems: number;
  sizeAt: (index: number) => number;
  followBottom?: boolean;
}

export interface VirtualWindowResult {
  start: number;
  end: number;
  padTop: number;
  padBottom: number;
  totalHeight: number;
  offsets: number[];
}

/**
 * Pure windowed range calculation over variable-height items.
 * DOM-independent so overscan, sticky-bottom inclusion, and padding math can be unit tested directly.
 */
export function computeVirtualWindow({
  count,
  scrollTop,
  viewportHeight,
  overscanItems,
  sizeAt,
  followBottom = false,
}: VirtualWindowInput): VirtualWindowResult {
  const safeCount = Math.max(0, Math.floor(count));
  if (safeCount === 0) {
    return { start: 0, end: 0, padTop: 0, padBottom: 0, totalHeight: 0, offsets: [] };
  }

  const offsets = new Array<number>(safeCount);
  const sizes = new Array<number>(safeCount);
  let totalHeight = 0;
  for (let i = 0; i < safeCount; i += 1) {
    offsets[i] = totalHeight;
    const raw = sizeAt(i);
    const size = Number.isFinite(raw) && raw > 0 ? raw : DEFAULT_ESTIMATED_ITEM_HEIGHT;
    sizes[i] = size;
    totalHeight += size;
  }

  const boundedViewport = Math.max(1, Number.isFinite(viewportHeight) ? viewportHeight : 800);
  const overscan = Math.max(0, Math.floor(overscanItems));

  const effectiveScrollTop = followBottom
    ? Math.max(0, totalHeight - boundedViewport)
    : Math.max(0, Math.min(Number.isFinite(scrollTop) ? scrollTop : 0, Math.max(0, totalHeight - boundedViewport)));

  const visibleTop = effectiveScrollTop;
  const visibleBottom = effectiveScrollTop + boundedViewport;

  // Binary search for first item whose bottom > visibleTop
  let lo = 0;
  let hi = safeCount;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if ((offsets[mid] ?? 0) + (sizes[mid] ?? 0) <= visibleTop) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  const firstVisible = Math.min(safeCount - 1, lo);

  // Advance until item top >= visibleBottom
  let lastVisible = firstVisible;
  while (lastVisible + 1 < safeCount && (offsets[lastVisible + 1] ?? totalHeight) < visibleBottom) {
    lastVisible += 1;
  }

  const start = Math.max(0, firstVisible - overscan);
  const end = followBottom
    ? safeCount
    : Math.min(safeCount, lastVisible + 1 + overscan);

  const padTop = offsets[start] ?? 0;
  const renderedBottom =
    end < safeCount ? (offsets[end] ?? totalHeight) : totalHeight;
  const padBottom = Math.max(0, totalHeight - renderedBottom);

  return { start, end, padTop, padBottom, totalHeight, offsets };
}

/**
 * Last measured height per row. Heights survive column width changes (a pane slide re-wraps the
 * transcript): an old-width height is a far better estimate than the default, mounted rows
 * re-measure right away, and off-screen rows correct themselves (with scroll compensation)
 * when they mount. Dropping the cache instead collapsed the content above the viewport and
 * threw a reader who had scrolled up to the bottom.
 */
interface HeightCache {
  heights: Map<string, number>;
}

const conversationHeightCaches = new Map<string, HeightCache>();

function getHeightCache(conversationKey: string): HeightCache {
  let cache = conversationHeightCaches.get(conversationKey);
  if (!cache) {
    cache = { heights: new Map() };
    conversationHeightCaches.set(conversationKey, cache);
    if (conversationHeightCaches.size > 20) {
      const oldest = conversationHeightCaches.keys().next().value;
      if (oldest !== undefined) conversationHeightCaches.delete(oldest);
    }
  }
  return cache;
}

export interface UseVirtualWindowOptions {
  enabled: boolean;
  conversationKey: string;
  itemKeys: readonly string[];
  scrollElementRef: RefObject<HTMLElement | null>;
  estimateHeight?: (index: number) => number;
  overscanItems?: number;
  isStuckToBottom?: () => boolean;
}

export interface VirtualWindowHandle {
  active: boolean;
  start: number;
  end: number;
  padTop: number;
  padBottom: number;
  totalHeight: number;
  measureRef: (key: string, index: number) => (node: HTMLElement | null) => void;
  scrollToIndex: (index: number, align?: "start" | "center" | "end") => void;
}

/**
 * Variable-height chat timeline virtualizer with `ResizeObserver` height caching,
 * sticky-bottom compatibility, and above-viewport scroll anchor compensation.
 */
export function useVirtualWindow({
  enabled,
  conversationKey,
  itemKeys,
  scrollElementRef,
  estimateHeight = () => DEFAULT_ESTIMATED_ITEM_HEIGHT,
  overscanItems = DEFAULT_VIRTUAL_OVERSCAN_ITEMS,
  isStuckToBottom,
}: UseVirtualWindowOptions): VirtualWindowHandle {
  const count = itemKeys.length;
  const active = enabled && count > VIRTUAL_TIMELINE_THRESHOLD;
  const cache = getHeightCache(conversationKey);

  const [viewport, setViewport] = useState(() => ({
    scrollTop: 0,
    height: 800,
  }));
  const [measureVersion, setMeasureVersion] = useState(0);
  const [forcedIndex, setForcedIndex] = useState<number | null>(null);

  const observedNodesRef = useRef(new Map<Element, { key: string; index: number }>());
  const nodeByKeyRef = useRef(new Map<string, HTMLElement>());
  const indexByKeyRef = useRef(new Map<string, number>());
  const refCallbacksRef = useRef(new Map<string, (node: HTMLElement | null) => void>());
  const observerRef = useRef<ResizeObserver | null>(null);
  const pendingScrollDeltaRef = useRef(0);
  const rangeRef = useRef<VirtualWindowResult>({
    start: 0,
    end: count,
    padTop: 0,
    padBottom: 0,
    totalHeight: 0,
    offsets: [],
  });
  const isStuckRef = useRef(isStuckToBottom);
  isStuckRef.current = isStuckToBottom;
  // Latest scroll metrics live in refs: scrolling only re-renders when the rendered range changes.
  const scrollTopRef = useRef(0);
  const viewportHeightRef = useRef(800);

  const sizeAt = useCallback(
    (index: number) => {
      const key = itemKeys[index];
      if (key !== undefined) {
        const measured = cache.heights.get(key);
        if (measured !== undefined) return measured;
      }
      return estimateHeight(index);
    },
    [cache, estimateHeight, itemKeys],
  );

  // Track scroll position & container viewport height
  useEffect(() => {
    if (!active) return;
    const el = scrollElementRef.current;
    if (!el) return;

    let rafId: number | null = null;
    const readViewport = () => {
      rafId = null;
      const nextTop = el.scrollTop;
      const nextHeight = el.clientHeight || 800;
      const heightChanged = Math.abs(viewportHeightRef.current - nextHeight) >= 1;
      scrollTopRef.current = nextTop;
      viewportHeightRef.current = nextHeight;
      const next = computeRangeRef.current(nextTop, nextHeight);
      const current = rangeRef.current;
      if (heightChanged || next.start !== current.start || next.end !== current.end) {
        setViewport({ scrollTop: nextTop, height: nextHeight });
      }
    };

    const schedule = () => {
      if (rafId === null) {
        rafId = window.requestAnimationFrame(readViewport);
      }
    };

    readViewport();
    el.addEventListener("scroll", schedule, { passive: true });
    let resizeObs: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      resizeObs = new ResizeObserver(schedule);
      resizeObs.observe(el);
    }

    return () => {
      el.removeEventListener("scroll", schedule);
      resizeObs?.disconnect();
      if (rafId !== null) window.cancelAnimationFrame(rafId);
    };
  }, [active, cache, scrollElementRef]);

  // Observe mounted item heights and compensate scrollTop when items above the anchor resize
  useEffect(() => {
    if (!active || typeof ResizeObserver === "undefined") return;

    const observer = new ResizeObserver((entries) => {
      const el = scrollElementRef.current;
      let changed = false;
      let deltaAboveViewport = 0;
      const currentTop = el?.scrollTop ?? 0;
      const stuck = Boolean(isStuckRef.current?.());

      for (const entry of entries) {
        const meta = observedNodesRef.current.get(entry.target);
        if (!meta) continue;
        const measured = Math.max(
          1,
          Math.round(entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height),
        );
        const prev = cache.heights.get(meta.key) ?? estimateHeight(meta.index);
        if (Math.abs(measured - prev) >= 1) {
          cache.heights.set(meta.key, measured);
          changed = true;
          if (!stuck) {
            const itemOffset = rangeRef.current.offsets[meta.index] ?? 0;
            if (itemOffset + prev <= currentTop + 2) {
              deltaAboveViewport += measured - prev;
            }
          }
        }
      }

      if (changed) {
        if (deltaAboveViewport !== 0) {
          pendingScrollDeltaRef.current += deltaAboveViewport;
        }
        setMeasureVersion((v) => v + 1);
      }
    });

    observerRef.current = observer;
    for (const node of observedNodesRef.current.keys()) {
      observer.observe(node);
    }

    return () => {
      observerRef.current = null;
      observer.disconnect();
    };
  }, [active, cache, estimateHeight, scrollElementRef]);

  // Apply accumulated scroll anchor compensation before paint so reading position never jumps
  useLayoutEffect(() => {
    if (!active) return;
    const delta = pendingScrollDeltaRef.current;
    if (delta === 0) return;
    pendingScrollDeltaRef.current = 0;
    const el = scrollElementRef.current;
    if (el && !isStuckRef.current?.()) {
      el.scrollTop = Math.max(0, el.scrollTop + delta);
    }
  }, [active, measureVersion, scrollElementRef]);

  const computeRange = (scrollTop: number, viewportHeight: number): VirtualWindowResult => {
    const followBottom = Boolean(isStuckRef.current?.()) && forcedIndex === null;
    const base = computeVirtualWindow({
      count,
      scrollTop,
      viewportHeight,
      overscanItems,
      sizeAt,
      followBottom,
    });
    if (forcedIndex !== null && forcedIndex >= 0 && forcedIndex < count) {
      const start = Math.min(base.start, Math.max(0, forcedIndex - 2));
      const end = Math.max(base.end, Math.min(count, forcedIndex + 3));
      const padTop = base.offsets[start] ?? 0;
      const renderedBottom = end < count ? (base.offsets[end] ?? base.totalHeight) : base.totalHeight;
      return {
        ...base,
        start,
        end,
        padTop,
        padBottom: Math.max(0, base.totalHeight - renderedBottom),
      };
    }
    return base;
  };
  const computeRangeRef = useRef(computeRange);
  computeRangeRef.current = computeRange;

  const computed = useMemo<VirtualWindowResult>(() => {
    void measureVersion;
    void viewport;
    if (!active) {
      return {
        start: 0,
        end: count,
        padTop: 0,
        padBottom: 0,
        totalHeight: 0,
        offsets: [],
      };
    }
    return computeRangeRef.current(scrollTopRef.current, viewportHeightRef.current);
  }, [active, count, forcedIndex, measureVersion, overscanItems, sizeAt, viewport]);

  rangeRef.current = computed;

  const measureRef = useCallback((key: string, index: number) => {
    indexByKeyRef.current.set(key, index);
    const existingNode = nodeByKeyRef.current.get(key);
    if (existingNode) {
      const meta = observedNodesRef.current.get(existingNode);
      if (meta) meta.index = index;
    }
    let cb = refCallbacksRef.current.get(key);
    if (!cb) {
      cb = (node: HTMLElement | null) => {
        const prevNode = nodeByKeyRef.current.get(key);
        if (prevNode && prevNode !== node) {
          observerRef.current?.unobserve(prevNode);
          observedNodesRef.current.delete(prevNode);
          nodeByKeyRef.current.delete(key);
        }
        if (!node) {
          refCallbacksRef.current.delete(key);
          indexByKeyRef.current.delete(key);
          return;
        }
        nodeByKeyRef.current.set(key, node);
        observedNodesRef.current.set(node, {
          key,
          index: indexByKeyRef.current.get(key) ?? index,
        });
        observerRef.current?.observe(node);
      };
      refCallbacksRef.current.set(key, cb);
    }
    return cb;
  }, []);

  const scrollToIndex = useCallback(
    (index: number, align: "start" | "center" | "end" = "center") => {
      const el = scrollElementRef.current;
      if (!el || index < 0 || index >= count) return;
      setForcedIndex(index);
      const offset = rangeRef.current.offsets[index] ?? index * DEFAULT_ESTIMATED_ITEM_HEIGHT;
      const itemSize = sizeAt(index);
      const target =
        align === "start"
          ? offset
          : align === "end"
            ? offset + itemSize - el.clientHeight
            : offset + itemSize / 2 - el.clientHeight / 2;
      el.scrollTop = Math.max(0, target);
      window.setTimeout(() => setForcedIndex(null), 400);
    },
    [count, scrollElementRef, sizeAt],
  );

  return {
    active,
    start: computed.start,
    end: computed.end,
    padTop: computed.padTop,
    padBottom: computed.padBottom,
    totalHeight: computed.totalHeight,
    measureRef,
    scrollToIndex,
  };
}
