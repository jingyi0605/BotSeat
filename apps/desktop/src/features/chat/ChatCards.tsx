import { useEffect, useState } from "react";
import {
  AlertCircle,
  Check,
  CheckCircle2,
  Clock,
  FormInput,
  HelpCircle,
  KeyRound,
  MapPin,
  MessageCircle,
  Monitor,
  Paperclip,
  Pencil,
  RefreshCw,
  ShieldAlert,
} from "lucide-react";
import { Badge, Button, Card, Input, PasswordInput, Select, Textarea } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { translateRich, type RichMessageKey } from "../../i18n/rich";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  ChatInteractiveCard,
  ExternalDraftCardState,
  ExternalDraftContent,
} from "../../lib/types";
import { credentialLabels, formFieldLabel } from "./cardLabels";
import { SharedTemplateCard } from "./SharedTemplateCard";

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
  api?: WorkspaceApi | null;
  messageCreatedAt?: string;
  isEnterprise?: boolean;
  onAnswerQuestion?: (value: string | string[]) => Promise<void>;
  onDismissQuestion?: () => Promise<void>;
  onSubmitUserForm?: (values: Record<string, unknown>) => Promise<void>;
  onActOnExternalDraft?: (
    action: "save" | "send" | "cancel" | "refresh" | "approval",
    draft?: ExternalDraftContent,
  ) => Promise<void>;
  onActOnIMessageSend?: (
    action: "send" | "allow" | "cancel" | "refresh",
  ) => Promise<void>;
  onActOnPluginWrite?: (
    action: "approve_once" | "approve_always" | "deny",
    approvalId: string,
  ) => Promise<void>;
  onSubmitSecret?: (payload: SecretSubmissionPayload) => Promise<void>;
  onRefreshCard?: () => Promise<void>;
  onOpenBot?: (botId: string) => void;
  onRefreshWorkspace?: () => Promise<void> | void;
}

function getErrorStatus(err: unknown): number | null {
  if (err && typeof err === "object" && "status" in err) {
    const s = (err as { status?: unknown }).status;
    if (typeof s === "number") return s;
  }
  return null;
}

/**
 * Renders BotSeat conversational interactive cards (Spec 016 Tasks 6.1 & 6.2):
 * - `question`: single-select, multiSelect (`string[]`), free text, and dismiss
 * - `user_form`: typed fields (`text`, `textarea`, `select`, `checkbox`, masked `secret`),
 *   honest `pending_host_fill` receipt display, 409 conflict sync
 * - `secret_input`: transmits via dedicated `/secret` endpoint and wipes plaintext immediately
 * - `external_draft`: full draft editing (save-before-send), `cardState` state machine
 *   (`sending`/`unknown` refresh-only, zero resend; `sent`/`dismissed` terminal; no `approved_always`)
 */
