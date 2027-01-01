import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Download, Plus, Trash2, Upload } from "lucide-react";
import { Badge, Banner, Button, Card, Input, Modal, SearchInput, SegmentedControl, Select, Textarea } from "../../components/ui";
import type { BotSummary, PluginSkillSummary } from "../../lib/types";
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
  onSubmitted?: (result: { id: string; digest: string }) => void;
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

interface EmbeddedSkillDraft {
  sourceSkillId?: string;
  sourceScopeLabel?: string;
  slug?: string;
  name: string;
  description: string;
  body: string;
}

interface ExistingSkillPickerModalProps {
  open: boolean;
  onClose: () => void;
  skills: PluginSkillSummary[];
  initialSelectedIds: string[];
  scopeLabelOf: (skill: PluginSkillSummary) => string;
  onConfirm: (selected: PluginSkillSummary[]) => void;
  t: EntT;
}

function ExistingSkillPickerModal({
  open,
  onClose,
  skills,
  initialSelectedIds,
  scopeLabelOf,
  onConfirm,
  t,
}: ExistingSkillPickerModalProps) {
  const [query, setQuery] = useState("");
  const [draftIds, setDraftIds] = useState<string[]>(initialSelectedIds);
  const [previewId, setPreviewId] = useState<string | null>(initialSelectedIds[0] ?? skills[0]?.id ?? null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setDraftIds(initialSelectedIds);
    setPreviewId(initialSelectedIds[0] ?? skills[0]?.id ?? null);
  }, [open, initialSelectedIds, skills]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.slug.toLowerCase().includes(q) ||
        (s.description ?? "").toLowerCase().includes(q),
    );
  }, [skills, query]);

  const activeSkill = useMemo(
    () => filtered.find((s) => s.id === previewId) ?? skills.find((s) => s.id === previewId) ?? filtered[0] ?? null,
    [filtered, skills, previewId],
  );

  const toggleId = (id: string) => {
    setDraftIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
    setPreviewId(id);
  };

  const handleConfirm = () => {
    const idSet = new Set(draftIds);
    const chosen = skills.filter((s) => idSet.has(s.id));
    onConfirm(chosen);
    onClose();
  };

  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
      title={t("pickExistingSkillsTitle")}
      description={t("pickExistingSkillsDesc")}
      maxWidthClass="max-w-[780px]"
      fullScreenOnMobile
      footer={
        <div className="flex w-full items-center justify-between gap-3">
          <span className="text-[12.5px] text-[var(--text-secondary)]">
            {t("selectedExistingSkillsCount", { count: draftIds.length })}
          </span>
          <div className="flex items-center gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t("cancel")}
            </Button>
            <Button variant="primary" onClick={handleConfirm}>
              {t("confirmAddSkills")}
            </Button>
          </div>
        </div>
      }
    >
      {skills.length === 0 ? (
        <EmptyState>{t("emptyExistingSkills")}</EmptyState>
      ) : (
        <div
          data-testid="existing-skills-modal"
          className="grid grid-cols-1 gap-3 md:grid-cols-[260px_1fr]"
        >
          <div className="flex flex-col gap-2">
            <SearchInput
              aria-label={t("searchExistingSkills")}
              placeholder={t("searchExistingSkills")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <div className="max-h-[340px] space-y-1 overflow-y-auto pr-0.5">
              {filtered.map((sk) => {
                const checked = draftIds.includes(sk.id);
                const isPreview = activeSkill?.id === sk.id;
                return (
                  <div
                    key={sk.id}
                    data-testid={`existing-skill-option-${sk.id}`}
                    className={`flex cursor-pointer items-start gap-2 rounded-lg border px-2.5 py-2 transition-colors ${
                      isPreview
                        ? "border-[var(--accent-primary)] bg-[var(--bg-surface-hover)]"
                        : "border-transparent hover:bg-[var(--bg-surface-hover)]/60"
                    }`}
                    onClick={() => setPreviewId(sk.id)}
                  >
                    <input
                      type="checkbox"
                      className="mt-0.5 size-4 shrink-0 cursor-pointer accent-[var(--accent-primary)]"
                      aria-label={sk.name}
                      checked={checked}
                      onChange={() => toggleId(sk.id)}
                      onClick={(e) => e.stopPropagation()}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-[13px] font-medium text-[var(--text-primary)]">
                          {sk.name}
                        </span>
                        <Badge tone="neutral" size="sm">
                          {scopeLabelOf(sk)}
                        </Badge>
                      </div>
                      {sk.description ? (
                        <p className="mt-0.5 line-clamp-2 text-[11.5px] text-[var(--text-secondary)]">
                          {sk.description}
                        </p>
                      ) : null}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          <div
            data-testid="existing-skill-preview"
            className="flex min-h-[260px] flex-col rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface-hover)]/30 p-3"
          >
            {activeSkill ? (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] pb-2">
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-[14px] font-semibold text-[var(--text-primary)]">
                        {activeSkill.name}
                      </span>
                      <Badge tone="info" size="sm">
                        {scopeLabelOf(activeSkill)}
                      </Badge>
                    </div>
                    {activeSkill.description ? (
                      <p className="mt-1 text-[12px] text-[var(--text-secondary)]">
                        {activeSkill.description}
                      </p>
                    ) : null}
                  </div>
                </div>
                <div className="mt-2 max-h-[280px] flex-1 overflow-y-auto">
                  {activeSkill.body?.trim() ? (
                    <pre className="whitespace-pre-wrap break-words font-mono text-[12px] leading-relaxed text-[var(--text-primary)]">
                      {activeSkill.body}
                    </pre>
                  ) : (
                    <p className="text-[12px] text-[var(--text-tertiary)]">
                      {t("skillPreviewEmptyBody")}
                    </p>
                  )}
                </div>
              </>
            ) : (
              <div className="flex flex-1 items-center justify-center text-[12.5px] text-[var(--text-tertiary)]">
                {t("skillPreviewEmpty")}
              </div>
            )}
          </div>
        </div>
      )}
    </Modal>
  );
}

function SubmitWizard({ client, t, bots, paused, onBack, onSubmitted }: Omit<SubmissionPanelProps, "locale">) {
  const permissions = useLoad(() => client.templatePermissions(), true, [client]);
  const admittedAssets = useLoad(
    () => client.templateAssets().catch(() => []),
    true,
    [client],
  );
  const savedSkills = useLoad(
    () => client.listSavedSkills().catch(() => []),
    true,
    [client],
  );
  const [kind, setKind] = useState<TemplateKindValue>("bot_role");
  const [title, setTitle] = useState("");
  const [summary, setSummary] = useState("");
  // bot_role content
  const [roleName, setRoleName] = useState("");
  const [roleTitle, setRoleTitle] = useState("");
  const [roleDescription, setRoleDescription] = useState("");
  const [roleInstructions, setRoleInstructions] = useState("");
  const [rolePlugins, setRolePlugins] = useState("");
  const [embeddedSkills, setEmbeddedSkills] = useState<EmbeddedSkillDraft[]>([]);
  const [skillPickerOpen, setSkillPickerOpen] = useState(false);
  const [selectedSkillRefs, setSelectedSkillRefs] = useState<string[]>([]);
  const [attachedKnowledge, setAttachedKnowledge] = useState<UploadedFile[]>([]);
  const knowledgeAttachInput = useRef<HTMLInputElement>(null);
  // outcome_workflow content
  const [workflowSourceOutcomeId, setWorkflowSourceOutcomeId] = useState("");
  const [workflowText, setWorkflowText] = useState(WORKFLOW_SAMPLE);
  const [preview, setPreview] = useState<{ hash: string; data: ExportPreview } | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState<"preview" | "submit" | "upload" | "load" | null>(null);
  const [submitted, setSubmitted] = useState<{ id: string; digest: string } | null>(null);

  const validEmbeddedSkills = useMemo(
    () =>
      embeddedSkills
        .filter((s) => s.name.trim() && s.body.trim())
        .map((s) => ({
          ...(s.slug?.trim() ? { slug: s.slug.trim() } : {}),
          name: s.name.trim(),
          description: s.description.trim(),
          body: s.body.trim(),
        })),
    [embeddedSkills],
  );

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
          ...(validEmbeddedSkills.length > 0 ? { skills: validEmbeddedSkills } : {}),
          ...(selectedSkillRefs.length > 0 ? { skillRefs: selectedSkillRefs } : {}),
        },
      };
    }
    try {
      const wfObj = JSON.parse(workflowText) as unknown;
      if (
        (validEmbeddedSkills.length > 0 || selectedSkillRefs.length > 0) &&
        wfObj &&
        typeof wfObj === "object" &&
        !Array.isArray(wfObj)
      ) {
        return {
          ok: true,
          payload: {
            ...(wfObj as Record<string, unknown>),
            ...(validEmbeddedSkills.length > 0 ? { skills: validEmbeddedSkills } : {}),
            ...(selectedSkillRefs.length > 0 ? { skillRefs: selectedSkillRefs } : {}),
          },
        };
      }
      return { ok: true, payload: wfObj };
    } catch {
      return { ok: false };
    }
  }, [
    kind,
    roleName,
    roleTitle,
    roleDescription,
    roleInstructions,
    rolePlugins,
    validEmbeddedSkills,
    selectedSkillRefs,
    workflowText,
  ]);

  const knowledgeFileIds = useMemo(
    () => attachedKnowledge.map((f) => f.fileId).filter(Boolean),
    [attachedKnowledge],
  );

  // Any edit changes this hash and thereby invalidates the previous preview.
  const currentHash = JSON.stringify({
    kind,
    title,
    summary,
    payload: parsed.ok ? parsed.payload : null,
    knowledgeFileIds,
  });
  const previewFresh = preview?.hash === currentHash;
  const allowedToSubmit = permissions.data ? permissions.data.canSubmit : true;
  const contentReady =
    parsed.ok && (kind === "outcome_workflow" ? workflowText.trim() !== "" : roleName.trim() !== "" && roleInstructions.trim() !== "");
  const canSubmit = previewFresh && preview?.data.clean === true && allowedToSubmit && !paused;

  const fillFromBot = (botId: string) => {
    const bot = bots.find((b) => b.id === botId);
    if (!bot) return;
    // Only identity + instructions + bot skills are copied: never model settings, credentials, chats or memory.
    setRoleName(bot.name);
    setRoleTitle(bot.title ?? "");
    setRoleDescription(bot.description ?? "");
    setRoleInstructions(bot.instructions ?? "");
    if (!title) setTitle(bot.name);
    const botSkills = (savedSkills.data ?? []).filter((s) => s.botId === botId && s.name.trim());
    if (botSkills.length > 0) {
      setEmbeddedSkills((rows) => {
        const existingIds = new Set(rows.map((r) => r.sourceSkillId).filter(Boolean));
        const existingSlugs = new Set(rows.map((r) => r.slug?.toLowerCase()).filter(Boolean));
        const additions: EmbeddedSkillDraft[] = [];
        for (const s of botSkills) {
          if (existingIds.has(s.id) || (s.slug && existingSlugs.has(s.slug.toLowerCase()))) continue;
          additions.push({
            sourceSkillId: s.id,
            sourceScopeLabel: existingSkillScopeLabel(s),
            slug: s.slug || undefined,
            name: s.name,
            description: s.description ?? "",
            body: s.body ?? "",
          });
        }
        return additions.length > 0 ? [...rows, ...additions] : rows;
      });
    }
  };

  const loadFromAcceptedOutcome = async () => {
    const sid = workflowSourceOutcomeId.trim();
    if (!sid) return;
    setBusy("load");
    setError(null);
    try {
      const data = await client.exportPreview("outcome_workflow", null, undefined, undefined, {
        sourceType: "outcome",
        sourceId: sid,
      });
      if (data.title) setTitle(data.title);
      if (data.summary) setSummary(data.summary);
      if (data.sanitizedPayload) {
        setWorkflowText(JSON.stringify(data.sanitizedPayload, null, 2));
      }
      setPreview(null);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  const attachKnowledge = async (file: File) => {
    setBusy("upload");
    setError(null);
    try {
      const res = await client.uploadKnowledgeFile(file);
      setAttachedKnowledge((rows) => [...rows, res]);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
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
      const res = await client.submitTemplate(
        kind,
        parsed.payload,
        title.trim() || undefined,
        summary.trim() || undefined,
        knowledgeFileIds.length > 0 ? { knowledgeFileIds } : undefined,
      );
      const submittedResult = { id: res.submissionId, digest: res.digest };
      setSubmitted(submittedResult);
      setPreview(null);
      if (onSubmitted) {
        onSubmitted(submittedResult);
      } else {
        onBack?.();
      }
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };

  const admittedPlugins = useMemo(
    () => (admittedAssets.data ?? []).filter((a) => a.kind === "mcp" || a.kind === "plugin"),
    [admittedAssets.data],
  );
  const admittedSkills = useMemo(
    () => (admittedAssets.data ?? []).filter((a) => a.kind === "skill"),
    [admittedAssets.data],
  );
  const botNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of bots) map.set(b.id, b.name);
    return map;
  }, [bots]);
  const availableSavedSkills = useMemo(() => savedSkills.data ?? [], [savedSkills.data]);

  const existingSkillScopeLabel = (skill: PluginSkillSummary) => {
    if (skill.sourcePluginId) return t("existingSkillFromPlugin");
    if (skill.botId) {
      const bName = botNameById.get(skill.botId);
      return bName ? `${t("existingSkillFromBot")}: ${bName}` : t("existingSkillFromBot");
    }
    return t("existingSkillFromWorkspace");
  };

  const selectedExistingSkillIds = useMemo(
    () => embeddedSkills.map((r) => r.sourceSkillId).filter((id): id is string => Boolean(id)),
    [embeddedSkills],
  );

  const applySelectedExistingSkills = (chosen: PluginSkillSummary[]) => {
    setEmbeddedSkills((rows) => {
      const customRows = rows.filter((r) => !r.sourceSkillId);
      const existingRows: EmbeddedSkillDraft[] = chosen.map((s) => ({
        sourceSkillId: s.id,
        sourceScopeLabel: existingSkillScopeLabel(s),
        slug: s.slug || undefined,
        name: s.name,
        description: s.description ?? "",
        body: s.body ?? "",
      }));
      return [...existingRows, ...customRows];
    });
  };

  const toggleSkillRef = (refKey: string) => {
    setSelectedSkillRefs((rows) =>
      rows.includes(refKey) ? rows.filter((k) => k !== refKey) : [...rows, refKey],
    );
  };

  const togglePluginKey = (key: string) => {
    const current = splitList(rolePlugins);
    const next = current.includes(key) ? current.filter((k) => k !== key) : [...current, key];
    setRolePlugins(next.join(", "));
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
          {admittedPlugins.length > 0 ? (
            <div>
              <FieldLabel>{t("admittedAssetsHint")}</FieldLabel>
              <div className="flex flex-wrap gap-1.5">
                {admittedPlugins.map((a) => {
                  const picked = splitList(rolePlugins).includes(a.assetKey);
                  return (
                    <Button
                      key={a.assetId}
                      size="xs"
                      variant={picked ? "primary" : "ghost"}
                      onClick={() => togglePluginKey(a.assetKey)}
                    >
                      [{a.kind.toUpperCase()}] {a.name}
                    </Button>
                  );
                })}
              </div>
            </div>
          ) : null}
        </>
      ) : (
        <>
          <div className="flex items-end gap-2">
            <Input
              className="flex-1"
              label={t("importFromOutcome")}
              placeholder={t("outcomeSourceIdPlaceholder")}
              value={workflowSourceOutcomeId}
              onChange={(e) => setWorkflowSourceOutcomeId(e.target.value)}
            />
            <Button
              size="sm"
              loading={busy === "load"}
              disabled={paused || !workflowSourceOutcomeId.trim()}
              onClick={() => void loadFromAcceptedOutcome()}
            >
              {t("loadSanitizedDraft")}
            </Button>
          </div>
          <Textarea
            label={t("workflowJson")}
            rows={10}
            value={workflowText}
            error={parsed.ok ? undefined : t("errInvalidJson")}
            onChange={(e) => setWorkflowText(e.target.value)}
            fieldClassName="font-mono"
          />
        </>
      )}

      {/* Optional embedded skills & existing skill modal */}
      <div className="space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <FieldLabel>{t("embeddedSkills")}</FieldLabel>
            {embeddedSkills.length > 0 ? (
              <Badge tone="info" size="sm">
                {t("selectedExistingSkillsCount", { count: embeddedSkills.length })}
              </Badge>
            ) : null}
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="xs"
              variant="ghost"
              leftIcon={<Plus className="size-3.5" />}
              onClick={() => setSkillPickerOpen(true)}
            >
              {t("addExistingSkills")}
            </Button>
            <Button
              size="xs"
              variant="ghost"
              leftIcon={<Plus className="size-3.5" />}
              onClick={() =>
                setEmbeddedSkills((rows) => [...rows, { name: "", description: "", body: "" }])
              }
            >
              {t("addCustomSkill")}
            </Button>
          </div>
        </div>

        {admittedSkills.length > 0 ? (
          <div data-testid="enterprise-skill-refs-picker" className="space-y-1.5">
            <FieldLabel>{t("enterpriseSkillRefsHint")}</FieldLabel>
            <div className="flex flex-wrap gap-1.5">
              {admittedSkills.map((sk) => {
                const refKey = sk.assetKey || sk.assetId;
                const picked = selectedSkillRefs.includes(refKey);
                return (
                  <Button
                    key={sk.assetId}
                    size="xs"
                    variant={picked ? "primary" : "ghost"}
                    leftIcon={picked ? <Check className="size-3.5" /> : <Plus className="size-3.5" />}
                    onClick={() => toggleSkillRef(refKey)}
                    title={sk.description || refKey}
                  >
                    {sk.name}
                  </Button>
                );
              })}
            </div>
          </div>
        ) : null}

        {embeddedSkills.map((sk, idx) =>
          sk.sourceSkillId ? (
            <div
              key={sk.sourceSkillId}
              data-testid={`added-existing-skill-${sk.sourceSkillId}`}
              className="flex items-center justify-between gap-2 rounded-lg bg-[var(--bg-surface-hover)] px-3 py-2 text-[12.5px]"
            >
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="truncate font-medium text-[var(--text-primary)]">{sk.name}</span>
                  {sk.sourceScopeLabel ? (
                    <Badge tone="neutral" size="sm">
                      {sk.sourceScopeLabel}
                    </Badge>
                  ) : null}
                </div>
                {sk.description ? (
                  <p className="mt-0.5 truncate text-[12px] text-[var(--text-secondary)]">
                    {sk.description}
                  </p>
                ) : null}
              </div>
              <Button
                size="xs"
                variant="ghost"
                aria-label={`${t("remove")} ${sk.name}`}
                onClick={() => setEmbeddedSkills((rows) => rows.filter((_, i) => i !== idx))}
              >
                <Trash2 className="size-3.5" />
              </Button>
            </div>
          ) : (
            <Card key={`custom-${idx}`} padded>
              <div className="space-y-2">
                <div className="grid grid-cols-[1fr_1fr_auto] gap-2">
                  <Input
                    aria-label={t("skillName")}
                    placeholder={t("skillName")}
                    value={sk.name}
                    onChange={(e) =>
                      setEmbeddedSkills((rows) =>
                        rows.map((r, i) => (i === idx ? { ...r, name: e.target.value } : r)),
                      )
                    }
                  />
                  <Input
                    aria-label={t("skillDesc")}
                    placeholder={t("skillDesc")}
                    value={sk.description}
                    onChange={(e) =>
                      setEmbeddedSkills((rows) =>
                        rows.map((r, i) => (i === idx ? { ...r, description: e.target.value } : r)),
                      )
                    }
                  />
                  <Button
                    size="xs"
                    variant="ghost"
                    aria-label={t("remove")}
                    onClick={() => setEmbeddedSkills((rows) => rows.filter((_, i) => i !== idx))}
                  >
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
                <Textarea
                  aria-label={t("skillBody")}
                  placeholder={t("skillBody")}
                  rows={3}
                  value={sk.body}
                  onChange={(e) =>
                    setEmbeddedSkills((rows) =>
                      rows.map((r, i) => (i === idx ? { ...r, body: e.target.value } : r)),
                    )
                  }
                />
              </div>
            </Card>
          ),
        )}
      </div>

      <ExistingSkillPickerModal
        open={skillPickerOpen}
        onClose={() => setSkillPickerOpen(false)}
        skills={availableSavedSkills}
        initialSelectedIds={selectedExistingSkillIds}
        scopeLabelOf={existingSkillScopeLabel}
        onConfirm={applySelectedExistingSkills}
        t={t}
      />

      {/* Optional knowledge file attachments */}
      <div className="space-y-2">
        <div className="flex items-center justify-between">
          <FieldLabel>{t("bundledKnowledgeFiles")}</FieldLabel>
          <input
            ref={knowledgeAttachInput}
            type="file"
            className="sr-only"
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) void attachKnowledge(f);
              e.target.value = "";
            }}
          />
          <Button
            size="xs"
            variant="ghost"
            loading={busy === "upload"}
            disabled={paused}
            leftIcon={<Upload className="size-3.5" />}
            onClick={() => knowledgeAttachInput.current?.click()}
          >
            {t("attachKnowledgeFile")}
          </Button>
        </div>
        {attachedKnowledge.map((kf) => (
          <div
            key={kf.fileId}
            className="flex items-center justify-between rounded-lg bg-[var(--bg-surface-hover)] px-3 py-1.5 text-[12px]"
          >
            <span className="truncate text-[var(--text-primary)]">
              {kf.name} · {kf.fileId}
            </span>
            <Button
              size="xs"
              variant="ghost"
              aria-label={t("remove")}
              onClick={() =>
                setAttachedKnowledge((rows) => rows.filter((r) => r.fileId !== kf.fileId))
              }
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        ))}
      </div>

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
