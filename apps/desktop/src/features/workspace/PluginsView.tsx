import { useOptionalWorkspace } from "../../stores/workspace";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FormEvent,
  type ReactNode,
} from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  Blocks,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  Globe,
  HelpCircle,
  LayoutGrid,
  Lock,
  Hammer,
  PackageCheck,
  Pencil,
  Plus,
  Search,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Wand2,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  IconButton,
  Input,
  Modal,
  SearchInput,
  SegmentedControl,
  Select,
  Spinner,
  Switch,
  Textarea,
  Tooltip,
  type BadgeTone,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  ConnectComposioInput,
  ConnectPipedreamInput,
  DingTalkStatus,
  ManagedCatalogConfigUpdate,
  ManagedCatalogConfigView,
  OnlineDirectoryApp,
  OpenApiAuthConfigInput,
  OpenApiImportOptions,
  PipedreamAppSummary,
  PluginCategoryId,
  PluginConnection,
  PluginConnectionState,
  PluginItem,
  PluginSkillSummary,
  PluginSourceView,
} from "../../lib/types";
import { PLUGIN_CATEGORIES, categoryMeta } from "../plugins/pluginCategories";
import { builtinPluginIcon } from "../plugins/pluginIcons";
import { ConnectionPanel } from "../plugins/ConnectionPanel";
import {
  DingTalkWorkspacePanel,
  getCachedDingTalkStatus,
  setCachedDingTalkStatus,
} from "../plugins/DingTalkWorkspacePanel";
import { PluginToastContext, usePluginToast } from "../plugins/PluginToast";
import { PluginDevPage } from "../plugins/PluginDevPage";
import { PluginSourcesPanel } from "../plugins/PluginSourcesPanel";
import {
  formatOnlineCount,
  isOnlineStatsCapped,
  OnlineMarketDesc,
  useOnlineDirectoryStats,
} from "../plugins/OnlineMarketStats";
import {
  DetailAccordion,
  DetailInfoCard,
  DetailSection,
  DetailSteps,
} from "../plugins/DetailBlocks";
import { createEnterpriseClient } from "../enterprise/client";
import { SkillsPanel } from "../enterprise/SkillsPanel";
import { useEntT } from "../enterprise/shared";

export type PluginCenterView =
  | "featured"
  | "all"
  | "skill-market"
  | "explore"
  | "installed"
  | "skills"
  | "develop"
  | "sources"
  | `category:${PluginCategoryId}`;

export interface PluginsViewProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  authScope?: string;
  locale?: Locale;
  isEnterprise: boolean;
  enterprisePaused: boolean;
  bots?: BotSummary[];
  initialView?: PluginCenterView;
  /** Whether to show the developer "Develop plugins" page (defaults to `import.meta.env.DEV`; hidden in release packages). */
  showDevelopPlugins?: boolean;
  /** Close handler when rendered inside `PluginCenterModal`. */
  onClose?: () => void;
  /** Called after enterprise skill install/uninstall so the parent shell can refresh state. */
  onChanged?: () => void;
  /** Fill main Bot chat composer with a usage tip prompt (without auto-sending). */
  onUseRecipe?: (prompt: string) => void;
}