export function ChatCardRenderer({
  card,
  locale = "zh-CN",
  disabled = false,
  api = null,
  messageCreatedAt,
  isEnterprise = false,
  onAnswerQuestion,
  onDismissQuestion,
  onSubmitUserForm,
  onActOnExternalDraft,
  onActOnIMessageSend,
  onActOnPluginWrite,
  onSubmitSecret,
  onRefreshCard,
  onOpenBot,
  onRefreshWorkspace,
}: ChatCardRendererProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tr = (key: RichMessageKey) => translateRich(locale, key);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ key: RichMessageKey; detail?: string } | null>(null);
  const errorText = error && [tr(error.key), error.detail].filter(Boolean).join(" ");

  // Question state (single, multi, or free-text)
  const [selectedOption, setSelectedOption] = useState<string>(
    card.kind === "question" ? (card.options[0] ?? "") : "",
  );
  const [selectedMulti, setSelectedMulti] = useState<string[]>([]);
  const [freeTextAnswer, setFreeTextAnswer] = useState("");

  // User form state
  const [formValues, setFormValues] = useState<Record<string, string | boolean>>(() =>
    card.kind === "user_form"
      ? Object.fromEntries(
          card.fields.map((f) => [
            f.id ?? f.key,
            f.type === "checkbox" ? f.value === "true" : f.value,
          ]),
        )
      : {},
  );

  useEffect(() => {
    if (card.kind === "user_form") {
      setFormValues(
        Object.fromEntries(
          card.fields.map((f) => [
            f.id ?? f.key,
            f.type === "checkbox" ? f.value === "true" : f.value,
          ]),
        ),
      );
    }
    setError(null);
  }, [card.cardId]);

  // Secret input state (plaintext wiped immediately on submit)
  const [secretValue, setSecretValue] = useState("");

  // External draft editing state
  const [editingDraft, setEditingDraft] = useState(false);
  const [draftTo, setDraftTo] = useState(
    card.kind === "external_draft"
      ? (card.draft?.to?.join(", ") ?? card.recipients)
      : "",
  );
  const [draftSubject, setDraftSubject] = useState(
    card.kind === "external_draft" ? (card.draft?.subject ?? "") : "",
  );
  const [draftBody, setDraftBody] = useState(
    card.kind === "external_draft" ? (card.draft?.body ?? card.preview) : "",
  );
  const [draftDirty, setDraftDirty] = useState(false);

  const runGuarded = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError({ key: "richRequestFailed", detail: err instanceof Error ? err.message : undefined });
    } finally {
      setBusy(false);
    }
  };

  if (card.kind === "imessage_send") {
    const isZh = locale === "zh-CN";
    const state = card.cardState;
    const isPending = state === "pending";
    const isSending = state === "sending";
    const isSent = state === "sent";
    const badgeTone = isSent
      ? "success"
      : state === "dismissed" || state === "unknown"
        ? "neutral"
        : state === "failed"
          ? "danger"
          : isSending
            ? "info"
            : "warning";
    const badgeLabel = isPending
      ? isZh
        ? "待发送确认"
        : "Pending approval"
      : isSending
        ? isZh
          ? "发送中…"
          : "Sending…"
        : isSent
          ? isZh
            ? "已发送"
            : "Sent"
          : state === "dismissed"
            ? isZh
              ? "已丢弃"
              : "Discarded"
            : state === "failed"
              ? isZh
                ? "未发送"
                : "Not sent"
              : isZh
                ? "结果未确认"
                : "Unconfirmed";

    const displayName = card.recipientName || card.recipientLabel;
    const firstLine =
      card.text
        .split("\n")
        .find((l) => l.trim())
        ?.trim() ?? "";

    if (!isPending && !isSending) {
      return (
        <Card
          accentStripe={isSent ? "success" : state === "failed" ? "danger" : undefined}
          className="p-4 space-y-2.5"
          data-testid="card-imessage-send"
          data-card-state={state}
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-body-sm font-medium text-[var(--text-primary)]">
              <MessageCircle className="w-4 h-4 text-emerald-500 shrink-0" strokeWidth={2.25} />
              <span>{isZh ? "信息" : "Messages"}</span>
            </div>
            <Badge tone={badgeTone} dot={state !== "unknown"}>
              {badgeLabel}
            </Badge>
          </div>
          <div className="text-body-sm text-[var(--text-secondary)] truncate">
            {state === "unknown"
              ? isZh
                ? `发送被中断——请在 ${card.machineLabel} 的「信息」应用中确认是否已发出`
                : `Delivery status is unconfirmed — inspect the Messages app on ${card.machineLabel} before retrying`
              : `${isSent ? (isZh ? "已发送给" : "Sent to") : isZh ? "收件人" : "To"} ${displayName}${
                  firstLine ? ` — “${firstLine}”` : ""
                }`}
          </div>
          {isSent && (card.allowedRecipient || card.sentUnder) ? (
            <div className="text-caption text-[var(--text-tertiary)]">
              {card.allowedRecipient
                ? isZh
                  ? `之后从此电脑发给 ${displayName} 的消息将不再询问`
                  : `Later messages to ${displayName} from this Mac won't ask`
                : isZh
                  ? `已按 ${card.machineLabel} 上的免确认规则直接发送`
                  : `Delivered automatically under the allowlist configured on ${card.machineLabel}`}
            </div>
          ) : null}
          {state === "failed" && card.sendError ? (
            <div
              className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]"
              role="alert"
            >
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span>{card.sendError}</span>
            </div>
          ) : null}
          {state === "unknown" ? (
            <div className="flex items-center gap-2 pt-1" data-testid="imessage-refresh-only-bar">
              <Button
                variant="secondary"
                size="xs"
                loading={busy}
                disabled={disabled}
                leftIcon={<RefreshCw className="w-3.5 h-3.5" strokeWidth={1.75} />}
                onClick={() => void runGuarded(async () => onActOnIMessageSend?.("refresh"))}
              >
                {isZh ? "刷新状态" : "Refresh status"}
              </Button>
            </div>
          ) : null}
        </Card>
      );
    }

    return (
      <Card
        accentStripe="warning"
        className="p-4 space-y-3"
        data-testid="card-imessage-send"
        data-card-state={state}
        onKeyDown={(e) => {
          if (e.key === "Escape" && !busy && !isSending && !disabled) {
            void runGuarded(async () => onActOnIMessageSend?.("cancel"));
          }
        }}
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2 min-w-0">
            <MessageCircle className="w-5 h-5 text-emerald-500 shrink-0" strokeWidth={2.25} />
            <div className="text-h3 text-[var(--text-primary)] truncate">
              {isZh ? "确认发送这条信息？" : "Send this message?"}
            </div>
          </div>
          <Badge tone={badgeTone} dot>
            {badgeLabel}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm space-y-2">
          <div className="flex items-baseline gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">{isZh ? "发给" : "To"}</span>
            <span className="font-medium text-[var(--text-primary)]">{displayName}</span>
            {card.recipientName && card.to ? (
              <span className="text-caption text-[var(--text-secondary)] font-mono" dir="ltr">
                {card.to}
              </span>
            ) : null}
          </div>

          {card.text ? (
            <div
              className="rounded-lg bg-emerald-500/12 border border-emerald-500/20 px-3 py-2 text-[var(--text-primary)] whitespace-pre-wrap"
              dir="auto"
            >
              {card.text}
            </div>
          ) : null}

          {card.attachments.length > 0 ? (
            <div className="flex flex-wrap gap-1.5 pt-0.5">
              {card.attachments.map((att, i) => (
                <span
                  key={`${att.assetId || att.fileName}-${i}`}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-caption text-[var(--text-secondary)]"
                >
                  <Paperclip className="w-3 h-3 shrink-0" />
                  <span className="truncate max-w-[180px]">{att.fileName}</span>
                </span>
              ))}
            </div>
          ) : null}

          <div className="text-caption text-[var(--text-tertiary)]">
            {isZh
              ? `将通过 ${card.machineLabel} 发送`
              : `Outbound delivery will run through ${card.machineLabel}`}
          </div>
        </div>

        {(errorText || card.sendError) && (
          <div
            className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]"
            role="alert"
          >
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText || card.sendError}</span>
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="primary"
            size="sm"
            loading={busy || isSending}
            disabled={disabled || isSending}
            leftIcon={<Check strokeWidth={2} />}
            onClick={() => void runGuarded(async () => onActOnIMessageSend?.("send"))}
            data-testid="imessage-send-btn"
          >
            {isSending ? (isZh ? "发送中…" : "Sending…") : isZh ? "发送" : "Send"}
          </Button>
          {card.allowable && card.to ? (
            <Button
              variant="secondary"
              size="sm"
              disabled={busy || isSending || disabled}
              onClick={() => void runGuarded(async () => onActOnIMessageSend?.("allow"))}
              data-testid="imessage-allow-btn"
            >
              {isZh ? `始终允许 ${displayName}` : `Always allow ${displayName}`}
            </Button>
          ) : null}
          <Button
            variant="ghost"
            size="sm"
            disabled={busy || isSending || disabled}
            onClick={() => void runGuarded(async () => onActOnIMessageSend?.("cancel"))}
            data-testid="imessage-cancel-btn"
          >
            {isZh ? "丢弃" : "Discard"}
          </Button>
        </div>
      </Card>
    );
  }

  if (card.kind === "external_draft") {
    const state: ExternalDraftCardState =
      card.cardState ??
      (card.status === "approved_once"
        ? "sent"
        : card.status === "rejected"
          ? "dismissed"
          : (card.status as ExternalDraftCardState));

    const titleText = t("cardDraftTitleSuffix")
      ? `${t("cardDraftTitlePrefix")} ${card.channelLabel} ${t("cardDraftTitleSuffix")}`
      : `${t("cardDraftTitlePrefix")} ${card.channelLabel}`;

    const buildFullDraft = (): ExternalDraftContent => ({
      from: card.draft?.from ?? "",
      to: draftTo
        .split(/[,;\n]+/)
        .map((s) => s.trim())
        .filter(Boolean),
      subject: draftSubject.trim(),
      body: draftBody.trim(),
    });

    const handleSaveOnly = () =>
      runGuarded(async () => {
        await onActOnExternalDraft?.("save", buildFullDraft());
        setDraftDirty(false);
        setEditingDraft(false);
      });

    const handleApproveAndSend = () =>
      runGuarded(async () => {
        if (editingDraft || draftDirty) {
          await onActOnExternalDraft?.("save", buildFullDraft());
          setDraftDirty(false);
          setEditingDraft(false);
          await onActOnExternalDraft?.("send");
          return;
        }
        await onActOnExternalDraft?.("approval");
      });

    const badgeTone =
      state === "sent"
        ? "success"
        : state === "failed" || state === "dismissed"
          ? "danger"
          : state === "sending"
            ? "info"
            : "warning";

    const badgeLabel =
      state === "pending"
        ? t("cardDraftPending")
        : state === "sending"
          ? tr("richDraftSending")
          : state === "sent"
            ? tr("richDraftSent")
            : state === "failed"
              ? tr("richDraftFailed")
              : state === "unknown"
                ? tr("richDraftUnknown")
                : tr("richDraftDismissed");

    return (
      <Card accentStripe="warning" className="p-4 space-y-3" data-testid="card-external-draft" data-card-state={state}>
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
          <Badge tone={badgeTone} dot>
            {badgeLabel}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm space-y-2">
          {editingDraft ? (
            <div className="space-y-2">
              <Input
                label={tr("richDraftTo")}
                value={draftTo}
                disabled={disabled || busy}
                onChange={(e) => {
                  setDraftTo(e.target.value);
                  setDraftDirty(true);
                }}
              />
              {(card.draft?.subject !== undefined || draftSubject) && (
                <Input
                  label={tr("richDraftSubject")}
                  value={draftSubject}
                  disabled={disabled || busy}
                  onChange={(e) => {
                    setDraftSubject(e.target.value);
                    setDraftDirty(true);
                  }}
                />
              )}
              <Textarea
                value={draftBody}
                disabled={disabled || busy}
                onChange={(e) => {
                  setDraftBody(e.target.value);
                  setDraftDirty(true);
                }}
              />
              <div className="flex items-center gap-2">
                <Button
                  variant="primary"
                  size="xs"
                  loading={busy}
                  disabled={disabled || !draftBody.trim()}
                  onClick={() => void handleSaveOnly()}
                >
                  {t("cardDraftSaveEditBtn")}
                </Button>
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => {
                    setDraftTo(card.draft?.to?.join(", ") ?? card.recipients);
                    setDraftSubject(card.draft?.subject ?? "");
                    setDraftBody(card.draft?.body ?? card.preview);
                    setDraftDirty(false);
                    setEditingDraft(false);
                  }}
                >
                  {t("cancel")}
                </Button>
              </div>
            </div>
          ) : (
            <>
              <div className="flex gap-2">
                <span className="text-[var(--text-tertiary)] shrink-0">{t("cardDraftRecipients")}</span>
                <span className="text-[var(--text-primary)] font-medium">
                  {card.draft?.to?.join(", ") || card.recipients}
                </span>
              </div>
              {card.draft?.subject && (
                <div className="flex gap-2">
                  <span className="text-[var(--text-tertiary)] shrink-0">{tr("richDraftSubject")}</span>
                  <span className="text-[var(--text-primary)]">{card.draft.subject}</span>
                </div>
              )}
              <div className="flex gap-2">
                <span className="text-[var(--text-tertiary)] shrink-0">{t("cardDraftPreview")}</span>
                <span className="text-[var(--text-secondary)] whitespace-pre-wrap">
                  {card.draft?.body ?? card.preview}
                </span>
              </div>
            </>
          )}
        </div>

        {errorText && (
          <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]" role="alert">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText}</span>
          </div>
        )}

        {state === "pending" && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled}
                leftIcon={<Check strokeWidth={2} />}
                onClick={() => void handleApproveAndSend()}
                data-testid="draft-approve-send-btn"
              >
                {tr("richDraftApproveAndSend")}
              </Button>
              {!editingDraft && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={busy || disabled}
                  leftIcon={<Pencil strokeWidth={1.75} />}
                  onClick={() => {
                    setDraftTo(card.draft?.to?.join(", ") ?? card.recipients);
                    setDraftSubject(card.draft?.subject ?? "");
                    setDraftBody(card.draft?.body ?? card.preview);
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
                onClick={() => void runGuarded(async () => onActOnExternalDraft?.("cancel"))}
              >
                {tr("richDraftCancel")}
              </Button>
            </div>
            {card.pausedSteps > 0 && (
              <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
                {t("cardDraftPausedPrefix")} {card.pausedSteps} {t("cardDraftPausedSuffix")}
              </span>
            )}
          </div>
        )}

        {(state === "sending" || state === "unknown") && (
          <div className="flex items-center gap-2" data-testid="draft-refresh-only-bar">
            <Button
              variant="secondary"
              size="sm"
              loading={busy}
              disabled={disabled}
              leftIcon={<RefreshCw className="w-3.5 h-3.5" strokeWidth={1.75} />}
              onClick={() => void runGuarded(async () => onActOnExternalDraft?.("refresh"))}
            >
              {tr("richDraftRefreshStatus")}
            </Button>
          </div>
        )}

        {state === "failed" && (
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              size="sm"
              loading={busy}
              disabled={disabled}
              leftIcon={<RefreshCw className="w-3.5 h-3.5" strokeWidth={1.75} />}
              onClick={() => void runGuarded(async () => onActOnExternalDraft?.("refresh"))}
            >
              {tr("richDraftRefreshStatus")}
            </Button>
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "question") {
    const isMulti = Boolean(card.multiSelect);
    const hasOptions = card.options.length > 0;

    const toggleMultiOption = (opt: string) => {
      setSelectedMulti((prev) =>
        prev.includes(opt) ? prev.filter((item) => item !== opt) : [...prev, opt],
      );
    };

    const canSubmit = hasOptions
      ? isMulti
        ? selectedMulti.length > 0
        : Boolean(selectedOption)
      : freeTextAnswer.trim().length > 0;

    const submitValue: string | string[] = hasOptions
      ? isMulti
        ? selectedMulti
        : selectedOption
      : freeTextAnswer.trim();

    const formattedAnswer = Array.isArray(card.answer)
      ? card.answer.join(locale === "zh-CN" ? "、" : ", ")
      : card.answer;

    return (
      <Card accentStripe="info" className="p-4 space-y-3" data-testid="card-question">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="info">
              <HelpCircle strokeWidth={1.75} />
            </span>
            <div className="text-h3 text-[var(--text-primary)]">{card.prompt || t("cardQuestionTitle")}</div>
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
            {hasOptions ? (
              <div className="flex flex-wrap gap-2">
                {isMulti && <span className="text-caption">{t("cardQuestionMultiple")}</span>}
                {card.options.map((opt) => {
                  const active = isMulti
                    ? selectedMulti.includes(opt)
                    : selectedOption === opt;
                  return (
                    <button
                      key={opt}
                      type="button"
                      aria-pressed={active}
                      onClick={() => (isMulti ? toggleMultiOption(opt) : setSelectedOption(opt))}
                      className={`px-3 py-1.5 rounded-full text-body-sm border transition-colors cursor-pointer ${
                        active
                          ? "bg-[var(--accent)] text-[var(--accent-fg)] border-transparent"
                          : "bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
                      }`}
                    >
                      {opt}
                    </button>
                  );
                })}
              </div>
            ) : (
              <Input
                value={freeTextAnswer}
                placeholder={tr("richQuestionFreeTextPlaceholder")}
                disabled={disabled || busy}
                onChange={(e) => setFreeTextAnswer(e.target.value)}
              />
            )}
            {errorText && (
              <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]" role="alert">
                <AlertCircle className="w-3.5 h-3.5 shrink-0" />
                <span>{errorText}</span>
              </div>
            )}
            <div className="flex items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled || !canSubmit}
                onClick={() => void runGuarded(async () => onAnswerQuestion?.(submitValue))}
              >
                {t("cardQuestionConfirmBtn")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={busy || disabled}
                onClick={() => void runGuarded(async () => onDismissQuestion?.())}
              >
                {t("cardQuestionDismissBtn")}
              </Button>
            </div>
          </>
        ) : (
          <div className="text-body-sm text-[var(--text-secondary)]">
            {formattedAnswer
              ? `${t(hasOptions ? "cardQuestionChoicePrefix" : "cardQuestionAnswer")}${formattedAnswer}`
              : t("cardQuestionDismissedText")}
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "user_form") {
    const isLocked = card.status !== "pending";

    const handleFormSubmit = async () => {
      for (const field of card.fields) {
        const fid = field.id ?? field.key;
        const val = formValues[fid];
        if (field.required) {
          const empty =
            val === undefined ||
            val === null ||
            (typeof val === "string" && val.trim().length === 0) ||
            val === false;
          if (empty) {
            setError({ key: "richFormRequiredHint" });
            return;
          }
        }
      }

      const payloadValues: Record<string, unknown> = {};
      for (const field of card.fields) {
        const fid = field.id ?? field.key;
        const val = formValues[fid];
        if (!field.required && typeof val === "string" && val.trim().length === 0) {
          continue;
        }
        if (val !== undefined) {
          payloadValues[fid] = val;
        }
      }

      setBusy(true);
      setError(null);
      try {
        await onSubmitUserForm?.(payloadValues);
        // Never echo secret field values after submit
        setFormValues((prev) => {
          const next = { ...prev };
          for (const field of card.fields) {
            if (field.secret) {
              next[field.id ?? field.key] = "";
            }
          }
          return next;
        });
      } catch (err) {
        if (getErrorStatus(err) === 409) {
          setError({ key: "richFormAlreadySubmitted" });
          await onRefreshCard?.();
        } else {
          setError({
            key: "richFormSubmitFailed",
            detail: err instanceof Error && !card.fields.some((field) => field.secret || field.type === "password")
              ? err.message
              : undefined,
          });
        }
      } finally {
        setBusy(false);
      }
    };

    return (
      <Card accentStripe="accent" className="p-4 space-y-3" data-testid="card-user-form" data-form-status={card.status}>
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="accent">
              <FormInput strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)]">{card.title || t("cardFormTitle")}</div>
              {(card.instruction || card.reason) && (
                <div className="text-caption text-[var(--text-secondary)]">
                  {card.instruction || card.reason}
                </div>
              )}
            </div>
          </div>
          <Badge
            tone={
              card.status === "submitted"
                ? "success"
                : card.status === "pending_host_fill"
                  ? "warning"
                  : "neutral"
            }
            dot
          >
            {card.status === "submitted"
              ? t("cardFormSubmitted")
              : card.status === "pending_host_fill"
                ? t("cardFormWaiting")
                : t("cardFormPending")}
          </Badge>
        </div>

        {card.status === "pending_host_fill" ? (
          <div
            className="flex items-center gap-2 text-body-sm text-[var(--status-warning-fg)]"
            data-testid="user-form-pending-host-fill"
          >
            <Clock className="w-4 h-4 shrink-0" strokeWidth={1.75} />
            <span>{tr("richFormPendingHostFill")}</span>
          </div>
        ) : (
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            {card.fields.map((field, index) => {
              const fid = field.id ?? field.key;
              const label = formFieldLabel(locale, field, index);
              const fieldLabel = field.required ? `${label} *` : label;
              const rawVal = formValues[fid];

              if (field.secret || field.type === "password") {
                return (
                  <PasswordInput
                    key={fid}
                    label={fieldLabel}
                    showLabel={t("cardSecretShow")}
                    hideLabel={t("cardSecretHide")}
                    placeholder={field.placeholder}
                    value={typeof rawVal === "string" ? rawVal : ""}
                    disabled={isLocked || disabled || busy}
                    onChange={(e) =>
                      setFormValues((prev) => ({ ...prev, [fid]: e.target.value }))
                    }
                  />
                );
              }
              if (field.type === "textarea") {
                return (
                  <div key={fid} className="sm:col-span-2 space-y-1">
                    <label className="text-caption font-medium text-[var(--text-secondary)]">
                      {fieldLabel}
                    </label>
                    <Textarea
                      value={typeof rawVal === "string" ? rawVal : ""}
                      placeholder={field.placeholder}
                      disabled={isLocked || disabled || busy}
                      onChange={(e) =>
                        setFormValues((prev) => ({ ...prev, [fid]: e.target.value }))
                      }
                    />
                  </div>
                );
              }
              if (field.type === "select" && field.options && field.options.length > 0) {
                return (
                  <div key={fid} className="space-y-1">
                    <span className="text-caption font-medium text-[var(--text-secondary)] block">
                      {fieldLabel}
                    </span>
                    <Select
                      aria-label={fieldLabel}
                      className="w-full h-9"
                      value={typeof rawVal === "string" ? rawVal : ""}
                      disabled={isLocked || disabled || busy}
                      options={[
                        { value: "", label: field.placeholder || t("cardFormSelect") },
                        ...field.options.map((opt) => ({ value: opt, label: opt })),
                      ]}
                      onValueChange={(nextVal) =>
                        setFormValues((prev) => ({ ...prev, [fid]: nextVal }))
                      }
                    />
                  </div>
                );
              }
              if (field.type === "checkbox") {
                return (
                  <label
                    key={fid}
                    className="flex items-center gap-2 text-body-sm text-[var(--text-primary)] cursor-pointer"
                  >
                    <input
                      type="checkbox"
                      checked={Boolean(rawVal)}
                      disabled={isLocked || disabled || busy}
                      onChange={(e) =>
                        setFormValues((prev) => ({ ...prev, [fid]: e.target.checked }))
                      }
                    />
                    <span>{fieldLabel}</span>
                  </label>
                );
              }
              return (
                <Input
                  key={fid}
                  label={fieldLabel}
                  type={
                    field.type === "number" ||
                    field.type === "email" ||
                    field.type === "tel" ||
                    field.type === "date"
                      ? field.type
                      : "text"
                  }
                  placeholder={field.placeholder}
                  value={typeof rawVal === "string" ? rawVal : ""}
                  disabled={isLocked || disabled || busy}
                  onChange={(e) =>
                    setFormValues((prev) => ({ ...prev, [fid]: e.target.value }))
                  }
                />
              );
            })}
          </div>
        )}

        {errorText && (
          <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]" role="alert">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText}</span>
          </div>
        )}

        {card.status === "pending" && (
          <Button
            variant="primary"
            size="sm"
            loading={busy}
            disabled={disabled}
            onClick={() => void handleFormSubmit()}
          >
            {t("cardFormSubmitBtn")}
          </Button>
        )}
      </Card>
    );
  }

  if (card.kind === "secret_input") {
    const labels = credentialLabels(locale, card.secretName);
    const title = card.title && card.title !== card.secretName ? card.title : labels.title;
    const fieldLabel = card.fieldLabel && card.fieldLabel !== card.secretName ? card.fieldLabel : labels.label;
    const handleSecretSubmit = async () => {
      if (!secretValue.trim()) return;
      setBusy(true);
      setError(null);
      try {
        const valueToSend = secretValue;
        await onSubmitSecret?.({
          name: card.secretName,
          value: valueToSend,
          botId: card.botId ?? null,
          protected: card.protected ?? true,
        });
        setSecretValue("");
      } catch {
        setError({ key: "richSecretFailed" });
      } finally {
        setBusy(false);
      }
    };

    return (
      <Card accentStripe="danger" className="p-4 space-y-3" data-testid="card-secret-input">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="danger">
              <KeyRound strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)] break-words">{title}</div>
              {(card.hint || card.status === "pending") && (
                <div className="text-caption text-[var(--text-secondary)]">{card.hint || t("cardSecretHint")}</div>
              )}
            </div>
          </div>
          <Badge tone={card.status === "submitted" ? "success" : "danger"} dot>
            {card.status === "submitted" ? t("cardSecretSubmitted") : t("cardSecretPending")}
          </Badge>
        </div>

        {errorText && (
          <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]" role="alert">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText}</span>
          </div>
        )}

        {card.status === "pending" ? (
          <div className="flex flex-col sm:flex-row items-end gap-2">
            <PasswordInput
              label={fieldLabel}
              showLabel={t("cardSecretShow")}
              hideLabel={t("cardSecretHide")}
              placeholder={labels.placeholder}
              value={secretValue}
              disabled={disabled || busy}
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
            <span>{t(card.stored ? "cardSecretStored" : "cardSecretDefaultReceipt")}</span>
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
              <div className="text-h3 text-[var(--text-primary)]">{card.title || t("cardHandoffTitle")}</div>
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

        {card.status !== "resumed" && (
          <div className="flex items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={disabled}
              onClick={() => void runGuarded(async () => onAnswerQuestion?.("resumed"))}
            >
              {t("cardHandoffResumeBtn")}
            </Button>
          </div>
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
      await runGuarded(async () => {
        await onActOnPluginWrite(action, card.approvalId!);
      });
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

        {errorText && (
          <div
            role="alert"
            className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]"
          >
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText}</span>
          </div>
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

  if (card.kind === "bot_template") {
    return (
      <SharedTemplateCard
        messageId={card.cardId}
        cardState={card.cardState}
        version={card.version}
        recipe={card.recipe}
        createdAt={messageCreatedAt}
        locale={locale}
        isEnterprise={isEnterprise}
        disabled={disabled}
        api={api}
        onOpenBot={onOpenBot}
        onRefreshWorkspace={onRefreshWorkspace}
        onRefreshCard={onRefreshCard}
      />
    );
  }

  return (
    <Card accentStripe="info" className="p-4 space-y-2.5" data-testid="card-location">
      <div className="flex items-start justify-between gap-2">
        <div className="flex items-start gap-2.5">
          <span className="bs-card-icon" data-tone="info">
            <MapPin strokeWidth={1.75} />
          </span>
          <div>
            <div className="text-h3 text-[var(--text-primary)]">{card.placeName || t("cardLocationTitle")}</div>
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
