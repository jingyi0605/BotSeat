import { useEffect, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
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
  Target,
} from "lucide-react";
import {
  Badge,
  Button,
  Card,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  Input,
  Modal,
  PasswordInput,
  Select,
  Textarea,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { useEnterprisePolicy } from "../../stores/enterprise-policy";
import { translateRich, type RichMessageKey } from "../../i18n/rich";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  ChatInteractiveCard,
  CredentialGrantMode,
  ExternalDraftCardState,
  ExternalDraftContent,
} from "../../lib/types";
import { credentialLabels, formFieldLabel, messageSendError, pluginSummary } from "./cardLabels";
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
  onActOnComputerHandoff?: (action: "takeover" | "complete" | "skip") => Promise<void>;
  onActOnPluginWrite?: (
    action: "approve_once" | "approve_always" | "approve_always_plugin" | "deny",
    approvalId: string,
  ) => Promise<void>;
  onActOnCredentialApproval?: (
    action: "approve" | "deny",
    approvalId: string,
    options?: {
      allowInRoutines?: boolean;
      grantMode?: CredentialGrantMode;
      grantDurationSeconds?: number;
    },
  ) => Promise<void>;
  onSubmitSecret?: (payload: SecretSubmissionPayload) => Promise<void>;
  onRefreshCard?: () => Promise<void>;
  onOpenBot?: (botId: string) => void;
  onOpenOutcome?: (outcomeId: string) => void;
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
  onActOnComputerHandoff,
  onActOnPluginWrite,
  onActOnCredentialApproval,
  onSubmitSecret,
  onRefreshCard,
  onOpenBot,
  onOpenOutcome,
  onRefreshWorkspace,
}: ChatCardRendererProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const tr = (key: RichMessageKey) => translateRich(locale, key);
  const [busy, setBusy] = useState(false);
  const enterprisePolicy = useEnterprisePolicy();
  const [credGrantMode, setCredGrantMode] = useState<CredentialGrantMode>("once");
  const [credTempDuration, setCredTempDuration] = useState<string>("3600");
  const [confirmAllowPluginOpen, setConfirmAllowPluginOpen] = useState(false);
  const [error, setError] = useState<{ key: RichMessageKey; detail?: string } | null>(null);
  const errorText = error && [tr(error.key), error.detail].filter(Boolean).join(" ");

  useEffect(() => {
    setCredGrantMode("once");
    setCredTempDuration("3600");
    setConfirmAllowPluginOpen(false);
  }, [card.cardId]);

  // Question state (single, multi, or free-text)
  const [selectedOption, setSelectedOption] = useState<string>(
    card.kind === "question" ? (card.optionItems?.[0]?.value ?? card.options[0] ?? "") : "",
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
    if (card.kind === "question") {
      setSelectedOption(card.optionItems?.[0]?.value ?? card.options[0] ?? "");
      setSelectedMulti([]);
      setFreeTextAnswer("");
    }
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
    const badgeLabel = {
      pending: t("cardDraftPending"),
      sending: tr("richDraftSending"),
      sent: tr("richDraftSent"),
      dismissed: t("cardMessageDiscarded"),
      failed: tr("richDraftFailed"),
      unknown: t("cardMessageUnconfirmed"),
    }[state];

    const sendError = messageSendError(locale, card.machineLabel, card.sendError);
    const displayName = card.recipientName ||
      (card.recipientLabel && card.recipientLabel !== "Group chat" ? card.recipientLabel : t("cardMessageGroup"));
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
              <MessageCircle className="w-4 h-4 text-[var(--status-success-dot)] shrink-0" strokeWidth={2} />
              <span>{t("cardMessageApp")}</span>
            </div>
            <Badge tone={badgeTone} dot={state !== "unknown"}>
              {badgeLabel}
            </Badge>
          </div>
          <div className="text-body-sm text-[var(--text-secondary)] break-words">
            {state === "unknown" ? tv("cardMessageCheck", { device: card.machineLabel }) : (
              <>
                {isSent ? tv("cardMessageSentTo", { name: displayName }) : `${t("cardMessageTo")} ${displayName}`}
                {firstLine && ` — “${firstLine}”`}
              </>
            )}
          </div>
          {isSent && (card.allowedRecipient || card.sentUnder) ? (
            <div className="text-caption text-[var(--text-tertiary)]">
              {card.allowedRecipient
                ? tv("cardMessageAllowed", { name: displayName })
                : tv("cardMessageAutoSent", { device: card.machineLabel })}
            </div>
          ) : null}
          {state === "failed" && sendError ? (
            <div
              className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]"
              role="alert"
            >
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span>{sendError}</span>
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
                {tr("richDraftRefreshStatus")}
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
            <MessageCircle className="w-5 h-5 text-[var(--status-success-dot)] shrink-0" strokeWidth={2} />
            <div className="text-h3 text-[var(--text-primary)] truncate">
              {t("cardMessageConfirm")}
            </div>
          </div>
          <Badge tone={badgeTone} dot>
            {badgeLabel}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm space-y-2">
          <div className="flex items-baseline gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">{t("cardMessageTo")}</span>
            <span className="font-medium text-[var(--text-primary)]">{displayName}</span>
            {card.recipientName && card.to ? (
              <span className="text-caption text-[var(--text-secondary)] font-mono" dir="ltr">
                {card.to}
              </span>
            ) : null}
          </div>

          {card.text ? (
            <div
              className="rounded-[var(--radius-sm)] bg-[var(--status-success-bg)] border border-[var(--border-hairline)] px-3 py-2 text-[var(--text-primary)] whitespace-pre-wrap"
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
                  <span className="truncate max-w-[180px]">{att.fileName || t("cardMessageAttachment")}</span>
                </span>
              ))}
            </div>
          ) : null}

          <div className="text-caption text-[var(--text-tertiary)]">
            {tv("cardMessageDevice", { device: card.machineLabel })}
          </div>
        </div>

        {(errorText || sendError) && (
          <div
            className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]"
            role="alert"
          >
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText || sendError}</span>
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
            {isSending ? tr("richDraftSending") : tr("richDraftSend")}
          </Button>
          {card.allowable && card.to ? (
            <Button
              variant="secondary"
              size="sm"
              disabled={busy || isSending || disabled}
              onClick={() => void runGuarded(async () => onActOnIMessageSend?.("allow"))}
              data-testid="imessage-allow-btn"
            >
              {tv("cardMessageAlways", { name: displayName })}
            </Button>
          ) : null}
          <Button
            variant="ghost"
            size="sm"
            disabled={busy || isSending || disabled}
            onClick={() => void runGuarded(async () => onActOnIMessageSend?.("cancel"))}
            data-testid="imessage-cancel-btn"
          >
            {t("cardMessageDiscard")}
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

    const channel = card.channelLabel;
    const titleText = /^e?mail$/i.test(channel)
      ? t("cardDraftEmail")
      : channel ? tv("cardDraftChannel", { channel }) : t("cardDraftTitle");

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
                ? t("cardMessageUnconfirmed")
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
              {(state === "pending" || state === "unknown") && (
                <div className="text-caption text-[var(--text-secondary)]" title={card.toolName}>
                  {state === "unknown" ? tr("richDraftUnknown") : t("cardDraftSubtitle")}
                </div>
              )}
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
                {card.pausedSteps === 1
                  ? t("cardDraftPausedOne")
                  : tv("cardDraftPausedMany", { count: card.pausedSteps })}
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
    const optionEntries: Array<{ label: string; value: string; description?: string }> =
      card.optionItems && card.optionItems.length > 0
        ? card.optionItems
        : card.options.map((opt) => ({ label: opt, value: opt }));
    const hasOptions = optionEntries.length > 0;

    const toggleMultiOption = (opt: string) => {
      setSelectedMulti((prev) =>
        prev.includes(opt) ? prev.filter((item) => item !== opt) : [...prev, opt],
      );
    };

    const customValue = freeTextAnswer.trim();
    const canSubmit = hasOptions
      ? isMulti
        ? selectedMulti.length > 0 || (Boolean(card.allowCustom) && customValue.length > 0)
        : Boolean(selectedOption) || (Boolean(card.allowCustom) && customValue.length > 0)
      : customValue.length > 0;

    const submitValue: string | string[] = hasOptions
      ? isMulti
        ? customValue && !selectedMulti.includes(customValue)
          ? [...selectedMulti, customValue]
          : selectedMulti
        : selectedOption || customValue
      : customValue;

    const labelByValue = new Map(optionEntries.map((opt) => [opt.value, opt.label]));
    const resolveAnswerLabel = (val: string) => labelByValue.get(val) ?? val;
    const formattedAnswer = Array.isArray(card.answer)
      ? card.answer.map(resolveAnswerLabel).join(locale === "zh-CN" ? "、" : ", ")
      : card.answer
        ? resolveAnswerLabel(card.answer)
        : undefined;

    return (
      <Card accentStripe="info" className="p-4 space-y-3" data-testid="card-question">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone="info">
              <HelpCircle strokeWidth={1.75} />
            </span>
            <div className="text-h3 text-[var(--text-primary)]">{card.prompt || t("cardQuestionTitle")}</div>
          </div>
          <Badge tone={card.status === "pending" ? "info" : card.status === "dismissed" ? "neutral" : "success"} dot>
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
              <div className="space-y-2">
                {isMulti && <span className="block text-caption text-[var(--text-secondary)]">{t("cardQuestionMultiple")}</span>}
                <div className="flex flex-wrap gap-2">
                  {optionEntries.map((opt) => {
                    const active = isMulti
                      ? selectedMulti.includes(opt.value)
                      : selectedOption === opt.value;
                    return (
                      <button
                        key={`${opt.label}:${opt.value}`}
                        type="button"
                        title={opt.description}
                        aria-pressed={active}
                        onClick={() => {
                          if (isMulti) {
                            toggleMultiOption(opt.value);
                          } else {
                            setSelectedOption(opt.value);
                            setFreeTextAnswer("");
                          }
                        }}
                        className={`px-3 py-1.5 rounded-full text-body-sm border transition-colors cursor-pointer ${
                          active
                            ? "bg-[var(--accent)] text-[var(--accent-fg)] border-transparent"
                            : "bg-[var(--bg-surface-subtle)] text-[var(--text-primary)] border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
                        }`}
                      >
                        {opt.label}
                      </button>
                    );
                  })}
                </div>
                {card.allowCustom && (
                  <Input
                    value={freeTextAnswer}
                    placeholder={tr("richQuestionFreeTextPlaceholder")}
                    disabled={disabled || busy}
                    onChange={(e) => {
                      setFreeTextAnswer(e.target.value);
                      if (!isMulti && e.target.value.trim()) setSelectedOption("");
                    }}
                  />
                )}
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
    const handoffTone =
      card.status === "resumed"
        ? "success"
        : card.status === "dismissed"
          ? "neutral"
          : "warning";
    const handoffLabel =
      card.status === "resumed"
        ? t("cardHandoffResumed")
        : card.status === "dismissed"
          ? t("cardHandoffDismissed")
          : t("cardHandoffWaiting");
    return (
      <Card
        accentStripe={handoffTone === "neutral" ? undefined : handoffTone}
        className="p-4 space-y-3"
        data-testid="card-computer-handoff"
      >
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <span className="bs-card-icon" data-tone={handoffTone}>
              <Monitor strokeWidth={1.75} />
            </span>
            <div>
              <div className="text-h3 text-[var(--text-primary)]">{card.title || t("cardHandoffTitle")}</div>
              {card.reason && (
                <div className="text-caption text-[var(--text-secondary)]">{card.reason}</div>
              )}
            </div>
          </div>
          <Badge tone={handoffTone} dot>
            {handoffLabel}
          </Badge>
        </div>

        {card.targetUrl && (
          <div className="px-3 py-2 rounded-[var(--radius-sm)] bg-[var(--code-block-bg)] font-mono text-caption text-[var(--text-secondary)] truncate">
            {card.targetUrl}
          </div>
        )}

        {errorText && (
          <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]" role="alert">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span>{errorText}</span>
          </div>
        )}

        {card.status === "waiting_human" && (
          <div className="flex items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={disabled}
              onClick={() =>
                void runGuarded(async () => {
                  if (onActOnComputerHandoff) {
                    await onActOnComputerHandoff("complete");
                  } else {
                    await onAnswerQuestion?.("resumed");
                  }
                })
              }
            >
              {t("cardHandoffResumeBtn")}
            </Button>
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "outcome_card") {
    const normalizedStage = card.stage.toLowerCase();
    const outcomeTone: "success" | "warning" | "danger" | "info" | "neutral" =
      normalizedStage === "accepted" || normalizedStage === "completed"
        ? "success"
        : normalizedStage === "failed"
          ? "danger"
          : normalizedStage === "attention" ||
              normalizedStage === "review" ||
              normalizedStage === "review_pending" ||
              normalizedStage === "pending_acceptance" ||
              normalizedStage === "human_action_pending"
            ? "warning"
            : normalizedStage === "generating" ||
                normalizedStage === "running" ||
                normalizedStage === "executing" ||
                normalizedStage === "planning"
              ? "info"
              : "neutral";
    const outcomeStageKey: AppMessageKey =
      normalizedStage === "accepted" || normalizedStage === "completed"
        ? "cardOutcomeStageAccepted"
        : normalizedStage === "failed"
          ? "cardOutcomeStageFailed"
          : normalizedStage === "review" ||
              normalizedStage === "review_pending" ||
              normalizedStage === "pending_acceptance"
            ? "cardOutcomeStageReview"
            : normalizedStage === "attention" || normalizedStage === "human_action_pending"
              ? "cardOutcomeStageAttention"
              : normalizedStage === "generating" ||
                  normalizedStage === "running" ||
                  normalizedStage === "executing" ||
                  normalizedStage === "planning"
                ? "cardOutcomeStageGenerating"
                : "cardOutcomeStageDraft";
    const clickableOutcome = Boolean(card.outcomeId && onOpenOutcome);
    return (
      <Card
        accentStripe={outcomeTone === "neutral" ? undefined : outcomeTone}
        className={`p-4 space-y-2.5${clickableOutcome ? " cursor-pointer transition-colors hover:border-[var(--border-subtle)] focus-visible:outline-none focus-visible:shadow-[var(--shadow-focus)]" : ""}`}
        data-testid="card-outcome"
        data-outcome-stage={normalizedStage}
        role={clickableOutcome ? "button" : undefined}
        tabIndex={clickableOutcome ? 0 : undefined}
        onClick={clickableOutcome ? () => onOpenOutcome?.(card.outcomeId!) : undefined}
        onKeyDown={
          clickableOutcome
            ? (e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onOpenOutcome?.(card.outcomeId!);
                }
              }
            : undefined
        }
      >
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5 min-w-0">
            <span className="bs-card-icon" data-tone={outcomeTone}>
              <Target strokeWidth={1.75} />
            </span>
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)] break-words">
                {card.title || t("cardOutcomeTitle")}
              </div>
            </div>
          </div>
          <Badge tone={outcomeTone} dot className="shrink-0">
            {t(outcomeStageKey)}
          </Badge>
        </div>

        {card.summary && (
          <div className="text-body-sm text-[var(--text-secondary)] whitespace-pre-line line-clamp-4 break-words">
            {card.summary}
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
        ? card.isStorageWrite
          ? t("cardPluginWriteApproved")
          : card.approvedAlwaysScope === "plugin"
            ? t("cardPluginWriteApprovedAlwaysPlugin")
            : card.approvedAlways
              ? t("cardPluginWriteApprovedAlways")
              : t("cardPluginWriteApprovedGeneric")
        : card.cardState === "rejected"
          ? t("cardPluginWriteRejected")
          : card.cardState === "failed"
            ? t("cardPluginWriteFailed")
            : t("cardPluginWritePending");
    const allowPersistentAlwaysAllow =
      enterprisePolicy?.messaging?.allowPersistentAlwaysAllow !== false;
    const pluginLabel = card.pluginKey?.trim() || "";

    const summary = pluginSummary(locale, card);

    const handleWriteDecision = async (
      action: "approve_once" | "approve_always" | "approve_always_plugin" | "deny",
    ) => {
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
              {summary && (
                <div className="text-caption text-[var(--text-secondary)]" title={card.toolName}>
                  {summary}
                </div>
              )}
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
            {allowPersistentAlwaysAllow &&
              (card.isStorageWrite ? (
                <Button
                  variant="secondary"
                  size="sm"
                  loading={busy}
                  disabled={disabled || !onActOnPluginWrite}
                  className="max-w-full whitespace-normal h-auto py-1"
                  onClick={() => void handleWriteDecision("approve_always")}
                >
                  {t("cardPluginWriteApproveAlwaysStorage")}
                </Button>
              ) : pluginLabel ? (
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      variant="secondary"
                      size="sm"
                      loading={busy}
                      disabled={disabled || !onActOnPluginWrite}
                      rightIcon={<ChevronDown className="w-3.5 h-3.5" strokeWidth={1.75} />}
                    >
                      {t("cardPluginWriteApproveAlwaysMenu")}
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="start" className="min-w-[200px]">
                    <DropdownMenuItem
                      icon={<Check strokeWidth={1.75} />}
                      onSelect={() => void handleWriteDecision("approve_always")}
                    >
                      {t("cardPluginWriteApproveAlwaysThisTool")}
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem
                      danger
                      icon={<AlertTriangle strokeWidth={1.75} />}
                      onSelect={() => setConfirmAllowPluginOpen(true)}
                    >
                      {t("cardPluginWriteApproveAlwaysAllPluginTools")}
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              ) : (
                <Button
                  variant="secondary"
                  size="sm"
                  loading={busy}
                  disabled={disabled || !onActOnPluginWrite}
                  onClick={() => void handleWriteDecision("approve_always")}
                >
                  {t("cardPluginWriteApproveAlwaysTool")}
                </Button>
              ))}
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

        {!card.isStorageWrite && pluginLabel && (
          <Modal
            open={confirmAllowPluginOpen}
            onOpenChange={(open) => {
              if (!busy) setConfirmAllowPluginOpen(open);
            }}
            size="sm"
            closeLabel={t("close")}
            icon={<AlertTriangle strokeWidth={1.75} className="text-[var(--status-danger-fg)]" />}
            title={tv("cardPluginWriteAllowAllWarnTitle", { plugin: pluginLabel })}
            description={tv("cardPluginWriteAllowAllWarnDesc", { plugin: pluginLabel })}
            footer={
              <div className="flex items-center justify-end gap-2">
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={busy}
                  onClick={() => setConfirmAllowPluginOpen(false)}
                >
                  {t("cancel")}
                </Button>
                <Button
                  variant="danger-solid"
                  size="sm"
                  loading={busy}
                  onClick={() => {
                    void (async () => {
                      await handleWriteDecision("approve_always_plugin");
                      setConfirmAllowPluginOpen(false);
                    })();
                  }}
                >
                  {t("cardPluginWriteAllowAllWarnConfirm")}
                </Button>
              </div>
            }
          >
            <div
              role="alert"
              className="rounded-[var(--radius-sm)] border border-[var(--status-danger-ring)] bg-[var(--status-danger-bg)] px-3 py-2.5 text-caption text-[var(--status-danger-fg)] space-y-1.5"
            >
              <p>{tv("cardPluginWriteAllowAllWarnPoint1", { plugin: pluginLabel })}</p>
              <p>{t("cardPluginWriteAllowAllWarnPoint2")}</p>
            </div>
          </Modal>
        )}
      </Card>
    );
  }

  if (card.kind === "credential_read_approval") {
    const isPending = card.cardState === "pending";
    const statusTone =
      card.cardState === "approved"
        ? "success"
        : card.cardState === "rejected" || card.cardState === "expired"
          ? "danger"
          : "warning";
    const statusLabel =
      card.cardState === "approved"
        ? t("cardCredApprovalApproved")
        : card.cardState === "rejected"
          ? t("cardCredApprovalRejected")
          : card.cardState === "expired"
            ? t("cardCredApprovalExpired")
            : t("cardCredApprovalPending");
    const providerLabel =
      card.provider === "1password"
        ? "1Password"
        : card.provider === "bitwarden"
          ? "Bitwarden"
          : card.provider;
    const rawAccount = (card.accountLabel ?? "").trim();
    const subtitleParts: string[] = [];
    if (rawAccount && rawAccount.toLowerCase().includes(providerLabel.toLowerCase())) {
      subtitleParts.push(rawAccount);
    } else {
      subtitleParts.push(providerLabel);
      if (rawAccount) subtitleParts.push(rawAccount);
    }
    const vaultTag = (card.vaultName ?? card.vaultAccount ?? "").trim();
    if (
      vaultTag &&
      !subtitleParts.some((p) => p.toLowerCase().includes(vaultTag.toLowerCase()))
    ) {
      subtitleParts.push(vaultTag);
    }
    const subtitleText = subtitleParts.filter(Boolean).join(" · ");
    const itemUris = card.itemUris ?? [];
    const shortItemId =
      card.itemId && card.itemId.length > 12 ? `${card.itemId.slice(0, 8)}…` : card.itemId;
    const vaultItemSummary = [
      card.vaultItemTitle && card.vaultItemTitle !== card.itemTitle ? card.vaultItemTitle : null,
      shortItemId ? `#${shortItemId}` : null,
    ]
      .filter(Boolean)
      .join(" · ");
    const fieldLabel = (f: string) =>
      f === "username"
        ? t("cardCredApprovalFieldUsername")
        : f === "password"
          ? t("cardCredApprovalFieldPassword")
          : f === "totp"
            ? t("cardCredApprovalFieldTotp")
            : f;

    const tempDurationOptions = [
      { value: "1800", label: t("cardCredApprovalDur30m") },
      { value: "3600", label: t("cardCredApprovalDur1h") },
      { value: "28800", label: t("cardCredApprovalDur8h") },
      { value: "86400", label: t("cardCredApprovalDur24h") },
    ];

    const formatShortExpiry = (iso: string | null | undefined) => {
      if (!iso) return null;
      const d = new Date(iso);
      if (Number.isNaN(d.getTime())) return null;
      return d.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });
    };

    const handleCredDecision = async (action: "approve" | "deny") => {
      if (!card.approvalId || !onActOnCredentialApproval) return;
      await runGuarded(async () => {
        if (action === "deny") {
          await onActOnCredentialApproval("deny", card.approvalId!, {
            grantMode: "once",
            allowInRoutines: false,
          });
          return;
        }
        await onActOnCredentialApproval("approve", card.approvalId!, {
          grantMode: credGrantMode,
          allowInRoutines: credGrantMode === "permanent",
          grantDurationSeconds:
            credGrantMode === "temporary" ? Number(credTempDuration) : undefined,
        });
      });
    };

    return (
      <Card accentStripe={statusTone} className="p-4 space-y-3" data-testid="card-credential-read-approval">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5 min-w-0">
            <span className="bs-card-icon" data-tone={statusTone}>
              <KeyRound strokeWidth={1.75} />
            </span>
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)] truncate">
                {card.itemTitle || card.vaultItemTitle || t("cardCredApprovalTitle")}
              </div>
              <div className="text-caption text-[var(--text-secondary)] truncate">
                {subtitleText}
              </div>
            </div>
          </div>
          <Badge tone={statusTone} dot>
            {statusLabel}
          </Badge>
        </div>

        <div className="grid grid-cols-1 gap-1.5 text-caption text-[var(--text-secondary)] rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] px-3 py-2">
          {vaultItemSummary && (
            <div className="flex items-center justify-between gap-2">
              <span className="text-[var(--text-tertiary)] shrink-0">
                {t("cardCredApprovalItemLabel")}
              </span>
              <span
                className="font-mono text-[var(--text-primary)] truncate"
                title={card.itemId ?? undefined}
              >
                {vaultItemSummary}
              </span>
            </div>
          )}
          {itemUris.length > 0 && (
            <div className="flex items-start justify-between gap-2">
              <span className="text-[var(--text-tertiary)] shrink-0">
                {t("cardCredApprovalUriLabel")}
              </span>
              <div className="flex flex-col items-end min-w-0 gap-0.5">
                {itemUris.slice(0, 2).map((uri, idx) => (
                  <span
                    key={`${uri}-${idx}`}
                    className="font-mono text-[var(--text-primary)] truncate max-w-full"
                    title={uri}
                  >
                    {uri}
                  </span>
                ))}
                {itemUris.length > 2 && (
                  <span className="text-[var(--text-tertiary)]">+{itemUris.length - 2}</span>
                )}
              </div>
            </div>
          )}
          <div className="flex items-center justify-between gap-2">
            <span className="text-[var(--text-tertiary)] shrink-0">{t("cardCredApprovalSiteLabel")}</span>
            <span className="font-mono text-[var(--text-primary)] truncate">{card.targetHostname}</span>
          </div>
          {card.fields.length > 0 && (
            <div className="flex items-center justify-between gap-2 flex-wrap">
              <span className="text-[var(--text-tertiary)] shrink-0">{t("cardCredApprovalFieldsLabel")}</span>
              <div className="flex items-center gap-1 flex-wrap">
                {card.fields.map((f) => (
                  <Badge key={f} tone="neutral" size="sm">
                    {fieldLabel(f)}
                  </Badge>
                ))}
              </div>
            </div>
          )}
        </div>

        {card.cardState === "approved" && (card.grantMode === "permanent" || card.allowInRoutines) && (
          <div className="flex items-center gap-1.5">
            <Badge tone="info" size="sm" data-testid="cred-approval-remembered-badge">
              {t("cardCredApprovalRememberedBadge")}
            </Badge>
          </div>
        )}

        {card.cardState === "approved" && card.grantMode === "temporary" && (
          <div className="flex items-center gap-1.5">
            <Badge tone="info" size="sm" data-testid="cred-approval-temp-badge">
              {formatShortExpiry(card.grantExpiresAt)
                ? tv("cardCredApprovalTempBadge", {
                    time: formatShortExpiry(card.grantExpiresAt)!,
                  })
                : t("cardCredApprovalTempBadgePlain")}
            </Badge>
          </div>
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
          <div className="space-y-2.5">
            <div
              role="radiogroup"
              aria-label={t("cardCredApprovalTitle")}
              className="flex flex-col gap-1.5 text-caption text-[var(--text-secondary)]"
            >
              {(["once", "temporary", "permanent"] as const)
                .filter((mode) => {
                  if (!isEnterprise) return true;
                  const cp = enterprisePolicy?.credentials;
                  if (!cp) return true;
                  if (mode === "permanent" && cp.allowPermanentGrants === false) return false;
                  if (
                    Array.isArray(cp.allowedGrantModes) &&
                    cp.allowedGrantModes.length > 0 &&
                    !cp.allowedGrantModes.includes(mode)
                  ) {
                    return false;
                  }
                  return true;
                })
                .map((mode) => {
                const selected = credGrantMode === mode;
                const labelText =
                  mode === "once"
                    ? t("cardCredApprovalGrantModeOnce")
                    : mode === "temporary"
                      ? t("cardCredApprovalGrantModeTemp")
                      : t("cardCredApprovalGrantModePermanent");
                return (
                  <div key={mode} className="flex flex-wrap items-center gap-2">
                    <label className="flex items-center gap-2 cursor-pointer select-none">
                      <input
                        type="radio"
                        name={`cred-grant-mode-${card.cardId}`}
                        data-testid={`cred-approval-mode-${mode}`}
                        className="sr-only"
                        checked={selected}
                        disabled={busy || disabled}
                        onChange={() => setCredGrantMode(mode)}
                      />
                      <span
                        aria-hidden="true"
                        className="inline-flex size-4 shrink-0 items-center justify-center rounded-full border transition-colors"
                        style={{
                          borderColor: selected ? "var(--accent)" : "var(--border-default, var(--border-subtle))",
                          backgroundColor: selected ? "var(--accent)" : "var(--bg-canvas-elevated)",
                        }}
                      >
                        {selected && <span className="size-1.5 rounded-full bg-white" />}
                      </span>
                      <span className={selected ? "text-[var(--text-primary)] font-medium" : undefined}>
                        {labelText}
                      </span>
                    </label>
                    {mode === "temporary" && selected && (
                      <div className="w-[104px]">
                        <Select
                          variant="inspector"
                          value={credTempDuration}
                          onValueChange={setCredTempDuration}
                          options={tempDurationOptions}
                          disabled={busy || disabled}
                          aria-label={t("cardCredApprovalDurationLabel")}
                          data-testid="cred-approval-duration-select"
                        />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled || !onActOnCredentialApproval}
                onClick={() => void handleCredDecision("approve")}
              >
                {t("cardCredApprovalApprove")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                loading={busy}
                disabled={disabled || !onActOnCredentialApproval}
                onClick={() => void handleCredDecision("deny")}
              >
                {t("cardCredApprovalDeny")}
              </Button>
            </div>
          </div>
        )}
      </Card>
    );
  }

  if (card.kind === "routine_webhook_secret") {
    const isPending = card.cardState === "pending";
    const statusTone =
      card.cardState === "approved" || card.cardState === "consumed"
        ? "success"
        : card.cardState === "rejected" || card.cardState === "expired"
          ? "danger"
          : "warning";
    const statusLabel =
      card.cardState === "consumed"
        ? t("cardWebhookSecretConsumed")
        : card.cardState === "approved"
          ? t("cardWebhookSecretApproved")
          : card.cardState === "rejected"
            ? t("cardWebhookSecretRejected")
            : card.cardState === "expired"
              ? t("cardWebhookSecretExpired")
              : t("cardWebhookSecretPending");

    const handleWebhookSecretDecision = async (action: "approve" | "deny") => {
      if (!card.approvalId) return;
      await runGuarded(async () => {
        if (onActOnCredentialApproval) {
          await onActOnCredentialApproval(action, card.approvalId!, { grantMode: "once" });
          return;
        }
        if (action === "approve") {
          await api?.approveApprovalRequest?.(card.approvalId!, { grantMode: "once" });
        } else {
          await api?.denyApprovalRequest?.(card.approvalId!);
        }
        await onRefreshCard?.();
      });
    };

    const canAct = Boolean(
      card.approvalId &&
        (onActOnCredentialApproval || api?.approveApprovalRequest || api?.denyApprovalRequest),
    );

    return (
      <Card
        accentStripe={
          card.cardState === "approved" || card.cardState === "consumed"
            ? "success"
            : card.cardState === "rejected" || card.cardState === "expired"
              ? "danger"
              : "warning"
        }
        className="p-4 space-y-3"
        data-testid="card-routine-webhook-secret"
        data-card-state={card.cardState}
      >
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5 min-w-0">
            <span
              className="bs-card-icon shrink-0"
              data-tone={
                card.cardState === "approved" || card.cardState === "consumed"
                  ? "success"
                  : card.cardState === "rejected" || card.cardState === "expired"
                    ? "danger"
                    : "warning"
              }
            >
              <KeyRound strokeWidth={1.75} />
            </span>
            <div className="min-w-0">
              <div className="text-h3 text-[var(--text-primary)]">
                {t("cardWebhookSecretTitle")}
              </div>
              {card.routineName && (
                <div className="text-caption text-[var(--text-secondary)] truncate">
                  {card.routineName}
                </div>
              )}
            </div>
          </div>
          <Badge tone={statusTone} size="sm">
            {statusLabel}
          </Badge>
        </div>

        <div className="rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] px-3 py-2 space-y-1.5 text-caption">
          {card.routineName && (
            <div className="flex items-baseline justify-between gap-2">
              <span className="text-[var(--text-tertiary)] shrink-0">
                {t("cardWebhookSecretRoutineLabel")}
              </span>
              <span className="text-[var(--text-primary)] font-medium text-right break-all">
                {card.routineName}
              </span>
            </div>
          )}
          {card.callbackUrl && (
            <div className="flex items-baseline justify-between gap-2">
              <span className="text-[var(--text-tertiary)] shrink-0">
                {t("cardWebhookSecretUrlLabel")}
              </span>
              <span className="font-mono text-[11.5px] text-[var(--text-primary)] text-right break-all">
                {card.callbackUrl}
              </span>
            </div>
          )}
          {card.reason && (
            <div className="flex items-baseline justify-between gap-2">
              <span className="text-[var(--text-tertiary)] shrink-0">
                {t("cardWebhookSecretReasonLabel")}
              </span>
              <span className="text-[var(--text-primary)] text-right break-words">
                {card.reason}
              </span>
            </div>
          )}
        </div>

        {errorText && (
          <div className="flex items-center gap-1.5 text-caption text-[var(--status-danger-fg)]">
            <AlertCircle size={13} />
            <span>{errorText}</span>
          </div>
        )}

        {isPending && (
          <div className="space-y-2.5 pt-0.5">
            <p className="text-[11.5px] leading-4 text-[var(--text-tertiary)]">
              {t("cardWebhookSecretOnceHint")}
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                disabled={disabled || !canAct}
                onClick={() => void handleWebhookSecretDecision("approve")}
              >
                {t("cardWebhookSecretApprove")}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                loading={busy}
                disabled={disabled || !canAct}
                onClick={() => void handleWebhookSecretDecision("deny")}
              >
                {t("cardWebhookSecretDeny")}
              </Button>
            </div>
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