export interface PluginCenterModalProps extends Omit<PluginsViewProps, "onClose"> {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

type SkillScope = "all" | "enterprise" | "shared" | "bot" | "plugin";

const isEnterpriseSkill = (skill: PluginSkillSummary): boolean =>
  Boolean(skill.sourcePluginId?.startsWith("enterprise_skill:"));

const enterpriseSkillAssetKeyOf = (skill: PluginSkillSummary): string | null =>
  skill.sourcePluginId?.startsWith("enterprise_skill:")
    ? skill.sourcePluginId.slice("enterprise_skill:".length)
    : null;

const skillScopeOf = (skill: PluginSkillSummary): Exclude<SkillScope, "all"> =>
  isEnterpriseSkill(skill)
    ? "enterprise"
    : skill.sourcePluginId
      ? "plugin"
      : skill.botId
        ? "bot"
        : "shared";

const ATTENTION_STATES = new Set(["needs_auth", "error", "revoked"]);
const CONNECTION_STATUS_PRIORITY: readonly PluginConnectionState[] = [
  "ready",
  "needs_auth",
  "error",
  "revoked",
  "disconnected",
];

function aggregatePluginConnectionStatus(
  connections: readonly PluginConnection[],
): PluginConnectionState | null {
  return (
    CONNECTION_STATUS_PRIORITY.find((st) => connections.some((c) => c.status === st)) ?? null
  );
}
const FEATURED_RECOMMENDATION_COUNT = 6;

/** Sample up to `count` unique plugin IDs uniformly at random (Fisher-Yates partial shuffle). */
export function pickRandomPluginIds(
  items: readonly PluginItem[],
  count = FEATURED_RECOMMENDATION_COUNT,
  random: () => number = Math.random,
): string[] {
  const ids = items.map((p) => p.id);
  const limit = Math.min(count, ids.length);
  for (let i = 0; i < limit; i += 1) {
    const offset = Math.min(ids.length - 1 - i, Math.floor(random() * (ids.length - i)));
    const j = i + Math.max(0, offset);
    const tmp = ids[i];
    ids[i] = ids[j];
    ids[j] = tmp;
  }
  return ids.slice(0, limit);
}

function isThirdPartyPlugin(plugin: PluginItem): boolean {
  if (typeof plugin.thirdParty === "boolean") return plugin.thirdParty;
  if (plugin.source !== "marketplace") return true;
  if (plugin.author && plugin.author.trim().toLowerCase() !== "botseat") return true;
  return false;
}

function formatThirdPartyDescription(
  rawDesc: string,
  thirdParty: boolean,
  locale: Locale,
  author?: string | null,
): string {
  const trimmed = rawDesc.trim();
  if (!thirdParty) return trimmed;
  const declared = translate(locale, "pcThirdPartyDeclared");
  const alreadyDeclared =
    trimmed.startsWith("第三方插件") ||
    trimmed.toLowerCase().startsWith("third-party plugin");
  if (alreadyDeclared) return trimmed;
  const authorLabel =
    author && author.trim() && author.trim().toLowerCase() !== "botseat"
      ? locale === "zh-CN"
        ? `（${author.trim()}）`
        : ` (${author.trim()})`
      : "";
  return trimmed ? `${declared}${authorLabel} · ${trimmed}` : `${declared}${authorLabel}`;
}

/**
 * Plugin Center: a two-column browser (rail of fixed categories + "My" library,
 * scrollable content) with a slide-over detail panel. Mountable inline for tests;
 * `PluginCenterModal` wraps it in the floating dialog.
 */
export function PluginsView({
  api,
  bridge = hostBridge,
  authScope = "personal",
  locale = "zh-CN",
  isEnterprise,
  enterprisePaused,
  bots = [],
  initialView = "featured",
  showDevelopPlugins = import.meta.env.DEV,
  onClose,
  onChanged,
  onUseRecipe,
}: PluginsViewProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const entT = useEntT(locale);
  const enterpriseClient = useMemo(
    () => (isEnterprise && api ? createEnterpriseClient(api) : null),
    [api, isEnterprise],
  );
  const { showToast, dismissToast, toastPortal, contextValue } = usePluginToast(locale);
  const [view, setView] = useState<PluginCenterView>(initialView);
  useEffect(() => {
    setView(initialView);
  }, [initialView]);
  useEffect(() => {
    if (view === "skill-market" && !isEnterprise) {
      setView("featured");
    }
  }, [isEnterprise, view]);
  const [query, setQuery] = useState("");
  const [plugins, setPlugins] = useState<PluginItem[] | null>(null);
  const [featuredIds, setFeaturedIds] = useState<string[]>([]);
  const [allowCustomSources, setAllowCustomSources] = useState<boolean | undefined>(undefined);
  const [allowCustomMcp, setAllowCustomMcp] = useState<boolean | undefined>(undefined);
  const [policyStatus, setPolicyStatus] = useState<"synced" | "unavailable" | undefined>(undefined);
  const [skills, setSkills] = useState<PluginSkillSummary[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [detailId, setDetailId] = useState<string | null>(null);
  const [focusSetup, setFocusSetup] = useState(false);
  const [skillEditor, setSkillEditor] = useState<PluginSkillSummary | "new" | null>(null);
  const [customMcpOpen, setCustomMcpOpen] = useState(false);

  const canExploreOnline = Boolean(api?.getOnlineDirectory) && (!isEnterprise || allowCustomSources === true);
  const canAddCustomMcp = !isEnterprise || allowCustomMcp === true;
  const canManageSources = !isEnterprise || allowCustomSources === true;
  const canOpenConnectorSettings = canAddCustomMcp || canManageSources;

  // App-first Online Market state
  const [onlineQuery, setOnlineQuery] = useState("");
  const [onlineAppliedQuery, setOnlineAppliedQuery] = useState("");
  const [onlineItems, setOnlineItems] = useState<OnlineDirectoryApp[]>([]);
  const [onlineNextCursor, setOnlineNextCursor] = useState<string | null>(null);
  const [onlineHasMore, setOnlineHasMore] = useState(false);
  const [onlineLoading, setOnlineLoading] = useState(false);
  const [onlineAppending, setOnlineAppending] = useState(false);
  const [onlineError, setOnlineError] = useState<string | null>(null);
  // Set once the first request settles, so an empty result is not mistaken for "never loaded".
  const [onlineLoaded, setOnlineLoaded] = useState(false);
  // Sources that failed while others still returned results (e.g. registry unreachable).
  const [onlineFailedSources, setOnlineFailedSources] = useState<string[]>([]);
  const [onlineSelected, setOnlineSelected] = useState<OnlineDirectoryApp | null>(null);
  // Third-party GitHub `botseat-plugin` community plugins surfaced directly inside "BotSeat Plugins".
  const [communityPlugins, setCommunityPlugins] = useState<OnlineDirectoryApp[]>([]);
  // Cached app count of the online market (server refreshes it daily).
  // Spec 014 (H5): Do NOT probe public online directory stats when enterprise disables online sources.
  const onlineStats = useOnlineDirectoryStats(
    canExploreOnline && api?.getOnlineDirectoryStats ? api : null,
  );
  const onlineReqSeqRef = useRef(0);

  const communityLoadedApiRef = useRef<WorkspaceApi | null>(null);
  const loadCommunityPlugins = useCallback(async () => {
    if (!canExploreOnline || !api?.getOnlineDirectory) {
      setCommunityPlugins([]);
      communityLoadedApiRef.current = null;
      return;
    }
    if (view === "explore" || communityLoadedApiRef.current === api) {
      return;
    }
    communityLoadedApiRef.current = api;
    try {
      const page = await api.getOnlineDirectory({
        source: "github_community",
        limit: 30,
      });
      setCommunityPlugins(page.items.filter((item) => item.source === "github_community"));
    } catch {
      communityLoadedApiRef.current = null;
      // Community discovery is best-effort and must never block official plugins.
    }
  }, [api, canExploreOnline, view]);

  const loadOnlineDirectory = useCallback(
    async (q: string, cursor?: string, append = false) => {
      if (!api?.getOnlineDirectory) return;
      const reqId = ++onlineReqSeqRef.current;
      setOnlineLoading(true);
      setOnlineAppending(append);
      setOnlineError(null);
      try {
        const page = await api.getOnlineDirectory({
          q: q.trim() || undefined,
          cursor,
          limit: 24,
        });
        if (reqId !== onlineReqSeqRef.current) return;
        setOnlineItems((prev) => {
          if (!append) return page.items;
          const seen = new Set(prev.map((i) => i.id));
          return [...prev, ...page.items.filter((i) => !seen.has(i.id))];
        });
        setOnlineNextCursor(page.nextCursor);
        setOnlineHasMore(page.hasMore);
        setOnlineFailedSources(page.failedSources ?? []);
        setOnlineAppliedQuery(q.trim());
      } catch (err) {
        if (reqId !== onlineReqSeqRef.current) return;
        setOnlineError(err instanceof Error ? err.message : String(err));
      } finally {
        if (reqId === onlineReqSeqRef.current) {
          setOnlineLoading(false);
          setOnlineAppending(false);
          setOnlineLoaded(true);
        }
      }
    },
    [api],
  );

  // Initial load only. Gating on `onlineItems.length === 0` alone would refetch forever
  // whenever a search legitimately returns no results.
  useEffect(() => {
    if (view === "explore" && !canExploreOnline) {
      setView("featured");
      return;
    }
    if (view === "explore" && canExploreOnline && !onlineLoaded && !onlineLoading) {
      void loadOnlineDirectory(onlineQuery);
    }
  }, [view, canExploreOnline, onlineLoaded, onlineLoading, onlineQuery, loadOnlineDirectory]);

  const applyDingTalkStatus = useCallback(
    (items: PluginItem[], status: DingTalkStatus | null): PluginItem[] => {
      if (!status) return items;
      const isConnected = status.connection === "connected";
      let changed = false;
      const next = items.map((p) => {
        if (p.id !== "dingtalk-workspace" || !p.installed) return p;
        const nextConnectionStatus: PluginItem["connectionStatus"] = isConnected ? "ready" : null;
        if (p.connectionStatus === nextConnectionStatus && p.connected === isConnected) {
          return p;
        }
        changed = true;
        return {
          ...p,
          connected: isConnected,
          connectionStatus: nextConnectionStatus,
        };
      });
      return changed ? next : items;
    },
    [],
  );

  const handleDingTalkStatusChange = useCallback(
    (status: DingTalkStatus) => {
      setPlugins((prev) => (prev ? applyDingTalkStatus(prev, status) : prev));
    },
    [applyDingTalkStatus],
  );

  const handleConnectionsSync = useCallback(
    (pluginId: string, conns: PluginConnection[]) => {
      setPlugins((prev) => {
        if (!prev) return prev;
        let changed = false;
        const next = prev.map((p) => {
          if (p.id !== pluginId || !p.installed) return p;
          if (pluginId === "dingtalk-workspace" && conns.length === 0) {
            return p;
          }
          const nextStatus = aggregatePluginConnectionStatus(conns);
          const nextConnected = nextStatus === "ready";
          const nextCount = conns.length;
          if (
            p.connectionStatus === nextStatus &&
            p.connected === nextConnected &&
            p.connectionCount === nextCount
          ) {
            return p;
          }
          changed = true;
          return {
            ...p,
            connectionStatus: nextStatus,
            connected: nextConnected,
            connectionCount: nextCount,
          };
        });
        return changed ? next : prev;
      });
    },
    [],
  );

  const dingTalkProbedApiRef = useRef<WorkspaceApi | null>(null);

  const reload = useCallback(async () => {
    if (!api) return;
    try {
      const [center, skillList] = await Promise.all([
        api.getPluginCenter(),
        api.listPluginSkills ? api.listPluginSkills() : Promise.resolve([]),
      ]);
      const cachedDt = getCachedDingTalkStatus(api);
      const nextPlugins = applyDingTalkStatus(center.plugins, cachedDt);
      const browsableNext = nextPlugins.filter((p) => !p.revokedByPolicy);
      setPlugins(nextPlugins);
      setFeaturedIds((prev) => {
        const validIds = new Set(browsableNext.map((p) => p.id));
        const kept = prev.filter((id) => validIds.has(id));
        const targetCount = Math.min(FEATURED_RECOMMENDATION_COUNT, browsableNext.length);
        if (kept.length >= targetCount) {
          return kept.slice(0, targetCount);
        }
        const keptSet = new Set(kept);
        const remaining = browsableNext.filter((p) => !keptSet.has(p.id));
        return [...kept, ...pickRandomPluginIds(remaining, targetCount - kept.length)];
      });
      setAllowCustomSources(center.allowCustomPluginSources);
      setAllowCustomMcp(center.allowCustomMcp);
      setPolicyStatus(center.policyStatus);
      setSkills(skillList);
      setLoadError(null);

      // Warm DWS status once if dingtalk-workspace is installed and neither server nor client
      // has a cached connected status yet, so the plugin badge updates without requiring the
      // user to open the detail panel first.
      const dtPlugin = nextPlugins.find((p) => p.id === "dingtalk-workspace" && p.installed);
      if (
        dtPlugin &&
        !dtPlugin.connected &&
        !cachedDt &&
        api.getDingTalkWorkspaceRuntime &&
        dingTalkProbedApiRef.current !== api
      ) {
        dingTalkProbedApiRef.current = api;
        void api
          .getDingTalkWorkspaceRuntime(false)
          .then((status) => {
            setCachedDingTalkStatus(api, status);
            setPlugins((prev) => (prev ? applyDingTalkStatus(prev, status) : prev));
          })
          .catch(() => {});
      }
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    }
  }, [api, applyDingTalkStatus]);

  const pluginEventSeq = useOptionalWorkspace()?.pluginEventSeq ?? 0;

  useEffect(() => {
    void reload();
    void loadCommunityPlugins();
  }, [reload, loadCommunityPlugins]);

  useEffect(() => {
    if (pluginEventSeq > 0) {
      void reload();
    }
  }, [pluginEventSeq, reload]);

  /** Run a mutation with a busy marker, then refresh everything. */
  const mutate = async (
    key: string,
    action: () => Promise<unknown>,
    allowWhenPaused = false,
  ) => {
    if (busy || (enterprisePaused && !allowWhenPaused)) return false;
    setBusy(key);
    dismissToast();
    try {
      await action();
      await reload();
      return true;
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      setBusy(null);
    }
  };

  const toggleInstall = async (plugin: PluginItem) => {
    if (!api) return;
    const installing = !plugin.installed;
    const allowPausedUninstall =
      !installing &&
      (plugin.canUninstall === true ||
        Boolean(plugin.revokedByPolicy) ||
        policyStatus === "unavailable");
    let updatedCenter: Awaited<ReturnType<WorkspaceApi["togglePluginInstall"]>> | null = null;
    const ok = await mutate(
      plugin.id,
      async () => {
        updatedCenter = await api.togglePluginInstall(plugin.id, installing);
      },
      allowPausedUninstall,
    );
    if (ok && installing) {
      let needsSetup = true;
      if (api.getPluginManagement) {
        try {
          const mgmt = await api.getPluginManagement();
          const inst = mgmt.installations.find((i) => i.pluginKey === plugin.id);
          const ownConns = mgmt.connections.filter((c) => c.pluginKey === plugin.id);
          const manifestFields = [
            ...(inst?.manifest.setupFields ?? []),
            ...(inst?.manifest.connectors.flatMap((c) => c.setupFields) ?? []),
          ];
          const hasAuthOrQr = (inst?.manifest.connectors ?? []).some(
            (c) => c.auth !== "none" || c.hasDeviceLink,
          );
          const isZeroConfig = Boolean(inst) && manifestFields.length === 0 && !hasAuthOrQr;
          if (isZeroConfig) {
            needsSetup = false;
            const pending = ownConns.find((c) => c.status === "disconnected");
            if (pending && api.connectPluginConnection) {
              await api.connectPluginConnection(pending.id);
              await reload();
            }
          }
        } catch {
          // Fall back to catalog summary if management inspection fails
          const updated = (updatedCenter as { plugins?: PluginItem[] } | null)?.plugins?.find(
            (p) => p.id === plugin.id,
          );
          needsSetup =
            updated?.connectionStatus !== "ready" &&
            !(updated?.connected && updated?.authKind === "none");
        }
      } else {
        const updated = (updatedCenter as { plugins?: PluginItem[] } | null)?.plugins?.find(
          (p) => p.id === plugin.id,
        );
        needsSetup =
          updated?.connectionStatus !== "ready" &&
          !(updated?.connected && updated?.authKind === "none");
      }
      if (needsSetup) {
        setDetailId(plugin.id);
        setFocusSetup(true);
      }
    }
  };

  const pluginName = (p: PluginItem) => (locale === "en-US" ? p.nameEn || p.name : p.name);
  const pluginDesc = (p: PluginItem) => {
    const raw = locale === "en-US" ? p.descriptionEn || p.description : p.description;
    return formatThirdPartyDescription(raw, isThirdPartyPlugin(p), locale, p.author);
  };

  const list = plugins ?? [];
  // Spec 014: Revoked plugins are hidden from browsing views (featured/all/categories/search)
  // and surfaced strictly in "Installed" with uninstall/disconnect cleanup preserved.
  const browsableList = list.filter((p) => !p.revokedByPolicy);
  const installedList = list.filter((p) => p.installed);
  const visibleCommunityPlugins = useMemo(() => {
    if (!canExploreOnline) return [];
    const knownKeys = new Set(list.map((p) => p.id.toLowerCase()));
    return communityPlugins.filter((app) => {
      if (app.installed) return false;
      if (app.appSlug && knownKeys.has(app.appSlug.toLowerCase())) return false;
      if (knownKeys.has(app.id.toLowerCase())) return false;
      return true;
    });
  }, [canExploreOnline, communityPlugins, list]);
  const botseatPluginsCount = browsableList.length + visibleCommunityPlugins.length;
  const countByCategory = useMemo(() => {
    const counts = new Map<PluginCategoryId, number>();
    for (const p of browsableList) {
      const c = p.category ?? "custom";
      counts.set(c, (counts.get(c) ?? 0) + 1);
    }
    return counts;
  }, [browsableList]);

  const normalizedQuery = query.trim().toLowerCase();
  const searching = normalizedQuery.length > 0;
  const matches = (...fields: (string | null | undefined)[]) =>
    fields.some((f) => f?.toLowerCase().includes(normalizedQuery));

  const detail = detailId ? list.find((p) => p.id === detailId) ?? null : null;
  const botName = (id: string | null | undefined) => bots.find((b) => b.id === id)?.name ?? id ?? "";

  const openDetail = (id: string, focus = false) => {
    setDetailId(id);
    setFocusSetup(focus);
  };

  const go = (next: PluginCenterView) => {
    setView(next);
    setQuery("");
    setDetailId(null);
    setFocusSetup(false);
    if (next === "featured" && plugins) {
      setFeaturedIds(pickRandomPluginIds(browsableList));
    }
    if (next === "installed") {
      void reload();
    }
  };

  // ---------------------------------------------------------------- header copy
  const heading = (() => {
    if (searching) return { title: t("pcResults"), desc: `“${query.trim()}”` };
    if (view === "featured") return { title: t("pcNavFeatured"), desc: t("pcFeaturedDesc") };
    if (view === "all") return { title: t("pcNavAll"), desc: t("pcAllDesc") };
    if (view === "skill-market") {
      return { title: t("pcNavSkillMarket"), desc: t("pcSkillMarketDesc") };
    }
    if (view === "explore") {
      return {
        title: t("pcNavExplore"),
        desc: <OnlineMarketDesc locale={locale} stats={onlineStats} />,
      };
    }
    if (view === "installed") return { title: t("pcNavInstalled"), desc: t("pcInstalledDesc") };
    if (view === "skills") return { title: t("pcNavSkills"), desc: t("pcSkillsDesc") };
    if (view === "develop") return { title: t("pcNavDevelop"), desc: t("pcDevelopDesc") };
    if (view === "sources") return { title: t("pcNavSources"), desc: t("pcSourcesDesc") };
    const meta = categoryMeta(view.slice("category:".length) as PluginCategoryId);
    return { title: t(meta.label), desc: t(meta.description) };
  })();

  // ---------------------------------------------------------------- shared renderers
  const renderCard = (p: PluginItem) => (
    <PluginCard
      key={p.id}
      plugin={p}
      name={pluginName(p)}
      description={pluginDesc(p)}
      locale={locale}
      busy={busy === p.id}
      disabled={enterprisePaused}
      onOpen={() => openDetail(p.id, false)}
      onInstall={() => void toggleInstall(p)}
    />
  );

  const renderGrid = (items: PluginItem[], empty: AppMessageKey) =>
    items.length ? (
      <div className="bs-plugin-grid">{items.map(renderCard)}</div>
    ) : (
      <EmptyState icon={<Blocks strokeWidth={1.6} />} title={t(empty)} />
    );

  const renderCommunityCard = (app: OnlineDirectoryApp) => {
    const title = onlineAppTitle(app);
    const desc = formatThirdPartyDescription(onlineAppDesc(app), true, locale);
    return (
      <div
        key={app.id}
        className="bs-plugin-card"
        role="button"
        tabIndex={0}
        aria-label={title}
        data-testid={`community-plugin-card-${app.id}`}
        onClick={() => setOnlineSelected(app)}
        onKeyDown={(e) => {
          if (e.target !== e.currentTarget) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            setOnlineSelected(app);
          }
        }}
      >
        <OnlineAppIcon app={app} thirdParty locale={locale} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5 min-w-0">
            <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
              {title}
            </span>
          </div>
          <p className="bs-plugin-desc">{desc}</p>
          <div className="bs-plugin-meta">
            <span>{t("pcThirdPartyDeclared")}</span>
            <span aria-hidden="true">·</span>
            <span>{onlineSourceLabel(app.source)}</span>
          </div>
        </div>
        <div className="shrink-0 self-center">
          <Button
            size="xs"
            variant="secondary"
            pill
            disabled={enterprisePaused}
            onClick={(e) => {
              e.stopPropagation();
              setOnlineSelected(app);
            }}
          >
            {t("pcInstall")}
          </Button>
        </div>
      </div>
    );
  };

  const renderSection = (title: string, items: PluginItem[], action?: ReactNode) =>
    items.length ? (
      <section className="bs-plugin-section" key={title}>
        <div className="bs-plugin-section-head">
          <h3>{title}</h3>
          {action}
        </div>
        <div className="bs-plugin-grid">{items.map(renderCard)}</div>
      </section>
    ) : null;

  // ---------------------------------------------------------------- views
  const renderBody = () => {
    if (!plugins) {
      return loadError ? (
        <Banner tone="danger" heading={t("pcLoadFailed")} action={
          <Button size="xs" variant="ghost" onClick={() => void reload()}>{t("retry")}</Button>
        }>
          {loadError}
        </Banner>
      ) : (
        <div className="flex justify-center py-16">
          <Spinner size={20} />
        </div>
      );
    }

    if (searching) {
      const found = browsableList.filter((p) =>
        matches(p.name, p.nameEn, p.description, p.descriptionEn, p.id),
      );
      const foundCommunity = visibleCommunityPlugins.filter((app) =>
        matches(app.title, app.titleZh, app.description, app.descriptionZh, app.id, app.appSlug),
      );
      const foundSkills = skills.filter((s) => matches(s.name, s.slug, s.description));
      const trimmedQ = query.trim();
      const jumpToOnlineSearch = () => {
        setView("explore");
        setQuery("");
        setOnlineQuery(trimmedQ);
        void loadOnlineDirectory(trimmedQ);
      };
      return (
        <>
          {found.length > 0 || foundCommunity.length > 0 ? (
            <div className="bs-plugin-grid">
              {found.map(renderCard)}
              {foundCommunity.map(renderCommunityCard)}
            </div>
          ) : (
            <EmptyState
              icon={<Blocks strokeWidth={1.6} />}
              title={t("pcEmptySearch")}
              action={
                canExploreOnline ? (
                  <Button
                    size="sm"
                    variant="primary"
                    leftIcon={<Globe className="h-3.5 w-3.5" />}
                    onClick={jumpToOnlineSearch}
                  >
                    {t("pcExploreSearchOnlineCta")} “{trimmedQ}”
                  </Button>
                ) : undefined
              }
            />
          )}
          {(found.length > 0 || foundCommunity.length > 0) && canExploreOnline && (
            <div className="mt-4 flex justify-center">
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<Globe className="h-3.5 w-3.5" />}
                onClick={jumpToOnlineSearch}
              >
                {t("pcExploreSearchOnlineCta")} “{trimmedQ}”
              </Button>
            </div>
          )}
          {foundSkills.length > 0 && (
            <section className="bs-plugin-section">
              <div className="bs-plugin-section-head">
                <h3>{t("pcSkillMatches")}</h3>
              </div>
              <div className="bs-settings-group">
                {foundSkills.map((s) => renderSkillRow(s))}
              </div>
            </section>
          )}
        </>
      );
    }

    if (view === "featured") {
      const byId = new Map(browsableList.map((p) => [p.id, p]));
      const featured = featuredIds
        .map((id) => byId.get(id))
        .filter((p): p is PluginItem => Boolean(p));
      const featuredIdSet = new Set(featured.map((p) => p.id));
      return (
        <>
          {featured.length > 0 && (
            <div className="bs-plugin-hero-grid">
              {featured.map((p) => (
                <FeaturedCard
                  key={p.id}
                  plugin={p}
                  name={pluginName(p)}
                  description={pluginDesc(p)}
                  locale={locale}
                  busy={busy === p.id}
                  disabled={enterprisePaused}
                  onOpen={() => openDetail(p.id, false)}
                  onInstall={() => void toggleInstall(p)}
                />
              ))}
            </div>
          )}
          {PLUGIN_CATEGORIES.map((c) => {
            const items = browsableList.filter(
              (p) => (p.category ?? "custom") === c.id && !featuredIdSet.has(p.id),
            );
            return renderSection(
              t(c.label),
              items.slice(0, 4),
              items.length > 4 ? (
                <button type="button" className="bs-plugin-link" onClick={() => go(`category:${c.id}`)}>
                  {t("pcSeeAll")}
                  <ChevronRight className="w-3.5 h-3.5" strokeWidth={1.75} />
                </button>
              ) : undefined,
            );
          })}
          {browsableList.length === 0 && (
            <EmptyState icon={<Blocks strokeWidth={1.6} />} title={t("pcEmptyCategory")} />
          )}
        </>
      );
    }

    if (view === "all") {
      const officialList = browsableList.filter((p) => !isThirdPartyPlugin(p));
      const installedThirdParty = browsableList.filter((p) => isThirdPartyPlugin(p));
      return (
        <>
          {PLUGIN_CATEGORIES.map((c) =>
            renderSection(
              t(c.label),
              officialList.filter((p) => (p.category ?? "custom") === c.id),
            ),
          )}
          {(installedThirdParty.length > 0 || visibleCommunityPlugins.length > 0) && (
            <section
              className="bs-plugin-section"
              key="third-party"
              data-testid="botseat-third-party-section"
            >
              <div className="bs-plugin-section-head">
                <h3>{t("pcThirdPartySectionTitle")}</h3>
              </div>
              <div className="bs-plugin-grid">
                {installedThirdParty.map(renderCard)}
                {visibleCommunityPlugins.map(renderCommunityCard)}
              </div>
            </section>
          )}
          {botseatPluginsCount === 0 && (
            <EmptyState icon={<Blocks strokeWidth={1.6} />} title={t("pcEmptyCategory")} />
          )}
        </>
      );
    }

    if (view === "skill-market") {
      return enterpriseClient ? (
        <>
          {enterprisePaused ? (
            <Banner tone="warning" className="mb-4" data-testid="enterprise-paused-banner">
              {entT("pausedBanner")}
            </Banner>
          ) : null}
          <SkillsPanel
            client={enterpriseClient}
            t={entT}
            bots={bots}
            paused={enterprisePaused}
            embedded
            enterpriseTagLabel={t("pcSkillEnterprise")}
            onChanged={() => {
              void reload();
              onChanged?.();
            }}
          />
        </>
      ) : (
        <Banner tone="info" data-testid="enterprise-demo-unsupported">
          {entT("demoUnsupported")}
        </Banner>
      );
    }

    if (view === "explore") return renderExplore();
    if (view === "installed") return renderInstalled();
    if (view === "skills") return renderSkills();
    if (view === "develop" || view === "sources") {
      return (
        <PluginDevPage
          kind={view}
          api={api}
          bridge={bridge}
          locale={locale}
          disabled={enterprisePaused}
          onCatalogChanged={reload}
        />
      );
    }

    const category = view.slice("category:".length) as PluginCategoryId;
    return renderGrid(
      browsableList.filter((p) => (p.category ?? "custom") === category),
      "pcEmptyCategory",
    );
  };

