import { useMemo, useState, type CSSProperties, type FormEvent } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  CircleAlert,
  LogOut,
  RefreshCw,
  Shuffle,
} from "lucide-react";
import { Button, IconButton, Input } from "../../components/ui";
import {
  BOT_TONES,
  BotAvatar,
  BrandMark,
  EntryChrome,
} from "../../components/brand";
import { robotLook, robotPalette } from "../../components/brand/robotLooks";
import { translate, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { AppearanceMode, Locale } from "../../lib/theme";
import { AiSetup } from "./AiSetup";
import type { AiSummary } from "./providers";

export interface OnboardingFlowProps {
  api: WorkspaceApi;
  locale: Locale;
  appearance: AppearanceMode;
  desktopHost: boolean;
  /** Enterprise spaces use Hub-managed models: the AI step is skipped entirely. */
  enterprise: boolean;
  /** Bots that already exist in this space when onboarding opened. */
  existingBotCount: number;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onSignOut: () => void;
  /** Called with the id of the bot created during setup, if any. */
  onFinish: (createdBotId?: string) => void;
}

type Step = "ai" | "bot" | "done";
const LOOKS_PER_PAGE = 6;
const ROLES = [
  { id: "general", label: "onbRoleGeneral", desc: "onbRoleGeneralDesc", greeting: "onbRoleGeneralGreeting" },
  { id: "research", label: "onbRoleResearch", desc: "onbRoleResearchDesc", greeting: "onbRoleResearchGreeting" },
  { id: "writer", label: "onbRoleWriter", desc: "onbRoleWriterDesc", greeting: "onbRoleWriterGreeting" },
  { id: "engineer", label: "onbRoleEngineer", desc: "onbRoleEngineerDesc", greeting: "onbRoleEngineerGreeting" },
] as const satisfies ReadonlyArray<{
  id: string;
  label: AppMessageKey;
  desc: AppMessageKey;
  greeting: AppMessageKey;
}>;
type RoleId = (typeof ROLES)[number]["id"];

function pick<T>(items: readonly T[], avoid?: T): T {
  const pool = items.length > 1 && avoid !== undefined ? items.filter((x) => x !== avoid) : items;
  return pool[Math.floor(Math.random() * pool.length)];
}

function errorText(err: unknown, fallback: string): string {
  if (err instanceof BotSeatApiError || err instanceof Error) return err.message || fallback;
  return fallback;
}

export function OnboardingFlow({
  api,
  locale,
  appearance,
  desktopHost,
  enterprise,
  existingBotCount,
  onChangeLocale,
  onChangeAppearance,
  onSignOut,
  onFinish,
}: OnboardingFlowProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const steps: Step[] = enterprise ? ["bot", "done"] : ["ai", "bot", "done"];
  const [step, setStep] = useState<Step>(steps[0]);
  const [direction, setDirection] = useState<"forward" | "back">("forward");

  const [aiResult, setAiResult] = useState<AiSummary | null>(null);

  // ---- Bot step state ----
  const nameSuggestions = useMemo(() => t("onbBotNameSuggestions").split(","), [locale]); // eslint-disable-line react-hooks/exhaustive-deps
  const [botName, setBotName] = useState(() => pick(nameSuggestions));
  const [variant, setVariant] = useState(0);
  const [roleId, setRoleId] = useState<RoleId>("general");
  const [creating, setCreating] = useState(false);
  const [botError, setBotError] = useState<string | null>(null);
  const [createdBot, setCreatedBot] = useState<{ id: string; name: string; role: string } | null>(null);
  const role = ROLES.find((r) => r.id === roleId) ?? ROLES[0];
  const displayBotName = botName.trim() || nameSuggestions[0];

  const firstVariant = variant - (variant % LOOKS_PER_PAGE);
  const looks = Array.from({ length: LOOKS_PER_PAGE }, (_, i) => robotLook(displayBotName, firstVariant + i));
  const look = looks[variant - firstVariant];

  const goStep = (next: Step, dir: "forward" | "back" = "forward") => {
    setDirection(dir);
    setStep(next);
  };

  const changeName = (next: string) => {
    if (next.trim() !== botName.trim()) setVariant(0);
    setBotName(next);
  };

  const handleCreateBot = async (e: FormEvent) => {
    e.preventDefault();
    if (creating || !botName.trim()) return;
    setCreating(true);
    setBotError(null);
    try {
      const res = await api.createBot({
        name: botName.trim(),
        title: t(role.label),
        description: t(role.desc),
        instructions: t(role.desc),
        ...look,
      });
      setCreatedBot({ id: res.bot.id, name: botName.trim(), role: t(role.label) });
      goStep("done");
    } catch (err) {
      setBotError(errorText(err, t("error")));
    } finally {
      setCreating(false);
    }
  };

  // ---------------------------------------------------------------------------
  // Rendering helpers
  // ---------------------------------------------------------------------------

  const stepIndex = steps.indexOf(step);
  const stepLabel: Record<Step, AppMessageKey> = {
    ai: "onbStepAi",
    bot: "onbStepBot",
    done: "onbStepDone",
  };

  const stepper = (
    <ol className="bs-onb-steps">
      {steps.map((s, i) => {
        const state = i < stepIndex ? "done" : i === stepIndex ? "current" : "todo";
        return (
          <li key={s} className="contents">
            {i > 0 && <span className="bs-onb-step-line" aria-hidden="true" />}
            <span
              className="bs-onb-step"
              data-state={state}
              aria-current={state === "current" ? "step" : undefined}
            >
              <span className="bs-onb-step-dot">
                {state === "done" ? <Check strokeWidth={2.5} /> : i + 1}
              </span>
              <span className="bs-onb-step-label">{t(stepLabel[s])}</span>
            </span>
          </li>
        );
      })}
    </ol>
  );

  const heading = (title: string, subtitle: string) => (
    <div className="mb-6">
      <h1 className="bs-entry-title">{title}</h1>
      <p className="bs-entry-subtitle">{subtitle}</p>
    </div>
  );

  // ---- Bot step ----
  const renderBot = () => {
    if (existingBotCount > 0) {
      return (
        <>
          {heading(
            t("onbBotsReadyTitle"),
            t("onbBotsReadySubtitle").replace("{count}", String(existingBotCount)),
          )}
          <div className="bs-onb-footer">
            {!enterprise ? (
              <Button variant="ghost" size="md" leftIcon={<ArrowLeft strokeWidth={1.75} />} onClick={() => goStep("ai", "back")}>
                {t("back")}
              </Button>
            ) : (
              <span />
            )}
            <Button
              variant="primary"
              size="lg"
              rightIcon={<ArrowRight strokeWidth={1.75} />}
              onClick={() => goStep("done")}
            >
              {t("onbContinue")}
            </Button>
          </div>
        </>
      );
    }
    return (
      <form onSubmit={handleCreateBot} className="flex-1 flex flex-col">
        {heading(t("onbBotTitle"), t("onbBotSubtitle"))}
        <span className="bs-onb-label">{t("onbBotNameLabel")}</span>
        <div className="flex items-center gap-2.5">
          <BotAvatar {...look} size={42} />
          <Input
            aria-label={t("onbBotNameLabel")}
            className="flex-1"
            value={botName}
            maxLength={120}
            onChange={(e) => changeName(e.target.value)}
            readOnly={creating}
            required
          />
          <IconButton
            label={t("onbShuffleName")}
            variant="secondary"
            disabled={creating}
            onClick={() => changeName(pick(nameSuggestions, botName.trim()))}
          >
            <Shuffle strokeWidth={1.75} />
          </IconButton>
        </div>

        <div className="bs-look-header">
          <span>{t("onbAvatar")}</span>
          {variant !== 0 && (
            <button type="button" disabled={creating} onClick={() => setVariant(0)}>
              {t("onbAvatarReset")}
            </button>
          )}
          <button type="button" disabled={creating} onClick={() => setVariant(firstVariant + LOOKS_PER_PAGE)}>
            <RefreshCw size={13} />
            {t("onbAvatarMore")}
          </button>
        </div>
        <div className="bs-look-options" role="group" aria-label={t("onbAvatar")}>
          {looks.map((choice, i) => (
            <button
              type="button"
              key={i}
              aria-label={t("onbAvatarOption").replace("{n}", String(firstVariant + i + 1))}
              aria-pressed={variant === firstVariant + i}
              disabled={creating}
              onClick={() => setVariant(firstVariant + i)}
            >
              <BotAvatar {...choice} size={46} />
            </button>
          ))}
        </div>

        <span className="bs-onb-label mt-4">{t("onbBotRoleLabel")}</span>
        <div className="bs-onb-roles" role="radiogroup" aria-label={t("onbBotRoleLabel")}>
          {ROLES.map((r) => (
            <button
              key={r.id}
              type="button"
              role="radio"
              disabled={creating}
              aria-checked={roleId === r.id}
              className="bs-onb-role"
              onClick={() => setRoleId(r.id)}
            >
              <span className="text-h3 text-[var(--text-primary)]">{t(r.label)}</span>
              <span className="text-caption text-[var(--text-tertiary)] line-clamp-2">{t(r.desc)}</span>
            </button>
          ))}
        </div>

        {botError && (
          <div className="bs-onb-status mt-4" data-tone="danger" role="alert">
            <CircleAlert strokeWidth={1.75} />
            <span className="min-w-0 break-words">{botError}</span>
          </div>
        )}

        <div className="bs-onb-footer">
          {!enterprise ? (
            <Button
              type="button"
              variant="ghost"
              size="md"
              leftIcon={<ArrowLeft strokeWidth={1.75} />}
              disabled={creating}
              onClick={() => goStep("ai", "back")}
            >
              {t("back")}
            </Button>
          ) : (
            <span />
          )}
          <Button
            type="submit"
            variant="primary"
            size="lg"
            loading={creating}
            disabled={!botName.trim()}
            rightIcon={<ArrowRight strokeWidth={1.75} />}
          >
            {creating ? t("onbCreatingBot") : t("onbCreateBotBtn")}
          </Button>
        </div>
      </form>
    );
  };

  // ---- Done step ----
  const renderDone = () => (
    <div className="flex-1 flex flex-col">
      <span className="bs-onb-success-mark mb-5">
        <Check strokeWidth={2.25} />
      </span>
      {heading(t("onbDoneTitle"), t("onbDoneSubtitle"))}
      <dl className="bs-onb-summary !block !p-0 divide-y divide-[var(--border-hairline)]">
        <div className="flex items-center justify-between gap-3 px-4 py-3">
          <dt className="text-body-sm text-[var(--text-secondary)]">{t("onbDoneAi")}</dt>
          <dd className="text-body-sm font-medium text-[var(--text-primary)] truncate text-right">
            {enterprise
              ? t("onbAiManagedByHub")
              : aiResult
                ? `${aiResult.verified ? "" : t("onbTestFailed") + " · "}${aiResult.providerName} · ${aiResult.modelId}`
                : t("onbDoneNotSet")}
          </dd>
        </div>
        {createdBot && (
          <div className="flex items-center justify-between gap-3 px-4 py-3">
            <dt className="text-body-sm text-[var(--text-secondary)]">{t("onbDoneBot")}</dt>
            <dd className="flex items-center gap-2 min-w-0 text-body-sm font-medium text-[var(--text-primary)]">
              <BotAvatar {...look} size={26} />
              <span className="truncate">
                {createdBot.name} · {createdBot.role}
              </span>
            </dd>
          </div>
        )}
      </dl>
      <div className="bs-onb-footer">
        <span />
        <Button
          variant="primary"
          size="lg"
          rightIcon={<ArrowRight strokeWidth={1.75} />}
          onClick={() => onFinish(createdBot?.id)}
          autoFocus
        >
          {t("onbEnterWorkspace")}
        </Button>
      </div>
    </div>
  );

  // ---- Right-hand stage ----
  const renderStage = () => {
    const greeting = t(role.greeting).replace("{name}", createdBot?.name ?? displayBotName);
    const showTyping = step === "bot" && creating;
    if (step === "bot" && existingBotCount > 0) {
      return (
        <div className="relative flex -space-x-3">
          {BOT_TONES.slice(0, Math.min(existingBotCount, 4)).map((tn) => (
            <BotAvatar key={tn} {...robotLook(tn)} size={64} />
          ))}
        </div>
      );
    }
    return (
      <div className="bs-onb-preview">
        <BotAvatar {...look} className="bs-robot-hero" size={144} />
        <div className="bs-onb-preview-card bs-glass-floating">
          <div className="text-center text-h2 text-[var(--text-primary)] truncate">
            {createdBot?.name ?? displayBotName}
          </div>
          <div className="flex items-center justify-center gap-1.5 mt-1 mb-4 text-caption text-[var(--text-secondary)]">
            <span className="inline-block w-1.5 h-1.5 rounded-full bg-[var(--status-success-dot)]" />
            {t(role.label)} · {t("onbPreviewOnline")}
          </div>
          <div className="bs-onb-bubble">
            {showTyping ? (
              <span className="bs-onb-typing" aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
            ) : (
              greeting
            )}
          </div>
        </div>
      </div>
    );
  };

  const [light, dark] = robotPalette(look.color);
  const stageTone = `linear-gradient(140deg, ${light}, ${dark})`;

  return (
    <EntryChrome
      className="bs-onb"
      locale={locale}
      appearance={appearance}
      desktopHost={desktopHost}
      onChangeLocale={onChangeLocale}
      onChangeAppearance={onChangeAppearance}
      leading={
        <>
          <BrandMark size={26} />
          <span className="text-h3 font-semibold text-[var(--text-primary)]">{t("appName")}</span>
        </>
      }
      trailing={
        <IconButton label={t("signOut")} variant="glass" size="sm" onClick={onSignOut}>
          <LogOut strokeWidth={1.75} />
        </IconButton>
      }
    >
      <main className="bs-onb-main">
        <div className="bs-onb-card bs-glass-overlay" data-testid="onboarding-flow">
          {step === "ai" ? (
            <AiSetup
              api={api}
              locale={locale}
              stepper={stepper}
              onFinish={(result) => {
                setAiResult(result);
                goStep("bot");
              }}
            />
          ) : (
            <>
              <section className="bs-onb-form">
                {stepper}
                <div key={step} className="bs-entry-view flex-1 flex flex-col" data-direction={direction}>
                  {step === "bot" ? renderBot() : renderDone()}
                </div>
              </section>
              <aside
                className="bs-onb-stage"
                aria-hidden="true"
                style={{ "--stage-tone": stageTone } as CSSProperties}
              >
                {renderStage()}
              </aside>
            </>
          )}
        </div>
      </main>
    </EntryChrome>
  );
}
