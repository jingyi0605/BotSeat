import * as Dialog from "@radix-ui/react-dialog";
import {
  ArrowUp,
  AtSign,
  Bold,
  BrainCircuit,
  CheckSquare,
  ChevronDown,
  Code2,
  FileCode2,
  FileText,
  Hash,
  Heading2,
  Italic,
  Link2,
  List,
  ListChecks,
  LoaderCircle,
  Maximize2,
  Minimize2,
  PanelRightClose,
  PanelRightOpen,
  Pencil,
  Plus,
  Quote,
  Save,
  Sparkles,
  Square,
  Target,
  Unlink,
  X,
} from "lucide-react";
import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { BotAvatar } from "../../../components/brand/BotAvatar";
import { Button, Tooltip } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { AppearanceMode, Locale } from "../../../lib/theme";
import type {
  BotSummary,
  LibraryEntryView,
  LibraryLinkedOutcomeView,
  LibraryNoteTodoDraft,
} from "../../../lib/types";
const LazyTiptapMarkdownEditor = lazy(() => import("./TiptapMarkdownEditor"));
import {
  applyMarkdownFormat,
  detectNoteMentionQuery,
  extractUncheckedMarkdownTodos,
  type MarkdownFormatAction,
  type NoteMentionQuery,
} from "./markdown-note-utils";
import { noteLinkStatus } from "./note-status";

type EditorMode = "wysiwyg" | "source";

/** Matches the inspector slide-out transition in library.css. */
const INSPECTOR_EXIT_MS = 260;

