import type { WireProductEvent } from "./types";

export type StreamTransport = "sse" | "poll" | "disconnected";

export interface EventStreamCallbacks {
  onEvents: (events: WireProductEvent[]) => void;
  onSnapshotRequired: (reason: string) => Promise<string>;
  onTransportChange?: (transport: StreamTransport) => void;
  onUnauthorized?: () => void;
  onConnectionError?: (error: Error) => void;
}

export interface EventStreamOptions {
  baseUrl: string;
  initialCursor: string;
  getToken: () => string | null;
  callbacks: EventStreamCallbacks;
  fetchImpl?: typeof fetch;
  pollWaitMs?: number;
}

/**
 * Parses raw SSE text buffers into complete event frames (`id`, `event`, `data`),
 * returning parsed frames alongside any trailing incomplete chunk.
 */
export function parseSseChunk(
  buffer: string,
  chunk: string,
): { frames: Array<{ id?: string; event?: string; data: string }>; remainder: string } {
  const combined = (buffer + chunk).replace(/\r\n/g, "\n");
  const blocks = combined.split("\n\n");
  const remainder = blocks.pop() ?? "";
  const frames: Array<{ id?: string; event?: string; data: string }> = [];

  for (const block of blocks) {
    if (!block.trim()) {
      continue;
    }
    let id: string | undefined;
    let event: string | undefined;
    const dataLines: string[] = [];

    for (const line of block.split("\n")) {
      if (line.startsWith(":")) {
        continue; // keepalive / connected comment frame
      }
      const colonIdx = line.indexOf(":");
      const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
      let value = colonIdx === -1 ? "" : line.slice(colonIdx + 1);
      if (value.startsWith(" ")) {
        value = value.slice(1);
      }
      if (field === "id") {
        id = value;
      } else if (field === "event") {
        event = value;
      } else if (field === "data") {
        dataLines.push(value);
      }
    }

    if (dataLines.length > 0) {
      frames.push({ id, event, data: dataLines.join("\n") });
    }
  }

  return { frames, remainder };
}

/**
 * Resilient commit-ordered event synchronizer:
 * 1. Connects to `GET /api/v0/events?after=<cursor>` using `fetch` ReadableStream
 *    so Bearer tokens work identically in Tauri and Hosted Web.
 * 2. Falls back to `GET /api/v0/events/poll?after=<cursor>&waitMs=25000` if SSE
 *    streaming is unavailable or drops repeatedly.
 * 3. Automatically recovers from `snapshot.required` (`cursor_expired` / `cursor_ahead`)
 *    by requesting a fresh `/api/v0/client-bootstrap` snapshot and resetting the cursor.
 */
export class EventStreamClient {
  private readonly baseUrl: string;
  private readonly getToken: () => string | null;
  private readonly callbacks: EventStreamCallbacks;
  private readonly fetchImpl: typeof fetch;
  private readonly pollWaitMs: number;
  private cursor: string;
  private controller: AbortController | null = null;
  private stopped = false;
  private wakeupSleep: (() => void) | null = null;

  constructor(options: EventStreamOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.cursor = options.initialCursor || "0";
    this.getToken = options.getToken;
    this.callbacks = options.callbacks;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.pollWaitMs = options.pollWaitMs ?? 25_000;
  }

  start(): void {
    if (this.controller) {
      return;
    }
    this.stopped = false;
    this.controller = new AbortController();
    void this.runLoop(this.controller.signal);
  }

  stop(): void {
    this.stopped = true;
    this.wakeupSleep?.();
    this.wakeupSleep = null;
    this.controller?.abort();
    this.controller = null;
    this.callbacks.onTransportChange?.("disconnected");
  }

  /** Cancels any pending backoff sleep so the loop attempts reconnection immediately. */
  nudgeReconnect(): void {
    this.wakeupSleep?.();
  }

  updateCursor(nextCursor: string): void {
    if (/^\d+$/.test(nextCursor)) {
      this.cursor = nextCursor;
    }
  }

