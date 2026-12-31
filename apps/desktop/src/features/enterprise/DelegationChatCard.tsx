import { useState } from "react";
import { ClipboardList, CornerUpLeft, Forward, Folder, RotateCcw } from "lucide-react";
import { Badge, Button } from "../../components/ui";
import type { DirectoryContact } from "./colleagueDirectory";
import { entTranslate, type EntKey } from "../../i18n/enterprise";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { ColleagueTag } from "./ColleagueTag";
import { hasForwardLimit } from "./delegationState";
import { directoryPosition } from "./client";
import type { DelegationStatus } from "./types";
import { StatusBadge, ErrorBar } from "./shared";

const actionLabels: Record<string, EntKey> = {
  send: "sendDelegation", accept: "accept", narrow_accept: "narrowAccept",
  reject: "reject", forward: "forward", cancel: "cancelDelegation",
  progress: "reportProgress", deliver: "deliver", approve: "acceptDelivery", rework: "requestRework",
};
const results: Record<string, EntKey> = {
  confirmed: "chatConfirmed", discarded: "chatDiscarded", replaced: "chatExpired",
  submitting: "chatSubmitting", failed: "chatFailed",
};

const editableText: Record<string, EntKey> = {
  send: "delegationInstructions", progress: "latestProgress", deliver: "delivery",
  reject: "reasonOptional", forward: "note", rework: "reworkFeedback",
};

// The mirror keeps the text at its natural height even when the chat pane resizes.
function DraftText({ label, value, disabled, onChange }: {
  label: string;
  value: string;
  disabled: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <span className="bs-delegation-copy" data-copy={value || label}>
      <textarea
        rows={1} aria-label={label} placeholder={label} disabled={disabled}
        value={value} onChange={(event) => onChange(event.currentTarget.value)}
      />
    </span>
  );
}

type CardData = {
  state: string;
  status?: DelegationStatus;
  task?: string;
  counterpart?: string;
  direction?: "inbound" | "outbound";
  recipient?: { displayName?: string; userId?: string; jobTitle?: string; department?: string };
  instructions?: string;
  progress?: { summaryText?: string };
  feedback?: string;
  delivery?: { summaryText?: string };
  scope?: { projectId?: string; allowedResources?: string[]; maxForwardDepth: number };
  proposal?: {
    title?: string;
    action: string;
    text?: string;
  };
};

