import { useEffect, useState } from "react";
import { Play, Trash2 } from "lucide-react";
import { Button, Input, Modal, SegmentedControl, Spinner, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { CreateOrUpdateRoutineInput, RoutineExecutionView } from "../../lib/types";

type ScheduleKind = "cron" | "interval" | "event";

export interface InspectorRoutineEditorProps {
  api: WorkspaceApi | null;
  ownerKind: "bot" | "group";
  ownerId: string;
  routineId: string | null;
  locale: Locale;
  onMutated?: () => void;
  onSaved?: () => void;
  onDeleted: () => void;
}

export function InspectorRoutineEditor({
  api,
  ownerKind,
  ownerId,
  routineId,
  locale,
  onMutated,
  onSaved,
  onDeleted,
}: InspectorRoutineEditorProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [loading, setLoading] = useState(Boolean(routineId));
  const [name, setName] = useState("");
  const [prompt, setPrompt] = useState("");
  const [scheduleKind, setScheduleKind] = useState<ScheduleKind>("cron");
  const [cronText, setCronText] = useState("0 9 * * 1-5");
  const [intervalMinutes, setIntervalMinutes] = useState("60");
  const [enabled, setEnabled] = useState(true);
  const [executions, setExecutions] = useState<RoutineExecutionView[]>([]);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testSent, setTestSent] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setError(null);
    setTestSent(false);
    if (!routineId) {
      setLoading(false);
      setName("");
      setPrompt("");
      setScheduleKind("cron");
      setCronText("0 9 * * 1-5");
      setIntervalMinutes("60");
      setEnabled(true);
      setExecutions([]);
      return;
    }
    if (!api?.getRoutineDetail) {
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    void Promise.all([
      api.getRoutineDetail(routineId),
      api.listRoutineExecutions?.(routineId).catch(() => []) ?? Promise.resolve([]),
    ])
      .then(([detail, runs]) => {
        if (!active) return;
        setName(detail.name);
        setPrompt(detail.prompt ?? "");
        setScheduleKind(detail.scheduleKind);
        setCronText(detail.cronExpressions.join("\n") || "0 9 * * 1-5");
        setIntervalMinutes(
          detail.intervalSeconds ? String(Math.max(1, Math.round(detail.intervalSeconds / 60))) : "60",
        );
        setEnabled(detail.enabled);
        setExecutions(runs);
      })
      .catch(() => {
        if (active) setError(t("routineEditorLoadFailed"));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, routineId]);

  const handleSave = async () => {
    if (!api || !name.trim()) return;
    setSaving(true);
    setError(null);
    const cronExpressions =
      scheduleKind === "cron"
        ? cronText
            .split(/\r?\n/)
            .map((line) => line.trim())
            .filter(Boolean)
        : [];
    const intervalSeconds =
      scheduleKind === "interval"
        ? Math.max(60, Math.round((Number(intervalMinutes) || 60) * 60))
        : null;
    const payload: CreateOrUpdateRoutineInput = {
      name: name.trim(),
      prompt: prompt.trim(),
      scheduleKind,
      cronExpressions,
      intervalSeconds,
      enabled,
    };

    try {
      if (routineId) {
        await api.updateRoutine?.(routineId, payload);
      } else if (ownerKind === "bot") {
        await api.createBotRoutine?.(ownerId, payload);
      } else {
        await api.createGroupRoutine?.(ownerId, payload);
      }
      onSaved?.();
    } catch {
      setError(t("routineEditorSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const handleToggleEnabled = async (next: boolean) => {
    setEnabled(next);
    if (!routineId || !api) return;
    try {
      await api.toggleRoutine(routineId, next);
      onMutated?.();
    } catch {
      setEnabled(!next);
      setError(t("routineEditorSaveFailed"));
    }
  };

  const handleTest = async () => {
    if (!routineId || !api) return;
    setTesting(true);
    setTestSent(false);
    setError(null);
    try {
      await api.testRunRoutine(routineId);
      setTestSent(true);
      onMutated?.();
      if (api.listRoutineExecutions) {
        const list = await api.listRoutineExecutions(routineId).catch(() => null);
        if (list) setExecutions(list);
      }
    } catch {
      setError(t("routineEditorSaveFailed"));
    } finally {
      setTesting(false);
    }
  };

  const handleDelete = async () => {
    if (!routineId || !api?.deleteRoutine) return;
    setDeleting(true);
    setError(null);
    try {
      await api.deleteRoutine(routineId);
      setConfirmDelete(false);
      onDeleted();
    } catch {
      setError(t("routineEditorSaveFailed"));
    } finally {
      setDeleting(false);
    }
  };

  if (loading) {
    return (
      <div className="flex flex-1 items-center justify-center py-12">
        <Spinner size={18} />
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-4 px-4 pt-3 pb-6" data-testid="inspector-routine-editor">
      <div className="flex flex-col gap-1">
        <label htmlFor="routine-name-input" className="text-caption text-[var(--text-secondary)]">
          {t("routineEditorName")}
        </label>
        <Input
          id="routine-name-input"
          value={name}
          placeholder={t("routineEditorNamePlaceholder")}
          onChange={(e) => setName(e.target.value)}
        />
      </div>

      <div className="flex flex-col gap-1">
        <label htmlFor="routine-prompt-input" className="text-caption text-[var(--text-secondary)]">
          {t("routineEditorPrompt")}
        </label>
        <textarea
          id="routine-prompt-input"
          className="bs-inspector-textarea min-h-28 resize-y"
          placeholder={t("routineEditorPromptPlaceholder")}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
        />
      </div>

      <div className="flex flex-col gap-1.5">
        <span className="text-caption text-[var(--text-secondary)]">
          {t("routineEditorTrigger")}
        </span>
        <SegmentedControl<ScheduleKind>
          ariaLabel={t("routineEditorTrigger")}
          size="sm"
          fullWidth
          value={scheduleKind}
          onChange={setScheduleKind}
          options={[
            { value: "cron", label: t("routineEditorKindCron") },
            { value: "interval", label: t("routineEditorKindInterval") },
            { value: "event", label: t("routineEditorKindEvent") },
          ]}
        />
      </div>

      {scheduleKind === "cron" && (
        <div className="flex flex-col gap-1">
          <label htmlFor="routine-cron-input" className="text-caption text-[var(--text-secondary)]">
            {t("routineEditorCronLabel")}
          </label>
          <textarea
            id="routine-cron-input"
            className="bs-inspector-textarea min-h-16 font-mono text-[12.5px]"
            value={cronText}
            onChange={(e) => setCronText(e.target.value)}
          />
          <p className="text-caption text-[var(--text-tertiary)]">{t("routineEditorCronHint")}</p>
        </div>
      )}

      {scheduleKind === "interval" && (
        <div className="flex flex-col gap-1">
          <label
            htmlFor="routine-interval-input"
            className="text-caption text-[var(--text-secondary)]"
          >
            {t("routineEditorIntervalLabel")}
          </label>
          <Input
            id="routine-interval-input"
            type="number"
            min={1}
            value={intervalMinutes}
            onChange={(e) => setIntervalMinutes(e.target.value)}
          />
        </div>
      )}

      <div className="flex items-center justify-between py-1">
        <label htmlFor="routine-enabled-switch" className="text-body-sm text-[var(--text-primary)]">
          {t("routineEditorEnabled")}
        </label>
        <Switch
          id="routine-enabled-switch"
          ariaLabel={t("routineEditorEnabled")}
          checked={enabled}
          onCheckedChange={(checked) => void handleToggleEnabled(checked)}
        />
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="primary"
          size="sm"
          loading={saving}
          disabled={!name.trim()}
          onClick={() => void handleSave()}
        >
          {routineId ? t("routineEditorSave") : t("routineEditorCreate")}
        </Button>

        {routineId && (
          <Button
            variant="secondary"
            size="sm"
            loading={testing}
            onClick={() => void handleTest()}
          >
            <Play size={13} />
            {testing ? t("routineEditorTesting") : t("routineEditorTestNow")}
          </Button>
        )}
      </div>

      {testSent && (
        <p className="text-caption text-[var(--text-secondary)]">{t("routineEditorTestSent")}</p>
      )}

      {error && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {error}
        </p>
      )}

      {routineId && (
        <div className="bs-inspector-settings-group">
          <h3 className="bs-inspector-settings-heading">{t("routineEditorExecutions")}</h3>
          {executions.length === 0 ? (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("routineEditorNoExecutions")}
            </p>
          ) : (
            <ul className="flex flex-col gap-1.5">
              {executions.slice(0, 8).map((exec) => (
                <li
                  key={exec.id}
                  className="rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] px-2.5 py-2 text-caption"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium text-[var(--text-primary)]">{exec.status}</span>
                    <span className="text-[var(--text-tertiary)]">
                      {new Date(exec.startedAt).toLocaleString(locale)}
                    </span>
                  </div>
                  {exec.error && (
                    <p className="mt-1 text-[var(--status-danger-text)]">{exec.error}</p>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {routineId && api?.deleteRoutine && (
        <div className="bs-inspector-settings-group">
          <button
            type="button"
            onClick={() => setConfirmDelete(true)}
            className="bs-inspector-action-row text-[var(--status-danger-text)]"
          >
            <Trash2 size={15} strokeWidth={1.75} />
            <span>{t("routineEditorDelete")}</span>
          </button>
        </div>
      )}

      <Modal
        open={confirmDelete}
        onOpenChange={(open) => {
          if (!deleting) setConfirmDelete(open);
        }}
        title={t("routineEditorDeleteTitle")}
        description={t("routineEditorDeleteDesc")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={deleting}
              onClick={() => setConfirmDelete(false)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={deleting}
              onClick={() => void handleDelete()}
            >
              {t("routineEditorDelete")}
            </Button>
          </div>
        }
      />
    </div>
  );
}
