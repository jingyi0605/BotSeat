import "./browser-network.css";
import { useEffect, useRef, useState } from "react";
import { Laptop, Monitor, Server } from "lucide-react";
import { Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { hostBridge, type BrowserNetworkSharingView } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  BrowserNetworkConfigView,
  BrowserNetworkEgressView,
  BrowserNetworkQualityView,
} from "../../lib/types";
import { PrivateSettingValue } from "./PrivateSettingValue";
import { SectionLabel, SettingsGroup } from "./SettingsUi";

function formatRuntimeStatus(
  view: BrowserNetworkConfigView | null,
  t: (key: AppMessageKey) => string,
): string {
  if (!view) return t("settingsCloudBrowserNetLoading");
  const rtState = view.runtime?.state ?? "server";
  const activeId = view.runtime?.activeMachineId ?? view.machineId ?? null;
  const activeDevice = (view.devices ?? []).find((d) => d.machineId === activeId);
  const deviceName = activeDevice?.label ?? activeId ?? "device";

  switch (rtState) {
    case "server":
      if (view.mode === "ranked" && view.sourceOrder[0] && view.sourceOrder[0] !== "server") {
        return t("settingsCloudBrowserNetUsingServerRanked");
      }
      return t("settingsCloudBrowserNetUsingServer");
    case "ready":
      return t("settingsCloudBrowserNetUsingDevice").replace("{name}", deviceName);
    case "waiting_for_device":
      return t("settingsCloudBrowserNetWaitingDevice").replace("{name}", deviceName);
    case "applying":
      return t("settingsCloudBrowserNetApplying");
    default:
      return t("settingsCloudBrowserNetUnavailable");
  }
}

