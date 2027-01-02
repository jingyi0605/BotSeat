import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  Play,
  RefreshCw,
  Trash2,
  Webhook,
} from "lucide-react";
import {
  Badge,
  Button,
  Input,
  Modal,
  SegmentedControl,
  Select,
  Spinner,
  Switch,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  CreateOrUpdateRoutineInput,
  PluginConnection,
  RoutineExecutionView,
  RoutineWebhookDetail,
} from "../../lib/types";
import {
  buildEventTriggerConfig,
  buildHybridScheduleTriggerConfig,
  defaultEventTriggerDraft,
  GITHUB_EVENT_OPTIONS,
  LINEAR_EVENT_CASES,
  PAGERDUTY_EVENT_CASES,
  parseEventTriggerDraft,
  ROUTINE_EVENT_SOURCE_TYPES,
  routineTriggerHasWebhook,
  SENTRY_EVENT_CASES,
  SLACK_MATCH_KINDS,
  type EventTriggerDraft,
  type RoutineEventSourceType,
} from "./routine-triggers";

export type RoutineScheduleKind = "cron" | "interval" | "event";

export interface RoutineEditorDetail {
  name: string;
  prompt?: string | null;
  scheduleKind: RoutineScheduleKind;
  cronExpressions: string[];
  intervalSeconds: number | null;
  timezone?: string | null;
  triggerConfig?: Record<string, unknown> | null;
  enabled: boolean;
  executions?: RoutineExecutionView[];
}

export interface RoutineEditorSaveInput extends CreateOrUpdateRoutineInput {
  timezone?: string | null;
}

export interface RoutineEditorAdapter {
  loadDetail: (routineId: string) => Promise<RoutineEditorDetail>;
  create: (input: RoutineEditorSaveInput) => Promise<unknown>;
  update: (routineId: string, input: RoutineEditorSaveInput) => Promise<unknown>;
  toggle?: (routineId: string, enabled: boolean) => Promise<unknown>;
  testRun?: (routineId: string) => Promise<unknown>;
  delete?: (routineId: string) => Promise<unknown>;
  listExecutions?: (routineId: string) => Promise<RoutineExecutionView[]>;
  getWebhook?: (routineId: string) => Promise<RoutineWebhookDetail | null>;
  rotateWebhook?: (routineId: string) => Promise<RoutineWebhookDetail>;
}

export interface InspectorRoutineEditorProps {
  api?: WorkspaceApi | null;
  ownerKind?: "bot" | "group";
  ownerId?: string;
  /** Optional custom API adapter (e.g. project schedules); defaults to bot/group WorkspaceApi calls. */
  adapter?: RoutineEditorAdapter | null;
  /** Schedule trigger kinds offered in the segmented control (defaults to cron/interval/event). */
  allowedScheduleKinds?: RoutineScheduleKind[];
  /** When true, shows a timezone input and includes `timezone` in the save payload. */
  showTimezone?: boolean;
  timezoneLabel?: string;
  /** Optional contextual banner rendered above the form (e.g. bound primary bot info). */
  headerNote?: ReactNode;
  /** Optional custom error formatter; falls back to `routineEditorSaveFailed`. */
  formatError?: (err: unknown) => string;
  routineId: string | null;
  locale: Locale;
  onMutated?: () => void;
  onSaved?: () => void;
  onDeleted: () => void;
}

function defaultTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

function isLocalWebhookUrl(url: string): boolean {
  try {
    const u = new URL(url);
    return (
      u.protocol === "http:" ||
      u.hostname === "localhost" ||
      u.hostname === "127.0.0.1" ||
      u.hostname === "::1" ||
      u.hostname.startsWith("10.") ||
      u.hostname.startsWith("192.168.") ||
      /^172\.(1[6-9]|2\d|3[01])\./.test(u.hostname)
    );
  } catch {
    return false;
  }
}

function maskSecret(secret: string): string {
  if (secret.length <= 10) return "••••••••";
  return `${secret.slice(0, 6)}••••••••${secret.slice(-4)}`;
}

function extractSavedRoutineId(res: unknown): string | null {
  if (!res || typeof res !== "object") return null;
  const r = res as Record<string, unknown>;
  if (typeof r.id === "string" && r.id) return r.id;
  if (r.routine && typeof r.routine === "object") {
    const inner = r.routine as Record<string, unknown>;
    if (typeof inner.id === "string" && inner.id) return inner.id;
  }
  return null;
}

function WebhookCopyRow({
  label,
  value,
  displayValue,
  copied,
  onCopy,
  extraAction,
  copyLabel,
  copiedLabel,
  testId,
}: {
  label: string;
  value: string;
  displayValue?: string;
  copied: boolean;
  onCopy: () => void;
  extraAction?: ReactNode;
  copyLabel: string;
  copiedLabel: string;
  testId?: string;
}) {
  return (
    <div className="flex flex-col gap-1" data-testid={testId}>
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] font-medium text-[var(--text-secondary)]">{label}</span>
        <div className="flex items-center gap-2">
          {extraAction}
          <button
            type="button"
            onClick={onCopy}
            className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
            <span>{copied ? copiedLabel : copyLabel}</span>
          </button>
        </div>
      </div>
      <code className="block select-all break-all rounded-[var(--radius-sm)] bg-[var(--bg-canvas)] px-2 py-1.5 font-mono text-[11.5px] leading-4 text-[var(--text-primary)] border border-[var(--border-hairline)]">
        {displayValue ?? value}
      </code>
    </div>
  );
}

