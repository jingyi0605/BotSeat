import * as Dialog from "@radix-ui/react-dialog";
import { ArrowUp, Bot, Paperclip, Users, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { FileGlyph, fileGlyphVariant } from "../../components/ui/FileGlyph";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import { activeMention, filterComposeBots } from "../../lib/bot-dock-compose";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";

type Mode = "auto" | "group";
type Destination = "bot";

const VIEWPORT_MARGIN = 8;
const DEFAULT_WIDTH = 316;

interface PopupLayout {
  left: number;
  top: number;
  width: number;
}

function computePopupLayout(anchor: HTMLElement | null): PopupLayout {
  const viewportWidth = typeof window !== "undefined" ? window.innerWidth : 1024;
  const maxViewportWidth = Math.max(0, viewportWidth - VIEWPORT_MARGIN * 2);
  const width = Math.min(DEFAULT_WIDTH, maxViewportWidth);
  const rect = anchor?.getBoundingClientRect();
  if (rect && rect.width > 0 && rect.height > 0) {
    const maxLeft = Math.max(VIEWPORT_MARGIN, viewportWidth - VIEWPORT_MARGIN - width);
    const left = Math.min(maxLeft, Math.max(VIEWPORT_MARGIN, Math.round(rect.left)));
    return {
      left,
      top: Math.round(rect.bottom + 6),
      width,
    };
  }
  return {
    left: VIEWPORT_MARGIN,
    top: 52,
    width,
  };
}

function useFileObjectUrl(file: File, enabled: boolean): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (!enabled || typeof URL.createObjectURL !== "function") {
      setUrl(null);
      return;
    }
    let next: string;
    try {
      next = URL.createObjectURL(file);
    } catch {
      setUrl(null);
      return;
    }
    setUrl(next);
    return () => {
      if (typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(next);
      }
    };
  }, [file, enabled]);
  return url;
}

function QuickCaptureAttachment({
  file,
  busy,
  removeLabel,
  onRemove,
}: {
  file: File;
  busy: boolean;
  removeLabel: string;
  onRemove: () => void;
}) {
  const isImage = classifyAttachmentKind(file.name, file.type) === "image";
  const previewUrl = useFileObjectUrl(file, isImage);

  const removeButton = (
    <button
      type="button"
      disabled={busy}
      aria-label={removeLabel}
      title={removeLabel}
      onClick={onRemove}
      className="bs-attachment-remove disabled:pointer-events-none disabled:opacity-40"
    >
      <X className="size-3" strokeWidth={2.4} />
    </button>
  );

  if (isImage && previewUrl) {
    return (
      <div className="bs-composer-image" data-quick-capture-image="" title={file.name}>
        <img src={previewUrl} alt={file.name} className="size-full object-cover" />
        {removeButton}
      </div>
    );
  }

  return (
    <div className="bs-quick-capture-file" data-quick-capture-file="" title={file.name}>
      <FileGlyph variant={fileGlyphVariant(file.name, file.type)} />
      <span className="bs-quick-capture-file-name min-w-0 flex-1">{file.name}</span>
      {removeButton}
    </div>
  );
}

