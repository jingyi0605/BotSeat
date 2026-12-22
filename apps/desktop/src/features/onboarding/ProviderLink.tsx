import { invoke } from "@tauri-apps/api/core";
import { useState, type ReactNode } from "react";
import { isTauriDesktop } from "../../lib/glass";

export function ProviderLink({
  href,
  children,
  className = "",
}: {
  href: string;
  children: ReactNode;
  className?: string;
}) {
  const [manual, setManual] = useState(false);
  if (!/^https?:\/\//i.test(href)) return null;
  return (
    <>
      <a
        href={href}
        target="_blank"
        rel="noreferrer"
        className={`bs-ai-link ${className}`}
        onClick={(event) => {
          if (!isTauriDesktop()) return;
          event.preventDefault();
          void invoke("open_provider_url", { url: href }).catch(() => setManual(true));
        }}
      >
        {children}
      </a>
      {manual && <input readOnly className="bs-onb-select" value={href} onFocus={(e) => e.target.select()} />}
    </>
  );
}
