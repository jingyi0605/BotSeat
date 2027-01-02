import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, ChevronRight, Search, X } from "lucide-react";
import { Badge, Banner, Button, Modal, SegmentedControl, Switch } from "../../components/ui";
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
  builtinToolIdentifier,
  catalogIdentifierSet,
  isBuiltinToolBlocked,
  setBuiltinToolBlocked,
  visibleBuiltinToolGroups,
  type BuiltinToolEntry,
  type BuiltinToolGroup,
} from "./builtinToolCatalog";
import { pluginDisplayName, pluginToolDisplay } from "./pluginToolDisplay";
import { SectionLabel, SettingsGroup, SettingsIntro, SettingsRow } from "./SettingsUi";
import {
  builtinCustomCount,
  isPluginToolCustomized,
  SMART_TOOL_FIELDS,
  type ToolPermissionView,
} from "./smartToolMode";
import { mergeToolFields, type TaskToolFields } from "./taskSettingsMerge";

const TOOL_ID_RE = /^[A-Z][A-Z0-9_]{0,63}$/;
const MAX_DISABLED_TOOLS = 500;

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

type PluginSaveState =
  | { kind: "idle" }
  | { kind: "saving" }
  | { kind: "saved"; count: number };

function commonApproval(tools: LazyToolEntry[]): ToolApprovalPolicy | null {
  if (tools.length === 0) return null;
  const first = tools[0].approval;
  return tools.every((t) => t.approval === first) ? first : null;
}

function commonCatalogMode(tools: LazyToolEntry[]): ToolCatalogMode | null {
  if (tools.length === 0) return null;
  const first = tools[0].catalogMode;
  return tools.every((t) => t.catalogMode === first) ? first : null;
}

function matches(query: string, ...texts: Array<string | null | undefined>): boolean {
  if (!query) return true;
  return texts.some((s) => s?.toLowerCase().includes(query));
}

