import { setOverlayScrollbarOverscroll } from "./scrollbar-hover";

type Axis = "y" | "x";

const MAX_OVERSCROLL_PX = 34;
const RESISTANCE_PX = 160;
const WHEEL_PULL_SCALE = 0.6;
const MAX_EVENT_DELTA_PX = 120;
const RELEASE_IDLE_MS = 100;
const NATIVE_BOUNCE_COOLDOWN_MS = 450;
const TRACK_RATE = 26;
const SPRING_STIFFNESS = 320;
const SPRING_DAMPING = 34;
const SETTLE_OFFSET_PX = 0.2;
const SETTLE_VELOCITY = 1.5;
const EDGE_EPSILON_PX = 1;
const NATIVE_OVERSCROLL_EPSILON_PX = 0.5;
const MIN_TAIL_KEEPALIVE_DELTA = 2.5;

interface BounceState {
  el: HTMLElement;
  axis: Axis;
  /** Signed direction of visual shift: +1 pulls content down/right (start edge), -1 pulls up/left (end edge). */
  direction: 1 | -1;
  /** Raw accumulated pull magnitude (>= 0) mapped through rubber-band damping. */
  rawPull: number;
  /** Pending wheel impulse awaiting 1-frame native WebKit rubber-band check. */
  pendingPull: number;
  /** Current rendered pixel translation (positive = down/right, negative = up/left). */
  offset: number;
  /** Spring velocity in px/s used during spring-back. */
  velocity: number;
  /** Timestamp (ms) of the last meaningful pull event. */
  lastPullAt: number;
  /** Whether JS translation has been activated for this gesture. */
  active: boolean;
  /** Direct children currently carrying an inline CSS `translate` offset. */
  shiftedChildren: Set<HTMLElement>;
}

function isScrollableOverflow(value: string): boolean {
  return value === "auto" || value === "scroll" || value === "overlay";
}

function getAxisMetrics(el: HTMLElement, axis: Axis): {
  scrollPos: number;
  maxScroll: number;
  canScroll: boolean;
} {
  if (axis === "y") {
    const maxScroll = Math.max(0, el.scrollHeight - el.clientHeight);
    return {
      scrollPos: el.scrollTop,
      maxScroll,
      canScroll: el.scrollHeight > el.clientHeight + EDGE_EPSILON_PX,
    };
  }
  const maxScroll = Math.max(0, el.scrollWidth - el.clientWidth);
  return {
    scrollPos: el.scrollLeft,
    maxScroll,
    canScroll: el.scrollWidth > el.clientWidth + EDGE_EPSILON_PX,
  };
}

function isNativeOverscrolling(el: HTMLElement, axis: Axis): boolean {
  const { scrollPos, maxScroll, canScroll } = getAxisMetrics(el, axis);
  if (!canScroll) return false;
  return (
    scrollPos < -NATIVE_OVERSCROLL_EPSILON_PX ||
    scrollPos > maxScroll + NATIVE_OVERSCROLL_EPSILON_PX
  );
}

function normalizeWheelDelta(delta: number, deltaMode: number): number {
  if (deltaMode === 1) return delta * 16;
  if (deltaMode === 2) return delta * (typeof window !== "undefined" ? window.innerHeight : 800);
  return delta;
}

function rubberBand(rawPull: number): number {
  if (rawPull <= 0) return 0;
  return MAX_OVERSCROLL_PX * (1 - Math.exp(-rawPull / RESISTANCE_PX));
}

function isFormScrollControl(el: HTMLElement): boolean {
  const tag = el.tagName;
  return tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT";
}

function findScrollContainerForAxis(
  target: EventTarget | null,
  axis: Axis,
): HTMLElement | null {
  let node: HTMLElement | null =
    target instanceof HTMLElement
      ? target
      : target instanceof Node
        ? target.parentElement
        : null;

  while (node && node !== document.body && node !== document.documentElement) {
    if (!isFormScrollControl(node) && node.dataset.noOverscrollBounce !== "true") {
      const { canScroll } = getAxisMetrics(node, axis);
      if (canScroll) {
        const style = window.getComputedStyle(node);
        const overflow = axis === "y" ? style.overflowY : style.overflowX;
        if (isScrollableOverflow(overflow)) {
          return node;
        }
      }
    }
    node = node.parentElement;
  }
  return null;
}

function collectShiftableChildren(container: HTMLElement): HTMLElement[] {
  const result: HTMLElement[] = [];
  for (let i = 0; i < container.children.length; i += 1) {
    const child = container.children[i];
    if (!(child instanceof HTMLElement)) continue;
    const style = window.getComputedStyle(child);
    if (
      style.position === "fixed" ||
      style.position === "absolute" ||
      style.display === "inline"
    ) {
      continue;
    }
    result.push(child);
  }
  return result;
}

