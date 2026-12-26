import { useEffect, useRef, useState, type FormEvent } from "react";
import { ProviderAuth } from "./ProviderAuth";
import { KeyInput, OfferLimits } from "./ProviderFields";
import { Button, Input, Modal, Select } from "../../components/ui";
import { ProviderLink } from "./ProviderLink";
import type { WorkspaceApi } from "../../lib/api-client";
import type { InferenceProviderPreset, InferenceProviderView, LocalInferenceEndpoint } from "../../lib/types";
import { ProviderIcon } from "./ProviderIcon";
import {
  groups,
  keyLinks,
  presetName,
  protocols,
  setupError,
  type ModelSource,
  type Offer,
  type Translate,
} from "./providers";

interface Props {
  api: WorkspaceApi;
  t: Translate;
  presets: InferenceProviderPreset[];
  providers: InferenceProviderView[];
  draft?: ModelSource["draft"];
  fixed?: { preset: InferenceProviderPreset; offer: Offer };
  onClose: () => void;
  onReady: (source: ModelSource) => void;
}

function formats(preset?: InferenceProviderPreset) {
  // BotSeat's noAuth wire format only supports the two OpenAI protocols.
  return protocols.filter(
    (p) =>
      !preset ||
      (preset.endpoints[p.key] && !(preset.keyPolicy === "no_key" && p.key === "anthropicMessages")),
  );
}

