import * as Menu from "@radix-ui/react-dropdown-menu";
import { useEffect, useRef, useState } from "react";
import { AppWindow, ChevronDown, ExternalLink, FolderOpen, RefreshCw } from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  hostBridge,
  type AssetApplication,
  type HostBridge,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

export interface AssetActionsProps {
  fileName: string;
  bytes: Uint8Array | null;
  locale: Locale;
  bridge?: HostBridge;
}

const supported =
  /\.(csv|docx?|epub|html?|json|key|log|markdown|md|numbers|od[pst]|pages|pdf|pptx?|rtf|tsv|txt|xlsx?|xml|ya?ml|avif|bmp|gif|heic|jpe?g|png|svg|tiff?|webp|aac|flac|m4a|mp3|ogg|opus|wav|avi|m4v|mkv|mov|mp4|webm)$/i;

export function bytesToBase64(bytes: Uint8Array): string {
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += 24576) {
    chunks.push(btoa(String.fromCharCode(...bytes.subarray(i, i + 24576))));
  }
  return chunks.join("");
}

function Icon({ app }: { app?: AssetApplication }) {
  return app?.icon ? <img src={app.icon} alt="" /> : <AppWindow size={16} />;
}

export function AssetActions({ fileName, bytes, locale, bridge = hostBridge }: AssetActionsProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [busy, setBusy] = useState(false);
  const opening = useRef(false);
  const [error, setError] = useState("");
  const [apps, setApps] = useState<AssetApplication[]>([]);
  const [lookupFailed, setLookupFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const available =
    bridge.isDesktop &&
    Boolean(bridge.openAsset) &&
    supported.test(fileName) &&
    !/^(con|aux|prn|nul|com[1-9]|lpt[1-9])\s*\./i.test(fileName);
  useEffect(() => {
    setApps([]);
    setError("");
  }, [fileName, bridge]);
  useEffect(() => {
    if (!available || !bridge.assetApplications) return;
    let live = true;
    setLookupFailed(false);
    void bridge
      .assetApplications(fileName)
      .then((result) => {
        if (live) setApps(result);
      })
      .catch(() => {
        if (live) setLookupFailed(true);
      });
    return () => {
      live = false;
    };
  }, [available, fileName, bridge, revision]);

  if (!available || !bytes?.length) return null;
  const open = async (mode: "default" | "open_with" | "reveal" | "application", applicationId?: string) => {
    if (opening.current) return;
    opening.current = true;
    setBusy(true);
    setError("");
    try {
      await bridge.openAsset?.({ fileName, bytesBase64: bytesToBase64(bytes), mode, applicationId });
    } catch (err) {
      setError(t("assetOpenBlockedPrefix") + " " + formatDesktopError(err));
    } finally {
      opening.current = false;
      setBusy(false);
    }
  };
  const preferred = apps.find((app) => app.preferred);
  const main = preferred ?? apps[0];
  const primaryLabel = main ? t("previewOpenIn") + " " + main.name : t("assetOpenDefaultBtn");
  const chooseLabel = t("assetOpenWithBtn");
  return (
    <div className="bs-app-picker" data-testid="asset-external-actions">
      <button
        type="button"
        className="bs-view-tool"
        title={primaryLabel}
        aria-label={primaryLabel}
        disabled={busy}
        onClick={() => void (main && !main.preferred ? open("application", main.id) : open("default"))}
      >
        <Icon app={main} />
      </button>
      {bridge.assetApplications ? (
        <Menu.Root onOpenChange={(expanded) => {
          if (expanded) setRevision((value) => value + 1);
        }}>
          <Menu.Trigger className="bs-view-tool" disabled={busy} title={chooseLabel} aria-label={chooseLabel}>
            <ChevronDown />
          </Menu.Trigger>
          <Menu.Portal>
            <Menu.Content className="bs-app-menu" align="end" collisionPadding={10} sideOffset={6}>
              {apps.map((app) => (
                <Menu.Item key={app.id} onSelect={() => void open("application", app.id)}>
                  <Icon app={app} />
                  {app.name}
                  {app.preferred && <small>{t("previewDefaultApp")}</small>}
                </Menu.Item>
              ))}
              {!preferred && (
                <Menu.Item onSelect={() => void open("default")}>
                  <ExternalLink />
                  {t("assetOpenDefaultBtn")}
                </Menu.Item>
              )}
              {lookupFailed && (
                <Menu.Item onSelect={() => setRevision((value) => value + 1)}>
                  <RefreshCw />
                  {t("retry")}
                </Menu.Item>
              )}
              <Menu.Separator />
              <Menu.Item onSelect={() => void open("open_with")}>
                <Icon />
                {t("previewChooseApp")}
              </Menu.Item>
              <Menu.Item onSelect={() => void open("reveal")}>
                <FolderOpen />
                {t("assetRevealBtn")}
              </Menu.Item>
            </Menu.Content>
          </Menu.Portal>
        </Menu.Root>
      ) : (
        <>
          <button
            type="button"
            className="bs-view-tool"
            aria-label={chooseLabel}
            disabled={busy}
            onClick={() => void open("open_with")}
          >
            <ChevronDown />
          </button>
          <button
            type="button"
            className="bs-view-tool"
            aria-label={t("assetRevealBtn")}
            disabled={busy}
            onClick={() => void open("reveal")}
          >
            <FolderOpen />
          </button>
        </>
      )}
      {error && (
        <span role="alert" data-testid="asset-open-error" className="bs-open-error">
          {error}
        </span>
      )}
    </div>
  );
}
