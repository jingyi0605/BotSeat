import type { HostBridge } from "./host-bridge";

async function blobToBase64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Saves a generated file: the desktop host writes it to Downloads and reveals it (the WebView
 * cannot download Blobs); browsers use a temporary object URL. Returns the saved path on desktop.
 */
export async function downloadBlob(
  bridge: HostBridge | undefined,
  blob: Blob,
  fileName: string,
): Promise<string | null> {
  if (bridge?.isDesktop && bridge.saveToDownloads) {
    const saved = await bridge.saveToDownloads(fileName, await blobToBase64(blob));
    return saved?.path ?? null;
  }
  const url = URL.createObjectURL(blob);
  try {
    const a = document.createElement("a");
    a.href = url;
    a.download = fileName;
    a.rel = "noopener";
    document.body.appendChild(a);
    a.click();
    a.remove();
  } finally {
    setTimeout(() => URL.revokeObjectURL(url), 1_000);
  }
  return null;
}
