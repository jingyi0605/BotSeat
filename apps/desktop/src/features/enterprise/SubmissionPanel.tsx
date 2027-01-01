import { useMemo, useRef, useState } from "react";
import { Download, Upload } from "lucide-react";
import { Badge, Banner, Button, Card, Input, SegmentedControl, Select, Textarea } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import {
  EmptyState,
  ErrorBar,
  FieldLabel,
  PanelHeader,
  formatTime,
  splitList,
  useLoad,
  type EntT,
} from "./shared";
import type { ExportPreview, TemplateKindValue } from "./types";

export interface SubmissionPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots: BotSummary[];
  paused: boolean;
  onBack?: () => void;
}

type Sub = "submit" | "mine" | "knowledge";

const WORKFLOW_SAMPLE = `{
  "name": "Weekly report",
  "tasks": [
    { "planKey": "collect", "title": "Collect updates", "dependsOn": [] },
    { "planKey": "summarize", "title": "Write summary", "dependsOn": ["collect"] }
  ]
}`;

interface UploadedFile {
  fileId: string;
  name: string;
  sha256: string;
}

function SubmitWizard({ client, t, bots, paused }: Omit<SubmissionPanelProps, "locale">) {
  const permissions = useLoad(() => client.templatePermissions(), true, [client]);
  const [kind, setKind] = useState<TemplateKindValue>("bot_role");
  const [title, setTitle] = useState("");
  const [summary, setSummary] = useState("");
  // bot_role content
  const [roleName, setRoleName] = useState("");
  const [roleTitle, setRoleTitle] = useState("");
  const [roleDescription, setRoleDescription] = useState("");
  const [roleInstructions, setRoleInstructions] = useState("");
  const [rolePlugins, setRolePlugins] = useState("");
  // outcome_workflow content
  const [workflowText, setWorkflowText] = useState(WORKFLOW_SAMPLE);
  const [preview, setPreview] = useState<{ hash: string; data: ExportPreview } | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState<"preview" | "submit" | null>(null);
  const [submitted, setSubmitted] = useState<{ id: string; digest: string } | null>(null);

  const parsed = useMemo((): { ok: true; payload: unknown } | { ok: false } => {
    if (kind === "bot_role") {
      return {
        ok: true,
        payload: {
          name: roleName.trim(),
          title: roleTitle.trim(),
          description: roleDescription.trim(),
          instructions: roleInstructions,
          requiredPlugins: splitList(rolePlugins),
        },
      };
    }
    try {
      return { ok: true, payload: JSON.parse(workflowText) as unknown };
    } catch {
      return { ok: false };
    }
  }, [kind, roleName, roleTitle, roleDescription, roleInstructions, rolePlugins, workflowText]);

  // Any edit changes this hash and thereby invalidates the previous preview.
  const currentHash = JSON.stringify({ kind, title, summary, payload: parsed.ok ? parsed.payload : null });
  const previewFresh = preview?.hash === currentHash;
  const allowedToSubmit = permissions.data ? permissions.data.canSubmit : true;
  const contentReady =
    parsed.ok && (kind === "outcome_workflow" ? workflowText.trim() !== "" : roleName.trim() !== "" && roleInstructions.trim() !== "");
  const canSubmit = previewFresh && preview?.data.clean === true && allowedToSubmit && !paused;

  const fillFromBot = (botId: string) => {
    const bot = bots.find((b) => b.id === botId);
    if (!bot) return;
    // Only identity + instructions are copied: never model settings, credentials, chats or memory.
    setRoleName(bot.name);
    setRoleTitle(bot.title ?? "");
    setRoleDescription(bot.description ?? "");
    setRoleInstructions(bot.instructions ?? "");
    if (!title) setTitle(bot.name);
  };

  const runPreview = async () => {
    if (!parsed.ok) return;
    setBusy("preview");
    setError(null);
    setSubmitted(null);
    try {
      const data = await client.exportPreview(kind, parsed.payload, title.trim() || undefined, summary.trim() || undefined);
      setPreview({ hash: currentHash, data });
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  const submit = async () => {
    if (!parsed.ok || !canSubmit) return;
    setBusy("submit");
    setError(null);
    try {
      const res = await client.submitTemplate(kind, parsed.payload, title.trim() || undefined, summary.trim() || undefined);
      setSubmitted({ id: res.submissionId, digest: res.digest });
      setPreview(null);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="space-y-3" data-testid="submission-wizard">
      {permissions.data && !permissions.data.canSubmit ? (
        <Banner tone="warning">{t("submitNotPermitted")}</Banner>
      ) : null}
      <div>
        <FieldLabel>{t("templateKind")}</FieldLabel>
        <SegmentedControl
          ariaLabel={t("templateKind")}
          value={kind}
          onChange={(v) => setKind(v)}
          options={[
            { value: "bot_role", label: t("kindRole") },
            { value: "outcome_workflow", label: t("kindWorkflow") },
          ]}
        />
      </div>
      <Input label={t("templateTitle")} value={title} onChange={(e) => setTitle(e.target.value)} />
      <Input label={t("templateSummary")} value={summary} onChange={(e) => setSummary(e.target.value)} />

      {kind === "bot_role" ? (
        <>
          {bots.length > 0 ? (
            <div>
              <FieldLabel>{t("fillFromBot")}</FieldLabel>
              <Select
                value=""
                onValueChange={fillFromBot}
                placeholder={t("chooseBot")}
                aria-label={t("fillFromBot")}
                options={bots.map((b) => ({ value: b.id, label: b.name }))}
              />
              <p className="mt-1 text-[12px] text-[var(--text-tertiary)]">{t("fillFromBotHint")}</p>
            </div>
          ) : null}
          <Input label={t("botName")} value={roleName} onChange={(e) => setRoleName(e.target.value)} />
          <Input label={t("roleTitle")} value={roleTitle} onChange={(e) => setRoleTitle(e.target.value)} />
          <Input
            label={t("roleDescription")}
            value={roleDescription}
            onChange={(e) => setRoleDescription(e.target.value)}
          />
          <Textarea
            label={t("roleInstructions")}
            rows={6}
            value={roleInstructions}
            onChange={(e) => setRoleInstructions(e.target.value)}
          />
          <Input
            label={t("requiredPluginsHint")}
            value={rolePlugins}
            onChange={(e) => setRolePlugins(e.target.value)}
          />
        </>
      ) : (
        <Textarea
          label={t("workflowJson")}
          rows={10}
          value={workflowText}
          error={parsed.ok ? undefined : t("errInvalidJson")}
          onChange={(e) => setWorkflowText(e.target.value)}
          fieldClassName="font-mono"
        />
      )}

      <div className="flex gap-2">
        <Button
          loading={busy === "preview"}
          disabled={paused || !parsed.ok || !contentReady}
          onClick={() => void runPreview()}
        >
          {t("previewExport")}
        </Button>
        <Button variant="primary" loading={busy === "submit"} disabled={!canSubmit} onClick={() => void submit()}>
          {t("submitForReview")}
        </Button>
      </div>

      {preview && !previewFresh ? <Banner tone="warning">{t("previewStale")}</Banner> : null}
      {preview && previewFresh ? (
        <div data-testid="export-preview" className="space-y-2">
          {preview.data.clean ? (
            <Banner tone="success" role="status">
              {t("previewClean")} · {t("digest")}: {preview.data.digest.slice(0, 12)}
            </Banner>
          ) : (
            <Banner tone="danger" role="alert" heading={t("previewBlocked")}>
              {t("previewBlockedDesc")}
            </Banner>
          )}
          {preview.data.blockers.length > 0 ? (
            <ul className="space-y-1 text-[12.5px]">
              {preview.data.blockers.map((b, i) => (
                <li key={`${b.path}-${i}`} className="rounded-lg bg-[var(--bg-surface-hover)] px-3 py-2">
                  <Badge tone={b.rule === "unauthorized_plugin" ? "warning" : "danger"} size="sm">
                    {b.rule === "unauthorized_plugin" ? t("ruleWhitelist") : b.rule}
                  </Badge>{" "}
                  <code className="text-[12px]">{b.path}</code> — {b.message}
                </li>
              ))}
            </ul>
          ) : null}
          {preview.data.strippedFields.length > 0 ? (
            <div className="text-[12.5px] text-[var(--text-secondary)]">
              {t("strippedFields")}: {preview.data.strippedFields.join(", ")}
            </div>
          ) : null}
        </div>
      ) : null}

      {submitted ? (
        <Banner tone="success" role="status">
          {t("submitted")}: {submitted.id || "—"} · {t("digest")}: {submitted.digest.slice(0, 12)}
        </Banner>
      ) : null}
      <ErrorBar error={error} t={t} />
    </div>
  );
}

function MySubmissions({ client, t, locale }: Pick<SubmissionPanelProps, "client" | "t" | "locale">) {
  const list = useLoad(() => client.mySubmissions(), true, [client]);
  return (
    <div data-testid="my-submissions">
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />
      {list.data && list.data.length === 0 ? <EmptyState>{t("emptySubmissions")}</EmptyState> : null}
      <div className="space-y-2">
        {(list.data ?? []).map((s) => (
          <Card key={s.id} padded>
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-[14px] font-medium text-[var(--text-primary)]">{s.title}</span>
              <Badge tone="neutral" size="sm">
                {s.status}
              </Badge>
              {s.kind ? (
                <Badge tone="info" size="sm">
                  {s.kind === "outcome_workflow" ? t("kindWorkflow") : t("kindRole")}
                </Badge>
              ) : null}
              <span className="text-[12px] text-[var(--text-tertiary)]">{formatTime(s.createdAt, locale)}</span>
            </div>
            {s.note ? <p className="mt-1 text-[12.5px] text-[var(--text-secondary)]">{s.note}</p> : null}
          </Card>
        ))}
      </div>
    </div>
  );
}

function KnowledgeFiles({ client, t, paused }: Pick<SubmissionPanelProps, "client" | "t" | "paused">) {
  const input = useRef<HTMLInputElement>(null);
  const [files, setFiles] = useState<UploadedFile[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const [lookupId, setLookupId] = useState("");

  const upload = async (file: File) => {
    setBusy(true);
    setError(null);
    try {
      const res = await client.uploadKnowledgeFile(file);
      setFiles((rows) => [res, ...rows]);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };

  const download = async (fileId: string) => {
    setError(null);
    try {
      const res = await client.downloadKnowledgeFile(fileId);
      const url = URL.createObjectURL(new Blob([res.bytes], { type: res.contentType }));
      const a = document.createElement("a");
      a.href = url;
      a.download = res.fileName;
      a.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (err) {
      setError(err);
    }
  };

  return (
    <div data-testid="knowledge-files" className="space-y-3">
      <p className="text-[12.5px] text-[var(--text-secondary)]">{t("knowledgeIntro")}</p>
      <input
        ref={input}
        type="file"
        className="sr-only"
        data-testid="knowledge-file-input"
        aria-label={t("uploadKnowledge")}
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (f) void upload(f);
          e.target.value = "";
        }}
      />
      <Button
        loading={busy}
        disabled={paused}
        leftIcon={<Upload className="size-3.5" />}
        onClick={() => input.current?.click()}
      >
        {t("uploadKnowledge")}
      </Button>
      <ErrorBar error={error} t={t} />
      {files.map((f) => (
        <Card key={f.fileId} padded data-testid={`kf-${f.fileId}`}>
          <div className="flex items-center gap-2">
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] text-[var(--text-primary)]">{f.name}</div>
              <div className="truncate text-[12px] text-[var(--text-tertiary)]">
                {t("knowledgeFileId")}: {f.fileId || "—"} · SHA-256 {f.sha256.slice(0, 12)}
              </div>
            </div>
            <Button
              size="xs"
              leftIcon={<Download className="size-3.5" />}
              disabled={!f.fileId}
              onClick={() => void download(f.fileId)}
            >
              {t("download")}
            </Button>
          </div>
        </Card>
      ))}
      <div className="flex items-end gap-2">
        <Input
          className="flex-1"
          label={t("downloadById")}
          value={lookupId}
          onChange={(e) => setLookupId(e.target.value)}
        />
        <Button disabled={!lookupId.trim()} onClick={() => void download(lookupId.trim())}>
          {t("download")}
        </Button>
      </div>
    </div>
  );
}

export function SubmissionPanel(props: SubmissionPanelProps) {
  const { t, onBack } = props;
  const [sub, setSub] = useState<Sub>("submit");
  return (
    <div data-testid="enterprise-submissions">
      <PanelHeader title={t("navSubmit")} intro={t("submitIntro")} onBack={onBack} t={t} />
      <SegmentedControl
        ariaLabel={t("navSubmit")}
        value={sub}
        onChange={setSub}
        className="mb-4"
        options={[
          { value: "submit", label: t("subSubmit") },
          { value: "mine", label: t("subMine") },
          { value: "knowledge", label: t("subKnowledge") },
        ]}
      />
      {sub === "submit" ? <SubmitWizard {...props} /> : null}
      {sub === "mine" ? <MySubmissions client={props.client} t={t} locale={props.locale} /> : null}
      {sub === "knowledge" ? <KnowledgeFiles client={props.client} t={t} paused={props.paused} /> : null}
    </div>
  );
}
