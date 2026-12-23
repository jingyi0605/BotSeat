import { useState } from "react";
import {
  Check,
  CheckCircle2,
  FormInput,
  HelpCircle,
  KeyRound,
  MapPin,
  Monitor,
  Pencil,
  ShieldAlert,
} from "lucide-react";
import { Badge, Button, Card, Input, PasswordInput, Textarea } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { ChatInteractiveCard } from "../../lib/types";

export interface SecretSubmissionPayload {
  name: string;
  value: string;
  botId?: string | null;
  protected?: boolean;
}

export interface ChatCardRendererProps {
  card: ChatInteractiveCard;
  locale?: Locale;
  disabled?: boolean;
  onAction: (action: Record<string, unknown>) => Promise<void>;
  onSubmitSecret?: (payload: SecretSubmissionPayload) => Promise<void>;
  onActOnPluginWrite?: (
    action: "approve_once" | "approve_always" | "deny",
    approvalId: string,
  ) => Promise<void>;
}

/**
 * Renders all 6 BotSeat conversational interactive card types:
 * question, user_form, secret_input (transmits value over dedicated `/secret` endpoint,
 * wipes plaintext immediately), location_card, computer_handoff, and external_draft
 * (risk-based approval with inline draft editing).
 */
export function ChatCardRenderer({
  card,
  locale = "zh-CN",
  disabled = false,
  onAction,
  onSubmitSecret,
  onActOnPluginWrite,
}: ChatCardRendererProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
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
  const [editingDraft, setEditingDraft] = useState(false);
  const [draftPreview, setDraftPreview] = useState(
    card.kind === "external_draft" ? card.preview : "",
  );

  const runAction = async (payload: Record<string, unknown>) => {
    setBusy(true);
    try {
      await onAction(payload);
    } finally {
      setBusy(false);
    }
  };

  const handleSecretSubmit = async () => {
    if (card.kind !== "secret_input" || !secretValue.trim()) return;
    setBusy(true);
    try {
      const valueToSend = secretValue;
      if (onSubmitSecret) {
        await onSubmitSecret({
          name: card.secretName,
          value: valueToSend,
          botId: card.botId ?? null,
          protected: card.protected ?? true,
        });
      } else {
        await onAction({
          secretName: card.secretName,
          secretSubmitted: true,
        });
      }
      // Security invariant: wipe plaintext from component state immediately after transfer
      setSecretValue("");
    } finally {
      setBusy(false);
    }
  };

  if (card.kind === "external_draft") {
    const titleText = t("cardDraftTitleSuffix")
      ? `${t("cardDraftTitlePrefix")} ${card.channelLabel} ${t("cardDraftTitleSuffix")}`
      : `${t("cardDraftTitlePrefix")} ${card.channelLabel}`;

    return (
      <Card accentStripe="warning" className="p-4 space-y-3" data-testid="card-external-draft">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <span className="bs-card-icon" data-tone="warning">
              <ShieldAlert strokeWidth={1.75} />
            </span>
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)]">{titleText}</div>
              <div className="text-caption text-[var(--text-secondary)] font-mono">
                {card.toolName} · {t("cardDraftSubtitle")}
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
              ? t("cardDraftPending")
              : card.status === "approved_once"
                ? t("cardDraftApprovedOnce")
                : card.status === "approved_always"
                  ? t("cardDraftApprovedAlways")
                  : t("cardDraftRejected")}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm space-y-1.5">
          <div className="flex gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">{t("cardDraftRecipients")}</span>
            <span className="text-[var(--text-primary)] font-medium">{card.recipients}</span>
          </div>
          <div className="flex gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">{t("cardDraftPreview")}</span>
            {editingDraft ? (
              <div className="flex-1 space-y-2">
                <Textarea
                  value={draftPreview}
                  onChange={(e) => setDraftPreview(e.target.value)}
                />
                <div className="flex items-center gap-2">
                  <Button
                    variant="primary"
                    size="xs"
                    loading={busy}
                    disabled={disabled || !draftPreview.trim()}
                    onClick={() => {
                      void runAction({ editedPreview: draftPreview.trim() }).then(() =>
                        setEditingDraft(false),
                      );
                    }}
                  >
                    {t("cardDraftSaveEditBtn")}
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      setDraftPreview(card.preview);
                      setEditingDraft(false);
                    }}
                  >
                    {t("cancel")}
                  </Button>
                </div>
              </div>
            ) : (
              <span className="text-[var(--text-secondary)]">{card.preview}</span>
            )}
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
                onClick={() => void runAction({ decision: "approved_once", editedPreview: draftPreview })}
              >
                {t("cardDraftApproveOnceBtn")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={busy || disabled}
                onClick={() =>
                  void runAction({ decision: "approved_always", editedPreview: draftPreview })
                }
              >
                {t("cardDraftApproveAlwaysBtn")}
              </Button>
              {!editingDraft && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={busy || disabled}
                  leftIcon={<Pencil strokeWidth={1.75} />}
                  onClick={() => {
                    setDraftPreview(card.preview);
                    setEditingDraft(true);
                  }}
                >
                  {t("cardDraftEditBtn")}
                </Button>
              )}
              <Button
                variant="danger"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runAction({ decision: "rejected" })}
              >
                {t("cardDraftRejectBtn")}
              </Button>
            </div>
            <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
              {t("cardDraftPausedPrefix")} {card.pausedSteps} {t("cardDraftPausedSuffix")}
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
            {card.status === "pending"
              ? t("cardQuestionPending")
              : card.status === "answered"
                ? t("cardQuestionAnswered")
                : t("cardQuestionDismissed")}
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
                {t("cardQuestionConfirmBtn")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runAction({ dismiss: true })}
              >
                {t("cardQuestionDismissBtn")}
              </Button>
            </div>
          </>
        ) : (
          <div className="text-body-sm text-[var(--text-secondary)]">
            {card.answer ? `${t("cardQuestionChoicePrefix")}${card.answer}` : t("cardQuestionDismissedText")}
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
            {card.status === "submitted" ? t("cardFormSubmitted") : t("cardFormPending")}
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
            {t("cardFormSubmitBtn")}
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
            {card.status === "submitted" ? t("cardSecretSubmitted") : t("cardSecretPending")}
          </Badge>
        </div>

        {card.status === "pending" ? (
          <div className="flex flex-col sm:flex-row items-end gap-2">
            <PasswordInput
              label={card.fieldLabel}
              placeholder={t("cardSecretPlaceholder")}
              value={secretValue}
              disabled={disabled}
              onChange={(e) => setSecretValue(e.target.value)}
            />
            <Button
              variant="primary"
              size="md"
              loading={busy}
              disabled={disabled || !secretValue.trim()}
              onClick={() => void handleSecretSubmit()}
            >
              {t("cardSecretSubmitBtn")}
            </Button>
          </div>
        ) : (
          <div className="flex items-center gap-2 text-body-sm text-[var(--status-success-fg)]">
            <CheckCircle2 className="w-4 h-4 shrink-0" strokeWidth={1.75} />
            <span>{card.redactedReceipt || t("cardSecretDefaultReceipt")}</span>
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
            {card.status === "resumed" ? t("cardHandoffResumed") : t("cardHandoffWaiting")}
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
            {t("cardHandoffResumeBtn")}
          </Button>
        )}
      </Card>
    );
  }

  if (card.kind === "plugin_tool_write") {
    const isPending = card.cardState === "pending";
    const statusTone =
      card.cardState === "approved"
        ? "success"
        : card.cardState === "rejected" || card.cardState === "failed"
          ? "danger"
          : "warning";
    const statusLabel =
      card.cardState === "approved"
        ? t("cardPluginWriteApproved")
        : card.cardState === "rejected"
          ? t("cardPluginWriteRejected")
          : card.cardState === "failed"
            ? t("cardPluginWriteFailed")
            : t("cardPluginWritePending");

    const handleWriteDecision = async (action: "approve_once" | "approve_always" | "deny") => {
      if (!card.approvalId || !onActOnPluginWrite) return;
      setBusy(true);
      try {
        await onActOnPluginWrite(action, card.approvalId);
      } finally {
        setBusy(false);
      }
    };

    return (
      <Card accentStripe={statusTone} className="p-4 space-y-3" data-testid="card-plugin-tool-write">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone={statusTone}>
              <ShieldAlert strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)]">
                {card.isStorageWrite
                  ? t("cardPluginWriteStorageTitle")
                  : t("cardPluginWriteGenericTitle")}
              </div>
              <div className="text-caption text-[var(--text-secondary)]">
                {card.storageSummary || `${card.pluginKey ? `${card.pluginKey}:` : ""}${card.toolName}`}
              </div>
            </div>
          </div>
          <Badge tone={statusTone} dot>
            {statusLabel}
          </Badge>
        </div>

        {card.argumentsPreview && (
          <pre className="px-3 py-2 rounded-[var(--radius-sm)] bg-[var(--code-block-bg)] font-mono text-caption text-[var(--text-secondary)] overflow-x-auto max-h-40 whitespace-pre-wrap break-all">
            {card.argumentsPreview}
          </pre>
        )}

        {isPending && card.approvalId && (
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={disabled || !onActOnPluginWrite}
              onClick={() => void handleWriteDecision("approve_once")}
            >
              {t("cardPluginWriteApproveOnce")}
            </Button>
            {card.isStorageWrite && (
              <Button
                variant="secondary"
                size="sm"
                loading={busy}
                disabled={disabled || !onActOnPluginWrite}
                onClick={() => void handleWriteDecision("approve_always")}
              >
                {t("cardPluginWriteApproveAlwaysStorage")}
              </Button>
            )}
            <Button
              variant="ghost"
              size="sm"
              loading={busy}
              disabled={disabled || !onActOnPluginWrite}
              onClick={() => void handleWriteDecision("deny")}
            >
              {t("cardPluginWriteDeny")}
            </Button>
          </div>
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
