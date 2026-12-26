import { useState, type FormEvent } from "react";
import { ProviderAuth } from "./ProviderAuth";
import { KeyInput, OfferLimits } from "./ProviderFields";
import { Button, Input, Modal, Select } from "../../components/ui";
import { ProviderLink } from "./ProviderLink";
import type { WorkspaceApi } from "../../lib/api-client";
import type { InferenceProviderPreset, InferenceProviderView } from "../../lib/types";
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
  const [manualUrl, setManualUrl] = useState(draft?.baseUrl);
  const url = manualUrl ?? builtin?.baseUrl ?? preset?.endpoints[protocol.key] ?? "";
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

  function templateOption(p: InferenceProviderPreset, group: string) {
    return {
      value: p.id,
      label: presetName(p, t),
      icon: <ProviderIcon icon={p.icon} />,
      group,
      keywords: p.id,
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
        recommended: builtin?.recommendedModels,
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
      <form id="ai-provider-form" onSubmit={submit}>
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
                    ...builtins.map((p) => ({
                      value: p.id,
                      label: p.displayName,
                      icon: <ProviderIcon icon={p.icon} />,
                      group: t("aiBuiltins"),
                      description: t(p.authKind === "oauth" ? "aiSubscription" : "aiKey"),
                    })),
                    ...groups.flatMap(([group, label]) =>
                      presets
                        .filter((p) => p.group === group && formats(p).length)
                        .map((p) => templateOption(p, t(label))),
                    ),
                  ]}
                  onValueChange={selectPreset}
                />
              </div>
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
              onChange={setKey}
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
