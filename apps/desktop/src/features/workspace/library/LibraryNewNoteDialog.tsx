import { FileCode2, Pencil } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { Button, Modal, Tooltip } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { AppearanceMode, Locale } from "../../../lib/theme";
const LazyTiptapMarkdownEditor = lazy(() => import("./TiptapMarkdownEditor"));

export function LibraryNewNoteDialog({
  t,
  open,
  onOpenChange,
  onCreate,
}: {
  t: (key: AppMessageKey) => string;
  locale?: Locale;
  appearance?: AppearanceMode;
  api?: WorkspaceApi | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreate: (title: string, content: string) => Promise<void>;
}) {
  const [title, setTitle] = useState("");
  const [content, setContent] = useState("");
  const [sourceMode, setSourceMode] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setTitle("");
    setContent("");
    setSourceMode(false);
    setError(null);
  }, [open]);

  const submit = async () => {
    if (!title.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      await onCreate(title.trim(), content.trim());
      onOpenChange(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!next && !busy) onOpenChange(false);
      }}
      size="lg"
      title={t("libraryNewNoteBtn")}
      description={t("libraryNewNoteDesc")}
      closeLabel={t("close")}
      headerActions={
        <div
          className="library-note-mode-toggle"
          role="group"
          aria-label={`${t("libraryNoteModeWysiwyg")} / ${t("libraryNoteModeSource")}`}
        >
          <Tooltip content={t("libraryNoteModeWysiwyg")} side="bottom">
            <button
              type="button"
              aria-pressed={!sourceMode}
              aria-label={t("libraryNoteModeWysiwyg")}
              onClick={() => setSourceMode(false)}
            >
              <Pencil size={13} aria-hidden />
            </button>
          </Tooltip>
          <Tooltip content={t("libraryNoteModeSource")} side="bottom">
            <button
              type="button"
              aria-pressed={sourceMode}
              aria-label={t("libraryNoteModeSource")}
              onClick={() => setSourceMode(true)}
            >
              <FileCode2 size={13} aria-hidden />
            </button>
          </Tooltip>
        </div>
      }
      footer={
        <>
          <Button variant="ghost" size="sm" disabled={busy} onClick={() => onOpenChange(false)}>
            {t("cancel")}
          </Button>
          <Button
            variant="primary"
            size="sm"
            loading={busy}
            disabled={!title.trim() || busy}
            onClick={() => void submit()}
          >
            {t("libraryNoteCreateSubmit")}
          </Button>
        </>
      }
    >
      <div
        className="library-new-note-body"
        onKeyDown={(ev) => {
          if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter" && title.trim() && !busy) {
            ev.preventDefault();
            void submit();
          }
        }}
      >
        <input
          autoFocus
          type="text"
          className="library-new-note-title-input"
          aria-label={t("libraryNoteTitleLabel")}
          value={title}
          onChange={(event) => setTitle(event.target.value)}
          placeholder={t("libraryNoteTitlePlaceholder")}
        />

        {sourceMode ? (
          <textarea
            id="library-new-note-content"
            rows={9}
            className="library-note-dialog-textarea is-standalone"
            aria-label={t("libraryNoteContentLabel")}
            value={content}
            onChange={(event) => setContent(event.target.value)}
            placeholder={t("libraryNoteContentPlaceholder")}
          />
        ) : (
          <Suspense
            fallback={
              <div className="library-tiptap-shell is-compact p-4 text-caption text-[var(--text-tertiary)]">
                {t("libraryNoteLoading")}
              </div>
            }
          >
            <LazyTiptapMarkdownEditor
              compact
              value={content}
              onChange={setContent}
              ariaLabel={t("libraryNoteContentLabel")}
              placeholder={t("libraryNoteContentPlaceholder")}
              t={t}
            />
          </Suspense>
        )}

        {error && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {error}
          </p>
        )}
      </div>
    </Modal>
  );
}
