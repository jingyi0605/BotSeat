import { useCallback, useEffect, useRef, useState } from "react";
import { Bell, Send } from "lucide-react";
import { Banner, Button, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  PluginNotificationCategory,
  PluginNotificationMessageLevel,
  PluginNotificationSubscription,
} from "../../lib/types";

const ALL_NOTIFICATION_CATEGORIES: readonly PluginNotificationCategory[] = [
  "action",
  "result",
  "todo",
  "message",
];

export interface NotificationBlockProps {
  api: WorkspaceApi | null;
  connectionId: string;
  configured: boolean;
  /** Whether the server supports `/notifications/test` for this plugin (true for `*-notify`). */
  supportsTest?: boolean;
  locale: Locale;
  disabled?: boolean;
  busy?: boolean;
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
}

const DEFAULT_SUB: PluginNotificationSubscription = {
  enabled: false,
  categories: ["action", "result"],
  messageLevel: "final_only",
  lastSuccessAt: null,
  lastError: null,
};

/**
 * Outbound push channel subscription toggle & test notification trigger (Spec 010.1 Req 5).
 */
export function NotificationBlock({
  api,
  connectionId,
  configured,
  supportsTest = true,
  locale,
  disabled = false,
  busy = false,
  run,
}: NotificationBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const [sub, setSub] = useState<PluginNotificationSubscription>(DEFAULT_SUB);
  const [loading, setLoading] = useState(true);
  const [sendingTest, setSendingTest] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "success" | "danger" | "info"; text: string } | null>(
    null,
  );
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!api?.getPluginNotificationSubscription) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    void api
      .getPluginNotificationSubscription(connectionId)
      .then((loaded) => {
        if (!cancelled && mountedRef.current) {
          setSub(loaded);
          setLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled && mountedRef.current) {
          setSub(DEFAULT_SUB);
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [api, connectionId]);

  const saveSubscription = async (nextSub: PluginNotificationSubscription) => {
    if (!api?.updatePluginNotificationSubscription || disabled || busy) return;
    setFeedback(null);
    const previous = sub;
    setSub(nextSub);
    await run(connectionId, async () => {
      try {
        const saved = await api.updatePluginNotificationSubscription!(connectionId, nextSub);
        if (!mountedRef.current) return;
        setSub(saved);
        setFeedback({ tone: "info", text: t("pcConnNotifSaved") });
      } catch (err) {
        if (mountedRef.current) {
          setSub(previous);
          setFeedback({ tone: "danger", text: err instanceof Error ? err.message : String(err) });
        }
      }
    });
  };

  const handleToggle = (nextEnabled: boolean) => {
    void saveSubscription({ ...sub, enabled: nextEnabled });
  };

  const handleCategoryToggle = (category: PluginNotificationCategory, checked: boolean) => {
    const nextCategories = checked
      ? Array.from(new Set([...sub.categories, category]))
      : sub.categories.filter((c) => c !== category);
    if (nextCategories.length === 0) return;
    void saveSubscription({ ...sub, categories: nextCategories });
  };

  const handleMessageLevelChange = (nextLevel: PluginNotificationMessageLevel) => {
    void saveSubscription({ ...sub, messageLevel: nextLevel });
  };

  const handleSendTest = async () => {
    if (!api?.testPluginNotification || disabled || busy || !configured) return;
    setSendingTest(true);
    setFeedback(null);
    try {
      const outcome = await run(connectionId, () => api.testPluginNotification!(connectionId));
      if (!mountedRef.current) return;
      if (outcome.sent) {
        setFeedback({ tone: "success", text: t("pcConnNotifTestOk") });
      } else {
        setFeedback({
          tone: "danger",
          text: outcome.error || t("pcConnNotifTestFailed"),
        });
      }
    } catch (err) {
      if (mountedRef.current) {
        setFeedback({ tone: "danger", text: err instanceof Error ? err.message : String(err) });
      }
    } finally {
      if (mountedRef.current) setSendingTest(false);
    }
  };

  return (
    <div className="bs-plugin-conn-block" data-testid={`notification-block-${connectionId}`}>
      <div className="flex items-center justify-between gap-2">
        <span className="text-caption font-medium text-[var(--text-primary)] inline-flex items-center gap-1.5">
          <Bell className="w-3.5 h-3.5" strokeWidth={1.75} />
          {t("pcConnNotifTitle")}
        </span>
        <Switch
          size="sm"
          checked={sub.enabled}
          disabled={disabled || busy || loading}
          ariaLabel={t("pcConnNotifEnable")}
          onCheckedChange={(checked) => void handleToggle(checked)}
        />
      </div>

      <p className="text-micro text-[var(--text-secondary)] leading-relaxed">
        {t("pcConnNotifCategoriesDesc")}
      </p>

      <div className="space-y-1.5" role="group" aria-label={locale === "zh-CN" ? "通知类别" : "Notification categories"}>
        {ALL_NOTIFICATION_CATEGORIES.map((category) => {
          const checked = sub.categories.includes(category);
          const categoryLabel =
            locale === "zh-CN"
              ? category === "action"
                ? "需要我处理的事项（action）"
                : category === "result"
                  ? "任务结果（result）"
                  : category === "todo"
                    ? "待办提醒（todo）"
                    : "机器人对话消息（message）"
              : category === "action"
                ? "Things I need to handle (action)"
                : category === "result"
                  ? "Outcome results (result)"
                  : category === "todo"
                    ? "To-do reminders (todo)"
                    : "Bot chat messages (message)";
          return (
            <label
              key={category}
              className="flex items-center gap-2 text-micro text-[var(--text-secondary)]"
            >
              <input
                type="checkbox"
                checked={checked}
                disabled={disabled || busy || loading || (checked && sub.categories.length <= 1)}
                onChange={(e) => handleCategoryToggle(category, e.target.checked)}
              />
              <span>{categoryLabel}</span>
            </label>
          );
        })}
      </div>

      {sub.categories.includes("message") && (
        <div className="bs-plugin-conn-field">
          <label
            htmlFor={`notif-level-${connectionId}`}
            className="text-micro text-[var(--text-secondary)]"
          >
            {locale === "zh-CN" ? "机器人消息推送级别" : "Bot message level"}
          </label>
          <Select
            id={`notif-level-${connectionId}`}
            aria-label={locale === "zh-CN" ? "机器人消息推送级别" : "Bot message level"}
            className="w-full"
            value={sub.messageLevel}
            disabled={disabled || busy || loading}
            options={[
              {
                value: "final_only",
                label: locale === "zh-CN" ? "仅最终结论" : "Only final conclusions",
              },
              {
                value: "all",
                label: locale === "zh-CN" ? "每条消息" : "Every message",
              },
            ]}
            onValueChange={(next) =>
              handleMessageLevelChange(next === "all" ? "all" : "final_only")
            }
          />
        </div>
      )}

      {(sub.lastSuccessAt || sub.lastError) && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-micro text-[var(--text-tertiary)]">
          {sub.lastSuccessAt && (
            <>
              <dt>{locale === "zh-CN" ? "最近成功送达" : "Last successful delivery"}</dt>
              <dd>{new Date(sub.lastSuccessAt).toLocaleString(locale)}</dd>
            </>
          )}
          {sub.lastError && (
            <>
              <dt>{locale === "zh-CN" ? "最近错误" : "Last error"}</dt>
              <dd className="break-words text-[var(--status-danger-fg)]">{sub.lastError}</dd>
            </>
          )}
        </dl>
      )}

      {supportsTest && !configured && (
        <p className="text-micro text-[var(--status-warning-fg)]">
          {t("pcConnNotifTestNeedConfig")}
        </p>
      )}

      {supportsTest && (
        <div className="flex items-center justify-between gap-2">
          <Button
            size="xs"
            variant="secondary"
            leftIcon={<Send strokeWidth={1.75} />}
            loading={sendingTest}
            disabled={disabled || busy || !configured}
            onClick={() => void handleSendTest()}
          >
            {t("pcConnNotifTestBtn")}
          </Button>
        </div>
      )}

      {feedback && (
        <Banner
          tone={feedback.tone}
          onDismiss={() => setFeedback(null)}
          dismissLabel={t("close")}
        >
          {feedback.text}
        </Banner>
      )}
    </div>
  );
}
