import { afterEach, describe, expect, it, vi } from "vitest";
import { installExternalLinkHandler } from "../lib/external-links";

function mountAnchor(attrs: Record<string, string>, text = "link"): HTMLAnchorElement {
  const a = document.createElement("a");
  for (const [k, v] of Object.entries(attrs)) a.setAttribute(k, v);
  const span = document.createElement("span");
  span.textContent = text;
  a.appendChild(span);
  document.body.appendChild(a);
  return a;
}

function click(el: Element, init: MouseEventInit = {}): MouseEvent {
  const ev = new MouseEvent("click", { bubbles: true, cancelable: true, button: 0, ...init });
  el.dispatchEvent(ev);
  return ev;
}

describe("installExternalLinkHandler", () => {
  let dispose: (() => void) | null = null;

  afterEach(() => {
    dispose?.();
    dispose = null;
    document.body.innerHTML = "";
  });

  it("opens target=_blank http(s) links (citation and favicon chip) via the host", () => {
    const open = vi.fn().mockResolvedValue(undefined);
    dispose = installExternalLinkHandler(open);
    const a = mountAnchor({
      href: "https://www.gov.cn/flfg/2006-08/08/content_21681.htm",
      target: "_blank",
      rel: "noopener noreferrer",
    });

    const ev = click(a.querySelector("span")!);

    expect(ev.defaultPrevented).toBe(true);
    expect(open).toHaveBeenCalledWith("https://www.gov.cn/flfg/2006-08/08/content_21681.htm");
  });

  it("opens cross-origin links without target=_blank too", () => {
    const open = vi.fn().mockResolvedValue(undefined);
    dispose = installExternalLinkHandler(open);
    const a = mountAnchor({ href: "http://example.com/a" });

    expect(click(a).defaultPrevented).toBe(true);
    expect(open).toHaveBeenCalledWith("http://example.com/a");
  });

  it("leaves handled clicks, same-origin links and non-http links alone", () => {
    const open = vi.fn().mockResolvedValue(undefined);
    dispose = installExternalLinkHandler(open);

    const handled = mountAnchor({ href: "https://example.com/", target: "_blank" });
    handled.addEventListener("click", (e) => e.preventDefault());
    click(handled);

    const sameOrigin = mountAnchor({ href: `${window.location.origin}/settings` });
    expect(click(sameOrigin).defaultPrevented).toBe(false);

    const mail = mountAnchor({ href: "mailto:a@example.com", target: "_blank" });
    expect(click(mail).defaultPrevented).toBe(false);

    const hash = mountAnchor({ href: "#section" });
    expect(click(hash).defaultPrevented).toBe(false);

    expect(open).not.toHaveBeenCalled();
  });

  it("stops intercepting after dispose", () => {
    const open = vi.fn().mockResolvedValue(undefined);
    installExternalLinkHandler(open)();
    const a = mountAnchor({ href: "https://example.com/", target: "_blank" });
    a.addEventListener("click", (e) => e.preventDefault()); // keep jsdom from navigating
    click(a);
    expect(open).not.toHaveBeenCalled();
  });
});
