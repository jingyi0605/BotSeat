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
import type { WorkspaceApi } from "../../lib/api-client";
import type { PluginCenterSnapshot, ToolApprovalPolicy, ToolCatalogMode } from "../../lib/types";

export interface PluginsViewProps {
  api: WorkspaceApi | null;
  isEnterprise: boolean;
  enterprisePaused: boolean;
}

const SOURCE_LABELS = {
  marketplace: "官方市场",
  mcp: "自定义 MCP",
  pipedream: "Pipedream Connect",
  composio: "Composio",
  openapi: "OpenAPI 3.x",
  enterprise_private: "企业私有受控",
} as const;

export function PluginsView({ api, isEnterprise, enterprisePaused }: PluginsViewProps) {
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
    if (!api || !importName.trim()) return;
    const updated = await api.importCustomConnector(importKind, importName, importSpec);
    setData(updated);
    setImportOpen(false);
    setImportName("");
    setImportSpec("");
  };

  if (loading && !data) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>加载插件与工具目录...</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[960px] mx-auto space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Blocks className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
            <h2 className="text-h1 text-[var(--text-primary)]">
              插件中心（MCP / Pipedream / Composio / OpenAPI 3.x）
            </h2>
          </div>

          <div className="flex items-center gap-2">
            <SegmentedControl<"catalog" | "lazy_tools">
              ariaLabel="Plugin center tab"
              size="xs"
              value={tab}
              onChange={setTab}
              options={[
                { value: "catalog", label: `连接器目录 (${data?.plugins.length ?? 0})` },
                { value: "lazy_tools", label: `智能 LazyToolCatalog (${data?.tools.length ?? 0})` },
              ]}
            />
            <Button
              variant="primary"
              size="xs"
              disabled={enterprisePaused}
              leftIcon={<Plus strokeWidth={1.75} />}
              onClick={() => setImportOpen(true)}
            >
              导入 MCP / OpenAPI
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
                          {SOURCE_LABELS[plg.source]}
                        </Badge>
                        <span className="text-micro text-[var(--text-tertiary)] font-mono">
                          v{plg.version}
                        </span>
                      </div>
                    </div>
                    <Badge tone={plg.connected ? "success" : "neutral"} dot>
                      {plg.connected ? "已连接" : plg.installed ? "已安装" : "未安装"}
                    </Badge>
                  </div>
                  <p className="text-caption text-[var(--text-secondary)]">{plg.description}</p>
                </div>

                <div className="flex items-center justify-between gap-2 pt-2 border-t border-[var(--border-hairline)]">
                  <span className="text-micro text-[var(--text-tertiary)] inline-flex items-center gap-1">
                    {plg.authKind === "qr" && <QrCode className="w-3.5 h-3.5" strokeWidth={1.75} />}
                    鉴权：{plg.authKind.toUpperCase()}
                  </span>
                  {plg.enterpriseLocked ? (
                    <Badge tone="enterprise" size="sm">
                      Hub 托管只读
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
                      {plg.installed ? "停用" : "安装并连接"}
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
                  <span>智能 LazyToolCatalog 折叠阈值与写操作审批</span>
                </div>
                <p className="mt-0.5 text-caption text-[var(--text-secondary)]">
                  外部工具总数超过阈值时自动折叠为元工具，读工具默认 Allow 放行，写工具默认 Ask 审批；支持按工具粒度覆写 Auto / Pin / Lazy。
                </p>
              </div>
              <div className="flex items-center gap-2">
                <span className="text-caption text-[var(--text-secondary)]">折叠阈值</span>
                <input
                  type="number"
                  min={5}
                  max={100}
                  value={data.lazyThreshold}
                  disabled={enterprisePaused}
                  onChange={(e) => {
                    const num = Number(e.target.value);
                    if (!api || !Number.isFinite(num)) return;
                    void api.updateLazyThreshold(num).then(setData);
                  }}
                  className="w-16 px-2 py-1 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-input)] text-body-sm text-center tabular-nums"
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
                        if (!api || enterprisePaused) return;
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
                        if (!api || enterprisePaused) return;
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
                企业空间下，Hub 强制策略工具不可越权放行，高风险写操作受统一合规审计保护。
              </p>
            )}
          </Card>
        )}
      </div>

      {/* Custom MCP-JSON / OpenAPI 3.x / URL Import Modal */}
      <Modal
        open={importOpen}
        onOpenChange={setImportOpen}
        title="导入自定义连接器（MCP-JSON / OpenAPI 3.x / URL）"
        maxWidthClass="max-w-[560px]"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setImportOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={!importName.trim()}
              leftIcon={<Upload strokeWidth={1.75} />}
              onClick={() => void handleImportSubmit({ preventDefault() {} } as FormEvent)}
            >
              解析并导入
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
              { value: "openapi", label: "OpenAPI 3.x (JSON/YAML)" },
              { value: "mcp", label: "自定义 MCP-JSON" },
              { value: "url", label: "压缩包 / URL 导入" },
            ]}
          />
          <Input
            label="连接器名称"
            placeholder="例如：内部 CRM OpenAPI 或 GitLab MCP"
            value={importName}
            onChange={(e) => setImportName(e.target.value)}
            required
          />
          <Textarea
            label={importKind === "url" ? "插件包 URL" : "规格定义（JSON / YAML）"}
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
