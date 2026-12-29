const SCROLLBAR_EDGE_PX = 12;
const SCROLLBAR_TRACK_SIZE = 10;
const SCROLLBAR_TRACK_INSET = 4;
const SCROLLBAR_MIN_THUMB_PX = 28;
const SCROLLBAR_MIN_OVERSCROLL_THUMB_PX = 14;
const SCROLLBAR_DWELL_MS = 140;
const SCROLLBAR_IDLE_HIDE_MS = 3000;
const SCROLLBAR_FADE_OUT_MS = 300;
// Containers inside a closing/collapsed surface (Radix dialogs/popovers/menus in their
// exit animation, collapsed sidebars, exiting sheets). Radix triggers also carry
// data-state="closed" but are marked with aria-expanded, so they are excluded.
const DISMISSED_CONTAINER_SELECTOR =
  '[data-state="closed"]:not([aria-expanded]), [data-state="exiting"]';
const OVERLAY_TRACK_SELECTOR = ".bs-overlay-scrollbar";

type Axis = "y" | "x";

type OverscrollRefreshHook = (el: HTMLElement, axis: Axis, overscrollPx: number) => void;

const externalOverscrolls = new WeakMap<HTMLElement, Partial<Record<Axis, number>>>();
const overscrollRefreshHooks = new Set<OverscrollRefreshHook>();

/**
 * Publishes synthetic edge-overscroll displacement (in px; negative = start edge,
 * positive = end edge, 0 = settled) so active overlay scrollbars can compress
 * against the boundary just like native macOS/iOS scrollbars.
 */
export function setOverlayScrollbarOverscroll(
  el: HTMLElement,
  axis: Axis,
  overscrollPx: number,
): void {
  let entry = externalOverscrolls.get(el);
  if (Math.abs(overscrollPx) < 0.05) {
    if (entry) {
      delete entry[axis];
    }
    for (const hook of overscrollRefreshHooks) {
      hook(el, axis, 0);
    }
    return;
  }
  if (!entry) {
    entry = {};
    externalOverscrolls.set(el, entry);
  }
  entry[axis] = overscrollPx;
  for (const hook of overscrollRefreshHooks) {
    hook(el, axis, overscrollPx);
  }
}

interface OverlayBarState {
  el: HTMLElement;
  axis: Axis;
  track: HTMLDivElement;
  thumb: HTMLDivElement;
  hideTimer: number | null;
  removeTimer: number | null;
  engaged: boolean;
  dragging: boolean;
  trackSpan: number;
  thumbSize: number;
}

interface ScrollbarEdgeHit {
  el: HTMLElement;
  axis: Axis;
}

export interface ScrollbarOverlayOptions {
  dwellMs?: number;
  idleHideMs?: number;
  fadeOutMs?: number;
}

function isScrollableOverflow(value: string): boolean {
  return value === "auto" || value === "scroll" || value === "overlay";
}

function canScrollOnAxis(el: HTMLElement, axis: Axis): boolean {
  return axis === "y"
    ? el.scrollHeight > el.clientHeight + 1
    : el.scrollWidth > el.clientWidth + 1;
}

/**
 * True when the scroll container has been removed, hidden, or is inside a surface
 * that is closing, so its overlay scrollbar must disappear immediately instead of
 * lingering until the idle auto-hide timer fires.
 */
function isDismissedContainer(el: HTMLElement): boolean {
  if (!el.isConnected) return true;
  if (el.closest(DISMISSED_CONTAINER_SELECTOR)) return true;
  if (
    typeof el.checkVisibility === "function" &&
    !el.checkVisibility({ visibilityProperty: true, opacityProperty: true })
  ) {
    return true;
  }
  return false;
}

function isOverlayTrackNode(node: Node): boolean {
  return node instanceof Element && node.closest(OVERLAY_TRACK_SELECTOR) !== null;
}

