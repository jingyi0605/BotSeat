import { useEffect, useState } from "react";
import { Button, Input, Modal, Textarea } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";

export function LibraryNewNoteDialog({
  t,
  open,
  onOpenChange,
  onCreate,
}: {
  t: (key: AppMessageKey) => string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreate: (title: string, content: string) => Promise<void>;
}) {
  const [title, setTitle] = useState("");
  const [content, setContent] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setTitle("");
    setContent("");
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
      size="md"
      title={t("libraryNewNoteBtn")}
      description={t("libraryNewNoteDesc")}
      closeLabel={t("close")}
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
      <div className="space-y-3">
        <Input
          autoFocus
          label={t("libraryNoteTitleLabel")}
          value={title}
          onChange={(event) => setTitle(event.target.value)}
          placeholder={t("libraryNoteTitlePlaceholder")}
        />
        <Textarea
          label={t("libraryNoteContentLabel")}
          rows={6}
          value={content}
          onChange={(event) => setContent(event.target.value)}
          placeholder={t("libraryNoteContentPlaceholder")}
        />
        {error && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {error}
          </p>
        )}
      </div>
    </Modal>
  );
}
