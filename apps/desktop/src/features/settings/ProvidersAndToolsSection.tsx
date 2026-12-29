import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, ChevronUp } from "lucide-react";
import { Badge, Button, SegmentedControl, Select } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  PluginCenterSnapshot,
  WebProvidersFullView,
  WebToolKind,
  WebToolStrategy,
} from "../../lib/types";
import { SettingsGroup, SettingsHeading, SettingsIntro, SettingsRow } from "./SettingsUi";
import { ToolsPermissionsSection } from "./ToolsPermissionsSection";

interface WebProviderCatalogEntry {
  id: string;
  name: string;
  keyed: boolean;
}

const CATALOG: Record<WebToolKind, ReadonlyArray<WebProviderCatalogEntry>> = {
  search: [
    { id: "tavily", name: "Tavily", keyed: true },
    { id: "brave", name: "Brave Search", keyed: true },
    { id: "exa", name: "Exa", keyed: true },
    { id: "serper", name: "Serper", keyed: true },
  ],
  fetch: [
    { id: "builtin", name: "Built-in Fetch", keyed: false },
    { id: "jina", name: "Jina Reader", keyed: true },
    { id: "firecrawl", name: "Firecrawl", keyed: true },
  ],
};

export function ProvidersSection({
  api,
  locale,
  isEnterprise,
  embedded = false,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  embedded?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [view, setView] = useState<WebProvidersFullView | null>(null);
  const [page, setPage] = useState<WebToolKind | null>(null);
  const [draftProviders, setDraftProviders] = useState<string[]>([]);
  const [strategy, setStrategy] = useState<WebToolStrategy>("failover");
  const [typedKeys, setTypedKeys] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getWebProvidersConfig || isEnterprise) return;
    let active = true;
    void api
      .getWebProvidersConfig()
      .then((res) => {
        if (active) setView(res);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, isEnterprise]);

  if (isEnterprise) {
    return (
      <div data-testid="settings-providers-panel">
        {embedded ? null : <SettingsHeading>{t("settingsTabProviders")}</SettingsHeading>}
        <SettingsIntro>{t("settingsProvidersEnterpriseIntro")}</SettingsIntro>
      </div>
    );
  }

  const openPage = (tool: WebToolKind | null) => {
    setPage(tool);
    setFeedback(null);
    setTypedKeys({});
    if (tool && view) {
      setDraftProviders([...(view[tool]?.providers ?? [])]);
      setStrategy(view[tool]?.strategy ?? "failover");
    }
  };

  if (!page) {
    return (
      <div data-testid="settings-providers-panel">
        {embedded ? null : <SettingsHeading>{t("settingsTabProviders")}</SettingsHeading>}
        <SettingsIntro>{t("settingsProvidersIntro")}</SettingsIntro>
        <SettingsGroup>
          {(["search", "fetch"] as const).map((tool) => {
            const selectedId = view?.[tool]?.selected ?? view?.[tool]?.providers?.[0] ?? null;
            const info = CATALOG[tool].find((p) => p.id === selectedId);
            return (
              <button
                key={tool}
                type="button"
                onClick={() => openPage(tool)}
                className="bs-settings-row w-full text-left cursor-pointer hover:opacity-85 transition-opacity"
              >
                <div className="min-w-0 flex-1">
                  <div className="text-[13px] font-medium text-[var(--text-primary)]">
                    {tool === "search"
                      ? t("settingsProvidersSearchTitle")
                      : t("settingsProvidersFetchTitle")}
                  </div>
                  <div className="text-[12px] text-[var(--text-secondary)]">
                    {tool === "search"
                      ? t("settingsProvidersSearchDesc")
                      : t("settingsProvidersFetchDesc")}
                  </div>
                </div>
                <div className="flex items-center gap-2 shrink-0 text-[12.5px] text-[var(--text-secondary)]">
                  <span>{info?.name ?? t("settingsOff")}</span>
                  <ChevronRight className="size-4 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                </div>
              </button>
            );
          })}
        </SettingsGroup>
      </div>
    );
  }

  const listStatus =
    page === "search" ? (view?.searchProviders ?? []) : (view?.fetchProviders ?? []);

  const handleSave = async () => {
    if (!api?.patchWebProvidersConfig) return;
    setBusy("save");
    setFeedback(null);
    try {
      const keys = Object.entries(typedKeys)
        .filter(([, val]) => val.trim().length > 0)
        .map(([provider, val]) => ({ tool: page, provider, apiKey: val.trim() }));
      const next = await api.patchWebProvidersConfig({
        [page]: {
          strategy,
          providers: draftProviders,
          selected: draftProviders[0] ?? null,
        },
        ...(keys.length > 0 ? { keys } : {}),
      });
      setView(next);
      setTypedKeys({});
      setFeedback(t("settingsSavedFeedback"));
    } finally {
      setBusy(null);
    }
  };

  const handleCheck = async (providerId: string) => {
    if (!api?.checkWebProviderConfig) return;
    setBusy(`check:${providerId}`);
    try {
      const next = await api.checkWebProviderConfig(page, providerId);
      setView(next);
    } finally {
      setBusy(null);
    }
  };

  const ordered = [
    ...draftProviders,
    ...CATALOG[page].map((c) => c.id).filter((id) => !draftProviders.includes(id)),
  ]
    .map((id) => CATALOG[page].find((c) => c.id === id))
    .filter((entry): entry is WebProviderCatalogEntry => Boolean(entry));

  return (
    <div data-testid="settings-providers-panel">
      {embedded ? (
        <div className="-mt-1 mb-4 flex items-center gap-1 px-1 text-[13px] font-medium text-[var(--text-primary)]">
          <button
            type="button"
            onClick={() => openPage(null)}
            className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
          >
            {t("settingsProvidersBack")}
          </button>
          <ChevronRight className="size-3.5 text-[var(--text-tertiary)]" strokeWidth={1.75} />
          <span>
            {page === "search"
              ? t("settingsProvidersSearchTitle")
              : t("settingsProvidersFetchTitle")}
          </span>
        </div>
      ) : (
        <SettingsHeading>
          <button
            type="button"
            onClick={() => openPage(null)}
            className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
          >
            {t("settingsProvidersBack")}
          </button>
          <ChevronRight
            className="mx-1 inline size-4 align-[-2px] text-[var(--text-tertiary)]"
            strokeWidth={1.75}
          />
          <span>
            {page === "search"
              ? t("settingsProvidersSearchTitle")
              : t("settingsProvidersFetchTitle")}
          </span>
        </SettingsHeading>
      )}

      <SettingsGroup>
        <SettingsRow
          title={t("settingsProvidersStrategyTitle")}
          control={
            <Select
              aria-label={t("settingsProvidersStrategyTitle")}
              value={strategy}
              onValueChange={(next) => setStrategy(next as WebToolStrategy)}
              align="end"
              options={[
                { value: "failover", label: t("settingsProvidersStrategyFailover") },
                { value: "round_robin", label: t("settingsProvidersStrategyRoundRobin") },
              ]}
            />
          }
        />

        {ordered.map((entry) => {
          const checked = draftProviders.includes(entry.id);
          const pos = draftProviders.indexOf(entry.id);
          const status = listStatus.find((s) => s.id === entry.id);
          return (
            <div key={entry.id} className="border-t border-[var(--border-hairline)] py-3 space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="flex items-center gap-2.5 text-[13px] font-medium text-[var(--text-primary)] cursor-pointer">
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={(e) => {
                      setDraftProviders((cur) =>
                        e.target.checked
                          ? [...cur, entry.id]
                          : cur.filter((id) => id !== entry.id),
                      );
                    }}
                  />
                  <span>{entry.name}</span>
                  {status?.check?.status === "passed" ? (
                    <Badge tone="success" size="sm" dot>
                      {t("aiVerified")}
                    </Badge>
                  ) : status?.check?.status === "failed" ? (
                    <Badge tone="danger" size="sm">
                      {status.check.message}
                    </Badge>
                  ) : null}
                </label>

                <div className="flex items-center gap-1.5">
                  <Button
                    variant="secondary"
                    size="xs"
                    loading={busy === `check:${entry.id}`}
                    onClick={() => void handleCheck(entry.id)}
                  >
                    {t("settingsCheckBtn")}
                  </Button>
                  {checked ? (
                    <>
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={pos <= 0}
                        onClick={() =>
                          setDraftProviders((cur) => {
                            const copy = [...cur];
                            [copy[pos - 1], copy[pos]] = [copy[pos], copy[pos - 1]];
                            return copy;
                          })
                        }
                      >
                        <ChevronUp className="size-3.5" strokeWidth={1.75} />
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={pos === draftProviders.length - 1}
                        onClick={() =>
                          setDraftProviders((cur) => {
                            const copy = [...cur];
                            [copy[pos], copy[pos + 1]] = [copy[pos + 1], copy[pos]];
                            return copy;
                          })
                        }
                      >
                        <ChevronDown className="size-3.5" strokeWidth={1.75} />
                      </Button>
                    </>
                  ) : null}
                </div>
              </div>

              {entry.keyed ? (
                <div className="flex flex-wrap items-center gap-2 pl-6">
                  <input
                    type="password"
                    aria-label={`${entry.name} API key`}
                    value={typedKeys[entry.id] ?? ""}
                    onChange={(e) =>
                      setTypedKeys((prev) => ({ ...prev, [entry.id]: e.target.value }))
                    }
                    placeholder={
                      status?.secretSaved
                        ? t("settingsProvidersKeySaved")
                        : t("settingsProvidersApiKeyPlaceholder")
                    }
                    className="bs-settings-input w-[240px]"
                  />
                </div>
              ) : null}
            </div>
          );
        })}
      </SettingsGroup>

      <div className="mt-4 flex flex-wrap items-center justify-between gap-2 px-1">
        <span className="text-[12px] text-[var(--text-tertiary)]">
          {feedback ?? t("settingsProvidersKeyNote")}
        </span>
        <Button
          variant="primary"
          size="xs"
          loading={busy === "save"}
          onClick={() => void handleSave()}
        >
          {t("settingsSaveBtn")}
        </Button>
      </div>
    </div>
  );
}

