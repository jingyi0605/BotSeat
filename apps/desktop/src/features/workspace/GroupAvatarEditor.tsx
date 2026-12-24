import { useRef, useState } from "react";
import { Pencil, Trash2, Upload, Users } from "lucide-react";
import { useResolvedAvatarSrc } from "../../components/brand/BotAvatar";
import { Button, Modal, SegmentedControl } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";

const PNG_SIZE = 512;
const MAX_UPLOAD_BYTES = 10 * 1024 * 1024;

type GroupAvatarTab = "upload" | "generate";

function dataUrlToBytes(dataUrl: string): Uint8Array {
  const b64 = dataUrl.slice(dataUrl.indexOf(",") + 1);
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

async function fileToSquarePng(file: File, tooLargeMsg: string): Promise<string> {
  if (!file.type.startsWith("image/") || file.size > MAX_UPLOAD_BYTES) {
    throw new Error(tooLargeMsg);
  }
  const url = URL.createObjectURL(file);
  try {
    const img = new Image();
    img.src = url;
    await img.decode();
    const side = Math.min(img.naturalWidth, img.naturalHeight);
    const sx = Math.round((img.naturalWidth - side) / 2);
    const canvas = document.createElement("canvas");
    canvas.width = PNG_SIZE;
    canvas.height = PNG_SIZE;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("Canvas unavailable");
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, sx, 0, side, side, 0, 0, PNG_SIZE, PNG_SIZE);
    return canvas.toDataURL("image/png");
  } finally {
    URL.revokeObjectURL(url);
  }
}

function generateMonogramPng(phrase: string): string {
  let hash = 2166136261;
  for (const ch of phrase) {
    hash ^= ch.charCodeAt(0);
    hash = Math.imul(hash, 16777619);
  }
  const hue = (hash >>> 0) % 360;
  const canvas = document.createElement("canvas");
  canvas.width = PNG_SIZE;
  canvas.height = PNG_SIZE;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas unavailable");
  const grad = ctx.createLinearGradient(0, 0, PNG_SIZE, PNG_SIZE);
  grad.addColorStop(0, `hsl(${hue} 78% 56%)`);
  grad.addColorStop(1, `hsl(${(hue + 68) % 360} 72% 38%)`);
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, PNG_SIZE, PNG_SIZE);
  ctx.globalAlpha = 0.22;
  ctx.fillStyle = "#ffffff";
  ctx.beginPath();
  ctx.arc(PNG_SIZE * 0.72, PNG_SIZE * 0.25, PNG_SIZE * 0.3, 0, Math.PI * 2);
  ctx.fill();
  ctx.globalAlpha = 1;
  ctx.fillStyle = "#ffffff";
  ctx.font = "600 210px -apple-system, BlinkMacSystemFont, sans-serif";
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText(phrase.trim().charAt(0).toUpperCase() || "G", 256, 270);
  return canvas.toDataURL("image/png");
}

export interface GroupAvatarEditorProps {
  groupName: string;
  hasAvatar: boolean;
  avatarUrl?: string | null;
  locale: Locale;
  onUpload: (bytes: Uint8Array, mimeType: string) => Promise<void>;
  onRemove?: () => Promise<void>;
}