  const EXPLORE_SHORTCUTS =
    locale === "zh-CN"
      ? ["Notion", "GitHub", "飞书", "钉钉", "高德", "思源", "微信", "Slack"]
      : ["Notion", "GitHub", "Linear", "Figma", "Stripe", "Slack", "Postgres", "Search"];

  const onlineKindBadge = (kind: OnlineDirectoryApp["installKind"]): { label: string; tone: BadgeTone } => {
    if (kind === "remote_free") return { label: t("pcOnlineKindFree"), tone: "success" };
    if (kind === "remote_key") return { label: t("pcOnlineKindKey"), tone: "neutral" };
    if (kind === "local_package") return { label: t("pcOnlineKindLocal"), tone: "warning" };
    if (kind === "github_package") return { label: t("pcOnlineKindGithub"), tone: "accent" };
    if (kind === "unsupported") return { label: t("pcOnlineKindUnsupported"), tone: "neutral" };
    return { label: t("pcOnlineKindOAuth"), tone: "accent" };
  };

  const onlineAppTitle = (app: OnlineDirectoryApp) =>
    locale === "zh-CN" ? app.titleZh || app.title : app.title;
  const onlineAppDesc = (app: OnlineDirectoryApp) =>
    locale === "zh-CN"
      ? app.descriptionZh || app.description || app.websiteUrl || app.id
      : app.description || app.descriptionZh || app.websiteUrl || app.id;

  const onlineSourceLabel = (source: OnlineDirectoryApp["source"]) => {
    if (source === "pipedream") return "Pipedream";
    if (source === "composio") return "Composio";
    if (source === "github_community") return t("pcOnlineSourceGitHub");
    if (source === "modelscope") return t("pcOnlineSourceModelScope");
    return "MCP Registry";
  };

  const renderExplore = () => {
    const onlineSearching = onlineLoading && !onlineAppending;
    const onlineLoadingMore = onlineLoading && onlineAppending;

    return (
      <div className="space-y-4">
        <div className="space-y-2.5">
          <div className="flex items-center gap-2">
            <div className="min-w-0 flex-1">
              <SearchInput
                aria-label={t("pcExploreSearchPlaceholder")}
                placeholder={t("pcExploreSearchPlaceholder")}
                shortcutHint=""
                value={onlineQuery}
                onChange={(e) => setOnlineQuery(e.target.value)}
                onClear={() => {
                  setOnlineQuery("");
                  void loadOnlineDirectory("");
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void loadOnlineDirectory(onlineQuery);
                  }
                }}
              />
            </div>
            <Button
              size="sm"
              variant="primary"
              loading={onlineSearching}
              leftIcon={<Search className="h-3.5 w-3.5" />}
              onClick={() => void loadOnlineDirectory(onlineQuery)}
            >
              {t("pcExploreSearchBtn")}
            </Button>
          </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {EXPLORE_SHORTCUTS.map((kw) => {
            const active = onlineAppliedQuery.toLowerCase() === kw.toLowerCase();
            return (
              <button
                key={kw}
                type="button"
                className={cn(
                  "rounded-full border px-2.5 py-0.5 text-micro transition-colors focus:outline-none",
                  active
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "border-[var(--border-subtle)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]",
                )}
                onClick={() => {
                  const next = active ? "" : kw;
                  setOnlineQuery(next);
                  void loadOnlineDirectory(next);
                }}
              >
                {kw}
              </button>
            );
          })}
        </div>
      </div>

      {onlineError && (
        <Banner
          tone="danger"
          heading={t("pcExploreLoadFailed")}
          action={
            <Button size="xs" variant="ghost" onClick={() => void loadOnlineDirectory(onlineQuery)}>
              {t("retry")}
            </Button>
          }
        >
          {onlineError}
        </Banner>
      )}

      {!onlineError && onlineFailedSources.length > 0 && (
        <Banner tone="info" data-testid="online-failed-sources">
          {t("pcExploreSourcesFailed")}
          {onlineFailedSources
            .map((src) => onlineSourceLabel(src as OnlineDirectoryApp["source"]))
            .join(" / ")}
        </Banner>
      )}

      {(!onlineLoaded || onlineSearching) && onlineItems.length === 0 && !onlineError ? (
        <div className="flex justify-center py-16" data-testid="online-search-overlay" role="status">
          <div className="bs-explore-search-pill bs-glass-overlay">
            <Spinner size={16} className="text-[var(--accent)]" />
            <span>{t("pcExploreSearching")}</span>
          </div>
        </div>
      ) : !onlineError && onlineItems.length === 0 ? (
        <EmptyState icon={<Globe strokeWidth={1.6} />} title={t("pcExploreEmpty")} />
      ) : onlineItems.length > 0 ? (
        <div
          className="bs-explore-results"
          data-searching={onlineSearching ? "true" : undefined}
          aria-busy={onlineSearching || undefined}
        >
          {onlineSearching && (
            <div className="bs-explore-search-overlay" data-testid="online-search-overlay" role="status">
              <div className="bs-explore-search-pill bs-glass-overlay">
                <Spinner size={16} className="text-[var(--accent)]" />
                <span>{t("pcExploreSearching")}</span>
              </div>
            </div>
          )}
          <div className="bs-plugin-grid bs-explore-grid">
            {onlineItems.map((app) => {
              const kind = onlineKindBadge(app.installKind);
              const title = onlineAppTitle(app);
              const isThirdParty = app.source === "github_community";
              const desc = formatThirdPartyDescription(onlineAppDesc(app), isThirdParty, locale);
              return (
                <div
                  key={app.id}
                  className="bs-plugin-card"
                  role="button"
                  tabIndex={0}
                  aria-label={title}
                  onClick={() => setOnlineSelected(app)}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget) return;
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      setOnlineSelected(app);
                    }
                  }}
                >
                  <OnlineAppIcon app={app} thirdParty={isThirdParty} locale={locale} />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                        {title}
                      </span>
                    </div>
                    <p className="bs-plugin-desc">{desc}</p>
                    <div className="bs-plugin-meta">
                      {!app.needsDetail && (
                        <>
                          <span>{kind.label}</span>
                          <span aria-hidden="true">·</span>
                        </>
                      )}
                      <span>{onlineSourceLabel(app.source)}</span>
                    </div>
                  </div>
                  <div className="shrink-0 self-center">
                    <Button
                      size="xs"
                      variant={app.installed ? "ghost" : "secondary"}
                      disabled={enterprisePaused || app.installed}
                      onClick={(e) => {
                        e.stopPropagation();
                        setOnlineSelected(app);
                      }}
                    >
                      {app.installed ? t("pcOnlineInstalledBadge") : t("pcInstall")}
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>

          {onlineHasMore && onlineNextCursor && (
            <div className="flex justify-center pt-2">
              <Button
                size="sm"
                variant="secondary"
                loading={onlineLoadingMore}
                disabled={onlineSearching}
                onClick={() =>
                  void loadOnlineDirectory(onlineAppliedQuery, onlineNextCursor, true)
                }
              >
                {t("pcExploreLoadMore")}
              </Button>
            </div>
          )}
        </div>
      ) : null}
    </div>
    );
  };

  const renderInstalled = () => {
    if (!installedList.length) {
      return (
        <EmptyState
          icon={<PackageCheck strokeWidth={1.6} />}
          title={t("pcInstalledEmpty")}
          hint={t("pcInstalledEmptyHint")}
          action={
            <Button size="sm" variant="primary" onClick={() => go("featured")}>
              {t("pcGoBrowse")}
            </Button>
          }
        />
      );
    }
    const groups: { key: string; title: AppMessageKey; items: PluginItem[] }[] = [
      {
        key: "attention",
        title: "pcInstalledAttention",
        items: installedList.filter((p) => ATTENTION_STATES.has(p.connectionStatus ?? "")),
      },
      {
        key: "active",
        title: "pcInstalledActive",
        items: installedList.filter((p) => p.connectionStatus === "ready" || (p.connected && !p.connectionStatus)),
      },
      {
        key: "idle",
        title: "pcInstalledIdle",
        items: installedList.filter(
          (p) =>
            !ATTENTION_STATES.has(p.connectionStatus ?? "") &&
            p.connectionStatus !== "ready" &&
            !(p.connected && !p.connectionStatus),
        ),
      },
    ];
    return groups
      .filter((g) => g.items.length)
      .map((g) => (
        <section className="bs-plugin-section" key={g.key} data-testid={`plugins-installed-${g.key}`}>
          <div className="bs-plugin-section-head">
            <h3>
              {t(g.title)}
              <span className="bs-plugin-count">{g.items.length}</span>
            </h3>
          </div>
          <div className="bs-settings-group">
            {g.items.map((p) => (
              <InstalledRow
                key={p.id}
                plugin={p}
                name={pluginName(p)}
                locale={locale}
                busy={busy === p.id}
                disabled={enterprisePaused}
                onOpen={() => openDetail(p.id, g.key === "attention")}
                onUninstall={() => void toggleInstall(p)}
              />
            ))}
          </div>
        </section>
      ));
  };

  const [skillFilter, setSkillFilter] = useState<SkillScope>("all");

  const renderSkillRow = (skill: PluginSkillSummary) => {
    const scope = skillScopeOf(skill);
    const enterpriseSkill = scope === "enterprise";
    const enterpriseAssetKey = enterpriseSkillAssetKeyOf(skill);
    const readonly = scope === "plugin" || enterpriseSkill;
    return (
      <div className="bs-settings-row bs-skill-row" key={skill.id} data-testid={`my-skill-row-${skill.id}`}>
        <div className="flex min-w-0 items-center gap-3">
          <span
            className="bs-plugin-mark"
            data-size="sm"
            style={markStyle(
              enterpriseSkill || scope === "plugin" ? 262 : scope === "bot" ? 146 : 214,
              70,
            )}
            aria-hidden="true"
          >
            <Wand2 strokeWidth={1.75} />
          </span>
          <div className="min-w-0">
            <div className="flex items-center gap-2 min-w-0">
              <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                {skill.name}
              </span>
              {enterpriseSkill ? (
                <Badge size="sm" tone="enterprise" data-testid={`skill-enterprise-tag-${skill.id}`}>
                  {t("pcSkillEnterprise")}
                </Badge>
              ) : null}
              <span className="truncate font-mono text-micro text-[var(--text-tertiary)]">
                /{skill.slug}
              </span>
            </div>
            {skill.description && (
              <p className="truncate text-caption text-[var(--text-secondary)]">{skill.description}</p>
            )}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {enterpriseSkill ? (
            skill.botId ? (
              <Badge size="sm" tone="success">
                {botName(skill.botId)}
              </Badge>
            ) : (
              <Badge size="sm" tone="accent">
                {t("pcSkillShared")}
              </Badge>
            )
          ) : (
            <Badge
              size="sm"
              tone={scope === "shared" ? "accent" : scope === "bot" ? "success" : "neutral"}
            >
              {scope === "shared"
                ? t("pcSkillShared")
                : scope === "bot"
                  ? botName(skill.botId)
                  : t("pcSkillPlugin")}
            </Badge>
          )}
          {readonly ? (
            enterpriseSkill && enterpriseAssetKey && enterpriseClient ? (
              <ConfirmIconButton
                label={t("pcUninstall")}
                confirmLabel={t("pcConfirmUninstall")}
                busy={busy === skill.id}
                disabled={enterprisePaused}
                onConfirm={() =>
                  void mutate(skill.id, async () => {
                    await enterpriseClient.uninstallSkill(enterpriseAssetKey);
                    onChanged?.();
                  })
                }
              />
            ) : (
              <span className="text-micro text-[var(--text-tertiary)] inline-flex items-center gap-1">
                <Lock className="w-3 h-3" strokeWidth={1.75} />
                {enterpriseSkill ? t("pcSkillEnterpriseReadonly") : t("pcSkillReadonly")}
              </span>
            )
          ) : (
            <>
              <IconButton
                size="sm"
                label={t("pcSkillEdit")}
                disabled={enterprisePaused || !api?.updatePluginSkill}
                onClick={() => setSkillEditor(skill)}
              >
                <Pencil strokeWidth={1.75} />
              </IconButton>
              <ConfirmIconButton
                label={t("pcDelete")}
                confirmLabel={t("pcConfirmDelete")}
                busy={busy === skill.id}
                disabled={enterprisePaused || !api?.deletePluginSkill}
                onConfirm={() =>
                  void mutate(skill.id, () => api!.deletePluginSkill!(skill.id))
                }
              />
            </>
          )}
        </div>
      </div>
    );
  };

  const renderSkills = () => {
    const counts = {
      all: skills.length,
      enterprise: skills.filter((s) => skillScopeOf(s) === "enterprise").length,
      shared: skills.filter((s) => skillScopeOf(s) === "shared").length,
      bot: skills.filter((s) => skillScopeOf(s) === "bot").length,
      plugin: skills.filter((s) => skillScopeOf(s) === "plugin").length,
    };
    const filtered = skills.filter((s) => skillFilter === "all" || skillScopeOf(s) === skillFilter);
    return (
      <>
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          <SegmentedControl<SkillScope>
            ariaLabel={t("pcNavSkills")}
            size="xs"
            value={skillFilter}
            onChange={setSkillFilter}
            options={[
              { value: "all", label: `${t("pcSkillFilterAll")} ${counts.all}` },
              ...(isEnterprise || counts.enterprise > 0
                ? [{ value: "enterprise" as const, label: `${t("pcSkillEnterprise")} ${counts.enterprise}` }]
                : []),
              { value: "shared", label: `${t("pcSkillShared")} ${counts.shared}` },
              { value: "bot", label: `${t("pcSkillBot")} ${counts.bot}` },
              { value: "plugin", label: `${t("pcSkillPlugin")} ${counts.plugin}` },
            ]}
          />
          <Button
            size="sm"
            variant="primary"
            leftIcon={<Plus strokeWidth={1.75} />}
            disabled={enterprisePaused || !api?.createPluginSkill}
            onClick={() => setSkillEditor("new")}
          >
            {t("pcSkillNew")}
          </Button>
        </div>
        {filtered.length ? (
          <div className="bs-settings-group">{filtered.map(renderSkillRow)}</div>
        ) : (
          <EmptyState
            icon={<Wand2 strokeWidth={1.6} />}
            title={t("pcSkillsEmpty")}
            hint={t("pcSkillsEmptyHint")}
          />
        )}
      </>
    );
  };

  // ---------------------------------------------------------------- rail
  const navItem = (
    id: PluginCenterView,
    icon: ReactNode,
    label: string,
    count?: number | string,
  ) => (
    <button
      key={id}
      type="button"
      className="bs-settings-nav-item"
      data-testid={`plugin-nav-${id}`}
      aria-current={!searching && view === id ? "page" : undefined}
      onClick={() => go(id)}
    >
      <span className="bs-plugin-nav-icon" aria-hidden="true">{icon}</span>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {typeof count === "number"
        ? count > 0 && <span className="bs-plugin-nav-count">{count.toLocaleString(locale)}</span>
        : count && <span className="bs-plugin-nav-count">{count}</span>}
    </button>
  );

  const attentionCount = installedList.filter((p) => ATTENTION_STATES.has(p.connectionStatus ?? "")).length;
  const visibleCategories = PLUGIN_CATEGORIES.filter((c) => (countByCategory.get(c.id) ?? 0) > 0);

  useEffect(() => {
    if (
      plugins !== null &&
      view.startsWith("category:") &&
      !visibleCategories.some((c) => view === `category:${c.id}`)
    ) {
      setView("featured");
    }
  }, [plugins, view, visibleCategories]);

  return (
    <PluginToastContext.Provider value={contextValue}>
      <nav className="bs-settings-rail bs-plugin-rail" aria-label={t("pcTitle")}>
        <div className="bs-plugin-rail-brand">
          <span className="bs-plugin-rail-logo" aria-hidden="true">
            <Blocks strokeWidth={1.75} />
          </span>
          <span className="text-body-sm font-semibold text-[var(--text-primary)]">{t("pcTitle")}</span>
        </div>
        <SearchInput
          aria-label={t("pcSearchPlaceholder")}
          placeholder={t("pcSearchPlaceholder")}
          shortcutHint=""
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onClear={() => setQuery("")}
          className="mb-3"
        />
        <div className="bs-plugin-rail-label">{t("pcNavBrowse")}</div>
        {navItem("featured", <Sparkles strokeWidth={1.75} />, t("pcNavFeatured"))}
        {navItem("all", <LayoutGrid strokeWidth={1.75} />, t("pcNavAll"), botseatPluginsCount)}
        {isEnterprise && navItem("skill-market", <Wand2 strokeWidth={1.75} />, t("pcNavSkillMarket"))}
        {api?.getOnlineDirectory &&
          canExploreOnline &&
          navItem(
            "explore",
            <Globe strokeWidth={1.75} />,
            t("pcNavExplore"),
            onlineStats
              ? formatOnlineCount(locale, onlineStats.total, isOnlineStatsCapped(onlineStats))
              : undefined,
          )}
        {visibleCategories.length > 0 && (
          <>
            <div className="bs-plugin-rail-label">{t("pcNavCategories")}</div>
            {visibleCategories.map((c) => {
              const Icon = c.icon;
              return navItem(
                `category:${c.id}`,
                <Icon strokeWidth={1.75} style={{ color: `hsl(${c.hue} ${c.sat}% 50%)` }} />,
                t(c.label),
                countByCategory.get(c.id),
              );
            })}
          </>
        )}
        <div className="bs-plugin-rail-label">{t("pcNavMine")}</div>
        {navItem(
          "installed",
          <PackageCheck strokeWidth={1.75} />,
          t("pcNavInstalled"),
          installedList.length,
        )}
        {navItem("skills", <Wand2 strokeWidth={1.75} />, t("pcNavSkills"), skills.length)}
        {showDevelopPlugins && (allowCustomSources ?? !isEnterprise) && api?.importPluginFiles
          ? navItem("develop", <Hammer strokeWidth={1.75} />, t("pcNavDevelop"))
          : null}
        {canOpenConnectorSettings && (
          <div className="mt-auto pt-3">
            <button
              type="button"
              className="bs-plugin-rail-add"
              disabled={enterprisePaused}
              onClick={() => {
                setDetailId(null);
                setCustomMcpOpen(true);
              }}
            >
              <SlidersHorizontal className="w-3.5 h-3.5" strokeWidth={1.75} />
              {t("pcAddCustomMcp")}
            </button>
          </div>
        )}
      </nav>

      <section className="bs-settings-body bs-plugin-body">
        <header className="bs-plugin-header">
          <div className="min-w-0">
            <h2 className="bs-plugin-title">
              {heading.title}
              {view === "installed" && !searching && attentionCount > 0 && (
                <Badge tone="warning" size="sm" dot>
                  {attentionCount} {t("pcInstalledAttention")}
                </Badge>
              )}
            </h2>
            <div
              className={cn(
                "mt-0.5 text-caption text-[var(--text-secondary)]",
                // The online market subtitle hosts a popover, which `truncate` would clip.
                !(view === "explore" && !searching) && "truncate",
              )}
            >
              {heading.desc}
            </div>
          </div>
          {onClose && (
            <IconButton label={t("pcClose")} size="sm" pill onClick={onClose}>
              <X strokeWidth={1.75} />
            </IconButton>
          )}
        </header>

        <div className="bs-settings-scroll bs-plugin-scroll">
          {enterprisePaused && (
            <div className="mb-4">
              <Banner tone="warning">{t("pcPaused")}</Banner>
            </div>
          )}
          {isEnterprise && policyStatus === "unavailable" && (
            <div className="mb-4" data-testid="enterprise-plugin-policy-unavailable-banner">
              <Banner tone="warning">
                {locale === "en-US"
                  ? "Enterprise plugin policy is currently unavailable (fail-closed). Previously installed plugins can still be disconnected or uninstalled."
                  : "企业插件策略暂不可用（已安全收口）。您仍可在「已安装」中断开连接或卸载历史插件。"}
              </Banner>
            </div>
          )}
          <div key={searching ? "search" : view} className="bs-settings-view-enter">
            {renderBody()}
          </div>
        </div>

        {detail && (
          <PluginDetailPanel
            api={api}
            bridge={bridge}
            authScope={authScope}
            plugin={detail}
            skills={skills.filter((sk) => sk.sourcePluginId === detail.id)}
            bots={bots}
            name={pluginName(detail)}
            description={pluginDesc(detail)}
            locale={locale}
            busy={busy === detail.id}
            disabled={enterprisePaused}
            isEnterprise={isEnterprise}
            focusSetup={focusSetup}
            onClose={() => {
              setDetailId(null);
              setFocusSetup(false);
            }}
            onToggleInstall={() => void toggleInstall(detail)}
            onConnectionsChanged={() => void reload()}
            onConnectionsSync={handleConnectionsSync}
            onDingTalkStatusChange={handleDingTalkStatusChange}
            onUseRecipe={onUseRecipe ? (prompt) => {
              setDetailId(null);
              setFocusSetup(false);
              onUseRecipe(prompt);
              onClose?.();
            } : undefined}
          />
        )}
      </section>

      <SkillEditorModal
        open={skillEditor !== null}
        skill={skillEditor === "new" ? null : skillEditor}
        bots={bots}
        locale={locale}
        busy={busy === "skill-editor"}
        onOpenChange={(open) => !open && setSkillEditor(null)}
        onSubmit={async (input) => {
          if (!api) return;
          const editing = skillEditor !== "new" ? skillEditor : null;
          const ok = await mutate("skill-editor", () =>
            editing
              ? api.updatePluginSkill!(editing.id, input)
              : api.createPluginSkill!(input),
          );
          if (ok) setSkillEditor(null);
        }}
      />

      <OnlineAppInstallModal
        app={onlineSelected}
        api={api}
        bridge={bridge}
        locale={locale}
        busy={busy === "online-install"}
        onOpenChange={(open) => {
          if (!open) {
            setOnlineSelected(null);
          }
        }}
        onInstall={async (target, values, confirmLocalPackage, platform) => {
          if (!api?.installOnlineApp || !onlineSelected) return;
          const ok = await mutate("online-install", async () => {
            // Pipedream / Composio need the platform account once; save it, then install.
            if (platform && api.saveManagedCatalogConfig) {
              await api.saveManagedCatalogConfig(platform);
            }
            return api.installOnlineApp!({
              app: target,
              values,
              confirmLocalPackage,
            });
          });
          if (ok) {
            setOnlineItems((prev) =>
              prev.map((item) => (item.id === target.id ? { ...item, installed: true } : item)),
            );
            setCommunityPlugins((prev) =>
              prev.map((item) => (item.id === target.id ? { ...item, installed: true } : item)),
            );
            setOnlineSelected(null);
            go("installed");
          }
        }}
      />

      <CustomConnectorModal
        open={customMcpOpen}
        api={api}
        bridge={bridge}
        locale={locale}
        busy={busy === "custom-mcp"}
        allowCustomMcp={canAddCustomMcp}
        allowCustomSources={canManageSources}
        disabled={enterprisePaused}
        onSourcesChanged={reload}
        onOpenChange={setCustomMcpOpen}
        onSubmitMcp={async (rawJson) => {
          if (!api) return;
          const ok = await mutate("custom-mcp", () => api.importCustomConnector("mcp", "", rawJson));
          if (ok) {
            setCustomMcpOpen(false);
            go("category:custom");
          }
        }}
        onSubmitOpenApi={async (name, specText, options) => {
          if (!api) return;
          const ok = await mutate("custom-mcp", () =>
            api.importCustomConnector("openapi", name, specText, options),
          );
          if (ok) {
            setCustomMcpOpen(false);
            go("category:custom");
          }
        }}
        onSubmitPipedream={async (input) => {
          if (!api?.connectPipedream) return;
          const ok = await mutate("custom-mcp", async () => {
            if (
              api.saveManagedCatalogConfig &&
              input.projectId &&
              input.clientId &&
              input.clientSecret
            ) {
              await api.saveManagedCatalogConfig({
                pipedream: {
                  projectId: input.projectId,
                  clientId: input.clientId,
                  clientSecret: input.clientSecret,
                },
              });
            }
            return api.connectPipedream!(input);
          });
          if (ok) {
            setCustomMcpOpen(false);
            go("category:custom");
          }
        }}
        onSubmitComposio={async (input) => {
          if (!api?.connectComposio) return;
          const ok = await mutate("custom-mcp", async () => {
            if (api.saveManagedCatalogConfig && input.apiKey) {
              await api.saveManagedCatalogConfig({
                composio: {
                  mode: input.mode ?? "personal_mcp",
                  apiKey: input.apiKey,
                },
              });
            }
            return api.connectComposio!(input);
          });
          if (ok) {
            setCustomMcpOpen(false);
            go("category:custom");
          }
        }}
      />
      {toastPortal}
    </PluginToastContext.Provider>
  );
}