/**
 * Spec 005.4 — merged "Tools & Permissions" page: built-in abilities (Spec 005.3
 * `graphicalAvailable` + `disabledToolIdentifiers`), plugin tool approvals (Spec 010),
 * and an advanced block-by-ID list. Built-in switches save immediately.
 *
 * Personal spaces default to a simplified "smart" view; the full controls live under
 * "custom". Enterprise spaces always show the full (partly read-only) view.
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
  const pluginQueueRef = useRef<Promise<void>>(Promise.resolve());
  const pluginPendingOpsRef = useRef(0);

  const [query, setQuery] = useState("");
  const [openGroups, setOpenGroups] = useState<Set<string>>(new Set());
  const [showLoadingMode, setShowLoadingMode] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [customInput, setCustomInput] = useState("");
  const [customError, setCustomError] = useState<string | null>(null);
  const [pluginError, setPluginError] = useState<string | null>(null);
  const [pluginSaveState, setPluginSaveState] = useState<PluginSaveState>({ kind: "idle" });
  const [viewChoice, setViewChoice] = useState<ToolPermissionView | null>(null);
  const [confirmSmart, setConfirmSmart] = useState(false);

  const canSaveTasks = Boolean(api?.getTaskSettings && api?.updateTaskSettings);
  const builtinLocked = enterprisePaused || !canSaveTasks || !loaded;

  const builtinChanges = loaded ? builtinCustomCount(fields) : 0;
  const customizedPluginTools = (pluginTools?.tools ?? []).filter(isPluginToolCustomized);
  const hasCustom = builtinChanges > 0 || customizedPluginTools.length > 0;
  // Smart is only shown once settings are known and nothing is customized, so its summary
  // is always true. `null` means the personal view is still waiting for task settings.
  const view: ToolPermissionView | null = isEnterprise
    ? "custom"
    : !loaded
      ? loadError
        ? "custom"
        : null
      : hasCustom
        ? "custom"
        : (viewChoice ?? "smart");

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

  const chooseView = (next: ToolPermissionView) => {
    if (next === "smart" && hasCustom) {
      setConfirmSmart(true);
      return;
    }
    setViewChoice(next);
  };

  const restoreSmart = () => {
    setConfirmSmart(false);
    // Clear the explicit choice so the view turns "smart" once the reset has been saved,
    // and stays on "custom" (with the error) if it fails.
    setViewChoice(null);
    if (builtinChanges > 0) applyFields(SMART_TOOL_FIELDS);
    // Without the reset API the plugin overrides stay, so the page simply remains "custom".
    if (customizedPluginTools.length > 0 && api?.resetToolPolicies) {
      setPluginError(null);
      setPluginSaveState({ kind: "idle" });
      void api
        .resetToolPolicies()
        .then(onPluginToolsChange)
        .catch((err) =>
          setPluginError(
            `${t("toolsPermSaveFailed")}: ${err instanceof Error ? err.message : String(err)}`,
          ),
        );
    } else {
      setPluginSaveState({ kind: "idle" });
    }
  };

  const disabled = fields.disabledToolIdentifiers;
  const groups = useMemo(() => visibleBuiltinToolGroups(isEnterprise), [isEnterprise]);
  const q = query.trim().toLowerCase();

  const toolMatches = (tool: BuiltinToolEntry, g: BuiltinToolGroup) =>
    matches(
      q,
      tool.zh.title,
      tool.en.title,
      tool.name,
      builtinToolIdentifier(tool.name),
      tool.zh.summary,
      tool.en.summary,
      g.zh,
      g.en,
    );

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

  const renderBuiltinGroup = (g: BuiltinToolGroup, shown: BuiltinToolEntry[]) => {
    const scopeTools = q ? shown : g.tools;
    const allowed = scopeTools.filter((tool) => !isBuiltinToolBlocked(tool.name, disabled)).length;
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
              {tv("toolsPermGroupCount", { allowed, total: scopeTools.length })}
            </span>
          </button>
          <Switch
            ariaLabel={tv("toolsPermGroupToggle", { group: name })}
            checked={allowed === scopeTools.length}
            disabled={builtinLocked}
            onCheckedChange={(checked) => setToolsBlocked(scopeTools, !checked)}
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
    setPluginSaveState({ kind: "idle" });
    setPendingPluginTools((prev) => new Set(prev).add(tool.name));
    pluginPendingOpsRef.current += 1;
    pluginQueueRef.current = pluginQueueRef.current.then(async () => {
      try {
        const next = await api.updateLazyToolPolicy(tool.name, patch);
        onPluginToolsChange(next);
      } catch (err) {
        setPluginError(
          `${t("toolsPermSaveFailed")}: ${err instanceof Error ? err.message : String(err)}`,
        );
      } finally {
        pluginPendingOpsRef.current -= 1;
        setPendingPluginTools((prev) => {
          const next = new Set(prev);
          next.delete(tool.name);
          return next;
        });
      }
    });
  };

  const updatePoliciesBatch = (
    tools: LazyToolEntry[],
    patch: { approval?: ToolApprovalPolicy; catalogMode?: ToolCatalogMode },
  ) => {
    if (!api || enterprisePaused || isEnterprise || tools.length === 0) return;
    if (patch.approval && !patch.catalogMode && commonApproval(tools) === patch.approval) return;
    if (patch.catalogMode && !patch.approval && commonCatalogMode(tools) === patch.catalogMode) return;
    const names = [...new Set(tools.map((tool) => tool.name))];
    if (names.some((name) => pendingPluginTools.has(name))) return;
    setPluginError(null);
    setPluginSaveState({ kind: "saving" });
    setPendingPluginTools((prev) => {
      const next = new Set(prev);
      for (const name of names) next.add(name);
      return next;
    });
    pluginPendingOpsRef.current += 1;
    pluginQueueRef.current = pluginQueueRef.current.then(async () => {
      let partialSnapshot: PluginCenterSnapshot | null = null;
      try {
        const next = api.updateLazyToolPoliciesBatch
          ? await api.updateLazyToolPoliciesBatch(names, patch)
          : await (async () => {
              for (const name of names) {
                partialSnapshot = await api.updateLazyToolPolicy(name, patch);
              }
              return partialSnapshot;
            })();
        if (next) onPluginToolsChange(next);
        if (pluginPendingOpsRef.current === 1) {
          setPluginSaveState({ kind: "saved", count: names.length });
        }
      } catch (err) {
        if (partialSnapshot) {
          onPluginToolsChange(partialSnapshot);
        } else if (api.getPluginCenter) {
          await api.getPluginCenter().then(onPluginToolsChange).catch(() => {});
        }
        setPluginSaveState({ kind: "idle" });
        setPluginError(
          `${t("toolsPermSaveFailed")}: ${err instanceof Error ? err.message : String(err)}`,
        );
      } finally {
        pluginPendingOpsRef.current -= 1;
        setPendingPluginTools((prev) => {
          const next = new Set(prev);
          for (const name of names) next.delete(name);
          return next;
        });
      }
    });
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

  const pluginToolMatches = (tool: LazyToolEntry, groupDisplayName: string) => {
    const d = pluginToolDisplay(tool, locale);
    return matches(
      q,
      d.title,
      d.secondaryTitle,
      tool.title?.zhCn,
      tool.title?.en,
      tool.name,
      tool.toolName,
      d.summary,
      tool.summary?.zhCn,
      tool.summary?.en,
      tool.description,
      groupDisplayName,
      tool.pluginName?.zhCn,
      tool.pluginName?.en,
      tool.pluginKey,
    );
  };

  const renderPluginTool = (tool: LazyToolEntry) => {
    const d = pluginToolDisplay(tool, locale);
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

  const matchedBuiltinGroups = groups
    .map((group) => ({ group, shown: group.tools.filter((tool) => toolMatches(tool, group)) }))
    .filter(({ shown }) => !q || shown.length > 0);
  const matchedBuiltinTools = matchedBuiltinGroups.flatMap(({ shown }) => shown);
  const matchedBuiltinAllowed = matchedBuiltinTools.filter(
    (tool) => !isBuiltinToolBlocked(tool.name, disabled),
  ).length;

  const renderedBuiltin = matchedBuiltinGroups.map(({ group, shown }) =>
    renderBuiltinGroup(group, shown),
  );

  const matchedPluginGroups = pluginGroups
    .map(([key, group]) => ({
      key,
      group,
      shown: group.tools.filter((tool) => pluginToolMatches(tool, group.name)),
    }))
    .filter(({ shown }) => !q || shown.length > 0);
  const matchedPluginTools = matchedPluginGroups.flatMap(({ shown }) => shown);
  const matchedPluginBusy = matchedPluginTools.some((tool) => pendingPluginTools.has(tool.name));

  const renderedPlugin = matchedPluginGroups.map(({ key, group, shown }) => {
    const open = q ? true : openGroups.has(`plugin:${key}`);
    const groupBusy = shown.some((tool) => pendingPluginTools.has(tool.name));
    const countLabel =
      q && shown.length < group.tools.length
        ? tv("toolsPermMatchedToolCount", { matched: shown.length, total: group.tools.length })
        : tv("toolsPermToolCount", { count: group.tools.length });
    return (
      <div
        key={key}
        data-testid={`plugin-group-${key}`}
        className="border-t border-[var(--border-hairline)] first:border-t-0"
      >
        <div className="flex flex-wrap items-center gap-3 px-4 py-3">
          <button
            type="button"
            aria-expanded={open}
            onClick={() => toggleGroup(`plugin:${key}`)}
            className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
          >
            {open ? (
              <ChevronDown className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            ) : (
              <ChevronRight className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
            )}
            <span className="text-[13px] font-medium text-[var(--text-primary)]">
              {group.name}
            </span>
            <span className="ml-auto text-[12px] text-[var(--text-secondary)]">{countLabel}</span>
          </button>
          {!isEnterprise && shown.length > 0 ? (
            <div className="flex flex-wrap items-center gap-2" data-testid={`plugin-group-batch-${key}`}>
              {showLoadingMode ? (
                <SegmentedControl<ToolCatalogMode>
                  ariaLabel={tv("toolsPermGroupModeLabel", { group: group.name })}
                  size="xs"
                  value={commonCatalogMode(shown)}
                  onChange={(catalogMode) => updatePoliciesBatch(shown, { catalogMode })}
                  options={(["auto", "pin", "lazy"] as const).map((m) => ({
                    value: m,
                    label: modeLabel(m),
                    disabled: enterprisePaused || groupBusy,
                  }))}
                />
              ) : null}
              <SegmentedControl<ToolApprovalPolicy>
                ariaLabel={tv("toolsPermGroupApprovalLabel", { group: group.name })}
                size="xs"
                value={commonApproval(shown)}
                onChange={(approval) => updatePoliciesBatch(shown, { approval })}
                options={(["allow", "ask", "block"] as const).map((a) => ({
                  value: a,
                  label: approvalLabel(a),
                  disabled: enterprisePaused || groupBusy,
                }))}
              />
            </div>
          ) : null}
        </div>
        {open ? <div className="pb-1">{shown.map(renderPluginTool)}</div> : null}
      </div>
    );
  });

  const showBuiltinBatch = matchedBuiltinTools.length > 0;
  const showPluginBatch = !isEnterprise && matchedPluginTools.length > 0;
  const showBatchBar = showBuiltinBatch || showPluginBatch;

  const feedback = (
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
  );

  const builtinTotal = groups.reduce((n, g) => n + g.tools.length, 0);
  const pluginList = pluginTools?.tools ?? [];
  const allowCount = pluginList.filter((x) => x.approval === "allow").length;
  const askCount = pluginList.filter((x) => x.approval === "ask").length;
  const pluginSummary = !pluginTools
    ? null
    : pluginList.length === 0
      ? t("toolsSmartPluginsEmpty")
      : askCount === 0
        ? tv("toolsSmartPluginsAllAllow", { count: pluginList.length })
        : allowCount === 0
          ? tv("toolsSmartPluginsAllAsk", { count: pluginList.length })
          : tv("toolsSmartPlugins", { count: pluginList.length, allow: allowCount, ask: askCount });
  const smartItems = [
    tv("toolsSmartBuiltin", { count: builtinTotal }),
    pluginSummary,
    t("toolsSmartLoading"),
  ].filter((text): text is string => Boolean(text));

  return (
    <div data-testid="settings-tools-panel" className="space-y-4">
      <SettingsIntro>{t("toolsPermIntro")}</SettingsIntro>

      {isEnterprise ? null : (
        <SettingsGroup>
          <SettingsRow
            title={t("toolsModeLabel")}
            description={view === "custom" ? t("toolsModeCustomDesc") : t("toolsModeSmartDesc")}
            control={
              <SegmentedControl<ToolPermissionView>
                ariaLabel={t("toolsModeLabel")}
                size="xs"
                value={view ?? "smart"}
                onChange={chooseView}
                options={[
                  { value: "smart", label: t("toolsModeSmart"), disabled: enterprisePaused || !loaded },
                  { value: "custom", label: t("toolsModeCustom") },
                ]}
              />
            }
          />
        </SettingsGroup>
      )}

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

      {view === null ? (
        <p className="px-1 text-[12.5px] text-[var(--text-secondary)]" data-testid="tools-perm-loading">
          {t("toolsSmartReading")}
        </p>
      ) : view === "smart" ? (
        <section data-testid="tools-smart-summary">
          <SettingsGroup>
            {smartItems.map((text) => (
              <div
                key={text}
                className="flex items-start gap-2.5 border-t border-[var(--border-hairline)] px-4 py-3 first:border-t-0"
              >
                <Check
                  className="mt-0.5 size-4 shrink-0 text-[var(--status-success-fg)]"
                  strokeWidth={2}
                />
                <span className="text-[13px] leading-5 text-[var(--text-primary)]">{text}</span>
              </div>
            ))}
          </SettingsGroup>
          <p className="mt-2 px-1 text-[12px] text-[var(--text-tertiary)]">{t("toolsSmartHint")}</p>
          {feedback}
          {pluginError ? (
            <p className="mt-2 px-1 text-[12px] text-[var(--status-danger-fg)]">{pluginError}</p>
          ) : null}
        </section>
      ) : (
        <>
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

          {showBatchBar ? (
            <section data-testid="tools-batch-bar">
              <SettingsGroup>
                <div className="flex flex-wrap items-center gap-2 px-4 py-2.5 text-[12px] font-medium text-[var(--text-secondary)]">
                  <span>{q ? t("toolsPermBatchSearchTitle") : t("toolsPermBatchTitle")}</span>
                  {q ? (
                    <Badge tone="neutral" size="sm">
                      {query.trim()}
                    </Badge>
                  ) : null}
                </div>
                {showBuiltinBatch ? (
                  <div
                    data-testid="tools-batch-builtin"
                    className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)] px-4 py-2.5"
                  >
                    <span className="text-[12.5px] text-[var(--text-primary)]">
                      {tv("toolsPermBatchBuiltinScope", {
                        count: matchedBuiltinTools.length,
                        allowed: matchedBuiltinAllowed,
                      })}
                    </span>
                    <div className="flex items-center gap-1.5">
                      <Button
                        size="xs"
                        variant="secondary"
                        disabled={builtinLocked || matchedBuiltinAllowed === matchedBuiltinTools.length}
                        onClick={() => setToolsBlocked(matchedBuiltinTools, false)}
                        data-testid="tools-batch-builtin-allow"
                      >
                        {t("toolsPermBatchAllowAll")}
                      </Button>
                      <Button
                        size="xs"
                        variant="secondary"
                        disabled={builtinLocked || matchedBuiltinAllowed === 0}
                        onClick={() => setToolsBlocked(matchedBuiltinTools, true)}
                        data-testid="tools-batch-builtin-block"
                      >
                        {t("toolsPermBatchBlockAll")}
                      </Button>
                    </div>
                  </div>
                ) : null}
                {showPluginBatch ? (
                  <div
                    data-testid="tools-batch-plugin"
                    className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)] px-4 py-2.5"
                  >
                    <span className="text-[12.5px] text-[var(--text-primary)]">
                      {tv("toolsPermBatchPluginScope", { count: matchedPluginTools.length })}
                    </span>
                    <div className="flex flex-wrap items-center gap-2">
                      {showLoadingMode ? (
                        <SegmentedControl<ToolCatalogMode>
                          ariaLabel={t("toolsPermBatchModeLabel")}
                          size="xs"
                          value={commonCatalogMode(matchedPluginTools)}
                          onChange={(catalogMode) =>
                            updatePoliciesBatch(matchedPluginTools, { catalogMode })
                          }
                          options={(["auto", "pin", "lazy"] as const).map((m) => ({
                            value: m,
                            label: modeLabel(m),
                            disabled: enterprisePaused || matchedPluginBusy,
                          }))}
                        />
                      ) : null}
                      <SegmentedControl<ToolApprovalPolicy>
                        ariaLabel={t("toolsPermBatchApprovalLabel")}
                        size="xs"
                        value={commonApproval(matchedPluginTools)}
                        onChange={(approval) =>
                          updatePoliciesBatch(matchedPluginTools, { approval })
                        }
                        options={(["allow", "ask", "block"] as const).map((a) => ({
                          value: a,
                          label: approvalLabel(a),
                          disabled: enterprisePaused || matchedPluginBusy,
                        }))}
                      />
                    </div>
                  </div>
                ) : null}
              </SettingsGroup>
            </section>
          ) : null}

          <section data-testid="tools-builtin-section">
            <SectionLabel>{t("toolsPermBuiltinHeading")}</SectionLabel>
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
            {feedback}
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
            {pluginSaveState.kind !== "idle" && !pluginError ? (
              <p
                className="mt-2 px-1 text-[12px] text-[var(--text-tertiary)]"
                data-testid="tools-plugin-feedback"
                aria-live="polite"
              >
                {pluginSaveState.kind === "saving"
                  ? t("toolsPermPluginSaving")
                  : tv("toolsPermPluginBatchSaved", { count: pluginSaveState.count })}
              </p>
            ) : null}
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
        </>
      )}

      <Modal
        open={confirmSmart}
        onOpenChange={setConfirmSmart}
        title={t("toolsSmartConfirmTitle")}
        size="sm"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setConfirmSmart(false)}>
              {t("cancel")}
            </Button>
            <Button variant="primary" size="sm" onClick={restoreSmart} data-testid="tools-smart-confirm">
              {t("toolsSmartConfirmAction")}
            </Button>
          </>
        }
      >
        <p className="text-[13px] leading-5 text-[var(--text-secondary)]">
          {tv(
            customizedPluginTools.length === 0
              ? "toolsSmartConfirmBuiltinOnly"
              : builtinChanges === 0
                ? "toolsSmartConfirmPluginsOnly"
                : "toolsSmartConfirmBody",
            { builtin: builtinChanges, plugins: customizedPluginTools.length },
          )}
        </p>
      </Modal>
    </div>
  );
}
