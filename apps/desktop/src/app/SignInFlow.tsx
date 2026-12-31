import { Suspense, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  ArrowLeft,
  ArrowRight,
  CirclePlay,
  HardDrive,
  Monitor,
  Server,
  ShieldAlert,
  ShieldCheck,
  Users,
} from "lucide-react";
import { Badge } from "../components/ui/Badge";
import { Banner } from "../components/ui/Card";
import { Button, IconButton } from "../components/ui/Button";
import { ChunkErrorBoundary, lazyWithRetry } from "../components/ui/ChunkErrorBoundary";
import { Input, PasswordInput } from "../components/ui/Input";
import { BotMatrix, BrandMark, EntryChrome, EntryControls } from "../components/brand";
import { translate, type AppMessageKey } from "../i18n";
import { resolveDesktopBrandAssetUrl, safeHttpUrl } from "../lib/enterprise-branding";
import { resolveTheme, type AppearanceMode, type Locale } from "../lib/theme";
import { InitializationOptions, SetupCodeField, type InitializationMode } from "../features/settings/InitializationOptions";
import { useAuth } from "../stores/auth";
// Type-only: keeps the deploy wizard in its lazily loaded chunk.
import type { LocalDeployWorkSelection } from "../lib/local-deploy";
import { InstallModeComparison } from "./InstallModeComparison";

const LazyLocalDeployWizard = lazyWithRetry(() =>
  import("../features/settings/LocalDeployWizard").then((m) => ({
    default: m.LocalDeployWizard,
  })),
);

const LazyOutcomeGoMigrateWizard = lazyWithRetry(() =>
  import("../features/settings/OutcomeGoMigrateWizard").then((m) => ({
    default: m.OutcomeGoMigrateWizard,
  })),
);

export interface SignInFlowProps {
  locale: Locale;
  appearance: AppearanceMode;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
}

type EntryView = "choose" | "connect" | "deploy";

