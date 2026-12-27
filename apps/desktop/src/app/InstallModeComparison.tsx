import { useId, type CSSProperties, type ReactNode } from "react";
import {
  Box,
  Check,
  Cloud,
  Container,
  Database,
  FileText,
  Globe,
  Laptop,
  Server,
  SquareTerminal,
} from "lucide-react";
import { botToneVar, type BotTone } from "../components/brand/BotAvatar";
import { translate, translateVars, type AppMessageKey } from "../i18n";
import type { Locale } from "../lib/theme";
import {
  CLOUD_PROVIDER_NAMES,
  type LocalDeployCloudProvider,
  type LocalDeployScenario,
  type LocalDeployWorkMode,
} from "../lib/local-deploy";
import "./install-mode-comparison.css";

export interface InstallModeComparisonProps {
  locale: Locale;
  /** Bot computer chosen in the deploy form; highlighted, never changed from here. */
  workMode: LocalDeployWorkMode;
  /** Provider shown in the cloud diagram; only meaningful when `workMode` is `cloud`. */
  cloudProvider: LocalDeployCloudProvider | null;
}

type ProfessionalVariant = Exclude<LocalDeployWorkMode, "lightweight">;

const VARIANT_COPY: Record<
  ProfessionalVariant,
  { label: AppMessageKey; diagram: AppMessageKey; guide: AppMessageKey }
> = {
  docker: {
    label: "localDeployComputerDocker",
    diagram: "installModeCompareDockerDiagram",
    guide: "installModeCompareDockerGuide",
  },
  "macos-container": {
    label: "localDeployComputerMac",
    diagram: "installModeCompareMacDiagram",
    guide: "installModeCompareMacGuide",
  },
  cloud: {
    label: "localDeployComputerCloud",
    diagram: "installModeCompareCloudDiagram",
    guide: "installModeCompareCloudGuide",
  },
};

type T = (key: AppMessageKey) => string;

/**
 * Side-by-side explainer of the two work scenarios for the entry brand area. The
 * professional card follows the selected bot computer (Docker, macOS container or cloud).
 * Purely presentational: shows what runs where and highlights the current selection.
 */
export function InstallModeComparison({
  locale,
  workMode,
  cloudProvider,
}: InstallModeComparisonProps) {
  const t: T = (key) => translate(locale, key);
  const uid = useId();
  const scenario: LocalDeployScenario =
    workMode === "lightweight" ? "lightweight" : "professional";
  // While lightweight is selected the wizard switches to Docker first, so preview that.
  const variant: ProfessionalVariant =
    workMode === "lightweight" ? "docker" : workMode;
  const provider = CLOUD_PROVIDER_NAMES[cloudProvider ?? "e2b"];
  const pro = VARIANT_COPY[variant];
  const vars = { provider };
  const proLabel =
    variant === "cloud" ? `${t(pro.label)} · ${provider}` : t(pro.label);

  const cards: Array<{
    kind: LocalDeployScenario;
    tone: BotTone;
    name: string;
    tag?: string;
    diagram: string;
    guide: string;
    stage: ReactNode;
  }> = [
    {
      kind: "lightweight",
      tone: "teal",
      name: t("localDeployScenarioLightweight"),
      diagram: t("installModeCompareLightweightDiagram"),
      guide: t("installModeCompareLightweightGuide"),
      stage: (
        <Host t={t}>
          <LightweightDiagram t={t} />
        </Host>
      ),
    },
    {
      kind: "professional",
      tone: "indigo",
      name: t("localDeployScenarioProfessional"),
      tag: proLabel,
      diagram: translateVars(locale, pro.diagram, vars),
      guide: translateVars(locale, pro.guide, vars),
      stage:
        variant === "docker" ? (
          <Host t={t}>
            <DockerDiagram t={t} />
          </Host>
        ) : variant === "macos-container" ? (
          <Host t={t}>
            <MacDiagram t={t} />
          </Host>
        ) : (
          <CloudDiagram t={t} provider={provider} />
        ),
    },
  ];

  return (
    <section
      className="bs-imc"
      aria-labelledby={`${uid}-title`}
      data-scenario={scenario}
      data-work-mode={workMode}
      data-testid="install-mode-comparison"
    >
      <h3 id={`${uid}-title`} className="bs-imc-title">
        {t("installModeCompareTitle")}
      </h3>
      <div className="bs-imc-grid">
        {cards.map((card) => {
          const active = card.kind === scenario;
          const style = {
            "--imc-tone": botToneVar(card.tone),
          } as CSSProperties;
          const isPro = card.kind === "professional";
          return (
            <article
              key={card.kind}
              className="bs-imc-card"
              data-kind={card.kind}
              data-variant={isPro ? variant : undefined}
              data-provider={isPro && variant === "cloud" ? cloudProvider ?? "e2b" : undefined}
              data-active={active ? "true" : undefined}
              aria-current={active ? "true" : undefined}
              aria-labelledby={`${uid}-${card.kind}`}
              style={style}
            >
              <div className="bs-imc-card-head">
                <h4 className="bs-imc-name">
                  <span className="bs-imc-swatch" aria-hidden="true" />
                  <span id={`${uid}-${card.kind}`} className="bs-imc-name-text">
                    {card.name}
                  </span>
                  {card.tag && (
                    <span className="bs-imc-tag" title={card.tag}>
                      {card.tag}
                    </span>
                  )}
                </h4>
                <span className="bs-imc-badge" aria-hidden={!active}>
                  <Check strokeWidth={2.25} aria-hidden="true" />
                  {t("installModeCompareCurrent")}
                </span>
              </div>

              <div className="bs-imc-stage" role="img" aria-label={card.diagram}>
                {/* Keyed so a variant/provider change replays the entrance motion. */}
                <div
                  key={isPro ? `${variant}-${provider}` : card.kind}
                  className="bs-imc-scene"
                  aria-hidden="true"
                >
                  {card.stage}
                </div>
              </div>

              <p className="bs-imc-guide">{card.guide}</p>
            </article>
          );
        })}
      </div>
    </section>
  );
}