export function BrowserNetworkSection({
  api,
  locale,
  computerId,
  isHostedWeb,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  computerId?: string | null;
  isHostedWeb: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [view, setView] = useState<BrowserNetworkConfigView | null>(null);
  const [egress, setEgress] = useState<BrowserNetworkEgressView | null>(null);
  const [egressFailed, setEgressFailed] = useState(false);
  const [quality, setQuality] = useState<BrowserNetworkQualityView | null>(null);
  const [qualityFailed, setQualityFailed] = useState(false);
  const [testing, setTesting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sharing, setSharing] = useState<BrowserNetworkSharingView | null>(null);
  const [sharingBusy, setSharingBusy] = useState(false);

  useEffect(() => {
    if (isHostedWeb || !hostBridge.isDesktop) return;
    let active = true;
    const syncLocal = async () => {
      try {
        const next = await hostBridge.getBrowserNetworkSharingStatus?.();
        if (active && next) setSharing(next);
      } catch {
        // Ignore transient IPC unavailability
      }
    };
    void syncLocal();
    const unsub = hostBridge.subscribeHostBridgeStatus?.((st) => {
      if (active) setSharing(st.browserNetwork);
    });
    return () => {
      active = false;
      unsub?.();
    };
  }, [isHostedWeb]);

  useEffect(() => {
    if (!api?.getBrowserNetworkSettings) return;
    setView(null);
    setEgress(null);
    setQuality(null);
    setEgressFailed(false);
    setQualityFailed(false);
    setError(null);

    let active = true;
    const refresh = async () => {
      try {
        const next = await api.getBrowserNetworkSettings?.(computerId ?? undefined);
        if (active && next) {
          setView(next);
          setError(null);
        }
      } catch (err) {
        if (active) {
          setError((err as Error)?.message || t("settingsCloudBrowserNetUnavailable"));
        }
      }
    };
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5_000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [api, computerId]);

  const rtState = view?.runtime?.state ?? (view ? "server" : "unknown");
  const ready = Boolean(view && ["ready", "server"].includes(rtState));
  const routeKey =
    view?.runtime?.routeEpoch ??
    `${view?.revision ?? 0}:${rtState}:${view?.runtime?.activeMachineId ?? ""}`;
  const routeRef = useRef(routeKey);
  routeRef.current = routeKey;

  useEffect(() => {
    setQuality(null);
    setQualityFailed(false);
  }, [routeKey]);

  useEffect(() => {
    if (!api?.probeBrowserNetworkEgress || !ready) return;
    let active = true;
    setEgress(null);
    setEgressFailed(false);

    const checkEgress = async () => {
      try {
        const res = await api.probeBrowserNetworkEgress?.(computerId ?? undefined);
        if (active && res) {
          setEgress(res);
          setEgressFailed(false);
        }
      } catch {
        if (active) {
          setEgress(null);
          setEgressFailed(true);
        }
      }
    };
    void checkEgress();
    const timer = window.setInterval(() => void checkEgress(), 60_000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [api, computerId, routeKey, ready]);

  const perComputerOrder =
    computerId && view?.byComputer?.[computerId]?.length
      ? view.byComputer[computerId]
      : null;
  const ranked =
    perComputerOrder ?? (view?.sourceOrder?.length ? view.sourceOrder : ["server"]);
  const activeId = rtState === "server" ? "server" : (view?.runtime?.activeMachineId ?? "server");

  const selectSource = async (sourceId: string) => {
    if (!api?.patchBrowserNetworkSettings || !view || busy || sourceId === activeId) return;
    const device = (view.devices ?? []).find((d) => d.machineId === sourceId);
    const available =
      sourceId === "server" ||
      Boolean(device?.enabled && (device.working || (device.connected && device.sharingAllowed)));
    if (!available) return;

    setBusy(true);
    setError(null);
    try {
      const next = await api.patchBrowserNetworkSettings({
        expectedRevision: view.revision,
        mode: "ranked",
        machineId: null,
        sourceOrder: [sourceId, ...ranked.filter((c) => c !== sourceId)],
        computerId: computerId ?? undefined,
      });
      setView(next);
    } catch (err) {
      setError((err as Error)?.message || String(err));
      try {
        const latest = await api.getBrowserNetworkSettings?.(computerId ?? undefined);
        if (latest) setView(latest);
      } catch {
        /* keep error visible */
      }
    } finally {
      setBusy(false);
    }
  };

  const runQualityTest = async () => {
    if (!api?.probeBrowserNetworkQuality || testing || !ready) return;
    const epoch = routeKey;
    setTesting(true);
    setQualityFailed(false);
    try {
      const result = await api.probeBrowserNetworkQuality(computerId ?? undefined);
      if (routeRef.current === epoch) {
        setQuality(result);
      }
    } catch {
      if (routeRef.current === epoch) {
        setQuality(null);
        setQualityFailed(true);
      }
    } finally {
      setTesting(false);
    }
  };

  const ipv4State = !view
    ? "unknown"
    : view.runtime?.ipv4Ready === true
      ? "working"
      : view.runtime?.ipv4Ready === false
        ? "unknown"
        : "unknown";
  const ipv6State = !view
    ? "unknown"
    : view.runtime?.ipv6Ready === true
      ? "working"
      : view.runtime?.ipv6Ready === false
        ? "unknown"
        : "unknown";

  const protocolLabel = (state: "working" | "unknown") =>
    state === "working"
      ? t("settingsCloudBrowserNetWorking")
      : t("settingsCloudBrowserNetNotChecked");

  return (
    <section data-settings-anchor="browser-network">
      <SectionLabel>{t("settingsCloudBrowserNetSection")}</SectionLabel>
      <SettingsGroup>
        <p role="status" className="bn-status">
          {formatRuntimeStatus(view, t)}
        </p>

        <ol aria-label={t("settingsCloudBrowserNetSection")} className="bn-list">
          {ranked.map((id, index) => {
            const device = (view?.devices ?? []).find((d) => d.machineId === id);
            const name =
              id === "server"
                ? t("settingsCloudBrowserNetServerSource")
                : (device?.label ?? t("settingsCloudBrowserNetNotWorking"));
            const available =
              id === "server" ||
              Boolean(
                device?.enabled && (device.working || (device.connected && device.sharingAllowed)),
              );
            const active = ready && activeId === id;
            const Icon =
              id === "server" ? Server : /mini|desktop|studio/i.test(name) ? Monitor : Laptop;

            return (
              <li key={id} data-network-source={id} className="bn-source">
                <button
                  type="button"
                  onClick={() => void selectSource(id)}
                  disabled={busy || !view || !available || active}
                  aria-current={active ? "true" : undefined}
                  className="bn-source-button"
                >
                  <span className="bn-rank">{index + 1}</span>
                  <Icon size={16} strokeWidth={1.7} className="bn-icon" />
                  <span className="bn-device-label">
                    <span className="bn-name">{name}</span>
                  </span>
                  <span
                    className={`bn-device-status${available ? " bn-working" : ""}${
                      active ? " bn-in-use" : ""
                    }`}
                  >
                    <span className="bn-status-dot" aria-hidden="true" />
                    {active
                      ? t("settingsCloudBrowserNetInUse")
                      : available
                        ? t("settingsCloudBrowserNetWorking")
                        : t("settingsCloudBrowserNetNotWorking")}
                  </span>
                </button>
              </li>
            );
          })}
        </ol>

        <div className="bn-protocols" role="group" aria-label={t("settingsCloudBrowserNetProtocols")}>
          <span className="bn-protocol-title">{t("settingsCloudBrowserNetProtocols")}</span>
          <span className="bn-protocol-values">
            <span className={`bn-protocol ${ipv4State}`}>
              <span className="bn-status-dot" aria-hidden="true" />
              <span>IPv4</span>
              <span className="bn-protocol-state">{protocolLabel(ipv4State)}</span>
            </span>
            <span className={`bn-protocol ${ipv6State}`}>
              <span className="bn-status-dot" aria-hidden="true" />
              <span>IPv6</span>
              <span className="bn-protocol-state">{protocolLabel(ipv6State)}</span>
            </span>
          </span>
        </div>

        <div className="bn-egress" key={routeKey}>
          <span>{t("settingsCloudBrowserNetExitIp")}</span>
          {ready && egress && egress.ip ? (
            <div className="bn-egress-values">
              <PrivateSettingValue value={egress.ip} label={t("settingsCloudBrowserNetExitIp")} />
              {egress.location ? (
                <>
                  <span aria-hidden="true">·</span>
                  <PrivateSettingValue value={egress.location} label="Exit location" />
                </>
              ) : null}
            </div>
          ) : (
            <span className="bn-egress-pending">
              {!ready || egressFailed
                ? t("settingsUnavailable")
                : t("settingsCloudBrowserNetChecking")}
            </span>
          )}
        </div>

        <div className="bn-quality">
          <span className="bn-quality-label">{t("settingsCloudBrowserNetConnTest")}</span>
          <div className="bn-quality-values" aria-live="polite">
            {ready && quality ? (
              <>
                <span>{quality.latencyMs} ms</span>
                <span>↓ ~{quality.downloadMbps.toFixed(1)} Mbps</span>
                <span>↑ ~{quality.uploadMbps.toFixed(1)} Mbps</span>
              </>
            ) : qualityFailed ? (
              <span>{t("settingsCloudBrowserNetTestUnavailable")}</span>
            ) : null}
          </div>
          <Button
            variant="secondary"
            size="xs"
            disabled={!ready || testing}
            onClick={() => void runQualityTest()}
          >
            {testing ? t("settingsCloudTestingBtn") : t("settingsCloudBrowserNetTestBtn")}
          </Button>
        </div>

        {!isHostedWeb ? (
          <label
            className={`bn-share${!sharing?.connected || sharingBusy ? " bn-share-disabled" : ""}`}
            title={sharing?.lastError ?? undefined}
          >
            <span>{t("settingsCloudBrowserNetShareHost")}</span>
            <input
              type="checkbox"
              aria-label={t("settingsCloudBrowserNetShareHost")}
              checked={Boolean(sharing?.sharingAllowed)}
              disabled={!sharing?.connected || sharingBusy}
              onChange={(e) => {
                const enabled = e.target.checked;
                setSharingBusy(true);
                setError(null);
                void hostBridge
                  .setBrowserNetworkSharing?.(enabled)
                  .then((next) => {
                    if (next) setSharing(next);
                    return api?.getBrowserNetworkSettings?.(computerId ?? undefined);
                  })
                  .then((refreshed) => {
                    if (refreshed) setView(refreshed);
                  })
                  .catch((err) => setError((err as Error)?.message || String(err)))
                  .finally(() => setSharingBusy(false));
              }}
              className="bn-switch"
            />
          </label>
        ) : null}

        {view && !ready ? (
          <div className="pb-3 pt-1">
            <Button
              variant="secondary"
              size="xs"
              disabled={busy}
              onClick={() => {
                if (!api?.retryBrowserNetwork) return;
                setBusy(true);
                void api
                  .retryBrowserNetwork()
                  .then(setView)
                  .catch((e) => setError((e as Error)?.message || String(e)))
                  .finally(() => setBusy(false));
              }}
            >
              {t("settingsCloudBrowserNetRetryBtn")}
            </Button>
          </div>
        ) : null}

        {error ? (
          <p role="alert" className="bn-error">
            {error}
          </p>
        ) : null}
      </SettingsGroup>
    </section>
  );
}