function displayHost(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

export function SignInFlow(props: SignInFlowProps) {
  const { locale, desktopHost } = props;
  const {
    phase,
    probedConfig,
    probedServerUrl,
    errorCode,
    errorMessage,
    busy,
    isHostedWeb,
    demoModeAvailable,
    probeServer,
    signIn,
    enterDemoMode,
    resetToWelcome,
  } = useAuth();

  const [serverUrl, setServerUrl] = useState(
    probedServerUrl ||
      (import.meta.env.DEV && import.meta.env.VITE_DEV_API_PROXY
        ? window.location.origin
        : "http://127.0.0.1:8787"),
  );
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [confirmationTouched, setConfirmationTouched] = useState(false);
  const confirmationRef = useRef<HTMLInputElement>(null);
  const [view, setView] = useState<EntryView>("choose");
  const [method, setMethod] = useState<InitializationMode>("fresh");
  const [initializing, setInitializing] = useState(false);
  const [direction, setDirection] = useState<"forward" | "back">("forward");
  // Mirrors the deploy wizard's work selection; null until it reports (wizard defaults to lightweight).
  // Reset on reentry because the wizard remounts with its defaults.
  const [workSelection, setWorkSelection] = useState<LocalDeployWorkSelection | null>(null);

  useEffect(() => {
    if (probedServerUrl) {
      setServerUrl(probedServerUrl);
      if (phase === "welcome" && errorCode) {
        setView("connect");
      }
    }
  }, [probedServerUrl, phase, errorCode]);

  const t = (key: AppMessageKey) => translate(locale, key);
  const canDeployLocally = desktopHost && !isHostedWeb;

  const go = (next: EntryView, dir: "forward" | "back" = "forward") => {
    setDirection(dir);
    setMethod("fresh");
    if (next === "deploy") setWorkSelection(null);
    setView(next);
  };

  const resolvedError = (() => {
    if (!errorCode) return null;
    if (errorCode === "space_mismatch") return t("serverSpaceMismatch");
    if (errorCode === "invalid_credentials" || errorCode === "unauthorized") {
      return t("invalidCredentials");
    }
    if (errorCode === "owner_already_exists") return t("ownerAlreadyExists");
    if (errorCode === "local_setup_required") return t("ownerSetupRemote");
    if (errorCode === "invalid_setup_code") return t("setupCodeInvalid");
    if (errorCode === "invalid_username") return t("ownerUsernameRange");
    if (errorCode === "invalid_password") return t("ownerPasswordRange");
    if (errorCode === "network_unreachable") return t("serverUnreachable");
    if (
      errorCode === "employee_instance_unassigned" ||
      errorCode === "instance_unassigned" ||
      errorCode === "employee_instance_unbound"
    ) {
      return t("enterpriseInstanceUnassignedDesc");
    }
    return errorMessage ?? errorCode;
  })();

  const handleProbeSubmit = (e: FormEvent) => {
    e.preventDefault();
    void probeServer(serverUrl);
  };

  const setup = phase === "setup";
  const passwordMismatch = setup && password !== confirmation;

  const handleLoginSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (passwordMismatch) {
      setConfirmationTouched(true);
      confirmationRef.current?.focus();
      return;
    }
    const code = new FormData(e.currentTarget).get("setupCode");
    void signIn(username, password, typeof code === "string" ? code.trim() : undefined);
  };

  const isEnterpriseProbed = probedConfig?.space.spaceKind === "enterprise";
  const entryBranding =
    phase === "credentials" && isEnterpriseProbed && probedConfig?.branding?.enabled
      ? probedConfig.branding
      : null;
  const resolvedEntryTheme = resolveTheme(props.appearance);
  const entryBrandName = entryBranding?.identity.brandName.trim() || t("appName");
  const entrySlogan = entryBranding?.identity.slogan.trim() || t("tagline");
  const entryIconUrl = resolveDesktopBrandAssetUrl(
    probedServerUrl,
    entryBranding,
    resolvedEntryTheme === "dark" ? "appIconDark" : "appIconLight",
    resolvedEntryTheme === "dark" ? "appIconLight" : "appIconDark",
  );
  const entryWordmarkUrl = resolveDesktopBrandAssetUrl(
    probedServerUrl,
    entryBranding,
    resolvedEntryTheme === "dark" ? "wordmarkDark" : "wordmarkLight",
    resolvedEntryTheme === "dark" ? "wordmarkLight" : "wordmarkDark",
  );
  const entryLoginBgUrl = resolveDesktopBrandAssetUrl(
    probedServerUrl,
    entryBranding,
    resolvedEntryTheme === "dark" ? "loginBackgroundDark" : "loginBackgroundLight",
    resolvedEntryTheme === "dark" ? "loginBackgroundLight" : "loginBackgroundDark",
  );
  const entryHeroImageUrl =
    entryBranding?.login.heroMode === "custom_image"
      ? resolveDesktopBrandAssetUrl(probedServerUrl, entryBranding, "loginHeroImage")
      : null;
  const showHeroChips = entryBranding ? entryBranding.login.showHeroChips : true;
  const showCredentials = setup || phase === "credentials";
  const connectedSetup = setup && !isEnterpriseProbed && probedConfig?.setupVersion === 1 && !!probedServerUrl;
  const remoteSetup = setup && probedConfig?.ownerSetup === "remote";
  const localDeploy = !showCredentials && view === "deploy";
  const canInitialize = canDeployLocally && (localDeploy || connectedSetup);
  const migrating = canInitialize && method === "migrate";
  const activeKey = migrating ? "migrate" : showCredentials ? phase : view;
  const options = canInitialize && (
    <InitializationOptions
      locale={locale}
      value={method}
      disabled={busy || initializing}
      onChange={(next) => {
        setPassword("");
        setConfirmation("");
        setConfirmationTouched(false);
        setMethod(next);
      }}
    />
  );

  const errorBanner = resolvedError ? (
    <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
      {resolvedError}
    </Banner>
  ) : null;

  const viewHeader = (title: string, subtitle: string | null, onBack?: () => void) => (
    <div className="mb-7">
      <div className="bs-entry-heading" data-tauri-drag-region={desktopHost ? "" : undefined}>
        {onBack ? (
          <IconButton
            label={t("back")}
            variant="glass"
            size="sm"
            pill
            className="bs-entry-back"
            disabled={initializing}
            onClick={onBack}
          >
            <ArrowLeft strokeWidth={1.9} />
          </IconButton>
        ) : (
          <h1 className="bs-entry-title">{title}</h1>
        )}
        <EntryControls
          className="max-[920px]:hidden"
          locale={locale}
          appearance={props.appearance}
          onChangeLocale={props.onChangeLocale}
          onChangeAppearance={props.onChangeAppearance}
        />
      </div>
      {onBack && <h1 className="bs-entry-title mt-5">{title}</h1>}
      {subtitle && <p className="bs-entry-subtitle break-words">{subtitle}</p>}
    </div>
  );

  let content: ReactNode;
  let footer: ReactNode = null;
  let showInstallComparison = false;
  const backToConnect = isHostedWeb ? undefined : () => {
    setPassword("");
    setConfirmation("");
    setConfirmationTouched(false);
    resetToWelcome();
    go("connect", "back");
  };

  if ((remoteSetup && !canInitialize) || (isHostedWeb && !probedConfig)) {
    content = (
      <>
        {viewHeader(
          remoteSetup ? t("ownerSetupTitle") : t("entryConnectExisting"),
          remoteSetup ? t(connectedSetup && canDeployLocally ? "setupSecureTransport" : "ownerSetupRemote") : null,
          backToConnect,
        )}
        {errorBanner}
        <Button
          className="w-full"
          size="lg"
          loading={busy}
          onClick={() => void probeServer(probedServerUrl || window.location.origin, probedConfig?.space.spaceKind)}
        >
          {t("retry")}
        </Button>
      </>
    );
  } else if (migrating) {
    content = (
      <>
        {viewHeader(t("entryMigrateOutcomeGo"), t("setupMigrationHint"), connectedSetup ? backToConnect : () => go("choose", "back"))}
        {options}
        <div className="space-y-4">
          {errorBanner}
          <ChunkErrorBoundary locale={locale} compact>
            <Suspense fallback={null}>
              <LazyOutcomeGoMigrateWizard
                locale={locale}
                embedded
                targetUrl={connectedSetup ? probedServerUrl : undefined}
                requireCode={remoteSetup}
                onBusyChange={setInitializing}
                onMigratedConnect={(targetUrl, migratedUsername) => {
                  setServerUrl(targetUrl);
                  if (migratedUsername) {
                    setUsername(migratedUsername);
                  }
                  void probeServer(targetUrl, "personal");
                }}
              />
            </Suspense>
          </ChunkErrorBoundary>
        </div>
      </>
    );
  } else if (showCredentials) {
    content = (
      <>
        {viewHeader(
          setup
            ? t("ownerSetupTitle")
            : entryBranding?.login.title.trim()
              ? entryBranding.login.title.trim()
              : isHostedWeb
                ? t("hostedWebLoginTitle")
                : t("signInBtn"),
          setup
            ? t("ownerSetupSubtitle")
            : entryBranding?.login.subtitle.trim()
              ? entryBranding.login.subtitle.trim()
              : t("signInSubtitle"),
          backToConnect,
        )}
        <div className="flex flex-wrap items-center gap-2 -mt-2 mb-5">
          <Badge tone={isEnterpriseProbed ? "enterprise" : "neutral"} dot>
            {isEnterpriseProbed
              ? `${t("enterpriseSpace")}${probedConfig?.space.enterpriseName ? ` · ${probedConfig.space.enterpriseName}` : ""}`
              : t("personalSpace")}
          </Badge>
          {!isHostedWeb && probedServerUrl && (
            <span className="text-caption text-[var(--text-tertiary)] truncate">
              {displayHost(probedServerUrl)}
            </span>
          )}
        </div>
        {options}
        <form onSubmit={handleLoginSubmit} className="space-y-4">
          {errorBanner}
          {remoteSetup && <SetupCodeField locale={locale} />}
          <Input
            label={t("usernameLabel")}
            placeholder={setup ? t("ownerUsernameRange") : t("usernamePlaceholder")}
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            autoComplete="username"
            autoFocus
            required
          />
          <PasswordInput
            label={t("passwordLabel")}
            placeholder={setup ? t("ownerPasswordRange") : t("passwordPlaceholder")}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete={setup ? "new-password" : "current-password"}
            required
          />
          {setup && (
            <PasswordInput
              ref={confirmationRef}
              label={t("confirmPasswordLabel")}
              placeholder={t("confirmPasswordPlaceholder")}
              value={confirmation}
              onChange={(e) => setConfirmation(e.target.value)}
              onBlur={() => setConfirmationTouched(true)}
              error={confirmationTouched && passwordMismatch ? t("passwordMismatch") : undefined}
              autoComplete="new-password"
              required
            />
          )}
          <Button
            type="submit"
            variant="primary"
            size="lg"
            loading={busy}
            className="w-full !mt-6"
            rightIcon={<ArrowRight strokeWidth={1.75} />}
          >
            {setup ? t("ownerSetupSubmit") : busy ? t("signingIn") : t("signInBtn")}
          </Button>
        </form>
        {entryBranding?.login.notice.trim() && (
          <p
            data-testid="desktop-entry-login-notice"
            className="mt-4 text-caption text-[var(--text-secondary)] leading-relaxed break-words"
          >
            {entryBranding.login.notice.trim()}
          </p>
        )}
        {entryBranding &&
          (safeHttpUrl(entryBranding.workspace.helpCenterUrl) ||
            safeHttpUrl(entryBranding.workspace.privacyPolicyUrl) ||
            safeHttpUrl(entryBranding.workspace.termsOfServiceUrl) ||
            entryBranding.workspace.supportContact ||
            entryBranding.identity.copyrightText) && (
            <div className="mt-4 pt-3 border-t border-[var(--border-hairline)] space-y-1 text-caption text-[var(--text-tertiary)]">
              <div className="flex flex-wrap gap-3">
                {safeHttpUrl(entryBranding.workspace.helpCenterUrl) && (
                  <a
                    href={safeHttpUrl(entryBranding.workspace.helpCenterUrl)!}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--accent-text)] hover:underline"
                  >
                    {locale === "zh-CN" ? "帮助中心" : "Help Center"}
                  </a>
                )}
                {safeHttpUrl(entryBranding.workspace.privacyPolicyUrl) && (
                  <a
                    href={safeHttpUrl(entryBranding.workspace.privacyPolicyUrl)!}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--accent-text)] hover:underline"
                  >
                    {locale === "zh-CN" ? "隐私政策" : "Privacy"}
                  </a>
                )}
                {safeHttpUrl(entryBranding.workspace.termsOfServiceUrl) && (
                  <a
                    href={safeHttpUrl(entryBranding.workspace.termsOfServiceUrl)!}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--accent-text)] hover:underline"
                  >
                    {locale === "zh-CN" ? "服务条款" : "Terms"}
                  </a>
                )}
              </div>
              {entryBranding.workspace.supportContact && (
                <div>{entryBranding.workspace.supportContact}</div>
              )}
              {entryBranding.identity.copyrightText && (
                <div className="opacity-80">{entryBranding.identity.copyrightText}</div>
              )}
            </div>
          )}
      </>
    );
  } else if (view === "connect") {
    content = (
      <>
        {viewHeader(t("entryConnectExisting"), null, () => go("choose", "back"))}
        <form onSubmit={handleProbeSubmit} className="space-y-4">
          {errorBanner}
          <Input
            label={t("serverUrlLabel")}
            placeholder={t("serverUrlPlaceholder")}
            value={serverUrl}
            onChange={(e) => setServerUrl(e.target.value)}
            clearable
            onClear={() => setServerUrl("")}
            autoFocus
            required
          />
          <Button
            type="submit"
            variant="primary"
            size="lg"
            loading={busy}
            className="w-full !mt-6"
            rightIcon={<ArrowRight strokeWidth={1.75} />}
          >
            {busy ? t("probingServer") : t("probeServerBtn")}
          </Button>
        </form>
      </>
    );
  } else if (view === "deploy") {
    showInstallComparison = true;
    content = (
      <>
        {viewHeader(t("entryDeployLocal"), t("deploySubtitle"), () => go("choose", "back"))}
        {options}
        <div className="space-y-4">
          {errorBanner}
          <ChunkErrorBoundary locale={locale} compact>
            <Suspense fallback={null}>
              <LazyLocalDeployWizard
                locale={locale}
                embedded
                onBusyChange={setInitializing}
                onWorkModeChange={setWorkSelection}
                onDeployedConnect={(localUrl, creds) => {
                  setServerUrl(localUrl);
                  void probeServer(localUrl, "personal").then(() => {
                    if (creds) {
                      setUsername(creds.username);
                      void signIn(creds.username, creds.password);
                    }
                  });
                }}
              />
            </Suspense>
          </ChunkErrorBoundary>
        </div>
      </>
    );
  } else {
    content = (
      <>
        {viewHeader(t("entryTitle"), t("entrySubtitle"))}
        <div className="space-y-3">
          {errorBanner}
          <button type="button" className="bs-entry-choice" onClick={() => go("connect")}>
            <span className="bs-entry-choice-icon" data-tone="indigo">
              <Server strokeWidth={1.6} />
            </span>
            <span className="flex-1 min-w-0">
              <span className="block text-h2 text-[var(--text-primary)]">
                {t("entryConnectExisting")}
              </span>
              <span className="block mt-0.5 text-caption text-[var(--text-secondary)] break-words">
                {probedServerUrl
                  ? `${t("entryLastServer")} · ${displayHost(probedServerUrl)}`
                  : t("entryConnectExistingDesc")}
              </span>
            </span>
            <span className="bs-entry-choice-go" aria-hidden="true">
              <ArrowRight strokeWidth={2} />
            </span>
          </button>
          <button
            type="button"
            className="bs-entry-choice"
            disabled={!canDeployLocally}
            onClick={() => go("deploy")}
          >
            <span className="bs-entry-choice-icon" data-tone="teal">
              <HardDrive strokeWidth={1.6} />
            </span>
            <span className="flex-1 min-w-0">
              <span className="flex items-center gap-2 text-h2 text-[var(--text-primary)]">
                {t("entryDeployLocal")}
                {!canDeployLocally && (
                  <Badge tone="neutral" size="sm">
                    {t("entryDesktopOnly")}
                  </Badge>
                )}
              </span>
              <span className="block mt-0.5 text-caption text-[var(--text-secondary)]">
                {t("entryDeployLocalDesc")}
              </span>
            </span>
            <span className="bs-entry-choice-go" aria-hidden="true">
              <ArrowRight strokeWidth={2} />
            </span>
          </button>
        </div>
      </>
    );
    footer = demoModeAvailable && (
      <div className="bs-entry-sheet-foot">
        <button
          type="button"
          className="bs-entry-pill max-md:min-h-11"
          disabled={busy}
          onClick={() => void enterDemoMode("personal")}
        >
          <CirclePlay size={16} strokeWidth={1.75} aria-hidden="true" />
          {t("entryDemoLabel")}
        </button>
      </div>
    );
  }

  return (
    <EntryChrome {...props} className="bs-entry">
      {entryLoginBgUrl && (
        <div
          data-testid="desktop-entry-custom-bg"
          aria-hidden="true"
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 0,
            pointerEvents: "none",
            overflow: "hidden",
          }}
        >
          <img
            src={entryLoginBgUrl}
            alt=""
            style={{
              width: "100%",
              height: "100%",
              objectFit: entryBranding?.login.backgroundFit ?? "cover",
              objectPosition: "center",
            }}
          />
          <div
            style={{
              position: "absolute",
              inset: 0,
              background:
                resolvedEntryTheme === "dark"
                  ? `rgba(8, 12, 22, ${entryBranding?.login.backgroundOverlayOpacity ?? 0.35})`
                  : `rgba(248, 250, 252, ${entryBranding?.login.backgroundOverlayOpacity ?? 0.35})`,
            }}
          />
        </div>
      )}
      <main className="bs-entry-main" style={entryLoginBgUrl ? { position: "relative", zIndex: 1 } : undefined}>
        <section
          className="bs-entry-hero"
          data-compare={showInstallComparison ? "true" : undefined}
        >
          {showInstallComparison ? (
            <>
              <h2 className="bs-entry-wordmark">{t("appName")}</h2>
              <div className="bs-entry-hero-compare">
                <InstallModeComparison
                  locale={locale}
                  workMode={workSelection?.workMode ?? "lightweight"}
                  cloudProvider={workSelection?.cloudProvider ?? null}
                />
              </div>
            </>
          ) : (
            <>
              <div className="bs-entry-hero-visual">
                {entryHeroImageUrl ? (
                  <img
                    src={entryHeroImageUrl}
                    alt={entryBrandName}
                    className="max-w-[260px] max-h-[180px] object-contain rounded-[var(--radius-lg)]"
                  />
                ) : entryBranding?.login.heroMode === "brand_card" ? (
                  <div className="flex flex-col items-center justify-center gap-3 p-6 rounded-[var(--radius-xl)] bg-[var(--bg-surface-card)] border border-[var(--border-hairline)] shadow-sm">
                    <BrandMark size={72} src={entryIconUrl} />
                  </div>
                ) : (
                  <BotMatrix />
                )}
              </div>
              {entryWordmarkUrl ? (
                <img
                  src={entryWordmarkUrl}
                  alt={entryBrandName}
                  className="max-h-10 max-w-[240px] object-contain mx-auto my-2"
                />
              ) : (
                <h2 className="bs-entry-wordmark">{entryBrandName}</h2>
              )}
              <p className="bs-entry-slogan">{entrySlogan}</p>
              {showHeroChips && (
                <div className="bs-entry-chips">
                  <span className="bs-entry-chip">
                    <ShieldCheck strokeWidth={1.75} />
                    {t("heroChipLocal")}
                  </span>
                  <span className="bs-entry-chip">
                    <Users strokeWidth={1.75} />
                    {t("heroChipTeam")}
                  </span>
                  <span className="bs-entry-chip">
                    <Monitor strokeWidth={1.75} />
                    {t("heroChipComputer")}
                  </span>
                </div>
              )}
            </>
          )}
        </section>

        <section className="bs-entry-panel-wrap">
          <div
            className="bs-entry-panel bs-liquid-glass"
            data-wide={activeKey === "deploy" || activeKey === "migrate" ? "true" : undefined}
          >
            <div className="bs-entry-sheet-body">
              <div key={activeKey} className="bs-entry-view" data-direction={direction}>
                {content}
              </div>
            </div>
            {footer}
          </div>
        </section>
      </main>
    </EntryChrome>
  );
}