/** Exit animations run only when the host can report motion preferences and motion is allowed. */
function motionAllowed(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    !window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function fitTitleHeight(el: HTMLTextAreaElement) {
  el.style.height = "auto";
  el.style.height = `${el.scrollHeight}px`;
}

function LinkedStatusPill({ status, t }: { status: string; t: (key: AppMessageKey) => string }) {
  const { labelKey, tone } = noteLinkStatus(status);
  return (
    <span className="library-note-status-pill" data-tone={tone} title={t(labelKey)}>
      {t(labelKey)}
    </span>
  );
}

const SAVE_SHORTCUT =
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/i.test(navigator.platform ?? "")
    ? "⌘S"
    : "Ctrl+S";

export interface LibraryNoteEditorProps {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  locale: Locale;
  appearance?: AppearanceMode;
  entry: LibraryEntryView | null;
  bots: readonly BotSummary[];
  disabled: boolean;
  onClose: () => void;
  onEntryUpdated: (updated: LibraryEntryView) => void;
  onOpenLinkDialog: (entry: LibraryEntryView) => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenChannel?: (channelId: string, messageId?: string) => void;
  /** Render inline inside a split pane instead of a Radix Dialog modal. */
  embedded?: boolean;
  /** Optional leading control in the editor header (e.g. expand/collapse left notes list). */
  headerStart?: ReactNode;
}

const TOOLBAR_ITEMS: readonly {
  action: MarkdownFormatAction;
  labelKey: AppMessageKey;
  Icon: typeof Heading2;
}[] = [
  { action: "heading", labelKey: "libraryNoteToolbarHeading", Icon: Heading2 },
  { action: "bold", labelKey: "libraryNoteToolbarBold", Icon: Bold },
  { action: "italic", labelKey: "libraryNoteToolbarItalic", Icon: Italic },
  { action: "bullet", labelKey: "libraryNoteToolbarBullet", Icon: List },
  { action: "checklist", labelKey: "libraryNoteToolbarChecklist", Icon: ListChecks },
  { action: "quote", labelKey: "libraryNoteToolbarQuote", Icon: Quote },
  { action: "code", labelKey: "libraryNoteToolbarCode", Icon: Code2 },
  { action: "link", labelKey: "libraryNoteToolbarLink", Icon: Link2 },
];

export function LibraryNoteEditor({
  api,
  t,
  entry,
  bots,
  disabled,
  onClose,
  onEntryUpdated,
  onOpenLinkDialog,
  onOpenOutcome,
  onOpenChannel,
  embedded = false,
  headerStart,
}: LibraryNoteEditorProps) {
  const [hydrated, setHydrated] = useState<LibraryEntryView | null>(entry);
  const [loading, setLoading] = useState(false);
  const [title, setTitle] = useState(entry?.title ?? "");
  const [content, setContent] = useState(entry?.noteContent ?? entry?.searchSnippet ?? "");
  const [tags, setTags] = useState<string[]>(entry?.tags ?? []);
  const [tagInput, setTagInput] = useState("");
  const [syncToMemory, setSyncToMemory] = useState(Boolean(entry?.syncToMemory));
  const [revision, setRevision] = useState<number>(entry?.outcomeRevision ?? 1);
  const [savedSnapshot, setSavedSnapshot] = useState({
    title: entry?.title ?? "",
    content: entry?.noteContent ?? entry?.searchSnippet ?? "",
    tags: entry?.tags ?? [],
    syncToMemory: Boolean(entry?.syncToMemory),
  });
  const userEditedRef = useRef(false);
  const [hydrationVersion, setHydrationVersion] = useState(0);
  const [mode, setMode] = useState<EditorMode>("wysiwyg");
  const [maximized, setMaximized] = useState(false);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  // Stays true while the inspector's slide-out transition plays after closing.
  const [inspectorMounted, setInspectorMounted] = useState(true);
  const [tagEditing, setTagEditing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [selectedText, setSelectedText] = useState("");
  const [useSelection, setUseSelection] = useState(false);

  // @Bot mention state
  const [mentionPrompt, setMentionPrompt] = useState("");
  const [selectedBotId, setSelectedBotId] = useState("");
  const [mentionQuery, setMentionQuery] = useState<NoteMentionQuery | null>(null);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [sendingMention, setSendingMention] = useState(false);

  // To-do generation state
  const [generatingTodos, setGeneratingTodos] = useState(false);
  const [aiExtracting, setAiExtracting] = useState(false);
  const [aiDrafts, setAiDrafts] = useState<LibraryNoteTodoDraft[] | null>(null);
  const [selectedDraftIndices, setSelectedDraftIndices] = useState<Set<number>>(new Set());
  const [aiFallbackNotice, setAiFallbackNotice] = useState(false);

  // Goal unlink state
  const [unlinkingId, setUnlinkingId] = useState<string | null>(null);

  const editorRef = useRef<HTMLTextAreaElement>(null);
  const mentionInputRef = useRef<HTMLInputElement>(null);
  const tagInputRef = useRef<HTMLInputElement>(null);
  const titleRef = useRef<HTMLTextAreaElement | null>(null);

  // The title is a wrapping textarea that grows with its content and re-fits when the column resizes.
  const attachTitle = useCallback((el: HTMLTextAreaElement | null) => {
    titleRef.current = el;
    if (!el) return;
    fitTitleHeight(el);
    if (typeof ResizeObserver === "undefined") return;
    let lastWidth = el.clientWidth;
    const observer = new ResizeObserver(() => {
      if (el.clientWidth === lastWidth) return;
      lastWidth = el.clientWidth;
      fitTitleHeight(el);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    if (titleRef.current) fitTitleHeight(titleRef.current);
  }, [title]);

  useEffect(() => {
    if (inspectorOpen) {
      setInspectorMounted(true);
      return;
    }
    if (!motionAllowed()) {
      setInspectorMounted(false);
      return;
    }
    const timer = window.setTimeout(() => setInspectorMounted(false), INSPECTOR_EXIT_MS);
    return () => window.clearTimeout(timer);
  }, [inspectorOpen]);
  const inspectorRendered = inspectorOpen || inspectorMounted;

  const activeEntry = hydrated ?? entry;
  const readOnly = Boolean(
    disabled || !activeEntry || activeEntry.trashedAt || activeEntry.archivedAt,
  );
  const canSyncToMemory = activeEntry?.syncToMemory !== null;
  const activeBots = useMemo(
    () => bots.filter((bot) => bot.status !== "archived"),
    [bots],
  );

  useEffect(() => {
    if (!entry) {
      setHydrated(null);
      setMaximized(false);
      return;
    }
    setHydrated(entry);
    setError(null);
    setNotice(null);
    setAiDrafts(null);
    setAiFallbackNotice(false);
    setSelectedText("");
    setUseSelection(false);
    setMentionPrompt("");
    setMentionQuery(null);
    setSelectedBotId((prev) =>
      activeBots.some((b) => b.id === prev)
        ? prev
        : (activeBots.find((b) => b.isPrimary)?.id ?? activeBots[0]?.id ?? ""),
    );

    const initialContent = entry.noteContent ?? entry.searchSnippet ?? "";
    const initialTags = [...(entry.tags ?? [])];
    userEditedRef.current = false;
    setHydrationVersion(0);
    setTitle(entry.title);
    setContent(initialContent);
    setTags(initialTags);
    setTagInput("");
    setTagEditing(false);
    setSyncToMemory(Boolean(entry.syncToMemory));
    setRevision(entry.outcomeRevision ?? 1);
    setSavedSnapshot({
      title: entry.title,
      content: initialContent,
      tags: initialTags,
      syncToMemory: Boolean(entry.syncToMemory),
    });

    if (!api?.getLibraryEntry) return;
    let mounted = true;
    setLoading(true);
    void api
      .getLibraryEntry(entry.id)
      .then((fresh) => {
        if (!mounted) return;
        const freshContent = fresh.noteContent ?? fresh.searchSnippet ?? "";
        const freshTags = [...(fresh.tags ?? [])];
        setHydrated(fresh);
        setRevision(fresh.outcomeRevision ?? 1);
        setSavedSnapshot({
          title: fresh.title,
          content: freshContent,
          tags: freshTags,
          syncToMemory: Boolean(fresh.syncToMemory),
        });
        if (!userEditedRef.current) {
          setTitle(fresh.title);
          setContent(freshContent);
          setTags(freshTags);
          setSyncToMemory(Boolean(fresh.syncToMemory));
          if (freshContent !== initialContent) {
            setHydrationVersion((v) => v + 1);
          }
        }
      })
      .catch(() => {
        // Keep the list snapshot if hydration transiently fails.
      })
      .finally(() => {
        if (mounted) setLoading(false);
      });
    return () => {
      mounted = false;
    };
  }, [api, entry?.id]);

  // Keep selectedBotId initialized if activeBots finishes loading after opening the editor
  useEffect(() => {
    if (!entry) return;
    setSelectedBotId((prev) =>
      activeBots.some((b) => b.id === prev)
        ? prev
        : (activeBots.find((b) => b.isPrimary)?.id ?? activeBots[0]?.id ?? ""),
    );
  }, [activeBots, entry?.id]);

  // Sync externally updated linkedOutcomes (e.g. from LibraryLinkDialog) into local hydrated entry
  useEffect(() => {
    if (!entry || !hydrated || entry.id !== hydrated.id) return;
    setHydrated((prev) =>
      prev
        ? {
            ...prev,
            linkedOutcomes: entry.linkedOutcomes,
            noteChildSummary: entry.noteChildSummary,
            tags: entry.tags,
            pinnedAt: entry.pinnedAt,
            trashedAt: entry.trashedAt,
            archivedAt: entry.archivedAt,
          }
        : prev,
    );
  }, [
    entry?.linkedOutcomes,
    entry?.noteChildSummary,
    entry?.tags,
    entry?.pinnedAt,
    entry?.trashedAt,
    entry?.archivedAt,
  ]);

  const isDirty =
    title !== savedSnapshot.title ||
    content !== savedSnapshot.content ||
    syncToMemory !== savedSnapshot.syncToMemory ||
    tags.length !== savedSnapshot.tags.length ||
    tags.some((tag, idx) => tag !== savedSnapshot.tags[idx]);

  const uncheckedChecklist = useMemo(() => extractUncheckedMarkdownTodos(content), [content]);

  const linkedGoals = useMemo<LibraryLinkedOutcomeView[]>(() => {
    const out: LibraryLinkedOutcomeView[] = [];
    const seen = new Set<string>();
    for (const link of activeEntry?.linkedOutcomes ?? []) {
      if (link.relation === "self" || link.kind === "todo" || link.kind === "note") continue;
      if (seen.has(link.id)) continue;
      seen.add(link.id);
      out.push(link);
    }
    return out;
  }, [activeEntry?.linkedOutcomes]);

  const linkedTodos = useMemo<LibraryLinkedOutcomeView[]>(() => {
    const out: LibraryLinkedOutcomeView[] = [];
    const seen = new Set<string>();
    for (const link of activeEntry?.linkedOutcomes ?? []) {
      if (link.kind !== "todo") continue;
      if (seen.has(link.id)) continue;
      seen.add(link.id);
      out.push(link);
    }
    return out;
  }, [activeEntry?.linkedOutcomes]);

  const filteredMentionBots = useMemo(() => {
    if (!mentionQuery) return [];
    const q = mentionQuery.query.trim().toLowerCase();
    if (!q) return activeBots;
    return activeBots.filter((bot) => bot.name.toLowerCase().includes(q));
  }, [activeBots, mentionQuery]);

  const saveNote = useCallback(async (): Promise<boolean> => {
    if (!api?.updateLibraryNote || !activeEntry?.outcomeId || readOnly || saving) return false;
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setError(t("libraryNoteTitlePlaceholder"));
      return false;
    }
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const syncChanged = canSyncToMemory && syncToMemory !== savedSnapshot.syncToMemory;
      const updatedOutcome = await api.updateLibraryNote(activeEntry.outcomeId, {
        title: trimmedTitle,
        description: content,
        tags,
        ...(syncChanged ? { syncToMemory } : {}),
        expectedRevision: revision,
      });
      const nextRev = updatedOutcome.raw?.revision ?? revision + 1;
      setRevision(nextRev);
      setTitle(trimmedTitle);
      userEditedRef.current = false;
      const refreshed: LibraryEntryView = api.getLibraryEntry
        ? await api.getLibraryEntry(activeEntry.id)
        : {
            ...activeEntry,
            title: trimmedTitle,
            searchSnippet: content.trim().slice(0, 240),
            noteContent: content,
            tags: [...tags],
            syncToMemory,
            outcomeRevision: nextRev,
            updatedAt: new Date().toISOString(),
          };
      const persistedTags = [...(refreshed.tags ?? tags)];
      setTags(persistedTags);
      setSavedSnapshot({
        title: trimmedTitle,
        content,
        tags: persistedTags,
        syncToMemory,
      });
      setHydrated(refreshed);
      onEntryUpdated(refreshed);
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
      return false;
    } finally {
      setSaving(false);
    }
  }, [
    activeEntry,
    api,
    canSyncToMemory,
    content,
    onEntryUpdated,
    readOnly,
    revision,
    savedSnapshot.syncToMemory,
    saving,
    syncToMemory,
    t,
    tags,
    title,
  ]);

  const ensureSaved = useCallback(async (): Promise<boolean> => {
    if (!isDirty) return true;
    return saveNote();
  }, [isDirty, saveNote]);

  const handleToolbarAction = (action: MarkdownFormatAction) => {
    if (readOnly) return;
    if (mode !== "source") setMode("source");
    const el = editorRef.current;
    const start = el?.selectionStart ?? content.length;
    const end = el?.selectionEnd ?? content.length;
    const next = applyMarkdownFormat(content, start, end, action);
    userEditedRef.current = true;
    setContent(next.value);
    requestAnimationFrame(() => {
      const target = editorRef.current;
      if (!target) return;
      target.focus();
      target.setSelectionRange(next.selectionStart, next.selectionEnd);
    });
  };

  const syncSelection = () => {
    const el = editorRef.current;
    if (!el) return;
    const picked = el.value.slice(el.selectionStart, el.selectionEnd).trim();
    setSelectedText(picked);
    if (!picked) setUseSelection(false);
  };

  const applyMentionBot = (bot: BotSummary) => {
    if (!mentionQuery) return;
    const inserted = `@${bot.name} `;
    const nextValue = `${mentionPrompt.slice(0, mentionQuery.start)}${inserted}${mentionPrompt.slice(mentionQuery.end)}`;
    setMentionPrompt(nextValue);
    setSelectedBotId(bot.id);
    setMentionQuery(null);
    setMentionIndex(0);
    requestAnimationFrame(() => {
      const el = mentionInputRef.current;
      if (!el) return;
      const pos = mentionQuery.start + inserted.length;
      el.focus();
      el.setSelectionRange(pos, pos);
    });
  };

  const resolveMentionedBot = (): BotSummary | undefined => {
    const byLongestName = [...activeBots].sort((a, b) => b.name.length - a.name.length);
    for (const bot of byLongestName) {
      const escaped = bot.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const re = new RegExp(`(?:^|\\s)@${escaped}(?=$|\\s|[,.:;!?，。！？：；])`, "i");
      if (re.test(mentionPrompt)) {
        return bot;
      }
    }
    return activeBots.find((b) => b.id === selectedBotId) ?? activeBots[0];
  };

  const addTag = () => {
    const clean = tagInput.trim().replace(/^#+/, "").trim();
    if (!clean || readOnly) return;
    if (clean.toLowerCase().startsWith("sys:")) return;
    if (!tags.some((tItem) => tItem.toLowerCase() === clean.toLowerCase())) {
      userEditedRef.current = true;
      setTags((prev) => [...prev, clean]);
    }
    setTagInput("");
  };

  const removeTag = (target: string) => {
    if (readOnly) return;
    userEditedRef.current = true;
    setTags((prev) => prev.filter((item) => item !== target));
  };

  const handleSendMention = async () => {
    if (!api?.mentionBotFromLibraryNote || !activeEntry || readOnly || sendingMention) return;
    const targetBot = resolveMentionedBot();
    if (!targetBot) {
      setError(t("libraryNoteMentionPickBot"));
      return;
    }
    setSendingMention(true);
    setError(null);
    setNotice(null);
    try {
      const savedOk = await ensureSaved();
      if (!savedOk) return;
      const cleanedPrompt = mentionPrompt
        .replace(new RegExp(`@${targetBot.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*`, "i"), "")
        .trim();
      const res = await api.mentionBotFromLibraryNote(activeEntry.id, {
        targetBotId: targetBot.id,
        prompt: cleanedPrompt || undefined,
        selectedText: useSelection && selectedText ? selectedText : undefined,
      });
      setMentionPrompt("");
      onClose();
      onOpenChannel?.(res.channelId, res.messageId);
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    } finally {
      setSendingMention(false);
    }
  };

  const persistDirectTodos = async (items: LibraryNoteTodoDraft[]) => {
    if (!api?.generateLibraryNoteTodos || !activeEntry || readOnly || generatingTodos) return;
    if (items.length === 0) return;
    setGeneratingTodos(true);
    setError(null);
    setNotice(null);
    try {
      const savedOk = await ensureSaved();
      if (!savedOk) return;
      const res = await api.generateLibraryNoteTodos(activeEntry.id, {
        mode: "direct",
        items,
      });
      const mergedEntry: LibraryEntryView = {
        ...res.entry,
        noteContent: content,
        syncToMemory,
      };
      setHydrated(mergedEntry);
      onEntryUpdated(mergedEntry);
      setAiDrafts(null);
      setAiFallbackNotice(false);
      setNotice(
        `${t("libraryNoteTodoCreatedPrefix")}${res.created.length}${t("libraryNoteTodoCreatedSuffix")}`,
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    } finally {
      setGeneratingTodos(false);
    }
  };

  const handleCreateTodoFromNote = () => {
    const targetTitle = (useSelection && selectedText ? selectedText.split("\n")[0] : title).trim();
    if (!targetTitle) return;
    const desc =
      useSelection && selectedText
        ? selectedText.slice(0, 300)
        : content.trim().slice(0, 300) || undefined;
    void persistDirectTodos([{ title: targetTitle.slice(0, 120), description: desc }]);
  };

  const handleCreateTodosFromChecklist = () => {
    if (uncheckedChecklist.length === 0) return;
    const items: LibraryNoteTodoDraft[] = uncheckedChecklist.map((itemTitle) => ({
      title: itemTitle,
      description: `${title.trim()}`,
      urgency: "normal",
    }));
    void persistDirectTodos(items);
  };

  const handleAiExtractTodos = async () => {
    if (!api?.generateLibraryNoteTodos || !activeEntry || readOnly || aiExtracting) return;
    setAiExtracting(true);
    setError(null);
    setNotice(null);
    setAiFallbackNotice(false);
    try {
      const savedOk = await ensureSaved();
      if (!savedOk) return;
      const res = await api.generateLibraryNoteTodos(activeEntry.id, {
        mode: "ai",
        botId: selectedBotId || undefined,
        dryRun: true,
      });
      setAiDrafts(res.drafts);
      setSelectedDraftIndices(new Set(res.drafts.map((_, idx) => idx)));
      setAiFallbackNotice(res.extractionSource === "heuristic_fallback");
      if (res.drafts.length === 0) {
        setNotice(t("libraryNoteTodoAiEmptyNotice"));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    } finally {
      setAiExtracting(false);
    }
  };

  const handleConfirmAiDrafts = () => {
    if (!aiDrafts) return;
    const chosen = aiDrafts.filter((_, idx) => selectedDraftIndices.has(idx));
    if (chosen.length === 0) return;
    void persistDirectTodos(chosen);
  };

  const handleUnlinkGoal = async (outcomeId: string) => {
    if (!api?.removeLibraryEntryLink || !activeEntry || readOnly || unlinkingId) return;
    setUnlinkingId(outcomeId);
    setError(null);
    try {
      const res = await api.removeLibraryEntryLink(activeEntry.id, outcomeId);
      const merged: LibraryEntryView = {
        ...res.entry,
        noteContent: content,
        syncToMemory,
      };
      setHydrated(merged);
      onEntryUpdated(merged);
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryLinkUpdateFailed"));
    } finally {
      setUnlinkingId(null);
    }
  };

  const open = Boolean(activeEntry);
  const saveState: "loading" | "saving" | "dirty" | "saved" = loading
    ? "loading"
    : saving
      ? "saving"
      : isDirty
        ? "dirty"
        : "saved";
  const saveStateLabel =
    saveState === "loading"
      ? t("libraryNoteLoading")
      : saveState === "saving"
        ? t("libraryNoteSaving")
        : saveState === "dirty"
          ? t("libraryNoteUnsaved")
          : t("libraryNoteSaved");
  const inspectorId = activeEntry ? `library-note-inspector-${activeEntry.id}` : undefined;
  const showTagsFooter = tags.length > 0 || !readOnly;

  const openTagEditor = () => {
    if (readOnly) return;
    setTagEditing(true);
    requestAnimationFrame(() => tagInputRef.current?.focus());
  };

  const handleKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
    if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "s") {
      ev.preventDefault();
      if (!readOnly && isDirty) void saveNote();
    }
  };

  if (embedded && !activeEntry) return null;

  // The title lives at the top of the writing column so it shares the body's measure.
  const titleBlock = (
    <div className="library-note-doc-head">
      <textarea
        ref={attachTitle}
        rows={1}
        className="library-note-title-input"
        aria-label={t("libraryNoteTitleLabel")}
        value={title}
        readOnly={readOnly}
        placeholder={t("libraryNoteTitlePlaceholder")}
        onChange={(ev) => {
          userEditedRef.current = true;
          setTitle(ev.target.value.replace(/\r?\n/g, " "));
        }}
        onKeyDown={(ev) => {
          if (ev.key !== "Enter" || ev.nativeEvent.isComposing) return;
          ev.preventDefault();
          if (mode === "source") {
            editorRef.current?.focus();
            return;
          }
          ev.currentTarget
            .closest(".library-tiptap-scroll")
            ?.querySelector<HTMLElement>(".ProseMirror")
            ?.focus();
        }}
      />
    </div>
  );

  const editorSurface = activeEntry ? (
    <>
      {/* Top Header: optional leading toggle + quiet save state on the left, icon-only controls on the right */}
      <header className="library-note-header">
        <div className="library-note-title-wrap">
          {headerStart}
          {!embedded && (
            <span className="library-note-crumb">
              <FileText size={14} aria-hidden />
              {t("goNotesTab")}
            </span>
          )}
          <span
            className="library-note-save-state"
            data-state={saveState}
            role="status"
            title={saveStateLabel}
          >
            {saveState === "loading" || saveState === "saving" ? (
              <LoaderCircle size={12} className="animate-spin" aria-hidden />
            ) : (
              <span className="library-note-save-dot" aria-hidden />
            )}
            <span className={saveState === "saved" ? "sr-only" : undefined}>
              {saveStateLabel}
            </span>
          </span>
        </div>

        <div className="library-note-header-actions">
          <div
            className="library-note-mode-toggle"
            role="group"
            aria-label={`${t("libraryNoteModeWysiwyg")} / ${t("libraryNoteModeSource")}`}
          >
            {(
              [
                ["wysiwyg", "libraryNoteModeWysiwyg", Pencil],
                ["source", "libraryNoteModeSource", FileCode2],
              ] as const
            ).map(([value, labelKey, Icon]) => (
              <Tooltip key={value} content={t(labelKey)} side="bottom">
                <button
                  type="button"
                  aria-pressed={mode === value}
                  aria-label={t(labelKey)}
                  onClick={() => {
                    if (mode !== value) {
                      setMode(value);
                      setSelectedText("");
                      setUseSelection(false);
                    }
                  }}
                >
                  <Icon size={14} aria-hidden />
                </button>
              </Tooltip>
            ))}
          </div>

          {!readOnly && <span className="library-note-header-sep" aria-hidden />}

          {!readOnly && canSyncToMemory && (
            <Tooltip
              side="bottom"
              content={
                <span className="library-note-tooltip-stack">
                  <strong>{t("libraryNoteSyncMemoryLabel")}</strong>
                  <span>{t("libraryNoteSyncMemoryHint")}</span>
                </span>
              }
            >
              <button
                type="button"
                className="library-note-icon-btn library-note-memory-btn"
                aria-pressed={syncToMemory}
                aria-label={t("libraryNoteSyncMemoryLabel")}
                disabled={saving}
                onClick={() => {
                  userEditedRef.current = true;
                  setSyncToMemory((prev) => !prev);
                }}
              >
                <BrainCircuit size={15} aria-hidden />
                {syncToMemory && <span className="library-note-active-dot" aria-hidden />}
              </button>
            </Tooltip>
          )}

          {!readOnly && (
            <Tooltip content={t("libraryNoteSaveBtn")} shortcut={SAVE_SHORTCUT} side="bottom">
              <button
                type="button"
                className="library-note-icon-btn library-note-save-btn"
                data-dirty={isDirty ? "true" : undefined}
                aria-label={t("libraryNoteSaveBtn")}
                aria-busy={saving || undefined}
                disabled={saving || !isDirty || !title.trim()}
                onClick={() => void saveNote()}
              >
                {saving ? (
                  <LoaderCircle size={15} className="animate-spin" aria-hidden />
                ) : (
                  <Save size={15} aria-hidden />
                )}
              </button>
            </Tooltip>
          )}

          <span className="library-note-header-sep" aria-hidden />

          <Tooltip
            side="bottom"
            content={inspectorOpen ? t("libraryNoteInspectorHide") : t("libraryNoteInspectorShow")}
          >
            <button
              type="button"
              className="library-note-icon-btn library-note-inspector-toggle"
              aria-expanded={inspectorOpen}
              aria-controls={inspectorOpen ? inspectorId : undefined}
              aria-label={inspectorOpen ? t("libraryNoteInspectorHide") : t("libraryNoteInspectorShow")}
              onClick={() => setInspectorOpen((prev) => !prev)}
            >
              {inspectorOpen ? (
                <PanelRightClose size={15} aria-hidden />
              ) : (
                <PanelRightOpen size={15} aria-hidden />
              )}
            </button>
          </Tooltip>

          {!embedded && (
            <>
              <Tooltip
                side="bottom"
                content={maximized ? t("libraryNoteRestoreBtn") : t("libraryNoteMaximizeBtn")}
              >
                <button
                  type="button"
                  className="library-note-icon-btn"
                  aria-pressed={maximized}
                  aria-label={maximized ? t("libraryNoteRestoreBtn") : t("libraryNoteMaximizeBtn")}
                  onClick={() => setMaximized((prev) => !prev)}
                >
                  {maximized ? <Minimize2 size={14} aria-hidden /> : <Maximize2 size={14} aria-hidden />}
                </button>
              </Tooltip>

              <Tooltip side="bottom" content={t("close")} shortcut="Esc">
                <Dialog.Close asChild>
                  <button type="button" className="library-note-icon-btn" aria-label={t("close")}>
                    <X size={16} aria-hidden />
                  </button>
                </Dialog.Close>
              </Tooltip>
            </>
          )}
        </div>
      </header>

      {readOnly && (
        <div className="library-note-banner is-warning" role="status">
          {t("libraryNoteReadOnlyNotice")}
        </div>
      )}
            {notice && (
              <div className="library-note-banner is-success" role="status">
                {notice}
              </div>
            )}
            {error && (
              <div className="library-note-banner is-error" role="alert">
                {error}
              </div>
            )}

            {/* Main Body: writing column + optional inspector */}
            <div
              className="library-note-body"
              data-mode={mode}
              data-inspector={inspectorOpen ? "open" : "closed"}
            >
              <div className="library-note-main">
                {/* Markdown Formatting Toolbar (Raw Source mode only; WYSIWYG renders Tiptap toolbar) */}
                {!readOnly && mode === "source" && (
                  <div className="library-note-toolbar" role="toolbar" aria-label="Markdown">
                    {TOOLBAR_ITEMS.map(({ action, labelKey, Icon }) => (
                      <button
                        key={action}
                        type="button"
                        className="library-note-tool-btn"
                        title={t(labelKey)}
                        aria-label={t(labelKey)}
                        onClick={() => handleToolbarAction(action)}
                      >
                        <Icon size={14} aria-hidden />
                      </button>
                    ))}
                  </div>
                )}

                <div className="library-note-panes" data-mode={mode}>
                  {mode === "wysiwyg" ? (
                    <Suspense
                      fallback={
                        <div className="library-tiptap-shell">
                          <div className="library-tiptap-scroll">
                            {titleBlock}
                            <p className="library-note-doc-loading">{t("libraryNoteLoading")}</p>
                          </div>
                        </div>
                      }
                    >
                      <LazyTiptapMarkdownEditor
                        key={`${activeEntry.id}:${hydrationVersion}`}
                        value={content}
                        readOnly={readOnly}
                        ariaLabel={t("libraryNoteContentLabel")}
                        placeholder={t("libraryNoteContentPlaceholder")}
                        t={t}
                        leading={titleBlock}
                        onChange={(nextMd) => {
                          userEditedRef.current = true;
                          setContent(nextMd);
                        }}
                        onSelectionChange={(picked) => {
                          setSelectedText(picked);
                          if (!picked) setUseSelection(false);
                        }}
                      />
                    </Suspense>
                  ) : (
                    <div className="library-note-source">
                      {titleBlock}
                      <textarea
                        ref={editorRef}
                        className="library-note-textarea"
                        aria-label={t("libraryNoteContentLabel")}
                        value={content}
                        readOnly={readOnly}
                        placeholder={t("libraryNoteContentPlaceholder")}
                        onChange={(ev) => {
                          userEditedRef.current = true;
                          setContent(ev.target.value);
                        }}
                        onSelect={syncSelection}
                        onKeyUp={syncSelection}
                        onMouseUp={syncSelection}
                      />
                    </div>
                  )}
                </div>

                {/* Quiet tag strip at the foot of the writing column */}
                {showTagsFooter && (
                  <div className="library-note-tags" role="group" aria-label={t("libraryTagsAria")}>
                    {tags.map((tag) => (
                      <span key={tag} className="library-note-tag-chip">
                        <span>#{tag}</span>
                        {!readOnly && (
                          <button
                            type="button"
                            aria-label={`${t("close")} #${tag}`}
                            onClick={() => removeTag(tag)}
                          >
                            <X size={10} aria-hidden />
                          </button>
                        )}
                      </span>
                    ))}
                    {!readOnly &&
                      (tagEditing ? (
                        <input
                          ref={tagInputRef}
                          type="text"
                          className="library-note-tag-input"
                          aria-label={t("libraryTagsAria")}
                          placeholder={t("libraryNoteTagAddPlaceholder")}
                          value={tagInput}
                          onChange={(ev) => setTagInput(ev.target.value)}
                          onKeyDown={(ev) => {
                            if (ev.key === "Enter" || ev.key === ",") {
                              ev.preventDefault();
                              addTag();
                            } else if (ev.key === "Escape") {
                              ev.preventDefault();
                              ev.stopPropagation();
                              setTagInput("");
                              setTagEditing(false);
                            }
                          }}
                          onBlur={() => {
                            addTag();
                            setTagEditing(false);
                          }}
                        />
                      ) : (
                        <button
                          type="button"
                          className="library-note-tag-add"
                          aria-label={t("libraryNoteTagAddBtn")}
                          title={t("libraryNoteTagAddBtn")}
                          onClick={openTagEditor}
                        >
                          {tags.length === 0 ? (
                            <>
                              <Hash size={12} aria-hidden />
                              <span>{t("libraryNoteTagAddBtn")}</span>
                            </>
                          ) : (
                            <Plus size={12} aria-hidden />
                          )}
                        </button>
                      ))}
                  </div>
                )}
              </div>

              {/* Right Inspector: @Bot, One-click To-dos, Linked Goals (hairline-divided sections) */}
              {inspectorRendered && (
                <aside
                  id={inspectorId}
                  className="library-note-sidebar"
                  data-state={inspectorOpen ? "open" : "closed"}
                  aria-label={t("libraryNoteInspectorLabel")}
                  aria-hidden={inspectorOpen ? undefined : true}
                  inert={!inspectorOpen}
                >
                  <div className="library-note-sidebar-inner">
                    {/* 1. @Mention Bot Section */}
                    <section className="library-note-section">
                      <div className="library-note-section-head">
                        <AtSign size={13} aria-hidden />
                        <h3>{t("libraryNoteMentionLabel")}</h3>
                      </div>

                      {activeBots.length === 0 ? (
                        <p className="library-note-card-empty">{t("libraryNoteMentionNoBots")}</p>
                      ) : (
                        <div className="library-note-composer" data-disabled={readOnly ? "true" : undefined}>
                          <div className="library-note-mention-input-wrap">
                            <input
                              ref={mentionInputRef}
                              type="text"
                              className="library-note-mention-input"
                              disabled={readOnly || sendingMention}
                              aria-label={t("libraryNoteMentionLabel")}
                              placeholder={t("libraryNoteMentionPlaceholder")}
                              value={mentionPrompt}
                              onChange={(ev) => {
                                const val = ev.target.value;
                                setMentionPrompt(val);
                                const q = detectNoteMentionQuery(val, ev.target.selectionStart ?? val.length);
                                setMentionQuery(q);
                                setMentionIndex(0);
                              }}
                              onKeyDown={(ev) => {
                                if (mentionQuery && filteredMentionBots.length > 0) {
                                  if (ev.key === "ArrowDown") {
                                    ev.preventDefault();
                                    setMentionIndex((i) => (i + 1) % filteredMentionBots.length);
                                    return;
                                  }
                                  if (ev.key === "ArrowUp") {
                                    ev.preventDefault();
                                    setMentionIndex(
                                      (i) => (i - 1 + filteredMentionBots.length) % filteredMentionBots.length,
                                    );
                                    return;
                                  }
                                  if (ev.key === "Enter" || ev.key === "Tab") {
                                    ev.preventDefault();
                                    const picked = filteredMentionBots[mentionIndex] ?? filteredMentionBots[0];
                                    if (picked) applyMentionBot(picked);
                                    return;
                                  }
                                  if (ev.key === "Escape") {
                                    ev.preventDefault();
                                    setMentionQuery(null);
                                    return;
                                  }
                                }
                                if (ev.key === "Enter" && !ev.shiftKey) {
                                  ev.preventDefault();
                                  void handleSendMention();
                                }
                              }}
                            />

                            {mentionQuery && filteredMentionBots.length > 0 && (
                              <ul className="library-note-mention-menu" role="listbox">
                                {filteredMentionBots.map((bot, idx) => (
                                  <li key={bot.id} role="option" aria-selected={idx === mentionIndex}>
                                    <button
                                      type="button"
                                      className={idx === mentionIndex ? "is-active" : undefined}
                                      onMouseDown={(ev) => {
                                        ev.preventDefault();
                                        applyMentionBot(bot);
                                      }}
                                    >
                                      <BotAvatar
                                        icon={bot.icon}
                                        color={bot.color}
                                        avatarUrl={bot.avatarUrl}
                                        fallbackName={bot.name}
                                        size={18}
                                      />
                                      <span className="truncate">{bot.name}</span>
                                    </button>
                                  </li>
                                ))}
                              </ul>
                            )}
                          </div>

                          <div className="library-note-composer-bar">
                            <span className="library-note-bot-picker">
                              <select
                                aria-label={t("libraryBotFallbackName")}
                                className="library-note-bot-select"
                                disabled={readOnly || sendingMention}
                                value={selectedBotId}
                                onChange={(ev) => {
                                  const nextId = ev.target.value;
                                  setSelectedBotId(nextId);
                                  const prevBot = activeBots.find((b) => b.id === selectedBotId);
                                  if (prevBot) {
                                    const escaped = prevBot.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
                                    setMentionPrompt((cur) =>
                                      cur.replace(new RegExp(`(?:^|\\s)@${escaped}\\s*`, "i"), " ").trimStart(),
                                    );
                                  }
                                }}
                              >
                                {activeBots.map((bot) => (
                                  <option key={bot.id} value={bot.id}>
                                    @{bot.name}
                                  </option>
                                ))}
                              </select>
                              <ChevronDown size={12} aria-hidden />
                            </span>

                            <Tooltip
                              side="top"
                              content={sendingMention ? t("libraryNoteMentionSending") : t("libraryNoteMentionSendBtn")}
                            >
                              <button
                                type="button"
                                className="library-note-send-btn"
                                aria-label={
                                  sendingMention ? t("libraryNoteMentionSending") : t("libraryNoteMentionSendBtn")
                                }
                                aria-busy={sendingMention || undefined}
                                disabled={readOnly || sendingMention || !api?.mentionBotFromLibraryNote}
                                onClick={() => void handleSendMention()}
                              >
                                {sendingMention ? (
                                  <LoaderCircle size={14} className="animate-spin" aria-hidden />
                                ) : (
                                  <ArrowUp size={14} aria-hidden />
                                )}
                              </button>
                            </Tooltip>
                          </div>
                        </div>
                      )}

                      {activeBots.length > 0 && selectedText && (
                        <label className="library-note-selection-chip">
                          <input
                            type="checkbox"
                            checked={useSelection}
                            disabled={readOnly}
                            onChange={(ev) => setUseSelection(ev.target.checked)}
                          />
                          <span className="truncate">
                            {t("libraryNoteMentionUseSelection")}：{selectedText.slice(0, 40)}
                          </span>
                        </label>
                      )}
                    </section>

                    {/* 2. One-click To-do Generation Section */}
                    <section className="library-note-section">
                      <div className="library-note-section-head">
                        <CheckSquare size={13} aria-hidden />
                        <h3>{t("libraryNoteTodoSection")}</h3>
                      </div>

                      <div className="library-note-todo-actions">
                        {uncheckedChecklist.length > 0 && (
                          <button
                            type="button"
                            className="library-note-quiet-btn is-accent is-wide"
                            disabled={readOnly || generatingTodos || !api?.generateLibraryNoteTodos}
                            aria-busy={generatingTodos || undefined}
                            onClick={handleCreateTodosFromChecklist}
                          >
                            {generatingTodos ? (
                              <LoaderCircle size={13} className="animate-spin" aria-hidden />
                            ) : (
                              <ListChecks size={13} aria-hidden />
                            )}
                            <span className="truncate">
                              {`${t("libraryNoteTodoFromChecklistPrefix")}${uncheckedChecklist.length}${t("libraryNoteTodoFromChecklistSuffix")}`}
                            </span>
                          </button>
                        )}

                        <Tooltip side="top" content={t("libraryNoteTodoFromNoteBtn")}>
                          <button
                            type="button"
                            className="library-note-quiet-btn"
                            aria-label={t("libraryNoteTodoFromNoteBtn")}
                            disabled={readOnly || generatingTodos || !title.trim() || !api?.generateLibraryNoteTodos}
                            onClick={handleCreateTodoFromNote}
                          >
                            <CheckSquare size={13} aria-hidden />
                            <span className="truncate">{t("libraryNoteTodoFromNoteShort")}</span>
                          </button>
                        </Tooltip>

                        <Tooltip
                          side="top"
                          content={aiExtracting ? t("libraryNoteTodoAiExtracting") : t("libraryNoteTodoAiExtractBtn")}
                        >
                          <button
                            type="button"
                            className="library-note-quiet-btn"
                            aria-label={aiExtracting ? t("libraryNoteTodoAiExtracting") : t("libraryNoteTodoAiExtractBtn")}
                            aria-busy={aiExtracting || undefined}
                            disabled={readOnly || aiExtracting || !api?.generateLibraryNoteTodos}
                            onClick={() => void handleAiExtractTodos()}
                          >
                            {aiExtracting ? (
                              <LoaderCircle size={13} className="animate-spin" aria-hidden />
                            ) : (
                              <Sparkles size={13} aria-hidden />
                            )}
                            <span className="truncate">{t("libraryNoteTodoAiExtractShort")}</span>
                          </button>
                        </Tooltip>
                      </div>

                      {aiDrafts && aiDrafts.length > 0 && (
                        <div className="library-note-ai-drafts">
                          {aiFallbackNotice && (
                            <p className="library-note-card-hint">{t("libraryNoteTodoAiFallbackNotice")}</p>
                          )}
                          <ul className="library-note-draft-list">
                            {aiDrafts.map((draft, idx) => (
                              <li key={`${draft.title}-${idx}`}>
                                <label>
                                  <input
                                    type="checkbox"
                                    checked={selectedDraftIndices.has(idx)}
                                    onChange={(ev) => {
                                      setSelectedDraftIndices((prev) => {
                                        const next = new Set(prev);
                                        if (ev.target.checked) next.add(idx);
                                        else next.delete(idx);
                                        return next;
                                      });
                                    }}
                                  />
                                  <span className="min-w-0 flex-1">
                                    <strong>{draft.title}</strong>
                                    {draft.description && <small>{draft.description}</small>}
                                  </span>
                                </label>
                              </li>
                            ))}
                          </ul>
                          <div className="library-note-draft-footer">
                            <Button type="button" size="xs" variant="ghost" onClick={() => setAiDrafts(null)}>
                              {t("cancel")}
                            </Button>
                            <Button
                              type="button"
                              size="xs"
                              variant="primary"
                              loading={generatingTodos}
                              disabled={generatingTodos || selectedDraftIndices.size === 0}
                              onClick={handleConfirmAiDrafts}
                            >
                              {t("libraryNoteTodoAiConfirmBtn")} ({selectedDraftIndices.size})
                            </Button>
                          </div>
                        </div>
                      )}

                      {linkedTodos.length > 0 && (
                        <div className="library-note-linked-list">
                          <p className="library-note-subhead">{t("libraryNoteLinkedTodosTitle")}</p>
                          {linkedTodos.map((todo) => (
                            <button
                              key={todo.id}
                              type="button"
                              className="library-note-linked-item"
                              data-tone={noteLinkStatus(todo.status).tone}
                              onClick={() => {
                                onClose();
                                onOpenOutcome?.(todo.id);
                              }}
                            >
                              {noteLinkStatus(todo.status).tone === "done" ? (
                                <CheckSquare size={13} aria-hidden />
                              ) : (
                                <Square size={13} aria-hidden />
                              )}
                              <span className="library-note-linked-title">{todo.title}</span>
                              <LinkedStatusPill status={todo.status} t={t} />
                            </button>
                          ))}
                        </div>
                      )}
                    </section>

                    {/* 3. Linked Goals Section */}
                    <section className="library-note-section">
                      <div className="library-note-section-head">
                        <Target size={13} aria-hidden />
                        <h3>{t("libraryNoteLinkedGoalsTitle")}</h3>
                        {!readOnly && (
                          <Tooltip side="top" content={t("libraryNoteLinkGoalBtn")}>
                            <button
                              type="button"
                              className="library-note-section-action"
                              aria-label={t("libraryNoteLinkGoalBtn")}
                              onClick={() => onOpenLinkDialog(activeEntry)}
                            >
                              <Plus size={14} aria-hidden />
                            </button>
                          </Tooltip>
                        )}
                      </div>

                      {linkedGoals.length === 0 ? (
                        <p className="library-note-card-empty">{t("libraryNoteNoLinkedGoals")}</p>
                      ) : (
                        <div className="library-note-linked-list">
                          {linkedGoals.map((goal) => (
                            <div key={goal.id} className="library-note-linked-row">
                              <button
                                type="button"
                                className="library-note-linked-item"
                                data-tone={noteLinkStatus(goal.status).tone}
                                onClick={() => {
                                  onClose();
                                  onOpenOutcome?.(goal.id);
                                }}
                              >
                                <Target size={13} aria-hidden />
                                <span className="library-note-linked-title">{goal.title}</span>
                                <LinkedStatusPill status={goal.status} t={t} />
                              </button>
                              {goal.removable && !readOnly && (
                                <button
                                  type="button"
                                  className="library-note-unlink-btn"
                                  aria-label={`${t("libraryNoteUnlinkGoal")} ${goal.title}`}
                                  title={t("libraryNoteUnlinkGoal")}
                                  disabled={unlinkingId === goal.id}
                                  data-busy={unlinkingId === goal.id ? "true" : undefined}
                                  onClick={() => void handleUnlinkGoal(goal.id)}
                                >
                                  {unlinkingId === goal.id ? (
                                    <LoaderCircle size={12} className="animate-spin" />
                                  ) : (
                                    <Unlink size={12} />
                                  )}
                                </button>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </section>
                  </div>
                </aside>
              )}
            </div>
    </>
  ) : null;

  if (embedded) {
    return (
      <div className="library-note-editor-embedded" onKeyDown={handleKeyDown}>
        {editorSurface}
      </div>
    );
  }

  return (
    <Dialog.Root
      open={open}
      onOpenChange={(next) => {
        if (!next && !saving && !sendingMention && !generatingTodos && !aiExtracting) onClose();
      }}
    >
      {open && activeEntry && (
        <Dialog.Portal>
          <Dialog.Overlay className="bs-dialog-overlay" />
          <Dialog.Content
            className={
              maximized
                ? "bs-dialog library-note-editor-modal is-maximized"
                : "bs-dialog library-note-editor-modal"
            }
            data-maximized={maximized ? "true" : undefined}
            aria-describedby={undefined}
            onKeyDown={handleKeyDown}
          >
            <Dialog.Title className="sr-only">{activeEntry.title}</Dialog.Title>
            {editorSurface}
          </Dialog.Content>
        </Dialog.Portal>
      )}
    </Dialog.Root>
  );
}