interface Props {
  open: boolean;
  onClose: () => void;
  onNavigate: (target: Destination) => void;
  onCreated: (created: { channelId?: string; outcomeId?: string }) => void;
  api: WorkspaceApi | null;
  locale: Locale;
  paused: boolean;
  bots: BotSummary[];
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
  anchor,
}: Props) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [text, setText] = useState("");
  const [caret, setCaret] = useState(0);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionDismissed, setMentionDismissed] = useState(false);
  const [mode, setMode] = useState<Mode>("auto");
  const [members, setMembers] = useState<string[]>([]);
  const [files, setFiles] = useState<File[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [layout, setLayout] = useState<PopupLayout>(() => computePopupLayout(anchor));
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
    if (!open) {
      setMentionDismissed(false);
      setMentionIndex(0);
    }
  }, [open]);
  useLayoutEffect(() => {
    if (!open) return;
    const update = () => {
      setLayout(computePopupLayout(anchor));
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [open, anchor]);

  const group = mode === "group";
  const activeBots = useMemo(
    () => bots.filter((b) => ["active", "running", "idle"].includes(b.status)),
    [bots],
  );
  const mention = !group && !mentionDismissed ? activeMention(text, caret) : null;
  const mentionOptions = useMemo(
    () => (mention ? filterComposeBots(activeBots, mention.query) : []),
    [activeBots, mention],
  );
  const activeMentionIndex = Math.min(mentionIndex, Math.max(0, mentionOptions.length - 1));
  const draft = captureDraft(text, bots);
  const empty = !text.trim() && !files.length;
  const menu = mode === "auto" && empty;
  const labels = {
    auto: "captureAuto",
    group: "captureGroup",
  } as const;
  function changed() {
    requestId.current = "";
    setError("");
  }
  function applyMention(bot: BotSummary) {
    if (!mention) return;
    const handle = bot.name.replace(/\s+/g, "");
    const before = text.slice(0, mention.start);
    const after = text.slice(mention.end);
    const spacer = after.length > 0 && /^\s/.test(after) ? "" : " ";
    const inserted = `@${handle}${spacer}`;
    const nextText = before + inserted + after;
    const nextCaret = before.length + inserted.length;
    changed();
    setText(nextText);
    setCaret(nextCaret);
    setMentionIndex(0);
    setMentionDismissed(false);
    requestAnimationFrame(() => {
      const el = input.current;
      el?.focus();
      el?.setSelectionRange(nextCaret, nextCaret);
    });
  }
  function switchMode(next: Mode) {
    changed();
    setMode(next);
    setMentionDismissed(false);
    setMentionIndex(0);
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
    (group ? !text.trim() || members.length === 0 : !draft.body && !files.length);
  async function submit() {
    if (disabled || !api) return;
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
        const bot = draft.bot;
        const result = await api.createOutcomeIntake(draft.body, bot?.name ?? "", attachments, {
          clientRequestId: requestId.current,
          botId: bot?.id,
          botSpecified: Boolean(draft.mentioned),
          kind: "auto",
        });
        outcomeId = result.id;
      }
      if (!mounted.current) return;
      setText("");
      setCaret(0);
      setMentionIndex(0);
      setMentionDismissed(false);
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
          data-side="bottom"
          className="bs-glass-overlay bs-menu fixed overflow-y-auto min-w-0"
          style={{
            left: layout.left,
            top: layout.top,
            width: layout.width,
            minWidth: 0,
            transformOrigin: "top left",
            maxHeight: `calc(100dvh - ${layout.top + 16}px)`,
          }}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            input.current?.focus();
          }}
          onCloseAutoFocus={(e) => {
            e.preventDefault();
          }}
          onEscapeKeyDown={(e) => {
            if (mention !== null) {
              e.preventDefault();
              setMentionDismissed(true);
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
                const nextValue = e.target.value;
                setText(nextValue);
                setCaret(e.target.selectionStart ?? nextValue.length);
                setMentionDismissed(false);
                setMentionIndex(0);
              }}
              onSelect={(e) => {
                setCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length);
              }}
              onPaste={(e) => {
                if (!group && e.clipboardData.files.length) {
                  e.preventDefault();
                  addFiles(Array.from(e.clipboardData.files));
                }
              }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                if (mention !== null) {
                  if (e.key === "Escape") {
                    e.preventDefault();
                    e.stopPropagation();
                    setMentionDismissed(true);
                    return;
                  }
                  if (mentionOptions.length > 0) {
                    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                      e.preventDefault();
                      const step = e.key === "ArrowDown" ? 1 : -1;
                      setMentionIndex(
                        (current) =>
                          (current + step + mentionOptions.length) % mentionOptions.length,
                      );
                      return;
                    }
                    if (!e.shiftKey && (e.key === "Enter" || e.key === "Tab")) {
                      e.preventDefault();
                      if (e.key === "Enter" && e.repeat) return;
                      const chosen = mentionOptions[activeMentionIndex];
                      if (chosen) applyMention(chosen);
                      return;
                    }
                  }
                }
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  if (!e.repeat) void submit();
                }
              }}
            />
            {group &&
              activeBots.map((b) => (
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
            {files.length > 0 && (
              <div
                className="bs-quick-capture-attachments"
                data-testid="quick-capture-attachments"
              >
                {files.map((file, i) => (
                  <QuickCaptureAttachment
                    key={`${file.name}-${file.size}-${file.lastModified}-${i}`}
                    file={file}
                    busy={busy}
                    removeLabel={t("attachRemoveFile").replace("{name}", file.name)}
                    onRemove={() => {
                      changed();
                      setFiles(files.filter((_, idx) => idx !== i));
                    }}
                  />
                ))}
              </div>
            )}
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
          {mention !== null && (
            <div>
              <div className="bs-menu-separator" />
              <div
                role="listbox"
                aria-label={t("mentionSuggestionsLabel")}
                data-testid="quick-capture-mention-list"
                className="max-h-[220px] overflow-y-auto p-1 space-y-0.5"
              >
                {mentionOptions.length === 0 ? (
                  <div className="px-2.5 py-2 text-xs text-[var(--text-tertiary)]">
                    {t("mentionNoMatches")}
                  </div>
                ) : (
                  mentionOptions.map((bot, idx) => {
                    const active = idx === activeMentionIndex;
                    const subtitle = bot.title || bot.description;
                    return (
                      <button
                        key={bot.id}
                        type="button"
                        role="option"
                        aria-selected={active}
                        data-testid={`quick-capture-mention-${bot.id}`}
                        onMouseDown={(e) => {
                          e.preventDefault();
                          applyMention(bot);
                        }}
                        onPointerMove={() => setMentionIndex(idx)}
                        className={`w-full flex items-center gap-2.5 rounded-[8px] px-2.5 py-1.5 text-left transition-colors cursor-pointer ${
                          active
                            ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]"
                            : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                        }`}
                      >
                        <span className="size-5 shrink-0 grid place-items-center overflow-hidden rounded-full">
                          <BotAvatar
                            icon={bot.icon}
                            color={bot.color}
                            avatarUrl={bot.avatarUrl}
                            fallbackName={bot.name}
                            size={20}
                          >
                            <span
                              className="size-5 rounded-full inline-flex items-center justify-center text-[10px] font-semibold"
                              style={{
                                background: "var(--avatar-indigo)",
                                color: "var(--avatar-fg)",
                              }}
                            >
                              {bot.name.slice(0, 1).toUpperCase()}
                            </span>
                          </BotAvatar>
                        </span>
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-[13px] font-medium leading-[18px] text-[var(--text-primary)]">
                            {bot.name}
                          </span>
                          {subtitle ? (
                            <span className="block truncate text-[11px] leading-[15px] text-[var(--text-tertiary)]">
                              {subtitle}
                            </span>
                          ) : null}
                        </span>
                      </button>
                    );
                  })
                )}
              </div>
            </div>
          )}
          {menu &&
            actions.map(([id, label, Icon]) =>
              id === "group" && !api?.createGroup ? null : (
                <div key={id}>
                  {id === "bot" && <div className="bs-menu-separator" />}
                  <button
                    className="bs-menu-item w-full hover:bg-[var(--bg-surface-active)] focus-visible:bg-[var(--bg-surface-active)] max-md:min-h-11"
                    disabled={busy}
                    onClick={() => {
                      if (id === "group") switchMode("group");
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
                  </button>
                </div>
              ),
            )}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
