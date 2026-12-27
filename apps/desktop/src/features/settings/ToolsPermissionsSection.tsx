import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Search, X } from "lucide-react";
import { Badge, Banner, Button, SegmentedControl, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  LazyToolEntry,
  PluginCenterSnapshot,
  TaskConfiguration,
  ToolApprovalPolicy,
  ToolCatalogMode,
} from "../../lib/types";
import {
  catalogIdentifierSet,
  isBuiltinToolBlocked,
  setBuiltinToolBlocked,
  visibleBuiltinToolGroups,
  type BuiltinToolEntry,
  type BuiltinToolGroup,
} from "./builtinToolCatalog";
import { pluginDisplayName, pluginToolDisplay } from "./pluginToolDisplay";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";
import { mergeToolFields, type TaskToolFields } from "./taskSettingsMerge";

const TOOL_ID_RE = /^[A-Z][A-Z0-9_]{0,63}$/;
const MAX_DISABLED_TOOLS = 100;

type SaveState =
  | { kind: "idle" }
  | { kind: "saving" }
  | { kind: "saved" }
  | { kind: "error"; message: string };

const fieldsFrom = (cfg: TaskConfiguration): TaskToolFields => ({
  graphicalAvailable: cfg.graphicalAvailable !== false,
  disabledToolIdentifiers: cfg.disabledToolIdentifiers ?? [],
});

const sameFields = (a: TaskToolFields, b: TaskToolFields) =>
  a.graphicalAvailable === b.graphicalAvailable &&
  a.disabledToolIdentifiers.length === b.disabledToolIdentifiers.length &&
  a.disabledToolIdentifiers.every((id) => b.disabledToolIdentifiers.includes(id));

function matches(query: string, ...texts: Array<string | null | undefined>): boolean {
  if (!query) return true;
  return texts.some((s) => s?.toLowerCase().includes(query));
}

/**
 * Spec 005.4 — merged "Tools & Permissions" page: built-in abilities (Spec 005.3
 * `graphicalAvailable` + `disabledToolIdentifiers`), plugin tool approvals (Spec 010),
 * and an advanced block-by-ID list. Built-in switches save immediately.
 */