function getVisibleRect(el: HTMLElement): {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
} {
  let { left, top, right, bottom } = el.getBoundingClientRect();
  let parent = el.parentElement;
  while (parent && parent !== document.body && parent !== document.documentElement) {
    const style = window.getComputedStyle(parent);
    if (style.overflowX !== "visible" || style.overflowY !== "visible") {
      const pr = parent.getBoundingClientRect();
      left = Math.max(left, pr.left);
      top = Math.max(top, pr.top);
      right = Math.min(right, pr.right);
      bottom = Math.min(bottom, pr.bottom);
    }
    parent = parent.parentElement;
  }
  return {
    left,
    top,
    right,
    bottom,
    width: Math.max(0, right - left),
    height: Math.max(0, bottom - top),
  };
}

function findScrollbarEdgeTarget(
  target: EventTarget | null,
  clientX: number,
  clientY: number,
): ScrollbarEdgeHit | null {
  let node: HTMLElement | null = target instanceof HTMLElement ? target : null;
  while (node && node !== document.documentElement) {
    const hasVertical = canScrollOnAxis(node, "y");
    const hasHorizontal = canScrollOnAxis(node, "x");
    if (hasVertical || hasHorizontal) {
      const rect = getVisibleRect(node);
      if (rect.width > 0 && rect.height > 0) {
        const insideVerticalEdge =
          hasVertical &&
          clientX >= rect.right - SCROLLBAR_EDGE_PX &&
          clientX <= rect.right + 1 &&
          clientY >= rect.top &&
          clientY <= rect.bottom;
        const insideHorizontalEdge =
          hasHorizontal &&
          clientY >= rect.bottom - SCROLLBAR_EDGE_PX &&
          clientY <= rect.bottom + 1 &&
          clientX >= rect.left &&
          clientX <= rect.right;

        if (insideVerticalEdge || insideHorizontalEdge) {
          const style = window.getComputedStyle(node);
          if (insideVerticalEdge && isScrollableOverflow(style.overflowY)) {
            return { el: node, axis: "y" };
          }
          if (insideHorizontalEdge && isScrollableOverflow(style.overflowX)) {
            return { el: node, axis: "x" };
          }
        }
      }
    }
    node = node.parentElement;
  }
  return null;
}

/**
 * Renders floating overlay scrollbars above all scrollable containers (0px layout
 * footprint). Scrollbars start ultra-thin (2px), auto-hide smoothly after 3s of
 * inactivity without affecting layout, and thicken slightly (5px) only after the
 * pointer rests stationary on a scrollbar edge (or immediately when dragging).
 */
