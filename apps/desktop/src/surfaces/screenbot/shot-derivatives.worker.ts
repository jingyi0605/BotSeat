import { deriveShot } from "./shot-derivatives";

interface DeriveRequest {
  id: number;
  dataUrl: string;
  pixelWidth: number;
}

self.onmessage = async ({ data }: MessageEvent<DeriveRequest>) => {
  try {
    const made = await deriveShot(data.dataUrl, data.pixelWidth);
    self.postMessage({ id: data.id, ok: true, ...made });
  } catch {
    self.postMessage({ id: data.id, ok: false });
  }
};
