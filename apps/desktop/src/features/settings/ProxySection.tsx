import { useCallback, useEffect, useState } from "react";
import { CheckCircle2, XCircle } from "lucide-react";
import {
  Banner,
  Button,
  Input,
  PasswordInput,
  SegmentedControl,
  Switch,
  Tooltip,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { describeHostError } from "./localServiceState";
import { SectionLabel, SettingsDisclosure, SettingsGroup, SettingsRow } from "./SettingsUi";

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

type ProxyMode = "off" | "manual" | "system";
type ProxyProtocol = "http" | "https" | "socks5";

const PROBE_LABEL_KEY: Record<string, AppMessageKey> = {
  "proxy-tcp": "proxyProbeProxy",
  "model-api": "proxyProbeModel",
  github: "proxyProbeGithub",
  registry: "proxyProbeRegistry",
};

export function ProxySection({ serverUrl, locale, bridge = hostBridge }: ProxySectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">("loading");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [mode, setMode] = useState<ProxyMode>("off");
  const [savedMode, setSavedMode] = useState<ProxyMode>("off");
  const [protocol, setProtocol] = useState<ProxyProtocol>("http");
  const [host, setHost] = useState("");
  const [port, setPort] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [hasPassword, setHasPassword] = useState(false);
  const [clearPassword, setClearPassword] = useState(false);
  const [noProxy, setNoProxy] = useState("");
  const [applyToContainers, setApplyToContainers] = useState(true);
  const [applyToDockerDaemon, setApplyToDockerDaemon] = useState(true);
  const [probes, setProbes] = useState<ProxyProbeItem[]>([]);
  const [busy, setBusy] = useState<"test" | "save" | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  // Informational notes (e.g. "no system proxy found") render muted rather than as success.
  const [feedbackIsNote, setFeedbackIsNote] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!bridge.localServerProxyGet) {
      setLoadState("error");
      return;
    }
    setLoadState("loading");
    setLoadError(null);
    try {
      const res = await bridge.localServerProxyGet(serverUrl);
      const j = res.json;
      if (!res.ok || !j) {
        setLoadState("error");
        setLoadError((res.stderr || res.stdout || "").trim() || null);
        return;
      }
      if (j.mode === "off" || j.mode === "manual" || j.mode === "system") {
        setMode(j.mode);
        setSavedMode(j.mode);
      }
      if (j.protocol === "http" || j.protocol === "https" || j.protocol === "socks5") {
        setProtocol(j.protocol);
      }
      setHost(typeof j.host === "string" ? j.host : "");
      setPort(typeof j.port === "number" && j.port > 0 ? String(j.port) : "");
      setUsername(typeof j.username === "string" ? j.username : "");
      setHasPassword(Boolean(j.hasPassword));
      setNoProxy(typeof j.noProxy === "string" ? j.noProxy : "");
      if (typeof j.applyToContainers === "boolean") setApplyToContainers(j.applyToContainers);
      if (typeof j.applyToDockerDaemon === "boolean") setApplyToDockerDaemon(j.applyToDockerDaemon);
      setLoadState("ready");
    } catch (err) {
      setLoadState("error");
      setLoadError(describeHostError(err).message || null);
    }
  }, [bridge, serverUrl]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleDetectSystem = async () => {
    if (!bridge.detectSystemProxy) return;
    setError(null);
    setFeedback(null);
    setFeedbackIsNote(false);
    try {
      const detected = await bridge.detectSystemProxy();
      setMode(detected.enabled ? "system" : "off");
      if (!detected.enabled) {
        setFeedback(t("proxySystemNone"));
        setFeedbackIsNote(true);
      }
      setProtocol(
        detected.protocol === "socks5" || detected.protocol === "https"
          ? detected.protocol
          : "http",
      );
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
    // Omit `password` when blank so the CLI keeps the stored password unless `clearPassword` is set.
    password: password ? password : undefined,
    clearPassword,
    noProxy: noProxy.trim() || undefined,
    applyToContainers,
    applyToDockerDaemon,
  });

  const handleTest = async () => {
    if (!bridge.localServerProxyTest) return;
    setBusy("test");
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
        setFeedbackIsNote(false);
        setFeedback(t("proxyTestOk"));
      } else if (rawProbes.length === 0) {
        setError((res.stderr || res.stdout || "").trim() || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(null);
    }
  };

  const handleSave = async () => {
    if (!bridge.localServerProxySet) return;
    setBusy("save");
    setError(null);
    setFeedback(null);
    try {
      const res = await bridge.localServerProxySet(serverUrl, buildReq());
      setPassword("");
      setClearPassword(false);
      if (res.ok) {
        if (typeof res.json?.hasPassword === "boolean") setHasPassword(res.json.hasPassword);
        setSavedMode(mode);
        setFeedbackIsNote(false);
        setFeedback(t("proxySaved"));
      } else {
        setError((res.stderr || res.stdout || "").trim() || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(null);
    }
  };

  if (loadState === "error") {
    return (
      <section data-testid="proxy-section">
        <SectionLabel>{t("proxyTitle")}</SectionLabel>
        <SettingsGroup>
          <SettingsRow
            title={t("proxyModeLabel")}
            description={t("proxyLoadError")}
            tip={loadError ?? undefined}
            control={
              <Button variant="secondary" size="xs" onClick={() => void load()}>
                {t("resourcesRetryBtn")}
              </Button>
            }
          />
        </SettingsGroup>
      </section>
    );
  }

  const disabled = loadState !== "ready";

  return (
    <section data-testid="proxy-section">
      <SectionLabel>{t("proxyTitle")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          title={t("proxyModeLabel")}
          tip={t("proxyModeTip")}
          control={
            <SegmentedControl<ProxyMode>
              ariaLabel={t("proxyModeLabel")}
              size="xs"
              value={mode}
              onChange={(next) => {
                setMode(next);
                setFeedback(null);
                if (next === "system") void handleDetectSystem();
              }}
              options={[
                { value: "off", label: t("proxyModeOff"), disabled },
                { value: "manual", label: t("proxyModeManual"), disabled },
                { value: "system", label: t("proxyModeSystem"), disabled },
              ]}
            />
          }
        />

        {mode !== "off" ? (
          <div className="space-y-3 border-t border-[var(--border-hairline)] py-3">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[12.5px] text-[var(--text-secondary)]">
                {t("proxyProtocolLabel")}
              </span>
              <SegmentedControl<ProxyProtocol>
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
            <div className="grid grid-cols-3 gap-2.5">
              <div className="col-span-2">
                <Input
                  compact
                  label={t("proxyHostLabel")}
                  hint={t("proxyHostTip")}
                  placeholder="127.0.0.1"
                  value={host}
                  onChange={(e) => setHost(e.target.value)}
                />
              </div>
              <Input
                compact
                label={t("proxyPortLabel")}
                type="number"
                placeholder="7890"
                value={port}
                onChange={(e) => setPort(e.target.value)}
              />
            </div>
            <div className="grid grid-cols-2 gap-2.5">
              <Input
                compact
                label={t("proxyUsernameLabel")}
                value={username}
                onChange={(e) => setUsername(e.target.value)}
              />
              <PasswordInput
                compact
                label={t("proxyPasswordLabel")}
                hint={hasPassword ? t("proxyHasPasswordHint") : undefined}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </div>
          </div>
        ) : null}

        {mode !== "off" ? (
          <SettingsDisclosure title={t("proxyAdvancedTitle")} testId="proxy-advanced">
            <div className="space-y-1 pl-[22px]">
              <Input
                compact
                label={t("proxyNoProxyLabel")}
                value={noProxy}
                onChange={(e) => setNoProxy(e.target.value)}
              />
              {[
                [t("proxyApplyContainersLabel"), applyToContainers, setApplyToContainers] as const,
                [t("proxyApplyDaemonLabel"), applyToDockerDaemon, setApplyToDockerDaemon] as const,
                ...(hasPassword
                  ? ([[t("proxyClearPasswordLabel"), clearPassword, setClearPassword]] as const)
                  : []),
              ].map(([label, checked, set]) => (
                <div key={label} className="flex min-h-[36px] items-center justify-between gap-2">
                  <span className="text-[12.5px] text-[var(--text-primary)]">{label}</span>
                  <Switch checked={checked} ariaLabel={label} onCheckedChange={set} />
                </div>
              ))}
            </div>
          </SettingsDisclosure>
        ) : null}

        {probes.length > 0 ? (
          <div
            data-testid="proxy-probe-results"
            className="flex flex-wrap items-center gap-x-4 gap-y-1.5 border-t border-[var(--border-hairline)] py-3"
          >
            <span className="text-[12px] text-[var(--text-tertiary)]">{t("proxyProbeTitle")}</span>
            {probes.map((p) => {
              const labelKey = PROBE_LABEL_KEY[p.name];
              return (
                <Tooltip key={p.name} content={p.detail} delayDuration={200}>
                  <span
                    tabIndex={0}
                    data-probe={p.name}
                    className="inline-flex items-center gap-1 rounded-[6px] text-[12px] text-[var(--text-primary)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
                  >
                    {p.ok ? (
                      <CheckCircle2
                        className="size-3.5 text-[var(--status-success-fg)]"
                        strokeWidth={1.75}
                      />
                    ) : (
                      <XCircle
                        className="size-3.5 text-[var(--status-danger-fg)]"
                        strokeWidth={1.75}
                      />
                    )}
                    {labelKey ? t(labelKey) : p.name}
                  </span>
                </Tooltip>
              );
            })}
          </div>
        ) : null}

        {mode !== "off" || mode !== savedMode || feedback ? (
          <div className="flex flex-wrap items-center justify-end gap-1.5 border-t border-[var(--border-hairline)] py-2.5">
            {feedback ? (
              <span
                role="status"
                className={`mr-auto text-[12px] ${
                  feedbackIsNote ? "text-[var(--text-secondary)]" : "text-[var(--status-success-fg)]"
                }`}
              >
                {feedback}
              </span>
            ) : null}
            {mode !== "off" ? (
              <Button
                variant="ghost"
                size="xs"
                disabled={disabled}
                onClick={() => void handleDetectSystem()}
              >
                {t("proxyDetectSystemBtn")}
              </Button>
            ) : null}
            {mode !== "off" ? (
              <Button
                variant="secondary"
                size="xs"
                loading={busy === "test"}
                disabled={disabled || busy !== null}
                onClick={() => void handleTest()}
              >
                {t("proxyTestBtn")}
              </Button>
            ) : null}
            <Button
              variant="primary"
              size="xs"
              loading={busy === "save"}
              disabled={disabled || busy !== null}
              onClick={() => void handleSave()}
            >
              {t("proxySaveBtn")}
            </Button>
          </div>
        ) : null}
        {error ? (
          <div className="pb-3">
            <Banner tone="danger">{error}</Banner>
          </div>
        ) : null}
      </SettingsGroup>
    </section>
  );
}
