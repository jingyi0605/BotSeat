import { useEffect, useState, type FormEvent } from "react";
import { CheckCircle2, Globe, Radar, Wifi, XCircle } from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  Input,
  PasswordInput,
  SegmentedControl,
  Switch,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

export interface ProxySectionProps {
  serverUrl: string;
  locale: Locale;
  bridge?: HostBridge;
}

interface ProxyProbeItem {
  name: string;
  ok: boolean;
  detail: string;
}

export function ProxySection({ serverUrl, locale, bridge = hostBridge }: ProxySectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [mode, setMode] = useState<"off" | "manual" | "system">("off");
  const [protocol, setProtocol] = useState<"http" | "https" | "socks5">("http");
  const [host, setHost] = useState("");
  const [port, setPort] = useState("7890");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [hasPassword, setHasPassword] = useState(false);
  const [clearPassword, setClearPassword] = useState(false);
  const [noProxy, setNoProxy] = useState("");
  const [applyToContainers, setApplyToContainers] = useState(true);
  const [applyToDockerDaemon, setApplyToDockerDaemon] = useState(true);
  const [probes, setProbes] = useState<ProxyProbeItem[]>([]);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    void bridge
      .localServerProxyGet?.(serverUrl)
      .then((res) => {
        if (!active || !res.ok || !res.json) return;
        const j = res.json;
        if (j.mode === "off" || j.mode === "manual" || j.mode === "system") {
          setMode(j.mode);
        }
        if (j.protocol === "http" || j.protocol === "https" || j.protocol === "socks5") {
          setProtocol(j.protocol);
        }
        if (typeof j.host === "string") setHost(j.host);
        if (typeof j.port === "number" && j.port > 0) setPort(String(j.port));
        if (typeof j.username === "string") setUsername(j.username);
        setHasPassword(Boolean(j.hasPassword));
        if (typeof j.noProxy === "string") setNoProxy(j.noProxy);
        if (typeof j.applyToContainers === "boolean") setApplyToContainers(j.applyToContainers);
        if (typeof j.applyToDockerDaemon === "boolean") {
          setApplyToDockerDaemon(j.applyToDockerDaemon);
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [bridge, serverUrl]);

  const handleDetectSystem = async () => {
    if (!bridge.detectSystemProxy) return;
    setError(null);
    setFeedback(null);
    try {
      const detected = await bridge.detectSystemProxy();
      setMode(detected.enabled ? "system" : "off");
      if (detected.protocol === "socks5" || detected.protocol === "https") {
        setProtocol(detected.protocol);
      } else {
        setProtocol("http");
      }
      if (detected.host) setHost(detected.host);
      if (detected.port > 0) setPort(String(detected.port));
      if (detected.noProxy) setNoProxy(detected.noProxy);
    } catch (err) {
      setError(formatDesktopError(err));
    }
  };

  const buildReq = () => ({
    mode,
    protocol,
    host: mode === "off" ? undefined : host.trim() || undefined,
    port: mode === "off" ? undefined : Number(port) || undefined,
    username: username.trim() || undefined,
    // Omit `password` when blank so CLI retains existing stored password unless `clearPassword` is checked!
    password: password ? password : undefined,
    clearPassword,
    noProxy: noProxy.trim() || undefined,
    applyToContainers,
    applyToDockerDaemon,
  });

  const handleTest = async () => {
    if (!bridge.localServerProxyTest) return;
    setBusy(true);
    setError(null);
    setFeedback(null);
    setProbes([]);
    try {
      const res = await bridge.localServerProxyTest(serverUrl, buildReq());
      const rawProbes = Array.isArray(res.json?.probes)
        ? (res.json.probes as ProxyProbeItem[])
        : [];
      setProbes(rawProbes);
      if (res.ok && res.json?.ok !== false) {
        setFeedback(t("proxyTestOk"));
      } else if (rawProbes.length === 0) {
        setError(res.stderr || res.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleSave = async (e: FormEvent) => {
    e.preventDefault();
    if (!bridge.localServerProxySet) return;
    setBusy(true);
    setError(null);
    setFeedback(null);
    try {
      const res = await bridge.localServerProxySet(serverUrl, buildReq());
      setPassword("");
      setClearPassword(false);
      if (res.ok) {
        if (typeof res.json?.hasPassword === "boolean") {
          setHasPassword(res.json.hasPassword);
        }
        setFeedback(t("proxySaved"));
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
    <Card className="p-4 space-y-3" data-testid="proxy-section">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Globe className="w-4 h-4 text-[var(--text-secondary)]" strokeWidth={1.75} />
          <h3 className="text-h3 text-[var(--text-primary)]">{t("proxyTitle")}</h3>
        </div>
        <Button
          type="button"
          variant="secondary"
          size="xs"
          leftIcon={<Radar strokeWidth={1.75} />}
          onClick={() => void handleDetectSystem()}
        >
          {t("proxyDetectSystemBtn")}
        </Button>
      </div>

      {error && <Banner tone="danger">{error}</Banner>}
      {feedback && (
        <Banner tone="success" icon={<CheckCircle2 strokeWidth={1.75} />}>
          {feedback}
        </Banner>
      )}

      <form onSubmit={(e) => void handleSave(e)} className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <span className="text-body-sm text-[var(--text-primary)]">{t("proxyModeLabel")}</span>
          <SegmentedControl<"off" | "manual" | "system">
            ariaLabel={t("proxyModeLabel")}
            size="xs"
            value={mode}
            onChange={(next) => {
              setMode(next);
              if (next === "system") void handleDetectSystem();
            }}
            options={[
              { value: "off", label: t("proxyModeOff") },
              { value: "manual", label: t("proxyModeManual") },
              { value: "system", label: t("proxyModeSystem") },
            ]}
          />
        </div>

        {mode !== "off" && (
          <div className="space-y-3 pt-1">
            <div className="flex items-center justify-between gap-2">
              <span className="text-caption text-[var(--text-secondary)]">
                {t("proxyProtocolLabel")}
              </span>
              <SegmentedControl<"http" | "https" | "socks5">
                ariaLabel={t("proxyProtocolLabel")}
                size="xs"
                value={protocol}
                onChange={setProtocol}
                options={[
                  { value: "http", label: "HTTP" },
                  { value: "https", label: "HTTPS" },
                  { value: "socks5", label: "SOCKS5" },
                ]}
              />
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
              <div className="sm:col-span-2">
                <Input
                  label={t("proxyHostLabel")}
                  placeholder="127.0.0.1"
                  value={host}
                  onChange={(e) => setHost(e.target.value)}
                />
              </div>
              <Input
                label={t("proxyPortLabel")}
                type="number"
                value={port}
                onChange={(e) => setPort(e.target.value)}
              />
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              <Input
                label={t("proxyUsernameLabel")}
                value={username}
                onChange={(e) => setUsername(e.target.value)}
              />
              <PasswordInput
                label={t("proxyPasswordLabel")}
                hint={hasPassword ? t("proxyHasPasswordHint") : undefined}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </div>

            {hasPassword && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("proxyClearPasswordLabel")}
                </span>
                <Switch
                  checked={clearPassword}
                  ariaLabel={t("proxyClearPasswordLabel")}
                  onCheckedChange={setClearPassword}
                />
              </div>
            )}

            <Input
              label={t("proxyNoProxyLabel")}
              value={noProxy}
              onChange={(e) => setNoProxy(e.target.value)}
            />

            <div className="space-y-2 pt-1 border-t border-[var(--border-hairline)]">
              <div className="flex items-center justify-between gap-2">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("proxyApplyContainersLabel")}
                </span>
                <Switch
                  checked={applyToContainers}
                  ariaLabel={t("proxyApplyContainersLabel")}
                  onCheckedChange={setApplyToContainers}
                />
              </div>
              <div className="flex items-center justify-between gap-2">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("proxyApplyDaemonLabel")}
                </span>
                <Switch
                  checked={applyToDockerDaemon}
                  ariaLabel={t("proxyApplyDaemonLabel")}
                  onCheckedChange={setApplyToDockerDaemon}
                />
              </div>
            </div>
          </div>
        )}

        {probes.length > 0 && (
          <div
            data-testid="proxy-probe-results"
            className="space-y-1.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5"
          >
            <div className="text-micro font-medium text-[var(--text-secondary)]">
              {t("proxyProbeTitle")}
            </div>
            {probes.map((p) => (
              <div key={p.name} className="flex items-center justify-between gap-2 text-micro">
                <div className="flex items-center gap-1.5 min-w-0">
                  {p.ok ? (
                    <CheckCircle2
                      className="w-3.5 h-3.5 shrink-0 text-[var(--status-success-fg)]"
                      strokeWidth={1.75}
                    />
                  ) : (
                    <XCircle
                      className="w-3.5 h-3.5 shrink-0 text-[var(--status-danger-fg)]"
                      strokeWidth={1.75}
                    />
                  )}
                  <span className="font-mono text-[var(--text-primary)]">{p.name}</span>
                </div>
                <Badge tone={p.ok ? "success" : "danger"} size="sm">
                  {p.detail}
                </Badge>
              </div>
            ))}
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <Button
            type="button"
            variant="secondary"
            size="sm"
            loading={busy}
            leftIcon={<Wifi strokeWidth={1.75} />}
            onClick={() => void handleTest()}
          >
            {t("proxyTestBtn")}
          </Button>
          <Button type="submit" variant="primary" size="sm" loading={busy}>
            {t("proxySaveBtn")}
          </Button>
        </div>
      </form>
    </Card>
  );
}
