/**
 * Mobile browser dynamic viewport (`100dvh` + `window.visualViewport`) observer
 * (`Spec 012` §6.2 & Task 6.2).
 *
 * Updates CSS custom properties `--app-vh` and `--keyboard-inset` on `<html>`
 * whenever the iOS Safari / Android Chrome virtual keyboard opens or rotates,
 * preventing the chat composer from being covered by the soft keyboard.
 */

export function syncMobileViewportMetrics(): void {
  if (typeof window === "undefined" || typeof document === "undefined") return;
  const root = document.documentElement;
  const vv = window.visualViewport;
  if (vv) {
    const scale = typeof vv.scale === "number" && Number.isFinite(vv.scale) ? vv.scale : 1;
    const isZoomed = Math.abs(scale - 1) > 0.02;
    if (isZoomed) {
      // Do not treat pinch-zoom or desktop browser zoom as an active soft keyboard.
      root.style.setProperty("--app-vh", "100dvh");
      root.style.setProperty("--keyboard-inset", "0px");
      return;
    }
    const heightPx = Math.max(320, Math.round(vv.height));
    const keyboardInset = Math.max(
      0,
      Math.round(window.innerHeight - vv.height - vv.offsetTop),
    );
    root.style.setProperty("--app-vh", `${heightPx}px`);
    root.style.setProperty("--keyboard-inset", `${keyboardInset}px`);
  } else {
    root.style.setProperty("--app-vh", "100dvh");
    root.style.setProperty("--keyboard-inset", "0px");
  }
}

export function installMobileViewportObserver(): () => void {
  if (typeof window === "undefined") return () => {};
  syncMobileViewportMetrics();

  const onUpdate = () => syncMobileViewportMetrics();
  window.addEventListener("resize", onUpdate, { passive: true });
  window.addEventListener("orientationchange", onUpdate, { passive: true });
  const vv = window.visualViewport;
  vv?.addEventListener("resize", onUpdate, { passive: true });
  vv?.addEventListener("scroll", onUpdate, { passive: true });

  return () => {
    window.removeEventListener("resize", onUpdate);
    window.removeEventListener("orientationchange", onUpdate);
    vv?.removeEventListener("resize", onUpdate);
    vv?.removeEventListener("scroll", onUpdate);
  };
}
