import * as Dialog from "@radix-ui/react-dialog";
import {
  ArrowUp,
  Blocks,
  Bot,
  CalendarClock,
  CalendarDays,
  CheckSquare,
  FolderOpen,
  Inbox,
  Paperclip,
  Target,
  Users,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";

type Mode = "auto" | "standard" | "todo" | "group";
type Destination = "bot" | "calendar" | "routines" | "inbox" | "library" | "plugins";

interface Props {
  open: boolean;
  onClose: () => void;
  onNavigate: (target: Destination) => void;
  onCreated: (created: { channelId?: string; outcomeId?: string }) => void;
  api: WorkspaceApi | null;
  locale: Locale;
  paused: boolean;
  bots: BotSummary[];
  pending: number;
  anchor: HTMLElement | null;
}

export function captureDraft(text: string, bots: BotSummary[]) {
  const active = bots.filter((b) => ["active", "running", "idle"].includes(b.status));
  const byName = new Map(active.map((b) => [b.name.replace(/\s+/g, "").toLowerCase(), b]));
  let mentioned: BotSummary | undefined;
  const body = text
    .replace(/(^|\s)@([\p{L}\p{N}:._-]+)/gu, (token, lead, name: string) => {
      const bot = byName.get(name.toLowerCase());
      if (!bot) return token;
      mentioned ??= bot;
      return lead;
    })
    .trim();
  return { body, mentioned, bot: mentioned ?? active.find((b) => b.isPrimary) ?? active[0] };
}

export function QuickCapture({
  open,
  onClose,
  onNavigate,
  onCreated,
  api,
  locale,
  paused,
  bots,
  pending,
  anchor,
}: Props) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [text, setText] = useState("");
  const [mode, setMode] = useState<Mode>("auto");
  const [members, setMembers] = useState<string[]>([]);
  const [files, setFiles] = useState<File[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [position, setPosition] = useState({ left: 10, top: 52 });
  const input = useRef<HTMLTextAreaElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const requestId = useRef("");
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  useEffect(() => {
    if (!open) return;
    const update = () => {
      const rect = anchor?.getBoundingClientRect();
      setPosition({ left: Math.max(8, (rect?.right || 0) - 316), top: (rect?.bottom || 46) + 6 });
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [open, anchor]);

  const group = mode === "group";
  const draft = captureDraft(text, bots);
  const empty = !text.trim() && !files.length;
  const menu = mode === "auto" && empty;
  const labels = {
    auto: "captureAuto",
    standard: "addMenuNewOutcome",
    todo: "captureTodo",
    group: "captureGroup",
  } as const;
  function changed() {
    requestId.current = "";
    setError("");
  }
  function switchMode(next: Mode) {
    changed();
    setMode(next);
    input.current?.focus();
  }
  function addFiles(items: File[]) {
    const next = [...files, ...items];
    if (next.length > 10 || next.reduce((n, f) => n + f.size, 0) > 200 * 1024 * 1024) {
      setError(t("captureLimit"));
      return;
    }
    changed();
    setFiles(next);
  }
  const disabled =
    busy ||
    !api ||
    paused ||
    (group
      ? !text.trim() || members.length === 0
      : !draft.body && (mode !== "auto" || !files.length));
  async function submit() {
    if (disabled || !api) return;
    if (mode === "standard" && !draft.bot) {
      setError(t("captureNeedsBot"));
      return;
    }
    setBusy(true);
    setError("");
    try {
      let channelId: string | undefined;
      let outcomeId: string | undefined;
      if (group && api.createGroup) {
        channelId = await api.createGroup(text.trim(), members);
      } else if (!group) {
        requestId.current ||= crypto.randomUUID();
        const attachments = [];
        for (const file of files) {
          const bytes = new Uint8Array(await file.arrayBuffer());
          if (!mounted.current) return;
          const meta = await api.uploadAsset(file.name, file.type, bytes);
          attachments.push({
            sha256: meta.sha256,
            fileName: file.name,
            mimeType: meta.mimeType,
            byteSize: meta.byteSize,
          });
        }
        if (!mounted.current) return;
        const bot = mode === "todo" ? draft.mentioned : draft.bot;
        const result = await api.createOutcomeIntake(draft.body, bot?.name ?? "", attachments, {
          clientRequestId: requestId.current,
          botId: bot?.id,
          kind: mode,
        });
        outcomeId = result.id;
      }
      if (!mounted.current) return;
      setText("");
      setMembers([]);
      setFiles([]);
      setMode("auto");
      changed();
      onClose();
      onCreated({ channelId, outcomeId });
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
    } finally {
      setBusy(false);
    }
  }
  const actions = [
    ["bot", "addMenuNewBot", Bot],
    ["group", "captureGroup", Users],
    ["standard", "addMenuNewOutcome", Target],
    ["todo", "captureTodo", CheckSquare],
    ["calendar", "goalCalendar", CalendarDays],
    ["routines", "navRoutines", CalendarClock],
    ["inbox", "navInbox", Inbox],
    ["library", "navLibrary", FolderOpen],
    ["plugins", "navPlugins", Blocks],
  ] as const;
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(value) => {
        if (!value && !busy) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[var(--z-popover)]" />
        <Dialog.Content
          aria-describedby={undefined}
          className="bs-glass-overlay bs-menu fixed overflow-y-auto w-[min(316px,calc(100vw-16px))]"
          style={{ ...position, maxHeight: "calc(100dvh - 72px)" }}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            input.current?.focus();
          }}
          onCloseAutoFocus={(e) => {
            if (anchor?.isConnected) {
              e.preventDefault();
              anchor.focus();
            }
          }}
        >
          <Dialog.Title className="sr-only">{t("captureTitle")}</Dialog.Title>
          <div className="p-2">
            <textarea
              ref={input}
              rows={menu ? 2 : 4}
              disabled={busy || paused}
              aria-label={t(group ? "captureGroupName" : "captureTitle")}
              placeholder={t(
                group ? "captureGroupName" : mode === "auto" ? "captureHint" : labels[mode],
              )}
              className="block w-full resize-none bg-transparent outline-none text-sm leading-6 select-text"
              value={text}
              onChange={(e) => {
                changed();
                setText(e.target.value);
              }}
              onPaste={(e) => {
                if (!group && e.clipboardData.files.length) {
                  e.preventDefault();
                  addFiles(Array.from(e.clipboardData.files));
                }
              }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  if (!e.repeat) void submit();
                }
              }}
            />
            {group &&
              bots
                .filter((b) => ["active", "running", "idle"].includes(b.status))
                .map((b) => (
                  <label key={b.id} className="flex items-center gap-2 py-1 text-sm">
                    <input
                      type="checkbox"
                      disabled={busy}
                      checked={members.includes(b.id)}
                      onChange={(e) =>
                        setMembers(
                          e.target.checked
                            ? [...members, b.id]
                            : members.filter((id) => id !== b.id),
                        )
                      }
                    />
                    {b.name}
                  </label>
                ))}
            {files.map((file, i) => (
              <button
                key={i}
                disabled={busy}
                className="flex max-w-full items-center gap-1 text-xs"
                aria-label={t("attachRemoveFile").replace("{name}", file.name)}
                onClick={() => {
                  changed();
                  setFiles(files.filter((_, idx) => idx !== i));
                }}
              >
                <span className="truncate">{file.name}</span>
                <X size={13} />
              </button>
            ))}
            <div className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
              {!group && (
                <>
                  <input
                    hidden
                    ref={picker}
                    type="file"
                    multiple
                    onChange={(e) => {
                      addFiles(Array.from(e.target.files ?? []));
                      e.target.value = "";
                    }}
                  />
                  <button
                    disabled={busy || paused}
                    aria-label={t("attachBtnLabel")}
                    onClick={() => picker.current?.click()}
                    className="p-1"
                  >
                    <Paperclip size={15} />
                  </button>
                </>
              )}
              {mode === "auto" ? (
                <span>{t("captureAuto")}</span>
              ) : (
                <button
                  disabled={busy}
                  className="flex items-center gap-1"
                  onClick={() => switchMode("auto")}
                >
                  {t(labels[mode])}
                  <X size={13} />
                </button>
              )}
              <button
                disabled={disabled}
                onClick={() => void submit()}
                aria-label={t("captureSubmit")}
                className="ml-auto rounded-full bg-[var(--accent)] text-[var(--accent-fg)] p-1.5 disabled:opacity-35"
              >
                <ArrowUp size={16} />
              </button>
            </div>
            {error && (
              <p role="alert" className="text-xs text-[var(--status-danger-fg)] break-words">
                {error}
              </p>
            )}
          </div>
          {menu &&
            actions.map(([id, label, Icon]) =>
              id === "group" && !api?.createGroup ? null : (
                <div key={id}>
                  {(id === "bot" || id === "calendar") && <div className="bs-menu-separator" />}
                  <button
                    className="bs-menu-item w-full hover:bg-[var(--bg-surface-active)] focus-visible:bg-[var(--bg-surface-active)] max-md:min-h-11"
                    disabled={busy}
                    onClick={() => {
                      if (id === "standard" || id === "todo" || id === "group") switchMode(id);
                      else {
                        onClose();
                        onNavigate(id);
                      }
                    }}
                  >
                    <span className="bs-menu-item-icon">
                      <Icon strokeWidth={1.75} />
                    </span>
                    {t(label)}
                    {id === "inbox" && pending > 0 && <span className="ml-auto">{pending}</span>}
                  </button>
                </div>
              ),
            )}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