export function GroupAvatarEditor({
  groupName,
  hasAvatar,
  avatarUrl,
  locale,
  onUpload,
  onRemove,
}: GroupAvatarEditorProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<GroupAvatarTab>("upload");
  const [phrase, setPhrase] = useState(groupName);
  const [candidateUrl, setCandidateUrl] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  const chooseFile = async (file: File | null) => {
    if (!file) return;
    setError(null);
    try {
      setCandidateUrl(await fileToSquarePng(file, t("groupAvatarDropHint")));
    } catch (err) {
      setError(err instanceof Error ? err.message : t("botAvatarSaveFailed"));
    }
  };

  const commitSave = async () => {
    if (!candidateUrl) return;
    setSaving(true);
    setError(null);
    try {
      await onUpload(dataUrlToBytes(candidateUrl), "image/png");
      setCandidateUrl(null);
      setOpen(false);
    } catch {
      setError(t("botAvatarSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const commitRemove = async () => {
    if (!onRemove) return;
    setSaving(true);
    setError(null);
    try {
      await onRemove();
      setCandidateUrl(null);
      setOpen(false);
    } catch {
      setError(t("botAvatarSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const resolvedAvatarSrc = useResolvedAvatarSrc(hasAvatar ? avatarUrl : null);

  return (
    <>
      <div className="flex justify-center">
        <button
          type="button"
          aria-label={t("groupAvatarEdit")}
          data-testid="group-avatar-editor-trigger"
          onClick={() => {
            setPhrase(groupName);
            setCandidateUrl(null);
            setError(null);
            setOpen(true);
          }}
          className="group relative inline-flex size-[68px] items-center justify-center overflow-hidden rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
        >
          {resolvedAvatarSrc ? (
            <img src={resolvedAvatarSrc} alt={groupName} className="size-full object-cover" />
          ) : (
            <span
              className="grid size-full place-items-center"
              style={{ background: "var(--avatar-indigo)", color: "var(--avatar-fg)" }}
            >
              <Users size={26} strokeWidth={1.75} />
            </span>
          )}
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-0 grid place-items-center bg-black/38 text-white opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-focus-visible:opacity-100"
          >
            <Pencil size={18} strokeWidth={1.9} />
          </span>
        </button>
      </div>

      <Modal
        open={open}
        onOpenChange={(next) => {
          if (!saving) setOpen(next);
        }}
        title={t("groupAvatarEdit")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex items-center justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={saving}
              onClick={() => setOpen(false)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={saving}
              disabled={!candidateUrl}
              onClick={() => void commitSave()}
            >
              {t("botAvatarApply")}
            </Button>
          </div>
        }
      >
        <div
          className="flex flex-col gap-3"
          onPaste={(event) => {
            const img = [...event.clipboardData.files].find((f) => f.type.startsWith("image/"));
            if (img) {
              event.preventDefault();
              void chooseFile(img);
            }
          }}
        >
          <SegmentedControl<GroupAvatarTab>
            ariaLabel={t("groupAvatarEdit")}
            size="sm"
            fullWidth
            value={tab}
            onChange={(next) => {
              setTab(next);
              setCandidateUrl(null);
              setError(null);
            }}
            options={[
              { value: "upload", label: t("groupAvatarTabUpload") },
              { value: "generate", label: t("groupAvatarTabGenerate") },
            ]}
          />

          {candidateUrl ? (
            <div className="flex flex-col items-center gap-3 py-2">
              <img
                src={candidateUrl}
                alt={groupName}
                className="size-24 rounded-full border border-[var(--border-subtle)] object-cover"
              />
              <Button variant="ghost" size="sm" onClick={() => setCandidateUrl(null)}>
                {t("groupAvatarRestart")}
              </Button>
            </div>
          ) : tab === "upload" ? (
            <div
              className="flex min-h-36 flex-col items-center justify-center gap-2 rounded-[var(--radius-md)] border border-dashed border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] p-4 text-center"
              onDragOver={(e) => e.preventDefault()}
              onDrop={(e) => {
                e.preventDefault();
                void chooseFile(e.dataTransfer.files.item(0));
              }}
            >
              <Upload size={18} className="text-[var(--text-tertiary)]" />
              <p className="text-caption text-[var(--text-secondary)]">
                {t("groupAvatarDropHint")}
              </p>
              <Button variant="secondary" size="sm" onClick={() => fileRef.current?.click()}>
                {t("botAvatarBrowseFiles")}
              </Button>
              <input
                ref={fileRef}
                type="file"
                accept="image/*"
                className="hidden"
                onChange={(e) => void chooseFile(e.currentTarget.files?.[0] ?? null)}
              />
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              <textarea
                aria-label={t("groupAvatarTabGenerate")}
                className="bs-inspector-textarea min-h-24 resize-none"
                placeholder={t("groupAvatarGeneratePlaceholder")}
                value={phrase}
                onChange={(e) => setPhrase(e.target.value)}
              />
              <Button
                variant="secondary"
                size="sm"
                disabled={!phrase.trim()}
                onClick={() => {
                  try {
                    setCandidateUrl(generateMonogramPng(phrase));
                  } catch {
                    setError(t("botAvatarSaveFailed"));
                  }
                }}
              >
                {t("groupAvatarGenerateBtn")}
              </Button>
            </div>
          )}

          {hasAvatar && !candidateUrl && onRemove && (
            <Button
              variant="ghost"
              size="sm"
              disabled={saving}
              className="self-center text-[var(--status-danger-text)]"
              onClick={() => void commitRemove()}
            >
              <Trash2 size={13} />
              {t("groupAvatarRemove")}
            </Button>
          )}

          {error && (
            <p role="alert" className="text-caption text-[var(--status-danger-text)]">
              {error}
            </p>
          )}
        </div>
      </Modal>
    </>
  );
}
