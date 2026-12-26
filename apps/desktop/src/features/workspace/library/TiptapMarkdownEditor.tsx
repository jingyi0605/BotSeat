import { TaskItem, TaskList } from "@tiptap/extension-list";
import { TableKit } from "@tiptap/extension-table";
import { Placeholder } from "@tiptap/extensions";
import { Markdown } from "@tiptap/markdown";
import { EditorContent, useEditor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import {
  Bold,
  Check,
  Code2,
  Heading2,
  Italic,
  Link2,
  List,
  ListChecks,
  ListOrdered,
  Quote,
  Redo2,
  Strikethrough,
  Table,
  Undo2,
  Unlink,
  X,
} from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { AppMessageKey } from "../../../i18n";

export interface TiptapMarkdownEditorProps {
  value: string;
  onChange: (markdown: string) => void;
  onSelectionChange?: (selectedText: string) => void;
  placeholder?: string;
  readOnly?: boolean;
  ariaLabel?: string;
  compact?: boolean;
  t: (key: AppMessageKey) => string;
  /** Optional block rendered above the document inside the scroll column (e.g. the note title). */
  leading?: ReactNode;
}

export function TiptapMarkdownEditor({
  value,
  onChange,
  onSelectionChange,
  placeholder,
  readOnly = false,
  ariaLabel,
  compact = false,
  t,
  leading,
}: TiptapMarkdownEditorProps) {
  const lastMarkdownRef = useRef<string>(value);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const onSelectionRef = useRef(onSelectionChange);
  onSelectionRef.current = onSelectionChange;
  const [linkBarOpen, setLinkBarOpen] = useState(false);
  const [linkDraft, setLinkDraft] = useState("");
  const linkInputRef = useRef<HTMLInputElement>(null);

  const editor = useEditor(
    {
      immediatelyRender: false,
      shouldRerenderOnTransaction: true,
      editable: !readOnly,
      extensions: [
        StarterKit.configure({
          heading: { levels: [1, 2, 3, 4] },
          link: {
            openOnClick: false,
            autolink: true,
          },
        }),
        TaskList,
        TaskItem.configure({ nested: true }),
        TableKit,
        Placeholder.configure({
          placeholder: placeholder ?? "",
        }),
        Markdown.configure({
          markedOptions: {
            gfm: true,
            breaks: false,
          },
        }),
      ],
      content: value,
      contentType: "markdown",
      editorProps: {
        attributes: {
          class: compact ? "library-tiptap-content is-compact" : "library-tiptap-content",
          role: "textbox",
          "aria-multiline": "true",
          ...(ariaLabel ? { "aria-label": ariaLabel } : {}),
        },
      },
      onUpdate({ editor: instance, transaction }) {
        if (!transaction.docChanged) return;
        const nextMd = instance.getMarkdown();
        if (nextMd === lastMarkdownRef.current) return;
        lastMarkdownRef.current = nextMd;
        onChangeRef.current(nextMd);
      },
      onSelectionUpdate({ editor: instance }) {
        if (!onSelectionRef.current) return;
        const { from, to } = instance.state.selection;
        if (from === to) {
          onSelectionRef.current("");
          return;
        }
        const picked = instance.state.doc.textBetween(from, to, "\n").trim();
        onSelectionRef.current(picked);
      },
    },
    [ariaLabel, compact, placeholder],
  );

  useEffect(() => {
    if (!editor) return;
    if (editor.isEditable !== !readOnly) {
      editor.setEditable(!readOnly, false);
    }
  }, [editor, readOnly]);

  useEffect(() => {
    if (!editor) return;
    if (value === lastMarkdownRef.current) return;
    lastMarkdownRef.current = value;
    editor.commands.setContent(value, { contentType: "markdown", emitUpdate: false });
  }, [editor, value]);

  const openLinkBar = () => {
    if (!editor || readOnly) return;
    const prev = (editor.getAttributes("link").href as string | undefined) ?? "https://";
    setLinkDraft(prev);
    setLinkBarOpen(true);
    requestAnimationFrame(() => linkInputRef.current?.focus());
  };

  const applyLink = () => {
    if (!editor || readOnly) return;
    const trimmed = linkDraft.trim();
    if (!trimmed) {
      editor.chain().focus().extendMarkRange("link").unsetLink().run();
    } else {
      editor.chain().focus().extendMarkRange("link").setLink({ href: trimmed }).run();
    }
    setLinkBarOpen(false);
  };

  const removeLink = () => {
    if (!editor || readOnly) return;
    editor.chain().focus().extendMarkRange("link").unsetLink().run();
    setLinkBarOpen(false);
  };

  return (
    <div className={compact ? "library-tiptap-shell is-compact" : "library-tiptap-shell"}>
      {!readOnly && editor && (
        <div className={compact ? "library-note-toolbar is-compact" : "library-note-toolbar"} role="toolbar" aria-label="Markdown">
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("heading", { level: 2 })}
            title={t("libraryNoteToolbarHeading")}
            aria-label={t("libraryNoteToolbarHeading")}
            onClick={() => editor.chain().focus().toggleHeading({ level: 2 }).run()}
          >
            <Heading2 size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("bold")}
            title={t("libraryNoteToolbarBold")}
            aria-label={t("libraryNoteToolbarBold")}
            onClick={() => editor.chain().focus().toggleBold().run()}
          >
            <Bold size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("italic")}
            title={t("libraryNoteToolbarItalic")}
            aria-label={t("libraryNoteToolbarItalic")}
            onClick={() => editor.chain().focus().toggleItalic().run()}
          >
            <Italic size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("strike")}
            title={t("libraryNoteToolbarStrike")}
            aria-label={t("libraryNoteToolbarStrike")}
            onClick={() => editor.chain().focus().toggleStrike().run()}
          >
            <Strikethrough size={14} aria-hidden />
          </button>
          <span className="library-note-toolbar-sep" aria-hidden />
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("bulletList")}
            title={t("libraryNoteToolbarBullet")}
            aria-label={t("libraryNoteToolbarBullet")}
            onClick={() => editor.chain().focus().toggleBulletList().run()}
          >
            <List size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("orderedList")}
            title={t("libraryNoteToolbarOrdered")}
            aria-label={t("libraryNoteToolbarOrdered")}
            onClick={() => editor.chain().focus().toggleOrderedList().run()}
          >
            <ListOrdered size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("taskList")}
            title={t("libraryNoteToolbarChecklist")}
            aria-label={t("libraryNoteToolbarChecklist")}
            onClick={() => editor.chain().focus().toggleTaskList().run()}
          >
            <ListChecks size={14} aria-hidden />
          </button>
          <span className="library-note-toolbar-sep" aria-hidden />
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("blockquote")}
            title={t("libraryNoteToolbarQuote")}
            aria-label={t("libraryNoteToolbarQuote")}
            onClick={() => editor.chain().focus().toggleBlockquote().run()}
          >
            <Quote size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("codeBlock")}
            title={t("libraryNoteToolbarCode")}
            aria-label={t("libraryNoteToolbarCode")}
            onClick={() => editor.chain().focus().toggleCodeBlock().run()}
          >
            <Code2 size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("table")}
            title={t("libraryNoteToolbarTable")}
            aria-label={t("libraryNoteToolbarTable")}
            onClick={() =>
              editor.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run()
            }
          >
            <Table size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            aria-pressed={editor.isActive("link") || linkBarOpen}
            title={t("libraryNoteToolbarLink")}
            aria-label={t("libraryNoteToolbarLink")}
            onClick={openLinkBar}
          >
            <Link2 size={14} aria-hidden />
          </button>
          <span className="library-note-toolbar-sep" aria-hidden />
          <button
            type="button"
            className="library-note-tool-btn"
            disabled={!editor.can().undo()}
            title={t("libraryNoteToolbarUndo")}
            aria-label={t("libraryNoteToolbarUndo")}
            onClick={() => editor.chain().focus().undo().run()}
          >
            <Undo2 size={14} aria-hidden />
          </button>
          <button
            type="button"
            className="library-note-tool-btn"
            disabled={!editor.can().redo()}
            title={t("libraryNoteToolbarRedo")}
            aria-label={t("libraryNoteToolbarRedo")}
            onClick={() => editor.chain().focus().redo().run()}
          >
            <Redo2 size={14} aria-hidden />
          </button>
        </div>
      )}

      {!readOnly && editor && linkBarOpen && (
        <div className="library-tiptap-link-bar">
          <input
            ref={linkInputRef}
            type="url"
            className="library-tiptap-link-input"
            aria-label={t("libraryNoteLinkUrlPrompt")}
            placeholder={t("libraryNoteLinkUrlPrompt")}
            value={linkDraft}
            onChange={(ev) => setLinkDraft(ev.target.value)}
            onKeyDown={(ev) => {
              if (ev.key === "Enter") {
                ev.preventDefault();
                applyLink();
              } else if (ev.key === "Escape") {
                ev.preventDefault();
                setLinkBarOpen(false);
                editor.commands.focus();
              }
            }}
          />
          <button
            type="button"
            className="library-note-tool-btn"
            title={t("libraryNoteToolbarLink")}
            aria-label={t("libraryNoteToolbarLink")}
            onClick={applyLink}
          >
            <Check size={14} aria-hidden />
          </button>
          {editor.isActive("link") && (
            <button
              type="button"
              className="library-note-tool-btn"
              title={t("libraryNoteUnlinkGoal")}
              aria-label={t("libraryNoteUnlinkGoal")}
              onClick={removeLink}
            >
              <Unlink size={14} aria-hidden />
            </button>
          )}
          <button
            type="button"
            className="library-note-tool-btn"
            title={t("cancel")}
            aria-label={t("cancel")}
            onClick={() => {
              setLinkBarOpen(false);
              editor.commands.focus();
            }}
          >
            <X size={14} aria-hidden />
          </button>
        </div>
      )}

      <div className="library-tiptap-scroll">
        {leading}
        <EditorContent editor={editor} className="library-tiptap-doc" />
      </div>
    </div>
  );
}

export default TiptapMarkdownEditor;
