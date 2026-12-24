import { useRef, useState } from "react";
import { Pipette, RotateCcw, Trash2, Upload } from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import {
  decodeRobot,
  encodeRobot,
  isRobotPaletteColor,
  ROBOT_MOTIFS,
  ROBOT_PALETTE_COLORS,
  robotLook,
  robotPalette,
  type Motif,
  type RobotPaletteColor,
} from "../../components/brand/robotLooks";
import { Button, Modal, SegmentedControl, Tooltip } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";

const MAX_BOT_AVATAR_BYTES = 5 * 1024 * 1024;

type AvatarTab = "robot" | "photo";

interface RobotDraft {
  motif: Motif;
  shell: number;
  eyes: number;
  smile: number;
  cheeks: number;
  color: RobotPaletteColor;
}

function initialRobotDraft(bot: BotSummary): RobotDraft {
  const fallback = robotLook(bot.name);
  const decoded = decodeRobot(bot.icon) ?? decodeRobot(fallback.icon)!;
  const color: RobotPaletteColor = isRobotPaletteColor(bot.color)
    ? bot.color
    : isRobotPaletteColor(fallback.color)
      ? fallback.color
      : "indigo";
  return { ...decoded, color };
}

export interface BotAvatarPickerProps {
  bot: BotSummary;
  locale: Locale;
  onSaveRobotLook: (next: { icon: string; color: string }) => Promise<void>;
  onUploadPhoto?: (bytes: Uint8Array, mimeType: string) => Promise<void>;
  onDeletePhoto?: () => Promise<void>;
}

