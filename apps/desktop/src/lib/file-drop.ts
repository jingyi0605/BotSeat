/** True when a drag carries files from the OS (Finder, Explorer, desktop), not text or links. */
export const fileDragContainsFiles = (
  dataTransfer: Pick<DataTransfer, "types"> | null | undefined,
): boolean => Array.from(dataTransfer?.types ?? []).includes("Files");

/**
 * Files carried by a paste: screenshots, images copied from apps, or files copied in
 * Finder/Explorer. Some WebViews only expose pasted files through `items`.
 */
export function filesFromClipboard(
  clipboardData: Pick<DataTransfer, "files" | "items"> | null | undefined,
): File[] {
  const files = Array.from(clipboardData?.files ?? []);
  if (files.length > 0) return files;
  const fromItems: File[] = [];
  for (const item of Array.from(clipboardData?.items ?? [])) {
    if (item.kind !== "file") continue;
    const file = item.getAsFile();
    if (file) fromItems.push(file);
  }
  return fromItems;
}

const MIME_EXTENSIONS: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/heic": "heic",
  "image/tiff": "tiff",
  "image/bmp": "bmp",
  "image/svg+xml": "svg",
};

/** Pasted clipboard images may arrive without a name; give them a stable, readable one. */
export function pastedFileName(file: Pick<File, "name" | "type">, now = new Date()): string {
  if (file.name.trim()) return file.name;
  const pad = (value: number) => String(value).padStart(2, "0");
  const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  const extension = MIME_EXTENSIONS[file.type] ?? (file.type.split("/")[1] || "bin");
  return `pasted-${stamp}.${extension}`;
}

/**
 * Stray file drops must never navigate the WebView to the dropped file. Chat drop targets
 * call `preventDefault` themselves; anything left unhandled is refused here.
 */
export function installFileDropNavigationGuard(target: Window = window): () => void {
  const onDragOver = (event: DragEvent) => {
    if (event.defaultPrevented || !fileDragContainsFiles(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "none";
  };
  const onDrop = (event: DragEvent) => {
    if (!fileDragContainsFiles(event.dataTransfer)) return;
    event.preventDefault();
  };
  target.addEventListener("dragover", onDragOver);
  target.addEventListener("drop", onDrop);
  return () => {
    target.removeEventListener("dragover", onDragOver);
    target.removeEventListener("drop", onDrop);
  };
}