function applyShift(state: BounceState, offsetPx: number): void {
  const rounded = Math.round(offsetPx * 4) / 4;
  const targets = collectShiftableChildren(state.el);
  const nextSet = new Set(targets);

  // Release any previously shifted child that was removed or repositioned.
  for (const prev of state.shiftedChildren) {
    if (!nextSet.has(prev)) {
      prev.style.translate = "";
    }
  }
  state.shiftedChildren = nextSet;

  const translateValue =
    Math.abs(rounded) < 0.05
      ? ""
      : state.axis === "y"
        ? `0px ${rounded}px`
        : `${rounded}px 0px`;

  for (const child of targets) {
    if (child.style.translate !== translateValue) {
      child.style.translate = translateValue;
    }
  }

  // Publish edge overscroll using scroll-coordinate sign:
  // negative = pulled past start edge (top/left), positive = pulled past end edge (bottom/right).
  setOverlayScrollbarOverscroll(state.el, state.axis, -rounded);
}

function clearStateVisuals(state: BounceState): void {
  for (const child of state.shiftedChildren) {
    child.style.translate = "";
  }
  state.shiftedChildren.clear();
  delete state.el.dataset.overscrollEdge;
  setOverlayScrollbarOverscroll(state.el, state.axis, 0);
}

/**
 * Adds tactile rubber-band resistance and critically-damped spring-back when an
 * internal scrollable container is scrolled past its top, bottom, left, or right
 * edge, keeping the outer window frame locked.
 *
 * Automatically detects and yields to native macOS WebKit elastic overscroll
 * (`scrollTop < 0` or `scrollTop > maxScroll`) so trackpad gestures never
 * double-bounce while mouse wheels, Windows WebView2, and Chromium containers
 * still get responsive edge feedback.
 */
