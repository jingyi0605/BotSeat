/** Edge length of the avatar thumbnails sent to the floating BotDock (drawn at 32px, so 3x). */
const DOCK_AVATAR_PX = 96;

const cache = new Map<string, string>();

function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

async function thumbnail(blob: Blob): Promise<string> {
  try {
    const bitmap = await createImageBitmap(blob);
    const canvas = document.createElement("canvas");
    canvas.width = DOCK_AVATAR_PX;
    canvas.height = DOCK_AVATAR_PX;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("no 2d context");
    // Cover crop, anchored to the top like the in-app avatar (`object-top`).
    const side = Math.min(bitmap.width, bitmap.height);
    ctx.drawImage(
      bitmap,
      (bitmap.width - side) / 2,
      0,
      side,
      side,
      0,
      0,
      DOCK_AVATAR_PX,
      DOCK_AVATAR_PX,
    );
    bitmap.close();
    return canvas.toDataURL("image/png");
  } catch {
    return blobToDataUrl(blob);
  }
}

/**
 * Resolves an uploaded avatar into a small data URL for the floating BotDock, whose windows have
 * no session of their own. Returns null when the image cannot be fetched.
 */
export async function dockAvatarDataUrl(
  avatarUrl: string,
  serverUrl: string,
  token: string | null,
): Promise<string | null> {
  const trimmed = avatarUrl.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith("data:image/")) return trimmed;
  const relative = trimmed.startsWith("/");
  const url = relative ? `${serverUrl.replace(/\/+$/, "")}${trimmed}` : trimmed;
  const cached = cache.get(url);
  if (cached) return cached;
  try {
    const res = await fetch(url, {
      headers: relative && token ? { Authorization: `Bearer ${token}` } : undefined,
      credentials: relative && token ? "omit" : "include",
    });
    if (!res.ok) return null;
    const blob = await res.blob();
    if (blob.size === 0) return null;
    const dataUrl = await thumbnail(blob);
    cache.set(url, dataUrl);
    return dataUrl;
  } catch {
    return null;
  }
}
