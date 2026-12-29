import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import componentsCssRaw from "../styles/components.css?raw";
import entryCssRaw from "../styles/entry.css?raw";
import mobileCssRaw from "../styles/mobile.css?raw";
import tokensCssRaw from "../styles/tokens.css?raw";
import { installOverscrollBounce } from "../lib/overscroll-bounce";
import { installScrollbarHoverObserver } from "../lib/scrollbar-hover";

function defineScrollGeometry(
  el: HTMLElement,
  geometry: {
    clientHeight: number;
    scrollHeight: number;
    scrollTop?: number;
    clientWidth?: number;
    scrollWidth?: number;
    scrollLeft?: number;
    rect?: Partial<DOMRect>;
  },
) {
  let scrollTop = geometry.scrollTop ?? 0;
  let scrollLeft = geometry.scrollLeft ?? 0;
  Object.defineProperty(el, "clientHeight", {
    value: geometry.clientHeight,
    configurable: true,
  });
  Object.defineProperty(el, "scrollHeight", {
    value: geometry.scrollHeight,
    configurable: true,
  });
  Object.defineProperty(el, "clientWidth", {
    value: geometry.clientWidth ?? 320,
    configurable: true,
  });
  Object.defineProperty(el, "scrollWidth", {
    value: geometry.scrollWidth ?? 320,
    configurable: true,
  });
  Object.defineProperty(el, "scrollTop", {
    get: () => scrollTop,
    set: (v: number) => {
      scrollTop = v;
    },
    configurable: true,
  });
  Object.defineProperty(el, "scrollLeft", {
    get: () => scrollLeft,
    set: (v: number) => {
      scrollLeft = v;
    },
    configurable: true,
  });
  const rect = {
    left: 0,
    top: 0,
    right: geometry.clientWidth ?? 320,
    bottom: geometry.clientHeight,
    width: geometry.clientWidth ?? 320,
    height: geometry.clientHeight,
    x: 0,
    y: 0,
    toJSON: () => ({}),
    ...geometry.rect,
  };
  el.getBoundingClientRect = () => rect as DOMRect;
  return {
    setScrollTop: (v: number) => {
      scrollTop = v;
    },
    setScrollLeft: (v: number) => {
      scrollLeft = v;
    },
  };
}

