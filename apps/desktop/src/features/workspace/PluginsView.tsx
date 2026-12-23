import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type CSSProperties,
  type FormEvent,
  type ReactNode,
} from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  Blocks,
  ChevronRight,
  LayoutGrid,
  Lock,
  PackageCheck,
  Pencil,
  Plus,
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
  Spinner,
  Switch,
  Textarea,
  type BadgeTone,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  PluginCategoryId,
  PluginItem,
  PluginSkillSummary,
} from "../../lib/types";
import { PLUGIN_CATEGORIES, categoryMeta } from "../plugins/pluginCategories";
import { builtinPluginIcon } from "../plugins/pluginIcons";
import { ConnectionPanel } from "../plugins/ConnectionPanel";

export type PluginCenterView =
  | "featured"
  | "all"
  | "installed"
  | "skills"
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
  /** Close handler when rendered inside `PluginCenterModal`. */
  onClose?: () => void;
}

export interface PluginCenterModalProps extends Omit<PluginsViewProps, "onClose"> {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

type SkillScope = "all" | "shared" | "bot" | "plugin";

const skillScopeOf = (skill: PluginSkillSummary): Exclude<SkillScope, "all"> =>
  skill.sourcePluginId ? "plugin" : skill.botId ? "bot" : "shared";

const ATTENTION_STATES = new Set(["needs_auth", "error", "revoked"]);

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
  onClose,
}: PluginsViewProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const [view, setView] = useState<PluginCenterView>(initialView);
  useEffect(() => {
    setView(initialView);
  }, [initialView]);
  const [query, setQuery] = useState("");
  const [plugins, setPlugins] = useState<PluginItem[] | null>(null);
  const [skills, setSkills] = useState<PluginSkillSummary[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [detailId, setDetailId] = useState<string | null>(null);
  const [focusSetup, setFocusSetup] = useState(false);
  const [skillEditor, setSkillEditor] = useState<PluginSkillSummary | "new" | null>(null);
  const [customMcpOpen, setCustomMcpOpen] = useState(false);

  const reload = useCallback(async () => {
    if (!api) return;
    try {
      const [center, skillList] = await Promise.all([
        api.getPluginCenter(),
        api.listPluginSkills ? api.listPluginSkills() : Promise.resolve([]),
      ]);
      setPlugins(center.plugins);
      setSkills(skillList);
      setLoadError(null);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    }
  }, [api]);

  useEffect(() => {
    void reload();
  }, [reload]);

  /** Run a mutation with a busy marker, then refresh everything. */
  const mutate = async (key: string, action: () => Promise<unknown>) => {
    if (busy || enterprisePaused) return false;
    setBusy(key);
    setActionError(null);
    try {
      await action();
      await reload();
      return true;
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      setBusy(null);
    }
  };

  const toggleInstall = async (plugin: PluginItem) => {
    if (!api) return;
    const installing = !plugin.installed;
    let updatedCenter: Awaited<ReturnType<WorkspaceApi["togglePluginInstall"]>> | null = null;
    const ok = await mutate(plugin.id, async () => {
      updatedCenter = await api.togglePluginInstall(plugin.id, installing);
    });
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
  const pluginDesc = (p: PluginItem) =>
    locale === "en-US" ? p.descriptionEn || p.description : p.description;

  const list = plugins ?? [];
  const installedList = list.filter((p) => p.installed);
  const countByCategory = useMemo(() => {
    const counts = new Map<PluginCategoryId, number>();
    for (const p of plugins ?? []) {
      const c = p.category ?? "custom";
      counts.set(c, (counts.get(c) ?? 0) + 1);
    }
    return counts;
  }, [plugins]);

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
    if (next === "installed") {
      void reload();
    }
  };

  // ---------------------------------------------------------------- header copy
  const heading = (() => {
    if (searching) return { title: t("pcResults"), desc: `“${query.trim()}”` };
    if (view === "featured") return { title: t("pcNavFeatured"), desc: t("pcFeaturedDesc") };
    if (view === "all") return { title: t("pcNavAll"), desc: t("pcAllDesc") };
    if (view === "installed") return { title: t("pcNavInstalled"), desc: t("pcInstalledDesc") };
    if (view === "skills") return { title: t("pcNavSkills"), desc: t("pcSkillsDesc") };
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
      const found = list.filter((p) =>
        matches(p.name, p.nameEn, p.description, p.descriptionEn, p.id),
      );
      const foundSkills = skills.filter((s) => matches(s.name, s.slug, s.description));
      return (
        <>
          {found.length ? (
            <div className="bs-plugin-grid">{found.map(renderCard)}</div>
          ) : (
            <EmptyState icon={<Blocks strokeWidth={1.6} />} title={t("pcEmptySearch")} />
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
      const featured = list.filter((p) => p.featured);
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
            const items = list.filter((p) => (p.category ?? "custom") === c.id && !p.featured);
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
        </>
      );
    }

    if (view === "all") {
      return (
        <>
          {PLUGIN_CATEGORIES.map((c) =>
            renderSection(
              t(c.label),
              list.filter((p) => (p.category ?? "custom") === c.id),
            ),
          )}
          {list.length === 0 && (
            <EmptyState icon={<Blocks strokeWidth={1.6} />} title={t("pcEmptyCategory")} />
          )}
        </>
      );
    }

    if (view === "installed") return renderInstalled();
    if (view === "skills") return renderSkills();

    const category = view.slice("category:".length) as PluginCategoryId;
    return renderGrid(
      list.filter((p) => (p.category ?? "custom") === category),
      "pcEmptyCategory",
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
    const readonly = scope === "plugin";
    return (
      <div className="bs-settings-row bs-skill-row" key={skill.id}>
        <div className="flex min-w-0 items-center gap-3">
          <span
            className="bs-plugin-mark"
            data-size="sm"
            style={markStyle(scope === "plugin" ? 262 : scope === "bot" ? 146 : 214, 70)}
            aria-hidden="true"
          >
            <Wand2 strokeWidth={1.75} />
          </span>
          <div className="min-w-0">
            <div className="flex items-center gap-2 min-w-0">
              <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                {skill.name}
              </span>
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
          <Badge size="sm" tone={scope === "shared" ? "accent" : scope === "bot" ? "success" : "neutral"}>
            {scope === "shared"
              ? t("pcSkillShared")
              : scope === "bot"
                ? botName(skill.botId)
                : t("pcSkillPlugin")}
          </Badge>
          {readonly ? (
            <span className="text-micro text-[var(--text-tertiary)] inline-flex items-center gap-1">
              <Lock className="w-3 h-3" strokeWidth={1.75} />
              {t("pcSkillReadonly")}
            </span>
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
  const navItem = (id: PluginCenterView, icon: ReactNode, label: string, count?: number) => (
    <button
      key={id}
      type="button"
      className="bs-settings-nav-item"
      aria-current={!searching && view === id ? "page" : undefined}
      onClick={() => go(id)}
    >
      <span className="bs-plugin-nav-icon" aria-hidden="true">{icon}</span>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {count !== undefined && count > 0 && <span className="bs-plugin-nav-count">{count}</span>}
    </button>
  );

  const attentionCount = installedList.filter((p) => ATTENTION_STATES.has(p.connectionStatus ?? "")).length;

  return (
    <>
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
        {navItem("all", <LayoutGrid strokeWidth={1.75} />, t("pcNavAll"), list.length)}
        <div className="bs-plugin-rail-label">{t("pcNavCategories")}</div>
        {PLUGIN_CATEGORIES.filter((c) => c.id !== "custom" || countByCategory.get("custom")).map((c) => {
          const Icon = c.icon;
          return navItem(
            `category:${c.id}`,
            <Icon strokeWidth={1.75} style={{ color: `hsl(${c.hue} ${c.sat}% 50%)` }} />,
            t(c.label),
            countByCategory.get(c.id),
          );
        })}
        <div className="bs-plugin-rail-label">{t("pcNavMine")}</div>
        {navItem(
          "installed",
          <PackageCheck strokeWidth={1.75} />,
          t("pcNavInstalled"),
          installedList.length,
        )}
        {navItem("skills", <Wand2 strokeWidth={1.75} />, t("pcNavSkills"), skills.length)}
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
            <Plus className="w-3.5 h-3.5" strokeWidth={1.75} />
            {t("pcAddCustomMcp")}
          </button>
        </div>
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
            <p className="mt-0.5 text-caption text-[var(--text-secondary)] truncate">{heading.desc}</p>
          </div>
          {onClose && (
            <IconButton label={t("pcClose")} size="sm" pill onClick={onClose}>
              <X strokeWidth={1.75} />
            </IconButton>
          )}
        </header>

        <div className="bs-settings-scroll bs-plugin-scroll">
          {(enterprisePaused || actionError) && (
            <div className="mb-4 space-y-2">
              {enterprisePaused && <Banner tone="warning">{t("pcPaused")}</Banner>}
              {actionError && (
                <Banner tone="danger" onDismiss={() => setActionError(null)} dismissLabel={t("close")}>
                  {actionError}
                </Banner>
              )}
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

      <CustomMcpModal
        open={customMcpOpen}
        locale={locale}
        busy={busy === "custom-mcp"}
        onOpenChange={setCustomMcpOpen}
        onSubmit={async (rawJson) => {
          if (!api) return;
          const ok = await mutate("custom-mcp", () => api.importCustomConnector("mcp", "", rawJson));
          if (ok) {
            setCustomMcpOpen(false);
            go("category:custom");
          }
        }}
      />
    </>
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

function PluginMark({ plugin, size }: { plugin: PluginItem; size?: "sm" | "md" | "lg" }) {
  const meta = categoryMeta(plugin.category);
  const Icon = meta.icon;
  const logo = plugin.logoUrl || builtinPluginIcon(plugin.id);
  const [failed, setFailed] = useState<string | null>(null);
  if (logo && logo !== failed) {
    return (
      <span
        className="bs-plugin-mark"
        data-size={size ?? "md"}
        data-logo="true"
        data-plugin-icon={plugin.id}
        aria-hidden="true"
      >
        <img src={logo} alt="" draggable={false} onError={() => setFailed(logo)} />
      </span>
    );
  }
  return (
    <span
      className="bs-plugin-mark"
      data-size={size ?? "md"}
      style={markStyle(meta.hue, meta.sat)}
      aria-hidden="true"
    >
      <Icon strokeWidth={1.75} />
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
      <PluginMark plugin={plugin} />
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
        <PluginMark plugin={plugin} size="lg" />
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
        <PluginMark plugin={plugin} size="sm" />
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
}: {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  authScope: string;
  plugin: PluginItem;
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

  const stats: { label: AppMessageKey; value: string }[] = [
    { label: "pcStatAuth", value: t(AUTH_LABEL[plugin.authKind]) },
    { label: "pcStatTools", value: String(plugin.toolCount ?? "—") },
    { label: "pcStatSkills", value: String(plugin.skillCount ?? "—") },
    { label: "pcStatVersion", value: plugin.version ? `v${plugin.version}` : "—" },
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
                  {/* Hero header (OutcomeGo-inspired wide layout) */}
                  <div className="bs-plugin-detail-hero">
                    <div className="flex items-start gap-4 min-w-0 flex-1">
                      <PluginMark plugin={plugin} size="lg" />
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <h3 className="truncate text-h2 text-[var(--text-primary)]">{name}</h3>
                          <Badge size="sm" tone="neutral">
                            {t(meta.label)}
                          </Badge>
                          {status && (
                            <Badge size="sm" tone={status.tone} dot>
                              {status.label}
                            </Badge>
                          )}
                        </div>
                        <p className="mt-1.5 text-body-sm leading-relaxed text-[var(--text-secondary)]">
                          {description}
                        </p>
                      </div>
                    </div>

                    <div className="shrink-0 flex items-center gap-2 pt-0.5">
                      {plugin.enterpriseLocked ? (
                        <Badge tone="enterprise">{t("pluginsEnterpriseReadonlyBadge")}</Badge>
                      ) : plugin.installed ? (
                        <Button
                          size="sm"
                          pill
                          variant={confirming ? "danger" : "secondary"}
                          loading={busy}
                          disabled={disabled}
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

                  {(plugin.personalModeOnly || plugin.enterpriseLocked) && (
                    <div className="mt-4 space-y-2">
                      {plugin.personalModeOnly && (
                        <Banner tone="info">{t("pcPersonalOnly")}</Banner>
                      )}
                      {plugin.enterpriseLocked && (
                        <Banner tone="enterprise">{t("pcEnterpriseLocked")}</Banner>
                      )}
                    </div>
                  )}

                  <div className="bs-plugin-stats">
                    {stats.map((s) => (
                      <div key={s.label} className="bs-plugin-stat">
                        <span className="text-micro text-[var(--text-tertiary)]">
                          {t(s.label)}
                        </span>
                        <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                          {s.value}
                        </span>
                      </div>
                    ))}
                  </div>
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
                />
              )}

              {!selectedConnectionId && (
                <div className="mt-6">
                  <h4 className="mb-2 text-caption font-semibold text-[var(--text-secondary)]">
                    {t("pcDetails")}
                  </h4>
                  <div className="bs-settings-group">
                    <div className="bs-settings-row">
                      <span className="text-caption text-[var(--text-secondary)]">ID</span>
                      <span className="font-mono text-micro text-[var(--text-primary)] truncate">
                        {plugin.id}
                      </span>
                    </div>
                    <div className="bs-settings-row">
                      <span className="text-caption text-[var(--text-secondary)]">
                        {t("pcStatConnections")}
                      </span>
                      <span className="text-caption text-[var(--text-primary)]">
                        {plugin.connectionCount ?? 0}
                      </span>
                    </div>
                  </div>
                </div>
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
        <label className="block">
          <span className="mb-1.5 block text-caption font-medium text-[var(--text-secondary)]">
            {t("pcSkillScope")}
          </span>
          <select
            className="bs-settings-select w-full"
            value={botId}
            disabled={Boolean(skill)}
            onChange={(e) => setBotId(e.target.value)}
          >
            <option value="">{t("pcSkillScopeShared")}</option>
            {bots.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
              </option>
            ))}
          </select>
          {skill && (
            <span className="mt-1 block text-micro text-[var(--text-tertiary)]">{t("pcSkillScopeLocked")}</span>
          )}
        </label>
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

function CustomMcpModal({
  open,
  locale,
  busy,
  onOpenChange,
  onSubmit,
}: {
  open: boolean;
  locale: Locale;
  busy: boolean;
  onOpenChange: (open: boolean) => void;
  onSubmit: (rawJson: string) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [raw, setRaw] = useState("");
  const [allowStdio, setAllowStdio] = useState(false);
  useEffect(() => {
    if (open) {
      setRaw("");
      setAllowStdio(false);
    }
  }, [open]);
  const usesStdio = /"command"\s*:/.test(raw);
  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t("pcAddCustomMcp")}
      description={t("pcCustomMcpDesc")}
      icon={<Blocks strokeWidth={1.75} />}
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
            loading={busy}
            disabled={!raw.trim() || (usesStdio && !allowStdio)}
            onClick={() => onSubmit(raw)}
          >
            {t("pcCustomMcpSubmit")}
          </Button>
        </>
      }
    >
      <div className="space-y-3">
        <Textarea
          label={t("pcCustomMcpLabel")}
          value={raw}
          rows={10}
          fieldClassName="font-mono text-caption"
          placeholder={'{\n  "mcpServers": {\n    "my-server": { "url": "https://example.com/mcp" }\n  }\n}'}
          onChange={(e) => setRaw(e.target.value)}
        />
        {usesStdio && (
          <label className={cn("flex items-center justify-between gap-3 text-caption text-[var(--text-secondary)]")}>
            {t("pcCustomMcpStdioConfirm")}
            <Switch
              checked={allowStdio}
              onCheckedChange={setAllowStdio}
              ariaLabel={t("pcCustomMcpStdioConfirm")}
              size="sm"
            />
          </label>
        )}
      </div>
    </Modal>
  );
}
