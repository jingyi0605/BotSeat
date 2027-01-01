import { useMemo, useState } from "react";
import { FileUp, Plus, Trash2 } from "lucide-react";
import { Badge, Banner, Button, Card, Input, Modal, SearchInput, SegmentedControl, Select, Switch } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import { ProjectPicker } from "./ProjectPicker";
import { SubmissionPanel } from "./SubmissionPanel";
import {
  EmptyState,
  ErrorBar,
  FieldLabel,
  PanelHeader,
  isSafeRelPath,
  splitList,
  useLoad,
  type EntT,
} from "./shared";
import type { AssetView, PreflightResult, TemplateCatalogItem } from "./types";

export interface TemplateCenterPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots?: BotSummary[];
  paused: boolean;
  /** Open the private chat of a bot just created from a template. */
  onOpenBot: (botId: string) => void;
  onChanged: () => void;
}

type KindFilter = "all" | "bot_role" | "outcome_workflow";

interface MountRow {
  fileId: string;
  mountPath: string;
}

interface UseTemplateDialogProps {
  item: TemplateCatalogItem | null;
  onClose: () => void;
  client: EnterpriseClient;
  t: EntT;
  paused: boolean;
  onOpenBot: (botId: string) => void;
  onDone: () => void;
}

function UseTemplateDialog({ item, onClose, client, t, paused, onOpenBot, onDone }: UseTemplateDialogProps) {
  return (
    <Modal
      open={item !== null}
      onOpenChange={(open) => !open && onClose()}
      title={item ? `${t("useTemplate")}: ${item.name}` : ""}
      description={item?.description}
      size="lg"
    >
      {item ? (
        <UseTemplateForm
          key={item.id}
          item={item}
          client={client}
          t={t}
          paused={paused}
          onOpenBot={onOpenBot}
          onDone={onDone}
          onClose={onClose}
        />
      ) : null}
    </Modal>
  );
}

