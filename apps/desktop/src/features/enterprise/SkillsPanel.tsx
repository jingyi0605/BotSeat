import { useState } from "react";
import { Badge, Banner, Button, Card, Modal, Select } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { EnterpriseClient } from "./client";
import { EmptyState, ErrorBar, FieldLabel, PanelHeader, useLoad, type EntT } from "./shared";
import type { AssetView, PolicySyncResult, SkillCatalogItem } from "./types";

export interface SkillsPanelProps {
  client: EnterpriseClient;
  t: EntT;
  bots: BotSummary[];
  paused: boolean;
  onChanged: () => void;
}

export function SkillsPanel({ client, t, bots, paused, onChanged }: SkillsPanelProps) {
  const data = useLoad(() => client.skillsCatalog(), true, [client]);
  const [installing, setInstalling] = useState<SkillCatalogItem | null>(null);
  const [target, setTarget] = useState("");
  const [uninstalling, setUninstalling] = useState<AssetView | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [syncResult, setSyncResult] = useState<PolicySyncResult | null>(null);

  const installedByKey = new Map((data.data?.installed ?? []).map((a) => [a.assetKey, a] as const));

  const install = async (skill: SkillCatalogItem) => {
    setBusy(true);
    setError(null);
    try {
      const asset = await client.installSkill(skill.id, target || undefined);
      setNotice(`${t("skillInstalled")}: ${asset.name ?? skill.name} v${asset.assetVersion}`);
      setInstalling(null);
      data.reload();
      onChanged();
    } catch (err) {
      setError(err);
      setInstalling(null);
    } finally {
      setBusy(false);
    }
  };

  const uninstall = async (asset: AssetView) => {
    setBusy(true);
    setError(null);
    try {
      await client.uninstallSkill(asset.assetKey);
      setNotice(t("skillUninstalled"));
      setUninstalling(null);
      data.reload();
      onChanged();
    } catch (err) {
      setError(err);
      setUninstalling(null);
    } finally {
      setBusy(false);
    }
  };

  const sync = async () => {
    setError(null);
    try {
      setSyncResult(await client.syncSkillPolicy());
      data.reload();
    } catch (err) {
      setError(err);
    }
  };

  const botName = (id: string | null) => (id ? (bots.find((b) => b.id === id)?.name ?? id) : t("workspaceWide"));

  return (
    <div data-testid="enterprise-skills">
      <PanelHeader
        title={t("navSkills")}
        intro={t("skillsIntro")}
        loading={data.loading}
        onRefresh={data.reload}
        t={t}
        actions={
          <Button size="sm" disabled={paused} onClick={() => void sync()}>
            {t("syncPolicy")}
          </Button>
        }
      />
      <ErrorBar error={data.error} t={t} onRetry={data.reload} />
      <ErrorBar error={error} t={t} />
      {notice ? (
        <Banner tone="success" className="mb-3" role="status" onDismiss={() => setNotice(null)}>
          {notice}
        </Banner>
      ) : null}
      {syncResult ? (
        <Banner tone="info" className="mb-3" role="status" onDismiss={() => setSyncResult(null)}>
          {t("policySynced")}: {syncResult.appliedCount} · {t("pausedAssets")}: {syncResult.pausedAssets}
        </Banner>
      ) : null}

      <h3 className="mb-2 px-1 text-[12px] font-semibold uppercase tracking-wide text-[var(--text-tertiary)]">
        {t("skillsInstalled")}
      </h3>
      {data.data && data.data.installed.length === 0 ? <EmptyState>{t("emptyInstalledSkills")}</EmptyState> : null}
      <div className="mb-5 space-y-2">
        {(data.data?.installed ?? []).map((a) => (
          <Card key={a.id} padded data-testid={`installed-skill-${a.assetKey}`}>
            <div className="flex items-center gap-2">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[14px] font-medium text-[var(--text-primary)]">{a.name ?? a.assetKey}</span>
                  <Badge tone="neutral" size="sm">
                    v{a.assetVersion}
                  </Badge>
                  <Badge tone={a.policyStatus === "active" ? "success" : "warning"} size="sm">
                    {a.policyStatus === "active" ? t("policyActive") : t("skillSuspended")}
                  </Badge>
                </div>
                <div className="mt-0.5 text-[12px] text-[var(--text-tertiary)]">
                  {t("installedFor")}: {botName(a.botId)}
                </div>
              </div>
              <Button size="xs" variant="danger" disabled={paused} onClick={() => setUninstalling(a)}>
                {t("uninstall")}
              </Button>
            </div>
          </Card>
        ))}
      </div>

      <h3 className="mb-2 px-1 text-[12px] font-semibold uppercase tracking-wide text-[var(--text-tertiary)]">
        {t("skillsCatalog")}
      </h3>
      {data.data && data.data.catalog.length === 0 ? <EmptyState>{t("emptySkillCatalog")}</EmptyState> : null}
      <div className="space-y-2">
        {(data.data?.catalog ?? []).map((s) => {
          const installed = installedByKey.get(s.id);
          return (
            <Card key={s.id} padded data-testid={`catalog-skill-${s.id}`}>
              <div className="flex items-start gap-3">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[14px] font-medium text-[var(--text-primary)]">{s.name}</span>
                    {s.version ? (
                      <Badge tone="neutral" size="sm">
                        v{s.version}
                      </Badge>
                    ) : null}
                    {installed ? (
                      <Badge tone="success" size="sm">
                        {t("installed")}
                      </Badge>
                    ) : null}
                  </div>
                  {s.description ? (
                    <p className="mt-1 text-[12.5px] text-[var(--text-secondary)]">{s.description}</p>
                  ) : null}
                </div>
                <Button
                  size="sm"
                  variant="primary"
                  disabled={paused}
                  onClick={() => {
                    setTarget("");
                    setInstalling(s);
                  }}
                >
                  {installed ? t("reinstall") : t("install")}
                </Button>
              </div>
            </Card>
          );
        })}
      </div>

      <Modal
        open={installing !== null}
        onOpenChange={(open) => !open && setInstalling(null)}
        title={installing ? `${t("install")}: ${installing.name}` : ""}
        description={t("installTargetHint")}
        size="sm"
        footer={
          <>
            <Button variant="ghost" onClick={() => setInstalling(null)}>
              {t("cancel")}
            </Button>
            <Button variant="primary" loading={busy} onClick={() => installing && void install(installing)}>
              {t("install")}
            </Button>
          </>
        }
      >
        <div className="px-5 pb-2">
          <FieldLabel>{t("installTarget")}</FieldLabel>
          <Select
            value={target}
            onValueChange={setTarget}
            aria-label={t("installTarget")}
            options={[{ value: "", label: t("workspaceWide") }, ...bots.map((b) => ({ value: b.id, label: b.name }))]}
          />
        </div>
      </Modal>

      <Modal
        open={uninstalling !== null}
        onOpenChange={(open) => !open && setUninstalling(null)}
        title={t("uninstallTitle")}
        description={uninstalling?.name ?? uninstalling?.assetKey}
        size="sm"
        footer={
          <>
            <Button variant="ghost" onClick={() => setUninstalling(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              loading={busy}
              onClick={() => uninstalling && void uninstall(uninstalling)}
            >
              {t("uninstall")}
            </Button>
          </>
        }
      />
    </div>
  );
}
