import type { AppMessageKey } from "./zh-CN";

export const EN_US: Record<AppMessageKey, string> = {
  // Brand & common
  appName: "BotSeat",
  tagline: "Lightweight Personal & Enterprise AI Agent Workspace",
  loading: "Loading...",
  retry: "Retry",
  cancel: "Cancel",
  close: "Close",
  back: "Back",
  signOut: "Sign Out",
  switchServer: "Switch Server",
  openShowcase: "UI Showcase (Dev)",
  backToApp: "Back to App",
  demoBadge: "Demo Mode",
  personalSpace: "Personal Space",
  enterpriseSpace: "Enterprise Space",
  connected: "Connected",
  reconnecting: "Reconnecting",
  disconnected: "Disconnected",

  // Welcome & Sign-in flow
  welcomeTitle: "Connect to Your BotSeat Workspace",
  welcomeSubtitle:
    "Personal spaces connect to a standalone BotSeat Server; enterprise spaces connect via BotSeat Hub.",
  hostedWebLoginTitle: "Sign In to Workspace",
  hostedWebLoginSubtitle:
    "Same-origin server is automatically locked for Hosted Web mode.",
  entryConnectServer: "Connect to Existing Server",
  entryConnectServerDesc:
    "Enter your self-hosted server URL, or check 'Connect to Enterprise' for BotSeat Hub.",
  entryLocalDeploy: "Deploy on This Computer",
  entryLocalDeployDesc:
    "One-click setup via the standalone botseat CLI (zero-sandbox / Docker / cloud sandbox, coming in Phase 5).",
  entryLocalDeployTag: "Phase 5",
  entryDemoMode: "Enter Demo Preview Mode",
  entryDemoModeDesc:
    "Explore the Liquid Glass workspace and enterprise fail-closed guards offline without a backend.",
  demoEnterpriseBtn: "Try Enterprise Demo",
  demoPersonalBtn: "Try Personal Demo",

  serverUrlLabel: "Server URL",
  serverUrlPlaceholder: "http://127.0.0.1:8787 or https://botseat.example.com",
  serverUrlHint: "Supports loopback, LAN HTTP, or reverse-proxied HTTPS endpoints.",
  connectToEnterpriseLabel: "Connect to Enterprise (BotSeat Hub)",
  connectToEnterpriseHint:
    "Enforces enterprise-only endpoints, hides all model settings, and pauses safely without falling back to personal servers.",
  probeServerBtn: "Connect & Continue",
  probingServer: "Probing server...",
  serverSpaceMismatchEnterprise:
    "Target server is a Personal instance, but 'Connect to Enterprise' is checked. Verify your Hub URL or uncheck it.",
  serverSpaceMismatchPersonal:
    "Target server is an Enterprise space. Please check 'Connect to Enterprise' to proceed.",
  serverUnreachable: "Unable to reach the server. Verify the URL and ensure the service is running.",

  usernameLabel: "Username",
  usernamePlaceholder: "Enter username",
  passwordLabel: "Password",
  passwordPlaceholder: "Enter password",
  signInBtn: "Sign In",
  signingIn: "Signing in...",
  authDisabledAutoHint: "Authentication is disabled on this server; entering workspace...",
  invalidCredentials: "Invalid username or password. Please try again.",

  // Enterprise Fail-Closed guard
  enterprisePausedTitle: "Enterprise Space Connection Paused",
  enterprisePausedDesc:
    "BotSeat Hub is currently unreachable. Affected tasks are safely halted and will never fall back to personal servers or personal models.",
  enterpriseRetryBtn: "Reconnect Enterprise Hub",
  enterpriseSimulateDisconnect: "Simulate Hub Outage",
  enterpriseRestoreConnect: "Restore Hub Link",
  enterpriseModelHiddenNotice:
    "Models and keys are centrally managed by BotSeat Hub: all model provider and custom model controls are hidden, showing only your read-only token usage.",

  // Workspace chrome & navigation
  searchPlaceholder: "Search chats, bots, or files",
  searchEmptyPrompt: "Type keywords to search messages, bots, and library files...",
  searchNoHits: "No matching results found",
  navChat: "Conversations",
  navOutcomes: "Outcomes",
  navInbox: "Decision Inbox",
  navRoutines: "Routines",
  navLibrary: "Library",
  navPlugins: "Plugins",
  navSettings: "Settings",
  myBotsHeading: "My Bots",
  channelsHeading: "Channels",
  emptyBots: "No active bots in this space yet",
  emptyBotsDesc: "Once connected to a live server with bots, SSE syncs them here in real time.",
  syncStreamLabel: "Event Stream",
  cursorLabel: "Cursor",
  refreshSnapshot: "Refresh Snapshot",
  activityPanelTitle: "Activity Panel",
  runningTasksLabel: "Running",
  needsMeLabel: "Needs Me",
  noActiveTasks: "No active runs or pending approvals right now",
  appearanceLight: "Ceramic Light",
  appearanceDark: "Obsidian Dark",
  glassLiquid: "Liquid Glass",
  glassSolid: "Solid Fallback",

  // Workspace view bodies
  chatHeaderSub: "Live state synchronized with server",
  composerPlaceholder: "Write a message, or press ⌘K to search...",
  composerEnterprisePausedPlaceholder: "Enterprise Hub disconnected — sending is safely paused...",
  composerPhaseHint: "Message sending and multi-bot relay cards connect to live streams in Task 2.2",
  sendBtn: "Send",
  sectionReadyInNextTask:
    "This view is wired to the unified space and event stream shell; full workflows arrive in Tasks 2.2 / 2.3.",
  settingsGeneralTitle: "Appearance, Liquid Glass & Space Policy",
  settingsModelPersonalTitle: "Model Providers (Personal Space Only)",
  settingsModelPersonalDesc:
    "Configure 38 built-in presets or custom model providers in personal space (full editor in Task 2.3).",
  settingsEnterpriseUsageTitle: "Your Enterprise Read-Only Token Usage",
  settingsEnterpriseUsageDesc:
    "Enterprise spaces hide all model configuration and display only your read-only usage (unavailable data strictly renders 'Unknown').",
  usageUnknown: "Unknown",
  usageStatusSyncing: "Syncing",
};
