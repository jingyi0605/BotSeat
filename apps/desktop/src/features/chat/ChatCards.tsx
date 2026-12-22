import { useState } from "react";
import {
  Check,
  CheckCircle2,
  FormInput,
  HelpCircle,
  KeyRound,
  MapPin,
  Monitor,
  ShieldAlert,
} from "lucide-react";
import { Badge, Button, Card, Input, PasswordInput } from "../../components/ui";
import type { ChatInteractiveCard } from "../../lib/types";

export interface ChatCardRendererProps {
  card: ChatInteractiveCard;
  disabled?: boolean;
  onAction: (action: Record<string, unknown>) => Promise<void>;
}

/**
 * Renders all 6 BotSeat conversational interactive card types:
 * question, user_form, secret_input (plaintext never kept in history),
 * location_card, computer_handoff, and external_draft (risk-based approval).
 */
export function ChatCardRenderer({ card, disabled = false, onAction }: ChatCardRendererProps) {
  const [busy, setBusy] = useState(false);
  const [selectedOption, setSelectedOption] = useState<string>(
    card.kind === "question" ? card.options[0] ?? "" : "",
  );
  const [formValues, setFormValues] = useState<Record<string, string>>(() =>
    card.kind === "user_form"
      ? Object.fromEntries(card.fields.map((f) => [f.key, f.value]))
      : {},
  );
  const [secretValue, setSecretValue] = useState("");

  const runAction = async (payload: Record<string, unknown>) => {
    setBusy(true);
    try {
      await onAction(payload);
      if (card.kind === "secret_input") {
        setSecretValue(""); // Wipe plaintext from component state immediately
      }
    } finally {
      setBusy(false);
    }
  };

  if (card.kind === "external_draft") {
    return (
      <Card accentStripe="warning" className="p-4 space-y-3" data-testid="card-external-draft">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <span className="bs-card-icon" data-tone="warning">
              <ShieldAlert strokeWidth={1.75} />
            </span>
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)]">
                即将通过 {card.channelLabel} 发送外部消息
              </div>
              <div className="text-caption text-[var(--text-secondary)] font-mono">
                {card.toolName} · 外部发送需你确认
              </div>
            </div>
          </div>
          <Badge
            tone={
              card.status === "pending"
                ? "warning"
                : card.status === "rejected"
                  ? "danger"
                  : "success"
            }
            dot
          >
            {card.status === "pending"
              ? "待你审批"
              : card.status === "approved_once"
                ? "已本次允许"
                : card.status === "approved_always"
                  ? "已记住自动允许"
                  : "已拒绝"}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm space-y-1.5">
          <div className="flex gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">收件对象</span>
            <span className="text-[var(--text-primary)] font-medium">{card.recipients}</span>
          </div>
          <div className="flex gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">内容预览</span>
            <span className="text-[var(--text-secondary)]">{card.preview}</span>
          </div>
        </div>

        {card.status === "pending" && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled}
                leftIcon={<Check strokeWidth={2} />}
                onClick={() => void runAction({ decision: "approved_once" })}
              >
                仅本次允许
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runAction({ decision: "approved_always" })}
              >
                以后自动允许此工具
              </Button>
              <Button
                variant="danger"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runAction({ decision: "rejected" })}
              >
                拒绝
              </Button>
            </div>
            <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
              已暂停 {card.pausedSteps} 个后续步骤
            </span>
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "question") {
    return (
      <Card accentStripe="info" className="p-4 space-y-3" data-testid="card-question">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="info">
              <HelpCircle strokeWidth={1.75} />
            </span>
            <div className="text-h3 text-[var(--text-primary)]">{card.prompt}</div>
          </div>
          <Badge tone={card.status === "pending" ? "info" : "success"} dot>
            {card.status === "pending" ? "待回答" : card.status === "answered" ? "已回答" : "已忽略"}
          </Badge>
        </div>

        {card.status === "pending" ? (
          <>
            <div className="flex flex-wrap gap-2">
              {card.options.map((opt) => (
                <button
                  key={opt}
                  type="button"
                  onClick={() => setSelectedOption(opt)}
                  className={`px-3 py-1.5 rounded-full text-body-sm border transition-colors cursor-pointer ${
                    selectedOption === opt
                      ? "bg-[var(--accent)] text-[var(--accent-fg)] border-transparent"
                      : "bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
                  }`}
                >
                  {opt}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled || !selectedOption}
                onClick={() => void runAction({ answer: selectedOption })}
              >
                确认回答
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runAction({ dismiss: true })}
              >
                忽略
              </Button>
            </div>
          </>
        ) : (
          <div className="text-body-sm text-[var(--text-secondary)]">
            {card.answer ? `你的选择：${card.answer}` : "已忽略该提问"}
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "user_form") {
    return (
      <Card accentStripe="accent" className="p-4 space-y-3" data-testid="card-user-form">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <span className="bs-card-icon" data-tone="accent">
              <FormInput strokeWidth={1.75} />
            </span>
            <div className="text-h3 text-[var(--text-primary)]">{card.title}</div>
          </div>
          <Badge tone={card.status === "submitted" ? "success" : "neutral"} dot>
            {card.status === "submitted" ? "已提交" : "待确认预填"}
          </Badge>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          {card.fields.map((field) => (
            <Input
              key={field.key}
              label={field.label}
              value={formValues[field.key] ?? ""}
              disabled={card.status === "submitted" || disabled}
              onChange={(e) =>
                setFormValues((prev) => ({ ...prev, [field.key]: e.target.value }))
              }
            />
          ))}
        </div>

        {card.status === "pending" && (
          <Button
            variant="primary"
            size="sm"
            loading={busy}
            disabled={disabled}
            onClick={() => void runAction({ values: formValues })}
          >
            提交表单
          </Button>
        )}
      </Card>
    );
  }

  if (card.kind === "secret_input") {
    return (
      <Card accentStripe="danger" className="p-4 space-y-3" data-testid="card-secret-input">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="danger">
              <KeyRound strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)]">{card.title}</div>
              <div className="text-caption text-[var(--text-secondary)]">{card.hint}</div>
            </div>
          </div>
          <Badge tone={card.status === "submitted" ? "success" : "danger"} dot>
            {card.status === "submitted" ? "已加密直交" : "密文通道"}
          </Badge>
        </div>

        {card.status === "pending" ? (
          <div className="flex flex-col sm:flex-row items-end gap-2">
            <PasswordInput
              label={card.fieldLabel}
              placeholder="输入敏感令牌或密码（不落聊天记录）"
              value={secretValue}
              disabled={disabled}
              onChange={(e) => setSecretValue(e.target.value)}
            />
            <Button
              variant="primary"
              size="md"
              loading={busy}
              disabled={disabled || !secretValue.trim()}
              onClick={() => void runAction({ secretSubmitted: true })}
            >
              安全提交
            </Button>
          </div>
        ) : (
          <div className="flex items-center gap-2 text-body-sm text-[var(--status-success-fg)]">
            <CheckCircle2 className="w-4 h-4 shrink-0" strokeWidth={1.75} />
            <span>{card.redactedReceipt || "凭据已安全直交（历史无明文）"}</span>
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "computer_handoff") {
    return (
      <Card accentStripe="warning" className="p-4 space-y-3" data-testid="card-computer-handoff">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="warning">
              <Monitor strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)]">{card.title}</div>
              <div className="text-caption text-[var(--text-secondary)]">{card.reason}</div>
            </div>
          </div>
          <Badge tone={card.status === "resumed" ? "success" : "warning"} dot>
            {card.status === "resumed" ? "已交回继续" : "等待人工登录"}
          </Badge>
        </div>

        <div className="px-3 py-2 rounded-[var(--radius-sm)] bg-[var(--code-block-bg)] font-mono text-caption text-[var(--text-secondary)] truncate">
          {card.targetUrl}
        </div>

        {card.status === "waiting_human" && (
          <Button
            variant="primary"
            size="sm"
            loading={busy}
            disabled={disabled}
            onClick={() => void runAction({ resumed: true })}
          >
            我已完成登录，交回 Bot 继续
          </Button>
        )}
      </Card>
    );
  }

  // Location / Map card
  return (
    <Card accentStripe="info" className="p-4 space-y-2.5" data-testid="card-location">
      <div className="flex items-start justify-between gap-2">
        <div className="flex items-start gap-2.5">
          <span className="bs-card-icon" data-tone="info">
            <MapPin strokeWidth={1.75} />
          </span>
          <div>
            <div className="text-h3 text-[var(--text-primary)]">{card.placeName}</div>
            <div className="text-caption text-[var(--text-secondary)]">{card.address}</div>
          </div>
        </div>
        <Badge tone="neutral" size="sm">
          {card.latitude.toFixed(4)}, {card.longitude.toFixed(4)}
        </Badge>
      </div>
    </Card>
  );
}
