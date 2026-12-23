import { parseOffice, type OfficeKind } from "./office";

self.onmessage = async ({ data }: MessageEvent<{ kind: OfficeKind; buffer: ArrayBuffer }>) => {
  try {
    self.postMessage(await parseOffice(data.kind, data.buffer));
  } catch {
    self.postMessage(null);
  }
};