export function installOverscrollBounce(): () => void {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return () => {};
  }

  const states = new Map<HTMLElement, BounceState>();
  const nativeCooldownUntil = new WeakMap<HTMLElement, number>();
  let rafId: number | null = null;
  let lastFrameAt = 0;

  const prefersReducedMotion = (): boolean =>
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  const removeState = (el: HTMLElement) => {
    const state = states.get(el);
    if (!state) return;
    clearStateVisuals(state);
    states.delete(el);
  };

  const ensureLoop = () => {
    if (rafId !== null) return;
    lastFrameAt = performance.now();
    rafId = window.requestAnimationFrame(step);
  };

  const step = (now: number) => {
    rafId = null;
    const dt = Math.min(0.05, Math.max(0.001, (now - lastFrameAt) / 1000));
    lastFrameAt = now;

    for (const [el, state] of Array.from(states.entries())) {
      if (!el.isConnected) {
        removeState(el);
        continue;
      }

      if (isNativeOverscrolling(el, state.axis)) {
        nativeCooldownUntil.set(el, now + NATIVE_BOUNCE_COOLDOWN_MS);
        removeState(el);
        continue;
      }

      // First-frame verification: confirm scroll position remained pinned at the boundary
      // (meaning native WebKit elastic overscroll did not consume this gesture).
      if (!state.active) {
        const { scrollPos, maxScroll, canScroll } = getAxisMetrics(el, state.axis);
        const stillAtBoundary =
          canScroll &&
          (state.direction === 1
            ? scrollPos <= EDGE_EPSILON_PX
            : scrollPos >= maxScroll - EDGE_EPSILON_PX);
        if (!stillAtBoundary || state.pendingPull <= 0) {
          removeState(el);
          continue;
        }
        state.active = true;
        state.rawPull = state.pendingPull;
        state.pendingPull = 0;
        el.dataset.overscrollEdge =
          state.axis === "y"
            ? state.direction === 1
              ? "top"
              : "bottom"
            : state.direction === 1
              ? "left"
              : "right";
      }

      const pulling = now - state.lastPullAt < RELEASE_IDLE_MS && state.rawPull > 0;
      if (pulling) {
        const targetOffset = state.direction * rubberBand(state.rawPull);
        const blend = 1 - Math.exp(-dt * TRACK_RATE);
        const nextOffset = state.offset + (targetOffset - state.offset) * blend;
        state.velocity = (nextOffset - state.offset) / dt;
        state.offset = nextOffset;
        applyShift(state, state.offset);
      } else {
        state.rawPull = 0;
        const accel = -SPRING_STIFFNESS * state.offset - SPRING_DAMPING * state.velocity;
        state.velocity += accel * dt;
        state.offset += state.velocity * dt;

        if (
          Math.abs(state.offset) < SETTLE_OFFSET_PX &&
          Math.abs(state.velocity) < SETTLE_VELOCITY
        ) {
          removeState(el);
          continue;
        }
        applyShift(state, state.offset);
      }
    }

    if (states.size > 0) {
      rafId = window.requestAnimationFrame(step);
    }
  };

  const onWheel = (event: WheelEvent) => {
    if (event.ctrlKey || prefersReducedMotion()) return;

    const dx = normalizeWheelDelta(event.deltaX, event.deltaMode);
    const dy = normalizeWheelDelta(event.deltaY, event.deltaMode);
    if (Math.abs(dx) < 0.1 && Math.abs(dy) < 0.1) return;

    const axis: Axis = Math.abs(dy) >= Math.abs(dx) ? "y" : "x";
    const delta = axis === "y" ? dy : dx;

    const container = findScrollContainerForAxis(event.target, axis);
    if (!container) return;

    const now = performance.now();
    if (isNativeOverscrolling(container, axis)) {
      nativeCooldownUntil.set(container, now + NATIVE_BOUNCE_COOLDOWN_MS);
      removeState(container);
      return;
    }

    const cooldown = nativeCooldownUntil.get(container) ?? 0;
    if (now < cooldown) return;

    const { scrollPos, maxScroll } = getAxisMetrics(container, axis);
    const existing = states.get(container);

    // Scrolling opposite to an active overscroll immediately unwinds it so
    // normal scrolling resumes without lag.
    if (existing && existing.axis === axis) {
      const scrollingIntoEdge =
        (existing.direction === 1 && delta < 0) ||
        (existing.direction === -1 && delta > 0);
      if (!scrollingIntoEdge) {
        const unwind = Math.min(MAX_EVENT_DELTA_PX, Math.abs(delta)) * WHEEL_PULL_SCALE * 1.4;
        existing.rawPull = Math.max(0, existing.rawPull - unwind);
        existing.pendingPull = Math.max(0, existing.pendingPull - unwind);
        if (existing.rawPull <= 0 && existing.pendingPull <= 0) {
          existing.lastPullAt = 0;
        }
        ensureLoop();
        return;
      }
    }

    const atStart = scrollPos <= EDGE_EPSILON_PX;
    const atEnd = scrollPos >= maxScroll - EDGE_EPSILON_PX;
    const pullingStart = atStart && delta < 0;
    const pullingEnd = atEnd && delta > 0;
    if (!pullingStart && !pullingEnd) return;

    const direction: 1 | -1 = pullingStart ? 1 : -1;
    const clampedAbs = Math.min(MAX_EVENT_DELTA_PX, Math.abs(delta));
    const impulse = clampedAbs * WHEEL_PULL_SCALE;

    if (existing && existing.axis === axis && existing.direction === direction) {
      if (existing.active) {
        // Ignore tiny momentum tail ticks once already pulled so spring-back feels crisp.
        if (clampedAbs >= MIN_TAIL_KEEPALIVE_DELTA || existing.rawPull < 20) {
          existing.rawPull = Math.min(RESISTANCE_PX * 4.5, existing.rawPull + impulse);
          existing.lastPullAt = now;
        }
      } else {
        existing.pendingPull = Math.min(RESISTANCE_PX * 4.5, existing.pendingPull + impulse);
        existing.lastPullAt = now;
      }
    } else {
      if (existing) removeState(container);
      states.set(container, {
        el: container,
        axis,
        direction,
        rawPull: 0,
        pendingPull: impulse,
        offset: 0,
        velocity: 0,
        lastPullAt: now,
        active: false,
        shiftedChildren: new Set(),
      });
    }

    ensureLoop();
  };

  const onScroll = (event: Event) => {
    const target = event.target;
    if (!(target instanceof HTMLElement)) return;
    if (isNativeOverscrolling(target, "y") || isNativeOverscrolling(target, "x")) {
      nativeCooldownUntil.set(target, performance.now() + NATIVE_BOUNCE_COOLDOWN_MS);
      removeState(target);
    }
  };

  const resetAll = () => {
    for (const el of Array.from(states.keys())) {
      removeState(el);
    }
    if (rafId !== null) {
      window.cancelAnimationFrame(rafId);
      rafId = null;
    }
  };

  const onVisibilityChange = () => {
    if (document.hidden) resetAll();
  };

  document.addEventListener("wheel", onWheel, { capture: true, passive: true });
  document.addEventListener("scroll", onScroll, { capture: true, passive: true });
  window.addEventListener("blur", resetAll);
  document.addEventListener("visibilitychange", onVisibilityChange);

  return () => {
    resetAll();
    document.removeEventListener("wheel", onWheel, true);
    document.removeEventListener("scroll", onScroll, true);
    window.removeEventListener("blur", resetAll);
    document.removeEventListener("visibilitychange", onVisibilityChange);
  };
}
