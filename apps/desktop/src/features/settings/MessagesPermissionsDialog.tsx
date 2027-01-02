import { useCallback, useEffect, useState } from "react";
import { Check, MessageCircle } from "lucide-react";
import { Button, Modal } from "../../components/ui";
import {
  hostBridge,
  type HostMessagesGrantState,
  type HostMessagesPermissionsView,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

type MessagesGrantKey = "fullDiskAccess" | "automation" | "contacts";

interface GrantRowSpec {
  key: MessagesGrantKey;
  labelZh: string;
  labelEn: string;
  descZh: string;
  descEn: string;
  deniedZh: string;
  deniedEn: string;
}

const GRANT_ROWS: GrantRowSpec[] = [
  {
    key: "fullDiskAccess",
    labelZh: "完全磁盘访问权限",
    labelEn: "Full Disk Access",
    descZh: "以只读方式检索本机信息历史和附件",
    descEn: "Read-only access to search your Messages history and attachments",
    deniedZh: "请在「系统设置 → 隐私与安全性 → 完全磁盘访问权限」中启用 BotSeat",
    deniedEn:
      "Open Privacy & Security → Full Disk Access in macOS System Settings and turn on BotSeat.",
  },
  {
    key: "automation",
    labelZh: "自动化控制「信息」",
    labelEn: "Automation for Messages",
    descZh: "在您批准后通过 macOS「信息」发送短信或 iMessage",
    descEn: "Send texts through macOS Messages after your approval",
    deniedZh: "macOS 已阻止自动化访问。请在「隐私与安全性 → 自动化」中打开 BotSeat 下的「信息」",
    deniedEn:
      "Automation permission for Messages is currently blocked. Enable Messages beneath BotSeat inside System Settings (Privacy & Security → Automation).",
  },
  {
    key: "contacts",
    labelZh: "通讯录",
    labelEn: "Contacts",
    descZh: "按姓名查找联系人手机号和邮箱，并为聊天记录显示联系人姓名",
    descEn: "Find people by name and show contact names alongside phone numbers",
    deniedZh: "macOS 已阻止通讯录访问。请在「隐私与安全性 → 通讯录」中启用 BotSeat",
    deniedEn:
      "Contacts access is currently denied. Enable BotSeat inside System Settings (Privacy & Security → Contacts).",
  },
];

function resolveGrantState(
  perms: HostMessagesPermissionsView,
  key: MessagesGrantKey,
): HostMessagesGrantState {
  if (key === "fullDiskAccess") {
    return perms.fullDiskAccess ? "granted" : "denied";
  }
  return perms[key];
}

export function listMissingMessagesGrants(
  perms: HostMessagesPermissionsView | null | undefined,
  locale: Locale,
): string[] {
  if (!perms) return [];
  const missing: string[] = [];
  for (const row of GRANT_ROWS) {
    if (resolveGrantState(perms, row.key) !== "granted") {
      missing.push(locale === "zh-CN" ? row.labelZh : row.labelEn);
    }
  }
  return missing;
}

export interface MessagesPermissionsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locale: Locale;
  initialPermissions?: HostMessagesPermissionsView | null;
  onPermissionsChange?: (next: HostMessagesPermissionsView) => void;
}

/**
 * Interactive macOS permissions dialog for Full Disk Access, Messages Automation, and Contacts.
 * Passive checks never trigger OS prompts; only clicking Allow triggers a consent prompt or opens
 * the corresponding macOS System Settings pane.
 */