export function ProviderForm({ api, t, presets, providers, fixed, draft, onClose, onReady }: Props) {
  const builtins = providers.filter((p) => !p.isCustom && (!p.presetId || p.id === p.presetId));
  const [templateId, setTemplateId] = useState(fixed?.preset.id ?? draft?.presetId ?? "");
  const builtin = builtins.find((p) => p.id === templateId);
  const preset = presets.find((p) => p.id === templateId);
  const icon = builtin?.icon ?? preset?.icon;
  const oauth = builtin?.authKind === "oauth";
  const zen = templateId === "opencode";
  const [accepted, setAccepted] = useState(false);
  const [authorizing, setAuthorizing] = useState(false);
  const [protocol, setProtocol] = useState(
    protocols.find((p) => p.format === (draft?.apiFormat ?? builtin?.apiFormat)) ?? formats(preset)[0],
  );
  const [name, setName] = useState(draft?.name ?? (preset ? presetName(preset, t) : ""));
  const [local, setLocal] = useState<LocalInferenceEndpoint[]>([]);
  const [checking, setChecking] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [modelId, setModelId] = useState("");
  const edited = useRef(false);
  const detect = !fixed && !draft && !!api.detectLocalProviders && presets.some((p) => p.group === "local");
  const [manualUrl, setManualUrl] = useState(draft?.baseUrl);
  const byPreset = new Map(local.flatMap((entry) => entry.presetIds.map((id) => [id, entry] as const)));
  const detected = byPreset.get(templateId);
  const defaultUrl = protocol.key === "openaiCompletions" ? detected?.baseUrl : undefined;
  const url = manualUrl ?? defaultUrl ?? builtin?.baseUrl ?? preset?.endpoints[protocol.key] ?? "";
  const matches = defaultUrl && url.trim() === defaultUrl ? detected : undefined;
  const selectedModel = matches?.modelIds.includes(modelId) ? modelId : matches?.modelIds[0];
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const keyless = preset?.keyPolicy === "no_key";
  const optional = preset?.keyPolicy === "optional" && protocol.key !== "anthropicMessages";
  const valid = !!(
    name.trim() &&
    (!zen || accepted) &&
    (oauth || (url.trim() && (keyless || optional || key.trim())))
  );

  useEffect(() => {
    if (!detect || !api.detectLocalProviders) return;
    const controller = new AbortController();
    setChecking(true);
    void api
      .detectLocalProviders(controller.signal)
      .then((entries) => {
        if (controller.signal.aborted) return;
        setLocal(entries);
        // Never infer the runtime from a shared port or replace an in-progress edit.
        const only = entries.length === 1 && entries[0].presetIds.length === 1 ? entries[0] : undefined;
        if (only && !edited.current && presets.some((p) => p.id === only.presetIds[0])) {
          selectPreset(only.presetIds[0]);
        }
      })
      .catch(() => {
        if (!controller.signal.aborted) setLocal([]);
      })
      .finally(() => {
        if (!controller.signal.aborted) setChecking(false);
      });
    return () => controller.abort();
  }, [api, detect, attempt]);

  function modelCount(entry: LocalInferenceEndpoint) {
    return t("aiLocalCount").replace("{count}", String(entry.modelIds.length));
  }

  function localStatus() {
    if (checking) return t("aiLocalChecking");
    if (matches) return matches.presetIds.length > 1 ? t("aiLocalShared") : modelCount(matches);
    if (!templateId && local.length) return t("aiLocalFound").replace("{count}", String(local.length));
    return t("aiLocalUnavailable");
  }

  function templateOption(p: InferenceProviderPreset, group: string) {
    const entry = byPreset.get(p.id);
    return {
      value: p.id,
      label: presetName(p, t),
      icon: <ProviderIcon icon={p.icon} />,
      group,
      keywords: p.id,
      description: entry ? `:${new URL(entry.baseUrl).port} · ${modelCount(entry)}` : undefined,
    };
  }

  function selectPreset(id: string) {
    const next = presets.find((p) => p.id === id);
    const service = builtins.find((p) => p.id === id);
    const first = protocols.find((p) => p.format === service?.apiFormat) ?? formats(next)[0];
    setTemplateId(id);
    const label = service?.displayName ?? (next ? presetName(next, t) : "");
    const names = new Set(providers.filter((p) => p.configured ?? p.connected).map((p) => p.displayName));
    let candidate = label;
    for (let n = 2; label && names.has(candidate); n++) {
      candidate = `${label} ${n}`;
    }
    setName(candidate);
    setProtocol(first);
    setManualUrl(undefined);
    setModelId("");
    setKey("");
    setAccepted(false);
    setError("");
  }

  if (authorizing && builtin) {
    return (
      <Modal open title={t("aiSubscription")} onOpenChange={onClose} closeLabel={t("cancel")}>
        <ProviderAuth
          api={api}
          t={t}
          provider={{ ...builtin, displayName: name.trim(), connected: false, configured: false }}
          onBack={() => setAuthorizing(false)}
          onReady={onReady}
        />
      </Modal>
    );
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!valid || busy) return;
    edited.current = true;
    if (oauth) return setAuthorizing(true);
    setBusy(true);
    setError("");
    try {
      const settings = {
        presetId: templateId || undefined,
        providerId: draft?.providerId,
        name: name.trim(),
        apiFormat: protocol.format,
        baseUrl: url.trim(),
      };
      const result = await api.connectInferenceProvider({
        ...settings,
        ...(key.trim() ? { apiKey: key.trim() } : { noAuth: true }),
      });
      onReady({
        ...result,
        draft: { ...settings, providerId: result.id },
        recommended: selectedModel ? [selectedModel] : builtin?.recommendedModels,
        icon: icon ?? "generic-openai-chat",
        pinned: fixed?.offer.model,
        autoTest: !!fixed,
      });
    } catch (err) {
      setError(setupError(err, t));
      setBusy(false);
    }
  }

  return (
    <Modal
      className="bs-ai-dialog"
      open
      onOpenChange={() => {
        if (!busy) onClose();
      }}
      closeLabel={t("cancel")}
      title={fixed ? name : t(draft?.providerId ? "aiReconnect" : "settingsModelAddBtn")}
      icon={icon && <ProviderIcon icon={icon} />}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={onClose}>
            {t("cancel")}
          </Button>
          <Button variant="primary" type="submit" form="ai-provider-form" disabled={!valid} loading={busy}>
            {t(oauth ? "onbContinue" : "onbConnectBtn")}
          </Button>
        </>
      }
    >
      <form
        id="ai-provider-form"
        onSubmit={submit}
        onChangeCapture={() => {
          edited.current = true;
        }}
      >
        <fieldset disabled={busy} className="flex flex-col gap-4 min-w-0">
          {fixed ? (
            <OfferLimits offer={fixed.offer} t={t} />
          ) : (
            <>
              <div>
                <span className="bs-onb-label">{t("aiTemplate")}</span>
                <Select
                  aria-label={t("aiTemplate")}
                  className="bs-onb-select"
                  value={templateId}
                  disabled={busy || !!draft?.providerId}
                  inlineDescription
                  searchable
                  searchPlaceholder={t("aiProviderSearch")}
                  emptyText={t("aiNoMatches")}
                  options={[
                    { value: "", label: t("aiCustomEndpoint") },
                    ...presets
                      .filter((p) => byPreset.has(p.id))
                      .map((p) => templateOption(p, t("aiLocalMatches"))),
                    ...builtins.map((p) => ({
                      value: p.id,
                      label: p.displayName,
                      icon: <ProviderIcon icon={p.icon} />,
                      group: t("aiBuiltins"),
                      description: t(p.authKind === "oauth" ? "aiSubscription" : "aiKey"),
                    })),
                    ...groups.flatMap(([group, label]) =>
                      presets
                        .filter((p) => p.group === group && formats(p).length && !byPreset.has(p.id))
                        .map((p) => templateOption(p, t(label))),
                    ),
                  ]}
                  onValueChange={(id) => {
                    edited.current = true;
                    selectPreset(id);
                  }}
                />
              </div>
              {detect &&
                ((!templateId && !url) ||
                  (preset?.group === "local" && protocol.key === "openaiCompletions" && !manualUrl)) && (
                  <div className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                    <span role="status" className="min-w-0 flex-1">
                      {localStatus()}
                    </span>
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      disabled={checking}
                      onClick={() => setAttempt((n) => n + 1)}
                    >
                      {t("aiLocalRescan")}
                    </Button>
                  </div>
                )}
              <Input
                label={t("onbProviderNameLabel")}
                maxLength={100}
                placeholder={t("onbProviderNamePlaceholder")}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
              {!oauth && (
                <>
                  <div>
                    <span className="bs-onb-label">{t("aiProtocol")}</span>
                    <Select
                      aria-label={t("aiProtocol")}
                      className="bs-onb-select"
                      value={protocol.format}
                      disabled={busy || !!builtin}
                      options={formats(preset).map((p) => ({ value: p.format, label: p.name }))}
                      onValueChange={(nextFormat) => {
                        edited.current = true;
                        const next = protocols.find((p) => p.format === nextFormat)!;
                        setProtocol(next);
                        if (preset) setManualUrl(undefined);
                      }}
                    />
                  </div>
                  <Input
                    label={t("onbBaseUrlLabel")}
                    type="url"
                    placeholder="https://api.example.com/v1"
                    value={url}
                    onChange={(e) => setManualUrl(e.target.value)}
                  />
                  {matches && selectedModel && (
                    <div>
                      <span className="bs-onb-label">{t("aiLocalDetected")}</span>
                      <Select
                        aria-label={t("aiLocalDetected")}
                        className="bs-onb-select"
                        value={selectedModel}
                        searchable
                        searchPlaceholder={t("aiSearch")}
                        emptyText={t("aiNoMatches")}
                        options={matches.modelIds.map((id) => ({ value: id, label: id }))}
                        onValueChange={(id) => {
                          edited.current = true;
                          setModelId(id);
                        }}
                      />
                    </div>
                  )}
                </>
              )}
            </>
          )}
          {zen && (
            <label className="bs-ai-note">
              <input type="checkbox" checked={accepted} onChange={(e) => setAccepted(e.target.checked)} />{" "}
              {t("aiAgree")} <ProviderLink href="https://opencode.ai/docs/zen/">{t("aiTerms")}</ProviderLink>
            </label>
          )}
          {oauth ? (
            <p className="bs-ai-note">{t("aiSubscriptionHint")}</p>
          ) : keyless ? (
            <p className="bs-ai-note">{t("onbNoKeyNeeded")}</p>
          ) : (
            <KeyInput
              t={t}
              url={preset?.keyUrl ?? keyLinks[templateId]}
              optional={optional}
              value={key}
              onChange={(value) => {
                if (value && preset?.group === "local") setManualUrl(url);
                setKey(value);
              }}
            />
          )}
          {error && (
            <p className="bs-onb-status" data-tone="danger" role="alert">
              {error}
            </p>
          )}
        </fieldset>
      </form>
    </Modal>
  );
}