function Host({ t, children }: { t: T; children: ReactNode }) {
  return (
    <div className="bs-imc-host">
      <span className="bs-imc-host-label">
        <Laptop strokeWidth={1.75} />
        {t("installModeCompareThisComputer")}
      </span>
      {children}
    </div>
  );
}

function ServiceRow({ t }: { t: T }) {
  return (
    <div className="bs-imc-row">
      <Node
        icon={<Server strokeWidth={1.75} />}
        label={t("installModeCompareService")}
      />
      <Link axis="x" />
      <Node
        icon={<Database strokeWidth={1.75} />}
        label={t("installModeCompareDatabase")}
      />
    </div>
  );
}

/** Lightweight: native service + database, bot works in a local OS sandbox below. */
function LightweightDiagram({ t }: { t: T }) {
  return (
    <div className="bs-imc-native">
      <ServiceRow t={t} />
      <Link axis="y" />
      <div className="bs-imc-sandbox">
        <MiniBot />
        <strong className="bs-imc-sandbox-name">
          {t("installModeCompareSandbox")}
        </strong>
        <div className="bs-imc-term">
          <SquareTerminal strokeWidth={1.75} />
          <span className="bs-imc-term-lines">
            <i />
            <i />
            <i />
          </span>
          <FileText strokeWidth={1.75} />
        </div>
      </div>
    </div>
  );
}

/** Docker: one engine layer holding the service container and a separate bot computer. */
function DockerDiagram({ t }: { t: T }) {
  return (
    <div className="bs-imc-engine">
      <span className="bs-imc-engine-label">
        <Container strokeWidth={1.75} />
        {t("localDeployComputerDocker")}
      </span>
      <div className="bs-imc-row">
        <ServiceBox t={t} />
        <Link axis="x" />
        <div className="bs-imc-box">
          <Screen cursor />
          <strong>{t("installModeCompareBotComputer")}</strong>
        </div>
      </div>
    </div>
  );
}

/** macOS: native services on this Mac, bot computer in an Apple container underneath. */
function MacDiagram({ t }: { t: T }) {
  return (
    <div className="bs-imc-native">
      <ServiceRow t={t} />
      <Link axis="y" />
      <div className="bs-imc-apple">
        <Screen />
        <span className="bs-imc-apple-text">
          <strong>{t("installModeCompareBotComputer")}</strong>
          <span className="bs-imc-apple-engine">
            <Box strokeWidth={1.75} />
            {t("installModeCompareMacEngine")}
          </span>
        </span>
      </div>
    </div>
  );
}

/** Cloud: services stay on this computer; the bot computer lives off-device over the network. */
function CloudDiagram({ t, provider }: { t: T; provider: string }) {
  return (
    <div className="bs-imc-cloud">
      <Host t={t}>
        <ServiceBox t={t} />
      </Host>
      <span className="bs-imc-net">
        <span className="bs-imc-link bs-imc-net-line" data-axis="x" data-dashed="true">
          <i />
          <i />
        </span>
        <span className="bs-imc-net-label">
          <Globe strokeWidth={1.75} />
          {t("installModeCompareNetwork")}
        </span>
      </span>
      <div className="bs-imc-remote">
        <span className="bs-imc-host-label">
          <Cloud strokeWidth={1.75} />
          <span className="bs-imc-remote-name">{provider}</span>
        </span>
        <div className="bs-imc-box">
          <Screen />
          <strong>{t("installModeCompareBotComputer")}</strong>
        </div>
      </div>
    </div>
  );
}

function ServiceBox({ t }: { t: T }) {
  return (
    <div className="bs-imc-box">
      <span className="bs-imc-box-icons">
        <Server strokeWidth={1.75} />
        <Database strokeWidth={1.75} />
      </span>
      <strong>{t("installModeCompareServiceContainer")}</strong>
    </div>
  );
}

/** Mini desktop with browser bar, load line and the bot (optionally a moving cursor). */
function Screen({ cursor = false }: { cursor?: boolean }) {
  return (
    <div className="bs-imc-screen">
      <span className="bs-imc-screen-bar">
        <i />
        <i />
        <i />
        <Globe strokeWidth={2} />
      </span>
      <span className="bs-imc-screen-body">
        <span className="bs-imc-screen-load" />
        <MiniBot small />
        {cursor && <span className="bs-imc-cursor" />}
      </span>
    </div>
  );
}

function Node({ icon, label }: { icon: ReactNode; label: string }) {
  return (
    <div className="bs-imc-node">
      <span className="bs-imc-node-icon">{icon}</span>
      <strong>{label}</strong>
    </div>
  );
}

/** Connector with a travelling data pulse (static hairline under reduced motion). */
function Link({ axis }: { axis: "x" | "y" }) {
  return (
    <span className="bs-imc-link" data-axis={axis}>
      <i />
    </span>
  );
}

function MiniBot({ small = false }: { small?: boolean }) {
  return (
    <span className="bs-imc-bot" data-small={small ? "true" : undefined}>
      <span className="bs-imc-bot-eyes">
        <i />
        <i />
      </span>
    </span>
  );
}
