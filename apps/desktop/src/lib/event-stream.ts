import { BotSeatApiError } from "./api-client";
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
  initialBackoffMs?: number;
  maxBackoffMs?: number;
  connectTimeoutMs?: number;
  sseIdleTimeoutMs?: number;
}

const DEFAULT_POLL_WAIT_MS = 25_000;
const DEFAULT_INITIAL_BACKOFF_MS = 500;
const DEFAULT_MAX_BACKOFF_MS = 2_000;
const DEFAULT_CONNECT_TIMEOUT_MS = 4_000;
const DEFAULT_SSE_IDLE_TIMEOUT_MS = 35_000;

class SseUnsupportedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SseUnsupportedError";
  }
}

function isSseUnsupportedStatus(status: number): boolean {
  return status === 404 || status === 405 || status === 406 || status === 501;
}

async function parseStreamHttpError(
  response: Response,
  fallbackMessage: string,
): Promise<Error> {
  let text = "";
  try {
    text = await response.text();
  } catch {
    text = "";
  }
  if (text) {
    try {
      const parsed = JSON.parse(text) as {
        error?: { code?: unknown; message?: unknown; details?: unknown };
      };
      const errObj =
        parsed && typeof parsed === "object" && parsed.error && typeof parsed.error === "object"
          ? parsed.error
          : null;
      if (errObj && (typeof errObj.code === "string" || typeof errObj.message === "string")) {
        return new BotSeatApiError({
          code:
            typeof errObj.code === "string" && errObj.code.trim()
              ? errObj.code
              : `http_${response.status}`,
          message:
            typeof errObj.message === "string" && errObj.message.trim()
              ? errObj.message
              : fallbackMessage,
          status: response.status,
          details: errObj.details,
        });
      }
    } catch {
      // Fall back to generic Error when the response body is not JSON.
    }
  }
  return new Error(fallbackMessage);
}

