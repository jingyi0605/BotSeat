import { useEffect, useState, type FormEvent } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowUp,
  Blocks,
  CalendarClock,
  Droplets,
  FolderOpen,
  Inbox,
  LogOut,
  MessageSquare,
  Moon,
  Palette,
  PanelLeft,
  PanelRight,
  RefreshCw,
  Search,
  Settings,
  SlidersHorizontal,
  Square,
  Sun,
  Target,
  Wifi,
  WifiOff,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  CountBadge,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  Modal,
  SearchInput,
  SegmentedControl,
  StatusDot,
  Tooltip,
} from "../components/ui";
import { translate, type AppMessageKey } from "../i18n";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import { useAuth } from "../stores/auth";
import { useWorkspace, type WorkspaceNavSection } from "../stores/workspace";

export interface WorkspaceShellProps {
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
  onOpenShowcase?: () => void;
}

const AVATAR_TONES = [
  "var(--avatar-indigo)",
  "var(--avatar-amber)",
  "var(--avatar-orchid)",
  "var(--avatar-slate)",
  "var(--avatar-teal)",
];

export function WorkspaceShell({
  locale,
  appearance,
  accent,
  glassDisabled,
  glassBackend,
  desktopHost,
  onChangeLocale,
  onChangeAppearance,
  onChangeAccent,
  onToggleGlassDisabled,
  onOpenShowcase,
}: WorkspaceShellProps) {
  const { session, enterprisePaused, setEnterprisePaused, signOut, isHostedWeb } = useAuth();
  const {
    snapshot,
    activity,
    loading,
    cursor,
    transport,
    recentEvents,
    activeSection,
    selectedBotId,
    selectedChannelId,
    inspectorOpen,
    searchOpen,
    searchHits,
    searching,
    setActiveSection,
    selectBot,
    selectChannel,
    setInspectorOpen,
    setSearchOpen,
    runSearch,
    refreshSnapshot,
  } = useWorkspace();

  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [composerDraft, setComposerDraft] = useState("");

  const t = (key: AppMessageKey) => translate(locale, key);

  const isEnterprise =
    session?.spaceKind === "enterprise" ||
    snapshot?.spaceContext.spaceType === "enterprise" ||
    Boolean(snapshot?.capabilities.modelSettingsHidden);

  const selectedBot =
    snapshot?.bots.find((b) => b.id === selectedBotId) ?? snapshot?.bots[0] ?? null;
  const selectedChannel =
    snapshot?.channels.find((c) => c.id === selectedChannelId) ?? snapshot?.channels[0] ?? null;
  const latestChannelMessage =
    snapshot?.latestMessages.find((m) => m.channelId === selectedChannel?.id) ?? null;

  // Global Cmd/Ctrl+K search shortcut
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setSearchOpen(true);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [setSearchOpen]);

  const handleSearchSubmit = (e: FormEvent) => {
    e.preventDefault();
    void runSearch(searchQuery);
  };

  const navItems: Array<{
    id: WorkspaceNavSection;
    label: string;
    icon: typeof MessageSquare;
    badgeCount?: number;
  }> = [
    { id: "chat", label: t("navChat"), icon: MessageSquare },
    { id: "outcomes", label: t("navOutcomes"), icon: Target },
    {
      id: "inbox",
      label: t("navInbox"),
      icon: Inbox,
      badgeCount: activity?.needsMeCount || undefined,
    },
    { id: "routines", label: t("navRoutines"), icon: CalendarClock },
    { id: "library", label: t("navLibrary"), icon: FolderOpen },
    { id: "plugins", label: t("navPlugins"), icon: Blocks },
  ];

  const streamTone =
    enterprisePaused || transport === "disconnected"
      ? "danger"
      : transport === "poll"
        ? "warning"
        : "success";

  return (
    <div
      className="h-screen w-screen flex overflow-hidden"
      style={{
        padding: "var(--frame-gap)",
        gap: "var(--frame-gap)",
        background:
          desktopHost && !glassDisabled
            ? "var(--bg-glass-sidebar-native)"
            : glassDisabled
              ? "var(--bg-window)"
              : "var(--wallpaper)",
      }}
    >
      {/* Left Liquid Glass Sidebar */}
      {!sidebarCollapsed && (
        <aside className="w-[252px] shrink-0 flex flex-col justify-between px-2.5 pb-2.5 select-none overflow-hidden">
          <div className="flex flex-col min-h-0 flex-1">
            {/* macOS traffic-lights safe zone + drag region */}
            <div
              data-tauri-drag-region={desktopHost ? "" : undefined}
              className={`flex items-center justify-between px-1 ${desktopHost ? "h-10 pt-2" : "h-10"}`}
            >
              <div className={`flex items-center gap-1.5 ${desktopHost ? "pl-[68px]" : ""}`}>
                {session?.mode === "demo" && (
                  <Badge tone="info" size="sm">
                    {t("demoBadge")}
                  </Badge>
                )}
              </div>
              <Tooltip content="Collapse sidebar">
                <IconButton
                  label="Collapse sidebar"
                  size="sm"
                  onClick={() => setSidebarCollapsed(true)}
                >
                  <PanelLeft strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
            </div>

            {/* Search button triggering Cmd+K modal */}
            <button
              type="button"
              onClick={() => setSearchOpen(true)}
              className="mt-1.5 w-full text-left cursor-pointer"
            >
              <SearchInput
                readOnly
                placeholder={t("searchPlaceholder")}
                shortcutHint="⌘K"
                className="pointer-events-none"
              />
            </button>

            {/* Primary workspace nav */}
            <nav className="mt-3 space-y-0.5 text-body-sm" aria-label="Primary navigation">
              {navItems.map((item) => {
                const Icon = item.icon;
                const active = activeSection === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setActiveSection(item.id)}
                    className={`w-full h-8 px-2.5 rounded-[var(--radius-sm)] flex items-center justify-between gap-2 transition-colors cursor-pointer ${
                      active
                        ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                        : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    <span className="flex items-center gap-2 min-w-0">
                      <Icon className="w-4 h-4 shrink-0" strokeWidth={1.75} />
                      <span className="truncate">{item.label}</span>
                    </span>
                    {item.badgeCount ? <CountBadge count={item.badgeCount} tone="warning" size="sm" /> : null}
                  </button>
                );
              })}
            </nav>

            {/* Bots & Channels list */}
            <div className="mt-4 flex-1 min-h-0 overflow-y-auto space-y-3 pr-0.5">
              <div>
                <div className="px-2.5 pb-1 text-micro text-[var(--text-tertiary)] uppercase">
                  {t("myBotsHeading")}
                </div>
                {snapshot && snapshot.bots.length > 0 ? (
                  <div className="space-y-0.5">
                    {snapshot.bots.map((bot, idx) => {
                      const active = activeSection === "chat" && selectedBot?.id === bot.id;
                      const initial = bot.name.trim().slice(0, 1).toUpperCase() || "B";
                      const isRunning = bot.status === "running";
                      return (
                        <button
                          key={bot.id}
                          type="button"
                          onClick={() => selectBot(bot.id)}
                          className={`w-full px-2 py-1.5 rounded-[var(--radius-sm)] flex items-center gap-2.5 text-left transition-colors cursor-pointer ${
                            active
                              ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]"
                              : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                          }`}
                        >
                          <span
                            className="w-7 h-7 rounded-full shrink-0 inline-flex items-center justify-center text-[12px] font-semibold"
                            style={{
                              background: AVATAR_TONES[idx % AVATAR_TONES.length],
                              color: "var(--avatar-fg)",
                              boxShadow: "var(--avatar-rim)",
                            }}
                          >
                            {initial}
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                              {bot.name}
                            </div>
                            <div className="text-micro text-[var(--text-tertiary)] truncate">
                              {bot.title || bot.description || bot.status}
                            </div>
                          </div>
                          {isRunning && <StatusDot tone="success" pulse />}
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <div className="px-2.5 py-2 text-caption text-[var(--text-tertiary)]">
                    {loading ? t("loading") : t("emptyBots")}
                  </div>
                )}
              </div>

              {snapshot && snapshot.channels.length > 0 && (
                <div>
                  <div className="px-2.5 pb-1 text-micro text-[var(--text-tertiary)] uppercase">
                    {t("channelsHeading")}
                  </div>
                  <div className="space-y-0.5">
                    {snapshot.channels
                      .filter((c) => !c.hiddenFromSidebar)
                      .map((chan) => {
                        const active = activeSection === "chat" && selectedChannel?.id === chan.id;
                        return (
                          <button
                            key={chan.id}
                            type="button"
                            onClick={() => selectChannel(chan.id)}
                            className={`w-full h-7 px-2.5 rounded-[var(--radius-sm)] flex items-center justify-between gap-2 text-body-sm cursor-pointer ${
                              active
                                ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                                : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)]"
                            }`}
                          >
                            <span className="truncate">{chan.name || chan.id}</span>
                            {chan.kind === "group" && (
                              <Badge tone="neutral" size="sm">
                                Group
                              </Badge>
                            )}
                          </button>
                        );
                      })}
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* Bottom Space Capsule & Settings Menu */}
          <div className="pt-2 border-t border-[var(--border-hairline)] flex items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => setActiveSection("settings")}
              className="flex-1 min-w-0 px-2.5 py-1.5 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] hover:bg-[var(--bg-surface-hover)] border border-[var(--border-hairline)] flex items-center gap-2 text-left cursor-pointer transition-colors"
            >
              <StatusDot tone={enterprisePaused ? "danger" : "success"} pulse={!enterprisePaused} />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                    {isEnterprise
                      ? snapshot?.spaceContext.enterpriseName ||
                        session?.enterpriseName ||
                        t("enterpriseSpace")
                      : session?.user?.displayName || session?.user?.username || t("personalSpace")}
                  </span>
                  {isEnterprise && (
                    <Badge tone="enterprise" size="sm">
                      Enterprise
                    </Badge>
                  )}
                </div>
                <div className="text-micro text-[var(--text-tertiary)] truncate tabular-nums">
                  {enterprisePaused
                    ? t("disconnected")
                    : `${t("cursorLabel")} #${cursor}`}
                </div>
              </div>
            </button>

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <IconButton label={t("navSettings")} size="md">
                  <SlidersHorizontal strokeWidth={1.75} />
                </IconButton>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" side="top">
                <DropdownMenuLabel>{t("navSettings")}</DropdownMenuLabel>
                <DropdownMenuItem
                  icon={<Settings strokeWidth={1.75} />}
                  onSelect={() => setActiveSection("settings")}
                >
                  {t("navSettings")}
                </DropdownMenuItem>
                <DropdownMenuItem
                  icon={<RefreshCw strokeWidth={1.75} />}
                  onSelect={() => void refreshSnapshot()}
                >
                  {t("refreshSnapshot")}
                </DropdownMenuItem>
                {isEnterprise && session?.mode === "demo" && (
                  <DropdownMenuItem
                    icon={enterprisePaused ? <Wifi strokeWidth={1.75} /> : <WifiOff strokeWidth={1.75} />}
                    onSelect={() => setEnterprisePaused(!enterprisePaused)}
                  >
                    {enterprisePaused
                      ? t("enterpriseRestoreConnect")
                      : t("enterpriseSimulateDisconnect")}
                  </DropdownMenuItem>
                )}
                {onOpenShowcase && (
                  <DropdownMenuItem
                    icon={<Palette strokeWidth={1.75} />}
                    onSelect={onOpenShowcase}
                  >
                    {t("openShowcase")}
                  </DropdownMenuItem>
                )}
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  danger
                  icon={<LogOut strokeWidth={1.75} />}
                  onSelect={() => void signOut()}
                >
                  {t("signOut")}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </aside>
      )}

      {/* Main Floating Rounded Canvas Card */}
      <section className="flex-1 min-w-0 bs-canvas-card flex flex-col">
        {/* Top bar */}
        <header
          data-tauri-drag-region={desktopHost ? "" : undefined}
          className="h-12 shrink-0 px-4 border-b border-[var(--border-hairline)] flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-2.5 min-w-0">
            {sidebarCollapsed && (
              <IconButton label="Expand sidebar" size="sm" onClick={() => setSidebarCollapsed(false)}>
                <PanelLeft strokeWidth={1.75} />
              </IconButton>
            )}
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)] truncate">
                {activeSection === "chat"
                  ? selectedBot?.name || selectedChannel?.name || t("navChat")
                  : activeSection === "settings"
                    ? t("navSettings")
                    : navItems.find((n) => n.id === activeSection)?.label || t("appName")}
              </div>
              <div className="text-micro text-[var(--text-tertiary)] truncate">
                {session?.serverUrl || t("chatHeaderSub")}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <Badge tone={streamTone} dot pulse={transport === "sse" && !enterprisePaused}>
              {t("syncStreamLabel")}: {enterprisePaused ? t("disconnected") : transport.toUpperCase()} · #{cursor}
            </Badge>
            <IconButton label={t("searchPlaceholder")} size="sm" onClick={() => setSearchOpen(true)}>
              <Search strokeWidth={1.75} />
            </IconButton>
            <IconButton
              label={t("activityPanelTitle")}
              size="sm"
              onClick={() => setInspectorOpen(!inspectorOpen)}
            >
              <PanelRight strokeWidth={1.75} />
            </IconButton>
          </div>
        </header>

        {/* Enterprise Fail-Closed Outage Banner */}
        {isEnterprise && enterprisePaused && (
          <div className="px-4 pt-3">
            <Banner
              tone="danger"
              heading={t("enterprisePausedTitle")}
              icon={<AlertTriangle strokeWidth={1.75} />}
              action={
                <Button
                  variant="secondary"
                  size="xs"
                  onClick={() => {
                    if (session?.mode === "demo") {
                      setEnterprisePaused(false);
                    } else {
                      void refreshSnapshot();
                    }
                  }}
                >
                  {t("enterpriseRetryBtn")}
                </Button>
              }
            >
              {t("enterprisePausedDesc")}
            </Banner>
          </div>
        )}

        {/* Section Body */}
        {activeSection === "settings" ? (
          <div className="flex-1 overflow-y-auto p-6">
            <div className="max-w-[680px] mx-auto space-y-5">
              <Card className="p-5 space-y-4">
                <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsGeneralTitle")}</h2>
                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">Appearance</span>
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
                </div>
                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">Accent</span>
                  <SegmentedControl<AccentColor>
                    ariaLabel="Accent"
                    size="xs"
                    value={accent}
                    onChange={onChangeAccent}
                    options={[
                      { value: "black", label: "Black" },
                      { value: "blue", label: "Blue" },
                      { value: "purple", label: "Purple" },
                      { value: "green", label: "Green" },
                    ]}
                  />
                </div>
                {!isHostedWeb && (
                  <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                    <span className="text-body-sm text-[var(--text-secondary)]">
                      {t("glassLiquid")} ({glassBackend})
                    </span>
                    <SegmentedControl<"liquid" | "solid">
                      ariaLabel="Glass mode"
                      size="xs"
                      value={glassDisabled ? "solid" : "liquid"}
                      onChange={(m) => onToggleGlassDisabled(m === "solid")}
                      options={[
                        { value: "liquid", label: t("glassLiquid"), icon: <Droplets strokeWidth={1.75} /> },
                        { value: "solid", label: t("glassSolid"), icon: <Square strokeWidth={1.75} /> },
                      ]}
                    />
                  </div>
                )}
                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">Language</span>
                  <SegmentedControl<Locale>
                    ariaLabel="Language"
                    size="xs"
                    value={locale}
                    onChange={onChangeLocale}
                    options={[
                      { value: "zh-CN", label: "中文" },
                      { value: "en-US", label: "EN" },
                    ]}
                  />
                </div>
              </Card>

              {/* Enterprise Space Model Isolation Guard:
                  ZERO model provider configuration UI rendered in enterprise mode! */}
              {isEnterprise ? (
                <Card accentStripe="enterprise" className="p-5 space-y-3" data-testid="enterprise-readonly-usage">
                  <div className="flex items-center justify-between gap-2">
                    <h2 className="text-h2 text-[var(--text-primary)]">
                      {t("settingsEnterpriseUsageTitle")}
                    </h2>
                    <Badge tone="enterprise">Read-Only</Badge>
                  </div>
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("settingsEnterpriseUsageDesc")}
                  </p>
                  <div className="grid grid-cols-2 gap-3 pt-1">
                    <div className="p-3 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
                      <div className="text-caption text-[var(--text-secondary)]">
                        Token Usage ({t("usageStatusSyncing")})
                      </div>
                      <div className="mt-1 text-display text-[var(--text-tertiary)]">
                        {t("usageUnknown")}
                      </div>
                    </div>
                    <div className="p-3 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
                      <div className="text-caption text-[var(--text-secondary)]">Policy State</div>
                      <div className="mt-1 text-h2 text-[var(--text-primary)]">
                        {snapshot?.spaceContext.policyState || "active"}
                      </div>
                    </div>
                  </div>
                </Card>
              ) : (
                <Card className="p-5 space-y-2" data-testid="personal-model-settings">
                  <h2 className="text-h2 text-[var(--text-primary)]">
                    {t("settingsModelPersonalTitle")}
                  </h2>
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("settingsModelPersonalDesc")}
                  </p>
                </Card>
              )}
            </div>
          </div>
        ) : activeSection === "chat" ? (
          <>
            <div className="flex-1 overflow-y-auto px-6 py-5">
              <div className="max-w-[760px] mx-auto space-y-4">
                {selectedBot ? (
                  <Card className="p-5 space-y-3">
                    <div className="flex items-center justify-between gap-2">
                      <div className="text-h2 text-[var(--text-primary)]">{selectedBot.name}</div>
                      <Badge tone={selectedBot.status === "running" ? "success" : "neutral"} dot>
                        {selectedBot.status}
                      </Badge>
                    </div>
                    <p className="text-body text-[var(--text-primary)]">
                      {latestChannelMessage?.content || selectedBot.description || t("emptyBotsDesc")}
                    </p>
                    <div className="text-micro text-[var(--text-tertiary)] tabular-nums">
                      {selectedChannel?.name || selectedBot.id} · {t("cursorLabel")} #{cursor}
                    </div>
                  </Card>
                ) : (
                  <Card className="p-6 text-center space-y-2">
                    <h2 className="text-h2 text-[var(--text-primary)]">{t("emptyBots")}</h2>
                    <p className="text-body-sm text-[var(--text-secondary)]">{t("emptyBotsDesc")}</p>
                  </Card>
                )}
              </div>
            </div>

            {/* Bottom Floating CSS Frosted Glass Composer */}
            <div className="px-5 pb-4 pt-2">
              <div className="max-w-[760px] mx-auto space-y-1.5">
                <div className="bs-glass-floating rounded-[var(--radius-composer)] px-3.5 py-2 flex items-center gap-2">
                  <input
                    value={composerDraft}
                    onChange={(e) => setComposerDraft(e.target.value)}
                    disabled={enterprisePaused}
                    placeholder={
                      enterprisePaused
                        ? t("composerEnterprisePausedPlaceholder")
                        : t("composerPlaceholder")
                    }
                    className="flex-1 min-w-0 bg-transparent text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none disabled:cursor-not-allowed"
                  />
                  <IconButton
                    label={t("sendBtn")}
                    variant="primary"
                    size="md"
                    pill
                    disabled={enterprisePaused || !composerDraft.trim()}
                    onClick={() => setComposerDraft("")}
                  >
                    <ArrowUp strokeWidth={2} />
                  </IconButton>
                </div>
                <div className="text-center text-micro text-[var(--text-tertiary)]">
                  {t("composerPhaseHint")}
                </div>
              </div>
            </div>
          </>
        ) : (
          <div className="flex-1 flex items-center justify-center p-6">
            <Card className="max-w-[460px] p-6 text-center space-y-2">
              <h2 className="text-h2 text-[var(--text-primary)]">
                {navItems.find((n) => n.id === activeSection)?.label}
              </h2>
              <p className="text-body-sm text-[var(--text-secondary)]">
                {t("sectionReadyInNextTask")}
              </p>
            </Card>
          </div>
        )}
      </section>

      {/* Right-side Live Activity & Event Stream Inspector */}
      {inspectorOpen && (
        <aside className="hidden xl:flex w-[320px] shrink-0 bs-canvas-card flex-col">
          <div className="h-12 px-4 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2">
            <span className="flex items-center gap-2 text-h3 text-[var(--text-primary)]">
              <Activity className="w-4 h-4 text-[var(--text-secondary)]" strokeWidth={1.75} />
              {t("activityPanelTitle")}
            </span>
            <div className="flex items-center gap-1.5">
              <Badge tone="success" size="sm">
                {t("runningTasksLabel")} {activity?.runningCount ?? snapshot?.activeRuns.length ?? 0}
              </Badge>
              <Badge tone="warning" size="sm">
                {t("needsMeLabel")} {activity?.needsMeCount ?? 0}
              </Badge>
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-3.5 space-y-3">
            {activity && activity.items.length > 0 ? (
              <div className="space-y-2">
                {activity.items.map((item) => (
                  <div
                    key={item.id}
                    className="p-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-caption font-medium text-[var(--text-primary)] truncate">
                        {item.botName || t("appName")}
                      </span>
                      <Badge
                        tone={item.status === "needs_approval" ? "warning" : "info"}
                        size="sm"
                        dot
                      >
                        {item.status}
                      </Badge>
                    </div>
                    <p className="text-body-sm text-[var(--text-secondary)]">{item.title}</p>
                  </div>
                ))}
              </div>
            ) : (
              <div className="p-4 text-center text-caption text-[var(--text-tertiary)]">
                {t("noActiveTasks")}
              </div>
            )}

            {recentEvents.length > 0 && (
              <div className="pt-2 border-t border-[var(--border-hairline)] space-y-1.5">
                <div className="text-micro text-[var(--text-tertiary)] uppercase">
                  {t("syncStreamLabel")}
                </div>
                {recentEvents.slice(0, 6).map((ev) => (
                  <div
                    key={`${ev.sequence}-${ev.topic}`}
                    className="text-caption font-mono text-[var(--text-secondary)] truncate tabular-nums"
                  >
                    #{ev.sequence} {ev.topic}
                  </div>
                ))}
              </div>
            )}
          </div>
        </aside>
      )}

      {/* Global Cmd+K Search Modal */}
      <Modal
        open={searchOpen}
        onOpenChange={setSearchOpen}
        title={t("searchPlaceholder")}
        maxWidthClass="max-w-[540px]"
      >
        <form onSubmit={handleSearchSubmit} className="space-y-3">
          <SearchInput
            value={searchQuery}
            onChange={(e) => {
              const val = e.target.value;
              setSearchQuery(val);
              void runSearch(val);
            }}
            placeholder={t("searchEmptyPrompt")}
            autoFocus
            shortcutHint="↵"
          />
          <div className="max-h-[300px] overflow-y-auto space-y-1.5">
            {searching ? (
              <div className="py-6 text-center text-caption text-[var(--text-tertiary)]">
                {t("loading")}
              </div>
            ) : searchHits.length > 0 ? (
              searchHits.map((hit) => (
                <button
                  key={hit.id}
                  type="button"
                  onClick={() => {
                    if (hit.botId) selectBot(hit.botId);
                    else if (hit.channelId) selectChannel(hit.channelId);
                    setSearchOpen(false);
                  }}
                  className="w-full text-left p-2.5 rounded-[var(--radius-md)] hover:bg-[var(--bg-surface-hover)] border border-[var(--border-hairline)] cursor-pointer transition-colors"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                      {hit.title}
                    </span>
                    <Badge tone="neutral" size="sm">
                      {hit.kind}
                    </Badge>
                  </div>
                  <p className="mt-0.5 text-caption text-[var(--text-secondary)] truncate">
                    {hit.snippet}
                  </p>
                </button>
              ))
            ) : (
              <div className="py-6 text-center text-caption text-[var(--text-tertiary)]">
                {searchQuery.trim() ? t("searchNoHits") : t("searchEmptyPrompt")}
              </div>
            )}
          </div>
        </form>
      </Modal>
    </div>
  );
}