export function ToolsPermissionsSection({
  api,
  locale,
  isEnterprise,
  enterprisePaused,
  pluginTools,
  onPluginToolsChange,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  enterprisePaused: boolean;
  pluginTools: PluginCenterSnapshot | null;
  onPluginToolsChange: (next: PluginCenterSnapshot) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const zh = locale === "zh-CN";

  const [fields, setFields] = useState<TaskToolFields>({
    graphicalAvailable: true,
    disabledToolIdentifiers: [],
  });
  const [loaded, setLoaded] = useState(false);
  const [saveState, setSaveState] = useState<SaveState>({ kind: "idle" });
  const committedRef = useRef<TaskToolFields>(fields);
  const desiredRef = useRef<TaskToolFields>(fields);
  const queueRef = useRef<Promise<void>>(Promise.resolve());
  const pendingRef = useRef(0);
  // Set when any save in the current burst fails, so the final "saved" never hides it.
  const failedRef = useRef(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [pendingPluginTools, setPendingPluginTools] = useState<Set<string>>(new Set());

  const [query, setQuery] = useState("");
  const [openGroups, setOpenGroups] = useState<Set<string>>(new Set());
  const [showLoadingMode, setShowLoadingMode] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [customInput, setCustomInput] = useState("");
  const [customError, setCustomError] = useState<string | null>(null);
  const [pluginError, setPluginError] = useState<string | null>(null);

  const canSaveTasks = Boolean(api?.getTaskSettings && api?.updateTaskSettings);
  const builtinLocked = enterprisePaused || !canSaveTasks || !loaded;

  useEffect(() => {
    if (!api?.getTaskSettings) return;
    let active = true;
    void api
      .getTaskSettings()
      .then((cfg) => {
        if (!active) return;
        const next = fieldsFrom(cfg);
        committedRef.current = next;
        desiredRef.current = next;
        setFields(next);
        setLoaded(true);
      })
      .catch((err) => {
        if (active) setLoadError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      active = false;
    };
  }, [api, loadAttempt]);

  const retryLoad = () => {
    setLoadError(null);
    setLoadAttempt((n) => n + 1);
  };

  const applyFields = (next: TaskToolFields) => {
    const getTaskSettings = api?.getTaskSettings?.bind(api);
    const updateTaskSettings = api?.updateTaskSettings?.bind(api);
    if (builtinLocked || !getTaskSettings || !updateTaskSettings) return;
    desiredRef.current = next;
    setFields(next);
    setSaveState({ kind: "saving" });
    if (pendingRef.current === 0) failedRef.current = false;
    pendingRef.current += 1;
    queueRef.current = queueRef.current.then(async () => {
      try {
        const desired = desiredRef.current;
        if (!sameFields(desired, committedRef.current)) {
          const latest = await getTaskSettings();
          const saved = await updateTaskSettings(
            mergeToolFields(latest, desired, isEnterprise),
          );
          committedRef.current = fieldsFrom(saved);
        }
        pendingRef.current -= 1;
        if (pendingRef.current === 0) {
          desiredRef.current = committedRef.current;
          setFields(committedRef.current);
          if (!failedRef.current) setSaveState({ kind: "saved" });
        }
      } catch (err) {
        pendingRef.current -= 1;
        failedRef.current = true;
        desiredRef.current = committedRef.current;
        setFields(committedRef.current);
        const msg = err instanceof Error ? err.message : String(err);
        setSaveState({ kind: "error", message: `${t("toolsPermSaveFailed")}: ${msg}` });
      }
    });
  };

  const disabled = fields.disabledToolIdentifiers;
  const groups = useMemo(() => visibleBuiltinToolGroups(isEnterprise), [isEnterprise]);
  const q = query.trim().toLowerCase();

  const toolMatches = (tool: BuiltinToolEntry) =>
    matches(q, tool.zh.title, tool.en.title, tool.name, tool.zh.summary, tool.en.summary);

  const setToolsBlocked = (tools: BuiltinToolEntry[], blocked: boolean) => {
    let next = [...disabled];
    for (const tool of tools) next = setBuiltinToolBlocked(tool.name, blocked, next);
    applyFields({ ...fields, disabledToolIdentifiers: next });
  };

  const toggleGroup = (id: string) =>
    setOpenGroups((prev) => {
      const copy = new Set(prev);
      if (copy.has(id)) copy.delete(id);
      else copy.add(id);
      return copy;
    });

  const catalogIds = useMemo(() => catalogIdentifierSet(), []);
  const customBlocked = disabled.filter((id) => !catalogIds.has(id));

  const addCustom = () => {
    const clean = customInput.trim().toUpperCase();
    if (!TOOL_ID_RE.test(clean)) {
      setCustomError(t("toolsPermAdvancedInvalid"));
      return;
    }
    if (!disabled.includes(clean)) {
      if (disabled.length >= MAX_DISABLED_TOOLS) {
        setCustomError(t("toolsPermAdvancedLimit"));
        return;
      }
      applyFields({ ...fields, disabledToolIdentifiers: [...disabled, clean] });
    }
    setCustomInput("");
    setCustomError(null);
  };

  const groupName = (g: BuiltinToolGroup) => (zh ? g.zh : g.en);

  const renderBuiltinGroup = (g: BuiltinToolGroup) => {
    const shown = g.tools.filter(toolMatches);
    if (q && shown.length === 0) return null;
    const allowed = g.tools.filter((tool) => !isBuiltinToolBlocked(tool.name, disabled)).length;
    const open = q ? true : openGroups.has(g.id);
    const name = groupName(g);
    return (
      <div
        key={g.id}
        data-testid={`builtin-group-${g.id}`}
        className="border-t border-[var(--border-hairline)] first:border-t-0"
      >
        <div className="flex items-center gap-3 px-4 py-3">
          <button
            type="button"
            aria-expanded={open}
            onClick={() => toggleGroup(g.id)}
            className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
          >
            {open ? (
              <ChevronDown className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            ) : (
              <ChevronRight className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            )}
            <span className="text-[13px] font-medium text-[var(--text-primary)]">{name}</span>
            {zh ? (
              <span className="text-[11.5px] text-[var(--text-tertiary)]">{g.en}</span>
            ) : null}
            <span className="ml-auto text-[12px] text-[var(--text-secondary)]">
              {tv("toolsPermGroupCount", { allowed, total: g.tools.length })}
            </span>
          </button>
          <Switch
            ariaLabel={tv("toolsPermGroupToggle", { group: name })}
            checked={allowed === g.tools.length}
            disabled={builtinLocked}
            onCheckedChange={(checked) => setToolsBlocked(g.tools, !checked)}
          />
        </div>
        {open ? (
          <div className="pb-1">
            {shown.map((tool) => {
              const text = zh ? tool.zh : tool.en;
              return (
                <div
                  key={tool.name}
                  data-testid={`builtin-tool-${tool.name}`}
                  className="flex items-start gap-3 py-2 pl-10 pr-4"
                >
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex flex-wrap items-baseline gap-x-2 text-[13px] text-[var(--text-primary)]">
                      <span>{text.title}</span>
                      {zh ? (
                        <span className="text-[11.5px] text-[var(--text-tertiary)]">
                          {tool.en.title}
                        </span>
                      ) : null}
                      <span className="font-mono text-[11px] text-[var(--text-tertiary)]">
                        {tool.name}
                      </span>
                    </div>
                    <div className="text-[12px] leading-[17px] text-[var(--text-secondary)]">
                      {text.summary}
                    </div>
                  </div>
                  <Switch
                    size="sm"
                    ariaLabel={tv("toolsPermToolToggle", { tool: text.title })}
                    checked={!isBuiltinToolBlocked(tool.name, disabled)}
                    disabled={builtinLocked}
                    onCheckedChange={(checked) => setToolsBlocked([tool], !checked)}
                  />
                </div>
              );
            })}
          </div>
        ) : null}
      </div>
    );
  };

  // Plugin tools grouped by plugin
  const pluginGroups = useMemo(() => {
    const map = new Map<string, { name: string; tools: LazyToolEntry[] }>();
    for (const tool of pluginTools?.tools ?? []) {
      const key = tool.pluginKey || tool.name.split(":")[0] || tool.source;
      const entry = map.get(key) ?? { name: pluginDisplayName(tool, locale), tools: [] };
      entry.tools.push(tool);
      map.set(key, entry);
    }
    return [...map.entries()].sort((a, b) => a[1].name.localeCompare(b[1].name, locale));
  }, [pluginTools, locale]);

  const updatePolicy = (
    tool: LazyToolEntry,
    patch: { approval?: ToolApprovalPolicy; catalogMode?: ToolCatalogMode },
  ) => {
    if (!api || enterprisePaused || isEnterprise || pendingPluginTools.has(tool.name)) return;
    setPluginError(null);
    setPendingPluginTools((prev) => new Set(prev).add(tool.name));
    void api
      .updateLazyToolPolicy(tool.name, patch)
      .then(onPluginToolsChange)
      .catch((err) =>
        setPluginError(
          `${t("toolsPermSaveFailed")}: ${err instanceof Error ? err.message : String(err)}`,
        ),
      )
      .finally(() =>
        setPendingPluginTools((prev) => {
          const next = new Set(prev);
          next.delete(tool.name);
          return next;
        }),
      );
  };

  const approvalLabel = (a: ToolApprovalPolicy) =>
    a === "allow"
      ? t("toolsPermApprovalAllow")
      : a === "ask"
        ? t("toolsPermApprovalAsk")
        : t("toolsPermApprovalBlock");
  const modeLabel = (m: ToolCatalogMode) =>
    m === "pin" ? t("toolsPermModePin") : m === "lazy" ? t("toolsPermModeLazy") : t("toolsPermModeAuto");

  const riskBadge = (tool: LazyToolEntry) => {
    const risk = tool.risk ?? (tool.access === "read" ? "read" : "write");
    if (risk === "read")
      return (
        <Badge tone="success" size="sm">
          {t("toolsPermRiskRead")}
        </Badge>
      );
    if (risk === "destructive")
      return (
        <Badge tone="danger" size="sm">
          {t("toolsPermRiskDestructive")}
        </Badge>
      );
    return (
      <Badge tone="warning" size="sm">
        {t("toolsPermRiskWrite")}
      </Badge>
    );
  };

  const renderPluginTool = (tool: LazyToolEntry) => {
    const d = pluginToolDisplay(tool, locale);
    if (!matches(q, d.title, d.secondaryTitle, tool.name, d.summary)) return null;
    return (
      <div
        key={tool.name}
        data-testid={`plugin-tool-${tool.name}`}
        className="flex flex-wrap items-start gap-3 py-2 pl-10 pr-4"
      >
        <div className="min-w-[220px] flex-1 space-y-0.5">
          <div className="flex flex-wrap items-baseline gap-x-2 text-[13px] text-[var(--text-primary)]">
            <span>{d.title}</span>
            {d.secondaryTitle ? (
              <span className="text-[11.5px] text-[var(--text-tertiary)]">{d.secondaryTitle}</span>
            ) : null}
            {riskBadge(tool)}
          </div>
          <div className="font-mono text-[11px] text-[var(--text-tertiary)]">{tool.name}</div>
          {d.summary ? (
            <div className="text-[12px] leading-[17px] text-[var(--text-secondary)]">{d.summary}</div>
          ) : null}
        </div>
        {isEnterprise ? (
          <div className="flex items-center gap-1.5">
            {showLoadingMode ? (
              <Badge tone="neutral" size="sm">
                {modeLabel(tool.catalogMode)}
              </Badge>
            ) : null}
            <Badge tone="enterprise" size="sm">
              {approvalLabel(tool.approval)}
            </Badge>
          </div>
        ) : (
          <div className="flex flex-wrap items-center gap-2">
            {showLoadingMode ? (
              <SegmentedControl<ToolCatalogMode>
                ariaLabel={tv("toolsPermModeLabel", { tool: d.title })}
                size="xs"
                value={tool.catalogMode}
                onChange={(catalogMode) => updatePolicy(tool, { catalogMode })}
                options={(["auto", "pin", "lazy"] as const).map((m) => ({
                  value: m,
                  label: modeLabel(m),
                  disabled: enterprisePaused || pendingPluginTools.has(tool.name),
                }))}
              />
            ) : null}
            <SegmentedControl<ToolApprovalPolicy>
              ariaLabel={tv("toolsPermApprovalLabel", { tool: d.title })}
              size="xs"
              value={tool.approval}
              onChange={(approval) => updatePolicy(tool, { approval })}
              options={(["allow", "ask", "block"] as const).map((a) => ({
                value: a,
                label: approvalLabel(a),
                disabled: enterprisePaused || pendingPluginTools.has(tool.name),
              }))}
            />
          </div>
        )}
      </div>
    );
  };

  const renderedBuiltin = groups.map(renderBuiltinGroup).filter(Boolean);

  const renderedPlugin = pluginGroups.map(([key, group]) => {
      const rows = group.tools.map(renderPluginTool).filter(Boolean);
      if (q && rows.length === 0) return null;
      const open = q ? true : openGroups.has(`plugin:${key}`);
      return (
        <div
          key={key}
          data-testid={`plugin-group-${key}`}
          className="border-t border-[var(--border-hairline)] first:border-t-0"
        >
          <button
            type="button"
            aria-expanded={open}
            onClick={() => toggleGroup(`plugin:${key}`)}
            className="flex w-full cursor-pointer items-center gap-2 px-4 py-3 text-left"
          >
            {open ? (
              <ChevronDown className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            ) : (
              <ChevronRight className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            )}
            <span className="text-[13px] font-medium text-[var(--text-primary)]">
              {group.name}
            </span>
            <span className="ml-auto text-[12px] text-[var(--text-secondary)]">
              {tv("toolsPermToolCount", { count: group.tools.length })}
            </span>
          </button>
          {open ? <div className="pb-1">{rows}</div> : null}
        </div>
      );
    }).filter(Boolean);

  return (
    <div data-testid="settings-tools-panel" className="space-y-4">
      <SettingsIntro>{t("toolsPermIntro")}</SettingsIntro>

      <label className="bs-settings-input flex items-center gap-2">
        <Search className="size-3.5 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("toolsPermSearchPlaceholder")}
          aria-label={t("toolsPermSearchPlaceholder")}
          className="min-w-0 flex-1 bg-transparent outline-none"
          data-testid="tools-perm-search"
        />
      </label>

      <section data-testid="tools-builtin-section">
        <SectionLabel>{t("toolsPermBuiltinHeading")}</SectionLabel>
        {loadError ? (
          <Banner
            tone="danger"
            heading={t("toolsPermLoadFailed")}
            className="mb-3"
            action={
              <Button size="sm" variant="secondary" onClick={retryLoad} data-testid="tools-perm-retry">
                {t("retry")}
              </Button>
            }
          >
            {loadError}
          </Banner>
        ) : null}
        <p className="mb-2 px-1 text-[12px] text-[var(--text-secondary)]">
          {t("toolsPermBuiltinDesc")}
        </p>
        <SettingsGroup>
          <SettingsRow
            title={t("toolsPermGraphicalTitle")}
            description={t("toolsPermGraphicalDesc")}
            control={
              <Switch
                ariaLabel={t("toolsPermGraphicalTitle")}
                checked={fields.graphicalAvailable}
                disabled={builtinLocked}
                onCheckedChange={(checked) =>
                  applyFields({ ...fields, graphicalAvailable: checked })
                }
              />
            }
          />
        </SettingsGroup>
        <SettingsGroup className="mt-3">
          {renderedBuiltin.length > 0 ? (
            renderedBuiltin
          ) : (
            <div className="px-4 py-3.5 text-[12.5px] text-[var(--text-secondary)]">
              {t("toolsPermNoMatch")}
            </div>
          )}
        </SettingsGroup>
        <div
          className={
            saveState.kind === "error"
              ? "mt-2 px-1 text-[12px] text-[var(--status-danger-fg)]"
              : "mt-2 px-1 text-[12px] text-[var(--text-tertiary)]"
          }
          data-testid="tools-perm-feedback"
          aria-live="polite"
        >
          {saveState.kind === "saving"
            ? t("toolsPermSaving")
            : saveState.kind === "saved"
              ? t("toolsPermSaved")
              : saveState.kind === "error"
                ? saveState.message
                : null}
        </div>
      </section>

      <section data-testid="tools-plugin-section">
        <SectionLabel
          action={
            pluginGroups.length > 0 ? (
              <label className="flex cursor-pointer items-center gap-2 text-[12px] text-[var(--text-secondary)]">
                <span>{t("toolsPermShowLoading")}</span>
                <Switch
                  size="sm"
                  ariaLabel={t("toolsPermShowLoading")}
                  checked={showLoadingMode}
                  onCheckedChange={setShowLoadingMode}
                />
              </label>
            ) : null
          }
        >
          {t("toolsPermPluginHeading")}
        </SectionLabel>
        <p className="mb-2 px-1 text-[12px] text-[var(--text-secondary)]">
          {t("toolsPermPluginDesc")}
        </p>
        {showLoadingMode ? (
          <p className="mb-2 px-1 text-[12px] text-[var(--text-tertiary)]">
            {tv("toolsPermLoadingDesc", { threshold: pluginTools?.lazyThreshold ?? 20 })}
          </p>
        ) : null}
        {isEnterprise ? (
          <Banner tone="info" heading={t("readOnly")} className="mb-3">
            {t("settingsToolsEnterpriseNotice")}
          </Banner>
        ) : null}
        <SettingsGroup>
          {pluginGroups.length === 0 ? (
            <div className="px-4 py-3.5 text-[12.5px] text-[var(--text-secondary)]">
              {t("toolsPermPluginEmpty")}
            </div>
          ) : (
            renderedPlugin.length > 0 ? (
              renderedPlugin
            ) : (
              <div className="px-4 py-3.5 text-[12.5px] text-[var(--text-secondary)]">
                {t("toolsPermNoMatch")}
              </div>
            )
          )}
        </SettingsGroup>
        {pluginError ? (
          <p className="mt-2 px-1 text-[12px] text-[var(--status-danger-fg)]">{pluginError}</p>
        ) : null}
      </section>

      <section data-testid="tools-advanced-section">
        <SectionLabel>{t("toolsPermAdvancedHeading")}</SectionLabel>
        <SettingsGroup>
          <button
            type="button"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
            className="flex w-full cursor-pointer items-center gap-2 px-4 py-3 text-left"
            data-testid="tools-advanced-toggle"
          >
            {advancedOpen ? (
              <ChevronDown className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            ) : (
              <ChevronRight className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            )}
            <span className="text-[13px] font-medium text-[var(--text-primary)]">
              {t("toolsPermAdvancedTitle")}
            </span>
            {customBlocked.length > 0 ? (
              <Badge tone="warning" size="sm" className="ml-auto">
                {customBlocked.length}
              </Badge>
            ) : null}
          </button>
          {advancedOpen ? (
            <div className="space-y-3 px-4 pb-4">
              <p className="text-[12px] text-[var(--text-secondary)]">{t("toolsPermAdvancedDesc")}</p>
              <div className="flex flex-wrap items-center gap-2">
                <input
                  type="text"
                  aria-label={t("toolsPermAdvancedTitle")}
                  value={customInput}
                  disabled={builtinLocked}
                  onChange={(e) => {
                    setCustomInput(e.target.value);
                    setCustomError(null);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      addCustom();
                    }
                  }}
                  placeholder={t("toolsPermAdvancedPlaceholder")}
                  className="bs-settings-input min-w-[220px] flex-1 font-mono"
                />
                <Button
                  variant="secondary"
                  size="xs"
                  disabled={builtinLocked}
                  onClick={addCustom}
                  data-testid="tools-advanced-add"
                >
                  {t("toolsPermAdvancedAdd")}
                </Button>
              </div>
              {customError ? (
                <p className="text-[12px] text-[var(--status-danger-fg)]">{customError}</p>
              ) : null}
              {customBlocked.length === 0 ? (
                <p className="text-[12px] text-[var(--text-tertiary)]">{t("toolsPermAdvancedEmpty")}</p>
              ) : (
                <div className="flex flex-wrap gap-1.5" data-testid="tools-advanced-blocked">
                  {customBlocked.map((id) => (
                    <Badge key={id} tone="warning" size="sm">
                      <span className="inline-flex items-center gap-1 font-mono">
                        {id}
                        <button
                          type="button"
                          disabled={builtinLocked}
                          aria-label={tv("toolsPermUnblock", { id })}
                          onClick={() =>
                            applyFields({
                              ...fields,
                              disabledToolIdentifiers: disabled.filter((x) => x !== id),
                            })
                          }
                          className="cursor-pointer opacity-75 hover:opacity-100"
                        >
                          <X className="size-3" strokeWidth={2} />
                        </button>
                      </span>
                    </Badge>
                  ))}
                </div>
              )}
            </div>
          ) : null}
        </SettingsGroup>
      </section>
    </div>
  );
}
