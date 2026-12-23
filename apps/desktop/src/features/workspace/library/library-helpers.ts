import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { LibraryEntryView, LibrarySystemTagKey } from "../../../lib/types";

const AGE_UNITS = [
  ["day", 86_400],
  ["hour", 3_600],
  ["minute", 60],
] as const;

/** Relative age matching OutcomeGo's activityAge (e.g. "1 day ago", "2 hours ago"). */
export function libraryRelativeAge(
  at: string,
  now: number,
  locale: string,
  justNowLabel: string,
): string {
  const parsed = Date.parse(at);
  if (!Number.isFinite(parsed)) return at;
  const seconds = (now - parsed) / 1000;
  const unit = AGE_UNITS.find(([, size]) => seconds >= size);
  if (!unit) return justNowLabel;
  try {
    return new Intl.RelativeTimeFormat(locale, { numeric: "always" }).format(
      -Math.floor(seconds / unit[1]),
      unit[0],
    );
  } catch {
    const count = Math.floor(seconds / unit[1]);
    return `${count}${unit[0][0]}`;
  }
}

export function libraryTagLabel(
  key: string,
  t: (key: AppMessageKey) => string,
): string {
  const labels: Record<LibrarySystemTagKey, AppMessageKey> = {
    "sys:doc": "libraryTagDoc",
    "sys:slides": "libraryTagSlides",
    "sys:sheet": "libraryTagSheet",
    "sys:image": "libraryTagImage",
    "sys:site_code": "libraryTagSiteCode",
    "sys:media": "libraryTagMedia",
    "sys:archive": "libraryTagArchive",
    "sys:deliverable": "libraryTagDeliverable",
    "sys:linked": "libraryTagLinked",
  };
  const msgKey = labels[key as LibrarySystemTagKey];
  return msgKey ? t(msgKey) : `#${key}`;
}

export function isLibraryArchive(entry: LibraryEntryView): boolean {
  return entry.systemTags.includes("sys:archive");
}

export function inferEntryMimeType(entry: LibraryEntryView): string {
  if (entry.file?.mimeType) return entry.file.mimeType;
  const name = (entry.file?.fileName ?? entry.title).toLowerCase();
  if (name.endsWith(".pdf")) return "application/pdf";
  if (name.endsWith(".xlsx") || name.endsWith(".xls") || name.endsWith(".csv")) {
    return "text/csv";
  }
  if (name.endsWith(".docx") || name.endsWith(".doc")) {
    return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
  }
  if (/\.(png|jpe?g|gif|webp|svg|avif|bmp)$/.test(name)) return "image/png";
  return "application/octet-stream";
}

export function formatPurgeCountdownLabel(
  purgeAt: string | null | undefined,
  t: (key: AppMessageKey) => string,
): string | null {
  if (!purgeAt) return null;
  const ts = Date.parse(purgeAt);
  if (!Number.isFinite(ts)) return null;
  const diffMs = ts - Date.now();
  if (diffMs <= 0) return t("libraryTrashAutoDeleteSoon");
  const days = Math.max(1, Math.ceil(diffMs / (24 * 60 * 60 * 1000)));
  return `${t("libraryTrashAutoDeleteDaysPrefix")}${days}${t("libraryTrashAutoDeleteDaysSuffix")}`;
}

export function accountInitials(name: string): string {
  const clean = name.trim();
  if (!clean) return "ME";
  const parts = clean.split(/\s+/).filter(Boolean);
  if (parts.length >= 2) {
    return `${parts[0][0] ?? ""}${parts[1][0] ?? ""}`.toUpperCase();
  }
  return clean.slice(0, 2).toUpperCase();
}

export function readLibraryPreference(key: string, fallback: string): string {
  try {
    const value = localStorage.getItem(key);
    return value === null ? fallback : value;
  } catch {
    return fallback;
  }
}

export function writeLibraryPreference(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Preferences are optional.
  }
}

export async function materializeEntryIfNeeded(
  api: WorkspaceApi,
  entry: LibraryEntryView,
): Promise<LibraryEntryView> {
  if (entry.assetSha256) return entry;
  if (!entry.canMaterialize) return entry;
  if (api.materializeLibraryEntry) {
    return api.materializeLibraryEntry(entry.id);
  }
  if (api.materializeLibraryItem) {
    const item = await api.materializeLibraryItem(entry.id);
    if (item.assetSha256) {
      return {
        ...entry,
        assetSha256: item.assetSha256,
        assetRef: `asset:${item.assetSha256}`,
        canMaterialize: false,
      };
    }
  }
  return entry;
}

export async function downloadLibraryEntry(
  api: WorkspaceApi,
  entry: LibraryEntryView,
): Promise<void> {
  let target = entry;
  if (!target.assetSha256 && target.canMaterialize) {
    try {
      target = await materializeEntryIfNeeded(api, target);
    } catch {
      // Fall back to outputFileUrl download when materialization isn't needed/allowed.
    }
  }

  let bytes: Uint8Array;
  if (target.assetSha256) {
    bytes = await api.downloadAsset(target.assetSha256);
  } else if (target.outputFileUrl && api.downloadLibraryOutputFile) {
    bytes = await api.downloadLibraryOutputFile(target.outputFileUrl);
  } else {
    bytes = await api.downloadAsset(target.id);
  }

  if (typeof document !== "undefined" && typeof URL.createObjectURL === "function") {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const blob = new Blob([copy], { type: inferEntryMimeType(target) });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = target.file?.fileName ?? target.title;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    if (typeof URL.revokeObjectURL === "function") {
      window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
    }
  }
}