export function InspectorRoutineEditor({
  api = null,
  ownerKind = "bot",
  ownerId = "",
  adapter,
  allowedScheduleKinds,
  showTimezone = false,
  timezoneLabel,
  headerNote,
  formatError,
  routineId,
  locale,
  onMutated,
  onSaved,
  onDeleted,
}: InspectorRoutineEditorProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const resolvedAdapter = useMemo<RoutineEditorAdapter | null>(() => {
    if (adapter) return adapter;
    if (!api) return null;
    return {
      loadDetail: async (id) => {
        if (!api.getRoutineDetail) {
          throw new Error("getRoutineDetail unavailable");
        }
        const [detail, runs] = await Promise.all([
          api.getRoutineDetail(id),
          api.listRoutineExecutions?.(id).catch(() => []) ?? Promise.resolve([]),
        ]);
        return {
          name: detail.name,
          prompt: detail.prompt ?? "",
          scheduleKind: detail.scheduleKind,
          cronExpressions: detail.cronExpressions,
          intervalSeconds: detail.intervalSeconds,
          triggerConfig: detail.triggerConfig ?? null,
          enabled: detail.enabled,
          executions: runs,
        };
      },
      create: async (payload) => {
        if (ownerKind === "bot") {
          return await api.createBotRoutine?.(ownerId, payload);
        }
        return await api.createGroupRoutine?.(ownerId, payload);
      },
      update: async (id, payload) => {
        return await api.updateRoutine?.(id, payload);
      },
      toggle: async (id, next) => {
        await api.toggleRoutine(id, next);
      },
      testRun: async (id) => {
        await api.testRunRoutine(id);
      },
      delete: api.deleteRoutine ? (id) => api.deleteRoutine!(id) : undefined,
      listExecutions: api.listRoutineExecutions
        ? (id) => api.listRoutineExecutions!(id)
        : undefined,
      getWebhook: api.getRoutineWebhook ? (id) => api.getRoutineWebhook!(id) : undefined,
      rotateWebhook: api.rotateRoutineWebhook ? (id) => api.rotateRoutineWebhook!(id) : undefined,
    };
  }, [adapter, api, ownerKind, ownerId]);

  const scheduleKinds: RoutineScheduleKind[] =
    allowedScheduleKinds && allowedScheduleKinds.length > 0
      ? allowedScheduleKinds
      : ["cron", "interval", "event"];
  const eventAllowed = scheduleKinds.includes("event");

  const [activeRoutineId, setActiveRoutineId] = useState<string | null>(routineId);
  const [loading, setLoading] = useState(Boolean(routineId));
  const [name, setName] = useState("");
  const [prompt, setPrompt] = useState("");
  const [scheduleKind, setScheduleKind] = useState<RoutineScheduleKind>(scheduleKinds[0]!);
  const [cronText, setCronText] = useState("0 9 * * 1-5");
  const [intervalMinutes, setIntervalMinutes] = useState("60");
  const [timezone, setTimezone] = useState<string>(() => defaultTimezone());
  const [enabled, setEnabled] = useState(true);
  const [existingTriggerConfig, setExistingTriggerConfig] = useState<Record<string, unknown> | null>(
    null,
  );
  const [eventDraft, setEventDraft] = useState<EventTriggerDraft>(() => defaultEventTriggerDraft());
  const [attachWebhookToSchedule, setAttachWebhookToSchedule] = useState(false);

  const [webhookDetail, setWebhookDetail] = useState<RoutineWebhookDetail | null>(null);
  const [webhookLoading, setWebhookLoading] = useState(false);
  const [revealSecret, setRevealSecret] = useState(false);
  const [copiedField, setCopiedField] = useState<string | null>(null);
  const [confirmRotate, setConfirmRotate] = useState(false);
  const [rotating, setRotating] = useState(false);
  const [rotateNotice, setRotateNotice] = useState<string | null>(null);

  const [pluginConnections, setPluginConnections] = useState<PluginConnection[]>([]);
  const [executions, setExecutions] = useState<RoutineExecutionView[]>([]);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testSent, setTestSent] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setActiveRoutineId(routineId);
  }, [routineId]);

  // Load connected email/plugin accounts for quick-picking in Email / Plugin triggers
  useEffect(() => {
    if (!eventAllowed || !api?.getPluginManagement) return;
    let cancelled = false;
    void api
      .getPluginManagement()
      .then((snap) => {
        if (!cancelled) setPluginConnections(snap.connections ?? []);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api, eventAllowed]);

  const loadWebhook = useCallback(
    async (id: string) => {
      if (!resolvedAdapter?.getWebhook) {
        setWebhookDetail(null);
        return;
      }
      setWebhookLoading(true);
      try {
        const wh = await resolvedAdapter.getWebhook(id);
        setWebhookDetail(wh);
      } catch {
        setWebhookDetail(null);
      } finally {
        setWebhookLoading(false);
      }
    },
    [resolvedAdapter],
  );

  useEffect(() => {
    if (!activeRoutineId) return;
    const onWebhookBaseUrlChanged = () => {
      void loadWebhook(activeRoutineId);
    };
    window.addEventListener("botseat:webhook-public-url-changed", onWebhookBaseUrlChanged);
    return () => {
      window.removeEventListener("botseat:webhook-public-url-changed", onWebhookBaseUrlChanged);
    };
  }, [activeRoutineId, loadWebhook]);

  useEffect(() => {
    setError(null);
    setTestSent(false);
    setRotateNotice(null);
    setRevealSecret(false);
    if (!routineId) {
      setLoading(false);
      setName("");
      setPrompt("");
      setScheduleKind(scheduleKinds[0]!);
      setCronText("0 9 * * 1-5");
      setIntervalMinutes("60");
      setTimezone(defaultTimezone());
      setEnabled(true);
      setExistingTriggerConfig(null);
      setEventDraft(defaultEventTriggerDraft());
      setAttachWebhookToSchedule(false);
      setWebhookDetail(null);
      setExecutions([]);
      return;
    }
    if (!resolvedAdapter) {
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    void resolvedAdapter
      .loadDetail(routineId)
      .then((detail) => {
        if (!active) return;
        setName(detail.name);
        setPrompt(detail.prompt ?? "");
        const resolvedKind = scheduleKinds.includes(detail.scheduleKind)
          ? detail.scheduleKind
          : scheduleKinds[0]!;
        setScheduleKind(resolvedKind);
        setCronText(detail.cronExpressions.join("\n") || "0 9 * * 1-5");
        setIntervalMinutes(
          detail.intervalSeconds ? String(Math.max(1, Math.round(detail.intervalSeconds / 60))) : "60",
        );
        if (detail.timezone) setTimezone(detail.timezone);
        setEnabled(detail.enabled);
        setExistingTriggerConfig(detail.triggerConfig ?? null);
        setEventDraft(parseEventTriggerDraft(detail.triggerConfig));
        const hasWebhook = routineTriggerHasWebhook(detail.triggerConfig);
        setAttachWebhookToSchedule(resolvedKind !== "event" && hasWebhook);
        setExecutions(detail.executions ?? []);
        if (hasWebhook || resolvedKind === "event") {
          void loadWebhook(routineId);
        } else {
          setWebhookDetail(null);
        }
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
  }, [resolvedAdapter, routineId]);

  const emailInboxes = useMemo(() => {
    const out: Array<{ address: string; label: string }> = [];
    for (const conn of pluginConnections) {
      if (conn.pluginKey !== "email") continue;
      const addr =
        typeof conn.values?.EMAIL_ADDRESS === "string"
          ? conn.values.EMAIL_ADDRESS.trim()
          : conn.accountLabel.includes("@")
            ? conn.accountLabel.trim()
            : "";
      if (addr && !out.some((item) => item.address.toLowerCase() === addr.toLowerCase())) {
        out.push({ address: addr, label: conn.accountLabel || addr });
      }
    }
    return out;
  }, [pluginConnections]);

  const availableEventPlugins = useMemo(() => {
    const seen = new Set<string>();
    const list: PluginConnection[] = [];
    for (const conn of pluginConnections) {
      if (conn.pluginKey === "email") continue;
      if (seen.has(conn.id)) continue;
      seen.add(conn.id);
      list.push(conn);
    }
    return list;
  }, [pluginConnections]);

  const handleCopy = (field: string, val: string) => {
    void navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedField(field);
    window.setTimeout(() => setCopiedField((cur) => (cur === field ? null : cur)), 1500);
  };

  const describeErr = (err: unknown): string => {
    if (formatError) return formatError(err);
    if (err instanceof BotSeatApiError && err.message) return err.message;
    if (err instanceof Error && err.message) return err.message;
    return t("routineEditorSaveFailed");
  };

  const currentWantsWebhook =
    (scheduleKind === "event" && eventDraft.sourceType === "webhook") ||
    (scheduleKind !== "event" && eventAllowed && attachWebhookToSchedule);

  const handleSave = async () => {
    if (!resolvedAdapter || !name.trim()) return;
    setSaving(true);
    setError(null);
    setRotateNotice(null);

    const cronExpressions =
      scheduleKind === "cron"
        ? cronText
            .split(/\r?\n/)
            .map((line) => line.trim())
            .filter(Boolean)
        : [];
    const intervalSeconds =
      scheduleKind === "interval"
        ? Math.max(300, Math.round((Number(intervalMinutes) || 60) * 60))
        : null;

    let triggerConfig: Record<string, unknown> | undefined;
    if (scheduleKind === "event") {
      triggerConfig = buildEventTriggerConfig(eventDraft);
    } else if (eventAllowed) {
      triggerConfig = buildHybridScheduleTriggerConfig(
        scheduleKind,
        cronExpressions,
        existingTriggerConfig,
        attachWebhookToSchedule,
      );
    }

    const payload: RoutineEditorSaveInput = {
      name: name.trim(),
      prompt: prompt.trim(),
      scheduleKind,
      cronExpressions,
      intervalSeconds,
      ...(triggerConfig !== undefined ? { triggerConfig } : {}),
      enabled,
      ...(showTimezone ? { timezone: timezone.trim() || defaultTimezone() } : {}),
    };

    try {
      const isNew = !activeRoutineId;
      const savedRes = activeRoutineId
        ? await resolvedAdapter.update(activeRoutineId, payload)
        : await resolvedAdapter.create(payload);
      const savedId = activeRoutineId ?? extractSavedRoutineId(savedRes);
      if (savedId) {
        setActiveRoutineId(savedId);
        if (currentWantsWebhook) {
          await loadWebhook(savedId);
        } else {
          setWebhookDetail(null);
        }
      }
      if (triggerConfig !== undefined) {
        setExistingTriggerConfig(triggerConfig);
      }
      // Keep the editor open right after creating a webhook routine so the user can copy its new credentials.
      if (isNew && currentWantsWebhook && savedId) {
        onMutated?.();
      } else {
        onSaved?.();
      }
    } catch (err) {
      setError(describeErr(err));
    } finally {
      setSaving(false);
    }
  };

  const handleToggleEnabled = async (next: boolean) => {
    setEnabled(next);
    if (!activeRoutineId || !resolvedAdapter?.toggle) return;
    try {
      await resolvedAdapter.toggle(activeRoutineId, next);
      onMutated?.();
      if (currentWantsWebhook) {
        void loadWebhook(activeRoutineId);
      }
    } catch (err) {
      setEnabled(!next);
      setError(describeErr(err));
    }
  };

  const handleTest = async () => {
    if (!activeRoutineId || !resolvedAdapter?.testRun) return;
    setTesting(true);
    setTestSent(false);
    setError(null);
    try {
      await resolvedAdapter.testRun(activeRoutineId);
      setTestSent(true);
      onMutated?.();
      if (resolvedAdapter.listExecutions) {
        const list = await resolvedAdapter.listExecutions(activeRoutineId).catch(() => null);
        if (list) setExecutions(list);
      }
    } catch (err) {
      setError(describeErr(err));
    } finally {
      setTesting(false);
    }
  };

  const handleRotateWebhook = async () => {
    if (!activeRoutineId || !resolvedAdapter?.rotateWebhook) return;
    setRotating(true);
    setError(null);
    setRotateNotice(null);
    try {
      const rotated = await resolvedAdapter.rotateWebhook(activeRoutineId);
      setWebhookDetail(rotated);
      setRevealSecret(true);
      setConfirmRotate(false);
      setRotateNotice(t("routineEditorWebhookRotated"));
    } catch {
      setError(t("routineEditorWebhookRotateFailed"));
    } finally {
      setRotating(false);
    }
  };

  const handleDelete = async () => {
    if (!activeRoutineId || !resolvedAdapter?.delete) return;
    setDeleting(true);
    setError(null);
    try {
      await resolvedAdapter.delete(activeRoutineId);
      setConfirmDelete(false);
      onDeleted();
    } catch (err) {
      setError(describeErr(err));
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

  const kindOptions = scheduleKinds.map((kind) => ({
    value: kind,
    label:
      kind === "cron"
        ? t("routineEditorKindCron")
        : kind === "interval"
          ? t("routineEditorKindInterval")
          : t("routineEditorKindEvent"),
  }));

  const eventSourceLabel = (source: RoutineEventSourceType): string => {
    switch (source) {
      case "webhook":
        return t("routineEditorEventSourceWebhook");
      case "email":
        return t("routineEditorEventSourceEmail");
      case "plugin":
        return t("routineEditorEventSourcePlugin");
      case "github":
        return t("routineEditorEventSourceGithub");
      case "slack":
        return t("routineEditorEventSourceSlack");
      case "linear":
        return t("routineEditorEventSourceLinear");
      case "sentry":
        return t("routineEditorEventSourceSentry");
      case "pagerduty":
        return t("routineEditorEventSourcePagerduty");
      case "microsoftTeams":
        return t("routineEditorEventSourceTeams");
    }
  };

  const eventSourceOptions = ROUTINE_EVENT_SOURCE_TYPES.map((source) => ({
    value: source,
    label: eventSourceLabel(source),
  }));

  const patchEvent = (patch: Partial<EventTriggerDraft>) =>
    setEventDraft((cur) => ({ ...cur, ...patch }));

  const bearerSecret = webhookDetail?.bearerToken || webhookDetail?.key || "";
  const authHeader =
    webhookDetail?.authorizationHeader || (bearerSecret ? `Bearer ${bearerSecret}` : "");
  const curlCommand =
    webhookDetail?.callbackUrl && authHeader
      ? `curl -X POST "${webhookDetail.callbackUrl}" \\\n  -H "Authorization: ${authHeader}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"event":"test"}'`
      : "";

  return (
    <div className="flex flex-col gap-4 px-4 pt-3 pb-6" data-testid="inspector-routine-editor">
      {headerNote}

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
        <SegmentedControl<RoutineScheduleKind>
          ariaLabel={t("routineEditorTrigger")}
          size="sm"
          fullWidth
          value={scheduleKind}
          onChange={setScheduleKind}
          options={kindOptions}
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
            min={5}
            value={intervalMinutes}
            onChange={(e) => setIntervalMinutes(e.target.value)}
          />
        </div>
      )}

      {scheduleKind !== "event" && eventAllowed && (
        <div
          className="flex flex-col gap-1.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5"
          data-testid="routine-hybrid-webhook-toggle"
        >
          <div className="flex items-center justify-between gap-2">
            <label
              htmlFor="routine-attach-webhook-switch"
              className="inline-flex items-center gap-1.5 text-body-sm text-[var(--text-primary)]"
            >
              <Webhook size={14} strokeWidth={1.75} className="text-[var(--text-secondary)]" />
              <span>{t("routineEditorAttachWebhook")}</span>
            </label>
            <Switch
              id="routine-attach-webhook-switch"
              ariaLabel={t("routineEditorAttachWebhook")}
              checked={attachWebhookToSchedule}
              onCheckedChange={setAttachWebhookToSchedule}
            />
          </div>
          <p className="text-caption text-[var(--text-tertiary)]">
            {t("routineEditorAttachWebhookHint")}
          </p>
        </div>
      )}

      {scheduleKind === "event" && (
        <div
          className="flex flex-col gap-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3"
          data-testid="routine-event-config"
        >
          <div className="flex flex-col gap-1">
            <label className="text-caption text-[var(--text-secondary)]">
              {t("routineEditorEventSourceLabel")}
            </label>
            <Select
              variant="inspector"
              value={eventDraft.sourceType}
              onValueChange={(v) => patchEvent({ sourceType: v as RoutineEventSourceType })}
              options={eventSourceOptions}
              aria-label={t("routineEditorEventSourceLabel")}
              data-testid="routine-event-source-select"
            />
          </div>

          {eventDraft.sourceType === "email" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-email-fields">
              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-email-inbox"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorEmailInboxLabel")}
                </label>
                <Input
                  id="routine-email-inbox"
                  type="email"
                  value={eventDraft.emailInbox}
                  placeholder={t("routineEditorEmailInboxPlaceholder")}
                  onChange={(e) => patchEvent({ emailInbox: e.target.value })}
                />
                {emailInboxes.length > 0 ? (
                  <div className="flex flex-wrap items-center gap-1.5 pt-1">
                    <span className="text-[11px] text-[var(--text-tertiary)]">
                      {t("routineEditorEmailQuickPick")}:
                    </span>
                    {emailInboxes.map((box) => (
                      <button
                        key={box.address}
                        type="button"
                        onClick={() => patchEvent({ emailInbox: box.address })}
                        className="rounded-full border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:border-[var(--accent)]"
                      >
                        {box.address}
                      </button>
                    ))}
                  </div>
                ) : (
                  <p className="text-[11px] text-[var(--text-tertiary)]">
                    {t("routineEditorEmailNoConnHint")}
                  </p>
                )}
              </div>

              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-email-from"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorEmailFromLabel")}
                </label>
                <Input
                  id="routine-email-from"
                  value={eventDraft.emailFromText}
                  placeholder={t("routineEditorEmailFromPlaceholder")}
                  onChange={(e) => patchEvent({ emailFromText: e.target.value })}
                />
              </div>

              <div className="flex items-start justify-between gap-2 pt-0.5">
                <div className="min-w-0">
                  <label
                    htmlFor="routine-email-auth-switch"
                    className="block text-body-sm text-[var(--text-primary)]"
                  >
                    {t("routineEditorEmailRequireAuth")}
                  </label>
                  <p className="text-[11px] text-[var(--text-tertiary)]">
                    {t("routineEditorEmailRequireAuthHint")}
                  </p>
                </div>
                <Switch
                  id="routine-email-auth-switch"
                  ariaLabel={t("routineEditorEmailRequireAuth")}
                  checked={eventDraft.emailRequireAuthPass}
                  onCheckedChange={(checked) => patchEvent({ emailRequireAuthPass: checked })}
                />
              </div>
            </div>
          )}

          {eventDraft.sourceType === "plugin" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-plugin-fields">
              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-plugin-key"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorPluginKeyLabel")}
                </label>
                <Input
                  id="routine-plugin-key"
                  value={eventDraft.pluginKey}
                  placeholder={t("routineEditorPluginKeyPlaceholder")}
                  onChange={(e) => patchEvent({ pluginKey: e.target.value })}
                />
                {availableEventPlugins.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-1">
                    {availableEventPlugins.slice(0, 8).map((conn) => (
                      <button
                        key={conn.id}
                        type="button"
                        onClick={() =>
                          patchEvent({
                            pluginKey: conn.pluginKey,
                            pluginEventsText:
                              ["whatsapp", "signal", "slack-stealth"].includes(conn.pluginKey) &&
                              !eventDraft.pluginEventsText
                                ? "message.received"
                                : eventDraft.pluginEventsText,
                          })
                        }
                        className="rounded-full border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:border-[var(--accent)]"
                      >
                        {conn.pluginKey}
                        {conn.accountLabel ? ` · ${conn.accountLabel}` : ""}
                      </button>
                    ))}
                  </div>
                )}
              </div>

              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-plugin-account-key"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorPluginAccountKeyLabel")}
                </label>
                <Input
                  id="routine-plugin-account-key"
                  value={eventDraft.pluginAccountKey}
                  placeholder="24-char hex accountKey"
                  onChange={(e) => patchEvent({ pluginAccountKey: e.target.value })}
                />
              </div>

              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-plugin-events"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorPluginEventsLabel")}
                </label>
                <Input
                  id="routine-plugin-events"
                  value={eventDraft.pluginEventsText}
                  placeholder="message.received"
                  onChange={(e) => patchEvent({ pluginEventsText: e.target.value })}
                />
              </div>

              <div className="flex items-center justify-between gap-2">
                <label
                  htmlFor="routine-plugin-all-switch"
                  className="text-body-sm text-[var(--text-primary)]"
                >
                  {t("routineEditorPluginAllMessages")}
                </label>
                <Switch
                  id="routine-plugin-all-switch"
                  ariaLabel={t("routineEditorPluginAllMessages")}
                  checked={eventDraft.pluginAllMessages}
                  onCheckedChange={(checked) => patchEvent({ pluginAllMessages: checked })}
                />
              </div>

              {!eventDraft.pluginAllMessages && (
                <>
                  <div className="flex flex-col gap-1">
                    <label
                      htmlFor="routine-plugin-resources"
                      className="text-caption text-[var(--text-secondary)]"
                    >
                      {t("routineEditorPluginResourceIdsLabel")}
                    </label>
                    <Input
                      id="routine-plugin-resources"
                      value={eventDraft.pluginResourceIdsText}
                      placeholder="session-1, C01234567"
                      onChange={(e) => patchEvent({ pluginResourceIdsText: e.target.value })}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label
                      htmlFor="routine-plugin-actors"
                      className="text-caption text-[var(--text-secondary)]"
                    >
                      {t("routineEditorPluginActorsLabel")}
                    </label>
                    <Input
                      id="routine-plugin-actors"
                      value={eventDraft.pluginActorsText}
                      placeholder="U01234567"
                      onChange={(e) => patchEvent({ pluginActorsText: e.target.value })}
                    />
                  </div>
                </>
              )}
            </div>
          )}

          {eventDraft.sourceType === "github" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-github-fields">
              <div className="flex flex-col gap-1">
                <label htmlFor="routine-gh-repo" className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorGithubRepoLabel")}
                </label>
                <Input
                  id="routine-gh-repo"
                  value={eventDraft.githubRepo}
                  placeholder="owner/repository"
                  onChange={(e) => patchEvent({ githubRepo: e.target.value })}
                />
              </div>
              <div className="flex flex-col gap-1">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorGithubEventsLabel")}
                </span>
                <div className="flex flex-wrap gap-1.5">
                  {GITHUB_EVENT_OPTIONS.map((ev) => {
                    const selected = eventDraft.githubEvents.includes(ev);
                    return (
                      <button
                        key={ev}
                        type="button"
                        onClick={() =>
                          patchEvent({
                            githubEvents: selected
                              ? eventDraft.githubEvents.filter((item) => item !== ev)
                              : [...eventDraft.githubEvents, ev],
                          })
                        }
                        className={`rounded-full border px-2 py-0.5 text-[11px] transition-colors ${
                          selected
                            ? "border-[var(--accent)] bg-[var(--accent)] text-white"
                            : "border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)]"
                        }`}
                      >
                        {ev}
                      </button>
                    );
                  })}
                </div>
              </div>
              <div className="grid grid-cols-2 gap-2">
                <div className="flex flex-col gap-1">
                  <label htmlFor="routine-gh-pr" className="text-caption text-[var(--text-secondary)]">
                    {t("routineEditorGithubPrLabel")}
                  </label>
                  <Input
                    id="routine-gh-pr"
                    type="number"
                    min={1}
                    value={eventDraft.githubPr}
                    placeholder="42"
                    onChange={(e) => patchEvent({ githubPr: e.target.value })}
                  />
                </div>
                <div className="flex flex-col gap-1">
                  <label
                    htmlFor="routine-gh-branch"
                    className="text-caption text-[var(--text-secondary)]"
                  >
                    {t("routineEditorGithubBranchLabel")}
                  </label>
                  <Input
                    id="routine-gh-branch"
                    value={eventDraft.githubCiBranch}
                    placeholder="main"
                    onChange={(e) => patchEvent({ githubCiBranch: e.target.value })}
                  />
                </div>
              </div>
              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-gh-allowlist"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorGithubAllowlistLabel")}
                </label>
                <Input
                  id="routine-gh-allowlist"
                  value={eventDraft.githubAllowlistText}
                  placeholder="alice, bob"
                  onChange={(e) => patchEvent({ githubAllowlistText: e.target.value })}
                />
              </div>
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}

          {eventDraft.sourceType === "slack" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-slack-fields">
              <div className="flex flex-col gap-1">
                <label
                  htmlFor="routine-slack-channel"
                  className="text-caption text-[var(--text-secondary)]"
                >
                  {t("routineEditorSlackChannelLabel")}
                </label>
                <Input
                  id="routine-slack-channel"
                  value={eventDraft.slackChannel}
                  placeholder="* / #alerts"
                  onChange={(e) => patchEvent({ slackChannel: e.target.value })}
                />
              </div>
              <div className="flex flex-col gap-1">
                <label className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorSlackMatchKindLabel")}
                </label>
                <Select
                  variant="inspector"
                  value={eventDraft.slackMatchKind}
                  onValueChange={(v) =>
                    patchEvent({ slackMatchKind: v as EventTriggerDraft["slackMatchKind"] })
                  }
                  options={SLACK_MATCH_KINDS.map((k) => ({ value: k, label: k }))}
                  aria-label={t("routineEditorSlackMatchKindLabel")}
                />
              </div>
              {eventDraft.slackMatchKind === "keyword" && (
                <div className="flex flex-col gap-1">
                  <label
                    htmlFor="routine-slack-keyword"
                    className="text-caption text-[var(--text-secondary)]"
                  >
                    {t("routineEditorSlackKeywordLabel")}
                  </label>
                  <Input
                    id="routine-slack-keyword"
                    value={eventDraft.slackKeyword}
                    placeholder="incident"
                    onChange={(e) => patchEvent({ slackKeyword: e.target.value })}
                  />
                </div>
              )}
              {eventDraft.slackMatchKind === "reaction" && (
                <>
                  <div className="flex flex-col gap-1">
                    <label
                      htmlFor="routine-slack-emoji"
                      className="text-caption text-[var(--text-secondary)]"
                    >
                      {t("routineEditorSlackEmojiLabel")}
                    </label>
                    <Input
                      id="routine-slack-emoji"
                      value={eventDraft.slackEmojiText}
                      placeholder="eyes, rocket"
                      onChange={(e) => patchEvent({ slackEmojiText: e.target.value })}
                    />
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <label
                      htmlFor="routine-slack-byself"
                      className="text-body-sm text-[var(--text-primary)]"
                    >
                      {t("routineEditorSlackBySelf")}
                    </label>
                    <Switch
                      id="routine-slack-byself"
                      ariaLabel={t("routineEditorSlackBySelf")}
                      checked={eventDraft.slackBySelf}
                      onCheckedChange={(checked) => patchEvent({ slackBySelf: checked })}
                    />
                  </div>
                </>
              )}
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}

          {eventDraft.sourceType === "linear" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-linear-fields">
              <div className="flex flex-col gap-1">
                <label className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorCaseEventLabel")}
                </label>
                <Select
                  variant="inspector"
                  value={eventDraft.linearCase}
                  onValueChange={(v) =>
                    patchEvent({ linearCase: v as EventTriggerDraft["linearCase"] })
                  }
                  options={LINEAR_EVENT_CASES.map((c) => ({ value: c, label: c }))}
                  aria-label={t("routineEditorCaseEventLabel")}
                />
              </div>
              <Input
                value={eventDraft.linearTeamIdsText}
                placeholder={t("routineEditorLinearTeamIdsLabel")}
                onChange={(e) => patchEvent({ linearTeamIdsText: e.target.value })}
              />
              <Input
                value={eventDraft.linearProjectIdsText}
                placeholder={t("routineEditorLinearProjectIdsLabel")}
                onChange={(e) => patchEvent({ linearProjectIdsText: e.target.value })}
              />
              {eventDraft.linearCase === "statusChanged" && (
                <Input
                  value={eventDraft.linearStatusIdsText}
                  placeholder={t("routineEditorLinearStatusIdsLabel")}
                  onChange={(e) => patchEvent({ linearStatusIdsText: e.target.value })}
                />
              )}
              {eventDraft.linearCase === "endOfCycle" && (
                <Input
                  value={eventDraft.linearCycleIdsText}
                  placeholder={t("routineEditorLinearCycleIdsLabel")}
                  onChange={(e) => patchEvent({ linearCycleIdsText: e.target.value })}
                />
              )}
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}

          {eventDraft.sourceType === "sentry" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-sentry-fields">
              <div className="flex flex-col gap-1">
                <label className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorCaseEventLabel")}
                </label>
                <Select
                  variant="inspector"
                  value={eventDraft.sentryCase}
                  onValueChange={(v) =>
                    patchEvent({ sentryCase: v as EventTriggerDraft["sentryCase"] })
                  }
                  options={SENTRY_EVENT_CASES.map((c) => ({ value: c, label: c }))}
                  aria-label={t("routineEditorCaseEventLabel")}
                />
              </div>
              <Input
                value={eventDraft.sentryProjectIdsText}
                placeholder={t("routineEditorSentryProjectIdsLabel")}
                onChange={(e) => patchEvent({ sentryProjectIdsText: e.target.value })}
              />
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}

          {eventDraft.sourceType === "pagerduty" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-pagerduty-fields">
              <div className="flex flex-col gap-1">
                <label className="text-caption text-[var(--text-secondary)]">
                  {t("routineEditorCaseEventLabel")}
                </label>
                <Select
                  variant="inspector"
                  value={eventDraft.pagerdutyCase}
                  onValueChange={(v) =>
                    patchEvent({ pagerdutyCase: v as EventTriggerDraft["pagerdutyCase"] })
                  }
                  options={PAGERDUTY_EVENT_CASES.map((c) => ({ value: c, label: c }))}
                  aria-label={t("routineEditorCaseEventLabel")}
                />
              </div>
              <Input
                value={eventDraft.pagerdutyServiceIdsText}
                placeholder={t("routineEditorPagerdutyServiceIdsLabel")}
                onChange={(e) => patchEvent({ pagerdutyServiceIdsText: e.target.value })}
              />
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}

          {eventDraft.sourceType === "microsoftTeams" && (
            <div className="flex flex-col gap-2.5" data-testid="routine-event-teams-fields">
              <Input
                value={eventDraft.teamsTenantId}
                placeholder={t("routineEditorTeamsTenantIdLabel")}
                onChange={(e) => patchEvent({ teamsTenantId: e.target.value })}
              />
              <Input
                value={eventDraft.teamsTeamIdsText}
                placeholder={t("routineEditorTeamsTeamIdsLabel")}
                onChange={(e) => patchEvent({ teamsTeamIdsText: e.target.value })}
              />
              <Input
                value={eventDraft.teamsChannelIdsText}
                placeholder={t("routineEditorTeamsChannelIdsLabel")}
                onChange={(e) => patchEvent({ teamsChannelIdsText: e.target.value })}
              />
              <Input
                value={eventDraft.teamsMessageContains}
                placeholder={t("routineEditorTeamsContainsLabel")}
                onChange={(e) => patchEvent({ teamsMessageContains: e.target.value })}
              />
              <div className="flex items-center justify-between gap-2">
                <label
                  htmlFor="routine-teams-regex"
                  className="text-body-sm text-[var(--text-primary)]"
                >
                  {t("routineEditorTeamsIsRegex")}
                </label>
                <Switch
                  id="routine-teams-regex"
                  ariaLabel={t("routineEditorTeamsIsRegex")}
                  checked={eventDraft.teamsIsRegex}
                  onCheckedChange={(checked) => patchEvent({ teamsIsRegex: checked })}
                />
              </div>
              <div className="flex items-center justify-between gap-2">
                <label
                  htmlFor="routine-teams-block"
                  className="text-body-sm text-[var(--text-primary)]"
                >
                  {t("routineEditorTeamsBlockUnauth")}
                </label>
                <Switch
                  id="routine-teams-block"
                  ariaLabel={t("routineEditorTeamsBlockUnauth")}
                  checked={eventDraft.teamsBlockUnauth}
                  onCheckedChange={(checked) => patchEvent({ teamsBlockUnauth: checked })}
                />
              </div>
              <p className="text-[11px] text-[var(--text-tertiary)]">
                {t("routineEditorPlatformBindingHint")}
              </p>
            </div>
          )}
        </div>
      )}

      {/* Dedicated Webhook Credentials panel (shown for webhook or hybrid webhook routines) */}
      {(currentWantsWebhook || webhookDetail) && (
        <div
          className="flex flex-col gap-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3"
          data-testid="routine-webhook-credentials"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 text-caption font-medium text-[var(--text-primary)]">
              <Webhook size={13} strokeWidth={1.8} />
              <span>{t("routineEditorWebhookSection")}</span>
            </span>
            {webhookDetail && (
              <Badge tone={webhookDetail.enabled ? "success" : "neutral"} size="sm">
                {webhookDetail.status}
              </Badge>
            )}
          </div>

          {!activeRoutineId ? (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("routineEditorWebhookSaveFirst")}
            </p>
          ) : webhookLoading ? (
            <div className="flex justify-center py-2">
              <Spinner size={14} />
            </div>
          ) : webhookDetail ? (
            <>
              <p className="text-[11.5px] leading-4 text-[var(--text-secondary)]">
                {t("routineEditorWebhookIntro")}
              </p>

              <WebhookCopyRow
                testId="routine-webhook-url"
                label={t("routineEditorWebhookUrlLabel")}
                value={webhookDetail.callbackUrl}
                copied={copiedField === "url"}
                onCopy={() => handleCopy("url", webhookDetail.callbackUrl)}
                copyLabel={t("routineEditorWebhookCopy")}
                copiedLabel={t("routineEditorWebhookCopied")}
              />

              {bearerSecret && (
                <WebhookCopyRow
                  testId="routine-webhook-key"
                  label={t("routineEditorWebhookKeyLabel")}
                  value={bearerSecret}
                  displayValue={revealSecret ? bearerSecret : maskSecret(bearerSecret)}
                  copied={copiedField === "key"}
                  onCopy={() => handleCopy("key", bearerSecret)}
                  copyLabel={t("routineEditorWebhookCopy")}
                  copiedLabel={t("routineEditorWebhookCopied")}
                  extraAction={
                    <button
                      type="button"
                      onClick={() => setRevealSecret((v) => !v)}
                      className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    >
                      {revealSecret ? <EyeOff size={12} /> : <Eye size={12} />}
                      <span>{revealSecret ? t("routineEditorWebhookHide") : t("routineEditorWebhookShow")}</span>
                    </button>
                  }
                />
              )}

              {authHeader && (
                <WebhookCopyRow
                  testId="routine-webhook-header"
                  label={t("routineEditorWebhookHeaderLabel")}
                  value={authHeader}
                  displayValue={revealSecret ? authHeader : `Bearer ${maskSecret(bearerSecret)}`}
                  copied={copiedField === "header"}
                  onCopy={() => handleCopy("header", authHeader)}
                  copyLabel={t("routineEditorWebhookCopy")}
                  copiedLabel={t("routineEditorWebhookCopied")}
                />
              )}

              {curlCommand && (
                <WebhookCopyRow
                  testId="routine-webhook-curl"
                  label={t("routineEditorWebhookCurlLabel")}
                  value={curlCommand}
                  displayValue={
                    revealSecret
                      ? curlCommand
                      : curlCommand.replace(bearerSecret, maskSecret(bearerSecret))
                  }
                  copied={copiedField === "curl"}
                  onCopy={() => handleCopy("curl", curlCommand)}
                  copyLabel={t("routineEditorWebhookCopy")}
                  copiedLabel={t("routineEditorWebhookCopied")}
                />
              )}

              {isLocalWebhookUrl(webhookDetail.callbackUrl) ? (
                <p className="text-[11px] leading-4 text-[var(--text-tertiary)]">
                  {t("routineEditorWebhookLocalHint")}
                </p>
              ) : (
                <p className="text-[11px] leading-4 text-[var(--text-tertiary)]">
                  {t("routineEditorWebhookDynamicDomainHint")}
                </p>
              )}

              <div className="flex flex-wrap items-center justify-between gap-2 pt-1 text-[11px] text-[var(--text-tertiary)]">
                <span>
                  {webhookDetail.lastTriggeredAt
                    ? tv("routineEditorWebhookLastTriggered", {
                        time: new Date(webhookDetail.lastTriggeredAt).toLocaleString(locale),
                      })
                    : tv("routineEditorWebhookStatus", { status: webhookDetail.status })}
                </span>
                {resolvedAdapter?.rotateWebhook && (
                  <Button
                    variant="secondary"
                    size="xs"
                    loading={rotating}
                    onClick={() => setConfirmRotate(true)}
                  >
                    <RefreshCw size={11} />
                    <span>{t("routineEditorWebhookRotate")}</span>
                  </Button>
                )}
              </div>

              {rotateNotice && (
                <p className="text-[11px] text-[var(--status-success-fg)]">{rotateNotice}</p>
              )}
            </>
          ) : (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("routineEditorWebhookSaveFirst")}
            </p>
          )}
        </div>
      )}

      {showTimezone && (
        <div className="flex flex-col gap-1">
          <label
            htmlFor="routine-timezone-input"
            className="text-caption text-[var(--text-secondary)]"
          >
            {timezoneLabel ?? "Timezone"}
          </label>
          <Input
            id="routine-timezone-input"
            value={timezone}
            placeholder="Asia/Shanghai"
            onChange={(e) => setTimezone(e.target.value)}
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
          {activeRoutineId ? t("routineEditorSave") : t("routineEditorCreate")}
        </Button>

        {activeRoutineId && resolvedAdapter?.testRun && (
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

      {activeRoutineId && (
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

      {activeRoutineId && resolvedAdapter?.delete && (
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
        open={confirmRotate}
        onOpenChange={(open) => {
          if (!rotating) setConfirmRotate(open);
        }}
        title={t("routineEditorWebhookRotateConfirmTitle")}
        description={t("routineEditorWebhookRotateConfirmDesc")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={rotating}
              onClick={() => setConfirmRotate(false)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={rotating}
              onClick={() => void handleRotateWebhook()}
            >
              {t("routineEditorWebhookRotate")}
            </Button>
          </div>
        }
      />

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