/** Floating Plugin Center dialog, sized and animated like the Settings modal. */
export function PluginCenterModal({ open, onOpenChange, ...viewProps }: PluginCenterModalProps) {
  const t = (key: AppMessageKey) => translate(viewProps.locale ?? "zh-CN", key);
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay" />
        <DialogPrimitive.Content
          data-testid="plugin-center-modal"
          className="bs-settings-modal bs-plugin-modal"
          onOpenAutoFocus={(e) => {
            // Keep the search field calm on open; focus the dialog itself instead.
            e.preventDefault();
            (e.currentTarget as HTMLElement | null)?.focus();
          }}
        >
          <DialogPrimitive.Title className="sr-only">{t("pcTitle")}</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">{t("pcSubtitle")}</DialogPrimitive.Description>
          <PluginsView {...viewProps} onClose={() => onOpenChange(false)} />
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

// ============================================================================
// Building blocks
// ============================================================================

function markStyle(hue: number, sat: number) {
  return { "--plg-hue": hue, "--plg-sat": `${sat}%` } as CSSProperties;
}

function PluginMark({
  plugin,
  size,
  locale = "zh-CN",
}: {
  plugin: PluginItem;
  size?: "sm" | "md" | "lg";
  locale?: Locale;
}) {
  const meta = categoryMeta(plugin.category);
  const Icon = meta.icon;
  const logo = plugin.logoUrl || builtinPluginIcon(plugin.id);
  const [failed, setFailed] = useState<string | null>(null);
  const thirdParty = isThirdPartyPlugin(plugin);
  const mark =
    logo && logo !== failed ? (
      <span
        className="bs-plugin-mark"
        data-size={size ?? "md"}
        data-logo="true"
        data-plugin-icon={plugin.id}
        aria-hidden="true"
      >
        <img src={logo} alt="" draggable={false} onError={() => setFailed(logo)} />
      </span>
    ) : (
      <span
        className="bs-plugin-mark"
        data-size={size ?? "md"}
        style={markStyle(meta.hue, meta.sat)}
        aria-hidden="true"
      >
        <Icon strokeWidth={1.75} />
      </span>
    );
  if (!thirdParty) return mark;
  return (
    <span className="bs-plugin-mark-wrap">
      {mark}
      <span className="bs-plugin-third-party-badge" data-testid="third-party-logo-badge">
        {translate(locale, "pcThirdPartyBadge")}
      </span>
    </span>
  );
}

function statusOf(p: PluginItem, locale: Locale): { tone: BadgeTone; label: string } | null {
  const t = (key: AppMessageKey) => translate(locale, key);
  if (!p.installed) return null;
  switch (p.connectionStatus) {
    case "ready":
      return { tone: "success", label: t("pcStatusReady") };
    case "needs_auth":
      return { tone: "warning", label: t("pcStatusNeedsAuth") };
    case "error":
      return { tone: "danger", label: t("pcStatusError") };
    case "revoked":
      return { tone: "danger", label: t("pcStatusRevoked") };
    case "disconnected":
      return { tone: "neutral", label: t("pcStatusDisconnected") };
    default:
      return p.connected
        ? { tone: "success", label: t("pcStatusReady") }
        : { tone: "neutral", label: t("pcInstalledTag") };
  }
}

const AUTH_LABEL: Record<PluginItem["authKind"], AppMessageKey> = {
  oauth: "pcAuthOauth",
  qr: "pcAuthQr",
  api_key: "pcAuthApiKey",
  none: "pcAuthNone",
};

function InstallAction({
  plugin,
  locale,
  busy,
  disabled,
  onInstall,
}: {
  plugin: PluginItem;
  locale: Locale;
  busy: boolean;
  disabled: boolean;
  onInstall: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  if (plugin.enterpriseLocked) {
    return (
      <span className="bs-plugin-chip" data-tone="enterprise">
        <Lock className="w-3 h-3" strokeWidth={1.75} />
      </span>
    );
  }
  const status = statusOf(plugin, locale);
  if (status) {
    return (
      <Badge tone={status.tone} size="sm" dot>
        {status.label}
      </Badge>
    );
  }
  return (
    <Button
      size="xs"
      variant="secondary"
      pill
      loading={busy}
      disabled={disabled}
      onClick={(e) => {
        e.stopPropagation();
        onInstall();
      }}
    >
      {t("pcInstall")}
    </Button>
  );
}

interface CardProps {
  plugin: PluginItem;
  name: string;
  description: string;
  locale: Locale;
  busy: boolean;
  disabled: boolean;
  onOpen: () => void;
  onInstall: () => void;
}

function PluginCard({ plugin, name, description, locale, busy, disabled, onOpen, onInstall }: CardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const meta = categoryMeta(plugin.category);
  return (
    <div
      className="bs-plugin-card"
      role="button"
      tabIndex={0}
      aria-label={name}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget) return;
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <PluginMark plugin={plugin} locale={locale} />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5 min-w-0">
          <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">{name}</span>
          {plugin.enterpriseLocked && (
            <Lock className="w-3 h-3 shrink-0 text-[var(--status-enterprise-fg)]" strokeWidth={1.75} />
          )}
        </div>
        <p className="bs-plugin-desc">{description}</p>
        <div className="bs-plugin-meta">
          <span>{t(meta.label)}</span>
          <span aria-hidden="true">·</span>
          <span>{t(AUTH_LABEL[plugin.authKind])}</span>
          {plugin.toolCount ? (
            <>
              <span aria-hidden="true">·</span>
              <span>
                {plugin.toolCount} {t("pcStatTools")}
              </span>
            </>
          ) : null}
        </div>
      </div>
      <div className="shrink-0 self-center">
        <InstallAction
          plugin={plugin}
          locale={locale}
          busy={busy}
          disabled={disabled}
          onInstall={onInstall}
        />
      </div>
    </div>
  );
}

function FeaturedCard({ plugin, name, description, locale, busy, disabled, onOpen, onInstall }: CardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const meta = categoryMeta(plugin.category);
  return (
    <div
      className="bs-plugin-hero"
      style={markStyle(meta.hue, meta.sat)}
      role="button"
      tabIndex={0}
      aria-label={name}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget) return;
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start justify-between gap-2">
        <PluginMark plugin={plugin} size="lg" locale={locale} />
        <InstallAction
          plugin={plugin}
          locale={locale}
          busy={busy}
          disabled={disabled}
          onInstall={onInstall}
        />
      </div>
      <div className="mt-3 min-w-0">
        <div className="truncate text-body font-semibold text-[var(--text-primary)]">{name}</div>
        <div className="mt-0.5 text-micro text-[var(--text-tertiary)]">{t(meta.label)}</div>
        <p className="bs-plugin-desc mt-1.5">{description}</p>
      </div>
    </div>
  );
}

