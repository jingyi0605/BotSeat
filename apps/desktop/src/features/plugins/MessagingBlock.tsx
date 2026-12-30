import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Bell, MessageCircle, Unlink } from "lucide-react";
import { Banner, Button, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  PluginConnection,
  PluginMessagingBindingView,
} from "../../lib/types";
import { usePluginToast } from "./PluginToast";

export interface MessagingBlockProps {
  api: WorkspaceApi | null;
  connection: PluginConnection;
  bots: BotSummary[];
  locale: Locale;
  disabled?: boolean;
  busy?: boolean;
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
  onChanged?: () => void;
}

const REMINDER_TIME_RE = /^([01][0-9]|2[0-3]):[0-5][0-9]$/;

function detectLocalTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

function formatDateTime(value: string | null | undefined, locale: Locale): string | null {
  if (!value) return null;
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) return null;
  return parsed.toLocaleString(locale);
}

/**
 * External messaging binding configuration block (WeChat / Feishu / DingTalk / WhatsApp):
 * lets the owner choose which Bot receives inbound messages, toggle auto-wake & reply,
 * configure daily keep-alive reminders for reply-window platforms (e.g. WeChat 24h),
 * and inspect recent inbound / reminder diagnostics.
 */
export function MessagingBlock({
  api,
  connection,
  bots,
  locale,
  disabled = false,
  busy = false,
  run,
  onChanged,
}: MessagingBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);

  const [view, setView] = useState<PluginMessagingBindingView | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [botId, setBotId] = useState("");
  const [enabled, setEnabled] = useState(true);
  const [reminderEnabled, setReminderEnabled] = useState(false);
  const [reminderTime, setReminderTime] = useState("20:00");
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const applyView = useCallback((next: PluginMessagingBindingView) => {
    setView(next);
    if (next.binding) {
      setBotId(next.binding.botId);
      setEnabled(next.binding.enabled);
      setReminderEnabled(next.binding.reminderEnabled);
      setReminderTime(next.binding.reminderTime || "20:00");
    } else {
      setBotId("");
      setEnabled(true);
      setReminderEnabled(false);
      setReminderTime("20:00");
    }
  }, []);

  useEffect(() => {
    if (!api?.getPluginMessagingBinding) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    void api
      .getPluginMessagingBinding(connection.id)
      .then((loaded) => {
        if (!cancelled && mountedRef.current) {
          applyView(loaded);
          setLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled && mountedRef.current) {
          setView(null);
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [api, applyView, connection.id]);

  const activeBots = useMemo(
    () => bots.filter((b) => b.status === "active"),
    [bots],
  );

  const botOptions = useMemo(() => {
    const opts = activeBots.map((b) => ({
      value: b.id,
      label: b.name,
    }));
    if (botId && !opts.some((o) => o.value === botId)) {
      opts.unshift({ value: botId, label: t("pcConnMsgBotUnavailable") });
    }
    return [{ value: "", label: t("pcConnMsgBotPlaceholder") }, ...opts];
  }, [activeBots, botId, t]);

  if (!loading && view && !view.supported) {
    return null;
  }

  const binding = view?.binding ?? null;
  const replyWindowHours =
    view?.replyWindowHours ?? (connection.pluginKey === "wechat" ? 24 : null);
  const timeValid = !reminderEnabled || REMINDER_TIME_RE.test(reminderTime);
  const dirty =
    !binding ||
    binding.botId !== botId ||
    binding.enabled !== enabled ||
    (replyWindowHours !== null &&
      (binding.reminderEnabled !== reminderEnabled ||
        (reminderEnabled && binding.reminderTime !== reminderTime)));

  const handleSave = async () => {
    if (!api?.savePluginMessagingBinding || disabled || busy || !botId || !timeValid) return;
    setSaving(true);
    dismissToast();
    try {
      const saved = await run(connection.id, () =>
        api.savePluginMessagingBinding!(connection.id, {
          botId,
          enabled,
          replyWindowHours,
          ...(replyWindowHours !== null
            ? {
                reminderEnabled,
                reminderTime: reminderEnabled ? reminderTime : null,
                timeZone: detectLocalTimeZone(),
              }
            : {}),
        }),
      );
      if (!mountedRef.current) return;
      applyView(saved);
      showToast("success", t("pcConnMsgSaved"));
      onChanged?.();
    } catch (err) {
      if (mountedRef.current) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) setSaving(false);
    }
  };

  const handleUnbind = async () => {
    if (!api?.deletePluginMessagingBinding || disabled || busy || !binding) return;
    setSaving(true);
    dismissToast();
    try {
      await run(connection.id, () => api.deletePluginMessagingBinding!(connection.id));
      if (!mountedRef.current) return;
      applyView({
        supported: true,
        platform: view?.platform ?? connection.pluginKey,
        replyWindowHours,
        binding: null,
        diagnostics: view?.diagnostics ?? {
          lastInboundAt: null,
          lastReminderAt: null,
          lastReminderOutcome: null,
          knownPeers: 0,
        },
      });
      showToast("info", t("pcConnMsgUnbound"));
      onChanged?.();
    } catch (err) {
      if (mountedRef.current) {
        showToast("danger", err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current) setSaving(false);
    }
  };

  const diag = view?.diagnostics;
  const lastInboundLabel = formatDateTime(diag?.lastInboundAt, locale);
  const lastReminderLabel = formatDateTime(diag?.lastReminderAt, locale);
  const reminderOutcomeSuffix =
    diag?.lastReminderOutcome === "sent"
      ? ` · ${t("pcConnMsgReminderSent")}`
      : diag?.lastReminderOutcome === "failed"
        ? ` · ${t("pcConnMsgReminderFailed")}`
        : diag?.lastReminderOutcome === "uncertain"
          ? ` · ${t("pcConnMsgReminderUncertain")}`
          : "";

  return (
    <div className="bs-plugin-conn-block" data-testid={`messaging-block-${connection.id}`}>
      <div className="flex items-center justify-between gap-2">
        <span className="text-caption font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
          <MessageCircle className="w-3.5 h-3.5" strokeWidth={1.75} />
          {t("pcConnMsgTitle")}
        </span>
        <Switch
          size="sm"
          checked={enabled}
          disabled={disabled || busy || loading || saving}
          ariaLabel={t("pcConnMsgEnable")}
          onCheckedChange={setEnabled}
        />
      </div>

      <p className="text-micro text-[var(--text-secondary)] leading-relaxed">
        {t("pcConnMsgDesc")}
      </p>

      {!loading && !binding && connection.status === "ready" && (
        <Banner tone="warning">{t("pcConnMsgUnboundHint")}</Banner>
      )}

      <div className="bs-plugin-conn-field">
        <label
          htmlFor={`msg-bot-${connection.id}`}
          className="text-micro text-[var(--text-secondary)]"
        >
          {t("pcConnMsgBotLabel")}
        </label>
        <Select
          id={`msg-bot-${connection.id}`}
          aria-label={t("pcConnMsgBotLabel")}
          className="w-full"
          value={botId}
          disabled={disabled || busy || loading || saving}
          options={botOptions}
          onValueChange={setBotId}
        />
        {activeBots.length === 0 && (
          <p className="text-micro text-[var(--text-tertiary)]">
            {t("pcConnMsgNoActiveBots")}
          </p>
        )}
      </div>

      {replyWindowHours !== null && (
        <div className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-micro font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
              <Bell className="w-3.5 h-3.5" strokeWidth={1.75} />
              {t("pcConnMsgReminderEnable")}
            </span>
            <Switch
              size="sm"
              checked={reminderEnabled}
              disabled={disabled || busy || loading || saving}
              ariaLabel={t("pcConnMsgReminderEnable")}
              onCheckedChange={setReminderEnabled}
            />
          </div>
          <p className="text-micro text-[var(--text-secondary)] leading-relaxed">
            {t("pcConnMsgReminderDesc").replace("{hours}", String(replyWindowHours))}
          </p>
          <div className="bs-plugin-conn-field">
            <label
              htmlFor={`msg-reminder-time-${connection.id}`}
              className="text-micro text-[var(--text-secondary)]"
            >
              {t("pcConnMsgReminderTime")}
            </label>
            <input
              id={`msg-reminder-time-${connection.id}`}
              type="time"
              aria-label={t("pcConnMsgReminderTime")}
              className="bs-plugin-conn-input max-w-[160px]"
              disabled={disabled || busy || loading || saving || !reminderEnabled}
              value={reminderTime}
              onChange={(e) => setReminderTime(e.target.value)}
            />
          </div>
        </div>
      )}

      <div className="flex items-center gap-2">
        <Button
          size="xs"
          variant="primary"
          loading={saving}
          disabled={disabled || busy || loading || !botId || !dirty || !timeValid}
          onClick={() => void handleSave()}
        >
          {t("pcConnMsgSave")}
        </Button>
        {binding && api?.deletePluginMessagingBinding && (
          <Button
            size="xs"
            variant="ghost"
            leftIcon={<Unlink strokeWidth={1.75} />}
            disabled={disabled || busy || loading || saving}
            onClick={() => void handleUnbind()}
          >
            {t("pcConnMsgUnbind")}
          </Button>
        )}
      </div>

      {binding && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-micro text-[var(--text-tertiary)]">
          <dt>{t("pcConnMsgLastInbound")}</dt>
          <dd>{lastInboundLabel ?? t("pcConnMsgNever")}</dd>
          {replyWindowHours !== null && lastReminderLabel && (
            <>
              <dt>{t("pcConnMsgLastReminder")}</dt>
              <dd>
                {lastReminderLabel}
                {reminderOutcomeSuffix}
              </dd>
            </>
          )}
          {typeof diag?.knownPeers === "number" && diag.knownPeers > 0 && (
            <>
              <dt>{t("pcConnMsgKnownPeers")}</dt>
              <dd className="tabular-nums">{diag.knownPeers}</dd>
            </>
          )}
        </dl>
      )}
      {toastPortal}
    </div>
  );
}