function createLinkedAbortController(parent: AbortSignal): {
  controller: AbortController;
  cleanup: () => void;
} {
  const controller = new AbortController();
  const onParentAbort = () => controller.abort();
  if (parent.aborted) {
    controller.abort();
  } else {
    parent.addEventListener("abort", onParentAbort, { once: true });
  }
  return {
    controller,
    cleanup: () => parent.removeEventListener("abort", onParentAbort),
  };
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
 * 2. Keeps retrying SSE directly on transient server/network outages (capped at 2s
 *    backoff) so recovery happens as soon as the server port starts listening.
 * 3. Falls back to `GET /api/v0/events/poll` only when SSE itself is unsupported or
 *    repeatedly closes empty, using `waitMs=0` on the initial recovery probe so
 *    connected status is restored immediately instead of waiting 25s.
 * 4. Automatically recovers from `snapshot.required` (`cursor_expired` / `cursor_ahead`)
 *    by requesting a fresh `/api/v0/client-bootstrap` snapshot and resetting the cursor.
 */
export class EventStreamClient {
  private readonly baseUrl: string;
  private readonly getToken: () => string | null;
  private readonly callbacks: EventStreamCallbacks;
  private readonly fetchImpl: typeof fetch;
  private readonly pollWaitMs: number;
  private readonly initialBackoffMs: number;
  private readonly maxBackoffMs: number;
  private readonly connectTimeoutMs: number;
  private readonly sseIdleTimeoutMs: number;
  private cursor: string;
  private controller: AbortController | null = null;
  private attemptController: AbortController | null = null;
  private connected = false;
  private stopped = false;
  private nudged = false;
  private wakeupSleep: (() => void) | null = null;

  constructor(options: EventStreamOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.cursor = options.initialCursor || "0";
    this.getToken = options.getToken;
    this.callbacks = options.callbacks;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.pollWaitMs = options.pollWaitMs ?? DEFAULT_POLL_WAIT_MS;
    this.initialBackoffMs = options.initialBackoffMs ?? DEFAULT_INITIAL_BACKOFF_MS;
    this.maxBackoffMs = options.maxBackoffMs ?? DEFAULT_MAX_BACKOFF_MS;
    this.connectTimeoutMs = options.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS;
    this.sseIdleTimeoutMs = options.sseIdleTimeoutMs ?? DEFAULT_SSE_IDLE_TIMEOUT_MS;
  }

  start(): void {
    if (this.controller) {
      return;
    }
    this.stopped = false;
    this.connected = false;
    this.nudged = false;
    this.controller = new AbortController();
    void this.runLoop(this.controller.signal);
  }

  stop(): void {
    this.stopped = true;
    this.connected = false;
    this.nudged = false;
    this.wakeupSleep?.();
    this.wakeupSleep = null;
    this.attemptController?.abort();
    this.attemptController = null;
    this.controller?.abort();
    this.controller = null;
    this.callbacks.onTransportChange?.("disconnected");
  }

  /**
   * Cancels any pending backoff sleep (and aborts a stalled disconnected probe)
   * so the loop attempts a fresh reconnection immediately.
   */
  nudgeReconnect(): void {
    if (this.stopped) {
      return;
    }
    this.nudged = true;
    this.wakeupSleep?.();
    if (!this.connected && this.attemptController) {
      this.attemptController.abort();
    }
  }

  updateCursor(nextCursor: string): void {
    if (/^\d+$/.test(nextCursor)) {
      this.cursor = nextCursor;
    }
  }

  private async runLoop(signal: AbortSignal): Promise<void> {
    let consecutiveSseUnsupported = 0;
    let pollCyclesSinceFallback = 0;
    let consecutiveSnapshotRequired = 0;
    let backoffMs = this.initialBackoffMs;

    while (!this.stopped && !signal.aborted) {
      try {
        let hitSnapshotRequired = false;
        if (consecutiveSseUnsupported < 2) {
          hitSnapshotRequired = await this.consumeSseOnce(signal);
          consecutiveSseUnsupported = 0;
          pollCyclesSinceFallback = 0;
        } else {
          hitSnapshotRequired = await this.consumePollOnce(signal);
          pollCyclesSinceFallback += 1;
          // Periodically probe SSE recovery after 3 healthy long-poll cycles
          if (pollCyclesSinceFallback >= 3) {
            consecutiveSseUnsupported = 0;
            pollCyclesSinceFallback = 0;
          }
        }
        if (hitSnapshotRequired) {
          consecutiveSnapshotRequired += 1;
          // First recovery reconnects immediately; repeated consecutive `snapshot.required`
          // responses back off so a mismatched cursor can never spin-loop.
          if (consecutiveSnapshotRequired >= 2) {
            await this.sleepWithWakeup(backoffMs, signal);
            backoffMs = Math.min(backoffMs * 2, this.maxBackoffMs);
          }
        } else {
          consecutiveSnapshotRequired = 0;
          backoffMs = this.initialBackoffMs;
        }
      } catch (err) {
        if (this.stopped || signal.aborted) {
          break;
        }
        this.connected = false;

        // If `nudgeReconnect()` aborted a stalled disconnected probe, retry immediately with reset backoff.
        if (this.nudged) {
          this.nudged = false;
          backoffMs = this.initialBackoffMs;
          consecutiveSseUnsupported = 0;
          continue;
        }

        if (err instanceof SseUnsupportedError) {
          consecutiveSseUnsupported += 1;
        } else {
          // Transient network/5xx/timeout outage: keep probing SSE directly for instant reconnect
          // once the server port starts listening instead of getting stuck in 25s long-poll waits.
          consecutiveSseUnsupported = 0;
        }

        this.callbacks.onTransportChange?.("disconnected");
        this.callbacks.onConnectionError?.(err instanceof Error ? err : new Error(String(err)));
        await this.sleepWithWakeup(backoffMs, signal);
        if (this.nudged) {
          this.nudged = false;
          backoffMs = this.initialBackoffMs;
          consecutiveSseUnsupported = 0;
        } else {
          backoffMs = Math.min(backoffMs * 2, this.maxBackoffMs);
        }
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
      "x-botseat-capabilities": "parallelTasksV1",
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    return headers;
  }

  private async consumeSseOnce(signal: AbortSignal): Promise<boolean> {
    const url = `${this.baseUrl}/api/v0/events?after=${encodeURIComponent(this.cursor)}&capabilities=parallelTasksV1`;
    const { controller: attempt, cleanup } = createLinkedAbortController(signal);
    this.attemptController = attempt;

    let connectTimedOut = false;
    const connectTimer = setTimeout(() => {
      connectTimedOut = true;
      attempt.abort();
    }, this.connectTimeoutMs);

    let response: Response;
    try {
      response = await this.fetchImpl(url, {
        method: "GET",
        credentials: "include",
        headers: this.buildHeaders("text/event-stream"),
        signal: attempt.signal,
      });
    } catch (err) {
      clearTimeout(connectTimer);
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
      if (connectTimedOut) {
        throw new Error("SSE connect timeout");
      }
      throw err;
    } finally {
      clearTimeout(connectTimer);
    }

    if (this.stopped || signal.aborted) {
      void response.body?.cancel().catch(() => {});
      if (!attempt.signal.aborted) {
        attempt.abort();
      }
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
      return false;
    }

    if (response.status === 401) {
      void response.body?.cancel().catch(() => {});
      if (!attempt.signal.aborted) {
        attempt.abort();
      }
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
      this.callbacks.onUnauthorized?.();
      this.stop();
      return false;
    }
    if (!response.ok) {
      const msg = `SSE stream unavailable (${response.status})`;
      try {
        if (isSseUnsupportedStatus(response.status)) {
          void response.body?.cancel().catch(() => {});
          throw new SseUnsupportedError(msg);
        }
        throw await parseStreamHttpError(response, msg);
      } finally {
        if (!attempt.signal.aborted) {
          attempt.abort();
        }
        cleanup();
        if (this.attemptController === attempt) {
          this.attemptController = null;
        }
      }
    }
    if (!response.body) {
      if (!attempt.signal.aborted) {
        attempt.abort();
      }
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
      throw new SseUnsupportedError("SSE response body missing");
    }

    this.connected = true;
    this.nudged = false;
    this.callbacks.onTransportChange?.("sse");

    const reader = response.body.getReader();
    const decoder = new TextDecoder("utf-8");
    let buffer = "";
    let receivedAnyChunk = false;
    let idleTimedOut = false;
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    let streamClosed = false;
    let cancelPromise: Promise<void> | null = null;

    // Explicitly cancel the ReadableStream and abort the underlying fetch request so WebKit/WKWebView
    // immediately closes the HTTP/1.1 TCP socket instead of leaking one of the 6 per-origin slots.
    const closeStream = () => {
      if (!streamClosed) {
        streamClosed = true;
        cancelPromise = reader.cancel().catch(() => {});
      }
      if (!attempt.signal.aborted) {
        attempt.abort();
      }
    };

    const onAttemptAbort = () => {
      if (!streamClosed) {
        streamClosed = true;
        cancelPromise = reader.cancel().catch(() => {});
      }
    };
    attempt.signal.addEventListener("abort", onAttemptAbort, { once: true });

    const resetIdleTimer = () => {
      if (idleTimer !== null) {
        clearTimeout(idleTimer);
      }
      if (this.sseIdleTimeoutMs > 0) {
        idleTimer = setTimeout(() => {
          idleTimedOut = true;
          closeStream();
        }, this.sseIdleTimeoutMs);
      }
    };

    try {
      while (!this.stopped && !signal.aborted) {
        resetIdleTimer();
        const { done, value } = await reader.read();
        if (idleTimer !== null) {
          clearTimeout(idleTimer);
          idleTimer = null;
        }
        if (done) {
          streamClosed = true;
          if (!receivedAnyChunk) {
            throw new SseUnsupportedError("SSE stream closed empty");
          }
          break;
        }
        receivedAnyChunk = true;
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
            // Release the old SSE socket before triggering bootstrap fetch so we never occupy two slots.
            closeStream();
            const freshCursor = await this.callbacks.onSnapshotRequired(reason);
            this.updateCursor(freshCursor);
            return true; // reconnect cleanly from fresh high-water mark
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
      return false;
    } catch (err) {
      if (idleTimedOut) {
        throw new Error("SSE stream idle timeout");
      }
      throw err;
    } finally {
      if (idleTimer !== null) {
        clearTimeout(idleTimer);
      }
      attempt.signal.removeEventListener("abort", onAttemptAbort);
      this.connected = false;
      closeStream();
      if (cancelPromise) {
        await cancelPromise;
      }
      try {
        reader.releaseLock();
      } catch {
        // Ignore if reader lock was already released.
      }
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
    }
  }

  private async consumePollOnce(signal: AbortSignal): Promise<boolean> {
    // Use an immediate probe (`waitMs=0`) while disconnected so recovery clears the
    // offline banner right away instead of waiting up to 25s for the next event.
    const waitMs = this.connected ? this.pollWaitMs : 0;
    const url = `${this.baseUrl}/api/v0/events/poll?after=${encodeURIComponent(this.cursor)}&waitMs=${waitMs}&capabilities=parallelTasksV1`;
    const { controller: attempt, cleanup } = createLinkedAbortController(signal);
    this.attemptController = attempt;

    let timedOut = false;
    const timeoutMs = waitMs > 0 ? waitMs + this.connectTimeoutMs : this.connectTimeoutMs;
    const timer = setTimeout(() => {
      timedOut = true;
      attempt.abort();
    }, timeoutMs);

    try {
      const response = await this.fetchImpl(url, {
        method: "GET",
        credentials: "include",
        headers: this.buildHeaders("application/json"),
        signal: attempt.signal,
      });

      if (response.status === 401) {
        this.callbacks.onUnauthorized?.();
        this.stop();
        return false;
      }
      if (!response.ok) {
        throw await parseStreamHttpError(response, `Long-poll failed (${response.status})`);
      }

      this.connected = true;
      this.nudged = false;
      this.callbacks.onTransportChange?.("poll");
      const json = (await response.json()) as { events?: WireProductEvent[] };
      const events = Array.isArray(json.events) ? json.events : [];

      const snapshotGap = events.find((e) => e.topic === "snapshot.required");
      if (snapshotGap) {
        const reason = String(snapshotGap.payload?.reason ?? "cursor_gap");
        const freshCursor = await this.callbacks.onSnapshotRequired(reason);
        this.updateCursor(freshCursor);
        return true;
      }

      if (events.length > 0) {
        const lastSeq = events[events.length - 1]?.sequence;
        if (lastSeq) {
          this.updateCursor(lastSeq);
        }
        this.callbacks.onEvents(events);
      }
      return false;
    } catch (err) {
      if (timedOut) {
        throw new Error("Long-poll timeout");
      }
      throw err;
    } finally {
      clearTimeout(timer);
      cleanup();
      if (this.attemptController === attempt) {
        this.attemptController = null;
      }
    }
  }
}
