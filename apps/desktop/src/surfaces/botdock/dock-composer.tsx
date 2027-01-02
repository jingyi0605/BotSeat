import { invoke } from "@tauri-apps/api/core";
import { FileText } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent,
} from "react";
import {
  activeMention,
  composeMessage,
  composeTarget,
  filterComposeBots,
  removeMention,
} from "../../lib/bot-dock-compose";
import { translate, type AppMessageKey } from "../../i18n";
import { formatByteSize } from "../../lib/attachments";
import { DockBotAvatar } from "./DockBotAvatar";
import type { Locale } from "../../lib/theme";
import {
  formatSurfaceError,
  isTauriRuntime,
  type BotDockDroppedFileItem,
  type BotDockRosterItem,
  type BotDockSendMode,
  type BotDockSendPayload,
} from "./types";

const INPUT_MAX_HEIGHT = 140;
/** Mirrors the Rust-side limit on staged attachments. */
const MAX_ATTACHMENTS = 10;

type Status = "idle" | "sending" | "failed" | "invalid";

/** A staged file waiting under the input until the message is sent. */
export interface DockAttachment extends BotDockDroppedFileItem {
  /** Object URL for a pasted image this page can draw. */
  previewUrl?: string;
}

export interface DockComposerDelivery {
  /** Resolves once the host accepted the message; rejects with the failure. */
  deliver: (payload: BotDockSendPayload) => Promise<void>;
  /** The host confirms delivery later through `botdock:delivery-result`. */
  confirmsAsync: boolean;
}

/**
 * The composer's draft and send. It lives above the panel, so what was typed survives closing the
 * panel, and a send still finishes (or fails visibly) after the person clicked away.
 */