export type ToolManagementSubTab = "providers" | "permissions";

export function ToolManagementSection({
  api,
  locale,
  isEnterprise,
  enterprisePaused,
  pluginTools,
  onPluginToolsChange,
  initialSubTab = null,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  enterprisePaused: boolean;
  pluginTools: PluginCenterSnapshot | null;
  onPluginToolsChange: (next: PluginCenterSnapshot) => void;
  initialSubTab?: ToolManagementSubTab | null;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const resolveSubTab = (preferred: ToolManagementSubTab | null): ToolManagementSubTab => {
    if (isEnterprise) return "permissions";
    return preferred === "permissions" ? "permissions" : "providers";
  };

  const [subTab, setSubTab] = useState<ToolManagementSubTab>(() => resolveSubTab(initialSubTab));

  useEffect(() => {
    if (isEnterprise) {
      setSubTab("permissions");
    } else if (initialSubTab) {
      setSubTab(initialSubTab);
    }
  }, [initialSubTab, isEnterprise]);

  const effectiveTab: ToolManagementSubTab = isEnterprise ? "permissions" : subTab;

  return (
    <div data-testid="settings-tool-management">
      {isEnterprise ? null : (
        <div className="mb-6" data-testid="settings-tools-tabs">
          <SegmentedControl<ToolManagementSubTab>
            ariaLabel={t("settingsTabToolManagement")}
            size="sm"
            value={effectiveTab}
            onChange={setSubTab}
            options={[
              { value: "providers", label: t("settingsTabProviders") },
              { value: "permissions", label: t("settingsTabTools") },
            ]}
          />
        </div>
      )}

      {effectiveTab === "providers" && !isEnterprise ? (
        <ProvidersSection api={api} locale={locale} isEnterprise={isEnterprise} embedded />
      ) : (
        <ToolsPermissionsSection
          api={api}
          locale={locale}
          isEnterprise={isEnterprise}
          enterprisePaused={enterprisePaused}
          pluginTools={pluginTools}
          onPluginToolsChange={onPluginToolsChange}
        />
      )}
    </div>
  );
}
