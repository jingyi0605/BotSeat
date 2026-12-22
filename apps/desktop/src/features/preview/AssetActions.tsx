import { useState } from "react";
import { AppWindow, ExternalLink, FolderOpen } from "lucide-react";
import { Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

export interface AssetActionsProps {
  fileName: string;
  bytes: Uint8Array | null;
  locale: Locale;
  bridge?: HostBridge;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Desktop-only external asset opener (`open-asset`, Spec 012 `FP-100`).
 * Supports default app open, open-with selector, and folder reveal.
 * Never renders in Hosted Web mode; delegates filename sanitization & executable blocking to Rust host.
 */
export function AssetActions({
  fileName,
  bytes,
  locale,
  bridge = hostBridge,
}: AssetActionsProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!bridge.isDesktop || !bridge.openAsset || !bytes || bytes.byteLength === 0) {
    return null;
  }

  const runOpen = async (mode: "default" | "open_with" | "reveal") => {
    setBusy(true);
    setError(null);
    try {
      await bridge.openAsset?.({
        fileName,
        bytesBase64: bytesToBase64(bytes),
        mode,
      });
    } catch (err) {
      setError(`${t("assetOpenBlockedPrefix")} ${formatDesktopError(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-1.5" data-testid="asset-external-actions">
      <Button
        variant="secondary"
        size="xs"
        loading={busy}
        leftIcon={<ExternalLink strokeWidth={1.75} />}
        onClick={() => void runOpen("default")}
      >
        {t("assetOpenDefaultBtn")}
      </Button>
      <Button
        variant="ghost"
        size="xs"
        disabled={busy}
        leftIcon={<AppWindow strokeWidth={1.75} />}
        onClick={() => void runOpen("open_with")}
      >
        {t("assetOpenWithBtn")}
      </Button>
      <Button
        variant="ghost"
        size="xs"
        disabled={busy}
        leftIcon={<FolderOpen strokeWidth={1.75} />}
        onClick={() => void runOpen("reveal")}
      >
        {t("assetRevealBtn")}
      </Button>
      {error && (
        <span
          role="alert"
          className="text-micro text-[var(--status-danger-fg)]"
          data-testid="asset-open-error"
        >
          {error}
        </span>
      )}
    </div>
  );
}