function InstalledRow({
  plugin,
  name,
  locale,
  busy,
  disabled,
  onOpen,
  onUninstall,
}: {
  plugin: PluginItem;
  name: string;
  locale: Locale;
  busy: boolean;
  disabled: boolean;
  onOpen: () => void;
  onUninstall: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const meta = categoryMeta(plugin.category);
  const status = statusOf(plugin, locale);
  return (
    <div className="bs-settings-row">
      <button type="button" className="bs-plugin-row-main" onClick={onOpen}>
        <PluginMark plugin={plugin} size="sm" locale={locale} />
        <span className="min-w-0">
          <span className="block truncate text-body-sm font-medium text-[var(--text-primary)]">
            {name}
          </span>
          <span className="block truncate text-micro text-[var(--text-tertiary)]">
            {t(meta.label)}
            {plugin.version ? ` · v${plugin.version}` : ""}
            {plugin.toolCount ? ` · ${plugin.toolCount} ${t("pcStatTools")}` : ""}
          </span>
        </span>
      </button>
      <div className="flex shrink-0 items-center gap-2">
        {status && (
          <Badge tone={status.tone} size="sm" dot>
            {status.label}
          </Badge>
        )}
        {plugin.enterpriseLocked ? (
          <Badge tone="enterprise" size="sm">
            {t("pluginsEnterpriseReadonlyBadge")}
          </Badge>
        ) : (
          <ConfirmIconButton
            label={t("pcUninstall")}
            confirmLabel={t("pcConfirmUninstall")}
            busy={busy}
            disabled={disabled}
            onConfirm={onUninstall}
          />
        )}
      </div>
    </div>
  );
}

/** Two-step destructive icon button: first click arms, second click confirms. */
function ConfirmIconButton({
  label,
  confirmLabel,
  busy,
  disabled,
  onConfirm,
}: {
  label: string;
  confirmLabel: string;
  busy: boolean;
  disabled: boolean;
  onConfirm: () => void;
}) {
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    if (!armed) return;
    const timer = window.setTimeout(() => setArmed(false), 3000);
    return () => window.clearTimeout(timer);
  }, [armed]);
  if (armed || busy) {
    return (
      <Button
        size="xs"
        variant="danger"
        pill
        loading={busy}
        disabled={disabled}
        onClick={() => {
          setArmed(false);
          onConfirm();
        }}
      >
        {confirmLabel}
      </Button>
    );
  }
  return (
    <IconButton size="sm" label={label} disabled={disabled} onClick={() => setArmed(true)}>
      <Trash2 strokeWidth={1.75} />
    </IconButton>
  );
}