export function installScrollbarHoverObserver(
  options: ScrollbarOverlayOptions | number = {},
): () => void {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return () => {};
  }

  const dwellMs = typeof options === "number" ? options : (options.dwellMs ?? SCROLLBAR_DWELL_MS);
  const idleHideMs = typeof options === "number" ? SCROLLBAR_IDLE_HIDE_MS : (options.idleHideMs ?? SCROLLBAR_IDLE_HIDE_MS);
  const fadeOutMs = typeof options === "number" ? SCROLLBAR_FADE_OUT_MS : (options.fadeOutMs ?? SCROLLBAR_FADE_OUT_MS);

  const bars = new Map<HTMLElement, Partial<Record<Axis, OverlayBarState>>>();
  let engagedBar: OverlayBarState | null = null;
  let pendingHit: ScrollbarEdgeHit | null = null;
  let dwellTimer: number | null = null;
  let dragState: {
    bar: OverlayBarState;
    startPointer: number;
    startScroll: number;
  } | null = null;

  let domObserver: MutationObserver | null = null;
  let domCheckFrame: number | null = null;

  const getBar = (el: HTMLElement, axis: Axis): OverlayBarState | undefined =>
    bars.get(el)?.[axis];

  const stopDomWatch = () => {
    domObserver?.disconnect();
    domObserver = null;
    if (domCheckFrame !== null) {
      window.cancelAnimationFrame(domCheckFrame);
      domCheckFrame = null;
    }
  };

  const clearDwellTimer = () => {
    if (dwellTimer !== null) {
      window.clearTimeout(dwellTimer);
      dwellTimer = null;
    }
    pendingHit = null;
  };

  const clearBarTimers = (bar: OverlayBarState) => {
    if (bar.hideTimer !== null) {
      window.clearTimeout(bar.hideTimer);
      bar.hideTimer = null;
    }
    if (bar.removeTimer !== null) {
      window.clearTimeout(bar.removeTimer);
      bar.removeTimer = null;
    }
  };

  const destroyBar = (bar: OverlayBarState) => {
    clearBarTimers(bar);
    if (engagedBar === bar) engagedBar = null;
    if (dragState?.bar === bar) dragState = null;
    bar.track.remove();
    const entry = bars.get(bar.el);
    if (entry) {
      delete entry[bar.axis];
      if (!entry.x && !entry.y) {
        bars.delete(bar.el);
      }
    }
    if (bars.size === 0) {
      stopDomWatch();
    }
  };

  const scheduleHide = (bar: OverlayBarState) => {
    clearBarTimers(bar);
    if (bar.engaged || bar.dragging) return;
    bar.hideTimer = window.setTimeout(() => {
      bar.hideTimer = null;
      if (bar.engaged || bar.dragging) return;
      bar.track.dataset.visible = "false";
      bar.removeTimer = window.setTimeout(() => {
        bar.removeTimer = null;
        if (bar.track.dataset.visible === "false" && !bar.engaged && !bar.dragging) {
          destroyBar(bar);
        }
      }, fadeOutMs);
    }, idleHideMs);
  };

  const updateBarGeometry = (bar: OverlayBarState): boolean => {
    const { el, axis, track, thumb } = bar;
    if (isDismissedContainer(el) || !canScrollOnAxis(el, axis)) {
      destroyBar(bar);
      return false;
    }
    const rect = getVisibleRect(el);
    if (rect.width < SCROLLBAR_TRACK_SIZE || rect.height < SCROLLBAR_TRACK_SIZE) {
      destroyBar(bar);
      return false;
    }

    if (axis === "y") {
      const trackSpan = Math.max(SCROLLBAR_MIN_THUMB_PX, rect.height - SCROLLBAR_TRACK_INSET * 2);
      const maxScroll = Math.max(1, el.scrollHeight - el.clientHeight);
      const baseThumbSize = Math.min(
        trackSpan,
        Math.max(SCROLLBAR_MIN_THUMB_PX, (el.clientHeight / el.scrollHeight) * trackSpan),
      );
      const nativeOverscroll =
        el.scrollTop < 0
          ? el.scrollTop
          : el.scrollTop > maxScroll
            ? el.scrollTop - maxScroll
            : 0;
      const externalOverscroll = externalOverscrolls.get(el)?.y ?? 0;
      const overscroll = nativeOverscroll !== 0 ? nativeOverscroll : externalOverscroll;
      const minCompressed = Math.min(baseThumbSize, SCROLLBAR_MIN_OVERSCROLL_THUMB_PX);
      const compression = Math.min(
        baseThumbSize - minCompressed,
        Math.abs(overscroll) * 0.55,
      );
      const thumbSize = baseThumbSize - Math.max(0, compression);
      const travel = Math.max(0, trackSpan - thumbSize);
      const offset =
        overscroll < 0
          ? 0
          : overscroll > 0
            ? travel
            : Math.min(travel, Math.max(0, (el.scrollTop / maxScroll) * travel));

      bar.trackSpan = trackSpan;
      bar.thumbSize = thumbSize;
      track.style.left = `${rect.right - SCROLLBAR_TRACK_SIZE}px`;
      track.style.top = `${rect.top + SCROLLBAR_TRACK_INSET}px`;
      track.style.width = `${SCROLLBAR_TRACK_SIZE}px`;
      track.style.height = `${trackSpan}px`;
      thumb.style.height = `${thumbSize}px`;
      thumb.style.transform = `translate3d(0, ${offset}px, 0)`;
    } else {
      const trackSpan = Math.max(SCROLLBAR_MIN_THUMB_PX, rect.width - SCROLLBAR_TRACK_INSET * 2);
      const maxScroll = Math.max(1, el.scrollWidth - el.clientWidth);
      const baseThumbSize = Math.min(
        trackSpan,
        Math.max(SCROLLBAR_MIN_THUMB_PX, (el.clientWidth / el.scrollWidth) * trackSpan),
      );
      const nativeOverscroll =
        el.scrollLeft < 0
          ? el.scrollLeft
          : el.scrollLeft > maxScroll
            ? el.scrollLeft - maxScroll
            : 0;
      const externalOverscroll = externalOverscrolls.get(el)?.x ?? 0;
      const overscroll = nativeOverscroll !== 0 ? nativeOverscroll : externalOverscroll;
      const minCompressed = Math.min(baseThumbSize, SCROLLBAR_MIN_OVERSCROLL_THUMB_PX);
      const compression = Math.min(
        baseThumbSize - minCompressed,
        Math.abs(overscroll) * 0.55,
      );
      const thumbSize = baseThumbSize - Math.max(0, compression);
      const travel = Math.max(0, trackSpan - thumbSize);
      const offset =
        overscroll < 0
          ? 0
          : overscroll > 0
            ? travel
            : Math.min(travel, Math.max(0, (el.scrollLeft / maxScroll) * travel));

      bar.trackSpan = trackSpan;
      bar.thumbSize = thumbSize;
      track.style.left = `${rect.left + SCROLLBAR_TRACK_INSET}px`;
      track.style.top = `${rect.bottom - SCROLLBAR_TRACK_SIZE}px`;
      track.style.width = `${trackSpan}px`;
      track.style.height = `${SCROLLBAR_TRACK_SIZE}px`;
      thumb.style.width = `${thumbSize}px`;
      thumb.style.transform = `translate3d(${offset}px, 0, 0)`;
    }
    return true;
  };

  const ensureBar = (el: HTMLElement, axis: Axis): OverlayBarState | null => {
    const existing = getBar(el, axis);
    if (existing) {
      clearBarTimers(existing);
      if (!updateBarGeometry(existing)) return null;
      existing.track.dataset.visible = "true";
      return existing;
    }

    const track = document.createElement("div");
    track.className = "bs-overlay-scrollbar";
    track.dataset.axis = axis;
    track.dataset.visible = "false";
    track.setAttribute("aria-hidden", "true");

    const thumb = document.createElement("div");
    thumb.className = "bs-overlay-scrollbar-thumb";
    track.appendChild(thumb);
    document.body.appendChild(track);

    const bar: OverlayBarState = {
      el,
      axis,
      track,
      thumb,
      hideTimer: null,
      removeTimer: null,
      engaged: false,
      dragging: false,
      trackSpan: 0,
      thumbSize: SCROLLBAR_MIN_THUMB_PX,
    };

    const startDrag = (event: PointerEvent) => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();
      clearDwellTimer();
      setEngaged(bar);
      bar.dragging = true;
      bar.track.dataset.dragging = "true";

      const isVertical = bar.axis === "y";
      const trackRect = bar.track.getBoundingClientRect();
      const thumbRect = bar.thumb.getBoundingClientRect();
      const pointerPos = isVertical ? event.clientY : event.clientX;
      const thumbStart = isVertical ? thumbRect.top : thumbRect.left;
      const thumbEnd = isVertical ? thumbRect.bottom : thumbRect.right;

      // Clicking outside the thumb jumps scroll proportionally to the clicked track position
      if (pointerPos < thumbStart || pointerPos > thumbEnd) {
        const trackStart = isVertical ? trackRect.top : trackRect.left;
        const travel = Math.max(1, bar.trackSpan - bar.thumbSize);
        const ratio = Math.min(
          1,
          Math.max(0, (pointerPos - trackStart - bar.thumbSize / 2) / travel),
        );
        if (isVertical) {
          bar.el.scrollTop = ratio * Math.max(0, bar.el.scrollHeight - bar.el.clientHeight);
        } else {
          bar.el.scrollLeft = ratio * Math.max(0, bar.el.scrollWidth - bar.el.clientWidth);
        }
        updateBarGeometry(bar);
      }

      dragState = {
        bar,
        startPointer: pointerPos,
        startScroll: isVertical ? bar.el.scrollTop : bar.el.scrollLeft,
      };
    };

    track.addEventListener("pointerdown", startDrag);

    let entry = bars.get(el);
    if (!entry) {
      entry = {};
      bars.set(el, entry);
    }
    entry[axis] = bar;
    startDomWatch();

    if (!updateBarGeometry(bar)) return null;
    // Flush initial opacity: 0 before toggling visible so fade-in transitions smoothly
    void track.offsetHeight;
    track.dataset.visible = "true";
    return bar;
  };

  const setEngaged = (next: OverlayBarState | null) => {
    if (engagedBar === next) return;
    if (engagedBar) {
      engagedBar.engaged = false;
      delete engagedBar.track.dataset.engaged;
      scheduleHide(engagedBar);
    }
    engagedBar = next;
    if (engagedBar) {
      clearBarTimers(engagedBar);
      engagedBar.engaged = true;
      engagedBar.track.dataset.visible = "true";
      engagedBar.track.dataset.engaged = "true";
    }
  };

  const refreshAllBars = () => {
    for (const entry of bars.values()) {
      if (entry.y) updateBarGeometry(entry.y);
      if (entry.x) updateBarGeometry(entry.x);
    }
  };

  // While any overlay bar exists, watch DOM changes (unmounts, open/closed state flips,
  // hidden/class/style toggles) and re-validate bars once per frame so a bar whose
  // container was closed or removed disappears together with it.
  const scheduleDomCheck = () => {
    if (domCheckFrame !== null) return;
    domCheckFrame = window.requestAnimationFrame(() => {
      domCheckFrame = null;
      refreshAllBars();
    });
  };

  const onDomMutations = (records: MutationRecord[]) => {
    for (const record of records) {
      if (record.type === "attributes") {
        if (!isOverlayTrackNode(record.target)) {
          scheduleDomCheck();
          return;
        }
        continue;
      }
      const touchesPage =
        Array.from(record.addedNodes).some((node) => !isOverlayTrackNode(node)) ||
        Array.from(record.removedNodes).some(
          (node) => !(node instanceof Element && node.classList.contains("bs-overlay-scrollbar")),
        );
      if (touchesPage) {
        scheduleDomCheck();
        return;
      }
    }
  };

  function startDomWatch() {
    if (domObserver || typeof MutationObserver === "undefined") return;
    domObserver = new MutationObserver(onDomMutations);
    domObserver.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["data-state", "hidden", "class", "style", "open"],
    });
  }

  const onScroll = (event: Event) => {
    const target = event.target;
    if (!(target instanceof HTMLElement) || target === document.documentElement) return;
    const style = window.getComputedStyle(target);
    if (canScrollOnAxis(target, "y") && isScrollableOverflow(style.overflowY)) {
      const bar = ensureBar(target, "y");
      if (bar) scheduleHide(bar);
    }
    if (canScrollOnAxis(target, "x") && isScrollableOverflow(style.overflowX)) {
      const bar = ensureBar(target, "x");
      if (bar) scheduleHide(bar);
    }
    // Keep any nested visible overlay bars aligned with scrolled ancestors
    refreshAllBars();
  };

  const hitMatchesBar = (hit: ScrollbarEdgeHit | null, bar: OverlayBarState | null): boolean =>
    Boolean(hit && bar && hit.el === bar.el && hit.axis === bar.axis);

  const onPointerMove = (event: PointerEvent) => {
    if (dragState) {
      const { bar, startPointer, startScroll } = dragState;
      const isVertical = bar.axis === "y";
      const travel = Math.max(1, bar.trackSpan - bar.thumbSize);
      const maxScroll = isVertical
        ? Math.max(0, bar.el.scrollHeight - bar.el.clientHeight)
        : Math.max(0, bar.el.scrollWidth - bar.el.clientWidth);
      const delta = (isVertical ? event.clientY : event.clientX) - startPointer;
      const nextScroll = Math.min(maxScroll, Math.max(0, startScroll + (delta / travel) * maxScroll));
      if (isVertical) {
        bar.el.scrollTop = nextScroll;
      } else {
        bar.el.scrollLeft = nextScroll;
      }
      updateBarGeometry(bar);
      return;
    }

    // If pointer is directly over an already-engaged overlay scrollbar track, keep it engaged
    if (
      engagedBar &&
      event.target instanceof Node &&
      engagedBar.track.contains(event.target)
    ) {
      clearDwellTimer();
      return;
    }

    const hit = findScrollbarEdgeTarget(event.target, event.clientX, event.clientY);
    if (!hit) {
      clearDwellTimer();
      setEngaged(null);
      return;
    }

    if (hitMatchesBar(hit, engagedBar)) {
      clearDwellTimer();
      return;
    }

    setEngaged(null);
    clearDwellTimer();
    pendingHit = hit;
    dwellTimer = window.setTimeout(() => {
      dwellTimer = null;
      const current = pendingHit;
      pendingHit = null;
      if (!current || !current.el.isConnected) return;
      const bar = ensureBar(current.el, current.axis);
      if (bar) {
        setEngaged(bar);
      }
    }, dwellMs);
  };

  const onPointerUp = (event: PointerEvent) => {
    if (!dragState) return;
    const { bar } = dragState;
    dragState = null;
    bar.dragging = false;
    delete bar.track.dataset.dragging;

    const overTrack = event.target instanceof Node && bar.track.contains(event.target);
    const hit = overTrack ? { el: bar.el, axis: bar.axis } : findScrollbarEdgeTarget(event.target, event.clientX, event.clientY);
    if (!hitMatchesBar(hit, bar)) {
      setEngaged(null);
    }
  };

  const onReset = () => {
    clearDwellTimer();
    if (dragState) {
      dragState.bar.dragging = false;
      delete dragState.bar.track.dataset.dragging;
      dragState = null;
    }
    setEngaged(null);
  };

  const onOverscrollRefresh: OverscrollRefreshHook = (el, axis, overscrollPx) => {
    if (Math.abs(overscrollPx) >= 0.5) {
      const style = window.getComputedStyle(el);
      const overflow = axis === "y" ? style.overflowY : style.overflowX;
      if (canScrollOnAxis(el, axis) && isScrollableOverflow(overflow)) {
        const bar = ensureBar(el, axis);
        if (bar) scheduleHide(bar);
      }
      return;
    }
    const existing = getBar(el, axis);
    if (existing) {
      updateBarGeometry(existing);
    }
  };

  overscrollRefreshHooks.add(onOverscrollRefresh);
  document.addEventListener("scroll", onScroll, { capture: true, passive: true });
  document.addEventListener("pointermove", onPointerMove, { passive: true });
  window.addEventListener("pointerup", onPointerUp, { passive: true });
  window.addEventListener("pointercancel", onReset, { passive: true });
  document.addEventListener("pointerleave", onReset, { passive: true });
  window.addEventListener("blur", onReset);
  window.addEventListener("resize", refreshAllBars, { passive: true });

  return () => {
    onReset();
    overscrollRefreshHooks.delete(onOverscrollRefresh);
    document.removeEventListener("scroll", onScroll, true);
    document.removeEventListener("pointermove", onPointerMove);
    window.removeEventListener("pointerup", onPointerUp);
    window.removeEventListener("pointercancel", onReset);
    document.removeEventListener("pointerleave", onReset);
    window.removeEventListener("blur", onReset);
    window.removeEventListener("resize", refreshAllBars);
    for (const entry of Array.from(bars.values())) {
      if (entry.y) destroyBar(entry.y);
      if (entry.x) destroyBar(entry.x);
    }
    bars.clear();
    stopDomWatch();
  };
}
