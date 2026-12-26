import { useEffect, useState, type ReactNode } from "react";
import { ArrowLeft, Blocks, ChevronRight, ExternalLink, Gift, KeyRound, LogIn } from "lucide-react";
import { BrandMark } from "../../components/brand";
import { Button, Modal } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { ProviderLink } from "./ProviderLink";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { InferenceProviderPreset, InferenceProviderView } from "../../lib/types";
import { ProviderIcon } from "./ProviderIcon";
import { ProviderForm } from "./ProviderForm";
import { ProviderAuth } from "./ProviderAuth";
import { ModelCheck } from "./ModelCheck";
import {
  draftFor,
  profileLabel,
  families,
  offers,
  sourceFor,
  presetName,
  type AiSummary,
  type ModelSource,
  type Offer,
  type ProviderFamily,
} from "./providers";

type Page =
  | { kind: "home" | "more" | "free" }
  | { kind: "custom"; draft?: ModelSource["draft"] }
  | { kind: "method"; family: ProviderFamily }
  | { kind: "auth"; provider: InferenceProviderView; offer?: Offer }
  | { kind: "offer"; draft?: ModelSource["draft"]; preset: InferenceProviderPreset; offer: Offer }
  | { kind: "terms"; provider: InferenceProviderView }
  | { kind: "model"; source: ModelSource };

interface SetupProps {
  api: WorkspaceApi;
  locale: Locale;
  stepper: ReactNode;
  onFinish: (summary: AiSummary | null) => void;
}

function Choice({
  icon,
  title,
  detail,
  onClick,
}: {
  icon: ReactNode;
  title: string;
  detail?: string;
  onClick: () => void;
}) {
  return (
    <button type="button" className="bs-ai-choice" onClick={onClick}>
      <span className="bs-ai-tile">{icon}</span>
      <span className="min-w-0">
        <strong>{title}</strong>
        {detail && <small>{detail}</small>}
      </span>
      <ChevronRight size={16} aria-hidden />
    </button>
  );
}

const satellites = [
  "openai",
  "claude-color",
  "gemini-color",
  "qwen-color",
  "deepseek-color",
  "openrouter",
  "mistral-color",
  "ollama",
];

function Stage({ active, status }: { active?: { icon: string; name: string }; status: string }) {
  return (
    <aside className="bs-onb-stage bs-ai-stage" aria-hidden>
      <div className="bs-ai-orbit">
        <div className="bs-ai-hub">
          {active ? <ProviderIcon icon={active.icon} /> : <BrandMark size={68} />}
        </div>
        {satellites.map((icon, index) => (
          <span
            key={icon}
            className="bs-ai-tile"
            style={{
              transform: `rotate(${index * 45}deg) translateY(var(--orbit-radius)) rotate(${-index * 45}deg)`,
            }}
          >
            {active?.icon === icon ? <BrandMark size={26} /> : <ProviderIcon icon={icon} />}
          </span>
        ))}
      </div>
      {active && (
        <div className="bs-ai-caption">
          <strong>{active.name}</strong>
          <small>{status}</small>
        </div>
      )}
    </aside>
  );
}

