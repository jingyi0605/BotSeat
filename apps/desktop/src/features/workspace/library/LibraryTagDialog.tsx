import { useEffect, useState } from "react";
import { Button, Modal, Textarea } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { LibraryEntryView } from "../../../lib/types";
import { libraryTagLabel } from "./library-helpers";

export function LibraryTagDialog({
  t,
  entry,
  onSave,
  onClose,
}: {
  t: (key: AppMessageKey) => string;
  entry: LibraryEntryView | null;
  onSave: (tags: string[]) => Promise<void>;
  onClose: () => void;
}) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  useEffect(() => {
    if (!entry) return;
    setValue(entry.tags.join("\n"));
    setError(false);
  }, [entry]);

  const save = async () => {
    setBusy(true);
    setError(false);
    try {
      const tags = [
        ...new Set(
          value
            .split("\n")
            .map((tag) => tag.trim())
            .filter(Boolean),
        ),
      ];
      if (tags.length > 50 || tags.some((tag) => tag.length > 40 || /^sys:/i.test(tag))) {
        setError(true);
        return;
      }
      await onSave(tags);
    } catch {
      setError(true);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={Boolean(entry)}
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
      size="sm"
      title={t("libraryEditTags")}
      description={t("librarySystemTagsAuto")}
      closeLabel={t("close")}
      footer={
        <>
          <Button variant="ghost" size="sm" disabled={busy} onClick={onClose}>
            {t("cancel")}
          </Button>
          <Button variant="primary" size="sm" loading={busy} onClick={() => void save()}>
            {busy ? t("libraryTagsSaving") : t("libraryTagsSaveBtn")}
          </Button>
        </>
      }
    >
      <div className="space-y-3">
        {entry && entry.systemTags.length > 0 && (
          <div className="library-system-tags">
            {entry.systemTags.map((tag) => (
              <span key={tag}>{libraryTagLabel(tag, t)}</span>
            ))}
          </div>
        )}
        <Textarea
          aria-label={t("libraryTagsAria")}
          rows={5}
          value={value}
          onChange={(event) => setValue(event.target.value)}
          placeholder={t("libraryTagsPlaceholder")}
        />
        {error && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {t("libraryTagsUpdateFailed")}
          </p>
        )}
      </div>
    </Modal>
  );
}
