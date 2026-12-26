import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Copy, ExternalLink } from "lucide-react";
import { Button, PasswordInput } from "../../components/ui";
import { isTauriDesktop } from "../../lib/glass";
import { hostBridge } from "../../lib/host-bridge";
import { ProviderLink } from "./ProviderLink";
import type { WorkspaceApi } from "../../lib/api-client";
import type { InferenceProviderView, ProviderAuthSession } from "../../lib/types";
import { KeyInput, OfferLimits } from "./ProviderFields";
import { keyLinks, setupError, sourceFor, type ModelSource, type Offer, type Translate } from "./providers";

interface Props {
  api: WorkspaceApi;
  t: Translate;
  provider: InferenceProviderView;
  offer?: Offer;
  onBack: () => void;
  onReady: (source: ModelSource) => void;
}

function pending(session: ProviderAuthSession) {
  return session.status === "waiting" || session.status === "running";
}

export function ProviderAuth({ api, t, provider, offer, onBack, onReady }: Props) {
  const [reuse, setReuse] = useState(provider.connected);
  const [session, setSession] = useState<ProviderAuthSession>();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [copied, setCopied] = useState(false);
  const template = provider.presetId ?? provider.id;
  const creating = provider.configured === false;
  const start = (method: ProviderAuthSession["method"]) =>
    creating ? api.startProviderAuth(template, method, true) : api.startProviderAuth(provider.id, method);
  const oauth = provider.authKind === "oauth";
  const current = useRef<ProviderAuthSession | undefined>(undefined);
  const submitting = useRef(false);
  const alive = useRef(false);

  function cancel() {
    const active = current.current;
    current.current = undefined;
    if (active && pending(active)) void api.cancelProviderAuth(active.sessionId).catch(() => {});
  }

  async function loadModels(id = provider.id) {
    const view = await api.getInferenceSettings(id);
    const saved = view.providers.find((p) => p.id === id) ?? { ...provider, id };
    if (alive.current) onReady(sourceFor(view, saved, offer?.model));
  }

  async function receive(next: ProviderAuthSession) {
    current.current = next;
    if (!alive.current) return cancel();
    setSession(next);
    if (next.status === "connected") {
      setBusy(true);
      await loadModels(creating ? next.providerId : provider.id);
    } else if (!pending(next)) {
      setError(next.error || t("aiAuthFailed"));
    }
  }

  function fail(err: unknown) {
    cancel();
    setBusy(false);
    setError(setupError(err, t));
  }

  useEffect(() => {
    alive.current = true;
    // Defer creation until the mount survives StrictMode's initial cleanup.
    const timer = window.setTimeout(() => {
      if (!reuse && oauth) void start("oauth").then(receive).catch(fail);
    }, 0);
    return () => {
      alive.current = false;
      window.clearTimeout(timer);
      cancel();
    };
  }, [api, provider.id, oauth, reuse, attempt]);

  useEffect(() => {
    if (!oauth || !session || !pending(session) || busy || error) return;
    let stale = false;
    const timer = window.setTimeout(async () => {
      try {
        const next = await api.getProviderAuth(session.sessionId);
        if (!stale) await receive(next);
      } catch (err) {
        if (!stale) fail(err);
      }
    }, 1500);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [api, oauth, session, busy, error]);

  function restart() {
    setReuse(false);
    setSession(undefined);
    setValue("");
    setError("");
    setCopied(false);
    setAttempt(attempt + 1);
  }

  async function submit(response = value.trim()) {
    if (busy || submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setError("");
    try {
      if (reuse) return await loadModels();
      const active = oauth ? session : await start("api_key");
      if (!active) return;
      current.current = active;
      if (!alive.current) return cancel();
      const next = creating
        ? await api.respondProviderAuth(active.sessionId, response, provider.displayName)
        : await api.respondProviderAuth(active.sessionId, response);
      setValue("");
      await receive(next);
    } catch (err) {
      fail(err);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  }

  const url = session?.authorizationUrl;
  const sessionId = session?.sessionId;
  const capturing = !error && !busy && session?.status === "waiting";
  useEffect(() => {
    if (!isTauriDesktop() || !capturing || !sessionId || !url || !hostBridge.pluginOAuthStart) return;
    let auth: URL;
    try {
      auth = new URL(url);
    } catch {
      return;
    }
    const state = auth.searchParams.get("state");
    const redirect = auth.searchParams.get("redirect_uri");
    if (!state || !redirect || !/^http:\/\/(localhost|127\.0\.0\.1):/.test(redirect)) return;
    let disposed = false;
    let flowId: string | undefined;
    const stop = () => {
      if (flowId) void hostBridge.pluginOAuthCancel?.(flowId).catch(() => {});
    };
    const unsubscribe = hostBridge.subscribePluginOAuthResult?.((event) => {
      if (disposed || !flowId || event.flowId !== flowId || event.connectionId !== sessionId) return;
      if (event.ok && event.code && event.state === state) {
        void submit(new URLSearchParams({ code: event.code, state }).toString());
      } else if (event.status === "denied") fail(new Error(t("aiAuthFailed")));
    });
    void hostBridge
      .pluginOAuthStart("inference:" + provider.id, sessionId, false, state)
      .then((flow) => {
        flowId = flow.flowId;
        if (disposed) stop();
      })
      .catch(() => {
        /* Keep the manual callback field available if the port is in use. */
      });
    return () => {
      disposed = true;
      unsubscribe?.();
      stop();
    };
  }, [capturing, provider.id, sessionId, url]);

  return (
    <form
      className="flex flex-1 flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <h1 className="bs-entry-title">{provider.displayName}</h1>
      {offer && <OfferLimits offer={offer} t={t} />}
      {reuse ? (
        <>
          <p className="bs-ai-note">{t("aiConnected")}</p>
          {!provider.isCustom && (
            <Button className="self-start" disabled={busy} onClick={restart}>
              {t("aiReconnect")}
            </Button>
          )}
        </>
      ) : oauth ? (
        <>
          <p className="bs-ai-note">{t("aiAuthorize")}</p>
          {url && (
            <div className="flex gap-3 items-center flex-wrap">
              <ProviderLink href={url}>
                {t("aiOpen")} <ExternalLink size={14} />
              </ProviderLink>
              <Button
                size="sm"
                variant="glass"
                leftIcon={<Copy />}
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(url);
                    setCopied(true);
                  } catch {
                    window.prompt(t("copy"), url);
                  }
                }}
              >
                {t(copied ? "copied" : "copy")}
              </Button>
            </div>
          )}
          {session?.deviceCode && <code>{session.deviceCode}</code>}
          {session?.notices.map((item) =>
            item.url ? (
              <ProviderLink key={item.title} href={item.url}>
                {item.title}
              </ProviderLink>
            ) : (
              <p className="bs-ai-note" key={item.title}>
                {item.title}
              </p>
            ),
          )}
          {session?.prompt && !error ? (
            <PasswordInput
              autoComplete="off"
              disabled={busy}
              value={value}
              label={session.prompt.kind === "manual_code" ? t("aiCallback") : session.prompt.message}
              onChange={(e) => setValue(e.target.value)}
            />
          ) : (
            !error && (
              <p role="status" className="bs-ai-note">
                {t("aiWait")}
              </p>
            )
          )}
        </>
      ) : (
        <>
          {template === "opencode" && <p className="bs-ai-note">{t("aiZenKey")}</p>}
          <fieldset disabled={busy}>
            <KeyInput t={t} url={keyLinks[template]} value={value} onChange={setValue} />
          </fieldset>
        </>
      )}
      {error && (
        <div className="bs-onb-status" data-tone="danger" role="alert">
          {error}
        </div>
      )}
      <div className="bs-onb-footer">
        <Button variant="ghost" leftIcon={<ArrowLeft />} onClick={onBack}>
          {t("back")}
        </Button>
        {error && oauth && !reuse ? (
          <Button onClick={restart}>{t("retry")}</Button>
        ) : (
          <Button
            type="submit"
            variant="primary"
            disabled={!reuse && (!value.trim() || (oauth && session?.status !== "waiting"))}
            loading={busy}
          >
            {t(reuse ? "onbUseCurrent" : "onbConnectBtn")}
          </Button>
        )}
      </div>
    </form>
  );
}
