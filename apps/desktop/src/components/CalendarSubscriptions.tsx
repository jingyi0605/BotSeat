import { useEffect, useRef, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { CalendarPlus, Copy, X } from "lucide-react";
import { Button, Input, Spinner } from "./ui";
import type { WorkspaceApi } from "../lib/api-client";
import type { CalendarFeedRecord, CalendarSyncAccountRecord } from "../lib/types";
import { translate, type AppMessageKey } from "../i18n";
import type { Locale } from "../lib/theme";

type Props = { api: WorkspaceApi; locale: Locale; disabled?: boolean };
type Target = { kind: "feed" | "account"; id: string; name: string; action: "rotate" | "revoke" };
type Created = CalendarFeedRecord | CalendarSyncAccountRecord;

function SetupValues({
  result,
  locale,
  done,
}: {
  result: Created;
  locale: Locale;
  done: () => void;
}) {
  const t = (k: AppMessageKey) => translate(locale, k);
  const [notice, setNotice] = useState<AppMessageKey>();
  async function copy(value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setNotice("copied");
    } catch {
      setNotice("calCopyError");
    }
  }
  const field = (key: AppMessageKey, value: string) => (
    <div className="flex items-center gap-2">
      <label className="flex-1 min-w-0">
        {t(key)}
        <Input readOnly value={value} onFocus={(e) => e.currentTarget.select()} />
      </label>
      <Button
        size="xs"
        variant="secondary"
        aria-label={t("copy") + " " + t(key)}
        onClick={() => void copy(value)}
      >
        <Copy size={14} />
      </Button>
    </div>
  );
  return (
    <section className="space-y-3 text-body-sm">
      <strong>{"url" in result ? result.name : result.label}</strong>
      <p>{t("calOnce")}</p>
      {"url" in result ? (
        field("calUrl", result.url)
      ) : (
        <>
          {result.insecureTransport && (
            <p role="alert" className="text-[var(--status-warning-fg)]">
              {t("calInsecure")}
            </p>
          )}
          {field("calServer", result.caldavUrl)}
          {field("calUsername", result.username)}
          {field("calPassword", result.passwordOnce ?? "")}
        </>
      )}
      {notice && <p role="status">{t(notice)}</p>}
      <Button size="sm" onClick={done}>
        {t("calFinish")}
      </Button>
    </section>
  );
}

