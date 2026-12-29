import { isTauriDesktop } from "./glass";

/**
 * Mobile browser dynamic viewport (`100dvh` + `window.visualViewport`) observer
 * (`Spec 012` §6.2 & Task 6.2).
 *
 * Updates CSS custom properties `--app-vh` and `--keyboard-inset` on `<html>`
 * whenever the iOS Safari / Android Chrome virtual keyboard opens or rotates,
 * preventing the chat composer from being covered by the soft keyboard.
 */

function setViewportCssVars(root: HTMLElement, appVh: string, keyboardInset: string): void {
  if (root.style.getPropertyValue("--app-vh") !== appVh) {
    root.style.setProperty("--app-vh", appVh);
  }
  if (root.style.getPropertyValue("--keyboard-inset") !== keyboardInset) {
    root.style.setProperty("--keyboard-inset", keyboardInset);
  }
}

export function syncMobileViewportMetrics(): void {
  if (typeof window === "undefined" || typeof document === "undefined") return;
  const root = document.documentElement;
  if (isTauriDesktop()) {
    setViewportCssVars(root, "100dvh", "0px");
    return;
  }
  const vv = window.visualViewport;
  if (vv) {
    const scale = typeof vv.scale === "number" && Number.isFinite(vv.scale) ? vv.scale : 1;
    const isZoomed = Math.abs(scale - 1) > 0.02;
    if (isZoomed) {
      // Do not treat pinch-zoom or desktop browser zoom as an active soft keyboard.
      setViewportCssVars(root, "100dvh", "0px");
      return;
    }
    const keyboardInset = Math.max(
      0,
      Math.round(window.innerHeight - vv.height - vv.offsetTop),
    );
    if (keyboardInset <= 0) {
      // No soft keyboard is shrinking the visual viewport; keep native CSS `100dvh`
      // so window resizing tracks the viewport synchronously without a stale pixel lag.
      setViewportCssVars(root, "100dvh", "0px");
      return;
    }
    const heightPx = Math.max(320, Math.round(vv.height));
    setViewportCssVars(root, `${heightPx}px`, `${keyboardInset}px`);
  } else {
    setViewportCssVars(root, "100dvh", "0px");
  }
}

export function installMobileViewportObserver(): () => void {
  if (typeof window === "undefined") return () => {};
  syncMobileViewportMetrics();
  if (isTauriDesktop()) return () => {};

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