function UseTemplateForm({
  item,
  client,
  t,
  paused,
  onOpenBot,
  onDone,
  onClose,
}: Omit<UseTemplateDialogProps, "item" | "onClose"> & { item: TemplateCatalogItem; onClose: () => void }) {
  const workflow = item.kind === "outcome_workflow";
  const [version, setVersion] = useState(item.version);
  const [name, setName] = useState(item.name);
  const [mounts, setMounts] = useState<MountRow[]>([]);
  const [approved, setApproved] = useState(false);
  const [projectId, setProjectId] = useState("");
  const [environmentId, setEnvironmentId] = useState("");
  const [slots, setSlots] = useState<Array<{ role: string; assignee: string }>>([{ role: "", assignee: "" }]);
  const [plugins, setPlugins] = useState(item.requiredPlugins.join(", "));
  const [title, setTitle] = useState("");
  const [check, setCheck] = useState<{ key: string; result: PreflightResult } | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState<"check" | "create" | null>(null);
  const [created, setCreated] = useState<{ botId?: string; label: string } | null>(null);

  const slotMap = Object.fromEntries(
    slots.filter((s) => s.role.trim() && s.assignee.trim()).map((s) => [s.role.trim(), s.assignee.trim()]),
  );
  const validMounts = mounts.every((m) => m.fileId.trim() && isSafeRelPath(m.mountPath));
  const mountsReady = mounts.length === 0 || validMounts;
  const workflowReady =
    !workflow ||
    (approved && projectId.trim() !== "" && environmentId.trim() !== "" && Object.keys(slotMap).length > 0);

  // The preflight is only valid for the exact inputs it ran against.
  const inputKey = JSON.stringify({ version, projectId, environmentId, plugins, workflow });
  const checkedOk = check?.key === inputKey && check.result.allowed && check.result.passed;

  const knowledgeMounts = mounts.map((m) => ({ fileId: m.fileId.trim(), mountPath: m.mountPath.trim() }));

  const runPreflight = async () => {
    setBusy("check");
    setError(null);
    try {
      const result = await client.preflight(item.id, {
        version,
        kind: workflow ? "outcome_workflow" : "bot_role",
        ...(workflow
          ? {
              projectId: projectId.trim(),
              executionEnvironmentId: environmentId.trim(),
              authorizedPlugins: splitList(plugins),
            }
          : {}),
      });
      setCheck({ key: inputKey, result });
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  const create = async () => {
    setBusy("create");
    setError(null);
    try {
      if (workflow) {
        const out = await client.instantiateOutcome(item.id, {
          version,
          approvalConfirmed: approved,
          projectId: projectId.trim(),
          executionEnvironmentId: environmentId.trim(),
          roleSlotMappings: slotMap,
          authorizedPlugins: splitList(plugins),
          ...(title.trim() ? { title: title.trim() } : {}),
          ...(knowledgeMounts.length ? { knowledgeMounts } : {}),
        });
        setCreated({ label: out.title || item.name });
      } else {
        const out = await client.importBot(item.id, {
          version,
          ...(name.trim() ? { name: name.trim() } : {}),
          ...(knowledgeMounts.length ? { knowledgeMounts } : {}),
        });
        setCreated({ botId: out.botId, label: out.botName || name });
      }
      onDone();
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  if (created) {
    return (
      <div className="space-y-3 px-5 pb-5">
        <Banner tone="success" role="status">
          {workflow ? t("outcomeCreated") : t("botCreated")}: {created.label}
        </Banner>
        <p className="text-[12.5px] text-[var(--text-secondary)]">{t("provenanceRecorded")}</p>
        <div className="flex gap-2">
          {created.botId ? (
            <Button
              variant="primary"
              onClick={() => {
                onOpenBot(created.botId as string);
                onClose();
              }}
            >
              {t("openBotChat")}
            </Button>
          ) : null}
          <Button onClick={onClose}>{t("close")}</Button>
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-3 px-5 pb-5" data-testid="use-template-form">
      <div>
        <FieldLabel>{t("version")}</FieldLabel>
        <Select
          value={version}
          onValueChange={setVersion}
          aria-label={t("version")}
          options={item.versions.map((v) => ({ value: v, label: v }))}
        />
      </div>

      {!workflow ? (
        <Input label={t("botName")} value={name} onChange={(e) => setName(e.target.value)} />
      ) : (
        <>
          <Input label={t("outcomeTitleOptional")} value={title} onChange={(e) => setTitle(e.target.value)} />
          <Banner tone="info">{t("reauthIntro")}</Banner>
          <label className="flex items-center gap-2 text-[13px] text-[var(--text-primary)]">
            <Switch checked={approved} onCheckedChange={setApproved} ariaLabel={t("reauthConfirm")} size="sm" />
            {t("reauthConfirm")}
          </label>
          <ProjectPicker
            client={client}
            t={t}
            label={t("projectId")}
            value={projectId}
            onChange={setProjectId}
            disabled={paused}
          />
          <Input
            label={t("executionEnvironmentId")}
            value={environmentId}
            onChange={(e) => setEnvironmentId(e.target.value)}
          />
          <div>
            <FieldLabel>{t("roleSlots")}</FieldLabel>
            {slots.map((s, idx) => (
              <div key={idx} className="mb-2 grid grid-cols-[1fr_1fr_auto] gap-2">
                <Input
                  aria-label={t("roleSlotName")}
                  placeholder={t("roleSlotName")}
                  value={s.role}
                  onChange={(e) =>
                    setSlots((rows) => rows.map((r, i) => (i === idx ? { ...r, role: e.target.value } : r)))
                  }
                />
                <Input
                  aria-label={t("roleSlotAssignee")}
                  placeholder={t("roleSlotAssignee")}
                  value={s.assignee}
                  onChange={(e) =>
                    setSlots((rows) => rows.map((r, i) => (i === idx ? { ...r, assignee: e.target.value } : r)))
                  }
                />
                <Button
                  size="xs"
                  variant="ghost"
                  aria-label={t("remove")}
                  onClick={() => setSlots((rows) => rows.filter((_, i) => i !== idx))}
                >
                  <Trash2 className="size-3.5" />
                </Button>
              </div>
            ))}
            <Button
              size="xs"
              variant="ghost"
              leftIcon={<Plus className="size-3.5" />}
              onClick={() => setSlots((rows) => [...rows, { role: "", assignee: "" }])}
            >
              {t("addRoleSlot")}
            </Button>
          </div>
          <Input label={t("authorizedPlugins")} value={plugins} onChange={(e) => setPlugins(e.target.value)} />
        </>
      )}

      {(item.knowledgeFiles?.length ?? 0) > 0 ? (
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface-hover)] p-2.5 text-[12px]">
          <div className="font-medium text-[var(--text-primary)]">{t("bundledKnowledgeFiles")}</div>
          <p className="mt-0.5 text-[var(--text-secondary)]">{t("bundledKnowledgeAutoMount")}</p>
          <ul className="mt-1 list-disc pl-4 text-[var(--text-secondary)]">
            {item.knowledgeFiles!.map((kf) => (
              <li key={kf.fileId}>
                {kf.normalizedFilename} ({kf.normalizedFormat})
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      <div>
        <FieldLabel>{t("knowledgeMounts")}</FieldLabel>
        {mounts.map((m, idx) => (
          <div key={idx} className="mb-2 grid grid-cols-[1fr_1fr_auto] gap-2">
            <Input
              aria-label={t("knowledgeFileId")}
              placeholder={t("knowledgeFileId")}
              value={m.fileId}
              onChange={(e) => setMounts((rows) => rows.map((r, i) => (i === idx ? { ...r, fileId: e.target.value } : r)))}
            />
            <Input
              aria-label={t("mountPath")}
              placeholder="knowledge/handbook.pdf"
              value={m.mountPath}
              error={m.mountPath && !isSafeRelPath(m.mountPath) ? t("errMountPath") : undefined}
              onChange={(e) =>
                setMounts((rows) => rows.map((r, i) => (i === idx ? { ...r, mountPath: e.target.value } : r)))
              }
            />
            <Button
              size="xs"
              variant="ghost"
              aria-label={t("remove")}
              onClick={() => setMounts((rows) => rows.filter((_, i) => i !== idx))}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        ))}
        <Button
          size="xs"
          variant="ghost"
          leftIcon={<Plus className="size-3.5" />}
          onClick={() => setMounts((rows) => [...rows, { fileId: "", mountPath: "" }])}
        >
          {t("addKnowledgeMount")}
        </Button>
      </div>

      {check && check.key === inputKey ? (
        check.result.allowed && check.result.passed ? (
          <Banner tone="success" role="status">
            {t("preflightPassed")}
          </Banner>
        ) : (
          <Banner tone="danger" role="alert">
            {t("preflightFailed")}
            {check.result.reason ? `: ${check.result.reason}` : ""}
          </Banner>
        )
      ) : check ? (
        <Banner tone="warning">{t("preflightStale")}</Banner>
      ) : null}
      <ErrorBar error={error} t={t} />

      <div className="flex gap-2">
        <Button
          loading={busy === "check"}
          disabled={paused || (workflow && !projectId.trim()) || !mountsReady}
          onClick={() => void runPreflight()}
        >
          {t("runPreflight")}
        </Button>
        <Button
          variant="primary"
          loading={busy === "create"}
          disabled={paused || !checkedOk || !workflowReady || !mountsReady}
          onClick={() => void create()}
        >
          {workflow ? t("instantiateWorkflow") : t("createBot")}
        </Button>
      </div>
      {!checkedOk ? <p className="text-[12px] text-[var(--text-tertiary)]">{t("preflightFirst")}</p> : null}
    </div>
  );
}

export function TemplateCenterPanel({
  client,
  t,
  locale,
  bots = [],
  paused,
  onOpenBot,
  onChanged,
}: TemplateCenterPanelProps) {
  const catalog = useLoad(() => client.catalog(), true, [client]);
  const provenance = useLoad(() => client.provenance(), true, [client]);
  const permissions = useLoad(() => client.templatePermissions(), true, [client]);
  const [kind, setKind] = useState<KindFilter>("all");
  const [query, setQuery] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [using, setUsing] = useState<TemplateCatalogItem | null>(null);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [reauthError, setReauthError] = useState<unknown>(null);
  const [reauthTarget, setReauthTarget] = useState<AssetView | null>(null);
  const [reauthConfirmed, setReauthConfirmed] = useState(false);
  const [submittedBanner, setSubmittedBanner] = useState<{ id: string; digest: string } | null>(null);
  // Missing permission data means "allowed"; only an explicit refusal locks the use buttons.
  const canUse = permissions.data ? permissions.data.canInstantiate : true;
  const pausedProvenanceCount = useMemo(
    () => (provenance.data ?? []).filter((p) => p.policyStatus !== "active").length,
    [provenance.data],
  );

  const items = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (catalog.data ?? []).filter(
      (i) =>
        (kind === "all" || i.kind === kind) &&
        (!q || `${i.name} ${i.description}`.toLowerCase().includes(q)),
    );
  }, [catalog.data, kind, query]);

  const reauthorize = async (entityType: string, entityId: string) => {
    setReauthError(null);
    try {
      await client.reauthorize(entityType, entityId);
      provenance.reload();
    } catch (err) {
      setReauthError(err);
    }
  };

  if (submitting) {
    return (
      <SubmissionPanel
        client={client}
        t={t}
        locale={locale}
        bots={bots}
        paused={paused}
        onBack={() => setSubmitting(false)}
        onSubmitted={(res) => {
          setSubmittedBanner(res);
          setSubmitting(false);
          catalog.reload();
        }}
      />
    );
  }

  return (
    <div data-testid="enterprise-templates">
      <PanelHeader
        title={t("navTemplates")}
        intro={t("templatesIntro")}
        loading={catalog.loading}
        onRefresh={() => {
          catalog.reload();
          provenance.reload();
        }}
        t={t}
        actions={
          <Button
            size="sm"
            variant="primary"
            leftIcon={<FileUp className="size-3.5" strokeWidth={1.75} />}
            onClick={() => {
              setSubmittedBanner(null);
              setSubmitting(true);
            }}
            data-testid="open-template-submit-btn"
          >
            {t("navSubmit")}
          </Button>
        }
      />
      <div className="mb-3 flex flex-wrap items-center gap-3">
        <SegmentedControl
          ariaLabel={t("navTemplates")}
          value={kind}
          onChange={setKind}
          options={[
            { value: "all", label: t("kindAll") },
            { value: "bot_role", label: t("kindRole") },
            { value: "outcome_workflow", label: t("kindWorkflow") },
          ]}
        />
        <SearchInput
          className="min-w-[200px] flex-1"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onClear={() => setQuery("")}
          placeholder={t("searchTemplates")}
          aria-label={t("searchTemplates")}
        />
      </div>
      <ErrorBar error={catalog.error} t={t} onRetry={catalog.reload} />
      {submittedBanner ? (
        <Banner tone="success" role="status" className="mb-3" data-testid="template-submitted-banner">
          {t("submitted")}: {submittedBanner.id || "—"} · {t("digest")}: {submittedBanner.digest.slice(0, 12)}
        </Banner>
      ) : null}
      {pausedProvenanceCount > 0 ? (
        <Banner tone="warning" className="mb-3" data-testid="templates-policy-paused-banner">
          {t("pausedProvenanceBanner", { count: pausedProvenanceCount })}
        </Banner>
      ) : null}
      {!canUse ? (
        <Banner tone="warning" className="mb-3" data-testid="templates-use-denied">
          {t("useNotPermitted")}
        </Banner>
      ) : null}
      {catalog.data && items.length === 0 ? <EmptyState>{t("emptyTemplates")}</EmptyState> : null}
      <div className="space-y-2">
        {items.map((i) => {
          const revoked = i.status?.toUpperCase() === "REVOKED";
          const showDetail = expandedId === i.id;
          const hasDetailContent = Boolean(
            i.instructions ||
              (i.skills?.length ?? 0) > 0 ||
              (i.workflowNodes?.length ?? 0) > 0 ||
              (i.knowledgeFiles?.length ?? 0) > 0,
          );
          return (
            <Card key={i.id} padded data-testid={`template-${i.id}`}>
              <div className="flex items-start gap-3">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="truncate text-[14px] font-medium text-[var(--text-primary)]">{i.name}</span>
                    <Badge tone={i.kind === "outcome_workflow" ? "accent" : "info"} size="sm">
                      {i.kind === "outcome_workflow" ? t("kindWorkflow") : t("kindRole")}
                    </Badge>
                    <Badge tone="neutral" size="sm">
                      v{i.version}
                    </Badge>
                  </div>
                  {i.description ? (
                    <p className="mt-1 text-[12.5px] text-[var(--text-secondary)]">{i.description}</p>
                  ) : null}
                  {i.requiredPlugins.length > 0 ? (
                    <p className="mt-1 text-[12px] text-[var(--text-tertiary)]">
                      {t("requiredPlugins")}: {i.requiredPlugins.join(", ")}
                    </p>
                  ) : null}
                  {(i.capabilityHints?.length ?? 0) > 0 ? (
                    <div className="mt-1.5 flex flex-wrap gap-1">
                      {i.capabilityHints!.map((hint) => (
                        <Badge key={hint} tone="neutral" size="sm">
                          {hint}
                        </Badge>
                      ))}
                    </div>
                  ) : null}
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  {hasDetailContent ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setExpandedId(showDetail ? null : i.id)}
                    >
                      {showDetail ? t("hideDetails") : t("templateDetails")}
                    </Button>
                  ) : null}
                  <Button
                    size="sm"
                    variant="primary"
                    disabled={paused || !canUse || revoked}
                    onClick={() => setUsing(i)}
                  >
                    {t("useTemplate")}
                  </Button>
                </div>
              </div>
              {revoked ? (
                <Banner tone="danger" className="mt-2">
                  {t("templateRevokedBanner")}
                  {i.revokedReason ? ` (${i.revokedReason})` : ""}
                </Banner>
              ) : null}
              {!revoked && i.hasNewerVersion ? (
                <Banner tone="info" className="mt-2">
                  {t("templateUpdateBanner")}
                </Banner>
              ) : null}
              {showDetail ? (
                <div className="mt-3 space-y-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface-hover)] p-3 text-[12px]">
                  {i.instructions ? (
                    <div>
                      <div className="font-medium text-[var(--text-primary)]">{t("roleInstructions")}</div>
                      <pre className="mt-1 max-h-36 overflow-y-auto whitespace-pre-wrap text-[var(--text-secondary)]">
                        {i.instructions}
                      </pre>
                    </div>
                  ) : null}
                  {(i.skills?.length ?? 0) > 0 ? (
                    <div>
                      <div className="font-medium text-[var(--text-primary)]">
                        {t("embeddedSkills")} ({i.skills!.length})
                      </div>
                      <ul className="mt-1 list-disc pl-4 text-[var(--text-secondary)]">
                        {i.skills!.map((sk, idx) => (
                          <li key={`${sk.name}-${idx}`}>
                            {sk.name}
                            {sk.description ? ` — ${sk.description}` : ""}
                          </li>
                        ))}
                      </ul>
                    </div>
                  ) : null}
                  {(i.workflowNodes?.length ?? 0) > 0 ? (
                    <div>
                      <div className="font-medium text-[var(--text-primary)]">
                        {t("workflowSteps")} ({i.workflowNodes!.length})
                      </div>
                      <ul className="mt-1 list-disc pl-4 text-[var(--text-secondary)]">
                        {i.workflowNodes!.map((n) => (
                          <li key={n.id}>
                            {n.title} ({n.id})
                            {n.dependsOn?.length ? ` ← ${n.dependsOn.join(", ")}` : ""}
                          </li>
                        ))}
                      </ul>
                    </div>
                  ) : null}
                  {(i.knowledgeFiles?.length ?? 0) > 0 ? (
                    <div>
                      <div className="font-medium text-[var(--text-primary)]">
                        {t("bundledKnowledgeFiles")} ({i.knowledgeFiles!.length})
                      </div>
                      <ul className="mt-1 list-disc pl-4 text-[var(--text-secondary)]">
                        {i.knowledgeFiles!.map((kf) => (
                          <li key={kf.fileId}>
                            {kf.normalizedFilename} ({kf.normalizedFormat})
                          </li>
                        ))}
                      </ul>
                    </div>
                  ) : null}
                </div>
              ) : null}
            </Card>
          );
        })}
      </div>

      <h3 className="mb-2 mt-6 px-1 text-[12px] font-medium text-[var(--text-tertiary)]">
        {t("provenanceTitle")}
      </h3>
      <ErrorBar error={provenance.error ?? reauthError} t={t} onRetry={provenance.reload} />
      {provenance.data && provenance.data.length === 0 ? <EmptyState>{t("emptyProvenance")}</EmptyState> : null}
      <div className="space-y-2">
        {(provenance.data ?? []).map((p) => (
          <Card key={p.id} padded data-testid={`provenance-${p.id}`}>
            <div className="flex items-center gap-2">
              <span className="truncate text-[13px] text-[var(--text-primary)]">
                {p.assetKey} · v{p.assetVersion}
              </span>
              <Badge tone="neutral" size="sm">
                {p.entityType === "outcome" ? t("entityOutcome") : t("entityBot")}
              </Badge>
              <Badge tone={p.policyStatus === "active" ? "success" : "warning"} size="sm">
                {p.policyStatus === "active" ? t("policyActive") : t("policyPaused")}
              </Badge>
              <span className="flex-1" />
              {p.policyStatus !== "active" && p.entityType && p.entityId ? (
                <Button
                  size="xs"
                  disabled={paused}
                  onClick={() => {
                    setReauthConfirmed(false);
                    setReauthTarget(p);
                  }}
                >
                  {t("reauthorize")}
                </Button>
              ) : null}
            </div>
          </Card>
        ))}
      </div>

      <Modal
        open={reauthTarget !== null}
        onOpenChange={(open) => !open && setReauthTarget(null)}
        title={t("reauthorize")}
        description={reauthTarget ? `${reauthTarget.assetKey} · v${reauthTarget.assetVersion}` : undefined}
        size="sm"
        footer={
          <>
            <Button variant="ghost" onClick={() => setReauthTarget(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={paused || !reauthConfirmed}
              onClick={() => {
                const target = reauthTarget;
                setReauthTarget(null);
                if (target?.entityType && target.entityId) void reauthorize(target.entityType, target.entityId);
              }}
            >
              {t("reauthorize")}
            </Button>
          </>
        }
      >
        <div className="space-y-3 px-5 pb-2">
          <p className="text-[12.5px] text-[var(--text-secondary)]">{t("reauthIntro")}</p>
          <label className="flex items-center gap-2 text-[13px] text-[var(--text-primary)]">
            <Switch checked={reauthConfirmed} onCheckedChange={setReauthConfirmed} ariaLabel={t("reauthConfirm")} size="sm" />
            {t("reauthConfirm")}
          </label>
        </div>
      </Modal>

      <UseTemplateDialog
        item={using}
        onClose={() => setUsing(null)}
        client={client}
        t={t}
        paused={paused}
        onOpenBot={onOpenBot}
        onDone={() => {
          provenance.reload();
          onChanged();
        }}
      />
    </div>
  );
}