export function DelegationChatCard({ data, contacts, messageId, api, locale, paused, onReply, refresh }: {
  contacts?: ReadonlyMap<string, DirectoryContact>;
  data: unknown;
  messageId: string;
  api: WorkspaceApi;
  locale: Locale;
  paused: boolean;
  onReply: () => void;
  refresh: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string>();
  const [error, setError] = useState<unknown>(null);
  const card = data as CardData;
  const t = (key: EntKey) => entTranslate(locale, key);
  const proposal = card.proposal;
  const action = proposal?.action;
  const label = action && Object.hasOwn(actionLabels, action) ? actionLabels[action] : null;
  const state = result ?? card.state;
  const notice = state === "notice";
  const pending = state === "pending" && Boolean(label);
  const [edits, setEdits] = useState<{ title?: string; text?: string }>({});
  const [editError, setEditError] = useState<unknown>();
  const textLabel = action && Object.hasOwn(editableText, action) ? editableText[action] : null;
  const editable = pending && textLabel;
  const showEdits = pending || (result === "confirmed" && card.state === "pending");
  const original = {
    title: proposal?.title ?? "", text: proposal?.text ?? "",
  };
  const draft = showEdits ? { ...original, ...edits } : original;
  const { title: draftTitle, text: draftText } = draft;
  const dirty = Object.keys(edits).length > 0;
  const invalid = (action === "send" && !draftTitle.trim()) ||
    (editable && action !== "reject" && action !== "forward" && !draftText.trim());
  const change = (next: typeof edits) => {
    setEditError(undefined);
    const changes = { ...next };
    if (changes.title === original.title) delete changes.title;
    if (changes.text === original.text) delete changes.text;
    setEdits(changes);
  };
  const confirmDraft = async () => {
    if (!api.requestJson || busy || paused || !pending || invalid) return;
    setEditError(undefined);
    setBusy(true);
    try {
      const response = await api.requestJson<{ state: string }>(
        "/api/enterprise/collab/chat/" + encodeURIComponent(messageId),
        { method: "POST", body: JSON.stringify({ confirm: true, ...(dirty && { edits }) }) },
      );
      setResult(response.state);
    } catch (err) {
      if (dirty && err instanceof BotSeatApiError) {
        // Older instances reject "edits". Never retry with the unedited proposal.
        if (err.status === 422) {
          setEditError(new Error(t("chatUpgradeToEdit")));
          return;
        }
        if (err.code === "delegation_chat_invalid" || err.code === "outbound_privacy_violation") {
          setEditError(err);
          return;
        }
      }
      setError(err);
      setResult("failed");
    } finally {
      setBusy(false);
      refresh();
    }
  };
  const scope = card.scope;
  const resourceLabels = scope?.allowedResources?.join(", ");
  const depth = pending && action === "send" ? undefined : scope?.maxForwardDepth;
  const recipient = card.recipient;
  // Confirmation shows the snapshot from the proposal, even if the directory has since changed.
  const person = recipient ? {
    userId: recipient.userId ?? "",
    displayName: recipient.displayName ?? "",
    description: directoryPosition(recipient.department, recipient.jobTitle),
  } : card.counterpart ? contacts?.get(card.counterpart) ?? {
    userId: card.counterpart, displayName: "", description: "",
  } : null;
  const title = draftTitle || card.task || t("untitledDelegation");
  const details = [
    { label: t("chatRequest"), text: card.instructions !== title ? card.instructions : undefined },
    { label: t("latestProgress"), text: card.progress?.summaryText },
    { label: t("delivery"), text: card.delivery?.summaryText },
    { label: t("feedback"), text: card.feedback },
  ].filter(({ text }) => text);
  const isReceiver = card.direction === "inbound";
  const finished = state === "confirmed" || state === "discarded";
  const scopeSummary = (hasForwardLimit(depth) || resourceLabels || scope?.projectId) && (
    <div className="bs-delegation-scope">
      {hasForwardLimit(depth) && (
        <span><Forward aria-hidden="true" />{t("maxForwardDepth")} · {depth}</span>
      )}
      {resourceLabels && <span>{t("scopeResources")} · {resourceLabels}</span>}
      {scope?.projectId && (
        <span><Folder aria-hidden="true" />{t("scopeProject")} · {scope.projectId}</span>
      )}
    </div>
  );
  return (
    <section className="bs-delegation-record" aria-label={title}>
      <header className="flex flex-wrap items-start gap-x-2 gap-y-1">
        <div className="flex min-w-0 flex-[1_1_12rem] items-start gap-1.5">
          <ClipboardList className="mt-0.5 size-4 shrink-0 text-[var(--status-info-fg)]" aria-hidden="true" />
          <span className="shrink-0 text-[12px] leading-5 text-[var(--text-secondary)]">
            {notice ? t("chatNotice") : label ? t(label) : t("navDelegations")}
          </span>
          <h4 className="min-w-0 flex-1 text-[14px] font-semibold leading-5" aria-label={title}>
            {pending && action === "send" ? (
              <DraftText label={t("delegationTitle")} value={draftTitle} disabled={paused || busy}
                onChange={(title) => change({ ...edits, title })} />
            ) : title}
          </h4>
        </div>
        <div className="ml-auto flex flex-wrap items-center justify-end gap-1" aria-live="polite">
          {card.status && <StatusBadge status={card.status} t={t} />}
          {pending && <Badge size="sm" tone="warning">{t("chatDraft")}</Badge>}
          {finished && (
            <Badge size="sm" tone={state === "confirmed" ? "success" : "neutral"}>{t(results[state])}</Badge>
          )}
        </div>
      </header>
      {person && (
        <div className="flex min-w-0 items-center gap-1.5">
          {(recipient || card.direction) && (
            <span className="shrink-0 text-[12px] text-[var(--text-secondary)]">
              {recipient || !isReceiver ? t("to") : t("from")}
            </span>
          )}
          <ColleagueTag person={person} verify={pending && contacts?.get(person.userId)?.ambiguous} />
        </div>
      )}
      {details.map(({ label, text }) => (
        <p key={label} className="whitespace-pre-wrap">
          <span className="mr-1.5 text-[12px] text-[var(--text-secondary)]">{label}</span>
          {text}
        </p>
      ))}
      {editable ? (
        <DraftText label={t(editable)} value={draftText} disabled={paused || busy}
          onChange={(text) => change({ ...edits, text })} />
      ) : draftText && <p className="whitespace-pre-wrap">{draftText}</p>}
      {!pending && scopeSummary}
      <ErrorBar error={editError ?? error} t={t} />
      {!finished && (
        <footer className="flex flex-wrap items-center gap-x-2 gap-y-1 border-t border-[var(--border-hairline)] pt-1.5">
          {pending ? scopeSummary : (
            <span aria-live="polite" className="text-[12px] leading-4 text-[var(--text-secondary)]">
              {notice ? t("chatNoticeHint") : t(results[state] ?? "chatFailed")}
            </span>
          )}
          {pending && label && (
            <div className="ml-auto flex flex-wrap items-center justify-end gap-1">
              {dirty && (
                <Button
                  pill size="xs" variant="ghost" disabled={paused || busy}
                  leftIcon={<RotateCcw aria-hidden="true" />} onClick={() => change({})}
                >
                  {t("chatRestore")}
                </Button>
              )}
              <Button
                pill size="xs" variant="primary"
                disabled={!api.requestJson || busy || paused || Boolean(invalid)} onClick={confirmDraft}
              >
                {t(label)}
              </Button>
            </div>
          )}
          {(notice || state === "failed") && (
            <Button
              pill size="xs" variant="ghost" disabled={paused || busy} className="ml-auto"
              leftIcon={<CornerUpLeft aria-hidden="true" />} onClick={onReply}
            >
              {t("chatFollowUp")}
            </Button>
          )}
        </footer>
      )}
    </section>
  );
}