export function CalendarSubscriptions({
  api,
  locale,
  disabled,
  onWriting,
}: Props & { onWriting?: (writing: boolean) => void }) {
  const activeApi = useRef(api);
  const t = (k: AppMessageKey) => translate(locale, k);
  const [feeds, setFeeds] = useState<CalendarFeedRecord[]>([]);
  const [accounts, setAccounts] = useState<CalendarSyncAccountRecord[]>([]);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<AppMessageKey>();
  const [seq, setSeq] = useState(0);
  const [name, setName] = useState("");
  const [writable, setWritable] = useState(false);
  const [pending, setPending] = useState<Target>();
  const [created, setCreated] = useState<Created>();
  useEffect(() => {
    let active = true;
    if (activeApi.current !== api) {
      setName("");
      setWritable(false);
      activeApi.current = api;
    }
    setFeeds([]);
    setAccounts([]);
    setBusy(true);
    setError(undefined);
    setPending(undefined);
    setCreated(undefined);
    Promise.all([api.listCalendarFeeds?.() ?? [], api.listCalendarSyncAccounts?.() ?? []])
      .then(([f, a]) => {
        if (active) {
          setFeeds(f);
          setAccounts(a);
        }
      })
      .catch(() => {
        if (active) setError("calLoadError");
      })
      .finally(() => {
        if (active) setBusy(false);
      });
    return () => {
      active = false;
    };
  }, [api, seq]);
  async function run(work: () => Promise<Created | void>) {
    if (busy || disabled) return;
    setBusy(true);
    setError(undefined);
    onWriting?.(true);
    try {
      const result = await work();
      if (activeApi.current !== api) return;
      setPending(undefined);
      setName("");
      setWritable(false);
      if (result) setCreated(result);
      else setSeq((v) => v + 1);
    } catch {
      if (activeApi.current === api) setError("calWriteError");
    } finally {
      onWriting?.(false);
      if (activeApi.current === api) setBusy(false);
    }
  }
  function confirm(target: Target) {
    const { kind, id, action } = target;
    if (kind === "feed")
      return action === "rotate" ? api.rotateCalendarFeed!(id) : api.deleteCalendarFeed!(id);
    return action === "rotate"
      ? api.rotateCalendarSyncAccount!(id)
      : api.deleteCalendarSyncAccount!(id);
  }
  if (created && activeApi.current === api && !disabled)
    return (
      <SetupValues
        result={created}
        locale={locale}
        done={() => {
          setCreated(undefined);
          setSeq((v) => v + 1);
        }}
      />
    );
  const controls = (kind: Target["kind"], id: string, name: string, meta: string) => {
    const rotate = kind === "feed" ? api.rotateCalendarFeed : api.rotateCalendarSyncAccount;
    const revoke = kind === "feed" ? api.deleteCalendarFeed : api.deleteCalendarSyncAccount;
    return (
      <li
        key={id}
        className="flex items-center gap-2 flex-wrap py-2 border-t border-[var(--border-hairline)]"
      >
        <div className="flex-1 break-all">
          <strong>{name}</strong>
          <p className="text-caption text-[var(--text-tertiary)]">{meta}</p>
        </div>
        {rotate && (
          <Button
            variant="ghost"
            size="xs"
            onClick={() => setPending({ kind, id, name, action: "rotate" })}
          >
            {t("calRotate")}
          </Button>
        )}
        {revoke && (
          <Button
            variant="ghost"
            size="xs"
            onClick={() => setPending({ kind, id, name, action: "revoke" })}
          >
            {t("calRevoke")}
          </Button>
        )}
      </li>
    );
  };
  return (
    <div className="text-body-sm space-y-3">
      {error && (
        <div role="alert" className="text-[var(--status-danger-fg)]">
          {t(error)}{" "}
          <Button size="xs" variant="ghost" onClick={() => setSeq((v) => v + 1)}>
            {t("retry")}
          </Button>
        </div>
      )}
      {busy && <Spinner size={16} />}
      {pending ? (
        <div className="space-y-3">
          <strong>{pending.name}</strong>
          <p>{t("calConfirm")}</p>
          <div className="flex gap-2">
            <Button
              variant="secondary"
              disabled={busy}
              size="sm"
              onClick={() => setPending(undefined)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={busy || disabled}
              onClick={() => void run(() => confirm(pending))}
            >
              {t(pending.action === "rotate" ? "calRotate" : "calRevoke")}
            </Button>
          </div>
        </div>
      ) : (
        error !== "calLoadError" && (
          <fieldset disabled={disabled || busy} className="min-w-0 space-y-4">
            <Input
              aria-label={t("calName")}
              placeholder={t("calName")}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
            <section className="space-y-2">
              <strong>{t("settingsGoalsCalendarFeedsTitle")}</strong>
              <p className="text-caption text-[var(--text-secondary)]">
                {t("settingsGoalsCalendarFeedsDesc")}
              </p>
              {api.createCalendarFeed && (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={!name.trim()}
                  onClick={() => void run(() => api.createCalendarFeed!(name.trim()))}
                >
                  {t("settingsGoalsCalendarFeedsAddBtn")}
                </Button>
              )}
              <ul>
                {feeds.map((f) =>
                  controls("feed", f.id, f.name, new Date(f.createdAt).toLocaleDateString(locale)),
                )}
              </ul>
            </section>
            <section className="space-y-2">
              <strong>{t("settingsGoalsCalendarCaldavTitle")}</strong>
              <label className="flex gap-2 items-center">
                <input
                  type="checkbox"
                  checked={writable}
                  onChange={(e) => setWritable(e.target.checked)}
                />
                {t("calWritable")}
              </label>
              {api.createCalendarSyncAccount && (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={!name.trim()}
                  onClick={() =>
                    void run(() => api.createCalendarSyncAccount!(name.trim(), writable))
                  }
                >
                  {t("settingsGoalsCalendarCaldavAddBtn")}
                </Button>
              )}
              <ul>
                {accounts.map((a) =>
                  controls(
                    "account",
                    a.id,
                    a.label,
                    a.username + " · " + a.caldavUrl + (a.writable ? "" : " · " + t("readOnly")),
                  ),
                )}
              </ul>
            </section>
          </fieldset>
        )
      )}
    </div>
  );
}

export function SubscriptionDialog(props: Props) {
  const [writing, setWriting] = useState(false);
  const [open, setOpen] = useState(false);
  const t = (k: AppMessageKey) => translate(props.locale, k);
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(value) => {
        if (!writing) setOpen(value);
      }}
    >
      <Dialog.Trigger asChild>
        <Button variant="secondary" size="sm" leftIcon={<CalendarPlus size={15} />}>
          {t("calSubscriptions")}
        </Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="bs-dialog-overlay" />
        <Dialog.Content className="bs-dialog go-modal">
          <Dialog.Close disabled={writing} aria-label={t("close")} className="go-modal-close">
            <X size={16} aria-hidden />
          </Dialog.Close>
          <div className="go-modal-body">
            <Dialog.Title className="go-modal-title mb-2">{t("calSubscriptions")}</Dialog.Title>
            <Dialog.Description className="text-body-sm text-[var(--text-secondary)] mb-4">
              {t("calSubtitle")}
            </Dialog.Description>
            <CalendarSubscriptions {...props} onWriting={setWriting} />
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