describe("Viewport scroll lock & edge overscroll bounce", () => {
  let nowMs = 1000;
  let rafQueue: Array<{ id: number; cb: FrameRequestCallback }> = [];
  let nextRafId = 1;
  let cleanupBounce: (() => void) | null = null;
  let cleanupScrollbar: (() => void) | null = null;

  const flushFrames = (count: number, stepMs = 16) => {
    for (let i = 0; i < count; i += 1) {
      nowMs += stepMs;
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const item of batch) {
        item.cb(nowMs);
      }
    }
  };

  beforeEach(() => {
    nowMs = 1000;
    rafQueue = [];
    nextRafId = 1;
    document.body.innerHTML = "";
    vi.spyOn(performance, "now").mockImplementation(() => nowMs);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextRafId++;
      rafQueue.push({ id, cb });
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      rafQueue = rafQueue.filter((item) => item.id !== id);
    });
  });

  afterEach(() => {
    cleanupBounce?.();
    cleanupBounce = null;
    cleanupScrollbar?.();
    cleanupScrollbar = null;
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  it("locks html/body/#root against page-level scrolling and contains inner scroll containers", () => {
    const rootBlock =
      tokensCssRaw.match(/html,\s*body,\s*#root\s*\{[^}]*\}/)?.[0] ?? "";
    expect(rootBlock).toContain("width: 100%;");
    expect(rootBlock).toContain("height: 100%;");
    expect(rootBlock).toContain("overflow: hidden;");
    expect(rootBlock).toContain("overscroll-behavior: none;");

    const appViewportBlock =
      mobileCssRaw.match(/\.bs-app-viewport\s*\{[^}]*\}/)?.[0] ?? "";
    expect(appViewportBlock).toContain("overscroll-behavior: none;");

    const entryBlock = entryCssRaw.match(/\.bs-entry\s*\{[^}]*\}/)?.[0] ?? "";
    expect(entryBlock).toContain("overscroll-behavior: contain;");

    const sidebarNavBlock =
      componentsCssRaw.match(/\.bs-sidebar-nav\s*\{[^}]*\}/)?.[0] ?? "";
    expect(sidebarNavBlock).toContain("overflow-x: hidden;");
    expect(sidebarNavBlock).toContain("overscroll-behavior: contain;");

    const dialogBodyBlock =
      componentsCssRaw.match(/\.bs-dialog-body\s*\{[^}]*\}/)?.[0] ?? "";
    expect(dialogBodyBlock).toContain("overscroll-behavior: contain;");
  });

  it("applies elastic top/bottom edge pull, compresses overlay scrollbar, and springs back cleanly", () => {
    cleanupScrollbar = installScrollbarHoverObserver();
    cleanupBounce = installOverscrollBounce();

    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    scroller.style.overflowX = "hidden";
    const content = document.createElement("div");
    content.style.display = "block";
    const fixedChild = document.createElement("div");
    fixedChild.style.position = "fixed";
    scroller.append(content, fixedChild);
    document.body.appendChild(scroller);

    const geo = defineScrollGeometry(scroller, {
      clientHeight: 400,
      scrollHeight: 1200,
      scrollTop: 0,
    });

    // Wheel up past top edge
    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, bubbles: true, cancelable: true }),
    );
    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, bubbles: true, cancelable: true }),
    );
    flushFrames(4, 16);

    expect(scroller.dataset.overscrollEdge).toBe("top");
    const topMatch = content.style.translate.match(/0px ([0-9.]+)px/);
    expect(topMatch).not.toBeNull();
    const pulledPx = Number(topMatch?.[1] ?? 0);
    expect(pulledPx).toBeGreaterThan(2);
    expect(pulledPx).toBeLessThanOrEqual(34);
    // Fixed overlay children must never be shifted
    expect(fixedChild.style.translate).toBe("");

    // Overlay scrollbar thumb appears and compresses against top edge
    const thumb = document.querySelector<HTMLDivElement>(
      '.bs-overlay-scrollbar[data-axis="y"] .bs-overlay-scrollbar-thumb',
    );
    expect(thumb).not.toBeNull();
    const baseThumbHeight = (400 / 1200) * (400 - 8);
    expect(parseFloat(thumb!.style.height)).toBeLessThan(baseThumbHeight);

    // Let release idle window elapse and spring back to rest
    flushFrames(40, 16);
    expect(content.style.translate).toBe("");
    expect(scroller.dataset.overscrollEdge).toBeUndefined();

    // Now test bottom edge pull
    geo.setScrollTop(800);
    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: 120, bubbles: true, cancelable: true }),
    );
    flushFrames(4, 16);

    expect(scroller.dataset.overscrollEdge).toBe("bottom");
    const bottomMatch = content.style.translate.match(/0px -([0-9.]+)px/);
    expect(bottomMatch).not.toBeNull();
    expect(Number(bottomMatch?.[1] ?? 0)).toBeGreaterThan(2);

    flushFrames(40, 16);
    expect(content.style.translate).toBe("");
    expect(scroller.dataset.overscrollEdge).toBeUndefined();
  });

  it("yields automatically when native WebKit elastic overscroll is active", () => {
    cleanupScrollbar = installScrollbarHoverObserver();
    cleanupBounce = installOverscrollBounce();

    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    const content = document.createElement("div");
    content.style.display = "block";
    scroller.appendChild(content);
    document.body.appendChild(scroller);

    const geo = defineScrollGeometry(scroller, {
      clientHeight: 400,
      scrollHeight: 1200,
      scrollTop: 0,
    });

    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -80, bubbles: true, cancelable: true }),
    );
    // Simulate macOS WebKit natively rubber-banding scrollTop negative before next frame
    geo.setScrollTop(-24);
    scroller.dispatchEvent(new Event("scroll", { bubbles: false }));
    flushFrames(5, 16);

    // JS must not double-apply translate
    expect(content.style.translate).toBe("");
    expect(scroller.dataset.overscrollEdge).toBeUndefined();

    // Overlay scrollbar still compresses against the top edge for native overscroll
    const thumb = document.querySelector<HTMLDivElement>(
      '.bs-overlay-scrollbar[data-axis="y"] .bs-overlay-scrollbar-thumb',
    );
    expect(thumb).not.toBeNull();
    const baseThumbHeight = (400 / 1200) * (400 - 8);
    expect(parseFloat(thumb!.style.height)).toBeLessThan(baseThumbHeight);
  });

  it("supports horizontal overscroll on overflow-x containers and ignores non-scrollable areas", () => {
    cleanupBounce = installOverscrollBounce();

    const nonScrollable = document.createElement("div");
    const staticChild = document.createElement("div");
    staticChild.style.display = "block";
    nonScrollable.appendChild(staticChild);
    document.body.appendChild(nonScrollable);
    defineScrollGeometry(nonScrollable, {
      clientHeight: 300,
      scrollHeight: 300,
      clientWidth: 300,
      scrollWidth: 300,
    });

    nonScrollable.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, bubbles: true, cancelable: true }),
    );
    flushFrames(5, 16);
    expect(staticChild.style.translate).toBe("");

    const hScroller = document.createElement("div");
    hScroller.style.overflowX = "auto";
    const tableWrap = document.createElement("div");
    tableWrap.style.display = "block";
    hScroller.appendChild(tableWrap);
    document.body.appendChild(hScroller);
    defineScrollGeometry(hScroller, {
      clientHeight: 200,
      scrollHeight: 200,
      clientWidth: 300,
      scrollWidth: 900,
      scrollLeft: 0,
    });

    hScroller.dispatchEvent(
      new WheelEvent("wheel", { deltaX: -90, deltaY: 0, bubbles: true, cancelable: true }),
    );
    flushFrames(4, 16);
    expect(hScroller.dataset.overscrollEdge).toBe("left");
    expect(tableWrap.style.translate).toMatch(/^[0-9.]+px 0px$/);

    flushFrames(40, 16);
    expect(tableWrap.style.translate).toBe("");
  });

  it("respects prefers-reduced-motion and ignores ctrl+wheel zoom gestures", () => {
    cleanupBounce = installOverscrollBounce();

    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    const content = document.createElement("div");
    content.style.display = "block";
    scroller.appendChild(content);
    document.body.appendChild(scroller);
    defineScrollGeometry(scroller, {
      clientHeight: 400,
      scrollHeight: 1200,
      scrollTop: 0,
    });

    // ctrlKey pinch-zoom gesture must not bounce
    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, ctrlKey: true, bubbles: true }),
    );
    flushFrames(4, 16);
    expect(content.style.translate).toBe("");

    // prefers-reduced-motion must not bounce
    vi.spyOn(window, "matchMedia").mockImplementation(
      (query: string) =>
        ({
          matches: query === "(prefers-reduced-motion: reduce)",
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(),
        }) as unknown as MediaQueryList,
    );
    scroller.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, bubbles: true }),
    );
    flushFrames(4, 16);
    expect(content.style.translate).toBe("");
  });
});
