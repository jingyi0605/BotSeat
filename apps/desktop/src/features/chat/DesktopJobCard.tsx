import {
  createContext, useContext, useEffect, useRef, useState, type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { ChevronDown, Monitor } from "lucide-react";
import {
  Badge, Button, Card, CardHeader, CardFooter, DropdownMenu, DropdownMenuTrigger,
  DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem,
} from "../../components/ui";
import { isTauriDesktop } from "../../lib/glass";
import type { HostBridge } from "../../lib/host-bridge";
import type { DesktopDevice, DesktopJob, WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { translate, translateVars } from "../../i18n";

function supported() {
  return isTauriDesktop() && /Mac|Win/i.test(navigator.platform);
}

function isJob(value: unknown): value is DesktopJob {
  const j = value as Partial<DesktopJob> | null;
  return !!j && (j.engine === "python" || j.engine === "libreoffice") &&
    typeof j.script === "string" && typeof j.fileName === "string" &&
    typeof j.state === "string" && Array.isArray(j.inputs) &&
    j.inputs.every((f) => typeof f?.fileName === "string" && /^[a-f0-9]{64}$/.test(f?.sha256));
}

function encode(bytes: Uint8Array) {
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += 24576) {
    chunks.push(btoa(String.fromCharCode(...bytes.subarray(i, i + 24576))));
  }
  return chunks.join("");
}

type Outcome = { state: DesktopJob["state"]; error?: string; deviceName?: string };
interface Control {
  after?: number;
  ready: boolean;
  setEnabled?: (enabled: boolean) => Promise<void>;
  outcomes: Record<string, Outcome>;
}
export const LocalControl = createContext<Control>({ ready: true, outcomes: {} });

async function execute(
  api: WorkspaceApi, id: string, automatic?: { scope: string; after?: number; active: () => boolean; runnerKey?: string },
): Promise<Outcome> {
  if (!api.desktopJob) return { state: "failed" };
  let receipt: string | undefined;
  try {
    const claim = automatic?.runnerKey
      ? await api.desktopJob(id, "assigned", { runnerKey: automatic.runnerKey })
      : await api.desktopJob(id, automatic ? "auto" : "claim");
    receipt = claim.receipt;
    const job = claim.job;
    if (!receipt || !isJob(job) || !!job.webApproval !== !!automatic?.runnerKey ||
        (automatic && !job.webApproval && (automatic.after == null || !(Number(claim.sequence) > automatic.after)))) {
      throw new Error("Invalid desktop job");
    }
    const inputs = await Promise.all(job.inputs.map(async (file) => ({
      ...file, data: encode(await api.downloadAsset(file.sha256)),
    })));
    await api.desktopJob(id, "start", receipt);
    if (automatic && !automatic.active()) throw new Error("Local computer control is disabled");
    const bytes = await invoke<ArrayBuffer>("run_document_job", {
      job: { ...job, inputs },
      automaticScope: automatic && !automatic.runnerKey ? automatic.scope : null,
    });
    await api.desktopJob(id, "complete", receipt, bytes);
    return { state: "completed" };
  } catch (err) {
    if (!receipt && (err as { status?: number })?.status === 409) {
      return { state: "running" };
    }
    if (receipt) await api.desktopJob(id, "fail", receipt).catch(() => {});
    return { state: "failed", error: (err as Error)?.message || String(err) };
  }
}

interface ProviderProps {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  scope?: string;
  channelEvents: unknown;
  children: ReactNode;
}

// Keep the runner at workspace level so online desktops always advertise to Web
// and also receive jobs from inactive chats when auto-execution is enabled.
export function DocumentJobProvider({ api, bridge, scope, channelEvents, children }: ProviderProps) {
  const available = !!scope && supported() && !!api?.pendingDesktopJobs;
  const [ready, setReady] = useState(!available);
  const [after, setAfter] = useState<number>();
  const afterRef = useRef<number | undefined>(after);
  afterRef.current = after;
  const [outcomes, setOutcomes] = useState<Record<string, Outcome>>({});
  const wake = useRef<() => void>(() => {});

  useEffect(() => {
    if (!available || !scope) return;
    let stopped = false;
    void bridge.readPrefs().then((prefs) => {
      if (!stopped) setAfter(prefs.localComputerControl?.[scope]);
    }).catch(() => {}).finally(() => { if (!stopped) setReady(true); });
    return () => { stopped = true; };
  }, [available, bridge, scope]);

  async function setEnabled(value: boolean) {
    if (!scope || !api?.pendingDesktopJobs) return;
    const scopes = { ...(await bridge.readPrefs()).localComputerControl };
    if (value) {
      const { cursor } = await api.pendingDesktopJobs();
      if (cursor == null || !Number.isSafeInteger(cursor)) throw new Error("Invalid job cursor");
      scopes[scope] = cursor;
    } else {
      delete scopes[scope];
    }
    await bridge.writePrefs({ localComputerControl: scopes });
    afterRef.current = scopes[scope];
    setAfter(scopes[scope]);
  }

  useEffect(() => {
    if (!available || !ready || !scope || !api?.pendingDesktopJobs) return;
    const key = crypto.randomUUID();
    let name: string | undefined;
    let stopped = false;
    let busy = false;
    let again = false;
    const active = () => !stopped;
    const update = (id: string, value: Outcome) => {
      setOutcomes((prev) => ({ ...prev, [id]: value }));
    };
    const drain = async () => {
      if (busy) { again = true; return; }
      busy = true;
      try {
        do {
          again = false;
          const currentAfter = afterRef.current;
          let result: { ids: string[]; assigned?: string[] };
          if (api.desktopRunner) {
            name ??= await invoke<string>("document_device_name");
            if (!active()) return;
            try {
              result = await api.desktopRunner({
                key,
                name,
                ...(currentAfter != null ? { after: currentAfter } : {}),
              });
            } catch (error) {
              // Servers predating Web approval only support local discovery.
              if ((error as { status?: number }).status !== 404) throw error;
              result = currentAfter != null ? await api.pendingDesktopJobs!(currentAfter) : { ids: [] };
            }
          } else if (currentAfter != null) {
            result = await api.pendingDesktopJobs!(currentAfter);
          } else {
            result = { ids: [] };
          }
          for (const id of result.assigned ?? []) {
            if (!active()) return;
            update(id, { state: "running" });
            const outcome = await execute(api, id, { scope, active, runnerKey: key });
            update(id, outcome);
          }
          if (currentAfter != null) {
            for (const id of result.ids) {
              if (!active() || afterRef.current !== currentAfter) return;
              update(id, { state: "running" });
              const outcome = await execute(api, id, {
                scope,
                after: currentAfter,
                active: () => !stopped && afterRef.current === currentAfter,
              });
              update(id, outcome);
            }
          }
        } while (again && active());
      } catch (err) {
        // Offline clients retry discovery on reconnect without replaying claimed jobs.
        console.warn("[desktop-job] runner heartbeat failed:", err);
      } finally {
        busy = false;
      }
    };
    const trigger = () => { void drain(); };
    wake.current = trigger;
    const timer = setInterval(trigger, 5000);
    const onVisibility = () => {
      if (document.visibilityState === "visible") trigger();
    };
    window.addEventListener("online", trigger);
    window.addEventListener("focus", trigger);
    document.addEventListener("visibilitychange", onVisibility);
    let unlistenNativeTick: (() => void) | undefined;
    void import("@tauri-apps/api/event")
      .then(({ listen }) => listen("desktop-job-tick", trigger))
      .then((unlisten) => {
        if (stopped) unlisten();
        else unlistenNativeTick = unlisten;
      })
      .catch(() => {});
    return () => {
      stopped = true;
      wake.current = () => {};
      clearInterval(timer);
      window.removeEventListener("online", trigger);
      window.removeEventListener("focus", trigger);
      document.removeEventListener("visibilitychange", onVisibility);
      unlistenNativeTick?.();
      void api.desktopRunner?.({ key }).catch(() => {});
    };
  }, [available, ready, api, scope]);

  useEffect(() => { wake.current(); }, [channelEvents, available, ready, api, scope, after]);
  return (
    <LocalControl.Provider value={{ ready, after, outcomes, setEnabled: available ? setEnabled : undefined }}>
      {children}
    </LocalControl.Provider>
  );
}

interface Props {
  request: unknown;
  messageId: string;
  sequence?: number;
  api: WorkspaceApi;
  locale: Locale;
  refresh: () => void;
}

export function DesktopJobCard({ request, messageId, sequence, api, locale, refresh }: Props) {
  const control = useContext(LocalControl);
  const web = isJob(request) && !!request.webApproval;
  const [decision, setDecision] = useState<{ expiresAt?: number; outcome: Outcome }>();
  const expiresAt = isJob(request) ? request.expiresAt : undefined;
  const result = decision?.expiresAt === expiresAt ? decision?.outcome : undefined;
  const outcome = result ?? (web ? undefined : control.outcomes[messageId]);
  const automatic = !web && control.after != null && Number(sequence) > control.after;
  const refreshRef = useRef(refresh);
  useEffect(() => { refreshRef.current = refresh; }, [refresh]);
  const awaitingClaim = isJob(request) && (web
    ? ["approved", "running"].includes(request.state) || result?.state === "approved"
    : request.state === "pending" && (outcome ? outcome.state === "running" : automatic));
  useEffect(() => {
    if (!awaitingClaim) return;
    // Another desktop may have claimed this job without producing a new message.
    const timer = setInterval(() => refreshRef.current(), web ? 5000 : 30000);
    return () => clearInterval(timer);
  }, [awaitingClaim, web]);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (expiresAt == null) return;
    const timer = setTimeout(() => {
      setNow(Date.now());
      refreshRef.current();
    }, Math.max(0, expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [expiresAt]);
  if (!isJob(request)) return null;
  const expired = (request.state === "running" || request.state === "approved") && expiresAt != null && expiresAt <= now;
  const state = expired ? result?.state ?? "pending"
    : request.state === "pending" ? outcome?.state ?? (automatic || (!web && !control.ready) ? "running" : "pending")
    : request.state === "running" ? outcome?.state ?? "running" : request.state;
  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  const status = {
    pending: web ? t("documentWebWaiting") : supported() ? t("documentWaiting") : t("documentDesktopOnly"),
    approved: translateVars(locale, "documentApproved", { device: outcome?.deviceName ?? request.deviceName ?? "" }),
    running: t("documentRunning"), completed: t("documentCompleted"),
    declined: t("documentDeclined"), failed: t("documentFailed"),
  };

  async function decide(allow: boolean) {
    if (!api.desktopJob || result?.state === "running") return;
    const setResult = (outcome: Outcome) => setDecision({ expiresAt, outcome });
    setResult({ state: "running" });
    try {
      if (allow) setResult(await execute(api, messageId));
      else {
        await api.desktopJob(messageId, "decline");
        setResult({ state: "declined" });
      }
    } catch (err) {
      setResult({ state: "failed", error: (err as Error)?.message || String(err) });
    } finally {
      refresh();
    }
  }

  if (web && state === "pending") {
    if (isTauriDesktop()) {
      return <Badge tone="neutral" dot>{request.fileName} · <span>{status.pending}</span></Badge>;
    }
    return (
      <WebApproval
        api={api}
        messageId={messageId}
        locale={locale}
        request={request}
        expired={expired}
        refresh={refreshRef}
        onDecision={(outcome) => setDecision({ expiresAt, outcome })}
      />
    );
  }
  const tone = state === "completed" ? "success" : state === "failed" ? "danger" : state === "pending" ? "warning" : "info";
  return (
    <Card accentStripe={tone}>
      <CardHeader icon={<Monitor />} iconTone={tone} title={request.fileName}
        description={<span role="status">{expired && !web && state === "pending" ? t("documentExpired") : status[state]}</span>} />
      {state === "pending" && supported() && (
        <CardFooter>
          <Button size="sm" variant="ghost" disabled={!api.desktopJob} onClick={() => void decide(false)}>{t("documentDecline")}</Button>
          <Button size="sm" disabled={!api.desktopJob} onClick={() => void decide(true)}>{t("documentRun")}</Button>
        </CardFooter>
      )}
      {state === "failed" && outcome?.error && <p role="alert">{outcome.error}</p>}
    </Card>
  );
}

function WebApproval({ api, messageId, locale, request, expired, refresh, onDecision }: {
  api: WorkspaceApi;
  messageId: string;
  locale: Locale;
  request: DesktopJob;
  expired: boolean;
  refresh: { current: () => void };
  onDecision: (outcome: Outcome) => void;
}) {
  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  const [devices, setDevices] = useState<DesktopDevice[]>();
  const [selectedId, select] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const selected = devices?.find((d) => d.id === selectedId);
  useEffect(() => {
    if (!api.desktopJob) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      try {
        const result = await api.desktopJob!(messageId, "devices");
        if (stopped) return;
        if (result.state && (result.state !== request.state || (result.expiresAt ?? undefined) !== request.expiresAt)) {
          refresh.current();
        }
        const online = result.devices ?? [];
        setDevices(online);
        // Never silently substitute a different device if the selected one disappears.
        select((id) => id ?? online[0]?.id);
        setFailed(false);
      } catch {
        if (!stopped) { setDevices([]); setFailed(true); }
      }
      if (!stopped) timer = setTimeout(load, 5000);
    };
    void load();
    return () => { stopped = true; clearTimeout(timer); };
  }, [api, messageId, refresh, request.state, request.expiresAt]);

  async function decide(allow: boolean) {
    if (!api.desktopJob || busy || (allow && !selected)) return;
    setBusy(true);
    try {
      if (allow && selected) await api.desktopJob(messageId, "approve", { deviceId: selected.id });
      else await api.desktopJob(messageId, "decline");
      onDecision(allow ? { state: "approved", deviceName: selected?.name } : { state: "declined" });
    } catch {
      setFailed(true);
      setBusy(false);
    } finally {
      refresh.current();
    }
  }

  const prompt = selected ? translateVars(locale, "documentWebConfirm", { device: selected.name })
    : !devices ? t("documentSearching") : !devices.length ? t("documentNotOnline") : t("documentSelectDevice");
  return (
    <Card accentStripe="warning">
      <CardHeader icon={<Monitor />} iconTone="warning" title={prompt} description={request.fileName} />
      {expired && <p role="status">{t("documentWebExpired")}</p>}
      {failed && <p role="alert">{t("documentUnavailable")}</p>}
      <CardFooter>
        {!!devices?.length && (devices.length > 1 || !selected) && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button size="sm" variant="secondary" disabled={busy}>{t("documentSelectDevice")}<ChevronDown /></Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent>
              <DropdownMenuRadioGroup value={selectedId} onValueChange={select}>
                {devices.map((d) => <DropdownMenuRadioItem key={d.id} value={d.id}>{d.name}</DropdownMenuRadioItem>)}
              </DropdownMenuRadioGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        )}
        <Button size="sm" variant="ghost" disabled={busy || !api.desktopJob} onClick={() => void decide(false)}>{t("documentDecline")}</Button>
        <Button size="sm" variant="primary" disabled={busy || !selected} onClick={() => void decide(true)}>{t("documentRun")}</Button>
      </CardFooter>
    </Card>
  );
}
