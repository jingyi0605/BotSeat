import type { OfficeKind, OfficePreview } from "./office";

export class OfficeWorkerError extends Error {}
export class OfficeTimeoutError extends Error {}

function runWorker(kind: OfficeKind, bytes: Uint8Array, signal: AbortSignal): Promise<OfficePreview> {
  return new Promise((resolve, reject) => {
    let worker: Worker;
    try {
      worker = new Worker(new URL("./office.worker.ts", import.meta.url), { type: "module" });
    } catch {
      reject(new OfficeWorkerError());
      return;
    }
    const finish = (result: OfficePreview | Error) => {
      clearTimeout(timer);
      worker.terminate();
      signal.removeEventListener("abort", stop);
      if (result instanceof Error) reject(result);
      else resolve(result);
    };
    const stop = () => finish(new Error("Preview cancelled"));
    const timer = setTimeout(() => finish(new OfficeTimeoutError()), 30000);
    signal.addEventListener("abort", stop, { once: true });
    worker.onerror = worker.onmessageerror = () => finish(new OfficeWorkerError());
    worker.onmessage = ({ data }) => finish(data ?? new Error("Invalid Office document"));
    const buffer = new Uint8Array(bytes).buffer;
    try {
      worker.postMessage({ kind, buffer }, [buffer]);
    } catch {
      finish(new OfficeWorkerError());
    }
  });
}

export async function readOffice(kind: OfficeKind, bytes: Uint8Array, signal: AbortSignal): Promise<OfficePreview> {
  signal.throwIfAborted();
  if (typeof Worker !== "undefined") {
    try {
      return await runWorker(kind, bytes, signal);
    } catch (error) {
      // Only retry small Word documents after a worker startup failure, never after timeout or parse failure.
      if (!(error instanceof OfficeWorkerError) || kind !== "docx" || bytes.byteLength > 1024 * 1024) throw error;
    }
  }
  signal.throwIfAborted();
  const { parseOffice } = await import("./office");
  signal.throwIfAborted();
  return parseOffice(kind, new Uint8Array(bytes).buffer);
}
