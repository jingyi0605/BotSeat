import { useState, type FormEvent } from "react";
import { ExternalLink } from "lucide-react";
import { Button, Input, Modal, PasswordInput } from "../../components/ui";
import { ProviderLink } from "./ProviderLink";
import type { WorkspaceApi } from "../../lib/api-client";
import type { InferenceProviderPreset } from "../../lib/types";
import { ProviderIcon } from "./ProviderIcon";
import {
  groups,
  presetName,
  protocols,
  setupError,
  type ModelSource,
  type Offer,
  type Translate,
} from "./providers";

export function OfferLimits({ offer, t }: { offer: Offer; t: Translate }) {
  return (
    <div className="bs-ai-note">
      <strong className="block mb-1">{offer.model}</strong>
      {t(offer.limits)}{" "}
      <ProviderLink href={offer.url}>
        {t("aiTerms")} <ExternalLink size={12} />
      </ProviderLink>
    </div>
  );
}

export function KeyInput({
  t,
  url,
  value,
  onChange,
  optional,
}: {
  t: Translate;
  url?: string;
  value: string;
  onChange: (value: string) => void;
  optional?: boolean;
}) {
  return (
    <div className="relative">
      <PasswordInput
        autoComplete="off"
        label={t("onbApiKeyLabel") + (optional ? ` · ${t("aiOptional")}` : "")}
        placeholder={t("onbApiKeyPlaceholder")}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
      {url && (
        <ProviderLink className="absolute right-0 top-0" href={url}>
          {t("onbGetKey")} <ExternalLink size={12} />
        </ProviderLink>
      )}
    </div>
  );
}

interface Props {
  api: WorkspaceApi;
  t: Translate;
  presets: InferenceProviderPreset[];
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

export function ProviderForm({ api, t, presets, fixed, draft, onClose, onReady }: Props) {
  const [preset, setPreset] = useState(fixed?.preset ?? presets.find((p) => p.id === draft?.presetId));
  const [protocol, setProtocol] = useState(
    formats(preset).find((p) => p.format === draft?.apiFormat) ?? formats(preset)[0],
  );
  const [name, setName] = useState(draft?.name ?? (preset ? presetName(preset, t) : ""));
  const [url, setUrl] = useState(draft?.baseUrl ?? preset?.endpoints[protocol.key] ?? "");
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const keyless = preset?.keyPolicy === "no_key";
  const optional = preset?.keyPolicy === "optional" && protocol.key !== "anthropicMessages";
  const valid = !!(name.trim() && url.trim() && (keyless || optional || key.trim()));

  function selectPreset(id: string) {
    const next = presets.find((p) => p.id === id);
    const first = formats(next)[0];
    setPreset(next);
    setName(next ? presetName(next, t) : "");
    setProtocol(first);
    setUrl(next?.endpoints[first.key] ?? "");
    setKey("");
    setError("");
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!valid || busy) return;
    setBusy(true);
    setError("");
    try {
      const settings = {
        presetId: preset?.id,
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
        draft: settings,
        icon: preset?.icon ?? "generic-openai-chat",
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
      title={fixed ? name : t("onbCustomProvider")}
      icon={preset && <ProviderIcon icon={preset.icon} />}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={onClose}>
            {t("cancel")}
          </Button>
          <Button variant="primary" type="submit" form="ai-provider-form" disabled={!valid} loading={busy}>
            {t("onbConnectBtn")}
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
              <label>
                <span className="bs-onb-label">{t("onbProviderLabel")}</span>
                <select
                  className="bs-onb-select"
                  value={preset?.id ?? ""}
                  onChange={(e) => selectPreset(e.target.value)}
                >
                  <option value="">{t("aiCustomEndpoint")}</option>
                  {groups.map(([group, label]) => {
                    const options = presets.filter((p) => p.group === group && formats(p).length);
                    return (
                      options.length > 0 && (
                        <optgroup key={group} label={t(label)}>
                          {options.map((p) => (
                            <option key={p.id} value={p.id}>
                              {presetName(p, t)}
                            </option>
                          ))}
                        </optgroup>
                      )
                    );
                  })}
                </select>
              </label>
              <Input
                label={t("onbProviderNameLabel")}
                maxLength={100}
                placeholder={t("onbProviderNamePlaceholder")}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
              <label>
                <span className="bs-onb-label">{t("aiProtocol")}</span>
                <select
                  className="bs-onb-select"
                  value={protocol.format}
                  onChange={(e) => {
                    const next = protocols.find((p) => p.format === e.target.value)!;
                    setProtocol(next);
                    if (preset) setUrl(preset.endpoints[next.key] ?? "");
                  }}
                >
                  {formats(preset).map((p) => (
                    <option key={p.key} value={p.format}>
                      {p.name}
                    </option>
                  ))}
                </select>
              </label>
              <Input
                label={t("onbBaseUrlLabel")}
                type="url"
                placeholder="https://api.example.com/v1"
                value={url}
                onChange={(e) => setUrl(e.target.value)}
              />
            </>
          )}
          {keyless ? (
            <p className="bs-ai-note">{t("onbNoKeyNeeded")}</p>
          ) : (
            <KeyInput t={t} url={preset?.keyUrl} optional={optional} value={key} onChange={setKey} />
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