export function MessagesPermissionsDialog({
  open,
  onOpenChange,
  locale,
  initialPermissions = null,
  onPermissionsChange,
}: MessagesPermissionsDialogProps) {
  const isZh = locale === "zh-CN";
  const [permissions, setPermissions] = useState<HostMessagesPermissionsView | null>(
    initialPermissions,
  );
  const [pendingKey, setPendingKey] = useState<MessagesGrantKey | null>(null);
  const [errors, setErrors] = useState<Partial<Record<MessagesGrantKey, string>>>({});

  const applyPermissions = useCallback(
    (next: HostMessagesPermissionsView | null) => {
      if (!next) return;
      setPermissions(next);
      onPermissionsChange?.(next);
    },
    [onPermissionsChange],
  );

  const refresh = useCallback(() => {
    void hostBridge
      .getHostMessagesPermissions?.()
      .then(applyPermissions)
      .catch(() => {});
  }, [applyPermissions]);

  useEffect(() => {
    if (initialPermissions) {
      setPermissions(initialPermissions);
    }
  }, [initialPermissions]);

  useEffect(() => {
    if (!open) return;
    refresh();
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        refresh();
      }
    };
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [open, refresh]);

  const handleRequest = async (key: MessagesGrantKey) => {
    setPendingKey(key);
    setErrors((prev) => ({ ...prev, [key]: undefined }));
    try {
      const before = permissions;
      const next = await hostBridge.requestHostMessagesPermission?.(key);
      if (next) {
        applyPermissions(next);
        if (
          key !== "fullDiskAccess" &&
          before &&
          resolveGrantState(before, key) !== "denied" &&
          resolveGrantState(before, key) === resolveGrantState(next, key) &&
          resolveGrantState(next, key) !== "granted"
        ) {
          setErrors((prev) => ({
            ...prev,
            [key]:
              key === "automation"
                ? isZh
                  ? "macOS 未弹出授权框，请先打开「信息」应用后再试。"
                  : "No system consent prompt appeared. Launch the Messages app first and retry."
                : isZh
                  ? "macOS 未弹出授权框，请重试或前往系统设置授权。"
                  : "No system consent prompt appeared. Retry or enable access directly in System Settings.",
          }));
        }
      }
    } catch {
      setErrors((prev) => ({
        ...prev,
        [key]: isZh ? "授权请求失败，请重试。" : "Could not request permission. Try again.",
      }));
    } finally {
      setPendingKey(null);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      title={isZh ? "允许 BotSeat 使用「信息」" : "Messages Permissions for BotSeat"}
      footer={
        <Button variant="secondary" size="sm" onClick={() => onOpenChange(false)}>
          {isZh ? "完成" : "Done"}
        </Button>
      }
    >
      <div className="space-y-3" data-testid="messages-permissions-dialog">
        <div className="flex items-start gap-2.5 text-body-sm text-[var(--text-secondary)]">
          <MessageCircle
            className="w-5 h-5 shrink-0 text-[var(--status-success-dot)] mt-0.5"
            strokeWidth={2}
            aria-hidden
          />
          <p>
            {isZh
              ? "BotSeat 需要以下 macOS 权限，才能在您要求时检索信息、查找通讯录并经您确认后发送消息。"
              : "Grant these macOS permissions so BotSeat can look up your conversations, match people in Contacts, and deliver messages you approve."}
          </p>
        </div>

        <div className="divide-y divide-[var(--border-hairline)]">
          {GRANT_ROWS.map((row) => {
            const state = permissions ? resolveGrantState(permissions, row.key) : null;
            const errText = errors[row.key];
            const desc =
              errText ??
              (state === "denied"
                ? isZh
                  ? row.deniedZh
                  : row.deniedEn
                : isZh
                  ? row.descZh
                  : row.descEn);
            const label = isZh ? row.labelZh : row.labelEn;

            return (
              <div
                key={row.key}
                className="flex items-center justify-between gap-3 py-3 first:pt-1 last:pb-1"
              >
                <div className="min-w-0 flex-1">
                  <div className="text-body-sm font-medium text-[var(--text-primary)]">{label}</div>
                  <div
                    className={`text-caption mt-0.5 ${
                      errText
                        ? "text-[var(--status-danger-fg)]"
                        : "text-[var(--text-secondary)]"
                    }`}
                    role={errText ? "alert" : undefined}
                  >
                    {desc}
                  </div>
                </div>
                {state === "granted" ? (
                  <span className="inline-flex items-center gap-1 text-caption text-[var(--status-success-fg)] shrink-0">
                    <Check className="w-3.5 h-3.5" strokeWidth={2.25} aria-hidden />
                    {isZh ? "已允许" : "Done"}
                  </span>
                ) : (
                  <Button
                    variant="primary"
                    size="xs"
                    loading={pendingKey === row.key}
                    disabled={!permissions || pendingKey !== null}
                    onClick={() => void handleRequest(row.key)}
                    data-testid={`messages-perm-btn-${row.key}`}
                  >
                    {state === "denied"
                      ? isZh
                        ? "打开系统设置"
                        : "Open System Settings"
                      : isZh
                        ? "允许"
                        : "Allow"}
                  </Button>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </Modal>
  );
}
