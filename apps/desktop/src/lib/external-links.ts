import { isTauriDesktop } from "./glass";

/**
 * Returns the http(s) URL an anchor should open in the system browser, or null when the
 * anchor is an in-app link (same origin without `target="_blank"`) or not http(s).
 */
export function externalHrefFor(anchor: HTMLAnchorElement, appOrigin: string): string | null {
  const raw = anchor.getAttribute("href");
  if (!raw) return null;
  let url: URL;
  try {
    url = new URL(raw, anchor.baseURI);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  if (url.origin === appOrigin && anchor.target !== "_blank") return null;
  return url.href;
}

/**
 * The Tauri WebView has no new-window handler, so `<a target="_blank">` and other external
 * links silently do nothing. Route every unhandled http(s) link click to the system browser.
 * Components that open links themselves call `preventDefault` and are left alone.
 */
export function installExternalLinkHandler(
  openExternalUrl: (url: string) => Promise<void>,
  target: Window = window,
): () => void {
  const onClick = (event: MouseEvent) => {
    if (event.defaultPrevented || event.button > 1) return;
    const node = event.target;
    if (!(node instanceof Element)) return;
    const anchor = node.closest("a[href]");
    if (!(anchor instanceof HTMLAnchorElement)) return;
    const href = externalHrefFor(anchor, target.location.origin);
    if (!href) return;
    event.preventDefault();
    void openExternalUrl(href).catch(() => {});
  };
  target.addEventListener("click", onClick);
  target.addEventListener("auxclick", onClick);
  return () => {
    target.removeEventListener("click", onClick);
    target.removeEventListener("auxclick", onClick);
  };
}

/** Installs the handler only inside the desktop host; browsers already open links natively. */
export function installDesktopExternalLinkHandler(
  openExternalUrl: (url: string) => Promise<void>,
): () => void {
  if (!isTauriDesktop()) return () => {};
  return installExternalLinkHandler(openExternalUrl);
}