function PluginDetailPanel({
  api,
  bridge,
  authScope,
  plugin,
  skills,
  bots,
  name,
  description,
  locale,
  busy,
  disabled,
  isEnterprise,
  focusSetup,
  onClose,
  onToggleInstall,
  onConnectionsChanged,
  onConnectionsSync,
  onDingTalkStatusChange,
  onUseRecipe,
}: {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  authScope: string;
  plugin: PluginItem;
  skills: PluginSkillSummary[];
  bots: BotSummary[];
  name: string;
  description: string;
  locale: Locale;
  busy: boolean;
  disabled: boolean;
  isEnterprise: boolean;
  focusSetup: boolean;
  onClose: () => void;
  onToggleInstall: () => void;
  onConnectionsChanged: () => void;
  onConnectionsSync?: (pluginId: string, connections: PluginConnection[]) => void;
  onDingTalkStatusChange?: (status: DingTalkStatus) => void;
  onUseRecipe?: (prompt: string) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const meta = categoryMeta(plugin.category);
  const status = statusOf(plugin, locale);
  const [confirming, setConfirming] = useState(false);
  const [selectedConnectionId, setSelectedConnectionId] = useState<string | null>(null);
  useEffect(() => {
    setConfirming(false);
    setSelectedConnectionId(null);
  }, [plugin.id, plugin.installed]);

  const authStep: Record<PluginItem["authKind"], AppMessageKey> = {
    qr: "pcStepQr",
    oauth: "pcStepOauth",
    api_key: "pcStepApiKey",
    none: "pcStepNone",
  };
  const installSteps = [t("pcStepInstall"), t(authStep[plugin.authKind]), t("pcStepBind")];
  const infoRows = [
    { label: t("pcInfoAuthor"), value: plugin.author || "—" },
    { label: t("pcStatAuth"), value: t(AUTH_LABEL[plugin.authKind]) },
    { label: t("pcStatCategory"), value: t(meta.label) },
    { label: t("pcStatTools"), value: String(plugin.toolCount ?? "—") },
    { label: t("pcStatSkills"), value: String(plugin.skillCount ?? skills.length) },
    { label: t("pcStatVersion"), value: plugin.version ? `v${plugin.version}` : "—" },
    { label: "ID", value: plugin.id, mono: true },
    ...(plugin.installed
      ? [{ label: t("pcStatConnections"), value: String(plugin.connectionCount ?? 0) }]
      : []),
  ];

  const handleBack = () => {
    if (selectedConnectionId) {
      setSelectedConnectionId(null);
      return;
    }
    onClose();
  };

  return (
    <DialogPrimitive.Root
      open
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay bs-plugin-detail-overlay" />
        <DialogPrimitive.Content
          aria-label={name}
          data-testid="plugin-detail-panel"
          className="bs-plugin-detail-modal"
          onEscapeKeyDown={(e) => {
            if (selectedConnectionId) {
              e.preventDefault();
              setSelectedConnectionId(null);
            }
          }}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            (e.currentTarget as HTMLElement | null)?.focus();
          }}
        >
          <DialogPrimitive.Title className="sr-only">{name}</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">{description}</DialogPrimitive.Description>

          <div className="bs-plugin-detail-topbar">
            <button
              type="button"
              className="bs-plugin-detail-back"
              onClick={handleBack}
              data-testid={
                selectedConnectionId ? "plugin-detail-back-to-plugin" : "plugin-detail-back"
              }
            >
              <ChevronRight className="w-4 h-4 rotate-180" strokeWidth={1.75} />
              <span>{selectedConnectionId ? `${t("pcBack")} · ${name}` : t("pcBack")}</span>
            </button>
            <IconButton size="sm" pill label={t("close")} onClick={onClose}>
              <X strokeWidth={1.75} />
            </IconButton>
          </div>

          <div className="bs-plugin-detail-scroll">
            <div className="bs-plugin-detail-inner">
              {!selectedConnectionId && (
                <>
                  {/* Wide plugin detail hero header */}
                  <div className="bs-plugin-detail-hero">
                    <div className="flex items-start gap-4 min-w-0 flex-1">
                      <PluginMark plugin={plugin} size="lg" locale={locale} />
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <h3 className="truncate text-h2 text-[var(--text-primary)]">{name}</h3>
                          {status && (
                            <Badge size="sm" tone={status.tone} dot>
                              {status.label}
                            </Badge>
                          )}
                        </div>
                        <div className="bs-detail-subline">
                          {plugin.author && (
                            <span data-testid="plugin-detail-author">{plugin.author}</span>
                          )}
                          <span>{t(meta.label)}</span>
                        </div>
                      </div>
                    </div>

                    <div className="shrink-0 flex items-center gap-2 pt-0.5">
                      {plugin.enterpriseLocked && !plugin.revokedByPolicy && plugin.canUninstall !== true ? (
                        <Badge tone="enterprise">{t("pluginsEnterpriseReadonlyBadge")}</Badge>
                      ) : plugin.installed ? (
                        <Button
                          size="sm"
                          pill
                          variant={confirming ? "danger" : "secondary"}
                          loading={busy}
                          disabled={disabled && plugin.canUninstall !== true && !plugin.revokedByPolicy}
                          onClick={() => (confirming ? onToggleInstall() : setConfirming(true))}
                        >
                          {confirming ? t("pcConfirmUninstall") : t("pcUninstall")}
                        </Button>
                      ) : (
                        <Button
                          size="sm"
                          pill
                          variant="primary"
                          leftIcon={<Plus strokeWidth={1.75} />}
                          loading={busy}
                          disabled={disabled || (plugin.personalModeOnly && isEnterprise)}
                          onClick={onToggleInstall}
                        >
                          {t("pcInstall")}
                        </Button>
                      )}
                    </div>
                  </div>

                  <p className="bs-detail-lead" data-testid="plugin-detail-description">
                    {description}
                  </p>

                  {(plugin.personalModeOnly || plugin.enterpriseLocked || plugin.revokedByPolicy) && (
                    <div className="mt-4 space-y-2">
                      {plugin.revokedByPolicy && (
                        <Banner tone="warning" data-testid="plugin-revoked-by-policy-banner">
                          {locale === "en-US"
                            ? "This plugin has been revoked by enterprise policy. New connections and tool calls are blocked, while existing credentials remain available to disconnect or uninstall."
                            : "该插件已被企业管理员收回或停用，已阻断新连接与工具调用；您本地保存的历史凭据已保留，可随时断开连接或卸载。"}
                        </Banner>
                      )}
                      {plugin.personalModeOnly && (
                        <Banner tone="info">{t("pcPersonalOnly")}</Banner>
                      )}
                      {plugin.enterpriseLocked && !plugin.revokedByPolicy && (
                        <Banner tone="enterprise">{t("pcEnterpriseLocked")}</Banner>
                      )}
                    </div>
                  )}

                  {!plugin.installed && !plugin.enterpriseLocked && (
                    <DetailSteps
                      testId="plugin-detail-steps"
                      summary={t("pcInstallSteps")}
                      steps={installSteps}
                      defaultOpen
                    />
                  )}
                </>
              )}

              {plugin.installed && (
                <ConnectionPanel
                  api={api}
                  bridge={bridge}
                  authScope={authScope}
                  plugin={plugin}
                  bots={bots}
                  locale={locale}
                  disabled={disabled}
                  focusSetup={focusSetup}
                  selectedConnectionId={selectedConnectionId}
                  onSelectConnection={setSelectedConnectionId}
                  hideInlineBack
                  onChanged={onConnectionsChanged}
                  onConnectionsSync={onConnectionsSync}
                />
              )}

              {plugin.installed &&
                !plugin.enterpriseLocked &&
                plugin.id === "dingtalk-workspace" &&
                api && (
                  <DingTalkWorkspacePanel
                    api={api}
                    locale={locale}
                    disabled={disabled}
                    onStatusChange={onDingTalkStatusChange}
                  />
                )}

              {!selectedConnectionId && plugin.usageTips && plugin.usageTips.length > 0 && (
                <DetailSection title={t("pcUsageTips")}>
                  <p className="mb-2.5 text-[12px] text-[var(--ink-secondary)]">
                    {t("pcUsageTipsDesc")}
                  </p>
                  <div className="grid gap-2 sm:grid-cols-2" data-testid="plugin-usage-tips">
                    {plugin.usageTips.map((tip, idx) => {
                      const tipTitle = locale === "en-US" && tip.titleEn ? tip.titleEn : tip.title;
                      const tipPrompt = locale === "en-US" && tip.promptEn ? tip.promptEn : tip.prompt;
                      return (
                        <button
                          key={idx}
                          type="button"
                          disabled={disabled || !onUseRecipe}
                          onClick={() => onUseRecipe?.(tipPrompt)}
                          className="rounded-[10px] border border-[var(--border-subtle)] bg-[var(--surface-elevated)] p-3 text-left transition hover:border-[var(--accent-fg)]/40 disabled:opacity-50"
                        >
                          <div className="text-[12.5px] font-medium text-[var(--ink-primary)]">
                            {tipTitle}
                          </div>
                          <div className="mt-1 line-clamp-2 text-[11.5px] text-[var(--ink-secondary)]">
                            {tipPrompt}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </DetailSection>
              )}

              {!selectedConnectionId && (
                <>
                  {skills.length > 0 && (
                    <DetailSection title={t("pcStatSkills")}>
                      <DetailAccordion
                        testId="plugin-detail-skills"
                        summary={translateVars(locale, "pcSkillsCount", { count: skills.length })}
                      >
                        {[...skills]
                          .sort((x, y) => x.name.localeCompare(y.name))
                          .map((skill) => (
                            <div key={skill.id} className="bs-detail-list-row">
                              <span className="shrink-0">{skill.name}</span>
                              <span className="bs-detail-list-row-desc" title={skill.description ?? ""}>
                                {skill.description}
                              </span>
                            </div>
                          ))}
                      </DetailAccordion>
                    </DetailSection>
                  )}
                  <DetailSection title={t("pcInformation")}>
                    <DetailInfoCard testId="plugin-detail-info" rows={infoRows} />
                  </DetailSection>
                </>
              )}
            </div>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

function EmptyState({
  icon,
  title,
  hint,
  action,
}: {
  icon: ReactNode;
  title: string;
  hint?: string;
  action?: ReactNode;
}) {
  return (
    <div className="bs-plugin-empty">
      <span className="bs-plugin-empty-icon" aria-hidden="true">
        {icon}
      </span>
      <p className="text-body-sm font-medium text-[var(--text-primary)]">{title}</p>
      {hint && <p className="mt-1 text-caption text-[var(--text-secondary)]">{hint}</p>}
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

function SkillEditorModal({
  open,
  skill,
  bots,
  locale,
  busy,
  onOpenChange,
  onSubmit,
}: {
  open: boolean;
  skill: PluginSkillSummary | null;
  bots: BotSummary[];
  locale: Locale;
  busy: boolean;
  onOpenChange: (open: boolean) => void;
  onSubmit: (input: { name: string; description: string | null; body: string; botId: string | null }) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [body, setBody] = useState("");
  const [botId, setBotId] = useState<string>("");

  useEffect(() => {
    if (!open) return;
    setName(skill?.name ?? "");
    setDescription(skill?.description ?? "");
    setBody(skill?.body ?? "");
    setBotId(skill?.botId ?? "");
  }, [open, skill]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !body.trim()) return;
    onSubmit({
      name: name.trim(),
      description: description.trim() || null,
      body,
      botId: botId || null,
    });
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={skill ? t("pcSkillEditorEdit") : t("pcSkillEditorCreate")}
      icon={<Wand2 strokeWidth={1.75} />}
      size="lg"
      closeLabel={t("close")}
      footer={
        <>
          <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t("cancel")}
          </Button>
          <Button
            variant="primary"
            size="sm"
            type="submit"
            form="plugin-skill-editor"
            loading={busy}
            disabled={!name.trim() || !body.trim()}
          >
            {t("save")}
          </Button>
        </>
      }
    >
      <form id="plugin-skill-editor" className="space-y-3" onSubmit={submit}>
        <Input
          label={t("pcSkillName")}
          value={name}
          placeholder={t("pcSkillNamePlaceholder")}
          onChange={(e) => setName(e.target.value)}
        />
        <Input
          label={t("pcSkillDescription")}
          value={description}
          placeholder={t("pcSkillDescPlaceholder")}
          onChange={(e) => setDescription(e.target.value)}
        />
        <div className="block">
          <span className="mb-1.5 block text-caption font-medium text-[var(--text-secondary)]">
            {t("pcSkillScope")}
          </span>
          <Select
            aria-label={t("pcSkillScope")}
            className="w-full"
            value={botId}
            disabled={Boolean(skill)}
            options={[
              { value: "", label: t("pcSkillScopeShared") },
              ...bots.map((b) => ({ value: b.id, label: b.name })),
            ]}
            onValueChange={setBotId}
          />
          {skill && (
            <span className="mt-1 block text-micro text-[var(--text-tertiary)]">{t("pcSkillScopeLocked")}</span>
          )}
        </div>
        <Textarea
          label={t("pcSkillBody")}
          value={body}
          rows={10}
          fieldClassName="font-mono text-caption"
          placeholder={t("pcSkillBodyPlaceholder")}
          onChange={(e) => setBody(e.target.value)}
        />
      </form>
    </Modal>
  );
}

type ConnectorTab = "sources" | "mcp" | "openapi" | "pipedream" | "composio";
type OpenApiAuthTab = "none" | "bearer" | "api_key_header";

const PIPEDREAM_GUIDE_LINKS = {
  projects: "https://pipedream.com/projects",
  oauth: "https://pipedream.com/settings/api",
  docs: "https://pipedream.com/docs/connect/api-reference/authentication",
};

const COMPOSIO_GUIDE_LINKS = {
  settings: "https://app.composio.dev/settings",
  docs: "https://docs.composio.dev/docs/mcp-overview",
};

function CustomConnectorModal({
  open,
  api,
  bridge,
  locale,
  busy,
  allowCustomMcp = true,
  allowCustomSources = true,
  disabled = false,
  onSourcesChanged,
  onOpenChange,
  onSubmitMcp,
  onSubmitOpenApi,
  onSubmitPipedream,
  onSubmitComposio,
}: {
  open: boolean;
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  busy: boolean;
  allowCustomMcp?: boolean;
  allowCustomSources?: boolean;
  disabled?: boolean;
  onSourcesChanged?: () => Promise<unknown> | void;
  onOpenChange: (open: boolean) => void;
  onSubmitMcp: (rawJson: string) => void;
  onSubmitOpenApi: (name: string, specText: string, options: OpenApiImportOptions) => void;
  onSubmitPipedream: (input: ConnectPipedreamInput) => void;
  onSubmitComposio: (input: ConnectComposioInput) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);
  const showSourcesTab = Boolean(allowCustomSources && api?.getPluginManagement);
  const defaultTab: ConnectorTab = showSourcesTab
    ? "sources"
    : allowCustomMcp
      ? "mcp"
      : "pipedream";
  const [tab, setTab] = useState<ConnectorTab>(defaultTab);
  const [sources, setSources] = useState<PluginSourceView[]>([]);
  const [sourcesLoading, setSourcesLoading] = useState(false);

  // MCP fields (simple Name + URL by default; JSON mode optional)
  const [mcpJsonMode, setMcpJsonMode] = useState(false);
  const [mcpName, setMcpName] = useState("");
  const [mcpUrl, setMcpUrl] = useState("");
  const [raw, setRaw] = useState("");
  const [allowStdio, setAllowStdio] = useState(false);

  // OpenAPI 3.x fields
  const [oaName, setOaName] = useState("");
  const [oaSpec, setOaSpec] = useState("");
  const [oaOptionalOpen, setOaOptionalOpen] = useState(false);
  const [oaBaseUrl, setOaBaseUrl] = useState("");
  const [oaAuthType, setOaAuthType] = useState<OpenApiAuthTab>("none");
  const [oaHeaderName, setOaHeaderName] = useState("X-API-Key");
  const [oaSecret, setOaSecret] = useState("");
  const [oaAllowPrivate, setOaAllowPrivate] = useState(false);

  // Managed catalog config (.env auto-read + saved UI credentials)
  const [managedCfg, setManagedCfg] = useState<ManagedCatalogConfigView | null>(null);
  const [credSaving, setCredSaving] = useState(false);

  // Pipedream fields (credentials & guide default collapsed)
  const [pdCredOpen, setPdCredOpen] = useState(false);
  const [pdGuideOpen, setPdGuideOpen] = useState(false);
  const [pdAppSlug, setPdAppSlug] = useState("");
  const [pdProjectId, setPdProjectId] = useState("");
  const [pdClientId, setPdClientId] = useState("");
  const [pdClientSecret, setPdClientSecret] = useState("");
  const [pdSearchOpen, setPdSearchOpen] = useState(false);
  const [pdSearch, setPdSearch] = useState("");
  const [pdApps, setPdApps] = useState<PipedreamAppSummary[]>([]);
  const [pdSearching, setPdSearching] = useState(false);
  const [pdAuthBusy, setPdAuthBusy] = useState(false);

  // Composio fields (credentials & guide default collapsed)
  const [compCredOpen, setCompCredOpen] = useState(false);
  const [compGuideOpen, setCompGuideOpen] = useState(false);
  const [compMode, setCompMode] = useState<"personal_mcp" | "managed_catalog">("personal_mcp");
  const [compApiKey, setCompApiKey] = useState("");

  const openExternal = (url: string) => {
    if (bridge?.openExternalUrl) {
      void bridge.openExternalUrl(url);
      return;
    }
    if (typeof window !== "undefined") {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  };

  const applyManagedConfig = useCallback((cfg: ManagedCatalogConfigView) => {
    setManagedCfg(cfg);
    setPdProjectId(cfg.pipedream.projectId || "");
    setPdClientId(cfg.pipedream.clientId || "");
    setPdClientSecret("");
    setCompMode(cfg.composio.mode === "managed_catalog" ? "managed_catalog" : "personal_mcp");
    setCompApiKey("");
  }, []);

  const reloadSources = useCallback(async () => {
    if (!api?.getPluginManagement) return;
    setSourcesLoading(true);
    try {
      const mgmt = await api.getPluginManagement();
      setSources(mgmt.sources ?? []);
    } catch {
      // Keep previous list on transient error
    } finally {
      setSourcesLoading(false);
    }
  }, [api]);

  useEffect(() => {
    if (!open) return;
    setTab(defaultTab);
    setMcpJsonMode(false);
    setMcpName("");
    setMcpUrl("");
    setRaw("");
    setAllowStdio(false);
    setOaName("");
    setOaSpec("");
    setOaOptionalOpen(false);
    setOaBaseUrl("");
    setOaAuthType("none");
    setOaHeaderName("X-API-Key");
    setOaSecret("");
    setOaAllowPrivate(false);
    setPdCredOpen(false);
    setPdGuideOpen(false);
    setPdAppSlug("");
    setPdSearchOpen(false);
    setPdSearch("");
    setPdApps([]);
    setCompCredOpen(false);
    setCompGuideOpen(false);

    let cancelled = false;
    if (showSourcesTab) {
      void reloadSources();
    }
    if (api?.getManagedCatalogConfig) {
      void api
        .getManagedCatalogConfig()
        .then((cfg) => {
          if (!cancelled) applyManagedConfig(cfg);
        })
        .catch(() => {
          // Keep manual fallback if server doesn't support config endpoint yet
        });
    }
    return () => {
      cancelled = true;
    };
  }, [open, api, applyManagedConfig, showSourcesTab, reloadSources]);

  const pdConfigured = Boolean(managedCfg?.pipedream.configured);
  const compConfigured = Boolean(managedCfg?.composio.configured);

  const handleClearPipedreamCreds = async () => {
    if (!api?.saveManagedCatalogConfig) return;
    setCredSaving(true);
    dismissToast();
    try {
      const next = await api.saveManagedCatalogConfig({ pipedream: { clear: true } });
      applyManagedConfig(next);
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setCredSaving(false);
    }
  };

  const handleSearchPipedreamApps = async () => {
    if (!api?.listPipedreamApps) return;
    setPdSearching(true);
    dismissToast();
    try {
      const apps = await api.listPipedreamApps(pdSearch);
      setPdApps(apps);
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setPdSearching(false);
    }
  };

  const handlePipedreamBrowserAuth = async () => {
    if (!api?.createPipedreamConnectToken) return;
    setPdAuthBusy(true);
    dismissToast();
    try {
      const res = await api.createPipedreamConnectToken(pdAppSlug.trim() || undefined);
      if (res.connectLinkUrl) {
        openExternal(res.connectLinkUrl);
        showToast("info", t("pcPipedreamAuthOpened"));
      }
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setPdAuthBusy(false);
    }
  };

  const handleClearComposioCreds = async () => {
    if (!api?.saveManagedCatalogConfig) return;
    setCredSaving(true);
    dismissToast();
    try {
      const next = await api.saveManagedCatalogConfig({ composio: { clear: true } });
      applyManagedConfig(next);
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setCredSaving(false);
    }
  };

  const usesStdio = mcpJsonMode && /"command"\s*:/.test(raw);

  const canSubmit = (() => {
    if (tab === "mcp") {
      if (mcpJsonMode) return Boolean(raw.trim()) && (!usesStdio || allowStdio);
      return Boolean(mcpName.trim() && mcpUrl.trim());
    }
    if (tab === "openapi") {
      if (!oaName.trim() || !oaSpec.trim()) return false;
      if (oaAuthType === "bearer" && !oaSecret.trim()) return false;
      if (oaAuthType === "api_key_header" && (!oaHeaderName.trim() || !oaSecret.trim())) {
        return false;
      }
      return true;
    }
    if (tab === "pipedream") {
      if (!pdAppSlug.trim()) return false;
      return (
        pdConfigured ||
        Boolean(pdProjectId.trim() && pdClientId.trim() && pdClientSecret.trim())
      );
    }
    return compConfigured || Boolean(compApiKey.trim());
  })();

  const handleSubmit = () => {
    if (tab === "mcp") {
      const payload = mcpJsonMode
        ? raw
        : JSON.stringify(
            { mcpServers: { [mcpName.trim()]: { url: mcpUrl.trim() } } },
            null,
            2,
          );
      onSubmitMcp(payload);
      return;
    }
    if (tab === "openapi") {
      const auth: OpenApiAuthConfigInput =
        oaAuthType === "bearer"
          ? { type: "bearer", token: oaSecret.trim() }
          : oaAuthType === "api_key_header"
            ? {
                type: "api_key_header",
                header_name: oaHeaderName.trim(),
                value: oaSecret.trim(),
              }
            : { type: "none" };
      onSubmitOpenApi(oaName.trim(), oaSpec, {
        baseUrlOverride: oaBaseUrl.trim() || undefined,
        auth,
        allowPrivateEndpoint: oaAllowPrivate,
      });
      return;
    }
    if (tab === "pipedream") {
      onSubmitPipedream({
        appSlug: pdAppSlug.trim(),
        projectId: pdProjectId.trim() || undefined,
        clientId: pdClientId.trim() || undefined,
        clientSecret: pdClientSecret || undefined,
      });
      return;
    }
    onSubmitComposio({
      mode: compMode,
      apiKey: compApiKey || undefined,
    });
  };

  const submitLabel = (() => {
    if (tab === "composio") {
      return compConfigured && !compApiKey.trim()
        ? t("pcConnectorQuickConnect")
        : t("pcConnectorSaveAndConnect");
    }
    if (tab === "pipedream") {
      return !pdConfigured && pdClientSecret.trim()
        ? t("pcConnectorSaveAndConnect")
        : t("pcConnectorConnectSubmit");
    }
    return t("pcCustomMcpSubmit");
  })();

  const tabTipText = (() => {
    if (tab === "sources") return t("pcSourcesTip");
    if (tab === "mcp") return t("pcMcpTip");
    if (tab === "openapi") return t("pcOpenApiTip");
    if (tab === "pipedream") {
      return managedCfg?.pipedream.source === "env"
        ? `${t("pcPipedreamHint")} ${t("pcCredEnvHint")}`
        : t("pcPipedreamHint");
    }
    const base = compConfigured ? t("pcComposioReadyHint") : t("pcComposioHint");
    return managedCfg?.composio.source === "env" ? `${base} ${t("pcCredEnvHint")}` : base;
  })();

  const sourceBadge = (source: "saved" | "env" | "none" | undefined) => {
    if (source === "saved") {
      return (
        <Badge size="sm" tone="success">
          {t("pcCredSourceSaved")}
        </Badge>
      );
    }
    if (source === "env") {
      return (
        <Badge size="sm" tone="accent">
          {t("pcCredSourceEnv")}
        </Badge>
      );
    }
    return (
      <Badge size="sm" tone="warning">
        {t("pcCredSourceNone")}
      </Badge>
    );
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t("pcAddCustomMcp")}
      icon={<SlidersHorizontal strokeWidth={1.75} />}
      size={tab === "sources" ? "lg" : "md"}
      closeLabel={t("close")}
      footer={
        tab === "sources" ? (
          <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t("close")}
          </Button>
        ) : (
          <>
            <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={!canSubmit}
              onClick={handleSubmit}
            >
              {submitLabel}
            </Button>
          </>
        )
      }
    >
      <div className="space-y-3.5">
        <div className="flex items-center justify-between gap-2">
          <SegmentedControl<ConnectorTab>
            ariaLabel={t("pcAddCustomMcp")}
            size="xs"
            value={tab}
            onChange={(next) => {
              setTab(next);
            }}
            options={[
              ...(showSourcesTab
                ? [{ value: "sources" as const, label: t("pcConnectorTabSources") }]
                : []),
              ...(allowCustomMcp
                ? [
                    { value: "mcp" as const, label: t("pcConnectorTabMcp") },
                    { value: "openapi" as const, label: t("pcConnectorTabOpenApi") },
                  ]
                : []),
              ...(allowCustomSources
                ? [
                    { value: "pipedream" as const, label: t("pcConnectorTabPipedream") },
                    { value: "composio" as const, label: t("pcConnectorTabComposio") },
                  ]
                : []),
            ]}
          />
          <Tooltip content={tabTipText} side="left">
            <button
              type="button"
              aria-label={tabTipText}
              className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[var(--text-tertiary)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--text-primary)] focus:outline-none focus-visible:ring-1 focus-visible:ring-[var(--accent)]"
            >
              <HelpCircle className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          </Tooltip>
        </div>

        {tab === "sources" && (
          <div className="max-h-[60vh] overflow-y-auto pr-1">
            {sourcesLoading && sources.length === 0 ? (
              <div className="flex justify-center py-8">
                <Spinner size={18} />
              </div>
            ) : (
              <PluginSourcesPanel
                api={api}
                locale={locale}
                sources={sources}
                disabled={disabled}
                onChanged={async () => {
                  await reloadSources();
                  await onSourcesChanged?.();
                }}
              />
            )}
          </div>
        )}

        {tab === "mcp" && (
          <div className="space-y-3">
            {!mcpJsonMode ? (
              <>
                <Input
                  label={t("pcMcpNameLabel")}
                  value={mcpName}
                  placeholder={t("pcMcpNamePlaceholder")}
                  onChange={(e) => setMcpName(e.target.value)}
                />
                <Input
                  label={t("pcMcpUrlLabel")}
                  value={mcpUrl}
                  placeholder={t("pcMcpUrlPlaceholder")}
                  onChange={(e) => setMcpUrl(e.target.value)}
                />
              </>
            ) : (
              <>
                <Textarea
                  label={t("pcCustomMcpLabel")}
                  value={raw}
                  rows={8}
                  fieldClassName="font-mono text-caption"
                  placeholder={
                    '{\n  "mcpServers": {\n    "my-server": { "url": "https://example.com/mcp" }\n  }\n}'
                  }
                  onChange={(e) => setRaw(e.target.value)}
                />
                {usesStdio && (
                  <label
                    className={cn(
                      "flex items-center justify-between gap-3 text-caption text-[var(--text-secondary)]",
                    )}
                  >
                    {t("pcCustomMcpStdioConfirm")}
                    <Switch
                      checked={allowStdio}
                      onCheckedChange={setAllowStdio}
                      ariaLabel={t("pcCustomMcpStdioConfirm")}
                      size="sm"
                    />
                  </label>
                )}
              </>
            )}
            <button
              type="button"
              className="text-micro text-[var(--text-tertiary)] hover:text-[var(--accent)] focus:outline-none"
              onClick={() => setMcpJsonMode((prev) => !prev)}
            >
              {mcpJsonMode ? t("pcMcpSwitchToSimple") : t("pcMcpSwitchToJson")}
            </button>
          </div>
        )}

        {tab === "openapi" && (
          <div className="space-y-3">
            <Input
              label={t("pcOpenApiNameLabel")}
              value={oaName}
              placeholder={t("pcOpenApiNamePlaceholder")}
              onChange={(e) => setOaName(e.target.value)}
            />

            <Textarea
              label={t("pcOpenApiSpecLabel")}
              value={oaSpec}
              rows={7}
              fieldClassName="font-mono text-caption"
              placeholder={
                'openapi: 3.1.0\ninfo:\n  title: Internal API\n  version: 1.0.0\nservers:\n  - url: https://api.example.com\npaths:\n  /orders:\n    get:\n      operationId: listOrders'
              }
              onChange={(e) => setOaSpec(e.target.value)}
            />

            <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--surface-sunken)]">
              <button
                type="button"
                className="flex w-full items-center justify-between px-3 py-2 text-caption font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] focus:outline-none"
                onClick={() => setOaOptionalOpen((prev) => !prev)}
              >
                <span>{t("pcOpenApiOptionalToggle")}</span>
                {oaOptionalOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" />
                )}
              </button>
              {oaOptionalOpen && (
                <div className="space-y-3 border-t border-[var(--border-subtle)] p-3">
                  <Input
                    label={t("pcOpenApiBaseUrlLabel")}
                    value={oaBaseUrl}
                    placeholder={t("pcOpenApiBaseUrlPlaceholder")}
                    onChange={(e) => setOaBaseUrl(e.target.value)}
                  />
                  <div className="space-y-2">
                    <span className="block text-caption font-medium text-[var(--text-secondary)]">
                      {t("pcOpenApiAuthLabel")}
                    </span>
                    <SegmentedControl<OpenApiAuthTab>
                      ariaLabel={t("pcOpenApiAuthLabel")}
                      size="xs"
                      value={oaAuthType}
                      onChange={setOaAuthType}
                      options={[
                        { value: "none", label: t("pcOpenApiAuthNone") },
                        { value: "bearer", label: t("pcOpenApiAuthBearer") },
                        { value: "api_key_header", label: t("pcOpenApiAuthApiKeyHeader") },
                      ]}
                    />
                    {oaAuthType === "bearer" && (
                      <Input
                        label={t("pcOpenApiAuthSecretLabel")}
                        type="password"
                        value={oaSecret}
                        onChange={(e) => setOaSecret(e.target.value)}
                      />
                    )}
                    {oaAuthType === "api_key_header" && (
                      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                        <Input
                          label={t("pcOpenApiAuthHeaderName")}
                          value={oaHeaderName}
                          onChange={(e) => setOaHeaderName(e.target.value)}
                        />
                        <Input
                          label={t("pcOpenApiAuthSecretLabel")}
                          type="password"
                          value={oaSecret}
                          onChange={(e) => setOaSecret(e.target.value)}
                        />
                      </div>
                    )}
                  </div>
                  <label className="flex items-center justify-between gap-3 text-caption text-[var(--text-secondary)]">
                    {t("pcOpenApiAllowPrivate")}
                    <Switch
                      checked={oaAllowPrivate}
                      onCheckedChange={setOaAllowPrivate}
                      ariaLabel={t("pcOpenApiAllowPrivate")}
                      size="sm"
                    />
                  </label>
                </div>
              )}
            </div>
          </div>
        )}

        {tab === "pipedream" && (
          <div className="space-y-3">
            {/* Collapsible Platform Keys (default collapsed; auto-saved on Connect) */}
            <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--surface-sunken)]">
              <div className="flex items-center justify-between gap-2 px-3 py-2">
                <button
                  type="button"
                  className="flex min-w-0 flex-1 items-center gap-2 text-left focus:outline-none"
                  onClick={() => setPdCredOpen((prev) => !prev)}
                >
                  {pdCredOpen ? (
                    <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--text-tertiary)]" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--text-tertiary)]" />
                  )}
                  <span className="text-caption font-medium text-[var(--text-primary)]">
                    {t("pcCredCardTitle")}
                  </span>
                  {sourceBadge(managedCfg?.pipedream.source)}
                </button>
                <div className="flex shrink-0 items-center gap-1.5">
                  {managedCfg?.pipedream.source === "saved" && api?.saveManagedCatalogConfig && (
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={credSaving}
                      onClick={() => void handleClearPipedreamCreds()}
                    >
                      {t("pcCredClearBtn")}
                    </Button>
                  )}
                  <button
                    type="button"
                    className="text-micro text-[var(--accent)] hover:underline focus:outline-none"
                    onClick={() => setPdCredOpen((prev) => !prev)}
                  >
                    {pdCredOpen
                      ? t("close")
                      : pdConfigured
                        ? t("pcCredEditBtn")
                        : t("pcCredConfigureBtn")}
                  </button>
                </div>
              </div>

              {pdCredOpen && (
                <div className="space-y-2.5 border-t border-[var(--border-subtle)] p-3">
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    <Input
                      label={t("pcPipedreamProjectId")}
                      value={pdProjectId}
                      placeholder="proj_xxxxxxx"
                      onChange={(e) => setPdProjectId(e.target.value)}
                    />
                    <Input
                      label={t("pcPipedreamClientId")}
                      value={pdClientId}
                      onChange={(e) => setPdClientId(e.target.value)}
                    />
                  </div>
                  <Input
                    label={t("pcPipedreamClientSecret")}
                    type="password"
                    value={pdClientSecret}
                    placeholder={
                      managedCfg?.pipedream.hasClientSecret ? t("pcCredSecretKeepHint") : ""
                    }
                    onChange={(e) => setPdClientSecret(e.target.value)}
                  />

                  <button
                    type="button"
                    className="inline-flex items-center gap-1 text-micro text-[var(--accent)] hover:underline focus:outline-none"
                    onClick={() => setPdGuideOpen((prev) => !prev)}
                  >
                    {pdGuideOpen ? (
                      <ChevronDown className="h-3 w-3" />
                    ) : (
                      <ChevronRight className="h-3 w-3" />
                    )}
                    {t("pcPipedreamGuideTitle")}
                  </button>

                  {pdGuideOpen && (
                    <div className="space-y-1.5 rounded-[var(--radius-sm)] bg-[var(--surface-card)] px-2.5 py-2 text-micro text-[var(--text-secondary)]">
                      <div className="flex items-center justify-between gap-2">
                        <span>{t("pcPipedreamGuideStep1")}</span>
                        <button
                          type="button"
                          className="inline-flex shrink-0 items-center gap-0.5 text-[var(--accent)] hover:underline focus:outline-none"
                          onClick={() => openExternal(PIPEDREAM_GUIDE_LINKS.projects)}
                        >
                          {t("pcPipedreamGuideProject")}
                          <ExternalLink className="h-3 w-3" />
                        </button>
                      </div>
                      <div className="flex items-center justify-between gap-2">
                        <span>{t("pcPipedreamGuideStep2")}</span>
                        <button
                          type="button"
                          className="inline-flex shrink-0 items-center gap-0.5 text-[var(--accent)] hover:underline focus:outline-none"
                          onClick={() => openExternal(PIPEDREAM_GUIDE_LINKS.oauth)}
                        >
                          {t("pcPipedreamGuideOAuth")}
                          <ExternalLink className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* Required App input + compact optional search & browser sign-in */}
            <div className="space-y-2.5">
              <div className="flex items-end gap-2">
                <div className="min-w-0 flex-1">
                  <Input
                    label={t("pcPipedreamAppSlug")}
                    value={pdAppSlug}
                    placeholder={t("pcPipedreamAppSlugPlaceholder")}
                    onChange={(e) => setPdAppSlug(e.target.value)}
                  />
                </div>
                {pdConfigured && api?.listPipedreamApps && (
                  <Tooltip content={t("pcPipedreamSearchBtn")} side="top">
                    <Button
                      size="sm"
                      variant="secondary"
                      aria-label={t("pcPipedreamSearchBtn")}
                      onClick={() => setPdSearchOpen((prev) => !prev)}
                    >
                      <Search className="h-3.5 w-3.5" />
                    </Button>
                  </Tooltip>
                )}
                {pdConfigured && api?.createPipedreamConnectToken && (
                  <Button
                    size="sm"
                    variant="secondary"
                    loading={pdAuthBusy}
                    leftIcon={<ExternalLink className="h-3.5 w-3.5" />}
                    onClick={() => void handlePipedreamBrowserAuth()}
                  >
                    {t("pcPipedreamAuthBtn")}
                  </Button>
                )}
              </div>

              {pdConfigured && pdSearchOpen && api?.listPipedreamApps && (
                <div className="space-y-2">
                  <div className="flex items-center gap-2">
                    <Input
                      value={pdSearch}
                      placeholder={t("pcPipedreamSearchPlaceholder")}
                      onChange={(e) => setPdSearch(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleSearchPipedreamApps();
                        }
                      }}
                    />
                    <Button
                      size="sm"
                      variant="secondary"
                      loading={pdSearching}
                      onClick={() => void handleSearchPipedreamApps()}
                    >
                      {t("pcPipedreamSearchBtn")}
                    </Button>
                  </div>
                  {pdApps.length > 0 && (
                    <div className="max-h-32 overflow-y-auto rounded-[var(--radius-sm)] border border-[var(--border-subtle)] divide-y divide-[var(--border-subtle)]">
                      {pdApps.slice(0, 20).map((app) => (
                        <button
                          key={app.nameSlug}
                          type="button"
                          className={cn(
                            "flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-caption hover:bg-[var(--surface-hover)] focus:outline-none",
                            pdAppSlug === app.nameSlug && "bg-[var(--surface-hover)]",
                          )}
                          onClick={() => {
                            setPdAppSlug(app.nameSlug);
                            setPdSearchOpen(false);
                          }}
                        >
                          <span className="truncate font-medium text-[var(--text-primary)]">
                            {app.name}
                          </span>
                          <span className="shrink-0 font-mono text-micro text-[var(--text-tertiary)]">
                            {app.nameSlug}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        )}

        {tab === "composio" && (
          <div className="space-y-3">
            {/* Collapsible Platform Keys (default collapsed; single Save & Connect button below) */}
            <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--surface-sunken)]">
              <div className="flex items-center justify-between gap-2 px-3 py-2">
                <button
                  type="button"
                  className="flex min-w-0 flex-1 items-center gap-2 text-left focus:outline-none"
                  onClick={() => setCompCredOpen((prev) => !prev)}
                >
                  {compCredOpen ? (
                    <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--text-tertiary)]" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--text-tertiary)]" />
                  )}
                  <span className="text-caption font-medium text-[var(--text-primary)]">
                    {t("pcCredCardTitle")}
                  </span>
                  {sourceBadge(managedCfg?.composio.source)}
                </button>
                <div className="flex shrink-0 items-center gap-1.5">
                  {managedCfg?.composio.source === "saved" && api?.saveManagedCatalogConfig && (
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={credSaving}
                      onClick={() => void handleClearComposioCreds()}
                    >
                      {t("pcCredClearBtn")}
                    </Button>
                  )}
                  <button
                    type="button"
                    className="text-micro text-[var(--accent)] hover:underline focus:outline-none"
                    onClick={() => setCompCredOpen((prev) => !prev)}
                  >
                    {compCredOpen
                      ? t("close")
                      : compConfigured
                        ? t("pcCredEditBtn")
                        : t("pcCredConfigureBtn")}
                  </button>
                </div>
              </div>

              {compCredOpen && (
                <div className="space-y-2.5 border-t border-[var(--border-subtle)] p-3">
                  <Input
                    label={t("pcComposioApiKeyLabel")}
                    type="password"
                    value={compApiKey}
                    placeholder={
                      managedCfg?.composio.hasApiKey
                        ? t("pcCredSecretKeepHint")
                        : t("pcComposioApiKeyPlaceholder")
                    }
                    onChange={(e) => setCompApiKey(e.target.value)}
                  />

                  <button
                    type="button"
                    className="inline-flex items-center gap-1 text-micro text-[var(--accent)] hover:underline focus:outline-none"
                    onClick={() => setCompGuideOpen((prev) => !prev)}
                  >
                    {compGuideOpen ? (
                      <ChevronDown className="h-3 w-3" />
                    ) : (
                      <ChevronRight className="h-3 w-3" />
                    )}
                    {t("pcComposioGuideTitle")}
                  </button>

                  {compGuideOpen && (
                    <div className="space-y-1.5 rounded-[var(--radius-sm)] bg-[var(--surface-card)] px-2.5 py-2 text-micro text-[var(--text-secondary)]">
                      <div>{t("pcComposioGuideStep1")}</div>
                      <div className="flex items-center justify-between gap-2">
                        <span>{t("pcComposioGuideStep2")}</span>
                        <button
                          type="button"
                          className="inline-flex shrink-0 items-center gap-0.5 text-[var(--accent)] hover:underline focus:outline-none"
                          onClick={() => openExternal(COMPOSIO_GUIDE_LINKS.settings)}
                        >
                          {t("pcComposioGuideConsole")}
                          <ExternalLink className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
      {toastPortal}
    </Modal>
  );
}

function onlineAppHue(id: string): number {
  let hash = 0;
  for (let i = 0; i < id.length; i += 1) {
    hash = (hash * 31 + id.charCodeAt(i)) % 360;
  }
  return hash;
}

function OnlineAppIcon({
  app,
  size = "md",
  thirdParty = false,
  locale = "zh-CN",
}: {
  app: OnlineDirectoryApp;
  size?: "sm" | "md" | "lg";
  thirdParty?: boolean;
  locale?: Locale;
}) {
  const [failed, setFailed] = useState(false);
  const initial = (app.title.trim()[0] || "A").toUpperCase();
  const mark =
    app.iconUrl && !failed ? (
      <span className="bs-plugin-mark" data-size={size} data-logo="true" aria-hidden="true">
        <img src={app.iconUrl} alt="" draggable={false} onError={() => setFailed(true)} />
      </span>
    ) : (
      <span
        className="bs-plugin-mark text-body-sm font-semibold"
        data-size={size}
        style={markStyle(onlineAppHue(app.id), 68)}
        aria-hidden="true"
      >
        {initial}
      </span>
    );
  if (!thirdParty) return mark;
  return (
    <span className="bs-plugin-mark-wrap">
      {mark}
      <span className="bs-plugin-third-party-badge" data-testid="third-party-logo-badge">
        {translate(locale, "pcThirdPartyBadge")}
      </span>
    </span>
  );
}

/** Plain defaults (e.g. `127.0.0.1`) the install form starts with; secrets are never prefilled. */
function onlineFieldDefaults(app: OnlineDirectoryApp): Record<string, string> {
  const out: Record<string, string> = {};
  for (const field of app.fields) {
    if (field.defaultValue && !field.secret) out[field.key] = field.defaultValue;
  }
  return out;
}

function OnlineAppInstallModal({
  app: listApp,
  api,
  bridge,
  locale,
  busy,
  onOpenChange,
  onInstall,
}: {
  app: OnlineDirectoryApp | null;
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  busy: boolean;
  onOpenChange: (open: boolean) => void;
  onInstall: (
    app: OnlineDirectoryApp,
    values: Record<string, string>,
    confirmLocalPackage: boolean,
    platform?: ManagedCatalogConfigUpdate,
  ) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);
  const [values, setValues] = useState<Record<string, string>>({});
  const [confirmLocal, setConfirmLocal] = useState(false);
  const [oauthBusy, setOauthBusy] = useState(false);
  // ModelScope list cards only carry display data; the install recipe comes from the detail call.
  const [resolved, setResolved] = useState<OnlineDirectoryApp | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);
  // Pipedream / Composio account credentials are only asked for once an app is being added.
  const [platformStatus, setPlatformStatus] = useState<ManagedCatalogConfigView | null>(null);
  const [platformLoading, setPlatformLoading] = useState(false);
  const [platformValues, setPlatformValues] = useState<Record<string, string>>({});
  const [platformGuideOpen, setPlatformGuideOpen] = useState(false);

  useEffect(() => {
    setConfirmLocal(false);
    setResolved(null);
    setDetailError(null);
    setValues(listApp ? onlineFieldDefaults(listApp) : {});
    if (!listApp?.needsDetail || !api?.getOnlineDirectoryApp) {
      setDetailLoading(false);
      return;
    }
    let cancelled = false;
    setDetailLoading(true);
    api
      .getOnlineDirectoryApp(listApp.id)
      .then((detail) => {
        if (cancelled) return;
        setResolved(detail);
        setValues(onlineFieldDefaults(detail));
      })
      .catch((err) => {
        if (!cancelled) setDetailError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setDetailLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [listApp, api]);

  useEffect(() => {
    setPlatformStatus(null);
    setPlatformValues({});
    setPlatformGuideOpen(false);
    if (
      !listApp ||
      (listApp.installKind !== "pipedream_oauth" && listApp.installKind !== "composio_oauth") ||
      !api?.getManagedCatalogConfig
    ) {
      setPlatformLoading(false);
      return;
    }
    let cancelled = false;
    setPlatformLoading(true);
    api
      .getManagedCatalogConfig()
      .then((status) => {
        if (!cancelled) setPlatformStatus(status);
      })
      .catch(() => undefined)
      .finally(() => {
        if (!cancelled) setPlatformLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [listApp, api]);

  const app = resolved ?? listApp;
  if (!app) return null;

  const openExternal = (url: string) => {
    if (bridge?.openExternalUrl) {
      void bridge.openExternalUrl(url);
      return;
    }
    if (typeof window !== "undefined") {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  };

  const handleOAuthLogin = async () => {
    setOauthBusy(true);
    dismissToast();
    try {
      if (platformMissing && platformPayload && api?.saveManagedCatalogConfig) {
        const updated = await api.saveManagedCatalogConfig(platformPayload);
        setPlatformStatus(updated);
      }
      if (app.installKind === "pipedream_oauth" && api?.createPipedreamConnectToken) {
        const res = await api.createPipedreamConnectToken(app.appSlug ?? undefined);
        if (res.connectLinkUrl) {
          openExternal(res.connectLinkUrl);
          showToast("info", t("pcOnlineOAuthOpened"));
        }
      } else if (
        app.installKind === "composio_oauth" &&
        api?.initiateComposioConnection &&
        app.appSlug
      ) {
        const res = await api.initiateComposioConnection(app.appSlug);
        if (res.redirectUrl) {
          openExternal(res.redirectUrl);
          showToast("info", t("pcOnlineOAuthOpened"));
        }
      } else if (app.websiteUrl) {
        openExternal(app.websiteUrl);
        showToast("info", t("pcOnlineOAuthOpened"));
      }
    } catch (err) {
      showToast("danger", err instanceof Error ? err.message : String(err));
    } finally {
      setOauthBusy(false);
    }
  };

  const missingRequired = app.fields.some((f) => f.required && !(values[f.key] ?? "").trim());

  const isPipedream = app.installKind === "pipedream_oauth";
  const isComposio = app.installKind === "composio_oauth";
  const platformMissing =
    (isPipedream && platformStatus !== null && !platformStatus.pipedream.configured) ||
    (isComposio && platformStatus !== null && !platformStatus.composio.configured);
  const platformFields: { key: string; label: string; secret: boolean }[] = isPipedream
    ? [
        { key: "projectId", label: t("pcPipedreamProjectId"), secret: false },
        { key: "clientId", label: t("pcPipedreamClientId"), secret: false },
        { key: "clientSecret", label: t("pcPipedreamClientSecret"), secret: true },
      ]
    : [{ key: "apiKey", label: t("pcComposioApiKeyLabel"), secret: true }];
  const platformFilled = platformFields.every((f) => (platformValues[f.key] ?? "").trim());
  const platformPayload: ManagedCatalogConfigUpdate | undefined = !platformMissing
    ? undefined
    : isPipedream
      ? {
          pipedream: {
            projectId: platformValues.projectId?.trim(),
            clientId: platformValues.clientId?.trim(),
            clientSecret: platformValues.clientSecret?.trim(),
          },
        }
      : { composio: { mode: "personal_mcp", apiKey: platformValues.apiKey?.trim() } };

  const needsLocalConfirm =
    app.installKind === "local_package" ||
    (app.installKind === "github_package" && Boolean(app.requiresLocalConfirm));
  const canInstall =
    !app.installed &&
    !detailLoading &&
    !detailError &&
    !platformLoading &&
    app.installKind !== "unsupported" &&
    !missingRequired &&
    (!needsLocalConfirm || confirmLocal) &&
    (!platformMissing || platformFilled);
  // Setup UI only once the recipe is known (a list card has no fields or install kind yet).
  const showSetup = !app.installed && !detailLoading && !detailError;

  const displayTitle = locale === "zh-CN" ? app.titleZh || app.title : app.title;
  const isThirdPartyApp = app.source === "github_community";
  const displayDesc = formatThirdPartyDescription(
    locale === "zh-CN" ? app.descriptionZh || app.description : app.description || app.descriptionZh || "",
    isThirdPartyApp,
    locale,
  );

  const sourceLabel =
    app.source === "pipedream"
      ? "Pipedream"
      : app.source === "composio"
        ? "Composio"
        : app.source === "github_community"
          ? t("pcOnlineSourceGitHub")
          : app.source === "modelscope"
            ? t("pcOnlineSourceModelScope")
            : "MCP Registry";
  const kindLabel = t(
    app.installKind === "remote_free"
      ? "pcOnlineKindFree"
      : app.installKind === "remote_key"
        ? "pcOnlineKindKey"
        : app.installKind === "local_package"
          ? "pcOnlineKindLocal"
          : app.installKind === "github_package"
            ? "pcOnlineKindGithub"
            : app.installKind === "unsupported"
              ? "pcOnlineKindUnsupported"
              : "pcOnlineKindOAuth",
  );
  const stepKeys: AppMessageKey[] =
    app.installKind === "remote_free"
      ? ["pcOStepFree1", "pcOStepFree2"]
      : app.installKind === "remote_key"
        ? ["pcOStepKey1", "pcOStepKey2", "pcOStepKey3"]
        : app.installKind === "local_package"
          ? ["pcOStepLocal1", "pcOStepLocal2", "pcOStepLocal3"]
          : app.installKind === "github_package"
            ? ["pcOStepGithub1", "pcOStepGithub2", "pcOStepGithub3"]
            : app.installKind === "unsupported"
              ? []
              : ["pcOStepOAuth1", "pcOStepOAuth2", "pcOStepOAuth3"];
  const needsFields =
    (app.installKind === "remote_key" ||
      app.installKind === "local_package" ||
      app.installKind === "github_package") &&
    app.fields.length > 0;
  const websiteLabel = app.installKind === "remote_key" ? t("pcOnlineGetKeyWebsite") : t("pcWebsite");

  const infoRows = [
    { label: t("pcInfoSource"), value: sourceLabel },
    { label: t("pcStatVersion"), value: app.version ? `v${app.version.replace(/^v/i, "")}` : "—" },
    { label: t("pcInfoInstallMethod"), value: kindLabel },
    ...(app.endpointUrl
      ? [{ label: t("pcInfoEndpoint"), value: app.endpointUrl, mono: true }]
      : []),
    ...(app.packageCommand
      ? [
          {
            label: t("pcInfoCommand"),
            value: [app.packageCommand, ...(app.packageArgs ?? [])].join(" "),
            mono: true,
          },
        ]
      : []),
    ...(app.repositoryUrl
      ? [{ label: t("pcRepository"), value: app.repositoryUrl, mono: true }]
      : []),
    { label: "ID", value: app.id, mono: true },
  ];

  return (
    <DialogPrimitive.Root open onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay bs-plugin-detail-overlay" />
        <DialogPrimitive.Content
          aria-label={displayTitle}
          data-testid="online-app-detail"
          className="bs-plugin-detail-modal"
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            (e.currentTarget as HTMLElement | null)?.focus();
          }}
        >
          <DialogPrimitive.Title className="sr-only">{displayTitle}</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">{displayDesc}</DialogPrimitive.Description>

          <div className="bs-plugin-detail-topbar">
            <button
              type="button"
              className="bs-plugin-detail-back"
              onClick={() => onOpenChange(false)}
              data-testid="online-app-back"
            >
              <ChevronRight className="w-4 h-4 rotate-180" strokeWidth={1.75} />
              <span>{t("pcNavExplore")}</span>
            </button>
            <IconButton size="sm" pill label={t("close")} onClick={() => onOpenChange(false)}>
              <X strokeWidth={1.75} />
            </IconButton>
          </div>

          <div className="bs-plugin-detail-scroll">
            <div className="bs-plugin-detail-inner">
              <div className="bs-plugin-detail-hero">
                <div className="flex items-start gap-4 min-w-0 flex-1">
                  <OnlineAppIcon app={app} size="lg" thirdParty={isThirdPartyApp} locale={locale} />
                  <div className="min-w-0 flex-1">
                    <h3 className="truncate text-h2 text-[var(--text-primary)]">{displayTitle}</h3>
                    <div className="bs-detail-subline">
                      <span>{sourceLabel}</span>
                      {app.websiteUrl && (
                        <button
                          type="button"
                          className="bs-detail-link"
                          onClick={() => openExternal(app.websiteUrl!)}
                        >
                          {websiteLabel}
                          <ExternalLink strokeWidth={1.75} />
                        </button>
                      )}
                    </div>
                  </div>
                </div>
                <div className="shrink-0 pt-0.5">
                  <Button
                    size="sm"
                    pill
                    variant="primary"
                    leftIcon={app.installed ? undefined : <Plus strokeWidth={1.75} />}
                    loading={busy}
                    disabled={!canInstall}
                    onClick={() => onInstall(app, values, confirmLocal, platformPayload)}
                  >
                    {app.installed ? t("pcOnlineInstalledBadge") : t("pcInstall")}
                  </Button>
                </div>
              </div>

              {displayDesc && <p className="bs-detail-lead">{displayDesc}</p>}

              {detailLoading && (
                <div
                  className="mt-4 flex items-center gap-2 text-caption text-[var(--text-secondary)]"
                  data-testid="online-app-detail-loading"
                >
                  <Spinner size={14} />
                  {t("pcOnlineDetailLoading")}
                </div>
              )}
              {detailError && (
                <div className="mt-4">
                  <Banner tone="danger" heading={t("pcOnlineDetailFailed")}>
                    {detailError}
                  </Banner>
                </div>
              )}
              {!detailLoading && !detailError && app.installKind === "unsupported" && (
                <div className="mt-4">
                  <Banner tone="info" data-testid="online-app-unsupported">
                    {t("pcOnlineUnsupportedNote")}
                  </Banner>
                </div>
              )}

              {showSetup && stepKeys.length > 0 && (
                <DetailSteps
                  testId="online-app-steps"
                  summary={t("pcInstallSteps")}
                  steps={stepKeys.map((key) => t(key))}
                  defaultOpen
                  intro={app.installKind === "remote_free" ? t("pcOnlineFreeReadyNote") : undefined}
                />
              )}

              {showSetup && needsFields && (
                <div className="bs-detail-form" data-testid="online-app-fields">
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("pcProviderSetup")}
                  </p>
                  {app.fields.map((field) => (
                    <div key={field.key} className="space-y-1">
                      <Input
                        label={field.required ? `${field.label} *` : field.label}
                        type={field.secret ? "password" : "text"}
                        value={values[field.key] ?? ""}
                        placeholder={field.description ?? ""}
                        onChange={(e) =>
                          setValues((prev) => ({ ...prev, [field.key]: e.target.value }))
                        }
                      />
                      {field.description && (
                        <p className="text-micro text-[var(--text-tertiary)]">{field.description}</p>
                      )}
                    </div>
                  ))}
                </div>
              )}

              {showSetup && needsLocalConfirm && (
                <label className="bs-detail-form flex items-center justify-between gap-3 text-caption text-[var(--text-secondary)]">
                  <span>{t("pcOnlineLocalConfirm")}</span>
                  <Switch
                    checked={confirmLocal}
                    onCheckedChange={setConfirmLocal}
                    ariaLabel={t("pcOnlineLocalConfirm")}
                    size="sm"
                  />
                </label>
              )}

              {showSetup && platformMissing && (
                <div className="bs-detail-form" data-testid="online-app-platform">
                  <p className="text-caption text-[var(--text-secondary)]">
                    {isPipedream ? t("pcOnlinePlatformPipedream") : t("pcOnlinePlatformComposio")}
                  </p>
                  {platformFields.map((field) => (
                    <Input
                      key={field.key}
                      label={`${field.label} *`}
                      type={field.secret ? "password" : "text"}
                      value={platformValues[field.key] ?? ""}
                      onChange={(e) =>
                        setPlatformValues((prev) => ({ ...prev, [field.key]: e.target.value }))
                      }
                    />
                  ))}
                  <button
                    type="button"
                    className="inline-flex items-center gap-1 text-micro text-[var(--accent)] hover:underline focus:outline-none"
                    onClick={() => setPlatformGuideOpen((prev) => !prev)}
                  >
                    {platformGuideOpen ? (
                      <ChevronDown className="h-3 w-3" />
                    ) : (
                      <ChevronRight className="h-3 w-3" />
                    )}
                    {t("pcPipedreamGuideTitle")}
                  </button>
                  {platformGuideOpen && (
                    <div className="flex flex-wrap gap-x-4 gap-y-1 text-micro">
                      {(isPipedream
                        ? [
                            [t("pcPipedreamGuideProject"), PIPEDREAM_GUIDE_LINKS.projects],
                            [t("pcPipedreamGuideOAuth"), PIPEDREAM_GUIDE_LINKS.oauth],
                            [t("pcPipedreamGuideDocs"), PIPEDREAM_GUIDE_LINKS.docs],
                          ]
                        : [
                            [t("pcComposioGuideConsole"), COMPOSIO_GUIDE_LINKS.settings],
                            [t("pcComposioGuideDocs"), COMPOSIO_GUIDE_LINKS.docs],
                          ]
                      ).map(([label, url]) => (
                        <button
                          key={url}
                          type="button"
                          className="inline-flex items-center gap-0.5 text-[var(--accent)] hover:underline focus:outline-none"
                          onClick={() => openExternal(url)}
                        >
                          {label}
                          <ExternalLink className="h-3 w-3" />
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )}

              {showSetup &&
                (app.installKind === "pipedream_oauth" || app.installKind === "composio_oauth") && (
                  <div className="bs-detail-form">
                    <p className="text-caption text-[var(--text-secondary)]">
                      {t("pcOnlineOAuthStep1")}
                    </p>
                    <div>
                      <Button
                        size="sm"
                        variant="secondary"
                        loading={oauthBusy}
                        disabled={platformLoading || (platformMissing && !platformFilled)}
                        leftIcon={<ExternalLink className="h-3.5 w-3.5" />}
                        onClick={() => void handleOAuthLogin()}
                      >
                        {t("pcOnlineOAuthBtn")}
                      </Button>
                    </div>
                  </div>
                )}

              <DetailSection title={t("pcInformation")}>
                <DetailInfoCard testId="online-app-info" rows={infoRows} />
              </DetailSection>
            </div>
          </div>
          {toastPortal}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