export function BotAvatarPicker({
  bot,
  locale,
  onSaveRobotLook,
  onUploadPhoto,
  onDeletePhoto,
}: BotAvatarPickerProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<AvatarTab>(bot.hasAvatar ? "photo" : "robot");
  const [draft, setDraft] = useState<RobotDraft>(() => initialRobotDraft(bot));
  const [photoPreview, setPhotoPreview] = useState<{
    url: string;
    bytes: Uint8Array;
    mimeType: string;
  } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const openModal = () => {
    setDraft(initialRobotDraft(bot));
    setTab(bot.hasAvatar && onUploadPhoto ? "photo" : "robot");
    setPhotoPreview(null);
    setError(null);
    setOpen(true);
  };

  const closeModal = (nextOpen: boolean) => {
    if (saving) return;
    if (!nextOpen && photoPreview) {
      URL.revokeObjectURL(photoPreview.url);
      setPhotoPreview(null);
    }
    setOpen(nextOpen);
  };

  const handleFile = async (file: File | null) => {
    if (!file) return;
    setError(null);
    if (!file.type.startsWith("image/") || file.size > MAX_BOT_AVATAR_BYTES) {
      setError(t("botAvatarTooLarge"));
      return;
    }
    const buf = await file.arrayBuffer();
    if (photoPreview) URL.revokeObjectURL(photoPreview.url);
    setPhotoPreview({
      url: URL.createObjectURL(file),
      bytes: new Uint8Array(buf),
      mimeType: file.type || "image/png",
    });
  };

  const draftIcon = encodeRobot(draft);

  const applyRobot = async () => {
    setSaving(true);
    setError(null);
    try {
      if (bot.hasAvatar && onDeletePhoto) {
        await onDeletePhoto();
      }
      await onSaveRobotLook({ icon: draftIcon, color: draft.color });
      closeModal(false);
    } catch {
      setError(t("botAvatarSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const applyPhoto = async () => {
    if (!photoPreview || !onUploadPhoto) return;
    setSaving(true);
    setError(null);
    try {
      await onUploadPhoto(photoPreview.bytes, photoPreview.mimeType);
      closeModal(false);
    } catch {
      setError(t("botAvatarSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  const removePhoto = async () => {
    if (!onDeletePhoto) return;
    setSaving(true);
    setError(null);
    try {
      await onDeletePhoto();
      setTab("robot");
      closeModal(false);
    } catch {
      setError(t("botAvatarSaveFailed"));
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <div className="flex justify-center">
        <Tooltip content={t("botAvatarEdit")} side="bottom">
          <button
            type="button"
            aria-label={t("botAvatarEdit")}
            data-testid="bot-avatar-picker-trigger"
            onClick={openModal}
            className="group relative inline-flex size-[68px] items-center justify-center rounded-full outline-none focus-visible:shadow-[var(--shadow-focus)]"
          >
            <span className="bs-inspector-avatar !mb-0 !size-[68px]">
              <BotAvatar
                icon={bot.icon}
                color={bot.color}
                avatarUrl={bot.avatarUrl}
                fallbackName={bot.name}
                size={68}
              />
            </span>
            <span
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 grid place-items-center rounded-full bg-black/38 text-white opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-focus-visible:opacity-100"
            >
              <Pipette size={20} strokeWidth={1.9} />
            </span>
          </button>
        </Tooltip>
      </div>

      <Modal
        open={open}
        onOpenChange={closeModal}
        title={t("botAvatarEdit")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex items-center justify-end gap-2">
            <Button variant="ghost" size="sm" disabled={saving} onClick={() => closeModal(false)}>
              {t("cancel")}
            </Button>
            {tab === "robot" ? (
              <Button variant="primary" size="sm" loading={saving} onClick={() => void applyRobot()}>
                {t("botAvatarApply")}
              </Button>
            ) : (
              <Button
                variant="primary"
                size="sm"
                loading={saving}
                disabled={!photoPreview}
                onClick={() => void applyPhoto()}
              >
                {t("botAvatarApply")}
              </Button>
            )}
          </div>
        }
      >
        <div className="flex flex-col gap-4">
          {onUploadPhoto && (
            <SegmentedControl<AvatarTab>
              ariaLabel={t("botAvatarEdit")}
              size="sm"
              fullWidth
              value={tab}
              onChange={(next) => {
                setTab(next);
                setError(null);
              }}
              options={[
                { value: "robot", label: t("botAvatarTabRobot") },
                { value: "photo", label: t("botAvatarTabPhoto") },
              ]}
            />
          )}

          {tab === "robot" ? (
            <div className="flex flex-col gap-4">
              <div className="flex items-center justify-between rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] px-3.5 py-3">
                <div className="flex items-center gap-3">
                  <span className="inline-flex size-14 overflow-hidden rounded-full border border-[var(--border-subtle)]">
                    <BotAvatar
                      icon={draftIcon}
                      color={draft.color}
                      fallbackName={bot.name}
                      size={56}
                    />
                  </span>
                  <div className="min-w-0">
                    <p className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                      {bot.name}
                    </p>
                    <p className="text-caption text-[var(--text-tertiary)]">
                      {draft.motif} · {draft.color}
                    </p>
                  </div>
                </div>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    const reset = robotLook(bot.name);
                    const dec = decodeRobot(reset.icon);
                    if (dec) {
                      setDraft({
                        ...dec,
                        color: isRobotPaletteColor(reset.color) ? reset.color : "indigo",
                      });
                    }
                  }}
                >
                  <RotateCcw size={13} />
                  {t("botAvatarReset")}
                </Button>
              </div>

              <div>
                <div className="mb-1.5 text-caption text-[var(--text-secondary)]">
                  {t("botAvatarMotif")}
                </div>
                <div className="grid grid-cols-5 gap-1.5">
                  {ROBOT_MOTIFS.map((motif) => {
                    const active = draft.motif === motif;
                    return (
                      <button
                        key={motif}
                        type="button"
                        aria-label={motif}
                        aria-pressed={active}
                        onClick={() => setDraft((cur) => ({ ...cur, motif }))}
                        className={`grid h-12 place-items-center rounded-[var(--radius-md)] border transition-colors outline-none focus-visible:shadow-[var(--shadow-focus)] ${
                          active
                            ? "border-[var(--accent)] bg-[var(--accent-soft)]"
                            : "border-transparent bg-[var(--bg-surface-subtle)] hover:border-[var(--border-subtle)]"
                        }`}
                      >
                        <BotAvatar
                          icon={encodeRobot({ ...draft, motif })}
                          color={draft.color}
                          fallbackName={bot.name}
                          size={34}
                        />
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="grid grid-cols-4 gap-2">
                {(
                  [
                    { key: "shell", label: t("botAvatarShell"), count: 4 },
                    { key: "eyes", label: t("botAvatarEyes"), count: 8 },
                    { key: "smile", label: t("botAvatarSmile"), count: 4 },
                    { key: "cheeks", label: t("botAvatarCheeks"), count: 4 },
                  ] as const
                ).map((part) => (
                  <button
                    key={part.key}
                    type="button"
                    onClick={() =>
                      setDraft((cur) => ({
                        ...cur,
                        [part.key]: (cur[part.key] + 1) % part.count,
                      }))
                    }
                    className="flex flex-col items-center rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2 py-2 text-caption text-[var(--text-secondary)] hover:border-[var(--border-subtle)] hover:text-[var(--text-primary)]"
                  >
                    <span>{part.label}</span>
                    <span className="mt-0.5 text-[11px] font-medium text-[var(--text-primary)]">
                      #{draft[part.key] + 1}/{part.count}
                    </span>
                  </button>
                ))}
              </div>

              <div>
                <div className="mb-1.5 text-caption text-[var(--text-secondary)]">
                  {t("botAvatarColor")}
                </div>
                <div className="grid grid-cols-8 gap-2">
                  {ROBOT_PALETTE_COLORS.map((color) => {
                    const [hi, lo] = robotPalette(color);
                    const active = draft.color === color;
                    return (
                      <button
                        key={color}
                        type="button"
                        aria-label={color}
                        aria-pressed={active}
                        onClick={() => setDraft((cur) => ({ ...cur, color }))}
                        className={`grid size-8 place-items-center rounded-full border-2 transition-transform outline-none focus-visible:shadow-[var(--shadow-focus)] ${
                          active
                            ? "scale-105 border-[var(--accent)]"
                            : "border-transparent hover:scale-105"
                        }`}
                      >
                        <span
                          className="size-6 rounded-full"
                          style={{ background: `linear-gradient(135deg, ${hi}, ${lo})` }}
                        />
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
          ) : (
            <div
              className="flex flex-col gap-3"
              onPaste={(event) => {
                const img = [...event.clipboardData.files].find((f) =>
                  f.type.startsWith("image/"),
                );
                if (img) {
                  event.preventDefault();
                  void handleFile(img);
                }
              }}
            >
              {photoPreview ? (
                <div className="flex flex-col items-center gap-3 py-2">
                  <img
                    src={photoPreview.url}
                    alt={bot.name}
                    className="size-24 rounded-full border border-[var(--border-subtle)] object-cover"
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      URL.revokeObjectURL(photoPreview.url);
                      setPhotoPreview(null);
                    }}
                  >
                    {t("groupAvatarRestart")}
                  </Button>
                </div>
              ) : (
                <div
                  className="flex min-h-36 flex-col items-center justify-center gap-2 rounded-[var(--radius-md)] border border-dashed border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] p-4 text-center"
                  onDragOver={(event) => event.preventDefault()}
                  onDrop={(event) => {
                    event.preventDefault();
                    void handleFile(event.dataTransfer.files.item(0));
                  }}
                >
                  <Upload size={18} className="text-[var(--text-tertiary)]" />
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("botAvatarUploadPrompt")}
                  </p>
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => fileInputRef.current?.click()}
                  >
                    {t("botAvatarBrowseFiles")}
                  </Button>
                  <input
                    ref={fileInputRef}
                    type="file"
                    accept="image/*"
                    className="hidden"
                    onChange={(event) => void handleFile(event.currentTarget.files?.[0] ?? null)}
                  />
                </div>
              )}

              {bot.hasAvatar && onDeletePhoto && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={saving}
                  className="self-center text-[var(--status-danger-text)]"
                  onClick={() => void removePhoto()}
                >
                  <Trash2 size={13} />
                  {t("botAvatarRemovePhoto")}
                </Button>
              )}
            </div>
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
