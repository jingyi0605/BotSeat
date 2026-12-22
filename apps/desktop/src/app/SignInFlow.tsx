import { useState, type FormEvent } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Building2,
  HardDrive,
  Moon,
  Palette,
  Server,
  ShieldAlert,
  Sparkles,
  Sun,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  Input,
  PasswordInput,
  SegmentedControl,
  Switch,
} from "../components/ui";
import { translate, type AppMessageKey } from "../i18n";
import { LocalDeployWizard } from "../features/settings/LocalDeployWizard";
import type { AppearanceMode, Locale } from "../lib/theme";
import { useAuth } from "../stores/auth";

export interface SignInFlowProps {
  locale: Locale;
  appearance: AppearanceMode;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onOpenShowcase?: () => void;
}

export function SignInFlow({
  locale,
  appearance,
  desktopHost,
  onChangeLocale,
  onChangeAppearance,
  onOpenShowcase,
}: SignInFlowProps) {
  const {
    phase,
    probedConfig,
    probedServerUrl,
    connectToEnterprise: initialEnterprise,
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
  const [wantEnterprise, setWantEnterprise] = useState(initialEnterprise);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [localDeployOpen, setLocalDeployOpen] = useState(false);

  const t = (key: AppMessageKey) => translate(locale, key);

  const resolvedError = (() => {
    if (!errorCode) return null;
    if (errorCode === "space_mismatch_enterprise") return t("serverSpaceMismatchEnterprise");
    if (errorCode === "space_mismatch_personal") return t("serverSpaceMismatchPersonal");
    if (errorCode === "invalid_credentials" || errorCode === "unauthorized") {
      return t("invalidCredentials");
    }
    if (errorCode === "network_unreachable") return t("serverUnreachable");
    return errorMessage ?? errorCode;
  })();

  const handleProbeSubmit = (e: FormEvent) => {
    e.preventDefault();
    void probeServer(serverUrl, wantEnterprise);
  };

  const handleLoginSubmit = (e: FormEvent) => {
    e.preventDefault();
    void signIn(username, password);
  };

  const isEnterpriseProbed = probedConfig?.space.spaceKind === "enterprise";

  return (
    <div
      className="bs-app-viewport w-full flex flex-col overflow-y-auto"
      style={{
        background: desktopHost ? "transparent" : "var(--wallpaper)",
        backgroundAttachment: "fixed",
      }}
    >
      {/* Top chrome bar with macOS drag region & quick theme/locale controls */}
      <header
        data-tauri-drag-region={desktopHost ? "" : undefined}
        className={`flex items-center justify-between gap-3 px-5 ${desktopHost ? "pt-10 pb-3" : "py-4"}`}
      >
        <div className="flex items-center gap-2.5">
          <span
            aria-hidden="true"
            className="inline-flex h-8 w-8 items-center justify-center rounded-[10px] text-[14px] font-semibold text-[var(--accent-fg)]"
            style={{
              backgroundColor: "var(--accent)",
              backgroundImage: "var(--accent-sheen)",
              boxShadow: "var(--shadow-accent)",
            }}
          >
            B
          </span>
          <div>
            <div className="text-h3 text-[var(--text-primary)]">{t("appName")}</div>
            <div className="text-micro text-[var(--text-tertiary)]">{t("tagline")}</div>
          </div>
        </div>

        <div className="flex items-center gap-2">
          <SegmentedControl<"light" | "dark">
            ariaLabel="Appearance"
            size="xs"
            value={appearance === "dark" ? "dark" : "light"}
            onChange={(val) => onChangeAppearance(val)}
            options={[
              { value: "light", label: t("appearanceLight"), icon: <Sun strokeWidth={1.75} /> },
              { value: "dark", label: t("appearanceDark"), icon: <Moon strokeWidth={1.75} /> },
            ]}
          />
          <SegmentedControl<Locale>
            ariaLabel={t("languageLabel")}
            size="xs"
            value={locale}
            onChange={onChangeLocale}
            options={[
              { value: "zh-CN", label: "ZH" },
              { value: "en-US", label: "EN" },
            ]}
          />
          {onOpenShowcase && (
            <Button
              variant="glass"
              size="xs"
              leftIcon={<Palette strokeWidth={1.75} />}
              onClick={onOpenShowcase}
            >
              {t("openShowcase")}
            </Button>
          )}
        </div>
      </header>

      <main className="flex-1 flex items-center justify-center px-4 pb-10 pt-2">
        <div className="w-full max-w-[540px] space-y-4">
          {resolvedError && (
            <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
              {resolvedError}
            </Banner>
          )}

          {phase === "credentials" ? (
            <Card className="bs-glass-overlay p-6 space-y-5">
              <div className="space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <Badge tone={isEnterpriseProbed ? "enterprise" : "neutral"} dot>
                    {isEnterpriseProbed
                      ? `${t("enterpriseSpace")}${probedConfig?.space.enterpriseName ? ` · ${probedConfig.space.enterpriseName}` : ""}`
                      : t("personalSpace")}
                  </Badge>
                  {!isHostedWeb && (
                    <Button
                      variant="ghost"
                      size="xs"
                      leftIcon={<ArrowLeft strokeWidth={1.75} />}
                      onClick={resetToWelcome}
                    >
                      {t("switchServer")}
                    </Button>
                  )}
                </div>

                <h1 className="text-h1 text-[var(--text-primary)]">
                  {isHostedWeb ? t("hostedWebLoginTitle") : t("signInBtn")}
                </h1>
                <p className="text-caption text-[var(--text-secondary)] break-all">
                  {isHostedWeb ? t("hostedWebLoginSubtitle") : probedServerUrl}
                </p>
              </div>

              <form onSubmit={handleLoginSubmit} className="space-y-4">
                <Input
                  label={t("usernameLabel")}
                  placeholder={t("usernamePlaceholder")}
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  autoComplete="username"
                  autoFocus
                  required
                />
                <PasswordInput
                  label={t("passwordLabel")}
                  placeholder={t("passwordPlaceholder")}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  autoComplete="current-password"
                  required
                />

                {isEnterpriseProbed && (
                  <p className="text-caption text-[var(--text-tertiary)]">
                    {t("enterpriseModelHiddenNotice")}
                  </p>
                )}

                <Button
                  type="submit"
                  variant="primary"
                  size="lg"
                  loading={busy}
                  className="w-full"
                  rightIcon={<ArrowRight strokeWidth={1.75} />}
                >
                  {busy ? t("signingIn") : t("signInBtn")}
                </Button>
              </form>
            </Card>
          ) : (
            <div className="space-y-3.5">
              <div className="text-center space-y-1.5 mb-2">
                <h1 className="text-display text-[var(--text-primary)]">{t("welcomeTitle")}</h1>
                <p className="text-body-sm text-[var(--text-secondary)]">{t("welcomeSubtitle")}</p>
              </div>

              {/* Entry 1: Connect to existing Personal Server or Enterprise Hub */}
              <Card className="bs-glass-overlay p-5 space-y-4">
                <div className="flex items-start gap-3">
                  <span className="bs-card-icon" data-tone="accent">
                    <Server strokeWidth={1.75} />
                  </span>
                  <div className="min-w-0">
                    <h2 className="text-h2 text-[var(--text-primary)]">{t("entryConnectServer")}</h2>
                    <p className="mt-0.5 text-caption text-[var(--text-secondary)]">
                      {t("entryConnectServerDesc")}
                    </p>
                  </div>
                </div>

                <form onSubmit={handleProbeSubmit} className="space-y-3.5">
                  <Input
                    label={t("serverUrlLabel")}
                    hint={t("serverUrlHint")}
                    placeholder={t("serverUrlPlaceholder")}
                    value={serverUrl}
                    onChange={(e) => setServerUrl(e.target.value)}
                    clearable
                    onClear={() => setServerUrl("")}
                    required
                  />

                  <div className="flex items-center justify-between gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3.5 py-2.5">
                    <div className="flex items-start gap-2.5 min-w-0">
                      <Building2
                        className="w-4 h-4 mt-0.5 shrink-0 text-[var(--status-enterprise-fg)]"
                        strokeWidth={1.75}
                      />
                      <div className="min-w-0">
                        <div className="text-body-sm font-medium text-[var(--text-primary)]">
                          {t("connectToEnterpriseLabel")}
                        </div>
                        <div className="text-micro text-[var(--text-tertiary)] mt-0.5">
                          {t("connectToEnterpriseHint")}
                        </div>
                      </div>
                    </div>
                    <Switch
                      checked={wantEnterprise}
                      onCheckedChange={setWantEnterprise}
                      ariaLabel={t("connectToEnterpriseLabel")}
                    />
                  </div>

                  <Button
                    type="submit"
                    variant="primary"
                    size="md"
                    loading={busy}
                    className="w-full"
                    rightIcon={<ArrowRight strokeWidth={1.75} />}
                  >
                    {busy ? t("probingServer") : t("probeServerBtn")}
                  </Button>
                </form>
              </Card>

              {/* Entry 2 & opt-in Entry 3: One-Click Local Deploy (Phase 5) + Explicit Demo Preview */}
              {localDeployOpen ? (
                <LocalDeployWizard
                  locale={locale}
                  onClose={() => setLocalDeployOpen(false)}
                  onDeployedConnect={(localUrl, creds) => {
                    setLocalDeployOpen(false);
                    setServerUrl(localUrl);
                    setWantEnterprise(false);
                    void probeServer(localUrl, false).then(() => {
                      if (creds) {
                        setUsername(creds.username);
                        void signIn(creds.username, creds.password);
                      }
                    });
                  }}
                />
              ) : (
                <div className={`grid grid-cols-1 ${demoModeAvailable ? "sm:grid-cols-2" : ""} gap-3`}>
                  <Card className="p-4 flex flex-col justify-between gap-3">
                    <div className="space-y-1.5">
                      <div className="flex items-center justify-between gap-2">
                        <span className="bs-card-icon">
                          <HardDrive strokeWidth={1.75} />
                        </span>
                        <Badge tone="neutral" size="sm">
                          {t("entryLocalDeployTag")}
                        </Badge>
                      </div>
                      <div className="text-h3 text-[var(--text-primary)] pt-1">
                        {t("entryLocalDeploy")}
                      </div>
                      <p className="text-caption text-[var(--text-secondary)]">
                        {t("entryLocalDeployDesc")}
                      </p>
                    </div>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={!desktopHost || isHostedWeb}
                      className="w-full"
                      onClick={() => setLocalDeployOpen(true)}
                    >
                      {t("entryLocalDeploy")}
                    </Button>
                  </Card>

                  {demoModeAvailable && (
                  <Card className="p-4 flex flex-col justify-between gap-3">
                    <div className="space-y-1.5">
                      <div className="flex items-center justify-between gap-2">
                        <span className="bs-card-icon" data-tone="info">
                          <Sparkles strokeWidth={1.75} />
                        </span>
                        <Badge tone="info" size="sm">
                          {t("demoBadge")}
                        </Badge>
                      </div>
                      <div className="text-h3 text-[var(--text-primary)] pt-1">
                        {t("entryDemoMode")}
                      </div>
                      <p className="text-caption text-[var(--text-secondary)]">
                        {t("entryDemoModeDesc")}
                      </p>
                    </div>
                    <div className="flex flex-col gap-1.5">
                      <Button
                        variant="secondary"
                        size="sm"
                        loading={busy}
                        onClick={() => void enterDemoMode("enterprise")}
                      >
                        {t("demoEnterpriseBtn")}
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={busy}
                        onClick={() => void enterDemoMode("personal")}
                      >
                        {t("demoPersonalBtn")}
                      </Button>
                    </div>
                  </Card>
                )}
              </div>
              )}
            </div>
          )}
        </div>
      </main>
    </div>
  );
}