export function useDockComposer(roster: BotDockRosterItem[]) {
  const [text, setText] = useState("");
  const [targetId, setTargetId] = useState<string | null>(null);
  const [goalMode, setGoalMode] = useState(false);
  const [status, setStatus] = useState<Status>("idle");
  const [detail, setDetail] = useState<string | null>(null);
  const [attachments, setAttachments] = useState<DockAttachment[]>([]);
  const attachmentsRef = useRef<DockAttachment[]>([]);
  attachmentsRef.current = attachments;
  const busy = useRef(false);

  const change = useCallback((next: string) => {
    setText(next);
    setStatus((current) => (current === "failed" || current === "invalid" ? "idle" : current));
  }, []);

  /** Replaces the staged list with what the host reports (dropped files, initial state). */
  const replaceAttachments = useCallback((files: BotDockDroppedFileItem[]) => {
    setAttachments((current) => {
      const previews = new Map(current.map((item) => [item.id, item.previewUrl]));
      return files.map((file) => ({ ...file, previewUrl: previews.get(file.id) }));
    });
  }, []);

  const revoke = (items: readonly DockAttachment[]) => {
    for (const item of items) if (item.previewUrl) URL.revokeObjectURL(item.previewUrl);
  };

  /** Stages pasted files up to the limit; anything left out is reported. */
  const addPasted = useCallback(async (files: readonly File[]) => {
    let rejected = false;
    const accepted: DockAttachment[] = [];
    for (const file of files) {
      if (attachmentsRef.current.length + accepted.length >= MAX_ATTACHMENTS) {
        rejected = true;
        continue;
      }
      const fileName = file.name.trim() || "pasted-file.bin";
      const bytes = new Uint8Array(await file.arrayBuffer());
      const previewUrl = file.type.startsWith("image/") ? URL.createObjectURL(file) : undefined;
      try {
        const meta = isTauriRuntime()
          ? await invoke<BotDockDroppedFileItem>("botdock_stage_inline_file", bytes, {
              headers: { "x-file-name": encodeURIComponent(fileName) },
            })
          : {
              id: `paste-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
              fileName,
              mimeType: file.type || "application/octet-stream",
              byteSize: bytes.byteLength,
            };
        accepted.push({ ...meta, previewUrl });
      } catch {
        if (previewUrl) URL.revokeObjectURL(previewUrl);
        rejected = true;
      }
    }
    if (accepted.length > 0) setAttachments((current) => [...current, ...accepted]);
    setStatus(rejected ? "invalid" : "idle");
  }, []);

  const removeAttachment = useCallback((id: string) => {
    setAttachments((current) => {
      revoke(current.filter((item) => item.id === id));
      return current.filter((item) => item.id !== id);
    });
    setStatus((current) => (current === "invalid" ? "idle" : current));
    // The host keeps the staged bytes; drop them too, or the next state refresh brings the chip back.
    if (isTauriRuntime()) void invoke("botdock_discard_dropped", { id }).catch(() => {});
  }, []);

  const reset = useCallback(() => {
    revoke(attachmentsRef.current);
    setAttachments([]);
    setText("");
    setTargetId(null);
    setGoalMode(false);
    setDetail(null);
    busy.current = false;
    setStatus("idle");
  }, []);

  const fail = useCallback((message?: string | null) => {
    busy.current = false;
    setDetail(message ?? null);
    setStatus("failed");
  }, []);

  /** Sends through `delivery`; the host may confirm later via {@link settle}. */
  const send = useCallback(
    async (delivery: DockComposerDelivery) => {
      if (busy.current) return;
      const message = composeMessage(text, roster, targetId, attachments.length > 0);
      if (!message) return;
      busy.current = true;
      setDetail(null);
      setStatus("sending");
      const mode: BotDockSendMode = goalMode ? "outcome" : "chat";
      try {
        await delivery.deliver({
          ...message,
          mode,
          droppedIds: attachments.map((item) => item.id),
        });
        if (!delivery.confirmsAsync) reset();
      } catch (err) {
        fail(formatSurfaceError(err, ""));
      }
    },
    [attachments, fail, goalMode, reset, roster, targetId, text],
  );

  /** The host's answer for a queued send. */
  const settle = useCallback(
    (ok: boolean, error?: string) => {
      if (ok) reset();
      else fail(error);
    },
    [fail, reset],
  );

  return {
    text,
    change,
    targetId,
    setTargetId,
    goalMode,
    setGoalMode,
    status,
    detail,
    send,
    settle,
    fail,
    attachments,
    replaceAttachments,
    addPasted,
    removeAttachment,
  };
}

export type DockComposerModel = ReturnType<typeof useDockComposer>;

function MiniAvatar({ bot }: { bot: BotDockRosterItem }) {
  return <DockBotAvatar bot={bot} size={20} className="dock-mini" />;
}

/**
 * The panel beside the capsule: an input addressed to the main Bot unless an `@Bot` or the target
 * chip says otherwise. Enter sends, Shift+Enter adds a line, Tab switches chat/goal mode, Escape
 * closes the list and then the panel. Pasted or dropped files wait under the input.
 */
export function DockComposer({
  locale,
  roster,
  model,
  delivery,
  visible = true,
  onClose,
}: {
  locale: Locale;
  roster: BotDockRosterItem[];
  model: DockComposerModel;
  delivery: DockComposerDelivery;
  visible?: boolean;
  onClose: () => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const {
    text,
    change,
    targetId,
    setTargetId,
    goalMode,
    setGoalMode,
    status,
    detail,
    send,
    attachments,
    addPasted,
    removeAttachment,
  } = model;
  const chatModeLabel = t("botdockModeChat");
  const goalModeLabel = t("botdockModeOutcome");
  const placeholder = goalMode ? t("botdockGoalPlaceholder") : t("botdockComposerPlaceholder");
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [caret, setCaret] = useState(text.length);
  const [chipOpen, setChipOpen] = useState(false);
  // An Escape closes the list for what is typed; typing on opens it again.
  const [dismissed, setDismissed] = useState(false);
  const [index, setIndex] = useState(0);

  // The window takes focus a moment after the panel appears.
  useEffect(() => {
    const focus = () => inputRef.current?.focus();
    const blur = () => {
      setChipOpen(false);
      setDismissed(true);
      setIndex(0);
    };
    focus();
    window.addEventListener("focus", focus);
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("focus", focus);
      window.removeEventListener("blur", blur);
    };
  }, []);

  // Re-focus the textarea whenever the pre-warmed composer window transitions from hidden -> visible.
  useEffect(() => {
    if (!visible) {
      setChipOpen(false);
      setDismissed(false);
      setIndex(0);
      return;
    }
    const raf = requestAnimationFrame(() => inputRef.current?.focus());
    return () => cancelAnimationFrame(raf);
  }, [visible]);

  // Return focus for a retry after a send fails.
  useEffect(() => {
    if (status === "failed" || status === "invalid") inputRef.current?.focus();
  }, [status]);

  const mention = dismissed ? null : activeMention(text, caret);
  const options = filterComposeBots(roster, mention?.query ?? "");
  const listOpen = options.length > 0 && (chipOpen || mention !== null);

  // Escape closes the list first, then the panel, wherever the focus is.
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (listOpen) {
        setChipOpen(false);
        setDismissed(true);
      } else onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [listOpen, onClose]);

  // The input grows with its content, up to a limit.
  useLayoutEffect(() => {
    const input = inputRef.current;
    if (!input) return;
    input.style.height = "auto";
    input.style.height = `${Math.min(input.scrollHeight, INPUT_MAX_HEIGHT)}px`;
  }, [text]);

  const target = composeTarget(text, roster, targetId);
  const locked = status === "sending";
  const canSend =
    !locked && composeMessage(text, roster, targetId, attachments.length > 0) !== null;

  const pick = (bot: BotDockRosterItem) => {
    let next = text;
    let nextCaret = caret;
    if (mention) {
      const removed = removeMention(text, mention);
      next = removed.text;
      nextCaret = removed.caret;
    }
    change(next);
    setCaret(nextCaret);
    setTargetId(bot.id);
    setChipOpen(false);
    setDismissed(false);
    requestAnimationFrame(() => {
      const input = inputRef.current;
      input?.focus();
      input?.setSelectionRange(nextCaret, nextCaret);
    });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // An IME is still choosing characters: Enter confirms its candidate, not the message.
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (listOpen) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setIndex((current) => (current + step + options.length) % options.length);
        return;
      }
      const selectingMention = event.key === "Enter" && mention !== null;
      if (!event.shiftKey && (event.key === "Tab" || selectingMention)) {
        event.preventDefault();
        if (selectingMention && event.repeat) return;
        const bot = options[Math.min(index, options.length - 1)];
        if (bot) pick(bot);
        return;
      }
    }
    if (
      event.key === "Tab" &&
      !event.shiftKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey
    ) {
      event.preventDefault();
      if (!event.repeat) setGoalMode((current) => !current);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      if (!event.repeat) void send(delivery);
    }
  };

  const statusText =
    status === "failed"
      ? detail || t("botdockDeliveryFailed")
      : status === "invalid"
        ? t("botdockAttachmentInvalid")
        : "";

  // Copied files (a screenshot, a picture from a page, files from the file manager) are attached;
  // anything else pastes as the text it is.
  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = [...event.clipboardData.files];
    if (files.length === 0) return;
    event.preventDefault();
    void addPasted(files);
  };

  const activeIndex = Math.min(index, Math.max(0, options.length - 1));

  return (
    <div className="dock-composer" data-goal-mode={goalMode ? "true" : undefined} role="dialog">
      {roster.length === 0 ? (
        <p className="dock-composer-empty">{t("botdockEmptyRoster")}</p>
      ) : (
        <>
          <textarea
            aria-label={placeholder}
            className="dock-input"
            disabled={locked}
            onChange={(event) => {
              change(event.target.value);
              setCaret(event.target.selectionStart);
              setDismissed(false);
              setIndex(0);
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
            onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
            placeholder={placeholder}
            ref={inputRef}
            rows={3}
            value={text}
          />
          {attachments.length > 0 ? (
            <div className="dock-attachments">
              {attachments.map((item) => (
                <div
                  className="dock-attachment"
                  data-kind={item.previewUrl ? "image" : "file"}
                  key={item.id}
                  title={item.fileName}
                >
                  {item.previewUrl ? (
                    <img alt="" draggable={false} src={item.previewUrl} />
                  ) : (
                    <>
                      <FileText
                        aria-hidden
                        className="dock-file-icon"
                        size={18}
                        strokeWidth={1.8}
                      />
                      <span className="dock-file-text">
                        <span className="dock-file-name">{item.fileName}</span>
                        <span className="dock-file-size">{formatByteSize(item.byteSize)}</span>
                      </span>
                    </>
                  )}
                  <button
                    aria-label={t("botdockRemoveAttachment")}
                    className="dock-attachment-remove"
                    disabled={locked}
                    onClick={() => removeAttachment(item.id)}
                    onMouseDown={(event) => event.preventDefault()}
                    type="button"
                  >
                    ×
                  </button>
                </div>
              ))}
            </div>
          ) : null}
          {listOpen ? (
            <div className="dock-picker" role="listbox">
              {options.map((bot, position) => (
                <div
                  aria-selected={position === activeIndex}
                  className="dock-picker-item"
                  data-active={position === activeIndex}
                  key={bot.id}
                  onMouseDown={(event) => {
                    // Keep the focus in the input.
                    event.preventDefault();
                    pick(bot);
                  }}
                  onMouseEnter={() => setIndex(position)}
                  role="option"
                  tabIndex={-1}
                >
                  <MiniAvatar bot={bot} />
                  <span className="dock-picker-name">{bot.name}</span>
                </div>
              ))}
            </div>
          ) : null}
          <div className="dock-composer-bar">
            <button
              aria-expanded={listOpen}
              className="dock-target"
              onClick={() => {
                setIndex(0);
                setChipOpen((open) => !open);
              }}
              onMouseDown={(event) => event.preventDefault()}
              type="button"
            >
              {target ? <MiniAvatar bot={target} /> : null}
              <span className="dock-target-label">
                {t("botdockTo")} {target?.name ?? ""}
              </span>
            </button>
            <span className="dock-status" data-status={status} role="status">
              {statusText}
            </span>
            <button
              aria-label={goalMode ? goalModeLabel : chatModeLabel}
              aria-pressed={goalMode}
              className="dock-mode-pill"
              data-mode={goalMode ? "goal" : "chat"}
              disabled={locked}
              onClick={() => {
                setGoalMode((current) => !current);
                inputRef.current?.focus();
              }}
              onMouseDown={(event) => event.preventDefault()}
              type="button"
            >
              <kbd aria-hidden="true" className="dock-mode-kbd">
                Tab
              </kbd>
              <span>{goalMode ? goalModeLabel : chatModeLabel}</span>
            </button>
            <button
              aria-label={t("sendBtn")}
              className="dock-send"
              disabled={!canSend}
              onClick={() => void send(delivery)}
              onMouseDown={(event) => event.preventDefault()}
              type="button"
            >
              {t("sendBtn")}
            </button>
          </div>
        </>
      )}
    </div>
  );
}