export function AiSetup({ api, locale, stepper, onFinish }: SetupProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [page, setPage] = useState<Page>({ kind: "home" });
  const [providers, setProviders] = useState<InferenceProviderView[]>([]);
  const [presets, setPresets] = useState<InferenceProviderPreset[]>([]);
  const [loading, setLoading] = useState(true);
  const [hasSaved, setHasSaved] = useState(false);
  const [partial, setPartial] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [accepted, setAccepted] = useState(false);
  const [status, setStatus] = useState<AppMessageKey>("aiSelect");

  useEffect(() => {
    let stale = false;
    setLoading(true);
    void Promise.allSettled([api.getInferenceSettings(), api.listInferencePresets()]).then(
      ([settings, list]) => {
        if (stale) return;
        setLoading(false);
        setPartial(settings.status === "rejected" || list.status === "rejected");
        if (list.status === "fulfilled") setPresets(list.value);
        if (settings.status === "fulfilled") {
          const view = settings.value;
          setProviders(view.providers);
          const saved = view.providers.find((p) => p.id === view.inference?.providerId && p.connected);
          if (saved && view.inference?.modelId) {
            const source = sourceFor(view, saved);
            setHasSaved(true);
            setPage({ kind: "model", source });
          }
        }
      },
    );
    return () => {
      stale = true;
    };
  }, [api, attempt]);

  const home = () => setPage({ kind: "home" });
  const find = (id: string) => providers.find((p) => p.id === id);
  const connect = (provider: InferenceProviderView, offer?: Offer) => {
    if ((provider.presetId ?? provider.id) === "opencode") {
      setAccepted(false);
      setPage({ kind: "terms", provider });
    } else setPage({ kind: "auth", provider, offer });
  };
  const check = (source: ModelSource) => {
    setHasSaved(false);
    setStatus("aiSelect");
    setPage({ kind: "model", source });
    void api
      .getInferenceSettings()
      .then((view) => setProviders(view.providers))
      .catch(() => {});
  };
  const heading = (title: string, subtitle?: string) => (
    <header className="mb-5">
      <h1 className="bs-entry-title">{title}</h1>
      {subtitle && <p className="bs-entry-subtitle">{subtitle}</p>}
    </header>
  );
  const back = (
    <Button variant="ghost" leftIcon={<ArrowLeft />} onClick={home}>
      {t("back")}
    </Button>
  );
  function familyChoice(family: ProviderFamily) {
    if (!find(family.subscription) && !find(family.key)) return null;
    return (
      <Choice
        icon={<ProviderIcon icon={family.icon} />}
        title={family.name}
        detail={t(family.detail)}
        onClick={() => setPage({ kind: "method", family })}
      />
    );
  }

  const ultra = find("google-ai-ultra");
  const claude = familyChoice(families.claude);
  const more = providers.filter(
    (p) => p !== ultra && !Object.values(families).some((f) => f.key === p.id || f.subscription === p.id),
  );
  const active =
    page.kind === "model"
      ? { name: page.source.displayName, icon: page.source.icon }
      : page.kind === "auth"
        ? { name: page.provider.displayName, icon: page.provider.icon }
        : page.kind === "method"
          ? page.family
          : undefined;

  function body() {
    if (loading)
      return (
        <p role="status" className="bs-entry-subtitle">
          {t("onbPreparing")}
        </p>
      );
    if (page.kind === "model") {
      const provider = find(page.source.id);
      const template = page.source.draft?.presetId ?? provider?.presetId ?? page.source.id;
      const offer = offers.find((o) => o.id === template && o.model === page.source.pinned);
      const reconnect = () => {
        if (provider && !provider.isCustom) {
          connect({ ...provider, connected: false }, offer);
          return;
        }
        const preset = presets.find((p) => p.id === template);
        if (preset && offer) setPage({ kind: "offer", preset, offer, draft: page.source.draft });
        else setPage({ kind: "custom", draft: page.source.draft });
      };
      return (
        <ModelCheck
          onReconnect={reconnect}
          api={api}
          t={t}
          source={page.source}
          onStatus={setStatus}
          onBack={home}
          onFinish={onFinish}
        />
      );
    }
    if (page.kind === "auth") {
      return (
        <ProviderAuth
          api={api}
          t={t}
          provider={page.provider}
          offer={page.offer}
          onBack={home}
          onReady={check}
        />
      );
    }
    if (page.kind === "method") {
      const { family } = page;
      const sub = find(family.subscription);
      const key = find(family.key);
      return (
        <>
          {heading(family.name, t("aiMethod"))}
          <div className="bs-ai-list">
            {sub && (
              <Choice
                icon={<LogIn />}
                title={t("aiSubscription")}
                detail={t("aiSubscriptionHint")}
                onClick={() => connect(sub)}
              />
            )}
            {key && (
              <Choice
                icon={<KeyRound />}
                title={t("aiKey")}
                detail={key.displayName}
                onClick={() => connect(key)}
              />
            )}
          </div>
          <div className="bs-onb-footer">{back}</div>
        </>
      );
    }
    return (
      <>
        {heading(t("onbAiTitle"), t("onbAiSubtitle"))}
        {partial && (
          <div className="bs-ai-note" role="alert">
            {t("aiCatalogError")}{" "}
            <Button size="xs" onClick={() => setAttempt(attempt + 1)}>
              {t("retry")}
            </Button>
          </div>
        )}
        <div className="bs-ai-list">
          {familyChoice(families.chatGPT)}
          {ultra && (
            <Choice
              icon={<ProviderIcon icon={ultra.icon} />}
              title={ultra.displayName}
              detail={t(ultra.connected ? "aiConnected" : "aiSubscription")}
              onClick={() => connect(ultra)}
            />
          )}
          <Choice
            icon={<Blocks />}
            title={t("onbCustomProvider")}
            detail={t("onbCustomProviderDesc")}
            onClick={() => setPage({ kind: "custom" })}
          />
          {(offers.some((o) => find(o.id) || presets.some((p) => p.id === o.id)) || find("opencode")) && (
            <Choice
              icon={<Gift />}
              title={t("aiFree")}
              detail={t("aiFreeHint")}
              onClick={() => setPage({ kind: "free" })}
            />
          )}
        </div>
        <div className="bs-onb-footer flex-wrap">
          {hasSaved && (
            <Button variant="ghost" onClick={() => setAttempt(attempt + 1)}>
              {t("onbUseCurrent")}
            </Button>
          )}
          <Button variant="ghost" onClick={() => onFinish(null)}>
            {t("onbSkipForNow")}
          </Button>
          {(claude || more.length > 0) && (
            <Button variant="glass" rightIcon={<ChevronRight />} onClick={() => setPage({ kind: "more" })}>
              {t("onbMoreProviders")}
            </Button>
          )}
        </div>
      </>
    );
  }

  const zen = find("opencode");
  return (
    <>
      <section className="bs-onb-form">
        {stepper}
        <div className="flex flex-1 flex-col">{body()}</div>
      </section>
      <Stage
        active={active}
        status={t(
          page.kind === "model"
            ? status
            : page.kind === "auth"
              ? page.provider.authKind === "oauth"
                ? "aiSubscription"
                : "aiKey"
              : "aiMethod",
        )}
      />
      {(page.kind === "custom" || page.kind === "offer") && (
        <ProviderForm
          api={api}
          t={t}
          presets={presets}
          providers={providers}
          draft={page.draft}
          fixed={page.kind === "offer" ? page : undefined}
          onClose={home}
          onReady={check}
        />
      )}
      {page.kind === "more" && (
        <Modal open onOpenChange={home} title={t("onbMoreProviders")} closeLabel={t("cancel")}>
          <div className="bs-ai-list">
            {claude}
            {more.map((p) => (
              <Choice
                key={p.id}
                title={profileLabel(p, providers)}
                icon={<ProviderIcon icon={p.icon} />}
                detail={
                  p.connected ? t("aiConnected") : p.authKind === "oauth" ? t("aiSubscription") : t("aiKey")
                }
                onClick={() =>
                  p.isCustom && !p.connected ? setPage({ kind: "custom", draft: draftFor(p) }) : connect(p)
                }
              />
            ))}
          </div>
        </Modal>
      )}
      {page.kind === "free" && (
        <Modal
          open
          onOpenChange={home}
          title={t("aiFree")}
          description={t("aiLimits")}
          closeLabel={t("cancel")}
        >
          <div className="bs-ai-list">
            {offers.map((offer) => {
              const builtin = find(offer.id);
              const preset = presets.find((p) => p.id === offer.id);
              if (!preset && !builtin) return null;
              return (
                <Choice
                  key={offer.id}
                  title={preset ? presetName(preset, t) : builtin!.displayName}
                  icon={<ProviderIcon icon={preset?.icon ?? builtin!.icon} />}
                  detail={offer.model}
                  onClick={() =>
                    preset ? setPage({ kind: "offer", offer, preset }) : connect(builtin!, offer)
                  }
                />
              );
            })}
            {zen && (
              <Choice
                title={zen.displayName}
                icon={<ProviderIcon icon={zen.icon} />}
                detail={t("aiTerms")}
                onClick={() => connect(zen)}
              />
            )}
          </div>
        </Modal>
      )}
      {page.kind === "terms" && (
        <Modal
          open
          onOpenChange={home}
          title={page.provider.displayName}
          description={t("aiZen")}
          closeLabel={t("cancel")}
          footer={
            <Button
              variant="primary"
              disabled={!accepted}
              onClick={() => setPage({ kind: "auth", provider: page.provider })}
            >
              {t("onbContinue")}
            </Button>
          }
        >
          <ProviderLink href="https://opencode.ai/docs/zen/">
            {t("aiTerms")} <ExternalLink size={13} />
          </ProviderLink>
          <label className="bs-ai-note flex items-center gap-2 mt-4">
            <input type="checkbox" checked={accepted} onChange={(e) => setAccepted(e.target.checked)} />
            {t("aiAgree")}
          </label>
        </Modal>
      )}
    </>
  );
}