  private async runLoop(signal: AbortSignal): Promise<void> {
    let consecutiveSseFailures = 0;
    let pollCyclesSinceFallback = 0;
    let backoffMs = 800;

    while (!this.stopped && !signal.aborted) {
      try {
        if (consecutiveSseFailures < 2) {
          await this.consumeSseOnce(signal);
          consecutiveSseFailures = 0;
          pollCyclesSinceFallback = 0;
          backoffMs = 800;
        } else {
          await this.consumePollOnce(signal);
          backoffMs = 800;
          pollCyclesSinceFallback += 1;
          // Periodically probe SSE recovery after 3 healthy long-poll cycles
          if (pollCyclesSinceFallback >= 3) {
            consecutiveSseFailures = 0;
            pollCyclesSinceFallback = 0;
          }
        }
      } catch (err) {
        if (this.stopped || signal.aborted) {
          break;
        }
        consecutiveSseFailures += 1;
        this.callbacks.onTransportChange?.("disconnected");
        this.callbacks.onConnectionError?.(err instanceof Error ? err : new Error(String(err)));
        await this.sleepWithWakeup(backoffMs, signal);
        backoffMs = Math.min(backoffMs * 2, 10_000);
      }
    }
  }

  private sleepWithWakeup(ms: number, signal: AbortSignal): Promise<void> {
    return new Promise((resolve) => {
      if (this.stopped || signal.aborted) {
        resolve();
        return;
      }
      const finish = () => {
        clearTimeout(timer);
        signal.removeEventListener("abort", finish);
        if (this.wakeupSleep === finish) {
          this.wakeupSleep = null;
        }
        resolve();
      };
      this.wakeupSleep = finish;
      const timer = setTimeout(finish, ms);
      signal.addEventListener("abort", finish, { once: true });
    });
  }

  private buildHeaders(accept: string): Record<string, string> {
    const headers: Record<string, string> = {
      Accept: accept,
      "Last-Event-ID": this.cursor,
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    return headers;
  }

  private async consumeSseOnce(signal: AbortSignal): Promise<void> {
    const url = `${this.baseUrl}/api/v0/events?after=${encodeURIComponent(this.cursor)}`;
    const response = await this.fetchImpl(url, {
      method: "GET",
      credentials: "include",
      headers: this.buildHeaders("text/event-stream"),
      signal,
    });

    if (response.status === 401) {
      this.callbacks.onUnauthorized?.();
      this.stop();
      return;
    }
    if (!response.ok || !response.body) {
      throw new Error(`SSE stream unavailable (${response.status})`);
    }

    this.callbacks.onTransportChange?.("sse");

    const reader = response.body.getReader();
    const decoder = new TextDecoder("utf-8");
    let buffer = "";

    try {
      while (!this.stopped && !signal.aborted) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        const decoded = decoder.decode(value, { stream: true });
        const { frames, remainder } = parseSseChunk(buffer, decoded);
        buffer = remainder;

        const batch: WireProductEvent[] = [];
        for (const frame of frames) {
          if (frame.event === "stream-error") {
            throw new Error(`SSE server stream-error: ${frame.data}`);
          }
          let parsed: WireProductEvent;
          try {
            parsed = JSON.parse(frame.data) as WireProductEvent;
          } catch {
            continue;
          }
          if (parsed.topic === "snapshot.required") {
            const reason = String(parsed.payload?.reason ?? "cursor_gap");
            const freshCursor = await this.callbacks.onSnapshotRequired(reason);
            this.updateCursor(freshCursor);
            return; // reconnect cleanly from fresh high-water mark
          }
          if (parsed.sequence) {
            this.updateCursor(parsed.sequence);
          }
          batch.push(parsed);
        }

        if (batch.length > 0) {
          this.callbacks.onEvents(batch);
        }
      }
    } finally {
      reader.releaseLock();
    }
  }

  private async consumePollOnce(signal: AbortSignal): Promise<void> {
    const url = `${this.baseUrl}/api/v0/events/poll?after=${encodeURIComponent(this.cursor)}&waitMs=${this.pollWaitMs}`;
    const response = await this.fetchImpl(url, {
      method: "GET",
      credentials: "include",
      headers: this.buildHeaders("application/json"),
      signal,
    });

    if (response.status === 401) {
      this.callbacks.onUnauthorized?.();
      this.stop();
      return;
    }
    if (!response.ok) {
      throw new Error(`Long-poll failed (${response.status})`);
    }

    this.callbacks.onTransportChange?.("poll");
    const json = (await response.json()) as { events?: WireProductEvent[] };
    const events = Array.isArray(json.events) ? json.events : [];

    const snapshotGap = events.find((e) => e.topic === "snapshot.required");
    if (snapshotGap) {
      const reason = String(snapshotGap.payload?.reason ?? "cursor_gap");
      const freshCursor = await this.callbacks.onSnapshotRequired(reason);
      this.updateCursor(freshCursor);
      return;
    }

    if (events.length > 0) {
      const lastSeq = events[events.length - 1]?.sequence;
      if (lastSeq) {
        this.updateCursor(lastSeq);
      }
      this.callbacks.onEvents(events);
    }
  }
}
