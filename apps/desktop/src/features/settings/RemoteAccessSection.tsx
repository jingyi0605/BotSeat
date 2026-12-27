import { useCallback, useEffect, useState } from "react";
import { Banner, Button, Input } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { isLoopbackHost } from "./localServiceState";
import {
  SectionLabel,
  SettingsDisclosure,
  SettingsGroup,
  SettingsRow,
  StatusLabel,
} from "./SettingsUi";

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

export function RemoteAccessSection({
  serverUrl,
  locale,
  bridge = hostBridge,
}: RemoteAccessSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [httpsPort, setHttpsPort] = useState("443");
  const [state, setState] = useState<TailscaleViewState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const isLocal = isLoopbackHost(serverUrl);

  const applyOutcomeJson = (json?: Record<string, unknown> | null) => {
    if (!json) return;
    setState({
      online: Boolean(json.online),
      dnsName: typeof json.dnsName === "string" && json.dnsName ? json.dnsName : null,
      httpsCertEnabled: Boolean(json.httpsCertEnabled),
      httpsPort: typeof json.httpsPort === "number" ? json.httpsPort : 443,
      publicUrl: typeof json.publicUrl === "string" && json.publicUrl ? json.publicUrl : null,
      ownership: typeof json.ownership === "string" ? json.ownership : null,
      funnelDetected: Boolean(json.funnelDetected),
      healthy: Boolean(json.healthy),
      issue: typeof json.issue === "string" ? json.issue : null,
    });
    if (typeof json.httpsPort === "number" && json.httpsPort > 0) {
      setHttpsPort(String(json.httpsPort));
    }
  };

  const refresh = useCallback(async () => {
    if (!isLocal || !bridge.tailscaleStatus) return;
    setBusy(true);
    setError(null);
    try {
      const res = await bridge.tailscaleStatus(serverUrl);
      // CLI `tailscale status` exits with code 2 while still emitting structured JSON when offline/degraded.
      if (res.json) {
        applyOutcomeJson(res.json);
      } else if (!res.ok) {
        setError((res.stderr || res.stdout || "").trim() || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, serverUrl, isLocal]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  if (!isLocal) return null;

  const routeActive = state?.ownership === "botseat" || state?.ownership === "external";
  const enabled = Boolean(state?.healthy && routeActive);
  // Status label: never claim "off" when the state is unknown or the route is broken.
  let statusTone: "success" | "warning" | "danger" | "neutral" = "neutral";
  let statusKey: AppMessageKey = "remoteAccessStatusDisabled";
  if (enabled) {
    statusTone = "success";
    statusKey = "remoteAccessStatusEnabled";
  } else if (routeActive) {
    statusTone = "warning";
    statusKey = "remoteAccessStatusDegraded";
  } else if (!state && error) {
    statusTone = "danger";
    statusKey = "remoteAccessStatusError";
  } else if (!state && bridge.tailscaleStatus) {
    statusKey = "remoteAccessStatusChecking";
  }

  const handleEnable = async () => {
    if (!bridge.tailscaleEnable) return;
    setBusy(true);
    setError(null);
    try {
      const res = await bridge.tailscaleEnable(serverUrl, Number(httpsPort) || 443);
      if (res.json) applyOutcomeJson(res.json);
      if (res.ok) {
        if (!res.json) await refresh();
      } else {
        setError((res.stderr || res.stdout || "").trim() || t("error"));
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
      if (res.ok) await refresh();
      else setError((res.stderr || res.stdout || "").trim() || t("error"));
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  let description: string = t("remoteAccessSubtitle");
  if (enabled && state?.publicUrl) description = state.publicUrl;
  else if (state && !state.online)
    description = `${t("remoteAccessOffline")} · ${t("remoteAccessSubtitle")}`;

  return (
    <section data-testid="remote-access-section" data-settings-anchor="remote-access">
      <SectionLabel>{t("remoteAccessTitle")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          title={
            <span className="inline-flex items-center gap-2.5">
              <span>{t("remoteAccessRowTitle")}</span>
              <StatusLabel tone={statusTone} testId="remote-access-status">
                {t(statusKey)}
              </StatusLabel>
            </span>
          }
          tip={t("remoteAccessTip")}
          description={description}
          control={
            routeActive ? (
              <Button
                variant="secondary"
                size="xs"
                loading={busy}
                onClick={() => void handleDisable()}
              >
                {t("remoteAccessDisableBtn")}
              </Button>
            ) : (
              <Button
                variant="secondary"
                size="xs"
                loading={busy}
                onClick={() => void handleEnable()}
              >
                {t("remoteAccessEnableBtn")}
              </Button>
            )
          }
        />
        {state?.funnelDetected ? (
          <div className="pb-3">
            <Banner tone="danger">{t("remoteAccessFunnelDetected")}</Banner>
          </div>
        ) : state?.issue ? (
          <div className="pb-3">
            <Banner tone="warning">{state.issue}</Banner>
          </div>
        ) : null}
        {error ? (
          <div className="pb-3">
            <Banner tone="danger">{error}</Banner>
          </div>
        ) : null}
        <SettingsDisclosure title={t("remoteAccessDetailsTitle")} testId="remote-access-details">
          <dl className="grid grid-cols-[auto_1fr] items-center gap-x-6 gap-y-2 pl-[22px] text-[12.5px]">
            <dt className="text-[var(--text-secondary)]">{t("remoteAccessNodeLabel")}</dt>
            <dd className="min-w-0 truncate text-[var(--text-primary)]">{state?.dnsName ?? "—"}</dd>
            <dt className="text-[var(--text-secondary)]">{t("remoteAccessPublicUrlLabel")}</dt>
            <dd className="min-w-0 truncate text-[var(--text-primary)]">
              {state?.publicUrl ?? "—"}
            </dd>
            <dt className="text-[var(--text-secondary)]">{t("remoteAccessCertLabel")}</dt>
            <dd className="text-[var(--text-primary)]">
              {state?.httpsCertEnabled ? t("remoteAccessCertReady") : t("remoteAccessCertMissing")}
            </dd>
            <dt className="text-[var(--text-secondary)]">{t("remoteAccessPortLabel")}</dt>
            <dd>
              <Input
                compact
                aria-label={t("remoteAccessPortLabel")}
                type="number"
                min={1}
                max={65535}
                className="w-[110px]"
                value={httpsPort}
                disabled={routeActive}
                onChange={(e) => setHttpsPort(e.target.value)}
              />
            </dd>
          </dl>
        </SettingsDisclosure>
      </SettingsGroup>
    </section>
  );
}
