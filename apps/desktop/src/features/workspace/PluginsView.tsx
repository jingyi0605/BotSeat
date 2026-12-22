import { useEffect, useState, type FormEvent } from "react";
import { Blocks, Lock, Plus, QrCode, Sliders, Upload } from "lucide-react";
import {
  Badge,
  Button,
  Card,
  Input,
  Modal,
  SegmentedControl,
  Spinner,
  Textarea,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  PluginCenterSnapshot,
  PluginItem,
  ToolApprovalPolicy,
  ToolCatalogMode,
} from "../../lib/types";

export interface PluginsViewProps {
  api: WorkspaceApi | null;
  locale?: Locale;
  isEnterprise: boolean;
  enterprisePaused: boolean;
}

const SOURCE_KEYS: Record<PluginItem["source"], AppMessageKey> = {
  marketplace: "pluginsSourceMarketplace",
  mcp: "pluginsSourceMcp",
  pipedream: "pluginsSourcePipedream",
  composio: "pluginsSourceComposio",
  openapi: "pluginsSourceOpenapi",
  enterprise_private: "pluginsSourceEnterprisePrivate",
};

export function PluginsView({
  api,
  locale = "zh-CN",
  isEnterprise,
  enterprisePaused,
}: PluginsViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [data, setData] = useState<PluginCenterSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [tab, setTab] = useState<"catalog" | "lazy_tools">("catalog");
  const [importKind, setImportKind] = useState<"mcp" | "openapi" | "url">("openapi");
  const [importOpen, setImportOpen] = useState(false);
  const [importName, setImportName] = useState("");
  const [importSpec, setImportSpec] = useState("");

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .getPluginCenter()
      .then((snap) => {
        if (!cancelled) setData(snap);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  const handleImportSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !importName.trim() || enterprisePaused) return;
    const updated = await api.importCustomConnector(importKind, importName.trim(), importSpec.trim());
    setData(updated);
    setImportName("");
    setImportSpec("");
    setImportOpen(false);
  };

  if (loading && !data) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("pluginsLoading")}</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[980px] mx-auto space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Blocks className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
            <h2 className="text-h1 text-[var(--text-primary)]">{t("pluginsTitle")}</h2>
          </div>

          <div className="flex items-center gap-2">
            <SegmentedControl<"catalog" | "lazy_tools">
              ariaLabel="Plugin center tab"
              size="xs"
              value={tab}
              onChange={setTab}
              options={[
                { value: "catalog", label: `${t("pluginsCatalogTab")} (${data?.plugins.length ?? 0})` },
                { value: "lazy_tools", label: `${t("pluginsLazyTab")} (${data?.tools.length ?? 0})` },
              ]}
            />
            <Button
              variant="primary"
              size="xs"
              disabled={enterprisePaused}
              leftIcon={<Plus strokeWidth={1.75} />}
              onClick={() => setImportOpen(true)}
            >
              {t("pluginsImportBtn")}
            </Button>
          </div>
        </div>

        {tab === "catalog" && data && (
          <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
            {data.plugins.map((plg) => (
              <Card key={plg.id} className="p-4 flex flex-col justify-between gap-3">
                <div className="space-y-2">
                  <div className="flex items-start justify-between gap-2">
                    <div>
                      <div className="flex items-center gap-2">
                        <span className="text-h3 text-[var(--text-primary)]">{plg.name}</span>
                        {plg.enterpriseLocked && (
                          <Lock className="w-3.5 h-3.5 text-[var(--status-enterprise-fg)]" strokeWidth={1.75} />
                        )}
                      </div>
                      <div className="flex items-center gap-1.5 mt-1">
                        <Badge
                          tone={plg.source === "enterprise_private" ? "enterprise" : "neutral"}
                          size="sm"
                        >
                          {t(SOURCE_KEYS[plg.source])}
                        </Badge>
                        <span className="text-micro text-[var(--text-tertiary)] font-mono">
                          v{plg.version}
                        </span>
                      </div>
                    </div>
                    <Badge tone={plg.connected ? "success" : "neutral"} dot>
                      {plg.connected
                        ? t("pluginsStatusConnected")
                        : plg.installed
                          ? t("pluginsStatusInstalled")
                          : t("pluginsStatusUninstalled")}
                    </Badge>
                  </div>
                  <p className="text-caption text-[var(--text-secondary)]">{plg.description}</p>
                </div>

                <div className="flex items-center justify-between gap-2 pt-2 border-t border-[var(--border-hairline)]">
                  <span className="text-micro text-[var(--text-tertiary)] inline-flex items-center gap-1">
                    {plg.authKind === "qr" && <QrCode className="w-3.5 h-3.5" strokeWidth={1.75} />}
                    {t("pluginsAuthPrefix")} {plg.authKind.toUpperCase()}
                  </span>
                  {plg.enterpriseLocked ? (
                    <Badge tone="enterprise" size="sm">
                      {t("pluginsEnterpriseReadonlyBadge")}
                    </Badge>
                  ) : (
                    <Button
                      variant={plg.installed ? "secondary" : "primary"}
                      size="xs"
                      disabled={enterprisePaused}
                      onClick={() => {
                        if (!api) return;
                        void api.togglePluginInstall(plg.id, !plg.installed).then(setData);
                      }}
                    >
                      {plg.installed ? t("pluginsDisableBtn") : t("pluginsInstallBtn")}
                    </Button>
                  )}
                </div>
              </Card>
            ))}
          </div>
        )}

        {tab === "lazy_tools" && data && (
          <Card className="p-5 space-y-4" data-testid="lazy-tool-catalog-panel">
            <div className="flex flex-wrap items-center justify-between gap-3 pb-3 border-b border-[var(--border-hairline)]">
              <div>
                <div className="flex items-center gap-2 text-h2 text-[var(--text-primary)]">
                  <Sliders className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
                  <span>{t("pluginsLazyTitle")}</span>
                </div>
                <p className="mt-0.5 text-caption text-[var(--text-secondary)]">
                  {t("pluginsLazyDesc")}
                </p>
              </div>
              <div className="flex items-center gap-2">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("pluginsLazyThresholdLabel")}
                </span>
                <input
                  type="number"
                  min={5}
                  max={100}
                  value={data.lazyThreshold}
                  disabled={enterprisePaused || isEnterprise}
                  onChange={(e) => {
                    const num = Number(e.target.value);
                    if (!api || !Number.isFinite(num)) return;
                    void api.updateLazyThreshold(num).then(setData);
                  }}
                  className="w-16 px-2 py-1 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-input)] text-body-sm text-center tabular-nums disabled:opacity-60"
                />
              </div>
            </div>

            <div className="divide-y divide-[var(--border-hairline)]">
              {data.tools.map((tool) => (
                <div key={tool.name} className="py-3 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    <span className="text-code text-[var(--text-primary)]">{tool.name}</span>
                    <Badge tone="neutral" size="sm">
                      {tool.source}
                    </Badge>
                    <Badge tone={tool.access === "read" ? "success" : "warning"} size="sm">
                      {tool.access === "read" ? "Read" : "Write"}
                    </Badge>
                  </div>

                  <div className="flex flex-wrap items-center gap-2">
                    <SegmentedControl<ToolCatalogMode>
                      ariaLabel={`Catalog mode for ${tool.name}`}
                      size="xs"
                      value={tool.catalogMode}
                      onChange={(catalogMode) => {
                        if (!api || enterprisePaused || isEnterprise) return;
                        void api.updateLazyToolPolicy(tool.name, { catalogMode }).then(setData);
                      }}
                      options={[
                        { value: "auto", label: "Auto" },
                        { value: "pin", label: "Pin" },
                        { value: "lazy", label: "Lazy" },
                      ]}
                    />

                    <SegmentedControl<ToolApprovalPolicy>
                      ariaLabel={`Approval policy for ${tool.name}`}
                      size="xs"
                      value={tool.approval}
                      onChange={(approval) => {
                        if (!api || enterprisePaused || isEnterprise) return;
                        void api.updateLazyToolPolicy(tool.name, { approval }).then(setData);
                      }}
                      options={[
                        { value: "allow", label: "Allow" },
                        { value: "ask", label: "Ask" },
                        { value: "block", label: "Block" },
                      ]}
                    />
                  </div>
                </div>
              ))}
            </div>

            {isEnterprise && (
              <p className="text-micro text-[var(--text-tertiary)]">
                {t("pluginsEnterprisePolicyHint")}
              </p>
            )}
          </Card>
        )}
      </div>

      {/* Custom MCP-JSON / OpenAPI 3.x / URL Import Modal */}
      <Modal
        open={importOpen}
        onOpenChange={setImportOpen}
        title={t("pluginsImportModalTitle")}
        maxWidthClass="max-w-[560px]"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setImportOpen(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={!importName.trim()}
              leftIcon={<Upload strokeWidth={1.75} />}
              onClick={() => void handleImportSubmit({ preventDefault() {} } as FormEvent)}
            >
              {t("pluginsImportSubmitBtn")}
            </Button>
          </>
        }
      >
        <form onSubmit={(e) => void handleImportSubmit(e)} className="space-y-3.5">
          <SegmentedControl<"openapi" | "mcp" | "url">
            ariaLabel="Import connector kind"
            size="xs"
            value={importKind}
            onChange={setImportKind}
            options={[
              { value: "openapi", label: t("pluginsImportOpenapiLabel") },
              { value: "mcp", label: t("pluginsImportMcpLabel") },
              { value: "url", label: t("pluginsImportUrlLabel") },
            ]}
          />
          <Input
            label={t("pluginsImportNameLabel")}
            placeholder={t("pluginsImportNamePlaceholder")}
            value={importName}
            onChange={(e) => setImportName(e.target.value)}
            required
          />
          <Textarea
            label={
              importKind === "url"
                ? t("pluginsImportUrlFieldLabel")
                : t("pluginsImportSpecFieldLabel")
            }
            placeholder={
              importKind === "openapi"
                ? 'openapi: "3.1.0"\ninfo: { title: "CRM API" }'
                : '{ "mcpServers": { "custom": { "url": "https://..." } } }'
            }
            value={importSpec}
            onChange={(e) => setImportSpec(e.target.value)}
          />
        </form>
      </Modal>
    </div>
  );
}
