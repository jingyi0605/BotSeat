import { useEffect, useState } from "react";
import { Lock, Network, RefreshCw, ShieldAlert } from "lucide-react";
import { Badge, Banner, Button, Card, Input } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { isLoopbackServerUrl } from "./LocalServicesPanel";

export interface RemoteAccessSectionProps {
  serverUrl: string;
  locale: Locale;
  bridge?: HostBridge;
}

/**
 * Strictly aligned with `crates/botseat-cli/src/commands/tailscale.rs::TailscaleStatusSnapshot`.
 */
interface TailscaleViewState {
  online: boolean;
  dnsName: string | null;
  httpsCertEnabled: boolean;
  httpsPort: number;
  publicUrl: string | null;
  ownership: string | null;
  funnelDetected: boolean;
  healthy: boolean;
  issue: string | null;
}

const INITIAL_STATE: TailscaleViewState = {
  online: false,
  dnsName: null,
  httpsCertEnabled: false,
  httpsPort: 443,
  publicUrl: null,
  ownership: null,
  funnelDetected: false,
  healthy: false,
  issue: null,
};

export function RemoteAccessSection({
  serverUrl,
  locale,
  bridge = hostBridge,
}: RemoteAccessSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [httpsPort, setHttpsPort] = useState("443");
  const [state, setState] = useState<TailscaleViewState>(INITIAL_STATE);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const isLocal = isLoopbackServerUrl(serverUrl);

  const applyOutcomeJson = (json?: Record<string, unknown> | null) => {
    if (!json) return;
    setState({
      online: Boolean(json.online),
      dnsName: typeof json.dnsName === "string" ? json.dnsName : null,
      httpsCertEnabled: Boolean(json.httpsCertEnabled),
      httpsPort: typeof json.httpsPort === "number" ? json.httpsPort : 443,
      publicUrl: typeof json.publicUrl === "string" ? json.publicUrl : null,
      ownership: typeof json.ownership === "string" ? json.ownership : null,
      funnelDetected: Boolean(json.funnelDetected),
      healthy: Boolean(json.healthy),
      issue: typeof json.issue === "string" ? json.issue : null,
    });
    if (typeof json.httpsPort === "number" && json.httpsPort > 0) {
      setHttpsPort(String(json.httpsPort));
    }
  };

  const refresh = async () => {
    if (!isLocal || !bridge.tailscaleStatus) return;
    setBusy(true);
    setError(null);
    try {
      const res = await bridge.tailscaleStatus(serverUrl);
      // CLI `tailscale status` exits with code 2 while still emitting structured JSON when offline/degraded
      if (res.json) {
        applyOutcomeJson(res.json);
      } else if (!res.ok) {
        setError(res.stderr || res.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (isLocal) {
      void refresh();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, serverUrl, isLocal]);

  if (!isLocal) {
    return null;
  }

  const routeActive = state.ownership === "botseat" || state.ownership === "external";

  const handleEnable = async () => {
    if (!bridge.tailscaleEnable) return;
    setBusy(true);
    setError(null);
    try {
      const parsedPort = Number(httpsPort) || 443;
      const res = await bridge.tailscaleEnable(serverUrl, parsedPort);
      if (res.json) {
        applyOutcomeJson(res.json);
      }
      if (res.ok) {
        if (!res.json) await refresh();
      } else {
        setError(res.stderr || res.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDisable = async () => {
    if (!bridge.tailscaleDisable) return;
    setBusy(true);
    setError(null);
    try {
      const res = await bridge.tailscaleDisable(serverUrl);
      if (res.ok) {
        await refresh();
      } else {
        setError(res.stderr || res.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card className="p-4 space-y-3" data-testid="remote-access-section">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex items-start gap-2.5">
          <Network className="w-4 h-4 mt-0.5 text-[var(--text-secondary)]" strokeWidth={1.75} />
          <div>
            <div className="flex items-center gap-2">
              <h3 className="text-h3 text-[var(--text-primary)]">{t("remoteAccessTitle")}</h3>
              <Badge tone={state.healthy && routeActive ? "success" : "neutral"} size="sm" dot>
                {state.healthy && routeActive
                  ? t("remoteAccessStatusEnabled")
                  : t("remoteAccessStatusDisabled")}
              </Badge>
            </div>
            <p className="text-caption text-[var(--text-secondary)] mt-0.5">
              {t("remoteAccessSubtitle")}
            </p>
          </div>
        </div>
        <Button
          variant="ghost"
          size="xs"
          loading={busy}
          leftIcon={<RefreshCw strokeWidth={1.75} />}
          onClick={() => void refresh()}
        >
          {t("localServicesRefreshBtn")}
        </Button>
      </div>

      {state.funnelDetected && (
        <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
          {t("remoteAccessFunnelDetected")}
        </Banner>
      )}
      {state.issue && !state.funnelDetected && (
        <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
          {state.issue}
        </Banner>
      )}
      {error && (
        <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
          {error}
        </Banner>
      )}

      <div className="flex items-center gap-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2 text-micro text-[var(--text-tertiary)]">
        <Lock className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
        <span>{t("remoteAccessFunnelBlockedNote")}</span>
      </div>

      {state.dnsName && (
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 text-caption">
          <div className="p-2.5 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
            <div className="text-micro text-[var(--text-tertiary)]">
              {t("remoteAccessNodeLabel")}
            </div>
            <div className="font-mono text-[var(--text-primary)] mt-0.5">{state.dnsName}</div>
          </div>
          <div className="p-2.5 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
            <div className="text-micro text-[var(--text-tertiary)]">
              {t("remoteAccessPublicUrlLabel")}
            </div>
            <div className="font-mono text-[var(--text-primary)] mt-0.5 truncate">
              {state.publicUrl ?? "-"}
            </div>
          </div>
          <div className="p-2.5 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
            <div className="text-micro text-[var(--text-tertiary)]">
              {t("remoteAccessRouteOwnerLabel")}
            </div>
            <div className="font-mono text-[var(--text-primary)] mt-0.5">
              {state.ownership ?? "none"}
            </div>
          </div>
          <div className="p-2.5 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
            <div className="text-micro text-[var(--text-tertiary)]">
              {t("remoteAccessCertLabel")} · {t("remoteAccessReadyLabel")}
            </div>
            <div className="mt-0.5 flex items-center gap-1.5">
              <Badge tone={state.httpsCertEnabled ? "success" : "warning"} size="sm">
                {state.httpsCertEnabled
                  ? t("remoteAccessCertReady")
                  : t("remoteAccessCertMissing")}
              </Badge>
              <Badge tone={state.healthy ? "success" : "neutral"} size="sm">
                {state.online ? "ONLINE" : "OFFLINE"}
              </Badge>
            </div>
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-end justify-between gap-3 pt-1">
        <div className="w-[180px]">
          <Input
            label={t("remoteAccessPortLabel")}
            type="number"
            min={1}
            max={65535}
            value={httpsPort}
            onChange={(e) => setHttpsPort(e.target.value)}
          />
        </div>
        <div className="flex items-center gap-2">
          {routeActive ? (
            <Button variant="danger" size="xs" loading={busy} onClick={() => void handleDisable()}>
              {t("remoteAccessDisableBtn")}
            </Button>
          ) : (
            <Button variant="primary" size="xs" loading={busy} onClick={() => void handleEnable()}>
              {t("remoteAccessEnableBtn")}
            </Button>
          )}
        </div>
      </div>
    </Card>
  );
}
